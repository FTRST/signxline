//! The operations on an envelope's custom fields (Plan 1.3 Task 9; spec
//! §7.1, §8.3, §8.6; D-0006, D-0130, D-0135, D-0137): add, update and
//! delete, IDs and names, the error of each field, when they are frozen,
//! audit events and lost writes.

mod common;

use std::sync::atomic::Ordering;

use axum::http::{Method, StatusCode};
use common::{
    Env, account_path, assert_code, details, env, inline_doc, item_code, pdf, person, t0,
};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use signxline_core::envelope::{EnvelopeStatus, Folder};

const REST: &str = "/custom_fields";
const BAD: &str = "INVALID_REQUEST_PARAMETER";
/// A value only the test sends, so that finding it means it leaked.
const MARKER: &str = "MARKER-f1e1d-29";

// ----------------------------------------------------------------- helpers

fn op_get() -> (&'static str, Method) {
    ("CustomFields_GetCustomFields", Method::GET)
}

fn op_post() -> (&'static str, Method) {
    ("CustomFields_PostCustomFields", Method::POST)
}

fn op_put() -> (&'static str, Method) {
    ("CustomFields_PutCustomFields", Method::PUT)
}

fn op_delete() -> (&'static str, Method) {
    ("CustomFields_DeleteCustomFields", Method::DELETE)
}

/// Creates an envelope that can be sent, with the text field 5, `A`, and the
/// list field 7, `L`.
async fn create(e: &Env, token: &str, status: &str) -> EnvelopeId {
    let definition = json!({
        "status": status,
        "documents": [inline_doc(1, &pdf(100))],
        "recipients": {"signers": [person(1, 1)]},
        "customFields": {
            "textCustomFields": [{"fieldId": "5", "name": "A", "value": "a", "show": "true"}],
            "listCustomFields": [{"fieldId": "7", "name": "L", "listItems": ["x", "y"]}],
        },
    });
    e.create_envelope(token, &definition).await
}

async fn post(e: &Env, token: &str, id: EnvelopeId, body: Value) -> (StatusCode, Value) {
    e.on_envelope(op_post(), id, REST, token, Some(&body)).await
}

async fn put(e: &Env, token: &str, id: EnvelopeId, body: Value) -> (StatusCode, Value) {
    e.on_envelope(op_put(), id, REST, token, Some(&body)).await
}

async fn delete(e: &Env, token: &str, id: EnvelopeId, body: Value) -> (StatusCode, Value) {
    e.on_envelope(op_delete(), id, REST, token, Some(&body))
        .await
}

/// The stored fields' IDs and names.
async fn stored(e: &Env, id: EnvelopeId) -> Vec<(u32, String)> {
    let rows = e.read_custom_fields(id).await;
    rows.into_iter().map(|f| (f.field_id, f.name)).collect()
}

fn named(pairs: &[(u32, &str)]) -> Vec<(u32, String)> {
    pairs.iter().map(|(id, n)| (*id, (*n).to_owned())).collect()
}

/// The codes of one list of an answer, in order.
fn codes(list: &Value) -> Vec<&str> {
    list.as_array().unwrap().iter().map(item_code).collect()
}

// -------------------------------------------------------------------- crud

#[tokio::test]
async fn custom_fields_crud() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let text = json!({
        "fieldId": "5", "name": "A", "value": "a", "show": "true", "required": "false",
    });
    let list = json!({
        "fieldId": "7", "name": "L", "value": "", "show": "false", "required": "false",
        "listItems": ["x", "y"],
    });
    let (status, body) = e.on_envelope(op_get(), id, REST, &token, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"textCustomFields": [text], "listCustomFields": [list]})
    );

    // Our ID is above the envelope's and the caller's in the same request.
    let add = json!({
        "textCustomFields": [{"name": "B", "value": 12, "required": true}],
        "listCustomFields": [{"fieldId": "9", "name": "C", "listItems": ["p"]}],
    });
    let (status, body) = post(&e, &token, id, add).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        body["textCustomFields"],
        json!([{
            "fieldId": "10", "name": "B", "value": "12", "show": "false", "required": "true",
        }])
    );
    assert_eq!(body["listCustomFields"][0]["fieldId"], "9");
    assert_eq!(body["listCustomFields"][0]["listItems"], json!(["p"]));

    // What is absent stays.
    let change = json!({
        "textCustomFields": [{"fieldId": "5", "value": "new"}],
        "listCustomFields": [{"fieldId": 7, "listItems": ["z"], "value": "z"}],
    });
    let (status, body) = put(&e, &token, id, change).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut text = text;
    text["value"] = json!("new");
    assert_eq!(body["textCustomFields"], json!([text]));
    assert_eq!(body["listCustomFields"][0]["name"], "L");
    assert_eq!(body["listCustomFields"][0]["listItems"], json!(["z"]));

    // By ID alone, whatever the list.
    let gone = json!({"textCustomFields": [{"fieldId": "7"}, {"fieldId": "10"}]});
    let (status, body) = delete(&e, &token, id, gone).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(codes(&body["textCustomFields"]), vec!["", ""]);
    assert_eq!(body["textCustomFields"][0]["name"], "L");
    assert_eq!(body["listCustomFields"], json!([]));
    assert_eq!(stored(&e, id).await, named(&[(5, "A"), (9, "C")]));
    assert_eq!(e.read_envelope(id).await.version, 4);
}

