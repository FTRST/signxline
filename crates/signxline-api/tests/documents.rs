//! The operations on an envelope's documents (Plan 1.3 Task 9; spec §7.1,
//! §8.3, §8.6, §8.8, §9.3; D-0005, D-0006, D-0130, D-0137): the list, the
//! bytes and their headers, add, replace and delete, the error of each
//! document, the limits, and which blobs stay after a failure.

mod common;

use std::sync::atomic::Ordering;

use axum::http::{Method, StatusCode, header};
use common::{
    CommitMode, Env, REST_HOST, account_path, assert_code, change_row, details, env, env_with,
    error_code, inline_doc, item_code, pdf, person, t0,
};
use serde_json::{Value, json};
use signxline_api::ApiConfig;
use signxline_core::EnvelopeId;
use signxline_core::envelope::{EnvelopeStatus, Folder};
use time::Duration;

const REST: &str = "/documents";
const PDF: &str = "application/pdf";
const UPLOAD_NOT_ALLOWED: &str = "DOCUMENT_UPLOAD_NOT_ALLOWED";
/// A value only the test sends, so that finding it means it leaked.
const MARKER: &str = "MARKER-d0c5-38";

// ----------------------------------------------------------------- helpers

fn op_list() -> (&'static str, Method) {
    ("Documents_GetDocuments", Method::GET)
}

fn op_get() -> (&'static str, Method) {
    ("Documents_GetDocument", Method::GET)
}

fn op_put() -> (&'static str, Method) {
    ("Documents_PutDocuments", Method::PUT)
}

fn op_delete() -> (&'static str, Method) {
    ("Documents_DeleteDocuments", Method::DELETE)
}

/// Creates an envelope with document 1, of 100 bytes, that can be sent.
async fn create(e: &Env, token: &str, status: &str) -> EnvelopeId {
    let definition = json!({
        "status": status,
        "documents": [inline_doc(1, &pdf(100))],
        "recipients": {"signers": [person(1, 1)]},
    });
    e.create_envelope(token, &definition).await
}

async fn put(e: &Env, token: &str, id: EnvelopeId, documents: Value) -> (StatusCode, Value) {
    let body = json!({ "documents": documents });
    e.on_envelope(op_put(), id, REST, token, Some(&body)).await
}

async fn delete(e: &Env, token: &str, id: EnvelopeId, documents: Value) -> (StatusCode, Value) {
    let body = json!({ "documents": documents });
    e.on_envelope(op_delete(), id, REST, token, Some(&body))
        .await
}

/// `PUT …/documents/{document_id}` as `application/pdf`, with no name.
async fn put_one(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    document_id: &str,
    bytes: Vec<u8>,
) -> (StatusCode, Value) {
    let headers = [(header::CONTENT_TYPE, PDF)];
    e.put_binary(token, id, document_id, &headers, bytes).await
}

/// The codes of the documents of an answer, in order.
fn codes(body: &Value) -> Vec<&str> {
    body["envelopeDocuments"]
        .as_array()
        .unwrap()
        .iter()
        .map(item_code)
        .collect()
}

/// The stored documents' IDs, orders, names and contents.
async fn stored(e: &Env, id: EnvelopeId) -> Vec<(u32, u32, String, Vec<u8>)> {
    let mut out = Vec::new();
    for doc in e.read_documents(id).await {
        let bytes = e.read_content(&doc).await;
        out.push((doc.document_id, doc.order, doc.name, bytes));
    }
    out
}

/// Document 1 as [`create`] stores it.
fn first() -> (u32, u32, String, Vec<u8>) {
    (1, 1, "doc1.pdf".to_owned(), pdf(100))
}

/// The envelope has only the document of [`create`], no write happened, and
/// no other blob object is there.
async fn assert_untouched(e: &Env, id: EnvelopeId) {
    assert_eq!(stored(e, id).await, vec![first()]);
    assert_eq!(e.read_envelope(id).await.version, 1);
    assert_eq!(e.audit_records(id).await.len(), 1);
    assert_eq!(e.blob_count(), 1);
}

fn limits(document_max_bytes: u64, envelope_max_bytes: u64) -> ApiConfig {
    ApiConfig {
        document_max_bytes,
        envelope_max_bytes,
        ..ApiConfig::default()
    }
}

fn assert_too_large(got: &(StatusCode, Value)) {
    assert_eq!(got.0, StatusCode::PAYLOAD_TOO_LARGE, "{}", got.1);
    assert_eq!(error_code(&got.1), "REQUEST_TOO_LARGE", "{}", got.1);
}

// -------------------------------------------------------------------- read

