//! The operations on an envelope's recipients (Plan 1.3 Task 9; spec §7.1,
//! §8.1, §8.3, §8.6, §8.8; D-0006, D-0130, D-0133, D-0134, D-0137): add,
//! update and remove, the error of each recipient, access codes, what may
//! change after the send, audit events and lost writes.

mod common;

use std::sync::atomic::Ordering;

use axum::http::{Method, StatusCode};
use common::{
    Env, account_path, assert_code, change_row, details, env, inline_doc, item_code,
    on_both_databases, on_postgres, pdf, person, t0,
};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use signxline_core::envelope::{EnvelopeStatus, Folder, RecipientKind, RecipientStatus};
use signxline_oauth::password::verify_password;
use signxline_store::RecipientRow;
use time::Duration;

const REST: &str = "/recipients";
const BAD: &str = "INVALID_REQUEST_PARAMETER";
/// A value only the test sends, so that finding it means it leaked.
const MARKER: &str = "MARKER-c0de-71";

on_both_databases! {
    access_code_format,
}

// ----------------------------------------------------------------- helpers

fn op_get() -> (&'static str, Method) {
    ("Recipients_GetRecipients", Method::GET)
}

fn op_post() -> (&'static str, Method) {
    ("Recipients_PostRecipients", Method::POST)
}

fn op_put() -> (&'static str, Method) {
    ("Recipients_PutRecipients", Method::PUT)
}

fn op_delete() -> (&'static str, Method) {
    ("Recipients_DeleteRecipients", Method::DELETE)
}

fn op_delete_one() -> (&'static str, Method) {
    ("Recipients_DeleteRecipient", Method::DELETE)
}

/// Creates an envelope with one document and these recipients.
async fn create(e: &Env, token: &str, status: &str, recipients: Value) -> EnvelopeId {
    let definition = json!({
        "status": status,
        "documents": [inline_doc(1, &pdf(100))],
        "recipients": recipients,
    });
    e.create_envelope(token, &definition).await
}

/// Creates an envelope with signers 1 and 2, in routing orders 1 and 2.
async fn create_two(e: &Env, token: &str, status: &str) -> EnvelopeId {
    let recipients = json!({"signers": [person(1, 1), person(2, 2)]});
    create(e, token, status, recipients).await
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

async fn delete_one(e: &Env, token: &str, id: EnvelopeId, recipient: &str) -> (StatusCode, Value) {
    let rest = format!("{REST}/{recipient}");
    e.on_envelope(op_delete_one(), id, &rest, token, None).await
}

async fn recipient(e: &Env, id: EnvelopeId, recipient_id: u32) -> RecipientRow {
    let rows = e.read_recipients(id).await;
    rows.into_iter()
        .find(|r| r.recipient_id == recipient_id)
        .unwrap()
}

async fn recipient_ids(e: &Env, id: EnvelopeId) -> Vec<u32> {
    let rows = e.read_recipients(id).await;
    rows.iter().map(|r| r.recipient_id).collect()
}

/// Writes a recipient's row through the real store.
async fn set_recipient(e: &Env, id: EnvelopeId, row: &RecipientRow) {
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.update_recipient(
            e.a.id,
            &e.admin_viewer(),
            id,
            row,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
}

/// The codes of the results of an update, in order.
fn result_codes(body: &Value) -> Vec<&str> {
    body["recipientUpdateResults"]
        .as_array()
        .unwrap()
        .iter()
        .map(item_code)
        .collect()
}

// -------------------------------------------------------------------- crud

#[tokio::test]
async fn recipients_crud_on_draft() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;

    let (status, body) = e.on_envelope(op_get(), id, REST, &token, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["recipientCount"], "2");
    assert!(body.get("currentRoutingOrder").is_none(), "{body}");
    assert_eq!(body["signers"][0]["recipientId"], "1");
    assert_eq!(body["signers"][1]["routingOrder"], "2");
    assert_eq!(body["carbonCopies"], json!([]));

    let add = json!({"signers": [person(3, 2)], "carbonCopies": [person(4, 1)]});
    let (status, body) = post(&e, &token, id, add).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["recipientCount"], "4");
    assert_eq!(body["signers"].as_array().unwrap().len(), 1);
    let added = &body["signers"][0];
    assert_eq!(item_code(added), "");
    assert_eq!(added["recipientId"], "3");
    assert_eq!(added["routingOrder"], "2");
    assert_eq!(added["status"], "created");
    assert_eq!(body["carbonCopies"][0]["recipientType"], "carboncopy");
    let third = recipient(&e, id, 3).await;
    assert_eq!(
        added["recipientIdGuid"],
        third.recipient_id_guid.to_string()
    );

    let change = json!({"signers": [{"recipientId": "3", "name": "New", "note": "N"}]});
    let (status, body) = put(&e, &token, id, change).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let guid = third.recipient_id_guid.to_string();
    assert_eq!(
        body,
        json!({"recipientUpdateResults": [{"recipientId": "3", "recipientIdGuid": guid}]})
    );
    let expected = RecipientRow {
        template_required: None,
        name: "New".to_owned(),
        note: Some("N".to_owned()),
        // The new name ends their sessions, not their links.
        auth_version: 2,
        ..third
    };
    assert_eq!(recipient(&e, id, 3).await, expected);

    // The list a recipient to remove is in does not have to match its type.
    let (status, body) = delete(&e, &token, id, json!({"signers": [{"recipientId": 4}]})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["signers"][0]["recipientId"], "4");
    assert_eq!(body["signers"][0]["name"], "Person 4");
    assert_eq!(body["recipientCount"], "3");

    let (status, body) = delete_one(&e, &token, id, "3").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["signers"][0]["name"], "New");
    assert_eq!(body["recipientCount"], "2");

    assert_eq!(recipient_ids(&e, id).await, vec![1, 2]);
    assert_eq!(e.read_envelope(id).await.version, 5);
}

/// No body, an empty one and empty lists change nothing.
#[tokio::test]
async fn empty_requests_change_nothing() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let before = e.read_envelope(id).await;
    let (empty, lists) = (json!({}), json!({"signers": [], "carbonCopies": null}));
    for body in [None, Some(&empty), Some(&lists)] {
        let (status, got) = e.on_envelope(op_post(), id, REST, &token, body).await;
        assert_eq!(status, StatusCode::CREATED, "{got}");
        assert_eq!(got["signers"], json!([]));
        assert_eq!(got["recipientCount"], "2");
        let (status, got) = e.on_envelope(op_put(), id, REST, &token, body).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        assert_eq!(got["recipientUpdateResults"], json!([]));
        let (status, got) = e.on_envelope(op_delete(), id, REST, &token, body).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        assert_eq!(got["recipientCount"], "2");
    }
    assert_eq!(e.read_envelope(id).await, before);
    assert_eq!(e.audit_records(id).await.len(), 1);
}

