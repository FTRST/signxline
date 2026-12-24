//! The SQLite driver: WAL mode, one writer at a time.

mod connect;

use std::collections::{BTreeSet, HashSet};
use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use signxline_core::audit::AuditRecord;
use signxline_core::envelope::{EnvelopeStatus, Folder};
use signxline_core::{
    AccountId, BlobId, EnvelopeId, IntegrationKeyId, JobId, SealedSecret, Secret, UserId,
};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteRow,
};
use sqlx::{QueryBuilder, Row, Sqlite, SqliteConnection, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::envelopes::{
    BLOB_CHECK_CHUNK, PurgeState, actor_from_db, actor_to_db, check_account, check_envelope,
    envelope_status, folder, purge_cutoff, purge_miss, recipient_kind, recipient_status,
    source_from_db, u32_from_db, u64_from_db, u64_to_db,
};
use crate::jobs::{self, LAST_LEASE_EXPIRED};
use crate::migrate::{self, Applied};
use crate::oauth::{
    check_new_signing_key, code_miss, failures_from_db, hash32, refresh_miss, step_from_db,
    step_to_db, used_code_cutoff,
};
use crate::time_text::{format, id, json, parse, to_json};
use crate::{
    Account, AuditEventRow, AuthCode, AuthRequest, BlobMeta, CodeUse, Consent, CustomFieldRow,
    DisclosureRow, DocumentRow, Driver, EnvelopeFilter, EnvelopeRow, InstanceInfo, IntegrationKey,
    Job, JobStatus, KeyPurpose, LoginSession, Membership, Migration, NewJob, Purge, RecipientRow,
    RefreshToken, RefreshUse, Role, RsaPublicKey, SchemaState, SigningKey, Store, StoreError, Tx,
    User, UserStatus, Viewer,
};

/// This driver's migrations, in order. `tests/migration_files.rs` checks them
/// against `migrations/<driver>/`.
pub static MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "foundation",
        sql: include_str!("../../migrations/sqlite/0001_foundation.sql"),
    },
    Migration {
        version: 2,
        name: "jobs",
        sql: include_str!("../../migrations/sqlite/0002_jobs.sql"),
    },
    Migration {
        version: 3,
        name: "oauth",
        sql: include_str!("../../migrations/sqlite/0003_oauth.sql"),
    },
    Migration {
        version: 4,
        name: "envelopes",
        sql: include_str!("../../migrations/sqlite/0004_envelopes.sql"),
    },
    Migration {
        version: 5,
        name: "connect",
        sql: include_str!("../../migrations/sqlite/0005_connect.sql"),
    },
];

/// Every write takes the database's write lock at once, so two writers
/// queue on `busy_timeout` instead of failing when one upgrades a read.
const BEGIN: &str = "BEGIN IMMEDIATE";

pub struct SqliteStore {
    pool: SqlitePool,
}

impl SqliteStore {
    /// Opens `url` (for example `sqlite://data/signxline.db?mode=rwc`) with
    /// `journal_mode=WAL`, `foreign_keys=ON` and `busy_timeout=5000`.
    pub async fn open(url: &str) -> Result<SqliteStore, StoreError> {
        let options = SqliteConnectOptions::from_str(url)
            .map_err(|_| StoreError::Db("invalid SQLite store url".into()))?
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_millis(5000));
        // Switching a new file to WAL needs an exclusive lock that
        // busy_timeout doesn't wait for, so a second process opening the
        // same new file at once gets SQLITE_BUSY: retry for up to 5 s.
        let mut tries = 0;
        let pool = loop {
            match SqlitePoolOptions::new().connect_with(options.clone()).await {
                Ok(pool) => break pool,
                Err(e) if is_busy(&e) && tries < 50 => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => return Err(e.into()),
            }
        };
        Ok(SqliteStore { pool })
    }

    async fn applied(&self) -> Result<Vec<Applied>, StoreError> {
        let exists: Option<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'schema_migration'",
        )
        .fetch_optional(&self.pool)
        .await?;
        if exists.is_none() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query("SELECT version, name, checksum FROM schema_migration")
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|r| {
                Ok(Applied {
                    version: r.try_get("version")?,
                    name: r.try_get("name")?,
                    checksum: r.try_get("checksum")?,
                })
            })
            .collect()
    }
}

#[async_trait]
impl Store for SqliteStore {
    fn driver(&self) -> Driver {
        Driver::Sqlite
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    async fn check_schema(&self, migrations: &[Migration]) -> Result<SchemaState, StoreError> {
        migrate::check(&self.applied().await?, migrations)
    }

    async fn migrate_with(&self, migrations: &[Migration]) -> Result<u32, StoreError> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS schema_migration (
                version INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                checksum TEXT NOT NULL,
                applied_at TEXT NOT NULL
            )",
        )
        .execute(&self.pool)
        .await?;
        let applied = self.applied().await?;
        migrate::check(&applied, migrations)?;
        let db = applied.iter().map(|a| a.version).max().unwrap_or(0);
        let mut count = 0;
        for m in migrate::pending(migrations, db) {
            let mut tx = self.pool.begin_with(BEGIN).await?;
            // Another process may have applied it since the check.
            let highest: Option<i64> =
                sqlx::query_scalar("SELECT MAX(version) FROM schema_migration")
                    .fetch_one(&mut *tx)
                    .await?;
            if highest.unwrap_or(0) >= m.version {
                tx.rollback().await?;
                continue;
            }
            sqlx::raw_sql(m.sql).execute(&mut *tx).await?;
            sqlx::query("INSERT INTO schema_migration (version, name, checksum, applied_at) VALUES (?, ?, ?, ?)")
                .bind(m.version)
                .bind(m.name)
                .bind(crate::migration_checksum(m.sql))
                .bind(format(time::OffsetDateTime::now_utc()))
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            count += 1;
        }
        Ok(count)
    }

    async fn begin(&self) -> Result<Box<dyn Tx + '_>, StoreError> {
        Ok(Box::new(SqliteTx {
            tx: self.pool.begin_with(BEGIN).await?,
        }))
    }

    async fn ping(&self) -> Result<(), StoreError> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    async fn instance(&self) -> Result<Option<InstanceInfo>, StoreError> {
        let id: Option<String> =
            sqlx::query_scalar("SELECT master_key_id FROM instance WHERE id = 1")
                .fetch_optional(&self.pool)
                .await?;
        Ok(id.map(|master_key_id| InstanceInfo { master_key_id }))
    }

    async fn init_instance(&self, master_key_id: &str) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO instance (id, master_key_id) VALUES (1, ?)")
            .bind(master_key_id)
            .execute(&self.pool)
            .await
            .map_err(|e| match StoreError::from(e) {
                StoreError::Conflict(_) => {
                    StoreError::Conflict("the instance is already initialised".into())
                }
                other => other,
            })?;
        Ok(())
    }
    async fn claim_jobs_shared(
        &self,
        worker: &str,
        kinds: &[&str],
        max: u32,
        per_lane: u32,
        lease: Duration,
    ) -> Result<Vec<Job>, StoreError> {
        let now = millis(OffsetDateTime::now_utc());
        let mut tx = self.pool.begin_with(BEGIN).await?;
        sqlx::query(
            "UPDATE job SET status = 'failed', locked_by = NULL, locked_until = NULL,
                last_error = ?
             WHERE status = 'running' AND locked_until < ? AND attempts >= max_attempts",
        )
        .bind(LAST_LEASE_EXPIRED)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        // `place`: how many of its lane run or come before it, and itself. A
        // job without a lane has 0. Lanes with the same place go in random
        // order: by age, the ones with a long backlog would always win.
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "WITH busy AS (
                SELECT lane, COUNT(*) AS n FROM job
                WHERE status = 'running' AND locked_until >= ?4 AND lane IS NOT NULL
                GROUP BY lane),
             due AS (
                SELECT id, run_at, lane,
                       ROW_NUMBER() OVER (PARTITION BY lane ORDER BY run_at, id) AS n
                FROM job
                WHERE kind IN (SELECT value FROM json_each(?3))
                  AND ((status = 'queued' AND run_at <= ?4)
                    OR (status = 'running' AND locked_until < ?4))),
             placed AS (
                SELECT due.id, due.run_at,
                       CASE WHEN due.lane IS NULL THEN 0
                            ELSE due.n + COALESCE(busy.n, 0) END AS place
                FROM due LEFT JOIN busy ON busy.lane = due.lane)
             UPDATE job SET status = 'running', locked_by = ?1 || ':' || lower(hex(randomblob(16))), locked_until = ?2,
                attempts = attempts + 1
             WHERE id IN (
                SELECT id FROM placed WHERE place <= ?6
                ORDER BY place, CASE WHEN place > 0 THEN random() END, run_at, id
                LIMIT ?5)
             RETURNING {JOB_COLUMNS}"
        )))
        .bind(worker)
        .bind(now + lease_millis(lease)?)
        .bind(to_json(&kinds))
        .bind(now)
        .bind(i64::from(max))
        .bind(i64::from(per_lane))
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let mut jobs = rows.iter().map(job_row).collect::<Result<Vec<_>, _>>()?;
        jobs.sort_by_key(|j| (j.run_at, j.id));
        Ok(jobs)
    }

    async fn heartbeat(&self, id: JobId, token: &str, lease: Duration) -> Result<(), StoreError> {
        let until = millis(OffsetDateTime::now_utc()) + lease_millis(lease)?;
        let done = sqlx::query(
            "UPDATE job SET locked_until = ?
             WHERE id = ? AND locked_by = ? AND status = 'running'",
        )
        .bind(until)
        .bind(id.to_string())
        .bind(token)
        .execute(&self.pool)
        .await?;
        held(done.rows_affected())
    }

    async fn complete_job(&self, id: JobId, token: &str) -> Result<(), StoreError> {
        let done = sqlx::query(
            "UPDATE job SET status = 'done', locked_by = NULL, locked_until = NULL
             WHERE id = ? AND locked_by = ? AND status = 'running'",
        )
        .bind(id.to_string())
        .bind(token)
        .execute(&self.pool)
        .await?;
        held(done.rows_affected())
    }

    async fn fail_job(
        &self,
        id: JobId,
        token: &str,
        error: &str,
        permanent: bool,
    ) -> Result<(), StoreError> {
        let mut tx = self.pool.begin_with(BEGIN).await?;
        let row = sqlx::query(
            "SELECT attempts, max_attempts FROM job
             WHERE id = ? AND locked_by = ? AND status = 'running'",
        )
        .bind(id.to_string())
        .bind(token)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::LeaseLost)?;
        let attempts = jobs::count(row.try_get("attempts")?)?;
        let max_attempts = jobs::count(row.try_get("max_attempts")?)?;
        let (status, run_at) = match jobs::after_failure(attempts, max_attempts, permanent) {
            Some(wait) => (
                JobStatus::Queued,
                Some(millis(OffsetDateTime::now_utc()) + lease_millis(wait)?),
            ),
            None => (JobStatus::Failed, None),
        };
        sqlx::query(
            "UPDATE job SET status = ?, run_at = coalesce(?, run_at), last_error = ?,
                locked_by = NULL, locked_until = NULL
             WHERE id = ?",
        )
        .bind(status.as_str())
        .bind(run_at)
        .bind(jobs::clip(error))
        .bind(id.to_string())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn get_job(&self, id: JobId) -> Result<Option<Job>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {JOB_COLUMNS} FROM job WHERE id = ?"
        )))
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await?
        .as_ref()
        .map(job_row)
        .transpose()
    }
}

