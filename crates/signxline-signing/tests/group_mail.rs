mod common;
use axum::{
    body::{Body, to_bytes},
    http::{Method, Request, header},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use common::{
    Answer, Browser, Signing,
    rest::{on_both_databases, on_postgres, pdf},
    signing, token_in,
};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use signxline_mail::Message;
use signxline_oauth::Clock;
use signxline_store::{MemberId, SigningGroup};
use time::Duration;

on_both_databases! {
    missing_member_mail, protected_download,
    a_finished_envelope_keeps_the_group,
    certificate_after_return, the_certificate_names_signer_and_group,
    fields_print_the_signer,
    targets_by_kind,
    all_members_at_once,
    each_link_is_its_members,
    a_reminder_once_for_each_member,
    one_members_mail_drops_no_other,
    removed_before_delivery,
    a_new_member_by_resend,
    completion_for_present_members,
    a_cookie_from_before_the_removal,
    a_copy_group_downloads,
    declined,
    void,
}

async fn setup(copy: bool) -> (Signing, EnvelopeId, SigningGroup) {
    make_group(copy, false).await
}

async fn make_group(copy: bool, protected: bool) -> (Signing, EnvelopeId, SigningGroup) {
    let s = signing().await;
    let body = json!({"groups":[{"groupName":"Team","groupEmail":"team@example.org","users":[
        {"userName":"Ann","email":"ann@example.org"},
        {"userName":"Bob","email":"bob@example.org"}
    ]}]});
    let made = s.rest(Method::POST, "/signing_groups", &body).await;
    let mut r = json!({"recipientId":"1","signingGroupId":made["groups"][0]["signingGroupId"]});
    if protected {
        r["accessCode"] = json!("right");
    }
    let tabs = json!({
        "fullNameTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"80"}],
        "emailAddressTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"130"}],
        "textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10","required":"false"}]
    });
    let recipients = if copy {
        r["recipientId"] = json!("2");
        let mut signer = common::signer(1, 1);
        signer["tabs"] = tabs;
        json!({"signers":[signer],"carbonCopies":[r]})
    } else {
        r["tabs"] = tabs;
        json!({"signers":[r]})
    };
    let body = json!({
        "status":"sent","emailSubject":"The lease",
        "notification":{
            "reminders":{"reminderEnabled":true,"reminderDelay":1,"reminderFrequency":1},
            "expirations":{"expireEnabled":true,"expireAfter":5,"expireWarn":1}
        },
        "documents":[{"documentId":"1","name":"lease.pdf","documentBase64":STANDARD.encode(pdf::letter())}],
        "recipients":recipients
    });
    let made = s.rest(Method::POST, "/envelopes", &body).await;
    let e = made["envelopeId"].as_str().unwrap().parse().unwrap();
    let id = s
        .recipients(e)
        .await
        .iter()
        .find_map(|r| r.group_id())
        .unwrap();
    let mut tx = s.env.store.begin().await.unwrap();
    let g = tx.signing_group(s.env.a.id, id).await.unwrap().unwrap();
    tx.commit().await.unwrap();
    (s, e, g)
}

async fn change(s: &Signing, mut g: SigningGroup, replace: bool) {
    if replace {
        g.members[0].id = MemberId(uuid::Uuid::new_v4());
        g.members[0].email = "c@example.org".into();
    } else {
        g.members.remove(0);
    }
    let mut tx = s.env.store.begin().await.unwrap();
    let lock = tx.change_rights(s.env.a.id).await.unwrap();
    tx.save_signing_group(&lock, &g).await.unwrap().unwrap();
    tx.commit().await.unwrap();
}

fn addresses(m: &[Message]) -> Vec<&str> {
    let mut a: Vec<_> = m.iter().map(|m| m.to.as_str()).collect();
    a.sort();
    a
}
const BOTH: [&str; 2] = ["ann@example.org", "bob@example.org"];
async fn all_members_at_once() {
    let (s, _, _) = setup(false).await;
    let m = s.mails().await;
    assert_eq!(addresses(&m), BOTH);
    assert_ne!(token_in(&m[0]), token_in(&m[1]));
}

async fn each_link_is_its_members() {
    let (s, e, _) = setup(false).await;
    let m = s.mails().await;
    assert_eq!(m.len(), 2);
    for mail in m {
        let b = s.enter("link", &token_in(&mail)).await;
        let row = s.recipients(e).await.remove(0);
        assert_eq!(row.group.unwrap().holder.unwrap().email, mail.to);
        call(&s, &b, "/later", Some(json!({}))).await;
    }
}

