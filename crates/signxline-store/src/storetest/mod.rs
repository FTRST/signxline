//! The shared test suite. Every driver runs it with a factory that returns a
//! fresh, empty store for each case:
//!
//! ```ignore
//! storetest::run_all(|| async { Arc::new(make_store().await) as Arc<dyn Store> }).await;
//! ```

mod connect;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use signxline_core::audit::{Actor, AuditEvent, audit_hash, next_record, verify_chain};
use signxline_core::envelope::{EnvelopeStatus, Folder, RecipientKind, RecipientStatus};
use signxline_core::{
    AccountId, BlobId, EnvelopeId, IntegrationKeyId, JobId, KeyRing, MasterKey, RecipientIdGuid,
    SealedSecret, Secret, UserId,
};
use time::OffsetDateTime;
use tokio::sync::{Barrier, oneshot};
use tokio::time::timeout;
use uuid::Uuid;

use crate::{
    Account, AuditEventRow, AuthCode, AuthRequest, BlobMeta, CodeUse, Consent, CustomFieldRow,
    DisclosureRow, DocumentRow, Driver, EnvelopeFilter, EnvelopeRow, IntegrationKey, Job,
    JobStatus, KeyPurpose, LoginSession, Membership, Migration, MismatchReason, NewJob, Purge,
    RecipientRow, RefreshToken, RefreshUse, Role, RsaPublicKey, SchemaState, SigningKey, Store,
    StoreError, User, UserStatus, Viewer, migration_checksum,
};

use connect::*;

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
    auth_request_bound_to_session,
    auth_code_used_once,
    auth_code_used_once_concurrently,
    expired_auth_code_unknown,
    refresh_rotation_once_concurrently,
    refresh_reuse_reported,
    revoke_family_revokes_all_members,
    take_auth_request_once_concurrently,
    rebind_auth_request_moves_binding,
    replay_during_redeem_leaves_no_live_token,
    reuse_during_refresh_leaves_no_live_token,
    reuse_during_other_rotation_leaves_no_live_token,
    replay_during_first_rotation_leaves_no_live_token,
    login_session_expiry,
    login_session_delete,
    delete_user_sessions_only_that_user,
    mark_totp_passed_once,
    totp_failures_count,
    delete_expired_oauth_keeps_live_rows,
    envelope_roundtrip,
    envelope_reads_filter_by_viewer,
    envelope_version_cas,
    children_scoped_to_account,
    children_filter_by_viewer,
    recipient_ids_unique_in_envelope,
    recipient_update_and_delete,
    document_insert_replace_delete,
    custom_field_name_unique,
    custom_field_update_and_delete,
    audit_roundtrip_in_order,
    last_audit_event_is_highest_seq,
    audit_seq_unique,
    envelope_times_compare_across_fractions,
    document_blob_used_once,
    list_filters_by_viewer_in_sql,
    list_orders_and_pages,
    list_filters_dates_status_ids_folders,
    list_hides_bin_unless_named,
    blob_ids_present_scoped,
    envelope_version_cas_once_concurrently,
    custom_field_edits_cas_once_concurrently,
    disclosure_upsert_and_scope,
    purge_needs_bin_draft_and_age,
    purge_removes_children_and_blob_rows,
    purge_keeps_audit_events,
    restore_races_purge,
    connect_config_roundtrip_and_scope,
    connect_id_never_reused,
    connect_limits_hold_concurrently,
    hmac_keys_go_by_index,
    notification_and_snapshot_scoped,
    deliveries_go_out_one_by_one,
    delivery_attempts_and_end,
    delivery_chain_never_strands,
    repair_restarts_a_stream,
    rolled_back_delivery_leaves_nothing,
    finished_deliveries_deleted,
    ended_connect_jobs_deleted,
    concurrent_config_updates_keep_both,
    lanes_share_the_workers,
    accounts_have_lanes_of_their_own,
    waiting_events_end_with_their_generation,
    jobs_of_an_ended_generation_are_due,
    a_transaction_holds_its_job,
    a_name_is_looked_up_and_added_at_once,
    a_backlog_does_not_go_first,
    converted_document_keeps_its_source,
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

/// A lane with many due jobs neither takes every worker nor goes before the
/// others; jobs without a lane know no limit.
async fn lanes_share_the_workers(store: Arc<dyn Store>) {
    migrated(&store).await;
    let start = OffsetDateTime::now_utc() - time::Duration::hours(1);
    let mut name_of = std::collections::HashMap::new();
    for (n, name) in ["a1", "a2", "a3", "a4", "b1", "b2", "-1", "-2", "-3"]
        .into_iter()
        .enumerate()
    {
        let lane = name.strip_suffix(|c: char| c.is_ascii_digit()).unwrap();
        let new = NewJob {
            run_at: Some(start + time::Duration::seconds(n as i64)),
            lane: (lane != "-").then(|| lane.to_owned()),
            ..job("k")
        };
        name_of.insert(enqueue(&store, new).await, name);
    }
    let claim = |max: u32, per_lane: u32, lease: Duration| {
        let (store, name_of) = (store.clone(), &name_of);
        async move {
            let jobs = store
                .claim_jobs_shared("w", &["k"], max, per_lane, lease)
                .await;
            let jobs = jobs.unwrap();
            let names: Vec<_> = jobs.iter().map(|j| name_of[&j.id]).collect();
            (names, jobs)
        }
    };
    assert_eq!(claim(3, 2, LEASE).await.0, ["-1", "-2", "-3"]);
    // Each lane its first before any its second, in either order.
    let (names, first) = claim(2, 2, LEASE).await;
    assert_eq!(names, ["a1", "b1"]);
    let b1 = &first[1..];
    // Longer than the calls until the sleep take on a busy machine.
    let held = Duration::from_secs(3);
    assert_eq!(claim(9, 2, held).await.0, ["a2", "b2"]);
    assert!(claim(9, 2, LEASE).await.0.is_empty());
    // One that ended, or whose lease did, makes room.
    let token = lease(b1[0].clone());
    store.complete_job(b1[0].id, &token).await.unwrap();
    assert!(claim(9, 2, LEASE).await.0.is_empty());
    tokio::time::sleep(held + SHORT).await;
    assert_eq!(claim(9, 2, LEASE).await.0, ["a2", "b2"]);
    assert_eq!(claim(9, u32::MAX, LEASE).await.0, ["a3", "a4"]);
}

/// As many dead lanes as workers, each with a backlog older than the job of a
/// healthy one: that job goes soon, not after the backlogs.
async fn a_backlog_does_not_go_first(store: Arc<dyn Store>) {
    migrated(&store).await;
    let start = OffsetDateTime::now_utc() - time::Duration::hours(1);
    let mut tx = store.begin().await.unwrap();
    for n in 0..200 {
        let new = NewJob {
            run_at: Some(start + time::Duration::seconds(n)),
            lane: Some(format!("dead {}", n % 8)),
            ..job("k")
        };
        tx.enqueue_job(new).await.unwrap();
    }
    let new = NewJob {
        lane: Some("healthy".to_owned()),
        run_at: Some(start + time::Duration::minutes(30)),
        ..job("k")
    };
    let healthy = tx.enqueue_job(new).await.unwrap();
    tx.commit().await.unwrap();
    let claim = |max| store.claim_jobs_shared("w", &["k"], max, 4, LEASE);
    let mut running = std::collections::VecDeque::from(claim(8).await.unwrap());
    let mut ended = 0;
    while running.iter().all(|j| j.id != healthy) {
        let done = running.pop_front().unwrap();
        store
            .complete_job(done.id, &lease(done.clone()))
            .await
            .unwrap();
        ended += 1;
        running.extend(claim(1).await.unwrap());
    }
    // Each time it has one chance in nine or better: this fails once in
    // twenty million runs.
    assert!(ended < 143, "{ended} of the backlog went first");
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
    let t = now();
    let session = hash();
    let request = auth_request(k.id, session, plus(t, 600));
    let code = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, 120));
    let token = refresh_token(k.id, u.id, Uuid::new_v4(), plus(t, 3600));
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
    tx.insert_auth_request(&request).await.unwrap();
    tx.insert_auth_code(&code).await.unwrap();
    tx.insert_refresh_token(&token).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert!(tx.delete_integration_key(k.id).await.unwrap());
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_integration_key(k.id).await.unwrap(), None);
    assert!(tx.client_secret_hashes(k.id).await.unwrap().is_empty());
    assert!(tx.rsa_keys(k.id).await.unwrap().is_empty());
    assert_eq!(tx.get_consent(u.id, k.id).await.unwrap(), None);
    // Its pending requests, codes and refresh tokens went with it.
    assert_eq!(
        tx.get_auth_request(request.id_hash, session, t)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.take_auth_request(request.id_hash, session, t)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.use_auth_code(code.code_hash, t).await.unwrap(),
        CodeUse::Unknown
    );
    assert_eq!(
        tx.use_refresh_token(token.token_hash, t).await.unwrap(),
        RefreshUse::Unknown
    );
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

// ------------------------- requests, codes, refresh tokens, login sessions

/// How long a concurrency case waits for a transaction before it calls the
/// wait a deadlock.
const RACE_WAIT: Duration = Duration::from_secs(10);

const DAY: i64 = 86_400;

/// A barrier for the two tasks of a concurrency case, on PostgreSQL only.
/// Each task waits on it after `begin` and before its statement, so both
/// transactions are open at once and the second statement really meets the
/// first one's row lock. On SQLite `begin` is `BEGIN IMMEDIATE`: the second
/// task's `begin` waits until the first task commits, so a barrier after it
/// would deadlock; there the write lock already serialises the two.
fn overlap_gate(store: &Arc<dyn Store>) -> Option<Arc<Barrier>> {
    (store.driver() == Driver::Postgres).then(|| Arc::new(Barrier::new(2)))
}

