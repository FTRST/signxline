//! `documents[].htmlDefinition` on envelope create (Plan 2.4 Task 6; spec
//! §3, D-0242): the fields of the object, read or refused by name, and
//! `source: "document"`.

mod common;

use axum::http::{Method, StatusCode};
use common::{
    Env, account_path, env, env_pdf, env_with, error_code, inline_doc, on_both_databases,
    on_postgres, pdf, person,
};
use serde_json::{Value, json};
use signxline_api::render::RenderFailure;
use signxline_core::EnvelopeId;

// The reads and writes of a document's reflow, on each database.
on_both_databases! {
    reads_take_one_snapshot,
    replaced_tabs_clear_the_transformed_marks,
    previews_from_the_resolved_document,
    previews_write_pictures_as_rewritten,
    html_definitions_answer_the_source_as_sent,
    put_documents_reads_html_sources,
    an_html_source_is_laid_out_and_stored,
    a_composite_marker_keeps_its_own_signer,
    a_composite_source_names_the_role_its_item_gave,
}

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
async fn a_definition_without_source_beside_bytes_is_ignored() {
    // As before Plan 2.4: an SDK that sends the object empty, or with only
    // settings, still gets its PDF.
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for definition in [
        json!({}),
        json!({"source": null, "maxScreenWidth": "640"}),
        json!({"source": " ", "headerLabel": "Terms"}),
    ] {
        let mut doc = inline_doc(1, &pdf(100));
        doc["htmlDefinition"] = definition.clone();
        let got = create(&e, &token, &draft(doc)).await;
        assert_eq!(got.0, StatusCode::CREATED, "{definition}: {}", got.1);
        let id = got.1["envelopeId"].as_str().unwrap().parse().unwrap();
        let docs = e.read_documents(id).await;
        assert!(
            docs[0].reflow.is_none(),
            "{definition}: the signer sees pages"
        );
    }
}

#[tokio::test]
async fn a_composite_document_keeps_its_inner_id() {
    // compositeTemplates gives the item's document ID 1; the ID inside its
    // htmlDefinition named the document as sent, and follows it.
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut signer = person(1, 1);
    signer["roleName"] = json!("Signer");
    let body = json!({
        "emailSubject": "Composite",
        "status": "created",
        "compositeTemplates": [{
            "document": {"documentId": "42", "name": "Terms",
                "htmlDefinition": {"source": HTML, "documentId": "42"}},
            "inlineTemplates": [{"sequence": "1", "recipients": {"signers": [signer]}}],
        }],
    });
    let got = create(&e, &token, &body).await;
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
    let id = got.1["envelopeId"].as_str().unwrap().parse().unwrap();
    let docs = e.read_documents(id).await;
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].document_id, 1);
    assert!(docs[0].reflow.is_some(), "laid out from its HTML");
}

#[tokio::test]
async fn laid_out_pdfs_keep_to_the_limits() {
    // The PDF a source lays out as counts like bytes sent: alone against
    // a document's limit, with the other documents against an envelope's.
    let sized = |document_max_bytes, envelope_max_bytes| signxline_api::ApiConfig {
        document_max_bytes,
        envelope_max_bytes,
        ..signxline_api::ApiConfig::default()
    };
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = envelope_id(&create(&e, &token, &draft(html_doc(json!({"source": FORM})))).await);
    let laid = e.read_documents(id).await[0].size;
    assert!(laid > 1000, "{laid}");
    let both = |doc_max, env_max| async move {
        let e = env_with(sized(doc_max, env_max)).await;
        let token = e.token_a(&e.sender_a).await;
        let mut body = draft(html_doc(json!({"source": FORM})));
        let alone = create(&e, &token, &body).await;
        body["documents"]
            .as_array_mut()
            .unwrap()
            .push(inline_doc(2, &pdf(500)));
        let with_pdf = create(&e, &token, &body).await;
        (alone.0, with_pdf.0)
    };
    let fits = laid + 100;
    assert_eq!(
        both(fits, fits).await,
        (StatusCode::CREATED, StatusCode::PAYLOAD_TOO_LARGE)
    );
    assert_eq!(
        both(fits, fits + 2000).await,
        (StatusCode::CREATED, StatusCode::CREATED)
    );
    assert_eq!(
        both(laid - 100, fits + 2000).await,
        (StatusCode::PAYLOAD_TOO_LARGE, StatusCode::PAYLOAD_TOO_LARGE)
    );
    // The same on `PUT …/documents` (review round 5): the laid-out PDF is
    // checked after the read, and over the limit nothing is stored.
    let put = |doc_max| async move {
        let e = env_with(sized(doc_max, 1 << 30)).await;
        let token = e.token_a(&e.sender_a).await;
        let id = pdf_draft(&e, &token).await;
        let docs = json!([{"documentId": "2", "htmlDefinition": {"source": FORM}}]);
        let (status, _) = put_documents(&e, &token, id, docs).await;
        (status, e.read_documents(id).await.len())
    };
    assert_eq!(put(fits).await, (StatusCode::OK, 2));
    assert_eq!(put(laid - 100).await, (StatusCode::PAYLOAD_TOO_LARGE, 1));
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
    reflow_of_document(e, id, 1).await
}

async fn reflow_of_document(
    e: &Env,
    id: EnvelopeId,
    document: u32,
) -> Option<signxline_store::StoredReflow> {
    let mut tx = e.store.begin().await.unwrap();
    let got = tx
        .document_reflow(
            e.a.id,
            &e.admin_viewer(),
            id,
            document,
            signxline_store::EnvelopeKind::Envelope,
        )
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
        json!({"dateTabs": [{"documentId": "1", "tabLabel": "street"}]});
    let got = create(&e, &token, &body).await;
    refused(&got, BAD, "dateTabs[0].documentId");
    // A width the layout can't give a text field, named by the tab's path.
    body["documents"][0]["htmlDefinition"]["source"] =
        json!("<p>Street: {{\"tabLabel\": \"street\"}}</p>");
    body["recipients"]["signers"][0]["tabs"] =
        json!({"textTabs": [{"documentId": "1", "tabLabel": "street", "width": "500"}]});
    let got = create(&e, &token, &body).await;
    refused(&got, BAD, "textTabs[0].width");
    // The tooltip becomes the field's label: 200 characters, no control or
    // direction characters, checked before a worker is asked.
    let reads = e
        .renderer
        .html_reads
        .load(std::sync::atomic::Ordering::SeqCst);
    for tooltip in [
        "t".repeat(201),
        "a\u{202e}b".to_owned(),
        "t".repeat(17 << 20),
    ] {
        body["recipients"]["signers"][0]["tabs"] =
            json!({"textTabs": [{"documentId": "1", "tabLabel": "street", "tooltip": tooltip}]});
        let got = create(&e, &token, &body).await;
        refused(&got, BAD, "textTabs[0].tooltip");
    }
    assert_eq!(
        e.renderer
            .html_reads
            .load(std::sync::atomic::Ordering::SeqCst),
        reads
    );
    body["recipients"]["signers"][0]["tabs"] = json!({"textTabs": [
        {"documentId": "1", "tabLabel": "street", "tooltip": "t".repeat(200)}]});
    envelope_id(&create(&e, &token, &body).await);
    assert_eq!(e.envelope_count().await, 2);
}

/// #116, spec §5.1: a `<select data-ds-type="list">` becomes a list tab
/// with its options as items, a `listTabs` item is placed by its marker with
/// its own items, and the resolved document is stored as version 2.
#[tokio::test]
async fn list_fields_become_list_tabs() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = draft(html_doc(json!({
        "source": "<p>Size: <select data-ds-type=\"list\" name=\"size\">\
            <option value=\"s\">Small</option><option value=\"l\" selected>Large</option>\
            </select></p><p>Colour: {{\"tabLabel\": \"colour\"}}</p>",
    })));
    body["recipients"]["signers"][0]["tabs"] = json!({"listTabs": [{
        "documentId": "1", "tabLabel": "colour",
        "listItems": [{"text": "Red", "value": "r"}, {"text": "Blue", "value": "b"}],
    }]});
    let id = envelope_id(&create(&e, &token, &body).await);
    let tabs = tabs_of(&e, &token, id).await;
    let lists = tabs["listTabs"].as_array().expect("list tabs");
    assert_eq!(lists.len(), 2, "{tabs}");
    let by_label = |l: &str| {
        lists
            .iter()
            .find(|t| t["tabLabel"] == l)
            .unwrap_or_else(|| panic!("{l}: {tabs}"))
    };
    let size = by_label("size");
    let items: Vec<_> = size["listItems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["text"].clone(), i["value"].clone(), i["selected"].clone()))
        .collect();
    assert_eq!(
        items,
        [
            (json!("Small"), json!("s"), json!("false")),
            (json!("Large"), json!("l"), json!("true"))
        ],
        "{tabs}"
    );
    assert_eq!(size["value"], "l", "{tabs}");
    let colour = by_label("colour");
    assert_eq!(colour["listItems"][1]["text"], "Blue", "{tabs}");
    assert_eq!(colour["pageNumber"], "1", "{tabs}");
    let stored = reflow_of(&e, id).await.expect("the resolved document");
    let stored: Value = serde_json::from_slice(&stored.document).unwrap();
    assert_eq!(stored["version"], 2);
    assert_eq!(stored["spots"].as_array().unwrap().len(), 2, "{stored}");
}

