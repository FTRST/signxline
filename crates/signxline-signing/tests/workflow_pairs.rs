//! Features of the workflow that meet in one envelope (D-0259).
mod common;
use axum::http::{Method, StatusCode};
use common::rest::{on_both_databases, on_postgres};
use common::{Answer, Browser, Signing, signer, signing, token_in};
use serde_json::{Value, json};
use signxline_core::{EnvelopeId, envelope::EnvelopeStatus};
use signxline_oauth::Clock;
use signxline_store::Builtin;
use time::Duration;

on_both_databases! {
    chosen_and_hidden, embedded_decides, paused_host, guest_and_hidden,
    guest_reminders, deadline_in_a_visit,
}

const HOST: &str = "hedda@example.test";

async fn call(s: &Signing, b: &Browser, path: &str, body: Option<Value>) -> Answer {
    let method = if body.is_some() {
        Method::POST
    } else {
        Method::GET
    };
    let path = format!("/signing/api/sessions/{}{path}", b.id);
    s.page(method, &path, Some(&b.cookie), body.as_ref()).await
}
/// The IDs of the documents that the page lists.
fn listed(state: &Value) -> Vec<u64> {
    let documents = state["envelope"]["documents"].as_array().unwrap();
    documents
        .iter()
        .map(|d| d["id"].as_u64().unwrap())
        .collect()
}
/// Sends two documents with these recipients and whatever else is in `more`.
async fn send(s: &Signing, recipients: Value, more: Value) -> EnvelopeId {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let pages = [common::rest::pdf::Page::empty([0., 0., 612., 792.])];
    let file = STANDARD.encode(common::rest::pdf::pdf(&pages));
    let document = |id: u32| json!({"documentId":id.to_string(),"name":format!("doc{id}.pdf"),"documentBase64":file});
    let mut body = json!({
        "status":"sent", "emailSubject":"Lease",
        "documents":[document(1), document(2)], "recipients":recipients
    });
    let more = more.as_object().unwrap().clone();
    body.as_object_mut().unwrap().extend(more);
    let made = s.rest(Method::POST, "/envelopes", &body).await;
    made["envelopeId"].as_str().unwrap().parse().unwrap()
}
/// Signs, ticking every box.
async fn sign(s: &Signing, b: &Browser) {
    let step = call(s, b, "/continue", Some(json!({}))).await;
    assert_eq!(step.body["step"], "fields", "{step:?}");
    let c = call(s, b, "/content", None).await.body;
    let mut values = json!({});
    for f in c["fields"].as_array().unwrap() {
        if f["kind"] == "checkbox" {
            values[f["id"].as_str().unwrap()] = json!(true);
        }
    }
    let body = json!({"revision":c["revision"],"values":values});
    let done = call(s, b, "/finish", Some(body)).await;
    assert_eq!(done.body["step"], "done", "{done:?}");
}

/// Signer 1 has a box that decides who signer 2 is.
fn choice() -> (Value, Value, Value) {
    let at = |y: u32| json!({"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":y.to_string()});
    let (mut one, mut two) = (signer(1, 1), signer(2, 2));
    let mut tick = at(10);
    tick["tabLabel"] = json!("Approve");
    one["tabs"] = json!({"checkboxTabs":[tick]});
    two["email"] = json!("");
    two["tabs"] = json!({"fullNameTabs":[at(100)]});
    let option = |n: u32| json!({"recipientLabel":format!("choice{n}"),"name":format!("Choice {n}"),"email":format!("choice{n}@example.test"),"roleName":"approver"});
    let condition = |n: u32, value: &str| {
        json!({"order":n,"recipientLabel":format!("choice{n}"),"filters":[{
            "scope":"tabs","recipientId":"1","tabLabel":"Approve","tabType":"checkbox","operator":"equals","value":value
        }]})
    };
    let workflow = json!({"workflowSteps":[{
        "action":"pause_before","triggerOnItem":"routing_order","itemId":"2",
        "recipientRouting":{"rules":{"conditionalRecipients":[{
            "recipientId":"2","order":"0",
            "recipientGroup":{"groupName":"approver","recipients":[option(1),option(2)]},
            "conditions":[condition(1, "false"), condition(2, "true")]
        }]}}
    }]});
    (one, two, workflow)
}

