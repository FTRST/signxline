//! `GET /oauth/auth` (spec §7.3; RFC 6749 §4.1.1, RFC 7636 §4.3): checks an
//! authorization request, stores it as a pending request for 10 minutes,
//! and either binds it to the browser's live login session or shows the
//! login form under a new pre-login cookie.
//!
//! The order of the checks matters. Until the request names a known
//! integration key (`client_id`) and one of its registered redirect URIs,
//! exactly, every refusal is an error page and never a redirect: nothing
//! else of the request can be trusted to send the browser anywhere. After
//! that, every refusal redirects to that URI with `error` and, if the
//! client sent one, `state`.
//!
//! A parameter sent twice is invalid (RFC 6749 §3.1). No log line holds a
//! cookie, a request ID or a parameter's value.
//!
//! Once the request is bound to a live login session, [`continue_request`]
//! takes the flow on: the TOTP page, the consent page or the code. The TOTP
//! and consent forms are checked as far as the flow by [`posted`].

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::rejection::{FormRejection, QueryRejection};
use axum::extract::{ConnectInfo, Form, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{AppendHeaders, IntoResponse, Response};
use signxline_core::oauth::redirect_uri_registered;
use signxline_core::{IntegrationKeyId, SealedSecret, Secret};
use signxline_store::{
    AuthRequest, Consent, IntegrationKey, LoginSession, Store, StoreError, UserStatus,
};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::code;
use crate::csrf;
use crate::error::OAuthError;
use crate::pages::{ConsentPage, LoginPage, PageError, TotpPage, server_error};
use crate::random;
use crate::scopes::check_requested;
use crate::session::CookieKind;
use crate::state::OAuthState;

/// How long a pending request lasts (spec §7.3).
pub const REQUEST_LIFETIME: Duration = Duration::minutes(10);

/// The only `response_type` offered (D-0121).
const RESPONSE_TYPE_CODE: &str = "code";

/// The only `code_challenge_method` accepted: `plain` is refused.
const PKCE_S256: &str = "S256";

/// The `error` of a refused response type (RFC 6749 §4.1.2.1).
const UNSUPPORTED_RESPONSE_TYPE: &str = "unsupported_response_type";

/// The longest `state` accepted, in bytes. It is stored with the pending
/// request and echoed, percent-encoded, in a redirect's `Location`; a longer
/// one is refused with `invalid_request` and not echoed.
pub const MAX_STATE_LEN: usize = 1024;

/// A parameter as the request holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Param<'a> {
    /// Not sent, or sent once with an empty value (RFC 6749 §3.1: a
    /// parameter without a value is treated as omitted).
    Absent,
    /// Sent once, not empty.
    One(&'a str),
    /// Sent more than once, with any values.
    Repeated,
}

/// How `name` appears in `params`.
pub(crate) fn param<'a>(params: &'a [(String, String)], name: &str) -> Param<'a> {
    let mut found = params.iter().filter(|(key, _)| key == name);
    let Some((_, value)) = found.next() else {
        return Param::Absent;
    };
    if found.next().is_some() {
        Param::Repeated
    } else if value.is_empty() {
        Param::Absent
    } else {
        Param::One(value.as_str())
    }
}

