//! The authorization endpoint, the pending request, password login, the
//! TOTP step, consent and the code (Plan 1.2 Tasks 10 and 11; spec §7.3),
//! and logout (Task 13; spec §7.5).
//! The store is a throwaway SQLite file, and every key, user, password,
//! TOTP secret and cookie is made by the test.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use serde_json::json;
use signxline_core::totp::{totp_code, totp_step};
use signxline_core::{
    AccountId, IntegrationKeyId, KeyRing, MasterKey, Secret, SecretPurpose, UserId,
};
use signxline_oauth::password::hash_password;
use signxline_oauth::random;
use signxline_oauth::{
    Clock, FixedClock, HostsConfig, Limiter, LimitsConfig, OAuthState, ScopeLog, TokenKeys, router,
};
use signxline_store::sqlite::SqliteStore;
use signxline_store::{
    Account, AuthCode, CodeUse, IntegrationKey, LoginSession, Store, User, UserStatus,
};
use time::{Duration, OffsetDateTime};
use tower::ServiceExt;
use uuid::Uuid;

const OAUTH_HOST: &str = "auth.example";
const REST_HOST: &str = "api.example";
const FORM: &str = "application/x-www-form-urlencoded";
const REDIRECT: &str = "https://app.example.test/cb";
const EMAIL: &str = "ada@example.test";
/// A throwaway password, made up for these tests.
const PASSWORD: &str = "correct horse battery staple";
const WRONG: &str = "not the password";
/// A well-formed S256 challenge (RFC 7636 appendix B).
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
/// The one message of every failed sign-in.
const FAILED: &str = "The email address or password is not correct.";
/// The policy of the error pages: forms post to this server only.
const CSP_SELF: &str = "default-src 'none'; style-src 'self'; form-action 'self'; \
                        frame-ancestors 'none'; base-uri 'none'";
/// The form of the TOTP page.
const TOTP_FORM: &str = "<form method=\"post\" action=\"/oauth/login/totp\">";
/// The form of the consent page.
const CONSENT_FORM: &str = "<form method=\"post\" action=\"/oauth/consent\">";
/// The consent page's two buttons.
const ALLOW_BUTTON: &str = "<button type=\"submit\" name=\"decision\" value=\"allow\">";
const DENY_BUTTON: &str = "<button type=\"submit\" name=\"decision\" value=\"deny\">";
/// The start of the one message of every wrong TOTP code.
const WRONG_CODE: &str = "That code is not correct.";
/// The title of the page after too many wrong TOTP codes.
const RESTART: &str = "Too many wrong codes";
/// The start of the message of the `Expired` page.
const EXPIRED: &str = "This sign-in request has run out or is no longer known.";
/// A second user's email, for flows beside `EMAIL`'s.
const OTHER_EMAIL: &str = "grace@example.test";

fn t0() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
}

/// The policy of a login page whose request redirects to `origin`.
fn csp_with(origin: &str) -> String {
    format!(
        "default-src 'none'; style-src 'self'; form-action 'self' {origin}; \
         frame-ancestors 'none'; base-uri 'none'"
    )
}

struct Env {
    _dir: tempfile::TempDir,
    store: Arc<dyn Store>,
    clock: Arc<FixedClock>,
    app: Router,
    account: AccountId,
    dev_http: bool,
    /// The router's key ring, to seal TOTP secrets with.
    ring: KeyRing,
}

/// The router in `dev` mode (plain HTTP).
async fn env() -> Env {
    env_with(true).await
}

/// The router on a migrated SQLite store in a temporary directory, a fresh
/// master key, a clock fixed at `t0()`, one OAuth and one REST host, one
/// account for the integration keys, and the default rate limits.
async fn env_with(dev_http: bool) -> Env {
    env_limits(dev_http, LimitsConfig::default()).await
}

