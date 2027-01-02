//! The OAuth rows (Plan 1.2 spec §5): integration keys, their RSA public
//! keys, consents, token signing keys, pending authorization requests,
//! authorization codes, refresh tokens and login sessions. No row here holds
//! a plaintext secret: client secrets, request IDs, codes, refresh tokens and
//! session IDs are stored as SHA-256 only, private keys sealed.

use std::collections::BTreeSet;
use std::fmt;

use signxline_core::{AccountId, IntegrationKeyId, SealedSecret, UserId};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::StoreError;

/// An integration key: an OAuth client of one account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrationKey {
    /// The OAuth `client_id`.
    pub id: IntegrationKeyId,
    pub account_id: AccountId,
    pub name: String,
    pub redirect_uris: Vec<String>,
    pub allowed_scopes: Vec<String>,
    pub created_at: OffsetDateTime,
    /// Refused everywhere, as if it did not exist.
    pub disabled: bool,
    /// Only for members of `account_id`, and only for that account: an admin
    /// of the account made it. One of the operator's works for every user.
    pub members_only: bool,
}

/// An RSA public key an integration key signs JWT grant assertions with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RsaPublicKey {
    pub kid: Uuid,
    pub integration_key_id: IntegrationKeyId,
    /// SubjectPublicKeyInfo, DER.
    pub spki_der: Vec<u8>,
    pub created_at: OffsetDateTime,
}

/// The scopes a user granted an integration key. Later grants widen it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Consent {
    pub user_id: UserId,
    pub integration_key_id: IntegrationKeyId,
    pub scopes: BTreeSet<String>,
    pub granted_at: OffsetDateTime,
}

/// What a signing key signs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyPurpose {
    /// Access tokens.
    Token,
}

/// A signing key of this instance. Its private key is sealed under the
/// master key; `Debug` shows no key bytes, as `SealedSecret` hides them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SigningKey {
    pub kid: Uuid,
    pub purpose: KeyPurpose,
    pub alg: String,
    pub private_key: SealedSecret,
    pub public_key: Vec<u8>,
    pub created_at: OffsetDateTime,
    /// `None` while the key is live.
    pub retired_at: Option<OffsetDateTime>,
}

/// Shown in `Debug` output in place of a hash of a secret.
struct Redacted;

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// A validated `/oauth/auth` request, kept server-side while the user signs
/// in and consents, bound to one pre-login or login session. `Debug` shows
/// no hash.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthRequest {
    pub force_login_at: Option<OffsetDateTime>,
    /// SHA-256 of the opaque request ID the forms carry.
    pub id_hash: [u8; 32],
    /// SHA-256 of the ID of the session the request is bound to.
    pub session_hash: [u8; 32],
    pub integration_key_id: IntegrationKeyId,
    pub redirect_uri: String,
    pub scopes: BTreeSet<String>,
    /// The client's `state`, if it sent one.
    pub state: Option<String>,
    /// The PKCE S256 challenge, if the client sent one.
    pub code_challenge: Option<String>,
    /// The request is valid while `expires_at > now`.
    pub expires_at: OffsetDateTime,
}

impl fmt::Debug for AuthRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthRequest")
            .field("id_hash", &Redacted)
            .field("session_hash", &Redacted)
            .field("integration_key_id", &self.integration_key_id)
            .field("redirect_uri", &self.redirect_uri)
            .field("scopes", &self.scopes)
            .field("state", &self.state)
            .field("code_challenge", &self.code_challenge)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// An authorization code. `Debug` shows no hash.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthCode {
    /// SHA-256 of the code.
    pub code_hash: [u8; 32],
    pub integration_key_id: IntegrationKeyId,
    pub user_id: UserId,
    pub redirect_uri: String,
    pub scopes: BTreeSet<String>,
    /// The PKCE S256 challenge, if the request had one.
    pub code_challenge: Option<String>,
    /// The family of the refresh tokens issued from this code, revoked when
    /// the code is replayed.
    pub refresh_family_id: Uuid,
    /// The code is valid while `expires_at > now`.
    pub expires_at: OffsetDateTime,
}

