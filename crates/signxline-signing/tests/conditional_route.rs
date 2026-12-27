//! A signer chosen by what the ones before them answered.
mod common;
use axum::http::Method;
use common::rest::{on_both_databases, on_postgres};
use common::{Answer, Browser, Signing, signer, signing};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use signxline_store::UserStatus;

on_both_databases! {
    unchecked, checked, parallel_answer, answers_at_once, field_is_settled, miss, miss_with_peer, chosen_then_delayed,
    sender_gone, every_outcome_is_tried, refused, fixed_once_sent, webhooks,
}

async fn call(s: &Signing, b: &Browser, path: &str, body: Option<Value>) -> Answer {
    let method = if body.is_some() {
        Method::POST
    } else {
        Method::GET
    };
    let path = format!("/signing/api/sessions/{}{path}", b.id);
    s.page(method, &path, Some(&b.cookie), body.as_ref()).await
}

/// The box `Approve` of signer 1 decides who signer `slot` is.
fn routing(slot: u32, wanted: &[(&str, u32)]) -> Value {
    let option = |n: u32| json!({"recipientLabel":format!("choice{n}"),"name":format!("Choice {n}"),"email":format!("choice{n}@example.test"),"roleName":"approver"});
    let conditions: Vec<_> = wanted.iter().zip(1..).map(|((value, n), order)| {
        json!({"order":order,"recipientLabel":format!("choice{n}"),"filters":[{
            "scope":"tabs","recipientId":"1","tabLabel":"Approve","tabType":"checkbox","operator":"equals","value":value
        }]})
    }).collect();
    json!({"rules":{"conditionalRecipients":[{
        "recipientId":slot.to_string(),"order":"0",
        "recipientGroup":{"groupName":"approver","recipients":[option(1),option(2)]},
        "conditions":conditions
    }]}})
}
const BOTH: [(&str, u32); 2] = [("false", 1), ("true", 2)];

