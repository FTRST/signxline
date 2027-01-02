//! Operator-supplied OpenID Connect settings and provider client.
mod account;
mod client;
mod config;
mod id_token;
mod jwks;
#[cfg(any(test, all(feature = "oidc-testing", debug_assertions)))]
pub mod testing;
#[cfg(test)]
mod tests;
pub use account::{AccountProviders, callback_url, check_account_provider};
pub(crate) use account::{ORGANISATION, Offer, of_account, offer_for, offered, page, required_for};
pub use client::{Ask, Client, Metadata, OidcError, Tokens};
pub use config::{ClientAuth, Oidc, OidcConfig, OidcConfigError};
pub use id_token::{Claims, Expect};

mod callback;
mod start;
use crate::{
    OAuthState,
    limits::{Kind, peer_key},
    pages::PageError,
    random,
    session::CookieKind,
};
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, header},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use signxline_core::Secret;
use signxline_store::{StoreError, Tx};
use std::{net::SocketAddr, sync::Arc};
use time::OffsetDateTime;

pub(crate) const PATHS: [&str; 2] = ["/oauth/oidc/start", "/oauth/oidc/callback"];
pub(crate) const ACCOUNT_CALLBACK: &str = "/oauth/oidc/callback/{account}";
pub(crate) fn routes(state: &OAuthState) -> Router<Arc<OAuthState>> {
    if state.callback_host().is_none() {
        return Router::new();
    }
    let client = state
        .oidc
        .as_ref()
        .and_then(|config| Client::new(config.clone(), state.clock.clone()).ok());
    let mut router = Router::new()
        .route(PATHS[0], get(start::start))
        .route(PATHS[1], get(callback::callback));
    if state.account_oidc.is_some() {
        router = router
            .route(ACCOUNT_CALLBACK, get(callback::callback))
            .route(ORGANISATION, get(account::organisation).post(account::find));
    }
    router.layer(axum::Extension(client))
}

pub(crate) async fn canonical(
    State(state): State<Arc<OAuthState>>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if let Some(url) = state.callback_host()
        && req.method() == axum::http::Method::GET
        && matches!(
            path,
            "/oauth/auth"
                | "/console/login"
                | "/oauth/oidc/start"
                | ORGANISATION
                | "/oauth/signup"
                | "/oauth/signup/finish"
        )
        && let Some(host) = crate::host::request_host(&req)
        && state
            .hosts
            .oauth
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&host))
        && url.host_str() != Some(&host)
        && (state.oidc.is_some() || offered(&state).await.unwrap_or(false))
    {
        let target = format!(
            "{}{}",
            url.origin().ascii_serialization(),
            req.uri().path_and_query().expect("routed path")
        );
        return Redirect::temporary(&target).into_response();
    }
    let callback = path.starts_with(PATHS[1]);
    let mut res = next.run(req).await;
    if callback {
        let h = res.headers_mut();
        h.insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
        h.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        h.entry(header::CONTENT_SECURITY_POLICY)
            .or_insert_with(|| crate::pages::policy(None));
    }
    res
}

fn derive(state: &OAuthState, label: &str, value: &str) -> String {
    use aws_lc_rs::hmac;
    let key = hmac::Key::new(hmac::HMAC_SHA256, &state.keyring.derive_key(label));
    B64.encode(hmac::sign(&key, value.as_bytes()).as_ref())
}
// A fresh pre-login cookie per request lets any callback process recover
// the opaque form ID. Only its digest is persisted.
pub(crate) fn request_id(state: &OAuthState, pre: &str) -> Secret {
    if state.callback_host().is_some() {
        Secret(derive(state, "oidc-request", pre))
    } else {
        random::token()
    }
}
fn db(e: StoreError) -> PageError {
    if matches!(e, StoreError::Busy(_)) {
        return PageError::Busy;
    }
    tracing::error!(kind = "store", "OIDC failed");
    PageError::ServerError
}
async fn provider(
    state: &OAuthState,
    b: &Browser,
    error: OidcError,
) -> Result<Response, PageError> {
    tracing::info!(step="provider",kind=%error,"OIDC failed");
    let mut page = b
        .retry(
            state,
            &format!(
                "Sign-in with {} did not work. Try again later.",
                b.client.config.name
            ),
        )
        .await?;
    *page.status_mut() = axum::http::StatusCode::BAD_GATEWAY;
    Ok(page)
}
struct Browser {
    pre: Secret,
    id: Secret,
    hash: [u8; 32],
    binding: [u8; 32],
    params: Vec<(String, String)>,
    client: Client,
    /// The account whose provider is asked.
    account: Option<signxline_store::AccountProvider>,
}
impl Browser {
    async fn retry(&self, state: &OAuthState, message: &str) -> Result<Response, PageError> {
        if crate::signup::signup_id(&self.pre).is_some() {
            return Ok(crate::signup::retry(message));
        }
        let (key, redirect) =
            crate::login::read_request(&*state.store, self.hash, self.binding, state.clock.now())
                .await
                .map_err(db)?
                .ok_or(PageError::Expired)?;
        let offer = match &self.account {
            Some(p) => Some(Offer::account(state, p)),
            None => Offer::server(state),
        };
        Ok(crate::pages::LoginPage {
            signup: state.signup.enabled,
            oidc: offer.as_ref(),
            organisation: self.account.is_none() && offered(state).await.map_err(db)?,
            key_name: &key,
            request_id: self.id.expose(),
            csrf: crate::csrf::token(&state.keyring, self.pre.expose()).expose(),
            email: "",
            failed: true,
            redirect_uri: &redirect,
        }
        .render_message(message))
    }