/// Whoever is chosen gets what was meant for the signer, and nothing else.
async fn chosen_and_hidden() {
    let s = signing().await;
    let (one, mut two, workflow) = choice();
    two["excludedDocuments"] = json!([2]);
    let more = json!({"workflow":workflow,"enforceSignerVisibility":true});
    send(&s, json!({"signers":[one, two]}), more).await;
    let first = s.enter("link", &s.invitation().await).await;
    assert_eq!(listed(&first.opened.body["state"]), [1, 2]);
    sign(&s, &first).await;
    let mails = s.mails().await;
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].to, "choice2@example.test");
    let chosen = s.enter("link", &token_in(&mails[0])).await;
    assert_eq!(listed(&chosen.opened.body["state"]), [1]);
}

async fn embedded_decides() {
    let s = signing().await;
    let (mut one, two, workflow) = choice();
    one["clientUserId"] = json!("local");
    let recipients = json!({"signers":[one, two]});
    let id = send(&s, recipients, json!({ "workflow": workflow })).await;
    assert!(s.mails().await.is_empty());
    let first = s.enter("view", &s.view(id, &[]).await).await;
    sign(&s, &first).await;
    let mails = s.mails().await;
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].to, "choice2@example.test");
}

/// A member who hosts guests. The jobs are claimed by the real time, and an
/// invitation waits a minute, so the tests' clock is set to the past.
async fn host(s: &Signing) {
    s.advance(Duration::days(-1000));
    let user = s.env.add_user("Hedda Host", HOST).await;
    s.env.add_member(user.id, s.env.a.id, Builtin::Sender).await;
}
fn guest(id: u32, order: u32) -> Value {
    json!({"recipientId":id.to_string(),"routingOrder":order.to_string(),
        "hostName":"Hedda Host","hostEmail":HOST,"signerName":"Gus Guest"})
}
async fn hand_over(s: &Signing, host: &Browser) -> Browser {
    let a = call(s, host, "/handoff", Some(json!({}))).await;
    assert_eq!(a.status, StatusCode::CREATED, "{a:?}");
    Browser {
        id: a.id().to_owned(),
        cookie: a.cookie(),
        opened: a,
    }
}
/// The answer to the host's request for a view.
async fn ask_view(s: &Signing, id: EnvelopeId) -> (u16, Value) {
    let body = json!({"userName":"Hedda Host","email":HOST,"authenticationMethod":"password",
        "returnUrl":"https://app.example/back"});
    let path = common::rest::account_path(s.env.a.id, &format!("/envelopes/{id}/views/recipient"));
    let host = common::rest::REST_HOST;
    let sent = s
        .env
        .send(host, Method::POST, &path, Some(&s.token), Some(&body));
    let (status, _, bytes) = sent.await;
    (status.as_u16(), serde_json::from_slice(&bytes).unwrap())
}

/// There is no way in for a host before the guest's turn.
async fn paused_host() {
    let s = signing().await;
    host(&s).await;
    let step = json!({"action":"pause_before","triggerOnItem":"routing_order","itemId":"2"});
    let recipients = json!({"signers":[signer(1, 1)],"inPersonSigners":[guest(2, 2)]});
    let more = json!({"workflow":{"workflowSteps":[step]}});
    let id = send(&s, recipients, more).await;
    let first = s.enter("link", &s.invitation().await).await;
    sign(&s, &first).await;
    s.advance(Duration::minutes(2));
    assert!(s.mails().await.is_empty());
    let early = ask_view(&s, id).await.1;
    assert_eq!(early["errorCode"], "RECIPIENT_NOT_IN_SEQUENCE", "{early}");
    let resume = json!({"workflow":{"workflowStatus":"in_progress"}});
    s.rest(Method::PUT, &format!("/envelopes/{id}"), &resume)
        .await;
    assert_eq!(ask_view(&s, id).await.0, 201);
}

