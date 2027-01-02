//! The rate limits (Plan 1.2 Task 15; spec §8.3; D-0128), through the OAuth
//! router with a fixed clock and the client's address set per request with
//! `MockConnectInfo`. Every limit is [`N`] a minute, small, so that the
//! numbers below follow from it. The store is a throwaway SQLite file, and
//! every key, secret, user, password, TOTP secret and cookie is made by the
//! test.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use signxline_core::totp::{totp_code, totp_step};
use signxline_core::{
    AccountId, IntegrationKeyId, KeyRing, MasterKey, Secret, SecretPurpose, UserId,
};
use signxline_oauth::password::hash_password;
use signxline_oauth::{
    Clock, FixedClock, HostsConfig, Limiter, LimitsConfig, OAuthError, OAuthState, RetryAfter,
    ScopeLog, TokenKeys, random, router,
};
use signxline_store::sqlite::SqliteStore;
use signxline_store::{
    Account, AuthCode, Builtin, IntegrationKey, Membership, RefreshToken, RsaPublicKey, Store,
    User, UserStatus,
};
use time::{Duration, OffsetDateTime};
use tower::ServiceExt;
use uuid::Uuid;

const OAUTH_HOST: &str = "auth.example";
const REST_HOST: &str = "api.example";
const FORM: &str = "application/x-www-form-urlencoded";
/// The `grant_type` of the JWT bearer grant (RFC 7523 §2.1).
const JWT_GRANT: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
const REDIRECT: &str = "https://app.example.test/cb";
/// A well-formed S256 challenge (RFC 7636 appendix B).
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const EMAIL: &str = "ada@example.test";
const OTHER_EMAIL: &str = "grace@example.test";
/// A throwaway password, made up for these tests.
const PASSWORD: &str = "correct horse battery staple";
const WRONG: &str = "not the password";
/// The throwaway client secret of the integration key `key`, made up for
/// these tests: one of its own, as the store keeps every secret hash once,
/// and nothing in it needs form-encoding.
fn secret(key: IntegrationKeyId) -> String {
    format!("throwaway-secret-{key}")
}
/// The cookies of `dev` mode (plain HTTP).
const PRE: &str = "signxline_pre";
const SESSION: &str = "signxline_session";
const DEVICE: &str = "signxline_device";
const TOTP_FORM: &str = "<form method=\"post\" action=\"/oauth/login/totp\">";
/// A TOTP code that is never right: not six digits.
const NOT_A_CODE: &str = "12a456";
/// The policy of the error pages: forms post to this server only.
const CSP_SELF: &str = "default-src 'none'; style-src 'self'; form-action 'self'; \
                        frame-ancestors 'none'; base-uri 'none'";

/// Every limit of these tests, per minute: sign-in, TOTP and token alike.
/// Below the five wrong TOTP codes that end a session, and a divisor of 60.
const N: u32 = 3;

/// The wait after [`N`] requests at one moment, in seconds: one interval,
/// 60 s / `N`.
fn full_wait() -> u64 {
    60 / u64::from(N)
}

fn t0() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
}

struct Env {
    _dir: tempfile::TempDir,
    store: Arc<dyn Store>,
    clock: Arc<FixedClock>,
    state: Arc<OAuthState>,
    ring: KeyRing,
}

/// A migrated SQLite store in a temporary directory with a first live
/// token key, a fresh master key, a clock fixed at `t0()`, one OAuth and
/// one REST host, `dev` mode, and every limit at [`N`].
async fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let url = format!(
        "sqlite://{}?mode=rwc",
        dir.path().join("db.sqlite").display()
    );
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open(&url).await.unwrap());
    store.migrate().await.unwrap();
    let ring = KeyRing::new(MasterKey::generate());
    let fixed = Arc::new(FixedClock::new(t0()));
    let clock: Arc<dyn Clock> = fixed.clone();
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
        limits: LimitsConfig {
            login_per_minute: N,
            token_per_minute: N,
            ..LimitsConfig::default()
        },
        dev_http: true,
        scope_log: ScopeLog::default(),
        limiter: Limiter::default(),
    });
    Env {
        _dir: dir,
        store,
        clock: fixed,
        state,
        ring,
    }
}

/// The address of client number `i`: an IP of its own.
fn peer(i: u32) -> SocketAddr {
    SocketAddr::from(([198, 51, 100, u8::try_from(i).unwrap()], 40000))
}

/// The router, as the client at `peer` reaches it. Every router of one
/// [`Env`] shares its state, and so its buckets.
fn app(e: &Env, peer: SocketAddr) -> Router {
    router(e.state.clone()).layer(MockConnectInfo(peer))
}