fn is_busy(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|c| c == "5" || c == "6")
}

const JOB_COLUMNS: &str =
    "id, kind, payload, attempts, max_attempts, status, run_at, last_error, locked_by";

fn millis(t: OffsetDateTime) -> i64 {
    (t.unix_timestamp_nanos() / 1_000_000) as i64
}

fn from_millis(ms: i64) -> Result<OffsetDateTime, StoreError> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .map_err(|_| StoreError::Db("bad timestamp in the database".into()))
}

fn lease_millis(d: Duration) -> Result<i64, StoreError> {
    i64::try_from(d.as_millis()).map_err(|_| StoreError::Db("lease too long".into()))
}

fn held(rows: u64) -> Result<(), StoreError> {
    if rows == 0 {
        Err(StoreError::LeaseLost)
    } else {
        Ok(())
    }
}

fn job_row(r: &SqliteRow) -> Result<Job, StoreError> {
    Ok(Job {
        id: id(&r.try_get::<String, _>("id")?)?,
        kind: r.try_get("kind")?,
        payload: json(&r.try_get::<String, _>("payload")?)?,
        attempts: jobs::count(r.try_get("attempts")?)?,
        max_attempts: jobs::count(r.try_get("max_attempts")?)?,
        status: JobStatus::parse(&r.try_get::<String, _>("status")?)?,
        run_at: from_millis(r.try_get("run_at")?)?,
        last_error: r.try_get("last_error")?,
        lease: r.try_get("locked_by")?,
    })
}

async fn enqueue(conn: &mut SqliteConnection, job: NewJob) -> Result<JobId, StoreError> {
    let now = OffsetDateTime::now_utc();
    // A job that leaves `queued`/`running` between the two statements frees
    // its key, so the insert is tried again.
    for _ in 0..3 {
        let new_id = JobId::new();
        let inserted = sqlx::query(
            "INSERT INTO job (id, kind, payload, status, attempts, max_attempts, run_at,
                              dedupe_key, created_at, lane)
             VALUES (?, ?, ?, 'queued', 0, ?, ?, ?, ?, ?)
             ON CONFLICT (dedupe_key) WHERE status IN ('queued', 'running') DO NOTHING",
        )
        .bind(new_id.to_string())
        .bind(&job.kind)
        .bind(to_json(&job.payload))
        .bind(i64::from(job.max_attempts))
        .bind(millis(job.run_at.unwrap_or(now)))
        .bind(&job.dedupe_key)
        .bind(millis(now))
        .bind(&job.lane)
        .execute(&mut *conn)
        .await?;
        if inserted.rows_affected() == 1 {
            return Ok(new_id);
        }
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT id FROM job WHERE dedupe_key = ? AND status IN ('queued', 'running')",
        )
        .bind(&job.dedupe_key)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(existing) = existing {
            return id(&existing);
        }
    }
    Err(StoreError::Conflict("job dedupe key".into()))
}

struct SqliteTx {
    tx: Transaction<'static, Sqlite>,
}

fn account_row(r: &SqliteRow) -> Result<Account, StoreError> {
    Ok(Account {
        id: id(&r.try_get::<String, _>("id")?)?,
        name: r.try_get("name")?,
        wrapped_key: json(&r.try_get::<String, _>("wrapped_key")?)?,
        settings: json(&r.try_get::<String, _>("settings")?)?,
        created_at: parse(&r.try_get::<String, _>("created_at")?)?,
    })
}

fn user_row(r: &SqliteRow) -> Result<User, StoreError> {
    Ok(User {
        id: id(&r.try_get::<String, _>("id")?)?,
        email: r.try_get("email")?,
        name: r.try_get("name")?,
        password_hash: r
            .try_get::<Option<String>, _>("password_hash")?
            .map(signxline_core::Secret),
        status: UserStatus::parse(&r.try_get::<String, _>("status")?)?,
        created_at: parse(&r.try_get::<String, _>("created_at")?)?,
    })
}

fn membership_row(r: &SqliteRow) -> Result<Membership, StoreError> {
    Ok(Membership {
        user_id: id(&r.try_get::<String, _>("user_id")?)?,
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        is_default: r.try_get("is_default")?,
        role: Role::parse(&r.try_get::<String, _>("role")?)?,
    })
}

fn blob_row(r: &SqliteRow) -> Result<BlobMeta, StoreError> {
    let sha: Vec<u8> = r.try_get("sha256")?;
    Ok(BlobMeta {
        id: id(&r.try_get::<String, _>("id")?)?,
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        sha256: sha
            .try_into()
            .map_err(|_| StoreError::Db("bad sha256 in the database".into()))?,
        size: u64::try_from(r.try_get::<i64, _>("size")?)
            .map_err(|_| StoreError::Db("bad size".into()))?,
        content_type: r.try_get("content_type")?,
        wrapped_dek: json(&r.try_get::<String, _>("wrapped_dek")?)?,
        storage_key: r.try_get("storage_key")?,
        created_at: parse(&r.try_get::<String, _>("created_at")?)?,
    })
}

const USER_COLUMNS: &str = "id, email, name, password_hash, status, created_at";

const INTEGRATION_KEY_COLUMNS: &str =
    "id, account_id, name, redirect_uris, allowed_scopes, created_at";

const SIGNING_KEY_COLUMNS: &str =
    "kid, purpose, alg, private_key, public_key, created_at, retired_at";

/// `None` when TOTP is off.
fn totp_row(r: &SqliteRow) -> Result<Option<(SealedSecret, Option<u64>)>, StoreError> {
    let secret: Option<String> = r.try_get("totp_secret")?;
    let last: Option<i64> = r.try_get("totp_last_step")?;
    match secret {
        None => Ok(None),
        Some(s) => Ok(Some((json(&s)?, last.map(step_from_db).transpose()?))),
    }
}

fn integration_key_row(r: &SqliteRow) -> Result<IntegrationKey, StoreError> {
    Ok(IntegrationKey {
        id: id(&r.try_get::<String, _>("id")?)?,
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        name: r.try_get("name")?,
        redirect_uris: json(&r.try_get::<String, _>("redirect_uris")?)?,
        allowed_scopes: json(&r.try_get::<String, _>("allowed_scopes")?)?,
        created_at: from_millis(r.try_get("created_at")?)?,
    })
}

fn client_secret_row(r: &SqliteRow) -> Result<(Uuid, [u8; 32]), StoreError> {
    Ok((
        id(&r.try_get::<String, _>("id")?)?,
        hash32(r.try_get("secret_hash")?)?,
    ))
}

fn rsa_key_row(r: &SqliteRow) -> Result<RsaPublicKey, StoreError> {
    Ok(RsaPublicKey {
        kid: id(&r.try_get::<String, _>("kid")?)?,
        integration_key_id: id(&r.try_get::<String, _>("integration_key_id")?)?,
        spki_der: r.try_get("public_key")?,
        created_at: from_millis(r.try_get("created_at")?)?,
    })
}

fn consent_row(r: &SqliteRow) -> Result<Consent, StoreError> {
    Ok(Consent {
        user_id: id(&r.try_get::<String, _>("user_id")?)?,
        integration_key_id: id(&r.try_get::<String, _>("integration_key_id")?)?,
        scopes: json(&r.try_get::<String, _>("scopes")?)?,
        granted_at: from_millis(r.try_get("granted_at")?)?,
    })
}

fn signing_key_row(r: &SqliteRow) -> Result<SigningKey, StoreError> {
    Ok(SigningKey {
        kid: id(&r.try_get::<String, _>("kid")?)?,
        purpose: KeyPurpose::parse(&r.try_get::<String, _>("purpose")?)?,
        alg: r.try_get("alg")?,
        private_key: json(&r.try_get::<String, _>("private_key")?)?,
        public_key: r.try_get("public_key")?,
        created_at: from_millis(r.try_get("created_at")?)?,
        retired_at: r
            .try_get::<Option<i64>, _>("retired_at")?
            .map(from_millis)
            .transpose()?,
    })
}

