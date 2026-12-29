//! A routing order that opens when its delay is over.
mod common;
#[path = "common/gates.rs"]
mod gates;
use axum::http::{Method, StatusCode};
use common::*;
use serde_json::{Value, json};
use signxline_api::timers::run_due;
use signxline_core::{EnvelopeId, envelope::EnvelopeStatus, mail::MailKind};
use signxline_store::{DueRow, WorkflowRow};
use time::Duration;

on_both_databases! {first_gate_of_a_disabled_sender, first_gate_without_the_right, first_order, past_date, bad_rules, delay_retime, retime_race, future_edits, held_expiry, voided, routing_goes_on_after_the_sender_left, after_schedule,}

const FROZEN: &str = "WORKFLOW_UPDATE_NOT_ALLOWED";
const INVALID: &str = "INVALID_REQUEST_PARAMETER";
const HOUR: Duration = Duration::HOUR;

fn rule(rule: Value) -> Value {
    json!({ "rules": [rule] })
}
fn delay(text: &str) -> Value {
    rule(json!({ "delay": text }))
}
fn step(order: u32, delayed: Value) -> Value {
    json!({"action":"pause_before","triggerOnItem":"routing_order","itemId":order,"status":"pending","delayedRouting":delayed})
}
async fn post(e: &Env, workflow: Value) -> (StatusCode, Value) {
    let t = e.token_a(&e.sender_a).await;
    let body = json!({
        "status":"sent", "emailSubject":"Delayed", "workflow":workflow,
        "documents":[inline_doc(1,&pdf::letter_hello())],
        "recipients":{"signers":[person(1,1),person(2,2)],"carbonCopies":[person(3,1)]},
        "notification":{"expirations":{"expireEnabled":true,"expireAfter":1}}
    });
    let path = account_path(e.a.id, "/envelopes");
    let (status, _, v) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &path,
            Some(&t),
            Some(&body),
        )
        .await;
    (status, v)
}
/// Sent, with a delay before the first order and a pause before the second.
async fn waiting(e: &Env, delayed: Value) -> EnvelopeId {
    let steps = json!([step(1, delayed), step(2, Value::Null)]);
    let (status, v) = post(e, json!({ "workflowSteps": steps })).await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    v["envelopeId"].as_str().unwrap().parse().unwrap()
}
async fn put(e: &Env, id: EnvelopeId, body: &Value) -> (StatusCode, Value) {
    let t = e.token_a(&e.sender_a).await;
    e.on_envelope(
        ("Envelopes_PutEnvelope", Method::PUT),
        id,
        "",
        &t,
        Some(body),
    )
    .await
}
async fn workflow(e: &Env, id: EnvelopeId) -> Value {
    let t = e.token_a(&e.sender_a).await;
    let op = "EnvelopeWorkflowDefinitionV2_GetEnvelopeWorkflowDefinition";
    let got = e
        .on_envelope((op, Method::GET), id, "/workflow", &t, None)
        .await;
    assert_eq!(got.0, 200);
    got.1
}
/// The step of the routing order `n`, or its delay.
async fn on_step(
    e: &Env,
    id: EnvelopeId,
    n: usize,
    delayed: bool,
    m: Method,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let found = workflow(e, id).await["workflowSteps"][n - 1]["workflowStepId"].clone();
    let t = e.token_a(&e.sender_a).await;
    let (kind, rest) = if delayed {
        ("DelayedRouting", "/delayedRouting")
    } else {
        ("Step", "")
    };
    let verb = match m {
        Method::GET => "Get",
        Method::PUT => "Put",
        _ => "Delete",
    };
    let name = if delayed {
        "DelayedRouting"
    } else {
        "WorkflowStep"
    };
    let op = format!("EnvelopeWorkflow{kind}_{verb}Envelope{name}Definition");
    let path = format!("/workflow/steps/{}{rest}", found.as_str().unwrap());
    e.on_envelope((op.leak(), m), id, &path, &t, body).await
}
async fn policy(e: &Env, id: EnvelopeId) -> WorkflowRow {
    let mut tx = e.store.begin().await.unwrap();
    tx.workflow(e.a.id, id).await.unwrap().unwrap()
}
async fn timers(e: &Env) -> Vec<DueRow> {
    let mut tx = e.store.begin().await.unwrap();
    let all = tx.scan_due(i64::MAX, None, 100).await.unwrap();
    all.into_iter().filter(|d| d.key.kind == "delay").collect()
}
async fn run(e: &Env, row: &DueRow) {
    Box::pin(run_due(&e.api, row)).await.unwrap();
}
fn invitations(e: &Env) -> usize {
    let mails = e.faults.mails();
    mails
        .iter()
        .filter(|m| m.kind == MailKind::Invitation)
        .count()
}
async fn count(e: &Env, id: EnvelopeId, action: &str) -> usize {
    let audit = e.audit_records(id).await;
    audit.iter().filter(|r| r.action == action).count()
}
async fn state(e: &Env, id: EnvelopeId) -> (String, usize) {
    (policy(e, id).await.phase, invitations(e))
}
fn ms(at: time::OffsetDateTime) -> i64 {
    at.unix_timestamp() * 1000
}

