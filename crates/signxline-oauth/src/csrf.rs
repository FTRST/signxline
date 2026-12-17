//! The synchronizer token of the login forms (spec §7.3, design §13): bound
//! to the pre-login or session cookie the form belongs to, derived from it
//! with a key of the instance, and stored nowhere.
//!
//! token = base64url without padding of HMAC-SHA256(`keyring.derive_key("csrf")`,
//! `"signxline-csrf\0"` ‖ the cookie's value). It is never the bare SHA-256
//! of the cookie: that is the stored session hash.

use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::hmac;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use signxline_core::{KeyRing, Secret};

/// The label of the key derived from the master key for these tokens.
const KEY_LABEL: &str = "csrf";

/// What the HMAC covers before the cookie's value.
const DOMAIN: &[u8] = b"signxline-csrf\0";

/// The token for the form that belongs to the cookie whose value is
/// `cookie`.
pub fn token(keyring: &KeyRing, cookie: &str) -> Secret {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &keyring.derive_key(KEY_LABEL));
    let mut message = Vec::with_capacity(DOMAIN.len() + cookie.len());
    message.extend_from_slice(DOMAIN);
    message.extend_from_slice(cookie.as_bytes());
    let tag = hmac::sign(&key, &message);
    Secret(URL_SAFE_NO_PAD.encode(tag.as_ref()))
}

/// Whether `given` is the token for `cookie`, compared in constant time.
pub fn verify(keyring: &KeyRing, cookie: &str, given: &str) -> bool {
    let expected = token(keyring, cookie);
    verify_slices_are_equal(expected.expose().as_bytes(), given.as_bytes()).is_ok()
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use sha2::{Digest, Sha256};
    use signxline_core::{KeyRing, MasterKey};

    use super::{token, verify};

    #[test]
    fn token_is_bound_to_cookie_and_key() {
        let ring = KeyRing::new(MasterKey::generate());
        let a = token(&ring, "cookie-a");
        // The same cookie and key: the same token, 32 bytes base64url.
        assert_eq!(a, token(&ring, "cookie-a"));
        assert_eq!(a.expose().len(), 43);
        assert!(verify(&ring, "cookie-a", a.expose()));
        // Another cookie, or another master key: another token.
        assert_ne!(a, token(&ring, "cookie-b"));
        assert!(!verify(&ring, "cookie-b", a.expose()));
        let other = KeyRing::new(MasterKey::generate());
        assert!(!verify(&other, "cookie-a", a.expose()));
        // Never the stored hash of the cookie.
        let bare = URL_SAFE_NO_PAD.encode(&Sha256::digest(b"cookie-a")[..]);
        assert_ne!(a.expose(), bare);
        assert!(!verify(&ring, "cookie-a", &bare));
    }

    #[test]
    fn verify_refuses_near_misses() {
        let ring = KeyRing::new(MasterKey::generate());
        let good = token(&ring, "cookie").expose().to_owned();
        for bad in [
            String::new(),
            good[..42].to_owned(),
            format!("{good}A"),
            format!("{good}="),
            good.to_uppercase(),
        ] {
            assert!(!verify(&ring, "cookie", &bad), "{bad}");
        }
        assert!(verify(&ring, "cookie", &good));
    }
}