/// [`env_with`] with the rate limits `limits`. Every request comes from
/// one client address.
async fn env_limits(dev_http: bool, limits: LimitsConfig) -> Env {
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

    let account = AccountId::new();
    let mut tx = store.begin().await.unwrap();
    tx.upsert_account(&Account {
        id: account,
        name: "Primary".to_owned(),
        wrapped_key: ring.new_account_key().1,
        settings: json!({}),
        created_at: t0(),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let state = OAuthState {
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
        limits,
        dev_http,
        scope_log: ScopeLog::default(),
        limiter: Limiter::default(),
    };
    let peer = SocketAddr::from(([192, 0, 2, 1], 40000));
    Env {
        _dir: dir,
        store,
        clock: fixed,
        app: router(Arc::new(state)).layer(MockConnectInfo(peer)),
        account,
        dev_http,
        ring,
    }
}

/// An integration key named `name` with these redirect URIs, allowed
/// `signature` and `impersonation`; with one client secret when
/// `confidential`, else public.
async fn add_key(
    e: &Env,
    name: &str,
    redirect_uris: &[&str],
    confidential: bool,
) -> IntegrationKeyId {
    let id = IntegrationKeyId::new();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_integration_key(&IntegrationKey {
        id,
        account_id: e.account,
        name: name.to_owned(),
        redirect_uris: redirect_uris.iter().map(|u| (*u).to_owned()).collect(),
        allowed_scopes: vec!["signature".to_owned(), "impersonation".to_owned()],
        created_at: t0(),
        disabled: false,
        members_only: false,
    })
    .await
    .unwrap();
    if confidential {
        let secret = random::token();
        tx.add_client_secret(id, Uuid::new_v4(), random::hash(secret.expose()), t0())
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    id
}

async fn add_user(e: &Env, email: &str, password: Option<&str>, status: UserStatus) -> User {
    let user = User {
        id: UserId::new(),
        email: email.to_owned(),
        name: "Ada Lovelace".to_owned(),
        password_hash: password.map(|p| hash_password(&Secret(p.to_owned())).unwrap()),
        status,
        created_at: t0(),
    };
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
    user
}

/// A login session of `user`, live for an hour from `t0()`; its cookie
/// value.
async fn live_session(e: &Env, user: UserId) -> Secret {
    let id = random::token();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_login_session(&LoginSession {
        session_hash: random::hash(id.expose()),
        user_id: user,
        created_at: t0(),
        expires_at: t0() + Duration::hours(1),
        totp_passed: true,
        totp_failures: 0,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

fn pre_name(dev_http: bool) -> &'static str {
    if dev_http {
        "signxline_pre"
    } else {
        "__Host-signxline_pre"
    }
}

fn session_name(dev_http: bool) -> &'static str {
    if dev_http {
        "signxline_session"
    } else {
        "__Host-signxline_session"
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

type Params = Vec<(String, String)>;

/// A valid request for `key`, with PKCE and `state=st-1`, then `extra`.
fn params(key: IntegrationKeyId, extra: &[(&str, &str)]) -> Params {
    let mut p: Params = [
        ("response_type", "code"),
        ("client_id", key.to_string().as_str()),
        ("redirect_uri", REDIRECT),
        ("scope", "signature"),
        ("state", "st-1"),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
    ]
    .iter()
    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
    .collect();
    p.extend(
        extra
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
    );
    p
}

/// `p` without `name`.
fn without(mut p: Params, name: &str) -> Params {
    p.retain(|(k, _)| k != name);
    p
}

/// `p` with `name` set to `value` alone.
fn with(p: Params, name: &str, value: &str) -> Params {
    let mut p = without(p, name);
    p.push((name.to_owned(), value.to_owned()));
    p
}

/// `p` with one more `name`, so that it is sent twice.
fn twice(mut p: Params, name: &str, value: &str) -> Params {
    p.push((name.to_owned(), value.to_owned()));
    p
}

fn get_auth(p: &[(String, String)], cookies: &[&str]) -> Request<Body> {
    let mut req = Request::builder()
        .method(Method::GET)
        .uri(format!("/oauth/auth?{}", urlencoded(p)))
        .header(header::HOST, OAUTH_HOST);
    for c in cookies {
        req = req.header(header::COOKIE, *c);
    }
    req.body(Body::empty()).unwrap()
}

fn post_login(form: &[(&str, &str)], cookies: &[&str]) -> Request<Body> {
    post_form("/oauth/login", form, cookies)
}

struct Res {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

async fn send(app: &Router, req: Request<Body>) -> Res {
    let res = app.clone().oneshot(req).await.unwrap();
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

/// Every `Set-Cookie` of `res`, as text.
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
    assert_eq!(found.len(), 1, "{name}: {:?}", set_cookies(res));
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

fn location(res: &Res) -> &str {
    header_str(&res.headers, header::LOCATION).expect("a Location header")
}

/// An error page with `status`: no redirect, no cookie, HTML under the
/// policy that names no client.
fn assert_error_page(res: &Res, status: StatusCode, what: &str) {
    assert_eq!(res.status, status, "{what}: {}", res.body);
    assert!(res.headers.get(header::LOCATION).is_none(), "{what}");
    assert!(res.headers.get(header::SET_COOKIE).is_none(), "{what}");
    assert_eq!(
        header_str(&res.headers, header::CONTENT_TYPE),
        Some("text/html; charset=utf-8"),
        "{what}"
    );
    assert_eq!(
        header_str(&res.headers, header::CONTENT_SECURITY_POLICY),
        Some(CSP_SELF),
        "{what}"
    );
    assert!(!res.body.is_empty(), "{what}");
}

/// An error redirect to `expected`, with no cookie.
fn assert_redirect(res: &Res, expected: &str, what: &str) {
    assert_eq!(res.status, StatusCode::FOUND, "{what}: {}", res.body);
    assert_eq!(location(res), expected, "{what}");
    assert!(res.headers.get(header::SET_COOKIE).is_none(), "{what}");
    assert!(res.body.is_empty(), "{what}");
}

/// A login form shown under a new pre-login cookie.
struct Started {
    pre: String,
    request_id: String,
    csrf: String,
    page: Res,
}

async fn start(e: &Env, p: &[(String, String)], cookies: &[&str]) -> Started {
    let page = send(&e.app, get_auth(p, cookies)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    Started {
        pre: cookie_value(&page, pre_name(e.dev_http)),
        request_id: hidden(&page.body, "request_id"),
        csrf: hidden(&page.body, "csrf"),
        page,
    }
}

fn pre_cookie(e: &Env, value: &str) -> String {
    format!("{}={value}", pre_name(e.dev_http))
}

/// A login form for `request_id` with each of `csrf` as a token, the right
/// email and the right password.
fn login_form<'a>(request_id: &'a str, csrf: &[&'a str]) -> Vec<(&'static str, &'a str)> {
    let mut form = vec![("request_id", request_id)];
    form.extend(csrf.iter().map(|c| ("csrf", *c)));
    form.push(("email", EMAIL));
    form.push(("password", PASSWORD));
    form
}

/// Posts the form of `s` with `email` and `password`, under its pre-login
/// cookie and `more` cookies.
async fn login(e: &Env, s: &Started, email: &str, password: &str, more: &[&str]) -> Res {
    let pre = pre_cookie(e, &s.pre);
    let mut cookies = vec![pre.as_str()];
    cookies.extend_from_slice(more);
    let form = [
        ("request_id", s.request_id.as_str()),
        ("csrf", s.csrf.as_str()),
        ("email", email),
        ("password", password),
    ];
    send(&e.app, post_login(&form, &cookies)).await
}

/// The login page shown again after a failed sign-in.
fn assert_failed(res: &Res, s: &Started, what: &str) {
    assert_eq!(res.status, StatusCode::OK, "{what}: {}", res.body);
    assert!(res.headers.get(header::SET_COOKIE).is_none(), "{what}");
    assert!(res.body.contains(FAILED), "{what}");
    assert_eq!(hidden(&res.body, "request_id"), s.request_id, "{what}");
    assert_eq!(hidden(&res.body, "csrf"), s.csrf, "{what}");
    assert!(!res.body.contains(PASSWORD), "{what}");
    assert!(!res.body.contains(WRONG), "{what}");
}

/// The next step after a password, for a user without TOTP who has not
/// consented to the key yet: the consent page, for the default redirect URI.
fn assert_next_step(res: &Res, what: &str) {
    assert_consent_page(res, what);
    assert_eq!(
        header_str(&res.headers, header::CONTENT_SECURITY_POLICY),
        Some(csp_with("https://app.example.test").as_str()),
        "{what}"
    );
}

/// The headers every page carries, and no redirect, no script.
fn assert_page(res: &Res, what: &str) {
    assert_eq!(res.status, StatusCode::OK, "{what}: {}", res.body);
    assert!(res.headers.get(header::LOCATION).is_none(), "{what}");
    let h = &res.headers;
    assert_eq!(
        header_str(h, header::CONTENT_TYPE),
        Some("text/html; charset=utf-8"),
        "{what}"
    );
    assert_eq!(
        header_str(h, header::REFERRER_POLICY),
        Some("no-referrer"),
        "{what}"
    );
    assert_eq!(
        header_str(h, header::X_CONTENT_TYPE_OPTIONS),
        Some("nosniff"),
        "{what}"
    );
    assert_eq!(
        header_str(h, header::CACHE_CONTROL),
        Some("no-store"),
        "{what}"
    );
    let csp = header_str(h, header::CONTENT_SECURITY_POLICY).unwrap();
    assert!(csp.contains("frame-ancestors 'none'"), "{what}: {csp}");
    assert!(!res.body.contains("<script"), "{what}");
}

/// The consent page: its form with both decisions, the request ID and a
/// CSRF token; no TOTP form.
fn assert_consent_page(res: &Res, what: &str) {
    assert_page(res, what);
    assert!(res.body.contains(CONSENT_FORM), "{what}: {}", res.body);
    assert!(!res.body.contains(TOTP_FORM), "{what}");
    assert!(res.body.contains(ALLOW_BUTTON), "{what}");
    assert!(res.body.contains(DENY_BUTTON), "{what}");
    assert!(!hidden(&res.body, "request_id").is_empty(), "{what}");
    assert!(!hidden(&res.body, "csrf").is_empty(), "{what}");
}

/// The TOTP page, with the wrong-code message when `failed`; no consent
/// form.
fn assert_totp_page(res: &Res, failed: bool, what: &str) {
    assert_page(res, what);
    assert!(res.body.contains(TOTP_FORM), "{what}: {}", res.body);
    assert!(!res.body.contains(CONSENT_FORM), "{what}");
    assert!(res.body.contains("name=\"code\""), "{what}");
    assert_eq!(res.body.contains(WRONG_CODE), failed, "{what}");
    assert!(!hidden(&res.body, "request_id").is_empty(), "{what}");
    assert!(!hidden(&res.body, "csrf").is_empty(), "{what}");
}

/// Turns TOTP on for `user` with a new throwaway secret, sealed the way
/// `signxline user totp enable` seals it; returns the secret.
async fn enable_totp(e: &Env, user: UserId) -> Vec<u8> {
    let secret: [u8; 20] = random::bytes();
    let owner = user.to_string();
    let sealed = e.ring.seal_secret(SecretPurpose::Totp, &owner, &secret);
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.set_totp_secret(user, Some(&sealed)).await.unwrap());
    tx.commit().await.unwrap();
    secret.to_vec()
}

/// The RFC 6238 code of the step `offset` steps from the clock's.
fn code_at(e: &Env, secret: &[u8], offset: i64) -> String {
    let now = totp_step(e.clock.now());
    let step = now.checked_add_signed(offset).unwrap();
    format!("{:06}", totp_code(secret, step))
}

/// A six-digit code that is the code of none of the steps around the
/// clock's.
fn wrong_code(e: &Env, secret: &[u8]) -> String {
    let near: Vec<String> = (-1..=1).map(|o| code_at(e, secret, o)).collect();
    (0u32..)
        .map(|n| format!("{n:06}"))
        .find(|c| !near.contains(c))
        .unwrap()
}

fn session_cookie(e: &Env, value: &str) -> String {
    format!("{}={value}", session_name(e.dev_http))
}

fn post_form(path: &str, form: &[(&str, &str)], cookies: &[&str]) -> Request<Body> {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, OAUTH_HOST)
        .header(header::CONTENT_TYPE, FORM);
    for c in cookies {
        req = req.header(header::COOKIE, *c);
    }
    req.body(Body::from(urlencoded(form))).unwrap()
}

/// A page of the flow after the password: the session cookie it belongs
/// to, and the request ID and CSRF token it carries.
struct Step {
    session: String,
    request_id: String,
    csrf: String,
    res: Res,
}

/// The page `res` of the session `session`.
fn step_of(session: String, res: Res) -> Step {
    Step {
        session,
        request_id: hidden(&res.body, "request_id"),
        csrf: hidden(&res.body, "csrf"),
        res,
    }
}

/// Starts the request `p` and signs in as `email` with the right password:
/// the page after the password, under the new session cookie.
async fn password_step_as(e: &Env, p: &[(String, String)], email: &str) -> Step {
    let s = start(e, p, &[]).await;
    let res = login(e, &s, email, PASSWORD, &[]).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    let session = cookie_value(&res, session_name(e.dev_http));
    let step = step_of(session, res);
    assert_eq!(step.request_id, s.request_id);
    // The token is bound to the session cookie now, not the pre-login one.
    assert_ne!(step.csrf, s.csrf);
    step
}

async fn password_step(e: &Env, p: &[(String, String)]) -> Step {
    password_step_as(e, p, EMAIL).await
}

/// Posts the TOTP form of `step` with `code`.
async fn post_totp(e: &Env, step: &Step, code: &str) -> Res {
    let cookie = session_cookie(e, &step.session);
    let form = [
        ("request_id", step.request_id.as_str()),
        ("csrf", step.csrf.as_str()),
        ("code", code),
    ];
    send(
        &e.app,
        post_form("/oauth/login/totp", &form, &[cookie.as_str()]),
    )
    .await
}

/// Posts the consent form of `step` with `decision`.
async fn post_consent(e: &Env, step: &Step, decision: &str) -> Res {
    let cookie = session_cookie(e, &step.session);
    let form = [
        ("request_id", step.request_id.as_str()),
        ("csrf", step.csrf.as_str()),
        ("decision", decision),
    ];
    send(
        &e.app,
        post_form("/oauth/consent", &form, &[cookie.as_str()]),
    )
    .await
}

/// The login session of the cookie value `session`, if it is live.
async fn session_row(e: &Env, session: &str) -> Option<LoginSession> {
    let mut tx = e.store.begin().await.unwrap();
    let row = tx
        .get_login_session(random::hash(session), e.clock.now())
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    row
}

/// Whether the request `request_id` is pending, bound to `session`.
async fn pending(e: &Env, request_id: &str, session: &str) -> bool {
    let mut tx = e.store.begin().await.unwrap();
    let found = tx
        .get_auth_request(
            random::hash(request_id),
            random::hash(session),
            e.clock.now(),
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    found.is_some()
}

/// The unused code `code` as stored, read by using it in a transaction
/// that is rolled back, so that it stays unused.
async fn stored_code(e: &Env, code: &str) -> Option<AuthCode> {
    let mut tx = e.store.begin().await.unwrap();
    let found = tx
        .use_auth_code(random::hash(code), e.clock.now())
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    match found {
        CodeUse::Issued(stored) => Some(stored),
        _ => None,
    }
}

/// The code of a `303` to `REDIRECT` with `code` and `state=st-1`.
fn code_from(res: &Res, what: &str) -> String {
    assert_eq!(res.status, StatusCode::SEE_OTHER, "{what}: {}", res.body);
    assert!(res.headers.get(header::SET_COOKIE).is_none(), "{what}");
    assert!(res.body.is_empty(), "{what}");
    let loc = location(res);
    let rest = loc
        .strip_prefix(&format!("{REDIRECT}?code="))
        .unwrap_or_else(|| panic!("{what}: {loc}"));
    let (code, state) = rest
        .split_once("&state=")
        .unwrap_or_else(|| panic!("{what}: {loc}"));
    assert_eq!(state, "st-1", "{what}");
    // A random token: 43 characters of base64url.
    assert_eq!(code.len(), 43, "{what}");
    let b64url = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    assert!(code.bytes().all(b64url), "{what}");
    code.to_owned()
}

#[tokio::test]
async fn unregistered_redirect_never_redirects() {
    // Dozens of sign-in pages from one address, more than the default of 60
    // a minute: this test checks the redirect URI, tests/limits.rs the limit.
    let limits = LimitsConfig {
        login_page_per_minute: 1000,
        ..LimitsConfig::default()
    };
    let e = env_limits(true, limits).await;
    let key = add_key(
        &e,
        "Test app",
        &[REDIRECT, "http://localhost:8080/cb"],
        true,
    )
    .await;
    let other = add_key(&e, "Other app", &["https://other.example.test/cb"], true).await;
    assert_ne!(key, other);
    for uri in [
        "https://app.example.test/cb/",
        "https://app.example.test/CB",
        "https://APP.example.test/cb",
        "https://app.example.test/cb?x=1",
        "https://app.example.test/cb#f",
        "https://app.example.test",
        "https://app.example.test/c",
        "https://evil.example/cb",
        "http://app.example.test/cb",
        "http://localhost:8081/cb",
        " https://app.example.test/cb",
        "https://app.example.test/cb%2F",
        // Another key's registered URI is not this key's.
        "https://other.example.test/cb",
    ] {
        // With a refused response type too, which would redirect if the URI
        // counted.
        for response_type in ["code", "token"] {
            let p = with(
                with(params(key, &[]), "redirect_uri", uri),
                "response_type",
                response_type,
            );
            let res = send(&e.app, get_auth(&p, &[])).await;
            assert_error_page(&res, StatusCode::BAD_REQUEST, uri);
        }
    }
    // Missing, empty, or sent twice (the registered one twice included).
    for (what, p) in [
        ("missing", without(params(key, &[]), "redirect_uri")),
        ("empty", with(params(key, &[]), "redirect_uri", "")),
        ("twice", twice(params(key, &[]), "redirect_uri", REDIRECT)),
        (
            "twice, another",
            twice(params(key, &[]), "redirect_uri", "https://evil.example/cb"),
        ),
    ] {
        let res = send(&e.app, get_auth(&p, &[])).await;
        assert_error_page(&res, StatusCode::BAD_REQUEST, what);
    }
    // The registered URIs themselves are served.
    for uri in [REDIRECT, "http://localhost:8080/cb"] {
        start(&e, &with(params(key, &[]), "redirect_uri", uri), &[]).await;
    }
}

#[tokio::test]
async fn unknown_client_never_redirects() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    for client in [
        IntegrationKeyId::new().to_string(),
        Uuid::nil().to_string(),
        "not-a-guid".to_owned(),
        format!("{key}0"),
        String::new(),
    ] {
        let p = with(
            with(params(key, &[]), "client_id", &client),
            "response_type",
            "token",
        );
        let res = send(&e.app, get_auth(&p, &[])).await;
        assert_error_page(&res, StatusCode::BAD_REQUEST, &client);
    }
    let p = without(params(key, &[]), "client_id");
    let res = send(&e.app, get_auth(&p, &[])).await;
    assert_error_page(&res, StatusCode::BAD_REQUEST, "no client_id");

    // A disabled key is as good as unknown.
    start(&e, &params(key, &[]), &[]).await;
    for disabled in [true, false] {
        let mut tx = e.store.begin().await.unwrap();
        let done = tx.set_integration_key_disabled(key, disabled).await;
        assert!(done.unwrap());
        tx.commit().await.unwrap();
        if disabled {
            let res = send(&e.app, get_auth(&params(key, &[]), &[])).await;
            assert_error_page(&res, StatusCode::BAD_REQUEST, "a disabled key");
        }
    }

    // A key deleted since: unknown.
    start(&e, &params(key, &[]), &[]).await;
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.delete_integration_key(key).await.unwrap());
    tx.commit().await.unwrap();
    let res = send(&e.app, get_auth(&params(key, &[]), &[])).await;
    assert_error_page(&res, StatusCode::BAD_REQUEST, "a deleted key");
}

#[tokio::test]
async fn repeated_client_id_never_redirects() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let other = add_key(&e, "Other app", &[REDIRECT], true).await;
    for (what, second) in [("the same", key), ("another", other)] {
        let p = twice(params(key, &[]), "client_id", &second.to_string());
        let res = send(&e.app, get_auth(&p, &[])).await;
        assert_error_page(&res, StatusCode::BAD_REQUEST, what);
    }
}

#[tokio::test]
async fn implicit_grant_refused() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    for response_type in ["token", "code token", "id_token", "CODE"] {
        let p = with(params(key, &[]), "response_type", response_type);
        let res = send(&e.app, get_auth(&p, &[])).await;
        assert_redirect(
            &res,
            "https://app.example.test/cb?error=unsupported_response_type&state=st-1",
            response_type,
        );
    }
    // Without `state`, none is added.
    let p = with(without(params(key, &[]), "state"), "response_type", "token");
    let res = send(&e.app, get_auth(&p, &[])).await;
    assert_redirect(
        &res,
        "https://app.example.test/cb?error=unsupported_response_type",
        "no state",
    );
    // Missing or sent twice: invalid_request.
    for (what, p) in [
        ("missing", without(params(key, &[]), "response_type")),
        ("twice", twice(params(key, &[]), "response_type", "code")),
    ] {
        let res = send(&e.app, get_auth(&p, &[])).await;
        assert_redirect(
            &res,
            "https://app.example.test/cb?error=invalid_request&state=st-1",
            what,
        );
    }
}

#[tokio::test]
async fn state_echoed_percent_encoded() {
    let e = env().await;
    let with_query = "https://app.example.test/cb?tenant=a%20b";
    let key = add_key(&e, "Test app", &[REDIRECT, with_query], true).await;
    let p = with(
        with(
            with(params(key, &[]), "redirect_uri", with_query),
            "state",
            "a b&c=d/é?#+%",
        ),
        "response_type",
        "token",
    );
    let res = send(&e.app, get_auth(&p, &[])).await;
    // A URI with a query gets `&`, and the value cannot end its parameter.
    assert_redirect(
        &res,
        "https://app.example.test/cb?tenant=a%20b&error=unsupported_response_type\
         &state=a%20b%26c%3Dd%2F%C3%A9%3F%23%2B%25",
        "an encoded state",
    );
    // `state` sent twice: invalid_request, and no state is echoed.
    let p = twice(params(key, &[]), "state", "st-2");
    let res = send(&e.app, get_auth(&p, &[])).await;
    assert_redirect(
        &res,
        "https://app.example.test/cb?error=invalid_request",
        "state twice",
    );
    // A `state` of 1024 bytes is echoed; one byte more is invalid_request,
    // and it is not echoed.
    let longest = "s".repeat(1024);
    let p = with(params(key, &[]), "response_type", "token");
    let res = send(&e.app, get_auth(&with(p.clone(), "state", &longest), &[])).await;
    assert_redirect(
        &res,
        &format!("https://app.example.test/cb?error=unsupported_response_type&state={longest}"),
        "state of 1024 bytes",
    );
    let too_long = "s".repeat(1025);
    let res = send(&e.app, get_auth(&with(p, "state", &too_long), &[])).await;
    assert_redirect(
        &res,
        "https://app.example.test/cb?error=invalid_request",
        "state of 1025 bytes",
    );
    // `prompt` sent twice: invalid_request.
    let p = twice(params(key, &[("prompt", "login")]), "prompt", "login");
    let res = send(&e.app, get_auth(&p, &[])).await;
    assert_redirect(
        &res,
        "https://app.example.test/cb?error=invalid_request&state=st-1",
        "prompt twice",
    );
}

#[tokio::test]
async fn bad_scope_redirects_invalid_scope() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let invalid_scope = "https://app.example.test/cb?error=invalid_scope&state=st-1";
    for scope in ["extended", "signature extended", "sig\"nature", "   "] {
        let p = with(params(key, &[]), "scope", scope);
        let res = send(&e.app, get_auth(&p, &[])).await;
        assert_redirect(&res, invalid_scope, scope);
    }
    let res = send(&e.app, get_auth(&without(params(key, &[]), "scope"), &[])).await;
    assert_redirect(&res, invalid_scope, "no scope");
    let p = twice(params(key, &[]), "scope", "signature");
    let res = send(&e.app, get_auth(&p, &[])).await;
    assert_redirect(
        &res,
        "https://app.example.test/cb?error=invalid_request&state=st-1",
        "scope twice",
    );
}

#[tokio::test]
async fn plain_pkce_refused() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let invalid_request = "https://app.example.test/cb?error=invalid_request&state=st-1";
    let base = || params(key, &[]);
    let cases = [
        ("plain", with(base(), "code_challenge_method", "plain")),
        ("lower case", with(base(), "code_challenge_method", "s256")),
        (
            "a challenge without a method",
            without(base(), "code_challenge_method"),
        ),
        (
            "a method without a challenge",
            without(base(), "code_challenge"),
        ),
        (
            "a short challenge",
            with(base(), "code_challenge", &CHALLENGE[..42]),
        ),
        (
            "a long challenge",
            with(base(), "code_challenge", &"a".repeat(129)),
        ),
        (
            "a reserved character",
            with(base(), "code_challenge", &format!("{}+", &CHALLENGE[..42])),
        ),
        (
            "the method twice",
            twice(base(), "code_challenge_method", "S256"),
        ),
        (
            "the challenge twice",
            twice(base(), "code_challenge", CHALLENGE),
        ),
    ];
    for (what, p) in cases {
        let res = send(&e.app, get_auth(&p, &[])).await;
        assert_redirect(&res, invalid_request, what);
    }
    // 128 unreserved characters are a challenge.
    start(&e, &with(base(), "code_challenge", &"a~".repeat(64)), &[]).await;
}

#[tokio::test]
async fn public_key_needs_pkce() {
    let e = env().await;
    let public = add_key(&e, "Public app", &[REDIRECT], false).await;
    let no_pkce = |key| {
        without(
            without(params(key, &[]), "code_challenge"),
            "code_challenge_method",
        )
    };
    let res = send(&e.app, get_auth(&no_pkce(public), &[])).await;
    assert_redirect(
        &res,
        "https://app.example.test/cb?error=invalid_request&state=st-1",
        "a public key without PKCE",
    );
    // With S256 it may go on.
    start(&e, &params(public, &[]), &[]).await;
    // A confidential key may go without PKCE.
    let confidential = add_key(&e, "Confidential app", &[REDIRECT], true).await;
    start(&e, &no_pkce(confidential), &[]).await;
}

#[tokio::test]
async fn pending_request_stored() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], false).await;
    let p = with(params(key, &[]), "scope", "signature cors impersonation");
    let s = start(&e, &p, &[]).await;
    assert!(!s.request_id.is_empty() && s.request_id != s.pre);

    let mut tx = e.store.begin().await.unwrap();
    let id_hash = random::hash(&s.request_id);
    let request = tx
        .get_auth_request(id_hash, random::hash(&s.pre), t0())
        .await
        .unwrap()
        .expect("the request is stored, bound to the pre-login cookie");
    assert_eq!(request.integration_key_id, key);
    assert_eq!(request.redirect_uri, REDIRECT);
    // The recognised scopes only.
    assert_eq!(
        request.scopes,
        BTreeSet::from(["impersonation".to_owned(), "signature".to_owned()])
    );
    assert_eq!(request.state.as_deref(), Some("st-1"));
    assert_eq!(request.code_challenge.as_deref(), Some(CHALLENGE));
    assert_eq!(request.expires_at, t0() + Duration::minutes(10));
    // Bound to nothing else.
    let other = random::hash(random::token().expose());
    assert!(
        tx.get_auth_request(id_hash, other, t0())
            .await
            .unwrap()
            .is_none()
    );
    tx.rollback().await.unwrap();

    // Without `state` or PKCE (a confidential key), none is stored.
    let confidential = add_key(&e, "Confidential app", &[REDIRECT], true).await;
    let p = without(
        without(
            without(params(confidential, &[]), "state"),
            "code_challenge",
        ),
        "code_challenge_method",
    );
    let s = start(&e, &p, &[]).await;
    let mut tx = e.store.begin().await.unwrap();
    let request = tx
        .get_auth_request(random::hash(&s.request_id), random::hash(&s.pre), t0())
        .await
        .unwrap()
        .expect("stored");
    assert_eq!(request.state, None);
    assert_eq!(request.code_challenge, None);
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn login_wrong_email_and_password_same_answer() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let s = start(&e, &params(key, &[]), &[]).await;

    let unknown_email = "nobody@example.test";
    let unknown = login(&e, &s, unknown_email, PASSWORD, &[]).await;
    let wrong = login(&e, &s, EMAIL, WRONG, &[]).await;
    assert_failed(&unknown, &s, "an unknown email");
    assert_failed(&wrong, &s, "a wrong password");
    // The same answer, apart from the email shown again.
    assert!(unknown.body.contains(&format!("value=\"{unknown_email}\"")));
    assert!(wrong.body.contains(&format!("value=\"{EMAIL}\"")));
    assert_eq!(
        unknown.body.replace(unknown_email, "EMAIL"),
        wrong.body.replace(EMAIL, "EMAIL")
    );
    // The same headers, and the policy of the first showing.
    for name in [
        header::CONTENT_TYPE,
        header::CONTENT_SECURITY_POLICY,
        header::REFERRER_POLICY,
        header::X_CONTENT_TYPE_OPTIONS,
        header::CACHE_CONTROL,
    ] {
        assert_eq!(
            header_str(&unknown.headers, &name),
            header_str(&wrong.headers, &name),
            "{name}"
        );
        assert_eq!(
            header_str(&wrong.headers, &name),
            header_str(&s.page.headers, &name),
            "{name}"
        );
    }

    // A user without a password, an email or a password too long, or none
    // at all: the same page.
    add_user(&e, "nopass@example.test", None, UserStatus::Active).await;
    let long_email = format!("{}@example.test", "a".repeat(320));
    let long_password = "p".repeat(1025);
    for (what, email, password) in [
        ("no password set", "nopass@example.test", PASSWORD),
        ("a long email", long_email.as_str(), PASSWORD),
        ("a long password", EMAIL, long_password.as_str()),
        ("an empty email", "", PASSWORD),
        ("an empty password", EMAIL, ""),
    ] {
        let res = login(&e, &s, email, password, &[]).await;
        assert_failed(&res, &s, what);
    }
    // A long email is not shown again.
    let res = login(&e, &s, &long_email, PASSWORD, &[]).await;
    assert!(!res.body.contains(&long_email));

    // The request is still pending: the right password goes on.
    let res = login(&e, &s, EMAIL, PASSWORD, &[]).await;
    assert_next_step(&res, "the right password");
    let session = cookie_value(&res, session_name(e.dev_http));
    let mut tx = e.store.begin().await.unwrap();
    let row = tx
        .get_login_session(random::hash(&session), t0())
        .await
        .unwrap()
        .expect("a login session");
    assert_eq!(row.user_id, user.id);
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn inactive_user_fails_same_answer() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let disabled = "grace@example.test";
    add_user(&e, disabled, Some(PASSWORD), UserStatus::Disabled).await;
    let s = start(&e, &params(key, &[]), &[]).await;

    let right = login(&e, &s, disabled, PASSWORD, &[]).await;
    let wrong = login(&e, &s, disabled, WRONG, &[]).await;
    let active_wrong = login(&e, &s, EMAIL, WRONG, &[]).await;
    assert_failed(&right, &s, "a disabled user, the right password");
    assert_failed(&wrong, &s, "a disabled user, a wrong password");
    assert_failed(&active_wrong, &s, "an active user, a wrong password");
    assert_eq!(right.body, wrong.body);
    assert_eq!(right.headers, wrong.headers);
    assert_eq!(
        right.body.replace(disabled, "EMAIL"),
        active_wrong.body.replace(EMAIL, "EMAIL")
    );
}