async fn first_order() {
    for text in ["1:00:00", "0.01:00:00", "01:00:00"] {
        apart(async {
            let e = env().await;
            let id = waiting(&e, delay(text)).await;
            let row = timers(&e).await.remove(0);
            assert_eq!(row.due_at, ms(t0() + HOUR));
            assert_eq!(state(&e, id).await, ("waiting".into(), 0));
            let read = workflow(&e, id).await;
            assert_eq!(read["workflowStatus"], "paused");
            let one = &read["workflowSteps"][0];
            assert_eq!(one["delayedRouting"]["status"], "started");
            assert_eq!(one["delayedRouting"]["rules"], json!([{"delay":text}]));
            assert!(one["delayedRouting"]["resumeDate"].is_string());
            assert!(one.get("resumeDate").is_none());
            assert_eq!(
                on_step(&e, id, 1, true, Method::GET, None).await.1,
                one["delayedRouting"]
            );
            // The clock ends it, not the sender.
            let resume = json!({"workflow":{"workflowStatus":"in_progress"}});
            assert_eq!(put(&e, id, &resume).await.1["errorCode"], FROZEN);
            run(&e, &row).await;
            assert_eq!(state(&e, id).await, ("waiting".into(), 0));
            e.clock.advance(HOUR);
            tokio::join!(run(&e, &row), run(&e, &row));
            assert_eq!(state(&e, id).await, ("routing".into(), 1));
            assert_eq!(count(&e, id, "workflow_release").await, 1);
            assert_eq!(count(&e, id, "workflow_failure").await, 0);
            assert!(timers(&e).await.is_empty());
            let read = on_step(&e, id, 1, true, Method::GET, None).await.1;
            assert_eq!(read["status"], "completed");
            for (m, b) in [
                (Method::PUT, Some(delay("1:00:00"))),
                (Method::DELETE, None),
            ] {
                let got = on_step(&e, id, 1, true, m, b.as_ref()).await;
                assert_eq!(got.1["errorCode"], FROZEN);
            }
        })
        .await;
    }
}

async fn past_date() {
    let e = env().await;
    let id = waiting(&e, rule(json!({"resumeDate":"2020-01-01T00:00:00Z"}))).await;
    run(&e, &timers(&e).await[0]).await;
    assert_eq!(state(&e, id).await, ("routing".into(), 1));
}

async fn bad_rules() {
    let e = env().await;
    for bad in [
        delay("0:00:00"),
        delay("30.00:00:01"),
        delay("soon"),
        rule(json!({"resumeDate":"2030-01-01"})),
        rule(json!({"delay":"1:00:00","resumeDate":"2020-01-01T00:00:00Z"})),
        json!({"rules":[{"delay":"1:00:00"},{"delay":"1:00:00"}]}),
    ] {
        let got = post(&e, json!({"workflowSteps":[step(1, bad.clone())]})).await;
        assert_eq!(got.1["errorCode"], INVALID, "{bad}");
    }
    assert_eq!(e.envelope_count().await, 0);
}

