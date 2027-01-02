//! The bearer check, the account guard and `/oauth/userinfo` (Plan 1.2
//! Task 9; spec §7.4, §9; D-0126, D-0129). The store is a throwaway SQLite
//! file, and every key, user and token is made by the test.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};
use signxline_core::{AccountId, IntegrationKeyId, KeyRing, MasterKey, UserId};
use signxline_oauth::token;
use signxline_oauth::{
    AccessClaims, AccountGuard, AuthError, Clock, FixedClock, HostsConfig, Limiter, LimitsConfig,
    OAuthState, Principal, ScopeLog, TokenKeys, router,
};
use signxline_store::sqlite::SqliteStore;
use signxline_store::{Account, Builtin, IntegrationKey, Membership, Store, User, UserStatus};
use time::{Duration, OffsetDateTime};
use tower::ServiceExt;

const OAUTH_HOST: &str = "auth.example";
const REST_HOST: &str = "api.example";
/// `https://` and the OAuth host, as the server issues tokens (spec §7.6).
const ISS: &str = "https://auth.example";
const PROBE: &str = "/restapi/v2.1/accounts/{accountId}/probe";

fn t0() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
}

/// When the test users were made: 2023-11-14T22:13:20Z.
fn created() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap()
}

struct Env {
    _dir: tempfile::TempDir,
    store: Arc<dyn Store>,
    ring: KeyRing,
    state: Arc<OAuthState>,
}

/// A migrated SQLite store in a temporary directory with a first live
/// token key, a fresh master key, a clock fixed at `t0()`, one OAuth and
/// one REST host, in `dev` mode (plain HTTP).
async fn env() -> Env {
    env_with_hosts(HostsConfig {
        oauth: vec![OAUTH_HOST.to_owned()],
        rest: vec![REST_HOST.to_owned()],
    })
    .await
}

async fn env_with_hosts(hosts: HostsConfig) -> Env {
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
    let state = OAuthState {
        signup: Default::default(),
        oidc: None,
        account_oidc: None,
        token_keys: TokenKeys::new(store.clone(), ring.clone(), clock.clone()),
        store: store.clone(),
        keyring: ring.clone(),
        clock,
        hosts,
        limits: LimitsConfig::default(),
        dev_http: true,
        scope_log: ScopeLog::default(),
        limiter: Limiter::default(),
    };
    Env {
        _dir: dir,
        store,
        ring,
        state: Arc::new(state),
    }
}

