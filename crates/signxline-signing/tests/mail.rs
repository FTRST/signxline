//! The mail job.

mod common;

use std::sync::Mutex;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use common::rest::{CommitMode, REST_HOST, account_path};
use common::{Signing, signer, signing, token_in};
use serde_json::json;
use signxline_api::jobs::JobFailure;
use signxline_core::EnvelopeId;
use signxline_core::audit::Actor;
use signxline_core::envelope::{EnvelopeStatus, RecipientStatus};
use signxline_mail::{MailError, Mailer, Message};
use signxline_oauth::{Clock, random};
use signxline_signing::deliver::{self, settle, settle_failed};
use signxline_store::{DELIVER_MAIL_KIND, Job, LinkUse, MailStatus, StoreError};
use tokio::sync::{Notify, oneshot};
use uuid::Uuid;

fn mail_id(job: &Job) -> Uuid {
    job.payload["mail"].as_str().unwrap().parse().unwrap()
}

async fn status(s: &Signing, job: &Job) -> MailStatus {
    let mut tx = s.env.store.begin().await.unwrap();
    let mail = tx.mail(mail_id(job)).await.unwrap().unwrap();
    tx.rollback().await.unwrap();
    mail.status
}

fn temporary() -> Result<(), MailError> {
    Err(MailError::Retry("busy".to_owned()))
}

fn refused() -> Result<(), MailError> {
    Err(MailError::Permanent("refused".to_owned()))
}

/// The connection broke after the content.
fn unknown() -> Result<(), MailError> {
    Err(MailError::Unknown("no answer".to_owned()))
}

/// The mail events of the trail, all by the system: action, mail, recipient.
async fn events(s: &Signing, envelope: EnvelopeId) -> Vec<(String, String, Option<String>)> {
    let trail = s.trail(envelope).await.into_iter();
    trail
        .filter(|r| r.action.starts_with("mail_"))
        .map(|r| {
            assert_eq!((&r.actor, &r.client_ip), (&Actor::System, &None));
            let recipient = r.details.get("recipient_id").cloned();
            (r.action, r.details["mail"].clone(), recipient)
        })
        .collect()
}

fn event(action: &str, mail: &str, recipient: Option<&str>) -> (String, String, Option<String>) {
    (
        action.to_owned(),
        mail.to_owned(),
        recipient.map(str::to_owned),
    )
}

#[tokio::test]
async fn token_is_made_at_the_send() {
    let s = signing().await;
    let envelope = s.sent(vec![signer(1, 1)]).await;
    let job = s.jobs().await.remove(0);
    // The job and the outbox hold no link.
    assert_eq!(job.payload, json!({"mail": mail_id(&job)}));
    // An answer that was lost: the mail may have arrived.
    s.mailer.answer(temporary());
    let failed = s.deliver(&job).await;
    assert_eq!(failed, Err(JobFailure::Retry("busy".to_owned())));
    assert_eq!(status(&s, &job).await, MailStatus::Queued);
    assert!(events(&s, envelope).await.is_empty());
    s.deliver(&job).await.unwrap();
    assert_eq!(status(&s, &job).await, MailStatus::Sent);

    let mails = s.mailer.take();
    assert_eq!(mails.len(), 2);
    assert_eq!(mails[0].message_id, mails[1].message_id);
    assert!(mails[0].message_id.starts_with(&mail_id(&job).to_string()));
    let tokens = [token_in(&mails[0]), token_in(&mails[1])];
    assert_ne!(tokens[0], tokens[1]);
    for token in &tokens {
        let opened = s.open("link", token).await;
        assert_eq!(opened.status, StatusCode::CREATED);
    }
    let mail = &mails[1];
    assert_eq!(mail.to, "signer1@example.test");
    assert_eq!((&*mail.to_name, &*mail.subject), ("Signer 1", "The lease"));
    assert!(mail.text.contains("Please read it."));
    assert_eq!(
        events(&s, envelope).await,
        [event("mail_sent", "invitation", Some("1"))]
    );

    // A second run of a job that is done sends nothing.
    s.deliver(&job).await.unwrap();
    assert!(s.mailer.take().is_empty());
}