/// #116, spec §5.2: a `radioGroupTabs` item is placed by one
/// `{{"groupName": …, "value": …}}` marker per radio, keeping its own
/// fields; each radio sits where its marker stood.
#[tokio::test]
async fn radio_markers_place_a_request_group() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = draft(html_doc(json!({
        "source": "<p>Pay by {{\"groupName\": \"pay\", \"value\": \"Card\"}} card</p>\
            <p>or by {{\"groupName\": \"pay\", \"value\": \"Bank\"}} bank</p>",
    })));
    body["recipients"]["signers"][0]["tabs"] = json!({"radioGroupTabs": [{
        "documentId": "1", "groupName": "pay",
        "radios": [
            {"value": "Card", "selected": "true", "anchorString": "Pay by"},
            {"value": "Bank", "pageNumber": "9", "xPosition": "5000", "yPosition": "5000"},
        ],
    }]});
    let id = envelope_id(&create(&e, &token, &body).await);
    let tabs = tabs_of(&e, &token, id).await;
    let groups = tabs["radioGroupTabs"].as_array().expect("radio groups");
    assert_eq!(groups.len(), 1, "{tabs}");
    let radios = groups[0]["radios"].as_array().unwrap();
    let place = |r: &Value| {
        (
            r["value"].as_str().unwrap().to_owned(),
            r["pageNumber"].as_str().unwrap().parse::<u32>().unwrap(),
            r["yPosition"].as_str().unwrap().parse::<u32>().unwrap(),
        )
    };
    let (card, bank) = (place(&radios[0]), place(&radios[1]));
    assert_eq!((card.0.as_str(), card.1), ("Card", 1), "{tabs}");
    assert_eq!((bank.0.as_str(), bank.1), ("Bank", 1), "{tabs}");
    // The second paragraph is below the first.
    assert!(bank.2 > card.2, "{tabs}");
    assert_eq!(radios[0]["selected"], "true", "{tabs}");
    assert!(
        radios[0].get("anchorString").is_none_or(Value::is_null),
        "{tabs}"
    );
    let stored = reflow_of(&e, id).await.expect("the resolved document");
    let stored: Value = serde_json::from_slice(&stored.document).unwrap();
    assert_eq!(stored["version"], 2);
    let spots = stored["spots"].as_array().unwrap();
    assert_eq!(spots.len(), 2, "{stored}");
    assert!(spots.iter().all(|s| s["tabLabel"] == "pay"), "{stored}");

    // A radio without its marker is named by the tab's path.
    body["documents"][0]["htmlDefinition"]["source"] =
        json!("<p>{{\"groupName\": \"pay\", \"value\": \"Card\"}}</p>");
    let got = create(&e, &token, &body).await;
    refused(&got, BAD, "radioGroupTabs[0]");
    refused(&got, BAD, "Bank");
    // A marker names a radio by its value: the values of a group are its
    // own, checked before a worker is asked.
    let reads = e
        .renderer
        .html_reads
        .load(std::sync::atomic::Ordering::SeqCst);
    for (radios, field) in [
        (
            json!([{"value": "a"}, {"value": "a"}]),
            "radioGroupTabs[0].radios[1].value",
        ),
        (json!([{"value": " "}]), "radioGroupTabs[0].radios[0].value"),
        (
            json!([{"value": "a\u{202e}b"}]),
            "radioGroupTabs[0].radios[0].value",
        ),
    ] {
        body["recipients"]["signers"][0]["tabs"] = json!({"radioGroupTabs": [{
            "documentId": "1", "groupName": "pay", "radios": radios,
        }]});
        let got = create(&e, &token, &body).await;
        refused(&got, BAD, field);
    }
    // The group's name labels each radio in the layout.
    for group in [json!(null), json!(" "), json!("a\u{202e}b")] {
        body["recipients"]["signers"][0]["tabs"] = json!({"radioGroupTabs": [{
            "documentId": "1", "groupName": group, "radios": [{"value": "Card"}],
        }]});
        let got = create(&e, &token, &body).await;
        refused(&got, BAD, "radioGroupTabs[0].groupName");
    }
    assert_eq!(
        e.renderer
            .html_reads
            .load(std::sync::atomic::Ordering::SeqCst),
        reads
    );
    assert_eq!(e.envelope_count().await, 1);
}