/// Random bytes in the place of the SHA-256 of a secret; no real secret.
fn hash() -> [u8; 32] {
    let mut h = [0u8; 32];
    h[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    h[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    h
}

/// `n` seconds from `t`. Cases that test an edge take every time from one
/// `t`, so that no second boundary falls between two of them.
fn plus(t: OffsetDateTime, n: i64) -> OffsetDateTime {
    t + time::Duration::seconds(n)
}

fn auth_request(
    key: IntegrationKeyId,
    session: [u8; 32],
    expires_at: OffsetDateTime,
) -> AuthRequest {
    AuthRequest {
        id_hash: hash(),
        session_hash: session,
        integration_key_id: key,
        redirect_uri: "https://app.example.test/callback".to_owned(),
        scopes: scopes(&["impersonation", "signature"]),
        state: Some("state-1".to_owned()),
        code_challenge: Some("challenge-1".to_owned()),
        expires_at,
    }
}

fn auth_code(
    key: IntegrationKeyId,
    user: UserId,
    family: Uuid,
    expires_at: OffsetDateTime,
) -> AuthCode {
    AuthCode {
        code_hash: hash(),
        integration_key_id: key,
        user_id: user,
        redirect_uri: "https://app.example.test/callback".to_owned(),
        scopes: scopes(&["signature"]),
        code_challenge: Some("challenge-1".to_owned()),
        refresh_family_id: family,
        expires_at,
    }
}

fn refresh_token(
    key: IntegrationKeyId,
    user: UserId,
    family: Uuid,
    expires_at: OffsetDateTime,
) -> RefreshToken {
    RefreshToken {
        token_hash: hash(),
        family_id: family,
        integration_key_id: key,
        user_id: user,
        scopes: scopes(&["extended", "signature"]),
        expires_at,
    }
}

fn login_session(user: UserId, expires_at: OffsetDateTime) -> LoginSession {
    LoginSession {
        session_hash: hash(),
        user_id: user,
        created_at: expires_at - time::Duration::hours(8),
        expires_at,
        totp_passed: false,
        totp_failures: 0,
    }
}

async fn put_auth_code(store: &Arc<dyn Store>, c: &AuthCode) {
    let mut tx = store.begin().await.unwrap();
    tx.insert_auth_code(c).await.unwrap();
    tx.commit().await.unwrap();
}

async fn put_refresh_token(store: &Arc<dyn Store>, t: &RefreshToken) {
    let mut tx = store.begin().await.unwrap();
    tx.insert_refresh_token(t).await.unwrap();
    tx.commit().await.unwrap();
}

async fn auth_request_bound_to_session(store: Arc<dyn Store>) {
    let (_, _, k) = oauth_setup(&store).await;
    let t = now();
    let (session, other) = (hash(), hash());
    let live = auth_request(k.id, session, plus(t, 600));
    let expired = auth_request(k.id, session, plus(t, -1));
    let bare = AuthRequest {
        state: None,
        code_challenge: None,
        ..auth_request(k.id, session, plus(t, 600))
    };
    let mut tx = store.begin().await.unwrap();
    for r in [&live, &expired, &bare] {
        tx.insert_auth_request(r).await.unwrap();
    }
    assert_eq!(
        tx.get_auth_request(live.id_hash, session, t).await.unwrap(),
        Some(live.clone())
    );
    assert_eq!(
        tx.get_auth_request(bare.id_hash, session, t).await.unwrap(),
        Some(bare.clone()),
        "no state and no challenge"
    );
    assert_eq!(
        tx.get_auth_request(live.id_hash, other, t).await.unwrap(),
        None,
        "another session"
    );
    assert_eq!(
        tx.get_auth_request(expired.id_hash, session, t)
            .await
            .unwrap(),
        None,
        "expired"
    );
    assert_eq!(
        tx.get_auth_request(live.id_hash, session, live.expires_at)
            .await
            .unwrap(),
        None,
        "at expires_at it has expired"
    );
    assert_eq!(tx.get_auth_request(hash(), session, t).await.unwrap(), None);
    // A take by another session, or of an expired request, gets nothing and
    // leaves the row.
    assert_eq!(
        tx.take_auth_request(live.id_hash, other, t).await.unwrap(),
        None
    );
    assert_eq!(
        tx.get_auth_request(live.id_hash, session, t).await.unwrap(),
        Some(live.clone()),
        "the row stays"
    );
    assert_eq!(
        tx.take_auth_request(expired.id_hash, session, t)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.take_auth_request(live.id_hash, session, t)
            .await
            .unwrap(),
        Some(live.clone())
    );
    assert_eq!(
        tx.take_auth_request(live.id_hash, session, t)
            .await
            .unwrap(),
        None,
        "taken once"
    );
    assert_eq!(
        tx.get_auth_request(live.id_hash, session, t).await.unwrap(),
        None
    );
    tx.commit().await.unwrap();
    // The expired request is still there: its ID is taken.
    let mut tx = store.begin().await.unwrap();
    let again = tx.insert_auth_request(&expired).await;
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
    tx.rollback().await.unwrap();
}

async fn auth_code_used_once(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let t = now();
    let family = Uuid::new_v4();
    let code = auth_code(k.id, u.id, family, plus(t, 120));
    put_auth_code(&store, &code).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.use_auth_code(code.code_hash, t).await.unwrap(),
        CodeUse::Issued(code.clone())
    );
    let replayed = CodeUse::Replayed {
        refresh_family_id: family,
    };
    assert_eq!(tx.use_auth_code(code.code_hash, t).await.unwrap(), replayed);
    assert_eq!(
        tx.use_auth_code(code.code_hash, plus(t, 600))
            .await
            .unwrap(),
        replayed,
        "a replay after the code's expiry is still a replay"
    );
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let again = tx.insert_auth_code(&code).await;
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
    tx.rollback().await.unwrap();
}

async fn auth_code_used_once_concurrently(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    for round in 0..5 {
        let family = Uuid::new_v4();
        let code = auth_code(k.id, u.id, family, secs(120));
        put_auth_code(&store, &code).await;
        let gate = overlap_gate(&store);
        let tasks: Vec<_> = (0..2)
            .map(|_| {
                let (store, gate) = (store.clone(), gate.clone());
                let h = code.code_hash;
                tokio::spawn(async move {
                    let mut tx = store.begin().await.unwrap();
                    if let Some(gate) = gate {
                        gate.wait().await;
                    }
                    let used = tx.use_auth_code(h, now()).await.unwrap();
                    tx.commit().await.unwrap();
                    used
                })
            })
            .collect();
        let mut results = Vec::new();
        for task in tasks {
            let done = timeout(RACE_WAIT, task).await.expect("deadlock");
            results.push(done.unwrap());
        }
        let issued = CodeUse::Issued(code.clone());
        let replayed = CodeUse::Replayed {
            refresh_family_id: family,
        };
        assert_eq!(
            results.iter().filter(|r| **r == issued).count(),
            1,
            "round {round}: {results:?}"
        );
        assert_eq!(
            results.iter().filter(|r| **r == replayed).count(),
            1,
            "round {round}: {results:?}"
        );
    }
}

async fn expired_auth_code_unknown(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let t = now();
    let expired = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, -1));
    let edge = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, 60));
    let mut tx = store.begin().await.unwrap();
    tx.insert_auth_code(&expired).await.unwrap();
    tx.insert_auth_code(&edge).await.unwrap();
    for _ in 0..2 {
        assert_eq!(
            tx.use_auth_code(expired.code_hash, t).await.unwrap(),
            CodeUse::Unknown,
            "unused and expired: never a replay"
        );
    }
    assert_eq!(
        tx.use_auth_code(edge.code_hash, edge.expires_at)
            .await
            .unwrap(),
        CodeUse::Unknown,
        "at expires_at it has expired"
    );
    assert_eq!(
        tx.use_auth_code(edge.code_hash, t).await.unwrap(),
        CodeUse::Issued(edge.clone()),
        "the refused use left it unused"
    );
    assert_eq!(
        tx.use_auth_code(hash(), t).await.unwrap(),
        CodeUse::Unknown,
        "no such code"
    );
    tx.commit().await.unwrap();
}

async fn refresh_rotation_once_concurrently(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    for round in 0..5 {
        let family = Uuid::new_v4();
        let token = refresh_token(k.id, u.id, family, secs(3600));
        put_refresh_token(&store, &token).await;
        let gate = overlap_gate(&store);
        let tasks: Vec<_> = (0..2)
            .map(|_| {
                let (store, gate) = (store.clone(), gate.clone());
                let h = token.token_hash;
                tokio::spawn(async move {
                    let mut tx = store.begin().await.unwrap();
                    if let Some(gate) = gate {
                        gate.wait().await;
                    }
                    let used = tx.use_refresh_token(h, now()).await.unwrap();
                    tx.commit().await.unwrap();
                    used
                })
            })
            .collect();
        let mut results = Vec::new();
        for task in tasks {
            let done = timeout(RACE_WAIT, task).await.expect("deadlock");
            results.push(done.unwrap());
        }
        let live = RefreshUse::Live(token.clone());
        let reused = RefreshUse::Reused { family_id: family };
        assert_eq!(
            results.iter().filter(|r| **r == live).count(),
            1,
            "round {round}: {results:?}"
        );
        assert_eq!(
            results.iter().filter(|r| **r == reused).count(),
            1,
            "round {round}: {results:?}"
        );
    }
}

async fn refresh_reuse_reported(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let t = now();
    let (f_used, f_revoked) = (Uuid::new_v4(), Uuid::new_v4());
    let used = refresh_token(k.id, u.id, f_used, plus(t, 3600));
    let revoked = refresh_token(k.id, u.id, f_revoked, plus(t, 3600));
    let expired = refresh_token(k.id, u.id, Uuid::new_v4(), plus(t, -1));
    let edge = refresh_token(k.id, u.id, Uuid::new_v4(), plus(t, 60));
    let mut tx = store.begin().await.unwrap();
    for token in [&used, &revoked, &expired, &edge] {
        tx.insert_refresh_token(token).await.unwrap();
    }
    assert_eq!(
        tx.use_refresh_token(used.token_hash, t).await.unwrap(),
        RefreshUse::Live(used.clone())
    );
    let reused = RefreshUse::Reused { family_id: f_used };
    assert_eq!(
        tx.use_refresh_token(used.token_hash, t).await.unwrap(),
        reused,
        "used"
    );
    assert_eq!(
        tx.use_refresh_token(used.token_hash, plus(t, 7200))
            .await
            .unwrap(),
        reused,
        "used, and since expired"
    );
    assert_eq!(tx.revoke_refresh_family(f_revoked, t).await.unwrap(), 1);
    let reused = RefreshUse::Reused {
        family_id: f_revoked,
    };
    assert_eq!(
        tx.use_refresh_token(revoked.token_hash, t).await.unwrap(),
        reused,
        "revoked"
    );
    assert_eq!(
        tx.use_refresh_token(revoked.token_hash, plus(t, 7200))
            .await
            .unwrap(),
        reused,
        "revoked, and since expired"
    );
    assert_eq!(
        tx.use_refresh_token(expired.token_hash, t).await.unwrap(),
        RefreshUse::Unknown,
        "unused and expired"
    );
    assert_eq!(
        tx.use_refresh_token(edge.token_hash, edge.expires_at)
            .await
            .unwrap(),
        RefreshUse::Unknown,
        "at expires_at it has expired"
    );
    assert_eq!(
        tx.use_refresh_token(edge.token_hash, t).await.unwrap(),
        RefreshUse::Live(edge.clone()),
        "the refused use left it unused"
    );
    assert_eq!(
        tx.use_refresh_token(hash(), t).await.unwrap(),
        RefreshUse::Unknown,
        "no such token"
    );
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let again = tx.insert_refresh_token(&used).await;
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
    tx.rollback().await.unwrap();
}

async fn revoke_family_revokes_all_members(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let t = now();
    let (f, g) = (Uuid::new_v4(), Uuid::new_v4());
    let members: Vec<_> = (0..3)
        .map(|_| refresh_token(k.id, u.id, f, plus(t, 3600)))
        .collect();
    let other = refresh_token(k.id, u.id, g, plus(t, 3600));
    let mut tx = store.begin().await.unwrap();
    for token in members.iter().chain([&other]) {
        tx.insert_refresh_token(token).await.unwrap();
    }
    // A used member is not revoked yet, so it counts.
    assert_eq!(
        tx.use_refresh_token(members[0].token_hash, t)
            .await
            .unwrap(),
        RefreshUse::Live(members[0].clone())
    );
    assert_eq!(tx.revoke_refresh_family(f, t).await.unwrap(), 3);
    assert_eq!(
        tx.revoke_refresh_family(f, t).await.unwrap(),
        0,
        "already revoked"
    );
    for token in &members {
        assert_eq!(
            tx.use_refresh_token(token.token_hash, t).await.unwrap(),
            RefreshUse::Reused { family_id: f }
        );
    }
    assert_eq!(
        tx.revoke_refresh_family(Uuid::new_v4(), t).await.unwrap(),
        0
    );
    assert_eq!(
        tx.use_refresh_token(other.token_hash, t).await.unwrap(),
        RefreshUse::Live(other.clone()),
        "another family is untouched"
    );
    tx.commit().await.unwrap();
}

async fn take_auth_request_once_concurrently(store: Arc<dyn Store>) {
    let (_, _, k) = oauth_setup(&store).await;
    let session = hash();
    for round in 0..5 {
        let request = auth_request(k.id, session, secs(600));
        let mut tx = store.begin().await.unwrap();
        tx.insert_auth_request(&request).await.unwrap();
        tx.commit().await.unwrap();
        let gate = overlap_gate(&store);
        let tasks: Vec<_> = (0..2)
            .map(|_| {
                let (store, gate) = (store.clone(), gate.clone());
                let h = request.id_hash;
                tokio::spawn(async move {
                    let mut tx = store.begin().await.unwrap();
                    if let Some(gate) = gate {
                        gate.wait().await;
                    }
                    let taken = tx.take_auth_request(h, session, now()).await.unwrap();
                    tx.commit().await.unwrap();
                    taken
                })
            })
            .collect();
        let mut taken = Vec::new();
        for task in tasks {
            let done = timeout(RACE_WAIT, task).await.expect("deadlock");
            taken.extend(done.unwrap());
        }
        assert_eq!(taken, vec![request], "round {round}");
    }
}

async fn rebind_auth_request_moves_binding(store: Arc<dyn Store>) {
    let (_, _, k) = oauth_setup(&store).await;
    let t = now();
    let (old, new, wrong) = (hash(), hash(), hash());
    let request = auth_request(k.id, old, plus(t, 600));
    let id = request.id_hash;
    let mut tx = store.begin().await.unwrap();
    tx.insert_auth_request(&request).await.unwrap();
    assert!(
        !tx.rebind_auth_request(id, wrong, new).await.unwrap(),
        "bound to another session"
    );
    assert_eq!(
        tx.get_auth_request(id, old, t).await.unwrap(),
        Some(request.clone()),
        "a refused rebind changes nothing"
    );
    assert_eq!(tx.get_auth_request(id, new, t).await.unwrap(), None);
    assert!(tx.rebind_auth_request(id, old, new).await.unwrap());
    let moved = AuthRequest {
        session_hash: new,
        ..request.clone()
    };
    assert_eq!(tx.get_auth_request(id, old, t).await.unwrap(), None);
    assert_eq!(
        tx.get_auth_request(id, new, t).await.unwrap(),
        Some(moved.clone())
    );
    assert!(
        !tx.rebind_auth_request(id, old, wrong).await.unwrap(),
        "the old session no longer holds it"
    );
    assert_eq!(tx.take_auth_request(id, old, t).await.unwrap(), None);
    assert_eq!(tx.take_auth_request(id, new, t).await.unwrap(), Some(moved));
    assert!(!tx.rebind_auth_request(hash(), old, new).await.unwrap());
    tx.commit().await.unwrap();
}

