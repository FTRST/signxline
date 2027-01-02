//! `POST /oauth/login` (spec §7.3): the password step of the authorization
//! code flow.
//!
//! The order of the checks matters. The rate limit of the client's address
//! comes first, before the body is read (spec §8.3). The pre-login cookie
//! and the form's CSRF token come next, and nothing else of the form is
//! read until they match. Then the pending request must be bound to that
//! cookie and live. Then the rate limit of the email address, lower-case,
//! for every attempt alike; or, for a browser with a valid device cookie
//! for that address, the limit of that device at that address. Over either
//! limit: `429` with `Retry-After` and a page that repeats nothing of the
//! form.
//! Then the credentials: a wrong email, a wrong password, a user without a
//! password and a user who is not active all get the same page with the
//! same message, after one argon2 check each (a dummy one when there is no
//! hash to check), run in `spawn_blocking` with no store transaction open.
//!
//! On success a new login session is made, with a new random ID (no session
//! fixation), the pending request is rebound to it, an older session the
//! browser sent is deleted, and the pre-login cookie is deleted. A user
//! without TOTP has then signed in, and gets a fresh device cookie for the
//! user's address; a user with TOTP gets it from the TOTP step. The flow
//! then goes on as `continue_request` decides: the TOTP page, the consent
//! page or the code.
//!
//! No log line holds a cookie, a token, a password, an email or a request
//! ID.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Form, FromRequest, Request, State};
use axum::response::Response;
use signxline_core::Secret;
use signxline_store::{LoginSession, Store, StoreError, User, UserStatus};
use time::OffsetDateTime;

use crate::authorize::{Param, continue_request, param};
use crate::csrf;
use crate::limits::{Kind, RetryAfter, device_bucket, email_bucket, peer_key};
use crate::pages::{LoginPage, PageError, server_error};
use crate::password::{dummy_verify, verify_password};
use crate::random;
use crate::session::{
    CookieKind, SESSION_LIFETIME, device_cookie, device_id_for, set_cookies_first,
};
use crate::state::OAuthState;

/// The longest email address checked (RFC 5321 §4.5.3.1: 64 + 1 + 255);
/// a longer one is a wrong one.
pub const MAX_EMAIL_LEN: usize = 320;

/// The longest password checked, in bytes; a longer one is a wrong one.
pub const MAX_PASSWORD_LEN: usize = 1024;

