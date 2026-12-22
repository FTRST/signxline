//! Create, get, update and list envelopes (Plan 1.3 Tasks 7 and 8; spec
//! §8.1, §8.2, §8.3, §8.4, §8.6, §8.8, §9.3; D-0004, D-0005, D-0006, D-0130,
//! D-0134, D-0137): JSON and multipart create, the limits, blob clean-up,
//! preparation and its budget, the refused and ignored fields, `GET` with
//! `include`; send, void, resend and draft edits with their audit events and
//! lost writes; the list and its filters.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::{CommitMode, Env, REST_HOST, account_path, env, env_full, env_with, error_code, t0};
use serde_json::{Value, json};
use signxline_api::fields::{IGNORED_ON_CREATE, REFUSED_FIELDS};
use signxline_api::model::{DocumentInput, EnvelopeDefinition};
use signxline_api::recipients::RecipientInput;
use signxline_api::{ApiConfig, ApiError, ApiState, Prepared, PreparedInput, Preparer};
use signxline_core::audit::{Actor, AuditRecord, verify_chain};
use signxline_core::envelope::{EnvelopeStatus, Folder, RecipientStatus};
use signxline_core::{EnvelopeId, UserId};
use signxline_oauth::FixedClock;
use signxline_store::{
    Account, EnvelopeFilter, EnvelopeRow, RecipientRow, Role, Store, User, Viewer,
};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};
use tokio::sync::Barrier;
use tower::ServiceExt;

const CREATE: &str = "Envelopes_PostEnvelopes";
const GET: &str = "Envelopes_GetEnvelope";
const UPDATE: &str = "Envelopes_PutEnvelope";
const LIST: &str = "Envelopes_GetEnvelopes";
const STATUS_OF_MANY: &str = "Envelopes_PutStatus";
/// A value only the test sends, so that finding it means it leaked.
const MARKER: &str = "MARKER-5f3a9c71";
const BOUNDARY: &str = "sxl-test-boundary-7d2e";

// ----------------------------------------------------------------- helpers

/// `len` bytes that start with the PDF header.
fn pdf(len: usize) -> Vec<u8> {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    bytes.resize(len, b'x');
    bytes
}

fn b64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// An inline document.
fn doc(id: u32, bytes: &[u8]) -> Value {
    json!({
        "documentId": id.to_string(),
        "name": format!("doc{id}.pdf"),
        "documentBase64": b64(bytes),
    })
}

/// A listed document whose content comes in a part.
fn listed(id: u32) -> Value {
    json!({"documentId": id.to_string(), "name": format!("doc{id}.pdf")})
}

fn signer(id: u32) -> Value {
    json!({
        "recipientId": id.to_string(),
        "name": format!("Signer {id}"),
        "email": format!("signer{id}@example.test"),
    })
}

/// A multipart body: the definition, then one part per `(disposition,
/// content)`.
fn multipart<D: AsRef<str>, C: AsRef<[u8]>>(
    definition: &Value,
    parts: &[(D, C)],
) -> (String, Vec<u8>) {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Type: application/json\r\n\
             Content-Disposition: form-data; name=\"envelopeDefinition\"\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&serde_json::to_vec(definition).unwrap());
    body.extend_from_slice(b"\r\n");
    for (disposition, content) in parts {
        let disposition = disposition.as_ref();
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Type: application/pdf\r\n\
                 Content-Disposition: {disposition}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(content.as_ref());
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={BOUNDARY}"), body)
}

fn part(id: u32) -> String {
    format!("form-data; name=\"file{id}\"; filename=\"doc{id}.pdf\"; documentid={id}")
}

async fn create(e: &Env, token: &str, body: &Value) -> (StatusCode, Value) {
    let path = account_path(e.a.id, "/envelopes");
    let (status, _, body) = e
        .call(CREATE, Method::POST, &path, Some(token), Some(body))
        .await;
    (status, body)
}

async fn create_multipart(e: &Env, token: &str, body: (String, Vec<u8>)) -> (StatusCode, Value) {
    let path = account_path(e.a.id, "/envelopes");
    let (status, _, body) = e
        .call_bytes(CREATE, Method::POST, &path, Some(token), Some(body))
        .await;
    (status, body)
}

async fn get(e: &Env, token: &str, id: &str, query: &str) -> (StatusCode, Value) {
    let path = account_path(e.a.id, &format!("/envelopes/{id}{query}"));
    let (status, _, body) = e.call(GET, Method::GET, &path, Some(token), None).await;
    (status, body)
}

fn envelope_id(summary: &Value) -> EnvelopeId {
    summary["envelopeId"].as_str().unwrap().parse().unwrap()
}

fn t0_text() -> String {
    t0().format(&Rfc3339).unwrap()
}

fn keys(body: &Value) -> BTreeSet<&str> {
    body.as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect()
}

/// A refusal: `status`, `code`, and nothing stored (no envelope row, no
/// blob object).
async fn assert_refused(e: &Env, got: &(StatusCode, Value), status: StatusCode, code: &str) {
    assert_eq!(got.0, status, "{}", got.1);
    assert_eq!(error_code(&got.1), code, "{}", got.1);
    assert_eq!(e.envelope_count().await, 0, "an envelope was stored");
    assert_eq!(e.blob_count(), 0, "a blob object was left");
}

async fn read_envelope(e: &Env, id: EnvelopeId) -> EnvelopeRow {
    let mut tx = e.store.begin().await.unwrap();
    let row = tx
        .get_envelope(e.a.id, id, &e.admin_viewer())
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    row
}

async fn read_recipients(e: &Env, id: EnvelopeId) -> Vec<RecipientRow> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx.recipients(e.a.id, &e.admin_viewer(), id).await.unwrap();
    tx.rollback().await.unwrap();
    rows
}

/// The stored documents' IDs and decrypted contents.
async fn stored_documents(e: &Env, id: EnvelopeId) -> Vec<(u32, Vec<u8>)> {
    let mut tx = e.store.begin().await.unwrap();
    let docs = tx.documents(e.a.id, &e.admin_viewer(), id).await.unwrap();
    let mut out = Vec::new();
    for doc in docs {
        let meta = tx
            .get_blob_meta(e.a.id, doc.blob_id)
            .await
            .unwrap()
            .unwrap();
        out.push((doc.document_id, e.api.blobs.get(&e.a, &meta).await.unwrap()));
    }
    tx.rollback().await.unwrap();
    out
}

/// The envelope's audit actions, after checking the chain.
async fn audit_actions(e: &Env, id: EnvelopeId) -> Vec<String> {
    let records = audit_records(e, id).await;
    records.into_iter().map(|r| r.action).collect()
}

/// The envelope's audit records, after checking the chain.
async fn audit_records(e: &Env, id: EnvelopeId) -> Vec<AuditRecord> {
    let mut tx = e.store.begin().await.unwrap();
    let events = tx
        .audit_events(e.a.id, &e.admin_viewer(), id)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let chain: Vec<_> = events.iter().map(|r| (r.record.clone(), r.hash)).collect();
    assert_eq!(verify_chain(&chain), Ok(()));
    events.into_iter().map(|r| r.record).collect()
}

/// A preparer that refuses the last document.
struct FailingPreparer;

#[async_trait]
impl Preparer for FailingPreparer {
    async fn prepare(&self, docs: &[PreparedInput]) -> Result<Vec<Prepared>, (ApiError, u32)> {
        let document_id = docs.last().map_or(0, |d| d.document_id);
        Err((ApiError::UnableToLoadDocument { document_id }, document_id))
    }
}

/// A preparer that takes two seconds.
struct SlowPreparer;

#[async_trait]
impl Preparer for SlowPreparer {
    async fn prepare(&self, docs: &[PreparedInput]) -> Result<Vec<Prepared>, (ApiError, u32)> {
        tokio::time::sleep(StdDuration::from_secs(2)).await;
        Ok(docs
            .iter()
            .map(|d| Prepared {
                document_id: d.document_id,
                pages: Vec::new(),
            })
            .collect())
    }
}

// ------------------------------------------------------------------ create

#[tokio::test]
async fn create_draft_json() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let content = pdf(300);
    let body = json!({
        "emailSubject": "Please sign",
        "emailBlurb": "Thanks",
        "documents": [doc(1, &content)],
        "recipients": {"signers": [signer(1)]},
    });
    let (status, summary) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    assert_eq!(
        keys(&summary),
        BTreeSet::from(["envelopeId", "status", "statusDateTime", "uri"])
    );
    assert_eq!(summary["status"], "created");
    assert_eq!(summary["statusDateTime"], t0_text());
    let id = envelope_id(&summary);
    assert_eq!(summary["uri"], format!("/envelopes/{id}"));

    let row = read_envelope(&e, id).await;
    assert_eq!(row.status, EnvelopeStatus::Created);
    assert_eq!(row.folder, Folder::Draft);
    assert_eq!(row.sender_user_id, e.sender_a.id);
    assert_eq!(row.version, 1);
    assert_eq!(row.email_subject, "Please sign");
    assert_eq!(row.purge_state, "unpurged");
    assert_eq!(stored_documents(&e, id).await, vec![(1, content)]);
    let recipients = read_recipients(&e, id).await;
    assert_eq!(recipients.len(), 1);
    assert_eq!(recipients[0].status, RecipientStatus::Created);
    assert_eq!(audit_actions(&e, id).await, vec!["create"]);
    assert_eq!(e.envelope_count().await, 1);
    assert_eq!(e.blob_count(), 1);
}

#[tokio::test]
async fn create_draft_multipart() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let content = pdf(500);
    let definition = json!({
        "documents": [listed(1)],
        "recipients": {"signers": [signer(1)]},
    });
    let (status, summary) =
        create_multipart(&e, &token, multipart(&definition, &[(&part(1), &content)])).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    assert_eq!(summary["status"], "created");
    let id = envelope_id(&summary);
    assert_eq!(stored_documents(&e, id).await, vec![(1, content)]);
}

#[tokio::test]
async fn create_and_send() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let body = json!({
        "status": "sent",
        "documents": [doc(1, &pdf(100))],
        "recipients": {
            "signers": [signer(1)],
            "carbonCopies": [{
                "recipientId": "2", "name": "CC", "email": "cc@example.test",
                "routingOrder": "2",
            }],
        },
    });
    let (status, summary) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    assert_eq!(summary["status"], "sent");
    let id = envelope_id(&summary);

    let row = read_envelope(&e, id).await;
    assert_eq!(row.status, EnvelopeStatus::Sent);
    assert_eq!(row.folder, Folder::SentItems);
    assert_eq!(row.sent_at, Some(t0()));
    assert_eq!(row.current_routing_order, Some(1));
    let (status, envelope) = get(&e, &token, &id.to_string(), "?include=recipients").await;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    assert_eq!(envelope["status"], "sent");
    assert_eq!(envelope["sentDateTime"], t0_text());
    assert_eq!(envelope["recipients"]["currentRoutingOrder"], "1");
    assert_eq!(envelope["recipients"]["signers"][0]["status"], "sent");
    assert_eq!(
        envelope["recipients"]["carbonCopies"][0]["status"],
        "created"
    );
    assert_eq!(audit_actions(&e, id).await, vec!["create", "send"]);

    // A send without a recipient who can act is refused by the core before
    // any blob is written.
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let body = json!({"status": "sent", "documents": [doc(1, &pdf(100))]});
    let got = create(&e, &token, &body).await;
    assert_refused(&e, &got, StatusCode::BAD_REQUEST, "ENVELOPE_IS_INCOMPLETE").await;
    let body = json!({"status": "sent", "recipients": {"signers": [signer(1)]}});
    let got = create(&e, &token, &body).await;
    assert_refused(&e, &got, StatusCode::BAD_REQUEST, "ENVELOPE_IS_INCOMPLETE").await;
}

