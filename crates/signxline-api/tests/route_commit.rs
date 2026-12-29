mod common;
use axum::http::Method;
use common::*;
use serde_json::json;
use signxline_api::write::{Fresh, Target, Writer};
use signxline_core::{EnvelopeId, mail::MailKind, workflow::RoutePhase};
use signxline_store::{CONNECT_DELIVER_KIND, DeliveryRow, DeliveryStatus};
use std::time::Duration;

on_both_databases! {failed_prepare, waiting_expiry, failed_controls, fixed_version_retry, profile_retry, password_change, armed_edit, parallel_skip, lost_finalize, changed_input, losing_trial, plain_send,}

async fn draft(e: &Env, token: &str) -> EnvelopeId {
    let body = json!({
        "status":"created",
        "documents":[inline_doc(1,&pdf::letter_hello())],
        "recipients":{"signers":[person(1,1)]},
        "eventNotification":{
            "url":"https://own.example.test/",
            "events":["recipient-sent","envelope-sent"],
            "eventData":{"version":"restv2.1"}
        }
    });
    e.create_envelope(token, &body).await
}

async fn seed(e: &common::Env, sql: &'static str) {
    if let Ok(url) = POSTGRES.try_with(Clone::clone) {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::raw_sql(sql).execute(&pool).await.unwrap();
        pool.close().await;
    } else {
        let url = format!(
            "sqlite://{}",
            e.blob_dir.parent().unwrap().join("db.sqlite").display()
        );
        let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
        sqlx::raw_sql(sql).execute(&pool).await.unwrap();
        pool.close().await;
    }
}

async fn gate(e: &Env) {
    seed(e,r#"UPDATE envelope SET policy_version=1;
 INSERT INTO workflow(envelope_id,generation,definition,phase,manual_hold,schedule_ready,visibility_enabled)
 SELECT id,1,'{"version":1}', 'draft',false,false,false FROM envelope;
 INSERT INTO workflow_step(envelope_id,step_id,routing_order,rule,status)
 SELECT id,'first',1,'{"version":1}','pending' FROM envelope;"#).await;
}

async fn parallel_skip() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(
            &token,
            &json!({
                "status":"sent","documents":[inline_doc(1,&pdf::letter_hello())],
                "recipients":{"signers":[person(1,1),person(2,1)]}
            }),
        )
        .await;
    seed(&e,r#"
        INSERT INTO workflow_step(envelope_id,step_id,routing_order,rule,status,triggered_at,completed_at)
        SELECT id,'first',1,'{"version":1,"skippedRecipientId":1}','released',1,1 FROM envelope;
        UPDATE recipient SET status='created' WHERE recipient_id=1;"#).await;
    let writer = Writer::user(e.a.clone(), e.admin_viewer(), "Admin".into());
    let t = Target::new(&e.api, &writer, id, None);
    for done in [false, true] {
        if done {
            seed(
                &e,
                "UPDATE recipient SET status='completed' WHERE recipient_id=2",
            )
            .await;
        }
        let f = Fresh::load(&t).await.unwrap();
        assert_eq!(f.state().route_plan.skipped, [1].into());
        assert_eq!(f.state().all_acted(), done);
        let mut tx = e.store.begin().await.unwrap();
        assert_eq!(
            tx.completion_candidates(10)
                .await
                .unwrap()
                .contains(&(id, f.envelope.version)),
            done
        );
        tx.rollback().await.unwrap();
    }
}

async fn lost_finalize() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token).await;
    gate(&e).await;
    let got = e
        .on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            id,
            "",
            &token,
            Some(&json!({"status":"sent"})),
        )
        .await;
    assert!(got.0.is_success(), "{got:?}");
    let writer = Writer::user(e.a.clone(), e.admin_viewer(), "Admin".into());
    let t = Target::new(&e.api, &writer, id, None);
    let f = Fresh::load(&t).await.unwrap();
    assert_eq!(f.state().route_plan.phase, RoutePhase::Waiting(1));
    assert_eq!(
        f.policy().unwrap().unwrap().current_step_id.as_deref(),
        Some("first")
    );
    assert!(e.faults.mails().is_empty());
    let audit = e.audit_records(id).await;
    let trigger = audit.last().unwrap();
    assert_eq!(trigger.action, "workflow_trigger");
    assert_eq!(trigger.details["step_id"], "first");
    let mut tx = e.store.begin().await.unwrap();
    let steps = tx.load_steps(e.a.id, id).await.unwrap();
    assert_eq!(
        steps[0].triggered_at,
        Some((t0().unix_timestamp_nanos() / 1_000_000) as i64)
    );
    assert!(tx.load_steps(e.b.id, id).await.unwrap().is_empty());
    assert!(tx.save_steps(e.b.id, id, 2, &[]).await.is_err());
    assert!(tx.save_steps(e.a.id, id, 1, &[]).await.is_err());
    tx.rollback().await.unwrap();
    for (sql, want) in [
        ("UPDATE recipient SET status='completed'", false),
        (
            "UPDATE workflow SET phase='routing',current_step_id=NULL; UPDATE workflow_step SET status='released',completed_at=triggered_at",
            true,
        ),
        ("UPDATE recipient SET status='created'", false),
        ("UPDATE workflow_step SET status='skipped'", true),
    ] {
        seed(&e, sql).await;
        let f = Fresh::load(&t).await.unwrap();
        assert_eq!(f.state().all_acted(), want);
        let mut tx = e.store.begin().await.unwrap();
        assert_eq!(
            tx.completion_candidates(10)
                .await
                .unwrap()
                .contains(&(id, f.envelope.version)),
            want
        );
        tx.rollback().await.unwrap();
    }
}

