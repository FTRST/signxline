//! The tab operations (Plan 1.4b Task 11; spec §5.6, §5.7, §9.4): reading
//! tabs back by recipient, by document and embedded in the recipients;
//! `POST`, `PUT` and `DELETE …/recipients/{recipientId}/tabs` on drafts and
//! after the send; the rows of the clearing table only these operations
//! reach; the limits, the audit event and the races; and the envelope's
//! form data (Task 11a, spec §5.8). The tests read real
//! PDFs of the test writer through the in-process `LocalRenderer`
//! (`env_pdf()`), or answer with a `ScriptedRenderer`.

mod common;
use common::on_postgres;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::pdf::{Doc, Page, form_pdf, letter_hello, pdf, text_field, two_pages};
use common::renderer::{Recorded, ScriptedRenderer};
use common::{
    Env, TEST_BUILD, account_path, assert_code, env_full, env_pdf, error_code, inline_doc,
    item_code, person, signer_writer,
};
use serde_json::{Map, Value, json};
use signxline_api::jobs::PREPARE_KIND;
use signxline_api::prepare::WorkerPreparer;
use signxline_api::render::{Call, PdfFailure, Renderer, Reply, Slot};
use signxline_api::routes::TABS_BODY_LIMIT;
use signxline_api::write::{
    Change, Fresh, Retry, SessionChange, SigningChange, Target, write_envelope,
};
use signxline_api::{ApiConfig, BuildId};
use signxline_core::EnvelopeId;
use signxline_core::envelope::{Action, RecipientStatus, apply};
use signxline_core::fields;
use signxline_core::geometry::PageBox;
use signxline_core::tabs::TabType;
use signxline_store::{
    AnchorSourceRow, DocumentPrepRow, PageRow, SourceState, TabFilter, TabKind, TabOrigin, TabRow,
};

const BAD: &str = "INVALID_REQUEST_PARAMETER";
const NOT_HELD: &str = "TAB_DOES_NOT_EXIST";
const INVALID_STATUS: &str = "ENVELOPE_INVALID_STATUS";
/// A `tabId` no tab has.
const UNKNOWN_ID: &str = "00000000-0000-4000-8000-000000000000";

common::on_both_databases! {
    embedded_signing_changes_meanwhile,
    switched_off_types_cant_be_added,
    held_tabs_stay_usable,
    tab_types_change_meanwhile,
}

// ----------------------------------------------------------------- helpers

/// A definition with these documents, signer 1 holding `tabs`, and signer 2,
/// both in routing order 1.
fn definition(status: &str, documents: Vec<Value>, tabs: Value) -> Value {
    let mut one = person(1, 1);
    one["tabs"] = tabs;
    json!({
        "status": status,
        "documents": documents,
        "recipients": {"signers": [one, person(2, 1)]},
    })
}

/// As [`definition`], with signer 2 in routing order 2: after the send it is
/// still `created`.
fn later(status: &str, documents: Vec<Value>, tabs: Value) -> Value {
    let mut one = person(1, 1);
    one["tabs"] = tabs;
    json!({
        "status": status,
        "documents": documents,
        "recipients": {"signers": [one, person(2, 2)]},
    })
}

/// A fixed tab on page 1 of document 1.
fn fixed(x: &str, y: &str) -> Value {
    json!({"documentId": "1", "pageNumber": "1", "xPosition": x, "yPosition": y})
}

/// A fixed tab on this page of this document.
fn fixed_on(document: &str, page: &str, x: &str, y: &str) -> Value {
    json!({"documentId": document, "pageNumber": page, "xPosition": x, "yPosition": y})
}

/// A radio group `name` on `document` with these radios.
fn group(name: &str, document: &str, radios: Value) -> Value {
    json!({"documentId": document, "groupName": name, "radios": radios})
}

/// A radio at this position on this page.
fn radio(page: &str, x: &str, y: &str, value: &str) -> Value {
    json!({"pageNumber": page, "xPosition": x, "yPosition": y, "value": value})
}

/// An `EnvelopeRecipientTabs` of these items, each in its type's list in
/// the order given.
fn lists(items: &[(TabType, Value)]) -> Value {
    let mut out = Map::new();
    for (t, item) in items {
        out.entry(t.list_name())
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap()
            .push(item.clone());
    }
    Value::Object(out)
}

/// A tab item naming a stored tab by ID, with these fields.
fn by_id(id: impl ToString, fields: Value) -> Value {
    let mut item = fields;
    item["tabId"] = json!(id.to_string());
    item
}

async fn tabs_of(e: &Env, id: EnvelopeId) -> Vec<TabRow> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx
        .tabs(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
            &TabFilter::default(),
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    rows
}

