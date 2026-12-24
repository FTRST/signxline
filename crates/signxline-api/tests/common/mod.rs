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

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use signxline_api::{ApiConfig, ApiState, Preparer, router};
use signxline_apitool::Contract;
use signxline_connect::ConnectConfig;
use signxline_core::audit::{AuditRecord, verify_chain};
use signxline_core::{
    AccountId, BlobId, EnvelopeId, IntegrationKeyId, JobId, KeyRing, MasterKey, SealedSecret,
    UserId,
};
use signxline_oauth::token;
use signxline_oauth::{
    AccessClaims, Clock, FixedClock, HostsConfig, Limiter, LimitsConfig, OAuthState, ScopeLog,
    TokenKeys,
};
use signxline_store::sqlite::SqliteStore;
use signxline_store::{
    Account, AuditEventRow, AuthCode, AuthRequest, BlobConfig, BlobMeta, Blobs, CodeUse,
    ConnectConfigRow, ConnectTx, Consent, CustomFieldRow, DeliveryRow, DeliveryStatus,
    DisclosureRow, DocumentRow, Driver, EnvelopeFilter, EnvelopeRow, HmacKeyRow, InstanceInfo,
    IntegrationKey, Job, KeyPurpose, LoginSession, Membership, Migration, NewDelivery, NewJob,
    Purge, RecipientRow, RefreshToken, RefreshUse, Role, RsaPublicKey, SchemaState, SigningKey,
    Store, StoreError, Tx, User, UserStatus, Viewer,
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
}

/// The environment with the default `api` configuration.
pub async fn env() -> Env {
    env_with(ApiConfig::default()).await
}

pub async fn env_with(config: ApiConfig) -> Env {
    env_full(config, None).await
}

/// The environment with `config`, and `preparer` in place of the default
/// [`signxline_api::HeaderCheck`] when given.
pub async fn env_full(config: ApiConfig, preparer: Option<Arc<dyn Preparer>>) -> Env {
    env_built(config, |state| {
        if let Some(preparer) = preparer {
            state.preparer = preparer;
        }
    })
    .await
}

/// The environment with `config`, and `change` made to the REST state.
pub async fn env_built(config: ApiConfig, change: impl FnOnce(&mut ApiState)) -> Env {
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
    let mut state = ApiState::new(
        oauth.clone(),
        api_store,
        blobs,
        config,
        ConnectConfig::default(),
    );
    change(&mut state);
    let api = Arc::new(state);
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

    /// An admin of account A, who sees every envelope of A.
    pub fn admin_viewer(&self) -> Viewer {
        Viewer {
            user: self.admin_a.id,
            admin: true,
        }
    }

    /// How many envelopes account A has, read from the real store.
    pub async fn envelope_count(&self) -> u64 {
        let mut tx = self.store.begin().await.unwrap();
        let (_, total) = tx
            .list_envelopes(self.a.id, &self.admin_viewer(), &EnvelopeFilter::default())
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
        .get_envelope(account, id, &viewer)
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
            .get_envelope(self.a.id, id, &self.admin_viewer())
            .await
            .unwrap()
            .unwrap();
        tx.rollback().await.unwrap();
        row
    }

    pub async fn read_recipients(&self, id: EnvelopeId) -> Vec<RecipientRow> {
        let mut tx = self.store.begin().await.unwrap();
        let rows = tx
            .recipients(self.a.id, &self.admin_viewer(), id)
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        rows
    }

    pub async fn read_documents(&self, id: EnvelopeId) -> Vec<DocumentRow> {
        let mut tx = self.store.begin().await.unwrap();
        let rows = tx
            .documents(self.a.id, &self.admin_viewer(), id)
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        rows
    }

    pub async fn read_custom_fields(&self, id: EnvelopeId) -> Vec<CustomFieldRow> {
        let mut tx = self.store.begin().await.unwrap();
        let rows = tx
            .custom_fields(self.a.id, &self.admin_viewer(), id)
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
            .audit_events(self.a.id, &self.admin_viewer(), id)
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
        let request = Request::builder()
            .method(method)
            .uri(account_path(self.a.id, &format!("/envelopes/{id}{rest}")))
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
        self.add_member(user.id, self.a.id, Role::Sender).await;
        self.token_a(&user).await
    }
}

// ------------------------------------------------------------ fault store

/// What `commit` does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitMode {
    /// Commits.
    Pass,
    /// Commits the inner transaction, signals [`Faults::committed`], then
    /// waits for a signal that never comes, so the caller never sees `Ok`.
    CommitThenHold,
    /// Returns an error without committing (the inner transaction rolls
    /// back when it is dropped).
    Fail,
}

/// How many rollbacks to let pass, and what runs after the next one.
type AfterRollback = (usize, Pin<Box<dyn Future<Output = ()> + Send>>);