/// The link's row is there, committed, when the mail goes out.
#[tokio::test]
async fn the_link_is_stored_first() {
    struct Opens<'a>(&'a Signing);
    #[async_trait]
    impl Mailer for Opens<'_> {
        fn message_id(&self, mail: Uuid) -> String {
            mail.to_string()
        }
        async fn send(&self, message: &Message) -> Result<(), MailError> {
            let hash = random::hash(&token_in(message));
            let now = self.0.env.clock.now();
            let mut tx = self.0.env.store.begin().await.unwrap();
            let used = tx
                .open_signing_link(hash, Uuid::new_v4(), [1; 32], now)
                .await;
            assert!(matches!(used.unwrap(), LinkUse::Opened(..)));
            // Valid for 120 days.
            let late = now + time::Duration::days(120);
            let used = tx.open_signing_link(hash, Uuid::new_v4(), [1; 32], late);
            assert_eq!(used.await.unwrap(), LinkUse::Unknown);
            let used = tx.open_signing_link(
                hash,
                Uuid::new_v4(),
                [1; 32],
                late - time::Duration::seconds(1),
            );
            assert!(matches!(used.await.unwrap(), LinkUse::Opened(..)));
            tx.rollback().await.unwrap();
            Ok(())
        }
    }
    let s = signing().await;
    s.sent(vec![signer(1, 1)]).await;
    let job = s.jobs().await.remove(0);
    let opens = Opens(&s);
    let sent = deliver::run(&s.state, &opens, &job, s.env.clock.now());
    sent.await.unwrap();
}

#[tokio::test]
async fn mail_that_no_longer_applies_is_dropped() {
    let s = signing().await;
    // A void, a change of address, a turn that is over, a clientUserId.
    for how in ["void", "address", "waiting", "signed", "embedded"] {
        let envelope = s.sent(vec![signer(1, 1)]).await;
        let job = s.jobs().await.remove(0);
        match how {
            "void" => s.void(envelope).await,
            "address" => {
                let mut ann = signer(1, 1);
                ann["email"] = "new@example.test".into();
                s.change(envelope, ann).await;
            }
            "waiting" => {
                s.set_first(envelope, |r| r.status = RecipientStatus::Created)
                    .await;
            }
            "signed" => {
                s.set_first(envelope, |r| r.status = RecipientStatus::Completed)
                    .await;
            }
            _ => {
                s.set_first(envelope, |r| r.client_user_id = Some("c1".to_owned()))
                    .await;
            }
        }
        s.deliver(&job).await.unwrap();
        assert_eq!(status(&s, &job).await, MailStatus::Dropped, "{how}");
        assert!(s.mailer.take().is_empty(), "{how}");
        assert!(events(&s, envelope).await.is_empty(), "{how}");
        // Whoever has a new address is invited there, once.
        let further: Vec<_> = s.mails().await.into_iter().map(|m| m.to).collect();
        let wanted: &[&str] = match how {
            "address" => &["new@example.test"],
            _ => &[],
        };
        assert_eq!(further, wanted, "{how}");
    }

    // The envelope is gone, and its mails with it.
    let lost = Job {
        payload: json!({"mail": Uuid::new_v4()}),
        ..s_job(&s).await
    };
    s.deliver(&lost).await.unwrap();
    for payload in [json!({}), json!({"mail": "x"}), json!({"mail": 1})] {
        let bad = Job {
            payload,
            ..lost.clone()
        };
        let failed = s.deliver(&bad).await;
        assert!(matches!(failed, Err(JobFailure::Permanent(_))));
    }
    assert!(s.mailer.take().is_empty());
}

async fn s_job(s: &Signing) -> Job {
    s.sent(vec![signer(1, 1)]).await;
    s.jobs().await.remove(0)
}

