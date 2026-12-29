//! Tab intake (Plan 1.4b Task 9b; spec §4, §5, §11.2; D-0005, D-0006): the
//! refused tab lists and fields, who may hold tabs, fixed tabs
//! and `pending` anchor sources on a draft, radio groups, `PUT …/recipients`
//! leaving held tabs alone, `applyAnchorTabs`, and the ignored `tooltip` of a
//! radio group. Sends with tabs are Task 9c's (`tests/prepare.rs`).

mod common;

use axum::http::{Method, StatusCode};
use common::{Env, account_path, assert_code, env, error_code, inline_doc, item_code, pdf, person};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use signxline_core::envelope::EnvelopeStatus;
use signxline_core::tabs::{REFUSED_TAB_FIELDS, REFUSED_TAB_LISTS, TabType};
use signxline_store::{AnchorSourceRow, SourceState, TabFilter, TabKind, TabOrigin, TabRow};

const NOT_BUILT: &str = "NOT_IMPLEMENTED_IN_THIS_RELEASE";
const BAD: &str = "INVALID_REQUEST_PARAMETER";
/// A value only the test sends, so that finding it means it leaked.
const MARKER: &str = "MARKER-1b7a-9b";

// ----------------------------------------------------------------- helpers

fn op_create() -> (&'static str, Method) {
    ("Envelopes_PostEnvelopes", Method::POST)
}

fn op_post_recipients() -> (&'static str, Method) {
    ("Recipients_PostRecipients", Method::POST)
}

fn op_put_recipients() -> (&'static str, Method) {
    ("Recipients_PutRecipients", Method::PUT)
}

fn op_put_documents() -> (&'static str, Method) {
    ("Documents_PutDocuments", Method::PUT)
}

/// `POST /envelopes` with `definition`.
async fn create(e: &Env, token: &str, definition: &Value) -> (StatusCode, Value) {
    let (op, method) = op_create();
    let path = account_path(e.a.id, "/envelopes");
    let (status, _, body) = e
        .call(op, method, &path, Some(token), Some(definition))
        .await;
    (status, body)
}

/// The envelope ID of a `201` answer.
fn created_id(got: &(StatusCode, Value)) -> EnvelopeId {
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
    got.1["envelopeId"].as_str().unwrap().parse().unwrap()
}

/// A definition with documents 1 and 2 and signer 1 holding `tabs`.
fn with_tabs(status: &str, tabs: Value) -> Value {
    let mut signer = person(1, 1);
    signer["tabs"] = tabs;
    json!({
        "status": status,
        "documents": [inline_doc(1, &pdf(100)), inline_doc(2, &pdf(100))],
        "recipients": {"signers": [signer]},
    })
}

/// A fixed tab on page 1 of document 1.
fn fixed(x: u32) -> Value {
    json!({"documentId": "1", "pageNumber": "1", "xPosition": x.to_string(), "yPosition": "20"})
}

/// A radio group on `doc` named `name`, with two fixed radios, none
/// selected.
fn group(doc: &str, name: &str) -> Value {
    json!({"documentId": doc, "groupName": name, "radios": [
        {"pageNumber": "1", "xPosition": "10", "yPosition": "10", "value": "a"},
        {"pageNumber": "1", "xPosition": "40", "yPosition": "10", "value": "b"},
    ]})
}

/// `400`, this code, and a message naming `name`.
fn assert_names(got: &(StatusCode, Value), code: &str, name: &str) {
    assert_code(got, code);
    let message = got.1["message"].as_str().unwrap_or("");
    assert!(message.contains(name), "{name}: {}", got.1);
}

/// The envelope's tabs and anchor sources, read from the real store.
async fn tabs_of(e: &Env, id: EnvelopeId) -> (Vec<TabRow>, Vec<AnchorSourceRow>) {
    let viewer = e.admin_viewer();
    let mut tx = e.store.begin().await.unwrap();
    let tabs = tx
        .tabs(
            e.a.id,
            &viewer,
            id,
            signxline_store::EnvelopeKind::Envelope,
            &TabFilter::default(),
        )
        .await
        .unwrap();
    let sources = tx
        .anchor_sources(e.a.id, &viewer, id, signxline_store::EnvelopeKind::Envelope)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    (tabs, sources)
}

