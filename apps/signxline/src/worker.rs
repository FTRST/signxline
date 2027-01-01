//! The worker pool: claims jobs of the kinds it has handlers for, runs them
//! with a lease it renews, and records how each ended. A pool with the
//! handler for [`CLEANUP_KIND`] also enqueues that job once an hour; one with
//! the handler for [`SWEEP_KIND`] enqueues the blob sweep once a day; one
//! with those of Connect's own chores, [`REPAIR_KIND`] and
//! [`CONNECT_CLEANUP_KIND`], enqueues them every five minutes and once a day;
//! one with that of the seal's lists, [`SEAL_LISTS_KIND`], once an hour.
//!
//! Webhook messages have a pool of their own ([`connect_handlers`]): a few
//! receivers that hang must not keep the other jobs waiting. Nor each other:
//! one receiver gets at most half of its workers, rounded up. Mails have one
//! too ([`mail_handlers`]), for a mail server that hangs.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use signxline_api::entry;
use signxline_api::jobs::{self, JobFailure};
use signxline_api::timers;
use signxline_api::{ApiConfig, ApiError, ApiState};
use signxline_connect::{Client, ConnectConfig, DeliverError, Deliverer, Lease};
use signxline_core::JobId;
use signxline_mail::Mailer;
use signxline_signing::{SigningState, deliver};
use signxline_store::{CONNECT_DELIVER_KIND, DELIVER_MAIL_KIND, Job, NewJob, Store, StoreError};
use time::{OffsetDateTime, Time, UtcOffset};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use crate::App;
use crate::config::email_config;
use crate::seal::{SEAL_LISTS_KIND, SealListsHandler};
use crate::server::signing_state;

/// How often the workers look for what a dead one has left: access codes whose
/// check never came back, and mails whose job has failed. It is two reads by
/// index, so it needs no job.
const SETTLE_PERIOD: Duration = Duration::from_secs(60);

const POLL: Duration = Duration::from_millis(500);
const LEASE: Duration = Duration::from_secs(60);
const HEARTBEAT: Duration = Duration::from_secs(20);
const GRACE: Duration = Duration::from_secs(30);

/// The job kind of the hourly clean-up of expired OAuth and signing rows, and
/// of mails whose worker died.
pub const CLEANUP_KIND: &str = "oauth.cleanup";

/// How long after the start of each full UTC hour the pool enqueues the
/// clean-up of the hour after it.
const CLEANUP_DELAY: Duration = Duration::from_secs(60);

/// The job kinds of the purge of a deleted draft and of the daily blob sweep
/// (Plan 1.3 spec §8.3, §8.5).
pub use signxline_api::jobs::{PURGE_KIND, SWEEP_KIND};

/// The job kind of the preparation of a draft (Plan 1.4b spec §9.1).
pub use signxline_api::jobs::PREPARE_KIND;

/// How long after the start of each UTC day the pool enqueues the sweep of
/// the day after it.
const SWEEP_DELAY: Duration = Duration::from_secs(60);

/// The job kind that gives a job to each stream of webhook messages that has
/// lost its own (Plan 1.7 spec §7.6).
pub const REPAIR_KIND: &str = "connect.repair";

const REPAIR_PERIOD: Duration = Duration::from_secs(5 * 60);

const SEAL_LISTS_PERIOD: Duration = Duration::from_secs(60 * 60);

/// How many streams the repair takes in one transaction.
const REPAIR_CHUNK: u32 = 100;

/// The job kind that deletes the finished webhook messages older than
/// `connect.retention_days`.
pub const CONNECT_CLEANUP_KIND: &str = "connect.cleanup";

const CONNECT_CLEANUP_PERIOD: Duration = Duration::from_secs(86_400);

/// Runs one kind of job. Jobs run at least once, so handlers must be
/// idempotent.
#[async_trait]
pub trait JobHandler: Send + Sync {
    async fn run(&self, app: &App, job: &Job) -> Result<(), JobError>;

