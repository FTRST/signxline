//! Runs `storetest` against PostgreSQL. Needs `SIGNXLINE_TEST_PG_URL`
//! (`make test-pg` sets it); without it the test is skipped. Each case gets a
//! schema of its own, dropped afterwards.

use std::collections::BTreeMap;
use std::sync::Arc;

use signxline_core::audit::{Actor, AuditEvent, audit_hash, next_record, verify_chain};
use signxline_core::envelope::{EnvelopeStatus, Folder};
use signxline_core::{AccountId, BlobId, EnvelopeId, KeyRing, MasterKey, UserId};
use signxline_store::postgres::PgStore;
use signxline_store::{
    Account, AccountChange, AuditEventRow, BlobMeta, DocumentRow, EnvelopePrepRow, EnvelopeRow,
    Migration, Store, User, UserStatus, Viewer, store_from_url, storetest,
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
    let (account, viewer, event) = stored_envelope(store, None, |_| Actor::System).await;
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.append_audit_event(
            account,
            &viewer,
            &event,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    (account, viewer, event)
}

/// Writes a document the way a server before the templates migration did:
/// the document insert's visibility check reads the envelope's `kind` column.
async fn insert_old_document(raw: &mut PgConnection, d: &DocumentRow) {
    sqlx::query(
        "INSERT INTO document (envelope_id, document_id, doc_order, name, file_extension,
                               blob_id, size, sha256, source_blob_id, source_extension)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, NULL, NULL)",
    )
    .bind(d.envelope_id.to_string())
    .bind(i32::try_from(d.document_id).unwrap())
    .bind(i32::try_from(d.order).unwrap())
    .bind(&d.name)
    .bind(&d.file_extension)
    .bind(d.blob_id.to_string())
    .bind(i64::try_from(d.size).unwrap())
    .bind(d.sha256.to_vec())
    .execute(&mut *raw)
    .await
    .unwrap();
}

/// Writes an envelope the way a server before the templates migration did:
/// without the `kind` column, which defaults to `envelope` (Plan 2.1 §7).
async fn insert_old_envelope(raw: &mut PgConnection, e: &EnvelopeRow) {
    sqlx::query(
        "INSERT INTO envelope (id, account_id, sender_user_id, status, version, folder,
            deleted_at, created_at, sent_at, delivered_at, completed_at, declined_at, voided_at,
            last_status_at, email_subject, email_blurb, current_routing_order, voided_reason,
            purge_state, transform_pdf_fields)
         VALUES ($1, $2, $3, $4, 1, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)",
    )
    .bind(e.id.to_string())
    .bind(e.account_id.to_string())
    .bind(e.sender_user_id.to_string())
    .bind(e.status.as_str())
    .bind(e.folder.as_str())
    .bind(e.deleted_at)
    .bind(e.created_at)
    .bind(e.sent_at)
    .bind(e.delivered_at)
    .bind(e.completed_at)
    .bind(e.declined_at)
    .bind(e.voided_at)
    .bind(e.last_status_at)
    .bind(&e.email_subject)
    .bind(&e.email_blurb)
    .bind(e.current_routing_order.map(|n| i32::try_from(n).unwrap()))
    .bind(&e.voided_reason)
    .bind(&e.purge_state)
    .bind(e.transform_pdf_fields)
    .execute(&mut *raw)
    .await
    .unwrap();
}

/// Stores an account, its sender and an envelope. Returns the envelope's
/// first audit event too, by the `actor` made from the sender, not stored.
async fn stored_envelope(
    store: &dyn Store,
    legacy: Option<&str>,
    actor: impl FnOnce(&User) -> Actor,
) -> (AccountId, Viewer, AuditEventRow) {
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
        email_subject: "Please sign".to_owned(),
        email_blurb: String::new(),
        current_routing_order: None,
        voided_reason: None,
        brand: None,
        brand_locked: false,
        purge_state: "unpurged".to_owned(),
        transform_pdf_fields: false,
    };
    let record = next_record(
        None,
        AuditEvent {
            envelope_id: envelope.id,
            at,
            actor: actor(&user),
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
    let viewer = Viewer::new(user.id, false);
    if let Some(url) = legacy {
        storetest::legacy_account(url, &account).await;
    }
    let mut tx = store.begin().await.unwrap();
    if legacy.is_none() {
        tx.upsert_account(&account).await.unwrap();
    }
    tx.upsert_user(&user).await.unwrap();
    if legacy.is_none() {
        tx.insert_envelope(account.id, &envelope).await.unwrap();
    }
    tx.commit().await.unwrap();
    if let Some(url) = legacy {
        let mut raw = PgConnection::connect(url).await.unwrap();
        insert_old_envelope(&mut raw, &envelope).await;
        raw.close().await.unwrap();
    }
    (account.id, viewer, event)
}

/// A new schema: a connection to drop it with, its name and the URL that uses
/// it. `None` without `SIGNXLINE_TEST_PG_URL`.
async fn own_schema() -> Option<(PgConnection, String, String)> {
    let Ok(base) = std::env::var("SIGNXLINE_TEST_PG_URL") else {
        println!("skipped: SIGNXLINE_TEST_PG_URL unset");
        return None;
    };
    let schema = format!("t_{}", uuid::Uuid::new_v4().simple());
    let mut admin = PgConnection::connect(&base).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&mut admin)
        .await
        .unwrap();
    let url = url_with_schema(&base, &schema);
    Some((admin, schema, url))
}