#[tokio::test]
async fn documents_list_and_get_bytes() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let (status, body) = e.on_envelope(op_list(), id, REST, &token, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "envelopeId": id.to_string(),
            "envelopeDocuments": [{
                "documentId": "1",
                "name": "doc1.pdf",
                "order": "1",
                "type": "content",
                "sizeBytes": "100",
                "uri": format!("/envelopes/{id}/documents/1"),
            }],
        })
    );

    let path = account_path(e.a.id, &format!("/envelopes/{id}/documents/1"));
    let (status, headers, bytes) = e
        .send_bytes(REST_HOST, Method::GET, &path, Some(&token), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, pdf(100));
    for (name, value) in [
        (header::CONTENT_TYPE, PDF),
        (
            header::CONTENT_DISPOSITION,
            r#"attachment; filename="doc1.pdf"; documentid=1"#,
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        ),
    ] {
        let got: Vec<_> = headers.get_all(&name).iter().collect();
        assert_eq!(got, vec![value], "{name}");
    }

    for (rest, code) in [
        ("/documents/2", "DOCUMENT_DOES_NOT_EXIST"),
        ("/documents/01", "INVALID_REQUEST_PARAMETER"),
        ("/documents/x", "INVALID_REQUEST_PARAMETER"),
    ] {
        let got = e.on_envelope(op_get(), id, rest, &token, None).await;
        assert_code(&got, code);
    }
}

/// The blob of a document replaced between the two reads of a download is
/// gone: the rows are read again.
#[tokio::test]
async fn download_follows_a_replaced_document() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let (store, api, account) = (e.store.clone(), e.api.clone(), e.a.clone());
    let viewer = e.admin_viewer();
    e.faults.set_after_rollback(1, async move {
        let meta = api.blobs.put(&account, PDF, &pdf(60)).await.unwrap();
        let mut tx = store.begin().await.unwrap();
        tx.insert_blob_meta(&meta).await.unwrap();
        let mut doc = tx
            .documents(
                account.id,
                &viewer,
                id,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap()
            .remove(0);
        doc.blob_id = meta.id;
        doc.size = meta.size;
        doc.sha256 = meta.sha256;
        let old = tx
            .replace_document(
                account.id,
                &viewer,
                id,
                &doc,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap()
            .unwrap();
        tx.commit().await.unwrap();
        for old in &old {
            api.blobs.delete(old).await.unwrap();
        }
    });
    let path = account_path(e.a.id, &format!("/envelopes/{id}/documents/1"));
    let (status, _, bytes) = e
        .send_bytes(REST_HOST, Method::GET, &path, Some(&token), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, pdf(60));
}

/// The document is the same on the second read, but its object is not there:
/// a fault of the server, which says nothing else.
#[tokio::test]
async fn download_without_its_object_is_a_fault() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let doc = e.read_documents(id).await.remove(0);
    let meta = e.read_blob_meta(doc.blob_id).await.unwrap();
    e.api.blobs.delete(&meta).await.unwrap();
    assert_eq!(e.blob_count(), 0);
    let got = e
        .on_envelope(op_get(), id, "/documents/1", &token, None)
        .await;
    assert_eq!(got, (StatusCode::INTERNAL_SERVER_ERROR, Value::Null));
}

/// A document deleted between the two reads of a download.
#[tokio::test]
async fn download_of_a_document_deleted_meanwhile() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let raced = e.later_request(
        (Method::DELETE, REST),
        id,
        &token,
        Duration::ZERO,
        &json!({"documents": [{"documentId": "1"}]}),
    );
    e.faults.set_after_rollback(1, raced);
    let got = e
        .on_envelope(op_get(), id, "/documents/1", &token, None)
        .await;
    assert_code(&got, "DOCUMENT_DOES_NOT_EXIST");
    assert!(e.read_documents(id).await.is_empty());
    assert_eq!(e.blob_count(), 0);
}

// ---------------------------------------------------------- add and replace

