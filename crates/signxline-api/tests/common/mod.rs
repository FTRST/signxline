//! An in-process REST router on a throwaway SQLite store and disk blobs in
//! a temporary directory, a clock fixed at `t0()`, tokens signed with the
//! Plan 1.2 token keys, and [`Env::call`], which checks every JSON answer
//! against the contract (`api/esignature.yaml`). Every key, user and token
//! is made by the test.

#![allow(dead_code)]

use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use serde_json::{Value, json};
use signxline_api::{ApiConfig, ApiState, router};
use signxline_apitool::Contract;
use signxline_core::{AccountId, IntegrationKeyId, KeyRing, MasterKey, UserId};
use signxline_oauth::token;
use signxline_oauth::{
    AccessClaims, Clock, FixedClock, HostsConfig, Limiter, LimitsConfig, OAuthState, ScopeLog,
    TokenKeys,
};
use signxline_store::sqlite::SqliteStore;
use signxline_store::{Account, BlobConfig, Blobs, Membership, Role, Store, User, UserStatus};
use time::{Duration, OffsetDateTime};
use tower::ServiceExt;

pub const OAUTH_HOST: &str = "auth.example";
pub const REST_HOST: &str = "api.example";
/// `https://` and the OAuth host, as the server issues tokens (Plan 1.2
/// spec §7.6).
pub const ISS: &str = "https://auth.example";
/// The largest response body the tests read.
const MAX_BODY: usize = 1 << 20;

pub fn t0() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
}

/// When the test accounts and users were made: 2023-11-14T22:13:20Z.
pub fn created() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap()
}

pub struct Env {
    _dir: tempfile::TempDir,
    pub store: Arc<dyn Store>,
    pub ring: KeyRing,
    pub oauth: Arc<OAuthState>,
    pub api: Arc<ApiState>,
    /// The REST router, as `signxline_api::router` builds it.
    pub app: Router,
    pub contract: Contract,
    /// Account A, with `admin_a` (admin) and `sender_a` (sender).
    pub a: Account,
    /// Account B, with no member.
    pub b: Account,
    pub admin_a: User,
    pub sender_a: User,
}

/// The environment with the default `api` configuration.
pub async fn env() -> Env {
    env_with(ApiConfig::default()).await
}

pub async fn env_with(config: ApiConfig) -> Env {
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
    let oauth = Arc::new(OAuthState {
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
    let blobs = Blobs::new(
        &BlobConfig::Disk {
            path: dir.path().join("blobs"),
        },
        ring.clone(),
    )
    .unwrap();
    let api = Arc::new(ApiState::new(oauth.clone(), store.clone(), blobs, config));
    let app = router(api.clone());
    let contract = Contract::load(&contract_path()).unwrap();

    let a = add_account(&*store, &ring, "Account A").await;
    let b = add_account(&*store, &ring, "Account B").await;
    let admin_a = add_user(&*store, "Admin A", "admin-a@example.test").await;
    let sender_a = add_user(&*store, "Sender A", "sender-a@example.test").await;
    add_member(&*store, admin_a.id, a.id, Role::Admin).await;
    add_member(&*store, sender_a.id, a.id, Role::Sender).await;
    Env {
        _dir: dir,
        store,
        ring,
        oauth,
        api,
        app,
        contract,
        a,
        b,
        admin_a,
        sender_a,
    }
}

fn contract_path() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../api/esignature.yaml")
}

async fn add_account(store: &dyn Store, ring: &KeyRing, name: &str) -> Account {
    let account = Account {
        id: AccountId::new(),
        name: name.to_owned(),
        wrapped_key: ring.new_account_key().1,
        settings: json!({}),
        created_at: created(),
    };
    let mut tx = store.begin().await.unwrap();
    tx.upsert_account(&account).await.unwrap();
    tx.commit().await.unwrap();
    account
}

async fn add_user(store: &dyn Store, name: &str, email: &str) -> User {
    let user = User {
        id: UserId::new(),
        email: email.to_owned(),
        name: name.to_owned(),
        password_hash: None,
        status: UserStatus::Active,
        created_at: created(),
    };
    let mut tx = store.begin().await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
    user
}

async fn add_member(store: &dyn Store, user: UserId, account: AccountId, role: Role) {
    let mut tx = store.begin().await.unwrap();
    tx.upsert_membership(&Membership {
        user_id: user,
        account_id: account,
        is_default: true,
        role,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

impl Env {
    /// A further user, active, with no membership yet.
    pub async fn add_user(&self, name: &str, email: &str) -> User {
        add_user(&*self.store, name, email).await
    }

    /// Makes `user` a member of `account` with `role`.
    pub async fn add_member(&self, user: UserId, account: AccountId, role: Role) {
        add_member(&*self.store, user, account, role).await
    }

    /// A token for `user` with `scopes`, naming `account`, issued now and
    /// valid for an hour, signed by the live key as the server signs one.
    pub async fn token(&self, user: &User, account: AccountId, scopes: &[&str]) -> String {
        let claims = AccessClaims {
            iss: ISS.to_owned(),
            sub: user.id,
            scope: scopes.join(" "),
            iat: t0(),
            exp: t0() + Duration::hours(1),
            client_id: IntegrationKeyId::new(),
            jti: signxline_oauth::random::token().expose().to_owned(),
            accounts: vec![account],
        };
        let signer = self.oauth.token_keys.signer().await.unwrap();
        token::issue(&signer, &claims).unwrap().expose().to_owned()
    }

    /// A `signature` token of `user` for account A.
    pub async fn token_a(&self, user: &User) -> String {
        self.token(user, self.a.id, &["signature"]).await
    }

    /// Sends `method path` to the REST router with `Host: host`, the bearer
    /// `token` when given, and `body` as JSON when given.
    pub async fn send(
        &self,
        host: &str,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, host);
        if let Some(token) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let req = match body {
            Some(body) => req
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::to_vec(body).unwrap())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let body = to_bytes(res.into_body(), MAX_BODY).await.unwrap().to_vec();
        (status, headers, body)
    }

    /// Sends to the REST host and returns the body as JSON: `null` when it
    /// is empty, a string when it is not JSON. Every JSON answer is checked
    /// against the contract's schema for `op_id` and the status.
    pub async fn call(
        &self,
        op_id: &str,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> (StatusCode, HeaderMap, Value) {
        let (status, headers, bytes) = self.send(REST_HOST, method, path, token, body).await;
        let is_json = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("application/json"));
        let value = if is_json {
            let value: Value = serde_json::from_slice(&bytes).unwrap();
            if let Err(errors) = self.contract.check_response(op_id, status.as_u16(), &value) {
                panic!("{op_id} {status}: the answer breaks the contract: {errors:?}");
            }
            value
        } else if bytes.is_empty() {
            Value::Null
        } else {
            Value::String(String::from_utf8_lossy(&bytes).into_owned())
        };
        (status, headers, value)
    }
}

/// `/restapi/v2.1/accounts/{account}` and `rest`.
pub fn account_path(account: AccountId, rest: &str) -> String {
    format!("/restapi/v2.1/accounts/{account}{rest}")
}

/// The `errorCode` of an error body.
pub fn error_code(body: &Value) -> &str {
    body["errorCode"].as_str().unwrap_or("")
}