    /// Called once it is recorded that `job` has failed for good, by the worker
    /// that owned it. If that one dies first, nobody calls it.
    async fn failed(&self, _app: &App, _job: &Job) {}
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
    per_lane: u32,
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
            per_lane: u32::MAX,
            id: format!("worker-{}", uuid::Uuid::new_v4().simple()),
        }
    }

    /// Lets at most `per_lane` jobs of one lane run at once
    /// ([`Store::claim_jobs_shared`]).
    pub fn per_lane(self, per_lane: u32) -> WorkerPool {
        WorkerPool { per_lane, ..self }
    }

    /// Claims and runs jobs until `shutdown` is cancelled, then waits up to
    /// 30 s for the jobs in flight. Any still running after that are
    /// abandoned; their leases run out and another worker claims them.
    pub async fn run(self, shutdown: CancellationToken) {
        let kinds: Vec<&str> = self.handlers.keys().copied().collect();
        // Beside the loop, stopped by the same `shutdown`.
        let scheduler = self
            .handlers
            .contains_key(CLEANUP_KIND)
            .then(|| tokio::spawn(schedule_cleanup(self.app.store.clone(), shutdown.clone())));
        let sweeper = self
            .handlers
            .contains_key(SWEEP_KIND)
            .then(|| tokio::spawn(schedule_sweep(self.app.store.clone(), shutdown.clone())));
        let mut periodic = JoinSet::new();
        for (kind, period) in [
            (REPAIR_KIND, REPAIR_PERIOD),
            (timers::REPAIR_KIND, Duration::from_secs(60)),
            (CONNECT_CLEANUP_KIND, CONNECT_CLEANUP_PERIOD),
            (SEAL_LISTS_KIND, SEAL_LISTS_PERIOD),
            (jobs::RESCUE_KIND, Duration::from_secs(3600)),
        ] {
            if self.handlers.contains_key(kind) {
                let store = self.app.store.clone();
                periodic.spawn(schedule_periodic(store, kind, period, shutdown.clone()));
            }
        }
        if self.handlers.contains_key(CLEANUP_KIND) {
            periodic.spawn(watch_unsettled(self.app.clone(), shutdown.clone()));
        }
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
                    .claim_jobs_shared(&self.id, &kinds, free as u32, self.per_lane, LEASE)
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
        if let Some(scheduler) = scheduler {
            // It returns once `shutdown` is cancelled.
            let _ = scheduler.await;
        }
        if let Some(sweeper) = sweeper {
            // So does this one.
            let _ = sweeper.await;
        }
        // And these.
        while periodic.join_next().await.is_some() {}
    }
}

async fn settle_lost_codes(state: &SigningState) -> Result<(), ApiError> {
    let settled = entry::settle_lost_codes(&state.api).await?;
    if settled > 0 {
        tracing::warn!(settled, "recipients whose access code was never checked");
    }
    Ok(())
}

async fn settle_failed_mails(state: &SigningState, now: OffsetDateTime) -> Result<(), JobFailure> {
    let settled = deliver::settle_failed(state, now).await?;
    if settled > 0 {
        tracing::warn!(settled, "mails whose worker died are given up");
    }
    Ok(())
}

/// Runs [`entry::settle_lost_codes`] and [`deliver::settle_failed`] at once and
/// then each [`SETTLE_PERIOD`], until `shutdown` is cancelled: the sender should
/// hear of a locked recipient while the lock lasts, and of a mail that failed.
/// An error is logged and never stops the pool.
async fn watch_unsettled(app: Arc<App>, shutdown: CancellationToken) {
    let state = match signing_state(&app) {
        Ok(state) => state,
        // `serve` has refused to start on it already.
        Err(e) => {
            tracing::error!(error = %e, "nobody looks for lost access codes and mails");
            return;
        }
    };
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return,
            // Its errors are logged where they are made.
            _ = settle_lost_codes(&state) => {}
        }
        tokio::select! {
            () = shutdown.cancelled() => return,
            settled = settle_failed_mails(&state, OffsetDateTime::now_utc()) => {
                if let Err(JobFailure::Retry(e) | JobFailure::Permanent(e)) = settled {
                    tracing::warn!(error = %e, "looking for failed mails failed");
                }
            }
        }
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = tokio::time::sleep(SETTLE_PERIOD) => {}
        }
    }
}

/// Runs [`signxline_oauth::cleanup::run`], settles the lost access codes,
/// deletes the links, views and sessions of the signing that have expired and
/// the console's access rows older than `console.access_retention_days`, and
/// gives up the mails whose job has failed without saying so. A store error is
/// retried.
pub struct CleanupHandler;

