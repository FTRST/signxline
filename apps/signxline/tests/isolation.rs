//! Cross-account isolation (Plan 1.2 Task 16; spec §7.3 "Who may sign in",
//! §9, §11 "Isolation"). Two accounts A and B; users a1 (a member of A
//! only), b1 (B only) and ab (both, A the default); integration keys kA
//! (owned by A) and kB (owned by B), each with a client secret, an RSA key
//! and a redirect URI of its own. The app is a migrated SQLite store in a
//! temporary directory (`common::app`), its OAuth state as `serve` builds
//! it but with a clock fixed at `t0()`. Every password, client secret, RSA
//! key, PKCE verifier, code and token is made by the test, per run.
//!
//! Every refusal is preceded (or, where the right operation would spend
//! what the refusal needs, followed) by the same operation with the right
//! credentials, which succeeds: no refusal here is vacuous. No assertion
//! message prints a body, a cookie, a code or a token.
//!
//! `every_api_operation_isolated` (Plan 1.3 Task 13; spec §1 "Done when" 3,
//! §7.3) runs every row of `signxline_api::ROUTES` through the REST router
//! merged with the OAuth router: each refusal (another account's path, a
//! token without `signature`, an envelope of another account or of another
//! sender, a non-admin writing the disclosure) changes nothing, and the same
//! call with the right token succeeds.

mod common;

