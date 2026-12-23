//! Storage for signxline: store traits, SQLite and PostgreSQL drivers,
//! blobs and the job queue. Every access goes through [`Store`] and [`Tx`].

mod blobs;
mod connect;
mod envelopes;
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

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use std::time::Duration;

use signxline_core::{
    AccountId, BlobId, EnvelopeId, IntegrationKeyId, JobId, SealedSecret, UserId,
};
use time::OffsetDateTime;
use uuid::Uuid;

pub use blobs::{BlobConfig, BlobError, Blobs, StaleObject};
pub use connect::{
    CONNECT_DELIVER_KIND, CONNECT_DELIVER_MAX_ATTEMPTS, ConnectConfigRow, ConnectTarget, ConnectTx,
    DeliveryRow, DeliveryStatus, HmacKeyRow, NewDelivery,
};
pub use envelopes::{
    AuditEventRow, CustomFieldRow, DisclosureRow, DocumentRow, EnvelopeFilter, EnvelopeRow, Purge,
    RecipientRow, SourceDocument, Viewer,
};
pub use error::{MismatchReason, StoreError};
pub use jobs::{Job, JobStatus, NewJob, backoff};
pub use migrate::{Migration, SchemaState, migration_checksum};
pub use model::{Account, BlobMeta, Driver, InstanceInfo, Membership, Role, User, UserStatus};
pub use oauth::{
    AuthCode, AuthRequest, CodeUse, Consent, IntegrationKey, KeyPurpose, LoginSession,
    RefreshToken, RefreshUse, RsaPublicKey, SigningKey,
};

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
    ) -> Result<Vec<Job>, StoreError> {
        self.claim_jobs_shared(worker, kinds, max, u32::MAX, lease)
            .await
    }

    /// [`claim_jobs`](Self::claim_jobs) that keeps one lane
    /// ([`NewJob::lane`]) from holding up the others: a lane gets no job
    /// while `per_lane` of its jobs are running, whoever runs them, and the
    /// lanes with the fewest go first, in random order among equals, so that
    /// a lane's wait does not grow with the others' backlogs. Workers that
    /// claim at the same moment
    /// can go over `per_lane` between them.
    async fn claim_jobs_shared(
        &self,
        worker: &str,
        kinds: &[&str],
        max: u32,
        per_lane: u32,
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

/// A transaction. Dropping it without `commit` rolls it back. Its Connect
/// part is [`ConnectTx`].
#[async_trait]
pub trait Tx: ConnectTx {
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
    /// Deletes the key with everything that goes with it: its client
    /// secrets, RSA keys, consents, pending authorization requests,
    /// authorization codes and refresh tokens (the schema cascades them).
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

    // ---------------------------------------- pending authorization requests
    //
    // Every expiry check in this section reads "valid while `expires_at >
    // now`": at `expires_at` itself a row has expired.

    /// Stores a validated authorization request, bound to the session whose
    /// ID hashes to `request.session_hash`. Fails with `Conflict` if its
    /// `id_hash` is taken.
    async fn insert_auth_request(&mut self, request: &AuthRequest) -> Result<(), StoreError>;
    /// The request `id_hash`, only if it is bound to `session` and has not
    /// expired (`expires_at > now`). The row stays.
    async fn get_auth_request(
        &mut self,
        id_hash: [u8; 32],
        session: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<Option<AuthRequest>, StoreError>;
    /// Binds the request `id_hash` to the session `new` instead of `old`, in
    /// one statement, for when the session ID changes at login. True if the
    /// request was bound to `old`; false, and nothing changes, otherwise.
    /// Expiry is not checked here: `take_auth_request` checks it.
    async fn rebind_auth_request(
        &mut self,
        id_hash: [u8; 32],
        old: [u8; 32],
        new: [u8; 32],
    ) -> Result<bool, StoreError>;
    /// Deletes and returns the request `id_hash`, in one statement, only if
    /// it is bound to `session` and has not expired (`expires_at > now`).
    /// Of two concurrent takes at most one gets it, so a form posted twice
    /// issues one code. Otherwise `None`, and the row stays as it was.
    async fn take_auth_request(
        &mut self,
        id_hash: [u8; 32],
        session: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<Option<AuthRequest>, StoreError>;

    // --------------------------------------------------- authorization codes

    /// Stores an unused authorization code. Fails with `Conflict` if its
    /// `code_hash` is taken.
    async fn insert_auth_code(&mut self, code: &AuthCode) -> Result<(), StoreError>;
    /// Marks the code used at `now`, in one conditional statement, if it is
    /// unused and has not expired (`expires_at > now`): `Issued` with the
    /// code. Of two concurrent uses at most one gets `Issued`. Otherwise one
    /// read tells the rest apart: a code used before gives `Replayed` with
    /// its refresh-token family, whatever its expiry, so that the caller
    /// revokes that family; a code that does not exist, or an unused one
    /// that has expired, gives `Unknown`. Insert the refresh token it leads
    /// to in the same transaction.
    async fn use_auth_code(
        &mut self,
        code_hash: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<CodeUse, StoreError>;

    // -------------------------------------------------------- refresh tokens

    /// Stores a refresh token, unused and unrevoked. Fails with `Conflict`
    /// if its `token_hash` is taken.
    async fn insert_refresh_token(&mut self, token: &RefreshToken) -> Result<(), StoreError>;
    /// Marks the token used at `now`, in one conditional statement, if it is
    /// unused, unrevoked and has not expired (`expires_at > now`): `Live`
    /// with the token. Of two concurrent uses at most one gets `Live`.
    /// Otherwise one read tells the rest apart: a token used or revoked
    /// before gives `Reused` with its family, whatever its expiry, so that
    /// the caller revokes that family; a token that does not exist, or an
    /// unused, unrevoked one that has expired, gives `Unknown`. Insert its
    /// successor in the same transaction.
    async fn use_refresh_token(
        &mut self,
        token_hash: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<RefreshUse, StoreError>;
    /// Revokes at `now` every token of the family that is not revoked yet,
    /// used or not. Returns how many it revoked. It repeats one conditional
    /// statement until that changes no row: on PostgreSQL a statement sees
    /// only the rows committed when it started, so a rotation that commits
    /// its successor while the statement waits on that rotation's row lock
    /// would leave the successor live. The next round revokes it. A row
    /// revoked here stays locked by this transaction, so no rotation starts
    /// from it; a new round only finds a successor committed since the last
    /// one, so the rounds end once no rotation of the family is in flight.
    /// Two revokes of one family at once can, rarely, deadlock on
    /// PostgreSQL: the database aborts one, the other revokes the whole
    /// family, so it fails closed.
    async fn revoke_refresh_family(
        &mut self,
        family: Uuid,
        now: OffsetDateTime,
    ) -> Result<u64, StoreError>;

    // -------------------------------------------------------- login sessions

    /// Stores a login session. Fails with `Conflict` if its `session_hash`
    /// is taken.
    async fn insert_login_session(&mut self, session: &LoginSession) -> Result<(), StoreError>;
    /// The session, only if it has not expired (`expires_at > now`).
    async fn get_login_session(
        &mut self,
        session: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<Option<LoginSession>, StoreError>;
    /// Deletes the session. False if there was none.
    async fn delete_login_session(&mut self, session: [u8; 32]) -> Result<bool, StoreError>;
    /// Deletes every login session of the user, expired or not, in one
    /// statement. Returns how many were deleted.
    async fn delete_user_sessions(&mut self, user: UserId) -> Result<u64, StoreError>;
    /// Records that the session passed the TOTP step, in one conditional
    /// statement. `Some(true)` only the first time, `Some(false)` if it had
    /// passed already, `None` if there is no such session, so that a session
    /// deleted meanwhile never reads as one that passed. Expiry is not
    /// checked here.
    async fn mark_totp_passed(&mut self, session: [u8; 32]) -> Result<Option<bool>, StoreError>;
    /// Adds one to the session's wrong TOTP codes, in one statement, and
    /// returns the new count. `None` if there is no such session, so that a
    /// missing session never reads as zero failures. Expiry is not checked
    /// here.
    async fn count_totp_failure(&mut self, session: [u8; 32]) -> Result<Option<u32>, StoreError>;

    // -------------------------------------------------------------- clean-up

    /// Deletes in this transaction, one statement per table: authorization
    /// requests and login sessions with `expires_at <= now`; unused codes
    /// with `expires_at <= now` and used codes with `used_at <= now - 1 day`
    /// (a used code is kept a day, so that its replay still revokes its
    /// family); refresh tokens with `expires_at <= now` or revoked. A used,
    /// unrevoked, unexpired refresh token is kept, so that its reuse is
    /// still detected. Returns how many rows it deleted.
    async fn delete_expired_oauth(&mut self, now: OffsetDateTime) -> Result<u64, StoreError>;

    // ------------------------------------------------------------ envelopes
    //
    // Every method here takes the account and filters by it in SQL. Every
    // read and write of an envelope's children, and of its audit events,
    // also takes the `Viewer` and checks in the same statement that the
    // envelope is visible to it (its sender, or an admin of the account): an
    // envelope of another account or another sender reads as absent and
    // changes nothing. A row whose account or envelope differs from the
    // call's is a `Db` error.

    /// Inserts the envelope with `version` 1, whatever the row says.
    async fn insert_envelope(
        &mut self,
        account: AccountId,
        envelope: &EnvelopeRow,
    ) -> Result<(), StoreError>;
    /// The envelope, if it is the account's and visible to `viewer`.
    async fn get_envelope(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
        viewer: &Viewer,
    ) -> Result<Option<EnvelopeRow>, StoreError>;
    /// Writes every mutable column of `envelope` and adds one to `version`,
    /// in one statement, only if the envelope is visible and its version is
    /// `expected`. False, and nothing changes, otherwise.
    async fn update_envelope_if_version(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: &EnvelopeRow,
        expected: u64,
    ) -> Result<bool, StoreError>;

    /// The envelope's recipients by routing order, then recipient ID.
    async fn recipients(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
    ) -> Result<Vec<RecipientRow>, StoreError>;
    /// False if the envelope is not visible. `Conflict` on a repeated
    /// recipient ID in the envelope or a repeated GUID anywhere.
    async fn insert_recipient(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        recipient: &RecipientRow,
    ) -> Result<bool, StoreError>;
    /// Updates the recipient with the row's recipient ID; its GUID stays.
    /// False if there is none or the envelope is not visible.
    async fn update_recipient(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        recipient: &RecipientRow,
    ) -> Result<bool, StoreError>;
    /// False if there is no such recipient or the envelope is not visible.
    async fn delete_recipient(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        recipient_id: u32,
    ) -> Result<bool, StoreError>;

    /// The envelope's documents by order, then document ID.
    async fn documents(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
    ) -> Result<Vec<DocumentRow>, StoreError>;
    /// False if the envelope is not visible, or the row's blob or its
    /// source's is not the account's. `Conflict` on a repeated document ID, or on a blob that
    /// already backs a document (a blob backs at most one).
    async fn insert_document(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document: &DocumentRow,
    ) -> Result<bool, StoreError>;
    /// Points the document with the row's ID at the row's blob and metadata,
    /// deletes the old `blob` row and returns its meta, in this transaction.
    /// `None`, and nothing changes, if there is no such document, the
    /// envelope is not visible or the new blob is not the account's.
    /// `Conflict` if the new blob already backs a document.
    async fn replace_document(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document: &DocumentRow,
    ) -> Result<Option<BlobMeta>, StoreError>;
    /// Points the document at the PDF it was converted to, the row's blob
    /// and metadata, and keeps the blob and extension it had as its source,
    /// whatever the row's `source` says. No blob is deleted. False, and
    /// nothing changes, if there is no such document, it has a source
    /// already, the envelope is not visible or the new blob is not the
    /// account's.
    async fn store_converted_document(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document: &DocumentRow,
    ) -> Result<bool, StoreError>;
    /// Deletes the document and its `blob` row and returns the blob's meta,
    /// in this transaction. `None` if there is no such document or the
    /// envelope is not visible.
    async fn delete_document(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
    ) -> Result<Option<BlobMeta>, StoreError>;

    /// The envelope's custom fields by field ID.
    async fn custom_fields(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
    ) -> Result<Vec<CustomFieldRow>, StoreError>;
    /// False if the envelope is not visible. `Conflict` on a repeated field
    /// ID or name in the envelope.
    async fn insert_custom_field(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        field: &CustomFieldRow,
    ) -> Result<bool, StoreError>;
    /// Updates the field with the row's field ID. False if there is none or
    /// the envelope is not visible. `Conflict` on a name taken in the
    /// envelope.
    async fn update_custom_field(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        field: &CustomFieldRow,
    ) -> Result<bool, StoreError>;
    /// False if there is no such field or the envelope is not visible.
    async fn delete_custom_field(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        field_id: u32,
    ) -> Result<bool, StoreError>;

    /// Appends the event to its envelope's chain. False if the envelope is
    /// not visible. `Conflict` on a repeated `seq` in the envelope.
    async fn append_audit_event(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        event: &AuditEventRow,
    ) -> Result<bool, StoreError>;
    /// The envelope's event with the highest `seq`.
    async fn last_audit_event(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
    ) -> Result<Option<AuditEventRow>, StoreError>;
    /// The envelope's events by `seq`.
    async fn audit_events(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
    ) -> Result<Vec<AuditEventRow>, StoreError>;

    /// The account's envelopes visible to `viewer` that match `filter`
    /// (see [`EnvelopeFilter`]), by `last_status_at`, then ID, from
    /// `filter.start`, at most `filter.count` of them; and how many match in
    /// all, `start` and `count` aside. The account, viewer and every filter
    /// are in the statement's `WHERE`, each value a bound parameter.
    async fn list_envelopes(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        filter: &EnvelopeFilter,
    ) -> Result<(Vec<EnvelopeRow>, u64), StoreError>;

    // ---------------------------------------------------- consumer disclosure

    /// The account's disclosure in `lang`, exactly as stored.
    async fn get_disclosure(
        &mut self,
        account: AccountId,
        lang: &str,
    ) -> Result<Option<DisclosureRow>, StoreError>;
    /// Stores the disclosure, or replaces the account's one in its language,
    /// in one statement. A row of another account than the call's is a `Db`
    /// error.
    async fn put_disclosure(
        &mut self,
        account: AccountId,
        disclosure: &DisclosureRow,
    ) -> Result<(), StoreError>;

    // ------------------------------------------------------------- purge

    /// Purges the draft `envelope` of the account deleted at `deleted_at`
    /// (the purge job's payload), if it is due. In this transaction it reads
    /// the blob metas of the envelope's documents, then runs one conditional
    /// `DELETE` of the envelope: still `created`, in `recyclebin`, and
    /// deleted at or before `now` minus `retention`. On PostgreSQL it first
    /// locks the envelope's row (`FOR UPDATE`), then its documents' rows, and
    /// waits there for a writer that holds them; every later statement sees
    /// what that writer committed, so a restore that commits first wins.
    /// Lock order: a transaction that writes an envelope's children takes
    /// the envelope's row first (its compare-and-set) where it can; one that
    /// locks a child first may deadlock with a purge, and PostgreSQL then
    /// aborts one of the two (40P01), which changes nothing. If it deleted the
    /// envelope, its children went with it (cascade) and the documents'
    /// `blob` rows are deleted too: `Purged` with their metas, for the
    /// caller to delete the objects after the commit. Otherwise nothing
    /// changes: `NotDue` or `Gone` (see [`Purge`]). Audit events are never
    /// deleted.
    async fn purge_draft(
        &mut self,
        account: AccountId,
        envelope: EnvelopeId,
        deleted_at: OffsetDateTime,
        retention: Duration,
        now: OffsetDateTime,
    ) -> Result<Purge, StoreError>;

    /// Which of `blobs` have a `blob` row: an ID counts only with its own
    /// account, so a blob of another account is not present for this one.
    async fn blob_ids_present(
        &mut self,
        blobs: &[(AccountId, BlobId)],
    ) -> Result<HashSet<BlobId>, StoreError>;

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
