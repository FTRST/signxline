//! The shared test suite. Every driver runs it with a factory that returns a
//! fresh, empty store for each case:
//!
//! ```ignore
//! storetest::run_all(|| async { Arc::new(make_store().await) as Arc<dyn Store> }).await;
//! ```

use std::collections::{BTreeSet, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use signxline_core::{
    AccountId, BlobId, IntegrationKeyId, JobId, KeyRing, MasterKey, SealedSecret, Secret, UserId,
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    Account, BlobMeta, Consent, IntegrationKey, Job, JobStatus, KeyPurpose, Membership, Migration,
    MismatchReason, NewJob, Role, RsaPublicKey, SchemaState, SigningKey, Store, StoreError, User,
    UserStatus, migration_checksum,
};

type Case = fn(Arc<dyn Store>) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;

macro_rules! cases {
    ($($name:ident),* $(,)?) => {
        &[$((stringify!($name), |s| Box::pin($name(s)))),*]
    };
}

const CASES: &[(&str, Case)] = cases![
    account_roundtrip,
    user_email_lookup_case_insensitive,
    duplicate_email_conflicts,
    one_default_membership_per_user,
    memberships_ordered_default_first,
    blob_meta_scoped_to_account,
    rollback_discards,
    migrate_is_idempotent,
    refuses_newer_schema,
    edited_migration_refused,
    missing_migration_refused,
    skipped_migration_refused,
    checksum_ignores_crlf,
    concurrent_migrate_is_safe,
    init_instance_once,
    enqueue_in_tx_visible_after_commit,
    rolled_back_job_never_runs,
    claim_respects_run_at_and_kind,
    expired_lease_reclaimed,
    heartbeat_after_reclaim_is_lease_lost,
    stale_claim_by_the_same_worker_is_lease_lost,
    fail_backoff_schedule,
    permanent_failure_stops,
    max_attempts_marks_failed,
    expired_last_attempt_fails,
    dedupe_key_collapses,
    concurrent_claims_are_disjoint,
    integration_key_roundtrip,
    integration_key_delete_cascades,
    client_secret_hash_unique,
    rsa_keys_scoped_to_integration_key,
    consent_widens_never_narrows,
    totp_secret_set_and_cleared,
    totp_step_only_moves_forward,
    totp_step_once_concurrently,
    first_signing_key_once_concurrently,
    rotate_retires_the_live_key,
    upsert_user_keeps_totp,
    client_secret_add_list_remove,
    rsa_key_remove,
    delete_membership_removes_one,
    times_compare_across_fractions,
];

/// Runs every case, each on a store from `make`. Panics on the first failure,
/// naming the case.
pub async fn run_all<F, Fut>(make: F)
where
    F: Fn() -> Fut,
    Fut: Future<Output = Arc<dyn Store>>,
{
    for (name, case) in CASES {
        let store = make().await;
        eprintln!("storetest: {name}");
        case(store).await;
    }
}

// ---------------------------------------------------------------- helpers

async fn migrated(store: &Arc<dyn Store>) {
    store.migrate().await.expect("migrate");
}

fn now() -> OffsetDateTime {
    // Whole seconds, so values survive every driver's timestamp type.
    OffsetDateTime::from_unix_timestamp(OffsetDateTime::now_utc().unix_timestamp()).unwrap()
}

fn account(name: &str) -> Account {
    let keys = KeyRing::new(MasterKey::generate());
    Account {
        id: AccountId::new(),
        name: name.to_owned(),
        wrapped_key: keys.new_account_key().1,
        settings: json!({ "k": name }),
        created_at: now(),
    }
}

fn user(email: &str) -> User {
    User {
        id: UserId::new(),
        email: email.to_owned(),
        name: "A User".to_owned(),
        password_hash: Some(Secret("$argon2id$test".to_owned())),
        status: UserStatus::Active,
        created_at: now(),
    }
}

async fn put_account(store: &Arc<dyn Store>, a: &Account) {
    let mut tx = store.begin().await.unwrap();
    tx.upsert_account(a).await.unwrap();
    tx.commit().await.unwrap();
}

async fn put_user(store: &Arc<dyn Store>, u: &User) {
    let mut tx = store.begin().await.unwrap();
    tx.upsert_user(u).await.unwrap();
    tx.commit().await.unwrap();
}

/// A migration list made of the driver's first migration and extra
/// `CREATE TABLE` steps with the given versions.
fn list(store: &Arc<dyn Store>, extra: &[i64]) -> Vec<Migration> {
    let mut out = vec![store.migrations()[0].clone()];
    for &v in extra {
        let sql: &'static str =
            Box::leak(format!("CREATE TABLE t_{v} (x INTEGER);").into_boxed_str());
        let name: &'static str = Box::leak(format!("t_{v}").into_boxed_str());
        out.push(Migration {
            version: v,
            name,
            sql,
        });
    }
    out
}

fn mismatch(result: Result<impl std::fmt::Debug, StoreError>) -> (i64, MismatchReason) {
    match result {
        Err(StoreError::MigrationMismatch { version, reason }) => (version, reason),
        other => panic!("expected MigrationMismatch, got {other:?}"),
    }
}

// ------------------------------------------------------------------ cases

async fn account_roundtrip(store: Arc<dyn Store>) {
    migrated(&store).await;
    let a = account("Example Co");
    put_account(&store, &a).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_account(a.id).await.unwrap(), Some(a.clone()));
    assert_eq!(tx.get_account(AccountId::new()).await.unwrap(), None);
    tx.rollback().await.unwrap();
}