/// Signer `slot`, the last one, is conditional and has no address yet.
fn definition(orders: &[u32], step: Value) -> Value {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let pages = [common::rest::pdf::Page::empty([0., 0., 612., 792.])];
    let at = |y: u32| json!({"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":y.to_string()});
    let mut signers: Vec<_> = orders
        .iter()
        .zip(1..)
        .map(|(&order, n)| signer(n, order))
        .collect();
    let mut tick = at(10);
    tick["tabLabel"] = json!("Approve");
    signers[0]["tabs"] = json!({"checkboxTabs":[tick]});
    let last = signers.last_mut().unwrap();
    last["name"] = json!("To be decided");
    last["email"] = json!("");
    last["tabs"] = json!({"fullNameTabs":[at(100)]});
    let order = orders.last().unwrap();
    let mut whole =
        json!({"action":"pause_before","triggerOnItem":"routing_order","itemId":order.to_string()});
    whole
        .as_object_mut()
        .unwrap()
        .extend(step.as_object().unwrap().clone());
    json!({
        "status":"sent", "emailSubject":"Decide",
        "documents":[{"documentId":"1","name":"a.pdf","documentBase64":STANDARD.encode(common::rest::pdf::pdf(&pages))}],
        "recipients":{"signers":signers},
        "workflow":{"workflowSteps":[whole]}
    })
}
async fn send(s: &Signing, orders: &[u32], step: Value) -> EnvelopeId {
    let made = s
        .rest(Method::POST, "/envelopes", &definition(orders, step))
        .await;
    made["envelopeId"].as_str().unwrap().parse().unwrap()
}
async fn attempt(s: &Signing, method: Method, path: &str, body: &Value) -> (u16, Value) {
    let path = common::rest::account_path(s.env.a.id, path);
    let host = common::rest::REST_HOST;
    let sent = s.env.send(host, method, &path, Some(&s.token), Some(body));
    let (status, _, bytes) = sent.await;
    (
        status.as_u16(),
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// Signs with the link, ticking every box if `tick`.
async fn sign(s: &Signing, link: &str, tick: bool) {
    let b = open(s, link).await;
    finish(s, &b, tick).await;
}
async fn open(s: &Signing, link: &str) -> Browser {
    let b = s.enter("link", link).await;
    let step = call(s, &b, "/continue", Some(json!({}))).await;
    assert_eq!(step.body["step"], "fields", "{step:?}");
    b
}
async fn finish(s: &Signing, b: &Browser, tick: bool) {
    let c = call(s, b, "/content", None).await.body;
    let mut values = json!({});
    for f in c["fields"].as_array().unwrap() {
        if f["kind"] == "checkbox" {
            values[f["id"].as_str().unwrap()] = json!(tick);
        }
    }
    let body = json!({"revision":c["revision"],"values":values});
    // Whoever loses against another signer's write presses the button again.
    let mut done = call(s, b, "/finish", Some(body.clone())).await;
    for _ in 0..5 {
        if done.body["step"] != "done" {
            done = call(s, b, "/finish", Some(body.clone())).await;
        }
    }
    assert_eq!(done.body["step"], "done", "{done:?}");
}
/// The links that were just sent, with the address each went to.
async fn links(s: &Signing) -> Vec<(String, String)> {
    let mails = s.mails().await;
    mails
        .iter()
        .map(|m| (m.to.clone(), common::token_in(m)))
        .collect()
}
async fn step(s: &Signing, id: EnvelopeId) -> signxline_store::StepRow {
    let mut tx = s.env.store.begin().await.unwrap();
    tx.load_steps(s.env.a.id, id).await.unwrap().remove(0)
}
async fn due(s: &Signing) {
    s.env.clock.advance(time::Duration::hours(1));
    let mut tx = s.env.store.begin().await.unwrap();
    let all = tx.scan_due(i64::MAX, None, 9).await.unwrap();
    drop(tx);
    let row = all.iter().find(|d| d.key.kind == "delay").unwrap();
    signxline_api::timers::run_due(&s.env.api, row)
        .await
        .unwrap();
}

struct LocalSeal;
#[async_trait::async_trait]
impl signxline_api::complete::Sign for LocalSeal {
    async fn sign(
        &self,
        key: &signxline_seal::SealIdentity,
        bytes: &mut [u8],
        space: &signxline_seal::Space,
    ) -> Result<(), signxline_seal::SealError> {
        key.sealer(None)?.seal(bytes, space).await?;
        Ok(())
    }
}
/// Seals the envelope, and gives who was told.
async fn complete(s: &Signing, id: EnvelopeId) -> Vec<String> {
    let e = &s.env;
    let keys =
        signxline_seal::Keys::new(e.store.clone(), e.ring.clone(), e.clock.clone(), None, None);
    // The job may run again after a crash.
    for _ in 0..2 {
        signxline_api::complete::complete(&e.api, id, &keys, &e.api.fonts, &LocalSeal)
            .await
            .unwrap();
    }
    assert_eq!(e.read_envelope(id).await.status.as_str(), "completed");
    assert_eq!(s.count(id, "files_sealed").await, 1);
    let mut to: Vec<_> = s.mails().await.into_iter().map(|m| m.to).collect();
    to.sort();
    to
}

/// Scenario eg034 with one of its two answers.
async fn answered(tick: bool, n: u32) {
    let s = signing().await;
    let id = send(&s, &[1, 2], json!({"recipientRouting":routing(2, &BOTH)})).await;
    let read = s
        .rest(
            Method::GET,
            &format!("/envelopes/{id}/workflow"),
            &json!({}),
        )
        .await;
    let rule = &read["workflowSteps"][0]["recipientRouting"]["rules"]["conditionalRecipients"][0];
    assert_eq!(rule["recipientId"], "2");
    assert_eq!(rule["conditions"].as_array().unwrap().len(), 2);
    let first = links(&s).await;
    assert_eq!(first.len(), 1);
    sign(&s, &first[0].1, tick).await;
    let next = links(&s).await;
    assert_eq!(next.len(), 1, "{next:?}");
    assert_eq!(next[0].0, format!("choice{n}@example.test"));
    let people = s.recipients(id).await;
    assert_eq!(people[1].name, format!("Choice {n}"));
    let step = step(&s, id).await;
    assert_eq!(step.selected_label, Some(format!("choice{n}")));
    assert_eq!(step.selected_rule_order, Some(0));
    let trail = s.trail(id).await;
    let decided = trail
        .iter()
        .find(|e| e.action == "workflow_decision")
        .unwrap();
    assert_eq!(decided.details["result"], "chosen");
    assert_eq!(decided.details["recipient_id"], "2");
    // Addresses stay out of the trail.
    assert!(!format!("{:?}", decided.details).contains('@'));
    sign(&s, &next[0].1, false).await;
    let told = complete(&s, id).await;
    assert_eq!(told.len(), 3);
    assert!(told.contains(&format!("choice{n}@example.test")));
}
async fn unchecked() {
    answered(false, 1).await;
}
async fn checked() {
    answered(true, 2).await;
}

/// The answer is stored when somebody else finishes last.
async fn parallel_answer() {
    let s = signing().await;
    // As a draft first, whose conditions are tied to its fields at the send.
    let mut draft = definition(&[1, 1, 2], json!({"recipientRouting":routing(3, &BOTH)}));
    draft["status"] = json!("created");
    draft["recipients"]["signers"][2]["roleName"] = json!("approver");
    let made = s.rest(Method::POST, "/envelopes", &draft).await;
    let id: EnvelopeId = made["envelopeId"].as_str().unwrap().parse().unwrap();
    let path = format!("/envelopes/{id}");
    s.rest(Method::PUT, &path, &json!({"status":"sent"})).await;
    let mut both = links(&s).await;
    both.sort();
    sign(&s, &both[0].1, true).await;
    assert!(s.mails().await.is_empty());
    assert_eq!(s.count(id, "workflow_decision").await, 0);
    sign(&s, &both[1].1, false).await;
    assert_eq!(links(&s).await[0].0, "choice2@example.test");
}

/// Of two who finish together one is the last, and one signer is chosen.
async fn answers_at_once() {
    let s = signing().await;
    let id = send(
        &s,
        &[1, 1, 2],
        json!({"recipientRouting":routing(3, &BOTH)}),
    )
    .await;
    let mut both = links(&s).await;
    both.sort();
    let one = open(&s, &both[0].1).await;
    let two = open(&s, &both[1].1).await;
    tokio::join!(finish(&s, &one, true), finish(&s, &two, false));
    assert_eq!(s.count(id, "workflow_decision").await, 1);
    let next = links(&s).await;
    assert_eq!(next.len(), 1, "{next:?}");
    assert_eq!(next[0].0, "choice2@example.test");
}

/// The field that decides stays as it was sent, also before its signer's turn.
async fn field_is_settled() {
    let s = signing().await;
    let id = send(
        &s,
        &[2, 1, 3],
        json!({"recipientRouting":routing(3, &BOTH)}),
    )
    .await;
    let path = format!("/envelopes/{id}/recipients/1/tabs");
    let tabs = attempt(&s, Method::GET, &path, &Value::Null).await.1;
    let tab = &tabs["checkboxTabs"][0]["tabId"];
    let edit = json!({"checkboxTabs":[{"tabId":tab,"selected":"true","locked":"true"}]});
    let (_, answer) = attempt(&s, Method::PUT, &path, &edit).await;
    assert!(
        answer.to_string().contains("WORKFLOW_UPDATE_NOT_ALLOWED"),
        "{answer}"
    );
}

/// Nobody matches and nobody else is left: the envelope is completed without
/// them, and only the sender hears of it.
async fn miss() {
    let s = signing().await;
    let id = send(
        &s,
        &[1, 2],
        json!({"recipientRouting":routing(2, &[("true", 2)])}),
    )
    .await;
    let first = links(&s).await;
    sign(&s, &first[0].1, false).await;
    let mails = s.mails().await;
    assert_eq!(mails.len(), 1);
    let sender = s.env.read_envelope(id).await.sender_user_id;
    let mut tx = s.env.store.begin().await.unwrap();
    assert_eq!(
        mails[0].to,
        tx.get_user(sender).await.unwrap().unwrap().email
    );
    drop(tx);
    assert_eq!(mails[0].subject, "Signer skipped: Decide");
    let trail = s.trail(id).await;
    let decided = trail
        .iter()
        .find(|e| e.action == "workflow_decision")
        .unwrap();
    assert_eq!(decided.details["result"], "no_match");
    assert_eq!(s.count(id, "workflow_skip").await, 1);
    let told = complete(&s, id).await;
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(s.recipients(id).await[1].completed_at.is_none());
}

/// Another signer of the same order still waits for the delay.
async fn miss_with_peer() {
    let s = signing().await;
    let step_ = json!({"recipientRouting":routing(3, &[("true", 2)]),
        "delayedRouting":{"rules":[{"delay":"0.01:00:00"}]}});
    let id = send(&s, &[1, 2, 2], step_).await;
    let first = links(&s).await;
    sign(&s, &first[0].1, false).await;
    // Only the note to the sender.
    let mails = s.mails().await;
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].subject, "Signer skipped: Decide");
    due(&s).await;
    let next = links(&s).await;
    assert_eq!(next.len(), 1, "{next:?}");
    assert_eq!(next[0].0, "signer2@example.test");
    sign(&s, &next[0].1, false).await;
    assert_eq!(complete(&s, id).await.len(), 3);
}

