//! The login providers of accounts (#148). A customer runs such a provider, so
//! it can say anything: it counts for addresses in its own domains only, it
//! has a callback address of its own (RFC 9700 §4.4.2), and the server calls
//! nothing for it that isn't public.
use super::*;
use crate::{csrf, limits::Kind, login::read_request, pages};
use axum::extract::{ConnectInfo, Form, Query};
use signxline_core::{AccountId, SecretPurpose};
use signxline_store::AccountProvider;
use std::{collections::HashMap, sync::Mutex};
use url::Url;
use uuid::Uuid;

pub(crate) const ORGANISATION: &str = "/oauth/oidc/organisation";

pub struct AccountProviders {
    oauth_url: Url,
    dev: bool,
    allow_private: bool,
    /// Each keeps its provider's metadata and keys until the provider changes.
    clients: Mutex<HashMap<AccountId, (Uuid, Client)>>,
}

/// The address that the provider of `account` sends people back to.
pub fn callback_url(oauth_url: &Url, account: AccountId) -> Url {
    let mut url = oauth_url.clone();
    url.set_path(&format!("{}/{account}", PATHS[1]));
    url
}

/// What the operator enters, checked. The secret must not be empty.
pub fn check_account_provider(
    name: &str,
    issuer: &str,
    client_id: &str,
    domains: &[String],
    dev: bool,
) -> Result<Vec<String>, String> {
    let config = OidcConfig {
        issuer: issuer.into(),
        ..Default::default()
    };
    config
        .check_issuer(dev)
        .map_err(|_| "the issuer needs https, without user information, query or fragment")?;
    if name.trim().is_empty() || name.chars().count() > 60 || name.chars().any(char::is_control) {
        return Err("the name needs 1 to 60 characters".into());
    }
    if client_id.trim().is_empty() {
        return Err("the client ID is missing".into());
    }
    let mut out = vec![];
    for domain in domains {
        let domain = domain.trim().to_lowercase();
        if !signxline_core::email::email_is_valid(&format!("a@{domain}")) {
            return Err(format!("{domain:?} is no domain, such as example.com"));
        }
        out.push(domain);
    }
    out.sort();
    out.dedup();
    if out.is_empty() {
        return Err("name at least one domain".into());
    }
    Ok(out)
}

impl AccountProviders {
    pub fn new(oauth_url: Url, dev: bool, allow_private: bool) -> Self {
        Self {
            oauth_url,
            dev,
            allow_private,
            clients: Mutex::default(),
        }
    }
    pub(crate) fn oauth_url(&self) -> &Url {
        &self.oauth_url
    }
    fn client(&self, state: &OAuthState, p: &AccountProvider) -> Result<Client, OidcError> {
        if let Some((revision, client)) = self.clients.lock().unwrap().get(&p.account)
            && *revision == p.revision
        {
            return Ok(client.clone());
        }
        let owner = p.account.to_string();
        let secret = state
            .keyring
            .open_secret(SecretPurpose::LoginProvider, &owner, &p.client_secret)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .ok_or(OidcError::Secret)?;
        let config = Oidc {
            name: p.name.clone(),
            issuer: p.issuer.clone(),
            client_id: p.client_id.clone(),
            client_secret: Secret(secret),
            client_auth: if p.secret_in_body {
                ClientAuth::Post
            } else {
                ClientAuth::Basic
            },
            ca: vec![],
            callback: callback_url(&self.oauth_url, p.account),
            dev: self.dev,
            password_login: !p.required,
            guard: Some(self.allow_private),
        };
        let client = Client::new(Arc::new(config), state.clock.clone())?;
        let mut clients = self.clients.lock().unwrap();
        clients.insert(p.account, (p.revision, client.clone()));
        Ok(client)
    }
}

