//! The jobs of the recycle bin and of the blob store (spec §8.3, §8.5,
//! D-0136): the purge of a deleted draft and the daily sweep of orphaned
//! blob objects. The app's worker runs them (`apps/signxline`, `worker.rs`);
//! they live here because they need the `api` configuration and the job's
//! payload is made here, in the move's transaction.
//!
//! **Purge.** A move of a draft to the recycle bin enqueues one job
//! [`PURGE_KIND`] in the move's transaction ([`schedule_purge`]), with the
//! payload `{accountId, envelopeId, deletedAt}`, `run_at` at `deletedAt` plus
//! the retention, and no dedupe key: a delete, a restore and a delete again
//! enqueue a second job rather than colliding with the first (spec §8.5).
//! It may be tried [`PURGE_MAX_ATTEMPTS`] times, so that a store outage of
//! up to about a week does not leave a deleted draft that is never purged.
//! [`purge`] runs the store's `purge_draft`, whose one conditional `DELETE`
//! decides: it purges only a draft still in the bin, deleted at the payload's
//! time and due. It deletes the rows first, in one transaction, then the blob
//! objects. A crash between the two, or an object whose delete fails, leaves
//! objects that only the sweep removes, where it is on: once the rows are gone a retry would find
//! nothing to purge, so a failed object delete is logged and the job still
//! succeeds. An earlier job of a later deletion, and a job of a restored or
//! purged draft, do nothing. A job of the same deletion that is not due yet
//! (the retention was raised since) enqueues a new job at the new due time.
//!
//! **Sweep.** [`sweep`] deletes the objects of the form
//! `<accountId>/<blobId>` that are older than [`SWEEP_MIN_AGE`] and have no
//! `blob` row, and nothing else (spec §8.3). It runs only when
//! `api.sweep_orphans` is on, and it leaves the objects of every account this
//! database does not have, which are another instance's. A blob's object is written
//! before the transaction that adds its row, so the age must stay far longer
//! than any transaction; no transaction stays open for anything near a day.
//!
//! **Prepare.** A draft's create, and every caller's write of a draft that
//! leaves work unprepared (`write.rs`), enqueue [`PREPARE_KIND`] at the
//! envelope's new version in their own transaction ([`schedule_prepare`],
//! Plan 1.4b spec §9.2, reading 3). [`prepare_job`] runs it as the system,
//! reading the envelope as its sender (a `Viewer` that is no admin): it
//! ends at once, writing nothing, when the envelope is gone, no longer a
//! draft, in the recycle bin, of another version than the payload's,
//! blocked or holding a stored error. It converts inputs and prepares them within
//! [`PREPARE_BUDGET`], and writes the result at the payload's
//! version with a compare-and-set, audited as `Actor::System`. An error that
//! is the document's is stored instead, by a write at that version with
//! its own `prepare` event (`error_code`, `document_id`). A write that
//! loses ends the job: a newer job exists. A server fault (a store or blob
//! error, the worker unavailable or out of protocol) is tried again and
//! never stored; a budget run out is neither, unless the job was waiting for
//! a worker then, which is tried again. Neither write enqueues a job.
//!
//! The purge, the sweep and the preparation may run more than once and do
//! the same. A store error, a deadlock PostgreSQL broke included, is tried
//! again; a payload that does not parse never is. Their errors and log
//! lines carry IDs, codes and the blob store's error text at most, never
//! document bytes or a tab's value.

pub use crate::bulk::{KIND as BULK_KIND, bulk_job};
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use axum::body::Bytes;
use serde::Deserialize;
use serde_json::{Value, json};
use signxline_core::envelope::{EnvelopeStatus, Folder};
use signxline_core::tabs::TabSwitches;
use signxline_core::{AccountId, EnvelopeId, UserId};
use signxline_store::{BlobMeta, Blobs, NewJob, Purge, Store, StoreError, Tx};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::time::Instant;

use crate::config::ApiConfig;
use crate::envelopes::Gathered;
use crate::error::ApiError;
use crate::intake::PDF;
use crate::prepare::{
    PREPARE_ACTION, PrepareMode, WriteInput, build_work, check_complete, plan_write,
    put_working_copies,
};
use crate::render::{OutOfTime, run_until};
use crate::state::ApiState;
use crate::write::{Fresh, Retry, Target, WriteError, Writer, audit_effect, write_envelope};