/// A draft whose signer 1 holds one fixed `textTabs` tab at x 10 and the
/// radio group (`g`, document 1) of [`group`].
async fn draft_with_group(e: &Env, token: &str) -> EnvelopeId {
    let tabs = json!({"textTabs": [fixed(10)], "radioGroupTabs": [group("1", "g")]});
    created_id(&create(e, token, &with_tabs("created", tabs)).await)
}

/// The envelope's recipient IDs, in ascending order.
async fn recipient_ids(e: &Env, id: EnvelopeId) -> Vec<u32> {
    let mut ids: Vec<u32> = e
        .read_recipients(id)
        .await
        .iter()
        .map(|r| r.recipient_id)
        .collect();
    ids.sort_unstable();
    ids
}

/// The envelope's document IDs, as stored.
async fn document_ids(e: &Env, id: EnvelopeId) -> Vec<u32> {
    e.read_documents(id)
        .await
        .iter()
        .map(|d| d.document_id)
        .collect()
}

/// The response of a multi-recipient answer: the item codes of `list`.
fn codes<'a>(body: &'a Value, list: &str) -> Vec<&'a str> {
    body[list]
        .as_array()
        .unwrap()
        .iter()
        .map(item_code)
        .collect()
}

// ------------------------------------------------------------------- tests

#[tokio::test]
async fn refused_tab_lists_and_fields_name_themselves() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for list in REFUSED_TAB_LISTS {
        let got = create(&e, &token, &with_tabs("created", json!({ list: [{}] }))).await;
        assert_names(&got, NOT_BUILT, list);
    }
    for field in REFUSED_TAB_FIELDS {
        let mut tab = fixed(10);
        tab[field] = if field == "stampType" {
            json!("stamp")
        } else {
            json!(true)
        };
        let got = create(
            &e,
            &token,
            &with_tabs("created", json!({"signHereTabs": [tab]})),
        )
        .await;
        assert_names(&got, NOT_BUILT, field);
    }
    assert_eq!(e.envelope_count().await, 0);

    // Empty lists, `false` and `stampType` `signature` ask for nothing.
    let mut empty = serde_json::Map::new();
    for list in REFUSED_TAB_LISTS {
        empty.insert(list.to_owned(), json!([]));
    }
    created_id(&create(&e, &token, &with_tabs("created", Value::Object(empty))).await);
    let mut tab = fixed(10);
    for field in REFUSED_TAB_FIELDS {
        tab[field] = if field == "stampType" {
            json!("signature")
        } else {
            json!(false)
        };
    }
    let id = created_id(
        &create(
            &e,
            &token,
            &with_tabs("created", json!({"signHereTabs": [tab]})),
        )
        .await,
    );
    assert_eq!(tabs_of(&e, id).await.0.len(), 1);
}

#[tokio::test]
async fn document_tabs_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut doc = inline_doc(1, &pdf(100));
    doc["tabs"] = json!({"textTabs": [fixed(10)]});
    let definition = json!({"documents": [doc], "recipients": {"signers": [person(1, 1)]}});
    assert_names(&create(&e, &token, &definition).await, NOT_BUILT, "tabs");
    assert_eq!(e.envelope_count().await, 0);

    let mut doc = inline_doc(1, &pdf(100));
    doc["tabs"] = json!({"textTabs": []});
    let definition = json!({"documents": [doc], "recipients": {"signers": [person(1, 1)]}});
    created_id(&create(&e, &token, &definition).await);
}

