//! Documents that are not PDFs (Plan 1.7 spec §8.3), with a converter of the
//! test's own. The real one is tested in `signxline-convert` and in the app.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::http::{HeaderMap, Method, StatusCode, header};
use common::{
    CommitMode, Env, REST_HOST, account_path, assert_code, env, env_built, inline_doc, item_code,
    pdf, person,
};
use serde_json::{Value, json};
use signxline_api::ApiConfig;
use signxline_convert::{ConvertError, ConvertInput, Converter};
use signxline_core::EnvelopeId;
use signxline_core::envelope::EnvelopeStatus;
use signxline_store::SourceDocument;
use tokio::time::Instant;

const OTHER: &str = "application/octet-stream";

/// Takes a few extensions, and answers with the PDF [`converted`] gives.
#[derive(Default)]
struct FakeConverter {
    seen: Mutex<Vec<String>>,
    /// The limits it was given.
    allowed: Mutex<Vec<u64>>,
    /// Accepts nothing, as without a sidecar.
    gone: AtomicBool,
    /// How long the last endless conversion was waited for.
    waited: Mutex<Duration>,
}

#[async_trait]
impl Converter for FakeConverter {
    fn accepts(&self, file_extension: &str) -> bool {
        !self.gone.load(Ordering::SeqCst)
            && [
                "rtf", "html", "docx", "xlsx", "pptx", "odt", "png", "jpg", "jpeg",
            ]
            .contains(&file_extension)
    }

    async fn convert(&self, input: &ConvertInput, max_bytes: u64) -> Result<Bytes, ConvertError> {
        self.allowed.lock().unwrap().push(max_bytes);
        self.seen.lock().unwrap().push(input.file_extension.clone());
        if input.bytes.starts_with(b"broken") {
            return Err(ConvertError::Status(500));
        }
        if input.bytes.starts_with(b"endless") {
            // No test waits: the paused clock jumps to the deadline.
            tokio::time::pause();
            let _resume = Resume(&self.waited, Instant::now());
            std::future::pending::<()>().await;
        }
        if input.bytes.starts_with(b"slow") {
            tokio::time::pause();
            tokio::time::sleep(Duration::from_secs(45)).await;
            tokio::time::resume();
        }
        Ok(converted(&input.bytes).into())
    }
}

/// Lets the clock run again once the conversion is given up.
struct Resume<'a>(&'a Mutex<Duration>, Instant);

impl Drop for Resume<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap() = self.1.elapsed();
        tokio::time::resume();
    }
}

fn converted(content: &[u8]) -> Vec<u8> {
    [b"%PDF-1.7 from ", content].concat()
}

async fn converting(converter: Arc<dyn Converter>) -> Env {
    env_built(ApiConfig::default(), |state| state.converter = converter).await
}

/// A document of an envelope definition with this name.
fn named(id: u32, name: &str, content: &[u8]) -> Value {
    let mut document = inline_doc(id, content);
    document["name"] = json!(name);
    document
}

fn definition(status: &str, documents: Value) -> Value {
    json!({
        "status": status,
        "documents": documents,
        "recipients": {"signers": [person(1, 1)]},
    })
}

