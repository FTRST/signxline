//! The PostgreSQL driver.

mod connect;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use signxline_core::audit::AuditRecord;
use signxline_core::envelope::{EnvelopeStatus, Folder};
use signxline_core::{
    AccountId, BlobId, EnvelopeId, IntegrationKeyId, JobId, SealedSecret, Secret, UserId,
};
use sqlx::postgres::{PgConnectOptions, PgConnection, PgPool, PgPoolOptions, PgRow};
use sqlx::types::Json;
use sqlx::{Connection, Postgres, QueryBuilder, Row, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::envelopes::{
    BLOB_CHECK_CHUNK, PurgeState, actor_from_db, actor_to_db, check_account, check_envelope,
    envelope_status, folder, purge_cutoff, purge_miss, recipient_kind, recipient_status,
    source_from_db, u32_from_db, u32_to_i32, u64_from_db, u64_to_db,
};
use crate::jobs::{self, LAST_LEASE_EXPIRED};
use crate::migrate::{self, Applied};
use crate::oauth::{
    check_new_signing_key, code_miss, failures_from_db, failures_to_db, hash32, refresh_miss,
    step_from_db, step_to_db, used_code_cutoff,
};
use crate::time_text::id;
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
        sql: include_str!("../../migrations/postgres/0001_foundation.sql"),
    },
    Migration {
        version: 2,
        name: "jobs",
        sql: include_str!("../../migrations/postgres/0002_jobs.sql"),
    },
    Migration {
        version: 3,
        name: "oauth",
        sql: include_str!("../../migrations/postgres/0003_oauth.sql"),
    },
    Migration {
        version: 4,
        name: "envelopes",
        sql: include_str!("../../migrations/postgres/0004_envelopes.sql"),
    },
    Migration {
        version: 5,
        name: "connect",
        sql: include_str!("../../migrations/postgres/0005_connect.sql"),
    },
];

/// "SIGNXLIN": the advisory lock `migrate` holds, so two processes never
/// migrate the same database at once.
const MIGRATE_LOCK: i64 = 0x5349_474e_584c_494e;

pub struct PgStore {
    pool: PgPool,
}

impl PgStore {
    /// Opens `url` (`postgres://…` or `postgresql://…`). Errors never repeat
    /// the URL, which can hold a password.
    pub async fn open(url: &str) -> Result<PgStore, StoreError> {
        let options = PgConnectOptions::from_str(url)
            .map_err(|_| StoreError::Db("invalid PostgreSQL store url".into()))?;
        let pool = PgPoolOptions::new().connect_with(options).await?;
        Ok(PgStore { pool })
    }

    async fn applied(conn: &mut PgConnection) -> Result<Vec<Applied>, StoreError> {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass('schema_migration') IS NOT NULL")
            .fetch_one(&mut *conn)
            .await?;
        if !exists {
            return Ok(Vec::new());
        }
        let rows = sqlx::query("SELECT version, name, checksum FROM schema_migration")
            .fetch_all(&mut *conn)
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

    /// The body of `migrate_with`, run while `conn` holds the advisory lock.
    async fn migrate_locked(
        conn: &mut PgConnection,
        migrations: &[Migration],
    ) -> Result<u32, StoreError> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS schema_migration (
                version BIGINT PRIMARY KEY,
                name TEXT NOT NULL,
                checksum TEXT NOT NULL,
                applied_at TIMESTAMPTZ NOT NULL
            )",
        )
        .execute(&mut *conn)
        .await?;
        let applied = Self::applied(conn).await?;
        migrate::check(&applied, migrations)?;
        let db = applied.iter().map(|a| a.version).max().unwrap_or(0);
        let mut count = 0;
        for m in migrate::pending(migrations, db) {
            let mut tx = conn.begin().await?;
            sqlx::raw_sql(m.sql).execute(&mut *tx).await?;
            sqlx::query(
                "INSERT INTO schema_migration (version, name, checksum, applied_at)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(m.version)
            .bind(m.name)
            .bind(crate::migration_checksum(m.sql))
            .bind(OffsetDateTime::now_utc())
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            count += 1;
        }
        Ok(count)
    }
}

#[async_trait]
impl Store for PgStore {
    fn driver(&self) -> Driver {
        Driver::Postgres
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    async fn check_schema(&self, migrations: &[Migration]) -> Result<SchemaState, StoreError> {
        let mut conn = self.pool.acquire().await?;
        migrate::check(&Self::applied(&mut conn).await?, migrations)
    }

    async fn migrate_with(&self, migrations: &[Migration]) -> Result<u32, StoreError> {
        // A connection of its own, out of the pool: if this future is
        // dropped half way, closing the connection releases the lock.
        let mut conn = self.pool.acquire().await?.detach();
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(MIGRATE_LOCK)
            .execute(&mut conn)
            .await?;
        let result = Self::migrate_locked(&mut conn, migrations).await;
        let unlocked = sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(MIGRATE_LOCK)
            .execute(&mut conn)
            .await;
        // Closing ends the session, which releases the lock even if the
        // unlock failed.
        let _ = conn.close().await;
        let count = result?;
        unlocked?;
        Ok(count)
    }

    async fn begin(&self) -> Result<Box<dyn Tx + '_>, StoreError> {
        Ok(Box::new(PgTx {
            tx: self.pool.begin().await?,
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
        sqlx::query("INSERT INTO instance (id, master_key_id) VALUES (1, $1)")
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
        let now = OffsetDateTime::now_utc();
        sqlx::query(
            "UPDATE job SET status = 'failed', locked_by = NULL, locked_until = NULL,
                last_error = $1
             WHERE status = 'running' AND locked_until < $2 AND attempts >= max_attempts",
        )
        .bind(LAST_LEASE_EXPIRED)
        .bind(now)
        .execute(&self.pool)
        .await?;
        let kinds: Vec<String> = kinds.iter().map(|k| (*k).to_owned()).collect();
        // `place`: how many of its lane run or come before it, and itself. A
        // job without a lane has 0. Lanes with the same place go in random
        // order: by age, the ones with a long backlog would always win.
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "WITH busy AS (
                SELECT lane, COUNT(*) AS n FROM job
                WHERE status = 'running' AND locked_until >= $4 AND lane IS NOT NULL
                GROUP BY lane),
             due AS (
                SELECT id, run_at, lane,
                       ROW_NUMBER() OVER (PARTITION BY lane ORDER BY run_at, id) AS n
                FROM job
                WHERE kind = ANY($3)
                  AND ((status = 'queued' AND run_at <= $4)
                    OR (status = 'running' AND locked_until < $4))),
             placed AS (
                SELECT due.id, due.run_at,
                       CASE WHEN due.lane IS NULL THEN 0
                            ELSE due.n + COALESCE(busy.n, 0) END AS place
                FROM due LEFT JOIN busy ON busy.lane = due.lane)
             UPDATE job SET status = 'running', locked_by = $1 || ':' || gen_random_uuid()::text, locked_until = $2,
                attempts = attempts + 1
             WHERE id = ANY(ARRAY(
                SELECT j.id FROM job j JOIN placed ON placed.id = j.id
                WHERE placed.place <= $6
                  AND ((j.status = 'queued' AND j.run_at <= $4)
                    OR (j.status = 'running' AND j.locked_until < $4))
                ORDER BY placed.place, CASE WHEN placed.place > 0 THEN random() END, placed.run_at, placed.id
                LIMIT $5
                FOR UPDATE OF j SKIP LOCKED))
             RETURNING {JOB_COLUMNS}"
        )))
        .bind(worker)
        .bind(now + span(lease)?)
        .bind(kinds)
        .bind(now)
        .bind(i64::from(max))
        .bind(i64::from(per_lane))
        .fetch_all(&self.pool)
        .await?;
        let mut jobs = rows.iter().map(job_row).collect::<Result<Vec<_>, _>>()?;
        jobs.sort_by_key(|j| (j.run_at, j.id));
        Ok(jobs)
    }

    async fn heartbeat(&self, id: JobId, token: &str, lease: Duration) -> Result<(), StoreError> {
        let done = sqlx::query(
            "UPDATE job SET locked_until = $1
             WHERE id = $2 AND locked_by = $3 AND status = 'running'",
        )
        .bind(OffsetDateTime::now_utc() + span(lease)?)
        .bind(id.to_string())
        .bind(token)
        .execute(&self.pool)
        .await?;
        held(done.rows_affected())
    }

    async fn complete_job(&self, id: JobId, token: &str) -> Result<(), StoreError> {
        let done = sqlx::query(
            "UPDATE job SET status = 'done', locked_by = NULL, locked_until = NULL
             WHERE id = $1 AND locked_by = $2 AND status = 'running'",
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
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            "SELECT attempts, max_attempts FROM job
             WHERE id = $1 AND locked_by = $2 AND status = 'running'
             FOR UPDATE",
        )
        .bind(id.to_string())
        .bind(token)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::LeaseLost)?;
        let attempts = jobs::count(i64::from(row.try_get::<i32, _>("attempts")?))?;
        let max_attempts = jobs::count(i64::from(row.try_get::<i32, _>("max_attempts")?))?;
        let (status, run_at) = match jobs::after_failure(attempts, max_attempts, permanent) {
            Some(wait) => (
                JobStatus::Queued,
                Some(OffsetDateTime::now_utc() + span(wait)?),
            ),
            None => (JobStatus::Failed, None),
        };
        sqlx::query(
            "UPDATE job SET status = $1, run_at = coalesce($2, run_at), last_error = $3,
                locked_by = NULL, locked_until = NULL
             WHERE id = $4",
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
            "SELECT {JOB_COLUMNS} FROM job WHERE id = $1"
        )))
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await?
        .as_ref()
        .map(job_row)
        .transpose()
    }
}

