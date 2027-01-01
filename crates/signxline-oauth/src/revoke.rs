//! The revocation address (RFC 7009; issue #167; D-0461): `POST
//! /oauth/revoke` ends the grant a refresh token belongs to, so that a
//! client that forgets its token, such as the desktop app when someone
//! disconnects, can also tell the server.
//!
//! The client authenticates as at the token address (`client_auth`): a
//! confidential key with HTTP Basic, a public key with `client_id` in the
//! body (RFC 7009 §2.1). Then `token` is read, exactly once, and
//! `token_type_hint`, at most once, is otherwise ignored (§2.1: the server
//! looks the token up itself).
//!
//! - A refresh token of the client, live, used, revoked or expired: its
//!   whole family is revoked and that is committed, then `200`. The
//!   access tokens issued from it stay valid until they expire (eight
//!   hours): they are signed, not stored, and the server cannot take one
//!   back (D-0461).
//! - A refresh token of another integration key: nothing changes, and the
//!   answer is the same `200` (our choice, D-0461): the client learns
//!   nothing about other keys' tokens.
//! - No such refresh token: `200`, as RFC 7009 §2.2 asks for an invalid
//!   token, unless it has the shape of an access token (three parts joined
//!   by dots, which a refresh token never has): then `400
//!   unsupported_token_type` (§2.2.1), since this server can't revoke one.
//!
//! The answer to a revocation has an empty body. No log line, error or
//! `Debug` text holds the token.

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use signxline_core::IntegrationKeyId;
use signxline_store::{Store, StoreError};
use time::OffsetDateTime;

use crate::client_auth;
use crate::code_grant::server_error;
use crate::error::OAuthError;
use crate::limits;
use crate::random;
use crate::routes::{optional, single};
use crate::state::OAuthState;

/// What the revocation found, for the log and the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    /// The family of the client's token was revoked.
    Revoked,
    /// It is the client's, but nothing of its family was left to revoke.
    AlreadyRevoked,
    /// The token is another integration key's: nothing changed.
    OtherKey,
    /// No refresh token has this value.
    Unknown,
}

/// `POST /oauth/revoke` with the form's parameters, read by the route.
pub(crate) async fn revoke(
    state: &OAuthState,
    headers: &HeaderMap,
    params: &[(String, String)],
) -> Result<Response, OAuthError> {
    let client = client_auth::authenticate(state, headers, params).await?;
    let token = single(params, "token").ok_or(OAuthError::InvalidRequest)?;
    // Read only to refuse it sent twice (RFC 6749 §3.1); its value doesn't
    // change the lookup.
    optional(params, "token_type_hint")?;
    let outcome = revoke_family(&*state.store, client.key.id, token, state.clock.now())
        .await
        .map_err(|e| server_error("store", &e))?;
    if client.public && outcome == Outcome::Revoked {
        // As after a grant. A public key has no secret, so a request that
        // ended nothing must not drain its bucket: anybody can send one.
        limits::charge_public_key(state, &client.key);
    }
    tracing::info!(client_id = %client.key.id, outcome = ?outcome, "refresh token revocation");
    if outcome == Outcome::Unknown && looks_like_access_token(token) {
        return Err(OAuthError::UnsupportedTokenType);
    }
    Ok(StatusCode::OK.into_response())
}

/// In one transaction: finds the token's family and, when it is the
/// client's, revokes it.
async fn revoke_family(
    store: &dyn Store,
    client: IntegrationKeyId,
    token: &str,
    now: OffsetDateTime,
) -> Result<Outcome, StoreError> {
    let mut tx = store.begin().await?;
    let outcome = match tx.refresh_token_family(random::hash(token)).await? {
        None => Outcome::Unknown,
        Some(found) if found.integration_key_id != client => Outcome::OtherKey,
        Some(found) => {
            let revoked = tx.revoke_refresh_family(found.family_id, now).await?;
            tx.commit().await?;
            return Ok(if revoked > 0 {
                Outcome::Revoked
            } else {
                Outcome::AlreadyRevoked
            });
        }
    };
    tx.rollback().await?;
    Ok(outcome)
}

/// Whether `token` has the shape of a JWS in compact form, as the access
/// tokens are: three non-empty parts joined by dots. Refresh tokens are
/// 43 characters of URL-safe base64, without a dot.
fn looks_like_access_token(token: &str) -> bool {
    let parts: Vec<&str> = token.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty())
}

#[cfg(test)]
mod tests {
    use super::looks_like_access_token;

    #[test]
    fn only_three_parts_look_like_an_access_token() {
        assert!(looks_like_access_token("eyJhbGciOiJFUzI1NiJ9.e30.c2ln"));
        for other in [
            "Zm9vYmFyYmF6cXV4cXV1eHF1dXhxdXV4cXV1eHF1dXhx",
            "a.b",
            "a.b.c.d",
            "a..c",
            ".b.c",
            "",
        ] {
            assert!(!looks_like_access_token(other), "{other}");
        }
    }
}