#[async_trait]
impl JobHandler for CleanupHandler {
    async fn run(&self, app: &App, _job: &Job) -> Result<(), JobError> {
        let now = OffsetDateTime::now_utc();
        let deleted = signxline_oauth::cleanup::run(&*app.store, now)
            .await
            .map_err(|e| JobError::Retry(e.to_string()))?;
        tracing::info!(deleted, "expired OAuth rows deleted");
        let state = signing_state(app).map_err(|e| JobError::Permanent(e.to_string()))?;
        // First, since a session stays as long as it has an open attempt.
        settle_lost_codes(&state)
            .await
            .map_err(|e| JobError::Retry(e.to_string()))?;
        let mut tx = app.store.begin().await.map_err(store_error)?;
        let deleted = tx.delete_expired_signing(now).await.map_err(store_error)?;
        tx.commit().await.map_err(store_error)?;
        tracing::info!(deleted, "expired signing rows deleted");
        let kept = time::Duration::days(app.config.console.access_retention_days.into());
        let mut tx = app.store.begin().await.map_err(store_error)?;
        let deleted = tx.delete_console_access(now - kept).await;
        let deleted = deleted.map_err(store_error)?;
        tx.commit().await.map_err(store_error)?;
        tracing::info!(deleted, "old console access rows deleted");
        settle_failed_mails(&state, now).await.map_err(job_error)
    }
}

/// Runs [`signxline_api::jobs::purge`] on the job's payload with the
/// retention of `api.draft_retention_days`: purges a deleted draft once it is
/// due.
pub struct PurgeHandler;

#[async_trait]
impl JobHandler for PurgeHandler {
    async fn run(&self, app: &App, job: &Job) -> Result<(), JobError> {
        let retention = jobs::draft_retention(&app.config.api);
        jobs::purge(
            &*app.store,
            &app.blobs,
            &job.payload,
            retention,
            OffsetDateTime::now_utc(),
        )
        .await
        .map_err(job_error)
    }
}

/// Runs [`signxline_api::jobs::prepare_job`] on the job's payload: prepares
/// a draft's documents ahead of its send (Plan 1.4b spec §9.1). It needs the
/// API's state (its preparer, blob store and build), so `serve` makes it,
/// with the state the API runs on ([`handlers`] has no state).
pub struct PrepareHandler {
    pub state: Arc<ApiState>,
}

#[async_trait]
impl JobHandler for PrepareHandler {
    async fn run(&self, _app: &App, job: &Job) -> Result<(), JobError> {
        jobs::prepare_job(&self.state, &job.payload)
            .await
            .map_err(job_error)
    }
}

/// Runs [`signxline_api::jobs::sweep`]: deletes the blob objects older than a
/// day that have no `blob` row.
pub struct SweepHandler;

#[async_trait]
impl JobHandler for SweepHandler {
    async fn run(&self, app: &App, _job: &Job) -> Result<(), JobError> {
        jobs::sweep(&*app.store, &app.blobs, OffsetDateTime::now_utc())
            .await
            .map_err(job_error)
    }
}

/// Sends webhook messages ([`Deliverer::deliver`]) and counts how they ended.
struct DeliverHandler(Deliverer);

#[async_trait]
impl JobHandler for DeliverHandler {
    async fn run(&self, app: &App, job: &Job) -> Result<(), JobError> {
        let lease = Lease {
            job: job.id,
            token: job.lease.as_deref().unwrap_or_default(),
        };
        let ended = self
            .0
            .deliver(&*app.store, &app.blobs, &app.keys, &job.payload, lease)
            .await;
        let result = match &ended {
            Ok(Some(status)) => status.as_str(),
            Ok(None) => return Ok(()),
            Err(DeliverError::Retry(_)) => "retried",
            Err(DeliverError::BadPayload) => {
                let error = "the delivery job's payload is not valid";
                return Err(JobError::Permanent(error.to_owned()));
            }
            Err(DeliverError::LeaseLost) => {
                return Err(JobError::Retry("the lease ran out".to_owned()));
            }
        };
        metrics::counter!("signxline_connect_deliveries_total", "result" => result).increment(1);
        match ended {
            Err(DeliverError::Retry(error)) => Err(JobError::Retry(error)),
            _ => Ok(()),
        }
    }
}

/// Sends the mails of envelopes ([`deliver::run`]).
struct MailHandler {
    state: SigningState,
    mailer: Arc<dyn Mailer>,
}

pub(crate) fn activation_link(
    app: &App,
    token: &signxline_core::Secret,
) -> Option<signxline_core::Secret> {
    if let Some(url) = &app.config.oauth_url {
        return Some(signxline_core::Secret(format!(
            "{url}oauth/activate#{}",
            token.expose()
        )));
    }
    let host = app.config.hosts.oauth.first()?;
    let dev = crate::config::dev_http(&app.config);
    let scheme = if dev { "http" } else { "https" };
    let port = match app.config.server.listen.port() {
        n if dev && n != 80 && n != 0 => format!(":{n}"),
        _ => String::new(),
    };
    Some(signxline_core::Secret(format!(
        "{scheme}://{host}{port}/oauth/activate#{}",
        token.expose()
    )))
}