async fn sources_of(e: &Env, id: EnvelopeId) -> Vec<AnchorSourceRow> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx
        .anchor_sources(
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

async fn pages_of(e: &Env, id: EnvelopeId, document_id: u32) -> Vec<PageRow> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx
        .pages(
            e.a.id,
            &e.admin_viewer(),
            id,
            document_id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    rows
}

async fn prep_of(e: &Env, id: EnvelopeId, document_id: u32) -> DocumentPrepRow {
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
}

/// The `recipientIdGuid` of the recipient `recipient_id`.
async fn guid_of(e: &Env, id: EnvelopeId, recipient_id: u32) -> String {
    e.read_recipients(id)
        .await
        .iter()
        .find(|r| r.recipient_id == recipient_id)
        .unwrap()
        .recipient_id_guid
        .to_string()
}

/// The tabs of this origin.
fn with_origin(tabs: &[TabRow], origin: TabOrigin) -> Vec<TabRow> {
    tabs.iter()
        .filter(|t| t.origin == origin)
        .cloned()
        .collect()
}

/// The tabs placed from anchors.
fn anchored(tabs: &[TabRow]) -> Vec<TabRow> {
    tabs.iter()
        .filter(|t| matches!(t.origin, TabOrigin::Anchor { .. }))
        .cloned()
        .collect()
}

/// The tabs transformed from document 1 that lie on a page (no group row).
fn made(tabs: &[TabRow]) -> Vec<TabRow> {
    with_origin(tabs, TabOrigin::Transform { document_id: 1 })
        .into_iter()
        .filter(|t| t.position.is_some())
        .collect()
}

/// The row of this ID.
fn row_of(tabs: &[TabRow], id: impl ToString) -> Option<TabRow> {
    let id = id.to_string();
    tabs.iter().find(|t| t.tab_id.to_string() == id).cloned()
}

/// The radio group `name` on `document`.
fn group_row(tabs: &[TabRow], name: &str, document: u32) -> Option<TabRow> {
    tabs.iter()
        .find(|t| {
            t.tab_type == TabKind::Tab(TabType::RadioGroup)
                && t.props.group_name == name
                && t.document_id == Some(document)
        })
        .cloned()
}

/// The radios of the group `group_id`, by `seq`.
fn radios_of(tabs: &[TabRow], group: &TabRow) -> Vec<TabRow> {
    tabs.iter()
        .filter(|t| t.parent_tab_id == Some(group.tab_id))
        .cloned()
        .collect()
}

/// `…/recipients/{recipient}/tabs` with `method` and `body`.
async fn on_tabs(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    method: Method,
    recipient: &str,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let op = if method == Method::GET {
        "Recipients_GetRecipientTabs"
    } else if method == Method::POST {
        "Recipients_PostRecipientTabs"
    } else if method == Method::PUT {
        "Recipients_PutRecipientTabs"
    } else {
        "Recipients_DeleteRecipientTabs"
    };
    let rest = format!("/recipients/{recipient}/tabs");
    e.on_envelope((op, method), id, &rest, token, body).await
}

/// `GET …/recipients/{recipient}/tabs`, which must succeed.
async fn get_tabs(e: &Env, token: &str, id: EnvelopeId, recipient: &str) -> Value {
    let (status, body) = on_tabs(e, token, id, Method::GET, recipient, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

async fn post_tabs(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    recipient: &str,
    body: &Value,
) -> (StatusCode, Value) {
    on_tabs(e, token, id, Method::POST, recipient, Some(body)).await
}

async fn put_tabs(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    recipient: &str,
    body: &Value,
) -> (StatusCode, Value) {
    on_tabs(e, token, id, Method::PUT, recipient, Some(body)).await
}

async fn remove_tabs(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    recipient: &str,
    body: &Value,
) -> (StatusCode, Value) {
    on_tabs(e, token, id, Method::DELETE, recipient, Some(body)).await
}

/// `GET …/documents/{document}/tabs{query}`.
async fn document_tabs(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    document: &str,
    query: &str,
) -> (StatusCode, Value) {
    let op = ("Tabs_GetDocumentTabs", Method::GET);
    let rest = format!("/documents/{document}/tabs{query}");
    e.on_envelope(op, id, &rest, token, None).await
}

/// `GET …/recipients?include_tabs=true`, which must succeed.
async fn recipients_with_tabs(e: &Env, token: &str, id: EnvelopeId) -> Value {
    let op = ("Recipients_GetRecipients", Method::GET);
    let (status, body) = e
        .on_envelope(op, id, "/recipients?include_tabs=true", token, None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// `GET /envelopes/{id}{query}`, which must succeed.
async fn get_envelope(e: &Env, token: &str, id: EnvelopeId, query: &str) -> Value {
    let op = ("Envelopes_GetEnvelope", Method::GET);
    let (status, body) = e.on_envelope(op, id, query, token, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// `PUT /envelopes/{id}` with `body`, which must succeed.
async fn put_envelope(e: &Env, token: &str, id: EnvelopeId, body: &Value) {
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    let (status, got) = e.on_envelope(op, id, "", token, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{got}");
}

/// `PUT …/documents` replacing document `document_id` with `bytes`.
async fn replace_document(e: &Env, token: &str, id: EnvelopeId, document_id: u32, bytes: &[u8]) {
    let body = json!({"documents": [inline_doc(document_id, bytes)]});
    let op = ("Documents_PutDocuments", Method::PUT);
    let (status, got) = e
        .on_envelope(op, id, "/documents", token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
}

/// The signer of `recipient_id` in a list of signers.
fn signer<'a>(signers: &'a Value, recipient_id: &str) -> &'a Value {
    signers
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["recipientId"] == recipient_id)
        .unwrap()
}

/// The error code of each item of the list `list`; empty for none.
fn codes<'a>(body: &'a Value, list: &str) -> Vec<&'a str> {
    body[list]
        .as_array()
        .unwrap()
        .iter()
        .map(item_code)
        .collect()
}

/// The error code of each radio of the group item `at`.
fn radio_codes(body: &Value, at: usize) -> Vec<&str> {
    body["radioGroupTabs"][at]["radios"]
        .as_array()
        .unwrap()
        .iter()
        .map(item_code)
        .collect()
}

/// The error code of every item of every list, in the order of the lists.
fn all_codes(body: &Value) -> Vec<&str> {
    body.as_object()
        .unwrap()
        .values()
        .flat_map(|list| list.as_array().unwrap().iter().map(item_code))
        .collect()
}

/// Every job of the run succeeded.
fn all_ok(results: &[Result<(), signxline_api::jobs::JobFailure>]) {
    assert!(results.iter().all(Result::is_ok), "{results:?}");
}

/// How many prepare jobs were enqueued so far.
fn prepare_jobs(e: &Env) -> usize {
    e.faults.enqueued(PREPARE_KIND).len()
}

/// The positions of these rows.
fn spots(tabs: &[TabRow]) -> BTreeSet<(u32, i64, i64)> {
    tabs.iter()
        .filter_map(|t| t.position.map(|p| (p.page, p.x, p.y)))
        .collect()
}

/// A Letter page box.
fn letter_box() -> PageBox {
    PageBox {
        number: 1,
        width: 612.0,
        height: 792.0,
        rotation: 0,
    }
}

/// What a document of one Letter page without fields answers.
fn ok_reply(call: &Call) -> Result<Reply, PdfFailure> {
    match call {
        Call::Open => Ok(Reply::Pages(vec![letter_box()])),
        Call::HasSignatures => Ok(Reply::Signed(false)),
        Call::FormFields { .. } => Ok(Reply::Fields(Vec::new())),
        Call::RemoveFormFields => Ok(Reply::Unchanged),
        Call::FindAnchors { queries, .. } => Ok(Reply::Matches(vec![Vec::new(); queries.len()])),
        Call::StampCheck { .. } => Ok(Reply::Stamped),
        Call::Signature => unreachable!("no adoption here"),
        Call::Text => Ok(Reply::Text(vec![String::new()])),
        Call::Render { .. } => Err(PdfFailure::Internal),
    }
}

/// The environment whose preparer is the worker's on `renderer`.
async fn scripted_env(renderer: &Arc<ScriptedRenderer>) -> Env {
    let renderer: Arc<dyn Renderer> = renderer.clone();
    let preparer = WorkerPreparer::new(renderer, BuildId::new(TEST_BUILD));
    env_full(ApiConfig::default(), Some(Arc::new(preparer))).await
}

/// Makes document `document_id` of the envelope one sent before this plan:
/// no stored page and not prepared.
async fn forget_pages(e: &Env, id: EnvelopeId, document_id: u32) {
    let viewer = e.admin_viewer();
    let mut prep = prep_of(e, id, document_id).await;
    prep.prepared_build = None;
    prep.page_count = None;
    let mut tx = e.store.begin().await.unwrap();
    let set = tx
        .set_document_prep(
            e.a.id,
            &viewer,
            id,
            &prep,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await;
    assert!(set.unwrap());
    let deleted = tx
        .delete_pages(
            e.a.id,
            &viewer,
            id,
            document_id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    assert!(deleted > 0);
    tx.commit().await.unwrap();
}

/// No call of the worker after the send transforms, checks signatures,
/// stamps, reads or removes form fields (spec §9.4).
fn assert_no_send_checks(requests: &[Recorded]) {
    for request in requests {
        assert_eq!(request.slot, Slot::Send);
        let other = request
            .calls
            .iter()
            .any(|c| !matches!(c, Call::Open | Call::FindAnchors { .. }));
        assert!(!other);
    }
}

// ------------------------------------------------------------- round trips

/// The types whose definition in the spec file declares `locked` and
/// `required`.
fn declares_flags(t: TabType) -> bool {
    matches!(
        t,
        TabType::Checkbox
            | TabType::Company
            | TabType::Date
            | TabType::Email
            | TabType::List
            | TabType::Number
            | TabType::Numerical
            | TabType::Text
            | TabType::Title
    )
}

/// The types whose definition declares `maxLength`.
fn declares_max_length(t: TabType) -> bool {
    matches!(
        t,
        TabType::Company
            | TabType::Date
            | TabType::Email
            | TabType::Number
            | TabType::Numerical
            | TabType::Text
            | TabType::Title
    )
}

fn signing(t: TabType) -> bool {
    matches!(t, TabType::SignHere | TabType::InitialHere)
}

/// The types that take a font (spec §5.2).
fn text_like(t: TabType) -> bool {
    !matches!(
        t,
        TabType::SignHere | TabType::InitialHere | TabType::Checkbox | TabType::RadioGroup
    )
}

/// The `value` a round trip sends, for the types that keep it.
fn sent_value(t: TabType) -> Option<&'static str> {
    match t {
        TabType::Text => Some("hello"),
        TabType::Email => Some("a@example.test"),
        TabType::Number => Some("42"),
        TabType::Date => Some("2026-12-24"),
        TabType::Note => Some("A note"),
        _ => None,
    }
}

/// The `value` a round trip reads back.
fn read_value(t: TabType) -> &'static str {
    match t {
        TabType::List => "g",
        TabType::Numerical => "($50,000.00)",
        _ => sent_value(t).unwrap_or(""),
    }
}

/// The D-0003 size of a round trip's tab.
fn size(t: TabType, scaled: bool) -> (u32, u32) {
    match (t, scaled) {
        (TabType::SignHere, false) => (140, 40),
        (TabType::SignHere, true) => (210, 60),
        (TabType::InitialHere, false) => (56, 40),
        (TabType::InitialHere, true) => (84, 60),
        (TabType::Checkbox, _) => (12, 12),
        (TabType::Note, _) => (200, 51),
        _ => (120, 17),
    }
}

fn put(m: &mut Map<String, Value>, key: &str, value: &str) {
    m.insert(key.to_owned(), json!(value));
}

/// The item a round trip sends for `t`: on page 1 of document 1 at 100, 200,
/// with `name` and `tooltip`, and the fields of its type.
fn sent_item(t: TabType, scaled: bool) -> Value {
    if t == TabType::RadioGroup {
        // `name` and `tooltip` on the group; `value` equal to the selected
        // radio's.
        return json!({
            "documentId": "1", "groupName": "g", "name": "N", "tooltip": "T", "value": "b",
            "radios": [
                {"pageNumber": "1", "xPosition": "100", "yPosition": "200", "value": "a"},
                {"pageNumber": "1", "xPosition": "130", "yPosition": "200", "value": "b",
                 "selected": "true"},
            ],
        });
    }
    let mut m = Map::new();
    for (key, value) in [
        ("documentId", "1"),
        ("pageNumber", "1"),
        ("xPosition", "100"),
        ("yPosition", "200"),
        ("name", "N"),
        ("tooltip", "T"),
    ] {
        put(&mut m, key, value);
    }
    if declares_flags(t) {
        put(&mut m, "locked", "false");
        put(&mut m, "required", "true");
    }
    if signing(t) {
        put(&mut m, "optional", "true");
        if scaled {
            put(&mut m, "scaleValue", "1.5");
        }
    }
    if text_like(t) {
        put(&mut m, "font", "Helvetica");
        put(&mut m, "bold", "true");
    }
    if declares_max_length(t) {
        put(&mut m, "maxLength", "50");
    }
    if let Some(value) = sent_value(t) {
        put(&mut m, "value", value);
    }
    match t {
        TabType::Checkbox => put(&mut m, "selected", "true"),
        TabType::List => {
            m.insert(
                "listItems".to_owned(),
                json!([
                    {"text": "Red", "value": "r", "selected": "false"},
                    {"text": "Green", "value": "g", "selected": "true"},
                ]),
            );
        }
        TabType::Numerical => {
            put(&mut m, "numericalValue", "-50000");
            put(&mut m, "validationType", "currency");
        }
        _ => {}
    }
    Value::Object(m)
}

/// The item a round trip reads back for `t`, held by `holder` as these rows
/// (its own): exactly the properties the type's definition declares.
fn read_item(t: TabType, holder: u32, guid: &str, rows: &[TabRow], scaled: bool) -> Value {
    let recipient = holder.to_string();
    if t == TabType::RadioGroup {
        let radios: Vec<&TabRow> = rows
            .iter()
            .filter(|r| r.tab_type == TabKind::Radio)
            .collect();
        assert_eq!(radios.len(), 2, "{rows:?}");
        // Stored, not answered.
        for r in &radios {
            let p = r.position.unwrap();
            assert_eq!((p.width, p.height), (12, 12));
        }
        return json!({
            "documentId": "1", "groupName": "g", "recipientId": recipient,
            "recipientIdGuid": guid, "tabType": "radioGroup",
            "radios": [
                {"tabId": radios[0].tab_id.to_string(), "pageNumber": "1", "xPosition": "100",
                 "yPosition": "200", "status": "active", "value": "a", "selected": "false"},
                {"tabId": radios[1].tab_id.to_string(), "pageNumber": "1", "xPosition": "130",
                 "yPosition": "200", "status": "active", "value": "b", "selected": "true"},
            ],
        });
    }
    assert_eq!(rows.len(), 1, "{rows:?}");
    let (width, height) = size(t, scaled);
    let mut m = Map::new();
    for (key, value) in [
        ("tabId", rows[0].tab_id.to_string()),
        ("recipientId", recipient),
        ("recipientIdGuid", guid.to_owned()),
        ("documentId", "1".to_owned()),
        ("pageNumber", "1".to_owned()),
        ("xPosition", "100".to_owned()),
        ("yPosition", "200".to_owned()),
        ("width", width.to_string()),
        ("height", height.to_string()),
        ("tabType", t.type_name().to_owned()),
        ("tabLabel", t.type_name().to_owned()),
        ("status", "active".to_owned()),
        ("tooltip", "T".to_owned()),
    ] {
        put(&mut m, key, &value);
    }
    if t != TabType::List {
        put(&mut m, "name", "N");
    }
    if declares_flags(t) {
        put(&mut m, "locked", "false");
        put(&mut m, "required", "true");
    }
    if signing(t) {
        put(&mut m, "optional", "true");
        if scaled {
            put(&mut m, "scaleValue", "1.5");
        }
    } else if t != TabType::Checkbox {
        put(&mut m, "value", read_value(t));
    }
    if text_like(t) {
        put(&mut m, "font", "Helvetica");
        put(&mut m, "bold", "true");
    }
    if declares_max_length(t) {
        put(&mut m, "maxLength", "50");
    }
    match t {
        TabType::Checkbox => put(&mut m, "selected", "true"),
        TabType::List => {
            m.insert(
                "listItems".to_owned(),
                json!([
                    {"text": "Red", "value": "r", "selected": "false"},
                    {"text": "Green", "value": "g", "selected": "true"},
                ]),
            );
        }
        TabType::Numerical => {
            put(&mut m, "numericalValue", "-50,000.00");
            put(&mut m, "validationType", "currency");
        }
        _ => {}
    }
    Value::Object(m)
}

/// What every way out answers of the tabs of `holder` (the only holder of
/// tabs on the envelope).
async fn expected_tabs(e: &Env, id: EnvelopeId, holder: u32, t: TabType, scaled: bool) -> Value {
    let rows: Vec<TabRow> = tabs_of(e, id)
        .await
        .into_iter()
        .filter(|r| r.recipient_id == holder)
        .collect();
    let guid = guid_of(e, id, holder).await;
    lists(&[(t, read_item(t, holder, &guid, &rows, scaled))])
}

/// Every way out answers `expected` (Done-when 1).
async fn reads_back(e: &Env, token: &str, id: EnvelopeId, holder: u32, expected: &Value) {
    let recipient = holder.to_string();
    assert_eq!(&get_tabs(e, token, id, &recipient).await, expected);
    let (status, by_document) = document_tabs(e, token, id, "1", "").await;
    assert_eq!(status, StatusCode::OK, "{by_document}");
    assert_eq!(&by_document, expected);
    let listed = recipients_with_tabs(e, token, id).await;
    assert_eq!(&signer(&listed["signers"], &recipient)["tabs"], expected);
    let envelope = get_envelope(e, token, id, "?include=recipients,tabs").await;
    let signers = &envelope["recipients"]["signers"];
    assert_eq!(&signer(signers, &recipient)["tabs"], expected);
}

/// A draft of `letter_hello` with signer 1 alone, holding `tabs`.
fn one_signer(tabs: Value) -> Value {
    let mut one = person(1, 1);
    one["tabs"] = tabs;
    json!({
        "status": "created",
        "documents": [inline_doc(1, &letter_hello())],
        "recipients": {"signers": [one]},
    })
}

/// Done-when 1 for one type: every way in, every way out.
async fn round_trip(t: TabType) {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let tabs = lists(&[(t, sent_item(t, false))]);

    // With the envelope.
    let id = e.create_envelope(&token, &one_signer(tabs.clone())).await;
    let expected = expected_tabs(&e, id, 1, t, false).await;
    reads_back(&e, &token, id, 1, &expected).await;

    // Through `POST …/recipients`, a new signer 2 holding it.
    let id = e.create_envelope(&token, &one_signer(json!({}))).await;
    let mut two = person(2, 1);
    two["tabs"] = tabs.clone();
    let body = json!({"signers": [two]});
    let op = ("Recipients_PostRecipients", Method::POST);
    let (status, got) = e
        .on_envelope(op, id, "/recipients", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(codes(&got, "signers"), vec![""]);
    let expected = expected_tabs(&e, id, 2, t, false).await;
    reads_back(&e, &token, id, 2, &expected).await;

    // Through `POST …/recipients/1/tabs`, which answers the same.
    let id = e.create_envelope(&token, &one_signer(json!({}))).await;
    let (status, got) = post_tabs(&e, &token, id, "1", &tabs).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    let expected = expected_tabs(&e, id, 1, t, false).await;
    assert_eq!(got, expected);
    reads_back(&e, &token, id, 1, &expected).await;

    if signing(t) {
        let tabs = lists(&[(t, sent_item(t, true))]);
        let id = e.create_envelope(&token, &one_signer(tabs)).await;
        let expected = expected_tabs(&e, id, 1, t, true).await;
        reads_back(&e, &token, id, 1, &expected).await;
    }
}

macro_rules! round_trips {
    ($($name:ident => $t:expr),* $(,)?) => {
        $(
            #[tokio::test]
            async fn $name() {
                round_trip($t).await;
            }
        )*
    };
}

round_trips! {
    round_trip_sign_here => TabType::SignHere,
    round_trip_initial_here => TabType::InitialHere,
    round_trip_date_signed => TabType::DateSigned,
    round_trip_full_name => TabType::FullName,
    round_trip_first_name => TabType::FirstName,
    round_trip_last_name => TabType::LastName,
    round_trip_email_address => TabType::EmailAddress,
    round_trip_company => TabType::Company,
    round_trip_title => TabType::Title,
    round_trip_text => TabType::Text,
    round_trip_email => TabType::Email,
    round_trip_number => TabType::Number,
    round_trip_numerical => TabType::Numerical,
    round_trip_date => TabType::Date,
    round_trip_note => TabType::Note,
    round_trip_checkbox => TabType::Checkbox,
    round_trip_radio_group => TabType::RadioGroup,
    round_trip_list => TabType::List,
}

// ------------------------------------------------------------ POST and PUT

#[tokio::test]
async fn post_tabs_201_with_item_errors() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(
            &token,
            &definition("created", vec![inline_doc(1, &letter_hello())], json!({})),
        )
        .await;
    let body = json!({"textTabs": [fixed("100", "100"), fixed_on("1", "0", "1", "1")]});
    let (status, got) = post_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec!["", BAD]);
    let tabs = tabs_of(&e, id).await;
    assert_eq!(tabs.len(), 1, "{tabs:?}");
    assert_eq!(tabs[0].position.unwrap().x, 100);
    assert_eq!(tabs[0].recipient_id, 1);
}

#[tokio::test]
async fn put_tabs_200() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut text = fixed("10", "20");
    text["tabLabel"] = json!("before");
    text["value"] = json!("old");
    let tabs = json!({"textTabs": [text], "signHereTabs": [fixed("10", "100")]});
    let id = e
        .create_envelope(
            &token,
            &definition("created", vec![inline_doc(1, &two_pages())], tabs),
        )
        .await;
    let before = tabs_of(&e, id).await;
    let text_row = before
        .iter()
        .find(|t| t.tab_type == TabKind::Tab(TabType::Text))
        .unwrap()
        .clone();
    let sign_row = before
        .iter()
        .find(|t| t.tab_type == TabKind::Tab(TabType::SignHere))
        .unwrap()
        .clone();
    let version = e.read_envelope(id).await.version;
    let records = e.audit_records(id).await.len();

    let change = json!({
        "xPosition": "150", "tabLabel": "after", "value": "new", "anchorString": "/sn1/",
    });
    let body = json!({"textTabs": [
        by_id(text_row.tab_id, change),
        by_id(UNKNOWN_ID, json!({"xPosition": "1"})),
        by_id(sign_row.tab_id, json!({"xPosition": "1"})),
    ]});
    let (status, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec!["", NOT_HELD, NOT_HELD]);
    assert_eq!(got["textTabs"][0]["tabLabel"], "after");
    assert_eq!(got["textTabs"][0]["xPosition"], "150");

    let after = tabs_of(&e, id).await;
    let changed = row_of(&after, text_row.tab_id).unwrap();
    assert_eq!(changed.position.unwrap().x, 150);
    assert_eq!(changed.label, "after");
    assert_eq!(changed.value, "new");
    assert_eq!(changed.origin, TabOrigin::Fixed);
    assert_eq!(row_of(&after, sign_row.tab_id).unwrap(), sign_row);
    // The `anchorString` was ignored.
    assert!(sources_of(&e, id).await.is_empty());
    // One write, one event naming the changed tab alone.
    assert_eq!(e.read_envelope(id).await.version, version + 1);
    let events = e.audit_after(id, records).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].0, "update_tabs");
    assert_eq!(events[0].1["recipient_id"], "1");
    assert_eq!(events[0].1["tabs"], format!("{}:text", text_row.tab_id));
}

#[tokio::test]
async fn put_moves_placed_tab_to_fixed() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let tabs = json!({"signHereTabs": [{"anchorString": "/sn1/"}]});
    let id = e
        .create_envelope(
            &token,
            &definition("created", vec![inline_doc(1, &two_pages())], tabs),
        )
        .await;
    all_ok(&e.run_jobs().await);
    let placed = anchored(&tabs_of(&e, id).await);
    assert_eq!(placed.len(), 2, "{placed:?}");
    let moved = placed[0].clone();

    let body = json!({"signHereTabs": [by_id(moved.tab_id, json!({"xPosition": "100"}))]});
    let (status, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "signHereTabs"), vec![""]);
    let row = row_of(&tabs_of(&e, id).await, moved.tab_id).unwrap();
    assert_eq!(row.origin, TabOrigin::Fixed);
    assert_eq!(row.position.unwrap().x, 100);
    // Answered without anchor fields: it has no source any more.
    assert!(
        got["signHereTabs"][0].get("anchorString").is_none(),
        "{got}"
    );

    replace_document(&e, &token, id, 1, &two_pages()).await;
    let row = row_of(&tabs_of(&e, id).await, moved.tab_id).unwrap();
    assert_eq!(row.origin, TabOrigin::Fixed);
    assert_eq!(row.position.unwrap().x, 100);
}

