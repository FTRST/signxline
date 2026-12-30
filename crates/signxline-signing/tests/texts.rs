mod common;
use axum::http::Method;
use common::{
    Signing, URL,
    rest::{on_both_databases, on_postgres},
    signer, signing_with,
};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use signxline_oauth::Clock;
use signxline_sms::{Number, Outcome, Refusal, Texter};
use std::sync::{Arc, Mutex};
use time::Duration;
use tokio::sync::Barrier;
use uuid::Uuid;

on_both_databases! {
 each_message_by_its_way,second_reminder_by_mail,fifty_and_no_more,number_changed_on_the_way,
 opted_out_is_told,both_ways_at_once,no_provider_any_more,name_with_line_breaks,
 refused_after_removal, skipped_reminder, doubtful, busy_reminder, changed_additional, declined, completion, refused,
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
    async fn text(&self, id: Uuid, to: &Number, body: &str) -> Outcome {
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
    fn calls(&self) -> bool {
        false
    }
}
async fn setup() -> (Signing, Arc<Provider>) {
    let p = Arc::new(Provider::default());
    let s = signing_with(URL, |api| {
        api.sms = Some(false);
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
    let jobs = s.jobs().await;
    assert_eq!(jobs.len(), 2);
    let barrier = p.pause();
    let other = async {
        barrier.wait().await;
        s.deliver(&jobs[1]).await.unwrap();
        barrier.wait().await;
    };
    let (done, ()) = tokio::join!(s.deliver(&jobs[0]), other);
    done.unwrap();
    resend(&s, e).await;
    s.mails().await;
    assert_eq!(p.take().len(), 1);
    s.change(e, both(1)).await;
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
    assert_eq!(p.take().len(), 1);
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
    s.enter("link", &link).await;
}
async fn opted_out_is_told() {
    let (s, p) = setup().await;
    let e = s.sent(vec![both(1), sms(2)]).await;
    p.answer(Outcome::Refused {
        why: Refusal::OptedOut,
        code: Some("STOP-12".into()),
    });
    assert_eq!(s.mails().await.len(), 1);
    assert_eq!(s.mails().await.len(), 1);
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
    assert_eq!(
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