// ------------------------------------------------------------- item errors

#[tokio::test]
async fn recipient_id_checked() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let before = e.read_envelope(id).await;
    for (raw, shown) in [
        ("0", json!("0")),
        ("01", json!("01")),
        ("2147483648", json!("2147483648")),
        ("abc", json!("(not shown)")),
        ("-1", json!("(not shown)")),
        ("", Value::Null),
    ] {
        let mut sent = person(3, 1);
        sent["recipientId"] = json!(raw);
        let body = json!({"signers": [sent]});
        let (status, got) = post(&e, &token, id, body.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{got}");
        assert_eq!(item_code(&got["signers"][0]), "INVALID_RECIPIENT_ID");
        assert_eq!(got["signers"][0]["recipientId"], shown, "{raw:?}");
        let (_, got) = put(&e, &token, id, body.clone()).await;
        assert_eq!(result_codes(&got), vec!["INVALID_RECIPIENT_ID"]);
        let (_, got) = delete(&e, &token, id, body).await;
        assert_eq!(item_code(&got["signers"][0]), "INVALID_RECIPIENT_ID");
    }
    // In the path also one the envelope does not have; the whole call fails.
    for raw in ["0", "01", "abc", "9"] {
        let got = delete_one(&e, &token, id, raw).await;
        assert_code(&got, "INVALID_RECIPIENT_ID");
    }
    assert_eq!(e.read_envelope(id).await, before);
}

#[tokio::test]
async fn duplicate_recipient_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let mut bad = person(5, 1);
    bad["email"] = json!("nobody");
    let body = json!({
        "signers": [person(1, 1), person(3, 1), bad],
        "carbonCopies": [person(3, 1), person(5, 1)],
    });
    let (status, got) = post(&e, &token, id, body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    let dup = "ENVELOPE_HAS_DUPLICATE_RECIPIENTS";
    // In the envelope already.
    assert_eq!(item_code(&got["signers"][0]), dup);
    assert_eq!(item_code(&got["signers"][1]), "");
    assert_eq!(
        item_code(&got["signers"][2]),
        "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT"
    );
    // Twice in the request, also when the first one failed.
    assert_eq!(item_code(&got["carbonCopies"][0]), dup);
    assert_eq!(item_code(&got["carbonCopies"][1]), dup);
    assert_eq!(got["recipientCount"], "3");
    assert_eq!(recipient(&e, id, 3).await.kind, RecipientKind::Signer);

    let twice = json!({"signers": [{"recipientId": "3"}, {"recipientId": "3"}]});
    let (_, got) = put(&e, &token, id, twice.clone()).await;
    assert_eq!(result_codes(&got), vec!["", dup]);
    let (_, got) = delete(&e, &token, id, twice).await;
    assert_eq!(item_code(&got["signers"][0]), "");
    assert_eq!(item_code(&got["signers"][1]), dup);
    assert_eq!(recipient_ids(&e, id).await, vec![1, 2]);
}

#[tokio::test]
async fn bad_email_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let before = e.read_recipients(id).await;
    let long = format!("{}@example.test", "a".repeat(250));
    for email in [
        "",
        "nobody",
        "@example.test",
        "a@b@example.test",
        "a@nodot",
        "a b@example.test",
        "a@example..test",
        long.as_str(),
    ] {
        let code = "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT";
        let mut sent = person(3, 1);
        sent["email"] = json!(email);
        let (_, got) = post(&e, &token, id, json!({"signers": [sent]})).await;
        let item = &got["signers"][0];
        assert_eq!(item_code(item), code, "{email:?}");
        assert!(email.is_empty() || !item.to_string().contains(email));
        let sent = json!({"signers": [{"recipientId": "1", "email": email}]});
        let (_, got) = put(&e, &token, id, sent).await;
        assert_eq!(result_codes(&got), vec![code], "{email:?}");
    }
    assert_eq!(e.read_recipients(id).await, before);
}

#[tokio::test]
async fn require_id_lookup_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    for (value, code) in [
        (json!(true), "INVALID_REQUEST_PARAMETER"),
        (json!("true"), "INVALID_REQUEST_PARAMETER"),
        (json!("false"), ""),
    ] {
        let mut sent = person(3, 1);
        sent["requireIdLookup"] = value.clone();
        let (_, got) = post(&e, &token, id, json!({"signers": [sent]})).await;
        assert_eq!(item_code(&got["signers"][0]), code, "{value}");
        let sent = json!({"signers": [{"recipientId": "1", "requireIdLookup": value}]});
        let (_, got) = put(&e, &token, id, sent).await;
        assert_eq!(result_codes(&got), vec![code], "{value}");
    }
}

#[tokio::test]
async fn type_change_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let before = e.read_envelope(id).await;
    let body = json!({"carbonCopies": [{"recipientId": "1", "name": "New"}]});
    let (status, got) = put(&e, &token, id, body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(result_codes(&got), vec!["INVALID_REQUEST_PARAMETER"]);
    assert_eq!(e.read_envelope(id).await, before);
    assert_eq!(recipient(&e, id, 1).await.name, "Person 1");
}

#[tokio::test]
async fn per_item_errors_in_summary() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let body = json!({"signers": [
        {"recipientId": "1", "name": "New"},
        {"recipientId": "9", "name": "Nobody"},
        {"recipientId": "x"},
        {"recipientId": "2", "email": "nobody"},
        {"recipientId": "1", "name": "Again"},
        {},
    ]});
    let (status, got) = put(&e, &token, id, body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(
        result_codes(&got),
        vec![
            "",
            "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT",
            "INVALID_RECIPIENT_ID",
            "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT",
            "ENVELOPE_HAS_DUPLICATE_RECIPIENTS",
            "INVALID_RECIPIENT_ID",
        ]
    );
    let first = recipient(&e, id, 1).await;
    let second = recipient(&e, id, 2).await;
    let results = &got["recipientUpdateResults"];
    let ids: Vec<Option<&str>> = (0..6usize)
        .map(|i| results[i]["recipientId"].as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            Some("1"),
            Some("9"),
            Some("(not shown)"),
            Some("2"),
            Some("1"),
            None,
        ]
    );
    // The GUID of each recipient the envelope has, also of one that failed.
    let guid = |i: usize| results[i]["recipientIdGuid"].as_str();
    let first_guid = first.recipient_id_guid.to_string();
    assert_eq!(guid(0), Some(first_guid.as_str()));
    assert_eq!(guid(1), None);
    assert_eq!(guid(2), None);
    assert_eq!(guid(3), Some(second.recipient_id_guid.to_string().as_str()));
    assert_eq!(guid(4), Some(first_guid.as_str()));
    // The good one is committed.
    assert_eq!(first.name, "New");
    assert_eq!(second.email, "person2@example.test");
    // The unknown one has no email address, so it is not added to the draft.
    assert_eq!(recipient_ids(&e, id).await, vec![1, 2]);

    let (status, got) = delete(&e, &token, id, json!({"signers": [{"recipientId": "9"}]})).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(item_code(&got["signers"][0]), "UNKNOWN_ENVELOPE_RECIPIENT");
    assert_eq!(got["recipientCount"], "2");
}