/// In a schema of its own, runs each of `statements` on a connection of its
/// own, expects it to be refused with an error that contains `expected`, and
/// the event to read back unchanged through the store. Skipped without
/// `SIGNXLINE_TEST_PG_URL`.
async fn refused(statements: &[&'static str], expected: &str) {
    let Some((mut admin, schema, url)) = own_schema().await else {
        return;
    };
    let store = PgStore::open(&url).await.unwrap();
    store.migrate().await.unwrap();
    let (account, viewer, event) = stored_audit_event(&store).await;

    let mut raw = PgConnection::connect(&url).await.unwrap();
    for &sql in statements {
        let err = sqlx::query(sql)
            .execute(&mut raw)
            .await
            .expect_err("it is refused");
        assert!(err.to_string().contains(expected), "{sql}: {err}");
    }
    raw.close().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.audit_events(
            account,
            &viewer,
            event.record.envelope_id,
            signxline_store::EnvelopeKind::Envelope
        )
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
    refused(
        &[
            "UPDATE audit_event SET action = 'x'",
            // An upsert of a stored (envelope_id, seq) updates it: refused too.
            "INSERT INTO audit_event (account_id, envelope_id, seq, at, actor_user_id, actor_name,
                                  action, details, client_ip, envelope_status, prev_hash, hash)
         SELECT account_id, envelope_id, seq, at, actor_user_id, actor_name, action, details,
                client_ip, envelope_status, prev_hash, hash
         FROM audit_event WHERE TRUE
         ON CONFLICT (envelope_id, seq) DO UPDATE SET action = 'x'",
        ],
        "append-only",
    )
    .await;
}

#[tokio::test]
async fn audit_delete_refused() {
    refused(
        &["DELETE FROM audit_event", "TRUNCATE audit_event"],
        "append-only",
    )
    .await;
}

/// The migrations before the one with this name.
fn migrations_before(store: &dyn Store, name: &str) -> &'static [Migration] {
    let all = store.migrations();
    &all[..all.iter().position(|m| m.name == name).unwrap()]
}

/// An event written before `actor_kind` existed reads back as it was, and its
/// hash still verifies.
#[tokio::test]
async fn an_older_audit_event_still_verifies() {
    let Some((mut admin, schema, url)) = own_schema().await else {
        return;
    };
    let store = PgStore::open(&url).await.unwrap();
    store
        .migrate_with(migrations_before(&store, "signing"))
        .await
        .unwrap();
    let (account, viewer, event) = stored_envelope(&store, Some(&url), |user| Actor::User {
        id: user.id,
        name: user.name.clone(),
    })
    .await;
    let r = &event.record;
    let mut raw = PgConnection::connect(&url).await.unwrap();
    sqlx::query(
        "INSERT INTO audit_event (account_id, envelope_id, seq, at, actor_user_id, actor_name,
                                  action, details, client_ip, envelope_status, prev_hash, hash)
         VALUES ($1, $2, 1, $3, $4, 'A User', $5, '{}', NULL, 'created', $6, $7)",
    )
    .bind(account.to_string())
    .bind(r.envelope_id.to_string())
    .bind(r.at)
    .bind(viewer.owner.to_string())
    .bind(&r.action)
    .bind(r.prev_hash.to_vec())
    .bind(event.hash.to_vec())
    .execute(&mut raw)
    .await
    .unwrap();
    raw.close().await.unwrap();

    store.migrate().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let read = tx
        .audit_events(
            account,
            &viewer,
            r.envelope_id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await;
    let read = read.unwrap();
    assert_eq!(read, [event]);
    assert_eq!(
        verify_chain(&[(read[0].record.clone(), read[0].hash)]),
        Ok(())
    );
    tx.commit().await.unwrap();
    drop(store);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&mut admin)
        .await
        .unwrap();
}

