//! The access-token signing keys (Plan 1.2 spec §7.6): P-256 keys for
//! ES256, their PKCS#8 sealed under the master key with the `kid` as owner
//! (D-0122). One key is live; a retired key verifies tokens for
//! [`RETIRED_GRACE`] after its retirement, then never again.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair,
    UnparsedPublicKey,
};
use signxline_core::{CryptoError, KeyRing, SecretPurpose};
use signxline_store::{KeyPurpose, SigningKey, Store, StoreError};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::clock::Clock;

/// The only algorithm signxline signs and verifies access tokens with.
pub const ALG_ES256: &str = "ES256";

/// How long a retired key still verifies tokens: until `retired_at` plus
/// this, exclusive (spec §7.6). Access tokens live at most 8 hours.
pub const RETIRED_GRACE: Duration = Duration::hours(8);

/// How long the cached set of verification keys is used before it is read
/// from the store again; an unknown `kid` reads it no more often either.
pub const KEY_SET_MAX_AGE: Duration = Duration::seconds(10);

/// Why a signing key could not be made, read or used. No variant carries
/// key bytes.
#[derive(thiserror::Error, Debug)]
pub enum KeyError {
    #[error(
        "there is no live token signing key; \"signxline serve\" with role api or all \
         creates one, \"signxline keys rotate token\" makes a new one"
    )]
    NoLiveKey,
    #[error("the token signing key {kid} has algorithm {alg:?}; only ES256 is supported")]
    UnsupportedAlg { kid: Uuid, alg: String },
    #[error("the token signing key {kid} cannot be unsealed: {source}")]
    Unseal {
        kid: Uuid,
        #[source]
        source: CryptoError,
    },
    #[error("the token signing key {kid} is not a usable P-256 key")]
    BadKey { kid: Uuid },
    #[error("the token signing key {kid} does not match its stored public key")]
    PublicKeyMismatch { kid: Uuid },
    #[error("could not generate a token signing key")]
    Generate,
    #[error("could not sign with the token signing key {kid}")]
    Sign { kid: Uuid },
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// The live key, ready to sign. `Debug` shows only the `kid`.
#[derive(Clone)]
pub struct Signer {
    kid: Uuid,
    pair: Arc<EcdsaKeyPair>,
}

impl Signer {
    pub fn kid(&self) -> Uuid {
        self.kid
    }

    /// An ES256 signature (`r ‖ s`, 64 bytes) over `message`.
    pub(crate) fn sign(&self, message: &[u8]) -> Result<Vec<u8>, KeyError> {
        // aws-lc-rs ignores the generator argument and uses its own.
        self.pair
            .sign(&SystemRandom::new(), message)
            .map(|sig| sig.as_ref().to_vec())
            .map_err(|_| KeyError::Sign { kid: self.kid })
    }
}

impl fmt::Debug for Signer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signer")
            .field("kid", &self.kid)
            .finish_non_exhaustive()
    }
}

/// A key that may verify tokens now: its stored algorithm and public key.
/// `Debug` shows only the `kid`.
#[derive(Clone)]
pub struct VerifyKey {
    kid: Uuid,
    alg: String,
    public_key: Vec<u8>,
}

impl VerifyKey {
    pub fn kid(&self) -> Uuid {
        self.kid
    }

    /// The algorithm stored with the key, which alone decides how a
    /// signature is checked.
    pub fn alg(&self) -> &str {
        &self.alg
    }

    /// Whether `signature` is this key's signature over `message`, by the
    /// stored algorithm. Any algorithm other than ES256 verifies nothing.
    pub fn verify(&self, message: &[u8], signature: &[u8]) -> bool {
        if self.alg != ALG_ES256 {
            return false;
        }
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &self.public_key)
            .verify(message, signature)
            .is_ok()
    }
}

impl fmt::Debug for VerifyKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifyKey")
            .field("kid", &self.kid)
            .finish_non_exhaustive()
    }
}

/// A stored `token` key's public half.
struct PublicEntry {
    alg: String,
    public_key: Vec<u8>,
    retired_at: Option<OffsetDateTime>,
}

impl PublicEntry {
    /// Live, or retired less than [`RETIRED_GRACE`] before `now`.
    fn usable_at(&self, now: OffsetDateTime) -> bool {
        match self.retired_at {
            None => true,
            Some(retired) => retired
                .checked_add(RETIRED_GRACE)
                .is_some_and(|end| now < end),
        }
    }
}