/// The hooks of a [`FaultStore`]. Off until a test sets them.
pub struct Faults {
    after_rollback: Mutex<Option<AfterRollback>>,
    blob_dir: PathBuf,
    /// `insert_envelope` fails with `Conflict`, writing nothing.
    pub fail_insert_envelope: AtomicBool,
    /// How many of the next `update_envelope_if_version` calls lose: they
    /// answer `false`, writing nothing.
    pub lose_updates: AtomicUsize,
    commit: Mutex<CommitMode>,
    /// Signalled once a held commit has committed.
    pub committed: Notify,
    /// Never signalled: a held commit waits on it.
    release: Notify,
    /// How many `insert_envelope` calls there were.
    pub insert_envelope_calls: AtomicUsize,
    /// How many Connect deliveries were added, also in a transaction that
    /// did not commit.
    pub deliveries: AtomicUsize,
    /// Calls of `lock_connect_config`.
    pub config_locks: AtomicUsize,
    /// How many blob objects were on disk at the last `insert_envelope`.
    pub blobs_at_insert: AtomicUsize,
    /// Every job enqueued through the REST state's store, in order, with the
    /// ID the store gave it: also those of a transaction that did not
    /// commit. Recording changes nothing of the call.
    enqueued: Mutex<Vec<(JobId, NewJob)>>,
}

