//! The JWT bearer grant (RFC 7523 §2.1; spec §7.2; D-0007, D-0008,
//! D-0124): an integration key's RSA-signed assertion for one of its
//! users, exchanged at `POST /oauth/token` for a one-hour access token with
//! no refresh token.
//!
//! The order of the checks matters. First the assertion's form and header
//! and its `iss`; then the integration key named by `iss` and its RSA keys,
//! read in one transaction that ends before any RSA work (`Store::begin`
//! is `BEGIN IMMEDIATE` on SQLite); then the signature; then the rate
//! limits of the key and its account (spec §8.3), over which the answer is
//! `429`. An assertion whose signature fails is limited by the client
//! address only, so that nobody can drain a key's buckets with its public
//! `iss`. Only after the signature verified is any other claim read, the
//! user looked up, the scopes checked and logged, and the consent read.
//! Every refusal up to and including the signature is the same
//! `invalid_grant`, so an answer tells nothing about which users exist.
//!
//! No error, log line or `Debug` text holds the assertion, a claim's value,
//! a token or key bytes: no type here that holds one derives `Debug`, and
//! every error is an [`OAuthError`] with a fixed description.

use std::collections::BTreeSet;

use aws_lc_rs::signature::{RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};
use axum::Json;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny};
use serde_json::json;
use signxline_core::oauth::Scope;
use signxline_core::{IntegrationKeyId, UserId};
use signxline_store::{
    Consent, IntegrationKey, Membership, RsaPublicKey, Store, StoreError, User, UserStatus,
};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::error::OAuthError;
use crate::scopes::{check_requested, scope_string};
use crate::state::OAuthState;
use crate::token::{self, AccessClaims};
use crate::{limits, random};

/// The `grant_type` of this grant (RFC 7523 §2.1).
pub const GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";

/// The longest assertion read; anything longer is refused unread. An
/// assertion signed with an 8192-bit key takes well under 3 KiB.
pub const MAX_ASSERTION_LEN: usize = 8 * 1024;

/// The header `alg` of an assertion.
pub const ALG_RS256: &str = "RS256";

/// The C# SDK's name for the same algorithm, the only other `alg` accepted
/// (D-0007). The header chooses nothing: every signature is checked as RS256.
pub const ALG_RS256_URI: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";

/// The clock skew allowed on `exp`, `iat` and `nbf` (spec §7.2).
pub const LEEWAY: Duration = Duration::seconds(60);

/// The longest an assertion may be valid: `exp` at most this many seconds
/// after `iat` (D-0008).
pub const MAX_ASSERTION_LIFETIME_SECS: i64 = 7200;

/// How long the access token lasts (D-0008): `expires_in` 3600.
pub const TOKEN_LIFETIME: Duration = Duration::hours(1);

/// The scope the user's consent must cover even when the request does not
/// name it (D-0008).
const CONSENT_ALWAYS: Scope = Scope::Impersonation;

/// `grant_type=urn:ietf:params:oauth:grant-type:jwt-bearer` with its one
/// `assertion`: checks the assertion and answers `200` with
/// `access_token`, `token_type` `Bearer` and `expires_in` `3600`.
pub(crate) async fn grant(state: &OAuthState, assertion: &str) -> Result<Response, OAuthError> {
    let issuer = state.issuer().ok_or(OAuthError::ServerError)?;
    let now = state.clock.now();

    // The form, the header and `iss`; nothing else is read yet.
    let parsed = Assertion::parse(assertion)?;
    let iss: IntegrationKeyId = parsed
        .issuer()?
        .parse()
        .map_err(|_| OAuthError::InvalidGrant)?;

    // The integration key and its RSA keys, in a transaction that has
    // ended before the RSA work.
    let (key, rsa_keys) = read_key(&*state.store, iss)
        .await
        .map_err(|e| server_error("store", &e))?;
    let key = key.ok_or(OAuthError::InvalidGrant)?;
    if !parsed.verifies_with(&rsa_keys) {
        return Err(OAuthError::InvalidGrant);
    }
    // The rate limits of the key and its account (spec §8.3), only once the
    // assertion is the key's own: `iss` is public, and a forged assertion
    // must not drain them.
    limits::check_token_key(state, &key)?;

    // From here the assertion is the integration key's own.
    let claims = parsed.claims()?;
    check_audience(&claims.aud, &state.hosts.oauth)?;
    check_times(&claims, now)?;
    // A key whose allowed scopes leave out `impersonation` may never use
    // this grant (D-0008), whatever consent rows exist.
    if !key
        .allowed_scopes
        .iter()
        .any(|s| s == CONSENT_ALWAYS.as_str())
    {
        return Err(OAuthError::UnauthorizedClient);
    }
    let requested = check_requested(&claims.scope, &key.allowed_scopes)?;
    state
        .scope_log
        .log_unrecognised(key.id, &requested.unrecognised);

    // The user, the memberships and the consent, in one transaction.
    let sub: UserId = claims.sub.parse().map_err(|_| OAuthError::InvalidGrant)?;
    let (user, memberships, consent) = read_user(&*state.store, sub, &key)
        .await
        .map_err(|e| server_error("store", &e))?;
    let user = user
        .filter(|u| u.status == UserStatus::Active)
        .ok_or(OAuthError::InvalidGrant)?;
    if !consent_covers(consent.as_ref(), &requested.recognised) {
        return Err(OAuthError::ConsentRequired);
    }

    let signer = state
        .token_keys
        .signer()
        .await
        .map_err(|e| server_error("signing keys", &e))?;
    let exp = now
        .checked_add(TOKEN_LIFETIME)
        .ok_or(OAuthError::ServerError)?;
    let access = AccessClaims {
        iss: issuer,
        sub: user.id,
        scope: scope_string(&requested.recognised),
        iat: now,
        exp,
        client_id: key.id,
        jti: random::token().expose().to_owned(),
        accounts: memberships.iter().map(|m| m.account_id).collect(),
    };
    let token = token::issue(&signer, &access).map_err(|e| server_error("access token", &e))?;
    Ok(Json(json!({
        "access_token": token.expose(),
        "token_type": "Bearer",
        "expires_in": TOKEN_LIFETIME.whole_seconds(),
    }))
    .into_response())
}

