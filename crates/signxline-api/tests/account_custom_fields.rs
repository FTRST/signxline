//! The account's custom fields (Plan 3.5 spec §5): the four operations, the
//! copies that new envelopes get, and what a send needs of them.

mod common;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::pdf::letter_hello;
use common::renderer::ScriptedRenderer;
use common::{
    CommitMode, Env, TEST_BUILD, account_path, assert_code, env, env_full, env_pdf, inline_doc,
    item_code, on_both_databases, on_postgres, person,
};
use serde_json::{Value, json};
use signxline_api::prepare::WorkerPreparer;
use signxline_api::render::{Call, PdfFailure, Renderer, Reply};
use signxline_api::{ApiConfig, BuildId};
use signxline_core::EnvelopeId;
use signxline_core::geometry::PageBox;

const BAD: &str = "INVALID_REQUEST_PARAMETER";
const NOT_IMPLEMENTED: &str = "NOT_IMPLEMENTED_IN_THIS_RELEASE";
const UNKNOWN: &str = "CUSTOM_FIELD_DOES_NOT_EXIST";
const INCOMPLETE: &str = "ENVELOPE_IS_INCOMPLETE";
const LACKS: &str = "USER_LACKS_PERMISSIONS";
/// The first number that an account gives out.
const FIRST: u32 = 1_000_000_000;

on_both_databases! {
    limits,
    ids_and_kinds,
    apply_to_templates,
    copied_into_new_envelopes,
    matched_by_id_then_by_name,
    required_at_each_kind_of_send,
    required_in_a_bulk_send,
    cant_be_emptied_after_the_send,
    own_numbers_start_at_1,
    deletion_leaves_copies,
    changes_are_recorded,
    a_field_changes_meanwhile,
    the_account_decides_the_items,
    what_the_account_requires_now_counts,
}

// ----------------------------------------------------------------- helpers

/// One of the four operations, by an admin or not. `rest` follows
/// `/custom_fields`.
async fn call(
    e: &Env,
    admin: bool,
    method: Method,
    rest: &str,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let token = e
        .token_a(if admin { &e.admin_a } else { &e.sender_a })
        .await;
    let op = match method {
        Method::GET => "AccountCustomFields_GetAccountCustomFields",
        Method::POST => "AccountCustomFields_PostAccountCustomFields",
        Method::PUT => "AccountCustomFields_PutAccountCustomFields",
        _ => "AccountCustomFields_DeleteAccountCustomFields",
    };
    let path = account_path(e.a.id, &format!("/custom_fields{rest}"));
    let (status, _, v) = e.call(op, method, &path, Some(&token), body).await;
    (status, v)
}

async fn post(e: &Env, field: &Value) -> (StatusCode, Value) {
    call(e, true, Method::POST, "", Some(field)).await
}

/// Adds a field, and gives its number.
async fn added(e: &Env, field: &Value) -> u32 {
    let (status, v) = post(e, field).await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    let lists =
        ["textCustomFields", "listCustomFields"].map(|l| v[l].as_array().unwrap().as_slice());
    let [field] = &lists.concat()[..] else {
        panic!("one field: {v}");
    };
    field["fieldId"].as_str().unwrap().parse().unwrap()
}

async fn put(e: &Env, id: u32, field: &Value) -> (StatusCode, Value) {
    call(e, true, Method::PUT, &format!("/{id}"), Some(field)).await
}