/// `GET /oauth/auth`.
pub(crate) async fn authorize(
    State(state): State<Arc<OAuthState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    query: Result<Query<Vec<(String, String)>>, QueryRejection>,
) -> Result<Response, Refused> {
    crate::limits::check_login_page(&state, peer, state.clock.now())?;
    let Query(params) = query.map_err(|_| PageError::BadRequest)?;
    let (key, request) = check(&state, &params).await?;

    let now = state.clock.now();
    let expires_at = now
        .checked_add(REQUEST_LIFETIME)
        .ok_or(PageError::ServerError)?;
    let pre = random::token();
    let request_id = crate::oidc::request_id(&state, pre.expose());
    let pending = Pending {
        id_hash: random::hash(request_id.expose()),
        key: &key,
        request: &request,
        expires_at,
    };
    // `prompt=login` ignores a live session (spec §7.3).
    let session = if request.force_login {
        None
    } else {
        CookieKind::Session.read(&headers, state.dev_http)
    };

    let set_pre = CookieKind::PreLogin
        .set(state.dev_http, &pre)
        .map_err(|e| server_error("cookie", &e))?;
    let bound = store_request(&*state.store, &pending, session.as_ref(), &pre, now)
        .await
        .map_err(|e| server_error("store", &e))?;

    match bound {
        Binding::Session(live) => Ok(continue_request(&state, request_id.expose(), live).await),
        Binding::PreLogin => {
            let csrf = csrf::token(&state.keyring, pre.expose());
            let organisation = crate::oidc::offered(&state)
                .await
                .map_err(|e| server_error("store", &e))?;
            let page = LoginPage {
                signup: state.signup.enabled,
                oidc: crate::oidc::Offer::server(&state).as_ref(),
                organisation,
                key_name: &key.name,
                request_id: request_id.expose(),
                csrf: csrf.expose(),
                email: "",
                failed: false,
                redirect_uri: &request.redirect_uri,
            }
            .render();
            Ok((AppendHeaders([(header::SET_COOKIE, set_pre)]), page).into_response())
        }
    }
}

/// The next step of the flow for the pending request `request_id`, bound
/// to the login session whose cookie value is `session` (spec §7.3), in
/// this order:
///
/// 1. the session must be live, else `Expired`;
/// 2. its user must exist and be active, else the session is deleted and
///    the answer is `Expired` with the session cookie deleted;
/// 3. the request must be bound to that session and live, else `Expired`;
/// 4. its integration key must exist and still hold its redirect URI, else
///    an error page, never a redirect; and the user must be one that the key
///    is for, else the same;
/// 5. a user with TOTP whose session has not passed it gets the TOTP page
///    only: such a session never reaches consent or a code;
/// 6. consent that does not cover every scope of the request: the consent
///    page;
/// 7. else the code is issued ([`code::issue`], which checks the session,
///    its user and TOTP again in the transaction that stores the code).
///
/// Every store transaction ends before a page is rendered.
pub(crate) async fn continue_request(
    state: &OAuthState,
    request_id: &str,
    session: &Secret,
) -> Response {
    let now = state.clock.now();
    let session_hash = random::hash(session.expose());
    let request_hash = random::hash(request_id);
    let flow = match load_flow(&*state.store, session_hash, request_hash, now).await {
        Err(e) => return server_error("store", &e).into_response(),
        Ok(Err(refusal)) => return refusal.respond(state.dev_http),
        Ok(Ok(flow)) => flow,
    };

    let csrf = csrf::token(&state.keyring, session.expose());
    if flow.totp.is_some() && !flow.session.totp_passed {
        return TotpPage {
            request_id,
            csrf: csrf.expose(),
            failed: false,
            redirect_uri: flow.redirect_uri(),
        }
        .render();
    }
    let Some(client) = &flow.client else {
        return crate::console::issue(state, request_hash, &flow.session).await;
    };
    let covered = match &client.consent {
        Some(consent) => client.request.scopes.is_subset(&consent.scopes),
        None => false,
    };
    if !covered {
        return ConsentPage {
            key_name: &client.key.name,
            scopes: &client.request.scopes,
            request_id,
            csrf: csrf.expose(),
            redirect_uri: flow.redirect_uri(),
        }
        .render();
    }
    code::issue(state, flow.session.user_id, request_hash, session_hash, now).await
}

/// What the flow of one pending request stands on, read in one
/// transaction: the live session, the request bound to it, its integration
/// key (which still holds the request's redirect URI), and the user's TOTP
/// secret and consent. The session's user was active when it was read. No
/// `Debug`: it holds the sealed TOTP secret and the client's `state`.
pub(crate) struct Flow {
    pub session: LoginSession,
    pub client: Option<ClientFlow>,
    /// The user's sealed TOTP secret; `None` when TOTP is off.
    pub totp: Option<SealedSecret>,
}

