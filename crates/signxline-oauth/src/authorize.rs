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

use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{AppendHeaders, IntoResponse, Response};
use signxline_core::oauth::redirect_uri_registered;
use signxline_core::{IntegrationKeyId, Secret};
use signxline_store::{AuthRequest, IntegrationKey, Store, StoreError};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::csrf;
use crate::error::OAuthError;
use crate::pages::{LoginPage, PageError, server_error};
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
    headers: HeaderMap,
    query: Result<Query<Vec<(String, String)>>, QueryRejection>,
) -> Result<Response, Refused> {
    let Query(params) = query.map_err(|_| PageError::BadRequest)?;
    let (key, request) = check(&state, &params).await?;

    let now = state.clock.now();
    let expires_at = now
        .checked_add(REQUEST_LIFETIME)
        .ok_or(PageError::ServerError)?;
    let request_id = random::token();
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
    let pre = random::token();
    let set_pre = CookieKind::PreLogin
        .set(state.dev_http, &pre)
        .map_err(|e| server_error("cookie", &e))?;
    let bound = store_request(&*state.store, &pending, session.as_ref(), &pre, now)
        .await
        .map_err(|e| server_error("store", &e))?;

    match bound {
        Binding::Session(session_hash) => {
            Ok(continue_request(&state, request_id.expose(), session_hash))
        }
        Binding::PreLogin => {
            let csrf = csrf::token(&state.keyring, pre.expose());
            let page = LoginPage {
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

/// What a pending request is bound to once a live login session exists:
/// the next step of the flow. Task 11 replaces this with the TOTP step, the
/// consent page or the code; until then it answers `501` with an empty body,
/// so that nothing half works. A "live" session here is any unexpired one:
/// also one whose user has TOTP and has not passed it yet (every session
/// `/oauth/login` makes starts so), and one whose user was disabled since.
/// Task 11 must therefore check again here that the user is active, that
/// `totp_passed` holds for a user with TOTP (else only the TOTP form, spec
/// §7.3), and the key and the redirect URI.
pub(crate) fn continue_request(
    _state: &OAuthState,
    _request_id: &str,
    _session_hash: [u8; 32],
) -> Response {
    StatusCode::NOT_IMPLEMENTED.into_response()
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

    // From here every refusal redirects to the registered URI.
    let (client_state, state_too_long) = match param(params, "state") {
        Param::One(s) if s.len() > MAX_STATE_LEN => (None, true),
        Param::One(s) => (Some(s), false),
        _ => (None, false),
    };
    let redirect = |error: &'static str| {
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
enum Binding {
    /// The live login session with this hash.
    Session([u8; 32]),
    /// The new pre-login cookie.
    PreLogin,
}

/// Stores the request, in one transaction: bound to the session `session`
/// names if that session is live, else to the pre-login cookie `pre`.
async fn store_request(
    store: &dyn Store,
    pending: &Pending<'_>,
    session: Option<&Secret>,
    pre: &Secret,
    now: OffsetDateTime,
) -> Result<Binding, StoreError> {
    let mut tx = store.begin().await?;
    let live = match session {
        Some(cookie) => {
            let hash = random::hash(cookie.expose());
            tx.get_login_session(hash, now).await?.map(|_| hash)
        }
        None => None,
    };
    let (session_hash, binding) = match live {
        Some(hash) => (hash, Binding::Session(hash)),
        None => (random::hash(pre.expose()), Binding::PreLogin),
    };
    tx.insert_auth_request(&AuthRequest {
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
        let mut location = self.redirect_uri;
        if !location.ends_with(['?', '&']) {
            location.push(if location.contains('?') { '&' } else { '?' });
        }
        location.push_str("error=");
        percent_encode(self.error, &mut location);
        if let Some(state) = &self.state {
            location.push_str("&state=");
            percent_encode(state, &mut location);
        }
        match HeaderValue::from_str(&location) {
            Ok(value) => (StatusCode::FOUND, [(header::LOCATION, value)]).into_response(),
            Err(e) => server_error("redirect URI", &e).into_response(),
        }
    }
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
    use super::{Param, challenge_well_formed, param, percent_encode, pkce};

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
}
