//! Manual holds: before the dispatch, and before a routing order.
mod common;
#[path = "common/gates.rs"]
mod gates;
use axum::http::{Method, StatusCode};
use common::*;
use serde_json::{Value, json};
use signxline_core::{EnvelopeId, envelope::EnvelopeStatus, mail::MailKind};
use signxline_store::WorkflowRow;
use std::sync::atomic::Ordering;
use time::Duration;

on_both_databases! {first_gate_of_a_disabled_sender, first_gate_without_the_right, first_pause, whole_reset, resume_conflict, next_hold, next_send, bin_armed, define_and_send, step_routes, refused_edits, included, sender_gone, restricted_pause,}

const PUT: (&str, Method) = ("Envelopes_PutEnvelope", Method::PUT);
const WORKFLOW: &str = "/workflow";
const FROZEN: &str = "WORKFLOW_UPDATE_NOT_ALLOWED";

fn body(status: &str, workflow: Value) -> Value {
    json!({
        "status":status, "emailSubject":"Paused", "workflow":workflow,
        "documents":[inline_doc(1,&pdf::letter_hello())],
        "recipients":{"signers":[person(1,1),person(2,2)],"carbonCopies":[person(3,1)]},
        "notification":{"expirations":{"expireEnabled":true,"expireAfter":5}}
    })
}
fn step(order: u32) -> Value {
    json!({"action":"pause_before","triggerOnItem":"routing_order","itemId":order.to_string()})
}
fn resume() -> Value {
    json!({"workflow":{"workflowStatus":"in_progress"}})
}
async fn put(e: &Env, id: EnvelopeId, query: &str, body: &Value) -> (StatusCode, Value) {
    let t = e.token_a(&e.sender_a).await;
    e.on_envelope(PUT, id, query, &t, Some(body)).await
}
async fn definition(
    e: &Env,
    id: EnvelopeId,
    m: Method,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let t = e.token_a(&e.sender_a).await;
    let op = match m {
        Method::GET => "EnvelopeWorkflowDefinitionV2_GetEnvelopeWorkflowDefinition",
        Method::PUT => "EnvelopeWorkflowDefinitionV2_PutEnvelopeWorkflowDefinition",
        _ => "EnvelopeWorkflowDefinitionV2_DeleteEnvelopeWorkflowDefinition",
    };
    e.on_envelope((op, m), id, WORKFLOW, &t, body).await
}
async fn policy(e: &Env, id: EnvelopeId) -> WorkflowRow {
    let mut tx = e.store.begin().await.unwrap();
    tx.workflow(e.a.id, id).await.unwrap().unwrap()
}
async fn statuses(e: &Env, id: EnvelopeId) -> Vec<String> {
    let mut tx = e.store.begin().await.unwrap();
    let mut rows = tx
        .recipients(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    rows.sort_by_key(|r| r.recipient_id);
    rows.iter().map(|r| r.status.as_str().to_owned()).collect()
}
fn invitations(e: &Env) -> usize {
    let mails = e.faults.mails();
    mails
        .iter()
        .filter(|m| m.kind == MailKind::Invitation)
        .count()
}
async fn actions(e: &Env, id: EnvelopeId) -> Vec<String> {
    let audit = e.audit_records(id).await;
    audit.iter().map(|r| r.action.clone()).collect()
}

/// Sent, but nobody is reached and no deadline runs until the resume. A gate at
/// the first order holds after it, and then the deadline does run.
async fn first_pause() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let workflow = json!({"workflowStatus":"paused","workflowSteps":[step(1)]});
    let id = e.create_envelope(&t, &body("sent", workflow)).await;
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Sent);
    assert_eq!(statuses(&e, id).await, ["created"; 3]);
    let p = policy(&e, id).await;
    assert_eq!((p.phase.as_str(), p.manual_hold), ("armed", true));
    assert_eq!((p.released_at, p.expires_at), (None, None));
    let read = definition(&e, id, Method::GET, None).await.1;
    assert_eq!(read["workflowStatus"], "paused");
    assert_eq!(read["workflowSteps"][0]["status"], "pending");
    assert!(read.get("currentWorkflowStepId").is_none());
    // New settings before the dispatch start no clock either.
    let new = json!({"expirations":{"expireEnabled":true,"expireAfter":7}});
    let op = (
        "Notification_PutEnvelopesEnvelopeIdNotification",
        Method::PUT,
    );
    let got = e.on_envelope(op, id, "/notification", &t, Some(&new)).await;
    assert_eq!(got.0, 200, "{got:?}");
    assert_eq!(policy(&e, id).await.expires_at, None);
    let view = json!({"returnUrl":"https://app.example.test/","authenticationMethod":"none","userName":"Person 1","email":"p1@example.test"});
    let op = ("Views_PostEnvelopeRecipientView", Method::POST);
    let got = e
        .on_envelope(op, id, "/views/recipient", &t, Some(&view))
        .await;
    assert!(got.0.is_client_error(), "{got:?}");
    let got = put(&e, id, "?resend_envelope=true", &json!({})).await;
    assert_eq!(got.1["errorCode"], "ENVELOPE_INVALID_STATUS");

    e.clock.advance(Duration::days(2));
    let got = put(&e, id, "", &resume()).await;
    assert_eq!(got.0, 200, "{got:?}");
    let p = policy(&e, id).await;
    assert_eq!((p.phase.as_str(), p.manual_hold), ("waiting", false));
    let start = (t0() + Duration::days(2)).unix_timestamp() * 1000;
    assert_eq!(p.released_at, Some(start));
    assert_eq!(p.expires_at, Some(start + 7 * 86_400_000));
    assert_eq!(
        (invitations(&e), statuses(&e, id).await),
        (0, vec!["created".into(); 3])
    );
    let read = definition(&e, id, Method::GET, None).await.1;
    assert_eq!(read["workflowStatus"], "paused");
    assert_eq!(
        read["currentWorkflowStepId"],
        read["workflowSteps"][0]["workflowStepId"]
    );
    let got = put(&e, id, "?resend_envelope=true", &resume()).await;
    assert_eq!(got.0, 200, "{got:?}");
    assert_eq!(
        (invitations(&e), statuses(&e, id).await),
        (1, vec!["sent".into(), "created".into(), "sent".into()])
    );
    assert_eq!(
        policy(&e, id).await.expires_at,
        Some(start + 7 * 86_400_000)
    );
    let log = actions(&e, id).await;
    for (action, n) in [
        ("workflow_arm", 1),
        ("workflow_dispatch", 1),
        ("workflow_trigger", 1),
        ("workflow_release", 1),
        ("send", 1),
        ("resend", 0),
    ] {
        assert_eq!(
            log.iter().filter(|a| *a == action).count(),
            n,
            "{action} {log:?}"
        );
    }
    assert_eq!(put(&e, id, "", &resume()).await.1["errorCode"], FROZEN);
}