#[tokio::test]
async fn audit_actor_kind_checked() {
    let statement = |actor: &str| -> &'static str {
        let sql = format!(
            "INSERT INTO audit_event (account_id, envelope_id, seq, at, actor_kind, actor_user_id,
                                      actor_name, action, details, client_ip, envelope_status,
                                      prev_hash, hash)
             SELECT account_id, envelope_id, seq + 1, at, {actor}, action, details, client_ip,
                    envelope_status, prev_hash, hash
             FROM audit_event"
        );
        sql.leak()
    };
    refused(
        &[
            statement("'user', 'x', 'X'"),
            statement("'recipient', NULL, NULL"),
        ],
        "violates check constraint",
    )
    .await;
}

/// A new schema, and the URL of a store in it; `None` without
/// `SIGNXLINE_TEST_PG_URL`. Drop it with [`drop_schema`].
async fn new_schema() -> Option<(String, String, String)> {
    let Ok(base) = std::env::var("SIGNXLINE_TEST_PG_URL") else {
        println!("skipped: SIGNXLINE_TEST_PG_URL unset");
        return None;
    };
    let schema = format!("t_{}", uuid::Uuid::new_v4().simple());
    let mut admin = PgConnection::connect(&base).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&mut admin)
        .await
        .unwrap();
    admin.close().await.unwrap();
    let url = url_with_schema(&base, &schema);
    Some((base, schema, url))
}

async fn drop_schema(base: &str, schema: &str) {
    let mut admin = PgConnection::connect(base).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&mut admin)
        .await
        .unwrap();
    admin.close().await.unwrap();
}

/// The two preparation error columns are set together or not at all.
#[tokio::test]
async fn preparation_error_pair_checked() {
    let Some((base, schema, url)) = new_schema().await else {
        return;
    };
    let store = PgStore::open(&url).await.unwrap();
    store.migrate().await.unwrap();
    let (_, _, event) = stored_audit_event(&store).await;
    let e = event.record.envelope_id.to_string();

    let mut raw = PgConnection::connect(&url).await.unwrap();
    for sql in [
        "UPDATE envelope SET preparation_error_code = 'INVALID_REQUEST_PARAMETER' WHERE id = $1",
        "UPDATE envelope SET preparation_error_document_id = 1 WHERE id = $1",
    ] {
        let err = sqlx::query(sql)
            .bind(&e)
            .execute(&mut raw)
            .await
            .expect_err("the CHECK refuses it");
        assert!(
            err.to_string().contains("envelope_preparation_error_pair"),
            "{sql}: {err}"
        );
    }
    for sql in [
        "UPDATE envelope SET preparation_error_code = 'INVALID_REQUEST_PARAMETER',
                             preparation_error_document_id = 1 WHERE id = $1",
        "UPDATE envelope SET preparation_error_code = NULL,
                             preparation_error_document_id = NULL WHERE id = $1",
    ] {
        let done = sqlx::query(sql).bind(&e).execute(&mut raw).await.unwrap();
        assert_eq!(done.rows_affected(), 1, "{sql}");
    }
    raw.close().await.unwrap();
    drop(store);
    drop_schema(&base, &schema).await;
}

/// An account, its sender, and what `migration_blocks_transform_drafts`
/// writes: a draft with the envelope flag and documents 2 (order 1) and 1
/// (order 2), a draft with the flag and no document, a draft without the
/// flag and a sent envelope with it, each but the second with a document.
/// Only store methods that the schema before Plan 1.4b has are used.
async fn transform_drafts(store: &dyn Store, url: &str) -> (AccountId, Viewer, [EnvelopeId; 4]) {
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
    let draft = |transform: bool| EnvelopeRow {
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
        email_subject: "Please sign".to_owned(),
        email_blurb: String::new(),
        current_routing_order: None,
        voided_reason: None,
        brand: None,
        brand_locked: false,
        purge_state: "unpurged".to_owned(),
        transform_pdf_fields: transform,
    };
    let sent = EnvelopeRow {
        kind: signxline_store::EnvelopeKind::Envelope,
        status: EnvelopeStatus::Sent,
        folder: Folder::SentItems,
        sent_at: Some(at),
        ..draft(true)
    };
    let envelopes = [draft(true), draft(true), draft(false), sent];
    let viewer = Viewer::new(user.id, false);
    let blob = || {
        let id = BlobId::new();
        BlobMeta {
            id,
            account_id: account.id,
            sha256: [7; 32],
            size: 10,
            content_type: "application/pdf".to_owned(),
            wrapped_dek: account.wrapped_key.clone(),
            storage_key: format!("{}/{id}", account.id),
            created_at: at,
        }
    };
    let document =
        |envelope: EnvelopeId, document_id: u32, order: u32, blob: &BlobMeta| DocumentRow {
            envelope_id: envelope,
            document_id,
            order,
            name: format!("Document {document_id}"),
            file_extension: "pdf".to_owned(),
            blob_id: blob.id,
            size: blob.size,
            sha256: blob.sha256,
            source: None,
            reflow: None,
        };
    let (a, v) = (account.id, viewer);
    storetest::legacy_account(url, &account).await;
    let mut tx = store.begin().await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
    let mut raw = PgConnection::connect(url).await.unwrap();
    for e in &envelopes {
        insert_old_envelope(&mut raw, e).await;
    }
    raw.close().await.unwrap();
    let docs = [
        (envelopes[0].id, 2, 1),
        (envelopes[0].id, 1, 2),
        (envelopes[2].id, 1, 1),
        (envelopes[3].id, 1, 1),
    ];
    let mut tx = store.begin().await.unwrap();
    let mut written = Vec::new();
    for (e, document_id, order) in docs {
        let b = blob();
        tx.insert_blob_meta(&b).await.unwrap();
        written.push(document(e, document_id, order, &b));
    }
    tx.commit().await.unwrap();
    let mut raw = PgConnection::connect(url).await.unwrap();
    for d in &written {
        insert_old_document(&mut raw, d).await;
    }
    raw.close().await.unwrap();
    let _ = (a, v);
    (a, v, envelopes.map(|e| e.id))
}