#[tokio::test]
async fn detached_tab_and_source_have_distinct_ids() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let bytes = pdf(&[Page::with_text("Sign /sn1/ here")]);
    let documents = || vec![inline_doc(1, &bytes), inline_doc(2, &bytes)];
    let tabs = json!({"signHereTabs": [{"anchorString": "/sn1/"}]});
    let id = e
        .create_envelope(&token, &definition("created", documents(), tabs.clone()))
        .await;
    all_ok(&e.run_jobs().await);
    let source = sources_of(&e, id).await[0].source_id;
    let placed = anchored(&tabs_of(&e, id).await);
    let first = placed.iter().find(|t| t.document_id == Some(1)).unwrap();
    assert_eq!(first.tab_id, source);

    // Moving the first match: fixed, still S; the source takes S2.
    let body = json!({"signHereTabs": [by_id(source, json!({"xPosition": "100"}))]});
    let (status, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "signHereTabs"), vec![""]);
    let row = row_of(&tabs_of(&e, id).await, source).unwrap();
    assert_eq!(row.origin, TabOrigin::Fixed);
    let second_source = sources_of(&e, id).await[0].source_id;
    assert_ne!(second_source, source);

    // Replace document 2: the fixed tab stays with S, the other placed tab
    // goes, the source is pending under S2.
    replace_document(&e, &token, id, 2, &bytes).await;
    let rows = tabs_of(&e, id).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].tab_id, source);
    let sources = sources_of(&e, id).await;
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].source_id, second_source);
    assert_eq!(sources[0].state, SourceState::Pending);

    // Before the job: the fixed tab S and the pending source S2, once each.
    let got = get_tabs(&e, &token, id, "1").await;
    let listed = got["signHereTabs"].as_array().unwrap();
    assert_eq!(listed.len(), 2, "{got}");
    assert_eq!(listed[0]["tabId"], source.to_string());
    assert!(listed[0].get("anchorString").is_none(), "{got}");
    assert_eq!(listed[1]["tabId"], second_source.to_string());
    assert_eq!(listed[1]["anchorString"], "/sn1/");
    assert!(listed[1].get("pageNumber").is_none(), "{got}");

    // A new label for S changes only the fixed tab.
    let body = json!({"signHereTabs": [by_id(source, json!({"tabLabel": "new"}))]});
    let (status, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "signHereTabs"), vec![""]);
    assert_eq!(row_of(&tabs_of(&e, id).await, source).unwrap().label, "new");
    let sources = sources_of(&e, id).await;
    assert_eq!(sources[0].fields.label, "signHere");

    // Deleting S deletes only it.
    let body = json!({"signHereTabs": [by_id(source, json!({}))]});
    let (status, got) = remove_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "signHereTabs"), vec![""]);
    assert!(tabs_of(&e, id).await.is_empty());
    let sources = sources_of(&e, id).await;
    assert_eq!(sources[0].source_id, second_source);
    assert_eq!(sources[0].state, SourceState::Pending);

    // The job: the first new match has S2, the second a new ID.
    all_ok(&e.run_jobs().await);
    let placed = anchored(&tabs_of(&e, id).await);
    assert_eq!(placed.len(), 2, "{placed:?}");
    let first = placed.iter().find(|t| t.document_id == Some(1)).unwrap();
    let second = placed.iter().find(|t| t.document_id == Some(2)).unwrap();
    assert_eq!(first.tab_id, second_source);
    assert_ne!(second.tab_id, second_source);
    assert_ne!(second.tab_id, source);

    // Moving the second match instead changes no ID of the source.
    let id = e
        .create_envelope(&token, &definition("created", documents(), tabs))
        .await;
    all_ok(&e.run_jobs().await);
    let source = sources_of(&e, id).await[0].source_id;
    let placed = anchored(&tabs_of(&e, id).await);
    let second = placed.iter().find(|t| t.document_id == Some(2)).unwrap();
    assert_ne!(second.tab_id, source);
    let body = json!({"signHereTabs": [by_id(second.tab_id, json!({"xPosition": "100"}))]});
    let (status, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "signHereTabs"), vec![""]);
    let row = row_of(&tabs_of(&e, id).await, second.tab_id).unwrap();
    assert_eq!(row.origin, TabOrigin::Fixed);
    assert_eq!(sources_of(&e, id).await[0].source_id, source);
}

#[tokio::test]
async fn any_move_checked_at_once() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let form = Doc::new(vec![Page::with_text("Sign /sn1/ here")])
        .field(text_field(
            "name",
            1,
            [72.0, 600.0, 272.0, 620.0],
            Some("Ada"),
        ))
        .build();
    let mut doc = inline_doc(1, &form);
    doc["transformPdfFields"] = json!("true");
    let tabs = json!({
        "textTabs": [fixed("10", "20")],
        "signHereTabs": [{"anchorString": "/sn1/"}],
    });
    let id = e
        .create_envelope(&token, &definition("created", vec![doc], tabs))
        .await;
    all_ok(&e.run_jobs().await);
    assert!(!pages_of(&e, id, 1).await.is_empty());
    let before = tabs_of(&e, id).await;
    let fixed_row = with_origin(&before, TabOrigin::Fixed)[0].clone();
    let anchor_row = anchored(&before)[0].clone();
    let made_row = made(&before)[0].clone();
    assert_eq!(made_row.recipient_id, 1);
    let TabKind::Tab(made_type) = made_row.tab_type else {
        panic!("{made_row:?}");
    };
    let moves = |x: &str| {
        let at = json!({"xPosition": x});
        lists(&[
            (TabType::Text, by_id(fixed_row.tab_id, at.clone())),
            (TabType::SignHere, by_id(anchor_row.tab_id, at.clone())),
            (made_type, by_id(made_row.tab_id, at)),
        ])
    };

    let (status, got) = put_tabs(&e, &token, id, "1", &moves("700")).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(all_codes(&got), vec![BAD; 3]);
    assert_eq!(tabs_of(&e, id).await, before);

    let (status, got) = put_tabs(&e, &token, id, "1", &moves("100")).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(all_codes(&got), vec![""; 3]);
    let after = tabs_of(&e, id).await;
    for (id, origin) in [
        (fixed_row.tab_id, TabOrigin::Fixed),
        (anchor_row.tab_id, TabOrigin::Fixed),
        (made_row.tab_id, made_row.origin),
    ] {
        let row = row_of(&after, id).unwrap();
        assert_eq!(row.position.unwrap().x, 100, "{row:?}");
        assert_eq!(row.origin, origin);
    }
}

#[tokio::test]
async fn deleted_source_not_placed_again() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let tabs = json!({"signHereTabs": [{"anchorString": "/sn1/"}]});
    let draft = || definition("created", vec![inline_doc(1, &two_pages())], tabs.clone());

    // Both placed tabs deleted: the source is `deleted`.
    let id = e.create_envelope(&token, &draft()).await;
    all_ok(&e.run_jobs().await);
    let placed = anchored(&tabs_of(&e, id).await);
    assert_eq!(placed.len(), 2, "{placed:?}");
    let body = json!({"signHereTabs": [
        by_id(placed[0].tab_id, json!({})),
        by_id(placed[1].tab_id, json!({})),
    ]});
    let (status, got) = remove_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "signHereTabs"), vec!["", ""]);
    assert_eq!(sources_of(&e, id).await[0].state, SourceState::Deleted);
    replace_document(&e, &token, id, 1, &two_pages()).await;
    all_ok(&e.run_jobs().await);
    assert!(tabs_of(&e, id).await.is_empty());

    // One detached first, the other deleted: only the detached one stays.
    let id = e.create_envelope(&token, &draft()).await;
    all_ok(&e.run_jobs().await);
    let placed = anchored(&tabs_of(&e, id).await);
    assert_eq!(placed.len(), 2, "{placed:?}");
    let body = json!({"signHereTabs": [by_id(placed[0].tab_id, json!({"xPosition": "100"}))]});
    let (status, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "signHereTabs"), vec![""]);
    let body = json!({"signHereTabs": [by_id(placed[1].tab_id, json!({}))]});
    let (status, got) = remove_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "signHereTabs"), vec![""]);
    replace_document(&e, &token, id, 1, &two_pages()).await;
    all_ok(&e.run_jobs().await);
    let left = tabs_of(&e, id).await;
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].tab_id, placed[0].tab_id);
    assert_eq!(left[0].origin, TabOrigin::Fixed);
}

/// A prepared draft whose document 1 (`form_pdf`) is transformed, signer 1
/// holding `tabs` too.
async fn transformed_draft(e: &Env, token: &str, tabs: Value) -> EnvelopeId {
    let mut doc = inline_doc(1, &form_pdf());
    doc["transformPdfFields"] = json!("true");
    let id = e
        .create_envelope(token, &definition("created", vec![doc], tabs))
        .await;
    all_ok(&e.run_jobs().await);
    assert!(!made(&tabs_of(e, id).await).is_empty());
    id
}

/// The transformed tab of type `t`.
fn made_of(tabs: &[TabRow], t: TabType) -> TabRow {
    made(tabs)
        .into_iter()
        .find(|r| r.tab_type == TabKind::Tab(t))
        .unwrap()
}

#[tokio::test]
async fn moved_transformed_tab_is_remade() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = transformed_draft(&e, &token, json!({})).await;
    let before = made(&tabs_of(&e, id).await);
    let moved = made_of(&before, TabType::Text);

    let body = json!({"textTabs": [by_id(moved.tab_id, json!({"xPosition": "300"}))]});
    let (status, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec![""]);
    let row = row_of(&tabs_of(&e, id).await, moved.tab_id).unwrap();
    assert_eq!(row.origin, moved.origin);
    assert_eq!(row.position.unwrap().x, 300);

    let body = json!({"textTabs": [fixed("10", "20")]});
    let (status, got) = post_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec![""]);
    all_ok(&e.run_jobs().await);
    let after = made(&tabs_of(&e, id).await);
    assert_eq!(after.len(), before.len());
    for tab in &after {
        assert!(row_of(&before, tab.tab_id).is_none(), "{tab:?}");
    }
    // At the fields' positions: the move is lost.
    assert_eq!(spots(&after), spots(&before));
}

#[tokio::test]
async fn transformed_tab_edit_clears_nothing() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = transformed_draft(&e, &token, json!({})).await;
    let tabs = tabs_of(&e, id).await;
    let text = made_of(&tabs, TabType::Text);
    // `form_pdf`'s fields carry no type in their names: each is made a
    // text tab, so the other transformed tab deleted below is one too.
    let other = made(&tabs)
        .into_iter()
        .find(|r| r.tab_id != text.tab_id)
        .unwrap();
    let version = e.read_envelope(id).await.version;
    let jobs = prepare_jobs(&e);

    let body = json!({"textTabs": [by_id(text.tab_id, json!({"value": "Bob"}))]});
    let (status, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec![""]);
    assert_eq!(
        row_of(&tabs_of(&e, id).await, text.tab_id).unwrap().value,
        "Bob"
    );
    assert_eq!(e.read_envelope(id).await.version, version + 1);
    assert_eq!(
        prep_of(&e, id, 1).await.prepared_build.as_deref(),
        Some(TEST_BUILD)
    );
    assert_eq!(prepare_jobs(&e), jobs);

    let body = json!({"textTabs": [by_id(other.tab_id, json!({}))]});
    let (status, got) = remove_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec![""]);
    assert!(row_of(&tabs_of(&e, id).await, other.tab_id).is_none());
    assert_eq!(e.read_envelope(id).await.version, version + 2);
    assert_eq!(
        prep_of(&e, id, 1).await.prepared_build.as_deref(),
        Some(TEST_BUILD)
    );
    assert_eq!(prepare_jobs(&e), jobs);
}

#[tokio::test]
async fn sender_tab_edit_remakes_transformed() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut sender = fixed("10", "20");
    sender["tabLabel"] = json!("sender");
    let id = transformed_draft(&e, &token, json!({"textTabs": [sender]})).await;
    let sender_id = with_origin(&tabs_of(&e, id).await, TabOrigin::Fixed)[0].tab_id;

    // Edit a transformed tab, then `change` the sender tab: the transformed
    // tabs are made again, the edit lost.
    for change in ["value", "delete"] {
        let before = made(&tabs_of(&e, id).await);
        let text = made_of(&before, TabType::Text);
        let body = json!({"textTabs": [by_id(text.tab_id, json!({"value": "Bob"}))]});
        let (status, got) = put_tabs(&e, &token, id, "1", &body).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        assert_eq!(codes(&got, "textTabs"), vec![""]);

        let body = json!({"textTabs": [by_id(sender_id, json!({"value": "x"}))]});
        let (status, got) = if change == "value" {
            put_tabs(&e, &token, id, "1", &body).await
        } else {
            remove_tabs(&e, &token, id, "1", &body).await
        };
        assert_eq!(status, StatusCode::OK, "{got}");
        assert_eq!(codes(&got, "textTabs"), vec![""]);
        assert_eq!(prep_of(&e, id, 1).await.prepared_build, None);
        all_ok(&e.run_jobs().await);

        let after = made(&tabs_of(&e, id).await);
        assert_eq!(after.len(), before.len());
        for tab in &after {
            assert!(row_of(&before, tab.tab_id).is_none(), "{tab:?}");
        }
        let again = made_of(&after, TabType::Text);
        assert_eq!(again.label, text.label);
        assert_eq!(again.value, text.value);
    }
}

// ------------------------------------------------------------ radio groups

