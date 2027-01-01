//! `GET /logout` and `GET /oauth/logout` (spec §7.5, D-0127): one handler,
//! on the OAuth hosts only (the router's host check, D-0120).
//!
//! Every answer deletes the session cookie, whether one came or not. When
//! the request carries the session cookie, its login session is deleted
//! first; a store error then gets the server-error page, which claims
//! nothing about being signed out.
//!
//! It redirects only when `response_mode` is exactly `logout_redirect`,
//! `client_id` names an existing integration key and `redirect_uri` is
//! byte for byte one of that key's registered URIs: `302` to that URI with
//! `error=logout_request` added to its query. Every other request (a
//! parameter missing, unknown or sent twice, a query that does not parse)
//! gets the plain "signed out" page. `response_type` and `scope` are
//! accepted and ignored.
//!
//! No log line holds a cookie, a session ID or a parameter's value.

use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{AppendHeaders, IntoResponse, Response};
use signxline_core::oauth::redirect_uri_registered;
use signxline_core::{IntegrationKeyId, UserId};
use signxline_store::{Store, StoreError};

use crate::authorize::{Param, param, redirect_location};
use crate::pages::{server_error, signed_out};
use crate::random;
use crate::session::CookieKind;
use crate::state::OAuthState;

/// The one `response_mode` that may redirect.
const LOGOUT_REDIRECT: &str = "logout_redirect";

/// The `error` added to the redirect, which means success (D-0127).
const LOGOUT_REQUEST: &str = "logout_request";

/// `GET /logout` and `GET /oauth/logout`.
pub(crate) async fn logout(
    State(state): State<Arc<OAuthState>>,
    headers: HeaderMap,
    query: Result<Query<Vec<(String, String)>>, QueryRejection>,
) -> Response {
    let [delete, console] = crate::console::deleted_cookies(state.dev_http);
    let answer = answer(&state, &headers, query).await;
    let mut response = (AppendHeaders([(header::SET_COOKIE, delete)]), answer).into_response();
    if crate::console::credential(&headers).is_some() {
        response.headers_mut().append(header::SET_COOKIE, console);
    }
    response
}

/// The answer before the cookie's deletion is added.
async fn answer(
    state: &OAuthState,
    headers: &HeaderMap,
    query: Result<Query<Vec<(String, String)>>, QueryRejection>,
) -> Response {
    let users = match end_session(state, headers).await {
        Err(e) => return server_error("store", &e).into_response(),
        Ok(users) => users,
    };
    let target = match query {
        Ok(Query(params)) => redirect_target(&*state.store, &params, &users).await,
        // A query that does not parse names no redirect.
        Err(_) => Ok(None),
    };
    match target {
        Err(e) => server_error("store", &e).into_response(),
        Ok(Some(uri)) => {
            tracing::info!(redirect = true, "signed out");
            redirect(&uri)
        }
        Ok(None) => {
            tracing::info!(redirect = false, "signed out");
            signed_out()
        }
    }
}

/// A browser can lose the login cookie while retaining its console grant.
/// Returns whose sessions ended, of those who had passed their second factor.
async fn end_session(state: &OAuthState, headers: &HeaderMap) -> Result<Vec<UserId>, StoreError> {
    let session = CookieKind::Session.read(headers, state.dev_http);
    let console = crate::console::credential(headers);
    if session.is_none() && console.is_none() {
        return Ok(Vec::new());
    }
    let mut tx = state.store.begin().await?;
    let mut bindings = Vec::new();
    if let Some(session) = session {
        bindings.push(random::hash(session.expose()));
    }
    if let Some(secret) = console
        && let Some(binding) = tx.console_binding(random::hash(secret.expose())).await?
    {
        bindings.push(binding);
    }
    // Crossed cookie pairs must lock the login rows in the same order.
    bindings.sort_unstable();
    bindings.dedup();
    let mut users = Vec::new();
    for binding in bindings {
        let session = tx.get_login_session(binding, state.clock.now()).await?;
        if let Some(s) = session
            && (s.totp_passed || tx.get_totp(s.user_id).await?.is_none())
        {
            users.push(s.user_id);
        }
        tx.delete_login_session(binding).await?;
    }
    tx.commit().await?;
    Ok(users)
}

/// The registered redirect URI to send the browser to, if the request asks
/// for a redirect and names one exactly: `response_mode=logout_redirect`,
/// a `client_id` that names an existing key, and a `redirect_uri` that is
/// one of its registered URIs, each sent once. A `members_only` key also needs
/// one of `users`, who just signed out, to be a member: a link from a stranger
/// leads nowhere. The key is read in a transaction that ends before this
/// returns.
async fn redirect_target(
    store: &dyn Store,
    params: &[(String, String)],
    users: &[UserId],
) -> Result<Option<String>, StoreError> {
    if param(params, "response_mode") != Param::One(LOGOUT_REDIRECT) {
        return Ok(None);
    }
    let Param::One(client_id) = param(params, "client_id") else {
        return Ok(None);
    };
    let Ok(client_id) = client_id.parse::<IntegrationKeyId>() else {
        return Ok(None);
    };
    let Param::One(redirect_uri) = param(params, "redirect_uri") else {
        return Ok(None);
    };
    let mut tx = store.begin().await?;
    let key = tx.get_integration_key(client_id).await?;
    let mut allowed = false;
    if let Some(key) = key.filter(|k| redirect_uri_registered(&k.redirect_uris, redirect_uri)) {
        allowed = !key.members_only;
        for user in users {
            allowed = allowed || crate::reach::admits(&mut *tx, &key, *user).await?;
        }
    }
    tx.rollback().await?;
    Ok(allowed.then(|| redirect_uri.to_owned()))
}

/// `302` to `uri` with `error=logout_request` added to its query, after
/// `?`, or after `&` when it has a query already. Registered URIs never
/// hold a fragment (`signxline integration-key create` refuses one).
fn redirect(uri: &str) -> Response {
    let location = redirect_location(uri, &[("error", LOGOUT_REQUEST)]);
    match HeaderValue::from_str(&location) {
        Ok(value) => (StatusCode::FOUND, [(header::LOCATION, value)]).into_response(),
        Err(e) => server_error("redirect URI", &e).into_response(),
    }
}
