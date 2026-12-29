//! A guest signs in person on the device of a host (D-0256).
mod common;
use axum::http::{Method, StatusCode};
use common::rest::{on_both_databases, on_postgres};
use common::{Answer, Browser, Signing, signer, signing, token_in};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use signxline_core::audit::Actor;
use signxline_oauth::Clock;
use signxline_store::{Builtin, User, UserStatus};
use time::Duration;

on_both_databases! {
    whole_visit, one_guest_at_a_time, code_first, nothing_before_the_steps, host_leaves, visits_are_apart,
    mails_go_to_the_host, copies_go_to_the_guest, no_copy_without_an_address, view, two_guests, settled_after_the_handover,
}

const HOST: &str = "hedda@example.test";

/// The jobs are claimed by the real time, and an invitation waits a minute. So the
/// tests' clock is set to the past.
async fn host(s: &Signing) -> User {
    s.advance(Duration::days(-1000));
    let user = s.env.add_user("Hedda Host", HOST).await;
    s.env.add_member(user.id, s.env.a.id, Builtin::Sender).await;
    user
}
fn guest(id: u32, more: Value) -> Value {
    let mut g = signer(id, 1);
    let g = g.as_object_mut().unwrap();
    g.remove("name");
    g.remove("email");
    g.extend(
        json!({"hostName": "Hedda Host", "hostEmail": HOST, "signerName": "Gus Guest"})
            .as_object()
            .unwrap()
            .clone(),
    );
    g.extend(more.as_object().unwrap().clone());
    json!(g)
}
async fn sent(s: &Signing, guests: Vec<Value>) -> EnvelopeId {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let pages = [common::rest::pdf::Page::empty([0., 0., 612., 792.])];
    let body = json!({
        "status": "sent", "emailSubject": "Lease of the workshop",
        "documents": [{"documentId": "1", "name": "a.pdf",
            "documentBase64": STANDARD.encode(common::rest::pdf::pdf(&pages))}],
        "recipients": {"inPersonSigners": guests}
    });
    let made = s.rest(Method::POST, "/envelopes", &body).await;
    made["envelopeId"].as_str().unwrap().parse().unwrap()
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
/// The link in the host's invitation, once its minute is over.
async fn invited(s: &Signing) -> String {
    s.advance(Duration::minutes(1));
    s.invitation().await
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
async fn sign(s: &Signing, b: &Browser) -> Answer {
    let step = call(s, b, "/continue", Some(json!({}))).await;
    assert_eq!(step.body["step"], "fields", "{step:?}");
    let c = call(s, b, "/content", None).await.body;
    let body = json!({"revision": c["revision"], "values": {}});
    call(s, b, "/finish", Some(body)).await
}

async fn whole_visit() {
    let s = signing().await;
    let hedda = host(&s).await;
    let id = sent(&s, vec![guest(1, json!({}))]).await;
    let host = s.enter("link", &invited(&s).await).await;
    let look = s.look(&host).await.body;
    assert_eq!(look["step"], "host_presence", "{look}");
    assert_eq!(
        look["inPerson"],
        json!({"hostName": "Hedda Host", "guestName": "Gus Guest"})
    );
    // The host sees nothing of the envelope.
    assert!(look.get("envelope").is_none(), "{look}");

    let guest = hand_over(&s, &host).await;
    let a = &guest.opened;
    assert_eq!(a.body["state"]["step"], "guest_identity", "{a:?}");
    assert!(a.body["state"].get("envelope").is_none(), "{a:?}");
    assert_ne!(guest.cookie, host.cookie);
    assert_eq!(s.look(&host).await.error(), "session_over");

    let a = call(&s, &guest, "/confirm", Some(json!({}))).await;
    assert_eq!(a.body["step"], "overview", "{a:?}");
    assert_eq!(a.body["envelope"]["subject"], "Lease of the workshop");
    // The device is the host's, so no copy stays on it.
    let done = sign(&s, &guest).await.body;
    assert_eq!((&done["step"], done.get("ownCopy")), (&json!("done"), None));
    assert_eq!(done["inPerson"]["hostName"], "Hedda Host");

    let trail = s.trail(id).await;
    let who = |action: &str| {
        let mut found = trail.iter().filter(|r| r.action == action);
        let one = found.next().unwrap_or_else(|| panic!("{action}"));
        assert!(found.next().is_none(), "{action}");
        one.actor.clone()
    };
    for action in ["link_opened", "guest_handed_over"] {
        assert!(matches!(who(action), Actor::User { id, .. } if id == hedda.id));
    }
    assert!(matches!(who("guest_confirmed"), Actor::Recipient { name, .. } if name == "Gus Guest"));
    let row = s.recipients(id).await.remove(0);
    let host = row.host.unwrap();
    assert!(host.handed_at.is_some() && host.confirmed_at >= host.handed_at);
}

async fn one_guest_at_a_time() {
    let s = signing().await;
    host(&s).await;
    let id = sent(&s, vec![guest(1, json!({}))]).await;
    let link = invited(&s).await;
    let (one, two) = (s.enter("link", &link).await, s.enter("link", &link).await);
    let guest = hand_over(&s, &one).await;
    let late = call(&s, &two, "/handoff", Some(json!({}))).await;
    assert_eq!(late.error(), "session_over");
    // A guest hands nothing over.
    let a = call(&s, &guest, "/handoff", Some(json!({}))).await;
    assert_eq!(a.error(), "wrong_step");

    // The visit was broken off: the link leads the host in again, and only the
    // next handover ends the first one.
    let host = s.enter("link", &link).await;
    assert_eq!(s.look(&guest).await.body["step"], "guest_identity");
    let next = hand_over(&s, &host).await;
    assert_eq!(s.look(&guest).await.error(), "session_over");
    let a = call(&s, &next, "/later", Some(json!({}))).await;
    assert_eq!(a.body["step"], "returned", "{a:?}");
    assert_eq!(s.look(&next).await.error(), "session_over");
    assert_eq!(s.count(id, "guest_handed_over").await, 2);
    assert_eq!(s.count(id, "guest_confirmed").await, 0);
}

async fn code_first() {
    let s = signing().await;
    host(&s).await;
    sent(&s, vec![guest(1, json!({"accessCode": "4711"}))]).await;
    let host = s.enter("link", &invited(&s).await).await;
    // The code is the guest's to give.
    assert_eq!(s.look(&host).await.body["step"], "host_presence");
    assert_eq!(s.code(&host, "4711").await.error(), "wrong_step");
    let guest = hand_over(&s, &host).await;
    let a = &guest.opened;
    assert_eq!(a.body["state"]["step"], "access_code");
    let early = call(&s, &guest, "/confirm", Some(json!({}))).await;
    assert_eq!(early.error(), "wrong_step");
    assert_eq!(s.code(&guest, "1").await.error(), "wrong_code");
    assert_eq!(s.code(&guest, "4711").await.body["step"], "guest_identity");
    let a = call(&s, &guest, "/confirm", Some(json!({}))).await;
    assert_eq!(a.body["step"], "overview");
}

/// Neither the host nor a guest who hasn't said who they are gets at anything.
async fn nothing_before_the_steps() {
    let s = signing().await;
    host(&s).await;
    let id = sent(&s, vec![guest(1, json!({}))]).await;
    let host = s.enter("link", &invited(&s).await).await;
    let all = async |b: &Browser| {
        for (path, body) in [
            ("/content", None),
            ("/disclosure", None),
            ("/documents/1/pages/1/text", None),
            ("/documents/1/pages/1/image?width=100", None),
            ("/disclosure", Some(json!({"hash": ""}))),
            ("/continue", Some(json!({}))),
            ("/finish", Some(json!({"revision": "", "values": {}}))),
            ("/decline", Some(json!({"reason": "no"}))),
        ] {
            let a = call(&s, b, path, body).await;
            assert_eq!(a.error(), "wrong_step", "{path} {a:?}");
        }
    };
    all(&host).await;
    let guest = hand_over(&s, &host).await;
    all(&guest).await;
    let row = s.recipients(id).await.remove(0);
    assert_eq!(row.status.as_str(), "sent");
    let a = call(&s, &guest, "/confirm", Some(json!({}))).await;
    assert_eq!(a.body["step"], "overview");
    let twice = call(&s, &guest, "/confirm", Some(json!({}))).await;
    assert_eq!(twice.error(), "wrong_step");
}

async fn host_leaves() {
    let s = signing().await;
    let mut hedda = host(&s).await;
    let id = sent(&s, vec![guest(1, json!({}))]).await;
    let host = s.enter("link", &invited(&s).await).await;
    let guest = hand_over(&s, &host).await;
    hedda.status = UserStatus::Disabled;
    let mut tx = s.env.store.begin().await.unwrap();
    tx.upsert_user(&hedda).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(s.look(&guest).await.error(), "session_over");
    // What is still said about it isn't theirs to read.
    s.void(id).await;
    assert!(s.mails().await.is_empty());
}

fn png() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut e = png::Encoder::new(&mut bytes, 1, 1);
    e.set_color(png::ColorType::Rgba);
    let mut w = e.write_header().unwrap();
    w.write_image_data(&[10, 20, 30, 255]).unwrap();
    drop(w);
    bytes
}

/// Whoever comes after a visit that was broken off starts with nothing.
async fn visits_are_apart() {
    let s = signing().await;
    host(&s).await;
    sent(&s, vec![guest(1, json!({}))]).await;
    let link = invited(&s).await;
    let first = hand_over(&s, &s.enter("link", &link).await).await;
    call(&s, &first, "/confirm", Some(json!({}))).await;
    call(&s, &first, "/continue", Some(json!({}))).await;
    let path = format!(
        "/signing/api/sessions/{}/signatures/signature?method=drawn",
        first.id
    );
    let sent = axum::http::Request::post(path)
        .header("host", common::HOST)
        .header("origin", common::URL)
        .header("cookie", &first.cookie)
        .header("x-signxline-signing", "1")
        .header("content-type", "image/png")
        .body(axum::body::Body::from(png()))
        .unwrap();
    let made = s.request(sent).await;
    assert!(made.status.is_success(), "{made:?}");
    let at = s.grant(&first).await.at;
    let entered = async || {
        let mut tx = s.env.store.begin().await.unwrap();
        tx.adopted_signatures(&at).await.unwrap().len()
    };
    assert_eq!(entered().await, 1);
    let next = hand_over(&s, &s.enter("link", &link).await).await;
    assert_eq!(entered().await, 0);
    let a = call(&s, &next, "/confirm", Some(json!({}))).await;
    assert_eq!(a.body["step"], "overview");
    assert_eq!(sign(&s, &next).await.body["step"], "done");
}

async fn mails_go_to_the_host() {
    let s = signing().await;
    host(&s).await;
    let gus = json!({"signerEmail": "gus@example.test"});
    let id = sent(&s, vec![guest(1, gus)]).await;
    // Its minute isn't over.
    let jobs = s.jobs().await;
    let job = &jobs[0];
    assert!(
        job.run_at > s.env.clock.now() + Duration::seconds(50),
        "{job:?}"
    );
    s.advance(Duration::minutes(1));
    s.deliver(job).await.unwrap();
    let mail = s.mails().await.remove(0);
    assert_eq!((&*mail.to, &*mail.to_name), (HOST, "Hedda Host"));
    assert!(mail.text.starts_with("Hello Hedda Host,"), "{}", mail.text);
    assert!(mail.text.contains("Gus Guest signs"), "{}", mail.text);
    assert!(!token_in(&mail).is_empty());
    s.void(id).await;
    let mail = s.mails().await.remove(0);
    assert_eq!(mail.to, HOST);
    assert!(mail.text.starts_with("Hello Hedda Host,"), "{}", mail.text);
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

/// A guest without an address gets nothing, and neither does the host for them.
async fn no_copy_without_an_address() {
    copies("", 1).await;
}
async fn copies_go_to_the_guest() {
    copies("gus@example.test", 2).await;
}
async fn copies(address: &str, told: usize) {
    let s = signing().await;
    host(&s).await;
    let id = sent(&s, vec![guest(1, json!({ "signerEmail": address }))]).await;
    let host = s.enter("link", &invited(&s).await).await;
    let visitor = hand_over(&s, &host).await;
    call(&s, &visitor, "/confirm", Some(json!({}))).await;
    assert_eq!(sign(&s, &visitor).await.body["step"], "done");
    let e = &s.env;
    let keys =
        signxline_seal::Keys::new(e.store.clone(), e.ring.clone(), e.clock.clone(), None, None);
    signxline_api::complete::complete(&e.api, id, &keys, &e.api.fonts, &LocalSeal)
        .await
        .unwrap();
    let mails = s.mails().await;
    assert_eq!(mails.len(), told);
    assert!(mails.iter().all(|m| m.to != HOST));
    let own = mails.iter().find(|m| m.to == address);
    assert_eq!(own.is_some(), told == 2);
    assert!(own.is_none_or(|m| m.to_name == "Gus Guest"));
}

async fn ask_view(s: &Signing, id: EnvelopeId, more: Value) -> (u16, Value) {
    let mut body = json!({"userName": "Hedda Host", "email": HOST, "authenticationMethod": "password",
        "returnUrl": "https://app.example/back"});
    for (key, value) in more.as_object().unwrap() {
        body[key] = value.clone();
    }
    let path = common::rest::account_path(s.env.a.id, &format!("/envelopes/{id}/views/recipient"));
    let host = common::rest::REST_HOST;
    let sent = s
        .env
        .send(host, Method::POST, &path, Some(&s.token), Some(&body));
    let (status, _, bytes) = sent.await;
    (status.as_u16(), serde_json::from_slice(&bytes).unwrap())
}
fn token_of(made: &Value) -> String {
    let url = made["url"].as_str().unwrap();
    url.rsplit('/').next().unwrap().to_owned()
}

async fn view() {
    let s = signing().await;
    let hedda = host(&s).await;
    let id = sent(&s, vec![guest(1, json!({}))]).await;
    let only_id = json!({"userName": "", "email": "", "userId": hedda.id.to_string()});
    assert_eq!(
        ask_view(&s, id, only_id).await.1["errorCode"],
        "UNKNOWN_ENVELOPE_RECIPIENT"
    );
    // The guest themselves has no view.
    let gus = json!({"userName": "Gus Guest", "email": "gus@example.test"});
    assert_eq!(
        ask_view(&s, id, gus).await.1["errorCode"],
        "UNKNOWN_ENVELOPE_RECIPIENT"
    );
    let (status, made) = ask_view(&s, id, json!({})).await;
    assert_eq!(status, 201, "{made}");
    // It takes the place of the invitation.
    s.advance(Duration::minutes(2));
    assert!(s.mails().await.is_empty());
    let host = s.enter("view", &token_of(&made)).await;
    assert_eq!(s.look(&host).await.body["step"], "host_presence");
    let guest = hand_over(&s, &host).await;
    call(&s, &guest, "/confirm", Some(json!({}))).await;
    let done = sign(&s, &guest).await.body;
    assert_eq!(done["step"], "done");
    assert_eq!(
        done["redirect"],
        "https://app.example/back?event=signing_complete"
    );
}

async fn two_guests() {
    let s = signing().await;
    host(&s).await;
    let other = json!({"signerName": "Gerda Guest"});
    let id = sent(&s, vec![guest(1, json!({})), guest(2, other)]).await;
    let (_, refused) = ask_view(&s, id, json!({})).await;
    assert_eq!(refused["errorCode"], "INVALID_REQUEST_PARAMETER");
    let (_, made) = ask_view(&s, id, json!({"recipientId": "2"})).await;
    let host = s.enter("view", &token_of(&made)).await;
    let look = s.look(&host).await.body;
    assert_eq!(look["inPerson"]["guestName"], "Gerda Guest");
}

async fn settled_after_the_handover() {
    let s = signing().await;
    host(&s).await;
    let id = sent(&s, vec![guest(1, json!({}))]).await;
    let host = s.enter("link", &invited(&s).await).await;
    let put = async |more: Value| {
        let body = json!({"inPersonSigners": [more]});
        let path = format!("/envelopes/{id}/recipients");
        let v = s.rest(Method::PUT, &path, &body).await;
        v["recipientUpdateResults"][0]["errorDetails"]["errorCode"].clone()
    };
    let visitor = hand_over(&s, &host).await;
    let name = json!({"recipientId": "1", "signerName": "Someone Else"});
    assert_eq!(put(name).await, "RECIPIENT_UPDATE_FAILED");
    assert_eq!(
        put(json!({"recipientId": "1", "note": "n"})).await,
        Value::Null
    );
    assert_eq!(s.look(&visitor).await.body["step"], "guest_identity");
    // A new code ends the visit, and then the guest can be corrected.
    assert_eq!(
        put(json!({"recipientId": "1", "accessCode": "1"})).await,
        Value::Null
    );
    assert_eq!(s.look(&visitor).await.error(), "session_over");
    let name = json!({"recipientId": "1", "signerName": "Someone Else"});
    assert_eq!(put(name).await, Value::Null);
}
