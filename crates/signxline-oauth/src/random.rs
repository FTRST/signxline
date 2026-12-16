//! Random secrets and their stored form (Plan 1.2, Global Constraints):
//! 256 bits from the operating system's generator, base64url without
//! padding, stored only as SHA-256.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use signxline_core::Secret;

/// A new random secret: 32 bytes from the operating system's generator
/// (`aws_lc_rs::rand::fill`), base64url without padding (43 characters).
///
/// # Panics
/// When the operating system's generator fails; no secret is then safe to
/// hand out.
pub fn token() -> Secret {
    let mut bytes = [0u8; 32];
    aws_lc_rs::rand::fill(&mut bytes)
        .expect("the operating system's random number generator failed");
    Secret(URL_SAFE_NO_PAD.encode(bytes))
}

/// `N` bytes from the operating system's generator
/// (`aws_lc_rs::rand::fill`).
///
/// # Panics
/// When the operating system's generator fails.
pub fn bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    aws_lc_rs::rand::fill(&mut bytes)
        .expect("the operating system's random number generator failed");
    bytes
}

/// SHA-256 of `s`'s UTF-8 bytes: the form in which a secret is stored.
pub fn hash(s: &str) -> [u8; 32] {
    Sha256::digest(s.as_bytes()).into()
}