/// A redemption uses the code and, in the same transaction, inserts the
/// first refresh token of its family. A replay of the code races it and
/// revokes the family. The replay's first statement waits for the
/// redemption to commit (PostgreSQL: the code's row lock; SQLite: `BEGIN
/// IMMEDIATE`), so the revocation sees the new token: none stays live.
async fn replay_during_redeem_leaves_no_live_token(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let family = Uuid::new_v4();
    let code = auth_code(k.id, u.id, family, secs(120));
    put_auth_code(&store, &code).await;
    let successor = refresh_token(k.id, u.id, family, secs(3600));
    let (used, wait) = oneshot::channel();
    let redeem = {
        let (store, successor, h) = (store.clone(), successor.clone(), code.code_hash);
        tokio::spawn(async move {
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_auth_code(h, now()).await.unwrap();
            used.send(()).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.insert_refresh_token(&successor).await.unwrap();
            tx.commit().await.unwrap();
            result
        })
    };
    let replay = {
        let (store, h) = (store.clone(), code.code_hash);
        tokio::spawn(async move {
            wait.await.unwrap();
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_auth_code(h, now()).await.unwrap();
            let revoked = match result {
                CodeUse::Replayed { refresh_family_id } => tx
                    .revoke_refresh_family(refresh_family_id, now())
                    .await
                    .unwrap(),
                _ => 0,
            };
            tx.commit().await.unwrap();
            (result, revoked)
        })
    };
    let redeemed = timeout(RACE_WAIT, redeem).await.expect("redeem deadlock");
    let replayed = timeout(RACE_WAIT, replay).await.expect("replay deadlock");
    assert_eq!(redeemed.unwrap(), CodeUse::Issued(code.clone()));
    assert_eq!(
        replayed.unwrap(),
        (
            CodeUse::Replayed {
                refresh_family_id: family,
            },
            1
        ),
        "the replay revoked the new token"
    );
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.use_refresh_token(successor.token_hash, now())
            .await
            .unwrap(),
        RefreshUse::Reused { family_id: family },
        "no live token is left"
    );
    tx.commit().await.unwrap();
}

/// As `replay_during_redeem_leaves_no_live_token`, for a refresh: the
/// rotation uses the token and inserts its successor in one transaction; a
/// reuse of the same token races it and revokes the family.
async fn reuse_during_refresh_leaves_no_live_token(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let family = Uuid::new_v4();
    let first = refresh_token(k.id, u.id, family, secs(3600));
    put_refresh_token(&store, &first).await;
    let successor = refresh_token(k.id, u.id, family, secs(3600));
    let (used, wait) = oneshot::channel();
    let rotate = {
        let (store, successor, h) = (store.clone(), successor.clone(), first.token_hash);
        tokio::spawn(async move {
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_refresh_token(h, now()).await.unwrap();
            used.send(()).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.insert_refresh_token(&successor).await.unwrap();
            tx.commit().await.unwrap();
            result
        })
    };
    let reuse = {
        let (store, h) = (store.clone(), first.token_hash);
        tokio::spawn(async move {
            wait.await.unwrap();
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_refresh_token(h, now()).await.unwrap();
            let revoked = match result {
                RefreshUse::Reused { family_id } => {
                    tx.revoke_refresh_family(family_id, now()).await.unwrap()
                }
                _ => 0,
            };
            tx.commit().await.unwrap();
            (result, revoked)
        })
    };
    let rotated = timeout(RACE_WAIT, rotate).await.expect("rotate deadlock");
    let reused = timeout(RACE_WAIT, reuse).await.expect("reuse deadlock");
    assert_eq!(rotated.unwrap(), RefreshUse::Live(first.clone()));
    assert_eq!(
        reused.unwrap(),
        (RefreshUse::Reused { family_id: family }, 2),
        "the reuse revoked the used token and its successor"
    );
    let mut tx = store.begin().await.unwrap();
    for token in [&first, &successor] {
        assert_eq!(
            tx.use_refresh_token(token.token_hash, now()).await.unwrap(),
            RefreshUse::Reused { family_id: family },
            "no live token is left"
        );
    }
    tx.commit().await.unwrap();
}

/// A reuse of an older token of the family races the rotation of its live
/// token. On PostgreSQL the reuse does not wait (the older token is not
/// locked), and its revocation's first statement does not see the successor
/// that the rotation commits while that statement waits on the live token's
/// lock: only the repeated statement of `revoke_refresh_family` catches it.
async fn reuse_during_other_rotation_leaves_no_live_token(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let family = Uuid::new_v4();
    let old = refresh_token(k.id, u.id, family, secs(3600));
    let live = refresh_token(k.id, u.id, family, secs(3600));
    let successor = refresh_token(k.id, u.id, family, secs(3600));
    let mut tx = store.begin().await.unwrap();
    tx.insert_refresh_token(&old).await.unwrap();
    tx.insert_refresh_token(&live).await.unwrap();
    assert_eq!(
        tx.use_refresh_token(old.token_hash, now()).await.unwrap(),
        RefreshUse::Live(old.clone())
    );
    tx.commit().await.unwrap();
    let (used, wait) = oneshot::channel();
    let rotate = {
        let (store, successor, h) = (store.clone(), successor.clone(), live.token_hash);
        tokio::spawn(async move {
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_refresh_token(h, now()).await.unwrap();
            used.send(()).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.insert_refresh_token(&successor).await.unwrap();
            tx.commit().await.unwrap();
            result
        })
    };
    let reuse = {
        let (store, h) = (store.clone(), old.token_hash);
        tokio::spawn(async move {
            wait.await.unwrap();
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_refresh_token(h, now()).await.unwrap();
            let revoked = match result {
                RefreshUse::Reused { family_id } => {
                    tx.revoke_refresh_family(family_id, now()).await.unwrap()
                }
                _ => 0,
            };
            tx.commit().await.unwrap();
            (result, revoked)
        })
    };
    let rotated = timeout(RACE_WAIT, rotate).await.expect("rotate deadlock");
    let reused = timeout(RACE_WAIT, reuse).await.expect("reuse deadlock");
    assert_eq!(rotated.unwrap(), RefreshUse::Live(live.clone()));
    assert_eq!(
        reused.unwrap(),
        (RefreshUse::Reused { family_id: family }, 3),
        "the reuse revoked the old token, the rotated one and its successor"
    );
    let mut tx = store.begin().await.unwrap();
    for token in [&old, &live, &successor] {
        assert_eq!(
            tx.use_refresh_token(token.token_hash, now()).await.unwrap(),
            RefreshUse::Reused { family_id: family },
            "no live token is left"
        );
    }
    tx.commit().await.unwrap();
}

/// A replay of a redeemed code races the rotation of the family's first
/// refresh token. As in `reuse_during_other_rotation_leaves_no_live_token`,
/// the replay does not wait (the code is not locked), so only the repeated
/// statement of `revoke_refresh_family` sees the rotation's successor.
async fn replay_during_first_rotation_leaves_no_live_token(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let family = Uuid::new_v4();
    let code = auth_code(k.id, u.id, family, secs(120));
    let first = refresh_token(k.id, u.id, family, secs(3600));
    let successor = refresh_token(k.id, u.id, family, secs(3600));
    // The redemption: the code used and the first token inserted together.
    let mut tx = store.begin().await.unwrap();
    tx.insert_auth_code(&code).await.unwrap();
    assert_eq!(
        tx.use_auth_code(code.code_hash, now()).await.unwrap(),
        CodeUse::Issued(code.clone())
    );
    tx.insert_refresh_token(&first).await.unwrap();
    tx.commit().await.unwrap();
    let (used, wait) = oneshot::channel();
    let rotate = {
        let (store, successor, h) = (store.clone(), successor.clone(), first.token_hash);
        tokio::spawn(async move {
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_refresh_token(h, now()).await.unwrap();
            used.send(()).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.insert_refresh_token(&successor).await.unwrap();
            tx.commit().await.unwrap();
            result
        })
    };
    let replay = {
        let (store, h) = (store.clone(), code.code_hash);
        tokio::spawn(async move {
            wait.await.unwrap();
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_auth_code(h, now()).await.unwrap();
            let revoked = match result {
                CodeUse::Replayed { refresh_family_id } => tx
                    .revoke_refresh_family(refresh_family_id, now())
                    .await
                    .unwrap(),
                _ => 0,
            };
            tx.commit().await.unwrap();
            (result, revoked)
        })
    };
    let rotated = timeout(RACE_WAIT, rotate).await.expect("rotate deadlock");
    let replayed = timeout(RACE_WAIT, replay).await.expect("replay deadlock");
    assert_eq!(rotated.unwrap(), RefreshUse::Live(first.clone()));
    assert_eq!(
        replayed.unwrap(),
        (
            CodeUse::Replayed {
                refresh_family_id: family,
            },
            2
        ),
        "the replay revoked the rotated token and its successor"
    );
    let mut tx = store.begin().await.unwrap();
    for token in [&first, &successor] {
        assert_eq!(
            tx.use_refresh_token(token.token_hash, now()).await.unwrap(),
            RefreshUse::Reused { family_id: family },
            "no live token is left"
        );
    }
    tx.commit().await.unwrap();
}

async fn login_session_expiry(store: Arc<dyn Store>) {
    let (_, u, _) = oauth_setup(&store).await;
    let t = now();
    let session = LoginSession {
        totp_passed: true,
        totp_failures: 2,
        ..login_session(u.id, plus(t, 3600))
    };
    let expired = login_session(u.id, plus(t, -1));
    let mut tx = store.begin().await.unwrap();
    tx.insert_login_session(&session).await.unwrap();
    tx.insert_login_session(&expired).await.unwrap();
    let h = session.session_hash;
    for at in [t, plus(t, 3599)] {
        assert_eq!(
            tx.get_login_session(h, at).await.unwrap(),
            Some(session.clone())
        );
    }
    assert_eq!(
        tx.get_login_session(h, session.expires_at).await.unwrap(),
        None,
        "at expires_at it has expired"
    );
    assert_eq!(tx.get_login_session(h, plus(t, 3601)).await.unwrap(), None);
    assert_eq!(
        tx.get_login_session(expired.session_hash, t).await.unwrap(),
        None
    );
    assert_eq!(tx.get_login_session(hash(), t).await.unwrap(), None);
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let again = tx.insert_login_session(&session).await;
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
    tx.rollback().await.unwrap();
}

async fn login_session_delete(store: Arc<dyn Store>) {
    let (_, u, _) = oauth_setup(&store).await;
    let t = now();
    let (gone, kept) = (
        login_session(u.id, plus(t, 3600)),
        login_session(u.id, plus(t, 3600)),
    );
    let mut tx = store.begin().await.unwrap();
    tx.insert_login_session(&gone).await.unwrap();
    tx.insert_login_session(&kept).await.unwrap();
    assert!(tx.delete_login_session(gone.session_hash).await.unwrap());
    assert_eq!(
        tx.get_login_session(gone.session_hash, t).await.unwrap(),
        None
    );
    assert!(!tx.delete_login_session(gone.session_hash).await.unwrap());
    assert_eq!(
        tx.get_login_session(kept.session_hash, t).await.unwrap(),
        Some(kept.clone())
    );
    tx.commit().await.unwrap();
}

async fn delete_user_sessions_only_that_user(store: Arc<dyn Store>) {
    let (_, u, _) = oauth_setup(&store).await;
    let other = user("other-sessions@example.com");
    put_user(&store, &other).await;
    let t = now();
    let (a, b, expired, kept) = (
        login_session(u.id, plus(t, 3600)),
        login_session(u.id, plus(t, 3600)),
        login_session(u.id, plus(t, -1)),
        login_session(other.id, plus(t, 3600)),
    );
    let mut tx = store.begin().await.unwrap();
    for s in [&a, &b, &expired, &kept] {
        tx.insert_login_session(s).await.unwrap();
    }
    assert_eq!(tx.delete_user_sessions(u.id).await.unwrap(), 3);
    for s in [&a, &b] {
        assert_eq!(tx.get_login_session(s.session_hash, t).await.unwrap(), None);
    }
    assert!(
        !tx.delete_login_session(expired.session_hash).await.unwrap(),
        "the expired session must be deleted too"
    );
    assert_eq!(
        tx.get_login_session(kept.session_hash, t).await.unwrap(),
        Some(kept.clone())
    );
    assert_eq!(tx.delete_user_sessions(u.id).await.unwrap(), 0);
    tx.commit().await.unwrap();
}

async fn mark_totp_passed_once(store: Arc<dyn Store>) {
    let (_, u, _) = oauth_setup(&store).await;
    let t = now();
    let session = login_session(u.id, plus(t, 3600));
    let h = session.session_hash;
    let mut tx = store.begin().await.unwrap();
    tx.insert_login_session(&session).await.unwrap();
    assert_eq!(tx.mark_totp_passed(h).await.unwrap(), Some(true));
    assert_eq!(
        tx.mark_totp_passed(h).await.unwrap(),
        Some(false),
        "only the first time"
    );
    assert_eq!(
        tx.get_login_session(h, t).await.unwrap(),
        Some(LoginSession {
            totp_passed: true,
            ..session
        })
    );
    assert_eq!(
        tx.mark_totp_passed(hash()).await.unwrap(),
        None,
        "no such session"
    );
    tx.commit().await.unwrap();
}