async fn user_email_lookup_case_insensitive(store: Arc<dyn Store>) {
    migrated(&store).await;
    let u = user("Ann@Example.test");
    put_user(&store, &u).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.find_user_by_email("ann@example.TEST").await.unwrap(),
        Some(u.clone())
    );
    assert_eq!(tx.get_user(u.id).await.unwrap(), Some(u));
    assert_eq!(
        tx.find_user_by_email("bob@example.test").await.unwrap(),
        None
    );
}

async fn duplicate_email_conflicts(store: Arc<dyn Store>) {
    migrated(&store).await;
    put_user(&store, &user("ann@example.test")).await;
    let mut tx = store.begin().await.unwrap();
    let result = tx.upsert_user(&user("ANN@example.test")).await;
    assert!(matches!(result, Err(StoreError::Conflict(_))), "{result:?}");
}

async fn one_default_membership_per_user(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (a, b, u) = (account("A"), account("B"), user("ann@example.test"));
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    put_user(&store, &u).await;
    let mut tx = store.begin().await.unwrap();
    for account_id in [a.id, b.id] {
        tx.upsert_membership(&Membership {
            user_id: u.id,
            account_id,
            is_default: true,
            role: Role::Sender,
        })
        .await
        .unwrap();
    }
    let ms = tx.memberships_for_user(u.id).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(ms.len(), 2);
    assert_eq!(ms.iter().filter(|m| m.is_default).count(), 1);
    assert!(ms[0].is_default && ms[0].account_id == b.id);
}

async fn memberships_ordered_default_first(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (z, m, a) = (account("Zed"), account("Mid"), account("Alpha"));
    let u = user("ann@example.test");
    for x in [&z, &m, &a] {
        put_account(&store, x).await;
    }
    put_user(&store, &u).await;
    let mut tx = store.begin().await.unwrap();
    for (x, is_default, role) in [
        (&a, false, Role::Sender),
        (&z, true, Role::Admin),
        (&m, false, Role::Sender),
    ] {
        tx.upsert_membership(&Membership {
            user_id: u.id,
            account_id: x.id,
            is_default,
            role,
        })
        .await
        .unwrap();
    }
    let ids: Vec<_> = tx
        .memberships_for_user(u.id)
        .await
        .unwrap()
        .iter()
        .map(|m| m.account_id)
        .collect();
    assert_eq!(ids, [z.id, a.id, m.id]);
    let roles: Vec<_> = tx
        .memberships_for_user(u.id)
        .await
        .unwrap()
        .iter()
        .map(|m| m.role)
        .collect();
    assert_eq!(roles, [Role::Admin, Role::Sender, Role::Sender]);
}

async fn blob_meta_scoped_to_account(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (a, b) = (account("A"), account("B"));
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    let id = BlobId::new();
    let meta = BlobMeta {
        id,
        account_id: a.id,
        sha256: [9u8; 32],
        size: 1234,
        content_type: "application/pdf".to_owned(),
        wrapped_dek: a.wrapped_key.clone(),
        storage_key: format!("{}/{}", a.id, id),
        created_at: now(),
    };
    let mut tx = store.begin().await.unwrap();
    tx.insert_blob_meta(&meta).await.unwrap();
    assert_eq!(tx.get_blob_meta(a.id, id).await.unwrap(), Some(meta));
    assert_eq!(tx.get_blob_meta(b.id, id).await.unwrap(), None);
}

async fn rollback_discards(store: Arc<dyn Store>) {
    migrated(&store).await;
    let a = account("A");
    let mut tx = store.begin().await.unwrap();
    tx.upsert_account(&a).await.unwrap();
    tx.rollback().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_account(a.id).await.unwrap(), None);
}

async fn migrate_is_idempotent(store: Arc<dyn Store>) {
    let n = store.migrations().len() as u32;
    let binary = store.migrations().last().unwrap().version;
    assert_eq!(
        store.check_schema(store.migrations()).await.unwrap(),
        SchemaState::Empty { binary }
    );
    assert_eq!(store.migrate().await.unwrap(), n);
    assert_eq!(store.migrate().await.unwrap(), 0);
    assert_eq!(
        store.check_schema(store.migrations()).await.unwrap(),
        SchemaState::Current { version: binary }
    );
    store.instance().await.unwrap();
}

async fn refuses_newer_schema(store: Arc<dyn Store>) {
    store.migrate_with(&list(&store, &[2])).await.unwrap();
    let older = list(&store, &[]);
    for result in [
        store.check_schema(&older).await.map(|_| ()),
        store.migrate_with(&older).await.map(|_| ()),
    ] {
        assert!(
            matches!(result, Err(StoreError::SchemaTooNew { db: 2, binary: 1 })),
            "{result:?}"
        );
    }
}

async fn edited_migration_refused(store: Arc<dyn Store>) {
    store.migrate_with(&list(&store, &[2])).await.unwrap();
    let mut edited = list(&store, &[2, 3]);
    edited[1].sql = "CREATE TABLE t_2 (x INTEGER, y INTEGER);";
    assert_eq!(
        mismatch(store.migrate_with(&edited).await),
        (2, MismatchReason::Changed)
    );
    // Nothing was applied: version 3 is still missing.
    assert_eq!(
        store.check_schema(&list(&store, &[2, 3])).await.unwrap(),
        SchemaState::Pending { db: 2, binary: 3 }
    );
}