async fn delay_retime() {
    let e = env().await;
    let id = waiting(&e, delay("1:00:00")).await;
    let old = timers(&e).await.remove(0);
    let got = on_step(&e, id, 1, true, Method::DELETE, None).await;
    assert_eq!(got.1["errorCode"], FROZEN);
    let got = on_step(&e, id, 1, false, Method::PUT, Some(&step(1, Value::Null))).await;
    assert_eq!(got.1["errorCode"], FROZEN);
    // Measured from the edit.
    e.clock.advance(Duration::minutes(30));
    let got = on_step(&e, id, 1, true, Method::PUT, Some(&delay("2:00:00"))).await;
    assert_eq!(
        (got.0, &got.1["status"]),
        (StatusCode::OK, &json!("started"))
    );
    e.clock.advance(HOUR);
    run(&e, &old).await;
    assert_eq!(state(&e, id).await, ("waiting".into(), 0));
    let new = timers(&e).await.remove(0);
    assert_eq!(new.due_at, ms(t0() + Duration::minutes(150)));
    // Something else changes: the timer stays.
    let t = e.token_a(&e.sender_a).await;
    let op = (
        "Notification_PutEnvelopesEnvelopeIdNotification",
        Method::PUT,
    );
    let more = json!({"expirations":{"expireEnabled":true,"expireAfter":9}});
    assert_eq!(
        e.on_envelope(op, id, "/notification", &t, Some(&more))
            .await
            .0,
        200
    );
    assert_eq!(timers(&e).await, vec![new]);
    let past = rule(json!({"resumeDate":"2020-01-01T00:00:00Z"}));
    assert_eq!(
        on_step(&e, id, 1, true, Method::PUT, Some(&past)).await.0,
        200
    );
    run(&e, &timers(&e).await[0]).await;
    assert_eq!(state(&e, id).await, ("routing".into(), 1));
}

/// Whoever comes first: the order opens once, or waits for the new time.
async fn retime_race() {
    let e = env().await;
    let id = waiting(&e, delay("1:00:00")).await;
    let old = timers(&e).await.remove(0);
    e.clock.advance(HOUR);
    let new = delay("3:00:00");
    let (_, got) = tokio::join!(
        run(&e, &old),
        on_step(&e, id, 1, true, Method::PUT, Some(&new))
    );
    let now = state(&e, id).await;
    if got.0 == 200 {
        assert_eq!(now, ("waiting".into(), 0));
        assert_eq!(timers(&e).await[0].due_at, ms(t0() + HOUR * 4));
    } else {
        assert_eq!(
            (now, &got.1["errorCode"]),
            (("routing".into(), 1), &json!(FROZEN))
        );
        assert!(timers(&e).await.is_empty());
    }
    assert_eq!(count(&e, id, "workflow_failure").await, 0);
}

/// While the envelope is out, a step that is still to come takes a delay.
async fn future_edits() {
    let e = env().await;
    let id = waiting(&e, delay("1:00:00")).await;
    let next = delay("2:00:00");
    for m in [Method::GET, Method::DELETE] {
        assert_eq!(on_step(&e, id, 2, true, m, None).await.0, 404);
    }
    let got = on_step(&e, id, 2, true, Method::PUT, Some(&next)).await;
    assert_eq!(
        (got.0, &got.1["status"]),
        (StatusCode::OK, &json!("pending"))
    );
    assert_eq!(on_step(&e, id, 2, true, Method::DELETE, None).await.0, 200);
    let read = workflow(&e, id).await["workflowSteps"][1].clone();
    assert!(read.get("delayedRouting").is_none());
    let got = on_step(&e, id, 2, false, Method::PUT, Some(&step(2, next.clone()))).await;
    assert_eq!(got.0, 200, "{got:?}");
    assert_eq!(got.1["workflowStepId"], read["workflowStepId"]);
    assert_eq!(got.1["delayedRouting"]["rules"], next["rules"]);
    let got = on_step(&e, id, 2, false, Method::PUT, Some(&step(1, next))).await;
    assert_eq!(got.1["errorCode"], FROZEN);
    let got = on_step(&e, id, 2, false, Method::DELETE, None).await;
    assert_eq!(got.1["errorCode"], FROZEN);
    assert_eq!(timers(&e).await.len(), 1);
}

