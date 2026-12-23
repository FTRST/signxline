//! Documents that are not PDFs (Plan 1.7 spec §8.3), with a converter of the
//! test's own. The real one is tested in `signxline-convert` and in the app.

mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Bytes;
use axum::http::{HeaderMap, Method, StatusCode, header};
use common::{
    Env, REST_HOST, account_path, assert_code, env, env_built, inline_doc, item_code, pdf, person,
};
use serde_json::{Value, json};
use signxline_api::ApiConfig;
use signxline_convert::{ConvertError, ConvertInput, Converter};
use signxline_core::EnvelopeId;

const OTHER: &str = "application/octet-stream";

/// Takes `docx` and `html`, and answers with the PDF [`converted`] gives.
#[derive(Default)]
struct FakeConverter {
    seen: Mutex<Vec<String>>,
}

#[async_trait]
impl Converter for FakeConverter {
    fn accepts(&self, file_extension: &str) -> bool {
        ["docx", "html"].contains(&file_extension)
    }

    async fn convert(&self, input: &ConvertInput) -> Result<Bytes, ConvertError> {
        let mut seen = self.seen.lock().unwrap();
        seen.push(input.file_extension.clone());
        Ok(converted(&input.bytes).into())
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
    let documents = json!([named(1, "a.docx", b"word"), named(2, "b.pdf", &pdf(50))]);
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
        named(3, "c.zip", b"PK"),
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
        (header::CONTENT_DISPOSITION, "file; filename=\"new.docx\""),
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
    let expected = [(1, "docx".to_owned(), None), (2, "html".to_owned(), None)];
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
            named(1, "a.docx", b"word"),
            "UNSUPPORTED_FILE_TYPE",
        ),
        (
            &accepting,
            named(1, "a.zip", b"PK"),
            "UNSUPPORTED_FILE_TYPE",
        ),
        (
            &accepting,
            named(1, "a.pdf", b"word"),
            "PDF_VALIDATION_FAILED",
        ),
        (&accepting, named(1, "a.docx", b""), "NO_DOCUMENT_RECEIVED"),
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