impl Flow {
    pub fn redirect_uri(&self) -> &str {
        self.client
            .as_ref()
            .map_or(crate::console::HOME, |c| &c.request.redirect_uri)
    }
}

pub(crate) struct ClientFlow {
    pub request: AuthRequest,
    pub key: IntegrationKey,
    /// The user's consent for the key, if any.
    pub consent: Option<Consent>,
}

/// Why the flow of a pending request cannot go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FlowError {
    /// No live login session.
    NoSession,
    /// The session's user does not exist or is not active; the session has
    /// been deleted.
    Inactive,
    /// The request is unknown, bound to another session, or expired.
    NoRequest,
    /// The request's integration key is gone or no longer holds its
    /// redirect URI.
    BadKey,
    /// The key is for the members of its account, and the user isn't one.
    Stranger,
}

impl FlowError {
    /// Logs the refusal by its kind and answers its error page; never a
    /// redirect.
    pub(crate) fn respond(self, dev_http: bool) -> Response {
        let (error, reason) = match self {
            FlowError::NoSession => (PageError::Expired, "no login session"),
            FlowError::Inactive => (PageError::Expired, "user not active"),
            FlowError::NoRequest => (PageError::Expired, "no pending request"),
            FlowError::BadKey => (PageError::BadRequest, "integration key"),
            FlowError::Stranger => (PageError::MembersOnly, "not a member of the key's account"),
        };
        let error = refused(error, reason);
        if self == FlowError::Inactive {
            let delete = CookieKind::Session.delete(dev_http);
            return (AppendHeaders([(header::SET_COOKIE, delete)]), error).into_response();
        }
        error.into_response()
    }
}

/// Reads the flow of the request `request_hash` bound to the session
/// `session_hash`, checking steps 1 to 4 of [`continue_request`] in that
/// order. A session whose user is missing or not active is deleted, in the
/// same transaction, which is committed then; every other path rolls back.
/// The transaction ends before this returns.
pub(crate) async fn load_flow(
    store: &dyn Store,
    session_hash: [u8; 32],
    request_hash: [u8; 32],
    now: OffsetDateTime,
) -> Result<Result<Flow, FlowError>, StoreError> {
    let mut tx = store.begin().await?;
    let Some(session) = tx.get_login_session(session_hash, now).await? else {
        tx.rollback().await?;
        return Ok(Err(FlowError::NoSession));
    };
    let active = tx
        .get_user(session.user_id)
        .await?
        .is_some_and(|user| user.status == UserStatus::Active);
    if !active {
        tx.delete_login_session(session_hash).await?;
        tx.commit().await?;
        return Ok(Err(FlowError::Inactive));
    }
    let client = if tx.console_pending(request_hash, session_hash, now).await? {
        None
    } else {
        let Some(request) = tx.get_auth_request(request_hash, session_hash, now).await? else {
            tx.rollback().await?;
            return Ok(Err(FlowError::NoRequest));
        };
        let key = tx
            .get_integration_key(request.integration_key_id)
            .await?
            .filter(|key| {
                !key.disabled && redirect_uri_registered(&key.redirect_uris, &request.redirect_uri)
            });
        let Some(key) = key else {
            tx.rollback().await?;
            return Ok(Err(FlowError::BadKey));
        };
        if !crate::reach::admits(&mut *tx, &key, session.user_id).await? {
            tx.rollback().await?;
            return Ok(Err(FlowError::Stranger));
        }
        let consent = tx.get_consent(session.user_id, key.id).await?;
        Some(ClientFlow {
            request,
            key,
            consent,
        })
    };
    let totp = tx
        .get_totp(session.user_id)
        .await?
        .map(|(sealed, _)| sealed);

    tx.rollback().await?;
    Ok(Ok(Flow {
        session,
        client,
        totp,
    }))
}