async fn missing_migration_refused(store: Arc<dyn Store>) {
    store.migrate_with(&list(&store, &[2, 3])).await.unwrap();
    let mut without_2 = list(&store, &[3]);
    assert_eq!(
        mismatch(store.check_schema(&without_2).await),
        (2, MismatchReason::Missing)
    );
    without_2 = list(&store, &[2, 3]);
    without_2[1].name = "renamed";
    assert_eq!(
        mismatch(store.migrate_with(&without_2).await),
        (2, MismatchReason::Renamed)
    );
}

async fn skipped_migration_refused(store: Arc<dyn Store>) {
    store.migrate_with(&list(&store, &[3])).await.unwrap();
    let with_2 = list(&store, &[2, 3]);
    assert_eq!(
        mismatch(store.migrate_with(&with_2).await),
        (2, MismatchReason::Skipped)
    );
    assert_eq!(
        mismatch(store.check_schema(&with_2).await),
        (2, MismatchReason::Skipped)
    );
}

async fn checksum_ignores_crlf(_store: Arc<dyn Store>) {
    assert_eq!(migration_checksum("a\r\nb"), migration_checksum("a\nb"));
    assert_ne!(migration_checksum("a\nb"), migration_checksum("a\nc"));
    assert_eq!(migration_checksum("").len(), 64);
}

async fn concurrent_migrate_is_safe(store: Arc<dyn Store>) {
    let n = store.migrations().len() as u32;
    let (a, b) = tokio::join!(store.migrate(), store.migrate());
    assert_eq!(a.unwrap() + b.unwrap(), n);
    assert_eq!(store.migrate().await.unwrap(), 0);
    let binary = store.migrations().last().unwrap().version;
    assert_eq!(
        store.check_schema(store.migrations()).await.unwrap(),
        SchemaState::Current { version: binary }
    );
}

async fn init_instance_once(store: Arc<dyn Store>) {
    migrated(&store).await;
    assert_eq!(store.instance().await.unwrap(), None);
    store.init_instance("abc123").await.unwrap();
    assert_eq!(
        store.instance().await.unwrap().unwrap().master_key_id,
        "abc123"
    );
    let again = store.init_instance("def456").await;
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
    assert_eq!(
        store.instance().await.unwrap().unwrap().master_key_id,
        "abc123"
    );
}

// ------------------------------------------------------------------- jobs

const LEASE: Duration = Duration::from_secs(60);
const SHORT: Duration = Duration::from_millis(100);

fn job(kind: &str) -> NewJob {
    NewJob {
        kind: kind.to_owned(),
        payload: json!({ "kind": kind }),
        ..NewJob::default()
    }
}

async fn enqueue(store: &Arc<dyn Store>, new: NewJob) -> JobId {
    let mut tx = store.begin().await.unwrap();
    let id = tx.enqueue_job(new).await.unwrap();
    tx.commit().await.unwrap();
    id
}

async fn claim_one(store: &Arc<dyn Store>, worker: &str, lease: Duration) -> Option<Job> {
    let mut jobs = store.claim_jobs(worker, &["k"], 1, lease).await.unwrap();
    assert!(jobs.len() <= 1);
    jobs.pop()
}

fn lease(job: Job) -> String {
    job.lease.expect("a claimed job has a lease")
}

/// Every lease call with `lease` fails with LeaseLost.
async fn assert_lost(store: &Arc<dyn Store>, id: JobId, lease: &str) {
    assert!(matches!(
        store.heartbeat(id, lease, LEASE).await,
        Err(StoreError::LeaseLost)
    ));
    assert!(matches!(
        store.complete_job(id, lease).await,
        Err(StoreError::LeaseLost)
    ));
    assert!(matches!(
        store.fail_job(id, lease, "late", false).await,
        Err(StoreError::LeaseLost)
    ));
}

async fn get(store: &Arc<dyn Store>, id: JobId) -> Job {
    store.get_job(id).await.unwrap().expect("job exists")
}

/// `t` is `secs` seconds from now, give or take two seconds.
fn about(t: OffsetDateTime, secs: i64) {
    let off = (t - OffsetDateTime::now_utc()).whole_milliseconds() as i64;
    assert!(
        (secs * 1000 - 2000..=secs * 1000 + 2000).contains(&off),
        "expected about {secs}s ahead, got {off}ms"
    );
}

async fn enqueue_in_tx_visible_after_commit(store: Arc<dyn Store>) {
    migrated(&store).await;
    let mut tx = store.begin().await.unwrap();
    let id = tx.enqueue_job(job("k")).await.unwrap();
    assert!(
        store.get_job(id).await.unwrap().is_none(),
        "seen before commit"
    );
    tx.commit().await.unwrap();
    let j = get(&store, id).await;
    assert_eq!(
        (j.status, j.attempts, j.max_attempts),
        (JobStatus::Queued, 0, 10)
    );
    assert_eq!(j.payload, json!({ "kind": "k" }));
    let claimed = claim_one(&store, "w1", LEASE).await.expect("claimable");
    assert_eq!(
        (claimed.id, claimed.status, claimed.attempts),
        (id, JobStatus::Running, 1)
    );
}