/// #116, spec §5.2: a source's radio group keeps what its tags say of each
/// radio: `checked`, `readonly` and `required` reach the stored group, so a
/// signer can't change a locked choice or leave a required one (found by
/// the break round: dropping them passed every other test).
#[tokio::test]
async fn radio_tags_keep_locked_and_required() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let radio = |attrs: &str| format!("<input type=\"radio\" data-ds-type=\"radioGroup\" {attrs}>");
    let source = format!(
        "<p>{} {}</p><p>{} {}</p>",
        radio("name=\"pay\" value=\"Card\" checked readonly required=\"false\""),
        radio("name=\"pay\" value=\"Bank\" readonly required=\"false\""),
        radio("name=\"ship\" value=\"Post\""),
        radio("name=\"ship\" value=\"Van\""),
    );
    let id = envelope_id(&create(&e, &token, &draft(html_doc(json!({"source": source})))).await);
    let tabs = tabs_of(&e, &token, id).await;
    let groups = tabs["radioGroupTabs"].as_array().expect("radio groups");
    let of = |name: &str| {
        groups
            .iter()
            .find(|g| g["groupName"] == name)
            .unwrap_or_else(|| panic!("{name}: {tabs}"))["radios"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["value"].as_str().unwrap().to_owned(),
                    r["selected"].as_str().unwrap().to_owned(),
                    // `locked` is left out when false.
                    r["locked"].as_str().unwrap_or("false").to_owned(),
                    r["required"].as_str().unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    let row = |v: &str, s: &str, l: &str, r: &str| {
        (v.to_owned(), s.to_owned(), l.to_owned(), r.to_owned())
    };
    assert_eq!(
        of("pay"),
        [
            row("Card", "true", "true", "false"),
            row("Bank", "false", "true", "false")
        ],
        "{tabs}"
    );
    // Without the attributes, a radio is open and required.
    assert_eq!(
        of("ship"),
        [
            row("Post", "false", "false", "true"),
            row("Van", "false", "false", "true")
        ],
        "{tabs}"
    );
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
        (
            "<p><ds-signature width=\"200\"></ds-signature></p>",
            "width isn't taken by a sign field",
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
    // A worker that can't start is the server's fault, as in a send.
    *e.renderer.failure.lock().unwrap() = Some(RenderFailure::Unavailable);
    let got = create(&e, &token, &body).await;
    assert_eq!(got.0, StatusCode::INTERNAL_SERVER_ERROR, "{}", got.1);
    // A worker that crashed or answered out of turn is never the sender's
    // document either (review round 5).
    for failure in [
        RenderFailure::Crashed {
            detail: "signal 9".to_owned(),
        },
        RenderFailure::Protocol,
    ] {
        *e.renderer.failure.lock().unwrap() = Some(failure);
        let got = create(&e, &token, &body).await;
        assert_eq!(got.0, StatusCode::INTERNAL_SERVER_ERROR, "{}", got.1);
    }
    assert_eq!(e.envelope_count().await, 0);
    assert_eq!(e.blob_count(), 0);
}

/// A read still waiting for a render slot when the call's budget ends is
/// the server's being busy, `503`, as for a send (review round 4): never
/// the document's `UNABLE_TO_LOAD_DOCUMENT`. The slot never comes free, so
/// the call waits out the budget however fast the machine is.
#[tokio::test]
async fn a_read_waiting_for_a_slot_is_busy() {
    use std::sync::atomic::Ordering::SeqCst;
    let e = env_with(signxline_api::config::ApiConfig {
        send_budget_secs: 1,
        ..Default::default()
    })
    .await;
    let token = e.token_a(&e.sender_a).await;
    let id = pdf_draft(&e, &token).await;
    let blobs = e.blob_count();
    e.renderer.html_waits.store(true, SeqCst);
    let got = create(&e, &token, &draft(html_doc(json!({"source": FORM})))).await;
    assert_eq!(got.0, StatusCode::SERVICE_UNAVAILABLE, "{}", got.1);
    let docs = json!([{"documentId": "2", "htmlDefinition": {"source": HTML}}]);
    let (status, body) = put_documents(&e, &token, id, docs).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(e.read_documents(id).await.len(), 1);
    assert_eq!(e.blob_count(), blobs);
}

/// One `api.send_budget_secs` holds for every HTML read of a call (review
/// finding 6): a read still running at its end fails its document with
/// `UNABLE_TO_LOAD_DOCUMENT`, and a later read of the same call is never
/// started. The reads here never answer, so the call waits out the budget
/// however fast the machine is.
#[tokio::test]
async fn html_reads_keep_to_the_call_budget() {
    use std::sync::atomic::Ordering::SeqCst;
    let e = env_with(signxline_api::config::ApiConfig {
        send_budget_secs: 1,
        ..Default::default()
    })
    .await;
    let token = e.token_a(&e.sender_a).await;
    let id = pdf_draft(&e, &token).await;
    let blobs = e.blob_count();
    e.renderer.html_hangs.store(true, SeqCst);

    let reads = e.renderer.html_reads.load(SeqCst);
    let mut two = draft(html_doc(json!({"source": FORM})));
    let mut second = html_doc(json!({"source": HTML}));
    second["documentId"] = json!("2");
    two["documents"].as_array_mut().unwrap().push(second);
    let got = create(&e, &token, &two).await;
    assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
    assert_eq!(error_code(&got.1), "UNABLE_TO_LOAD_DOCUMENT");
    assert_eq!(e.renderer.html_reads.load(SeqCst) - reads, 1);

    let reads = e.renderer.html_reads.load(SeqCst);
    let docs = json!([
        {"documentId": "2", "htmlDefinition": {"source": HTML}},
        {"documentId": "3", "htmlDefinition": {"source": HTML}},
    ]);
    let (status, body) = put_documents(&e, &token, id, docs).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for n in 0..2 {
        assert_eq!(item_error(&body, n).0, "UNABLE_TO_LOAD_DOCUMENT", "{body}");
    }
    assert_eq!(e.renderer.html_reads.load(SeqCst) - reads, 1, "{body}");
    assert_eq!(e.read_documents(id).await.len(), 1);
    assert_eq!(e.blob_count(), blobs);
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
    // A sent envelope answers its definitions and previews too.
    let got = e
        .on_envelope(DEFS, id, "/html_definitions", &token, None)
        .await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert_eq!(
        got.1["htmlDefinitions"][0]["htmlDefinition"]["source"],
        FORM
    );
    let all = previews(&preview(&e, &token, id, None, json!({})).await);
    assert!(all[0].contains("<h1>Terms</h1>"), "{}", all[0]);
}

// ------------------------------------------------ PUT …/documents (Task 6)

/// `PUT …/documents` with `documents`.
async fn put_documents(e: &Env, token: &str, id: EnvelopeId, docs: Value) -> (StatusCode, Value) {
    e.on_envelope(
        ("Documents_PutDocuments", Method::PUT),
        id,
        "/documents",
        token,
        Some(&json!({"documents": docs})),
    )
    .await
}

/// The error code and message of the `n`th document of a `PUT …/documents`
/// answer.
fn item_error(body: &Value, n: usize) -> (&str, &str) {
    let details = &body["envelopeDocuments"][n]["errorDetails"];
    (
        details["errorCode"].as_str().unwrap_or_default(),
        details["message"].as_str().unwrap_or_default(),
    )
}

/// A draft whose document 1 is a PDF with a fixed sign tab of recipient 1.
async fn pdf_draft(e: &Env, token: &str) -> EnvelopeId {
    let mut body = draft(inline_doc(1, &pdf(100)));
    body["recipients"]["signers"][0]["tabs"] = json!({"signHereTabs": [{
        "documentId": "1", "pageNumber": "1", "xPosition": "300", "yPosition": "400",
        "tabLabel": "old",
    }]});
    envelope_id(&create(e, token, &body).await)
}

/// A draft's documents read `htmlDefinition` as the create does: a new
/// document and a replaced one are laid out and stored as converted, and
/// the replaced one's fixed tabs give way to the source's.
async fn put_documents_reads_html_sources() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = pdf_draft(&e, &token).await;
    let docs = json!([
        {"documentId": "1", "name": "Terms", "htmlDefinition": {"source": FORM,
            "headerLabel": "Terms"}},
        {"documentId": "2", "name": "More", "htmlDefinition":
            {"source": "<p>Initial: <ds-signature></ds-signature></p>"}},
    ]);
    let (status, body) = put_documents(&e, &token, id, docs).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for n in 0..2 {
        assert_eq!(item_error(&body, n).0, "", "{body}");
    }
    let stored = e.read_documents(id).await;
    assert_eq!(stored.len(), 2);
    for doc in &stored {
        assert_eq!(doc.file_extension, "pdf");
        assert_eq!(
            doc.source.as_ref().expect("a source").file_extension,
            "html"
        );
        assert!(e.read_content(doc).await.starts_with(b"%PDF-"));
        assert!(doc.reflow.is_some());
    }
    let resolved = reflow_of(&e, id).await.expect("the resolved document");
    let resolved: Value = serde_json::from_slice(&resolved.document).unwrap();
    assert_eq!(resolved["spots"].as_array().unwrap().len(), 2, "{resolved}");

    let tabs = tabs_of(&e, &token, id).await;
    let signs = tabs["signHereTabs"].as_array().unwrap();
    assert_eq!(signs.len(), 2, "one per source: {tabs}");
    assert!(signs.iter().all(|t| t["tabLabel"] != "old"), "{tabs}");
    assert!(signs.iter().any(|t| t["documentId"] == "2"), "{tabs}");
    assert_eq!(tabs["textTabs"][0]["tabLabel"], "city", "{tabs}");
    assert_eq!(tabs["textTabs"][0]["documentId"], "1", "{tabs}");

    // Replacing it with bytes makes it an ordinary document again; its
    // tabs stay where they are.
    let headers = [(axum::http::header::CONTENT_TYPE, "application/pdf")];
    let (status, body) = e.put_binary(&token, id, "1", &headers, pdf(120)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let stored = e.read_documents(id).await;
    let one = stored.iter().find(|d| d.document_id == 1).unwrap();
    assert!(one.source.is_none() && one.reflow.is_none(), "{one:?}");
    let tabs = tabs_of(&e, &token, id).await;
    assert_eq!(tabs["textTabs"][0]["tabLabel"], "city", "{tabs}");
}

/// The `prepared_build` of the envelope's document `document_id`.
async fn prepared_build(e: &Env, id: EnvelopeId, document_id: u32) -> Option<String> {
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
    rows.into_iter()
        .find(|p| p.document_id == document_id)
        .unwrap()
        .prepared_build
}

/// A sender's tab that an HTML source put in its document's place takes
/// along clears the marks of the transformed documents, as the same tab
/// deleted would (the tab may have stood in a form field's place), even
/// when the source places no field of its own.
async fn replaced_tabs_clear_the_transformed_marks() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut form = inline_doc(1, &common::pdf::form_pdf());
    form["transformPdfFields"] = json!("true");
    let mut body = draft(form);
    body["documents"]
        .as_array_mut()
        .unwrap()
        .push(inline_doc(2, &common::pdf::letter_hello()));
    body["recipients"]["signers"][0]["tabs"] = json!({"signHereTabs": [{
        "documentId": "2", "pageNumber": "1", "xPosition": "300", "yPosition": "400",
    }]});
    let id = envelope_id(&create(&e, &token, &body).await);
    assert!(e.run_jobs().await.iter().all(Result::is_ok));
    assert_eq!(
        prepared_build(&e, id, 1).await.as_deref(),
        Some(common::TEST_BUILD)
    );

    let docs = json!([{"documentId": "2", "name": "Plain",
        "htmlDefinition": {"source": "<p>No fields here.</p>"}}]);
    let (status, body) = put_documents(&e, &token, id, docs).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(item_error(&body, 0).0, "", "{body}");
    assert_eq!(tabs_of(&e, &token, id).await["signHereTabs"], json!(null));
    assert_eq!(prepared_build(&e, id, 1).await, None);
}

/// Each document's own refusal is its item's error; the others are
/// written. A busy worker is the call's `503`, and nothing is written.
#[tokio::test]
async fn put_documents_refuses_by_document() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = pdf_draft(&e, &token).await;
    let blobs = e.blob_count();
    let mut with_bytes = inline_doc(4, &pdf(100));
    with_bytes["htmlDefinition"] = json!({"source": HTML});
    let mut ignored = inline_doc(5, &pdf(100));
    ignored["htmlDefinition"] = json!({"source": "document"});
    let docs = json!([
        {"documentId": "2", "htmlDefinition": {"source": "<p>10<sup>2</sup></p>"}},
        {"documentId": "3", "htmlDefinition": {"source": "document"}},
        with_bytes,
        ignored,
        {"documentId": "6", "fileExtension": "docx", "htmlDefinition": {"source": HTML}},
        {"documentId": "7", "htmlDefinition": {"source": HTML, "maxScreenWidth": "0"}},
        // Refused by a tab rule once laid out: its blobs are put by then.
        {"documentId": "8", "htmlDefinition": {"source":
            "<p><input data-ds-type=\"text\" name=\"n\" maxlength=\"lots\"></p>"}},
    ]);
    let (status, body) = put_documents(&e, &token, id, docs).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for (n, named) in [
        (0, "<sup>"),
        (1, "documents[1].htmlDefinition.source"),
        (
            2,
            "documents[2].htmlDefinition.source, documents[2].documentBase64",
        ),
        (
            4,
            "documents[4].htmlDefinition.source, documents[4].fileExtension",
        ),
        (5, "documents[5].htmlDefinition.maxScreenWidth"),
        (
            6,
            "documents[6].htmlDefinition.source field \"n\".maxLength",
        ),
    ] {
        let (code, message) = item_error(&body, n);
        assert_eq!(code, BAD, "{body}");
        assert!(message.contains(named), "{message} should name {named}");
    }
    // `source: "document"` with bytes: the bytes, no reflow.
    assert_eq!(item_error(&body, 3).0, "", "{body}");
    let stored = e.read_documents(id).await;
    let ids: Vec<u32> = stored.iter().map(|d| d.document_id).collect();
    assert_eq!(ids, [1, 5]);
    assert!(stored.iter().all(|d| d.reflow.is_none()));
    assert_eq!(e.blob_count(), blobs + 1);

    *e.renderer.failure.lock().unwrap() = Some(RenderFailure::Busy);
    let docs = json!([{"documentId": "1", "htmlDefinition": {"source": FORM}}]);
    let (status, body) = put_documents(&e, &token, id, docs.clone()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    *e.renderer.failure.lock().unwrap() = Some(RenderFailure::Wall);
    let (status, body) = put_documents(&e, &token, id, docs).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(item_error(&body, 0).0, "UNABLE_TO_LOAD_DOCUMENT", "{body}");
    assert_eq!(e.blob_count(), blobs + 1);
    let tabs = tabs_of(&e, &token, id).await;
    assert_eq!(tabs["signHereTabs"][0]["tabLabel"], "old", "{tabs}");
}

/// A document's name is optional and free text: without one, or with one
/// that can't be a title, the resolved document is `Document <id>`.
#[tokio::test]
async fn a_source_without_a_usable_name() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let long = "n".repeat(300);
    for (name, title) in [
        (None, "Document 1"),
        (Some("  \u{202e}evil  "), "Document 1"),
        (Some(long.as_str()), &long[..200]),
        (Some("  Lease  "), "Lease"),
    ] {
        let mut doc = json!({"documentId": "1", "htmlDefinition": {"source": FORM}});
        if let Some(name) = name {
            doc["name"] = json!(name);
        }
        let id = envelope_id(&create(&e, &token, &draft(doc)).await);
        let stored = reflow_of(&e, id).await.expect("the resolved document");
        let stored: Value = serde_json::from_slice(&stored.document).unwrap();
        assert_eq!(stored["filled"]["title"], title);
    }
}