/// Absent names and orders: kept on a replaced document, the next order and
/// no name on a new one.
#[tokio::test]
async fn put_adds_and_replaces() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let mut nameless = inline_doc(7, &pdf(30));
    nameless.as_object_mut().unwrap().remove("name");
    let mut replacing = inline_doc(1, &pdf(40));
    replacing.as_object_mut().unwrap().remove("name");
    let mut fourth = inline_doc(3, &pdf(50));
    fourth["order"] = json!("4");
    let documents = json!([replacing, fourth, nameless]);
    let (status, body) = put(&e, &token, id, documents).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["envelopeId"], id.to_string());
    assert_eq!(codes(&body), vec!["", "", ""]);
    assert_eq!(body["envelopeDocuments"][0]["sizeBytes"], "40");
    assert_eq!(body["envelopeDocuments"][2]["order"], "5");
    assert_eq!(
        stored(&e, id).await,
        vec![
            (1, 1, "doc1.pdf".to_owned(), pdf(40)),
            (3, 4, "doc3.pdf".to_owned(), pdf(50)),
            (7, 5, String::new(), pdf(30)),
        ]
    );
    assert_eq!(e.blob_count(), 3);
    assert!(!e.read_envelope(id).await.transform_pdf_fields);

    // An applied document that asks for it sets the envelope's flag; one
    // that says no does not clear it.
    for (asked, expected) in [(json!("true"), true), (json!(false), true)] {
        let mut doc = inline_doc(1, &pdf(40));
        doc["transformPdfFields"] = asked;
        let (_, body) = put(&e, &token, id, json!([doc])).await;
        assert_eq!(codes(&body), vec![""]);
        assert_eq!(e.read_envelope(id).await.transform_pdf_fields, expected);
    }
}

/// `PUT …/documents` does not store `envelopeIdStamping`: it still ignores
/// and logs it (spec §4), while the documents are applied.
#[tokio::test]
#[tracing_test::traced_test]
async fn documents_put_still_logs_envelope_id_stamping() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let body = json!({
        "documents": [inline_doc(2, &pdf(50))],
        "envelopeIdStamping": "true",
    });
    let (status, got) = e.on_envelope(op_put(), id, REST, &token, Some(&body)).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got), vec![""]);
    assert_eq!(
        stored(&e, id).await,
        vec![first(), (2, 2, "doc2.pdf".to_owned(), pdf(50))]
    );

    let get = ("Envelopes_GetEnvelope", Method::GET);
    let (status, envelope) = e.on_envelope(get, id, "", &token, None).await;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    assert_eq!(envelope["envelopeIdStamping"], "false", "{envelope}");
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
    assert!(!prep.envelope_id_stamping);

    logs_assert(|lines: &[&str]| {
        let n = lines
            .iter()
            .filter(|line| line.contains("ignored request field"))
            .filter(|line| {
                line.split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|word| word == "envelopeIdStamping")
            })
            .count();
        if n == 1 {
            Ok(())
        } else {
            Err(format!("envelopeIdStamping logged {n} times"))
        }
    });
}

/// A document whose content is elsewhere fails the whole call.
#[tokio::test]
async fn put_with_a_remote_url_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let remote = json!({"documentId": "3", "remoteUrl": "https://files.example.test/3.pdf"});
    let documents = json!([inline_doc(2, &pdf(50)), remote]);
    let got = put(&e, &token, id, documents).await;
    assert_code(&got, "NOT_IMPLEMENTED_IN_THIS_RELEASE");
    let message = got.1["message"].as_str().unwrap();
    assert!(message.ends_with(": remoteUrl"), "{message}");
    assert_untouched(&e, id).await;
}

/// No body and no documents change nothing.
#[tokio::test]
async fn empty_requests_change_nothing() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let (empty, list) = (json!({}), json!({"documents": []}));
    for op in [op_put(), op_delete()] {
        for body in [None, Some(&empty), Some(&list)] {
            let (status, got) = e.on_envelope(op.clone(), id, REST, &token, body).await;
            assert_eq!(status, StatusCode::OK, "{got}");
            assert_eq!(got["envelopeDocuments"], json!([]));
        }
    }
    assert_untouched(&e, id).await;
}

#[tokio::test]
async fn binary_put_content_types() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    for content_type in [PDF, "application/octet-stream", "Application/PDF; a=b"] {
        let headers = [(header::CONTENT_TYPE, content_type)];
        let (status, body) = e.put_binary(&token, id, "2", &headers, pdf(20)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["documentId"], "2");
        assert_eq!(body["order"], "2");
        assert_eq!(body["sizeBytes"], "20");
    }
    for content_type in [Some("text/plain"), Some("application/json"), None] {
        let headers: Vec<_> = content_type
            .map(|value| (header::CONTENT_TYPE, value))
            .into_iter()
            .collect();
        let got = e.put_binary(&token, id, "2", &headers, pdf(20)).await;
        assert_eq!(got.0, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{}", got.1);
        assert_eq!(error_code(&got.1), "INVALID_REQUEST_BODY");
    }
    assert_eq!(e.blob_count(), 2);
}