/// The bytes of a document as `GET` serves them, and their content type.
async fn download(e: &Env, token: &str, id: EnvelopeId, document: u32) -> (String, Vec<u8>) {
    let path = account_path(e.a.id, &format!("/envelopes/{id}/documents/{document}"));
    let (status, headers, bytes) = e
        .send(REST_HOST, Method::GET, &path, Some(token), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let text = |name| HeaderMap::get(&headers, name).unwrap().to_str().unwrap();
    assert_eq!(text(header::CONTENT_DISPOSITION), "attachment");
    assert_eq!(text(header::X_CONTENT_TYPE_OPTIONS), "nosniff");
    (text(header::CONTENT_TYPE).to_owned(), bytes.to_vec())
}

// ----------------------------------------------------------------- intake

#[tokio::test]
async fn a_draft_keeps_its_originals() {
    let converter = Arc::new(FakeConverter::default());
    let e = converting(converter.clone()).await;
    let token = e.token_a(&e.sender_a).await;
    let documents = json!([named(1, "a.rtf", b"word"), named(2, "b.pdf", &pdf(50))]);
    let id = e
        .create_envelope(&token, &definition("created", documents))
        .await;
    let word = (OTHER.to_owned(), b"word".to_vec());
    assert_eq!(download(&e, &token, id, 1).await, word);
    let as_pdf = ("application/pdf".to_owned(), pdf(50));
    assert_eq!(download(&e, &token, id, 2).await, as_pdf);

    // Replaced by a list, and by the binary `PUT`: each time its new format.
    let op = ("Documents_PutDocuments", Method::PUT);
    let body = json!({"documents": [
        named(1, "a.pdf", &pdf(60)),
        named(2, "b.html", b"<p>"),
        named(3, "c.zip", b"zip"),
        named(4, "d.pdf", b"word"),
    ]});
    let (status, answer) = e
        .on_envelope(op, id, "/documents", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let items = answer["envelopeDocuments"].as_array().unwrap();
    assert_eq!(item_code(&items[2]), "UNSUPPORTED_FILE_TYPE");
    assert_eq!(item_code(&items[3]), "PDF_VALIDATION_FAILED");
    assert_eq!(download(&e, &token, id, 1).await.0, "application/pdf");
    let page = (OTHER.to_owned(), b"<p>".to_vec());
    assert_eq!(download(&e, &token, id, 2).await, page);

    let headers = [
        (header::CONTENT_TYPE, OTHER),
        (header::CONTENT_DISPOSITION, "file; filename=\"new.rtf\""),
    ];
    let content = b"new word".to_vec();
    let (status, answer) = e
        .put_binary(&token, id, "1", &headers, content.clone())
        .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        download(&e, &token, id, 1).await,
        (OTHER.to_owned(), content)
    );
    let extensions: Vec<_> = e
        .read_documents(id)
        .await
        .into_iter()
        .map(|d| (d.document_id, d.file_extension, d.source))
        .collect();
    let expected = [(1, "rtf".to_owned(), None), (2, "html".to_owned(), None)];
    assert_eq!(extensions, expected);
    assert!(
        converter.seen.lock().unwrap().is_empty(),
        "a draft is not converted"
    );
}

#[tokio::test]
async fn what_is_not_accepted_is_refused() {
    let path = |e: &Env| account_path(e.a.id, "/envelopes");
    let op = "Envelopes_PostEnvelopes";
    let accepting = converting(Arc::new(FakeConverter::default())).await;
    for (e, document, code) in [
        // Without a converter, only PDFs.
        (
            &env().await,
            named(1, "a.rtf", b"word"),
            "UNSUPPORTED_FILE_TYPE",
        ),
        (
            &accepting,
            named(1, "a.zip", b"zip"),
            "UNSUPPORTED_FILE_TYPE",
        ),
        (
            &accepting,
            named(1, "a.pdf", b"word"),
            "PDF_VALIDATION_FAILED",
        ),
        (&accepting, named(1, "a.rtf", b""), "NO_DOCUMENT_RECEIVED"),
    ] {
        let token = e.token_a(&e.sender_a).await;
        let body = definition("created", json!([document]));
        let (status, _, answer) = e
            .call(op, Method::POST, &path(e), Some(&token), Some(&body))
            .await;
        assert_code(&(status, answer), code);
        assert_eq!((e.envelope_count().await, e.blob_count()), (0, 0));
    }
}

// ------------------------------------------------------------------- send

async fn post(e: &Env, token: &str, body: &Value) -> (StatusCode, Value) {
    let path = account_path(e.a.id, "/envelopes");
    let op = "Envelopes_PostEnvelopes";
    let (status, _, answer) = e
        .call(op, Method::POST, &path, Some(token), Some(body))
        .await;
    (status, answer)
}

async fn send(e: &Env, token: &str, id: EnvelopeId) -> (StatusCode, Value) {
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    let body = json!({"status": "sent"});
    e.on_envelope(op, id, "", token, Some(&body)).await
}

/// Two documents to convert around one that is a PDF.
fn mixed() -> Value {
    json!([
        named(1, "a.rtf", b"word"),
        named(2, "b.pdf", &pdf(50)),
        named(3, "c.html", b"<p>"),
    ])
}

/// The envelope of [`mixed`] is sent: PDFs, and the originals beside them.
async fn assert_converted(e: &Env, token: &str, id: EnvelopeId) {
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Sent);
    let documents = e.read_documents(id).await;
    assert_eq!(documents.len(), 3);
    for (row, (name, original)) in documents.iter().zip([
        ("a.rtf", Some(("rtf", &b"word"[..]))),
        ("b.pdf", None),
        ("c.html", Some(("html", &b"<p>"[..]))),
    ]) {
        assert_eq!(
            (row.name.as_str(), row.file_extension.as_str()),
            (name, "pdf")
        );
        let content = original.map_or(pdf(50), |(_, bytes)| converted(bytes));
        assert_eq!(row.size, content.len() as u64);
        let served = download(e, token, id, row.document_id).await;
        assert_eq!(served, ("application/pdf".to_owned(), content));
        let Some((extension, bytes)) = original else {
            assert_eq!(row.source, None);
            continue;
        };
        let SourceDocument {
            blob_id,
            file_extension,
        } = row.source.clone().unwrap();
        assert_eq!(file_extension, extension);
        let meta = e.read_blob_meta(blob_id).await.unwrap();
        assert_eq!(e.api.blobs.get(&e.a, &meta).await.unwrap(), bytes);
    }
    assert_eq!(e.blob_count(), 5);
}

