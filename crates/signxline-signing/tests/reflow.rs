//! A document's reflowed view on the signing API (Plan 2.4, Task 8).
mod common;
use common::rest::{on_both_databases, on_postgres};

on_both_databases! {
    the_tree_holds_the_signers_fields,
    an_added_field_shows_pages,
    a_moved_field_shows_pages,
    a_hidden_document_has_no_tree,
}

use axum::http::{Method, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::{Answer, Browser, Signing, signer, signing};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;

const SOURCE: &str = "<html lang=\"de\"><h1>Terms</h1>\
<p>Sign: <ds-signature data-ds-recipient-id=\"1\"></ds-signature></p>\
<p>City: <input data-ds-type=\"text\" name=\"city\" data-ds-recipient-id=\"1\"></p>\
<p>Witness: <ds-signature data-ds-recipient-id=\"2\"></ds-signature></p>";

async fn call(s: &Signing, b: &Browser, path: &str) -> Answer {
    s.page(
        Method::GET,
        &format!("/signing/api/sessions/{}{path}", b.id),
        Some(&b.cookie),
        None,
    )
    .await
}

/// A draft: document 1 from HTML, document 2 a PDF; signer 1 first, signer
/// 2 after.
async fn draft(s: &Signing) -> EnvelopeId {
    draft_with(s, json!({})).await
}

/// [`draft`] with the fields of `extra` added to the create.
async fn draft_with(s: &Signing, extra: Value) -> EnvelopeId {
    let pdf = common::rest::pdf::pdf(&[common::rest::pdf::Page::empty([0., 0., 612., 792.])]);
    let mut body = json!({
        "status": "created",
        "emailSubject": "Terms",
        "documents": [
            {"documentId": "1", "name": "Terms", "htmlDefinition": {
                "source": SOURCE, "maxScreenWidth": "600",
                "showMobileOptimizedToggle": "false", "headerLabel": "Read me"}},
            {"documentId": "2", "name": "annex.pdf", "documentBase64": STANDARD.encode(pdf)},
        ],
        "recipients": {"signers": [signer(1, 1), signer(2, 2)]},
    });
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    let made = s.rest(Method::POST, "/envelopes", &body).await;
    made["envelopeId"].as_str().unwrap().parse().unwrap()
}

async fn send(s: &Signing, id: EnvelopeId) {
    s.rest(
        Method::PUT,
        &format!("/envelopes/{id}"),
        &json!({"status": "sent"}),
    )
    .await;
}

async fn sent(s: &Signing) -> EnvelopeId {
    let id = draft(s).await;
    send(s, id).await;
    id
}

async fn fields_step(s: &Signing) -> Browser {
    let b = s.enter("link", &s.invitation().await).await;
    let early = call(s, &b, "/documents/1/reflow").await;
    assert_eq!(early.error(), "wrong_step", "{early:?}");
    let went = s
        .page(
            Method::POST,
            &format!("/signing/api/sessions/{}/continue", b.id),
            Some(&b.cookie),
            Some(&json!({})),
        )
        .await;
    assert_eq!(went.body["step"], "fields", "{went:?}");
    b
}

/// Every inline node of `blocks` that has `key`.
fn nodes<'a>(v: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    match v {
        Value::Array(a) => a.iter().for_each(|x| nodes(x, key, out)),
        Value::Object(o) => {
            if o.contains_key(key) {
                out.push(v);
            }
            o.values().for_each(|x| nodes(x, key, out));
        }
        _ => {}
    }
}