/// The name comes from the request's own `Content-Disposition`.
#[tokio::test]
async fn binary_put_name_and_errors() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let send = async |disposition: &str| {
        let headers = [
            (header::CONTENT_TYPE, PDF),
            (header::CONTENT_DISPOSITION, disposition),
        ];
        e.put_binary(&token, id, "2", &headers, pdf(20)).await
    };
    let (status, body) = send("file; filename=\"a;b.PDF\"; documentid=2").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "a;b.PDF");
    // Neither an unclosed quote nor the ID after it is in the name (D-0182).
    let (status, body) = send("file; filename=\"c.pdf;documentid=3").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["documentId"], "2");
    let stored = e.read_documents(id).await;
    let stored = stored.iter().find(|d| d.document_id == 2).unwrap();
    assert_eq!(stored.name, "c.pdf");
    let (_, body) = send("file; filename=\"a;b.PDF\"").await;
    assert_eq!(body["name"], "a;b.PDF");
    assert_code(
        &send("file; filename=a.docx").await,
        "UNSUPPORTED_FILE_TYPE",
    );
    // Without a name the stored one stays.
    let (_, body) = put_one(&e, &token, id, "2", pdf(21)).await;
    assert_eq!(body["name"], "a;b.PDF");
    assert_eq!(body["sizeBytes"], "21");
    let (_, body) = put_one(&e, &token, id, "3", pdf(22)).await;
    assert_eq!(body["name"], "");

    for (document_id, bytes, code) in [
        ("0", pdf(20), "INVALID_REQUEST_PARAMETER"),
        ("combined", pdf(20), "INVALID_REQUEST_PARAMETER"),
        ("4", Vec::new(), "NO_DOCUMENT_RECEIVED"),
        ("4", b"hello".to_vec(), "PDF_VALIDATION_FAILED"),
    ] {
        let got = put_one(&e, &token, id, document_id, bytes).await;
        assert_code(&got, code);
    }
    assert_eq!(e.blob_count(), 3);
}

#[tokio::test]
async fn replaced_blob_deleted() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let mut old = e.read_documents(id).await.remove(0);
    for (len, binary) in [(50, false), (51, true)] {
        let (status, body) = if binary {
            put_one(&e, &token, id, "1", pdf(len)).await
        } else {
            put(&e, &token, id, json!([inline_doc(1, &pdf(len))])).await
        };
        assert_eq!(status, StatusCode::OK, "{body}");
        // The object and the row are gone.
        assert_eq!(e.blob_count(), 1);
        assert!(e.read_blob_meta(old.blob_id).await.is_none());
        let new = e.read_documents(id).await.remove(0);
        assert_ne!(new.blob_id, old.blob_id);
        assert_eq!(e.read_content(&new).await, pdf(len));
        old = new;
    }

    let (status, body) = delete(&e, &token, id, json!([{"documentId": 1}])).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["envelopeDocuments"][0]["name"], "doc1.pdf");
    assert_eq!(body["envelopeDocuments"][0]["sizeBytes"], "51");
    assert!(e.read_documents(id).await.is_empty());
    assert!(e.read_blob_meta(old.blob_id).await.is_none());
    assert_eq!(e.blob_count(), 0);
}

#[tokio::test]
async fn document_per_item_errors() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let with = |id: u32, field: &str, value: Value| {
        let mut doc = inline_doc(id, &pdf(20));
        doc[field] = value;
        doc
    };
    let documents = json!([
        inline_doc(2, &pdf(20)),
        inline_doc(2, &pdf(21)),
        with(3, "name", json!("a.docx")),
        {"documentId": "4", "name": "a.pdf"},
        inline_doc(5, b"hello"),
        with(6, "order", json!("0")),
        with(7, "documentId", json!("x")),
        with(8, "documentId", json!("")),
        // Also when the first one failed.
        inline_doc(3, &pdf(22)),
        // The next order would be above the largest one.
        with(9, "order", json!("2147483647")),
        inline_doc(10, &pdf(23)),
    ]);
    let (status, body) = put(&e, &token, id, documents).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        codes(&body),
        vec![
            "",
            "DUPLICATE_DOCUMENT_ID",
            "UNSUPPORTED_FILE_TYPE",
            "NO_DOCUMENT_RECEIVED",
            "PDF_VALIDATION_FAILED",
            "INVALID_REQUEST_PARAMETER",
            "INVALID_REQUEST_PARAMETER",
            "INVALID_REQUEST_PARAMETER",
            "DUPLICATE_DOCUMENT_ID",
            "",
            "INVALID_REQUEST_PARAMETER",
        ]
    );
    let items = &body["envelopeDocuments"];
    assert_eq!(items[1]["documentId"], "2");
    assert!(items[1].get("sizeBytes").is_none(), "{items}");
    assert_eq!(items[6]["documentId"], "(not shown)");
    assert!(items[7].get("documentId").is_none(), "{items}");
    let rows = e.read_documents(id).await;
    let ids: Vec<u32> = rows.iter().map(|d| d.document_id).collect();
    assert_eq!(ids, vec![1, 2, 9]);
    // The blob of document 10 was put before the write refused it.
    assert_eq!(e.blob_count(), 3);

    let gone = json!([{"documentId": "9"}, {"documentId": "9"}, {"documentId": "77"}, {}]);
    let (status, body) = delete(&e, &token, id, gone).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        codes(&body),
        vec![
            "",
            "DUPLICATE_DOCUMENT_ID",
            "DOCUMENT_DOES_NOT_EXIST",
            "INVALID_REQUEST_PARAMETER",
        ]
    );
    assert_eq!(e.blob_count(), 2);
}