async fn totp_failures_count(store: Arc<dyn Store>) {
    let (_, u, _) = oauth_setup(&store).await;
    let t = now();
    let (session, other) = (
        login_session(u.id, plus(t, 3600)),
        login_session(u.id, plus(t, 3600)),
    );
    let h = session.session_hash;
    let mut tx = store.begin().await.unwrap();
    tx.insert_login_session(&session).await.unwrap();
    tx.insert_login_session(&other).await.unwrap();
    for expected in 1..=3 {
        assert_eq!(tx.count_totp_failure(h).await.unwrap(), Some(expected));
    }
    assert_eq!(
        tx.get_login_session(h, t)
            .await
            .unwrap()
            .unwrap()
            .totp_failures,
        3
    );
    assert_eq!(
        tx.count_totp_failure(other.session_hash).await.unwrap(),
        Some(1),
        "each session counts its own"
    );
    assert_eq!(
        tx.count_totp_failure(hash()).await.unwrap(),
        None,
        "no such session"
    );
    tx.commit().await.unwrap();
}

async fn delete_expired_oauth_keeps_live_rows(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let t = now();
    let session = hash();
    let live_request = auth_request(k.id, session, plus(t, 600));
    let old_request = auth_request(k.id, session, plus(t, -1));
    let edge_request = auth_request(k.id, session, t);
    let live_code = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, 120));
    let old_code = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, -1));
    let edge_code = auth_code(k.id, u.id, Uuid::new_v4(), t);
    // Used two minutes ago and expired since: kept, so a replay still shows.
    let recent_used = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, -60));
    // Used exactly a day ago, and two days ago: both go.
    let day_used = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, 60 - DAY));
    let old_used = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, 60 - 2 * DAY));
    let live_session = login_session(u.id, plus(t, 3600));
    let old_session = login_session(u.id, plus(t, -1));
    let edge_session = login_session(u.id, t);
    let (family, revoked) = (Uuid::new_v4(), Uuid::new_v4());
    let live_token = refresh_token(k.id, u.id, family, plus(t, 3600));
    let used_token = refresh_token(k.id, u.id, family, plus(t, 3600));
    let old_token = refresh_token(k.id, u.id, Uuid::new_v4(), plus(t, -1));
    let edge_token = refresh_token(k.id, u.id, Uuid::new_v4(), t);
    // Used, then expired: it goes.
    let used_old_token = refresh_token(k.id, u.id, Uuid::new_v4(), plus(t, -1));
    let revoked_token = refresh_token(k.id, u.id, revoked, plus(t, 3600));

    let mut tx = store.begin().await.unwrap();
    for r in [&live_request, &old_request, &edge_request] {
        tx.insert_auth_request(r).await.unwrap();
    }
    for c in [
        &live_code,
        &old_code,
        &edge_code,
        &recent_used,
        &day_used,
        &old_used,
    ] {
        tx.insert_auth_code(c).await.unwrap();
    }
    for (c, used_at) in [
        (&recent_used, plus(t, -120)),
        (&day_used, plus(t, -DAY)),
        (&old_used, plus(t, -2 * DAY)),
    ] {
        assert_eq!(
            tx.use_auth_code(c.code_hash, used_at).await.unwrap(),
            CodeUse::Issued(c.clone())
        );
    }
    for s in [&live_session, &old_session, &edge_session] {
        tx.insert_login_session(s).await.unwrap();
    }
    for token in [
        &live_token,
        &used_token,
        &old_token,
        &edge_token,
        &used_old_token,
        &revoked_token,
    ] {
        tx.insert_refresh_token(token).await.unwrap();
    }
    assert_eq!(
        tx.use_refresh_token(used_token.token_hash, t)
            .await
            .unwrap(),
        RefreshUse::Live(used_token.clone())
    );
    assert_eq!(
        tx.use_refresh_token(used_old_token.token_hash, plus(t, -120))
            .await
            .unwrap(),
        RefreshUse::Live(used_old_token.clone())
    );
    assert_eq!(tx.revoke_refresh_family(revoked, t).await.unwrap(), 1);
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    // Requests: old, edge. Codes: old, edge, day_used, old_used. Sessions:
    // old, edge. Refresh tokens: old, edge, used_old, revoked.
    assert_eq!(tx.delete_expired_oauth(t).await.unwrap(), 12);
    assert_eq!(
        tx.delete_expired_oauth(t).await.unwrap(),
        0,
        "nothing left to delete"
    );
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.get_auth_request(live_request.id_hash, session, t)
            .await
            .unwrap(),
        Some(live_request.clone())
    );
    assert_eq!(
        tx.get_login_session(live_session.session_hash, t)
            .await
            .unwrap(),
        Some(live_session.clone())
    );
    // The deleted rows' hashes are free again.
    tx.insert_auth_request(&old_request).await.unwrap();
    tx.insert_auth_request(&edge_request).await.unwrap();
    tx.insert_login_session(&old_session).await.unwrap();
    tx.insert_auth_code(&old_code).await.unwrap();
    tx.insert_refresh_token(&old_token).await.unwrap();
    tx.insert_login_session(&edge_session).await.unwrap();
    tx.insert_auth_code(&edge_code).await.unwrap();
    tx.insert_refresh_token(&edge_token).await.unwrap();
    // Before the clean-up it was a reuse; its row is gone now.
    assert_eq!(
        tx.use_refresh_token(used_old_token.token_hash, t)
            .await
            .unwrap(),
        RefreshUse::Unknown
    );
    // A code used under a day ago is still a replay; older used codes are
    // gone.
    assert_eq!(
        tx.use_auth_code(recent_used.code_hash, t).await.unwrap(),
        CodeUse::Replayed {
            refresh_family_id: recent_used.refresh_family_id,
        }
    );
    for c in [&day_used, &old_used] {
        assert_eq!(
            tx.use_auth_code(c.code_hash, t).await.unwrap(),
            CodeUse::Unknown
        );
    }
    assert_eq!(
        tx.use_auth_code(live_code.code_hash, t).await.unwrap(),
        CodeUse::Issued(live_code.clone())
    );
    // A used, live refresh token is kept, so its reuse still shows; the
    // revoked one is gone.
    assert_eq!(
        tx.use_refresh_token(used_token.token_hash, t)
            .await
            .unwrap(),
        RefreshUse::Reused { family_id: family }
    );
    assert_eq!(
        tx.use_refresh_token(revoked_token.token_hash, t)
            .await
            .unwrap(),
        RefreshUse::Unknown
    );
    assert_eq!(
        tx.use_refresh_token(live_token.token_hash, t)
            .await
            .unwrap(),
        RefreshUse::Live(live_token.clone())
    );
    tx.commit().await.unwrap();
}

// -------------------------------------------------------------- envelopes

fn ms(n: i64) -> time::Duration {
    time::Duration::milliseconds(n)
}

/// An account with a sender, an admin and another member who is neither.
struct Team {
    account: Account,
    sender: User,
    admin: User,
    other: User,
}

impl Team {
    fn sender(&self) -> Viewer {
        Viewer {
            user: self.sender.id,
            admin: false,
        }
    }

    fn admin(&self) -> Viewer {
        Viewer {
            user: self.admin.id,
            admin: true,
        }
    }

    fn other(&self) -> Viewer {
        Viewer {
            user: self.other.id,
            admin: false,
        }
    }
}

async fn team(store: &Arc<dyn Store>, name: &str) -> Team {
    let email = || format!("{}@example.test", Uuid::new_v4());
    let t = Team {
        account: account(name),
        sender: user(&email()),
        admin: user(&email()),
        other: user(&email()),
    };
    put_account(store, &t.account).await;
    for u in [&t.sender, &t.admin, &t.other] {
        put_user(store, u).await;
    }
    t
}

/// A draft with every optional field empty.
fn envelope(t: &Team, at: OffsetDateTime) -> EnvelopeRow {
    EnvelopeRow {
        id: EnvelopeId::new(),
        account_id: t.account.id,
        sender_user_id: t.sender.id,
        status: EnvelopeStatus::Created,
        version: 1,
        folder: Folder::Draft,
        deleted_at: None,
        created_at: at,
        sent_at: None,
        delivered_at: None,
        completed_at: None,
        declined_at: None,
        voided_at: None,
        last_status_at: at,
        email_subject: "Please sign".to_owned(),
        email_blurb: "A blurb".to_owned(),
        current_routing_order: None,
        voided_reason: None,
        purge_state: "unpurged".to_owned(),
        transform_pdf_fields: false,
    }
}

async fn put_envelope(store: &Arc<dyn Store>, e: &EnvelopeRow) {
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(e.account_id, e).await.unwrap();
    tx.commit().await.unwrap();
}

fn recipient(envelope: EnvelopeId, recipient_id: u32, routing_order: u32) -> RecipientRow {
    RecipientRow {
        envelope_id: envelope,
        recipient_id,
        recipient_id_guid: RecipientIdGuid::new(),
        kind: RecipientKind::Signer,
        routing_order,
        name: format!("Recipient {recipient_id}"),
        email: format!("r{recipient_id}@example.test"),
        client_user_id: None,
        access_code_hash: None,
        note: None,
        email_subject: None,
        email_body: None,
        status: RecipientStatus::Created,
        sent_at: None,
        delivered_at: None,
        completed_at: None,
        declined_at: None,
    }
}

fn blob_meta(a: &Account) -> BlobMeta {
    let id = BlobId::new();
    BlobMeta {
        id,
        account_id: a.id,
        sha256: hash(),
        size: 4321,
        content_type: "application/pdf".to_owned(),
        wrapped_dek: a.wrapped_key.clone(),
        storage_key: format!("{}/{}", a.id, id),
        created_at: now(),
    }
}

fn document(envelope: EnvelopeId, document_id: u32, order: u32, blob: &BlobMeta) -> DocumentRow {
    DocumentRow {
        envelope_id: envelope,
        document_id,
        order,
        name: format!("Document {document_id}"),
        file_extension: "pdf".to_owned(),
        blob_id: blob.id,
        size: blob.size,
        sha256: blob.sha256,
        source: None,
    }
}

fn custom_field(envelope: EnvelopeId, field_id: u32, name: &str) -> CustomFieldRow {
    CustomFieldRow {
        envelope_id: envelope,
        field_id,
        kind: "text".to_owned(),
        name: name.to_owned(),
        value: "a value".to_owned(),
        show: true,
        required: false,
        list_items: Vec::new(),
    }
}

/// The next event of a valid chain, after `prev`.
fn audit_event(
    account: AccountId,
    envelope: EnvelopeId,
    prev: Option<&AuditEventRow>,
    at: OffsetDateTime,
    actor: Actor,
    client_ip: Option<&str>,
) -> AuditEventRow {
    let record = next_record(
        prev.map(|p| (&p.record, p.hash)),
        AuditEvent {
            envelope_id: envelope,
            at,
            actor,
            action: "Changed".to_owned(),
            details: BTreeMap::from([
                ("documentId".to_owned(), "1".to_owned()),
                ("recipientId".to_owned(), "2".to_owned()),
            ]),
            client_ip: client_ip.map(str::to_owned),
            envelope_status: EnvelopeStatus::Created,
        },
    );
    AuditEventRow {
        account_id: account,
        hash: audit_hash(&record).unwrap(),
        record,
    }
}

fn system_event(
    account: AccountId,
    envelope: EnvelopeId,
    prev: Option<&AuditEventRow>,
) -> AuditEventRow {
    audit_event(account, envelope, prev, now(), Actor::System, None)
}

fn is_conflict<T>(result: &Result<T, StoreError>) -> bool {
    matches!(result, Err(StoreError::Conflict(_)))
}

async fn envelope_roundtrip(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    // Millisecond fractions, so that a column that dropped them would show.
    let base = now() + ms(123);
    let mut full = envelope(&t, base);
    full.status = EnvelopeStatus::Voided;
    full.folder = Folder::RecycleBin;
    full.deleted_at = Some(base + ms(7_007));
    full.sent_at = Some(base + ms(1_001));
    full.delivered_at = Some(base + ms(2_002));
    full.completed_at = Some(base + ms(3_003));
    full.declined_at = Some(base + ms(4_004));
    full.voided_at = Some(base + ms(5_005));
    full.last_status_at = base + ms(5_005);
    full.current_routing_order = Some(2);
    full.voided_reason = Some("Deleted by sender".to_owned());
    full.transform_pdf_fields = true;
    // Ignored: a new envelope starts at version 1.
    full.version = 9;
    let empty = envelope(&t, base);

    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(t.account.id, &full).await.unwrap();
    tx.insert_envelope(t.account.id, &empty).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.get_envelope(t.account.id, full.id, &t.sender())
            .await
            .unwrap(),
        Some(EnvelopeRow {
            version: 1,
            ..full.clone()
        })
    );
    assert_eq!(
        tx.get_envelope(t.account.id, empty.id, &t.sender())
            .await
            .unwrap(),
        Some(empty.clone())
    );
    // A row of another account than the call's is refused.
    let result = tx
        .insert_envelope(AccountId::new(), &envelope(&t, base))
        .await;
    assert!(matches!(result, Err(StoreError::Db(_))), "{result:?}");
    let result = tx.insert_envelope(t.account.id, &empty).await;
    assert!(is_conflict(&result), "{result:?}");
}