/// A provider as a page offers it.
pub(crate) struct Offer {
    pub name: String,
    pub issuer: String,
    /// Passwords are offered beside it.
    pub passwords: bool,
    account: Option<AccountId>,
}
impl Offer {
    pub fn server(state: &OAuthState) -> Option<Self> {
        state.oidc.as_deref().map(|p| Self {
            name: p.name.clone(),
            issuer: p.issuer.clone(),
            passwords: p.password_login(),
            account: None,
        })
    }
    pub fn account(state: &OAuthState, p: &AccountProvider) -> Self {
        Self {
            name: p.name.clone(),
            issuer: p.issuer.clone(),
            passwords: !p.required && state.oidc.as_ref().is_none_or(|s| s.password_login()),
            account: Some(p.account),
        }
    }
    /// The link that starts the sign-in of a pending request.
    pub fn link(&self, request_id: &str) -> String {
        let account = self.account.map(|a| format!("&amp;account={a}"));
        format!(
            r#"<p><a class="provider" href="{}?request_id={}{}">Continue with {}</a></p>"#,
            PATHS[0],
            pages::escape(request_id),
            account.unwrap_or_default(),
            pages::escape(&self.name)
        )
    }
    /// Names it to the console's login page.
    pub fn console_query(&self, switch: bool) -> String {
        let account = self.account.map(|a| format!("account={a}"));
        let parts = [switch.then(|| "switch=1".to_owned()), account];
        let parts: Vec<_> = parts.into_iter().flatten().collect();
        if parts.is_empty() {
            String::new()
        } else {
            format!("?{}", parts.join("&amp;"))
        }
    }
}

/// Whether the sign-in page asks for an organisation.
pub(crate) async fn offered(state: &OAuthState) -> Result<bool, StoreError> {
    if state.account_oidc.is_none() {
        return Ok(false);
    }
    let mut tx = state.store.begin_read().await?;
    tx.has_providers().await
}

/// The provider of `account`, if this server can use one.
pub(crate) async fn of_account(
    state: &OAuthState,
    account: AccountId,
) -> Result<Option<AccountProvider>, StoreError> {
    if state.account_oidc.is_none() {
        return Ok(None);
    }
    let mut tx = state.store.begin_read().await?;
    tx.account_provider(account).await
}

/// The provider that an address has to use, if any.
pub(crate) async fn required_for(
    tx: &mut dyn Tx,
    email: &str,
) -> Result<Option<AccountProvider>, StoreError> {
    Ok(tx.provider_of(email).await?.filter(|p| p.required))
}

/// What the page of an invitation for this address offers.
pub(crate) async fn offer_for(
    state: &OAuthState,
    tx: &mut dyn Tx,
    email: &str,
) -> Result<Option<Offer>, StoreError> {
    if state.account_oidc.is_some()
        && let Some(p) = tx.provider_of(email).await?
    {
        return Ok(Some(Offer::account(state, &p)));
    }
    Ok(Offer::server(state))
}

/// Whether a sign-in through `via` counts for a user with this stored
/// address, by what is set now. The server's own provider is no `via`.
pub(super) async fn vouches(
    tx: &mut dyn Tx,
    via: Option<&AccountProvider>,
    email: &str,
) -> Result<bool, StoreError> {
    let owner = tx.provider_of(email).await?;
    Ok(match (owner, via) {
        (Some(p), Some(via)) => p.revision == via.revision,
        (Some(p), None) => !p.required,
        (None, Some(_)) => false,
        (None, None) => true,
    })
}

pub(super) fn client(state: &OAuthState, account: &AccountProvider) -> Result<Client, PageError> {
    let providers = state.account_oidc.as_ref().ok_or(PageError::Expired)?;
    providers.client(state, account).map_err(|error| {
        tracing::error!(%error, account = %account.account, "login provider unusable");
        PageError::ServerError
    })
}