/// The `token` keys as last read from the store.
struct KeySet {
    loaded_at: OffsetDateTime,
    keys: HashMap<Uuid, PublicEntry>,
}

impl KeySet {
    /// Read less than [`KEY_SET_MAX_AGE`] ago. A clock that went back
    /// counts as stale.
    fn fresh_at(&self, now: OffsetDateTime) -> bool {
        let age = now - self.loaded_at;
        age >= Duration::ZERO && age < KEY_SET_MAX_AGE
    }
}

/// The token signing keys of one process: signs with the live key and finds
/// verification keys by `kid`. `Debug` shows nothing of the keys.
pub struct TokenKeys {
    store: Arc<dyn Store>,
    ring: KeyRing,
    clock: Arc<dyn Clock>,
    /// The live key's unsealed pair, by `kid`; only the latest is kept.
    pair: Mutex<Option<(Uuid, Arc<EcdsaKeyPair>)>>,
    /// Held across a reload, so concurrent callers reload once.
    key_set: tokio::sync::Mutex<Option<KeySet>>,
}

impl fmt::Debug for TokenKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenKeys").finish_non_exhaustive()
    }
}

impl TokenKeys {
    pub fn new(store: Arc<dyn Store>, ring: KeyRing, clock: Arc<dyn Clock>) -> TokenKeys {
        TokenKeys {
            store,
            ring,
            clock,
            pair: Mutex::new(None),
            key_set: tokio::sync::Mutex::new(None),
        }
    }

    /// Creates the first live `token` key unless one exists, in one
    /// conditional insert, so that API processes starting at once leave
    /// exactly one. True if this call created it; false if a live key
    /// existed (another process won), which is not an error.
    pub async fn ensure_first(
        store: &dyn Store,
        ring: &KeyRing,
        clock: &dyn Clock,
    ) -> Result<bool, KeyError> {
        let key = new_key(ring, clock.now())?;
        let mut tx = store.begin().await?;
        let inserted = tx.insert_first_signing_key(&key).await?;
        if inserted {
            tx.commit().await?;
        } else {
            tx.rollback().await?;
        }
        Ok(inserted)
    }

    /// Makes a new live `token` key and retires the live one at the clock's
    /// now, in one transaction. Returns the new key's `kid`.
    pub async fn rotate(
        store: &dyn Store,
        ring: &KeyRing,
        clock: &dyn Clock,
    ) -> Result<Uuid, KeyError> {
        let now = clock.now();
        let key = new_key(ring, now)?;
        let mut tx = store.begin().await?;
        tx.rotate_signing_key(&key, now).await?;
        tx.commit().await?;
        Ok(key.kid)
    }