async fn rolled_back_job_never_runs(store: Arc<dyn Store>) {
    migrated(&store).await;
    let mut tx = store.begin().await.unwrap();
    let id = tx.enqueue_job(job("k")).await.unwrap();
    tx.rollback().await.unwrap();
    assert!(store.get_job(id).await.unwrap().is_none());
    assert!(claim_one(&store, "w1", LEASE).await.is_none());
}

async fn claim_respects_run_at_and_kind(store: Arc<dyn Store>) {
    migrated(&store).await;
    let later = enqueue(
        &store,
        NewJob {
            run_at: Some(OffsetDateTime::now_utc() + time::Duration::hours(1)),
            ..job("k")
        },
    )
    .await;
    let other = enqueue(&store, job("other")).await;
    assert!(claim_one(&store, "w1", LEASE).await.is_none());
    let both = store
        .claim_jobs("w1", &["k", "other"], 5, LEASE)
        .await
        .unwrap();
    assert_eq!(both.iter().map(|j| j.id).collect::<Vec<_>>(), vec![other]);
    assert_eq!(get(&store, later).await.status, JobStatus::Queued);
    assert!(
        store
            .claim_jobs("w1", &[], 5, LEASE)
            .await
            .unwrap()
            .is_empty()
    );
}

async fn expired_lease_reclaimed(store: Arc<dyn Store>) {
    migrated(&store).await;
    let id = enqueue(&store, job("k")).await;
    claim_one(&store, "w1", SHORT).await.unwrap();
    assert!(
        claim_one(&store, "w2", LEASE).await.is_none(),
        "lease still held"
    );
    tokio::time::sleep(SHORT * 3).await;
    let j = claim_one(&store, "w2", LEASE).await.expect("reclaimed");
    assert_eq!((j.id, j.attempts), (id, 2));
}

async fn heartbeat_after_reclaim_is_lease_lost(store: Arc<dyn Store>) {
    migrated(&store).await;
    let id = enqueue(&store, job("k")).await;
    let old = lease(claim_one(&store, "w1", SHORT).await.unwrap());
    store.heartbeat(id, &old, SHORT).await.unwrap();
    tokio::time::sleep(SHORT * 3).await;
    let new = lease(claim_one(&store, "w2", LEASE).await.expect("reclaimed"));
    assert_lost(&store, id, &old).await;
    store.heartbeat(id, &new, LEASE).await.unwrap();
    store.complete_job(id, &new).await.unwrap();
    assert_eq!(get(&store, id).await.status, JobStatus::Done);
}

async fn fail_backoff_schedule(store: Arc<dyn Store>) {
    migrated(&store).await;
    let id = enqueue(&store, job("k")).await;
    let l = lease(claim_one(&store, "w", LEASE).await.unwrap());
    store.fail_job(id, &l, "first", false).await.unwrap();
    let j = get(&store, id).await;
    assert_eq!((j.status, j.attempts), (JobStatus::Queued, 1));
    assert_eq!(j.last_error.as_deref(), Some("first"));
    about(j.run_at, 5);
    assert!(claim_one(&store, "w", LEASE).await.is_none(), "backing off");

    // Attempts 2 and 3 come from leases that ran out.
    let id = enqueue(&store, job("k")).await;
    let mut l = String::new();
    for _ in 0..3 {
        l = lease(claim_one(&store, "w", SHORT).await.unwrap());
        tokio::time::sleep(SHORT * 3).await;
    }
    assert_eq!(get(&store, id).await.attempts, 3);
    store.fail_job(id, &l, "third", false).await.unwrap();
    about(get(&store, id).await.run_at, 20);
}

async fn permanent_failure_stops(store: Arc<dyn Store>) {
    migrated(&store).await;
    let id = enqueue(&store, job("k")).await;
    let l = lease(claim_one(&store, "w", LEASE).await.unwrap());
    store.fail_job(id, &l, "bad input", true).await.unwrap();
    let j = get(&store, id).await;
    assert_eq!((j.status, j.attempts), (JobStatus::Failed, 1));
    assert_eq!(j.last_error.as_deref(), Some("bad input"));
    tokio::time::sleep(SHORT).await;
    assert!(claim_one(&store, "w", LEASE).await.is_none());
}

async fn max_attempts_marks_failed(store: Arc<dyn Store>) {
    migrated(&store).await;
    let id = enqueue(
        &store,
        NewJob {
            max_attempts: 2,
            ..job("k")
        },
    )
    .await;
    claim_one(&store, "w", SHORT).await.unwrap();
    tokio::time::sleep(SHORT * 3).await;
    let l = lease(claim_one(&store, "w", LEASE).await.expect("second attempt"));
    store.fail_job(id, &l, "again", false).await.unwrap();
    let j = get(&store, id).await;
    assert_eq!((j.status, j.attempts), (JobStatus::Failed, 2));
}

/// A worker that dies on the last attempt leaves a lease that runs out. The
/// job is then failed, not run once more than `max_attempts` allows.
async fn expired_last_attempt_fails(store: Arc<dyn Store>) {
    migrated(&store).await;
    let id = enqueue(
        &store,
        NewJob {
            max_attempts: 1,
            ..job("k")
        },
    )
    .await;
    claim_one(&store, "w1", SHORT).await.unwrap();
    tokio::time::sleep(SHORT * 3).await;
    assert!(claim_one(&store, "w2", LEASE).await.is_none());
    let j = get(&store, id).await;
    assert_eq!((j.status, j.attempts), (JobStatus::Failed, 1));
    assert!(j.last_error.is_some());
}

