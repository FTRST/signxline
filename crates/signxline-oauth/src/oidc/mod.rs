//! Operator-supplied OpenID Connect settings and provider client.
mod client;
mod config;
mod id_token;
mod jwks;
#[cfg(any(test, all(feature = "oidc-testing", debug_assertions)))]
pub mod testing;
#[cfg(test)]
mod tests;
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
pub(crate) fn routes(state: &OAuthState) -> Router<Arc<OAuthState>> {
    let Some(config) = &state.oidc else {
        return Router::new();
    };
    let client = Client::new(config.clone(), state.clock.clone()).ok();
    Router::new()
        .route(PATHS[0], get(start::start))
        .route(PATHS[1], get(callback::callback))
        .layer(axum::Extension(client))
}

pub(crate) async fn canonical(
    State(state): State<Arc<OAuthState>>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if let Some(config) = &state.oidc
        && req.method() == axum::http::Method::GET
        && matches!(
            path,
            "/oauth/auth"
                | "/console/login"
                | "/oauth/oidc/start"
                | "/oauth/signup"
                | "/oauth/signup/finish"
        )
        && let Some(host) = crate::host::request_host(&req)
        && state
            .hosts
            .oauth
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&host))
        && config.callback.host_str() != Some(&host)
    {
        let target = format!(
            "{}{}",
            config.callback.origin().ascii_serialization(),
            req.uri().path_and_query().expect("routed path")
        );
        return Redirect::temporary(&target).into_response();
    }
    let callback = path == PATHS[1];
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
    if state.oidc.is_some() {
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
        Ok(crate::pages::LoginPage {
            signup: state.signup.enabled,
            oidc: state.oidc.as_deref(),
            key_name: &key,
            request_id: self.id.expose(),
            csrf: crate::csrf::token(&state.keyring, self.pre.expose()).expose(),
            email: "",
            failed: true,
            redirect_uri: &redirect,
        }
        .render_message(message))
    }

    fn read(
        state: &OAuthState,
        peer: SocketAddr,
        req: &Request,
        kind: Kind,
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
            .read(req.headers(), state.dev_http)
            .ok_or(PageError::Forbidden)?;
        if !state.signup.enabled && crate::signup::signup_id(&pre).is_some() {
            return Err(PageError::Expired);
        }
        let id = request_id(state, pre.expose());
        let params = url::form_urlencoded::parse(req.uri().query().unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
        let client = req
            .extensions()
            .get::<Option<Client>>()
            .cloned()
            .flatten()
            .ok_or(PageError::ServerError)?;
        #[cfg(any(test, all(feature = "oidc-testing", debug_assertions)))]
        let client = if let Some(p) = req.extensions().get::<testing::Provider>() {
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
        })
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
