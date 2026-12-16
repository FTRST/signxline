//! The authorization endpoint, the pending request and password login
//! (Plan 1.2 Task 10; spec §7.3). The store is a throwaway SQLite file, and
//! every key, user, password and cookie is made by the test.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use serde_json::json;
use signxline_core::{AccountId, IntegrationKeyId, KeyRing, MasterKey, Secret, UserId};
use signxline_oauth::password::hash_password;
use signxline_oauth::random;
use signxline_oauth::{
    Clock, FixedClock, HostsConfig, LimitsConfig, OAuthState, ScopeLog, TokenKeys, router,
};
use signxline_store::sqlite::SqliteStore;
use signxline_store::{Account, IntegrationKey, LoginSession, Store, User, UserStatus};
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
}

/// The router in `dev` mode (plain HTTP).
async fn env() -> Env {
    env_with(true).await
}

/// The router on a migrated SQLite store in a temporary directory, a fresh
/// master key, a clock fixed at `t0()`, one OAuth and one REST host, and
/// one account for the integration keys.
async fn env_with(dev_http: bool) -> Env {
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
        token_keys: TokenKeys::new(store.clone(), ring.clone(), clock.clone()),
        store: store.clone(),
        keyring: ring,
        clock,
        hosts: HostsConfig {
            oauth: vec![OAUTH_HOST.to_owned()],
            rest: vec![REST_HOST.to_owned()],
        },
        limits: LimitsConfig::default(),
        dev_http,
        scope_log: ScopeLog::default(),
    };
    Env {
        _dir: dir,
        store,
        clock: fixed,
        app: router(Arc::new(state)),
        account,
        dev_http,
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
    let mut req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/login")
        .header(header::HOST, OAUTH_HOST)
        .header(header::CONTENT_TYPE, FORM);
    for c in cookies {
        req = req.header(header::COOKIE, *c);
    }
    req.body(Body::from(urlencoded(form))).unwrap()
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

/// The next step after a password (`501` until Task 11).
fn assert_next_step(res: &Res, what: &str) {
    assert_eq!(
        res.status,
        StatusCode::NOT_IMPLEMENTED,
        "{what}: {}",
        res.body
    );
    assert!(res.body.is_empty(), "{what}");
}

#[tokio::test]
async fn unregistered_redirect_never_redirects() {
    let e = env().await;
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
    let e = env().await;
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

    // A live session and no prompt: the next step (501 until Task 11).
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

/// The login page names the client's origin in `form-action`, as the POST
/// can end in a redirect to the client. Task 11 adds the TOTP and consent
/// pages to this test.
#[tokio::test]
async fn form_action_allows_client_origin() {
    let e = env().await;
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
        let s = start(&e, &with(params(key, &[]), "redirect_uri", uri), &[]).await;
        assert_eq!(
            header_str(&s.page.headers, header::CONTENT_SECURITY_POLICY),
            Some(csp_with(origin).as_str()),
            "{uri}"
        );
    }
    // A registered URI whose origin a policy cannot name safely: 'self'
    // only, never the raw text.
    let odd = "https://app_example.test/cb";
    let key = add_key(&e, "Odd app", &[odd], true).await;
    let s = start(&e, &with(params(key, &[]), "redirect_uri", odd), &[]).await;
    assert_eq!(
        header_str(&s.page.headers, header::CONTENT_SECURITY_POLICY),
        Some(CSP_SELF)
    );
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
        assert_eq!(
            set_cookies(&res),
            [
                format!("{session}={new}; Max-Age=28800{attrs}"),
                format!("{pre}=; Max-Age=0{attrs}"),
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