#[tokio::test]
async fn status_other_than_created_or_sent_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for status in [
        "voided",
        "completed",
        "delivered",
        "declined",
        "draft",
        "Sent",
        "",
    ] {
        let body = json!({"status": status, "documents": [doc(1, &pdf(100))]});
        let got = create(&e, &token, &body).await;
        assert_refused(
            &e,
            &got,
            StatusCode::BAD_REQUEST,
            "INVALID_REQUEST_PARAMETER",
        )
        .await;
    }
    let body = json!({"status": "created", "documents": [doc(1, &pdf(100))]});
    let (status, summary) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
}

#[tokio::test]
async fn create_over_limit_stores_nothing() {
    let config = ApiConfig {
        document_max_bytes: 1024,
        envelope_max_bytes: 2048,
        ..ApiConfig::default()
    };
    let e = env_with(config).await;
    let token = e.token_a(&e.sender_a).await;
    let one = pdf(1025);
    let three = [pdf(1000), pdf(1000), pdf(1000)];

    // Inline: one document over its limit; three over the envelope's.
    let body = json!({"documents": [doc(1, &one)]});
    let got = create(&e, &token, &body).await;
    assert_refused(&e, &got, StatusCode::PAYLOAD_TOO_LARGE, "REQUEST_TOO_LARGE").await;
    let body = json!({"documents": [doc(1, &three[0]), doc(2, &three[1]), doc(3, &three[2])]});
    let got = create(&e, &token, &body).await;
    assert_refused(&e, &got, StatusCode::PAYLOAD_TOO_LARGE, "REQUEST_TOO_LARGE").await;

    // Parts: the same.
    let definition = json!({"documents": [listed(1)]});
    let got = create_multipart(&e, &token, multipart(&definition, &[(&part(1), &one)])).await;
    assert_refused(&e, &got, StatusCode::PAYLOAD_TOO_LARGE, "REQUEST_TOO_LARGE").await;
    let definition = json!({"documents": [listed(1), listed(2), listed(3)]});
    let parts = [
        (part(1), &three[0]),
        (part(2), &three[1]),
        (part(3), &three[2]),
    ];
    let parts: Vec<(&str, &[u8])> = parts
        .iter()
        .map(|(d, c)| (d.as_str(), c.as_slice()))
        .collect();
    let got = create_multipart(&e, &token, multipart(&definition, &parts)).await;
    assert_refused(&e, &got, StatusCode::PAYLOAD_TOO_LARGE, "REQUEST_TOO_LARGE").await;

    // Inline and parts count together.
    let definition = json!({"documents": [doc(1, &three[0]), listed(2), listed(3)]});
    let got = create_multipart(&e, &token, multipart(&definition, &parts[1..])).await;
    assert_refused(&e, &got, StatusCode::PAYLOAD_TOO_LARGE, "REQUEST_TOO_LARGE").await;

    // At the document limit and under the envelope's: accepted.
    let body = json!({"documents": [doc(1, &pdf(1024)), doc(2, &pdf(1000))]});
    let (status, summary) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    assert_eq!(e.blob_count(), 2);
}

/// Lead 1 of the Task 6 review: a body over the router's limit, through the
/// real router, is `413` with the JSON error body.
#[tokio::test]
async fn create_body_over_body_limit_is_413() {
    let config = ApiConfig {
        document_max_bytes: 1000,
        envelope_max_bytes: 3000,
        ..ApiConfig::default()
    };
    let limit = config.body_limit();
    let e = env_with(config).await;
    let token = e.token_a(&e.sender_a).await;
    // `{"x":"…"}` is 8 bytes around the padding.
    let body = json!({"x": "A".repeat(limit + 1 - 8)});
    assert_eq!(serde_json::to_vec(&body).unwrap().len(), limit + 1);
    let got = create(&e, &token, &body).await;
    assert_refused(&e, &got, StatusCode::PAYLOAD_TOO_LARGE, "REQUEST_TOO_LARGE").await;

    let definition = json!({"documents": [listed(1)]});
    let big = pdf(limit + 1);
    let got = create_multipart(&e, &token, multipart(&definition, &[(&part(1), &big)])).await;
    assert_refused(&e, &got, StatusCode::PAYLOAD_TOO_LARGE, "REQUEST_TOO_LARGE").await;
}

#[tokio::test]
async fn failed_create_deletes_its_blobs() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    e.faults.fail_insert_envelope.store(true, Ordering::SeqCst);
    let body = json!({"documents": [doc(1, &pdf(100)), doc(2, &pdf(200))]});
    let (status, answer) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
    assert_eq!(answer, Value::Null);
    // The objects were there when the store was called, and are gone now.
    assert_eq!(e.faults.insert_envelope_calls.load(Ordering::SeqCst), 1);
    assert_eq!(e.faults.blobs_at_insert.load(Ordering::SeqCst), 2);
    assert_eq!(e.blob_count(), 0);
    assert_eq!(e.envelope_count().await, 0);
}

#[tokio::test]
async fn cancelled_commit_keeps_blobs() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    e.faults.set_commit(CommitMode::CommitThenHold);
    let content = pdf(400);
    let body = json!({"documents": [doc(1, &content)]});
    {
        let request = create(&e, &token, &body);
        tokio::select! {
            got = request => panic!("the request finished: {got:?}"),
            () = e.faults.committed.notified() => {}
        }
        // The request's future is dropped here, after its commit applied.
    }
    e.faults.set_commit(CommitMode::Pass);
    let mut tx = e.store.begin().await.unwrap();
    let (rows, total) = tx
        .list_envelopes(
            e.a.id,
            &e.admin_viewer(),
            &EnvelopeFilter {
                count: 10,
                ..EnvelopeFilter::default()
            },
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(total, 1);
    assert_eq!(stored_documents(&e, rows[0].id).await, vec![(1, content)]);
    assert_eq!(e.blob_count(), 1);
}

#[tokio::test]
async fn commit_error_deletes_nothing() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    e.faults.set_commit(CommitMode::Fail);
    let body = json!({"documents": [doc(1, &pdf(100)), doc(2, &pdf(100))]});
    let (status, answer) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
    assert_eq!(e.envelope_count().await, 0);
    // The commit may have applied, so no object was deleted.
    assert_eq!(e.blob_count(), 2);
}

#[tokio::test]
async fn send_failure_commits_nothing() {
    let e = env_full(ApiConfig::default(), Some(Arc::new(FailingPreparer))).await;
    let token = e.token_a(&e.sender_a).await;
    let body = json!({
        "status": "sent",
        "documents": [doc(1, &pdf(100)), doc(2, &pdf(100))],
        "recipients": {"signers": [signer(1)]},
    });
    let got = create(&e, &token, &body).await;
    assert_refused(&e, &got, StatusCode::BAD_REQUEST, "UNABLE_TO_LOAD_DOCUMENT").await;
    assert!(
        got.1["message"].as_str().unwrap().contains('2'),
        "{}",
        got.1
    );
    // A draft is not prepared.
    let body = json!({"documents": [doc(1, &pdf(100))], "recipients": {"signers": [signer(1)]}});
    let (status, summary) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
}

#[tokio::test]
async fn send_timeout_is_unable_to_load() {
    let config = ApiConfig {
        send_budget_secs: 1,
        ..ApiConfig::default()
    };
    let e = env_full(config, Some(Arc::new(SlowPreparer))).await;
    let token = e.token_a(&e.sender_a).await;
    let body = json!({
        "status": "sent",
        "documents": [doc(3, &pdf(100)), doc(5, &pdf(100))],
        "recipients": {"signers": [signer(1)]},
    });
    let got = create(&e, &token, &body).await;
    assert_refused(&e, &got, StatusCode::BAD_REQUEST, "UNABLE_TO_LOAD_DOCUMENT").await;
    assert_eq!(got.1["message"], "Document 3 could not be loaded.");
}

#[tokio::test]
async fn missing_document_content_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let body = json!({"documents": [doc(1, &pdf(100)), listed(4)]});
    let got = create(&e, &token, &body).await;
    assert_refused(&e, &got, StatusCode::BAD_REQUEST, "NO_DOCUMENT_RECEIVED").await;
    assert_eq!(got.1["message"], "No content was received for document 4.");

    let definition = json!({"documents": [listed(1), listed(2)]});
    let got = create_multipart(&e, &token, multipart(&definition, &[(&part(1), &pdf(100))])).await;
    assert_refused(&e, &got, StatusCode::BAD_REQUEST, "NO_DOCUMENT_RECEIVED").await;
    assert_eq!(got.1["message"], "No content was received for document 2.");
}

#[tokio::test]
async fn stray_part_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let content = pdf(100);
    let definition = json!({"documents": [listed(1)]});
    for parts in [
        // A part naming no listed document.
        vec![(part(1), &content), (part(9), &content)],
        // A part without a `documentid`.
        vec![("form-data; name=\"file\"".to_owned(), &content)],
        // `documentid` only inside another parameter's quoted value.
        vec![("form-data; name=\"documentid=1\"".to_owned(), &content)],
        // A disposition other than `form-data` or `file`.
        vec![("attachment; documentid=1".to_owned(), &content)],
        // One document named twice.
        vec![(part(1), &content), (part(1), &content)],
    ] {
        let parts: Vec<(&str, &[u8])> = parts
            .iter()
            .map(|(d, c)| (d.as_str(), c.as_slice()))
            .collect();
        let got = create_multipart(&e, &token, multipart(&definition, &parts)).await;
        assert_refused(
            &e,
            &got,
            StatusCode::BAD_REQUEST,
            "INVALID_REQUEST_PARAMETER",
        )
        .await;
    }
    // A listed document with both `documentBase64` and a part.
    let definition = json!({"documents": [doc(1, &content)]});
    let got = create_multipart(&e, &token, multipart(&definition, &[(&part(1), &content)])).await;
    assert_refused(
        &e,
        &got,
        StatusCode::BAD_REQUEST,
        "INVALID_REQUEST_PARAMETER",
    )
    .await;
}

#[tokio::test]
async fn multipart_file_disposition() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let (one, two) = (pdf(100), pdf(200));
    let definition = json!({"documents": [listed(1), listed(2)]});
    let parts: [(&str, &[u8]); 2] = [
        (
            "form-data; name=\"doc\"; filename=\"one.pdf\"; documentid=1",
            &one,
        ),
        ("file; filename=\"two;x.pdf\"; DocumentId=\"2\"", &two),
    ];
    let (status, summary) = create_multipart(&e, &token, multipart(&definition, &parts)).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id = envelope_id(&summary);
    assert_eq!(stored_documents(&e, id).await, vec![(1, one), (2, two)]);
}

#[tokio::test]
async fn request_debug_hides_bytes_and_code() {
    let content = format!("{MARKER}-content");
    let code = format!("{MARKER}-code");
    let definition: EnvelopeDefinition = serde_json::from_value(json!({
        "documents": [{"documentId": "1", "documentBase64": content}],
        "recipients": {"signers": [{"recipientId": "1", "accessCode": code}]},
    }))
    .unwrap();
    let shown = format!("{definition:?}");
    assert!(!shown.contains(MARKER), "{shown}");
    assert!(shown.contains("document_base64_len"), "{shown}");

    let document: DocumentInput =
        serde_json::from_value(json!({"documentBase64": content})).unwrap();
    assert!(!format!("{document:?}").contains(MARKER));
    let recipient: RecipientInput = serde_json::from_value(json!({"accessCode": code})).unwrap();
    let shown = format!("{recipient:?}");
    assert!(!shown.contains(MARKER), "{shown}");
    assert!(shown.contains("[omitted]"), "{shown}");
}

#[tokio::test]
async fn non_pdf_unsupported() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let content = pdf(100);
    for document in [
        json!({"documentId": "1", "name": "a.pdf", "fileExtension": "docx",
               "documentBase64": b64(&content)}),
        json!({"documentId": "1", "name": "a.html", "documentBase64": b64(&content)}),
    ] {
        let body = json!({"documents": [document]});
        let got = create(&e, &token, &body).await;
        assert_refused(&e, &got, StatusCode::BAD_REQUEST, "UNSUPPORTED_FILE_TYPE").await;
    }
    // The extension in any case, and `pdf` when the name has none.
    for name in ["a.PDF", "contract"] {
        let body = json!({"documents": [
            {"documentId": "1", "name": name, "documentBase64": b64(&content)},
        ]});
        let (status, summary) = create(&e, &token, &body).await;
        assert_eq!(status, StatusCode::CREATED, "{name}: {summary}");
    }
}