/// Tells someone to sign in at their organisation.
pub(crate) fn page(
    state: &OAuthState,
    p: &AccountProvider,
    request_id: &str,
    redirect_uri: &str,
) -> Response {
    let main = format!(
        "<h1>Sign in with {}</h1>\n<p>Your organisation has a login of its own.</p>\n{}",
        pages::escape(&p.name),
        Offer::account(state, p).link(request_id)
    );
    pages::client_page("Sign in", &main, redirect_uri)
}

fn ask(
    state: &OAuthState,
    pre: &Secret,
    request_id: &str,
    redirect_uri: &str,
    email: &str,
    alert: &str,
) -> Response {
    let alert = if alert.is_empty() {
        String::new()
    } else {
        format!("<p class=\"alert\" role=\"alert\">{alert}</p>\n")
    };
    let main = format!(
        r#"<h1>Sign in with your organisation</h1>
{alert}<form method="post" action="{ORGANISATION}">
<input type="hidden" name="request_id" value="{}">
<input type="hidden" name="csrf" value="{}">
<label for="email">Email address</label>
<input id="email" name="email" type="email" autocomplete="username" maxlength="320" required autofocus value="{}">
<button type="submit">Continue</button></form>"#,
        pages::escape(request_id),
        csrf::token(&state.keyring, pre.expose()).expose(),
        pages::escape(email)
    );
    pages::client_page("Sign in", &main, redirect_uri)
}

#[derive(serde::Deserialize)]
pub(super) struct Pending {
    request_id: String,
}

pub(super) async fn organisation(
    State(state): State<Arc<OAuthState>>,
    headers: axum::http::HeaderMap,
    Query(input): Query<Pending>,
) -> Result<Response, PageError> {
    let (pre, redirect_uri) = pending(&state, &headers, &input.request_id).await?;
    Ok(ask(&state, &pre, &input.request_id, &redirect_uri, "", ""))
}

async fn pending(
    state: &OAuthState,
    headers: &axum::http::HeaderMap,
    request_id: &str,
) -> Result<(Secret, String), PageError> {
    let pre = CookieKind::PreLogin
        .read(headers, state.dev_http)
        .ok_or(PageError::Forbidden)?;
    let (_, redirect_uri) = read_request(
        &*state.store,
        random::hash(request_id),
        random::hash(pre.expose()),
        state.clock.now(),
    )
    .await
    .map_err(db)?
    .ok_or(PageError::Expired)?;
    Ok((pre, redirect_uri))
}

#[derive(serde::Deserialize)]
pub(super) struct Address {
    request_id: String,
    csrf: String,
    email: String,
}

/// Finds the provider by the domain alone, so that the answer doesn't tell
/// who has a user.
pub(super) async fn find(
    State(state): State<Arc<OAuthState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: axum::http::HeaderMap,
    Form(input): Form<Address>,
) -> Result<Response, PageError> {
    let limit = state.limits.login_page_per_minute;
    state
        .limiter
        .check(
            Kind::OrganisationIp,
            &peer_key(peer),
            limit,
            state.clock.now(),
        )
        .map_err(PageError::TooManyAttempts)?;
    let pre = CookieKind::PreLogin
        .read(&headers, state.dev_http)
        .ok_or(PageError::Forbidden)?;
    if !csrf::verify(&state.keyring, pre.expose(), &input.csrf) {
        return Err(PageError::Forbidden);
    }
    let (pre, redirect_uri) = pending(&state, &headers, &input.request_id)
        .await
        .map(|(_, uri)| (pre, uri))?;
    let email = input.email.trim();
    let mut tx = state.store.begin_read().await.map_err(db)?;
    let found = tx.provider_of(email).await.map_err(db)?;
    drop(tx);
    Ok(match found {
        Some(p) => page(&state, &p, &input.request_id, &redirect_uri),
        None => ask(
            &state,
            &pre,
            &input.request_id,
            &redirect_uri,
            if email.len() <= crate::MAX_EMAIL_LEN {
                email
            } else {
                ""
            },
            "No organisation here uses this address. Check it, or go back and sign in another way.",
        ),
    })
}