use signxline_oauth::signup;
impl MailHandler {
    async fn signup(&self, app: &App, job: &Job) -> Result<(), JobError> {
        use signxline_oauth::{Clock, SystemClock, random};
        if !app.config.signup.enabled {
            return Ok(());
        }
        let (email, token) = signup::read_job(&app.keys, &job.kind, &job.payload)
            .ok_or_else(|| JobError::Permanent("Invalid sign-up job".into()))?;
        let retry = |_: StoreError| JobError::Retry("Cannot read sign-up".into());
        let now = SystemClock.now();
        if job.kind == signup::REQUEST {
            return signup::prepare(&*app.store, &app.keys, &app.config.signup, &email, now)
                .await
                .map_err(retry);
        }
        let url = app
            .config
            .oauth_url
            .as_ref()
            .ok_or_else(|| JobError::Permanent("Missing oauth_url".into()))?;
        let mut tx = app.store.begin().await.map_err(retry)?;
        let user = tx.find_user_by_email(&email).await.map_err(retry)?;
        let link = if let Some(token) = &token {
            if user.is_some()
                || !tx
                    .signup(random::hash(token.expose()))
                    .await
                    .map_err(retry)?
                    .is_some_and(|row| {
                        row.used_at.is_none() && row.expires_at > now && row.email == email
                    })
            {
                return Ok(());
            }
            format!("{url}oauth/signup/finish#{}", token.expose())
        } else {
            if !user.is_some_and(|u| u.status == signxline_store::UserStatus::Active) {
                return Ok(());
            }
            format!("{url}console/login")
        };
        tx.rollback().await.map_err(retry)?;
        let message = signxline_mail::signup(
            &email,
            &link,
            token.is_none(),
            self.mailer.message_id(job.id.0),
        );
        self.mailer.send(&message).await.map_err(|e| match e {
            signxline_mail::MailError::Retry(_) => {
                JobError::Retry("Sign-up delivery failed".into())
            }
            _ => JobError::Permanent("Sign-up delivery failed".into()),
        })
    }

    async fn invite(&self, app: &App, job: &Job) -> Result<(), JobError> {
        use signxline_oauth::{Clock, SystemClock, activate, random};
        let nonce = job.payload["nonce"]
            .as_str()
            .ok_or_else(|| JobError::Permanent("Missing invitation nonce".into()))?;
        let token = activate::token(&app.keys, nonce);
        let retry = |_: StoreError| JobError::Retry("Could not read the invitation".into());
        let mut tx = app.store.begin().await.map_err(retry)?;
        let Some(invite) = tx
            .invitation(random::hash(token.expose()))
            .await
            .map_err(retry)?
        else {
            return Ok(());
        };
        if invite.expires <= SystemClock.now() {
            return Ok(());
        }
        let Some(account) = tx.get_account(invite.account).await.map_err(retry)? else {
            return Ok(());
        };
        if tx
            .suspension(invite.account)
            .await
            .map_err(retry)?
            .is_some_and(|s| s.level == signxline_store::SuspensionLevel::All)
        {
            return Err(JobError::Permanent("account suspended".into()));
        }
        tx.rollback().await.map_err(retry)?;
        let link = activation_link(app, &token)
            .ok_or_else(|| JobError::Permanent("No OAuth host".into()))?;
        let message = signxline_mail::activation(
            &invite.email,
            &invite.name,
            &account.name,
            link.expose(),
            self.mailer.message_id(job.id.0),
        );
        self.mailer.send(&message).await.map_err(|e| match e {
            signxline_mail::MailError::Retry(_) => {
                JobError::Retry("Invitation delivery failed".into())
            }
            _ => JobError::Permanent("Invitation delivery failed".into()),
        })
    }
}
#[async_trait]
impl JobHandler for MailHandler {
    async fn run(&self, app: &App, job: &Job) -> Result<(), JobError> {
        if matches!(job.kind.as_str(), entry::phone::SEND | entry::phone::EXPIRE) {
            return entry::phone::run(&self.state.api, job)
                .await
                .map_err(job_error);
        }
        if matches!(job.kind.as_str(), signup::REQUEST | signup::MAIL) {
            return self.signup(app, job).await;
        }
        if job.kind == signxline_store::INVITATION_KIND {
            return self.invite(app, job).await;
        } else if job.kind == signxline_store::AUTHORIZATION_KIND {
            let bad = || JobError::Permanent("Invalid authorization job".into());
            let account = job.payload["account"]
                .as_str()
                .ok_or_else(bad)?
                .parse()
                .map_err(|_| bad())?;
            let filter = signxline_store::AuthorizationQuery {
                user: job.payload["principal"].as_str().ok_or_else(bad)?.into(),
                id: Some(job.payload["id"].as_str().ok_or_else(bad)?.into()),
                count: 1,
                ..Default::default()
            };
            let mut tx = app.store.begin().await.map_err(store_error)?;
            let Some(row) = tx
                .authorizations(account, &filter)
                .await
                .map_err(store_error)?
                .1
                .pop()
            else {
                return Ok(());
            };
            let mut users = vec![];
            for id in [row.agent, row.principal] {
                let Some(id) = tx
                    .resolve_user(account, id.parse().map_err(|_| bad())?)
                    .await
                    .map_err(store_error)?
                else {
                    return Ok(());
                };
                users.push(
                    tx.get_user(id)
                        .await
                        .map_err(store_error)?
                        .ok_or_else(bad)?,
                );
            }
            if tx
                .suspension(account)
                .await
                .map_err(store_error)?
                .is_some_and(|s| s.level == signxline_store::SuspensionLevel::All)
            {
                return Err(JobError::Permanent("account suspended".into()));
            }
            tx.rollback().await.map_err(store_error)?;
            let message = signxline_mail::authorization(
                &users[0].email,
                &users[0].name,
                &users[1].name,
                self.mailer.message_id(job.id.0),
            );
            return self.mailer.send(&message).await.map_err(|e| match e {
                signxline_mail::MailError::Retry(_) => {
                    JobError::Retry("Authorization delivery failed".into())
                }
                _ => JobError::Permanent("Authorization delivery failed".into()),
            });
        }
        deliver::run(&self.state, &*self.mailer, job, OffsetDateTime::now_utc())
            .await
            .map_err(job_error)
    }

