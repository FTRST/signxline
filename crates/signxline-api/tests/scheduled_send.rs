//! Planned sends: the envelope is sent at once, but goes out at its time.
mod common;
use axum::http::{Method, StatusCode};
use common::*;
use serde_json::{Value, json};
use signxline_api::timers::run_due;
use signxline_core::{EnvelopeId, envelope::EnvelopeStatus, mail::MailKind};
use signxline_store::{DueRow, UserStatus, WorkflowRow};
use time::Duration;

on_both_databases! {scheduled_send_of_a_closed_user_is_a_draft_again,send_lost_before_the_hold_is_released,date_variants, dispatch, two_constraints, texts_are_settled, replaced_when_ready, cancelled, sender_loss, loss_in_a_pause, restricted_loss, draft_schedule, passed_date, voided, late_dispatch_edit, a_pending_trial_holds_the_dispatch,}

const FROZEN: &str = "WORKFLOW_UPDATE_NOT_ALLOWED";
const INVALID: &str = "INVALID_REQUEST_PARAMETER";

fn body(status: &str, workflow: Value) -> Value {
    json!({
        "status":status, "emailSubject":"Planned", "workflow":workflow,
        "documents":[inline_doc(1,&pdf::letter_hello())],
        "recipients":{"signers":[person(1,1),person(2,2)],"carbonCopies":[person(3,1)]}
    })
}
fn rule(rule: Value) -> Value {
    json!({ "rules": [rule] })
}
fn hour() -> Value {
    json!({"scheduledSending":rule(json!({"delay":"1:00:00"}))})
}
async fn post(e: &Env, body: &Value) -> (StatusCode, Value) {
    let t = e.token_a(&e.sender_a).await;
    let path = account_path(e.a.id, "/envelopes");
    let (status, _, v) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &path,
            Some(&t),
            Some(body),
        )
        .await;
    (status, v)
}
async fn armed(e: &Env, workflow: Value) -> EnvelopeId {
    let (status, v) = post(e, &body("sent", workflow)).await;
    assert_eq!(
        (status, &v["status"]),
        (StatusCode::CREATED, &json!("sent")),
        "{v}"
    );
    v["envelopeId"].as_str().unwrap().parse().unwrap()
}
async fn put(e: &Env, id: EnvelopeId, body: &Value) -> (StatusCode, Value) {
    let t = e.token_a(&e.sender_a).await;
    e.on_envelope(
        ("Envelopes_PutEnvelope", Method::PUT),
        id,
        "",
        &t,
        Some(body),
    )
    .await
}
async fn resume(e: &Env, id: EnvelopeId) {
    let got = put(e, id, &json!({"workflow":{"workflowStatus":"in_progress"}})).await;
    assert_eq!(got.0, 200, "{got:?}");
}
async fn whole(e: &Env, id: EnvelopeId, m: Method, body: Option<&Value>) -> (StatusCode, Value) {
    let t = e.token_a(&e.sender_a).await;
    let op = match m {
        Method::GET => "EnvelopeWorkflowDefinitionV2_GetEnvelopeWorkflowDefinition",
        Method::PUT => "EnvelopeWorkflowDefinitionV2_PutEnvelopeWorkflowDefinition",
        _ => "EnvelopeWorkflowDefinitionV2_DeleteEnvelopeWorkflowDefinition",
    };
    e.on_envelope((op, m), id, "/workflow", &t, body).await
}
async fn schedule(e: &Env, id: EnvelopeId, m: Method, body: Option<&Value>) -> (StatusCode, Value) {
    let t = e.token_a(&e.sender_a).await;
    let op = match m {
        Method::GET => "EnvelopeWorkflowScheduledSending_GetEnvelopeScheduledSendingDefinition",
        Method::PUT => "EnvelopeWorkflowScheduledSending_PutEnvelopeScheduledSendingDefinition",
        _ => "EnvelopeWorkflowScheduledSending_DeleteEnvelopeScheduledSendingDefinition",
    };
    e.on_envelope((op, m), id, "/workflow/scheduledSending", &t, body)
        .await
}
async fn policy(e: &Env, id: EnvelopeId) -> WorkflowRow {
    let mut tx = e.store.begin().await.unwrap();
    tx.workflow(e.a.id, id).await.unwrap().unwrap()
}
/// The send timers there are.
async fn timers(e: &Env) -> Vec<DueRow> {
    let mut tx = e.store.begin().await.unwrap();
    let all = tx.scan_due(i64::MAX, None, 100).await.unwrap();
    all.into_iter()
        .filter(|d| d.key.kind == "dispatch")
        .collect()
}
async fn run(e: &Env, row: &DueRow) {
    run_due(&e.api, row).await.unwrap();
}
fn invitations(e: &Env) -> usize {
    let mails = e.faults.mails();
    mails
        .iter()
        .filter(|m| m.kind == MailKind::Invitation)
        .count()
}
async fn count(e: &Env, id: EnvelopeId, action: &str) -> usize {
    let audit = e.audit_records(id).await;
    audit.iter().filter(|r| r.action == action).count()
}
fn ms(at: time::OffsetDateTime) -> i64 {
    at.unix_timestamp() * 1000
}