/// A form posted after the password (the TOTP form or the consent form),
/// checked as far as its flow. No `Debug`: it holds the session cookie, the
/// request ID and the form.
pub(crate) struct Posted {
    /// The session cookie's value.
    pub session: Secret,
    /// The form's parameters.
    pub params: Vec<(String, String)>,
    pub request_id: String,
    pub flow: Flow,
    pub now: OffsetDateTime,
}

/// Why a form posted after the password was refused before its own step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotPosted {
    /// An error page, logged already.
    Page(PageError),
    /// The flow cannot go on.
    Flow(FlowError),
}

impl NotPosted {
    /// The answer: the error page, with the session cookie deleted where
    /// [`FlowError::respond`] deletes it.
    pub(crate) fn respond(self, dev_http: bool) -> Response {
        match self {
            NotPosted::Page(error) => error.into_response(),
            NotPosted::Flow(error) => error.respond(dev_http),
        }
    }
}

/// Checks a form posted after the password, in this order: the session
/// cookie (none: `Expired`); the form's CSRF token, bound to that cookie
/// (missing, sent twice or wrong: `Forbidden`); then, through
/// [`load_flow`], the live session, its active user, the request bound to
/// it and the integration key with its redirect URI. Nothing else of the
/// form is read before the token matches.
pub(crate) async fn posted(
    state: &OAuthState,
    headers: &HeaderMap,
    form: Result<Form<Vec<(String, String)>>, FormRejection>,
) -> Result<Posted, NotPosted> {
    let page = |error: PageError, reason: &'static str| NotPosted::Page(refused(error, reason));
    let Some(session) = CookieKind::Session.read(headers, state.dev_http) else {
        return Err(page(PageError::Expired, "no session cookie"));
    };
    // A body that is not a form carries no token either.
    let Ok(Form(params)) = form else {
        return Err(page(PageError::Forbidden, "no CSRF token"));
    };
    let Param::One(given) = param(&params, "csrf") else {
        return Err(page(PageError::Forbidden, "no CSRF token"));
    };
    if !csrf::verify(&state.keyring, session.expose(), given) {
        return Err(page(PageError::Forbidden, "wrong CSRF token"));
    }
    let Param::One(request_id) = param(&params, "request_id") else {
        return Err(page(PageError::Expired, "no pending request"));
    };
    let request_id = request_id.to_owned();
    let now = state.clock.now();
    let session_hash = random::hash(session.expose());
    let request_hash = random::hash(&request_id);
    let flow = match load_flow(&*state.store, session_hash, request_hash, now).await {
        Err(e) => return Err(NotPosted::Page(server_error("store", &e))),
        Ok(Err(refusal)) => return Err(NotPosted::Flow(refusal)),
        Ok(Ok(flow)) => flow,
    };
    Ok(Posted {
        session,
        params,
        request_id,
        flow,
        now,
    })
}

/// Logs a refusal of a step of the flow by its kind only, and returns it.
pub(crate) fn refused(error: PageError, reason: &'static str) -> PageError {
    tracing::info!(reason, "sign-in refused");
    error
}

/// A checked request, before it is stored.
struct Checked {
    redirect_uri: String,
    /// The recognised scopes, by name.
    scopes: std::collections::BTreeSet<String>,
    state: Option<String>,
    code_challenge: Option<String>,
    force_login: bool,
}

