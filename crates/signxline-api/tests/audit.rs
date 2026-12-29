//! An envelope's audit events (Plan 1.3 Task 11; spec §7.3, §8.6; D-0130,
//! D-0137): the events in order with their fields, the chain behind them,
//! details that name IDs only, and who may read them.

mod common;

use axum::http::{Method, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::{Env, account_path, assert_code, env, error_code, inline_doc, pdf, person, t0};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use signxline_core::audit::verify_chain;
use signxline_store::{AuditEventRow, Builtin};
use time::format_description::well_known::Rfc3339;

const REST: &str = "/audit_events";
/// The names of an event's fields, in order (spec §8.6).
const NAMES: [&str; 8] = [
    "logTime",
    "Source",
    "UserName",
    "UserId",
    "Action",
    "Message",
    "EnvelopeStatus",
    "ClientIPAddress",
];
/// Values only the test sends, so that finding one means it leaked.
const NAME_MARKER: &str = "NAME-MARKER-a3c91e";
const EMAIL_MARKER: &str = "email-marker-5d07b2";
const DOC_MARKER: &str = "DOC-MARKER-e8f416";
const REASON_MARKER: &str = "REASON-MARKER-2b6d90";

// ----------------------------------------------------------------- helpers

fn op_get() -> (&'static str, Method) {
    ("AuditEvents_GetAuditEvents", Method::GET)
}

fn op_update() -> (&'static str, Method) {
    ("Envelopes_PutEnvelope", Method::PUT)
}

/// `GET …/audit_events` of the envelope `id` of account A.
async fn get(e: &Env, token: &str, id: EnvelopeId) -> (StatusCode, Value) {
    e.on_envelope(op_get(), id, REST, token, None).await
}

/// `PUT` of the envelope `id` with `body`, which must succeed.
async fn update(e: &Env, token: &str, id: EnvelopeId, body: Value) {
    let (status, got) = e.on_envelope(op_update(), id, "", token, Some(&body)).await;
    assert_eq!(status, StatusCode::OK, "{got}");
}

/// The envelope's stored events, by `seq`, read with an admin viewer.
async fn stored(e: &Env, id: EnvelopeId) -> Vec<AuditEventRow> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx
        .audit_events(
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

/// The value of the field `name` of an event of the answer.
fn field<'a>(event: &'a Value, name: &str) -> &'a str {
    let fields = event["eventFields"].as_array().unwrap();
    let found = fields.iter().find(|f| f["name"] == name);
    found.unwrap()["value"].as_str().unwrap()
}

/// The events of an answer.
fn events(body: &Value) -> &Vec<Value> {
    body["auditEvents"].as_array().unwrap()
}

// ------------------------------------------------------------------ tests