// --------------------------------------------- an update that adds (drafts)

const UNKNOWN: &str = "UNKNOWN_ENVELOPE_RECIPIENT";

#[tokio::test]
async fn update_adds_unknown_recipients_to_a_draft() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let mut third = person(3, 1);
    third.as_object_mut().unwrap().remove("routingOrder");
    let body = json!({
        "signers": [{"recipientId": "1", "name": "New"}, third],
        "carbonCopies": [person(4, 2)],
        "certifiedDeliveries": [person(5, 3)],
    });
    let (status, got) = put(&e, &token, id, body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(result_codes(&got), vec!["", "", "", ""]);

    assert_eq!(recipient(&e, id, 1).await.name, "New");
    assert_eq!(recipient_ids(&e, id).await, vec![1, 3, 2, 4, 5]);
    for (i, recipient_id, kind, order) in [
        (1usize, 3, RecipientKind::Signer, 1),
        (2, 4, RecipientKind::CarbonCopy, 2),
        (3, 5, RecipientKind::CertifiedDelivery, 3),
    ] {
        let row = recipient(&e, id, recipient_id).await;
        assert_eq!((row.kind, row.routing_order), (kind, order));
        assert_eq!(row.status, RecipientStatus::Created);
        assert_eq!(row.name, format!("Person {recipient_id}"));
        assert_eq!(row.email, format!("person{recipient_id}@example.test"));
        assert!(row.access_code_hash.is_none() && row.sent_at.is_none());
        assert_eq!(
            got["recipientUpdateResults"][i],
            json!({
                "recipientId": recipient_id.to_string(),
                "recipientIdGuid": row.recipient_id_guid.to_string(),
            })
        );
    }

    let added = |id: &str, kind: &str, order: &str| {
        let pairs = [
            ("recipient_id", id),
            ("recipient_type", kind),
            ("routing_order", order),
        ];
        ("add_recipient".to_owned(), details(&pairs))
    };
    let events = e.audit_after(id, 1).await;
    assert_eq!(events[0].0, "change_recipient");
    assert_eq!(
        events[1..],
        [
            added("3", "signer", "1"),
            added("4", "carbon_copy", "2"),
            added("5", "certified_delivery", "3"),
        ]
    );
}

#[tokio::test]
async fn update_hashes_the_code_of_an_added_recipient() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let (mut third, mut fourth) = (person(3, 1), person(4, 1));
    third["accessCode"] = json!(MARKER);
    fourth["accessCode"] = json!("[omitted]");
    let (_, got) = put(&e, &token, id, json!({"signers": [third, fourth]})).await;
    assert_eq!(result_codes(&got), vec!["", BAD]);
    assert_eq!(recipient_ids(&e, id).await, vec![1, 3, 2]);
    let hash = recipient(&e, id, 3).await.access_code_hash.unwrap();
    assert!(verify_password(&hash, &MARKER.to_lowercase()));
    let (_, listed) = e.on_envelope(op_get(), id, REST, &token, None).await;
    assert_eq!(listed["signers"][1]["accessCode"], "[omitted]");
    for body in [&got, &listed] {
        let text = body.to_string();
        assert!(!text.contains(MARKER) && !text.contains(hash.expose()));
    }
}

/// The codes of an add, each on its item; the other items are committed.
#[tokio::test]
async fn update_checks_an_added_recipient_as_an_add_does() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let with = |id: u32, field: &str, value: Value| {
        let mut sent = person(id, 1);
        sent[field] = value;
        sent
    };
    let body = json!({"signers": [
        {"recipientId": "3", "email": "person3@example.test"},
        // The name comes before the email address.
        {"recipientId": "4", "email": "nobody"},
        with(5, "email", json!("nobody")),
        with(6, "routingOrder", json!("0")),
        with(7, "requireIdLookup", json!(true)),
        person(8, 1),
        {"recipientId": "2", "name": "New"},
    ]});
    let (status, got) = put(&e, &token, id, body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let email = "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT";
    let codes = vec![BAD, BAD, email, BAD, BAD, "", ""];
    assert_eq!(result_codes(&got), codes);
    for i in 0..5usize {
        let item = &got["recipientUpdateResults"][i];
        assert!(item.get("recipientIdGuid").is_none(), "{item}");
    }
    assert_eq!(recipient_ids(&e, id).await, vec![1, 8, 2]);
    assert_eq!(recipient(&e, id, 2).await.name, "New");

    // A `POST` answers the same for the recipients that failed.
    let (_, got) = post(&e, &token, id, body).await;
    assert_eq!(signer_codes(&got)[..5], codes[..5]);
}

#[tokio::test]
async fn update_never_adds_after_the_send() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "sent").await;
    let before = (e.read_envelope(id).await, e.read_recipients(id).await);
    let events = e.audit_records(id).await;
    let mut bad = person(5, 1);
    bad["email"] = json!("nobody");
    bad["routingOrder"] = json!("0");
    let body = json!({
        "signers": [person(3, 1), {"recipientId": "4"}, bad],
        "carbonCopies": [person(6, 3)],
    });
    let (status, got) = put(&e, &token, id, body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(result_codes(&got), vec![UNKNOWN; 4]);
    let after = (e.read_envelope(id).await, e.read_recipients(id).await);
    assert_eq!(after, before);
    assert_eq!(e.audit_records(id).await, events);
}