/// Why it was voided or declined is for the sender only.
#[tokio::test]
async fn reasons_go_to_the_sender_only() {
    let s = signing().await;
    let envelope = s.sent(vec![signer(1, 1), signer(2, 1)]).await;
    s.mails().await;
    s.void(envelope).await;
    let mails = s.mails().await;
    assert_eq!(mails.len(), 2);
    for mail in &mails {
        assert!(!format!("{}{}{}", mail.text, mail.html, mail.subject).contains("Never mind"));
        assert!(!mail.text.contains("/s/"));
    }
    let told = events(&s, envelope).await;
    assert_eq!(told.len(), 4);
    assert_eq!(told[2].1, "voided");

    // A decline, as Plan 1.5's own route will write it.
    let envelope = s.sent(vec![signer(1, 1), signer(2, 1)]).await;
    s.mails().await;
    decline(&s, envelope, "Too expensive").await;
    let mails = s.mails().await;
    let mut to: Vec<_> = mails.iter().map(|m| m.to.as_str()).collect();
    to.sort_unstable();
    assert_eq!(to, ["admin-a@example.test", "signer2@example.test"]);
    for mail in &mails {
        let all = format!("{}{}", mail.text, mail.html);
        let sender = mail.to.starts_with("admin");
        assert_eq!(all.contains("Too expensive"), sender, "{}", mail.to);
        assert!(all.contains("Signer 1"), "{}", mail.to);
    }
    let told = events(&s, envelope).await;
    assert!(told.contains(&event("mail_sent", "declined", None)));
    assert!(told.contains(&event("mail_sent", "declined", Some("2"))));
}

/// Recipient 1 declines, through the writer for signers.
async fn decline(s: &Signing, envelope: EnvelopeId, reason: &str) {
    use signxline_api::entry::{Door, Opening, open};
    use signxline_api::write::{
        Change, Retry, SessionChange, SigningChange, Target, write_envelope,
    };
    use signxline_core::envelope::{Action, apply};

    let token = s.view(envelope, &[]).await;
    let Ok(Opening::Opened(opened)) = open(&s.env.api, Door::View, &token, None).await else {
        panic!("it opens");
    };
    let target = Target::new(&s.env.api, &opened.writer, envelope, None);
    let action = Action::Declined { recipient_id: 1 };
    let done = write_envelope(&target, Retry::Fresh, |fresh| {
        let next = apply(&fresh.state(), &action, target.now).expect("they may decline");
        let mut change = Change::new(next, ());
        let mut recipient = fresh.recipients[0].clone();
        recipient.decline_reason = Some(reason.to_owned());
        change.signing = Some(SigningChange {
            recipient,
            values: None,
            session: SessionChange::End,
        });
        Ok(change)
    });
    done.await.unwrap();
}

#[tokio::test]
async fn the_recipients_own_words_come_first() {
    let s = signing().await;
    let mut ann = signer(1, 1);
    ann["emailNotification"] = json!({"emailSubject": "Yours", "emailBody": "Dear Ann"});
    s.sent(vec![ann, signer(2, 1)]).await;
    let mut mails = s.mails().await;
    mails.sort_by(|a, b| a.to.cmp(&b.to));
    assert_eq!(mails[0].subject, "Yours");
    assert!(mails[0].text.contains("Dear Ann") && !mails[0].text.contains("Please read"));
    assert_eq!(mails[1].subject, "The lease");
}

#[tokio::test]
async fn giving_up_is_recorded() {
    let s = signing().await;
    let envelope = s.sent(vec![signer(1, 1)]).await;
    let job = s.jobs().await.remove(0);
    assert_eq!((job.attempts, job.max_attempts), (1, 12));
    s.mailer.answer(refused());
    let failed = s.work(&job).await;
    assert_eq!(failed, Err(JobFailure::Permanent("refused".to_owned())));
    assert_eq!(status(&s, &job).await, MailStatus::Failed);
    let failure = [event("mail_failed", "invitation", Some("1"))];
    assert_eq!(events(&s, envelope).await, failure);

    let envelope = s.sent(vec![signer(1, 1)]).await;
    let mut job = s.jobs().await.remove(0);
    for attempt in 1..=12 {
        assert_eq!(status(&s, &job).await, MailStatus::Queued);
        assert!(events(&s, envelope).await.is_empty());
        job.attempts = attempt;
        s.mailer.answer(temporary());
        let failed = s.work(&job).await;
        assert!(matches!(failed, Err(JobFailure::Retry(_))));
    }
    assert_eq!(status(&s, &job).await, MailStatus::Failed);
    assert_eq!(events(&s, envelope).await, failure);
}