async fn removed_before_delivery() {
    let (s, _, g) = setup(false).await;
    change(&s, g, false).await;
    assert_eq!(addresses(&s.mails().await), [BOTH[1]]);
}

async fn one_members_mail_drops_no_other() {
    let (s, _, g) = setup(false).await;
    let jobs = s.jobs().await;
    assert_eq!(jobs.len(), 2);
    change(&s, g, false).await;
    for job in jobs {
        s.deliver(&job).await.unwrap();
        s.deliver(&job).await.unwrap();
    }
    assert_eq!(addresses(&s.mailer.take()), [BOTH[1]]);
}

async fn a_new_member_by_resend() {
    let (s, e, g) = setup(false).await;
    s.mails().await;
    change(&s, g, true).await;
    s.env
        .set_settings(&json!({"allowSigningGroups":"false"}))
        .await;
    s.rest(
        Method::PUT,
        &format!("/envelopes/{e}?resend_envelope=true"),
        &json!({}),
    )
    .await;
    assert_eq!(addresses(&s.mails().await), [BOTH[1], "c@example.org"]);
}

async fn a_reminder_once_for_each_member() {
    let (s, _, _) = setup(false).await;
    s.mails().await;
    s.env
        .set_settings(&json!({"allowSigningGroups":"false"}))
        .await;
    for days in [1, 3] {
        s.advance(Duration::days(days));
        let now = (s.env.clock.now().unix_timestamp_nanos() / 1_000_000) as i64;
        let mut tx = s.env.store.begin().await.unwrap();
        let due = tx.scan_due(now, None, 20).await.unwrap();
        tx.rollback().await.unwrap();
        for row in due {
            for _ in 0..2 {
                signxline_api::timers::run_due(&s.state.api, &row)
                    .await
                    .unwrap();
            }
        }
        let m = s.mails().await;
        assert_eq!(addresses(&m), BOTH);
        assert_ne!(token_in(&m[0]), token_in(&m[1]));
        assert_eq!(m[0].subject.contains("Reminder"), days == 1);
    }
}

async fn void() {
    let (s, e, g) = setup(false).await;
    s.mails().await;
    change(&s, g, true).await;
    s.void(e).await;
    let m = s.mails().await;
    assert_eq!(addresses(&m), [BOTH[1]]);
    assert!(!m[0].text.contains("/signing/"));
}

async fn declined() {
    let (s, _, _) = setup(false).await;
    let m = s.mails().await;
    let b = s.enter("link", &token_in(&m[0])).await;
    call(&s, &b, "/decline", Some(json!({"reason":"no"}))).await;
    let end = s.mails().await;
    assert_eq!(end.len(), 2);
    assert!(end.iter().any(|x| x.to == m[1].to));
    assert!(
        end.iter()
            .all(|x| x.to != m[0].to && !x.text.contains("/signing/"))
    );
}

async fn call(s: &Signing, b: &Browser, path: &str, body: Option<Value>) -> Answer {
    s.page(
        if body.is_some() {
            Method::POST
        } else {
            Method::GET
        },
        &format!("/signing/api/sessions/{}{path}", b.id),
        Some(&b.cookie),
        body.as_ref(),
    )
    .await
}

async fn fields(s: &Signing, b: &Browser) -> Value {
    assert_eq!(
        call(s, b, "/continue", Some(json!({}))).await.body["step"],
        "fields"
    );
    call(s, b, "/content", None).await.body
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

async fn file(s: &Signing, page: &Answer, n: &str) -> (u16, Vec<u8>) {
    let req = Request::builder()
        .uri(format!("/signing/api/download/files/{n}"))
        .header(header::HOST, common::HOST)
        .header(header::COOKIE, page.cookie())
        .body(Body::empty())
        .unwrap();
    let res = s.request_raw(req).await;
    (
        res.status().as_u16(),
        to_bytes(res.into_body(), 10 << 20).await.unwrap().to_vec(),
    )
}

async fn finish(s: &Signing) -> Answer {
    let m = s.mails().await;
    let b = s.enter("link", &token_in(&m[0])).await;
    let c = fields(s, &b).await;
    call(
        s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{}})),
    )
    .await
}

async fn seal(s: &Signing, id: EnvelopeId) -> Vec<Message> {
    let e = &s.env;
    let keys =
        signxline_seal::Keys::new(e.store.clone(), e.ring.clone(), e.clock.clone(), None, None);
    signxline_api::complete::complete(&e.api, id, &keys, &e.api.fonts, &LocalSeal)
        .await
        .unwrap();
    s.mails().await
}

