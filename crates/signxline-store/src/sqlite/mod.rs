//! The SQLite driver: WAL mode, one writer at a time.

use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use signxline_core::{AccountId, BlobId, UserId};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteRow,
};
use sqlx::{Row, Sqlite, Transaction};

use crate::migrate::{self, Applied};
use crate::time_text::{format, id, json, parse, to_json};
use crate::{
    Account, BlobMeta, Driver, InstanceInfo, Membership, Migration, Role, SchemaState, Store,
    StoreError, Tx, User, UserStatus,
};

static MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    name: "foundation",
    sql: include_str!("../../migrations/sqlite/0001_foundation.sql"),
}];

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
        let pool = SqlitePoolOptions::new().connect_with(options).await?;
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

    async fn commit(self: Box<Self>) -> Result<(), StoreError> {
        self.tx.commit().await?;
        Ok(())
    }

    async fn rollback(self: Box<Self>) -> Result<(), StoreError> {
        self.tx.rollback().await?;
        Ok(())
    }
}
