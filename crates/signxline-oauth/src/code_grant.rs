//! The authorization code grant (RFC 6749 §4.1.3, RFC 7636 §4.6; spec §7.2;
//! D-0123): a code issued at `/oauth/auth` exchanged at `POST /oauth/token`
//! for an eight-hour access token and a refresh token of the code's family.
//!
//! The order of the checks matters. The client authenticates first (the
//! crate's `client_auth`), before any code is touched; then
//! the parameters are read, and a malformed `code_verifier` is refused. Then,
//! in one transaction, the code is used:
//!
//! - unknown or expired: rolled back, `invalid_grant`;
//! - used before (a replay): every refresh token of its family is revoked
//!   and that is committed, then `invalid_grant` (RFC 6749 §4.1.2);
//! - unused: it must be the client's, `redirect_uri`, if sent, must equal the
//!   stored one exactly (D-0317), PKCE must hold (a challenge needs its S256 verifier; a
//!   verifier for a code without a challenge is a downgrade; a public client
//!   needs a challenge), its user must be active, the key still there, and
//!   every scope of the code still allowed on the key (`scopes_allowed`).
//!   Any failure commits, so that the code stays used (it was presented once
//!   and is burnt), then `invalid_grant`.
//!
//! Only then are the user's memberships read, the refresh token stored and
//! the access token signed, all before the commit: the signing key is fetched
//! before the transaction, and a signing failure rolls everything back, so
//! nothing is stored that is not handed out.
//!
//! No log line, error or `Debug` text holds a code, a verifier or a token: no
//! type here that holds one derives `Debug`.

use std::collections::BTreeSet;

use axum::Json;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use signxline_core::oauth::{parse_scopes, pkce_s256_matches};
use signxline_core::{IntegrationKeyId, Secret, UserId};
use signxline_store::{AuthCode, CodeUse, Membership, RefreshToken, Store, StoreError, UserStatus};
use time::{Duration, OffsetDateTime};

use crate::client_auth::{self, Client};
use crate::error::OAuthError;
use crate::limits;
use crate::random;
use crate::routes::{optional, single};
use crate::scopes::scope_string;
use crate::signing::Signer;
use crate::state::OAuthState;
use crate::token::{self, AccessClaims};

/// The `grant_type` of this grant (RFC 6749 §4.1.3).
pub const GRANT_TYPE: &str = "authorization_code";

/// How long an access token of the code and refresh grants lasts:
/// `expires_in` 28800.
pub const ACCESS_TOKEN_LIFETIME: Duration = Duration::hours(8);

/// How long a refresh token lasts from the exchange of its code, or from a
/// refresh when its scopes hold `extended` (D-0123).
pub const REFRESH_LIFETIME: Duration = Duration::days(30);

/// `grant_type=authorization_code` with `code` and, optionally,
/// `redirect_uri` and `code_verifier`: answers `200` with `access_token`,
/// `token_type` `Bearer`, `expires_in` `28800`, `refresh_token` and `scope`.
pub(crate) async fn grant(
    state: &OAuthState,
    headers: &HeaderMap,
    params: &[(String, String)],
) -> Result<Response, OAuthError> {
    let client = client_auth::authenticate(state, headers, params).await?;
    let code = single(params, "code").ok_or(OAuthError::InvalidRequest)?;
    let redirect_uri = optional(params, "redirect_uri")?;
    let verifier = optional(params, "code_verifier")?;
    if verifier.is_some_and(|v| !verifier_well_formed(v)) {
        return Err(refused(
            client.key.id,
            OAuthError::InvalidGrant,
            "malformed verifier",
        ));
    }

    let now = state.clock.now();
    let minter = Minter::new(state, now).await?;
    let refresh = random::token();
    let refresh_expires_at = now
        .checked_add(REFRESH_LIFETIME)
        .ok_or(OAuthError::ServerError)?;
    let exchange = Exchange {
        client: &client,
        code,
        redirect_uri,
        verifier,
        refresh: &refresh,
        refresh_expires_at,
        now,
    };
    let issued = redeem(&*state.store, &exchange, &minter)
        .await
        .map_err(|e| server_error("store", &e))??;
    if client.public {
        // Only a grant that succeeded takes from a public key's bucket
        // (`client_auth::authenticate`, step 6).
        limits::charge_public_key(state, &client.key);
    }
    Ok(respond(&issued, &refresh))
}

/// What one exchange holds. It holds the code, the verifier and the new
/// refresh token, so it has no `Debug`.
struct Exchange<'a> {
    client: &'a Client,
    code: &'a str,
    redirect_uri: Option<&'a str>,
    verifier: Option<&'a str>,
    refresh: &'a Secret,
    refresh_expires_at: OffsetDateTime,
    now: OffsetDateTime,
}