// ------------------------------------------------- htmlDefinitions (Task 7)

const DEFS: (&str, Method) = ("ResponsiveHtml_GetEnvelopeHtmlDefinitions", Method::GET);
const DOC_DEFS: (&str, Method) = (
    "ResponsiveHtml_GetEnvelopeDocumentHtmlDefinitions",
    Method::GET,
);
const PREVIEW: (&str, Method) = ("ResponsiveHtml_PostResponsiveHtmlPreview", Method::POST);
const DOC_PREVIEW: (&str, Method) = (
    "ResponsiveHtml_PostDocumentResponsiveHtmlPreview",
    Method::POST,
);

/// A draft with an HTML source as document 1 and a PDF as document 2.
async fn mixed_draft(e: &Env, token: &str) -> EnvelopeId {
    let definition = json!({"source": FORM, "maxScreenWidth": 640, "headerLabel": "Read me",
        "removeEmptyTags": "p", "showMobileOptimizedToggle": false});
    let mut body = draft(html_doc(definition));
    body["documents"]
        .as_array_mut()
        .unwrap()
        .push(inline_doc(2, &pdf(100)));
    envelope_id(&create(e, token, &body).await)
}

/// The preview's opening tags for the stored settings of [`mixed_draft`].
const STORED_OPEN: &str = "<section data-max-screen-width=\"640\" \
    data-show-mobile-optimized-toggle=\"false\"><header>Read me</header><h1>Terms</h1><div lang=\"en\">";

async fn html_definitions_answer_the_source_as_sent() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = mixed_draft(&e, &token).await;
    let expected = json!({"htmlDefinitions": [{"documentId": "1", "htmlDefinition": {
        "source": FORM, "maxScreenWidth": "640", "showMobileOptimizedToggle": "false",
        "headerLabel": "Read me", "removeEmptyTags": "p"}}]});
    let got = e
        .on_envelope(DEFS, id, "/html_definitions", &token, None)
        .await;
    assert_eq!(got, (StatusCode::OK, expected.clone()));
    let got = e
        .on_envelope(DOC_DEFS, id, "/documents/1/html_definitions", &token, None)
        .await;
    assert_eq!(got, (StatusCode::OK, expected));
    // A document without a reflowed view, or none at all: `{}`.
    for doc in ["2", "99", "abc"] {
        let rest = format!("/documents/{doc}/html_definitions");
        let got = e.on_envelope(DOC_DEFS, id, &rest, &token, None).await;
        assert_eq!(got, (StatusCode::OK, json!({})), "{doc}");
    }
    // An envelope without one: an empty list.
    let plain = pdf_draft(&e, &token).await;
    let got = e
        .on_envelope(DEFS, plain, "/html_definitions", &token, None)
        .await;
    assert_eq!(got, (StatusCode::OK, json!({"htmlDefinitions": []})));
    // An envelope the caller can't see.
    let other = EnvelopeId::new();
    for (op, rest) in [
        (DEFS, "/html_definitions"),
        (DOC_DEFS, "/documents/1/html_definitions"),
    ] {
        let got = e.on_envelope(op, other, rest, &token, None).await;
        assert_eq!(error_code(&got.1), "ENVELOPE_DOES_NOT_EXIST", "{}", got.1);
    }
}

async fn reads_take_one_snapshot() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = mixed_draft(&e, &token).await;
    let snapshots = || e.faults.snapshots.load(std::sync::atomic::Ordering::SeqCst);
    for (op, rest, body) in [
        (DEFS, "/html_definitions", None),
        (DOC_DEFS, "/documents/1/html_definitions", None),
        (PREVIEW, "/responsive_html_preview", Some(json!({}))),
        (
            DOC_PREVIEW,
            "/documents/1/responsive_html_preview",
            Some(json!({})),
        ),
    ] {
        let before = snapshots();
        let got = e.on_envelope(op, id, rest, &token, body.as_ref()).await;
        assert!(got.0.is_success(), "{rest}: {}", got.1);
        assert!(snapshots() > before, "{rest}");
    }
}

async fn preview(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    doc: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    match doc {
        None => {
            e.on_envelope(PREVIEW, id, "/responsive_html_preview", token, Some(&body))
                .await
        }
        Some(doc) => {
            let rest = format!("/documents/{doc}/responsive_html_preview");
            e.on_envelope(DOC_PREVIEW, id, &rest, token, Some(&body))
                .await
        }
    }
}