#[tokio::test]
async fn update_adds_a_repeated_new_id_once() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let mut again = person(3, 1);
    again["name"] = json!("Again");
    let body = json!({"signers": [person(3, 1)], "carbonCopies": [again]});
    let (_, got) = put(&e, &token, id, body).await;
    let dup = "ENVELOPE_HAS_DUPLICATE_RECIPIENTS";
    assert_eq!(result_codes(&got), vec!["", dup]);
    let third = recipient(&e, id, 3).await;
    assert_eq!(third.kind, RecipientKind::Signer);
    assert_eq!(third.name, "Person 3");
    assert_eq!(recipient_ids(&e, id).await, vec![1, 3, 2]);
}

/// Another request sends the draft after the first read: the write sees it.
#[tokio::test]
async fn raced_send_stops_an_update_that_adds() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let raced = e.later_request(
        (Method::PUT, ""),
        id,
        &token,
        Duration::ZERO,
        &json!({"status": "sent"}),
    );
    e.faults.set_after_rollback(1, raced);
    let (status, got) = put(&e, &token, id, json!({"signers": [person(3, 1)]})).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(result_codes(&got), vec![UNKNOWN]);
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Sent);
    assert_eq!(recipient_ids(&e, id).await, vec![1, 2]);
    let events = e.audit_after(id, 1).await;
    assert!(events.iter().all(|(action, _)| action != "add_recipient"));
}

/// Another request adds the recipient after the first read: this one then
/// changes it.
#[tokio::test]
async fn raced_add_makes_an_update_a_change() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let raced = e.later_request(
        (Method::POST, REST),
        id,
        &token,
        Duration::ZERO,
        &json!({"signers": [person(3, 1)]}),
    );
    e.faults.set_after_rollback(1, raced);
    let mut sent = person(3, 1);
    sent["name"] = json!("New");
    sent["accessCode"] = json!(MARKER);
    let (_, got) = put(&e, &token, id, json!({"signers": [sent]})).await;
    assert_eq!(result_codes(&got), vec![""]);
    let third = recipient(&e, id, 3).await;
    assert_eq!(third.name, "New");
    let hash = third.access_code_hash.unwrap();
    assert!(verify_password(&hash, &MARKER.to_lowercase()));
    assert_eq!(
        got["recipientUpdateResults"][0]["recipientIdGuid"],
        third.recipient_id_guid.to_string()
    );
    let events = e.audit_after(id, 1).await;
    let actions: Vec<&str> = events.iter().map(|(action, _)| action.as_str()).collect();
    assert_eq!(actions, vec!["add_recipient", "change_recipient"]);
}

/// A write that lost runs again, up to ten runs, and adds the recipient once.
#[tokio::test]
async fn update_that_adds_retries_after_one_loss() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    e.faults.lose_updates.store(9, Ordering::SeqCst);
    let (_, got) = put(&e, &token, id, json!({"signers": [person(3, 1)]})).await;
    assert_eq!(e.faults.lose_updates.load(Ordering::SeqCst), 0);
    assert_eq!(result_codes(&got), vec![""]);
    assert_eq!(recipient_ids(&e, id).await, vec![1, 3, 2]);
    assert_eq!(e.audit_records(id).await.len(), 2);
}

#[tokio::test]
async fn update_adds_up_to_1000_recipients() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let recipients = json!({"signers": people(1, 999)});
    let id = create(&e, &token, "created", recipients).await;
    let body = json!({"signers": [
        person(1000, 1),
        person(1001, 1),
        {"recipientId": "1", "name": "New"},
    ]});
    let (_, got) = put(&e, &token, id, body).await;
    assert_eq!(result_codes(&got), vec!["", BAD, ""]);
    let expected: Vec<u32> = (1..=1000).collect();
    assert_eq!(recipient_ids(&e, id).await, expected);
    assert_eq!(recipient(&e, id, 1).await.name, "New");
}

/// A field that is not built fails the whole call and is named.
#[tokio::test]
async fn refused_recipient_fields_name_the_field() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let before = e.read_envelope(id).await;
    let mut verified = person(3, 1);
    verified["identityVerification"] = json!("7");
    for (body, field) in [
        (json!({"signers": [person(3, 1)], "editors": []}), "editors"),
        (
            json!({"signers": [person(4, 1), verified]}),
            "identityVerification",
        ),
    ] {
        for op in [op_post(), op_put()] {
            let got = e.on_envelope(op, id, REST, &token, Some(&body)).await;
            assert_code(&got, "NOT_IMPLEMENTED_IN_THIS_RELEASE");
            assert!(got.1["message"].as_str().unwrap().contains(field));
        }
    }
    assert_eq!(e.read_envelope(id).await, before);
}

/// So does a field whose value asks for something, on one recipient of two:
/// the other one is not changed either.
#[tokio::test]
async fn asked_recipient_field_fails_the_whole_call() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let before = (e.read_envelope(id).await, e.read_recipients(id).await);
    let body = json!({"signers": [
        {"recipientId": "1", "name": "New"},
        {"recipientId": "2", "excludedDocuments": ["1"]},
    ]});
    let got = put(&e, &token, id, body).await;
    assert_code(&got, "NOT_IMPLEMENTED_IN_THIS_RELEASE");
    let message = got.1["message"].as_str().unwrap();
    assert!(message.ends_with(": excludedDocuments"), "{message}");
    let after = (e.read_envelope(id).await, e.read_recipients(id).await);
    assert_eq!(after, before);
}

// ------------------------------------------------------------ access codes

#[tokio::test]
async fn access_code_never_returned() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut first = person(1, 1);
    first["accessCode"] = json!(MARKER);
    let id = create(&e, &token, "created", json!({"signers": [first]})).await;

    let mut second = person(2, 1);
    second["accessCode"] = json!(MARKER);
    let (_, added) = post(&e, &token, id, json!({"signers": [second, person(3, 1)]})).await;
    assert_eq!(added["signers"][0]["accessCode"], "[omitted]");
    assert!(added["signers"][1].get("accessCode").is_none());
    let change = json!({"signers": [{"recipientId": "3", "accessCode": MARKER}]});
    let (_, changed) = put(&e, &token, id, change).await;
    assert_eq!(result_codes(&changed), vec![""]);

    let (_, listed) = e.on_envelope(op_get(), id, REST, &token, None).await;
    let include = "?include=recipients";
    let op = ("Envelopes_GetEnvelope", Method::GET);
    let (_, envelope) = e.on_envelope(op, id, include, &token, None).await;
    for signers in [&listed["signers"], &envelope["recipients"]["signers"]] {
        for i in 0..3usize {
            assert_eq!(signers[i]["accessCode"], "[omitted]", "{signers}");
        }
    }
    let rows = e.read_recipients(id).await;
    let (_, removed) = delete_one(&e, &token, id, "3").await;
    assert_eq!(removed["signers"][0]["accessCode"], "[omitted]");
    for row in &rows {
        let hash = row.access_code_hash.as_ref().unwrap();
        // Codes are not case-sensitive (D-0152).
        assert!(verify_password(hash, &MARKER.to_lowercase()));
        for body in [&added, &changed, &listed, &envelope, &removed] {
            let text = body.to_string();
            assert!(!text.contains(MARKER) && !text.contains(hash.expose()));
        }
    }
}

