mod common;
use common::rest::{on_both_databases, on_postgres};
use common::{Signing, URL, signer, signing, signing_with, token_in};
use signxline_api::jobs::JobFailure;
use signxline_store::{
    Suspension,
    SuspensionLevel::{self, *},
};
on_both_databases! {session,outbox,report,texts,phone,in_person,expiry,sender_mail,}
async fn set(s: &Signing, level: Option<SuspensionLevel>) {
    let mut tx = s.env.store.begin().await.unwrap();
    let lock = tx.change_rights(s.env.a.id).await.unwrap();
    tx.set_suspension(
        &lock,
        level
            .map(|level| Suspension {
                level,
                reason: "private".into(),
                since: time::OffsetDateTime::UNIX_EPOCH,
            })
            .as_ref(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}
async fn session() {
    let s = signing().await;
    let id = s.sent(vec![signer(1, 1)]).await;
    let view = s.view(id, &[]).await;
    set(&s, Some(Sending)).await;
    let token = s.invitation().await;
    let b = s.enter("link", &token).await;
    assert!(s.look(&b).await.status.is_success());
    set(&s, Some(All)).await;
    assert_eq!(s.look(&b).await.error(), "unavailable");
    assert_eq!(s.open("link", &token).await.error(), "unavailable");
    assert_eq!(s.open("view", &view).await.error(), "unavailable");
    set(&s, None).await;
    assert!(s.look(&b).await.status.is_success());
    s.enter("view", &view).await;
}
async fn outbox() {
    let s = signing().await;
    s.sent(vec![signer(1, 1)]).await;
    let job = s.jobs().await.remove(0);
    set(&s, Some(All)).await;
    assert_eq!(
        s.work(&job).await,
        Err(JobFailure::Permanent("account suspended".into()))
    );
    assert!(s.mailer.take().is_empty());
    set(&s, None).await;
    s.deliver(&job).await.unwrap();
    assert!(s.mailer.take().is_empty());
}
async fn report() {
    let url = "https://example.org/report?a=1&b=2";
    let s = signing_with(URL, |api| api.abuse_url = Some(url.parse().unwrap())).await;
    s.sent(vec![signer(1, 1)]).await;
    let mail = s.mails().await.remove(0);
    assert!(mail.text.contains(url));
    assert!(mail.html.contains("a=1&amp;b=2"));
    let b = s.enter("link", &token_in(&mail)).await;
    assert_eq!(b.opened.body["state"]["abuseUrl"], url);
}

use axum::http::Method;
use serde_json::json;
use signxline_sms::{Number, Outcome, Texter};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use time::Duration;
use uuid::Uuid;

#[derive(Default)]
struct Provider(AtomicUsize);
#[async_trait::async_trait]
impl Texter for Provider {
    async fn text(&self, _: Uuid, _: &Number, _: &str, _: Option<&str>) -> Outcome {
        self.0.fetch_add(1, Ordering::SeqCst);
        Outcome::Taken
    }
    async fn call(&self, _: Uuid, _: &Number, _: &str) -> Outcome {
        panic!("unexpected call")
    }
    fn calls(&self) -> bool {
        true
    }
}
async fn provider(verification: bool) -> (Signing, Arc<Provider>) {
    let p = Arc::new(Provider::default());
    let s = signing_with(URL, |api| {
        api.sms = Some(verification);
        api.texter = Some(p.clone());
    })
    .await;
    (s, p)
}
async fn texts() {
    let (s, p) = provider(false).await;
    let id=s.sent(vec![json!({"recipientId":"1","name":"Ann","deliveryMethod":"SMS","phoneNumber":{"countryCode":"1","number":"4155550101"}})]).await;
    set(&s, Some(All)).await;
    let job = s.jobs().await.remove(0);
    assert_eq!(
        s.work(&job).await,
        Err(JobFailure::Permanent("account suspended".into()))
    );
    assert_eq!(p.0.load(Ordering::SeqCst), 0);
    set(&s, None).await;
    s.rest(
        Method::PUT,
        &format!("/envelopes/{id}?resend_envelope=true"),
        &json!({}),
    )
    .await;
    set(&s, Some(Sending)).await;
    s.mails().await;
    assert_eq!(p.0.load(Ordering::SeqCst), 1);
}
async fn phone() {
    use signxline_api::entry::phone::{SEND, run};
    let (s, p) = provider(true).await;
    let mut r = signer(1, 1);
    r["identityVerification"] = json!({"workflowId":"fd2a2133-6361-4af4-91bf-034000000001","inputOptions":[{"name":"phone_number_list","valueType":"PhoneNumberList","phoneNumberList":[{"countryCode":"1","number":"4155550100"}]}]});
    s.sent(vec![r]).await;
    let b = s.enter("link", &s.invitation().await).await;
    let a = s
        .page(
            Method::POST,
            &format!("/signing/api/sessions/{}/phone", b.id),
            Some(&b.cookie),
            Some(&json!({"index":0,"way":"text"})),
        )
        .await;
    assert_eq!(a.body["step"], "phone_code", "{a:?}");
    let job = s
        .env
        .store
        .claim_jobs("proof", &[SEND], 1, std::time::Duration::from_secs(60))
        .await
        .unwrap()
        .remove(0);
    set(&s, Some(All)).await;
    assert_eq!(
        run(&s.state.api, &job).await,
        Err(JobFailure::Permanent("account suspended".into()))
    );
    assert_eq!(p.0.load(Ordering::SeqCst), 0);
    let c = s
        .env
        .store
        .begin()
        .await
        .unwrap()
        .phone_code(b.id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c.status, "refused");
    assert!(c.encrypted.is_none());
}
async fn in_person() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use common::rest::pdf;
    let s = signing().await;
    s.advance(Duration::days(-1000));
    let host = s.env.add_user("Host", "host@example.test").await;
    s.env
        .add_member(host.id, s.env.a.id, signxline_store::Builtin::Sender)
        .await;
    s.rest(Method::POST,"/envelopes",&json!({"status":"sent","emailSubject":"Lease","documents":[{"documentId":"1","name":"a.pdf","documentBase64":STANDARD.encode(pdf::letter_hello())}],
 "recipients":{"inPersonSigners":[{"recipientId":"1","routingOrder":"1","hostName":"Host","hostEmail":"host@example.test","signerName":"Guest"}]}})).await;
    s.advance(Duration::minutes(1));
    let token = s.invitation().await;
    let b = s.enter("link", &token).await;
    set(&s, Some(All)).await;
    let hand = async || {
        s.page(
            Method::POST,
            &format!("/signing/api/sessions/{}/handoff", b.id),
            Some(&b.cookie),
            Some(&json!({})),
        )
        .await
    };
    assert_eq!(hand().await.error(), "unavailable");
    set(&s, Some(Sending)).await;
    assert!(hand().await.status.is_success());
}
async fn expiry() {
    use signxline_oauth::Clock;
    let s = signing().await;
    let id = s.sent(vec![signer(1, 1)]).await;
    s.mails().await;
    s.rest(
        Method::PUT,
        &format!("/envelopes/{id}/notification"),
        &json!({"expirations":{"expireEnabled":true,"expireAfter":5,"expireWarn":1}}),
    )
    .await;
    set(&s, Some(All)).await;
    s.advance(Duration::days(5));
    let due = s
        .env
        .store
        .begin()
        .await
        .unwrap()
        .scan_due(
            (s.env.clock.now().unix_timestamp_nanos() / 1000000) as i64,
            None,
            20,
        )
        .await
        .unwrap();
    for row in due {
        signxline_api::timers::run_due(&s.state.api, &row)
            .await
            .unwrap();
    }
    assert_eq!(
        s.env.read_envelope(id).await.voided_reason.as_deref(),
        Some("Expired")
    );
    for job in s.jobs().await {
        let _ = s.work(&job).await;
    }
    assert!(s.mailer.take().is_empty());
}

async fn sender_mail() {
    use common::rest::{inline_doc, pdf};
    let s = signing().await;
    let v = s
        .rest(
            Method::POST,
            "/envelopes",
            &json!({
            "status":"sent","emailSubject":"Lease",
            "documents":[inline_doc(1,&pdf::letter_hello())],
            "recipients":{"signers":[signer(1,1)]},
            "workflow":{"scheduledSending":{"rules":[{"delay":"1:00:00"}]}}
            }),
        )
        .await;
    let id = v["envelopeId"].as_str().unwrap().parse().unwrap();
    set(&s, Some(Sending)).await;
    s.advance(Duration::HOUR);
    let due = s
        .env
        .store
        .begin()
        .await
        .unwrap()
        .scan_due(i64::MAX, None, 20)
        .await
        .unwrap();
    let row = due.iter().find(|r| r.key.kind == "dispatch").unwrap();
    signxline_api::timers::run_due(&s.state.api, row)
        .await
        .unwrap();
    let trail = s.trail(id).await;
    let cancel = trail
        .iter()
        .find(|r| r.action == "workflow_cancel")
        .unwrap();
    assert_eq!(cancel.details["reason"], "ACCOUNT_SUSPENDED");
    let jobs = s.jobs().await;
    assert_eq!(jobs.len(), 1);
    set(&s, Some(All)).await;
    assert_eq!(
        s.work(&jobs[0]).await,
        Err(JobFailure::Permanent("account suspended".into()))
    );
    assert!(s.mailer.take().is_empty());
}