async fn envelope_reads_filter_by_viewer(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (t, o) = (team(&store, "A").await, team(&store, "B").await);
    let e = envelope(&t, now());
    put_envelope(&store, &e).await;
    let mut tx = store.begin().await.unwrap();
    for (account, viewer, visible) in [
        (t.account.id, t.sender(), true),
        (t.account.id, t.admin(), true),
        (t.account.id, t.other(), false),
        // Another account's ID: nothing, for its admin or for the sender.
        (o.account.id, o.admin(), false),
        (o.account.id, t.sender(), false),
    ] {
        assert_eq!(
            tx.get_envelope(account, e.id, &viewer).await.unwrap(),
            visible.then(|| e.clone()),
            "{viewer:?}"
        );
    }
    assert_eq!(
        tx.get_envelope(t.account.id, EnvelopeId::new(), &t.admin())
            .await
            .unwrap(),
        None
    );
}

async fn envelope_version_cas(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (t, o) = (team(&store, "A").await, team(&store, "B").await);
    let base = now();
    let e = envelope(&t, base);
    put_envelope(&store, &e).await;

    let mut sent = e.clone();
    sent.status = EnvelopeStatus::Sent;
    sent.folder = Folder::SentItems;
    sent.sent_at = Some(base + ms(250));
    sent.last_status_at = base + ms(250);
    sent.current_routing_order = Some(1);
    sent.email_subject = "Changed".to_owned();
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.update_envelope_if_version(t.account.id, &t.sender(), &sent, 1)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let v2 = EnvelopeRow {
        version: 2,
        ..sent.clone()
    };
    assert_eq!(
        tx.get_envelope(t.account.id, e.id, &t.sender())
            .await
            .unwrap(),
        Some(v2.clone())
    );
    let mut third = sent.clone();
    third.email_subject = "Third".to_owned();
    // A stale version, a member who may not see it, another account.
    assert!(
        !tx.update_envelope_if_version(t.account.id, &t.sender(), &third, 1)
            .await
            .unwrap()
    );
    assert!(
        !tx.update_envelope_if_version(t.account.id, &t.other(), &third, 2)
            .await
            .unwrap()
    );
    let foreign = EnvelopeRow {
        account_id: o.account.id,
        ..third.clone()
    };
    assert!(
        !tx.update_envelope_if_version(o.account.id, &o.admin(), &foreign, 2)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.get_envelope(t.account.id, e.id, &t.sender())
            .await
            .unwrap(),
        Some(v2)
    );
    // An admin may; the sender and the creation time never change.
    let mut moved = third.clone();
    moved.sender_user_id = t.other.id;
    moved.created_at = base + ms(9_000);
    assert!(
        tx.update_envelope_if_version(t.account.id, &t.admin(), &moved, 2)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.get_envelope(t.account.id, e.id, &t.sender())
            .await
            .unwrap(),
        Some(EnvelopeRow {
            version: 3,
            sender_user_id: t.sender.id,
            created_at: e.created_at,
            ..third
        })
    );
    tx.commit().await.unwrap();
}

/// An envelope with one row of each child kind, stored by its sender.
struct Children {
    team: Team,
    envelope: EnvelopeRow,
    recipient: RecipientRow,
    document: DocumentRow,
    blob: BlobMeta,
    /// A second blob of the account, which no document uses.
    spare: BlobMeta,
    field: CustomFieldRow,
    event: AuditEventRow,
}

async fn children(store: &Arc<dyn Store>, name: &str) -> Children {
    let team = team(store, name).await;
    let envelope = envelope(&team, now());
    let (blob, spare) = (blob_meta(&team.account), blob_meta(&team.account));
    let c = Children {
        recipient: recipient(envelope.id, 1, 1),
        document: document(envelope.id, 1, 1, &blob),
        field: custom_field(envelope.id, 1, "Field"),
        event: system_event(team.account.id, envelope.id, None),
        team,
        envelope,
        blob,
        spare,
    };
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &c.envelope).await.unwrap();
    tx.insert_blob_meta(&c.blob).await.unwrap();
    tx.insert_blob_meta(&c.spare).await.unwrap();
    assert!(tx.insert_recipient(a, &v, e, &c.recipient).await.unwrap());
    assert!(tx.insert_document(a, &v, e, &c.document).await.unwrap());
    assert!(tx.insert_custom_field(a, &v, e, &c.field).await.unwrap());
    assert!(tx.append_audit_event(a, &v, &c.event).await.unwrap());
    tx.commit().await.unwrap();
    c
}

/// The children read back unchanged through the sender.
async fn assert_children_unchanged(store: &Arc<dyn Store>, c: &Children) {
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.recipients(a, &v, e).await.unwrap(),
        std::slice::from_ref(&c.recipient)
    );
    assert_eq!(
        tx.documents(a, &v, e).await.unwrap(),
        std::slice::from_ref(&c.document)
    );
    assert_eq!(
        tx.custom_fields(a, &v, e).await.unwrap(),
        std::slice::from_ref(&c.field)
    );
    assert_eq!(
        tx.audit_events(a, &v, e).await.unwrap(),
        std::slice::from_ref(&c.event)
    );
    assert_eq!(
        tx.last_audit_event(a, &v, e).await.unwrap(),
        Some(c.event.clone())
    );
    assert_eq!(
        tx.get_blob_meta(a, c.blob.id).await.unwrap(),
        Some(c.blob.clone())
    );
    assert_eq!(
        tx.get_blob_meta(a, c.spare.id).await.unwrap(),
        Some(c.spare.clone())
    );
    assert_eq!(
        tx.get_envelope(a, e, &v).await.unwrap(),
        Some(c.envelope.clone())
    );
    tx.commit().await.unwrap();
}

/// Every child read with `account` and `viewer` finds nothing, and every
/// child write changes nothing.
async fn assert_children_hidden(
    store: &Arc<dyn Store>,
    c: &Children,
    account: AccountId,
    viewer: Viewer,
) {
    let e = c.envelope.id;
    let mut tx = store.begin().await.unwrap();
    assert!(tx.recipients(account, &viewer, e).await.unwrap().is_empty());
    assert!(tx.documents(account, &viewer, e).await.unwrap().is_empty());
    assert!(
        tx.custom_fields(account, &viewer, e)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        tx.audit_events(account, &viewer, e)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        tx.last_audit_event(account, &viewer, e).await.unwrap(),
        None
    );

    let new_recipient = recipient(e, 2, 1);
    assert!(
        !tx.insert_recipient(account, &viewer, e, &new_recipient)
            .await
            .unwrap()
    );
    let mut renamed = c.recipient.clone();
    renamed.name = "Changed".to_owned();
    assert!(
        !tx.update_recipient(account, &viewer, e, &renamed)
            .await
            .unwrap()
    );
    assert!(!tx.delete_recipient(account, &viewer, e, 1).await.unwrap());

    assert!(
        !tx.insert_document(account, &viewer, e, &document(e, 2, 2, &c.spare))
            .await
            .unwrap()
    );
    assert_eq!(
        tx.replace_document(account, &viewer, e, &document(e, 1, 1, &c.spare))
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.delete_document(account, &viewer, e, 1).await.unwrap(),
        None
    );

    assert!(
        !tx.insert_custom_field(account, &viewer, e, &custom_field(e, 2, "Other"))
            .await
            .unwrap()
    );
    let mut changed = c.field.clone();
    changed.value = "changed".to_owned();
    assert!(
        !tx.update_custom_field(account, &viewer, e, &changed)
            .await
            .unwrap()
    );
    assert!(
        !tx.delete_custom_field(account, &viewer, e, 1)
            .await
            .unwrap()
    );

    let next = system_event(account, e, Some(&c.event));
    assert!(
        !tx.append_audit_event(account, &viewer, &next)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert_children_unchanged(store, c).await;
}

async fn children_scoped_to_account(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let o = team(&store, "B").await;
    assert_children_unchanged(&store, &c).await;
    // Another account's admin, and the sender himself, under the other
    // account's ID: only the account filter stops them.
    assert_children_hidden(&store, &c, o.account.id, o.admin()).await;
    assert_children_hidden(&store, &c, o.account.id, c.team.sender()).await;
}

async fn children_filter_by_viewer(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    // A member of the account who is neither the sender nor an admin.
    assert_children_hidden(&store, &c, c.team.account.id, c.team.other()).await;
    // An admin sees them.
    let (a, v, e) = (c.team.account.id, c.team.admin(), c.envelope.id);
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.recipients(a, &v, e).await.unwrap(),
        std::slice::from_ref(&c.recipient)
    );
    assert_eq!(
        tx.documents(a, &v, e).await.unwrap(),
        std::slice::from_ref(&c.document)
    );
    assert_eq!(
        tx.custom_fields(a, &v, e).await.unwrap(),
        std::slice::from_ref(&c.field)
    );
    assert_eq!(
        tx.audit_events(a, &v, e).await.unwrap(),
        std::slice::from_ref(&c.event)
    );
    tx.commit().await.unwrap();
}

async fn recipient_ids_unique_in_envelope(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let (e1, e2) = (envelope(&t, now()), envelope(&t, now()));
    let (a, v) = (t.account.id, t.sender());
    let first = recipient(e1.id, 1, 1);
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e1).await.unwrap();
    tx.insert_envelope(a, &e2).await.unwrap();
    assert!(tx.insert_recipient(a, &v, e1.id, &first).await.unwrap());
    tx.commit().await.unwrap();

    // Each conflict in a transaction of its own: on PostgreSQL an error
    // ends the transaction.
    let mut tx = store.begin().await.unwrap();
    let result = tx
        .insert_recipient(a, &v, e1.id, &recipient(e1.id, 1, 2))
        .await;
    assert!(is_conflict(&result), "same recipient ID: {result:?}");
    tx.rollback().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let same_guid = RecipientRow {
        recipient_id_guid: first.recipient_id_guid,
        ..recipient(e2.id, 7, 1)
    };
    let result = tx.insert_recipient(a, &v, e2.id, &same_guid).await;
    assert!(is_conflict(&result), "same GUID: {result:?}");
    tx.rollback().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let elsewhere = recipient(e2.id, 1, 1);
    assert!(tx.insert_recipient(a, &v, e2.id, &elsewhere).await.unwrap());
    assert_eq!(tx.recipients(a, &v, e2.id).await.unwrap(), [elsewhere]);
    assert_eq!(tx.recipients(a, &v, e1.id).await.unwrap(), [first]);
    tx.commit().await.unwrap();
}

async fn recipient_update_and_delete(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let e = envelope(&t, now());
    let (a, v) = (t.account.id, t.sender());
    let (r1, r2, r3) = (
        recipient(e.id, 1, 2),
        recipient(e.id, 2, 1),
        recipient(e.id, 3, 1),
    );
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e).await.unwrap();
    for r in [&r1, &r2, &r3] {
        assert!(tx.insert_recipient(a, &v, e.id, r).await.unwrap());
    }
    // By routing order, then recipient ID.
    assert_eq!(
        tx.recipients(a, &v, e.id).await.unwrap(),
        [r2.clone(), r3.clone(), r1.clone()]
    );

    let mut changed = r1.clone();
    changed.recipient_id_guid = RecipientIdGuid::new();
    changed.kind = RecipientKind::CarbonCopy;
    changed.routing_order = 1;
    changed.name = "Changed".to_owned();
    changed.email = "changed@example.test".to_owned();
    changed.client_user_id = Some("client-1".to_owned());
    changed.access_code_hash = Some(Secret("$argon2id$test-hash".to_owned()));
    changed.note = Some("A note".to_owned());
    changed.email_subject = Some("Subject".to_owned());
    changed.email_body = Some("Body".to_owned());
    changed.status = RecipientStatus::Completed;
    changed.sent_at = Some(now() + ms(111));
    changed.delivered_at = Some(now() + ms(222));
    changed.completed_at = Some(now() + ms(333));
    changed.declined_at = Some(now() + ms(444));
    assert!(tx.update_recipient(a, &v, e.id, &changed).await.unwrap());
    // The GUID stays.
    let updated = RecipientRow {
        recipient_id_guid: r1.recipient_id_guid,
        ..changed.clone()
    };
    assert_eq!(
        tx.recipients(a, &v, e.id).await.unwrap(),
        [updated.clone(), r2.clone(), r3.clone()]
    );
    assert!(
        !tx.update_recipient(a, &v, e.id, &recipient(e.id, 9, 1))
            .await
            .unwrap()
    );

    assert!(tx.delete_recipient(a, &v, e.id, 2).await.unwrap());
    assert!(!tx.delete_recipient(a, &v, e.id, 2).await.unwrap());
    assert_eq!(tx.recipients(a, &v, e.id).await.unwrap(), [updated, r3]);
    tx.commit().await.unwrap();
}

