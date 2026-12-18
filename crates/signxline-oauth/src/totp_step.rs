//! `POST /oauth/login/totp` (spec §7.3): the TOTP step of the authorization
//! code flow, the only form a session that has not passed TOTP may post.
//!
//! The order of the checks matters. The session cookie and the form's CSRF
//! token come first, then the live session, its active user, the pending
//! request bound to it and its integration key ([`posted`]). Then the
//! user's rate limit (spec §8.3): over it, `429` with `Retry-After`, and no
//! code is checked or counted. The user must have TOTP; a session that has
//! passed it already goes straight on.
//!
//! A code is RFC 6238 with one step of drift either way
//! ([`totp_matching_step`]). Accepting it is one transaction: the step is
//! recorded as used in one conditional statement (so a code is accepted
//! once, also by two concurrent posts), the old session is marked as
//! passed, a new session with a new random ID takes its place (no session
//! fixation; it expires when the old one would have, never later), and the
//! request is rebound to it. A wrong code, a code of a step already used,
//! and a value that is not six ASCII digits are all counted as wrong; at
//! [`MAX_TOTP_FAILURES`] the session is deleted and the sign-in must start
//! again. A passed code completes the sign-in: it sets a fresh device
//! cookie for the user's stored address (`crate::session`).
//!
//! The opened TOTP secret stays in a local buffer, never in a struct that
//! derives `Debug`. No log line holds a code, a cookie, a request ID or an
//! email.

use std::sync::Arc;

use axum::extract::rejection::FormRejection;
use axum::extract::{Form, State};
use axum::http::{HeaderMap, header};
use axum::response::{AppendHeaders, IntoResponse, Response};
use signxline_core::totp::totp_matching_step;
use signxline_core::{Secret, SecretPurpose, UserId};
use signxline_store::{LoginSession, Store, StoreError};

use crate::authorize::{Param, Posted, continue_request, param, posted, refused};
use crate::csrf;
use crate::limits::Kind;
use crate::pages::{PageError, TotpPage, server_error};
use crate::random;
use crate::session::{CookieKind, device_cookie, set_cookies_first};
use crate::state::OAuthState;

/// The wrong codes after which a login session is deleted (spec §7.3).
pub const MAX_TOTP_FAILURES: u32 = 5;

/// `POST /oauth/login/totp` with the form `request_id`, `csrf` and `code`,
/// each exactly once.
pub(crate) async fn totp_step(
    State(state): State<Arc<OAuthState>>,
    headers: HeaderMap,
    form: Result<Form<Vec<(String, String)>>, FormRejection>,
) -> Response {
    let Posted {
        session,
        params,
        request_id,
        flow,
        now,
    } = match posted(&state, &headers, form).await {
        Ok(checked) => checked,
        Err(refusal) => return refusal.respond(state.dev_http),
    };
    // The user's rate limit (spec §8.3), before any code is checked or a
    // wrong one counted.
    let user = flow.session.user_id;
    let per_minute = state.limits.login_per_minute;
    let limited = state
        .limiter
        .check(Kind::TotpUser, &user.to_string(), per_minute, now);
    if let Err(wait) = limited {
        return refused(PageError::TooManyAttempts(wait), "rate limit").into_response();
    }
    let Some(sealed) = flow.totp.as_ref() else {
        return refused(PageError::Forbidden, "no TOTP").into_response();
    };
    if flow.session.totp_passed {
        return continue_request(&state, &request_id, &session).await;
    }

    let step = match param(&params, "code") {
        Param::One(code) => {
            let owner = user.to_string();
            let ring = &state.keyring;
            let Ok(secret) = ring.open_secret(SecretPurpose::Totp, &owner, sealed) else {
                // The error names key IDs only; log the kind all the same.
                tracing::error!(
                    source = "TOTP secret",
                    "sign-in step failed: the secret could not be opened"
                );
                return PageError::ServerError.into_response();
            };
            totp_matching_step(&secret, code, now)
        }
        // Missing or sent twice: a wrong code.
        Param::Absent | Param::Repeated => None,
    };
    let old = flow.session.session_hash;
    let Some(step) = step else {
        return wrong_code(
            &state,
            &flow.request.redirect_uri,
            &request_id,
            &session,
            old,
        )
        .await;
    };

    // A new session with a new ID, which expires when the old one would.
    let new_id = random::token();
    let set_session = match CookieKind::Session.set(state.dev_http, &new_id) {
        Ok(value) => value,
        Err(e) => return server_error("cookie", &e).into_response(),
    };
    let new = LoginSession {
        session_hash: random::hash(new_id.expose()),
        user_id: user,
        created_at: now,
        expires_at: flow.session.expires_at,
        totp_passed: true,
        totp_failures: 0,
    };
    let request_hash = flow.request.id_hash;
    match pass(&*state.store, user, step, old, &new, request_hash).await {
        Err(e) => server_error("store", &e).into_response(),
        Ok(Pass::Used) => {
            // A step accepted before: a wrong code.
            wrong_code(
                &state,
                &flow.request.redirect_uri,
                &request_id,
                &session,
                old,
            )
            .await
        }
        Ok(Pass::Gone) => refused(PageError::Expired, "session or request gone").into_response(),
        Ok(Pass::Done(email)) => {
            // Sign-in is complete: a fresh device cookie for the user's
            // stored address marks this browser as one that signed in there
            // (login.rs, the email limit). The new session cookie and it
            // come before any cookie the next step sets, so that a deletion
            // there wins.
            let value = device_cookie(&state.keyring, &email);
            let set_device = match CookieKind::Device.set(state.dev_http, &value) {
                Ok(value) => value,
                Err(e) => return server_error("cookie", &e).into_response(),
            };
            let next = continue_request(&state, &request_id, &new_id).await;
            set_cookies_first([set_session, set_device], next)
        }
    }
}