#[tokio::test]
async fn carbon_copy_tabs_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut copy = person(2, 1);
    copy["tabs"] = json!({"textTabs": [fixed(10)]});
    let definition = json!({
        "documents": [inline_doc(1, &pdf(100))],
        "recipients": {"signers": [person(1, 1)], "carbonCopies": [copy]},
    });
    let got = create(&e, &token, &definition).await;
    assert_names(&got, BAD, "recipients.carbonCopies[0].tabs");
    assert_eq!(e.envelope_count().await, 0);

    // On `POST …/recipients` the carbon copy fails, the signer is added.
    let mut copy = person(2, 1);
    copy["tabs"] = json!({"textTabs": [fixed(10)]});
    let id = created_id(&create(&e, &token, &with_tabs("created", json!({}))).await);
    let body = json!({"carbonCopies": [copy], "signers": [person(3, 1)]});
    let (status, got) = e
        .on_envelope(op_post_recipients(), id, "/recipients", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(codes(&got, "carbonCopies"), vec![BAD]);
    assert_eq!(codes(&got, "signers"), vec![""]);
    assert_eq!(recipient_ids(&e, id).await, vec![1, 3]);

    // Empty tabs on a carbon copy ask for nothing.
    let mut copy = person(2, 1);
    copy["tabs"] = json!({"textTabs": []});
    let definition = json!({
        "documents": [inline_doc(1, &pdf(100))],
        "recipients": {"signers": [person(1, 1)], "carbonCopies": [copy]},
    });
    created_id(&create(&e, &token, &definition).await);
}

#[tokio::test]
async fn certified_delivery_tabs_ignored() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut delivery = person(2, 1);
    delivery["tabs"] = json!({"textTabs": [fixed(10)], "zipTabs": [{}], "x": 1});
    let definition = json!({
        "documents": [inline_doc(1, &pdf(100))],
        "recipients": {"signers": [person(1, 1)], "certifiedDeliveries": [delivery]},
    });
    let id = created_id(&create(&e, &token, &definition).await);
    let (tabs, sources) = tabs_of(&e, id).await;
    assert!(tabs.is_empty() && sources.is_empty());
    assert_eq!(e.read_recipients(id).await.len(), 2);
}

#[tokio::test]
async fn tabs_on_draft_stored_pending() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let tabs = json!({
        "textTabs": [fixed(10)],
        "signHereTabs": [{"anchorString": "/sn1/", "anchorXOffset": "5"}],
    });
    let id = created_id(&create(&e, &token, &with_tabs("created", tabs)).await);
    let (tabs, sources) = tabs_of(&e, id).await;
    assert_eq!(tabs.len(), 1, "{tabs:?}");
    let tab = &tabs[0];
    assert_eq!(tab.tab_type, TabKind::Tab(TabType::Text));
    assert_eq!(tab.origin, TabOrigin::Fixed);
    assert_eq!(tab.recipient_id, 1);
    assert_eq!(tab.document_id, Some(1));
    let position = tab.position.unwrap();
    assert_eq!((position.page, position.x, position.y), (1, 10, 20));
    assert_eq!(sources.len(), 1, "{sources:?}");
    let source = &sources[0];
    assert_eq!(source.state, SourceState::Pending);
    assert_eq!(source.recipient_id, 1);
    assert_eq!(source.tab_type, TabKind::Tab(TabType::SignHere));
    assert_eq!(source.anchor.text, "/sn1/");
    assert_eq!(source.anchor.only_document, None);
    // Intake asks the render worker for nothing.
    assert!(e.renderer.requests().is_empty());
    // The envelope is still the draft 1.3 makes: one `create` event.
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Created);
    assert_eq!(e.audit_records(id).await.len(), 1);
}

#[tokio::test]
async fn document_prep_stored_per_document() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut doc2 = inline_doc(2, &pdf(100));
    doc2["transformPdfFields"] = json!("true");
    doc2["assignTabsToRecipientId"] = json!(1);
    let definition = json!({
        "documents": [inline_doc(1, &pdf(100)), doc2],
        "recipients": {"signers": [person(1, 1)]},
    });
    let id = created_id(&create(&e, &token, &definition).await);
    let viewer = e.admin_viewer();
    let mut tx = e.store.begin().await.unwrap();
    let preps = tx
        .document_preps(e.a.id, &viewer, id, signxline_store::EnvelopeKind::Envelope)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let got: Vec<_> = preps
        .iter()
        .map(|p| {
            (
                p.document_id,
                p.transform_pdf_fields,
                p.assign_tabs_to_recipient_id,
            )
        })
        .collect();
    assert_eq!(got, vec![(1, false, None), (2, true, Some(1))]);
    assert!(e.read_envelope(id).await.transform_pdf_fields);

    // A malformed ID names its path.
    let mut doc = inline_doc(1, &pdf(100));
    doc["assignTabsToRecipientId"] = json!("x");
    let definition = json!({"documents": [doc], "recipients": {"signers": [person(1, 1)]}});
    let got = create(&e, &token, &definition).await;
    assert_names(&got, BAD, "documents[0].assignTabsToRecipientId");
    assert_eq!(e.envelope_count().await, 1);
}