/// A client sends back what a `GET` gave it.
#[tokio::test]
async fn omitted_access_code_keeps_the_code() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut first = person(1, 1);
    first["accessCode"] = json!(MARKER);
    let recipients = json!({"signers": [first, person(2, 1)]});
    let id = create(&e, &token, "created", recipients).await;
    let hash = recipient(&e, id, 1).await.access_code_hash;
    assert!(hash.is_some());

    let body = json!({"signers": [
        {"recipientId": "1", "name": "New", "accessCode": "[omitted]"},
        {"recipientId": "2", "name": "New", "accessCode": "[omitted]"},
    ]});
    let (_, got) = put(&e, &token, id, body).await;
    assert_eq!(result_codes(&got), vec!["", ""]);
    let first = recipient(&e, id, 1).await;
    assert_eq!(first.name, "New");
    assert!(first.access_code_hash == hash);
    // Without a stored code there is still none.
    assert!(recipient(&e, id, 2).await.access_code_hash.is_none());
}

#[tokio::test]
async fn empty_access_code_clears_it() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut first = person(1, 1);
    first["accessCode"] = json!(MARKER);
    first["clientUserId"] = json!("77");
    let id = create(&e, &token, "created", json!({"signers": [first]})).await;
    let row = recipient(&e, id, 1).await;
    assert!(row.access_code_hash.is_some());
    assert_eq!(row.client_user_id.as_deref(), Some("77"));

    let body = json!({"signers": [{"recipientId": "1", "accessCode": "", "clientUserId": ""}]});
    let (_, got) = put(&e, &token, id, body).await;
    assert_eq!(result_codes(&got), vec![""]);
    let expected = RecipientRow {
        template_required: None,
        access_code_hash: None,
        client_user_id: None,
        auth_version: 2,
        link_version: 2,
        ..row
    };
    assert_eq!(recipient(&e, id, 1).await, expected);
}

// -------------------------------------------------------- after the send

#[tokio::test]
async fn after_send_only_unacted_change() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "sent").await;
    // Recipient 1 has opened the envelope.
    let mut first = recipient(&e, id, 1).await;
    first.status = RecipientStatus::Delivered;
    first.delivered_at = Some(t0());
    set_recipient(&e, id, &first).await;

    let body = json!({"signers": [
        {"recipientId": "1", "name": "New"},
        {"recipientId": "2", "name": "New"},
    ]});
    let (status, got) = put(&e, &token, id, body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(result_codes(&got), vec!["RECIPIENT_UPDATE_FAILED", ""]);
    // Also when nothing would differ.
    let same = json!({"signers": [{"recipientId": "1", "name": "Person 1"}]});
    let (_, got) = put(&e, &token, id, same).await;
    assert_eq!(result_codes(&got), vec!["RECIPIENT_UPDATE_FAILED"]);
    assert_eq!(recipient(&e, id, 1).await, first);
    assert_eq!(recipient(&e, id, 2).await.name, "New");

    // A recipient in the current order is activated at once, a later one not.
    let add = json!({"signers": [person(3, 1), person(4, 3)]});
    let (_, got) = post(&e, &token, id, add).await;
    assert_eq!(got["signers"][0]["status"], "sent");
    assert!(got["signers"][0]["sentDateTime"].is_string());
    assert_eq!(got["signers"][1]["status"], "created");
    assert_eq!(got["currentRoutingOrder"], "1");
    assert_eq!(recipient(&e, id, 3).await.status, RecipientStatus::Sent);

    let refused = "ENVELOPE_INVALID_STATUS";
    let gone = json!({"signers": [{"recipientId": "1"}, {"recipientId": "2"}]});
    let (_, got) = delete(&e, &token, id, gone).await;
    assert_eq!(item_code(&got["signers"][0]), refused);
    assert_eq!(item_code(&got["signers"][1]), "");
    assert_code(&delete_one(&e, &token, id, "1").await, refused);
    assert_eq!(recipient_ids(&e, id).await, vec![1, 3, 4]);
}

/// Opened, signed or declined: the error is that recipient's, and the others
/// are saved. One who has not acted, but may not go below a recipient who has
/// opened, keeps `ENVELOPE_INVALID_STATUS` (D-0133).
#[tokio::test]
async fn changing_a_recipient_who_has_opened() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for acted in [
        RecipientStatus::Delivered,
        RecipientStatus::Completed,
        RecipientStatus::Declined,
    ] {
        let id = create_two(&e, &token, "sent").await;
        let mut first = recipient(&e, id, 1).await;
        first.status = acted;
        set_recipient(&e, id, &first).await;
        let body = json!({"signers": [
            {"recipientId": "1", "name": "New", "email": "new@example.test"},
            {"recipientId": "2", "name": "New"},
        ]});
        let (status, got) = put(&e, &token, id, body).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        assert_eq!(result_codes(&got), vec!["RECIPIENT_UPDATE_FAILED", ""]);
        assert_eq!(recipient(&e, id, 1).await, first);
        assert_eq!(recipient(&e, id, 2).await.name, "New");
    }

    let two = json!({"signers": [person(1, 2), person(2, 3)]});
    let id = create(&e, &token, "sent", two).await;
    let mut first = recipient(&e, id, 1).await;
    first.status = RecipientStatus::Delivered;
    set_recipient(&e, id, &first).await;
    let below = json!({"signers": [{"recipientId": "2", "routingOrder": "1"}]});
    let (_, got) = put(&e, &token, id, below).await;
    assert_eq!(result_codes(&got), vec!["ENVELOPE_INVALID_STATUS"]);
}

