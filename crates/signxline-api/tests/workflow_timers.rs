mod common;
use common::*;
use serde_json::json;
use signxline_api::timers::*;
use signxline_store::{DueKey, DueRow};
use std::time::Duration;

on_both_databases! {live_timer,terminal_timer,failed_rescue,repair_failure,lost_lease,repair_pages,purged_due,}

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
async fn setup() -> (Env, DueKey) {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(&token, &json!({"status":"created"}))
        .await;
    seed(&e,r#"UPDATE envelope SET policy_version=1;
INSERT INTO workflow(envelope_id,generation,definition,phase,manual_hold,schedule_ready,visibility_enabled)
SELECT id,1,'{"version":1}','draft',false,false,false FROM envelope;"#).await;
    let key = DueKey {
        account: e.a.id,
        envelope: id,
        kind: "expiry".into(),
        subject: "envelope".into(),
    };
    (e, key)
}
const NOW: i64 = 1_800_000_000_000;
async fn arm(e: &Env, k: &DueKey) -> DueRow {
    let mut tx = e.store.begin().await.unwrap();
    let row = replace_due(&mut *tx, k, Some((NOW, 1)))
        .await
        .unwrap()
        .unwrap();
    tx.commit().await.unwrap();
    row
}
async fn lost_lease() {
    let (e, k) = setup().await;
    let old = arm(&e, &k).await;
    let mut tx = e.store.begin().await.unwrap();
    replace_due(&mut *tx, &k, None).await.unwrap();
    tx.commit().await.unwrap();
    let row = arm(&e, &k).await;
    assert!(row.generation > old.generation);
    run_due(&e.api, &old).await.unwrap();
    e.clock.set(t0() - time::Duration::SECOND);
    run_due(&e.api, &row).await.unwrap();
    assert_eq!(e.audit_records(k.envelope).await.len(), 1);
    e.clock.set(t0() + time::Duration::DAY);
    seed(
        &e,
        "UPDATE job SET run_at=created_at WHERE kind='workflow_due'",
    )
    .await;
    let claim = || {
        e.store
            .claim_jobs("test", &[DUE_KIND], 10, Duration::from_secs(3600))
    };
    let jobs = claim().await.unwrap();
    seed(
        &e,
        "UPDATE job SET locked_until=created_at WHERE status='running'",
    )
    .await;
    let reclaimed = claim().await.unwrap();
    assert_eq!(reclaimed.len(), 2);
    e.faults.set_commit(CommitMode::Unclear);
    let (a, b) = tokio::join!(run_due(&e.api, &row), run_due(&e.api, &row));
    assert_ne!(a.is_ok(), b.is_ok());
    e.faults.set_commit(CommitMode::Pass);
    for job in jobs {
        assert!(
            e.store
                .complete_job(job.id, job.lease.as_deref().unwrap())
                .await
                .is_err()
        );
    }
    for job in reclaimed {
        e.store
            .complete_job(job.id, job.lease.as_deref().unwrap())
            .await
            .unwrap();
    }
    run_due(&e.api, &row).await.unwrap();
    let records = e.audit_records(k.envelope).await;
    assert_eq!(records.len(), 2);
    assert_eq!(records[1].action, "workflow_failure");
    assert!(!records[1].details.contains_key("error_code"));
    e.clock.set(t0());
    for user in [&e.sender_a, &e.admin_a] {
        let token = e.token_a(user).await;
        let (status, body) = e
            .on_envelope(
                ("Envelopes_GetEnvelope", axum::http::Method::GET),
                k.envelope,
                "",
                &token,
                None,
            )
            .await;
        assert!(status.is_success(), "{body}");
        assert_eq!(
            body.pointer("/workflow/workflowStatus")
                .and_then(|v| v.as_str()),
            (user.id == e.sender_a.id).then_some("WORKFLOW_INVALID_TIMER")
        );
    }
}
async fn repair_pages() {
    let (e, mut k) = setup().await;
    for n in 0..5 {
        k.subject = n.to_string();
        arm(&e, &k).await;
    }
    seed(&e, "UPDATE job SET run_at=created_at,max_attempts=1").await;
    let jobs = e
        .store
        .claim_jobs("failed", &[DUE_KIND], 10, Duration::from_secs(3600))
        .await
        .unwrap();
    assert_eq!(jobs.len(), 5);
    for job in jobs {
        e.store
            .fail_job(job.id, job.lease.as_deref().unwrap(), "transient", false)
            .await
            .unwrap();
    }
    assert_eq!(repair_due(&e.api, 2).await.unwrap(), 5);
    assert_eq!(repair_due(&e.api, 2).await.unwrap(), 0);
    e.clock.set(t0() + time::Duration::DAY);
    assert_eq!(repair_due(&e.api, 2).await.unwrap(), 5);
    seed(&e, "UPDATE job SET run_at=created_at").await;
    let jobs = e
        .store
        .claim_jobs("test", &[DUE_KIND], 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(jobs.len(), 5);
}
async fn purged_due() {
    let (e, k) = setup().await;
    let row = arm(&e, &k).await;
    seed(
        &e,
        "UPDATE envelope SET folder='recyclebin',deleted_at=created_at",
    )
    .await;
    let deleted = e.read_envelope(k.envelope).await.created_at;
    let mut tx = e.store.begin().await.unwrap();
    tx.purge_draft(e.a.id, k.envelope, deleted, Duration::ZERO, t0())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    signxline_api::jobs::sweep(&*e.store, &e.api.blobs, t0())
        .await
        .unwrap();
    assert_eq!(repair_due(&e.api, 2).await.unwrap(), 0);
    run_due(&e.api, &row).await.unwrap();
}

async fn repair_failure() {
    let (e, mut key) = setup().await;
    arm(&e, &key).await;
    key.subject = "other".into();
    arm(&e, &key).await;
    seed(&e,"DELETE FROM job; UPDATE workflow_due SET due_at=-9223372036854775807,retry_at=-9223372036854775807 WHERE subject='envelope'").await;
    assert!(repair_due(&e.api, 1).await.is_err());
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.share_rights(key.account).await.unwrap();
    assert!(tx.lock_due(&lock, &key).await.unwrap().unwrap().retry_at > NOW);
    tx.rollback().await.unwrap();
}
async fn terminal_timer() {
    for sql in [
        "UPDATE envelope SET status='voided'",
        "UPDATE envelope SET status='declined'",
        "UPDATE envelope SET status='completed'",
    ] {
        apart(async {
            let (e, k) = setup().await;
            let row = arm(&e, &k).await;
            seed(&e, sql).await;
            run_due(&e.api, &row).await.unwrap();
            let mut tx = e.store.begin().await.unwrap();
            let lock = tx.share_rights(k.account).await.unwrap();
            assert!(tx.lock_due(&lock, &k).await.unwrap().is_none());
            assert!(
                tx.workflow(k.account, k.envelope)
                    .await
                    .unwrap()
                    .unwrap()
                    .failure_code
                    .is_none()
            );
        })
        .await;
    }
}
async fn failed_rescue() {
    let (e, _) = setup().await;
    seed(&e,"UPDATE envelope SET status='sent'; UPDATE workflow SET phase='sealing',failure_code='failed'").await;
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.completion_candidates(10).await.unwrap().is_empty());
}

async fn live_timer() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id=e.create_envelope(&token,&json!({"status":"sent","documents":[inline_doc(1,&pdf::letter_hello())],"recipients":{"signers":[person(1,1)]}})).await;
    let k = DueKey {
        account: e.a.id,
        envelope: id,
        kind: "expiry".into(),
        subject: "envelope".into(),
    };
    // The wakeup is early relative to the stored deadline.
    let row = arm(&e, &k).await;
    run_due(&e.api, &row).await.unwrap();
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.share_rights(k.account).await.unwrap();
    assert_eq!(tx.lock_due(&lock, &k).await.unwrap(), Some(row));
    tx.rollback().await.unwrap();
}