async fn date_variants() {
    let e = env().await;
    let day = |n| t0().date() + Duration::days(n);
    let (y, m, d) = (day(2).year(), u8::from(day(2).month()), day(2).day());
    let midnight = ms(day(2).midnight().assume_utc());
    for (r, due) in [
        (json!({"delay":"0:00:30"}), ms(t0()) + 30_000),
        (json!({"delay":"30.00:00:00"}), ms(t0()) + 30 * 86_400_000),
        (
            json!({"delay":null,"resumeDate":format!("{y}-{m:02}-{d:02}")}),
            midnight,
        ),
        (
            json!({"delay":"","resumeDate":format!("{m:02}/{d:02}/{y}")}),
            midnight,
        ),
        (
            json!({"resumeDate":format!("{y}-{m:02}-{d:02}T02:00:00+02:00")}),
            midnight,
        ),
    ] {
        let id = armed(&e, json!({ "scheduledSending": rule(r.clone()) })).await;
        assert_eq!(policy(&e, id).await.send_due, Some(due), "{r}");
        let read = schedule(&e, id, Method::GET, None).await.1;
        assert_eq!(read["status"], "started");
        assert!(read["resumeDate"].is_string());
    }
    assert_eq!(timers(&e).await.len(), 5);
    let n = e.envelope_count().await;
    for (s, code) in [
        (rule(json!({"delay":"0:00:00"})), INVALID),
        (rule(json!({"delay":"30.00:00:01"})), INVALID),
        (rule(json!({"resumeDate":"2001-01-01"})), INVALID),
        (rule(json!({"resumeDate":"tomorrow"})), INVALID),
        (
            rule(json!({"delay":"1:00:00","resumeDate":"2001-01-01"})),
            INVALID,
        ),
        (
            json!({"rules":[{"delay":"1:00:00"},{"delay":"2:00:00"}]}),
            INVALID,
        ),
        (json!({"status":"started"}), INVALID),
        (
            json!({"bulkListId":"x","rules":[{"delay":"1:00:00"}]}),
            "NOT_IMPLEMENTED_IN_THIS_RELEASE",
        ),
    ] {
        let got = post(&e, &body("sent", json!({ "scheduledSending": s }))).await;
        assert_eq!(got.1["errorCode"], code, "{got:?}");
    }
    assert_eq!(e.envelope_count().await, n);
}

