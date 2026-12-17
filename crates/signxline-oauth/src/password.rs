//! Password hashing with argon2id. These calls are slow on purpose and
//! synchronous: async callers run them in `tokio::task::spawn_blocking`,
//! never while a store transaction is open.

use std::sync::LazyLock;

use argon2::{Algorithm, Argon2, Params, PasswordHasher, PasswordVerifier, Version};
use signxline_core::Secret;

/// Hashing failed. The text names argon2's reason, never the password.
#[derive(thiserror::Error, Debug)]
#[error("could not hash the password: {0}")]
pub struct PasswordError(String);

/// Hashes a password with argon2id (m = 19456 KiB, t = 2, p = 1) into a PHC
/// string.
pub fn hash_password(password: &Secret) -> Result<Secret, PasswordError> {
    let params = Params::new(19456, 2, 1, None).map_err(|e| PasswordError(e.to_string()))?;
    let hash = Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password(password.expose().as_bytes())
        .map_err(|e| PasswordError(e.to_string()))?;
    Ok(Secret(hash.to_string()))
}

/// Whether `password` matches the PHC string `hash`. A malformed hash
/// matches nothing.
pub fn verify_password(hash: &Secret, password: &str) -> bool {
    Argon2::default()
        .verify_password(password.as_bytes(), hash.expose())
        .is_ok()
}

/// The hash `dummy_verify` checks against: a random throwaway password,
/// hashed once per process with the parameters above. `None` only if
/// hashing failed.
static DUMMY_HASH: LazyLock<Option<Secret>> =
    LazyLock::new(|| hash_password(&crate::random::token()).ok());

/// Runs one password check against a fixed hash and discards the result, so
/// that a sign-in with an unknown email costs about what a wrong password
/// costs. The first call in a process also makes that hash.
pub fn dummy_verify(password: &str) {
    if let Some(hash) = DUMMY_HASH.as_ref() {
        let _ = std::hint::black_box(verify_password(hash, std::hint::black_box(password)));
    }
}