#[tokio::test]
async fn csrf_refused() {
    // Twelve logins from one address, more than the default limit of ten a
    // minute: this test checks the CSRF token, tests/limits.rs the limit.
    let limits = LimitsConfig {
        login_per_minute: 20,
        ..LimitsConfig::default()
    };
    let e = env_limits(true, limits).await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let a = start(&e, &params(key, &[]), &[]).await;
    let b = start(&e, &params(key, &[]), &[]).await;
    assert_ne!(a.pre, b.pre);
    assert_ne!(a.csrf, b.csrf);

    let pre_a = pre_cookie(&e, &a.pre);
    let pre_b = pre_cookie(&e, &b.pre);
    let wrong = "A".repeat(43);
    let a_and_a = format!("{pre_a}; {pre_a}");
    let (id_a, csrf_a, csrf_b) = (a.request_id.as_str(), a.csrf.as_str(), b.csrf.as_str());
    let cases = [
        ("no token", login_form(id_a, &[]), Some(pre_a.as_str())),
        (
            "an empty token",
            login_form(id_a, &[""]),
            Some(pre_a.as_str()),
        ),
        (
            "a wrong token",
            login_form(id_a, &[wrong.as_str()]),
            Some(pre_a.as_str()),
        ),
        (
            "the token of another pre-login cookie",
            login_form(id_a, &[csrf_b]),
            Some(pre_a.as_str()),
        ),
        (
            "the token with another pre-login cookie",
            login_form(id_a, &[csrf_a]),
            Some(pre_b.as_str()),
        ),
        (
            "the token twice",
            login_form(id_a, &[csrf_a, csrf_a]),
            Some(pre_a.as_str()),
        ),
        ("no pre-login cookie", login_form(id_a, &[csrf_a]), None),
        (
            "the pre-login cookie twice",
            login_form(id_a, &[csrf_a]),
            Some(a_and_a.as_str()),
        ),
    ];
    for (what, form, cookie) in cases {
        let res = send(&e.app, post_login(&form, cookie.as_slice())).await;
        assert_error_page(&res, StatusCode::FORBIDDEN, what);
    }
    // A body that is not a form carries no token.
    let req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/login")
        .header(header::HOST, OAUTH_HOST)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, pre_a.as_str())
        .body(Body::from(format!(r#"{{"csrf":"{}"}}"#, a.csrf)))
        .unwrap();
    let res = send(&e.app, req).await;
    assert_error_page(&res, StatusCode::FORBIDDEN, "a JSON body");

    // The right token for its cookie, with the request of the other
    // cookie: the request is not found.
    let cookies = [pre_a.as_str()];
    let form = login_form(&b.request_id, &[csrf_a]);
    let res = send(&e.app, post_login(&form, &cookies)).await;
    assert_error_page(&res, StatusCode::BAD_REQUEST, "another cookie's request");
    let form = login_form("", &[csrf_a]);
    let res = send(&e.app, post_login(&form, &cookies)).await;
    assert_error_page(&res, StatusCode::BAD_REQUEST, "no request ID");

    // Each refusal above was its token's: the right one goes on.
    let res = login(&e, &a, EMAIL, PASSWORD, &[]).await;
    assert_next_step(&res, "the right token");
}

#[tokio::test]
async fn session_id_changes_on_login() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    // An older live session the browser still sends; `prompt=login` makes
    // the form show all the same.
    let old = live_session(&e, user.id).await;
    let old_cookie = format!("{}={}", session_name(e.dev_http), old.expose());
    let olds = [old_cookie.as_str()];
    let s = start(&e, &params(key, &[("prompt", "login")]), &olds).await;
    let res = login(&e, &s, EMAIL, PASSWORD, &olds).await;
    assert_next_step(&res, "the right password");

    let new = cookie_value(&res, session_name(e.dev_http));
    assert!(!new.is_empty());
    assert_ne!(new, old.expose());
    assert_ne!(new, s.pre);
    assert_ne!(new, s.request_id);

    let mut tx = e.store.begin().await.unwrap();
    let row = tx
        .get_login_session(random::hash(&new), t0())
        .await
        .unwrap()
        .expect("the new session");
    assert_eq!(row.user_id, user.id);
    assert_eq!(row.created_at, t0());
    assert_eq!(row.expires_at, t0() + Duration::hours(8));
    assert!(!row.totp_passed);
    assert_eq!(row.totp_failures, 0);
    // The old session is gone.
    assert!(
        tx.get_login_session(random::hash(old.expose()), t0())
            .await
            .unwrap()
            .is_none()
    );
    // The request is bound to the new session, no longer to the cookie.
    let id_hash = random::hash(&s.request_id);
    assert!(
        tx.get_auth_request(id_hash, random::hash(&new), t0())
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        tx.get_auth_request(id_hash, random::hash(&s.pre), t0())
            .await
            .unwrap()
            .is_none()
    );
    tx.rollback().await.unwrap();

    // Without an older session: a new one all the same.
    let s = start(&e, &params(key, &[]), &[]).await;
    let res = login(&e, &s, EMAIL, PASSWORD, &[]).await;
    assert_next_step(&res, "no older session");
    let other = cookie_value(&res, session_name(e.dev_http));
    assert_ne!(other, new);
}

#[tokio::test]
async fn pre_login_cookie_deleted() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let s = start(&e, &params(key, &[]), &[]).await;
    let res = login(&e, &s, EMAIL, PASSWORD, &[]).await;
    assert_next_step(&res, "the right password");
    let deleted: Vec<&str> = set_cookies(&res)
        .into_iter()
        .filter(|c| c.starts_with("signxline_pre="))
        .collect();
    assert_eq!(
        deleted,
        ["signxline_pre=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax"]
    );
    // The old pre-login cookie leads nowhere now.
    let again = login(&e, &s, EMAIL, PASSWORD, &[]).await;
    assert_error_page(&again, StatusCode::BAD_REQUEST, "the form posted again");
}

#[tokio::test]
async fn prompt_login_ignores_session() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let session = live_session(&e, user.id).await;
    let cookie = format!("{}={}", session_name(e.dev_http), session.expose());
    let cookies = [cookie.as_str()];

    // A live session and no prompt: the next step, the consent page.
    for (what, extra) in [
        ("no prompt", &[][..]),
        ("another prompt", &[("prompt", "consent")][..]),
    ] {
        let res = send(&e.app, get_auth(&params(key, extra), &cookies)).await;
        assert_next_step(&res, what);
        assert!(set_cookies(&res).is_empty(), "{what}");
    }
    // `prompt=login`, alone or with another value: the form, under a new
    // pre-login cookie.
    for prompt in ["login", "consent login"] {
        let s = start(&e, &params(key, &[("prompt", prompt)]), &cookies).await;
        assert!(s.page.body.contains("action=\"/oauth/login\""), "{prompt}");
    }
    // The session cookie sent twice counts as none: the form.
    let both = format!("{cookie}; {cookie}");
    start(&e, &params(key, &[]), &[both.as_str()]).await;
    // An unknown session: the form.
    let unknown = format!("{}={}", session_name(e.dev_http), random::token().expose());
    start(&e, &params(key, &[]), &[unknown.as_str()]).await;
    // Once the session has expired: the form.
    e.clock.advance(Duration::hours(1));
    start(&e, &params(key, &[]), &cookies).await;
}

#[tokio::test]
async fn pending_request_expires() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let s = start(&e, &params(key, &[]), &[]).await;
    // One second before the end: still pending.
    e.clock
        .advance(Duration::minutes(10) - Duration::seconds(1));
    let res = login(&e, &s, EMAIL, WRONG, &[]).await;
    assert_failed(&res, &s, "just before the end");
    // At ten minutes: gone, the right password included.
    e.clock.advance(Duration::seconds(1));
    let res = login(&e, &s, EMAIL, PASSWORD, &[]).await;
    assert_error_page(&res, StatusCode::BAD_REQUEST, "at ten minutes");
}

#[tokio::test]
async fn pages_headers() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let s = start(&e, &params(key, &[]), &[]).await;
    let failed = login(&e, &s, EMAIL, WRONG, &[]).await;
    let bad = send(&e.app, get_auth(&[], &[])).await;
    let forbidden = send(&e.app, post_login(&[("csrf", "x")], &[])).await;
    let login_csp = csp_with("https://app.example.test");
    for (what, res, csp) in [
        ("the login page", &s.page, login_csp.as_str()),
        ("the login page again", &failed, login_csp.as_str()),
        ("the 400 page", &bad, CSP_SELF),
        ("the 403 page", &forbidden, CSP_SELF),
    ] {
        let h = &res.headers;
        assert_eq!(
            header_str(h, header::CONTENT_TYPE),
            Some("text/html; charset=utf-8"),
            "{what}"
        );
        assert_eq!(
            header_str(h, header::CONTENT_SECURITY_POLICY),
            Some(csp),
            "{what}"
        );
        assert_eq!(
            header_str(h, header::REFERRER_POLICY),
            Some("no-referrer"),
            "{what}"
        );
        assert_eq!(
            header_str(h, header::X_CONTENT_TYPE_OPTIONS),
            Some("nosniff"),
            "{what}"
        );
        assert_eq!(
            header_str(h, header::CACHE_CONTROL),
            Some("no-store"),
            "{what}"
        );
        assert_eq!(header_str(h, header::PRAGMA), Some("no-cache"), "{what}");
        assert!(!res.body.contains("<script"), "{what}");
        assert!(
            res.body
                .contains("<link rel=\"stylesheet\" href=\"/oauth/assets/pages.css\">"),
            "{what}"
        );
    }
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert_eq!(forbidden.status, StatusCode::FORBIDDEN);
    assert!(
        s.page
            .body
            .contains("<form method=\"post\" action=\"/oauth/login\">")
    );
}