async fn add_account(e: &Env, name: &str) -> AccountId {
    let id = AccountId::new();
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_account(&Account {
        id,
        name: name.to_owned(),
        wrapped_key: e.ring.new_account_key().1,
        settings: json!({}),
        created_at: created(),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn add_user(e: &Env, name: &str, email: &str) -> User {
    let user = User {
        id: UserId::new(),
        email: email.to_owned(),
        name: name.to_owned(),
        password_hash: None,
        status: UserStatus::Active,
        created_at: created(),
    };
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
    user
}

async fn add_member(e: &Env, user: UserId, account: AccountId, is_default: bool) {
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_membership(&Membership {
        user_id: user,
        account_id: account,
        is_default,
        profile: Builtin::Sender.into(),
        status: signxline_store::MemberStatus::Active,
        added_at: None,
        closed_at: None,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// Claims for `sub`, issued now, valid for an hour.
fn claims(sub: UserId, accounts: Vec<AccountId>) -> AccessClaims {
    AccessClaims {
        iss: ISS.to_owned(),
        sub,
        scope: "signature impersonation".to_owned(),
        iat: t0(),
        exp: t0() + Duration::hours(1),
        client_id: IntegrationKeyId::new(),
        jti: signxline_oauth::random::token().expose().to_owned(),
        accounts,
    }
}

/// An integration key of an account of its own.
async fn add_key(e: &Env, id: IntegrationKeyId) -> AccountId {
    let account_id = add_account(e, "Key owner").await;
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_integration_key(&IntegrationKey {
        id,
        account_id,
        name: "App".to_owned(),
        redirect_uris: vec![],
        allowed_scopes: vec!["signature".to_owned()],
        created_at: t0(),
        disabled: false,
        members_only: false,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    account_id
}

/// A token for `c`, signed by the live key as the server signs one. Makes its
/// integration key if there is none.
async fn issue(e: &Env, c: &AccessClaims) -> String {
    let mut tx = e.store.begin().await.unwrap();
    let known = tx.get_integration_key(c.client_id).await.unwrap().is_some();
    tx.rollback().await.unwrap();
    if !known {
        add_key(e, c.client_id).await;
    }
    let signer = e.state.token_keys.signer().await.unwrap();
    token::issue(&signer, c).unwrap().expose().to_owned()
}

/// A user with one default account, and a token for the user.
struct Member {
    user: User,
    account: AccountId,
    token: String,
}

async fn member(e: &Env, name: &str, email: &str) -> Member {
    let account = add_account(e, "Primary").await;
    let user = add_user(e, name, email).await;
    add_member(e, user.id, account, true).await;
    let token = issue(e, &claims(user.id, vec![account])).await;
    Member {
        user,
        account,
        token,
    }
}

async fn whoami(p: Principal) -> Json<Value> {
    Json(json!({
        "sub": p.user.id.to_string(),
        "scopes": p.scopes.iter().collect::<Vec<_>>(),
        "accounts": p.accounts.iter().map(|m| m.account_id.to_string()).collect::<Vec<_>>(),
        "client_id": p.client_id.to_string(),
    }))
}

async fn probe(g: AccountGuard) -> Json<Value> {
    Json(json!({
        "account_id": g.account_id.to_string(),
        "sub": g.principal.user.id.to_string(),
    }))
}

/// A router of the test's own: the bare extractors, no host check.
fn probe_app(e: &Env) -> Router {
    Router::new()
        .route("/whoami", get(whoami))
        .route(PROBE, get(probe))
        .with_state(e.state.clone())
}

/// A GET of `path` with each of `auth` as an `Authorization` header.
fn get_req(path: &str, host: Option<&str>, auth: &[&[u8]]) -> Request<Body> {
    let mut req = Request::builder().method(Method::GET).uri(path);
    if let Some(host) = host {
        req = req.header(header::HOST, host);
    }
    for value in auth {
        req = req.header(
            header::AUTHORIZATION,
            HeaderValue::from_bytes(value).unwrap(),
        );
    }
    req.body(Body::empty()).unwrap()
}

fn bearer(token: &str) -> Vec<u8> {
    format!("Bearer {token}").into_bytes()
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = to_bytes(res.into_body(), 1 << 20).await.unwrap().to_vec();
    (status, headers, body)
}

async fn send_json(app: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Value) {
    let (status, headers, body) = send(app, req).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    (status, headers, serde_json::from_slice(&body).unwrap())
}

fn challenge(headers: &HeaderMap) -> Option<&[u8]> {
    headers.get(header::WWW_AUTHENTICATE).map(|v| v.as_bytes())
}

/// `401`, an empty body and the challenge `expected` (none when `None`).
fn assert_refused(
    (status, headers, body): &(StatusCode, HeaderMap, Vec<u8>),
    expected: Option<&str>,
    what: &str,
) {
    assert_eq!(*status, StatusCode::UNAUTHORIZED, "{what}");
    assert!(body.is_empty(), "{what}: {body:?}");
    assert_eq!(challenge(headers), expected.map(str::as_bytes), "{what}");
}

const PLAIN: Option<&str> = Some("Bearer");
const INVALID: Option<&str> = Some(r#"Bearer error="invalid_token""#);

fn keys(v: &Value) -> BTreeSet<&str> {
    v.as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect()
}

fn assert_no_store(headers: &HeaderMap) {
    assert_eq!(header_str(headers, header::CACHE_CONTROL), Some("no-store"));
    assert_eq!(header_str(headers, header::PRAGMA), Some("no-cache"));
}

fn header_str(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).map(|v| v.to_str().unwrap())
}

#[tokio::test]
async fn bearer_missing_is_401() {
    let e = env().await;
    let app = probe_app(&e);
    let res = send(&app, get_req("/whoami", None, &[])).await;
    assert_refused(&res, PLAIN, "no Authorization header");
    let value = header_str(&res.1, header::WWW_AUTHENTICATE).expect("a challenge");
    assert!(!value.contains("error="), "{value}");

    // The account guard refuses as the principal does, before the path.
    let m = member(&e, "Ada", "ada@example.test").await;
    let path = format!("/restapi/v2.1/accounts/{}/probe", m.account);
    let res = send(&app, get_req(&path, None, &[])).await;
    assert_refused(&res, PLAIN, "the guard without a token");
}

#[tokio::test]
async fn bearer_invalid_is_401_invalid_token() {
    let e = env().await;
    let app = probe_app(&e);
    let m = member(&e, "Ada", "ada@example.test").await;
    // One character in the middle of the signature: it still decodes, so
    // the signature check itself refuses it (a changed last character can
    // break strict base64url instead).
    let at = m.token.rfind('.').unwrap() + 10;
    let mut tampered = m.token.clone();
    let swap = if &m.token[at..=at] == "A" { "B" } else { "A" };
    tampered.replace_range(at..=at, swap);
    let cases = [
        b"Bearer not-a-token".to_vec(),
        b"Bearer a.b.c".to_vec(),
        bearer(&tampered),
        // `Bearer` with no token after it.
        b"Bearer".to_vec(),
        b"Bearer ".to_vec(),
        b"Bearer    ".to_vec(),
        // Not printable ASCII.
        b"Bearer \xff".to_vec(),
        format!("Bearer\t{}", m.token).into_bytes(),
        // The token with something after it.
        format!("Bearer {} x", m.token).into_bytes(),
    ];
    for case in cases {
        let what = String::from_utf8_lossy(&case).into_owned();
        let res = send(&app, get_req("/whoami", None, &[&case])).await;
        assert_refused(&res, INVALID, &what);
    }
    // The good token still works, so each refusal above is the value's.
    let (_, _, v) = send_json(&app, get_req("/whoami", None, &[&bearer(&m.token)])).await;
    assert_eq!(v["sub"], m.user.id.to_string());
}

#[tokio::test]
async fn bearer_scheme_case_insensitive() {
    let e = env().await;
    let app = probe_app(&e);
    let m = member(&e, "Ada", "ada@example.test").await;
    for scheme in ["Bearer ", "bearer ", "BEARER ", "bEaReR ", "Bearer   "] {
        let value = format!("{scheme}{}", m.token).into_bytes();
        let (_, _, v) = send_json(&app, get_req("/whoami", None, &[&value])).await;
        assert_eq!(v["sub"], m.user.id.to_string(), "{scheme:?}");
    }
}

#[tokio::test]
async fn bearer_other_scheme_is_missing() {
    let e = env().await;
    let app = probe_app(&e);
    let m = member(&e, "Ada", "ada@example.test").await;
    let cases = [
        // A throwaway `user:pass`.
        b"Basic dXNlcjpwYXNz".to_vec(),
        format!("Token {}", m.token).into_bytes(),
        format!("Bearer{}", m.token).into_bytes(),
        m.token.clone().into_bytes(),
        Vec::new(),
    ];
    for case in cases {
        let what = String::from_utf8_lossy(&case).into_owned();
        let res = send(&app, get_req("/whoami", None, &[&case])).await;
        assert_refused(&res, PLAIN, &what);
    }
}

#[tokio::test]
async fn bearer_expired_is_invalid_token() {
    let e = env().await;
    let app = probe_app(&e);
    let m = member(&e, "Ada", "ada@example.test").await;
    let mut c = claims(m.user.id, vec![m.account]);
    // The clock stays at t0(): a token whose `exp` is now has expired.
    c.exp = t0();
    let t = issue(&e, &c).await;
    let res = send(&app, get_req("/whoami", None, &[&bearer(&t)])).await;
    assert_refused(&res, INVALID, "exp = now");
}

#[tokio::test]
async fn bearer_wrong_issuer_is_invalid_token() {
    let e = env().await;
    let app = probe_app(&e);
    let m = member(&e, "Ada", "ada@example.test").await;
    // `http://` too: the issuer is `https://` also in `dev` mode.
    for iss in [
        "https://other.example",
        "http://auth.example",
        "https://api.example",
    ] {
        let mut c = claims(m.user.id, vec![m.account]);
        c.iss = iss.to_owned();
        let t = issue(&e, &c).await;
        let res = send(&app, get_req("/whoami", None, &[&bearer(&t)])).await;
        assert_refused(&res, INVALID, iss);
    }
}

#[tokio::test]
async fn bearer_unknown_user_is_invalid_token() {
    let e = env().await;
    let app = probe_app(&e);
    let account = add_account(&e, "Primary").await;
    let t = issue(&e, &claims(UserId::new(), vec![account])).await;
    let res = send(&app, get_req("/whoami", None, &[&bearer(&t)])).await;
    assert_refused(&res, INVALID, "no such user");
}

#[tokio::test]
async fn bearer_two_headers_invalid() {
    let e = env().await;
    let app = probe_app(&e);
    let m = member(&e, "Ada", "ada@example.test").await;
    let good = bearer(&m.token);
    let res = send(&app, get_req("/whoami", None, &[&good, &good])).await;
    assert_refused(&res, INVALID, "the same token twice");
    let res = send(
        &app,
        get_req("/whoami", None, &[&good, b"Basic dXNlcjpwYXNz"]),
    )
    .await;
    assert_refused(&res, INVALID, "a token and another scheme");
}

#[tokio::test]
async fn bearer_disabled_user_is_401() {
    let e = env().await;
    let app = probe_app(&e);
    let m = member(&e, "Ada", "ada@example.test").await;
    let req = || get_req("/whoami", None, &[&bearer(&m.token)]);
    let (_, _, v) = send_json(&app, req()).await;
    assert_eq!(v["sub"], m.user.id.to_string());

    let mut disabled = m.user.clone();
    disabled.status = UserStatus::Disabled;
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_user(&disabled).await.unwrap();
    tx.commit().await.unwrap();

    let res = send(&app, req()).await;
    assert_refused(&res, INVALID, "the user was disabled after issue");
}

#[tokio::test]
async fn bearer_reads_memberships_now() {
    let e = env().await;
    let app = probe_app(&e);
    let first = add_account(&e, "First").await;
    let second = add_account(&e, "Second").await;
    let user = add_user(&e, "Ada", "ada@example.test").await;
    add_member(&e, user.id, first, true).await;
    add_member(&e, user.id, second, false).await;
    let c = claims(user.id, vec![first, second]);
    let t = issue(&e, &c).await;
    let req = || get_req("/whoami", None, &[&bearer(&t)]);

    let (_, _, v) = send_json(&app, req()).await;
    assert_eq!(
        v["accounts"],
        json!([first.to_string(), second.to_string()])
    );

    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.delete_membership(user.id, second).await.unwrap());
    tx.commit().await.unwrap();

    // The token still lists both accounts; the principal does not.
    assert_eq!(c.accounts, vec![first, second]);
    let (_, _, v) = send_json(&app, req()).await;
    assert_eq!(v["accounts"], json!([first.to_string()]));
    let path = format!("/restapi/v2.1/accounts/{second}/probe");
    let res = send(&app, get_req(&path, None, &[&bearer(&t)])).await;
    assert_refused(&res, None, "a removed membership");
}

#[tokio::test]
async fn principal_scopes_and_client_id() {
    let e = env().await;
    let app = probe_app(&e);
    let m = member(&e, "Ada", "ada@example.test").await;
    let mut c = claims(m.user.id, vec![m.account]);
    c.scope = " signature  impersonation signature ".to_owned();
    let t = issue(&e, &c).await;
    let (_, _, v) = send_json(&app, get_req("/whoami", None, &[&bearer(&t)])).await;
    assert_eq!(v["scopes"], json!(["impersonation", "signature"]));
    assert_eq!(v["client_id"], c.client_id.to_string());
}

#[tokio::test]
async fn bearer_without_issuer_is_500() {
    let e = env_with_hosts(HostsConfig {
        oauth: Vec::new(),
        rest: vec![REST_HOST.to_owned()],
    })
    .await;
    let app = probe_app(&e);
    let m = member(&e, "Ada", "ada@example.test").await;
    let (status, headers, body) = send(&app, get_req("/whoami", None, &[&bearer(&m.token)])).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body.is_empty());
    assert!(challenge(&headers).is_none());
}

#[tokio::test]
async fn guard_accepts_member() {
    let e = env().await;
    let app = probe_app(&e);
    let m = member(&e, "Ada", "ada@example.test").await;
    let uuid = m.account.0;
    // The forms `Uuid::parse_str` reads, each the same account.
    for form in [
        uuid.hyphenated().to_string(),
        uuid.hyphenated().to_string().to_uppercase(),
        uuid.simple().to_string(),
    ] {
        let path = format!("/restapi/v2.1/accounts/{form}/probe");
        let (_, _, v) = send_json(&app, get_req(&path, None, &[&bearer(&m.token)])).await;
        assert_eq!(v["account_id"], m.account.to_string(), "{form}");
        assert_eq!(v["sub"], m.user.id.to_string(), "{form}");
    }
}

#[tokio::test]
async fn guard_refuses_non_member() {
    let e = env().await;
    let app = probe_app(&e);
    let m = member(&e, "Ada", "ada@example.test").await;
    let other = member(&e, "Grace Hopper", "grace@example.test").await;
    for account in [other.account, AccountId::new()] {
        let path = format!("/restapi/v2.1/accounts/{account}/probe");
        let res = send(&app, get_req(&path, None, &[&bearer(&m.token)])).await;
        assert_refused(&res, None, "another account");
    }
    // The other user's own account is theirs.
    let path = format!("/restapi/v2.1/accounts/{}/probe", other.account);
    let (_, _, v) = send_json(&app, get_req(&path, None, &[&bearer(&other.token)])).await;
    assert_eq!(v["sub"], other.user.id.to_string());
}

#[tokio::test]
async fn guard_bad_account_id_refused() {
    let e = env().await;
    let app = probe_app(&e);
    let m = member(&e, "Ada", "ada@example.test").await;
    for segment in ["not-a-guid", "%FF", "00000000", "-"] {
        let path = format!("/restapi/v2.1/accounts/{segment}/probe");
        let res = send(&app, get_req(&path, None, &[&bearer(&m.token)])).await;
        assert_refused(&res, None, segment);
    }
}

#[tokio::test]
async fn userinfo_fields() {
    let e = env().await;
    let app = router(e.state.clone());
    let default = add_account(&e, "Zeta").await;
    let other = add_account(&e, "Alpha").await;
    let user = add_user(&e, "Ada Lovelace", "ada@example.test").await;
    add_member(&e, user.id, default, true).await;
    add_member(&e, user.id, other, false).await;
    let t = issue(&e, &claims(user.id, vec![default, other])).await;

    let req = get_req("/oauth/userinfo", Some(OAUTH_HOST), &[&bearer(&t)]);
    let (_, _, v) = send_json(&app, req).await;
    assert_eq!(
        keys(&v),
        BTreeSet::from([
            "accounts",
            "created",
            "email",
            "family_name",
            "given_name",
            "name",
            "sub"
        ])
    );
    assert_eq!(v["sub"], user.id.to_string());
    assert_eq!(v["name"], "Ada Lovelace");
    assert_eq!(v["given_name"], "Ada");
    assert_eq!(v["family_name"], "Lovelace");
    assert_eq!(v["email"], "ada@example.test");
    assert_eq!(v["created"], "2023-11-14T22:13:20Z");

    let accounts = v["accounts"].as_array().expect("an array");
    assert_eq!(accounts.len(), 2);
    for account in accounts {
        assert_eq!(
            keys(account),
            BTreeSet::from(["account_id", "account_name", "base_uri", "is_default"])
        );
    }
    // The default first (the store's order).
    assert_eq!(
        accounts[0],
        json!({
            "account_id": default.to_string(),
            "account_name": "Zeta",
            "is_default": true,
            "base_uri": "https://api.example",
        })
    );
    assert_eq!(
        accounts[1],
        json!({
            "account_id": other.to_string(),
            "account_name": "Alpha",
            "is_default": false,
            "base_uri": "https://api.example",
        })
    );
}

#[tokio::test]
async fn userinfo_name_split() {
    let e = env().await;
    let app = router(e.state.clone());
    for (name, email, given, family) in [
        ("Ada", "ada@example.test", "Ada", ""),
        (
            "Ada King Lovelace",
            "ada.king@example.test",
            "Ada King",
            "Lovelace",
        ),
    ] {
        let m = member(&e, name, email).await;
        let req = get_req("/oauth/userinfo", Some(OAUTH_HOST), &[&bearer(&m.token)]);
        let (_, _, v) = send_json(&app, req).await;
        assert_eq!(v["name"], name);
        assert_eq!(v["given_name"], given, "{name}");
        assert_eq!(v["family_name"], family, "{name}");
    }
}

#[tokio::test]
async fn userinfo_base_uri_https_in_dev() {
    let e = env().await;
    assert!(e.state.dev_http, "the test runs in dev mode");
    let app = router(e.state.clone());
    let m = member(&e, "Ada", "ada@example.test").await;
    let req = get_req("/oauth/userinfo", Some(OAUTH_HOST), &[&bearer(&m.token)]);
    let (_, _, v) = send_json(&app, req).await;
    assert_eq!(v["accounts"][0]["base_uri"], "https://api.example");
}

#[tokio::test]
async fn userinfo_through_router_on_oauth_host() {
    let e = env().await;
    let app = router(e.state.clone());
    let m = member(&e, "Ada", "ada@example.test").await;
    let auth = bearer(&m.token);

    let req = get_req("/oauth/userinfo", Some(OAUTH_HOST), &[&auth]);
    let (_, headers, v) = send_json(&app, req).await;
    assert_no_store(&headers);
    assert_eq!(
        header_str(&headers, header::CONTENT_TYPE),
        Some("application/json")
    );
    assert_eq!(v["sub"], m.user.id.to_string());

    // Refusals carry no-store too.
    let req = get_req("/oauth/userinfo", Some(OAUTH_HOST), &[b"Bearer x"]);
    let res = send(&app, req).await;
    assert_refused(&res, INVALID, "a bad token on the OAuth host");
    assert_no_store(&res.1);

    // On the REST host the address does not exist, token or not.
    for host in [REST_HOST, "other.example"] {
        let req = get_req("/oauth/userinfo", Some(host), &[&auth]);
        let (status, headers, body) = send(&app, req).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{host}");
        assert!(body.is_empty(), "{host}");
        assert!(challenge(&headers).is_none(), "{host}");
    }
}

#[tokio::test]
async fn errors_never_echo_input() {
    const MARKER: &str = "Zq7MarkerXv3";
    let e = env().await;
    let probes = probe_app(&e);
    let app = router(e.state.clone());
    let m = member(&e, "Ada", "ada@example.test").await;
    let good = bearer(&m.token);

    let auth_cases = [
        format!("Bearer {MARKER}").into_bytes(),
        format!("Bearer a.{MARKER}.b").into_bytes(),
        format!("Bearer {}{MARKER}", m.token).into_bytes(),
        format!("Basic {MARKER}").into_bytes(),
        format!("{MARKER} {}", m.token).into_bytes(),
    ];
    let mut requests = Vec::new();
    for case in &auth_cases {
        requests.push((probes.clone(), get_req("/whoami", None, &[case])));
        requests.push((
            app.clone(),
            get_req("/oauth/userinfo", Some(OAUTH_HOST), &[case]),
        ));
    }
    let path = format!("/restapi/v2.1/accounts/{MARKER}/probe");
    requests.push((probes.clone(), get_req(&path, None, &[&good])));

    for (target, req) in requests {
        let (status, headers, body) = send(&target, req).await;
        assert!(status.is_client_error(), "{status}");
        let text = String::from_utf8_lossy(&body);
        assert!(!text.contains(MARKER), "{text}");
        for (name, value) in &headers {
            let value = String::from_utf8_lossy(value.as_bytes());
            assert!(!value.contains(MARKER), "{name}: {value}");
        }
    }

    // The error's own texts are fixed.
    for error in [
        AuthError::MissingToken,
        AuthError::InvalidToken,
        AuthError::UserAuthenticationFailed,
        AuthError::ServerError,
    ] {
        let res = error.into_response();
        let body = to_bytes(res.into_body(), 1 << 20).await.unwrap();
        assert!(body.is_empty(), "{error:?}");
        assert!(!error.to_string().contains(MARKER));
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

/// A key that an account's admin made opens that account only, and userinfo
/// names no other. With the key its tokens end.
#[tokio::test]
async fn members_only_key_opens_its_account_only() {
    let e = env().await;
    let user = add_user(&e, "Ada", "ada@example.test").await;
    let home = add_account(&e, "Home").await;
    add_member(&e, user.id, home, true).await;
    let c = claims(user.id, vec![home]);
    let own = add_key(&e, c.client_id).await;
    add_member(&e, user.id, own, false).await;
    let token = issue(&e, &c).await;
    let app = probe_app(&e);
    let oauth = router(e.state.clone());
    let auth = bearer(&token);
    let get = async |path: &str| {
        let host = if path.starts_with("/oauth") {
            OAUTH_HOST
        } else {
            REST_HOST
        };
        let app = if host == OAUTH_HOST { &oauth } else { &app };
        let (status, _, body) = send(app, get_req(path, Some(host), &[&auth])).await;
        let json = serde_json::from_slice(&body).unwrap_or(Value::Null);
        (status, json)
    };
    let probe = |a: AccountId| PROBE.replace("{accountId}", &a.to_string());
    for a in [home, own] {
        assert_eq!(get(&probe(a)).await.0, StatusCode::OK);
    }
    members_only(&e, c.client_id).await;
    assert_eq!(get(&probe(own)).await.0, StatusCode::OK);
    assert_eq!(get(&probe(home)).await.0, StatusCode::UNAUTHORIZED);
    let (status, info) = get("/oauth/userinfo").await;
    assert_eq!(status, StatusCode::OK);
    let accounts = info["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0]["account_id"], own.to_string());
    assert_eq!(accounts[0]["is_default"], true);

    // Who leaves the account isn't the application's business any more.
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.delete_membership(user.id, own).await.unwrap());
    tx.commit().await.unwrap();
    assert_eq!(get("/oauth/userinfo").await.0, StatusCode::UNAUTHORIZED);
    add_member(&e, user.id, own, false).await;
    assert_eq!(get(&probe(own)).await.0, StatusCode::OK);

    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.delete_integration_key(c.client_id).await.unwrap());
    tx.commit().await.unwrap();
    assert_eq!(get(&probe(own)).await.0, StatusCode::UNAUTHORIZED);
}
