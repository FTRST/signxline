//! The worker pool: claims, runs, retries and graceful shutdown; the
//! scheduled jobs and the jobs of the recycle bin and the blob store; the
//! prepare job of a draft under `serve`.

mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use signxline::App;
use signxline::worker::{
    CLEANUP_KIND, CONNECT_CLEANUP_KIND, CleanupHandler, JobError, JobHandler, PREPARE_KIND,
    PURGE_KIND, PurgeHandler, REPAIR_KIND, SWEEP_KIND, SweepHandler, WorkerPool, enqueue_cleanup,
    enqueue_sweep, handlers, next_cleanup_hour, next_period, next_sweep_day,
};
use signxline_core::envelope::{EnvelopeStatus, Folder};
use signxline_core::{AccountId, EnvelopeId, JobId, UserId};
use signxline_store::{
    Account, Builtin, DocumentRow, EnvelopeRow, Job, JobStatus, LoginSession, Membership, NewJob,
    User, UserStatus, Viewer,
};
use time::format_description::well_known::Rfc3339;
use time::{Date, Month, OffsetDateTime};
use tokio_util::sync::CancellationToken;

enum Behaviour {
    Ok,
    Retry,
    Permanent,
    Sleep(Duration),
}

struct Handler(Behaviour);

#[async_trait]
impl JobHandler for Handler {
    async fn run(&self, _app: &App, _job: &Job) -> Result<(), JobError> {
        match &self.0 {
            Behaviour::Ok => Ok(()),
            Behaviour::Retry => Err(JobError::Retry("try later".into())),
            Behaviour::Permanent => Err(JobError::Permanent("bad input".into())),
            Behaviour::Sleep(d) => {
                tokio::time::sleep(*d).await;
                Ok(())
            }
        }
    }
}

async fn enqueue(app: &App, kind: &str) -> JobId {
    let mut tx = app.store.begin().await.unwrap();
    let id = tx
        .enqueue_job(NewJob {
            kind: kind.to_owned(),
            ..NewJob::default()
        })
        .await
        .unwrap();
    tx.commit().await.unwrap();
    id
}

fn start(app: &Arc<App>, behaviour: Behaviour) -> (CancellationToken, tokio::task::JoinHandle<()>) {
    let mut handlers: HashMap<&'static str, Arc<dyn JobHandler>> = HashMap::new();
    handlers.insert("test", Arc::new(Handler(behaviour)));
    let pool = WorkerPool::new(app.clone(), handlers, 4);
    let token = CancellationToken::new();
    let run = tokio::spawn(pool.run(token.clone()));
    (token, run)
}

/// Waits up to 5 s for the job to satisfy `done`.
async fn wait_for(app: &App, id: JobId, done: impl Fn(&Job) -> bool) -> Job {
    for _ in 0..100 {
        let job = app.store.get_job(id).await.unwrap().unwrap();
        if done(&job) {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("job {id} never reached the expected state");
}

#[tokio::test]
async fn handler_runs_and_completes() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let id = enqueue(&app, "test").await;
    let (token, run) = start(&app, Behaviour::Ok);
    let job = wait_for(&app, id, |j| j.status == JobStatus::Done).await;
    assert_eq!(job.attempts, 1);
    token.cancel();
    run.await.unwrap();
}

#[tokio::test]
async fn retry_error_reschedules() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let id = enqueue(&app, "test").await;
    let (token, run) = start(&app, Behaviour::Retry);
    let job = wait_for(&app, id, |j| {
        j.attempts == 1 && j.status == JobStatus::Queued
    })
    .await;
    let ahead = (job.run_at - OffsetDateTime::now_utc()).as_seconds_f64();
    assert!((3.0..=6.0).contains(&ahead), "run_at {ahead}s ahead");
    assert_eq!(job.last_error.as_deref(), Some("try later"));
    token.cancel();
    run.await.unwrap();
}

#[tokio::test]
async fn permanent_error_fails() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let id = enqueue(&app, "test").await;
    let (token, run) = start(&app, Behaviour::Permanent);
    let job = wait_for(&app, id, |j| j.status == JobStatus::Failed).await;
    assert_eq!(
        (job.attempts, job.last_error.as_deref()),
        (1, Some("bad input"))
    );
    token.cancel();
    run.await.unwrap();
}

