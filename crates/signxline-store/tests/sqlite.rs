use std::collections::BTreeMap;
use std::sync::Arc;

use signxline_core::audit::{Actor, AuditEvent, audit_hash, next_record};
use signxline_core::envelope::{EnvelopeStatus, Folder};
use signxline_core::{AccountId, EnvelopeId, KeyRing, MasterKey, UserId};
use signxline_store::sqlite::SqliteStore;
use signxline_store::{
    Account, AuditEventRow, EnvelopeRow, Store, User, UserStatus, Viewer, storetest,
};
use sqlx::Connection;
use sqlx::sqlite::SqliteConnection;
use time::OffsetDateTime;

#[tokio::test]
async fn storetest_on_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let counter = std::sync::atomic::AtomicU32::new(0);
    storetest::run_all(|| {
        let n = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let url = format!(
            "sqlite://{}?mode=rwc",
            dir.path().join(format!("s{n}.db")).display()
        );
        async move { Arc::new(SqliteStore::open(&url).await.unwrap()) as Arc<dyn Store> }
    })
    .await;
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

/// Runs `sql` on a connection of its own to the store's file, expects the
/// audit trigger to refuse it, and the event to read back unchanged.
async fn refused(sql: &'static str) {
    refused_with(sql, "append-only").await;
}

/// Runs `sql` on a raw connection: it must fail with an error that
/// contains `expected`, and the stored audit event must be unchanged.
async fn refused_with(sql: &'static str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}?mode=rwc", dir.path().join("a.db").display());
    let store = SqliteStore::open(&url).await.unwrap();
    store.migrate().await.unwrap();
    let (account, viewer, event) = stored_audit_event(&store).await;

    let mut raw = SqliteConnection::connect(&url).await.unwrap();
    let err = sqlx::query(sql)
        .execute(&mut raw)
        .await
        .expect_err("the audit trigger refuses it");
    assert!(err.to_string().contains(expected), "{sql}: {err}");
    raw.close().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.audit_events(account, &viewer, event.record.envelope_id)
            .await
            .unwrap(),
        [event]
    );
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn audit_update_refused() {
    refused("UPDATE audit_event SET action = 'x'").await;
}

#[tokio::test]
async fn audit_delete_refused() {
    refused("DELETE FROM audit_event").await;
}

/// `REPLACE` deletes the old row without firing the DELETE trigger; the
/// insert trigger refuses a row with the (envelope_id, seq) of a stored one.
#[tokio::test]
async fn audit_replace_refused() {
    refused(
        "REPLACE INTO audit_event (account_id, envelope_id, seq, at, actor_user_id,
                                   actor_name, action, details, client_ip, envelope_status,
                                   prev_hash, hash)
         SELECT account_id, envelope_id, seq, at, actor_user_id, actor_name, 'x', details,
                client_ip, envelope_status, prev_hash, hash
         FROM audit_event",
    )
    .await;
    refused(
        "INSERT OR REPLACE INTO audit_event (account_id, envelope_id, seq, at, actor_user_id,
                                             actor_name, action, details, client_ip,
                                             envelope_status, prev_hash, hash)
         SELECT account_id, envelope_id, seq, at, actor_user_id, actor_name, 'x', details,
                client_ip, envelope_status, prev_hash, hash
         FROM audit_event",
    )
    .await; // `audit_event` is `WITHOUT ROWID`: a REPLACE cannot clash on a rowid
    // with a new (envelope_id, seq) and so delete the stored row.
    refused_with(
        "REPLACE INTO audit_event (rowid, account_id, envelope_id, seq, at, actor_user_id,
                                   actor_name, action, details, client_ip, envelope_status,
                                   prev_hash, hash)
         SELECT rowid, account_id, envelope_id, seq + 1000, at, actor_user_id, actor_name,
                'x', details, client_ip, envelope_status, prev_hash, hash
         FROM audit_event",
        "rowid",
    )
    .await;
}