async fn dedupe_key_collapses(store: Arc<dyn Store>) {
    migrated(&store).await;
    let keyed = || NewJob {
        dedupe_key: Some("env-1".to_owned()),
        ..job("k")
    };
    let a = enqueue(&store, keyed()).await;
    let b = enqueue(&store, keyed()).await;
    assert_eq!(a, b, "queued: same job");
    let l = lease(claim_one(&store, "w", LEASE).await.unwrap());
    assert_eq!(enqueue(&store, keyed()).await, a, "running: same job");
    store.complete_job(a, &l).await.unwrap();
    let c = enqueue(&store, keyed()).await;
    assert_ne!(c, a, "done: a new job");
    let d = enqueue(
        &store,
        NewJob {
            dedupe_key: Some("env-2".to_owned()),
            ..job("k")
        },
    )
    .await;
    assert_ne!(d, c);
}

async fn concurrent_claims_are_disjoint(store: Arc<dyn Store>) {
    migrated(&store).await;
    let mut tx = store.begin().await.unwrap();
    for _ in 0..100 {
        tx.enqueue_job(job("k")).await.unwrap();
    }
    tx.commit().await.unwrap();
    let mut tasks = Vec::new();
    for w in 0..8 {
        let store = store.clone();
        tasks.push(tokio::spawn(async move {
            let worker = format!("w{w}");
            let mut mine = Vec::new();
            loop {
                let got = store.claim_jobs(&worker, &["k"], 5, LEASE).await.unwrap();
                if got.is_empty() {
                    return mine;
                }
                assert!(got.len() <= 5);
                mine.extend(got.into_iter().map(|j| j.id));
            }
        }));
    }
    let mut all = Vec::new();
    for t in tasks {
        all.extend(t.await.unwrap());
    }
    let distinct: HashSet<_> = all.iter().collect();
    assert_eq!((all.len(), distinct.len()), (100, 100));
}

/// A worker whose lease ran out (say, through a database outage) and that
/// claimed the same job again holds two claims: the old one must not
/// complete or extend the new one.
async fn stale_claim_by_the_same_worker_is_lease_lost(store: Arc<dyn Store>) {
    migrated(&store).await;
    let id = enqueue(&store, job("k")).await;
    let old = lease(claim_one(&store, "w", SHORT).await.unwrap());
    tokio::time::sleep(SHORT * 3).await;
    let new = lease(claim_one(&store, "w", LEASE).await.expect("reclaimed"));
    assert_ne!(old, new, "each claim has its own lease");
    assert_lost(&store, id, &old).await;
    let j = get(&store, id).await;
    assert_eq!(
        (j.status, j.lease.as_deref()),
        (JobStatus::Running, Some(new.as_str()))
    );
    store.complete_job(id, &new).await.unwrap();
    assert_eq!(get(&store, id).await.lease, None);
}

// ------------------------------------------------------------------ OAuth

/// `n` seconds from `now()`.
fn secs(n: i64) -> OffsetDateTime {
    now() + time::Duration::seconds(n)
}

/// Throwaway bytes in the shape of a sealed secret; no real key or secret.
fn sealed(tag: u8) -> SealedSecret {
    SealedSecret {
        kek_id: "test-kek".to_owned(),
        sealed: vec![tag; 44],
    }
}

fn scopes(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn integration_key(account: AccountId) -> IntegrationKey {
    IntegrationKey {
        id: IntegrationKeyId::new(),
        account_id: account,
        name: "Test App".to_owned(),
        redirect_uris: vec![
            "https://app.example.test/callback".to_owned(),
            "http://localhost:8080/cb".to_owned(),
        ],
        allowed_scopes: vec!["signature".to_owned(), "impersonation".to_owned()],
        created_at: now(),
    }
}

/// Fake bytes in place of an SPKI DER; no real key.
fn rsa_key(key: IntegrationKeyId, created_at: OffsetDateTime) -> RsaPublicKey {
    RsaPublicKey {
        kid: Uuid::new_v4(),
        integration_key_id: key,
        spki_der: vec![0x30, 0x0a, 0x01, 0x02, 0x03, 0x04, 0x05],
        created_at,
    }
}

/// Fake key bytes; no real key.
fn signing_key(created_at: OffsetDateTime, tag: u8) -> SigningKey {
    SigningKey {
        kid: Uuid::new_v4(),
        purpose: KeyPurpose::Token,
        alg: "ES256".to_owned(),
        private_key: sealed(tag),
        public_key: vec![tag; 65],
        created_at,
        retired_at: None,
    }
}

async fn put_integration_key(store: &Arc<dyn Store>, k: &IntegrationKey) {
    let mut tx = store.begin().await.unwrap();
    tx.insert_integration_key(k).await.unwrap();
    tx.commit().await.unwrap();
}

/// A migrated store with an account, a user and an integration key of that
/// account.
async fn oauth_setup(store: &Arc<dyn Store>) -> (Account, User, IntegrationKey) {
    migrated(store).await;
    let (a, u) = (account("A"), user("ann@example.test"));
    put_account(store, &a).await;
    put_user(store, &u).await;
    let k = integration_key(a.id);
    put_integration_key(store, &k).await;
    (a, u, k)
}

async fn integration_key_roundtrip(store: Arc<dyn Store>) {
    let (_, _, k) = oauth_setup(&store).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_integration_key(k.id).await.unwrap(), Some(k.clone()));
    assert_eq!(
        tx.get_integration_key(IntegrationKeyId::new())
            .await
            .unwrap(),
        None
    );
    let again = tx.insert_integration_key(&k).await;
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
}