const JOB_COLUMNS: &str =
    "id, kind, payload, attempts, max_attempts, status, run_at, last_error, locked_by";

fn span(d: Duration) -> Result<time::Duration, StoreError> {
    time::Duration::try_from(d).map_err(|_| StoreError::Db("duration too long".into()))
}

fn held(rows: u64) -> Result<(), StoreError> {
    if rows == 0 {
        Err(StoreError::LeaseLost)
    } else {
        Ok(())
    }
}

fn job_row(r: &PgRow) -> Result<Job, StoreError> {
    Ok(Job {
        id: id(&r.try_get::<String, _>("id")?)?,
        kind: r.try_get("kind")?,
        payload: r.try_get::<Json<serde_json::Value>, _>("payload")?.0,
        attempts: jobs::count(i64::from(r.try_get::<i32, _>("attempts")?))?,
        max_attempts: jobs::count(i64::from(r.try_get::<i32, _>("max_attempts")?))?,
        status: JobStatus::parse(&r.try_get::<String, _>("status")?)?,
        run_at: r.try_get("run_at")?,
        last_error: r.try_get("last_error")?,
        lease: r.try_get("locked_by")?,
    })
}

async fn enqueue(conn: &mut PgConnection, job: NewJob) -> Result<JobId, StoreError> {
    let now = OffsetDateTime::now_utc();
    let max_attempts = i32::try_from(job.max_attempts)
        .map_err(|_| StoreError::Db("max_attempts too large".into()))?;
    // A job that leaves `queued`/`running` between the two statements frees
    // its key, so the insert is tried again.
    for _ in 0..3 {
        let new_id = JobId::new();
        let inserted = sqlx::query(
            "INSERT INTO job (id, kind, payload, status, attempts, max_attempts, run_at,
                              dedupe_key, created_at, lane)
             VALUES ($1, $2, $3, 'queued', 0, $4, $5, $6, $7, $8)
             ON CONFLICT (dedupe_key) WHERE status IN ('queued', 'running') DO NOTHING",
        )
        .bind(new_id.to_string())
        .bind(&job.kind)
        .bind(Json(&job.payload))
        .bind(max_attempts)
        .bind(job.run_at.unwrap_or(now))
        .bind(&job.dedupe_key)
        .bind(now)
        .bind(&job.lane)
        .execute(&mut *conn)
        .await?;
        if inserted.rows_affected() == 1 {
            return Ok(new_id);
        }
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT id FROM job WHERE dedupe_key = $1 AND status IN ('queued', 'running')",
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

struct PgTx {
    tx: Transaction<'static, Postgres>,
}

fn account_row(r: &PgRow) -> Result<Account, StoreError> {
    Ok(Account {
        id: id(&r.try_get::<String, _>("id")?)?,
        name: r.try_get("name")?,
        wrapped_key: r.try_get::<Json<_>, _>("wrapped_key")?.0,
        settings: r.try_get::<Json<_>, _>("settings")?.0,
        created_at: r.try_get("created_at")?,
    })
}

fn user_row(r: &PgRow) -> Result<User, StoreError> {
    Ok(User {
        id: id(&r.try_get::<String, _>("id")?)?,
        email: r.try_get("email")?,
        name: r.try_get("name")?,
        password_hash: r
            .try_get::<Option<String>, _>("password_hash")?
            .map(signxline_core::Secret),
        status: UserStatus::parse(&r.try_get::<String, _>("status")?)?,
        created_at: r.try_get("created_at")?,
    })
}

fn membership_row(r: &PgRow) -> Result<Membership, StoreError> {
    Ok(Membership {
        user_id: id(&r.try_get::<String, _>("user_id")?)?,
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        is_default: r.try_get("is_default")?,
        role: Role::parse(&r.try_get::<String, _>("role")?)?,
    })
}

fn blob_row(r: &PgRow) -> Result<BlobMeta, StoreError> {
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
        wrapped_dek: r.try_get::<Json<_>, _>("wrapped_dek")?.0,
        storage_key: r.try_get("storage_key")?,
        created_at: r.try_get("created_at")?,
    })
}

const INTEGRATION_KEY_COLUMNS: &str =
    "id, account_id, name, redirect_uris, allowed_scopes, created_at";