impl fmt::Debug for AuthCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthCode")
            .field("code_hash", &Redacted)
            .field("integration_key_id", &self.integration_key_id)
            .field("user_id", &self.user_id)
            .field("redirect_uri", &self.redirect_uri)
            .field("scopes", &self.scopes)
            .field("code_challenge", &self.code_challenge)
            .field("refresh_family_id", &self.refresh_family_id)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// A refresh token. `Debug` shows no hash.
#[derive(Clone, PartialEq, Eq)]
pub struct RefreshToken {
    /// SHA-256 of the token.
    pub token_hash: [u8; 32],
    /// The tokens issued from one code, each from the one before it.
    pub family_id: Uuid,
    pub integration_key_id: IntegrationKeyId,
    pub user_id: UserId,
    pub scopes: BTreeSet<String>,
    /// The token is valid while `expires_at > now`, unused and unrevoked.
    pub expires_at: OffsetDateTime,
}

impl fmt::Debug for RefreshToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefreshToken")
            .field("token_hash", &Redacted)
            .field("family_id", &self.family_id)
            .field("integration_key_id", &self.integration_key_id)
            .field("user_id", &self.user_id)
            .field("scopes", &self.scopes)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// A signed-in user's session on the login pages. `Debug` shows no hash.
#[derive(Clone, PartialEq, Eq)]
pub struct LoginSession {
    /// SHA-256 of the session ID the cookie carries.
    pub session_hash: [u8; 32],
    pub user_id: UserId,
    pub created_at: OffsetDateTime,
    /// The session is valid while `expires_at > now`.
    pub expires_at: OffsetDateTime,
    /// True once the user passed the TOTP step.
    pub totp_passed: bool,
    /// Wrong TOTP codes posted in this session.
    pub totp_failures: u32,
}

impl fmt::Debug for LoginSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginSession")
            .field("session_hash", &Redacted)
            .field("user_id", &self.user_id)
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .field("totp_passed", &self.totp_passed)
            .field("totp_failures", &self.totp_failures)
            .finish()
    }
}

/// What using an authorization code found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodeUse {
    /// The code was unused and unexpired; it is now used.
    Issued(AuthCode),
    /// The code was used before: its refresh-token family must be revoked.
    Replayed { refresh_family_id: Uuid },
    /// No such code, or an unused one that expired.
    Unknown,
}

/// Whose a refresh token is: its family and the integration key it was
/// issued to. Read by the revocation address (RFC 7009), which must check
/// the key before it revokes the family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RefreshFamily {
    pub family_id: Uuid,
    pub integration_key_id: IntegrationKeyId,
}

/// What using a refresh token found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefreshUse {
    /// The token was unused, unrevoked and unexpired; it is now used.
    Live(RefreshToken),
    /// The token was used or revoked before: its family must be revoked.
    Reused { family_id: Uuid },
    /// No such token, or an unused, unrevoked one that expired.
    Unknown,
}

impl KeyPurpose {
    pub fn as_str(self) -> &'static str {
        match self {
            KeyPurpose::Token => "token",
        }
    }

    pub(crate) fn parse(s: &str) -> Result<Self, StoreError> {
        match s {
            "token" => Ok(KeyPurpose::Token),
            _ => Err(StoreError::Db(format!("unknown key purpose {s:?}"))),
        }
    }
}

/// A new signing key must be live: one inserted already retired would never
/// sign, and would leave the purpose without a live key.
pub(crate) fn check_new_signing_key(key: &SigningKey) -> Result<(), StoreError> {
    if key.retired_at.is_some() {
        return Err(StoreError::Db(
            "a new signing key must not be retired".into(),
        ));
    }
    Ok(())
}

/// A TOTP step as the databases store it. Steps above `i64::MAX` are refused,
/// never wrapped.
pub(crate) fn step_to_db(step: u64) -> Result<i64, StoreError> {
    i64::try_from(step).map_err(|_| StoreError::Db("TOTP step out of range".into()))
}

/// A stored TOTP step. A negative value is an error.
pub(crate) fn step_from_db(step: i64) -> Result<u64, StoreError> {
    u64::try_from(step).map_err(|_| StoreError::Db("bad TOTP step in the database".into()))
}