/// The migration of Plan 1.4b blocks a draft whose envelope flag is set and
/// that has documents, with an error on its first document, and enqueues no
/// job. It runs on a database migrated with the migrations before
/// it, by its name, whatever its number.
#[tokio::test]
async fn migration_blocks_transform_drafts() {
    let Some((base, schema, url)) = new_schema().await else {
        return;
    };
    let store = PgStore::open(&url).await.unwrap();
    let before = migrations_before(&store, "pdf_server");
    store.migrate_with(before).await.unwrap();
    let (a, v, [blocked, empty, plain, sent]) = transform_drafts(&store, &url).await;
    store.migrate().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.envelope_prep(a, &v, blocked, signxline_store::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(EnvelopePrepRow {
            envelope_id_stamping: false,
            preparation_error: Some(("INVALID_REQUEST_PARAMETER".to_owned(), 2)),
            preparation_blocked: true,
            completion_budget: None,
        })
    );
    for e in [empty, plain, sent] {
        assert_eq!(
            tx.envelope_prep(a, &v, e, signxline_store::EnvelopeKind::Envelope)
                .await
                .unwrap(),
            Some(EnvelopePrepRow::default()),
            "{e}"
        );
    }
    for e in [blocked, empty, plain, sent] {
        for d in tx
            .document_preps(a, &v, e, signxline_store::EnvelopeKind::Envelope)
            .await
            .unwrap()
        {
            assert!(!d.transform_pdf_fields, "{e}: {d:?}");
        }
    }
    tx.commit().await.unwrap();

    let mut raw = PgConnection::connect(&url).await.unwrap();
    let (documents, flagged, jobs): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM document),
                (SELECT count(*) FROM document WHERE transform_pdf_fields),
                (SELECT count(*) FROM job)",
    )
    .fetch_one(&mut raw)
    .await
    .unwrap();
    assert_eq!((documents, flagged, jobs), (4, 0, 0));
    raw.close().await.unwrap();
    drop(store);
    drop_schema(&base, &schema).await;
}

#[tokio::test]
async fn completion_storage() {
    let Some((mut admin, schema, url)) = own_schema().await else {
        return;
    };
    let open = || async { Arc::new(PgStore::open(&url).await.unwrap()) };
    storetest::completion::completion_candidates(open().await).await;
    let mut raw = PgConnection::connect(&url).await.unwrap();
    storetest::completion::completion_rows(open().await).await;
    for sql in [
        "UPDATE sealed_file SET size=0",
        "DELETE FROM sealed_file",
        "TRUNCATE sealed_file",
    ] {
        let err = sqlx::query(sql).execute(&mut raw).await.unwrap_err();
        assert!(err.to_string().contains("immutable"), "{err}");
    }
    raw.close().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&mut admin)
        .await
        .unwrap();
}

/// `account_change` is only ever added to (Plan 3.5 spec §8).
#[tokio::test]
async fn account_change_is_append_only() {
    let Some((mut admin, schema, url)) = own_schema().await else {
        return;
    };
    let store = PgStore::open(&url).await.unwrap();
    store.migrate().await.unwrap();
    let account = stored_audit_event(&store).await.0;
    let before = stored_change(&store, account).await;
    let mut raw = PgConnection::connect(&url).await.unwrap();
    for sql in [
        "UPDATE account_change SET action = 'x'",
        "DELETE FROM account_change",
        "TRUNCATE account_change",
        "INSERT INTO account_change (account_id, seq, at, action, details)
         SELECT account_id, seq, at, action, details FROM account_change WHERE TRUE
         ON CONFLICT (account_id, seq) DO UPDATE SET action = 'x'",
    ] {
        let err = sqlx::query(sql).execute(&mut raw).await.expect_err(sql);
        assert!(err.to_string().contains("append-only"), "{sql}: {err}");
    }
    raw.close().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.account_changes(account).await.unwrap(), [(1, before)]);
    tx.commit().await.unwrap();
    drop(store);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&mut admin)
        .await
        .unwrap();
}