async fn open(s: &Signing, m: &Message) -> Answer {
    let token = m
        .text
        .split_once("/signing/d/")
        .unwrap()
        .1
        .split_whitespace()
        .next()
        .unwrap();
    s.page(
        Method::POST,
        "/signing/api/download/open",
        None,
        Some(&json!({"token":token})),
    )
    .await
}

async fn completion_for_present_members() {
    let (s, e, g) = setup(false).await;
    finish(&s).await;
    change(&s, g, true).await;
    let m = seal(&s, e).await;
    assert_eq!(m.len(), 3);
    assert!(addresses(&m).contains(&"c@example.org"));
    assert!(!addresses(&m).contains(&BOTH[0]));
}

async fn a_cookie_from_before_the_removal() {
    let (s, e, g) = setup(false).await;
    let done = finish(&s).await;
    assert_eq!(done.body["ownCopy"], true);
    assert_eq!(
        s.page(
            Method::GET,
            "/signing/api/download",
            Some(&done.cookie()),
            None
        )
        .await
        .body["step"],
        "own_copy"
    );
    assert_eq!(file(&s, &done, "own-copy").await.0, 200);
    let mut g = g;
    if s.recipients(e).await[0].person().email == BOTH[1] {
        g.members.reverse();
    }
    // Remove the signer while the preview is being made.
    let renderer = &s.env.renderer;
    renderer
        .gate
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let request = file(&s, &done, "own-copy");
    tokio::pin!(request);
    tokio::select! {
        _=renderer.entered.notified()=>{},
        _=&mut request=>panic!("preview ended before rendering"),
    }
    change(&s, g, false).await;
    renderer.resume.notify_one();
    assert_eq!(request.await.0, 404);
    assert_eq!(file(&s, &done, "own-copy").await.0, 401);
}

async fn a_copy_group_downloads() {
    let (s, e, g) = setup(true).await;
    let m = s.mails().await;
    assert_eq!(m.len(), 1);
    let b = s.enter("link", &token_in(&m[0])).await;
    let c = fields(&s, &b).await;
    call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{}})),
    )
    .await;
    let m = seal(&s, e).await;
    assert_eq!(m.len(), 4);
    let ann = m.iter().find(|m| m.to == BOTH[0]).unwrap();
    let bob = m.iter().find(|m| m.to == BOTH[1]).unwrap();
    let page = open(&s, ann).await;
    assert_eq!(file(&s, &page, "combined").await.0, 200);
    change(&s, g, false).await;
    assert_eq!(file(&s, &page, "combined").await.0, 401);
    assert_eq!(open(&s, ann).await.status, 404);
    assert_eq!(file(&s, &open(&s, bob).await, "combined").await.0, 200);
}

async fn targets_by_kind() {
    use signxline_core::{envelope::RecipientStatus, mail::MailKind::*};
    use signxline_store::MailTarget;
    let (s, e, g) = setup(false).await;
    let mut r = s.recipients(e).await.remove(0);
    r.group.as_mut().unwrap().holder = Some(g.members[0].clone());
    for (kind, status, count) in [
        (Invitation, RecipientStatus::Sent, 2),
        (Reminder, RecipientStatus::Delivered, 2),
        (Warning, RecipientStatus::Sent, 2),
        (Voided, RecipientStatus::Sent, 2),
        (Declined, RecipientStatus::Declined, 1),
        (Completed, RecipientStatus::Completed, 2),
    ] {
        r.status = status;
        let expected: Vec<_> = g.members[2 - count..]
            .iter()
            .map(|m| {
                (
                    signxline_store::Channel::Email,
                    MailTarget::Member(r.recipient_id_guid, m.id),
                )
            })
            .collect();
        assert_eq!(
            signxline_api::mails::mail_targets(&r, &g.members, kind),
            expected
        );
    }
}

async fn protected_download() {
    let (s, e, _) = make_group(false, true).await;
    let invites = s.mails().await;
    let b = s.enter("link", &token_in(&invites[0])).await;
    s.code(&b, "right").await;
    let c = fields(&s, &b).await;
    let done = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{}})),
    )
    .await;
    assert_eq!(done.body["step"], "done");
    let mails = seal(&s, e).await;
    let page = open(&s, mails.iter().find(|m| m.to == invites[1].to).unwrap()).await;
    assert_eq!(page.body["step"], "access_code");
    let ready = s
        .page(
            Method::POST,
            "/signing/api/download/code",
            Some(&page.cookie()),
            Some(&json!({"code":"right"})),
        )
        .await;
    assert_eq!(ready.body["step"], "ready");
    assert_eq!(file(&s, &page, "combined").await.0, 200);
}