async fn guest_and_hidden() {
    let s = signing().await;
    host(&s).await;
    let mut gus = guest(1, 1);
    gus["excludedDocuments"] = json!([2]);
    let more = json!({"enforceSignerVisibility":true});
    send(&s, json!({"inPersonSigners":[gus]}), more).await;
    s.advance(Duration::minutes(1));
    let host = s.enter("link", &s.invitation().await).await;
    assert!(!s.look(&host).await.body.to_string().contains("doc"));
    let guest = hand_over(&s, &host).await;
    assert!(!s.look(&guest).await.body.to_string().contains("doc"));
    let a = call(&s, &guest, "/confirm", Some(json!({}))).await;
    assert_eq!(listed(&a.body), [1]);
}

async fn fire(s: &Signing) -> usize {
    let now = (s.env.clock.now().unix_timestamp_nanos() / 1_000_000) as i64;
    let mut tx = s.env.store.begin().await.unwrap();
    let due = tx.scan_due(now, None, 20).await.unwrap();
    tx.rollback().await.unwrap();
    for row in &due {
        signxline_api::timers::run_due(&s.env.api, row)
            .await
            .unwrap();
    }
    due.len()
}

/// The host is the one to remind, until the guest has signed.
async fn guest_reminders() {
    let s = signing().await;
    host(&s).await;
    let more = json!({"notification":{"reminders":{
        "reminderEnabled":true,"reminderDelay":1,"reminderFrequency":1
    }}});
    send(&s, json!({"inPersonSigners":[guest(1, 1)]}), more).await;
    s.advance(Duration::minutes(1));
    s.mails().await;
    s.advance(Duration::days(1));
    assert_eq!(fire(&s).await, 1);
    let mails = s.mails().await;
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].to, HOST);
    assert!(
        mails[0].subject.contains("Reminder"),
        "{}",
        mails[0].subject
    );
    let host = s.enter("link", &token_in(&mails[0])).await;
    let guest = hand_over(&s, &host).await;
    call(&s, &guest, "/confirm", Some(json!({}))).await;
    sign(&s, &guest).await;
    s.advance(Duration::days(2));
    fire(&s).await;
    assert!(s.mails().await.is_empty());
}

/// The deadline ends the visit of the guest and the host's way in.
async fn deadline_in_a_visit() {
    let s = signing().await;
    host(&s).await;
    let id = send(&s, json!({"inPersonSigners":[guest(1, 1)]}), json!({})).await;
    s.advance(Duration::minutes(1));
    let link = s.invitation().await;
    let guest = hand_over(&s, &s.enter("link", &link).await).await;
    call(&s, &guest, "/confirm", Some(json!({}))).await;
    let again = s.enter("link", &link).await;
    let mut tx = s.env.store.begin().await.unwrap();
    let mut w = tx.workflow(s.env.a.id, id).await.unwrap().unwrap();
    w.generation += 1;
    let soon = s.env.clock.now() + Duration::seconds(30);
    w.expires_at = Some((soon.unix_timestamp_nanos() / 1_000_000) as i64);
    tx.put_workflow(&w).await.unwrap();
    tx.commit().await.unwrap();
    s.advance(Duration::seconds(30));
    let late = call(&s, &guest, "/continue", Some(json!({}))).await;
    assert!(!late.status.is_success(), "{late:?}");
    let status = s.env.read_envelope(id).await.status;
    assert_eq!(status, EnvelopeStatus::Voided);
    let look = s.look(&again).await.body;
    assert_eq!(look["step"], "returned", "{look}");
    let late = call(&s, &again, "/handoff", Some(json!({}))).await;
    assert!(!late.status.is_success(), "{late:?}");
}
