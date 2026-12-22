//! The purge of deleted drafts and the sweep of orphaned blob objects (Plan
//! 1.3 Task 10; spec §8.3, §8.5; D-0136): the job a move to the bin
//! enqueues, what the purge does with it when it is due, early, late or
//! stale, and what the sweep deletes.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration as StdDuration, SystemTime};

use axum::http::{Method, StatusCode};
use common::{CommitMode, Env, account_path, env, env_with, inline_doc, pdf, person, t0};
use serde_json::{Value, json};
use signxline_api::ApiConfig;
use signxline_api::jobs::{JobFailure, PURGE_KIND, draft_retention, purge, sweep};
use signxline_core::envelope::Folder;
use signxline_core::{AccountId, EnvelopeId, JobId};
use signxline_store::{Account, JobStatus, NewJob};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

const MOVE: &str = "Folders_PutFolderById";

// ----------------------------------------------------------------- helpers

/// A draft with a document and a signer.
fn draft() -> Value {
    json!({
        "emailSubject": "Subject",
        "documents": [inline_doc(1, &pdf(100))],
        "recipients": {"signers": [person(1, 1)]},
    })
}

/// Moves the envelope to `folder`, which must succeed.
async fn move_to(e: &Env, token: &str, folder: &str, id: EnvelopeId) {
    let path = account_path(e.a.id, &format!("/folders/{folder}"));
    let body = json!({"envelopeIds": [id.to_string()]});
    let (status, _, body) = e
        .call(MOVE, Method::PUT, &path, Some(token), Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// The purge jobs enqueued so far, in order.
fn purge_jobs(e: &Env) -> Vec<(JobId, NewJob)> {
    e.faults.enqueued(PURGE_KIND)
}

/// The payload a purge job of this deletion holds.
fn payload(e: &Env, id: EnvelopeId, deleted_at: OffsetDateTime) -> Value {
    json!({
        "accountId": e.a.id.to_string(),
        "envelopeId": id.to_string(),
        "deletedAt": deleted_at.format(&Rfc3339).unwrap(),
    })
}

/// Whether account A still has the envelope, read from the real store.
async fn exists(e: &Env, id: EnvelopeId) -> bool {
    let mut tx = e.store.begin().await.unwrap();
    let row = tx
        .get_envelope(e.a.id, id, &e.admin_viewer())
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    row.is_some()
}

/// Runs the purge job `job` at `now`, through the REST state's store.
async fn run_purge(
    e: &Env,
    job: &NewJob,
    retention: StdDuration,
    now: OffsetDateTime,
) -> Result<(), JobFailure> {
    purge(&*e.api.store, &e.api.blobs, &job.payload, retention, now).await
}

/// A file of the disk blobs, last modified `age` ago.
fn age(path: &Path, age: StdDuration) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - age).unwrap();
}

/// Two days: well over the sweep's one.
const TWO_DAYS: StdDuration = StdDuration::from_secs(2 * 86_400);

/// The path of a blob object of the disk store.
fn object(e: &Env, storage_key: &str) -> PathBuf {
    e.blob_dir.join(storage_key)
}

// ------------------------------------------------------------------- tests

#[tokio::test]
async fn purge_enqueued_with_retention() {
    let config = ApiConfig {
        draft_retention_days: 7,
        ..ApiConfig::default()
    };
    let e = env_with(config).await;
    assert_eq!(
        draft_retention(&e.api.config),
        StdDuration::from_secs(7 * 86_400)
    );
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &draft()).await;
    assert!(purge_jobs(&e).is_empty());

    move_to(&e, &token, "recyclebin", id).await;
    let jobs = purge_jobs(&e);
    assert_eq!(jobs.len(), 1);
    let (job_id, job) = &jobs[0];
    assert_eq!(job.run_at, Some(t0() + Duration::days(7)));
    assert_eq!(job.dedupe_key, None);
    assert_eq!(job.payload, payload(&e, id, t0()));
    // About a week of hourly retries, not the default 10.
    assert_eq!(job.max_attempts, 168);

    // The row the store keeps.
    let stored = e.store.get_job(*job_id).await.unwrap().unwrap();
    assert_eq!(stored.kind, PURGE_KIND);
    assert_eq!(stored.max_attempts, 168);
    assert_eq!(stored.status, JobStatus::Queued);
    assert_eq!(stored.run_at, t0() + Duration::days(7));
    assert_eq!(stored.payload, payload(&e, id, t0()));
    assert_eq!(stored.attempts, 0);
}