use std::collections::{BTreeSet, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;

use aws_lc_rs::digest;
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use axum::body::{Body, to_bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::routing::get;
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use signxline::App;
use signxline::server::oauth_state;
use signxline_api::routes::ACCOUNT_PREFIX;
use signxline_api::{ApiError, ApiState, Operation, ROUTES};
use signxline_connect::Settings;
use signxline_core::connect::UserFilter;
use signxline_core::{AccountId, IntegrationKeyId, Secret, SecretPurpose, UserId};
use signxline_oauth::password::hash_password;
use signxline_oauth::{
    AccessClaims, AccountGuard, Clock, FixedClock, OAuthError, OAuthState, Principal, TokenKeys,
    random, token,
};
use signxline_store::{
    Account, ConnectConfigRow, HmacKeyRow, IntegrationKey, Membership, Role, RsaPublicKey, User,
    UserStatus,
};
use time::OffsetDateTime;
use tower::ServiceExt;
use uuid::Uuid;

/// The first OAuth host of `common::config`; every request carries it.
const HOST: &str = "localhost";
/// `https://` and the first OAuth host, as the server issues tokens.
const ISS: &str = "https://localhost";
const FORM: &str = "application/x-www-form-urlencoded";
const JWT_GRANT: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
/// The registered redirect URIs of kA and kB.
const REDIRECT_A: &str = "https://a.example.test/cb";
const REDIRECT_B: &str = "https://b.example.test/cb";
/// The cookies of `dev` mode over plain HTTP, which `common::config` is.
const PRE: &str = "signxline_pre";
const SESSION: &str = "signxline_session";
const LOGIN_FORM: &str = "<form method=\"post\" action=\"/oauth/login\">";
const CONSENT_FORM: &str = "<form method=\"post\" action=\"/oauth/consent\">";
/// The start of the message of the `Expired` page.
const EXPIRED: &str = "This sign-in request has run out or is no longer known.";
/// The test-only route behind the account guard.
const PROBE: &str = "/restapi/v2.1/accounts/{accountId}/probe";
/// The clock of every test.
const T0: i64 = 1_800_000_000;

fn t0() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(T0).unwrap()
}

// ------------------------------------------------------------ the fixture

/// An integration key with its one client secret, its redirect URI and
/// its one RSA key pair.
struct Client {
    id: IntegrationKeyId,
    secret: String,
    redirect: &'static str,
    kid: Uuid,
    pair: KeyPair,
}

/// A user with a password.
struct Person {
    id: UserId,
    email: &'static str,
    password: String,
}

struct Env {
    _dir: tempfile::TempDir,
    _app: Arc<App>,
    state: Arc<OAuthState>,
    http: Router,
    a: AccountId,
    b: AccountId,
    ka: Client,
    kb: Client,
    a1: Person,
    b1: Person,
    ab: Person,
}

async fn add_account(app: &App, name: &str) -> AccountId {
    let id = AccountId::new();
    let mut tx = app.store.begin().await.unwrap();
    tx.upsert_account(&Account {
        id,
        name: name.to_owned(),
        wrapped_key: app.keys.new_account_key().1,
        settings: json!({}),
        created_at: t0(),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

/// An integration key owned by `account`, allowed `signature` and
/// `impersonation`, with `redirect`, a new client secret and a new
/// 2048-bit RSA key pair.
async fn add_client(app: &App, account: AccountId, redirect: &'static str) -> Client {
    let id = IntegrationKeyId::new();
    let secret = random::token().expose().to_owned();
    let kid = Uuid::new_v4();
    let pair = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let mut tx = app.store.begin().await.unwrap();
    tx.insert_integration_key(&IntegrationKey {
        id,
        account_id: account,
        name: "Test app".to_owned(),
        redirect_uris: vec![redirect.to_owned()],
        allowed_scopes: vec!["signature".to_owned(), "impersonation".to_owned()],
        created_at: t0(),
    })
    .await
    .unwrap();
    tx.add_client_secret(id, Uuid::new_v4(), random::hash(&secret), t0())
        .await
        .unwrap();
    tx.add_rsa_key(&RsaPublicKey {
        kid,
        integration_key_id: id,
        spki_der: pair.public_key().as_der().unwrap().as_ref().to_vec(),
        created_at: t0(),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    Client {
        id,
        secret,
        redirect,
        kid,
        pair,
    }
}

/// An active user with a new password, a member of each of `members`
/// (`true`: the default account).
async fn add_person(app: &App, email: &'static str, members: &[(AccountId, bool)]) -> Person {
    let password = random::token().expose().to_owned();
    let user = User {
        id: UserId::new(),
        email: email.to_owned(),
        name: "Test User".to_owned(),
        password_hash: Some(hash_password(&Secret(password.clone())).unwrap()),
        status: UserStatus::Active,
        created_at: t0(),
    };
    let mut tx = app.store.begin().await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    for (account, is_default) in members {
        tx.upsert_membership(&Membership {
            user_id: user.id,
            account_id: *account,
            is_default: *is_default,
            role: Role::Sender,
        })
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    Person {
        id: user.id,
        email,
        password,
    }
}

async fn whoami(p: Principal) -> Json<Value> {
    Json(json!({
        "sub": p.user.id.to_string(),
        "accounts": p.accounts.iter().map(|m| m.account_id.to_string()).collect::<Vec<_>>(),
    }))
}

async fn probe(g: AccountGuard) -> Json<Value> {
    Json(json!({
        "account_id": g.account_id.to_string(),
        "sub": g.principal.user.id.to_string(),
    }))
}

/// The app's OAuth state with a clock fixed at `t0()` and a first live
/// token key, served by the OAuth router merged with the test-only
/// `/whoami` (a `Principal`) and `PROBE` (an `AccountGuard`); every request
/// comes from one client address. Then the accounts, keys and users.
async fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let clock: Arc<dyn Clock> = Arc::new(FixedClock::new(t0()));
    let mut state = oauth_state(&app);
    assert!(
        state.dev_http,
        "the common config is dev mode over plain HTTP"
    );
    assert_eq!(state.hosts.oauth.first().map(String::as_str), Some(HOST));
    state.token_keys = TokenKeys::new(app.store.clone(), app.keys.clone(), clock.clone());
    state.clock = clock.clone();
    assert!(
        TokenKeys::ensure_first(&*app.store, &app.keys, &*clock)
            .await
            .unwrap()
    );
    let state = Arc::new(state);
    let probes = Router::new()
        .route("/whoami", get(whoami))
        .route(PROBE, get(probe))
        .with_state(state.clone());
    let peer = SocketAddr::from(([192, 0, 2, 1], 40000));
    let http = signxline_oauth::router(state.clone())
        .merge(probes)
        .layer(MockConnectInfo(peer));

    let a = add_account(&app, "Account A").await;
    let b = add_account(&app, "Account B").await;
    let ka = add_client(&app, a, REDIRECT_A).await;
    let kb = add_client(&app, b, REDIRECT_B).await;
    assert!(ka.secret != kb.secret, "one secret per key");
    let a1 = add_person(&app, "a1@example.test", &[(a, true)]).await;
    let b1 = add_person(&app, "b1@example.test", &[(b, true)]).await;
    let ab = add_person(&app, "ab@example.test", &[(a, true), (b, false)]).await;
    Env {
        _dir: dir,
        _app: app,
        state,
        http,
        a,
        b,
        ka,
        kb,
        a1,
        b1,
        ab,
    }
}

/// `user`'s consent for `key`, written to the store, for `signature` and
/// `impersonation`.
async fn consent(e: &Env, user: UserId, key: IntegrationKeyId) {
    let scopes: BTreeSet<String> = ["signature", "impersonation"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let mut tx = e.state.store.begin().await.unwrap();
    tx.widen_consent(user, key, &scopes, t0()).await.unwrap();
    tx.commit().await.unwrap();
}

// ------------------------------------------------------------ requests

struct Res {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

async fn send(e: &Env, req: Request<Body>) -> Res {
    let res = e.http.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = to_bytes(res.into_body(), 1 << 20).await.unwrap().to_vec();
    Res {
        status,
        headers,
        body: String::from_utf8(body).unwrap(),
    }
}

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

fn urlencoded<K: AsRef<str>, V: AsRef<str>>(pairs: &[(K, V)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k.as_ref()), enc(v.as_ref())))
        .collect::<Vec<_>>()
        .join("&")
}

fn header_str<K: header::AsHeaderName>(headers: &HeaderMap, name: K) -> Option<&str> {
    headers.get(name).map(|v| v.to_str().unwrap())
}

fn location(res: &Res) -> Option<&str> {
    header_str(&res.headers, header::LOCATION)
}

fn set_cookies(res: &Res) -> Vec<&str> {
    res.headers
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect()
}

/// The value the one `Set-Cookie` of `res` for `name` sets.
fn cookie_value(res: &Res, name: &str) -> String {
    let prefix = format!("{name}=");
    let found: Vec<&str> = set_cookies(res)
        .into_iter()
        .filter(|c| c.starts_with(&prefix))
        .collect();
    assert_eq!(found.len(), 1, "one Set-Cookie for {name}");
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
        .unwrap_or_else(|| panic!("no {name} on the page"))
        + marker.len();
    let end = start + body[start..].find('"').expect("the value ends");
    body[start..end].to_owned()
}

/// A `GET` of `uri` on the OAuth host, with `cookie` when given.
fn get_req(uri: &str, cookie: Option<&str>) -> Request<Body> {
    let mut req = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .header(header::HOST, HOST);
    if let Some(cookie) = cookie {
        req = req.header(header::COOKIE, cookie);
    }
    req.body(Body::empty()).unwrap()
}

fn post_form(path: &str, form: &[(&str, &str)], cookie: &str) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, FORM)
        .header(header::COOKIE, cookie)
        .body(Body::from(urlencoded(form)))
        .unwrap()
}

/// A PKCE verifier, new per flow, and its S256 challenge.
struct Pkce {
    verifier: String,
    challenge: String,
}

fn pkce() -> Pkce {
    let verifier = random::token().expose().to_owned();
    let challenge = URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
    Pkce {
        verifier,
        challenge,
    }
}

/// `/oauth/auth` for `c`: its redirect URI, `signature`, `state=st-1`, and
/// PKCE with `challenge`.
fn auth_uri(c: &Client, challenge: &str) -> String {
    let id = c.id.to_string();
    let p = [
        ("response_type", "code"),
        ("client_id", id.as_str()),
        ("redirect_uri", c.redirect),
        ("scope", "signature"),
        ("state", "st-1"),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
    ];
    format!("/oauth/auth?{}", urlencoded(&p))
}

// ------------------------------------------------------- the browser flow

/// A login page: its pre-login cookie, and the pending request's ID and
/// CSRF token it carries.
struct Started {
    pre: String,
    request_id: String,
    csrf: String,
}

/// A new browser's authorization request for `c`: the login page.
async fn start(e: &Env, c: &Client, challenge: &str) -> Started {
    let res = send(e, get_req(&auth_uri(c, challenge), None)).await;
    assert_eq!(res.status, StatusCode::OK, "the login page");
    assert!(res.body.contains(LOGIN_FORM), "the login page");
    Started {
        pre: cookie_value(&res, PRE),
        request_id: hidden(&res.body, "request_id"),
        csrf: hidden(&res.body, "csrf"),
    }
}

/// Posts the login form of `s` as `who`, under the pre-login cookie of `s`.
async fn login(e: &Env, s: &Started, who: &Person) -> Res {
    let form = [
        ("request_id", s.request_id.as_str()),
        ("csrf", s.csrf.as_str()),
        ("email", who.email),
        ("password", who.password.as_str()),
    ];
    let cookie = format!("{PRE}={}", s.pre);
    send(e, post_form("/oauth/login", &form, &cookie)).await
}

/// A consent page of the session `session`: the request ID and CSRF token
/// it carries.
struct Step {
    session: String,
    request_id: String,
    csrf: String,
}

/// `res` is the consent page (no redirect, so no code), of `session`.
fn consent_page(session: String, res: &Res, what: &str) -> Step {
    assert_eq!(res.status, StatusCode::OK, "{what}");
    assert!(location(res).is_none(), "{what}: a redirect");
    assert!(
        res.body.contains(CONSENT_FORM),
        "{what}: not the consent page"
    );
    Step {
        session,
        request_id: hidden(&res.body, "request_id"),
        csrf: hidden(&res.body, "csrf"),
    }
}

/// Posts the consent form of `step` with `decision`, under its session.
async fn post_consent(e: &Env, step: &Step, decision: &str) -> Res {
    let form = [
        ("request_id", step.request_id.as_str()),
        ("csrf", step.csrf.as_str()),
        ("decision", decision),
    ];
    let cookie = format!("{SESSION}={}", step.session);
    send(e, post_form("/oauth/consent", &form, &cookie)).await
}

/// The code of a `303` to `c`'s redirect URI with `code` and `state=st-1`.
fn code_from(res: &Res, c: &Client, what: &str) -> String {
    assert_eq!(res.status, StatusCode::SEE_OTHER, "{what}");
    let loc = location(res).unwrap_or_else(|| panic!("{what}: no Location"));
    let prefix = format!("{}?code=", c.redirect);
    let rest = loc
        .strip_prefix(prefix.as_str())
        .unwrap_or_else(|| panic!("{what}: not a code for the key's redirect URI"));
    let (code, state) = rest
        .split_once("&state=")
        .unwrap_or_else(|| panic!("{what}: no state"));
    assert_eq!(state, "st-1", "{what}");
    code.to_owned()
}

/// A refused form: `status`, an error page with no redirect (so no code)
/// and no cookie.
fn assert_refused_page(res: &Res, status: StatusCode, what: &str) {
    assert_eq!(res.status, status, "{what}");
    assert!(location(res).is_none(), "{what}: a redirect");
    assert!(set_cookies(res).is_empty(), "{what}: a cookie");
    assert!(!res.body.contains("?code="), "{what}: a code on the page");
}

/// `who` signs in through a new browser for `c` and allows consent when
/// asked: the code.
async fn code_flow(e: &Env, c: &Client, who: &Person, p: &Pkce) -> String {
    let s = start(e, c, &p.challenge).await;
    let res = login(e, &s, who).await;
    if res.status == StatusCode::SEE_OTHER {
        // Consented already: the code right after the password.
        return code_from(&res, c, "the code after the password");
    }
    let step = consent_page(cookie_value(&res, SESSION), &res, "after the password");
    let res = post_consent(e, &step, "allow").await;
    code_from(&res, c, "the code after Allow")
}

// ------------------------------------------------------ the token endpoint

/// `Authorization: Basic` for `c`'s ID and secret, each form-urlencoded
/// first (RFC 6749 §2.3.1).
fn basic(c: &Client) -> String {
    let raw = format!("{}:{}", enc(&c.id.to_string()), enc(&c.secret));
    format!("Basic {}", STANDARD.encode(raw))
}

async fn post_token(e: &Env, authorization: Option<&str>, form: &[(&str, &str)]) -> Res {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/token")
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, FORM);
    if let Some(authorization) = authorization {
        req = req.header(header::AUTHORIZATION, authorization);
    }
    send(e, req.body(Body::from(urlencoded(form))).unwrap()).await
}

/// The code grant for `code`, authenticated as `c` with `redirect_uri` and
/// `verifier`.
async fn exchange(e: &Env, c: &Client, code: &str, redirect_uri: &str, verifier: &str) -> Res {
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", verifier),
    ];
    post_token(e, Some(&basic(c)), &form).await
}

/// The refresh grant for `token`, authenticated as `c`.
async fn refresh(e: &Env, c: &Client, token: &str) -> Res {
    let form = [("grant_type", "refresh_token"), ("refresh_token", token)];
    post_token(e, Some(&basic(c)), &form).await
}

/// The JWT bearer grant with `assertion`.
async fn jwt(e: &Env, assertion: &str) -> Res {
    let form = [("grant_type", JWT_GRANT), ("assertion", assertion)];
    post_token(e, None, &form).await
}

/// Valid claims for `iss` and `sub`: issued now, valid for an hour, for
/// `signature` and `impersonation`.
fn claims(iss: IntegrationKeyId, sub: UserId) -> Value {
    json!({
        "iss": iss.to_string(),
        "sub": sub.to_string(),
        "aud": HOST,
        "iat": T0,
        "exp": T0 + 3600,
        "scope": "signature impersonation",
    })
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// An RS256 assertion of `claims` signed by `pair`, with `kid` when given.
fn sign(kid: Option<Uuid>, claims: &Value, pair: &KeyPair) -> String {
    let mut header = json!({"alg": "RS256", "typ": "JWT"});
    if let Some(kid) = kid {
        header["kid"] = json!(kid.to_string());
    }
    let mut s = b64(&serde_json::to_vec(&header).unwrap());
    s.push('.');
    s.push_str(&b64(&serde_json::to_vec(claims).unwrap()));
    let mut sig = vec![0u8; pair.public_modulus_len()];
    pair.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        s.as_bytes(),
        &mut sig,
    )
    .unwrap();
    s.push('.');
    s.push_str(&b64(&sig));
    s
}

/// What a successful grant handed out.
struct Tokens {
    access: String,
    refresh: Option<String>,
    claims: AccessClaims,
}

/// A `200` grant whose access token verifies, for `user` through `c`.
async fn tokens(e: &Env, res: &Res, c: &Client, user: UserId, what: &str) -> Tokens {
    assert_eq!(res.status, StatusCode::OK, "{what}");
    let v: Value = serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{what}: not JSON"));
    let access = v["access_token"]
        .as_str()
        .unwrap_or_else(|| panic!("{what}: no access token"))
        .to_owned();
    let claims = token::verify(&e.state.token_keys, ISS, &access, t0())
        .await
        .unwrap_or_else(|_| panic!("{what}: the access token does not verify"));
    assert_eq!(claims.sub, user, "{what}");
    assert_eq!(claims.client_id, c.id, "{what}");
    Tokens {
        access,
        refresh: v["refresh_token"].as_str().map(str::to_owned),
        claims,
    }
}

/// The answer is `error` with its fixed description and nothing else (no
/// token), `no-store`, and `WWW-Authenticate` exactly when it is
/// `invalid_client`. An error body holds no secret, so it may be shown.
fn assert_error(res: &Res, error: OAuthError, what: &str) {
    assert_eq!(res.status, error.status(), "{what}");
    let v: Value = serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{what}: not JSON"));
    assert_eq!(
        v,
        json!({"error": error.code(), "error_description": error.description()}),
        "{what}"
    );
    assert_eq!(
        header_str(&res.headers, header::CACHE_CONTROL),
        Some("no-store"),
        "{what}"
    );
    let www = header_str(&res.headers, header::WWW_AUTHENTICATE);
    if error == OAuthError::InvalidClient {
        assert_eq!(www, Some(r#"Basic realm="signxline""#), "{what}");
    } else {
        assert_eq!(www, None, "{what}");
    }
}

// ------------------------------------------------------- the bearer check

fn ids(accounts: &[AccountId]) -> BTreeSet<String> {
    accounts.iter().map(ToString::to_string).collect()
}

/// A `GET` of `path` with `token` as the bearer token.
fn bearer_get(path: &str, token: &str) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(path)
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap()
}

/// The account IDs `/oauth/userinfo` lists for `token`.
async fn userinfo_accounts(e: &Env, token: &str) -> BTreeSet<String> {
    let res = send(e, bearer_get("/oauth/userinfo", token)).await;
    assert_eq!(res.status, StatusCode::OK, "userinfo");
    let v: Value = serde_json::from_str(&res.body).expect("userinfo is JSON");
    v["accounts"]
        .as_array()
        .expect("userinfo lists accounts")
        .iter()
        .map(|a| a["account_id"].as_str().expect("an account_id").to_owned())
        .collect()
}

/// The account IDs of the `Principal` of `token`.
async fn whoami_accounts(e: &Env, token: &str) -> BTreeSet<String> {
    let res = send(e, bearer_get("/whoami", token)).await;
    assert_eq!(res.status, StatusCode::OK, "whoami");
    let v: Value = serde_json::from_str(&res.body).expect("whoami is JSON");
    v["accounts"]
        .as_array()
        .expect("whoami lists accounts")
        .iter()
        .map(|a| a.as_str().expect("an account ID").to_owned())
        .collect()
}

/// The guarded route for `account` with `token`.
async fn probe_account(e: &Env, account: AccountId, token: &str) -> Res {
    let path = format!("/restapi/v2.1/accounts/{account}/probe");
    send(e, bearer_get(&path, token)).await
}

/// The guard let `user` through to `account`.
fn assert_probe_ok(res: &Res, account: AccountId, user: UserId, what: &str) {
    assert_eq!(res.status, StatusCode::OK, "{what}");
    let v: Value = serde_json::from_str(&res.body).expect("the probe answers JSON");
    assert_eq!(v["account_id"], account.to_string(), "{what}");
    assert_eq!(v["sub"], user.to_string(), "{what}");
}

/// The guard refused: `401`, an empty body and no challenge
/// (`AuthError::UserAuthenticationFailed`), as `guard_refuses_non_member`.
fn assert_guard_refused(res: &Res, what: &str) {
    assert_eq!(res.status, StatusCode::UNAUTHORIZED, "{what}");
    assert!(res.body.is_empty(), "{what}: a body");
    assert!(
        res.headers.get(header::WWW_AUTHENTICATE).is_none(),
        "{what}: a challenge"
    );
}

// ------------------------------------------------------------------ tests

#[tokio::test]
async fn jwt_assertion_of_ka_signed_with_kb_key_refused() {
    let e = env().await;
    consent(&e, e.a1.id, e.ka.id).await;
    let c = claims(e.ka.id, e.a1.id);
    // Control: signed with kA's own key, with or without its kid.
    for (kid, what) in [
        (None, "kA's key, no kid"),
        (Some(e.ka.kid), "kA's key and kid"),
    ] {
        let res = jwt(&e, &sign(kid, &c, &e.ka.pair)).await;
        tokens(&e, &res, &e.ka, e.a1.id, what).await;
    }
    // Signed with kB's key, as `jwt_key_of_other_integration_key_refused`.
    for (kid, what) in [
        (None, "kB's key, no kid"),
        (Some(e.kb.kid), "kB's key and kid"),
        (Some(e.ka.kid), "kB's key under kA's kid"),
    ] {
        let res = jwt(&e, &sign(kid, &c, &e.kb.pair)).await;
        assert_error(&res, OAuthError::InvalidGrant, what);
    }
}

#[tokio::test]
async fn code_of_a1_not_redeemable_by_kb() {
    let e = env().await;
    // Control: a1's code of kA, redeemed by kA.
    let p = pkce();
    let code = code_flow(&e, &e.ka, &e.a1, &p).await;
    let res = exchange(&e, &e.ka, &code, e.ka.redirect, &p.verifier).await;
    tokens(&e, &res, &e.ka, e.a1.id, "kA redeems a1's code").await;

    // Another code of a1 for kA, presented by kB with kB's own credentials
    // but kA's (public) redirect URI and the right verifier, so that only
    // the client differs.
    let p = pkce();
    let code = code_flow(&e, &e.ka, &e.a1, &p).await;
    let res = exchange(&e, &e.kb, &code, e.ka.redirect, &p.verifier).await;
    assert_error(&res, OAuthError::InvalidGrant, "kB presents kA's code");
    // As `code_of_other_key_refused`: burnt for its own key too.
    let res = exchange(&e, &e.ka, &code, e.ka.redirect, &p.verifier).await;
    assert_error(&res, OAuthError::InvalidGrant, "kA after kB");

    // And with kB's own redirect URI.
    let p = pkce();
    let code = code_flow(&e, &e.ka, &e.a1, &p).await;
    let res = exchange(&e, &e.kb, &code, e.kb.redirect, &p.verifier).await;
    assert_error(&res, OAuthError::InvalidGrant, "kB, its own redirect URI");
}

#[tokio::test]
async fn refresh_of_kb_not_usable_by_ka() {
    let e = env().await;
    let p = pkce();
    let code = code_flow(&e, &e.kb, &e.b1, &p).await;
    let res = exchange(&e, &e.kb, &code, e.kb.redirect, &p.verifier).await;
    let first = tokens(&e, &res, &e.kb, e.b1.id, "b1's code through kB").await;
    let r1 = first.refresh.expect("a refresh token");
    // Control: kB refreshes its own token.
    let res = refresh(&e, &e.kb, &r1).await;
    let second = tokens(&e, &res, &e.kb, e.b1.id, "kB refreshes").await;
    let r2 = second.refresh.expect("a new refresh token");

    let res = refresh(&e, &e.ka, &r2).await;
    assert_error(&res, OAuthError::InvalidGrant, "kA presents kB's token");
    // As `refresh_of_other_key_refused`: burnt, its own key gets nothing
    // either.
    let res = refresh(&e, &e.kb, &r2).await;
    assert_error(&res, OAuthError::InvalidGrant, "kB after kA");
}

#[tokio::test]
async fn consent_of_a1_not_valid_for_b1() {
    let e = env().await;
    consent(&e, e.a1.id, e.ka.id).await;
    // Control: a1's consent serves a1, in the JWT grant and in the code
    // flow, where the code comes right after the password.
    let res = jwt(&e, &sign(None, &claims(e.ka.id, e.a1.id), &e.ka.pair)).await;
    tokens(&e, &res, &e.ka, e.a1.id, "a1's JWT grant").await;
    let p = pkce();
    let s = start(&e, &e.ka, &p.challenge).await;
    let res = login(&e, &s, &e.a1).await;
    code_from(&res, &e.ka, "a1's code after the password");

    // b1 has no consent: the JWT grant is refused.
    let res = jwt(&e, &sign(None, &claims(e.ka.id, e.b1.id), &e.ka.pair)).await;
    assert_error(&res, OAuthError::ConsentRequired, "b1's JWT grant");
    // b1's code flow: the consent page after the password, no code.
    let s = start(&e, &e.ka, &p.challenge).await;
    let res = login(&e, &s, &e.b1).await;
    let step = consent_page(cookie_value(&res, SESSION), &res, "b1 after the password");
    // A new request with b1's session: the consent page again, no code.
    let cookie = format!("{SESSION}={}", step.session);
    let res = send(&e, get_req(&auth_uri(&e.ka, &p.challenge), Some(&cookie))).await;
    consent_page(step.session.clone(), &res, "b1's session, a new request");
}

#[tokio::test]
async fn session_of_a1_not_usable_after_logout() {
    let e = env().await;
    let p = pkce();
    let uri = auth_uri(&e.ka, &p.challenge);
    let s = start(&e, &e.ka, &p.challenge).await;
    let res = login(&e, &s, &e.a1).await;
    let old = consent_page(cookie_value(&res, SESSION), &res, "a1 after the password");
    let cookie = format!("{SESSION}={}", old.session);

    // Control: the live session goes on without a password. A new request
    // shows the consent page under it, its token with it allows, and then a
    // further request gets its code at once.
    let res = send(&e, get_req(&uri, Some(&cookie))).await;
    let next = consent_page(old.session.clone(), &res, "a new request with the session");
    let res = post_consent(&e, &next, "allow").await;
    code_from(&res, &e.ka, "Allow with the session");
    let res = send(&e, get_req(&uri, Some(&cookie))).await;
    code_from(&res, &e.ka, "a further request with the session");

    let res = send(&e, get_req("/logout", Some(&cookie))).await;
    assert_eq!(res.status, StatusCode::OK, "logout");
    let deleted = format!("{SESSION}=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax");
    assert!(
        set_cookies(&res) == [deleted.as_str()],
        "logout deletes the session cookie, and sets no other"
    );

    // The old cookie: the login page again, under a new pre-login cookie;
    // no consent page, no redirect, no code.
    let res = send(&e, get_req(&uri, Some(&cookie))).await;
    assert_eq!(res.status, StatusCode::OK, "the old cookie");
    assert!(location(&res).is_none(), "the old cookie: a redirect");
    assert!(
        res.body.contains(LOGIN_FORM),
        "the old cookie: no login page"
    );
    assert!(!res.body.contains(CONSENT_FORM), "the old cookie: consent");
    assert!(
        !cookie_value(&res, PRE).is_empty(),
        "a new pre-login cookie"
    );
    // The old CSRF token with the old cookie, for the request still
    // pending from before the logout: refused, as a deleted session is in
    // `steps_need_their_session_and_request`.
    for decision in ["allow", "deny"] {
        let res = post_consent(&e, &old, decision).await;
        assert_refused_page(&res, StatusCode::BAD_REQUEST, decision);
        assert!(res.body.contains(EXPIRED), "{decision}");
    }
}

#[tokio::test]
async fn pending_request_of_one_session_not_usable_in_another() {
    let e = env().await;
    let p = pkce();
    // Browsers X and Y, each with its own pending request, pre-login
    // cookie and CSRF token.
    let x = start(&e, &e.ka, &p.challenge).await;
    let y = start(&e, &e.ka, &p.challenge).await;
    let pre_y = format!("{PRE}={}", y.pre);
    let creds = [("email", e.b1.email), ("password", e.b1.password.as_str())];

    // Before the password, as in `csrf_refused`. Y's cookie and token with
    // X's request: the request is not found.
    let mut form = vec![
        ("request_id", x.request_id.as_str()),
        ("csrf", y.csrf.as_str()),
    ];
    form.extend(creds);
    let res = send(&e, post_form("/oauth/login", &form, &pre_y)).await;
    assert_refused_page(&res, StatusCode::BAD_REQUEST, "Y posts X's request");
    assert!(res.body.contains(EXPIRED), "Y posts X's request");
    // X's token under Y's cookie: the token is refused.
    let mut form = vec![
        ("request_id", x.request_id.as_str()),
        ("csrf", x.csrf.as_str()),
    ];
    form.extend(creds);
    let res = send(&e, post_form("/oauth/login", &form, &pre_y)).await;
    assert_refused_page(&res, StatusCode::FORBIDDEN, "X's token under Y's cookie");

    // After the password: X signed in as a1, Y as b1, each at its consent
    // page.
    let res = login(&e, &x, &e.a1).await;
    let xs = consent_page(cookie_value(&res, SESSION), &res, "X after the password");
    let res = login(&e, &y, &e.b1).await;
    let ys = consent_page(cookie_value(&res, SESSION), &res, "Y after the password");
    let session_y = format!("{SESSION}={}", ys.session);
    // As in `steps_need_their_session_and_request`: Y's session and token
    // with X's request, the request is not found.
    let form = [
        ("request_id", xs.request_id.as_str()),
        ("csrf", ys.csrf.as_str()),
        ("decision", "allow"),
    ];
    let res = send(&e, post_form("/oauth/consent", &form, &session_y)).await;
    assert_refused_page(&res, StatusCode::BAD_REQUEST, "Y allows X's request");
    assert!(res.body.contains(EXPIRED), "Y allows X's request");
    // X's token under Y's session: the token is refused.
    let form = [
        ("request_id", xs.request_id.as_str()),
        ("csrf", xs.csrf.as_str()),
        ("decision", "allow"),
    ];
    let res = send(&e, post_form("/oauth/consent", &form, &session_y)).await;
    assert_refused_page(&res, StatusCode::FORBIDDEN, "X's token under Y's session");

    // Control: X finishes its own request, and the code is a1's; Y
    // finishes its own.
    let res = post_consent(&e, &xs, "allow").await;
    let code = code_from(&res, &e.ka, "X allows");
    let res = exchange(&e, &e.ka, &code, e.ka.redirect, &p.verifier).await;
    tokens(&e, &res, &e.ka, e.a1.id, "X's code").await;
    let res = post_consent(&e, &ys, "allow").await;
    code_from(&res, &e.ka, "Y allows");
}

#[tokio::test]
async fn token_of_b1_via_ka_reaches_b_only() {
    let e = env().await;
    // b1 consents to kA, a key of A, and gets a token through it.
    let p = pkce();
    let code = code_flow(&e, &e.ka, &e.b1, &p).await;
    let res = exchange(&e, &e.ka, &code, e.ka.redirect, &p.verifier).await;
    let t = tokens(&e, &res, &e.ka, e.b1.id, "b1's code through kA").await;
    assert_eq!(t.claims.accounts, vec![e.b], "the token's accounts");

    assert_eq!(userinfo_accounts(&e, &t.access).await, ids(&[e.b]));
    assert_eq!(whoami_accounts(&e, &t.access).await, ids(&[e.b]));
    let res = probe_account(&e, e.b, &t.access).await;
    assert_probe_ok(&res, e.b, e.b1.id, "b1 on B");
    let res = probe_account(&e, e.a, &t.access).await;
    assert_guard_refused(&res, "b1 on A, through A's key");
}

#[tokio::test]
async fn guard_refuses_a1_on_b_route() {
    let e = env().await;
    consent(&e, e.a1.id, e.ka.id).await;
    let res = jwt(&e, &sign(None, &claims(e.ka.id, e.a1.id), &e.ka.pair)).await;
    let t = tokens(&e, &res, &e.ka, e.a1.id, "a1's JWT grant").await;

    let res = probe_account(&e, e.a, &t.access).await;
    assert_probe_ok(&res, e.a, e.a1.id, "a1 on A");
    let res = probe_account(&e, e.b, &t.access).await;
    assert_guard_refused(&res, "a1 on B");
    assert_eq!(whoami_accounts(&e, &t.access).await, ids(&[e.a]));
    assert_eq!(userinfo_accounts(&e, &t.access).await, ids(&[e.a]));
}

#[tokio::test]
async fn ab_reaches_both() {
    let e = env().await;
    consent(&e, e.ab.id, e.ka.id).await;
    let res = jwt(&e, &sign(None, &claims(e.ka.id, e.ab.id), &e.ka.pair)).await;
    let t = tokens(&e, &res, &e.ka, e.ab.id, "ab's JWT grant").await;

    for (account, what) in [(e.a, "ab on A"), (e.b, "ab on B")] {
        let res = probe_account(&e, account, &t.access).await;
        assert_probe_ok(&res, account, e.ab.id, what);
    }
    assert_eq!(userinfo_accounts(&e, &t.access).await, ids(&[e.a, e.b]));
    assert_eq!(whoami_accounts(&e, &t.access).await, ids(&[e.a, e.b]));
}

// ------------------------------------------------- every REST operation

/// `GET /envelopes` with a date before every envelope of the suite.
const LIST_ALL: &str = "/envelopes?from_date=2000-01-01";

/// [`env`]'s accounts and keys, its people with their roles set, and two
/// more members of A: `a2`, a sender who is not the sender of A's
/// envelopes, and `admin_a`, an admin. a1 and b1 are senders, and the
/// senders of A's and B's envelopes. Served as [`env`] serves the OAuth
/// router, merged with the REST router (`signxline_api::router`) on the
/// same fixed-clock OAuth state, as `server::router` merges them.
struct ApiEnv {
    e: Env,
    a2: Person,
    admin_a: Person,
}

/// An active user with a new password, a member of each of `members`
/// (`true`: the default account) with its role.
async fn add_person_as(
    app: &App,
    email: &'static str,
    members: &[(AccountId, bool, Role)],
) -> Person {
    let password = random::token().expose().to_owned();
    let user = User {
        id: UserId::new(),
        email: email.to_owned(),
        name: "Test User".to_owned(),
        password_hash: Some(hash_password(&Secret(password.clone())).unwrap()),
        status: UserStatus::Active,
        created_at: t0(),
    };
    let mut tx = app.store.begin().await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    for (account, is_default, role) in members {
        tx.upsert_membership(&Membership {
            user_id: user.id,
            account_id: *account,
            is_default: *is_default,
            role: *role,
        })
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    Person {
        id: user.id,
        email,
        password,
    }
}

/// The app's OAuth state as [`env`] makes it, the REST state on it, and
/// the OAuth and REST routers merged, from one client address. Then the
/// accounts, keys and people.
async fn api_env() -> ApiEnv {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let clock: Arc<dyn Clock> = Arc::new(FixedClock::new(t0()));
    let mut state = oauth_state(&app);
    assert!(
        state.dev_http,
        "the common config is dev mode over plain HTTP"
    );
    assert_eq!(state.hosts.oauth.first().map(String::as_str), Some(HOST));
    assert!(
        state.hosts.rest.iter().any(|h| h == HOST),
        "the common config serves the REST routes on {HOST}"
    );
    state.token_keys = TokenKeys::new(app.store.clone(), app.keys.clone(), clock.clone());
    state.clock = clock.clone();
    assert!(
        TokenKeys::ensure_first(&*app.store, &app.keys, &*clock)
            .await
            .unwrap()
    );
    let state = Arc::new(state);
    let api = Arc::new(ApiState::new(
        state.clone(),
        app.store.clone(),
        app.blobs.clone(),
        app.config.api,
        app.config.connect,
    ));
    let peer = SocketAddr::from(([192, 0, 2, 1], 40000));
    let http = signxline_oauth::router(state.clone())
        .merge(signxline_api::router(api))
        .layer(MockConnectInfo(peer));

    let a = add_account(&app, "Account A").await;
    let b = add_account(&app, "Account B").await;
    let ka = add_client(&app, a, REDIRECT_A).await;
    let kb = add_client(&app, b, REDIRECT_B).await;
    let a1 = add_person_as(&app, "a1@example.test", &[(a, true, Role::Sender)]).await;
    let a2 = add_person_as(&app, "a2@example.test", &[(a, true, Role::Sender)]).await;
    let admin_a = add_person_as(&app, "admin-a@example.test", &[(a, true, Role::Admin)]).await;
    let b1 = add_person_as(&app, "b1@example.test", &[(b, true, Role::Sender)]).await;
    // Not used here; `Env` holds one.
    let ab = add_person(&app, "ab@example.test", &[(a, true), (b, false)]).await;
    ApiEnv {
        e: Env {
            _dir: dir,
            _app: app,
            state,
            http,
            a,
            b,
            ka,
            kb,
            a1,
            b1,
            ab,
        },
        a2,
        admin_a,
    }
}

/// The access tokens of the suite, each from a JWT grant through the key of
/// the person's account, after the person's consent.
struct ApiTokens {
    a1: String,
    a2: String,
    admin_a: String,
    b1: String,
    /// a1's, for `impersonation` alone: no `signature`.
    no_signature: String,
}

/// `who`'s JWT grant through `c` for `scope`.
async fn grant(e: &Env, c: &Client, who: UserId, scope: &str, what: &str) -> Tokens {
    let mut asserted = claims(c.id, who);
    asserted["scope"] = json!(scope);
    let res = jwt(e, &sign(None, &asserted, &c.pair)).await;
    tokens(e, &res, c, who, what).await
}

async fn api_tokens(x: &ApiEnv) -> ApiTokens {
    let e = &x.e;
    for who in [e.a1.id, x.a2.id, x.admin_a.id] {
        consent(e, who, e.ka.id).await;
    }
    consent(e, e.b1.id, e.kb.id).await;
    let both = "signature impersonation";
    let no_signature = grant(
        e,
        &e.ka,
        e.a1.id,
        "impersonation",
        "a1, impersonation alone",
    )
    .await;
    assert_eq!(
        no_signature.claims.scope, "impersonation",
        "the token without signature"
    );
    ApiTokens {
        a1: grant(e, &e.ka, e.a1.id, both, "a1").await.access,
        a2: grant(e, &e.ka, x.a2.id, both, "a2").await.access,
        admin_a: grant(e, &e.ka, x.admin_a.id, both, "admin_a").await.access,
        b1: grant(e, &e.kb, e.b1.id, both, "b1").await.access,
        no_signature: no_signature.access,
    }
}

/// `len` bytes that start with the PDF header, as the API tests' `pdf`.
fn pdf(len: usize) -> Vec<u8> {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    bytes.resize(len, b'x');
    bytes
}

/// A document of a definition, `doc{id}.pdf`, with its content inline.
fn inline_doc(id: u32, bytes: &[u8]) -> Value {
    json!({
        "documentId": id.to_string(),
        "name": format!("doc{id}.pdf"),
        "documentBase64": STANDARD.encode(bytes),
    })
}

/// A recipient of a definition, in routing order `order`.
fn person(id: u32, order: u32) -> Value {
    json!({
        "recipientId": id.to_string(),
        "name": format!("Person {id}"),
        "email": format!("person{id}@example.test"),
        "routingOrder": order.to_string(),
    })
}

/// A draft with the document 1, the signer 1 and the text custom field 5,
/// so that every child ID the paths name exists.
fn draft_definition() -> Value {
    json!({
        "status": "created",
        "emailSubject": "Isolation",
        "documents": [inline_doc(1, &pdf(100))],
        "recipients": {"signers": [person(1, 1)]},
        "customFields": {
            "textCustomFields": [{"fieldId": "5", "name": "A", "value": "a"}],
        },
    })
}

/// `ACCOUNT_PREFIX` with `account` in it, then `rest`.
fn rest_path(account: AccountId, rest: &str) -> String {
    let prefix = ACCOUNT_PREFIX.replace("{accountId}", &account.to_string());
    format!("{prefix}{rest}")
}

/// A request to `uri` on the REST host with the bearer `token`, and `body`
/// as `(content type, bytes)` when given.
fn rest_req(
    method: Method,
    uri: &str,
    token: &str,
    body: Option<(&str, Vec<u8>)>,
) -> Request<Body> {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    match body {
        Some((content_type, bytes)) => req
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(bytes)),
        None => req.body(Body::empty()),
    }
    .unwrap()
}

/// A new draft of [`draft_definition`] in `account`, created by the owner of
/// `token`: its ID.
async fn create_draft(e: &Env, account: AccountId, token: &str) -> String {
    let body = serde_json::to_vec(&draft_definition()).unwrap();
    let uri = rest_path(account, "/envelopes");
    let req = rest_req(Method::POST, &uri, token, Some(("application/json", body)));
    let res = send(e, req).await;
    assert_eq!(res.status, StatusCode::CREATED, "a draft in {account}");
    let v: Value = serde_json::from_str(&res.body).expect("the summary is JSON");
    v["envelopeId"]
        .as_str()
        .expect("the summary has an envelopeId")
        .to_owned()
}

/// `GET rest` on `account`'s path with `token`, which must answer `200`: the
/// body.
async fn read_ok(e: &Env, account: AccountId, rest: &str, token: &str) -> String {
    let res = send(e, bearer_get(&rest_path(account, rest), token)).await;
    assert_eq!(res.status, StatusCode::OK, "GET {rest}");
    res.body
}

/// The REST error `error`: its status and its `errorCode`, as `error.rs`
/// answers it.
fn assert_api_error(res: &Res, error: &ApiError, what: &str) {
    assert_eq!(res.status, error.status(), "{what}");
    let v: Value = serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{what}: not JSON"));
    assert_eq!(v["errorCode"].as_str(), Some(error.code()), "{what}");
}

fn assert_success(res: &Res, what: &str) {
    assert!(res.status.is_success(), "{what}: {}", res.status);
}

/// What an operation is refused for and succeeds with, beyond the two
/// refusals every operation has (another account's path, a token without
/// `signature`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// An account-level read: every member of the account succeeds.
    AccountRead,
    /// The disclosure write and everything of Connect: an admin only, others
    /// get `USER_LACKS_PERMISSIONS`.
    AdminOnly,
    /// The create: no envelope in the path or the body.
    Create,
    /// An operation on the one envelope its path names: another account's,
    /// or another sender's for a non-admin, does not exist.
    Envelope,
    /// A list that answers `200` and leaves out an envelope the caller may
    /// not see, named in its query, its body or its folder.
    Filtered,
    /// The move, which names its envelopes in its body: one the caller may
    /// not see does not exist, and nothing moves.
    Move,
}

/// What an operation's request carries beyond its path.
enum Payload {
    Empty,
    /// JSON, made from the ID of the envelope the call is about.
    Json(fn(&str) -> Value),
    /// A PDF, as `application/pdf`, as the API tests' `put_binary` sends it.
    Pdf,
}

/// How the suite calls one operation.
struct Case {
    method: Method,
    /// The path under `ACCOUNT_PREFIX`, as the operation's row of `ROUTES`
    /// has it.
    template: &'static str,
    /// What `{folderId}` is.
    folder: &'static str,
    /// The query after the path.
    query: &'static str,
    payload: Payload,
    kind: Kind,
}

impl Case {
    fn new(method: Method, template: &'static str, kind: Kind) -> Case {
        Case {
            method,
            template,
            folder: "",
            query: "",
            payload: Payload::Empty,
            kind,
        }
    }

    fn body(self, make: fn(&str) -> Value) -> Case {
        Case {
            payload: Payload::Json(make),
            ..self
        }
    }

    fn pdf(self) -> Case {
        Case {
            payload: Payload::Pdf,
            ..self
        }
    }

    fn query(self, query: &'static str) -> Case {
        Case { query, ..self }
    }

    fn folder(self, folder: &'static str) -> Case {
        Case { folder, ..self }
    }
}

/// The case of each operation. No `_` arm: an operation without a case does
/// not compile.
fn case(op: Operation) -> Case {
    use Kind::{AccountRead, AdminOnly, Create, Envelope, Filtered, Move};
    match op {
        Operation::AccountsGetAccount => Case::new(Method::GET, "", AccountRead),
        Operation::ConsumerDisclosureGetConsumerDisclosure => {
            Case::new(Method::GET, "/consumer_disclosure", AccountRead)
        }
        Operation::ConsumerDisclosureGetConsumerDisclosureLangCode => {
            Case::new(Method::GET, "/consumer_disclosure/{langCode}", AccountRead)
        }
        Operation::ConsumerDisclosurePutConsumerDisclosure => {
            Case::new(Method::PUT, "/consumer_disclosure/{langCode}", AdminOnly)
                .body(|_: &str| json!({"companyName": "Isolation Co"}))
        }
        Operation::EnvelopesGetEnvelopes => {
            Case::new(Method::GET, "/envelopes", Filtered).query("?from_date=2000-01-01")
        }
        Operation::EnvelopesPostEnvelopes => {
            Case::new(Method::POST, "/envelopes", Create).body(|_: &str| draft_definition())
        }
        Operation::EnvelopesPutStatus => Case::new(Method::PUT, "/envelopes/status", Filtered)
            .query("?envelope_ids=request_body")
            .body(|id: &str| json!({"envelopeIds": [id]})),
        Operation::EnvelopesGetEnvelope => {
            Case::new(Method::GET, "/envelopes/{envelopeId}", Envelope)
        }
        Operation::EnvelopesPutEnvelope => {
            Case::new(Method::PUT, "/envelopes/{envelopeId}", Envelope)
                .body(|_: &str| json!({"emailSubject": "Changed"}))
        }
        Operation::AuditEventsGetAuditEvents => Case::new(
            Method::GET,
            "/envelopes/{envelopeId}/audit_events",
            Envelope,
        ),
        Operation::CustomFieldsDeleteCustomFields => Case::new(
            Method::DELETE,
            "/envelopes/{envelopeId}/custom_fields",
            Envelope,
        )
        .body(|_: &str| json!({"textCustomFields": [{"fieldId": "5"}]})),
        Operation::CustomFieldsGetCustomFields => Case::new(
            Method::GET,
            "/envelopes/{envelopeId}/custom_fields",
            Envelope,
        ),
        Operation::CustomFieldsPostCustomFields => Case::new(
            Method::POST,
            "/envelopes/{envelopeId}/custom_fields",
            Envelope,
        )
        .body(|_: &str| json!({"textCustomFields": [{"name": "B"}]})),
        Operation::CustomFieldsPutCustomFields => Case::new(
            Method::PUT,
            "/envelopes/{envelopeId}/custom_fields",
            Envelope,
        )
        .body(|_: &str| json!({"textCustomFields": [{"fieldId": "5", "value": "new"}]})),
        Operation::DocumentsDeleteDocuments => Case::new(
            Method::DELETE,
            "/envelopes/{envelopeId}/documents",
            Envelope,
        )
        .body(|_: &str| json!({"documents": [{"documentId": "1"}]})),
        Operation::DocumentsGetDocuments => {
            Case::new(Method::GET, "/envelopes/{envelopeId}/documents", Envelope)
        }
        Operation::DocumentsPutDocuments => {
            Case::new(Method::PUT, "/envelopes/{envelopeId}/documents", Envelope)
                .body(|_: &str| json!({"documents": [inline_doc(2, &pdf(20))]}))
        }
        Operation::DocumentsGetDocument => Case::new(
            Method::GET,
            "/envelopes/{envelopeId}/documents/{documentId}",
            Envelope,
        ),
        Operation::DocumentsPutDocument => Case::new(
            Method::PUT,
            "/envelopes/{envelopeId}/documents/{documentId}",
            Envelope,
        )
        .pdf(),
        Operation::RecipientsDeleteRecipients => Case::new(
            Method::DELETE,
            "/envelopes/{envelopeId}/recipients",
            Envelope,
        )
        .body(|_: &str| json!({"signers": [{"recipientId": "1"}]})),
        Operation::RecipientsGetRecipients => {
            Case::new(Method::GET, "/envelopes/{envelopeId}/recipients", Envelope)
        }
        Operation::RecipientsPostRecipients => {
            Case::new(Method::POST, "/envelopes/{envelopeId}/recipients", Envelope)
                .body(|_: &str| json!({"signers": [person(2, 1)]}))
        }
        Operation::RecipientsPutRecipients => {
            Case::new(Method::PUT, "/envelopes/{envelopeId}/recipients", Envelope)
                .body(|_: &str| json!({"signers": [{"recipientId": "1", "name": "New"}]}))
        }
        Operation::RecipientsDeleteRecipient => Case::new(
            Method::DELETE,
            "/envelopes/{envelopeId}/recipients/{recipientId}",
            Envelope,
        ),
        Operation::ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientId => Case::new(
            Method::GET,
            "/envelopes/{envelopeId}/recipients/{recipientId}/consumer_disclosure",
            Envelope,
        ),
        Operation::ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientIdLangCode => {
            Case::new(
                Method::GET,
                "/envelopes/{envelopeId}/recipients/{recipientId}/consumer_disclosure/{langCode}",
                Envelope,
            )
        }
        Operation::FoldersGetFolders => Case::new(Method::GET, "/folders", AccountRead),
        Operation::FoldersGetFolderItems => {
            Case::new(Method::GET, "/folders/{folderId}", Filtered).folder("draft")
        }
        Operation::FoldersPutFolderById => Case::new(Method::PUT, "/folders/{folderId}", Move)
            .folder("recyclebin")
            .body(|id: &str| json!({"envelopeIds": [id]})),
        Operation::ConnectGetConnectConfigs => Case::new(Method::GET, "/connect", AdminOnly),
        Operation::ConnectPostConnectConfiguration => {
            Case::new(Method::POST, "/connect", AdminOnly).body(|_: &str| {
                json!({
                    "configurationType": "custom",
                    "name": "New",
                    "urlToPublishTo": "https://hooks.example.test/",
                    "allUsers": "true",
                    "eventData": {"version": "restv2.1"},
                })
            })
        }
        Operation::ConnectPutConnectConfiguration => Case::new(Method::PUT, "/connect", AdminOnly)
            .body(|_: &str| json!({"connectId": "1", "name": "Changed"})),
        Operation::ConnectGetConnectConfig => {
            Case::new(Method::GET, "/connect/{connectId}", AdminOnly)
        }
        Operation::ConnectDeleteConnectConfig => {
            Case::new(Method::DELETE, "/connect/{connectId}", AdminOnly)
        }
        Operation::ConnectHmacGetConnectSecret => {
            Case::new(Method::GET, "/connect/secret", AdminOnly)
        }
        Operation::ConnectHmacCreateConnectSecret => {
            Case::new(Method::POST, "/connect/secret", AdminOnly)
        }
        Operation::ConnectHmacDeleteConnectSecret => {
            Case::new(Method::DELETE, "/connect/secret/{keyId}", AdminOnly)
        }
    }
}

/// `c`'s path about the envelope `envelope`: document 1, recipient 1,
/// language `en` and `c`'s folder, then `c`'s query.
fn fill(c: &Case, envelope: &str) -> String {
    let path = c
        .template
        .replace("{envelopeId}", envelope)
        .replace("{documentId}", "1")
        .replace("{recipientId}", "1")
        .replace("{langCode}", "en")
        .replace("{connectId}", "1")
        .replace("{keyId}", "1")
        .replace("{folderId}", c.folder);
    format!("{path}{}", c.query)
}

/// `c`'s request on `account`'s path, about the envelope `envelope`, with
/// the bearer `token`.
async fn call(e: &Env, c: &Case, account: AccountId, envelope: &str, token: &str) -> Res {
    let uri = rest_path(account, &fill(c, envelope));
    let body = match &c.payload {
        Payload::Empty => None,
        Payload::Json(make) => Some((
            "application/json",
            serde_json::to_vec(&make(envelope)).unwrap(),
        )),
        Payload::Pdf => Some(("application/pdf", pdf(20))),
    };
    send(e, rest_req(c.method.clone(), &uri, token, body)).await
}

/// What a refusal must leave as it was, each with its name: the two
/// envelopes and their audit events as their senders read them, the
/// envelopes each account lists, each account's disclosure, and its Connect
/// configurations and keys as the store has them.
async fn snapshot(e: &Env, t: &ApiTokens, ea: &str, eb: &str) -> Vec<(&'static str, String)> {
    let connect_a = connect_state(e, e.a).await;
    let connect_b = connect_state(e, e.b).await;
    vec![
        (
            "ea's audit events",
            read_ok(e, e.a, &format!("/envelopes/{ea}/audit_events"), &t.a1).await,
        ),
        (
            "eb's audit events",
            read_ok(e, e.b, &format!("/envelopes/{eb}/audit_events"), &t.b1).await,
        ),
        (
            "ea",
            read_ok(e, e.a, &format!("/envelopes/{ea}"), &t.a1).await,
        ),
        (
            "eb",
            read_ok(e, e.b, &format!("/envelopes/{eb}"), &t.b1).await,
        ),
        ("A's envelopes", read_ok(e, e.a, LIST_ALL, &t.admin_a).await),
        ("B's envelopes", read_ok(e, e.b, LIST_ALL, &t.b1).await),
        (
            "A's disclosure",
            read_ok(e, e.a, "/consumer_disclosure/en", &t.a1).await,
        ),
        (
            "B's disclosure",
            read_ok(e, e.b, "/consumer_disclosure/en", &t.b1).await,
        ),
        ("A's Connect state", connect_a),
        ("B's Connect state", connect_b),
    ]
}

/// The account's Connect configurations and keys.
async fn connect_state(e: &Env, account: AccountId) -> String {
    let mut tx = e._app.store.begin().await.unwrap();
    let configs = tx.connect_configs(account).await.unwrap();
    let configs: Vec<_> = configs
        .iter()
        .map(|c| (c.connect_id, &c.name, c.enabled, &c.users, &c.settings))
        .collect();
    let keys: Vec<_> = tx.hmac_keys(account).await.unwrap();
    let keys: Vec<_> = keys.iter().map(|k| k.id).collect();
    format!("{configs:?} {keys:?}")
}

/// The Connect configuration 1 and one HMAC key, which the Connect cases
/// name. The delete is the last to use the configuration (`ROUTES` order).
async fn seed_connect(app: &App, account: AccountId) {
    let mut tx = app.store.begin().await.unwrap();
    let config = ConnectConfigRow {
        account_id: account,
        connect_id: 0,
        name: "Seeded".to_owned(),
        enabled: true,
        users: UserFilter {
            all: true,
            ..UserFilter::default()
        },
        settings: serde_json::to_value(Settings {
            url: "https://hooks.example.test/".to_owned(),
            events: vec![],
            include_data: vec![],
            include_documents: false,
            include_certificate: false,
            include_void_reason: false,
            include_hmac: false,
            requires_acknowledgement: true,
        })
        .unwrap(),
        generation: 1,
        created_at: t0(),
        updated_at: t0(),
    };
    assert_eq!(
        tx.insert_connect_config(&config, 20).await.unwrap(),
        Some(1)
    );
    let id = Uuid::new_v4();
    let key = HmacKeyRow {
        id,
        account_id: account,
        secret: app
            .keys
            .seal_secret(SecretPurpose::ConnectHmac, &id.to_string(), b"seeded"),
        prefix: "seed".to_owned(),
        created_at: t0(),
    };
    assert!(tx.insert_hmac_key(&key, 2).await.unwrap());
    tx.commit().await.unwrap();
}

/// One operation: a fresh draft `ea` in A by a1 and `eb` in B by b1; the
/// refusals, which change nothing; then the same calls with the right
/// tokens, which succeed. A success that spends what a refusal needs (a
/// delete, a move) comes after every refusal.
async fn check_operation(x: &ApiEnv, t: &ApiTokens, op: Operation, c: &Case) {
    let e = &x.e;
    let name = op.operation_id();
    let ea = create_draft(e, e.a, &t.a1).await;
    let eb = create_draft(e, e.b, &t.b1).await;
    let before = snapshot(e, t, &ea, &eb).await;

    // Refusals. Another account's path, with that account's envelope.
    for (token, who) in [(&t.a1, "a1"), (&t.admin_a, "admin_a")] {
        let res = call(e, c, e.b, &eb, token).await;
        let what = format!("{name}: {who} on B's path");
        assert_api_error(&res, &ApiError::UserAuthenticationFailed, &what);
    }
    // A token without `signature`, as `token_without_signature_is_401`.
    let res = call(e, c, e.a, &ea, &t.no_signature).await;
    let what = format!("{name}: a token without signature on A's path");
    assert_api_error(&res, &ApiError::UserAuthenticationFailed, &what);
    assert!(
        res.headers.get(header::WWW_AUTHENTICATE).is_none(),
        "{what}: a challenge"
    );
    // The caller's own path with an envelope it may not see.
    // An admin of A sees every envelope of A, and still none of B's.
    let hidden = [
        (&t.a1, &eb, "a1 on eb"),
        (&t.admin_a, &eb, "admin_a on eb"),
        (&t.a2, &ea, "a2 on ea"),
    ];
    match c.kind {
        Kind::Envelope | Kind::Move => {
            for (token, envelope, who) in hidden {
                let res = call(e, c, e.a, envelope, token).await;
                let what = format!("{name}: {who}");
                assert_api_error(&res, &ApiError::EnvelopeDoesNotExist, &what);
            }
            if c.kind == Kind::Move {
                // Each still in its folder, as its sender reads it.
                for (account, envelope, token, which) in
                    [(e.a, &ea, &t.a1, "ea"), (e.b, &eb, &t.b1, "eb")]
                {
                    let draft = read_ok(e, account, "/folders/draft", token).await;
                    assert!(
                        draft.contains(envelope.as_str()),
                        "{name}: {which} left its folder"
                    );
                }
            }
        }
        Kind::Filtered => {
            for (token, envelope, who) in hidden {
                let res = call(e, c, e.a, envelope, token).await;
                let what = format!("{name}: {who}");
                assert_eq!(res.status, StatusCode::OK, "{what}");
                assert!(
                    !res.body.contains(envelope.as_str()),
                    "{what}: the envelope is in the answer"
                );
            }
        }
        Kind::AdminOnly => {
            let res = call(e, c, e.a, &ea, &t.a2).await;
            let what = format!("{name}: a2, not an admin");
            assert_api_error(&res, &ApiError::UserLacksPermissions, &what);
        }
        Kind::AccountRead | Kind::Create => {}
    }
    let after = snapshot(e, t, &ea, &eb).await;
    for ((what, was), (_, now)) in before.iter().zip(&after) {
        assert!(was == now, "{name}: the refusals changed {what}");
    }

    // The same calls with the right tokens.
    match c.kind {
        Kind::Envelope | Kind::Filtered | Kind::Move => {
            for (account, envelope, token, who) in
                [(e.a, &ea, &t.a1, "a1 on ea"), (e.b, &eb, &t.b1, "b1 on eb")]
            {
                let res = call(e, c, account, envelope, token).await;
                let what = format!("{name}: {who}");
                assert_success(&res, &what);
                if c.kind != Kind::Envelope {
                    assert!(
                        res.body.contains(envelope.as_str()),
                        "{what}: the envelope is not in the answer"
                    );
                }
            }
        }
        Kind::AccountRead => {
            for (token, who) in [(&t.a1, "a1"), (&t.a2, "a2"), (&t.admin_a, "admin_a")] {
                let res = call(e, c, e.a, &ea, token).await;
                assert_success(&res, &format!("{name}: {who}"));
            }
        }
        Kind::AdminOnly => {
            let res = call(e, c, e.a, &ea, &t.admin_a).await;
            assert_success(&res, &format!("{name}: admin_a"));
        }
        Kind::Create => {
            let res = call(e, c, e.a, &ea, &t.a1).await;
            assert_success(&res, &format!("{name}: a1 on A"));
        }
    }
}

#[tokio::test]
async fn every_api_operation_isolated() {
    let x = api_env().await;
    let t = api_tokens(&x).await;
    for account in [x.e.a, x.e.b] {
        seed_connect(&x.e._app, account).await;
    }
    let mut seen = HashSet::new();
    for (method, template, op) in ROUTES {
        let name = op.operation_id();
        let c = case(*op);
        assert_eq!(c.method, *method, "{name}: the case's method");
        assert_eq!(c.template, *template, "{name}: the case's path");
        assert!(seen.insert(*op), "{name}: a second row");
        check_operation(&x, &t, *op, &c).await;
    }
    assert_eq!(seen.len(), ROUTES.len(), "the operations covered");
}
