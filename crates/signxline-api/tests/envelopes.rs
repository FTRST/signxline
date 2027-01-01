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
use common::{
    CommitMode, Env, REST_HOST, account_path, env, env_full, env_with, error_code, link,
    on_both_databases, on_postgres, signer_writer, t0,
};
use serde_json::{Value, json};
use signxline_api::entry::{CodeEntry, Door, Opened, Opening, enter_code, leave, open};
use signxline_api::fields::{IGNORED_ON_CREATE, REFUSED_FIELDS};
use signxline_api::jobs::sweep;
use signxline_api::model::{DocumentInput, EnvelopeDefinition};
use signxline_api::prepare::{Preparation, PrepareWork};
use signxline_api::recipients::RecipientInput;
use signxline_api::state::SESSION_IDLE;
use signxline_api::write::{
    Barred, Change, Fresh, Retry, SessionChange, SignerView, SigningChange, Target, WriteError,
    Writer, write_envelope,
};
use signxline_api::{ApiConfig, ApiError, ApiState, Prepared, PreparedInput, Preparer};
use signxline_core::audit::{Actor, AuditRecord, verify_chain};
use signxline_core::envelope::{Action, EnvelopeStatus, Folder, RecipientStatus, apply};
use signxline_core::fields;
use signxline_core::mail::MailKind;
use signxline_core::tabs::{TabProps, TabType};
use signxline_core::{EnvelopeId, TabId, UserId};
use signxline_oauth::password::hash_password;
use signxline_oauth::{FixedClock, random};
use signxline_store::{
    Account, AdoptedSignatureRow, BlobMeta, Builtin, Checked, CodeAttempt, DELIVER_MAIL_KIND,
    EnvelopeFilter, EnvelopeRow, MailTarget, RecipientRow, RecipientViewRow, Save, Settled, Store,
    TabFilter, TabKind, TabOrigin, TabPosition, TabRow, User, Viewer,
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

on_both_databases! {
    stamping_follows_the_default,
}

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
        .get_envelope(
            e.a.id,
            id,
            &e.admin_viewer(),
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    row
}

async fn read_recipients(e: &Env, id: EnvelopeId) -> Vec<RecipientRow> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx
        .recipients(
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

/// The stored documents' IDs and decrypted contents.
async fn stored_documents(e: &Env, id: EnvelopeId) -> Vec<(u32, Vec<u8>)> {
    let mut tx = e.store.begin().await.unwrap();
    let docs = tx
        .documents(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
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
        .audit_events(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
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
    async fn prepare(&self, work: &PrepareWork) -> Result<Preparation, (ApiError, u32)> {
        let docs = work.inputs();
        let document_id = docs.last().map_or(0, |d| d.document_id);
        Err((ApiError::UnableToLoadDocument { document_id }, document_id))
    }
}

/// A preparer that takes two seconds.
struct SlowPreparer;

#[async_trait]
impl Preparer for SlowPreparer {
    async fn prepare(&self, work: &PrepareWork) -> Result<Preparation, (ApiError, u32)> {
        let docs = work.inputs();
        tokio::time::sleep(StdDuration::from_secs(2)).await;
        Ok(Preparation::of(
            docs.iter()
                .map(|d| Prepared {
                    document_id: d.document_id,
                    pages: Vec::new(),
                })
                .collect(),
        ))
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
        "sent ",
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
                kind: signxline_store::EnvelopeKind::Envelope,
                newest_first: false,
                senders: Vec::new(),
                order: Default::default(),
                descending: false,
                from: None,
                to: None,
                statuses: None,
                ids: None,
                folders: None,
                start: 0,
                count: 10,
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

/// The C# example's header, whose quote is never closed (D-0182).
#[tokio::test]
async fn multipart_unclosed_quote() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let (one, two) = (pdf(100), pdf(200));
    let definition = json!({"documents": [listed(1), listed(3)]});
    let parts: [(&str, &[u8]); 2] = [
        ("file; filename=\"one.pdf;documentid=1", &one),
        ("file; filename=\"two.pdf;documentid=3", &two),
    ];
    let (status, summary) = create_multipart(&e, &token, multipart(&definition, &parts)).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id = envelope_id(&summary);
    assert_eq!(stored_documents(&e, id).await, vec![(1, one), (3, two)]);
    for document in e.read_documents(id).await {
        assert!(!document.name.contains("documentid"), "{}", document.name);
    }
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
            // On a recipient, `null` asks for nothing (tests/names.rs).
            if i > 12 && value.is_null() {
                continue;
            }
            let mut body = json!({
                "documents": [doc(1, &pdf(100))],
                "recipients": {"signers": [signer(1)]},
            });
            match i {
                0..=3 => body[field] = value,
                4..=12 => body["recipients"][field] = value,
                _ => body["recipients"]["signers"][0][field] = value,
            }
            let got = create(&e, &token, &body).await;
            if matches!(field, "templateId" | "templateRoles" | "compositeTemplates")
                && i <= 3
                && !body[field].is_null()
            {
                // Read as a request made from templates (Plan 2.1 spec §5,
                // §6), where `[]` names none.
                assert_refused(
                    &e,
                    &got,
                    StatusCode::BAD_REQUEST,
                    "INVALID_REQUEST_PARAMETER",
                )
                .await;
                continue;
            }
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
        recipient["identityVerification"] = json!("17");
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
    // A multipart definition is read as one made from templates too (Plan
    // 2.1 spec §6): its template is looked for before any part is read.
    let definition = json!({"templateId": "x", "documents": [listed(1)]});
    let got = create_multipart(&e, &token, multipart(&definition, &[(&part(1), &pdf(100))])).await;
    assert_refused(&e, &got, StatusCode::NOT_FOUND, "TEMPLATE_DOES_NOT_EXIST").await;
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

/// The stored `envelopeIdStamping` of `id`.
async fn read_stamping(e: &Env, id: EnvelopeId) -> bool {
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
    prep.envelope_id_stamping
}

/// `GET /envelopes/{id}` and the item of `GET /envelopes?envelope_ids=<id>`
/// both answer `envelopeIdStamping` as `expected`.
async fn assert_stamping_answered(e: &Env, token: &str, id: EnvelopeId, expected: &str) {
    let (status, envelope) = get(e, token, &id.to_string(), "").await;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    assert_eq!(envelope["envelopeIdStamping"], expected, "{envelope}");
    let got = list(e, token, &format!("?envelope_ids={id}")).await;
    assert_eq!(ids_of(&got), texts(&[id]));
    let item = &got.1["envelopes"][0];
    assert_eq!(item["envelopeIdStamping"], expected, "{item}");
}

/// `create_one`'s envelope, with `envelopeIdStamping` set to `stamping`
/// unless it is `None`.
async fn create_stamped(e: &Env, token: &str, status: &str, stamping: Option<Value>) -> EnvelopeId {
    let mut second = signer(2);
    second["routingOrder"] = json!("2");
    let mut body = json!({
        "status": status,
        "emailSubject": "Subject",
        "emailBlurb": "Blurb",
        "documents": [doc(1, &pdf(100))],
        "recipients": {"signers": [signer(1), second]},
    });
    if let Some(stamping) = stamping {
        body["envelopeIdStamping"] = stamping;
    }
    let (code, summary) = create(e, token, &body).await;
    assert_eq!(code, StatusCode::CREATED, "{summary}");
    envelope_id(&summary)
}

/// A create that doesn't say takes the account's value, a draft at once.
async fn stamping_follows_the_default() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let before = create_stamped(&e, &token, "created", None).await;
    e.set_settings(&json!({"envelopeStampingDefaultValue": true}))
        .await;
    // It says that an admin may set it, and one can.
    let settings = e.settings().await;
    assert_eq!(settings["enableEnvelopeStampingByAccountAdmin"], "true");
    for status in ["created", "sent"] {
        for (stamping, expected) in [
            (None, true),
            (Some(json!(null)), true),
            (Some(json!(false)), false),
            (Some(json!("true")), true),
        ] {
            let id = create_stamped(&e, &token, status, stamping.clone()).await;
            assert_eq!(
                read_stamping(&e, id).await,
                expected,
                "{status} {stamping:?}"
            );
        }
    }
    assert!(
        !read_stamping(&e, before).await,
        "a draft keeps what it has"
    );
}

/// Spec §4, D-0149: `envelopeIdStamping` is stored on create and update and
/// answered on every envelope, not ignored.
#[tokio::test]
#[tracing_test::traced_test]
async fn envelope_id_stamping_stored() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;

    // A value of another type: the field's path, nothing stored.
    for value in [json!({"anything": [1, 2]}), json!("yes"), json!(1)] {
        let body = json!({"documents": [doc(1, &pdf(100))], "envelopeIdStamping": value});
        let got = create(&e, &token, &body).await;
        assert_refused(&e, &got, StatusCode::BAD_REQUEST, "INVALID_REQUEST_BODY").await;
        let message = got.1["message"].as_str().unwrap();
        assert!(message.ends_with("envelopeIdStamping"), "{message}");
    }

    // On create: `"true"` and `true` are stored, absent is `false`, and
    // both `GET` and the list answer it.
    for (stamping, expected) in [
        (Some(json!("true")), true),
        (Some(json!(true)), true),
        (Some(json!("FALSE")), false),
        (None, false),
    ] {
        let id = create_stamped(&e, &token, "created", stamping.clone()).await;
        assert_eq!(read_stamping(&e, id).await, expected, "{stamping:?}");
        let text = if expected { "true" } else { "false" };
        assert_stamping_answered(&e, &token, id, text).await;
    }

    // A draft created with `true`, then `false`: stored and answered, one
    // version more, audited by the field's name only.
    let id = create_stamped(&e, &token, "created", Some(json!(true))).await;
    let before = read_envelope(&e, id).await;
    let body = json!({"envelopeIdStamping": false});
    assert_updated(&update(&e, &token, id, "", &body).await, id);
    assert!(!read_stamping(&e, id).await);
    assert_stamping_answered(&e, &token, id, "false").await;
    let after = read_envelope(&e, id).await;
    assert_eq!(after.version, before.version + 1);
    let records = audit_records(&e, id).await;
    assert_eq!(records.len(), 2);
    assert_eq!(records[1].action, "update");
    assert_eq!(
        records[1].details,
        details(&[("fields", "envelopeIdStamping")])
    );
    assert_eq!(records[1].envelope_status, EnvelopeStatus::Created);

    // The same value again: no edit.
    assert_updated(&update(&e, &token, id, "", &body).await, id);
    assert_eq!(read_envelope(&e, id).await, after);
    assert_eq!(audit_records(&e, id).await, records);

    // A value of another type on the update: refused, nothing changes.
    let got = update(&e, &token, id, "", &json!({"envelopeIdStamping": "yes"})).await;
    assert_code(&got, "INVALID_REQUEST_BODY");
    let message = got.1["message"].as_str().unwrap();
    assert!(message.ends_with("envelopeIdStamping"), "{message}");
    assert_eq!(read_envelope(&e, id).await, after);
    assert_eq!(audit_records(&e, id).await, records);
    assert!(!read_stamping(&e, id).await);

    // Created sent with `true`: another value needs a draft, the equal one
    // passes.
    let id = create_stamped(&e, &token, "sent", Some(json!(true))).await;
    let before = read_envelope(&e, id).await;
    let got = update(&e, &token, id, "", &json!({"envelopeIdStamping": false})).await;
    assert_code(&got, "ENVELOPE_INVALID_STATUS");
    let got = update(&e, &token, id, "", &json!({"envelopeIdStamping": true})).await;
    assert_updated(&got, id);
    assert_eq!(read_envelope(&e, id).await, before);
    assert!(read_stamping(&e, id).await);
    assert_eq!(audit_actions(&e, id).await, vec!["create", "send"]);

    // A sent envelope holding the default `false`: the equal value does not
    // stop a void.
    let id = create_stamped(&e, &token, "sent", None).await;
    let body = json!({"status": "voided", "voidedReason": "r", "envelopeIdStamping": "false"});
    assert_updated(&update(&e, &token, id, "", &body).await, id);
    assert_eq!(read_envelope(&e, id).await.status, EnvelopeStatus::Voided);
    assert!(!read_stamping(&e, id).await);

    // Stored, so never logged as an ignored field.
    logs_assert(|lines: &[&str]| {
        let logged = lines.iter().find(|line| {
            line.contains("ignored request field") && has_word(line, "envelopeIdStamping")
        });
        match logged {
            Some(line) => Err(format!("logged as ignored: {line}")),
            None => Ok(()),
        }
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
            "envelopeIdStamping",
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
    e.add_member(other.id, e.a.id, Builtin::Sender).await;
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
    e.add_member(user.id, e.a.id, Builtin::Sender).await;
    let token = e.token_a(&user).await;
    (user, token)
}

fn details(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn prepared(docs: &[PreparedInput]) -> Preparation {
    Preparation::of(
        docs.iter()
            .map(|d| Prepared {
                document_id: d.document_id,
                pages: Vec::new(),
            })
            .collect(),
    )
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
        let row = tx
            .get_envelope(account, id, viewer, signxline_store::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .unwrap();
        let mut document = tx
            .documents(account, viewer, id, signxline_store::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .remove(0);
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
            .replace_document(
                account,
                viewer,
                id,
                &document,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap()
            .unwrap();
        tx.commit().await.unwrap();
        for old in &old {
            blobs.delete(old).await.unwrap();
        }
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
    async fn prepare(&self, work: &PrepareWork) -> Result<Preparation, (ApiError, u32)> {
        let docs = work.inputs();
        let run = {
            let mut seen = self.seen.lock().unwrap();
            seen.push(docs[0].bytes.to_vec());
            seen.len()
        };
        if run <= self.times {
            let replacer = self.replacer.get().unwrap();
            replacer.replace(&replacement(run)).await;
        }
        Ok(prepared(&docs))
    }
}

/// Holds its first two runs until both have started.
struct MeetingPreparer {
    runs: AtomicUsize,
    both: Barrier,
}

#[async_trait]
impl Preparer for MeetingPreparer {
    async fn prepare(&self, work: &PrepareWork) -> Result<Preparation, (ApiError, u32)> {
        let docs = work.inputs();
        if self.runs.fetch_add(1, Ordering::SeqCst) < 2 {
            self.both.wait().await;
        }
        Ok(prepared(&docs))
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
    let docs = tx
        .documents(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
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
    for status in ["completed", "delivered", "declined", "sent ", "draft", ""] {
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
    let got = update(
        &e,
        &token,
        id,
        "?advanced_update=true",
        &json!({"somethingNew":1}),
    )
    .await;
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
    assert_eq!((row.status, row.version), (EnvelopeStatus::Created, 2));
}

/// A `workflow` that is wrong or asks for something not built yet is refused,
/// and nothing is sent; an empty one is accepted.
#[tokio::test]
async fn update_with_a_workflow_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    for (workflow, code) in [
        (json!({"workflowSteps": [{}]}), "INVALID_REQUEST_BODY"),
        (
            json!({"scheduledSending": {"bulkListId": "x"}}),
            "NOT_IMPLEMENTED_IN_THIS_RELEASE",
        ),
    ] {
        let body = json!({"status": "sent", "workflow": workflow});
        assert_code(&update(&e, &token, id, "", &body).await, code);
    }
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
    async fn prepare(&self, work: &PrepareWork) -> Result<Preparation, (ApiError, u32)> {
        let docs = work.inputs();
        self.clock.get().unwrap().advance(Duration::minutes(5));
        Ok(prepared(&docs))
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
        kind: signxline_store::EnvelopeKind::Envelope,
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
        brand: None,
        brand_locked: false,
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
    let got = list(&e, &token, &format!("{ALL}&query_budget=1&query_budget=2")).await;
    assert_eq!(ids_of(&got), texts(&[id]));
}

#[tokio::test]
async fn list_by_sender() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let (other_user, _) = other_sender(&e).await;
    let admin = e.token_a(&e.admin_a).await;
    let mine = sent_row(&e, e.sender_a.id, t0());
    let theirs = sent_row(&e, other_user.id, t0() + Duration::hours(1));
    let own = sent_row(&e, e.admin_a.id, t0() + Duration::hours(2));
    insert_rows(&e, &[mine.clone(), theirs.clone(), own.clone()]).await;
    let by_id = format!("user_id={}", other_user.id);
    for (token, query, expected) in [
        (&admin, by_id.as_str(), vec![theirs.id]),
        (&admin, "user_filter=Sender", vec![own.id]),
        (
            &admin,
            "email=OTHER%40example.test&user_name=Other",
            vec![theirs.id],
        ),
        (&admin, "email=other%40example.test&user_name=X", vec![]),
        (
            &admin,
            "email=other%40example.test&user_name=+Other+",
            vec![],
        ),
        (&token, "user_filter=sender", vec![mine.id]),
        // Another member's envelopes stay hidden, without a trace.
        (&token, by_id.as_str(), vec![]),
        (&token, "email=other%40example.test&user_name=Other", vec![]),
    ] {
        let got = list(&e, token, &format!("{ALL}&{query}")).await;
        assert_eq!(ids_of(&got), texts(&expected), "{query}");
        assert_eq!(positions(&got)[1], expected.len().to_string(), "{query}");
    }
    for query in [
        "user_id=x",
        "user_id=",
        "user_filter=nobody",
        "user_filter=sender,recipient",
        "email=other%40example.test",
        "user_name=Other",
        "email=a%00&user_name=Other",
        "email=%FF&user_name=Other",
    ] {
        let got = list(&e, &admin, &format!("{ALL}&{query}")).await;
        assert_code(&got, "INVALID_REQUEST_PARAMETER");
    }
    for query in ["user_filter=recipient", "user_filter=recipient_only"] {
        let got = list(&e, &admin, &format!("{ALL}&{query}")).await;
        assert_code(&got, "NOT_IMPLEMENTED_IN_THIS_RELEASE");
    }
    // A sender alone is no filter to start from.
    let got = list(&e, &admin, &format!("?{by_id}")).await;
    assert_code(&got, "INVALID_REQUEST_PARAMETER");
}

#[tokio::test]
async fn list_in_order() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let row = |subject: &str, created, changed| EnvelopeRow {
        email_subject: subject.to_owned(),
        created_at: t0() + Duration::hours(created),
        last_status_at: t0() + Duration::hours(changed),
        ..sent_row(&e, e.sender_a.id, t0())
    };
    let (a, b, c) = (row("B", 1, 8), row("C", 3, 7), row("A", 2, 9));
    insert_rows(&e, &[a.clone(), b.clone(), c.clone()]).await;
    for (query, expected) in [
        ("", [&b, &a, &c]),
        ("&order=asc", [&b, &a, &c]),
        ("&order=DESC", [&c, &a, &b]),
        ("&order_by=status_changed&order=desc", [&c, &a, &b]),
        ("&order_by=last_modified&order=desc", [&c, &a, &b]),
        ("&order_by=created", [&a, &c, &b]),
        ("&order_by=Created&order=desc", [&b, &c, &a]),
        ("&order_by=subject", [&c, &a, &b]),
    ] {
        let got = list(&e, &token, &format!("{ALL}{query}")).await;
        assert_eq!(ids_of(&got), texts(&expected.map(|r| r.id)), "{query}");
    }
    for word in ["sent", "completed", "status", "user_name"] {
        let got = list(&e, &token, &format!("{ALL}&order_by={word}")).await;
        assert_eq!(ids_of(&got).len(), 3, "{word}");
    }
    for query in [
        "order=up",
        "order=",
        "order_by=name",
        "order_by=subject,expire",
        "order=asc&order=asc",
    ] {
        let got = list(&e, &token, &format!("{ALL}&{query}")).await;
        assert_code(&got, "INVALID_REQUEST_PARAMETER");
    }
    for word in ["action_required", "envelope_name", "signer_list", "expire"] {
        let got = list(&e, &token, &format!("{ALL}&order_by={word}")).await;
        assert_code(&got, "NOT_IMPLEMENTED_IN_THIS_RELEASE");
        assert!(got.1["message"].as_str().unwrap().contains(word));
    }
}

#[tokio::test]
async fn recipients_answer_the_decline_reason() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    let viewer = Viewer::new(e.sender_a.id, false);
    let mut tx = e.store.begin().await.unwrap();
    let mut row = tx
        .recipients(e.a.id, &viewer, id, signxline_store::EnvelopeKind::Envelope)
        .await
        .unwrap()
        .remove(0);
    row.status = RecipientStatus::Declined;
    row.declined_at = Some(t0());
    row.decline_reason = Some("Wrong “price”".to_owned());
    assert!(
        tx.update_recipient(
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
    let path = account_path(e.a.id, &format!("/envelopes/{id}/recipients"));
    let (status, _, got) = e
        .call(
            "Recipients_GetRecipients",
            Method::GET,
            &path,
            Some(&token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["signers"][0]["declinedReason"], "Wrong “price”");
    assert!(got["signers"][1].get("declinedReason").is_none());
    let got = list(&e, &token, &format!("{ALL}&include=recipients")).await;
    assert_eq!(
        got.1["envelopes"][0]["recipients"]["signers"][0]["declinedReason"],
        "Wrong “price”"
    );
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

// ------------------------------------------------------------------- mails

/// The mails queued after the first `skip`, by kind and by whom they go to
/// (`None` is the sender), after checking that every mail is stored and has
/// one job.
async fn mails_after(e: &Env, id: EnvelopeId, skip: usize) -> Vec<(MailKind, Option<u32>)> {
    let mails = e.faults.mails();
    let jobs = e.faults.enqueued(DELIVER_MAIL_KIND);
    assert_eq!(mails.len(), jobs.len());
    let recipients = read_recipients(e, id).await;
    let mut tx = e.store.begin().await.unwrap();
    let mut out = Vec::new();
    for (mail, (_, job)) in mails.iter().zip(&jobs) {
        assert_eq!(tx.mail(mail.id).await.unwrap().as_ref(), Some(mail));
        assert_eq!(job.payload, json!({ "mail": mail.id }));
        assert_eq!(job.max_attempts, 12);
        let to = match mail.to {
            MailTarget::Sender(envelope) => {
                assert_eq!(envelope, id);
                None
            }
            MailTarget::Member(..) => panic!("unexpected group mail"),
            MailTarget::Recipient(guid) => Some(
                recipients
                    .iter()
                    .find(|r| r.recipient_id_guid == guid)
                    .unwrap()
                    .recipient_id,
            ),
        };
        out.push((mail.kind, to));
    }
    tx.rollback().await.unwrap();
    out.split_off(skip)
}

fn invitation(recipient: u32) -> (MailKind, Option<u32>) {
    (MailKind::Invitation, Some(recipient))
}

/// Three signers and a carbon copy in the first routing order, the second
/// signer embedded, and a signer in the second.
fn with_everyone(status: &str) -> Value {
    let mut embedded = signer(2);
    embedded["clientUserId"] = json!("1000");
    let mut later = signer(5);
    later["routingOrder"] = json!("2");
    json!({
        "status": status,
        "emailSubject": "Subject",
        "documents": [doc(1, &pdf(100))],
        "recipients": {
            "signers": [signer(1), embedded, signer(3), later],
            "carbonCopies": [signer(4)],
        },
    })
}

#[tokio::test]
async fn a_send_queues_invitations() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    // In one request, and as a draft that is sent later.
    let (code, summary) = create(&e, &token, &with_everyone("sent")).await;
    assert_eq!(code, StatusCode::CREATED, "{summary}");
    let id = envelope_id(&summary);
    let wanted = vec![invitation(1), invitation(3)];
    assert_eq!(mails_after(&e, id, 0).await, wanted);

    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let (_, summary) = create(&e, &token, &with_everyone("created")).await;
    let id = envelope_id(&summary);
    assert!(mails_after(&e, id, 0).await.is_empty());
    assert_updated(
        &update(&e, &token, id, "", &json!({"status": "sent"})).await,
        id,
    );
    assert_eq!(mails_after(&e, id, 0).await, wanted);

    // A resend asks the same again.
    let got = update(&e, &token, id, "?resend_envelope=true", &json!({})).await;
    assert_updated(&got, id);
    assert_eq!(mails_after(&e, id, 2).await, wanted);

    let void = json!({"status": "voided", "voidedReason": "R"});
    assert_updated(&update(&e, &token, id, "", &void).await, id);
    let voided = vec![(MailKind::Voided, Some(1)), (MailKind::Voided, Some(3))];
    assert_eq!(mails_after(&e, id, 4).await, voided);
}

#[tokio::test]
async fn a_refused_send_queues_nothing() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    // Nobody to send it to.
    let mut body = with_everyone("created");
    body["recipients"] = json!({});
    let (_, summary) = create(&e, &token, &body).await;
    let id = envelope_id(&summary);
    let got = update(&e, &token, id, "", &json!({"status": "sent"})).await;
    assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
    // Sent already.
    let id = create_one(&e, &token, "sent").await;
    assert_eq!(e.faults.mails().len(), 1);
    let got = update(&e, &token, id, "", &json!({"status": "sent"})).await;
    assert_code(&got, "ENVELOPE_INVALID_STATUS");
    assert_eq!(e.faults.mails().len(), 1);
    assert_eq!(e.faults.enqueued(DELIVER_MAIL_KIND).len(), 1);
}

#[tokio::test]
async fn a_lost_write_queues_nothing() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    let send = json!({"status": "sent"});
    e.faults.lose_updates.store(10, Ordering::SeqCst);
    let got = update(&e, &token, id, "", &send).await;
    assert_code(&got, "ENVELOPE_INVALID_STATUS");
    assert!(e.faults.mails().is_empty());
    assert!(e.faults.enqueued(DELIVER_MAIL_KIND).is_empty());

    // One that wins at the second try queues once.
    e.faults.lose_updates.store(1, Ordering::SeqCst);
    assert_updated(&update(&e, &token, id, "", &send).await, id);
    assert_eq!(mails_after(&e, id, 0).await, [invitation(1)]);

    // And one whose commit fails leaves neither the mail nor its job.
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "created").await;
    e.faults.set_commit(CommitMode::Fail);
    let got = update(&e, &token, id, "", &send).await;
    assert_eq!(got.0, StatusCode::INTERNAL_SERVER_ERROR, "{}", got.1);
    let (mail, job) = (
        e.faults.mails().remove(0),
        e.faults.enqueued(DELIVER_MAIL_KIND).remove(0),
    );
    let mut tx = e.store.begin().await.unwrap();
    assert_eq!(tx.mail(mail.id).await.unwrap(), None);
    tx.rollback().await.unwrap();
    assert!(e.store.get_job(job.0).await.unwrap().is_none());
}

/// Recipient 1 is invited, then waits again behind a new one. They still hold
/// their invitation when the envelope is voided, unless their address has
/// changed: the new one never got any. Nor did they if it was still queued.
#[tokio::test]
async fn void_reaches_those_invited_before() {
    for (tried, new_address) in [(true, false), (true, true), (false, false)] {
        let e = env().await;
        let token = e.token_a(&e.sender_a).await;
        let mut first = signer(1);
        first["routingOrder"] = json!("2");
        let mut body = with_everyone("sent");
        body["recipients"] = json!({"signers": [first]});
        let (_, summary) = create(&e, &token, &body).await;
        let id = envelope_id(&summary);
        if tried {
            let mail = e.faults.mails().remove(0);
            let mut tx = e.store.begin().await.unwrap();
            assert!(tx.begin_mail(mail.id).await.unwrap());
            tx.commit().await.unwrap();
        }

        let mut lower = signer(2);
        lower["routingOrder"] = json!("1");
        let post = ("Recipients_PostRecipients", Method::POST);
        let body = json!({"signers": [lower]});
        let got = e.on_envelope(post, id, "/recipients", &token, Some(&body));
        let (code, answer) = got.await;
        assert_eq!(code, StatusCode::CREATED, "{answer}");
        let waiting = &read_recipients(&e, id).await[1];
        assert_eq!(waiting.recipient_id, 1);
        assert_eq!(waiting.status, RecipientStatus::Created);
        if new_address {
            let put = ("Recipients_PutRecipients", Method::PUT);
            let body = json!({"signers": [{"recipientId": "1", "email": "new@example.test"}]});
            let got = e.on_envelope(put, id, "/recipients", &token, Some(&body));
            let (code, answer) = got.await;
            assert_eq!(code, StatusCode::OK, "{answer}");
            assert_eq!(read_recipients(&e, id).await[1].email, "new@example.test");
        }
        let wanted = [invitation(1), invitation(2)];
        assert_eq!(mails_after(&e, id, 0).await, wanted);

        let void = json!({"status": "voided", "voidedReason": "R"});
        assert_updated(&update(&e, &token, id, "", &void).await, id);
        let mut told = vec![(MailKind::Voided, Some(2))];
        if tried && !new_address {
            told.push((MailKind::Voided, Some(1)));
        }
        assert_eq!(mails_after(&e, id, 2).await, told, "{tried} {new_address}");
    }
}

// ----------------------------------------------------- signers as writers

/// Applies `action` of the writer's recipient as the signing page will, and
/// sets their user agent.
async fn sign(
    e: &Env,
    writer: &Writer,
    id: EnvelopeId,
    action: fn(u32) -> Action,
    session: SessionChange,
) -> Result<usize, WriteError> {
    let target = Target::new(&e.api, writer, id, Some("192.0.2.7".to_owned()));
    let now = target.now;
    let recipient_id = writer.signer().unwrap().at.recipient;
    write_envelope(&target, Retry::Fresh, |fresh: &Fresh| {
        assert!(fresh.session.is_some());
        let action = action(recipient_id);
        let next =
            apply(&fresh.state(), &action, now).map_err(|_| ApiError::EnvelopeInvalidStatus)?;
        let mut row = fresh
            .recipients
            .iter()
            .find(|r| r.recipient_id == recipient_id)
            .unwrap()
            .clone();
        row.user_agent = Some("A browser".to_owned());
        let mut change = Change::new(next, fresh.signing_values.len());
        change.signing = Some(SigningChange {
            recipient: row,
            values: (session != SessionChange::Keep).then(BTreeMap::new),
            session,
        });
        Ok(change)
    })
    .await
}

fn delivered(recipient_id: u32) -> Action {
    Action::Delivered { recipient_id }
}

fn completed(recipient_id: u32) -> Action {
    Action::Completed { recipient_id }
}

#[tokio::test]
async fn a_signer_writes_with_their_session() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    let writer = signer_writer(&e, id, 1).await;
    let grant = writer.signer().unwrap();
    assert!(
        sign(
            &e,
            &writer,
            id,
            |_| Action::Void {
                reason: "no".into()
            },
            SessionChange::Keep
        )
        .await
        .is_err()
    );
    let opened = sign(&e, &writer, id, delivered, SessionChange::Keep).await;
    assert_eq!(opened.unwrap(), 0);
    let row = read_recipients(&e, id).await.remove(0);
    assert_eq!(row.status, RecipientStatus::Delivered);
    assert_eq!(row.user_agent.as_deref(), Some("A browser"));

    let field = field_of(&e, id, 1).await;
    let mut tx = e.store.begin().await.unwrap();
    let value = json!("x");
    let saved = tx.put_signing_value(&grant, SESSION_IDLE, t0(), field, 1, Some(&value));
    assert_eq!(saved.await.unwrap(), Save::Saved);
    tx.commit().await.unwrap();

    // The end: the next signer is invited, in the write that ends the session
    // and deletes the saved values.
    let finished = sign(&e, &writer, id, completed, SessionChange::End).await;
    assert_eq!(finished.unwrap(), 1);
    assert_eq!(mails_after(&e, id, 0).await, [invitation(1), invitation(2)]);
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.signing_values(&grant.at).await.unwrap().is_empty());
    let session = tx
        .session_for_redirect(grant.session, grant.secret_hash)
        .await;
    assert!(session.unwrap().unwrap().0.ended_at.is_some());
    tx.rollback().await.unwrap();

    // The trail names the recipient, and where they were.
    let records = audit_records(&e, id).await;
    let theirs = Actor::Recipient {
        guid: row.recipient_id_guid,
        name: "Signer 1".to_owned(),
    };
    let by_them: Vec<_> = records.iter().filter(|r| r.actor == theirs).collect();
    assert_eq!(by_them.len(), records.len() - 2);
    assert!(!by_them.is_empty());
    for record in by_them {
        assert_eq!(record.client_ip.as_deref(), Some("192.0.2.7"));
    }
}

#[tokio::test]
async fn a_signer_without_a_session_writes_nothing() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    let other = create_one(&e, &token, "sent").await;
    let before = (read_envelope(&e, id).await, audit_records(&e, id).await);
    let open =
        async |writer: &Writer, id| sign(&e, writer, id, delivered, SessionChange::Keep).await;

    let mut wrong = signer_writer(&e, id, 1).await;
    let mut changed = wrong.signer().unwrap();
    changed.secret_hash = [8; 32];
    wrong = Writer::recipient(
        e.a.clone(),
        e.sender_a.id,
        changed,
        signxline_store::Person {
            name: "Signer 1",
            email: "",
        },
    );
    let mut another = signer_writer(&e, id, 1).await;
    let mut changed = another.signer().unwrap();
    changed.at.recipient = 2;
    another = Writer::recipient(
        e.a.clone(),
        e.sender_a.id,
        changed,
        signxline_store::Person {
            name: "Signer 1",
            email: "",
        },
    );
    let elsewhere = signer_writer(&e, other, 1).await;
    let ended = signer_writer(&e, id, 1).await;
    let mut tx = e.store.begin().await.unwrap();
    let grant = ended.signer().unwrap();
    let done = tx.end_signing_session(&grant, SESSION_IDLE, t0());
    assert_eq!(done.await.unwrap(), Checked::Done);
    tx.commit().await.unwrap();
    for writer in [&wrong, &another, &elsewhere, &ended] {
        let result = open(writer, id).await;
        assert!(matches!(result, Err(WriteError::SessionOver)), "{result:?}");
    }
    // Idle for too long.
    let idle = signer_writer(&e, id, 1).await;
    e.clock.set(t0() + Duration::minutes(20));
    let result = open(&idle, id).await;
    assert!(matches!(result, Err(WriteError::SessionOver)), "{result:?}");
    e.clock.set(t0());

    assert_eq!(read_envelope(&e, id).await, before.0);
    assert_eq!(audit_records(&e, id).await, before.1);
    assert!(open(&idle, id).await.is_ok());
}

/// A signing change is the signer's own, never another recipient's or a correction.
#[tokio::test]
async fn a_signing_change_is_the_signers_own() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    let before = (read_envelope(&e, id).await, read_recipients(&e, id).await);
    let signer = signer_writer(&e, id, 1).await;
    for recipient in [1, 0] {
        let target = Target::new(&e.api, &signer, id, None);
        let now = target.now;
        let written = write_envelope(&target, Retry::Fresh, |fresh: &Fresh| {
            let next = apply(&fresh.state(), &delivered(1), now)
                .map_err(|_| ApiError::EnvelopeInvalidStatus)?;
            let mut change = Change::new(next, ());
            change.signing = Some(SigningChange {
                recipient: {
                    let mut row = fresh.recipients[recipient].clone();
                    if recipient == 0 {
                        row.name.push_str("changed");
                    }
                    row
                },
                values: None,
                session: SessionChange::End,
            });
            Ok(change)
        })
        .await;
        assert!(
            matches!(written, Err(WriteError::Refused(ApiError::Internal))),
            "{written:?}"
        );
    }
    let after = (read_envelope(&e, id).await, read_recipients(&e, id).await);
    assert_eq!(after, before);
}

/// A new field of the recipient on document 1, made in the store.
async fn field_of(e: &Env, id: EnvelopeId, recipient_id: u32) -> uuid::Uuid {
    let tab = TabRow {
        envelope_id: id,
        tab_id: TabId::new(),
        recipient_id,
        tab_type: TabKind::Tab(TabType::Text),
        parent_tab_id: None,
        origin: TabOrigin::Fixed,
        document_id: Some(1),
        position: Some(TabPosition {
            page: 1,
            x: 10,
            y: 10,
            width: 100,
            height: 20,
        }),
        label: "a field".to_owned(),
        value: "sent".to_owned(),
        original_value: None,
        locked: None,
        required: None,
        tab_order: None,
        props: TabProps::default(),
        seq: 0,
    };
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.insert_tab(
            e.a.id,
            &e.admin_viewer(),
            id,
            &tab,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    tab.tab_id.0
}

/// A finish writes its values into the signer's tabs. One that names anything
/// else writes nothing at all.
#[tokio::test]
async fn final_values_go_into_the_signers_tabs() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    let (own, theirs) = (field_of(&e, id, 1).await, field_of(&e, id, 2).await);
    let writer = signer_writer(&e, id, 1).await;
    let target = Target::new(&e.api, &writer, id, None);
    let now = target.now;
    let text = |t: &str| fields::Value::Text(t.to_owned());
    let tabs = async || {
        let mut tx = e.store.begin().await.unwrap();
        let all = TabFilter::default();
        let tabs = tx
            .tabs(
                e.a.id,
                &e.admin_viewer(),
                id,
                signxline_store::EnvelopeKind::Envelope,
                &all,
            )
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        tabs
    };
    let before = (read_envelope(&e, id).await, tabs().await);
    let values = [
        (
            BTreeMap::from([(own, text("x")), (theirs, text("x"))]),
            false,
        ),
        (BTreeMap::from([(uuid::Uuid::new_v4(), text("x"))]), false),
        (BTreeMap::from([(own, fields::Value::Checked(true))]), false),
        // As they continue, and as they finish.
        (BTreeMap::new(), false),
        (BTreeMap::from([(own, text("signed"))]), true),
    ];
    for (values, accepted) in values {
        if accepted {
            sign(&e, &writer, id, delivered, SessionChange::Keep)
                .await
                .unwrap();
        }
        let action = if accepted { completed(1) } else { delivered(1) };
        let written = write_envelope(&target, Retry::Fresh, |fresh: &Fresh| {
            let seen: Vec<_> = fresh.tabs.iter().map(|t| t.tab_id.0).collect();
            assert_eq!(seen, [own], "only the signer's own");
            let next =
                apply(&fresh.state(), &action, now).map_err(|_| ApiError::EnvelopeInvalidStatus)?;
            let mut change = Change::new(next, ());
            change.signing = Some(SigningChange {
                recipient: fresh.recipients[0].clone(),
                values: Some(values.clone()),
                session: SessionChange::Keep,
            });
            Ok(change)
        })
        .await;
        if accepted {
            assert!(written.is_ok(), "{written:?}");
        } else {
            assert!(
                matches!(written, Err(WriteError::Refused(ApiError::Internal))),
                "{written:?}"
            );
            assert_eq!((read_envelope(&e, id).await, tabs().await), before);
        }
    }
    let mut expected = before.1;
    expected[0].value = "signed".to_owned();
    expected[0].original_value = Some("sent".to_owned());
    assert_eq!(tabs().await, expected);
}

/// Stores an image and the signer's adoption of it, and what they typed.
async fn fill_in(e: &Env, writer: &Writer) -> BlobMeta {
    let grant = writer.signer().unwrap();
    let image = e.api.blobs.put(&e.a, "image/png", b"image").await.unwrap();
    let adopted = AdoptedSignatureRow {
        id: uuid::Uuid::new_v4(),
        guid: grant.at.guid,
        initials: false,
        method: "drawn".to_owned(),
        font: None,
        blob: image.id,
        sha256: image.sha256,
        created_at: t0(),
    };
    let field = field_of(e, grant.at.envelope, grant.at.recipient).await;
    let value = json!("x");
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_blob_meta(&image).await.unwrap();
    let done = tx.insert_adopted_signature(&grant, SESSION_IDLE, t0(), &adopted);
    assert_eq!(done.await.unwrap(), Checked::Done);
    let saved = tx.put_signing_value(&grant, SESSION_IDLE, t0(), field, 1, Some(&value));
    assert_eq!(saved.await.unwrap(), Save::Saved);
    tx.commit().await.unwrap();
    image
}

/// Runs the sweep at a time when every object is old enough.
async fn sweep_all(e: &Env) {
    let later = OffsetDateTime::now_utc() + Duration::days(2);
    sweep(&*e.api.store, &e.api.blobs, later).await.unwrap();
}

/// A recipient who has opened the envelope or signed can't be changed or
/// removed, so what they entered stays.
#[tokio::test]
async fn nothing_signed_is_lost() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    let writer = signer_writer(&e, id, 1).await;
    let opened = sign(&e, &writer, id, delivered, SessionChange::Keep).await;
    assert_eq!(opened.unwrap(), 0);
    let image = fill_in(&e, &writer).await;
    let grant = writer.signer().unwrap();
    let object = e.blob_dir.join(&image.storage_key);
    for values in [1, 0] {
        let before = read_recipients(&e, id).await;
        for change in [
            json!({"recipientId": "1", "name": "New"}),
            json!({"recipientId": "1", "email": "new@example.test"}),
            json!({"recipientId": "1", "clientUserId": "7"}),
        ] {
            let put = ("Recipients_PutRecipients", Method::PUT);
            let body = json!({ "signers": [change] });
            let got = e.on_envelope(put, id, "/recipients", &token, Some(&body));
            let (code, answer) = got.await;
            assert_eq!(code, StatusCode::OK, "{answer}");
            let result = &answer["recipientUpdateResults"][0];
            assert_eq!(common::item_code(result), "RECIPIENT_UPDATE_FAILED");
        }
        let delete = ("Recipients_DeleteRecipient", Method::DELETE);
        let got = e.on_envelope(delete, id, "/recipients/1", &token, None);
        assert_code(&got.await, "ENVELOPE_INVALID_STATUS");
        assert_eq!(read_recipients(&e, id).await, before);
        sweep_all(&e).await;
        assert!(object.exists());
        let mut tx = e.store.begin().await.unwrap();
        let adopted = tx.adopted_signatures(&grant.at).await.unwrap();
        assert_eq!(adopted.len(), 1);
        assert_eq!(tx.signing_values(&grant.at).await.unwrap().len(), values);
        tx.rollback().await.unwrap();
        if values == 1 {
            // The finish clears what was saved, and keeps the adoption.
            let done = sign(&e, &writer, id, completed, SessionChange::End).await;
            assert_eq!(done.unwrap(), 1);
        }
    }
}

/// The store's own rule, for whoever changes or removes a recipient with
/// adoptions: the sweep then deletes the images, and nothing else.
#[tokio::test]
async fn the_sweep_takes_the_images_of_a_former_person() {
    for removed in [false, true] {
        let e = env().await;
        let token = e.token_a(&e.sender_a).await;
        let id = create_one(&e, &token, "sent").await;
        let writer = signer_writer(&e, id, 1).await;
        let opened = sign(&e, &writer, id, delivered, SessionChange::Keep).await;
        assert_eq!(opened.unwrap(), 0);
        let image = fill_in(&e, &writer).await;
        let object = e.blob_dir.join(&image.storage_key);
        let all = e.blob_count();
        sweep_all(&e).await;
        assert!(object.exists());

        let mut row = read_recipients(&e, id).await.remove(0);
        row.name = "New".to_owned();
        let viewer = e.admin_viewer();
        let mut tx = e.store.begin().await.unwrap();
        let done = if removed {
            tx.delete_recipient(
                e.a.id,
                &viewer,
                id,
                1,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
        } else {
            tx.update_recipient(
                e.a.id,
                &viewer,
                id,
                &row,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
        };
        assert!(done.unwrap());
        tx.commit().await.unwrap();
        sweep_all(&e).await;
        assert!(!object.exists(), "{removed}");
        assert_eq!(e.blob_count(), all - 1);
        assert_eq!(stored_documents(&e, id).await, vec![(1, pdf(100))]);
    }
}

/// Changes recipient 1 in the store.
async fn set_first(e: &Env, id: EnvelopeId, change: impl FnOnce(&mut RecipientRow)) {
    let mut row = read_recipients(e, id).await.remove(0);
    change(&mut row);
    let v = e.admin_viewer();
    let mut tx = e.store.begin().await.unwrap();
    let done = tx
        .update_recipient(
            e.a.id,
            &v,
            id,
            &row,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await;
    assert!(done.unwrap());
    tx.commit().await.unwrap();
}

/// A signer reads through their session: nothing without one that holds, and
/// nothing of the envelope before their turn and their access code.
#[tokio::test]
async fn a_signer_reads_with_their_session() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    let other = create_one(&e, &token, "sent").await;
    let read = async |writer: &Writer, id| {
        Fresh::load_for_signer(&Target::new(&e.api, writer, id, None)).await
    };

    let writer = signer_writer(&e, id, 1).await;
    let opened = sign(&e, &writer, id, delivered, SessionChange::Keep).await;
    assert_eq!(opened.unwrap(), 0);
    fill_in(&e, &writer).await;
    e.clock.set(t0() + Duration::minutes(19));
    let Ok(SignerView::Envelope(fresh)) = read(&writer, id).await else {
        panic!("they may read it");
    };
    assert_eq!(fresh.envelope.id, id);
    assert_eq!((fresh.signing_values.len(), fresh.adopted.len()), (1, 1));
    assert_eq!(
        fresh.session.unwrap().id,
        writer.signer().as_ref().unwrap().session
    );
    // What reads for a user reads nothing for a signer.
    let target = Target::new(&e.api, &writer, id, None);
    assert!(Fresh::load(&target).await.is_err());
    // Reading is activity.
    e.clock.set(t0() + Duration::minutes(38));
    assert!(read(&writer, id).await.is_ok());
    e.clock.set(t0());

    let foreign = signer_writer(&e, other, 1).await;
    let mut disguised = signer_writer(&e, other, 1).await;
    let mut changed = disguised.signer().unwrap();
    changed.at.envelope = id;
    disguised = Writer::recipient(
        e.a.clone(),
        e.sender_a.id,
        changed,
        signxline_store::Person {
            name: "Signer 1",
            email: "",
        },
    );
    let mut wrong = signer_writer(&e, id, 1).await;
    let mut changed = wrong.signer().unwrap();
    changed.secret_hash = [8; 32];
    wrong = Writer::recipient(
        e.a.clone(),
        e.sender_a.id,
        changed,
        signxline_store::Person {
            name: "Signer 1",
            email: "",
        },
    );
    let mut second = signer_writer(&e, id, 1).await;
    let mut changed = second.signer().unwrap();
    changed.at.guid = read_recipients(&e, id).await[1].recipient_id_guid;
    second = Writer::recipient(
        e.a.clone(),
        e.sender_a.id,
        changed,
        signxline_store::Person {
            name: "Signer 1",
            email: "",
        },
    );
    let ended = signer_writer(&e, id, 1).await;
    let mut tx = e.store.begin().await.unwrap();
    let grant = ended.signer().unwrap();
    let done = tx.end_signing_session(&grant, SESSION_IDLE, t0());
    assert_eq!(done.await.unwrap(), Checked::Done);
    tx.commit().await.unwrap();
    for (what, writer) in [
        ("foreign", &foreign),
        ("disguised", &disguised),
        ("secret", &wrong),
        ("recipient", &second),
        ("ended", &ended),
    ] {
        let got = read(writer, id).await;
        assert!(matches!(got, Err(WriteError::SessionOver)), "{what}");
    }

    // With a code, first the code.
    let code = signxline_core::Secret("right".to_owned());
    let hash = hash_password(&code).unwrap();
    set_first(&e, id, |r| {
        r.access_code_hash = Some(hash.clone());
    })
    .await;
    let got = read(&writer, id).await;
    assert!(matches!(got, Err(WriteError::SessionOver)));
    let writer = signer_writer(&e, id, 1).await;
    let grant = writer.signer().unwrap();
    let got = read(&writer, id).await;
    assert!(matches!(
        got,
        Ok(SignerView::AccessCode { locked_until: None })
    ));
    let mut tx = e.store.begin().await.unwrap();
    let mut last = 0;
    for _ in 0..5 {
        let tried = tx.begin_code_attempt(&grant, SESSION_IDLE, t0()).await;
        let CodeAttempt::Allowed { number, .. } = tried.unwrap() else {
            panic!("it is allowed");
        };
        last = number;
    }
    tx.commit().await.unwrap();
    let until = t0() + Duration::minutes(15);
    let got = read(&writer, id).await;
    assert!(matches!(
        got,
        Ok(SignerView::AccessCode { locked_until: Some(at) }) if at == until
    ));
    let mut tx = e.store.begin().await.unwrap();
    let check = signxline_core::access_code::check_code(&hash, &code);
    let done = tx.settle_code_attempt(&grant, SESSION_IDLE, t0(), last, &check);
    assert_eq!(done.await.unwrap(), Settled::Right);
    tx.commit().await.unwrap();
    let got = read(&writer, id).await;
    assert!(matches!(got, Ok(SignerView::Envelope(_))));

    // Waiting comes before everything.
    set_first(&e, id, |r| r.status = RecipientStatus::Created).await;
    let got = read(&writer, id).await;
    assert!(matches!(got, Ok(SignerView::Waiting)));
}

/// The actions of the signers in the envelope's trail.
async fn signers_trail(e: &Env, id: EnvelopeId) -> Vec<String> {
    let records = audit_records(e, id).await.into_iter();
    records
        .filter(|r| matches!(r.actor, Actor::Recipient { .. }))
        .map(|r| {
            assert_eq!(r.client_ip.as_deref(), Some("192.0.2.7"));
            assert_eq!(r.details["recipient_id"], "1");
            assert_eq!(r.envelope_status, EnvelopeStatus::Sent);
            r.action
        })
        .collect()
}

fn from_there() -> Option<String> {
    Some("192.0.2.7".to_owned())
}

/// Sets recipient 1's access code.
async fn set_code(e: &Env, id: EnvelopeId, code: &str) {
    let hash = hash_password(&signxline_core::Secret(code.to_owned())).unwrap();
    set_first(e, id, |r| r.access_code_hash = Some(hash)).await;
}

/// Comes in by a new link of recipient 1.
async fn come_in(e: &Env, id: EnvelopeId) -> Opened {
    let token = link(e, &read_recipients(e, id).await[0]).await;
    match open(&e.api, Door::Link, &token, from_there()).await {
        Ok(Opening::Opened(opened)) => *opened,
        _ => panic!("the link opens"),
    }
}

async fn try_code(e: &Env, writer: &Writer, code: &str) -> Result<CodeEntry, WriteError> {
    let code = signxline_core::Secret(code.to_owned());
    enter_code(e.api.clone(), writer.clone(), from_there(), code).await
}

/// Before their turn and before the access code a signer reads and writes
/// nothing of the envelope.
#[tokio::test]
async fn a_signer_is_barred_until_the_code() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    set_code(&e, id, "right").await;
    let writer = come_in(&e, id).await.writer;
    let target = Target::new(&e.api, &writer, id, from_there());
    let write = async || {
        let runs = AtomicUsize::new(0);
        let written = write_envelope(&target, Retry::Fresh, |fresh: &Fresh| {
            runs.fetch_add(1, Ordering::SeqCst);
            Ok(fresh.unchanged())
        })
        .await;
        (written, runs.into_inner())
    };
    let before = (read_envelope(&e, id).await, read_recipients(&e, id).await);

    let read = Fresh::load_for_signer(&target).await;
    assert!(matches!(read, Ok(SignerView::AccessCode { .. })));
    let (written, runs) = write().await;
    assert!(
        matches!(written, Err(WriteError::Barred(Barred::AccessCode))),
        "{written:?}"
    );
    assert_eq!(runs, 0);
    let opened = sign(&e, &writer, id, delivered, SessionChange::End).await;
    assert!(
        matches!(opened, Err(WriteError::Barred(Barred::AccessCode))),
        "{opened:?}"
    );

    // Waiting comes first, and no code is looked at.
    set_first(&e, id, |r| r.status = RecipientStatus::Created).await;
    let read = Fresh::load_for_signer(&target).await;
    assert!(matches!(read, Ok(SignerView::Waiting)));
    let (written, runs) = write().await;
    assert!(
        matches!(written, Err(WriteError::Barred(Barred::Waiting))),
        "{written:?}"
    );
    assert_eq!(runs, 0);
    let entry = try_code(&e, &writer, "right").await;
    assert_eq!(entry.unwrap(), CodeEntry::NotTried);
    set_first(&e, id, |r| r.status = RecipientStatus::Sent).await;

    assert_eq!(
        try_code(&e, &writer, "wrong").await.unwrap(),
        CodeEntry::Wrong
    );
    let (written, _) = write().await;
    assert!(matches!(written, Err(WriteError::Barred(_))));
    assert_eq!(
        try_code(&e, &writer, "right").await.unwrap(),
        CodeEntry::Right
    );
    // Nothing changes but what the last code came to.
    let mut after = (read_envelope(&e, id).await, read_recipients(&e, id).await);
    let result = after.1[0].access_result.take();
    assert_eq!(result.unwrap()["status"], "Pass");
    assert_eq!(after, before);
    let read = Fresh::load_for_signer(&target).await;
    assert!(matches!(read, Ok(SignerView::Envelope(_))));
    let (written, runs) = write().await;
    assert!(written.is_ok());
    assert_eq!(runs, 1);
    // They aren't asked again, and the code doesn't make it their turn.
    let entry = try_code(&e, &writer, "wrong").await;
    assert_eq!(entry.unwrap(), CodeEntry::NotTried);
    set_first(&e, id, |r| r.status = RecipientStatus::Created).await;
    let (written, runs) = write().await;
    assert!(matches!(written, Err(WriteError::Barred(Barred::Waiting))));
    assert_eq!(runs, 0);
    let trail = signers_trail(&e, id).await;
    assert_eq!(
        trail,
        ["link_opened", "access_code_failed", "access_code_accepted"]
    );
}

/// A session and its event come together, and only by a token.
#[tokio::test]
async fn an_opening_is_recorded_once() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    let first = read_recipients(&e, id).await.remove(0);
    let by_link = link(&e, &first).await;
    let by_view = random::token().expose().to_owned();
    let view = RecipientViewRow {
        token_hash: random::hash(&by_view),
        guid: first.recipient_id_guid,
        auth_version: first.auth_version,
        return_url: "https://app.example/back".to_owned(),
        frame_ancestors: Vec::new(),
        authentication: json!({}),
        created_at: t0(),
        expires_at: t0() + Duration::minutes(5),
        used_at: None,
    };
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_recipient_view(&view).await.unwrap();
    tx.commit().await.unwrap();
    let go = async |door, token: &str| open(&e.api, door, token, from_there()).await.unwrap();

    for (door, token) in [
        (Door::Link, "nonsense"),
        (Door::View, "nonsense"),
        (Door::Link, by_view.as_str()),
        (Door::View, by_link.as_str()),
    ] {
        assert!(matches!(go(door, token).await, Opening::Unknown));
    }
    assert!(signers_trail(&e, id).await.is_empty());

    let Opening::Opened(linked) = go(Door::Link, &by_link).await else {
        panic!("the link opens");
    };
    assert_eq!(linked.view, None);
    assert_eq!(
        random::hash(linked.secret.expose()),
        linked.session.secret_hash
    );
    let Opening::Opened(viewed) = go(Door::View, &by_view).await else {
        panic!("the view opens");
    };
    let used = RecipientViewRow {
        used_at: Some(t0()),
        ..view
    };
    assert_eq!(viewed.view.as_ref(), Some(&used));
    for opened in [&linked, &viewed] {
        let target = Target::new(&e.api, &opened.writer, id, None);
        let read = Fresh::load_for_signer(&target).await;
        assert!(matches!(read, Ok(SignerView::Envelope(_))));
    }
    // The view is spent; the link opens again.
    assert!(matches!(
        go(Door::View, &by_view).await,
        Opening::Spent(view) if *view == used
    ));
    assert_eq!(signers_trail(&e, id).await, ["link_opened", "view_opened"]);
    assert!(matches!(go(Door::Link, &by_link).await, Opening::Opened(_)));
    assert_eq!(signers_trail(&e, id).await.len(), 3);

    // If the event can't be written, there is no session either.
    e.faults.set_commit(CommitMode::Fail);
    let failed = open(&e.api, Door::Link, &by_link, from_there()).await;
    assert!(matches!(failed, Err(WriteError::AtCommit(_))));
    e.faults.set_commit(CommitMode::Pass);
    assert_eq!(signers_trail(&e, id).await.len(), 3);

    let void = json!({"status": "voided", "voidedReason": "R"});
    assert_updated(&update(&e, &token, id, "", &void).await, id);
    assert!(matches!(go(Door::Link, &by_link).await, Opening::Ended));
}

/// Codes tried at once: five are looked at, and the lock is recorded once.
#[tokio::test]
async fn wrong_codes_at_once_lock_once() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    set_code(&e, id, "right").await;
    let writer = come_in(&e, id).await.writer;
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let (api, writer) = (e.api.clone(), writer.clone());
        let code = signxline_core::Secret("wrong".to_owned());
        tasks.spawn(enter_code(api, writer, from_there(), code));
    }
    let entries: Vec<_> = tasks.join_all().await;
    let count = |wanted| {
        let entries = entries.iter().map(|entry| entry.as_ref().unwrap());
        entries.filter(|entry| **entry == wanted).count()
    };
    assert_eq!(
        (count(CodeEntry::Wrong), count(CodeEntry::NotTried)),
        (5, 3)
    );
    let mut wanted = vec!["link_opened"];
    wanted.extend(["access_code_failed"; 5]);
    wanted.push("recipient_locked");
    assert_eq!(signers_trail(&e, id).await, wanted);

    // The right code is refused until the lock ends.
    let target = Target::new(&e.api, &writer, id, None);
    let until = t0() + Duration::minutes(15);
    assert!(matches!(
        Fresh::load_for_signer(&target).await,
        Ok(SignerView::AccessCode { locked_until: Some(at) }) if at == until
    ));
    let entry = try_code(&e, &writer, "right").await;
    assert_eq!(entry.unwrap(), CodeEntry::NotTried);
    e.clock.set(until);
    let entry = try_code(&e, &writer, "right").await;
    assert_eq!(entry.unwrap(), CodeEntry::Right);
    wanted.push("access_code_accepted");
    assert_eq!(signers_trail(&e, id).await, wanted);
}

/// A signer who hangs up while the code is checked is in the trail all the
/// same.
#[tokio::test]
async fn hanging_up_hides_no_code() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    set_code(&e, id, "right").await;
    let writer = come_in(&e, id).await.writer;
    // The attempt is committed, and the caller is gone before it goes on.
    e.faults.set_commit(CommitMode::CommitThenHold);
    {
        let entry = try_code(&e, &writer, "wrong");
        tokio::pin!(entry);
        tokio::select! {
            _ = &mut entry => panic!("it is held"),
            () = e.faults.committed.notified() => {}
        }
    }
    e.faults.set_commit(CommitMode::Pass);
    e.faults.release.notify_one();
    let recorded = async {
        while signers_trail(&e, id).await.len() < 2 {
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(StdDuration::from_secs(20), recorded)
        .await
        .expect("it is recorded");
    let trail = signers_trail(&e, id).await;
    assert_eq!(trail, ["link_opened", "access_code_failed"]);
}

/// Leaving ends the session, once, and then nothing is recorded any more.
#[tokio::test]
async fn leaving_ends_the_session() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    set_code(&e, id, "right").await;
    let opened = come_in(&e, id).await;
    let target = Target::new(&e.api, &opened.writer, id, from_there());
    leave(&target).await.unwrap();
    let mut tx = e.store.begin().await.unwrap();
    let session = tx.session_for_redirect(opened.session.id, opened.session.secret_hash);
    assert!(session.await.unwrap().unwrap().0.ended_at.is_some());
    tx.rollback().await.unwrap();
    let again = leave(&target).await;
    assert!(matches!(again, Err(WriteError::SessionOver)), "{again:?}");
    for code in ["right", "wrong"] {
        let entry = try_code(&e, &opened.writer, code).await;
        assert!(matches!(entry, Err(WriteError::SessionOver)), "{entry:?}");
    }
    assert_eq!(signers_trail(&e, id).await, ["link_opened"]);
}

#[tokio::test]
async fn replacing_a_recipient_discards_their_image() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    let writer = signer_writer(&e, id, 1).await;
    // Seed an adoption, then restore the unacted recipient so a correction is legal.
    let original = read_recipients(&e, id).await.remove(0);
    sign(&e, &writer, id, delivered, SessionChange::Keep)
        .await
        .unwrap();
    let image = fill_in(&e, &writer).await;
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.update_recipient(
            e.a.id,
            &e.admin_viewer(),
            id,
            &original,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    let path = e.blob_dir.join(&image.storage_key);
    assert!(path.exists());
    let body = json!({"signers":[{"recipientId":"1","email":"new@example.test"}]});
    let (status, answer) = e
        .on_envelope(
            ("Recipients_PutRecipients", Method::PUT),
            id,
            "/recipients",
            &token,
            Some(&body),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(read_recipients(&e, id).await[0].email, "new@example.test");
    assert!(!path.exists());
}

/// Reading an envelope takes no write lock (#118): with another process
/// holding SQLite's, the envelope, its recipients, its audit events, the list
/// with recipients, its tabs, form data, custom fields and documents are
/// still read. A
/// read that waited for the lock would end busy instead, once the store's
/// wait runs out.
#[tokio::test]
async fn reads_pass_another_process_writing() {
    use sqlx::Connection as _;
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_one(&e, &token, "sent").await;
    let mut tx = e.store.begin().await.unwrap();
    let expiry = tx.workflow(e.a.id, id).await.unwrap().unwrap().expires_at;
    tx.rollback().await.unwrap();
    assert!(expiry.is_some(), "the expiry is looked up on a read");
    let mut other = sqlx::SqliteConnection::connect(e.sqlite_path().to_str().unwrap())
        .await
        .unwrap();
    sqlx::raw_sql("BEGIN IMMEDIATE; UPDATE account SET name = name")
        .execute(&mut other)
        .await
        .unwrap();
    // The keys that check the token have to be read again by now.
    e.clock.set(t0() + Duration::minutes(1));
    let (status, body) = get(&e, &token, &id.to_string(), "?include=recipients").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = list(&e, &token, &format!("{ALL}&include=recipients")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids_of(&(status, body)), texts(&[id]));
    for (op, rest) in [
        ("Recipients_GetRecipients", "recipients"),
        ("AuditEvents_GetAuditEvents", "audit_events"),
        ("Recipients_GetRecipientTabs", "recipients/1/tabs"),
        ("Tabs_GetDocumentTabs", "documents/1/tabs"),
        ("FormData_GetFormData", "form_data"),
        ("CustomFields_GetCustomFields", "custom_fields"),
        ("Documents_GetDocuments", "documents"),
    ] {
        let path = account_path(e.a.id, &format!("/envelopes/{id}/{rest}"));
        let (status, _, body) = e.call(op, Method::GET, &path, Some(&token), None).await;
        assert_eq!(status, StatusCode::OK, "{op}: {body}");
    }
    sqlx::raw_sql("ROLLBACK").execute(&mut other).await.unwrap();
}