/// The deadline runs through the delay, and wins if both are over at once.
async fn held_expiry() {
    let e = env().await;
    let id = waiting(&e, delay("1.00:00:00")).await;
    let row = timers(&e).await.remove(0);
    assert_eq!(policy(&e, id).await.expires_at, Some(row.due_at));
    e.clock.advance(Duration::DAY);
    run(&e, &row).await;
    let after = e.read_envelope(id).await;
    assert_eq!(after.status, EnvelopeStatus::Voided);
    assert_eq!(state(&e, id).await, ("voided".into(), 0));
    assert!(timers(&e).await.is_empty());
}

async fn voided() {
    let e = env().await;
    let id = waiting(&e, delay("1:00:00")).await;
    let row = timers(&e).await.remove(0);
    let void = json!({"status":"voided","voidedReason":"No"});
    assert_eq!(put(&e, id, &void).await.0, 200);
    assert!(timers(&e).await.is_empty());
    e.clock.advance(HOUR);
    run(&e, &row).await;
    assert_eq!(state(&e, id).await, ("voided".into(), 0));
    // Nothing is said to wait any more.
    let t = e.token_a(&e.sender_a).await;
    let op = "EnvelopeWorkflowDefinitionV2_GetEnvelopeWorkflowDefinition";
    let got = e
        .on_envelope((op, Method::GET), id, "/workflow", &t, None)
        .await
        .1;
    let step = &got["workflowSteps"][0];
    assert_eq!(step["status"], "completed", "{got}");
    assert_eq!(step["delayedRouting"]["status"], "completed");
    assert!(step["delayedRouting"]["resumeDate"].is_null());
    assert!(got["currentWorkflowStepId"].is_null());
}

async fn first_gate_of_a_disabled_sender() {
    first_gate(true).await;
}

async fn first_gate_without_the_right() {
    first_gate(false).await;
}

async fn first_gate(disabled: bool) {
    let e = env().await;
    let id = waiting(&e, delay("1:00:00")).await;
    gates::sender(&e, disabled, false).await;
    e.clock.advance(HOUR);
    run(&e, &timers(&e).await[0]).await;
    gates::cancelled(&e, id, disabled).await;
    gates::sender(&e, disabled, true).await;
    let sent = put(&e, id, &json!({"status":"sent"})).await;
    assert_eq!(sent.0, 200, "{sent:?}");
    assert_eq!(policy(&e, id).await.phase, "waiting");
    e.clock.advance(HOUR);
    run(&e, &timers(&e).await[0]).await;
    assert_eq!(invitations(&e), 1);
}

async fn routing_goes_on_after_the_sender_left() {
    let e = env().await;
    let (status, v) = post(&e, json!({"workflowSteps":[step(2,delay("1:00:00"))]})).await;
    assert_eq!(status, 201, "{v}");
    let id = v["envelopeId"].as_str().unwrap().parse().unwrap();
    gates::finish_first(&e, id).await;
    assert_eq!(policy(&e, id).await.phase, "waiting");
    gates::sender(&e, true, false).await;
    e.clock.advance(HOUR);
    run(&e, &timers(&e).await[0]).await;
    assert_eq!(policy(&e, id).await.phase, "routing");
    assert_eq!(invitations(&e), 2);
}

/// A delay of the first order starts with the planned dispatch.
async fn after_schedule() {
    let e = env().await;
    let plan =
        json!({"workflowSteps":[step(1, delay("2:00:00"))],"scheduledSending":delay("1:00:00")});
    let id: EnvelopeId = post(&e, plan).await.1["envelopeId"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(timers(&e).await.is_empty());
    let mut tx = e.store.begin().await.unwrap();
    let all = tx.scan_due(i64::MAX, None, 9).await.unwrap();
    drop(tx);
    e.clock.advance(HOUR);
    run(&e, all.iter().find(|d| d.key.kind == "dispatch").unwrap()).await;
    assert_eq!(state(&e, id).await, ("waiting".into(), 0));
    let row = timers(&e).await.remove(0);
    assert_eq!(row.due_at, ms(t0() + HOUR * 3));
    e.clock.advance(HOUR * 2);
    run(&e, &row).await;
    assert_eq!(state(&e, id).await, ("routing".into(), 1));
}