#[tokio::test]
async fn purge_job_deletes_rows_then_blobs() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &draft()).await;
    let blob = e.read_documents(id).await[0].blob_id;
    assert_eq!(e.blob_count(), 1);
    move_to(&e, &token, "recyclebin", id).await;
    let (_, job) = purge_jobs(&e).remove(0);
    let retention = draft_retention(&e.api.config);
    let due = t0() + Duration::days(30);

    // A commit that fails deletes no object: the rows go first.
    e.faults.set_commit(CommitMode::Fail);
    assert!(matches!(
        run_purge(&e, &job, retention, due).await,
        Err(JobFailure::Retry(_))
    ));
    e.faults.set_commit(CommitMode::Pass);
    assert!(exists(&e, id).await);
    assert!(e.read_blob_meta(blob).await.is_some());
    assert_eq!(e.blob_count(), 1);

    run_purge(&e, &job, retention, due).await.unwrap();
    assert!(!exists(&e, id).await);
    assert!(e.read_blob_meta(blob).await.is_none());
    assert_eq!(e.blob_count(), 0);

    // Run again: nothing left to do, and nothing enqueued.
    run_purge(&e, &job, retention, due).await.unwrap();
    assert_eq!(purge_jobs(&e).len(), 1);

    // A payload that does not parse is never tried again.
    let bad = NewJob {
        payload: json!({"envelopeId": id.to_string()}),
        ..job
    };
    assert!(matches!(
        run_purge(&e, &bad, retention, due).await,
        Err(JobFailure::Permanent(_))
    ));
}

#[tokio::test]
async fn purge_after_restore_is_no_op() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &draft()).await;
    move_to(&e, &token, "recyclebin", id).await;
    e.clock.advance(Duration::minutes(10));
    move_to(&e, &token, "sentitems", id).await;
    let (_, job) = purge_jobs(&e).remove(0);

    let retention = draft_retention(&e.api.config);
    run_purge(&e, &job, retention, t0() + Duration::days(30))
        .await
        .unwrap();
    assert!(exists(&e, id).await);
    let row = e.read_envelope(id).await;
    assert_eq!((row.folder, row.deleted_at), (Folder::Draft, None));
    assert_eq!(e.blob_count(), 1);
    assert_eq!(purge_jobs(&e).len(), 1);
}

#[tokio::test]
async fn raised_retention_requeues_purge() {
    let config = ApiConfig {
        draft_retention_days: 7,
        ..ApiConfig::default()
    };
    let e = env_with(config).await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &draft()).await;
    move_to(&e, &token, "recyclebin", id).await;
    let (_, job) = purge_jobs(&e).remove(0);

    // The retention was raised to ten days before the job ran on day seven.
    let raised = StdDuration::from_secs(10 * 86_400);
    run_purge(&e, &job, raised, t0() + Duration::days(7))
        .await
        .unwrap();
    assert!(exists(&e, id).await);
    assert_eq!(e.blob_count(), 1);
    let jobs = purge_jobs(&e);
    assert_eq!(jobs.len(), 2);
    let (again_id, again) = &jobs[1];
    assert_eq!(again.run_at, Some(t0() + Duration::days(10)));
    assert_eq!(again.dedupe_key, None);
    assert_eq!(again.max_attempts, 168);
    assert_eq!(again.payload, payload(&e, id, t0()));
    let stored = e.store.get_job(*again_id).await.unwrap().unwrap();
    assert_eq!(
        (stored.status, stored.run_at),
        (JobStatus::Queued, t0() + Duration::days(10))
    );

    // The new job, when it is due, purges.
    run_purge(&e, again, raised, t0() + Duration::days(10))
        .await
        .unwrap();
    assert!(!exists(&e, id).await);
    assert_eq!(e.blob_count(), 0);
    assert_eq!(purge_jobs(&e).len(), 2);
}