/// The whole call fails, also for the recipients it could have removed.
#[tokio::test]
async fn remove_last_actor_incomplete() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let recipients = json!({
        "signers": [person(1, 1), person(2, 1)],
        "carbonCopies": [person(3, 1)],
    });
    let id = create(&e, &token, "sent", recipients.clone()).await;
    let before = (e.read_envelope(id).await, e.read_recipients(id).await);
    let both = json!({"signers": [{"recipientId": "1"}, {"recipientId": "2"}]});
    let got = delete(&e, &token, id, both.clone()).await;
    assert_code(&got, "ENVELOPE_IS_INCOMPLETE");
    let after = (e.read_envelope(id).await, e.read_recipients(id).await);
    assert_eq!(after, before);
    assert_eq!(e.audit_records(id).await.len(), 2);

    assert_eq!(delete_one(&e, &token, id, "1").await.0, StatusCode::OK);
    let got = delete_one(&e, &token, id, "2").await;
    assert_code(&got, "ENVELOPE_IS_INCOMPLETE");
    assert_eq!(recipient_ids(&e, id).await, vec![2, 3]);

    // A draft may lose them all.
    let draft = create(&e, &token, "created", recipients).await;
    let (status, got) = delete(&e, &token, draft, both).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(recipient_ids(&e, draft).await, vec![3]);
}

/// Every write fails as a whole with `ENVELOPE_INVALID_STATUS` and changes
/// nothing; a read goes on working.
async fn assert_read_only(e: &Env, token: &str, id: EnvelopeId) {
    let before = (e.read_envelope(id).await, e.read_recipients(id).await);
    let body = json!({"signers": [person(1, 1)]});
    for (op, rest) in [
        (op_post(), REST),
        (op_put(), REST),
        (op_delete(), REST),
        (op_delete_one(), "/recipients/1"),
    ] {
        let got = e
            .on_envelope(op.clone(), id, rest, token, Some(&body))
            .await;
        assert_code(&got, "ENVELOPE_INVALID_STATUS");
        // Also when the request names nothing.
        if rest == REST {
            let got = e.on_envelope(op, id, rest, token, None).await;
            assert_code(&got, "ENVELOPE_INVALID_STATUS");
        }
    }
    let after = (e.read_envelope(id).await, e.read_recipients(id).await);
    assert_eq!(after, before);
    let (status, got) = e.on_envelope(op_get(), id, REST, token, None).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["recipientCount"], "2");
}

#[tokio::test]
async fn bin_draft_children_read_only() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    e.set_row(id, |row| {
        row.folder = Folder::RecycleBin;
        row.deleted_at = Some(t0());
    })
    .await;
    assert_read_only(&e, &token, id).await;
}

#[tokio::test]
async fn recipients_frozen_when_final() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for status in [
        EnvelopeStatus::Completed,
        EnvelopeStatus::Declined,
        EnvelopeStatus::Voided,
    ] {
        let id = create_two(&e, &token, "sent").await;
        e.set_row(id, move |row| row.status = status).await;
        assert_read_only(&e, &token, id).await;
    }
}

// --------------------------------------------- visibility, audit, writes

#[tokio::test]
async fn others_envelopes_do_not_exist() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let other = e.other_sender().await;
    let admin = e.token_a(&e.admin_a).await;
    let before = e.read_envelope(id).await;
    let body = json!({"signers": [{"recipientId": "2"}]});
    let ops = [
        (op_get(), REST, None),
        (op_post(), REST, Some(&body)),
        (op_put(), REST, Some(&body)),
        (op_delete(), REST, Some(&body)),
        (op_delete_one(), "/recipients/1", None),
        // Before any other answer about the envelope.
        (op_delete_one(), "/recipients/abc", None),
    ];
    for (op, rest, body) in ops.clone() {
        let got = e.on_envelope(op, id, rest, &other, body).await;
        assert_code(&got, "ENVELOPE_DOES_NOT_EXIST");
    }
    assert_eq!(e.read_envelope(id).await, before);
    for (op, rest, body) in ops.into_iter().take(5) {
        let (status, got) = e.on_envelope(op, id, rest, &admin, body).await;
        assert!(status.is_success(), "{got}");
    }
}

#[tokio::test]
async fn audit_names_ids_only() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let mut third = person(3, 2);
    third["name"] = json!(MARKER);
    third["accessCode"] = json!(MARKER);
    let add = json!({"signers": [third, person(1, 1)], "carbonCopies": [person(4, 1)]});
    post(&e, &token, id, add).await;
    let change = json!({"signers": [{"recipientId": "3", "note": MARKER, "routingOrder": 5}]});
    put(&e, &token, id, change).await;
    delete(&e, &token, id, json!({"signers": [{"recipientId": "3"}]})).await;
    delete_one(&e, &token, id, "4").await;

    let event = |action: &str, pairs: &[(&str, &str)]| (action.to_owned(), details(pairs));
    assert_eq!(
        e.audit_after(id, 1).await,
        vec![
            event(
                "add_recipient",
                &[
                    ("recipient_id", "3"),
                    ("recipient_type", "signer"),
                    ("routing_order", "2"),
                ]
            ),
            event(
                "add_recipient",
                &[
                    ("recipient_id", "4"),
                    ("recipient_type", "carbon_copy"),
                    ("routing_order", "1"),
                ]
            ),
            event(
                "change_recipient",
                &[("recipient_id", "3"), ("routing_order", "5")]
            ),
            event("remove_recipient", &[("recipient_id", "3")]),
            event("remove_recipient", &[("recipient_id", "4")]),
        ]
    );
}

#[tokio::test]
async fn no_change_writes_nothing() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for status in ["created", "sent"] {
        let id = create_two(&e, &token, status).await;
        let before = (e.read_envelope(id).await, e.read_recipients(id).await);
        let events = e.audit_records(id).await;
        let mut first = person(1, 1);
        first["accessCode"] = json!("[omitted]");
        first["clientUserId"] = json!("");
        let body = json!({"signers": [first, {"recipientId": "2", "routingOrder": ""}]});
        let (code, got) = put(&e, &token, id, body).await;
        assert_eq!(code, StatusCode::OK, "{got}");
        assert_eq!(result_codes(&got), vec!["", ""]);
        let after = (e.read_envelope(id).await, e.read_recipients(id).await);
        assert_eq!(after, before);
        assert_eq!(e.audit_records(id).await, events);
    }
}

#[tokio::test]
async fn change_retries_after_one_loss() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    e.faults.lose_updates.store(1, Ordering::SeqCst);
    let (status, got) = post(&e, &token, id, json!({"signers": [person(3, 1)]})).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(e.faults.lose_updates.load(Ordering::SeqCst), 0);
    assert_eq!(item_code(&got["signers"][0]), "");
    assert_eq!(recipient_ids(&e, id).await, vec![1, 3, 2]);
    assert_eq!(e.read_envelope(id).await.version, 2);
    assert_eq!(e.audit_records(id).await.len(), 2);
}