/// Text that is not base64 is an error of the body, not of one document.
#[tokio::test]
async fn bad_base64_fails_the_call() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let bad = json!({"documentId": "3", "documentBase64": format!("!{MARKER}!")});
    let got = put(&e, &token, id, json!([inline_doc(2, &pdf(20)), bad])).await;
    assert_code(&got, "INVALID_REQUEST_BODY");
    let message = got.1["message"].as_str().unwrap();
    assert!(message.contains("documents[1].documentBase64"), "{message}");
    assert!(!message.contains(MARKER), "{message}");
    assert_untouched(&e, id).await;
}

#[tokio::test]
async fn refused_document_fields_name_the_field() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    for field in [
        "templateId",
        "templateRoles",
        "compositeTemplates",
        "documentBase64",
        "recipients",
    ] {
        let mut body = json!({"documents": [inline_doc(2, &pdf(20))]});
        body[field] = json!("x");
        let got = e.on_envelope(op_put(), id, REST, &token, Some(&body)).await;
        assert_code(&got, "NOT_IMPLEMENTED_IN_THIS_RELEASE");
        assert!(got.1["message"].as_str().unwrap().contains(field));
    }
    assert_untouched(&e, id).await;
}

// ------------------------------------------------------------------ limits

#[tokio::test]
async fn binary_put_over_document_limit_413() {
    let e = env_with(limits(100, 1000)).await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    assert_too_large(&put_one(&e, &token, id, "2", pdf(101)).await);
    assert_too_large(&put(&e, &token, id, json!([inline_doc(2, &pdf(101))])).await);
    assert_untouched(&e, id).await;
    let (status, body) = put_one(&e, &token, id, "2", pdf(100)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn envelope_limit_counts_stored_documents() {
    let e = env_with(limits(100, 150)).await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    assert_too_large(&put(&e, &token, id, json!([inline_doc(2, &pdf(51))])).await);
    assert_too_large(&put_one(&e, &token, id, "2", pdf(51)).await);
    assert_untouched(&e, id).await;

    let (_, body) = put(&e, &token, id, json!([inline_doc(2, &pdf(50))])).await;
    assert_eq!(codes(&body), vec![""]);
    // A replaced document no longer counts.
    let (_, body) = put(&e, &token, id, json!([inline_doc(1, &pdf(100))])).await;
    assert_eq!(codes(&body), vec![""]);
    let (status, body) = put_one(&e, &token, id, "1", pdf(100)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(e.blob_count(), 2);
}

/// A document without content replaces none: the stored one counts already
/// before anything is decoded.
#[tokio::test]
async fn document_without_content_frees_no_room() {
    let e = env_with(limits(100, 150)).await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let empty = json!({"documentId": "1", "name": "a.pdf"});
    let not_base64 = json!({"documentId": "3", "documentBase64": "!!!!"});
    let documents = json!([empty, inline_doc(2, &pdf(51))]);
    assert_too_large(&put(&e, &token, id, documents).await);
    let documents = json!([empty, inline_doc(2, &pdf(51)), not_base64]);
    assert_too_large(&put(&e, &token, id, documents).await);
    assert_untouched(&e, id).await;

    let documents = json!([empty, inline_doc(2, &pdf(50))]);
    let (status, body) = put(&e, &token, id, documents).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(codes(&body), vec!["NO_DOCUMENT_RECEIVED", ""]);
    let second = (2, 2, "doc2.pdf".to_owned(), pdf(50));
    assert_eq!(stored(&e, id).await, vec![first(), second]);
}

/// Nor does one whose content is no PDF, and that is known before any blob
/// is put.
#[tokio::test]
async fn refused_content_frees_no_room() {
    let e = env_with(limits(100, 150)).await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let with = |len: usize| json!([inline_doc(1, b"hello"), inline_doc(2, &pdf(len))]);

    // A file in place of the blob folder: every put fails.
    let aside = e.blob_dir.with_extension("aside");
    std::fs::rename(&e.blob_dir, &aside).unwrap();
    std::fs::write(&e.blob_dir, b"").unwrap();
    assert_too_large(&put(&e, &token, id, with(51)).await);
    let got = put(&e, &token, id, with(50)).await;
    assert_eq!(got, (StatusCode::INTERNAL_SERVER_ERROR, Value::Null));
    std::fs::remove_file(&e.blob_dir).unwrap();
    std::fs::rename(&aside, &e.blob_dir).unwrap();
    assert_untouched(&e, id).await;

    let (status, body) = put(&e, &token, id, with(50)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(codes(&body), vec!["PDF_VALIDATION_FAILED", ""]);
    let second = (2, 2, "doc2.pdf".to_owned(), pdf(50));
    assert_eq!(stored(&e, id).await, vec![first(), second]);
}

/// Another request adds a document of 20 bytes after the first check: of the
/// 150 bytes 30 are left, and the write counts them again.
#[tokio::test]
async fn raced_document_counts_toward_the_limit() {
    for binary in [false, true] {
        for (len, fits) in [(30, true), (31, false)] {
            let e = env_with(limits(100, 150)).await;
            let token = e.token_a(&e.sender_a).await;
            let id = create(&e, &token, "created").await;
            let raced = e.later_request(
                (Method::PUT, REST),
                id,
                &token,
                Duration::ZERO,
                &json!({"documents": [inline_doc(3, &pdf(20))]}),
            );
            e.faults.set_after_rollback(1, raced);
            let got = if binary {
                put_one(&e, &token, id, "2", pdf(len)).await
            } else {
                put(&e, &token, id, json!([inline_doc(2, &pdf(len))])).await
            };
            let third = (3, 2, "doc3.pdf".to_owned(), pdf(20));
            let mut expected = vec![first(), third];
            if fits {
                assert_eq!(got.0, StatusCode::OK, "{}", got.1);
                let name = if binary { "" } else { "doc2.pdf" };
                expected.push((2, 3, name.to_owned(), pdf(len)));
            } else {
                assert_too_large(&got);
            }
            assert_eq!(stored(&e, id).await, expected);
            // The blob of the refused document is gone.
            assert_eq!(e.blob_count(), expected.len());
        }
    }
}

// ------------------------------------------------------------------ status

/// Every write fails as a whole with `code` and changes nothing; the reads go
/// on working.
async fn assert_read_only(e: &Env, token: &str, id: EnvelopeId, code: &str) {
    let version = e.read_envelope(id).await.version;
    let blobs = e.blob_count();
    let new = json!([inline_doc(1, &pdf(20)), inline_doc(2, &pdf(20))]);
    assert_code(&put(e, token, id, new).await, code);
    assert_code(&put(e, token, id, json!([])).await, code);
    assert_code(&put_one(e, token, id, "2", pdf(20)).await, code);
    assert_code(
        &delete(e, token, id, json!([{"documentId": "1"}])).await,
        code,
    );
    assert_eq!(stored(e, id).await, vec![first()]);
    assert_eq!(e.read_envelope(id).await.version, version);
    assert_eq!(e.blob_count(), blobs);
    let (status, body) = e.on_envelope(op_list(), id, REST, token, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["envelopeDocuments"][0]["documentId"], "1");
}

#[tokio::test]
async fn document_upload_only_on_draft() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for status in [
        EnvelopeStatus::Sent,
        EnvelopeStatus::Delivered,
        EnvelopeStatus::Completed,
        EnvelopeStatus::Declined,
        EnvelopeStatus::Voided,
    ] {
        let id = create(&e, &token, "sent").await;
        e.set_row(id, move |row| row.status = status).await;
        assert_read_only(&e, &token, id, UPLOAD_NOT_ALLOWED).await;
    }
}

#[tokio::test]
async fn bin_draft_children_read_only() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    e.set_row(id, |row| {
        row.folder = Folder::RecycleBin;
        row.deleted_at = Some(t0());
    })
    .await;
    assert_read_only(&e, &token, id, "ENVELOPE_INVALID_STATUS").await;
}

// --------------------------------------------- visibility, audit, writes

#[tokio::test]
async fn others_envelopes_do_not_exist() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let other = e.other_sender().await;
    let admin = e.token_a(&e.admin_a).await;
    let body = json!({"documents": [inline_doc(1, &pdf(20))]});
    for (op, rest, body) in [
        (op_list(), REST, None),
        (op_get(), "/documents/1", None),
        // Before any other answer about the envelope.
        (op_get(), "/documents/combined", None),
        (op_get(), "/documents/x", None),
        (op_put(), REST, Some(&body)),
        (op_delete(), REST, Some(&body)),
    ] {
        let got = e.on_envelope(op, id, rest, &other, body).await;
        assert_code(&got, "ENVELOPE_DOES_NOT_EXIST");
    }
    for document_id in ["1", "x"] {
        let got = put_one(&e, &other, id, document_id, pdf(20)).await;
        assert_code(&got, "ENVELOPE_DOES_NOT_EXIST");
    }
    assert_untouched(&e, id).await;

    let (status, _) = e.on_envelope(op_list(), id, REST, &admin, None).await;
    assert_eq!(status, StatusCode::OK);
    let path = account_path(e.a.id, &format!("/envelopes/{id}/documents/1"));
    let (status, _, bytes) = e
        .send_bytes(REST_HOST, Method::GET, &path, Some(&admin), None)
        .await;
    assert_eq!((status, bytes), (StatusCode::OK, pdf(100)));
    let (_, got) = put(&e, &admin, id, json!([inline_doc(1, &pdf(20))])).await;
    assert_eq!(codes(&got), vec![""]);
    let (status, _) = put_one(&e, &admin, id, "1", pdf(20)).await;
    assert_eq!(status, StatusCode::OK);
    let (_, got) = delete(&e, &admin, id, json!([{"documentId": "1"}])).await;
    assert_eq!(codes(&got), vec![""]);
}

#[tokio::test]
async fn audit_names_ids_only() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let mut new = inline_doc(2, &pdf(20));
    new["name"] = json!(format!("{MARKER}.pdf"));
    let documents = json!([new, inline_doc(1, &pdf(20)), inline_doc(3, b"hello")]);
    put(&e, &token, id, documents).await;
    put_one(&e, &token, id, "4", pdf(20)).await;
    delete(&e, &token, id, json!([{"documentId": "2"}])).await;

    let event = |action: &str, id: &str| (action.to_owned(), details(&[("document_id", id)]));
    assert_eq!(
        e.audit_after(id, 1).await,
        vec![
            event("add_document", "2"),
            event("replace_document", "1"),
            event("add_document", "4"),
            event("delete_document", "2"),
        ]
    );
}

