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

mod common;

use std::collections::BTreeSet;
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
use signxline_core::{AccountId, IntegrationKeyId, Secret, UserId};
use signxline_oauth::password::hash_password;
use signxline_oauth::{
    AccessClaims, AccountGuard, Clock, FixedClock, OAuthError, OAuthState, Principal, TokenKeys,
    random, token,
};
use signxline_store::{Account, IntegrationKey, Membership, Role, RsaPublicKey, User, UserStatus};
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
