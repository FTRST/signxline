//! `documents[].htmlDefinition` on envelope create (Plan 2.4 Task 6; spec
//! §3, D-0242): the fields of the object, read or refused by name, and
//! `source: "document"`.

mod common;

use axum::http::{Method, StatusCode};
use common::{Env, account_path, env, env_pdf, error_code, inline_doc, pdf, person};
use serde_json::{Value, json};
use signxline_api::render::RenderFailure;
use signxline_core::EnvelopeId;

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

const FORM: &str = "<h1>Terms</h1><p>Sign here: <ds-signature></ds-signature></p>\
<p>City: <input data-ds-type=\"text\" name=\"city\" maxlength=\"20\"></p>";

/// The tabs recipient 1 holds.
async fn tabs_of(e: &Env, token: &str, id: EnvelopeId) -> Value {
    let (status, body) = e
        .on_envelope(
            ("Recipients_GetRecipientTabs", Method::GET),
            id,
            "/recipients/1/tabs",
            token,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

async fn reflow_of(e: &Env, id: EnvelopeId) -> Option<signxline_store::StoredReflow> {
    let mut tx = e.store.begin().await.unwrap();
    let got = tx
        .document_reflow(e.a.id, &e.admin_viewer(), id, 1)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    got
}

fn envelope_id(got: &(StatusCode, Value)) -> EnvelopeId {
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
    got.1["envelopeId"].as_str().unwrap().parse().unwrap()
}

/// An HTML source is laid out in the worker and stored as a converted
/// document: the PDF as the document, the HTML as sent as its source, the
/// settings and the resolved document on the row; its fields are tabs at
/// the places the layout gave them.
#[tokio::test]
async fn an_html_source_is_laid_out_and_stored() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let definition = json!({"source": FORM, "maxScreenWidth": 640, "displayOrder": "2",
        "documentGuid": "g", "removeEmptyTags": "P, h1,p", "headerLabel": "Terms",
        "showMobileOptimizedToggle": "false"});
    let id = envelope_id(&create(&e, &token, &draft(html_doc(definition))).await);
    let docs = e.read_documents(id).await;
    assert_eq!(docs.len(), 1);
    let doc = &docs[0];
    assert_eq!(doc.file_extension, "pdf");
    assert!(e.read_content(doc).await.starts_with(b"%PDF-"));
    let source = doc.source.as_ref().expect("the HTML as sent");
    assert_eq!(source.file_extension, "html");
    let settings = &doc.reflow.as_ref().expect("a reflow").settings;
    assert_eq!(settings.kind, signxline_store::ReflowKind::Html);
    assert_eq!(settings.max_screen_width, Some(640));
    assert_eq!(settings.toggle, Some(false));
    assert_eq!(settings.header_label.as_deref(), Some("Terms"));
    assert_eq!(settings.remove_empty_tags.as_deref(), Some("h1,p"));
    let stored = reflow_of(&e, id).await.expect("the resolved document");
    let stored: Value = serde_json::from_slice(&stored.document).unwrap();
    assert_eq!(stored["version"], 1);
    assert_eq!(stored["filled"]["title"], "Terms");
    let spots = stored["spots"].as_array().unwrap();
    assert_eq!(spots.len(), 2, "{stored}");
    assert!(spots.iter().all(|s| s["recipientId"] == "1"));
    assert!(spots.iter().any(|s| s["tabLabel"] == "city"));

    let tabs = tabs_of(&e, &token, id).await;
    let sign = &tabs["signHereTabs"][0];
    let text = &tabs["textTabs"][0];
    for (tab, spot) in [(sign, &spots[0]), (text, &spots[1])] {
        assert_eq!(tab["documentId"], "1", "{tabs}");
        assert_eq!(tab["pageNumber"], spot["page"].to_string(), "{tabs}");
        assert_eq!(tab["xPosition"], spot["x"].to_string(), "{tabs}");
        assert_eq!(tab["yPosition"], spot["y"].to_string(), "{tabs}");
    }
    assert_eq!(text["tabLabel"], "city");
    assert_eq!(text["maxLength"], "20");
}

/// A request tab on an HTML source is placed by its marker; its position
/// and anchor fields don't apply. Without a marker it is refused by its
/// path, and the message says anchors don't work in HTML sources.
#[tokio::test]
async fn markers_place_request_tabs() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = draft(html_doc(json!({
        "source": "<p>Street: {{\"tabLabel\": \"street\"}}</p>",
    })));
    body["recipients"]["signers"][0]["tabs"] = json!({"textTabs": [{
        "documentId": "1", "tabLabel": "street", "anchorString": "Street:",
        "pageNumber": "9", "xPosition": "5000", "yPosition": "5000",
    }]});
    let id = envelope_id(&create(&e, &token, &body).await);
    let tabs = tabs_of(&e, &token, id).await;
    let tab = &tabs["textTabs"][0];
    assert_eq!(tab["tabLabel"], "street", "{tabs}");
    assert_eq!(tab["pageNumber"], "1", "{tabs}");
    assert!(tab.get("anchorString").is_none_or(Value::is_null), "{tabs}");
    let x: u32 = tab["xPosition"].as_str().unwrap().parse().unwrap();
    assert!(x < 612, "{tabs}");

    body["documents"][0]["htmlDefinition"]["source"] = json!("<p>No marker here</p>");
    let got = create(&e, &token, &body).await;
    refused(&got, BAD, "textTabs[0]");
    refused(&got, BAD, "anchorString");
    // A type an HTML source has no spot for.
    body["recipients"]["signers"][0]["tabs"] =
        json!({"noteTabs": [{"documentId": "1", "tabLabel": "street"}]});
    let got = create(&e, &token, &body).await;
    refused(&got, BAD, "noteTabs[0].documentId");
    assert_eq!(e.envelope_count().await, 1);
}