/// Risk review of WO-166: a `PUT` never leaves a group with two radios
/// selected. A radio listed but failed, one an earlier item changed, and
/// one an earlier item's choice deselected are all left deselected when
/// another radio is chosen; the last may still be named by a later item.
#[tokio::test]
async fn put_keeps_one_selected_radio() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut first = radio("1", "10", "10", "a");
    first["selected"] = json!("true");
    let radios = json!([first, radio("1", "40", "10", "b")]);
    let tabs = json!({"radioGroupTabs": [group("g", "1", radios)]});
    let documents = vec![inline_doc(1, &letter_hello())];
    let id = e
        .create_envelope(&token, &definition("created", documents, tabs))
        .await;
    // Prepared: the pages are stored, so a move is checked at once.
    all_ok(&e.run_jobs().await);
    let tabs = tabs_of(&e, id).await;
    let g = group_row(&tabs, "g", 1).unwrap();
    let ab = radios_of(&tabs, &g);
    let (a, b) = (ab[0].tab_id.to_string(), ab[1].tab_id.to_string());
    assert_eq!(ab[0].props.selected, Some(true));
    let selected = |tabs: &[TabRow]| -> Vec<Option<bool>> {
        radios_of(tabs, &g)
            .iter()
            .map(|r| r.props.selected)
            .collect()
    };

    // A listed but off its page, b chosen: a fails, and is deselected.
    let item = group(
        "g",
        "1",
        json!([{"tabId": a, "xPosition": "700"}, {"tabId": b, "selected": "true"}]),
    );
    let (status, got) = put_tabs(&e, &token, id, "1", &json!({"radioGroupTabs": [item]})).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(radio_codes(&got, 0), vec!["INVALID_REQUEST_PARAMETER", ""]);
    let after = tabs_of(&e, id).await;
    assert_eq!(selected(&after), vec![Some(false), Some(true)]);
    assert_eq!(row_of(&after, &a).unwrap().position, ab[0].position);

    // An earlier item changes b's value, a later one chooses a: b keeps the
    // new value and is deselected.
    let one = group("g", "1", json!([{"tabId": b, "value": "b2"}]));
    let two = group("g", "1", json!([{"tabId": a, "selected": "true"}]));
    let body = json!({"radioGroupTabs": [one, two]});
    let (status, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(radio_codes(&got, 0), vec![""]);
    assert_eq!(radio_codes(&got, 1), vec![""]);
    let after = tabs_of(&e, id).await;
    assert_eq!(selected(&after), vec![Some(true), Some(false)]);
    assert_eq!(row_of(&after, &b).unwrap().value, "b2");

    // An earlier item chooses b, deselecting a; a later item names a: found,
    // changed, and still deselected.
    let one = group("g", "1", json!([{"tabId": b, "selected": "true"}]));
    let two = group("g", "1", json!([{"tabId": a, "value": "a2"}]));
    let body = json!({"radioGroupTabs": [one, two]});
    let (status, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(radio_codes(&got, 0), vec![""]);
    assert_eq!(radio_codes(&got, 1), vec![""]);
    let after = tabs_of(&e, id).await;
    assert_eq!(selected(&after), vec![Some(false), Some(true)]);
    assert_eq!(row_of(&after, &a).unwrap().value, "a2");
}

#[tokio::test]
async fn radio_group_by_name_and_document() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let two = || json!([radio("1", "10", "10", "a"), radio("1", "40", "10", "b")]);
    let tabs = json!({"radioGroupTabs": [group("g", "1", two()), group("g", "2", two())]});
    let documents = vec![
        inline_doc(1, &letter_hello()),
        inline_doc(2, &letter_hello()),
    ];
    let id = e
        .create_envelope(&token, &definition("created", documents, tabs))
        .await;
    let tabs = tabs_of(&e, id).await;
    let one = group_row(&tabs, "g", 1).unwrap();
    let two_group = group_row(&tabs, "g", 2).unwrap();
    let ones = radios_of(&tabs, &one);
    let twos = radios_of(&tabs, &two_group);

    // (g, "2") selecting its radio b: only that group changes.
    let mut chosen = json!({"tabId": twos[1].tab_id.to_string(), "selected": "true"});
    let body = json!({"radioGroupTabs": [group("g", "2", json!([chosen.clone()]))]});
    let (status, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(radio_codes(&got, 0), vec![""]);
    let after = tabs_of(&e, id).await;
    assert_eq!(
        row_of(&after, twos[1].tab_id).unwrap().props.selected,
        Some(true)
    );
    assert_eq!(radios_of(&after, &one), ones);

    // A rename sends the radio under (h, "2"): not found, nothing renamed.
    chosen["selected"] = json!("false");
    let body = json!({"radioGroupTabs": [group("h", "2", json!([chosen]))]});
    let (status, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(radio_codes(&got, 0), vec![NOT_HELD]);
    assert!(group_row(&tabs_of(&e, id).await, "g", 2).is_some());
    assert!(group_row(&tabs_of(&e, id).await, "h", 2).is_none());

    // (g, "3") and an unknown name: not found on each radio, the message
    // naming the item's path and not the name sent.
    let unknown = "MARKER-g-11";
    let listed = || json!([{"tabId": ones[0].tab_id.to_string()}, {"tabId": UNKNOWN_ID}]);
    for (name, document) in [("g", "3"), (unknown, "1")] {
        let body = json!({"radioGroupTabs": [group(name, document, listed())]});
        let before = tabs_of(&e, id).await;
        for method in [Method::PUT, Method::DELETE] {
            let (status, got) = on_tabs(&e, &token, id, method, "1", Some(&body)).await;
            assert_eq!(status, StatusCode::OK, "{got}");
            assert_eq!(radio_codes(&got, 0), vec![NOT_HELD, NOT_HELD]);
            let message = got["radioGroupTabs"][0]["radios"][0]["errorDetails"]["message"]
                .as_str()
                .unwrap();
            assert!(message.contains("radioGroupTabs[0]"), "{message}");
            assert!(!got.to_string().contains(unknown), "{got}");
            assert_eq!(tabs_of(&e, id).await, before);
        }
    }

    // (g, "2") listing one of its radios: that radio goes, the group stays.
    let body = json!({"radioGroupTabs": [group("g", "2", json!([{"tabId": twos[0].tab_id.to_string()}]))]});
    let (status, got) = remove_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(radio_codes(&got, 0), vec![""]);
    let after = tabs_of(&e, id).await;
    assert!(row_of(&after, twos[0].tab_id).is_none());
    assert_eq!(radios_of(&after, &two_group).len(), 1);

    // (g, "1") listing both: that group goes, the other stays.
    let both = json!([
        {"tabId": ones[0].tab_id.to_string()},
        {"tabId": ones[1].tab_id.to_string()},
    ]);
    let body = json!({"radioGroupTabs": [group("g", "1", both)]});
    let (status, got) = remove_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(radio_codes(&got, 0), vec!["", ""]);
    let after = tabs_of(&e, id).await;
    assert!(group_row(&after, "g", 1).is_none());
    assert!(group_row(&after, "g", 2).is_some());

    // READING: the plan names a `POST` of (g, "1") here as a duplicate, but
    // that group is gone by now; the pair the recipient still holds is
    // (g, "2"), whose `POST` is the duplicate. (g, "1") is added again.
    let body = json!({"radioGroupTabs": [group("g", "2", json!([radio("1", "70", "10", "c")]))]});
    let (status, got) = post_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(radio_codes(&got, 0), vec![BAD]);
    let body = json!({"radioGroupTabs": [group("g", "1", json!([radio("1", "70", "10", "c")]))]});
    let (status, got) = post_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(radio_codes(&got, 0), vec![""]);
    let after = tabs_of(&e, id).await;
    let new_one = group_row(&after, "g", 1).unwrap();
    let foreign = radios_of(&after, &new_one)[0].clone();

    // (g, "2") listing its radio and a radio of another group: not found on
    // the foreign radio alone; its own radio goes, the foreign one stays.
    let mixed = json!([
        {"tabId": twos[1].tab_id.to_string()},
        {"tabId": foreign.tab_id.to_string()},
    ]);
    let body = json!({"radioGroupTabs": [group("g", "2", mixed)]});
    let (status, got) = remove_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(radio_codes(&got, 0), vec!["", NOT_HELD]);
    let after = tabs_of(&e, id).await;
    assert!(row_of(&after, twos[1].tab_id).is_none());
    assert!(row_of(&after, foreign.tab_id).is_some());

    // A group without radios refuses the whole call.
    let body =
        json!({"textTabs": [fixed("10", "100")], "radioGroupTabs": [group("k", "1", json!([]))]});
    let got = post_tabs(&e, &token, id, "1", &body).await;
    assert_code(&got, BAD);
    assert_eq!(tabs_of(&e, id).await, after);
}

#[tokio::test]
async fn radio_group_name_is_exact() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let tabs = json!({"radioGroupTabs": [group("G", "1", json!([radio("1", "10", "10", "a")]))]});
    let id = e
        .create_envelope(
            &token,
            &definition("created", vec![inline_doc(1, &letter_hello())], tabs),
        )
        .await;
    let before = tabs_of(&e, id).await;
    let upper = group_row(&before, "G", 1).unwrap();
    let radio_id = radios_of(&before, &upper)[0].tab_id;
    let body =
        json!({"radioGroupTabs": [group("g", "1", json!([{"tabId": radio_id.to_string()}]))]});
    for method in [Method::PUT, Method::DELETE] {
        let (status, got) = on_tabs(&e, &token, id, method, "1", Some(&body)).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        assert_eq!(radio_codes(&got, 0), vec![NOT_HELD]);
        assert_eq!(tabs_of(&e, id).await, before);
    }
    let body = json!({"radioGroupTabs": [group("g", "1", json!([radio("1", "40", "10", "b")]))]});
    let (status, got) = post_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(radio_codes(&got, 0), vec![""]);
    let after = tabs_of(&e, id).await;
    assert!(group_row(&after, "G", 1).is_some());
    assert!(group_row(&after, "g", 1).is_some());
}

// ---------------------------------------------------------- unplaced anchors

#[tokio::test]
async fn unplaced_anchor_put_and_delete() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let tabs = json!({"signHereTabs": [{"anchorString": "/sn1/"}]});
    let id = e
        .create_envelope(
            &token,
            &definition("created", vec![inline_doc(1, &two_pages())], tabs),
        )
        .await;
    let source = sources_of(&e, id).await[0].source_id;

    let body = json!({"signHereTabs": [by_id(source, json!({"tabLabel": "new"}))]});
    let (status, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "signHereTabs"), vec![""]);
    let item = &got["signHereTabs"][0];
    assert_eq!(item["tabId"], source.to_string());
    assert_eq!(item["tabLabel"], "new");
    assert_eq!(item["anchorString"], "/sn1/");
    assert!(item.get("pageNumber").is_none(), "{got}");
    let sources = sources_of(&e, id).await;
    assert_eq!(sources[0].fields.label, "new");
    assert_eq!(sources[0].state, SourceState::Pending);
    assert_eq!(
        get_tabs(&e, &token, id, "1").await["signHereTabs"][0]["tabLabel"],
        "new"
    );

    let (status, got) = remove_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "signHereTabs"), vec![""]);
    assert_eq!(sources_of(&e, id).await[0].state, SourceState::Deleted);
    assert_eq!(get_tabs(&e, &token, id, "1").await, json!({}));
    all_ok(&e.run_jobs().await);
    assert!(tabs_of(&e, id).await.is_empty());
}

#[tokio::test]
async fn unplaced_anchor_answered_once() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let anchored_radio = json!([{"anchorString": "/sn1/", "value": "a"}]);
    let tabs = json!({
        "signHereTabs": [{"anchorString": "/sn1/"}],
        "radioGroupTabs": [group("g", "1", anchored_radio)],
    });
    let id = e
        .create_envelope(
            &token,
            &definition("created", vec![inline_doc(1, &two_pages())], tabs),
        )
        .await;

    let first = get_tabs(&e, &token, id, "1").await;
    let signs = first["signHereTabs"].as_array().unwrap();
    assert_eq!(signs.len(), 1, "{first}");
    assert_eq!(signs[0]["anchorString"], "/sn1/");
    for key in ["documentId", "pageNumber", "xPosition", "yPosition"] {
        assert!(signs[0].get(key).is_none(), "{key}: {first}");
    }
    let groups = first["radioGroupTabs"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "{first}");
    assert_eq!(groups[0]["documentId"], "1");
    let radios = groups[0]["radios"].as_array().unwrap();
    assert_eq!(radios.len(), 1, "{first}");
    assert_eq!(radios[0]["anchorString"], "/sn1/");
    for key in ["pageNumber", "xPosition", "yPosition"] {
        assert!(radios[0].get(key).is_none(), "{key}: {first}");
    }

    // Placed, then the document changes: pending again, answered the same.
    all_ok(&e.run_jobs().await);
    assert!(!anchored(&tabs_of(&e, id).await).is_empty());
    replace_document(&e, &token, id, 1, &two_pages()).await;
    assert_eq!(get_tabs(&e, &token, id, "1").await, first);
}

#[tokio::test]
async fn tab_does_not_exist_hides_request_text() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(
            &token,
            &definition(
                "created",
                vec![inline_doc(1, &letter_hello())],
                json!({"textTabs": [fixed("10", "20")]}),
            ),
        )
        .await;
    let body = json!({"textTabs": [{"tabId": "MARKER-12"}]});
    let (status, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec![NOT_HELD]);
    let text = got.to_string();
    assert!(text.contains("textTabs[0]"), "{text}");
    assert!(!text.contains("MARKER-12"), "{text}");
}

#[tokio::test]
async fn delete_tabs() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let radios = json!([radio("1", "10", "10", "a"), radio("1", "40", "10", "b")]);
    let tabs =
        json!({"textTabs": [fixed("10", "100")], "radioGroupTabs": [group("g", "1", radios)]});
    let id = e
        .create_envelope(
            &token,
            &definition("created", vec![inline_doc(1, &letter_hello())], tabs),
        )
        .await;
    let before = tabs_of(&e, id).await;
    let text = before
        .iter()
        .find(|t| t.tab_type == TabKind::Tab(TabType::Text))
        .unwrap()
        .clone();
    let g = group_row(&before, "g", 1).unwrap();
    let pair = radios_of(&before, &g);
    let records = e.audit_records(id).await.len();

    // By ID; a radio alone; an unknown ID.
    let body = json!({
        "textTabs": [by_id(text.tab_id, json!({})), by_id(UNKNOWN_ID, json!({}))],
        "radioGroupTabs": [group("g", "1", json!([{"tabId": pair[0].tab_id.to_string()}]))],
    });
    let (status, got) = remove_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec!["", NOT_HELD]);
    assert_eq!(radio_codes(&got, 0), vec![""]);
    assert_eq!(got["textTabs"][0]["tabId"], text.tab_id.to_string());
    let after = tabs_of(&e, id).await;
    assert!(row_of(&after, text.tab_id).is_none());
    assert!(row_of(&after, pair[0].tab_id).is_none());
    assert!(row_of(&after, pair[1].tab_id).is_some());
    assert!(group_row(&after, "g", 1).is_some());
    let events = e.audit_after(id, records).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].0, "delete_tabs");
    let listed: Vec<&str> = events[0].1["tabs"].split(',').collect();
    assert_eq!(
        listed,
        vec![
            format!("{}:text", text.tab_id).as_str(),
            format!("{}:radio", pair[0].tab_id).as_str(),
        ]
    );
}

// ----------------------------------------------------------- after the send

#[tokio::test]
async fn after_send_only_created_recipients() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(
            &token,
            &later("sent", vec![inline_doc(1, &letter_hello())], json!({})),
        )
        .await;
    let recipients = e.read_recipients(id).await;
    let status_of = |n: u32| {
        recipients
            .iter()
            .find(|r| r.recipient_id == n)
            .unwrap()
            .status
    };
    assert_eq!(status_of(1), RecipientStatus::Sent);
    assert_eq!(status_of(2), RecipientStatus::Created);
    let body = json!({"textTabs": [fixed("10", "20")]});

    let (status, got) = post_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec![INVALID_STATUS]);
    assert!(tabs_of(&e, id).await.is_empty());

    let (status, got) = post_tabs(&e, &token, id, "2", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec![""]);
    let tabs = tabs_of(&e, id).await;
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].recipient_id, 2);

    put_envelope(
        &e,
        &token,
        id,
        &json!({"status": "voided", "voidedReason": "why"}),
    )
    .await;
    let got = post_tabs(&e, &token, id, "2", &body).await;
    assert_code(&got, INVALID_STATUS);
    assert_eq!(tabs_of(&e, id).await, tabs);
}

#[tokio::test]
async fn after_send_anchor_inline() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(
            &token,
            &later("sent", vec![inline_doc(1, &two_pages())], json!({})),
        )
        .await;
    let body = json!({"signHereTabs": [{"anchorString": "/sn1/"}]});
    let (status, got) = post_tabs(&e, &token, id, "2", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(codes(&got, "signHereTabs"), vec![""]);
    let placed = anchored(&tabs_of(&e, id).await);
    assert_eq!(placed.len(), 2, "{placed:?}");
    let pages: BTreeSet<u32> = placed.iter().map(|t| t.position.unwrap().page).collect();
    assert_eq!(pages, BTreeSet::from([1, 2]));
    assert!(placed.iter().all(|t| t.recipient_id == 2));
    let sources = sources_of(&e, id).await;
    assert_eq!(sources[0].state, SourceState::Placed);
    assert_eq!(placed[0].tab_id, sources[0].source_id);
}

#[tokio::test]
async fn after_send_anchor_not_found_fails_item() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(
            &token,
            &later("sent", vec![inline_doc(1, &two_pages())], json!({})),
        )
        .await;
    let body = json!({"signHereTabs": [{"anchorString": "/zz/"}, fixed("10", "20")]});
    let (status, got) = post_tabs(&e, &token, id, "2", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(
        codes(&got, "signHereTabs"),
        vec!["ANCHOR_TAB_STRING_NOT_FOUND", ""]
    );
    let tabs = tabs_of(&e, id).await;
    assert_eq!(tabs.len(), 1, "{tabs:?}");
    assert_eq!(tabs[0].origin, TabOrigin::Fixed);
    assert!(sources_of(&e, id).await.is_empty());
}