/// Scenario eg035: `sent` at once, and nobody is reached before the time.
async fn dispatch() {
    let e = env().await;
    let id = armed(&e, hour()).await;
    let sent = e.read_envelope(id).await.sent_at;
    assert_eq!(sent, Some(t0()));
    let row = timers(&e).await.remove(0);
    run(&e, &row).await;
    assert_eq!(policy(&e, id).await.phase, "armed");
    let read = whole(&e, id, Method::GET, None).await.1;
    assert_eq!(
        read["scheduledSending"]["rules"],
        json!([{"delay":"1:00:00"}])
    );
    let rows = e.read_recipients(id).await;
    assert!(rows.iter().all(|r| r.sent_at.is_none()));
    assert!(e.faults.mails().is_empty());

    e.clock.advance(Duration::hours(1));
    tokio::join!(run(&e, &row), run(&e, &row));
    let p = policy(&e, id).await;
    let now = ms(t0() + Duration::hours(1));
    assert_eq!((p.phase.as_str(), p.released_at), ("routing", Some(now)));
    assert_eq!(p.expires_at, Some(now + 120 * 86_400_000));
    let row = e.read_envelope(id).await;
    assert_eq!((row.sent_at, row.current_routing_order), (sent, Some(1)));
    let rows = e.read_recipients(id).await;
    let reached: Vec<_> = rows.iter().filter(|r| r.sent_at.is_some()).collect();
    assert_eq!(reached.len(), 2);
    assert_eq!(invitations(&e), 1);
    for (action, n) in [
        ("send", 1),
        ("workflow_dispatch", 1),
        ("workflow_failure", 0),
    ] {
        assert_eq!(count(&e, id, action).await, n, "{action}");
    }
    let read = schedule(&e, id, Method::GET, None).await.1;
    assert_eq!(read["status"], "completed");
    assert!(timers(&e).await.is_empty());
    for m in [Method::PUT, Method::DELETE] {
        let new = rule(json!({"delay":"1:00:00"}));
        let new = (m == Method::PUT).then_some(&new);
        assert_eq!(schedule(&e, id, m, new).await.1["errorCode"], FROZEN);
    }
}

/// A pause and a date: both must clear, in any order.
/// The texts of a planned send are settled, and the workflow says so.
async fn texts_are_settled() {
    let e = env().await;
    let id = armed(&e, hour()).await;
    let got = put(&e, id, &json!({"emailSubject":"Other"})).await;
    assert_eq!(got.1["errorCode"], FROZEN, "{got:?}");
}

async fn two_constraints() {
    for pause_first in [false, true] {
        apart(async {
            let e = env().await;
            let mut both = hour();
            both["workflowStatus"] = json!("paused");
            let id = armed(&e, both).await;
            let row = timers(&e).await.remove(0);
            if pause_first {
                resume(&e, id).await;
                e.clock.advance(Duration::hours(1));
            } else {
                e.clock.advance(Duration::hours(1));
                run(&e, &row).await;
                assert!(policy(&e, id).await.schedule_ready);
            }
            assert_eq!(
                (policy(&e, id).await.phase.as_str(), invitations(&e)),
                ("armed", 0)
            );
            if pause_first {
                run(&e, &row).await;
            } else {
                resume(&e, id).await;
            }
            assert_eq!(
                (policy(&e, id).await.phase.as_str(), invitations(&e)),
                ("routing", 1)
            );
            assert!(timers(&e).await.is_empty());
        })
        .await;
    }
}

/// A new date counts even if the old one had passed.
async fn replaced_when_ready() {
    let e = env().await;
    let mut both = hour();
    both["workflowStatus"] = json!("paused");
    let id = armed(&e, both).await;
    let old = timers(&e).await.remove(0);
    e.clock.advance(Duration::hours(1));
    run(&e, &old).await;
    let got = schedule(&e, id, Method::PUT, Some(&rule(json!({"delay":"0:01:00"})))).await;
    assert_eq!(
        (got.0, &got.1["status"]),
        (StatusCode::OK, &json!("started"))
    );
    assert_eq!(got.1, schedule(&e, id, Method::GET, None).await.1);
    assert!(!policy(&e, id).await.schedule_ready);
    resume(&e, id).await;
    assert_eq!(policy(&e, id).await.phase, "armed");
    run(&e, &old).await;
    assert_eq!(policy(&e, id).await.phase, "armed");
    e.clock.advance(Duration::minutes(1));
    run(&e, &timers(&e).await[0]).await;
    assert_eq!(
        (policy(&e, id).await.phase.as_str(), invitations(&e)),
        ("routing", 1)
    );
}