async fn plain_send() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token).await;
    let before = e.read_envelope(id).await;
    let got = e
        .on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            id,
            "",
            &token,
            Some(&json!({"status":"sent"})),
        )
        .await;
    assert!(got.0.is_success(), "{got:?}");
    assert_eq!(e.read_envelope(id).await.version, before.version + 1);
    assert_eq!(
        e.audit_records(id)
            .await
            .iter()
            .map(|a| a.action.as_str())
            .collect::<Vec<_>>(),
        ["create", "send"]
    );
    let mails = e.faults.mails();
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].kind, MailKind::Invitation);
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.workflow(e.a.id, id)
            .await
            .unwrap()
            .unwrap()
            .expires_at
            .is_some()
    );
    tx.rollback().await.unwrap();
    let events = drain(&e)
        .await
        .iter()
        .map(|d| (d.event.as_str(), d.recipient_id))
        .collect::<Vec<_>>();
    assert_eq!(
        events,
        [("recipient-sent", Some(1)), ("envelope-sent", None)]
    );
}

async fn losing_trial() {
    race(TrialChange::Version).await
}

async fn changed_input() {
    apart(race(TrialChange::Recipient)).await;
    apart(race(TrialChange::CustomField)).await
}

enum TrialChange {
    Version,
    Recipient,
    CustomField,
}

async fn race(change: TrialChange) {
    let custom = matches!(change, TrialChange::CustomField);
    let change_version = matches!(change, TrialChange::Version);
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = if custom {
        e.create_envelope(
            &token,
            &json!({
                "status":"created","documents":[inline_doc(1,&pdf::letter_hello())],
                "recipients":{"signers":[person(1,1)]},
                "customFields":{"textCustomFields":[{"name":"Job","value":"ok"}]}
            }),
        )
        .await
    } else {
        draft(&e, &token).await
    };
    gate(&e).await;
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    let send = json!({"status":"sent"});
    e.renderer
        .gate
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (got, ()) = tokio::join!(
        e.on_envelope(op.clone(), id, "", &token, Some(&send)),
        async {
            e.renderer.entered.notified().await;
            if custom {
                seed(&e, "UPDATE custom_field SET value='\u{10ffff}'").await;
            } else if !change_version {
                // Simulate a changed trial input without moving the envelope version.
                seed(&e, "UPDATE recipient SET name='\u{10ffff}'").await;
            } else {
                let changed = e
                    .on_envelope(
                        op,
                        id,
                        "",
                        &token,
                        Some(&json!({"emailSubject":"\u{10ffff}"})),
                    )
                    .await;
                assert!(changed.0.is_success(), "{changed:?}");
            }
            e.renderer.resume.notify_one();
        }
    );
    assert_code(&got, "PDF_VALIDATION_FAILED");
    let row = e.read_envelope(id).await;
    if change_version {
        assert_eq!(row.email_subject, "\u{10ffff}");
    }
    assert_eq!(row.status.as_str(), "created");
    assert_eq!(e.blob_count(), 1);
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.load_steps(e.a.id, id).await.unwrap()[0]
            .triggered_at
            .is_none()
    );
    assert!(
        tx.envelope_prep(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
        .unwrap()
        .completion_budget
        .is_none()
    );
    tx.rollback().await.unwrap();
    assert!(e.faults.mails().is_empty());
    assert!(
        e.store
            .claim_jobs(
                "w",
                &[CONNECT_DELIVER_KIND],
                100,
                std::time::Duration::from_secs(60)
            )
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        !e.audit_records(id)
            .await
            .iter()
            .any(|a| a.action == "send" || a.action == "workflow_trigger")
    );
}