#[tokio::test]
async fn change_retries_after_one_loss() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    e.faults.lose_updates.store(1, Ordering::SeqCst);
    let (status, body) = put(&e, &token, id, json!([inline_doc(1, &pdf(20))])).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(e.faults.lose_updates.load(Ordering::SeqCst), 0);
    assert_eq!(codes(&body), vec![""]);
    let expected = vec![(1, 1, "doc1.pdf".to_owned(), pdf(20))];
    assert_eq!(stored(&e, id).await, expected);
    assert_eq!(e.read_envelope(id).await.version, 2);
    assert_eq!(e.audit_records(id).await.len(), 2);
    assert_eq!(e.blob_count(), 1);
}

/// The new blobs go, the old one stays.
#[tokio::test]
async fn change_that_always_loses_is_invalid_status() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    e.faults.lose_updates.store(10, Ordering::SeqCst);
    let documents = json!([inline_doc(1, &pdf(20)), inline_doc(2, &pdf(20))]);
    let got = put(&e, &token, id, documents).await;
    assert_code(&got, "ENVELOPE_INVALID_STATUS");
    assert_eq!(e.faults.lose_updates.load(Ordering::SeqCst), 0);
    assert_untouched(&e, id).await;
}

/// A failed commit may have been applied, so no object is deleted.
#[tokio::test]
async fn commit_failure_keeps_new_and_old_blobs() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    e.faults.set_commit(CommitMode::Fail);
    let got = put(&e, &token, id, json!([inline_doc(1, &pdf(20))])).await;
    assert_eq!(got, (StatusCode::INTERNAL_SERVER_ERROR, Value::Null));
    assert_eq!(e.blob_count(), 2);
    let got = delete(&e, &token, id, json!([{"documentId": "1"}])).await;
    assert_eq!(got, (StatusCode::INTERNAL_SERVER_ERROR, Value::Null));
    assert_eq!(e.blob_count(), 2);
    assert_eq!(stored(&e, id).await, vec![first()]);
}

