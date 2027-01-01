mod common;
use axum::http::Method;
use common::{
    Answer, Browser, Signing, URL,
    rest::{on_both_databases, on_postgres},
    signer, signing_with,
};
use serde_json::{Value, json};
use signxline_api::entry::phone::{SEND, run};
use signxline_core::EnvelopeId;
use signxline_oauth::{Clock, random};
use signxline_sms::{Number, Outcome, Refusal, Texter};
use signxline_store::{DownloadLink, DownloadTarget, Job};
use std::sync::{Arc, Mutex};
use time::Duration;
use tokio::sync::Barrier;
use uuid::Uuid;

on_both_databases! {
 abandoned_send, decline_proof, every_route_before_the_proof,five_wrong_from_two_sessions,a_used_code_is_used,
 limits_of_sending,replaced_code_isnt_sent,downloads_ask_too,older_sms,older_phone,expired_code,replacement_survives,failed_send,cleanup_first,late_code,
 changed_check,provider_refused,provider_gone,access_first,simultaneous_requests,
}

#[derive(Default)]
struct Provider {
    wait: Mutex<Option<Arc<Barrier>>>,
    sent: Mutex<Vec<String>>,
    answer: Mutex<Option<Outcome>>,
}
impl Provider {
    fn take(&self) -> String {
        let code = self.sent.lock().unwrap().pop().unwrap();
        assert_eq!(code.len(), 6);
        assert!(code.bytes().all(|b| b.is_ascii_digit()));
        code
    }
}
#[async_trait::async_trait]
impl Texter for Provider {
    async fn text(&self, id: Uuid, n: &Number, body: &str, _: Option<&str>) -> Outcome {
        let code = body
            .split_whitespace()
            .nth(4)
            .unwrap()
            .trim_end_matches('.');
        self.call(id, n, code).await
    }
    async fn call(&self, _: Uuid, n: &Number, code: &str) -> Outcome {
        assert_eq!(n.e164(), "+14155550100");
        self.sent.lock().unwrap().push(code.into());
        let wait = self.wait.lock().unwrap().take();
        if let Some(b) = wait {
            b.wait().await;
            b.wait().await;
        }
        self.answer.lock().unwrap().take().unwrap_or(Outcome::Taken)
    }
    fn calls(&self) -> bool {
        true
    }
}

fn person() -> Value {
    let mut r = signer(1, 1);
    r["identityVerification"] = json!({"workflowId":"fd2a2133-6361-4af4-91bf-034000000001","inputOptions":[{"name":"phone_number_list","valueType":"PhoneNumberList","phoneNumberList":[{"countryCode":"1","number":"4155550100"},{"countryCode":"1","number":"4155550101"}]}]});
    r
}
struct Case {
    s: Signing,
    p: Arc<Provider>,
    id: EnvelopeId,
    b: Browser,
    token: String,
}
async fn setup(r: Value) -> Case {
    let p = Arc::new(Provider::default());
    let s = signing_with(URL, |api| {
        api.sms = Some(true);
        api.texter = Some(p.clone())
    })
    .await;
    let id = s.sent(vec![r]).await;
    let token = s.invitation().await;
    let b = s.enter("link", &token).await;
    Case { s, p, id, b, token }
}
async fn post(s: &Signing, b: &Browser, path: &str, body: Value) -> Answer {
    s.page(
        Method::POST,
        &format!("/signing/api/sessions/{}/{path}", b.id),
        Some(&b.cookie),
        Some(&body),
    )
    .await
}
async fn ask(s: &Signing, b: &Browser) -> Answer {
    post(s, b, "phone", json!({"index":0,"way":"text"})).await
}
async fn check(s: &Signing, b: &Browser, code: &str) -> Answer {
    post(s, b, "phone-code", json!({"code":code})).await
}
async fn jobs(s: &Signing) -> Vec<Job> {
    s.env
        .store
        .claim_jobs("proof", &[SEND], 30, std::time::Duration::from_secs(3600))
        .await
        .unwrap()
}
async fn job(s: &Signing) -> Job {
    let mut j = jobs(s).await;
    assert_eq!(j.len(), 1);
    j.remove(0)
}
async fn send(c: &Case, b: &Browser) -> String {
    let a = ask(&c.s, b).await;
    assert_eq!(a.body["step"], "phone_code", "{a:?}");
    let j = job(&c.s).await;
    assert_eq!(j.payload, b.id);
    run(&c.s.state.api, &j).await.unwrap();
    c.p.take()
}