async fn integration_key_delete_cascades(store: Arc<dyn Store>) {
    let (a, u, k) = oauth_setup(&store).await;
    let other = integration_key(a.id);
    put_integration_key(&store, &other).await;
    let (r, r_other) = (rsa_key(k.id, now()), rsa_key(other.id, now()));
    let (s, s_other) = (Uuid::new_v4(), Uuid::new_v4());
    let mut tx = store.begin().await.unwrap();
    tx.add_client_secret(k.id, s, [1; 32], now()).await.unwrap();
    tx.add_client_secret(other.id, s_other, [2; 32], now())
        .await
        .unwrap();
    tx.add_rsa_key(&r).await.unwrap();
    tx.add_rsa_key(&r_other).await.unwrap();
    for key in [k.id, other.id] {
        tx.widen_consent(u.id, key, &scopes(&["signature"]), now())
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert!(tx.delete_integration_key(k.id).await.unwrap());
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_integration_key(k.id).await.unwrap(), None);
    assert!(tx.client_secret_hashes(k.id).await.unwrap().is_empty());
    assert!(tx.rsa_keys(k.id).await.unwrap().is_empty());
    assert_eq!(tx.get_consent(u.id, k.id).await.unwrap(), None);
    assert!(!tx.delete_integration_key(k.id).await.unwrap());
    // The other key keeps its rows.
    assert_eq!(
        tx.client_secret_hashes(other.id).await.unwrap(),
        vec![(s_other, [2; 32])]
    );
    assert_eq!(tx.rsa_keys(other.id).await.unwrap(), vec![r_other]);
    assert!(tx.get_consent(u.id, other.id).await.unwrap().is_some());
    // The deleted secret's hash is free again: its row is gone.
    tx.add_client_secret(other.id, Uuid::new_v4(), [1; 32], now())
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn client_secret_hash_unique(store: Arc<dyn Store>) {
    let (a, _, k1) = oauth_setup(&store).await;
    let k2 = integration_key(a.id);
    put_integration_key(&store, &k2).await;
    let hash = [7u8; 32];
    let mut tx = store.begin().await.unwrap();
    tx.add_client_secret(k1.id, Uuid::new_v4(), hash, now())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    // Another key, then the same key: each in a transaction of its own, as
    // an error ends a PostgreSQL transaction.
    for key in [k2.id, k1.id] {
        let mut tx = store.begin().await.unwrap();
        let again = tx.add_client_secret(key, Uuid::new_v4(), hash, now()).await;
        assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
        tx.rollback().await.unwrap();
    }
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.client_secret_hashes(k1.id).await.unwrap().len(), 1);
    assert!(tx.client_secret_hashes(k2.id).await.unwrap().is_empty());
}

async fn rsa_keys_scoped_to_integration_key(store: Arc<dyn Store>) {
    let (a, _, k1) = oauth_setup(&store).await;
    let k2 = integration_key(a.id);
    put_integration_key(&store, &k2).await;
    let (r1, r2) = (rsa_key(k1.id, now()), rsa_key(k2.id, now()));
    let mut tx = store.begin().await.unwrap();
    tx.add_rsa_key(&r1).await.unwrap();
    tx.add_rsa_key(&r2).await.unwrap();
    assert_eq!(tx.rsa_keys(k1.id).await.unwrap(), vec![r1.clone()]);
    assert_eq!(tx.rsa_keys(k2.id).await.unwrap(), vec![r2.clone()]);
    assert!(!tx.remove_rsa_key(k2.id, r1.kid).await.unwrap());
    assert_eq!(tx.rsa_keys(k1.id).await.unwrap(), vec![r1]);
    assert!(
        tx.rsa_keys(IntegrationKeyId::new())
            .await
            .unwrap()
            .is_empty()
    );
}

async fn consent_widens_never_narrows(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_consent(u.id, k.id).await.unwrap(), None);
    let grants: [(&[&str], i64, &[&str]); 3] = [
        (&["a", "b"], 1, &["a", "b"]),
        (&["b", "c"], 2, &["a", "b", "c"]),
        (&["a"], 3, &["a", "b", "c"]),
    ];
    for (grant, at, expected) in grants {
        tx.widen_consent(u.id, k.id, &scopes(grant), secs(at))
            .await
            .unwrap();
        assert_eq!(
            tx.get_consent(u.id, k.id).await.unwrap(),
            Some(Consent {
                user_id: u.id,
                integration_key_id: k.id,
                scopes: scopes(expected),
                granted_at: secs(at),
            }),
            "after granting {grant:?}"
        );
    }
    tx.commit().await.unwrap();
}