/// A change of the whole definition takes the send back. It needs a new one.
async fn whole_reset() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    for replace in [false, true] {
        let id = e
            .create_envelope(&t, &body("sent", json!({"workflowStatus":"paused"})))
            .await;
        let got = if replace {
            let new = json!({"workflowSteps":[step(2)]});
            definition(&e, id, Method::PUT, Some(&new)).await
        } else {
            definition(&e, id, Method::DELETE, None).await
        };
        assert_eq!(got.0, 200, "{got:?}");
        let row = e.read_envelope(id).await;
        assert_eq!((row.status, row.sent_at), (EnvelopeStatus::Created, None));
        let p = policy(&e, id).await;
        assert_eq!(
            (p.phase.as_str(), p.armed_at, p.manual_hold),
            ("draft", None, false)
        );
        assert_eq!(
            definition(&e, id, Method::GET, None).await.0,
            if replace { 200 } else { 404 }
        );
        assert_eq!(put(&e, id, "", &resume()).await.1["errorCode"], FROZEN);
        assert_eq!(put(&e, id, "", &json!({"emailSubject":"New"})).await.0, 200);
        let got = put(&e, id, "", &json!({"status":"sent"})).await;
        assert_eq!(got.0, 200, "{got:?}");
        assert_eq!(statuses(&e, id).await, ["sent", "created", "sent"]);
        assert!(policy(&e, id).await.expires_at.is_some());
    }
    assert_eq!(invitations(&e), 2);
}