/// An assertion split into its parts, its header checked. Holds no `Debug`.
struct Assertion<'a> {
    /// `header.payload`, the ASCII the signature is over.
    signed: &'a str,
    payload: Vec<u8>,
    signature: Vec<u8>,
    /// The header's `kid`, if it named one.
    kid: Option<Uuid>,
}

impl<'a> Assertion<'a> {
    /// At most [`MAX_ASSERTION_LEN`] bytes; exactly three parts of strict
    /// base64url without padding; a header that is a JSON object with `alg`
    /// exactly [`ALG_RS256`] or [`ALG_RS256_URI`], no `crit` (RFC 7515
    /// §4.1.11: no extension is understood here), and a `kid`, if any, that
    /// is a GUID. Anything else is `invalid_grant`.
    fn parse(s: &'a str) -> Result<Assertion<'a>, OAuthError> {
        if s.len() > MAX_ASSERTION_LEN {
            return Err(OAuthError::InvalidGrant);
        }
        let mut parts = s.split('.');
        let (Some(header64), Some(payload64), Some(signature64), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(OAuthError::InvalidGrant);
        };
        let header = decode(header64)?;
        let payload = decode(payload64)?;
        let signature = decode(signature64)?;
        let kid = header_kid(&header)?;
        Ok(Assertion {
            signed: &s[..header64.len() + 1 + payload64.len()],
            payload,
            signature,
            kid,
        })
    }

    /// The payload's `iss`, the one claim read before the signature: a
    /// string, present once.
    fn issuer(&self) -> Result<String, OAuthError> {
        if self.payload.first() != Some(&b'{') {
            return Err(OAuthError::InvalidGrant);
        }
        let only: IssuerOnly =
            serde_json::from_slice(&self.payload).map_err(|_| OAuthError::InvalidGrant)?;
        Ok(only.iss)
    }

    /// Whether one of `keys` verifies the signature by RSASSA-PKCS1-v1_5
    /// with SHA-256, a modulus of 2048 to 8192 bits (public-key operations
    /// only, D-0009): the key the header's `kid` names, or, without a
    /// `kid`, any of them.
    fn verifies_with(&self, keys: &[RsaPublicKey]) -> bool {
        keys.iter()
            .filter(|k| self.kid.is_none_or(|kid| k.kid == kid))
            .any(|k| {
                UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, &k.spki_der)
                    .verify(self.signed.as_bytes(), &self.signature)
                    .is_ok()
            })
    }

    /// The claims, with their exact types. Read only after the signature
    /// verified.
    fn claims(&self) -> Result<Claims, OAuthError> {
        serde_json::from_slice(&self.payload).map_err(|_| OAuthError::InvalidGrant)
    }
}

/// Strict base64url without padding; non-canonical trailing bits refused.
fn decode(part: &str) -> Result<Vec<u8>, OAuthError> {
    URL_SAFE_NO_PAD
        .decode(part)
        .map_err(|_| OAuthError::InvalidGrant)
}

/// The header members read here. Others (`typ` among them) are ignored; a
/// member read here that appears twice is refused.
#[derive(Deserialize)]
struct Header {
    alg: String,
    #[serde(default)]
    kid: Option<String>,
    #[serde(default, deserialize_with = "present")]
    crit: bool,
}

