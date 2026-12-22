//! Runs `storetest` against PostgreSQL. Needs `SIGNXLINE_TEST_PG_URL`
//! (`make test-pg` sets it); without it the test is skipped. Each case gets a
//! schema of its own, dropped afterwards.

use std::collections::BTreeMap;
use std::sync::Arc;

use signxline_core::audit::{Actor, AuditEvent, audit_hash, next_record};
use signxline_core::envelope::{EnvelopeStatus, Folder};
use signxline_core::{AccountId, EnvelopeId, KeyRing, MasterKey, UserId};
use signxline_store::postgres::PgStore;
use signxline_store::{
    Account, AuditEventRow, EnvelopeRow, Store, User, UserStatus, Viewer, store_from_url, storetest,
};
use sqlx::Connection;
use sqlx::postgres::PgConnection;
use time::OffsetDateTime;

fn url_with_schema(base: &str, schema: &str) -> String {
    let sep = if base.contains('?') { '&' } else { '?' };
    format!("{base}{sep}options=-c%20search_path%3D{schema}")
}

#[tokio::test]
async fn storetest_on_postgres() {
    let Ok(base) = std::env::var("SIGNXLINE_TEST_PG_URL") else {
        println!("skipped: SIGNXLINE_TEST_PG_URL unset");
        return;
    };
    let mut admin = PgConnection::connect(&base).await.unwrap();
    let schemas = std::sync::Mutex::new(Vec::new());
    storetest::run_all(|| {
        let schema = format!("t_{}", uuid::Uuid::new_v4().simple());
        schemas.lock().unwrap().push(schema.clone());
        let base = base.clone();
        async move {
            let mut c = PgConnection::connect(&base).await.unwrap();
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
                .execute(&mut c)
                .await
                .unwrap();
            Arc::new(
                PgStore::open(&url_with_schema(&base, &schema))
                    .await
                    .unwrap(),
            ) as Arc<dyn Store>
        }
    })
    .await;
    for schema in schemas.into_inner().unwrap() {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&mut admin)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn store_from_url_picks_the_driver() {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}?mode=rwc", dir.path().join("x.db").display());
    assert_eq!(
        store_from_url(&url).await.unwrap().driver(),
        signxline_store::Driver::Sqlite
    );
    let err = store_from_url("mysql://user:hunter2@host/db")
        .await
        .err()
        .unwrap();
    assert!(!err.to_string().contains("hunter2"), "{err}");
    if let Ok(base) = std::env::var("SIGNXLINE_TEST_PG_URL") {
        assert_eq!(
            store_from_url(&base).await.unwrap().driver(),
            signxline_store::Driver::Postgres
        );
    }
}

/// Stores, through the store, an account, its sender, an envelope and the
/// envelope's first audit event. Returns what reads the event back.
async fn stored_audit_event(store: &dyn Store) -> (AccountId, Viewer, AuditEventRow) {
    let at =
        OffsetDateTime::from_unix_timestamp(OffsetDateTime::now_utc().unix_timestamp()).unwrap();
    let account = Account {
        id: AccountId::new(),
        name: "A".to_owned(),
        wrapped_key: KeyRing::new(MasterKey::generate()).new_account_key().1,
        settings: serde_json::json!({}),
        created_at: at,
    };
    let user = User {
        id: UserId::new(),
        email: format!("{}@example.test", uuid::Uuid::new_v4()),
        name: "A User".to_owned(),
        password_hash: None,
        status: UserStatus::Active,
        created_at: at,
    };
    let envelope = EnvelopeRow {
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
        email_subject: "Please sign".to_owned(),
        email_blurb: String::new(),
        current_routing_order: None,
        voided_reason: None,
        purge_state: "unpurged".to_owned(),
        transform_pdf_fields: false,
    };
    let record = next_record(
        None,
        AuditEvent {
            envelope_id: envelope.id,
            at,
            actor: Actor::System,
            action: "Created".to_owned(),
            details: BTreeMap::new(),
            client_ip: None,
            envelope_status: EnvelopeStatus::Created,
        },
    );
    let event = AuditEventRow {
        account_id: account.id,
        hash: audit_hash(&record).unwrap(),
        record,
    };
    let viewer = Viewer {
        user: user.id,
        admin: false,
    };
    let mut tx = store.begin().await.unwrap();
    tx.upsert_account(&account).await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    tx.insert_envelope(account.id, &envelope).await.unwrap();
    assert!(
        tx.append_audit_event(account.id, &viewer, &event)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    (account.id, viewer, event)
}

/// In a schema of its own, runs each of `statements` on a connection of its
/// own, expects the audit trigger to refuse each, and the event to read
/// back unchanged through the store. Skipped without `SIGNXLINE_TEST_PG_URL`.
async fn refused(statements: &[&'static str]) {
    let Ok(base) = std::env::var("SIGNXLINE_TEST_PG_URL") else {
        println!("skipped: SIGNXLINE_TEST_PG_URL unset");
        return;
    };
    let schema = format!("t_{}", uuid::Uuid::new_v4().simple());
    let mut admin = PgConnection::connect(&base).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&mut admin)
        .await
        .unwrap();
    let url = url_with_schema(&base, &schema);
    let store = PgStore::open(&url).await.unwrap();
    store.migrate().await.unwrap();
    let (account, viewer, event) = stored_audit_event(&store).await;

    let mut raw = PgConnection::connect(&url).await.unwrap();
    for &sql in statements {
        let err = sqlx::query(sql)
            .execute(&mut raw)
            .await
            .expect_err("the audit trigger refuses it");
        assert!(err.to_string().contains("append-only"), "{sql}: {err}");
    }
    raw.close().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.audit_events(account, &viewer, event.record.envelope_id)
            .await
            .unwrap(),
        [event]
    );
    tx.commit().await.unwrap();
    drop(store);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&mut admin)
        .await
        .unwrap();
}

#[tokio::test]
async fn audit_update_refused() {
    refused(&[
        "UPDATE audit_event SET action = 'x'",
        // An upsert of a stored (envelope_id, seq) updates it: refused too.
        "INSERT INTO audit_event (account_id, envelope_id, seq, at, actor_user_id, actor_name,
                                  action, details, client_ip, envelope_status, prev_hash, hash)
         SELECT account_id, envelope_id, seq, at, actor_user_id, actor_name, action, details,
                client_ip, envelope_status, prev_hash, hash
         FROM audit_event WHERE TRUE
         ON CONFLICT (envelope_id, seq) DO UPDATE SET action = 'x'",
    ])
    .await;
}

#[tokio::test]
async fn audit_delete_refused() {
    refused(&["DELETE FROM audit_event", "TRUNCATE audit_event"]).await;
}