    async fn failed(&self, _app: &App, job: &Job) {
        if job.kind == entry::phone::SEND {
            if let Ok(session) = serde_json::from_value(job.payload.clone())
                && entry::phone::settle(&self.state.api, job.id.0, session)
                    .await
                    .is_err()
            {
                tracing::warn!("a phone send stays unsettled");
            }
            return;
        }
        if job.kind == entry::phone::EXPIRE
            || matches!(job.kind.as_str(), signup::REQUEST | signup::MAIL)
            || job.kind == signxline_store::INVITATION_KIND
            || job.kind == signxline_store::AUTHORIZATION_KIND
        {
            return;
        }
        let settled = deliver::settle(&self.state, job, OffsetDateTime::now_utc()).await;
        if let Err(JobFailure::Retry(e) | JobFailure::Permanent(e)) = settled {
            // `watch_unsettled` finds it.
            tracing::warn!(error = %e, "a mail that failed could not be recorded");
        }
    }
}

/// Runs `repair_streams` until nothing is left to repair.
pub struct RepairHandler;

#[async_trait]
impl JobHandler for RepairHandler {
    async fn run(&self, app: &App, _job: &Job) -> Result<(), JobError> {
        let mut repaired = 0;
        loop {
            let mut tx = app.store.begin().await.map_err(store_error)?;
            let n = tx.repair_streams(REPAIR_CHUNK).await.map_err(store_error)?;
            tx.commit().await.map_err(store_error)?;
            repaired += n;
            if n == 0 {
                break;
            }
        }
        if repaired > 0 {
            tracing::warn!(repaired, "Connect messages without a job got a new one");
        }
        Ok(())
    }
}

/// Deletes the webhook messages finished more than `connect.retention_days`
/// ago.
pub struct ConnectCleanupHandler;

#[async_trait]
impl JobHandler for ConnectCleanupHandler {
    async fn run(&self, app: &App, _job: &Job) -> Result<(), JobError> {
        let kept = time::Duration::days(app.config.connect.retention_days.into());
        let before = OffsetDateTime::now_utc() - kept;
        let mut tx = app.store.begin().await.map_err(store_error)?;
        let deleted = tx.delete_finished_deliveries(before).await;
        let deleted = deleted.map_err(store_error)?;
        tx.commit().await.map_err(store_error)?;
        tracing::info!(deleted, "finished Connect messages deleted");
        Ok(())
    }
}

fn store_error(e: StoreError) -> JobError {
    JobError::Retry(format!("store: {e}"))
}

/// The handlers of `serve`'s last pool, of `connect.workers` workers: it
/// sends webhook messages and does nothing else.
pub fn connect_handlers(
    config: &ConnectConfig,
) -> anyhow::Result<HashMap<&'static str, Arc<dyn JobHandler>>> {
    let deliverer = Deliverer::new(Client::new(config)?, config);
    let handler: Arc<dyn JobHandler> = Arc::new(DeliverHandler(deliverer));
    Ok(HashMap::from([(CONNECT_DELIVER_KIND, handler)]))
}

