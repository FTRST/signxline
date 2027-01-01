//! Pure OAuth checks (spec §7): scopes, redirect URIs and PKCE. No I/O.

use std::collections::BTreeSet;

use aws_lc_rs::constant_time::verify_slices_are_equal;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

/// A scope signxline recognises.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    Signature,
    Impersonation,
    Extended,
}

impl Scope {
    /// The scope's name on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Signature => "signature",
            Scope::Impersonation => "impersonation",
            Scope::Extended => "extended",
        }
    }

    /// The scope with exactly this name (case-sensitive), if any.
    fn from_token(token: &str) -> Option<Scope> {
        match token {
            "signature" => Some(Scope::Signature),
            "impersonation" => Some(Scope::Impersonation),
            "extended" => Some(Scope::Extended),
            _ => None,
        }
    }
}

/// The scopes of a request: those signxline knows, and the rest in the
/// order first seen, without duplicates.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RequestedScopes {
    pub recognised: BTreeSet<Scope>,
    pub unrecognised: Vec<String>,
}

/// Why a `scope` parameter was refused. The text never repeats the input.
#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum ScopeError {
    #[error("no scope given")]
    Empty,
    #[error("a scope holds a character RFC 6749 §3.3 does not allow")]
    InvalidCharacter,
}

/// RFC 6749 §3.3: `scope-token = 1*( %x21 / %x23-5B / %x5D-7E )`.
fn is_scope_byte(b: u8) -> bool {
    matches!(b, 0x21 | 0x23..=0x5B | 0x5D..=0x7E)
}

/// Parses a space-separated `scope` value (RFC 6749 §3.3). Runs of spaces
/// and leading or trailing spaces are tolerated; duplicates collapse.
pub fn parse_scopes(s: &str) -> Result<RequestedScopes, ScopeError> {
    let mut out = RequestedScopes::default();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for token in s.split(' ').filter(|t| !t.is_empty()) {
        if !token.bytes().all(is_scope_byte) {
            return Err(ScopeError::InvalidCharacter);
        }
        match Scope::from_token(token) {
            Some(scope) => {
                out.recognised.insert(scope);
            }
            None => {
                if seen.insert(token) {
                    out.unrecognised.push(token.to_owned());
                }
            }
        }
    }
    if out.recognised.is_empty() && out.unrecognised.is_empty() {
        return Err(ScopeError::Empty);
    }
    Ok(out)
}

/// Whether `given` is one of the `registered` redirect URIs.
///
/// Exact byte equality (spec §7.3): no normalisation of case, trailing
/// slash, query or fragment, and no prefix match. One exception (D-0460,
/// RFC 8252 §7.3): a registered `http://127.0.0.1` or `http://[::1]`
/// address, with or without a port, also matches the same address on any
/// port, because a native app listens on whichever port is free. Only the
/// port may differ; scheme, host, path and query stay byte for byte.
pub fn redirect_uri_registered(registered: &[String], given: &str) -> bool {
    let loopback = loopback_parts(given);
    registered
        .iter()
        .any(|r| r == given || (loopback.is_some() && loopback_parts(r) == loopback))
}

/// The hosts of RFC 8252 §7.3 as they appear in a redirect URI. `localhost`
/// is left out, as §8.3 advises: a name can resolve elsewhere.
const LOOPBACK_PREFIXES: [&str; 2] = ["http://127.0.0.1", "http://[::1]"];

/// For an `http` loopback address, its prefix (scheme and host) and what
/// follows the port (path and query); `None` for every other URI. A port,
/// when present, is 1 to 65535 in digits without a leading zero. Anything
/// else after the host (`.`, `@`, a letter, `#`, an empty port) is not a
/// loopback address, so `http://127.0.0.1.example/` stays exact.
fn loopback_parts(uri: &str) -> Option<(&'static str, &str)> {
    let (prefix, after) = LOOPBACK_PREFIXES
        .iter()
        .find_map(|p| uri.strip_prefix(p).map(|rest| (*p, rest)))?;
    let rest = match after.strip_prefix(':') {
        Some(port_and_rest) => {
            let digits = port_and_rest.bytes().take_while(u8::is_ascii_digit).count();
            let port = &port_and_rest[..digits];
            if port.is_empty() || port.starts_with('0') || port.parse::<u16>().is_err() {
                return None;
            }
            &port_and_rest[digits..]
        }
        None => after,
    };
    (rest.is_empty() || rest.starts_with('/') || rest.starts_with('?')).then_some((prefix, rest))
}

/// RFC 7636 §4.1: `unreserved = ALPHA / DIGIT / "-" / "." / "_" / "~"`.
fn is_verifier_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

/// Whether `verifier` is a valid RFC 7636 code verifier whose S256
/// challenge, `BASE64URL(SHA256(verifier))`, equals `challenge`. The
/// comparison is in constant time.
pub fn pkce_s256_matches(challenge: &str, verifier: &str) -> bool {
    if !(43..=128).contains(&verifier.len()) || !verifier.bytes().all(is_verifier_byte) {
        return false;
    }
    let digest = Sha256::digest(verifier.as_bytes());
    let computed = URL_SAFE_NO_PAD.encode(&digest[..]);
    verify_slices_are_equal(computed.as_bytes(), challenge.as_bytes()).is_ok()
}
