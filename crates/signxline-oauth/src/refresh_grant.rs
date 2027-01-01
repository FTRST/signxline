//! The refresh grant (RFC 6749 §6; spec §7.2; design §5.3; D-0123): a live
//! refresh token exchanged at `POST /oauth/token` for an eight-hour access
//! token and the next refresh token of its family.
//!
//! The order of the checks matters. The client authenticates first (the
//! crate's `client_auth`); then `refresh_token` is read, and a `scope`, if
//! sent, is parsed (malformed: `invalid_scope`). Then, in one transaction,
//! the token is used:
//!
//! - unknown or expired: rolled back, `invalid_grant`;
//! - used or revoked before (a reuse): its whole family is revoked and that
//!   is committed, then `invalid_grant`;
//! - live: it must be the client's (else committed, so that it is burnt,
//!   then `invalid_grant`); a `scope` must name only scopes of the token
//!   (else rolled back, so that the token stays live, then
//!   `invalid_scope`: a client's mistake in a parameter does not end its
//!   grant); its user must be active, the key still there, and every scope
//!   of the token still allowed on the key (`scopes_allowed`) (else
//!   committed, `invalid_grant`).
//!
//! Then the next token of the family is stored with the token's own scopes
//! (RFC 6749 §6), expiring when the used one would have, or 30 days from now
//! when those scopes hold `extended` (D-0123), and the access token, with the
//! narrowed scopes, is signed before the commit. Consent is not checked again
//! (spec §7.2 names the user's status and the key).
//!
//! No log line, error or `Debug` text holds a refresh token: no type here
//! that holds one derives `Debug`.

use std::collections::BTreeSet;

use axum::http::HeaderMap;
use axum::response::Response;
use signxline_core::Secret;
use signxline_core::oauth::{RequestedScopes, Scope, parse_scopes};
use signxline_store::{RefreshToken, RefreshUse, Store, StoreError, UserStatus};
use time::OffsetDateTime;

use crate::client_auth::{self, Client};
use crate::code_grant::{
    Issued, Minter, REFRESH_LIFETIME, canonical_scope, refused, respond, server_error,
};
use crate::error::OAuthError;
use crate::limits;
use crate::random;
use crate::routes::{optional, single};
use crate::scopes::scope_string;
use crate::state::OAuthState;

/// The `grant_type` of this grant (RFC 6749 §6).
pub const GRANT_TYPE: &str = "refresh_token";

/// `grant_type=refresh_token` with `refresh_token` and, optionally,
/// `scope`: answers `200` with `access_token`, `token_type` `Bearer`,
/// `expires_in` `28800`, the next `refresh_token` and `scope`.
pub(crate) async fn grant(
    state: &OAuthState,
    headers: &HeaderMap,
    params: &[(String, String)],
) -> Result<Response, OAuthError> {
    let client = client_auth::authenticate(state, headers, params).await?;
    let token = single(params, "refresh_token").ok_or(OAuthError::InvalidRequest)?;
    let requested = match optional(params, "scope")? {
        Some(scope) => Some(
            parse_scopes(scope)
                .map_err(|_| refused(client.key.id, OAuthError::InvalidScope, "malformed scope"))?,
        ),
        None => None,
    };

    let now = state.clock.now();
    let minter = Minter::new(state, now).await?;
    let next = random::token();
    let renewed_until = now
        .checked_add(REFRESH_LIFETIME)
        .ok_or(OAuthError::ServerError)?;
    let rotation = Rotation {
        client: &client,
        token,
        requested: requested.as_ref(),
        next: &next,
        renewed_until,
        now,
    };
    let issued = rotate(&*state.store, &rotation, &minter)
        .await
        .map_err(|e| server_error("store", &e))??;
    if client.public {
        // Only a grant that succeeded takes from a public key's bucket
        // (`client_auth::authenticate`, step 6).
        limits::charge_public_key(state, &client.key);
    }
    Ok(respond(&issued, &next))
}

/// What one refresh holds. It holds the used and the next refresh token, so
/// it has no `Debug`.
struct Rotation<'a> {
    client: &'a Client,
    token: &'a str,
    /// The `scope` parameter, parsed, if it was sent.
    requested: Option<&'a RequestedScopes>,
    next: &'a Secret,
    /// The next token's expiry when the family's scopes hold `extended`.
    renewed_until: OffsetDateTime,
    now: OffsetDateTime,
}