#[tokio::test]
async fn bad_header_pdf_validation_failed() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let body = json!({"documents": [doc(1, &pdf(100)), doc(7, b"not a pdf at all")]});
    let got = create(&e, &token, &body).await;
    assert_refused(&e, &got, StatusCode::BAD_REQUEST, "PDF_VALIDATION_FAILED").await;
    assert_eq!(got.1["message"], "Document 7 is not a valid PDF.");

    let definition = json!({"documents": [listed(2)]});
    let got = create_multipart(
        &e,
        &token,
        multipart(&definition, &[(&part(2), b"PDF-1.7 no percent")]),
    )
    .await;
    assert_refused(&e, &got, StatusCode::BAD_REQUEST, "PDF_VALIDATION_FAILED").await;

    // Text that is not base64: the field's path, never its text.
    let body = json!({"documents": [{"documentId": "1", "documentBase64": format!("*{MARKER}*")}]});
    let got = create(&e, &token, &body).await;
    assert_refused(&e, &got, StatusCode::BAD_REQUEST, "INVALID_REQUEST_BODY").await;
    let message = got.1["message"].as_str().unwrap();
    assert!(
        message.ends_with("documents[0].documentBase64"),
        "{message}"
    );
    assert!(!message.contains(MARKER), "{message}");
}

#[tokio::test]
async fn duplicate_document_id_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let body = json!({"documents": [
        doc(2, &pdf(100)),
        {"documentId": 2, "name": "again.pdf", "documentBase64": b64(&pdf(100))},
    ]});
    let got = create(&e, &token, &body).await;
    assert_refused(&e, &got, StatusCode::BAD_REQUEST, "DUPLICATE_DOCUMENT_ID").await;
    assert_eq!(
        got.1["message"],
        "The document ID is used twice in the envelope: 2"
    );
}

#[tokio::test]
async fn refused_fields_name_the_field() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for (i, field) in REFUSED_FIELDS.into_iter().enumerate() {
        for value in [json!([]), Value::Null] {
            let mut body = json!({
                "documents": [doc(1, &pdf(100))],
                "recipients": {"signers": [signer(1)]},
            });
            match i {
                0..=3 => body[field] = value,
                4..=13 => body["recipients"][field] = value,
                _ => body["recipients"]["signers"][0][field] = value,
            }
            let got = create(&e, &token, &body).await;
            assert_refused(
                &e,
                &got,
                StatusCode::BAD_REQUEST,
                "NOT_IMPLEMENTED_IN_THIS_RELEASE",
            )
            .await;
            let message = got.1["message"].as_str().unwrap();
            assert!(message.ends_with(&format!(": {field}")), "{message}");
        }
    }
    // On a carbon copy and a certified delivery too.
    for list in ["carbonCopies", "certifiedDeliveries"] {
        let mut recipient = signer(2);
        recipient["signingGroupId"] = json!("17");
        let body = json!({"recipients": {"signers": [signer(1)], list: [recipient]}});
        let got = create(&e, &token, &body).await;
        assert_refused(
            &e,
            &got,
            StatusCode::BAD_REQUEST,
            "NOT_IMPLEMENTED_IN_THIS_RELEASE",
        )
        .await;
    }
    // In a multipart definition, before any part is read.
    let definition = json!({"templateId": "x", "documents": [listed(1)]});
    let got = create_multipart(&e, &token, multipart(&definition, &[(&part(1), &pdf(100))])).await;
    assert_refused(
        &e,
        &got,
        StatusCode::BAD_REQUEST,
        "NOT_IMPLEMENTED_IN_THIS_RELEASE",
    )
    .await;
}

/// Fields refused only when their value asks for something: named, and
/// nothing is stored.
#[tokio::test]
async fn asked_fields_name_the_field() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut checked = signer(1);
    checked["socialAuthentications"] = json!([{"authentication": "x"}]);
    let mut viewed = doc(1, &pdf(100));
    viewed["signerMustAcknowledge"] = json!("view");
    for (document, signer, field) in [
        (doc(1, &pdf(100)), checked, "socialAuthentications"),
        (viewed, signer(1), "signerMustAcknowledge"),
    ] {
        let body = json!({"documents": [document], "recipients": {"signers": [signer]}});
        let got = create(&e, &token, &body).await;
        assert_refused(
            &e,
            &got,
            StatusCode::BAD_REQUEST,
            "NOT_IMPLEMENTED_IN_THIS_RELEASE",
        )
        .await;
        let message = got.1["message"].as_str().unwrap();
        assert!(message.ends_with(&format!(": {field}")), "{message}");
    }
}

#[tokio::test]
async fn fields_that_ask_for_nothing_accepted() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut plain = signer(1);
    plain["requireSignOnPaper"] = json!("false");
    plain["excludedDocuments"] = json!([]);
    plain["deliveryMethod"] = json!("email");
    let body = json!({
        "documents": [doc(1, &pdf(100))],
        "recipients": {"signers": [plain]},
    });
    let (status, summary) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id = envelope_id(&summary);
    assert_eq!(read_recipients(&e, id).await.len(), 1);
}

/// Whether `line` holds `token` as a whole word.
fn has_word(line: &str, token: &str) -> bool {
    line.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == token)
}

#[tokio::test]
#[tracing_test::traced_test]
async fn ignored_fields_accepted_and_logged_once() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = json!({"documents": [doc(1, &pdf(100))]});
    for field in IGNORED_ON_CREATE {
        body[field] = json!({"anything": [1, 2]});
    }
    for _ in 0..2 {
        let (status, summary) = create(&e, &token, &body).await;
        assert_eq!(status, StatusCode::CREATED, "{summary}");
    }
    // Another unknown field is accepted without a log.
    body["somethingNew"] = json!("x");
    let (status, summary) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    assert_eq!(e.envelope_count().await, 3);
    logs_assert(|lines: &[&str]| {
        let logged: Vec<&&str> = lines
            .iter()
            .filter(|line| line.contains("ignored request field"))
            .collect();
        for field in IGNORED_ON_CREATE {
            let n = logged.iter().filter(|line| has_word(line, field)).count();
            if n != 1 {
                return Err(format!("{field} logged {n} times"));
            }
        }
        if logged.len() != IGNORED_ON_CREATE.len() {
            return Err(format!("{} ignored-field lines", logged.len()));
        }
        if logged.iter().any(|line| has_word(line, "somethingNew")) {
            return Err("an unknown field was logged".to_owned());
        }
        Ok(())
    });
}

#[tokio::test]
async fn string_or_number_accepted() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let content = b64(&pdf(100));
    let numbers = json!({
        "documents": [{"documentId": 1, "order": 1, "name": "a.pdf", "documentBase64": content}],
        "recipients": {"signers": [{
            "recipientId": 1, "routingOrder": 1, "name": "A", "email": "a@example.test",
        }]},
        "customFields": {"textCustomFields": [{"fieldId": 5, "name": "n", "show": true}]},
    });
    let strings = json!({
        "documents": [{"documentId": "1", "order": "1", "name": "a.pdf", "documentBase64": content}],
        "recipients": {"signers": [{
            "recipientId": "1", "routingOrder": "1", "name": "A", "email": "a@example.test",
        }]},
        "customFields": {"textCustomFields": [{"fieldId": "5", "name": "n", "show": "true"}]},
    });
    for body in [numbers, strings] {
        let (status, summary) = create(&e, &token, &body).await;
        assert_eq!(status, StatusCode::CREATED, "{summary}");
        let id = summary["envelopeId"].as_str().unwrap();
        let (status, envelope) = get(
            &e,
            &token,
            id,
            "?include=recipients,documents,custom_fields",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{envelope}");
        assert_eq!(
            envelope["recipients"]["signers"][0]["routingOrder"],
            json!("1")
        );
        assert_eq!(
            envelope["recipients"]["signers"][0]["recipientId"],
            json!("1")
        );
        assert_eq!(envelope["envelopeDocuments"][0]["documentId"], json!("1"));
        assert_eq!(envelope["envelopeDocuments"][0]["order"], json!("1"));
        let field = &envelope["customFields"]["textCustomFields"][0];
        assert_eq!(field["fieldId"], json!("5"));
        assert_eq!(field["show"], json!("true"));
    }
    // A float is no integer: the field's path, never its value.
    let body = json!({"recipients": {"signers": [{
        "recipientId": "1", "routingOrder": 2.5, "name": "A", "email": "a@example.test",
    }]}});
    let got = create(&e, &token, &body).await;
    assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
    assert_eq!(error_code(&got.1), "INVALID_REQUEST_BODY");
    let message = got.1["message"].as_str().unwrap();
    assert!(
        message.ends_with("recipients.signers[0].routingOrder"),
        "{message}"
    );
    assert!(!message.contains("2.5"), "{message}");
}

#[tokio::test]
async fn create_checks_recipients_and_custom_fields() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let with =
        |recipients: Value| json!({"documents": [doc(1, &pdf(100))], "recipients": recipients});
    let cases = [
        (
            with(json!({"signers": [{"recipientId": "1", "name": "A",
                                     "email": format!("{MARKER}@nowhere")}]})),
            "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT",
        ),
        (
            with(json!({"signers": [signer(1)], "certifiedDeliveries": [signer(1)]})),
            "ENVELOPE_HAS_DUPLICATE_RECIPIENTS",
        ),
        (
            with(json!({"signers": [{"recipientId": "1", "name": "A",
                                     "email": "a@example.test", "requireIdLookup": "true"}]})),
            "INVALID_REQUEST_PARAMETER",
        ),
        (
            with(json!({"signers": [{"recipientId": "1", "email": "a@example.test"}]})),
            "INVALID_REQUEST_PARAMETER",
        ),
        (
            json!({"documents": [doc(1, &pdf(100))], "allowReassign": "true"}),
            "INVALID_REQUEST_PARAMETER",
        ),
        (
            json!({"documents": [doc(1, &pdf(100))], "customFields": {
                "textCustomFields": [{"name": "n"}], "listCustomFields": [{"name": "n"}],
            }}),
            "INVALID_REQUEST_PARAMETER",
        ),
    ];
    for (body, code) in cases {
        let got = create(&e, &token, &body).await;
        assert_refused(&e, &got, StatusCode::BAD_REQUEST, code).await;
        assert!(!got.1.to_string().contains(MARKER), "{}", got.1);
    }
}

/// Lead 4 of the Task 6 review: an error message repeats a caller's ID
/// only when it is digits (cut to 64) or a GUID.
#[tokio::test]
async fn error_messages_repeat_only_checked_ids() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let raw = format!("<b>{MARKER}</b>");
    let body = json!({"recipients": {"signers": [
        {"recipientId": raw, "name": "A", "email": "a@example.test"},
    ]}});
    let got = create(&e, &token, &body).await;
    assert_refused(&e, &got, StatusCode::BAD_REQUEST, "INVALID_RECIPIENT_ID").await;
    let message = got.1["message"].as_str().unwrap();
    assert!(!message.contains(MARKER), "{message}");
    assert!(!message.contains("<b>"), "{message}");

    let long = "9".repeat(100);
    let body = json!({"recipients": {"signers": [
        {"recipientId": long, "name": "A", "email": "a@example.test"},
    ]}});
    let got = create(&e, &token, &body).await;
    assert_refused(&e, &got, StatusCode::BAD_REQUEST, "INVALID_RECIPIENT_ID").await;
    let message = got.1["message"].as_str().unwrap();
    assert!(message.ends_with(&"9".repeat(64)), "{message}");
    assert!(!message.contains(&"9".repeat(65)), "{message}");
}