/// The handlers of `serve`'s third pool: it sends mails and does nothing else.
/// The `log` driver makes its folder here.
pub fn mail_handlers(app: &App) -> anyhow::Result<HashMap<&'static str, Arc<dyn JobHandler>>> {
    let handler: Arc<dyn JobHandler> = Arc::new(MailHandler {
        state: signing_state(app)?,
        mailer: signxline_mail::mailer(&email_config(&app.config)?)?,
    });
    Ok(HashMap::from([
        (entry::phone::SEND, handler.clone()),
        (entry::phone::EXPIRE, handler.clone()),
        (DELIVER_MAIL_KIND, handler.clone()),
        (signxline_store::AUTHORIZATION_KIND, handler.clone()),
        (signup::REQUEST, handler.clone()),
        (signup::MAIL, handler.clone()),
        (signxline_store::INVITATION_KIND, handler),
    ]))
}

/// The handlers of `serve`'s first pool, all but [`connect_handlers`] and
/// [`mail_handlers`]. The sweep's is there only when `api.sweep_orphans` is on:
/// without a handler the pool neither enqueues the
/// sweep nor runs one enqueued before.
pub fn handlers(api: &ApiConfig) -> HashMap<&'static str, Arc<dyn JobHandler>> {
    let mut handlers: HashMap<&'static str, Arc<dyn JobHandler>> = HashMap::new();
    handlers.insert(CLEANUP_KIND, Arc::new(CleanupHandler));
    handlers.insert(PURGE_KIND, Arc::new(PurgeHandler));
    handlers.insert(jobs::UPLOAD_EXPIRY, Arc::new(UploadExpiry));
    handlers.insert(REPAIR_KIND, Arc::new(RepairHandler));
    handlers.insert(CONNECT_CLEANUP_KIND, Arc::new(ConnectCleanupHandler));
    handlers.insert(jobs::RESCUE_KIND, Arc::new(RescueHandler));
    handlers.insert(SEAL_LISTS_KIND, Arc::new(SealListsHandler));
    if api.sweep_orphans {
        handlers.insert(SWEEP_KIND, Arc::new(SweepHandler));
    }
    handlers
}

/// A job's failure as the pool records it.
fn job_error(failure: JobFailure) -> JobError {
    match failure {
        JobFailure::Retry(error) => JobError::Retry(error),
        JobFailure::Permanent(error) => JobError::Permanent(error),
    }
}

/// The start of the next full UTC hour after `now`: at 14:00:00 exactly,
/// 15:00:00. `None` past the end of the calendar.
pub fn next_cleanup_hour(now: OffsetDateTime) -> Option<OffsetDateTime> {
    let utc = now.to_offset(UtcOffset::UTC);
    let hour = Time::from_hms(utc.hour(), 0, 0).ok()?;
    utc.replace_time(hour).checked_add(time::Duration::hours(1))
}

/// The clean-up job's dedupe key for the run at `hour`:
/// `oauth.cleanup:<hour as RFC 3339 UTC>`, as `oauth.cleanup:2026-12-16T15:00:00Z`.
fn cleanup_dedupe_key(hour: OffsetDateTime) -> String {
    format!(
        "{CLEANUP_KIND}:{:04}-{:02}-{:02}T{:02}:00:00Z",
        hour.year(),
        u8::from(hour.month()),
        hour.day(),
        hour.hour()
    )
}

/// Enqueues the clean-up for the start of the next full UTC hour after
/// `now`, with an empty-object payload and the default attempts. Its dedupe
/// key names that hour, so that every worker may enqueue it: while one job
/// of that hour is queued or running, a second call returns that job's ID
/// and enqueues nothing.
pub async fn enqueue_cleanup(store: &dyn Store, now: OffsetDateTime) -> Result<JobId, StoreError> {
    let hour = next_cleanup_hour(now)
        .ok_or_else(|| StoreError::Db("the next clean-up hour is out of range".into()))?;
    let mut tx = store.begin().await?;
    let id = tx
        .enqueue_job(NewJob {
            kind: CLEANUP_KIND.to_owned(),
            payload: serde_json::json!({}),
            run_at: Some(hour),
            dedupe_key: Some(cleanup_dedupe_key(hour)),
            ..NewJob::default()
        })
        .await?;
    tx.commit().await?;
    Ok(id)
}