    /// The live `token` key, read from the store on every call, so that no
    /// key signs once another process has retired it. The unsealed pair is
    /// cached by `kid`; its algorithm and public key are checked against
    /// the stored row on every call.
    pub async fn signer(&self) -> Result<Signer, KeyError> {
        let key = {
            let mut tx = self.store.begin_read().await?;
            let key = tx.live_signing_key(KeyPurpose::Token).await?;
            tx.rollback().await?;
            key
        }
        .ok_or(KeyError::NoLiveKey)?;
        let cached = self
            .pair
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|(kid, _)| *kid == key.kid)
            .map(|(_, pair)| pair.clone());
        let pair = match cached {
            Some(pair) => {
                check_pair(&key, &pair)?;
                pair
            }
            None => {
                let pair = Arc::new(unseal(&self.ring, &key)?);
                *self.pair.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some((key.kid, pair.clone()));
                pair
            }
        };
        self.learn_live(&key).await;
        Ok(Signer { kid: key.kid, pair })
    }

    /// The key `kid` among the `token` keys, if it may verify now: live, or
    /// retired less than [`RETIRED_GRACE`] ago by the clock. The set of keys
    /// is read from the store when it is [`KEY_SET_MAX_AGE`] old or older,
    /// so an unknown `kid` causes at most one read per that time.
    pub async fn verifier(&self, kid: Uuid) -> Result<Option<VerifyKey>, KeyError> {
        self.verifier_at(kid, self.clock.now()).await
    }

    /// [`TokenKeys::verifier`] at `now` instead of the clock's time, so that
    /// a caller that checks a token's expiry at `now` checks the key's grace
    /// and the age of the key set at the same `now`.
    pub async fn verifier_at(
        &self,
        kid: Uuid,
        now: OffsetDateTime,
    ) -> Result<Option<VerifyKey>, KeyError> {
        let mut set = self.key_set.lock().await;
        if !set.as_ref().is_some_and(|s| s.fresh_at(now)) {
            *set = Some(self.load_set(now).await?);
        }
        Ok(set
            .as_ref()
            .and_then(|s| s.keys.get(&kid))
            .filter(|entry| entry.usable_at(now))
            .map(|entry| VerifyKey {
                kid,
                alg: entry.alg.clone(),
                public_key: entry.public_key.clone(),
            }))
    }

    async fn load_set(&self, now: OffsetDateTime) -> Result<KeySet, KeyError> {
        // Every request with a token comes here once the set is old (#118).
        let mut tx = self.store.begin_read().await?;
        let rows = tx.signing_keys(KeyPurpose::Token).await?;
        tx.rollback().await?;
        let keys = rows
            .into_iter()
            .map(|k| {
                (
                    k.kid,
                    PublicEntry {
                        alg: k.alg,
                        public_key: k.public_key,
                        retired_at: k.retired_at,
                    },
                )
            })
            .collect();
        Ok(KeySet {
            loaded_at: now,
            keys,
        })
    }

    /// Adds the live key the signer just read to a loaded key set that does
    /// not hold it yet, so that a token signed right after a rotation
    /// verifies in this process before the next reload. It reads nothing
    /// from the store.
    async fn learn_live(&self, key: &SigningKey) {
        let mut set = self.key_set.lock().await;
        if let Some(set) = set.as_mut() {
            set.keys.entry(key.kid).or_insert_with(|| PublicEntry {
                alg: key.alg.clone(),
                public_key: key.public_key.clone(),
                retired_at: None,
            });
        }
    }
}

/// A new live `token` key with a random `kid`, its PKCS#8 sealed for that
/// `kid`.
fn new_key(ring: &KeyRing, now: OffsetDateTime) -> Result<SigningKey, KeyError> {
    let kid = Uuid::new_v4();
    let pair =
        EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).map_err(|_| KeyError::Generate)?;
    let pkcs8 = pair.to_pkcs8v1().map_err(|_| KeyError::Generate)?;
    let owner = kid.to_string();
    let private_key = ring.seal_secret(SecretPurpose::SigningKey, &owner, pkcs8.as_ref());
    Ok(SigningKey {
        kid,
        purpose: KeyPurpose::Token,
        alg: ALG_ES256.to_owned(),
        private_key,
        public_key: pair.public_key().as_ref().to_vec(),
        created_at: now,
        retired_at: None,
    })
}

/// Unseals a stored key. The sealed secret's associated data binds only the
/// purpose and the `kid`, not the algorithm or the public key, so both are
/// checked here: the algorithm must be ES256 and the unsealed pair's public
/// key must equal the stored one byte for byte.
fn unseal(ring: &KeyRing, key: &SigningKey) -> Result<EcdsaKeyPair, KeyError> {
    check_alg(key)?;
    let (kid, owner) = (key.kid, key.kid.to_string());
    let pkcs8 = ring
        .open_secret(SecretPurpose::SigningKey, &owner, &key.private_key)
        .map_err(|source| KeyError::Unseal { kid, source })?;
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8)
        .map_err(|_| KeyError::BadKey { kid: key.kid })?;
    check_pair(key, &pair)?;
    Ok(pair)
}

fn check_alg(key: &SigningKey) -> Result<(), KeyError> {
    if key.alg != ALG_ES256 {
        return Err(KeyError::UnsupportedAlg {
            kid: key.kid,
            alg: key.alg.clone(),
        });
    }
    Ok(())
}

/// The stored row still names ES256 and the pair's public key.
fn check_pair(key: &SigningKey, pair: &EcdsaKeyPair) -> Result<(), KeyError> {
    check_alg(key)?;
    if pair.public_key().as_ref() != key.public_key.as_slice() {
        return Err(KeyError::PublicKeyMismatch { kid: key.kid });
    }
    Ok(())
}