/// The job kind of the purge of a deleted draft.
pub const PURGE_KIND: &str = "envelope.purge";

/// How many times a purge job may be tried. The store's backoff
/// (`signxline_store::backoff`) doubles from 5 s and stops at one hour, so
/// 168 attempts keep a purge trying through about a week of store outage;
/// the default of 10 gave up after about 1.4 hours and left a deleted draft
/// that is never purged.
pub const PURGE_MAX_ATTEMPTS: u32 = 168;

/// The job kind of the daily sweep of orphaned blob objects.
pub const SWEEP_KIND: &str = "blobs.sweep";

/// How old an object without a `blob` row must be before the sweep deletes
/// it (spec §8.3).
pub const SWEEP_MIN_AGE: time::Duration = time::Duration::days(1);

/// How many objects the sweep checks in one transaction.
const SWEEP_CHUNK: usize = 1000;

/// Seconds in a day of the retention.
const SECONDS_PER_DAY: u64 = 86_400;

/// Why a job did not finish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobFailure {
    /// Try again after the backoff, unless this was the last attempt.
    Retry(String),
    /// Never try again.
    Permanent(String),
}

/// How long a draft stays in the recycle bin: `api.draft_retention_days`
/// whole days.
pub fn draft_retention(config: &ApiConfig) -> Duration {
    Duration::from_secs(u64::from(config.draft_retention_days) * SECONDS_PER_DAY)
}

pub(crate) fn purge_at(
    deleted_at: OffsetDateTime,
    retention: Duration,
) -> Result<OffsetDateTime, StoreError> {
    time::Duration::try_from(retention)
        .ok()
        .and_then(|r| deleted_at.checked_add(r))
        .ok_or_else(|| StoreError::Db("the purge time is out of range".into()))
}

