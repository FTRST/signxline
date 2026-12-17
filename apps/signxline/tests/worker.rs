//! The worker pool: claims, runs, retries and graceful shutdown.

mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use signxline::App;
use signxline::worker::{
    CLEANUP_KIND, CleanupHandler, JobError, JobHandler, WorkerPool, enqueue_cleanup,
    next_cleanup_hour,
};
use signxline_core::{JobId, UserId};
use signxline_store::{Job, JobStatus, LoginSession, NewJob, User, UserStatus};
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
