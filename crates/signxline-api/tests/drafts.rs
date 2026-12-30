//! The preparation of drafts (Plan 1.4b Task 10; spec §9.1, §9.2, §7.5):
//! the prepare job and its system write, the marks a send reuses, the
//! stored preparation error and how it is answered, the block, and the
//! clearing table of a caller's change of a draft, one test a row. The
//! tests read real PDFs of the test writer through the in-process
//! `LocalRenderer` (`env_pdf()`) and run the queued jobs with
//! [`Env::run_jobs`].

mod common;

use std::sync::Arc;

use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use common::pdf::{Doc, Page, form_pdf, letter_hello, pdf, text_field, two_pages};
use common::renderer::Recorded;
use common::{
    Env, TEST_BUILD, account_path, assert_code, env_full, env_pdf, env_pdf_with, inline_doc,
    item_code, person,
};
use serde_json::{Value, json};
use signxline_api::jobs::{PREPARE_KIND, PURGE_KIND, draft_retention, prepare_job, purge};
use signxline_api::prepare::{DocumentWork, Preparation, PrepareMode, PrepareWork, WorkerPreparer};
use signxline_api::render::{Call, Renderer};
use signxline_api::{ApiConfig, ApiError, BuildId, Prepared, PreparedInput, Preparer};
use signxline_convert::{ConvertError, ConvertInput, Converter};
use signxline_core::EnvelopeId;
use signxline_core::audit::Actor;
use signxline_core::envelope::EnvelopeStatus;
use signxline_core::tabs::TabType;
use signxline_core::tabs::transform::RecipientRef;
use signxline_store::{
    AnchorSourceRow, BlobMeta, DocumentPrepRow, EnvelopePrepRow, PageImageRow, PageRow,
    SourceState, TabFilter, TabKind, TabOrigin, TabRow,
};

const BAD: &str = "INVALID_REQUEST_PARAMETER";
const NOT_FOUND: &str = "ANCHOR_TAB_STRING_NOT_FOUND";

// ----------------------------------------------------------------- helpers

/// `POST /envelopes` with `definition`; the new envelope's ID.
async fn create(e: &Env, token: &str, definition: &Value) -> EnvelopeId {
    let path = account_path(e.a.id, "/envelopes");
    let (status, _, body) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &path,
            Some(token),
            Some(definition),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["envelopeId"].as_str().unwrap().parse().unwrap()
}

/// `PUT /envelopes/{id}` with `body`.
async fn put_envelope(e: &Env, token: &str, id: EnvelopeId, body: &Value) -> (StatusCode, Value) {
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    e.on_envelope(op, id, "", token, Some(body)).await
}

/// `PUT /envelopes/{id}` with `status=sent`.
async fn send(e: &Env, token: &str, id: EnvelopeId) -> (StatusCode, Value) {
    put_envelope(e, token, id, &json!({"status": "sent"})).await
}

/// `PUT /envelopes/{id}` with a new subject, which must succeed.
async fn new_subject(e: &Env, token: &str, id: EnvelopeId, subject: &str) {
    let got = put_envelope(e, token, id, &json!({"emailSubject": subject})).await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
}

/// A document with `transformPdfFields`.
fn transformed(id: u32, bytes: &[u8]) -> Value {
    let mut doc = inline_doc(id, bytes);
    doc["transformPdfFields"] = json!("true");
    doc
}

/// A definition with these documents, signer 1 holding `tabs`, and signer 2.
fn definition(status: &str, documents: Vec<Value>, tabs: Value) -> Value {
    let mut one = person(1, 1);
    one["tabs"] = tabs;
    json!({
        "status": status,
        "documents": documents,
        "recipients": {"signers": [one, person(2, 1)]},
    })
}

/// A fixed tab on page 1 of document 1.
fn fixed(x: &str, y: &str) -> Value {
    json!({"documentId": "1", "pageNumber": "1", "xPosition": x, "yPosition": y})
}

/// `PUT …/recipients` giving signer `recipient_id` (routing order 1) these
/// tabs.
async fn put_tabs(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    recipient_id: u32,
    tabs: Value,
) -> (StatusCode, Value) {
    let mut signer = person(recipient_id, 1);
    signer["tabs"] = tabs;
    let body = json!({"signers": [signer]});
    let op = ("Recipients_PutRecipients", Method::PUT);
    e.on_envelope(op, id, "/recipients", token, Some(&body))
        .await
}

/// The error code of each `recipientUpdateResults` item; empty for none.
fn update_codes(body: &Value) -> Vec<&str> {
    body["recipientUpdateResults"]
        .as_array()
        .unwrap()
        .iter()
        .map(item_code)
        .collect()
}