async fn document_insert_replace_delete(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (t, o) = (team(&store, "A").await, team(&store, "B").await);
    let e = envelope(&t, now());
    let (a, v) = (t.account.id, t.sender());
    let (b1, b2, b3) = (
        blob_meta(&t.account),
        blob_meta(&t.account),
        blob_meta(&t.account),
    );
    let foreign = blob_meta(&o.account);
    let (d1, d2) = (document(e.id, 1, 2, &b1), document(e.id, 2, 1, &b2));
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e).await.unwrap();
    for b in [&b1, &b2, &b3, &foreign] {
        tx.insert_blob_meta(b).await.unwrap();
    }
    assert!(tx.insert_document(a, &v, e.id, &d1).await.unwrap());
    assert!(tx.insert_document(a, &v, e.id, &d2).await.unwrap());
    // A blob of another account is never a document of this one.
    assert!(
        !tx.insert_document(a, &v, e.id, &document(e.id, 3, 3, &foreign))
            .await
            .unwrap()
    );
    // By order, then document ID.
    assert_eq!(
        tx.documents(a, &v, e.id).await.unwrap(),
        [d2.clone(), d1.clone()]
    );

    let mut new1 = document(e.id, 1, 3, &b3);
    new1.name = "Replaced".to_owned();
    new1.file_extension = "docx".to_owned();
    assert_eq!(
        tx.replace_document(a, &v, e.id, &new1).await.unwrap(),
        Some(b1.clone())
    );
    assert_eq!(tx.get_blob_meta(a, b1.id).await.unwrap(), None);
    assert_eq!(
        tx.documents(a, &v, e.id).await.unwrap(),
        [d2.clone(), new1.clone()]
    );
    assert_eq!(
        tx.replace_document(a, &v, e.id, &document(e.id, 9, 1, &b1))
            .await
            .unwrap(),
        None
    );
    // A new blob of another account: nothing changes.
    assert_eq!(
        tx.replace_document(a, &v, e.id, &document(e.id, 2, 1, &foreign))
            .await
            .unwrap(),
        None
    );
    assert_eq!(tx.get_blob_meta(a, b2.id).await.unwrap(), Some(b2.clone()));

    assert_eq!(
        tx.delete_document(a, &v, e.id, 2).await.unwrap(),
        Some(b2.clone())
    );
    assert_eq!(tx.get_blob_meta(a, b2.id).await.unwrap(), None);
    assert_eq!(tx.delete_document(a, &v, e.id, 2).await.unwrap(), None);
    assert_eq!(tx.delete_document(a, &v, e.id, 9).await.unwrap(), None);
    assert_eq!(
        tx.documents(a, &v, e.id).await.unwrap(),
        std::slice::from_ref(&new1)
    );
    assert_eq!(tx.get_blob_meta(a, b3.id).await.unwrap(), Some(b3.clone()));
    // Replacing a document with the blob it has is refused.
    let result = tx.replace_document(a, &v, e.id, &new1).await;
    assert!(matches!(result, Err(StoreError::Db(_))), "{result:?}");
}

async fn custom_field_name_unique(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let (e1, e2) = (envelope(&t, now()), envelope(&t, now()));
    let (a, v) = (t.account.id, t.sender());
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e1).await.unwrap();
    tx.insert_envelope(a, &e2).await.unwrap();
    assert!(
        tx.insert_custom_field(a, &v, e1.id, &custom_field(e1.id, 1, "Color"))
            .await
            .unwrap()
    );
    assert!(
        tx.insert_custom_field(a, &v, e1.id, &custom_field(e1.id, 2, "Size"))
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();

    for (field, what) in [
        (custom_field(e1.id, 3, "Color"), "same name"),
        (custom_field(e1.id, 1, "Weight"), "same field ID"),
    ] {
        let mut tx = store.begin().await.unwrap();
        let result = tx.insert_custom_field(a, &v, e1.id, &field).await;
        assert!(is_conflict(&result), "{what}: {result:?}");
        tx.rollback().await.unwrap();
    }
    let mut tx = store.begin().await.unwrap();
    let result = tx
        .update_custom_field(a, &v, e1.id, &custom_field(e1.id, 2, "Color"))
        .await;
    assert!(is_conflict(&result), "renamed to a taken name: {result:?}");
    tx.rollback().await.unwrap();

    // The same name and ID in another envelope are free.
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.insert_custom_field(a, &v, e2.id, &custom_field(e2.id, 1, "Color"))
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
}

async fn custom_field_update_and_delete(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let e = envelope(&t, now());
    let (a, v) = (t.account.id, t.sender());
    let (f1, f2) = (custom_field(e.id, 1, "A"), custom_field(e.id, 2, "B"));
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e).await.unwrap();
    // Inserted out of order: they read back by field ID.
    assert!(tx.insert_custom_field(a, &v, e.id, &f2).await.unwrap());
    assert!(tx.insert_custom_field(a, &v, e.id, &f1).await.unwrap());
    assert_eq!(
        tx.custom_fields(a, &v, e.id).await.unwrap(),
        [f1.clone(), f2.clone()]
    );

    let changed = CustomFieldRow {
        kind: "list".to_owned(),
        name: "A2".to_owned(),
        value: "y".to_owned(),
        show: false,
        required: true,
        list_items: vec!["x".to_owned(), "y".to_owned()],
        ..f1.clone()
    };
    assert!(tx.update_custom_field(a, &v, e.id, &changed).await.unwrap());
    assert!(
        !tx.update_custom_field(a, &v, e.id, &custom_field(e.id, 9, "Z"))
            .await
            .unwrap()
    );
    assert_eq!(
        tx.custom_fields(a, &v, e.id).await.unwrap(),
        [changed.clone(), f2.clone()]
    );
    assert!(tx.delete_custom_field(a, &v, e.id, 2).await.unwrap());
    assert!(!tx.delete_custom_field(a, &v, e.id, 2).await.unwrap());
    assert_eq!(tx.custom_fields(a, &v, e.id).await.unwrap(), [changed]);
    tx.commit().await.unwrap();
}

async fn audit_roundtrip_in_order(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let e = envelope(&t, now());
    let (a, v) = (t.account.id, t.sender());
    let base = now();
    let sender = Actor::User {
        id: t.sender.id,
        name: "A Sender".to_owned(),
    };
    let ev1 = audit_event(a, e.id, None, base + ms(100), sender, Some("192.0.2.7"));
    let ev2 = audit_event(
        a,
        e.id,
        Some(&ev1),
        base + ms(1_250),
        Actor::System,
        Some("2001:db8::1"),
    );
    let ev3 = audit_event(
        a,
        e.id,
        Some(&ev2),
        base + ms(2_999),
        Actor::User {
            id: t.admin.id,
            name: "An Admin".to_owned(),
        },
        None,
    );
    assert_eq!(ev2.record.actor, Actor::System);
    assert_eq!(ev3.record.client_ip, None);
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e).await.unwrap();
    for ev in [&ev2, &ev1, &ev3] {
        assert!(tx.append_audit_event(a, &v, ev).await.unwrap());
    }
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let events = tx.audit_events(a, &v, e.id).await.unwrap();
    assert_eq!(events, [ev1, ev2, ev3]);
    let chain: Vec<_> = events.iter().map(|r| (r.record.clone(), r.hash)).collect();
    assert_eq!(verify_chain(&chain), Ok(()));
    tx.commit().await.unwrap();
}

async fn last_audit_event_is_highest_seq(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let (e, other) = (envelope(&t, now()), envelope(&t, now()));
    let (a, v) = (t.account.id, t.sender());
    let ev1 = system_event(a, e.id, None);
    let ev2 = system_event(a, e.id, Some(&ev1));
    let ev3 = system_event(a, e.id, Some(&ev2));
    // A longer chain on another envelope, which must not count.
    let mut others = vec![system_event(a, other.id, None)];
    for _ in 0..4 {
        let next = system_event(a, other.id, others.last());
        others.push(next);
    }
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e).await.unwrap();
    tx.insert_envelope(a, &other).await.unwrap();
    assert_eq!(tx.last_audit_event(a, &v, e.id).await.unwrap(), None);
    for ev in [&ev1, &ev3, &ev2] {
        assert!(tx.append_audit_event(a, &v, ev).await.unwrap());
    }
    for ev in &others {
        assert!(tx.append_audit_event(a, &v, ev).await.unwrap());
    }
    assert_eq!(tx.last_audit_event(a, &v, e.id).await.unwrap(), Some(ev3));
    assert_eq!(
        tx.last_audit_event(a, &v, other.id).await.unwrap(),
        others.last().cloned()
    );
    tx.commit().await.unwrap();
}

async fn audit_seq_unique(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let (e1, e2) = (envelope(&t, now()), envelope(&t, now()));
    let (a, v) = (t.account.id, t.sender());
    let first = system_event(a, e1.id, None);
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e1).await.unwrap();
    tx.insert_envelope(a, &e2).await.unwrap();
    assert!(tx.append_audit_event(a, &v, &first).await.unwrap());
    tx.commit().await.unwrap();

    // Another event with seq 1 on the same envelope.
    let again = audit_event(
        a,
        e1.id,
        None,
        now() + ms(5),
        Actor::System,
        Some("192.0.2.9"),
    );
    assert_eq!(again.record.seq, 1);
    let mut tx = store.begin().await.unwrap();
    let result = tx.append_audit_event(a, &v, &again).await;
    assert!(is_conflict(&result), "{result:?}");
    tx.rollback().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let elsewhere = system_event(a, e2.id, None);
    assert!(tx.append_audit_event(a, &v, &elsewhere).await.unwrap());
    assert_eq!(tx.audit_events(a, &v, e1.id).await.unwrap(), [first]);
    assert_eq!(tx.audit_events(a, &v, e2.id).await.unwrap(), [elsewhere]);
    tx.commit().await.unwrap();
}

/// `last_status_at` keeps fractions of a second on both drivers, so the
/// column compares as time: T+0.9 s reads back before T+1.1 s, each exactly.
/// (No method of this task compares it in SQL yet; the lists of the next
/// task do.)
async fn envelope_times_compare_across_fractions(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let base = now();
    let mut early = envelope(&t, base);
    early.last_status_at = base + ms(900);
    let mut late = envelope(&t, base);
    late.last_status_at = base + ms(1_100);
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(t.account.id, &late).await.unwrap();
    tx.insert_envelope(t.account.id, &early).await.unwrap();
    let read = |e: Option<EnvelopeRow>| e.unwrap().last_status_at;
    let got_early = read(
        tx.get_envelope(t.account.id, early.id, &t.sender())
            .await
            .unwrap(),
    );
    let got_late = read(
        tx.get_envelope(t.account.id, late.id, &t.sender())
            .await
            .unwrap(),
    );
    assert_eq!(got_early, early.last_status_at);
    assert_eq!(got_late, late.last_status_at);
    assert!(got_early < got_late);
    tx.commit().await.unwrap();
}

/// A blob backs at most one document: neither an insert nor a replace can
/// point a second document, in another envelope of the same account and
/// sender, at a blob already in use.
async fn document_blob_used_once(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let (x, y) = (envelope(&t, now()), envelope(&t, now()));
    let (a, v) = (t.account.id, t.sender());
    let (blob_a, blob_b) = (blob_meta(&t.account), blob_meta(&t.account));
    let in_x = document(x.id, 1, 1, &blob_a);
    let in_y = document(y.id, 1, 1, &blob_b);
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &x).await.unwrap();
    tx.insert_envelope(a, &y).await.unwrap();
    tx.insert_blob_meta(&blob_a).await.unwrap();
    tx.insert_blob_meta(&blob_b).await.unwrap();
    assert!(tx.insert_document(a, &v, x.id, &in_x).await.unwrap());
    assert!(tx.insert_document(a, &v, y.id, &in_y).await.unwrap());
    tx.commit().await.unwrap();

    // Each conflict in a transaction of its own: on PostgreSQL an error
    // ends the transaction.
    let mut tx = store.begin().await.unwrap();
    let result = tx
        .insert_document(a, &v, y.id, &document(y.id, 2, 2, &blob_a))
        .await;
    assert!(is_conflict(&result), "insert: {result:?}");
    tx.rollback().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let result = tx
        .replace_document(a, &v, y.id, &document(y.id, 1, 1, &blob_a))
        .await;
    assert!(is_conflict(&result), "replace: {result:?}");
    tx.rollback().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.get_blob_meta(a, blob_b.id).await.unwrap(),
        Some(blob_b.clone())
    );
    assert_eq!(
        tx.get_blob_meta(a, blob_a.id).await.unwrap(),
        Some(blob_a.clone())
    );
    assert_eq!(tx.documents(a, &v, y.id).await.unwrap(), [in_y]);
    assert_eq!(tx.documents(a, &v, x.id).await.unwrap(), [in_x]);
    tx.commit().await.unwrap();
}

// ------------------------------------------ lists, disclosure and the purge

/// Every envelope outside the recycle bin, up to 100.
fn all() -> EnvelopeFilter {
    EnvelopeFilter {
        count: 100,
        ..EnvelopeFilter::default()
    }
}

/// The IDs `list_envelopes` returns, in its order, and its total.
async fn list_ids(
    store: &Arc<dyn Store>,
    account: AccountId,
    viewer: &Viewer,
    filter: &EnvelopeFilter,
) -> (Vec<EnvelopeId>, u64) {
    let mut tx = store.begin().await.unwrap();
    let (rows, total) = tx.list_envelopes(account, viewer, filter).await.unwrap();
    tx.commit().await.unwrap();
    (rows.iter().map(|e| e.id).collect(), total)
}