/// Enqueues in `tx` the purge of the draft `envelope` of `account`, moved to
/// the recycle bin at `deleted_at`: at `deleted_at` plus `retention`, with no
/// dedupe key (spec §8.5) and [`PURGE_MAX_ATTEMPTS`] attempts. The caller
/// runs it in the transaction that writes the deletion, so the job exists
/// exactly when the deletion does.
pub(crate) async fn schedule_purge(
    tx: &mut (dyn Tx + '_),
    account: AccountId,
    envelope: EnvelopeId,
    deleted_at: OffsetDateTime,
    retention: Duration,
) -> Result<(), StoreError> {
    let run_at = purge_at(deleted_at, retention)?;
    let deleted = deleted_at
        .format(&Rfc3339)
        .map_err(|_| StoreError::Db("the deletion time cannot be written".into()))?;
    tx.enqueue_job(NewJob {
        kind: PURGE_KIND.to_owned(),
        payload: json!({
            "accountId": account.to_string(),
            "envelopeId": envelope.to_string(),
            "deletedAt": deleted
        }),
        run_at: Some(run_at),
        max_attempts: PURGE_MAX_ATTEMPTS,
        dedupe_key: None,
        lane: None,
    })
    .await?;
    Ok(())
}

/// The job kind of the preparation of a draft (Plan 1.4b spec §9.2). Its
/// body and handler are Task 10's.
pub const PREPARE_KIND: &str = "prepare_envelope";

/// How long the prepare job may take for one draft. Each of its documents
/// ends at the worker's own limits, `render.prepare_wall_secs` (600 at most)
/// among them, with an error that is stored; this only keeps a draft of
/// very many slow documents from holding the slot. It is no send's budget:
/// a draft too slow for one is what the job is for. The job waits for no
/// slot, as `serve` runs as many of these jobs at once as there are slots.
pub const PREPARE_BUDGET: Duration = Duration::from_secs(15 * 60);

/// Enqueues in `tx` the preparation of the draft `envelope` of `account` at
/// `version`, the envelope's version once `tx` commits: the payload
/// `{accountId, envelopeId, senderUserId, version}`, so that the job writes
/// as the system with a `Viewer` of the sender, and the dedupe key
/// `prepare:<envelopeId>:<version>` (spec §9.2, reading 3). The drafts of
/// one account share a lane (`WorkerPool::per_lane`). The caller runs
/// it in the write that leaves the work unprepared.
pub(crate) async fn schedule_prepare(
    tx: &mut (dyn Tx + '_),
    account: AccountId,
    envelope: EnvelopeId,
    sender: UserId,
    version: u64,
    dedupe: bool,
) -> Result<(), StoreError> {
    tx.enqueue_job(NewJob {
        kind: PREPARE_KIND.to_owned(),
        payload: json!({
            "accountId": account.to_string(),
            "envelopeId": envelope.to_string(),
            "senderUserId": sender.to_string(),
            "version": version,
        }),
        dedupe_key: dedupe.then(|| prepare_key(envelope, version)),
        lane: Some(format!("prepare:{account}")),
        ..NewJob::default()
    })
    .await?;
    Ok(())
}

pub(crate) fn prepare_key(envelope: EnvelopeId, version: u64) -> String {
    format!("prepare:{envelope}:{version}")
}

/// The payload of a prepare job, as [`schedule_prepare`] writes it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreparePayload {
    account_id: AccountId,
    envelope_id: EnvelopeId,
    sender_user_id: UserId,
    version: u64,
}

/// A server fault of the prepare job of `envelope`: tried again, nothing
/// stored. Its text names the envelope and our own words only; the cause
/// was logged where it was met.
fn prepare_retry(envelope: EnvelopeId, what: &str) -> JobFailure {
    JobFailure::Retry(format!("the preparation of envelope {envelope} {what}"))
}

/// Deletes the working copies put for a write that did not commit, as a
/// best effort; the sweep, where it is on, removes what is left.
async fn discard_copies(state: &ApiState, copies: &[(u32, BlobMeta)]) {
    let metas: Vec<BlobMeta> = copies.iter().map(|(_, meta)| meta.clone()).collect();
    crate::intake::discard(&state.blobs, &metas).await;
}

/// Runs the prepare job with `payload` (module documentation; Plan 1.4b
/// spec §9.1, §9.2). Success when the draft was prepared, its error stored,
/// or there was nothing to do; `Retry` on a server fault; `Permanent` for a
/// payload that does not parse and for a draft that takes longer than
/// [`PREPARE_BUDGET`] at work, which its send prepares.
pub async fn prepare_job(state: &ApiState, payload: &Value) -> Result<(), JobFailure> {
    prepare_job_within(state, payload, PREPARE_BUDGET).await
}

/// [`prepare_job`], given up when the preparer takes longer than `budget`.
pub async fn prepare_job_within(
    state: &ApiState,
    payload: &Value,
    budget: Duration,
) -> Result<(), JobFailure> {
    let job = PreparePayload::deserialize(payload)
        .map_err(|_| JobFailure::Permanent("the prepare job's payload is not valid".to_owned()))?;
    let envelope_id = job.envelope_id;
    let version = job.version;
    let mut tx = state.store.begin_read().await.map_err(store_failure)?;
    let account = tx
        .get_account(job.account_id)
        .await
        .map_err(store_failure)?;
    tx.rollback().await.map_err(store_failure)?;
    let Some(account) = account else {
        return Ok(());
    };
    // The sender's own view, never an admin's (spec §9.2).
    let writer = Writer::preparation_job(account.clone(), job.sender_user_id, envelope_id, version);
    let mut target = Target::new(state, &writer, envelope_id, None);
    let gathered = match Gathered::read(&target).await {
        Ok(gathered) => gathered,
        // Purged, or no longer the sender's to see: nothing to prepare.
        Err(ApiError::EnvelopeDoesNotExist) => return Ok(()),
        Err(_) => return Err(prepare_retry(envelope_id, "could not read the draft")),
    };
    let fresh = &gathered.fresh;
    let envelope = &fresh.envelope;
    // READING: a draft without documents has nothing to prepare; its send
    // refuses it.
    if gathered.frozen
        || fresh.failed()
        || envelope.status != EnvelopeStatus::Created
        || envelope.folder == Folder::RecycleBin
        || envelope.version != version
        || fresh.prep.preparation_blocked
        || fresh.prep.preparation_error.is_some()
        || fresh.documents.is_empty()
    {
        return Ok(());
    }
    let rules = fresh.rules();
    let rules = rules.map_err(|_| prepare_retry(envelope_id, "has no settings"))?;
    let switches = rules.tabs;
    let mut documents = Vec::with_capacity(fresh.documents.len());
    for plan in gathered.documents(state) {
        let Some(source) = &plan.source else {
            return Err(prepare_retry(
                envelope_id,
                "found a document without its blob",
            ));
        };
        let bytes = match state.blobs.get(&account, source).await {
            Ok(bytes) => bytes,
            Err(e) => {
                let what = format!("could not read a document's blob: {e}");
                return Err(prepare_retry(envelope_id, &what));
            }
        };
        documents.push(plan.work(Bytes::from(bytes)));
    }
    let start = Instant::now();
    let deadline = start + budget;
    let inputs = documents.iter_mut().map(|doc| &mut doc.input).collect();
    let conversion = crate::envelopes::convert(state, inputs, start);
    match tokio::time::timeout_at(deadline, conversion).await {
        Ok(Ok(_)) => {}
        Ok(Err(failure)) if failure.temporary => {
            return Err(prepare_retry(envelope_id, "could not reach the converter"));
        }
        Ok(Err(crate::envelopes::Unconverted { err, .. })) => {
            let id = match &err {
                ApiError::UnableToLoadDocument { document_id } => *document_id,
                _ => fresh
                    .documents
                    .iter()
                    .find(|d| {
                        d.file_extension != PDF && !state.converter.accepts(&d.file_extension)
                    })
                    .map_or(0, |d| d.document_id),
            };
            target.stamp();
            return store_failed(&target, version, switches, &err, id).await;
        }
        Err(_) => return Err(prepare_retry(envelope_id, "conversion timed out")),
    }
    let work = build_work(
        PrepareMode::Job,
        documents,
        &gathered.tabs,
        &gathered.sources,
        gathered.recipients(),
        switches,
        None,
    );
    let prepared = match run_until(deadline, state.preparer.prepare(&work)).await {
        Ok(Ok(prepared)) => prepared,
        Ok(Err((err, document_id))) => {
            target.stamp();
            return store_failed(&target, version, switches, &err, document_id).await;
        }
        Err(OutOfTime::NoSlot) => return Err(prepare_retry(envelope_id, "got no worker in time")),
        // Again would take as long, and hold the slot as long.
        Err(OutOfTime::Working) => {
            let what = format!("the preparation of envelope {envelope_id} ran out of time");
            return Err(JobFailure::Permanent(what));
        }
    };
    // It answers server faults only (`500`): tried again.
    if check_complete(&work, &prepared).is_err() {
        return Err(prepare_retry(envelope_id, "gave an incomplete result"));
    }
    let copies = put_working_copies(state, &account, &prepared)
        .await
        .map_err(|_| prepare_retry(envelope_id, "could not put a working copy"))?;
    let input = WriteInput {
        envelope_id,
        build: &state.build,
        preps: &gathered.preps,
        tabs: &gathered.tabs,
        sources: &gathered.sources,
        working: &copies,
    };
    let mut write = match plan_write(&input, &work, &prepared) {
        Ok(write) => write,
        Err((err, document_id)) => {
            discard_copies(state, &copies).await;
            target.stamp();
            return store_failed(&target, version, switches, &err, document_id).await;
        }
    };
    for change in &mut write.documents {
        if change.pages.is_some()
            && let Some(doc) = fresh
                .documents
                .iter()
                .find(|d| d.document_id == change.prep.document_id)
        {
            change.prep.prepared_build = Some(crate::envelopes::preparation_build(
                state,
                doc,
                &change.prep,
            ));
        }
    }
    if write.is_empty() {
        discard_copies(state, &copies).await;
        return Ok(());
    }

    // Preparation may take long: the write records the time after it.
    target.stamp();
    let written = write_envelope(&target, Retry::Never { version }, |fresh: &Fresh| {
        fresh.rules()?.require_tabs(write.made())?;
        let mut change = fresh.unchanged();
        change.add_job_preparation(write.clone());
        Ok(change)
    })
    .await;
    match written {
        Ok(()) => Ok(()),
        // A change won since the read: its own job prepares (reading 3).
        Err(WriteError::Lost | WriteError::Refused(ApiError::EnvelopeDoesNotExist)) => {
            discard_copies(state, &copies).await;
            Ok(())
        }
        // Retrying unchanged access cannot make a shared field safe.
        Err(WriteError::Refused(err @ ApiError::ValueOfOtherViewers { document_id })) => {
            discard_copies(state, &copies).await;
            store_failed(&target, version, switches, &err, document_id).await
        }
        Err(
            WriteError::Refused(_)
            | WriteError::SessionOver
            | WriteError::Barred(_)
            | WriteError::Stopped,
        ) => {
            discard_copies(state, &copies).await;
            Err(prepare_retry(envelope_id, "could not be written"))
        }
        // The commit may have been applied: nothing is deleted.
        Err(WriteError::AtCommit(_)) => {
            Err(prepare_retry(envelope_id, "may not have been committed"))
        }
    }
}

/// The preparer's error `err` on `document_id`, for the job of `target` at
/// `version`: a server fault is tried again; any other is the document's,
/// stored as the envelope's `preparation_error` by a write at `version`
/// with its `prepare` audit event (`error_code` and `document_id` only). A
/// write that loses ends the job: a newer job exists. No job would clear the
/// error, so one that a tab setting caused is stored only while the account
/// still has the `switches` that the preparer was given.
async fn store_failed(
    target: &Target<'_>,
    version: u64,
    switches: TabSwitches,
    err: &ApiError,
    document_id: u32,
) -> Result<(), JobFailure> {
    let envelope_id = target.envelope_id;
    if err.status().is_server_error() {
        let what = format!("failed on document {document_id}");
        return Err(prepare_retry(envelope_id, &what));
    }
    let code = err.code();
    let switched_off = matches!(err, ApiError::AccountLacksPermissions { .. });
    let written = write_envelope(target, Retry::Never { version }, |fresh: &Fresh| {
        if switched_off && fresh.rules()?.tabs != switches {
            // Refused, so the job is tried again.
            return Err(err.clone());
        }
        let mut change = fresh.unchanged();
        change.store_error = Some((code.to_owned(), document_id));
        let details = BTreeMap::from([
            ("error_code".to_owned(), code.to_owned()),
            ("document_id".to_owned(), document_id.to_string()),
        ]);
        change
            .events
            .push((audit_effect(PREPARE_ACTION, details), fresh.envelope.status));
        Ok(change)
    })
    .await;
    match written {
        Ok(()) => {
            tracing::info!(
                %envelope_id,
                document_id,
                code,
                "a draft's preparation failed; its error is stored"
            );
            Ok(())
        }
        Err(WriteError::Lost | WriteError::Refused(ApiError::EnvelopeDoesNotExist)) => Ok(()),
        Err(_) => Err(prepare_retry(envelope_id, "could not store its error")),
    }
}

/// The payload of a purge job, as [`schedule_purge`] writes it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PurgePayload {
    account_id: AccountId,
    envelope_id: EnvelopeId,
    deleted_at: String,
}