async fn a_finished_envelope_keeps_the_group() {
    let (s, e, mut g) = setup(false).await;
    finish(&s).await;
    seal(&s, e).await;
    let path = format!("/envelopes/{e}/recipients");
    let before = s.rest(Method::GET, &path, &Value::Null).await;
    assert_eq!(
        before["signers"][0]["signingGroupUsers"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    g.name = "New team".to_owned();
    for action in ["rename", "empty", "delete"] {
        let mut tx = s.env.store.begin().await.unwrap();
        let lock = tx.change_rights(s.env.a.id).await.unwrap();
        if action == "delete" {
            assert!(tx.delete_signing_group(&lock, g.id).await.unwrap());
        } else {
            if action == "empty" {
                g.members.clear();
            }
            tx.save_signing_group(&lock, &g).await.unwrap().unwrap();
        }
        tx.commit().await.unwrap();
        assert_eq!(s.rest(Method::GET, &path, &Value::Null).await, before);
    }
}

async fn missing_member_mail() {
    let (s, e, _) = setup(false).await;
    let guid = s.recipients(e).await[0].recipient_id_guid;
    let mut tx = s.env.store.begin().await.unwrap();
    let id = uuid::Uuid::new_v4();
    tx.insert_mail(&signxline_store::MailRow {
        whatsapp: false,
        channel: signxline_core::mail::Channel::Email,
        notice: None,
        carries_warning: false,
        id,
        to: signxline_store::MailTarget::Member(guid, MemberId(uuid::Uuid::new_v4())),
        kind: signxline_core::mail::MailKind::Invitation,
        status: signxline_store::MailStatus::Queued,
    })
    .await
    .unwrap();
    assert!(tx.mail_place(id).await.unwrap().is_none());
    tx.commit().await.unwrap();
    let mut job = s.jobs().await.remove(0);
    job.payload["mail"] = json!(id);
    s.deliver(&job).await.unwrap();
    assert!(s.mailer.take().is_empty());
}
async fn printed(leave: bool) -> (Vec<String>, String, String) {
    let (s, e, mut g) = setup(false).await;
    let m = s.mails().await;
    let mut b = s.enter("link", &token_in(&m[0])).await;
    let mut c = fields(&s, &b).await;
    if leave {
        call(&s, &b, "/later", Some(json!({}))).await;
    }
    for member in &mut g.members {
        member.name.push_str(" New");
    }
    let mut tx = s.env.store.begin().await.unwrap();
    let lock = tx.change_rights(s.env.a.id).await.unwrap();
    tx.save_signing_group(&lock, &g).await.unwrap().unwrap();
    tx.commit().await.unwrap();
    if leave {
        b = s.enter("link", &token_in(&m[0])).await;
        c = fields(&s, &b).await;
    }
    let done = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{}})),
    )
    .await;
    assert_eq!(done.body["step"], "done", "{}", done.body);
    let rows = s.recipients(e).await;
    let signer = rows[0].person();
    assert!(signer.name.ends_with(" New"));
    let mails = seal(&s, e).await;
    let m = mails.iter().find(|m| m.to == signer.email).unwrap();
    let page = open(&s, m).await;
    let (status, bytes) = file(&s, &page, "combined").await;
    assert_eq!(status, 200);
    let pages = signxline_pdf::Document::open(bytes)
        .unwrap()
        .text()
        .unwrap()
        .into_iter()
        .map(|p| p.glyphs.into_iter().map(|g| g.text).collect())
        .collect();
    (pages, signer.name.to_owned(), signer.email.to_owned())
}
async fn certificate_after_return() {
    certificate(true).await
}
async fn the_certificate_names_signer_and_group() {
    certificate(false).await
}
async fn certificate(leave: bool) {
    let (pages, name, email) = printed(leave).await;
    let cert = pages[1..].concat();
    assert!(cert.contains(&format!("{name} for Team")), "{cert}");
    assert!(cert.contains(&email));
}
async fn fields_print_the_signer() {
    let (pages, name, email) = printed(false).await;
    assert!(
        pages[0].contains(&name) && pages[0].contains(&email),
        "{pages:?}"
    );
}