async fn list_filters_by_viewer_in_sql(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (t, o) = (team(&store, "A").await, team(&store, "B").await);
    let base = now();
    let s1 = envelope(&t, base + ms(100));
    let s2 = envelope(&t, base + ms(200));
    let by_admin = EnvelopeRow {
        sender_user_id: t.admin.id,
        ..envelope(&t, base + ms(300))
    };
    let foreign = envelope(&o, base + ms(150));
    for e in [&s1, &s2, &by_admin, &foreign] {
        put_envelope(&store, e).await;
    }
    for (account, viewer, expected) in [
        (t.account.id, t.sender(), vec![s1.id, s2.id]),
        (t.account.id, t.admin(), vec![s1.id, s2.id, by_admin.id]),
        (t.account.id, t.other(), vec![]),
        (o.account.id, o.admin(), vec![foreign.id]),
        (o.account.id, o.sender(), vec![foreign.id]),
        // Under another account's ID the sender sees nothing: that
        // account's envelopes are not his, and his are not under that ID.
        (o.account.id, t.sender(), vec![]),
    ] {
        let total = expected.len() as u64;
        assert_eq!(
            list_ids(&store, account, &viewer, &all()).await,
            (expected, total),
            "{viewer:?}"
        );
    }
    // The filter is in the statement, before the page: the sender's first
    // row, and a total that counts only the sender's two.
    let first = EnvelopeFilter { count: 1, ..all() };
    assert_eq!(
        list_ids(&store, t.account.id, &t.sender(), &first).await,
        (vec![s1.id], 2)
    );
    let second = EnvelopeFilter {
        start: 1,
        count: 1,
        ..all()
    };
    assert_eq!(
        list_ids(&store, t.account.id, &t.sender(), &second).await,
        (vec![s2.id], 2)
    );
    // The rows come back whole.
    let mut tx = store.begin().await.unwrap();
    let listed = tx
        .list_envelopes(t.account.id, &t.admin(), &all())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(listed, (vec![s1, s2, by_admin], 3));
}

async fn list_orders_and_pages(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let base = now();
    // Two share a time: their IDs order them.
    let mut rows: Vec<EnvelopeRow> = [900, 100, 500, 500, 1_100]
        .into_iter()
        .map(|n| envelope(&t, base + ms(n)))
        .collect();
    for e in &rows {
        put_envelope(&store, e).await;
    }
    rows.sort_by_key(|e| (e.last_status_at, e.id));
    assert_eq!(rows[1].last_status_at, rows[2].last_status_at);
    assert!(rows[1].id < rows[2].id);
    let order: Vec<EnvelopeId> = rows.iter().map(|e| e.id).collect();
    let (a, v) = (t.account.id, t.sender());
    let page = |start, count| EnvelopeFilter {
        start,
        count,
        ..all()
    };
    assert_eq!(list_ids(&store, a, &v, &all()).await, (order.clone(), 5));
    assert_eq!(
        list_ids(&store, a, &v, &page(0, 2)).await,
        (order[0..2].to_vec(), 5)
    );
    assert_eq!(
        list_ids(&store, a, &v, &page(2, 2)).await,
        (order[2..4].to_vec(), 5)
    );
    assert_eq!(
        list_ids(&store, a, &v, &page(4, 2)).await,
        (order[4..].to_vec(), 5)
    );
    assert_eq!(list_ids(&store, a, &v, &page(5, 2)).await, (vec![], 5));
    assert_eq!(
        list_ids(&store, a, &v, &page(0, 0)).await,
        (vec![], 5),
        "no rows, the total still counted"
    );
}

async fn list_filters_dates_status_ids_folders(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let base = now();
    let at = |n| base + ms(n);
    let state = |n, status, folder| EnvelopeRow {
        status,
        folder,
        ..envelope(&t, at(n))
    };
    // 0.9 s and 1.1 s: only a time column orders them across the second.
    let draft = state(900, EnvelopeStatus::Created, Folder::Draft);
    let sent = state(1_100, EnvelopeStatus::Sent, Folder::SentItems);
    let completed = state(2_000, EnvelopeStatus::Completed, Folder::SentItems);
    let restored = state(3_000, EnvelopeStatus::Voided, Folder::Inbox);
    let in_bin = EnvelopeRow {
        deleted_at: Some(at(1_000)),
        ..state(1_000, EnvelopeStatus::Created, Folder::RecycleBin)
    };
    for e in [&draft, &sent, &completed, &restored, &in_bin] {
        put_envelope(&store, e).await;
    }
    let expect = |list: &[&EnvelopeRow]| -> (Vec<EnvelopeId>, u64) {
        (list.iter().map(|e| e.id).collect(), list.len() as u64)
    };
    let cases = [
        (
            "from is inclusive",
            EnvelopeFilter {
                from: Some(at(1_100)),
                ..all()
            },
            expect(&[&sent, &completed, &restored]),
        ),
        (
            "to is exclusive",
            EnvelopeFilter {
                to: Some(at(2_000)),
                ..all()
            },
            expect(&[&draft, &sent]),
        ),
        (
            "from and to",
            EnvelopeFilter {
                from: Some(at(900)),
                to: Some(at(1_100)),
                ..all()
            },
            expect(&[&draft]),
        ),
        (
            "statuses",
            EnvelopeFilter {
                statuses: Some(vec![EnvelopeStatus::Sent, EnvelopeStatus::Completed]),
                ..all()
            },
            expect(&[&sent, &completed]),
        ),
        (
            "no status",
            EnvelopeFilter {
                statuses: Some(vec![]),
                ..all()
            },
            expect(&[]),
        ),
        (
            "ids",
            EnvelopeFilter {
                ids: Some(vec![restored.id, EnvelopeId::new(), draft.id]),
                ..all()
            },
            expect(&[&draft, &restored]),
        ),
        (
            "no id",
            EnvelopeFilter {
                ids: Some(vec![]),
                ..all()
            },
            expect(&[]),
        ),
        (
            "folder",
            EnvelopeFilter {
                folders: Some(vec![Folder::SentItems]),
                ..all()
            },
            expect(&[&sent, &completed]),
        ),
        (
            "two folders",
            EnvelopeFilter {
                folders: Some(vec![Folder::Draft, Folder::Inbox]),
                ..all()
            },
            expect(&[&draft, &restored]),
        ),
        (
            "no folder",
            EnvelopeFilter {
                folders: Some(vec![]),
                ..all()
            },
            expect(&[]),
        ),
        (
            "all at once",
            EnvelopeFilter {
                from: Some(at(1_000)),
                to: Some(at(3_000)),
                statuses: Some(vec![EnvelopeStatus::Created, EnvelopeStatus::Completed]),
                ids: Some(vec![in_bin.id, completed.id, sent.id]),
                folders: Some(vec![Folder::RecycleBin, Folder::SentItems]),
                ..all()
            },
            expect(&[&in_bin, &completed]),
        ),
    ];
    for (what, filter, expected) in cases {
        assert_eq!(
            list_ids(&store, t.account.id, &t.admin(), &filter).await,
            expected,
            "{what}"
        );
    }
}

async fn list_hides_bin_unless_named(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let base = now();
    let draft = envelope(&t, base + ms(100));
    let bin_draft = EnvelopeRow {
        folder: Folder::RecycleBin,
        deleted_at: Some(base + ms(200)),
        ..envelope(&t, base + ms(200))
    };
    let bin_voided = EnvelopeRow {
        status: EnvelopeStatus::Voided,
        folder: Folder::RecycleBin,
        voided_at: Some(base + ms(300)),
        voided_reason: Some("Deleted by sender".to_owned()),
        ..envelope(&t, base + ms(300))
    };
    for e in [&draft, &bin_draft, &bin_voided] {
        put_envelope(&store, e).await;
    }
    let bin = Some(vec![Folder::RecycleBin]);
    for (filter, expected) in [
        (all(), vec![draft.id]),
        (
            EnvelopeFilter {
                folders: bin.clone(),
                ..all()
            },
            vec![bin_draft.id, bin_voided.id],
        ),
        (
            EnvelopeFilter {
                folders: Some(vec![Folder::Draft, Folder::RecycleBin]),
                ..all()
            },
            vec![draft.id, bin_draft.id, bin_voided.id],
        ),
        // Named by ID, or by status, an envelope in the bin stays hidden.
        (
            EnvelopeFilter {
                ids: Some(vec![bin_draft.id, draft.id]),
                ..all()
            },
            vec![draft.id],
        ),
        (
            EnvelopeFilter {
                statuses: Some(vec![EnvelopeStatus::Voided]),
                ..all()
            },
            vec![],
        ),
        (
            EnvelopeFilter {
                ids: Some(vec![bin_draft.id]),
                folders: bin.clone(),
                ..all()
            },
            vec![bin_draft.id],
        ),
    ] {
        let total = expected.len() as u64;
        assert_eq!(
            list_ids(&store, t.account.id, &t.sender(), &filter).await,
            (expected, total),
            "{filter:?}"
        );
    }
}

async fn blob_ids_present_scoped(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (a, b) = (account("A"), account("B"));
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    let (a1, a2, b1) = (blob_meta(&a), blob_meta(&a), blob_meta(&b));
    let mut tx = store.begin().await.unwrap();
    for m in [&a1, &a2, &b1] {
        tx.insert_blob_meta(m).await.unwrap();
    }
    tx.commit().await.unwrap();

    let absent = BlobId::new();
    let mut tx = store.begin().await.unwrap();
    for (asked, expected) in [
        (
            vec![(a.id, a1.id), (a.id, a2.id), (a.id, absent)],
            vec![a1.id, a2.id],
        ),
        // A present ID of another account is not present for this one.
        (vec![(a.id, b1.id)], vec![]),
        (vec![(b.id, a1.id), (b.id, a2.id)], vec![]),
        (vec![(a.id, b1.id), (b.id, b1.id)], vec![b1.id]),
        (vec![], vec![]),
    ] {
        assert_eq!(
            tx.blob_ids_present(&asked).await.unwrap(),
            expected.into_iter().collect::<HashSet<_>>(),
            "{asked:?}"
        );
    }
    // More pairs than one statement checks.
    let many: Vec<_> = (0..1_000)
        .map(|_| (a.id, BlobId::new()))
        .chain([(b.id, a1.id), (a.id, a2.id)])
        .collect();
    assert_eq!(
        tx.blob_ids_present(&many).await.unwrap(),
        HashSet::from([a2.id])
    );
    tx.commit().await.unwrap();
}

async fn envelope_version_cas_once_concurrently(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let e = envelope(&t, now());
    put_envelope(&store, &e).await;
    let (a, v) = (t.account.id, t.sender());
    for version in 1..=5u64 {
        let gate = overlap_gate(&store);
        let tasks: Vec<_> = (0..2)
            .map(|n| {
                let (store, gate) = (store.clone(), gate.clone());
                let row = EnvelopeRow {
                    email_subject: format!("version {version}, writer {n}"),
                    ..e.clone()
                };
                tokio::spawn(async move {
                    let mut tx = store.begin().await.unwrap();
                    if let Some(gate) = gate {
                        gate.wait().await;
                    }
                    let won = tx
                        .update_envelope_if_version(a, &v, &row, version)
                        .await
                        .unwrap();
                    tx.commit().await.unwrap();
                    (won, row.email_subject)
                })
            })
            .collect();
        let mut winners = Vec::new();
        for task in tasks {
            let (won, subject) = timeout(RACE_WAIT, task).await.expect("deadlock").unwrap();
            if won {
                winners.push(subject);
            }
        }
        assert_eq!(winners.len(), 1, "version {version}: {winners:?}");
        let mut tx = store.begin().await.unwrap();
        let stored = tx.get_envelope(a, e.id, &v).await.unwrap().unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            (stored.version, &stored.email_subject),
            (version + 1, &winners[0])
        );
    }
}

/// Two edits of one custom field, each with the envelope's compare-and-set
/// in its transaction (spec §8.1): one commits, the other's set fails and
/// it rolls back, so the stored field is the winner's.
async fn custom_field_edits_cas_once_concurrently(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let e = envelope(&t, now());
    let field = custom_field(e.id, 1, "Field");
    let (a, v) = (t.account.id, t.sender());
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e).await.unwrap();
    assert!(tx.insert_custom_field(a, &v, e.id, &field).await.unwrap());
    tx.commit().await.unwrap();
    for version in 1..=5u64 {
        let gate = overlap_gate(&store);
        let tasks: Vec<_> = (0..2)
            .map(|n| {
                let (store, gate, row) = (store.clone(), gate.clone(), e.clone());
                let edit = CustomFieldRow {
                    value: format!("version {version}, writer {n}"),
                    ..field.clone()
                };
                tokio::spawn(async move {
                    let mut tx = store.begin().await.unwrap();
                    if let Some(gate) = gate {
                        gate.wait().await;
                    }
                    assert!(tx.update_custom_field(a, &v, row.id, &edit).await.unwrap());
                    let won = tx
                        .update_envelope_if_version(a, &v, &row, version)
                        .await
                        .unwrap();
                    if won {
                        tx.commit().await.unwrap();
                    } else {
                        tx.rollback().await.unwrap();
                    }
                    (won, edit.value)
                })
            })
            .collect();
        let mut winners = Vec::new();
        for task in tasks {
            let (won, value) = timeout(RACE_WAIT, task).await.expect("deadlock").unwrap();
            if won {
                winners.push(value);
            }
        }
        assert_eq!(winners.len(), 1, "version {version}: {winners:?}");
        let mut tx = store.begin().await.unwrap();
        assert_eq!(
            tx.custom_fields(a, &v, e.id).await.unwrap(),
            [CustomFieldRow {
                value: winners[0].clone(),
                ..field.clone()
            }]
        );
        assert_eq!(
            tx.get_envelope(a, e.id, &v).await.unwrap().unwrap().version,
            version + 1
        );
        tx.commit().await.unwrap();
    }
}