#[tokio::test]
async fn a_worker_dies_on_the_last_try() {
    let s = signing().await;
    let envelope = s.sent(vec![signer(1, 1)]).await;
    let job = s.jobs().await.remove(0);
    let now = s.env.clock.now();
    assert_eq!(settle_failed(&s.state, now).await, Ok(0));
    let lease = job.lease.clone().unwrap();
    let store = &s.env.store;
    store.fail_job(job.id, &lease, "died", true).await.unwrap();
    assert_eq!(settle_failed(&s.state, now).await, Ok(1));
    assert_eq!(settle_failed(&s.state, now).await, Ok(0));
    assert_eq!(status(&s, &job).await, MailStatus::Failed);
    assert_eq!(
        events(&s, envelope).await,
        [event("mail_failed", "invitation", Some("1"))]
    );
}

/// A worker that is stopped while it sends, before or after the server has
/// taken the mail, leaves it queued; whoever has the job next sends it.
#[tokio::test]
async fn a_stopped_worker_loses_no_mail() {
    struct Hangs {
        takes: bool,
        taken: Mutex<Vec<Message>>,
        reached: Notify,
    }
    #[async_trait]
    impl Mailer for Hangs {
        fn message_id(&self, mail: Uuid) -> String {
            format!("{mail}@example.test")
        }
        async fn send(&self, message: &Message) -> Result<(), MailError> {
            if self.takes {
                self.taken.lock().unwrap().push(message.clone());
            }
            self.reached.notify_one();
            std::future::pending().await
        }
    }
    let s = signing().await;
    for takes in [false, true] {
        let envelope = s.sent(vec![signer(1, 1)]).await;
        let job = s.jobs().await.remove(0);
        let hangs = Hangs {
            takes,
            taken: Mutex::default(),
            reached: Notify::new(),
        };
        {
            let run = deliver::run(&s.state, &hangs, &job, s.env.clock.now());
            tokio::pin!(run);
            tokio::select! {
                _ = &mut run => panic!("it hangs"),
                () = hangs.reached.notified() => {}
            }
        }
        assert_eq!(status(&s, &job).await, MailStatus::Queued);
        assert!(events(&s, envelope).await.is_empty());
        // The worker is gone, and its lease runs out.
        assert!(s.jobs().await.is_empty());
        let (short, token) = (StdDuration::from_millis(100), job.lease.clone().unwrap());
        let store = &s.env.store;
        store.heartbeat(job.id, &token, short).await.unwrap();
        tokio::time::sleep(short * 2).await;
        let next = s.jobs().await.remove(0);
        assert_eq!((next.id, next.attempts), (job.id, 2));
        s.deliver(&next).await.unwrap();
        let sent = s.mailer.take();
        assert_eq!(sent.len(), 1);
        let id = format!("{}@example.test", mail_id(&job));
        assert_eq!(sent[0].message_id, id);
        let taken = hangs.taken.lock().unwrap().clone();
        for first in &taken {
            assert_eq!(first.message_id, id);
            assert_eq!(
                s.open("link", &token_in(first)).await.status,
                StatusCode::CREATED
            );
        }
        assert_eq!(status(&s, &job).await, MailStatus::Sent);
        assert_eq!(events(&s, envelope).await.len(), 1);
    }
}

/// The void is worked on before the invitation: whoever was never invited isn't
/// told that it is over. Nor is anyone whose invitation was refused, but who may
/// have got it is.
#[tokio::test]
async fn no_end_for_whoever_was_not_invited() {
    let s = signing().await;
    for how in ["void", "decline"] {
        for (what, answer, invited) in [
            ("queued", None, false),
            ("busy", Some(temporary()), false),
            ("refused", Some(refused()), false),
            ("unknown", Some(unknown()), true),
        ] {
            let what = format!("{how} {what}");
            let envelope = s.sent(vec![signer(1, 1), signer(2, 1)]).await;
            let invitations = s.jobs().await;
            assert_eq!(invitations.len(), 2);
            if let Some(answer) = &answer {
                for job in &invitations {
                    s.mailer.answer(answer.clone());
                    assert!(s.work(job).await.is_err());
                }
                assert_eq!(s.mailer.take().len(), 2);
            }
            let wanted: &[&str] = match (how, invited) {
                ("void", false) => &[],
                ("void", true) => &["signer1@example.test", "signer2@example.test"],
                (_, false) => &["admin-a@example.test"],
                (_, true) => &["admin-a@example.test", "signer2@example.test"],
            };
            match how {
                "void" => s.void(envelope).await,
                _ => decline(&s, envelope, "No").await,
            }
            let mut told: Vec<_> = s.mails().await.into_iter().map(|m| m.to).collect();
            told.sort_unstable();
            assert_eq!(told, wanted, "{what}");
            let ended = match answer {
                Some(Err(MailError::Permanent(_))) => MailStatus::Failed,
                _ => MailStatus::Dropped,
            };
            for job in &invitations {
                s.deliver(job).await.unwrap();
                assert_eq!(status(&s, job).await, ended, "{what}");
            }
            assert!(s.mailer.take().is_empty());
        }
    }
}

