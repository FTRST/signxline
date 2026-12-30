//! Client authentication at the token endpoint for the code and refresh
//! grants (spec §7.2; RFC 6749 §2.3.1, RFC 7617).
//!
//! An integration key with at least one client secret is confidential: it
//! authenticates with HTTP Basic, its `client_id` and secret each
//! form-urlencoded before they are joined and base64-encoded (RFC 6749
//! §2.3.1), and a `client_id` in the body, if sent, must name the same key.
//! The SHA-256 of the given secret is compared in constant time with every
//! stored hash, without stopping at a match. A key with no secret is public:
//! it names itself with `client_id` in the body and sends no Basic
//! credentials. A `client_secret` in the body is refused, whatever else the
//! request holds: secrets travel in the header only.
//!
//! Every refusal is `invalid_client` (`401` with `WWW-Authenticate`, which
//! [`OAuthError`] adds), except one over a rate limit (`429`); a store error
//! is `server_error`. No log line, error
//! or `Debug` text holds a header, a secret or a submitted ID: no type here
//! that holds one derives `Debug`.

use aws_lc_rs::constant_time::verify_slices_are_equal;
use axum::http::{HeaderMap, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use signxline_core::{IntegrationKeyId, Secret};
use signxline_store::{IntegrationKey, Store, StoreError};
use uuid::Uuid;

use crate::code_grant::server_error;
use crate::error::OAuthError;
use crate::routes::optional;
use crate::state::OAuthState;
use crate::{limits, random};

/// The scheme of HTTP Basic (RFC 7617), compared without case.
const BASIC: &str = "Basic";

/// The body parameter that would carry a client secret; refused.
const CLIENT_SECRET: &str = "client_secret";

/// An authenticated client.
pub(crate) struct Client {
    pub key: IntegrationKey,
    /// The key has no client secret: it named itself with `client_id` and
    /// must have used PKCE.
    pub public: bool,
}

/// The credentials of an `Authorization: Basic` header, decoded. Holds the
/// secret, so it has no `Debug`.
struct BasicCredentials {
    client_id: String,
    secret: Secret,
}

/// Authenticates the client of a token request from its `Authorization`
/// headers and its body `params`, in this order:
///
/// 1. a `client_secret` in the body, with any value: `invalid_client`;
/// 2. more than one `Authorization` header, one of another scheme than
///    Basic, or Basic credentials that do not decode: `invalid_client`;
/// 3. the client ID from Basic, else from the body (`client_id` sent twice
///    is `invalid_request`); none, one that is not a GUID, or a body
///    `client_id` that names another key than Basic: `invalid_client`;
/// 4. the key and its secret hashes, in one transaction; no key:
///    `invalid_client`;
/// 5. a key with a secret needs Basic and a secret that matches one of its
///    hashes; a key without one must not send Basic. Else `invalid_client`;
/// 6. the rate limits of the key and of its account (spec §8.3), only once
///    the client has authenticated, since a `client_id` is public and must
///    not let anyone drain a key's or an account's bucket: over a limit,
///    `429`. A public key has no secret and a public client ID, so naming it
///    only checks that its own bucket is not empty; the code or refresh grant
///    charges that bucket, not its account's, once it has succeeded. Failed grants and
///    guessing a secret are limited by the client address only, at the token
///    endpoint.
pub(crate) async fn authenticate(
    state: &OAuthState,
    headers: &HeaderMap,
    params: &[(String, String)],
) -> Result<Client, OAuthError> {
    if params.iter().any(|(name, _)| name == CLIENT_SECRET) {
        return Err(OAuthError::InvalidClient);
    }
    let basic = basic_credentials(headers)?;
    let body_id = optional(params, "client_id")?;
    let id = match (&basic, body_id) {
        (Some(basic), body_id) => {
            let id = parse_id(&basic.client_id)?;
            if let Some(body_id) = body_id
                && parse_id(body_id)? != id
            {
                return Err(OAuthError::InvalidClient);
            }
            id
        }
        (None, Some(body_id)) => parse_id(body_id)?,
        (None, None) => return Err(OAuthError::InvalidClient),
    };

    let (key, secrets) = read_client(&*state.store, id)
        .await
        .map_err(|e| server_error("store", &e))?;
    let key = key.ok_or(OAuthError::InvalidClient)?;
    if secrets.is_empty() {
        // A public key: Basic credentials cannot match a secret it does not
        // have.
        if basic.is_some() {
            return Err(OAuthError::InvalidClient);
        }
        // It has no secret to prove and its ID is public: naming it takes
        // nothing from its bucket; the grant charges it once it succeeded.
        limits::peek_public_key(state, &key)?;
        return Ok(Client { key, public: true });
    }
    let Some(basic) = basic else {
        return Err(OAuthError::InvalidClient);
    };
    if !secret_matches(basic.secret.expose(), &secrets) {
        return Err(OAuthError::InvalidClient);
    }
    // Authenticated: only now is the key's or its account's bucket charged.
    limits::check_token_key(state, &key)?;
    Ok(Client { key, public: false })
}

/// The Basic credentials of the request, if it sent an `Authorization`
/// header. More than one header, a header of another scheme (the scheme is
/// compared without case, RFC 7617 §2), credentials that are not standard
/// base64 with padding, not UTF-8, without a `:`, or whose halves do not
/// form-urlencoded-decode: `invalid_client`.
fn basic_credentials(headers: &HeaderMap) -> Result<Option<BasicCredentials>, OAuthError> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(OAuthError::InvalidClient);
    }
    let value = value.to_str().map_err(|_| OAuthError::InvalidClient)?;
    let (scheme, credentials) = value.split_once(' ').ok_or(OAuthError::InvalidClient)?;
    if !scheme.eq_ignore_ascii_case(BASIC) {
        return Err(OAuthError::InvalidClient);
    }
    let decoded = STANDARD
        .decode(credentials.trim_start_matches(' '))
        .map_err(|_| OAuthError::InvalidClient)?;
    let decoded = String::from_utf8(decoded).map_err(|_| OAuthError::InvalidClient)?;
    let (client_id, secret) = decoded.split_once(':').ok_or(OAuthError::InvalidClient)?;
    Ok(Some(BasicCredentials {
        client_id: form_decode(client_id).ok_or(OAuthError::InvalidClient)?,
        secret: Secret(form_decode(secret).ok_or(OAuthError::InvalidClient)?),
    }))
}