/// The login, TOTP and consent pages name the client's origin in
/// `form-action`, as their POST can end in a redirect to the client.
#[tokio::test]
async fn form_action_allows_client_origin() {
    let e = env().await;
    // `EMAIL` without TOTP reaches the consent page, `OTHER_EMAIL` with
    // TOTP the TOTP page.
    add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let totp_user = add_user(&e, OTHER_EMAIL, Some(PASSWORD), UserStatus::Active).await;
    enable_totp(&e, totp_user.id).await;
    let uris = [
        (
            "https://app.example.test:8443/oauth/cb?x=1",
            "https://app.example.test:8443",
        ),
        ("http://localhost:8080/cb", "http://localhost:8080"),
        ("http://127.0.0.1/cb", "http://127.0.0.1"),
        ("http://[::1]:9000/cb", "http://[::1]:9000"),
    ];
    let registered: Vec<&str> = uris.iter().map(|(uri, _)| *uri).collect();
    let key = add_key(&e, "Test app", &registered, true).await;
    for (uri, origin) in uris {
        let p = with(params(key, &[]), "redirect_uri", uri);
        let s = start(&e, &p, &[]).await;
        assert_eq!(
            header_str(&s.page.headers, header::CONTENT_SECURITY_POLICY),
            Some(csp_with(origin).as_str()),
            "{uri}"
        );
        let consent = password_step_as(&e, &p, EMAIL).await;
        assert_consent_page(&consent.res, uri);
        let totp = password_step_as(&e, &p, OTHER_EMAIL).await;
        assert_totp_page(&totp.res, false, uri);
        for (what, res) in [("consent", &consent.res), ("TOTP", &totp.res)] {
            assert_eq!(
                header_str(&res.headers, header::CONTENT_SECURITY_POLICY),
                Some(csp_with(origin).as_str()),
                "{what} {uri}"
            );
        }
    }
    // A registered URI whose origin a policy cannot name safely: 'self'
    // only, never the raw text.
    let odd = "https://app_example.test/cb";
    let key = add_key(&e, "Odd app", &[odd], true).await;
    let p = with(params(key, &[]), "redirect_uri", odd);
    let s = start(&e, &p, &[]).await;
    assert_eq!(
        header_str(&s.page.headers, header::CONTENT_SECURITY_POLICY),
        Some(CSP_SELF)
    );
    let consent = password_step_as(&e, &p, EMAIL).await;
    let totp = password_step_as(&e, &p, OTHER_EMAIL).await;
    for (what, res) in [("consent", &consent.res), ("TOTP", &totp.res)] {
        assert_eq!(
            header_str(&res.headers, header::CONTENT_SECURITY_POLICY),
            Some(CSP_SELF),
            "{what}"
        );
    }
}

#[tokio::test]
async fn pages_escape_values() {
    let e = env().await;
    let name = r#"<script>"'&"#;
    let key = add_key(&e, name, &[REDIRECT], true).await;
    let s = start(&e, &params(key, &[]), &[]).await;
    assert!(
        s.page.body.contains("&lt;script&gt;&quot;&#39;&amp;"),
        "{}",
        s.page.body
    );
    assert!(!s.page.body.contains(name));
    assert!(!s.page.body.contains("<script"));

    let email = r#""><script>x</script>@example.test"#;
    let res = login(&e, &s, email, WRONG, &[]).await;
    assert_failed(&res, &s, "an email with markup");
    assert!(
        res.body
            .contains("value=\"&quot;&gt;&lt;script&gt;x&lt;/script&gt;@example.test\"")
    );
    assert!(!res.body.contains("<script"));
}

#[tokio::test]
async fn cookies_dev_http_names() {
    for dev_http in [true, false] {
        let e = env_with(dev_http).await;
        let key = add_key(&e, "Test app", &[REDIRECT], true).await;
        add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
        let (pre, session) = (pre_name(dev_http), session_name(dev_http));
        let attrs = if dev_http {
            "; Path=/; HttpOnly; SameSite=Lax"
        } else {
            "; Path=/; Secure; HttpOnly; SameSite=Lax"
        };

        let s = start(&e, &params(key, &[]), &[]).await;
        assert_eq!(
            set_cookies(&s.page),
            [format!("{pre}={}; Max-Age=600{attrs}", s.pre)],
            "{dev_http}"
        );

        // The other mode's name is another cookie.
        let other = if dev_http {
            "__Host-signxline_pre"
        } else {
            "signxline_pre"
        };
        let cookie = format!("{other}={}", s.pre);
        let form = [
            ("request_id", s.request_id.as_str()),
            ("csrf", s.csrf.as_str()),
            ("email", EMAIL),
            ("password", PASSWORD),
        ];
        let res = send(&e.app, post_login(&form, &[cookie.as_str()])).await;
        assert_error_page(&res, StatusCode::FORBIDDEN, other);

        let res = login(&e, &s, EMAIL, PASSWORD, &[]).await;
        assert_next_step(&res, "the right password");
        let new = cookie_value(&res, session);
        let device_name = if dev_http {
            "signxline_device"
        } else {
            "__Host-signxline_device"
        };
        let device = cookie_value(&res, device_name);
        assert_eq!(device.len(), 64, "{dev_http}");
        assert_eq!(
            set_cookies(&res),
            [
                format!("{session}={new}; Max-Age=28800{attrs}"),
                format!("{pre}=; Max-Age=0{attrs}"),
                format!("{device_name}={device}; Max-Age=2592000{attrs}"),
            ],
            "{dev_http}"
        );
    }
}

#[tokio::test]
async fn stylesheet_served() {
    let e = env().await;
    let req = Request::builder()
        .method(Method::GET)
        .uri("/oauth/assets/pages.css")
        .header(header::HOST, OAUTH_HOST)
        .body(Body::empty())
        .unwrap();
    let res = send(&e.app, req).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(
        header_str(&res.headers, header::CONTENT_TYPE),
        Some("text/css; charset=utf-8")
    );
    assert_eq!(
        header_str(&res.headers, header::X_CONTENT_TYPE_OPTIONS),
        Some("nosniff")
    );
    assert_eq!(
        header_str(&res.headers, header::CACHE_CONTROL),
        Some("no-store")
    );
    assert!(res.body.contains("body {"), "{}", res.body);
    assert!(!res.body.contains("url("), "no external or embedded asset");
    assert!(!res.body.contains("@import"));
}

#[tokio::test]
async fn new_routes_on_other_host_are_404() {
    let e = env().await;
    for (method, path) in [
        ("GET", "/oauth/assets/pages.css"),
        ("POST", "/oauth/login"),
        ("GET", "/oauth/login"),
        ("POST", "/oauth/login/totp"),
        ("GET", "/oauth/login/totp"),
        ("POST", "/oauth/consent"),
        ("GET", "/oauth/consent"),
    ] {
        for host in [Some(REST_HOST), Some("other.example"), None] {
            let mut req = Request::builder()
                .method(Method::from_bytes(method.as_bytes()).unwrap())
                .uri(path);
            if let Some(host) = host {
                req = req.header(header::HOST, host);
            }
            let res = send(&e.app, req.body(Body::empty()).unwrap()).await;
            assert_eq!(
                res.status,
                StatusCode::NOT_FOUND,
                "{method} {path} {host:?}"
            );
            assert!(res.body.is_empty(), "{method} {path} {host:?}");
            assert!(res.headers.get(header::ALLOW).is_none());
        }
    }
}

// ------------------------------------------ TOTP, consent and the code

fn scopes(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

/// The scopes `user` has consented to for `key`, if any.
async fn consented(e: &Env, user: UserId, key: IntegrationKeyId) -> Option<BTreeSet<String>> {
    let mut tx = e.store.begin().await.unwrap();
    let consent = tx.get_consent(user, key).await.unwrap();
    tx.rollback().await.unwrap();
    consent.map(|c| c.scopes)
}

async fn delete_key(e: &Env, key: IntegrationKeyId) {
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.delete_integration_key(key).await.unwrap());
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn totp_user_must_pass_totp() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    enable_totp(&e, user.id).await;

    // After the password alone: the TOTP page.
    let step = password_step(&e, &params(key, &[])).await;
    assert_totp_page(&step.res, false, "after the password");
    assert!(!session_row(&e, &step.session).await.unwrap().totp_passed);

    // The consent form with this session and its own token: refused, for
    // either decision, with no consent page and no redirect.
    for decision in ["allow", "deny"] {
        let res = post_consent(&e, &step, decision).await;
        assert_error_page(&res, StatusCode::FORBIDDEN, decision);
        assert!(!res.body.contains(CONSENT_FORM), "{decision}");
    }
    // A new authorization request with this session: the TOTP page again.
    let cookie = session_cookie(&e, &step.session);
    let res = send(&e.app, get_auth(&params(key, &[]), &[cookie.as_str()])).await;
    assert_totp_page(&res, false, "a new request with the session");
    assert!(set_cookies(&res).is_empty());

    // No code: the request is still pending (issuing a code takes it), and
    // no consent was stored.
    assert!(pending(&e, &step.request_id, &step.session).await);
    assert_eq!(consented(&e, user.id, key).await, None);
}

#[tokio::test]
async fn totp_accepted_once() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let secret = enable_totp(&e, user.id).await;
    let step = password_step(&e, &params(key, &[])).await;
    assert_totp_page(&step.res, false, "after the password");
    assert_eq!(
        header_str(&step.res.headers, header::CONTENT_SECURITY_POLICY),
        Some(csp_with("https://app.example.test").as_str())
    );
    let old = session_row(&e, &step.session).await.unwrap();
    // The sign-in is not complete after the password: no device cookie.
    let device_name = if e.dev_http {
        "signxline_device"
    } else {
        "__Host-signxline_device"
    };
    let device_prefix = format!("{device_name}=");
    assert!(
        !set_cookies(&step.res)
            .iter()
            .any(|c| c.starts_with(&device_prefix)),
        "{:?}",
        set_cookies(&step.res)
    );
    // A wrong code completes nothing: no cookie at all.
    let wrong = post_totp(&e, &step, "000000x").await;
    assert_totp_page(&wrong, true, "a wrong code");
    assert!(set_cookies(&wrong).is_empty());

    e.clock.advance(Duration::seconds(5));
    let code = code_at(&e, &secret, 0);
    let res = post_totp(&e, &step, &code).await;
    assert_next_step(&res, "the right code");
    // A new session cookie and a device cookie, and no other cookie.
    let new = cookie_value(&res, session_name(e.dev_http));
    assert_eq!(cookie_value(&res, device_name).len(), 64);
    assert_eq!(set_cookies(&res).len(), 2);
    assert_ne!(new, step.session);
    // The old session is gone. The new one has passed TOTP and ends when
    // the old one would have.
    assert!(session_row(&e, &step.session).await.is_none());
    let row = session_row(&e, &new).await.unwrap();
    assert_eq!(row.user_id, user.id);
    assert!(row.totp_passed);
    assert_eq!(row.totp_failures, 0);
    assert_eq!(row.created_at, t0());
    assert_eq!(row.expires_at, old.expires_at);
    // The request moved to the new session.
    assert!(pending(&e, &step.request_id, &new).await);
    assert!(!pending(&e, &step.request_id, &step.session).await);

    // The old session's form with the same code: nothing to accept.
    let again = post_totp(&e, &step, &code).await;
    assert_error_page(&again, StatusCode::BAD_REQUEST, "the old session again");
    assert!(again.body.contains(EXPIRED));

    // The new session goes on to the code.
    let next = step_of(new, res);
    assert_eq!(next.request_id, step.request_id);
    assert_ne!(next.csrf, step.csrf);
    let res = post_consent(&e, &next, "allow").await;
    code_from(&res, "allow after the code");
}

#[tokio::test]
async fn totp_replay_refused() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let secret = enable_totp(&e, user.id).await;
    let code = code_at(&e, &secret, 0);

    let first = password_step(&e, &params(key, &[])).await;
    let res = post_totp(&e, &first, &code).await;
    assert_next_step(&res, "the first use");

    // A new flow of the same user, the same code in the same step: wrong.
    let second = password_step(&e, &params(key, &[])).await;
    assert_totp_page(&second.res, false, "the second flow");
    let res = post_totp(&e, &second, &code).await;
    assert_totp_page(&res, true, "the same code again");
    assert!(set_cookies(&res).is_empty());
    assert_eq!(hidden(&res.body, "request_id"), second.request_id);
    assert_eq!(hidden(&res.body, "csrf"), second.csrf);
    let row = session_row(&e, &second.session).await.unwrap();
    assert!(!row.totp_passed);
    assert_eq!(row.totp_failures, 1);
    // The previous step's code, right but older than the step used: wrong.
    let res = post_totp(&e, &second, &code_at(&e, &secret, -1)).await;
    assert_totp_page(&res, true, "an earlier step");
    // The next step's code is accepted.
    let res = post_totp(&e, &second, &code_at(&e, &secret, 1)).await;
    assert_next_step(&res, "the next step");
}

#[tokio::test]
async fn totp_drift_accepted() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let secret = enable_totp(&e, user.id).await;
    // The code of the previous 30 s step, then of the next one, each in a
    // flow of its own (a step is accepted once).
    for offset in [-1, 1] {
        let step = password_step(&e, &params(key, &[])).await;
        let res = post_totp(&e, &step, &code_at(&e, &secret, offset)).await;
        assert_next_step(&res, &format!("offset {offset}"));
    }
    // Two steps ahead is outside the window: wrong.
    let step = password_step(&e, &params(key, &[])).await;
    let res = post_totp(&e, &step, &code_at(&e, &secret, 2)).await;
    assert_totp_page(&res, true, "two steps ahead");
}

#[tokio::test]
async fn five_wrong_totp_end_session() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let secret = enable_totp(&e, user.id).await;
    let step = password_step(&e, &params(key, &[])).await;

    // Four wrong ones: six digits of no step near the clock's, and values
    // that are not six ASCII digits. Each is counted.
    let wrong = wrong_code(&e, &secret);
    let wrongs = [wrong.as_str(), "12345", "1234567", "12a456"];
    for (n, code) in wrongs.into_iter().enumerate() {
        let res = post_totp(&e, &step, code).await;
        assert_totp_page(&res, true, code);
        assert!(set_cookies(&res).is_empty(), "{code}");
        let row = session_row(&e, &step.session).await.unwrap();
        assert_eq!(row.totp_failures, u32::try_from(n).unwrap() + 1, "{code}");
    }
    // The fifth: the session and its cookie are deleted, and the page says
    // to start again, with no form and no redirect.
    let res = post_totp(&e, &step, &wrong).await;
    assert_eq!(res.status, StatusCode::BAD_REQUEST, "{}", res.body);
    assert!(res.body.contains(RESTART), "{}", res.body);
    assert!(!res.body.contains("<form"));
    assert!(res.headers.get(header::LOCATION).is_none());
    assert_eq!(
        set_cookies(&res),
        ["signxline_session=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax"]
    );
    assert!(session_row(&e, &step.session).await.is_none());

    // A sixth, with the right code: the session is gone.
    let res = post_totp(&e, &step, &code_at(&e, &secret, 0)).await;
    assert_error_page(&res, StatusCode::BAD_REQUEST, "a sixth code");
    assert!(res.body.contains(EXPIRED), "{}", res.body);
    // No step was used up: the right code passes in a new flow.
    let step = password_step(&e, &params(key, &[])).await;
    let res = post_totp(&e, &step, &code_at(&e, &secret, 0)).await;
    assert_next_step(&res, "a new flow");
}