// --------------------------------------------------------------------- get

#[tokio::test]
async fn get_envelope_fields() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let body = json!({
        "emailSubject": "Subject",
        "emailBlurb": "Blurb",
        "documents": [doc(1, &pdf(100))],
    });
    let (status, summary) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id = summary["envelopeId"].as_str().unwrap().to_owned();

    let (status, envelope) = get(&e, &token, &id, "").await;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    assert_eq!(
        keys(&envelope),
        BTreeSet::from([
            "envelopeId",
            "status",
            "statusChangedDateTime",
            "createdDateTime",
            "emailSubject",
            "emailBlurb",
            "purgeState",
            "envelopeUri",
            "recipientsUri",
            "documentsUri",
            "customFieldsUri",
        ])
    );
    assert_eq!(envelope["envelopeId"], id);
    assert_eq!(envelope["status"], "created");
    assert_eq!(envelope["statusChangedDateTime"], t0_text());
    assert_eq!(envelope["createdDateTime"], t0_text());
    assert_eq!(envelope["emailSubject"], "Subject");
    assert_eq!(envelope["emailBlurb"], "Blurb");
    assert_eq!(envelope["purgeState"], "unpurged");
    assert_eq!(envelope["envelopeUri"], format!("/envelopes/{id}"));
    assert_eq!(
        envelope["recipientsUri"],
        format!("/envelopes/{id}/recipients")
    );
    assert_eq!(
        envelope["documentsUri"],
        format!("/envelopes/{id}/documents")
    );
    assert_eq!(
        envelope["customFieldsUri"],
        format!("/envelopes/{id}/custom_fields")
    );

    // An admin of the account sees it.
    let admin = e.token_a(&e.admin_a).await;
    let (status, envelope) = get(&e, &admin, &id, "").await;
    assert_eq!(status, StatusCode::OK, "{envelope}");

    // Another sender of the account does not: the same answer as for an
    // envelope that does not exist (D-0130).
    let other = e.add_user("Other", "other@example.test").await;
    e.add_member(other.id, e.a.id, Role::Sender).await;
    let other = e.token_a(&other).await;
    let (status, hidden) = get(&e, &other, &id, "").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{hidden}");
    assert_eq!(error_code(&hidden), "ENVELOPE_DOES_NOT_EXIST");
    let (status, missing) = get(&e, &token, &EnvelopeId::new().to_string(), "").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing}");
    assert_eq!(hidden, missing);
}

/// Lead 3 of the Task 6 review: a path ID that fails its check is an
/// `ApiError` with a JSON body, never axum's plain-text rejection.
#[tokio::test]
async fn bad_envelope_id_in_path_is_json_error() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for raw in ["not-a-guid", "1", "%3Cb%3E"] {
        let path = account_path(e.a.id, &format!("/envelopes/{raw}"));
        let (status, headers, body) = e.call(GET, Method::GET, &path, Some(&token), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}: {body}");
        assert_eq!(
            headers.get(header::CONTENT_TYPE).unwrap(),
            "application/json",
            "{raw}"
        );
        assert_eq!(error_code(&body), "ENVELOPE_DOES_NOT_EXIST", "{raw}");
    }
}

#[tokio::test]
async fn get_include_embeds() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let content = pdf(321);
    let body = json!({
        "status": "sent",
        "documents": [{"documentId": "1", "name": "contract.pdf", "documentBase64": b64(&content)}],
        "recipients": {
            "signers": [{
                "recipientId": "1", "name": "Signer", "email": "signer@example.test",
                "accessCode": MARKER, "clientUserId": "1000", "note": "Hello",
                "emailNotification": {"emailSubject": "S", "emailBody": "B"},
            }],
            "carbonCopies": [{
                "recipientId": "2", "name": "CC", "email": "cc@example.test",
                "routingOrder": "2",
            }],
            "certifiedDeliveries": [{
                "recipientId": "3", "name": "CD", "email": "cd@example.test",
            }],
        },
        "customFields": {
            "textCustomFields": [{"name": "ref", "value": "A-1", "show": "true"}],
            "listCustomFields": [{"name": "dept", "value": "x", "listItems": ["x", "y"]}],
        },
    });
    let (status, summary) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id = envelope_id(&summary);

    let (status, envelope) = get(
        &e,
        &token,
        &id.to_string(),
        "?include=recipients,documents,custom_fields",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    assert!(!envelope.to_string().contains(MARKER), "{envelope}");

    let recipients = &envelope["recipients"];
    assert_eq!(recipients["recipientCount"], "3");
    assert_eq!(recipients["currentRoutingOrder"], "1");
    let signer = &recipients["signers"][0];
    assert_eq!(signer["recipientId"], "1");
    assert_eq!(signer["recipientType"], "signer");
    assert_eq!(signer["status"], "sent");
    assert_eq!(signer["routingOrder"], "1");
    assert_eq!(signer["accessCode"], "[omitted]");
    assert_eq!(signer["clientUserId"], "1000");
    assert_eq!(signer["note"], "Hello");
    assert_eq!(
        signer["emailNotification"],
        json!({"emailSubject": "S", "emailBody": "B"})
    );
    assert_eq!(signer["sentDateTime"], t0_text());
    assert!(signer["recipientIdGuid"].as_str().unwrap().len() == 36);
    let cc = &recipients["carbonCopies"][0];
    assert_eq!(cc["recipientType"], "carboncopy");
    assert_eq!(cc["status"], "created");
    assert!(cc.get("accessCode").is_none());
    let cd = &recipients["certifiedDeliveries"][0];
    assert_eq!(cd["recipientType"], "certifieddelivery");
    assert_eq!(cd["status"], "sent");

    let documents = envelope["envelopeDocuments"].as_array().unwrap();
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0]["documentId"], "1");
    assert_eq!(documents[0]["name"], "contract.pdf");
    assert_eq!(documents[0]["order"], "1");
    assert_eq!(documents[0]["sizeBytes"], "321");
    assert_eq!(documents[0]["uri"], format!("/envelopes/{id}/documents/1"));

    let fields = &envelope["customFields"];
    assert_eq!(
        fields["textCustomFields"],
        json!([{"fieldId": "1", "name": "ref", "value": "A-1", "show": "true", "required": "false"}])
    );
    assert_eq!(
        fields["listCustomFields"],
        json!([{"fieldId": "2", "name": "dept", "value": "x", "show": "false",
                "required": "false", "listItems": ["x", "y"]}])
    );

    // The access code is stored as an argon2id hash only (D-0134).
    let stored = read_recipients(&e, id).await;
    let hash = stored
        .iter()
        .find(|r| r.recipient_id == 1)
        .and_then(|r| r.access_code_hash.as_ref())
        .unwrap();
    assert!(hash.expose().starts_with("$argon2id$"));
    assert!(!hash.expose().contains(MARKER));
}

#[tokio::test]
async fn get_other_include_ignored() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let body = json!({
        "documents": [doc(1, &pdf(100))],
        "recipients": {"signers": [signer(1)]},
        "customFields": {"textCustomFields": [{"name": "n"}]},
    });
    let (status, summary) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id = summary["envelopeId"].as_str().unwrap().to_owned();

    let embedded = ["recipients", "envelopeDocuments", "customFields"];
    let (status, envelope) = get(&e, &token, &id, "?include=tabs,folders,extensions").await;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    for key in embedded {
        assert!(envelope.get(key).is_none(), "{key}: {envelope}");
    }
    let (status, envelope) = get(&e, &token, &id, "?include=tabs,Recipients").await;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    assert!(envelope.get("recipients").is_some(), "{envelope}");
    assert!(envelope.get("envelopeDocuments").is_none(), "{envelope}");
    assert!(envelope.get("customFields").is_none(), "{envelope}");
}

// ------------------------------------------------------------------ update

/// Creates an envelope with one document and two signers, the second in
/// routing order 2.
async fn create_one(e: &Env, token: &str, status: &str) -> EnvelopeId {
    let mut second = signer(2);
    second["routingOrder"] = json!("2");
    let body = json!({
        "status": status,
        "emailSubject": "Subject",
        "emailBlurb": "Blurb",
        "documents": [doc(1, &pdf(100))],
        "recipients": {"signers": [signer(1), second]},
    });
    let (code, summary) = create(e, token, &body).await;
    assert_eq!(code, StatusCode::CREATED, "{summary}");
    envelope_id(&summary)
}

async fn update(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    query: &str,
    body: &Value,
) -> (StatusCode, Value) {
    let path = account_path(e.a.id, &format!("/envelopes/{id}{query}"));
    let (status, _, body) = e
        .call(UPDATE, Method::PUT, &path, Some(token), Some(body))
        .await;
    (status, body)
}

/// `200` with the envelope's ID and nothing else.
fn assert_updated(got: &(StatusCode, Value), id: EnvelopeId) {
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert_eq!(got.1, json!({"envelopeId": id.to_string()}));
}

fn assert_code(got: &(StatusCode, Value), code: &str) {
    assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
    assert_eq!(error_code(&got.1), code, "{}", got.1);
}

/// Changes the envelope's row through the real store, as another write
/// would: its version goes up by one.
async fn set_row(e: &Env, id: EnvelopeId, change: impl FnOnce(&mut EnvelopeRow)) {
    let mut row = read_envelope(e, id).await;
    change(&mut row);
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.update_envelope_if_version(e.a.id, &e.admin_viewer(), &row, row.version)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
}

/// A token of a further member of account A with the role sender.
async fn other_sender(e: &Env) -> (User, String) {
    let user = e.add_user("Other", "other@example.test").await;
    e.add_member(user.id, e.a.id, Role::Sender).await;
    let token = e.token_a(&user).await;
    (user, token)
}