// Drive every registered method, including a second method on the same path.
// Opening, state and the two phone requests are exercised separately.
async fn barred(s: &Signing, b: &Browser, download: bool) {
    let root = if download {
        "/signing/api/download"
    } else {
        "/signing/api/sessions/{id}"
    };
    let mut count = 0;
    for route in include_str!("../src/routes.rs").split(".route(").skip(1) {
        let mut parts = route.split('"');
        parts.next();
        let path = parts.next().unwrap();
        let Some(tail) = path.strip_prefix(root) else {
            continue;
        };
        let methods = parts.next().unwrap();
        let path = path
            .replace("{id}", &b.id)
            .replace("{image}", &Uuid::new_v4().to_string())
            .replace("{file}", "1")
            .replace("{doc}", "1")
            .replace("{page}", "1")
            .replace("{field}", "1");
        let mut found = false;
        for (key, method) in [
            ("get(", Method::GET),
            ("post(", Method::POST),
            ("put(", Method::PUT),
            ("delete(", Method::DELETE),
            ("patch(", Method::PATCH),
        ] {
            if !methods.contains(key) {
                continue;
            }
            found = true;
            if (tail.is_empty() && method == Method::GET)
                || (matches!(tail, "/phone" | "/phone-code" | "/open") && method == Method::POST)
            {
                continue;
            }
            let a = s
                .page(
                    method.clone(),
                    &path,
                    Some(&b.cookie),
                    Some(&json!({"code":"x"})),
                )
                .await;
            // Like the access code screen, the phone screens show the brand.
            // This account has no logo, so the route answers 404, not wrong_step.
            if tail == "/logo" && method == Method::GET {
                assert_eq!(a.status, 404);
                continue;
            }
            assert_eq!(a.error(), "wrong_step", "{method} {path} {a:?}");
            count += 1;
        }
        assert!(found, "uncovered {path}");
    }
    assert!(count >= if download { 2 } else { 15 });
}
async fn every_route_before_the_proof() {
    let c = setup(person()).await;
    let s = &c.s;
    let a = s.look(&c.b).await;
    assert_eq!(a.body["step"], "phone");
    assert_eq!(a.body["numbers"], json!(["••••00", "••••01"]));
    assert_eq!(a.body["calls"], true);
    assert!(a.body.get("envelope").is_none());
    assert!(jobs(s).await.is_empty());
    assert_eq!(
        post(
            s,
            &c.b,
            "phone",
            json!({"index":0,"way":"text","number":"4155550100"})
        )
        .await
        .status,
        400
    );
    assert_eq!(
        post(s, &c.b, "phone", json!({"index":2,"way":"text"}))
            .await
            .status,
        400
    );
    assert_eq!(check(s, &c.b, "000000").await.body["step"], "phone");
    barred(s, &c.b, false).await;
    ask(s, &c.b).await;
    let live = s.look(&c.b).await.body;
    assert_eq!(live["index"], 0);
    assert_eq!(live["way"], "text");
    barred(s, &c.b, false).await;
}
async fn a_used_code_is_used() {
    let c = setup(person()).await;
    let code = send(&c, &c.b).await;
    let other = c.s.enter("link", &c.token).await;
    assert_eq!(check(&c.s, &other, &code).await.body["step"], "phone");
    assert_eq!(check(&c.s, &c.b, &code).await.body["step"], "overview");
    assert_eq!(check(&c.s, &c.b, &code).await.status, 409);
    assert_eq!(c.s.count(c.id, "phone_code_accepted").await, 1);
    assert_eq!(c.s.count(c.id, "phone_code_sent").await, 1);
    let mut tx = c.s.env.store.begin().await.unwrap();
    assert!(
        tx.phone_code(c.b.id.parse().unwrap())
            .await
            .unwrap()
            .is_none()
    );
}
async fn five_wrong_from_two_sessions() {
    let c = setup(person()).await;
    let s = &c.s;
    let b = s.enter("link", &c.token).await;
    let first = send(&c, &c.b).await;
    for _ in 0..3 {
        assert_eq!(check(s, &c.b, "wrong").await.status, 403);
    }
    s.advance(Duration::seconds(30));
    send(&c, &b).await;
    let gate = Barrier::new(2);
    let attempt = async |v: &Browser| {
        gate.wait().await;
        check(s, v, "wrong").await
    };
    let _ = tokio::join!(attempt(&b), attempt(&c.b));
    assert_eq!(s.count(c.id, "phone_code_failed").await, 5);
    assert_eq!(s.count(c.id, "phone_locked").await, 1);
    let locked = check(s, &c.b, &first).await.body;
    assert_eq!(locked["step"], "locked");
    assert_eq!(locked["lockSeconds"], 900);
    assert!(locked["lockedUntil"].is_string());
    assert_eq!(locked, check(s, &b, "wrong").await.body);
    assert_eq!(locked, ask(s, &b).await.body);
    s.advance(Duration::minutes(15));
    for v in [&c.b, &b] {
        assert_eq!(s.look(v).await.body["step"], "phone");
    }
    let code = send(&c, &b).await;
    assert_eq!(check(s, &b, "wrong").await.status, 403);
    assert_eq!(check(s, &b, &code).await.body["step"], "overview");
}
async fn simultaneous_requests() {
    let c = setup(person()).await;
    let b = c.s.enter("link", &c.token).await;
    let gate = Barrier::new(2);
    let request = async |v: &Browser| {
        gate.wait().await;
        ask(&c.s, v).await
    };
    let (a, b) = tokio::join!(request(&c.b), request(&b));
    assert_ne!(a.body["step"], b.body["step"]);
    job(&c.s).await;
}
async fn limits_of_sending() {
    let c = setup(person()).await;
    let s = &c.s;
    let other = s.enter("link", &c.token).await;
    for batch in 0..4 {
        for i in 0..5 {
            let a = ask(s, &c.b).await;
            assert!(a.body["retryAt"].is_string());
            if batch == 0 && i == 0 {
                assert_eq!(a.body["retrySeconds"], 30);
            }
            job(s).await;
            s.advance(Duration::seconds(29));
            if batch == 0 && i == 0 {
                assert_eq!(ask(s, &other).await.body["step"], "phone");
            }
            ask(s, &c.b).await;
            assert!(jobs(s).await.is_empty());
            s.advance(Duration::seconds(1));
        }
        s.advance(Duration::seconds(749));
        ask(s, &c.b).await;
        assert!(jobs(s).await.is_empty());
        s.advance(Duration::seconds(1));
    }
    s.advance(Duration::hours(23) - Duration::seconds(1));
    let b = s.enter("link", &c.token).await;
    ask(s, &b).await;
    assert!(jobs(s).await.is_empty());
    s.advance(Duration::seconds(1));
    send(&c, &b).await;
}
async fn replaced_code_isnt_sent() {
    let c = setup(person()).await;
    ask(&c.s, &c.b).await;
    let old = job(&c.s).await;
    c.s.advance(Duration::seconds(30));
    ask(&c.s, &c.b).await;
    run(&c.s.state.api, &old).await.unwrap();
    assert!(c.p.sent.lock().unwrap().is_empty());
    let new = job(&c.s).await;
    *c.p.answer.lock().unwrap() = Some(Outcome::InDoubt);
    for _ in 0..2 {
        run(&c.s.state.api, &new).await.unwrap();
    }
    let code = c.p.take();
    assert!(c.p.sent.lock().unwrap().is_empty());
    assert_eq!(check(&c.s, &c.b, &code).await.body["step"], "overview");
}
async fn late_code() {
    let c = setup(person()).await;
    let code = send(&c, &c.b).await;
    c.s.advance(Duration::minutes(10));
    assert_eq!(check(&c.s, &c.b, &code).await.body["step"], "phone");
    ask(&c.s, &c.b).await;
    let j = job(&c.s).await;
    c.s.advance(Duration::minutes(10));
    run(&c.s.state.api, &j).await.unwrap();
    assert!(c.p.sent.lock().unwrap().is_empty());
}
async fn changed_check() {
    let c = setup(person()).await;
    let code = send(&c, &c.b).await;
    check(&c.s, &c.b, &code).await;
    let b = c.s.enter("link", &c.token).await;
    c.s.advance(Duration::seconds(30));
    ask(&c.s, &b).await;
    let j = job(&c.s).await;
    let mut r = person();
    r["identityVerification"]["inputOptions"][0]["phoneNumberList"][0]["number"] =
        json!("4155550102");
    c.s.change(c.id, r).await;
    assert_eq!(c.s.look(&c.b).await.status, 401);
    assert_eq!(c.s.look(&b).await.status, 401);
    run(&c.s.state.api, &j).await.unwrap();
    assert!(c.p.sent.lock().unwrap().is_empty());
}
async fn status(c: &Case) -> Value {
    let path = format!("/envelopes/{}/recipients", c.id);
    c.s.rest(Method::GET, &path, &Value::Null).await["signers"][0]["recipientAuthenticationStatus"]
        .clone()
}