#[tokio::test]
async fn delete_restore_delete_two_jobs() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &draft()).await;
    move_to(&e, &token, "recyclebin", id).await;
    e.clock.advance(Duration::minutes(10));
    move_to(&e, &token, "sentitems", id).await;
    e.clock.advance(Duration::minutes(10));
    move_to(&e, &token, "recyclebin", id).await;

    let jobs = purge_jobs(&e);
    assert_eq!(jobs.len(), 2);
    let second_at = t0() + Duration::minutes(20);
    assert_eq!(jobs[0].1.payload, payload(&e, id, t0()));
    assert_eq!(jobs[1].1.payload, payload(&e, id, second_at));
    assert_eq!(jobs[1].1.run_at, Some(second_at + Duration::days(30)));
    assert_ne!(jobs[0].0, jobs[1].0);

    // The first job, at its time, does nothing: its deletion was undone.
    let retention = draft_retention(&e.api.config);
    run_purge(&e, &jobs[0].1, retention, t0() + Duration::days(30))
        .await
        .unwrap();
    assert!(exists(&e, id).await);
    assert_eq!(e.read_envelope(id).await.deleted_at, Some(second_at));
    assert_eq!(e.blob_count(), 1);
    assert_eq!(purge_jobs(&e).len(), 2);

    // The second purges.
    run_purge(&e, &jobs[1].1, retention, second_at + Duration::days(30))
        .await
        .unwrap();
    assert!(!exists(&e, id).await);
    assert_eq!(e.blob_count(), 0);
}

#[tokio::test]
async fn sweep_deletes_only_orphans() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &draft()).await;
    let document = e.read_documents(id).await.remove(0);
    let meta = e.read_blob_meta(document.blob_id).await.unwrap();
    let referenced = object(&e, &meta.storage_key);

    // Objects without a `blob` row, as a crash between the object and its
    // transaction leaves them.
    let old = e
        .api
        .blobs
        .put(&e.a, "application/pdf", &pdf(50))
        .await
        .unwrap();
    let fresh = e
        .api
        .blobs
        .put(&e.a, "application/pdf", &pdf(50))
        .await
        .unwrap();
    let old_orphan = object(&e, &old.storage_key);
    let fresh_orphan = object(&e, &fresh.storage_key);
    // The health check's own object.
    let health = e
        .blob_dir
        .join("_health")
        .join(EnvelopeId::new().to_string());
    std::fs::create_dir_all(health.parent().unwrap()).unwrap();
    std::fs::write(&health, b"ok").unwrap();

    for path in [&referenced, &old_orphan, &health] {
        age(path, TWO_DAYS);
    }
    // Just under a day: not yet.
    age(&fresh_orphan, StdDuration::from_secs(86_400 - 600));
    assert_eq!(e.blob_count(), 4);

    sweep(&*e.api.store, &e.api.blobs, OffsetDateTime::now_utc())
        .await
        .unwrap();
    assert!(!old_orphan.exists());
    assert!(fresh_orphan.exists());
    assert!(referenced.exists());
    assert!(health.exists());
    assert_eq!(e.blob_count(), 3);
    // The referenced document still reads.
    assert_eq!(e.read_content(&document).await, pdf(100));

    // Again: nothing more goes.
    sweep(&*e.api.store, &e.api.blobs, OffsetDateTime::now_utc())
        .await
        .unwrap();
    assert_eq!(e.blob_count(), 3);
}

/// Two instances share a blob store: the sweep of one leaves the objects of
/// the other's accounts, which have no row in its database.
#[tokio::test]
async fn sweep_leaves_objects_of_unknown_accounts() {
    let e = env().await;
    let other = Account {
        id: AccountId::new(),
        ..e.a.clone()
    };
    let content = pdf(50);
    let theirs = e
        .api
        .blobs
        .put(&other, "application/pdf", &content)
        .await
        .unwrap();
    let ours = e
        .api
        .blobs
        .put(&e.a, "application/pdf", &content)
        .await
        .unwrap();
    for meta in [&theirs, &ours] {
        age(&object(&e, &meta.storage_key), TWO_DAYS);
    }
    sweep(&*e.api.store, &e.api.blobs, OffsetDateTime::now_utc())
        .await
        .unwrap();
    assert!(object(&e, &theirs.storage_key).exists());
    assert!(!object(&e, &ours.storage_key).exists());
}