#[tokio::test]
async fn radio_group_rules_on_create() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    // Twice (`g`, document 1) for one recipient: the create's error.
    let tabs = json!({"radioGroupTabs": [group("1", "g"), group("1", "g")]});
    let got = create(&e, &token, &with_tabs("created", tabs)).await;
    assert_names(&got, BAD, "radioGroupTabs[1]");
    assert_eq!(e.envelope_count().await, 0);

    // `g` on documents 1 and 2: both stored, each radio on its group's
    // document.
    let tabs = json!({"radioGroupTabs": [group("1", "g"), group("2", "g")]});
    let id = created_id(&create(&e, &token, &with_tabs("created", tabs)).await);
    let (tabs, _) = tabs_of(&e, id).await;
    let groups: Vec<&TabRow> = tabs
        .iter()
        .filter(|t| t.tab_type == TabKind::Tab(TabType::RadioGroup))
        .collect();
    assert_eq!(groups.len(), 2);
    for g in &groups {
        assert!(g.position.is_none());
        let radios: Vec<&TabRow> = tabs
            .iter()
            .filter(|t| t.parent_tab_id == Some(g.tab_id))
            .collect();
        assert_eq!(radios.len(), 2);
        assert!(radios.iter().all(|r| r.document_id == g.document_id));
    }

    // A group without radios refuses the whole create.
    let tabs = json!({"textTabs": [fixed(10)], "radioGroupTabs": [
        {"documentId": "1", "groupName": "h", "radios": []},
    ]});
    let got = create(&e, &token, &with_tabs("created", tabs)).await;
    assert_names(&got, BAD, "radioGroupTabs[0].radios");
    // A group without a `documentId` names its path.
    let mut no_document = group("1", "h");
    no_document.as_object_mut().unwrap().remove("documentId");
    let tabs = json!({"radioGroupTabs": [no_document]});
    let got = create(&e, &token, &with_tabs("created", tabs)).await;
    assert_names(&got, BAD, "radioGroupTabs[0].documentId");
    assert_eq!(e.envelope_count().await, 1);

    // On a draft holding (`g`, "1") for recipient 1.
    let id = draft_with_group(&e, &token).await;
    let before = tabs_of(&e, id).await;
    let mut two = person(2, 1);
    two["tabs"] = json!({"radioGroupTabs": [group("1", "g"), group("1", "g")]});
    let mut three = person(3, 1);
    three["tabs"] = json!({"radioGroupTabs": [group("1", "g")]});
    let body = json!({"signers": [two, three]});
    let (status, got) = e
        .on_envelope(op_post_recipients(), id, "/recipients", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(codes(&got, "signers"), vec![BAD, ""]);
    let message = got["signers"][0]["errorDetails"]["message"]
        .as_str()
        .unwrap();
    assert!(message.contains("radioGroupTabs[1]"), "{message}");
    assert_eq!(recipient_ids(&e, id).await, vec![1, 3]);
    let after = tabs_of(&e, id).await;
    // Signer 3's group and its two radios, nothing of signer 2.
    assert_eq!(after.0.len(), before.0.len() + 3);
    assert!(after.0.iter().all(|t| t.recipient_id != 2));

    // `PUT` adding to recipient 1 another (`g`, "1") whose radios carry no
    // `tabId`s: that item fails, nothing is stored.
    let before = tabs_of(&e, id).await;
    let records = e.audit_records(id).await.len();
    let mut one = person(1, 1);
    one["name"] = json!("Renamed");
    one["tabs"] = json!({"radioGroupTabs": [group("1", "g")]});
    let body = json!({"signers": [one]});
    let (status, got) = e
        .on_envelope(op_put_recipients(), id, "/recipients", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "recipientUpdateResults"), vec![BAD]);
    assert_eq!(tabs_of(&e, id).await, before);
    assert_eq!(e.audit_records(id).await.len(), records);
    let renamed = e.read_recipients(id).await;
    assert_eq!(renamed[0].name, "Person 1");
}