/// Of two callers one ends the hold. The other doesn't end the next one.
async fn resume_conflict() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let workflow = json!({"workflowStatus":"paused","workflowSteps":[step(1)]});
    let id = e.create_envelope(&t, &body("sent", workflow)).await;
    let (first, second) = (resume(), resume());
    let got = tokio::join!(put(&e, id, "", &first), put(&e, id, "", &second));
    let ok = [&got.0, &got.1].iter().filter(|g| g.0 == 200).count();
    if ok == 2 {
        // One after the other: each found a hold of its own.
        assert_eq!(policy(&e, id).await.phase, "routing");
    } else {
        assert_eq!(ok, 1, "{got:?}");
        assert_eq!(policy(&e, id).await.phase, "waiting");
    }
}

/// The same race with a fixed order: the second finds the next hold on its retry.
async fn next_hold() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let workflow = json!({"workflowStatus":"paused","workflowSteps":[step(1)]});
    let id = e.create_envelope(&t, &body("sent", workflow)).await;
    let body = resume();
    e.faults.lose_updates.store(1, Ordering::SeqCst);
    e.faults.pause_retry.store(true, Ordering::SeqCst);
    let (late, ()) = tokio::join!(put(&e, id, "", &body), async {
        e.faults.reached.notified().await;
        assert_eq!(put(&e, id, "", &resume()).await.0, 200);
        e.faults.release.notify_one();
    });
    assert_eq!(late.1["errorCode"], FROZEN, "{late:?}");
    assert_eq!(policy(&e, id).await.phase, "waiting");
}

/// Nor the pause of a later send of the same envelope.
async fn next_send() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let paused = json!({"workflowStatus":"paused"});
    let id = e.create_envelope(&t, &body("sent", paused.clone())).await;
    let body = resume();
    e.faults.lose_updates.store(1, Ordering::SeqCst);
    e.faults.pause_retry.store(true, Ordering::SeqCst);
    let (late, ()) = tokio::join!(put(&e, id, "", &body), async {
        e.faults.reached.notified().await;
        e.clock.advance(time::Duration::seconds(1));
        assert_eq!(definition(&e, id, Method::PUT, Some(&paused)).await.0, 200);
        let again = json!({"status":"sent"});
        assert_eq!(put(&e, id, "", &again).await.0, 200);
        e.faults.release.notify_one();
    });
    assert_eq!(late.1["errorCode"], FROZEN, "{late:?}");
    assert_eq!(policy(&e, id).await.phase, "armed");
}

/// Deleting it voids it, and restoring it leaves it void.
async fn bin_armed() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(&t, &body("sent", json!({"workflowStatus":"paused"})))
        .await;
    for (from, to) in [("sentitems", "recyclebin"), ("recyclebin", "sentitems")] {
        let path = account_path(e.a.id, &format!("/folders/{to}"));
        let move_it = json!({"envelopeIds":[id.to_string()],"fromFolderId":from});
        let (status, _, v) = e
            .call(
                "Folders_PutFolderById",
                Method::PUT,
                &path,
                Some(&t),
                Some(&move_it),
            )
            .await;
        assert_eq!(status, 200, "{v}");
        assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Voided);
    }
    let p = policy(&e, id).await;
    assert_eq!((p.phase.as_str(), p.manual_hold), ("voided", false));
    assert_eq!(put(&e, id, "", &resume()).await.1["errorCode"], FROZEN);
    let new = json!({"workflowSteps":[step(2)]});
    for (m, b) in [(Method::PUT, Some(&new)), (Method::DELETE, None)] {
        assert_eq!(definition(&e, id, m, b).await.1["errorCode"], FROZEN);
    }
    assert!(e.faults.mails().is_empty());
}