const AUTH_REQUEST_COLUMNS: &str =
    "id_hash, session_hash, integration_key_id, redirect_uri, scopes, state, code_challenge,
     expires_at";

const AUTH_CODE_COLUMNS: &str =
    "code_hash, integration_key_id, user_id, redirect_uri, scopes, code_challenge,
     refresh_family_id, expires_at";

const REFRESH_TOKEN_COLUMNS: &str =
    "token_hash, family_id, integration_key_id, user_id, scopes, expires_at";

const LOGIN_SESSION_COLUMNS: &str =
    "session_hash, user_id, created_at, expires_at, totp_passed, totp_failures";

fn auth_request_row(r: &SqliteRow) -> Result<AuthRequest, StoreError> {
    Ok(AuthRequest {
        id_hash: hash32(r.try_get("id_hash")?)?,
        session_hash: hash32(r.try_get("session_hash")?)?,
        integration_key_id: id(&r.try_get::<String, _>("integration_key_id")?)?,
        redirect_uri: r.try_get("redirect_uri")?,
        scopes: json(&r.try_get::<String, _>("scopes")?)?,
        state: r.try_get("state")?,
        code_challenge: r.try_get("code_challenge")?,
        expires_at: from_millis(r.try_get("expires_at")?)?,
    })
}

fn auth_code_row(r: &SqliteRow) -> Result<AuthCode, StoreError> {
    Ok(AuthCode {
        code_hash: hash32(r.try_get("code_hash")?)?,
        integration_key_id: id(&r.try_get::<String, _>("integration_key_id")?)?,
        user_id: id(&r.try_get::<String, _>("user_id")?)?,
        redirect_uri: r.try_get("redirect_uri")?,
        scopes: json(&r.try_get::<String, _>("scopes")?)?,
        code_challenge: r.try_get("code_challenge")?,
        refresh_family_id: id(&r.try_get::<String, _>("refresh_family_id")?)?,
        expires_at: from_millis(r.try_get("expires_at")?)?,
    })
}

fn refresh_token_row(r: &SqliteRow) -> Result<RefreshToken, StoreError> {
    Ok(RefreshToken {
        token_hash: hash32(r.try_get("token_hash")?)?,
        family_id: id(&r.try_get::<String, _>("family_id")?)?,
        integration_key_id: id(&r.try_get::<String, _>("integration_key_id")?)?,
        user_id: id(&r.try_get::<String, _>("user_id")?)?,
        scopes: json(&r.try_get::<String, _>("scopes")?)?,
        expires_at: from_millis(r.try_get("expires_at")?)?,
    })
}

fn login_session_row(r: &SqliteRow) -> Result<LoginSession, StoreError> {
    Ok(LoginSession {
        session_hash: hash32(r.try_get("session_hash")?)?,
        user_id: id(&r.try_get::<String, _>("user_id")?)?,
        created_at: from_millis(r.try_get("created_at")?)?,
        expires_at: from_millis(r.try_get("expires_at")?)?,
        totp_passed: r.try_get("totp_passed")?,
        totp_failures: failures_from_db(r.try_get("totp_failures")?)?,
    })
}

// ------------------------------------------------------------- envelopes

const ENVELOPE_COLUMNS: &str = "id, account_id, sender_user_id, status, version, folder,
     deleted_at, created_at, sent_at, delivered_at, completed_at, declined_at, voided_at,
     last_status_at, email_subject, email_blurb, current_routing_order, voided_reason,
     purge_state, transform_pdf_fields";

const DOCUMENT_COLUMNS: &str = "d.envelope_id, d.document_id, d.doc_order, d.name,
     d.file_extension, d.blob_id, d.size, d.sha256, d.source_blob_id, d.source_extension";

const RECIPIENT_COLUMNS: &str = "r.envelope_id, r.recipient_id, r.recipient_id_guid, r.kind,
     r.routing_order, r.name, r.email, r.client_user_id, r.access_code_hash, r.note,
     r.email_subject, r.email_body, r.status, r.sent_at, r.delivered_at, r.completed_at,
     r.declined_at";

const CUSTOM_FIELD_COLUMNS: &str =
    "c.envelope_id, c.field_id, c.kind, c.name, c.value, c.show, c.required, c.list_items";

const AUDIT_COLUMNS: &str = "a.account_id, a.envelope_id, a.seq, a.at, a.actor_user_id,
     a.actor_name, a.action, a.details, a.client_ip, a.envelope_status, a.prev_hash, a.hash";

const BLOB_COLUMNS: &str = "b.id, b.account_id, b.sha256, b.size, b.content_type,
     b.wrapped_dek, b.storage_key, b.created_at";

/// The envelope `e` is the account's and visible to the viewer: its sender,
/// or an admin. [`bind_visible`] binds its four parameters, in this order.
const VISIBLE: &str = "e.account_id = ? AND e.id = ? AND (? OR e.sender_user_id = ?)";

type SqliteQuery<'q> = sqlx::query::Query<'q, Sqlite, <Sqlite as sqlx::Database>::Arguments>;

/// Binds the parameters of [`VISIBLE`].
fn bind_visible<'q>(
    q: SqliteQuery<'q>,
    account: AccountId,
    envelope: EnvelopeId,
    viewer: &Viewer,
) -> SqliteQuery<'q> {
    q.bind(account.to_string())
        .bind(envelope.to_string())
        .bind(viewer.admin)
        .bind(viewer.user.to_string())
}

fn opt_millis(t: Option<OffsetDateTime>) -> Option<i64> {
    t.map(millis)
}

fn opt_time(r: &SqliteRow, column: &str) -> Result<Option<OffsetDateTime>, StoreError> {
    r.try_get::<Option<i64>, _>(column)?
        .map(from_millis)
        .transpose()
}

fn envelope_row(r: &SqliteRow) -> Result<EnvelopeRow, StoreError> {
    Ok(EnvelopeRow {
        id: id(&r.try_get::<String, _>("id")?)?,
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        sender_user_id: id(&r.try_get::<String, _>("sender_user_id")?)?,
        status: envelope_status(&r.try_get::<String, _>("status")?)?,
        version: u64_from_db(r.try_get("version")?)?,
        folder: folder(&r.try_get::<String, _>("folder")?)?,
        deleted_at: opt_time(r, "deleted_at")?,
        created_at: from_millis(r.try_get("created_at")?)?,
        sent_at: opt_time(r, "sent_at")?,
        delivered_at: opt_time(r, "delivered_at")?,
        completed_at: opt_time(r, "completed_at")?,
        declined_at: opt_time(r, "declined_at")?,
        voided_at: opt_time(r, "voided_at")?,
        last_status_at: from_millis(r.try_get("last_status_at")?)?,
        email_subject: r.try_get("email_subject")?,
        email_blurb: r.try_get("email_blurb")?,
        current_routing_order: r
            .try_get::<Option<i64>, _>("current_routing_order")?
            .map(u32_from_db)
            .transpose()?,
        voided_reason: r.try_get("voided_reason")?,
        purge_state: r.try_get("purge_state")?,
        transform_pdf_fields: r.try_get("transform_pdf_fields")?,
    })
}

fn document_row(r: &SqliteRow) -> Result<DocumentRow, StoreError> {
    Ok(DocumentRow {
        envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
        document_id: u32_from_db(r.try_get("document_id")?)?,
        order: u32_from_db(r.try_get("doc_order")?)?,
        name: r.try_get("name")?,
        file_extension: r.try_get("file_extension")?,
        blob_id: id(&r.try_get::<String, _>("blob_id")?)?,
        size: u64_from_db(r.try_get("size")?)?,
        sha256: hash32(r.try_get("sha256")?)?,
        source: source_from_db(r.try_get("source_blob_id")?, r.try_get("source_extension")?)?,
    })
}

fn recipient_row(r: &SqliteRow) -> Result<RecipientRow, StoreError> {
    Ok(RecipientRow {
        envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
        recipient_id: u32_from_db(r.try_get("recipient_id")?)?,
        recipient_id_guid: id(&r.try_get::<String, _>("recipient_id_guid")?)?,
        kind: recipient_kind(&r.try_get::<String, _>("kind")?)?,
        routing_order: u32_from_db(r.try_get("routing_order")?)?,
        name: r.try_get("name")?,
        email: r.try_get("email")?,
        client_user_id: r.try_get("client_user_id")?,
        access_code_hash: r
            .try_get::<Option<String>, _>("access_code_hash")?
            .map(Secret),
        note: r.try_get("note")?,
        email_subject: r.try_get("email_subject")?,
        email_body: r.try_get("email_body")?,
        status: recipient_status(&r.try_get::<String, _>("status")?)?,
        sent_at: opt_time(r, "sent_at")?,
        delivered_at: opt_time(r, "delivered_at")?,
        completed_at: opt_time(r, "completed_at")?,
        declined_at: opt_time(r, "declined_at")?,
    })
}

fn custom_field_row(r: &SqliteRow) -> Result<CustomFieldRow, StoreError> {
    Ok(CustomFieldRow {
        envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
        field_id: u32_from_db(r.try_get("field_id")?)?,
        kind: r.try_get("kind")?,
        name: r.try_get("name")?,
        value: r.try_get("value")?,
        show: r.try_get("show")?,
        required: r.try_get("required")?,
        list_items: json(&r.try_get::<String, _>("list_items")?)?,
    })
}