/// In one transaction: uses the token, checks it, and on success stores the
/// next token of its family and signs the access token before the commit
/// (see the module's text for what each outcome commits). The inner error is
/// the answer, logged already.
async fn rotate(
    store: &dyn Store,
    x: &Rotation<'_>,
    minter: &Minter,
) -> Result<Result<Issued, OAuthError>, StoreError> {
    let client = x.client.key.id;
    let mut tx = store.begin().await?;
    let old = match tx.use_refresh_token(random::hash(x.token), x.now).await? {
        RefreshUse::Live(old) => old,
        RefreshUse::Unknown => {
            tx.rollback().await?;
            return Ok(Err(refused(
                client,
                OAuthError::InvalidGrant,
                "unknown refresh token",
            )));
        }
        RefreshUse::Reused { family_id } => {
            // Committed although the answer is an error.
            tx.revoke_refresh_family(family_id, x.now).await?;
            tx.commit().await?;
            return Ok(Err(refused(
                client,
                OAuthError::InvalidGrant,
                "refresh token reused; its family is revoked",
            )));
        }
    };

    if old.integration_key_id != client {
        // The token stays used: presented once, it is burnt (fail closed).
        tx.commit().await?;
        return Ok(Err(refused(
            client,
            OAuthError::InvalidGrant,
            "refresh token of another integration key",
        )));
    }
    let Some(scope) = narrowed(x.requested, &old.scopes) else {
        // Rolled back: the token stays live.
        tx.rollback().await?;
        return Ok(Err(refused(
            client,
            OAuthError::InvalidScope,
            "scope wider than the refresh token's",
        )));
    };
    let active = tx
        .get_user(old.user_id)
        .await?
        .is_some_and(|u| u.status == UserStatus::Active);
    let key = tx.get_integration_key(client).await?;
    let key = key.filter(|k| !k.disabled);
    let mut memberships = Vec::new();
    let failure = match &key {
        _ if !active => Some("user not active"),
        None => Some("integration key gone"),
        Some(k) if !scopes_allowed(&old.scopes, &k.allowed_scopes) => {
            Some("scope no longer allowed for the integration key")
        }
        Some(k) => {
            memberships = crate::reach::within(k, tx.memberships_for_user(old.user_id).await?);
            (k.members_only && memberships.is_empty()).then_some(crate::reach::NOT_A_MEMBER)
        }
    };
    if let Some(reason) = failure {
        tx.commit().await?;
        return Ok(Err(refused(client, OAuthError::InvalidGrant, reason)));
    }

    let expires_at = if old.scopes.contains(Scope::Extended.as_str()) {
        x.renewed_until
    } else {
        old.expires_at
    };
    tx.insert_refresh_token(&RefreshToken {
        token_hash: random::hash(x.next.expose()),
        family_id: old.family_id,
        integration_key_id: client,
        user_id: old.user_id,
        scopes: old.scopes.clone(),
        expires_at,
    })
    .await?;
    let access = match minter.access_token(old.user_id, client, &scope, &memberships) {
        Ok(access) => access,
        Err(e) => {
            tx.rollback().await?;
            return Ok(Err(e));
        }
    };
    tx.commit().await?;
    Ok(Ok(Issued { access, scope }))
}

/// Whether every scope a code or refresh token carries is still one the
/// integration key allows. A scope taken off the key stops the grants that
/// hold it, as it stops new requests.
pub(crate) fn scopes_allowed(scopes: &BTreeSet<String>, allowed: &[String]) -> bool {
    scopes.iter().all(|s| allowed.iter().any(|a| a == s))
}

/// The access token's `scope`: the token's own `scopes` when no `scope` was
/// requested; else the requested recognised scopes, when every requested
/// name, recognised or not, is one of the token's. `None` when one is not.
fn narrowed(requested: Option<&RequestedScopes>, scopes: &BTreeSet<String>) -> Option<String> {
    let Some(requested) = requested else {
        return Some(canonical_scope(scopes));
    };
    let within = requested
        .recognised
        .iter()
        .all(|s| scopes.contains(s.as_str()))
        && requested.unrecognised.iter().all(|n| scopes.contains(n));
    within.then(|| scope_string(&requested.recognised))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use signxline_core::oauth::parse_scopes;

    use super::{narrowed, scopes_allowed};

    fn names(n: &[&str]) -> BTreeSet<String> {
        n.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn narrowed_only_narrows() {
        let token = names(&["impersonation", "signature"]);
        let ask = |s: &str| narrowed(Some(&parse_scopes(s).unwrap()), &token);
        assert_eq!(
            narrowed(None, &token).as_deref(),
            Some("signature impersonation")
        );
        assert_eq!(ask("signature").as_deref(), Some("signature"));
        assert_eq!(
            ask("impersonation signature").as_deref(),
            Some("signature impersonation")
        );
        assert_eq!(ask("signature signature").as_deref(), Some("signature"));
        for wider in [
            "extended",
            "signature extended",
            "unknown_name",
            "signature cors",
        ] {
            assert_eq!(ask(wider), None, "{wider}");
        }
    }

    #[test]
    fn scopes_allowed_needs_every_scope_on_the_key() {
        let set = |v: &[&str]| {
            v.iter()
                .map(|s| (*s).to_owned())
                .collect::<BTreeSet<String>>()
        };
        let key = vec!["signature".to_owned()];
        assert!(scopes_allowed(&set(&["signature"]), &key));
        assert!(scopes_allowed(&set(&[]), &key));
        assert!(!scopes_allowed(&set(&["signature", "extended"]), &key));
        assert!(!scopes_allowed(&set(&["impersonation"]), &[]));
    }
}
