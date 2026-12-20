//! Create and get envelopes (Plan 1.3 Task 7; spec §8.2, §8.3, §8.4, §8.8,
//! §9.3; D-0005, D-0006, D-0130, D-0134): JSON and multipart create, the
//! limits, blob clean-up, preparation and its budget, the refused and
//! ignored fields, and `GET` with `include`.

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use axum::http::{Method, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::{CommitMode, Env, account_path, env, env_full, env_with, error_code, t0};
use serde_json::{Value, json};
use signxline_api::fields::{IGNORED_FIELDS, REFUSED_FIELDS};
use signxline_api::model::{DocumentInput, EnvelopeDefinition};
use signxline_api::recipients::RecipientInput;
use signxline_api::{ApiConfig, ApiError, Prepared, PreparedInput, Preparer};
use signxline_core::EnvelopeId;
use signxline_core::audit::verify_chain;
use signxline_core::envelope::{EnvelopeStatus, Folder, RecipientStatus};
use signxline_store::{EnvelopeFilter, EnvelopeRow, RecipientRow, Role};
use time::format_description::well_known::Rfc3339;

const CREATE: &str = "Envelopes_PostEnvelopes";
const GET: &str = "Envelopes_GetEnvelope";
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
    let mut tx = e.store.begin().await.unwrap();
    let events = tx
        .audit_events(e.a.id, &e.admin_viewer(), id)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let chain: Vec<_> = events.iter().map(|r| (r.record.clone(), r.hash)).collect();
    assert_eq!(verify_chain(&chain), Ok(()));
    events.iter().map(|r| r.record.action.clone()).collect()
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
                0..=2 => body[field] = value,
                3..=12 => body["recipients"][field] = value,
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
    for field in IGNORED_FIELDS {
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
        for field in IGNORED_FIELDS {
            let n = logged.iter().filter(|line| has_word(line, field)).count();
            if n != 1 {
                return Err(format!("{field} logged {n} times"));
            }
        }
        if logged.len() != IGNORED_FIELDS.len() {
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