/// The checks of §7.3, in order. Returns the integration key and the
/// request to store.
async fn check(
    state: &OAuthState,
    params: &[(String, String)],
) -> Result<(IntegrationKey, Checked), Refused> {
    // Until the key and the redirect URI are known: error pages only.
    let Param::One(client_id) = param(params, "client_id") else {
        return Err(PageError::BadRequest.into());
    };
    let client_id: IntegrationKeyId = client_id.parse().map_err(|_| PageError::BadRequest)?;
    let Param::One(redirect_uri) = param(params, "redirect_uri") else {
        return Err(PageError::BadRequest.into());
    };
    let (key, secrets) = read_client(&*state.store, client_id)
        .await
        .map_err(|e| server_error("store", &e))?;
    let key = key.ok_or(PageError::BadRequest)?;
    if !redirect_uri_registered(&key.redirect_uris, redirect_uri) {
        return Err(PageError::BadRequest.into());
    }

    // From here every refusal redirects to the registered URI. But anybody with
    // an account can register one for a `members_only` key, and who asks isn't
    // known yet: an error page then, so that no link here leads strangers away.
    let (client_state, state_too_long) = match param(params, "state") {
        Param::One(s) if s.len() > MAX_STATE_LEN => (None, true),
        Param::One(s) => (Some(s), false),
        _ => (None, false),
    };
    let redirect = |error: &'static str| {
        if key.members_only {
            tracing::info!(error, "authorization request refused");
            return Refused::Page(PageError::BadRequest);
        }
        Refused::Redirect(ErrorRedirect {
            redirect_uri: redirect_uri.to_owned(),
            error,
            state: client_state.map(str::to_owned),
        })
    };
    let invalid_request = || redirect(OAuthError::InvalidRequest.code());
    // A `state` too long to echo is refused first, and not echoed.
    if state_too_long {
        return Err(invalid_request());
    }

    match param(params, "response_type") {
        Param::One(RESPONSE_TYPE_CODE) => {}
        Param::One(_) => return Err(redirect(UNSUPPORTED_RESPONSE_TYPE)),
        Param::Absent | Param::Repeated => return Err(invalid_request()),
    }

    // A missing scope is checked as an empty one: `invalid_scope`.
    let requested = match param(params, "scope") {
        Param::Repeated => return Err(invalid_request()),
        Param::One(scope) => check_requested(scope, &key.allowed_scopes),
        Param::Absent => check_requested("", &key.allowed_scopes),
    }
    .map_err(|e| redirect(e.code()))?;

    let code_challenge = pkce(
        param(params, "code_challenge"),
        param(params, "code_challenge_method"),
    )
    .ok_or_else(invalid_request)?;
    // A public key (no client secret) must use PKCE (spec §7.3).
    if secrets.is_empty() && code_challenge.is_none() {
        return Err(invalid_request());
    }

    if param(params, "state") == Param::Repeated {
        return Err(invalid_request());
    }
    // Only `login` has a meaning; other values are ignored. `prompt` may
    // list several values, space-separated (OpenID Connect Core §3.1.2.1).
    let force_login = match param(params, "prompt") {
        Param::Repeated => return Err(invalid_request()),
        Param::One(prompt) => prompt.split(' ').any(|p| p == "login"),
        Param::Absent => false,
    };

    // The request named the key and one of its URIs: its unrecognised
    // scopes may be logged (D-0124).
    state
        .scope_log
        .log_unrecognised(key.id, &requested.unrecognised);
    let checked = Checked {
        redirect_uri: redirect_uri.to_owned(),
        scopes: requested
            .recognised
            .iter()
            .map(|s| s.as_str().to_owned())
            .collect(),
        state: client_state.map(str::to_owned),
        code_challenge: code_challenge.map(str::to_owned),
        force_login,
    };
    Ok((key, checked))
}

/// The PKCE parameters (RFC 7636 §4.3): both absent, or a challenge of 43
/// to 128 unreserved characters with the method `S256`. `None` for anything
/// else (a method without a challenge, a challenge without a method, which
/// would mean `plain`, another method, a malformed challenge, either sent
/// twice); `Some(None)` when PKCE is not used.
fn pkce<'a>(challenge: Param<'a>, method: Param<'a>) -> Option<Option<&'a str>> {
    match (challenge, method) {
        (Param::Absent, Param::Absent) => Some(None),
        (Param::One(challenge), Param::One(PKCE_S256)) if challenge_well_formed(challenge) => {
            Some(Some(challenge))
        }
        _ => None,
    }
}