#[tokio::test]
async fn unknown_kind_left_queued() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let id = enqueue(&app, "nobody-handles-this").await;
    let (token, run) = start(&app, Behaviour::Ok);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let job = app.store.get_job(id).await.unwrap().unwrap();
    assert_eq!((job.status, job.attempts), (JobStatus::Queued, 0));
    token.cancel();
    run.await.unwrap();
}

#[tokio::test]
async fn shutdown_waits_for_inflight() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let id = enqueue(&app, "test").await;
    let (token, run) = start(&app, Behaviour::Sleep(Duration::from_secs(1)));
    wait_for(&app, id, |j| j.status == JobStatus::Running).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    token.cancel();
    run.await.unwrap();
    let job = app.store.get_job(id).await.unwrap().unwrap();
    assert_eq!(job.status, JobStatus::Done);
}

// ------------------------------------------------- the OAuth clean-up

/// 2026-12-16 at `h:m:s` UTC.
fn utc(h: u8, m: u8, s: u8) -> OffsetDateTime {
    Date::from_calendar_date(2026, Month::December, 16)
        .unwrap()
        .with_hms(h, m, s)
        .unwrap()
        .assume_utc()
}

#[tokio::test]
async fn cleanup_enqueued_once_per_hour() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let store = &*app.store;

    // Two workers at 14:00:00 exactly, and a third later in the same hour:
    // one job, for 15:00:00.
    let first = enqueue_cleanup(store, utc(14, 0, 0)).await.unwrap();
    let second = enqueue_cleanup(store, utc(14, 0, 0)).await.unwrap();
    let later = enqueue_cleanup(store, utc(14, 59, 59)).await.unwrap();
    assert_eq!(first, second);
    assert_eq!(first, later);
    let job = store.get_job(first).await.unwrap().unwrap();
    assert_eq!(job.kind, CLEANUP_KIND);
    assert_eq!(job.status, JobStatus::Queued);
    assert_eq!(job.run_at, utc(15, 0, 0));
    assert_eq!(job.payload, serde_json::json!({}));
    assert_eq!(job.max_attempts, NewJob::default().max_attempts);
    assert_eq!(job.attempts, 0);

    // The dedupe key names that hour: a job enqueued with it is the same.
    let mut tx = store.begin().await.unwrap();
    let same = tx
        .enqueue_job(NewJob {
            kind: CLEANUP_KIND.to_owned(),
            dedupe_key: Some("oauth.cleanup:2026-12-16T15:00:00Z".to_owned()),
            ..NewJob::default()
        })
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(same, first);

    // An hour later: a second job, for 16:00:00.
    let next = enqueue_cleanup(store, utc(15, 0, 0)).await.unwrap();
    assert_ne!(next, first);
    let job = store.get_job(next).await.unwrap().unwrap();
    assert_eq!(job.kind, CLEANUP_KIND);
    assert_eq!(job.status, JobStatus::Queued);
    assert_eq!(job.run_at, utc(16, 0, 0));
    // The first is still there, unchanged.
    let job = store.get_job(first).await.unwrap().unwrap();
    assert_eq!((job.status, job.run_at), (JobStatus::Queued, utc(15, 0, 0)));
}

/// The clean-up job's dedupe key for the run at `hour`.
fn cleanup_key(hour: OffsetDateTime) -> String {
    format!(
        "oauth.cleanup:{:04}-{:02}-{:02}T{:02}:00:00Z",
        hour.year(),
        u8::from(hour.month()),
        hour.day(),
        hour.hour()
    )
}

/// The queued or running job whose dedupe key is `key`, if any. Probed by
/// enqueueing a job with that key in a transaction that is rolled back: the
/// dedupe index returns the existing job's ID, and a job the probe itself
/// inserted is gone after the rollback.
async fn job_with_key(app: &App, key: &str) -> Option<Job> {
    let mut tx = app.store.begin().await.unwrap();
    let id = tx
        .enqueue_job(NewJob {
            kind: CLEANUP_KIND.to_owned(),
            dedupe_key: Some(key.to_owned()),
            ..NewJob::default()
        })
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    app.store.get_job(id).await.unwrap()
}

