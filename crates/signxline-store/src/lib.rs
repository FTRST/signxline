//! Storage for signxline: store traits, SQLite and PostgreSQL drivers,
//! blobs and the job queue. Every access goes through [`Store`] and [`Tx`].

mod blobs;
mod error;
mod jobs;
mod migrate;
mod model;
pub mod postgres;
pub mod sqlite;
#[cfg(feature = "storetest")]
pub mod storetest;
mod time_text;

use std::sync::Arc;

use async_trait::async_trait;
use std::time::Duration;

use signxline_core::{AccountId, BlobId, JobId, UserId};

pub use blobs::{BlobConfig, BlobError, Blobs};
pub use error::{MismatchReason, StoreError};
pub use jobs::{Job, JobStatus, NewJob, backoff};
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

    /// Claims up to `max` due jobs of the given kinds for `worker`, each
    /// with a lease of `lease` and a lease token of its own (`Job::lease`). A job is due when it is queued with `run_at`
    /// in the past, or running with a lease that ran out. A running job
    /// whose lease ran out on its last attempt is failed instead.
    async fn claim_jobs(
        &self,
        worker: &str,
        kinds: &[&str],
        max: u32,
        lease: Duration,
    ) -> Result<Vec<Job>, StoreError>;

    /// Extends the claim `token` on job `id` to `lease` from now.
    /// `LeaseLost` if that claim no longer holds the job.
    async fn heartbeat(&self, id: JobId, token: &str, lease: Duration) -> Result<(), StoreError>;

    /// Marks the job done. `LeaseLost` if the claim `token` no longer holds it.
    async fn complete_job(&self, id: JobId, token: &str) -> Result<(), StoreError>;

    /// Records `error` and queues the job again after [`backoff`], or fails
    /// it for good when `permanent` or on its last attempt. `LeaseLost` if
    /// the claim `token` no longer holds it.
    async fn fail_job(
        &self,
        id: JobId,
        token: &str,
        error: &str,
        permanent: bool,
    ) -> Result<(), StoreError>;

    async fn get_job(&self, id: JobId) -> Result<Option<Job>, StoreError>;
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

    /// Enqueues a job; it is claimable once this transaction commits.
    async fn enqueue_job(&mut self, job: NewJob) -> Result<JobId, StoreError>;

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