/// `application/x-www-form-urlencoded` decoding of one value (RFC 6749
/// §2.3.1, appendix B): `+` is a space, `%XX` the byte `XX`. A `%` not
/// followed by two hex digits, or a result that is not UTF-8: `None`.
fn form_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                let high = hex_value(*bytes.get(i + 1)?)?;
                let low = hex_value(*bytes.get(i + 2)?)?;
                out.push((high << 4) | low);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// The value of one hex digit, either case.
fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// A client ID that is an integration key ID, else `invalid_client`.
fn parse_id(s: &str) -> Result<IntegrationKeyId, OAuthError> {
    s.parse().map_err(|_| OAuthError::InvalidClient)
}

/// Whether the SHA-256 of `secret` equals one of the `stored` hashes. Each
/// hash is compared in constant time, and every one is compared, so the time
/// taken does not tell which matched.
fn secret_matches(secret: &str, stored: &[(Uuid, [u8; 32])]) -> bool {
    let given = random::hash(secret);
    let mut matched = false;
    for (_, hash) in stored {
        matched |= verify_slices_are_equal(&given, hash).is_ok();
    }
    matched
}

/// The integration key `id` and its client secret hashes, in one
/// transaction that ends before this returns.
async fn read_client(
    store: &dyn Store,
    id: IntegrationKeyId,
) -> Result<(Option<IntegrationKey>, Vec<(Uuid, [u8; 32])>), StoreError> {
    let mut tx = store.begin().await?;
    let key = tx.get_integration_key(id).await?;
    let key = key.filter(|k| !k.disabled);
    let secrets = if key.is_some() {
        tx.client_secret_hashes(id).await?
    } else {
        Vec::new()
    };
    tx.rollback().await?;
    Ok((key, secrets))
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue, header};

    use super::{basic_credentials, form_decode, secret_matches};
    use crate::error::OAuthError;
    use crate::random;

    #[test]
    fn form_decode_cases() {
        assert_eq!(form_decode("a+b%2Bc%3Ad%25e").as_deref(), Some("a b+c:d%e"));
        assert_eq!(form_decode("%c3%A9").as_deref(), Some("é"));
        assert_eq!(form_decode("").as_deref(), Some(""));
        for bad in ["%", "%2", "%e", "%zz", "a%2", "%ff"] {
            assert_eq!(form_decode(bad), None, "{bad}");
        }
    }

    fn headers(values: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for v in values {
            h.append(header::AUTHORIZATION, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn basic_credentials_cases() {
        // "id:sec+ret" and "id:sec%2Bret", base64.
        let plain = "Basic aWQ6c2VjK3JldA==";
        let creds = basic_credentials(&headers(&[plain])).unwrap().unwrap();
        assert_eq!(creds.client_id, "id");
        assert_eq!(creds.secret.expose(), "sec ret");
        let encoded = "bAsIc aWQ6c2VjJTJCcmV0";
        let creds = basic_credentials(&headers(&[encoded])).unwrap().unwrap();
        assert_eq!(creds.secret.expose(), "sec+ret");
        assert!(basic_credentials(&headers(&[])).unwrap().is_none());
        for bad in [
            vec![plain, plain],
            vec!["Bearer aWQ6c2VjK3JldA=="],
            vec!["Basic"],
            vec!["Basic aWQ6c2VjK3JldA"],
            vec!["Basic !!!!"],
            // "idsecret": no colon.
            vec!["Basic aWRzZWNyZXQ="],
        ] {
            let result = basic_credentials(&headers(&bad));
            assert_eq!(result.err(), Some(OAuthError::InvalidClient), "{bad:?}");
        }
    }

    #[test]
    fn secret_matches_any_stored_hash() {
        let stored = vec![
            (uuid::Uuid::new_v4(), random::hash("throwaway-secret-1")),
            (uuid::Uuid::new_v4(), random::hash("throwaway-secret-2")),
        ];
        assert!(secret_matches("throwaway-secret-1", &stored));
        assert!(secret_matches("throwaway-secret-2", &stored));
        assert!(!secret_matches("throwaway-secret-3", &stored));
        assert!(!secret_matches("", &stored));
        assert!(!secret_matches("throwaway-secret-1", &[]));
    }
}