fn refuse(s: &Signing, mail: Option<Uuid>) {
    *s.env.faults.fail_finish_mail.lock().unwrap() = mail;
}

/// The server took it at the last attempt and that could not be recorded: the
/// trail never says that it failed.
#[tokio::test]
async fn a_mail_that_was_taken_has_not_failed() {
    let s = signing().await;
    let envelope = s.sent(vec![signer(1, 1)]).await;
    let mut job = s.jobs().await.remove(0);
    job.attempts = job.max_attempts;
    refuse(&s, Some(mail_id(&job)));
    let ended = s.deliver(&job).await;
    assert!(matches!(ended, Err(JobFailure::Retry(_))));
    assert_eq!(s.mailer.take().len(), 1);
    refuse(&s, None);
    assert_eq!(status(&s, &job).await, MailStatus::Queued);
    assert!(events(&s, envelope).await.is_empty());

    let lease = job.lease.clone().unwrap();
    let store = &s.env.store;
    store.fail_job(job.id, &lease, "x", true).await.unwrap();
    let now = s.env.clock.now();
    assert_eq!(settle_failed(&s.state, now).await, Ok(1));
    assert_eq!(settle_failed(&s.state, now).await, Ok(0));
    assert_eq!(status(&s, &job).await, MailStatus::Failed);
    let unknown = [event("mail_unconfirmed", "invitation", Some("1"))];
    assert_eq!(events(&s, envelope).await, unknown);
}

/// What is known of one attempt at a mail.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Attempt {
    /// Taken, and recorded.
    Taken,
    /// Taken, which could not be recorded.
    Unrecorded,
    /// The worker died between the start and the result.
    Died,
    Unknown,
    Busy,
    Refused,
}

async fn attempt(s: &Signing, job: &Job, how: Attempt) {
    if how == Attempt::Died {
        let mut tx = s.env.store.begin().await.unwrap();
        assert!(tx.begin_mail(mail_id(job)).await.unwrap());
        return tx.commit().await.unwrap();
    }
    s.mailer.answer(match how {
        Attempt::Unknown => unknown(),
        Attempt::Busy => temporary(),
        Attempt::Refused => refused(),
        _ => Ok(()),
    });
    if how == Attempt::Unrecorded {
        refuse(s, Some(mail_id(job)));
    }
    let done = s.work(job).await;
    assert_eq!(done.is_ok(), how == Attempt::Taken, "{how:?}: {done:?}");
    refuse(s, None);
    assert_eq!(s.mailer.take().len(), 1);
}