async fn the_tree_holds_the_signers_fields() {
    let s = signing().await;
    sent(&s).await;
    let b = fields_step(&s).await;
    let content = call(&s, &b, "/content").await;
    assert_eq!(content.status, StatusCode::OK, "{content:?}");
    let docs = content.body["documents"].as_array().unwrap();
    assert_eq!(
        docs[0]["reflow"],
        json!({"maxScreenWidth": 600, "toggle": false, "headerLabel": "Read me"})
    );
    assert!(docs[1].get("reflow").is_none(), "{}", docs[1]);
    // The signer's own fields on document 1, as `fields` carries them.
    let mut own: Vec<&str> = content.body["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["places"][0]["document"] == 1)
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    own.sort();
    assert_eq!(own.len(), 2, "{}", content.body);

    let got = call(&s, &b, "/documents/1/reflow").await;
    assert_eq!(got.status, StatusCode::OK, "{got:?}");
    let reflow = &got.body["reflow"];
    assert_eq!(reflow["maxScreenWidth"], 600);
    assert_eq!(reflow["toggle"], false);
    assert_eq!(reflow["headerLabel"], "Read me");
    assert_eq!(reflow["language"], "de");
    assert_eq!(
        reflow["blocks"][0],
        json!({"type": "heading", "level": 1, "content": [{"text": "Terms"}]})
    );
    let mut fields = vec![];
    nodes(&reflow["blocks"], "field", &mut fields);
    let mut ids: Vec<&str> = fields
        .iter()
        .map(|f| f["field"].as_str().unwrap())
        .collect();
    ids.sort();
    assert_eq!(ids, own);
    // Signer 2's spot: what it is, and nothing of theirs.
    let mut others = vec![];
    nodes(&reflow["blocks"], "other", &mut others);
    assert_eq!(others, vec![&json!({"other": "sign"})]);

    // A PDF document and a document the envelope lacks have no tree.
    for doc in ["2", "9"] {
        let none = call(&s, &b, &format!("/documents/{doc}/reflow")).await;
        assert_eq!(none.status, StatusCode::NOT_FOUND, "{doc}: {none:?}");
    }
}

/// The text tab of recipient 1 on document 1.
async fn city_tab(s: &Signing, id: EnvelopeId) -> Value {
    let tabs = s
        .rest(
            Method::GET,
            &format!("/envelopes/{id}/recipients/1/tabs"),
            &Value::Null,
        )
        .await;
    tabs["textTabs"][0].clone()
}

/// A field added beside the spots: the reflow would miss it. Tabs change
/// before the signer opens the envelope; a delivered signer's are fixed.
async fn an_added_field_shows_pages() {
    let s = signing().await;
    let id = draft(&s).await;
    let path = format!("/envelopes/{id}/recipients/1/tabs");
    let added = s
        .rest(
            Method::POST,
            &path,
            &json!({"textTabs": [{"documentId": "1", "pageNumber": "1",
                "xPosition": "300", "yPosition": "500", "tabLabel": "extra"}]}),
        )
        .await;
    assert!(added["textTabs"][0]["tabId"].is_string(), "{added}");
    send(&s, id).await;
    let b = fields_step(&s).await;
    let got = call(&s, &b, "/documents/1/reflow").await;
    assert_eq!(got.status, StatusCode::NOT_FOUND, "{got:?}");
    // The pages still show, with the added field.
    let content = call(&s, &b, "/content").await.body;
    assert_eq!(content["fields"].as_array().unwrap().len(), 3, "{content}");
}

/// A field moved away from its spot.
async fn a_moved_field_shows_pages() {
    let s = signing().await;
    let id = draft(&s).await;
    let path = format!("/envelopes/{id}/recipients/1/tabs");
    let city = city_tab(&s, id).await;
    let x: i64 = city["xPosition"].as_str().unwrap().parse().unwrap();
    let moved = s
        .rest(
            Method::PUT,
            &path,
            &json!({"textTabs": [{"tabId": city["tabId"], "xPosition": (x + 40).to_string()}]}),
        )
        .await;
    assert!(
        moved["textTabs"][0].get("errorDetails").is_none(),
        "{moved}"
    );
    send(&s, id).await;
    let b = fields_step(&s).await;
    let got = call(&s, &b, "/documents/1/reflow").await;
    assert_eq!(got.status, StatusCode::NOT_FOUND, "{got:?}");
}

/// A document hidden from the signer: neither its pages nor its tree.
async fn a_hidden_document_has_no_tree() {
    let s = signing().await;
    let id = draft_with(&s, json!({"enforceSignerVisibility": "true"})).await;
    let path = format!("/envelopes/{id}");
    // Document 3 holds only signer 2's field, and signer 1 can't see it.
    s.rest(
        Method::PUT,
        &format!("{path}/documents"),
        &json!({"documents": [{"documentId": "3", "name": "Witness", "htmlDefinition": {
            "source": "<p>Witness: <ds-signature data-ds-recipient-id=\"2\"></ds-signature></p>"}}]}),
    )
    .await;
    s.rest(
        Method::PUT,
        &format!("{path}/recipients/1/document_visibility"),
        &json!({"DocumentVisibility": [{"DocumentId": 3, "VISIBLE": false}]}),
    )
    .await;
    send(&s, id).await;
    let b = fields_step(&s).await;
    let content = call(&s, &b, "/content").await.body;
    let ids: Vec<&Value> = content["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| &d["id"])
        .collect();
    assert_eq!(ids, [&json!(1), &json!(2)], "{content}");
    let got = call(&s, &b, "/documents/3/reflow").await;
    assert_eq!(got.status, StatusCode::NOT_FOUND, "{got:?}");
    assert_eq!(
        call(&s, &b, "/documents/1/reflow").await.status,
        StatusCode::OK
    );
}