#[tokio::test]
async fn change_that_always_loses_is_invalid_status() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let before = (e.read_envelope(id).await, e.read_recipients(id).await);
    e.faults.lose_updates.store(10, Ordering::SeqCst);
    let got = post(&e, &token, id, json!({"signers": [person(3, 1)]})).await;
    assert_code(&got, "ENVELOPE_INVALID_STATUS");
    assert_eq!(e.faults.lose_updates.load(Ordering::SeqCst), 0);
    let after = (e.read_envelope(id).await, e.read_recipients(id).await);
    assert_eq!(after, before);
    assert_eq!(e.audit_records(id).await.len(), 1);
}

/// Another request ends the envelope after the first read: the write sees it.
#[tokio::test]
async fn raced_final_status_refused() {
    for status in [
        EnvelopeStatus::Completed,
        EnvelopeStatus::Declined,
        EnvelopeStatus::Voided,
    ] {
        for op in [op_post(), op_put()] {
            let e = env().await;
            let token = e.token_a(&e.sender_a).await;
            let id = create_two(&e, &token, "sent").await;
            let rows = e.read_recipients(id).await;
            let events = e.audit_records(id).await;
            let (store, viewer) = (e.store.clone(), e.admin_viewer());
            let race = change_row(store, e.a.id, viewer, id, move |row| row.status = status);
            e.faults.set_after_rollback(1, race);
            // One to add, and one to change.
            let body = json!({"signers": [person(3, 1), {"recipientId": "2", "name": "New"}]});
            let got = e.on_envelope(op, id, REST, &token, Some(&body)).await;
            assert_code(&got, "ENVELOPE_INVALID_STATUS");
            // Only the other request has written.
            let envelope = e.read_envelope(id).await;
            assert_eq!((envelope.status, envelope.version), (status, 2));
            assert_eq!(e.read_recipients(id).await, rows);
            assert_eq!(e.audit_records(id).await, events);
        }
    }
}

/// Another request writes, 5 seconds later, while this one is still before
/// its write: no time this one records is earlier.
#[tokio::test]
async fn times_follow_a_raced_write() {
    let mut new = person(3, 1);
    new["accessCode"] = json!(MARKER);
    let change = json!({"recipientId": "2", "accessCode": MARKER});
    for (op, signer) in [(op_post(), new), (op_put(), change)] {
        let e = env().await;
        let token = e.token_a(&e.sender_a).await;
        let id = create_two(&e, &token, "sent").await;
        let added = op.1 == Method::POST;
        let raced = e.later_request(
            (Method::POST, "/custom_fields"),
            id,
            &token,
            Duration::seconds(5),
            &json!({"textCustomFields": [{"name": "Raced"}]}),
        );
        e.faults.set_after_rollback(1, raced);
        let body = json!({"signers": [signer]});
        let (status, got) = e.on_envelope(op, id, REST, &token, Some(&body)).await;
        assert!(status.is_success(), "{got}");
        let raced_at = e.assert_recorded_after(id, "add_custom_field").await;
        assert_eq!(raced_at, t0() + Duration::seconds(5));
        if added {
            // In the current routing order, so sent at once.
            assert!(recipient(&e, id, 3).await.sent_at.unwrap() >= raced_at);
        } else {
            assert!(recipient(&e, id, 2).await.access_code_hash.is_some());
        }
    }
}

/// `[omitted]` is what an answer says in place of a code: a new recipient
/// cannot have it as its code.
#[tokio::test]
async fn omitted_access_code_refused_on_a_new_recipient() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let with_code = |id: u32, code: &str| {
        let mut sent = person(id, 1);
        sent["accessCode"] = json!(code);
        sent
    };
    let signers = json!([person(1, 1), with_code(2, "[omitted]")]);
    assert_code(&try_create(&e, &token, signers).await, BAD);
    assert_eq!(e.envelope_count().await, 0);

    let id = create_two(&e, &token, "created").await;
    let body = json!({"signers": [
        with_code(3, "before"),
        with_code(4, "[omitted]"),
        with_code(5, "[Omitted]"),
    ]});
    let (status, got) = post(&e, &token, id, body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(signer_codes(&got), vec!["", BAD, ""]);
    assert_eq!(recipient_ids(&e, id).await, vec![1, 3, 5, 2]);
    for (recipient_id, code) in [(3, "before"), (5, "[omitted]")] {
        let hash = recipient(&e, id, recipient_id).await.access_code_hash;
        assert!(verify_password(&hash.unwrap(), code));
    }
}

// ------------------------------------------------------- the envelope's cap

/// The signers `from` to `to`, all in routing order 1.
fn people(from: u32, to: u32) -> Vec<Value> {
    (from..=to).map(|id| person(id, 1)).collect()
}

/// The codes of the signers of an answer, in order.
fn signer_codes(body: &Value) -> Vec<&str> {
    let signers = body["signers"].as_array().unwrap();
    signers.iter().map(item_code).collect()
}

/// The answer to a create of a draft with these signers.
async fn try_create(e: &Env, token: &str, signers: Value) -> (StatusCode, Value) {
    let definition = json!({"status": "created", "recipients": {"signers": signers}});
    let path = account_path(e.a.id, "/envelopes");
    let op = "Envelopes_PostEnvelopes";
    let (status, _, body) = e
        .call(op, Method::POST, &path, Some(token), Some(&definition))
        .await;
    (status, body)
}

#[tokio::test]
async fn create_with_more_than_1000_recipients_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let got = try_create(&e, &token, json!(people(1, 1001))).await;
    assert_code(&got, BAD);
    assert_eq!(e.envelope_count().await, 0);

    let (status, got) = try_create(&e, &token, json!(people(1, 1000))).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    let id = got["envelopeId"].as_str().unwrap().parse().unwrap();
    assert_eq!(e.read_recipients(id).await.len(), 1000);
}

/// Each recipient beyond 1000 fails alone.
#[tokio::test]
async fn an_envelope_has_at_most_1000_recipients() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let recipients = json!({"signers": people(1, 998)});
    let id = create(&e, &token, "created", recipients).await;
    let mut bad = person(2000, 1);
    bad["email"] = json!("nobody");
    let dup = "ENVELOPE_HAS_DUPLICATE_RECIPIENTS";
    let email = "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT";
    let body = json!({"signers": [
        person(1, 1),
        person(999, 1),
        bad,
        person(1000, 1),
        person(1001, 1),
        person(1002, 1),
    ]});
    let (status, got) = post(&e, &token, id, body).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    // One that failed takes no place.
    assert_eq!(signer_codes(&got), vec![dup, "", email, "", BAD, BAD]);
    assert_eq!(got["recipientCount"], "1000");
    let expected: Vec<u32> = (1..=1000).collect();
    assert_eq!(recipient_ids(&e, id).await, expected);

    // A change adds none, and one that goes makes room.
    let change = json!({"signers": [{"recipientId": "1000", "name": "New"}]});
    let (_, got) = put(&e, &token, id, change).await;
    assert_eq!(result_codes(&got), vec![""]);
    assert_eq!(recipient(&e, id, 1000).await.name, "New");
    assert_eq!(delete_one(&e, &token, id, "5").await.0, StatusCode::OK);
    let (_, got) = post(&e, &token, id, json!({"signers": people(1001, 1002)})).await;
    assert_eq!(signer_codes(&got), vec!["", BAD]);
}

