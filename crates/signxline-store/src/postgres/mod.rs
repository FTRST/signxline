//! The PostgreSQL driver.

mod account_settings;
mod bulk;
mod completion;
mod connect;
mod seal;
mod signing;
mod workflow;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::str::FromStr;
use std::time::Duration;

use crate::RightsTx;
use async_trait::async_trait;
use signxline_core::audit::AuditRecord;
use signxline_core::envelope::{EnvelopeStatus, Folder};
use signxline_core::tabs::TabType;
use signxline_core::{
    AccountId, BlobId, EnvelopeId, IntegrationKeyId, JobId, SealedSecret, Secret, TabId, UserId,
};
use sqlx::postgres::{PgConnectOptions, PgConnection, PgPool, PgPoolOptions, PgRow};
use sqlx::types::Json;
use sqlx::{Connection, Postgres, QueryBuilder, Row, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::envelopes::{
    BLOB_CHECK_CHUNK, PurgeState, actor_from_db, actor_to_db, check_account, check_envelope,
    envelope_kind, envelope_status, folder, purge_cutoff, purge_miss, recipient_kind,
    recipient_status, reflow_from_db, reflow_to_write, source_from_db, u32_from_db, u32_to_i32,
    u64_from_db, u64_to_db,
};
use crate::jobs::{self, LAST_LEASE_EXPIRED};
use crate::migrate::{self, Applied};
use crate::oauth::{
    check_new_signing_key, code_miss, failures_from_db, failures_to_db, hash32, refresh_miss,
    step_from_db, step_to_db, used_code_cutoff,
};
use crate::tabs::{
    anchor_from_json, anchor_to_json, check_pages, check_tab_row, fields_from_json, fields_to_json,
    pages_inserted, prep_error_from_db, props_from_json, props_to_json, rotation_from_db,
    same_pages,
};
use crate::time_text::{id, json, to_json};
use crate::{
    Account, AnchorSourceRow, AuditEventRow, AuthCode, AuthRequest, BlobMeta, Builtin, CodeUse,
    Consent, ConsoleGrant, CustomFieldRow, Derived, Detach, DisclosureRow, DocumentPrepRow,
    DocumentRow, Driver, EnvelopeFilter, EnvelopeKind, EnvelopePrepRow, EnvelopeRow, InsertPages,
    InstanceInfo, IntegrationKey, Job, JobStatus, KeyPurpose, LoginSession, Membership, Migration,
    NewJob, PageImageRow, PageRow, Placed, Purge, RecipientRow, RefreshToken, RefreshUse,
    RsaPublicKey, SchemaState, SenderFilter, SigningKey, SourceState, Store, StoreError, TabFilter,
    TabKind, TabOrigin, TabPosition, TabRow, TemplateRow, Tx, User, UserStatus, Viewer,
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
    Migration {
        version: 6,
        name: "pdf_server",
        sql: include_str!("../../migrations/postgres/0006_pdf_server.sql"),
    },
    Migration {
        version: 7,
        name: "tab_seq",
        sql: include_str!("../../migrations/postgres/0007_tab_seq.sql"),
    },
    Migration {
        version: 8,
        name: "signing",
        sql: include_str!("../../migrations/postgres/0008_signing.sql"),
    },
    Migration {
        version: 9,
        name: "seal_keys",
        sql: include_str!("../../migrations/postgres/0009_seal_keys.sql"),
    },
    Migration {
        version: 10,
        name: "completion",
        sql: include_str!("../../migrations/postgres/0010_completion.sql"),
    },
    Migration {
        version: 11,
        name: "workflow",
        sql: include_str!("../../migrations/postgres/0011_workflow.sql"),
    },
    Migration {
        version: 12,
        name: "document_access",
        sql: include_str!("../../migrations/postgres/0012_document_access.sql"),
    },
    Migration {
        version: 13,
        name: "restricted_delivery",
        sql: include_str!("../../migrations/postgres/0013_restricted_delivery.sql"),
    },
    Migration {
        version: 14,
        name: "workflow_step",
        sql: include_str!("../../migrations/postgres/0014_workflow_step.sql"),
    },
    Migration {
        version: 15,
        name: "workflow_due",
        sql: include_str!("../../migrations/postgres/0015_workflow_due.sql"),
    },
    Migration {
        version: 16,
        name: "notice",
        sql: include_str!("../../migrations/postgres/0016_notice.sql"),
    },
    Migration {
        version: 17,
        name: "hosted",
        sql: include_str!("../../migrations/postgres/0017_hosted.sql"),
    },
    Migration {
        version: 18,
        name: "bulk",
        sql: include_str!("../../migrations/postgres/0018_bulk.sql"),
    },
    Migration {
        version: 19,
        name: "account_settings",
        sql: include_str!("../../migrations/postgres/0019_account_settings.sql"),
    },
    Migration {
        version: 20,
        name: "console_login",
        sql: include_str!("../../migrations/postgres/0020_console_login.sql"),
    },
    Migration {
        version: 21,
        name: "console_access",
        sql: include_str!("../../migrations/postgres/0021_console_access.sql"),
    },
    Migration {
        version: 22,
        name: "console_revision",
        sql: include_str!("../../migrations/postgres/0022_console_revision.sql"),
    },
    Migration {
        version: 23,
        name: "console_receipt",
        sql: include_str!("../../migrations/postgres/0023_console_receipt.sql"),
    },
    Migration {
        version: 24,
        name: "console_upload",
        sql: include_str!("../../migrations/postgres/0024_console_upload.sql"),
    },
    Migration {
        version: 25,
        name: "console_visit",
        sql: include_str!("../../migrations/postgres/0025_console_visit.sql"),
    },
    Migration {
        version: 26,
        name: "console_exit",
        sql: include_str!("../../migrations/postgres/0026_console_exit.sql"),
    },
    Migration {
        version: 27,
        name: "templates",
        sql: include_str!("../../migrations/postgres/0027_templates.sql"),
    },
    Migration {
        version: 28,
        name: "rights",
        sql: include_str!("../../migrations/postgres/0028_rights.sql"),
    },
    Migration {
        version: 29,
        name: "identity",
        sql: include_str!("../../migrations/postgres/0029_identity.sql"),
    },
    Migration {
        version: 30,
        name: "reflow",
        sql: include_str!("../../migrations/postgres/0030_reflow.sql"),
    },
    Migration {
        version: 31,
        name: "brands_groups",
        sql: include_str!("../../migrations/postgres/0031_brands_groups.sql"),
    },
    Migration {
        version: 32,
        name: "sms",
        sql: include_str!("../../migrations/postgres/0032_sms.sql"),
    },
    Migration {
        version: 33,
        name: "hosted",
        sql: include_str!("../../migrations/postgres/0033_hosted.sql"),
    },
    Migration {
        version: 34,
        name: "shared_calls",
        sql: include_str!("../../migrations/postgres/0034_shared_calls.sql"),
    },
    Migration {
        version: 35,
        name: "members_only_keys",
        sql: include_str!("../../migrations/postgres/0035_members_only_keys.sql"),
    },
    Migration {
        version: 36,
        name: "group_brands",
        sql: include_str!("../../migrations/postgres/0036_group_brands.sql"),
    },
    Migration {
        version: 37,
        name: "text_reports",
        sql: include_str!("../../migrations/postgres/0037_text_reports.sql"),
    },
    Migration {
        version: 38,
        name: "operator",
        sql: include_str!("../../migrations/postgres/0038_operator.sql"),
    },
    Migration {
        version: 39,
        name: "console_access_at",
        sql: include_str!("../../migrations/postgres/0039_console_access_at.sql"),
    },
    Migration {
        version: 40,
        name: "reflow_v2",
        sql: include_str!("../../migrations/postgres/0040_reflow_v2.sql"),
    },
    Migration {
        version: 41,
        name: "account_provider",
        sql: include_str!("../../migrations/postgres/0041_account_provider.sql"),
    },
    Migration {
        version: 42,
        name: "whatsapp",
        sql: include_str!("../../migrations/postgres/0042_whatsapp.sql"),
    },
    Migration {
        version: 43,
        name: "trial_hold",
        sql: include_str!("../../migrations/postgres/0043_trial_hold.sql"),
    },
];

/// "SIGNXLIN": the advisory lock `migrate` holds, so two processes never
/// migrate the same database at once.
const MIGRATE_LOCK: i64 = 0x5349_474e_584c_494e;

/// Names the lock that a migration has for itself and that claims of jobs share, so that no
/// job goes to a worker while the schema gets too new for it. With the schema's name.
const SCHEMA_LOCK: &str = "signxline schema ";

/// "SIGNSEED": the advisory lock of a transaction that seeds.
const SEED_LOCK: i64 = 0x5349_474e_5345_4544;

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
        let mut applied = rows
            .iter()
            .map(|r| {
                Ok(Applied {
                    version: r.try_get("version")?,
                    name: r.try_get("name")?,
                    checksum: r.try_get("checksum")?,
                    oldest_server: None,
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        let exists: bool = sqlx::query_scalar("SELECT to_regclass('schema_support') IS NOT NULL")
            .fetch_one(&mut *conn)
            .await?;
        if exists {
            let support = sqlx::query_as("SELECT version, oldest_server FROM schema_support")
                .fetch_all(&mut *conn)
                .await?;
            migrate::with_support(&mut applied, &support);
        }
        Ok(applied)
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
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS schema_support (
                version BIGINT PRIMARY KEY,
                oldest_server BIGINT NOT NULL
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
            // Before any other lock. See `claim_jobs_shared`.
            sqlx::query(
                "SELECT pg_advisory_xact_lock(hashtextextended($1 || current_schema(), 0))",
            )
            .bind(SCHEMA_LOCK)
            .execute(&mut *tx)
            .await?;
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
            sqlx::query("INSERT INTO schema_support (version, oldest_server) VALUES ($1, $2)")
                .bind(m.version)
                .bind(m.oldest_server())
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
    async fn seal_authority(
        &self,
        id: signxline_core::SealAuthorityId,
    ) -> Result<Option<crate::SealAuthority>, StoreError> {
        let sql = format!(
            "SELECT {} FROM seal_authority WHERE id = $1",
            seal::AUTHORITY_COLUMNS
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id.to_string())
            .fetch_optional(&self.pool)
            .await?
            .as_ref()
            .map(seal::authority_row)
            .transpose()
    }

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
            locks: Default::default(),
            tx: self.pool.begin().await?,
        }))
    }

    async fn begin_read(&self) -> Result<Box<dyn Tx + '_>, StoreError> {
        Ok(Box::new(PgTx {
            locks: Default::default(),
            tx: self.pool.begin_with("BEGIN READ ONLY").await?,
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
        let mut tx = self.pool.begin().await?;
        // In a statement of its own: the next ones then see a migration that this waited for.
        sqlx::query(
            "SELECT pg_advisory_xact_lock_shared(hashtextextended($1 || current_schema(), 0))",
        )
        .bind(SCHEMA_LOCK)
        .execute(&mut *tx)
        .await?;
        let now = OffsetDateTime::now_utc();
        sqlx::query(
            "UPDATE job SET status = 'failed', locked_by = NULL, locked_until = NULL,
                last_error = $1
             WHERE status = 'running' AND locked_until < $2 AND attempts >= max_attempts
               AND NOT EXISTS (SELECT 1 FROM schema_support WHERE oldest_server > $3)",
        )
        .bind(LAST_LEASE_EXPIRED)
        .bind(now)
        .bind(migrate::latest(MIGRATIONS))
        .execute(&mut *tx)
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
                  AND NOT EXISTS (SELECT 1 FROM schema_support WHERE oldest_server > $7)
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
        .bind(migrate::latest(MIGRATIONS))
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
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
            "UPDATE job SET status = 'done', payload = CASE WHEN kind IN ('invite_user','signup_request','signup_mail') THEN '{}' ELSE payload END, locked_by = NULL, locked_until = NULL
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
            "UPDATE job SET status = $1, payload = CASE WHEN kind IN ('invite_user','signup_request','signup_mail') AND $1='failed' THEN '{}' ELSE payload END, run_at = coalesce($2, run_at), last_error = $3,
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

    async fn view_frame_ancestors(&self, token_hash: [u8; 32]) -> Result<Vec<String>, StoreError> {
        let stored: Option<String> =
            sqlx::query_scalar("SELECT frame_ancestors FROM recipient_view WHERE token_hash = $1")
                .bind(token_hash.to_vec())
                .fetch_optional(&self.pool)
                .await?;
        stored.map_or(Ok(Vec::new()), |s| json(&s))
    }

    async fn session_frame_ancestors(&self, session: Uuid) -> Result<Vec<String>, StoreError> {
        let stored: Option<String> = sqlx::query_scalar(
            "SELECT v.frame_ancestors
             FROM signing_session s JOIN recipient_view v ON v.token_hash = s.view_hash
             WHERE s.id = $1",
        )
        .bind(session.to_string())
        .fetch_optional(&self.pool)
        .await?;
        stored.map_or(Ok(Vec::new()), |s| json(&s))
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
    locks: crate::rights::Locks,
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
        status: crate::MemberStatus::parse(&r.try_get::<String, _>("status")?)?,
        profile: crate::Profile::read(
            r.try_get("profile_id")?,
            r.try_get("builtin")?,
            r.try_get::<Json<_>, _>("settings")?.0,
        )?,
        added_at: r.try_get("added_at")?,
        closed_at: r.try_get("closed_at")?,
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
    "id, account_id, name, redirect_uris, allowed_scopes, created_at, disabled, members_only";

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

const VISIT_COLUMNS: &str =
    "id, secret_hash, issuer_id, client_id, account_id, kind, target_id, settings, return_url,
     start_step, current_step, started_at, last_active_at";

fn console_visit_row(r: &PgRow) -> Result<crate::ConsoleVisit, StoreError> {
    Ok(crate::ConsoleVisit {
        id: id(&r.try_get::<String, _>("id")?)?,
        secret_hash: hash32(r.try_get("secret_hash")?)?,
        issuer: id(&r.try_get::<String, _>("issuer_id")?)?,
        client: id(&r.try_get::<String, _>("client_id")?)?,
        account: id(&r.try_get::<String, _>("account_id")?)?,
        kind: r.try_get("kind")?,
        target: r
            .try_get::<Option<String>, _>("target_id")?
            .map(|s| id(&s))
            .transpose()?,
        settings: r.try_get("settings")?,
        return_url: r.try_get("return_url")?,
        start_step: r.try_get("start_step")?,
        current_step: r.try_get("current_step")?,
        started_at: r.try_get("started_at")?,
        last_active_at: r.try_get("last_active_at")?,
    })
}

fn integration_key_row(r: &PgRow) -> Result<IntegrationKey, StoreError> {
    Ok(IntegrationKey {
        id: id(&r.try_get::<String, _>("id")?)?,
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        name: r.try_get("name")?,
        redirect_uris: r.try_get::<Json<_>, _>("redirect_uris")?.0,
        allowed_scopes: r.try_get::<Json<_>, _>("allowed_scopes")?.0,
        created_at: r.try_get("created_at")?,
        disabled: r.try_get("disabled")?,
        members_only: r.try_get("members_only")?,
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
     expires_at, force_login_at";

const AUTH_CODE_COLUMNS: &str =
    "code_hash, integration_key_id, user_id, redirect_uri, scopes, code_challenge,
     refresh_family_id, expires_at";

const REFRESH_TOKEN_COLUMNS: &str =
    "token_hash, family_id, integration_key_id, user_id, scopes, expires_at";

const LOGIN_SESSION_COLUMNS: &str =
    "session_hash, user_id, created_at, expires_at, totp_passed, totp_failures";

fn auth_request_row(r: &PgRow) -> Result<AuthRequest, StoreError> {
    Ok(AuthRequest {
        force_login_at: r.try_get("force_login_at")?,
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
     purge_state, transform_pdf_fields, kind, brand_id, brand_lock";

const DOCUMENT_COLUMNS: &str = "d.envelope_id, d.document_id, d.doc_order, d.name,
     d.file_extension, d.blob_id, d.size, d.sha256, d.source_blob_id, d.source_extension,
     d.reflow_kind, d.reflow_max_screen_width, d.reflow_toggle, d.reflow_header_label,
     d.reflow_remove_empty_tags";

const RECIPIENT_COLUMNS: &str = "r.envelope_id, r.recipient_id, r.recipient_id_guid, r.kind,
     r.routing_order, r.name, r.email, r.client_user_id, r.access_code_hash, r.note,
     r.email_subject, r.email_body, r.status, r.sent_at, r.delivered_at, r.completed_at,
     r.declined_at, r.auth_version, r.link_version, r.delivery_ip, r.signing_ip, r.user_agent,
     r.disclosure, r.decline_reason, r.signed_hash, r.host_user_id, r.host_name, r.host_email, r.role_name, r.template_required,
     r.handed_at, r.guest_confirmed_at, r.signing_group_id, r.signing_group_name, r.hold, r.holder_id,
     COALESCE((SELECT m.details->>'name' FROM signing_group_member m WHERE m.id = r.holder_id AND r.status IN ('sent','delivered')), r.holder_name) AS holder_name, r.holder_email, r.hold_active, r.signing_group_users, r.phone, r.additional_phone, r.phone_check, r.access_result, r.phone_result, r.final_proof,
     CASE WHEN EXISTS (SELECT 1 FROM text_opt_out o WHERE o.envelope_id=r.envelope_id
                       AND o.number=COALESCE(r.primary_number, r.additional_phone::jsonb ->> 'e164')) THEN 'optedout'
     WHEN e.text_count >= 50 THEN 'limitreached' END AS text_status";

/// In [`Tx::update_recipient`]: the stored recipient has the new address and
/// client user ID, so a link stays good.
const SAME_WAY_IN: &str =
    "primary_number IS NOT DISTINCT FROM $36 AND (primary_number IS NOT NULL OR COALESCE(host_email, email) = COALESCE($29, $9)) AND client_user_id IS NOT DISTINCT FROM $10 AND signing_group_id IS NOT DISTINCT FROM $32
     AND host_user_id IS NOT DISTINCT FROM $27 AND host_name IS NOT DISTINCT FROM $28
     AND host_email IS NOT DISTINCT FROM $29";

/// There too: a session or a view stays good.
const SAME_AUTH: &str = "name = $8 AND primary_number IS NOT DISTINCT FROM $36 AND (primary_number IS NOT NULL OR email = $9) AND check_key IS NOT DISTINCT FROM $39 AND client_user_id IS NOT DISTINCT FROM $10 AND signing_group_id IS NOT DISTINCT FROM $32
     AND access_code_hash IS NOT DISTINCT FROM $11
     AND host_user_id IS NOT DISTINCT FROM $27 AND host_name IS NOT DISTINCT FROM $28
     AND host_email IS NOT DISTINCT FROM $29";

const CUSTOM_FIELD_COLUMNS: &str =
    "c.envelope_id, c.field_id, c.kind, c.name, c.value, c.show, c.required, c.list_items";

const AUDIT_COLUMNS: &str = "a.account_id, a.envelope_id, a.seq, a.at, a.actor_kind,
     a.actor_user_id, a.actor_name, a.action, a.details, a.client_ip, a.envelope_status,
     a.prev_hash, a.hash";

const BLOB_COLUMNS: &str = "b.id, b.account_id, b.sha256, b.size, b.content_type,
     b.wrapped_dek, b.storage_key, b.created_at";

/// The envelope `e` is the account's and visible to the viewer: its sender,
/// or an admin, and of the kind asked for. Its parameters are always `$1`
/// to `$5`, bound first by [`visible_query`]; a statement's own parameters
/// start at `$6`.
const VISIBLE: &str =
    "e.account_id = $1 AND e.id = $2 AND ($3 OR e.sender_user_id = $4) AND e.kind = $5";

type PgQuery<'q> = sqlx::query::Query<'q, Postgres, <Postgres as sqlx::Database>::Arguments>;

/// `sql`, with the parameters of [`VISIBLE`] bound.
fn visible_query(
    sql: String,
    account: AccountId,
    envelope: EnvelopeId,
    viewer: &Viewer,
    kind: EnvelopeKind,
) -> PgQuery<'static> {
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(account.to_string())
        .bind(envelope.to_string())
        .bind(viewer.is_admin())
        .bind(viewer.owner.to_string())
        .bind(kind.as_str())
}

fn order_from_db(n: Option<i32>) -> Result<Option<u32>, StoreError> {
    n.map(|n| u32_from_db(i64::from(n))).transpose()
}

fn envelope_row(r: &PgRow) -> Result<EnvelopeRow, StoreError> {
    Ok(EnvelopeRow {
        brand: crate::brands::parse(r.try_get("brand_id")?)?,
        brand_locked: r.try_get("brand_lock")?,
        id: id(&r.try_get::<String, _>("id")?)?,
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        sender_user_id: id(&r.try_get::<String, _>("sender_user_id")?)?,
        status: envelope_status(&r.try_get::<String, _>("status")?)?,
        kind: envelope_kind(&r.try_get::<String, _>("kind")?)?,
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
        reflow: reflow_settings(r)?.map(|settings| crate::DocumentReflow {
            settings,
            document: None,
        }),
    })
}

/// The reflow settings of a row with [`DOCUMENT_COLUMNS`].
fn reflow_settings(r: &PgRow) -> Result<Option<crate::ReflowSettings>, StoreError> {
    reflow_from_db(
        r.try_get("reflow_kind")?,
        r.try_get::<Option<i32>, _>("reflow_max_screen_width")?
            .map(i64::from),
        r.try_get("reflow_toggle")?,
        r.try_get("reflow_header_label")?,
        r.try_get("reflow_remove_empty_tags")?,
    )
}

/// A document's six reflow column values, in their order, or six NULLs.
type ReflowBinds = (
    Option<&'static str>,
    Option<Vec<u8>>,
    Option<i32>,
    Option<bool>,
    Option<String>,
    Option<String>,
);

fn reflow_binds(reflow: Option<(&crate::ReflowSettings, &[u8])>) -> ReflowBinds {
    match reflow {
        None => (None, None, None, None, None, None),
        Some((s, doc)) => (
            Some(s.kind.as_str()),
            Some(doc.to_vec()),
            s.max_screen_width.map(i32::from),
            s.toggle,
            s.header_label.clone(),
            s.remove_empty_tags.clone(),
        ),
    }
}

fn recipient_row(r: &PgRow) -> Result<RecipientRow, StoreError> {
    Ok(RecipientRow {
        access_result: r
            .try_get::<Option<String>, _>("access_result")?
            .as_deref()
            .map(json)
            .transpose()?,
        phone_result: r
            .try_get::<Option<String>, _>("phone_result")?
            .as_deref()
            .map(json)
            .transpose()?,
        final_proof: r
            .try_get::<Option<String>, _>("final_proof")?
            .as_deref()
            .map(json)
            .transpose()?,

        delivery: if r.try_get::<Option<String>, _>("phone")?.is_some() {
            crate::Delivery::Sms
        } else {
            crate::Delivery::Email
        },
        phone: r
            .try_get::<Option<String>, _>("phone")?
            .as_deref()
            .map(|s| {
                let mut phone: crate::Phone = json(s)?;
                phone.status = r.try_get("text_status")?;
                Ok::<_, StoreError>(phone)
            })
            .transpose()?,
        also: r
            .try_get::<Option<String>, _>("additional_phone")?
            .as_deref()
            .map(|s| {
                let mut phone: crate::Phone = json(s)?;
                phone.status = r.try_get("text_status")?;
                Ok::<_, StoreError>(phone)
            })
            .transpose()?,
        check: r
            .try_get::<Option<String>, _>("phone_check")?
            .as_deref()
            .map(json)
            .transpose()?,
        group: match r.try_get::<Option<i64>, _>("signing_group_id")? {
            Some(group) => Some(crate::GroupPlace {
                id: crate::SigningGroupId(group),
                name: r.try_get("signing_group_name")?,
                hold: u32_from_db(r.try_get("hold")?)?,
                holder: match r.try_get::<Option<String>, _>("holder_id")? {
                    Some(key) => Some(crate::Member {
                        id: crate::MemberId(id(&key)?),
                        name: r.try_get("holder_name")?,
                        email: r.try_get("holder_email")?,
                    }),
                    None => None,
                },
                active: r.try_get("hold_active")?,
                members: r
                    .try_get::<Option<sqlx::types::Json<Vec<crate::Member>>>, _>(
                        "signing_group_users",
                    )?
                    .map(|m| m.0),
            }),
            None => None,
        },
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
        role_name: r.try_get("role_name")?,
        template_required: r.try_get("template_required")?,
        email_body: r.try_get("email_body")?,
        status: recipient_status(&r.try_get::<String, _>("status")?)?,
        sent_at: r.try_get("sent_at")?,
        delivered_at: r.try_get("delivered_at")?,
        completed_at: r.try_get("completed_at")?,
        declined_at: r.try_get("declined_at")?,
        auth_version: u32_from_db(i64::from(r.try_get::<i32, _>("auth_version")?))?,
        link_version: u32_from_db(i64::from(r.try_get::<i32, _>("link_version")?))?,
        delivery_ip: r.try_get("delivery_ip")?,
        signing_ip: r.try_get("signing_ip")?,
        user_agent: r.try_get("user_agent")?,
        disclosure: r
            .try_get::<Option<String>, _>("disclosure")?
            .map(|d| json(&d))
            .transpose()?,
        decline_reason: r.try_get("decline_reason")?,
        signed_hash: r
            .try_get::<Option<Vec<u8>>, _>("signed_hash")?
            .map(hash32)
            .transpose()?,
        host: r
            .try_get::<Option<String>, _>("host_user_id")?
            .map(|user| {
                Ok::<_, StoreError>(crate::Host {
                    user: id(&user)?,
                    name: r.try_get("host_name")?,
                    email: r.try_get("host_email")?,
                    handed_at: r.try_get("handed_at")?,
                    confirmed_at: r.try_get("guest_confirmed_at")?,
                })
            })
            .transpose()?,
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

fn template_row(r: &PgRow) -> Result<TemplateRow, StoreError> {
    Ok(TemplateRow {
        envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
        name: r.try_get("name")?,
        description: r.try_get("description")?,
        changed_by: id(&r.try_get::<String, _>("changed_by")?)?,
        changed_at: r.try_get("changed_at")?,
        last_used_at: r.try_get("last_used_at")?,
    })
}

fn audit_row(r: &PgRow) -> Result<AuditEventRow, StoreError> {
    Ok(AuditEventRow {
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        record: AuditRecord {
            envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
            seq: u64_from_db(r.try_get("seq")?)?,
            at: r.try_get("at")?,
            actor: actor_from_db(
                r.try_get("actor_kind")?,
                r.try_get("actor_user_id")?,
                r.try_get("actor_name")?,
            )?,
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
    kind: EnvelopeKind,
) -> Result<Option<BlobMeta>, StoreError> {
    visible_query(
        format!(
            "SELECT {BLOB_COLUMNS}
             FROM document d
             JOIN envelope e ON e.id = d.envelope_id
             JOIN blob b ON b.id = d.blob_id AND b.account_id = e.account_id
             WHERE {VISIBLE} AND d.document_id = $6
             FOR UPDATE OF d"
        ),
        account,
        envelope,
        viewer,
        kind,
    )
    .bind(u32_to_i32(document_id)?)
    .fetch_optional(&mut *conn)
    .await?
    .as_ref()
    .map(blob_row)
    .transpose()
}

/// The `blob` row of the document's source, if it has one. The caller holds
/// the document's lock ([`document_blob`]).
async fn document_source_blob(
    conn: &mut PgConnection,
    account: AccountId,
    viewer: &Viewer,
    envelope: EnvelopeId,
    document_id: u32,
    kind: EnvelopeKind,
) -> Result<Option<BlobMeta>, StoreError> {
    visible_query(
        format!(
            "SELECT {BLOB_COLUMNS}
             FROM document d
             JOIN envelope e ON e.id = d.envelope_id
             JOIN blob b ON b.id = d.source_blob_id AND b.account_id = e.account_id
             WHERE {VISIBLE} AND d.document_id = $6"
        ),
        account,
        envelope,
        viewer,
        kind,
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
        .push_bind(viewer.is_admin())
        .push(" OR sender_user_id = ")
        .push_bind(viewer.owner.to_string())
        .push(") AND kind = ")
        .push_bind(f.kind.as_str());
    if let Some(from) = f.from {
        q.push(" AND ")
            .push(f.list_time())
            .push(" >= ")
            .push_bind(from);
    }
    if let Some(to) = f.to {
        q.push(" AND ")
            .push(f.list_time())
            .push(" < ")
            .push_bind(to);
    }
    if let Some(statuses) = &f.statuses {
        push_in(q, "status", statuses.iter().map(|s| s.as_str().to_owned()));
    }
    if let Some(ids) = &f.ids {
        push_in(q, "id", ids.iter().map(|e| e.to_string()));
    }
    for sender in &f.senders {
        match sender {
            SenderFilter::User(id) => {
                q.push(" AND sender_user_id = ").push_bind(id.to_string());
            }
            SenderFilter::Named { email, name } => {
                q.push(
                    // ASCII letters only, as on SQLite.
                    r#" AND sender_user_id IN (SELECT u.id FROM app_user u WHERE lower(u.email COLLATE "C") = "#,
                )
                .push_bind(email.to_ascii_lowercase())
                .push(" AND u.name = ")
                .push_bind(name.clone())
                .push(")");
            }
        }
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

/// Appends the `FROM` and `WHERE` of `list_templates`: the account, the viewer
/// (its sender, or an admin), the kind, the folder and the name searched,
/// every value a bound parameter. `lower` changes ASCII letters only on both
/// databases (PostgreSQL under the "C" collation).
fn push_template_where(
    q: &mut QueryBuilder<Postgres>,
    account: AccountId,
    viewer: &Viewer,
    f: &crate::TemplateFilter,
) {
    q.push(" FROM envelope e JOIN template t ON t.envelope_id = e.id WHERE e.account_id = ")
        .push_bind(account.to_string())
        .push(" AND (")
        .push_bind(viewer.is_admin())
        .push(" OR e.sender_user_id = ")
        .push_bind(viewer.owner.to_string())
        .push(") AND e.kind = ")
        .push_bind(EnvelopeKind::Template.as_str())
        .push(if f.recycle_bin {
            " AND e.folder = "
        } else {
            " AND e.folder <> "
        })
        .push_bind(Folder::RecycleBin.as_str());
    if let Some(search) = &f.search {
        q.push(" AND strpos(lower(t.name COLLATE \"C\"), lower(CAST(")
            .push_bind(search.clone())
            .push(" AS text) COLLATE \"C\")) > 0");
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

// ------------------------------------------------- preparation, pages, tabs

const DOCUMENT_PREP_COLUMNS: &str = "d.document_id, d.transform_pdf_fields,
     d.assign_tabs_to_recipient_id, d.working_blob_id, d.prepared_build, d.omitted_files, d.page_count";

const PAGE_COLUMNS: &str = "p.document_id, p.page, p.page_id, p.width, p.height, p.rotation";

const TAB_COLUMNS: &str = "t.envelope_id, t.tab_id, t.recipient_id, t.tab_type, t.parent_tab_id,
     t.origin, t.anchor_source_id, t.transform_document_id, t.document_id, t.page, t.x, t.y,
     t.width, t.height, t.label, t.value, t.original_value, t.locked, t.required, t.tab_order,
     t.props, t.seq";

const SOURCE_COLUMNS: &str = "s.envelope_id, s.source_id, s.recipient_id, s.group_tab_id,
     s.tab_type, s.anchor, s.fields, s.state";

const IMAGE_COLUMNS: &str = "i.envelope_id, i.document_id, i.rendered_blob_id, i.page, i.width,
     i.height, i.blob_id";

/// Sets the source `source` of the envelope `deleted` once no tab placed
/// from it is left (spec §6.6). A detached tab is `fixed` and does not
/// count.
async fn delete_unplaced_source(
    conn: &mut PgConnection,
    envelope: EnvelopeId,
    source: &str,
) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE tab_anchor SET state = 'deleted'
         WHERE envelope_id = $1 AND source_id = $2 AND state <> 'deleted'
           AND NOT EXISTS (SELECT 1 FROM tab t
                           WHERE t.envelope_id = tab_anchor.envelope_id
                             AND t.origin = 'anchor'
                             AND t.anchor_source_id = tab_anchor.source_id)",
    )
    .bind(envelope.to_string())
    .bind(source)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Deletes the radio group `group` of the envelope once it has no radio
/// and no source of it is `pending` or `placed` (spec §5.7). Only a row of
/// the radio group type: never a tab of another type.
async fn delete_empty_group(
    conn: &mut PgConnection,
    envelope: EnvelopeId,
    group: String,
) -> Result<(), StoreError> {
    sqlx::query(
        "DELETE FROM tab
         WHERE envelope_id = $1 AND tab_id = $2 AND tab_type = $3
           AND NOT EXISTS (SELECT 1 FROM tab r WHERE r.parent_tab_id = tab.tab_id)
           AND NOT EXISTS (SELECT 1 FROM tab_anchor s
                           WHERE s.group_tab_id = tab.tab_id
                             AND s.state IN ('pending', 'placed'))",
    )
    .bind(envelope.to_string())
    .bind(group)
    .bind(TabType::RadioGroup.type_name())
    .execute(&mut *conn)
    .await?;
    Ok(())
}

fn int_u32(r: &PgRow, column: &str) -> Result<u32, StoreError> {
    u32_from_db(i64::from(r.try_get::<i32, _>(column)?))
}

fn opt_u32(r: &PgRow, column: &str) -> Result<Option<u32>, StoreError> {
    order_from_db(r.try_get(column)?)
}

fn opt_i32(n: Option<u32>) -> Result<Option<i32>, StoreError> {
    n.map(u32_to_i32).transpose()
}

fn opt_id<T: FromStr>(r: &PgRow, column: &str) -> Result<Option<T>, StoreError> {
    r.try_get::<Option<String>, _>(column)?
        .as_deref()
        .map(id)
        .transpose()
}

fn json_of(r: &PgRow, column: &str) -> Result<serde_json::Value, StoreError> {
    Ok(r.try_get::<Json<serde_json::Value>, _>(column)?.0)
}

fn envelope_prep_row(r: &PgRow) -> Result<EnvelopePrepRow, StoreError> {
    Ok(EnvelopePrepRow {
        envelope_id_stamping: r.try_get("envelope_id_stamping")?,
        preparation_error: prep_error_from_db(
            r.try_get("preparation_error_code")?,
            opt_u32(r, "preparation_error_document_id")?,
        )?,
        completion_budget: r.try_get("completion_budget")?,
        preparation_blocked: r.try_get("preparation_blocked")?,
    })
}

fn document_prep_row(r: &PgRow) -> Result<DocumentPrepRow, StoreError> {
    Ok(DocumentPrepRow {
        document_id: int_u32(r, "document_id")?,
        transform_pdf_fields: r.try_get("transform_pdf_fields")?,
        assign_tabs_to_recipient_id: opt_u32(r, "assign_tabs_to_recipient_id")?,
        working_blob_id: opt_id(r, "working_blob_id")?,
        omitted_files: r
            .try_get::<Option<i32>, _>("omitted_files")?
            .map(|v| v as u32),
        prepared_build: r.try_get("prepared_build")?,
        page_count: opt_u32(r, "page_count")?,
    })
}

fn page_row(r: &PgRow) -> Result<PageRow, StoreError> {
    Ok(PageRow {
        document_id: int_u32(r, "document_id")?,
        page: int_u32(r, "page")?,
        page_id: id(&r.try_get::<String, _>("page_id")?)?,
        width: r.try_get("width")?,
        height: r.try_get("height")?,
        rotation: rotation_from_db(i64::from(r.try_get::<i32, _>("rotation")?))?,
    })
}

fn tab_row(r: &PgRow) -> Result<TabRow, StoreError> {
    Ok(TabRow {
        envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
        tab_id: id(&r.try_get::<String, _>("tab_id")?)?,
        recipient_id: int_u32(r, "recipient_id")?,
        tab_type: TabKind::parse(&r.try_get::<String, _>("tab_type")?)?,
        parent_tab_id: opt_id(r, "parent_tab_id")?,
        origin: TabOrigin::from_db(
            &r.try_get::<String, _>("origin")?,
            opt_id(r, "anchor_source_id")?,
            opt_u32(r, "transform_document_id")?,
        )?,
        document_id: opt_u32(r, "document_id")?,
        position: TabPosition::from_db(
            opt_u32(r, "page")?,
            r.try_get("x")?,
            r.try_get("y")?,
            opt_u32(r, "width")?,
            opt_u32(r, "height")?,
        )?,
        label: r.try_get("label")?,
        value: r.try_get("value")?,
        original_value: r.try_get("original_value")?,
        locked: r.try_get("locked")?,
        required: r.try_get("required")?,
        tab_order: opt_u32(r, "tab_order")?,
        props: props_from_json(&json_of(r, "props")?)?,
        seq: u64_from_db(r.try_get("seq")?)?,
    })
}

fn source_row(r: &PgRow) -> Result<AnchorSourceRow, StoreError> {
    Ok(AnchorSourceRow {
        envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
        source_id: id(&r.try_get::<String, _>("source_id")?)?,
        recipient_id: int_u32(r, "recipient_id")?,
        group_tab_id: opt_id(r, "group_tab_id")?,
        tab_type: TabKind::parse(&r.try_get::<String, _>("tab_type")?)?,
        anchor: anchor_from_json(&json_of(r, "anchor")?)?,
        fields: fields_from_json(&json_of(r, "fields")?)?,
        state: SourceState::parse(&r.try_get::<String, _>("state")?)?,
    })
}

fn image_row(r: &PgRow) -> Result<PageImageRow, StoreError> {
    Ok(PageImageRow {
        envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
        document_id: int_u32(r, "document_id")?,
        rendered_blob_id: id(&r.try_get::<String, _>("rendered_blob_id")?)?,
        page: int_u32(r, "page")?,
        width: int_u32(r, "width")?,
        height: int_u32(r, "height")?,
        blob_id: id(&r.try_get::<String, _>("blob_id")?)?,
    })
}

/// Whether the document exists in the visible envelope. With `lock`, its
/// row is locked (`FOR UPDATE`) until the transaction ends.
async fn document_visible(
    conn: &mut PgConnection,
    account: AccountId,
    viewer: &Viewer,
    envelope: EnvelopeId,
    document_id: u32,
    lock: bool,
    kind: EnvelopeKind,
) -> Result<bool, StoreError> {
    let lock = if lock { "FOR UPDATE OF d" } else { "" };
    Ok(visible_query(
        format!(
            "SELECT 1 FROM document d JOIN envelope e ON e.id = d.envelope_id
             WHERE {VISIBLE} AND d.document_id = $6
             {lock}"
        ),
        account,
        envelope,
        viewer,
        kind,
    )
    .bind(u32_to_i32(document_id)?)
    .fetch_optional(&mut *conn)
    .await?
    .is_some())
}

/// The columns of `pages` as arrays, for `unnest`.
type PageArrays = (Vec<i32>, Vec<String>, Vec<f64>, Vec<f64>, Vec<i32>);

fn page_arrays(pages: &[PageRow]) -> Result<PageArrays, StoreError> {
    let mut a: PageArrays = Default::default();
    for p in pages {
        a.0.push(u32_to_i32(p.page)?);
        a.1.push(p.page_id.to_string());
        a.2.push(p.width);
        a.3.push(p.height);
        a.4.push(i32::from(p.rotation));
    }
    Ok(a)
}

/// The meta of each `blob` row the query `sql` selects (its two
/// parameters: the account and the envelope).
async fn blob_metas(
    conn: &mut PgConnection,
    sql: String,
    account: AccountId,
    envelope: EnvelopeId,
) -> Result<Vec<BlobMeta>, StoreError> {
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(account.to_string())
        .bind(envelope.to_string())
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .map(blob_row)
        .collect()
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

crate::profiles::profile_tx!(PgTx);
#[async_trait]
impl RightsTx for PgTx {
    fn check_lock(&self, lock: &crate::RightsLock) -> Result<(), StoreError> {
        self.locks.check(lock)
    }
    async fn share_rights(&mut self, account: AccountId) -> Result<crate::RightsLock, StoreError> {
        let lock = self.locks.take(account, false)?;
        sqlx::query("SELECT account_id FROM account_rights WHERE account_id=$1 FOR SHARE")
            .bind(account.to_string())
            .fetch_one(&mut *self.tx)
            .await?;
        Ok(lock)
    }
    async fn change_rights(&mut self, account: AccountId) -> Result<crate::RightsLock, StoreError> {
        let lock = self.locks.take(account, true)?;
        sqlx::query("SELECT account_id FROM account_rights WHERE account_id=$1 FOR UPDATE")
            .bind(account.to_string())
            .fetch_one(&mut *self.tx)
            .await?;
        Ok(lock)
    }
    async fn read_rights(
        &mut self,
        account: AccountId,
        actor: UserId,
    ) -> Result<Option<signxline_core::rights::Rights>, StoreError> {
        Ok(self.member_rights(account, actor).await?.map(|(r, _)| r))
    }
    async fn member_rights(
        &mut self,
        account: AccountId,
        actor: UserId,
    ) -> Result<
        Option<(
            signxline_core::rights::Rights,
            Option<crate::SuspensionLevel>,
        )>,
        StoreError,
    > {
        use signxline_core::rights::Rights;
        let rows = sqlx::query(crate::rights::PROFILE_SETTINGS)
            .bind(account.to_string())
            .bind(actor.to_string())
            .fetch_all(&mut *self.tx)
            .await?;
        if rows.is_empty() {
            return Ok(None);
        }
        let suspension = rows[0]
            .try_get::<Option<String>, _>("suspension")?
            .as_deref()
            .map(crate::SuspensionLevel::read)
            .transpose()?;
        let mut rights = Rights::default();
        for r in rows {
            let settings = r.try_get::<Json<_>, _>("settings")?.0;
            rights = rights.union(Rights::of(&settings));
        }
        Ok(Some((rights, suspension)))
    }
    async fn create_account_rights(&mut self, account: AccountId) -> Result<(), StoreError> {
        let account = account.to_string();
        let inserted = sqlx::query(
            "INSERT INTO account_rights (account_id) VALUES ($1) ON CONFLICT DO NOTHING",
        )
        .bind(&account)
        .execute(&mut *self.tx)
        .await?;
        if inserted.rows_affected() == 0 {
            return Ok(());
        }
        for (builtin, name) in [
            (Builtin::Admin, "DS Admin"),
            (Builtin::Sender, "DS Sender"),
            (Builtin::Viewer, "DS Viewer"),
        ] {
            let settings = signxline_core::rights::ProfileSettings::builtin(builtin);
            sqlx::query(
                "INSERT INTO permission_profile (account_id, name, builtin, settings)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(&account)
            .bind(name)
            .bind(builtin.as_str())
            .bind(Json(settings))
            .execute(&mut *self.tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO user_group (account_id, name, builtin, profile_id)
             VALUES ($1, 'Everyone', 'everyone', NULL),
                    ($1, 'Administrators', 'administrators',
                     (SELECT id FROM permission_profile WHERE account_id = $1 AND builtin = 'admin'))",
        )
        .bind(&account).execute(&mut *self.tx).await?;
        Ok(())
    }

    async fn memberships_any_status(
        &mut self,
        user: UserId,
    ) -> Result<Vec<Membership>, StoreError> {
        sqlx::query("SELECT * FROM member_profile WHERE user_id = $1")
            .bind(user.to_string())
            .fetch_all(&mut *self.tx)
            .await?
            .iter()
            .map(membership_row)
            .collect()
    }

    async fn account_memberships_any_status(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<Membership>, StoreError> {
        sqlx::query("SELECT * FROM member_profile WHERE account_id = $1")
            .bind(account.to_string())
            .fetch_all(&mut *self.tx)
            .await?
            .iter()
            .map(membership_row)
            .collect()
    }
}

#[async_trait]
impl Tx for PgTx {
    async fn lock_seed(&mut self) -> Result<(), StoreError> {
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(SEED_LOCK)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }
    async fn lock_seed_user(&mut self, id: UserId) -> Result<(), StoreError> {
        sqlx::query("SELECT id FROM app_user WHERE id = $1 FOR UPDATE")
            .bind(id.to_string())
            .fetch_optional(&mut *self.tx)
            .await?;
        Ok(())
    }
    async fn insert_account(&mut self, a: &Account) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "INSERT INTO account (id, name, wrapped_key, settings, created_at)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(a.id.to_string())
        .bind(&a.name)
        .bind(Json(&a.wrapped_key))
        .bind(Json(&a.settings))
        .bind(a.created_at)
        .execute(&mut *self.tx)
        .await?;
        if result.rows_affected() == 0 {
            return Ok(false);
        }
        self.create_account_rights(a.id).await?;
        Ok(true)
    }

    async fn upsert_account(&mut self, a: &Account) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO account (id, name, wrapped_key, settings, created_at)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (id) DO UPDATE SET
                name = excluded.name, wrapped_key = excluded.wrapped_key",
        )
        .bind(a.id.to_string())
        .bind(&a.name)
        .bind(Json(&a.wrapped_key))
        .bind(Json(&a.settings))
        .bind(a.created_at)
        .execute(&mut *self.tx)
        .await?;
        self.create_account_rights(a.id).await?;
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
        let (builtin, id) = m.profile.key();
        sqlx::query(
            "INSERT INTO membership (user_id, account_id, is_default, status, added_at, closed_at, profile_id)
             VALUES ($1, $2, $3, $4, $5, $6,
                 (SELECT id FROM permission_profile WHERE account_id = $2 AND (builtin = $7 OR (builtin IS NULL AND id = $8))))
             ON CONFLICT (user_id, account_id) DO UPDATE SET
                 is_default = excluded.is_default, status = excluded.status, profile_id = excluded.profile_id,
                 added_at = excluded.added_at, closed_at = excluded.closed_at",
        )
        .bind(m.user_id.to_string())
        .bind(m.account_id.to_string())
        .bind(m.is_default)
        .bind(m.status.as_str())
        .bind(m.added_at).bind(m.closed_at)
        .bind(builtin)
        .bind(id)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn named_memberships(
        &mut self,
        user: UserId,
    ) -> Result<Vec<(Membership, String)>, StoreError> {
        sqlx::query(
            "SELECT m.*, a.name
             FROM member_profile m JOIN account a ON a.id = m.account_id AND m.status = 'active'
             WHERE m.user_id = $1
             ORDER BY m.is_default DESC, a.name COLLATE \"C\", a.id",
        )
        .bind(user.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(|r| Ok((membership_row(r)?, r.try_get("name")?)))
        .collect()
    }

    async fn membership_accounts_any_status(
        &mut self,
        user: UserId,
    ) -> Result<Vec<AccountId>, StoreError> {
        let rows: Vec<String> =
            sqlx::query_scalar("SELECT account_id FROM membership WHERE user_id=$1")
                .bind(user.to_string())
                .fetch_all(&mut *self.tx)
                .await?;
        rows.iter().map(|s| crate::time_text::id(s)).collect()
    }

    async fn set_membership_default(
        &mut self,
        user: UserId,
        account: AccountId,
        value: bool,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE membership SET is_default=$3 WHERE user_id=$1 AND account_id=$2")
            .bind(user.to_string())
            .bind(account.to_string())
            .bind(value)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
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
                                          created_at, disabled, members_only)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(k.id.to_string())
        .bind(k.account_id.to_string())
        .bind(&k.name)
        .bind(Json(&k.redirect_uris))
        .bind(Json(&k.allowed_scopes))
        .bind(k.created_at)
        .bind(k.disabled)
        .bind(k.members_only)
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

    async fn public_integration_keys(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<IntegrationKey>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {INTEGRATION_KEY_COLUMNS} FROM integration_key k
             WHERE account_id = $1 AND disabled = FALSE AND NOT EXISTS
                 (SELECT 1 FROM integration_key_secret s WHERE s.integration_key_id = k.id)
             ORDER BY created_at, id"
        )))
        .bind(account.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(integration_key_row)
        .collect()
    }

    async fn account_integration_keys(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<IntegrationKey>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {INTEGRATION_KEY_COLUMNS} FROM integration_key
             WHERE account_id = $1 ORDER BY created_at, id"
        )))
        .bind(account.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(integration_key_row)
        .collect()
    }

    async fn hold_integration_key(
        &mut self,
        key: IntegrationKeyId,
    ) -> Result<Option<IntegrationKey>, StoreError> {
        sqlx::query("SELECT 1 FROM integration_key WHERE id = $1 FOR SHARE")
            .bind(key.to_string())
            .execute(&mut *self.tx)
            .await?;
        self.get_integration_key(key).await
    }

    async fn set_integration_key_disabled(
        &mut self,
        key: IntegrationKeyId,
        disabled: bool,
    ) -> Result<bool, StoreError> {
        let done = sqlx::query("UPDATE integration_key SET disabled = $1 WHERE id = $2")
            .bind(disabled)
            .bind(key.to_string())
            .execute(&mut *self.tx)
            .await?;
        if disabled {
            for table in ["console_ticket", "console_visit"] {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DELETE FROM {table} WHERE client_id = $1"
                )))
                .bind(key.to_string())
                .execute(&mut *self.tx)
                .await?;
            }
        }
        Ok(done.rows_affected() == 1)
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

    async fn client_secrets(
        &mut self,
        key: IntegrationKeyId,
    ) -> Result<Vec<(Uuid, OffsetDateTime)>, StoreError> {
        sqlx::query(
            "SELECT id, created_at FROM integration_key_secret
             WHERE integration_key_id = $1
             ORDER BY created_at, id",
        )
        .bind(key.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(|r| {
            Ok((
                id(&r.try_get::<String, _>("id")?)?,
                r.try_get("created_at")?,
            ))
        })
        .collect()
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

    async fn insert_console_pending(
        &mut self,
        request: [u8; 32],
        binding: [u8; 32],
        expiry: OffsetDateTime,
    ) -> Result<(), StoreError> {
        let q = sqlx::query(
            "INSERT INTO console_pending (id_hash, session_hash, expires_at, destination)
             VALUES ($1, $2, $3, 'console')",
        )
        .bind(request.to_vec())
        .bind(binding.to_vec())
        .bind(expiry);
        q.execute(&mut *self.tx).await?;
        Ok(())
    }

    async fn console_pending(
        &mut self,
        request: [u8; 32],
        binding: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<bool, StoreError> {
        let q = sqlx::query(
            "SELECT 1 FROM console_pending
             WHERE id_hash = $1 AND session_hash = $2
             AND expires_at > $3 AND destination = 'console'",
        )
        .bind(request.to_vec())
        .bind(binding.to_vec())
        .bind(now);
        Ok(q.fetch_optional(&mut *self.tx).await?.is_some())
    }

    async fn rebind_console_pending(
        &mut self,
        request: [u8; 32],
        old: [u8; 32],
        new: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<bool, StoreError> {
        let q = sqlx::query(
            "UPDATE console_pending SET session_hash = $1
             WHERE id_hash = $2 AND session_hash = $3 AND destination = 'console' AND expires_at > $4
             AND (force_login_at IS NULL OR EXISTS (
                 SELECT 1 FROM login_session WHERE session_hash = $1
                 AND created_at >= force_login_at))",
        )
        .bind(new.to_vec())
        .bind(request.to_vec())
        .bind(old.to_vec()).bind(now);
        Ok(q.execute(&mut *self.tx).await?.rows_affected() == 1)
    }

    async fn take_console_pending(
        &mut self,
        request: [u8; 32],
        binding: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<Option<OffsetDateTime>, StoreError> {
        let q = sqlx::query_scalar(
            "DELETE FROM console_pending
             WHERE id_hash = $1 AND session_hash = $2
             AND expires_at > $3 AND destination = 'console' RETURNING expires_at",
        )
        .bind(request.to_vec())
        .bind(binding.to_vec())
        .bind(now);
        Ok(q.fetch_optional(&mut *self.tx).await?)
    }

    async fn hold_console_login(
        &mut self,
        binding: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<Option<LoginSession>, StoreError> {
        // PostgreSQL locks in the order of the clauses. The user comes first, as
        // where a user's sessions are ended.
        let q = sqlx::query(
            "SELECT l.* FROM login_session l JOIN app_user u ON u.id = l.user_id
             WHERE l.session_hash = $1 AND l.expires_at > $2 FOR SHARE OF u FOR UPDATE OF l",
        )
        .bind(binding.to_vec())
        .bind(now);
        q.fetch_optional(&mut *self.tx)
            .await?
            .as_ref()
            .map(login_session_row)
            .transpose()
    }

    async fn delete_console_grant(&mut self, secret: [u8; 32]) -> Result<bool, StoreError> {
        Ok(
            sqlx::query("DELETE FROM console_grant WHERE secret_hash = $1")
                .bind(secret.to_vec())
                .execute(&mut *self.tx)
                .await?
                .rows_affected()
                == 1,
        )
    }

    async fn insert_console_grant(
        &mut self,
        secret: [u8; 32],
        grant: &ConsoleGrant,
    ) -> Result<(), StoreError> {
        let q = sqlx::query(
            "INSERT INTO console_grant (secret_hash, scope, session_hash, user_id, account_id, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(secret.to_vec())
        .bind(&grant.scope)
        .bind(grant.session_hash.to_vec())
        .bind(grant.user_id.to_string())
        .bind(grant.account_id.map(|id| id.to_string()))
        .bind(grant.expires_at);
        q.execute(&mut *self.tx).await?;
        Ok(())
    }

    async fn console_binding(&mut self, secret: [u8; 32]) -> Result<Option<[u8; 32]>, StoreError> {
        // Lock rights before the credential or membership.
        sqlx::query(
            "SELECT 1 FROM account_rights r JOIN console_grant t ON t.account_id=r.account_id
              WHERE t.secret_hash=$1 FOR SHARE OF r",
        )
        .bind(secret.to_vec())
        .fetch_optional(&mut *self.tx)
        .await?;
        sqlx::query_scalar("SELECT session_hash FROM console_grant WHERE secret_hash = $1")
            .bind(secret.to_vec())
            .fetch_optional(&mut *self.tx)
            .await?
            .map(hash32)
            .transpose()
    }

    async fn insert_upload(
        &mut self,
        key: &crate::ReceiptKey,
        hash: [u8; 32],
        file: &crate::ConsoleUpload,
    ) -> Result<(), StoreError> {
        self.insert_blob_meta(&file.meta).await?;
        sqlx::query(
            "INSERT INTO console_upload(handle_hash,actor_id,account_id,scope,envelope_id,
             blob_id,name,file_extension,media_type,byte_count,expires_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        )
        .bind(hash.to_vec())
        .bind(key.actor.to_string())
        .bind(key.account.to_string())
        .bind(&key.scope)
        .bind(file.envelope.map(|e| e.to_string()))
        .bind(file.meta.id.to_string())
        .bind(&file.name)
        .bind(&file.extension)
        .bind(&file.meta.content_type)
        .bind(file.meta.size as i64)
        .bind(file.expires)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }
    async fn console_upload(
        &mut self,
        key: &crate::ReceiptKey,
        hash: [u8; 32],
        now: OffsetDateTime,
        consume: bool,
    ) -> Result<Option<crate::ConsoleUpload>, StoreError> {
        let sql = if consume {
            "DELETE FROM console_upload WHERE handle_hash=$1 AND actor_id=$2 AND account_id=$3 AND scope=$4 AND expires_at>$5 RETURNING envelope_id,blob_id,name,file_extension,expires_at"
        } else {
            "SELECT envelope_id,blob_id,name,file_extension,expires_at FROM console_upload WHERE handle_hash=$1 AND actor_id=$2 AND account_id=$3 AND scope=$4 AND expires_at>$5"
        };
        let Some(r) = sqlx::query(sql)
            .bind(hash.to_vec())
            .bind(key.actor.to_string())
            .bind(key.account.to_string())
            .bind(&key.scope)
            .bind(now)
            .fetch_optional(&mut *self.tx)
            .await?
        else {
            return Ok(None);
        };
        let Some(meta) = self
            .get_blob_meta(key.account, id(&r.try_get::<String, _>(1)?)?)
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(crate::ConsoleUpload {
            envelope: r
                .try_get::<Option<String>, _>(0)?
                .as_deref()
                .map(id)
                .transpose()?,
            meta,
            name: r.try_get(2)?,
            extension: r.try_get(3)?,
            expires: r.try_get(4)?,
        }))
    }
    async fn staged_uploads(
        &mut self,
        key: &crate::ReceiptKey,
        now: OffsetDateTime,
    ) -> Result<(u64, u64), StoreError> {
        let (files, bytes): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*),COALESCE(SUM(byte_count),0)::BIGINT FROM console_upload WHERE account_id=$1 AND actor_id=$2 AND scope=$3 AND expires_at>$4",
        )
        .bind(key.account.to_string())
        .bind(key.actor.to_string())
        .bind(&key.scope)
.bind(now)
.fetch_one(&mut *self.tx)
        .await?;
        Ok((files as u64, bytes as u64))
    }
    async fn expire_upload(
        &mut self,
        account: AccountId,
        blob: BlobId,
        now: OffsetDateTime,
    ) -> Result<Option<BlobMeta>, StoreError> {
        let removed = sqlx::query(
            "DELETE FROM console_upload WHERE account_id=$1 AND blob_id=$2 AND expires_at<=$3",
        )
        .bind(account.to_string())
        .bind(blob.to_string())
        .bind(now)
        .execute(&mut *self.tx)
        .await?;
        if removed.rows_affected() == 0 {
            return Ok(None);
        }
        let meta = self.get_blob_meta(account, blob).await?;
        delete_blob_row(&mut self.tx, account, blob).await?;
        Ok(meta)
    }
    async fn console_receipt(
        &mut self,
        key: &crate::ReceiptKey,
        now: OffsetDateTime,
    ) -> Result<Option<crate::ConsoleReceipt>, StoreError> {
        let row = sqlx::query(
            "SELECT digest,result_kind,result_id,revision FROM console_receipt
             WHERE actor_id=$1 AND account_id=$2 AND scope=$3 AND request_id=$4 AND expires_at>$5",
        )
        .bind(key.actor.to_string())
        .bind(key.account.to_string())
        .bind(&key.scope)
        .bind(&key.request)
        .bind(now)
        .fetch_optional(&mut *self.tx)
        .await?;
        row.map(|r| {
            Ok(crate::ConsoleReceipt {
                digest: r.try_get(0)?,
                kind: r.try_get(1)?,
                id: r.try_get(2)?,
                revision: r.try_get(3)?,
            })
        })
        .transpose()
    }
    async fn save_receipt(
        &mut self,
        key: &crate::ReceiptKey,
        row: &crate::ConsoleReceipt,
        expires: OffsetDateTime,
    ) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO console_receipt(actor_id,account_id,scope,request_id,digest,result_kind,result_id,revision,expires_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)
             ON CONFLICT(actor_id,account_id,scope,request_id) DO UPDATE SET
                digest=excluded.digest, result_kind=excluded.result_kind,
                result_id=excluded.result_id, revision=excluded.revision,
                expires_at=excluded.expires_at")
        .bind(key.actor.to_string()).bind(key.account.to_string()).bind(&key.scope).bind(&key.request).bind(&row.digest).bind(&row.kind).bind(&row.id).bind(&row.revision).bind(expires).execute(&mut *self.tx).await?;
        Ok(())
    }
    async fn insert_console_ticket(
        &mut self,
        hash: [u8; 32],
        t: &crate::ConsoleTicket,
    ) -> Result<(), StoreError> {
        let q = sqlx::query(
            "INSERT INTO console_ticket (ticket_hash, issuer_id, client_id, account_id, kind, target_id, settings, return_url, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(hash.to_vec())
        .bind(t.issuer.to_string())
        .bind(t.client.to_string())
        .bind(t.account.to_string())
        .bind(&t.kind)
        .bind(t.target.map(|id| id.to_string()))
        .bind(&t.settings)
        .bind(&t.return_url)
        .bind(t.expires_at);
        q.execute(&mut *self.tx).await?;
        Ok(())
    }

    async fn take_console_ticket(
        &mut self,
        hash: [u8; 32],
    ) -> Result<Option<crate::ConsoleTicket>, StoreError> {
        // Lock rights before the credential or membership.
        sqlx::query(
            "SELECT 1 FROM account_rights r JOIN console_ticket t ON t.account_id=r.account_id
              WHERE t.ticket_hash=$1 FOR SHARE OF r",
        )
        .bind(hash.to_vec())
        .fetch_optional(&mut *self.tx)
        .await?;
        // The key and the membership first, as whoever ends one of them does.
        sqlx::query(
            "SELECT 1 FROM console_ticket t JOIN integration_key k ON k.id = t.client_id
             JOIN membership m ON m.status = 'active' AND m.user_id = t.issuer_id AND m.account_id = t.account_id
             WHERE t.ticket_hash = $1 FOR SHARE OF k, m",
        )
        .bind(hash.to_vec())
        .execute(&mut *self.tx)
        .await?;
        let row = sqlx::query("DELETE FROM console_ticket WHERE ticket_hash = $1 RETURNING *")
            .bind(hash.to_vec())
            .fetch_optional(&mut *self.tx)
            .await?;
        row.map(|r| {
            Ok(crate::ConsoleTicket {
                issuer: id(&r.try_get::<String, _>("issuer_id")?)?,
                client: id(&r.try_get::<String, _>("client_id")?)?,
                account: id(&r.try_get::<String, _>("account_id")?)?,
                kind: r.try_get("kind")?,
                target: r
                    .try_get::<Option<String>, _>("target_id")?
                    .map(|s| id(&s))
                    .transpose()?,
                settings: r.try_get("settings")?,
                return_url: r.try_get("return_url")?,
                expires_at: r.try_get("expires_at")?,
            })
        })
        .transpose()
    }

    async fn insert_console_visit(&mut self, v: &crate::ConsoleVisit) -> Result<(), StoreError> {
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO console_visit ({VISIT_COLUMNS})
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)"
        )))
        .bind(v.id.to_string())
        .bind(v.secret_hash.to_vec())
        .bind(v.issuer.to_string())
        .bind(v.client.to_string())
        .bind(v.account.to_string())
        .bind(&v.kind)
        .bind(v.target.map(|id| id.to_string()))
        .bind(&v.settings)
        .bind(&v.return_url)
        .bind(&v.start_step)
        .bind(&v.current_step)
        .bind(v.started_at)
        .bind(v.last_active_at);
        q.execute(&mut *self.tx).await?;
        Ok(())
    }

    async fn hold_console_visit(
        &mut self,
        id: Uuid,
    ) -> Result<Option<crate::ConsoleVisit>, StoreError> {
        // Lock rights before the credential or membership.
        sqlx::query(
            "SELECT 1 FROM account_rights r JOIN console_visit t ON t.account_id=r.account_id
              WHERE t.id=$1 FOR SHARE OF r",
        )
        .bind(id.to_string())
        .fetch_optional(&mut *self.tx)
        .await?;
        // The key and the membership first, as whoever ends one of them does.
        sqlx::query(
            "SELECT 1 FROM console_visit t JOIN integration_key k ON k.id = t.client_id
             JOIN membership m ON m.status = 'active' AND m.user_id = t.issuer_id AND m.account_id = t.account_id
             WHERE t.id = $1 FOR SHARE OF k, m",
        )
        .bind(id.to_string())
        .execute(&mut *self.tx)
        .await?;
        sqlx::query(
            "SELECT v.* FROM console_visit v
             JOIN app_user u ON u.id = v.issuer_id JOIN integration_key k ON k.id = v.client_id
             WHERE v.id = $1 AND u.status = 'active' AND NOT k.disabled FOR UPDATE OF v FOR SHARE OF u",
        )
        .bind(id.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(console_visit_row)
        .transpose()
    }

    async fn touch_console_visit(
        &mut self,
        id: Uuid,
        now: OffsetDateTime,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE console_visit SET last_active_at = $1 WHERE id = $2")
            .bind(now)
            .bind(id.to_string())
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }

    async fn end_console_visit(
        &mut self,
        id: Uuid,
        secret: [u8; 32],
    ) -> Result<Option<crate::ConsoleVisit>, StoreError> {
        sqlx::query("DELETE FROM console_visit WHERE id = $1 AND secret_hash = $2 RETURNING *")
            .bind(id.to_string())
            .bind(secret.to_vec())
            .fetch_optional(&mut *self.tx)
            .await?
            .as_ref()
            .map(console_visit_row)
            .transpose()
    }

    async fn set_visit_step(&mut self, id: Uuid, step: &str) -> Result<(), StoreError> {
        sqlx::query("UPDATE console_visit SET current_step = $1 WHERE id = $2")
            .bind(step)
            .bind(id.to_string())
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }

    async fn insert_console_exit(
        &mut self,
        id: Uuid,
        secret: [u8; 32],
        deadline: OffsetDateTime,
        redirect: &str,
    ) -> Result<(), StoreError> {
        let q = sqlx::query(
            "INSERT INTO console_exit (visit_id, secret_hash, deadline, redirect)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(id.to_string())
        .bind(secret.to_vec())
        .bind(deadline)
        .bind(redirect);
        q.execute(&mut *self.tx).await?;
        Ok(())
    }

    async fn console_exit(
        &mut self,
        id: Uuid,
        secret: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<Option<String>, StoreError> {
        let q = sqlx::query_scalar(
            "SELECT redirect FROM console_exit
             WHERE visit_id = $1 AND secret_hash = $2 AND deadline > $3",
        )
        .bind(id.to_string())
        .bind(secret.to_vec())
        .bind(now);
        Ok(q.fetch_optional(&mut *self.tx).await?)
    }

    async fn append_console_access(
        &mut self,
        event: &crate::ConsoleAccess,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO console_access
             (event_id, at, kind, outcome, actor_id, account_id, request_id,
              visit_kind, affected_ids, owner_id, client_id, envelope_id, version)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(event.at)
        .bind(event.kind)
        .bind(event.outcome)
        .bind(event.actor.map(|id| id.to_string()))
        .bind(event.account.map(|id| id.to_string()))
        .bind(&event.request_id)
        .bind(event.visit_kind)
        .bind(event.affected_json()?)
        .bind(event.owner.map(|id| id.to_string()))
        .bind(event.client.map(|id| id.to_string()))
        .bind(event.envelope.map(|id| id.to_string()))
        .bind(event.version.map(u64_to_db).transpose()?)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn delete_console_access(&mut self, before: OffsetDateTime) -> Result<u64, StoreError> {
        let q = sqlx::query("DELETE FROM console_access WHERE at < $1").bind(before);
        Ok(q.execute(&mut *self.tx).await?.rows_affected())
    }

    async fn console_grant(
        &mut self,
        secret: [u8; 32],
        now: OffsetDateTime,
        lock: bool,
    ) -> Result<Option<ConsoleGrant>, StoreError> {
        let q = sqlx::query(if lock {
            "SELECT scope, session_hash, user_id, account_id, expires_at FROM console_grant
             WHERE secret_hash=$1 AND expires_at>$2 FOR SHARE"
        } else {
            "SELECT scope, session_hash, user_id, account_id, expires_at FROM console_grant
             WHERE secret_hash=$1 AND expires_at>$2"
        })
        .bind(secret.to_vec())
        .bind(now);
        q.fetch_optional(&mut *self.tx)
            .await?
            .map(|r| {
                Ok(ConsoleGrant {
                    scope: r.try_get("scope")?,
                    session_hash: hash32(r.try_get("session_hash")?)?,
                    user_id: id(&r.try_get::<String, _>("user_id")?)?,
                    account_id: r
                        .try_get::<Option<String>, _>("account_id")?
                        .as_deref()
                        .map(id)
                        .transpose()?,
                    expires_at: r.try_get("expires_at")?,
                })
            })
            .transpose()
    }

    async fn insert_auth_request(&mut self, a: &AuthRequest) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO auth_request (id_hash, session_hash, integration_key_id, redirect_uri,
                                       scopes, state, code_challenge, expires_at, force_login_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(a.id_hash.to_vec())
        .bind(a.session_hash.to_vec())
        .bind(a.integration_key_id.to_string())
        .bind(&a.redirect_uri)
        .bind(Json(&a.scopes))
        .bind(a.state.as_deref())
        .bind(a.code_challenge.as_deref())
        .bind(a.expires_at)
        .bind(a.force_login_at)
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
        now: OffsetDateTime,
    ) -> Result<bool, StoreError> {
        let done = sqlx::query(
            "UPDATE auth_request SET session_hash = $1 WHERE id_hash = $2 AND session_hash = $3 AND expires_at > $4
             AND (force_login_at IS NULL OR EXISTS (
                 SELECT 1 FROM login_session WHERE session_hash = $1
                 AND created_at >= force_login_at))",
        )
        .bind(new.to_vec())
        .bind(id_hash.to_vec())
        .bind(old.to_vec()).bind(now)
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

    async fn refresh_token_family(
        &mut self,
        token_hash: [u8; 32],
    ) -> Result<Option<crate::RefreshFamily>, StoreError> {
        sqlx::query("SELECT family_id, integration_key_id FROM refresh_token WHERE token_hash = $1")
            .bind(token_hash.to_vec())
            .fetch_optional(&mut *self.tx)
            .await?
            .map(|r| -> Result<crate::RefreshFamily, StoreError> {
                Ok(crate::RefreshFamily {
                    family_id: id(&r.try_get::<String, _>("family_id")?)?,
                    integration_key_id: id(&r.try_get::<String, _>("integration_key_id")?)?,
                })
            })
            .transpose()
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
        deleted += sqlx::query("DELETE FROM oidc_attempt WHERE expires_at <= $1")
            .bind(now)
            .execute(&mut *self.tx)
            .await?
            .rows_affected();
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
        deleted += sqlx::query("DELETE FROM console_pending WHERE expires_at <= $1")
            .bind(now)
            .execute(&mut *self.tx)
            .await?
            .rows_affected();
        deleted += sqlx::query("DELETE FROM console_exit WHERE deadline <= $1")
            .bind(now)
            .execute(&mut *self.tx)
            .await?
            .rows_affected();
        deleted += sqlx::query("DELETE FROM console_ticket WHERE expires_at <= $1")
            .bind(now)
            .execute(&mut *self.tx)
            .await?
            .rows_affected();
        let ended = sqlx::query(
            "DELETE FROM console_visit WHERE started_at <= $1 OR last_active_at <= $2 RETURNING *",
        )
        .bind(now - crate::VISIT_LIMIT - crate::VISIT_EXIT)
        .bind(now - crate::VISIT_IDLE - crate::VISIT_EXIT)
        .fetch_all(&mut *self.tx)
        .await?;
        for row in &ended {
            let event = console_visit_row(row)?.timed_out();
            self.append_console_access(&event).await?;
            deleted += 1;
        }
        deleted += sqlx::query("DELETE FROM console_receipt WHERE expires_at <= $1")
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
                     $17, $18, $19, $20, $21, $22)"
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
        .bind(e.kind.as_str())
        .bind(e.brand.map(|id| id.0.to_string()))
        .bind(e.brand_locked)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn consistent_list(&mut self) -> Result<(), StoreError> {
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }
    async fn versioned_envelope(
        &mut self,
        account: AccountId,
        envelope: EnvelopeId,
        viewer: &Viewer,
        kind: EnvelopeKind,
    ) -> Result<Option<(EnvelopeRow, u64)>, StoreError> {
        visible_query(
            format!(
                "SELECT {ENVELOPE_COLUMNS}, policy_version FROM envelope e
                 WHERE {VISIBLE}"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(|r| Ok((envelope_row(r)?, u64_from_db(r.try_get("policy_version")?)?)))
        .transpose()
    }

    async fn edit_revision(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
        viewer: &Viewer,
        kind: EnvelopeKind,
    ) -> Result<Option<u64>, StoreError> {
        visible_query(
            format!("SELECT edit_revision FROM envelope e WHERE {VISIBLE}"),
            account,
            id,
            viewer,
            kind,
        )
        .fetch_optional(&mut *self.tx)
        .await?
        .map(|row| u64_from_db(row.try_get("edit_revision")?))
        .transpose()
    }

    async fn update_versioned(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        row: &EnvelopeRow,
        expected: u64,
        policy: Option<&crate::WorkflowRow>,
        edited: Option<OffsetDateTime>,
    ) -> Result<bool, StoreError> {
        check_account(row.account_id, account)?;
        if row.kind == EnvelopeKind::Template && row.status != EnvelopeStatus::Created {
            return Ok(false);
        }
        let done = visible_query(
            format!(
                "UPDATE envelope e SET
                    status = $6, folder = $7, deleted_at = $8, sent_at = $9,
                    delivered_at = $10, completed_at = $11, declined_at = $12,
                    voided_at = $13, last_status_at = $14, email_subject = $15,
                    email_blurb = $16, current_routing_order = $17, voided_reason = $18,
                    purge_state = $19, transform_pdf_fields = $20, brand_id=$23, brand_lock=$24,
                    edit_revision = edit_revision + CASE WHEN $22::timestamptz IS NULL THEN 0 ELSE 1 END,
                    edit_changed_at = CASE WHEN edit_changed_at > $22 THEN edit_changed_at
                        ELSE COALESCE($22, edit_changed_at) END,
                    version = e.version + 1
                 WHERE {VISIBLE} AND e.version = $21"
            ),
            account,
            row.id,
            viewer,
            row.kind,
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
        .bind(edited).bind(row.brand.map(|id|id.0.to_string())).bind(row.brand_locked)
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() != 1 {
            return Ok(false);
        }
        crate::workflow::advance(self, account, row.id, policy).await?;
        Ok(true)
    }

    async fn recipients(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Vec<RecipientRow>, StoreError> {
        let mut rows = visible_query(
            format!(
                "SELECT {RECIPIENT_COLUMNS}
                 FROM recipient r JOIN envelope e ON e.id = r.envelope_id
                 WHERE {VISIBLE}
                 ORDER BY r.routing_order, r.recipient_id"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(recipient_row)
        .collect::<Result<Vec<_>, _>>()?;
        for row in &mut rows {
            if let Some(g) = &mut row.group
                && g.members.is_none()
            {
                g.members = Some(self.group_members(g.id, false).await?);
            }
        }
        Ok(rows)
    }

    async fn insert_recipient(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        r: &RecipientRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        check_envelope(r.envelope_id, envelope)?;
        let done = visible_query(
            format!(
                "INSERT INTO recipient (envelope_id, recipient_id, recipient_id_guid, kind,
                                        routing_order, name, email, client_user_id,
                                        access_code_hash, note, email_subject, email_body,
                                        status, sent_at, delivered_at, completed_at,
                                        declined_at, delivery_ip, signing_ip, user_agent,
                                        decline_reason, signed_hash, disclosure,
                                        host_user_id, host_name, host_email, role_name,
                                        template_required, signing_group_id, signing_group_name, delivery, phone, primary_number, additional_phone, phone_check, check_key)
                 SELECT e.id, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19,
                        $20, $21, $22, $23, $24, $25, $26, $27, $28, $29, $30, $31, $32, $33, $34, $35, $36, $37, $38, $39, $40
                 FROM envelope e WHERE {VISIBLE}"
            ),
            account,
            envelope,
            viewer,
            kind,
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
        .bind(&r.delivery_ip)
        .bind(&r.signing_ip)
        .bind(&r.user_agent)
        .bind(&r.decline_reason)
        .bind(r.signed_hash.map(|h| h.to_vec()))
        .bind(r.disclosure.as_ref().map(to_json))
        .bind(r.host.as_ref().map(|h| h.user.to_string()))
        .bind(r.host.as_ref().map(|h| &h.name))
        .bind(r.host.as_ref().map(|h| &h.email))
        .bind(&r.role_name)
        .bind(r.template_required)
        .bind(r.group_id().map(|id| id.0))
        .bind(r.group.as_ref().map(|g| &g.name))
        .bind(if r.phone.is_some() { "SMS" } else { "email" })
        .bind(r.phone.as_ref().map(to_json))
        .bind(r.number())
        .bind(r.also.as_ref().map(to_json))
        .bind(r.check.as_ref().map(to_json))
        .bind(r.check.as_ref().map(|c| to_json(&c.key())))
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
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        check_envelope(r.envelope_id, envelope)?;
        // A sender can have read the disclosure before a takeover.
        // Only a row from the same hold can supply it.
        let hold = r.group.as_ref().map(|g| i64::from(g.hold));
        let person = signing::person(&mut self.tx, envelope, r.recipient_id).await?;
        let done = visible_query(
            format!(
                "UPDATE recipient SET
                    kind = $6, routing_order = $7, name = $8, email = $9,
                    client_user_id = $10, access_code_hash = $11, note = $12,
                    email_subject = $13, email_body = $14, status = $15, sent_at = $16,
                    delivered_at = $17, completed_at = $18, declined_at = $19,
                    delivery_ip = $21, signing_ip = $22, user_agent = $23,
                    decline_reason = $24, signed_hash = $25,
                    disclosure = CASE WHEN name = $8 AND {SAME_WAY_IN} THEN
                        CASE WHEN signing_group_id IS NULL OR hold = $40 THEN $26 ELSE disclosure END
                    END,
                    auth_version = auth_version + CASE WHEN {SAME_AUTH} THEN 0 ELSE 1 END,
                    link_version = link_version + CASE WHEN {SAME_WAY_IN} THEN 0 ELSE 1 END,
                    code_settled = CASE WHEN {SAME_AUTH} THEN code_settled ELSE code_attempts END,
                    locked_until = CASE WHEN {SAME_AUTH} THEN locked_until END,
                phone_failures = CASE WHEN {SAME_AUTH} THEN phone_failures ELSE 0 END,
                phone_locked_until = CASE WHEN {SAME_AUTH} THEN phone_locked_until END,
                phone_result = CASE WHEN {SAME_AUTH} THEN phone_result END,
                access_result = CASE WHEN {SAME_AUTH} THEN access_result END,
                    host_user_id = $27, host_name = $28, host_email = $29, role_name = $30,
                    template_required = $31, signing_group_id=$32, signing_group_name=$33, delivery=$34, phone=$35, primary_number=$36, additional_phone=$37, phone_check=$38, check_key=$39,
                    hold_active = hold_active AND (signing_group_id IS NOT DISTINCT FROM $32),
                    holder_id = CASE WHEN signing_group_id IS NOT DISTINCT FROM $32 THEN holder_id END,
                    holder_name = CASE WHEN signing_group_id IS NOT DISTINCT FROM $32 THEN holder_name END,
                    holder_email = CASE WHEN signing_group_id IS NOT DISTINCT FROM $32 THEN holder_email END,
                    handed_at = CASE WHEN {SAME_AUTH} THEN handed_at END,
                    guest_confirmed_at = CASE WHEN {SAME_AUTH} THEN guest_confirmed_at END
                 WHERE envelope_id = $2 AND recipient_id = $20
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = recipient.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
            kind,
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
        .bind(&r.delivery_ip)
        .bind(&r.signing_ip)
        .bind(&r.user_agent)
        .bind(&r.decline_reason)
        .bind(r.signed_hash.map(|h| h.to_vec()))
        .bind(r.disclosure.as_ref().map(to_json))
        .bind(r.host.as_ref().map(|h| h.user.to_string()))
        .bind(r.host.as_ref().map(|h| &h.name))
        .bind(r.host.as_ref().map(|h| &h.email))
        .bind(&r.role_name)
        .bind(r.template_required)
        .bind(r.group_id().map(|id| id.0))
        .bind(r.group.as_ref().map(|g| &g.name))
        .bind(if r.phone.is_some() { "SMS" } else { "email" })
        .bind(r.phone.as_ref().map(to_json))
        .bind(r.number())
        .bind(r.also.as_ref().map(to_json))
        .bind(r.check.as_ref().map(to_json))
        .bind(r.check.as_ref().map(|c| to_json(&c.key())))
        .bind(hold)
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() != 1 {
            return Ok(false);
        }
        if let Some(old) = person
            .as_ref()
            .filter(|old| old.additional.as_deref() != r.also.as_ref().map(|p| p.e164.as_str()))
        {
            for statement in [
                "DELETE FROM signing_link WHERE recipient_guid=$1 AND by_text=1",
                "UPDATE signing_session SET ended_at=last_seen_at WHERE recipient_guid=$1 AND by_text=1 AND ended_at IS NULL",
                "DELETE FROM download_link WHERE recipient_id_guid=$1 AND by_text=1",
                "DELETE FROM download_session WHERE recipient_id_guid=$1 AND by_text=1",
            ] {
                sqlx::query(statement)
                    .bind(&old.guid)
                    .execute(&mut *self.tx)
                    .await?;
            }
        }
        sqlx::query("DELETE FROM phone_code WHERE recipient_guid=$1 AND auth_version <> (SELECT auth_version FROM recipient WHERE recipient_id_guid=$1)")
            .bind(r.recipient_id_guid.to_string()).execute(&mut *self.tx).await?;
        if let Some(person) = person.filter(|person| person.is_replaced_by(r)) {
            signing::delete_entered(&mut self.tx, account, &person.guid).await?;
        }
        Ok(true)
    }

    async fn delete_recipient(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        recipient_id: u32,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        let blobs = match signing::person(&mut self.tx, envelope, recipient_id).await? {
            Some(person) => signing::adopted_blobs(&mut self.tx, &person.guid).await?,
            None => Vec::new(),
        };
        let done = visible_query(
            format!(
                "DELETE FROM recipient
                 WHERE envelope_id = $2 AND recipient_id = $6
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = recipient.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(u32_to_i32(recipient_id)?)
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() != 1 {
            return Ok(false);
        }
        signing::delete_unused_blobs(&mut self.tx, account, &blobs).await?;
        Ok(true)
    }

    async fn documents(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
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
            kind,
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
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        check_envelope(d.envelope_id, envelope)?;
        let r = reflow_binds(reflow_to_write(d)?);
        let done = visible_query(
            format!(
                "INSERT INTO document (envelope_id, document_id, doc_order, name,
                                       file_extension, blob_id, size, sha256,
                                       source_blob_id, source_extension,
                                       reflow_kind, reflow_document, reflow_max_screen_width,
                                       reflow_toggle, reflow_header_label,
                                       reflow_remove_empty_tags)
                 SELECT e.id, $6, $7, $8, $9, b.id, $10, $11, $13, $14,
                        $15, $16, $17, $18, $19, $20
                 FROM envelope e JOIN blob b ON b.account_id = e.account_id AND b.id = $12
                 WHERE {VISIBLE}
                   AND ($13 IS NULL OR EXISTS (SELECT 1 FROM blob s
                                               WHERE s.id = $13 AND s.account_id = e.account_id))"
            ),
            account,
            envelope,
            viewer,
            kind,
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
        .bind(r.0)
        .bind(r.1)
        .bind(r.2)
        .bind(r.3)
        .bind(r.4)
        .bind(r.5)
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn order_document(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        order: u32,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        let done = visible_query(
            format!(
                "UPDATE document SET doc_order = $7
                 WHERE envelope_id = $2 AND document_id = $6
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = document.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(u32_to_i32(document_id)?)
        .bind(u32_to_i32(order)?)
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
        kind: EnvelopeKind,
    ) -> Result<Option<Vec<BlobMeta>>, StoreError> {
        check_envelope(d.envelope_id, envelope)?;
        let r = reflow_binds(reflow_to_write(d)?);
        // Locks the document's row (`FOR UPDATE OF d`).
        let Some(old) =
            document_blob(&mut self.tx, account, viewer, envelope, d.document_id, kind).await?
        else {
            return Ok(None);
        };
        if old.id == d.blob_id {
            return Err(StoreError::Db(
                "a replaced document needs a new blob".into(),
            ));
        }
        let old_source =
            document_source_blob(&mut self.tx, account, viewer, envelope, d.document_id, kind)
                .await?;
        let done = visible_query(
            format!(
                "UPDATE document SET
                    doc_order = $6, name = $7, file_extension = $8, blob_id = $9,
                    size = $10, sha256 = $11, source_blob_id = $13, source_extension = $14,
                    reflow_kind = $15, reflow_document = $16, reflow_max_screen_width = $17,
                    reflow_toggle = $18, reflow_header_label = $19,
                    reflow_remove_empty_tags = $20
                 WHERE envelope_id = $2 AND document_id = $12
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = document.envelope_id AND {VISIBLE})
                   AND EXISTS (SELECT 1 FROM blob b WHERE b.id = $9 AND b.account_id = $1)
                   AND ($13::text IS NULL OR EXISTS (SELECT 1 FROM blob s
                                                     WHERE s.id = $13 AND s.account_id = $1))"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(u32_to_i32(d.order)?)
        .bind(&d.name)
        .bind(&d.file_extension)
        .bind(d.blob_id.to_string())
        .bind(u64_to_db(d.size)?)
        .bind(d.sha256.to_vec())
        .bind(u32_to_i32(d.document_id)?)
        .bind(d.source.as_ref().map(|s| s.blob_id.to_string()))
        .bind(d.source.as_ref().map(|s| &s.file_extension))
        .bind(r.0)
        .bind(r.1)
        .bind(r.2)
        .bind(r.3)
        .bind(r.4)
        .bind(r.5)
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() != 1 {
            return Ok(None);
        }
        delete_blob_row(&mut self.tx, account, old.id).await?;
        let mut metas = vec![old];
        if let Some(s) = old_source.filter(|s| d.source.as_ref().is_none_or(|n| n.blob_id != s.id))
        {
            delete_blob_row(&mut self.tx, account, s.id).await?;
            metas.push(s);
        }
        Ok(Some(metas))
    }

    async fn store_converted_document(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        d: &DocumentRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        check_envelope(d.envelope_id, envelope)?;
        let done = visible_query(
            format!(
                "UPDATE document SET
                    source_blob_id = blob_id, source_extension = file_extension,
                    file_extension = $6, blob_id = $7, size = $8, sha256 = $9
                 WHERE envelope_id = $2 AND document_id = $10 AND source_blob_id IS NULL
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = document.envelope_id AND {VISIBLE})
                   AND EXISTS (SELECT 1 FROM blob b WHERE b.id = $7 AND b.account_id = $1)"
            ),
            account,
            envelope,
            viewer,
            kind,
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
        kind: EnvelopeKind,
    ) -> Result<Option<Vec<BlobMeta>>, StoreError> {
        let Some(old) =
            document_blob(&mut self.tx, account, viewer, envelope, document_id, kind).await?
        else {
            return Ok(None);
        };
        let old_source =
            document_source_blob(&mut self.tx, account, viewer, envelope, document_id, kind)
                .await?;
        let done = visible_query(
            format!(
                "DELETE FROM document
                 WHERE envelope_id = $2 AND document_id = $6
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = document.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(u32_to_i32(document_id)?)
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() != 1 {
            return Ok(None);
        }
        delete_blob_row(&mut self.tx, account, old.id).await?;
        let mut metas = vec![old];
        if let Some(s) = old_source {
            delete_blob_row(&mut self.tx, account, s.id).await?;
            metas.push(s);
        }
        Ok(Some(metas))
    }

    async fn document_reflow(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        kind: EnvelopeKind,
    ) -> Result<Option<crate::StoredReflow>, StoreError> {
        let Some(r) = visible_query(
            format!(
                "SELECT d.reflow_kind, d.reflow_document, d.reflow_max_screen_width,
                        d.reflow_toggle, d.reflow_header_label, d.reflow_remove_empty_tags
                 FROM document d JOIN envelope e ON e.id = d.envelope_id
                 WHERE {VISIBLE} AND d.document_id = $6 AND d.reflow_kind IS NOT NULL"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(u32_to_i32(document_id)?)
        .fetch_optional(&mut *self.tx)
        .await?
        else {
            return Ok(None);
        };
        let Some(settings) = reflow_settings(&r)? else {
            return Ok(None);
        };
        Ok(Some(crate::StoredReflow {
            settings,
            document: r.try_get("reflow_document")?,
        }))
    }

    async fn custom_fields(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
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
            kind,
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
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        check_envelope(f.envelope_id, envelope)?;
        let done = visible_query(
            format!(
                "INSERT INTO custom_field (envelope_id, field_id, kind, name, value, show,
                                           required, list_items)
                 SELECT e.id, $6, $7, $8, $9, $10, $11, $12
                 FROM envelope e WHERE {VISIBLE}"
            ),
            account,
            envelope,
            viewer,
            kind,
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
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        check_envelope(f.envelope_id, envelope)?;
        let done = visible_query(
            format!(
                "UPDATE custom_field SET
                    kind = $6, name = $7, value = $8, show = $9, required = $10,
                    list_items = $11
                 WHERE envelope_id = $2 AND field_id = $12
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = custom_field.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
            kind,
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
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        let done = visible_query(
            format!(
                "DELETE FROM custom_field
                 WHERE envelope_id = $2 AND field_id = $6
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = custom_field.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
            kind,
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
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        check_account(event.account_id, account)?;
        let r = &event.record;
        let actor = actor_to_db(&r.actor);
        let done = visible_query(
            format!(
                "INSERT INTO audit_event (account_id, envelope_id, seq, at, actor_user_id,
                                          actor_name, action, details, client_ip,
                                          envelope_status, prev_hash, hash, actor_kind)
                 SELECT e.account_id, e.id, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16
                 FROM envelope e WHERE {VISIBLE}"
            ),
            account,
            r.envelope_id,
            viewer,
            kind,
        )
        .bind(u64_to_db(r.seq)?)
        .bind(r.at)
        .bind(actor.id)
        .bind(actor.name)
        .bind(&r.action)
        .bind(Json(&r.details))
        .bind(&r.client_ip)
        .bind(r.envelope_status.as_str())
        .bind(r.prev_hash.to_vec())
        .bind(event.hash.to_vec())
        .bind(actor.kind)
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn last_audit_event(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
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
            kind,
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
        kind: EnvelopeKind,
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
            kind,
        )
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(audit_row)
        .collect()
    }

    async fn template_row(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Option<TemplateRow>, StoreError> {
        visible_query(
            format!(
                "SELECT t.envelope_id, t.name, t.description, t.changed_by, t.changed_at,
                    t.last_used_at
             FROM template t JOIN envelope e ON e.id = t.envelope_id
             WHERE {VISIBLE}"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(template_row)
        .transpose()
    }

    async fn insert_template_row(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
        row: &TemplateRow,
    ) -> Result<bool, StoreError> {
        check_envelope(row.envelope_id, envelope)?;
        let done = visible_query(
            format!(
                "INSERT INTO template (envelope_id, name, description, changed_by, changed_at,
                                   last_used_at)
             SELECT e.id, $6, $7, $8, $9, $10 FROM envelope e WHERE {VISIBLE}"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(&row.name)
        .bind(&row.description)
        .bind(row.changed_by.to_string())
        .bind(row.changed_at)
        .bind(row.last_used_at)
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn update_template_row(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
        row: &TemplateRow,
    ) -> Result<bool, StoreError> {
        check_envelope(row.envelope_id, envelope)?;
        let done = visible_query(
            format!(
                "UPDATE template SET name = $6, description = $7, changed_by = $8, changed_at = $9
             WHERE envelope_id = $10
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = template.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(&row.name)
        .bind(&row.description)
        .bind(row.changed_by.to_string())
        .bind(row.changed_at)
        .bind(envelope.to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn use_template(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
        at: OffsetDateTime,
    ) -> Result<bool, StoreError> {
        let done = visible_query(
            format!(
                "UPDATE template SET last_used_at = GREATEST(last_used_at, $6)
             WHERE envelope_id = $7
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = template.envelope_id AND e.folder <> 'recyclebin' AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(at)
        .bind(envelope.to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn next_people(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        ids: &[EnvelopeId],
    ) -> Result<Vec<(EnvelopeId, String)>, StoreError> {
        let mut q = QueryBuilder::<Postgres>::new(
            "SELECT e.id, CASE WHEN r.hold_active THEN COALESCE((SELECT m.details->>'name' FROM signing_group_member m WHERE m.id = r.holder_id AND r.status IN ('sent','delivered')), r.holder_name) ELSE r.name END AS name FROM envelope e JOIN recipient r ON r.envelope_id = e.id
             WHERE e.status IN ('sent','delivered') AND r.routing_order = e.current_routing_order
             AND r.status IN ('sent','delivered') AND r.kind <> 'carbon_copy'
             AND e.kind = 'envelope' AND e.account_id = ",
        );
        q.push_bind(account.to_string())
            .push(" AND (")
            .push_bind(viewer.is_admin())
            .push(" OR e.sender_user_id = ")
            .push_bind(viewer.owner.to_string())
            .push(")");
        push_in(&mut q, "e.id", ids.iter().map(ToString::to_string));
        q.push(" ORDER BY e.id, r.recipient_id");
        q.build()
            .fetch_all(&mut *self.tx)
            .await?
            .iter()
            .map(|r| Ok((id(&r.try_get::<String, _>("id")?)?, r.try_get("name")?)))
            .collect()
    }

    async fn list_envelopes(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        filter: &EnvelopeFilter,
    ) -> Result<(Vec<EnvelopeRow>, u64), StoreError> {
        let mut q = QueryBuilder::<Postgres>::new(format!(
            "SELECT {ENVELOPE_COLUMNS}, {} AS changed_at FROM envelope",
            filter.list_time()
        ));
        push_list_where(&mut q, account, viewer, filter);
        // IDs compare byte by byte, as on SQLite, whatever the collation.
        q.push(" ORDER BY ")
            .push(filter.order_sql(r#" COLLATE "C""#));
        q.push(r#", id COLLATE "C" LIMIT "#)
            .push_bind(i64::from(filter.count))
            .push(" OFFSET ")
            .push_bind(i64::from(filter.start));
        let rows = q
            .build()
            .fetch_all(&mut *self.tx)
            .await?
            .iter()
            .map(|r| {
                let mut row = envelope_row(r)?;
                if filter.newest_first {
                    row.last_status_at = r.try_get("changed_at")?;
                }
                Ok::<_, StoreError>(row)
            })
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

    async fn list_templates(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        filter: &crate::TemplateFilter,
    ) -> Result<(Vec<(EnvelopeRow, TemplateRow)>, u64), StoreError> {
        let mut q = QueryBuilder::<Postgres>::new(format!(
            "SELECT {ENVELOPE_COLUMNS}, t.envelope_id, t.name, t.description, t.changed_by,
                    t.changed_at, t.last_used_at"
        ));
        push_template_where(&mut q, account, viewer, filter);
        let dir = if filter.descending { " DESC" } else { "" };
        q.push(" ORDER BY ");
        match filter.order {
            crate::TemplateOrder::Name => q.push(r#"t.name COLLATE "C""#).push(dir),
            crate::TemplateOrder::Modified => q.push("t.changed_at").push(dir),
            // Never used comes last whichever the direction.
            crate::TemplateOrder::Used => {
                q.push("(t.last_used_at IS NULL), t.last_used_at").push(dir)
            }
        };
        q.push(r#", e.id COLLATE "C" LIMIT "#)
            .push_bind(i64::from(filter.count))
            .push(" OFFSET ")
            .push_bind(i64::from(filter.start));
        let rows = q
            .build()
            .fetch_all(&mut *self.tx)
            .await?
            .iter()
            .map(|r| Ok((envelope_row(r)?, template_row(r)?)))
            .collect::<Result<Vec<_>, StoreError>>()?;
        let mut c = QueryBuilder::<Postgres>::new("SELECT COUNT(*)");
        push_template_where(&mut c, account, viewer, filter);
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

    async fn envelope_prep(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Option<EnvelopePrepRow>, StoreError> {
        visible_query(
            format!(
                "SELECT e.envelope_id_stamping, e.preparation_error_code,
                        e.preparation_error_document_id, e.preparation_blocked, e.completion_budget
                 FROM envelope e WHERE {VISIBLE}"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(envelope_prep_row)
        .transpose()
    }

    async fn set_envelope_prep(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        prep: &EnvelopePrepRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        let (code, document) = match &prep.preparation_error {
            Some((code, document)) => (Some(code.as_str()), Some(u32_to_i32(*document)?)),
            None => (None, None),
        };
        let done = visible_query(
            format!(
                "UPDATE envelope e SET
                    envelope_id_stamping = $6, preparation_error_code = $7,
                    preparation_error_document_id = $8, preparation_blocked = $9, completion_budget = $10
                 WHERE {VISIBLE}"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(prep.envelope_id_stamping)
        .bind(code.map(str::to_owned))
        .bind(document)
        .bind(prep.preparation_blocked).bind(prep.completion_budget)
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn document_preps(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Vec<DocumentPrepRow>, StoreError> {
        visible_query(
            format!(
                "SELECT {DOCUMENT_PREP_COLUMNS}
                 FROM document d JOIN envelope e ON e.id = d.envelope_id
                 WHERE {VISIBLE}
                 ORDER BY d.doc_order, d.document_id"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(document_prep_row)
        .collect()
    }

    async fn set_document_prep(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        prep: &DocumentPrepRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        let done = visible_query(
            format!(
                "UPDATE document SET
                    transform_pdf_fields = $6, assign_tabs_to_recipient_id = $7,
                    working_blob_id = $8, prepared_build = $9, page_count = $10, omitted_files = $12
                 WHERE envelope_id = $2 AND document_id = $11
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = document.envelope_id AND {VISIBLE})
                   AND ($8::text IS NULL
                        OR ($8 <> document.blob_id
                            AND EXISTS (SELECT 1 FROM blob b
                                        WHERE b.id = $8 AND b.account_id = $1)))"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(prep.transform_pdf_fields)
        .bind(opt_i32(prep.assign_tabs_to_recipient_id)?)
        .bind(prep.working_blob_id.map(|b| b.to_string()))
        .bind(prep.prepared_build.clone())
        .bind(opt_i32(prep.page_count)?)
        .bind(u32_to_i32(prep.document_id)?)
        .bind(opt_i32(prep.omitted_files)?)
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn pages(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        kind: EnvelopeKind,
    ) -> Result<Vec<PageRow>, StoreError> {
        visible_query(
            format!(
                "SELECT {PAGE_COLUMNS}
                 FROM document_page p JOIN envelope e ON e.id = p.envelope_id
                 WHERE {VISIBLE} AND p.document_id = $6
                 ORDER BY p.page"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(u32_to_i32(document_id)?)
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(page_row)
        .collect()
    }

    async fn keep_or_replace_pages(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        pages: &[PageRow],
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        check_pages(document_id, pages)?;
        if !document_visible(
            &mut self.tx,
            account,
            viewer,
            envelope,
            document_id,
            false,
            kind,
        )
        .await?
        {
            return Ok(false);
        }
        let stored = self
            .pages(account, viewer, envelope, document_id, kind)
            .await?;
        if same_pages(&stored, pages) {
            return Ok(false);
        }
        let doc = u32_to_i32(document_id)?;
        sqlx::query("DELETE FROM document_page WHERE envelope_id = $1 AND document_id = $2")
            .bind(envelope.to_string())
            .bind(doc)
            .execute(&mut *self.tx)
            .await?;
        let (page, page_id, width, height, rotation) = page_arrays(pages)?;
        sqlx::query(
            "INSERT INTO document_page (envelope_id, document_id, page, page_id, width, height,
                                        rotation)
             SELECT $1, $2, v.page, v.page_id, v.width, v.height, v.rotation
             FROM unnest($3::int4[], $4::text[], $5::float8[], $6::float8[], $7::int4[])
                  AS v(page, page_id, width, height, rotation)",
        )
        .bind(envelope.to_string())
        .bind(doc)
        .bind(page)
        .bind(page_id)
        .bind(width)
        .bind(height)
        .bind(rotation)
        .execute(&mut *self.tx)
        .await?;
        Ok(true)
    }

    async fn insert_pages_if_none(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        opened_blob: BlobId,
        pages: &[PageRow],
        kind: EnvelopeKind,
    ) -> Result<InsertPages, StoreError> {
        check_pages(document_id, pages)?;
        let (page, page_id, width, height, rotation) = page_arrays(pages)?;
        // One statement. Its `EXISTS` locks the document row, so it waits
        // for a writer that holds it and then sees that writer's row; its
        // `NOT EXISTS` reads the statement's snapshot, and the primary key
        // stops each row of a list committed meanwhile (`DO NOTHING`).
        let done = visible_query(
            format!(
                "INSERT INTO document_page (envelope_id, document_id, page, page_id, width,
                                            height, rotation)
                 SELECT e.id, $6, v.page, v.page_id, v.width, v.height, v.rotation
                 FROM envelope e,
                      unnest($8::int4[], $9::text[], $10::float8[], $11::float8[], $12::int4[])
                          AS v(page, page_id, width, height, rotation)
                 WHERE {VISIBLE}
                   AND EXISTS (SELECT 1 FROM document d
                               WHERE d.envelope_id = $2 AND d.document_id = $6
                                 AND coalesce(d.working_blob_id, d.blob_id) = $7
                               FOR SHARE)
                   AND NOT EXISTS (SELECT 1 FROM document_page p
                                   WHERE p.envelope_id = $2 AND p.document_id = $6)
                 ON CONFLICT DO NOTHING"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(u32_to_i32(document_id)?)
        .bind(opened_blob.to_string())
        .bind(page)
        .bind(page_id)
        .bind(width)
        .bind(height)
        .bind(rotation)
        .execute(&mut *self.tx)
        .await?;
        // Every row, or none (a list committed meanwhile, or the condition
        // false); a part of the list is an error, so the caller rolls back.
        if let Some(done) = pages_inserted(done.rows_affected(), pages.len())? {
            return Ok(done);
        }
        let current: Option<String> = visible_query(
            format!(
                "SELECT coalesce(d.working_blob_id, d.blob_id) AS current
                 FROM document d JOIN envelope e ON e.id = d.envelope_id
                 WHERE {VISIBLE} AND d.document_id = $6"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(u32_to_i32(document_id)?)
        .fetch_optional(&mut *self.tx)
        .await?
        .map(|r| r.try_get("current"))
        .transpose()?;
        Ok(if current == Some(opened_blob.to_string()) {
            InsertPages::ListExists
        } else {
            InsertPages::BlobNotCurrent
        })
    }

    async fn delete_pages(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        kind: EnvelopeKind,
    ) -> Result<u64, StoreError> {
        let done = visible_query(
            format!(
                "DELETE FROM document_page
                 WHERE envelope_id = $2 AND document_id = $6
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = document_page.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(u32_to_i32(document_id)?)
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected())
    }

    async fn tabs(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
        filter: &TabFilter,
    ) -> Result<Vec<TabRow>, StoreError> {
        let mut q = QueryBuilder::<Postgres>::new(format!(
            "SELECT {TAB_COLUMNS} FROM tab t JOIN envelope e ON e.id = t.envelope_id
             WHERE e.account_id = "
        ));
        q.push_bind(account.to_string())
            .push(" AND e.id = ")
            .push_bind(envelope.to_string())
            .push(" AND e.kind = ")
            .push_bind(kind.as_str())
            .push(" AND (")
            .push_bind(viewer.is_admin())
            .push(" OR e.sender_user_id = ")
            .push_bind(viewer.owner.to_string())
            .push(")");
        if let Some(r) = filter.recipient {
            q.push(" AND t.recipient_id = ").push_bind(u32_to_i32(r)?);
        }
        if let Some(d) = filter.document {
            q.push(" AND t.document_id = ").push_bind(u32_to_i32(d)?);
        }
        if let Some(pages) = &filter.pages {
            let pages = pages
                .iter()
                .map(|p| u32_to_i32(*p))
                .collect::<Result<Vec<_>, _>>()?;
            // A tab on one of the pages, or a radio group with a radio on
            // one. An empty list matches nothing.
            q.push(" AND (t.page = ANY(")
                .push_bind(pages.clone())
                .push(
                    ") OR (t.page IS NULL AND EXISTS (SELECT 1 FROM tab c
                     WHERE c.parent_tab_id = t.tab_id AND c.page = ANY(",
                )
                .push_bind(pages)
                .push("))))");
        }
        q.push(r#" ORDER BY t.seq, t.tab_id COLLATE "C""#);
        q.build()
            .fetch_all(&mut *self.tx)
            .await?
            .iter()
            .map(tab_row)
            .collect()
    }

    async fn find_radio_group(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        recipient_id: u32,
        group_name: &str,
        document_id: u32,
        kind: EnvelopeKind,
    ) -> Result<Option<TabRow>, StoreError> {
        // `->>` gives the stored text; `=` under the default (deterministic)
        // collation compares it with the bound text byte for byte.
        visible_query(
            format!(
                r#"SELECT {TAB_COLUMNS} FROM tab t JOIN envelope e ON e.id = t.envelope_id
                   WHERE {VISIBLE} AND t.recipient_id = $6 AND t.tab_type = $7
                     AND t.document_id = $8 AND t.props->>'groupName' = $9
                   ORDER BY t.seq, t.tab_id COLLATE "C" LIMIT 1"#
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(u32_to_i32(recipient_id)?)
        .bind(TabType::RadioGroup.type_name())
        .bind(u32_to_i32(document_id)?)
        .bind(group_name.to_owned())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(tab_row)
        .transpose()
    }

    async fn insert_tab(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        t: &TabRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        check_envelope(t.envelope_id, envelope)?;
        check_tab_row(t)?;
        let (origin, source, transform) = t.origin.to_db();
        let pos = t.position;
        let done = visible_query(
            format!(
                "INSERT INTO tab (envelope_id, tab_id, recipient_id, tab_type, parent_tab_id,
                                  origin, anchor_source_id, transform_document_id, document_id,
                                  page, x, y, width, height, label, value, locked, required,
                                  tab_order, props, seq)
                 SELECT e.id, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19,
                        $20, $21, $22, $23, $24,
                        (SELECT coalesce(max(s.seq), 0) + 1 FROM tab s WHERE s.envelope_id = e.id)
                 FROM envelope e
                 WHERE {VISIBLE}
                   AND ($9::text IS NULL
                        OR EXISTS (SELECT 1 FROM tab g
                                   WHERE g.tab_id = $9 AND g.envelope_id = e.id
                                     AND g.tab_type = $25 AND g.recipient_id = $7
                                     AND g.document_id = $13))"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(t.tab_id.to_string())
        .bind(u32_to_i32(t.recipient_id)?)
        .bind(t.tab_type.as_str())
        .bind(t.parent_tab_id.map(|p| p.to_string()))
        .bind(origin)
        .bind(source)
        .bind(opt_i32(transform)?)
        .bind(opt_i32(t.document_id)?)
        .bind(opt_i32(pos.map(|p| p.page))?)
        .bind(pos.map(|p| p.x))
        .bind(pos.map(|p| p.y))
        .bind(opt_i32(pos.map(|p| p.width))?)
        .bind(opt_i32(pos.map(|p| p.height))?)
        .bind(t.label.clone())
        .bind(t.value.clone())
        .bind(t.locked)
        .bind(t.required)
        .bind(opt_i32(t.tab_order)?)
        .bind(Json(props_to_json(&t.props)?))
        // A radio's group is a radio group of the same recipient, on the
        // same document.
        .bind(TabType::RadioGroup.type_name())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn update_tab(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        t: &TabRow,
        detach: Detach,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        check_envelope(t.envelope_id, envelope)?;
        check_tab_row(t)?;
        let detaching = matches!(detach, Detach::Yes { .. });
        // The source this tab was placed from, read before the statement
        // that detaches it.
        let source: Option<String> = if detaching {
            visible_query(
                format!(
                    "SELECT t.anchor_source_id FROM tab t JOIN envelope e ON e.id = t.envelope_id
                     WHERE {VISIBLE} AND t.tab_id = $6 AND t.origin = 'anchor'"
                ),
                account,
                envelope,
                viewer,
                kind,
            )
            .bind(t.tab_id.to_string())
            .fetch_optional(&mut *self.tx)
            .await?
            .map(|r| r.try_get("anchor_source_id"))
            .transpose()?
        } else {
            None
        };
        let pos = t.position;
        let done = visible_query(
            format!(
                "UPDATE tab SET
                    document_id = $6, page = $7, x = $8, y = $9, width = $10, height = $11,
                    label = $12, value = $13, locked = $14, required = $15, tab_order = $16,
                    props = $17,
                    origin = CASE WHEN $18 AND origin = 'anchor' THEN 'fixed' ELSE origin END,
                    anchor_source_id = CASE WHEN $18 AND origin = 'anchor' THEN NULL
                                            ELSE anchor_source_id END
                 WHERE envelope_id = $2 AND tab_id = $19
                   AND tab_type = $20 AND parent_tab_id IS NOT DISTINCT FROM $21::text
                   AND recipient_id = $22
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = tab.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(opt_i32(t.document_id)?)
        .bind(opt_i32(pos.map(|p| p.page))?)
        .bind(pos.map(|p| p.x))
        .bind(pos.map(|p| p.y))
        .bind(opt_i32(pos.map(|p| p.width))?)
        .bind(opt_i32(pos.map(|p| p.height))?)
        .bind(t.label.clone())
        .bind(t.value.clone())
        .bind(t.locked)
        .bind(t.required)
        .bind(opt_i32(t.tab_order)?)
        .bind(Json(props_to_json(&t.props)?))
        .bind(detaching)
        .bind(t.tab_id.to_string())
        // Only a stored row of the caller's shape: a row of another type,
        // group or recipient changes nothing.
        .bind(t.tab_type.as_str())
        .bind(t.parent_tab_id.map(|p| p.to_string()))
        .bind(u32_to_i32(t.recipient_id)?)
        .execute(&mut *self.tx)
        .await?
        .rows_affected()
            == 1;
        if let (true, Detach::Yes { new_source_id }, Some(old)) = (done, detach, source) {
            // The detached tab held its source's ID: the source and its
            // other placed tabs take the new one, so no detached tab shares
            // an ID with a source.
            let mut now = old.clone();
            if old == t.tab_id.to_string() {
                now = new_source_id.to_string();
                sqlx::query(
                    "UPDATE tab_anchor SET source_id = $1 WHERE envelope_id = $2 AND source_id = $3",
                )
                .bind(&now)
                .bind(envelope.to_string())
                .bind(&old)
                .execute(&mut *self.tx)
                .await?;
                sqlx::query(
                    "UPDATE tab SET anchor_source_id = $1
                     WHERE envelope_id = $2 AND anchor_source_id = $3",
                )
                .bind(&now)
                .bind(envelope.to_string())
                .bind(&old)
                .execute(&mut *self.tx)
                .await?;
            }
            delete_unplaced_source(&mut self.tx, envelope, &now).await?;
        }
        Ok(done)
    }

    async fn move_tab(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        tab_id: TabId,
        recipient_id: u32,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        let done = visible_query(
            format!(
                "UPDATE tab SET recipient_id = $7
                 WHERE envelope_id = $2 AND tab_id = $6 AND origin = 'fixed'
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = tab.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(tab_id.to_string())
        .bind(u32_to_i32(recipient_id)?)
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn delete_tab(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        tab_id: TabId,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        let Some(found) = visible_query(
            format!(
                "SELECT t.parent_tab_id, t.anchor_source_id
                 FROM tab t JOIN envelope e ON e.id = t.envelope_id
                 WHERE {VISIBLE} AND t.tab_id = $6"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(tab_id.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        else {
            return Ok(false);
        };
        let parent: Option<String> = found.try_get("parent_tab_id")?;
        let source: Option<String> = found.try_get("anchor_source_id")?;
        let done = visible_query(
            format!(
                "DELETE FROM tab
                 WHERE envelope_id = $2 AND tab_id = $6
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = tab.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(tab_id.to_string())
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() != 1 {
            return Ok(false);
        }
        if let Some(source) = source {
            delete_unplaced_source(&mut self.tx, envelope, &source).await?;
        }
        if let Some(group) = parent {
            delete_empty_group(&mut self.tx, envelope, group).await?;
        }
        Ok(true)
    }

    async fn delete_placed_tabs(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        placed: Placed,
        kind: EnvelopeKind,
    ) -> Result<u64, StoreError> {
        // A radio group is never anchor-placed (`check_tab_row`); the type
        // test is a second guard, so that `Anchors` never takes a group.
        let (which, document) = match placed {
            Placed::Anchors => ("origin = 'anchor' AND tab_type <> $6", None),
            Placed::Transform(d) => (
                "origin = 'transform' AND transform_document_id = $6",
                Some(u32_to_i32(d)?),
            ),
            Placed::AllTransform => ("origin = 'transform'", None),
        };
        let mut q = visible_query(
            format!(
                "DELETE FROM tab
                 WHERE envelope_id = $2 AND {which}
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = tab.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
            kind,
        );
        if placed == Placed::Anchors {
            q = q.bind(TabType::RadioGroup.type_name());
        }
        if let Some(d) = document {
            q = q.bind(d);
        }
        let deleted = q.execute(&mut *self.tx).await?.rows_affected();
        if placed == Placed::Anchors {
            visible_query(
                format!(
                    "UPDATE tab_anchor SET state = 'pending'
                     WHERE envelope_id = $2 AND state <> 'deleted'
                       AND EXISTS (SELECT 1 FROM envelope e
                                   WHERE e.id = tab_anchor.envelope_id AND {VISIBLE})"
                ),
                account,
                envelope,
                viewer,
                kind,
            )
            .execute(&mut *self.tx)
            .await?;
        }
        Ok(deleted)
    }

    async fn anchor_sources(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Vec<AnchorSourceRow>, StoreError> {
        visible_query(
            format!(
                r#"SELECT {SOURCE_COLUMNS}
                   FROM tab_anchor s JOIN envelope e ON e.id = s.envelope_id
                   WHERE {VISIBLE}
                   ORDER BY s.source_id COLLATE "C""#
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(source_row)
        .collect()
    }

    async fn insert_anchor_source(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        s: &AnchorSourceRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        check_envelope(s.envelope_id, envelope)?;
        let done = visible_query(
            format!(
                "INSERT INTO tab_anchor (envelope_id, source_id, recipient_id, group_tab_id,
                                         tab_type, anchor, fields, state)
                 SELECT e.id, $6, $7, $8, $9, $10, $11, $12
                 FROM envelope e
                 WHERE {VISIBLE}
                   AND ($8::text IS NULL
                        OR EXISTS (SELECT 1 FROM tab g
                                   WHERE g.tab_id = $8 AND g.envelope_id = e.id
                                     AND g.tab_type = $13))"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(s.source_id.to_string())
        .bind(u32_to_i32(s.recipient_id)?)
        .bind(s.group_tab_id.map(|g| g.to_string()))
        .bind(s.tab_type.as_str())
        .bind(Json(anchor_to_json(&s.anchor)))
        .bind(Json(fields_to_json(&s.fields)?))
        .bind(s.state.as_str())
        // A source's group is a radio group.
        .bind(TabType::RadioGroup.type_name())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn update_anchor_source(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        source_id: TabId,
        s: &AnchorSourceRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        check_envelope(s.envelope_id, envelope)?;
        let done = visible_query(
            format!(
                "UPDATE tab_anchor SET fields = $6
                 WHERE envelope_id = $2 AND source_id = $7 AND state <> 'deleted'
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = tab_anchor.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(Json(fields_to_json(&s.fields)?))
        .bind(source_id.to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn delete_anchor_source(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        source_id: TabId,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        let Some(found) = visible_query(
            format!(
                "SELECT s.group_tab_id FROM tab_anchor s JOIN envelope e ON e.id = s.envelope_id
                 WHERE {VISIBLE} AND s.source_id = $6 AND s.state = 'pending'"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(source_id.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        else {
            return Ok(false);
        };
        let group: Option<String> = found.try_get("group_tab_id")?;
        let done = sqlx::query(
            "UPDATE tab_anchor SET state = 'deleted'
             WHERE envelope_id = $1 AND source_id = $2 AND state = 'pending'",
        )
        .bind(envelope.to_string())
        .bind(source_id.to_string())
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() != 1 {
            return Ok(false);
        }
        if let Some(group) = group {
            delete_empty_group(&mut self.tx, envelope, group).await?;
        }
        Ok(true)
    }

    async fn set_anchor_source_state(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        source_id: TabId,
        state: SourceState,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        let done = visible_query(
            format!(
                "UPDATE tab_anchor SET state = $6
                 WHERE envelope_id = $2 AND source_id = $7 AND state <> 'deleted'
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = tab_anchor.envelope_id AND {VISIBLE})"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(state.as_str())
        .bind(source_id.to_string())
        .execute(&mut *self.tx)
        .await?;
        let done = done.rows_affected() == 1;
        if done && state == SourceState::Absent {
            let group: Option<String> = sqlx::query_scalar(
                "SELECT group_tab_id FROM tab_anchor WHERE envelope_id = $1 AND source_id = $2",
            )
            .bind(envelope.to_string())
            .bind(source_id.to_string())
            .fetch_one(&mut *self.tx)
            .await?;
            if let Some(group) = group {
                delete_empty_group(&mut self.tx, envelope, group).await?;
            }
        }
        Ok(done)
    }

    async fn take_derived_blobs(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        derived: Derived,
        kind: EnvelopeKind,
    ) -> Result<Vec<BlobMeta>, StoreError> {
        // The lock first: an image insert holding the row `FOR SHARE`
        // commits before this returns, and its row is seen below; one that
        // comes later waits, then finds its blob no longer current.
        if !document_visible(
            &mut self.tx,
            account,
            viewer,
            envelope,
            document_id,
            true,
            kind,
        )
        .await?
        {
            return Ok(Vec::new());
        }
        let doc = u32_to_i32(document_id)?;
        let mut taken = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {BLOB_COLUMNS}
               FROM page_image i JOIN blob b ON b.id = i.blob_id AND b.account_id = $1
               WHERE i.envelope_id = $2 AND i.document_id = $3
               ORDER BY i.rendered_blob_id COLLATE "C", i.page, i.width"#
        )))
        .bind(account.to_string())
        .bind(envelope.to_string())
        .bind(doc)
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(blob_row)
        .collect::<Result<Vec<_>, _>>()?;
        sqlx::query("DELETE FROM page_image WHERE envelope_id = $1 AND document_id = $2")
            .bind(envelope.to_string())
            .bind(doc)
            .execute(&mut *self.tx)
            .await?;
        for m in &taken {
            delete_blob_row(&mut self.tx, account, m.id).await?;
        }
        if derived == Derived::All {
            let working = sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {BLOB_COLUMNS}
                 FROM document d JOIN blob b ON b.id = d.working_blob_id AND b.account_id = $1
                 WHERE d.envelope_id = $2 AND d.document_id = $3"
            )))
            .bind(account.to_string())
            .bind(envelope.to_string())
            .bind(doc)
            .fetch_optional(&mut *self.tx)
            .await?
            .as_ref()
            .map(blob_row)
            .transpose()?;
            if let Some(w) = working {
                sqlx::query(
                    "UPDATE document SET working_blob_id = NULL
                     WHERE envelope_id = $1 AND document_id = $2",
                )
                .bind(envelope.to_string())
                .bind(doc)
                .execute(&mut *self.tx)
                .await?;
                delete_blob_row(&mut self.tx, account, w.id).await?;
                taken.push(w);
            }
        }
        Ok(taken)
    }

    async fn page_image(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        rendered_blob: BlobId,
        page: u32,
        width: u32,
        kind: EnvelopeKind,
    ) -> Result<Option<PageImageRow>, StoreError> {
        visible_query(
            format!(
                "SELECT {IMAGE_COLUMNS}
                 FROM page_image i JOIN envelope e ON e.id = i.envelope_id
                 WHERE {VISIBLE} AND i.rendered_blob_id = $6 AND i.page = $7 AND i.width = $8"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(rendered_blob.to_string())
        .bind(u32_to_i32(page)?)
        .bind(u32_to_i32(width)?)
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(image_row)
        .transpose()
    }

    async fn insert_page_image_if_current(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        image: &PageImageRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        check_envelope(image.envelope_id, envelope)?;
        // The `EXISTS` locks the document row `FOR SHARE`: it waits for a
        // preparation or document write that holds it, then checks that
        // writer's row.
        let done = visible_query(
            format!(
                "INSERT INTO page_image (envelope_id, document_id, rendered_blob_id, page, width,
                                         height, blob_id)
                 SELECT e.id, $6, $7, $8, $9, $10, $11
                 FROM envelope e
                 WHERE {VISIBLE}
                   AND EXISTS (SELECT 1 FROM document d
                               WHERE d.envelope_id = $2 AND d.document_id = $6
                                 AND coalesce(d.working_blob_id, d.blob_id) = $7
                                 AND d.blob_id <> $11
                                 AND d.working_blob_id IS DISTINCT FROM $11
                               FOR SHARE)
                   AND EXISTS (SELECT 1 FROM blob b WHERE b.id = $11 AND b.account_id = $1)
                 ON CONFLICT DO NOTHING"
            ),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(u32_to_i32(image.document_id)?)
        .bind(image.rendered_blob_id.to_string())
        .bind(u32_to_i32(image.page)?)
        .bind(u32_to_i32(image.width)?)
        .bind(u32_to_i32(image.height)?)
        .bind(image.blob_id.to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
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
        let mut metas = sqlx::query(sqlx::AssertSqlSafe(format!(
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
        // The sources of converted and HTML-source documents.
        metas.extend(
            blob_metas(
                &mut self.tx,
                format!(
                    "SELECT {BLOB_COLUMNS}
                     FROM document d
                     JOIN envelope e ON e.id = d.envelope_id
                     JOIN blob b ON b.id = d.source_blob_id AND b.account_id = e.account_id
                     WHERE e.account_id = $1 AND e.id = $2
                     ORDER BY d.document_id"
                ),
                account,
                envelope,
            )
            .await?,
        );
        // The documents' working copies and cached page images, read after
        // the documents' lock (the lock order of `take_derived_blobs`): an
        // image insert racing the purge committed first and is seen here,
        // or waits and then finds its document gone.
        metas.extend(
            blob_metas(
                &mut self.tx,
                format!(
                    "SELECT {BLOB_COLUMNS}
                     FROM document d
                     JOIN envelope e ON e.id = d.envelope_id
                     JOIN blob b ON b.id = d.working_blob_id AND b.account_id = e.account_id
                     WHERE e.account_id = $1 AND e.id = $2
                     ORDER BY d.document_id"
                ),
                account,
                envelope,
            )
            .await?,
        );
        metas.extend(
            blob_metas(
                &mut self.tx,
                format!(
                    r#"SELECT {BLOB_COLUMNS}
                       FROM page_image i
                       JOIN envelope e ON e.id = i.envelope_id
                       JOIN blob b ON b.id = i.blob_id AND b.account_id = e.account_id
                       WHERE e.account_id = $1 AND e.id = $2
                       ORDER BY i.document_id, i.rendered_blob_id COLLATE "C", i.page, i.width"#
                ),
                account,
                envelope,
            )
            .await?,
        );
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
crate::directory::directory_tx!(PgTx, Postgres, |at| at, false);
crate::brands::brand_tx!(PgTx);

crate::identity::identity_tx!(PgTx, PgRow, |at| at, Ok::<_, StoreError>);
crate::provider::provider_tx!(PgTx);
crate::signing_groups::signing_group_tx!(PgTx, " FOR SHARE", " FOR UPDATE", std::convert::identity);

crate::hosted::hosted_tx!(
    PgTx,
    PgRow,
    std::convert::identity,
    Ok::<_, StoreError>,
    " FOR UPDATE"
);