/// Moves the envelope to `folder`, which must succeed.
async fn move_to(e: &Env, token: &str, folder: &str, id: EnvelopeId) {
    let path = account_path(e.a.id, &format!("/folders/{folder}"));
    let body = json!({"envelopeIds": [id.to_string()]});
    let (status, _, got) = e
        .call(
            "Folders_PutFolderById",
            Method::PUT,
            &path,
            Some(token),
            Some(&body),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
}

async fn tabs_of(e: &Env, id: EnvelopeId) -> Vec<TabRow> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx
        .tabs(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
            &TabFilter::default(),
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    rows
}

async fn sources_of(e: &Env, id: EnvelopeId) -> Vec<AnchorSourceRow> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx
        .anchor_sources(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    rows
}

async fn preps_of(e: &Env, id: EnvelopeId) -> Vec<DocumentPrepRow> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx
        .document_preps(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    rows
}

/// The preparation state of document `document_id`.
async fn prep_of(e: &Env, id: EnvelopeId, document_id: u32) -> DocumentPrepRow {
    preps_of(e, id)
        .await
        .into_iter()
        .find(|p| p.document_id == document_id)
        .unwrap()
}

async fn pages_of(e: &Env, id: EnvelopeId, document_id: u32) -> Vec<PageRow> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx
        .pages(
            e.a.id,
            &e.admin_viewer(),
            id,
            document_id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    rows
}

/// The envelope's preparation state.
async fn envelope_prep(e: &Env, id: EnvelopeId) -> EnvelopePrepRow {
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
    prep
}

/// Writes the envelope's preparation state as `change` makes it.
async fn set_envelope_prep(e: &Env, id: EnvelopeId, change: impl FnOnce(&mut EnvelopePrepRow)) {
    let viewer = e.admin_viewer();
    let mut tx = e.store.begin().await.unwrap();
    let mut prep = tx
        .envelope_prep(e.a.id, &viewer, id, signxline_store::EnvelopeKind::Envelope)
        .await
        .unwrap()
        .unwrap();
    change(&mut prep);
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

/// Sets the mark of document `document_id` to `build`.
async fn set_mark(e: &Env, id: EnvelopeId, document_id: u32, build: &str) {
    let viewer = e.admin_viewer();
    let mut prep = prep_of(e, id, document_id).await;
    prep.prepared_build = Some(build.to_owned());
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.set_document_prep(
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

/// The tabs of this origin.
fn with_origin(tabs: &[TabRow], origin: TabOrigin) -> Vec<TabRow> {
    tabs.iter()
        .filter(|t| t.origin == origin)
        .cloned()
        .collect()
}

/// The tabs placed from anchors.
fn anchored(tabs: &[TabRow]) -> Vec<TabRow> {
    tabs.iter()
        .filter(|t| matches!(t.origin, TabOrigin::Anchor { .. }))
        .cloned()
        .collect()
}

/// The tabs transformed from document 1.
fn made(tabs: &[TabRow]) -> Vec<TabRow> {
    with_origin(tabs, TabOrigin::Transform { document_id: 1 })
}

/// How many prepare jobs were enqueued so far, and the version the last
/// one names.
fn prepare_jobs(e: &Env) -> (usize, u64) {
    let jobs = e.faults.enqueued(PREPARE_KIND);
    let version = jobs
        .last()
        .map_or(0, |(_, job)| job.payload["version"].as_u64().unwrap());
    (jobs.len(), version)
}

/// Every job of the run succeeded.
fn all_ok(results: &[Result<(), signxline_api::jobs::JobFailure>]) {
    assert!(results.iter().all(Result::is_ok), "{results:?}");
}

/// `GET …/documents`.
async fn get_documents(e: &Env, token: &str, id: EnvelopeId) -> Value {
    let path = account_path(e.a.id, &format!("/envelopes/{id}/documents"));
    let (status, _, body) = e
        .call(
            "Documents_GetDocuments",
            Method::GET,
            &path,
            Some(token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// `GET /envelopes/{id}?include=documents`.
async fn get_with_documents(e: &Env, token: &str, id: EnvelopeId) -> Value {
    let path = account_path(e.a.id, &format!("/envelopes/{id}?include=documents"));
    let (status, _, body) = e
        .call(
            "Envelopes_GetEnvelope",
            Method::GET,
            &path,
            Some(token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// Whether any request opened a document.
fn opened(requests: &[Recorded]) -> bool {
    requests
        .iter()
        .any(|r| r.calls.iter().any(|c| matches!(c, Call::Open)))
}

/// A draft of letter_hello whose signer 1 holds an anchor tab on `/zz/`,
/// which it does not hold, after its job ran: its error is stored.
async fn draft_with_stored_error(e: &Env, token: &str) -> EnvelopeId {
    let tabs = json!({"signHereTabs": [{"anchorString": "/zz/"}]});
    let id = create(
        e,
        token,
        &definition("created", vec![inline_doc(1, &letter_hello())], tabs),
    )
    .await;
    all_ok(&e.run_jobs().await);
    assert_eq!(
        envelope_prep(e, id).await.preparation_error,
        Some((NOT_FOUND.to_owned(), 1))
    );
    id
}

// --------------------------------------------------------------- the job

#[tokio::test]
async fn job_prepares_draft() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(
        &e,
        &token,
        &definition("created", vec![inline_doc(1, &two_pages())], json!({})),
    )
    .await;
    assert_eq!(e.read_envelope(id).await.version, 1);
    let results = e.run_jobs().await;
    assert_eq!(results.len(), 1, "{results:?}");
    all_ok(&results);

    let pages: Vec<(u32, f64, f64, u16)> = pages_of(&e, id, 1)
        .await
        .iter()
        .map(|p| (p.page, p.width, p.height, p.rotation))
        .collect();
    assert_eq!(pages, vec![(1, 612.0, 792.0, 0), (2, 792.0, 612.0, 90)]);
    let prep = prep_of(&e, id, 1).await;
    assert_eq!(prep.prepared_build.as_deref(), Some(TEST_BUILD));
    assert_eq!(prep.page_count, Some(2));
    let envelope = e.read_envelope(id).await;
    assert_eq!(envelope.version, 2);
    assert_eq!(envelope.status, EnvelopeStatus::Created);
    let records = e.audit_records(id).await;
    let last = records.last().unwrap();
    assert_eq!(last.action, "prepare");
    assert_eq!(last.actor, Actor::System);
    assert_eq!(last.details["document_ids"], "1");
    assert_eq!(last.client_ip, None);
    // The job's own write enqueues nothing.
    assert_eq!(prepare_jobs(&e).0, 1);
}

#[tokio::test]
async fn job_error_is_stored_and_answered() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft_with_stored_error(&e, &token).await;
    assert_eq!(e.read_envelope(id).await.version, 2);
    let records = e.audit_records(id).await;
    let last = records.last().unwrap();
    assert_eq!(last.action, "prepare");
    assert_eq!(last.actor, Actor::System);
    let expected = common::details(&[("error_code", NOT_FOUND), ("document_id", "1")]);
    assert_eq!(last.details, expected);
    // Storing the error enqueued no job.
    assert_eq!(prepare_jobs(&e).0, 1);

    let documents = get_documents(&e, &token, id).await;
    let details = &documents["envelopeDocuments"][0]["errorDetails"];
    assert_eq!(details["errorCode"], NOT_FOUND, "{documents}");
    let message = details["message"].as_str().unwrap();
    assert!(message.contains("document 1"), "{message}");
    assert!(!documents.to_string().contains("/zz/"), "{documents}");
    let envelope = get_with_documents(&e, &token, id).await;
    assert_eq!(
        envelope["envelopeDocuments"][0]["errorDetails"]["errorCode"], NOT_FOUND,
        "{envelope}"
    );
    assert!(envelope.get("errorDetails").is_none(), "{envelope}");

    // The next change, a tab added, clears it and enqueues a job.
    let got = put_tabs(&e, &token, id, 2, json!({"textTabs": [fixed("10", "20")]})).await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert_eq!(update_codes(&got.1), vec![""]);
    assert_eq!(envelope_prep(&e, id).await.preparation_error, None);
    let documents = get_documents(&e, &token, id).await;
    assert!(
        documents["envelopeDocuments"][0]
            .get("errorDetails")
            .is_none(),
        "{documents}"
    );
    let version = e.read_envelope(id).await.version;
    assert_eq!(prepare_jobs(&e), (2, version));
}

#[tokio::test]
async fn subject_change_clears_error() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft_with_stored_error(&e, &token).await;
    new_subject(&e, &token, id, "A new subject").await;
    assert_eq!(envelope_prep(&e, id).await.preparation_error, None);
    let documents = get_documents(&e, &token, id).await;
    assert!(
        documents["envelopeDocuments"][0]
            .get("errorDetails")
            .is_none(),
        "{documents}"
    );
    // The anchor is still pending: a job at the new version.
    assert_eq!(sources_of(&e, id).await[0].state, SourceState::Pending);
    let version = e.read_envelope(id).await.version;
    assert_eq!(prepare_jobs(&e), (2, version));
}

/// Converts a `.docx` to the PDF it holds, whatever the bytes sent.
struct ToPdf(Vec<u8>);

#[async_trait]
impl Converter for ToPdf {
    fn accepts(&self, file_extension: &str) -> bool {
        file_extension == "docx"
    }

    async fn convert(
        &self,
        _input: &ConvertInput,
        _max_bytes: u64,
    ) -> Result<axum::body::Bytes, ConvertError> {
        Ok(self.0.clone().into())
    }
}

#[tokio::test]
async fn mixed_draft_job_prepares_both() {
    let e = env_pdf_with(|state| state.converter = Arc::new(ToPdf(letter_hello()))).await;
    let token = e.token_a(&e.sender_a).await;
    let mut word = inline_doc(2, b"PK\x03\x04word text");
    word["name"] = json!("doc2.docx");
    let id = create(
        &e,
        &token,
        &definition(
            "created",
            vec![inline_doc(1, &letter_hello()), word],
            json!({"signHereTabs": [fixed("100", "100")]}),
        ),
    )
    .await;
    e.renderer.clear();
    let results = e.run_jobs().await;
    assert_eq!(results.len(), 1, "{results:?}");
    all_ok(&results);
    assert_eq!(e.read_envelope(id).await.version, 2);
    assert!(
        preps_of(&e, id)
            .await
            .iter()
            .all(|p| p.prepared_build.is_some() && p.page_count == Some(1))
    );
    assert_eq!(envelope_prep(&e, id).await, EnvelopePrepRow::default());
    assert!(!e.renderer.requests().is_empty());
}

/// A converter that is down for its first call.
#[derive(Default)]
struct Late(std::sync::atomic::AtomicBool);

#[async_trait]
impl Converter for Late {
    fn accepts(&self, file_extension: &str) -> bool {
        file_extension == "docx"
    }
    async fn convert(&self, _: &ConvertInput, _: u64) -> Result<axum::body::Bytes, ConvertError> {
        if self.0.swap(true, std::sync::atomic::Ordering::SeqCst) {
            Ok(letter_hello().into())
        } else {
            Err(ConvertError::Unreachable)
        }
    }
}

#[tokio::test]
async fn converter_outage_is_not_the_documents_fault() {
    let e = env_pdf_with(|state| state.converter = Arc::new(Late::default())).await;
    let token = e.token_a(&e.sender_a).await;
    let mut word = inline_doc(1, b"PK\x03\x04word text");
    word["name"] = json!("doc1.docx");
    let id = create(&e, &token, &definition("created", vec![word], json!({}))).await;
    let job = e.faults.enqueued(PREPARE_KIND).pop().unwrap().1;
    assert!(prepare_job(&e.api, &job.payload).await.is_err());
    assert_eq!(envelope_prep(&e, id).await, EnvelopePrepRow::default());
    assert_eq!(e.read_envelope(id).await.version, 1);
    prepare_job(&e.api, &job.payload).await.unwrap();
    assert_eq!(preps_of(&e, id).await[0].page_count, Some(1));
}

// ------------------------------------------------------------- the marks

#[tokio::test]
async fn send_reuses_prepared_documents() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(
        &e,
        &token,
        &definition("created", vec![inline_doc(1, &letter_hello())], json!({})),
    )
    .await;
    all_ok(&e.run_jobs().await);
    e.renderer.clear();
    let (status, got) = send(&e, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let requests = e.renderer.requests();
    assert!(requests.is_empty(), "{requests:?}");
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Sent);
}

#[tokio::test]
async fn other_build_prepares_again_on_draft() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(
        &e,
        &token,
        &definition("created", vec![inline_doc(1, &letter_hello())], json!({})),
    )
    .await;
    all_ok(&e.run_jobs().await);
    set_mark(&e, id, 1, "build-A").await;
    e.renderer.clear();
    let (status, got) = send(&e, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let requests = e.renderer.requests();
    assert!(opened(&requests), "{requests:?}");
    let prep = prep_of(&e, id, 1).await;
    assert_eq!(prep.prepared_build.as_deref(), Some(TEST_BUILD));
}

/// Task 11 adds `POST …/tabs`; the same path runs here through a new
/// recipient's fixed tab (Task 9d).
#[tokio::test]
async fn any_build_counts_after_send() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(
        &e,
        &token,
        &definition("sent", vec![inline_doc(1, &letter_hello())], json!({})),
    )
    .await;
    set_mark(&e, id, 1, "build-A").await;
    e.renderer.clear();
    let mut three = person(3, 2);
    three["tabs"] = json!({"signHereTabs": [fixed("100", "100")]});
    let body = json!({"signers": [three]});
    let op = ("Recipients_PostRecipients", Method::POST);
    let (status, got) = e
        .on_envelope(op, id, "/recipients", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    let codes: Vec<&str> = got["signers"]
        .as_array()
        .unwrap()
        .iter()
        .map(item_code)
        .collect();
    assert_eq!(codes, vec![""]);
    let requests = e.renderer.requests();
    assert!(!opened(&requests), "{requests:?}");
    let placed = with_origin(&tabs_of(&e, id).await, TabOrigin::Fixed);
    assert_eq!(placed.len(), 1, "{placed:?}");
    assert_eq!(placed[0].recipient_id, 3);
}

// ------------------------------------------------------ the clearing table

/// Row: a document added, replaced or deleted.
#[tokio::test]
async fn document_change_resets_anchors_and_mark() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let bytes = pdf(&[Page::with_text("Sign /sn1/ here")]);
    let group = json!({"documentId": "2", "groupName": "g", "radios": [
        {"anchorString": "/sn1/", "value": "a"},
    ]});
    let tabs = json!({
        "signHereTabs": [{"anchorString": "/sn1/"}],
        "radioGroupTabs": [group],
    });
    let id = create(
        &e,
        &token,
        &definition(
            "created",
            vec![inline_doc(1, &bytes), inline_doc(2, &bytes)],
            tabs,
        ),
    )
    .await;
    all_ok(&e.run_jobs().await);
    let sources = sources_of(&e, id).await;
    assert_eq!(sources.len(), 2, "{sources:?}");
    let sign = sources
        .iter()
        .find(|s| s.group_tab_id.is_none())
        .unwrap()
        .clone();
    let group_id = sources.iter().find_map(|s| s.group_tab_id).unwrap();
    let signs = |tabs: &[TabRow]| -> Vec<TabRow> {
        tabs.iter()
            .filter(|t| {
                t.origin
                    == TabOrigin::Anchor {
                        source_id: sign.source_id,
                    }
            })
            .cloned()
            .collect()
    };
    let radios = |tabs: &[TabRow]| -> Vec<TabRow> {
        tabs.iter()
            .filter(|t| t.tab_type == TabKind::Radio)
            .cloned()
            .collect()
    };
    let before = tabs_of(&e, id).await;
    let placed = signs(&before);
    assert_eq!(placed.len(), 2, "{before:?}");
    let first = placed.iter().find(|t| t.document_id == Some(1)).unwrap();
    assert_eq!(first.tab_id, sign.source_id);
    let second = placed.iter().find(|t| t.document_id == Some(2)).unwrap();
    let second_id = second.tab_id;
    assert_eq!(radios(&before).len(), 1, "{before:?}");
    assert!(!pages_of(&e, id, 2).await.is_empty());

    // Replace document 2.
    let body = json!({"documents": [inline_doc(2, &bytes)]});
    let op = ("Documents_PutDocuments", Method::PUT);
    let (status, got) = e
        .on_envelope(op, id, "/documents", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let prep = prep_of(&e, id, 2).await;
    assert_eq!(prep.prepared_build, None);
    assert_eq!(prep.page_count, None);
    assert!(pages_of(&e, id, 2).await.is_empty());
    let after = tabs_of(&e, id).await;
    assert!(anchored(&after).is_empty(), "{after:?}");
    assert!(
        sources_of(&e, id)
            .await
            .iter()
            .all(|s| s.state == SourceState::Pending)
    );
    let groups: Vec<&TabRow> = after
        .iter()
        .filter(|t| t.tab_type == TabKind::Tab(TabType::RadioGroup))
        .collect();
    assert_eq!(groups.len(), 1, "{after:?}");
    assert_eq!(groups[0].tab_id, group_id);
    let version = e.read_envelope(id).await.version;
    assert_eq!(prepare_jobs(&e), (2, version));

    all_ok(&e.run_jobs().await);
    let again = tabs_of(&e, id).await;
    let placed = signs(&again);
    assert_eq!(placed.len(), 2, "{again:?}");
    let first = placed.iter().find(|t| t.document_id == Some(1)).unwrap();
    assert_eq!(first.tab_id, sign.source_id);
    let second = placed.iter().find(|t| t.document_id == Some(2)).unwrap();
    assert_ne!(second.tab_id, second_id);
    assert_ne!(second.tab_id, sign.source_id);
    let placed_radios = radios(&again);
    assert_eq!(placed_radios.len(), 1, "{again:?}");
    assert_eq!(placed_radios[0].parent_tab_id, Some(group_id));
    assert_eq!(placed_radios[0].document_id, Some(2));

    // Delete document 2: the group, its radios and their sources go.
    let body = json!({"documents": [{"documentId": "2"}]});
    let op = ("Documents_DeleteDocuments", Method::DELETE);
    let (status, got) = e
        .on_envelope(op, id, "/documents", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let left = tabs_of(&e, id).await;
    assert!(
        left.iter().all(
            |t| t.tab_type != TabKind::Tab(TabType::RadioGroup) && t.tab_type != TabKind::Radio
        ),
        "{left:?}"
    );
    let sources = sources_of(&e, id).await;
    assert_eq!(sources.len(), 1, "{sources:?}");
    assert_eq!(sources[0].source_id, sign.source_id);
}

/// The preparation's own write goes around the clearing table and
/// enqueues no job (spec §9.2).
#[tokio::test]
async fn own_writes_enqueue_nothing() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let form = Doc::new(vec![Page::default()])
        .field(text_field(
            "Agreement",
            1,
            [300.0, 600.0, 400.0, 620.0],
            Some("12"),
        ))
        .build();
    let mut tab = fixed("10", "20");
    tab["tabLabel"] = json!("Agreement");
    let id = create(
        &e,
        &token,
        &definition(
            "created",
            vec![transformed(1, &form)],
            json!({"numberTabs": [tab]}),
        ),
    )
    .await;
    assert_eq!(prepare_jobs(&e).0, 1);
    let results = e.run_jobs().await;
    assert_eq!(results.len(), 1, "{results:?}");
    all_ok(&results);

    let sender = with_origin(&tabs_of(&e, id).await, TabOrigin::Fixed);
    assert_eq!(sender.len(), 1, "{sender:?}");
    assert_eq!(sender[0].value, "12");
    let prep = prep_of(&e, id, 1).await;
    assert_eq!(prep.prepared_build.as_deref(), Some(TEST_BUILD));
    assert_eq!(e.read_envelope(id).await.version, 2);
    // Nothing enqueued by the job's write, and none queued.
    assert_eq!(prepare_jobs(&e).0, 1);
    assert_eq!(e.due_prepare_jobs().await, 0);
}

/// A preparer that answers the whole work yet marks nothing: every document
/// without pages, every pending source absent (each may be, here). Its
/// write is not empty (the sources' states), yet the document stays
/// unmarked, so the enqueue rule would find work left unprepared.
struct Unmarking(std::sync::atomic::AtomicUsize);

#[async_trait]
impl Preparer for Unmarking {
    async fn prepare(&self, work: &PrepareWork) -> Result<Preparation, (ApiError, u32)> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let documents = work
            .documents
            .iter()
            .map(|d| Prepared {
                document_id: d.input.document_id,
                pages: Vec::new(),
            })
            .collect();
        Ok(Preparation {
            documents,
            absent_sources: work.sources.iter().map(|s| s.source_id).collect(),
            ..Preparation::default()
        })
    }
}

/// The system's write is never a caller's change (spec §9.2): even one
/// that leaves a document unmarked enqueues no job. Without the
/// `is_caller()` gate in `write.rs`, the job's write (a draft before and
/// after, with its `prepare` event) would run the enqueue rule, find
/// document 1 unmarked and enqueue a job at version 2.
#[tokio::test]
async fn system_write_enqueues_nothing() {
    let preparer = Arc::new(Unmarking(std::sync::atomic::AtomicUsize::new(0)));
    let as_preparer: Arc<dyn Preparer> = preparer.clone();
    let e = env_full(ApiConfig::default(), Some(as_preparer)).await;
    let token = e.token_a(&e.sender_a).await;
    let tab = json!({"anchorString": "/zz/", "anchorIgnoreIfNotPresent": "true"});
    let id = create(
        &e,
        &token,
        &definition(
            "created",
            vec![inline_doc(1, &letter_hello())],
            json!({"signHereTabs": [tab]}),
        ),
    )
    .await;
    assert_eq!(prepare_jobs(&e), (1, 1));
    assert_eq!(sources_of(&e, id).await[0].state, SourceState::Pending);

    let results = e.run_jobs().await;
    assert_eq!(results.len(), 1, "{results:?}");
    all_ok(&results);
    assert_eq!(preparer.0.load(std::sync::atomic::Ordering::SeqCst), 1);
    // The job wrote: the source is absent, the version went up, and its
    // `prepare` event is the system's; the document is still unmarked.
    assert_eq!(sources_of(&e, id).await[0].state, SourceState::Absent);
    assert_eq!(e.read_envelope(id).await.version, 2);
    let records = e.audit_records(id).await;
    let last = records.last().unwrap();
    assert_eq!(last.action, "prepare");
    assert_eq!(last.actor, Actor::System);
    let prep = prep_of(&e, id, 1).await;
    assert_eq!(prep.prepared_build, None);
    assert_eq!(prep.page_count, None);
    // Yet no job was enqueued by that write, and none is queued.
    assert_eq!(prepare_jobs(&e).0, 1);
    assert_eq!(e.due_prepare_jobs().await, 0);

    // A caller's change in the same state does enqueue one: the rule sees
    // the unmarked document.
    new_subject(&e, &token, id, "A caller's change").await;
    let version = e.read_envelope(id).await.version;
    assert_eq!(version, 3);
    assert_eq!(prepare_jobs(&e), (2, version));
}

/// Row: a non-transformed tab added on an envelope with a transform
/// document clears only the mark; the next preparation replaces the
/// transformed tabs and the working copy in its own write.
#[tokio::test]
async fn sender_tab_added_remakes_transformed() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(
        &e,
        &token,
        &definition("created", vec![transformed(1, &form_pdf())], json!({})),
    )
    .await;
    all_ok(&e.run_jobs().await);
    let before = made(&tabs_of(&e, id).await);
    assert!(!before.is_empty());
    let first = prep_of(&e, id, 1).await.working_blob_id.unwrap();
    let first_meta = e.read_blob_meta(first).await.unwrap();

    let got = put_tabs(&e, &token, id, 1, json!({"textTabs": [fixed("10", "20")]})).await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert_eq!(update_codes(&got.1), vec![""]);
    // Only the mark goes.
    let prep = prep_of(&e, id, 1).await;
    assert_eq!(prep.prepared_build, None);
    assert_eq!(prep.working_blob_id, Some(first));
    assert_eq!(made(&tabs_of(&e, id).await), before);

    all_ok(&e.run_jobs().await);
    let after = made(&tabs_of(&e, id).await);
    assert!(!after.is_empty());
    let ids = |tabs: &[TabRow]| tabs.iter().map(|t| t.tab_id).collect::<Vec<_>>();
    for tab in ids(&after) {
        assert!(!ids(&before).contains(&tab), "{after:?}");
    }
    let prep = prep_of(&e, id, 1).await;
    assert_eq!(prep.prepared_build.as_deref(), Some(TEST_BUILD));
    let now = prep.working_blob_id.unwrap();
    assert_ne!(now, first);
    assert!(e.read_blob_meta(now).await.is_some());
    assert!(e.read_blob_meta(first).await.is_none());
    assert!(!e.blob_dir.join(&first_meta.storage_key).exists());
    // Exactly one working copy is left for the document: the account's
    // objects are the original and that one copy, nothing else.
    let original = e.read_documents(id).await[0].blob_id;
    assert!(e.read_blob_meta(original).await.is_some());
    assert_eq!(e.blob_count(), 2);
}

/// Caches an image of page 1 of `working`, the current working copy of
/// document 1, as `tests/prepare.rs` does (the page operations come only
/// in Task 12). Returns the image's meta.
async fn cache_image(e: &Env, id: EnvelopeId, working: &BlobMeta) -> BlobMeta {
    let image = e
        .api
        .blobs
        .put(&e.a, "image/png", b"not-a-real-png")
        .await
        .unwrap();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_blob_meta(&image).await.unwrap();
    let row = PageImageRow {
        envelope_id: id,
        document_id: 1,
        rendered_blob_id: working.id,
        page: 1,
        width: 100,
        height: 129,
        blob_id: image.id,
    };
    assert!(
        tx.insert_page_image_if_current(
            e.a.id,
            &e.admin_viewer(),
            id,
            &row,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    image
}

/// A draft whose document 1 (`form_pdf`, transformed) the job prepared,
/// beside document 2, with an image of its working copy cached. Returns
/// the envelope, the working copy's meta and the image's.
async fn transformed_with_image(e: &Env, token: &str) -> (EnvelopeId, BlobMeta, BlobMeta) {
    let documents = vec![transformed(1, &form_pdf()), inline_doc(2, &letter_hello())];
    let id = create(e, token, &definition("created", documents, json!({}))).await;
    all_ok(&e.run_jobs().await);
    assert!(!made(&tabs_of(e, id).await).is_empty());
    let working = prep_of(e, id, 1).await.working_blob_id.unwrap();
    let working = e.read_blob_meta(working).await.unwrap();
    let image = cache_image(e, id, &working).await;
    (id, working, image)
}

/// The blob rows and objects of `metas` are all gone.
async fn assert_gone(e: &Env, metas: &[&BlobMeta]) {
    for meta in metas {
        assert!(e.read_blob_meta(meta.id).await.is_none(), "{:?}", meta.id);
        assert!(
            !e.blob_dir.join(&meta.storage_key).exists(),
            "{:?}",
            meta.id
        );
    }
}

/// Row: a document replaced or deleted takes its working copy and cached
/// images in the change's own transaction (`take_derived_blobs`, `All`,
/// before `replace_document` or `delete_document`): nothing prepared from
/// the old content is kept, and the next preparation reads the new bytes.
#[tokio::test]
async fn document_change_takes_working_copy() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;

    // (a) Replaced, by new bytes without `transformPdfFields`.
    let (id, working, image) = transformed_with_image(&e, &token).await;
    let fresh = letter_hello();
    let body = json!({"documents": [inline_doc(1, &fresh)]});
    let op = ("Documents_PutDocuments", Method::PUT);
    let (status, got) = e
        .on_envelope(op, id, "/documents", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    // Right after the change, before any job.
    let prep = prep_of(&e, id, 1).await;
    assert_eq!(prep.working_blob_id, None);
    assert_eq!(prep.prepared_build, None);
    assert_eq!(prep.page_count, None);
    assert!(pages_of(&e, id, 1).await.is_empty());
    assert!(made(&tabs_of(&e, id).await).is_empty());
    assert_gone(&e, &[&working, &image]).await;

    // The next preparation reads the new bytes, and so does the send.
    e.renderer.clear();
    all_ok(&e.run_jobs().await);
    let requests = e.renderer.requests();
    assert!(!requests.is_empty());
    // As it came, and then its flattened copy.
    let flat = signxline_pdf::Document::open(fresh.clone())
        .unwrap()
        .flatten()
        .unwrap()
        .bytes;
    assert_eq!(requests[0].document.to_vec(), fresh);
    for request in &requests[1..] {
        assert!(request.document.to_vec() == flat, "{request:?}");
    }
    let (status, got) = send(&e, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    for request in e.renderer.requests() {
        let sent = request.document.to_vec();
        assert!(sent == fresh || sent == flat, "{request:?}");
    }
    let documents = e.read_documents(id).await;
    let one = documents.iter().find(|d| d.document_id == 1).unwrap();
    assert_eq!(e.read_content(one).await, fresh);
    if let Some(copy) = prep_of(&e, id, 1).await.working_blob_id {
        assert_ne!(copy, working.id);
    }

    // (b) Deleted, on a second draft that keeps document 2.
    let (id, working, image) = transformed_with_image(&e, &token).await;
    let body = json!({"documents": [{"documentId": "1"}]});
    let op = ("Documents_DeleteDocuments", Method::DELETE);
    let (status, got) = e
        .on_envelope(op, id, "/documents", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_gone(&e, &[&working, &image]).await;
    assert!(made(&tabs_of(&e, id).await).is_empty());
    assert!(preps_of(&e, id).await.iter().all(|p| p.document_id == 2));
}

/// Prepares the draft `id` (document 1, `form_pdf`, transformed) as a
/// direct `WorkerPreparer` run, writes its working copy and its mark, then
/// clears the mark, as `tests/prepare.rs` does; then caches an image of the
/// working copy. Returns the working copy's and the image's metas.
async fn prepared_with_image(e: &Env, id: EnvelopeId) -> (BlobMeta, BlobMeta) {
    let renderer: Arc<dyn Renderer> = e.renderer.clone();
    let preparer = WorkerPreparer::new(renderer, BuildId::new(TEST_BUILD));
    let mut work = PrepareWork::of(&[]);
    work.mode = PrepareMode::Job;
    work.documents.push(DocumentWork {
        input: PreparedInput {
            document_id: 1,
            file_extension: "pdf".to_owned(),
            bytes: form_pdf().into(),
        },
        transform: true,
        assign_to: None,
        prepared: false,
        pages: None,
    });
    work.recipients = vec![RecipientRef {
        recipient_id: 1,
        signer: true,
        routing_order: 1,
    }];
    let prepared = preparer.prepare(&work).await.unwrap();
    let bytes = prepared.working_copies[0].1.clone().unwrap();
    let first = e
        .api
        .blobs
        .put(&e.a, "application/pdf", &bytes)
        .await
        .unwrap();
    let image = e
        .api
        .blobs
        .put(&e.a, "image/png", b"not-a-real-png")
        .await
        .unwrap();
    let viewer = e.admin_viewer();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_blob_meta(&first).await.unwrap();
    tx.insert_blob_meta(&image).await.unwrap();
    let mut prep = tx
        .document_preps(e.a.id, &viewer, id, signxline_store::EnvelopeKind::Envelope)
        .await
        .unwrap()
        .remove(0);
    prep.working_blob_id = Some(first.id);
    assert!(
        tx.set_document_prep(
            e.a.id,
            &viewer,
            id,
            &prep,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    let row = PageImageRow {
        envelope_id: id,
        document_id: 1,
        rendered_blob_id: first.id,
        page: 1,
        width: 100,
        height: 129,
        blob_id: image.id,
    };
    assert!(
        tx.insert_page_image_if_current(
            e.a.id,
            &viewer,
            id,
            &row,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    (first, image)
}

/// The page operations come only in Task 12, so the image is put as
/// `tests/prepare.rs` puts it.
#[tokio::test]
async fn retransform_with_cached_image_by_job() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(
        &e,
        &token,
        &definition("created", vec![transformed(1, &form_pdf())], json!({})),
    )
    .await;
    let original = e.read_documents(id).await[0].blob_id;
    let (first, image) = prepared_with_image(&e, id).await;
    let got = put_tabs(&e, &token, id, 2, json!({"textTabs": [fixed("10", "20")]})).await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert_eq!(update_codes(&got.1), vec![""]);
    // The job of the create (version 1) ends at once; that of the change
    // transforms again.
    all_ok(&e.run_jobs().await);
    for meta in [&first, &image] {
        assert!(e.read_blob_meta(meta.id).await.is_none());
        assert!(!e.blob_dir.join(&meta.storage_key).exists());
    }
    let prep = prep_of(&e, id, 1).await;
    assert_eq!(prep.prepared_build.as_deref(), Some(TEST_BUILD));
    let now = prep.working_blob_id.unwrap();
    assert_ne!(now, first.id);
    assert!(e.read_blob_meta(now).await.is_some());

    // The draft purged leaves no `blob` row of it.
    move_to(&e, &token, "recyclebin", id).await;
    let (_, job) = e.faults.enqueued(PURGE_KIND).pop().unwrap();
    let later = e.read_envelope(id).await.deleted_at.unwrap() + time::Duration::days(400);
    let retention = draft_retention(&e.api.config);
    purge(&*e.api.store, &e.api.blobs, &job.payload, retention, later)
        .await
        .unwrap();
    for blob in [original, now, first.id, image.id] {
        assert!(e.read_blob_meta(blob).await.is_none());
    }
}

/// Row: an anchor tab added leaves its source `pending`, and the draft gets
/// a job.
#[tokio::test]
async fn anchor_tab_added_is_pending() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(
        &e,
        &token,
        &definition("created", vec![inline_doc(1, &two_pages())], json!({})),
    )
    .await;
    all_ok(&e.run_jobs().await);
    let tabs = json!({"signHereTabs": [{"anchorString": "/sn1/"}]});
    let got = put_tabs(&e, &token, id, 2, tabs).await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert_eq!(update_codes(&got.1), vec![""]);
    let sources = sources_of(&e, id).await;
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].state, SourceState::Pending);
    assert!(anchored(&tabs_of(&e, id).await).is_empty());
    let version = e.read_envelope(id).await.version;
    assert_eq!(prepare_jobs(&e), (2, version));

    all_ok(&e.run_jobs().await);
    assert_eq!(sources_of(&e, id).await[0].state, SourceState::Placed);
    assert_eq!(anchored(&tabs_of(&e, id).await).len(), 2);
}

/// Row: a fixed tab added is checked at once against the stored pages.
#[tokio::test]
async fn fixed_tab_checked_at_once() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(
        &e,
        &token,
        &definition("created", vec![inline_doc(1, &letter_hello())], json!({})),
    )
    .await;
    all_ok(&e.run_jobs().await);
    assert!(!pages_of(&e, id, 1).await.is_empty());
    let version = e.read_envelope(id).await.version;

    let got = put_tabs(&e, &token, id, 2, json!({"textTabs": [fixed("700", "20")]})).await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert_eq!(update_codes(&got.1), vec![BAD]);
    assert!(tabs_of(&e, id).await.is_empty());
    assert_eq!(e.read_envelope(id).await.version, version);

    let got = put_tabs(&e, &token, id, 2, json!({"textTabs": [fixed("100", "20")]})).await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert_eq!(update_codes(&got.1), vec![""]);
    let tabs = tabs_of(&e, id).await;
    assert_eq!(tabs.len(), 1, "{tabs:?}");
    assert_eq!(tabs[0].recipient_id, 2);
    assert_eq!(tabs[0].position.unwrap().x, 100);
}

/// Row: a recipient added or deleted, or its routing order changed, takes
/// each transform document's working copy and transformed tabs in the
/// change's own transaction (spec §7.5).
#[tokio::test]
async fn recipient_change_marks_transform_documents() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(
        &e,
        &token,
        &definition("created", vec![transformed(1, &form_pdf())], json!({})),
    )
    .await;
    all_ok(&e.run_jobs().await);
    assert!(!made(&tabs_of(&e, id).await).is_empty());
    let first = prep_of(&e, id, 1).await.working_blob_id.unwrap();

    let body = json!({"signers": [person(3, 2)]});
    let op = ("Recipients_PostRecipients", Method::POST);
    let (status, got) = e
        .on_envelope(op, id, "/recipients", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    // Right after the change, before any job.
    assert!(made(&tabs_of(&e, id).await).is_empty());
    let prep = prep_of(&e, id, 1).await;
    assert_eq!(prep.working_blob_id, None);
    assert_eq!(prep.prepared_build, None);
    assert!(e.read_blob_meta(first).await.is_none());

    all_ok(&e.run_jobs().await);
    let again = made(&tabs_of(&e, id).await);
    assert!(!again.is_empty());
    assert!(again.iter().all(|t| t.recipient_id == 1), "{again:?}");
    assert!(prep_of(&e, id, 1).await.working_blob_id.is_some());

    // Recipient 1 deleted: the tabs are made again for the first signer.
    let body = json!({"signers": [person(1, 1)]});
    let op = ("Recipients_DeleteRecipients", Method::DELETE);
    let (status, got) = e
        .on_envelope(op, id, "/recipients", &token, Some(&body))
        .await;
    assert!(status.is_success(), "{status}: {got}");
    assert!(made(&tabs_of(&e, id).await).is_empty());
    all_ok(&e.run_jobs().await);
    let remade = made(&tabs_of(&e, id).await);
    assert!(!remade.is_empty());
    assert!(remade.iter().all(|t| t.recipient_id == 2), "{remade:?}");
}

/// Row: anything else (the subject) clears no mark, page or tab.
#[tokio::test]
async fn subject_change_clears_nothing() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let tabs = json!({"signHereTabs": [{"anchorString": "/sn1/"}, fixed("10", "20")]});
    let id = create(
        &e,
        &token,
        &definition("created", vec![inline_doc(1, &two_pages())], tabs),
    )
    .await;
    all_ok(&e.run_jobs().await);
    let (preps, pages, tabs, sources) = (
        preps_of(&e, id).await,
        pages_of(&e, id, 1).await,
        tabs_of(&e, id).await,
        sources_of(&e, id).await,
    );
    assert_eq!(anchored(&tabs).len(), 2);
    new_subject(&e, &token, id, "Another subject").await;
    assert_eq!(preps_of(&e, id).await, preps);
    assert_eq!(pages_of(&e, id, 1).await, pages);
    assert_eq!(tabs_of(&e, id).await, tabs);
    assert_eq!(sources_of(&e, id).await, sources);
    // Nothing is left unprepared: no job.
    assert_eq!(prepare_jobs(&e).0, 1);
}

// ------------------------------------------------------------- the block

#[tokio::test]
async fn blocked_draft_cannot_send() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(
        &e,
        &token,
        &definition("created", vec![inline_doc(1, &letter_hello())], json!({})),
    )
    .await;
    // As the migration leaves a draft that asked for the transform.
    set_envelope_prep(&e, id, |prep| {
        prep.preparation_error = Some((BAD.to_owned(), 1));
        prep.preparation_blocked = true;
    })
    .await;
    let blocked = envelope_prep(&e, id).await;

    let got = send(&e, &token, id).await;
    assert_code(&got, BAD);
    let message = got.1["message"].as_str().unwrap_or("");
    assert!(message.contains("document 1"), "{}", got.1);
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Created);

    // Neither a tab added nor a subject change clears it.
    let got = put_tabs(&e, &token, id, 2, json!({"textTabs": [fixed("10", "20")]})).await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert_eq!(update_codes(&got.1), vec![""]);
    assert_eq!(envelope_prep(&e, id).await, blocked);
    new_subject(&e, &token, id, "Still blocked").await;
    assert_eq!(envelope_prep(&e, id).await, blocked);
    assert_code(&send(&e, &token, id).await, BAD);

    // Replacing the document clears it.
    let body = json!({"documents": [inline_doc(1, &letter_hello())]});
    let op = ("Documents_PutDocuments", Method::PUT);
    let (status, got) = e
        .on_envelope(op, id, "/documents", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let prep = envelope_prep(&e, id).await;
    assert!(!prep.preparation_blocked);
    assert_eq!(prep.preparation_error, None);
    let (status, got) = send(&e, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Sent);
}

/// A document sent before this plan has no stored page; Task 12 tests that
/// a read then stores them.
#[tokio::test]
async fn pre_plan_sent_envelope_has_no_pages() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(
        &e,
        &token,
        &definition("sent", vec![inline_doc(1, &letter_hello())], json!({})),
    )
    .await;
    let viewer = e.admin_viewer();
    let mut prep = prep_of(&e, id, 1).await;
    prep.prepared_build = None;
    prep.page_count = None;
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.set_document_prep(
            e.a.id,
            &viewer,
            id,
            &prep,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    assert!(
        tx.delete_pages(
            e.a.id,
            &viewer,
            id,
            1,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
            > 0
    );
    tx.commit().await.unwrap();

    let documents = get_documents(&e, &token, id).await;
    assert!(
        documents["envelopeDocuments"][0].get("pages").is_none(),
        "{documents}"
    );
}

// ---------------------------------------------- folders and custom fields

#[tokio::test]
async fn recycle_bin_and_jobs() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(
        &e,
        &token,
        &definition("created", vec![inline_doc(1, &letter_hello())], json!({})),
    )
    .await;
    assert_eq!(prepare_jobs(&e), (1, 1));
    move_to(&e, &token, "recyclebin", id).await;
    assert_eq!(prepare_jobs(&e).0, 1);
    let version = e.read_envelope(id).await.version;
    let records = e.audit_records(id).await.len();

    // The job queued before the move ends at once, without a write.
    e.renderer.clear();
    all_ok(&e.run_jobs().await);
    assert_eq!(e.read_envelope(id).await.version, version);
    assert_eq!(e.audit_records(id).await.len(), records);
    assert!(e.renderer.requests().is_empty());
    assert_eq!(prep_of(&e, id, 1).await.prepared_build, None);

    // A restore enqueues a job at the new version.
    move_to(&e, &token, "sentitems", id).await;
    let version = e.read_envelope(id).await.version;
    assert_eq!(prepare_jobs(&e), (2, version));
    all_ok(&e.run_jobs().await);
    let prep = prep_of(&e, id, 1).await;
    assert_eq!(prep.prepared_build.as_deref(), Some(TEST_BUILD));
}

#[tokio::test]
async fn custom_field_change_follows_the_rules() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft_with_stored_error(&e, &token).await;
    let body = json!({"textCustomFields": [{"name": "B", "value": "b"}]});
    let op = ("CustomFields_PostCustomFields", Method::POST);
    let (status, got) = e
        .on_envelope(op, id, "/custom_fields", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(envelope_prep(&e, id).await.preparation_error, None);
    let version = e.read_envelope(id).await.version;
    assert_eq!(prepare_jobs(&e), (2, version));
}

// ------------------------------------------- the values fields gave tabs

/// A one-page form with one text field.
fn one_field(name: &str, value: Option<&str>) -> Vec<u8> {
    Doc::new(vec![Page::with_text("Hello")])
        .field(text_field(name, 1, [72.0, 600.0, 272.0, 620.0], value))
        .build()
}

/// `fields` with the `tabLabel` X.
fn labelled(mut fields: Value) -> Value {
    fields["tabLabel"] = json!("X");
    fields
}

/// `PUT` or `DELETE …/documents` with these documents, which must succeed;
/// then the queued jobs.
async fn change_documents(e: &Env, token: &str, id: EnvelopeId, method: Method, docs: Vec<Value>) {
    let name = if method == Method::PUT {
        "Documents_PutDocuments"
    } else {
        "Documents_DeleteDocuments"
    };
    let body = json!({"documents": docs});
    let (status, got) = e
        .on_envelope((name, method), id, "/documents", token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    all_ok(&e.run_jobs().await);
}

/// The value of each tab but the radio groups, by document.
async fn values_of(e: &Env, id: EnvelopeId) -> Vec<(Option<u32>, String)> {
    tabs_of(e, id)
        .await
        .into_iter()
        .map(|t| (t.document_id, t.value))
        .collect()
}

/// A document deleted with the sender's tab that carried a field's name:
/// the field of the other document makes its own tab again.
#[tokio::test]
async fn deleted_sender_tab_gives_the_field_back() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut tab = labelled(fixed("10", "20"));
    tab["documentId"] = json!("2");
    let documents = vec![
        transformed(1, &one_field("X", Some("Ada"))),
        inline_doc(2, &letter_hello()),
    ];
    let tabs = json!({"textTabs": [tab]});
    let id = create(&e, &token, &definition("created", documents, tabs)).await;
    all_ok(&e.run_jobs().await);
    assert_eq!(values_of(&e, id).await, [(Some(2), "Ada".to_owned())]);

    let gone = vec![json!({"documentId": "2"})];
    change_documents(&e, &token, id, Method::DELETE, gone).await;
    let tabs = made(&tabs_of(&e, id).await);
    assert_eq!(tabs.len(), 1, "{tabs:?}");
    assert_eq!(
        (tabs[0].label.as_str(), tabs[0].value.as_str()),
        ("X", "Ada")
    );
    let (status, got) = send(&e, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(values_of(&e, id).await, [(Some(1), "Ada".to_owned())]);
}

/// A value a field gave the sender's tab, fixed or anchored, follows the
/// field's document; the sender's own value stays.
#[tokio::test]
async fn field_value_follows_its_document() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let anchor = pdf(&[Page::with_text("Sign /sn1/ here")]);
    let mut on_two = labelled(fixed("10", "20"));
    on_two["documentId"] = json!("2");
    for tab in [on_two, labelled(json!({"anchorString": "/sn1/"}))] {
        let form = |value| transformed(1, &one_field("X", value));
        let documents = vec![form(Some("OLD")), inline_doc(2, &anchor)];
        let tabs = json!({"textTabs": [tab]});
        let id = create(&e, &token, &definition("created", documents, tabs)).await;
        all_ok(&e.run_jobs().await);
        assert_eq!(values_of(&e, id).await, [(Some(2), "OLD".to_owned())]);

        change_documents(&e, &token, id, Method::PUT, vec![form(Some("NEW"))]).await;
        assert_eq!(values_of(&e, id).await, [(Some(2), "NEW".to_owned())]);

        // A tab added clears the marks: the value comes back with them,
        // also to a tab an anchor placed before.
        let body = json!({"signHereTabs": [fixed("300", "20")]});
        let (_, got) = put_tabs(&e, &token, id, 1, body).await;
        assert_eq!(update_codes(&got), vec![""]);
        all_ok(&e.run_jobs().await);
        let value = |tabs: &[TabRow]| -> Vec<String> {
            let of_x = tabs.iter().filter(|t| t.label == "X");
            of_x.map(|t| t.value.clone()).collect()
        };
        assert_eq!(value(&tabs_of(&e, id).await), ["NEW"]);

        change_documents(&e, &token, id, Method::PUT, vec![form(None)]).await;
        assert_eq!(value(&tabs_of(&e, id).await), [""]);
        change_documents(&e, &token, id, Method::PUT, vec![form(Some("LAST"))]).await;
        assert_eq!(value(&tabs_of(&e, id).await), ["LAST"]);
        let gone = vec![json!({"documentId": "1"})];
        change_documents(&e, &token, id, Method::DELETE, gone).await;
        assert!(value(&tabs_of(&e, id).await).iter().all(String::is_empty));
        if sources_of(&e, id).await.is_empty() {
            continue;
        }
        assert_eq!(sources_of(&e, id).await[0].fields.value, "");
    }

    // The sender's value.
    let mut tab = labelled(fixed("10", "20"));
    tab["value"] = json!("mine");
    let documents = vec![transformed(1, &one_field("X", Some("OLD")))];
    let tabs = json!({"textTabs": [tab]});
    let id = create(&e, &token, &definition("created", documents, tabs)).await;
    all_ok(&e.run_jobs().await);
    let new = vec![transformed(1, &one_field("X", Some("NEW")))];
    change_documents(&e, &token, id, Method::PUT, new).await;
    assert_eq!(values_of(&e, id).await, [(Some(1), "mine".to_owned())]);
}

/// The item a field selected in the sender's list is deselected with its
/// document; the value two documents gave comes from the one that is left.
#[tokio::test]
async fn field_value_of_lists_and_two_documents() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut list = labelled(fixed("10", "20"));
    list["listItems"] = json!([{"text": "One", "value": "1"}, {"text": "Two", "value": "2"}]);
    let documents = vec![transformed(1, &one_field("X", Some("1")))];
    let tabs = json!({"listTabs": [list]});
    let id = create(&e, &token, &definition("created", documents, tabs)).await;
    all_ok(&e.run_jobs().await);
    let selected =
        |tab: &TabRow| -> Vec<bool> { tab.props.list_items.iter().map(|i| i.selected).collect() };
    assert_eq!(selected(&tabs_of(&e, id).await[0]), [true, false]);
    for (value, now) in [(Some("2"), [false, true]), (None, [false, false])] {
        let doc = vec![transformed(1, &one_field("X", value))];
        change_documents(&e, &token, id, Method::PUT, doc).await;
        let tabs = tabs_of(&e, id).await;
        assert_eq!(selected(&tabs[0]), now);
        assert_eq!(tabs[0].value, value.unwrap_or_default());
    }

    let mut tab = labelled(fixed("10", "20"));
    tab["documentId"] = json!("3");
    let same = one_field("X", Some("same"));
    let documents = vec![
        transformed(1, &same),
        transformed(2, &same),
        inline_doc(3, &letter_hello()),
    ];
    let tabs = json!({"textTabs": [tab]});
    let id = create(&e, &token, &definition("created", documents, tabs)).await;
    all_ok(&e.run_jobs().await);
    let empty = vec![transformed(1, &one_field("Y", None))];
    change_documents(&e, &token, id, Method::PUT, empty).await;
    let of_x = tabs_of(&e, id).await;
    let of_x: Vec<_> = of_x.iter().filter(|t| t.label == "X").collect();
    assert_eq!(of_x.len(), 1, "{of_x:?}");
    assert_eq!(of_x[0].value, "same");
}

/// U+0000 in a field's text fails its document on every database: one of
/// them cannot store it.
#[tokio::test]
async fn field_text_with_nul_fails_the_document() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let tabs = json!({"textTabs": [labelled(fixed("10", "20"))]});
    for (bytes, tabs) in [
        (one_field("Y", Some("A\0B")), json!({})),
        (one_field("Y\0Z", None), json!({})),
        (one_field("X", Some("A\0B")), tabs),
    ] {
        let definition = definition("created", vec![transformed(1, &bytes)], tabs);
        let id = create(&e, &token, &definition).await;
        all_ok(&e.run_jobs().await);
        let error = envelope_prep(&e, id).await.preparation_error;
        assert_eq!(error, Some((BAD.to_owned(), 1)));
        assert!(made(&tabs_of(&e, id).await).is_empty());
    }
}

/// Widgets partly off their page, wholly off it, and without a size
/// (D-0147).
#[tokio::test]
async fn widgets_off_the_page_or_without_size() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    // The page is 612 x 792 points, its origin at the bottom left here.
    let at = |name: &str, rect: [f64; 4]| {
        Doc::new(vec![Page::with_text("Hello")])
            .field(text_field(name, 1, rect, None))
            .build()
    };
    let spot = async |bytes: &[u8]| {
        let definition = definition("created", vec![transformed(1, bytes)], json!({}));
        let id = create(&e, &token, &definition).await;
        all_ok(&e.run_jobs().await);
        if let Some(error) = envelope_prep(&e, id).await.preparation_error {
            assert_eq!(error, (BAD.to_owned(), 1));
            return Err(());
        }
        let tabs = made(&tabs_of(&e, id).await);
        let spots: Vec<_> = tabs
            .iter()
            .map(|t| t.position.unwrap())
            .map(|p| (p.x, p.y, p.width, p.height))
            .collect();
        Ok(spots)
    };
    for (rect, expected) in [
        // Over the left and the top edge: the corner moves, the size stays.
        ([-5.0, 600.0, 95.0, 620.0], Ok(vec![(0, 172, 100, 20)])),
        ([72.0, 780.0, 172.0, 800.0], Ok(vec![(72, 0, 100, 20)])),
        // A corner on the page that rounds off it.
        ([611.7, 600.0, 711.7, 620.0], Ok(vec![(611, 172, 100, 20)])),
        // Beside the page.
        ([-120.0, 600.0, -20.0, 620.0], Err(())),
        ([620.0, 600.0, 720.0, 620.0], Err(())),
        // No size.
        ([72.0, 600.0, 72.0, 620.0], Ok(vec![])),
        ([72.0, 600.0, 172.0, 600.2], Ok(vec![])),
    ] {
        assert_eq!(spot(&at("plain", rect)).await, expected, "{rect:?}");
    }
    let nothing = [72.0, 600.0, 72.0, 600.0];
    assert_eq!(spot(&at("a_DocusignSignHere", nothing)).await, Err(()));
}

/// How many tabs X the fields of document 1 made.
async fn made_x(e: &Env, id: EnvelopeId) -> usize {
    let tabs = made(&tabs_of(e, id).await);
    tabs.iter().filter(|t| t.label == "X").count()
}

/// A field with the name of an optional anchor tab that is not found makes
/// its own tab, whatever values the two have, in the first preparation and
/// in each later one; so does one whose anchor a document change loses.
#[tokio::test]
async fn field_of_an_absent_anchor_makes_its_tab() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let anchor = pdf(&[Page::with_text("Sign /sn1/ here")]);
    let other = pdf(&[Page::with_text("Nothing here")]);
    for (field, sent) in [(None, ""), (Some("Ada"), ""), (Some("Ada"), "mine")] {
        let tab = json!({
            "anchorString": "/sn1/", "anchorIgnoreIfNotPresent": "true",
            "tabLabel": "X", "value": sent,
        });
        let tabs = json!({"textTabs": [tab]});
        let documents = |second: &[u8]| {
            vec![
                transformed(1, &one_field("X", field)),
                inline_doc(2, second),
            ]
        };
        // Sent at once.
        let id = create(
            &e,
            &token,
            &definition("sent", documents(&other), tabs.clone()),
        )
        .await;
        assert_eq!(made_x(&e, id).await, 1, "{field:?} {sent}");

        let id = create(&e, &token, &definition("created", documents(&other), tabs)).await;
        all_ok(&e.run_jobs().await);
        assert_eq!(made_x(&e, id).await, 1, "{field:?} {sent}");
        let more = json!({"signHereTabs": [fixed("300", "20")]});
        let (_, got) = put_tabs(&e, &token, id, 1, more).await;
        assert_eq!(update_codes(&got), vec![""]);
        all_ok(&e.run_jobs().await);
        assert_eq!(made_x(&e, id).await, 1);

        // Found, and lost again.
        for (bytes, expected) in [(&anchor, 0), (&other, 1)] {
            let put = vec![inline_doc(2, bytes)];
            change_documents(&e, &token, id, Method::PUT, put).await;
            assert_eq!(made_x(&e, id).await, expected);
            let placed = anchored(&tabs_of(&e, id).await).len();
            assert_eq!(placed, 1 - expected);
        }
        let (status, got) = send(&e, &token, id).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        assert_eq!(made_x(&e, id).await, 1);
    }
}