#[tokio::test]
async fn consent_page_lists_scopes() {
    let e = env().await;
    let name = r#"Acme <Sign> & "Co's""#;
    let key = add_key(&e, name, &[REDIRECT], true).await;
    add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let p = with(params(key, &[]), "scope", "signature cors impersonation");
    let step = password_step(&e, &p).await;
    assert_next_step(&step.res, "the consent page");

    let body = &step.res.body;
    let shown = "<strong>Acme &lt;Sign&gt; &amp; &quot;Co&#39;s&quot;</strong>";
    assert!(body.contains(shown), "{body}");
    assert!(!body.contains(name));
    // Each recognised scope of the request, and nothing else.
    let listed = "<ul>\n<li>impersonation</li>\n<li>signature</li>\n</ul>";
    assert!(body.contains(listed), "{body}");
    assert_eq!(body.matches("<li>").count(), 2);
    assert!(!body.contains("cors"));
    assert_eq!(hidden(body, "request_id"), step.request_id);
    assert_eq!(hidden(body, "csrf"), step.csrf);
}

#[tokio::test]
async fn consent_deny_redirects_access_denied() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let step = password_step(&e, &params(key, &[])).await;
    let res = post_consent(&e, &step, "deny").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
    assert_eq!(
        location(&res),
        "https://app.example.test/cb?error=access_denied&state=st-1"
    );
    assert!(set_cookies(&res).is_empty());
    assert!(res.body.is_empty());
    // The request is spent and no consent is stored: the form gets nothing
    // more.
    assert!(!pending(&e, &step.request_id, &step.session).await);
    assert_eq!(consented(&e, user.id, key).await, None);
    for decision in ["allow", "deny"] {
        let res = post_consent(&e, &step, decision).await;
        assert_error_page(&res, StatusCode::BAD_REQUEST, decision);
    }

    // Without `state`, none is echoed.
    let step = password_step(&e, &without(params(key, &[]), "state")).await;
    let res = post_consent(&e, &step, "deny").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
    assert_eq!(
        location(&res),
        "https://app.example.test/cb?error=access_denied"
    );

    // Any other decision: an error page, and the request stays pending.
    let step = password_step(&e, &params(key, &[])).await;
    for decision in ["", "Allow", "DENY", "maybe"] {
        let res = post_consent(&e, &step, decision).await;
        assert_error_page(&res, StatusCode::BAD_REQUEST, decision);
    }
    assert!(pending(&e, &step.request_id, &step.session).await);
}

#[tokio::test]
async fn consent_allow_widens() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let step = password_step(&e, &params(key, &[])).await;
    let res = post_consent(&e, &step, "allow").await;
    code_from(&res, "allow");
    assert_eq!(
        consented(&e, user.id, key).await,
        Some(scopes(&["signature"]))
    );

    // More scopes later, with the same session: the page again, and allow
    // widens the consent.
    let cookie = session_cookie(&e, &step.session);
    let cookies = [cookie.as_str()];
    let more = with(params(key, &[]), "scope", "impersonation signature");
    let res = send(&e.app, get_auth(&more, &cookies)).await;
    assert_next_step(&res, "more scopes");
    assert!(res.body.contains("<li>impersonation</li>"));
    let next = step_of(step.session.clone(), res);
    assert_eq!(next.csrf, step.csrf);
    let res = post_consent(&e, &next, "allow").await;
    code_from(&res, "allow more");
    assert_eq!(
        consented(&e, user.id, key).await,
        Some(scopes(&["impersonation", "signature"]))
    );

    // A request the consent covers: the code at once, with no page.
    for scope in ["signature", "impersonation", "signature impersonation"] {
        let p = with(params(key, &[]), "scope", scope);
        let res = send(&e.app, get_auth(&p, &cookies)).await;
        code_from(&res, scope);
    }
    // Consent is per key: another key asks again.
    let other = add_key(&e, "Other app", &[REDIRECT], true).await;
    let res = send(&e.app, get_auth(&params(other, &[]), &cookies)).await;
    assert_next_step(&res, "another key");
}

#[tokio::test]
async fn code_redirect_carries_state() {
    let e = env().await;
    // A public key, so with PKCE: the code keeps the challenge.
    let key = add_key(&e, "Test app", &[REDIRECT], false).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let step = password_step(&e, &params(key, &[])).await;
    let res = post_consent(&e, &step, "allow").await;
    assert_eq!(
        header_str(&res.headers, header::CACHE_CONTROL),
        Some("no-store")
    );
    let code = code_from(&res, "allow");
    assert_ne!(code, step.request_id);
    assert_ne!(code, step.session);
    let stored = stored_code(&e, &code).await.expect("the code is stored");
    assert_eq!(stored.integration_key_id, key);
    assert_eq!(stored.user_id, user.id);
    assert_eq!(stored.redirect_uri, REDIRECT);
    assert_eq!(stored.scopes, scopes(&["signature"]));
    assert_eq!(stored.code_challenge.as_deref(), Some(CHALLENGE));
    assert_eq!(stored.expires_at, t0() + Duration::minutes(2));

    // The request is spent: the same form again gets no code.
    assert!(!pending(&e, &step.request_id, &step.session).await);
    let again = post_consent(&e, &step, "allow").await;
    assert_error_page(&again, StatusCode::BAD_REQUEST, "the form posted again");

    // A registered URI with a query keeps it, `state` is percent-encoded,
    // and each code has a refresh family of its own.
    let with_query = "https://app.example.test/cb?tenant=a%20b";
    let other = add_key(&e, "Other app", &[with_query], true).await;
    let p = with(params(other, &[]), "redirect_uri", with_query);
    let p = with(p, "state", "a b&c");
    let step = password_step(&e, &p).await;
    let res = post_consent(&e, &step, "allow").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
    let loc = location(&res);
    let prefix = "https://app.example.test/cb?tenant=a%20b&code=";
    let rest = loc.strip_prefix(prefix).expect("the query is kept");
    let (second, state) = rest.split_once("&state=").unwrap();
    assert_eq!(state, "a%20b%26c");
    let second = stored_code(&e, second).await.expect("the second code");
    assert_eq!(second.redirect_uri, with_query);
    assert_eq!(second.code_challenge.as_deref(), Some(CHALLENGE));
    assert_ne!(second.refresh_family_id, stored.refresh_family_id);
}

#[tokio::test]
async fn loopback_redirect_takes_any_port() {
    // RFC 8252 §7.3 (D-0460): a native app listens on any free port, so a
    // registered loopback address matches on every port, and only there.
    let e = env().await;
    let registered = "http://127.0.0.1:47811/callback";
    let key = add_key(&e, "Desktop app", &[registered], false).await;
    add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let given = "http://127.0.0.1:50123/callback";
    let step = password_step(&e, &with(params(key, &[]), "redirect_uri", given)).await;
    let res = post_consent(&e, &step, "allow").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER, "{}", res.body);
    let loc = location(&res);
    let rest = loc
        .strip_prefix("http://127.0.0.1:50123/callback?code=")
        .unwrap_or_else(|| panic!("the port the app asked for: {loc}"));
    let (code, _) = rest.split_once("&state=").unwrap();
    // The code keeps the address with its port: the exchange must send it.
    let stored = stored_code(&e, code).await.expect("the code is stored");
    assert_eq!(stored.redirect_uri, given);
    // Everything but the port stays exact.
    for uri in [
        "http://127.0.0.1:50123/callback/",
        "http://127.0.0.1:50123/other",
        "http://[::1]:50123/callback",
        "http://localhost:50123/callback",
        "https://127.0.0.1:50123/callback",
        "http://127.0.0.1.evil.example/callback",
        "http://127.0.0.1:0/callback",
    ] {
        let p = with(params(key, &[]), "redirect_uri", uri);
        let res = send(&e.app, get_auth(&p, &[])).await;
        assert_error_page(&res, StatusCode::BAD_REQUEST, uri);
    }
}

#[tokio::test]
async fn deleted_key_between_steps_refused() {
    let e = env().await;
    add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let totp_user = add_user(&e, OTHER_EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let secret = enable_totp(&e, totp_user.id).await;

    // Deleted between the consent page and its POST.
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let step = password_step(&e, &params(key, &[])).await;
    assert_next_step(&step.res, "the consent page");
    delete_key(&e, key).await;
    for decision in ["allow", "deny"] {
        let res = post_consent(&e, &step, decision).await;
        assert_error_page(&res, StatusCode::BAD_REQUEST, decision);
    }

    // Deleted between the TOTP page and its POST: the right code gets an
    // error page, no redirect and no code.
    let key = add_key(&e, "Second app", &[REDIRECT], true).await;
    let step = password_step_as(&e, &params(key, &[]), OTHER_EMAIL).await;
    assert_totp_page(&step.res, false, "the TOTP page");
    delete_key(&e, key).await;
    let res = post_totp(&e, &step, &code_at(&e, &secret, 0)).await;
    assert_error_page(&res, StatusCode::BAD_REQUEST, "the TOTP step");
    // A new request for the deleted key, with the live session: the
    // unknown-client page.
    let cookie = session_cookie(&e, &step.session);
    let res = send(&e.app, get_auth(&params(key, &[]), &[cookie.as_str()])).await;
    assert_error_page(&res, StatusCode::BAD_REQUEST, "a new request");
}

// ---------------------------- the checks of the TOTP and consent forms

/// The CSRF cases of the form at `path`, posted with `a`'s session cookie
/// and request ID and the extra `field`: no token, an empty one, a wrong
/// one, `a`'s token twice, `b`'s token, and `a`'s token under `b`'s
/// cookie. Each is refused with `403`.
async fn assert_csrf_refused(e: &Env, path: &str, a: &Step, b: &Step, field: (&str, &str)) {
    let cookie_a = session_cookie(e, &a.session);
    let cookie_b = session_cookie(e, &b.session);
    let (own, other) = (cookie_a.as_str(), cookie_b.as_str());
    let (csrf_a, csrf_b) = (a.csrf.as_str(), b.csrf.as_str());
    let wrong = "A".repeat(43);
    let cases: [(&str, Vec<&str>, &str); 6] = [
        ("no token", vec![], own),
        ("an empty token", vec![""], own),
        ("a wrong token", vec![wrong.as_str()], own),
        ("the token twice", vec![csrf_a, csrf_a], own),
        ("another session's token", vec![csrf_b], own),
        ("the token under another cookie", vec![csrf_a], other),
    ];
    for (what, tokens, cookie) in cases {
        let mut form = vec![("request_id", a.request_id.as_str())];
        form.extend(tokens.into_iter().map(|t| ("csrf", t)));
        form.push(field);
        let res = send(&e.app, post_form(path, &form, &[cookie])).await;
        assert_error_page(&res, StatusCode::FORBIDDEN, &format!("{path}: {what}"));
    }
    // A body that is not a form carries no token.
    let req = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, OAUTH_HOST)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie_a.as_str())
        .body(Body::from(format!(r#"{{"csrf":"{}"}}"#, a.csrf)))
        .unwrap();
    let res = send(&e.app, req).await;
    assert_error_page(&res, StatusCode::FORBIDDEN, &format!("{path}: JSON"));
}

/// Sets `user`'s status to disabled.
async fn disable(e: &Env, user: &User) {
    let disabled = User {
        status: UserStatus::Disabled,
        ..user.clone()
    };
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_user(&disabled).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn totp_step_refuses_bad_csrf() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let secret = enable_totp(&e, user.id).await;
    let a = password_step(&e, &params(key, &[])).await;
    let b = password_step(&e, &params(key, &[])).await;
    // With the right code each time: only the token is wrong.
    let code = code_at(&e, &secret, 0);
    let field = ("code", code.as_str());
    assert_csrf_refused(&e, "/oauth/login/totp", &a, &b, field).await;

    // Nothing changed: no failure counted, nothing passed, the request
    // still bound to `a`, and the right token with the code goes on.
    let row = session_row(&e, &a.session).await.unwrap();
    assert_eq!(row.totp_failures, 0);
    assert!(!row.totp_passed);
    assert!(pending(&e, &a.request_id, &a.session).await);
    let res = post_totp(&e, &a, &code).await;
    assert_next_step(&res, "the right token");
}

#[tokio::test]
async fn consent_refuses_bad_csrf() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let a = password_step(&e, &params(key, &[])).await;
    let b = password_step(&e, &params(key, &[])).await;
    assert_csrf_refused(&e, "/oauth/consent", &a, &b, ("decision", "allow")).await;
    assert_csrf_refused(&e, "/oauth/consent", &a, &b, ("decision", "deny")).await;

    // Nothing changed: no consent, the request still pending, and the right
    // token goes on to the code.
    assert_eq!(consented(&e, user.id, key).await, None);
    assert!(pending(&e, &a.request_id, &a.session).await);
    let res = post_consent(&e, &a, "allow").await;
    code_from(&res, "the right token");
}

#[tokio::test]
async fn steps_need_their_session_and_request() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let totp_user = add_user(&e, OTHER_EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let secret = enable_totp(&e, totp_user.id).await;
    let consent_a = password_step(&e, &params(key, &[])).await;
    let consent_b = password_step(&e, &params(key, &[])).await;
    let totp_a = password_step_as(&e, &params(key, &[]), OTHER_EMAIL).await;
    let totp_b = password_step_as(&e, &params(key, &[]), OTHER_EMAIL).await;
    let code = code_at(&e, &secret, 0);

    let cases = [
        (
            "/oauth/login/totp",
            &totp_a,
            &totp_b,
            ("code", code.as_str()),
        ),
        (
            "/oauth/consent",
            &consent_a,
            &consent_b,
            ("decision", "allow"),
        ),
    ];
    for (path, a, b, field) in cases {
        let cookie = session_cookie(&e, &a.session);
        let id_a = a.request_id.as_str();
        let id_b = b.request_id.as_str();
        let csrf = a.csrf.as_str();
        for (what, form, cookies) in [
            (
                "no session cookie",
                vec![("request_id", id_a), ("csrf", csrf), field],
                vec![],
            ),
            (
                "another session's request",
                vec![("request_id", id_b), ("csrf", csrf), field],
                vec![cookie.as_str()],
            ),
            (
                "no request ID",
                vec![("csrf", csrf), field],
                vec![cookie.as_str()],
            ),
        ] {
            let res = send(&e.app, post_form(path, &form, &cookies)).await;
            let what = format!("{path}: {what}");
            assert_error_page(&res, StatusCode::BAD_REQUEST, &what);
            assert!(res.body.contains(EXPIRED), "{what}");
        }
        // Both requests stay pending, each bound to its own session.
        assert!(pending(&e, &a.request_id, &a.session).await, "{path}");
        assert!(pending(&e, &b.request_id, &b.session).await, "{path}");
        assert!(!pending(&e, &b.request_id, &a.session).await, "{path}");
    }
    // No wrong code was counted.
    for step in [&totp_a, &totp_b] {
        let row = session_row(&e, &step.session).await.unwrap();
        assert_eq!(row.totp_failures, 0);
        assert!(!row.totp_passed);
    }

    // A session deleted in the store between the page and its POST: an
    // error page, no code and no redirect.
    let hash = random::hash(&consent_a.session);
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.delete_login_session(hash).await.unwrap());
    tx.commit().await.unwrap();
    let res = post_consent(&e, &consent_a, "allow").await;
    assert_error_page(&res, StatusCode::BAD_REQUEST, "a deleted session");
    assert!(res.body.contains(EXPIRED));
}

