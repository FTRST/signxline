//! Pauses and planned sends, with recipients who really sign.
mod common;
use axum::http::Method;
use common::rest::{on_both_databases, on_postgres};
use common::{Answer, Browser, Signing, signer, signing};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use signxline_oauth::Clock;
use signxline_store::UserStatus;

on_both_databases! {pause_and_resume, disabled_at_finish, declined_before_the_pause, scheduled, scheduled_without_sender, delayed,}

async fn call(s: &Signing, b: &Browser, path: &str, body: Option<Value>) -> Answer {
    let method = if body.is_some() {
        Method::POST
    } else {
        Method::GET
    };
    let path = format!("/signing/api/sessions/{}{path}", b.id);
    s.page(method, &path, Some(&b.cookie), body.as_ref()).await
}
/// Two signers, with a pause before the second.
async fn paused(s: &Signing) -> EnvelopeId {
    let step = json!({"action":"pause_before","triggerOnItem":"routing_order","itemId":2});
    send(s, json!({ "workflowSteps": [step] })).await
}
async fn send(s: &Signing, workflow: Value) -> EnvelopeId {
    send_to(s, &[1, 2], workflow).await
}
/// One signer at each of the routing orders `orders`.
async fn send_to(s: &Signing, orders: &[u32], workflow: Value) -> EnvelopeId {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let pages = [common::rest::pdf::Page::empty([0., 0., 612., 792.])];
    let signers = orders.iter().zip(1..).map(|(&order, n)| {
        let mut one = signer(n, order);
        one["tabs"] = json!({"textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10","required":"false"}]});
        one
    }).collect::<Vec<_>>();
    let body = json!({
        "status":"sent", "emailSubject":"Paused",
        "documents":[{"documentId":"1","name":"a.pdf","documentBase64":STANDARD.encode(common::rest::pdf::pdf(&pages))}],
        "recipients":{"signers":signers},
    "workflow":workflow
    });
    let made = s.rest(Method::POST, "/envelopes", &body).await;
    made["envelopeId"].as_str().unwrap().parse().unwrap()
}
async fn begin(s: &Signing) -> (Browser, Value) {
    let b = s.enter("link", &s.invitation().await).await;
    let step = call(s, &b, "/continue", Some(json!({}))).await;
    assert_eq!(step.body["step"], "fields", "{step:?}");
    let content = call(s, &b, "/content", None).await.body;
    (b, content)
}
async fn finish(s: &Signing, (b, c): &(Browser, Value)) -> Answer {
    let body = json!({"revision":c["revision"],"values":{}});
    call(s, b, "/finish", Some(body)).await
}
async fn workflow(s: &Signing, id: EnvelopeId) -> Value {
    s.rest(
        Method::GET,
        &format!("/envelopes/{id}/workflow"),
        &json!({}),
    )
    .await
}
async fn resume(s: &Signing, id: EnvelopeId) -> (u16, Value) {
    let path = format!("/envelopes/{id}?resend_envelope=true");
    let path = common::rest::account_path(s.env.a.id, &path);
    let body = json!({"workflow":{"workflowStatus":"in_progress"}});
    let host = common::rest::REST_HOST;
    let (status, _, bytes) = s
        .env
        .send(host, Method::PUT, &path, Some(&s.token), Some(&body))
        .await;
    (status.as_u16(), serde_json::from_slice(&bytes).unwrap())
}

/// Scenarios eg032 and eg033.
async fn pause_and_resume() {
    let s = signing().await;
    let id = paused(&s).await;
    assert_eq!(workflow(&s, id).await["workflowStatus"], "in_progress");
    assert_eq!(
        resume(&s, id).await.1["errorCode"],
        "WORKFLOW_UPDATE_NOT_ALLOWED"
    );
    let first = begin(&s).await;
    assert_eq!(finish(&s, &first).await.body["step"], "done");
    assert!(s.mails().await.is_empty());
    let read = workflow(&s, id).await;
    assert_eq!(read["workflowStatus"], "paused");
    let step = &read["workflowSteps"][0];
    assert_eq!(step["status"], "paused");
    assert_eq!(read["currentWorkflowStepId"], step["workflowStepId"]);
    assert!(step["triggeredDate"].is_string());
    let (status, summary) = resume(&s, id).await;
    assert_eq!(
        (status, &summary["envelopeId"]),
        (200, &json!(id.to_string()))
    );
    assert_eq!(resume(&s, id).await.0, 400);
    let read = workflow(&s, id).await;
    assert_eq!(read["workflowStatus"], "in_progress");
    assert_eq!(read["workflowSteps"][0]["status"], "completed");
    // Exactly one invitation.
    let second = begin(&s).await;
    assert_eq!(finish(&s, &second).await.body["step"], "done");
    assert_eq!(s.count(id, "completed").await, 2);
    assert_eq!(s.count(id, "workflow_release").await, 1);
}

