//! The worker pool: claims jobs of the kinds it has handlers for, runs them
//! with a lease it renews, and records how each ended.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use signxline_store::{Job, StoreError};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use crate::App;

const POLL: Duration = Duration::from_millis(500);
const LEASE: Duration = Duration::from_secs(60);
const HEARTBEAT: Duration = Duration::from_secs(20);
const GRACE: Duration = Duration::from_secs(30);

/// Runs one kind of job. Jobs run at least once, so handlers must be
/// idempotent.
#[async_trait]
pub trait JobHandler: Send + Sync {
    async fn run(&self, app: &App, job: &Job) -> Result<(), JobError>;
}

#[derive(Debug)]
pub enum JobError {
    /// Try again after the backoff, unless this was the last attempt.
    Retry(String),
    /// Never try again.
    Permanent(String),
}

pub struct WorkerPool {
    app: Arc<App>,
    handlers: Arc<HashMap<&'static str, Arc<dyn JobHandler>>>,
    concurrency: usize,
    id: String,
}

impl WorkerPool {
    pub fn new(
        app: Arc<App>,
        handlers: HashMap<&'static str, Arc<dyn JobHandler>>,
        concurrency: usize,
    ) -> WorkerPool {
        WorkerPool {
            app,
            handlers: Arc::new(handlers),
            concurrency: concurrency.max(1),
            id: format!("worker-{}", uuid::Uuid::new_v4().simple()),
        }
    }

    /// Claims and runs jobs until `shutdown` is cancelled, then waits up to
    /// 30 s for the jobs in flight. Any still running after that are
    /// abandoned; their leases run out and another worker claims them.
    pub async fn run(self, shutdown: CancellationToken) {
        let kinds: Vec<&str> = self.handlers.keys().copied().collect();
        let mut running = JoinSet::new();
        loop {
            while running.try_join_next().is_some() {}
            if shutdown.is_cancelled() {
                break;
            }
            let free = self.concurrency - running.len();
            let mut claimed = 0;
            if free > 0 && !kinds.is_empty() {
                match self
                    .app
                    .store
                    .claim_jobs(&self.id, &kinds, free as u32, LEASE)
                    .await
                {
                    Ok(jobs) => {
                        for job in jobs {
                            claimed += 1;
                            let handler = self.handlers[job.kind.as_str()].clone();
                            let span = tracing::info_span!("job", job_id = %job.id, kind = %job.kind, attempt = job.attempts);
                            running.spawn(run_one(self.app.clone(), handler, job).instrument(span));
                        }
                    }
                    Err(e) => tracing::warn!(error = %e, "claiming jobs failed"),
                }
            }
            if claimed == 0 || claimed == free {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = tokio::time::sleep(POLL) => {}
                    Some(_) = running.join_next(), if !running.is_empty() => {}
                }
            }
        }
        let drained = tokio::time::timeout(GRACE, async {
            while running.join_next().await.is_some() {}
        })
        .await;
        if drained.is_err() {
            tracing::warn!(
                jobs = running.len(),
                "jobs still running after 30 s; abandoning them"
            );
            running.abort_all();
        }
    }
}

async fn run_one(app: Arc<App>, handler: Arc<dyn JobHandler>, job: Job) {
    let Some(lease) = job.lease.clone() else {
        tracing::error!("a claimed job came back without a lease");
        return;
    };
    // Renews the lease every 20 s, and ends only when the lease is lost.
    let heartbeat = async {
        loop {
            tokio::time::sleep(HEARTBEAT).await;
            match app.store.heartbeat(job.id, &lease, LEASE).await {
                Ok(()) => {}
                Err(StoreError::LeaseLost) => return,
                Err(e) => tracing::warn!(error = %e, "heartbeat failed"),
            }
        }
    };
    let result = tokio::select! {
        r = handler.run(&app, &job) => r,
        () = heartbeat => {
            // The job may already be running elsewhere: stop this run.
            tracing::warn!("the lease ran out; stopped this run of the job");
            return;
        }
    };
    let (outcome, recorded) = match result {
        Ok(()) => ("done", app.store.complete_job(job.id, &lease).await),
        Err(JobError::Retry(error)) => {
            let last = job.attempts >= job.max_attempts;
            let outcome = if last { "failed" } else { "retry" };
            tracing::warn!(error = %error, outcome, "job failed");
            (
                outcome,
                app.store.fail_job(job.id, &lease, &error, false).await,
            )
        }
        Err(JobError::Permanent(error)) => {
            tracing::warn!(error = %error, "job failed for good");
            (
                "failed",
                app.store.fail_job(job.id, &lease, &error, true).await,
            )
        }
    };
    match recorded {
        Ok(()) => {
            metrics::counter!("signxline_jobs_total", "kind" => job.kind.clone(), "outcome" => outcome)
                .increment(1);
        }
        Err(StoreError::LeaseLost) => {
            tracing::warn!(
                "the lease ran out before the job finished; its outcome was not recorded"
            );
        }
        Err(e) => tracing::error!(error = %e, "could not record the job's outcome"),
    }
}