async fn drain(e: &Env) -> Vec<DeliveryRow> {
    let mut sent = Vec::new();
    loop {
        let lease = Duration::from_secs(3600);
        let kinds = [CONNECT_DELIVER_KIND];
        let jobs = e.store.claim_jobs("w", &kinds, 100, lease).await.unwrap();
        if jobs.is_empty() {
            return sent;
        }
        for job in jobs {
            let account = job.payload["accountId"].as_str().unwrap().parse().unwrap();
            let id = job.payload["deliveryId"].as_str().unwrap().parse().unwrap();
            let mut tx = e.store.begin().await.unwrap();
            sent.push(tx.get_delivery(account, id).await.unwrap().unwrap());
            let ok = DeliveryStatus::Delivered;
            let at = common::t0();
            let done = tx
                .finish_delivery(account, id, ok, Some(200), None, at)
                .await;
            assert!(done.unwrap());
            tx.commit().await.unwrap();
        }
    }
}

async fn profile_retry() {
    create_race("UPDATE app_user SET name='New Name'", 3).await
}
async fn password_change() {
    create_race("UPDATE app_user SET password_hash='changed'", 2).await
}
async fn create_race(sql: &'static str, inserts: usize) {
    use std::sync::atomic::Ordering::SeqCst;
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let body = json!({"status":"sent","documents":[inline_doc(1,&pdf::letter_hello())],"recipients":{"signers":[person(1,1)]}});
    e.renderer.gate.store(true, SeqCst);
    tokio::join!(e.create_envelope(&token, &body), async {
        e.renderer.entered.notified().await;
        seed(&e, sql).await;
        e.renderer.resume.notify_one();
    });
    assert_eq!(e.faults.insert_envelope_calls.load(SeqCst), inserts);
}
async fn armed_edit() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token).await;
    gate(&e).await;
    seed(&e,"UPDATE envelope SET sent_at=created_at; UPDATE workflow SET phase='armed',armed_at=1,send_due=9999999999999").await;
    let got = e
        .on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            id,
            "",
            &token,
            Some(&json!({"emailSubject":"updated"})),
        )
        .await;
    assert_eq!(got.1["errorCode"], "WORKFLOW_UPDATE_NOT_ALLOWED");
    let mut tx = e.store.begin().await.unwrap();
    assert_eq!(
        tx.workflow_at(e.a.id, id, None)
            .await
            .unwrap()
            .unwrap()
            .phase,
        "armed"
    );
}

async fn fixed_version_retry() {
    use signxline_api::write::{Change, Retry, write_envelope};
    use signxline_core::envelope::{Action, apply};
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token).await;
    e.run_jobs().await;
    let version = e.read_envelope(id).await.version;
    let writer = Writer::user(e.a.clone(), e.admin_viewer(), "Admin".into());
    let t = Target::new(&e.api, &writer, id, None);
    e.renderer
        .gate
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let send = write_envelope(&t, Retry::Never { version }, |fresh| {
        Ok(Change::new(
            apply(&fresh.state(), &Action::Send, t0()).unwrap(),
            (),
        ))
    });
    let (result, ()) = tokio::join!(send, async {
        e.renderer.entered.notified().await;
        seed(&e, "UPDATE app_user SET name='Updated'").await;
        e.renderer.resume.notify_one();
    });
    result.unwrap();
    assert_eq!(e.read_envelope(id).await.version, version + 1);
}