fn audit_row(r: &SqliteRow) -> Result<AuditEventRow, StoreError> {
    Ok(AuditEventRow {
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        record: AuditRecord {
            envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
            seq: u64_from_db(r.try_get("seq")?)?,
            at: from_millis(r.try_get("at")?)?,
            actor: actor_from_db(r.try_get("actor_user_id")?, r.try_get("actor_name")?)?,
            action: r.try_get("action")?,
            details: json(&r.try_get::<String, _>("details")?)?,
            client_ip: r.try_get("client_ip")?,
            envelope_status: envelope_status(&r.try_get::<String, _>("envelope_status")?)?,
            prev_hash: hash32(r.try_get("prev_hash")?)?,
        },
        hash: hash32(r.try_get("hash")?)?,
    })
}

/// The meta of the blob of the document, if the envelope is visible, with
/// the document's blob in the envelope's account.
async fn document_blob(
    conn: &mut SqliteConnection,
    account: AccountId,
    viewer: &Viewer,
    envelope: EnvelopeId,
    document_id: u32,
) -> Result<Option<BlobMeta>, StoreError> {
    bind_visible(
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {BLOB_COLUMNS}
             FROM document d
             JOIN envelope e ON e.id = d.envelope_id
             JOIN blob b ON b.id = d.blob_id AND b.account_id = e.account_id
             WHERE {VISIBLE} AND d.document_id = ?"
        ))),
        account,
        envelope,
        viewer,
    )
    .bind(i64::from(document_id))
    .fetch_optional(&mut *conn)
    .await?
    .as_ref()
    .map(blob_row)
    .transpose()
}

/// The error of an audit event insert. The trigger `audit_event_no_replace`
/// refuses a repeated (envelope_id, seq) before the primary key sees it, so
/// its message is reported as the `Conflict` the primary key would give.
fn audit_insert_error(e: sqlx::Error) -> StoreError {
    match e.as_database_error() {
        Some(db) if db.message().contains("audit_event is append-only") => {
            StoreError::Conflict("audit_event seq".into())
        }
        _ => e.into(),
    }
}