/// What accepting a code found.
enum Pass {
    /// The step was accepted, the new session stored, the request rebound
    /// to it and the old session deleted. The user's stored email address,
    /// read in the same transaction.
    Done(String),
    /// The step, or a later one, was accepted before: nothing changed.
    Used,
    /// The old session or the request's binding to it is gone: nothing
    /// changed.
    Gone,
}

/// In one transaction: records `step` as used for `user`, marks the
/// session `old` as passed, stores `new`, rebinds the request
/// `request_hash` from `old` to `new` and deletes `old`, and reads the
/// user's email address. Rolled back unless all of it holds (a user gone
/// since the flow was read counts as `Gone`).
async fn pass(
    store: &dyn Store,
    user: UserId,
    step: u64,
    old: [u8; 32],
    new: &LoginSession,
    request_hash: [u8; 32],
) -> Result<Pass, StoreError> {
    let mut tx = store.begin().await?;
    if !tx.accept_totp_step(user, step).await? {
        tx.rollback().await?;
        return Ok(Pass::Used);
    }
    if tx.mark_totp_passed(old).await?.is_none() {
        tx.rollback().await?;
        return Ok(Pass::Gone);
    }
    tx.insert_login_session(new).await?;
    if !tx
        .rebind_auth_request(request_hash, old, new.session_hash)
        .await?
    {
        tx.rollback().await?;
        return Ok(Pass::Gone);
    }
    let Some(found) = tx.get_user(user).await? else {
        tx.rollback().await?;
        return Ok(Pass::Gone);
    };
    tx.delete_login_session(old).await?;
    tx.commit().await?;
    Ok(Pass::Done(found.email))
}

/// Counts a wrong code for the session `old`. Below [`MAX_TOTP_FAILURES`]:
/// the TOTP page again, with the one fixed message. At it: the session is
/// deleted, its cookie too, and the page says to start again, with no form
/// and no redirect.
async fn wrong_code(
    state: &OAuthState,
    redirect_uri: &str,
    request_id: &str,
    session: &Secret,
    old: [u8; 32],
) -> Response {
    match count_failure(&*state.store, old).await {
        Err(e) => server_error("store", &e).into_response(),
        Ok(None) => refused(PageError::Expired, "no login session").into_response(),
        Ok(Some(count)) if count >= MAX_TOTP_FAILURES => {
            let error = refused(PageError::TooManyCodes, "too many wrong TOTP codes");
            let delete = CookieKind::Session.delete(state.dev_http);
            (AppendHeaders([(header::SET_COOKIE, delete)]), error).into_response()
        }
        Ok(Some(_)) => {
            tracing::info!(reason = "wrong TOTP code", "sign-in refused");
            let csrf = csrf::token(&state.keyring, session.expose());
            TotpPage {
                request_id,
                csrf: csrf.expose(),
                failed: true,
                redirect_uri,
            }
            .render()
        }
    }
}

/// In one transaction: adds one to the session's wrong codes and, at
/// [`MAX_TOTP_FAILURES`], deletes the session. The new count; `None` when
/// the session is gone.
async fn count_failure(store: &dyn Store, session: [u8; 32]) -> Result<Option<u32>, StoreError> {
    let mut tx = store.begin().await?;
    let count = tx.count_totp_failure(session).await?;
    if count.is_some_and(|n| n >= MAX_TOTP_FAILURES) {
        tx.delete_login_session(session).await?;
    }
    tx.commit().await?;
    Ok(count)
}
