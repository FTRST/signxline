//! What the workers do for the signing beside the mails. The signing itself is
//! tested in `signxline-signing`, and that `serve` sends the mails in
//! `logs_signing.rs`.

mod common;

use std::time::Duration;

use axum::http::Method;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::rest::{Rest, rest};
use serde_json::json;
use signxline::worker::{CleanupHandler, JobHandler, WorkerPool, handlers, mail_handlers};
use signxline_core::mail::MailKind;
use signxline_core::{EnvelopeId, UserId};
use signxline_mail::{Driver, EmailConfig, Tls};
use signxline_store::{
    CodeAttempt, DELIVER_MAIL_KIND, LinkUse, MailRow, MailStatus, MailTarget, NewJob, SessionGrant,
    SigningLinkRow, Viewer,
};
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Links that have expired go, and a mail whose worker died is given up.
#[tokio::test]
async fn the_clean_up_covers_signing() {
    let e = rest(|_| {}).await;
    let envelope = json!({
        "status": "sent",
        "emailSubject": "Lease",
        "documents": [{
            "documentId": "1",
            "name": "a.pdf",
            "documentBase64": STANDARD.encode(common::pdf_noting("x")),
        }],
        "recipients": {"signers": [{
            "recipientId": "1", "name": "Ben", "email": "ben@example.test",
        }]},
    });
    let made = e.call(Method::POST, "/envelopes", envelope).await;
    let envelope = made["envelopeId"].as_str().unwrap().parse().unwrap();
    let store = &e.app.store;

    let claimed = store.claim_jobs("w", &[DELIVER_MAIL_KIND], 1, Duration::from_secs(60));
    let job = claimed.await.unwrap().remove(0);
    let lease = job.lease.clone().unwrap();
    store.fail_job(job.id, &lease, "died", true).await.unwrap();

    let now = OffsetDateTime::now_utc();
    let anyone = Viewer::new(UserId::new(), true);
    let mut tx = store.begin().await.unwrap();
    let rows = tx
        .recipients(
            e.account,
            &anyone,
            envelope,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    for (hash, left) in [([1; 32], -1), ([2; 32], 1)] {
        let link = SigningLinkRow {
            member: None,
            token_hash: hash,
            guid: rows[0].recipient_id_guid,
            link_version: rows[0].link_version,
            created_at: now - time::Duration::days(120),
            expires_at: now + time::Duration::hours(left),
        };
        tx.insert_signing_link(&link).await.unwrap();
    }
    tx.commit().await.unwrap();

    CleanupHandler.run(&e.app, &job).await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let id: Uuid = job.payload["mail"].as_str().unwrap().parse().unwrap();
    let mail = tx.mail(id).await.unwrap().unwrap();
    assert_eq!(mail.status, MailStatus::Failed);
    // As of a time at which both held: the one that is unknown is deleted.
    let then = now - time::Duration::days(1);
    for (hash, kept) in [([1; 32], false), ([2; 32], true)] {
        let used = tx.open_signing_link(hash, Uuid::new_v4(), [9; 32], then);
        let found = !matches!(used.await.unwrap(), LinkUse::Unknown);
        assert_eq!(found, kept);
    }
}

/// The clean-up deletes the console's access rows older than
/// `console.access_retention_days`, here a week instead of the default year.
#[tokio::test]
async fn the_clean_up_keeps_console_rows_for_their_days() {
    let e = rest(|config| config.console.access_retention_days = 7).await;
    let store = &e.app.store;
    let now = OffsetDateTime::now_utc();
    let mut tx = store.begin().await.unwrap();
    for days in [8, 6] {
        let row = signxline_store::ConsoleAccess {
            owner: None,
            client: None,
            visit_kind: None,
            envelope: None,
            affected_ids: Vec::new(),
            version: None,
            request_id: None,
            at: now - time::Duration::days(days),
            kind: "login",
            outcome: "denied",
            actor: None,
            account: None,
        };
        tx.append_console_access(&row).await.unwrap();
    }
    tx.enqueue_job(NewJob {
        kind: signxline::worker::CLEANUP_KIND.to_owned(),
        payload: json!({}),
        ..NewJob::default()
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let kinds = [signxline::worker::CLEANUP_KIND];
    let claimed = store.claim_jobs("w", &kinds, 1, Duration::from_secs(60));
    let job = claimed.await.unwrap().remove(0);

    CleanupHandler.run(&e.app, &job).await.unwrap();

    // What is left, deleted now: only the row of six days ago.
    let mut tx = store.begin().await.unwrap();
    let later = now + time::Duration::days(1);
    assert_eq!(tx.delete_console_access(later).await.unwrap(), 1);
    tx.rollback().await.unwrap();
}

/// The server stopped during the fifth check, and nobody comes back: a worker
/// tells of the lock without waiting for the hour.
#[tokio::test]
async fn a_worker_finds_a_lost_lock() {
    let e = rest(|_| {}).await;
    let envelope = json!({
        "status": "sent",
        "emailSubject": "Lease",
        "documents": [{
            "documentId": "1",
            "name": "a.pdf",
            "documentBase64": STANDARD.encode(common::pdf_noting("x")),
        }],
        "recipients": {"signers": [{
            "recipientId": "1", "name": "Ben", "email": "ben@example.test",
            "accessCode": "right",
        }]},
    });
    let made = e.call(Method::POST, "/envelopes", envelope).await;
    let envelope = made["envelopeId"].as_str().unwrap().parse().unwrap();
    let store = &e.app.store;
    let anyone = Viewer::new(UserId::new(), true);
    let then = OffsetDateTime::now_utc() - time::Duration::minutes(2);
    let mut tx = store.begin().await.unwrap();
    let rows = tx
        .recipients(
            e.account,
            &anyone,
            envelope,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    let link = SigningLinkRow {
        member: None,
        token_hash: [1; 32],
        guid: rows[0].recipient_id_guid,
        link_version: rows[0].link_version,
        created_at: then,
        expires_at: then + time::Duration::days(1),
    };
    tx.insert_signing_link(&link).await.unwrap();
    let (session, secret_hash) = (Uuid::new_v4(), [2; 32]);
    let used = tx.open_signing_link([1; 32], session, secret_hash, then);
    let LinkUse::Opened(_, at) = used.await.unwrap() else {
        panic!("it opens");
    };
    let grant = SessionGrant {
        member: None,
        hold: None,
        session,
        secret_hash,
        at,
    };
    for _ in 0..5 {
        let tried = tx.begin_code_attempt(&grant, Duration::from_secs(1200), then);
        assert!(matches!(tried.await.unwrap(), CodeAttempt::Allowed { .. }));
    }
    tx.commit().await.unwrap();

    let stop = CancellationToken::new();
    let pool = WorkerPool::new(e.app.clone(), handlers(&e.app.config.api), 2);
    let run = tokio::spawn(pool.run(stop.clone()));
    let mut told = 0;
    for _ in 0..100 {
        let mut tx = store.begin().await.unwrap();
        let trail = tx
            .audit_events(
                e.account,
                &anyone,
                envelope,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap();
        let locked = trail
            .iter()
            .filter(|r| r.record.action == "recipient_locked");
        told = locked.count();
        if told > 0 {
            break;
        }
        drop(tx);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    stop.cancel();
    run.await.unwrap();
    assert_eq!(told, 1);
}

/// An envelope that is out, and the ID of its invitation, whose job may run
/// once. Its own job is done.
async fn last_try(e: &Rest) -> (EnvelopeId, Uuid) {
    let envelope = json!({
        "status": "sent",
        "emailSubject": "Lease",
        "documents": [{
            "documentId": "1",
            "name": "a.pdf",
            "documentBase64": STANDARD.encode(common::pdf_noting("x")),
        }],
        "recipients": {"signers": [{
            "recipientId": "1", "name": "Ben", "email": "ben@example.test",
        }]},
    });
    let made = e.call(Method::POST, "/envelopes", envelope).await;
    let envelope = made["envelopeId"].as_str().unwrap().parse().unwrap();
    let store = &e.app.store;
    let claimed = store.claim_jobs("w", &[DELIVER_MAIL_KIND], 1, Duration::from_secs(60));
    let job = claimed.await.unwrap().remove(0);
    let lease = job.lease.clone().unwrap();
    store.complete_job(job.id, &lease).await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let anyone = Viewer::new(UserId::new(), true);
    let rows = tx
        .recipients(
            e.account,
            &anyone,
            envelope,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    let mail = MailRow {
        whatsapp: false,
        channel: signxline_core::mail::Channel::Email,
        notice: None,
        carries_warning: false,
        id: Uuid::new_v4(),
        to: MailTarget::Recipient(rows[0].recipient_id_guid),
        kind: MailKind::Invitation,
        status: MailStatus::Queued,
    };
    tx.insert_mail(&mail).await.unwrap();
    tx.enqueue_job(NewJob {
        kind: DELIVER_MAIL_KIND.to_owned(),
        payload: json!({"mail": mail.id}),
        max_attempts: 1,
        ..NewJob::default()
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    (envelope, mail.id)
}

/// Runs `pool` until the mail has failed, and returns the trail's word on it.
async fn until_failed(e: &Rest, pool: WorkerPool, envelope: EnvelopeId, mail: Uuid) -> Vec<String> {
    let stop = CancellationToken::new();
    let run = tokio::spawn(pool.run(stop.clone()));
    let store = &e.app.store;
    let anyone = Viewer::new(UserId::new(), true);
    for _ in 0..200 {
        let mut tx = store.begin().await.unwrap();
        let row = tx.mail(mail).await.unwrap().unwrap();
        drop(tx);
        if row.status == MailStatus::Failed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    stop.cancel();
    run.await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let trail = tx
        .audit_events(
            e.account,
            &anyone,
            envelope,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    let actions = trail.into_iter().map(|r| r.record.action);
    actions.filter(|a| a.starts_with("mail_")).collect()
}

/// The pool that sends a mail ends it once its job has failed. No clean-up runs
/// here.
#[tokio::test]
async fn a_failed_job_ends_its_mail_at_once() {
    // Nobody listens there.
    let e = rest(|config| {
        config.email = Some(EmailConfig {
            driver: Driver::Smtp,
            from: Some("sign@example.test".to_owned()),
            host: Some("127.0.0.1".to_owned()),
            port: Some(1),
            tls: Tls::None,
            ..EmailConfig::dev()
        });
    })
    .await;
    let (envelope, mail) = last_try(&e).await;
    let pool = WorkerPool::new(e.app.clone(), mail_handlers(&e.app).unwrap(), 1);
    let told = until_failed(&e, pool, envelope, mail).await;
    assert_eq!(told, ["mail_failed"]);
}

/// Its worker died: the other pool ends the mail without waiting for the hour.
#[tokio::test]
async fn a_worker_ends_a_dead_ones_mail() {
    let e = rest(|_| {}).await;
    let (envelope, mail) = last_try(&e).await;
    let store = &e.app.store;
    let claimed = store.claim_jobs("w", &[DELIVER_MAIL_KIND], 1, Duration::from_secs(60));
    let job = claimed.await.unwrap().remove(0);
    let lease = job.lease.clone().unwrap();
    store.fail_job(job.id, &lease, "died", true).await.unwrap();
    let pool = WorkerPool::new(e.app.clone(), handlers(&e.app.config.api), 1);
    let told = until_failed(&e, pool, envelope, mail).await;
    assert_eq!(told, ["mail_failed"]);
}
