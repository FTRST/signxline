//! A document's reflowed view on the signing API (Plan 2.4, Task 8).
mod common;
use common::rest::{on_both_databases, on_postgres};

on_both_databases! {
    the_tree_holds_the_signers_fields,
    an_added_field_shows_pages,
    a_moved_field_shows_pages,
    a_hidden_document_has_no_tree,
    a_template_copy_keeps_its_tree,
    a_left_out_role_shows_as_text,
    composite_signers_see_their_own_fields,
    sized_fields_keep_their_tree,
    notes_show_to_their_own_signer,
    radios_are_one_field_of_their_group,
    pictures_are_fetched_by_their_number,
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
    let token = s.invitation().await;
    fields_step_at(s, &token).await
}

async fn fields_step_at(s: &Signing, token: &str) -> Browser {
    let b = s.enter("link", token).await;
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

/// A template whose document is [`SOURCE`], for the roles `Buyer`
/// (recipient 1) and `Witness` (recipient 2).
async fn template(s: &Signing) -> String {
    let made = s
        .rest(
            Method::POST,
            "/templates",
            &json!({
                "name": "Terms",
                "emailSubject": "Terms",
                "documents": [{"documentId": "1", "name": "Terms",
                    "htmlDefinition": {"source": SOURCE, "headerLabel": "Read me"}}],
                "recipients": {"signers": [
                    {"recipientId": "1", "roleName": "Buyer", "routingOrder": "1"},
                    {"recipientId": "2", "roleName": "Witness", "routingOrder": "2"},
                ]},
            }),
        )
        .await;
    made["templateId"].as_str().unwrap().to_owned()
}

/// The IDs of the fields `b` has on `doc`, as `content` carries them.
async fn own_fields(s: &Signing, b: &Browser, doc: u64) -> Vec<String> {
    let content = call(s, b, "/content").await;
    assert_eq!(content.status, StatusCode::OK, "{content:?}");
    let mut own: Vec<String> = content.body["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["places"][0]["document"] == doc)
        .map(|f| f["id"].as_str().unwrap().to_owned())
        .collect();
    own.sort();
    own
}

/// The field IDs and the other recipients' spots of `b`'s tree of `doc`.
async fn tree_of(s: &Signing, b: &Browser, doc: u64) -> (Value, Vec<String>, Vec<Value>) {
    let got = call(s, b, &format!("/documents/{doc}/reflow")).await;
    assert_eq!(got.status, StatusCode::OK, "{got:?}");
    let blocks = got.body["reflow"]["blocks"].clone();
    let mut fields = vec![];
    nodes(&blocks, "field", &mut fields);
    let mut ids: Vec<String> = fields
        .iter()
        .map(|f| f["field"].as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    let mut others = vec![];
    nodes(&blocks, "other", &mut others);
    let others = others.into_iter().cloned().collect();
    (blocks, ids, others)
}

/// The maintainer's test of §7: a template's HTML document, an envelope made
/// from it through the API, and the signer's reflowed view.
async fn a_template_copy_keeps_its_tree() {
    let s = signing().await;
    let t = template(&s).await;
    let made = s
        .rest(
            Method::POST,
            "/envelopes",
            &json!({
                "status": "sent",
                "templateId": t,
                "templateRoles": [
                    {"roleName": "Buyer", "name": "Bea", "email": "bea@example.test"},
                    {"roleName": "Witness", "name": "Wim", "email": "wim@example.test"},
                ],
            }),
        )
        .await;
    let id = made["envelopeId"].as_str().unwrap().to_owned();
    let b = fields_step(&s).await;
    let own = own_fields(&s, &b, 1).await;
    assert_eq!(own.len(), 2);
    let (_, ids, others) = tree_of(&s, &b, 1).await;
    assert_eq!(ids, own);
    assert_eq!(others, vec![json!({"other": "sign"})]);
    // The copy's definition is written from its own resolved document.
    let defs = s
        .rest(
            Method::GET,
            &format!("/envelopes/{id}/html_definitions"),
            &Value::Null,
        )
        .await;
    let def = &defs["htmlDefinitions"][0];
    assert_eq!(def["documentId"], "1", "{defs}");
    assert_eq!(def["htmlDefinition"]["headerLabel"], "Read me", "{defs}");
    let source = def["htmlDefinition"]["source"].as_str().unwrap();
    assert!(source.contains("Terms"), "{source}");
    // A template changed afterwards changes nothing the signer sees.
    s.rest(
        Method::PUT,
        &format!("/templates/{t}/documents"),
        &json!({"documents": [{"documentId": "1", "name": "Terms", "htmlDefinition": {
            "source": "<p>Other: <ds-signature data-ds-recipient-id=\"1\"></ds-signature></p>"}}]}),
    )
    .await;
    let (_, again, others) = tree_of(&s, &b, 1).await;
    assert_eq!(again, own);
    assert_eq!(others, vec![json!({"other": "sign"})]);
}

/// A role left out of the copy: its spot is plain text, the rest reflows.
async fn a_left_out_role_shows_as_text() {
    let s = signing().await;
    let t = template(&s).await;
    s.rest(
        Method::POST,
        "/envelopes",
        &json!({
            "status": "sent",
            "templateId": t,
            "templateRoles": [{"roleName": "Buyer", "name": "Bea", "email": "bea@example.test"}],
        }),
    )
    .await;
    let b = fields_step(&s).await;
    let own = own_fields(&s, &b, 1).await;
    assert_eq!(own.len(), 2);
    let (blocks, ids, others) = tree_of(&s, &b, 1).await;
    assert_eq!(ids, own);
    assert!(others.is_empty(), "{blocks}");
    let witness = &blocks[3]["content"];
    assert_eq!(
        witness,
        &json!([{"text": "Witness: "}, {"text": ""}]),
        "{blocks}"
    );
}

/// Two composite items from one template, each signer `recipientId` 1:
/// the copy gives them new IDs, and each signer's tree holds only their own
/// fields (spec §12.1, item 3).
async fn composite_signers_see_their_own_fields() {
    let s = signing().await;
    let made = s
        .rest(
            Method::POST,
            "/templates",
            &json!({
                "name": "One",
                "emailSubject": "One",
                "documents": [{"documentId": "1", "name": "One", "htmlDefinition": {"source":
                    "<p>Sign: <ds-signature data-ds-recipient-id=\"1\"></ds-signature></p>\
                     <p>City: <input data-ds-type=\"text\" name=\"city\" data-ds-recipient-id=\"1\"></p>"}}],
                "recipients": {"signers": [
                    {"recipientId": "1", "roleName": "Buyer", "routingOrder": "1"},
                ]},
            }),
        )
        .await;
    let t = made["templateId"].as_str().unwrap();
    let item = |n: &str, name: &str| {
        json!({
            "compositeTemplateId": n,
            "serverTemplates": [{"sequence": "1", "templateId": t}],
            "inlineTemplates": [{"sequence": "2", "recipients": {"signers": [{
                "recipientId": "1", "roleName": "Buyer", "routingOrder": "1",
                "name": name, "email": format!("{}@example.test", name.to_lowercase()),
            }]}}],
        })
    };
    s.rest(
        Method::POST,
        "/envelopes",
        &json!({"status": "sent", "compositeTemplates": [item("1", "Bea"), item("2", "Cy")]}),
    )
    .await;
    let mails = s.mails().await;
    assert_eq!(mails.len(), 2);
    let mut seen = vec![];
    for mail in &mails {
        let b = fields_step_at(&s, &common::token_in(mail)).await;
        let mut mine = vec![];
        let mut theirs = vec![];
        for doc in [1, 2] {
            let own = own_fields(&s, &b, doc).await;
            let (_, ids, others) = tree_of(&s, &b, doc).await;
            assert_eq!(ids, own, "{} on {doc}", mail.to);
            if own.is_empty() {
                theirs = others;
            } else {
                assert!(others.is_empty(), "{} on {doc}: {others:?}", mail.to);
                mine.push(doc);
            }
        }
        // One document is the signer's, the other the other signer's.
        assert_eq!(mine.len(), 1, "{}", mail.to);
        assert_eq!(
            theirs,
            vec![json!({"other": "sign"}), json!({"other": "text"})]
        );
        seen.push(mine[0]);
    }
    seen.sort();
    assert_eq!(seen, [1, 2]);
}

/// A size the source or a marker's tab names gives way to the layout's, so
/// each tab sits on its spot and the tree still opens; a tag's text field
/// is required unless it says otherwise (spec §4, D-0246).
async fn sized_fields_keep_their_tree() {
    let s = signing().await;
    let source = "<p>Sign: <ds-signature data-ds-recipient-id=\"1\"></ds-signature></p>\
<p>City: <input data-ds-type=\"text\" name=\"city\" width=\"200\" data-ds-recipient-id=\"1\"></p>\
<p>Note: <input data-ds-type=\"text\" name=\"note\" required=\"false\" data-ds-recipient-id=\"1\"></p>\
<p>Street: {{\"tabLabel\": \"street\"}}</p><p>Initials: {{\"tabLabel\": \"ini\"}}</p>\
<p>Agree: {{\"tabLabel\": \"agree\"}}</p>";
    let mut one = signer(1, 1);
    one["tabs"] = json!({
        "textTabs": [{"documentId": "1", "tabLabel": "street", "width": "100",
            "height": "30", "fontSize": "size14"}],
        "initialHereTabs": [{"documentId": "1", "tabLabel": "ini", "scaleValue": "1.5"}],
        "checkboxTabs": [{"documentId": "1", "tabLabel": "agree", "width": "30"}],
    });
    let id = draft_with(
        &s,
        json!({
            "documents": [{"documentId": "1", "name": "Terms",
                "htmlDefinition": {"source": source}}],
            "recipients": {"signers": [one]},
        }),
    )
    .await;
    let tabs = s
        .rest(
            Method::GET,
            &format!("/envelopes/{id}/recipients/1/tabs"),
            &json!({}),
        )
        .await;
    let text = |label: &str| {
        tabs["textTabs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["tabLabel"] == label)
            .unwrap_or_else(|| panic!("{label}: {tabs}"))
            .clone()
    };
    assert_eq!(text("city")["width"], "200", "{tabs}");
    assert_eq!(text("city")["required"], "true", "{tabs}");
    assert_eq!(text("note")["required"], "false", "{tabs}");
    assert_eq!(text("street")["width"], "100", "{tabs}");
    send(&s, id).await;
    let b = fields_step(&s).await;
    let content = call(&s, &b, "/content").await;
    let own = content.body["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["places"][0]["document"] == 1)
        .count();
    assert_eq!(own, 6, "{}", content.body);
    let got = call(&s, &b, "/documents/1/reflow").await;
    assert_eq!(got.status, StatusCode::OK, "{got:?}");
    let mut fields = Vec::new();
    nodes(&got.body["reflow"]["blocks"], "field", &mut fields);
    assert_eq!(fields.len(), 6, "{}", got.body);
}

/// A note of an HTML source (#116): a read-only field of its own signer,
/// whose text is its value; another signer's note says only what it is.
async fn notes_show_to_their_own_signer() {
    let s = signing().await;
    let source = "<p>Sign: <ds-signature data-ds-recipient-id=\"1\"></ds-signature></p>\
<p>Terms: <span data-ds-type=\"note\" name=\"terms\" data-ds-recipient-id=\"1\">Pay in\n 30 days</span></p>\
<p>Also: {{\"tabLabel\": \"also\"}}</p>\
<p>Theirs: <span data-ds-type=\"note\" name=\"theirs\" data-ds-recipient-id=\"2\">Secret</span></p>\
<p>Witness: <ds-signature data-ds-recipient-id=\"2\"></ds-signature></p>";
    let mut one = signer(1, 1);
    one["tabs"] = json!({
        "noteTabs": [{"documentId": "1", "tabLabel": "also", "value": "Sent as JSON"}],
    });
    let id = draft_with(
        &s,
        json!({
            "documents": [{"documentId": "1", "name": "Terms",
                "htmlDefinition": {"source": source}}],
            "recipients": {"signers": [one, signer(2, 2)]},
        }),
    )
    .await;
    let tabs = s
        .rest(
            Method::GET,
            &format!("/envelopes/{id}/recipients/1/tabs"),
            &json!({}),
        )
        .await;
    let notes: Vec<(&str, &str)> = tabs["noteTabs"]
        .as_array()
        .unwrap_or_else(|| panic!("{tabs}"))
        .iter()
        .map(|t| {
            (
                t["tabLabel"].as_str().unwrap(),
                t["value"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        notes,
        [("terms", "Pay in 30 days"), ("also", "Sent as JSON")],
        "{tabs}"
    );
    send(&s, id).await;
    let b = fields_step(&s).await;
    let content = call(&s, &b, "/content").await;
    let own = content.body["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["places"][0]["document"] == 1)
        .count();
    assert_eq!(own, 3, "{}", content.body);
    let got = call(&s, &b, "/documents/1/reflow").await;
    assert_eq!(got.status, StatusCode::OK, "{got:?}");
    let blocks = &got.body["reflow"]["blocks"];
    let mut fields = Vec::new();
    nodes(blocks, "field", &mut fields);
    assert_eq!(fields.len(), 3, "{}", got.body);
    let mut others = Vec::new();
    nodes(blocks, "other", &mut others);
    assert_eq!(
        others,
        vec![&json!({"other": "note"}), &json!({"other": "sign"})],
        "{}",
        got.body
    );
    // The other signer's note text is nowhere in the signer's tree.
    assert!(!got.body.to_string().contains("Secret"), "{}", got.body);
}

/// Radios of an HTML source (#116): the radios of one name are one
/// `radioGroupTabs` item; in the signer's tree each radio is its group's
/// field with the radio as the option, and another signer's radios say only
/// what they are.
async fn radios_are_one_field_of_their_group() {
    let s = signing().await;
    let radio = |group: &str, value: &str, holder: u32, more: &str| {
        format!(
            "<input type=\"radio\" data-ds-type=\"radioGroup\" name=\"{group}\" value=\"{value}\" data-ds-recipient-id=\"{holder}\" {more}>"
        )
    };
    let source = format!(
        "<p>Sign: <ds-signature data-ds-recipient-id=\"1\"></ds-signature></p>\
<p>{} by card</p><p>{} by bank</p>\
<p>{} {}</p>\
<p>Witness: <ds-signature data-ds-recipient-id=\"2\"></ds-signature></p>",
        radio("pay", "Card", 1, "checked"),
        radio("pay", "Bank", 1, ""),
        radio("vote", "Yes", 2, ""),
        radio("vote", "No", 2, ""),
    );
    let id = draft_with(
        &s,
        json!({
            "documents": [{"documentId": "1", "name": "Terms",
                "htmlDefinition": {"source": source}}],
        }),
    )
    .await;
    let tabs = s
        .rest(
            Method::GET,
            &format!("/envelopes/{id}/recipients/1/tabs"),
            &json!({}),
        )
        .await;
    let groups = tabs["radioGroupTabs"]
        .as_array()
        .unwrap_or_else(|| panic!("{tabs}"));
    assert_eq!(groups.len(), 1, "{tabs}");
    assert_eq!(groups[0]["groupName"], "pay", "{tabs}");
    let radios: Vec<(&str, &str, &str)> = groups[0]["radios"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["value"].as_str().unwrap(),
                r["selected"].as_str().unwrap(),
                r["yPosition"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        radios.iter().map(|r| (r.0, r.1)).collect::<Vec<_>>(),
        [("Card", "true"), ("Bank", "false")],
        "{tabs}"
    );
    // Each radio stands in its own line.
    assert_ne!(radios[0].2, radios[1].2, "{tabs}");
    send(&s, id).await;
    let b = fields_step(&s).await;
    let content = call(&s, &b, "/content").await;
    let group = content.body["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["kind"] == "radioGroup")
        .unwrap_or_else(|| panic!("{}", content.body))
        .clone();
    let options: Vec<Value> = group["places"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["option"].clone())
        .collect();
    assert_eq!(options.len(), 2, "{}", content.body);
    let got = call(&s, &b, "/documents/1/reflow").await;
    assert_eq!(got.status, StatusCode::OK, "{got:?}");
    let blocks = &got.body["reflow"]["blocks"];
    let mut fields = Vec::new();
    nodes(blocks, "field", &mut fields);
    let radios: Vec<&Value> = fields
        .iter()
        .filter(|f| f["field"] == group["id"])
        .copied()
        .collect();
    assert_eq!(
        radios
            .iter()
            .map(|f| f["option"].clone())
            .collect::<Vec<_>>(),
        options,
        "{}",
        got.body
    );
    let mut others = Vec::new();
    nodes(blocks, "other", &mut others);
    assert_eq!(
        others,
        vec![
            &json!({"other": "radio"}),
            &json!({"other": "radio"}),
            &json!({"other": "sign"})
        ],
        "{}",
        got.body
    );
}

/// A `data:` URL of a `w` × `h` PNG.
fn png_url(w: u32, h: u32) -> String {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, w, h);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    let mut w8 = e.write_header().unwrap();
    w8.write_image_data(&vec![7; (w * h * 3) as usize]).unwrap();
    w8.finish().unwrap();
    format!("data:image/png;base64,{}", STANDARD.encode(out))
}

/// GET `path` of the session, answered as bytes.
async fn raw(s: &Signing, b: &Browser, path: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let req = axum::http::Request::builder()
        .uri(format!("/signing/api/sessions/{}{path}", b.id))
        .header(axum::http::header::USER_AGENT, "Test browser")
        .header(axum::http::header::HOST, common::HOST)
        .header(axum::http::header::COOKIE, &b.cookie)
        .body(axum::body::Body::empty())
        .unwrap();
    let got = s.request_raw(req).await;
    let (status, headers) = (got.status(), got.headers().clone());
    let bytes = axum::body::to_bytes(got.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, headers, bytes.to_vec())
}

/// Pictures of an HTML source (#116, spec §3.3): the tree numbers them, and
/// the signing app fetches each by its number, as the bytes the worker wrote
/// again with a fixed content type, with the same access as the tree.
async fn pictures_are_fetched_by_their_number() {
    let s = signing().await;
    let source = format!(
        "<p>Sign: <ds-signature data-ds-recipient-id=\"1\"></ds-signature></p>\
<p><img src=\"{}\" alt=\"Logo\"></p><ul><li><img src=\"{}\" width=\"6\"></li></ul>\
<p>Witness: <ds-signature data-ds-recipient-id=\"2\"></ds-signature></p>",
        png_url(3, 2),
        png_url(5, 4)
    );
    let id = draft_with(
        &s,
        json!({"documents": [{"documentId": "1", "name": "Terms",
            "htmlDefinition": {"source": source}}]}),
    )
    .await;
    send(&s, id).await;
    let token = s.invitation().await;
    let early = s.enter("link", &token).await;
    let before = call(&s, &early, "/documents/1/reflow/images/0").await;
    assert_eq!(before.error(), "wrong_step", "{before:?}");
    let b = fields_step_at(&s, &token).await;
    let got = call(&s, &b, "/documents/1/reflow").await;
    assert_eq!(got.status, StatusCode::OK, "{got:?}");
    let mut images = Vec::new();
    nodes(&got.body["reflow"]["blocks"], "ref", &mut images);
    assert_eq!(
        images,
        vec![
            &json!({"type": "image", "ref": 0, "width": 3, "height": 2, "alt": "Logo"}),
            &json!({"type": "image", "ref": 1, "width": 6, "height": 5, "alt": ""}),
        ],
        "{}",
        got.body
    );
    // The tree holds no picture bytes: they come from the route.
    assert!(!got.body.to_string().contains("base64"), "{}", got.body);
    for (n, width) in [(0, 3), (1, 5)] {
        let (status, headers, bytes) =
            raw(&s, &b, &format!("/documents/1/reflow/images/{n}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["content-type"], "image/png");
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert_eq!(headers["content-disposition"], "inline");
        assert_eq!(headers["cache-control"], "private, no-store");
        let info = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        assert_eq!(info.info().width, width);
    }
    for path in [
        "/documents/1/reflow/images/2",
        "/documents/2/reflow/images/0",
        "/documents/9/reflow/images/0",
    ] {
        let (status, _, _) = raw(&s, &b, path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
}