async fn disclosure_upsert_and_scope(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (a, b) = (account("A"), account("B"));
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    let base = now();
    let row = |account: AccountId, lang: &str, company: &str, at: OffsetDateTime| DisclosureRow {
        account_id: account,
        lang: lang.to_owned(),
        fields: json!({ "companyName": company, "mustAgreeToEsign": "true" }),
        updated_at: at,
    };
    let a_en = row(a.id, "en", "A Co", base + ms(100));
    let a_de = row(a.id, "de", "A GmbH", base + ms(200));
    let b_en = row(b.id, "en", "B Co", base + ms(300));
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_disclosure(a.id, "en").await.unwrap(), None);
    for d in [&a_en, &a_de, &b_en] {
        tx.put_disclosure(d.account_id, d).await.unwrap();
    }
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.get_disclosure(a.id, "en").await.unwrap(),
        Some(a_en.clone())
    );
    assert_eq!(
        tx.get_disclosure(a.id, "de").await.unwrap(),
        Some(a_de.clone())
    );
    assert_eq!(
        tx.get_disclosure(b.id, "en").await.unwrap(),
        Some(b_en.clone())
    );
    // Each account has its own: B has no German one, A no French one.
    assert_eq!(tx.get_disclosure(b.id, "de").await.unwrap(), None);
    assert_eq!(tx.get_disclosure(a.id, "fr").await.unwrap(), None);
    // The upsert replaces A's English one, and only that.
    let a_en_again = row(a.id, "en", "A Company", base + ms(1_400));
    tx.put_disclosure(a.id, &a_en_again).await.unwrap();
    assert_eq!(
        tx.get_disclosure(a.id, "en").await.unwrap(),
        Some(a_en_again)
    );
    assert_eq!(tx.get_disclosure(a.id, "de").await.unwrap(), Some(a_de));
    assert_eq!(
        tx.get_disclosure(b.id, "en").await.unwrap(),
        Some(b_en.clone())
    );
    // A row of another account than the call's is refused.
    let result = tx
        .put_disclosure(a.id, &row(b.id, "en", "Taken over", base))
        .await;
    assert!(matches!(result, Err(StoreError::Db(_))), "{result:?}");
    assert_eq!(tx.get_disclosure(b.id, "en").await.unwrap(), Some(b_en));
    tx.commit().await.unwrap();
}

/// The draft retention the purge cases use.
const RETENTION: Duration = Duration::from_secs(30 * DAY as u64);

/// `deleted_at` plus [`RETENTION`]: the first time the purge is due.
fn due(deleted_at: OffsetDateTime) -> OffsetDateTime {
    deleted_at + time::Duration::days(30)
}

/// [`children`], with the draft moved to the recycle bin at `deleted_at` by
/// its sender. Its `envelope` is the stored row (version 2).
async fn binned(store: &Arc<dyn Store>, name: &str, deleted_at: OffsetDateTime) -> Children {
    let mut c = children(store, name).await;
    let moved = EnvelopeRow {
        folder: Folder::RecycleBin,
        deleted_at: Some(deleted_at),
        ..c.envelope.clone()
    };
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.update_envelope_if_version(c.team.account.id, &c.team.sender(), &moved, 1)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    c.envelope = EnvelopeRow {
        version: 2,
        ..moved
    };
    c
}

/// Runs `purge_draft` with [`RETENTION`] in a transaction of its own.
async fn purge(
    store: &Arc<dyn Store>,
    account: AccountId,
    envelope: EnvelopeId,
    deleted_at: OffsetDateTime,
    now: OffsetDateTime,
) -> Purge {
    let mut tx = store.begin().await.unwrap();
    let result = tx
        .purge_draft(account, envelope, deleted_at, RETENTION, now)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    result
}

async fn purge_needs_bin_draft_and_age(store: Arc<dyn Store>) {
    migrated(&store).await;
    // A millisecond fraction, which both drivers keep.
    let d = now() + ms(250);
    let c = binned(&store, "A", d).await;
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    let o = team(&store, "B").await;
    assert_eq!(
        purge(&store, a, e, d, due(d) - ms(1)).await,
        Purge::NotDue { deleted_at: d },
        "one millisecond early"
    );
    assert_eq!(
        purge(&store, o.account.id, e, d, due(d)).await,
        Purge::Gone,
        "another account's ID"
    );
    // The job of an earlier deletion, due for its own time: this deletion
    // is not due yet, and it is not that job's.
    let earlier = d - time::Duration::days(1);
    assert_eq!(
        purge(&store, a, e, earlier, due(earlier)).await,
        Purge::Gone,
        "an earlier deletion's job"
    );
    assert_children_unchanged(&store, &c).await;

    assert_eq!(
        purge(&store, a, e, d, due(d)).await,
        Purge::Purged(vec![c.blob.clone()]),
        "exactly due"
    );
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_envelope(a, e, &v).await.unwrap(), None);
    tx.commit().await.unwrap();
    assert_eq!(
        purge(&store, a, e, d, due(d)).await,
        Purge::Gone,
        "purged already"
    );

    // Anything but a draft in the bin with a deletion time is never purged,
    // however late.
    let late = due(d) + time::Duration::days(365);
    let t = &c.team;
    let kept = [
        envelope(t, now()),
        EnvelopeRow {
            deleted_at: Some(d),
            ..envelope(t, now())
        },
        EnvelopeRow {
            folder: Folder::RecycleBin,
            ..envelope(t, now())
        },
        EnvelopeRow {
            status: EnvelopeStatus::Voided,
            folder: Folder::RecycleBin,
            deleted_at: Some(d),
            voided_at: Some(d),
            voided_reason: Some("Deleted by sender".to_owned()),
            ..envelope(t, now())
        },
        EnvelopeRow {
            status: EnvelopeStatus::Completed,
            folder: Folder::RecycleBin,
            deleted_at: Some(d),
            completed_at: Some(d),
            ..envelope(t, now())
        },
    ];
    for x in &kept {
        put_envelope(&store, x).await;
        assert_eq!(purge(&store, a, x.id, d, late).await, Purge::Gone, "{x:?}");
        let mut tx = store.begin().await.unwrap();
        assert_eq!(tx.get_envelope(a, x.id, &v).await.unwrap(), Some(x.clone()));
        tx.commit().await.unwrap();
    }
}

async fn purge_removes_children_and_blob_rows(store: Arc<dyn Store>) {
    migrated(&store).await;
    let d = now() + ms(250);
    let c = binned(&store, "A", d).await;
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    // A second document, recipient and field; and another envelope whose
    // document stays.
    let second_blob = blob_meta(&c.team.account);
    let other = envelope(&c.team, now());
    let other_blob = blob_meta(&c.team.account);
    let other_doc = document(other.id, 1, 1, &other_blob);
    let mut tx = store.begin().await.unwrap();
    tx.insert_blob_meta(&second_blob).await.unwrap();
    assert!(
        tx.insert_document(a, &v, e, &document(e, 2, 2, &second_blob))
            .await
            .unwrap()
    );
    assert!(
        tx.insert_recipient(a, &v, e, &recipient(e, 2, 1))
            .await
            .unwrap()
    );
    assert!(
        tx.insert_custom_field(a, &v, e, &custom_field(e, 2, "Other"))
            .await
            .unwrap()
    );
    tx.insert_envelope(a, &other).await.unwrap();
    tx.insert_blob_meta(&other_blob).await.unwrap();
    assert!(
        tx.insert_document(a, &v, other.id, &other_doc)
            .await
            .unwrap()
    );
    let settings = json!({"url": "https://hooks.example/"});
    assert!(tx.insert_event_notification(a, e, &settings).await.unwrap());
    tx.commit().await.unwrap();

    // The metas of both documents, by document ID.
    assert_eq!(
        purge(&store, a, e, d, due(d)).await,
        Purge::Purged(vec![c.blob.clone(), second_blob.clone()])
    );
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_envelope(a, e, &v).await.unwrap(), None);
    assert_eq!(tx.get_blob_meta(a, c.blob.id).await.unwrap(), None);
    assert_eq!(tx.get_blob_meta(a, second_blob.id).await.unwrap(), None);
    // The account's unused blob and the other envelope's stay.
    assert_eq!(
        tx.get_blob_meta(a, c.spare.id).await.unwrap(),
        Some(c.spare.clone())
    );
    assert_eq!(
        tx.get_blob_meta(a, other_blob.id).await.unwrap(),
        Some(other_blob.clone())
    );
    assert_eq!(tx.documents(a, &v, other.id).await.unwrap(), [other_doc]);
    // An envelope with the purged ID has no children: they went with it.
    let same_id = EnvelopeRow {
        id: e,
        ..envelope(&c.team, now())
    };
    tx.insert_envelope(a, &same_id).await.unwrap();
    assert!(tx.recipients(a, &v, e).await.unwrap().is_empty());
    assert!(tx.documents(a, &v, e).await.unwrap().is_empty());
    assert!(tx.custom_fields(a, &v, e).await.unwrap().is_empty());
    assert_eq!(tx.get_event_notification(a, e).await.unwrap(), None);
    tx.rollback().await.unwrap();
}

async fn purge_keeps_audit_events(store: Arc<dyn Store>) {
    migrated(&store).await;
    let d = now() + ms(250);
    let c = binned(&store, "A", d).await;
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    let ev2 = system_event(a, e, Some(&c.event));
    let ev3 = system_event(a, e, Some(&ev2));
    let mut tx = store.begin().await.unwrap();
    assert!(tx.append_audit_event(a, &v, &ev2).await.unwrap());
    assert!(tx.append_audit_event(a, &v, &ev3).await.unwrap());
    tx.commit().await.unwrap();

    assert_eq!(
        purge(&store, a, e, d, due(d)).await,
        Purge::Purged(vec![c.blob.clone()])
    );
    let mut tx = store.begin().await.unwrap();
    // Without the envelope no read finds them...
    assert!(tx.audit_events(a, &v, e).await.unwrap().is_empty());
    // ...but they are stored still: an envelope with the same ID in the
    // same account reads them back, unchanged and still a valid chain.
    let same_id = EnvelopeRow {
        id: e,
        ..envelope(&c.team, now())
    };
    tx.insert_envelope(a, &same_id).await.unwrap();
    let events = tx.audit_events(a, &v, e).await.unwrap();
    assert_eq!(events, [c.event.clone(), ev2, ev3]);
    let chain: Vec<_> = events.iter().map(|r| (r.record.clone(), r.hash)).collect();
    assert_eq!(verify_chain(&chain), Ok(()));
    tx.rollback().await.unwrap();
}

/// A restore that commits first makes the purge, due by then, find nothing
/// to do. The purge starts while the restore's transaction is open: on
/// SQLite its `BEGIN IMMEDIATE` waits for the restore's commit; on
/// PostgreSQL it waits on the envelope's row lock and then sees the restore.
async fn restore_races_purge(store: Arc<dyn Store>) {
    migrated(&store).await;
    let d = now() + ms(250);
    let c = binned(&store, "A", d).await;
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    let restored = EnvelopeRow {
        folder: Folder::Draft,
        deleted_at: None,
        ..c.envelope.clone()
    };
    let (updated, wait) = oneshot::channel();
    let restore = {
        let (store, restored) = (store.clone(), restored.clone());
        tokio::spawn(async move {
            let mut tx = store.begin().await.unwrap();
            let won = tx
                .update_envelope_if_version(a, &v, &restored, 2)
                .await
                .unwrap();
            updated.send(()).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.commit().await.unwrap();
            won
        })
    };
    let purging = {
        let store = store.clone();
        tokio::spawn(async move {
            wait.await.unwrap();
            let mut tx = store.begin().await.unwrap();
            let result = tx.purge_draft(a, e, d, RETENTION, due(d)).await.unwrap();
            tx.commit().await.unwrap();
            result
        })
    };
    let restored_first = timeout(RACE_WAIT, restore).await.expect("restore deadlock");
    let purged = timeout(RACE_WAIT, purging).await.expect("purge deadlock");
    assert!(restored_first.unwrap(), "the restore's compare-and-set");
    assert_eq!(purged.unwrap(), Purge::Gone, "the restore committed first");
    // The draft is back, with every child and blob row.
    let back = Children {
        envelope: EnvelopeRow {
            version: 3,
            ..restored
        },
        ..c
    };
    assert_children_unchanged(&store, &back).await;
}
