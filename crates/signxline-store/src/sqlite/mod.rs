//! The SQLite driver: WAL mode, one writer at a time.

mod account_settings;
mod bulk;
mod completion;
mod connect;
mod seal;
mod signing;
mod workflow;

use std::collections::{BTreeSet, HashSet};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use crate::RightsTx;
use async_trait::async_trait;
use signxline_core::audit::AuditRecord;
use signxline_core::envelope::{EnvelopeStatus, Folder};
use signxline_core::tabs::TabType;
use signxline_core::{
    AccountId, BlobId, EnvelopeId, IntegrationKeyId, JobId, SealedSecret, Secret, TabId, UserId,
};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteRow,
};
use sqlx::{Connection, QueryBuilder, Row, Sqlite, SqliteConnection, Transaction};
use time::OffsetDateTime;
use tokio::sync::{Mutex, OwnedMutexGuard};
use uuid::Uuid;

use crate::envelopes::{
    BLOB_CHECK_CHUNK, PurgeState, actor_from_db, actor_to_db, check_account, check_envelope,
    envelope_kind, envelope_status, folder, purge_cutoff, purge_miss, recipient_kind,
    recipient_status, reflow_from_db, reflow_to_write, source_from_db, u32_from_db, u64_from_db,
    u64_to_db,
};
use crate::jobs::{self, LAST_LEASE_EXPIRED};
use crate::migrate::{self, Applied};
use crate::oauth::{
    check_new_signing_key, code_miss, failures_from_db, hash32, refresh_miss, step_from_db,
    step_to_db, used_code_cutoff,
};
use crate::tabs::{
    anchor_from_json, anchor_to_json, check_pages, check_tab_row, fields_from_json, fields_to_json,
    pages_inserted, prep_error_from_db, props_from_json, props_to_json, rotation_from_db,
    same_pages,
};
use crate::time_text::{format, id, json, parse, to_json};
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
    Migration {
        version: 6,
        name: "pdf_server",
        sql: include_str!("../../migrations/sqlite/0006_pdf_server.sql"),
    },
    Migration {
        version: 7,
        name: "tab_seq",
        sql: include_str!("../../migrations/sqlite/0007_tab_seq.sql"),
    },
    Migration {
        version: 8,
        name: "signing",
        sql: include_str!("../../migrations/sqlite/0008_signing.sql"),
    },
    Migration {
        version: 9,
        name: "seal_keys",
        sql: include_str!("../../migrations/sqlite/0009_seal_keys.sql"),
    },
    Migration {
        version: 10,
        name: "completion",
        sql: include_str!("../../migrations/sqlite/0010_completion.sql"),
    },
    Migration {
        version: 11,
        name: "workflow",
        sql: include_str!("../../migrations/sqlite/0011_workflow.sql"),
    },
    Migration {
        version: 12,
        name: "document_access",
        sql: include_str!("../../migrations/sqlite/0012_document_access.sql"),
    },
    Migration {
        version: 13,
        name: "restricted_delivery",
        sql: include_str!("../../migrations/sqlite/0013_restricted_delivery.sql"),
    },
    Migration {
        version: 14,
        name: "workflow_step",
        sql: include_str!("../../migrations/sqlite/0014_workflow_step.sql"),
    },
    Migration {
        version: 15,
        name: "workflow_due",
        sql: include_str!("../../migrations/sqlite/0015_workflow_due.sql"),
    },
    Migration {
        version: 16,
        name: "notice",
        sql: include_str!("../../migrations/sqlite/0016_notice.sql"),
    },
    Migration {
        version: 17,
        name: "hosted",
        sql: include_str!("../../migrations/sqlite/0017_hosted.sql"),
    },
    Migration {
        version: 18,
        name: "bulk",
        sql: include_str!("../../migrations/sqlite/0018_bulk.sql"),
    },
    Migration {
        version: 19,
        name: "account_settings",
        sql: include_str!("../../migrations/sqlite/0019_account_settings.sql"),
    },
    Migration {
        version: 20,
        name: "console_login",
        sql: include_str!("../../migrations/sqlite/0020_console_login.sql"),
    },
    Migration {
        version: 21,
        name: "console_access",
        sql: include_str!("../../migrations/sqlite/0021_console_access.sql"),
    },
    Migration {
        version: 22,
        name: "console_revision",
        sql: include_str!("../../migrations/sqlite/0022_console_revision.sql"),
    },
    Migration {
        version: 23,
        name: "console_receipt",
        sql: include_str!("../../migrations/sqlite/0023_console_receipt.sql"),
    },
    Migration {
        version: 24,
        name: "console_upload",
        sql: include_str!("../../migrations/sqlite/0024_console_upload.sql"),
    },
    Migration {
        version: 25,
        name: "console_visit",
        sql: include_str!("../../migrations/sqlite/0025_console_visit.sql"),
    },
    Migration {
        version: 26,
        name: "console_exit",
        sql: include_str!("../../migrations/sqlite/0026_console_exit.sql"),
    },
    Migration {
        version: 27,
        name: "templates",
        sql: include_str!("../../migrations/sqlite/0027_templates.sql"),
    },
    Migration {
        version: 28,
        name: "rights",
        sql: include_str!("../../migrations/sqlite/0028_rights.sql"),
    },
    Migration {
        version: 29,
        name: "identity",
        sql: include_str!("../../migrations/sqlite/0029_identity.sql"),
    },
    Migration {
        version: 30,
        name: "reflow",
        sql: include_str!("../../migrations/sqlite/0030_reflow.sql"),
    },
    Migration {
        version: 31,
        name: "brands_groups",
        sql: include_str!("../../migrations/sqlite/0031_brands_groups.sql"),
    },
    Migration {
        version: 32,
        name: "sms",
        sql: include_str!("../../migrations/sqlite/0032_sms.sql"),
    },
    Migration {
        version: 33,
        name: "hosted",
        sql: include_str!("../../migrations/sqlite/0033_hosted.sql"),
    },
    Migration {
        version: 34,
        name: "shared_calls",
        sql: include_str!("../../migrations/sqlite/0034_shared_calls.sql"),
    },
    Migration {
        version: 35,
        name: "members_only_keys",
        sql: include_str!("../../migrations/sqlite/0035_members_only_keys.sql"),
    },
    Migration {
        version: 36,
        name: "group_brands",
        sql: include_str!("../../migrations/sqlite/0036_group_brands.sql"),
    },
    Migration {
        version: 37,
        name: "text_reports",
        sql: include_str!("../../migrations/sqlite/0037_text_reports.sql"),
    },
    Migration {
        version: 38,
        name: "operator",
        sql: include_str!("../../migrations/sqlite/0038_operator.sql"),
    },
    Migration {
        version: 39,
        name: "console_access_at",
        sql: include_str!("../../migrations/sqlite/0039_console_access_at.sql"),
    },
    Migration {
        version: 40,
        name: "reflow_v2",
        sql: include_str!("../../migrations/sqlite/0040_reflow_v2.sql"),
    },
    Migration {
        version: 41,
        name: "account_provider",
        sql: include_str!("../../migrations/sqlite/0041_account_provider.sql"),
    },
    Migration {
        version: 42,
        name: "whatsapp",
        sql: include_str!("../../migrations/sqlite/0042_whatsapp.sql"),
    },
    Migration {
        version: 43,
        name: "trial_hold",
        sql: include_str!("../../migrations/sqlite/0043_trial_hold.sql"),
    },
];

/// Every write takes the database's write lock at once, so two writers
/// queue on `busy_timeout` instead of failing when one upgrades a read.
const BEGIN: &str = "BEGIN IMMEDIATE";
/// A transaction that only reads takes no lock until its first read, and then
/// only a snapshot: in WAL mode it runs beside a writer (#118).
const BEGIN_READ: &str = "BEGIN DEFERRED";

/// How long a statement waits for another process, such as a command of the
/// operator for the server. As long as writers of one process wait for each
/// other: SQLite's waiting is by polling, so under load it takes many tries.
const BUSY_WAIT: Duration = QUEUE_WAIT;
/// How long `migrate` does, for another process that is migrating too.
const MIGRATE_WAIT: Duration = Duration::from_secs(300);

/// How long a write waits for its turn in this process. It ends only a fault,
/// such as a transaction opened by the holder of another.
const QUEUE_WAIT: Duration = Duration::from_secs(60);

pub struct SqliteStore {
    pool: SqlitePool,
    /// Connections with `query_only` set, for [`Store::begin_read`]. None for a
    /// database in memory, whose shared cache locks tables instead of using
    /// WAL: reads there go through `pool` as writes do.
    reads: Option<SqlitePool>,
    /// Writers of this process queue here, first come first served. SQLite's own
    /// waiting is by polling: under load one can lose until its time is up.
    writer: Arc<Mutex<()>>,
}

impl SqliteStore {
    /// Opens `url` (for example `sqlite://data/signxline.db?mode=rwc`) with
    /// `journal_mode=WAL`, `foreign_keys=ON` and a `busy_timeout` of `BUSY_WAIT`.
    pub async fn open(url: &str) -> Result<SqliteStore, StoreError> {
        SqliteStore::open_with(url, BUSY_WAIT).await
    }

    /// As [`SqliteStore::open`], with `wait` for the `busy_timeout`.
    async fn open_with(url: &str, wait: Duration) -> Result<SqliteStore, StoreError> {
        let options = SqliteConnectOptions::from_str(url)
            .map_err(|_| StoreError::Db("invalid SQLite store url".into()))?
            .collation("directory_lower", |a, b| {
                a.to_lowercase().cmp(&b.to_lowercase())
            })
            .collation("directory_search", |a, b| {
                // Order by the needle and whether the value contains it.
                fn key(s: &str) -> (&str, bool) {
                    let (needle, value) = s.split_once('\0').unwrap_or_default();
                    (needle, value.to_lowercase().contains(needle))
                }
                key(a).cmp(&key(b))
            })
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .busy_timeout(wait);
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
                Err(e) => {
                    let file = options.get_filename().display();
                    return Err(StoreError::Db(format!("cannot open {file}: {e}")));
                }
            }
        };
        // A write in a read transaction then fails at once with
        // SQLITE_READONLY instead of waiting for the lock.
        let in_memory = url.contains(":memory:") || url.contains("mode=memory");
        let reads = (!in_memory).then(|| {
            SqlitePoolOptions::new().connect_lazy_with(options.clone().pragma("query_only", "ON"))
        });
        Ok(SqliteStore {
            pool,
            reads,
            writer: Arc::default(),
        })
    }

    /// The right to write, until it is dropped. Take it before a connection, so
    /// that those who wait leave the pool to the others.
    async fn turn(&self) -> Result<OwnedMutexGuard<()>, StoreError> {
        tokio::time::timeout(QUEUE_WAIT, self.writer.clone().lock_owned())
            .await
            .map_err(|_| StoreError::Db("another write of this process doesn't end".into()))
    }

    async fn migrate_on(
        conn: &mut SqliteConnection,
        migrations: &[Migration],
    ) -> Result<u32, StoreError> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS schema_migration (
                version INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                checksum TEXT NOT NULL,
                applied_at TEXT NOT NULL
            )",
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS schema_support (
                version INTEGER PRIMARY KEY,
                oldest_server INTEGER NOT NULL
            )",
        )
        .execute(&mut *conn)
        .await?;
        let applied = Self::applied(&mut *conn).await?;
        migrate::check(&applied, migrations)?;
        let db = applied.iter().map(|a| a.version).max().unwrap_or(0);
        let mut count = 0;
        for m in migrate::pending(migrations, db) {
            let mut tx = conn.begin_with(BEGIN).await?;
            // Another process may have applied it since the check, or another one
            // of this number.
            let applied = Self::applied(&mut tx).await?;
            migrate::check(&applied, migrations)?;
            if applied.iter().any(|a| a.version >= m.version) {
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
            sqlx::query("INSERT INTO schema_support (version, oldest_server) VALUES (?, ?)")
                .bind(m.version)
                .bind(m.oldest_server())
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            count += 1;
        }
        Ok(count)
    }

    async fn applied(conn: &mut SqliteConnection) -> Result<Vec<Applied>, StoreError> {
        let has = |table| {
            sqlx::query_scalar::<_, String>(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?",
            )
            .bind(table)
        };
        if has("schema_migration")
            .fetch_optional(&mut *conn)
            .await?
            .is_none()
        {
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
        if has("schema_support")
            .fetch_optional(&mut *conn)
            .await?
            .is_some()
        {
            let support = sqlx::query_as("SELECT version, oldest_server FROM schema_support")
                .fetch_all(&mut *conn)
                .await?;
            migrate::with_support(&mut applied, &support);
        }
        Ok(applied)
    }
}

