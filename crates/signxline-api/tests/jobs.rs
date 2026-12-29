//! The purge of deleted drafts and the sweep of orphaned blob objects (Plan
//! 1.3 Task 10; spec §8.3, §8.5; D-0136): the job a move to the bin
//! enqueues, what the purge does with it when it is due, early, late or
//! stale, and what the sweep deletes. Then the prepare job of a draft (Plan
//! 1.4b Task 10): a server fault is tried again and never stored, and a job
//! that loses to a change, or names an old version, ends without a write.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration as StdDuration, SystemTime};

use axum::http::{Method, StatusCode};
use common::pdf::letter_hello;
use common::renderer::ScriptedRenderer;
use common::{
    CommitMode, Env, TEST_BUILD, account_path, env, env_full, env_pdf, env_with, inline_doc, pdf,
    person, t0,
};
use serde_json::{Value, json};
use signxline_api::jobs::{
    JobFailure, PREPARE_KIND, PURGE_KIND, draft_retention, prepare_job, prepare_job_within, purge,
    sweep,
};
use signxline_api::prepare::WorkerPreparer;
use signxline_api::render::{
    Call, PdfFailure, RenderError, RenderFailure, RenderOutput, RenderRequest, Renderer, Reply,
    waiting_for_slot,
};
use signxline_api::{ApiConfig, BuildId};
use signxline_core::envelope::Folder;
use signxline_core::geometry::PageBox;
use signxline_core::{AccountId, EnvelopeId, JobId};
use signxline_store::{Account, Builtin, JobStatus, NewJob};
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
        .get_envelope(
            e.a.id,
            id,
            &e.admin_viewer(),
            signxline_store::EnvelopeKind::Envelope,
        )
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
    let mut body = draft();
    body["notification"] = json!({"useAccountDefaults":true});
    let id = e.create_envelope(&token, &body).await;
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

// ---------------------------------------------------------------- prepare

/// A draft of one Letter page, signer 1 holding `tabs`, and signer 2.
fn prepare_draft(tabs: Value) -> Value {
    let mut one = person(1, 1);
    one["tabs"] = tabs;
    json!({
        "status": "created",
        "documents": [inline_doc(1, &letter_hello())],
        "recipients": {"signers": [one, person(2, 1)]},
    })
}

/// The payloads of the prepare jobs enqueued so far, in order.
fn prepare_payloads(e: &Env) -> Vec<Value> {
    e.faults
        .enqueued(PREPARE_KIND)
        .into_iter()
        .map(|(_, job)| job.payload)
        .collect()
}

