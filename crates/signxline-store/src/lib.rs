//! Storage for signxline: store traits, SQLite and PostgreSQL drivers,
//! blobs and the job queue. Every access goes through [`Store`] and [`Tx`].

mod error;
mod migrate;
mod model;
pub mod postgres;
pub mod sqlite;
#[cfg(feature = "storetest")]
pub mod storetest;
mod time_text;

use std::sync::Arc;

use async_trait::async_trait;
use signxline_core::{AccountId, BlobId, UserId};

pub use error::{MismatchReason, StoreError};
pub use migrate::{Migration, SchemaState, migration_checksum};
pub use model::{Account, BlobMeta, Driver, InstanceInfo, Membership, Role, User, UserStatus};

/// A database: SQLite or PostgreSQL.
#[async_trait]
pub trait Store: Send + Sync {
    fn driver(&self) -> Driver;

    /// The driver's embedded migrations, in ascending order.
    fn migrations(&self) -> &'static [Migration];

    /// Compares the database with `migrations` without changing anything.
    async fn check_schema(&self, migrations: &[Migration]) -> Result<SchemaState, StoreError>;

    /// Checks, then applies the migrations above the database's highest
    /// version, each in its own transaction. Returns how many it applied.
    async fn migrate_with(&self, migrations: &[Migration]) -> Result<u32, StoreError>;

    async fn migrate(&self) -> Result<u32, StoreError> {
        self.migrate_with(self.migrations()).await
    }

    async fn begin(&self) -> Result<Box<dyn Tx + '_>, StoreError>;

    async fn ping(&self) -> Result<(), StoreError>;

    async fn instance(&self) -> Result<Option<InstanceInfo>, StoreError>;

    /// Records the master key's ID. Fails with `Conflict` if it is recorded.
    async fn init_instance(&self, master_key_id: &str) -> Result<(), StoreError>;
}

/// A transaction. Dropping it without `commit` rolls it back.
#[async_trait]
pub trait Tx: Send {
    async fn upsert_account(&mut self, account: &Account) -> Result<(), StoreError>;
    async fn get_account(&mut self, id: AccountId) -> Result<Option<Account>, StoreError>;

    /// Fails with `Conflict` if another user has the same email, ignoring case.
    async fn upsert_user(&mut self, user: &User) -> Result<(), StoreError>;
    async fn get_user(&mut self, id: UserId) -> Result<Option<User>, StoreError>;
    async fn find_user_by_email(&mut self, email: &str) -> Result<Option<User>, StoreError>;

    /// A default membership clears the user's other default.
    async fn upsert_membership(&mut self, membership: &Membership) -> Result<(), StoreError>;
    /// The default first, then by account name.
    async fn memberships_for_user(&mut self, user: UserId) -> Result<Vec<Membership>, StoreError>;

    async fn insert_blob_meta(&mut self, meta: &BlobMeta) -> Result<(), StoreError>;
    async fn get_blob_meta(
        &mut self,
        account: AccountId,
        id: BlobId,
    ) -> Result<Option<BlobMeta>, StoreError>;

    async fn commit(self: Box<Self>) -> Result<(), StoreError>;
    async fn rollback(self: Box<Self>) -> Result<(), StoreError>;
}

/// Opens the store `url` names: `sqlite:…`, `postgres:…` or `postgresql:…`.
/// Errors never repeat the URL, which can hold a password.
pub async fn store_from_url(url: &str) -> Result<Arc<dyn Store>, StoreError> {
    let scheme = url.split_once(':').map(|(s, _)| s.to_ascii_lowercase());
    match scheme.as_deref() {
        Some("sqlite") => Ok(Arc::new(sqlite::SqliteStore::open(url).await?)),
        Some("postgres" | "postgresql") => Ok(Arc::new(postgres::PgStore::open(url).await?)),
        _ => Err(StoreError::Db("unsupported store url scheme".into())),
    }
}