/// The choice is made when the order is reached, not when the delay is over.
async fn chosen_then_delayed() {
    let s = signing().await;
    let step_ = json!({"recipientRouting":routing(2, &BOTH),
        "delayedRouting":{"rules":[{"delay":"0.01:00:00"}]}});
    let id = send(&s, &[1, 2], step_).await;
    let first = links(&s).await;
    sign(&s, &first[0].1, true).await;
    assert!(s.mails().await.is_empty());
    assert_eq!(
        step(&s, id).await.selected_label.as_deref(),
        Some("choice2")
    );
    due(&s).await;
    assert_eq!(links(&s).await[0].0, "choice2@example.test");
    assert_eq!(s.count(id, "workflow_decision").await, 1);
}

/// Nobody is invited in the name of a sender who has left.
async fn sender_gone() {
    let s = signing().await;
    let id = send(&s, &[1, 2], json!({"recipientRouting":routing(2, &BOTH)})).await;
    let first = links(&s).await;
    let sender = s.env.read_envelope(id).await.sender_user_id;
    for status in [UserStatus::Disabled, UserStatus::Active] {
        let mut tx = s.env.store.begin().await.unwrap();
        let mut user = tx.get_user(sender).await.unwrap().unwrap();
        user.status = status;
        tx.upsert_user(&user).await.unwrap();
        tx.commit().await.unwrap();
        if status == UserStatus::Disabled {
            sign(&s, &first[0].1, false).await;
        }
        due(&s).await;
        let sent = links(&s).await;
        assert_eq!(sent.len(), usize::from(status == UserStatus::Active));
    }
    assert_eq!(s.count(id, "workflow_blocked").await, 1);
    assert_eq!(s.count(id, "workflow_decision").await, 1);
}