#[tokio::test]
async fn disabled_user_between_steps_refused() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let totp_user = add_user(&e, OTHER_EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let secret = enable_totp(&e, totp_user.id).await;
    let consent = password_step(&e, &params(key, &[])).await;
    let totp = password_step_as(&e, &params(key, &[]), OTHER_EMAIL).await;
    disable(&e, &user).await;
    disable(&e, &totp_user).await;

    let code = code_at(&e, &secret, 0);
    let answers = [
        (
            "consent",
            &consent,
            post_consent(&e, &consent, "allow").await,
        ),
        ("TOTP", &totp, post_totp(&e, &totp, &code).await),
    ];
    for (what, step, res) in answers {
        assert_eq!(res.status, StatusCode::BAD_REQUEST, "{what}: {}", res.body);
        assert!(res.body.contains(EXPIRED), "{what}");
        assert!(res.headers.get(header::LOCATION).is_none(), "{what}");
        // The session row is deleted, and so is its cookie.
        assert!(session_row(&e, &step.session).await.is_none(), "{what}");
        assert_eq!(
            set_cookies(&res),
            ["signxline_session=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax"],
            "{what}"
        );
    }
    assert_eq!(consented(&e, user.id, key).await, None);
}

// ------------------------------------------------------------------ logout

/// The heading of the signed-out page.
const SIGNED_OUT: &str = "<h1>Signed out</h1>";

/// `GET path`, with the query `p` when it is not empty, and `cookies`.
fn get_logout(path: &str, p: &[(&str, &str)], cookies: &[&str]) -> Request<Body> {
    let uri = if p.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{}", urlencoded(p))
    };
    let mut req = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .header(header::HOST, OAUTH_HOST);
    for c in cookies {
        req = req.header(header::COOKIE, *c);
    }
    req.body(Body::empty()).unwrap()
}

/// The `Set-Cookie` that deletes the session cookie.
fn session_deleted(dev_http: bool) -> String {
    let attrs = if dev_http {
        "; Path=/; HttpOnly; SameSite=Lax"
    } else {
        "; Path=/; Secure; HttpOnly; SameSite=Lax"
    };
    format!("{}=; Max-Age=0{attrs}", session_name(dev_http))
}

/// The signed-out page: `200`, the headers of every page under the policy
/// that names no client, no redirect, and the session cookie deleted.
fn assert_signed_out(e: &Env, res: &Res, what: &str) {
    assert_page(res, what);
    assert_eq!(
        header_str(&res.headers, header::CONTENT_SECURITY_POLICY),
        Some(CSP_SELF),
        "{what}"
    );
    assert!(res.body.contains(SIGNED_OUT), "{what}: {}", res.body);
    assert!(!res.body.contains("<form"), "{what}");
    assert_eq!(set_cookies(res), [session_deleted(e.dev_http)], "{what}");
}

/// A logout redirect to `expected`: `302`, no body, no-store, and the
/// session cookie deleted.
fn assert_logout_redirect(e: &Env, res: &Res, expected: &str, what: &str) {
    assert_eq!(res.status, StatusCode::FOUND, "{what}: {}", res.body);
    assert_eq!(location(res), expected, "{what}");
    assert!(res.body.is_empty(), "{what}");
    assert_eq!(
        header_str(&res.headers, header::CACHE_CONTROL),
        Some("no-store"),
        "{what}"
    );
    assert_eq!(set_cookies(res), [session_deleted(e.dev_http)], "{what}");
}

#[tokio::test]
async fn logout_deletes_session() {
    for dev_http in [true, false] {
        let e = env_with(dev_http).await;
        let key = add_key(&e, "Test app", &[REDIRECT], true).await;
        let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
        let session = live_session(&e, user.id).await;
        let other = live_session(&e, user.id).await;
        let cookie = session_cookie(&e, session.expose());
        let cookies = [cookie.as_str()];

        // Signed in: the next step, with no login form.
        let res = send(&e.app, get_auth(&params(key, &[]), &cookies)).await;
        assert_consent_page(&res, "before logout");

        let res = send(&e.app, get_logout("/logout", &[], &cookies)).await;
        assert_signed_out(&e, &res, "logout");
        // The session row is gone; another session of the user is not.
        assert!(session_row(&e, session.expose()).await.is_none());
        assert!(session_row(&e, other.expose()).await.is_some());
        // The next authorization request with the old cookie is back at the
        // sign-in form.
        let s = start(&e, &params(key, &[]), &cookies).await;
        assert!(s.page.body.contains("action=\"/oauth/login\""));

        // Without a cookie, or with an unknown one: the same page, and the
        // cookie is deleted all the same.
        let unknown = session_cookie(&e, random::token().expose());
        for (what, cookies) in [("no cookie", vec![]), ("unknown", vec![unknown.as_str()])] {
            let res = send(&e.app, get_logout("/logout", &[], &cookies)).await;
            assert_signed_out(&e, &res, what);
        }
        assert!(session_row(&e, other.expose()).await.is_some());
    }
}

#[tokio::test]
async fn logout_redirects_only_to_registered_uri() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let other_uri = "https://other.example.test/cb";
    let other = add_key(&e, "Other app", &[other_uri], true).await;
    let key_id = key.to_string();
    let other_id = other.to_string();
    let unknown_id = IntegrationKeyId::new().to_string();
    let (k, o, u) = (key_id.as_str(), other_id.as_str(), unknown_id.as_str());
    let mode = ("response_mode", "logout_redirect");
    let cases: Vec<(&str, Vec<(&str, &str)>)> = vec![
        (
            "an unregistered URI",
            vec![
                ("client_id", k),
                ("redirect_uri", "https://evil.example/cb"),
                mode,
            ],
        ),
        (
            "a near miss",
            vec![
                ("client_id", k),
                ("redirect_uri", "https://app.example.test/cb/"),
                mode,
            ],
        ),
        (
            "another key's URI",
            vec![("client_id", k), ("redirect_uri", other_uri), mode],
        ),
        (
            "this key's URI under the other key",
            vec![("client_id", o), ("redirect_uri", REDIRECT), mode],
        ),
        ("no client_id", vec![("redirect_uri", REDIRECT), mode]),
        (
            "an unknown client_id",
            vec![("client_id", u), ("redirect_uri", REDIRECT), mode],
        ),
        (
            "a client_id that is no key ID",
            vec![
                ("client_id", "not-a-guid"),
                ("redirect_uri", REDIRECT),
                mode,
            ],
        ),
        ("no redirect_uri", vec![("client_id", k), mode]),
        (
            "client_id twice",
            vec![
                ("client_id", k),
                ("client_id", k),
                ("redirect_uri", REDIRECT),
                mode,
            ],
        ),
        (
            "redirect_uri twice",
            vec![
                ("client_id", k),
                ("redirect_uri", REDIRECT),
                ("redirect_uri", REDIRECT),
                mode,
            ],
        ),
        (
            "response_mode twice",
            vec![("client_id", k), ("redirect_uri", REDIRECT), mode, mode],
        ),
        (
            "another response_mode",
            vec![
                ("client_id", k),
                ("redirect_uri", REDIRECT),
                ("response_mode", "LOGOUT_REDIRECT"),
            ],
        ),
    ];
    for (what, p) in cases {
        let res = send(&e.app, get_logout("/logout", &p, &[])).await;
        assert_signed_out(&e, &res, what);
        // Nothing of the request is shown.
        assert!(!res.body.contains("example"), "{what}");
    }
}

#[tokio::test]
async fn logout_redirect_adds_logout_request() {
    let e = env().await;
    let with_query = "https://app.example.test/cb?tenant=a%20b";
    let key = add_key(&e, "Test app", &[REDIRECT, with_query], true).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let session = live_session(&e, user.id).await;
    let cookie = session_cookie(&e, session.expose());
    let key_id = key.to_string();
    let mode = ("response_mode", "logout_redirect");

    // With the session cookie: the session ends and the browser goes back.
    let p = [
        ("client_id", key_id.as_str()),
        ("redirect_uri", REDIRECT),
        mode,
    ];
    let res = send(&e.app, get_logout("/logout", &p, &[cookie.as_str()])).await;
    assert_logout_redirect(
        &e,
        &res,
        "https://app.example.test/cb?error=logout_request",
        "a URI without a query",
    );
    assert!(session_row(&e, session.expose()).await.is_none());

    // A URI with a query keeps it and gets `&`; `response_type` and
    // `scope` are ignored.
    let p = [
        ("response_type", "code"),
        ("scope", "signature"),
        ("client_id", key_id.as_str()),
        ("redirect_uri", with_query),
        mode,
    ];
    let res = send(&e.app, get_logout("/logout", &p, &[])).await;
    assert_logout_redirect(
        &e,
        &res,
        "https://app.example.test/cb?tenant=a%20b&error=logout_request",
        "a URI with a query",
    );
}

#[tokio::test]
async fn logout_without_response_mode_shows_page() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let key_id = key.to_string();
    let base = [("client_id", key_id.as_str()), ("redirect_uri", REDIRECT)];
    for (what, mode) in [("no response_mode", None), ("an empty one", Some(""))] {
        let mut p = base.to_vec();
        if let Some(mode) = mode {
            p.push(("response_mode", mode));
        }
        let res = send(&e.app, get_logout("/logout", &p, &[])).await;
        assert_signed_out(&e, &res, what);
    }
    // With `response_type` and `scope` too: the page.
    let mut p = base.to_vec();
    p.extend([("response_type", "code"), ("scope", "signature")]);
    let res = send(&e.app, get_logout("/logout", &p, &[])).await;
    assert_signed_out(&e, &res, "response_type and scope");
}

#[tokio::test]
async fn logout_on_both_paths() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let key_id = key.to_string();
    let redirect = [
        ("client_id", key_id.as_str()),
        ("redirect_uri", REDIRECT),
        ("response_mode", "logout_redirect"),
    ];
    let mut answers = Vec::new();
    for path in ["/logout", "/oauth/logout"] {
        // The page, ending a session.
        let session = live_session(&e, user.id).await;
        let cookie = session_cookie(&e, session.expose());
        let page = send(&e.app, get_logout(path, &[], &[cookie.as_str()])).await;
        assert_signed_out(&e, &page, path);
        assert!(session_row(&e, session.expose()).await.is_none(), "{path}");

        // The redirect, ending a session.
        let session = live_session(&e, user.id).await;
        let cookie = session_cookie(&e, session.expose());
        let res = send(&e.app, get_logout(path, &redirect, &[cookie.as_str()])).await;
        assert_logout_redirect(
            &e,
            &res,
            "https://app.example.test/cb?error=logout_request",
            path,
        );
        assert!(session_row(&e, session.expose()).await.is_none(), "{path}");
        answers.push((page.body, page.headers, res.headers));
    }
    // The same answers on both.
    assert_eq!(answers[0], answers[1]);

    // Off the OAuth host: 404 on both.
    for path in ["/logout", "/oauth/logout"] {
        let req = Request::builder()
            .method(Method::GET)
            .uri(path)
            .header(header::HOST, REST_HOST)
            .body(Body::empty())
            .unwrap();
        let res = send(&e.app, req).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND, "{path}");
        assert!(res.body.is_empty(), "{path}");
    }
}

#[tokio::test]
async fn totp_step_refused_without_totp() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let step = password_step(&e, &params(key, &[])).await;
    assert_next_step(&step.res, "the consent page");
    let res = post_totp(&e, &step, "123456").await;
    assert_error_page(&res, StatusCode::FORBIDDEN, "a user without TOTP");
    // Nothing changed: nothing counted or passed, the request still pending.
    let row = session_row(&e, &step.session).await.unwrap();
    assert_eq!(row.totp_failures, 0);
    assert!(!row.totp_passed);
    assert!(pending(&e, &step.request_id, &step.session).await);
}

fn oidc_get(path: &str, cookie: &str) -> Request<Body> {
    Request::get(path)
        .header(header::HOST, OAUTH_HOST)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}
#[tokio::test]
async fn oidc_disabled() {
    let e = env().await;
    let key = add_key(&e, "test", &[REDIRECT], true).await;
    let login = send(&e.app, get_auth(&params(key, &[]), &[])).await;
    assert!(login.body.contains("Sign in"));
    assert!(!login.body.contains("/oauth/signup"));
    for path in [
        "/oauth/oidc/start",
        "/oauth/oidc/callback",
        "/oauth/signup",
        "/oauth/signup/finish",
    ] {
        assert_eq!(send(&e.app, oidc_get(path, "")).await.status, 404);
    }
}