/// In one transaction: uses the code, checks it, and on success stores the
/// refresh token and signs the access token before the commit (see the
/// module's text for what each outcome commits). The inner error is the
/// answer, logged already.
async fn redeem(
    store: &dyn Store,
    x: &Exchange<'_>,
    minter: &Minter,
) -> Result<Result<Issued, OAuthError>, StoreError> {
    let client = x.client.key.id;
    let mut tx = store.begin().await?;
    let code = match tx.use_auth_code(random::hash(x.code), x.now).await? {
        CodeUse::Issued(code) => code,
        CodeUse::Unknown => {
            tx.rollback().await?;
            return Ok(Err(refused(
                client,
                OAuthError::InvalidGrant,
                "unknown code",
            )));
        }
        CodeUse::Replayed { refresh_family_id } => {
            // Committed although the answer is an error.
            tx.revoke_refresh_family(refresh_family_id, x.now).await?;
            tx.commit().await?;
            return Ok(Err(refused(
                client,
                OAuthError::InvalidGrant,
                "code replayed; its refresh tokens are revoked",
            )));
        }
    };

    let mut memberships = Vec::new();
    let mut failure = code_mismatch(&code, x);
    if failure.is_none() {
        let active = tx
            .get_user(code.user_id)
            .await?
            .is_some_and(|u| u.status == UserStatus::Active);
        let key = tx.get_integration_key(client).await?;
        let key = key.filter(|k| !k.disabled);
        failure = match &key {
            _ if !active => Some("user not active"),
            None => Some("integration key gone"),
            Some(k) if !crate::refresh_grant::scopes_allowed(&code.scopes, &k.allowed_scopes) => {
                Some("scope no longer allowed for the integration key")
            }
            Some(k) => {
                let all = tx.memberships_for_user(code.user_id).await?;
                memberships = crate::reach::within(k, all);
                (k.members_only && memberships.is_empty()).then_some(crate::reach::NOT_A_MEMBER)
            }
        };
    }
    if let Some(reason) = failure {
        // The code stays used: presented once, it is burnt (fail closed).
        tx.commit().await?;
        return Ok(Err(refused(client, OAuthError::InvalidGrant, reason)));
    }

    tx.insert_refresh_token(&RefreshToken {
        token_hash: random::hash(x.refresh.expose()),
        family_id: code.refresh_family_id,
        integration_key_id: client,
        user_id: code.user_id,
        scopes: code.scopes.clone(),
        expires_at: x.refresh_expires_at,
    })
    .await?;
    let scope = canonical_scope(&code.scopes);
    let access = match minter.access_token(code.user_id, client, &scope, &memberships) {
        Ok(access) => access,
        Err(e) => {
            tx.rollback().await?;
            return Ok(Err(e));
        }
    };
    tx.commit().await?;
    Ok(Ok(Issued { access, scope }))
}