/// Plan reading 6, and the store gaps of review point 6 closed by the API.
#[tokio::test]
async fn put_recipients_leaves_held_tabs() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft_with_group(&e, &token).await;
    let (tabs, sources) = tabs_of(&e, id).await;
    assert!(sources.is_empty());
    assert_eq!(tabs.len(), 4, "{tabs:?}");
    let text = tabs
        .iter()
        .find(|t| t.tab_type == TabKind::Tab(TabType::Text))
        .unwrap();
    let held_group = tabs
        .iter()
        .find(|t| t.tab_type == TabKind::Tab(TabType::RadioGroup))
        .unwrap();
    let radios: Vec<String> = tabs
        .iter()
        .filter(|t| t.parent_tab_id == Some(held_group.tab_id))
        .map(|t| t.tab_id.to_string())
        .collect();
    assert_eq!(radios.len(), 2);

    let mut text_echo = fixed(10);
    text_echo["tabId"] = json!(text.tab_id.to_string());
    let mut group_echo = group("1", "g");
    group_echo["radios"][0]["tabId"] = json!(radios[0]);
    group_echo["radios"][1]["tabId"] = json!(radios[1]);
    let echo = |text_tabs: Value| {
        let mut one = person(1, 1);
        one["name"] = json!("New name");
        one["tabs"] = json!({"textTabs": text_tabs, "radioGroupTabs": [group_echo.clone()]});
        json!({"signers": [one]})
    };

    // The held tabs come back: the name changes, the tabs do not.
    let body = echo(json!([text_echo.clone()]));
    let (status, got) = e
        .on_envelope(op_put_recipients(), id, "/recipients", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "recipientUpdateResults"), vec![""]);
    assert_eq!(e.read_recipients(id).await[0].name, "New name");
    assert_eq!(tabs_of(&e, id).await, (tabs.clone(), Vec::new()));

    // The same IDs sent back upper-cased are held too: nothing is added.
    let upper = |v: &Value| json!(v.as_str().unwrap().to_ascii_uppercase());
    let mut text_upper = text_echo.clone();
    text_upper["tabId"] = upper(&text_echo["tabId"]);
    let mut one = person(1, 1);
    one["name"] = json!("New name");
    let mut group_upper = group_echo.clone();
    for r in 0..2 {
        group_upper["radios"][r]["tabId"] = upper(&group_echo["radios"][r]["tabId"]);
    }
    one["tabs"] = json!({"textTabs": [text_upper], "radioGroupTabs": [group_upper]});
    let body = json!({"signers": [one]});
    let (status, got) = e
        .on_envelope(op_put_recipients(), id, "/recipients", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "recipientUpdateResults"), vec![""]);
    assert_eq!(tabs_of(&e, id).await, (tabs.clone(), Vec::new()));
    let records = e.audit_records(id).await.len();

    // One more tab without a `tabId`: exactly that one is added.
    let body = echo(json!([text_echo, fixed(70)]));
    let (status, got) = e
        .on_envelope(op_put_recipients(), id, "/recipients", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "recipientUpdateResults"), vec![""]);
    let (after, _) = tabs_of(&e, id).await;
    assert_eq!(after.len(), tabs.len() + 1);
    assert_eq!(&after[..tabs.len()], &tabs[..]);
    let added = &after[tabs.len()];
    assert_eq!(added.tab_type, TabKind::Tab(TabType::Text));
    assert_eq!(added.recipient_id, 1);
    assert_eq!(added.position.unwrap().x, 70);
    // Audited by `tabId` and type only.
    let events = e.audit_after(id, records).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].0, "add_tabs");
    assert_eq!(events[0].1["recipient_id"], "1");
    assert_eq!(events[0].1["tabs"], format!("{}:text", added.tab_id));
}