/// Enqueues the clean-up at once, then a minute after the start of each
/// full UTC hour, until `shutdown` is cancelled. An error is logged and
/// never stops the pool. Both the enqueue and the wait race `shutdown`, so
/// the task ends promptly once it is cancelled, also while an enqueue
/// hangs (its transaction is dropped, which rolls it back unless it had
/// committed already; either is harmless).
async fn schedule_cleanup(store: Arc<dyn Store>, shutdown: CancellationToken) {
    loop {
        let now = OffsetDateTime::now_utc();
        let enqueued = tokio::select! {
            () = shutdown.cancelled() => return,
            r = enqueue_cleanup(&*store, now) => r,
        };
        if let Err(e) = enqueued {
            tracing::warn!(error = %e, "enqueueing the OAuth clean-up failed");
        }
        let wait = next_cleanup_hour(now)
            .and_then(|hour| Duration::try_from(hour - now).ok())
            .map_or(Duration::from_secs(3600), |d| d + CLEANUP_DELAY);
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = tokio::time::sleep(wait) => {}
        }
    }
}

/// The start of the next UTC day after `now`: on 2026-12-20, at any time,
/// 2026-12-21T00:00:00Z. `None` past the end of the calendar.
pub fn next_sweep_day(now: OffsetDateTime) -> Option<OffsetDateTime> {
    let day = now.to_offset(UtcOffset::UTC).date().next_day()?;
    Some(day.midnight().assume_utc())
}

/// The sweep job's dedupe key for the run at `day`:
/// `blobs.sweep:<day as YYYY-MM-DD>`, as `blobs.sweep:2026-12-21`.
fn sweep_dedupe_key(day: OffsetDateTime) -> String {
    format!(
        "{SWEEP_KIND}:{:04}-{:02}-{:02}",
        day.year(),
        u8::from(day.month()),
        day.day()
    )
}

/// Enqueues the sweep for the start of the next UTC day after `now`, with an
/// empty-object payload and the default attempts. Its dedupe key names that
/// day, so that every worker may enqueue it: while one job of that day is
/// queued or running, a second call returns that job's ID and enqueues
/// nothing.
pub async fn enqueue_sweep(store: &dyn Store, now: OffsetDateTime) -> Result<JobId, StoreError> {
    let day = next_sweep_day(now)
        .ok_or_else(|| StoreError::Db("the next sweep day is out of range".into()))?;
    let mut tx = store.begin().await?;
    let id = tx
        .enqueue_job(NewJob {
            kind: SWEEP_KIND.to_owned(),
            payload: serde_json::json!({}),
            run_at: Some(day),
            dedupe_key: Some(sweep_dedupe_key(day)),
            ..NewJob::default()
        })
        .await?;
    tx.commit().await?;
    Ok(id)
}

/// Enqueues the sweep at once, then a minute after the start of each UTC
/// day, until `shutdown` is cancelled, as [`schedule_cleanup`] does the
/// clean-up. An error is logged and never stops the pool.
async fn schedule_sweep(store: Arc<dyn Store>, shutdown: CancellationToken) {
    loop {
        let now = OffsetDateTime::now_utc();
        let enqueued = tokio::select! {
            () = shutdown.cancelled() => return,
            r = enqueue_sweep(&*store, now) => r,
        };
        if let Err(e) = enqueued {
            tracing::warn!(error = %e, "enqueueing the blob sweep failed");
        }
        let wait = next_sweep_day(now)
            .and_then(|day| Duration::try_from(day - now).ok())
            .map_or(Duration::from_secs(86_400), |d| d + SWEEP_DELAY);
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = tokio::time::sleep(wait) => {}
        }
    }
}

/// The first whole `period` since the Unix epoch after `now`.
pub fn next_period(period: Duration, now: OffsetDateTime) -> Option<OffsetDateTime> {
    let period = i64::try_from(period.as_secs()).ok().filter(|p| *p > 0)?;
    let next = now.unix_timestamp().div_euclid(period) + 1;
    OffsetDateTime::from_unix_timestamp(next.checked_mul(period)?).ok()
}

/// Enqueues the job `kind` for the next `period`, with an empty-object
/// payload and the default attempts. Its dedupe key names that time, so that
/// every worker may enqueue it.
pub async fn enqueue_periodic(
    store: &dyn Store,
    kind: &'static str,
    period: Duration,
    now: OffsetDateTime,
) -> Result<JobId, StoreError> {
    let at = next_period(period, now)
        .ok_or_else(|| StoreError::Db(format!("the next {kind} is out of range")))?;
    let mut tx = store.begin().await?;
    let id = tx
        .enqueue_job(NewJob {
            kind: kind.to_owned(),
            payload: serde_json::json!({}),
            run_at: Some(at),
            dedupe_key: Some(format!("{kind}:{}", at.unix_timestamp())),
            ..NewJob::default()
        })
        .await?;
    tx.commit().await?;
    Ok(id)
}