#[tokio::test]
async fn audit_events_after_create_send_void() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let definition = json!({
        "status": "created",
        "documents": [inline_doc(1, &pdf(100))],
        "recipients": {"signers": [person(1, 1)]},
    });
    let id = e.create_envelope(&token, &definition).await;
    update(&e, &token, id, json!({"status": "sent"})).await;
    update(
        &e,
        &token,
        id,
        json!({"status": "voided", "voidedReason": "R"}),
    )
    .await;

    let (status, body) = get(&e, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let got = events(&body);
    let actions: Vec<&str> = got.iter().map(|ev| field(ev, "Action")).collect();
    assert_eq!(actions, vec!["create", "send", "void"]);
    let statuses: Vec<&str> = got.iter().map(|ev| field(ev, "EnvelopeStatus")).collect();
    assert_eq!(statuses, vec!["created", "sent", "voided"]);
    let sentences = ["Envelope created", "Envelope sent", "Envelope voided"];
    let log_time = t0().format(&Rfc3339).unwrap();
    for (ev, sentence) in got.iter().zip(sentences) {
        let names: Vec<&str> = ev["eventFields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, NAMES, "{ev}");
        assert_eq!(field(ev, "Source"), "API", "{ev}");
        assert_eq!(field(ev, "UserId"), e.sender_a.id.to_string(), "{ev}");
        assert_eq!(field(ev, "UserName"), e.sender_a.name, "{ev}");
        assert_eq!(field(ev, "logTime"), log_time, "{ev}");
        let message = field(ev, "Message");
        assert!(
            message == sentence || message.starts_with(&format!("{sentence} (")),
            "{ev}"
        );
    }

    // The answer is the stored chain, which verifies.
    let rows = stored(&e, id).await;
    let chain: Vec<_> = rows.iter().map(|r| (r.record.clone(), r.hash)).collect();
    assert_eq!(verify_chain(&chain), Ok(()));
    assert_eq!(rows.len(), got.len());
    for (row, ev) in rows.iter().zip(got) {
        assert_eq!(field(ev, "Action"), row.record.action);
        let ip = row.record.client_ip.clone().unwrap_or_default();
        assert_eq!(field(ev, "ClientIPAddress"), ip);
    }
}

#[tokio::test]
async fn audit_details_hold_ids_only() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let content = pdf(150);
    let definition = json!({
        "status": "sent",
        "documents": [{
            "documentId": "1",
            "name": format!("{DOC_MARKER}.pdf"),
            "documentBase64": STANDARD.encode(&content),
        }],
        "recipients": {"signers": [{
            "recipientId": "1",
            "name": format!("Signer {NAME_MARKER}"),
            "email": format!("{EMAIL_MARKER}@example.test"),
            "routingOrder": "1",
        }]},
    });
    let id = e.create_envelope(&token, &definition).await;
    let reason = format!("Because {REASON_MARKER}");
    update(
        &e,
        &token,
        id,
        json!({"status": "voided", "voidedReason": reason}),
    )
    .await;

    let (status, body) = get(&e, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let actions: Vec<&str> = events(&body).iter().map(|ev| field(ev, "Action")).collect();
    assert_eq!(actions, vec!["create", "send", "void"]);
    let text = body.to_string();
    let encoded = STANDARD.encode(&content);
    for marker in [
        NAME_MARKER,
        EMAIL_MARKER,
        DOC_MARKER,
        REASON_MARKER,
        encoded.as_str(),
    ] {
        assert!(!text.contains(marker), "{marker} leaked: {text}");
    }
}

#[tokio::test]
async fn audit_events_hidden_from_non_sender() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let definition = json!({
        "status": "created",
        "documents": [inline_doc(1, &pdf(100))],
        "recipients": {"signers": [person(1, 1)]},
    });
    let id = e.create_envelope(&token, &definition).await;

    // The sender and an admin of the account see them.
    let admin = e.token_a(&e.admin_a).await;
    for who in [&token, &admin] {
        let (status, body) = get(&e, who, id).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(events(&body).len(), 1, "{body}");
    }

    // Another member who is not an admin: as if it did not exist (D-0130).
    let other = e.other_sender().await;
    assert_code(&get(&e, &other, id).await, "ENVELOPE_DOES_NOT_EXIST");
    // An envelope that does not exist.
    assert_code(
        &get(&e, &token, EnvelopeId::new()).await,
        "ENVELOPE_DOES_NOT_EXIST",
    );
    // An admin of another account only, on this account's path: the guard
    // reads the memberships now, not the token's accounts (D-0129).
    let outsider = e.add_user("Outsider", "outsider@example.test").await;
    e.add_member(outsider.id, e.b.id, Builtin::Admin).await;
    let elsewhere = e.token(&outsider, e.b.id, &["signature"]).await;
    let (status, body) = get(&e, &elsewhere, id).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(error_code(&body), "USER_AUTHENTICATION_FAILED", "{body}");
    // An admin of both accounts, on B's path, asking for A's envelope: the
    // handler reads in the path's account only (spec §7.3).
    e.add_member(e.admin_a.id, e.b.id, Builtin::Admin).await;
    let in_b = e.token(&e.admin_a, e.b.id, &["signature"]).await;
    let (status, _, body) = e
        .call(
            "AuditEvents_GetAuditEvents",
            Method::GET,
            &account_path(e.b.id, &format!("/envelopes/{id}{REST}")),
            Some(&in_b),
            None,
        )
        .await;
    assert_code(&(status, body), "ENVELOPE_DOES_NOT_EXIST");
}