/// `POST /oauth/login` with the form `request_id`, `csrf`, `email` and
/// `password`, each exactly once.
pub(crate) async fn login(
    State(state): State<Arc<OAuthState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
) -> Result<Response, PageError> {
    if state.oidc.as_ref().is_some_and(|p| !p.password_login()) {
        return Err(PageError::Forbidden);
    }
    let dev_http = state.dev_http;
    let per_minute = state.limits.login_per_minute;

    // The client address's rate limit, before the body is read.
    let now = state.clock.now();
    state
        .limiter
        .check(Kind::LoginIp, &peer_key(peer), per_minute, now)
        .map_err(limited)?;
    let headers = request.headers().clone();

    // The cookie and the CSRF token, before anything else of the form.
    let Some(pre) = CookieKind::PreLogin.read(&headers, dev_http) else {
        return Err(refused(PageError::Forbidden, "no pre-login cookie"));
    };
    // A body that is not a form carries no token either.
    let form: Result<Form<Vec<(String, String)>>, _> = Form::from_request(request, &()).await;
    let Ok(Form(params)) = form else {
        return Err(refused(PageError::Forbidden, "no CSRF token"));
    };
    let Param::One(given) = param(&params, "csrf") else {
        return Err(refused(PageError::Forbidden, "no CSRF token"));
    };
    if !csrf::verify(&state.keyring, pre.expose(), given) {
        return Err(refused(PageError::Forbidden, "wrong CSRF token"));
    }

    // The pending request, bound to this cookie and live.
    let Param::One(request_id) = param(&params, "request_id") else {
        return Err(refused(PageError::Expired, "no pending request"));
    };
    let id_hash = random::hash(request_id);
    let pre_hash = random::hash(pre.expose());
    let (key_name, redirect_uri) = read_request(&*state.store, id_hash, pre_hash, now)
        .await
        .map_err(|e| server_error("store", &e))?
        .ok_or_else(|| refused(PageError::Expired, "no pending request"))?;

    // The credentials.
    let email = match param(&params, "email") {
        Param::One(email) => Some(email),
        _ => None,
    };
    // The email address's rate limit, before any user is looked up or any
    // password checked (OWASP's "device cookies"). A browser that sends a
    // valid device cookie for that address, one it got by signing in there
    // before, takes from its own bucket for the address and not from the
    // address's: so nobody without that cookie can lock that device out by
    // emptying the address's bucket. Any other attempt (no device cookie,
    // one for another address, a forged one) takes from the address's
    // bucket as before: every such attempt counts, whether a user has the
    // address or not, so that a `429` tells nothing of who exists. An
    // address too long to be looked up is never checked: it takes nothing.
    // Over either limit: the same page.
    let device = CookieKind::Device.read(&headers, dev_http);
    if let Some(email) = email.filter(|e| e.len() <= MAX_EMAIL_LEN) {
        let known = device
            .as_ref()
            .and_then(|d| device_id_for(&state.keyring, d.expose(), email));
        let (kind, bucket) = match known {
            Some(device_id) => (Kind::LoginDevice, device_bucket(&device_id, email)),
            None => (Kind::LoginEmail, email_bucket(email)),
        };
        state
            .limiter
            .check(kind, &bucket, per_minute, now)
            .map_err(limited)?;
    }
    // Whether the address has a user makes no difference here.
    if let Some(email) = email {
        let found = required(&state, email)
            .await
            .map_err(|e| server_error("store", &e))?;
        if let Some(p) = found {
            tracing::info!(reason = "organisation", "sign-in refused");
            return Ok(crate::oidc::page(&state, &p, request_id, &redirect_uri));
        }
    }
    let password = match param(&params, "password") {
        Param::One(password) => Some(password),
        _ => None,
    };
    let Some(user) = check_credentials(&state, email, password).await? else {
        tracing::info!(reason = "credentials", "sign-in refused");
        let csrf = csrf::token(&state.keyring, pre.expose());
        // The email may be shown again, escaped; the password never.
        let shown = email.filter(|e| e.len() <= MAX_EMAIL_LEN).unwrap_or("");
        let organisation = crate::oidc::offered(&state)
            .await
            .map_err(|e| server_error("store", &e))?;
        return Ok(LoginPage {
            signup: state.signup.enabled,
            oidc: crate::oidc::Offer::server(&state).as_ref(),
            organisation,
            key_name: &key_name,
            request_id,
            csrf: csrf.expose(),
            email: shown,
            failed: true,
            redirect_uri: &redirect_uri,
        }
        .render());
    };

    // A new session with a new ID, the request rebound to it, and the
    // browser's older session, if it sent one, deleted.
    let session_id = random::token();
    let set_session = CookieKind::Session
        .set(dev_http, &session_id)
        .map_err(|e| server_error("cookie", &e))?;
    let expires_at = now
        .checked_add(SESSION_LIFETIME)
        .ok_or(PageError::ServerError)?;
    let session = LoginSession {
        session_hash: random::hash(session_id.expose()),
        user_id: user.id,
        created_at: now,
        expires_at,
        totp_passed: false,
        totp_failures: 0,
    };
    let old = CookieKind::Session
        .read(&headers, dev_http)
        .map(|old| random::hash(old.expose()));
    let started = start_session(&state, &session, id_hash, pre_hash, old)
        .await
        .map_err(|e| server_error("store", &e))?;
    let Some(has_totp) = started else {
        // The transaction was rolled back: the new session is not stored.
        return Err(refused(PageError::Expired, "pending request rebound"));
    };

    // The new session cookie and the pre-login cookie's deletion come before
    // any cookie the next step sets, so that a deletion there wins. Sign-in
    // is complete here only for a user without TOTP: then a fresh device
    // cookie for the user's address marks this browser as one that signed
    // in there, also when it sent one (renewed for its full lifetime). A
    // user with TOTP gets it from the TOTP step, once a code has passed.
    let mut cookies = vec![set_session, CookieKind::PreLogin.delete(dev_http)];
    if !has_totp {
        let value = device_cookie(&state.keyring, &user.email);
        let set_device = CookieKind::Device
            .set(dev_http, &value)
            .map_err(|e| server_error("cookie", &e))?;
        cookies.push(set_device);
    }
    let next = continue_request(&state, request_id, &session_id).await;
    Ok(set_cookies_first(cookies, next))
}

async fn required(
    state: &OAuthState,
    email: &str,
) -> Result<Option<signxline_store::AccountProvider>, StoreError> {
    let mut tx = state.store.begin_read().await?;
    crate::oidc::required_for(&mut *tx, email).await
}

/// Logs a refusal by its kind only, and returns it.
fn refused(error: PageError, reason: &'static str) -> PageError {
    tracing::info!(reason, "sign-in refused");
    error
}

/// A refusal over a rate limit, logged by its kind only.
fn limited(wait: RetryAfter) -> PageError {
    refused(PageError::TooManyAttempts(wait), "rate limit")
}

