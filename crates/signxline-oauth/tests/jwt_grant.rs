//! The JWT bearer grant (Plan 1.2 Task 8; spec §7.2; D-0007, D-0008,
//! D-0124). The store is a throwaway SQLite file; every RSA key, assertion,
//! user and token is made by the test, and nothing secret is committed.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::hmac;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256, RSA_PKCS1_SHA512};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use signxline_core::{AccountId, IntegrationKeyId, KeyRing, MasterKey, UserId};
use signxline_oauth::jwt_grant::MAX_ASSERTION_LEN;
use signxline_oauth::token;
use signxline_oauth::{
    AccessClaims, Clock, FixedClock, HostsConfig, Limiter, LimitsConfig, OAuthError, OAuthState,
    ScopeLog, TokenError, TokenKeys, router,
};
use signxline_store::sqlite::SqliteStore;
use signxline_store::{
    Account, Builtin, IntegrationKey, Membership, RsaPublicKey, Store, User, UserStatus,
};
use time::{Duration, OffsetDateTime};
use tower::ServiceExt;
use uuid::Uuid;

const OAUTH_HOST: &str = "auth.example";
const REST_HOST: &str = "api.example";
/// `https://` and the OAuth host, as the server issues tokens (spec §7.6).
const ISS: &str = "https://auth.example";
const GRANT: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
const FORM: &str = "application/x-www-form-urlencoded";
/// The C# SDK's header `alg`, another name for RS256 (D-0007).
const CSHARP_ALG: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";
const ALL_SCOPES: [&str; 3] = ["signature", "impersonation", "extended"];
/// The clock of every test.
const T0: i64 = 1_800_000_000;

fn t0() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(T0).unwrap()
}

struct Env {
    _dir: tempfile::TempDir,
    store: Arc<dyn Store>,
    ring: KeyRing,
    state: Arc<OAuthState>,
    app: Router,
}

/// A migrated SQLite store in a temporary directory with a first live
/// token key, a fresh master key, a clock fixed at `t0()`, one OAuth and
/// one REST host.
async fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let url = format!(
        "sqlite://{}?mode=rwc",
        dir.path().join("db.sqlite").display()
    );
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open(&url).await.unwrap());
    store.migrate().await.unwrap();
    let ring = KeyRing::new(MasterKey::generate());
    let clock: Arc<dyn Clock> = Arc::new(FixedClock::new(t0()));
    assert!(
        TokenKeys::ensure_first(&*store, &ring, &*clock)
            .await
            .unwrap()
    );
    let state = Arc::new(OAuthState {
        signup: Default::default(),
        oidc: None,
        account_oidc: None,
        token_keys: TokenKeys::new(store.clone(), ring.clone(), clock.clone()),
        store: store.clone(),
        keyring: ring.clone(),
        clock,
        hosts: HostsConfig {
            oauth: vec![OAUTH_HOST.to_owned()],
            rest: vec![REST_HOST.to_owned()],
        },
        limits: LimitsConfig::default(),
        dev_http: true,
        scope_log: ScopeLog::default(),
        limiter: Limiter::default(),
    });
    // Every request comes from one client address.
    let peer = SocketAddr::from(([192, 0, 2, 1], 40000));
    Env {
        _dir: dir,
        store,
        ring,
        app: router(state.clone()).layer(MockConnectInfo(peer)),
        state,
    }
}

/// An integration key of its own account, with its RSA key pairs.
struct Client {
    id: IntegrationKeyId,
    account: AccountId,
    keys: Vec<(Uuid, KeyPair)>,
}

impl Client {
    fn kid(&self, i: usize) -> Uuid {
        self.keys[i].0
    }

    fn pair(&self, i: usize) -> &KeyPair {
        &self.keys[i].1
    }
}

/// A new 2048-bit RSA key pair, made by the test.
fn rsa_pair() -> KeyPair {
    KeyPair::generate(KeySize::Rsa2048).unwrap()
}

/// The SubjectPublicKeyInfo DER of `pair`, as `parse_public_pem` stores it.
fn spki(pair: &KeyPair) -> Vec<u8> {
    pair.public_key().as_der().unwrap().as_ref().to_vec()
}