/// Stores a change of the account's settings and returns it.
async fn stored_change(store: &dyn Store, account_id: AccountId) -> AccountChange {
    let change = AccountChange {
        account_id,
        at: time::OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap(),
        actor: None,
        client_ip: None,
        action: "settings".to_owned(),
        details: serde_json::json!({}),
    };
    let mut tx = store.begin().await.unwrap();
    tx.append_account_change(&change).await.unwrap();
    tx.commit().await.unwrap();
    change
}

/// The reflow columns of Plan 2.4: NULL on every existing document; a kind
/// only with its resolved document and the reverse; settings only with a
/// kind and in range.
#[tokio::test]
async fn reflow_columns_checked() {
    let Some((base, schema, url)) = new_schema().await else {
        return;
    };
    let store = PgStore::open(&url).await.unwrap();
    store.migrate().await.unwrap();
    let (_, _, envelopes) = transform_drafts(&store, &url).await;
    let e = envelopes[2].to_string();

    let mut raw = PgConnection::connect(&url).await.unwrap();
    let nulls: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM document WHERE reflow_kind IS NOT NULL
            OR reflow_document IS NOT NULL OR reflow_max_screen_width IS NOT NULL
            OR reflow_toggle IS NOT NULL OR reflow_header_label IS NOT NULL
            OR reflow_remove_empty_tags IS NOT NULL",
    )
    .fetch_one(&mut raw)
    .await
    .unwrap();
    assert_eq!(nulls.0, 0, "existing documents have no reflow");
    for sql in REFLOW_REFUSED {
        let sql = sql.replace("x'7b7d'", "decode('7b7d', 'hex')");
        let err = sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
            .bind(&e)
            .execute(&mut raw)
            .await
            .expect_err(&sql);
        assert!(err.to_string().contains("document_reflow_"), "{sql}: {err}");
    }
    for sql in REFLOW_TAKEN {
        let sql = sql.replace("x'7b7d'", "decode('7b7d', 'hex')");
        let done = sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
            .bind(&e)
            .execute(&mut raw)
            .await
            .expect(&sql);
        assert_eq!(done.rows_affected(), 1, "{sql}");
    }
    raw.close().await.unwrap();
    drop(store);
    drop_schema(&base, &schema).await;
}

/// Updates of the one document of an envelope (`$1`) that the reflow
/// columns' CHECKs refuse, from a document without a reflow.
const REFLOW_REFUSED: [&str; 10] = [
    "UPDATE document SET reflow_kind = 'pdf', reflow_document = x'7b7d' WHERE envelope_id = $1",
    "UPDATE document SET reflow_kind = 'html' WHERE envelope_id = $1",
    "UPDATE document SET reflow_document = x'7b7d' WHERE envelope_id = $1",
    "UPDATE document SET reflow_max_screen_width = 800 WHERE envelope_id = $1",
    "UPDATE document SET reflow_toggle = TRUE WHERE envelope_id = $1",
    "UPDATE document SET reflow_header_label = 'Order' WHERE envelope_id = $1",
    "UPDATE document SET reflow_remove_empty_tags = 'p' WHERE envelope_id = $1",
    "UPDATE document SET reflow_kind = 'html', reflow_document = x'7b7d',
        reflow_max_screen_width = 0 WHERE envelope_id = $1",
    "UPDATE document SET reflow_kind = 'html', reflow_document = x'7b7d',
        reflow_max_screen_width = 10001 WHERE envelope_id = $1",
    "UPDATE document SET reflow_kind = 'html', reflow_document = x'7b7d',
        reflow_header_label = '' WHERE envelope_id = $1",
];

/// Updates the CHECKs take, in order, ending without a reflow.
const REFLOW_TAKEN: [&str; 5] = [
    "UPDATE document SET reflow_kind = 'html', reflow_document = x'7b7d',
        reflow_max_screen_width = 1, reflow_toggle = FALSE,
        reflow_header_label = 'Order', reflow_remove_empty_tags = 'p,div'
     WHERE envelope_id = $1",
    "UPDATE document SET reflow_max_screen_width = 10000 WHERE envelope_id = $1",
    "UPDATE document SET reflow_kind = 'template' WHERE envelope_id = $1",
    "UPDATE document SET reflow_max_screen_width = NULL, reflow_toggle = NULL,
        reflow_header_label = NULL, reflow_remove_empty_tags = NULL
     WHERE envelope_id = $1",
    "UPDATE document SET reflow_kind = NULL, reflow_document = NULL WHERE envelope_id = $1",
];