#[tokio::test]
async fn after_send_fixed_tab_on_doc_without_pages() {
    let renderer = ScriptedRenderer::by_call(ok_reply);
    let e = scripted_env(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(
            &token,
            &later("sent", vec![inline_doc(1, &letter_hello())], json!({})),
        )
        .await;
    forget_pages(&e, id, 1).await;
    let seen = renderer.requests().len();

    let body = json!({"textTabs": [fixed("700", "20")]});
    let (status, got) = post_tabs(&e, &token, id, "2", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec![BAD]);
    assert!(tabs_of(&e, id).await.is_empty());
    assert_eq!(pages_of(&e, id, 1).await.len(), 1);

    let body = json!({"textTabs": [fixed("100", "20")]});
    let (status, got) = post_tabs(&e, &token, id, "2", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec![""]);
    assert_eq!(tabs_of(&e, id).await.len(), 1);
    let requests = renderer.requests().split_off(seen);
    assert_eq!(requests.len(), 1);
    assert_no_send_checks(&requests);
}

#[tokio::test]
async fn after_send_put_on_doc_without_pages() {
    let renderer = ScriptedRenderer::by_call(ok_reply);
    let e = scripted_env(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let documents = vec![
        inline_doc(1, &letter_hello()),
        inline_doc(2, &letter_hello()),
    ];
    let id = e
        .create_envelope(&token, &later("sent", documents, json!({})))
        .await;
    forget_pages(&e, id, 1).await;
    forget_pages(&e, id, 2).await;
    let seen = renderer.requests().len();

    let body = json!({"textTabs": [fixed("10", "20")]});
    let (status, got) = post_tabs(&e, &token, id, "2", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec![""]);
    assert!(!pages_of(&e, id, 1).await.is_empty());
    assert!(pages_of(&e, id, 2).await.is_empty());
    let before = tabs_of(&e, id).await;
    let tab = before[0].clone();

    let moved = |x: &str| json!({"textTabs": [by_id(tab.tab_id, json!({"documentId": "2", "xPosition": x}))]});
    let (status, got) = put_tabs(&e, &token, id, "2", &moved("700")).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec![BAD]);
    assert_eq!(tabs_of(&e, id).await, before);
    assert_eq!(pages_of(&e, id, 2).await.len(), 1);

    let (status, got) = put_tabs(&e, &token, id, "2", &moved("100")).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec![""]);
    let row = row_of(&tabs_of(&e, id).await, tab.tab_id).unwrap();
    assert_eq!(row.document_id, Some(2));
    assert_eq!(row.position.unwrap().x, 100);
    let requests = renderer.requests().split_off(seen);
    assert_eq!(requests.len(), 2);
    assert_no_send_checks(&requests);
}

#[tokio::test]
async fn after_send_concurrent_post_fails() {
    let renderer = ScriptedRenderer::by_call(ok_reply);
    let e = scripted_env(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let documents = vec![
        inline_doc(1, &letter_hello()),
        inline_doc(2, &letter_hello()),
    ];
    let id = e
        .create_envelope(&token, &later("sent", documents, json!({})))
        .await;
    // Document 1 as sent before this plan; document 2 keeps its pages, so
    // the second call needs no worker request.
    forget_pages(&e, id, 1).await;
    let version = e.read_envelope(id).await.version;
    let second = json!({"textTabs": [fixed_on("2", "1", "30", "40")]});
    let meanwhile = e.later_request(
        (Method::POST, "/recipients/2/tabs"),
        id,
        &token,
        time::Duration::ZERO,
        &second,
    );
    renderer.before_next(meanwhile);

    let first = json!({"signHereTabs": [
        {"anchorString": "/sn1/", "anchorIgnoreIfNotPresent": "true"},
        fixed("10", "20"),
    ]});
    let got = post_tabs(&e, &token, id, "2", &first).await;
    assert_code(&got, INVALID_STATUS);

    // Only the second call's tab and write.
    assert_eq!(e.read_envelope(id).await.version, version + 1);
    let tabs = tabs_of(&e, id).await;
    assert_eq!(tabs.len(), 1, "{tabs:?}");
    assert_eq!(tabs[0].tab_type, TabKind::Tab(TabType::Text));
    assert_eq!(tabs[0].document_id, Some(2));
    assert!(sources_of(&e, id).await.is_empty());
    assert!(pages_of(&e, id, 1).await.is_empty());
}

// ------------------------------------------------------------------ reads

#[tokio::test]
async fn document_tabs_page_numbers() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let tabs = json!({
        "textTabs": [fixed_on("1", "1", "10", "20"), fixed_on("1", "2", "10", "20")],
        "radioGroupTabs": [
            group("g", "1", json!([radio("1", "10", "10", "a"), radio("2", "10", "10", "b")])),
            group("h", "1", json!([radio("1", "40", "10", "a"), radio("1", "70", "10", "b")])),
        ],
    });
    let id = e
        .create_envelope(
            &token,
            &definition("created", vec![inline_doc(1, &two_pages())], tabs),
        )
        .await;

    let (status, two) = document_tabs(&e, &token, id, "1", "?page_numbers=2").await;
    assert_eq!(status, StatusCode::OK, "{two}");
    let texts = two["textTabs"].as_array().unwrap();
    assert_eq!(texts.len(), 1, "{two}");
    assert_eq!(texts[0]["pageNumber"], "2");
    let groups = two["radioGroupTabs"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "{two}");
    assert_eq!(groups[0]["groupName"], "g");
    let radios = groups[0]["radios"].as_array().unwrap();
    assert_eq!(radios.len(), 1, "{two}");
    assert_eq!(radios[0]["pageNumber"], "2");

    let (status, both) = document_tabs(&e, &token, id, "1", "?page_numbers=1,2").await;
    assert_eq!(status, StatusCode::OK, "{both}");
    assert_eq!(both["textTabs"].as_array().unwrap().len(), 2, "{both}");
    let groups = both["radioGroupTabs"].as_array().unwrap();
    assert_eq!(groups.len(), 2, "{both}");
    assert!(
        groups
            .iter()
            .all(|g| g["radios"].as_array().unwrap().len() == 2)
    );
    let (status, all) = document_tabs(&e, &token, id, "1", "").await;
    assert_eq!(status, StatusCode::OK, "{all}");
    assert_eq!(all, both);

    for query in ["0", "a", "1,"] {
        let got = document_tabs(&e, &token, id, "1", &format!("?page_numbers={query}")).await;
        assert_code(&got, BAD);
    }
    let got = document_tabs(&e, &token, id, "9", "").await;
    assert_code(&got, "DOCUMENT_DOES_NOT_EXIST");
    let (status, got) = on_tabs(&e, &token, id, Method::GET, "9", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{got}");
    assert_eq!(error_code(&got), "INVALID_RECIPIENT_ID");
}

// ------------------------------------------------------- limits and audit

#[tokio::test]
async fn tab_limits_on_calls() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let draft = || definition("created", vec![inline_doc(1, &letter_hello())], json!({}));
    let id = e.create_envelope(&token, &draft()).await;
    let path = account_path(e.a.id, &format!("/envelopes/{id}/recipients/1/tabs"));
    let items = |n: usize| -> Value {
        let tabs: Vec<Value> = (0..n)
            .map(|i| fixed(&(i % 500).to_string(), "20"))
            .collect();
        json!({"textTabs": tabs})
    };
    let post = |body: Value| {
        let (e, path, token) = (&e, path.clone(), token.clone());
        async move {
            let op = "Recipients_PostRecipientTabs";
            let (status, _, got) = e
                .call_large(op, Method::POST, &path, Some(&token), Some(&body))
                .await;
            (status, got)
        }
    };

    // 1000 items in one call; 1001 refuse it.
    let (status, got) = post(items(1000)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(codes(&got, "textTabs").iter().all(|c| c.is_empty()));
    let got = post(items(1001)).await;
    assert_code(&got, BAD);
    assert_eq!(tabs_of(&e, id).await.len(), 1000);

    // At 10,000 tabs, one more fails its item.
    for _ in 0..9 {
        let (status, _) = post(items(1000)).await;
        assert_eq!(status, StatusCode::CREATED);
    }
    assert_eq!(tabs_of(&e, id).await.len(), 10_000);
    let (status, got) = post(items(1)).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(codes(&got, "textTabs"), vec![BAD]);
    assert_eq!(tabs_of(&e, id).await.len(), 10_000);

    // A body of exactly `TABS_BODY_LIMIT` is read; one byte more is not.
    let id = e.create_envelope(&token, &draft()).await;
    let path = account_path(e.a.id, &format!("/envelopes/{id}/recipients/1/tabs"));
    let padded = |len: usize| {
        let mut body = json!({"pad": "", "textTabs": [fixed("10", "20")]});
        let base = serde_json::to_vec(&body).unwrap().len();
        body["pad"] = json!("x".repeat(len - base));
        assert_eq!(serde_json::to_vec(&body).unwrap().len(), len);
        body
    };
    let op = "Recipients_PostRecipientTabs";
    let body = padded(TABS_BODY_LIMIT);
    let (status, _, got) = e
        .call_large(op, Method::POST, &path, Some(&token), Some(&body))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    let body = padded(TABS_BODY_LIMIT + 1);
    let (status, _, got) = e
        .call_large(op, Method::POST, &path, Some(&token), Some(&body))
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(error_code(&got), "REQUEST_TOO_LARGE");
    assert_eq!(tabs_of(&e, id).await.len(), 1);

    // `POST …/recipients` keeps its limit.
    let mut body = json!({"signers": [person(3, 1)]});
    body["pad"] = json!("x".repeat(1 << 20));
    let op = ("Recipients_PostRecipients", Method::POST);
    let (status, got) = e
        .on_envelope(op, id, "/recipients", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(error_code(&got), "REQUEST_TOO_LARGE");
}

#[tokio::test]
async fn tab_audit_one_event_per_call() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(
            &token,
            &definition("created", vec![inline_doc(1, &letter_hello())], json!({})),
        )
        .await;
    let records = e.audit_records(id).await.len();
    let body = json!({
        "textTabs": [fixed("10", "20"), fixed("10", "60")],
        "signHereTabs": [fixed("10", "100")],
    });
    let (status, got) = post_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    let events = e.audit_after(id, records).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].0, "add_tabs");
    let keys: Vec<&str> = events[0].1.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["recipient_id", "tabs"]);
    let listed: BTreeSet<String> = events[0].1["tabs"].split(',').map(str::to_owned).collect();
    let stored: BTreeSet<String> = tabs_of(&e, id)
        .await
        .iter()
        .map(|t| {
            let TabKind::Tab(kind) = t.tab_type else {
                panic!("{t:?}");
            };
            format!("{}:{}", t.tab_id, kind.type_name())
        })
        .collect();
    assert_eq!(stored.len(), 3);
    assert_eq!(listed, stored);
}

#[tokio::test]
async fn concurrent_tab_writes_one_wins_each_turn() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(
            &token,
            &definition("created", vec![inline_doc(1, &letter_hello())], json!({})),
        )
        .await;
    let version = e.read_envelope(id).await.version;
    let records = e.audit_records(id).await.len();
    let one = json!({"textTabs": [fixed("10", "20")]});
    let two = json!({"textTabs": [fixed("10", "60")]});
    let (a, b) = tokio::join!(
        post_tabs(&e, &token, id, "1", &one),
        post_tabs(&e, &token, id, "2", &two),
    );
    assert_eq!(a.0, StatusCode::CREATED, "{}", a.1);
    assert_eq!(b.0, StatusCode::CREATED, "{}", b.1);
    assert_eq!(tabs_of(&e, id).await.len(), 2);
    let events = e.audit_after(id, records).await;
    let added = events.iter().filter(|(a, _)| a == "add_tabs").count();
    assert_eq!(added, 2, "{events:?}");
    assert_eq!(e.read_envelope(id).await.version, version + 2);
}

// ----------------------------------------------------------------- include

#[tokio::test]
async fn include_tabs_alone_changes_nothing() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(
            &token,
            &definition(
                "created",
                vec![inline_doc(1, &letter_hello())],
                json!({"textTabs": [fixed("10", "20")]}),
            ),
        )
        .await;
    let got = get_envelope(&e, &token, id, "?include=tabs").await;
    assert!(got.get("recipients").is_none(), "{got}");
    assert_eq!(got, get_envelope(&e, &token, id, "").await);
}

#[tokio::test]
async fn include_tabs_echo_stores_nothing_twice() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let radios = json!([radio("1", "10", "10", "a"), radio("1", "40", "10", "b")]);
    let tabs = json!({
        "textTabs": [fixed("10", "100")],
        "signHereTabs": [{"anchorString": "/sn1/"}],
        "radioGroupTabs": [group("g", "1", radios)],
    });
    let id = e
        .create_envelope(
            &token,
            &later("created", vec![inline_doc(1, &two_pages())], tabs),
        )
        .await;
    assert_eq!(sources_of(&e, id).await[0].state, SourceState::Pending);

    // Sends signer 1 back as `include_tabs=true` answers it, with `change`.
    let echo = |change: fn(&mut Value)| {
        let e = &e;
        let token = token.clone();
        async move {
            let listed = recipients_with_tabs(e, &token, id).await;
            let mut one = signer(&listed["signers"], "1").clone();
            assert!(one.get("tabs").is_some(), "{listed}");
            change(&mut one);
            let body = json!({"signers": [one]});
            let op = ("Recipients_PutRecipients", Method::PUT);
            let (status, got) = e
                .on_envelope(op, id, "/recipients", &token, Some(&body))
                .await;
            assert_eq!(status, StatusCode::OK, "{got}");
            assert_eq!(codes(&got, "recipientUpdateResults"), vec![""]);
        }
    };

    let before = get_tabs(&e, &token, id, "1").await;
    echo(|one| one["name"] = json!("A new name")).await;
    assert_eq!(get_tabs(&e, &token, id, "1").await, before);
    let rows = tabs_of(&e, id).await;
    assert_eq!(rows.len(), 4, "{rows:?}");
    assert_eq!(sources_of(&e, id).await.len(), 1);

    put_envelope(&e, &token, id, &json!({"status": "sent"})).await;
    let recipients = e.read_recipients(id).await;
    let one = recipients.iter().find(|r| r.recipient_id == 1).unwrap();
    assert_eq!(one.status, RecipientStatus::Sent);
    let before = get_tabs(&e, &token, id, "1").await;
    echo(|one| one["email"] = json!("changed@example.test")).await;
    let recipients = e.read_recipients(id).await;
    let one = recipients.iter().find(|r| r.recipient_id == 1).unwrap();
    assert_eq!(one.email, "changed@example.test");
    assert_eq!(get_tabs(&e, &token, id, "1").await, before);
}

// --------------------------------------------------------------- form data

/// `GET …/envelopes/{id}/form_data`.
async fn form_data(e: &Env, token: &str, id: EnvelopeId) -> (StatusCode, Value) {
    let op = ("FormData_GetFormData", Method::GET);
    e.on_envelope(op, id, "/form_data", token, None).await
}