/// True whenever the member is there, whatever its value (`null` too).
fn present<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    IgnoredAny::deserialize(d)?;
    Ok(true)
}

/// The `kid` of an acceptable header (see [`Assertion::parse`]). A JSON
/// array, which serde would also map to the struct, is refused.
fn header_kid(header: &[u8]) -> Result<Option<Uuid>, OAuthError> {
    if header.first() != Some(&b'{') {
        return Err(OAuthError::InvalidGrant);
    }
    let h: Header = serde_json::from_slice(header).map_err(|_| OAuthError::InvalidGrant)?;
    if ![ALG_RS256, ALG_RS256_URI].contains(&h.alg.as_str()) || h.crit {
        return Err(OAuthError::InvalidGrant);
    }
    h.kid
        .map(|kid| Uuid::parse_str(&kid).map_err(|_| OAuthError::InvalidGrant))
        .transpose()
}

/// The one claim read before the signature.
#[derive(Deserialize)]
struct IssuerOnly {
    iss: String,
}

/// The claims read after the signature, with exact JSON types: strings
/// for `sub`, `aud` (an array is refused) and `scope`, integers for `iat`,
/// `exp` and `nbf` (a fraction or an exponent is refused). Missing `sub`,
/// `aud`, `iat`, `exp` or `scope` is `invalid_grant`; an `nbf` that is
/// present must be an integer (`null` included is refused).
#[derive(Deserialize)]
struct Claims {
    sub: String,
    aud: String,
    iat: i64,
    exp: i64,
    #[serde(default, deserialize_with = "present_i64")]
    nbf: Option<i64>,
    scope: String,
}

/// A member that, when present, must be an integer; only its absence is
/// `None` (through `#[serde(default)]`).
fn present_i64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    i64::deserialize(d).map(Some)
}

/// `aud` is exactly one configured OAuth host (spec §7.2, D-0001): no
/// scheme, port or path. Only letter case is ignored (host names are
/// case-insensitive, RFC 4343); the configured hosts are stored lower-case.
fn check_audience(aud: &str, oauth_hosts: &[String]) -> Result<(), OAuthError> {
    if oauth_hosts.iter().any(|h| h.eq_ignore_ascii_case(aud)) {
        Ok(())
    } else {
        Err(OAuthError::InvalidGrant)
    }
}

/// `iat < exp ≤ iat + 7200` (D-0008); with [`LEEWAY`], refused when
/// `exp < now − 60`, `iat > now + 60` or `nbf > now + 60` (spec §7.2).
fn check_times(c: &Claims, now: OffsetDateTime) -> Result<(), OAuthError> {
    if c.iat >= c.exp
        || i128::from(c.exp) - i128::from(c.iat) > i128::from(MAX_ASSERTION_LIFETIME_SECS)
    {
        return Err(OAuthError::InvalidGrant);
    }
    let earliest = now.checked_sub(LEEWAY).ok_or(OAuthError::ServerError)?;
    let latest = now.checked_add(LEEWAY).ok_or(OAuthError::ServerError)?;
    if time_of(c.exp)? < earliest || time_of(c.iat)? > latest {
        return Err(OAuthError::InvalidGrant);
    }
    if let Some(nbf) = c.nbf
        && time_of(nbf)? > latest
    {
        return Err(OAuthError::InvalidGrant);
    }
    Ok(())
}

/// A NumericDate (whole Unix seconds); one out of range is `invalid_grant`.
fn time_of(secs: i64) -> Result<OffsetDateTime, OAuthError> {
    OffsetDateTime::from_unix_timestamp(secs).map_err(|_| OAuthError::InvalidGrant)
}

/// A consent row that covers every recognised requested scope and
/// `impersonation`, also when the request does not name it (D-0008).
fn consent_covers(consent: Option<&Consent>, recognised: &BTreeSet<Scope>) -> bool {
    consent.is_some_and(|c| {
        c.scopes.contains(CONSENT_ALWAYS.as_str())
            && recognised.iter().all(|s| c.scopes.contains(s.as_str()))
    })
}

/// The integration key `id` and its RSA keys, in one transaction that ends
/// before this returns.
async fn read_key(
    store: &dyn Store,
    id: IntegrationKeyId,
) -> Result<(Option<IntegrationKey>, Vec<RsaPublicKey>), StoreError> {
    let mut tx = store.begin().await?;
    let key = tx.get_integration_key(id).await?;
    let key = key.filter(|k| !k.disabled);
    let rsa_keys = if key.is_some() {
        tx.rsa_keys(id).await?
    } else {
        Vec::new()
    };
    tx.rollback().await?;
    Ok((key, rsa_keys))
}