mod rights;

#[tokio::test]
async fn upgrade_keeps_rights() {
    upgrade_from("templates").await;
    upgrade_from("rights").await;
    upgrade_from("identity").await;
}
async fn upgrade_from(next: &str) {
    let Some((mut admin, schema, url)) = own_schema().await else {
        return;
    };
    let store = Arc::new(PgStore::open(&url).await.unwrap());
    let mut raw = PgConnection::connect(&url).await.unwrap();
    store
        .migrate_with(migrations_before(&*store, next))
        .await
        .unwrap();
    if next == "identity" {
        sqlx::query(
            "INSERT INTO app_user (id,email,name,status,created_at)
                     VALUES ('u','u@test','U','active','1970-01-01 00:00:01+00')",
        )
        .execute(&mut raw)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO console_pending(id_hash,session_hash,expires_at,destination)
                     VALUES ($1,$2,'1970-01-01 00:00:03+00','console')",
        )
        .bind(vec![1u8; 32])
        .bind(vec![2u8; 32])
        .execute(&mut raw)
        .await
        .unwrap();
        sqlx::query("INSERT INTO login_session(session_hash,user_id,created_at,expires_at,totp_passed,totp_failures)
                     VALUES ($1,'u','1970-01-01 00:00:01+00','1970-01-01 00:00:03+00',FALSE,0)").bind(vec![3u8;32]).execute(&mut raw).await.unwrap();
    } else {
        sqlx::raw_sql(rights::OLD_MEMBERS)
            .execute(&mut raw)
            .await
            .unwrap();
    }
    if next == "rights" {
        sqlx::raw_sql(rights::OLD_TEMPLATE)
            .execute(&mut raw)
            .await
            .unwrap();
    }
    store.migrate().await.unwrap();
    if next == "rights" {
        assert_eq!(
            sqlx::query_scalar::<_, i64>(rights::KEPT)
                .fetch_one(&mut raw)
                .await
                .unwrap(),
            1
        );
    }
    if next == "identity" {
        sqlx::query("INSERT INTO identity_permit VALUES ('u','2026-01-01')")
            .execute(&mut raw)
            .await
            .unwrap();
        // A legacy row has no freshness requirement. Exercise the optional
        // console guard directly, since the console never asks for prompt=login.
        assert_eq!(sqlx::query("UPDATE console_pending SET force_login_at='1970-01-01 00:00:02+00' WHERE force_login_at IS NULL")
            .execute(&mut raw).await.unwrap().rows_affected(),1);
        let mut tx = store.begin().await.unwrap();
        let now = OffsetDateTime::from_unix_timestamp(2).unwrap();
        assert!(
            !tx.rebind_console_pending([1; 32], [2; 32], [3; 32], now)
                .await
                .unwrap()
        );
        assert!(tx.console_pending([1; 32], [2; 32], now).await.unwrap());
        tx.rollback().await.unwrap();
        sqlx::query("SELECT force_login_at FROM auth_request")
            .execute(&mut raw)
            .await
            .unwrap();
    } else {
        let n: i64 = sqlx::query_scalar(rights::UPGRADED)
            .fetch_one(&mut raw)
            .await
            .unwrap();
        assert_eq!(n, 2);
    }
    raw.close().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&mut admin)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_new_account_has_profiles_and_groups() {
    let Some((mut admin, schema, url)) = own_schema().await else {
        return;
    };
    let store = Arc::new(PgStore::open(&url).await.unwrap());
    let mut raw = PgConnection::connect(&url).await.unwrap();
    store.migrate().await.unwrap();
    storetest::new_account_rights(store.clone()).await;
    let counts: (i64, i64, i64) = sqlx::query_as(rights::BUILTINS)
        .fetch_one(&mut raw)
        .await
        .unwrap();
    assert_eq!(counts, (3, 2, 1));
    raw.close().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&mut admin)
        .await
        .unwrap();
}

#[tokio::test]
async fn closed_host() {
    let Some((mut admin, schema, url)) = own_schema().await else {
        return;
    };
    let store = Arc::new(PgStore::open(&url).await.unwrap());
    storetest::closed_host(store).await;

    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&mut admin)
        .await
        .unwrap();
}

#[tokio::test]
async fn brand_scope() {
    let Some((base, schema, url)) = new_schema().await else {
        return;
    };
    storetest::brand_scope(Arc::new(PgStore::open(&url).await.unwrap())).await;
    drop_schema(&base, &schema).await;
}