impl Faults {
    fn new(blob_dir: PathBuf) -> Faults {
        Faults {
            after_rollback: Mutex::new(None),
            blob_dir,
            fail_insert_envelope: AtomicBool::new(false),
            lose_updates: AtomicUsize::new(0),
            commit: Mutex::new(CommitMode::Pass),
            committed: Notify::new(),
            release: Notify::new(),
            insert_envelope_calls: AtomicUsize::new(0),
            deliveries: AtomicUsize::new(0),
            config_locks: AtomicUsize::new(0),
            blobs_at_insert: AtomicUsize::new(0),
            enqueued: Mutex::new(Vec::new()),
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
    inner: Box<dyn Tx + 'a>,
    faults: Arc<Faults>,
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
                let inner = self.inner.begin().await?;
                Ok(Box::new(FaultTx {
                    inner,
                    faults: self.faults.clone(),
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
}

/// Writes the `Tx` impl of [`FaultTx`]: the listed methods forward to the
/// inner transaction; `insert_envelope`, `update_envelope_if_version`,
/// `enqueue_job`, `commit` and `rollback` are written out with their hooks.
macro_rules! fault_tx {
    ($($name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => {
        #[async_trait]
        impl<'a> Tx for FaultTx<'a> {
            $(
                async fn $name(&mut self, $($arg: $ty),*) -> $ret {
                    self.inner.$name($($arg),*).await
                }
            )*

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

            async fn update_envelope_if_version(
                &mut self,
                account: AccountId,
                viewer: &Viewer,
                envelope: &EnvelopeRow,
                expected: u64,
            ) -> Result<bool, StoreError> {
                let left = self.faults.lose_updates.load(Ordering::SeqCst);
                if left > 0 {
                    self.faults.lose_updates.store(left - 1, Ordering::SeqCst);
                    return Ok(false);
                }
                self.inner
                    .update_envelope_if_version(account, viewer, envelope, expected)
                    .await
            }

            async fn enqueue_job(&mut self, job: NewJob) -> Result<JobId, StoreError> {
                let id = self.inner.enqueue_job(job.clone()).await?;
                self.faults
                    .enqueued
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((id, job));
                Ok(id)
            }

            async fn commit(self: Box<Self>) -> Result<(), StoreError> {
                let FaultTx { inner, faults } = *self;
                match faults.commit_mode() {
                    CommitMode::Pass => inner.commit().await,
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
                let FaultTx { inner, faults } = *self;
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

fault_tx! {
    upsert_account(account: &Account) -> Result<(), StoreError>;
    get_account(id: AccountId) -> Result<Option<Account>, StoreError>;
    upsert_user(user: &User) -> Result<(), StoreError>;
    get_user(id: UserId) -> Result<Option<User>, StoreError>;
    find_user_by_email(email: &str) -> Result<Option<User>, StoreError>;
    upsert_membership(membership: &Membership) -> Result<(), StoreError>;
    memberships_for_user(user: UserId) -> Result<Vec<Membership>, StoreError>;
    insert_blob_meta(meta: &BlobMeta) -> Result<(), StoreError>;
    get_blob_meta(account: AccountId, id: BlobId) -> Result<Option<BlobMeta>, StoreError>;
    delete_membership(user: UserId, account: AccountId) -> Result<bool, StoreError>;
    set_totp_secret(user: UserId, secret: Option<&SealedSecret>) -> Result<bool, StoreError>;
    get_totp(user: UserId) -> Result<Option<(SealedSecret, Option<u64>)>, StoreError>;
    accept_totp_step(user: UserId, step: u64) -> Result<bool, StoreError>;
    insert_integration_key(key: &IntegrationKey) -> Result<(), StoreError>;
    get_integration_key(id: IntegrationKeyId) -> Result<Option<IntegrationKey>, StoreError>;
    delete_integration_key(id: IntegrationKeyId) -> Result<bool, StoreError>;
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
    insert_auth_request(request: &AuthRequest) -> Result<(), StoreError>;
    get_auth_request(id_hash: [u8; 32], session: [u8; 32], now: OffsetDateTime)
        -> Result<Option<AuthRequest>, StoreError>;
    rebind_auth_request(id_hash: [u8; 32], old: [u8; 32], new: [u8; 32])
        -> Result<bool, StoreError>;
    take_auth_request(id_hash: [u8; 32], session: [u8; 32], now: OffsetDateTime)
        -> Result<Option<AuthRequest>, StoreError>;
    insert_auth_code(code: &AuthCode) -> Result<(), StoreError>;
    use_auth_code(code_hash: [u8; 32], now: OffsetDateTime) -> Result<CodeUse, StoreError>;
    insert_refresh_token(token: &RefreshToken) -> Result<(), StoreError>;
    use_refresh_token(token_hash: [u8; 32], now: OffsetDateTime)
        -> Result<RefreshUse, StoreError>;
    revoke_refresh_family(family: Uuid, now: OffsetDateTime) -> Result<u64, StoreError>;
    insert_login_session(session: &LoginSession) -> Result<(), StoreError>;
    get_login_session(session: [u8; 32], now: OffsetDateTime)
        -> Result<Option<LoginSession>, StoreError>;
    delete_login_session(session: [u8; 32]) -> Result<bool, StoreError>;
    delete_user_sessions(user: UserId) -> Result<u64, StoreError>;
    mark_totp_passed(session: [u8; 32]) -> Result<Option<bool>, StoreError>;
    count_totp_failure(session: [u8; 32]) -> Result<Option<u32>, StoreError>;
    delete_expired_oauth(now: OffsetDateTime) -> Result<u64, StoreError>;
    get_envelope(account: AccountId, id: EnvelopeId, viewer: &Viewer)
        -> Result<Option<EnvelopeRow>, StoreError>;
    recipients(account: AccountId, viewer: &Viewer, envelope: EnvelopeId)
        -> Result<Vec<RecipientRow>, StoreError>;
    insert_recipient(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        recipient: &RecipientRow,
    ) -> Result<bool, StoreError>;
    update_recipient(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        recipient: &RecipientRow,
    ) -> Result<bool, StoreError>;
    delete_recipient(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, recipient_id: u32)
        -> Result<bool, StoreError>;
    documents(account: AccountId, viewer: &Viewer, envelope: EnvelopeId)
        -> Result<Vec<DocumentRow>, StoreError>;
    insert_document(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document: &DocumentRow,
    ) -> Result<bool, StoreError>;
    replace_document(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document: &DocumentRow,
    ) -> Result<Option<BlobMeta>, StoreError>;
    store_converted_document(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document: &DocumentRow,
    ) -> Result<bool, StoreError>;
    delete_document(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, document_id: u32)
        -> Result<Option<BlobMeta>, StoreError>;
    custom_fields(account: AccountId, viewer: &Viewer, envelope: EnvelopeId)
        -> Result<Vec<CustomFieldRow>, StoreError>;
    insert_custom_field(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        field: &CustomFieldRow,
    ) -> Result<bool, StoreError>;
    update_custom_field(
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        field: &CustomFieldRow,
    ) -> Result<bool, StoreError>;
    delete_custom_field(account: AccountId, viewer: &Viewer, envelope: EnvelopeId, field_id: u32)
        -> Result<bool, StoreError>;
    append_audit_event(account: AccountId, viewer: &Viewer, event: &AuditEventRow)
        -> Result<bool, StoreError>;
    last_audit_event(account: AccountId, viewer: &Viewer, envelope: EnvelopeId)
        -> Result<Option<AuditEventRow>, StoreError>;
    audit_events(account: AccountId, viewer: &Viewer, envelope: EnvelopeId)
        -> Result<Vec<AuditEventRow>, StoreError>;
    list_envelopes(account: AccountId, viewer: &Viewer, filter: &EnvelopeFilter)
        -> Result<(Vec<EnvelopeRow>, u64), StoreError>;
    get_disclosure(account: AccountId, lang: &str) -> Result<Option<DisclosureRow>, StoreError>;
    put_disclosure(account: AccountId, disclosure: &DisclosureRow) -> Result<(), StoreError>;
    purge_draft(
        account: AccountId,
        envelope: EnvelopeId,
        deleted_at: OffsetDateTime,
        retention: StdDuration,
        now: OffsetDateTime,
    ) -> Result<Purge, StoreError>;
    blob_ids_present(blobs: &[(AccountId, BlobId)]) -> Result<HashSet<BlobId>, StoreError>;
}