/// RFC 7636 §4.2: `code-challenge = 43*128unreserved`.
fn challenge_well_formed(challenge: &str) -> bool {
    (43..=128).contains(&challenge.len())
        && challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

/// The pending request's parts, ready to store.
struct Pending<'a> {
    id_hash: [u8; 32],
    key: &'a IntegrationKey,
    request: &'a Checked,
    expires_at: OffsetDateTime,
}

/// What the stored request was bound to.
enum Binding<'s> {
    /// The live login session whose cookie value this is.
    Session(&'s Secret),
    /// The new pre-login cookie.
    PreLogin,
}

/// Stores the request, in one transaction: bound to the session `session`
/// names if that session is live, else to the pre-login cookie `pre`.
async fn store_request<'s>(
    store: &dyn Store,
    pending: &Pending<'_>,
    session: Option<&'s Secret>,
    pre: &Secret,
    now: OffsetDateTime,
) -> Result<Binding<'s>, StoreError> {
    let mut tx = store.begin().await?;
    let live = match session {
        Some(cookie) => {
            let hash = random::hash(cookie.expose());
            tx.get_login_session(hash, now)
                .await?
                .map(|_| (hash, cookie))
        }
        None => None,
    };
    let (session_hash, binding) = match live {
        Some((hash, cookie)) => (hash, Binding::Session(cookie)),
        None => (random::hash(pre.expose()), Binding::PreLogin),
    };
    tx.insert_auth_request(&AuthRequest {
        force_login_at: pending.request.force_login.then_some(now),
        id_hash: pending.id_hash,
        session_hash,
        integration_key_id: pending.key.id,
        redirect_uri: pending.request.redirect_uri.clone(),
        scopes: pending.request.scopes.clone(),
        state: pending.request.state.clone(),
        code_challenge: pending.request.code_challenge.clone(),
        expires_at: pending.expires_at,
    })
    .await?;
    tx.commit().await?;
    Ok(binding)
}

/// The integration key `id` and its client secrets, in one transaction that
/// ends before this returns.
async fn read_client(
    store: &dyn Store,
    id: IntegrationKeyId,
) -> Result<(Option<IntegrationKey>, Vec<(Uuid, [u8; 32])>), StoreError> {
    let mut tx = store.begin().await?;
    let key = tx.get_integration_key(id).await?;
    let key = key.filter(|k| !k.disabled);
    let secrets = if key.is_some() {
        tx.client_secret_hashes(id).await?
    } else {
        Vec::new()
    };
    tx.rollback().await?;
    Ok((key, secrets))
}

/// Why `/oauth/auth` refused a request. No `Debug`: it holds the client's
/// `state`.
pub(crate) enum Refused {
    /// Before the key and the redirect URI are known, or the server failed:
    /// an error page.
    Page(PageError),
    /// After: a redirect to the registered URI.
    Redirect(ErrorRedirect),
}

impl From<PageError> for Refused {
    fn from(e: PageError) -> Self {
        Refused::Page(e)
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        match self {
            Refused::Page(e) => e.into_response(),
            Refused::Redirect(r) => r.into_response(),
        }
    }
}

/// An error redirect (RFC 6749 §4.1.2.1): `302` to the registered redirect
/// URI with `error` and, if the client sent one, `state`.
pub(crate) struct ErrorRedirect {
    redirect_uri: String,
    error: &'static str,
    state: Option<String>,
}

impl IntoResponse for ErrorRedirect {
    fn into_response(self) -> Response {
        let mut params = vec![("error", self.error)];
        if let Some(state) = &self.state {
            params.push(("state", state.as_str()));
        }
        let location = redirect_location(&self.redirect_uri, &params);
        match HeaderValue::from_str(&location) {
            Ok(value) => (StatusCode::FOUND, [(header::LOCATION, value)]).into_response(),
            Err(e) => server_error("redirect URI", &e).into_response(),
        }
    }
}