async fn add_account(e: &Env) -> AccountId {
    let id = AccountId::new();
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_account(&Account {
        id,
        name: "Primary".to_owned(),
        wrapped_key: e.ring.new_account_key().1,
        settings: json!({}),
        created_at: t0(),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

/// A confidential integration key of `account` with `REDIRECT`, allowed
/// `signature` and `impersonation`, with the one client secret [`secret`] of its ID.
async fn add_key(e: &Env, account: AccountId) -> IntegrationKeyId {
    let id = IntegrationKeyId::new();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_integration_key(&IntegrationKey {
        id,
        account_id: account,
        name: "Test app".to_owned(),
        redirect_uris: vec![REDIRECT.to_owned()],
        allowed_scopes: vec!["signature".to_owned(), "impersonation".to_owned()],
        created_at: t0(),
        disabled: false,
        members_only: false,
    })
    .await
    .unwrap();
    tx.add_client_secret(id, Uuid::new_v4(), random::hash(&secret(id)), t0())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    id
}

/// A public integration key of `account` (no client secret) with
/// `REDIRECT`, allowed `signature` and `impersonation`.
async fn add_public_key(e: &Env, account: AccountId) -> IntegrationKeyId {
    let id = IntegrationKeyId::new();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_integration_key(&IntegrationKey {
        id,
        account_id: account,
        name: "Public test app".to_owned(),
        redirect_uris: vec![REDIRECT.to_owned()],
        allowed_scopes: vec!["signature".to_owned(), "impersonation".to_owned()],
        created_at: t0(),
        disabled: false,
        members_only: false,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

/// An active user with `PASSWORD`.
async fn add_user(e: &Env, email: &str) -> User {
    let user = User {
        id: UserId::new(),
        email: email.to_owned(),
        name: "Ada Lovelace".to_owned(),
        password_hash: Some(hash_password(&Secret(PASSWORD.to_owned())).unwrap()),
        status: UserStatus::Active,
        created_at: t0(),
    };
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
    user
}

/// Turns TOTP on for `user` with a new throwaway secret, and returns it.
async fn enable_totp(e: &Env, user: UserId) -> [u8; 20] {
    let secret: [u8; 20] = random::bytes();
    let owner = user.to_string();
    let sealed = e.ring.seal_secret(SecretPurpose::Totp, &owner, &secret);
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.set_totp_secret(user, Some(&sealed)).await.unwrap());
    tx.commit().await.unwrap();
    secret
}

/// The RFC 6238 code of `secret` at the clock's step.
fn current_code(e: &Env, secret: &[u8]) -> String {
    format!("{:06}", totp_code(secret, totp_step(e.clock.now())))
}

/// A new 2048-bit RSA key pair, made by the test.
fn rsa_pair() -> KeyPair {
    KeyPair::generate(KeySize::Rsa2048).unwrap()
}

/// A new RSA key pair of the integration key `key`, its public key stored.
async fn add_rsa_key(e: &Env, key: IntegrationKeyId) -> KeyPair {
    let pair = rsa_pair();
    let mut tx = e.store.begin().await.unwrap();
    tx.add_rsa_key(&RsaPublicKey {
        kid: Uuid::new_v4(),
        integration_key_id: key,
        spki_der: pair.public_key().as_der().unwrap().as_ref().to_vec(),
        created_at: t0(),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    pair
}

/// Makes `user` a default member of `account` who consented to
/// `signature` and `impersonation` for `key`, as the JWT bearer grant
/// needs.
async fn consent(e: &Env, account: AccountId, user: UserId, key: IntegrationKeyId) {
    let scopes: BTreeSet<String> = ["signature", "impersonation"].map(str::to_owned).into();
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_membership(&Membership {
        user_id: user,
        account_id: account,
        is_default: true,
        profile: Builtin::Sender.into(),
        status: signxline_store::MemberStatus::Active,
        added_at: None,
        closed_at: None,
    })
    .await
    .unwrap();
    tx.widen_consent(user, key, &scopes, t0()).await.unwrap();
    tx.commit().await.unwrap();
}

/// An assertion of `key` for `user` with the claims of a valid one in
/// tests/jwt_grant.rs (issued at `t0()`, for an hour, `aud` the OAuth
/// host, `signature` and `impersonation`), signed RS256 by `pair`.
fn assertion(key: IntegrationKeyId, user: UserId, pair: &KeyPair) -> String {
    let header = json!({"alg": "RS256", "typ": "JWT"});
    let iat = t0().unix_timestamp();
    let claims = json!({
        "iss": key.to_string(),
        "sub": user.to_string(),
        "aud": OAUTH_HOST,
        "iat": iat,
        "exp": iat + 3600,
        "scope": "signature impersonation",
    });
    let b64 = |v: &Value| URL_SAFE_NO_PAD.encode(serde_json::to_vec(v).unwrap());
    let signed = format!("{}.{}", b64(&header), b64(&claims));
    let msg = signed.as_bytes();
    let mut sig = vec![0u8; pair.public_modulus_len()];
    pair.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), msg, &mut sig)
        .unwrap();
    format!("{signed}.{}", URL_SAFE_NO_PAD.encode(&sig))
}

// ------------------------------------------------------- requests

/// Every byte but RFC 3986 `unreserved` percent-encoded.
fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn urlencoded(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

struct Res {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

async fn send(app: Router, req: Request<Body>) -> Res {
    let res = app.oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = to_bytes(res.into_body(), 1 << 20).await.unwrap().to_vec();
    Res {
        status,
        headers,
        body: String::from_utf8(body).unwrap(),
    }
}

fn header_str<K: header::AsHeaderName>(headers: &HeaderMap, name: K) -> Option<&str> {
    headers.get(name).map(|v| v.to_str().unwrap())
}

/// The value the one `Set-Cookie` of `res` for `name` sets.
fn cookie_value(res: &Res, name: &str) -> String {
    let prefix = format!("{name}=");
    let found: Vec<&str> = res
        .headers
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap())
        .filter(|c| c.starts_with(&prefix))
        .collect();
    assert_eq!(found.len(), 1, "{name}");
    found[0][prefix.len()..]
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

/// The value of the page's hidden field `name`.
fn hidden(body: &str, name: &str) -> String {
    let marker = format!("name=\"{name}\" value=\"");
    let start = body
        .find(&marker)
        .unwrap_or_else(|| panic!("no {name} in {body}"))
        + marker.len();
    let end = start + body[start..].find('"').unwrap();
    body[start..end].to_owned()
}

fn post_form(path: &str, form: &[(&str, &str)], cookie: &str) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, OAUTH_HOST)
        .header(header::CONTENT_TYPE, FORM)
        .header(header::COOKIE, cookie)
        .body(Body::from(urlencoded(form)))
        .unwrap()
}

/// A login form shown for a new pending request of `key`.
struct Started {
    pre: String,
    request_id: String,
    csrf: String,
}

/// Starts an authorization request of `key`, from a client of its own.
async fn start(e: &Env, key: IntegrationKeyId) -> Started {
    let id = key.to_string();
    let p = [
        ("response_type", "code"),
        ("client_id", id.as_str()),
        ("redirect_uri", REDIRECT),
        ("scope", "signature"),
        ("state", "st-1"),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
    ];
    let req = Request::builder()
        .method(Method::GET)
        .uri(format!("/oauth/auth?{}", urlencoded(&p)))
        .header(header::HOST, OAUTH_HOST)
        .body(Body::empty())
        .unwrap();
    let page = send(app(e, peer(250)), req).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    Started {
        pre: cookie_value(&page, PRE),
        request_id: hidden(&page.body, "request_id"),
        csrf: hidden(&page.body, "csrf"),
    }
}

/// Posts the login form of `s` with `email` and `password`, from `peer`.
async fn login(e: &Env, peer: SocketAddr, s: &Started, email: &str, password: &str) -> Res {
    login_with(e, peer, s, email, password, None).await
}

/// [`login`], with the device cookie `device` when given.
async fn login_with(
    e: &Env,
    peer: SocketAddr,
    s: &Started,
    email: &str,
    password: &str,
    device: Option<&str>,
) -> Res {
    let form = [
        ("request_id", s.request_id.as_str()),
        ("csrf", s.csrf.as_str()),
        ("email", email),
        ("password", password),
    ];
    let mut cookie = format!("{PRE}={}", s.pre);
    if let Some(device) = device {
        cookie.push_str(&format!("; {DEVICE}={device}"));
    }
    let req = post_form("/oauth/login", &form, &cookie);
    send(app(e, peer), req).await
}

/// Signs in as `email` with `PASSWORD` from `peer`, with the device cookie
/// `device` when given, for a new pending request of `key`: the device
/// cookie the response sets.
async fn sign_in(
    e: &Env,
    peer: SocketAddr,
    key: IntegrationKeyId,
    email: &str,
    device: Option<&str>,
) -> String {
    let s = start(e, key).await;
    let res = login_with(e, peer, &s, email, PASSWORD, device).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert_eq!(cookie_value(&res, SESSION).len(), 43);
    let device = cookie_value(&res, DEVICE);
    assert_eq!(device.len(), 64);
    device
}

/// `value` with one character changed.
fn tampered(value: &str) -> String {
    let mut chars: Vec<char> = value.chars().collect();
    chars[30] = if chars[30] == 'A' { 'B' } else { 'A' };
    chars.into_iter().collect()
}

/// The TOTP page after the password: its session cookie, request ID and
/// CSRF token.
struct Step {
    session: String,
    request_id: String,
    csrf: String,
}

/// Starts a request of `key` and signs in as `email`, a user with TOTP,
/// from `peer`: the TOTP page.
async fn password_step(e: &Env, peer: SocketAddr, key: IntegrationKeyId, email: &str) -> Step {
    let s = start(e, key).await;
    let res = login(e, peer, &s, email, PASSWORD).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert!(res.body.contains(TOTP_FORM), "{}", res.body);
    Step {
        session: cookie_value(&res, SESSION),
        request_id: hidden(&res.body, "request_id"),
        csrf: hidden(&res.body, "csrf"),
    }
}

/// Posts the TOTP form of `step` with `code`, from `peer`.
async fn post_totp(e: &Env, peer: SocketAddr, step: &Step, code: &str) -> Res {
    let form = [
        ("request_id", step.request_id.as_str()),
        ("csrf", step.csrf.as_str()),
        ("code", code),
    ];
    let cookie = format!("{SESSION}={}", step.session);
    let req = post_form("/oauth/login/totp", &form, &cookie);
    send(app(e, peer), req).await
}

/// `POST /oauth/token` with `form` from `peer`, with `authorization` when
/// given.
async fn post_token(
    e: &Env,
    peer: SocketAddr,
    authorization: Option<&str>,
    form: &[(&str, &str)],
) -> Res {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/token")
        .header(header::HOST, OAUTH_HOST)
        .header(header::CONTENT_TYPE, FORM);
    if let Some(authorization) = authorization {
        req = req.header(header::AUTHORIZATION, authorization);
    }
    let req = req.body(Body::from(urlencoded(form))).unwrap();
    send(app(e, peer), req).await
}

/// The code grant from `peer`, authenticated with Basic as `key` and
/// `secret`, for a code that does not exist. With the right secret it gets
/// past the client authentication to `invalid_grant`; with a wrong one it
/// is `invalid_client`.
async fn code_grant(e: &Env, peer: SocketAddr, key: IntegrationKeyId, secret: &str) -> Res {
    let basic = format!("Basic {}", STANDARD.encode(format!("{key}:{secret}")));
    let form = [
        ("grant_type", "authorization_code"),
        ("code", "no-such-code"),
        ("redirect_uri", REDIRECT),
    ];
    post_token(e, peer, Some(&basic), &form).await
}

/// The code grant from `peer` as the public key `key`, named in the body
/// without Basic, for a code that does not exist: `invalid_grant` past
/// the client authentication.
async fn public_code_grant(e: &Env, peer: SocketAddr, key: IntegrationKeyId) -> Res {
    let id = key.to_string();
    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", id.as_str()),
        ("code", "no-such-code"),
        ("redirect_uri", REDIRECT),
        (
            "code_verifier",
            "a-verifier-that-matches-no-code-a-verifier-that",
        ),
    ];
    post_token(e, peer, None, &form).await
}

/// The verifier of `CHALLENGE` (RFC 7636 appendix B).
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";

/// A fresh code of the public key `key` for `user`, stored with
/// `CHALLENGE`, `REDIRECT` and `signature`.
async fn add_code(e: &Env, key: IntegrationKeyId, user: UserId) -> String {
    let code = random::token().expose().to_owned();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_auth_code(&AuthCode {
        code_hash: random::hash(&code),
        integration_key_id: key,
        user_id: user,
        redirect_uri: REDIRECT.to_owned(),
        scopes: ["signature".to_owned()].into(),
        code_challenge: Some(CHALLENGE.to_owned()),
        refresh_family_id: Uuid::new_v4(),
        expires_at: e.clock.now() + Duration::minutes(2),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    code
}

/// The code grant from `peer` as the public key `key` for the real code
/// `code`, with its verifier.
async fn public_real_grant(e: &Env, peer: SocketAddr, key: IntegrationKeyId, code: &str) -> Res {
    let id = key.to_string();
    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", id.as_str()),
        ("code", code),
        ("redirect_uri", REDIRECT),
        ("code_verifier", VERIFIER),
    ];
    post_token(e, peer, None, &form).await
}

/// A fresh refresh token of the public key `key` for `user`, with
/// `signature`, in a family of its own.
async fn add_refresh(e: &Env, key: IntegrationKeyId, user: UserId) -> String {
    let token = random::token().expose().to_owned();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_refresh_token(&RefreshToken {
        token_hash: random::hash(&token),
        family_id: Uuid::new_v4(),
        integration_key_id: key,
        user_id: user,
        scopes: ["signature".to_owned()].into(),
        expires_at: e.clock.now() + Duration::days(1),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    token
}

/// The refresh grant from `peer` as the public key `key` for `token`.
async fn public_refresh(e: &Env, peer: SocketAddr, key: IntegrationKeyId, token: &str) -> Res {
    let id = key.to_string();
    let form = [
        ("grant_type", "refresh_token"),
        ("client_id", id.as_str()),
        ("refresh_token", token),
    ];
    post_token(e, peer, None, &form).await
}

/// The JWT bearer grant with `assertion`, from `peer`.
async fn jwt_bearer(e: &Env, peer: SocketAddr, assertion: &str) -> Res {
    let form = [("grant_type", JWT_GRANT), ("assertion", assertion)];
    post_token(e, peer, None, &form).await
}

/// A grant type that is not offered, from `peer`: past the client address's
/// limit it is `unsupported_grant_type`, and it names no key.
async fn unsupported(e: &Env, peer: SocketAddr) -> Res {
    post_token(e, peer, None, &[("grant_type", "client_credentials")]).await
}

// ------------------------------------------------------- answers

/// The token endpoint's JSON error `error`, with `status`: not refused by a
/// limit.
fn assert_token_error(res: &Res, status: StatusCode, error: &str, what: &str) {
    assert_eq!(res.status, status, "{what}: {}", res.body);
    let v: Value = serde_json::from_str(&res.body).unwrap();
    assert_eq!(v["error"], error, "{what}");
}

/// `unsupported_grant_type`: past the client address's limit.
fn assert_unsupported(res: &Res, what: &str) {
    let error = "unsupported_grant_type";
    assert_token_error(res, StatusCode::BAD_REQUEST, error, what);
}

/// `invalid_grant`: not refused by a limit.
fn assert_invalid_grant(res: &Res, what: &str) {
    assert_token_error(res, StatusCode::BAD_REQUEST, "invalid_grant", what);
}

/// Refused by a limit at the token endpoint: `429`, `Retry-After: wait`,
/// and `temporarily_unavailable`.
fn assert_token_limited(res: &Res, wait: u64, what: &str) {
    assert_eq!(
        res.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{what}: {}",
        res.body
    );
    let expected = wait.to_string();
    assert_eq!(
        header_str(&res.headers, header::RETRY_AFTER),
        Some(expected.as_str()),
        "{what}"
    );
    let v: Value = serde_json::from_str(&res.body).unwrap();
    assert_eq!(v["error"], "temporarily_unavailable", "{what}");
}

/// The login page shown again after a failed sign-in: not refused by a
/// limit.
fn assert_login_failed(res: &Res, what: &str) {
    assert_eq!(res.status, StatusCode::OK, "{what}: {}", res.body);
    assert!(
        res.body.contains("action=\"/oauth/login\""),
        "{what}: {}",
        res.body
    );
}

/// Refused by a limit on a sign-in page: `429`, `Retry-After: wait`, and
/// an HTML page with no form, no redirect and no cookie.
fn assert_page_limited(res: &Res, wait: u64, what: &str) {
    assert_eq!(
        res.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{what}: {}",
        res.body
    );
    let expected = wait.to_string();
    assert_eq!(
        header_str(&res.headers, header::RETRY_AFTER),
        Some(expected.as_str()),
        "{what}"
    );
    assert_eq!(
        header_str(&res.headers, header::CONTENT_TYPE),
        Some("text/html; charset=utf-8"),
        "{what}"
    );
    assert!(!res.body.contains("<form"), "{what}: {}", res.body);
    assert!(res.headers.get(header::LOCATION).is_none(), "{what}");
    assert!(res.headers.get(header::SET_COOKIE).is_none(), "{what}");
}

// ------------------------------------------------------------ tests

#[tokio::test]
async fn login_limit_per_user() {
    let e = env().await;
    let key = add_key(&e, add_account(&e).await).await;
    add_user(&e, EMAIL).await;
    let s = start(&e, key).await;
    // `N` attempts at one address, each from a client of its own, in lower
    // and in upper case: each gets the login page again.
    let upper = EMAIL.to_uppercase();
    for i in 0..N {
        let email = if i % 2 == 0 { EMAIL } else { upper.as_str() };
        let res = login(&e, peer(i), &s, email, WRONG).await;
        assert_login_failed(&res, &format!("attempt {i} as {email}"));
    }
    // One more, each from a new client, in either case: refused.
    for (client, email) in [(peer(N), EMAIL), (peer(N + 1), upper.as_str())] {
        let res = login(&e, client, &s, email, WRONG).await;
        assert_page_limited(&res, full_wait(), email);
    }
    // Another address, from another new client, is not limited.
    let res = login(&e, peer(N + 2), &s, OTHER_EMAIL, WRONG).await;
    assert_login_failed(&res, "another address");
}

#[tokio::test]
async fn login_limit_per_ip() {
    let e = env().await;
    let key = add_key(&e, add_account(&e).await).await;
    add_user(&e, EMAIL).await;
    let s = start(&e, key).await;
    // `N` attempts from one client, each at another address.
    for i in 0..N {
        let email = format!("user{i}@example.test");
        let res = login(&e, peer(1), &s, &email, WRONG).await;
        assert_login_failed(&res, &email);
    }
    // One more from that client, at an address not tried yet: refused.
    let res = login(&e, peer(1), &s, EMAIL, PASSWORD).await;
    assert_page_limited(&res, full_wait(), "one attempt too many");
    // The same attempt from another client goes on: it was not counted
    // for the address.
    let res = login(&e, peer(2), &s, EMAIL, PASSWORD).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert_eq!(cookie_value(&res, SESSION).len(), 43);
}

#[tokio::test]
async fn device_cookie_survives_email_lockout() {
    let e = env().await;
    let key = add_key(&e, add_account(&e).await).await;
    add_user(&e, EMAIL).await;
    // The user signs in once, without a device cookie: one taken from the
    // address's bucket, and a device cookie set.
    let device = sign_in(&e, peer(1), key, EMAIL, None).await;
    // Someone else empties the address's bucket from other clients, without
    // the cookie.
    let s = start(&e, key).await;
    for i in 0..N - 1 {
        let res = login(&e, peer(10 + i), &s, EMAIL, WRONG).await;
        assert_login_failed(&res, &format!("attempt {i}"));
    }
    // Control: the next attempt without the cookie is refused, also with the
    // right password.
    let res = login(&e, peer(20), &s, EMAIL, PASSWORD).await;
    assert_page_limited(&res, full_wait(), "no device cookie");
    // The user's device, with its cookie, still signs in.
    let renewed = sign_in(&e, peer(21), key, EMAIL, Some(&device)).await;
    assert_ne!(renewed, device);
}

#[tokio::test]
async fn device_cookie_is_bound_to_its_email() {
    let e = env().await;
    let key = add_key(&e, add_account(&e).await).await;
    add_user(&e, EMAIL).await;
    add_user(&e, OTHER_EMAIL).await;
    let device = sign_in(&e, peer(1), key, EMAIL, None).await;
    // `N` failures at the other address empty its bucket.
    let s = start(&e, key).await;
    for i in 0..N {
        let res = login(&e, peer(10 + i), &s, OTHER_EMAIL, WRONG).await;
        assert_login_failed(&res, &format!("attempt {i}"));
    }
    // The first address's cookie does not count for the other address: still
    // refused, also with the right password.
    let res = login_with(&e, peer(20), &s, OTHER_EMAIL, PASSWORD, Some(&device)).await;
    assert_page_limited(&res, full_wait(), "another address's cookie");
    // Control: at its own address the cookie is honoured.
    sign_in(&e, peer(21), key, EMAIL, Some(&device)).await;
}

#[tokio::test]
async fn device_cookie_has_its_own_bucket() {
    let e = env().await;
    let key = add_key(&e, add_account(&e).await).await;
    add_user(&e, EMAIL).await;
    let device = sign_in(&e, peer(1), key, EMAIL, None).await;
    // `N` wrong attempts with the cookie, each from a client of its own.
    let s = start(&e, key).await;
    for i in 0..N {
        let res = login_with(&e, peer(10 + i), &s, EMAIL, WRONG, Some(&device)).await;
        assert_login_failed(&res, &format!("attempt {i}"));
    }
    // One more with the cookie: refused.
    let res = login_with(&e, peer(20), &s, EMAIL, WRONG, Some(&device)).await;
    assert_page_limited(&res, full_wait(), "the device's bucket");
    // Without the cookie the address's bucket decides, which these attempts
    // left untouched: not refused.
    let res = login(&e, peer(21), &s, EMAIL, WRONG).await;
    assert_login_failed(&res, "no device cookie");
}

#[tokio::test]
async fn tampered_device_cookie_counts_as_none() {
    let e = env().await;
    let key = add_key(&e, add_account(&e).await).await;
    add_user(&e, EMAIL).await;
    // The sign-in takes one from the address's bucket; `N - 1` failures
    // without a cookie take the rest.
    let device = sign_in(&e, peer(1), key, EMAIL, None).await;
    let s = start(&e, key).await;
    for i in 0..N - 1 {
        let res = login(&e, peer(10 + i), &s, EMAIL, WRONG).await;
        assert_login_failed(&res, &format!("attempt {i}"));
    }
    // A tampered cookie is no cookie: refused by the address's bucket.
    let forged = tampered(&device);
    assert_ne!(forged, device);
    let res = login_with(&e, peer(20), &s, EMAIL, PASSWORD, Some(&forged)).await;
    assert_page_limited(&res, full_wait(), "a tampered cookie");
    // Control: the genuine cookie signs in.
    sign_in(&e, peer(21), key, EMAIL, Some(&device)).await;
}

#[tokio::test]
async fn totp_device_cookie_survives_email_lockout() {
    let e = env().await;
    let key = add_key(&e, add_account(&e).await).await;
    let user = add_user(&e, EMAIL).await;
    let secret = enable_totp(&e, user.id).await;
    // The user signs in with the password (one taken from the address's
    // bucket) and a correct code: the TOTP step sets the device cookie.
    let step = password_step(&e, peer(1), key, EMAIL).await;
    let res = post_totp(&e, peer(1), &step, &current_code(&e, &secret)).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    let device = cookie_value(&res, DEVICE);
    assert_eq!(device.len(), 64);
    // Someone else empties the address's bucket from other clients, without
    // the cookie.
    let s = start(&e, key).await;
    for i in 0..N - 1 {
        let res = login(&e, peer(10 + i), &s, EMAIL, WRONG).await;
        assert_login_failed(&res, &format!("attempt {i}"));
    }
    // Control: the next attempt without the cookie is refused.
    let res = login(&e, peer(20), &s, EMAIL, PASSWORD).await;
    assert_page_limited(&res, full_wait(), "no device cookie");
    // The cookie with the address in another ASCII case does not match it:
    // the address's bucket decides, and it is empty.
    let upper = EMAIL.to_uppercase();
    let res = login_with(&e, peer(21), &s, &upper, PASSWORD, Some(&device)).await;
    assert_page_limited(&res, full_wait(), "another case");
    // The cookie with the address as stored: not refused, on to the TOTP
    // page.
    let res = login_with(&e, peer(22), &s, EMAIL, PASSWORD, Some(&device)).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert!(res.body.contains(TOTP_FORM), "{}", res.body);
}

#[tokio::test]
async fn totp_limit_per_user() {
    let e = env().await;
    let key = add_key(&e, add_account(&e).await).await;
    let user = add_user(&e, EMAIL).await;
    enable_totp(&e, user.id).await;
    let other = add_user(&e, OTHER_EMAIL).await;
    enable_totp(&e, other.id).await;

    // `N` wrong codes: each the TOTP page again, counted as wrong.
    let step = password_step(&e, peer(1), key, EMAIL).await;
    for i in 0..N {
        let res = post_totp(&e, peer(10 + i), &step, NOT_A_CODE).await;
        assert_eq!(res.status, StatusCode::OK, "code {i}: {}", res.body);
        assert!(res.body.contains(TOTP_FORM), "code {i}");
    }
    // One more, from another client: refused, before the code is checked,
    // so it is not counted as wrong.
    let res = post_totp(&e, peer(20), &step, NOT_A_CODE).await;
    assert_page_limited(&res, full_wait(), "one code too many");
    let mut tx = e.store.begin().await.unwrap();
    let row = tx
        .get_login_session(random::hash(&step.session), e.clock.now())
        .await
        .unwrap()
        .expect("the session is still there");
    tx.rollback().await.unwrap();
    assert_eq!(row.totp_failures, N);

    // Another user's TOTP step is not limited.
    let step = password_step(&e, peer(2), key, OTHER_EMAIL).await;
    let res = post_totp(&e, peer(2), &step, NOT_A_CODE).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert!(res.body.contains(TOTP_FORM));
}

#[tokio::test]
async fn token_limit_per_key() {
    let e = env().await;
    let key = add_key(&e, add_account(&e).await).await;
    let other = add_key(&e, add_account(&e).await).await;
    // `N` requests with a wrong secret, each from a client of its own: each
    // `invalid_client`, and none taken from the key's bucket, as a
    // `client_id` is public.
    for i in 0..N {
        let res = code_grant(&e, peer(i), key, "not-the-secret").await;
        let what = format!("wrong secret {i}");
        assert_token_error(&res, StatusCode::UNAUTHORIZED, "invalid_client", &what);
    }
    // `N` with the right secret, each from a new client: each passes the
    // limits.
    for i in 0..N {
        let res = code_grant(&e, peer(N + i), key, &secret(key)).await;
        assert_invalid_grant(&res, &format!("right secret {i}"));
    }
    // One more, from yet another client: refused.
    let res = code_grant(&e, peer(2 * N), key, &secret(key)).await;
    assert_token_limited(&res, full_wait(), "one request too many");
    // A key of another account, from another new client, is not limited.
    let res = code_grant(&e, peer(2 * N + 1), other, &secret(other)).await;
    assert_invalid_grant(&res, "another key");
}

#[tokio::test]
async fn token_limit_per_key_jwt() {
    let e = env().await;
    let account = add_account(&e).await;
    let key = add_key(&e, account).await;
    let pair = add_rsa_key(&e, key).await;
    let user = add_user(&e, EMAIL).await;
    consent(&e, account, user.id, key).await;
    // `N` assertions with a bad signature (a key pair the integration key
    // does not have), each from a client of its own: each `invalid_grant`,
    // and none taken from the key's bucket, as `iss` is public.
    let forged = assertion(key, user.id, &rsa_pair());
    for i in 0..N {
        let res = jwt_bearer(&e, peer(i), &forged).await;
        assert_invalid_grant(&res, &format!("bad signature {i}"));
    }
    // `N` validly signed ones, each from a new client: each passes.
    let valid = assertion(key, user.id, &pair);
    for i in 0..N {
        let res = jwt_bearer(&e, peer(N + i), &valid).await;
        assert_eq!(res.status, StatusCode::OK, "valid {i}: {}", res.body);
    }
    // One more, from yet another client: refused.
    let res = jwt_bearer(&e, peer(2 * N), &valid).await;
    assert_token_limited(&res, full_wait(), "one assertion too many");
}

#[tokio::test]
async fn token_limit_per_account() {
    let e = env().await;
    let account = add_account(&e).await;
    let a = add_key(&e, account).await;
    let b = add_key(&e, account).await;
    let elsewhere = add_key(&e, add_account(&e).await).await;
    // `N` requests between two keys of one account, each from a client of
    // its own: `a` takes more than `b`, and neither key reaches `N`.
    for i in 0..N {
        let key = if i % 2 == 0 { a } else { b };
        let res = code_grant(&e, peer(i), key, &secret(key)).await;
        assert_invalid_grant(&res, &format!("request {i}"));
    }
    // `b` has taken fewer than `N` of its own, but the account's are gone.
    let res = code_grant(&e, peer(N), b, &secret(b)).await;
    assert_token_limited(&res, full_wait(), "the account's limit");
    // A key of another account is not limited.
    let res = code_grant(&e, peer(N + 1), elsewhere, &secret(elsewhere)).await;
    assert_invalid_grant(&res, "another account");
}

#[tokio::test]
async fn public_key_spares_its_account() {
    let e = env().await;
    let account = add_account(&e).await;
    let public = add_public_key(&e, account).await;
    let confidential = add_key(&e, account).await;
    let user = add_user(&e, EMAIL).await;
    consent(&e, account, user.id, public).await;
    // `N` grants of the public key, each from a client of its own, succeed
    // and fill its own bucket; one more is refused by that bucket, before
    // its code is looked at.
    for i in 0..N {
        let code = add_code(&e, public, user.id).await;
        let res = public_real_grant(&e, peer(i), public, &code).await;
        assert_eq!(res.status, StatusCode::OK, "public {i}: {}", res.body);
    }
    let code = add_code(&e, public, user.id).await;
    let res = public_real_grant(&e, peer(N), public, &code).await;
    assert_token_limited(&res, full_wait(), "the public key's limit");
    // Its account's bucket was not charged: the account's other key takes
    // all `N` of its own.
    for i in 0..N {
        let res = code_grant(&e, peer(N + 1 + i), confidential, &secret(confidential)).await;
        assert_invalid_grant(&res, &format!("confidential {i}"));
    }
}

#[tokio::test]
async fn public_key_not_drained_by_failed_grants() {
    let e = env().await;
    let account = add_account(&e).await;
    let public = add_public_key(&e, account).await;
    let user = add_user(&e, EMAIL).await;
    consent(&e, account, user.id, public).await;
    // Anyone may name a public key. Ten times its limit of failed grants,
    // each from a client of its own, take nothing from its bucket.
    for i in 0..10 * N {
        let res = public_code_grant(&e, peer(i), public).await;
        assert_invalid_grant(&res, &format!("failed {i}"));
    }
    // The real client still gets its tokens.
    let code = add_code(&e, public, user.id).await;
    let res = public_real_grant(&e, peer(10 * N), public, &code).await;
    assert_eq!(res.status, StatusCode::OK, "real grant: {}", res.body);
}

#[tokio::test]
async fn public_refresh_charges_its_key() {
    let e = env().await;
    let account = add_account(&e).await;
    let public = add_public_key(&e, account).await;
    let user = add_user(&e, EMAIL).await;
    consent(&e, account, user.id, public).await;
    // Failed refreshes take nothing from the key's bucket.
    for i in 0..N {
        let res = public_refresh(&e, peer(i), public, "no-such-token").await;
        assert_invalid_grant(&res, &format!("failed {i}"));
    }
    // `N` successful refreshes fill it; one more is refused.
    for i in 0..N {
        let token = add_refresh(&e, public, user.id).await;
        let res = public_refresh(&e, peer(N + i), public, &token).await;
        assert_eq!(res.status, StatusCode::OK, "refresh {i}: {}", res.body);
    }
    let token = add_refresh(&e, public, user.id).await;
    let res = public_refresh(&e, peer(2 * N), public, &token).await;
    assert_token_limited(&res, full_wait(), "the public key's limit");
}

/// The revocation from `peer` as the public key `key` of `token`: always
/// `200` past the client authentication.
async fn public_revoke(e: &Env, peer: SocketAddr, key: IntegrationKeyId, token: &str) -> Res {
    let form = urlencoded(&[("client_id", &key.to_string()), ("token", token)]);
    let req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/revoke")
        .header(header::HOST, OAUTH_HOST)
        .header(header::CONTENT_TYPE, FORM)
        .body(Body::from(form))
        .unwrap();
    send(app(e, peer), req).await
}

#[tokio::test]
async fn public_revocation_charges_its_key_only_when_it_ends_something() {
    let e = env().await;
    let account = add_account(&e).await;
    let public = add_public_key(&e, account).await;
    let user = add_user(&e, EMAIL).await;
    consent(&e, account, user.id, public).await;
    // Anyone may name a public key, with a token that doesn't exist or one
    // that has ended already.
    let ended = add_refresh(&e, public, user.id).await;
    for i in 0..2 * N {
        let token = if i % 2 == 0 { "no-such-token" } else { &ended };
        let res = public_revoke(&e, peer(i), public, token).await;
        assert_eq!(
            res.status,
            StatusCode::OK,
            "nothing ended {i}: {}",
            res.body
        );
    }
    // Only the first of `ended` took from the bucket.
    for i in 1..N {
        let token = add_refresh(&e, public, user.id).await;
        let res = public_revoke(&e, peer(2 * N + i), public, &token).await;
        assert_eq!(res.status, StatusCode::OK, "ended {i}: {}", res.body);
    }
    let token = add_refresh(&e, public, user.id).await;
    let res = public_revoke(&e, peer(3 * N), public, &token).await;
    assert_token_limited(&res, full_wait(), "the public key's limit");
}

#[tokio::test]
async fn token_limit_per_ip() {
    let e = env().await;
    // `N` requests from one IP: on other ports, and the last as its
    // IPv4-mapped IPv6 address.
    for i in 0..N {
        let addr = if i + 1 == N {
            format!("[::ffff:192.0.2.1]:{}", 1000 + i)
        } else {
            format!("192.0.2.1:{}", 1000 + i)
        };
        let res = unsupported(&e, addr.parse().unwrap()).await;
        assert_unsupported(&res, &addr);
    }
    // One more from that IP, on yet another port: refused.
    let res = unsupported(&e, "192.0.2.1:2000".parse().unwrap()).await;
    assert_token_limited(&res, full_wait(), "one request too many");
    // Another IP is not limited.
    let res = unsupported(&e, "192.0.2.2:1000".parse().unwrap()).await;
    assert_unsupported(&res, "another IP");
}

#[tokio::test]
async fn login_limit_page_has_retry_after() {
    let e = env().await;
    let key = add_key(&e, add_account(&e).await).await;
    let s = start(&e, key).await;
    // An address that no user has, with a mark that must not be echoed.
    let email = "zq7marker@example.test";
    for i in 0..N {
        let res = login(&e, peer(i), &s, email, WRONG).await;
        assert_login_failed(&res, &format!("attempt {i}"));
    }
    let res = login(&e, peer(N), &s, email, WRONG).await;
    assert_page_limited(&res, full_wait(), "the limited page");
    assert!(!res.body.contains("zq7marker"), "{}", res.body);
    assert!(!res.body.contains(WRONG), "{}", res.body);
    assert!(!res.body.contains(&s.request_id), "{}", res.body);
    assert!(!res.body.contains(&s.csrf), "{}", res.body);
    assert!(res.body.contains("try again"), "{}", res.body);
    assert_eq!(
        header_str(&res.headers, header::CONTENT_SECURITY_POLICY),
        Some(CSP_SELF)
    );
    assert_eq!(
        header_str(&res.headers, header::CACHE_CONTROL),
        Some("no-store")
    );
}

#[tokio::test]
async fn limit_refills_after_a_minute() {
    let e = env().await;
    for round in 0..2 {
        for i in 0..N {
            let res = unsupported(&e, peer(1)).await;
            assert_unsupported(&res, &format!("round {round}, request {i}"));
        }
        let res = unsupported(&e, peer(1)).await;
        assert_token_limited(&res, full_wait(), &format!("round {round}"));
        // A minute on, the bucket is full again.
        e.clock.advance(Duration::minutes(1));
    }
}

#[tokio::test]
async fn limit_429_has_retry_after() {
    let e = env().await;
    for i in 0..N {
        let res = unsupported(&e, peer(1)).await;
        assert_unsupported(&res, &format!("request {i}"));
    }
    let res = unsupported(&e, peer(1)).await;
    assert_token_limited(&res, full_wait(), "one request too many");
    let v: Value = serde_json::from_str(&res.body).unwrap();
    let error = OAuthError::TooManyRequests(RetryAfter(full_wait()));
    assert_eq!(
        v,
        json!({"error": "temporarily_unavailable", "error_description": error.description()})
    );
    assert_eq!(
        header_str(&res.headers, header::CONTENT_TYPE),
        Some("application/json")
    );
    assert_eq!(
        header_str(&res.headers, header::CACHE_CONTROL),
        Some("no-store")
    );
    assert_eq!(header_str(&res.headers, header::PRAGMA), Some("no-cache"));
    assert!(res.headers.get(header::WWW_AUTHENTICATE).is_none());

    // Five seconds on, five seconds less to wait.
    e.clock.advance(Duration::seconds(5));
    let res = unsupported(&e, peer(1)).await;
    assert_token_limited(&res, full_wait() - 5, "five seconds on");
    // One interval after the first requests, one more passes, and the next
    // waits a whole interval again.
    let rest = i64::try_from(full_wait()).unwrap() - 5;
    e.clock.advance(Duration::seconds(rest));
    let res = unsupported(&e, peer(1)).await;
    assert_unsupported(&res, "one interval on");
    let res = unsupported(&e, peer(1)).await;
    assert_token_limited(&res, full_wait(), "after the one");
}

/// Counts the pending requests the sign-in pages stored: those of
/// `GET /oauth/auth` and those of `GET /console/login`.
async fn pending_rows(e: &Env) -> (i64, i64) {
    use sqlx::Connection as _;
    let url = format!(
        "sqlite://{}?mode=ro",
        e._dir.path().join("db.sqlite").display()
    );
    let mut c = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let q = "SELECT (SELECT count(*) FROM auth_request), (SELECT count(*) FROM console_pending)";
    sqlx::query_as(q).fetch_one(&mut c).await.unwrap()
}

/// `GET /oauth/auth` of `key` from `peer`.
async fn auth_page(e: &Env, peer: SocketAddr, key: IntegrationKeyId) -> Res {
    let id = key.to_string();
    let p = [
        ("response_type", "code"),
        ("client_id", id.as_str()),
        ("redirect_uri", REDIRECT),
        ("scope", "signature"),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
    ];
    let req = Request::builder()
        .uri(format!("/oauth/auth?{}", urlencoded(&p)))
        .header(header::HOST, OAUTH_HOST)
        .body(Body::empty())
        .unwrap();
    send(app(e, peer), req).await
}

/// `GET /console/login` from `peer`.
async fn console_page(e: &Env, peer: SocketAddr) -> Res {
    let app = router(e.state.clone())
        .merge(signxline_oauth::console::login_router(e.state.clone()))
        .layer(MockConnectInfo(peer));
    let req = Request::builder()
        .uri("/console/login")
        .header(header::HOST, OAUTH_HOST)
        .body(Body::empty())
        .unwrap();
    send(app, req).await
}

#[tokio::test]
async fn login_page_limit_per_ip() {
    let e = env().await;
    let key = add_key(&e, add_account(&e).await).await;
    let per_minute = LimitsConfig::default().login_page_per_minute;
    let wait = 60 / u64::from(per_minute);
    // Both pages take from one bucket per client address: half of them
    // each, and every one stores its pending request.
    for i in 0..per_minute {
        let res = if i % 2 == 0 {
            auth_page(&e, peer(1), key).await
        } else {
            console_page(&e, peer(1)).await
        };
        assert_eq!(res.status, StatusCode::OK, "page {i}: {}", res.body);
    }
    let half = i64::from(per_minute / 2);
    assert_eq!(pending_rows(&e).await, (half, half));
    // One more of either from that client: refused, and nothing stored.
    let res = auth_page(&e, peer(1), key).await;
    assert_page_limited(&res, wait, "GET /oauth/auth");
    let res = console_page(&e, peer(1)).await;
    assert_page_limited(&res, wait, "GET /console/login");
    assert_eq!(pending_rows(&e).await, (half, half));
    // Another client isn't limited.
    let res = console_page(&e, peer(2)).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    let res = auth_page(&e, peer(2), key).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    // One interval on, the first client gets one more.
    e.clock
        .advance(Duration::seconds(i64::try_from(wait).unwrap()));
    let res = console_page(&e, peer(1)).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    let res = auth_page(&e, peer(1), key).await;
    assert_page_limited(&res, wait, "after the one");
}
