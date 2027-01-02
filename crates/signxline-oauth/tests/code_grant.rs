//! The authorization code and refresh grants with client authentication
//! (Plan 1.2 Task 12; spec §7.2; D-0123). The store is a throwaway SQLite
//! file; every key, client secret, user, password, TOTP secret, code and
//! token is made by the test.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use signxline_core::totp::{totp_code, totp_step};
use signxline_core::{
    AccountId, IntegrationKeyId, KeyRing, MasterKey, Secret, SecretPurpose, UserId,
};
use signxline_oauth::password::hash_password;
use signxline_oauth::{
    AccessClaims, Clock, FixedClock, HostsConfig, Limiter, LimitsConfig, OAuthError, OAuthState,
    ScopeLog, TokenKeys, random, router, token,
};
use signxline_store::sqlite::SqliteStore;
use signxline_store::{
    Account, AuthCode, Builtin, CodeUse, IntegrationKey, Membership, RefreshToken, RefreshUse,
    Store, User, UserStatus,
};
use time::{Duration, OffsetDateTime};
use tower::ServiceExt;
use uuid::Uuid;

const OAUTH_HOST: &str = "auth.example";
const REST_HOST: &str = "api.example";
/// `https://` and the OAuth host, as the server issues tokens (spec §7.6).
const ISS: &str = "https://auth.example";
const FORM: &str = "application/x-www-form-urlencoded";
const REDIRECT: &str = "https://app.example.test/cb";
/// Another redirect URI registered for every test key.
const OTHER_REDIRECT: &str = "https://app.example.test/cb2";
const EMAIL: &str = "ada@example.test";
/// A throwaway password, made up for these tests.
const PASSWORD: &str = "correct horse battery staple";
/// Throwaway client secrets, made up for these tests.
const SECRET: &str = "throwaway-secret-1";
const SECRET_2: &str = "throwaway-secret-2";
/// A PKCE verifier and its S256 challenge (RFC 7636 appendix B).
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
/// The cookies of `dev` mode (plain HTTP).
const PRE: &str = "signxline_pre";
const SESSION: &str = "signxline_session";
const TOTP_FORM: &str = "<form method=\"post\" action=\"/oauth/login/totp\">";
const CONSENT_FORM: &str = "<form method=\"post\" action=\"/oauth/consent\">";

fn t0() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
}

struct Env {
    _dir: tempfile::TempDir,
    store: Arc<dyn Store>,
    clock: Arc<FixedClock>,
    state: Arc<OAuthState>,
    app: Router,
    account: AccountId,
    ring: KeyRing,
}

/// The router in `dev` mode on a migrated SQLite store in a temporary
/// directory, with a first live token key, a fresh master key, a clock fixed
/// at `t0()`, one OAuth and one REST host, and one account.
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
        clock: fixed,
        app: router(state.clone()).layer(MockConnectInfo(peer)),
        state,
        account,
        ring,
    }
}