/// Only a change of the whole workflow takes the send back. An old timer has no
/// effect on the next send.
async fn cancelled() {
    let e = env().await;
    let id = armed(&e, hour()).await;
    let old = timers(&e).await.remove(0);
    let got = schedule(&e, id, Method::DELETE, None).await;
    assert_eq!(got.1["errorCode"], FROZEN);
    assert_eq!(whole(&e, id, Method::PUT, Some(&hour())).await.0, 200);
    assert!(timers(&e).await.is_empty());
    let row = e.read_envelope(id).await;
    assert_eq!((row.status, row.sent_at), (EnvelopeStatus::Created, None));
    e.clock.advance(Duration::hours(2));
    run(&e, &old).await;
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Created);
    assert_eq!(put(&e, id, &json!({"status":"sent"})).await.0, 200);
    let new = timers(&e).await.remove(0);
    assert!(new.generation > old.generation);
    assert_eq!(new.due_at, ms(t0() + Duration::hours(3)));
    run(&e, &old).await;
    assert_eq!(policy(&e, id).await.phase, "armed");
    assert_eq!(whole(&e, id, Method::DELETE, None).await.0, 200);
    assert_eq!(whole(&e, id, Method::GET, None).await.0, 404);
    assert!(e.faults.mails().is_empty());
}

async fn revoke(e: &Env, close: bool) {
    let mut tx = e.store.begin().await.unwrap();
    tx.change_rights(e.a.id).await.unwrap();
    let mut m = tx
        .memberships_for_user(e.sender_a.id)
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.account_id == e.a.id)
        .unwrap();
    if close {
        m.status = signxline_store::MemberStatus::Closed;
    } else {
        m.profile = signxline_store::Builtin::Viewer.into();
    }
    tx.upsert_membership(&m).await.unwrap();
    tx.commit().await.unwrap();
}

async fn scheduled_send_of_a_closed_user_is_a_draft_again() {
    let e = env().await;
    let id = armed(&e, hour()).await;
    revoke(&e, true).await;
    e.clock.advance(Duration::hours(1));
    let row = timers(&e).await.remove(0);
    during_rights_change(&e, run(&e, &row)).await;
    assert!(
        e.faults
            .order
            .lock()
            .unwrap()
            .starts_with(&["share_rights", "lock_due", "rights_of"])
    );
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Created);
    let audit = e.audit_records(id).await;
    let cancel = audit
        .iter()
        .find(|r| r.action == "workflow_cancel")
        .unwrap();
    assert_eq!(cancel.details["reason"], "sender_inactive");
}

async fn send_lost_before_the_hold_is_released() {
    let e = env().await;
    let mut both = hour();
    both["workflowStatus"] = json!("paused");
    let id = armed(&e, both).await;
    e.clock.advance(Duration::hours(1));
    run(&e, &timers(&e).await[0]).await;
    revoke(&e, false).await;
    let admin = e.token_a(&e.admin_a).await;
    let got = e
        .on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            id,
            "",
            &admin,
            Some(&json!({"workflow":{"workflowStatus":"in_progress"}})),
        )
        .await;
    assert_eq!(got.0, 200, "{got:?}");
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Created);
    assert_eq!(e.faults.mails()[0].kind, MailKind::NotSent);
    let audit = e.audit_records(id).await;
    let cancel = audit
        .iter()
        .find(|r| r.action == "workflow_cancel")
        .unwrap();
    assert_eq!(cancel.details["reason"], "sender_lacks_send");
}