/// A purge job's account, envelope and deletion time. One that does not
/// parse is never tried again.
fn purge_target(payload: &Value) -> Result<(AccountId, EnvelopeId, OffsetDateTime), JobFailure> {
    let refused = || JobFailure::Permanent("the purge job's payload is not valid".to_owned());
    let parsed = PurgePayload::deserialize(payload).map_err(|_| refused())?;
    let deleted_at = OffsetDateTime::parse(&parsed.deleted_at, &Rfc3339).map_err(|_| refused())?;
    Ok((parsed.account_id, parsed.envelope_id, deleted_at))
}

/// A store error: tried again. Store errors carry no request value.
fn store_failure(e: StoreError) -> JobFailure {
    JobFailure::Retry(format!("store: {e}"))
}

/// Runs the purge job with `payload` at `now` under `retention` (module
/// documentation). Purged, gone already or re-enqueued: success. Purged
/// with objects whose delete failed is a success too: the rows are gone, so
/// a retry would delete nothing; the failure is logged and the sweep, where it
/// is on, removes those objects.
pub async fn purge(
    store: &dyn Store,
    blobs: &Blobs,
    payload: &Value,
    retention: Duration,
    now: OffsetDateTime,
) -> Result<(), JobFailure> {
    let (account, envelope, deleted_at) = purge_target(payload)?;
    let mut tx = store.begin().await.map_err(store_failure)?;
    let outcome = tx
        .purge_draft(account, envelope, deleted_at, retention, now)
        .await
        .map_err(store_failure)?;
    match outcome {
        Purge::Gone => {
            tx.rollback().await.map_err(store_failure)?;
            Ok(())
        }
        Purge::NotDue { deleted_at } => {
            schedule_purge(&mut *tx, account, envelope, deleted_at, retention)
                .await
                .map_err(store_failure)?;
            tx.commit().await.map_err(store_failure)
        }
        Purge::Purged(metas) => {
            tx.commit().await.map_err(store_failure)?;
            // Every object is tried; one already gone counts as deleted.
            let mut failed = 0usize;
            let mut first = None;
            for meta in &metas {
                if let Err(e) = blobs.delete(meta).await {
                    failed += 1;
                    if first.is_none() {
                        first = Some(format!("{}: {e}", meta.id));
                    }
                }
            }
            // The rows are gone: a retry's `purge_draft` would answer `Gone`
            // and delete nothing, so the job succeeds and what is left is
            // the sweep's.
            if let Some(first) = first {
                tracing::warn!(
                    %envelope,
                    failed,
                    total = metas.len(),
                    first = %first,
                    "blob objects of a purged draft were not deleted; \
                     the sweep removes them if api.sweep_orphans is on"
                );
            }
            Ok(())
        }
    }
}