/// The keys of the next UTC hour at `before` and at `after`: two when a
/// full hour starts between them.
fn keys_between(before: OffsetDateTime, after: OffsetDateTime) -> Vec<String> {
    let mut keys = vec![cleanup_key(next_cleanup_hour(before).unwrap())];
    let last = cleanup_key(next_cleanup_hour(after).unwrap());
    if !keys.contains(&last) {
        keys.push(last);
    }
    keys
}

/// Streams whose job died, and what is past the retention, depend on it.
#[tokio::test]
async fn connects_chores_are_scheduled() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let pool = WorkerPool::new(app.clone(), handlers(&app.config.api), 4);
    let token = CancellationToken::new();
    let run = tokio::spawn(pool.run(token.clone()));
    let before = OffsetDateTime::now_utc();
    for (kind, period) in [(REPAIR_KIND, 300), (CONNECT_CLEANUP_KIND, 86_400)] {
        let period = Duration::from_secs(period);
        let mut found = None;
        for _ in 0..100 {
            // Two keys if a period begins meanwhile.
            for now in [before, OffsetDateTime::now_utc()] {
                let at = next_period(period, now).unwrap().unix_timestamp();
                let job = job_with_key(&app, &format!("{kind}:{at}")).await;
                found = found.or(job);
            }
            if found.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(found.expect(kind).kind, kind);
    }
    token.cancel();
    run.await.unwrap();
}