#[tokio::test]
async fn anchored_radios_stay_on_their_group() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let tabs = json!({"radioGroupTabs": [{"documentId": "2", "groupName": "g", "radios": [
        {"anchorString": "/r1/"},
        {"pageNumber": "1", "xPosition": "5", "yPosition": "5"},
    ]}]});
    let id = created_id(&create(&e, &token, &with_tabs("created", tabs)).await);
    let (tabs, sources) = tabs_of(&e, id).await;
    let held_group = tabs
        .iter()
        .find(|t| t.tab_type == TabKind::Tab(TabType::RadioGroup))
        .unwrap();
    assert_eq!(held_group.document_id, Some(2));
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].group_tab_id, Some(held_group.tab_id));
    assert_eq!(sources[0].recipient_id, held_group.recipient_id);
    assert_eq!(sources[0].tab_type, TabKind::Radio);
    assert_eq!(sources[0].anchor.only_document, Some(2));
    let radio = tabs.iter().find(|t| t.tab_type == TabKind::Radio).unwrap();
    assert_eq!(radio.document_id, Some(2));
}

#[tokio::test]
async fn apply_anchor_tabs_false_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let definition = |value: Option<Value>| {
        let mut doc = inline_doc(1, &pdf(100));
        if let Some(value) = value {
            doc["applyAnchorTabs"] = value;
        }
        json!({"documents": [doc], "recipients": {"signers": [person(1, 1)]}})
    };
    for value in [json!(false), json!("false"), json!("FALSE"), json!("x")] {
        let got = create(&e, &token, &definition(Some(value))).await;
        assert_names(&got, NOT_BUILT, "applyAnchorTabs");
    }
    assert_eq!(e.envelope_count().await, 0);
    for value in [Some(json!(true)), Some(json!("True")), None] {
        created_id(&create(&e, &token, &definition(value)).await);
    }
    assert_eq!(e.envelope_count().await, 3);

    let id = created_id(&create(&e, &token, &definition(None)).await);
    let version = e.read_envelope(id).await.version;
    let mut doc = inline_doc(2, &pdf(60));
    doc["applyAnchorTabs"] = json!(false);
    let body = json!({"documents": [doc]});
    let got = e
        .on_envelope(op_put_documents(), id, "/documents", &token, Some(&body))
        .await;
    assert_names(&got, NOT_BUILT, "applyAnchorTabs");
    assert_eq!(document_ids(&e, id).await, vec![1]);
    assert_eq!(e.read_envelope(id).await.version, version);
    let mut doc = inline_doc(2, &pdf(60));
    doc["applyAnchorTabs"] = json!(true);
    let body = json!({"documents": [doc]});
    let (status, got) = e
        .on_envelope(op_put_documents(), id, "/documents", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(document_ids(&e, id).await, vec![1, 2]);
}

#[tokio::test]
#[tracing_test::traced_test]
async fn radio_group_tooltip_logged_once() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for _ in 0..2 {
        let mut tooltip = group("1", "g");
        tooltip["tooltip"] = json!("T");
        let tabs = json!({"radioGroupTabs": [tooltip]});
        let id = created_id(&create(&e, &token, &with_tabs("created", tabs)).await);
        // Accepted, not stored.
        let (tabs, _) = tabs_of(&e, id).await;
        assert!(tabs.iter().all(|t| t.props.tooltip.is_empty()));
    }
    logs_assert(|lines: &[&str]| {
        let n = lines
            .iter()
            .filter(|line| line.contains("ignored request field"))
            .filter(|line| line.contains("radioGroupTabs.tooltip"))
            .count();
        if n != 1 {
            return Err(format!("radioGroupTabs.tooltip logged {n} times"));
        }
        // The tooltip's text, as a word of its own, is on no line.
        let leaked = lines.iter().any(|line| {
            line.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| word == "T")
        });
        if leaked {
            return Err("the tooltip text was logged".to_owned());
        }
        Ok(())
    });

    // A group `value` that names a radio that is not selected.
    let mut valued = group("1", "v");
    valued["value"] = json!("b");
    let tabs = json!({"radioGroupTabs": [valued]});
    let got = create(&e, &token, &with_tabs("created", tabs)).await;
    assert_names(&got, BAD, "radioGroupTabs[0].value");
    assert_eq!(e.envelope_count().await, 2);
}