#[tokio::test]
async fn a_create_and_send_converts() {
    let e = converting(Arc::new(FakeConverter::default())).await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(&token, &definition("sent", mixed()))
        .await;
    assert_converted(&e, &token, id).await;
}

#[tokio::test]
async fn a_sent_draft_is_converted() {
    let converter = Arc::new(FakeConverter::default());
    let e = converting(converter.clone()).await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(&token, &definition("created", mixed()))
        .await;
    let (status, answer) = send(&e, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_converted(&e, &token, id).await;
    assert_eq!(*converter.seen.lock().unwrap(), ["rtf", "html"]);
}

/// A document that fails, or runs the budget out, is named; nothing of the
/// send stays, and the draft is as it was.
#[tokio::test]
async fn a_failed_conversion_changes_nothing() {
    let converter = Arc::new(FakeConverter::default());
    let e = converting(converter.clone()).await;
    let token = e.token_a(&e.sender_a).await;
    let mut blobs = 0;
    for content in [&b"broken"[..], b"endless"] {
        let documents = json!([named(1, "a.rtf", b"word"), named(7, "b.rtf", content)]);
        let assert_named = |got: &(StatusCode, Value)| {
            assert_code(got, "UNABLE_TO_LOAD_DOCUMENT");
            assert_eq!(got.1["message"], "Document 7 could not be loaded.");
        };
        assert_named(&post(&e, &token, &definition("sent", documents.clone())).await);
        assert_eq!(e.blob_count(), blobs);

        let id = e
            .create_envelope(&token, &definition("created", documents))
            .await;
        blobs += 2;
        let before = (e.read_envelope(id).await, e.read_documents(id).await);
        assert_named(&send(&e, &token, id).await);
        assert_eq!(
            (e.read_envelope(id).await, e.read_documents(id).await),
            before
        );
        assert_eq!(download(&e, &token, id, 1).await.1, b"word");
        assert_eq!(e.blob_count(), blobs);
    }
    // 30 s, and 20 s for each of the two.
    let waited = converter.waited.lock().unwrap().as_secs_f64();
    assert!((65.0..=70.1).contains(&waited), "{waited}");
}

/// A request ends where it is when its client goes away, without clean-up. A
/// conversion is when that happens, so nothing is stored before it.
#[tokio::test]
async fn a_client_that_leaves_leaves_nothing() {
    let e = converting(Arc::new(FakeConverter::default())).await;
    let token = e.token_a(&e.sender_a).await;
    let documents = json!([named(1, "b.pdf", &pdf(50)), named(2, "a.rtf", b"endless")]);
    let body = definition("sent", documents);
    let request = post(&e, &token, &body);
    let left = tokio::time::timeout(Duration::from_secs(20), request).await;
    assert!(left.is_err());
    assert_eq!((e.envelope_count().await, e.blob_count()), (0, 0));
}

/// A send that starts over has what is left of its time, not all of it again.
#[tokio::test]
async fn both_runs_of_a_send_share_its_budget() {
    let converter = Arc::new(FakeConverter::default());
    let e = converting(converter.clone()).await;
    let token = e.token_a(&e.sender_a).await;
    let documents = json!([named(1, "a.rtf", b"slow")]);
    let id = e
        .create_envelope(&token, &definition("created", documents))
        .await;
    e.faults.lose_updates.store(1, Ordering::SeqCst);
    // 45 of 50 s, then 45 more.
    assert_code(&send(&e, &token, id).await, "UNABLE_TO_LOAD_DOCUMENT");
    assert_eq!(converter.seen.lock().unwrap().len(), 2);
    assert_eq!(e.blob_count(), 1);
}

/// What is no Word file or picture at all is refused at once.
#[tokio::test]
async fn content_must_be_of_its_format() {
    let e = converting(Arc::new(FakeConverter::default())).await;
    let token = e.token_a(&e.sender_a).await;
    for (name, content, accepted) in [
        ("a.docx", &b"{\"error\":\"not found\"}"[..], false),
        ("a.docx", b"PK\x03\x04 and more", true),
        ("a.xlsx", b"<html>", false),
        ("a.pptx", b"<html>", false),
        ("a.odt", b"<html>", false),
        ("a.png", b"GIF89a", false),
        ("a.jpg", b"GIF89a", false),
        ("a.jpeg", b"GIF89a", false),
        ("a.jpeg", b"\xff\xd8\xff\xe0 and more", true),
        ("a.png", b"\x89PNG\r\n\x1a\n and more", true),
    ] {
        let body = definition("created", json!([named(7, name, content)]));
        let answer = post(&e, &token, &body).await;
        if accepted {
            assert_eq!(answer.0, StatusCode::CREATED, "{name}: {}", answer.1);
        } else {
            assert_code(&answer, "UNABLE_TO_LOAD_DOCUMENT");
        }
    }
}

/// Small files can make large PDFs, so those count against the envelope's
/// limit too, together with the PDFs it came with.
#[tokio::test]
async fn converted_pdfs_keep_to_the_envelopes_limit() {
    let converter = Arc::new(FakeConverter::default());
    let given = converter.clone();
    let config = ApiConfig {
        document_max_bytes: 100,
        envelope_max_bytes: 100,
        ..ApiConfig::default()
    };
    let e = env_built(config, |state| state.converter = given).await;
    let token = e.token_a(&e.sender_a).await;
    // Each becomes a PDF of 18 bytes, beside one of 50.
    let documents = |n: u32| -> Value {
        let words = (2..n + 2).map(|id| named(id, "a.rtf", b"word"));
        [named(1, "b.pdf", &pdf(50))]
            .into_iter()
            .chain(words)
            .collect()
    };
    let id = e
        .create_envelope(&token, &definition("sent", documents(2)))
        .await;
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Sent);
    assert_eq!(*converter.allowed.lock().unwrap(), [50, 32]);
    let blobs = e.blob_count();

    let answer = post(&e, &token, &definition("sent", documents(3))).await;
    assert_code(&answer, "UNABLE_TO_LOAD_DOCUMENT");
    assert_eq!(answer.1["message"], "Document 4 could not be loaded.");
    let id = e
        .create_envelope(&token, &definition("created", documents(3)))
        .await;
    assert_code(&send(&e, &token, id).await, "UNABLE_TO_LOAD_DOCUMENT");
    assert_eq!(e.blob_count(), blobs + 4);
}