    async fn read(
        state: &OAuthState,
        peer: SocketAddr,
        req: &axum::http::request::Parts,
        kind: Kind,
        account: Option<&str>,
    ) -> Result<Self, PageError> {
        state
            .limiter
            .check(
                kind,
                &peer_key(peer),
                state.limits.login_per_minute,
                state.clock.now(),
            )
            .map_err(PageError::TooManyAttempts)?;
        let pre = CookieKind::PreLogin
            .read(&req.headers, state.dev_http)
            .ok_or(PageError::Forbidden)?;
        if !state.signup.enabled && crate::signup::signup_id(&pre).is_some() {
            return Err(PageError::Expired);
        }
        let id = request_id(state, pre.expose());
        let params = url::form_urlencoded::parse(req.uri.query().unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
        let account = match account {
            Some(id) => Some(
                of_account(state, id.parse().map_err(|_| PageError::Expired)?)
                    .await
                    .map_err(db)?
                    .ok_or(PageError::Expired)?,
            ),
            None => None,
        };
        // Sign-up makes an account of one's own.
        if account.is_some() && crate::signup::signup_id(&pre).is_some() {
            return Err(PageError::Expired);
        }
        let client = match &account {
            Some(p) => account::client(state, p)?,
            None if state.oidc.is_none() => return Err(PageError::Expired),
            None => req
                .extensions
                .get::<Option<Client>>()
                .cloned()
                .flatten()
                .ok_or(PageError::ServerError)?,
        };
        #[cfg(any(test, all(feature = "oidc-testing", debug_assertions)))]
        let client = if let Some(p) = req.extensions.get::<testing::Provider>() {
            p.attach(client)
        } else {
            client
        };
        Ok(Self {
            hash: random::hash(id.expose()),
            binding: random::hash(pre.expose()),
            pre,
            id,
            params,
            client,
            account,
        })
    }
    fn revision(&self) -> Option<uuid::Uuid> {
        self.account.as_ref().map(|p| p.revision)
    }
    fn secrets(&self, state: &OAuthState, value: &str) -> (String, String) {
        let input = format!("{}{}", value, self.pre.expose());
        (
            derive(state, "oidc-nonce", &input),
            derive(state, "oidc-verifier", &input),
        )
    }
    async fn pending(
        &self,
        tx: &mut dyn Tx,
        now: OffsetDateTime,
    ) -> Result<(OffsetDateTime, Option<OffsetDateTime>), PageError> {
        if let Some(id) = crate::signup::signup_id(&self.pre) {
            let row = tx
                .signup_by_id(id)
                .await
                .map_err(db)?
                .filter(|s| s.used_at.is_none() && s.expires_at > now)
                .ok_or(PageError::Expired)?;
            return Ok((row.expires_at.min(now + time::Duration::minutes(10)), None));
        }
        if let Some(r) = tx
            .get_auth_request(self.hash, self.binding, now)
            .await
            .map_err(db)?
        {
            return Ok((r.expires_at, r.force_login_at));
        }
        let until = tx
            .console_expiry(self.hash, self.binding)
            .await
            .map_err(db)?
            .filter(|t| *t > now)
            .ok_or(PageError::Expired)?;
        Ok((until, None))
    }
}