/// Runs the sweep at `now` (module documentation): lists the objects of the
/// form `<accountId>/<blobId>` older than [`SWEEP_MIN_AGE`], checks their
/// `blob` rows in chunks of their own transaction, and deletes the objects
/// that have none and whose account is in this database. A blob ID with a row in one account keeps its object in
/// every account, which only ever keeps more.
pub async fn sweep(
    store: &dyn Store,
    blobs: &Blobs,
    now: OffsetDateTime,
) -> Result<(), JobFailure> {
    let cutoff = now
        .checked_sub(SWEEP_MIN_AGE)
        .ok_or_else(|| JobFailure::Permanent("the sweep's cut-off is out of range".to_owned()))?;
    let mut stale = blobs
        .list_stale(cutoff)
        .await
        .map_err(|e| JobFailure::Retry(format!("listing the blob objects: {e}")))?;

    // The store may be shared: an account this database does not have is
    // another instance's, and so are its objects.
    let accounts: HashSet<AccountId> = stale.iter().map(|object| object.account()).collect();
    let mut unknown = HashSet::new();
    for account in accounts {
        let mut tx = store.begin().await.map_err(store_failure)?;
        if tx
            .get_account(account)
            .await
            .map_err(store_failure)?
            .is_none()
        {
            unknown.insert(account);
        }
        tx.rollback().await.map_err(store_failure)?;
    }
    stale.retain(|object| !unknown.contains(&object.account()));

    let mut present = HashSet::new();
    for chunk in stale.chunks(SWEEP_CHUNK) {
        let pairs: Vec<_> = chunk
            .iter()
            .map(|object| (object.account(), object.blob()))
            .collect();
        let mut tx = store.begin().await.map_err(store_failure)?;
        present.extend(tx.blob_ids_present(&pairs).await.map_err(store_failure)?);
        tx.rollback().await.map_err(store_failure)?;
    }

    let mut deleted = 0usize;
    let mut failed = 0usize;
    let mut first = None;
    for object in stale.iter().filter(|o| !present.contains(&o.blob())) {
        match blobs.delete_stale(object).await {
            Ok(()) => deleted += 1,
            Err(e) => {
                failed += 1;
                if first.is_none() {
                    first = Some(format!("{}: {e}", object.key()));
                }
            }
        }
    }
    tracing::info!(
        deleted,
        failed,
        unknown_accounts = unknown.len(),
        "orphaned blob objects swept"
    );
    match first {
        None => Ok(()),
        Some(first) => Err(JobFailure::Retry(format!(
            "{failed} orphaned blob objects were not deleted, the first {first}"
        ))),
    }
}