/// A stored 32-byte hash.
pub(crate) fn hash32(bytes: Vec<u8>) -> Result<[u8; 32], StoreError> {
    bytes
        .try_into()
        .map_err(|_| StoreError::Db("bad hash in the database".into()))
}

/// How long a used authorization code is kept, so that a replay within that
/// time is still recognised and revokes its refresh-token family.
pub(crate) const USED_CODE_KEPT: Duration = Duration::days(1);

/// The time at or before which `delete_expired_oauth` deletes used codes.
pub(crate) fn used_code_cutoff(now: OffsetDateTime) -> Result<OffsetDateTime, StoreError> {
    match now.checked_sub(USED_CODE_KEPT) {
        Some(cutoff) => Ok(cutoff),
        None => Err(StoreError::Db("time out of range".into())),
    }
}

/// A stored count of TOTP failures. A negative value, or one above
/// `u32::MAX`, is an error.
pub(crate) fn failures_from_db(n: i64) -> Result<u32, StoreError> {
    u32::try_from(n).map_err(|_| StoreError::Db("bad TOTP failure count".into()))
}

/// A count of TOTP failures as PostgreSQL's `INTEGER` stores it. Counts above
/// `i32::MAX` are refused, never wrapped.
pub(crate) fn failures_to_db(n: u32) -> Result<i32, StoreError> {
    i32::try_from(n).map_err(|_| StoreError::Db("TOTP failure count out of range".into()))
}

/// What `use_auth_code` reports when its conditional update changed no row.
/// `found` is the code's refresh family and whether it was used, if the row
/// exists. A used code is a replay whatever its expiry.
pub(crate) fn code_miss(found: Option<(Uuid, bool)>) -> CodeUse {
    match found {
        Some((refresh_family_id, true)) => CodeUse::Replayed { refresh_family_id },
        _ => CodeUse::Unknown,
    }
}

/// What `use_refresh_token` reports when its conditional update changed no
/// row. `found` is the token's family and whether it was used or revoked, if
/// the row exists. A used or revoked token is a reuse whatever its expiry.
pub(crate) fn refresh_miss(found: Option<(Uuid, bool)>) -> RefreshUse {
    match found {
        Some((family_id, true)) => RefreshUse::Reused { family_id },
        _ => RefreshUse::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hashes of secrets never show in `Debug` output. Every ID is the
    /// nil GUID, so no other field can hold the hash's digits by chance.
    #[test]
    fn debug_redacts_hashes() {
        let hash = [0xab; 32];
        let (nil, at) = (Uuid::nil(), OffsetDateTime::UNIX_EPOCH);
        let request = AuthRequest {
            force_login_at: None,
            id_hash: hash,
            session_hash: hash,
            integration_key_id: IntegrationKeyId(nil),
            redirect_uri: "https://app.example.test/cb".to_owned(),
            scopes: BTreeSet::new(),
            state: None,
            code_challenge: None,
            expires_at: at,
        };
        let code = AuthCode {
            code_hash: hash,
            integration_key_id: IntegrationKeyId(nil),
            user_id: UserId(nil),
            redirect_uri: "https://app.example.test/cb".to_owned(),
            scopes: BTreeSet::new(),
            code_challenge: None,
            refresh_family_id: nil,
            expires_at: at,
        };
        let token = RefreshToken {
            token_hash: hash,
            family_id: nil,
            integration_key_id: IntegrationKeyId(nil),
            user_id: UserId(nil),
            scopes: BTreeSet::new(),
            expires_at: at,
        };
        let session = LoginSession {
            session_hash: hash,
            user_id: UserId(nil),
            created_at: at,
            expires_at: at,
            totp_passed: false,
            totp_failures: 0,
        };
        for text in [
            format!("{request:?}"),
            format!("{:?}", CodeUse::Issued(code)),
            format!("{:?}", RefreshUse::Live(token)),
            format!("{session:?}"),
        ] {
            assert!(text.contains("<redacted>"), "{text}");
            // 171 is 0xab in decimal, as a byte array prints.
            for shown in ["171", "abab", "ABAB"] {
                assert!(!text.contains(shown), "{shown} in {text}");
            }
        }
    }
}