/// A refusal says nothing of the attempts before it: if one of them may have
/// been taken, the mail may have arrived.
#[tokio::test]
async fn a_doubt_outlives_a_refusal() {
    use Attempt::{Busy, Died, Refused, Taken, Unknown, Unrecorded};
    let s = signing().await;
    // The last of each is the job's last attempt, or refused for good.
    let cases: [(&[Attempt], &str); 13] = [
        (&[Unrecorded, Refused], "mail_unconfirmed"),
        (&[Unrecorded, Busy], "mail_unconfirmed"),
        (&[Busy, Unrecorded, Busy, Refused], "mail_unconfirmed"),
        (&[Unknown, Refused], "mail_unconfirmed"),
        (&[Unknown, Busy], "mail_unconfirmed"),
        (&[Busy, Unknown], "mail_unconfirmed"),
        (&[Died, Refused], "mail_unconfirmed"),
        (&[Died, Busy], "mail_unconfirmed"),
        (&[Unknown], "mail_unconfirmed"),
        (&[Unrecorded, Unknown, Taken], "mail_sent"),
        (&[Busy, Busy], "mail_failed"),
        (&[Busy, Refused], "mail_failed"),
        (&[Refused], "mail_failed"),
    ];
    for (attempts, wanted) in cases {
        let envelope = s.sent(vec![signer(1, 1)]).await;
        let mut job = s.jobs().await.remove(0);
        for (n, how) in attempts.iter().enumerate() {
            assert!(events(&s, envelope).await.is_empty(), "{attempts:?}");
            assert_eq!(status(&s, &job).await, MailStatus::Queued);
            // One that is refused for good is a middle one.
            if n + 1 == attempts.len() && *how != Refused {
                job.attempts = job.max_attempts;
            }
            attempt(&s, &job, *how).await;
        }
        let wanted = [event(wanted, "invitation", Some("1"))];
        assert_eq!(events(&s, envelope).await, wanted, "{attempts:?}");
        // Nobody works on it again.
        s.deliver(&job).await.unwrap();
        assert!(s.mailer.take().is_empty());
        assert_eq!(events(&s, envelope).await, wanted, "{attempts:?}");
    }
}

/// The envelope is voided before the next attempt. The mail goes, but what may
/// have arrived isn't kept from the trail.
#[tokio::test]
async fn a_doubtful_mail_is_not_dropped_silently() {
    use Attempt::{Busy, Died, Unknown, Unrecorded};
    let s = signing().await;
    for (how, told) in [
        (Unrecorded, true),
        (Died, true),
        (Unknown, true),
        (Busy, false),
    ] {
        let envelope = s.sent(vec![signer(1, 1)]).await;
        let job = s.jobs().await.remove(0);
        attempt(&s, &job, how).await;
        s.void(envelope).await;
        if told {
            // Both or neither.
            refuse(&s, Some(mail_id(&job)));
            assert!(s.deliver(&job).await.is_err(), "{how:?}");
            refuse(&s, None);
            assert_eq!(status(&s, &job).await, MailStatus::Queued);
            assert!(events(&s, envelope).await.is_empty(), "{how:?}");
        }
        for _ in 0..2 {
            s.deliver(&job).await.unwrap();
            assert_eq!(status(&s, &job).await, MailStatus::Dropped);
            let event = event("mail_unconfirmed", "invitation", Some("1"));
            let wanted: &[_] = if told { &[event] } else { &[] };
            assert_eq!(events(&s, envelope).await, wanted, "{how:?}");
        }
        assert!(s.mailer.take().is_empty());
        let void: Vec<_> = s.mails().await.into_iter().map(|m| m.to).collect();
        assert_eq!(void.len(), usize::from(told), "{how:?}");
    }
}

/// The refusal is recorded though the end of the mail can't be.
#[tokio::test]
async fn a_refusal_is_known_before_the_end() {
    let s = signing().await;
    let envelope = s.sent(vec![signer(1, 1)]).await;
    let job = s.jobs().await.remove(0);
    s.mailer.answer(refused());
    let failed = s.deliver(&job).await;
    assert!(matches!(failed, Err(JobFailure::Permanent(_))));
    // Whoever runs a job doesn't end its mail.
    assert_eq!(status(&s, &job).await, MailStatus::Queued);
    let now = s.env.clock.now();
    assert_eq!(settle(&s.state, &job, now).await, Ok(false));
    assert!(events(&s, envelope).await.is_empty());

    let lease = job.lease.clone().unwrap();
    let store = &s.env.store;
    store.fail_job(job.id, &lease, "x", true).await.unwrap();
    refuse(&s, Some(mail_id(&job)));
    assert!(settle(&s.state, &job, now).await.is_err());
    refuse(&s, None);
    assert!(events(&s, envelope).await.is_empty());
    // By whoever comes first.
    assert_eq!(settle(&s.state, &job, now).await, Ok(true));
    assert_eq!(settle_failed(&s.state, now).await, Ok(0));
    let failure = [event("mail_failed", "invitation", Some("1"))];
    assert_eq!(events(&s, envelope).await, failure);
}