async fn read(e: &Env) -> Value {
    let (status, v) = call(e, false, Method::GET, "", None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    v
}

/// The body of a create, with `fields` as its `customFields`.
fn definition(status: &str, fields: Value) -> Value {
    json!({
        "status": status,
        "documents": [inline_doc(1, &letter_hello())],
        "recipients": {"signers": [person(1, 1)]},
        "customFields": fields,
    })
}

fn texts(fields: Value) -> Value {
    json!({ "textCustomFields": fields })
}

async fn create(e: &Env, body: &Value) -> (StatusCode, Value) {
    let token = e.token_a(&e.sender_a).await;
    let path = account_path(e.a.id, "/envelopes");
    let op = "Envelopes_PostEnvelopes";
    let (status, _, v) = e
        .call(op, Method::POST, &path, Some(&token), Some(body))
        .await;
    (status, v)
}

async fn created(e: &Env, body: &Value) -> EnvelopeId {
    let token = e.token_a(&e.sender_a).await;
    e.create_envelope(&token, body).await
}

/// An operation of a sender on an envelope.
async fn on(
    e: &Env,
    op: (&'static str, Method),
    id: EnvelopeId,
    rest: &str,
    body: Value,
) -> (StatusCode, Value) {
    let token = e.token_a(&e.sender_a).await;
    e.on_envelope(op, id, rest, &token, Some(&body)).await
}

/// The environment whose documents are prepared by `renderer`.
async fn scripted_env(renderer: &Arc<ScriptedRenderer>) -> Env {
    let renderer: Arc<dyn Renderer> = renderer.clone();
    let preparer = WorkerPreparer::new(renderer, BuildId::new(TEST_BUILD));
    env_full(ApiConfig::default(), Some(Arc::new(preparer))).await
}

/// What a document of one Letter page without fields answers.
fn ok_reply(call: &Call) -> Result<Reply, PdfFailure> {
    Ok(match call {
        Call::Open => Reply::Pages(vec![PageBox {
            number: 1,
            width: 612.0,
            height: 792.0,
            rotation: 0,
        }]),
        Call::HasSignatures => Reply::Signed(false),
        Call::StampCheck { .. } => Reply::Stamped,
        _ => return Err(PdfFailure::Internal),
    })
}

async fn send(e: &Env, id: EnvelopeId) -> (StatusCode, Value) {
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    on(e, op, id, "", json!({"status": "sent"})).await
}

/// `PUT …/custom_fields` of an envelope: the code of its one text field.
async fn put_copy(e: &Env, id: EnvelopeId, list: &str, field: Value) -> String {
    let op = ("CustomFields_PutCustomFields", Method::PUT);
    let (_, v) = on(e, op, id, "/custom_fields", json!({ list: [field] })).await;
    item_code(&v[list][0]).to_owned()
}

/// The envelope's fields: number, name and value.
async fn fields(e: &Env, id: EnvelopeId) -> Vec<(u32, String, String)> {
    let rows = e.read_custom_fields(id).await;
    rows.into_iter()
        .map(|f| (f.field_id, f.name, f.value))
        .collect()
}

fn row(id: u32, name: &str, value: &str) -> (u32, String, String) {
    (id, name.to_owned(), value.to_owned())
}

// -------------------------------------------------------------- operations

async fn limits() {
    let e = env().await;
    let long = "ä".repeat(101);
    let many: Vec<_> = (0..21).map(|n| format!("{n:0>100}")).collect();
    let list = |items: Value, value: &str| json!({"customFieldType": "list", "name": "L", "listItems": items, "value": value});
    for (field, code) in [
        (json!({}), BAD),
        (json!({"name": " "}), BAD),
        (json!({"name": "n".repeat(1001)}), BAD),
        (json!({"name": "A", "value": long}), BAD),
        (json!({"name": "A", "customFieldType": "date"}), BAD),
        (json!({"name": "A", "listItems": ["x"]}), BAD),
        (json!({"name": "MailingListID"}), NOT_IMPLEMENTED),
        (list(json!([]), ""), BAD),
        (list(json!(["x", "x"]), ""), BAD),
        (list(json!(["x", ""]), ""), BAD),
        (list(json!([long]), ""), BAD),
        (list(json!(many), ""), BAD),
        (list(json!(["x"]), "y"), BAD),
    ] {
        assert_code(&post(&e, &field).await, code);
    }
    assert_eq!(
        read(&e).await,
        json!({"textCustomFields": [], "listCustomFields": []})
    );
    // As much as goes in.
    let text = json!({"name": "n".repeat(1000), "value": "ä".repeat(100), "listItems": []});
    let first = added(&e, &text).await;
    added(&e, &list(json!(many[..20]), &many[3])).await;
    for n in 2..100 {
        added(&e, &json!({"name": format!("F{n}")})).await;
    }
    assert_code(&post(&e, &json!({"name": "One more"})).await, BAD);
    // Names are unique across the kinds, also after a change.
    let (_, _) = call(&e, true, Method::DELETE, &format!("/{first}"), None).await;
    assert_code(&post(&e, &json!({"name": "L"})).await, BAD);
    assert_code(&put(&e, FIRST + 5, &json!({"name": "L"})).await, BAD);

    // Any member reads, only an admin writes.
    for (method, rest) in [
        (Method::POST, String::new()),
        (Method::PUT, format!("/{}", FIRST + 5)),
        (Method::DELETE, format!("/{}", FIRST + 5)),
    ] {
        let body = (method != Method::DELETE).then(|| json!({"name": "S"}));
        let (status, v) = call(&e, false, method, &rest, body.as_ref()).await;
        assert_eq!(
            (status, &v["errorCode"]),
            (StatusCode::FORBIDDEN, &json!(LACKS))
        );
    }
}

async fn ids_and_kinds() {
    let e = env().await;
    // Theirs is ignored. The answer has the one field.
    let field = json!({"name": "Dept", "fieldId": "7", "value": 5, "show": "true"});
    let (status, v) = post(&e, &field).await;
    assert_eq!(status, StatusCode::CREATED);
    let id = FIRST.to_string();
    let dept = json!({
        "fieldId": id, "name": "Dept", "value": "5", "show": "true", "required": "false",
    });
    let answer = json!({"textCustomFields": [dept], "listCustomFields": []});
    assert_eq!(v, answer);
    let list = json!({
        "customFieldType": "LIST", "name": "Region", "listItems": ["North", "South"],
        "value": "North", "required": true,
    });
    assert_eq!(added(&e, &list).await, FIRST + 1);

    // What isn't sent stays.
    let (status, v) = put(&e, FIRST + 1, &json!({"value": "South"})).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let region = json!({
        "fieldId": (FIRST + 1).to_string(), "name": "Region", "value": "South",
        "show": "false", "required": "true", "listItems": ["North", "South"],
    });
    assert_eq!(
        v,
        json!({"textCustomFields": [], "listCustomFields": [region]})
    );
    let all = json!({"textCustomFields": [dept], "listCustomFields": [region]});
    assert_eq!(read(&e).await, all);
    // Its value has to be one of the new items.
    let got = put(&e, FIRST + 1, &json!({"listItems": ["North"]})).await;
    assert_code(&got, BAD);
    for body in [
        json!({"customFieldType": "list"}),
        json!({"fieldId": "8"}),
        json!({"listItems": ["x"]}),
    ] {
        assert_code(&put(&e, FIRST, &body).await, BAD);
    }
    // What was read, sent back.
    let mut same = dept.clone();
    same["customFieldType"] = json!("text");
    assert_eq!(put(&e, FIRST, &same).await, (StatusCode::OK, answer));

    assert_code(&put(&e, 9, &json!({"value": "x"})).await, UNKNOWN);
    assert_code(&call(&e, true, Method::DELETE, "/9", None).await, UNKNOWN);
    let bad = call(&e, true, Method::PUT, "/x", Some(&json!({}))).await;
    assert_code(&bad, BAD);
    let gone = call(&e, true, Method::DELETE, &format!("/{FIRST}"), None).await;
    assert_eq!(gone, (StatusCode::OK, Value::Null));
    assert_code(&put(&e, FIRST, &json!({})).await, UNKNOWN);
    // A number is never used again.
    assert_eq!(added(&e, &json!({"name": "Dept"})).await, FIRST + 2);
}

async fn apply_to_templates() {
    let e = env().await;
    let id = added(&e, &json!({"name": "A"})).await;
    let body = json!({"name": "B"});
    for (method, rest) in [
        (Method::POST, String::new()),
        (Method::PUT, format!("/{id}")),
        (Method::DELETE, format!("/{id}")),
    ] {
        let given = (method != Method::DELETE).then_some(&body);
        for (value, code) in [("true", NOT_IMPLEMENTED), ("maybe", BAD)] {
            let rest = format!("{rest}?apply_to_templates={value}");
            let got = call(&e, true, method.clone(), &rest, given).await;
            assert_code(&got, code);
        }
    }
    assert_eq!(read(&e).await["textCustomFields"][0]["name"], "A");
    let rest = format!("/{id}?apply_to_templates=false");
    let (status, v) = call(&e, true, Method::PUT, &rest, Some(&body)).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let rest = format!("/{id}?apply_to_templates=");
    let (status, v) = call(&e, true, Method::DELETE, &rest, None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
}

async fn changes_are_recorded() {
    let e = env().await;
    // Neither is stored without the other.
    e.faults.set_commit(CommitMode::Fail);
    let field = json!({"name": "A", "value": "x"});
    let failed = post(&e, &field).await;
    assert_eq!(failed.0, StatusCode::INTERNAL_SERVER_ERROR);
    e.faults.set_commit(CommitMode::Pass);
    assert_eq!(read(&e).await["textCustomFields"], json!([]));

    let id = added(&e, &field).await;
    put(&e, id, &json!({"value": "x"})).await;
    put(&e, id, &json!({"value": "y", "required": true})).await;
    call(&e, true, Method::DELETE, &format!("/{id}"), None).await;
    let shown = |value: &str, required: bool| {
        json!({
            "kind": "text", "name": "A", "value": value, "show": false,
            "required": required, "listItems": [],
        })
    };
    let (first, second) = (shown("x", false), shown("y", true));
    let mut tx = e.store.begin().await.unwrap();
    let changes = tx.account_changes(e.a.id).await.unwrap();
    let found: Vec<_> = changes
        .into_iter()
        .map(|(_, change)| {
            assert_eq!(change.actor.unwrap().0, e.admin_a.id);
            (change.action, change.details)
        })
        .collect();
    let expected = [
        ("add_custom_field", json!(null), first.clone()),
        ("update_custom_field", first, second.clone()),
        ("delete_custom_field", second, json!(null)),
    ]
    .map(|(action, old, new)| {
        let details = json!({"fieldId": id, "old": old, "new": new});
        (action.to_owned(), details)
    });
    assert_eq!(found, expected);
}

// --------------------------------------------------------------- envelopes

async fn copied_into_new_envelopes() {
    let e = env_pdf().await;
    let dept = added(&e, &json!({"name": "Dept", "value": "Sales", "show": true})).await;
    let list = json!({
        "customFieldType": "list", "name": "Region", "listItems": ["North", "South"],
    });
    let region = added(&e, &list).await;
    for status in ["created", "sent"] {
        for fields in [json!(null), json!({})] {
            let id = created(&e, &definition(status, fields)).await;
            let rows = e.read_custom_fields(id).await;
            assert_eq!(rows.len(), 2);
            assert_eq!((rows[0].field_id, &*rows[0].value), (dept, "Sales"));
            assert!(rows[0].show && !rows[0].required);
            assert_eq!((rows[1].field_id, &*rows[1].kind), (region, "list"));
            assert_eq!(rows[1].list_items, ["North", "South"]);
        }
    }
    // A later change is for later envelopes.
    let old = created(&e, &definition("created", json!(null))).await;
    put(&e, dept, &json!({"value": "Legal"})).await;
    let new = created(&e, &definition("created", json!(null))).await;
    assert_eq!(fields(&e, old).await[0], row(dept, "Dept", "Sales"));
    assert_eq!(fields(&e, new).await[0], row(dept, "Dept", "Legal"));
    // Another account has none of them.
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.account_fields(e.b.id).await.unwrap().rows.is_empty());
    drop(tx);
    // Copies count towards the 1000 fields of an envelope.
    let own = |n: u32| {
        let all: Vec<_> = (0..n).map(|n| json!({"name": format!("F{n}")})).collect();
        definition("created", texts(json!(all)))
    };
    assert_code(&create(&e, &own(999)).await, BAD);
    created(&e, &own(998)).await;
}

async fn matched_by_id_then_by_name() {
    let e = env().await;
    let dept = added(
        &e,
        &json!({"name": "Dept", "value": "Sales", "show": true, "required": true}),
    )
    .await;
    let list = json!({
        "customFieldType": "list", "name": "Region", "listItems": ["North", "South"],
    });
    let region = added(&e, &list).await;
    let region_row = row(region, "Region", "");
    for (field, expected) in [
        (
            json!({"fieldId": dept, "value": "x"}),
            row(dept, "Dept", "x"),
        ),
        (
            json!({"fieldId": dept, "name": "Dept", "value": ""}),
            row(dept, "Dept", ""),
        ),
        (
            json!({"name": "Dept", "value": "x"}),
            row(dept, "Dept", "x"),
        ),
        // Without a value the account's stays.
        (json!({"name": "Dept"}), row(dept, "Dept", "Sales")),
        // By its name it keeps the sender's number.
        (
            json!({"fieldId": 3, "name": "Dept", "value": "x", "show": false, "required": false}),
            row(3, "Dept", "x"),
        ),
    ] {
        let id = created(&e, &definition("created", texts(json!([field])))).await;
        let mut expected = vec![expected, region_row.clone()];
        expected.sort();
        assert_eq!(fields(&e, id).await, expected);
        // The account decides these.
        let rows = e.read_custom_fields(id).await;
        assert!(rows[0].show && rows[0].required);
    }
    let set = json!({"listCustomFields": [
        {"name": "Region", "value": "South", "listItems": ["West"]},
    ]});
    let id = created(&e, &definition("created", set)).await;
    let rows = e.read_custom_fields(id).await;
    assert_eq!((&*rows[1].value, rows[1].list_items.len()), ("South", 2));

    for bad in [
        texts(json!([{"fieldId": dept, "name": "Other"}])),
        texts(json!([{"name": "Region", "value": "South"}])),
        texts(json!([{"fieldId": region}])),
        texts(json!([{"fieldId": dept}, {"name": "Dept"}])),
        texts(json!([{"fieldId": 4, "value": "no name"}])),
        json!({"listCustomFields": [{"name": "Dept"}]}),
        json!({"listCustomFields": [{"name": "Region", "value": "West"}]}),
    ] {
        assert_code(&create(&e, &definition("created", bad)).await, BAD);
    }
}

async fn required_at_each_kind_of_send() {
    let e = env_pdf().await;
    let before = created(&e, &definition("created", json!(null))).await;
    let dept = added(&e, &json!({"name": "Dept", "required": true})).await;
    let list = json!({
        "customFieldType": "list", "name": "Region", "listItems": ["North"],
        "value": "North", "required": true,
    });
    let region = added(&e, &list).await;
    let names = |got: &(StatusCode, Value), id: u32| {
        let message = got.1["message"].as_str().unwrap();
        assert!(message.contains(&id.to_string()), "{message}");
    };

    // On a create, also one that goes out later.
    let count = e.envelope_count().await;
    let mut planned = definition("sent", json!(null));
    planned["workflow"] = json!({"scheduledSending": {"rules": [{"delay": "1:00:00"}]}});
    for body in [
        definition("sent", json!(null)),
        definition("sent", texts(json!([{"name": "Dept", "value": "  "}]))),
        planned.clone(),
    ] {
        let got = create(&e, &body).await;
        assert_code(&got, INCOMPLETE);
        names(&got, dept);
    }
    assert_eq!(e.envelope_count().await, count);
    let set = texts(json!([{"name": "Dept", "value": "x"}]));
    created(&e, &definition("sent", set.clone())).await;
    planned["customFields"] = set;
    created(&e, &planned).await;

    // On the send of a draft.
    let draft = created(&e, &definition("created", json!(null))).await;
    assert_code(&send(&e, draft).await, INCOMPLETE);
    let given = json!({"fieldId": dept, "value": "x"});
    assert_eq!(put_copy(&e, draft, "textCustomFields", given).await, "");
    let blank = json!({"fieldId": region, "value": ""});
    assert_eq!(put_copy(&e, draft, "listCustomFields", blank).await, "");
    let got = send(&e, draft).await;
    assert_code(&got, INCOMPLETE);
    names(&got, region);
    // One that is none of the items doesn't count either.
    let west = json!({"fieldId": region, "value": "West"});
    assert_eq!(put_copy(&e, draft, "listCustomFields", west).await, "");
    assert_code(&send(&e, draft).await, INCOMPLETE);
    let north = json!({"fieldId": region, "value": "North"});
    assert_eq!(put_copy(&e, draft, "listCustomFields", north).await, "");
    assert_eq!(send(&e, draft).await.0, StatusCode::OK);

    // An older draft has no copy. Its sender adds the field by its name.
    assert_code(&send(&e, before).await, INCOMPLETE);
    let op = ("CustomFields_PostCustomFields", Method::POST);
    let both = json!({
        "textCustomFields": [{"name": "Dept", "value": "x"}],
        "listCustomFields": [{"name": "Region", "value": "North", "listItems": ["North"]}],
    });
    let (status, v) = on(&e, op, before, "/custom_fields", both).await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    assert_eq!(send(&e, before).await.0, StatusCode::OK);

    // What is required now counts, not what was so when the copy was made.
    let draft = created(&e, &definition("created", json!(null))).await;
    for id in [dept, region] {
        put(&e, id, &json!({"required": false})).await;
    }
    assert_eq!(send(&e, draft).await.0, StatusCode::OK);
    // One that only the envelope has is as before.
    let own = texts(json!([{"name": "Own", "required": true}]));
    created(&e, &definition("sent", own)).await;
}

/// The values of each copy count, in the test and in the send.
async fn required_in_a_bulk_send() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let dept = added(&e, &json!({"name": "Dept", "required": true})).await;
    let mut source = definition("created", json!(null));
    source["recipients"] = json!({"signers": [{"recipientId": 1, "roleName": "Signer"}]});
    let source = created(&e, &source).await;
    let copy = |value: Value| {
        json!({
            "recipients": [{"recipientId": 1, "name": "Ada", "email": "ada@example.test"}],
            "customFields": value,
        })
    };
    let good = copy(json!([{"name": "Dept", "value": "x"}]));
    let bad = copy(json!([]));
    let bulk = async |copies: Value, rest: &str| {
        let op = "BulkSendV2CRUD_PostBulkSendList";
        let path = account_path(e.a.id, "/bulk_send_lists");
        let body = json!({"name": "List", "bulkCopies": copies});
        let (_, _, list) = e
            .call(op, Method::POST, &path, Some(&token), Some(&body))
            .await;
        let list = list["listId"].as_str().unwrap();
        let path = account_path(e.a.id, &format!("/bulk_send_lists/{list}/{rest}"));
        let op = if rest == "test" {
            "BulkSendV2Test_PostBulkSendTestRequest"
        } else {
            "BulkSendV2Send_PostBulkSendRequest"
        };
        let body = json!({"envelopeOrTemplateId": source.to_string()});
        let (status, _, v) = e
            .call(op, Method::POST, &path, Some(&token), Some(&body))
            .await;
        (status, v)
    };
    let (_, v) = bulk(json!([good, bad]), "test").await;
    assert_eq!(v["canBeSent"], false);
    assert_eq!(v["validationErrors"], json!([INCOMPLETE]));
    let detail = v["validationErrorDetails"][0].as_str().unwrap();
    assert!(detail.contains("Copy 2") && detail.contains(&dept.to_string()));
    assert_code(&bulk(json!([good, bad]), "send").await, INCOMPLETE);
    let (_, v) = bulk(json!([good]), "test").await;
    assert_eq!(v["canBeSent"], true, "{v}");

    // One that is required only since the list was sent stops its copies.
    let (status, v) = bulk(json!([good]), "send").await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    let batch = v["batchId"].as_str().unwrap().to_owned();
    added(&e, &json!({"name": "Region", "required": true})).await;
    let jobs = e.faults.enqueued("bulk.copy");
    let [(_, job)] = &jobs[..] else {
        panic!("one copy: {jobs:?}");
    };
    let ran = signxline_api::jobs::bulk_job(&e.api, &job.payload, false).await;
    assert!(ran.is_ok(), "{ran:?}");
    let path = account_path(e.a.id, &format!("/bulk_send_batch/{batch}"));
    let op = "BulkSendV2Batch_GetBulkSendBatchStatus";
    let (_, _, v) = e.call(op, Method::GET, &path, Some(&token), None).await;
    assert_eq!(
        (&v["failed"], &v["sent"]),
        (&json!("1"), &json!("0")),
        "{v}"
    );
}

async fn cant_be_emptied_after_the_send() {
    let e = env_pdf().await;
    let dept = added(&e, &json!({"name": "Dept", "required": true})).await;
    let list = json!({
        "customFieldType": "list", "name": "Region", "listItems": ["North", "South"],
        "value": "North", "required": true,
    });
    let region = added(&e, &list).await;
    let set = texts(json!([{"name": "Dept", "value": "x"}, {"name": "Own", "value": "y"}]));
    let draft = created(&e, &definition("created", set.clone())).await;
    let id = created(&e, &definition("sent", set)).await;
    let before = fields(&e, id).await;
    let own = before[0].0;
    for (list, field) in [
        ("textCustomFields", json!({"fieldId": dept, "value": " "})),
        (
            "textCustomFields",
            json!({"fieldId": dept, "name": "Other"}),
        ),
        ("listCustomFields", json!({"fieldId": region, "value": ""})),
        (
            "listCustomFields",
            json!({"fieldId": region, "value": "West"}),
        ),
        (
            "listCustomFields",
            json!({"fieldId": region, "listItems": ["South"]}),
        ),
    ] {
        assert_eq!(put_copy(&e, id, list, field.clone()).await, BAD, "{field}");
    }
    let op = ("CustomFields_DeleteCustomFields", Method::DELETE);
    let body = texts(json!([{"fieldId": dept}, {"fieldId": own}]));
    let (_, v) = on(&e, op.clone(), id, "/custom_fields", body).await;
    assert_eq!(item_code(&v["textCustomFields"][0]), BAD);
    assert_eq!(item_code(&v["textCustomFields"][1]), "");
    assert_eq!(fields(&e, id).await, before[1..]);
    // Another value is fine, and on a draft anything.
    let new = json!({"fieldId": dept, "value": "z"});
    assert_eq!(put_copy(&e, id, "textCustomFields", new).await, "");
    let south = json!({"fieldId": region, "value": "South"});
    assert_eq!(put_copy(&e, id, "listCustomFields", south).await, "");
    let blank = json!({"fieldId": dept, "value": ""});
    assert_eq!(put_copy(&e, draft, "textCustomFields", blank).await, "");
    let body = texts(json!([{"fieldId": dept}]));
    let (_, v) = on(&e, op.clone(), draft, "/custom_fields", body.clone()).await;
    assert_eq!(item_code(&v["textCustomFields"][0]), "");
    // Once the account no longer requires it, it can go.
    put(&e, dept, &json!({"required": false})).await;
    let (_, v) = on(&e, op, id, "/custom_fields", body).await;
    assert_eq!(item_code(&v["textCustomFields"][0]), "");
}

async fn own_numbers_start_at_1() {
    let e = env().await;
    let gone = added(&e, &json!({"name": "Gone"})).await;
    let dept = added(&e, &json!({"name": "Dept"})).await;
    let ids = async |id| -> Vec<u32> {
        let rows = fields(&e, id).await;
        rows.into_iter().map(|(id, ..)| id).collect()
    };
    let own = texts(json!([{"fieldId": dept, "value": "x"}, {"name": "A"}, {"name": "B"}]));
    let id = created(&e, &definition("created", own)).await;
    assert_eq!(ids(id).await, [1, 2, gone, dept]);
    // The copy of a deleted field doesn't push them up either.
    call(&e, true, Method::DELETE, &format!("/{gone}"), None).await;
    let op = ("CustomFields_PostCustomFields", Method::POST);
    let more = texts(json!([{"name": "C"}, {"fieldId": 7, "name": "D"}, {"name": "E"}]));
    let (status, v) = on(&e, op, id, "/custom_fields", more).await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    assert_eq!(ids(id).await, [1, 2, 7, 8, 9, gone, dept]);
    // Right below the account's numbers they go on above them.
    let edge = texts(json!([{"fieldId": FIRST - 1, "name": "A"}, {"name": "B"}]));
    let id = created(&e, &definition("created", edge)).await;
    assert_eq!(ids(id).await, [FIRST - 1, dept, dept + 1]);
}

async fn deletion_leaves_copies() {
    let e = env_pdf().await;
    let dept = added(&e, &json!({"name": "Dept", "value": "x", "required": true})).await;
    let draft = created(&e, &definition("created", json!(null))).await;
    let sent = created(&e, &definition("sent", json!(null))).await;
    let gone = call(&e, true, Method::DELETE, &format!("/{dept}"), None).await;
    assert_eq!(gone.0, StatusCode::OK);
    for id in [draft, sent] {
        assert_eq!(fields(&e, id).await, [row(dept, "Dept", "x")]);
    }
    let id = created(&e, &definition("created", json!(null))).await;
    assert!(fields(&e, id).await.is_empty());
    // It is an ordinary field by now.
    let blank = json!({"fieldId": dept, "value": ""});
    for id in [draft, sent] {
        let code = put_copy(&e, id, "textCustomFields", blank.clone()).await;
        assert_eq!(code, "");
    }
    assert_eq!(send(&e, draft).await.0, StatusCode::OK);
}

/// An admin requires a field while the document is prepared.
async fn a_field_changes_meanwhile() {
    let renderer = ScriptedRenderer::by_call(ok_reply);
    let e = scripted_env(&renderer).await;
    let dept = added(&e, &json!({"name": "Dept"})).await;
    let draft = created(&e, &definition("created", json!(null))).await;
    let path = format!("/custom_fields/{dept}");
    let required = json!({"required": true});
    let count = e.envelope_count().await;
    let blobs = e.blob_count();
    renderer.before_next(e.later_put(&path, &required).await);
    let got = create(&e, &definition("sent", json!(null))).await;
    assert_code(&got, INCOMPLETE);
    assert_eq!(e.envelope_count().await, count);
    assert_eq!(e.blob_count(), blobs);

    put(&e, dept, &json!({"required": false})).await;
    renderer.before_next(e.later_put(&path, &required).await);
    assert_code(&send(&e, draft).await, INCOMPLETE);
    assert_eq!(e.blob_count(), blobs);
}

/// Another list in the envelope doesn't make another value good.
async fn the_account_decides_the_items() {
    let e = env_pdf().await;
    let older = created(&e, &definition("created", json!(null))).await;
    let list = json!({
        "customFieldType": "list", "name": "Region", "listItems": ["North", "South"],
        "required": true,
    });
    let region = added(&e, &list).await;
    let west = json!({
        "fieldId": region, "name": "Region", "value": "West", "listItems": ["West"],
    });
    let north = json!({"fieldId": region, "value": "North", "listItems": ["North"]});

    let draft = created(&e, &definition("created", json!(null))).await;
    assert_eq!(
        put_copy(&e, draft, "listCustomFields", west.clone()).await,
        ""
    );
    let op = ("CustomFields_PostCustomFields", Method::POST);
    let own = json!({"listCustomFields": [west]});
    let (status, v) = on(&e, op, older, "/custom_fields", own).await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    for id in [draft, older] {
        assert_code(&send(&e, id).await, INCOMPLETE);
        assert_eq!(
            put_copy(&e, id, "listCustomFields", north.clone()).await,
            ""
        );
        assert_eq!(send(&e, id).await.0, StatusCode::OK);
        assert_eq!(
            put_copy(&e, id, "listCustomFields", west.clone()).await,
            BAD
        );
    }

    // An item that the account has dropped since stays, but isn't emptied.
    put(&e, region, &json!({"listItems": ["South"]})).await;
    let shown = json!({"fieldId": region, "show": "true"});
    assert_eq!(put_copy(&e, draft, "listCustomFields", shown).await, "");
    let blank = json!({"fieldId": region, "value": ""});
    assert_eq!(put_copy(&e, draft, "listCustomFields", blank).await, BAD);
}

/// Also on envelopes that are out: the settings of the send aren't kept.
async fn what_the_account_requires_now_counts() {
    let e = env_pdf().await;
    let dept = added(&e, &json!({"name": "Dept", "value": "x"})).await;
    let full = created(&e, &definition("sent", json!(null))).await;
    let set = texts(json!([{"name": "Dept", "value": ""}]));
    let empty = created(&e, &definition("sent", set)).await;
    put(&e, dept, &json!({"required": true})).await;
    let blank = json!({"fieldId": dept, "value": ""});
    assert_eq!(
        put_copy(&e, full, "textCustomFields", blank.clone()).await,
        BAD
    );
    // Nothing is taken from this one.
    assert_eq!(
        put_copy(&e, empty, "textCustomFields", blank.clone()).await,
        ""
    );
    put(&e, dept, &json!({"required": false})).await;
    assert_eq!(put_copy(&e, full, "textCustomFields", blank).await, "");
}

/// An admin turns off a type, then changes a field, while the last transaction
/// of a send reads the account. It may see neither or both, never only the
/// second.
#[tokio::test]
async fn the_account_is_read_as_a_whole() {
    on_postgres(async {
        let renderer = ScriptedRenderer::by_call(ok_reply);
        let e = scripted_env(&renderer).await;
        let dept = added(&e, &json!({"name": "Dept", "value": "old"})).await;
        let off = json!({"tabAccountSettings": {"textTabsEnabled": "false"}});
        let off = e.later_put("/settings", &off).await;
        let path = format!("/custom_fields/{dept}");
        let new = e.later_put(&path, &json!({"value": "new"})).await;
        let faults = e.faults.clone();
        renderer.before_next(async move {
            faults.set_after_account_read(async move {
                off.await;
                new.await;
            });
        });
        let mut body = definition("sent", json!(null));
        let place = json!({"documentId": 1, "pageNumber": 1, "xPosition": 10, "yPosition": 10});
        body["recipients"]["signers"][0]["tabs"] = json!({"textTabs": [place]});
        let id = created(&e, &body).await;
        assert_eq!(fields(&e, id).await, [row(dept, "Dept", "old")]);
        assert_eq!(read(&e).await["textCustomFields"][0]["value"], "new");
    })
    .await;
}