async fn disable_sender(e: &Env) {
    let mut tx = e.store.begin().await.unwrap();
    let mut user = tx.get_user(e.sender_a.id).await.unwrap().unwrap();
    user.status = UserStatus::Disabled;
    tx.upsert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
}

/// Without its sender it becomes a draft again, and the sender is told.
async fn sender_loss() {
    let e = env().await;
    let id = armed(&e, hour()).await;
    disable_sender(&e).await;
    let row = timers(&e).await.remove(0);
    e.clock.advance(Duration::hours(1));
    run(&e, &row).await;
    run(&e, &row).await;
    let after = e.read_envelope(id).await;
    assert_eq!(
        (after.status, after.sent_at),
        (EnvelopeStatus::Created, None)
    );
    let p = policy(&e, id).await;
    assert_eq!(
        (p.phase.as_str(), p.send_due, p.failure_code),
        ("draft", None, None)
    );
    let mails = e.faults.mails();
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].kind, MailKind::NotSent);
    assert_eq!(count(&e, id, "workflow_cancel").await, 1);
}

/// The pause of a planned send doesn't hide that its sender is gone.
async fn loss_in_a_pause() {
    let e = env().await;
    let mut workflow = hour();
    workflow["workflowStatus"] = json!("paused");
    let id = armed(&e, workflow).await;
    disable_sender(&e).await;
    let row = timers(&e).await.remove(0);
    e.clock.advance(Duration::hours(1));
    run(&e, &row).await;
    let p = policy(&e, id).await;
    assert_eq!((p.phase.as_str(), p.manual_hold), ("draft", false));
    assert_eq!(e.faults.mails()[0].kind, MailKind::NotSent);
}

async fn restricted_loss() {
    let e = env().await;
    let mut b = body("sent", hour());
    b["enforceSignerVisibility"] = json!(true);
    b["documents"] = json!([
        inline_doc(1, &pdf::letter_hello()),
        inline_doc(2, &pdf::letter_hello())
    ]);
    b["recipients"]["signers"][0]["excludedDocuments"] = json!([2]);
    let id: EnvelopeId = post(&e, &b).await.1["envelopeId"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    disable_sender(&e).await;
    e.clock.advance(Duration::hours(1));
    run(&e, &timers(&e).await[0]).await;
    let p = policy(&e, id).await;
    assert_eq!((p.phase.as_str(), p.visibility_enabled), ("draft", true));
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx.read_access(e.a.id, id).await.unwrap();
    assert!(rows.iter().any(|p| !p.allowed));
}

async fn draft_schedule() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&t, &body("created", Value::Null)).await;
    let new = rule(json!({"delay":"2:00:00"}));
    for (m, b) in [
        (Method::GET, None),
        (Method::PUT, Some(&new)),
        (Method::DELETE, None),
    ] {
        assert_eq!(schedule(&e, id, m, b).await.0, 404);
    }
    let pause = json!({"workflowSteps":[{"action":"pause_before","triggerOnItem":"routing_order","itemId":"2"}]});
    assert_eq!(whole(&e, id, Method::PUT, Some(&pause)).await.0, 200);
    let got = schedule(&e, id, Method::PUT, Some(&new)).await;
    assert_eq!(
        (got.0, &got.1["status"]),
        (StatusCode::OK, &json!("pending"))
    );
    assert_eq!(schedule(&e, id, Method::GET, None).await.1, got.1);
    assert!(timers(&e).await.is_empty());
    // As read, by the whole resource.
    let read = whole(&e, id, Method::GET, None).await.1;
    assert_eq!(
        whole(&e, id, Method::PUT, Some(&read)).await,
        (StatusCode::OK, read)
    );
    assert_eq!(schedule(&e, id, Method::DELETE, None).await.0, 200);
    let read = whole(&e, id, Method::GET, None).await.1;
    assert!(read.get("scheduledSending").is_none());
    assert_eq!(read["workflowSteps"].as_array().unwrap().len(), 1);
}