pub const COMPLETE_KIND: &str = "complete_envelope";
pub const RESCUE_KIND: &str = "complete_envelope.rescue";

pub fn completion_stuck(id: EnvelopeId) {
    metrics::counter!("signxline_completions_stuck").increment(1);
    tracing::warn!(envelope=%id,"envelope completion exhausted its retries");
}

pub(crate) async fn schedule_completion(
    tx: &mut dyn Tx,
    id: EnvelopeId,
    version: u64,
) -> Result<(), StoreError> {
    tx.enqueue_job(NewJob {
        kind: COMPLETE_KIND.into(),
        payload: json!({"envelopeId":id}),
        dedupe_key: Some(format!("complete:{id}:{version}")),
        max_attempts: 10,
        ..NewJob::default()
    })
    .await?;
    Ok(())
}

pub const UPLOAD_EXPIRY: &str = "console.upload.expire";

pub async fn expire_upload(
    store: &dyn Store,
    blobs: &Blobs,
    payload: &Value,
    now: OffsetDateTime,
) -> Result<(), JobFailure> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Expiry {
        account_id: AccountId,
        blob_id: signxline_core::BlobId,
    }
    let expiry: Expiry = serde_json::from_value(payload.clone())
        .map_err(|_| JobFailure::Permanent("Invalid upload expiry".into()))?;
    let (account, blob) = (expiry.account_id, expiry.blob_id);
    let mut tx = store.begin().await.map_err(store_failure)?;
    let expired = tx
        .expire_upload(account, blob, now)
        .await
        .map_err(store_failure)?;
    let kept = tx
        .get_blob_meta(account, blob)
        .await
        .map_err(store_failure)?;
    tx.rollback().await.map_err(store_failure)?;
    // The rows go last: a deletion that fails is tried again. Nothing uses an
    // expired upload in between. Without rows the server stopped while it
    // stored the object. Rows that stay belong to an envelope.
    let deleted = match (&expired, kept) {
        (Some(meta), _) => blobs.delete(meta).await,
        (None, None) => blobs.delete_unrecorded(account, blob).await,
        (None, Some(_)) => return Ok(()),
    };
    if deleted.is_err() {
        return Err(JobFailure::Retry(format!(
            "could not delete the expired upload {blob}"
        )));
    }
    if expired.is_some() {
        let mut tx = store.begin().await.map_err(store_failure)?;
        tx.expire_upload(account, blob, now)
            .await
            .map_err(store_failure)?;
        tx.commit().await.map_err(store_failure)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_is_whole_days() {
        let config = ApiConfig {
            draft_retention_days: 7,
            ..ApiConfig::default()
        };
        assert_eq!(draft_retention(&config), Duration::from_secs(7 * 86_400));
        assert_eq!(
            draft_retention(&ApiConfig::default()),
            Duration::from_secs(30 * 86_400)
        );
    }

    #[test]
    fn purge_payload_parses() {
        let (account, envelope) = (AccountId::new(), EnvelopeId::new());
        let at = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
            + time::Duration::milliseconds(250);
        let payload = json!({
            "accountId": account.to_string(),
            "envelopeId": envelope.to_string(),
            "deletedAt": at.format(&Rfc3339).unwrap()
        });
        assert_eq!(purge_target(&payload).unwrap(), (account, envelope, at));
        for bad in [
            json!({}),
            json!(null),
            json!({"accountId": account.to_string(), "envelopeId": envelope.to_string()}),
            json!({
                "accountId": "x",
                "envelopeId": envelope.to_string(),
                "deletedAt": "2027-01-15T08:00:00Z"
            }),
            json!({
                "accountId": account.to_string(),
                "envelopeId": envelope.to_string(),
                "deletedAt": "yesterday"
            }),
        ] {
            assert!(
                matches!(purge_target(&bad), Err(JobFailure::Permanent(_))),
                "{bad}"
            );
        }
    }
}