#[cfg(all(feature = "oidc-testing", debug_assertions))]
mod federation {
    use super::*;
    use signxline_oauth::oidc::{
        OidcConfig,
        testing::{ID, ISSUER, Provider},
    };
    async fn setup() -> (Env, Provider) {
        configured(false).await
    }
    #[tokio::test]
    async fn signup_provider() {
        for case in ["verified", "missing", "wrong", "linked", "expired"] {
            let (e, p) = configured(true).await;
            let link = random::token();
            let mut tx = e.store.begin().await.unwrap();
            tx.insert_signup(&signxline_store::Signup {
                id: Uuid::new_v4(),
                email: "User@example.org".into(),
                token_hash: random::hash(link.expose()),
                created_at: t0(),
                expires_at: t0() + Duration::days(1),
                used_at: None,
                provider: None,
            })
            .await
            .unwrap();
            tx.commit().await.unwrap();
            match case {
                "linked" => {
                    let u = add_user(&e, "other@example.org", None, UserStatus::Active).await;
                    let mut tx = e.store.begin().await.unwrap();
                    assert!(
                        tx.insert_identity(&signxline_store::Identity {
                            issuer: ISSUER.into(),
                            subject: "user".into(),
                            user_id: u.id,
                            linked_at: t0()
                        })
                        .await
                        .unwrap()
                    );
                    tx.commit().await.unwrap();
                }
                "missing" => p.edit(|s| {
                    s.claims.as_object_mut().unwrap().remove("email_verified");
                }),
                "wrong" => p.edit(|s| s.claims["email"] = json!("other@example.org")),
                _ => {}
            }
            let path = "/oauth/signup/finish";
            let first = send(&e.app, oidc_get(path, "")).await;
            let cookie = set_cookies(&first)[0].split(';').next().unwrap();
            let review = send(
                &e.app,
                post_form(
                    path,
                    &[
                        ("csrf", &hidden(&first.body, "csrf")),
                        ("link", link.expose()),
                    ],
                    &[cookie],
                ),
            )
            .await;
            assert!(!review.body.contains("Choose a password"));
            let pre = pre_cookie(&e, &cookie_value(&review, pre_name(true)));
            let id = review
                .body
                .split("request_id=")
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap();
            let callback = attempt(&e, &p, &pre, id).await;
            let page = send(&e.app, oidc_get(&callback, &pre)).await;
            assert!(
                e.store
                    .begin()
                    .await
                    .unwrap()
                    .find_user_by_email("user@example.org")
                    .await
                    .unwrap()
                    .is_none()
            );
            if case == "linked" {
                assert!(page.body.contains("already have"));
                continue;
            }
            if matches!(case, "missing" | "wrong") {
                assert!(page.body.contains("must verify"));
                continue;
            }
            let csrf = hidden(&page.body, "csrf");
            let form = [
                ("csrf", csrf.as_str()),
                ("create", "true"),
                ("provider", "true"),
                ("name", "Ada"),
                ("account", "Test"),
            ];
            if case == "expired" {
                e.clock.advance(Duration::minutes(10))
            }
            let result = send(&e.app, post_form(path, &form, &[&pre])).await;
            if case == "expired" {
                assert!(result.body.contains("no longer valid"));
                continue;
            }
            assert!(result.body.contains("account is ready"), "{}", result.body);
            let mut tx = e.store.begin().await.unwrap();
            let u = tx
                .find_user_by_email("user@example.org")
                .await
                .unwrap()
                .unwrap();
            assert!(u.password_hash.is_none());
            assert_eq!(
                tx.identity(ISSUER, "user").await.unwrap().unwrap().user_id,
                u.id
            );
        }
    }
    async fn configured(signup: bool) -> (Env, Provider) {
        build(signup, true).await
    }
    /// A server that has no provider of its own.
    async fn own_only() -> Env {
        build(false, false).await.0
    }
    async fn build(signup: bool, server: bool) -> (Env, Provider) {
        let mut e = env().await;
        let p = Provider::default();
        let clock: Arc<dyn Clock> = e.clock.clone();
        let config = OidcConfig {
            name: "Test".into(),
            password_login: !signup,
            issuer: ISSUER.into(),
            client_id: ID.into(),
            client_secret: Some(Secret("secret".into())),
            ..Default::default()
        }
        .check(false, Some(&"https://auth.example".parse().unwrap()))
        .unwrap();
        let state = Arc::new(OAuthState {
            signup: signxline_oauth::signup::Config {
                enabled: signup,
                quotas: Some(Default::default()),
                ..Default::default()
            },
            oidc: server.then(|| Arc::new(config)),
            account_oidc: Some(signxline_oauth::oidc::AccountProviders::new(
                "https://auth.example".parse().unwrap(),
                false,
                false,
            )),
            store: e.store.clone(),
            keyring: e.ring.clone(),
            token_keys: TokenKeys::new(e.store.clone(), e.ring.clone(), clock.clone()),
            clock,
            hosts: HostsConfig {
                oauth: vec![OAUTH_HOST.into(), "other.example".into()],
                rest: vec![REST_HOST.into()],
            },
            limits: LimitsConfig::default(),
            dev_http: true,
            scope_log: ScopeLog::default(),
            limiter: Limiter::default(),
        });
        e.app = router(state.clone())
            .merge(signxline_oauth::console::login_router(state))
            .layer(axum::Extension(p.clone()))
            .layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
        (e, p)
    }
    async fn attempt(e: &Env, p: &Provider, cookie: &str, id: &str) -> String {
        attempt_with(e, p, cookie, id, false).await
    }
    async fn attempt_with(e: &Env, p: &Provider, cookie: &str, id: &str, prompt: bool) -> String {
        let res = send(
            &e.app,
            oidc_get(&format!("/oauth/oidc/start?request_id={id}"), cookie),
        )
        .await;
        assert!(res.status.is_redirection(), "{}", res.status);
        let params = url::Url::parse(location(&res))
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect::<std::collections::HashMap<_, _>>();
        // The provider is asked for a fresh sign-in only if the client asked.
        for (name, value) in [("prompt", "login"), ("max_age", "0")] {
            let sent = params.get(name).map(String::as_str);
            assert_eq!(sent, prompt.then_some(value), "{name}");
        }
        p.edit(|s| {
            s.claims["nonce"] = json!(params["nonce"]);
            s.claims["iat"] = json!(t0().unix_timestamp());
            s.claims["exp"] = json!(t0().unix_timestamp() + 600);
        });
        format!(
            "/oauth/oidc/callback?state={}&code=testcode",
            params["state"]
        )
    }
    /// Gives the account a provider for `example.org`.
    async fn own_provider(e: &Env, issuer: &str, required: bool) {
        let sealed = e.ring.seal_secret(
            signxline_core::SecretPurpose::LoginProvider,
            &e.account.to_string(),
            b"secret",
        );
        let mut tx = e.store.begin().await.unwrap();
        let lock = tx.change_rights(e.account).await.unwrap();
        let provider = signxline_store::AccountProvider {
            account: e.account,
            name: "Acme & Co".into(),
            issuer: issuer.into(),
            client_id: ID.into(),
            client_secret: sealed,
            secret_in_body: false,
            required,
            domains: vec!["example.org".into()],
            revision: uuid::Uuid::new_v4(),
        };
        assert!(tx.set_account_provider(&lock, &provider).await.unwrap());
        tx.commit().await.unwrap();
    }
    async fn link(e: &Env, user: UserId) {
        let mut tx = e.store.begin().await.unwrap();
        let identity = signxline_store::Identity {
            issuer: ISSUER.into(),
            subject: "user".into(),
            user_id: user,
            linked_at: t0(),
        };
        assert!(tx.insert_identity(&identity).await.unwrap());
        tx.commit().await.unwrap();
    }
    /// The sign-in up to the callback address with its state.
    async fn own_attempt(e: &Env, p: &Provider, cookie: &str, id: &str) -> String {
        let at = format!("{id}&account={}", e.account);
        let path = attempt(e, p, cookie, &at).await;
        path.replace("/callback?", &format!("/callback/{}?", e.account))
    }
    async fn begun(e: &Env) -> (String, String) {
        let key = add_key(e, "Test app", &[REDIRECT], true).await;
        let s = start(e, &params(key, &[]), &[]).await;
        (pre_cookie(e, &s.pre), s.request_id)
    }

    #[tokio::test]
    async fn organisation_page() {
        let (e, _) = setup().await;
        let key = add_key(&e, "Test app", &[REDIRECT], true).await;
        let page = send(&e.app, get_auth(&params(key, &[]), &[])).await;
        assert!(!page.body.contains("your organisation"));
        own_provider(&e, ISSUER, false).await;
        let page = send(&e.app, get_auth(&params(key, &[]), &[])).await;
        assert!(page.body.contains("Sign in with your organisation"));
        let c = pre_cookie(&e, &cookie_value(&page, pre_name(true)));
        let id = hidden(&page.body, "request_id");
        let path = "/oauth/oidc/organisation";
        let asked = format!("{path}?request_id={id}");
        assert_eq!(send(&e.app, oidc_get(&asked, "")).await.status, 403);
        let other = format!("{path}?request_id=other");
        assert_eq!(send(&e.app, oidc_get(&other, &c)).await.status, 400);
        let form = send(&e.app, oidc_get(&asked, &c)).await;
        assert_eq!(form.status, 200);
        let csrf = hidden(&form.body, "csrf");
        let find = async |email: &str, csrf: &str| {
            let fields = [
                ("request_id", id.as_str()),
                ("csrf", csrf),
                ("email", email),
            ];
            send(&e.app, post_form(path, &fields, &[&c])).await
        };
        assert_eq!(find("a@example.org", "wrong").await.status, 403);
        // Nobody has a user. The domain alone decides.
        let found = find(" Anna@EXAMPLE.org ", &csrf).await;
        assert!(found.body.contains("Continue with Acme &amp; Co"));
        let to = format!("request_id={id}&amp;account={}", e.account);
        assert!(found.body.contains(&to), "{}", found.body);
        for email in ["a@sub.example.org", "<b>@example.com", ""] {
            let none = find(email, &csrf).await;
            assert!(none.body.contains("No organisation here"));
            assert!(!none.body.contains("<b>"));
        }
    }