/// A mail server that says when it has a mail, and answers when it is told to.
struct Slow {
    reached: Notify,
    answer: tokio::sync::Mutex<oneshot::Receiver<Result<(), MailError>>>,
}

impl Slow {
    fn new() -> (Slow, oneshot::Sender<Result<(), MailError>>) {
        let (tell, answer) = oneshot::channel();
        let slow = Slow {
            reached: Notify::new(),
            answer: tokio::sync::Mutex::new(answer),
        };
        (slow, tell)
    }
}

#[async_trait]
impl Mailer for Slow {
    fn message_id(&self, mail: Uuid) -> String {
        format!("{mail}@example.test")
    }
    async fn send(&self, _: &Message) -> Result<(), MailError> {
        self.reached.notify_one();
        (&mut *self.answer.lock().await).await.unwrap()
    }
}

/// Claims the mail job that is due, for a worker that loses its lease.
async fn job_for_a_moment(s: &Signing) -> Job {
    let lease = StdDuration::from_millis(100);
    let claimed = s.env.store.claim_jobs("a", &[DELIVER_MAIL_KIND], 1, lease);
    let job = claimed.await.unwrap().remove(0);
    tokio::time::sleep(lease * 2).await;
    job
}

/// Lets `run` go on until `slow` has the mail.
async fn sending<T: std::fmt::Debug>(mut run: impl Future<Output = T> + Unpin, slow: &Slow) {
    tokio::select! {
        done = &mut run => panic!("it waits: {done:?}"),
        () = slow.reached.notified() => {}
    }
}

/// The first worker has lost its lease and is refused, for good or at the last
/// attempt. The mail is the second one's, before it starts and while it sends.
#[tokio::test]
async fn whoever_lost_the_job_ends_no_mail() {
    let s = signing().await;
    let now = s.env.clock.now();
    for answer in [refused(), temporary()] {
        for second_sends in [false, true] {
            let what = format!("{answer:?} {second_sends}");
            let envelope = s.sent(vec![signer(1, 1)]).await;
            let mut first = job_for_a_moment(&s).await;
            first.attempts = first.max_attempts;
            let ((slow_1, tell_1), (slow_2, tell_2)) = (Slow::new(), Slow::new());
            let mut run_1 = Box::pin(deliver::run(&s.state, &slow_1, &first, now));
            sending(&mut run_1, &slow_1).await;
            let second = s.jobs().await.remove(0);
            assert_eq!(second.id, first.id);
            let mut run_2 = Box::pin(deliver::run(&s.state, &slow_2, &second, now));
            if second_sends {
                sending(&mut run_2, &slow_2).await;
            }

            tell_1.send(answer.clone()).unwrap();
            assert!(run_1.await.is_err(), "{what}");
            let lease = first.lease.as_deref().unwrap();
            let lost = s.env.store.fail_job(first.id, lease, "x", true).await;
            assert!(matches!(lost, Err(StoreError::LeaseLost)));
            assert!(events(&s, envelope).await.is_empty(), "{what}");

            if !second_sends {
                sending(&mut run_2, &slow_2).await;
            }
            tell_2.send(Ok(())).unwrap();
            run_2.await.unwrap();
            let sent = [event("mail_sent", "invitation", Some("1"))];
            assert_eq!(events(&s, envelope).await, sent, "{what}");
            assert_eq!(status(&s, &first).await, MailStatus::Sent);
        }
    }
}