fn details(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn prepared(docs: &[PreparedInput]) -> Vec<Prepared> {
    docs.iter()
        .map(|d| Prepared {
            document_id: d.document_id,
            pages: Vec::new(),
        })
        .collect()
}

/// What a test needs to replace a document as another request would.
struct Replacer {
    api: Arc<ApiState>,
    store: Arc<dyn Store>,
    account: Account,
    viewer: Viewer,
    envelope: EnvelopeId,
}

impl Replacer {
    fn new(e: &Env, envelope: EnvelopeId) -> Replacer {
        Replacer {
            api: e.api.clone(),
            store: e.store.clone(),
            account: e.a.clone(),
            viewer: e.admin_viewer(),
            envelope,
        }
    }

    /// Replaces the envelope's one document with `bytes`: a new blob, the
    /// document's row and the envelope's version in one transaction, then the
    /// old blob's object goes.
    async fn replace(&self, bytes: &[u8]) {
        let (account, viewer, id) = (self.account.id, &self.viewer, self.envelope);
        let blobs = &self.api.blobs;
        let meta = blobs
            .put(&self.account, "application/pdf", bytes)
            .await
            .unwrap();
        let mut tx = self.store.begin().await.unwrap();
        let row = tx.get_envelope(account, id, viewer).await.unwrap().unwrap();
        let mut document = tx.documents(account, viewer, id).await.unwrap().remove(0);
        tx.insert_blob_meta(&meta).await.unwrap();
        document.blob_id = meta.id;
        document.size = meta.size;
        document.sha256 = meta.sha256;
        assert!(
            tx.update_envelope_if_version(account, viewer, &row, row.version)
                .await
                .unwrap()
        );
        let old = tx
            .replace_document(account, viewer, id, &document)
            .await
            .unwrap()
            .unwrap();
        tx.commit().await.unwrap();
        blobs.delete(&old).await.unwrap();
    }
}

/// Records the first document's bytes of each run, and during each of the
/// first `times` runs replaces the stored document with [`replacement`].
struct ReplacingPreparer {
    times: usize,
    replacer: OnceLock<Replacer>,
    seen: Mutex<Vec<Vec<u8>>>,
}

impl ReplacingPreparer {
    fn new(times: usize) -> Arc<ReplacingPreparer> {
        Arc::new(ReplacingPreparer {
            times,
            replacer: OnceLock::new(),
            seen: Mutex::new(Vec::new()),
        })
    }

    fn seen(&self) -> Vec<Vec<u8>> {
        self.seen.lock().unwrap().clone()
    }
}

/// The document stored during run `run` (from 1).
fn replacement(run: usize) -> Vec<u8> {
    pdf(200 + run)
}

#[async_trait]
impl Preparer for ReplacingPreparer {
    async fn prepare(&self, docs: &[PreparedInput]) -> Result<Vec<Prepared>, (ApiError, u32)> {
        let run = {
            let mut seen = self.seen.lock().unwrap();
            seen.push(docs[0].bytes.to_vec());
            seen.len()
        };
        if run <= self.times {
            let replacer = self.replacer.get().unwrap();
            replacer.replace(&replacement(run)).await;
        }
        Ok(prepared(docs))
    }
}

/// Holds its first two runs until both have started.
struct MeetingPreparer {
    runs: AtomicUsize,
    both: Barrier,
}

#[async_trait]
impl Preparer for MeetingPreparer {
    async fn prepare(&self, docs: &[PreparedInput]) -> Result<Vec<Prepared>, (ApiError, u32)> {
        if self.runs.fetch_add(1, Ordering::SeqCst) < 2 {
            self.both.wait().await;
        }
        Ok(prepared(docs))
    }
}

#[tokio::test]
async fn send_draft() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    // An earlier status time, to see it move.
    set_row(&e, id, |row| row.last_status_at = t0() - Duration::days(1)).await;

    let got = update(&e, &token, id, "", &json!({"status": "sent"})).await;
    assert_updated(&got, id);
    let row = read_envelope(&e, id).await;
    assert_eq!(row.status, EnvelopeStatus::Sent);
    assert_eq!(row.folder, Folder::SentItems);
    assert_eq!(row.sent_at, Some(t0()));
    assert_eq!(row.last_status_at, t0());
    assert_eq!(row.current_routing_order, Some(1));
    // 1 at create, one more for each of the two writes.
    assert_eq!(row.version, 3);
    assert_eq!(row.email_subject, "Subject");
    let recipients = read_recipients(&e, id).await;
    let got: Vec<_> = recipients
        .iter()
        .map(|r| (r.recipient_id, r.status, r.sent_at))
        .collect();
    assert_eq!(
        got,
        vec![
            (1, RecipientStatus::Sent, Some(t0())),
            (2, RecipientStatus::Created, None),
        ]
    );
    let records = audit_records(&e, id).await;
    assert_eq!(records.len(), 2);
    assert_eq!(records[1].action, "send");
    assert_eq!(records[1].envelope_status, EnvelopeStatus::Sent);
    assert_eq!(
        records[1].details,
        details(&[("current_routing_order", "1")])
    );
    assert_eq!(records[1].at, t0());
    assert_eq!(
        records[1].actor,
        Actor::User {
            id: e.sender_a.id,
            name: "Sender A".to_owned(),
        }
    );
}

#[tokio::test]
async fn send_twice_invalid_status() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    let body = json!({"status": "sent"});
    assert_updated(&update(&e, &token, id, "", &body).await, id);
    let before = read_envelope(&e, id).await;
    let got = update(&e, &token, id, "", &body).await;
    assert_code(&got, "ENVELOPE_INVALID_STATUS");
    assert_eq!(read_envelope(&e, id).await, before);
    assert_eq!(audit_actions(&e, id).await, vec!["create", "send"]);
}

/// A send the core refuses prepares nothing.
#[tokio::test]
async fn send_incomplete_prepares_nothing() {
    let preparer = ReplacingPreparer::new(0);
    let e = env_full(ApiConfig::default(), Some(preparer.clone())).await;
    let token = e.token_a(&e.sender_a).await;
    for body in [
        json!({"recipients": {"signers": [signer(1)]}}),
        json!({"documents": [doc(1, &pdf(100))]}),
    ] {
        let (status, summary) = create(&e, &token, &body).await;
        assert_eq!(status, StatusCode::CREATED, "{summary}");
        let id = envelope_id(&summary);
        let got = update(&e, &token, id, "", &json!({"status": "sent"})).await;
        assert_code(&got, "ENVELOPE_IS_INCOMPLETE");
        assert_eq!(read_envelope(&e, id).await.version, 1);
        assert_eq!(audit_actions(&e, id).await, vec!["create"]);
    }
    assert!(preparer.seen().is_empty());
}

#[tokio::test]
async fn failed_preparation_leaves_the_draft() {
    let e = env_full(ApiConfig::default(), Some(Arc::new(FailingPreparer))).await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    let before = read_envelope(&e, id).await;
    let body = json!({"status": "sent", "emailSubject": "New"});
    let got = update(&e, &token, id, "", &body).await;
    assert_code(&got, "UNABLE_TO_LOAD_DOCUMENT");
    assert_eq!(read_envelope(&e, id).await, before);
    assert_eq!(before.version, 1);
    assert_eq!(audit_actions(&e, id).await, vec!["create"]);
}

/// Both sends have prepared before either commits.
#[tokio::test]
async fn concurrent_sends_one_wins() {
    let preparer = Arc::new(MeetingPreparer {
        runs: AtomicUsize::new(0),
        both: Barrier::new(2),
    });
    let e = env_full(ApiConfig::default(), Some(preparer.clone())).await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    let body = json!({"status": "sent"});
    let (one, two) = tokio::join!(
        update(&e, &token, id, "", &body),
        update(&e, &token, id, "", &body)
    );
    let (won, lost) = if one.0 == StatusCode::OK {
        (one, two)
    } else {
        (two, one)
    };
    assert_updated(&won, id);
    assert_code(&lost, "ENVELOPE_INVALID_STATUS");
    assert_eq!(audit_actions(&e, id).await, vec!["create", "send"]);
    // The loser's second run finds the envelope sent and prepares nothing.
    assert_eq!(preparer.runs.load(Ordering::SeqCst), 2);
    assert_eq!(read_envelope(&e, id).await.version, 2);
}

#[tokio::test]
async fn send_retries_preparation_after_cas_loss() {
    let preparer = ReplacingPreparer::new(1);
    let e = env_full(ApiConfig::default(), Some(preparer.clone())).await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    assert!(preparer.replacer.set(Replacer::new(&e, id)).is_ok());

    let got = update(&e, &token, id, "", &json!({"status": "sent"})).await;
    assert_updated(&got, id);
    assert_eq!(preparer.seen(), vec![pdf(100), replacement(1)]);
    let row = read_envelope(&e, id).await;
    assert_eq!(row.status, EnvelopeStatus::Sent);
    assert_eq!(row.version, 3);
    assert_eq!(stored_documents(&e, id).await, vec![(1, replacement(1))]);
    assert_eq!(audit_actions(&e, id).await, vec!["create", "send"]);
}

#[tokio::test]
async fn send_that_always_loses_is_invalid_status() {
    let preparer = ReplacingPreparer::new(usize::MAX);
    let e = env_full(ApiConfig::default(), Some(preparer.clone())).await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    assert!(preparer.replacer.set(Replacer::new(&e, id)).is_ok());

    let got = update(&e, &token, id, "", &json!({"status": "sent"})).await;
    assert_code(&got, "ENVELOPE_INVALID_STATUS");
    assert_eq!(preparer.seen(), vec![pdf(100), replacement(1)]);
    let row = read_envelope(&e, id).await;
    assert_eq!(row.status, EnvelopeStatus::Created);
    assert_eq!(row.folder, Folder::Draft);
    assert_eq!(row.sent_at, None);
    assert_eq!(audit_actions(&e, id).await, vec!["create"]);
}

/// A document replaced after the send read its row and before it read its
/// blob: the blob is gone, and the send runs again on the new one.
#[tokio::test]
async fn send_retries_when_a_blob_was_replaced() {
    let preparer = ReplacingPreparer::new(0);
    let e = env_full(ApiConfig::default(), Some(preparer.clone())).await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    let replacer = Replacer::new(&e, id);
    // The first rollback reads the account, the second ends the send's read.
    e.faults.set_after_rollback(1, async move {
        replacer.replace(&replacement(1)).await;
    });

    let got = update(&e, &token, id, "", &json!({"status": "sent"})).await;
    assert_updated(&got, id);
    assert_eq!(preparer.seen(), vec![replacement(1)]);
    assert_eq!(read_envelope(&e, id).await.status, EnvelopeStatus::Sent);
}

/// A blob that is gone while the envelope has not changed is a server fault.
#[tokio::test]
async fn send_with_a_lost_blob_is_500() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    let mut tx = e.store.begin().await.unwrap();
    let docs = tx.documents(e.a.id, &e.admin_viewer(), id).await.unwrap();
    let meta = tx
        .get_blob_meta(e.a.id, docs[0].blob_id)
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    e.api.blobs.delete(&meta).await.unwrap();

    let got = update(&e, &token, id, "", &json!({"status": "sent"})).await;
    assert_eq!(got, (StatusCode::INTERNAL_SERVER_ERROR, Value::Null));
    let row = read_envelope(&e, id).await;
    assert_eq!((row.status, row.version), (EnvelopeStatus::Created, 1));
}

#[tokio::test]
async fn void_sent() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    set_row(&e, id, |row| row.last_status_at = t0() - Duration::days(1)).await;
    let reason = format!("{MARKER} no longer needed");
    let body = json!({"status": "voided", "voidedReason": reason});
    assert_updated(&update(&e, &token, id, "", &body).await, id);

    let row = read_envelope(&e, id).await;
    assert_eq!(row.status, EnvelopeStatus::Voided);
    assert_eq!(row.voided_at, Some(t0()));
    assert_eq!(row.last_status_at, t0());
    assert_eq!(row.voided_reason.as_deref(), Some(reason.as_str()));
    let (_, envelope) = get(&e, &token, &id.to_string(), "").await;
    assert_eq!(envelope["voidedReason"], reason);

    // The reason stays on the envelope, never in the audit trail.
    let records = audit_records(&e, id).await;
    assert_eq!(records.len(), 3);
    assert_eq!(records[2].action, "void");
    assert_eq!(records[2].envelope_status, EnvelopeStatus::Voided);
    assert!(!format!("{records:?}").contains(MARKER));

    // An admin may void another member's envelope, and is the actor.
    let id = create_one(&e, &token, "sent").await;
    let admin = e.token_a(&e.admin_a).await;
    let body = json!({"status": "voided", "voidedReason": "R"});
    assert_updated(&update(&e, &admin, id, "", &body).await, id);
    let records = audit_records(&e, id).await;
    assert!(
        matches!(&records[2].actor, Actor::User { id, .. } if *id == e.admin_a.id),
        "{:?}",
        records[2].actor
    );
}

#[tokio::test]
async fn void_needs_reason() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    for body in [
        json!({"status": "voided"}),
        json!({"status": "voided", "voidedReason": null}),
        json!({"status": "voided", "voidedReason": ""}),
        json!({"status": "voided", "voidedReason": "  "}),
    ] {
        let got = update(&e, &token, id, "", &body).await;
        assert_code(&got, "VOIDED_REASON_REQUIRED");
    }
    let row = read_envelope(&e, id).await;
    assert_eq!((row.status, row.version), (EnvelopeStatus::Sent, 1));
    assert_eq!(audit_actions(&e, id).await, vec!["create", "send"]);
}

#[tokio::test]
async fn void_draft_cannot_void() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    // The state is checked before the reason.
    for body in [
        json!({"status": "voided", "voidedReason": "R"}),
        json!({"status": "voided"}),
    ] {
        let got = update(&e, &token, id, "", &body).await;
        assert_code(&got, "ENVELOPE_CANNOT_VOID_INVALID_STATE");
    }
    assert_eq!(read_envelope(&e, id).await.version, 1);
    assert_eq!(audit_actions(&e, id).await, vec!["create"]);
}

