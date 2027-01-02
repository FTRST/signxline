mod common;
use axum::http::Method;
use serde_json::json;
use signxline_api::write::{Fresh, Target, Writer};
use signxline_store::WorkflowRow;

use common::{POSTGRES, env, on_both_databases, on_postgres, t0};
use signxline_core::envelope::{EnvelopeStatus, Folder};
use signxline_core::{AccountId, EnvelopeId, KeyRing, MasterKey, UserId};
use signxline_store::{Account, EnvelopeRow, StoreError, User, UserStatus, Viewer, store_from_url};

on_both_databases! {legacy_upgrade,missing_policy,}

async fn legacy_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let url = POSTGRES
        .try_with(Clone::clone)
        .unwrap_or_else(|_| format!("sqlite://{}?mode=rwc", dir.path().join("old.db").display()));
    let store = store_from_url(&url).await.unwrap();
    let all = store.migrations();
    let before = &all[..all
        .iter()
        .position(|m| m.name == "workflow")
        .expect("workflow migration")];
    store.migrate_with(before).await.unwrap();
    let at = t0();
    let account = Account {
        id: AccountId::new(),
        name: "A".into(),
        wrapped_key: KeyRing::new(MasterKey::generate()).new_account_key().1,
        settings: serde_json::json!({}),
        created_at: at,
    };
    let user = User {
        id: UserId::new(),
        email: "sender@example.test".into(),
        name: "Sender".into(),
        password_hash: None,
        status: UserStatus::Active,
        created_at: at,
    };
    let row = EnvelopeRow {
        kind: signxline_store::EnvelopeKind::Envelope,
        id: EnvelopeId::new(),
        account_id: account.id,
        sender_user_id: user.id,
        status: EnvelopeStatus::Created,
        version: 1,
        folder: Folder::Draft,
        deleted_at: None,
        created_at: at,
        sent_at: None,
        delivered_at: None,
        completed_at: None,
        declined_at: None,
        voided_at: None,
        last_status_at: at,
        email_subject: "Legacy".into(),
        email_blurb: String::new(),
        current_routing_order: None,
        voided_reason: None,
        brand: None,
        brand_locked: false,
        purge_state: "unpurged".into(),
        transform_pdf_fields: false,
    };
    signxline_store::storetest::legacy_account(&url, &account).await;
    let mut tx = store.begin().await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
    // The server of that schema wrote no kind: seed the row its way.
    let (sql_at, sql_false) = if url.starts_with("postgres") {
        (format!("to_timestamp({})", at.unix_timestamp()), "FALSE")
    } else {
        ((at.unix_timestamp() * 1000).to_string(), "0")
    };
    let insert = format!(
        "INSERT INTO envelope (id, account_id, sender_user_id, status, version, folder,
         deleted_at, created_at, sent_at, delivered_at, completed_at, declined_at, voided_at,
         last_status_at, email_subject, email_blurb, current_routing_order, voided_reason,
         purge_state, transform_pdf_fields)
         VALUES ('{}', '{}', '{}', '{}', 1, '{}', NULL, {sql_at}, NULL, NULL, NULL, NULL, NULL,
         {sql_at}, 'Legacy', '', NULL, NULL, 'unpurged', {sql_false})",
        row.id,
        account.id,
        user.id,
        row.status.as_str(),
        row.folder.as_str(),
    );
    if url.starts_with("postgres") {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(insert))
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    } else {
        let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(insert))
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }
    store.migrate().await.unwrap();
    assert!(matches!(
        store.check_schema(before).await,
        Err(StoreError::SchemaTooNew { .. })
    ));
    let mut tx = store.begin().await.unwrap();
    let got = tx
        .get_envelope(
            account.id,
            row.id,
            &Viewer::new(user.id, false),
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    assert_eq!(tx.workflow(account.id, row.id).await.unwrap(), None);
    assert_eq!(got, Some(row));
    tx.rollback().await.unwrap();
}

