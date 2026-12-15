//! The worker pool: claims, runs, retries and graceful shutdown.

mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use signxline::App;
use signxline::worker::{JobError, JobHandler, WorkerPool};
use signxline_core::JobId;
use signxline_store::{Job, JobStatus, NewJob};
use time::OffsetDateTime;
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