/// The cap counts what another request added after the first read.
#[tokio::test]
async fn raced_recipient_counts_toward_the_cap() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let recipients = json!({"signers": people(1, 998)});
    let id = create(&e, &token, "created", recipients).await;
    let raced = e.later_request(
        (Method::POST, REST),
        id,
        &token,
        Duration::ZERO,
        &json!({"signers": [person(1500, 1)]}),
    );
    e.faults.set_after_rollback(1, raced);
    let (_, got) = post(&e, &token, id, json!({"signers": people(999, 1000)})).await;
    assert_eq!(signer_codes(&got), vec!["", BAD]);
    let mut expected: Vec<u32> = (1..=999).collect();
    expected.push(1500);
    assert_eq!(recipient_ids(&e, id).await, expected);
}

/// 1000 items pass, 1001 fail the whole call, on every operation that takes a
/// list.
#[tokio::test]
async fn more_than_1000_items_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create_two(&e, &token, "created").await;
    let before = e.read_envelope(id).await;
    for (count, refused) in [(1000usize, false), (1001, true)] {
        let items = vec![json!({}); count];
        // Two lists count together.
        let body = json!({"signers": items[..600], "carbonCopies": items[600..]});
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

// ------------------------------------------------- the account's code format

/// The codes of a request, each on a recipient of its own from `first` on.
fn with_codes(first: u32, codes: &[&str]) -> Value {
    let signers = (first..).zip(codes).map(|(id, code)| {
        let mut signer = person(id, 1);
        signer["accessCode"] = json!(code);
        signer
    });
    json!({"signers": signers.collect::<Vec<_>>()})
}

/// Only the code that breaks the account's format fails, on a list that item.
async fn access_code_format() {
    const GOOD: &str = "marker-7";
    // Too short, and without a letter, a digit or a special character.
    const POOR: [&str; 5] = ["mar-7", "7777-777", "marker-x", "marker77", "marker 7"];
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    // Alone the parts do nothing.
    e.set_settings(&json!({"accessCodeFormat": {
        "minimumLength": 6,
        "letterRequired": true,
        "numberRequired": true,
        "specialCharacterRequired": true,
    }}))
    .await;
    let unchecked = "2".repeat(51);
    let id = create(&e, &token, "created", with_codes(1, &["1", &unchecked])).await;
    let first = recipient(&e, id, 1).await.access_code_hash;
    e.set_settings(&json!({"accessCodeFormat": {"formatRequired": true}}))
        .await;

    let envelopes = e.envelope_count().await;
    // Codes are documented with 50 characters at most.
    let longest = format!("marker-7{}", "ä".repeat(42));
    let long = format!("{longest}ä");
    for code in POOR
        .into_iter()
        .chain(["marker-7<", "marker-7#", long.as_str()])
    {
        for status in ["created", "sent"] {
            let body = json!({
                "status": status,
                "documents": [inline_doc(1, &pdf(100))],
                "recipients": with_codes(1, &[GOOD, code]),
            });
            let path = account_path(e.a.id, "/envelopes");
            let (status, _, answer) = e
                .call(
                    "Envelopes_PostEnvelopes",
                    Method::POST,
                    &path,
                    Some(&token),
                    Some(&body),
                )
                .await;
            assert_code(&(status, answer.clone()), BAD);
            let message = answer["message"].as_str().unwrap();
            assert!(message.ends_with(": accessCode"), "{message}");
            assert!(!message.contains(code), "{message}");
        }
    }
    assert_eq!(e.envelope_count().await, envelopes);
    create(&e, &token, "sent", with_codes(1, &[GOOD, &longest])).await;

    let (_, added) = post(&e, &token, id, with_codes(3, &[POOR[0], GOOD, &long])).await;
    let codes: Vec<_> = added["signers"]
        .as_array()
        .unwrap()
        .iter()
        .map(item_code)
        .collect();
    assert_eq!(codes, [BAD, "", BAD]);
    assert!(!added.to_string().contains(POOR[0]));
    // A change, an addition by `PUT`, and the code that is there already.
    let body = json!({"signers": [
        {"recipientId": "1", "note": "Kept", "accessCode": "[omitted]"},
        {"recipientId": "2", "accessCode": POOR[1]},
        {"recipientId": "4", "accessCode": GOOD},
        with_codes(5, &[POOR[2]])["signers"][0],
        {"recipientId": "2", "accessCode": ""},
    ]});
    let (_, changed) = put(&e, &token, id, body).await;
    assert_eq!(
        result_codes(&changed),
        ["", BAD, "", BAD, "ENVELOPE_HAS_DUPLICATE_RECIPIENTS"]
    );
    let row = recipient(&e, id, 1).await;
    assert_eq!(row.note.as_deref(), Some("Kept"));
    assert!(row.access_code_hash == first);
    for (code, expected) in [(&long, BAD), (&longest, "")] {
        let body = json!({"signers": [{"recipientId": "2", "accessCode": code}]});
        let (_, changed) = put(&e, &token, id, body).await;
        assert_eq!(result_codes(&changed), [expected]);
    }
    // One without a code needs none.
    let clear = json!({"signers": [{"recipientId": "2", "accessCode": ""}]});
    let (_, cleared) = put(&e, &token, id, clear).await;
    assert_eq!(result_codes(&cleared), [""]);
}

/// A refused code is in no log.
#[tokio::test]
#[tracing_test::traced_test]
async fn a_refused_code_is_not_logged() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    e.set_settings(&json!({"accessCodeFormat": {"formatRequired": true, "minimumLength": 50}}))
        .await;
    let id = create_two(&e, &token, "created").await;
    let (_, added) = post(&e, &token, id, with_codes(3, &[MARKER])).await;
    assert_eq!(item_code(&added["signers"][0]), BAD);
    assert!(logs_contain("account settings changed"));
    assert!(!logs_contain(MARKER));
}
