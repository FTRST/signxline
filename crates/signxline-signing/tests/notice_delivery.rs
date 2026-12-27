mod common;
use axum::http::Method;
use base64::{Engine, engine::general_purpose::STANDARD};
use common::{
    Signing,
    rest::{on_both_databases, on_postgres, pdf},
    signer, signing, token_in,
};
use serde_json::json;
use signxline_api::timers::run_due;
use signxline_core::EnvelopeId;
use signxline_oauth::Clock;
use time::Duration;

on_both_databases! {pending_warning,pending_reminder,held_invitation,clock_reversal,repeat_put,empty_notification,late_resend,zero_and_late,old_address,no_echo,one_shot,late_warning,correction_during_smtp,removed,deadline,challenge,rollback,backlog,}

fn now(s: &Signing) -> i64 {
    (s.env.clock.now().unix_timestamp_nanos() / 1_000_000) as i64
}
async fn setup(delay: i64, frequency: i64, warning: i64) -> (Signing, EnvelopeId) {
    let s = signing().await;
    let mut embedded = signer(2, 1);
    embedded["clientUserId"] = json!("local");
    let page = pdf::Page::empty([0., 0., 612., 792.]);
    let body = json!({
        "status":"sent","emailSubject":"The lease",
        "notification":{"reminders":{"reminderEnabled":true,"reminderDelay":delay,"reminderFrequency":frequency},"expirations":{"expireEnabled":true,"expireAfter":5,"expireWarn":warning}},
        "documents":[{"documentId":"1","name":"lease.pdf","documentBase64":STANDARD.encode(pdf::pdf(&[page]))}],
        "recipients":{"signers":[signer(1,1),embedded,signer(3,2)],"carbonCopies":[signer(4,1)]}
    });
    let made = s.rest(Method::POST, "/envelopes", &body).await;
    let id = made["envelopeId"].as_str().unwrap().parse().unwrap();
    s.mails().await;
    resend(&s, id).await;
    (s, id)
}
async fn resend(s: &Signing, id: EnvelopeId) {
    s.rest(
        Method::PUT,
        &format!("/envelopes/{id}?resend_envelope=true"),
        &json!({}),
    )
    .await;
}
async fn fire(s: &Signing, n: usize) {
    let mut tx = s.env.store.begin().await.unwrap();
    let due = tx.scan_due(now(s), None, 20).await.unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(due.len(), n);
    for row in due {
        for _ in 0..2 {
            run_due(&s.state.api, &row).await.unwrap();
        }
    }
}
async fn zero_and_late() {
    let (mut s, id) = setup(0, 1, 0).await;
    assert_eq!(s.mails().await.len(), 1);
    fire(&s, 0).await;
    s.advance(Duration::hours(12));
    renew(&mut s).await;
    resend(&s, id).await;
    s.mails().await;
    s.advance(Duration::hours(60));
    fire(&s, 1).await;
    let mail = s.mails().await;
    assert_eq!(mail.len(), 1);
    assert!(mail[0].subject.contains("Reminder"));
    fire(&s, 0).await;
    s.advance(Duration::days(1));
    fire(&s, 1).await;
    assert!(
        s.open("link", &token_in(&mail[0]))
            .await
            .status
            .is_success()
    );
}
async fn one_shot() {
    let (s, _) = setup(1, 0, 0).await;
    s.mails().await;
    s.advance(Duration::days(1));
    fire(&s, 1).await;
    assert_eq!(s.mails().await.len(), 1);
    s.advance(Duration::days(2));
    fire(&s, 0).await;
}
async fn late_warning() {
    let (mut s, id) = setup(0, 0, 1).await;
    s.mails().await;
    s.advance(Duration::hours(100));
    renew(&mut s).await;
    let mut r = signer(1, 1);
    r["email"] = json!("new@example.test");
    s.change(id, r).await;
    let mails = s.mails().await;
    assert_eq!(mails.len(), 1);
    assert_eq!(mails.iter().filter(|m| m.text.contains("UTC")).count(), 1);
}
async fn no_echo() {
    let (s, id) = setup(4, 0, 1).await;
    s.mails().await;
    s.advance(Duration::days(4));
    fire(&s, 1).await;
    let job = pending(&s).await;
    for _ in 0..2 {
        s.deliver(&job).await.unwrap();
    }
    let mails = s.mailer.take();
    assert_eq!(mails.len(), 1);
    let date = (s.env.clock.now() + Duration::days(1)).date();
    assert!(mails[0].text.contains(&format!("{date} UTC")));
    assert!(mails[0].html.contains("The lease"));
    assert_eq!(mails[0].to, "signer1@example.test");
    assert_eq!(
        s.trail(id)
            .await
            .iter()
            .filter(|e| e.details.get("mail").is_some_and(|k| k == "warning"))
            .count(),
        1
    );
    fire(&s, 0).await;
}
async fn old_address() {
    let (mut s, id) = setup(1, 0, 0).await;
    s.mails().await;
    s.advance(Duration::days(1));
    fire(&s, 1).await;
    let job = pending(&s).await;
    renew(&mut s).await;
    for address in ["new@example.test", "signer1@example.test"] {
        let mut r = signer(1, 1);
        r["email"] = json!(address);
        s.change(id, r).await;
    }
    s.deliver(&job).await.unwrap();
    assert!(s.mailer.take().is_empty());
    assert_eq!(
        s.trail(id)
            .await
            .iter()
            .filter(|e| e.action == "mail_dropped")
            .count(),
        1
    );
    s.advance(Duration::days(1));
    fire(&s, 1).await;
}
async fn correction_during_smtp() {
    struct Correct<'a>(&'a Signing, EnvelopeId);
    #[async_trait::async_trait]
    impl signxline_mail::Mailer for Correct<'_> {
        fn message_id(&self, id: uuid::Uuid) -> String {
            id.to_string()
        }
        async fn send(&self, m: &signxline_mail::Message) -> Result<(), signxline_mail::MailError> {
            let mut r = signer(1, 1);
            r["email"] = json!("new@example.test");
            self.0.change(self.1, r).await;
            assert!(!self.0.open("link", &token_in(m)).await.status.is_success());
            Ok(())
        }
    }
    let (mut s, id) = setup(1, 0, 0).await;
    s.mails().await;
    s.advance(Duration::days(1));
    renew(&mut s).await;
    fire(&s, 1).await;
    let job = pending(&s).await;
    signxline_signing::deliver::run(&s.state, &Correct(&s, id), &job, s.env.clock.now())
        .await
        .unwrap();
    s.deliver(&job).await.unwrap();
    assert!(s.mailer.take().is_empty());
    assert_eq!(
        s.trail(id)
            .await
            .iter()
            .filter(|e| e.details.get("mail").is_some_and(|k| k == "reminder"))
            .count(),
        1
    );
}
async fn renew(s: &mut Signing) {
    let now = s.env.clock.now();
    let claims = signxline_oauth::AccessClaims {
        iss: common::rest::ISS.into(),
        sub: s.env.admin_a.id,
        scope: "signature".into(),
        iat: now,
        exp: now + Duration::hours(1),
        client_id: signxline_core::IntegrationKeyId::new(),
        jti: signxline_oauth::random::token().expose().into(),
        accounts: vec![s.env.a.id],
    };
    let key = s.env.oauth.token_keys.signer().await.unwrap();
    s.token = signxline_oauth::token::issue(&key, &claims)
        .unwrap()
        .expose()
        .into();
}