async fn totp_secret_set_and_cleared(store: Arc<dyn Store>) {
    migrated(&store).await;
    let u = user("ann@example.test");
    put_user(&store, &u).await;
    let (s1, s2) = (sealed(1), sealed(2));
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_totp(u.id).await.unwrap(), None);
    assert!(tx.set_totp_secret(u.id, Some(&s1)).await.unwrap());
    assert_eq!(tx.get_totp(u.id).await.unwrap(), Some((s1.clone(), None)));
    assert!(tx.accept_totp_step(u.id, 3).await.unwrap());
    assert_eq!(tx.get_totp(u.id).await.unwrap(), Some((s1, Some(3))));
    assert!(tx.set_totp_secret(u.id, Some(&s2)).await.unwrap());
    assert_eq!(
        tx.get_totp(u.id).await.unwrap(),
        Some((s2, None)),
        "a new secret forgets the last step"
    );
    assert!(tx.set_totp_secret(u.id, None).await.unwrap());
    assert_eq!(tx.get_totp(u.id).await.unwrap(), None);
    assert!(!tx.accept_totp_step(u.id, 4).await.unwrap(), "TOTP is off");
    let nobody = UserId::new();
    assert!(!tx.set_totp_secret(nobody, Some(&sealed(3))).await.unwrap());
    assert_eq!(tx.get_totp(nobody).await.unwrap(), None);
    tx.commit().await.unwrap();
}

async fn totp_step_only_moves_forward(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (u, without) = (user("ann@example.test"), user("bob@example.test"));
    put_user(&store, &u).await;
    put_user(&store, &without).await;
    let mut tx = store.begin().await.unwrap();
    assert!(tx.set_totp_secret(u.id, Some(&sealed(1))).await.unwrap());
    for (step, expected) in [(10, true), (10, false), (9, false), (11, true)] {
        assert_eq!(
            tx.accept_totp_step(u.id, step).await.unwrap(),
            expected,
            "step {step}"
        );
    }
    assert_eq!(tx.get_totp(u.id).await.unwrap().unwrap().1, Some(11));
    assert!(
        !tx.accept_totp_step(without.id, 1).await.unwrap(),
        "no TOTP secret"
    );
    assert!(!tx.accept_totp_step(UserId::new(), 1).await.unwrap());
    let huge = tx.accept_totp_step(u.id, u64::MAX).await;
    assert!(matches!(huge, Err(StoreError::Db(_))), "{huge:?}");
    assert_eq!(tx.get_totp(u.id).await.unwrap().unwrap().1, Some(11));
    tx.commit().await.unwrap();
}

async fn totp_step_once_concurrently(store: Arc<dyn Store>) {
    migrated(&store).await;
    let u = user("ann@example.test");
    put_user(&store, &u).await;
    let mut tx = store.begin().await.unwrap();
    assert!(tx.set_totp_secret(u.id, Some(&sealed(1))).await.unwrap());
    tx.commit().await.unwrap();
    let user_id = u.id;
    for step in 1..=5u64 {
        let tasks: Vec<_> = (0..2)
            .map(|_| {
                let store = store.clone();
                tokio::spawn(async move {
                    let mut tx = store.begin().await.unwrap();
                    let accepted = tx.accept_totp_step(user_id, step).await.unwrap();
                    tx.commit().await.unwrap();
                    accepted
                })
            })
            .collect();
        let mut wins = 0;
        for t in tasks {
            if t.await.unwrap() {
                wins += 1;
            }
        }
        assert_eq!(wins, 1, "step {step}");
    }
}

async fn first_signing_key_once_concurrently(store: Arc<dyn Store>) {
    migrated(&store).await;
    let tasks: Vec<_> = [signing_key(now(), 1), signing_key(now(), 2)]
        .into_iter()
        .map(|k| {
            let store = store.clone();
            tokio::spawn(async move {
                let mut tx = store.begin().await.unwrap();
                let inserted = tx.insert_first_signing_key(&k).await.unwrap();
                tx.commit().await.unwrap();
                (inserted, k.kid)
            })
        })
        .collect();
    let mut winners = Vec::new();
    for t in tasks {
        let (inserted, kid) = t.await.unwrap();
        if inserted {
            winners.push(kid);
        }
    }
    assert_eq!(winners.len(), 1, "{winners:?}");
    let mut tx = store.begin().await.unwrap();
    let live = tx
        .live_signing_key(KeyPurpose::Token)
        .await
        .unwrap()
        .expect("a live key");
    assert_eq!(live.kid, winners[0]);
    assert_eq!(tx.signing_keys(KeyPurpose::Token).await.unwrap().len(), 1);
}

async fn rotate_retires_the_live_key(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (old, new) = (signing_key(secs(-60), 1), signing_key(now(), 2));
    let at = secs(1);
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.live_signing_key(KeyPurpose::Token).await.unwrap(), None);
    assert!(tx.insert_first_signing_key(&old).await.unwrap());
    assert_eq!(
        tx.live_signing_key(KeyPurpose::Token).await.unwrap(),
        Some(old.clone())
    );
    tx.rotate_signing_key(&new, at).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.live_signing_key(KeyPurpose::Token).await.unwrap(),
        Some(new.clone())
    );
    let retired = SigningKey {
        retired_at: Some(at),
        ..old
    };
    assert_eq!(
        tx.signing_keys(KeyPurpose::Token).await.unwrap(),
        vec![new.clone(), retired]
    );
    assert!(
        !tx.insert_first_signing_key(&signing_key(now(), 3))
            .await
            .unwrap(),
        "a live key exists"
    );
    // A new key that is already retired is refused before anything changes.
    let stale = SigningKey {
        retired_at: Some(at),
        ..signing_key(now(), 4)
    };
    let refused = tx.rotate_signing_key(&stale, at).await;
    assert!(matches!(refused, Err(StoreError::Db(_))), "{refused:?}");
    assert_eq!(
        tx.live_signing_key(KeyPurpose::Token).await.unwrap(),
        Some(new)
    );
}