/// Enqueues `kind` at once for the next `period`, then again a second into
/// each, until `shutdown` is cancelled, as [`schedule_cleanup`] does the
/// clean-up. An error is logged and never stops the pool.
async fn schedule_periodic(
    store: Arc<dyn Store>,
    kind: &'static str,
    period: Duration,
    shutdown: CancellationToken,
) {
    loop {
        let now = OffsetDateTime::now_utc();
        let enqueued = tokio::select! {
            () = shutdown.cancelled() => return,
            r = enqueue_periodic(&*store, kind, period, now) => r,
        };
        if let Err(e) = enqueued {
            tracing::warn!(error = %e, kind, "enqueueing a periodic job failed");
        }
        let wait = next_period(period, now)
            .and_then(|at| Duration::try_from(at - now).ok())
            .map_or(period, |d| d + Duration::from_secs(1));
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = tokio::time::sleep(wait) => {}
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
            if outcome == "failed" {
                handler.failed(&app, &job).await;
            }
        }
        Err(StoreError::LeaseLost) => {
            tracing::warn!(
                "the lease ran out before the job finished; its outcome was not recorded"
            );
        }
        Err(e) => tracing::error!(error = %e, "could not record the job's outcome"),
    }
}

struct RescueHandler;

#[async_trait]
impl JobHandler for RescueHandler {
    async fn run(&self, app: &App, _job: &Job) -> Result<(), JobError> {
        signxline_api::complete::rescue(&*app.store)
            .await
            .map_err(|e| JobError::Retry(e.to_string()))
    }
}

pub struct CompleteHandler {
    pub state: Arc<ApiState>,
}

#[async_trait]
impl signxline_api::complete::Sign for crate::seal::Seal {
    async fn sign(
        &self,
        key: &signxline_seal::SealIdentity,
        bytes: &mut [u8],
        space: &signxline_seal::Space,
    ) -> Result<(), signxline_seal::SealError> {
        self.sealer(key)?.seal(bytes, space).await
    }
}

#[async_trait]
impl JobHandler for CompleteHandler {
    async fn run(&self, app: &App, job: &Job) -> Result<(), JobError> {
        let id = serde_json::from_value(job.payload["envelopeId"].clone())
            .map_err(|_| JobError::Permanent("invalid envelope ID".into()))?;
        let seal = app.seal().map_err(|e| JobError::Retry(e.to_string()))?;
        let fonts = app.fonts().map_err(|e| JobError::Retry(e.to_string()))?;
        signxline_api::complete::complete(&self.state, id, &seal.keys, fonts, seal)
            .await
            .map_err(|e| JobError::Retry(format!("envelope {id}: {e:#}")))
    }
    async fn failed(&self, _app: &App, job: &Job) {
        if let Ok(id) = serde_json::from_value(job.payload["envelopeId"].clone()) {
            jobs::completion_stuck(id);
        }
    }
}

pub struct WorkflowHandler(pub Arc<ApiState>);

#[async_trait]
impl JobHandler for WorkflowHandler {
    async fn run(&self, _app: &App, job: &Job) -> Result<(), JobError> {
        if job.kind == timers::REPAIR_KIND {
            return timers::repair_due(&self.0, 100)
                .await
                .map(|_| ())
                .map_err(|e| JobError::Retry(e.to_string()));
        }
        let row = serde_json::from_value(job.payload.clone())
            .map_err(|_| JobError::Permanent("invalid workflow payload".into()))?;
        timers::run_due(&self.0, &row)
            .await
            .map_err(|e| JobError::Retry(format!("{e:?}")))
    }

    async fn failed(&self, _app: &App, job: &Job) {
        tracing::error!(kind=%job.kind,"workflow job exhausted retries");
    }
}

pub struct BulkHandler(pub Arc<ApiState>);

#[async_trait]
impl JobHandler for BulkHandler {
    async fn run(&self, _app: &App, job: &Job) -> Result<(), JobError> {
        jobs::bulk_job(&self.0, &job.payload, job.attempts >= job.max_attempts)
            .await
            .map_err(job_error)
    }
}

struct UploadExpiry;
#[async_trait]
impl JobHandler for UploadExpiry {
    async fn run(&self, app: &App, job: &Job) -> Result<(), JobError> {
        jobs::expire_upload(
            &*app.store,
            &app.blobs,
            &job.payload,
            OffsetDateTime::now_utc(),
        )
        .await
        .map_err(job_error)
    }
}