/// No body, an empty one and empty lists change nothing.
#[tokio::test]
async fn empty_requests_change_nothing() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let before = e.read_envelope(id).await;
    let (empty, lists) = (json!({}), json!({"textCustomFields": []}));
    for (op, expected) in [
        (op_post(), StatusCode::CREATED),
        (op_put(), StatusCode::OK),
        (op_delete(), StatusCode::OK),
    ] {
        for body in [None, Some(&empty), Some(&lists)] {
            let (status, got) = e.on_envelope(op.clone(), id, REST, &token, body).await;
            assert_eq!(status, expected, "{got}");
            assert_eq!(got, json!({"textCustomFields": [], "listCustomFields": []}));
        }
    }
    assert_eq!(e.read_envelope(id).await, before);
    assert_eq!(e.audit_records(id).await.len(), 1);
}

// ------------------------------------------------------------- item errors

#[tokio::test]
async fn custom_field_per_item_errors() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let add = json!({
        "textCustomFields": [
            {"fieldId": "5", "name": "Taken ID"},
            {"fieldId": "x", "name": "Bad ID"},
            {"fieldId": "11"},
            {"fieldId": "12", "name": "Good"},
        ],
        "listCustomFields": [
            {"fieldId": "12", "name": "Repeated"},
            // Also when the first one failed.
            {"fieldId": "11", "name": "Repeated too"},
            {"name": " "},
        ],
    });
    let (status, body) = post(&e, &token, id, add).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let text = &body["textCustomFields"];
    assert_eq!(codes(text), vec![BAD, BAD, BAD, ""]);
    assert_eq!(text[0]["fieldId"], "5");
    assert!(text[0].get("name").is_none(), "{text}");
    assert_eq!(text[1]["fieldId"], "(not shown)");
    let list = &body["listCustomFields"];
    assert_eq!(codes(list), vec![BAD, BAD, BAD]);
    assert!(list[2].get("fieldId").is_none(), "{list}");
    let expected = named(&[(5, "A"), (7, "L"), (12, "Good")]);
    assert_eq!(stored(&e, id).await, expected);

    let unknown = "CUSTOM_FIELD_DOES_NOT_EXIST";
    let change = json!({
        "textCustomFields": [
            {"name": "No ID"},
            {"fieldId": "0"},
            {"fieldId": "99"},
            // A list field.
            {"fieldId": "7", "value": "v"},
            {"fieldId": "5", "name": ""},
            {"fieldId": "12", "value": "v"},
            {"fieldId": "12", "value": "w"},
        ],
    });
    let (status, body) = put(&e, &token, id, change).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        codes(&body["textCustomFields"]),
        vec![BAD, BAD, unknown, BAD, BAD, "", BAD]
    );
    let rows = e.read_custom_fields(id).await;
    let values: Vec<&str> = rows.iter().map(|f| f.value.as_str()).collect();
    assert_eq!(values, vec!["a", "", "v"]);

    let gone = json!({"listCustomFields": [
        {"fieldId": "99"}, {}, {"fieldId": 12}, {"fieldId": 12},
    ]});
    let (status, body) = delete(&e, &token, id, gone).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        codes(&body["listCustomFields"]),
        vec![unknown, BAD, "", BAD]
    );
    assert_eq!(stored(&e, id).await, named(&[(5, "A"), (7, "L")]));
}

