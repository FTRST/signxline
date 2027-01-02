mod common;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request};
use common::{
    Signing, URL,
    rest::{on_both_databases, on_postgres},
    signer, signing_with,
};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use signxline_oauth::Clock;
use signxline_sms::{BadReport, Notice, Number, Outcome, Refusal, Report, Texter};
use std::sync::{Arc, Mutex};
use time::Duration;
use tokio::sync::Barrier;
use uuid::Uuid;

on_both_databases! {
 additional_in_flight, legacy_delivery, each_message_by_its_way,second_reminder_by_mail,fifty_and_no_more,number_changed_on_the_way,
 opted_out_is_told,both_ways_at_once,no_provider_any_more,name_with_line_breaks,
 refused_after_removal, skipped_reminder, doubtful, busy_reminder, changed_additional, declined, completion, refused,
 reported, reported_before_the_answer, whatsapp, whatsapp_refused,
}

#[derive(Default)]
struct Provider {
    messages: Mutex<Vec<(Uuid, String, String)>>,
    answer: Mutex<Option<Outcome>>,
    wait: Mutex<Option<Arc<Barrier>>>,
}
impl Provider {
    fn pause(&self) -> Arc<Barrier> {
        let barrier = Arc::new(Barrier::new(2));
        *self.wait.lock().unwrap() = Some(barrier.clone());
        barrier
    }
    fn take(&self) -> Vec<String> {
        self.messages
            .lock()
            .unwrap()
            .drain(..)
            .map(|(_, _, body)| body)
            .collect()
    }
    fn answer(&self, result: Outcome) {
        *self.answer.lock().unwrap() = Some(result);
    }
}
#[async_trait::async_trait]
impl Texter for Provider {
    async fn text(&self, id: Uuid, to: &Number, body: &str, _: Option<&str>) -> Outcome {
        self.messages
            .lock()
            .unwrap()
            .push((id, to.e164().into(), body.into()));
        let wait = self.wait.lock().unwrap().take();
        if let Some(b) = wait {
            b.wait().await;
            b.wait().await;
        }
        self.answer.lock().unwrap().take().unwrap_or(Outcome::Taken)
    }
    async fn call(&self, _: Uuid, _: &Number, _: &str) -> Outcome {
        panic!("unexpected call")
    }
    async fn whatsapp(
        &self,
        id: Uuid,
        to: &Number,
        name: &str,
        notice: &Notice<'_>,
        _: Option<&str>,
    ) -> Outcome {
        let body = format!(
            "whatsapp {} {name} {}",
            notice.template(),
            notice.link().unwrap_or("-")
        );
        self.text(id, to, &body, None).await
    }
    fn has_whatsapp(&self) -> bool {
        true
    }
    fn calls(&self) -> bool {
        false
    }
    fn report(&self, url: &str, _: &HeaderMap, body: &[u8]) -> Result<Report, BadReport> {
        assert!(url.starts_with("https://sign.example/signing/texts/"));
        let why = match body {
            b"late" => return Ok(Report::Other),
            b"bad" => return Err(BadReport::Malformed),
            b"gone" => Refusal::NoSuchNumber,
            b"stop" => Refusal::OptedOut,
            _ => return Err(BadReport::Denied),
        };
        Ok(Report::Undelivered {
            why,
            code: Some("30005".into()),
        })
    }
}
async fn report(s: &Signing, id: &str, body: &'static str) -> u16 {
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/signing/texts/{id}"))
        .header("host", "sign.example")
        .body(Body::from(body))
        .unwrap();
    s.request(request).await.status.as_u16()
}
/// The text that failed is told once, whatever else comes about it.
async fn reported() {
    let (s, p) = setup().await;
    let e = s.sent(vec![both(1)]).await;
    assert_eq!(s.mails().await.len(), 1);
    let id = p.messages.lock().unwrap()[0].0.to_string();
    for (body, status) in [("late", 204), ("bad", 400), ("forged", 403)] {
        assert_eq!(report(&s, &id, body).await, status);
    }
    assert_eq!(report(&s, "none", "gone").await, 404);
    let other = Uuid::new_v4().to_string();
    assert_eq!(report(&s, &other, "gone").await, 204);
    assert_eq!(s.count(e, "text_undelivered").await, 0);
    assert!(s.mails().await.is_empty());

    assert_eq!(report(&s, &id, "stop").await, 204);
    assert_eq!(report(&s, &id, "gone").await, 204);
    assert_eq!(s.count(e, "text_undelivered").await, 1);
    let trail = s.trail(e).await;
    let event = trail
        .iter()
        .find(|r| r.action == "text_undelivered")
        .unwrap();
    assert_eq!(event.details["provider_code"], "30005");
    assert_eq!(event.details["recipient_id"], "1");
    let mails = s.mails().await;
    assert_eq!(mails.len(), 1);
    assert!(mails[0].subject.contains("Phone message not delivered"));
    let path = format!("/envelopes/{e}/recipients");
    let r = s.rest(Method::GET, &path, &json!({})).await;
    assert_eq!(
        r["signers"][0]["additionalNotifications"][0]["secondaryDeliveryStatus"],
        "optedout"
    );
    // One that was refused at once was told already.
    p.take();
    resend(&s, e).await;
    p.answer(Outcome::Refused {
        why: Refusal::Other,
        code: None,
    });
    let jobs = s.jobs().await;
    s.mails().await;
    s.mails().await;
    for job in jobs {
        let id = job.payload["mail"].as_str().unwrap();
        assert_eq!(report(&s, id, "gone").await, 204);
    }
    assert!(s.mails().await.is_empty());
    assert_eq!(s.count(e, "text_undelivered").await, 1);
}
async fn reported_before_the_answer() {
    let (s, p) = setup().await;
    let e = s.sent(vec![both(1)]).await;
    let mut text = None;
    for job in s.jobs().await {
        let id = job.payload["mail"].as_str().unwrap().parse().unwrap();
        let mut tx = s.env.store.begin().await.unwrap();
        let mail = tx.mail(id).await.unwrap().unwrap();
        tx.rollback().await.unwrap();
        if mail.channel == signxline_store::Channel::Sms {
            text = Some(job)
        }
    }
    let job = text.unwrap();
    let barrier = p.pause();
    let early = async {
        barrier.wait().await;
        let id = job.payload["mail"].as_str().unwrap();
        assert_eq!(report(&s, id, "stop").await, 204);
        assert_eq!(report(&s, id, "stop").await, 204);
        barrier.wait().await;
    };
    let (done, ()) = tokio::join!(s.deliver(&job), early);
    done.unwrap();
    assert_eq!(s.count(e, "text_undelivered").await, 1);
    assert_eq!(s.count(e, "mail_sent").await, 1);
    let path = format!("/envelopes/{e}/recipients");
    let r = s.rest(Method::GET, &path, &json!({})).await;
    assert_eq!(
        r["signers"][0]["additionalNotifications"][0]["secondaryDeliveryStatus"],
        "optedout"
    );
    assert_eq!(p.take().len(), 1);
}
async fn setup() -> (Signing, Arc<Provider>) {
    let p = Arc::new(Provider::default());
    let s = signing_with(URL, |api| {
        api.sms = Some(false);
        api.whatsapp = true;
        api.texter = Some(p.clone());
    })
    .await;
    (s, p)
}
fn number(n: u32) -> Value {
    json!({"countryCode":"1","number":format!("41555501{n:02}")})
}
fn sms(id: u32) -> Value {
    json!({"recipientId":id.to_string(),"name":format!("Signer {id}"),"deliveryMethod":"SMS","phoneNumber":number(1)})
}
fn both(id: u32) -> Value {
    let mut r = signer(id, 1);
    r["deliveryMethod"] = json!("email");
    r["additionalNotifications"] =
        json!([{"secondaryDeliveryMethod":"SMS","phoneNumber":number(1)}]);
    r
}
async fn resend(s: &Signing, id: EnvelopeId) {
    s.rest(
        Method::PUT,
        &format!("/envelopes/{id}?resend_envelope=true"),
        &json!({}),
    )
    .await;
}
async fn plan(s: &Signing, id: EnvelopeId) {
    let policy = json!({
        "reminders":{"reminderEnabled":true,"reminderDelay":1,"reminderFrequency":1},
        "expirations":{"expireEnabled":true,"expireAfter":5,"expireWarn":1}
    });
    s.rest(
        Method::PUT,
        &format!("/envelopes/{id}/notification"),
        &policy,
    )
    .await;
}
async fn day(s: &mut Signing, n: i64) {
    s.advance(Duration::days(n));
    s.renew().await;
    let mut tx = s.env.store.begin().await.unwrap();
    let due = tx
        .scan_due(
            (s.env.clock.now().unix_timestamp_nanos() / 1_000_000) as i64,
            None,
            20,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    for row in due {
        signxline_api::timers::run_due(&s.state.api, &row)
            .await
            .unwrap();
    }
}
fn token(body: &str) -> &str {
    body.split_once("/s/")
        .unwrap()
        .1
        .split_whitespace()
        .next()
        .unwrap()
}
async fn both_ways_at_once() {
    let (s, p) = setup().await;
    let e = s.sent(vec![both(1), sms(2)]).await;
    let mails = s.mails().await;
    assert_eq!(mails.len(), 1);
    let texts = p.take();
    assert_eq!(texts.len(), 2);
    assert_ne!(token(&texts[0]), token(&texts[1]));
    for body in texts {
        assert!(!body.contains("lease"));
        assert_ne!(token(&body), common::token_in(&mails[0]));
        s.enter("link", token(&body)).await;
    }
    assert_eq!(s.count(e, "mail_sent").await, 3);
}
async fn each_message_by_its_way() {
    let (mut s, p) = setup().await;
    let e = s.sent(vec![sms(1), both(2)]).await;
    plan(&s, e).await;
    for (days, word) in [(0, "sent you"), (1, "Reminder"), (3, "deadline")] {
        if days > 0 {
            day(&mut s, days).await;
        }
        assert_eq!(s.mails().await.len(), 1);
        let texts = p.take();
        assert_eq!(texts.len(), 2);
        assert!(texts.iter().all(|t| t.contains(word) && t.contains("/s/")));
    }
    s.void(e).await;
    assert_eq!(s.mails().await.len(), 1);
    let texts = p.take();
    assert_eq!(texts.len(), 2);
    assert!(texts.iter().all(|t| t.contains("cancelled")));
}
async fn second_reminder_by_mail() {
    let (mut s, p) = setup().await;
    let mut r = sms(1);
    r["email"] = json!("one@example.org");
    let e = s.sent(vec![r, sms(2), both(3)]).await;
    plan(&s, e).await;
    assert_eq!(s.mails().await.len(), 1);
    assert_eq!(p.take().len(), 3);
    day(&mut s, 1).await;
    assert_eq!(s.mails().await.len(), 1);
    assert_eq!(p.take().len(), 3);
    resend(&s, e).await;
    assert_eq!(s.mails().await.len(), 1);
    assert_eq!(p.take().len(), 3);
    day(&mut s, 1).await;
    assert_eq!(s.mails().await.len(), 2);
    assert!(p.take().is_empty());
    s.change(
        e,
        json!({"recipientId":"2","deliveryMethod":"SMS","phoneNumber":number(2)}),
    )
    .await;
    s.mails().await;
    assert_eq!(p.take().len(), 1);
    day(&mut s, 1).await;
    assert_eq!(s.mails().await.len(), 2);
    assert_eq!(p.take().len(), 1);
}
async fn busy_reminder() {
    let (mut s, p) = setup().await;
    let e = s.sent(vec![sms(1)]).await;
    plan(&s, e).await;
    s.mails().await;
    day(&mut s, 1).await;
    p.answer(Outcome::Busy);
    assert!(s.deliver(&s.jobs().await[0]).await.is_err());
    day(&mut s, 1).await;
    p.answer(Outcome::InDoubt);
    s.mails().await;
    assert_eq!(p.take().len(), 3);
    day(&mut s, 1).await;
    s.mails().await;
    assert!(p.take().is_empty());
}
async fn fifty_and_no_more() {
    let (s, p) = setup().await;
    let e = s.sent(vec![sms(1)]).await;
    let first = s.jobs().await.remove(0);
    p.answer(Outcome::Busy);
    assert!(s.deliver(&first).await.is_err());
    p.take();
    s.deliver(&first).await.unwrap();
    for _ in 1..49 {
        resend(&s, e).await;
        s.mails().await;
    }
    assert_eq!(p.take().len(), 49);
    resend(&s, e).await;
    resend(&s, e).await;
    resend(&s, e).await;
    let jobs = s.jobs().await;
    assert_eq!(jobs.len(), 3);
    p.answer(Outcome::Busy);
    let barrier = p.pause();
    let other = async {
        barrier.wait().await;
        assert!(s.deliver(&jobs[1]).await.is_err());
        let waiting = s.env.store.get_job(jobs[1].id).await.unwrap().unwrap();
        assert_eq!(waiting.attempts, 0);
        assert!(s.deliver(&jobs[2]).await.is_err());

        barrier.wait().await;
    };
    let (done, ()) = tokio::join!(s.deliver(&jobs[0]), other);
    assert!(done.is_err());
    p.take();
    s.deliver(&jobs[1]).await.unwrap();
    assert_eq!(p.take().len(), 1);
    resend(&s, e).await;
    s.mails().await;
    assert!(p.take().is_empty());
    s.change(e, both(1)).await;
    s.deliver(&jobs[2]).await.unwrap();
    assert_eq!(s.mails().await.len(), 1);
    assert!(p.take().is_empty());
    let r = s
        .rest(
            Method::GET,
            &format!("/envelopes/{e}/recipients"),
            &json!({}),
        )
        .await;
    assert_eq!(
        r["signers"][0]["additionalNotifications"][0]["secondaryDeliveryStatus"],
        "limitreached"
    );
    assert_eq!(s.count(e, "texts_stopped").await, 1);
}
async fn number_changed_on_the_way() {
    let (s, p) = setup().await;
    let e = s.sent(vec![sms(1)]).await;
    resend(&s, e).await;
    let jobs = s.jobs().await;
    let barrier = p.pause();
    let change = async {
        barrier.wait().await;
        s.change(
            e,
            json!({"recipientId":"1","deliveryMethod":"SMS","phoneNumber":number(2)}),
        )
        .await;
        barrier.wait().await;
    };
    let (done, ()) = tokio::join!(s.deliver(&jobs[0]), change);
    done.unwrap();
    s.deliver(&jobs[1]).await.unwrap();
    s.mails().await;
    {
        let messages = p.messages.lock().unwrap();
        assert_eq!(messages[0].0.to_string(), jobs[0].payload["mail"]);
        assert_eq!(messages[0].1, "+14155550101");
        assert_eq!(messages[1].1, "+14155550102");
    }
    let texts = p.take();
    assert_eq!(texts.len(), 2);
    assert_ne!(s.open("link", token(&texts[0])).await.status, 201);
    s.enter("link", token(&texts[1])).await;
}
async fn changed_additional() {
    let (s, p) = setup().await;
    let e = s.sent(vec![signer(1, 1)]).await;
    let link = s.invitation().await;
    s.change(e, both(1)).await;
    assert!(s.mails().await.is_empty());
    let text = p.take().remove(0);
    let old = s.enter("link", token(&text)).await;
    let email = s.enter("link", &link).await;
    resend(&s, e).await;
    s.change(e, json!({"recipientId":"1","additionalNotifications":[]}))
        .await;
    assert_eq!(s.mails().await.len(), 1);
    assert!(p.take().is_empty());
    // Restoring the same number must not revive a waiting text.
    s.change(e, both(1)).await;
    s.change(e, json!({"recipientId":"1","additionalNotifications":[]}))
        .await;
    s.change(e, both(1)).await;
    assert!(s.mails().await.is_empty());
    assert_eq!(p.take().len(), 1);
    assert_eq!(s.look(&old).await.status, 401);
    assert_ne!(s.open("link", token(&text)).await.status, 201);
    assert_eq!(s.look(&email).await.status, 200);
    s.enter("link", &link).await;
}
async fn opted_out_is_told() {
    let (s, p) = setup().await;
    let e = s.sent(vec![both(1)]).await;
    p.answer(Outcome::Refused {
        why: Refusal::OptedOut,
        code: Some("STOP-12".into()),
    });
    assert_eq!(s.mails().await.len(), 1);
    assert_eq!(s.mails().await.len(), 1);
    let r = s
        .rest(
            Method::GET,
            &format!("/envelopes/{e}/recipients"),
            &json!({}),
        )
        .await;
    assert_eq!(
        r["signers"][0]["additionalNotifications"][0]["secondaryDeliveryStatus"],
        "optedout"
    );
    assert_eq!(p.take().len(), 1);
    resend(&s, e).await;
    assert_eq!(s.mails().await.len(), 1);
    assert_eq!(p.take().len(), 1);
    let r = s
        .rest(
            Method::GET,
            &format!("/envelopes/{e}/recipients"),
            &json!({}),
        )
        .await;
    assert_ne!(
        r["signers"][0]["additionalNotifications"][0]["secondaryDeliveryStatus"],
        "optedout"
    );
    assert!(s.trail(e).await.iter().any(|r| {
        r.details
            .get("provider_code")
            .is_some_and(|v| v == "STOP12")
    }));
}
async fn refused() {
    let (s, p) = setup().await;
    let e = s.sent(vec![sms(1)]).await;
    for why in [Refusal::NoSuchNumber, Refusal::Other] {
        p.answer(Outcome::Refused {
            why,
            code: Some("+1 (415) 555-0101".into()),
        });
        let job = s.jobs().await.remove(0);
        s.deliver(&job).await.unwrap();
        s.deliver(&job).await.unwrap();
        assert_eq!(s.mails().await.len(), 1);
        resend(&s, e).await;
    }
    assert_eq!(p.take().len(), 2);
    assert_eq!(s.count(e, "mail_failed").await, 2);
    assert!(
        s.trail(e)
            .await
            .iter()
            .all(|event| !event.details.contains_key("provider_code"))
    );
}
async fn doubtful() {
    let (s, p) = setup().await;
    let e = s.sent(vec![sms(1)]).await;
    p.answer(Outcome::InDoubt);
    let job = s.jobs().await.remove(0);
    s.deliver(&job).await.unwrap();
    s.deliver(&job).await.unwrap();
    assert_eq!(p.take().len(), 1);
    assert_eq!(s.count(e, "mail_unconfirmed").await, 1);
    s.void(e).await;
    s.mails().await;
    assert_eq!(p.take().len(), 1);
}
async fn no_provider_any_more() {
    let s = signing_with(URL, |api| api.sms = Some(false)).await;
    let e = s.sent(vec![sms(1)]).await;
    assert!(s.mails().await.is_empty());
    assert_eq!(s.count(e, "mail_failed").await, 1);
    assert_eq!(s.mails().await.len(), 1);
    assert!(s.mails().await.is_empty());
}
async fn name_with_line_breaks() {
    let (s, p) = setup().await;
    s.sent(vec![sms(1)]).await;
    let mut account = s.env.a.clone();
    account.name = format!("A\r\nB\t{}", "c".repeat(60));
    let mut tx = s.env.store.begin().await.unwrap();
    tx.upsert_account(&account).await.unwrap();
    tx.commit().await.unwrap();
    s.mails().await;
    let body = p.take().remove(0);
    let safe = body.split_once(" sent you").unwrap().0;
    assert_eq!(safe.len(), 40);
    assert!(safe.starts_with("A B c"));
}
async fn declined() {
    let (s, p) = setup().await;
    s.sent(vec![sms(1), sms(2)]).await;
    s.mails().await;
    let b = s.enter("link", token(&p.take()[0])).await;
    s.page(
        Method::POST,
        &format!("/signing/api/sessions/{}/decline", b.id),
        Some(&b.cookie),
        Some(&json!({"reason":"no"})),
    )
    .await;
    assert_eq!(s.mails().await.len(), 1);
    assert!(p.take()[0].contains("declined"));
}
struct LocalSeal;
#[async_trait::async_trait]
impl signxline_api::complete::Sign for LocalSeal {
    async fn sign(
        &self,
        key: &signxline_seal::SealIdentity,
        b: &mut [u8],
        space: &signxline_seal::Space,
    ) -> Result<(), signxline_seal::SealError> {
        key.sealer(None)?.seal(b, space).await?;
        Ok(())
    }
}
async fn completion() {
    let (s, p) = setup().await;
    let mut r = both(1);
    r["tabs"] = json!({"textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10","required":"false"}]});
    let id = s.sent(vec![r]).await;
    s.mails().await;
    let b = s.enter("link", token(&p.take()[0])).await;
    let path = format!("/signing/api/sessions/{}", b.id);
    s.page(
        Method::POST,
        &format!("{path}/continue"),
        Some(&b.cookie),
        Some(&json!({})),
    )
    .await;
    let c = s
        .page(
            Method::GET,
            &format!("{path}/content"),
            Some(&b.cookie),
            None,
        )
        .await
        .body;
    s.page(
        Method::POST,
        &format!("{path}/finish"),
        Some(&b.cookie),
        Some(&json!({"revision":c["revision"],"values":{}})),
    )
    .await;
    let e = &s.env;
    let keys =
        signxline_seal::Keys::new(e.store.clone(), e.ring.clone(), e.clock.clone(), None, None);
    signxline_api::complete::complete(&e.api, id, &keys, &e.api.fonts, &LocalSeal)
        .await
        .unwrap();
    let mails = s.mails().await;
    assert_eq!(mails.len(), 2);
    let body = p.take().remove(0);
    let token = body.split_once("/signing/d/").unwrap().1;
    assert!(mails.iter().all(|m| !m.text.contains(token)));
    let open = s
        .page(
            Method::POST,
            "/signing/api/download/open",
            None,
            Some(&json!({"token":token})),
        )
        .await;
    assert!(open.status.is_success());
    s.set_first(id, |r| r.also = None).await;
    assert!(
        !s.page(
            Method::GET,
            "/signing/api/download",
            Some(&open.cookie()),
            None
        )
        .await
        .status
        .is_success()
    );
    assert!(
        !s.page(
            Method::POST,
            "/signing/api/download/open",
            None,
            Some(&json!({"token":token}))
        )
        .await
        .status
        .is_success()
    );
}