/// `GET …/envelopes/{id}/form_data`, which must succeed.
async fn form_data_ok(e: &Env, token: &str, id: EnvelopeId) -> Value {
    let (status, body) = form_data(e, token, id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// `GET …/recipients`, which must succeed.
async fn listed_recipients(e: &Env, token: &str, id: EnvelopeId) -> Value {
    let op = ("Recipients_GetRecipients", Method::GET);
    let (status, body) = e.on_envelope(op, id, "/recipients", token, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// The keys of a JSON object.
fn keys(value: &Value) -> BTreeSet<&str> {
    value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect()
}

/// The item of `recipientFormData` of `recipient_id`.
fn form_recipient<'a>(got: &'a Value, recipient_id: &str) -> &'a Value {
    got["recipientFormData"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["recipientId"] == recipient_id)
        .unwrap()
}

/// The `formData` items of `recipient_id`.
fn form_items(got: &Value, recipient_id: &str) -> Vec<Value> {
    form_recipient(got, recipient_id)["formData"]
        .as_array()
        .unwrap()
        .clone()
}

/// A fixed tab on page 1 of document 1 at x 100 and `y`, with `fields`.
fn fixed_with(y: &str, fields: Value) -> Value {
    let mut tab = fixed("100", y);
    for (key, value) in fields.as_object().unwrap() {
        tab[key.as_str()] = value.clone();
    }
    tab
}

/// The name each item of `GET …/recipients/{id}/tabs` stands for, list by
/// list in the order of `TabType::ALL`: a tab's `tabLabel`, a group's
/// `groupName`.
fn names_of(read: &Value) -> Vec<Value> {
    TabType::ALL
        .iter()
        .flat_map(|t| {
            read.get(t.list_name())
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .map(|tab| match tab.get("groupName") {
            Some(name) => name.clone(),
            None => tab["tabLabel"].clone(),
        })
        .collect()
}

#[tokio::test]
async fn form_data_answers_stored_values() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut one = person(1, 1);
    one["tabs"] = json!({
        "signHereTabs": [fixed("100", "100")],
        "textTabs": [fixed_with("140", json!({"tabLabel": "company_name", "value": "Acme"}))],
        "checkboxTabs": [
            fixed_with("180", json!({"tabLabel": "agree", "selected": "true"})),
            fixed_with("220", json!({"tabLabel": "optin"})),
        ],
        "radioGroupTabs": [group("plan", "1", json!([
            radio("1", "100", "260", "a"),
            {"pageNumber": "1", "xPosition": "100", "yPosition": "300", "value": "b",
             "selected": "true"},
        ]))],
        "listTabs": [fixed_with("340", json!({"tabLabel": "colour", "listItems": [
            {"text": "Red", "value": "r"},
            {"text": "Blue", "value": "b", "selected": "true"},
        ]}))],
        "numericalTabs": [fixed_with("380", json!({
            "tabLabel": "amount", "numericalValue": "-50000", "validationType": "currency",
        }))],
    });
    let definition = json!({
        "status": "created",
        "emailSubject": "Form data",
        "documents": [inline_doc(1, &letter_hello())],
        "recipients": {"signers": [one], "carbonCopies": [person(2, 2)]},
    });
    let id = e.create_envelope(&token, &definition).await;

    let got = form_data_ok(&e, &token, id).await;
    assert_eq!(
        keys(&got),
        BTreeSet::from([
            "envelopeId",
            "emailSubject",
            "status",
            "recipientFormData",
            "formData",
        ]),
        "{got}"
    );
    let envelope = get_envelope(&e, &token, id, "").await;
    assert_eq!(got["envelopeId"], id.to_string());
    assert_eq!(got["emailSubject"], envelope["emailSubject"]);
    assert_eq!(got["emailSubject"], "Form data");
    assert_eq!(got["status"], envelope["status"]);
    assert_eq!(got["status"], "created");
    assert!(got.get("sentDateTime").is_none(), "{got}");
    assert!(got.get("prefillFormData").is_none(), "{got}");

    // Recipient 1, then recipient 2, as `GET …/recipients` answers them.
    let listed = listed_recipients(&e, &token, id).await;
    let people = got["recipientFormData"].as_array().unwrap();
    assert_eq!(people.len(), 2, "{got}");
    let answered = [signer(&listed["signers"], "1"), &listed["carbonCopies"][0]];
    for (item, from) in people.iter().zip(answered) {
        assert_eq!(
            keys(item),
            BTreeSet::from(["recipientId", "name", "email", "formData"]),
            "{item}"
        );
        assert_eq!(item["recipientId"], from["recipientId"]);
        assert_eq!(item["name"], from["name"]);
        assert_eq!(item["email"], from["email"]);
    }
    assert_eq!(people[0]["recipientId"], "1");
    assert_eq!(people[1]["recipientId"], "2");
    assert_eq!(people[1]["formData"], json!([]));

    let expected = json!([
        {"name": "signHere", "value": "", "originalValue": ""},
        {"name": "company_name", "value": "Acme", "originalValue": "Acme"},
        {"name": "amount", "value": "($50,000.00)", "originalValue": "($50,000.00)",
         "numericalValue": "-50,000.00", "originalNumericalValue": "-50,000.00"},
        {"name": "agree", "value": "true", "originalValue": "true"},
        {"name": "optin", "value": "false", "originalValue": "false"},
        {"name": "plan", "value": "b", "originalValue": "b"},
        {"name": "colour", "value": "b", "originalValue": "b", "listSelectedValue": "b"},
    ]);
    assert_eq!(people[0]["formData"], expected);
    // The same names, in the same order, as `GET …/recipients/1/tabs`.
    let names: Vec<Value> = form_items(&got, "1")
        .iter()
        .map(|item| item["name"].clone())
        .collect();
    assert_eq!(names, names_of(&get_tabs(&e, &token, id, "1").await));
    // Recipient 1's items, then recipient 2's (none).
    assert_eq!(got["formData"], expected);
}

/// Once the signer has finished, the tabs and the form data hold what they
/// entered, and the form data also what the sender had set.
#[tokio::test]
async fn form_data_keeps_the_senders_values() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut one = person(1, 1);
    one["tabs"] = json!({
        "signHereTabs": [fixed("100", "100")],
        "companyTabs": [fixed_with("120", json!({"tabLabel": "firm"}))],
        "textTabs": [
            fixed_with("140", json!({"tabLabel": "t", "value": "Acme"})),
            fixed_with("150", json!({"tabLabel": "left", "value": "as sent"})),
            fixed_with("160", json!({"tabLabel": "cleared", "value": "Acme"})),
        ],
        "checkboxTabs": [fixed_with("180", json!({"tabLabel": "agree", "selected": "true"}))],
        "radioGroupTabs": [group("plan", "1", json!([
            radio("1", "100", "260", "a"),
            {"pageNumber": "1", "xPosition": "100", "yPosition": "300", "value": "b",
             "selected": "true"},
        ]))],
        "listTabs": [fixed_with("340", json!({"tabLabel": "colour", "listItems": [
            {"text": "Red", "value": "r"},
            {"text": "Blue", "value": "b", "selected": "true"},
        ]}))],
        "numericalTabs": [
            fixed_with("380", json!({
                "tabLabel": "amount", "numericalValue": "-50000", "validationType": "currency",
            })),
            fixed_with("400", json!({"tabLabel": "none", "validationType": "currency"})),
        ],
    });
    let definition = json!({
        "status": "sent",
        "emailSubject": "Form data",
        "documents": [inline_doc(1, &letter_hello())],
        "recipients": {"signers": [one]},
    });
    let id = e.create_envelope(&token, &definition).await;

    // The signer's finish, as the signing pages will write it.
    let writer = signer_writer(&e, id, 1).await;
    let target = Target::new(&e.api, &writer, id, None);
    let (now, adoption) = (target.now, uuid::Uuid::new_v4());
    write_envelope(&target, Retry::Fresh, |fresh| {
        Ok(Change::new(
            apply(&fresh.state(), &Action::Delivered { recipient_id: 1 }, now).unwrap(),
            (),
        ))
    })
    .await
    .unwrap();
    let written = write_envelope(&target, Retry::Fresh, |fresh: &Fresh| {
        let of = |label: &str| {
            let named = |t: &&TabRow| t.label == label || t.props.group_name == label;
            fresh.tabs.iter().find(named).unwrap().tab_id.0
        };
        let text = |t: &str| fields::Value::Text(t.to_owned());
        let values = BTreeMap::from([
            (of("signHere"), fields::Value::Adopted(adoption)),
            (of("firm"), text("Example Ltd")),
            (of("t"), text("Mine")),
            (of("cleared"), text("")),
            (of("agree"), fields::Value::Checked(false)),
            (
                of("plan"),
                text(
                    &fresh
                        .tabs
                        .iter()
                        .find(|r| {
                            r.parent_tab_id.map(|p| p.0) == Some(of("plan")) && r.value == "a"
                        })
                        .unwrap()
                        .tab_id
                        .to_string(),
                ),
            ),
            (of("colour"), text("0")),
            (of("amount"), text("1234.5")),
            (of("none"), text("-1")),
        ]);
        let opened = Action::Completed { recipient_id: 1 };
        let next = apply(&fresh.state(), &opened, now).unwrap();
        let mut change = Change::new(next, ());
        change.signing = Some(SigningChange {
            recipient: fresh.recipients[0].clone(),
            values: Some(values),
            session: SessionChange::End,
        });
        Ok(change)
    })
    .await;
    assert!(written.is_ok(), "{written:?}");

    let expected = json!([
        {"name": "signHere", "value": "", "originalValue": ""},
        {"name": "firm", "value": "Example Ltd", "originalValue": ""},
        {"name": "t", "value": "Mine", "originalValue": "Acme"},
        {"name": "left", "value": "as sent", "originalValue": "as sent"},
        {"name": "cleared", "value": "", "originalValue": "Acme"},
        {"name": "amount", "value": "$1,234.50", "originalValue": "($50,000.00)",
         "numericalValue": "1,234.50", "originalNumericalValue": "-50,000.00"},
        {"name": "none", "value": "($1.00)", "originalValue": "",
         "numericalValue": "-1.00", "originalNumericalValue": ""},
        {"name": "agree", "value": "false", "originalValue": "true"},
        {"name": "plan", "value": "a", "originalValue": "b"},
        {"name": "colour", "value": "r", "originalValue": "b", "listSelectedValue": "r"},
    ]);
    let got = form_data_ok(&e, &token, id).await;
    assert_eq!(got["formData"], expected);
    // No answer shows which adoption a field holds.
    let tabs = get_tabs(&e, &token, id, "1").await;
    assert!(!tabs.to_string().contains(&adoption.to_string()), "{tabs}");
}

#[tokio::test]
async fn form_data_recipients_in_listed_order() {
    // A carbon copy with the lowest ID and routing order, then two signers
    // with tabs: `GET …/recipients` answers the signers first, so neither
    // the store's order nor the order of IDs gives this answer.
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut two = person(2, 2);
    two["tabs"] = json!({
        "textTabs": [fixed_with("100", json!({"tabLabel": "first", "value": "1"}))],
    });
    let mut three = person(3, 3);
    three["tabs"] = json!({
        "textTabs": [fixed_with("140", json!({"tabLabel": "second", "value": "2"}))],
    });
    let definition = json!({
        "status": "created",
        "emailSubject": "Form data order",
        "documents": [inline_doc(1, &letter_hello())],
        "recipients": {"signers": [two, three], "carbonCopies": [person(1, 1)]},
    });
    let id = e.create_envelope(&token, &definition).await;

    let got = form_data_ok(&e, &token, id).await;
    let listed = listed_recipients(&e, &token, id).await;
    let listed_ids: Vec<Value> = listed["signers"]
        .as_array()
        .unwrap()
        .iter()
        .chain(listed["carbonCopies"].as_array().unwrap())
        .map(|r| r["recipientId"].clone())
        .collect();
    let ids: Vec<Value> = got["recipientFormData"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["recipientId"].clone())
        .collect();
    assert_eq!(ids, listed_ids, "{got}");
    assert_eq!(ids, vec![json!("2"), json!("3"), json!("1")], "{got}");

    let first = json!({"name": "first", "value": "1", "originalValue": "1"});
    let second = json!({"name": "second", "value": "2", "originalValue": "2"});
    assert_eq!(form_items(&got, "2"), vec![first.clone()]);
    assert_eq!(form_items(&got, "3"), vec![second.clone()]);
    assert_eq!(form_items(&got, "1"), Vec::<Value>::new());
    // Every recipient's items in turn.
    assert_eq!(got["formData"], json!([first, second]), "{got}");
}

#[tokio::test]
async fn form_data_unplaced_and_placed_anchors() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let tabs = json!({"textTabs": [
        {"anchorString": "/sn1/", "tabLabel": "a1", "value": "v"},
        {"anchorString": "/zz/", "tabLabel": "gone", "anchorIgnoreIfNotPresent": "true"},
    ]});
    let id = e
        .create_envelope(
            &token,
            &definition("created", vec![inline_doc(1, &two_pages())], tabs),
        )
        .await;
    let a1 = json!({"name": "a1", "value": "v", "originalValue": "v"});
    let gone = json!({"name": "gone", "value": "", "originalValue": ""});

    // Not placed yet: each source once, in the order the tabs are read.
    let got = form_data_ok(&e, &token, id).await;
    let items = form_items(&got, "1");
    assert_eq!(items.len(), 2, "{got}");
    assert_eq!(items.iter().filter(|i| **i == a1).count(), 1, "{got}");
    assert_eq!(items.iter().filter(|i| **i == gone).count(), 1, "{got}");
    let names: Vec<Value> = items.iter().map(|i| i["name"].clone()).collect();
    assert_eq!(names, names_of(&get_tabs(&e, &token, id, "1").await));
    assert_eq!(form_items(&got, "2"), Vec::<Value>::new());

    // Placed: one item per match, none for the dropped anchor.
    all_ok(&e.run_jobs().await);
    let got = form_data_ok(&e, &token, id).await;
    assert_eq!(form_items(&got, "1"), vec![a1.clone(), a1], "{got}");

    // Both placed tabs deleted (their source `deleted`): no item.
    let read = get_tabs(&e, &token, id, "1").await;
    let placed = read["textTabs"].as_array().unwrap();
    assert_eq!(placed.len(), 2, "{read}");
    let body = json!({"textTabs": [
        by_id(placed[0]["tabId"].as_str().unwrap(), json!({})),
        by_id(placed[1]["tabId"].as_str().unwrap(), json!({})),
    ]});
    let (status, deleted) = remove_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(codes(&deleted, "textTabs"), vec!["", ""]);
    let got = form_data_ok(&e, &token, id).await;
    assert_eq!(form_items(&got, "1"), Vec::<Value>::new(), "{got}");
}

#[tokio::test]
async fn form_data_sent_envelope() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let tabs = json!({
        "textTabs": [fixed_with("140", json!({"tabLabel": "company_name", "value": "Acme"}))],
    });
    let id = e
        .create_envelope(
            &token,
            &definition("sent", vec![inline_doc(1, &letter_hello())], tabs),
        )
        .await;

    let got = form_data_ok(&e, &token, id).await;
    let envelope = get_envelope(&e, &token, id, "").await;
    assert_eq!(got["status"], "sent");
    assert!(got["sentDateTime"].is_string(), "{got}");
    assert_eq!(got["sentDateTime"], envelope["sentDateTime"]);
    assert!(got.get("prefillFormData").is_none(), "{got}");

    let listed = listed_recipients(&e, &token, id).await;
    let one = form_recipient(&got, "1");
    assert!(one["SentTime"].is_string(), "{got}");
    assert_eq!(
        one["SentTime"],
        signer(&listed["signers"], "1")["sentDateTime"]
    );
    for key in ["DeliveredTime", "SignedTime", "DeclinedTime"] {
        assert!(one.get(key).is_none(), "{key}: {got}");
    }
    assert_eq!(
        one["formData"],
        json!([{"name": "company_name", "value": "Acme", "originalValue": "Acme"}])
    );
}