const SIGNING_KEY_COLUMNS: &str =
    "kid, purpose, alg, private_key, public_key, created_at, retired_at";

/// `None` when TOTP is off.
fn totp_row(r: &PgRow) -> Result<Option<(SealedSecret, Option<u64>)>, StoreError> {
    let secret: Option<Json<SealedSecret>> = r.try_get("totp_secret")?;
    let last: Option<i64> = r.try_get("totp_last_step")?;
    match secret {
        None => Ok(None),
        Some(Json(s)) => Ok(Some((s, last.map(step_from_db).transpose()?))),
    }
}

fn integration_key_row(r: &PgRow) -> Result<IntegrationKey, StoreError> {
    Ok(IntegrationKey {
        id: id(&r.try_get::<String, _>("id")?)?,
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        name: r.try_get("name")?,
        redirect_uris: r.try_get::<Json<_>, _>("redirect_uris")?.0,
        allowed_scopes: r.try_get::<Json<_>, _>("allowed_scopes")?.0,
        created_at: r.try_get("created_at")?,
    })
}

fn client_secret_row(r: &PgRow) -> Result<(Uuid, [u8; 32]), StoreError> {
    Ok((
        id(&r.try_get::<String, _>("id")?)?,
        hash32(r.try_get("secret_hash")?)?,
    ))
}

fn rsa_key_row(r: &PgRow) -> Result<RsaPublicKey, StoreError> {
    Ok(RsaPublicKey {
        kid: id(&r.try_get::<String, _>("kid")?)?,
        integration_key_id: id(&r.try_get::<String, _>("integration_key_id")?)?,
        spki_der: r.try_get("public_key")?,
        created_at: r.try_get("created_at")?,
    })
}

fn consent_row(r: &PgRow) -> Result<Consent, StoreError> {
    Ok(Consent {
        user_id: id(&r.try_get::<String, _>("user_id")?)?,
        integration_key_id: id(&r.try_get::<String, _>("integration_key_id")?)?,
        scopes: r.try_get::<Json<_>, _>("scopes")?.0,
        granted_at: r.try_get("granted_at")?,
    })
}