#[tokio::test]
async fn resend_audits_only() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    set_row(&e, id, |row| row.last_status_at = t0() - Duration::days(1)).await;
    let mut expected = read_envelope(&e, id).await;
    let recipients = read_recipients(&e, id).await;

    let got = update(&e, &token, id, "?resend_envelope=True", &json!({})).await;
    assert_updated(&got, id);
    // Only the version moves.
    expected.version += 1;
    assert_eq!(read_envelope(&e, id).await, expected);
    assert_eq!(read_recipients(&e, id).await, recipients);
    let records = audit_records(&e, id).await;
    assert_eq!(records.len(), 3);
    assert_eq!(records[2].action, "resend");
    assert_eq!(records[2].envelope_status, EnvelopeStatus::Sent);

    // `false` asks for nothing.
    let got = update(&e, &token, id, "?resend_envelope=false", &json!({})).await;
    assert_updated(&got, id);
    assert_eq!(read_envelope(&e, id).await, expected);

    // Not with a status, and no other value, nor twice.
    for (query, body) in [
        ("?resend_envelope=true", json!({"status": "sent"})),
        ("?resend_envelope=true", json!({"status": "created"})),
        (
            "?resend_envelope=true",
            json!({"status": "voided", "voidedReason": "R"}),
        ),
        ("?resend_envelope=1", json!({})),
        ("?resend_envelope=", json!({})),
        ("?resend_envelope=true&resend_envelope=true", json!({})),
    ] {
        let got = update(&e, &token, id, query, &body).await;
        assert_code(&got, "INVALID_REQUEST_PARAMETER");
    }
    assert_eq!(read_envelope(&e, id).await, expected);

    // A draft has not been sent yet.
    let id = create_one(&e, &token, "created").await;
    let got = update(&e, &token, id, "?resend_envelope=true", &json!({})).await;
    assert_code(&got, "ENVELOPE_INVALID_STATUS");
}

#[tokio::test]
async fn subject_changes_on_draft_only() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    set_row(&e, id, |row| row.last_status_at = t0() - Duration::days(1)).await;
    let mut expected = read_envelope(&e, id).await;

    // One field; the equal blurb is no edit.
    let subject = format!("{MARKER} subject");
    let body = json!({"emailSubject": subject, "emailBlurb": "Blurb"});
    assert_updated(&update(&e, &token, id, "", &body).await, id);
    expected.email_subject = subject;
    expected.version += 1;
    assert_eq!(read_envelope(&e, id).await, expected);

    // The same again changes nothing.
    assert_updated(&update(&e, &token, id, "", &body).await, id);
    assert_eq!(read_envelope(&e, id).await, expected);

    // Both; an empty text is a value.
    let body = json!({"emailSubject": "S2", "emailBlurb": ""});
    assert_updated(&update(&e, &token, id, "", &body).await, id);
    expected.email_subject = "S2".to_owned();
    expected.email_blurb = String::new();
    expected.version += 1;
    assert_eq!(read_envelope(&e, id).await, expected);

    let records = audit_records(&e, id).await;
    assert_eq!(records.len(), 3);
    assert_eq!(records[1].action, "update");
    assert_eq!(records[1].details, details(&[("fields", "emailSubject")]));
    assert_eq!(records[1].envelope_status, EnvelopeStatus::Created);
    assert_eq!(
        records[2].details,
        details(&[("fields", "emailSubject,emailBlurb")])
    );
    assert!(!format!("{records:?}").contains(MARKER));

    // After the send: an equal value passes, another is refused, also with
    // an action that alone would pass.
    let id = create_one(&e, &token, "sent").await;
    let before = read_envelope(&e, id).await;
    let got = update(&e, &token, id, "", &json!({"emailSubject": "Subject"})).await;
    assert_updated(&got, id);
    for body in [
        json!({"emailSubject": "New"}),
        json!({"emailBlurb": "New"}),
        json!({"emailBlurb": "New", "status": "voided", "voidedReason": "R"}),
    ] {
        let got = update(&e, &token, id, "", &body).await;
        assert_code(&got, "ENVELOPE_INVALID_STATUS");
    }
    assert_eq!(read_envelope(&e, id).await, before);
    assert_eq!(audit_actions(&e, id).await, vec!["create", "send"]);
}

#[tokio::test]
async fn subject_and_send_in_one_write() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    let body = json!({"status": "sent", "emailSubject": "New"});
    assert_updated(&update(&e, &token, id, "", &body).await, id);
    let row = read_envelope(&e, id).await;
    assert_eq!(row.status, EnvelopeStatus::Sent);
    assert_eq!(row.email_subject, "New");
    assert_eq!(row.version, 2);
    let events: Vec<_> = audit_records(&e, id)
        .await
        .into_iter()
        .map(|r| (r.action, r.envelope_status))
        .collect();
    assert_eq!(
        events,
        vec![
            ("create".to_owned(), EnvelopeStatus::Created),
            ("update".to_owned(), EnvelopeStatus::Created),
            ("send".to_owned(), EnvelopeStatus::Sent),
        ]
    );
}

#[tokio::test]
async fn update_status_values() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let draft = create_one(&e, &token, "created").await;
    let sent = create_one(&e, &token, "sent").await;
    for status in ["completed", "delivered", "declined", "Sent", "draft", ""] {
        let got = update(&e, &token, draft, "", &json!({"status": status})).await;
        assert_code(&got, "INVALID_REQUEST_PARAMETER");
    }
    // `created` changes nothing, and holds for a draft only.
    let body = json!({"status": "created"});
    assert_updated(&update(&e, &token, draft, "", &body).await, draft);
    let got = update(&e, &token, sent, "", &body).await;
    assert_code(&got, "ENVELOPE_INVALID_STATUS");
    for id in [draft, sent] {
        assert_eq!(read_envelope(&e, id).await.version, 1);
    }
}

#[tokio::test]
async fn update_bodies() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    let path = account_path(e.a.id, &format!("/envelopes/{id}"));

    // No body and no `Content-Type`: an update that asks for nothing.
    let (status, _, body) = e.call(UPDATE, Method::PUT, &path, Some(&token), None).await;
    assert_updated(&(status, body), id);
    assert_eq!(read_envelope(&e, id).await.version, 1);
    let resend = format!("{path}?resend_envelope=true");
    let (status, _, body) = e
        .call(UPDATE, Method::PUT, &resend, Some(&token), None)
        .await;
    assert_updated(&(status, body), id);
    assert_eq!(read_envelope(&e, id).await.version, 2);

    // Otherwise the JSON rules hold.
    for (content_type, bytes, expected) in [
        ("application/json", "", StatusCode::BAD_REQUEST),
        ("application/json", "[]", StatusCode::BAD_REQUEST),
        (
            "application/json",
            "{\"status\": 1}",
            StatusCode::BAD_REQUEST,
        ),
        ("text/plain", "{}", StatusCode::UNSUPPORTED_MEDIA_TYPE),
        ("text/plain", "", StatusCode::UNSUPPORTED_MEDIA_TYPE),
    ] {
        let body = Some((content_type.to_owned(), bytes.as_bytes().to_vec()));
        let (status, _, body) = e
            .call_bytes(UPDATE, Method::PUT, &path, Some(&token), body)
            .await;
        assert_eq!(status, expected, "{content_type} {bytes:?}: {body}");
        assert_eq!(error_code(&body), "INVALID_REQUEST_BODY");
    }
    // A body without a `Content-Type`.
    let req = Request::put(&path)
        .header(header::HOST, REST_HOST)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from("{}"))
        .unwrap();
    let res = e.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(read_envelope(&e, id).await.version, 2);
}

#[tokio::test]
async fn update_refused_and_ignored_fields() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    for field in ["recipients", "envelopeDocuments", "documentBase64"] {
        let got = update(&e, &token, id, "", &json!({"status": "sent", field: null})).await;
        assert_code(&got, "NOT_IMPLEMENTED_IN_THIS_RELEASE");
        let message = got.1["message"].as_str().unwrap();
        assert!(message.ends_with(&format!(": {field}")), "{message}");
    }
    let body = json!({"notification": {"useAccountDefaults": "true"}, "somethingNew": 1});
    let got = update(&e, &token, id, "?advanced_update=true", &body).await;
    assert_updated(&got, id);
    // `allowReassign`: only `false`, as on create.
    for value in [json!(true), json!("true")] {
        let body = json!({"status": "sent", "allowReassign": value});
        let got = update(&e, &token, id, "", &body).await;
        assert_code(&got, "INVALID_REQUEST_PARAMETER");
    }
    for value in [json!(false), json!("false"), Value::Null] {
        let got = update(&e, &token, id, "", &json!({ "allowReassign": value })).await;
        assert_updated(&got, id);
    }
    let row = read_envelope(&e, id).await;
    assert_eq!((row.status, row.version), (EnvelopeStatus::Created, 1));
}

/// A `workflow` that asks for something is refused, and nothing is sent; an
/// empty one is accepted.
#[tokio::test]
async fn update_with_a_workflow_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    let body = json!({"status": "sent", "workflow": {"workflowSteps": [{}]}});
    let got = update(&e, &token, id, "", &body).await;
    assert_code(&got, "NOT_IMPLEMENTED_IN_THIS_RELEASE");
    let message = got.1["message"].as_str().unwrap();
    assert!(message.ends_with(": workflow"), "{message}");
    let row = read_envelope(&e, id).await;
    assert_eq!((row.status, row.version), (EnvelopeStatus::Created, 1));

    let body = json!({"status": "sent", "workflow": {}});
    assert_updated(&update(&e, &token, id, "", &body).await, id);
    assert_eq!(read_envelope(&e, id).await.status, EnvelopeStatus::Sent);
}

/// A write that loses its compare-and-set once runs again on fresh rows, and
/// leaves one event.
#[tokio::test]
async fn void_retries_after_one_loss() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    let before = read_envelope(&e, id).await;
    e.faults.lose_updates.store(1, Ordering::SeqCst);

    let body = json!({"status": "voided", "voidedReason": "R"});
    assert_updated(&update(&e, &token, id, "", &body).await, id);
    assert_eq!(e.faults.lose_updates.load(Ordering::SeqCst), 0);
    let row = read_envelope(&e, id).await;
    assert_eq!(row.status, EnvelopeStatus::Voided);
    assert_eq!(row.version, before.version + 1);
    assert_eq!(audit_actions(&e, id).await, vec!["create", "send", "void"]);
}

#[tokio::test]
async fn void_that_always_loses_is_invalid_status() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    let before = read_envelope(&e, id).await;
    let recipients = read_recipients(&e, id).await;
    let records = audit_records(&e, id).await;
    e.faults.lose_updates.store(10, Ordering::SeqCst);

    let body = json!({"status": "voided", "voidedReason": "R"});
    let got = update(&e, &token, id, "", &body).await;
    assert_code(&got, "ENVELOPE_INVALID_STATUS");
    assert_eq!(e.faults.lose_updates.load(Ordering::SeqCst), 0);
    assert_eq!(read_envelope(&e, id).await, before);
    assert_eq!(read_recipients(&e, id).await, recipients);
    assert_eq!(audit_records(&e, id).await, records);
}

/// A send whose write loses prepares again before its second write.
#[tokio::test]
async fn send_prepares_again_after_one_loss() {
    let preparer = ReplacingPreparer::new(0);
    let e = env_full(ApiConfig::default(), Some(preparer.clone())).await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    e.faults.lose_updates.store(1, Ordering::SeqCst);

    let got = update(&e, &token, id, "", &json!({"status": "sent"})).await;
    assert_updated(&got, id);
    assert_eq!(e.faults.lose_updates.load(Ordering::SeqCst), 0);
    assert_eq!(preparer.seen(), vec![pdf(100), pdf(100)]);
    let row = read_envelope(&e, id).await;
    assert_eq!((row.status, row.version), (EnvelopeStatus::Sent, 2));
    assert_eq!(audit_actions(&e, id).await, vec!["create", "send"]);
}

/// Moves the server's clock by five minutes in each run.
#[derive(Default)]
struct AdvancingPreparer {
    clock: OnceLock<Arc<FixedClock>>,
}