/// Another request sends or voids the envelope after the first read.
#[tokio::test]
async fn raced_status_change_discards_blobs() {
    for status in [EnvelopeStatus::Sent, EnvelopeStatus::Voided] {
        for binary in [false, true] {
            let e = env().await;
            let token = e.token_a(&e.sender_a).await;
            let id = create(&e, &token, "created").await;
            let (store, viewer) = (e.store.clone(), e.admin_viewer());
            let race = change_row(store, e.a.id, viewer, id, move |row| row.status = status);
            e.faults.set_after_rollback(1, race);
            let got = if binary {
                put_one(&e, &token, id, "2", pdf(20)).await
            } else {
                put(&e, &token, id, json!([inline_doc(1, &pdf(20))])).await
            };
            assert_code(&got, UPLOAD_NOT_ALLOWED);
            assert_eq!(e.read_envelope(id).await.status, status);
            assert_eq!(stored(&e, id).await, vec![first()]);
            assert_eq!(e.blob_count(), 1);
        }
    }
}

/// An envelope gets at most 1000 documents: each new one beyond them fails
/// alone, a replaced one takes no more room.
#[tokio::test]
async fn an_envelope_has_at_most_1000_documents() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let documents: Vec<Value> = (1..=998).map(|id| inline_doc(id, &pdf(10))).collect();
    let definition = json!({"status": "created", "documents": documents});
    let id = e.create_envelope(&token, &definition).await;
    assert_eq!(e.blob_count(), 998);

    let documents = json!([
        inline_doc(1, &pdf(20)),
        inline_doc(999, &pdf(20)),
        inline_doc(1000, &pdf(20)),
        inline_doc(1001, &pdf(20)),
    ]);
    let (status, body) = put(&e, &token, id, documents).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(codes(&body), vec!["", "", "", "INVALID_REQUEST_PARAMETER"]);
    let rows = e.read_documents(id).await;
    assert_eq!(rows.len(), 1000);
    assert!(!rows.iter().any(|row| row.document_id == 1001));
    assert_eq!(e.blob_count(), 1000);

    // One new document alone: the call fails, nothing changes.
    let version = e.read_envelope(id).await.version;
    let got = put_one(&e, &token, id, "1002", pdf(20)).await;
    assert_code(&got, "INVALID_REQUEST_PARAMETER");
    assert_eq!(e.read_envelope(id).await.version, version);
    assert_eq!(e.read_documents(id).await.len(), 1000);
    assert_eq!(e.blob_count(), 1000);

    // A replacement is still allowed on the full envelope.
    let (status, body) = put_one(&e, &token, id, "5", pdf(30)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(e.blob_count(), 1000);

    // One that goes makes room for one.
    let (_, body) = delete(&e, &token, id, json!([{"documentId": "2"}])).await;
    assert_eq!(codes(&body), vec![""]);
    let (status, body) = put_one(&e, &token, id, "1002", pdf(20)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(e.read_documents(id).await.len(), 1000);
    assert_eq!(e.blob_count(), 1000);
}

/// Another request writes, 5 seconds later, while this one is still before
/// its write: no time this one records is earlier.
#[tokio::test]
async fn times_follow_a_raced_write() {
    for binary in [false, true] {
        let e = env().await;
        let token = e.token_a(&e.sender_a).await;
        let id = create(&e, &token, "created").await;
        let raced = e.later_request(
            (Method::POST, "/custom_fields"),
            id,
            &token,
            Duration::seconds(5),
            &json!({"textCustomFields": [{"name": "Raced"}]}),
        );
        e.faults.set_after_rollback(1, raced);
        let (status, body) = if binary {
            put_one(&e, &token, id, "2", pdf(20)).await
        } else {
            put(&e, &token, id, json!([inline_doc(2, &pdf(20))])).await
        };
        assert_eq!(status, StatusCode::OK, "{body}");
        let raced_at = e.assert_recorded_after(id, "add_custom_field").await;
        assert_eq!(raced_at, t0() + Duration::seconds(5));
    }
}

/// 1000 items pass, 1001 fail the whole call, on every operation that takes a
/// list.
#[tokio::test]
async fn more_than_1000_items_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let before = e.read_envelope(id).await;
    for (count, refused) in [(1000usize, false), (1001, true)] {
        let items = vec![json!({}); count];
        let body = json!({ "documents": items });
        for op in [op_put(), op_delete()] {
            let got = e.on_envelope(op, id, REST, &token, Some(&body)).await;
            if refused {
                assert_code(&got, "INVALID_REQUEST_PARAMETER");
            } else {
                assert!(got.0.is_success(), "{}", got.1);
            }
        }
    }
    assert_eq!(e.read_envelope(id).await, before);
}
