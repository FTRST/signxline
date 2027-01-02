//! An in-process REST router on a throwaway SQLite store and disk blobs in
//! a temporary directory, a clock fixed at `t0()`, tokens signed with the
//! Plan 1.2 token keys, and [`Env::call`], which checks every JSON answer
//! against the contract (`api/esignature.yaml`). Every key, user and token
//! is made by the test.
//!
//! The REST state's store is a [`FaultStore`] around the real one: it
//! forwards every `Store` and `Tx` method, and its [`Faults`] let a test fail
//! `insert_envelope` with `Conflict`, or make `commit` fail without
//! committing, or commit and then wait on a signal that never comes, or run
//! a future of the test's right after a `rollback`, or make
//! `update_envelope_if_version` lose. The hooks are off until a test sets
//! them. It also records every job enqueued through it
//! ([`Faults::enqueued`]). `Env::store` is the real store, for the test's own
//! reads.
//!
//! The REST state's renderer is a [`renderer::LocalRenderer`], which runs
//! the render worker's calls in this process, and its build is
//! [`TEST_BUILD`].

#![allow(dead_code)]

/// The conversions and the call runner of the render worker, compiled here
/// too, so that [`renderer::LocalRenderer`] runs the calls as the child
/// does (Plan 1.4b Task 7).
#[path = "../../../../apps/signxline/src/render/convert.rs"]
pub mod convert;
pub mod pdf;
pub mod renderer;

use signxline_store::{DateSettings, DownloadLink, DownloadSession, LaidValue, SealedFile};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::future::{Future, poll_fn};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Poll;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use signxline_api::{ApiConfig, ApiState, BuildId, HeaderCheck, Preparer, router};
use signxline_apitool::Contract;
use signxline_connect::ConnectConfig;
use signxline_core::access_code::CodeCheck;
use signxline_core::audit::{AuditRecord, verify_chain};
use signxline_core::{
    AccountId, BlobId, EnvelopeId, IntegrationKeyId, JobId, KeyRing, MasterKey, RecipientIdGuid,
    SealedSecret, TabId, UserId,
};
use signxline_oauth::{
    AccessClaims, Clock, FixedClock, HostsConfig, Limiter, LimitsConfig, OAuthState, ScopeLog,
    TokenKeys,
};
use signxline_oauth::{random, token};
use signxline_store::postgres::PgStore;
use signxline_store::sqlite::SqliteStore;
use signxline_store::{
    Account, AccountChange, AccountFieldRow, AdoptedSignatureRow, AnchorSourceRow, AuditEventRow,
    AuthCode, AuthRequest, BlobConfig, BlobMeta, Blobs, Builtin, Checked, CodeAttempt, CodeUse,
    ConnectConfigRow, ConnectTx, Consent, CustomFieldRow, DeliveryRow, DeliveryStatus, Derived,
    Detach, DisclosureRow, DocumentPrepRow, DocumentRow, Driver, EnvelopeFilter, EnvelopeKind,
    EnvelopePrepRow, EnvelopeRow, HmacKeyRow, InsertPages, InstanceInfo, IntegrationKey, Job,
    KeyPurpose, LinkUse, LoginSession, LostCodes, MailPlace, MailRow, MailStatus, Membership,
    Migration, NewDelivery, NewJob, PageImageRow, PageRow, Placed, Purge, RecipientAt,
    RecipientRow, RecipientViewRow, RefreshToken, RefreshUse, RsaPublicKey, Save, SchemaState,
    SessionGrant, Settled, SigningKey, SigningLinkRow, SigningSessionRow, SigningTx, SourceState,
    Store, StoreError, TabFilter, TabRow, TemplateRow, Tx, User, UserStatus, ViewUse, Viewer,
};
use time::{Duration, OffsetDateTime};
use tokio::sync::Notify;
use tower::ServiceExt;
use uuid::Uuid;

pub const OAUTH_HOST: &str = "auth.example";
pub const REST_HOST: &str = "api.example";
/// `https://` and the OAuth host, as the server issues tokens (Plan 1.2
/// spec §7.6).
pub const ISS: &str = "https://auth.example";
/// `signing.url`.
pub const SIGNING_URL: &str = "https://sign.example";
/// The largest response body the tests read.
const MAX_BODY: usize = 1 << 20;
/// The largest response body [`Env::send_bytes_large`] reads: an answer that
/// echoes a request of `TABS_BODY_LIMIT` (8 MiB) can pass [`MAX_BODY`]
/// (Plan 1.4b Task 11).
const LARGE_BODY: usize = 32 << 20;

pub fn t0() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
}

/// When the test accounts and users were made: 2023-11-14T22:13:20Z.
pub fn created() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap()
}

pub struct Env {
    pub _dir: tempfile::TempDir,
    /// The real store (the REST state's is a [`FaultStore`] around it).
    pub store: Arc<dyn Store>,
    pub ring: KeyRing,
    /// The clock of the server, at `t0()` until a test moves it.
    pub clock: Arc<FixedClock>,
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
    /// The folder the disk blobs live in.
    pub blob_dir: PathBuf,
    /// The hooks of the REST state's [`FaultStore`].
    pub faults: Arc<Faults>,
    /// The REST state's renderer, with its log of requests.
    pub renderer: Arc<renderer::LocalRenderer>,
}

/// Start the job with a rights change pending. SQLite waits at begin.
pub async fn during_rights_change(e: &Env, job: impl Future<Output = ()>) {
    let mut tx = e.store.begin().await.unwrap();
    tx.change_rights(e.a.id).await.unwrap();
    e.faults.order.lock().unwrap().clear();
    if POSTGRES.try_with(|_| ()).is_ok() {
        // Keep the change open until the job has discovered its account.
        *e.faults.pause_at.lock().unwrap() = vec!["share_rights", "lock_due", "hold_copy"];
        tokio::pin!(job);
        tokio::select! {
            () = &mut job => panic!("job skipped its claim"),
            () = e.faults.reached.notified() => {}
        }
        assert_eq!(e.faults.order.lock().unwrap().last(), Some(&"share_rights"));
        e.faults.release.notify_one();
        tokio::join!(biased; &mut job, async { tx.commit().await.unwrap() });
    } else {
        tokio::join!(biased; job, async { tx.commit().await.unwrap() });
    }
}

/// The build of the REST state in tests.
pub const TEST_BUILD: &str = "test-build-1";

tokio::task_local! {
    /// The database of the environments a test makes, if it is PostgreSQL.
    pub static POSTGRES: String;
    pub static BEFORE_SMS: ();
}

/// Runs `test` with its environments in one schema of its own in the database of
/// `SIGNXLINE_TEST_PG_URL`, which is dropped also when it panics. Skipped without
/// the variable; `make test-pg` sets it.
pub async fn on_postgres(test: impl Future<Output = ()>) {
    use sqlx::Connection;
    let Ok(base) = std::env::var("SIGNXLINE_TEST_PG_URL") else {
        println!("skipped: SIGNXLINE_TEST_PG_URL unset");
        return;
    };
    let schema = format!("t_{}", Uuid::new_v4().simple());
    let mut admin = sqlx::PgConnection::connect(&base).await.unwrap();
    let create = sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}"));
    sqlx::raw_sql(create).execute(&mut admin).await.unwrap();
    let sep = if base.contains('?') { '&' } else { '?' };
    let url = format!("{base}{sep}options=-c%20search_path%3D{schema}");
    let ended = unwound(POSTGRES.scope(url, test)).await;
    // What a failed test left running may still hold a lock.
    let drop = sqlx::AssertSqlSafe(format!(
        "SET lock_timeout = '10s'; DROP SCHEMA {schema} CASCADE"
    ));
    let dropped = sqlx::raw_sql(drop).execute(&mut admin).await;
    // The test's own panic comes first: it says what is wrong.
    if let Err(panic) = ended {
        resume_unwind(panic);
    }
    dropped.unwrap();
}

/// Runs one of several cases of a test, each with an environment of its own: on
/// PostgreSQL in a schema of its own.
#[allow(dead_code)]
pub async fn apart(case: impl Future<Output = ()>) {
    // On the heap: in a test build a case can fill a thread's stack.
    let case = Box::pin(case);
    if POSTGRES.try_with(|_| ()).is_ok() {
        Box::pin(on_postgres(case)).await;
    } else {
        case.await;
    }
}

/// Runs `test` to its end, or to its panic, which is the error.
async fn unwound(test: impl Future<Output = ()>) -> std::thread::Result<()> {
    let mut test = Box::pin(test);
    poll_fn(|cx| {
        let polled = catch_unwind(AssertUnwindSafe(|| test.as_mut().poll(cx)));
        polled.map_or_else(|panic| Poll::Ready(Err(panic)), |poll| poll.map(Ok))
    })
    .await
}