/// The mail server takes the mail of a worker that has lost its job, after the
/// mail was dropped or given up in doubt, or sent by another: the trail has it,
/// once, and they count as invited.
#[tokio::test]
async fn a_mail_that_was_taken_late_was_sent() {
    let s = signing().await;
    let unknown = event("mail_unconfirmed", "invitation", Some("1"));
    let sent = event("mail_sent", "invitation", Some("1"));
    for (how, wanted) in [
        ("dropped", vec![unknown.clone(), sent.clone()]),
        ("given up", vec![unknown, sent.clone()]),
        ("sent", vec![sent]),
    ] {
        let envelope = s.sent(vec![signer(1, 1)]).await;
        let first = job_for_a_moment(&s).await;
        let (slow, tell) = Slow::new();
        let mut run = Box::pin(deliver::run(&s.state, &slow, &first, s.env.clock.now()));
        sending(&mut run, &slow).await;
        let mut second = s.jobs().await.remove(0);
        match how {
            "dropped" => {
                s.void(envelope).await;
                s.work(&second).await.unwrap();
                assert_eq!(status(&s, &first).await, MailStatus::Dropped);
            }
            "given up" => {
                second.attempts = second.max_attempts;
                s.mailer.answer(temporary());
                assert!(s.work(&second).await.is_err());
                assert_eq!(status(&s, &first).await, MailStatus::Failed);
            }
            _ => s.work(&second).await.unwrap(),
        }
        tell.send(Ok(())).unwrap();
        run.await.unwrap();
        assert_eq!(events(&s, envelope).await, wanted, "{how}");
        assert_eq!(status(&s, &first).await, MailStatus::Sent, "{how}");
        s.mailer.take();
        if how != "dropped" {
            s.void(envelope).await;
        }
        let told: Vec<_> = s.mails().await.into_iter().map(|m| m.to).collect();
        assert_eq!(told, ["signer1@example.test"], "{how}");
    }
}

/// The sender removes the recipient while the mail server has their mail: the
/// trail says that it may have arrived, unless the removal is rolled back.
#[tokio::test]
async fn a_removal_that_fails_says_nothing() {
    let s = signing().await;
    let envelope = s.sent(vec![signer(1, 1), signer(2, 2)]).await;
    let job = s.jobs().await.remove(0);
    let (slow, tell) = Slow::new();
    let mut run = Box::pin(deliver::run(&s.state, &slow, &job, s.env.clock.now()));
    sending(&mut run, &slow).await;

    s.env.faults.set_commit(CommitMode::Fail);
    let path = format!("/envelopes/{envelope}/recipients/1");
    let path = account_path(s.env.a.id, &path);
    let token = Some(s.token.as_str());
    let removed = s
        .env
        .send(REST_HOST, Method::DELETE, &path, token, Some(&json!(null)));
    assert_eq!(removed.await.0, StatusCode::INTERNAL_SERVER_ERROR);
    s.env.faults.set_commit(CommitMode::Pass);
    assert!(events(&s, envelope).await.is_empty());
    assert_eq!(status(&s, &job).await, MailStatus::Queued);

    tell.send(Ok(())).unwrap();
    run.await.unwrap();
    let sent = [event("mail_sent", "invitation", Some("1"))];
    assert_eq!(events(&s, envelope).await, sent);
}

/// One mail that can't be settled doesn't keep the others.
#[tokio::test]
async fn one_bad_mail_keeps_no_other() {
    let s = signing().await;
    s.sent(vec![signer(1, 1), signer(2, 1)]).await;
    let jobs = s.jobs().await;
    for job in &jobs {
        let lease = job.lease.clone().unwrap();
        let store = &s.env.store;
        store.fail_job(job.id, &lease, "x", true).await.unwrap();
    }
    let now = s.env.clock.now();
    // The one that is worked on first.
    let bad = jobs.iter().map(mail_id).min().unwrap();
    refuse(&s, Some(bad));
    assert_eq!(settle_failed(&s.state, now).await, Ok(1));
    for job in &jobs {
        let wanted = match mail_id(job) == bad {
            true => MailStatus::Queued,
            false => MailStatus::Failed,
        };
        assert_eq!(status(&s, job).await, wanted);
    }
    refuse(&s, None);
    assert_eq!(settle_failed(&s.state, now).await, Ok(1));
}

#[tokio::test]
async fn a_resend_makes_another_link() {
    let s = signing().await;
    let envelope = s.sent(vec![signer(1, 1)]).await;
    let first = s.invitation().await;
    let path = format!("/envelopes/{envelope}?resend_envelope=true");
    s.rest(Method::PUT, &path, &json!({})).await;
    let second = s.invitation().await;
    assert_ne!(first, second);
    for token in [first, second] {
        assert_eq!(s.open("link", &token).await.status, StatusCode::CREATED);
    }
    let viewer = s.env.admin_viewer();
    let mut tx = s.env.store.begin().await.unwrap();
    let row = tx
        .get_envelope(
            s.env.a.id,
            envelope,
            &viewer,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await;
    assert_eq!(row.unwrap().unwrap().status, EnvelopeStatus::Sent);
}