async fn upsert_user_keeps_totp(store: Arc<dyn Store>) {
    migrated(&store).await;
    let u = user("ann@example.test");
    put_user(&store, &u).await;
    let s = sealed(1);
    let mut tx = store.begin().await.unwrap();
    assert!(tx.set_totp_secret(u.id, Some(&s)).await.unwrap());
    assert!(tx.accept_totp_step(u.id, 5).await.unwrap());
    tx.commit().await.unwrap();
    let renamed = User {
        name: "Another Name".to_owned(),
        ..u.clone()
    };
    put_user(&store, &renamed).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_user(u.id).await.unwrap(), Some(renamed));
    assert_eq!(tx.get_totp(u.id).await.unwrap(), Some((s, Some(5))));
}

async fn client_secret_add_list_remove(store: Arc<dyn Store>) {
    let (a, _, k1) = oauth_setup(&store).await;
    let k2 = integration_key(a.id);
    put_integration_key(&store, &k2).await;
    let (id1, id2, id3) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (h1, h2, h3) = ([1u8; 32], [2u8; 32], [3u8; 32]);
    let mut tx = store.begin().await.unwrap();
    // The newer secret first: the list is ordered by creation, not insertion.
    tx.add_client_secret(k1.id, id2, h2, secs(1)).await.unwrap();
    tx.add_client_secret(k1.id, id1, h1, secs(0)).await.unwrap();
    tx.add_client_secret(k2.id, id3, h3, secs(0)).await.unwrap();
    assert_eq!(
        tx.client_secret_hashes(k1.id).await.unwrap(),
        vec![(id1, h1), (id2, h2)]
    );
    assert!(
        !tx.remove_client_secret(k2.id, id1).await.unwrap(),
        "another key's secret"
    );
    assert!(tx.remove_client_secret(k1.id, id1).await.unwrap());
    assert_eq!(
        tx.client_secret_hashes(k1.id).await.unwrap(),
        vec![(id2, h2)]
    );
    assert!(!tx.remove_client_secret(k1.id, id1).await.unwrap());
    assert_eq!(
        tx.client_secret_hashes(k2.id).await.unwrap(),
        vec![(id3, h3)]
    );
    tx.commit().await.unwrap();
}

async fn rsa_key_remove(store: Arc<dyn Store>) {
    let (_, _, k) = oauth_setup(&store).await;
    let (r1, r2) = (rsa_key(k.id, secs(0)), rsa_key(k.id, secs(1)));
    let mut tx = store.begin().await.unwrap();
    tx.add_rsa_key(&r2).await.unwrap();
    tx.add_rsa_key(&r1).await.unwrap();
    assert_eq!(
        tx.rsa_keys(k.id).await.unwrap(),
        vec![r1.clone(), r2.clone()]
    );
    assert!(tx.remove_rsa_key(k.id, r1.kid).await.unwrap());
    assert_eq!(tx.rsa_keys(k.id).await.unwrap(), vec![r2]);
    assert!(!tx.remove_rsa_key(k.id, r1.kid).await.unwrap());
    tx.commit().await.unwrap();
}

async fn delete_membership_removes_one(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (a, b, u) = (account("A"), account("B"), user("ann@example.test"));
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    put_user(&store, &u).await;
    let mut tx = store.begin().await.unwrap();
    for (account_id, is_default) in [(a.id, true), (b.id, false)] {
        tx.upsert_membership(&Membership {
            user_id: u.id,
            account_id,
            is_default,
            role: Role::Sender,
        })
        .await
        .unwrap();
    }
    assert!(tx.delete_membership(u.id, a.id).await.unwrap());
    let left: Vec<_> = tx
        .memberships_for_user(u.id)
        .await
        .unwrap()
        .iter()
        .map(|m| m.account_id)
        .collect();
    assert_eq!(left, [b.id]);
    assert!(!tx.delete_membership(u.id, a.id).await.unwrap());
    tx.commit().await.unwrap();
}

/// Times with and without a fraction of a second compare as times in SQL:
/// the key created at …:01.5Z is newer than the one created at …:01Z and
/// comes first in `signing_keys`.
async fn times_compare_across_fractions(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = OffsetDateTime::now_utc().unix_timestamp();
    let minute = OffsetDateTime::from_unix_timestamp(t - t.rem_euclid(60)).unwrap();
    // Within one second, so that RFC 3339 text would sort them wrongly
    // ("…:01.5Z" < "…:01Z"): only a numeric time column orders them right.
    let one = signing_key(minute + time::Duration::seconds(1), 1);
    let later = signing_key(minute + time::Duration::milliseconds(1500), 2);
    let mut tx = store.begin().await.unwrap();
    assert!(tx.insert_first_signing_key(&one).await.unwrap());
    tx.rotate_signing_key(&later, minute + time::Duration::seconds(2))
        .await
        .unwrap();
    let keys = tx.signing_keys(KeyPurpose::Token).await.unwrap();
    let order: Vec<_> = keys.iter().map(|k| (k.kid, k.created_at)).collect();
    assert_eq!(
        order,
        [(later.kid, later.created_at), (one.kid, one.created_at)]
    );
    tx.commit().await.unwrap();
}
