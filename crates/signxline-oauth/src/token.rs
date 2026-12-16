//! Access tokens (Plan 1.2 spec §7.6): compact JWS (RFC 7515) JWTs
//! (RFC 7519), signed with ES256 by the live `token` key. The algorithm
//! that checks a signature is the stored key's, never the header's.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::de::{Deserializer, IgnoredAny};
use serde::{Deserialize, Serialize};
use signxline_core::{AccountId, IntegrationKeyId, Secret, UserId};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::signing::{ALG_ES256, KeyError, Signer, TokenKeys};

/// The longest token `verify` reads; anything longer is refused unread.
pub const MAX_TOKEN_LEN: usize = 8 * 1024;

/// The claims of an access token. Its `jti` identifies it; the token's
/// string does not (see [`verify`]). `iat` and `exp` are NumericDates (whole
/// Unix seconds); `sub` and `client_id` are GUID strings; `scope` is
/// space-separated.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessClaims {
    pub iss: String,
    pub sub: UserId,
    pub scope: String,
    #[serde(with = "time::serde::timestamp")]
    pub iat: OffsetDateTime,
    #[serde(with = "time::serde::timestamp")]
    pub exp: OffsetDateTime,
    pub client_id: IntegrationKeyId,
    pub jti: String,
    /// The user's accounts at issue time; informational only.
    pub accounts: Vec<AccountId>,
}

/// Why a token was refused or could not be made. No variant carries token
/// text or key bytes.
#[derive(thiserror::Error, Debug)]
pub enum TokenError {
    #[error("the token is malformed")]
    Malformed,
    #[error("the token's header is not acceptable")]
    BadHeader,
    #[error("the token's signing key is unknown or no longer valid")]
    UnknownKey,
    #[error("the token's signature is invalid")]
    BadSignature,
    #[error("the token's claims are malformed")]
    BadClaims,
    #[error("the token was issued by another issuer")]
    WrongIssuer,
    #[error("the token has expired")]
    Expired,
    #[error(transparent)]
    Keys(#[from] KeyError),
}

/// Signs `claims` with `signer`: header `{"alg":"ES256","typ":"JWT","kid":…}`,
/// each part base64url without padding, the signature over the ASCII
/// `header.payload`.
pub fn issue(signer: &Signer, claims: &AccessClaims) -> Result<Secret, TokenError> {
    let header = format!(
        r#"{{"alg":"ES256","typ":"JWT","kid":"{}"}}"#,
        signer.kid().hyphenated()
    );
    let payload = serde_json::to_vec(claims).map_err(|_| TokenError::BadClaims)?;
    let mut token = URL_SAFE_NO_PAD.encode(header.as_bytes());
    token.push('.');
    URL_SAFE_NO_PAD.encode_string(payload, &mut token);
    let signature = signer.sign(token.as_bytes())?;
    token.push('.');
    URL_SAFE_NO_PAD.encode_string(signature, &mut token);
    Ok(Secret(token))
}

/// Checks the access token `s` and returns its claims. `now` decides the
/// token's expiry, the key's grace and the age of the cached key set alike.
///
/// An ES256 signature `(r, s)` also verifies as `(r, n − s)`, so whoever holds
/// a token can make another string with the same claims that verifies too.
/// A token is therefore identified by its `jti`, never by its string or a
/// hash of it (revocation, single use, rate limits and caches included). It must have exactly
/// three parts of strict base64url without padding; a header that is a JSON
/// object with `alg` `ES256`, a `kid` in GUID form and no `crit`; a key of
/// `purpose = token` with that `kid` that may verify now; a valid signature
/// by that key's stored algorithm, checked before the claims are read; `iss`
/// equal to `iss`; and `exp > now` (no leeway).
pub async fn verify(
    keys: &TokenKeys,
    iss: &str,
    s: &str,
    now: OffsetDateTime,
) -> Result<AccessClaims, TokenError> {
    if s.len() > MAX_TOKEN_LEN {
        return Err(TokenError::Malformed);
    }
    let mut parts = s.split('.');
    let (Some(header64), Some(payload64), Some(signature64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(TokenError::Malformed);
    };
    let header = decode(header64)?;
    let payload = decode(payload64)?;
    let signature = decode(signature64)?;
    let kid = header_kid(&header)?;
    let key = keys
        .verifier_at(kid, now)
        .await?
        .ok_or(TokenError::UnknownKey)?;
    let signed = &s[..header64.len() + 1 + payload64.len()];
    if !key.verify(signed.as_bytes(), &signature) {
        return Err(TokenError::BadSignature);
    }
    if payload.first() != Some(&b'{') {
        return Err(TokenError::BadClaims);
    }
    let claims: AccessClaims =
        serde_json::from_slice(&payload).map_err(|_| TokenError::BadClaims)?;
    if claims.iss != iss {
        return Err(TokenError::WrongIssuer);
    }
    if claims.exp <= now {
        return Err(TokenError::Expired);
    }
    Ok(claims)
}

/// Strict base64url without padding; non-canonical trailing bits refused.
fn decode(part: &str) -> Result<Vec<u8>, TokenError> {
    URL_SAFE_NO_PAD
        .decode(part)
        .map_err(|_| TokenError::Malformed)
}

/// The header members `verify` reads. Others are ignored; a member read
/// here that appears twice is refused.
#[derive(Deserialize)]
struct Header {
    alg: String,
    kid: String,
    #[serde(default, deserialize_with = "present")]
    crit: bool,
}

/// True whenever the member is there, whatever its value (`null` too).
fn present<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    IgnoredAny::deserialize(d)?;
    Ok(true)
}

/// The `kid` of an acceptable header: a JSON object (not an array, which
/// serde would also map to the struct) with `alg` `ES256`, no `crit`
/// (RFC 7515 §4.1.11: no extension is understood here), and a `kid` that is
/// a GUID in its lower-case hyphenated form.
fn header_kid(header: &[u8]) -> Result<Uuid, TokenError> {
    if header.first() != Some(&b'{') {
        return Err(TokenError::BadHeader);
    }
    let h: Header = serde_json::from_slice(header).map_err(|_| TokenError::BadHeader)?;
    if h.alg != ALG_ES256 || h.crit {
        return Err(TokenError::BadHeader);
    }
    let kid = Uuid::parse_str(&h.kid).map_err(|_| TokenError::BadHeader)?;
    if kid.hyphenated().to_string() != h.kid {
        return Err(TokenError::BadHeader);
    }
    Ok(kid)
}