/// The date is checked again when the draft is sent.
async fn passed_date() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let tomorrow = t0() + Duration::days(1);
    let at = signxline_api::model::date_time(tomorrow).unwrap();
    let plan = json!({"scheduledSending":rule(json!({"resumeDate":at}))});
    let id = e.create_envelope(&t, &body("created", plan)).await;
    e.clock.advance(Duration::days(2));
    let got = put(&e, id, &json!({"status":"sent"})).await;
    assert_eq!(got.1["errorCode"], INVALID);
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Created);
}

async fn voided() {
    let e = env().await;
    let id = armed(&e, hour()).await;
    let row = timers(&e).await.remove(0);
    let void = json!({"status":"voided","voidedReason":"No"});
    assert_eq!(put(&e, id, &void).await.0, 200);
    assert!(timers(&e).await.is_empty());
    e.clock.advance(Duration::hours(1));
    run(&e, &row).await;
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Voided);
    assert!(e.faults.mails().is_empty());
}

/// New reminders before the dispatch, with the default deadline of the send.
async fn late_dispatch_edit() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let id = armed(&e, hour()).await;
    let new = json!({"reminders":{"reminderEnabled":true,"reminderDelay":1}});
    let op = (
        "Notification_PutEnvelopesEnvelopeIdNotification",
        Method::PUT,
    );
    let got = e.on_envelope(op, id, "/notification", &t, Some(&new)).await;
    assert_eq!(got.0, 200, "{got:?}");
    let row = timers(&e).await.remove(0);
    e.clock.advance(Duration::hours(1));
    run(&e, &row).await;
    let start = ms(t0() + Duration::hours(1));
    assert_eq!(
        policy(&e, id).await.expires_at,
        Some(start + 120 * 86_400_000)
    );
    let mut tx = e.store.begin().await.unwrap();
    let due = tx.scan_due(i64::MAX, None, 100).await.unwrap();
    let reminder = due.iter().find(|d| d.key.kind == "reminder").unwrap();
    assert_eq!(reminder.due_at, start + 86_400_000);
}

/// A completion trial that fell back to a job (#83) holds the dispatch like a
/// pause: the planned time and the end of a pause dispatch nothing while it
/// runs, and a void ends the wait.
async fn a_pending_trial_holds_the_dispatch() {
    for paused in [false, true] {
        apart(async {
            let e = env().await;
            let mut workflow = hour();
            if paused {
                workflow["workflowStatus"] = json!("paused");
            }
            let id = armed(&e, workflow).await;
            let mut p = policy(&e, id).await;
            p.trial_since = Some(ms(t0()));
            p.generation += 1;
            let mut tx = e.store.begin().await.unwrap();
            tx.put_workflow(&p).await.unwrap();
            tx.commit().await.unwrap();
            let row = timers(&e).await.remove(0);
            e.clock.advance(Duration::hours(1));
            run(&e, &row).await;
            if paused {
                resume(&e, id).await;
            }
            let p = policy(&e, id).await;
            assert_eq!(
                (
                    p.phase.as_str(),
                    p.schedule_ready,
                    p.manual_hold,
                    invitations(&e)
                ),
                ("armed", true, false, 0),
                "paused {paused}"
            );
            assert_eq!(p.trial_since, Some(ms(t0())));
            assert!(
                e.read_recipients(id)
                    .await
                    .iter()
                    .all(|r| r.sent_at.is_none())
            );
            let void = json!({"status":"voided","voidedReason":"No"});
            assert_eq!(put(&e, id, &void).await.0, 200);
            let p = policy(&e, id).await;
            assert_eq!((p.phase.as_str(), p.trial_since), ("voided", None));
            assert_eq!(invitations(&e), 0);
        })
        .await;
    }
}
