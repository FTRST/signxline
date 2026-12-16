//! The SQLite driver: WAL mode, one writer at a time.

use std::collections::BTreeSet;
use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use signxline_core::{AccountId, BlobId, IntegrationKeyId, JobId, SealedSecret, UserId};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteRow,
};
use sqlx::{Row, Sqlite, SqliteConnection, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::jobs::{self, LAST_LEASE_EXPIRED};
use crate::migrate::{self, Applied};
use crate::oauth::{
    check_new_signing_key, code_miss, failures_from_db, hash32, refresh_miss, step_from_db,
    step_to_db, used_code_cutoff,
};
use crate::time_text::{format, id, json, parse, to_json};
use crate::{
    Account, AuthCode, AuthRequest, BlobMeta, CodeUse, Consent, Driver, InstanceInfo,
    IntegrationKey, Job, JobStatus, KeyPurpose, LoginSession, Membership, Migration, NewJob,
    RefreshToken, RefreshUse, Role, RsaPublicKey, SchemaState, SigningKey, Store, StoreError, Tx,
    User, UserStatus,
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
    async fn claim_jobs(
        &self,
        worker: &str,
        kinds: &[&str],
        max: u32,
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
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE job SET status = 'running', locked_by = ? || ':' || lower(hex(randomblob(16))), locked_until = ?,
                attempts = attempts + 1
             WHERE id IN (
                SELECT id FROM job
                WHERE kind IN (SELECT value FROM json_each(?))
                  AND ((status = 'queued' AND run_at <= ?)
                    OR (status = 'running' AND locked_until < ?))
                ORDER BY run_at, id
                LIMIT ?)
             RETURNING {JOB_COLUMNS}"
        )))
        .bind(worker)
        .bind(now + lease_millis(lease)?)
        .bind(to_json(&kinds))
        .bind(now)
        .bind(now)
        .bind(i64::from(max))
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
                              dedupe_key, created_at)
             VALUES (?, ?, ?, 'queued', 0, ?, ?, ?, ?)
             ON CONFLICT (dedupe_key) WHERE status IN ('queued', 'running') DO NOTHING",
        )
        .bind(new_id.to_string())
        .bind(&job.kind)
        .bind(to_json(&job.payload))
        .bind(i64::from(job.max_attempts))
        .bind(millis(job.run_at.unwrap_or(now)))
        .bind(&job.dedupe_key)
        .bind(millis(now))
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

    async fn commit(self: Box<Self>) -> Result<(), StoreError> {
        self.tx.commit().await?;
        Ok(())
    }

    async fn rollback(self: Box<Self>) -> Result<(), StoreError> {
        self.tx.rollback().await?;
        Ok(())
    }
}