    /// It counts for its own domains, whatever it says and whoever is linked.
    #[tokio::test]
    async fn own_provider_keeps_to_its_domains() {
        let (e, p) = setup().await;
        own_provider(&e, ISSUER, false).await;
        let inside = add_user(&e, "USER@example.org", None, UserStatus::Active).await;
        let outside = add_user(&e, "boss@example.com", None, UserStatus::Active).await;
        let mut tx = e.store.begin().await.unwrap();
        for id in [inside.id, outside.id] {
            tx.permit_identity(id, t0() + Duration::days(1))
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
        let (c, id) = begun(&e).await;
        p.edit(|s| s.claims["email"] = json!("boss@example.com"));
        let path = own_attempt(&e, &p, &c, &id).await;
        assert_eq!(send(&e.app, oidc_get(&path, &c)).await.status, 403);
        link(&e, outside.id).await;
        p.edit(|s| s.claims["email"] = json!("user@example.org"));
        let path = own_attempt(&e, &p, &c, &id).await;
        assert_eq!(send(&e.app, oidc_get(&path, &c)).await.status, 403);
        // The server's own provider may.
        let path = attempt(&e, &p, &c, &id).await;
        assert_consent_page(&send(&e.app, oidc_get(&path, &c)).await, "server");

        let (e, p) = setup().await;
        own_provider(&e, ISSUER, false).await;
        let u = add_user(&e, "USER@example.org", None, UserStatus::Active).await;
        let (c, id) = begun(&e).await;
        let path = own_attempt(&e, &p, &c, &id).await;
        // An existing user needs the operator's permission here too.
        assert_eq!(send(&e.app, oidc_get(&path, &c)).await.status, 403);
        let mut tx = e.store.begin().await.unwrap();
        tx.permit_identity(u.id, t0() + Duration::days(1))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let path = own_attempt(&e, &p, &c, &id).await;
        assert_consent_page(&send(&e.app, oidc_get(&path, &c)).await, "own");
        p.edit(|s| {
            let form = s.requests.iter().rfind(|r| r.url().path() == "/token");
            let body = form.unwrap().body().unwrap().as_bytes().unwrap();
            let sent = url::form_urlencoded::parse(body)
                .find(|(name, _)| name == "redirect_uri")
                .unwrap();
            let expected = format!("https://auth.example/oauth/oidc/callback/{}", e.account);
            assert_eq!(sent.1, expected);
        });
        // Once the domain is taken away, the link alone doesn't help.
        let mut tx = e.store.begin().await.unwrap();
        let lock = tx.change_rights(e.account).await.unwrap();
        let mut provider = tx.account_provider(e.account).await.unwrap().unwrap();
        provider.domains = vec!["example.net".into()];
        assert!(tx.set_account_provider(&lock, &provider).await.unwrap());
        tx.commit().await.unwrap();
        let (c, id) = begun(&e).await;
        let path = own_attempt(&e, &p, &c, &id).await;
        assert_eq!(send(&e.app, oidc_get(&path, &c)).await.status, 403);
    }

    /// A code that another provider gave never reaches this one (RFC 9700 §4.4).
    #[tokio::test]
    async fn providers_dont_mix() {
        let (e, p) = setup().await;
        own_provider(&e, ISSUER, false).await;
        let (c, id) = begun(&e).await;
        let own = own_attempt(&e, &p, &c, &id).await;
        let server = own.replace(&format!("/{}?", e.account), "?");
        assert_ne!(own, server);
        assert_eq!(send(&e.app, oidc_get(&server, &c)).await.status, 403);
        let server = attempt(&e, &p, &c, &id).await;
        let own = server.replace("/callback?", &format!("/callback/{}?", e.account));
        assert_eq!(send(&e.app, oidc_get(&own, &c)).await.status, 403);
        assert_eq!(p.counts()[1], 0, "no code was sent anywhere");
        for account in ["x", &AccountId::new().to_string()] {
            let path = format!("/oauth/oidc/start?request_id={id}&account={account}");
            assert_eq!(send(&e.app, oidc_get(&path, &c)).await.status, 400);
        }
    }

    /// A sign-in belongs to the settings that it began with.
    #[tokio::test]
    async fn replaced_provider() {
        let (e, p) = setup().await;
        own_provider(&e, ISSUER, false).await;
        let u = add_user(&e, "user@example.org", None, UserStatus::Active).await;
        link(&e, u.id).await;
        let (c, id) = begun(&e).await;
        let path = own_attempt(&e, &p, &c, &id).await;
        // Everything is the same but the revision, also the time.
        own_provider(&e, ISSUER, false).await;
        assert_eq!(send(&e.app, oidc_get(&path, &c)).await.status, 403);
        assert_eq!(p.counts()[1], 0, "the code went nowhere");
        let asked = p.counts()[0];
        let path = own_attempt(&e, &p, &c, &id).await;
        assert_eq!(p.counts()[0], asked + 1, "the old client is gone");

        // Replaced while the provider answers.
        let [started, gate] = [(); 2].map(|_| Arc::new(tokio::sync::Notify::new()));
        p.edit(|s| {
            s.token_started = Some(started.clone());
            s.gate = Some(gate.clone());
        });
        let (r, ()) = tokio::join!(send(&e.app, oidc_get(&path, &c)), async {
            started.notified().await;
            own_provider(&e, ISSUER, false).await;
            p.edit(|s| s.gate = None);
            gate.notify_one();
        });
        assert_eq!(r.status, 403);
        assert!(set_cookies(&r).iter().all(|c| !c.contains("session=")));
    }

    /// Only a server with a provider sends people to the host it knows.
    #[tokio::test]
    async fn no_provider_no_redirect() {
        let e = own_only().await;
        let key = add_key(&e, "Test app", &[REDIRECT], true).await;
        let open = async || {
            let mut req = get_auth(&params(key, &[]), &[]);
            let host = header::HeaderValue::from_static("other.example");
            req.headers_mut().insert(header::HOST, host);
            send(&e.app, req).await
        };
        let page = open().await;
        assert_eq!(page.status, 200);
        assert!(!page.body.contains("your organisation"));
        own_provider(&e, ISSUER, false).await;
        let r = open().await;
        assert!(location(&r).starts_with("https://auth.example/oauth/auth?"));
    }

    /// A sign-up link that was sent before doesn't get around it.
    #[tokio::test]
    async fn signup_of_a_required_domain() {
        let (e, _) = configured(true).await;
        let link = random::token();
        let mut tx = e.store.begin().await.unwrap();
        tx.insert_signup(&signxline_store::Signup {
            id: Uuid::new_v4(),
            email: "new@Example.org".into(),
            token_hash: random::hash(link.expose()),
            created_at: t0(),
            expires_at: t0() + Duration::days(1),
            used_at: None,
            provider: None,
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
        own_provider(&e, ISSUER, true).await;
        let path = "/oauth/signup/finish";
        let first = send(&e.app, oidc_get(path, "")).await;
        let cookie = set_cookies(&first)[0].split(';').next().unwrap();
        let csrf = hidden(&first.body, "csrf");
        let form = [
            ("csrf", csrf.as_str()),
            ("link", link.expose()),
            ("create", "true"),
            ("name", "Ada"),
            ("account", "Test"),
            ("password", "a long enough passphrase"),
        ];
        let r = send(&e.app, post_form(path, &form, &[cookie])).await;
        assert!(!r.body.contains("account is ready"), "{}", r.body);
        let mut tx = e.store.begin().await.unwrap();
        let user = tx.find_user_by_email("new@example.org").await.unwrap();
        assert!(user.is_none());
    }

    #[tokio::test]
    async fn own_provider_required() {
        let (e, p) = setup().await;
        let password = "correct horse";
        let u = add_user(&e, "user@example.org", Some(password), UserStatus::Active).await;
        link(&e, u.id).await;
        own_provider(&e, ISSUER, true).await;
        let key = add_key(&e, "Test app", &[REDIRECT], true).await;
        let login = send(&e.app, get_auth(&params(key, &[]), &[])).await;
        let c = pre_cookie(&e, &cookie_value(&login, pre_name(true)));
        let id = hidden(&login.body, "request_id");
        let csrf = hidden(&login.body, "csrf");
        for email in ["user@example.org", "nobody@example.org"] {
            let form = [
                ("request_id", id.as_str()),
                ("csrf", csrf.as_str()),
                ("email", email),
                ("password", password),
            ];
            let page = send(&e.app, post_form("/oauth/login", &form, &[&c])).await;
            assert!(
                page.body.contains("Continue with Acme &amp; Co"),
                "{}",
                page.body
            );
            assert!(set_cookies(&page).is_empty());
        }
        let path = attempt(&e, &p, &c, &id).await;
        assert_eq!(send(&e.app, oidc_get(&path, &c)).await.status, 403);
        let path = own_attempt(&e, &p, &c, &id).await;
        assert_consent_page(&send(&e.app, oidc_get(&path, &c)).await, "own");
    }

    /// The server asks no private address for a customer's provider.
    #[tokio::test]
    async fn own_provider_is_public() {
        for (field, step) in [
            ("authorization_endpoint", 3),
            ("token_endpoint", 1),
            ("jwks_uri", 2),
        ] {
            let (e, p) = setup().await;
            own_provider(&e, ISSUER, false).await;
            add_user(&e, "user@example.org", None, UserStatus::Active).await;
            p.edit(|s| {
                s.metadata[field] = json!("https://169.254.169.254/latest");
            });
            let (c, id) = begun(&e).await;
            let path = own_attempt(&e, &p, &c, &id).await;
            let status = send(&e.app, oidc_get(&path, &c)).await.status;
            if step == 3 {
                // Only the browser goes there.
                assert_eq!(status, 403);
            } else {
                assert_eq!((status.as_u16(), p.counts()[step]), (502, 0), "{field}");
            }
        }
        let (e, p) = setup().await;
        own_provider(&e, "https://10.0.0.1/", false).await;
        let (c, id) = begun(&e).await;
        let path = format!("/oauth/oidc/start?request_id={id}&account={}", e.account);
        let page = send(&e.app, oidc_get(&path, &c)).await;
        assert_eq!((page.status.as_u16(), p.counts()[0]), (502, 0));
        assert!(page.body.contains("Continue with Acme &amp; Co"));
    }

    #[tokio::test]
    async fn single_use() {
        let (e, p) = setup().await;
        let u = add_user(&e, "USER@example.org", None, UserStatus::Active).await;
        let mut tx = e.store.begin().await.unwrap();
        tx.permit_identity(u.id, t0() + time::Duration::days(1))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let key = add_key(&e, "Test app", &[REDIRECT], true).await;
        let s = start(&e, &params(key, &[]), &[]).await;
        let c = pre_cookie(&e, &s.pre);
        let old = attempt(&e, &p, &c, &s.request_id).await;
        let path = attempt(&e, &p, &c, &s.request_id).await;
        for (url, cookie) in [
            (&old, &c),
            (&path, &pre_cookie(&e, "wrong")),
            (&format!("{path}&iss=wrong"), &c),
        ] {
            assert!(
                send(&e.app, oidc_get(url, cookie))
                    .await
                    .status
                    .is_client_error()
            );
        }
        assert_eq!(p.counts()[1], 0);
        let prior = live_session(&e, u.id).await;
        let cookies = format!("{c}; {}", session_cookie(&e, prior.expose()));
        let run = || send(&e.app, oidc_get(&path, &cookies));
        let (a, b) = tokio::join!(run(), run());
        let (yes, no) = if a.status == 200 { (a, b) } else { (b, a) };
        assert_consent_page(&yes, "oidc");
        let mut tx = e.store.begin().await.unwrap();
        assert!(
            tx.get_login_session(random::hash(prior.expose()), t0())
                .await
                .unwrap()
                .is_none()
        );
        assert!(!tx.take_identity_permit(u.id, t0()).await.unwrap());
        tx.rollback().await.unwrap();
        assert!(no.status.is_client_error());
        assert_eq!(p.counts()[1], 1);
        assert_eq!(yes.headers[header::REFERRER_POLICY], "no-referrer");
    }
    async fn begin(e: &Env, p: &Provider, prompt: bool) -> (String, String) {
        let key = add_key(e, "Test app", &[REDIRECT], true).await;
        let extra = if prompt {
            &[("prompt", "login")][..]
        } else {
            &[]
        };
        let s = start(e, &params(key, extra), &[]).await;
        let c = pre_cookie(e, &s.pre);
        let path = attempt_with(e, p, &c, &s.request_id, prompt).await;
        (c, path)
    }

    #[tokio::test]
    async fn refusals() {
        let mut expected = None;
        for reason in [
            "no invitation",
            "missing",
            "unverified",
            "long",
            "malformed",
            "no permit",
            "expired",
            "other",
            "disabled",
            "known disabled",
        ] {
            let pair = setup().await;
            let (e, p) = (&pair.0, &pair.1);
            if matches!(
                reason,
                "no permit"
                    | "expired"
                    | "other"
                    | "disabled"
                    | "known disabled"
                    | "unverified"
                    | "missing"
            ) {
                let status = if reason.ends_with("disabled") {
                    UserStatus::Disabled
                } else {
                    UserStatus::Active
                };
                let u = add_user(e, "user@example.org", None, status).await;
                let mut tx = e.store.begin().await.unwrap();
                if reason != "no permit" {
                    let until = if reason == "expired" {
                        t0()
                    } else {
                        t0() + time::Duration::days(1)
                    };
                    tx.permit_identity(u.id, until).await.unwrap();
                }
                if matches!(reason, "other" | "known disabled") {
                    tx.insert_identity(&signxline_store::Identity {
                        issuer: ISSUER.into(),
                        subject: if reason == "other" { "else" } else { "user" }.into(),
                        user_id: u.id,
                        linked_at: t0(),
                    })
                    .await
                    .unwrap();
                }
                tx.commit().await.unwrap();
            }
            p.edit(|s| match reason {
                "unverified" => s.claims["email_verified"] = json!(false),
                "missing" => s.claims["email"] = json!(null),
                "long" => s.claims["email"] = json!(format!("{}@x", "a".repeat(319))),
                "malformed" => s.claims["email"] = json!("invalid"),
                _ => {}
            });
            let (c, path) = begin(e, p, false).await;
            let r = send(&e.app, oidc_get(&path, &c)).await;
            assert_eq!(r.status, 403, "{reason}");
            assert!(r.body.contains("Ask an administrator"));
            assert_eq!(expected.get_or_insert_with(|| r.body.clone()), &r.body);
        }
    }
    #[tokio::test]
    async fn prompt_and_totp() {
        let (e, p) = setup().await;
        let u = add_user(&e, "other@example.org", None, UserStatus::Active).await;
        enable_totp(&e, u.id).await;
        let mut tx = e.store.begin().await.unwrap();
        tx.insert_identity(&signxline_store::Identity {
            issuer: ISSUER.into(),
            subject: "user".into(),
            user_id: u.id,
            linked_at: t0(),
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
        for offset in [None, Some(61), Some(60)] {
            let (c, path) = begin(&e, &p, true).await;
            p.edit(|s| {
                s.claims["email"] = json!(null);
                if let Some(age) = offset {
                    s.claims["auth_time"] = json!(t0().unix_timestamp() - age)
                } else {
                    s.claims.as_object_mut().unwrap().remove("auth_time");
                }
            });
            let r = send(&e.app, oidc_get(&path, &c)).await;
            if offset == Some(60) {
                assert_totp_page(&r, false, "known identity")
            } else {
                assert_eq!(r.status, 502);
                assert!(
                    r.body.contains("Continue with Test") && r.body.contains("current-password")
                );
                assert!(
                    r.body
                        .contains("Sign-in with Test did not work. Try again later.")
                );
            }
        }
    }
    #[tokio::test]
    async fn issuer_and_cancel() {
        let (e, p) = setup().await;
        p.edit(|s| s.metadata["authorization_response_iss_parameter_supported"] = json!(true));
        let (c, path) = begin(&e, &p, false).await;
        for suffix in ["", "&iss=wrong", "&iss=", "&iss=x&iss=y", "&state=bad"] {
            assert_eq!(
                send(&e.app, oidc_get(&format!("{path}{suffix}"), &c))
                    .await
                    .status,
                403
            );
        }
        let url = format!(
            "{}&iss={ISSUER}&error=private&error_description=private",
            path.split('&').next().unwrap()
        );
        let r = send(&e.app, oidc_get(&url, &c)).await;
        assert_eq!(r.status, 200);
        assert!(!r.body.contains("private"));
        assert!(r.body.contains("Sign-in did not finish"));
        assert!(r.body.contains("Continue with Test") && r.body.contains("current-password"));
        assert_eq!(
            send(&e.app, oidc_get(&format!("{path}&iss={ISSUER}"), &c))
                .await
                .status,
            403
        );
        assert_eq!(p.counts(), [1, 0, 0]);
    }
    #[tokio::test]
    async fn host_and_limits() {
        let (e, p) = setup().await;
        for path in ["/oauth/auth", "/oauth/oidc/start", "/console/login"] {
            let url = format!("{path}?x=//evil.example&y=%2F");
            for method in [axum::http::Method::GET, axum::http::Method::POST] {
                let mut req = oidc_get(&url, "");
                req.headers_mut()
                    .insert(header::HOST, "other.example".parse().unwrap());
                *req.method_mut() = method.clone();
                let r = send(&e.app, req).await;
                if method == axum::http::Method::GET {
                    assert_eq!(location(&r), format!("https://auth.example{url}"));
                    assert!(set_cookies(&r).is_empty())
                } else {
                    assert_eq!(r.status, 405)
                }
            }
        }
        for path in ["/oauth/oidc/start", "/oauth/oidc/callback"] {
            let mut req = oidc_get(path, "");
            req.headers_mut()
                .insert(header::HOST, REST_HOST.parse().unwrap());
            assert_eq!(send(&e.app, req).await.status, 404);
            for _ in 0..10 {
                assert_eq!(send(&e.app, oidc_get(path, "")).await.status, 403)
            }
            assert_eq!(send(&e.app, oidc_get(path, "")).await.status, 429);
        }
        assert_eq!(p.counts(), [0, 0, 0]);
    }
    #[tokio::test]
    async fn unknown_and_expired() {
        let (e, p) = setup().await;
        let (c, path) = begin(&e, &p, false).await;
        for state in ["?".to_owned(), random::token().expose().to_string()] {
            let url = format!("/oauth/oidc/callback?state={state}&code=private");
            assert_eq!(send(&e.app, oidc_get(&url, &c)).await.status, 403);
        }
        e.clock.advance(time::Duration::minutes(10));
        assert_eq!(send(&e.app, oidc_get(&path, &c)).await.status, 400);
        assert_eq!(p.counts(), [1, 0, 0]);
    }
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

async fn join(e: &Env, user: UserId) {
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_membership(&signxline_store::Membership {
        user_id: user,
        account_id: e.account,
        is_default: true,
        profile: signxline_store::Builtin::Sender.into(),
        status: signxline_store::MemberStatus::Active,
        added_at: None,
        closed_at: None,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// Anybody with an account can have a key with an address of theirs. It must
/// not lead other people of the server there.
#[tokio::test]
async fn members_only_key_sends_no_stranger_away() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    members_only(&e, key).await;
    let p = params(key, &[]);
    for (what, p) in [
        ("response type", with(p.clone(), "response_type", "token")),
        ("scope", with(p.clone(), "scope", "extended")),
        ("PKCE", with(p.clone(), "code_challenge", "short")),
        ("state", with(p.clone(), "state", &"x".repeat(2000))),
    ] {
        let res = send(&e.app, get_auth(&p, &[])).await;
        assert_error_page(&res, StatusCode::BAD_REQUEST, what);
    }

    add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    let s = start(&e, &p, &[]).await;
    let res = login(&e, &s, EMAIL, PASSWORD, &[]).await;
    // The password was right, so there is a login session, but no way on.
    assert_eq!(res.status, StatusCode::FORBIDDEN, "{}", res.body);
    assert!(res.headers.get(header::LOCATION).is_none());
    assert!(res.body.contains("only for members"));
}

#[tokio::test]
async fn members_only_key_serves_members() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    members_only(&e, key).await;
    let user = add_user(&e, EMAIL, Some(PASSWORD), UserStatus::Active).await;
    join(&e, user.id).await;
    let step = password_step(&e, &params(key, &[])).await;
    assert_consent_page(&step.res, "a member");
    let res = post_consent(&e, &step, "allow").await;
    code_from(&res, "a member");

    // Somebody who left between the steps.
    let step = password_step(&e, &with(params(key, &[]), "scope", "impersonation")).await;
    assert_consent_page(&step.res, "another scope");
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.delete_membership(user.id, e.account).await.unwrap());
    tx.commit().await.unwrap();
    for decision in ["allow", "deny"] {
        let res = post_consent(&e, &step, decision).await;
        assert_error_page(&res, StatusCode::FORBIDDEN, decision);
    }
}

#[tokio::test]
async fn members_only_key_after_logout() {
    let e = env().await;
    let key = add_key(&e, "Test app", &[REDIRECT], true).await;
    members_only(&e, key).await;
    let user = add_user(&e, EMAIL, None, UserStatus::Active).await;
    let id = key.to_string();
    let p = [
        ("client_id", id.as_str()),
        ("redirect_uri", REDIRECT),
        ("response_mode", "logout_redirect"),
    ];
    let res = send(&e.app, get_logout("/logout", &p, &[])).await;
    assert_signed_out(&e, &res, "nobody was signed in");
    for member in [false, true] {
        if member {
            join(&e, user.id).await;
        }
        let session = live_session(&e, user.id).await;
        let cookie = session_cookie(&e, session.expose());
        let res = send(&e.app, get_logout("/logout", &p, &[cookie.as_str()])).await;
        if member {
            let to = format!("{REDIRECT}?error=logout_request");
            assert_logout_redirect(&e, &res, &to, "a member");
        } else {
            assert_signed_out(&e, &res, "a stranger");
        }
    }
    // A member who hasn't entered the code yet.
    enable_totp(&e, user.id).await;
    let id = random::token();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_login_session(&LoginSession {
        session_hash: random::hash(id.expose()),
        user_id: user.id,
        created_at: t0(),
        expires_at: t0() + Duration::hours(1),
        totp_passed: false,
        totp_failures: 0,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let cookie = session_cookie(&e, id.expose());
    let res = send(&e.app, get_logout("/logout", &p, &[cookie.as_str()])).await;
    assert_signed_out(&e, &res, "before the code");
}