#[tokio::test]
async fn custom_field_name_unique() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    // Across the two kinds, and within the request.
    let add = json!({
        "textCustomFields": [{"name": "L"}, {"name": "N"}],
        "listCustomFields": [{"name": "N"}],
    });
    let (_, body) = post(&e, &token, id, add).await;
    assert_eq!(codes(&body["textCustomFields"]), vec![BAD, ""]);
    assert_eq!(codes(&body["listCustomFields"]), vec![BAD]);
    // A field that failed takes no ID of ours.
    let expected = named(&[(5, "A"), (7, "L"), (8, "N")]);
    assert_eq!(stored(&e, id).await, expected);

    let taken = json!({"textCustomFields": [{"fieldId": "5", "name": "L"}]});
    let (_, body) = put(&e, &token, id, taken).await;
    assert_eq!(codes(&body["textCustomFields"]), vec![BAD]);

    // Its own name is free to a field, and one that another gave up.
    let moved = json!({"textCustomFields": [
        {"fieldId": "5", "name": "A", "value": "b"},
        {"fieldId": "8", "name": "M"},
    ]});
    let (_, body) = put(&e, &token, id, moved).await;
    assert_eq!(codes(&body["textCustomFields"]), vec!["", ""]);
    let moved = json!({"textCustomFields": [
        {"fieldId": "8", "name": "O"},
        {"fieldId": "5", "name": "M"},
    ]});
    let (_, body) = put(&e, &token, id, moved).await;
    assert_eq!(codes(&body["textCustomFields"]), vec!["", ""]);
    let expected = named(&[(5, "M"), (7, "L"), (8, "O")]);
    assert_eq!(stored(&e, id).await, expected);
}

/// Above the largest ID there is none of ours; a caller's own still works.
#[tokio::test]
async fn no_id_above_the_largest() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let add = json!({"textCustomFields": [
        {"name": "Ours"},
        {"fieldId": "2147483647", "name": "Largest"},
        {"fieldId": "6", "name": "Six"},
    ]});
    let (status, body) = post(&e, &token, id, add).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(codes(&body["textCustomFields"]), vec![BAD, "", ""]);
}

// ------------------------------------------------------------------ status

/// Every write fails as a whole with `ENVELOPE_INVALID_STATUS` and changes
/// nothing; a read goes on working.
async fn assert_read_only(e: &Env, token: &str, id: EnvelopeId) {
    let before = (e.read_envelope(id).await, e.read_custom_fields(id).await);
    let body = json!({"textCustomFields": [{"fieldId": "5", "name": "New"}]});
    for op in [op_post(), op_put(), op_delete()] {
        for body in [Some(&body), None] {
            let got = e.on_envelope(op.clone(), id, REST, token, body).await;
            assert_code(&got, "ENVELOPE_INVALID_STATUS");
        }
    }
    let after = (e.read_envelope(id).await, e.read_custom_fields(id).await);
    assert_eq!(after, before);
    let (status, got) = e.on_envelope(op_get(), id, REST, token, None).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["textCustomFields"][0]["name"], "A");
}

#[tokio::test]
async fn custom_fields_frozen_when_final() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for status in [
        EnvelopeStatus::Completed,
        EnvelopeStatus::Declined,
        EnvelopeStatus::Voided,
    ] {
        let id = create(&e, &token, "sent").await;
        e.set_row(id, move |row| row.status = status).await;
        assert_read_only(&e, &token, id).await;
    }
    // Until then they may change.
    for status in [EnvelopeStatus::Sent, EnvelopeStatus::Delivered] {
        let id = create(&e, &token, "sent").await;
        e.set_row(id, move |row| row.status = status).await;
        let body = json!({"textCustomFields": [{"fieldId": "5", "name": "New"}]});
        let (_, got) = put(&e, &token, id, body).await;
        assert_eq!(codes(&got["textCustomFields"]), vec![""]);
        assert_eq!(stored(&e, id).await, named(&[(5, "New"), (7, "L")]));
        assert_eq!(e.read_envelope(id).await.status, status);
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
    assert_read_only(&e, &token, id).await;
}

// --------------------------------------------- visibility, audit, writes

#[tokio::test]
async fn others_envelopes_do_not_exist() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let other = e.other_sender().await;
    let admin = e.token_a(&e.admin_a).await;
    let before = e.read_envelope(id).await;
    let body = json!({"textCustomFields": [{"fieldId": "5", "name": "New"}]});
    let ops = [
        (op_get(), None),
        (op_post(), Some(&body)),
        (op_put(), Some(&body)),
        (op_delete(), Some(&body)),
    ];
    for (op, body) in ops.clone() {
        let got = e.on_envelope(op, id, REST, &other, body).await;
        assert_code(&got, "ENVELOPE_DOES_NOT_EXIST");
    }
    assert_eq!(e.read_envelope(id).await, before);
    for (op, body) in ops {
        let (status, got) = e.on_envelope(op, id, REST, &admin, body).await;
        assert!(status.is_success(), "{got}");
    }
}