#[tokio::test]
async fn sender_required_true_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for value in [json!("true"), json!(true)] {
        let mut tab = fixed(10);
        tab["senderRequired"] = value;
        let got = create(
            &e,
            &token,
            &with_tabs("created", json!({"signHereTabs": [tab]})),
        )
        .await;
        assert_names(&got, NOT_BUILT, "senderRequired");
    }
    assert_eq!(e.envelope_count().await, 0);
    for value in [json!("false"), json!(false)] {
        let mut tab = fixed(10);
        tab["senderRequired"] = value;
        created_id(
            &create(
                &e,
                &token,
                &with_tabs("created", json!({"signHereTabs": [tab]})),
            )
            .await,
        );
    }
}

#[tokio::test]
async fn error_messages_name_ids_only() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let marked = |extra: Value| {
        let mut tab = fixed(10);
        tab["value"] = json!(MARKER);
        tab["tabLabel"] = json!(MARKER);
        tab["tooltip"] = json!(MARKER);
        for (key, value) in extra.as_object().unwrap() {
            tab[key] = value.clone();
        }
        tab
    };
    let mut marked_group = group("1", MARKER);
    marked_group["value"] = json!(MARKER);
    marked_group["tooltip"] = json!(MARKER);
    let mut copy = person(2, 1);
    copy["tabs"] = json!({"textTabs": [marked(json!({}))]});
    let mut bodies = Vec::new();
    for definition in [
        with_tabs(
            "created",
            json!({"textTabs": [marked(json!({"xPosition": MARKER}))]}),
        ),
        with_tabs(
            "created",
            json!({"textTabs": [marked(json!({"documentId": MARKER}))]}),
        ),
        with_tabs(
            "created",
            json!({"textTabs": [marked(json!({"tabId": MARKER, "recipientId": MARKER}))]}),
        ),
        with_tabs(
            "created",
            json!({"signHereTabs": [marked(json!({"anchorString": MARKER, "anchorUnits": MARKER}))]}),
        ),
        with_tabs("created", json!({"radioGroupTabs": [marked_group.clone()]})),
        with_tabs(
            "created",
            json!({"radioGroupTabs": [group("1", MARKER), group("1", MARKER)]}),
        ),
        with_tabs(
            "created",
            json!({"textTabs": [marked(json!({"conditionalParentLabel": MARKER}))]}),
        ),
        with_tabs(
            "created",
            json!({"textTabs": [marked(json!({"xPosition": [MARKER]}))]}),
        ),
        json!({
            "documents": [inline_doc(1, &pdf(100))],
            "recipients": {"signers": [person(1, 1)], "carbonCopies": [copy.clone()]},
        }),
    ] {
        let got = create(&e, &token, &definition).await;
        assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
        assert!(!error_code(&got.1).is_empty(), "{}", got.1);
        bodies.push(got.1);
    }
    assert_eq!(e.envelope_count().await, 0);

    // The item errors of `POST` and `PUT …/recipients`.
    let id = draft_with_group(&e, &token).await;
    let mut two = person(2, 1);
    two["tabs"] = json!({"textTabs": [marked(json!({"pageNumber": MARKER}))]});
    let body = json!({"signers": [two], "carbonCopies": [copy]});
    let (_, got) = e
        .on_envelope(op_post_recipients(), id, "/recipients", &token, Some(&body))
        .await;
    assert_eq!(codes(&got, "signers"), vec![BAD]);
    bodies.push(got);
    let mut one = person(1, 1);
    one["tabs"] = json!({"radioGroupTabs": [marked_group]});
    let body = json!({"signers": [one]});
    let (_, got) = e
        .on_envelope(op_put_recipients(), id, "/recipients", &token, Some(&body))
        .await;
    assert_eq!(codes(&got, "recipientUpdateResults"), vec![BAD]);
    bodies.push(got);

    for body in bodies {
        assert!(!body.to_string().contains("MARKER"), "{body}");
    }
}