async fn refused_after_removal() {
    let (s, p) = setup().await;
    let mut later = signer(2, 2);
    later["clientUserId"] = json!("local");
    let e = s.sent(vec![sms(1), later]).await;
    let job = s.jobs().await.remove(0);
    let barrier = p.pause();
    p.answer(Outcome::Refused {
        why: Refusal::Other,
        code: Some("N7".into()),
    });
    let change = async {
        barrier.wait().await;
        s.rest(
            Method::DELETE,
            &format!("/envelopes/{e}/recipients/1"),
            &json!(null),
        )
        .await;
        barrier.wait().await;
    };
    let (done, ()) = tokio::join!(s.deliver(&job), change);
    done.unwrap();
    assert_eq!(s.mails().await.len(), 1);
    assert_eq!(s.count(e, "mail_failed").await, 1);
}
async fn skipped_reminder() {
    let (mut s, p) = setup().await;
    let e = s.sent(vec![sms(1)]).await;
    plan(&s, e).await;
    s.mails().await;
    p.take();
    day(&mut s, 1).await;
    let stale = s.jobs().await.remove(0);
    day(&mut s, 1).await;
    s.deliver(&stale).await.unwrap();
    assert!(p.take().is_empty());
    p.answer(Outcome::Refused {
        why: Refusal::Other,
        code: None,
    });
    s.mails().await;
    assert_eq!(p.take().len(), 1);
    assert_eq!(s.mails().await.len(), 1);
    let policy =
        json!({"reminders":{"reminderEnabled":true,"reminderDelay":3,"reminderFrequency":1}});
    s.rest(
        Method::PUT,
        &format!("/envelopes/{e}/notification"),
        &policy,
    )
    .await;
    day(&mut s, 1).await;
    s.mails().await;
    assert!(p.take().is_empty());
}

