//! `POST /oauth/consent` (spec §7.3): the user's answer to the consent
//! page.
//!
//! The order of the checks matters. The session cookie and the form's CSRF
//! token come first, then the live session, its active user, the pending
//! request bound to it and its integration key with the redirect URI
//! ([`posted`]). A session whose user has TOTP and that has not passed it
//! is refused with `403`: it never reaches consent or a code. Then the
//! decision: `allow` widens the user's consent for the key by the request's
//! scopes and goes on to the code; `deny` takes the request, so that it is
//! spent, checks its key and redirect URI again in that transaction, and
//! redirects with `access_denied` and the `state` (a key that is gone or no
//! longer holds the URI: the error page, no redirect, nothing spent). Any
//! other decision is a `400` error page.
//!
//! No log line holds a cookie, a request ID or the `state`.

use std::sync::Arc;

use axum::extract::rejection::FormRejection;
use axum::extract::{Form, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use signxline_core::UserId;
use signxline_core::oauth::redirect_uri_registered;
use signxline_store::{AuthRequest, Store, StoreError};
use time::OffsetDateTime;

use crate::authorize::{Param, Posted, continue_request, param, posted, refused};
use crate::code::see_other;
use crate::pages::{PageError, server_error};
use crate::state::OAuthState;

/// The `error` of a refused consent (RFC 6749 §4.1.2.1).
const ACCESS_DENIED: &str = "access_denied";

/// `POST /oauth/consent` with the form `request_id`, `csrf` and `decision`
/// (`allow` or `deny`), each exactly once.
pub(crate) async fn consent(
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
    if flow.totp.is_some() && !flow.session.totp_passed {
        return refused(PageError::Forbidden, "TOTP not passed").into_response();
    }

    let Some(client) = flow.client else {
        return refused(PageError::Forbidden, "no client").into_response();
    };
    match param(&params, "decision") {
        Param::One("allow") => {
            let user = flow.session.user_id;
            let widened = widen(&*state.store, &client.request, user, now).await;
            if let Err(e) = widened {
                return server_error("store", &e).into_response();
            }
            continue_request(&state, &request_id, &session).await
        }
        Param::One("deny") => {
            let session_hash = flow.session.session_hash;
            match take(&*state.store, client.request.id_hash, session_hash, now).await {
                Err(e) => server_error("store", &e).into_response(),
                Ok(Taken::Gone) => {
                    refused(PageError::Expired, "no pending request").into_response()
                }
                Ok(Taken::BadKey) => {
                    refused(PageError::BadRequest, "integration key").into_response()
                }
                Ok(Taken::Spent {
                    redirect_uri,
                    client_state,
                }) => {
                    tracing::info!("consent denied");
                    let mut query = vec![("error", ACCESS_DENIED)];
                    if let Some(client_state) = client_state.as_deref() {
                        query.push(("state", client_state));
                    }
                    see_other(&redirect_uri, &query)
                }
            }
        }
        _ => refused(PageError::BadRequest, "no decision").into_response(),
    }
}

/// Adds the request's scopes to `user`'s consent for its integration key,
/// in one transaction.
async fn widen(
    store: &dyn Store,
    request: &AuthRequest,
    user: UserId,
    now: OffsetDateTime,
) -> Result<(), StoreError> {
    let mut tx = store.begin().await?;
    tx.widen_consent(user, request.integration_key_id, &request.scopes, now)
        .await?;
    tx.commit().await
}

/// What taking a denied request found.
enum Taken {
    /// The request is spent; where it redirects, and the client's `state`,
    /// if it sent one.
    Spent {
        redirect_uri: String,
        client_state: Option<String>,
    },
    /// The request was not there to take: nothing changed.
    Gone,
    /// The taken request's key is gone or no longer holds its redirect URI:
    /// the transaction is rolled back, nothing changed.
    BadKey,
}

/// Takes the request `id_hash` bound to the session `session`, so that it
/// is spent, and checks its key and redirect URI again, in one
/// transaction. Rolled back unless the request is spent.
async fn take(
    store: &dyn Store,
    id_hash: [u8; 32],
    session: [u8; 32],
    now: OffsetDateTime,
) -> Result<Taken, StoreError> {
    let mut tx = store.begin().await?;
    let Some(request) = tx.take_auth_request(id_hash, session, now).await? else {
        tx.rollback().await?;
        return Ok(Taken::Gone);
    };
    let key_holds_uri = tx
        .get_integration_key(request.integration_key_id)
        .await?
        .is_some_and(|key| {
            !key.disabled && redirect_uri_registered(&key.redirect_uris, &request.redirect_uri)
        });
    if !key_holds_uri {
        tx.rollback().await?;
        return Ok(Taken::BadKey);
    }
    tx.commit().await?;
    Ok(Taken::Spent {
        redirect_uri: request.redirect_uri,
        client_state: request.state,
    })
}