async fn waiting_expiry() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token).await;
    gate(&e).await;
    let got = e
        .on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            id,
            "",
            &token,
            Some(&json!({"status":"sent"})),
        )
        .await;
    assert!(got.0.is_success(), "{got:?}");
    seed(
        &e,
        "UPDATE workflow SET expires_at=1800000000000 WHERE phase='waiting'",
    )
    .await;
    let key = signxline_store::DueKey {
        account: e.a.id,
        envelope: id,
        kind: "expiry".into(),
        subject: "envelope".into(),
    };
    let mut tx = e.store.begin().await.unwrap();
    let row = signxline_api::timers::replace_due(&mut *tx, &key, Some((1800000000000, 1)))
        .await
        .unwrap()
        .unwrap();
    tx.commit().await.unwrap();
    signxline_api::timers::run_due(&e.api, &row).await.unwrap();
    assert_eq!(
        e.read_envelope(id).await.voided_reason.as_deref(),
        Some("Expired")
    );
    assert!(e.faults.mails().is_empty());
}

async fn failed_controls() {
    for admin in [false, true] {
        apart(async {
            let e = env().await;
            let sender = e.token_a(&e.sender_a).await;
            let body = json!({
                "status":"sent",
                "documents":[inline_doc(1,&pdf::letter_hello())],
                "recipients":{"signers":[person(1,1)]},
                "eventNotification":{
                    "url":"https://own.example.test/",
                    "events":["envelope-voided"],
                    "eventData":{"version":"restv2.1"}
                }
            });
            let id = e.create_envelope(&sender, &body).await;
            seed(&e, "UPDATE workflow SET failure_code='failed';").await;
            let token = if admin {
                e.token_a(&e.admin_a).await
            } else {
                sender
            };
            for suffix in [
                "",
                "/recipients",
                "/documents",
                "/documents/1",
                "/audit_events",
            ] {
                let path = account_path(e.a.id, &format!("/envelopes/{id}{suffix}"));
                let (status, _, _) = e
                    .send(REST_HOST, Method::GET, &path, Some(&token), None)
                    .await;
                assert!(status.is_success(), "{suffix} {status}");
            }
            let got = e
                .on_envelope(
                    ("Envelopes_PutEnvelope", Method::PUT),
                    id,
                    "?resend_envelope=true",
                    &token,
                    Some(&json!({})),
                )
                .await;
            assert_eq!(got.1["errorCode"], "ENVELOPE_INVALID_STATUS", "{got:?}");
            let got = e
                .on_envelope(
                    ("Envelopes_PutEnvelope", Method::PUT),
                    id,
                    "",
                    &token,
                    Some(&json!({"status":"voided","voidedReason":"Cancelled"})),
                )
                .await;
            assert!(got.0.is_success(), "{got:?}");
            assert_eq!(
                e.read_envelope(id).await.voided_reason.as_deref(),
                Some("Cancelled")
            );
            assert_eq!(drain(&e).await.len(), 1);
            for folder in ["recyclebin", "sentitems"] {
                let path = account_path(e.a.id, &format!("/folders/{folder}"));
                let (status, _, bytes) = e
                    .send(
                        REST_HOST,
                        Method::PUT,
                        &path,
                        Some(&token),
                        Some(&json!({"envelopeIds":[id.to_string()]})),
                    )
                    .await;
                assert!(
                    status.is_success(),
                    "{status} {}",
                    String::from_utf8_lossy(&bytes)
                );
            }
        })
        .await;
    }
}

async fn failed_prepare() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token).await;
    gate(&e).await;
    seed(&e, "UPDATE workflow SET failure_code='failed'").await;
    let before = e.read_envelope(id).await;
    signxline_api::jobs::prepare_job(&e.api,&json!({"accountId":e.a.id.to_string(),"senderUserId":e.sender_a.id.to_string(),"envelopeId":id.to_string(),"version":before.version})).await.unwrap();
    assert_eq!(e.read_envelope(id).await, before);
}