/// The user whose email and password these are, if the user is active.
/// `None` for every failure alike: no email or password, one too long, an
/// unknown email, a user without a password, a wrong password, or a user
/// who is not active (whose password is checked all the same). Exactly one
/// argon2 check runs either way, in `spawn_blocking`, after the store's
/// transaction has ended.
async fn check_credentials(
    state: &OAuthState,
    email: Option<&str>,
    password: Option<&str>,
) -> Result<Option<User>, PageError> {
    let email = email.filter(|e| e.len() <= MAX_EMAIL_LEN);
    let password = password
        .filter(|p| p.len() <= MAX_PASSWORD_LEN)
        .map(|p| Secret(p.to_owned()));
    let user = match email {
        Some(email) => find_user(&*state.store, email)
            .await
            .map_err(|e| server_error("store", &e))?,
        None => None,
    };
    let hash = user.as_ref().and_then(|u| u.password_hash.clone());
    let matched = tokio::task::spawn_blocking(move || match (hash, password) {
        (Some(hash), Some(password)) => verify_password(&hash, password.expose()),
        (_, password) => {
            dummy_verify(password.as_ref().map_or("", Secret::expose));
            false
        }
    })
    .await
    .map_err(|_| {
        // A `JoinError`'s text may hold a panic message: log the kind only.
        tracing::error!(
            source = "password check",
            "sign-in step failed: the task did not finish"
        );
        PageError::ServerError
    })?;
    Ok(user.filter(|u| matched && u.status == UserStatus::Active))
}

/// The user with this email, in one transaction that ends before this
/// returns.
async fn find_user(store: &dyn Store, email: &str) -> Result<Option<User>, StoreError> {
    let mut tx = store.begin().await?;
    let user = tx.find_user_by_email(email).await?;
    tx.rollback().await?;
    Ok(user)
}

/// The pending request `id_hash`, if it is bound to `session` and live, with
/// its integration key, in one transaction that ends before this returns.
pub(crate) async fn read_request(
    store: &dyn Store,
    id_hash: [u8; 32],
    session: [u8; 32],
    now: OffsetDateTime,
) -> Result<Option<(String, String)>, StoreError> {
    let mut tx = store.begin().await?;
    if tx.console_pending(id_hash, session, now).await? {
        tx.rollback().await?;
        return Ok(Some(("signxline".into(), crate::console::HOME.into())));
    }
    let found = match tx.get_auth_request(id_hash, session, now).await? {
        Some(request) => tx
            .get_integration_key(request.integration_key_id)
            .await?
            .map(|key| (key.name, request.redirect_uri)),
        None => None,
    };
    tx.rollback().await?;
    Ok(found)
}

/// In one transaction: stores `session`, rebinds the request `id_hash` from
/// the pre-login cookie `pre` to it, and deletes the session `old`, if
/// given. Whether the session's user has TOTP, read in the same
/// transaction (as `continue_request` reads it); `None`, with nothing
/// written, when the request is no longer bound to `pre` or the user may
/// not use a password any more.
async fn start_session(
    state: &crate::OAuthState,
    session: &LoginSession,
    id_hash: [u8; 32],
    pre: [u8; 32],
    old: Option<[u8; 32]>,
) -> Result<Option<bool>, StoreError> {
    let mut tx = state.store.begin().await?;
    // The check of the password took a while, and was for the address as typed.
    if let Some(user) = tx.get_user(session.user_id).await?
        && crate::oidc::required_for(&mut *tx, &user.email)
            .await?
            .is_some()
    {
        tx.rollback().await?;
        return Ok(None);
    }
    let started = begin_session(&mut *tx, state, session, id_hash, pre, old).await?;
    if started.is_some() {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    Ok(started)
}
pub(crate) async fn begin_session(
    tx: &mut dyn signxline_store::Tx,
    state: &OAuthState,
    session: &LoginSession,
    id_hash: [u8; 32],
    pre: [u8; 32],
    old: Option<[u8; 32]>,
) -> Result<Option<bool>, StoreError> {
    tx.insert_login_session(session).await?;
    if !rebind(tx, id_hash, pre, session.session_hash, state.clock.now()).await? {
        return Ok(None);
    }
    if let Some(old) = old {
        tx.delete_login_session(old).await?;
    }
    let has_totp = tx.get_totp(session.user_id).await?.is_some();
    Ok(Some(has_totp))
}

pub(crate) async fn rebind(
    tx: &mut dyn signxline_store::Tx,
    id: [u8; 32],
    old: [u8; 32],
    new: [u8; 32],
    now: OffsetDateTime,
) -> Result<bool, StoreError> {
    if tx.console_pending(id, old, now).await? {
        tx.rebind_console_pending(id, old, new, now).await
    } else {
        tx.rebind_auth_request(id, old, new, now).await
    }
}