fn signing_key_row(r: &PgRow) -> Result<SigningKey, StoreError> {
    Ok(SigningKey {
        kid: id(&r.try_get::<String, _>("kid")?)?,
        purpose: KeyPurpose::parse(&r.try_get::<String, _>("purpose")?)?,
        alg: r.try_get("alg")?,
        private_key: r.try_get::<Json<_>, _>("private_key")?.0,
        public_key: r.try_get("public_key")?,
        created_at: r.try_get("created_at")?,
        retired_at: r.try_get("retired_at")?,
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

fn auth_request_row(r: &PgRow) -> Result<AuthRequest, StoreError> {
    Ok(AuthRequest {
        id_hash: hash32(r.try_get("id_hash")?)?,
        session_hash: hash32(r.try_get("session_hash")?)?,
        integration_key_id: id(&r.try_get::<String, _>("integration_key_id")?)?,
        redirect_uri: r.try_get("redirect_uri")?,
        scopes: r.try_get::<Json<_>, _>("scopes")?.0,
        state: r.try_get("state")?,
        code_challenge: r.try_get("code_challenge")?,
        expires_at: r.try_get("expires_at")?,
    })
}

fn auth_code_row(r: &PgRow) -> Result<AuthCode, StoreError> {
    Ok(AuthCode {
        code_hash: hash32(r.try_get("code_hash")?)?,
        integration_key_id: id(&r.try_get::<String, _>("integration_key_id")?)?,
        user_id: id(&r.try_get::<String, _>("user_id")?)?,
        redirect_uri: r.try_get("redirect_uri")?,
        scopes: r.try_get::<Json<_>, _>("scopes")?.0,
        code_challenge: r.try_get("code_challenge")?,
        refresh_family_id: id(&r.try_get::<String, _>("refresh_family_id")?)?,
        expires_at: r.try_get("expires_at")?,
    })
}

fn refresh_token_row(r: &PgRow) -> Result<RefreshToken, StoreError> {
    Ok(RefreshToken {
        token_hash: hash32(r.try_get("token_hash")?)?,
        family_id: id(&r.try_get::<String, _>("family_id")?)?,
        integration_key_id: id(&r.try_get::<String, _>("integration_key_id")?)?,
        user_id: id(&r.try_get::<String, _>("user_id")?)?,
        scopes: r.try_get::<Json<_>, _>("scopes")?.0,
        expires_at: r.try_get("expires_at")?,
    })
}

fn login_session_row(r: &PgRow) -> Result<LoginSession, StoreError> {
    Ok(LoginSession {
        session_hash: hash32(r.try_get("session_hash")?)?,
        user_id: id(&r.try_get::<String, _>("user_id")?)?,
        created_at: r.try_get("created_at")?,
        expires_at: r.try_get("expires_at")?,
        totp_passed: r.try_get("totp_passed")?,
        totp_failures: failures_from_db(i64::from(r.try_get::<i32, _>("totp_failures")?))?,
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
/// or an admin. Its parameters are always `$1` to `$4`, bound first by
/// [`visible_query`]; a statement's own parameters start at `$5`.
const VISIBLE: &str = "e.account_id = $1 AND e.id = $2 AND ($3 OR e.sender_user_id = $4)";

type PgQuery<'q> = sqlx::query::Query<'q, Postgres, <Postgres as sqlx::Database>::Arguments>;

/// `sql`, with the parameters of [`VISIBLE`] bound.
fn visible_query(
    sql: String,
    account: AccountId,
    envelope: EnvelopeId,
    viewer: &Viewer,
) -> PgQuery<'static> {
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(account.to_string())
        .bind(envelope.to_string())
        .bind(viewer.admin)
        .bind(viewer.user.to_string())
}

fn order_from_db(n: Option<i32>) -> Result<Option<u32>, StoreError> {
    n.map(|n| u32_from_db(i64::from(n))).transpose()
}

fn envelope_row(r: &PgRow) -> Result<EnvelopeRow, StoreError> {
    Ok(EnvelopeRow {
        id: id(&r.try_get::<String, _>("id")?)?,
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        sender_user_id: id(&r.try_get::<String, _>("sender_user_id")?)?,
        status: envelope_status(&r.try_get::<String, _>("status")?)?,
        version: u64_from_db(r.try_get("version")?)?,
        folder: folder(&r.try_get::<String, _>("folder")?)?,
        deleted_at: r.try_get("deleted_at")?,
        created_at: r.try_get("created_at")?,
        sent_at: r.try_get("sent_at")?,
        delivered_at: r.try_get("delivered_at")?,
        completed_at: r.try_get("completed_at")?,
        declined_at: r.try_get("declined_at")?,
        voided_at: r.try_get("voided_at")?,
        last_status_at: r.try_get("last_status_at")?,
        email_subject: r.try_get("email_subject")?,
        email_blurb: r.try_get("email_blurb")?,
        current_routing_order: order_from_db(r.try_get("current_routing_order")?)?,
        voided_reason: r.try_get("voided_reason")?,
        purge_state: r.try_get("purge_state")?,
        transform_pdf_fields: r.try_get("transform_pdf_fields")?,
    })
}

fn document_row(r: &PgRow) -> Result<DocumentRow, StoreError> {
    Ok(DocumentRow {
        envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
        document_id: u32_from_db(i64::from(r.try_get::<i32, _>("document_id")?))?,
        order: u32_from_db(i64::from(r.try_get::<i32, _>("doc_order")?))?,
        name: r.try_get("name")?,
        file_extension: r.try_get("file_extension")?,
        blob_id: id(&r.try_get::<String, _>("blob_id")?)?,
        size: u64_from_db(r.try_get("size")?)?,
        sha256: hash32(r.try_get("sha256")?)?,
        source: source_from_db(r.try_get("source_blob_id")?, r.try_get("source_extension")?)?,
    })
}

fn recipient_row(r: &PgRow) -> Result<RecipientRow, StoreError> {
    Ok(RecipientRow {
        envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
        recipient_id: u32_from_db(i64::from(r.try_get::<i32, _>("recipient_id")?))?,
        recipient_id_guid: id(&r.try_get::<String, _>("recipient_id_guid")?)?,
        kind: recipient_kind(&r.try_get::<String, _>("kind")?)?,
        routing_order: u32_from_db(i64::from(r.try_get::<i32, _>("routing_order")?))?,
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
        sent_at: r.try_get("sent_at")?,
        delivered_at: r.try_get("delivered_at")?,
        completed_at: r.try_get("completed_at")?,
        declined_at: r.try_get("declined_at")?,
    })
}

fn custom_field_row(r: &PgRow) -> Result<CustomFieldRow, StoreError> {
    Ok(CustomFieldRow {
        envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
        field_id: u32_from_db(i64::from(r.try_get::<i32, _>("field_id")?))?,
        kind: r.try_get("kind")?,
        name: r.try_get("name")?,
        value: r.try_get("value")?,
        show: r.try_get("show")?,
        required: r.try_get("required")?,
        list_items: r.try_get::<Json<Vec<String>>, _>("list_items")?.0,
    })
}

fn audit_row(r: &PgRow) -> Result<AuditEventRow, StoreError> {
    Ok(AuditEventRow {
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        record: AuditRecord {
            envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
            seq: u64_from_db(r.try_get("seq")?)?,
            at: r.try_get("at")?,
            actor: actor_from_db(r.try_get("actor_user_id")?, r.try_get("actor_name")?)?,
            action: r.try_get("action")?,
            details: r.try_get::<Json<BTreeMap<String, String>>, _>("details")?.0,
            client_ip: r.try_get("client_ip")?,
            envelope_status: envelope_status(&r.try_get::<String, _>("envelope_status")?)?,
            prev_hash: hash32(r.try_get("prev_hash")?)?,
        },
        hash: hash32(r.try_get("hash")?)?,
    })
}

/// The meta of the blob of the document, if the envelope is visible, with
/// the document's blob in the envelope's account. Locks the document row
/// until the transaction ends, so nothing changes it in between.
async fn document_blob(
    conn: &mut PgConnection,
    account: AccountId,
    viewer: &Viewer,
    envelope: EnvelopeId,
    document_id: u32,
) -> Result<Option<BlobMeta>, StoreError> {
    visible_query(
        format!(
            "SELECT {BLOB_COLUMNS}
             FROM document d
             JOIN envelope e ON e.id = d.envelope_id
             JOIN blob b ON b.id = d.blob_id AND b.account_id = e.account_id
             WHERE {VISIBLE} AND d.document_id = $5
             FOR UPDATE OF d"
        ),
        account,
        envelope,
        viewer,
    )
    .bind(u32_to_i32(document_id)?)
    .fetch_optional(&mut *conn)
    .await?
    .as_ref()
    .map(blob_row)
    .transpose()
}

/// Deletes the `blob` row `blob` of the account.
async fn delete_blob_row(
    conn: &mut PgConnection,
    account: AccountId,
    blob: BlobId,
) -> Result<(), StoreError> {
    sqlx::query("DELETE FROM blob WHERE account_id = $1 AND id = $2")
        .bind(account.to_string())
        .bind(blob.to_string())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

fn purge_state_row(r: &PgRow) -> Result<PurgeState, StoreError> {
    Ok((
        envelope_status(&r.try_get::<String, _>("status")?)?,
        folder(&r.try_get::<String, _>("folder")?)?,
        r.try_get("deleted_at")?,
    ))
}

fn disclosure_row(r: &PgRow) -> Result<DisclosureRow, StoreError> {
    Ok(DisclosureRow {
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        lang: r.try_get("lang")?,
        fields: r.try_get::<Json<serde_json::Value>, _>("fields")?.0,
        updated_at: r.try_get("updated_at")?,
    })
}

/// Appends the `WHERE` of `list_envelopes`: the account, the viewer (its
/// sender, or an admin) and each filter of `f`, every value a bound
/// parameter.
fn push_list_where(
    q: &mut QueryBuilder<Postgres>,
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
        q.push(" AND last_status_at >= ").push_bind(from);
    }
    if let Some(to) = f.to {
        q.push(" AND last_status_at < ").push_bind(to);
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

/// Appends ` AND <column> IN ($n, …)`, one bound parameter per value. An
/// empty list matches nothing.
fn push_in(
    q: &mut QueryBuilder<Postgres>,
    column: &'static str,
    values: impl Iterator<Item = String>,
) {
    let mut values = values.peekable();
    if values.peek().is_none() {
        q.push(" AND FALSE");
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
    conn: &mut PgConnection,
    sql: &'static str,
    k: &SigningKey,
) -> Result<u64, StoreError> {
    check_new_signing_key(k)?;
    let done = sqlx::query(sql)
        .bind(k.kid.to_string())
        .bind(k.purpose.as_str())
        .bind(&k.alg)
        .bind(Json(&k.private_key))
        .bind(&k.public_key)
        .bind(k.created_at)
        .execute(&mut *conn)
        .await?;
    Ok(done.rows_affected())
}

#[async_trait]
impl Tx for PgTx {
    async fn upsert_account(&mut self, a: &Account) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO account (id, name, wrapped_key, settings, created_at)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (id) DO UPDATE SET
                name = excluded.name, wrapped_key = excluded.wrapped_key,
                settings = excluded.settings",
        )
        .bind(a.id.to_string())
        .bind(&a.name)
        .bind(Json(&a.wrapped_key))
        .bind(Json(&a.settings))
        .bind(a.created_at)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn get_account(&mut self, account: AccountId) -> Result<Option<Account>, StoreError> {
        sqlx::query("SELECT id, name, wrapped_key, settings, created_at FROM account WHERE id = $1")
            .bind(account.to_string())
            .fetch_optional(&mut *self.tx)
            .await?
            .as_ref()
            .map(account_row)
            .transpose()
    }

    async fn upsert_user(&mut self, u: &User) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO app_user (id, email, name, password_hash, status, created_at)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (id) DO UPDATE SET
                email = excluded.email, name = excluded.name,
                password_hash = excluded.password_hash, status = excluded.status",
        )
        .bind(u.id.to_string())
        .bind(&u.email)
        .bind(&u.name)
        .bind(u.password_hash.as_ref().map(|s| s.expose().to_owned()))
        .bind(u.status.as_str())
        .bind(u.created_at)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn get_user(&mut self, user: UserId) -> Result<Option<User>, StoreError> {
        sqlx::query(
            "SELECT id, email, name, password_hash, status, created_at
             FROM app_user WHERE id = $1",
        )
        .bind(user.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(user_row)
        .transpose()
    }

    async fn find_user_by_email(&mut self, email: &str) -> Result<Option<User>, StoreError> {
        sqlx::query(
            "SELECT id, email, name, password_hash, status, created_at
             FROM app_user WHERE lower(email) = lower($1)",
        )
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
                "UPDATE membership SET is_default = FALSE WHERE user_id = $1 AND account_id <> $2",
            )
            .bind(m.user_id.to_string())
            .bind(m.account_id.to_string())
            .execute(&mut *self.tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO membership (user_id, account_id, is_default, role) VALUES ($1, $2, $3, $4)
             ON CONFLICT (user_id, account_id) DO UPDATE SET
                is_default = excluded.is_default, role = excluded.role",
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
             WHERE m.user_id = $1
             ORDER BY m.is_default DESC, a.name COLLATE \"C\", a.id",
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
            "INSERT INTO blob (id, account_id, sha256, size, content_type, wrapped_dek,
                               storage_key, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(b.id.to_string())
        .bind(b.account_id.to_string())
        .bind(b.sha256.to_vec())
        .bind(i64::try_from(b.size).map_err(|_| StoreError::Db("blob too large".into()))?)
        .bind(&b.content_type)
        .bind(Json(&b.wrapped_dek))
        .bind(&b.storage_key)
        .bind(b.created_at)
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
            "SELECT id, account_id, sha256, size, content_type, wrapped_dek, storage_key,
                    created_at
             FROM blob WHERE account_id = $1 AND id = $2",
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
        let done = sqlx::query("DELETE FROM membership WHERE user_id = $1 AND account_id = $2")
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
        let done = sqlx::query(
            "UPDATE app_user SET totp_secret = $1, totp_last_step = NULL WHERE id = $2",
        )
        .bind(secret.map(Json))
        .bind(user.to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn get_totp(
        &mut self,
        user: UserId,
    ) -> Result<Option<(SealedSecret, Option<u64>)>, StoreError> {
        sqlx::query("SELECT totp_secret, totp_last_step FROM app_user WHERE id = $1")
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
            "UPDATE app_user SET totp_last_step = $1
             WHERE id = $2 AND totp_secret IS NOT NULL
               AND (totp_last_step IS NULL OR totp_last_step < $1)",
        )
        .bind(step)
        .bind(user.to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn insert_integration_key(&mut self, k: &IntegrationKey) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO integration_key (id, account_id, name, redirect_uris, allowed_scopes,
                                          created_at)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(k.id.to_string())
        .bind(k.account_id.to_string())
        .bind(&k.name)
        .bind(Json(&k.redirect_uris))
        .bind(Json(&k.allowed_scopes))
        .bind(k.created_at)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn get_integration_key(
        &mut self,
        key: IntegrationKeyId,
    ) -> Result<Option<IntegrationKey>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {INTEGRATION_KEY_COLUMNS} FROM integration_key WHERE id = $1"
        )))
        .bind(key.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(integration_key_row)
        .transpose()
    }

    async fn delete_integration_key(&mut self, key: IntegrationKeyId) -> Result<bool, StoreError> {
        let done = sqlx::query("DELETE FROM integration_key WHERE id = $1")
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
             VALUES ($1, $2, $3, $4)",
        )
        .bind(secret.to_string())
        .bind(key.to_string())
        .bind(hash.to_vec())
        .bind(now)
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
            "DELETE FROM integration_key_secret WHERE id = $1 AND integration_key_id = $2",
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
             WHERE integration_key_id = $1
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
             VALUES ($1, $2, $3, $4)",
        )
        .bind(k.kid.to_string())
        .bind(k.integration_key_id.to_string())
        .bind(&k.spki_der)
        .bind(k.created_at)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn remove_rsa_key(
        &mut self,
        key: IntegrationKeyId,
        kid: Uuid,
    ) -> Result<bool, StoreError> {
        let done = sqlx::query(
            "DELETE FROM integration_key_rsa WHERE kid = $1 AND integration_key_id = $2",
        )
        .bind(kid.to_string())
        .bind(key.to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn rsa_keys(&mut self, key: IntegrationKeyId) -> Result<Vec<RsaPublicKey>, StoreError> {
        sqlx::query(
            "SELECT kid, integration_key_id, public_key, created_at FROM integration_key_rsa
             WHERE integration_key_id = $1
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
             WHERE user_id = $1 AND integration_key_id = $2",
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
        // scopes, and neither can drop the other's. "C" sorts by bytes, as
        // Rust's `String` order does.
        sqlx::query(
            "INSERT INTO consent (user_id, integration_key_id, scopes, granted_at)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (user_id, integration_key_id) DO UPDATE SET
                scopes = (
                    SELECT coalesce(jsonb_agg(DISTINCT u.s ORDER BY u.s), '[]'::jsonb) FROM (
                        SELECT e.s COLLATE \"C\" AS s
                        FROM jsonb_array_elements_text(consent.scopes) AS e (s)
                        UNION
                        SELECT e.s COLLATE \"C\"
                        FROM jsonb_array_elements_text($3) AS e (s)) AS u),
                granted_at = excluded.granted_at",
        )
        .bind(user.to_string())
        .bind(key.to_string())
        .bind(Json(scopes))
        .bind(now)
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
             WHERE purpose = $1 AND retired_at IS NULL"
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
             WHERE purpose = $1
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
            "INSERT INTO signing_key (kid, purpose, alg, private_key, public_key, created_at,
                                      retired_at)
             VALUES ($1, $2, $3, $4, $5, $6, NULL)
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
            "UPDATE signing_key SET retired_at = $1 WHERE purpose = $2 AND retired_at IS NULL",
        )
        .bind(now)
        .bind(k.purpose.as_str())
        .execute(&mut *self.tx)
        .await?;
        insert_signing_key(
            &mut self.tx,
            "INSERT INTO signing_key (kid, purpose, alg, private_key, public_key, created_at,
                                      retired_at)
             VALUES ($1, $2, $3, $4, $5, $6, NULL)",
            k,
        )
        .await?;
        Ok(())
    }

    async fn insert_auth_request(&mut self, a: &AuthRequest) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO auth_request (id_hash, session_hash, integration_key_id, redirect_uri,
                                       scopes, state, code_challenge, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(a.id_hash.to_vec())
        .bind(a.session_hash.to_vec())
        .bind(a.integration_key_id.to_string())
        .bind(&a.redirect_uri)
        .bind(Json(&a.scopes))
        .bind(a.state.as_deref())
        .bind(a.code_challenge.as_deref())
        .bind(a.expires_at)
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
             WHERE id_hash = $1 AND session_hash = $2 AND expires_at > $3"
        )))
        .bind(id_hash.to_vec())
        .bind(session.to_vec())
        .bind(now)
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
            "UPDATE auth_request SET session_hash = $1 WHERE id_hash = $2 AND session_hash = $3",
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
        // One statement: a second take waits for the first one's row lock,
        // then finds no row.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM auth_request
             WHERE id_hash = $1 AND session_hash = $2 AND expires_at > $3
             RETURNING {AUTH_REQUEST_COLUMNS}"
        )))
        .bind(id_hash.to_vec())
        .bind(session.to_vec())
        .bind(now)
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
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, NULL)",
        )
        .bind(c.code_hash.to_vec())
        .bind(c.integration_key_id.to_string())
        .bind(c.user_id.to_string())
        .bind(&c.redirect_uri)
        .bind(Json(&c.scopes))
        .bind(c.code_challenge.as_deref())
        .bind(c.refresh_family_id.to_string())
        .bind(c.expires_at)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn use_auth_code(
        &mut self,
        code_hash: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<CodeUse, StoreError> {
        // One conditional statement: a second use waits for the first one's
        // row lock, then finds the code used.
        let used = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE auth_code SET used_at = $1
             WHERE code_hash = $2 AND used_at IS NULL AND expires_at > $1
             RETURNING {AUTH_CODE_COLUMNS}"
        )))
        .bind(now)
        .bind(code_hash.to_vec())
        .fetch_optional(&mut *self.tx)
        .await?;
        if let Some(r) = used {
            return Ok(CodeUse::Issued(auth_code_row(&r)?));
        }
        let found =
            sqlx::query("SELECT refresh_family_id, used_at FROM auth_code WHERE code_hash = $1")
                .bind(code_hash.to_vec())
                .fetch_optional(&mut *self.tx)
                .await?
                .map(|r| -> Result<(Uuid, bool), StoreError> {
                    let family = id(&r.try_get::<String, _>("refresh_family_id")?)?;
                    let used_at: Option<OffsetDateTime> = r.try_get("used_at")?;
                    Ok((family, used_at.is_some()))
                })
                .transpose()?;
        Ok(code_miss(found))
    }

    async fn insert_refresh_token(&mut self, t: &RefreshToken) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO refresh_token (token_hash, family_id, integration_key_id, user_id, scopes,
                                        expires_at, used_at, revoked_at)
             VALUES ($1, $2, $3, $4, $5, $6, NULL, NULL)",
        )
        .bind(t.token_hash.to_vec())
        .bind(t.family_id.to_string())
        .bind(t.integration_key_id.to_string())
        .bind(t.user_id.to_string())
        .bind(Json(&t.scopes))
        .bind(t.expires_at)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn use_refresh_token(
        &mut self,
        token_hash: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<RefreshUse, StoreError> {
        // One conditional statement: a second use waits for the first one's
        // row lock, then finds the token used.
        let used = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE refresh_token SET used_at = $1
             WHERE token_hash = $2 AND used_at IS NULL AND revoked_at IS NULL AND expires_at > $1
             RETURNING {REFRESH_TOKEN_COLUMNS}"
        )))
        .bind(now)
        .bind(token_hash.to_vec())
        .fetch_optional(&mut *self.tx)
        .await?;
        if let Some(r) = used {
            return Ok(RefreshUse::Live(refresh_token_row(&r)?));
        }
        let found = sqlx::query(
            "SELECT family_id, used_at, revoked_at FROM refresh_token WHERE token_hash = $1",
        )
        .bind(token_hash.to_vec())
        .fetch_optional(&mut *self.tx)
        .await?
        .map(|r| -> Result<(Uuid, bool), StoreError> {
            let family = id(&r.try_get::<String, _>("family_id")?)?;
            let used_at: Option<OffsetDateTime> = r.try_get("used_at")?;
            let revoked_at: Option<OffsetDateTime> = r.try_get("revoked_at")?;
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
        // At READ COMMITTED an UPDATE sees only the rows committed when it
        // started. If a rotation holds the lock of a family member and has
        // inserted its successor, this statement waits for that lock, then
        // re-checks only the rows it saw: the successor, committed with the
        // rotation, is not among them. So the statement runs again, with a
        // new snapshot, until it changes no row. Each row it revoked stays
        // locked by this transaction, so no rotation starts from it; a new
        // round only finds a successor committed since the last one, so the
        // loop ends once no rotation of the family is in flight.
        let mut revoked = 0;
        loop {
            let done = sqlx::query(
                "UPDATE refresh_token SET revoked_at = $1
                 WHERE family_id = $2 AND revoked_at IS NULL",
            )
            .bind(now)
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
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(s.session_hash.to_vec())
        .bind(s.user_id.to_string())
        .bind(s.created_at)
        .bind(s.expires_at)
        .bind(s.totp_passed)
        .bind(failures_to_db(s.totp_failures)?)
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
             WHERE session_hash = $1 AND expires_at > $2"
        )))
        .bind(session.to_vec())
        .bind(now)
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(login_session_row)
        .transpose()
    }

    async fn delete_login_session(&mut self, session: [u8; 32]) -> Result<bool, StoreError> {
        let done = sqlx::query("DELETE FROM login_session WHERE session_hash = $1")
            .bind(session.to_vec())
            .execute(&mut *self.tx)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn delete_user_sessions(&mut self, user: UserId) -> Result<u64, StoreError> {
        let done = sqlx::query("DELETE FROM login_session WHERE user_id = $1")
            .bind(user.to_string())
            .execute(&mut *self.tx)
            .await?;
        Ok(done.rows_affected())
    }

    async fn mark_totp_passed(&mut self, session: [u8; 32]) -> Result<Option<bool>, StoreError> {
        let done = sqlx::query(
            "UPDATE login_session SET totp_passed = TRUE
             WHERE session_hash = $1 AND totp_passed = FALSE",
        )
        .bind(session.to_vec())
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() == 1 {
            return Ok(Some(true));
        }
        // Only tells "passed already" from "no such session"; the change
        // itself was the conditional update above.
        let exists = sqlx::query("SELECT 1 FROM login_session WHERE session_hash = $1")
            .bind(session.to_vec())
            .fetch_optional(&mut *self.tx)
            .await?
            .is_some();
        Ok(exists.then_some(false))
    }

    async fn count_totp_failure(&mut self, session: [u8; 32]) -> Result<Option<u32>, StoreError> {
        let count: Option<i32> = sqlx::query_scalar(
            "UPDATE login_session SET totp_failures = totp_failures + 1
             WHERE session_hash = $1
             RETURNING totp_failures",
        )
        .bind(session.to_vec())
        .fetch_optional(&mut *self.tx)
        .await?;
        count.map(|n| failures_from_db(i64::from(n))).transpose()
    }

    async fn delete_expired_oauth(&mut self, now: OffsetDateTime) -> Result<u64, StoreError> {
        let cutoff = used_code_cutoff(now)?;
        let mut deleted = 0;
        deleted += sqlx::query("DELETE FROM auth_request WHERE expires_at <= $1")
            .bind(now)
            .execute(&mut *self.tx)
            .await?
            .rows_affected();
        deleted += sqlx::query(
            "DELETE FROM auth_code
             WHERE (used_at IS NULL AND expires_at <= $1)
                OR (used_at IS NOT NULL AND used_at <= $2)",
        )
        .bind(now)
        .bind(cutoff)
        .execute(&mut *self.tx)
        .await?
        .rows_affected();
        deleted += sqlx::query("DELETE FROM login_session WHERE expires_at <= $1")
            .bind(now)
            .execute(&mut *self.tx)
            .await?
            .rows_affected();
        deleted += sqlx::query(
            "DELETE FROM refresh_token WHERE expires_at <= $1 OR revoked_at IS NOT NULL",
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
             VALUES ($1, $2, $3, $4, 1, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
                     $17, $18, $19)"
        )))
        .bind(e.id.to_string())
        .bind(account.to_string())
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
        .bind(e.current_routing_order.map(u32_to_i32).transpose()?)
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
        visible_query(
            format!(
                "SELECT {ENVELOPE_COLUMNS} FROM envelope e
                 WHERE {VISIBLE}"
            ),
            account,
            envelope,
            viewer,
        )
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
        row: &EnvelopeRow,
        expected: u64,
    ) -> Result<bool, StoreError> {
        check_account(row.account_id, account)?;
        let done = visible_query(
            format!(
                "UPDATE envelope e SET
                    status = $5, folder = $6, deleted_at = $7, sent_at = $8,
                    delivered_at = $9, completed_at = $10, declined_at = $11,
                    voided_at = $12, last_status_at = $13, email_subject = $14,
                    email_blurb = $15, current_routing_order = $16, voided_reason = $17,
                    purge_state = $18, transform_pdf_fields = $19,
                    version = e.version + 1
                 WHERE {VISIBLE} AND e.version = $20"
            ),
            account,
            row.id,
            viewer,
        )
        .bind(row.status.as_str())
        .bind(row.folder.as_str())
        .bind(row.deleted_at)
        .bind(row.sent_at)
        .bind(row.delivered_at)
        .bind(row.completed_at)
        .bind(row.declined_at)
        .bind(row.voided_at)
        .bind(row.last_status_at)
        .bind(&row.email_subject)
        .bind(&row.email_blurb)
        .bind(row.current_routing_order.map(u32_to_i32).transpose()?)
        .bind(&row.voided_reason)
        .bind(&row.purge_state)
        .bind(row.transform_pdf_fields)
        .bind(u64_to_db(expected)?)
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
        visible_query(
            format!(
                "SELECT {RECIPIENT_COLUMNS}
                 FROM recipient r JOIN envelope e ON e.id = r.envelope_id
                 WHERE {VISIBLE}
                 ORDER BY r.routing_order, r.recipient_id"
            ),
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
        let done = visible_query(
            format!(
                "INSERT INTO recipient (envelope_id, recipient_id, recipient_id_guid, kind,
                                        routing_order, name, email, client_user_id,
                                        access_code_hash, note, email_subject, email_body,
                                        status, sent_at, delivered_at, completed_at,
                                        declined_at)
                 SELECT e.id, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
                        $19, $20
                 FROM envelope e WHERE {VISIBLE}"
            ),
            account,
            envelope,
            viewer,
        )
        .bind(u32_to_i32(r.recipient_id)?)
        .bind(r.recipient_id_guid.to_string())
        .bind(r.kind.as_str())
        .bind(u32_to_i32(r.routing_order)?)
        .bind(&r.name)
        .bind(&r.email)
        .bind(&r.client_user_id)
        .bind(r.access_code_hash.as_ref().map(Secret::expose))
        .bind(&r.note)
        .bind(&r.email_subject)
        .bind(&r.email_body)
        .bind(r.status.as_str())
        .bind(r.sent_at)
        .bind(r.delivered_at)
        .bind(r.completed_at)
        .bind(r.declined_at)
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
        let done = visible_query(
            format!(
                "UPDATE recipient SET
                    kind = $5, routing_order = $6, name = $7, email = $8,
                    client_user_id = $9, access_code_hash = $10, note = $11,
                    email_subject = $12, email_body = $13, status = $14, sent_at = $15,
                    delivered_at = $16, completed_at = $17, declined_at = $18
                 WHERE envelope_id = $2 AND recipient_id = $19
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = recipient.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
        )
        .bind(r.kind.as_str())
        .bind(u32_to_i32(r.routing_order)?)
        .bind(&r.name)
        .bind(&r.email)
        .bind(&r.client_user_id)
        .bind(r.access_code_hash.as_ref().map(Secret::expose))
        .bind(&r.note)
        .bind(&r.email_subject)
        .bind(&r.email_body)
        .bind(r.status.as_str())
        .bind(r.sent_at)
        .bind(r.delivered_at)
        .bind(r.completed_at)
        .bind(r.declined_at)
        .bind(u32_to_i32(r.recipient_id)?)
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
        let done = visible_query(
            format!(
                "DELETE FROM recipient
                 WHERE envelope_id = $2 AND recipient_id = $5
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = recipient.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
        )
        .bind(u32_to_i32(recipient_id)?)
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
        visible_query(
            format!(
                "SELECT {DOCUMENT_COLUMNS}
                 FROM document d JOIN envelope e ON e.id = d.envelope_id
                 WHERE {VISIBLE}
                 ORDER BY d.doc_order, d.document_id"
            ),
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
        let done = visible_query(
            format!(
                "INSERT INTO document (envelope_id, document_id, doc_order, name,
                                       file_extension, blob_id, size, sha256,
                                       source_blob_id, source_extension)
                 SELECT e.id, $5, $6, $7, $8, b.id, $9, $10, $12, $13
                 FROM envelope e JOIN blob b ON b.account_id = e.account_id AND b.id = $11
                 WHERE {VISIBLE}
                   AND ($12 IS NULL OR EXISTS (SELECT 1 FROM blob s
                                               WHERE s.id = $12 AND s.account_id = e.account_id))"
            ),
            account,
            envelope,
            viewer,
        )
        .bind(u32_to_i32(d.document_id)?)
        .bind(u32_to_i32(d.order)?)
        .bind(&d.name)
        .bind(&d.file_extension)
        .bind(u64_to_db(d.size)?)
        .bind(d.sha256.to_vec())
        .bind(d.blob_id.to_string())
        .bind(d.source.as_ref().map(|s| s.blob_id.to_string()))
        .bind(d.source.as_ref().map(|s| &s.file_extension))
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
        let done = visible_query(
            format!(
                "UPDATE document SET
                    doc_order = $5, name = $6, file_extension = $7, blob_id = $8,
                    size = $9, sha256 = $10
                 WHERE envelope_id = $2 AND document_id = $11
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = document.envelope_id AND {VISIBLE})
                   AND EXISTS (SELECT 1 FROM blob b WHERE b.id = $8 AND b.account_id = $1)"
            ),
            account,
            envelope,
            viewer,
        )
        .bind(u32_to_i32(d.order)?)
        .bind(&d.name)
        .bind(&d.file_extension)
        .bind(d.blob_id.to_string())
        .bind(u64_to_db(d.size)?)
        .bind(d.sha256.to_vec())
        .bind(u32_to_i32(d.document_id)?)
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
        let done = visible_query(
            format!(
                "UPDATE document SET
                    source_blob_id = blob_id, source_extension = file_extension,
                    file_extension = $5, blob_id = $6, size = $7, sha256 = $8
                 WHERE envelope_id = $2 AND document_id = $9 AND source_blob_id IS NULL
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = document.envelope_id AND {VISIBLE})
                   AND EXISTS (SELECT 1 FROM blob b WHERE b.id = $6 AND b.account_id = $1)"
            ),
            account,
            envelope,
            viewer,
        )
        .bind(&d.file_extension)
        .bind(d.blob_id.to_string())
        .bind(u64_to_db(d.size)?)
        .bind(d.sha256.to_vec())
        .bind(u32_to_i32(d.document_id)?)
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
        let done = visible_query(
            format!(
                "DELETE FROM document
                 WHERE envelope_id = $2 AND document_id = $5
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = document.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
        )
        .bind(u32_to_i32(document_id)?)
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
        visible_query(
            format!(
                "SELECT {CUSTOM_FIELD_COLUMNS}
                 FROM custom_field c JOIN envelope e ON e.id = c.envelope_id
                 WHERE {VISIBLE}
                 ORDER BY c.field_id"
            ),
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
        let done = visible_query(
            format!(
                "INSERT INTO custom_field (envelope_id, field_id, kind, name, value, show,
                                           required, list_items)
                 SELECT e.id, $5, $6, $7, $8, $9, $10, $11
                 FROM envelope e WHERE {VISIBLE}"
            ),
            account,
            envelope,
            viewer,
        )
        .bind(u32_to_i32(f.field_id)?)
        .bind(&f.kind)
        .bind(&f.name)
        .bind(&f.value)
        .bind(f.show)
        .bind(f.required)
        .bind(Json(&f.list_items))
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
        let done = visible_query(
            format!(
                "UPDATE custom_field SET
                    kind = $5, name = $6, value = $7, show = $8, required = $9,
                    list_items = $10
                 WHERE envelope_id = $2 AND field_id = $11
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = custom_field.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
        )
        .bind(&f.kind)
        .bind(&f.name)
        .bind(&f.value)
        .bind(f.show)
        .bind(f.required)
        .bind(Json(&f.list_items))
        .bind(u32_to_i32(f.field_id)?)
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
        let done = visible_query(
            format!(
                "DELETE FROM custom_field
                 WHERE envelope_id = $2 AND field_id = $5
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = custom_field.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
        )
        .bind(u32_to_i32(field_id)?)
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
        let done = visible_query(
            format!(
                "INSERT INTO audit_event (account_id, envelope_id, seq, at, actor_user_id,
                                          actor_name, action, details, client_ip,
                                          envelope_status, prev_hash, hash)
                 SELECT e.account_id, e.id, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14
                 FROM envelope e WHERE {VISIBLE}"
            ),
            account,
            r.envelope_id,
            viewer,
        )
        .bind(u64_to_db(r.seq)?)
        .bind(r.at)
        .bind(actor_user_id)
        .bind(actor_name)
        .bind(&r.action)
        .bind(Json(&r.details))
        .bind(&r.client_ip)
        .bind(r.envelope_status.as_str())
        .bind(r.prev_hash.to_vec())
        .bind(event.hash.to_vec())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn last_audit_event(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
    ) -> Result<Option<AuditEventRow>, StoreError> {
        visible_query(
            format!(
                "SELECT {AUDIT_COLUMNS}
                 FROM audit_event a
                 JOIN envelope e ON e.id = a.envelope_id AND e.account_id = a.account_id
                 WHERE {VISIBLE}
                 ORDER BY a.seq DESC LIMIT 1"
            ),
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
        visible_query(
            format!(
                "SELECT {AUDIT_COLUMNS}
                 FROM audit_event a
                 JOIN envelope e ON e.id = a.envelope_id AND e.account_id = a.account_id
                 WHERE {VISIBLE}
                 ORDER BY a.seq"
            ),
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
        let mut q =
            QueryBuilder::<Postgres>::new(format!("SELECT {ENVELOPE_COLUMNS} FROM envelope"));
        push_list_where(&mut q, account, viewer, filter);
        // IDs compare byte by byte, as on SQLite, whatever the collation.
        q.push(r#" ORDER BY last_status_at, id COLLATE "C" LIMIT "#)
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
        // A statement of its own: under READ COMMITTED it can count a change
        // committed between the two statements.
        let mut c = QueryBuilder::<Postgres>::new("SELECT COUNT(*) FROM envelope");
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
             WHERE account_id = $1 AND lang = $2",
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
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (account_id, lang) DO UPDATE SET
                fields = excluded.fields, updated_at = excluded.updated_at",
        )
        .bind(account.to_string())
        .bind(&d.lang)
        .bind(Json(&d.fields))
        .bind(d.updated_at)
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
        // Holds the envelope's row lock until the transaction ends, whatever
        // its state: no document can be added to it meanwhile (the foreign
        // key's share lock waits), and a restore or other change that
        // committed before is seen by every statement below. This decides
        // nothing: the conditional DELETE does.
        sqlx::query("SELECT 1 FROM envelope WHERE account_id = $1 AND id = $2 FOR UPDATE")
            .bind(account.to_string())
            .bind(envelope.to_string())
            .fetch_optional(&mut *self.tx)
            .await?;
        // Locks the document rows too, so none is replaced or deleted before
        // the DELETE below takes them with the envelope.
        let metas = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {BLOB_COLUMNS}
             FROM document d
             JOIN envelope e ON e.id = d.envelope_id
             JOIN blob b ON b.id = d.blob_id AND b.account_id = e.account_id
             WHERE e.account_id = $1 AND e.id = $2
             ORDER BY d.document_id
             FOR UPDATE OF d"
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
             WHERE account_id = $1 AND id = $2 AND status = $3 AND folder = $4
               AND deleted_at IS NOT NULL AND deleted_at <= $5",
        )
        .bind(account.to_string())
        .bind(envelope.to_string())
        .bind(EnvelopeStatus::Created.as_str())
        .bind(Folder::RecycleBin.as_str())
        .bind(cutoff)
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
            "SELECT status, folder, deleted_at FROM envelope WHERE account_id = $1 AND id = $2",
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
            let mut q = QueryBuilder::<Postgres>::new("SELECT id FROM blob WHERE ");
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
