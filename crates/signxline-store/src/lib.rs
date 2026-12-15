//! Storage for signxline: store traits, SQLite and PostgreSQL drivers,
//! blobs and the job queue. Every access goes through [`Store`] and [`Tx`].

mod blobs;
mod error;
mod jobs;
mod migrate;
mod model;
mod oauth;
pub mod postgres;
pub mod sqlite;
#[cfg(feature = "storetest")]
pub mod storetest;
mod time_text;

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use std::time::Duration;

use signxline_core::{AccountId, BlobId, IntegrationKeyId, JobId, SealedSecret, UserId};
use time::OffsetDateTime;
use uuid::Uuid;

pub use blobs::{BlobConfig, BlobError, Blobs};
pub use error::{MismatchReason, StoreError};
pub use jobs::{Job, JobStatus, NewJob, backoff};
pub use migrate::{Migration, SchemaState, migration_checksum};
pub use model::{Account, BlobMeta, Driver, InstanceInfo, Membership, Role, User, UserStatus};
pub use oauth::{Consent, IntegrationKey, KeyPurpose, RsaPublicKey, SigningKey};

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
    /// Leaves the user's TOTP secret and last step as they are.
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

    /// Removes the user's membership of the account. False if there was none.
    async fn delete_membership(
        &mut self,
        user: UserId,
        account: AccountId,
    ) -> Result<bool, StoreError>;

    // ------------------------------------------------------------ TOTP

    /// Sets the user's sealed TOTP secret, or turns TOTP off with `None`.
    /// Either way it forgets the last accepted step. False if the user does
    /// not exist.
    async fn set_totp_secret(
        &mut self,
        user: UserId,
        secret: Option<&SealedSecret>,
    ) -> Result<bool, StoreError>;

    /// The user's sealed TOTP secret and the last step accepted with it.
    /// `None` if the user does not exist or has TOTP off.
    async fn get_totp(
        &mut self,
        user: UserId,
    ) -> Result<Option<(SealedSecret, Option<u64>)>, StoreError>;

    /// Records `step` as used, in one conditional statement, if the user has
    /// TOTP on and `step` is above the last accepted one. True if it was
    /// recorded; a step already used, or an earlier one, gives false. A step
    /// above `i64::MAX` is a `Db` error.
    async fn accept_totp_step(&mut self, user: UserId, step: u64) -> Result<bool, StoreError>;

    // ------------------------------------------------------ integration keys

    /// Fails with `Conflict` if the ID is taken.
    async fn insert_integration_key(&mut self, key: &IntegrationKey) -> Result<(), StoreError>;
    async fn get_integration_key(
        &mut self,
        id: IntegrationKeyId,
    ) -> Result<Option<IntegrationKey>, StoreError>;
    /// Deletes the key with its client secrets, RSA keys and consents.
    /// False if there was none.
    async fn delete_integration_key(&mut self, id: IntegrationKeyId) -> Result<bool, StoreError>;

    /// Stores the SHA-256 `hash` of a client secret of `key`. Fails with
    /// `Conflict` if any key already has a secret with that hash.
    async fn add_client_secret(
        &mut self,
        key: IntegrationKeyId,
        id: Uuid,
        hash: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<(), StoreError>;
    /// Removes the secret `id` if it belongs to `key`. False otherwise.
    async fn remove_client_secret(
        &mut self,
        key: IntegrationKeyId,
        id: Uuid,
    ) -> Result<bool, StoreError>;
    /// The key's secret IDs and hashes, oldest first.
    async fn client_secret_hashes(
        &mut self,
        key: IntegrationKeyId,
    ) -> Result<Vec<(Uuid, [u8; 32])>, StoreError>;

    /// Fails with `Conflict` if the `kid` is taken.
    async fn add_rsa_key(&mut self, key: &RsaPublicKey) -> Result<(), StoreError>;
    /// Removes the RSA key `kid` if it belongs to `key`. False otherwise.
    async fn remove_rsa_key(
        &mut self,
        key: IntegrationKeyId,
        kid: Uuid,
    ) -> Result<bool, StoreError>;
    /// The key's RSA public keys, oldest first.
    async fn rsa_keys(&mut self, key: IntegrationKeyId) -> Result<Vec<RsaPublicKey>, StoreError>;

    // -------------------------------------------------------------- consent

    async fn get_consent(
        &mut self,
        user: UserId,
        key: IntegrationKeyId,
    ) -> Result<Option<Consent>, StoreError>;
    /// Adds `scopes` to the user's consent for `key`, in one statement: the
    /// stored scopes become the union of the old and the new ones, never
    /// fewer, and `granted_at` becomes `now`.
    async fn widen_consent(
        &mut self,
        user: UserId,
        key: IntegrationKeyId,
        scopes: &BTreeSet<String>,
        now: OffsetDateTime,
    ) -> Result<(), StoreError>;

    // --------------------------------------------------------- signing keys

    /// The purpose's live (unretired) key.
    async fn live_signing_key(
        &mut self,
        purpose: KeyPurpose,
    ) -> Result<Option<SigningKey>, StoreError>;
    /// The purpose's keys, live and retired, newest first.
    async fn signing_keys(&mut self, purpose: KeyPurpose) -> Result<Vec<SigningKey>, StoreError>;
    /// Inserts `key` as the purpose's first live key, in one statement. False
    /// if a live key exists already (or the `kid` is taken). `key` must not
    /// be retired.
    async fn insert_first_signing_key(&mut self, key: &SigningKey) -> Result<bool, StoreError>;
    /// Retires the purpose's live key at `now` and inserts `key` as the live
    /// one, in this transaction. `key` must not be retired.
    async fn rotate_signing_key(
        &mut self,
        key: &SigningKey,
        now: OffsetDateTime,
    ) -> Result<(), StoreError>;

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