/// An integration key with `REDIRECT` and `OTHER_REDIRECT`, allowed
/// `allowed`, with one client secret per entry of `secrets` (none: a public
/// key).
async fn add_key(e: &Env, secrets: &[&str], allowed: &[&str]) -> IntegrationKeyId {
    let id = IntegrationKeyId::new();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_integration_key(&IntegrationKey {
        id,
        account_id: e.account,
        name: "Test app".to_owned(),
        redirect_uris: vec![REDIRECT.to_owned(), OTHER_REDIRECT.to_owned()],
        allowed_scopes: allowed.iter().map(|s| (*s).to_owned()).collect(),
        created_at: t0(),
        disabled: false,
        members_only: false,
    })
    .await
    .unwrap();
    for secret in secrets {
        tx.add_client_secret(id, Uuid::new_v4(), random::hash(secret), t0())
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    id
}

/// A user with `PASSWORD` and `status`, a default member of the account.
async fn add_user(e: &Env, email: &str, status: UserStatus) -> User {
    let user = User {
        id: UserId::new(),
        email: email.to_owned(),
        name: "Ada Lovelace".to_owned(),
        password_hash: Some(hash_password(&Secret(PASSWORD.to_owned())).unwrap()),
        status,
        created_at: t0(),
    };
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    tx.upsert_membership(&Membership {
        user_id: user.id,
        account_id: e.account,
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

/// Sets `user`'s status.
async fn set_status(e: &Env, user: &User, status: UserStatus) {
    let changed = User {
        status,
        ..user.clone()
    };
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_user(&changed).await.unwrap();
    tx.commit().await.unwrap();
}

/// Sets the scopes `key` allows to `allowed`, as an administrator taking a
/// scope off the key would. The store has no call for that yet, so this
/// writes the row of the test's own SQLite file.
async fn set_allowed(e: &Env, key: IntegrationKeyId, allowed: &[&str]) {
    let url = format!("sqlite://{}", e._dir.path().join("db.sqlite").display());
    let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
    let done = sqlx::query("UPDATE integration_key SET allowed_scopes = ? WHERE id = ?")
        .bind(serde_json::to_string(allowed).unwrap())
        .bind(key.to_string())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(done.rows_affected(), 1, "the key's row");
    pool.close().await;
}

/// A new unused code of `key` for `user` with `scopes`, `REDIRECT` and
/// `challenge`, valid for 2 minutes from the clock's time; the code.
async fn store_code(
    e: &Env,
    key: IntegrationKeyId,
    user: UserId,
    scopes: &[&str],
    challenge: Option<&str>,
) -> String {
    let code = random::token().expose().to_owned();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_auth_code(&AuthCode {
        code_hash: random::hash(&code),
        integration_key_id: key,
        user_id: user,
        redirect_uri: REDIRECT.to_owned(),
        scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
        code_challenge: challenge.map(str::to_owned),
        refresh_family_id: Uuid::new_v4(),
        expires_at: e.clock.now() + Duration::minutes(2),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    code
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

/// The live refresh token `token` as stored, read by using it in a
/// transaction that is rolled back, so that it stays live.
async fn refresh_row(e: &Env, token: &str) -> Option<RefreshToken> {
    let mut tx = e.store.begin().await.unwrap();
    let found = tx
        .use_refresh_token(random::hash(token), e.clock.now())
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    match found {
        RefreshUse::Live(row) => Some(row),
        _ => None,
    }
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

fn urlencoded<K: AsRef<str>, V: AsRef<str>>(pairs: &[(K, V)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k.as_ref()), enc(v.as_ref())))
        .collect::<Vec<_>>()
        .join("&")
}

/// `Authorization: Basic` for `id` and `secret`, each form-urlencoded
/// first (RFC 6749 §2.3.1).
fn basic(id: IntegrationKeyId, secret: &str) -> String {
    let raw = format!("{}:{}", enc(&id.to_string()), enc(secret));
    format!("Basic {}", STANDARD.encode(raw))
}

/// `Authorization: Basic` over `raw` as given, not encoded.
fn basic_raw(raw: &str) -> String {
    format!("Basic {}", STANDARD.encode(raw))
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

/// `POST /oauth/token` with each of `authorization` as an `Authorization`
/// header and `form` as the body.
async fn post_token(e: &Env, authorization: &[&str], form: &[(&str, &str)]) -> Res {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/token")
        .header(header::HOST, OAUTH_HOST)
        .header(header::CONTENT_TYPE, FORM);
    for a in authorization {
        req = req.header(header::AUTHORIZATION, *a);
    }
    send(&e.app, req.body(Body::from(urlencoded(form))).unwrap()).await
}

/// How a client authenticates.
#[derive(Clone, Copy)]
enum Auth<'a> {
    /// HTTP Basic with the key's ID and this secret.
    Basic(IntegrationKeyId, &'a str),
    /// A public key: `client_id` in the body.
    Public(IntegrationKeyId),
}

/// `POST /oauth/token` with `form`, authenticated as `auth`.
async fn grant(e: &Env, auth: Auth<'_>, form: &[(&str, &str)]) -> Res {
    match auth {
        Auth::Basic(id, secret) => post_token(e, &[basic(id, secret).as_str()], form).await,
        Auth::Public(id) => {
            let id = id.to_string();
            let mut form = form.to_vec();
            form.push(("client_id", id.as_str()));
            post_token(e, &[], &form).await
        }
    }
}

/// The code grant for `code` with `redirect_uri` and `verifier`.
async fn exchange(
    e: &Env,
    auth: Auth<'_>,
    code: &str,
    redirect_uri: &str,
    verifier: Option<&str>,
) -> Res {
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
    ];
    if let Some(verifier) = verifier {
        form.push(("code_verifier", verifier));
    }
    grant(e, auth, &form).await
}

/// The refresh grant for `token`, with `scope` when given.
async fn refresh(e: &Env, auth: Auth<'_>, token: &str, scope: Option<&str>) -> Res {
    let mut form = vec![("grant_type", "refresh_token"), ("refresh_token", token)];
    if let Some(scope) = scope {
        form.push(("scope", scope));
    }
    grant(e, auth, &form).await
}

// ------------------------------------------------------- answers

/// The answer is `error` with its fixed description, `no-store`, and
/// `WWW-Authenticate` exactly when it is `invalid_client`.
fn assert_error(res: &Res, error: OAuthError, what: &str) {
    assert_eq!(res.status, error.status(), "{what}: {}", res.body);
    let v: Value =
        serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{what}: {}", res.body));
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

/// What a successful grant handed out.
struct Tokens {
    claims: AccessClaims,
    refresh: String,
    scope: String,
}

/// A `200` grant: every member and header, the access token verified by
/// the crate's own check at the clock's time and lasting eight hours.
async fn tokens(e: &Env, res: &Res, what: &str) -> Tokens {
    assert_eq!(res.status, StatusCode::OK, "{what}: {}", res.body);
    assert_eq!(
        header_str(&res.headers, header::CACHE_CONTROL),
        Some("no-store"),
        "{what}"
    );
    assert_eq!(
        header_str(&res.headers, header::PRAGMA),
        Some("no-cache"),
        "{what}"
    );
    let v: Value = serde_json::from_str(&res.body).unwrap();
    let members: BTreeSet<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        members,
        BTreeSet::from([
            "access_token",
            "expires_in",
            "refresh_token",
            "scope",
            "token_type"
        ]),
        "{what}"
    );
    assert_eq!(v["token_type"], "Bearer", "{what}");
    assert_eq!(v["expires_in"], 28800, "{what}");
    let access = v["access_token"].as_str().unwrap();
    let now = e.clock.now();
    let claims = token::verify(&e.state.token_keys, ISS, access, now)
        .await
        .unwrap();
    assert_eq!(claims.iat, now, "{what}");
    assert_eq!(claims.exp - claims.iat, Duration::seconds(28800), "{what}");
    let scope = v["scope"].as_str().unwrap().to_owned();
    assert_eq!(claims.scope, scope, "{what}");
    let refresh = v["refresh_token"].as_str().unwrap().to_owned();
    // A random token: 43 characters of base64url.
    assert_eq!(refresh.len(), 43, "{what}");
    assert_ne!(refresh, access, "{what}");
    Tokens {
        claims,
        refresh,
        scope,
    }
}

/// A confidential key (`SECRET`, allowed every scope) and an active user.
async fn ready() -> (Env, IntegrationKeyId, User) {
    let e = env().await;
    let key = add_key(&e, &[SECRET], &["signature", "impersonation", "extended"]).await;
    let user = add_user(&e, EMAIL, UserStatus::Active).await;
    (e, key, user)
}

/// A code of `key` (authenticated with `SECRET`) for `user` with `scopes`
/// and no challenge, exchanged now.
async fn issue(e: &Env, key: IntegrationKeyId, user: UserId, scopes: &[&str]) -> Tokens {
    let code = store_code(e, key, user, scopes, None).await;
    let res = exchange(e, Auth::Basic(key, SECRET), &code, REDIRECT, None).await;
    tokens(e, &res, "the code").await
}

// ------------------------------------------------ the browser flow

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

type Params = Vec<(String, String)>;

/// A valid authorization request for `key`: `REDIRECT`, `signature`, PKCE
/// with `CHALLENGE`, `state=st-1`.
fn auth_params(key: IntegrationKeyId) -> Params {
    [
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
    .collect()
}

fn get_auth(p: &[(String, String)]) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(format!("/oauth/auth?{}", urlencoded(p)))
        .header(header::HOST, OAUTH_HOST)
        .body(Body::empty())
        .unwrap()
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

/// A page of the flow after the password: its session cookie, and the
/// request ID and CSRF token it carries.
struct Step {
    session: String,
    request_id: String,
    csrf: String,
    res: Res,
}

fn step_of(session: String, res: Res) -> Step {
    Step {
        session,
        request_id: hidden(&res.body, "request_id"),
        csrf: hidden(&res.body, "csrf"),
        res,
    }
}

/// Starts the request `p` and signs in as `EMAIL`: the page after the
/// password, under the new session cookie.
async fn password_step(e: &Env, p: &[(String, String)]) -> Step {
    let page = send(&e.app, get_auth(p)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    let pre = cookie_value(&page, PRE);
    let request_id = hidden(&page.body, "request_id");
    let csrf = hidden(&page.body, "csrf");
    let form = [
        ("request_id", request_id.as_str()),
        ("csrf", csrf.as_str()),
        ("email", EMAIL),
        ("password", PASSWORD),
    ];
    let cookie = format!("{PRE}={pre}");
    let res = send(&e.app, post_form("/oauth/login", &form, &cookie)).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    let session = cookie_value(&res, SESSION);
    step_of(session, res)
}

/// Posts the form of `step` to `path` with `field`.
async fn post_step(e: &Env, step: &Step, path: &str, field: (&str, &str)) -> Res {
    let form = [
        ("request_id", step.request_id.as_str()),
        ("csrf", step.csrf.as_str()),
        field,
    ];
    let cookie = format!("{SESSION}={}", step.session);
    send(&e.app, post_form(path, &form, &cookie)).await
}

/// Turns TOTP on for `user` with a new throwaway secret; returns it.
async fn enable_totp(e: &Env, user: UserId) -> Vec<u8> {
    let secret: [u8; 20] = random::bytes();
    let owner = user.to_string();
    let sealed = e.ring.seal_secret(SecretPurpose::Totp, &owner, &secret);
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.set_totp_secret(user, Some(&sealed)).await.unwrap());
    tx.commit().await.unwrap();
    secret.to_vec()
}

/// The code of a `303` to `REDIRECT` with `code` and `state=st-1`.
fn code_from(res: &Res, what: &str) -> String {
    assert_eq!(res.status, StatusCode::SEE_OTHER, "{what}: {}", res.body);
    let loc = header_str(&res.headers, header::LOCATION).expect("a Location header");
    let rest = loc
        .strip_prefix(&format!("{REDIRECT}?code="))
        .unwrap_or_else(|| panic!("{what}: {loc}"));
    let (code, state) = rest
        .split_once("&state=")
        .unwrap_or_else(|| panic!("{what}: {loc}"));
    assert_eq!(state, "st-1", "{what}");
    code.to_owned()
}

// ------------------------------------------------------------ tests

#[tokio::test]
async fn code_flow_issues_tokens() {
    for totp in [false, true] {
        let what = if totp { "with TOTP" } else { "without TOTP" };
        let e = env().await;
        let key = add_key(&e, &[SECRET], &["signature", "impersonation"]).await;
        let user = add_user(&e, EMAIL, UserStatus::Active).await;
        let secret = if totp {
            Some(enable_totp(&e, user.id).await)
        } else {
            None
        };

        let mut step = password_step(&e, &auth_params(key)).await;
        if let Some(secret) = &secret {
            assert!(step.res.body.contains(TOTP_FORM), "{what}");
            let code = format!("{:06}", totp_code(secret, totp_step(e.clock.now())));
            let res = post_step(&e, &step, "/oauth/login/totp", ("code", code.as_str())).await;
            assert_eq!(res.status, StatusCode::OK, "{what}: {}", res.body);
            let session = cookie_value(&res, SESSION);
            step = step_of(session, res);
        }
        assert!(step.res.body.contains(CONSENT_FORM), "{what}");
        let res = post_step(&e, &step, "/oauth/consent", ("decision", "allow")).await;
        let code = code_from(&res, what);
        let stored = stored_code(&e, &code).await.expect("the code is stored");

        let res = exchange(
            &e,
            Auth::Basic(key, SECRET),
            &code,
            REDIRECT,
            Some(VERIFIER),
        )
        .await;
        let t = tokens(&e, &res, what).await;
        assert_eq!(t.scope, "signature", "{what}");
        assert_eq!(t.claims.iss, ISS, "{what}");
        assert_eq!(t.claims.sub, user.id, "{what}");
        assert_eq!(t.claims.client_id, key, "{what}");
        assert_eq!(t.claims.accounts, vec![e.account], "{what}");

        let row = refresh_row(&e, &t.refresh)
            .await
            .expect("the refresh token");
        assert_eq!(row.family_id, stored.refresh_family_id, "{what}");
        assert_eq!(row.integration_key_id, key, "{what}");
        assert_eq!(row.user_id, user.id, "{what}");
        assert_eq!(row.scopes, BTreeSet::from(["signature".to_owned()]));
        assert_eq!(row.expires_at, t0() + Duration::days(30), "{what}");
    }
}

#[tokio::test]
async fn code_replay_revokes_family() {
    let (e, key, user) = ready().await;
    let auth = Auth::Basic(key, SECRET);
    let code = store_code(&e, key, user.id, &["signature"], None).await;
    let first = tokens(
        &e,
        &exchange(&e, auth, &code, REDIRECT, None).await,
        "first",
    )
    .await;
    let again = exchange(&e, auth, &code, REDIRECT, None).await;
    assert_error(&again, OAuthError::InvalidGrant, "the code again");
    // The refresh token issued from the code is revoked.
    let res = refresh(&e, auth, &first.refresh, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "the revoked refresh token");
}

#[tokio::test]
async fn code_wrong_redirect_refused() {
    let (e, key, user) = ready().await;
    let auth = Auth::Basic(key, SECRET);
    let code = store_code(&e, key, user.id, &["signature"], None).await;
    // Another URI registered for the key: refused, and the code is burnt.
    let res = exchange(&e, auth, &code, OTHER_REDIRECT, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "another registered URI");
    let res = exchange(&e, auth, &code, REDIRECT, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "the right URI after");
    // Exact string equality: no normalisation.
    for uri in [
        "https://app.example.test/cb/",
        "https://APP.example.test/cb",
        "https://app.example.test/cb?x=1",
    ] {
        let code = store_code(&e, key, user.id, &["signature"], None).await;
        let res = exchange(&e, auth, &code, uri, None).await;
        assert_error(&res, OAuthError::InvalidGrant, uri);
    }
}

/// The exchange as DocuSign documents it and its SDKs send it (D-0317).
#[tokio::test]
async fn code_without_redirect() {
    let (e, key, user) = ready().await;
    let public = add_key(&e, &[], &["signature"]).await;
    let id = public.to_string();
    let right = basic(key, SECRET);
    let code = store_code(&e, key, user.id, &["signature"], None).await;
    let sdk = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
    ];
    let res = post_token(&e, &[right.as_str()], &sdk).await;
    tokens(&e, &res, "with a secret").await;

    for verifier in [None, Some(VERIFIER)] {
        let code = store_code(&e, public, user.id, &["signature"], Some(CHALLENGE)).await;
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("client_id", id.as_str()),
        ];
        form.extend(verifier.map(|v| ("code_verifier", v)));
        let res = post_token(&e, &[], &form).await;
        if verifier.is_some() {
            tokens(&e, &res, "with PKCE").await;
        } else {
            assert_error(&res, OAuthError::InvalidGrant, "without a proof");
        }
    }
}

#[tokio::test]
async fn code_wrong_verifier_refused() {
    let e = env().await;
    let key = add_key(&e, &[], &["signature"]).await;
    let user = add_user(&e, EMAIL, UserStatus::Active).await;
    let auth = Auth::Public(key);
    let with_challenge = || store_code(&e, key, user.id, &["signature"], Some(CHALLENGE));

    // Another verifier of valid form: refused, and the code is burnt.
    let other = "a".repeat(43);
    let code = with_challenge().await;
    let res = exchange(&e, auth, &code, REDIRECT, Some(other.as_str())).await;
    assert_error(&res, OAuthError::InvalidGrant, "another verifier");
    let res = exchange(&e, auth, &code, REDIRECT, Some(VERIFIER)).await;
    assert_error(&res, OAuthError::InvalidGrant, "the right verifier after");

    // No verifier.
    let code = with_challenge().await;
    let res = exchange(&e, auth, &code, REDIRECT, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "no verifier");

    // Malformed verifiers, refused before the code is read: it stays
    // unused.
    let code = with_challenge().await;
    for bad in [
        VERIFIER[..42].to_owned(),
        format!("{}+", &VERIFIER[..42]),
        "a".repeat(129),
    ] {
        let res = exchange(&e, auth, &code, REDIRECT, Some(bad.as_str())).await;
        assert_error(&res, OAuthError::InvalidGrant, &bad);
    }
    let res = exchange(&e, auth, &code, REDIRECT, Some(VERIFIER)).await;
    tokens(&e, &res, "the right verifier").await;
}

#[tokio::test]
async fn pkce_downgrade_refused() {
    let (e, key, user) = ready().await;
    let auth = Auth::Basic(key, SECRET);
    let code = store_code(&e, key, user.id, &["signature"], None).await;
    let res = exchange(&e, auth, &code, REDIRECT, Some(VERIFIER)).await;
    assert_error(&res, OAuthError::InvalidGrant, "a verifier, no challenge");
    // Burnt.
    let res = exchange(&e, auth, &code, REDIRECT, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "the code again");
    // A confidential key may go without PKCE.
    let code = store_code(&e, key, user.id, &["signature"], None).await;
    let res = exchange(&e, auth, &code, REDIRECT, None).await;
    tokens(&e, &res, "no PKCE at all").await;
}

#[tokio::test]
async fn code_of_other_key_refused() {
    let (e, a, user) = ready().await;
    let b = add_key(&e, &[SECRET_2], &["signature"]).await;
    let code = store_code(&e, a, user.id, &["signature"], None).await;
    let res = exchange(&e, Auth::Basic(b, SECRET_2), &code, REDIRECT, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "another key's code");
    // Burnt for its own key too.
    let res = exchange(&e, Auth::Basic(a, SECRET), &code, REDIRECT, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "its own key after");
}

/// One refused authentication: what it is, its `Authorization` headers and
/// its body.
type Case<'a> = (&'a str, Vec<&'a str>, Vec<(String, String)>);

#[tokio::test]
async fn confidential_key_needs_basic() {
    let e = env().await;
    let key = add_key(&e, &[SECRET, SECRET_2], &["signature"]).await;
    let other = add_key(&e, &[], &["signature"]).await;
    let user = add_user(&e, EMAIL, UserStatus::Active).await;
    let code = store_code(&e, key, user.id, &["signature"], None).await;
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", REDIRECT),
    ];
    let key_id = key.to_string();
    let other_id = other.to_string();
    let with_id = |id: &str| {
        let mut f: Vec<(String, String)> = form
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        f.push(("client_id".to_owned(), id.to_owned()));
        f
    };
    let right = basic(key, SECRET_2);
    let wrong = basic(key, "not-the-secret");
    let unknown = basic(IntegrationKeyId::new(), SECRET);
    let cases: [Case; 7] = [
        ("the body client_id only", vec![], with_id(&key_id)),
        ("no authentication", vec![], with_id("")),
        ("a wrong secret", vec![wrong.as_str()], with_id("")),
        (
            "Basic and another body client_id",
            vec![right.as_str()],
            with_id(&other_id),
        ),
        (
            "two Authorization headers",
            vec![right.as_str(), right.as_str()],
            with_id(""),
        ),
        ("the Bearer scheme", vec!["Bearer x"], with_id("")),
        ("an unknown client ID", vec![unknown.as_str()], with_id("")),
    ];
    for (what, authorization, form) in &cases {
        let form: Vec<(&str, &str)> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let res = post_token(&e, authorization, &form).await;
        assert_error(&res, OAuthError::InvalidClient, what);
    }

    // None of these touched the code. The key's second secret, with the
    // same body client_id, works.
    let f = with_id(&key_id);
    let f: Vec<(&str, &str)> = f.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let res = post_token(&e, &[right.as_str()], &f).await;
    tokens(&e, &res, "the second secret").await;
    // The first secret works too.
    let code = store_code(&e, key, user.id, &["signature"], None).await;
    let res = exchange(&e, Auth::Basic(key, SECRET), &code, REDIRECT, None).await;
    tokens(&e, &res, "the first secret").await;
}

#[tokio::test]
async fn basic_credentials_urlencoded() {
    let e = env().await;
    let secret = "a b+c:d%e";
    let key = add_key(&e, &[secret], &["signature"]).await;
    let user = add_user(&e, EMAIL, UserStatus::Active).await;
    let code = store_code(&e, key, user.id, &["signature"], None).await;
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", REDIRECT),
    ];
    // Not encoded: `+` decodes to a space and `%e` is a bad escape.
    let refused = [
        basic_raw(&format!("{key}:{secret}")),
        basic_raw(&format!("{key}:a b+c:d%25e")),
        basic_raw(&key.to_string()),
        "Basic !!!".to_owned(),
        // The credentials without their padding.
        basic_raw(&format!("{key}:a+b%2Bc%3Ad%25e"))
            .trim_end_matches('=')
            .to_owned(),
    ];
    for header in &refused {
        let res = post_token(&e, &[header.as_str()], &form).await;
        assert_error(&res, OAuthError::InvalidClient, header);
    }
    // Encoded as RFC 6749 §2.3.1 asks.
    let encoded = basic_raw(&format!("{key}:a+b%2Bc%3Ad%25e"));
    let res = post_token(&e, &[encoded.as_str()], &form).await;
    tokens(&e, &res, "encoded").await;
    // The scheme without regard to case.
    let code = store_code(&e, key, user.id, &["signature"], None).await;
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", REDIRECT),
    ];
    let lower = encoded.replacen("Basic", "basic", 1);
    let res = post_token(&e, &[lower.as_str()], &form).await;
    tokens(&e, &res, "lower-case scheme").await;
    // A space encoded as `%20` decodes the same.
    let code = store_code(&e, key, user.id, &["signature"], None).await;
    let res = exchange(&e, Auth::Basic(key, secret), &code, REDIRECT, None).await;
    tokens(&e, &res, "%20 for the space").await;
}

#[tokio::test]
async fn secret_in_body_refused() {
    let (e, key, user) = ready().await;
    let code = store_code(&e, key, user.id, &["signature"], None).await;
    let key_id = key.to_string();
    let base = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", REDIRECT),
    ];
    let right = basic(key, SECRET);
    let in_body = |extra: &[(&'static str, &'static str)]| {
        let mut f = base.to_vec();
        f.extend_from_slice(extra);
        f
    };
    let mut without_basic = in_body(&[("client_secret", SECRET)]);
    without_basic.push(("client_id", key_id.as_str()));
    let res = post_token(&e, &[], &without_basic).await;
    assert_error(&res, OAuthError::InvalidClient, "without Basic");
    for value in [SECRET, ""] {
        let res = post_token(&e, &[right.as_str()], &in_body(&[("client_secret", value)])).await;
        assert_error(&res, OAuthError::InvalidClient, value);
    }
    // The code was not touched: Basic alone works.
    let res = post_token(&e, &[right.as_str()], &base).await;
    tokens(&e, &res, "Basic alone").await;
}

#[tokio::test]
async fn public_key_without_pkce_impossible() {
    let e = env().await;
    let key = add_key(&e, &[], &["signature"]).await;
    let user = add_user(&e, EMAIL, UserStatus::Active).await;
    // `/oauth/auth` refuses a public key without a challenge.
    let mut p = auth_params(key);
    p.retain(|(k, _)| k != "code_challenge" && k != "code_challenge_method");
    let res = send(&e.app, get_auth(&p)).await;
    assert_eq!(res.status, StatusCode::FOUND, "{}", res.body);
    assert_eq!(
        header_str(&res.headers, header::LOCATION),
        Some(format!("{REDIRECT}?error=invalid_request&state=st-1").as_str())
    );

    // A code stored without a challenge all the same: refused, with or
    // without a verifier.
    for verifier in [None, Some(VERIFIER)] {
        let code = store_code(&e, key, user.id, &["signature"], None).await;
        let res = exchange(&e, Auth::Public(key), &code, REDIRECT, verifier).await;
        assert_error(&res, OAuthError::InvalidGrant, &format!("{verifier:?}"));
    }

    // A public key that sends Basic: it has no secret to match.
    let code = store_code(&e, key, user.id, &["signature"], Some(CHALLENGE)).await;
    for secret in [SECRET, ""] {
        let res = exchange(
            &e,
            Auth::Basic(key, secret),
            &code,
            REDIRECT,
            Some(VERIFIER),
        )
        .await;
        assert_error(&res, OAuthError::InvalidClient, secret);
    }
    // With its client_id and PKCE it goes on.
    let res = exchange(&e, Auth::Public(key), &code, REDIRECT, Some(VERIFIER)).await;
    let t = tokens(&e, &res, "a public key with PKCE").await;
    assert_eq!(t.claims.client_id, key);
}

#[tokio::test]
async fn refresh_rotates() {
    let (e, key, user) = ready().await;
    let auth = Auth::Basic(key, SECRET);
    let first = issue(&e, key, user.id, &["signature"]).await;
    let second = tokens(&e, &refresh(&e, auth, &first.refresh, None).await, "R1").await;
    assert_ne!(second.refresh, first.refresh);
    assert_ne!(second.claims.jti, first.claims.jti);
    assert_eq!(second.claims.sub, user.id);
    assert_eq!(second.claims.client_id, key);
    assert_eq!(second.scope, "signature");
    let row = refresh_row(&e, &second.refresh).await.expect("R2 is live");
    assert_eq!(row.user_id, user.id);
    let third = tokens(&e, &refresh(&e, auth, &second.refresh, None).await, "R2").await;
    assert_ne!(third.refresh, second.refresh);
    // The family is one: each new token has the first one's family.
    let row3 = refresh_row(&e, &third.refresh).await.expect("R3 is live");
    assert_eq!(row3.family_id, row.family_id);
}

#[tokio::test]
async fn refresh_keeps_family_expiry() {
    let (e, key, user) = ready().await;
    let auth = Auth::Basic(key, SECRET);
    let first = issue(&e, key, user.id, &["signature"]).await;
    e.clock.advance(Duration::days(1));
    let second = tokens(
        &e,
        &refresh(&e, auth, &first.refresh, None).await,
        "a day on",
    )
    .await;
    let row = refresh_row(&e, &second.refresh).await.expect("R2 is live");
    assert_eq!(row.expires_at, t0() + Duration::days(30));
    // At thirty days from the code, the latest token has expired.
    e.clock.set(t0() + Duration::days(30));
    let res = refresh(&e, auth, &second.refresh, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "at thirty days");
}

#[tokio::test]
async fn refresh_extended_renews_expiry() {
    let (e, key, user) = ready().await;
    let auth = Auth::Basic(key, SECRET);
    let first = issue(&e, key, user.id, &["signature", "extended"]).await;
    assert_eq!(first.scope, "signature extended");
    e.clock.advance(Duration::days(10));
    let second = tokens(
        &e,
        &refresh(&e, auth, &first.refresh, None).await,
        "ten days on",
    )
    .await;
    assert_eq!(second.scope, "signature extended");
    let row = refresh_row(&e, &second.refresh).await.expect("R2 is live");
    assert_eq!(row.expires_at, t0() + Duration::days(40));
}

#[tokio::test]
async fn refresh_reuse_revokes_family() {
    let (e, key, user) = ready().await;
    let auth = Auth::Basic(key, SECRET);
    let first = issue(&e, key, user.id, &["signature"]).await;
    let second = tokens(&e, &refresh(&e, auth, &first.refresh, None).await, "R1").await;
    let res = refresh(&e, auth, &first.refresh, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "R1 again");
    let res = refresh(&e, auth, &second.refresh, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "R2 after the reuse");
}

#[tokio::test]
async fn refresh_scope_may_only_narrow() {
    let (e, key, user) = ready().await;
    let auth = Auth::Basic(key, SECRET);
    let first = issue(&e, key, user.id, &["signature", "impersonation"]).await;
    assert_eq!(first.scope, "signature impersonation");

    let narrow = tokens(
        &e,
        &refresh(&e, auth, &first.refresh, Some("signature")).await,
        "narrowed",
    )
    .await;
    assert_eq!(narrow.scope, "signature");
    assert_eq!(narrow.claims.scope, "signature");
    // The new refresh token keeps the original scopes (RFC 6749 §6).
    let row = refresh_row(&e, &narrow.refresh).await.expect("live");
    assert_eq!(
        row.scopes,
        BTreeSet::from(["impersonation".to_owned(), "signature".to_owned()])
    );

    // The next refresh may ask for the original scopes again.
    let wide = tokens(
        &e,
        &refresh(&e, auth, &narrow.refresh, Some("signature impersonation")).await,
        "the original scopes",
    )
    .await;
    assert_eq!(wide.scope, "signature impersonation");

    // Wider, unknown or malformed: invalid_scope, and the token presented
    // stays live.
    for scope in [
        "extended",
        "signature extended",
        "unknown_name",
        "sig\"nature",
        "   ",
    ] {
        let res = refresh(&e, auth, &wide.refresh, Some(scope)).await;
        assert_error(&res, OAuthError::InvalidScope, scope);
        assert!(refresh_row(&e, &wide.refresh).await.is_some(), "{scope}");
    }
    let last = tokens(&e, &refresh(&e, auth, &wide.refresh, None).await, "after").await;
    assert_eq!(last.scope, "signature impersonation");
}

#[tokio::test]
async fn refresh_of_other_key_refused() {
    let (e, a, user) = ready().await;
    let b = add_key(&e, &[SECRET_2], &["signature"]).await;
    let first = issue(&e, a, user.id, &["signature"]).await;
    let res = refresh(&e, Auth::Basic(b, SECRET_2), &first.refresh, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "another key");
    // Burnt: its own key gets nothing either.
    let res = refresh(&e, Auth::Basic(a, SECRET), &first.refresh, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "its own key after");
}

#[tokio::test]
async fn code_double_submit_issues_one_code() {
    let (e, key, _user) = ready().await;
    let step = password_step(&e, &auth_params(key)).await;
    let first = post_step(&e, &step, "/oauth/consent", ("decision", "allow")).await;
    let code = code_from(&first, "the first post");
    // The same form again: the request is spent, no second code.
    let second = post_step(&e, &step, "/oauth/consent", ("decision", "allow")).await;
    assert_eq!(second.status, StatusCode::BAD_REQUEST, "{}", second.body);
    assert!(second.headers.get(header::LOCATION).is_none());
    // The one code exchanges once.
    let auth = Auth::Basic(key, SECRET);
    let res = exchange(&e, auth, &code, REDIRECT, Some(VERIFIER)).await;
    tokens(&e, &res, "the code").await;
    let res = exchange(&e, auth, &code, REDIRECT, Some(VERIFIER)).await;
    assert_error(&res, OAuthError::InvalidGrant, "the code again");
}

#[tokio::test]
async fn disabled_user_refresh_refused() {
    let (e, key, user) = ready().await;
    let auth = Auth::Basic(key, SECRET);
    let first = issue(&e, key, user.id, &["signature"]).await;
    let code = store_code(&e, key, user.id, &["signature"], None).await;
    set_status(&e, &user, UserStatus::Disabled).await;
    let res = refresh(&e, auth, &first.refresh, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "refresh");
    let res = exchange(&e, auth, &code, REDIRECT, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "a code");
    // Both were burnt: active again, the user's client gets nothing from
    // them.
    set_status(&e, &user, UserStatus::Active).await;
    let res = refresh(&e, auth, &first.refresh, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "refresh, active again");
    let res = exchange(&e, auth, &code, REDIRECT, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "the code, active again");
}

#[tokio::test]
async fn withdrawn_scope_code_refused() {
    let (e, key, user) = ready().await;
    let auth = Auth::Basic(key, SECRET);
    let code = store_code(&e, key, user.id, &["signature", "impersonation"], None).await;
    // The control holds only scopes that stay on the key.
    let control = store_code(&e, key, user.id, &["signature"], None).await;
    set_allowed(&e, key, &["signature", "extended"]).await;
    let res = exchange(&e, auth, &code, REDIRECT, None).await;
    assert_error(
        &res,
        OAuthError::InvalidGrant,
        "a code with a withdrawn scope",
    );
    assert!(stored_code(&e, &code).await.is_none(), "the code is used");
    let res = exchange(&e, auth, &control, REDIRECT, None).await;
    let t = tokens(&e, &res, "the control").await;
    assert_eq!(t.scope, "signature");
    // Burnt: with the scope back on the key, the code still gets nothing.
    set_allowed(&e, key, &["signature", "impersonation", "extended"]).await;
    let res = exchange(&e, auth, &code, REDIRECT, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "the code, scope back");
}

#[tokio::test]
async fn withdrawn_scope_refresh_refused() {
    let (e, key, user) = ready().await;
    let auth = Auth::Basic(key, SECRET);
    let first = issue(&e, key, user.id, &["signature", "impersonation"]).await;
    // The control holds only scopes that stay on the key.
    let control = issue(&e, key, user.id, &["signature"]).await;
    set_allowed(&e, key, &["signature", "extended"]).await;
    let res = refresh(&e, auth, &first.refresh, None).await;
    assert_error(
        &res,
        OAuthError::InvalidGrant,
        "a token with a withdrawn scope",
    );
    assert!(
        refresh_row(&e, &first.refresh).await.is_none(),
        "the token is used"
    );
    let res = refresh(&e, auth, &control.refresh, None).await;
    let t = tokens(&e, &res, "the control").await;
    assert_eq!(t.scope, "signature");
    // Burnt: with the scope back on the key, the token still gets nothing.
    set_allowed(&e, key, &["signature", "impersonation", "extended"]).await;
    let res = refresh(&e, auth, &first.refresh, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "the token, scope back");
}

#[tokio::test]
async fn parameters_once() {
    let (e, key, user) = ready().await;
    let right = basic(key, SECRET);
    let auth = [right.as_str()];
    let code = store_code(&e, key, user.id, &["signature"], None).await;
    let c = code.as_str();
    let key_id = key.to_string();
    let k = key_id.as_str();
    let grant = ("grant_type", "authorization_code");
    let cases: [(&str, Vec<(&str, &str)>); 6] = [
        ("no code", vec![grant, ("redirect_uri", REDIRECT)]),
        (
            "an empty code",
            vec![grant, ("code", ""), ("redirect_uri", REDIRECT)],
        ),
        (
            "the code twice",
            vec![grant, ("code", c), ("code", c), ("redirect_uri", REDIRECT)],
        ),
        (
            "redirect_uri twice",
            vec![
                grant,
                ("code", c),
                ("redirect_uri", REDIRECT),
                ("redirect_uri", REDIRECT),
            ],
        ),
        (
            "the verifier twice",
            vec![
                grant,
                ("code", c),
                ("redirect_uri", REDIRECT),
                ("code_verifier", VERIFIER),
                ("code_verifier", VERIFIER),
            ],
        ),
        (
            "client_id twice",
            vec![
                grant,
                ("code", c),
                ("redirect_uri", REDIRECT),
                ("client_id", k),
                ("client_id", k),
            ],
        ),
    ];
    for (what, form) in &cases {
        let res = post_token(&e, &auth, form).await;
        assert_error(&res, OAuthError::InvalidRequest, what);
    }
    // None of them used the code.
    let res = post_token(&e, &auth, &[grant, ("code", c), ("redirect_uri", REDIRECT)]).await;
    let first = tokens(&e, &res, "the code once").await;

    // The refresh grant: no token, the token twice, `scope` twice.
    let r = first.refresh.as_str();
    let refresh_grant = ("grant_type", "refresh_token");
    for (what, form) in [
        ("no refresh_token", vec![refresh_grant]),
        (
            "the token twice",
            vec![refresh_grant, ("refresh_token", r), ("refresh_token", r)],
        ),
        (
            "scope twice",
            vec![
                refresh_grant,
                ("refresh_token", r),
                ("scope", "signature"),
                ("scope", "signature"),
            ],
        ),
    ] {
        let res = post_token(&e, &auth, &form).await;
        assert_error(&res, OAuthError::InvalidRequest, what);
    }
    // The token is still live; an empty `scope` counts as none.
    let res = post_token(
        &e,
        &auth,
        &[refresh_grant, ("refresh_token", r), ("scope", "")],
    )
    .await;
    let next = tokens(&e, &res, "an empty scope").await;
    assert_eq!(next.scope, "signature");
}

#[tokio::test]
async fn disabled_key_refused() {
    let (e, key, user) = ready().await;
    let auth = Auth::Basic(key, SECRET);
    let first = issue(&e, key, user.id, &["signature"]).await;
    let code = store_code(&e, key, user.id, &["signature"], None).await;
    let set = async |disabled| {
        let mut tx = e.store.begin().await.unwrap();
        assert!(
            tx.set_integration_key_disabled(key, disabled)
                .await
                .unwrap()
        );
        tx.commit().await.unwrap();
    };
    set(true).await;
    let res = exchange(&e, auth, &code, REDIRECT, None).await;
    assert_error(&res, OAuthError::InvalidClient, "a code");
    let res = refresh(&e, auth, &first.refresh, None).await;
    assert_error(&res, OAuthError::InvalidClient, "a refresh token");
    // Nothing was used up.
    set(false).await;
    let res = exchange(&e, auth, &code, REDIRECT, None).await;
    tokens(&e, &res, "the code, the key enabled").await;
    let res = refresh(&e, auth, &first.refresh, None).await;
    tokens(&e, &res, "the token, the key enabled").await;
}

// ------------------------------------------------ revocation (RFC 7009)

/// `POST /oauth/revoke` with `form`, authenticated as `auth`.
async fn revoke(e: &Env, auth: Auth<'_>, form: &[(&str, &str)]) -> Res {
    let mut form = form.to_vec();
    let mut req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/revoke")
        .header(header::HOST, OAUTH_HOST)
        .header(header::CONTENT_TYPE, FORM);
    let id;
    match auth {
        Auth::Basic(key, secret) => req = req.header(header::AUTHORIZATION, basic(key, secret)),
        Auth::Public(key) => {
            id = key.to_string();
            form.push(("client_id", id.as_str()));
        }
    }
    send(&e.app, req.body(Body::from(urlencoded(&form))).unwrap()).await
}

/// A `200` revocation: empty body, not cached.
fn assert_revoked(res: &Res, what: &str) {
    assert_eq!(res.status, StatusCode::OK, "{what}: {}", res.body);
    assert_eq!(res.body, "", "{what}");
    assert_eq!(
        header_str(&res.headers, header::CACHE_CONTROL),
        Some("no-store"),
        "{what}"
    );
}

#[tokio::test]
async fn revoke_ends_the_whole_family() {
    let (e, key, user) = ready().await;
    let auth = Auth::Basic(key, SECRET);
    let first = issue(&e, key, user.id, &["signature"]).await;
    let second = tokens(&e, &refresh(&e, auth, &first.refresh, None).await, "R1").await;
    let other = issue(&e, key, user.id, &["signature"]).await;
    // The used token names the family too.
    let res = revoke(&e, auth, &[("token", &first.refresh)]).await;
    assert_revoked(&res, "R1, used");
    assert!(
        refresh_row(&e, &second.refresh).await.is_none(),
        "R2 revoked"
    );
    let res = refresh(&e, auth, &second.refresh, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "R2 after the revocation");
    assert!(
        refresh_row(&e, &other.refresh).await.is_some(),
        "another login of the same key stays"
    );
    // Again, and with a hint: still 200 (RFC 7009 §2.2).
    let res = revoke(
        &e,
        auth,
        &[
            ("token", &second.refresh),
            ("token_type_hint", "refresh_token"),
        ],
    )
    .await;
    assert_revoked(&res, "R2 again");
    let res = revoke(
        &e,
        auth,
        &[
            ("token", &other.refresh),
            ("token_type_hint", "access_token"),
        ],
    )
    .await;
    assert_revoked(&res, "a wrong hint is ignored");
    assert!(refresh_row(&e, &other.refresh).await.is_none());
}

#[tokio::test]
async fn revoke_by_a_public_key() {
    let e = env().await;
    let key = add_key(&e, &[], &["signature"]).await;
    let user = add_user(&e, EMAIL, UserStatus::Active).await;
    let code = store_code(&e, key, user.id, &["signature"], Some(CHALLENGE)).await;
    let res = exchange(&e, Auth::Public(key), &code, REDIRECT, Some(VERIFIER)).await;
    let first = tokens(&e, &res, "the code").await;
    let res = revoke(&e, Auth::Public(key), &[("token", &first.refresh)]).await;
    assert_revoked(&res, "public key");
    assert!(refresh_row(&e, &first.refresh).await.is_none());
}

#[tokio::test]
async fn revoke_leaves_another_keys_token() {
    let (e, a, user) = ready().await;
    let b = add_key(&e, &[SECRET_2], &["signature"]).await;
    let first = issue(&e, a, user.id, &["signature"]).await;
    let res = revoke(&e, Auth::Basic(b, SECRET_2), &[("token", &first.refresh)]).await;
    assert_revoked(&res, "the same answer as a revocation");
    assert!(
        refresh_row(&e, &first.refresh).await.is_some(),
        "another key's token stays live"
    );
}

#[tokio::test]
async fn revoke_refusals() {
    let (e, key, user) = ready().await;
    let first = issue(&e, key, user.id, &["signature"]).await;
    let auth = Auth::Basic(key, SECRET);
    let token = first.refresh.as_str();
    let res = revoke(&e, Auth::Basic(key, SECRET_2), &[("token", token)]).await;
    assert_error(&res, OAuthError::InvalidClient, "wrong secret");
    let res = revoke(&e, auth, &[]).await;
    assert_error(&res, OAuthError::InvalidRequest, "no token");
    let res = revoke(&e, auth, &[("token", "")]).await;
    assert_error(&res, OAuthError::InvalidRequest, "empty token");
    let res = revoke(&e, auth, &[("token", token), ("token", token)]).await;
    assert_error(&res, OAuthError::InvalidRequest, "token twice");
    let res = revoke(
        &e,
        auth,
        &[
            ("token", token),
            ("token_type_hint", "refresh_token"),
            ("token_type_hint", "refresh_token"),
        ],
    )
    .await;
    assert_error(&res, OAuthError::InvalidRequest, "hint twice");
    let res = post_token_at(&e, "/oauth/revoke", &[("token", token)]).await;
    assert_error(&res, OAuthError::InvalidClient, "no client");
    assert!(
        refresh_row(&e, token).await.is_some(),
        "no refusal revoked anything"
    );
    let res = revoke(&e, auth, &[("token", "not-a-token")]).await;
    assert_revoked(&res, "an unknown token");
    // An access token can't be revoked: it ends when it expires.
    let access = access_of(&e, key).await;
    let res = revoke(&e, auth, &[("token", &access)]).await;
    assert_error(&res, OAuthError::UnsupportedTokenType, "an access token");
    let res = get_at(&e, "/oauth/revoke").await;
    assert_eq!(res.status, StatusCode::METHOD_NOT_ALLOWED);
    assert!(refresh_row(&e, token).await.is_some());
}

/// `POST path` with `form` and no client authentication.
async fn post_token_at(e: &Env, path: &str, form: &[(&str, &str)]) -> Res {
    let req = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, OAUTH_HOST)
        .header(header::CONTENT_TYPE, FORM)
        .body(Body::from(urlencoded(form)))
        .unwrap();
    send(&e.app, req).await
}