/// Makes a test on each database of the functions named, which take no
/// argument. A file that uses it has [`on_postgres`] in scope.
#[allow(unused_macros)]
macro_rules! on_both_databases {
    ($($(#[$attr:meta])* $name:ident,)*) => {
        mod sqlite {
            $(#[tokio::test]
            $(#[$attr])*
            async fn $name() {
                super::$name().await;
            })*
        }

        mod postgres {
            $(#[tokio::test]
            $(#[$attr])*
            async fn $name() {
                super::on_postgres(super::$name()).await;
            })*
        }
    };
}
#[allow(unused_imports)]
pub(crate) use on_both_databases;

/// The environment with the default `api` configuration.
pub async fn env() -> Env {
    env_with(ApiConfig::default()).await
}

pub async fn env_with(config: ApiConfig) -> Env {
    env_full(config, None).await
}

/// The environment for the tests of Plan 1.4b that read PDFs: the default
/// `api` configuration, a [`renderer::LocalRenderer`] and the build
/// [`TEST_BUILD`], with the preparer `ApiState::new` sets, the worker's
/// (`signxline_api::prepare::WorkerPreparer`, Task 9c). [`env`] keeps
/// [`signxline_api::HeaderCheck`].
pub async fn env_pdf() -> Env {
    build_env(ApiConfig::default(), Preparing::Worker, |_| {}).await
}

/// [`env_pdf`] with `change` made to the REST state after it was built,
/// for example another converter.
pub async fn env_pdf_with(change: impl FnOnce(&mut ApiState)) -> Env {
    build_env(ApiConfig::default(), Preparing::Worker, change).await
}

/// The environment with `config`, a [`renderer::LocalRenderer`], the build
/// [`TEST_BUILD`], and `preparer` when given, else
/// [`signxline_api::HeaderCheck`], so that Plan 1.3's tests run as before
/// (Plan 1.4b Task 9c).
pub async fn env_full(config: ApiConfig, preparer: Option<Arc<dyn Preparer>>) -> Env {
    env_built(config, |state| {
        if let Some(preparer) = preparer {
            state.preparer = preparer;
        }
    })
    .await
}

/// The environment with `config`, [`signxline_api::HeaderCheck`] as
/// preparer (as [`env_full`]), and `change` made to the REST state.
pub async fn env_built(config: ApiConfig, change: impl FnOnce(&mut ApiState)) -> Env {
    build_env(config, Preparing::Header, change).await
}

/// Which preparer the REST state gets before `change`.
enum Preparing {
    /// [`signxline_api::HeaderCheck`].
    Header,
    /// The one `ApiState::new` sets.
    Worker,
}

pub fn oauth_state(store: Arc<dyn Store>, ring: KeyRing, clock: Arc<dyn Clock>) -> Arc<OAuthState> {
    Arc::new(OAuthState {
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
    })
}

async fn build_env(
    config: ApiConfig,
    preparing: Preparing,
    change: impl FnOnce(&mut ApiState),
) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let url = format!(
        "sqlite://{}?mode=rwc",
        dir.path().join("db.sqlite").display()
    );
    let store: Arc<dyn Store> = match POSTGRES.try_with(String::clone) {
        Ok(url) => Arc::new(PgStore::open(&url).await.unwrap()),
        Err(_) => Arc::new(SqliteStore::open(&url).await.unwrap()),
    };
    if BEFORE_SMS.try_with(|_| ()).is_ok() {
        let all = store.migrations();
        let sms = all.iter().position(|m| m.name == "sms").unwrap();
        store.migrate_with(&all[..sms]).await.unwrap();
    } else {
        store.migrate().await.unwrap();
    }
    let ring = KeyRing::new(MasterKey::generate());
    let fixed = Arc::new(FixedClock::new(t0()));
    let clock: Arc<dyn Clock> = fixed.clone();
    assert!(
        TokenKeys::ensure_first(&*store, &ring, &*clock)
            .await
            .unwrap()
    );
    let oauth = oauth_state(store.clone(), ring.clone(), clock);
    let blob_dir = dir.path().join("blobs");
    let blobs = Blobs::new(
        &BlobConfig::Disk {
            path: blob_dir.clone(),
        },
        ring.clone(),
    )
    .unwrap();
    let faults = Arc::new(Faults::new(blob_dir.clone()));
    let api_store: Arc<dyn Store> = Arc::new(FaultStore {
        inner: store.clone(),
        faults: faults.clone(),
    });
    let renderer = renderer::LocalRenderer::new();
    let mut state = ApiState::new(
        oauth.clone(),
        api_store,
        blobs,
        config,
        ConnectConfig::default(),
        renderer.clone(),
        BuildId::new(TEST_BUILD),
    );
    state.signing_url = Some(SIGNING_URL.parse().unwrap());
    match preparing {
        Preparing::Header => state.preparer = Arc::new(HeaderCheck),
        Preparing::Worker => {}
    }
    change(&mut state);
    let api = Arc::new(state);
    let app = router(api.clone());
    let contract = Contract::load(&contract_path()).unwrap();

    let a = add_account(&*store, &ring, "Account A").await;
    let b = add_account(&*store, &ring, "Account B").await;
    let admin_a = add_user(&*store, "Admin A", "admin-a@example.test").await;
    let sender_a = add_user(&*store, "Sender A", "sender-a@example.test").await;
    add_member(&*store, admin_a.id, a.id, Builtin::Admin).await;
    add_member(&*store, sender_a.id, a.id, Builtin::Sender).await;
    Env {
        _dir: dir,
        store,
        ring,
        clock: fixed,
        oauth,
        api,
        app,
        contract,
        a,
        b,
        admin_a,
        sender_a,
        blob_dir,
        faults,
        renderer,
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

async fn add_member(store: &dyn Store, user: UserId, account: AccountId, role: Builtin) {
    let mut tx = store.begin().await.unwrap();
    tx.upsert_membership(&Membership {
        user_id: user,
        account_id: account,
        is_default: true,
        profile: role.into(),
        status: signxline_store::MemberStatus::Active,
        added_at: None,
        closed_at: None,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

impl Env {
    pub fn sqlite_path(&self) -> PathBuf {
        self._dir.path().join("db.sqlite")
    }

    /// A further user, active, with no membership yet.
    pub async fn add_user(&self, name: &str, email: &str) -> User {
        add_user(&*self.store, name, email).await
    }

    /// Makes `user` a member of `account` with `role`.
    pub async fn add_member(&self, user: UserId, account: AccountId, role: Builtin) {
        add_member(&*self.store, user, account, role).await
    }

    /// A token for `user` with `scopes`, naming `account`, issued now and
    /// valid for an hour, signed by the live key as the server signs one.
    pub async fn token(&self, user: &User, account: AccountId, scopes: &[&str]) -> String {
        let key = self.integration_key().await;
        self.token_for(user, account, scopes, key).await
    }

    /// A new integration key of account A.
    pub async fn integration_key(&self) -> IntegrationKeyId {
        let id = IntegrationKeyId::new();
        let mut tx = self.store.begin().await.unwrap();
        tx.insert_integration_key(&signxline_store::IntegrationKey {
            id,
            account_id: self.a.id,
            name: "App".into(),
            redirect_uris: vec![],
            allowed_scopes: vec!["signature".into()],
            created_at: self.clock.now(),
            disabled: false,
            members_only: false,
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    /// The same, issued to this integration key.
    pub async fn token_for(
        &self,
        user: &User,
        account: AccountId,
        scopes: &[&str],
        client_id: IntegrationKeyId,
    ) -> String {
        let claims = AccessClaims {
            iss: ISS.to_owned(),
            sub: user.id,
            scope: scopes.join(" "),
            iat: self.clock.now(),
            exp: self.clock.now() + Duration::hours(1),
            client_id,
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
        let body = body.map(|body| {
            (
                "application/json".to_owned(),
                serde_json::to_vec(body).unwrap(),
            )
        });
        self.send_bytes(host, method, path, token, body).await
    }

    /// As [`Env::send`], with `body` as `(content type, bytes)` when given.
    pub async fn send_bytes(
        &self,
        host: &str,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<(String, Vec<u8>)>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, host);
        if let Some(token) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let req = match body {
            Some((content_type, bytes)) => req
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::from(bytes)),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let body = to_bytes(res.into_body(), MAX_BODY).await.unwrap().to_vec();
        (status, headers, body)
    }

    /// The REST router of another server process on the same database: its
    /// own state, so nothing held in memory is shared with [`Env::app`].
    pub fn other_process(&self) -> Router {
        let blobs = Blobs::new(
            &BlobConfig::Disk {
                path: self.blob_dir.clone(),
            },
            self.ring.clone(),
        )
        .unwrap();
        router(Arc::new(ApiState::new(
            self.oauth.clone(),
            self.store.clone(),
            blobs,
            ApiConfig::default(),
            ConnectConfig::default(),
            renderer::LocalRenderer::new(),
            BuildId::new(TEST_BUILD),
        )))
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
        let body = body.map(|body| {
            (
                "application/json".to_owned(),
                serde_json::to_vec(body).unwrap(),
            )
        });
        self.call_bytes(op_id, method, path, token, body).await
    }

    /// As [`Env::call`], with `body` as `(content type, bytes)` when given.
    pub async fn call_bytes(
        &self,
        op_id: &str,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<(String, Vec<u8>)>,
    ) -> (StatusCode, HeaderMap, Value) {
        let (status, headers, bytes) = self.send_bytes(REST_HOST, method, path, token, body).await;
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

    /// As [`Env::send_bytes`], reading an answer of up to [`LARGE_BODY`].
    pub async fn send_bytes_large(
        &self,
        host: &str,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<(String, Vec<u8>)>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, host);
        if let Some(token) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let req = match body {
            Some((content_type, bytes)) => req
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::from(bytes)),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let body = to_bytes(res.into_body(), LARGE_BODY)
            .await
            .unwrap()
            .to_vec();
        (status, headers, body)
    }

    /// The settings of account A.
    #[allow(dead_code)]
    pub async fn settings(&self) -> Value {
        let token = self.token_a(&self.admin_a).await;
        let path = account_path(self.a.id, "/settings");
        let (status, _, answer) = self
            .call(
                "Settings_GetSettings",
                Method::GET,
                &path,
                Some(&token),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        answer
    }

    /// An admin of account A changes its settings.
    #[allow(dead_code)]
    pub async fn set_settings(&self, body: &Value) {
        let token = self.token_a(&self.admin_a).await;
        let path = account_path(self.a.id, "/settings");
        let (status, _, answer) = self
            .call(
                "Settings_PutSettings",
                Method::PUT,
                &path,
                Some(&token),
                Some(body),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }

    /// As [`Env::call`], reading an answer of up to [`LARGE_BODY`]; every
    /// JSON answer is checked against the contract as `call` checks it.
    pub async fn call_large(
        &self,
        op_id: &str,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> (StatusCode, HeaderMap, Value) {
        let body = body.map(|body| {
            (
                "application/json".to_owned(),
                serde_json::to_vec(body).unwrap(),
            )
        });
        let (status, headers, bytes) = self
            .send_bytes_large(REST_HOST, method, path, token, body)
            .await;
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

    /// An admin of account A, who sees every envelope of A.
    pub fn admin_viewer(&self) -> Viewer {
        Viewer::new(self.admin_a.id, true)
    }

    /// How many envelopes account A has, read from the real store.
    pub async fn envelope_count(&self) -> u64 {
        let mut tx = self.store.begin().await.unwrap();
        let (_, total) = tx
            .list_envelopes(
                self.a.id,
                &self.admin_viewer(),
                &EnvelopeFilter {
                    kind: EnvelopeKind::Envelope,
                    newest_first: false,
                    senders: Vec::new(),
                    order: Default::default(),
                    descending: false,
                    from: None,
                    to: None,
                    statuses: None,
                    ids: None,
                    folders: None,
                    start: 0,
                    count: 0,
                },
            )
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        total
    }

    /// How many blob objects are on disk.
    pub fn blob_count(&self) -> usize {
        count_files(&self.blob_dir)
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

/// The regular files below `dir`, at any depth; none if it does not exist.
pub fn count_files(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .map(|entry| entry.unwrap())
        .map(|entry| {
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                count_files(&entry.path())
            } else {
                usize::from(kind.is_file())
            }
        })
        .sum()
}

// ------------------------------------------- an envelope and its children

/// `len` bytes that start with the PDF header.
pub fn pdf(len: usize) -> Vec<u8> {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    bytes.resize(len, b'x');
    bytes
}

/// A document of a definition, `doc{id}.pdf`, with its content inline.
pub fn inline_doc(id: u32, bytes: &[u8]) -> Value {
    json!({
        "documentId": id.to_string(),
        "name": format!("doc{id}.pdf"),
        "documentBase64": STANDARD.encode(bytes),
    })
}

/// A recipient of a definition, in routing order `order`.
pub fn person(id: u32, order: u32) -> Value {
    json!({
        "recipientId": id.to_string(),
        "name": format!("Person {id}"),
        "email": format!("person{id}@example.test"),
        "routingOrder": order.to_string(),
    })
}

/// The details of an audit record.
pub fn details(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

/// `400` with this `errorCode`.
pub fn assert_code(got: &(StatusCode, Value), code: &str) {
    assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
    assert_eq!(error_code(&got.1), code, "{}", got.1);
}

/// The `errorCode` of an item of a multi-item answer, after checking that
/// its error has a message; empty when it has no `errorDetails`.
pub fn item_code(item: &Value) -> &str {
    let Some(details) = item.get("errorDetails") else {
        return "";
    };
    assert!(
        details["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{item}"
    );
    error_code(details)
}

/// Changes an envelope's row as another request would: its version goes up
/// by one. Owns all it needs, for [`Faults::set_after_rollback`].
pub async fn change_row<F>(
    store: Arc<dyn Store>,
    account: AccountId,
    viewer: Viewer,
    id: EnvelopeId,
    change: F,
) where
    F: FnOnce(&mut EnvelopeRow) + Send + 'static,
{
    let mut tx = store.begin().await.unwrap();
    let mut row = tx
        .get_envelope(
            account,
            id,
            &viewer,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap()
        .unwrap();
    change(&mut row);
    assert!(
        tx.update_envelope_if_version(account, &viewer, &row, row.version)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
}

impl Env {
    /// Creates the envelope `definition` describes in account A.
    pub async fn create_envelope(&self, token: &str, definition: &Value) -> EnvelopeId {
        let path = account_path(self.a.id, "/envelopes");
        let (status, _, summary) = self
            .call(
                "Envelopes_PostEnvelopes",
                Method::POST,
                &path,
                Some(token),
                Some(definition),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{summary}");
        summary["envelopeId"].as_str().unwrap().parse().unwrap()
    }

    /// [`Env::call`] on the path `rest` below the envelope `id` of account A.
    pub async fn on_envelope(
        &self,
        (op_id, method): (&str, Method),
        id: EnvelopeId,
        rest: &str,
        token: &str,
        body: Option<&Value>,
    ) -> (StatusCode, Value) {
        let path = account_path(self.a.id, &format!("/envelopes/{id}{rest}"));
        let (status, _, body) = self.call(op_id, method, &path, Some(token), body).await;
        (status, body)
    }

    /// `PUT …/documents/{document_id}` with `bytes` as the body and these
    /// headers; a JSON answer is checked against the contract.
    pub async fn put_binary(
        &self,
        token: &str,
        id: EnvelopeId,
        document_id: &str,
        headers: &[(header::HeaderName, &str)],
        bytes: Vec<u8>,
    ) -> (StatusCode, Value) {
        let path = account_path(
            self.a.id,
            &format!("/envelopes/{id}/documents/{document_id}"),
        );
        let mut req = Request::builder()
            .method(Method::PUT)
            .uri(path)
            .header(header::HOST, REST_HOST)
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        for (name, value) in headers {
            req = req.header(name, *value);
        }
        let req = req.body(Body::from(bytes)).unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = to_bytes(res.into_body(), MAX_BODY).await.unwrap();
        if bytes.is_empty() {
            return (status, Value::Null);
        }
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        let checked =
            self.contract
                .check_response("Documents_PutDocument", status.as_u16(), &value);
        if let Err(errors) = checked {
            panic!("{status}: the answer breaks the contract: {errors:?}");
        }
        (status, value)
    }

    pub async fn read_envelope(&self, id: EnvelopeId) -> EnvelopeRow {
        let mut tx = self.store.begin().await.unwrap();
        let row = tx
            .get_envelope(
                self.a.id,
                id,
                &self.admin_viewer(),
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap()
            .unwrap();
        tx.rollback().await.unwrap();
        row
    }

    pub async fn read_recipients(&self, id: EnvelopeId) -> Vec<RecipientRow> {
        let mut tx = self.store.begin().await.unwrap();
        let rows = tx
            .recipients(
                self.a.id,
                &self.admin_viewer(),
                id,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        rows
    }

    pub async fn read_documents(&self, id: EnvelopeId) -> Vec<DocumentRow> {
        let mut tx = self.store.begin().await.unwrap();
        let rows = tx
            .documents(
                self.a.id,
                &self.admin_viewer(),
                id,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        rows
    }

    pub async fn read_custom_fields(&self, id: EnvelopeId) -> Vec<CustomFieldRow> {
        let mut tx = self.store.begin().await.unwrap();
        let rows = tx
            .custom_fields(
                self.a.id,
                &self.admin_viewer(),
                id,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        rows
    }

    /// The `blob` row of account A with this ID.
    pub async fn read_blob_meta(&self, id: BlobId) -> Option<BlobMeta> {
        let mut tx = self.store.begin().await.unwrap();
        let meta = tx.get_blob_meta(self.a.id, id).await.unwrap();
        tx.rollback().await.unwrap();
        meta
    }

    /// The stored bytes of a document of account A.
    pub async fn read_content(&self, document: &DocumentRow) -> Vec<u8> {
        let meta = self.read_blob_meta(document.blob_id).await.unwrap();
        self.api.blobs.get(&self.a, &meta).await.unwrap()
    }

    /// The envelope's audit records, after checking the chain.
    pub async fn audit_records(&self, id: EnvelopeId) -> Vec<AuditRecord> {
        let mut tx = self.store.begin().await.unwrap();
        let events = tx
            .audit_events(
                self.a.id,
                &self.admin_viewer(),
                id,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        let chain: Vec<_> = events.iter().map(|r| (r.record.clone(), r.hash)).collect();
        assert_eq!(verify_chain(&chain), Ok(()));
        events.into_iter().map(|r| r.record).collect()
    }

    /// The action and details of the envelope's audit records after the
    /// first `skip`.
    pub async fn audit_after(
        &self,
        id: EnvelopeId,
        skip: usize,
    ) -> Vec<(String, BTreeMap<String, String>)> {
        let records = self.audit_records(id).await;
        records
            .into_iter()
            .skip(skip)
            .map(|r| (r.action, r.details))
            .collect()
    }

    /// [`change_row`] on an envelope of account A.
    pub async fn set_row(
        &self,
        id: EnvelopeId,
        change: impl FnOnce(&mut EnvelopeRow) + Send + 'static,
    ) {
        change_row(
            self.store.clone(),
            self.a.id,
            self.admin_viewer(),
            id,
            change,
        )
        .await;
    }

    /// Another request, for [`Faults::set_after_rollback`]: the clock moves on
    /// by `after`, then `method` with `body` on the path `rest` below the
    /// envelope `id` of account A must succeed.
    pub fn later_request(
        &self,
        (method, rest): (Method, &str),
        id: EnvelopeId,
        token: &str,
        after: Duration,
        body: &Value,
    ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let path = format!("/envelopes/{id}{rest}");
        self.later_call(method, &path, token, after, body)
    }

    /// As [`Env::later_request`]: an admin of account A changes its settings.
    #[allow(dead_code)]
    pub async fn later_settings(&self, body: &Value) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        self.later_put("/settings", body).await
    }

    /// The same with any `path` below the account.
    #[allow(dead_code)]
    pub async fn later_put(
        &self,
        path: &str,
        body: &Value,
    ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let token = self.token_a(&self.admin_a).await;
        self.later_call(Method::PUT, path, &token, Duration::ZERO, body)
    }

    fn later_call(
        &self,
        method: Method,
        path: &str,
        token: &str,
        after: Duration,
        body: &Value,
    ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let request = Request::builder()
            .method(method)
            .uri(account_path(self.a.id, path))
            .header(header::HOST, REST_HOST)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(body).unwrap()))
            .unwrap();
        let (app, clock) = (self.app.clone(), self.clock.clone());
        Box::pin(async move {
            clock.advance(after);
            let res = app.oneshot(request).await.unwrap();
            assert!(res.status().is_success(), "{}", res.status());
        })
    }

    /// The time of the envelope's audit event `raced`, after checking that
    /// events follow it and that none of them is earlier.
    pub async fn assert_recorded_after(&self, id: EnvelopeId, raced: &str) -> OffsetDateTime {
        let records = self.audit_records(id).await;
        let at = records.iter().position(|r| r.action == raced).unwrap();
        let time = records[at].at;
        let later = &records[at + 1..];
        assert!(!later.is_empty(), "nothing follows {raced}");
        for record in later {
            assert!(record.at >= time, "{} is before {raced}", record.action);
        }
        time
    }

    /// A token of a further member of account A with the role sender.
    pub async fn other_sender(&self) -> String {
        let user = self.add_user("Other", "other@example.test").await;
        self.add_member(user.id, self.a.id, Builtin::Sender).await;
        self.token_a(&user).await
    }

    /// Runs the `prepare_envelope` jobs queued now once each, in the order
    /// they were enqueued (Plan 1.4b Task 10): claims them on the real
    /// store, runs `prepare_job` on the REST state, then completes each job
    /// or fails it as the worker pool would (a retried one waits for its
    /// backoff, so a later call does not claim it again at once). Returns
    /// each job's result, in that order.
    pub async fn run_jobs(&self) -> Vec<Result<(), signxline_api::jobs::JobFailure>> {
        use signxline_api::jobs::{JobFailure, PREPARE_KIND, prepare_job};
        let lease = StdDuration::from_secs(3600);
        let mut jobs = self
            .store
            .claim_jobs("test-worker", &[PREPARE_KIND], 1000, lease)
            .await
            .unwrap();
        let order: Vec<JobId> = self
            .faults
            .enqueued(PREPARE_KIND)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        jobs.sort_by_key(|job| order.iter().position(|id| *id == job.id));
        let mut results = Vec::with_capacity(jobs.len());
        for job in jobs {
            let token = job.lease.clone().unwrap();
            let result = prepare_job(&self.api, &job.payload).await;
            match &result {
                Ok(()) => self.store.complete_job(job.id, &token).await.unwrap(),
                Err(JobFailure::Retry(error)) => self
                    .store
                    .fail_job(job.id, &token, error, false)
                    .await
                    .unwrap(),
                Err(JobFailure::Permanent(error)) => self
                    .store
                    .fail_job(job.id, &token, error, true)
                    .await
                    .unwrap(),
            }
            results.push(result);
        }
        results
    }

    /// How many `prepare_envelope` jobs are due on the real store now. It
    /// claims them to count them, so a test calls it only where it expects
    /// none, or last.
    pub async fn due_prepare_jobs(&self) -> usize {
        use signxline_api::jobs::PREPARE_KIND;
        let lease = StdDuration::from_secs(3600);
        self.store
            .claim_jobs("test-count", &[PREPARE_KIND], 1000, lease)
            .await
            .unwrap()
            .len()
    }
}

// ------------------------------------------------------------ fault store

/// What `commit` does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitMode {
    /// Commits, but the caller loses the reply.
    Unclear,
    /// Commits.
    Pass,
    /// Commits the inner transaction, signals [`Faults::committed`], then
    /// waits for [`Faults::release`]; without it the caller never sees `Ok`.
    CommitThenHold,
    /// Returns an error without committing (the inner transaction rolls
    /// back when it is dropped).
    Fail,
}

/// How many rollbacks to let pass, and what runs after the next one.
type AfterRollback = (usize, Pin<Box<dyn Future<Output = ()> + Send>>);

/// The hooks of a [`FaultStore`]. Off until a test sets them.
pub struct Faults {
    pub missing_user_reads: AtomicUsize,
    pub user_locks: Mutex<Vec<String>>,
    pub directory_reads: AtomicUsize,
    pub directory_groups: AtomicUsize,
    pub directory_profiles: AtomicUsize,
    pub directory_rows: AtomicUsize,
    pub advance_on_login: Mutex<Option<(Arc<FixedClock>, Duration)>>,
    /// Simulate commits between the first and last reads of a draft.
    pub changing_versions: AtomicUsize,
    pub changing_policy: AtomicUsize,
    /// Inject a fault on the nth write of a finish (zero disables it).
    pub fail_write: AtomicUsize,
    /// Change one event on read, leaving its stored hash alone.
    pub change_event: AtomicBool,
    pub revoke_download_on_read: AtomicUsize,
    pub forbid_account_lookup: AtomicBool,
    pub forbid_delivery_reads: AtomicBool,
    after_rollback: Mutex<Option<AfterRollback>>,
    after_account_read: Mutex<Option<Pin<Box<dyn Future<Output = ()> + Send>>>>,
    blob_dir: PathBuf,
    pub snapshots: AtomicUsize,
    pub missing_metas: AtomicUsize,
    pub used_templates: Mutex<Vec<EnvelopeId>>,
    /// `insert_envelope` fails with `Conflict`, writing nothing.
    pub fail_insert_envelope: AtomicBool,
    /// How many of the next `update_envelope_if_version` calls lose: they
    /// answer `false`, writing nothing.
    pub lose_updates: AtomicUsize,
    /// Whether the retry of a lost update waits, as at a method in `pause_at`.
    pub pause_retry: AtomicBool,
    commit: Mutex<CommitMode>,
    /// Signalled once a held commit has committed.
    pub committed: Notify,
    /// A held commit waits for this.
    pub release: Notify,
    /// How many `insert_envelope` calls there were.
    pub insert_envelope_calls: AtomicUsize,
    /// How many Connect deliveries were added, also in a transaction that
    /// did not commit.
    pub deliveries: AtomicUsize,
    /// Calls of `lock_connect_config`.
    pub config_locks: AtomicUsize,
    pub order: Mutex<Vec<&'static str>>,
    pub pause_at: Mutex<Vec<&'static str>>,
    pub reached: Notify,
    pub envelope_locks: AtomicUsize,
    /// How many blob objects were on disk at the last `insert_envelope`.
    pub blobs_at_insert: AtomicUsize,
    /// Every job enqueued through the REST state's store, in order, with the
    /// ID the store gave it: also those of a transaction that did not
    /// commit. Recording changes nothing of the call.
    enqueued: Mutex<Vec<(JobId, NewJob)>>,
    /// Every mail inserted, in order, also in a transaction that did not
    /// commit.
    mails: Mutex<Vec<MailRow>>,
    /// `finish_mail` fails for this mail.
    pub fail_finish_mail: Mutex<Option<Uuid>>,
    /// How many `set_envelope_prep` calls there were in transactions that
    /// committed (`CommitMode::Pass` only).
    pub committed_prep_writes: AtomicUsize,
}

impl Faults {
    async fn pause(&self, method: &'static str) {
        if matches!(
            method,
            "share_rights"
                | "rights_of"
                | "lock_envelope"
                | "lock_due"
                | "hold_copy"
                | "copy_account"
                | "insert_download_session"
                | "hold_console_login"
        ) {
            self.order.lock().unwrap().push(method);
        }

        let pause = {
            let mut at = self.pause_at.lock().unwrap();
            let hit = at.contains(&method);
            if hit {
                at.clear();
            }
            hit
        };
        if pause {
            self.reached.notify_one();
            self.release.notified().await;
        }
    }

    fn writing(&self) -> Result<(), StoreError> {
        if self
            .fail_write
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            == Ok(1)
        {
            return Err(StoreError::Db("injected write fault".into()));
        }
        Ok(())
    }
    fn new(blob_dir: PathBuf) -> Faults {
        Faults {
            missing_user_reads: AtomicUsize::new(0),
            user_locks: Mutex::default(),
            directory_reads: AtomicUsize::new(0),
            directory_groups: AtomicUsize::new(0),
            directory_profiles: AtomicUsize::new(0),
            directory_rows: AtomicUsize::new(0),
            advance_on_login: Mutex::new(None),
            changing_versions: AtomicUsize::new(0),
            changing_policy: AtomicUsize::new(0),
            fail_write: AtomicUsize::new(0),
            change_event: AtomicBool::new(false),
            revoke_download_on_read: AtomicUsize::new(0),
            forbid_account_lookup: AtomicBool::new(false),
            forbid_delivery_reads: AtomicBool::new(false),
            after_rollback: Mutex::new(None),
            after_account_read: Mutex::new(None),
            blob_dir,
            snapshots: AtomicUsize::new(0),
            missing_metas: AtomicUsize::new(0),
            used_templates: Mutex::new(Vec::new()),
            fail_insert_envelope: AtomicBool::new(false),
            lose_updates: AtomicUsize::new(0),
            pause_retry: AtomicBool::new(false),
            commit: Mutex::new(CommitMode::Pass),
            committed: Notify::new(),
            release: Notify::new(),
            insert_envelope_calls: AtomicUsize::new(0),
            deliveries: AtomicUsize::new(0),
            config_locks: AtomicUsize::new(0),
            order: Mutex::default(),
            pause_at: Mutex::default(),
            reached: Notify::new(),
            envelope_locks: AtomicUsize::new(0),
            blobs_at_insert: AtomicUsize::new(0),
            enqueued: Mutex::new(Vec::new()),
            mails: Mutex::new(Vec::new()),
            fail_finish_mail: Mutex::new(None),
            committed_prep_writes: AtomicUsize::new(0),
        }
    }

    /// The jobs of `kind` enqueued through the REST state's store so far, in
    /// order, each with its ID.
    pub fn enqueued(&self, kind: &str) -> Vec<(JobId, NewJob)> {
        self.enqueued
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(_, job)| job.kind == kind)
            .cloned()
            .collect()
    }

    /// The mails inserted through the REST state's store so far, in order.
    pub fn mails(&self) -> Vec<MailRow> {
        self.mails
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn set_commit(&self, mode: CommitMode) {
        *self.commit.lock().unwrap_or_else(PoisonError::into_inner) = mode;
    }

    /// Runs `run` once, right after the rollback that follows `skip` others,
    /// before its caller goes on. Reading the caller's account is the first
    /// rollback of every request.
    pub fn set_after_rollback(&self, skip: usize, run: impl Future<Output = ()> + Send + 'static) {
        *self
            .after_rollback
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((skip, Box::pin(run)));
    }

    /// Runs `run` once, after the next statement that reads the account's
    /// settings, inside its transaction. Only on PostgreSQL: the write lock of
    /// SQLite keeps every other writer out.
    pub fn set_after_account_read(&self, run: impl Future<Output = ()> + Send + 'static) {
        let mut hook = self.after_account_read.lock();
        *hook.as_deref_mut().unwrap() = Some(Box::pin(run));
    }

    async fn read_account(&self, method: &str) {
        if matches!(method, "get_account" | "account_setup") {
            let run = self.after_account_read.lock().unwrap().take();
            if let Some(run) = run {
                run.await;
            }
        }
    }

    /// What to run after this rollback.
    fn take_after_rollback(&self) -> Option<Pin<Box<dyn Future<Output = ()> + Send>>> {
        let mut hook = self
            .after_rollback
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((skip, _)) = hook.as_mut()
            && *skip > 0
        {
            *skip -= 1;
            return None;
        }
        hook.take().map(|(_, run)| run)
    }

    fn commit_mode(&self) -> CommitMode {
        *self.commit.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A store that forwards every call to `inner`, with the hooks of
/// [`Faults`].
pub struct FaultStore {
    inner: Arc<dyn Store>,
    faults: Arc<Faults>,
}

/// A transaction of a [`FaultStore`].
pub struct FaultTx<'a> {
    read_version: bool,
    inner: Box<dyn Tx + 'a>,
    faults: Arc<Faults>,
    /// The `set_envelope_prep` calls of this transaction.
    prep_writes: usize,
}

/// Writes the `Store` impl of [`FaultStore`]: the listed async methods
/// forward to the inner store; `begin` wraps its transaction.
macro_rules! fault_store {
    ($($name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => {
        #[async_trait]
        impl Store for FaultStore {
            fn driver(&self) -> Driver {
                self.inner.driver()
            }

            fn migrations(&self) -> &'static [Migration] {
                self.inner.migrations()
            }

            async fn begin(&self) -> Result<Box<dyn Tx + '_>, StoreError> {
                self.faults.pause("begin").await;
                self.faults.pause("begin").await;
                let inner = self.inner.begin().await?;
                Ok(Box::new(FaultTx {
                    read_version: false,
                    inner,
                    faults: self.faults.clone(),
                    prep_writes: 0,
                }))
            }

            /// The inner store's own, so that the tests read as the server
            /// does: on SQLite beside a writer, and refusing writes.
            async fn begin_read(&self) -> Result<Box<dyn Tx + '_>, StoreError> {
                self.faults.pause("begin").await;
                self.faults.pause("begin").await;
                let inner = self.inner.begin_read().await?;
                Ok(Box::new(FaultTx {
                    read_version: false,
                    inner,
                    faults: self.faults.clone(),
                    prep_writes: 0,
                }))
            }

            $(
                async fn $name(&self, $($arg: $ty),*) -> $ret {
                    self.inner.$name($($arg),*).await
                }
            )*
        }
    };
}

fault_store! {
    check_schema(migrations: &[Migration]) -> Result<SchemaState, StoreError>;
    migrate_with(migrations: &[Migration]) -> Result<u32, StoreError>;
    ping() -> Result<(), StoreError>;
    instance() -> Result<Option<InstanceInfo>, StoreError>;
    init_instance(master_key_id: &str) -> Result<(), StoreError>;
    claim_jobs_shared(worker: &str, kinds: &[&str], max: u32, per_lane: u32, lease: StdDuration)
        -> Result<Vec<Job>, StoreError>;
    heartbeat(id: JobId, token: &str, lease: StdDuration) -> Result<(), StoreError>;
    complete_job(id: JobId, token: &str) -> Result<(), StoreError>;
    fail_job(id: JobId, token: &str, error: &str, permanent: bool) -> Result<(), StoreError>;
    get_job(id: JobId) -> Result<Option<Job>, StoreError>;
    view_frame_ancestors(token_hash: [u8; 32]) -> Result<Vec<String>, StoreError>;
    session_frame_ancestors(session: Uuid) -> Result<Vec<String>, StoreError>;
}

/// Writes the `Tx` impl of [`FaultTx`]: the listed methods forward to the
/// inner transaction; `insert_envelope`, `update_envelope_if_version`,
/// `enqueue_job`, `set_envelope_prep`, `commit` and `rollback` are written
/// out with their hooks.
macro_rules! fault_tx {
    ($($name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => {
        #[async_trait]
        impl<'a> Tx for FaultTx<'a> {
            $(
                async fn $name(&mut self, $($arg: $ty),*) -> $ret {
                    if stringify!($name) == "consistent_list" { self.faults.snapshots.fetch_add(1, Ordering::SeqCst); }
                    if stringify!($name) == "next_people" {self.faults.pause("next_people").await;}
                    if matches!(stringify!($name),"rebind_console_pending"|"lock_seed_user"){self.faults.pause(stringify!($name)).await;}
                    if stringify!($name) == "get_account" { assert!(!self.faults.forbid_account_lookup.load(Ordering::SeqCst)); }
                    if matches!(stringify!($name),"get_connect_snapshot"|"sealed_files"|"documents"){assert!(!self.faults.forbid_delivery_reads.load(Ordering::SeqCst));}
                    if matches!(stringify!($name),"insert_blob_meta"|"update_recipient"|"append_audit_event"|"fill_tabs"|"delete_signing_values"|"insert_signing_link"){self.faults.writing()?;}
                    let read = self.inner.$name($($arg),*).await;
                    self.faults.read_account(stringify!($name)).await;
                    read
                }
            )*

            async fn find_user_by_email(&mut self, email:&str)->Result<Option<User>,StoreError>{
                if self.faults.missing_user_reads.fetch_update(Ordering::SeqCst,Ordering::SeqCst,|n|n.checked_sub(1)).is_ok(){
                    return Ok(None);
                }
                self.inner.find_user_by_email(email).await
}
            async fn get_blob_meta(&mut self, account: AccountId, id: BlobId) -> Result<Option<BlobMeta>, StoreError> {
                assert!(!self.faults.forbid_delivery_reads.load(Ordering::SeqCst));
                if self.faults.missing_metas.fetch_update(Ordering::SeqCst,Ordering::SeqCst,|n|n.checked_sub(1)).is_ok(){return Ok(None);}
                self.inner.get_blob_meta(account,id).await
            }
            async fn use_template(&mut self,account: AccountId, viewer: &Viewer, envelope: EnvelopeId, kind: EnvelopeKind, at: OffsetDateTime) -> Result<bool,StoreError>{
                self.faults.used_templates.lock().unwrap().push(envelope);
                self.inner.use_template(account,viewer,envelope,kind,at).await
            }
            async fn hold_console_login(
                &mut self,
                binding: [u8; 32],
                now: OffsetDateTime,
            ) -> Result<Option<LoginSession>, StoreError> {
                self.faults.pause("hold_console_login").await;
                let login = self.inner.hold_console_login(binding, now).await?;
                if let Some((clock, delta)) = self.faults.advance_on_login.lock().unwrap().take() {
                    clock.advance(delta);
                }
                Ok(login)
            }

            async fn versioned_envelope(
                &mut self,
                account: AccountId,
                id: EnvelopeId,
                viewer: &Viewer,
                kind: EnvelopeKind,
            ) -> Result<Option<(EnvelopeRow, u64)>, StoreError> {
                let mut row = self.inner.versioned_envelope(account, id, viewer, kind).await?;
                if self.read_version && let Some((env, generation)) = &mut row {
                    let changed = |counter: &AtomicUsize| {
                        counter.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok()
                    };
                    env.version += u64::from(changed(&self.faults.changing_versions));
                    *generation += u64::from(changed(&self.faults.changing_policy));
                }
                self.read_version = true;
                Ok(row)
            }

            async fn audit_events(
                &mut self,
                account: AccountId,
                viewer: &Viewer,
                envelope: EnvelopeId,
                kind: EnvelopeKind,
            ) -> Result<Vec<AuditEventRow>, StoreError> {
                let mut rows = self.inner.audit_events(account, viewer, envelope, kind).await?;
                if self.faults.change_event.load(Ordering::SeqCst) && !rows.is_empty() {
                    rows[0].record.action.push('x');
                }
                Ok(rows)
            }

            async fn insert_envelope(
                &mut self,
                account: AccountId,
                envelope: &EnvelopeRow,
            ) -> Result<(), StoreError> {
                self.faults.insert_envelope_calls.fetch_add(1, Ordering::SeqCst);
                self.faults
                    .blobs_at_insert
                    .store(count_files(&self.faults.blob_dir), Ordering::SeqCst);
                if self.faults.fail_insert_envelope.load(Ordering::SeqCst) {
                    return Err(StoreError::Conflict("envelope_pkey".to_owned()));
                }
                self.inner.insert_envelope(account, envelope).await
            }

            async fn update_versioned(
                &mut self,
                account: AccountId,
                viewer: &Viewer,
                envelope: &EnvelopeRow,
expected:u64,policy:Option<&signxline_store::WorkflowRow>,edited:Option<OffsetDateTime>,) -> Result<bool, StoreError> {
                self.faults.writing()?;
                let left = self.faults.lose_updates.load(Ordering::SeqCst);
                if left > 0 {
                    self.faults.lose_updates.store(left - 1, Ordering::SeqCst);
                    if self.faults.pause_retry.swap(false, Ordering::SeqCst) {
                        self.faults.pause_at.lock().unwrap().push("begin");
                    }
                    return Ok(false);
                }
                self.inner
                    .update_versioned(account,viewer,envelope,expected,policy,edited)
                    .await
            }

            async fn enqueue_job(&mut self, job: NewJob) -> Result<JobId, StoreError> {
                self.faults.writing()?;
                let id = self.inner.enqueue_job(job.clone()).await?;
                self.faults
                    .enqueued
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((id, job));
                Ok(id)
            }

            /// Counted only in a transaction that commits.
            async fn set_envelope_prep(
                &mut self,
                account: AccountId,
                viewer: &Viewer,
                envelope: EnvelopeId,
                prep: &EnvelopePrepRow,
                kind: EnvelopeKind,
            ) -> Result<bool, StoreError> {
                self.prep_writes += 1;
                self.inner
                    .set_envelope_prep(account, viewer, envelope, prep, kind)
                    .await
            }

            async fn commit(self: Box<Self>) -> Result<(), StoreError> {
                let FaultTx {
                    inner,
                    faults,
                    prep_writes,
                    ..
                } = *self;
                match faults.commit_mode() {
                    CommitMode::Unclear => {
                        inner.commit().await?;
                        Err(StoreError::Db("commit reply lost".into()))
                    }
                    CommitMode::Pass => {
                        inner.commit().await?;
                        faults
                            .committed_prep_writes
                            .fetch_add(prep_writes, Ordering::SeqCst);
                        Ok(())
                    }
                    CommitMode::Fail => {
                        drop(inner);
                        Err(StoreError::Db("commit refused by the test".to_owned()))
                    }
                    CommitMode::CommitThenHold => {
                        inner.commit().await?;
                        faults.committed.notify_one();
                        faults.release.notified().await;
                        Ok(())
                    }
                }
            }

            async fn rollback(self: Box<Self>) -> Result<(), StoreError> {
                let FaultTx { inner, faults, .. } = *self;
                inner.rollback().await?;
                if let Some(run) = faults.take_after_rollback() {
                    run.await;
                }
                Ok(())
            }
        }
    };
}

/// Writes the `ConnectTx` impl of [`FaultTx`]: it forwards, and counts the
/// deliveries added.
macro_rules! fault_connect_tx {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        #[async_trait]
        impl<'a> ConnectTx for FaultTx<'a> {
            /// Counted, committed or not.
            async fn append_delivery(
                &mut self,
                delivery: &NewDelivery,
            ) -> Result<Option<(Uuid, u64)>, StoreError> {
                self.faults.deliveries.fetch_add(1, Ordering::SeqCst);
                self.inner.append_delivery(delivery).await
            }

            async fn lock_connect_config(
                &mut self,
                account: AccountId,
                connect_id: u32,
            ) -> Result<Option<ConnectConfigRow>, StoreError> {
                self.faults.config_locks.fetch_add(1, Ordering::SeqCst);
                self.inner.lock_connect_config(account, connect_id).await
            }

            $(
                async fn $name(&mut self, $($arg: $ty),*) -> $ret {
                    self.inner.$name($($arg),*).await
                }
            )*
        }
    };
}

fault_connect_tx! {
    insert_connect_config(config: &ConnectConfigRow, max: u32) -> Result<Option<u32>, StoreError>;
    update_connect_config(config: &ConnectConfigRow) -> Result<bool, StoreError>;
    delete_connect_config(account: AccountId, connect_id: u32) -> Result<bool, StoreError>;
    get_connect_config(account: AccountId, connect_id: u32) -> Result<Option<ConnectConfigRow>, StoreError>;
    connect_configs(account: AccountId) -> Result<Vec<ConnectConfigRow>, StoreError>;
    lock_connect_configs(account: AccountId) -> Result<Vec<ConnectConfigRow>, StoreError>;
    holds_job(id: JobId, token: &str) -> Result<bool, StoreError>;
    insert_hmac_key(key: &HmacKeyRow, max: u32) -> Result<bool, StoreError>;
    hmac_keys(account: AccountId) -> Result<Vec<HmacKeyRow>, StoreError>;
    delete_hmac_key(account: AccountId, index: u32) -> Result<bool, StoreError>;
    insert_event_notification(account: AccountId, envelope: EnvelopeId, settings: &Value) -> Result<bool, StoreError>;
    get_event_notification(account: AccountId, envelope: EnvelopeId) -> Result<Option<Value>, StoreError>;
    insert_connect_snapshot(account: AccountId, envelope: EnvelopeId, summary: &Value) -> Result<Option<Uuid>, StoreError>;
    get_connect_snapshot(account: AccountId, id: Uuid) -> Result<Option<Value>, StoreError>;
    get_delivery(account: AccountId, id: Uuid) -> Result<Option<DeliveryRow>, StoreError>;
    start_attempt(account: AccountId, id: Uuid) -> Result<Option<u32>, StoreError>;
    record_failure(account: AccountId, id: Uuid, status: Option<u16>, error: &str) -> Result<bool, StoreError>;
    finish_delivery(account: AccountId, id: Uuid, outcome: DeliveryStatus, status: Option<u16>, error: Option<&str>, at: OffsetDateTime) -> Result<bool, StoreError>;
    repair_streams(max: u32) -> Result<u32, StoreError>;
    delete_finished_deliveries(before: OffsetDateTime) -> Result<u64, StoreError>;
}

/// Writes the `SigningTx` impl of [`FaultTx`]: it forwards, and records the
/// mails inserted.
macro_rules! fault_signing_tx {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        #[async_trait]
        impl<'a> SigningTx for FaultTx<'a> {
            /// Recorded, committed or not.
            async fn insert_mail(&mut self, m: &MailRow) -> Result<(), StoreError> {
                self.faults
                    .mails
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(m.clone());
                self.faults.writing()?;
                self.inner.insert_mail(m).await
            }

            async fn finish_mail(&mut self, id: Uuid, status: MailStatus) -> Result<bool, StoreError> {
                let fails = self.faults.fail_finish_mail.lock();
                let fails = *fails.unwrap_or_else(PoisonError::into_inner);
                if fails == Some(id) {
                    return Err(StoreError::Db("refused by the test".to_owned()));
                }
                self.inner.finish_mail(id, status).await
            }

            $(
                async fn $name(&mut self, $($arg: $ty),*) -> $ret {
                    self.faults.pause(stringify!($name)).await;
                    if stringify!($name)=="lock_envelope"{ self.faults.envelope_locks.fetch_add(1,Ordering::SeqCst); }
                    if matches!(stringify!($name),"update_recipient"|"append_audit_event"|"fill_tabs"|"delete_signing_values"|"insert_signing_link"){self.faults.writing()?;}
                    self.inner.$name($($arg),*).await
                }
            )*
        }
    };
}

fault_signing_tx! {
download_challenge(grant: &SessionGrant, now: OffsetDateTime) -> Result<(), StoreError>;
    lock_envelope(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, kind: EnvelopeKind) -> Result<bool, StoreError>;
    insert_signing_link(link: &SigningLinkRow) -> Result<(), StoreError>;
    insert_recipient_view(view: &RecipientViewRow) -> Result<(), StoreError>;
    recipient_view(token_hash: [u8; 32]) -> Result<Option<RecipientViewRow>, StoreError>;
    open_recipient_view(token_hash: [u8; 32], session: Uuid, secret_hash: [u8; 32], now: OffsetDateTime) -> Result<ViewUse, StoreError>;
    signing_session(id: Uuid, secret_hash: [u8; 32], idle: StdDuration, now: OffsetDateTime) -> Result<Option<(SigningSessionRow, RecipientAt)>, StoreError>;
    enter_hold(grant:&SessionGrant,idle:StdDuration,now:OffsetDateTime)->Result<signxline_store::Hold,StoreError>;
    challenge_session(grant: &SessionGrant, idle: StdDuration, now: OffsetDateTime) -> Result<Option<SigningSessionRow>, StoreError>;
    granted_session(grant: &SessionGrant, idle: StdDuration, now: OffsetDateTime) -> Result<Option<SigningSessionRow>, StoreError>;
    host_session(grant: &SessionGrant, idle: StdDuration, now: OffsetDateTime) -> Result<Option<SigningSessionRow>, StoreError>;
    hand_over(grant: &SessionGrant, session: Uuid, secret_hash: [u8; 32], idle: StdDuration, now: OffsetDateTime) -> Result<Option<(SigningSessionRow, RecipientAt)>, StoreError>;
    confirm_guest(grant: &SessionGrant, idle: StdDuration, now: OffsetDateTime) -> Result<Checked, StoreError>;
    session_for_redirect(id: Uuid, secret_hash: [u8; 32]) -> Result<Option<(SigningSessionRow, RecipientAt)>, StoreError>;
    grant_read_only(grant: &SessionGrant, idle: StdDuration, now: OffsetDateTime) -> Result<Checked, StoreError>;
    end_signing_session(grant: &SessionGrant, idle: StdDuration, now: OffsetDateTime) -> Result<Checked, StoreError>;
    begin_code_attempt(grant: &SessionGrant, idle: StdDuration, now: OffsetDateTime) -> Result<CodeAttempt, StoreError>;
    settle_code_attempt(grant: &SessionGrant, idle: StdDuration, now: OffsetDateTime, number: u64, check: &CodeCheck) -> Result<Settled, StoreError>;
    settle_lost_codes(at: &RecipientAt, now: OffsetDateTime) -> Result<LostCodes, StoreError>;
    settle_open_codes(at: &RecipientAt) -> Result<LostCodes, StoreError>;
    recipients_with_lost_codes(now: OffsetDateTime, max: u32) -> Result<Vec<RecipientAt>, StoreError>;
    begin_mail(id: Uuid) -> Result<bool, StoreError>;
    refuse_mail(id: Uuid) -> Result<bool, StoreError>;
    text_undelivered(id: Uuid) -> Result<bool, StoreError>;
    code_locked_until(at: &RecipientAt, now: OffsetDateTime) -> Result<Option<OffsetDateTime>, StoreError>;
    signing_place(token_hash: [u8; 32], view: bool) -> Result<Option<RecipientAt>, StoreError>;
    open_signing_link(token_hash: [u8; 32], session: Uuid, secret_hash: [u8; 32], now: OffsetDateTime) -> Result<LinkUse, StoreError>;
    put_signing_value(grant: &SessionGrant, idle: StdDuration, now: OffsetDateTime, field: Uuid, seq: u64, value: Option<&Value>) -> Result<Save, StoreError>;
    saved_answers(at:&RecipientAt)->Result<Vec<(Uuid,u64,Option<Value>)>,StoreError>;
    signing_values(at: &RecipientAt) -> Result<Vec<(Uuid, Value)>, StoreError>;
    delete_signing_values(grant: &SessionGrant, idle: StdDuration, now: OffsetDateTime) -> Result<Checked, StoreError>;
    fill_tabs(grant: &SessionGrant, idle: StdDuration, now: OffsetDateTime, tabs: &[TabRow]) -> Result<Checked, StoreError>;
    remove_adoption(grant: &SessionGrant, idle: StdDuration, now: OffsetDateTime, adopted: &AdoptedSignatureRow) -> Result<Checked, StoreError>;
    insert_adopted_signature(grant: &SessionGrant, idle: StdDuration, now: OffsetDateTime, adopted: &AdoptedSignatureRow) -> Result<Checked, StoreError>;
    adopted_signatures(at: &RecipientAt) -> Result<Vec<AdoptedSignatureRow>, StoreError>;
    mail(id: Uuid) -> Result<Option<MailRow>, StoreError>;
    mail_place(id: Uuid) -> Result<Option<MailPlace>, StoreError>;
    drop_doubtful_mails(guid: RecipientIdGuid) -> Result<Vec<MailRow>, StoreError>;
    invalidate_texts(guid: RecipientIdGuid) -> Result<(), StoreError>;
    text_reminded(guid: RecipientIdGuid, number: &str) -> Result<bool, StoreError>;
    reserve_text(envelope: EnvelopeId, mail: Uuid) -> Result<bool, StoreError>;
    return_text(envelope: EnvelopeId, mail: Uuid) -> Result<(), StoreError>;
    stop_texts(envelope: EnvelopeId) -> Result<bool, StoreError>;
    mark_text_link(hash: &[u8; 32], download: bool) -> Result<(), StoreError>;
    copy_download_origin(hash: &[u8; 32], link: &[u8; 32]) -> Result<(), StoreError>;
    wait_for_text(envelope: EnvelopeId, job: JobId, lease: &str) -> Result<bool, StoreError>;
    reserve_phone_send(job: Uuid, session: Uuid, way: &str, masked: &str) -> Result<(), StoreError>;
    failed_phone_sends() -> Result<Vec<(Uuid,Uuid)>,StoreError>;
    take_phone_send(job: Uuid, session: Uuid) -> Result<Option<(String,String)>, StoreError>;
    report_opt_out(envelope: EnvelopeId, number: &str, refused: bool) -> Result<(), StoreError>;
    drop_invitations(guid: RecipientIdGuid) -> Result<u64, StoreError>;
    mails_of_failed_jobs() -> Result<Vec<MailRow>, StoreError>;
    invited_recipients(account: AccountId, envelope: EnvelopeId) -> Result<HashSet<(RecipientIdGuid,Option<MemberId>)>, StoreError>;
    delete_expired_signing(now: OffsetDateTime) -> Result<u64, StoreError>;
}

use signxline_core::{SealAuthorityId, SealKeyId};
use signxline_store::{RevokedCertificate, SealAuthority, SealCrl, SealKey};

/// Forward transaction methods, counting writes of files and links.
macro_rules! forward_tx {
    ($trait:ident, $({$($extra:item)*})? $($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        #[async_trait]
        impl<'a> signxline_store::$trait for FaultTx<'a> {
            $($($extra)*)?
            $(
                async fn $name(&mut self, $($arg: $ty),*) -> $ret {
                    self.faults.pause(stringify!($name)).await;
                    if matches!(stringify!($name),"insert_sealed_files"|"insert_download_link"){self.faults.writing()?;}
                    let read = self.inner.$name($($arg),*).await;
                    self.faults.read_account(stringify!($name)).await;
                    read
                }
            )*
        }
    };
}

forward_tx! { PhoneTx,
phone_place(session:Uuid)->Result<Option<(RecipientAt,[u8;32])>,StoreError>;
phone_limits(at:&RecipientAt)->Result<signxline_store::PhoneLimits,StoreError>;
save_phone_limits(at:&RecipientAt,limits:&signxline_store::PhoneLimits)->Result<(),StoreError>;
phone_code(session:Uuid)->Result<Option<signxline_store::PhoneCode>,StoreError>;
save_phone_code(session:Uuid,code:&signxline_store::PhoneCode)->Result<(),StoreError>;
forget_phone_code(session:Uuid)->Result<(),StoreError>;
forget_phone_codes(at:&RecipientAt)->Result<(),StoreError>;
prove_phone(session:Uuid,now:OffsetDateTime,proof:&str)->Result<(),StoreError>;
keep_phone_proof(session:Uuid,at:&RecipientAt,download:Option<[u8;32]>,finish:bool)->Result<(),StoreError>;
download_proved(hash:&[u8;32])->Result<bool,StoreError>;
authentication_result(at:&RecipientAt,phone:bool,result:&str)->Result<(),StoreError>;
}
forward_tx! { BulkTx,
lock_bulk_account(account:AccountId)->Result<(),StoreError>;
insert_batch(batch:&signxline_store::BulkBatch)->Result<(),StoreError>;
insert_copy(batch:&signxline_store::BulkBatch,ordinal:i32,child:EnvelopeId,copy:&str)->Result<(),StoreError>;
copy_account(child:EnvelopeId)->Result<Option<AccountId>,StoreError>;
hold_copy(lock:&RightsLock,child:EnvelopeId)->Result<Option<(signxline_store::BulkBatch,signxline_store::BulkCopy)>,StoreError>;
settle_copy(child:EnvelopeId,error:Option<&str>,at:i64)->Result<(),StoreError>;
bulk_report(owner:signxline_store::Owner,batch:Uuid)->Result<Option<(signxline_store::BulkBatch,Vec<signxline_store::BulkCopy>)>,StoreError>;
missing_copies(limit:i64)->Result<Vec<(AccountId,EnvelopeId)>,StoreError>;

bulk_frozen(account: AccountId,source:EnvelopeId)->Result<bool,StoreError>;
bulk_origin(account: AccountId,envelope:EnvelopeId)->Result<Option<String>,StoreError>;
bulk_queued(account: AccountId)->Result<i64,StoreError>;
bulk_lists(owner: signxline_store::Owner) -> Result<Vec<signxline_store::BulkListSummary>, StoreError>;
bulk_list(owner: signxline_store::Owner, id: Uuid) -> Result<Option<signxline_store::BulkList>, StoreError>;
insert_bulk_list(owner: signxline_store::Owner, list: &signxline_store::BulkList) -> Result<(), StoreError>;
replace_bulk_list(owner: signxline_store::Owner, id: Uuid, name: &str, copies: &str) -> Result<bool, StoreError>;
delete_bulk_list(owner: signxline_store::Owner, id: Uuid) -> Result<bool, StoreError>;
audit_bulk(owner: signxline_store::Owner, object: Uuid, action: &str, at: i64) -> Result<(), StoreError>;
}
use signxline_store::{Held, RightsLock};
forward_tx! { ProfileTx,
 profiles(account:AccountId)->Result<Vec<signxline_store::PermissionProfile>,StoreError>;
 save_profile(lock:&RightsLock,id:Option<i64>,name:&str,settings:&signxline_core::rights::ProfileSettings,at:OffsetDateTime,user:UserId)->Result<i64,StoreError>;
 delete_profile(lock:&RightsLock,id:i64,target:Option<i64>)->Result<bool,StoreError>;
 everyone_group(account:AccountId)->Result<i64,StoreError>;
 set_group_profile(lock:&RightsLock,group:i64,id:Option<i64>)->Result<bool,StoreError>;
}
forward_tx! { RightsTx,
{fn check_lock(&self,lock:&RightsLock)->Result<(),StoreError>{self.inner.check_lock(lock)}}
share_rights(account: AccountId) -> Result<RightsLock, StoreError>;
change_rights(account: AccountId) -> Result<RightsLock, StoreError>;
read_rights(account: AccountId, actor: UserId) -> Result<Option<signxline_core::rights::Rights>, StoreError>;
rights_of(lock: &RightsLock, actor: UserId, owner: UserId) -> Result<Option<Held>, StoreError>;
create_account_rights(account: AccountId) -> Result<(), StoreError>;
memberships_any_status(user:UserId) -> Result<Vec<Membership>,StoreError>;
account_memberships_any_status(account:AccountId) -> Result<Vec<Membership>,StoreError>;
}
forward_tx! { HostedTx,
    account_limits(account: AccountId) -> Result<BTreeMap<String, Option<u32>>, StoreError>;
    set_quota(lock: &RightsLock, field: &str, value: Option<Option<u32>>) -> Result<(), StoreError>;
    reserve_send(account: AccountId, envelope: EnvelopeId, recipients: u32, limits: signxline_store::SendLimits, now: OffsetDateTime) -> Result<signxline_store::SendReservation, StoreError>;
    add_recipients(account: AccountId, recipients: u32, now: OffsetDateTime) -> Result<(), StoreError>;
    stored_bytes(account: AccountId) -> Result<i64, StoreError>;
    users_in_use(account: AccountId) -> Result<i64, StoreError>;
    usage(account: AccountId, day: time::Date) -> Result<signxline_store::AccountUsage, StoreError>;
    suspension(account: AccountId) -> Result<Option<signxline_store::Suspension>, StoreError>;
    search_accounts(query: &signxline_store::AccountSearch) -> Result<(Vec<signxline_store::HostedAccount>, i64), StoreError>;
    operators() -> Result<Vec<(UserId, OffsetDateTime)>, StoreError>;
    is_operator(user: UserId) -> Result<bool, StoreError>;
    set_operator(user: UserId, since: Option<OffsetDateTime>) -> Result<bool, StoreError>;
    account_metrics() -> Result<std::collections::BTreeMap<AccountId, signxline_store::AccountMetrics>, StoreError>;
    set_suspension(lock: &RightsLock, value: Option<&signxline_store::Suspension>) -> Result<(), StoreError>;
    insert_signup(row: &signxline_store::Signup) -> Result<(), StoreError>;
    signup(token_hash: [u8; 32]) -> Result<Option<signxline_store::Signup>, StoreError>;
    signup_by_id(id: Uuid) -> Result<Option<signxline_store::Signup>, StoreError>;
    set_signup_provider(id: Uuid, provider: &signxline_store::SignupProvider, now: OffsetDateTime) -> Result<bool, StoreError>;
    use_signup(id: Uuid, now: OffsetDateTime) -> Result<bool, StoreError>;
    raise_day(day: time::Date, kind: &str, key: &[u8], limit: u32) -> Result<bool, StoreError>;
    cleanup_signups(now: OffsetDateTime) -> Result<(), StoreError>;
    take_calls(account: AccountId, windows: &[signxline_store::CallWindow], want: u32) -> Result<(u32, Vec<signxline_store::CallCount>), StoreError>;
}
forward_tx! { AccountSettingsTx,
    lock_account_settings(account: AccountId) -> Result<Value, StoreError>;
    set_account_settings(account: AccountId, settings: &Value) -> Result<(), StoreError>;
    append_account_change(change: &AccountChange) -> Result<u64, StoreError>;
    account_changes(account: AccountId) -> Result<Vec<(u64, AccountChange)>, StoreError>;
    account_setup(account: AccountId) -> Result<signxline_store::AccountSetup, StoreError>;
    insert_account_field(field: &AccountFieldRow) -> Result<u32, StoreError>;
    update_account_field(field: &AccountFieldRow) -> Result<bool, StoreError>;
    delete_account_field(account: AccountId, field_id: u32) -> Result<bool, StoreError>;
}
forward_tx! { WorkflowTx,
notice_cursor(account: AccountId,id:EnvelopeId,guid:signxline_core::RecipientIdGuid)->Result<Option<signxline_store::NoticeCursor>,StoreError>;
save_notice(account: AccountId,id:EnvelopeId,guid:signxline_core::RecipientIdGuid,cursor:Option<&signxline_store::NoticeCursor>)->Result<(),StoreError>;
lock_due(lock:&RightsLock,key:&signxline_store::DueKey)->Result<Option<signxline_store::DueRow>,StoreError>;
due_under_envelope_lock(key:&signxline_store::DueKey)->Result<Option<signxline_store::DueRow>,StoreError>;
allocate_due(key:&signxline_store::DueKey)->Result<i64,StoreError>;
save_due(row:&signxline_store::DueRow)->Result<(),StoreError>;
take_due(row:&signxline_store::DueRow)->Result<bool,StoreError>;
scan_due(now:i64,cursor:Option<&signxline_store::DueRow>,limit:u32)->Result<Vec<signxline_store::DueRow>,StoreError>;

load_steps(account:AccountId,id:EnvelopeId)->Result<Vec<signxline_store::StepRow>,StoreError>;
save_steps(account:AccountId,id:EnvelopeId,generation:u64,steps:&[signxline_store::StepRow])->Result<(),StoreError>;
read_access(account: AccountId,id: EnvelopeId)->Result<Vec<signxline_core::visibility::AccessPair>,StoreError>;
start_visibility(row:&signxline_store::WorkflowRow,pairs:&[signxline_core::visibility::AccessPair])->Result<(),StoreError>;
replace_access(account: AccountId,id: EnvelopeId,generation:u64,pairs:&[signxline_core::visibility::AccessPair])->Result<(),StoreError>;
 workflow_at(account: AccountId, id: EnvelopeId,expected: Option<u64>) -> Result<Option<signxline_store::WorkflowRow>, StoreError>;
 put_workflow(row: &signxline_store::WorkflowRow) -> Result<(), StoreError>;
}

forward_tx! { CompletionTx,
    {
        async fn download_session(&mut self, hash: &[u8; 32]) -> Result<Option<DownloadSession>, StoreError> {
            let left = self.faults.revoke_download_on_read.fetch_update(
                Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1),
            );
            if left == Ok(1) {
                return Ok(None);
            }
            self.inner.download_session(hash).await
        }
    }
    envelope_account(envelope: EnvelopeId) -> Result<Option<AccountId>, StoreError>;
    keyed_job(key:&str)->Result<Option<(String,i64)>,StoreError>;
    completion_candidates(limit: u32) -> Result<Vec<(EnvelopeId, u64)>, StoreError>;
    insert_sealed_files(files: &[SealedFile]) -> Result<(), StoreError>;
    sealed_files(envelope: EnvelopeId) -> Result<Vec<SealedFile>, StoreError>;
    insert_download_link(link: &DownloadLink) -> Result<(), StoreError>;
    download_link(hash: &[u8; 32]) -> Result<Option<DownloadLink>, StoreError>;
    insert_download_session(session: &DownloadSession) -> Result<(), StoreError>;
    insert_laid_values(values: &[LaidValue]) -> Result<(), StoreError>;
    laid_values(envelope: EnvelopeId) -> Result<Vec<LaidValue>, StoreError>;
    keep_font(hash: &[u8; 32], bytes: &[u8]) -> Result<(), StoreError>;
    font(hash: &[u8; 32]) -> Result<Option<Vec<u8>>, StoreError>;
    account_dates(account: AccountId) -> Result<DateSettings, StoreError>;
    set_account_dates(account: AccountId, dates: &DateSettings) -> Result<(), StoreError>;
}

forward_tx! { SealTx,
    seal_authority_current() -> Result<Option<SealAuthority>, StoreError>;
    seal_authorities() -> Result<Vec<SealAuthority>, StoreError>;
    insert_seal_authority(authority: &SealAuthority) -> Result<bool, StoreError>;
    lock_seal_authority(id: SealAuthorityId) -> Result<Option<SealAuthority>, StoreError>;
    replace_seal_authority(id: SealAuthorityId, at: OffsetDateTime) -> Result<bool, StoreError>;
    put_seal_crl(id: SealAuthorityId, number: u64, crl: &SealCrl) -> Result<(), StoreError>;
    remove_seal_crl(id: SealAuthorityId) -> Result<(), StoreError>;
    seal_key_current(account: AccountId) -> Result<Option<SealKey>, StoreError>;
    seal_key(id: SealKeyId) -> Result<Option<SealKey>, StoreError>;
    seal_keys(account: AccountId) -> Result<Vec<SealKey>, StoreError>;
    lock_seal_key(id: SealKeyId) -> Result<Option<SealKey>, StoreError>;
    seal_keys_in_use(id: SealAuthorityId) -> Result<Vec<SealKey>, StoreError>;
    insert_seal_key(key: &SealKey) -> Result<bool, StoreError>;
    replace_seal_key(id: SealKeyId, at: OffsetDateTime) -> Result<bool, StoreError>;
    revoke_seal_key(id: SealKeyId, at: OffsetDateTime) -> Result<bool, StoreError>;
    revoked_seal_certificates(id: SealAuthorityId) -> Result<Vec<RevokedCertificate>, StoreError>;
}

fault_tx! {
    move_tab(account:AccountId,viewer:&Viewer,envelope:EnvelopeId,tab_id:TabId,recipient_id:u32,kind:EnvelopeKind)->Result<bool,StoreError>;
    order_document(account:AccountId,viewer:&Viewer,envelope:EnvelopeId,document_id:u32,order:u32,kind:EnvelopeKind)->Result<bool,StoreError>;
    lock_seed() -> Result<(), StoreError>;
    lock_seed_user(id: UserId) -> Result<(), StoreError>;

    insert_account(account: &Account) -> Result<bool, StoreError>;
    upsert_account(account: &Account) -> Result<(), StoreError>;
    get_account(id: AccountId) -> Result<Option<Account>, StoreError>;
    upsert_user(user: &User) -> Result<(), StoreError>;
    get_user(id: UserId) -> Result<Option<User>, StoreError>;

    upsert_membership(membership: &Membership) -> Result<(), StoreError>;
    named_memberships(user: UserId) -> Result<Vec<(Membership,String)>, StoreError>;
    memberships_for_user(user: UserId) -> Result<Vec<Membership>, StoreError>;
    membership_accounts_any_status(user:UserId)->Result<Vec<AccountId>,StoreError>;
    set_membership_default(user:UserId, account:AccountId, value:bool)->Result<(),StoreError>;
    insert_blob_meta(meta: &BlobMeta) -> Result<(), StoreError>;

    delete_membership(user: UserId, account: AccountId) -> Result<bool, StoreError>;
    set_totp_secret(user: UserId, secret: Option<&SealedSecret>) -> Result<bool, StoreError>;
    get_totp(user: UserId) -> Result<Option<(SealedSecret, Option<u64>)>, StoreError>;
    accept_totp_step(user: UserId, step: u64) -> Result<bool, StoreError>;
    insert_integration_key(key: &IntegrationKey) -> Result<(), StoreError>;
    get_integration_key(id: IntegrationKeyId) -> Result<Option<IntegrationKey>, StoreError>;
    public_integration_keys(account: AccountId) -> Result<Vec<IntegrationKey>, StoreError>;
    account_integration_keys(account: AccountId) -> Result<Vec<IntegrationKey>, StoreError>;
    client_secrets(key: IntegrationKeyId) -> Result<Vec<(uuid::Uuid, OffsetDateTime)>, StoreError>;
    hold_integration_key(id: IntegrationKeyId) -> Result<Option<IntegrationKey>, StoreError>;
    delete_integration_key(id: IntegrationKeyId) -> Result<bool, StoreError>;
    set_integration_key_disabled(id: IntegrationKeyId, disabled: bool) -> Result<bool, StoreError>;
    insert_console_ticket(hash:[u8;32],ticket:&signxline_store::ConsoleTicket)->Result<(),StoreError>;
    take_console_ticket(hash:[u8;32])->Result<Option<signxline_store::ConsoleTicket>,StoreError>;
    set_visit_step(id:uuid::Uuid,step:&str)->Result<(),StoreError>;
    insert_console_exit(id:uuid::Uuid,secret:[u8;32],deadline:OffsetDateTime,redirect:&str)->Result<(),StoreError>;
    console_exit(id:uuid::Uuid,secret:[u8;32],now:OffsetDateTime)->Result<Option<String>,StoreError>;
    insert_console_visit(visit:&signxline_store::ConsoleVisit)->Result<(),StoreError>;
    hold_console_visit(id:uuid::Uuid)->Result<Option<signxline_store::ConsoleVisit>,StoreError>;
    touch_console_visit(id:uuid::Uuid,now:OffsetDateTime)->Result<(),StoreError>;
    end_console_visit(id:uuid::Uuid,secret:[u8;32])->Result<Option<signxline_store::ConsoleVisit>,StoreError>;
    add_client_secret(key: IntegrationKeyId, id: Uuid, hash: [u8; 32], now: OffsetDateTime)
        -> Result<(), StoreError>;
    remove_client_secret(key: IntegrationKeyId, id: Uuid) -> Result<bool, StoreError>;
    client_secret_hashes(key: IntegrationKeyId) -> Result<Vec<(Uuid, [u8; 32])>, StoreError>;
    add_rsa_key(key: &RsaPublicKey) -> Result<(), StoreError>;
    remove_rsa_key(key: IntegrationKeyId, kid: Uuid) -> Result<bool, StoreError>;
    rsa_keys(key: IntegrationKeyId) -> Result<Vec<RsaPublicKey>, StoreError>;
    get_consent(user: UserId, key: IntegrationKeyId) -> Result<Option<Consent>, StoreError>;
    widen_consent(
        user: UserId,
        key: IntegrationKeyId,
        scopes: &BTreeSet<String>,
        now: OffsetDateTime,
    ) -> Result<(), StoreError>;
    live_signing_key(purpose: KeyPurpose) -> Result<Option<SigningKey>, StoreError>;
    signing_keys(purpose: KeyPurpose) -> Result<Vec<SigningKey>, StoreError>;
    insert_first_signing_key(key: &SigningKey) -> Result<bool, StoreError>;
    rotate_signing_key(key: &SigningKey, now: OffsetDateTime) -> Result<(), StoreError>;
    insert_console_pending(request:[u8;32], binding:[u8;32], expiry:OffsetDateTime)->Result<(),StoreError>;
    console_pending(request:[u8;32], binding:[u8;32], now:OffsetDateTime)->Result<bool,StoreError>;
    rebind_console_pending(request:[u8;32], old:[u8;32], new:[u8;32], now:OffsetDateTime)->Result<bool,StoreError>;
    take_console_pending(request:[u8;32], binding:[u8;32], now:OffsetDateTime)->Result<Option<OffsetDateTime>,StoreError>;
    console_binding(secret:[u8;32])->Result<Option<[u8;32]>,StoreError>;
    insert_upload(key:&signxline_store::ReceiptKey,hash:[u8;32],file:&signxline_store::ConsoleUpload)->Result<(),StoreError>;
    console_upload(key:&signxline_store::ReceiptKey,hash:[u8;32],now:OffsetDateTime,consume:bool)->Result<Option<signxline_store::ConsoleUpload>,StoreError>;
    staged_uploads(key:&signxline_store::ReceiptKey,now:OffsetDateTime)->Result<(u64,u64),StoreError>;
    expire_upload(account:AccountId,blob:BlobId,now:OffsetDateTime)->Result<Option<BlobMeta>,StoreError>;
    console_receipt(key:&signxline_store::ReceiptKey,now:OffsetDateTime)->Result<Option<signxline_store::ConsoleReceipt>,StoreError>;
    save_receipt(key:&signxline_store::ReceiptKey,row:&signxline_store::ConsoleReceipt,expires:OffsetDateTime)->Result<(),StoreError>;
    append_console_access(event:&signxline_store::ConsoleAccess)->Result<(),StoreError>;
    delete_console_access(before:OffsetDateTime)->Result<u64,StoreError>;
    delete_console_grant(secret:[u8;32])->Result<bool,StoreError>;
    insert_console_grant(secret:[u8;32], grant:&signxline_store::ConsoleGrant)->Result<(),StoreError>;
    console_grant(secret:[u8;32], now:OffsetDateTime,lock:bool)->Result<Option<signxline_store::ConsoleGrant>,StoreError>;

    insert_auth_request(request: &AuthRequest) -> Result<(), StoreError>;
    get_auth_request(id_hash: [u8; 32], session: [u8; 32], now: OffsetDateTime)
        -> Result<Option<AuthRequest>, StoreError>;
    rebind_auth_request(id_hash: [u8; 32], old: [u8; 32], new: [u8; 32], now:OffsetDateTime)
        -> Result<bool, StoreError>;
    take_auth_request(id_hash: [u8; 32], session: [u8; 32], now: OffsetDateTime)
        -> Result<Option<AuthRequest>, StoreError>;
    insert_auth_code(code: &AuthCode) -> Result<(), StoreError>;
    use_auth_code(code_hash: [u8; 32], now: OffsetDateTime) -> Result<CodeUse, StoreError>;
    insert_refresh_token(token: &RefreshToken) -> Result<(), StoreError>;
    use_refresh_token(token_hash: [u8; 32], now: OffsetDateTime)
        -> Result<RefreshUse, StoreError>;
    revoke_refresh_family(family: Uuid, now: OffsetDateTime) -> Result<u64, StoreError>;
    refresh_token_family(token_hash: [u8; 32])
        -> Result<Option<signxline_store::RefreshFamily>, StoreError>;
    insert_login_session(session: &LoginSession) -> Result<(), StoreError>;
    get_login_session(session: [u8; 32], now: OffsetDateTime)
        -> Result<Option<LoginSession>, StoreError>;
    delete_login_session(session: [u8; 32]) -> Result<bool, StoreError>;
    delete_user_sessions(user: UserId) -> Result<u64, StoreError>;
    mark_totp_passed(session: [u8; 32]) -> Result<Option<bool>, StoreError>;
    count_totp_failure(session: [u8; 32]) -> Result<Option<u32>, StoreError>;
    delete_expired_oauth(now: OffsetDateTime) -> Result<u64, StoreError>;

    recipients(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, kind: EnvelopeKind)
        -> Result<Vec<RecipientRow>, StoreError>;
    insert_recipient(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        recipient: &RecipientRow, kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    update_recipient(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        recipient: &RecipientRow, kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    delete_recipient(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, recipient_id: u32, kind: EnvelopeKind)
        -> Result<bool, StoreError>;
    documents(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, kind: EnvelopeKind)
        -> Result<Vec<DocumentRow>, StoreError>;
    insert_document(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document: &DocumentRow, kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    replace_document(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document: &DocumentRow, kind: EnvelopeKind,
    ) -> Result<Option<Vec<BlobMeta>>, StoreError>;
    store_converted_document(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document: &DocumentRow, kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    delete_document(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, document_id: u32, kind: EnvelopeKind)
        -> Result<Option<Vec<BlobMeta>>, StoreError>;
    document_reflow(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, document_id: u32, kind: EnvelopeKind)
        -> Result<Option<signxline_store::StoredReflow>, StoreError>;
    custom_fields(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, kind: EnvelopeKind)
        -> Result<Vec<CustomFieldRow>, StoreError>;
    insert_custom_field(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        field: &CustomFieldRow, kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    update_custom_field(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        field: &CustomFieldRow, kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    delete_custom_field(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, field_id: u32, kind: EnvelopeKind)
        -> Result<bool, StoreError>;
    template_row(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, kind: EnvelopeKind)
        -> Result<Option<TemplateRow>, StoreError>;
    insert_template_row(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
        row: &TemplateRow,
    ) -> Result<bool, StoreError>;
    update_template_row(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
        row: &TemplateRow,
    ) -> Result<bool, StoreError>;

    append_audit_event(account: AccountId, viewer: &Viewer, event: &AuditEventRow, kind: EnvelopeKind)
        -> Result<bool, StoreError>;
    last_audit_event(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, kind: EnvelopeKind)
        -> Result<Option<AuditEventRow>, StoreError>;

    edit_revision(account:AccountId,id:EnvelopeId,viewer:&Viewer,kind:EnvelopeKind)->Result<Option<u64>,StoreError>;
    consistent_list()->Result<(),StoreError>;
    next_people(account:AccountId,viewer:&Viewer,ids:&[EnvelopeId])->Result<Vec<(EnvelopeId,String)>,StoreError>;
    list_envelopes(account: AccountId, viewer: &Viewer, filter: &EnvelopeFilter)
        -> Result<(Vec<EnvelopeRow>, u64), StoreError>;
    list_templates(account: AccountId, viewer: &Viewer, filter: &signxline_store::TemplateFilter)
        -> Result<(Vec<(EnvelopeRow, TemplateRow)>, u64), StoreError>;
    get_disclosure(account: AccountId, lang: &str) -> Result<Option<DisclosureRow>, StoreError>;
    put_disclosure(account: AccountId, disclosure: &DisclosureRow) -> Result<(), StoreError>;
    envelope_prep(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, kind: EnvelopeKind)
        -> Result<Option<EnvelopePrepRow>, StoreError>;
    document_preps(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, kind: EnvelopeKind)
        -> Result<Vec<DocumentPrepRow>, StoreError>;
    set_document_prep(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        prep: &DocumentPrepRow, kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    pages(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, document_id: u32, kind: EnvelopeKind)
        -> Result<Vec<PageRow>, StoreError>;
    keep_or_replace_pages(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        pages: &[PageRow], kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    insert_pages_if_none(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        opened_blob: BlobId,
        pages: &[PageRow], kind: EnvelopeKind,
    ) -> Result<InsertPages, StoreError>;
    delete_pages(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, document_id: u32, kind: EnvelopeKind)
        -> Result<u64, StoreError>;
    tabs(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, kind: EnvelopeKind, filter: &TabFilter)
        -> Result<Vec<TabRow>, StoreError>;
    find_radio_group(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        recipient_id: u32,
        group_name: &str,
        document_id: u32, kind: EnvelopeKind,
    ) -> Result<Option<TabRow>, StoreError>;
    insert_tab(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, tab: &TabRow, kind: EnvelopeKind)
        -> Result<bool, StoreError>;
    update_tab(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        tab: &TabRow,
        detach: Detach, kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    delete_tab(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, tab_id: TabId, kind: EnvelopeKind)
        -> Result<bool, StoreError>;
    delete_placed_tabs(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, placed: Placed, kind: EnvelopeKind)
        -> Result<u64, StoreError>;
    anchor_sources(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, kind: EnvelopeKind)
        -> Result<Vec<AnchorSourceRow>, StoreError>;
    insert_anchor_source(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        source: &AnchorSourceRow, kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    update_anchor_source(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        source_id: TabId,
        source: &AnchorSourceRow, kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    delete_anchor_source(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, source_id: TabId, kind: EnvelopeKind)
        -> Result<bool, StoreError>;
    set_anchor_source_state(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        source_id: TabId,
        state: SourceState, kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    take_derived_blobs(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        derived: Derived, kind: EnvelopeKind,
    ) -> Result<Vec<BlobMeta>, StoreError>;
    page_image(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        rendered_blob: BlobId,
        page: u32,
        width: u32, kind: EnvelopeKind,
    ) -> Result<Option<PageImageRow>, StoreError>;
    insert_page_image_if_current(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        image: &PageImageRow, kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    purge_draft(
        account: AccountId,
        envelope: EnvelopeId,
        deleted_at: OffsetDateTime,
        retention: StdDuration,
        now: OffsetDateTime,
    ) -> Result<Purge, StoreError>;
    blob_ids_present(blobs: &[(AccountId, BlobId)]) -> Result<HashSet<BlobId>, StoreError>;
}

/// The writer that recipient `recipient_id` is in a new session.
pub async fn signer_writer(
    e: &Env,
    id: EnvelopeId,
    recipient_id: u32,
) -> signxline_api::write::Writer {
    let rows = e.read_recipients(id).await;
    let row = rows
        .iter()
        .find(|r| r.recipient_id == recipient_id)
        .unwrap();
    let (token, secret_hash) = (link(e, row).await, [7; 32]);
    let mut tx = e.store.begin().await.unwrap();
    let hash = random::hash(&token);
    let opened = tx.open_signing_link(hash, uuid::Uuid::new_v4(), secret_hash, t0());
    let LinkUse::Opened(session, at) = opened.await.unwrap() else {
        panic!("the link opens");
    };
    tx.commit().await.unwrap();
    let grant = SessionGrant {
        member: None,
        hold: None,
        session: session.id,
        secret_hash,
        at,
    };
    signxline_api::write::Writer::recipient(e.a.clone(), e.sender_a.id, grant, row.person())
}

/// The token of a new link of the recipient.
pub async fn link(e: &Env, row: &RecipientRow) -> String {
    let token = random::token().expose().to_owned();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_signing_link(&SigningLinkRow {
        member: None,
        token_hash: random::hash(&token),
        guid: row.recipient_id_guid,
        link_version: row.link_version,
        created_at: t0(),
        expires_at: t0() + Duration::days(1),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    token
}
forward_tx! {DirectoryTx,
{
    async fn lock_members(&mut self,lock:&RightsLock,ids:&[String])->Result<Vec<String>,StoreError>{
        let locked=self.inner.lock_members(lock,ids).await?;
        self.faults.user_locks.lock().unwrap().clone_from(&locked);
        Ok(locked)
    }
    async fn directory_any_status(&mut self, account:AccountId, query:&signxline_store::DirectoryQuery)
        -> Result<signxline_store::DirectoryPage<signxline_store::DirectoryUser>,StoreError> {
        let page=self.inner.directory_any_status(account,query).await?;
        self.faults.directory_reads.fetch_add(1,Ordering::SeqCst);
        self.faults.directory_rows.fetch_add(page.rows.len(),Ordering::SeqCst);
        Ok(page)
    }
    async fn directory_groups(&mut self, account:AccountId, query:&signxline_store::DirectoryQuery)
        -> Result<signxline_store::DirectoryPage<(signxline_store::DirectoryGroup,Option<i64>)>,StoreError> {
        let page=self.inner.directory_groups(account,query).await?;
        self.faults.directory_reads.fetch_add(1,Ordering::SeqCst);
        self.faults.directory_groups.fetch_add(page.rows.len(),Ordering::SeqCst);
        Ok(page)
    }
    async fn directory_profiles(&mut self, account:AccountId, query:&signxline_store::DirectoryQuery)
        -> Result<Vec<signxline_store::DirectoryProfile>,StoreError> {
        let rows=self.inner.directory_profiles(account,query).await?;
        self.faults.directory_reads.fetch_add(1,Ordering::SeqCst);
        self.faults.directory_profiles.fetch_add(rows.len(),Ordering::SeqCst);
        Ok(rows)
    }
}
invited_emails_any_status(account:AccountId,emails:&[String])->Result<Vec<(String,String,bool)>,StoreError>;
invitation_budget(lock:&RightsLock,at:OffsetDateTime)->Result<i64,StoreError>;
insert_invitation(lock:&RightsLock,rows:&[signxline_store::InvitationMail],at:OffsetDateTime,create:bool)->Result<(),StoreError>;
invitation(hash:[u8;32])->Result<Option<signxline_store::Invitation>,StoreError>;
use_invitation(lock:&RightsLock,hash:[u8;32],now:OffsetDateTime)->Result<Option<signxline_store::Invitation>,StoreError>;
insert_invited_user(lock:&RightsLock,user:&User)->Result<bool,StoreError>;
wrong_code(lock:&RightsLock,id:&str)->Result<(),StoreError>;
activate_member(lock:&RightsLock,id:&str,user:UserId,at:OffsetDateTime)->Result<(),StoreError>;
settle_invitation(lock:&RightsLock,user:UserId)->Result<Option<(String,bool)>,StoreError>;
replace_link(lock:&RightsLock,id:UserId,hash:[u8;32],at:OffsetDateTime)->Result<bool,StoreError>;
invitation_aliases(account:AccountId,ids:&[String])->Result<Vec<(String,String)>,StoreError>;
save_authorization(lock:&RightsLock,row:&signxline_store::Authorization,delete:bool)->Result<(),StoreError>;
authorizations(account:AccountId,filter:&signxline_store::AuthorizationQuery)->Result<(i64,Vec<signxline_store::Authorization>),StoreError>;
resolve_user(account:AccountId,given:signxline_core::UserId)->Result<Option<signxline_core::UserId>,StoreError>;
active_admins(lock:&signxline_store::RightsLock)->Result<i64,StoreError>;
custom_groups(lock:&signxline_store::RightsLock)->Result<i64,StoreError>;
remove_authorizations(lock:&signxline_store::RightsLock,ids:&[String],change:&signxline_store::AccountChange)->Result<(),StoreError>;
save_users(lock:&RightsLock,rows:&[signxline_store::DirectoryUser],renamed:&[String],at:OffsetDateTime)->Result<(),StoreError>;
save_groups(lock:&RightsLock,rows:&[signxline_store::DirectoryGroup],deleted:&[i64])->Result<Vec<(String,i64)>,StoreError>;
audit_directory(lock:&RightsLock,changes:&[signxline_store::AccountChange])->Result<(),StoreError>;
}
forward_tx! {IdentityTx,
identity(issuer:&str,subject:&str) -> Result<Option<signxline_store::Identity>, StoreError>;
identities_of(user:UserId) -> Result<Vec<signxline_store::Identity>, StoreError>;
insert_identity(link:&signxline_store::Identity) -> Result<bool, StoreError>;
delete_identity(issuer:&str,user:UserId) -> Result<bool, StoreError>;
invitation_for(email:&str,now:OffsetDateTime) -> Result<Option<(AccountId,[u8;32])>, StoreError>;
active_identity_users() -> Result<Vec<UserId>, StoreError>;
permit_identity(user:UserId,until:OffsetDateTime) -> Result<(), StoreError>;
take_identity_permit(user:UserId,now:OffsetDateTime) -> Result<bool, StoreError>;
revoke_identity_permit(user:UserId) -> Result<(), StoreError>;
oidc_attempt_matches(state:[u8;32], request:[u8;32], pre:[u8;32], provider:Option<uuid::Uuid>) -> Result<bool, StoreError>;
console_expiry(request:[u8;32], pre:[u8;32]) -> Result<Option<OffsetDateTime>, StoreError>;
put_oidc_attempt(state:[u8;32], request:[u8;32], pre:[u8;32], provider:Option<uuid::Uuid>, until:OffsetDateTime) -> Result<(), StoreError>;
take_oidc_attempt(state:[u8;32], pre:[u8;32], now:OffsetDateTime) -> Result<Option<[u8;32]>, StoreError>;
}
forward_tx! {ProviderTx,
account_provider(account:AccountId)->Result<Option<signxline_store::AccountProvider>,StoreError>;
provider_of(email:&str)->Result<Option<signxline_store::AccountProvider>,StoreError>;
has_providers()->Result<bool,StoreError>;
set_account_provider(lock:&RightsLock,provider:&signxline_store::AccountProvider)->Result<bool,StoreError>;
delete_account_provider(lock:&RightsLock)->Result<bool,StoreError>;
provider_users(account:AccountId)->Result<Vec<UserId>,StoreError>;
}
use signxline_store::{Brand, BrandDefaults, BrandId, BrandKind};
forward_tx! {BrandTx,
brands(account:AccountId)->Result<Vec<Brand>,StoreError>;
brand(account:AccountId,id:BrandId)->Result<Option<Brand>,StoreError>;
save_brand(lock:&RightsLock,b:&Brand)->Result<(),StoreError>;
delete_brand(lock:&RightsLock,id:BrandId)->Result<(),StoreError>;
brand_defaults(account:AccountId)->Result<BrandDefaults,StoreError>;
group_brands(account:AccountId)->Result<Vec<(i64,BrandId)>,StoreError>;
change_group_brands(lock:&RightsLock,group:i64,add:&[BrandId],remove:&[BrandId])->Result<(),StoreError>;
closed_brands(account:AccountId,user:UserId,admin:bool)->Result<Vec<BrandId>,StoreError>;
set_brand_default(lock:&RightsLock,kind:BrandKind,id:Option<BrandId>)->Result<(),StoreError>;
}
use signxline_store::{Member, MemberId, SigningGroup, SigningGroupId};
forward_tx! {SigningGroupTx,
sync_holds(envelope:EnvelopeId,idle:StdDuration,now:OffsetDateTime)->Result<Vec<(u32,bool)>,StoreError>;
freeze_members(guid:RecipientIdGuid,members:&[Member])->Result<(),StoreError>;
signing_groups(account:AccountId,with_members:bool)->Result<Vec<SigningGroup>,StoreError>;
signing_group(account:AccountId,id:SigningGroupId)->Result<Option<SigningGroup>,StoreError>;
save_signing_group(lock:&RightsLock,g:&SigningGroup)->Result<Option<SigningGroupId>,StoreError>;
delete_signing_group(lock:&RightsLock,id:SigningGroupId)->Result<bool,StoreError>;
waiting_for(account:AccountId,id:SigningGroupId)->Result<bool,StoreError>;
mail_members(group:SigningGroupId,member:Option<MemberId>)->Result<Vec<Member>,StoreError>;
member(id:MemberId)->Result<Option<Member>,StoreError>;
}