/// Deletes the `blob` row `blob` of the account.
async fn delete_blob_row(
    conn: &mut SqliteConnection,
    account: AccountId,
    blob: BlobId,
) -> Result<(), StoreError> {
    sqlx::query("DELETE FROM blob WHERE account_id = ? AND id = ?")
        .bind(account.to_string())
        .bind(blob.to_string())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

fn purge_state_row(r: &SqliteRow) -> Result<PurgeState, StoreError> {
    Ok((
        envelope_status(&r.try_get::<String, _>("status")?)?,
        folder(&r.try_get::<String, _>("folder")?)?,
        opt_time(r, "deleted_at")?,
    ))
}

fn disclosure_row(r: &SqliteRow) -> Result<DisclosureRow, StoreError> {
    Ok(DisclosureRow {
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        lang: r.try_get("lang")?,
        fields: json(&r.try_get::<String, _>("fields")?)?,
        updated_at: from_millis(r.try_get("updated_at")?)?,
    })
}

/// Appends the `WHERE` of `list_envelopes`: the account, the viewer (its
/// sender, or an admin) and each filter of `f`, every value a bound
/// parameter.
fn push_list_where(
    q: &mut QueryBuilder<Sqlite>,
    account: AccountId,
    viewer: &Viewer,
    f: &EnvelopeFilter,
) {
    q.push(" WHERE account_id = ")
        .push_bind(account.to_string())
        .push(" AND (")
        .push_bind(viewer.admin)
        .push(" OR sender_user_id = ")
        .push_bind(viewer.user.to_string())
        .push(")");
    if let Some(from) = f.from {
        q.push(" AND last_status_at >= ").push_bind(millis(from));
    }
    if let Some(to) = f.to {
        q.push(" AND last_status_at < ").push_bind(millis(to));
    }
    if let Some(statuses) = &f.statuses {
        push_in(q, "status", statuses.iter().map(|s| s.as_str().to_owned()));
    }
    if let Some(ids) = &f.ids {
        push_in(q, "id", ids.iter().map(|e| e.to_string()));
    }
    match &f.folders {
        // The recycle bin only when it is named (D-0004).
        None => {
            q.push(" AND folder <> ")
                .push_bind(Folder::RecycleBin.as_str());
        }
        Some(folders) => push_in(q, "folder", folders.iter().map(|f| f.as_str().to_owned())),
    }
}

/// Appends ` AND <column> IN (?, …)`, one bound parameter per value. An
/// empty list matches nothing.
fn push_in(
    q: &mut QueryBuilder<Sqlite>,
    column: &'static str,
    values: impl Iterator<Item = String>,
) {
    let mut values = values.peekable();
    if values.peek().is_none() {
        q.push(" AND 1 = 0");
        return;
    }
    q.push(" AND ").push(column).push(" IN (");
    let mut list = q.separated(", ");
    for v in values {
        list.push_bind(v);
    }
    list.push_unseparated(")");
}

/// Inserts `k` as a live key with `sql`, which names the columns in
/// `SIGNING_KEY_COLUMNS` order and sets `retired_at` to NULL. Returns the
/// rows inserted.
async fn insert_signing_key(
    conn: &mut SqliteConnection,
    sql: &'static str,
    k: &SigningKey,
) -> Result<u64, StoreError> {
    check_new_signing_key(k)?;
    let done = sqlx::query(sql)
        .bind(k.kid.to_string())
        .bind(k.purpose.as_str())
        .bind(&k.alg)
        .bind(to_json(&k.private_key))
        .bind(&k.public_key)
        .bind(millis(k.created_at))
        .execute(&mut *conn)
        .await?;
    Ok(done.rows_affected())
}

#[async_trait]
impl Tx for SqliteTx {
    async fn upsert_account(&mut self, a: &Account) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO account (id, name, wrapped_key, settings, created_at) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (id) DO UPDATE SET
                name = excluded.name, wrapped_key = excluded.wrapped_key, settings = excluded.settings",
        )
        .bind(a.id.to_string())
        .bind(&a.name)
        .bind(to_json(&a.wrapped_key))
        .bind(to_json(&a.settings))
        .bind(format(a.created_at))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn get_account(&mut self, account: AccountId) -> Result<Option<Account>, StoreError> {
        sqlx::query("SELECT id, name, wrapped_key, settings, created_at FROM account WHERE id = ?")
            .bind(account.to_string())
            .fetch_optional(&mut *self.tx)
            .await?
            .as_ref()
            .map(account_row)
            .transpose()
    }

    async fn upsert_user(&mut self, u: &User) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO app_user (id, email, name, password_hash, status, created_at) VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT (id) DO UPDATE SET
                email = excluded.email, name = excluded.name,
                password_hash = excluded.password_hash, status = excluded.status",
        )
        .bind(u.id.to_string())
        .bind(&u.email)
        .bind(&u.name)
        .bind(u.password_hash.as_ref().map(|s| s.expose().to_owned()))
        .bind(u.status.as_str())
        .bind(format(u.created_at))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn get_user(&mut self, user: UserId) -> Result<Option<User>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {USER_COLUMNS} FROM app_user WHERE id = ?"
        )))
        .bind(user.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(user_row)
        .transpose()
    }

    async fn find_user_by_email(&mut self, email: &str) -> Result<Option<User>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {USER_COLUMNS} FROM app_user WHERE lower(email) = lower(?)"
        )))
        .bind(email)
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(user_row)
        .transpose()
    }

    async fn upsert_membership(&mut self, m: &Membership) -> Result<(), StoreError> {
        if m.is_default {
            sqlx::query(
                "UPDATE membership SET is_default = 0 WHERE user_id = ? AND account_id <> ?",
            )
            .bind(m.user_id.to_string())
            .bind(m.account_id.to_string())
            .execute(&mut *self.tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO membership (user_id, account_id, is_default, role) VALUES (?, ?, ?, ?)
             ON CONFLICT (user_id, account_id) DO UPDATE SET is_default = excluded.is_default, role = excluded.role",
        )
        .bind(m.user_id.to_string())
        .bind(m.account_id.to_string())
        .bind(m.is_default)
        .bind(m.role.as_str())
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn memberships_for_user(&mut self, user: UserId) -> Result<Vec<Membership>, StoreError> {
        sqlx::query(
            "SELECT m.user_id, m.account_id, m.is_default, m.role
             FROM membership m JOIN account a ON a.id = m.account_id
             WHERE m.user_id = ?
             ORDER BY m.is_default DESC, a.name, a.id",
        )
        .bind(user.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(membership_row)
        .collect()
    }

    async fn insert_blob_meta(&mut self, b: &BlobMeta) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO blob (id, account_id, sha256, size, content_type, wrapped_dek, storage_key, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(b.id.to_string())
        .bind(b.account_id.to_string())
        .bind(b.sha256.to_vec())
        .bind(i64::try_from(b.size).map_err(|_| StoreError::Db("blob too large".into()))?)
        .bind(&b.content_type)
        .bind(to_json(&b.wrapped_dek))
        .bind(&b.storage_key)
        .bind(format(b.created_at))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn get_blob_meta(
        &mut self,
        account: AccountId,
        blob: BlobId,
    ) -> Result<Option<BlobMeta>, StoreError> {
        sqlx::query(
            "SELECT id, account_id, sha256, size, content_type, wrapped_dek, storage_key, created_at
             FROM blob WHERE account_id = ? AND id = ?",
        )
        .bind(account.to_string())
        .bind(blob.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(blob_row)
        .transpose()
    }

    async fn enqueue_job(&mut self, job: NewJob) -> Result<JobId, StoreError> {
        enqueue(&mut self.tx, job).await
    }

    async fn delete_membership(
        &mut self,
        user: UserId,
        account: AccountId,
    ) -> Result<bool, StoreError> {
        let done = sqlx::query("DELETE FROM membership WHERE user_id = ? AND account_id = ?")
            .bind(user.to_string())
            .bind(account.to_string())
            .execute(&mut *self.tx)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn set_totp_secret(
        &mut self,
        user: UserId,
        secret: Option<&SealedSecret>,
    ) -> Result<bool, StoreError> {
        let done =
            sqlx::query("UPDATE app_user SET totp_secret = ?, totp_last_step = NULL WHERE id = ?")
                .bind(secret.map(to_json))
                .bind(user.to_string())
                .execute(&mut *self.tx)
                .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn get_totp(
        &mut self,
        user: UserId,
    ) -> Result<Option<(SealedSecret, Option<u64>)>, StoreError> {
        sqlx::query("SELECT totp_secret, totp_last_step FROM app_user WHERE id = ?")
            .bind(user.to_string())
            .fetch_optional(&mut *self.tx)
            .await?
            .as_ref()
            .map(totp_row)
            .transpose()
            .map(Option::flatten)
    }

    async fn accept_totp_step(&mut self, user: UserId, step: u64) -> Result<bool, StoreError> {
        let step = step_to_db(step)?;
        let done = sqlx::query(
            "UPDATE app_user SET totp_last_step = ?
             WHERE id = ? AND totp_secret IS NOT NULL
               AND (totp_last_step IS NULL OR totp_last_step < ?)",
        )
        .bind(step)
        .bind(user.to_string())
        .bind(step)
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn insert_integration_key(&mut self, k: &IntegrationKey) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO integration_key (id, account_id, name, redirect_uris, allowed_scopes, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(k.id.to_string())
        .bind(k.account_id.to_string())
        .bind(&k.name)
        .bind(to_json(&k.redirect_uris))
        .bind(to_json(&k.allowed_scopes))
        .bind(millis(k.created_at))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn get_integration_key(
        &mut self,
        key: IntegrationKeyId,
    ) -> Result<Option<IntegrationKey>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {INTEGRATION_KEY_COLUMNS} FROM integration_key WHERE id = ?"
        )))
        .bind(key.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(integration_key_row)
        .transpose()
    }

    async fn delete_integration_key(&mut self, key: IntegrationKeyId) -> Result<bool, StoreError> {
        let done = sqlx::query("DELETE FROM integration_key WHERE id = ?")
            .bind(key.to_string())
            .execute(&mut *self.tx)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn add_client_secret(
        &mut self,
        key: IntegrationKeyId,
        secret: Uuid,
        hash: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO integration_key_secret (id, integration_key_id, secret_hash, created_at)
             VALUES (?, ?, ?, ?)",
        )
        .bind(secret.to_string())
        .bind(key.to_string())
        .bind(hash.to_vec())
        .bind(millis(now))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn remove_client_secret(
        &mut self,
        key: IntegrationKeyId,
        secret: Uuid,
    ) -> Result<bool, StoreError> {
        let done = sqlx::query(
            "DELETE FROM integration_key_secret WHERE id = ? AND integration_key_id = ?",
        )
        .bind(secret.to_string())
        .bind(key.to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn client_secret_hashes(
        &mut self,
        key: IntegrationKeyId,
    ) -> Result<Vec<(Uuid, [u8; 32])>, StoreError> {
        sqlx::query(
            "SELECT id, secret_hash FROM integration_key_secret
             WHERE integration_key_id = ?
             ORDER BY created_at, id",
        )
        .bind(key.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(client_secret_row)
        .collect()
    }

    async fn add_rsa_key(&mut self, k: &RsaPublicKey) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO integration_key_rsa (kid, integration_key_id, public_key, created_at)
             VALUES (?, ?, ?, ?)",
        )
        .bind(k.kid.to_string())
        .bind(k.integration_key_id.to_string())
        .bind(&k.spki_der)
        .bind(millis(k.created_at))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn remove_rsa_key(
        &mut self,
        key: IntegrationKeyId,
        kid: Uuid,
    ) -> Result<bool, StoreError> {
        let done =
            sqlx::query("DELETE FROM integration_key_rsa WHERE kid = ? AND integration_key_id = ?")
                .bind(kid.to_string())
                .bind(key.to_string())
                .execute(&mut *self.tx)
                .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn rsa_keys(&mut self, key: IntegrationKeyId) -> Result<Vec<RsaPublicKey>, StoreError> {
        sqlx::query(
            "SELECT kid, integration_key_id, public_key, created_at FROM integration_key_rsa
             WHERE integration_key_id = ?
             ORDER BY created_at, kid",
        )
        .bind(key.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(rsa_key_row)
        .collect()
    }

    async fn get_consent(
        &mut self,
        user: UserId,
        key: IntegrationKeyId,
    ) -> Result<Option<Consent>, StoreError> {
        sqlx::query(
            "SELECT user_id, integration_key_id, scopes, granted_at FROM consent
             WHERE user_id = ? AND integration_key_id = ?",
        )
        .bind(user.to_string())
        .bind(key.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(consent_row)
        .transpose()
    }

    async fn widen_consent(
        &mut self,
        user: UserId,
        key: IntegrationKeyId,
        scopes: &BTreeSet<String>,
        now: OffsetDateTime,
    ) -> Result<(), StoreError> {
        // One statement: two writers that widen at once each add their
        // scopes, and neither can drop the other's.
        let new = to_json(scopes);
        sqlx::query(
            "INSERT INTO consent (user_id, integration_key_id, scopes, granted_at) VALUES (?, ?, ?, ?)
             ON CONFLICT (user_id, integration_key_id) DO UPDATE SET
                scopes = (
                    SELECT json_group_array(value ORDER BY value) FROM (
                        SELECT value FROM json_each(consent.scopes)
                        UNION
                        SELECT value FROM json_each(?)
                        ORDER BY value)),
                granted_at = excluded.granted_at",
        )
        .bind(user.to_string())
        .bind(key.to_string())
        .bind(&new)
        .bind(millis(now))
        .bind(&new)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn live_signing_key(
        &mut self,
        purpose: KeyPurpose,
    ) -> Result<Option<SigningKey>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {SIGNING_KEY_COLUMNS} FROM signing_key
             WHERE purpose = ? AND retired_at IS NULL"
        )))
        .bind(purpose.as_str())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(signing_key_row)
        .transpose()
    }

    async fn signing_keys(&mut self, purpose: KeyPurpose) -> Result<Vec<SigningKey>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {SIGNING_KEY_COLUMNS} FROM signing_key
             WHERE purpose = ?
             ORDER BY created_at DESC, kid"
        )))
        .bind(purpose.as_str())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(signing_key_row)
        .collect()
    }

    async fn insert_first_signing_key(&mut self, k: &SigningKey) -> Result<bool, StoreError> {
        // The partial unique index on `purpose` makes a second live key a
        // conflict, which DO NOTHING turns into no row.
        let inserted = insert_signing_key(
            &mut self.tx,
            "INSERT INTO signing_key (kid, purpose, alg, private_key, public_key, created_at, retired_at)
             VALUES (?, ?, ?, ?, ?, ?, NULL)
             ON CONFLICT DO NOTHING",
            k,
        )
        .await?;
        Ok(inserted == 1)
    }

    async fn rotate_signing_key(
        &mut self,
        k: &SigningKey,
        now: OffsetDateTime,
    ) -> Result<(), StoreError> {
        check_new_signing_key(k)?;
        sqlx::query(
            "UPDATE signing_key SET retired_at = ? WHERE purpose = ? AND retired_at IS NULL",
        )
        .bind(millis(now))
        .bind(k.purpose.as_str())
        .execute(&mut *self.tx)
        .await?;
        insert_signing_key(
            &mut self.tx,
            "INSERT INTO signing_key (kid, purpose, alg, private_key, public_key, created_at, retired_at)
             VALUES (?, ?, ?, ?, ?, ?, NULL)",
            k,
        )
        .await?;
        Ok(())
    }

    async fn insert_auth_request(&mut self, a: &AuthRequest) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO auth_request (id_hash, session_hash, integration_key_id, redirect_uri,
                                       scopes, state, code_challenge, expires_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(a.id_hash.to_vec())
        .bind(a.session_hash.to_vec())
        .bind(a.integration_key_id.to_string())
        .bind(&a.redirect_uri)
        .bind(to_json(&a.scopes))
        .bind(a.state.as_deref())
        .bind(a.code_challenge.as_deref())
        .bind(millis(a.expires_at))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn get_auth_request(
        &mut self,
        id_hash: [u8; 32],
        session: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<Option<AuthRequest>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {AUTH_REQUEST_COLUMNS} FROM auth_request
             WHERE id_hash = ? AND session_hash = ? AND expires_at > ?"
        )))
        .bind(id_hash.to_vec())
        .bind(session.to_vec())
        .bind(millis(now))
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(auth_request_row)
        .transpose()
    }

    async fn rebind_auth_request(
        &mut self,
        id_hash: [u8; 32],
        old: [u8; 32],
        new: [u8; 32],
    ) -> Result<bool, StoreError> {
        let done = sqlx::query(
            "UPDATE auth_request SET session_hash = ? WHERE id_hash = ? AND session_hash = ?",
        )
        .bind(new.to_vec())
        .bind(id_hash.to_vec())
        .bind(old.to_vec())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn take_auth_request(
        &mut self,
        id_hash: [u8; 32],
        session: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<Option<AuthRequest>, StoreError> {
        // One statement: of two takes, the second finds no row.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM auth_request
             WHERE id_hash = ? AND session_hash = ? AND expires_at > ?
             RETURNING {AUTH_REQUEST_COLUMNS}"
        )))
        .bind(id_hash.to_vec())
        .bind(session.to_vec())
        .bind(millis(now))
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(auth_request_row)
        .transpose()
    }

    async fn insert_auth_code(&mut self, c: &AuthCode) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO auth_code (code_hash, integration_key_id, user_id, redirect_uri, scopes,
                                    code_challenge, refresh_family_id, expires_at, used_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL)",
        )
        .bind(c.code_hash.to_vec())
        .bind(c.integration_key_id.to_string())
        .bind(c.user_id.to_string())
        .bind(&c.redirect_uri)
        .bind(to_json(&c.scopes))
        .bind(c.code_challenge.as_deref())
        .bind(c.refresh_family_id.to_string())
        .bind(millis(c.expires_at))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn use_auth_code(
        &mut self,
        code_hash: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<CodeUse, StoreError> {
        // One conditional statement: of two uses, the second finds the code
        // used.
        let now = millis(now);
        let used = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE auth_code SET used_at = ?
             WHERE code_hash = ? AND used_at IS NULL AND expires_at > ?
             RETURNING {AUTH_CODE_COLUMNS}"
        )))
        .bind(now)
        .bind(code_hash.to_vec())
        .bind(now)
        .fetch_optional(&mut *self.tx)
        .await?;
        if let Some(r) = used {
            return Ok(CodeUse::Issued(auth_code_row(&r)?));
        }
        let found =
            sqlx::query("SELECT refresh_family_id, used_at FROM auth_code WHERE code_hash = ?")
                .bind(code_hash.to_vec())
                .fetch_optional(&mut *self.tx)
                .await?
                .map(|r| -> Result<(Uuid, bool), StoreError> {
                    let family = id(&r.try_get::<String, _>("refresh_family_id")?)?;
                    let used_at: Option<i64> = r.try_get("used_at")?;
                    Ok((family, used_at.is_some()))
                })
                .transpose()?;
        Ok(code_miss(found))
    }

    async fn insert_refresh_token(&mut self, t: &RefreshToken) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO refresh_token (token_hash, family_id, integration_key_id, user_id, scopes,
                                        expires_at, used_at, revoked_at)
             VALUES (?, ?, ?, ?, ?, ?, NULL, NULL)",
        )
        .bind(t.token_hash.to_vec())
        .bind(t.family_id.to_string())
        .bind(t.integration_key_id.to_string())
        .bind(t.user_id.to_string())
        .bind(to_json(&t.scopes))
        .bind(millis(t.expires_at))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn use_refresh_token(
        &mut self,
        token_hash: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<RefreshUse, StoreError> {
        // One conditional statement: of two uses, the second finds the token
        // used.
        let now = millis(now);
        let used = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE refresh_token SET used_at = ?
             WHERE token_hash = ? AND used_at IS NULL AND revoked_at IS NULL AND expires_at > ?
             RETURNING {REFRESH_TOKEN_COLUMNS}"
        )))
        .bind(now)
        .bind(token_hash.to_vec())
        .bind(now)
        .fetch_optional(&mut *self.tx)
        .await?;
        if let Some(r) = used {
            return Ok(RefreshUse::Live(refresh_token_row(&r)?));
        }
        let found = sqlx::query(
            "SELECT family_id, used_at, revoked_at FROM refresh_token WHERE token_hash = ?",
        )
        .bind(token_hash.to_vec())
        .fetch_optional(&mut *self.tx)
        .await?
        .map(|r| -> Result<(Uuid, bool), StoreError> {
            let family = id(&r.try_get::<String, _>("family_id")?)?;
            let used_at: Option<i64> = r.try_get("used_at")?;
            let revoked_at: Option<i64> = r.try_get("revoked_at")?;
            Ok((family, used_at.is_some() || revoked_at.is_some()))
        })
        .transpose()?;
        Ok(refresh_miss(found))
    }

    async fn revoke_refresh_family(
        &mut self,
        family: Uuid,
        now: OffsetDateTime,
    ) -> Result<u64, StoreError> {
        // Repeated until it changes no row, as in the PostgreSQL driver.
        // Here `BEGIN IMMEDIATE` serialises writers, so the second round
        // always changes nothing; the loop keeps the two drivers alike.
        let mut revoked = 0;
        loop {
            let done = sqlx::query(
                "UPDATE refresh_token SET revoked_at = ?
                 WHERE family_id = ? AND revoked_at IS NULL",
            )
            .bind(millis(now))
            .bind(family.to_string())
            .execute(&mut *self.tx)
            .await?;
            if done.rows_affected() == 0 {
                return Ok(revoked);
            }
            revoked += done.rows_affected();
        }
    }

    async fn insert_login_session(&mut self, s: &LoginSession) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO login_session (session_hash, user_id, created_at, expires_at, totp_passed,
                                        totp_failures)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(s.session_hash.to_vec())
        .bind(s.user_id.to_string())
        .bind(millis(s.created_at))
        .bind(millis(s.expires_at))
        .bind(s.totp_passed)
        .bind(i64::from(s.totp_failures))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn get_login_session(
        &mut self,
        session: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<Option<LoginSession>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {LOGIN_SESSION_COLUMNS} FROM login_session
             WHERE session_hash = ? AND expires_at > ?"
        )))
        .bind(session.to_vec())
        .bind(millis(now))
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(login_session_row)
        .transpose()
    }

    async fn delete_login_session(&mut self, session: [u8; 32]) -> Result<bool, StoreError> {
        let done = sqlx::query("DELETE FROM login_session WHERE session_hash = ?")
            .bind(session.to_vec())
            .execute(&mut *self.tx)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn delete_user_sessions(&mut self, user: UserId) -> Result<u64, StoreError> {
        let done = sqlx::query("DELETE FROM login_session WHERE user_id = ?")
            .bind(user.to_string())
            .execute(&mut *self.tx)
            .await?;
        Ok(done.rows_affected())
    }

    async fn mark_totp_passed(&mut self, session: [u8; 32]) -> Result<Option<bool>, StoreError> {
        let done = sqlx::query(
            "UPDATE login_session SET totp_passed = 1 WHERE session_hash = ? AND totp_passed = 0",
        )
        .bind(session.to_vec())
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() == 1 {
            return Ok(Some(true));
        }
        // Only tells "passed already" from "no such session"; the change
        // itself was the conditional update above.
        let exists = sqlx::query("SELECT 1 FROM login_session WHERE session_hash = ?")
            .bind(session.to_vec())
            .fetch_optional(&mut *self.tx)
            .await?
            .is_some();
        Ok(exists.then_some(false))
    }

    async fn count_totp_failure(&mut self, session: [u8; 32]) -> Result<Option<u32>, StoreError> {
        let count: Option<i64> = sqlx::query_scalar(
            "UPDATE login_session SET totp_failures = totp_failures + 1
             WHERE session_hash = ?
             RETURNING totp_failures",
        )
        .bind(session.to_vec())
        .fetch_optional(&mut *self.tx)
        .await?;
        count.map(failures_from_db).transpose()
    }

    async fn delete_expired_oauth(&mut self, now: OffsetDateTime) -> Result<u64, StoreError> {
        let cutoff = millis(used_code_cutoff(now)?);
        let now = millis(now);
        let mut deleted = 0;
        deleted += sqlx::query("DELETE FROM auth_request WHERE expires_at <= ?")
            .bind(now)
            .execute(&mut *self.tx)
            .await?
            .rows_affected();
        deleted += sqlx::query(
            "DELETE FROM auth_code
             WHERE (used_at IS NULL AND expires_at <= ?) OR (used_at IS NOT NULL AND used_at <= ?)",
        )
        .bind(now)
        .bind(cutoff)
        .execute(&mut *self.tx)
        .await?
        .rows_affected();
        deleted += sqlx::query("DELETE FROM login_session WHERE expires_at <= ?")
            .bind(now)
            .execute(&mut *self.tx)
            .await?
            .rows_affected();
        deleted += sqlx::query(
            "DELETE FROM refresh_token WHERE expires_at <= ? OR revoked_at IS NOT NULL",
        )
        .bind(now)
        .execute(&mut *self.tx)
        .await?
        .rows_affected();
        Ok(deleted)
    }

    async fn insert_envelope(
        &mut self,
        account: AccountId,
        e: &EnvelopeRow,
    ) -> Result<(), StoreError> {
        check_account(e.account_id, account)?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO envelope ({ENVELOPE_COLUMNS})
             VALUES (?, ?, ?, ?, 1, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
        )))
        .bind(e.id.to_string())
        .bind(account.to_string())
        .bind(e.sender_user_id.to_string())
        .bind(e.status.as_str())
        .bind(e.folder.as_str())
        .bind(opt_millis(e.deleted_at))
        .bind(millis(e.created_at))
        .bind(opt_millis(e.sent_at))
        .bind(opt_millis(e.delivered_at))
        .bind(opt_millis(e.completed_at))
        .bind(opt_millis(e.declined_at))
        .bind(opt_millis(e.voided_at))
        .bind(millis(e.last_status_at))
        .bind(&e.email_subject)
        .bind(&e.email_blurb)
        .bind(e.current_routing_order.map(i64::from))
        .bind(&e.voided_reason)
        .bind(&e.purge_state)
        .bind(e.transform_pdf_fields)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn get_envelope(
        &mut self,
        account: AccountId,
        envelope: EnvelopeId,
        viewer: &Viewer,
    ) -> Result<Option<EnvelopeRow>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {ENVELOPE_COLUMNS} FROM envelope
             WHERE account_id = ? AND id = ? AND (? OR sender_user_id = ?)"
        )))
        .bind(account.to_string())
        .bind(envelope.to_string())
        .bind(viewer.admin)
        .bind(viewer.user.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(envelope_row)
        .transpose()
    }

    async fn update_envelope_if_version(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        e: &EnvelopeRow,
        expected: u64,
    ) -> Result<bool, StoreError> {
        check_account(e.account_id, account)?;
        let done = sqlx::query(
            "UPDATE envelope SET
                status = ?, folder = ?, deleted_at = ?, sent_at = ?, delivered_at = ?,
                completed_at = ?, declined_at = ?, voided_at = ?, last_status_at = ?,
                email_subject = ?, email_blurb = ?, current_routing_order = ?,
                voided_reason = ?, purge_state = ?, transform_pdf_fields = ?,
                version = version + 1
             WHERE account_id = ? AND id = ? AND version = ?
               AND (? OR sender_user_id = ?)",
        )
        .bind(e.status.as_str())
        .bind(e.folder.as_str())
        .bind(opt_millis(e.deleted_at))
        .bind(opt_millis(e.sent_at))
        .bind(opt_millis(e.delivered_at))
        .bind(opt_millis(e.completed_at))
        .bind(opt_millis(e.declined_at))
        .bind(opt_millis(e.voided_at))
        .bind(millis(e.last_status_at))
        .bind(&e.email_subject)
        .bind(&e.email_blurb)
        .bind(e.current_routing_order.map(i64::from))
        .bind(&e.voided_reason)
        .bind(&e.purge_state)
        .bind(e.transform_pdf_fields)
        .bind(account.to_string())
        .bind(e.id.to_string())
        .bind(u64_to_db(expected)?)
        .bind(viewer.admin)
        .bind(viewer.user.to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn recipients(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
    ) -> Result<Vec<RecipientRow>, StoreError> {
        bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {RECIPIENT_COLUMNS}
                 FROM recipient r JOIN envelope e ON e.id = r.envelope_id
                 WHERE {VISIBLE}
                 ORDER BY r.routing_order, r.recipient_id"
            ))),
            account,
            envelope,
            viewer,
        )
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(recipient_row)
        .collect()
    }

    async fn insert_recipient(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        r: &RecipientRow,
    ) -> Result<bool, StoreError> {
        check_envelope(r.envelope_id, envelope)?;
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO recipient (envelope_id, recipient_id, recipient_id_guid, kind,
                                    routing_order, name, email, client_user_id,
                                    access_code_hash, note, email_subject, email_body, status,
                                    sent_at, delivered_at, completed_at, declined_at)
             SELECT e.id, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
             FROM envelope e WHERE {VISIBLE}"
        )))
        .bind(i64::from(r.recipient_id))
        .bind(r.recipient_id_guid.to_string())
        .bind(r.kind.as_str())
        .bind(i64::from(r.routing_order))
        .bind(&r.name)
        .bind(&r.email)
        .bind(&r.client_user_id)
        .bind(r.access_code_hash.as_ref().map(Secret::expose))
        .bind(&r.note)
        .bind(&r.email_subject)
        .bind(&r.email_body)
        .bind(r.status.as_str())
        .bind(opt_millis(r.sent_at))
        .bind(opt_millis(r.delivered_at))
        .bind(opt_millis(r.completed_at))
        .bind(opt_millis(r.declined_at));
        let done = bind_visible(q, account, envelope, viewer)
            .execute(&mut *self.tx)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn update_recipient(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        r: &RecipientRow,
    ) -> Result<bool, StoreError> {
        check_envelope(r.envelope_id, envelope)?;
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE recipient SET
                kind = ?, routing_order = ?, name = ?, email = ?, client_user_id = ?,
                access_code_hash = ?, note = ?, email_subject = ?, email_body = ?, status = ?,
                sent_at = ?, delivered_at = ?, completed_at = ?, declined_at = ?
             WHERE envelope_id = ? AND recipient_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = recipient.envelope_id AND {VISIBLE})"
        )))
        .bind(r.kind.as_str())
        .bind(i64::from(r.routing_order))
        .bind(&r.name)
        .bind(&r.email)
        .bind(&r.client_user_id)
        .bind(r.access_code_hash.as_ref().map(Secret::expose))
        .bind(&r.note)
        .bind(&r.email_subject)
        .bind(&r.email_body)
        .bind(r.status.as_str())
        .bind(opt_millis(r.sent_at))
        .bind(opt_millis(r.delivered_at))
        .bind(opt_millis(r.completed_at))
        .bind(opt_millis(r.declined_at))
        .bind(envelope.to_string())
        .bind(i64::from(r.recipient_id));
        let done = bind_visible(q, account, envelope, viewer)
            .execute(&mut *self.tx)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn delete_recipient(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        recipient_id: u32,
    ) -> Result<bool, StoreError> {
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM recipient
             WHERE envelope_id = ? AND recipient_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = recipient.envelope_id AND {VISIBLE})"
        )))
        .bind(envelope.to_string())
        .bind(i64::from(recipient_id));
        let done = bind_visible(q, account, envelope, viewer)
            .execute(&mut *self.tx)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn documents(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
    ) -> Result<Vec<DocumentRow>, StoreError> {
        bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {DOCUMENT_COLUMNS}
                 FROM document d JOIN envelope e ON e.id = d.envelope_id
                 WHERE {VISIBLE}
                 ORDER BY d.doc_order, d.document_id"
            ))),
            account,
            envelope,
            viewer,
        )
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(document_row)
        .collect()
    }

    async fn insert_document(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        d: &DocumentRow,
    ) -> Result<bool, StoreError> {
        check_envelope(d.envelope_id, envelope)?;
        let source = d.source.as_ref().map(|s| s.blob_id.to_string());
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO document (envelope_id, document_id, doc_order, name, file_extension,
                                   blob_id, size, sha256, source_blob_id, source_extension)
             SELECT e.id, ?, ?, ?, ?, b.id, ?, ?, ?, ?
             FROM envelope e JOIN blob b ON b.account_id = e.account_id AND b.id = ?
             WHERE {VISIBLE}
               AND (? IS NULL OR EXISTS (SELECT 1 FROM blob s
                                         WHERE s.id = ? AND s.account_id = e.account_id))"
        )))
        .bind(i64::from(d.document_id))
        .bind(i64::from(d.order))
        .bind(&d.name)
        .bind(&d.file_extension)
        .bind(u64_to_db(d.size)?)
        .bind(d.sha256.to_vec())
        .bind(&source)
        .bind(d.source.as_ref().map(|s| &s.file_extension))
        .bind(d.blob_id.to_string());
        let done = bind_visible(q, account, envelope, viewer)
            .bind(&source)
            .bind(&source)
            .execute(&mut *self.tx)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn replace_document(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        d: &DocumentRow,
    ) -> Result<Option<BlobMeta>, StoreError> {
        check_envelope(d.envelope_id, envelope)?;
        // `BEGIN IMMEDIATE` holds the write lock, so nothing changes the
        // document between this read and the update below.
        let Some(old) =
            document_blob(&mut self.tx, account, viewer, envelope, d.document_id).await?
        else {
            return Ok(None);
        };
        if old.id == d.blob_id {
            return Err(StoreError::Db(
                "a replaced document needs a new blob".into(),
            ));
        }
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE document SET
                doc_order = ?, name = ?, file_extension = ?, blob_id = ?, size = ?, sha256 = ?
             WHERE envelope_id = ? AND document_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = document.envelope_id AND {VISIBLE})
               AND EXISTS (SELECT 1 FROM blob b WHERE b.id = ? AND b.account_id = ?)"
        )))
        .bind(i64::from(d.order))
        .bind(&d.name)
        .bind(&d.file_extension)
        .bind(d.blob_id.to_string())
        .bind(u64_to_db(d.size)?)
        .bind(d.sha256.to_vec())
        .bind(envelope.to_string())
        .bind(i64::from(d.document_id));
        let done = bind_visible(q, account, envelope, viewer)
            .bind(d.blob_id.to_string())
            .bind(account.to_string())
            .execute(&mut *self.tx)
            .await?;
        if done.rows_affected() != 1 {
            return Ok(None);
        }
        delete_blob_row(&mut self.tx, account, old.id).await?;
        Ok(Some(old))
    }

    async fn store_converted_document(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        d: &DocumentRow,
    ) -> Result<bool, StoreError> {
        check_envelope(d.envelope_id, envelope)?;
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE document SET
                source_blob_id = blob_id, source_extension = file_extension,
                file_extension = ?, blob_id = ?, size = ?, sha256 = ?
             WHERE envelope_id = ? AND document_id = ? AND source_blob_id IS NULL
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = document.envelope_id AND {VISIBLE})
               AND EXISTS (SELECT 1 FROM blob b WHERE b.id = ? AND b.account_id = ?)"
        )))
        .bind(&d.file_extension)
        .bind(d.blob_id.to_string())
        .bind(u64_to_db(d.size)?)
        .bind(d.sha256.to_vec())
        .bind(envelope.to_string())
        .bind(i64::from(d.document_id));
        let done = bind_visible(q, account, envelope, viewer)
            .bind(d.blob_id.to_string())
            .bind(account.to_string())
            .execute(&mut *self.tx)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn delete_document(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
    ) -> Result<Option<BlobMeta>, StoreError> {
        let Some(old) = document_blob(&mut self.tx, account, viewer, envelope, document_id).await?
        else {
            return Ok(None);
        };
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM document
             WHERE envelope_id = ? AND document_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = document.envelope_id AND {VISIBLE})"
        )))
        .bind(envelope.to_string())
        .bind(i64::from(document_id));
        let done = bind_visible(q, account, envelope, viewer)
            .execute(&mut *self.tx)
            .await?;
        if done.rows_affected() != 1 {
            return Ok(None);
        }
        delete_blob_row(&mut self.tx, account, old.id).await?;
        Ok(Some(old))
    }

    async fn custom_fields(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
    ) -> Result<Vec<CustomFieldRow>, StoreError> {
        bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {CUSTOM_FIELD_COLUMNS}
                 FROM custom_field c JOIN envelope e ON e.id = c.envelope_id
                 WHERE {VISIBLE}
                 ORDER BY c.field_id"
            ))),
            account,
            envelope,
            viewer,
        )
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(custom_field_row)
        .collect()
    }

    async fn insert_custom_field(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        f: &CustomFieldRow,
    ) -> Result<bool, StoreError> {
        check_envelope(f.envelope_id, envelope)?;
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO custom_field (envelope_id, field_id, kind, name, value, show, required,
                                       list_items)
             SELECT e.id, ?, ?, ?, ?, ?, ?, ?
             FROM envelope e WHERE {VISIBLE}"
        )))
        .bind(i64::from(f.field_id))
        .bind(&f.kind)
        .bind(&f.name)
        .bind(&f.value)
        .bind(f.show)
        .bind(f.required)
        .bind(to_json(&f.list_items));
        let done = bind_visible(q, account, envelope, viewer)
            .execute(&mut *self.tx)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn update_custom_field(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        f: &CustomFieldRow,
    ) -> Result<bool, StoreError> {
        check_envelope(f.envelope_id, envelope)?;
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE custom_field SET
                kind = ?, name = ?, value = ?, show = ?, required = ?, list_items = ?
             WHERE envelope_id = ? AND field_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = custom_field.envelope_id AND {VISIBLE})"
        )))
        .bind(&f.kind)
        .bind(&f.name)
        .bind(&f.value)
        .bind(f.show)
        .bind(f.required)
        .bind(to_json(&f.list_items))
        .bind(envelope.to_string())
        .bind(i64::from(f.field_id));
        let done = bind_visible(q, account, envelope, viewer)
            .execute(&mut *self.tx)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn delete_custom_field(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        field_id: u32,
    ) -> Result<bool, StoreError> {
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM custom_field
             WHERE envelope_id = ? AND field_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = custom_field.envelope_id AND {VISIBLE})"
        )))
        .bind(envelope.to_string())
        .bind(i64::from(field_id));
        let done = bind_visible(q, account, envelope, viewer)
            .execute(&mut *self.tx)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn append_audit_event(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        event: &AuditEventRow,
    ) -> Result<bool, StoreError> {
        check_account(event.account_id, account)?;
        let r = &event.record;
        let (actor_user_id, actor_name) = actor_to_db(&r.actor);
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO audit_event (account_id, envelope_id, seq, at, actor_user_id,
                                      actor_name, action, details, client_ip, envelope_status,
                                      prev_hash, hash)
             SELECT e.account_id, e.id, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
             FROM envelope e WHERE {VISIBLE}"
        )))
        .bind(u64_to_db(r.seq)?)
        .bind(millis(r.at))
        .bind(actor_user_id)
        .bind(actor_name)
        .bind(&r.action)
        .bind(to_json(&r.details))
        .bind(&r.client_ip)
        .bind(r.envelope_status.as_str())
        .bind(r.prev_hash.to_vec())
        .bind(event.hash.to_vec());
        let done = bind_visible(q, account, r.envelope_id, viewer)
            .execute(&mut *self.tx)
            .await
            .map_err(audit_insert_error)?;
        Ok(done.rows_affected() == 1)
    }

    async fn last_audit_event(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
    ) -> Result<Option<AuditEventRow>, StoreError> {
        bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {AUDIT_COLUMNS}
                 FROM audit_event a
                 JOIN envelope e ON e.id = a.envelope_id AND e.account_id = a.account_id
                 WHERE {VISIBLE}
                 ORDER BY a.seq DESC LIMIT 1"
            ))),
            account,
            envelope,
            viewer,
        )
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(audit_row)
        .transpose()
    }

    async fn audit_events(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
    ) -> Result<Vec<AuditEventRow>, StoreError> {
        bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {AUDIT_COLUMNS}
                 FROM audit_event a
                 JOIN envelope e ON e.id = a.envelope_id AND e.account_id = a.account_id
                 WHERE {VISIBLE}
                 ORDER BY a.seq"
            ))),
            account,
            envelope,
            viewer,
        )
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(audit_row)
        .collect()
    }

    async fn list_envelopes(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        filter: &EnvelopeFilter,
    ) -> Result<(Vec<EnvelopeRow>, u64), StoreError> {
        let mut q = QueryBuilder::<Sqlite>::new(format!("SELECT {ENVELOPE_COLUMNS} FROM envelope"));
        push_list_where(&mut q, account, viewer, filter);
        q.push(" ORDER BY last_status_at, id LIMIT ")
            .push_bind(i64::from(filter.count))
            .push(" OFFSET ")
            .push_bind(i64::from(filter.start));
        let rows = q
            .build()
            .fetch_all(&mut *self.tx)
            .await?
            .iter()
            .map(envelope_row)
            .collect::<Result<Vec<_>, _>>()?;
        // `BEGIN IMMEDIATE` holds the write lock, so the count sees the same
        // rows as the list.
        let mut c = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM envelope");
        push_list_where(&mut c, account, viewer, filter);
        let total: i64 = c
            .build_query_scalar::<i64>()
            .fetch_one(&mut *self.tx)
            .await?;
        Ok((rows, u64_from_db(total)?))
    }

    async fn get_disclosure(
        &mut self,
        account: AccountId,
        lang: &str,
    ) -> Result<Option<DisclosureRow>, StoreError> {
        sqlx::query(
            "SELECT account_id, lang, fields, updated_at FROM consumer_disclosure
             WHERE account_id = ? AND lang = ?",
        )
        .bind(account.to_string())
        .bind(lang)
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(disclosure_row)
        .transpose()
    }

    async fn put_disclosure(
        &mut self,
        account: AccountId,
        d: &DisclosureRow,
    ) -> Result<(), StoreError> {
        check_account(d.account_id, account)?;
        sqlx::query(
            "INSERT INTO consumer_disclosure (account_id, lang, fields, updated_at)
             VALUES (?, ?, ?, ?)
             ON CONFLICT (account_id, lang) DO UPDATE SET
                fields = excluded.fields, updated_at = excluded.updated_at",
        )
        .bind(account.to_string())
        .bind(&d.lang)
        .bind(to_json(&d.fields))
        .bind(millis(d.updated_at))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn purge_draft(
        &mut self,
        account: AccountId,
        envelope: EnvelopeId,
        deleted_at: OffsetDateTime,
        retention: Duration,
        now: OffsetDateTime,
    ) -> Result<Purge, StoreError> {
        let cutoff = purge_cutoff(now, retention)?;
        // `BEGIN IMMEDIATE` holds the write lock, so no other writer changes
        // the documents between this read and the delete below.
        let metas = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {BLOB_COLUMNS}
             FROM document d
             JOIN envelope e ON e.id = d.envelope_id
             JOIN blob b ON b.id = d.blob_id AND b.account_id = e.account_id
             WHERE e.account_id = ? AND e.id = ?
             ORDER BY d.document_id"
        )))
        .bind(account.to_string())
        .bind(envelope.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(blob_row)
        .collect::<Result<Vec<_>, _>>()?;
        // The one statement that decides. Its children go by cascade; audit
        // events have no foreign key and stay.
        let done = sqlx::query(
            "DELETE FROM envelope
             WHERE account_id = ? AND id = ? AND status = ? AND folder = ?
               AND deleted_at IS NOT NULL AND deleted_at <= ?",
        )
        .bind(account.to_string())
        .bind(envelope.to_string())
        .bind(EnvelopeStatus::Created.as_str())
        .bind(Folder::RecycleBin.as_str())
        .bind(millis(cutoff))
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() == 1 {
            for m in &metas {
                delete_blob_row(&mut self.tx, account, m.id).await?;
            }
            return Ok(Purge::Purged(metas));
        }
        // Only tells "not due yet" from "nothing to do"; nothing changed.
        let found = sqlx::query(
            "SELECT status, folder, deleted_at FROM envelope WHERE account_id = ? AND id = ?",
        )
        .bind(account.to_string())
        .bind(envelope.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(purge_state_row)
        .transpose()?;
        Ok(purge_miss(found, deleted_at))
    }

    async fn blob_ids_present(
        &mut self,
        blobs: &[(AccountId, BlobId)],
    ) -> Result<HashSet<BlobId>, StoreError> {
        let mut present = HashSet::new();
        for chunk in blobs.chunks(BLOB_CHECK_CHUNK) {
            let mut q = QueryBuilder::<Sqlite>::new("SELECT id FROM blob WHERE ");
            {
                let mut pairs = q.separated(" OR ");
                for (account, blob) in chunk {
                    pairs
                        .push("(account_id = ")
                        .push_bind_unseparated(account.to_string())
                        .push_unseparated(" AND id = ")
                        .push_bind_unseparated(blob.to_string())
                        .push_unseparated(")");
                }
            }
            let ids = q
                .build_query_scalar::<String>()
                .fetch_all(&mut *self.tx)
                .await?;
            for found in ids {
                present.insert(id(&found)?);
            }
        }
        Ok(present)
    }

    async fn commit(self: Box<Self>) -> Result<(), StoreError> {
        self.tx.commit().await?;
        Ok(())
    }

    async fn rollback(self: Box<Self>) -> Result<(), StoreError> {
        self.tx.rollback().await?;
        Ok(())
    }
}