#[tokio::test]
async fn form_data_unknown_envelope() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let unknown = EnvelopeId::new();
    let got = form_data(&e, &token, unknown).await;
    assert_code(&got, "ENVELOPE_DOES_NOT_EXIST");
    let op = ("Envelopes_GetEnvelope", Method::GET);
    assert_eq!(got, e.on_envelope(op, unknown, "", &token, None).await);

    // An ID that is no GUID is answered as `GET /envelopes/{id}` answers it.
    let call = |op: &'static str, rest: &'static str| {
        let e = &e;
        let token = token.clone();
        async move {
            let path = account_path(e.a.id, &format!("/envelopes/not-a-guid{rest}"));
            let (status, _, body) = e.call(op, Method::GET, &path, Some(&token), None).await;
            (status, body)
        }
    };
    let by_form = call("FormData_GetFormData", "/form_data").await;
    assert_code(&by_form, "ENVELOPE_DOES_NOT_EXIST");
    assert_eq!(by_form, call("Envelopes_GetEnvelope", "").await);
}

// ------------------------------------------- changes that must not be lost

/// One transformed document with a text field X of this value.
fn form_x(id: u32, value: &str) -> Value {
    let bytes = Doc::new(vec![Page::with_text("Hello")])
        .field(text_field("X", 1, [72.0, 600.0, 272.0, 620.0], Some(value)))
        .build();
    let mut doc = inline_doc(id, &bytes);
    doc["transformPdfFields"] = json!("true");
    doc
}

/// The only match of an anchor, moved: its source is `deleted`, so it is
/// not placed again and its label counts once.
#[tokio::test]
async fn moved_only_match_ends_its_source() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let bytes = pdf(&[Page::with_text("Sign /sn1/ here")]);
    let tabs = json!({"textTabs": [{"anchorString": "/sn1/", "tabLabel": "X"}]});
    let documents = vec![inline_doc(1, &bytes), form_x(2, "Ada")];
    let id = e
        .create_envelope(&token, &definition("created", documents, tabs))
        .await;
    all_ok(&e.run_jobs().await);
    let placed = tabs_of(&e, id).await;
    assert_eq!(placed.len(), 1, "{placed:?}");
    let tab_id = placed[0].tab_id;
    let body = json!({"textTabs": [by_id(tab_id, json!({"xPosition": "100"}))]});
    let (_, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(codes(&got, "textTabs"), vec![""]);
    assert_eq!(sources_of(&e, id).await[0].state, SourceState::Deleted);

    // The document of its text replaced, and another tab added: one tab X
    // still, moved, and the field finds it.
    replace_document(&e, &token, id, 1, &bytes).await;
    all_ok(&e.run_jobs().await);
    let more = json!({"signHereTabs": [fixed("10", "20")]});
    let (_, got) = post_tabs(&e, &token, id, "1", &more).await;
    assert_eq!(codes(&got, "signHereTabs"), vec![""]);
    all_ok(&e.run_jobs().await);
    put_envelope(&e, &token, id, &json!({"status": "sent"})).await;
    let rows = tabs_of(&e, id).await;
    let texts: Vec<_> = rows.iter().filter(|t| t.label == "X").collect();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert_eq!(texts[0].tab_id, tab_id);
    assert_eq!(texts[0].position.unwrap().x, 100);
    assert_eq!(texts[0].value, "Ada");
}

/// The label of a placed anchor tab is the one its tab has now: a new
/// label gives the old one's field its own tab.
#[tokio::test]
async fn relabelled_anchor_tab_frees_the_field() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let bytes = pdf(&[Page::with_text("Sign /sn1/ here")]);
    let tabs = json!({"textTabs": [{"anchorString": "/sn1/", "tabLabel": "X"}]});
    // Two matches: the label counts once all the same.
    let documents = vec![
        form_x(1, "Ada"),
        inline_doc(2, &bytes),
        inline_doc(3, &bytes),
    ];
    let id = e
        .create_envelope(&token, &definition("created", documents, tabs))
        .await;
    all_ok(&e.run_jobs().await);
    let placed = anchored(&tabs_of(&e, id).await);
    assert_eq!(placed.len(), 2, "{placed:?}");
    let more = json!({"signHereTabs": [fixed("10", "20")]});
    post_tabs(&e, &token, id, "1", &more).await;
    all_ok(&e.run_jobs().await);
    let again = anchored(&tabs_of(&e, id).await);
    assert!(again.iter().all(|t| t.value == "Ada"), "{again:?}");
    assert!(made(&tabs_of(&e, id).await).is_empty());

    let items: Vec<Value> = placed
        .iter()
        .map(|t| by_id(t.tab_id, json!({"tabLabel": "Y"})))
        .collect();
    let (_, got) = put_tabs(&e, &token, id, "1", &json!({"textTabs": items})).await;
    assert_eq!(codes(&got, "textTabs"), vec!["", ""]);
    all_ok(&e.run_jobs().await);
    let rows = tabs_of(&e, id).await;
    let of_field = made(&rows);
    assert_eq!(of_field.len(), 1, "{rows:?}");
    assert_eq!(of_field[0].value, "Ada");
}

/// What a `PUT` changed on an anchor's first match, a radio included, is
/// still there when a document change places the anchor again.
#[tokio::test]
async fn first_match_edit_outlives_a_document_change() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let bytes = pdf(&[Page::with_text("Sign /sn1/ or /sn2/ here")]);
    let radios = json!([
        {"anchorString": "/sn1/", "value": "a", "selected": "true"},
        {"anchorString": "/sn2/", "value": "b"},
    ]);
    let tabs = json!({
        "textTabs": [{"anchorString": "/sn1/", "tabLabel": "X", "value": "one"}],
        "radioGroupTabs": [group("G", "1", radios)],
    });
    let documents = vec![inline_doc(1, &bytes), inline_doc(2, &letter_hello())];
    let id = e
        .create_envelope(&token, &definition("created", documents, tabs))
        .await;
    all_ok(&e.run_jobs().await);
    let rows = tabs_of(&e, id).await;
    let text = rows.iter().find(|t| t.label == "X").unwrap().tab_id;
    let radio = rows.iter().find(|t| t.value == "b").unwrap().tab_id;
    let change = json!({"value": "two", "required": "false", "width": "77", "tabLabel": "Z"});
    let body = json!({
        "textTabs": [by_id(text, change)],
        "radioGroupTabs": [group("G", "1", json!([
            by_id(radio, json!({"selected": "true", "value": "c"})),
        ]))],
    });
    let (_, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(codes(&got, "textTabs"), vec![""]);
    assert_eq!(radio_codes(&got, 0), vec![""]);

    replace_document(&e, &token, id, 2, &letter_hello()).await;
    all_ok(&e.run_jobs().await);
    let rows = tabs_of(&e, id).await;
    let text = row_of(&rows, text).unwrap();
    assert_eq!((text.label.as_str(), text.value.as_str()), ("Z", "two"));
    assert_eq!(text.required, Some(false));
    assert_eq!(text.position.unwrap().width, 77);
    let radios: Vec<_> = rows
        .iter()
        .filter(|t| t.tab_type == TabKind::Radio)
        .map(|t| (t.value.as_str(), t.props.selected))
        .collect();
    assert_eq!(radios.len(), 2, "{radios:?}");
    assert!(radios.contains(&("a", Some(false))), "{radios:?}");
    assert!(radios.contains(&("c", Some(true))), "{radios:?}");
}

/// A value the caller gives replaces the one a field gave, for good; the
/// field's value sent back unchanged stays the field's.
#[tokio::test]
async fn callers_value_outlives_a_fields() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    for (sent, kept) in [("mine", "mine"), ("Ada", "Bob")] {
        let mut tab = fixed("10", "20");
        tab["tabLabel"] = json!("X");
        let tabs = json!({"textTabs": [tab]});
        let id = e
            .create_envelope(&token, &definition("created", vec![form_x(1, "Ada")], tabs))
            .await;
        all_ok(&e.run_jobs().await);
        let row = tabs_of(&e, id).await.remove(0);
        assert_eq!(row.value, "Ada");
        let body = json!({"textTabs": [by_id(row.tab_id, json!({"value": sent}))]});
        let (_, got) = put_tabs(&e, &token, id, "1", &body).await;
        assert_eq!(codes(&got, "textTabs"), vec![""]);
        let body = json!({"documents": [form_x(1, "Bob")]});
        let op = ("Documents_PutDocuments", Method::PUT);
        let (status, got) = e
            .on_envelope(op, id, "/documents", &token, Some(&body))
            .await;
        assert_eq!(status, StatusCode::OK, "{got}");
        all_ok(&e.run_jobs().await);
        assert_eq!(tabs_of(&e, id).await[0].value, kept);
    }
}

/// The size of an `initialHere` comes from its unscaled one: an echo
/// changes nothing, and a dimension left out stays.
#[tokio::test]
async fn initial_here_size_stays() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut plain = fixed("10", "20");
    plain["width"] = json!("80");
    plain["height"] = json!("60");
    let mut scaled = plain.clone();
    scaled["scaleValue"] = json!("1.5");
    let tabs = json!({"initialHereTabs": [plain, scaled]});
    let documents = vec![inline_doc(1, &letter_hello())];
    let id = e
        .create_envelope(&token, &definition("created", documents, tabs))
        .await;
    let sizes = async || -> Vec<(u32, u32)> {
        let rows = tabs_of(&e, id).await;
        let positions = rows.iter().map(|t| t.position.unwrap());
        positions.map(|p| (p.width, p.height)).collect()
    };
    assert_eq!(sizes().await, [(80, 60), (120, 90)]);
    for _ in 0..2 {
        let read = get_tabs(&e, &token, id, "1").await;
        let (_, got) = put_tabs(&e, &token, id, "1", &read).await;
        assert_eq!(codes(&got, "initialHereTabs"), vec!["", ""]);
        assert_eq!(sizes().await, [(80, 60), (120, 90)]);
    }
    let ids: Vec<_> = tabs_of(&e, id).await.iter().map(|t| t.tab_id).collect();
    for (change, expected) in [
        (json!({"width": "90"}), [(90, 60), (135, 90)]),
        (json!({"height": "30"}), [(90, 30), (135, 45)]),
        (json!({"scaleValue": "2"}), [(180, 60), (180, 60)]),
        // The width it has, beside a new scale: the width is unchanged.
        (
            json!({"width": "180", "scaleValue": "1"}),
            [(90, 30), (90, 30)],
        ),
    ] {
        let items: Vec<Value> = ids.iter().map(|t| by_id(t, change.clone())).collect();
        let (_, got) = put_tabs(&e, &token, id, "1", &json!({"initialHereTabs": items})).await;
        assert_eq!(codes(&got, "initialHereTabs"), vec!["", ""]);
        assert_eq!(sizes().await, expected, "{change}");
    }
}

/// A group whose anchored radios are all absent goes with them, so it is
/// neither answered nor in the way of a new group of its name.
#[tokio::test]
async fn group_of_absent_radios_goes() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let absent = |text: &str| json!({"anchorString": text, "anchorIgnoreIfNotPresent": "true", "value": text});
    let radios = json!([absent("/nope/"), absent("/nada/")]);
    let tabs = json!({"radioGroupTabs": [group("G", "1", radios)]});
    let documents = vec![inline_doc(1, &letter_hello())];
    let id = e
        .create_envelope(&token, &definition("created", documents, tabs))
        .await;
    all_ok(&e.run_jobs().await);
    assert!(tabs_of(&e, id).await.is_empty());
    let radios = json!([radio("1", "10", "10", "a"), radio("1", "40", "10", "b")]);
    let body = json!({"radioGroupTabs": [group("G", "1", radios)]});
    let (_, got) = post_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(codes(&got, "radioGroupTabs"), vec![""]);
}

/// More radios in one item than a tab may have fail the item, in `PUT` and
/// `DELETE` as in `POST`.
#[tokio::test]
async fn too_many_radios_named() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let radios = json!([radio("1", "10", "10", "a")]);
    let tabs = json!({"radioGroupTabs": [group("G", "1", radios)]});
    let documents = vec![inline_doc(1, &letter_hello())];
    let id = e
        .create_envelope(&token, &definition("created", documents, tabs))
        .await;
    let before = tabs_of(&e, id).await;
    for (count, code) in [(1000, NOT_HELD), (1001, BAD)] {
        let radios: Vec<Value> = (0..count).map(|_| by_id(UNKNOWN_ID, json!({}))).collect();
        let body = json!({"radioGroupTabs": [group("G", "1", json!(radios))]});
        for got in [
            put_tabs(&e, &token, id, "1", &body).await,
            remove_tabs(&e, &token, id, "1", &body).await,
        ] {
            assert_eq!(got.0, StatusCode::OK);
            // Answered on the radios, as every error of a group item.
            assert_eq!(radio_codes(&got.1, 0), vec![code; count]);
        }
    }
    assert_eq!(tabs_of(&e, id).await, before);
}

/// The matches of an anchored list may have different items: a field gives
/// a value only when every match without one has it, else its document
/// fails.
#[tokio::test]
async fn field_value_fits_every_placed_list() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let bytes = pdf(&[Page::with_text("Sign /sn1/ here")]);
    let items = json!([{"text": "A", "value": "Ada"}, {"text": "B", "value": "Bob"}]);
    let list = json!({"anchorString": "/sn1/", "tabLabel": "X", "listItems": items});
    let documents = vec![
        inline_doc(1, &bytes),
        inline_doc(2, &bytes),
        form_x(3, "Ada"),
    ];
    let id = e
        .create_envelope(
            &token,
            &definition("created", documents, json!({"listTabs": [list]})),
        )
        .await;
    all_ok(&e.run_jobs().await);
    let placed = anchored(&tabs_of(&e, id).await);
    assert!(placed.iter().all(|t| t.value == "Ada"), "{placed:?}");
    let second = placed.iter().find(|t| t.document_id == Some(2)).unwrap();
    let other = json!([{"text": "B", "value": "Bob"}]);
    let body = json!({"listTabs": [by_id(second.tab_id, json!({"listItems": other}))]});
    let (_, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(codes(&got, "listTabs"), vec![""]);
    all_ok(&e.run_jobs().await);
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
    assert_eq!(prep.preparation_error, Some((BAD.to_owned(), 3)));
}