#[tokio::test]
async fn audit_names_ids_only() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let add = json!({"textCustomFields": [{"name": MARKER, "value": MARKER}, {"name": "A"}]});
    post(&e, &token, id, add).await;
    let change = json!({"textCustomFields": [{"fieldId": "8", "value": "v"}]});
    put(&e, &token, id, change).await;
    let gone = json!({"textCustomFields": [{"fieldId": "8"}, {"fieldId": "5"}, {"fieldId": "99"}]});
    delete(&e, &token, id, gone).await;

    let event = |action: &str, id: &str| (action.to_owned(), details(&[("field_id", id)]));
    assert_eq!(
        e.audit_after(id, 1).await,
        vec![
            event("add_custom_field", "8"),
            event("update_custom_field", "8"),
            event("delete_custom_field", "8"),
            event("delete_custom_field", "5"),
        ]
    );
}

#[tokio::test]
async fn no_change_writes_nothing() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let before = e.read_envelope(id).await;
    let body = json!({
        "textCustomFields": [{"fieldId": "5", "name": "A", "value": "a", "show": true}],
        "listCustomFields": [{"fieldId": "7"}],
    });
    let (status, got) = put(&e, &token, id, body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    // Each is answered as it is stored.
    assert_eq!(got["textCustomFields"][0]["value"], "a");
    assert_eq!(got["listCustomFields"][0]["listItems"], json!(["x", "y"]));
    assert_eq!(e.read_envelope(id).await, before);
    assert_eq!(e.audit_records(id).await.len(), 1);
}

#[tokio::test]
async fn change_retries_after_one_loss() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    e.faults.lose_updates.store(1, Ordering::SeqCst);
    let (status, got) = post(&e, &token, id, json!({"textCustomFields": [{"name": "B"}]})).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(e.faults.lose_updates.load(Ordering::SeqCst), 0);
    assert_eq!(codes(&got["textCustomFields"]), vec![""]);
    let expected = named(&[(5, "A"), (7, "L"), (8, "B")]);
    assert_eq!(stored(&e, id).await, expected);
    assert_eq!(e.read_envelope(id).await.version, 2);
    assert_eq!(e.audit_records(id).await.len(), 2);
}

#[tokio::test]
async fn change_that_always_loses_is_invalid_status() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, "created").await;
    let before = (e.read_envelope(id).await, e.read_custom_fields(id).await);
    e.faults.lose_updates.store(10, Ordering::SeqCst);
    let got = post(&e, &token, id, json!({"textCustomFields": [{"name": "B"}]})).await;
    assert_code(&got, "ENVELOPE_INVALID_STATUS");
    assert_eq!(e.faults.lose_updates.load(Ordering::SeqCst), 0);
    let after = (e.read_envelope(id).await, e.read_custom_fields(id).await);
    assert_eq!(after, before);
    assert_eq!(e.audit_records(id).await.len(), 1);
}

// --------------------------------------------- the cap and the name length

/// The answer to a create of a draft with these custom fields.
async fn try_create(e: &Env, token: &str, custom_fields: Value) -> (StatusCode, Value) {
    let definition = json!({"status": "created", "customFields": custom_fields});
    let path = account_path(e.a.id, "/envelopes");
    let op = "Envelopes_PostEnvelopes";
    let (status, _, body) = e
        .call(op, Method::POST, &path, Some(token), Some(&definition))
        .await;
    (status, body)
}

/// The fields `from` to `to`, each with its ID and the name `f{id}`.
fn fields(from: u32, to: u32) -> Vec<Value> {
    (from..=to)
        .map(|id| json!({"fieldId": id.to_string(), "name": format!("f{id}")}))
        .collect()
}

/// Creates a draft with the text fields 1 to `count`.
async fn create_full(e: &Env, token: &str, count: u32) -> EnvelopeId {
    let custom_fields = json!({"textCustomFields": fields(1, count)});
    let (status, got) = try_create(e, token, custom_fields).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    got["envelopeId"].as_str().unwrap().parse().unwrap()
}