#[tokio::test]
async fn group_hold() {
    let Some((base, schema, url)) = new_schema().await else {
        return;
    };
    storetest::group_hold(Arc::new(PgStore::open(&url).await.unwrap())).await;
    drop_schema(&base, &schema).await;
}

#[tokio::test]
async fn sms_upgrade() {
    let Some((base, schema, url)) = new_schema().await else {
        return;
    };
    let store = PgStore::open(&url).await.unwrap();
    store
        .migrate_with(migrations_before(&store, "sms"))
        .await
        .unwrap();
    let (account, _, [_, _, _, sent]) = transform_drafts(&store, &url).await;
    let mut raw = PgConnection::connect(&url).await.unwrap();
    sqlx::query("INSERT INTO recipient(envelope_id,recipient_id,recipient_id_guid,kind,routing_order,name,email,status) VALUES ($1,1,'11111111-1111-4111-8111-111111111111','signer',1,'Jo','jo@example.org','sent')").bind(sent.to_string()).execute(&mut raw).await.unwrap();
    sqlx::query("INSERT INTO signing_link(token_hash,recipient_guid,link_version,created_at,expires_at) VALUES ($1,'11111111-1111-4111-8111-111111111111',1,'2026-01-01 00:00:00+00','2027-01-01 00:00:00+00')").bind(vec![1u8;32]).execute(&mut raw).await.unwrap();
    sqlx::query("INSERT INTO signing_session(id,secret_hash,recipient_guid,auth_version,access_ok,read_only,created_at,last_seen_at) VALUES ('22222222-2222-4222-8222-222222222222',$1,'11111111-1111-4111-8111-111111111111',1,TRUE,FALSE,'2026-01-01 00:00:00+00','2026-01-01 00:00:00+00')").bind(vec![2u8;32]).execute(&mut raw).await.unwrap();
    sqlx::query("INSERT INTO notice_cursor(envelope_id,recipient_guid,activated_at,next_index,address_version,generation,reminder_generation) VALUES ($1,'11111111-1111-4111-8111-111111111111',1000,1,1,1,1)").bind(sent.to_string()).execute(&mut raw).await.unwrap();
    sqlx::query("INSERT INTO email_outbox(id,recipient_guid,kind,status,address_hash,generation,occurrence,address_version) VALUES ('33333333-3333-4333-8333-333333333333','11111111-1111-4111-8111-111111111111','reminder','queued',$1,1,1,1)").bind(vec![7u8, 86, 72, 153, 127, 28, 42, 184, 201, 222, 227, 95, 51, 74, 212, 154, 133, 218, 172, 112, 155, 144, 229, 114, 86, 68, 124, 138, 2, 71, 5, 203]).execute(&mut raw).await.unwrap();
    sqlx::query("UPDATE recipient SET access_code_hash='old' WHERE envelope_id=$1")
        .bind(sent.to_string())
        .execute(&mut raw)
        .await
        .unwrap();
    for (id, status) in [(2, "completed"), (3, "declined")] {
        sqlx::query("INSERT INTO recipient(envelope_id,recipient_id,recipient_id_guid,kind,routing_order,name,email,status,access_code_hash) VALUES ($1,$2,$3,'signer',1,'Bo','bo@example.org',$4,'old')").bind(sent.to_string()).bind(id).bind(status).bind(status).execute(&mut raw).await.unwrap();
    }
    store.migrate().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let at = signxline_store::RecipientAt {
        account,
        envelope: sent,
        recipient: 1,
        guid: "11111111-1111-4111-8111-111111111111".parse().unwrap(),
        auth_version: 1,
    };
    tx.keep_phone_proof(
        "22222222-2222-4222-8222-222222222222".parse().unwrap(),
        &at,
        None,
        true,
    )
    .await
    .unwrap();
    let mail = tx
        .mail_place("33333333-3333-4333-8333-333333333333".parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert!(mail.same_address);
    tx.commit().await.unwrap();
    let proofs: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT final_proof FROM recipient WHERE envelope_id=$1 ORDER BY recipient_id",
    )
    .bind(sent.to_string())
    .fetch_all(&mut raw)
    .await
    .unwrap();
    assert_eq!(proofs.len(), 3);
    for proof in proofs {
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&proof.unwrap()).unwrap(),
            serde_json::json!({"accessCode":true})
        );
    }
    let hash:Vec<u8>=sqlx::query_scalar("SELECT m.address_hash FROM recipient r JOIN signing_link l ON l.recipient_guid=r.recipient_id_guid AND l.link_version=r.link_version JOIN signing_session s ON s.recipient_guid=l.recipient_guid AND s.auth_version=r.auth_version JOIN email_outbox m ON m.recipient_guid=l.recipient_guid JOIN notice_cursor n ON n.recipient_guid=m.recipient_guid WHERE r.delivery='email' AND r.phone_check IS NULL AND s.phone_proved_at IS NULL AND m.channel='email' AND m.status='queued' AND n.next_index=1").fetch_one(&mut raw).await.unwrap();
    assert_eq!(
        hash,
        vec![
            7, 86, 72, 153, 127, 28, 42, 184, 201, 222, 227, 95, 51, 74, 212, 154, 133, 218, 172,
            112, 155, 144, 229, 114, 86, 68, 124, 138, 2, 71, 5, 203
        ]
    );
    raw.close().await.unwrap();
    drop_schema(&base, &schema).await;
}