/// An update can describe the workflow of a draft and send it at once.
async fn define_and_send() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let mut draft = body("created", Value::Null);
    draft["workflow"] = json!({"workflowSteps":[],"scheduledSending":null});
    let id = e.create_envelope(&t, &draft).await;
    assert_eq!(definition(&e, id, Method::GET, None).await.0, 404);
    let bad = json!({"status":"sent","workflow":{"workflowSteps":[step(9)]}});
    assert_eq!(
        put(&e, id, "", &bad).await.1["errorCode"],
        "INVALID_REQUEST_PARAMETER"
    );
    let got = put(
        &e,
        id,
        "",
        &json!({"status":"sent","workflow":{"workflowSteps":[step(2)]}}),
    )
    .await;
    assert_eq!(got.0, 200, "{got:?}");
    assert_eq!(statuses(&e, id).await, ["sent", "created", "sent"]);
    assert_eq!(policy(&e, id).await.phase, "routing");
    let read = definition(&e, id, Method::GET, None).await.1;
    assert_eq!(read["workflowStatus"], "in_progress");
    assert_eq!(read["workflowSteps"][0]["status"], "pending");
    let again = json!({"workflow":{"workflowSteps":[step(2)]}});
    assert_eq!(put(&e, id, "", &again).await.1["errorCode"], FROZEN);
}

async fn step_routes() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&t, &body("created", Value::Null)).await;
    let op =
        |verb: &str, name: &str| format!("EnvelopeWorkflowStep_{verb}{name}WorkflowStepDefinition");
    let (post, get, change, delete) = (
        op("Post", "Envelope"),
        op("Get", "Envelope"),
        op("Put", "Envelope"),
        op("Delete", "Envelope"),
    );
    let got = e
        .on_envelope(
            (&post, Method::POST),
            id,
            "/workflow/steps",
            &t,
            Some(&step(2)),
        )
        .await;
    assert_eq!(got.0, 201, "{got:?}");
    let path = format!(
        "/workflow/steps/{}",
        got.1["workflowStepId"].as_str().unwrap()
    );
    let twice = e
        .on_envelope(
            (&post, Method::POST),
            id,
            "/workflow/steps",
            &t,
            Some(&step(2)),
        )
        .await;
    assert_eq!(twice.1["errorCode"], "INVALID_REQUEST_PARAMETER");
    let read = e
        .on_envelope((&get, Method::GET), id, &path, &t, None)
        .await;
    assert_eq!(read, (StatusCode::OK, got.1.clone()));
    // As read, but at another order.
    let mut moved = got.1;
    moved["itemId"] = json!(1);
    let got = e
        .on_envelope((&change, Method::PUT), id, &path, &t, Some(&moved))
        .await;
    assert_eq!((got.0, &got.1["itemId"]), (StatusCode::OK, &json!("1")));
    let got = e
        .on_envelope((&delete, Method::DELETE), id, &path, &t, None)
        .await;
    assert_eq!(got.0, 200, "{got:?}");
    let got = e
        .on_envelope((&get, Method::GET), id, &path, &t, None)
        .await;
    assert_eq!(
        (got.0, &got.1["errorCode"]),
        (StatusCode::NOT_FOUND, &json!("RESOURCE_NOT_FOUND"))
    );
}

/// Before the dispatch the envelope is locked, and so are its steps.
async fn refused_edits() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(&t, &body("sent", json!({"workflowStatus":"paused"})))
        .await;
    let op = "EnvelopeWorkflowStep_PostEnvelopeWorkflowStepDefinition";
    let got = e
        .on_envelope(
            (op, Method::POST),
            id,
            "/workflow/steps",
            &t,
            Some(&step(1)),
        )
        .await;
    assert_eq!(got.1["errorCode"], FROZEN);
    let more = json!({"signers":[person(7,1)]});
    let got = e
        .on_envelope(
            ("Recipients_PostRecipients", Method::POST),
            id,
            "/recipients",
            &t,
            Some(&more),
        )
        .await;
    assert!(got.0.is_client_error(), "{got:?}");
    for bad in [
        json!({"workflowStatus":"in_progress"}),
        json!({"workflowStatus":"in_progress","workflowSteps":[step(1)]}),
    ] {
        let got = definition(&e, id, Method::PUT, Some(&bad)).await;
        assert!(got.0.is_client_error(), "{got:?}");
    }
    assert_eq!(policy(&e, id).await.phase, "armed");
    for (create, code) in [
        (
            json!({"workflowStatus":"in_progress"}),
            "INVALID_REQUEST_PARAMETER",
        ),
        (
            json!({"workflowSteps":[step(5)]}),
            "INVALID_REQUEST_PARAMETER",
        ),
    ] {
        let path = account_path(e.a.id, "/envelopes");
        let (_, _, v) = e
            .call(
                "Envelopes_PostEnvelopes",
                Method::POST,
                &path,
                Some(&t),
                Some(&body("sent", create)),
            )
            .await;
        assert_eq!(v["errorCode"], code, "{v}");
    }
    assert_eq!(e.envelope_count().await, 1);
}