fn previews(got: &(StatusCode, Value)) -> Vec<String> {
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
    got.1["htmlDefinitions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_owned())
        .collect()
}

async fn previews_from_the_resolved_document() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = mixed_draft(&e, &token).await;
    let all = previews(&preview(&e, &token, id, None, json!({})).await);
    assert_eq!(all.len(), 2);
    assert!(all[0].starts_with(STORED_OPEN), "{}", all[0]);
    assert!(all[0].ends_with("</div></section>"), "{}", all[0]);
    // The fields are named, never the sender's tags.
    assert!(all[0].contains("data-tab-label=\"city\""), "{}", all[0]);
    assert!(!all[0].contains("<input"), "{}", all[0]);
    assert_eq!(all[1], "", "a document without a reflowed view");
    // The body's settings change this answer only.
    let body = json!({"maxScreenWidth": "320", "showMobileOptimizedToggle": "true",
        "headerLabel": "Other", "removeEmptyTags": " P ", "displayOrder": "3"});
    let changed = previews(&preview(&e, &token, id, Some("1"), body).await);
    assert_eq!(changed.len(), 1);
    assert!(
        changed[0].starts_with(
            "<section data-max-screen-width=\"320\" data-show-mobile-optimized-toggle=\"true\">\
             <header>Other</header><h1>Terms</h1>"
        ),
        "{}",
        changed[0]
    );
    assert_eq!(
        changed[0][changed[0].find("<div").unwrap()..],
        all[0][all[0].find("<div").unwrap()..]
    );
    let again = previews(&preview(&e, &token, id, Some("1"), json!({})).await);
    assert_eq!(again, [all[0].clone()]);
    let pdf_only = previews(&preview(&e, &token, id, Some("2"), json!({})).await);
    assert_eq!(pdf_only, [""]);
}

/// A 1 × 1 GIF: the reader rewrites it as a PNG (spec §3.2).
const GIF: &str = "R0lGODlhAQABAIAAAP///wAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw==";

async fn previews_write_pictures_as_rewritten() {
    use base64::Engine;
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let source = format!(
        "<h1>Terms</h1><p><img src=\"data:image/gif;base64,{GIF}\" alt=\"Logo\" width=\"40\"></p>\
         <p>Sign here: <ds-signature></ds-signature></p>"
    );
    let got = create(&e, &token, &draft(html_doc(json!({"source": source})))).await;
    let id = envelope_id(&got);
    let all = previews(&preview(&e, &token, id, None, json!({})).await);
    assert_eq!(all.len(), 1);
    let open = "<img alt=\"Logo\" width=\"40\" height=\"40\" src=\"data:image/png;base64,";
    let at = all[0].find(open).unwrap_or_else(|| panic!("{}", all[0])) + open.len();
    let data = &all[0][at..at + all[0][at..].find('"').unwrap()];
    assert!(
        !all[0].contains(GIF),
        "the sender's bytes are never answered"
    );
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    // The header's width and height: the picture's own pixels.
    assert_eq!(&bytes[16..24], [0, 0, 0, 1, 0, 0, 0, 1]);
    // The document's own preview answers the same.
    let one = previews(&preview(&e, &token, id, Some("1"), json!({})).await);
    assert_eq!(one, all);
}

#[tokio::test]
async fn previews_refuse_by_name() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = mixed_draft(&e, &token).await;
    for (doc, body, code, field) in [
        (None, json!({"source": "<p>x</p>"}), BAD, "source"),
        (Some("1"), json!({"source": "document"}), BAD, "source"),
        (Some("1"), json!({"documentId": "2"}), BAD, "documentId"),
        (None, json!({"maxScreenWidth": "0"}), BAD, "maxScreenWidth"),
        (None, json!({"headerLabel": "<b>x</b>"}), BAD, "headerLabel"),
        (
            None,
            json!({"removeEmptyTags": "img"}),
            BAD,
            "removeEmptyTags",
        ),
        (
            None,
            json!({"removeEmptyTags": "h1"}),
            NOT_BUILT,
            "removeEmptyTags",
        ),
        (
            Some("1"),
            json!({"displayAnchors": [{"startAnchor": "x"}]}),
            NOT_BUILT,
            "displayAnchors",
        ),
    ] {
        let got = preview(&e, &token, id, doc, body.clone()).await;
        refused(&got, code, field);
    }
    let got = preview(&e, &token, id, Some("99"), json!({})).await;
    assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
    assert_eq!(error_code(&got.1), "DOCUMENT_DOES_NOT_EXIST", "{}", got.1);
    // `removeEmptyTags` the PDF document doesn't have: nothing to change.
    let got = preview(&e, &token, id, Some("2"), json!({"removeEmptyTags": "h1"})).await;
    assert_eq!(previews(&got), [""]);
    // The envelope's preview ignores `documentId`.
    let got = preview(&e, &token, id, None, json!({"documentId": "7"})).await;
    assert_eq!(previews(&got).len(), 2);
    let got = preview(&e, &token, EnvelopeId::new(), None, json!({})).await;
    assert_eq!(error_code(&got.1), "ENVELOPE_DOES_NOT_EXIST", "{}", got.1);
}

/// A document whose reflowed view comes from a template's resolved document
/// (the store's `template` kind, written here by hand) answers the HTML
/// written from it as its source.
#[tokio::test]
async fn a_template_document_answers_generated_html() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = mixed_draft(&e, &token).await;
    let mut row = e.read_documents(id).await.remove(0);
    let stored = reflow_of(&e, id).await.unwrap();
    let pdf = e.read_content(&row).await;
    let meta = e
        .api
        .blobs
        .put(&e.a, "application/pdf", &pdf)
        .await
        .unwrap();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_blob_meta(&meta).await.unwrap();
    row.blob_id = meta.id;
    row.size = meta.size;
    row.sha256 = meta.sha256;
    row.source = None;
    let mut settings = stored.settings.clone();
    settings.kind = signxline_store::ReflowKind::Template;
    row.reflow = Some(signxline_store::DocumentReflow {
        settings,
        document: Some(stored.document.clone()),
    });
    tx.replace_document(
        e.a.id,
        &e.admin_viewer(),
        id,
        &row,
        signxline_store::EnvelopeKind::Envelope,
    )
    .await
    .unwrap()
    .unwrap();
    tx.commit().await.unwrap();

    let got = e
        .on_envelope(DOC_DEFS, id, "/documents/1/html_definitions", &token, None)
        .await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    let definition = &got.1["htmlDefinitions"][0]["htmlDefinition"];
    let source = definition["source"].as_str().unwrap();
    let all = previews(&preview(&e, &token, id, None, json!({})).await);
    assert!(
        source.starts_with("<div lang=\"en\"><h1>Terms</h1>"),
        "{source}"
    );
    assert!(
        all[0].ends_with(&format!("{source}</section>")),
        "{}",
        all[0]
    );
    assert_ne!(source, FORM);
    assert_eq!(definition["maxScreenWidth"], "640");
}

/// PR #124 review, finding 6: a document replaced by an HTML source leaves
/// its old size out of the first check; the laid-out size counts after the
/// read.
#[tokio::test]
async fn put_documents_counts_a_replaced_html_document_once() {
    let e = env_with(signxline_api::ApiConfig {
        document_max_bytes: 1 << 30,
        envelope_max_bytes: 180_000,
        ..signxline_api::ApiConfig::default()
    })
    .await;
    let token = e.token_a(&e.sender_a).await;
    let id = envelope_id(&create(&e, &token, &draft(inline_doc(1, &pdf(150_000)))).await);
    let docs = json!([
        {"documentId": "1", "name": "Terms", "htmlDefinition": {"source": FORM}},
        inline_doc(2, &pdf(50_000)),
    ]);
    let (status, body) = put_documents(&e, &token, id, docs).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let docs = e.read_documents(id).await;
    assert_eq!(docs.len(), 2);
    assert!(
        docs[0].reflow.is_some(),
        "document 1 laid out from its HTML"
    );
    // Still over the limit when the sum after the layout is.
    let docs = json!([inline_doc(3, &pdf(150_000))]);
    let (status, body) = put_documents(&e, &token, id, docs).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
}

/// PR #124 review, finding 7: beside bytes, `source: "document"` or no
/// `source` ignores the whole object, fields of a wrong type included; with
/// an HTML source a wrong type is refused naming the field.
#[tokio::test]
async fn a_definition_for_pages_is_ignored_whole() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let wrong = json!({"showMobileOptimizedToggle": "invalid", "maxScreenWidth": {},
        "headerLabel": 5, "removeEmptyTags": [], "documentId": true});
    for source in [json!("document"), json!("DOCUMENT"), json!(""), Value::Null] {
        let mut definition = wrong.clone();
        if !source.is_null() {
            definition["source"] = source.clone();
        }
        let mut doc = inline_doc(1, &pdf(100));
        doc["htmlDefinition"] = definition.clone();
        let got = create(&e, &token, &draft(doc)).await;
        assert_eq!(got.0, StatusCode::CREATED, "{source}: {}", got.1);
        let id = envelope_id(&got);
        assert!(e.read_documents(id).await[0].reflow.is_none());
        // The same on `PUT …/documents`.
        let mut doc = inline_doc(2, &pdf(100));
        doc["htmlDefinition"] = definition;
        let (status, body) = put_documents(&e, &token, id, json!([doc])).await;
        assert_eq!(status, StatusCode::OK, "{source}: {body}");
    }
    // An HTML source reads the fields with their types.
    let got = create(
        &e,
        &token,
        &draft(html_doc(
            json!({"source": HTML, "showMobileOptimizedToggle": "invalid"}),
        )),
    )
    .await;
    assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
    assert_eq!(error_code(&got.1), "INVALID_REQUEST_BODY", "{}", got.1);
    let message = got.1["message"].as_str().unwrap();
    assert!(
        message.contains("documents[0].htmlDefinition.showMobileOptimizedToggle"),
        "{message}"
    );
    let got = create(&e, &token, &draft(html_doc(json!({"source": 7})))).await;
    assert_eq!(error_code(&got.1), "INVALID_REQUEST_BODY", "{}", got.1);
    assert!(
        got.1["message"]
            .as_str()
            .unwrap()
            .contains("htmlDefinition.source")
    );
}