/// The envelope's stored preparation error.
async fn stored_error(e: &Env, id: EnvelopeId) -> Option<(String, u32)> {
    let mut tx = e.store.begin().await.unwrap();
    let prep = tx
        .envelope_prep(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    prep.preparation_error
}

/// The mark of document 1.
async fn mark(e: &Env, id: EnvelopeId) -> Option<String> {
    let mut tx = e.store.begin().await.unwrap();
    let preps = tx
        .document_preps(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    preps[0].prepared_build.clone()
}

/// How many `prepare` audit events the envelope has.
async fn prepare_events(e: &Env, id: EnvelopeId) -> usize {
    e.audit_records(id)
        .await
        .iter()
        .filter(|r| r.action == "prepare")
        .count()
}

/// What a document of one Letter page without fields answers.
fn ok_reply(call: &Call) -> Result<Reply, PdfFailure> {
    let letter = PageBox {
        number: 1,
        width: 612.0,
        height: 792.0,
        rotation: 0,
    };
    match call {
        Call::Open => Ok(Reply::Pages(vec![letter])),
        Call::HasSignatures => Ok(Reply::Signed(false)),
        Call::FormFields { .. } => Ok(Reply::Fields(Vec::new())),
        Call::RemoveFormFields => Ok(Reply::Unchanged),
        Call::FindAnchors { queries, .. } => Ok(Reply::Matches(vec![Vec::new(); queries.len()])),
        Call::StampCheck { .. } => Ok(Reply::Stamped),
        Call::Signature => unreachable!("no adoption here"),
        Call::Text => Ok(Reply::Text(vec![String::new()])),
        Call::Render { .. } => Err(PdfFailure::Internal),
    }
}

/// The environment whose preparer is the worker's on `renderer`.
async fn scripted_env(renderer: &Arc<ScriptedRenderer>) -> Env {
    let renderer: Arc<dyn Renderer> = renderer.clone();
    let preparer = WorkerPreparer::new(renderer, BuildId::new(TEST_BUILD));
    env_full(ApiConfig::default(), Some(Arc::new(preparer))).await
}

/// A store failure is tried again, never stored: neither the error the job
/// would store nor the result it would write.
#[tokio::test]
async fn store_failure_is_retried_not_stored() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    // The job of this one stores an error: the anchor is not in the PDF.
    let anchor = json!({"signHereTabs": [{"anchorString": "/zz/"}]});
    let failing = e.create_envelope(&token, &prepare_draft(anchor)).await;
    // The job of this one marks its document.
    let fine = e.create_envelope(&token, &prepare_draft(json!({}))).await;
    let payloads = prepare_payloads(&e);
    assert_eq!(payloads.len(), 2);

    e.faults.set_commit(CommitMode::Fail);
    for (id, payload) in [failing, fine].into_iter().zip(&payloads) {
        let got = prepare_job(&e.api, payload).await;
        assert!(matches!(got, Err(JobFailure::Retry(_))), "{got:?}");
        assert_eq!(stored_error(&e, id).await, None);
        assert_eq!(mark(&e, id).await, None);
        assert_eq!(e.read_envelope(id).await.version, 1);
        assert_eq!(prepare_events(&e, id).await, 0);
    }

    // Tried again once the store works, the same jobs succeed.
    e.faults.set_commit(CommitMode::Pass);
    assert_eq!(prepare_job(&e.api, &payloads[0]).await, Ok(()));
    let code = "ANCHOR_TAB_STRING_NOT_FOUND".to_owned();
    assert_eq!(stored_error(&e, failing).await, Some((code, 1)));
    assert_eq!(prepare_job(&e.api, &payloads[1]).await, Ok(()));
    assert_eq!(mark(&e, fine).await.as_deref(), Some(TEST_BUILD));
}

/// The worker out of protocol, then unavailable: each is a server fault,
/// tried again and never stored.
#[tokio::test]
async fn protocol_failure_is_retried_not_stored() {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let renderer = ScriptedRenderer::new(move |_| {
        let failure = if seen.fetch_add(1, Ordering::SeqCst) == 0 {
            RenderFailure::Protocol
        } else {
            RenderFailure::Unavailable
        };
        Err(RenderError { at: 0, failure })
    });
    let e = scripted_env(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &prepare_draft(json!({}))).await;
    let payload = prepare_payloads(&e).remove(0);
    for _ in 0..2 {
        let got = prepare_job(&e.api, &payload).await;
        assert!(matches!(got, Err(JobFailure::Retry(_))), "{got:?}");
        assert_eq!(stored_error(&e, id).await, None);
        assert_eq!(mark(&e, id).await, None);
        assert_eq!(e.read_envelope(id).await.version, 1);
    }
    // Both failures were met.
    assert!(calls.load(Ordering::SeqCst) >= 2);
    assert_eq!(prepare_events(&e, id).await, 0);
}

/// A preparation that never ends is given up at its budget, for good: the
/// send prepares the draft, and trying again would only hold the slot.
#[tokio::test]
async fn preparation_past_the_jobs_budget_is_not_retried() {
    let renderer = ScriptedRenderer::by_call(ok_reply);
    let e = scripted_env(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &prepare_draft(json!({}))).await;
    renderer.before_next(std::future::pending());
    let payload = prepare_payloads(&e).remove(0);
    let budget = StdDuration::from_millis(100);
    let got = prepare_job_within(&e.api, &payload, budget).await;
    assert!(matches!(got, Err(JobFailure::Permanent(_))), "{got:?}");
    assert_eq!(stored_error(&e, id).await, None);
    assert_eq!(e.read_envelope(id).await.version, 1);
}

/// Out of time while still waiting for a slot, nothing was parsed: the job
/// is tried again.
#[tokio::test]
async fn preparation_without_a_slot_is_retried() {
    struct NoSlot;
    #[async_trait::async_trait]
    impl Renderer for NoSlot {
        async fn run(&self, _: RenderRequest) -> Result<RenderOutput, RenderError> {
            waiting_for_slot(std::future::pending()).await
        }
    }
    let preparer = WorkerPreparer::new(Arc::new(NoSlot), BuildId::new(TEST_BUILD));
    let e = env_full(ApiConfig::default(), Some(Arc::new(preparer))).await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &prepare_draft(json!({}))).await;
    let payload = prepare_payloads(&e).remove(0);
    let budget = StdDuration::from_millis(100);
    let got = prepare_job_within(&e.api, &payload, budget).await;
    assert!(matches!(got, Err(JobFailure::Retry(_))), "{got:?}");
    assert_eq!(stored_error(&e, id).await, None);
}