/// An account, an integration key of it allowed `allowed`, and `n_keys`
/// RSA keys of that integration key.
async fn add_client(e: &Env, allowed: &[&str], n_keys: usize) -> Client {
    let account = AccountId::new();
    let id = IntegrationKeyId::new();
    let keys: Vec<(Uuid, KeyPair)> = (0..n_keys).map(|_| (Uuid::new_v4(), rsa_pair())).collect();
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_account(&Account {
        id: account,
        name: "Primary".to_owned(),
        wrapped_key: e.ring.new_account_key().1,
        settings: json!({}),
        created_at: t0(),
    })
    .await
    .unwrap();
    tx.insert_integration_key(&IntegrationKey {
        id,
        account_id: account,
        name: "Test app".to_owned(),
        redirect_uris: Vec::new(),
        allowed_scopes: allowed.iter().map(|s| (*s).to_owned()).collect(),
        created_at: t0(),
        disabled: false,
        members_only: false,
    })
    .await
    .unwrap();
    for (kid, pair) in &keys {
        tx.add_rsa_key(&RsaPublicKey {
            kid: *kid,
            integration_key_id: id,
            spki_der: spki(pair),
            created_at: t0(),
        })
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    Client { id, account, keys }
}

/// A user with `status`, a default member of `account`.
async fn add_user(e: &Env, account: AccountId, status: UserStatus) -> User {
    let user = User {
        id: UserId::new(),
        email: format!("{}@example.test", Uuid::new_v4().simple()),
        name: "Ada Lovelace".to_owned(),
        password_hash: None,
        status,
        created_at: t0(),
    };
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    tx.upsert_membership(&Membership {
        user_id: user.id,
        account_id: account,
        is_default: true,
        profile: Builtin::Sender.into(),
        status: signxline_store::MemberStatus::Active,
        added_at: None,
        closed_at: None,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    user
}

/// The user's consent for `key` widened by `scopes`.
async fn consent(e: &Env, user: UserId, key: IntegrationKeyId, scopes: &[&str]) {
    let scopes: BTreeSet<String> = scopes.iter().map(|s| (*s).to_owned()).collect();
    let mut tx = e.store.begin().await.unwrap();
    tx.widen_consent(user, key, &scopes, t0()).await.unwrap();
    tx.commit().await.unwrap();
}

/// An integration key allowed every scope with one RSA key, and an active
/// user who consented to `signature` and `impersonation` for it.
struct Ready {
    e: Env,
    client: Client,
    user: User,
}

async fn ready() -> Ready {
    let e = env().await;
    let client = add_client(&e, &ALL_SCOPES, 1).await;
    let user = add_user(&e, client.account, UserStatus::Active).await;
    consent(&e, user.id, client.id, &["signature", "impersonation"]).await;
    Ready { e, client, user }
}

impl Ready {
    fn claims(&self) -> Value {
        claims(self.client.id, self.user.id)
    }

    /// `claims` signed by the client's first key, without `kid`.
    fn sign(&self, claims: &Value) -> String {
        sign(&rs256(None), claims, self.client.pair(0))
    }
}

/// Valid claims: issued now, valid for an hour, for `signature` and
/// `impersonation`.
fn claims(iss: IntegrationKeyId, sub: UserId) -> Value {
    json!({
        "iss": iss.to_string(),
        "sub": sub.to_string(),
        "aud": OAUTH_HOST,
        "iat": T0,
        "exp": T0 + 3600,
        "scope": "signature impersonation",
    })
}

/// `v` with the member `name` set to `value`.
fn with(mut v: Value, name: &str, value: Value) -> Value {
    v[name] = value;
    v
}

/// `v` without the member `name`.
fn without(mut v: Value, name: &str) -> Value {
    v.as_object_mut().unwrap().remove(name);
    v
}

/// The header `{"alg":"RS256","typ":"JWT"}`, with `kid` when given.
fn rs256(kid: Option<Uuid>) -> Value {
    let h = json!({"alg": "RS256", "typ": "JWT"});
    match kid {
        Some(kid) => with(h, "kid", json!(kid.to_string())),
        None => h,
    }
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// An RSASSA-PKCS1-v1_5 SHA-256 signature by `pair` over `msg`.
fn rsa_sign(pair: &KeyPair, msg: &[u8]) -> Vec<u8> {
    let mut sig = vec![0u8; pair.public_modulus_len()];
    pair.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), msg, &mut sig)
        .unwrap();
    sig
}

/// `header.payload.signature` over the given bytes, signed by `pair`.
fn sign_raw(header: &[u8], payload: &[u8], pair: &KeyPair) -> String {
    let mut s = b64(header);
    s.push('.');
    s.push_str(&b64(payload));
    let sig = rsa_sign(pair, s.as_bytes());
    s.push('.');
    s.push_str(&b64(&sig));
    s
}

fn sign(header: &Value, claims: &Value, pair: &KeyPair) -> String {
    sign_raw(
        &serde_json::to_vec(header).unwrap(),
        &serde_json::to_vec(claims).unwrap(),
        pair,
    )
}

/// The three parts of an assertion.
fn parts(s: &str) -> (&str, &str, &str) {
    let mut it = s.split('.');
    let out = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
    assert!(it.next().is_none());
    out
}

/// One character in the middle of the signature changed: it still
/// decodes, so the signature check itself refuses it.
fn tamper_signature(assertion: &str) -> String {
    let at = assertion.rfind('.').unwrap() + 10;
    let mut t = assertion.to_owned();
    let swap = if &assertion[at..=at] == "A" { "B" } else { "A" };
    t.replace_range(at..=at, swap);
    t
}

/// Form encoding: every byte but the unreserved ones as `%XX`.
fn form_encode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

async fn post_body(e: &Env, body: String) -> (StatusCode, HeaderMap, Vec<u8>) {
    let req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/token")
        .header(header::HOST, OAUTH_HOST)
        .header(header::CONTENT_TYPE, FORM)
        .body(Body::from(body))
        .unwrap();
    let res = e.app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = to_bytes(res.into_body(), 1 << 20).await.unwrap().to_vec();
    (status, headers, body)
}

/// The JWT bearer grant with `assertion`.
async fn post(e: &Env, assertion: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    let body = format!(
        "grant_type={}&assertion={}",
        form_encode(GRANT),
        form_encode(assertion)
    );
    post_body(e, body).await
}

/// The answer is `error` with its fixed description and nothing else.
fn assert_error(status: StatusCode, body: &[u8], error: OAuthError, what: &str) {
    assert_eq!(status, error.status(), "{what}");
    let v: Value = serde_json::from_slice(body)
        .unwrap_or_else(|_| panic!("{what}: {}", String::from_utf8_lossy(body)));
    assert_eq!(
        v,
        json!({"error": error.code(), "error_description": error.description()}),
        "{what}"
    );
}

/// The grant with `assertion` is refused with `error`.
async fn refused(e: &Env, assertion: &str, error: OAuthError, what: &str) {
    let (status, _, body) = post(e, assertion).await;
    assert_error(status, &body, error, what);
}

/// The grant with `assertion` succeeds; the access token's claims.
async fn granted(e: &Env, assertion: &str, what: &str) -> AccessClaims {
    let (status, _, body) = post(e, assertion).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{what}: {}",
        String::from_utf8_lossy(&body)
    );
    let v: Value = serde_json::from_slice(&body).unwrap();
    let token = v["access_token"].as_str().expect("an access token");
    token::verify(&e.state.token_keys, ISS, token, t0())
        .await
        .unwrap()
}

fn keys(v: &Value) -> BTreeSet<&str> {
    v.as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect()
}

#[tokio::test]
async fn jwt_grant_issues_token() {
    let r = ready().await;
    let (status, headers, body) = post(&r.e, &r.sign(&r.claims())).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
    assert_eq!(headers.get(header::PRAGMA).unwrap(), "no-cache");
    let v: Value = serde_json::from_slice(&body).unwrap();
    // No refresh token from this grant (D-0008).
    assert_eq!(
        keys(&v),
        BTreeSet::from(["access_token", "expires_in", "token_type"])
    );
    assert_eq!(v["token_type"], "Bearer");
    assert_eq!(v["expires_in"], 3600);

    let token = v["access_token"].as_str().unwrap();
    let c = token::verify(&r.e.state.token_keys, ISS, token, t0())
        .await
        .unwrap();
    assert_eq!(c.iss, ISS);
    assert_eq!(c.sub, r.user.id);
    assert_eq!(c.client_id, r.client.id);
    assert_eq!(c.scope, "signature impersonation");
    assert_eq!(c.accounts, vec![r.client.account]);
    assert_eq!(c.jti.len(), 43);

    // Each grant has its own `jti`.
    let again = granted(&r.e, &r.sign(&r.claims()), "a second grant").await;
    assert_ne!(again.jti, c.jti);

    // The token works with the bearer check.
    let req = Request::builder()
        .uri("/oauth/userinfo")
        .header(header::HOST, OAUTH_HOST)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let res = r.e.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = to_bytes(res.into_body(), 1 << 20).await.unwrap();
    let info: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(info["sub"], r.user.id.to_string());
}

#[tokio::test]
async fn jwt_assertion_parameter_once() {
    let r = ready().await;
    let good = r.sign(&r.claims());
    let grant = form_encode(GRANT);
    for body in [
        format!("grant_type={grant}"),
        format!("grant_type={grant}&assertion="),
        format!("grant_type={grant}&assertion={good}&assertion={good}"),
        format!("grant_type={grant}&assertion=&assertion={good}"),
    ] {
        let (status, _, answer) = post_body(&r.e, body.clone()).await;
        assert_error(status, &answer, OAuthError::InvalidRequest, &body);
    }
    granted(&r.e, &good, "the assertion once").await;
}

#[tokio::test]
async fn jwt_tampered_signature_refused() {
    let r = ready().await;
    let good = r.sign(&r.claims());
    refused(
        &r.e,
        &tamper_signature(&good),
        OAuthError::InvalidGrant,
        "a changed signature",
    )
    .await;

    // Another payload under the first one's signature.
    let other = r.sign(&with(r.claims(), "scope", json!("signature")));
    let (h, _, s) = parts(&good);
    let (_, p, _) = parts(&other);
    refused(
        &r.e,
        &format!("{h}.{p}.{s}"),
        OAuthError::InvalidGrant,
        "a swapped payload",
    )
    .await;

    // A signature cut short.
    refused(
        &r.e,
        &good[..good.len() - 4],
        OAuthError::InvalidGrant,
        "a short signature",
    )
    .await;

    // A key that is not the integration key's.
    let stranger = rsa_pair();
    let foreign = sign(&rs256(None), &r.claims(), &stranger);
    refused(&r.e, &foreign, OAuthError::InvalidGrant, "an unknown key").await;

    granted(&r.e, &good, "the untouched assertion").await;
}

#[tokio::test]
async fn jwt_malformed_refused() {
    let r = ready().await;
    let pair = r.client.pair(0);
    let good = r.sign(&r.claims());
    let (h, p, s) = parts(&good);
    let header = serde_json::to_vec(&rs256(None)).unwrap();
    let payload = serde_json::to_vec(&r.claims()).unwrap();
    let cases: Vec<(String, &str)> = vec![
        ("abc".to_owned(), "one part"),
        (format!("{h}.{p}"), "two parts"),
        (format!("{h}.{p}.{s}.{s}"), "four parts"),
        (format!("{h}.{p}.{s}."), "a trailing dot"),
        (format!("{h}=.{p}.{s}"), "padding in the header"),
        (format!("{h}.{p}.{s}=="), "padding in the signature"),
        (format!("{h}.{p}+.{s}"), "the standard base64 alphabet"),
        (format!("{h}.!!!.{s}"), "not base64"),
        (format!(" {good}"), "a leading space"),
        (
            sign_raw(b"not json", &payload, pair),
            "a header that is not JSON",
        ),
        (
            sign_raw(br#"["RS256"]"#, &payload, pair),
            "a header that is an array",
        ),
        (
            sign_raw(&header, b"not json", pair),
            "a payload that is not JSON",
        ),
        (
            sign_raw(&header, b"[1,2]", pair),
            "a payload that is an array",
        ),
        (
            sign_raw(
                &header,
                format!(r#"{{"iss":"{}","iss":"{}"}}"#, r.client.id, r.client.id).as_bytes(),
                pair,
            ),
            "iss twice",
        ),
        (
            sign(
                &with(rs256(None), "crit", json!(["exp"])),
                &r.claims(),
                pair,
            ),
            "a crit header",
        ),
    ];
    for (assertion, what) in &cases {
        refused(&r.e, assertion, OAuthError::InvalidGrant, what).await;
    }

    // Over the length limit, refused unread although validly signed; a
    // shorter padding claim is accepted, so the length alone refuses.
    let long = r.sign(&with(
        r.claims(),
        "pad",
        json!("x".repeat(MAX_ASSERTION_LEN)),
    ));
    assert!(long.len() > MAX_ASSERTION_LEN);
    refused(&r.e, &long, OAuthError::InvalidGrant, "too long").await;
    let padded = r.sign(&with(r.claims(), "pad", json!("x".repeat(1024))));
    assert!(padded.len() <= MAX_ASSERTION_LEN);
    granted(&r.e, &padded, "a padding claim within the limit").await;
}

#[tokio::test]
async fn jwt_missing_claims_refused() {
    let r = ready().await;
    for name in ["iss", "sub", "aud", "iat", "exp", "scope"] {
        let a = r.sign(&without(r.claims(), name));
        refused(&r.e, &a, OAuthError::InvalidGrant, name).await;
    }
    // A claim of the wrong type is refused too.
    for (name, value) in [
        ("iss", json!(7)),
        ("sub", json!(7)),
        ("iat", json!(T0.to_string())),
        ("exp", json!(T0 as f64 + 3600.5)),
        ("exp", json!(1.8000036e9)),
        ("exp", json!(null)),
        ("nbf", json!("soon")),
        ("nbf", json!(null)),
        ("scope", json!(["signature", "impersonation"])),
    ] {
        let a = r.sign(&with(r.claims(), name, value.clone()));
        refused(
            &r.e,
            &a,
            OAuthError::InvalidGrant,
            &format!("{name}: {value}"),
        )
        .await;
    }
    granted(&r.e, &r.sign(&r.claims()), "every claim").await;
}

#[tokio::test]
async fn jwt_exp_not_after_iat_refused() {
    let r = ready().await;
    for (iat, exp) in [(T0, T0), (T0, T0 - 1), (T0 + 30, T0 + 10)] {
        let c = with(with(r.claims(), "iat", json!(iat)), "exp", json!(exp));
        refused(
            &r.e,
            &r.sign(&c),
            OAuthError::InvalidGrant,
            &format!("iat {iat}, exp {exp}"),
        )
        .await;
    }
}

#[tokio::test]
async fn jwt_unknown_iss_refused() {
    let r = ready().await;
    for iss in [
        IntegrationKeyId::new().to_string(),
        "not-a-guid".to_owned(),
        String::new(),
    ] {
        let a = r.sign(&with(r.claims(), "iss", json!(iss)));
        refused(&r.e, &a, OAuthError::InvalidGrant, &iss).await;
    }
}

#[tokio::test]
async fn jwt_unknown_sub_after_signature() {
    let r = ready().await;
    let known = tamper_signature(&r.sign(&r.claims()));
    let unknown =
        tamper_signature(&r.sign(&with(r.claims(), "sub", json!(UserId::new().to_string()))));
    let not_guid = tamper_signature(&r.sign(&with(r.claims(), "sub", json!("nobody"))));
    let (status, _, body) = post(&r.e, &known).await;
    assert_error(status, &body, OAuthError::InvalidGrant, "a known user");
    for (assertion, what) in [(unknown, "an unknown user"), (not_guid, "no GUID")] {
        let (other_status, _, other_body) = post(&r.e, &assertion).await;
        assert_eq!((other_status, &other_body), (status, &body), "{what}");
    }
}

/// The C# SDK's name for RS256 is taken, and the signature is checked as
/// under `RS256`: the header doesn't choose how (D-0007).
#[tokio::test]
async fn jwt_alg_alias_is_rs256() {
    let r = ready().await;
    let pair = r.client.pair(0);
    for kid in [None, Some(r.client.kid(0))] {
        let h = with(rs256(kid), "alg", json!(CSHARP_ALG));
        let a = sign(&h, &r.claims(), pair);
        granted(&r.e, &a, "the alias").await;
        let bad = tamper_signature(&a);
        refused(&r.e, &bad, OAuthError::InvalidGrant, "tampered").await;
        let other = sign(&h, &r.claims(), &rsa_pair());
        refused(&r.e, &other, OAuthError::InvalidGrant, "another key").await;
    }

    let header = serde_json::to_vec(&json!({"alg": CSHARP_ALG, "typ": "JWT"})).unwrap();
    let payload = serde_json::to_vec(&r.claims()).unwrap();
    let signed = format!("{}.{}", b64(&header), b64(&payload));
    let refuse = async |signature: &[u8], what| {
        let a = format!("{signed}.{}", b64(signature));
        refused(&r.e, &a, OAuthError::InvalidGrant, what).await;
    };
    refuse(&[], "unsigned").await;
    let key = hmac::Key::new(hmac::HMAC_SHA256, &spki(pair));
    let tag = hmac::sign(&key, signed.as_bytes());
    refuse(tag.as_ref(), "HMAC with the key").await;
    let mut sha512 = vec![0; pair.public_modulus_len()];
    pair.sign(
        &RSA_PKCS1_SHA512,
        &SystemRandom::new(),
        signed.as_bytes(),
        &mut sha512,
    )
    .unwrap();
    refuse(&sha512, "RSA with SHA-512").await;
}

#[tokio::test]
async fn jwt_other_alg_refused() {
    let r = ready().await;
    let pair = r.client.pair(0);
    // Validly signed with RS256, under names that are not quite its two.
    let capitals = CSHARP_ALG.to_uppercase();
    let (before, after) = (format!(" {CSHARP_ALG}"), format!("{CSHARP_ALG} "));
    for alg in [
        "rs256",
        "RS256 ",
        "RS384",
        "PS256",
        &capitals,
        &before,
        &after,
        "http://www.w3.org/2001/04/xmldsig-more#rsa-sha512",
        "https://www.w3.org/2001/04/xmldsig-more#rsa-sha256",
    ] {
        for kid in [None, Some(r.client.kid(0))] {
            let h = with(rs256(kid), "alg", json!(alg));
            let a = sign(&h, &r.claims(), pair);
            refused(&r.e, &a, OAuthError::InvalidGrant, alg).await;
        }
    }
    granted(&r.e, &r.sign(&r.claims()), "RS256").await;
}

#[tokio::test]
async fn jwt_alg_none_refused() {
    let r = ready().await;
    let payload = serde_json::to_vec(&r.claims()).unwrap();
    for alg in ["none", "None", "NONE"] {
        let header = serde_json::to_vec(&json!({"alg": alg, "typ": "JWT"})).unwrap();
        // Unsigned, as RFC 7519 §6.1 writes it.
        let unsigned = format!("{}.{}.", b64(&header), b64(&payload));
        refused(&r.e, &unsigned, OAuthError::InvalidGrant, alg).await;
        // With a valid RSA signature.
        let signed = sign_raw(&header, &payload, r.client.pair(0));
        refused(&r.e, &signed, OAuthError::InvalidGrant, alg).await;
    }
    // No `alg` at all.
    let a = sign(&json!({"typ": "JWT"}), &r.claims(), r.client.pair(0));
    refused(&r.e, &a, OAuthError::InvalidGrant, "no alg").await;
}

#[tokio::test]
async fn jwt_alg_hs256_refused() {
    let r = ready().await;
    let pair = r.client.pair(0);
    let header = serde_json::to_vec(&json!({"alg": "HS256", "typ": "JWT"})).unwrap();
    let payload = serde_json::to_vec(&r.claims()).unwrap();
    let signed = format!("{}.{}", b64(&header), b64(&payload));
    // HMAC keyed with the public key, the classic algorithm confusion.
    let key = hmac::Key::new(hmac::HMAC_SHA256, &spki(pair));
    let tag = hmac::sign(&key, signed.as_bytes());
    let confused = format!("{signed}.{}", b64(tag.as_ref()));
    refused(
        &r.e,
        &confused,
        OAuthError::InvalidGrant,
        "HMAC with the key",
    )
    .await;
    // With a valid RSA signature.
    let a = sign_raw(&header, &payload, pair);
    refused(&r.e, &a, OAuthError::InvalidGrant, "HS256 over RSA").await;
}

#[tokio::test]
async fn jwt_aud_must_be_oauth_host() {
    let r = ready().await;
    for aud in [
        json!(REST_HOST),
        json!("other.example"),
        json!([OAUTH_HOST]),
        json!("https://auth.example"),
        json!("auth.example/"),
        json!("auth.example:8443"),
        json!("auth.example:443"),
        json!(""),
        json!(null),
    ] {
        let a = r.sign(&with(r.claims(), "aud", aud.clone()));
        refused(&r.e, &a, OAuthError::InvalidGrant, &aud.to_string()).await;
    }
    // Exactly a configured OAuth host; only letter case is ignored.
    for aud in [OAUTH_HOST, "Auth.Example"] {
        let a = r.sign(&with(r.claims(), "aud", json!(aud)));
        granted(&r.e, &a, aud).await;
    }
}

#[tokio::test]
async fn jwt_exp_leeway_edges() {
    let r = ready().await;
    let at = |exp: i64| with(with(r.claims(), "iat", json!(T0 - 3600)), "exp", json!(exp));
    granted(&r.e, &r.sign(&at(T0 - 60)), "exp = now - 60").await;
    refused(
        &r.e,
        &r.sign(&at(T0 - 61)),
        OAuthError::InvalidGrant,
        "exp = now - 61",
    )
    .await;
}

#[tokio::test]
async fn jwt_iat_future_edges() {
    let r = ready().await;
    let at = |iat: i64| with(with(r.claims(), "iat", json!(iat)), "exp", json!(T0 + 3600));
    granted(&r.e, &r.sign(&at(T0 + 60)), "iat = now + 60").await;
    refused(
        &r.e,
        &r.sign(&at(T0 + 61)),
        OAuthError::InvalidGrant,
        "iat = now + 61",
    )
    .await;
}

#[tokio::test]
async fn jwt_nbf_future_refused() {
    let r = ready().await;
    let at = |nbf: i64| with(r.claims(), "nbf", json!(nbf));
    refused(
        &r.e,
        &r.sign(&at(T0 + 61)),
        OAuthError::InvalidGrant,
        "nbf = now + 61",
    )
    .await;
    granted(&r.e, &r.sign(&at(T0 + 60)), "nbf = now + 60").await;
    granted(&r.e, &r.sign(&at(T0 - 100)), "nbf in the past").await;
}

#[tokio::test]
async fn jwt_lifetime_over_two_hours_refused() {
    let r = ready().await;
    let at = |exp: i64| with(with(r.claims(), "iat", json!(T0)), "exp", json!(exp));
    granted(&r.e, &r.sign(&at(T0 + 7200)), "exp - iat = 7200").await;
    refused(
        &r.e,
        &r.sign(&at(T0 + 7201)),
        OAuthError::InvalidGrant,
        "exp - iat = 7201",
    )
    .await;
}

#[tokio::test]
async fn jwt_token_lasts_one_hour() {
    let r = ready().await;
    // The assertion's own lifetime does not set the token's.
    let c = with(r.claims(), "exp", json!(T0 + 7200));
    let (status, _, body) = post(&r.e, &r.sign(&c)).await;
    assert_eq!(status, StatusCode::OK);
    let v: Value = serde_json::from_slice(&body).unwrap();
    let token = v["access_token"].as_str().unwrap();
    let keys = &r.e.state.token_keys;
    let claims = token::verify(keys, ISS, token, t0()).await.unwrap();
    assert_eq!(claims.iat, t0());
    assert_eq!(claims.exp, t0() + Duration::hours(1));
    let last = t0() + Duration::seconds(3599);
    assert!(token::verify(keys, ISS, token, last).await.is_ok());
    let end = t0() + Duration::hours(1);
    assert!(matches!(
        token::verify(keys, ISS, token, end).await,
        Err(TokenError::Expired)
    ));
}

#[tokio::test]
async fn jwt_key_of_other_integration_key_refused() {
    let r = ready().await;
    let other = add_client(&r.e, &ALL_SCOPES, 1).await;
    let c = r.claims();
    for (kid, what) in [
        (None, "no kid"),
        (Some(other.kid(0)), "the other key's kid"),
        (Some(r.client.kid(0)), "this key's kid"),
    ] {
        let a = sign(&rs256(kid), &c, other.pair(0));
        refused(&r.e, &a, OAuthError::InvalidGrant, what).await;
    }
    let own = sign(&rs256(Some(r.client.kid(0))), &c, r.client.pair(0));
    granted(&r.e, &own, "the integration key's own key").await;
}

#[tokio::test]
async fn jwt_kid_selects_key() {
    let e = env().await;
    let client = add_client(&e, &ALL_SCOPES, 2).await;
    let user = add_user(&e, client.account, UserStatus::Active).await;
    consent(&e, user.id, client.id, &["signature", "impersonation"]).await;
    let c = claims(client.id, user.id);
    let second = client.pair(1);

    granted(
        &e,
        &sign(&rs256(Some(client.kid(1))), &c, second),
        "kid of the signing key",
    )
    .await;
    granted(
        &e,
        &sign(&rs256(None), &c, second),
        "no kid: each key tried",
    )
    .await;
    refused(
        &e,
        &sign(&rs256(Some(client.kid(0))), &c, second),
        OAuthError::InvalidGrant,
        "kid of the other key",
    )
    .await;
    refused(
        &e,
        &sign(&rs256(Some(Uuid::new_v4())), &c, second),
        OAuthError::InvalidGrant,
        "an unknown kid",
    )
    .await;
    let bad_kid = with(rs256(None), "kid", json!("not-a-guid"));
    refused(
        &e,
        &sign(&bad_kid, &c, second),
        OAuthError::InvalidGrant,
        "a kid that is no GUID",
    )
    .await;
}

#[tokio::test]
async fn jwt_disabled_user_refused() {
    let r = ready().await;
    let a = r.sign(&r.claims());
    granted(&r.e, &a, "while active").await;
    let mut disabled = r.user.clone();
    disabled.status = UserStatus::Disabled;
    let mut tx = r.e.store.begin().await.unwrap();
    tx.upsert_user(&disabled).await.unwrap();
    tx.commit().await.unwrap();
    let (status, _, body) = post(&r.e, &a).await;
    assert_error(status, &body, OAuthError::InvalidGrant, "disabled");
    // The same answer as for a user who does not exist.
    let unknown = r.sign(&with(r.claims(), "sub", json!(UserId::new().to_string())));
    let (other_status, _, other_body) = post(&r.e, &unknown).await;
    assert_eq!((other_status, other_body), (status, body));
}

#[tokio::test]
async fn jwt_unknown_user_refused() {
    let r = ready().await;
    for sub in [UserId::new().to_string(), "nobody".to_owned()] {
        let a = r.sign(&with(r.claims(), "sub", json!(sub)));
        refused(&r.e, &a, OAuthError::InvalidGrant, &sub).await;
    }
}

#[tokio::test]
async fn jwt_consent_required() {
    let r = ready().await;
    // A user without any consent.
    let stranger = add_user(&r.e, r.client.account, UserStatus::Active).await;
    let a = r.sign(&claims(r.client.id, stranger.id));
    refused(&r.e, &a, OAuthError::ConsentRequired, "no consent").await;

    // Consent for another integration key does not count.
    let other = add_client(&r.e, &ALL_SCOPES, 1).await;
    consent(&r.e, stranger.id, other.id, &ALL_SCOPES).await;
    refused(
        &r.e,
        &a,
        OAuthError::ConsentRequired,
        "another key's consent",
    )
    .await;

    // A recognised scope the consent does not cover.
    let extended = r.sign(&with(r.claims(), "scope", json!("signature extended")));
    refused(
        &r.e,
        &extended,
        OAuthError::ConsentRequired,
        "extended without consent",
    )
    .await;
    consent(&r.e, r.user.id, r.client.id, &["extended"]).await;
    let c = granted(&r.e, &extended, "extended with consent").await;
    assert_eq!(c.scope, "signature extended");
}

#[tokio::test]
async fn jwt_consent_without_impersonation_refused() {
    let e = env().await;
    let client = add_client(&e, &ALL_SCOPES, 1).await;
    let user = add_user(&e, client.account, UserStatus::Active).await;
    consent(&e, user.id, client.id, &["signature"]).await;
    let base = claims(client.id, user.id);
    for scope in ["signature", "signature impersonation"] {
        let a = sign(
            &rs256(None),
            &with(base.clone(), "scope", json!(scope)),
            client.pair(0),
        );
        refused(&e, &a, OAuthError::ConsentRequired, scope).await;
    }
    consent(&e, user.id, client.id, &["impersonation"]).await;
    let a = sign(
        &rs256(None),
        &with(base, "scope", json!("signature")),
        client.pair(0),
    );
    granted(&e, &a, "consent with impersonation").await;
}

#[tokio::test]
async fn jwt_key_without_impersonation_refused() {
    let e = env().await;
    let client = add_client(&e, &["signature"], 1).await;
    let user = add_user(&e, client.account, UserStatus::Active).await;
    // A consent wider than the key allows, written straight to the store:
    // the grant still refuses a key that may not act for its users (D-0008).
    consent(&e, user.id, client.id, &ALL_SCOPES).await;
    let base = claims(client.id, user.id);
    for scope in ["signature", "signature impersonation"] {
        let a = sign(
            &rs256(None),
            &with(base.clone(), "scope", json!(scope)),
            client.pair(0),
        );
        refused(&e, &a, OAuthError::UnauthorizedClient, scope).await;
    }
}

#[tokio::test]
async fn jwt_scope_not_allowed() {
    let e = env().await;
    let client = add_client(&e, &["signature", "impersonation"], 1).await;
    let user = add_user(&e, client.account, UserStatus::Active).await;
    // Consent to more than the key is allowed, so only the allowed scopes
    // can refuse.
    consent(&e, user.id, client.id, &ALL_SCOPES).await;
    let base = claims(client.id, user.id);
    for scope in [
        "signature extended",
        "extended",
        "",
        "   ",
        "signature \"quoted\"",
    ] {
        let a = sign(
            &rs256(None),
            &with(base.clone(), "scope", json!(scope)),
            client.pair(0),
        );
        refused(&e, &a, OAuthError::InvalidScope, scope).await;
    }
    granted(&e, &sign(&rs256(None), &base, client.pair(0)), "allowed").await;
}

#[tokio::test]
async fn jwt_unrecognised_scope_dropped_and_logged() {
    let r = ready().await;
    let log = &r.e.state.scope_log;
    assert!(!log.remembers(r.client.id, "cors"));
    let a = r.sign(&with(
        r.claims(),
        "scope",
        json!("signature cors impersonation openid"),
    ));
    let c = granted(&r.e, &a, "with unrecognised scopes").await;
    assert_eq!(c.scope, "signature impersonation");
    assert!(log.remembers(r.client.id, "cors"));
    assert!(log.remembers(r.client.id, "openid"));

    // Not logged for an assertion whose signature does not verify.
    let forged = tamper_signature(&r.sign(&with(
        r.claims(),
        "scope",
        json!("signature impersonation unverified"),
    )));
    refused(&r.e, &forged, OAuthError::InvalidGrant, "a bad signature").await;
    assert!(!log.remembers(r.client.id, "unverified"));
}

#[tokio::test]
async fn jwt_impersonation_not_required() {
    let r = ready().await;
    let a = r.sign(&with(r.claims(), "scope", json!("signature")));
    let c = granted(&r.e, &a, "signature only").await;
    assert_eq!(c.scope, "signature");
}

#[tokio::test]
async fn jwt_error_never_echoes_input() {
    const MARKER: &str = "Zq7MarkerXv3";
    let r = ready().await;
    let pair = r.client.pair(0);
    let mut cases = vec![
        MARKER.to_owned(),
        format!("{MARKER}.{MARKER}.{MARKER}"),
        r.sign(&with(r.claims(), "iss", json!(MARKER))),
        r.sign(&with(r.claims(), "sub", json!(MARKER))),
        r.sign(&with(r.claims(), "aud", json!(MARKER))),
        r.sign(&with(r.claims(), "iat", json!(MARKER))),
        r.sign(&with(r.claims(), "exp", json!(MARKER))),
        r.sign(&with(r.claims(), "nbf", json!(MARKER))),
        r.sign(&with(r.claims(), "scope", json!(format!("{MARKER}\"")))),
        r.sign(&with(
            r.claims(),
            "scope",
            json!(format!("extended {MARKER}")),
        )),
        sign(&with(rs256(None), "kid", json!(MARKER)), &r.claims(), pair),
        sign(&with(rs256(None), "alg", json!(MARKER)), &r.claims(), pair),
    ];
    cases.push(tamper_signature(&cases[3]));
    for assertion in &cases {
        let (status, headers, body) = post(&r.e, assertion).await;
        assert!(status.is_client_error(), "{status}");
        let text = String::from_utf8_lossy(&body);
        assert!(!text.contains(MARKER), "{text}");
        for part in assertion.split('.').filter(|p| p.len() >= 8) {
            assert!(!text.contains(part), "{text}");
        }
        for (name, value) in &headers {
            let value = String::from_utf8_lossy(value.as_bytes());
            assert!(!value.contains(MARKER), "{name}: {value}");
        }
    }

    // An unrecognised scope is left out of the token itself.
    let a = r.sign(&with(
        r.claims(),
        "scope",
        json!(format!("signature impersonation {MARKER}")),
    ));
    let (status, _, body) = post(&r.e, &a).await;
    assert_eq!(status, StatusCode::OK);
    let v: Value = serde_json::from_slice(&body).unwrap();
    let token = v["access_token"].as_str().unwrap();
    let (_, payload, _) = parts(token);
    let payload = URL_SAFE_NO_PAD.decode(payload).unwrap();
    assert!(!String::from_utf8_lossy(&payload).contains(MARKER));

    // The new error's text is fixed.
    let error = OAuthError::ConsentRequired;
    assert_eq!(error.code(), "consent_required");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    assert!(!error.description().contains(MARKER));
}

#[tokio::test]
async fn jwt_disabled_key_refused() {
    let r = ready().await;
    let a = sign(&rs256(Some(r.client.kid(0))), &r.claims(), r.client.pair(0));
    granted(&r.e, &a, "before").await;
    let mut tx = r.e.store.begin().await.unwrap();
    let done = tx.set_integration_key_disabled(r.client.id, true).await;
    assert!(done.unwrap());
    tx.commit().await.unwrap();
    refused(&r.e, &a, OAuthError::InvalidGrant, "disabled").await;
}

/// Makes `key` one of an account's admin: only for the account's members. The
/// store has no call for that, so this writes the test's own SQLite file.
async fn members_only(e: &Env, key: IntegrationKeyId) {
    let url = format!("sqlite://{}", e._dir.path().join("db.sqlite").display());
    let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
    let done = sqlx::query("UPDATE integration_key SET members_only = 1 WHERE id = ?")
        .bind(key.to_string())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(done.rows_affected(), 1, "the key's row");
    pool.close().await;
}

/// For a key that an account's admin made, other people of the server are
/// unknown, whatever they consented to. Members get their token.
#[tokio::test]
async fn jwt_members_only_key() {
    let r = ready().await;
    members_only(&r.e, r.client.id).await;
    let claims = granted(&r.e, &r.sign(&r.claims()), "a member").await;
    assert_eq!(claims.accounts, [r.client.account]);

    let other = add_client(&r.e, &ALL_SCOPES, 0).await;
    let stranger = add_user(&r.e, other.account, UserStatus::Active).await;
    let assertion = r.sign(&with(r.claims(), "sub", json!(stranger.id.to_string())));
    for what in ["without consent", "with consent"] {
        refused(&r.e, &assertion, OAuthError::InvalidGrant, what).await;
        let scopes = ["signature", "impersonation"];
        consent(&r.e, stranger.id, r.client.id, &scopes).await;
    }
}