/// A field taken by the new label of an anchor's second match comes back
/// when a document change places the anchor again under its own label. A
/// document change that frees no field keeps the caller's changes to the
/// transformed tabs.
#[tokio::test]
async fn field_comes_back_from_a_second_match() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let bytes = pdf(&[Page::with_text("Sign /sn1/ here")]);
    let tabs = json!({"textTabs": [{"anchorString": "/sn1/", "tabLabel": "Y"}]});
    let documents = vec![
        form_x(1, ""),
        inline_doc(2, &bytes),
        inline_doc(3, &bytes),
        inline_doc(4, &letter_hello()),
    ];
    let id = e
        .create_envelope(&token, &definition("created", documents, tabs))
        .await;
    all_ok(&e.run_jobs().await);
    let of_field = made(&tabs_of(&e, id).await)[0].clone();
    let body = json!({"textTabs": [by_id(of_field.tab_id, json!({"value": "mine"}))]});
    let (_, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(codes(&got, "textTabs"), vec![""]);
    replace_document(&e, &token, id, 4, &letter_hello()).await;
    all_ok(&e.run_jobs().await);
    let rows = tabs_of(&e, id).await;
    assert_eq!(row_of(&rows, of_field.tab_id).unwrap().value, "mine");

    let second = anchored(&rows)
        .into_iter()
        .find(|t| t.document_id == Some(3))
        .unwrap();
    let body = json!({"textTabs": [by_id(second.tab_id, json!({"tabLabel": "X"}))]});
    let (_, got) = put_tabs(&e, &token, id, "1", &body).await;
    assert_eq!(codes(&got, "textTabs"), vec![""]);
    all_ok(&e.run_jobs().await);
    assert!(made(&tabs_of(&e, id).await).is_empty());
    replace_document(&e, &token, id, 4, &letter_hello()).await;
    all_ok(&e.run_jobs().await);
    let rows = tabs_of(&e, id).await;
    assert_eq!(made(&rows).len(), 1, "{rows:?}");
    assert!(anchored(&rows).iter().all(|t| t.label == "Y"), "{rows:?}");
}

/// The IDs of the selected radios.
fn chosen(tabs: &[TabRow]) -> Vec<String> {
    tabs.iter()
        .filter(|t| t.tab_type == TabKind::Radio && t.props.selected == Some(true))
        .map(|t| t.tab_id.to_string())
        .collect()
}

/// A selected radio whose anchor matches twice selects its first match
/// only: when sent, after the send, and when a document change places a
/// selection of the caller again; none beside a selected radio that stays.
#[tokio::test]
async fn anchored_radio_selects_one_match() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let documents = || vec![inline_doc(1, &two_pages()), inline_doc(2, &letter_hello())];
    let one = |selected: &str| {
        json!({"radioGroupTabs": [group("G", "1", json!([
            {"anchorString": "/sn1/", "value": "a", "selected": selected},
        ]))]})
    };
    for selected in ["true", "false"] {
        let id = e
            .create_envelope(&token, &definition("created", documents(), one(selected)))
            .await;
        all_ok(&e.run_jobs().await);
        let source = sources_of(&e, id).await[0].source_id.to_string();
        let first = std::slice::from_ref(&source);
        if selected == "true" {
            assert_eq!(chosen(&tabs_of(&e, id).await), first);
        }
        let radio = by_id(&source, json!({"selected": "true"}));
        let body = json!({"radioGroupTabs": [group("G", "1", json!([radio]))]});
        let (_, got) = put_tabs(&e, &token, id, "1", &body).await;
        assert_eq!(radio_codes(&got, 0), vec![""]);
        replace_document(&e, &token, id, 2, &letter_hello()).await;
        all_ok(&e.run_jobs().await);
        assert_eq!(anchored(&tabs_of(&e, id).await).len(), 2);
        assert_eq!(chosen(&tabs_of(&e, id).await), first);

        // Moved, it is a fixed tab that stays selected.
        let radio = by_id(&source, json!({"xPosition": "300"}));
        let body = json!({"radioGroupTabs": [group("G", "1", json!([radio]))]});
        let (_, got) = put_tabs(&e, &token, id, "1", &body).await;
        assert_eq!(radio_codes(&got, 0), vec![""]);
        replace_document(&e, &token, id, 2, &letter_hello()).await;
        all_ok(&e.run_jobs().await);
        assert_eq!(chosen(&tabs_of(&e, id).await), first);
    }

    let mut sent = later("sent", documents(), json!({}));
    sent["recipients"]["signers"][1]["tabs"] = json!({});
    let id = e.create_envelope(&token, &sent).await;
    let (_, got) = post_tabs(&e, &token, id, "2", &one("true")).await;
    assert_eq!(codes(&got, "radioGroupTabs"), vec![""]);
    let tabs = tabs_of(&e, id).await;
    assert_eq!(anchored(&tabs).len(), 2);
    assert_eq!(chosen(&tabs).len(), 1);
}

/// Of two items with one value, the one the caller selects stays selected,
/// though the field had selected the other.
#[tokio::test]
async fn callers_item_of_a_shared_value_stays() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let items = |second: &str| {
        json!([
            {"text": "First", "value": "A"},
            {"text": "Second", "value": "A", "selected": second},
        ])
    };
    let mut list = fixed("10", "20");
    list["tabLabel"] = json!("X");
    list["listItems"] = items("false");
    let tabs = json!({"listTabs": [list]});
    let id = e
        .create_envelope(&token, &definition("created", vec![form_x(1, "A")], tabs))
        .await;
    all_ok(&e.run_jobs().await);
    let selected =
        |tab: &TabRow| -> Vec<bool> { tab.props.list_items.iter().map(|i| i.selected).collect() };
    let row = tabs_of(&e, id).await.remove(0);
    assert_eq!(selected(&row), [true, false]);
    let change = by_id(row.tab_id, json!({"listItems": items("true")}));
    let (_, got) = put_tabs(&e, &token, id, "1", &json!({"listTabs": [change]})).await;
    assert_eq!(codes(&got, "listTabs"), vec![""]);
    let op = ("Documents_PutDocuments", Method::PUT);
    let body = json!({"documents": [form_x(1, "A")]});
    let (status, got) = e
        .on_envelope(op, id, "/documents", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    all_ok(&e.run_jobs().await);
    assert_eq!(selected(&tabs_of(&e, id).await[0]), [false, true]);
}

// ------------------------------------------------- the account's settings

/// `inSessionEnabled` changes while a call on a sent envelope opens a
/// document: who is next would be decided otherwise by the write, so the call
/// loses, as when the envelope changes.
async fn embedded_signing_changes_meanwhile() {
    for on in [true, false] {
        common::apart(async {
            let renderer = ScriptedRenderer::by_call(ok_reply);
            let e = scripted_env(&renderer).await;
            let token = e.token_a(&e.sender_a).await;
            let mut body = later("sent", vec![inline_doc(1, &letter_hello())], json!({}));
            let signers = body["recipients"]["signers"].as_array_mut().unwrap();
            signers.push(person(3, 3));
            let id = e.create_envelope(&token, &body).await;
            forget_pages(&e, id, 1).await;
            e.set_settings(&json!({"inSessionEnabled": on})).await;
            let before = e.read_envelope(id).await;

            let change = e.later_settings(&json!({"inSessionEnabled": !on})).await;
            renderer.before_next(change);
            // Without the first item the second signer waits, and takes fields.
            let call = json!({"signers": [
                {"recipientId": "1", "clientUserId": "c1", "routingOrder": "9"},
                {"recipientId": "2", "tabs": {"textTabs": [fixed("10", "20")]}},
                {"recipientId": "3", "tabs": {"textTabs": [fixed("10", "40")]}},
            ]});
            let put = ("Recipients_PutRecipients", Method::PUT);
            let got = e
                .on_envelope(put.clone(), id, "/recipients", &token, Some(&call))
                .await;
            assert_code(&got, INVALID_STATUS);
            assert_eq!(e.read_envelope(id).await, before, "on: {on}");
            assert!(tabs_of(&e, id).await.is_empty());

            // Again, with the settings as they are now.
            let (status, v) = e
                .on_envelope(put, id, "/recipients", &token, Some(&call))
                .await;
            assert_eq!(status, StatusCode::OK, "{v}");
            let codes: Vec<_> = v["recipientUpdateResults"]
                .as_array()
                .unwrap()
                .iter()
                .map(common::item_code)
                .collect();
            let expected = if on {
                ["ACCOUNT_LACKS_PERMISSIONS", "", ""]
            } else {
                ["", INVALID_STATUS, ""]
            };
            assert_eq!(codes, expected);
        })
        .await;
    }
}

const OFF: &str = "ACCOUNT_LACKS_PERMISSIONS";

/// The types an admin can turn off, and the setting of each.
const SWITCHES: [(TabType, &str); 6] = [
    (TabType::Text, "textTabsEnabled"),
    (TabType::Checkbox, "checkboxTabsEnabled"),
    (TabType::RadioGroup, "radioTabsEnabled"),
    (TabType::List, "listTabsEnabled"),
    (TabType::Note, "noteTabsEnabled"),
    (TabType::Numerical, "numericalTabsEnabled"),
];

/// The body that turns these types on or off.
fn switches(types: &[(TabType, &str)], on: bool) -> Value {
    let all: Map<String, Value> = types
        .iter()
        .map(|(_, name)| ((*name).to_owned(), json!(on)))
        .collect();
    json!({ "tabAccountSettings": all })
}

/// Each switch stops its own type and no other, on every path that adds.
async fn switched_off_types_cant_be_added() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let documents = || vec![inline_doc(1, &letter_hello())];
    let path = account_path(e.a.id, "/envelopes");
    let post = async |body: &Value| {
        let op = "Envelopes_PostEnvelopes";
        let (status, _, v) = e
            .call(op, Method::POST, &path, Some(&token), Some(body))
            .await;
        (status, v)
    };
    let draft = e
        .create_envelope(&token, &definition("created", documents(), json!({})))
        .await;
    let out = e
        .create_envelope(&token, &later("sent", documents(), json!({})))
        .await;

    // One at a time: the others stay as they are.
    let every = TabType::ALL.map(|t| (t, sent_item(t, false)));
    for (off, name) in SWITCHES {
        e.set_settings(&switches(&SWITCHES, true)).await;
        e.set_settings(&switches(&[(off, name)], false)).await;
        let id = e
            .create_envelope(&token, &definition("created", documents(), json!({})))
            .await;
        let (status, got) = post_tabs(&e, &token, id, "1", &lists(&every)).await;
        assert_eq!(status, StatusCode::CREATED, "{got}");
        for t in TabType::ALL {
            let code = if t == TabType::RadioGroup {
                radio_codes(&got, 0)[0]
            } else {
                codes(&got, t.list_name())[0]
            };
            assert_eq!(code, if t == off { OFF } else { "" }, "{name} {t:?}");
        }
    }

    e.set_settings(&switches(&SWITCHES, false)).await;
    let count = e.envelope_count().await;
    for (t, name) in SWITCHES {
        let tabs = lists(&[
            (TabType::SignHere, fixed("10", "20")),
            (t, sent_item(t, false)),
        ]);
        for status in ["created", "sent"] {
            let got = post(&definition(status, documents(), tabs.clone())).await;
            assert_code(&got, OFF);
            let message = got.1["message"].as_str().unwrap();
            assert!(message.ends_with(name), "{message}");
        }
        // A new recipient with one, and one that is there already.
        for id in [draft, out] {
            let mut new = person(8, 9);
            new["tabs"] = tabs.clone();
            let body = json!({"signers": [new]});
            let op = ("Recipients_PostRecipients", Method::POST);
            let (_, v) = e
                .on_envelope(op, id, "/recipients", &token, Some(&body))
                .await;
            assert_eq!(item_code(&v["signers"][0]), OFF, "{name} {v}");
            let body = json!({"signers": [{"recipientId": "2", "tabs": tabs}]});
            let op = ("Recipients_PutRecipients", Method::PUT);
            let (_, v) = e
                .on_envelope(op, id, "/recipients", &token, Some(&body))
                .await;
            assert_eq!(item_code(&v["recipientUpdateResults"][0]), OFF, "{v}");
        }
    }
    assert_eq!(e.envelope_count().await, count);
    // After the send, too, an item of its own.
    let (_, got) = post_tabs(&e, &token, out, "2", &lists(&every)).await;
    assert_eq!(codes(&got, "textTabs"), [OFF]);
    assert_eq!(codes(&got, "emailTabs"), [""]);
    assert_eq!(tabs_of(&e, out).await.len(), TabType::ALL.len() - 6);
    assert!(tabs_of(&e, draft).await.is_empty());
}

/// What a recipient has can be sent back, changed, moved, sent and deleted.
async fn held_tabs_stay_usable() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let held = lists(&SWITCHES.map(|(t, _)| (t, sent_item(t, false))));
    let mut body = later("created", vec![inline_doc(1, &letter_hello())], json!({}));
    body["recipients"]["signers"][1]["tabs"] = held;
    let id = e.create_envelope(&token, &body).await;
    e.set_settings(&switches(&SWITCHES, false)).await;
    let before = tabs_of(&e, id).await;

    let send = json!({"status": "sent"});
    for sent in [false, true] {
        if sent {
            put_envelope(&e, &token, id, &send).await;
        }
        let read = get_tabs(&e, &token, id, "2").await;
        let body = json!({"signers": [{"recipientId": "2", "note": "Hello", "tabs": read}]});
        let op = ("Recipients_PutRecipients", Method::PUT);
        let (_, v) = e
            .on_envelope(op, id, "/recipients", &token, Some(&body))
            .await;
        assert_eq!(item_code(&v["recipientUpdateResults"][0]), "", "{v}");
        assert_eq!(tabs_of(&e, id).await.len(), before.len());

        let (_, got) = put_tabs(&e, &token, id, "2", &read).await;
        assert_eq!(codes(&got, "textTabs"), [""], "{got}");
        let text = read["textTabs"][0]["tabId"].as_str().unwrap();
        let change = json!({"value": "New", "xPosition": if sent { "50" } else { "60" }});
        let change = json!({"textTabs": [by_id(text, change)]});
        let (_, got) = put_tabs(&e, &token, id, "2", &change).await;
        assert_eq!(codes(&got, "textTabs"), [""], "{got}");
        let row = row_of(&tabs_of(&e, id).await, text).unwrap();
        assert_eq!(row.value, "New");
        assert_eq!(row.position.unwrap().x, if sent { 50 } else { 60 });
    }
    let text = get_tabs(&e, &token, id, "2").await["textTabs"][0]["tabId"].clone();
    let gone = json!({"textTabs": [{"tabId": text}]});
    let (status, got) = remove_tabs(&e, &token, id, "2", &gone).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(tabs_of(&e, id).await.len(), before.len() - 1);
}

/// A type is turned off while the worker has the document.
async fn tab_types_change_meanwhile() {
    let renderer = ScriptedRenderer::by_call(ok_reply);
    let e = scripted_env(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let documents = || vec![inline_doc(1, &letter_hello())];
    let off = switches(&SWITCHES, false);
    let text = json!({"textTabs": [fixed("10", "20")]});

    let count = e.envelope_count().await;
    let blobs = e.blob_count();
    renderer.before_next(e.later_settings(&off).await);
    let path = account_path(e.a.id, "/envelopes");
    let body = definition("sent", documents(), text.clone());
    let op = "Envelopes_PostEnvelopes";
    let (status, _, v) = e
        .call(op, Method::POST, &path, Some(&token), Some(&body))
        .await;
    assert_code(&(status, v), OFF);
    assert_eq!(e.envelope_count().await, count);
    assert_eq!(e.blob_count(), blobs);

    e.set_settings(&switches(&SWITCHES, true)).await;
    let id = e
        .create_envelope(&token, &later("sent", documents(), json!({})))
        .await;
    forget_pages(&e, id, 1).await;
    let before = e.read_envelope(id).await;
    renderer.before_next(e.later_settings(&off).await);
    assert_code(&post_tabs(&e, &token, id, "2", &text).await, INVALID_STATUS);
    assert_eq!(e.read_envelope(id).await, before);
    assert!(tabs_of(&e, id).await.is_empty());
}