#[tokio::test]
async fn create_with_more_than_1000_custom_fields_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    // The two kinds count together.
    for (last, refused) in [(1001, true), (1000, false)] {
        let body = json!({
            "textCustomFields": fields(1, 600),
            "listCustomFields": fields(601, last),
        });
        let got = try_create(&e, &token, body).await;
        if refused {
            assert_code(&got, BAD);
            assert_eq!(e.envelope_count().await, 0);
        } else {
            assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
            let id = got.1["envelopeId"].as_str().unwrap().parse().unwrap();
            assert_eq!(stored(&e, id).await.len(), 1000);
        }
    }
}

/// Each field beyond 1000 fails alone.
#[tokio::test]
async fn an_envelope_has_at_most_1000_custom_fields() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_full(&e, &token, 998).await;
    let add = json!({
        "textCustomFields": [{"name": "f1"}, {"name": "A"}, {"name": "B"}, {"name": "C"}],
        "listCustomFields": [{"fieldId": "5000", "name": "D"}],
    });
    let (status, got) = post(&e, &token, id, add).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    // One that failed takes no place.
    assert_eq!(codes(&got["textCustomFields"]), vec![BAD, "", "", BAD]);
    assert_eq!(codes(&got["listCustomFields"]), vec![BAD]);
    let rows = stored(&e, id).await;
    assert_eq!(rows.len(), 1000);
    // Above the ID the request gave.
    assert_eq!(rows[998..], named(&[(5001, "A"), (5002, "B")]));

    // A change adds none, and one that goes makes room.
    let change = json!({"textCustomFields": [{"fieldId": "5002", "name": "New"}]});
    let (_, got) = put(&e, &token, id, change).await;
    assert_eq!(codes(&got["textCustomFields"]), vec![""]);
    let gone = json!({"textCustomFields": [{"fieldId": "1"}]});
    let (_, got) = delete(&e, &token, id, gone).await;
    assert_eq!(codes(&got["textCustomFields"]), vec![""]);
    let add = json!({"textCustomFields": [{"name": "C"}, {"name": "D"}]});
    let (_, got) = post(&e, &token, id, add).await;
    assert_eq!(codes(&got["textCustomFields"]), vec!["", BAD]);
    assert_eq!(stored(&e, id).await.len(), 1000);
}

/// 1000 bytes pass, 1001 do not, whatever the number of characters.
#[tokio::test]
async fn custom_field_name_length() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let longest = "a".repeat(1000);
    let too_long = "a".repeat(1001);
    // 500 characters of 2 bytes each.
    let longest_wide = "é".repeat(500);
    // 1000 characters, one of them of 2 bytes.
    let too_long_wide = format!("{}é", "a".repeat(999));
    assert_eq!((longest_wide.len(), too_long_wide.len()), (1000, 1001));
    assert_eq!(too_long_wide.chars().count(), 1000);

    for (name, refused) in [
        (&longest, false),
        (&too_long, true),
        (&longest_wide, false),
        (&too_long_wide, true),
    ] {
        let before = e.envelope_count().await;
        let body = json!({"textCustomFields": [{"name": name}, {"name": "Short"}]});
        let got = try_create(&e, &token, body).await;
        if refused {
            assert_code(&got, BAD);
        } else {
            assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
        }
        let created = u64::from(!refused);
        assert_eq!(e.envelope_count().await, before + created);
    }

    let id = create(&e, &token, "created").await;
    let add = json!({"textCustomFields": [
        {"name": longest},
        {"name": too_long},
        {"name": longest_wide},
        {"name": too_long_wide},
        {"name": "Short"},
    ]});
    let (status, got) = post(&e, &token, id, add).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(codes(&got["textCustomFields"]), vec!["", BAD, "", BAD, ""]);
    let expected = named(&[
        (5, "A"),
        (7, "L"),
        (8, longest.as_str()),
        (9, longest_wide.as_str()),
        (10, "Short"),
    ]);
    assert_eq!(stored(&e, id).await, expected);

    let other = "b".repeat(1000);
    let change = json!({"textCustomFields": [
        {"fieldId": "5", "name": other},
        {"fieldId": "8", "name": too_long},
        {"fieldId": "9", "name": too_long_wide},
        {"fieldId": "10", "name": "New"},
    ]});
    let (status, got) = put(&e, &token, id, change).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(codes(&got["textCustomFields"]), vec!["", BAD, BAD, ""]);
    let expected = named(&[
        (5, other.as_str()),
        (7, "L"),
        (8, longest.as_str()),
        (9, longest_wide.as_str()),
        (10, "New"),
    ]);
    assert_eq!(stored(&e, id).await, expected);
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
        // Two lists count together.
        let body = json!({"textCustomFields": items[..600], "listCustomFields": items[600..]});
        for op in [op_post(), op_put(), op_delete()] {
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