/// PR #124 review, finding 8: the worker's reply is checked: each field of
/// the read document placed once, with exactly one tab. Otherwise the
/// server's fault, and nothing is stored.
#[tokio::test]
async fn a_reply_without_a_tab_for_each_field_is_refused() {
    use signxline_api::render::HtmlLaid;
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = pdf_draft(&e, &token).await;
    type Tamper = fn(&mut HtmlLaid);
    let tampers: [(&str, Tamper); 7] = [
        ("a tab dropped", |l| {
            l.document.tabs.pop();
        }),
        ("a tab twice", |l| {
            let t = l.document.tabs[0].clone();
            l.document.tabs.push(t);
        }),
        ("a tab of an unknown field", |l| {
            l.document.tabs[0].spot = "elsewhere".into();
        }),
        ("a field not placed", |l| {
            l.rendered.spots.pop();
        }),
        ("a field placed twice", |l| {
            let s = l.rendered.spots[0].clone();
            l.rendered.spots.push(s);
        }),
        ("an extra placed field", |l| {
            let mut s = l.rendered.spots[0].clone();
            s.id = "elsewhere".into();
            l.rendered.spots.push(s);
        }),
        ("a placed field the document lacks", |l| {
            l.rendered.spots[0].id = "elsewhere".into();
        }),
    ];
    for (what, tamper) in tampers {
        *e.renderer.html_tamper.lock().unwrap() = Some(tamper);
        let count = e.envelope_count().await;
        let got = create(&e, &token, &draft(html_doc(json!({"source": FORM})))).await;
        assert_eq!(
            got.0,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{what}: {}",
            got.1
        );
        assert_eq!(e.envelope_count().await, count, "{what}");
        let docs = json!([{"documentId": "2", "htmlDefinition": {"source": FORM}}]);
        let (status, body) = put_documents(&e, &token, id, docs).await;
        assert!(
            status == StatusCode::INTERNAL_SERVER_ERROR
                || (status == StatusCode::OK && body.to_string().contains("errorDetails")),
            "{what}: {status} {body}"
        );
        assert_eq!(e.read_documents(id).await.len(), 1, "{what}");
    }
    // The untouched reply is stored.
    *e.renderer.html_tamper.lock().unwrap() = None;
    let got = create(&e, &token, &draft(html_doc(json!({"source": FORM})))).await;
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
}

/// The documents each signer of `id` has a sign-here field on, by name.
async fn signs_by_name(
    e: &Env,
    token: &str,
    id: EnvelopeId,
) -> std::collections::BTreeMap<String, Vec<String>> {
    let (status, body) = e
        .on_envelope(
            ("Recipients_GetRecipients", Method::GET),
            id,
            "/recipients",
            token,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut out = std::collections::BTreeMap::new();
    for s in body["signers"].as_array().unwrap() {
        let rid = s["recipientId"].as_str().unwrap();
        let (status, tabs) = e
            .on_envelope(
                ("Recipients_GetRecipientTabs", Method::GET),
                id,
                &format!("/recipients/{rid}/tabs"),
                token,
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{tabs}");
        let docs = tabs["signHereTabs"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| t["documentId"].as_str().unwrap().to_owned())
            .collect();
        out.insert(s["name"].as_str().unwrap().to_owned(), docs);
    }
    out
}

/// PR #124 review, finding 1: in `compositeTemplates`, an HTML source's
/// tags name the recipients of its own item, by the item's IDs and roles,
/// though the items' recipients get new IDs.
#[tokio::test]
async fn a_composite_source_names_its_own_items_recipients() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let item = |n: u32, tag: &str| {
        let mut signer = person(1, 1);
        signer["name"] = json!(format!("Person {n}"));
        signer["email"] = json!(format!("person{n}@example.test"));
        signer["roleName"] = json!("Signer");
        json!({
            "document": {"documentId": "1", "name": format!("Doc {n}"),
                "htmlDefinition": {"source": format!("<p>Sign {tag}</p>")}},
            "inlineTemplates": [{"sequence": "1", "recipients": {"signers": [signer]}}],
        })
    };
    for tag in [
        "<ds-signature data-ds-recipient-id=\"1\"></ds-signature>",
        "<ds-signature data-ds-role=\"Signer\"></ds-signature>",
        "<ds-signature></ds-signature>",
    ] {
        let body = json!({
            "emailSubject": "Composite",
            "status": "created",
            "compositeTemplates": [item(1, tag), item(2, tag)],
        });
        let got = create(&e, &token, &body).await;
        assert_eq!(got.0, StatusCode::CREATED, "{tag}: {}", got.1);
        let id = envelope_id(&got);
        let signs = signs_by_name(&e, &token, id).await;
        assert_eq!(signs["Person 1"], vec!["1".to_owned()], "{tag}: {signs:?}");
        assert_eq!(signs["Person 2"], vec!["2".to_owned()], "{tag}: {signs:?}");
    }
    // An ID the item doesn't have is refused, though the envelope has it.
    let mut second = item(
        2,
        "<ds-signature data-ds-recipient-id=\"2\"></ds-signature>",
    );
    second["inlineTemplates"][0]["recipients"]["signers"][0]["recipientId"] = json!("1");
    let body = json!({
        "emailSubject": "Composite",
        "status": "created",
        "compositeTemplates": [item(1, "<ds-signature></ds-signature>"), second],
    });
    let got = create(&e, &token, &body).await;
    assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
    // An ID the item gave two recipients names neither.
    let mut both = item(
        1,
        "<ds-signature data-ds-recipient-id=\"1\"></ds-signature>",
    );
    let mut cc = person(1, 1);
    cc["name"] = json!("Copy");
    cc["email"] = json!("copy@example.test");
    cc["roleName"] = json!("Copy");
    both["inlineTemplates"][0]["recipients"]["carbonCopies"] = json!([cc]);
    let body = json!({
        "emailSubject": "Composite",
        "status": "created",
        "compositeTemplates": [both],
    });
    let got = create(&e, &token, &body).await;
    assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
    assert!(
        got.1["message"].as_str().unwrap().contains("recipientId"),
        "{}",
        got.1
    );
}

/// The recipient IDs of the spots of `document`'s resolved document, and
/// the role names the document shows for them.
async fn spot_roles(e: &Env, id: EnvelopeId, document: u32) -> Vec<(String, String)> {
    let stored = reflow_of_document(e, id, document)
        .await
        .expect("the resolved document");
    let stored: Value = serde_json::from_slice(&stored.document).unwrap();
    let roles = stored["filled"]["roles"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    stored["spots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            let rid = s["recipientId"].as_str().unwrap().to_owned();
            let name = roles
                .iter()
                .find(|r| r["id"] == rid.as_str())
                .map(|r| r["name"].as_str().unwrap().to_owned())
                .unwrap_or_default();
            (rid, name)
        })
        .collect()
}

/// PR #124 review 2, finding 2: a marker's tab carries the envelope's
/// recipient ID once the items' recipients are renumbered, so it is looked
/// up by that ID, not by the item's.
async fn a_composite_marker_keeps_its_own_signer() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let signer = |n: u32, id: u32, role: &str| {
        let mut s = person(id, 1);
        s["name"] = json!(format!("Person {n}"));
        s["email"] = json!(format!("person{n}@example.test"));
        s["roleName"] = json!(role);
        s
    };
    let item = |n: u32, signers: Vec<Value>| {
        json!({
            "document": {"documentId": "1", "name": format!("Doc {n}"),
                "htmlDefinition": {"source": "<p>Sign {{\"tabLabel\": \"here\"}}</p>"}},
            "inlineTemplates": [{"sequence": "1", "recipients": {"signers": signers}}],
        })
    };
    let here = || json!({"signHereTabs": [{"documentId": "1", "tabLabel": "here"}]});
    let with_tab = |mut s: Value| {
        s["tabs"] = here();
        s
    };
    // Two items, each with its own signer "1": one alone was accepted, both
    // were refused.
    let body = json!({
        "emailSubject": "Composite",
        "status": "created",
        "compositeTemplates": [
            item(1, vec![with_tab(signer(1, 1, "Signer"))]),
            item(2, vec![with_tab(signer(2, 1, "Signer"))]),
        ],
    });
    let got = create(&e, &token, &body).await;
    let id = envelope_id(&got);
    let signs = signs_by_name(&e, &token, id).await;
    assert_eq!(signs["Person 1"], vec!["1".to_owned()], "{signs:?}");
    assert_eq!(signs["Person 2"], vec!["2".to_owned()], "{signs:?}");
    assert_eq!(
        spot_roles(&e, id, 2).await,
        vec![("2".into(), "Signer".into())]
    );
    // The second item's IDs swap: its "2" is Person 1 (the envelope's 1)
    // and its "1" is Person 3 (the envelope's 2). The marker is Person 3's,
    // and so is its spot, with Person 3's role.
    let body = json!({
        "emailSubject": "Composite",
        "status": "created",
        "compositeTemplates": [
            item(1, vec![with_tab(signer(1, 1, "Buyer"))]),
            item(2, vec![with_tab(signer(3, 1, "Witness")), signer(1, 2, "Buyer")]),
        ],
    });
    let got = create(&e, &token, &body).await;
    let id = envelope_id(&got);
    let signs = signs_by_name(&e, &token, id).await;
    assert_eq!(signs["Person 1"], vec!["1".to_owned()], "{signs:?}");
    assert_eq!(signs["Person 3"], vec!["2".to_owned()], "{signs:?}");
    assert_eq!(
        spot_roles(&e, id, 2).await,
        vec![("2".into(), "Witness".into())]
    );
}