#[async_trait]
impl Store for SqliteStore {
    async fn seal_authority(
        &self,
        id: signxline_core::SealAuthorityId,
    ) -> Result<Option<crate::SealAuthority>, StoreError> {
        let sql = format!(
            "SELECT {} FROM seal_authority WHERE id = ?1",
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
        Driver::Sqlite
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    async fn check_schema(&self, migrations: &[Migration]) -> Result<SchemaState, StoreError> {
        let mut conn = self.pool.acquire().await?;
        migrate::check(&Self::applied(&mut conn).await?, migrations)
    }

    async fn migrate_with(&self, migrations: &[Migration]) -> Result<u32, StoreError> {
        // SQLite's lock isn't fair: a second process that migrates can miss its
        // turn until the first has applied everything, which on a busy disk
        // takes longer than a write may wait.
        // A connection of its own, so that the longer wait never gets into the pool.
        let options = self.pool.connect_options();
        let options = (*options).clone().busy_timeout(MIGRATE_WAIT);
        let mut conn = SqliteConnection::connect_with(&options).await?;
        let done = Self::migrate_on(&mut conn, migrations).await;
        conn.close().await?;
        done
    }

    async fn begin(&self) -> Result<Box<dyn Tx + '_>, StoreError> {
        let turn = self.turn().await?;
        Ok(Box::new(SqliteTx {
            locks: Default::default(),
            tx: self.pool.begin_with(BEGIN).await?,
            _turn: Some(turn),
        }))
    }

    async fn begin_read(&self) -> Result<Box<dyn Tx + '_>, StoreError> {
        let Some(reads) = &self.reads else {
            return self.begin().await;
        };
        Ok(Box::new(SqliteTx {
            locks: Default::default(),
            tx: reads.begin_with(BEGIN_READ).await?,
            _turn: None,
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
        let _turn = self.turn().await?;
        let mut tx = self.pool.begin_with(BEGIN).await?;
        // After the wait, so that the lease has its whole length.
        let now = millis(OffsetDateTime::now_utc());
        sqlx::query(
            "UPDATE job SET status = 'failed', locked_by = NULL, locked_until = NULL,
                last_error = ?
             WHERE status = 'running' AND locked_until < ? AND attempts >= max_attempts
               AND NOT EXISTS (SELECT 1 FROM schema_support WHERE oldest_server > ?)",
        )
        .bind(LAST_LEASE_EXPIRED)
        .bind(now)
        .bind(migrate::latest(MIGRATIONS))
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
                  AND NOT EXISTS (SELECT 1 FROM schema_support WHERE oldest_server > ?7)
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
        .bind(migrate::latest(MIGRATIONS))
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let mut jobs = rows.iter().map(job_row).collect::<Result<Vec<_>, _>>()?;
        jobs.sort_by_key(|j| (j.run_at, j.id));
        Ok(jobs)
    }

    async fn heartbeat(&self, id: JobId, token: &str, lease: Duration) -> Result<(), StoreError> {
        let _turn = self.turn().await?;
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
        let _turn = self.turn().await?;
        let done = sqlx::query(
            "UPDATE job SET status = 'done', payload = CASE WHEN kind IN ('invite_user','signup_request','signup_mail') THEN '{}' ELSE payload END, locked_by = NULL, locked_until = NULL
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
        let _turn = self.turn().await?;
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
            "SELECT {JOB_COLUMNS} FROM job WHERE id = ?"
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
            sqlx::query_scalar("SELECT frame_ancestors FROM recipient_view WHERE token_hash = ?1")
                .bind(token_hash.to_vec())
                .fetch_optional(&self.pool)
                .await?;
        stored.map_or(Ok(Vec::new()), |s| json(&s))
    }

    async fn session_frame_ancestors(&self, session: Uuid) -> Result<Vec<String>, StoreError> {
        let stored: Option<String> = sqlx::query_scalar(
            "SELECT v.frame_ancestors
             FROM signing_session s JOIN recipient_view v ON v.token_hash = s.view_hash
             WHERE s.id = ?1",
        )
        .bind(session.to_string())
        .fetch_optional(&self.pool)
        .await?;
        stored.map_or(Ok(Vec::new()), |s| json(&s))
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
    locks: crate::rights::Locks,
    tx: Transaction<'static, Sqlite>,
    /// Last, so that it outlives the transaction. None for one that only reads.
    _turn: Option<OwnedMutexGuard<()>>,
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
        status: crate::MemberStatus::parse(&r.try_get::<String, _>("status")?)?,
        profile: crate::Profile::read(
            r.try_get("profile_id")?,
            r.try_get("builtin")?,
            json(&r.try_get::<String, _>("settings")?)?,
        )?,
        added_at: r
            .try_get::<Option<String>, _>("added_at")?
            .as_deref()
            .map(parse)
            .transpose()?,
        closed_at: r
            .try_get::<Option<String>, _>("closed_at")?
            .as_deref()
            .map(parse)
            .transpose()?,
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
    "id, account_id, name, redirect_uris, allowed_scopes, created_at, disabled, members_only";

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

const VISIT_COLUMNS: &str =
    "id, secret_hash, issuer_id, client_id, account_id, kind, target_id, settings, return_url,
     start_step, current_step, started_at, last_active_at";

fn console_visit_row(r: &SqliteRow) -> Result<crate::ConsoleVisit, StoreError> {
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
        started_at: from_millis(r.try_get("started_at")?)?,
        last_active_at: from_millis(r.try_get("last_active_at")?)?,
    })
}

fn integration_key_row(r: &SqliteRow) -> Result<IntegrationKey, StoreError> {
    Ok(IntegrationKey {
        id: id(&r.try_get::<String, _>("id")?)?,
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        name: r.try_get("name")?,
        redirect_uris: json(&r.try_get::<String, _>("redirect_uris")?)?,
        allowed_scopes: json(&r.try_get::<String, _>("allowed_scopes")?)?,
        created_at: from_millis(r.try_get("created_at")?)?,
        disabled: r.try_get("disabled")?,
        members_only: r.try_get("members_only")?,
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
     expires_at, force_login_at";

const AUTH_CODE_COLUMNS: &str =
    "code_hash, integration_key_id, user_id, redirect_uri, scopes, code_challenge,
     refresh_family_id, expires_at";

const REFRESH_TOKEN_COLUMNS: &str =
    "token_hash, family_id, integration_key_id, user_id, scopes, expires_at";

const LOGIN_SESSION_COLUMNS: &str =
    "session_hash, user_id, created_at, expires_at, totp_passed, totp_failures";

fn auth_request_row(r: &SqliteRow) -> Result<AuthRequest, StoreError> {
    Ok(AuthRequest {
        force_login_at: opt_time(r, "force_login_at")?,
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
                       AND o.number=COALESCE(r.primary_number, r.additional_phone ->> 'e164')) THEN 'optedout'
     WHEN e.text_count >= 50 THEN 'limitreached' END AS text_status";

/// In [`Tx::update_recipient`]: the stored recipient has the new address and
/// client user ID, so a link stays good.
const SAME_WAY_IN: &str =
    "recipient.primary_number IS new.primary_number AND (recipient.primary_number IS NOT NULL OR COALESCE(recipient.host_email, recipient.email) = COALESCE(new.host_email, new.email))
     AND recipient.signing_group_id IS new.signing_group_id AND recipient.client_user_id IS new.client_user_id
     AND recipient.host_user_id IS new.host_user_id AND recipient.host_name IS new.host_name
     AND recipient.host_email IS new.host_email";

/// There too: a session or a view stays good.
const SAME_AUTH: &str = "recipient.name = new.name AND recipient.primary_number IS new.primary_number AND (recipient.primary_number IS NOT NULL OR recipient.email = new.email) AND recipient.check_key IS new.check_key
     AND recipient.signing_group_id IS new.signing_group_id AND recipient.client_user_id IS new.client_user_id
     AND recipient.access_code_hash IS new.access_code_hash
     AND recipient.host_user_id IS new.host_user_id AND recipient.host_name IS new.host_name
     AND recipient.host_email IS new.host_email";

const CUSTOM_FIELD_COLUMNS: &str =
    "c.envelope_id, c.field_id, c.kind, c.name, c.value, c.show, c.required, c.list_items";

const AUDIT_COLUMNS: &str = "a.account_id, a.envelope_id, a.seq, a.at, a.actor_kind,
     a.actor_user_id, a.actor_name, a.action, a.details, a.client_ip, a.envelope_status,
     a.prev_hash, a.hash";

const BLOB_COLUMNS: &str = "b.id, b.account_id, b.sha256, b.size, b.content_type,
     b.wrapped_dek, b.storage_key, b.created_at";

/// The envelope `e` is the account's and visible to the viewer: its sender,
/// or an admin. [`bind_visible`] binds its four parameters, in this order.
const VISIBLE: &str =
    "e.account_id = ? AND e.id = ? AND (? OR e.sender_user_id = ?) AND e.kind = ?";

type SqliteQuery<'q> = sqlx::query::Query<'q, Sqlite, <Sqlite as sqlx::Database>::Arguments>;

/// Binds the parameters of [`VISIBLE`].
fn bind_visible<'q>(
    q: SqliteQuery<'q>,
    account: AccountId,
    envelope: EnvelopeId,
    viewer: &Viewer,
    kind: EnvelopeKind,
) -> SqliteQuery<'q> {
    q.bind(account.to_string())
        .bind(envelope.to_string())
        .bind(viewer.is_admin())
        .bind(viewer.owner.to_string())
        .bind(kind.as_str())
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
        brand: crate::brands::parse(r.try_get("brand_id")?)?,
        brand_locked: r.try_get("brand_lock")?,
        id: id(&r.try_get::<String, _>("id")?)?,
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        sender_user_id: id(&r.try_get::<String, _>("sender_user_id")?)?,
        status: envelope_status(&r.try_get::<String, _>("status")?)?,
        kind: envelope_kind(&r.try_get::<String, _>("kind")?)?,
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
        reflow: reflow_settings(r)?.map(|settings| crate::DocumentReflow {
            settings,
            document: None,
        }),
    })
}

/// The reflow settings of a row with [`DOCUMENT_COLUMNS`].
fn reflow_settings(r: &SqliteRow) -> Result<Option<crate::ReflowSettings>, StoreError> {
    reflow_from_db(
        r.try_get("reflow_kind")?,
        r.try_get("reflow_max_screen_width")?,
        r.try_get("reflow_toggle")?,
        r.try_get("reflow_header_label")?,
        r.try_get("reflow_remove_empty_tags")?,
    )
}

fn recipient_row(r: &SqliteRow) -> Result<RecipientRow, StoreError> {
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
        role_name: r.try_get("role_name")?,
        template_required: r.try_get("template_required")?,
        email_body: r.try_get("email_body")?,
        status: recipient_status(&r.try_get::<String, _>("status")?)?,
        sent_at: opt_time(r, "sent_at")?,
        delivered_at: opt_time(r, "delivered_at")?,
        completed_at: opt_time(r, "completed_at")?,
        declined_at: opt_time(r, "declined_at")?,
        auth_version: u32_from_db(r.try_get("auth_version")?)?,
        link_version: u32_from_db(r.try_get("link_version")?)?,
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
                    handed_at: opt_time(r, "handed_at")?,
                    confirmed_at: opt_time(r, "guest_confirmed_at")?,
                })
            })
            .transpose()?,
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

fn template_row(r: &SqliteRow) -> Result<TemplateRow, StoreError> {
    Ok(TemplateRow {
        envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
        name: r.try_get("name")?,
        description: r.try_get("description")?,
        changed_by: id(&r.try_get::<String, _>("changed_by")?)?,
        changed_at: from_millis(r.try_get("changed_at")?)?,
        last_used_at: opt_time(r, "last_used_at")?,
    })
}

fn audit_row(r: &SqliteRow) -> Result<AuditEventRow, StoreError> {
    Ok(AuditEventRow {
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        record: AuditRecord {
            envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
            seq: u64_from_db(r.try_get("seq")?)?,
            at: from_millis(r.try_get("at")?)?,
            actor: actor_from_db(
                r.try_get("actor_kind")?,
                r.try_get("actor_user_id")?,
                r.try_get("actor_name")?,
            )?,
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
    kind: EnvelopeKind,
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
        kind,
    )
    .bind(i64::from(document_id))
    .fetch_optional(&mut *conn)
    .await?
    .as_ref()
    .map(blob_row)
    .transpose()
}

/// The `blob` row of the document's source, if it has one.
async fn document_source_blob(
    conn: &mut SqliteConnection,
    account: AccountId,
    viewer: &Viewer,
    envelope: EnvelopeId,
    document_id: u32,
    kind: EnvelopeKind,
) -> Result<Option<BlobMeta>, StoreError> {
    bind_visible(
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {BLOB_COLUMNS}
             FROM document d
             JOIN envelope e ON e.id = d.envelope_id
             JOIN blob b ON b.id = d.source_blob_id AND b.account_id = e.account_id
             WHERE {VISIBLE} AND d.document_id = ?"
        ))),
        account,
        envelope,
        viewer,
        kind,
    )
    .bind(i64::from(document_id))
    .fetch_optional(&mut *conn)
    .await?
    .as_ref()
    .map(blob_row)
    .transpose()
}

/// Binds a document's six reflow columns, in their order, or six NULLs.
fn bind_reflow<'q>(
    q: SqliteQuery<'q>,
    reflow: Option<(&crate::ReflowSettings, &[u8])>,
) -> SqliteQuery<'q> {
    let (s, doc) = match reflow {
        Some((s, doc)) => (Some(s), Some(doc.to_vec())),
        None => (None, None),
    };
    q.bind(s.map(|s| s.kind.as_str()))
        .bind(doc)
        .bind(s.and_then(|s| s.max_screen_width).map(i64::from))
        .bind(s.and_then(|s| s.toggle))
        .bind(s.and_then(|s| s.header_label.clone()))
        .bind(s.and_then(|s| s.remove_empty_tags.clone()))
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
        .push_bind(viewer.is_admin())
        .push(" OR sender_user_id = ")
        .push_bind(viewer.owner.to_string())
        .push(") AND kind = ")
        .push_bind(f.kind.as_str());
    if let Some(from) = f.from {
        q.push(" AND ")
            .push(f.list_time())
            .push(" >= ")
            .push_bind(millis(from));
    }
    if let Some(to) = f.to {
        q.push(" AND ")
            .push(f.list_time())
            .push(" < ")
            .push_bind(millis(to));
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
                    " AND sender_user_id IN (SELECT u.id FROM app_user u WHERE lower(u.email) = ",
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
/// databases.
fn push_template_where(
    q: &mut QueryBuilder<Sqlite>,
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
        q.push(" AND instr(lower(t.name), lower(")
            .push_bind(search.clone())
            .push(")) > 0");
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
    conn: &mut SqliteConnection,
    envelope: EnvelopeId,
    source: &str,
) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE tab_anchor SET state = 'deleted'
         WHERE envelope_id = ? AND source_id = ? AND state <> 'deleted'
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
    conn: &mut SqliteConnection,
    envelope: EnvelopeId,
    group: String,
) -> Result<(), StoreError> {
    sqlx::query(
        "DELETE FROM tab
         WHERE envelope_id = ? AND tab_id = ? AND tab_type = ?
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

fn opt_u32(r: &SqliteRow, column: &str) -> Result<Option<u32>, StoreError> {
    r.try_get::<Option<i64>, _>(column)?
        .map(u32_from_db)
        .transpose()
}

fn opt_id<T: FromStr>(r: &SqliteRow, column: &str) -> Result<Option<T>, StoreError> {
    r.try_get::<Option<String>, _>(column)?
        .as_deref()
        .map(id)
        .transpose()
}

fn envelope_prep_row(r: &SqliteRow) -> Result<EnvelopePrepRow, StoreError> {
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

fn document_prep_row(r: &SqliteRow) -> Result<DocumentPrepRow, StoreError> {
    Ok(DocumentPrepRow {
        document_id: u32_from_db(r.try_get("document_id")?)?,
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

fn page_row(r: &SqliteRow) -> Result<PageRow, StoreError> {
    Ok(PageRow {
        document_id: u32_from_db(r.try_get("document_id")?)?,
        page: u32_from_db(r.try_get("page")?)?,
        page_id: id(&r.try_get::<String, _>("page_id")?)?,
        width: r.try_get("width")?,
        height: r.try_get("height")?,
        rotation: rotation_from_db(r.try_get("rotation")?)?,
    })
}

fn tab_row(r: &SqliteRow) -> Result<TabRow, StoreError> {
    Ok(TabRow {
        envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
        tab_id: id(&r.try_get::<String, _>("tab_id")?)?,
        recipient_id: u32_from_db(r.try_get("recipient_id")?)?,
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
        props: props_from_json(&json(&r.try_get::<String, _>("props")?)?)?,
        seq: u64_from_db(r.try_get("seq")?)?,
    })
}

fn source_row(r: &SqliteRow) -> Result<AnchorSourceRow, StoreError> {
    Ok(AnchorSourceRow {
        envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
        source_id: id(&r.try_get::<String, _>("source_id")?)?,
        recipient_id: u32_from_db(r.try_get("recipient_id")?)?,
        group_tab_id: opt_id(r, "group_tab_id")?,
        tab_type: TabKind::parse(&r.try_get::<String, _>("tab_type")?)?,
        anchor: anchor_from_json(&json(&r.try_get::<String, _>("anchor")?)?)?,
        fields: fields_from_json(&json(&r.try_get::<String, _>("fields")?)?)?,
        state: SourceState::parse(&r.try_get::<String, _>("state")?)?,
    })
}

fn image_row(r: &SqliteRow) -> Result<PageImageRow, StoreError> {
    Ok(PageImageRow {
        envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
        document_id: u32_from_db(r.try_get("document_id")?)?,
        rendered_blob_id: id(&r.try_get::<String, _>("rendered_blob_id")?)?,
        page: u32_from_db(r.try_get("page")?)?,
        width: u32_from_db(r.try_get("width")?)?,
        height: u32_from_db(r.try_get("height")?)?,
        blob_id: id(&r.try_get::<String, _>("blob_id")?)?,
    })
}

/// Whether the document exists in the visible envelope.
async fn document_visible(
    conn: &mut SqliteConnection,
    account: AccountId,
    viewer: &Viewer,
    envelope: EnvelopeId,
    document_id: u32,
    kind: EnvelopeKind,
) -> Result<bool, StoreError> {
    Ok(bind_visible(
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT 1 FROM document d JOIN envelope e ON e.id = d.envelope_id
             WHERE {VISIBLE} AND d.document_id = ?"
        ))),
        account,
        envelope,
        viewer,
        kind,
    )
    .bind(i64::from(document_id))
    .fetch_optional(&mut *conn)
    .await?
    .is_some())
}

/// Inserts the page rows of the document. A row that clashes with a stored
/// one is an error, never skipped: no list is stored in part.
async fn insert_page_rows(
    conn: &mut SqliteConnection,
    envelope: EnvelopeId,
    pages: &[PageRow],
) -> Result<u64, StoreError> {
    let mut inserted = 0;
    for p in pages {
        inserted += sqlx::query(
            "INSERT INTO document_page (envelope_id, document_id, page, page_id, width, height,
                                        rotation)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(envelope.to_string())
        .bind(i64::from(p.document_id))
        .bind(i64::from(p.page))
        .bind(p.page_id.to_string())
        .bind(p.width)
        .bind(p.height)
        .bind(i64::from(p.rotation))
        .execute(&mut *conn)
        .await?
        .rows_affected();
    }
    Ok(inserted)
}

/// The meta of each `blob` row the query `sql` selects (its two
/// parameters: the account and the envelope).
async fn blob_metas(
    conn: &mut SqliteConnection,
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

crate::profiles::profile_tx!(SqliteTx);
#[async_trait]
impl RightsTx for SqliteTx {
    fn check_lock(&self, lock: &crate::RightsLock) -> Result<(), StoreError> {
        self.locks.check(lock)
    }
    async fn share_rights(&mut self, account: AccountId) -> Result<crate::RightsLock, StoreError> {
        let lock = self.locks.take(account, false)?;
        sqlx::query("SELECT account_id FROM account_rights WHERE account_id=$1")
            .bind(account.to_string())
            .fetch_one(&mut *self.tx)
            .await?;
        Ok(lock)
    }
    async fn change_rights(&mut self, account: AccountId) -> Result<crate::RightsLock, StoreError> {
        let lock = self.locks.take(account, true)?;
        sqlx::query("SELECT account_id FROM account_rights WHERE account_id=$1")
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
            let settings = json(&r.try_get::<String, _>("settings")?)?;
            rights = rights.union(Rights::of(&settings));
        }
        Ok(Some((rights, suspension)))
    }
    async fn create_account_rights(&mut self, account: AccountId) -> Result<(), StoreError> {
        let account = account.to_string();
        let inserted = sqlx::query(
            "INSERT INTO account_rights (account_id) VALUES (?1) ON CONFLICT DO NOTHING",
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
                 VALUES (?1, ?2, ?3, ?4)",
            )
            .bind(&account)
            .bind(name)
            .bind(builtin.as_str())
            .bind(to_json(&settings))
            .execute(&mut *self.tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO user_group (account_id, name, builtin, profile_id)
             VALUES (?1, 'Everyone', 'everyone', NULL),
                    (?1, 'Administrators', 'administrators',
                     (SELECT id FROM permission_profile WHERE account_id = ?1 AND builtin = 'admin'))",
        )
        .bind(&account).execute(&mut *self.tx).await?;
        Ok(())
    }

    async fn memberships_any_status(
        &mut self,
        user: UserId,
    ) -> Result<Vec<Membership>, StoreError> {
        sqlx::query("SELECT * FROM member_profile WHERE user_id = ?1")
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
        sqlx::query("SELECT * FROM member_profile WHERE account_id = ?1")
            .bind(account.to_string())
            .fetch_all(&mut *self.tx)
            .await?
            .iter()
            .map(membership_row)
            .collect()
    }
}

#[async_trait]
impl Tx for SqliteTx {
    // SQLite already holds the writer lock.
    async fn lock_seed(&mut self) -> Result<(), StoreError> {
        Ok(())
    }
    async fn lock_seed_user(&mut self, _id: UserId) -> Result<(), StoreError> {
        Ok(())
    }
    async fn insert_account(&mut self, a: &Account) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "INSERT INTO account (id, name, wrapped_key, settings, created_at) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(a.id.to_string())
        .bind(&a.name)
        .bind(to_json(&a.wrapped_key))
        .bind(to_json(&a.settings))
        .bind(format(a.created_at))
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
            "INSERT INTO account (id, name, wrapped_key, settings, created_at) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (id) DO UPDATE SET
                name = excluded.name, wrapped_key = excluded.wrapped_key",
        )
        .bind(a.id.to_string())
        .bind(&a.name)
        .bind(to_json(&a.wrapped_key))
        .bind(to_json(&a.settings))
        .bind(format(a.created_at))
        .execute(&mut *self.tx)
        .await?;
        self.create_account_rights(a.id).await?;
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
        let (builtin, id) = m.profile.key();
        sqlx::query(
            "INSERT INTO membership (user_id, account_id, is_default, status, added_at, closed_at, profile_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6,
                 (SELECT id FROM permission_profile WHERE account_id = ?2 AND (builtin = ?7 OR (builtin IS NULL AND id = ?8))))
             ON CONFLICT (user_id, account_id) DO UPDATE SET
                 is_default = excluded.is_default, status = excluded.status, profile_id = excluded.profile_id,
                 added_at = excluded.added_at, closed_at = excluded.closed_at",
        )
        .bind(m.user_id.to_string())
        .bind(m.account_id.to_string())
        .bind(m.is_default)
        .bind(m.status.as_str())
        .bind(m.added_at.map(format)).bind(m.closed_at.map(format))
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
             WHERE m.user_id = ?
             ORDER BY m.is_default DESC, a.name, a.id",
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
            sqlx::query_scalar("SELECT account_id FROM membership WHERE user_id=?1")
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
        sqlx::query("UPDATE membership SET is_default=?3 WHERE user_id=?1 AND account_id=?2")
            .bind(user.to_string())
            .bind(account.to_string())
            .bind(value)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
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
            "INSERT INTO integration_key (id, account_id, name, redirect_uris, allowed_scopes, created_at, disabled, members_only)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(k.id.to_string())
        .bind(k.account_id.to_string())
        .bind(&k.name)
        .bind(to_json(&k.redirect_uris))
        .bind(to_json(&k.allowed_scopes))
        .bind(millis(k.created_at))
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
            "SELECT {INTEGRATION_KEY_COLUMNS} FROM integration_key WHERE id = ?"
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
             WHERE account_id = ? AND disabled = 0 AND NOT EXISTS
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
             WHERE account_id = ? ORDER BY created_at, id"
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
        // A transaction here is the only one that writes.
        self.get_integration_key(key).await
    }

    async fn set_integration_key_disabled(
        &mut self,
        key: IntegrationKeyId,
        disabled: bool,
    ) -> Result<bool, StoreError> {
        let done = sqlx::query("UPDATE integration_key SET disabled = ? WHERE id = ?")
            .bind(disabled)
            .bind(key.to_string())
            .execute(&mut *self.tx)
            .await?;
        if disabled {
            for table in ["console_ticket", "console_visit"] {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DELETE FROM {table} WHERE client_id = ?"
                )))
                .bind(key.to_string())
                .execute(&mut *self.tx)
                .await?;
            }
        }
        Ok(done.rows_affected() == 1)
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

    async fn client_secrets(
        &mut self,
        key: IntegrationKeyId,
    ) -> Result<Vec<(Uuid, OffsetDateTime)>, StoreError> {
        sqlx::query(
            "SELECT id, created_at FROM integration_key_secret
             WHERE integration_key_id = ?
             ORDER BY created_at, id",
        )
        .bind(key.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(|r| {
            Ok((
                id(&r.try_get::<String, _>("id")?)?,
                from_millis(r.try_get("created_at")?)?,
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

    async fn insert_console_pending(
        &mut self,
        request: [u8; 32],
        binding: [u8; 32],
        expiry: OffsetDateTime,
    ) -> Result<(), StoreError> {
        let q = sqlx::query(
            "INSERT INTO console_pending (id_hash, session_hash, expires_at, destination)
             VALUES (?, ?, ?, 'console')",
        )
        .bind(request.to_vec())
        .bind(binding.to_vec())
        .bind(millis(expiry));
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
             WHERE id_hash = ? AND session_hash = ?
             AND expires_at > ? AND destination = 'console'",
        )
        .bind(request.to_vec())
        .bind(binding.to_vec())
        .bind(millis(now));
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
        .bind(old.to_vec()).bind(millis(now));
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
             WHERE id_hash = ? AND session_hash = ?
             AND expires_at > ? AND destination = 'console' RETURNING expires_at",
        )
        .bind(request.to_vec())
        .bind(binding.to_vec())
        .bind(millis(now));
        q.fetch_optional(&mut *self.tx)
            .await?
            .map(from_millis)
            .transpose()
    }

    async fn hold_console_login(
        &mut self,
        binding: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<Option<LoginSession>, StoreError> {
        let q = sqlx::query(
            "SELECT l.* FROM login_session l JOIN app_user u ON u.id = l.user_id
             WHERE l.session_hash = ? AND l.expires_at > ?",
        )
        .bind(binding.to_vec())
        .bind(millis(now));
        q.fetch_optional(&mut *self.tx)
            .await?
            .as_ref()
            .map(login_session_row)
            .transpose()
    }

    async fn delete_console_grant(&mut self, secret: [u8; 32]) -> Result<bool, StoreError> {
        Ok(
            sqlx::query("DELETE FROM console_grant WHERE secret_hash = ?")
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
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(secret.to_vec())
        .bind(&grant.scope)
        .bind(grant.session_hash.to_vec())
        .bind(grant.user_id.to_string())
        .bind(grant.account_id.map(|id| id.to_string()))
        .bind(millis(grant.expires_at));
        q.execute(&mut *self.tx).await?;
        Ok(())
    }

    async fn console_binding(&mut self, secret: [u8; 32]) -> Result<Option<[u8; 32]>, StoreError> {
        sqlx::query_scalar("SELECT session_hash FROM console_grant WHERE secret_hash = ?")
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
             VALUES (?,?,?,?,?,?,?,?,?,?,?)",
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
        .bind(millis(file.expires))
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
            "DELETE FROM console_upload WHERE handle_hash=? AND actor_id=? AND account_id=? AND scope=? AND expires_at>? RETURNING envelope_id,blob_id,name,file_extension,expires_at"
        } else {
            "SELECT envelope_id,blob_id,name,file_extension,expires_at FROM console_upload WHERE handle_hash=? AND actor_id=? AND account_id=? AND scope=? AND expires_at>?"
        };
        let Some(r) = sqlx::query(sql)
            .bind(hash.to_vec())
            .bind(key.actor.to_string())
            .bind(key.account.to_string())
            .bind(&key.scope)
            .bind(millis(now))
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
            expires: from_millis(r.try_get(4)?)?,
        }))
    }
    async fn staged_uploads(
        &mut self,
        key: &crate::ReceiptKey,
        now: OffsetDateTime,
    ) -> Result<(u64, u64), StoreError> {
        let (files, bytes): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*),COALESCE(SUM(byte_count),0) FROM console_upload WHERE account_id=? AND actor_id=? AND scope=? AND expires_at>?",
        )
        .bind(key.account.to_string())
        .bind(key.actor.to_string())
        .bind(&key.scope)
.bind(millis(now))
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
            "DELETE FROM console_upload WHERE account_id=? AND blob_id=? AND expires_at<=?",
        )
        .bind(account.to_string())
        .bind(blob.to_string())
        .bind(millis(now))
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
             WHERE actor_id=? AND account_id=? AND scope=? AND request_id=? AND expires_at>?",
        )
        .bind(key.actor.to_string())
        .bind(key.account.to_string())
        .bind(&key.scope)
        .bind(&key.request)
        .bind(millis(now))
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
             VALUES (?,?,?,?,?,?,?,?,?)
             ON CONFLICT(actor_id,account_id,scope,request_id) DO UPDATE SET
                digest=excluded.digest, result_kind=excluded.result_kind,
                result_id=excluded.result_id, revision=excluded.revision,
                expires_at=excluded.expires_at")
        .bind(key.actor.to_string()).bind(key.account.to_string()).bind(&key.scope).bind(&key.request).bind(&row.digest).bind(&row.kind).bind(&row.id).bind(&row.revision).bind(millis(expires)).execute(&mut *self.tx).await?;
        Ok(())
    }
    async fn insert_console_ticket(
        &mut self,
        hash: [u8; 32],
        t: &crate::ConsoleTicket,
    ) -> Result<(), StoreError> {
        let q = sqlx::query(
            "INSERT INTO console_ticket (ticket_hash, issuer_id, client_id, account_id, kind, target_id, settings, return_url, expires_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(hash.to_vec())
        .bind(t.issuer.to_string())
        .bind(t.client.to_string())
        .bind(t.account.to_string())
        .bind(&t.kind)
        .bind(t.target.map(|id| id.to_string()))
        .bind(&t.settings)
        .bind(&t.return_url)
        .bind(millis(t.expires_at));
        q.execute(&mut *self.tx).await?;
        Ok(())
    }

    async fn take_console_ticket(
        &mut self,
        hash: [u8; 32],
    ) -> Result<Option<crate::ConsoleTicket>, StoreError> {
        let row = sqlx::query("DELETE FROM console_ticket WHERE ticket_hash = ? RETURNING *")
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
                expires_at: from_millis(r.try_get("expires_at")?)?,
            })
        })
        .transpose()
    }

    async fn insert_console_visit(&mut self, v: &crate::ConsoleVisit) -> Result<(), StoreError> {
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO console_visit ({VISIT_COLUMNS})
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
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
        .bind(millis(v.started_at))
        .bind(millis(v.last_active_at));
        q.execute(&mut *self.tx).await?;
        Ok(())
    }

    async fn hold_console_visit(
        &mut self,
        id: Uuid,
    ) -> Result<Option<crate::ConsoleVisit>, StoreError> {
        sqlx::query(
            "SELECT v.* FROM console_visit v
             JOIN app_user u ON u.id = v.issuer_id JOIN integration_key k ON k.id = v.client_id
             WHERE v.id = ? AND u.status = 'active' AND NOT k.disabled",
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
        sqlx::query("UPDATE console_visit SET last_active_at = ? WHERE id = ?")
            .bind(millis(now))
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
        sqlx::query("DELETE FROM console_visit WHERE id = ? AND secret_hash = ? RETURNING *")
            .bind(id.to_string())
            .bind(secret.to_vec())
            .fetch_optional(&mut *self.tx)
            .await?
            .as_ref()
            .map(console_visit_row)
            .transpose()
    }

    async fn set_visit_step(&mut self, id: Uuid, step: &str) -> Result<(), StoreError> {
        sqlx::query("UPDATE console_visit SET current_step = ? WHERE id = ?")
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
             VALUES (?, ?, ?, ?)",
        )
        .bind(id.to_string())
        .bind(secret.to_vec())
        .bind(millis(deadline))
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
             WHERE visit_id = ? AND secret_hash = ? AND deadline > ?",
        )
        .bind(id.to_string())
        .bind(secret.to_vec())
        .bind(millis(now));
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
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(millis(event.at))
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
        let q = sqlx::query("DELETE FROM console_access WHERE at < ?").bind(millis(before));
        Ok(q.execute(&mut *self.tx).await?.rows_affected())
    }

    async fn console_grant(
        &mut self,
        secret: [u8; 32],
        now: OffsetDateTime,
        _lock: bool,
    ) -> Result<Option<ConsoleGrant>, StoreError> {
        let q = sqlx::query(
            "SELECT scope, session_hash, user_id, account_id, expires_at
             FROM console_grant
             WHERE secret_hash = ?
             AND expires_at > ?",
        )
        .bind(secret.to_vec())
        .bind(millis(now));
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
                    expires_at: from_millis(r.try_get("expires_at")?)?,
                })
            })
            .transpose()
    }

    async fn insert_auth_request(&mut self, a: &AuthRequest) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO auth_request (id_hash, session_hash, integration_key_id, redirect_uri,
                                       scopes, state, code_challenge, expires_at, force_login_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(a.id_hash.to_vec())
        .bind(a.session_hash.to_vec())
        .bind(a.integration_key_id.to_string())
        .bind(&a.redirect_uri)
        .bind(to_json(&a.scopes))
        .bind(a.state.as_deref())
        .bind(a.code_challenge.as_deref())
        .bind(millis(a.expires_at))
        .bind(opt_millis(a.force_login_at))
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
        .bind(old.to_vec()).bind(millis(now))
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

    async fn refresh_token_family(
        &mut self,
        token_hash: [u8; 32],
    ) -> Result<Option<crate::RefreshFamily>, StoreError> {
        sqlx::query("SELECT family_id, integration_key_id FROM refresh_token WHERE token_hash = ?")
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
        deleted += sqlx::query("DELETE FROM oidc_attempt WHERE expires_at <= ?")
            .bind(now)
            .execute(&mut *self.tx)
            .await?
            .rows_affected();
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
        deleted += sqlx::query("DELETE FROM console_pending WHERE expires_at <= ?")
            .bind(now)
            .execute(&mut *self.tx)
            .await?
            .rows_affected();
        deleted += sqlx::query("DELETE FROM console_exit WHERE deadline <= ?")
            .bind(now)
            .execute(&mut *self.tx)
            .await?
            .rows_affected();
        deleted += sqlx::query("DELETE FROM console_ticket WHERE expires_at <= ?")
            .bind(now)
            .execute(&mut *self.tx)
            .await?
            .rows_affected();
        // For as long after its end somebody can ask for the way back.
        let since = |life: time::Duration| (life + crate::VISIT_EXIT).whole_seconds() * 1000;
        let ended = sqlx::query(
            "DELETE FROM console_visit WHERE started_at <= ? OR last_active_at <= ? RETURNING *",
        )
        .bind(now - since(crate::VISIT_LIMIT))
        .bind(now - since(crate::VISIT_IDLE))
        .fetch_all(&mut *self.tx)
        .await?;
        for row in &ended {
            let event = console_visit_row(row)?.timed_out();
            self.append_console_access(&event).await?;
            deleted += 1;
        }
        deleted += sqlx::query("DELETE FROM console_receipt WHERE expires_at <= ?")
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
             VALUES (?, ?, ?, ?, 1, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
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
        .bind(e.kind.as_str())
        .bind(e.brand.map(|id| id.0.to_string()))
        .bind(e.brand_locked)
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
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {ENVELOPE_COLUMNS}, policy_version FROM envelope
             WHERE account_id = ? AND id = ? AND (? OR sender_user_id = ?) AND kind = ?"
        )))
        .bind(account.to_string())
        .bind(envelope.to_string())
        .bind(viewer.is_admin())
        .bind(viewer.owner.to_string())
        .bind(kind.as_str())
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
        sqlx::query("SELECT edit_revision FROM envelope WHERE account_id=? AND id=? AND (? OR sender_user_id=?) AND kind=?").bind(account.to_string()).bind(id.to_string()).bind(viewer.is_admin()).bind(viewer.owner.to_string()).bind(kind.as_str()).fetch_optional(&mut *self.tx).await?.map(|row|u64_from_db(row.try_get("edit_revision")?)).transpose()
    }

    async fn update_versioned(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        e: &EnvelopeRow,
        expected: u64,
        policy: Option<&crate::WorkflowRow>,
        edited: Option<OffsetDateTime>,
    ) -> Result<bool, StoreError> {
        check_account(e.account_id, account)?;
        if e.kind == EnvelopeKind::Template && e.status != EnvelopeStatus::Created {
            return Ok(false);
        }
        let done = sqlx::query(
            "UPDATE envelope SET
                status = ?, folder = ?, deleted_at = ?, sent_at = ?, delivered_at = ?,
                completed_at = ?, declined_at = ?, voided_at = ?, last_status_at = ?,
                email_subject = ?, email_blurb = ?, current_routing_order = ?,
                voided_reason = ?, purge_state = ?, transform_pdf_fields = ?, brand_id=?, brand_lock=?,
                edit_revision = edit_revision + ?,
                edit_changed_at = CASE WHEN edit_changed_at > ? THEN edit_changed_at
                    ELSE COALESCE(?, edit_changed_at) END,
                version = version + 1
             WHERE account_id = ? AND id = ? AND version = ?
               AND (? OR sender_user_id = ?) AND kind = ?",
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
        .bind(e.transform_pdf_fields).bind(e.brand.map(|id|id.0.to_string())).bind(e.brand_locked)
        .bind(i64::from(edited.is_some()))
        .bind(opt_millis(edited))
        .bind(opt_millis(edited))
        .bind(account.to_string())
        .bind(e.id.to_string())
        .bind(u64_to_db(expected)?)
        .bind(viewer.is_admin())
        .bind(viewer.owner.to_string())
        .bind(e.kind.as_str())
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() != 1 {
            return Ok(false);
        }
        crate::workflow::advance(self, account, e.id, policy).await?;
        Ok(true)
    }

    async fn recipients(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Vec<RecipientRow>, StoreError> {
        let mut rows = bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {RECIPIENT_COLUMNS}
                 FROM recipient r JOIN envelope e ON e.id = r.envelope_id
                 WHERE {VISIBLE}
                 ORDER BY r.routing_order, r.recipient_id"
            ))),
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
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO recipient (envelope_id, recipient_id, recipient_id_guid, kind,
                                    routing_order, name, email, client_user_id,
                                    access_code_hash, note, email_subject, email_body, status,
                                    sent_at, delivered_at, completed_at, declined_at,
                                    delivery_ip, signing_ip, user_agent, decline_reason,
                                    signed_hash, disclosure, host_user_id, host_name,
                                    host_email, role_name, template_required, signing_group_id, signing_group_name, delivery, phone, primary_number, additional_phone, phone_check, check_key)
             SELECT e.id, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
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
        .bind(opt_millis(r.declined_at))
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
        .bind(r.template_required).bind(r.group_id().map(|id|id.0)).bind(r.group.as_ref().map(|g|&g.name))
        .bind(if r.phone.is_some() { "SMS" } else { "email" })
        .bind(r.phone.as_ref().map(to_json))
        .bind(r.number())
        .bind(r.also.as_ref().map(to_json))
        .bind(r.check.as_ref().map(to_json))
        .bind(r.check.as_ref().map(|c| to_json(&c.key())));
        let done = bind_visible(q, account, envelope, viewer, kind)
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
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE recipient SET
                kind = ?, routing_order = ?, note = ?, email_subject = ?, email_body = ?,
                status = ?, sent_at = ?, delivered_at = ?, completed_at = ?, declined_at = ?,
                delivery_ip = ?, signing_ip = ?, user_agent = ?, decline_reason = ?,
                signed_hash = ?, name = new.name, email = new.email,
                client_user_id = new.client_user_id, access_code_hash = new.access_code_hash,
                disclosure = CASE WHEN recipient.name = new.name AND {SAME_WAY_IN}
                    THEN CASE WHEN recipient.signing_group_id IS NULL OR recipient.hold = new.hold
                              THEN new.disclosure ELSE recipient.disclosure END
                END,
                auth_version = auth_version + CASE WHEN {SAME_AUTH} THEN 0 ELSE 1 END,
                link_version = link_version + CASE WHEN {SAME_WAY_IN} THEN 0 ELSE 1 END,
                code_settled = CASE WHEN {SAME_AUTH} THEN code_settled ELSE code_attempts END,
                locked_until = CASE WHEN {SAME_AUTH} THEN locked_until END,
                phone_failures = CASE WHEN {SAME_AUTH} THEN phone_failures ELSE 0 END,
                phone_locked_until = CASE WHEN {SAME_AUTH} THEN phone_locked_until END,
                phone_result = CASE WHEN {SAME_AUTH} THEN phone_result END,
                access_result = CASE WHEN {SAME_AUTH} THEN access_result END,
                host_user_id = new.host_user_id, host_name = new.host_name,
                host_email = new.host_email, role_name = new.role_name,
                template_required = new.template_required, signing_group_id=new.signing_group_id, signing_group_name=new.signing_group_name, delivery=new.delivery, phone=new.phone, primary_number=new.primary_number, additional_phone=new.additional_phone, phone_check=new.phone_check, check_key=new.check_key,
                    hold_active = hold_active AND (recipient.signing_group_id IS new.signing_group_id),
                    holder_id = CASE WHEN recipient.signing_group_id IS new.signing_group_id THEN holder_id END,
                    holder_name = CASE WHEN recipient.signing_group_id IS new.signing_group_id THEN holder_name END,
                    holder_email = CASE WHEN recipient.signing_group_id IS new.signing_group_id THEN holder_email END,
                handed_at = CASE WHEN {SAME_AUTH} THEN handed_at END,
                guest_confirmed_at = CASE WHEN {SAME_AUTH} THEN guest_confirmed_at END
             FROM (SELECT ? AS name, ? AS email, ? AS client_user_id, ? AS access_code_hash,
                          ? AS disclosure, ? AS host_user_id, ? AS host_name,
                          ? AS host_email, ? AS role_name, ? AS template_required, ? AS signing_group_id, ? AS signing_group_name, ? AS delivery, ? AS phone, ? AS primary_number, ? AS additional_phone, ? AS phone_check, ? AS check_key, ? AS hold) new
             WHERE envelope_id = ? AND recipient_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = recipient.envelope_id AND {VISIBLE})"
        )))
        .bind(r.kind.as_str())
        .bind(i64::from(r.routing_order))
        .bind(&r.note)
        .bind(&r.email_subject)
        .bind(&r.email_body)
        .bind(r.status.as_str())
        .bind(opt_millis(r.sent_at))
        .bind(opt_millis(r.delivered_at))
        .bind(opt_millis(r.completed_at))
        .bind(opt_millis(r.declined_at))
        .bind(&r.delivery_ip)
        .bind(&r.signing_ip)
        .bind(&r.user_agent)
        .bind(&r.decline_reason)
        .bind(r.signed_hash.map(|h| h.to_vec()))
        .bind(&r.name)
        .bind(&r.email)
        .bind(&r.client_user_id)
        .bind(r.access_code_hash.as_ref().map(Secret::expose))
        .bind(r.disclosure.as_ref().map(to_json))
        .bind(r.host.as_ref().map(|h| h.user.to_string()))
        .bind(r.host.as_ref().map(|h| &h.name))
        .bind(r.host.as_ref().map(|h| &h.email))
        .bind(&r.role_name)
        .bind(r.template_required).bind(r.group_id().map(|id|id.0)).bind(r.group.as_ref().map(|g|&g.name))
        .bind(if r.phone.is_some() { "SMS" } else { "email" })
        .bind(r.phone.as_ref().map(to_json))
        .bind(r.number())
        .bind(r.also.as_ref().map(to_json))
        .bind(r.check.as_ref().map(to_json))
        .bind(r.check.as_ref().map(|c| to_json(&c.key())))
        .bind(hold)
        .bind(envelope.to_string())
        .bind(i64::from(r.recipient_id));
        let done = bind_visible(q, account, envelope, viewer, kind)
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
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM recipient
             WHERE envelope_id = ? AND recipient_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = recipient.envelope_id AND {VISIBLE})"
        )))
        .bind(envelope.to_string())
        .bind(i64::from(recipient_id));
        let done = bind_visible(q, account, envelope, viewer, kind)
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
        let reflow = reflow_to_write(d)?;
        let source = d.source.as_ref().map(|s| s.blob_id.to_string());
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO document (envelope_id, document_id, doc_order, name, file_extension,
                                   blob_id, size, sha256, source_blob_id, source_extension,
                                   reflow_kind, reflow_document, reflow_max_screen_width,
                                   reflow_toggle, reflow_header_label, reflow_remove_empty_tags)
             SELECT e.id, ?, ?, ?, ?, b.id, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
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
        .bind(d.source.as_ref().map(|s| &s.file_extension));
        let q = bind_reflow(q, reflow).bind(d.blob_id.to_string());
        let done = bind_visible(q, account, envelope, viewer, kind)
            .bind(&source)
            .bind(&source)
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
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE document SET doc_order = ?
             WHERE envelope_id = ? AND document_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = document.envelope_id AND {VISIBLE})"
        )))
        .bind(i64::from(order))
        .bind(envelope.to_string())
        .bind(i64::from(document_id));
        let done = bind_visible(q, account, envelope, viewer, kind)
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
        let reflow = reflow_to_write(d)?;
        // `BEGIN IMMEDIATE` holds the write lock, so nothing changes the
        // document between this read and the update below.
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
        let source = d.source.as_ref().map(|s| s.blob_id.to_string());
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE document SET
                doc_order = ?, name = ?, file_extension = ?, blob_id = ?, size = ?, sha256 = ?,
                source_blob_id = ?, source_extension = ?,
                reflow_kind = ?, reflow_document = ?, reflow_max_screen_width = ?,
                reflow_toggle = ?, reflow_header_label = ?, reflow_remove_empty_tags = ?
             WHERE envelope_id = ? AND document_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = document.envelope_id AND {VISIBLE})
               AND EXISTS (SELECT 1 FROM blob b WHERE b.id = ? AND b.account_id = ?)
               AND (? IS NULL OR EXISTS (SELECT 1 FROM blob s
                                         WHERE s.id = ? AND s.account_id = ?))"
        )))
        .bind(i64::from(d.order))
        .bind(&d.name)
        .bind(&d.file_extension)
        .bind(d.blob_id.to_string())
        .bind(u64_to_db(d.size)?)
        .bind(d.sha256.to_vec())
        .bind(&source)
        .bind(d.source.as_ref().map(|s| &s.file_extension));
        let q = bind_reflow(q, reflow)
            .bind(envelope.to_string())
            .bind(i64::from(d.document_id));
        let done = bind_visible(q, account, envelope, viewer, kind)
            .bind(d.blob_id.to_string())
            .bind(account.to_string())
            .bind(&source)
            .bind(&source)
            .bind(account.to_string())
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
        let done = bind_visible(q, account, envelope, viewer, kind)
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
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM document
             WHERE envelope_id = ? AND document_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = document.envelope_id AND {VISIBLE})"
        )))
        .bind(envelope.to_string())
        .bind(i64::from(document_id));
        let done = bind_visible(q, account, envelope, viewer, kind)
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
        let Some(r) = bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT d.reflow_kind, d.reflow_document, d.reflow_max_screen_width,
                        d.reflow_toggle, d.reflow_header_label, d.reflow_remove_empty_tags
                 FROM document d JOIN envelope e ON e.id = d.envelope_id
                 WHERE {VISIBLE} AND d.document_id = ? AND d.reflow_kind IS NOT NULL"
            ))),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(i64::from(document_id))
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
        let done = bind_visible(q, account, envelope, viewer, kind)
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
        let done = bind_visible(q, account, envelope, viewer, kind)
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
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM custom_field
             WHERE envelope_id = ? AND field_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = custom_field.envelope_id AND {VISIBLE})"
        )))
        .bind(envelope.to_string())
        .bind(i64::from(field_id));
        let done = bind_visible(q, account, envelope, viewer, kind)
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
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO audit_event (account_id, envelope_id, seq, at, actor_user_id,
                                      actor_name, action, details, client_ip, envelope_status,
                                      prev_hash, hash, actor_kind)
             SELECT e.account_id, e.id, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
             FROM envelope e WHERE {VISIBLE}"
        )))
        .bind(u64_to_db(r.seq)?)
        .bind(millis(r.at))
        .bind(actor.id)
        .bind(actor.name)
        .bind(&r.action)
        .bind(to_json(&r.details))
        .bind(&r.client_ip)
        .bind(r.envelope_status.as_str())
        .bind(r.prev_hash.to_vec())
        .bind(event.hash.to_vec())
        .bind(actor.kind);
        let done = bind_visible(q, account, r.envelope_id, viewer, kind)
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
        kind: EnvelopeKind,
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
        bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT t.envelope_id, t.name, t.description, t.changed_by, t.changed_at,
                        t.last_used_at
                 FROM template t JOIN envelope e ON e.id = t.envelope_id
                 WHERE {VISIBLE}"
            ))),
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
        let done = bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "INSERT INTO template (envelope_id, name, description, changed_by, changed_at,
                                       last_used_at)
                 SELECT e.id, ?, ?, ?, ?, ? FROM envelope e WHERE {VISIBLE}"
            )))
            .bind(&row.name)
            .bind(&row.description)
            .bind(row.changed_by.to_string())
            .bind(millis(row.changed_at))
            .bind(opt_millis(row.last_used_at)),
            account,
            envelope,
            viewer,
            kind,
        )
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
        let done = bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE template SET name = ?, description = ?, changed_by = ?, changed_at = ?
                 WHERE envelope_id = ?
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = template.envelope_id AND {VISIBLE})"
            )))
            .bind(&row.name)
            .bind(&row.description)
            .bind(row.changed_by.to_string())
            .bind(millis(row.changed_at))
            .bind(envelope.to_string()),
            account,
            envelope,
            viewer,
            kind,
        )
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
        let done = bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE template SET last_used_at = MAX(COALESCE(last_used_at, 0), ?)
                 WHERE envelope_id = ?
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = template.envelope_id AND e.folder <> 'recyclebin' AND {VISIBLE})"
            )))
            .bind(millis(at))
            .bind(envelope.to_string()),
            account,
            envelope,
            viewer,
            kind,
        )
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
        let mut q = QueryBuilder::<Sqlite>::new(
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
        let mut q = QueryBuilder::<Sqlite>::new(format!(
            "SELECT {ENVELOPE_COLUMNS}, {} AS changed_at FROM envelope",
            filter.list_time()
        ));
        push_list_where(&mut q, account, viewer, filter);
        q.push(" ORDER BY ").push(filter.order_sql(""));
        q.push(", id LIMIT ")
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
                    row.last_status_at = from_millis(r.try_get("changed_at")?)?;
                }
                Ok::<_, StoreError>(row)
            })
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

    async fn list_templates(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        filter: &crate::TemplateFilter,
    ) -> Result<(Vec<(EnvelopeRow, TemplateRow)>, u64), StoreError> {
        let mut q = QueryBuilder::<Sqlite>::new(format!(
            "SELECT {ENVELOPE_COLUMNS}, t.envelope_id, t.name, t.description, t.changed_by,
                    t.changed_at, t.last_used_at"
        ));
        push_template_where(&mut q, account, viewer, filter);
        let dir = if filter.descending { " DESC" } else { "" };
        q.push(" ORDER BY ");
        match filter.order {
            crate::TemplateOrder::Name => q.push("t.name").push(dir),
            crate::TemplateOrder::Modified => q.push("t.changed_at").push(dir),
            // Never used comes last whichever the direction.
            crate::TemplateOrder::Used => {
                q.push("(t.last_used_at IS NULL), t.last_used_at").push(dir)
            }
        };
        q.push(r#", e.id LIMIT "#)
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
        let mut c = QueryBuilder::<Sqlite>::new("SELECT COUNT(*)");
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

    async fn envelope_prep(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Option<EnvelopePrepRow>, StoreError> {
        bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT e.envelope_id_stamping, e.preparation_error_code,
                        e.preparation_error_document_id, e.preparation_blocked, e.completion_budget
                 FROM envelope e WHERE {VISIBLE}"
            ))),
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
            Some((code, document)) => (Some(code.as_str()), Some(i64::from(*document))),
            None => (None, None),
        };
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE envelope SET
                envelope_id_stamping = ?, preparation_error_code = ?,
                preparation_error_document_id = ?, preparation_blocked = ?, completion_budget = ?
             WHERE id = ?
               AND EXISTS (SELECT 1 FROM envelope e WHERE e.id = envelope.id AND {VISIBLE})"
        )))
        .bind(prep.envelope_id_stamping)
        .bind(code)
        .bind(document)
        .bind(prep.preparation_blocked)
        .bind(prep.completion_budget)
        .bind(envelope.to_string());
        let done = bind_visible(q, account, envelope, viewer, kind)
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
        bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {DOCUMENT_PREP_COLUMNS}
                 FROM document d JOIN envelope e ON e.id = d.envelope_id
                 WHERE {VISIBLE}
                 ORDER BY d.doc_order, d.document_id"
            ))),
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
        let working = prep.working_blob_id.map(|b| b.to_string());
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE document SET
                transform_pdf_fields = ?, assign_tabs_to_recipient_id = ?, working_blob_id = ?,
                prepared_build = ?, page_count = ?, omitted_files = ?
             WHERE envelope_id = ? AND document_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = document.envelope_id AND {VISIBLE})
               AND (? IS NULL OR (? <> document.blob_id
                                  AND EXISTS (SELECT 1 FROM blob b
                                              WHERE b.id = ? AND b.account_id = ?)))"
        )))
        .bind(prep.transform_pdf_fields)
        .bind(prep.assign_tabs_to_recipient_id.map(i64::from))
        .bind(working.clone())
        .bind(&prep.prepared_build)
        .bind(prep.page_count.map(i64::from))
        .bind(prep.omitted_files.map(i64::from))
        .bind(envelope.to_string())
        .bind(i64::from(prep.document_id));
        // A working copy is never the document's own original.
        let done = bind_visible(q, account, envelope, viewer, kind)
            .bind(working.clone())
            .bind(working.clone())
            .bind(working)
            .bind(account.to_string())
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
        bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {PAGE_COLUMNS}
                 FROM document_page p JOIN envelope e ON e.id = p.envelope_id
                 WHERE {VISIBLE} AND p.document_id = ?
                 ORDER BY p.page"
            ))),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(i64::from(document_id))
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
        if !document_visible(&mut self.tx, account, viewer, envelope, document_id, kind).await? {
            return Ok(false);
        }
        let stored = self
            .pages(account, viewer, envelope, document_id, kind)
            .await?;
        if same_pages(&stored, pages) {
            return Ok(false);
        }
        sqlx::query("DELETE FROM document_page WHERE envelope_id = ? AND document_id = ?")
            .bind(envelope.to_string())
            .bind(i64::from(document_id))
            .execute(&mut *self.tx)
            .await?;
        insert_page_rows(&mut self.tx, envelope, pages).await?;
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
        // `BEGIN IMMEDIATE` holds the write lock, so nothing changes the
        // document or its pages between this check and the inserts.
        let insert = bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT 1 FROM document d JOIN envelope e ON e.id = d.envelope_id
                 WHERE {VISIBLE} AND d.document_id = ?
                   AND coalesce(d.working_blob_id, d.blob_id) = ?
                   AND NOT EXISTS (SELECT 1 FROM document_page p
                                   WHERE p.envelope_id = d.envelope_id
                                     AND p.document_id = d.document_id)"
            ))),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(i64::from(document_id))
        .bind(opened_blob.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        .is_some();
        if insert {
            let inserted = insert_page_rows(&mut self.tx, envelope, pages).await?;
            if let Some(done) = pages_inserted(inserted, pages.len())? {
                return Ok(done);
            }
        }
        let current: Option<String> = bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT coalesce(d.working_blob_id, d.blob_id) AS current
                 FROM document d JOIN envelope e ON e.id = d.envelope_id
                 WHERE {VISIBLE} AND d.document_id = ?"
            ))),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(i64::from(document_id))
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
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM document_page
             WHERE envelope_id = ? AND document_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = document_page.envelope_id AND {VISIBLE})"
        )))
        .bind(envelope.to_string())
        .bind(i64::from(document_id));
        let done = bind_visible(q, account, envelope, viewer, kind)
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
        let mut q = QueryBuilder::<Sqlite>::new(format!(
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
            q.push(" AND t.recipient_id = ").push_bind(i64::from(r));
        }
        if let Some(d) = filter.document {
            q.push(" AND t.document_id = ").push_bind(i64::from(d));
        }
        if let Some(pages) = &filter.pages {
            if pages.is_empty() {
                q.push(" AND 1 = 0");
            } else {
                // A tab on one of the pages, or a radio group with a radio
                // on one.
                q.push(" AND (t.page IN (");
                {
                    let mut list = q.separated(", ");
                    for p in pages {
                        list.push_bind(i64::from(*p));
                    }
                }
                q.push(
                    ") OR (t.page IS NULL AND EXISTS (SELECT 1 FROM tab c
                     WHERE c.parent_tab_id = t.tab_id AND c.page IN (",
                );
                {
                    let mut list = q.separated(", ");
                    for p in pages {
                        list.push_bind(i64::from(*p));
                    }
                }
                q.push("))))");
            }
        }
        q.push(" ORDER BY t.seq, t.tab_id");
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
        // `json_extract` gives the stored text; `=` compares it with the
        // bound text under the BINARY collation, byte for byte.
        bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {TAB_COLUMNS} FROM tab t JOIN envelope e ON e.id = t.envelope_id
                 WHERE {VISIBLE} AND t.recipient_id = ? AND t.tab_type = ?
                   AND t.document_id = ? AND json_extract(t.props, '$.groupName') = ?
                 ORDER BY t.seq, t.tab_id LIMIT 1"
            ))),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(i64::from(recipient_id))
        .bind(TabType::RadioGroup.type_name())
        .bind(i64::from(document_id))
        .bind(group_name)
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
        let parent = t.parent_tab_id.map(|p| p.to_string());
        let pos = t.position;
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO tab (envelope_id, tab_id, recipient_id, tab_type, parent_tab_id, origin,
                              anchor_source_id, transform_document_id, document_id, page, x, y,
                              width, height, label, value, locked, required, tab_order, props,
                              seq)
             SELECT e.id, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
                    (SELECT coalesce(max(s.seq), 0) + 1 FROM tab s WHERE s.envelope_id = e.id)
             FROM envelope e
             WHERE {VISIBLE}
               AND (? IS NULL OR EXISTS (SELECT 1 FROM tab g
                                         WHERE g.tab_id = ? AND g.envelope_id = e.id
                                           AND g.tab_type = ? AND g.recipient_id = ?
                                           AND g.document_id = ?))"
        )))
        .bind(t.tab_id.to_string())
        .bind(i64::from(t.recipient_id))
        .bind(t.tab_type.as_str())
        .bind(parent.clone())
        .bind(origin)
        .bind(source)
        .bind(transform.map(i64::from))
        .bind(t.document_id.map(i64::from))
        .bind(pos.map(|p| i64::from(p.page)))
        .bind(pos.map(|p| p.x))
        .bind(pos.map(|p| p.y))
        .bind(pos.map(|p| i64::from(p.width)))
        .bind(pos.map(|p| i64::from(p.height)))
        .bind(&t.label)
        .bind(&t.value)
        .bind(t.locked)
        .bind(t.required)
        .bind(t.tab_order.map(i64::from))
        .bind(to_json(&props_to_json(&t.props)?));
        // A radio's group is a radio group of the same recipient, on the
        // same document.
        let done = bind_visible(q, account, envelope, viewer, kind)
            .bind(parent.clone())
            .bind(parent)
            .bind(TabType::RadioGroup.type_name())
            .bind(i64::from(t.recipient_id))
            .bind(t.document_id.map(i64::from))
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
            bind_visible(
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "SELECT t.anchor_source_id FROM tab t JOIN envelope e ON e.id = t.envelope_id
                     WHERE {VISIBLE} AND t.tab_id = ? AND t.origin = 'anchor'"
                ))),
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
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE tab SET
                document_id = ?, page = ?, x = ?, y = ?, width = ?, height = ?, label = ?,
                value = ?, locked = ?, required = ?, tab_order = ?, props = ?,
                origin = CASE WHEN ? AND origin = 'anchor' THEN 'fixed' ELSE origin END,
                anchor_source_id = CASE WHEN ? AND origin = 'anchor' THEN NULL
                                        ELSE anchor_source_id END
             WHERE envelope_id = ? AND tab_id = ?
               AND tab_type = ? AND parent_tab_id IS ? AND recipient_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = tab.envelope_id AND {VISIBLE})"
        )))
        .bind(t.document_id.map(i64::from))
        .bind(pos.map(|p| i64::from(p.page)))
        .bind(pos.map(|p| p.x))
        .bind(pos.map(|p| p.y))
        .bind(pos.map(|p| i64::from(p.width)))
        .bind(pos.map(|p| i64::from(p.height)))
        .bind(&t.label)
        .bind(&t.value)
        .bind(t.locked)
        .bind(t.required)
        .bind(t.tab_order.map(i64::from))
        .bind(to_json(&props_to_json(&t.props)?))
        .bind(detaching)
        .bind(detaching)
        .bind(envelope.to_string())
        .bind(t.tab_id.to_string())
        // Only a stored row of the caller's shape: a row of another type,
        // group or recipient changes nothing.
        .bind(t.tab_type.as_str())
        .bind(t.parent_tab_id.map(|p| p.to_string()))
        .bind(i64::from(t.recipient_id));
        let done = bind_visible(q, account, envelope, viewer, kind)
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
                    "UPDATE tab_anchor SET source_id = ? WHERE envelope_id = ? AND source_id = ?",
                )
                .bind(&now)
                .bind(envelope.to_string())
                .bind(&old)
                .execute(&mut *self.tx)
                .await?;
                sqlx::query(
                    "UPDATE tab SET anchor_source_id = ?
                     WHERE envelope_id = ? AND anchor_source_id = ?",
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
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE tab SET recipient_id = ?
             WHERE envelope_id = ? AND tab_id = ? AND origin = 'fixed'
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = tab.envelope_id AND {VISIBLE})"
        )))
        .bind(i64::from(recipient_id))
        .bind(envelope.to_string())
        .bind(tab_id.to_string());
        let done = bind_visible(q, account, envelope, viewer, kind)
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
        let Some(found) = bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT t.parent_tab_id, t.anchor_source_id
                 FROM tab t JOIN envelope e ON e.id = t.envelope_id
                 WHERE {VISIBLE} AND t.tab_id = ?"
            ))),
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
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM tab
             WHERE envelope_id = ? AND tab_id = ?
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = tab.envelope_id AND {VISIBLE})"
        )))
        .bind(envelope.to_string())
        .bind(tab_id.to_string());
        let done = bind_visible(q, account, envelope, viewer, kind)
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
            Placed::Anchors => ("origin = 'anchor' AND tab_type <> ?", None),
            Placed::Transform(d) => (
                "origin = 'transform' AND transform_document_id = ?",
                Some(i64::from(d)),
            ),
            Placed::AllTransform => ("origin = 'transform'", None),
        };
        let mut q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM tab
             WHERE envelope_id = ? AND {which}
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = tab.envelope_id AND {VISIBLE})"
        )))
        .bind(envelope.to_string());
        if placed == Placed::Anchors {
            q = q.bind(TabType::RadioGroup.type_name());
        }
        if let Some(d) = document {
            q = q.bind(d);
        }
        let deleted = bind_visible(q, account, envelope, viewer, kind)
            .execute(&mut *self.tx)
            .await?
            .rows_affected();
        if placed == Placed::Anchors {
            let q = sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE tab_anchor SET state = 'pending'
                 WHERE envelope_id = ? AND state <> 'deleted'
                   AND EXISTS (SELECT 1 FROM envelope e
                               WHERE e.id = tab_anchor.envelope_id AND {VISIBLE})"
            )))
            .bind(envelope.to_string());
            bind_visible(q, account, envelope, viewer, kind)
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
        bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {SOURCE_COLUMNS}
                 FROM tab_anchor s JOIN envelope e ON e.id = s.envelope_id
                 WHERE {VISIBLE}
                 ORDER BY s.source_id"
            ))),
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
        let group = s.group_tab_id.map(|g| g.to_string());
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO tab_anchor (envelope_id, source_id, recipient_id, group_tab_id,
                                     tab_type, anchor, fields, state)
             SELECT e.id, ?, ?, ?, ?, ?, ?, ?
             FROM envelope e
             WHERE {VISIBLE}
               AND (? IS NULL OR EXISTS (SELECT 1 FROM tab g
                                         WHERE g.tab_id = ? AND g.envelope_id = e.id
                                           AND g.tab_type = ?))"
        )))
        .bind(s.source_id.to_string())
        .bind(i64::from(s.recipient_id))
        .bind(group.clone())
        .bind(s.tab_type.as_str())
        .bind(to_json(&anchor_to_json(&s.anchor)))
        .bind(to_json(&fields_to_json(&s.fields)?))
        .bind(s.state.as_str());
        // A source's group is a radio group.
        let done = bind_visible(q, account, envelope, viewer, kind)
            .bind(group.clone())
            .bind(group)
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
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE tab_anchor SET fields = ?
             WHERE envelope_id = ? AND source_id = ? AND state <> 'deleted'
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = tab_anchor.envelope_id AND {VISIBLE})"
        )))
        .bind(to_json(&fields_to_json(&s.fields)?))
        .bind(envelope.to_string())
        .bind(source_id.to_string());
        let done = bind_visible(q, account, envelope, viewer, kind)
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
        let Some(found) = bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT s.group_tab_id FROM tab_anchor s JOIN envelope e ON e.id = s.envelope_id
                 WHERE {VISIBLE} AND s.source_id = ? AND s.state = 'pending'"
            ))),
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
             WHERE envelope_id = ? AND source_id = ? AND state = 'pending'",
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
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE tab_anchor SET state = ?
             WHERE envelope_id = ? AND source_id = ? AND state <> 'deleted'
               AND EXISTS (SELECT 1 FROM envelope e
                           WHERE e.id = tab_anchor.envelope_id AND {VISIBLE})"
        )))
        .bind(state.as_str())
        .bind(envelope.to_string())
        .bind(source_id.to_string());
        let done = bind_visible(q, account, envelope, viewer, kind)
            .execute(&mut *self.tx)
            .await?;
        let done = done.rows_affected() == 1;
        if done && state == SourceState::Absent {
            let group: Option<String> = sqlx::query_scalar(
                "SELECT group_tab_id FROM tab_anchor WHERE envelope_id = ? AND source_id = ?",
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
        // `BEGIN IMMEDIATE` holds the write lock: no image is inserted
        // between this check and the deletes below.
        if !document_visible(&mut self.tx, account, viewer, envelope, document_id, kind).await? {
            return Ok(Vec::new());
        }
        let mut taken = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {BLOB_COLUMNS}
             FROM page_image i JOIN blob b ON b.id = i.blob_id AND b.account_id = ?
             WHERE i.envelope_id = ? AND i.document_id = ?
             ORDER BY i.rendered_blob_id, i.page, i.width"
        )))
        .bind(account.to_string())
        .bind(envelope.to_string())
        .bind(i64::from(document_id))
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(blob_row)
        .collect::<Result<Vec<_>, _>>()?;
        sqlx::query("DELETE FROM page_image WHERE envelope_id = ? AND document_id = ?")
            .bind(envelope.to_string())
            .bind(i64::from(document_id))
            .execute(&mut *self.tx)
            .await?;
        for m in &taken {
            delete_blob_row(&mut self.tx, account, m.id).await?;
        }
        if derived == Derived::All {
            let working = sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {BLOB_COLUMNS}
                 FROM document d JOIN blob b ON b.id = d.working_blob_id AND b.account_id = ?
                 WHERE d.envelope_id = ? AND d.document_id = ?"
            )))
            .bind(account.to_string())
            .bind(envelope.to_string())
            .bind(i64::from(document_id))
            .fetch_optional(&mut *self.tx)
            .await?
            .as_ref()
            .map(blob_row)
            .transpose()?;
            if let Some(w) = working {
                sqlx::query(
                    "UPDATE document SET working_blob_id = NULL
                     WHERE envelope_id = ? AND document_id = ?",
                )
                .bind(envelope.to_string())
                .bind(i64::from(document_id))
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
        bind_visible(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {IMAGE_COLUMNS}
                 FROM page_image i JOIN envelope e ON e.id = i.envelope_id
                 WHERE {VISIBLE} AND i.rendered_blob_id = ? AND i.page = ? AND i.width = ?"
            ))),
            account,
            envelope,
            viewer,
            kind,
        )
        .bind(rendered_blob.to_string())
        .bind(i64::from(page))
        .bind(i64::from(width))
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
        let q = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO page_image (envelope_id, document_id, rendered_blob_id, page, width,
                                     height, blob_id)
             SELECT e.id, ?, ?, ?, ?, ?, ?
             FROM envelope e
             WHERE {VISIBLE}
               AND EXISTS (SELECT 1 FROM document d
                           WHERE d.envelope_id = e.id AND d.document_id = ?
                             AND coalesce(d.working_blob_id, d.blob_id) = ?
                             AND d.blob_id <> ?
                             AND (d.working_blob_id IS NULL OR d.working_blob_id <> ?))
               AND EXISTS (SELECT 1 FROM blob b WHERE b.id = ? AND b.account_id = e.account_id)
             ON CONFLICT DO NOTHING"
        )))
        .bind(i64::from(image.document_id))
        .bind(image.rendered_blob_id.to_string())
        .bind(i64::from(image.page))
        .bind(i64::from(image.width))
        .bind(i64::from(image.height))
        .bind(image.blob_id.to_string());
        // The image's blob is never the document's original or working copy.
        let done = bind_visible(q, account, envelope, viewer, kind)
            .bind(i64::from(image.document_id))
            .bind(image.rendered_blob_id.to_string())
            .bind(image.blob_id.to_string())
            .bind(image.blob_id.to_string())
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
        // `BEGIN IMMEDIATE` holds the write lock, so no other writer changes
        // the documents between this read and the delete below.
        let mut metas = blob_metas(
            &mut self.tx,
            format!(
                "SELECT {BLOB_COLUMNS}
                 FROM document d
                 JOIN envelope e ON e.id = d.envelope_id
                 JOIN blob b ON b.id = d.blob_id AND b.account_id = e.account_id
                 WHERE e.account_id = ? AND e.id = ?
                 ORDER BY d.document_id"
            ),
            account,
            envelope,
        )
        .await?;
        // The sources of converted and HTML-source documents.
        metas.extend(
            blob_metas(
                &mut self.tx,
                format!(
                    "SELECT {BLOB_COLUMNS}
                     FROM document d
                     JOIN envelope e ON e.id = d.envelope_id
                     JOIN blob b ON b.id = d.source_blob_id AND b.account_id = e.account_id
                     WHERE e.account_id = ? AND e.id = ?
                     ORDER BY d.document_id"
                ),
                account,
                envelope,
            )
            .await?,
        );
        // The documents' working copies and cached page images.
        metas.extend(
            blob_metas(
                &mut self.tx,
                format!(
                    "SELECT {BLOB_COLUMNS}
                     FROM document d
                     JOIN envelope e ON e.id = d.envelope_id
                     JOIN blob b ON b.id = d.working_blob_id AND b.account_id = e.account_id
                     WHERE e.account_id = ? AND e.id = ?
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
                    "SELECT {BLOB_COLUMNS}
                     FROM page_image i
                     JOIN envelope e ON e.id = i.envelope_id
                     JOIN blob b ON b.id = i.blob_id AND b.account_id = e.account_id
                     WHERE e.account_id = ? AND e.id = ?
                     ORDER BY i.document_id, i.rendered_blob_id, i.page, i.width"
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

#[cfg(test)]
mod tests {
    use super::*;

    /// While another process holds the write lock, a read transaction still
    /// reads, and a write that waited all of `busy_timeout` is `Busy` (#118).
    #[tokio::test]
    async fn reads_pass_a_held_write_lock() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}/r.db?mode=rwc", dir.path().display());
        // A short wait, so that the write below ends soon.
        let store = SqliteStore::open_with(&url, Duration::from_millis(500))
            .await
            .unwrap();
        store.migrate().await.unwrap();
        let options = SqliteConnectOptions::from_str(&url).unwrap();
        let mut other = SqliteConnection::connect_with(&options).await.unwrap();
        sqlx::raw_sql("BEGIN IMMEDIATE; INSERT INTO instance (id, master_key_id) VALUES (1, 'k')")
            .execute(&mut other)
            .await
            .unwrap();
        for _ in 0..3 {
            let mut tx = store.begin_read().await.unwrap();
            assert_eq!(tx.completion_candidates(10).await.unwrap(), vec![]);
            tx.rollback().await.unwrap();
            assert_eq!(store.completable(10).await.unwrap(), vec![]);
        }
        let write = store.begin().await;
        assert!(
            matches!(write, Err(StoreError::Busy(_))),
            "{:?}",
            write.err()
        );
        sqlx::raw_sql("ROLLBACK").execute(&mut other).await.unwrap();
        store.begin().await.unwrap().rollback().await.unwrap();
    }

    /// Writers take turns in the order they came.
    #[tokio::test]
    async fn writers_queue_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}/q.db?mode=rwc", dir.path().display());
        let store = SqliteStore::open(&url).await.unwrap();
        store.migrate().await.unwrap();
        let first = store.begin().await.unwrap();
        let mut waiting: Vec<_> = (0..20).map(|_| store.begin()).collect();
        // The first look puts each in the queue.
        let mut look = std::task::Context::from_waker(std::task::Waker::noop());
        for turn in &mut waiting {
            assert!(turn.as_mut().poll(&mut look).is_pending());
        }
        first.rollback().await.unwrap();
        // Only the front one can get in, so each of the others still waits.
        while !waiting.is_empty() {
            for later in waiting.iter_mut().skip(1) {
                assert!(later.as_mut().poll(&mut look).is_pending());
            }
            waiting.remove(0).await.unwrap().rollback().await.unwrap();
        }
    }

    /// A migration waits longer for the lock than a write may. A cancelled one
    /// leaves no such connection behind.
    #[tokio::test]
    async fn migrate_keeps_the_pools_wait() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}?mode=rwc", dir.path().join("a.db").display());
        let store = SqliteStore::open(&url).await.unwrap();
        // Polled a few times, then dropped in the middle.
        for polls in 1..12 {
            let mut run = Box::pin(store.migrate());
            for _ in 0..polls {
                tokio::select! {
                    biased;
                    _ = &mut run => break,
                    () = tokio::task::yield_now() => {}
                }
            }
        }
        store.migrate().await.unwrap();
        let mut held = Vec::new();
        for _ in 0..3 {
            let mut conn = store.pool.acquire().await.unwrap();
            let wait: i64 = sqlx::query_scalar("PRAGMA busy_timeout")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
            assert_eq!(wait, 60_000);
            held.push(conn);
        }
    }
}
crate::directory::directory_tx!(SqliteTx, Sqlite, millis, true);
crate::brands::brand_tx!(SqliteTx);

crate::identity::identity_tx!(SqliteTx, SqliteRow, millis, from_millis);
crate::provider::provider_tx!(SqliteTx);
crate::signing_groups::signing_group_tx!(SqliteTx, "", "", millis);

crate::hosted::hosted_tx!(SqliteTx, SqliteRow, millis, from_millis, "");
