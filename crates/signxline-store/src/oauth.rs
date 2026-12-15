//! The OAuth rows (Plan 1.2 spec §5): integration keys, their RSA public
//! keys, consents and token signing keys. No row here holds a plaintext
//! secret: client secrets are stored as SHA-256 only, private keys sealed.

use std::collections::BTreeSet;

use signxline_core::{AccountId, IntegrationKeyId, SealedSecret, UserId};
use time::OffsetDateTime;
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