async fn pending(s: &Signing) -> signxline_store::Job {
    let mut pending = Vec::new();
    for job in s.jobs().await {
        let mut tx = s.env.store.begin().await.unwrap();
        let mail = tx
            .mail(job.payload["mail"].as_str().unwrap().parse().unwrap())
            .await
            .unwrap()
            .unwrap();
        if mail.status == signxline_store::MailStatus::Queued {
            pending.push(job);
        }
    }
    assert_eq!(pending.len(), 1);
    pending.remove(0)
}
async fn removed() {
    let (mut s, id) = setup(1, 1, 0).await;
    s.mails().await;
    s.advance(Duration::days(1));
    fire(&s, 1).await;
    let job = pending(&s).await;
    renew(&mut s).await;
    s.rest(
        Method::DELETE,
        &format!("/envelopes/{id}/recipients/1"),
        &json!(null),
    )
    .await;
    s.deliver(&job).await.unwrap();
    assert!(s.mailer.take().is_empty());
    assert_eq!(
        s.trail(id)
            .await
            .iter()
            .filter(|e| e.action == "mail_dropped")
            .count(),
        1
    );
    s.advance(Duration::days(1));
    fire(&s, 0).await;
}
async fn deadline() {
    let (s, id) = setup(1, 1, 1).await;
    s.mails().await;
    s.advance(Duration::days(1));
    fire(&s, 1).await;
    let job = pending(&s).await;
    s.advance(Duration::days(4));
    s.deliver(&job).await.unwrap();
    assert!(s.mailer.take().is_empty());
    assert_eq!(
        s.env.read_envelope(id).await.voided_reason.as_deref(),
        Some("Expired")
    );
    fire(&s, 0).await;
}
async fn challenge() {
    let (mut s, id) = setup(1, 0, 0).await;
    s.mails().await;
    s.advance(Duration::days(1));
    fire(&s, 1).await;
    renew(&mut s).await;
    s.change(id, json!({"recipientId":"1","accessCode":"new"}))
        .await;
    let token = s.invitation().await;
    assert_eq!(
        s.open("link", &token).await.body["state"]["step"],
        "access_code"
    );
}
async fn rollback() {
    use common::rest::CommitMode;
    let (s, _) = setup(1, 1, 0).await;
    s.mails().await;
    s.advance(Duration::days(1));
    let mut tx = s.env.store.begin().await.unwrap();
    let row = tx.scan_due(now(&s), None, 20).await.unwrap().remove(0);
    tx.rollback().await.unwrap();
    s.env.faults.set_commit(CommitMode::Fail);
    assert!(run_due(&s.state.api, &row).await.is_err());
    s.env.faults.set_commit(CommitMode::Pass);
    assert!(s.mails().await.is_empty());
    fire(&s, 1).await;
    assert_eq!(s.mails().await.len(), 1);
}