#[tokio::test]
async fn cleanup_scheduled_only_with_handler() {
    // With the handler: once `run` has started, one queued job for the next
    // full UTC hour.
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    // Not in the last 10 s before a full UTC hour: the job queued for that
    // hour would fall due, and this pool would claim and run it mid-test.
    let now = OffsetDateTime::now_utc();
    let hour = next_cleanup_hour(now).unwrap();
    if hour - now < time::Duration::seconds(10) {
        let wait = hour - now + time::Duration::seconds(2);
        tokio::time::sleep(Duration::try_from(wait).unwrap()).await;
    }
    let before = OffsetDateTime::now_utc();
    let mut handlers: HashMap<&'static str, Arc<dyn JobHandler>> = HashMap::new();
    handlers.insert(CLEANUP_KIND, Arc::new(CleanupHandler));
    let pool = WorkerPool::new(app.clone(), handlers, 4);
    let token = CancellationToken::new();
    let run = tokio::spawn(pool.run(token.clone()));
    // Up to 5 s, as `wait_for`.
    let mut found = None;
    for _ in 0..100 {
        let keys = keys_between(before, OffsetDateTime::now_utc());
        for key in &keys {
            if let Some(job) = job_with_key(&app, key).await {
                found = Some((key.clone(), job));
            }
        }
        if found.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (key, job) = found.expect("the pool queued the clean-up");
    assert_eq!(job.kind, CLEANUP_KIND);
    assert_eq!(job.status, JobStatus::Queued);
    assert_eq!(job.attempts, 0);
    assert_eq!(cleanup_key(job.run_at), key);
    assert_eq!(
        Some(job.run_at),
        next_cleanup_hour(job.run_at - time::Duration::seconds(1))
    );
    token.cancel();
    run.await.unwrap();

    // Without the handler: none, also once the pool has claimed and run a
    // probe job of its own kind.
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let before = OffsetDateTime::now_utc();
    let (token, run) = start(&app, Behaviour::Ok);
    let probe = enqueue(&app, "test").await;
    wait_for(&app, probe, |j| j.status == JobStatus::Done).await;
    for key in keys_between(before, OffsetDateTime::now_utc()) {
        assert!(job_with_key(&app, &key).await.is_none(), "{key}");
    }
    token.cancel();
    run.await.unwrap();
}

/// Whether the login session `hash` exists, expired or not: probed by
/// deleting it in a transaction that is rolled back.
async fn session_exists(app: &App, hash: [u8; 32]) -> bool {
    let mut tx = app.store.begin().await.unwrap();
    let found = tx.delete_login_session(hash).await.unwrap();
    tx.rollback().await.unwrap();
    found
}

#[tokio::test]
async fn cleanup_job_deletes_expired() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let now = OffsetDateTime::now_utc();
    let user = User {
        id: UserId::new(),
        email: "ada@example.test".to_owned(),
        name: "Ada Lovelace".to_owned(),
        password_hash: None,
        status: UserStatus::Active,
        created_at: now,
    };
    let (expired, live) = ([1u8; 32], [2u8; 32]);
    let mut tx = app.store.begin().await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    for (hash, expires_at) in [
        (expired, now - time::Duration::hours(1)),
        (live, now + time::Duration::hours(1)),
    ] {
        tx.insert_login_session(&LoginSession {
            session_hash: hash,
            user_id: user.id,
            created_at: now - time::Duration::hours(2),
            expires_at,
            totp_passed: false,
            totp_failures: 0,
        })
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    assert!(session_exists(&app, expired).await);
    assert!(session_exists(&app, live).await);

    // The job, due now, run by a pool with the clean-up handler.
    let id = enqueue(&app, CLEANUP_KIND).await;
    let mut handlers: HashMap<&'static str, Arc<dyn JobHandler>> = HashMap::new();
    handlers.insert(CLEANUP_KIND, Arc::new(CleanupHandler));
    let pool = WorkerPool::new(app.clone(), handlers, 4);
    let token = CancellationToken::new();
    let run = tokio::spawn(pool.run(token.clone()));
    let job = wait_for(&app, id, |j| j.status == JobStatus::Done).await;
    assert_eq!(job.attempts, 1);
    token.cancel();
    run.await.unwrap();

    assert!(!session_exists(&app, expired).await);
    assert!(session_exists(&app, live).await);
}

// ------------------------------------- the purge and the blob sweep

/// 2026-12-`day` at midnight UTC.
fn midnight(day: u8) -> OffsetDateTime {
    Date::from_calendar_date(2026, Month::December, day)
        .unwrap()
        .midnight()
        .assume_utc()
}

/// The sweep deletes what this database does not know, so it runs only where
/// the operator asked for it.
#[test]
fn sweep_is_off_by_default() {
    let mut api = signxline_api::ApiConfig::default();
    let off = signxline::worker::handlers(&api);
    assert!(!off.contains_key(SWEEP_KIND));
    assert!(off.contains_key(PURGE_KIND) && off.contains_key(CLEANUP_KIND));
    api.sweep_orphans = true;
    assert!(signxline::worker::handlers(&api).contains_key(SWEEP_KIND));
}

#[tokio::test]
async fn sweep_enqueued_once_per_day() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let store = &*app.store;

    assert_eq!(next_sweep_day(utc(0, 0, 0)), Some(midnight(17)));
    assert_eq!(next_sweep_day(utc(23, 59, 59)), Some(midnight(17)));

    // Two workers on the same day: one job, for the next midnight.
    let first = enqueue_sweep(store, utc(0, 0, 0)).await.unwrap();
    let later = enqueue_sweep(store, utc(23, 59, 59)).await.unwrap();
    assert_eq!(first, later);
    let job = store.get_job(first).await.unwrap().unwrap();
    assert_eq!(job.kind, SWEEP_KIND);
    assert_eq!(job.status, JobStatus::Queued);
    assert_eq!(job.run_at, midnight(17));
    assert_eq!(job.payload, serde_json::json!({}));
    assert_eq!(job.attempts, 0);

    // The dedupe key names that day.
    let mut tx = store.begin().await.unwrap();
    let same = tx
        .enqueue_job(NewJob {
            kind: SWEEP_KIND.to_owned(),
            dedupe_key: Some("blobs.sweep:2026-12-17".to_owned()),
            ..NewJob::default()
        })
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(same, first);

    // The next day: a second job.
    let next = enqueue_sweep(store, midnight(17)).await.unwrap();
    assert_ne!(next, first);
    let job = store.get_job(next).await.unwrap().unwrap();
    assert_eq!((job.kind.as_str(), job.run_at), (SWEEP_KIND, midnight(18)));
}