/// Why the used code `code` does not fit the exchange `x`, if it does not:
/// another key's code, another redirect URI, if one is sent (exact string
/// equality), or
/// PKCE that does not hold.
fn code_mismatch(code: &AuthCode, x: &Exchange<'_>) -> Option<&'static str> {
    if code.integration_key_id != x.client.key.id {
        return Some("code of another integration key");
    }
    // DocuSign documents the exchange without it (D-0317).
    if x.redirect_uri.is_some_and(|uri| uri != code.redirect_uri) {
        return Some("redirect URI differs");
    }
    let pkce_holds = match (code.code_challenge.as_deref(), x.verifier) {
        // S256, compared in constant time.
        (Some(challenge), Some(verifier)) => pkce_s256_matches(challenge, verifier),
        // A challenge without its verifier, or a verifier for a code
        // without a challenge (no downgrade).
        (Some(_), None) | (None, Some(_)) => false,
        // `/oauth/auth` refuses a public key without PKCE; refused here
        // all the same.
        (None, None) => !x.client.public,
    };
    if pkce_holds { None } else { Some("PKCE") }
}

/// RFC 7636 §4.1: `code-verifier = 43*128unreserved`.
fn verifier_well_formed(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

/// What a grant hands out besides its refresh token: the access token and
/// its `scope`. Holds the token, so it has no `Debug`.
pub(crate) struct Issued {
    pub access: Secret,
    pub scope: String,
}

/// The `200` answer of the code and refresh grants (RFC 6749 §5.1).
/// `Cache-Control: no-store` is added by the router.
pub(crate) fn respond(issued: &Issued, refresh: &Secret) -> Response {
    Json(json!({
        "access_token": issued.access.expose(),
        "token_type": "Bearer",
        "expires_in": ACCESS_TOKEN_LIFETIME.whole_seconds(),
        "refresh_token": refresh.expose(),
        "scope": issued.scope,
    }))
    .into_response()
}

/// What signing an access token needs, gathered before the store
/// transaction (`TokenKeys::signer` reads the store itself), so that the
/// token is signed inside the transaction, before its commit. `Debug` is
/// left out with the signer's.
pub(crate) struct Minter {
    signer: Signer,
    issuer: String,
    now: OffsetDateTime,
}

impl Minter {
    /// The live signing key and the issuer, for tokens issued at `now`.
    pub(crate) async fn new(state: &OAuthState, now: OffsetDateTime) -> Result<Minter, OAuthError> {
        let issuer = state.issuer().ok_or(OAuthError::ServerError)?;
        let signer = state
            .token_keys
            .signer()
            .await
            .map_err(|e| server_error("signing keys", &e))?;
        Ok(Minter {
            signer,
            issuer,
            now,
        })
    }

    /// An access token for `user` and `client` with `scope`, lasting
    /// [`ACCESS_TOKEN_LIFETIME`]. A failure is logged and is `server_error`.
    pub(crate) fn access_token(
        &self,
        user: UserId,
        client: IntegrationKeyId,
        scope: &str,
        memberships: &[Membership],
    ) -> Result<Secret, OAuthError> {
        let exp = self
            .now
            .checked_add(ACCESS_TOKEN_LIFETIME)
            .ok_or(OAuthError::ServerError)?;
        let claims = AccessClaims {
            iss: self.issuer.clone(),
            sub: user,
            scope: scope.to_owned(),
            iat: self.now,
            exp,
            client_id: client,
            jti: random::token().expose().to_owned(),
            accounts: memberships.iter().map(|m| m.account_id).collect(),
        };
        token::issue(&self.signer, &claims).map_err(|e| server_error("access token", &e))
    }
}

/// The stored scope names as a token's `scope`: the recognised ones in the
/// order of [`scope_string`]. Stored sets hold recognised names only; any
/// other name is left out.
pub(crate) fn canonical_scope(names: &BTreeSet<String>) -> String {
    let joined = names
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    parse_scopes(&joined)
        .map(|r| scope_string(&r.recognised))
        .unwrap_or_default()
}

/// Logs a refused grant of the authenticated `client` by its reason only,
/// and returns `error`.
pub(crate) fn refused(
    client: IntegrationKeyId,
    error: OAuthError,
    reason: &'static str,
) -> OAuthError {
    tracing::info!(client_id = %client, reason, "token grant refused");
    error
}

/// Logs why a grant could not be completed, then answers `server_error`.
/// The error texts of the store, the signing keys and the token name key
/// IDs and database errors, never a code, a secret or a token.
pub(crate) fn server_error(what: &str, error: &(dyn std::error::Error + 'static)) -> OAuthError {
    if crate::limits::is_busy(error) {
        tracing::warn!(source = what, "the store stayed locked");
        return OAuthError::Busy;
    }
    tracing::error!(source = what, error = %error, "token grant failed");
    OAuthError::ServerError
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{canonical_scope, verifier_well_formed};

    #[test]
    fn verifier_syntax() {
        // RFC 7636 appendix B.
        assert!(verifier_well_formed(
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
        ));
        assert!(verifier_well_formed(&"a~".repeat(64)));
        assert!(verifier_well_formed(&"-._~".repeat(11)[..43]));
        assert!(!verifier_well_formed(&"a".repeat(42)));
        assert!(!verifier_well_formed(&"a".repeat(129)));
        assert!(!verifier_well_formed(&format!("{}+", "a".repeat(42))));
        assert!(!verifier_well_formed(&format!("{} ", "a".repeat(42))));
        assert!(!verifier_well_formed(&format!("{}é", "a".repeat(41))));
    }

    #[test]
    fn canonical_scope_orders_names() {
        let names = |n: &[&str]| n.iter().map(|s| (*s).to_owned()).collect::<BTreeSet<_>>();
        assert_eq!(
            canonical_scope(&names(&["extended", "impersonation", "signature"])),
            "signature impersonation extended"
        );
        assert_eq!(canonical_scope(&names(&["signature"])), "signature");
        assert_eq!(canonical_scope(&names(&["signature", "cors"])), "signature");
        assert_eq!(canonical_scope(&BTreeSet::new()), "");
    }
}