/// What was signed counts, though the sender has left, and an admin may let
/// the envelope go on.
async fn disabled_at_finish() {
    let s = signing().await;
    let id = paused(&s).await;
    let first = begin(&s).await;
    let sender = s.env.read_envelope(id).await.sender_user_id;
    // Another admin takes over.
    let other = s.env.add_user("Other", "other@example.test").await;
    s.env
        .add_member(other.id, s.env.a.id, signxline_store::Builtin::Admin)
        .await;
    let token = s.env.token_a(&other).await;
    let mut tx = s.env.store.begin().await.unwrap();
    let mut user = tx.get_user(sender).await.unwrap().unwrap();
    user.status = UserStatus::Disabled;
    tx.upsert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(finish(&s, &first).await.body["step"], "done");
    let done = s.recipients(id).await;
    assert!(done.iter().any(|r| r.completed_at.is_some()));
    assert!(s.mails().await.is_empty());
    // One invitation, however often it is released.
    for (want, invited) in [(200, 1), (400, 0)] {
        let path = common::rest::account_path(s.env.a.id, &format!("/envelopes/{id}"));
        let body = json!({"workflow":{"workflowStatus":"in_progress"}});
        let host = common::rest::REST_HOST;
        let got = s
            .env
            .send(host, Method::PUT, &path, Some(&token), Some(&body))
            .await;
        assert_eq!(got.0, want);
        assert_eq!(s.mails().await.len(), invited);
    }
}

async fn declined_before_the_pause() {
    let s = signing().await;
    let id = paused(&s).await;
    let (b, _) = begin(&s).await;
    let got = call(&s, &b, "/decline", Some(json!({"reason":"No"}))).await;
    assert!(got.status.is_success(), "{got:?}");
    assert_eq!(resume(&s, id).await.0, 400);
    let read = workflow(&s, id).await;
    assert_eq!(read["workflowStatus"], "completed");
}

async fn due(s: &Signing, kind: &str) {
    s.env.clock.advance(time::Duration::hours(1));
    let mut tx = s.env.store.begin().await.unwrap();
    let all = tx.scan_due(i64::MAX, None, 9).await.unwrap();
    drop(tx);
    let row = all.iter().find(|d| d.key.kind == kind).unwrap();
    signxline_api::timers::run_due(&s.env.api, row)
        .await
        .unwrap();
}

/// Scenario eg035, signed to the end.
async fn scheduled() {
    let s = signing().await;
    let rule = json!({"scheduledSending":{"rules":[{"delay":"1:00:00"}]}});
    let id = send(&s, rule).await;
    assert!(s.mails().await.is_empty());
    due(&s, "dispatch").await;
    for _ in 0..2 {
        let one = begin(&s).await;
        assert_eq!(finish(&s, &one).await.body["step"], "done");
    }
    assert!(
        s.recipients(id)
            .await
            .iter()
            .all(|r| r.completed_at.is_some())
    );
    assert_eq!(s.count(id, "send").await, 1);
}

/// The sender alone gets a mail, and it says that nothing was sent.
async fn scheduled_without_sender() {
    let s = signing().await;
    let rule = json!({"scheduledSending":{"rules":[{"delay":"1:00:00"}]}});
    let id = send(&s, rule).await;
    let sender = s.env.read_envelope(id).await.sender_user_id;
    let mut tx = s.env.store.begin().await.unwrap();
    let mut user = tx.get_user(sender).await.unwrap().unwrap();
    user.status = UserStatus::Disabled;
    tx.upsert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
    due(&s, "dispatch").await;
    let mails = s.mails().await;
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].to, user.email);
    assert_eq!(mails[0].subject, "Not sent: Paused");
    assert!(!mails[0].text.contains("/signing/"));
}

/// Scenario eg036, with two people before the delay: it counts from the last of
/// them.
async fn delayed() {
    let s = signing().await;
    let step = json!({"action":"pause_before","triggerOnItem":"routing_order","itemId":"2",
        "delayedRouting":{"rules":[{"delay":"0.01:00:00"}]}});
    let id = send_to(&s, &[1, 1, 2], json!({ "workflowSteps": [step] })).await;
    let mut mails = s.mails().await;
    assert_eq!(mails.len(), 2);
    let last = common::token_in(&mails.remove(1));
    let first = common::token_in(&mails.remove(0));
    for (n, link) in [first, last].iter().enumerate() {
        let b = s.enter("link", link).await;
        assert_eq!(
            call(&s, &b, "/continue", Some(json!({}))).await.body["step"],
            "fields"
        );
        let c = call(&s, &b, "/content", None).await.body;
        s.env.clock.advance(time::Duration::minutes(5));
        assert_eq!(finish(&s, &(b, c)).await.body["step"], "done");
        let mut tx = s.env.store.begin().await.unwrap();
        let steps = tx.load_steps(s.env.a.id, id).await.unwrap();
        let hour = s.env.clock.now() + time::Duration::hours(1);
        let want = (n == 1).then_some(hour.unix_timestamp() * 1000);
        assert_eq!(steps[0].resume_at, want);
    }
    assert!(s.mails().await.is_empty());
    due(&s, "delay").await;
    let third = begin(&s).await;
    assert_eq!(finish(&s, &third).await.body["step"], "done");
    assert_eq!(s.count(id, "completed").await, 3);
}