/// A time in whole milliseconds, as the stores keep it.
fn whole_millis(t: OffsetDateTime) -> OffsetDateTime {
    t.replace_nanosecond(u32::from(t.millisecond()) * 1_000_000)
        .unwrap()
}

#[tokio::test]
async fn pool_runs_purge_and_sweep() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let now = whole_millis(OffsetDateTime::now_utc());
    let account = Account {
        id: AccountId::new(),
        name: "Account".to_owned(),
        wrapped_key: app.keys.new_account_key().1,
        settings: serde_json::json!({}),
        created_at: now,
    };
    let user = User {
        id: UserId::new(),
        email: "sender@example.test".to_owned(),
        name: "Sender".to_owned(),
        password_hash: None,
        status: UserStatus::Active,
        created_at: now,
    };
    let viewer = Viewer::new(user.id, false);
    let content = b"%PDF-1.7\nthrowaway".to_vec();

    // A draft deleted a day more than the retention ago, with a document.
    let meta = app
        .blobs
        .put(&account, "application/pdf", &content)
        .await
        .unwrap();
    let retention = signxline_api::jobs::draft_retention(&app.config.api);
    let deleted_at = now - time::Duration::try_from(retention).unwrap() - time::Duration::days(1);
    let envelope = EnvelopeRow {
        kind: signxline_store::EnvelopeKind::Envelope,
        id: EnvelopeId::new(),
        account_id: account.id,
        sender_user_id: user.id,
        status: EnvelopeStatus::Created,
        version: 1,
        folder: Folder::RecycleBin,
        deleted_at: Some(deleted_at),
        created_at: deleted_at,
        sent_at: None,
        delivered_at: None,
        completed_at: None,
        declined_at: None,
        voided_at: None,
        last_status_at: deleted_at,
        email_subject: String::new(),
        email_blurb: String::new(),
        current_routing_order: None,
        voided_reason: None,
        brand: None,
        brand_locked: false,
        purge_state: "unpurged".to_owned(),
        transform_pdf_fields: false,
    };
    let mut tx = app.store.begin().await.unwrap();
    tx.upsert_account(&account).await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    tx.upsert_membership(&Membership {
        user_id: user.id,
        account_id: account.id,
        is_default: true,
        profile: Builtin::Sender.into(),
        status: signxline_store::MemberStatus::Active,
        added_at: None,
        closed_at: None,
    })
    .await
    .unwrap();
    tx.insert_envelope(account.id, &envelope).await.unwrap();
    tx.insert_blob_meta(&meta).await.unwrap();
    let document = DocumentRow {
        envelope_id: envelope.id,
        document_id: 1,
        order: 1,
        name: "doc1.pdf".to_owned(),
        file_extension: "pdf".to_owned(),
        blob_id: meta.id,
        size: meta.size,
        sha256: meta.sha256,
        source: None,
        reflow: None,
    };
    assert!(
        tx.insert_document(
            account.id,
            &viewer,
            envelope.id,
            &document,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    let purge_id = tx
        .enqueue_job(NewJob {
            kind: PURGE_KIND.to_owned(),
            payload: serde_json::json!({
                "accountId": account.id.to_string(),
                "envelopeId": envelope.id.to_string(),
                "deletedAt": deleted_at.format(&Rfc3339).unwrap(),
            }),
            ..NewJob::default()
        })
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let document_object = dir.path().join("blobs").join(&meta.storage_key);
    assert!(document_object.exists());

    // An object with no `blob` row, two days old.
    let orphan = app
        .blobs
        .put(&account, "application/pdf", &content)
        .await
        .unwrap();
    let orphan_object = dir.path().join("blobs").join(&orphan.storage_key);
    std::fs::File::options()
        .write(true)
        .open(&orphan_object)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(2 * 86_400))
        .unwrap();
    let sweep_id = enqueue(&app, SWEEP_KIND).await;

    let mut handlers: HashMap<&'static str, Arc<dyn JobHandler>> = HashMap::new();
    handlers.insert(PURGE_KIND, Arc::new(PurgeHandler));
    handlers.insert(SWEEP_KIND, Arc::new(SweepHandler));
    let pool = WorkerPool::new(app.clone(), handlers, 4);
    let token = CancellationToken::new();
    let run = tokio::spawn(pool.run(token.clone()));
    let purged = wait_for(&app, purge_id, |j| j.status == JobStatus::Done).await;
    let swept = wait_for(&app, sweep_id, |j| j.status == JobStatus::Done).await;
    assert_eq!((purged.attempts, swept.attempts), (1, 1));
    token.cancel();
    run.await.unwrap();

    let mut tx = app.store.begin().await.unwrap();
    let left = tx
        .get_envelope(
            account.id,
            envelope.id,
            &viewer,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    let blob_row = tx.get_blob_meta(account.id, meta.id).await.unwrap();
    tx.rollback().await.unwrap();
    assert!(left.is_none());
    assert!(blob_row.is_none());
    assert!(!document_object.exists());
    assert!(!orphan_object.exists());
}

/// An account and its one user, a sender.
async fn account(app: &App) -> (Account, User) {
    let now = whole_millis(OffsetDateTime::now_utc());
    let account = Account {
        id: AccountId::new(),
        name: "Account".to_owned(),
        wrapped_key: app.keys.new_account_key().1,
        settings: serde_json::json!({}),
        created_at: now,
    };
    let user = User {
        id: UserId::new(),
        email: format!("{}@example.test", UserId::new()),
        name: "Sender".to_owned(),
        password_hash: None,
        status: UserStatus::Active,
        created_at: now,
    };
    let mut tx = app.store.begin().await.unwrap();
    tx.upsert_account(&account).await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    tx.upsert_membership(&Membership {
        user_id: user.id,
        account_id: account.id,
        is_default: true,
        profile: Builtin::Sender.into(),
        status: signxline_store::MemberStatus::Active,
        added_at: None,
        closed_at: None,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    (account, user)
}

/// A draft of `account` with one valid document, and its prepare job as a
/// create enqueues it.
async fn draft((account, user): &(Account, User), app: &App) -> (EnvelopeId, JobId) {
    let now = whole_millis(OffsetDateTime::now_utc());
    let viewer = Viewer::new(user.id, false);
    let content = common::pdf_noting("prepared by the job");
    let meta = app
        .blobs
        .put(account, "application/pdf", &content)
        .await
        .unwrap();
    let envelope = EnvelopeRow {
        kind: signxline_store::EnvelopeKind::Envelope,
        id: EnvelopeId::new(),
        account_id: account.id,
        sender_user_id: user.id,
        status: EnvelopeStatus::Created,
        version: 1,
        folder: Folder::Draft,
        deleted_at: None,
        created_at: now,
        sent_at: None,
        delivered_at: None,
        completed_at: None,
        declined_at: None,
        voided_at: None,
        last_status_at: now,
        email_subject: String::new(),
        email_blurb: String::new(),
        current_routing_order: None,
        voided_reason: None,
        brand: None,
        brand_locked: false,
        purge_state: "unpurged".to_owned(),
        transform_pdf_fields: false,
    };
    let mut tx = app.store.begin().await.unwrap();
    tx.insert_envelope(account.id, &envelope).await.unwrap();
    tx.insert_blob_meta(&meta).await.unwrap();
    let document = DocumentRow {
        envelope_id: envelope.id,
        document_id: 1,
        order: 1,
        name: "doc1.pdf".to_owned(),
        file_extension: "pdf".to_owned(),
        blob_id: meta.id,
        size: meta.size,
        sha256: meta.sha256,
        source: None,
        reflow: None,
    };
    assert!(
        tx.insert_document(
            account.id,
            &viewer,
            envelope.id,
            &document,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    let job_id = tx
        .enqueue_job(NewJob {
            kind: PREPARE_KIND.to_owned(),
            payload: serde_json::json!({
                "accountId": account.id.to_string(),
                "envelopeId": envelope.id.to_string(),
                "senderUserId": user.id.to_string(),
                "version": 1,
            }),
            lane: Some(format!("prepare:{}", account.id)),
            ..NewJob::default()
        })
        .await
        .unwrap();
    tx.commit().await.unwrap();
    (envelope.id, job_id)
}

/// Waits until the job is done or was tried, up to five minutes: only there
/// to end a test that hangs.
async fn tried(app: &App, job: JobId) -> Job {
    for _ in 0..3000 {
        let job = app.store.get_job(job).await.unwrap().unwrap();
        if job.status == JobStatus::Done || job.last_error.is_some() {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the job was not tried");
}

/// Waits until a child has made the file `path`, up to five minutes: only
/// there to end a test that hangs.
#[cfg(target_os = "linux")]
async fn appears(path: &std::path::Path) {
    for _ in 0..3000 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no child was started");
}

/// An app whose render worker is a script that runs `line` first and then,
/// if it gets there, is the real one.
#[cfg(target_os = "linux")]
async fn app_with_worker(
    config: signxline::config::Config,
    dir: &std::path::Path,
    line: &str,
) -> Arc<App> {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("worker.sh");
    let text = format!("#!/bin/sh\n{line}\nexec '{}' \"$@\"\n", common::EXE);
    std::fs::write(&path, text).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut app = signxline::bootstrap(config, signxline::Boot::Migrate)
        .await
        .unwrap();
    common::set_render_for_tests(&mut app);
    app.render_exe = Some(path);
    Arc::new(app)
}

/// Runs the worker role until the token is cancelled.
fn serve_jobs(
    app: &Arc<App>,
    token: &CancellationToken,
) -> tokio::task::JoinHandle<anyhow::Result<()>> {
    tokio::spawn(signxline::server::serve(
        app.clone(),
        signxline::ServeRole::Worker,
        handlers(&app.config.api),
        token.clone(),
    ))
}

/// `serve` with the worker role runs the prepare job on the API's state
/// (Plan 1.4b Task 10): a queued draft is prepared by the real render pool,
/// which starts the `signxline` binary, under the build `test-build-1`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_runs_prepare_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let owner = account(&app).await;
    let (id, job_id) = draft(&owner, &app).await;
    let (account, user) = owner;
    let viewer = Viewer::new(user.id, false);
    let token = CancellationToken::new();
    let run = serve_jobs(&app, &token);
    let job = tried(&app, job_id).await;
    token.cancel();
    run.await.unwrap().unwrap();
    assert_eq!(job.status, JobStatus::Done, "{:?}", job.last_error);

    let mut tx = app.store.begin().await.unwrap();
    let preps = tx
        .document_preps(
            account.id,
            &viewer,
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    let pages = tx
        .pages(
            account.id,
            &viewer,
            id,
            1,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    let row = tx
        .get_envelope(
            account.id,
            id,
            &viewer,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(preps[0].prepared_build.as_deref(), Some(common::TEST_BUILD));
    assert_eq!(preps[0].page_count, Some(1));
    let sizes: Vec<(u32, f64, f64)> = pages.iter().map(|p| (p.page, p.width, p.height)).collect();
    assert_eq!(sizes, vec![(1, 612.0, 792.0)]);
    assert_eq!(row.version, 2);
    assert_eq!(row.status, EnvelopeStatus::Created);
}

/// A document that keeps its worker waiting to the wall limit fails with a
/// stored error, also when that limit is above `api.send_budget_secs`: the
/// job is not tried again and again.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_preparation_past_the_wall_limit_is_stored() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let mut config = common::config(dir.path());
    config.api.send_budget_secs = 1;
    config.render.prepare_wall_secs = 2;
    let app = app_with_worker(config, dir.path(), "exec /bin/sleep 600").await;
    let owner = account(&app).await;
    let (id, job_id) = draft(&owner, &app).await;
    let token = CancellationToken::new();
    let run = serve_jobs(&app, &token);
    // On a slow machine a start may take most of the two seconds; that is
    // the server's fault, and the job is then tried again.
    let mut job = tried(&app, job_id).await;
    let started = std::time::Instant::now();
    while job.status != JobStatus::Done && started.elapsed() < Duration::from_secs(300) {
        tokio::time::sleep(Duration::from_millis(100)).await;
        job = app.store.get_job(job_id).await.unwrap().unwrap();
    }
    token.cancel();
    run.await.unwrap().unwrap();
    assert_eq!(job.status, JobStatus::Done, "{:?}", job.last_error);
    let viewer = Viewer::new(owner.1.id, false);
    let mut tx = app.store.begin().await.unwrap();
    let prep = tx
        .envelope_prep(
            owner.0.id,
            &viewer,
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let error = prep.unwrap().preparation_error;
    assert_eq!(error, Some(("PDF_VALIDATION_FAILED".to_owned(), 1)));
}

/// `serve` claims no more prepare jobs than there are job slots, so none
/// uses up its time or an attempt while it waits for one.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepare_jobs_are_claimed_only_with_a_free_slot() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let mut config = common::config(dir.path());
    config.render.job_workers = 1;
    config.render.prepare_wall_secs = 600;
    // A child says that it started, then waits until `open` is there.
    let (first, open) = (dir.path().join("first"), dir.path().join("open"));
    let line = format!(
        ": > '{}'\nwhile ! [ -e '{}' ]; do /bin/sleep 0.1; done",
        first.display(),
        open.display()
    );
    let app = app_with_worker(config, dir.path(), &line).await;
    // An account each, so that no lane keeps them apart.
    let mut jobs = Vec::new();
    for _ in 0..4 {
        jobs.push(draft(&account(&app).await, &app).await.1);
    }
    let token = CancellationToken::new();
    let run = serve_jobs(&app, &token);
    appears(&first).await;
    // A worker pool claims for all its free workers at once, so a second
    // worker would have claimed a job before the first child started.
    let mut attempts = Vec::new();
    for id in &jobs {
        attempts.push(app.store.get_job(*id).await.unwrap().unwrap().attempts);
    }
    attempts.sort_unstable();
    assert_eq!(attempts, [0, 0, 0, 1]);
    std::fs::write(&open, "").unwrap();
    for id in jobs {
        let job = tried(&app, id).await;
        assert_eq!(job.status, JobStatus::Done, "{:?}", job.last_error);
        assert_eq!(job.attempts, 1);
    }
    token.cancel();
    run.await.unwrap().unwrap();
}

/// Slow preparations hold up neither the other jobs nor, where there are
/// two job slots, another account's drafts.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_preparations_hold_up_no_one_else() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let mut config = common::config(dir.path());
    config.render.job_workers = 2;
    config.render.prepare_wall_secs = 600;
    // A child stays until `open` is there, and says that it started.
    let (first, open) = (dir.path().join("first"), dir.path().join("open"));
    let line = format!(
        "[ -e '{}' ] || {{ : > '{}'; exec /bin/sleep 600; }}",
        open.display(),
        first.display()
    );
    let app = app_with_worker(config, dir.path(), &line).await;
    let slow = account(&app).await;
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(draft(&slow, &app).await.1);
    }
    let token = CancellationToken::new();
    let run = serve_jobs(&app, &token);
    appears(&first).await;
    std::fs::write(&open, "").unwrap();
    let (_, other) = draft(&account(&app).await, &app).await;
    let mut tx = app.store.begin().await.unwrap();
    let cleanup = NewJob {
        kind: CLEANUP_KIND.to_owned(),
        ..NewJob::default()
    };
    let cleanup = tx.enqueue_job(cleanup).await.unwrap();
    tx.commit().await.unwrap();
    for id in [other, cleanup] {
        let job = tried(&app, id).await;
        assert_eq!(job.status, JobStatus::Done, "{:?}", job.last_error);
    }
    // They did not wait for the slow ones to be given up: one of those runs
    // still, and the others have not been tried.
    let mut attempts = Vec::new();
    for id in held {
        let job = app.store.get_job(id).await.unwrap().unwrap();
        assert_eq!(job.last_error, None);
        attempts.push(job.attempts);
    }
    attempts.sort_unstable();
    assert_eq!(attempts, [0, 0, 0, 1]);
    // Not a shutdown: that would wait for the slow jobs.
    run.abort();
}