// Damage one invariant at a time, bypassing the store's checks.
async fn damage(e: &common::Env, sql: &'static str) {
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

async fn missing_policy() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(&token, &json!({"status":"created","emailSubject":"Draft"}))
        .await;
    let writer = Writer::user(e.a.clone(), e.admin_viewer(), "Admin".into());
    let target = Target::new(&e.api, &writer, id, None);
    assert_eq!(Fresh::load(&target).await.unwrap().policy().unwrap(), None);
    let row = WorkflowRow {
        account_id: e.a.id,
        envelope_id: id,
        generation: 1,
        definition: json!({"version":1}),
        phase: "draft".into(),
        current_step_id: None,
        manual_hold: false,
        schedule_ready: false,
        armed_at: None,
        send_due: None,
        released_at: None,
        expires_at: None,
        notification: Some(json!({"version":1,"generation":1})),
        visibility_enabled: false,
        failure_code: None,
        trial_since: None,
        trial_runs: 0,
        trial_timeouts: 0,
    };
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.put_workflow(&WorkflowRow {
            manual_hold: true,
            ..row.clone()
        })
        .await
        .is_err()
    );
    assert!(
        tx.put_workflow(&WorkflowRow {
            phase: "routing".into(),
            released_at: Some(1),
            ..row.clone()
        })
        .await
        .is_err()
    );
    let mut foreign = row.clone();
    foreign.account_id = e.b.id;
    assert!(tx.put_workflow(&foreign).await.is_err());
    tx.rollback().await.unwrap();
    let mut tx = e.store.begin().await.unwrap();
    tx.put_workflow(&row).await.unwrap();
    assert!(tx.workflow(e.b.id, id).await.unwrap().is_none());
    tx.commit().await.unwrap();
    assert_eq!(
        Fresh::load(&target).await.unwrap().policy().unwrap(),
        Some(row)
    );
    // Completion also writes through the version check, outside the HTTP writer.
    let old = e.read_envelope(id).await;
    let mut tx = e.store.begin().await.unwrap();
    let (_, marker) = tx
        .versioned_envelope(
            e.a.id,
            id,
            &e.admin_viewer(),
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap()
        .unwrap();
    let mut next = tx.workflow(e.a.id, id).await.unwrap().unwrap();
    next.generation += 1;
    next.visibility_enabled = true;
    assert!(
        tx.update_with_policy(e.a.id, &e.admin_viewer(), &old, old.version, Some(&next))
            .await
            .unwrap()
    );
    assert!(matches!(
        tx.workflow_at(e.a.id, id, Some(marker)).await,
        Err(StoreError::Conflict(_))
    ));
    assert_eq!(tx.workflow(e.a.id, id).await.unwrap(), Some(next));
    assert!(tx.workflow_at(e.b.id, id, Some(0)).await.is_err());
    tx.rollback().await.unwrap();
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        !tx.update_envelope_if_version(e.a.id, &e.admin_viewer(), &old, old.version + 1)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.workflow(e.a.id, id).await.unwrap().unwrap().generation,
        1
    );
    assert!(
        tx.update_envelope_if_version(e.a.id, &e.admin_viewer(), &old, old.version)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.workflow(e.a.id, id).await.unwrap().unwrap().generation,
        2
    );
    tx.rollback().await.unwrap();
    let update = || async {
        e.on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            id,
            "",
            &token,
            Some(&json!({"emailSubject":"Changed"})),
        )
        .await
    };
    assert_eq!(update().await.0, 200);
    let fresh = Fresh::load(&target).await.unwrap();
    assert_eq!(fresh.policy().unwrap().unwrap().generation, 2);
    for sql in [
        "UPDATE workflow SET phase='routing',released_at=1",
        "UPDATE workflow SET phase='draft',released_at=1",
        "UPDATE workflow SET released_at=1",
        "UPDATE workflow SET released_at=NULL, phase='routing'",
        "UPDATE workflow SET definition='bad'",
        "UPDATE workflow SET definition='{\"version\":1}', notification='{\"version\":2}'",
        "UPDATE workflow SET notification=NULL,generation=3",
        "DELETE FROM workflow",
    ] {
        damage(&e, sql).await;
        assert!(Fresh::load(&target).await.is_err(), "{sql}");
        assert_eq!(update().await.0, 500);
        assert_eq!(e.read_envelope(id).await.version, fresh.envelope.version);
    }
}