/// PR #124 review 2, finding 3: a tag's role is matched against the role
/// its item gave, also when another item gave the same person another role.
async fn a_composite_source_names_the_role_its_item_gave() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let item = |n: u32, role: &str, tag_role: &str| {
        let mut signer = person(1, 1);
        signer["roleName"] = json!(role);
        json!({
            "document": {"documentId": "1", "name": format!("Doc {n}"),
                "htmlDefinition": {"source": format!(
                    "<p>Sign <ds-signature data-ds-role=\"{tag_role}\"></ds-signature></p>")}},
            "inlineTemplates": [{"sequence": "1", "recipients": {"signers": [signer]}}],
        })
    };
    let body = json!({
        "emailSubject": "Composite",
        "status": "created",
        "compositeTemplates": [item(1, "Buyer", "Buyer"), item(2, "Tenant", "Tenant")],
    });
    let got = create(&e, &token, &body).await;
    let id = envelope_id(&got);
    let signs = signs_by_name(&e, &token, id).await;
    assert_eq!(
        signs["Person 1"],
        vec!["1".to_owned(), "2".to_owned()],
        "{signs:?}"
    );
    assert_eq!(
        spot_roles(&e, id, 1).await,
        vec![("1".into(), "Buyer".into())]
    );
    assert_eq!(
        spot_roles(&e, id, 2).await,
        vec![("1".into(), "Tenant".into())]
    );
    // The envelope's role for the person is the first item's, but the
    // second item never gave it.
    let body = json!({
        "emailSubject": "Composite",
        "status": "created",
        "compositeTemplates": [item(1, "Buyer", "Buyer"), item(2, "Tenant", "Buyer")],
    });
    let got = create(&e, &token, &body).await;
    assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
    assert!(
        got.1["message"].as_str().unwrap().contains("roleName"),
        "{}",
        got.1
    );
    // Nor when the second item gave the person no role at all.
    let mut second = item(2, "Tenant", "Buyer");
    second["inlineTemplates"][0]["recipients"]["signers"][0]
        .as_object_mut()
        .unwrap()
        .remove("roleName");
    let body = json!({
        "emailSubject": "Composite",
        "status": "created",
        "compositeTemplates": [item(1, "Buyer", "Buyer"), second],
    });
    let got = create(&e, &token, &body).await;
    assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
    assert!(
        got.1["message"].as_str().unwrap().contains("roleName"),
        "{}",
        got.1
    );
}

/// A form built like example 038's `order_form.html` (node, pinned
/// commit): a table of four columns whose quantity cells hold number fields
/// without a width, a total over three merged columns, and the anchors of
/// the formula tabs in white text.
fn order_form() -> String {
    let row = |item: &str, n: u8, each: u32| {
        format!(
            "<tr><td style=\"padding: 9px 8px 0;border-bottom: 1px solid #667;\">{item}</td>\
             <td style=\"padding: 9px 8px 0;\"><span style=\"color:black;\">\
             <input data-ds-type=\"number\" name=\"l{n}q\"/></span></td>\
             <td>${each}</td><td>$<span style=\"color:white;\">/l{n}e/</span></td></tr>"
        )
    };
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"UTF-8\"></head>\
         <body style=\"font-family:sans-serif;margin:2em;line-height:1.5;\">\
         <h1 style=\"color: darkblue;margin-bottom: 0;\">Order form</h1><h4>Ordered by Ada</h4>\
         <table style=\"text-align:left;border-spacing:2px;\" summary=\"Order\">\
         <thead style=\"vertical-align: middle;\"><tr><th scope=\"col\">Item</th>\
         <th scope=\"col\">Quantity</th><th scope=\"col\">Each</th>\
         <th scope=\"col\" style=\"padding: 9px 50px 0;\">Extended</th></tr></thead>\
         <tbody>{}{}<tr><td colspan=\"3\" \n style=\"font-weight: bold;text-align: right;\">Total:</td>\
         <td style=\"font-weight: bold;\">$<span style=\"color:white;\">/l3t/</span></td></tr>\
         </tbody></table>\
         <h3 style=\"margin-top:3em;\">Agreed: <ds-signature data-ds-role=\"Signer\"/></h3>\
         </body></html>",
        row("Harmonica", 1, 5),
        row("Xylophone", 2, 150)
    )
}

/// #116, spec §8: example 038's form reads, merged cells and all, and
/// the example's request stops only at its formula tabs (#127).
#[tokio::test]
async fn example_038_stops_only_at_its_formulas() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut signer = person(1, 1);
    signer["roleName"] = json!("Signer");
    let mut body = json!({"status": "created",
        "documents": [{"documentId": "1", "name": "doc1.html",
            "htmlDefinition": {"source": order_form()}}],
        "recipients": {"signers": [signer], "carbonCopies": [person(2, 2)]}});
    let id = envelope_id(&create(&e, &token, &body).await);
    let tabs = tabs_of(&e, &token, id).await;
    let numbers = tabs["numberTabs"].as_array().expect("number tabs");
    assert_eq!(numbers.len(), 2, "{tabs}");
    for t in numbers {
        // A cell of a four-column table is narrower than a field's usual
        // 120 points: the field takes the cell's width.
        let width: u32 = t["width"].as_str().unwrap().parse().unwrap();
        assert!((24..120).contains(&width), "{t}");
    }
    body["recipients"]["signers"][0]["tabs"] = json!({"formulaTabs": [{
        "anchorString": "/l1e/", "anchorUnits": "pixels", "anchorXOffset": "105",
        "tabLabel": "l1e", "formula": "[l1q] * 5", "roundDecimalPlaces": "0",
        "required": "true", "locked": "true",
    }]});
    refused(&create(&e, &token, &body).await, NOT_BUILT, "formulaTabs");
}