/// `redirect_uri` with `params` added to its query, in order: after `?`,
/// or after `&` when the URI has a query already, which is kept. Each value
/// is percent-encoded ([`percent_encode`]); the names are fixed texts of
/// this crate.
pub(crate) fn redirect_location(redirect_uri: &str, params: &[(&str, &str)]) -> String {
    let mut location = redirect_uri.to_owned();
    if !location.ends_with(['?', '&']) {
        location.push(if location.contains('?') { '&' } else { '?' });
    }
    for (i, (name, value)) in params.iter().enumerate() {
        if i > 0 {
            location.push('&');
        }
        location.push_str(name);
        location.push('=');
        percent_encode(value, &mut location);
    }
    location
}

/// Appends `s` to `out` with every byte but RFC 3986 `unreserved`
/// percent-encoded, so that a value cannot end its parameter.
fn percent_encode(s: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Param, challenge_well_formed, param, percent_encode, pkce, redirect_location};

    fn params(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn param_absent_one_repeated() {
        let p = params(&[("a", "1"), ("b", ""), ("c", "x"), ("c", "x"), ("d", "")]);
        assert_eq!(param(&p, "a"), Param::One("1"));
        assert_eq!(param(&p, "b"), Param::Absent);
        assert_eq!(param(&p, "c"), Param::Repeated);
        assert_eq!(param(&p, "z"), Param::Absent);
        let p = params(&[("d", ""), ("d", "x")]);
        assert_eq!(param(&p, "d"), Param::Repeated);
    }

    #[test]
    fn pkce_cases() {
        let good = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(pkce(Param::Absent, Param::Absent), Some(None));
        assert_eq!(pkce(Param::One(good), Param::One("S256")), Some(Some(good)));
        for (challenge, method) in [
            (Param::One(good), Param::One("plain")),
            (Param::One(good), Param::One("s256")),
            (Param::One(good), Param::Absent),
            (Param::Absent, Param::One("S256")),
            (Param::One(good), Param::Repeated),
            (Param::Repeated, Param::One("S256")),
            (Param::One(&good[..42]), Param::One("S256")),
        ] {
            assert_eq!(pkce(challenge, method), None, "{challenge:?} {method:?}");
        }
        assert!(challenge_well_formed(&"a".repeat(128)));
        assert!(!challenge_well_formed(&"a".repeat(129)));
        assert!(!challenge_well_formed(&format!("{}+", &good[..42])));
    }

    #[test]
    fn percent_encode_keeps_unreserved_only() {
        let mut out = String::new();
        percent_encode("aZ09-._~ &=/?#%é", &mut out);
        assert_eq!(out, "aZ09-._~%20%26%3D%2F%3F%23%25%C3%A9");
    }

    #[test]
    fn redirect_location_keeps_the_query() {
        let params = [("code", "a-b_c"), ("state", "x y&z")];
        for (uri, expected) in [
            (
                "https://app.example.test/cb",
                "https://app.example.test/cb?code=a-b_c&state=x%20y%26z",
            ),
            (
                "https://app.example.test/cb?t=1",
                "https://app.example.test/cb?t=1&code=a-b_c&state=x%20y%26z",
            ),
            (
                "https://app.example.test/cb?",
                "https://app.example.test/cb?code=a-b_c&state=x%20y%26z",
            ),
            (
                "https://app.example.test/cb?t=1&",
                "https://app.example.test/cb?t=1&code=a-b_c&state=x%20y%26z",
            ),
        ] {
            assert_eq!(redirect_location(uri, &params), expected, "{uri}");
        }
        assert_eq!(
            redirect_location("https://app.example.test/cb", &params[..1]),
            "https://app.example.test/cb?code=a-b_c"
        );
    }
}