async fn get_at(e: &Env, path: &str) -> Res {
    let req = Request::builder()
        .method(Method::GET)
        .uri(path)
        .header(header::HOST, OAUTH_HOST)
        .body(Body::empty())
        .unwrap();
    send(&e.app, req).await
}

/// A fresh access token of `key`, from a code for a new user.
async fn access_of(e: &Env, key: IntegrationKeyId) -> String {
    let user = add_user(e, "grace@example.test", UserStatus::Active).await;
    let code = store_code(e, key, user.id, &["signature"], None).await;
    let res = exchange(e, Auth::Basic(key, SECRET), &code, REDIRECT, None).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    let v: Value = serde_json::from_str(&res.body).unwrap();
    v["access_token"].as_str().unwrap().to_owned()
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

/// Who leaves the account gets nothing more from a key that its admin made:
/// neither for a code nor for a refresh token.
#[tokio::test]
async fn members_only_key_needs_membership() {
    let (e, key, user) = ready().await;
    members_only(&e, key).await;
    let auth = Auth::Basic(key, SECRET);
    let first = issue(&e, key, user.id, &["signature"]).await;
    assert_eq!(first.claims.accounts, [e.account]);
    let second = tokens(
        &e,
        &refresh(&e, auth, &first.refresh, None).await,
        "a member",
    )
    .await;
    let code = store_code(&e, key, user.id, &["signature"], None).await;
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.delete_membership(user.id, e.account).await.unwrap());
    tx.commit().await.unwrap();
    let res = exchange(&e, auth, &code, REDIRECT, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "the code");
    let res = refresh(&e, auth, &second.refresh, None).await;
    assert_error(&res, OAuthError::InvalidGrant, "the refresh token");
}