/// The jobs of one account's drafts share a lane, so that they cannot take
/// every worker.
#[tokio::test]
async fn prepare_jobs_have_their_accounts_lane() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    for _ in 0..2 {
        e.create_envelope(&token, &prepare_draft(json!({}))).await;
    }
    let lanes: Vec<Option<String>> = e
        .faults
        .enqueued(PREPARE_KIND)
        .into_iter()
        .map(|(_, job)| job.lane)
        .collect();
    let lane = Some(format!("prepare:{}", e.a.id));
    assert_eq!(lanes, vec![lane.clone(), lane]);
}

/// A recipient added while the job's worker request runs: the job's
/// compare-and-set loses, it writes nothing and succeeds; the job of the
/// new version prepares (reading 3).
#[tokio::test]
async fn job_loses_to_a_change_and_ends() {
    let renderer = ScriptedRenderer::by_call(ok_reply);
    let e = scripted_env(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &prepare_draft(json!({}))).await;
    let add = json!({"signers": [person(3, 2)]});
    renderer.before_next(e.later_request(
        (Method::POST, "/recipients"),
        id,
        &token,
        Duration::seconds(1),
        &add,
    ));

    assert_eq!(e.run_jobs().await, vec![Ok(())]);
    assert_eq!(e.read_envelope(id).await.version, 2);
    assert_eq!(e.read_recipients(id).await.len(), 3);
    assert_eq!(mark(&e, id).await, None);
    assert_eq!(prepare_events(&e, id).await, 0);
    let payloads = prepare_payloads(&e);
    assert_eq!(payloads.len(), 2);
    assert_eq!(payloads[1]["version"], 2);

    assert_eq!(e.run_jobs().await, vec![Ok(())]);
    assert_eq!(mark(&e, id).await.as_deref(), Some(TEST_BUILD));
    assert_eq!(e.read_envelope(id).await.version, 3);
    assert_eq!(prepare_events(&e, id).await, 1);
}

/// A change after the create leaves the job of version 1 behind: it does
/// nothing, and the job of version 2 prepares.
#[tokio::test]
async fn job_of_an_old_version_ends() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &prepare_draft(json!({}))).await;
    let body = json!({"emailSubject": "Changed"});
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    let (status, got) = e.on_envelope(op, id, "", &token, Some(&body)).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(e.read_envelope(id).await.version, 2);
    let versions: Vec<u64> = prepare_payloads(&e)
        .iter()
        .map(|p| p["version"].as_u64().unwrap())
        .collect();
    assert_eq!(versions, vec![1, 2]);

    e.renderer.clear();
    assert_eq!(e.run_jobs().await, vec![Ok(()), Ok(())]);
    // Two worker requests for the one document, as it came and flattened,
    // made only by the job of version 2.
    assert_eq!(e.renderer.requests().len(), 2);
    assert_eq!(prepare_events(&e, id).await, 1);
    assert_eq!(mark(&e, id).await.as_deref(), Some(TEST_BUILD));
    assert_eq!(e.read_envelope(id).await.version, 3);
}