async fn included() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(&t, &body("sent", json!({"workflowSteps":[step(1)]})))
        .await;
    let get = ("Envelopes_GetEnvelope", Method::GET);
    let plain = e.on_envelope(get.clone(), id, "", &t, None).await.1;
    assert!(plain.get("workflow").is_none());
    let with = e
        .on_envelope(get, id, "?include=recipients,WorkFlow", &t, None)
        .await
        .1;
    assert_eq!(
        with["workflow"],
        definition(&e, id, Method::GET, None).await.1
    );
}

async fn first_gate_of_a_disabled_sender() {
    first_gate(true).await;
}

async fn first_gate_without_the_right() {
    first_gate(false).await;
}

async fn first_gate(disabled: bool) {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(&t, &body("sent", json!({"workflowSteps":[step(1)]})))
        .await;
    gates::sender(&e, disabled, false).await;
    let admin = e.token_a(&e.admin_a).await;
    let got = e.on_envelope(PUT, id, "", &admin, Some(&resume())).await;
    assert_eq!(got.0, 200, "{got:?}");
    gates::cancelled(&e, id, disabled).await;
    // Nor can an admin send the draft in their name.
    let admin = e.token_a(&e.admin_a).await;
    let send = json!({"status":"sent"});
    let got = e.on_envelope(PUT, id, "", &admin, Some(&send)).await;
    assert_eq!(got.0, 403, "{got:?}");
    assert_eq!(policy(&e, id).await.phase, "draft");
    gates::sender(&e, disabled, true).await;
    let sent = put(&e, id, "", &json!({"status":"sent"})).await;
    assert_eq!(sent.0, 200, "{sent:?}");
    assert_eq!(policy(&e, id).await.phase, "waiting");
    let admin = e.token_a(&e.admin_a).await;
    let got = e.on_envelope(PUT, id, "", &admin, Some(&resume())).await;
    assert_eq!(got.0, 200, "{got:?}");
    assert_eq!(invitations(&e), 1);
}

/// An admin can release a routing step after the sender leaves.
async fn sender_gone() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(&t, &body("sent", json!({"workflowSteps":[step(2)]})))
        .await;
    gates::finish_first(&e, id).await;
    assert_eq!(policy(&e, id).await.phase, "waiting");
    gates::sender(&e, true, false).await;
    let admin = e.token_a(&e.admin_a).await;
    let got = e.on_envelope(PUT, id, "", &admin, Some(&resume())).await;
    assert_eq!(got.0, 200, "{got:?}");
    assert_eq!(policy(&e, id).await.phase, "routing");
    assert_eq!(invitations(&e), 2);
}

/// With restricted documents, through a hold, a reset and a new send.
async fn restricted_pause() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let mut b = body("sent", json!({"workflowStatus":"paused"}));
    b["enforceSignerVisibility"] = json!(true);
    b["documents"] = json!([
        inline_doc(1, &pdf::letter_hello()),
        inline_doc(2, &pdf::letter_hello())
    ]);
    b["recipients"]["signers"][0]["excludedDocuments"] = json!([2]);
    let id = e.create_envelope(&t, &b).await;
    assert_eq!(policy(&e, id).await.phase, "armed");
    let access = async || {
        let mut tx = e.store.begin().await.unwrap();
        let mut rows = tx.read_access(e.a.id, id).await.unwrap();
        rows.sort_by_key(|p| (p.recipient_guid.to_string(), p.document_id));
        rows.iter().map(|p| p.allowed).collect::<Vec<_>>()
    };
    let before = access().await;
    assert!(before.contains(&false));
    let paused = json!({"workflowStatus":"paused"});
    assert_eq!(definition(&e, id, Method::PUT, Some(&paused)).await.0, 200);
    for (b, phase) in [(json!({"status":"sent"}), "armed"), (resume(), "routing")] {
        let got = put(&e, id, "", &b).await;
        assert_eq!(got.0, 200, "{got:?}");
        assert_eq!(policy(&e, id).await.phase, phase);
        assert_eq!(access().await, before);
    }
}