/// The user `id`, the user's memberships and the user's consent for `key`,
/// in one transaction that ends before this returns.
async fn read_user(
    store: &dyn Store,
    id: UserId,
    key: &IntegrationKey,
) -> Result<(Option<User>, Vec<Membership>, Option<Consent>), StoreError> {
    let mut tx = store.begin().await?;
    let user = tx.get_user(id).await?;
    let (memberships, consent) = if user.is_some() {
        (
            crate::reach::within(key, tx.memberships_for_user(id).await?),
            tx.get_consent(id, key.id).await?,
        )
    } else {
        (Vec::new(), None)
    };
    tx.rollback().await?;
    // The same answer as for an unknown user: the key's owner could otherwise
    // ask who else has one on this server.
    let user = user.filter(|_| !key.members_only || !memberships.is_empty());
    Ok((user, memberships, consent))
}

/// Logs why the grant could not be completed, then answers `server_error`.
/// The error texts of the store, the signing keys and the token name key
/// IDs and database errors, never an assertion, a claim or a token.
fn server_error(what: &str, error: &(dyn std::error::Error + 'static)) -> OAuthError {
    if crate::limits::is_busy(error) {
        tracing::warn!(source = what, "the store stayed locked");
        return OAuthError::Busy;
    }
    tracing::error!(source = what, error = %error, "JWT bearer grant failed");
    OAuthError::ServerError
}

#[cfg(test)]
mod tests {
    use time::OffsetDateTime;

    use super::{Claims, check_audience, check_times, header_kid};
    use crate::error::OAuthError;

    const T0: i64 = 1_800_000_000;

    fn claims(iat: i64, exp: i64, nbf: Option<i64>) -> Claims {
        Claims {
            sub: String::new(),
            aud: String::new(),
            iat,
            exp,
            nbf,
            scope: String::new(),
        }
    }

    fn times(iat: i64, exp: i64, nbf: Option<i64>) -> Result<(), OAuthError> {
        let now = OffsetDateTime::from_unix_timestamp(T0).unwrap();
        check_times(&claims(iat, exp, nbf), now)
    }

    #[test]
    fn times_edges() {
        assert!(times(T0, T0 + 3600, None).is_ok());
        assert!(times(T0 - 3600, T0 - 60, None).is_ok());
        assert!(times(T0 - 3600, T0 - 61, None).is_err());
        assert!(times(T0 + 60, T0 + 3600, None).is_ok());
        assert!(times(T0 + 61, T0 + 3600, None).is_err());
        assert!(times(T0, T0 + 7200, None).is_ok());
        assert!(times(T0, T0 + 7201, None).is_err());
        assert!(times(T0, T0, None).is_err());
        assert!(times(T0, T0 - 1, None).is_err());
        assert!(times(T0, T0 + 3600, Some(T0 + 60)).is_ok());
        assert!(times(T0, T0 + 3600, Some(T0 + 61)).is_err());
        // Far outside the range of a date, without overflow.
        assert!(times(i64::MIN, i64::MAX, None).is_err());
        assert!(times(i64::MAX - 10, i64::MAX, None).is_err());
    }

    #[test]
    fn audience_is_an_oauth_host() {
        let hosts = vec!["auth.example".to_owned()];
        assert!(check_audience("auth.example", &hosts).is_ok());
        assert!(check_audience("Auth.Example", &hosts).is_ok());
        for bad in [
            "api.example",
            "https://auth.example",
            "auth.example/",
            "",
            "auth.example.x",
            "auth.example:443",
            "auth.example:8443",
            "auth.example.",
        ] {
            assert!(check_audience(bad, &hosts).is_err(), "{bad}");
        }
    }

    #[test]
    fn header_checks() {
        let kid = uuid::Uuid::new_v4();
        assert_eq!(header_kid(br#"{"alg":"RS256","typ":"JWT"}"#), Ok(None));
        let alias = br#"{"alg":"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256"}"#;
        assert_eq!(header_kid(alias), Ok(None));
        assert_eq!(
            header_kid(format!(r#"{{"alg":"RS256","kid":"{kid}"}}"#).as_bytes()),
            Ok(Some(kid))
        );
        let cases: &[&[u8]] = &[
            br#"{"alg":"none"}"#,
            br#"{"alg":"HS256"}"#,
            br#"{"alg":"rs256"}"#,
            br#"{"alg":"http://www.w3.org/2001/04/xmldsig-more#rsa-sha512"}"#,
            br#"{"typ":"JWT"}"#,
            br#"{"alg":"RS256","alg":"RS256"}"#,
            br#"{"alg":"RS256","crit":["exp"]}"#,
            br#"{"alg":"RS256","kid":"not-a-guid"}"#,
            br#"{"alg":"RS256","kid":7}"#,
            br#"["RS256"]"#,
            b"not json",
        ];
        for bad in cases {
            assert_eq!(
                header_kid(bad),
                Err(OAuthError::InvalidGrant),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
    }
}
