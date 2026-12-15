//! The PostgreSQL driver.

use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use signxline_core::{AccountId, BlobId, JobId, UserId};
use sqlx::postgres::{PgConnectOptions, PgConnection, PgPool, PgPoolOptions, PgRow};
use sqlx::types::Json;
use sqlx::{Connection, Postgres, Row, Transaction};
use time::OffsetDateTime;

use crate::jobs::{self, LAST_LEASE_EXPIRED};
use crate::migrate::{self, Applied};
use crate::time_text::id;
use crate::{
    Account, BlobMeta, Driver, InstanceInfo, Job, JobStatus, Membership, Migration, NewJob, Role,
    SchemaState, Store, StoreError, Tx, User, UserStatus,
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
    async fn claim_jobs(
        &self,
        worker: &str,
        kinds: &[&str],
        max: u32,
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
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE job SET status = 'running', locked_by = $1 || ':' || gen_random_uuid()::text, locked_until = $2,
                attempts = attempts + 1
             WHERE id IN (
                SELECT id FROM job
                WHERE kind = ANY($3)
                  AND ((status = 'queued' AND run_at <= $4)
                    OR (status = 'running' AND locked_until < $4))
                ORDER BY run_at, id
                LIMIT $5
                FOR UPDATE SKIP LOCKED)
             RETURNING {JOB_COLUMNS}"
        )))
        .bind(worker)
        .bind(now + span(lease)?)
        .bind(kinds)
        .bind(now)
        .bind(i64::from(max))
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
                              dedupe_key, created_at)
             VALUES ($1, $2, $3, 'queued', 0, $4, $5, $6, $7)
             ON CONFLICT (dedupe_key) WHERE status IN ('queued', 'running') DO NOTHING",
        )
        .bind(new_id.to_string())
        .bind(&job.kind)
        .bind(Json(&job.payload))
        .bind(max_attempts)
        .bind(job.run_at.unwrap_or(now))
        .bind(&job.dedupe_key)
        .bind(now)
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

    async fn commit(self: Box<Self>) -> Result<(), StoreError> {
        self.tx.commit().await?;
        Ok(())
    }

    async fn rollback(self: Box<Self>) -> Result<(), StoreError> {
        self.tx.rollback().await?;
        Ok(())
    }
}