/// A name that can't be printed is found when the envelope is sent, though it is
/// only the second choice.
async fn every_outcome_is_tried() {
    let s = signing().await;
    let mut body = definition(&[1, 2], json!({"recipientRouting":routing(2, &BOTH)}));
    let rule = "/workflow/workflowSteps/0/recipientRouting/rules/conditionalRecipients/0/recipientGroup/recipients/1/name";
    let field = "/recipients/signers/1/tabs/fullNameTabs/0";
    body.pointer_mut(field).unwrap()["width"] = json!("40");
    body.pointer_mut(field).unwrap()["tabLabel"] = json!("name");
    // Both short names fit.
    let (status, answer) = attempt(&s, Method::POST, "/envelopes", &body).await;
    assert_eq!(status, 201, "{answer}");
    *body.pointer_mut(rule).unwrap() = json!("W".repeat(100));
    let (status, answer) = attempt(&s, Method::POST, "/envelopes", &body).await;
    assert_eq!(status, 400, "{answer}");
    let code = answer["errorCode"].as_str().unwrap();
    assert!(
        ["PDF_VALIDATION_FAILED", "TAB_VALUE_DOES_NOT_FIT"].contains(&code),
        "{answer}"
    );
}

async fn refused() {
    let s = signing().await;
    let base = definition(&[1, 2], json!({"recipientRouting":routing(2, &BOTH)}));
    let rule = "/workflow/workflowSteps/0/recipientRouting/rules/conditionalRecipients/0";
    let filter = format!("{rule}/conditions/0/filters/0");
    for (path, value, code) in [
        (
            "/recipients/signers/0/email",
            json!(""),
            "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT",
        ),
        (
            &format!("{filter}/tabLabel"),
            json!("Other"),
            "INVALID_REQUEST_PARAMETER",
        ),
        (
            &format!("{filter}/recipientId"),
            json!("2"),
            "INVALID_REQUEST_PARAMETER",
        ),
        (
            "/workflow/workflowSteps/0/itemId",
            json!("1"),
            "INVALID_REQUEST_PARAMETER",
        ),
    ] {
        let mut body = base.clone();
        *body.pointer_mut(path).unwrap() = value;
        let (status, answer) = attempt(&s, Method::POST, "/envelopes", &body).await;
        assert_eq!(
            (status, &answer["errorCode"]),
            (400, &json!(code)),
            "{path}: {answer}"
        );
    }
    assert!(s.mails().await.is_empty());
}