async fn backlog() {
    let (s, _) = setup(1, 1, 1).await;
    s.mails().await;
    s.advance(Duration::days(1));
    fire(&s, 1).await;
    let job = pending(&s).await;
    // The mail worker wakes up before the timer worker.
    s.advance(Duration::days(3));
    s.deliver(&job).await.unwrap();
    assert!(s.mailer.take().is_empty());
    fire(&s, 1).await;
    let mails = s.mails().await;
    assert_eq!(mails.len(), 1);
    assert!(mails[0].text.contains("UTC"));
}
async fn empty_notification() {
    let (s, id) = setup(1, 0, 1).await;
    for v in [
        json!({}),
        json!(false),
        json!("false"),
        json!(""),
        json!([]),
        json!({"reminders":{"reminderEnabled":false}}),
    ] {
        s.rest(
            Method::PUT,
            &format!("/envelopes/{id}?resend_envelope=true"),
            &json!({"notification":v}),
        )
        .await;
    }
}
async fn late_resend() {
    let (mut s, id) = setup(1, 0, 1).await;
    s.mails().await;
    s.advance(Duration::days(4));
    renew(&mut s).await;
    fire(&s, 1).await;
    resend(&s, id).await;
    let mails = s.mails().await;
    assert_eq!(mails.len(), 1);
    assert!(mails[0].text.contains("UTC"));
}
async fn repeat_put() {
    let (mut s, id) = setup(1, 0, 1).await;
    s.mails().await;
    let mut body = json!({"reminders":{"reminderEnabled":"true","reminderDelay":"1","reminderFrequency":0},"expirations":{"expireEnabled":true,"expireAfter":5,"expireWarn":1}});
    for days in [1, 3] {
        s.advance(Duration::days(days));
        renew(&mut s).await;
        fire(&s, 1).await;
        for n in [1, 0] {
            s.rest(Method::PUT, &format!("/envelopes/{id}/notification"), &body)
                .await;
            assert_eq!(s.mails().await.len(), n);
        }
    }
    let path = format!("/envelopes/{id}/notification");
    body["reminders"]["reminderDelay"] = json!(2);
    s.rest(Method::PUT, &path, &body).await;
    assert!(s.mails().await.is_empty());
    body["expirations"]["expireWarn"] = json!("2");
    for expected in [1, 0] {
        s.rest(Method::PUT, &path, &body).await;
        assert_eq!(s.mails().await.len(), expected);
    }
}
async fn clock_reversal() {
    let (s, id) = setup(0, 0, 0).await;
    s.advance(Duration::days(5));
    let mut tx = s.env.store.begin().await.unwrap();
    let due = tx
        .scan_due(now(&s), None, 20)
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.key.kind == "expiry")
        .unwrap();
    tx.rollback().await.unwrap();
    s.waiting(vec!["take_due"], run_due(&s.state.api, &due), async {
        s.advance(-Duration::SECOND)
    })
    .await
    .unwrap();
    assert_eq!(
        s.env.read_envelope(id).await.voided_reason.as_deref(),
        Some("Expired")
    );
}

fn settings(delay: i64, warning: i64) -> serde_json::Value {
    json!({"reminders":{"reminderEnabled":true,"reminderDelay":delay,"reminderFrequency":0},"expirations":{"expireEnabled":true,"expireAfter":5,"expireWarn":warning}})
}
/// Other reminders don't take a warning back that is on its way.
async fn pending_warning() {
    let (mut s, id) = setup(1, 0, 1).await;
    s.mails().await;
    s.advance(Duration::days(4));
    renew(&mut s).await;
    fire(&s, 1).await;
    let path = format!("/envelopes/{id}/notification");
    s.rest(Method::PUT, &path, &settings(2, 1)).await;
    let mails = s.mails().await;
    assert_eq!(mails.len(), 1);
    assert!(mails[0].text.contains("UTC"));
}
async fn pending_reminder() {
    let (mut s, id) = setup(1, 0, 1).await;
    s.mails().await;
    s.advance(Duration::days(1));
    renew(&mut s).await;
    fire(&s, 1).await;
    let path = format!("/envelopes/{id}/notification");
    s.rest(Method::PUT, &path, &settings(1, 2)).await;
    let mails = s.mails().await;
    assert_eq!(mails.len(), 1);
    assert!(mails[0].subject.contains("Reminder"));
}
/// Queued before the warning is due and delivered after: only the warning, which
/// follows by itself, names the deadline.
async fn held_invitation() {
    let (s, _) = setup(1, 0, 1).await;
    s.advance(Duration::days(4));
    fire(&s, 1).await;
    let mails = s.mails().await;
    assert_eq!(mails.len(), 2);
    assert_eq!(mails.iter().filter(|m| m.text.contains("UTC")).count(), 1);
}
