//! Token signing keys and access tokens (Plan 1.2 Task 5). Every store is
//! a throwaway SQLite file and every key is made by the test: nothing here
//! is a committed key, token or secret.

use std::sync::Arc;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use signxline_core::{AccountId, IntegrationKeyId, KeyRing, MasterKey, SecretPurpose, UserId};
use signxline_oauth::signing::{KEY_SET_MAX_AGE, RETIRED_GRACE};
use signxline_oauth::token::{self, MAX_TOKEN_LEN};
use signxline_oauth::{AccessClaims, Clock, FixedClock, KeyError, TokenError, TokenKeys};
use signxline_store::sqlite::SqliteStore;
use signxline_store::{KeyPurpose, SigningKey, Store};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

/// The issuer: `https://` and an OAuth host (spec §7.6), under the
/// reserved `.test` domain.
const ISS: &str = "https://account.signxline.test";

/// A whole second (in January 2027), so that NumericDates round-trip
/// exactly and SQLite's millisecond columns hold it unchanged.
fn t0() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
}

struct Env {
    _dir: tempfile::TempDir,
    store: Arc<dyn Store>,
    ring: KeyRing,
    clock: Arc<FixedClock>,
    keys: TokenKeys,
}

/// A migrated SQLite store in a temporary directory, made as the store
/// crate's own tests make one, with no signing key yet; a fresh master key;
/// a clock at `t0()`.
async fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let url = format!(
        "sqlite://{}?mode=rwc",
        dir.path().join("db.sqlite").display()
    );
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open(&url).await.unwrap());
    store.migrate().await.unwrap();
    let ring = KeyRing::new(MasterKey::generate());
    let clock = Arc::new(FixedClock::new(t0()));
    let keys = TokenKeys::new(store.clone(), ring.clone(), clock.clone());
    Env {
        _dir: dir,
        store,
        ring,
        clock,
        keys,
    }
}

/// `env()` with its first live key, made as `serve` makes it.
async fn env_with_key() -> Env {
    let e = env().await;
    assert!(
        TokenKeys::ensure_first(&*e.store, &e.ring, &*e.clock)
            .await
            .unwrap()
    );
    e
}

/// Claims issued at `iat` for a new user and integration key, valid for an
/// hour (the JWT grant's token lifetime, spec §7.2).
fn claims(iat: OffsetDateTime) -> AccessClaims {
    AccessClaims {
        iss: ISS.to_owned(),
        sub: UserId::new(),
        scope: "signature impersonation".to_owned(),
        iat,
        exp: iat + Duration::hours(1),
        client_id: IntegrationKeyId::new(),
        jti: signxline_oauth::random::token().expose().to_owned(),
        accounts: vec![AccountId::new(), AccountId::new()],
    }
}

/// A token for `c`, issued as the server issues one.
async fn issue(e: &Env, c: &AccessClaims) -> String {
    let signer = e.keys.signer().await.unwrap();
    token::issue(&signer, c).unwrap().expose().to_owned()
}