/// #116 API round: each field of a `listTabs`, `noteTabs` and
/// `radioGroupTabs` item (and of its radios) that a marker places is
/// answered as the same item on a PDF: the tab rules judge both. The only
/// differences are the ones D-0246 names: the layout gives the page, place
/// and height (so a value there isn't read), and a width must fit a line.
/// The fields that name the marker's item aren't changed here.
#[tokio::test]
async fn marker_items_are_judged_as_json_items() {
    const LIST: &[(&str, u8)] = &[
        ("agreementAttribute", b'S'),
        ("agreementAttributeLocked", b'S'),
        ("anchorAllowWhiteSpaceInCharacters", b'S'),
        ("anchorCaseSensitive", b'S'),
        ("anchorHorizontalAlignment", b'S'),
        ("anchorIgnoreIfNotPresent", b'S'),
        ("anchorMatchWholeWord", b'S'),
        ("anchorString", b'S'),
        ("anchorTabProcessorVersion", b'S'),
        ("anchorTabScope", b'S'),
        ("anchorUnits", b'S'),
        ("anchorXOffset", b'S'),
        ("anchorYOffset", b'S'),
        ("bold", b'S'),
        ("caption", b'S'),
        ("conditionalParentLabel", b'S'),
        ("conditionalParentValue", b'S'),
        ("connectedObjectDetails", b'O'),
        ("customTabId", b'S'),
        ("documentId", b'S'),
        ("errorDetails", b'O'),
        ("extensionData", b'O'),
        ("font", b'S'),
        ("fontColor", b'S'),
        ("fontSize", b'S'),
        ("formOrder", b'S'),
        ("formPageLabel", b'S'),
        ("formPageNumber", b'S'),
        ("height", b'S'),
        ("italic", b'S'),
        ("listItems", b'A'),
        ("listSelectedValue", b'S'),
        ("localePolicy", b'O'),
        ("locked", b'S'),
        ("mergeField", b'O'),
        ("mergeFieldXml", b'S'),
        ("originalValue", b'S'),
        ("pageNumber", b'S'),
        ("recipientId", b'S'),
        ("recipientIdGuid", b'S'),
        ("requireAll", b'S'),
        ("requireInitialOnSharedChange", b'S'),
        ("required", b'S'),
        ("senderRequired", b'S'),
        ("shareToRecipients", b'S'),
        ("shared", b'S'),
        ("smartContractInformation", b'O'),
        ("source", b'S'),
        ("status", b'S'),
        ("tabFullyQualifiedPath", b'S'),
        ("tabGroupLabels", b'A'),
        ("tabId", b'S'),
        ("tabOrder", b'S'),
        ("tabType", b'S'),
        ("templateLocked", b'S'),
        ("templateRequired", b'S'),
        ("tooltip", b'S'),
        ("underline", b'S'),
        ("warningDetails", b'O'),
        ("width", b'S'),
        ("xPosition", b'S'),
        ("yPosition", b'S'),
    ];
    const NOTE: &[(&str, u8)] = &[
        ("agreementAttribute", b'S'),
        ("agreementAttributeLocked", b'S'),
        ("anchorAllowWhiteSpaceInCharacters", b'S'),
        ("anchorCaseSensitive", b'S'),
        ("anchorHorizontalAlignment", b'S'),
        ("anchorIgnoreIfNotPresent", b'S'),
        ("anchorMatchWholeWord", b'S'),
        ("anchorString", b'S'),
        ("anchorTabProcessorVersion", b'S'),
        ("anchorTabScope", b'S'),
        ("anchorUnits", b'S'),
        ("anchorXOffset", b'S'),
        ("anchorYOffset", b'S'),
        ("bold", b'S'),
        ("caption", b'S'),
        ("conditionalParentLabel", b'S'),
        ("conditionalParentValue", b'S'),
        ("connectedObjectDetails", b'O'),
        ("customTabId", b'S'),
        ("documentId", b'S'),
        ("errorDetails", b'O'),
        ("extensionData", b'O'),
        ("font", b'S'),
        ("fontColor", b'S'),
        ("fontSize", b'S'),
        ("formOrder", b'S'),
        ("formPageLabel", b'S'),
        ("formPageNumber", b'S'),
        ("height", b'S'),
        ("italic", b'S'),
        ("localePolicy", b'O'),
        ("mergeField", b'O'),
        ("mergeFieldXml", b'S'),
        ("name", b'S'),
        ("pageNumber", b'S'),
        ("recipientId", b'S'),
        ("recipientIdGuid", b'S'),
        ("shared", b'S'),
        ("smartContractInformation", b'O'),
        ("source", b'S'),
        ("status", b'S'),
        ("tabFullyQualifiedPath", b'S'),
        ("tabGroupLabels", b'A'),
        ("tabId", b'S'),
        ("tabOrder", b'S'),
        ("tabType", b'S'),
        ("templateLocked", b'S'),
        ("templateRequired", b'S'),
        ("tooltip", b'S'),
        ("underline", b'S'),
        ("warningDetails", b'O'),
        ("width", b'S'),
        ("xPosition", b'S'),
        ("yPosition", b'S'),
    ];
    const GROUP: &[(&str, u8)] = &[
        ("conditionalParentLabel", b'S'),
        ("conditionalParentValue", b'S'),
        ("documentId", b'S'),
        ("originalValue", b'S'),
        ("radios", b'A'),
        ("recipientId", b'S'),
        ("recipientIdGuid", b'S'),
        ("requireAll", b'S'),
        ("requireInitialOnSharedChange", b'S'),
        ("shareToRecipients", b'S'),
        ("shared", b'S'),
        ("source", b'S'),
        ("tabType", b'S'),
        ("templateLocked", b'S'),
        ("templateRequired", b'S'),
        ("tooltip", b'S'),
    ];
    const RADIO: &[(&str, u8)] = &[
        ("anchorAllowWhiteSpaceInCharacters", b'S'),
        ("anchorCaseSensitive", b'S'),
        ("anchorHorizontalAlignment", b'S'),
        ("anchorIgnoreIfNotPresent", b'S'),
        ("anchorMatchWholeWord", b'S'),
        ("anchorString", b'S'),
        ("anchorTabProcessorVersion", b'S'),
        ("anchorTabScope", b'S'),
        ("anchorUnits", b'S'),
        ("anchorXOffset", b'S'),
        ("anchorYOffset", b'S'),
        ("bold", b'S'),
        ("caption", b'S'),
        ("connectedObjectDetails", b'O'),
        ("errorDetails", b'O'),
        ("extensionData", b'O'),
        ("font", b'S'),
        ("fontColor", b'S'),
        ("fontSize", b'S'),
        ("italic", b'S'),
        ("locked", b'S'),
        ("mergeFieldXml", b'S'),
        ("pageNumber", b'S'),
        ("required", b'S'),
        ("selected", b'S'),
        ("status", b'S'),
        ("tabFullyQualifiedPath", b'S'),
        ("tabId", b'S'),
        ("tabOrder", b'S'),
        ("underline", b'S'),
        ("xPosition", b'S'),
        ("yPosition", b'S'),
    ];
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let source = "<p>{{\"tabLabel\": \"L\"}}</p><p>{{\"tabLabel\": \"N\"}}</p>\
        <p>{{\"groupName\": \"G\", \"value\": \"A\"}}</p>";
    // The items; on the PDF each has a place, as a marker gives it one.
    let tabs = |placed: bool| {
        let at = |mut v: Value| {
            if placed {
                v["pageNumber"] = json!("1");
                v["xPosition"] = json!("10");
                v["yPosition"] = json!("10");
            }
            v
        };
        json!({
            "listTabs": [at(json!({"documentId": "1", "tabLabel": "L",
                "listItems": [{"text": "a", "value": "a"}]}))],
            "noteTabs": [at(json!({"documentId": "1", "tabLabel": "N", "value": "hi"}))],
            "radioGroupTabs": [{"documentId": "1", "groupName": "G",
                "radios": [at(json!({"value": "A"}))]}],
        })
    };
    let answer = async |html: bool, tabs: Value| {
        let mut body = if html {
            draft(html_doc(json!({"source": source})))
        } else {
            draft(inline_doc(1, &pdf(2000)))
        };
        body["recipients"]["signers"][0]["tabs"] = tabs;
        let got = create(&e, &token, &body).await;
        (got.0, error_code(&got.1).to_owned())
    };
    assert_eq!(answer(true, tabs(false)).await.0, StatusCode::CREATED);
    assert_eq!(answer(false, tabs(true)).await.0, StatusCode::CREATED);
    let layout_gives = ["pageNumber", "xPosition", "yPosition", "height"];
    let mut differ = Vec::new();
    for (group, radio, fields) in [
        ("listTabs", false, LIST),
        ("noteTabs", false, NOTE),
        ("radioGroupTabs", false, GROUP),
        ("radioGroupTabs", true, RADIO),
    ] {
        for (field, kind) in fields {
            let values = match kind {
                b'O' => vec![json!({})],
                b'A' => vec![json!([])],
                _ => vec![json!("true"), json!("1"), json!("x")],
            };
            for v in values {
                let mut got = Vec::new();
                for html in [true, false] {
                    let mut t = tabs(!html);
                    let item = if radio {
                        &mut t[group][0]["radios"][0]
                    } else {
                        &mut t[group][0]
                    };
                    item[*field] = v.clone();
                    got.push(answer(html, t).await);
                }
                if got[0] == got[1] {
                    continue;
                }
                let (html, pdf) = (&got[0], &got[1]);
                let placed_by_layout =
                    layout_gives.contains(field) && html.0 == StatusCode::CREATED && pdf.1 == BAD;
                let too_narrow =
                    *field == "width" && v == "1" && html.1 == BAD && pdf.0 == StatusCode::CREATED;
                if !placed_by_layout && !too_narrow {
                    differ.push(format!(
                        "{group} radio={radio} {field}={v}: html {html:?}, pdf {pdf:?}"
                    ));
                }
            }
        }
    }
    assert!(differ.is_empty(), "{differ:#?}");
}