/// The reader's refusals name the tag; a tab rule's refusal of a field made
/// by a tag names the field in the source.
#[tokio::test]
async fn the_readers_refusals_name_what_is_wrong() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for (source, named) in [
        ("<p>10<sup>2</sup></p>", "<sup>"),
        ("<p><img src=\"a.png\"></p>", "<img>"),
        (
            "<p><span data-ds-type=\"radioGroup\">x</span></p>",
            "radioGroup",
        ),
        (
            "<p><input data-ds-type=\"text\" name=\"n\" maxlength=\"lots\"></p>",
            "htmlDefinition.source field \"n\".maxLength",
        ),
    ] {
        let got = create(&e, &token, &draft(html_doc(json!({"source": source})))).await;
        refused(&got, BAD, named);
        refused(&got, BAD, "documents[0].htmlDefinition");
    }
    assert_eq!(e.envelope_count().await, 0);
    assert_eq!(e.blob_count(), 0);
}

/// A layout the worker could not finish is the document's; a worker that
/// is busy is `503`. Nothing is stored either way.
#[tokio::test]
async fn worker_failures() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let body = draft(html_doc(json!({"source": FORM})));
    *e.renderer.failure.lock().unwrap() = Some(RenderFailure::Cpu);
    let got = create(&e, &token, &body).await;
    assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
    assert_eq!(error_code(&got.1), "UNABLE_TO_LOAD_DOCUMENT");
    *e.renderer.failure.lock().unwrap() = Some(RenderFailure::Busy);
    let got = create(&e, &token, &body).await;
    assert_eq!(got.0, StatusCode::SERVICE_UNAVAILABLE, "{}", got.1);
    assert_eq!(e.envelope_count().await, 0);
    assert_eq!(e.blob_count(), 0);
}

/// An envelope with an HTML source can be created and sent at once: the
/// send prepares the laid-out PDF, never converts the HTML.
#[tokio::test]
async fn an_html_source_is_sent() {
    // The worker's preparer: a send checks each fixed tab against its page.
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = draft(html_doc(json!({"source": FORM})));
    body["status"] = json!("sent");
    body["emailSubject"] = json!("Terms");
    let id = envelope_id(&create(&e, &token, &body).await);
    let tabs = tabs_of(&e, &token, id).await;
    assert_eq!(tabs["signHereTabs"].as_array().unwrap().len(), 1, "{tabs}");
    let docs = e.read_documents(id).await;
    assert_eq!(docs[0].source.as_ref().unwrap().file_extension, "html");
    assert!(docs[0].reflow.is_some());
}