async fn legacy_delivery() {
    use common::rest::{BEFORE_SMS, POSTGRES};
    use signxline_oauth::random;
    use sqlx::Connection;
    let s = BEFORE_SMS
        .scope((), common::with_default_disclosure(URL, |_| {}))
        .await;
    let e = EnvelopeId::new();
    let mail = Uuid::new_v4();
    let session = Uuid::new_v4();
    let now = s.env.clock.now();
    macro_rules! seed {
        ($raw:expr, $now:expr, $end:expr) => {{
            let mut raw = $raw;
            sqlx::query("INSERT INTO envelope(id,account_id,sender_user_id,status,version,folder,created_at,sent_at,last_status_at,email_subject,email_blurb,current_routing_order,purge_state,transform_pdf_fields) VALUES ($1,$2,$3,'sent',1,'sentitems',$4,$4,$4,'Old mail','',1,'unpurged',FALSE)")
                .bind(e.to_string()).bind(s.env.a.id.to_string()).bind(s.env.admin_a.id.to_string()).bind($now).execute(&mut raw).await.unwrap();
            sqlx::query("INSERT INTO recipient(envelope_id,recipient_id,recipient_id_guid,kind,routing_order,name,email,status) VALUES ($1,1,'11111111-1111-4111-8111-111111111111','signer',1,'Jo','jo@example.org','sent')").bind(e.to_string()).execute(&mut raw).await.unwrap();
            sqlx::query("INSERT INTO signing_link(token_hash,recipient_guid,link_version,created_at,expires_at) VALUES ($1,'11111111-1111-4111-8111-111111111111',1,$2,$3)").bind(random::hash("old-link").to_vec()).bind($now).bind($end).execute(&mut raw).await.unwrap();
            sqlx::query("INSERT INTO signing_session(id,secret_hash,recipient_guid,auth_version,access_ok,read_only,created_at,last_seen_at) VALUES ($1,$2,'11111111-1111-4111-8111-111111111111',1,FALSE,FALSE,$3,$3)").bind(session.to_string()).bind(random::hash("old-secret").to_vec()).bind($now).execute(&mut raw).await.unwrap();
            sqlx::query("INSERT INTO email_outbox(id,recipient_guid,kind,status,address_hash) VALUES ($1,'11111111-1111-4111-8111-111111111111','invitation','queued',$2)").bind(mail.to_string()).bind(vec![7u8, 86, 72, 153, 127, 28, 42, 184, 201, 222, 227, 95, 51, 74, 212, 154, 133, 218, 172, 112, 155, 144, 229, 114, 86, 68, 124, 138, 2, 71, 5, 203]).execute(&mut raw).await.unwrap();
        }}
    }
    if let Ok(url) = POSTGRES.try_with(String::clone) {
        seed!(
            sqlx::PgConnection::connect(&url).await.unwrap(),
            now,
            now + Duration::days(1)
        );
    } else {
        let url = format!("sqlite://{}", s.env._dir.path().join("db.sqlite").display());
        seed!(
            sqlx::SqliteConnection::connect(&url).await.unwrap(),
            now.unix_timestamp() * 1000,
            (now.unix_timestamp() + 86400) * 1000
        );
    }
    let mut tx = s.env.store.begin().await.unwrap();
    tx.enqueue_job(signxline_store::NewJob {
        kind: signxline_store::DELIVER_MAIL_KIND.into(),
        payload: json!({"mail":mail}),
        ..Default::default()
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    s.env.store.migrate().await.unwrap();
    let old = s
        .page(
            Method::GET,
            &format!("/signing/api/sessions/{session}"),
            Some("__Secure-signxline_signing=old-secret"),
            None,
        )
        .await;
    assert_eq!(old.status, 200, "{}", old.body);
    s.enter("link", "old-link").await;
    let delivered = s.invitation().await;
    s.enter("link", &delivered).await;
}

async fn additional_in_flight() {
    let (s, p) = setup().await;
    let e = s.sent(vec![signer(1, 1)]).await;
    let email = s.invitation().await;
    s.change(e, both(1)).await;
    let job = s.jobs().await.remove(0);
    let barrier = p.pause();
    let change = async {
        barrier.wait().await;
        let mut next = both(1);
        next["additionalNotifications"][0]["phoneNumber"] = number(2);
        s.change(e, next).await;
        barrier.wait().await;
    };
    let (done, ()) = tokio::join!(s.deliver(&job), change);
    done.unwrap();
    let old = p.take().remove(0);
    assert_ne!(s.open("link", token(&old)).await.status, 201);
    s.enter("link", &email).await;
    assert!(s.mails().await.is_empty());
    s.enter("link", token(&p.take()[0])).await;
}

fn by_whatsapp(id: u32) -> Value {
    json!({"recipientId":id.to_string(),"name":format!("Signer {id}"),"deliveryMethod":"WhatsApp","phoneNumber":number(1)})
}
/// Each message by its template. The same number by text is another contact.
async fn whatsapp() {
    let (mut s, p) = setup().await;
    let e = s.sent(vec![by_whatsapp(1)]).await;
    plan(&s, e).await;
    let mut links = vec![];
    for (days, template) in [(0, "invitation"), (1, "reminder"), (3, "warning")] {
        if days > 0 {
            day(&mut s, days).await;
        }
        assert!(s.mails().await.is_empty());
        let sent = p.take();
        assert_eq!(sent.len(), 1);
        assert!(
            sent[0].starts_with(&format!("whatsapp {template} ")),
            "{sent:?}"
        );
        links.push(token(&sent[0]).to_owned());
    }
    s.enter("link", &links[2]).await;
    s.change(
        e,
        json!({"recipientId":"1","deliveryMethod":"SMS","phoneNumber":number(1)}),
    )
    .await;
    s.mails().await;
    let sent = p.take();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("/s/") && !sent[0].starts_with("whatsapp"));
    assert_ne!(s.open("link", &links[2]).await.status, 201);
    let ways: Vec<_> = s
        .trail(e)
        .await
        .into_iter()
        .filter(|r| r.action == "mail_sent")
        .map(|r| r.details["channel"].clone())
        .collect();
    assert_eq!(ways, ["whatsapp", "whatsapp", "whatsapp", "sms"]);
    s.change(e, by_whatsapp(1)).await;
    s.mails().await;
    p.take();
    s.void(e).await;
    s.mails().await;
    assert!(p.take()[0].starts_with("whatsapp voided "));
}
/// An opt-out from WhatsApp is none from texts.
async fn whatsapp_refused() {
    let (s, p) = setup().await;
    let mut r = signer(1, 1);
    r["additionalNotifications"] =
        json!([{"secondaryDeliveryMethod":"WhatsApp","phoneNumber":number(1)}]);
    p.answer(Outcome::Refused {
        why: Refusal::OptedOut,
        code: Some("63024".into()),
    });
    let e = s.sent(vec![r]).await;
    s.mails().await;
    let told = s.mails().await;
    assert!(
        told.iter()
            .any(|m| m.subject.contains("Phone message not delivered"))
    );
    let path = format!("/envelopes/{e}/recipients");
    let status = async || {
        let r = s.rest(Method::GET, &path, &json!({})).await;
        r["signers"][0]["additionalNotifications"][0]["secondaryDeliveryStatus"].clone()
    };
    assert_eq!(status().await, "optedout");
    let trail = s.trail(e).await;
    let failed = trail.iter().find(|r| r.action == "mail_failed").unwrap();
    assert_eq!(failed.details["channel"], "whatsapp");
    s.change(e, both(1)).await;
    assert!(status().await.is_null());
}