async fn decline_proof() {
    let c = setup(person()).await;
    let code = send(&c, &c.b).await;
    check(&c.s, &c.b, &code).await;
    assert!(c.s.recipients(c.id).await[0].final_proof.is_none());
    let audit =
        c.s.rest(
            Method::GET,
            &format!("/envelopes/{}/audit_events", c.id),
            &Value::Null,
        )
        .await
        .to_string();
    assert!(audit.contains("Phone code accepted") && audit.contains("••••00"));
    assert!(!audit.contains("4155550100"));
    post(&c.s, &c.b, "decline", json!({"reason":"No"})).await;
    let proof = c.s.recipients(c.id).await.remove(0).final_proof.unwrap();
    assert_eq!(proof["number"], "••••00");
    assert_eq!(proof["way"], "text");
    assert_eq!(
        proof["eventTimestamp"],
        status(&c).await["identityVerificationResult"]["eventTimestamp"]
    );
}

async fn older_sms() {
    older_form(true).await;
}
async fn older_phone() {
    older_form(false).await;
}
async fn older_form(sms: bool) {
    let mut r = signer(1, 1);
    r["requireIdLookup"] = json!("true");
    r["idCheckConfigurationName"] = json!(if sms { "SMS Auth $" } else { "Phone Auth $" });
    r[if sms {
        "smsAuthentication"
    } else {
        "phoneAuthentication"
    }] = json!({"senderProvidedNumbers":["4155550100"]});
    let c = setup(r).await;
    assert!(status(&c).await.is_null());
    assert_eq!(c.s.look(&c.b).await.body["calls"], !sms);
    let call = post(&c.s, &c.b, "phone", json!({"index":0,"way":"call"})).await;
    let code = if sms {
        assert_eq!(call.status, 400);
        send(&c, &c.b).await
    } else {
        assert_eq!(call.body["step"], "phone_code");
        run(&c.s.state.api, &job(&c.s).await).await.unwrap();
        c.p.take()
    };
    let field = if sms {
        "smsAuthResult"
    } else {
        "phoneAuthResult"
    };
    check(&c.s, &c.b, "wrong").await;
    assert_eq!(status(&c).await[field]["status"], "Fail");
    assert_eq!(check(&c.s, &c.b, &code).await.body["step"], "overview");
    let result = status(&c).await;
    assert_eq!(result[field]["status"], "Pass");
    assert!(result[field]["eventTimestamp"].is_string());
}
async fn provider_refused() {
    let c = setup(person()).await;
    *c.p.answer.lock().unwrap() = Some(Outcome::Refused {
        why: Refusal::Other,
        code: Some("4155550100".into()),
    });
    let code = send(&c, &c.b).await;
    let page = c.s.look(&c.b).await.body;
    assert_eq!(page["step"], "phone");
    assert_eq!(page["refused"], true);
    assert_eq!(check(&c.s, &c.b, &code).await.body["step"], "phone");
    assert_eq!(c.s.count(c.id, "phone_code_refused").await, 1);
}
async fn provider_gone() {
    let c = setup(person()).await;
    let code = send(&c, &c.b).await;
    check(&c.s, &c.b, &code).await;
    let b = c.s.enter("link", &c.token).await;
    let mut s = c.s;
    s.http = axum::Router::new();
    s.env.app = axum::Router::new();
    let config = Arc::into_inner(s.state).unwrap().config;
    let api = Arc::get_mut(&mut s.env.api).unwrap();
    api.sms = None;
    api.texter = None;
    s.state = Arc::new(signxline_signing::SigningState {
        api: s.env.api.clone(),
        config,
    });
    s.http = signxline_signing::router(s.state.clone());
    assert_eq!(s.look(&c.b).await.body["step"], "overview");
    let page = s.look(&b).await.body;
    assert_eq!(page["unavailable"], true);
    assert!(
        page["senderName"]
            .as_str()
            .is_some_and(|name| !name.is_empty())
    );
    assert!(page.get("sender").is_none());
    assert_eq!(ask(&s, &b).await.body["unavailable"], true);
    assert!(jobs(&s).await.is_empty());
}
async fn access_first() {
    let mut r = person();
    r["accessCode"] = json!("right");
    let c = setup(r).await;
    assert_eq!(c.s.look(&c.b).await.body["step"], "access_code");
    assert_eq!(ask(&c.s, &c.b).await.status, 409);
    assert_eq!(check(&c.s, &c.b, "000000").await.status, 409);
    c.s.code(&c.b, "wrong").await;
    assert_eq!(status(&c).await["accessCodeResult"]["status"], "Fail");
    assert_eq!(c.s.code(&c.b, "right").await.body["step"], "phone");
    let code = send(&c, &c.b).await;
    check(&c.s, &c.b, "wrong").await;
    assert_eq!(
        status(&c).await["identityVerificationResult"]["status"],
        "Fail"
    );
    check(&c.s, &c.b, &code).await;
    let results = status(&c).await;
    for name in ["accessCodeResult", "identityVerificationResult"] {
        assert_eq!(results[name]["status"], "Pass");
        assert!(results[name]["eventTimestamp"].is_string());
    }
}
async fn downloads_ask_too() {
    let mut r = person();
    r["accessCode"] = json!("right");
    r["tabs"] = json!({"textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10","required":"false"}]});
    let c = setup(r).await;
    let s = &c.s;
    let envelope = c.id;
    let b = &c.b;
    s.code(b, "right").await;
    let code = send(&c, b).await;
    assert_eq!(check(s, b, &code).await.body["step"], "overview");
    let path = |p: &str| format!("/signing/api/sessions/{}/{p}", b.id);
    s.page(
        Method::POST,
        &path("continue"),
        Some(&b.cookie),
        Some(&json!({})),
    )
    .await;
    let content = s
        .page(Method::GET, &path("content"), Some(&b.cookie), None)
        .await;
    let done = s
        .page(
            Method::POST,
            &path("finish"),
            Some(&b.cookie),
            Some(&json!({"revision":content.body["revision"],"values":{}})),
        )
        .await;
    assert_eq!(done.body["step"], "done", "{done:?}");
    assert_eq!(done.body["ownCopy"], true);
    let proof = s.recipients(envelope).await.remove(0).final_proof.unwrap();
    assert_eq!(proof["way"], "text");
    assert_eq!(proof["number"], "••••00");
    assert!(proof["eventTimestamp"].is_string());
    assert_eq!(proof["accessCode"], true);
    let own = done.cookie();
    let file = async |cookie: &str, n: &str| {
        s.page(
            Method::GET,
            &format!("/signing/api/download/files/{n}"),
            Some(cookie),
            None,
        )
        .await
    };
    assert_eq!(file(&own, "combined").await.status, 409);
    assert_eq!(file(&own, "1").await.status, 409);
    let r = &s.recipients(envelope).await[0];
    let now = s.env.clock.now();
    let mut tx = s.state.api.store.begin().await.unwrap();
    // Stand in for the completion job. Use the fixture PDF for each sealed blob.
    let a = s.env.a.id;
    let v = s.env.admin_viewer();
    let mut e = tx
        .get_envelope(a, envelope, &v, signxline_store::EnvelopeKind::Envelope)
        .await
        .unwrap()
        .unwrap();
    e.status = signxline_core::envelope::EnvelopeStatus::Completed;
    e.completed_at = Some(now);
    assert!(
        tx.update_envelope_if_version(a, &v, &e, e.version)
            .await
            .unwrap()
    );
    let d = tx
        .documents(a, &v, envelope, signxline_store::EnvelopeKind::Envelope)
        .await
        .unwrap()
        .remove(0);
    let m = tx.get_blob_meta(a, d.blob_id).await.unwrap().unwrap();
    use signxline_store::{SealedFile, SealedKind::*};
    let files = [(Document, 1), (CombinedCertificate, 0)].map(|(kind, document)| SealedFile {
        kind,
        document,
        envelope,
        blob: m.id,
        sha256: m.sha256,
        size: m.size,
    });
    tx.insert_sealed_files(&files).await.unwrap();
    let sender = tx.get_user(e.sender_user_id).await.unwrap().unwrap();
    tx.insert_download_link(&DownloadLink {
        hash: random::hash("sender"),
        envelope,
        target: DownloadTarget::Sender {
            user: sender.id,
            address: sender.email.clone(),
        },
        created_at: now,
        expires_at: now + Duration::days(90),
    })
    .await
    .unwrap();
    tx.insert_download_link(&DownloadLink {
        hash: random::hash("token"),
        envelope,
        target: DownloadTarget::Recipient {
            guid: r.recipient_id_guid,
            version: r.link_version,
        },
        created_at: now,
        expires_at: now + Duration::days(90),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let open = async || {
        s.page(
            Method::POST,
            "/signing/api/download/open",
            None,
            Some(&json!({"token":"token"})),
        )
        .await
    };

    assert_eq!(file(&own, "own-copy").await.status, 200);
    let sender = s
        .page(
            Method::POST,
            "/signing/api/download/open",
            None,
            Some(&json!({"token":"sender"})),
        )
        .await;
    assert_eq!(sender.body["step"], "ready");
    assert_eq!(file(&sender.cookie(), "1").await.status, 200);
    let opened = open().await;
    assert_eq!(opened.body["step"], "access_code");
    let cookie = opened.cookie();
    let marker = opened.headers["x-download-session"]
        .to_str()
        .unwrap()
        .to_owned();
    let resume = async |id: &str| {
        s.request(
            axum::http::Request::get("/signing/api/download")
                .header("host", common::HOST)
                .header("cookie", &cookie)
                .header("x-download-session", id)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
    };
    assert_eq!(resume("another").await.status, 401);
    let request = async |path: &str, body: Value| {
        s.page(
            Method::POST,
            &format!("/signing/api/download/{path}"),
            Some(&cookie),
            Some(&body),
        )
        .await
    };
    let choice = json!({"index":0,"way":"text"});
    assert_eq!(request("phone", choice.clone()).await.status, 409);
    assert_eq!(file(&cookie, "1").await.status, 409);
    let page = request("code", json!({"code":"right"})).await;
    assert_eq!(page.body["step"], "phone");
    assert!(page.body.get("documents").is_none());
    assert_eq!(request("phone", choice.clone()).await.body["step"], "phone");
    assert!(jobs(s).await.is_empty());
    let b = Browser {
        id: String::new(),
        cookie: cookie.clone(),
        opened,
    };
    barred(s, &b, true).await;
    s.advance(Duration::seconds(30));
    assert_eq!(request("phone", choice).await.body["step"], "phone_code");
    let page = s
        .page(Method::GET, "/signing/api/download", Some(&cookie), None)
        .await;
    assert_eq!(page.body["step"], "phone_code");
    assert_eq!(resume(&marker).await.body, page.body);
    assert!(page.body.get("documents").is_none());
    barred(s, &b, true).await;
    run(&s.state.api, &job(s).await).await.unwrap();
    assert_eq!(
        request("phone-code", json!({"code":"wrong"})).await.status,
        403
    );
    let ready = request("phone-code", json!({"code":c.p.take()})).await;
    assert_eq!(ready.body["step"], "ready", "{ready:?}");
    assert_eq!(file(&cookie, "1").await.status, 200);
    s.advance(Duration::minutes(20));
    assert_eq!(file(&own, "own-copy").await.status, 401);
    assert_eq!(file(&cookie, "1").await.status, 401);
}

async fn abandoned_send() {
    for used in [false, true] {
        common::rest::apart(recover_send(Recovery::Retry { used })).await;
    }
}

async fn failed_send() {
    recover_send(Recovery::Failed).await;
}
async fn cleanup_first() {
    recover_send(Recovery::Cleanup).await;
}
async fn cleanup(c: &Case, retained: bool) {
    let mut tx = c.s.env.store.begin().await.unwrap();
    tx.delete_expired_signing(c.s.env.clock.now() + Duration::days(365))
        .await
        .unwrap();
    assert_eq!(
        tx.phone_place(c.b.id.parse().unwrap())
            .await
            .unwrap()
            .is_some(),
        retained
    );
    tx.commit().await.unwrap();
}
enum Recovery {
    Retry { used: bool },
    Failed,
    Cleanup,
}

async fn recover_send(recovery: Recovery) {
    let c = setup(person()).await;
    ask(&c.s, &c.b).await;
    let j = job(&c.s).await;
    let b = Arc::new(Barrier::new(2));
    *c.p.wait.lock().unwrap() = Some(b.clone());
    let api = &c.s.state.api;
    let retry = async {
        b.wait().await;
        let code = c.p.take();
        if matches!(recovery, Recovery::Retry { used: true }) {
            assert_eq!(check(&c.s, &c.b, &code).await.body["step"], "overview");
        }
        if matches!(recovery, Recovery::Cleanup) {
            cleanup(&c, true).await;
        }
        if matches!(recovery, Recovery::Failed) {
            api.store
                .fail_job(j.id, j.lease.as_ref().unwrap(), "lost", true)
                .await
                .unwrap();
            signxline_signing::deliver::settle_failed(&c.s.state, c.s.env.clock.now())
                .await
                .unwrap();
        } else {
            run(api, &j).await.unwrap();
        }
        if matches!(recovery, Recovery::Cleanup) {
            cleanup(&c, false).await;
        }
        let trail = c.s.trail(c.id).await;
        let event = trail
            .iter()
            .find(|r| r.action == "phone_code_sent")
            .unwrap();
        assert_eq!(event.details["uncertain"], "true");
        assert_eq!(event.details["way"], "text");
        assert_eq!(event.details["number"], "••••00");
        b.wait().await;
    };
    let (result, ()) = tokio::join!(run(api, &j), retry);
    result.unwrap();
    assert_eq!(c.s.count(c.id, "phone_code_sent").await, 1);
    assert!(c.p.sent.lock().unwrap().is_empty());
}

async fn expired_code() {
    expiry(false).await;
}
async fn replacement_survives() {
    expiry(true).await;
}
async fn expiry(replace: bool) {
    let c = setup(person()).await;
    ask(&c.s, &c.b).await;
    let mut j = job(&c.s).await;
    run(&c.s.state.api, &j).await.unwrap();
    j.kind = signxline_api::entry::phone::EXPIRE.into();
    c.s.advance(Duration::seconds(30));
    if replace {
        send(&c, &c.b).await;
    }
    c.s.advance(Duration::seconds(570));
    run(&c.s.state.api, &j).await.unwrap();
    let mut tx = c.s.env.store.begin().await.unwrap();
    assert_eq!(
        tx.phone_code(c.b.id.parse().unwrap())
            .await
            .unwrap()
            .is_some(),
        replace
    );
}