async fn verify_at(e: &Env, t: &str, now: OffsetDateTime) -> Result<AccessClaims, TokenError> {
    token::verify(&e.keys, ISS, t, now).await
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn es256_header(kid: Uuid) -> String {
    format!(r#"{{"alg":"ES256","typ":"JWT","kid":"{kid}"}}"#)
}

/// The live key's `kid` and pair, unsealed here as `TokenKeys` unseals it,
/// to sign tokens the issuer would never make.
async fn live_pair(e: &Env) -> (Uuid, EcdsaKeyPair, Vec<u8>) {
    let mut tx = e.store.begin().await.unwrap();
    let key = tx
        .live_signing_key(KeyPurpose::Token)
        .await
        .unwrap()
        .expect("a live key");
    tx.rollback().await.unwrap();
    let pkcs8 = e
        .ring
        .open_secret(
            SecretPurpose::SigningKey,
            &key.kid.to_string(),
            &key.private_key,
        )
        .unwrap();
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8).unwrap();
    (key.kid, pair, pkcs8)
}

/// A compact JWS of `header` and `claims`, signed with ES256 by `pair` over
/// the ASCII `header.payload`, whatever the header says.
fn sign_raw(pair: &EcdsaKeyPair, header: &str, claims: &AccessClaims) -> String {
    let signed = format!(
        "{}.{}",
        b64(header.as_bytes()),
        b64(&serde_json::to_vec(claims).unwrap())
    );
    let signature = pair.sign(&SystemRandom::new(), signed.as_bytes()).unwrap();
    format!("{signed}.{}", b64(signature.as_ref()))
}

/// A `token` key row made by the test: a fresh P-256 pair whose PKCS#8 is
/// sealed for a new `kid` as `TokenKeys` seals it, with the given `alg`.
fn key_row(ring: &KeyRing, alg: &str) -> (SigningKey, EcdsaKeyPair) {
    let kid = Uuid::new_v4();
    let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
    let pkcs8 = pair.to_pkcs8v1().unwrap();
    let owner = kid.to_string();
    let row = SigningKey {
        kid,
        purpose: KeyPurpose::Token,
        alg: alg.to_owned(),
        private_key: ring.seal_secret(SecretPurpose::SigningKey, &owner, pkcs8.as_ref()),
        public_key: pair.public_key().as_ref().to_vec(),
        created_at: t0(),
        retired_at: None,
    };
    (row, pair)
}

#[tokio::test]
async fn token_roundtrip() {
    let e = env_with_key().await;
    let c = claims(t0());
    let t = issue(&e, &c).await;
    assert_eq!(verify_at(&e, &t, t0()).await.unwrap(), c);

    let kid = e.keys.signer().await.unwrap().kid();
    let parts: Vec<&str> = t.split('.').collect();
    assert_eq!(parts.len(), 3, "{t}");
    let header = String::from_utf8(URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
    assert_eq!(header, es256_header(kid));
    // NumericDates: integer Unix seconds.
    let payload: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
    assert_eq!(payload["iat"], serde_json::json!(1_800_000_000));
    assert_eq!(payload["exp"], serde_json::json!(1_800_000_000 + 3600));
    assert_eq!(payload["sub"], serde_json::json!(c.sub.to_string()));
    assert_eq!(
        payload["scope"],
        serde_json::json!("signature impersonation")
    );
    // ES256's fixed form: r and s, 32 bytes each.
    assert_eq!(URL_SAFE_NO_PAD.decode(parts[2]).unwrap().len(), 64);
}

#[tokio::test]
async fn token_tampered_payload_refused() {
    let e = env_with_key().await;
    let c = claims(t0());
    let t = issue(&e, &c).await;
    let parts: Vec<&str> = t.split('.').collect();

    let mut other = c.clone();
    other.sub = UserId::new();
    let payload = b64(&serde_json::to_vec(&other).unwrap());
    let forged = format!("{}.{payload}.{}", parts[0], parts[2]);
    assert!(
        matches!(
            verify_at(&e, &forged, t0()).await,
            Err(TokenError::BadSignature)
        ),
        "another payload under the same signature"
    );

    let mut signature = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
    signature[10] ^= 1;
    let forged = format!("{}.{}.{}", parts[0], parts[1], b64(&signature));
    assert!(
        matches!(
            verify_at(&e, &forged, t0()).await,
            Err(TokenError::BadSignature)
        ),
        "one signature bit changed"
    );
}

#[tokio::test]
async fn token_other_iss_refused() {
    let e = env_with_key().await;
    let t = issue(&e, &claims(t0())).await;
    let other_iss = "https://other.signxline.test";
    assert!(matches!(
        token::verify(&e.keys, other_iss, &t, t0()).await,
        Err(TokenError::WrongIssuer)
    ));

    let mut c = claims(t0());
    c.iss = other_iss.to_owned();
    let t = issue(&e, &c).await;
    assert!(matches!(
        verify_at(&e, &t, t0()).await,
        Err(TokenError::WrongIssuer)
    ));
}

#[tokio::test]
async fn token_expired_refused() {
    let e = env_with_key().await;
    let c = claims(t0());
    let t = issue(&e, &c).await;
    let one_second = Duration::seconds(1);
    assert_eq!(verify_at(&e, &t, c.exp - one_second).await.unwrap(), c);
    // No leeway: at `exp` itself the token has expired.
    assert!(matches!(
        verify_at(&e, &t, c.exp).await,
        Err(TokenError::Expired)
    ));
    assert!(matches!(
        verify_at(&e, &t, c.exp + one_second).await,
        Err(TokenError::Expired)
    ));
}

#[tokio::test]
async fn alg_from_header_ignored() {
    let e = env_with_key().await;
    let (kid, pair, _) = live_pair(&e).await;
    let c = claims(t0());

    // The hand-made signing with the issuer's header verifies, so each
    // refusal below comes from the header alone.
    let good = sign_raw(&pair, &es256_header(kid), &c);
    assert_eq!(verify_at(&e, &good, t0()).await.unwrap(), c);

    for alg in ["none", "HS256", "RS256", "ES384", "es256"] {
        let header = format!(r#"{{"alg":"{alg}","typ":"JWT","kid":"{kid}"}}"#);
        let t = sign_raw(&pair, &header, &c);
        assert!(
            matches!(verify_at(&e, &t, t0()).await, Err(TokenError::BadHeader)),
            "{alg}"
        );
    }
    // `none` the way it is usually sent: an empty signature.
    let header = format!(r#"{{"alg":"none","typ":"JWT","kid":"{kid}"}}"#);
    let unsigned = format!(
        "{}.{}.",
        b64(header.as_bytes()),
        b64(&serde_json::to_vec(&c).unwrap())
    );
    assert!(matches!(
        verify_at(&e, &unsigned, t0()).await,
        Err(TokenError::BadHeader)
    ));
}

/// The stored key's algorithm decides: a key stored as anything but ES256
/// verifies nothing, even a valid ES256 signature under an ES256 header.
#[tokio::test]
async fn stored_alg_decides() {
    let e = env().await;
    let (row, pair) = key_row(&e.ring, "ES384");
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.insert_first_signing_key(&row).await.unwrap());
    tx.commit().await.unwrap();

    let t = sign_raw(&pair, &es256_header(row.kid), &claims(t0()));
    let key = e.keys.verifier(row.kid).await.unwrap().expect("the key");
    assert_eq!(key.alg(), "ES384");
    assert!(matches!(
        verify_at(&e, &t, t0()).await,
        Err(TokenError::BadSignature)
    ));
}

/// A key another process made is not read until the cached key set is
/// `KEY_SET_MAX_AGE` old: an unknown `kid` before then reads nothing.
#[tokio::test]
async fn unknown_kid_reloads_only_when_set_is_old() {
    let e = env_with_key().await;
    // Loads the key set at t0().
    let t = issue(&e, &claims(t0())).await;
    verify_at(&e, &t, t0()).await.unwrap();

    // Another process rotates: this `TokenKeys` neither signs nor reads.
    TokenKeys::rotate(&*e.store, &e.ring, &*e.clock)
        .await
        .unwrap();
    let (kid, pair, _) = live_pair(&e).await;
    let c = claims(t0());
    let t = sign_raw(&pair, &es256_header(kid), &c);

    let one_second = Duration::seconds(1);
    let just_before = t0() + KEY_SET_MAX_AGE - one_second;
    assert!(matches!(
        verify_at(&e, &t, just_before).await,
        Err(TokenError::UnknownKey)
    ));
    assert_eq!(verify_at(&e, &t, t0() + KEY_SET_MAX_AGE).await.unwrap(), c);
}

#[tokio::test]
async fn unknown_kid_refused() {
    let e = env_with_key().await;
    let (_, pair, _) = live_pair(&e).await;
    let t = sign_raw(&pair, &es256_header(Uuid::new_v4()), &claims(t0()));
    assert!(matches!(
        verify_at(&e, &t, t0()).await,
        Err(TokenError::UnknownKey)
    ));
    // Still unknown after the key set is read again.
    e.clock.advance(KEY_SET_MAX_AGE);
    assert!(matches!(
        verify_at(&e, &t, e.clock.now()).await,
        Err(TokenError::UnknownKey)
    ));
}

#[tokio::test]
async fn retired_key_grace_ends() {
    let e = env_with_key().await;
    let mut c = claims(t0());
    // Valid long past the grace, so that only the key's grace can end it.
    c.exp = t0() + Duration::hours(24);
    let old = issue(&e, &c).await;
    let old_kid = e.keys.signer().await.unwrap().kid();

    e.clock.advance(Duration::minutes(1));
    let retired_at = e.clock.now();
    let new_kid = TokenKeys::rotate(&*e.store, &e.ring, &*e.clock)
        .await
        .unwrap();
    assert_ne!(new_kid, old_kid);
    // The signer moves to the new key at once.
    assert_eq!(e.keys.signer().await.unwrap().kid(), new_kid);
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx.signing_keys(KeyPurpose::Token).await.unwrap();
    tx.rollback().await.unwrap();
    let stored = rows.iter().find(|k| k.kid == old_kid).expect("the old key");
    assert_eq!(stored.retired_at, Some(retired_at));

    let one_second = Duration::seconds(1);
    e.clock.set(retired_at + RETIRED_GRACE - one_second);
    assert_eq!(verify_at(&e, &old, e.clock.now()).await.unwrap(), c);
    e.clock.set(retired_at + RETIRED_GRACE);
    assert!(matches!(
        verify_at(&e, &old, e.clock.now()).await,
        Err(TokenError::UnknownKey)
    ));

    // The new key's tokens still verify.
    let fresh = claims(e.clock.now());
    let t = issue(&e, &fresh).await;
    assert_eq!(verify_at(&e, &t, e.clock.now()).await.unwrap(), fresh);
}

/// Renderings of `bytes` that would show them in a text: every 8-byte
/// window in hex (both cases) and as `Debug` decimals, and every 6-byte
/// window at a multiple of 3 in base64 (standard and URL-safe).
fn renderings(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    for w in bytes.windows(8) {
        let hex: String = w.iter().map(|b| format!("{b:02x}")).collect();
        out.push(hex.to_uppercase());
        out.push(hex);
        let decimals = format!("{w:?}");
        out.push(decimals.trim_matches(['[', ']']).to_owned());
    }
    for start in (0..bytes.len().saturating_sub(6)).step_by(3) {
        let w = &bytes[start..start + 6];
        out.push(STANDARD.encode(w));
        out.push(URL_SAFE_NO_PAD.encode(w));
    }
    out
}

#[tokio::test]
async fn token_debug_redacts() {
    let e = env_with_key().await;
    let signer = e.keys.signer().await.unwrap();
    let t = token::issue(&signer, &claims(t0())).unwrap();
    let key = e
        .keys
        .verifier(signer.kid())
        .await
        .unwrap()
        .expect("the live key");
    let (_, pair, pkcs8) = live_pair(&e).await;
    let public_key = pair.public_key().as_ref().to_vec();

    let mut hidden = renderings(&pkcs8);
    hidden.extend(renderings(&public_key));
    hidden.push(t.expose().to_owned());
    for text in [
        format!("{t:?}"),
        format!("{signer:?}"),
        format!("{:?}", e.keys),
        format!("{key:?}"),
    ] {
        for h in &hidden {
            assert!(!text.contains(h.as_str()), "{h} in {text}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_creates_one_first_key() {
    let e = env().await;
    let (a, b) = tokio::join!(
        TokenKeys::ensure_first(&*e.store, &e.ring, &*e.clock),
        TokenKeys::ensure_first(&*e.store, &e.ring, &*e.clock),
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert!(a != b, "exactly one call creates the key: {a} {b}");
    // Once a live key exists, another start adds none.
    assert!(
        !TokenKeys::ensure_first(&*e.store, &e.ring, &*e.clock)
            .await
            .unwrap()
    );
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx.signing_keys(KeyPurpose::Token).await.unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].retired_at, None);
    assert_eq!(rows[0].alg, "ES256");
    assert_eq!(e.keys.signer().await.unwrap().kid(), rows[0].kid);
}

#[tokio::test]
async fn signer_refuses_key_with_other_public_key() {
    let e = env().await;
    assert!(matches!(e.keys.signer().await, Err(KeyError::NoLiveKey)));

    // A row whose sealed private key is genuine but whose stored public key
    // is another pair's.
    let (mut row, _) = key_row(&e.ring, "ES256");
    let other = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
    row.public_key = other.public_key().as_ref().to_vec();
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.insert_first_signing_key(&row).await.unwrap());
    tx.commit().await.unwrap();
    assert!(matches!(
        e.keys.signer().await,
        Err(KeyError::PublicKeyMismatch { kid }) if kid == row.kid
    ));

    // A live row stored with another algorithm is refused too.
    let (row, _) = key_row(&e.ring, "ES384");
    let mut tx = e.store.begin().await.unwrap();
    tx.rotate_signing_key(&row, t0()).await.unwrap();
    tx.commit().await.unwrap();
    assert!(matches!(
        e.keys.signer().await,
        Err(KeyError::UnsupportedAlg { kid, .. }) if kid == row.kid
    ));
}

#[tokio::test]
async fn header_extensions_and_odd_forms_refused() {
    let e = env_with_key().await;
    let (kid, pair, _) = live_pair(&e).await;
    let c = claims(t0());
    let headers = [
        // RFC 7515 §4.1.11: no extension is understood here.
        format!(r#"{{"alg":"ES256","typ":"JWT","kid":"{kid}","crit":["exp"]}}"#),
        format!(r#"{{"alg":"ES256","typ":"JWT","kid":"{kid}","crit":null}}"#),
        // A member read here, twice.
        format!(r#"{{"alg":"none","alg":"ES256","kid":"{kid}"}}"#),
        // Not an object.
        format!(r#"["ES256","{kid}"]"#),
        // The kid in another GUID form.
        format!(
            r#"{{"alg":"ES256","typ":"JWT","kid":"{}"}}"#,
            kid.hyphenated().to_string().to_uppercase()
        ),
        format!(r#"{{"alg":"ES256","typ":"JWT","kid":"{}"}}"#, kid.simple()),
        // No kid.
        r#"{"alg":"ES256","typ":"JWT"}"#.to_owned(),
    ];
    for header in headers {
        let t = sign_raw(&pair, &header, &c);
        assert!(
            matches!(verify_at(&e, &t, t0()).await, Err(TokenError::BadHeader)),
            "{header}"
        );
    }
}

#[tokio::test]
async fn malformed_tokens_refused() {
    let e = env_with_key().await;
    let t = issue(&e, &claims(t0())).await;
    let parts: Vec<&str> = t.split('.').collect();

    // The URL-safe alphabet, to make a signature whose last character has a
    // trailing bit set: 64 bytes leave 4 unused bits in it, which a
    // canonical encoding keeps at zero.
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let last = parts[2].as_bytes()[parts[2].len() - 1];
    let index = ALPHABET.iter().position(|&a| a == last).unwrap();
    let mut odd_tail = parts[2][..parts[2].len() - 1].to_owned();
    odd_tail.push(char::from(ALPHABET[index | 1]));
    // The same signature in standard base64, with its padding.
    let padded = STANDARD.encode(URL_SAFE_NO_PAD.decode(parts[2]).unwrap());

    let cases = [
        format!("{}.{}", parts[0], parts[1]),
        format!("{t}.{}", parts[2]),
        format!("{t}="),
        format!("{}.{}.{padded}", parts[0], parts[1]),
        format!("{}.{}.{odd_tail}", parts[0], parts[1]),
        format!("{}.{}.{}", parts[0], parts[1], "A".repeat(MAX_TOKEN_LEN)),
        String::new(),
    ];
    for case in cases {
        assert!(
            matches!(verify_at(&e, &case, t0()).await, Err(TokenError::Malformed)),
            "{case}"
        );
    }
}
