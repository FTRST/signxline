//! `documents[].htmlDefinition` on envelope create (Plan 2.4 Task 6; spec
//! §3, D-0242): the fields of the object, read or refused by name, and
//! `source: "document"`.

mod common;

use axum::http::{Method, StatusCode};
use common::{Env, account_path, env, error_code, inline_doc, pdf, person};
use serde_json::{Value, json};

const CREATE: &str = "Envelopes_PostEnvelopes";
const BAD: &str = "INVALID_REQUEST_PARAMETER";
const NOT_BUILT: &str = "NOT_IMPLEMENTED_IN_THIS_RELEASE";
const BOUNDARY: &str = "sxl-test-boundary-24";
const HTML: &str = "<h1>Terms</h1><p>Sign here: <ds-signature data-ds-role=\"Signer\"/></p>";

async fn create(e: &Env, token: &str, body: &Value) -> (StatusCode, Value) {
    let path = account_path(e.a.id, "/envelopes");
    let (status, _, body) = e
        .call(CREATE, Method::POST, &path, Some(token), Some(body))
        .await;
    (status, body)
}

/// A draft whose document 1 is `doc`.
fn draft(doc: Value) -> Value {
    json!({
        "status": "created",
        "documents": [doc],
        "recipients": {"signers": [person(1, 1)]},
    })
}

fn html_doc(definition: Value) -> Value {
    json!({"documentId": "1", "name": "Terms", "htmlDefinition": definition})
}

/// The answer is `400` with `code`, and its message names `field`.
fn refused(got: &(StatusCode, Value), code: &str, field: &str) {
    assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
    assert_eq!(error_code(&got.1), code, "{}", got.1);
    let message = got.1["message"].as_str().unwrap();
    assert!(message.contains(field), "{message} should name {field}");
}

#[tokio::test]
async fn source_document_with_bytes_is_ignored() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut doc = inline_doc(1, &pdf(100));
    doc["htmlDefinition"] = json!({
        "source": "document",
        "displayAnchors": [{"startAnchor": "x", "displaySettings": {"display": "collapsed"}}],
    });
    let got = create(&e, &token, &draft(doc)).await;
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
    let id = got.1["envelopeId"].as_str().unwrap().parse().unwrap();
    let docs = e.read_documents(id).await;
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].file_extension, "pdf");
    assert!(docs[0].reflow.is_none(), "the signer sees pages");
}

#[tokio::test]
async fn source_document_without_bytes_is_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let got = create(&e, &token, &draft(html_doc(json!({"source": "document"})))).await;
    refused(&got, BAD, "documents[0].htmlDefinition.source");
    assert_eq!(e.envelope_count().await, 0);
}

#[tokio::test]
async fn html_beside_bytes_names_both() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut doc = inline_doc(1, &pdf(100));
    doc["htmlDefinition"] = json!({"source": HTML});
    let got = create(&e, &token, &draft(doc)).await;
    refused(
        &got,
        BAD,
        "documents[0].htmlDefinition.source, documents[0].documentBase64",
    );
    let doc = json!({"documentId": "1", "name": "Terms", "fileExtension": "docx",
        "htmlDefinition": {"source": HTML}});
    let got = create(&e, &token, &draft(doc)).await;
    refused(
        &got,
        BAD,
        "documents[0].htmlDefinition.source, documents[0].fileExtension",
    );
    // Bytes as a part of a multipart body.
    let definition = draft(html_doc(json!({"source": HTML})));
    let mut body = format!(
        "--{BOUNDARY}\r\nContent-Type: application/json\r\n\
         Content-Disposition: form-data; name=\"envelopeDefinition\"\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(&serde_json::to_vec(&definition).unwrap());
    body.extend_from_slice(
        format!(
            "\r\n--{BOUNDARY}\r\nContent-Type: application/pdf\r\n\
             Content-Disposition: form-data; name=\"f\"; filename=\"a.pdf\"; documentid=1\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&pdf(100));
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    let path = account_path(e.a.id, "/envelopes");
    let content_type = format!("multipart/form-data; boundary={BOUNDARY}");
    let (status, _, answer) = e
        .call_bytes(
            CREATE,
            Method::POST,
            &path,
            Some(&token),
            Some((content_type, body)),
        )
        .await;
    refused(&(status, answer), BAD, "documents[0].htmlDefinition.source");
    assert_eq!(e.envelope_count().await, 0);
}

#[tokio::test]
async fn each_field_is_refused_by_name() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for (definition, code, field) in [
        (json!({}), BAD, "htmlDefinition.source"),
        (
            json!({"source": "no element here"}),
            BAD,
            "htmlDefinition.source",
        ),
        (
            json!({"source": HTML, "maxScreenWidth": "0"}),
            BAD,
            "maxScreenWidth",
        ),
        (
            json!({"source": HTML, "maxScreenWidth": 10001}),
            BAD,
            "maxScreenWidth",
        ),
        (
            json!({"source": HTML, "headerLabel": "<b>x</b>"}),
            BAD,
            "headerLabel",
        ),
        (
            json!({"source": HTML, "headerLabel": "x".repeat(201)}),
            BAD,
            "headerLabel",
        ),
        (
            json!({"source": HTML, "documentId": "2"}),
            BAD,
            "htmlDefinition.documentId",
        ),
        (
            json!({"source": HTML, "displayAnchors": [{"startAnchor": "a"}]}),
            NOT_BUILT,
            "displayAnchors",
        ),
        (
            json!({"source": HTML, "displayAnchorPrefix": "s"}),
            NOT_BUILT,
            "displayAnchorPrefix",
        ),
    ] {
        let got = create(&e, &token, &draft(html_doc(definition.clone()))).await;
        refused(&got, code, field);
    }
    assert_eq!(e.envelope_count().await, 0);
}

/// Until the worker reads the source (the next step of Task 6), an HTML
/// source with valid settings is refused by name, never stored as an empty
/// document.
#[tokio::test]
async fn an_html_source_is_not_stored_empty() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let definition = json!({"source": HTML, "maxScreenWidth": 640, "displayOrder": "2",
        "documentGuid": "g", "removeEmptyTags": "p,h1"});
    let got = create(&e, &token, &draft(html_doc(definition))).await;
    refused(&got, NOT_BUILT, "htmlDefinition");
    assert_eq!(e.envelope_count().await, 0);
}