#[async_trait]
impl Preparer for AdvancingPreparer {
    async fn prepare(&self, docs: &[PreparedInput]) -> Result<Vec<Prepared>, (ApiError, u32)> {
        self.clock.get().unwrap().advance(Duration::minutes(5));
        Ok(prepared(docs))
    }
}

/// A send is dated after its preparation, not when the request came in.
#[tokio::test]
async fn send_has_the_time_after_preparation() {
    let preparer = Arc::new(AdvancingPreparer::default());
    let e = env_full(ApiConfig::default(), Some(preparer.clone())).await;
    assert!(preparer.clock.set(e.clock.clone()).is_ok());
    let token = e.token_a(&e.sender_a).await;

    // An update. The lost first write makes a second run, with its own time.
    let id = create_one(&e, &token, "created").await;
    e.faults.lose_updates.store(1, Ordering::SeqCst);
    let got = update(&e, &token, id, "", &json!({"status": "sent"})).await;
    assert_updated(&got, id);
    let later = t0() + Duration::minutes(10);
    let row = read_envelope(&e, id).await;
    assert_eq!(row.created_at, t0());
    assert_eq!(row.sent_at, Some(later));
    assert_eq!(row.last_status_at, later);
    assert_eq!(read_recipients(&e, id).await[0].sent_at, Some(later));
    let times: Vec<_> = audit_records(&e, id).await.iter().map(|r| r.at).collect();
    assert_eq!(times, vec![t0(), later]);

    // A create that sends: every time is the later one.
    let body = json!({
        "status": "sent",
        "documents": [doc(1, &pdf(100))],
        "recipients": {"signers": [signer(1)]},
    });
    let (status, summary) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let later = t0() + Duration::minutes(15);
    assert_eq!(
        summary["statusDateTime"],
        later.format(&Rfc3339).unwrap().as_str()
    );
    let id = envelope_id(&summary);
    let row = read_envelope(&e, id).await;
    assert_eq!(row.created_at, later);
    assert_eq!(row.sent_at, Some(later));
    assert_eq!(row.last_status_at, later);
    assert_eq!(read_recipients(&e, id).await[0].sent_at, Some(later));
    let records = audit_records(&e, id).await;
    let events: Vec<_> = records.iter().map(|r| (r.action.as_str(), r.at)).collect();
    assert_eq!(events, vec![("create", later), ("send", later)]);
}

/// `body` with a field that makes its JSON `len` bytes long.
fn padded(mut body: Value, len: usize) -> Value {
    body["x"] = json!("");
    let missing = len - serde_json::to_vec(&body).unwrap().len();
    body["x"] = json!("A".repeat(missing));
    assert_eq!(serde_json::to_vec(&body).unwrap().len(), len);
    body
}

/// The two operations that take no document have a limit of 1 MiB; a create
/// keeps the larger one.
#[tokio::test]
async fn small_body_limit() {
    const LIMIT: usize = 1 << 20;
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    let form = "?envelope_ids=request_body";
    let ids = json!({"envelopeIds": [id.to_string()]});

    let got = update(&e, &token, id, "", &padded(json!({}), LIMIT)).await;
    assert_updated(&got, id);
    let got = status_of_many(&e, &token, form, &padded(ids.clone(), LIMIT)).await;
    assert_eq!(ids_of(&got), texts(&[id]));

    let body = padded(json!({"emailSubject": "New"}), LIMIT + 1);
    for got in [
        update(&e, &token, id, "", &body).await,
        status_of_many(&e, &token, form, &padded(ids, LIMIT + 1)).await,
    ] {
        assert_eq!(got.0, StatusCode::PAYLOAD_TOO_LARGE, "{}", got.1);
        assert_eq!(error_code(&got.1), "REQUEST_TOO_LARGE");
    }
    assert_eq!(read_envelope(&e, id).await.version, 1);

    let body = json!({"documents": [doc(1, &pdf(LIMIT + 1))]});
    let (status, summary) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
}

/// PostgreSQL's `TEXT` cannot hold U+0000, so no body may bring one.
#[tokio::test]
async fn nul_in_a_body_is_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let got = create(&e, &token, &json!({"emailSubject": "a\u{0}b"})).await;
    assert_refused(&e, &got, StatusCode::BAD_REQUEST, "INVALID_REQUEST_BODY").await;

    let id = create_one(&e, &token, "sent").await;
    let before = read_envelope(&e, id).await;
    let body = json!({"status": "voided", "voidedReason": "a\u{0}b"});
    assert_code(
        &update(&e, &token, id, "", &body).await,
        "INVALID_REQUEST_BODY",
    );
    assert_eq!(read_envelope(&e, id).await, before);

    // A backslash and the text `u0000` is not that character.
    let subject = r"a\u0000b";
    let (status, summary) = create(&e, &token, &json!({ "emailSubject": subject })).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let row = read_envelope(&e, envelope_id(&summary)).await;
    assert_eq!(row.email_subject, subject);
}

/// To a member who is neither the sender nor an admin the envelope does not
/// exist, whatever is asked for (D-0130).
#[tokio::test]
async fn update_hides_others_envelopes() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let (_, other) = other_sender(&e).await;
    let draft = create_one(&e, &token, "created").await;
    let sent = create_one(&e, &token, "sent").await;
    for id in [draft, sent, EnvelopeId::new()] {
        for body in [
            json!({}),
            json!({"status": "sent"}),
            json!({"status": "voided", "voidedReason": "R"}),
            json!({"emailSubject": "New"}),
        ] {
            let got = update(&e, &other, id, "", &body).await;
            assert_code(&got, "ENVELOPE_DOES_NOT_EXIST");
        }
        let got = update(&e, &other, id, "?resend_envelope=true", &json!({})).await;
        assert_code(&got, "ENVELOPE_DOES_NOT_EXIST");
    }
    for id in [draft, sent] {
        assert_eq!(read_envelope(&e, id).await.version, 1);
    }
    let path = account_path(e.a.id, "/envelopes/not-a-guid");
    let (status, _, body) = e
        .call(UPDATE, Method::PUT, &path, Some(&token), Some(&json!({})))
        .await;
    assert_code(&(status, body), "ENVELOPE_DOES_NOT_EXIST");
}

/// A draft in the recycle bin is read-only (D-0004).
#[tokio::test]
async fn deleted_draft_is_read_only() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    set_row(&e, id, |row| {
        row.folder = Folder::RecycleBin;
        row.deleted_at = Some(t0());
    })
    .await;
    let before = read_envelope(&e, id).await;
    for body in [
        json!({"status": "sent"}),
        json!({"emailSubject": "New"}),
        json!({"status": "sent", "emailBlurb": "New"}),
    ] {
        let got = update(&e, &token, id, "", &body).await;
        assert_code(&got, "ENVELOPE_INVALID_STATUS");
    }
    assert_eq!(read_envelope(&e, id).await, before);
    assert_eq!(audit_actions(&e, id).await, vec!["create"]);
}

// -------------------------------------------------------------------- list

/// An envelope row of account A, sent by `sender`, whose status last changed
/// at `at`.
fn sent_row(e: &Env, sender: UserId, at: OffsetDateTime) -> EnvelopeRow {
    EnvelopeRow {
        id: EnvelopeId::new(),
        account_id: e.a.id,
        sender_user_id: sender,
        status: EnvelopeStatus::Sent,
        version: 1,
        folder: Folder::SentItems,
        deleted_at: None,
        created_at: at,
        sent_at: Some(at),
        delivered_at: None,
        completed_at: None,
        declined_at: None,
        voided_at: None,
        last_status_at: at,
        email_subject: "S".to_owned(),
        email_blurb: String::new(),
        current_routing_order: Some(1),
        voided_reason: None,
        purge_state: "unpurged".to_owned(),
        transform_pdf_fields: false,
    }
}

async fn insert_rows(e: &Env, rows: &[EnvelopeRow]) {
    let mut tx = e.store.begin().await.unwrap();
    for row in rows {
        tx.insert_envelope(e.a.id, row).await.unwrap();
    }
    tx.commit().await.unwrap();
}

async fn list(e: &Env, token: &str, query: &str) -> (StatusCode, Value) {
    let path = account_path(e.a.id, &format!("/envelopes{query}"));
    let (status, _, body) = e.call(LIST, Method::GET, &path, Some(token), None).await;
    (status, body)
}

async fn status_of_many(e: &Env, token: &str, query: &str, body: &Value) -> (StatusCode, Value) {
    let path = account_path(e.a.id, &format!("/envelopes/status{query}"));
    let (status, _, body) = e
        .call(STATUS_OF_MANY, Method::PUT, &path, Some(token), Some(body))
        .await;
    (status, body)
}

/// The IDs of a list's envelopes, in order.
fn ids_of(got: &(StatusCode, Value)) -> Vec<String> {
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    got.1["envelopes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|envelope| envelope["envelopeId"].as_str().unwrap().to_owned())
        .collect()
}

/// `resultSetSize`, `totalSetSize`, `startPosition` and `endPosition`.
fn positions(got: &(StatusCode, Value)) -> [&str; 4] {
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    [
        "resultSetSize",
        "totalSetSize",
        "startPosition",
        "endPosition",
    ]
    .map(|key| got.1[key].as_str().unwrap())
}

fn texts(ids: &[EnvelopeId]) -> Vec<String> {
    ids.iter().map(ToString::to_string).collect()
}

/// `n` fresh IDs of no envelope, after `first`.
fn many_ids(first: EnvelopeId, n: usize) -> Vec<String> {
    let mut ids = vec![first.to_string()];
    ids.extend((1..n).map(|_| EnvelopeId::new().to_string()));
    ids
}

/// A date before every envelope of these tests.
const ALL: &str = "?from_date=2000-01-01";

#[tokio::test]
async fn list_needs_a_filter() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    for query in [
        "",
        "?status=any",
        "?to_date=2030-01-01",
        "?count=10&start_position=0&include=recipients",
    ] {
        let got = list(&e, &token, query).await;
        assert_code(&got, "INVALID_REQUEST_PARAMETER");
    }
    for query in [
        ALL.to_owned(),
        format!("?envelope_ids={id}"),
        "?folder_ids=draft".to_owned(),
    ] {
        let got = list(&e, &token, &query).await;
        assert_eq!(ids_of(&got), texts(&[id]), "{query}");
        assert_eq!(positions(&got), ["1", "1", "0", "0"]);
        assert_eq!(
            keys(&got.1),
            BTreeSet::from([
                "resultSetSize",
                "totalSetSize",
                "startPosition",
                "endPosition",
                "envelopes",
            ])
        );
    }
    // A bad value, a parameter given twice, and bytes that are not UTF-8.
    for query in [
        "?from_date=yesterday",
        "?from_date=",
        "?from_date=2000-01-01&from_date=2000-01-01",
        "?from_date=2000-01-01&to_date=x",
        "?from_date=2000-01-01&status=nope",
        "?from_date=2000-01-01&count=-1",
        "?from_date=2000-01-01&count=x",
        "?from_date=2000-01-01&start_position=-1",
        "?envelope_ids=",
        "?envelope_ids=%FF",
    ] {
        let got = list(&e, &token, query).await;
        assert_code(&got, "INVALID_REQUEST_PARAMETER");
    }
    // Parameters that are not read do no harm.
    let got = list(&e, &token, &format!("{ALL}&order=desc&order=asc")).await;
    assert_eq!(ids_of(&got), texts(&[id]));
}