/// The sidecar was taken out of the configuration after the draft was made.
#[tokio::test]
async fn a_draft_without_its_converter_is_refused() {
    let converter = Arc::new(FakeConverter::default());
    let e = converting(converter.clone()).await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(&token, &definition("created", mixed()))
        .await;
    converter.gone.store(true, Ordering::SeqCst);
    assert_code(&send(&e, &token, id).await, "UNSUPPORTED_FILE_TYPE");
    assert!(converter.seen.lock().unwrap().is_empty());
    assert_eq!((e.read_envelope(id).await.version, e.blob_count()), (1, 3));
}

#[tokio::test]
async fn a_lost_or_failed_write_leaves_no_stray_pdf() {
    let converter = Arc::new(FakeConverter::default());
    let e = converting(converter.clone()).await;
    let token = e.token_a(&e.sender_a).await;
    e.faults.fail_insert_envelope.store(true, Ordering::SeqCst);
    let (status, _) = post(&e, &token, &definition("sent", mixed())).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(e.faults.blobs_at_insert.load(Ordering::SeqCst), 5);
    assert_eq!(e.blob_count(), 0);
    e.faults.fail_insert_envelope.store(false, Ordering::SeqCst);

    // Loses every time: the PDFs of each run go.
    let id = e
        .create_envelope(&token, &definition("created", mixed()))
        .await;
    converter.seen.lock().unwrap().clear();
    e.faults.lose_updates.store(2, Ordering::SeqCst);
    assert_code(&send(&e, &token, id).await, "ENVELOPE_INVALID_STATUS");
    assert_eq!(converter.seen.lock().unwrap().len(), 4);
    assert_eq!(e.blob_count(), 3);
    // Loses once: only the PDFs of the run that won are there.
    e.faults.lose_updates.store(1, Ordering::SeqCst);
    assert_eq!(send(&e, &token, id).await.0, StatusCode::OK);
    assert_converted(&e, &token, id).await;
}

/// A failed commit may have been applied, so its PDFs stay.
#[tokio::test]
async fn a_failed_commit_keeps_the_pdfs() {
    let e = converting(Arc::new(FakeConverter::default())).await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(&token, &definition("created", mixed()))
        .await;
    e.faults.set_commit(CommitMode::Fail);
    let (status, _) = send(&e, &token, id).await;
    assert_eq!(
        (status, e.blob_count()),
        (StatusCode::INTERNAL_SERVER_ERROR, 5)
    );
    let (status, _) = post(&e, &token, &definition("sent", mixed())).await;
    assert_eq!(
        (status, e.blob_count()),
        (StatusCode::INTERNAL_SERVER_ERROR, 10)
    );
}