/// What was tried at the send can't change until the signer is decided.
async fn fixed_once_sent() {
    let s = signing().await;
    let id = send(&s, &[1, 2], json!({"recipientRouting":routing(2, &BOTH)})).await;
    let person = json!({"signers":[{"recipientId":"2","name":"X","email":"x@example.test"}]});
    let (_, answer) = attempt(
        &s,
        Method::PUT,
        &format!("/envelopes/{id}/recipients"),
        &person,
    )
    .await;
    assert!(
        answer.to_string().contains("WORKFLOW_UPDATE_NOT_ALLOWED"),
        "{answer}"
    );
    assert_eq!(s.recipients(id).await[1].name, "To be decided");
    let one = step(&s, id).await.step_id;
    let mut other = json!({"action":"pause_before","triggerOnItem":"routing_order","itemId":"2",
        "recipientRouting":routing(2, &BOTH)});
    let path = format!("/envelopes/{id}/workflow/steps/{one}");
    assert_eq!(attempt(&s, Method::PUT, &path, &other).await.0, 200);
    other["recipientRouting"] = routing(2, &BOTH[..1]);
    assert_eq!(attempt(&s, Method::PUT, &path, &other).await.0, 400);
    // The same rules again are still tied to their fields.
    let first = links(&s).await;
    sign(&s, &first[0].1, true).await;
    assert_eq!(links(&s).await[0].0, "choice2@example.test");
}

/// A receiver hears of the signer once there is one, never of the choices.
async fn webhooks() {
    use signxline_oauth::Clock;
    use signxline_store::{CONNECT_DELIVER_KIND, DeliveryStatus};
    let s = signing().await;
    let hook = json!({
        "configurationType":"custom","name":"x","urlToPublishTo":"https://hook.example/in",
        "allowEnvelopePublish":"true","allUsers":"true","events":["recipient-sent"],
        "eventData":{"version":"restv2.1","includeData":["recipients"]},
    });
    s.rest(Method::POST, "/connect", &hook).await;
    let id = send(&s, &[1, 2], json!({"recipientRouting":routing(2, &BOTH)})).await;
    let first = links(&s).await;
    for people in [1, 2] {
        let lease = std::time::Duration::from_secs(3600);
        let store = &s.env.store;
        let jobs = store.claim_jobs("w", &[CONNECT_DELIVER_KIND], 9, lease);
        let jobs = jobs.await.unwrap();
        assert_eq!(jobs.len(), 1);
        let mut tx = store.begin().await.unwrap();
        let delivery = jobs[0].payload["deliveryId"].as_str().unwrap();
        let account = s.env.a.id;
        let sent = tx.get_delivery(account, delivery.parse().unwrap()).await;
        let snapshot = sent.unwrap().unwrap().snapshot_id.unwrap();
        let summary = tx.get_connect_snapshot(account, snapshot).await;
        let summary = summary.unwrap().unwrap();
        let text = summary.to_string();
        // The next message waits for this one.
        let end = tx.finish_delivery(
            account,
            delivery.parse().unwrap(),
            DeliveryStatus::Delivered,
            Some(200),
            None,
            s.env.clock.now(),
        );
        assert!(end.await.unwrap());
        tx.commit().await.unwrap();
        assert_eq!(
            summary["recipients"]["signers"].as_array().unwrap().len(),
            people
        );
        assert_eq!(text.contains("choice2@"), people == 2);
        assert!(!text.contains("choice1@") && !text.contains("To be decided"));
        if people == 1 {
            sign(&s, &first[0].1, true).await;
        }
    }
    assert_eq!(s.recipients(id).await[1].name, "Choice 2");
}