#[tokio::test]
async fn list_from_date() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    // `t0()` is 2027-01-15T08:00:00Z.
    let ms = Duration::milliseconds(1);
    let midnight = t0() - Duration::hours(8);
    let rows = [
        midnight - ms,
        midnight,
        t0() - ms,
        t0(),
        t0() + Duration::hours(1),
    ]
    .map(|at| sent_row(&e, e.sender_a.id, at));
    insert_rows(&e, &rows).await;
    let all = rows.each_ref().map(|row| row.id);
    for (query, expected) in [
        // The bound itself is in `from_date` and out of `to_date`.
        ("?from_date=2027-01-15T08:00:00Z", &all[3..]),
        ("?from_date=2027-01-15T10:00:00%2B02:00", &all[3..]),
        (
            "?from_date=2027-01-01&to_date=2027-01-15T08:00:00Z",
            &all[..3],
        ),
        // A date alone is the start of its day.
        ("?from_date=2027-01-15", &all[1..]),
        ("?from_date=2027-01-01&to_date=2027-01-15", &all[..1]),
        ("?from_date=2027-01-16", &all[5..]),
        // Between two milliseconds: the earlier one is before it.
        ("?from_date=2027-01-15T07:59:59.9995Z", &all[3..]),
    ] {
        let got = list(&e, &token, query).await;
        assert_eq!(ids_of(&got), texts(expected), "{query}");
    }
}

#[tokio::test]
async fn list_status_any() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut rows = [0, 1, 2].map(|h| sent_row(&e, e.sender_a.id, t0() + Duration::hours(h)));
    rows[0].status = EnvelopeStatus::Created;
    rows[0].folder = Folder::Draft;
    rows[2].status = EnvelopeStatus::Voided;
    insert_rows(&e, &rows).await;
    let [draft, sent, voided] = rows.each_ref().map(|row| row.id);
    for (status, expected) in [
        ("any", vec![draft, sent, voided]),
        ("sent,Any", vec![draft, sent, voided]),
        ("sent", vec![sent]),
        ("Voided,%20created,voided", vec![draft, voided]),
        ("completed", vec![]),
    ] {
        let got = list(&e, &token, &format!("{ALL}&status={status}")).await;
        assert_eq!(ids_of(&got), texts(&expected), "{status}");
    }
}

#[tokio::test]
async fn list_count_capped() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let rows: Vec<EnvelopeRow> = (0..1001)
        .map(|i| sent_row(&e, e.sender_a.id, t0() + Duration::seconds(i)))
        .collect();
    insert_rows(&e, &rows).await;
    for (count, expected) in [
        ("&count=5000", ["1000", "1001", "0", "999"]),
        ("&count=1000", ["1000", "1001", "0", "999"]),
        ("", ["100", "1001", "0", "99"]),
        ("&count=0", ["0", "1001", "0", "0"]),
    ] {
        let got = list(&e, &token, &format!("{ALL}{count}")).await;
        assert_eq!(positions(&got), expected, "{count:?}");
    }
}

#[tokio::test]
async fn list_pages() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    // Stored newest first; listed by last status change.
    let rows: Vec<EnvelopeRow> = (0..5)
        .rev()
        .map(|h| sent_row(&e, e.sender_a.id, t0() + Duration::hours(h)))
        .collect();
    insert_rows(&e, &rows).await;
    let ordered: Vec<EnvelopeId> = rows.iter().rev().map(|row| row.id).collect();
    for (start, expected, sizes) in [
        (0, &ordered[..2], ["2", "5", "0", "1"]),
        (2, &ordered[2..4], ["2", "5", "2", "3"]),
        (4, &ordered[4..], ["1", "5", "4", "4"]),
        (9, &ordered[5..], ["0", "5", "9", "9"]),
    ] {
        let got = list(&e, &token, &format!("{ALL}&count=2&start_position={start}")).await;
        assert_eq!(ids_of(&got), texts(expected), "{start}");
        assert_eq!(positions(&got), sizes, "{start}");
    }
}

#[tokio::test]
async fn list_hides_others_envelopes() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let (other_user, other) = other_sender(&e).await;
    let mine = sent_row(&e, e.sender_a.id, t0());
    let theirs = sent_row(&e, other_user.id, t0() + Duration::hours(1));
    insert_rows(&e, &[mine.clone(), theirs.clone()]).await;
    let admin = e.token_a(&e.admin_a).await;
    for query in [
        ALL.to_owned(),
        format!("?envelope_ids={},{}", mine.id, theirs.id),
        "?folder_ids=sentitems".to_owned(),
    ] {
        for (token, expected, total) in [
            (&token, vec![mine.id], "1"),
            (&other, vec![theirs.id], "1"),
            (&admin, vec![mine.id, theirs.id], "2"),
        ] {
            let got = list(&e, token, &query).await;
            assert_eq!(ids_of(&got), texts(&expected), "{query}");
            // Nor does the count tell of them.
            assert_eq!(positions(&got)[1], total, "{query}");
        }
    }
}

#[tokio::test]
async fn list_envelope_ids() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let rows = [0, 1].map(|h| sent_row(&e, e.sender_a.id, t0() + Duration::hours(h)));
    insert_rows(&e, &rows).await;
    let [a, b] = rows.each_ref().map(|row| row.id);
    for (ids, expected) in [
        (format!("{b}"), vec![b]),
        (format!("{b},{a},{b}"), vec![a, b]),
        (format!("not-a-guid,{a}"), vec![a]),
        // Nothing but IDs of no envelope: an empty list, never all.
        ("not-a-guid".to_owned(), vec![]),
        (EnvelopeId::new().to_string(), vec![]),
    ] {
        let got = list(&e, &token, &format!("?envelope_ids={ids}")).await;
        assert_eq!(ids_of(&got), texts(&expected), "{ids}");
    }
    let ids = many_ids(a, 1000).join(",");
    let got = list(&e, &token, &format!("?envelope_ids={ids}")).await;
    assert_eq!(ids_of(&got), texts(&[a]));
    let ids = many_ids(a, 1001).join(",");
    let got = list(&e, &token, &format!("?envelope_ids={ids}")).await;
    assert_code(&got, "INVALID_REQUEST_PARAMETER");
}

/// The recycle bin is listed only when it is named (D-0004).
#[tokio::test]
async fn list_folders() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut rows = [0, 1].map(|h| sent_row(&e, e.sender_a.id, t0() + Duration::hours(h)));
    rows[1].folder = Folder::RecycleBin;
    rows[1].deleted_at = Some(t0());
    insert_rows(&e, &rows).await;
    let [kept, deleted] = rows.each_ref().map(|row| row.id);
    for (query, expected) in [
        (ALL.to_owned(), vec![kept]),
        (format!("?envelope_ids={kept},{deleted}"), vec![kept]),
        ("?folder_ids=sentitems".to_owned(), vec![kept]),
        ("?folder_ids=RecycleBin".to_owned(), vec![deleted]),
        (
            "?folder_ids=recyclebin,sentitems".to_owned(),
            vec![kept, deleted],
        ),
        ("?folder_ids=inbox".to_owned(), vec![]),
    ] {
        let got = list(&e, &token, &query).await;
        assert_eq!(ids_of(&got), texts(&expected), "{query}");
    }
    for query in ["?folder_ids=archive", "?folder_ids=", "?folder_ids=draft,"] {
        let got = list(&e, &token, query).await;
        assert_code(&got, "FOLDER_DOES_NOT_EXIST");
    }
}

#[tokio::test]
async fn list_include_embeds() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut first = signer(1);
    first["accessCode"] = json!(MARKER);
    let body = json!({
        "documents": [doc(1, &pdf(100))],
        "recipients": {"signers": [first]},
        "customFields": {"textCustomFields": [{"name": "n", "value": "v"}]},
    });
    let (status, summary) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id = summary["envelopeId"].as_str().unwrap().to_owned();

    let embedded = ["recipients", "envelopeDocuments", "customFields"];
    let got = list(&e, &token, ALL).await;
    assert_eq!(ids_of(&got), vec![id.clone()]);
    for key in embedded {
        assert!(got.1["envelopes"][0].get(key).is_none(), "{key}");
    }
    // Each envelope is what `GET` answers for it.
    for include in ["", "&include=recipients,documents,custom_fields"] {
        let got = list(&e, &token, &format!("{ALL}{include}")).await;
        let (_, alone) = get(&e, &token, &id, &include.replace('&', "?")).await;
        assert_eq!(got.1["envelopes"][0], alone);
        assert!(!got.1.to_string().contains(MARKER), "{}", got.1);
    }
    let got = list(
        &e,
        &token,
        &format!("{ALL}&include=custom_fields,documents"),
    )
    .await;
    let envelope = &got.1["envelopes"][0];
    assert!(envelope.get("recipients").is_none(), "{envelope}");
    assert_eq!(envelope["envelopeDocuments"][0]["documentId"], "1");
    assert_eq!(envelope["customFields"]["textCustomFields"][0]["name"], "n");
}

#[tokio::test]
async fn status_of_many_request_body() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut rows = [0, 1, 2].map(|h| sent_row(&e, e.sender_a.id, t0() + Duration::hours(h)));
    rows[1].status = EnvelopeStatus::Voided;
    let hidden = sent_row(&e, e.admin_a.id, t0());
    insert_rows(&e, &rows).await;
    insert_rows(&e, std::slice::from_ref(&hidden)).await;
    let [a, b, c] = rows.each_ref().map(|row| row.id);
    let body = json!({"envelopeIds": [
        c.to_string(), a.to_string(), b.to_string(), a.to_string(),
        "not-a-guid", hidden.id.to_string(), EnvelopeId::new().to_string(),
    ]});
    let form = "?envelope_ids=request_body";
    for (query, expected, sizes) in [
        ("", vec![a, b, c], ["3", "3", "0", "2"]),
        ("&status=voided", vec![b], ["1", "1", "0", "0"]),
        (
            "&from_date=2027-01-15T09:00:00Z",
            vec![b, c],
            ["2", "2", "0", "1"],
        ),
        (
            "&to_date=2027-01-15T09:00:00Z",
            vec![a],
            ["1", "1", "0", "0"],
        ),
        ("&count=1&start_position=1", vec![b], ["1", "3", "1", "1"]),
        // Not parameters of this operation.
        (
            "&folder_ids=nope&include=recipients&include=documents",
            vec![a, b, c],
            ["3", "3", "0", "2"],
        ),
    ] {
        let got = status_of_many(&e, &token, &format!("{form}{query}"), &body).await;
        assert_eq!(ids_of(&got), texts(&expected), "{query}");
        assert_eq!(positions(&got), sizes, "{query}");
        assert!(got.1["envelopes"][0].get("recipients").is_none());
    }
    let body = json!({"envelopeIds": ["not-a-guid"]});
    let got = status_of_many(&e, &token, form, &body).await;
    assert_eq!(positions(&got), ["0", "0", "0", "0"]);

    let body = json!({"envelopeIds": many_ids(a, 1000)});
    let got = status_of_many(&e, &token, form, &body).await;
    assert_eq!(ids_of(&got), texts(&[a]));
}

#[tokio::test]
async fn status_of_many_needs_request_body() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    let body = json!({"envelopeIds": [id.to_string()]});
    for query in [
        String::new(),
        "?envelope_ids=".to_owned(),
        "?envelope_ids=Request_Body".to_owned(),
        format!("?envelope_ids={id}"),
        "?from_date=2000-01-01".to_owned(),
        "?envelope_ids=request_body&envelope_ids=request_body".to_owned(),
        "?envelope_ids=request_body&status=nope".to_owned(),
    ] {
        let got = status_of_many(&e, &token, &query, &body).await;
        assert_code(&got, "INVALID_REQUEST_PARAMETER");
    }
    let form = "?envelope_ids=request_body";
    for body in [
        json!({}),
        json!({"envelopeIds": null}),
        json!({"envelopeIds": []}),
        json!({"envelopeIds": many_ids(id, 1001)}),
    ] {
        let got = status_of_many(&e, &token, form, &body).await;
        assert_code(&got, "INVALID_REQUEST_PARAMETER");
    }
    let got = status_of_many(&e, &token, form, &json!({"envelopeIds": id.to_string()})).await;
    assert_code(&got, "INVALID_REQUEST_BODY");
    let got = status_of_many(&e, &token, form, &body).await;
    assert_eq!(ids_of(&got), texts(&[id]));
}