/// Runs the prepare job with `payload` on draft `id`, which must end it at
/// once: `Ok`, no worker request, no write (version, audit, stored error
/// and mark as before).
async fn assert_job_does_nothing(e: &Env, id: EnvelopeId, payload: &Value) {
    let version = e.read_envelope(id).await.version;
    let records = e.audit_records(id).await.len();
    let error = stored_error(e, id).await;
    e.renderer.clear();
    assert_eq!(prepare_job(&e.api, payload).await, Ok(()), "{payload}");
    assert!(e.renderer.requests().is_empty(), "{payload}");
    assert_eq!(e.read_envelope(id).await.version, version, "{payload}");
    assert_eq!(e.audit_records(id).await.len(), records, "{payload}");
    assert_eq!(stored_error(e, id).await, error, "{payload}");
    assert_eq!(mark(e, id).await, None, "{payload}");
}

/// The job reads and writes only as the payload's sender, a `Viewer` that
/// is never an admin, in the payload's account: a payload naming anyone
/// else, or another account, finds no envelope and does nothing (spec
/// §9.2).
#[tokio::test]
async fn job_trusts_payload_only_as_the_sender() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &prepare_draft(json!({}))).await;
    let truth = prepare_payloads(&e).remove(0);
    assert_eq!(truth["senderUserId"], e.sender_a.id.to_string());

    let other = e.add_user("Other", "other-sender@example.test").await;
    e.add_member(other.id, e.a.id, Builtin::Sender).await;
    let user_b = e.add_user("User B", "user-b@example.test").await;
    e.add_member(user_b.id, e.b.id, Builtin::Sender).await;
    let with = |key: &str, value: String| {
        let mut payload = truth.clone();
        payload[key] = json!(value);
        payload
    };
    let mut in_b = with("accountId", e.b.id.to_string());
    in_b["senderUserId"] = json!(user_b.id.to_string());
    let payloads = [
        // (a) An admin of account A who is not the sender.
        with("senderUserId", e.admin_a.id.to_string()),
        // (b) Another member of A, no admin.
        with("senderUserId", other.id.to_string()),
        // (c) Account B, with A's sender, then with B's own user.
        with("accountId", e.b.id.to_string()),
        in_b,
    ];
    for payload in &payloads {
        assert_job_does_nothing(&e, id, payload).await;
    }

    // The payload as written prepares it.
    assert_eq!(prepare_job(&e.api, &truth).await, Ok(()));
    assert_eq!(mark(&e, id).await.as_deref(), Some(TEST_BUILD));
    assert_eq!(e.read_envelope(id).await.version, 2);
}

/// Writes the draft's preparation state with this error and block,
/// directly: no version change.
async fn set_prep(e: &Env, id: EnvelopeId, error: Option<(String, u32)>, blocked: bool) {
    let viewer = e.admin_viewer();
    let mut tx = e.store.begin().await.unwrap();
    let mut prep = tx
        .envelope_prep(e.a.id, &viewer, id, signxline_store::EnvelopeKind::Envelope)
        .await
        .unwrap()
        .unwrap();
    prep.preparation_error = error;
    prep.preparation_blocked = blocked;
    assert!(
        tx.set_envelope_prep(
            e.a.id,
            &viewer,
            id,
            &prep,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
}

/// A blocked draft, and one holding a stored error with work left
/// unprepared: the job at the current version ends at once (spec §9.2).
#[tokio::test]
async fn job_skips_blocked_or_errored_draft() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let blocked = e.create_envelope(&token, &prepare_draft(json!({}))).await;
    let errored = e.create_envelope(&token, &prepare_draft(json!({}))).await;
    let payloads = prepare_payloads(&e);
    assert_eq!(payloads.len(), 2);
    let code = "INVALID_REQUEST_PARAMETER".to_owned();
    set_prep(&e, blocked, Some((code.clone(), 1)), true).await;
    set_prep(&e, errored, Some((code, 1)), false).await;
    for (id, payload) in [blocked, errored].into_iter().zip(&payloads) {
        assert_eq!(payload["version"], e.read_envelope(id).await.version);
        assert_job_does_nothing(&e, id, payload).await;
    }
}