#[tokio::test]
async fn hosted_upgrade() {
    let Some((base, schema, url)) = new_schema().await else {
        return;
    };
    storetest::hosted::hosted_upgrade(Arc::new(PgStore::open(&url).await.unwrap()), &url).await;
    drop_schema(&base, &schema).await;
}

#[tokio::test]
async fn hosted_accounts() {
    let Some((base, schema, url)) = new_schema().await else {
        return;
    };
    storetest::hosted::hosted_accounts(Arc::new(PgStore::open(&url).await.unwrap())).await;
    drop_schema(&base, &schema).await;
}

#[tokio::test]
async fn operators() {
    let Some((base, schema, url)) = new_schema().await else {
        return;
    };
    storetest::hosted::operators(Arc::new(PgStore::open(&url).await.unwrap())).await;
    drop_schema(&base, &schema).await;
}

#[tokio::test]
async fn account_providers() {
    let Some((base, schema, url)) = new_schema().await else {
        return;
    };
    storetest::hosted::account_providers(Arc::new(PgStore::open(&url).await.unwrap())).await;
    drop_schema(&base, &schema).await;
}

#[tokio::test]
async fn hosted_signup() {
    let Some((base, schema, url)) = new_schema().await else {
        return;
    };
    storetest::hosted::hosted_signup(Arc::new(PgStore::open(&url).await.unwrap())).await;
    drop_schema(&base, &schema).await;
}

#[tokio::test]
async fn hosted_races() {
    let Some((base, schema, url)) = new_schema().await else {
        return;
    };
    storetest::hosted::hosted_races(Arc::new(PgStore::open(&url).await.unwrap())).await;
    drop_schema(&base, &schema).await;
}

/// A worker asks for a job while another process is in the middle of a migration that its
/// version doesn't cope with.
#[tokio::test]
async fn no_job_during_a_migration_that_outdates_the_worker() {
    let Some((base, schema, url)) = new_schema().await else {
        return;
    };
    let store = Arc::new(PgStore::open(&url).await.unwrap());
    store.migrate().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let new = signxline_store::NewJob {
        kind: "k".to_owned(),
        ..Default::default()
    };
    tx.enqueue_job(new).await.unwrap();
    tx.commit().await.unwrap();

    let mut newer = store.migrations().to_vec();
    let sql = format!("-- oldest-server: this\nSELECT pg_sleep(2) AS {schema};");
    newer.push(Migration {
        version: newer.last().unwrap().version + 1,
        name: "slow",
        sql: Box::leak(sql.into_boxed_str()),
    });
    let other = PgStore::open(&url).await.unwrap();
    let migration = tokio::spawn(async move { other.migrate_with(&newer).await });
    let mut raw = PgConnection::connect(&base).await.unwrap();
    let running = "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
        WHERE query LIKE '%pg_sleep(2) AS ' || $1 || '%' AND pid <> pg_backend_pid())";
    while !migration.is_finished() {
        let query = sqlx::query_scalar(running).bind(&schema);
        if query.fetch_one(&mut raw).await.unwrap() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let minute = std::time::Duration::from_secs(60);
    let jobs = store.claim_jobs("w", &["k"], 1, minute).await.unwrap();
    migration.await.unwrap().unwrap();
    assert!(jobs.is_empty(), "{jobs:?}");
    drop_schema(&base, &schema).await;
}

#[tokio::test]
async fn hosted_calls() {
    let Some((base, schema, url)) = new_schema().await else {
        return;
    };
    storetest::hosted::hosted_calls(Arc::new(PgStore::open(&url).await.unwrap())).await;
    drop_schema(&base, &schema).await;
}

#[tokio::test]
async fn hosted_calls_race() {
    let Some((base, schema, url)) = new_schema().await else {
        return;
    };
    storetest::hosted::hosted_calls_race(Arc::new(PgStore::open(&url).await.unwrap())).await;
    drop_schema(&base, &schema).await;
}
