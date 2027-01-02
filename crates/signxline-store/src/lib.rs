//! Storage for signxline: store traits, SQLite and PostgreSQL drivers,
//! blobs and the job queue. Every access goes through [`Store`] and [`Tx`].

pub use signxline_core::mail::Channel;
mod account_settings;
mod blobs;
mod brands;
mod signing_groups;
pub use brands::*;
pub use signing_groups::*;
mod bulk;
mod completion;
mod connect;
mod directory;
mod hosted;
pub use hosted::*;
mod identity;
mod provider;
pub use identity::{Identity, IdentityTx};
pub use provider::{AccountProvider, ProviderTx, email_domain};
mod envelopes;
mod error;
mod jobs;
mod migrate;
mod model;
mod profiles;
pub use directory::{
    AUTHORIZATION_KIND, Authorization, AuthorizationQuery, DirectoryGroup, DirectoryPage,
    DirectoryProfile, DirectoryQuery, DirectoryTx, DirectoryUser, INVITATION_KIND, Invitation,
    InvitationMail,
};
pub use profiles::{PermissionProfile, ProfileTx};
mod rights;
pub use rights::{Builtin, Held, MemberStatus, Permission, Profile, RightsLock, RightsTx, Scope};
mod oauth;
mod phone;
pub mod postgres;
mod seal;
mod signing;
pub use phone::*;
pub mod sqlite;
#[cfg(feature = "storetest")]
pub mod storetest;
mod tabs;
mod time_text;
mod workflow;
pub use bulk::{BulkBatch, BulkCopy, BulkList, BulkListSummary, BulkTx, Owner};
pub use workflow::{DueKey, DueRow, NoticeCursor, StepRow, WorkflowRow, WorkflowTx};

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use std::time::Duration;

use signxline_core::{
    AccountId, BlobId, EnvelopeId, IntegrationKeyId, JobId, SealedSecret, TabId, UserId,
};
use time::OffsetDateTime;
use uuid::Uuid;

pub use account_settings::{
    AccountChange, AccountFieldRow, AccountFields, AccountSettingsTx, AccountSetup,
    FIRST_ACCOUNT_FIELD_ID,
};
pub use blobs::{BlobConfig, BlobError, Blobs, StaleObject};
pub use completion::*;
pub use connect::{
    CONNECT_DELIVER_KIND, CONNECT_DELIVER_MAX_ATTEMPTS, ConnectConfigRow, ConnectTarget, ConnectTx,
    DeliveryRow, DeliveryStatus, HmacKeyRow, NewDelivery,
};
pub use envelopes::{
    AuditEventRow, CustomFieldRow, Delivery, DisclosureRow, DocumentReflow, DocumentRow,
    EnvelopeFilter, EnvelopeKind, EnvelopeOrder, EnvelopeRow, GroupPlace, Host, Person, Phone,
    PhoneCheck, Purge, RecipientRow, ReflowKind, ReflowSettings, SenderFilter, SourceDocument,
    StoredReflow, TemplateFilter, TemplateOrder, TemplateRow, Viewer, WHATSAPP,
};
pub use error::{MismatchReason, StoreError};
pub use jobs::{Job, JobStatus, NewJob, backoff};
pub use migrate::{Migration, SchemaState, migration_checksum};
pub use model::{Account, BlobMeta, Driver, InstanceInfo, Membership, User, UserStatus};
pub use oauth::{
    AuthCode, AuthRequest, CodeUse, Consent, IntegrationKey, KeyPurpose, LoginSession,
    RefreshFamily, RefreshToken, RefreshUse, RsaPublicKey, SigningKey,
};
pub use seal::{RevokedCertificate, SealAuthority, SealCrl, SealKey, SealTx};
pub use signing::{
    AdoptedSignatureRow, CODE_CHECK_MAX, Checked, CodeAttempt, CodeLock, DELIVER_MAIL_KIND,
    DELIVER_MAIL_MAX_ATTEMPTS, Hold, LinkUse, LostCode, LostCodes, MailPlace, MailRow, MailStatus,
    MailTarget, NoticeStamp, RecipientAt, RecipientViewRow, SIGNING_SESSION_MAX, Save,
    SessionGrant, Settled, SigningLinkRow, SigningSessionRow, SigningTx, ViewUse,
};
pub use tabs::{
    AnchorSourceRow, Derived, Detach, DocumentPrepRow, EnvelopePrepRow, InsertPages, PageImageRow,
    PageRow, Placed, SourceFields, SourceState, TabFilter, TabKind, TabOrigin, TabPosition, TabRow,
};

/// A database: SQLite or PostgreSQL.
#[async_trait]
pub trait Store: Send + Sync {
    /// Open envelopes with all recipients done acting and no live completion job.
    async fn completable(&self, limit: u32) -> Result<Vec<(EnvelopeId, u64)>, StoreError> {
        self.begin_read().await?.completion_candidates(limit).await
    }

    fn driver(&self) -> Driver;

    /// Read one authority for public certificate and list downloads.
    async fn seal_authority(
        &self,
        id: signxline_core::SealAuthorityId,
    ) -> Result<Option<SealAuthority>, StoreError> {
        self.begin().await?.lock_seal_authority(id).await
    }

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

    /// A transaction that only reads: a statement in it that writes fails at
    /// once, and so do row locks (`FOR UPDATE`) on PostgreSQL. On SQLite it
    /// doesn't wait for the write lock or for this process's writers: it reads
    /// beside a writer, as the database was at its first read. Use it where
    /// nothing is written; a method that may write needs [`begin`](Self::begin).
    async fn begin_read(&self) -> Result<Box<dyn Tx + '_>, StoreError> {
        self.begin().await
    }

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

    /// The frame ancestors of the recipient view with this token hash, whether
    /// it can still be opened or not; none if there is no such view. Not part
    /// of a transaction, as [`session_frame_ancestors`](Self::session_frame_ancestors):
    /// anyone can ask, and on SQLite a transaction keeps every writer waiting.
    async fn view_frame_ancestors(&self, token_hash: [u8; 32]) -> Result<Vec<String>, StoreError>;
    /// Those of the view that opened the session; none for a link.
    async fn session_frame_ancestors(&self, session: Uuid) -> Result<Vec<String>, StoreError>;
}

/// A transaction. Dropping it without `commit` rolls it back. Its Connect
/// part is [`ConnectTx`], its signing part [`SigningTx`],
/// its seal keys' [`SealTx`].
///
/// Visibility (an envelope is the account's and visible to the viewer) is
/// checked by a method's first statement that touches the envelope's rows.
/// Where a method of Plan 1.4b runs further statements after it (the page
/// list's delete and insert in `keep_or_replace_pages`, the source and
/// group writes of `delete_tab` and `delete_anchor_source`, the source-ID
/// move of `update_tab`), those run only once that check passed, in the
/// same transaction, and rely on it rather than repeating it.
#[async_trait]
pub trait Tx:
    ProfileTx
    + DirectoryTx
    + BrandTx
    + SigningGroupTx
    + HostedTx
    + IdentityTx
    + ProviderTx
    + RightsTx
    + ConnectTx
    + SigningTx
    + PhoneTx
    + SealTx
    + CompletionTx
    + WorkflowTx
    + BulkTx
    + AccountSettingsTx
{
    /// One seed at a time.
    async fn lock_seed(&mut self) -> Result<(), StoreError>;
    /// Keeps the user as they are read next, until this transaction ends.
    async fn lock_seed_user(&mut self, id: UserId) -> Result<(), StoreError>;
    /// `false` if the account exists. It keeps its key: another one couldn't
    /// open what is stored.
    async fn insert_account(&mut self, account: &Account) -> Result<bool, StoreError>;

    /// The `settings` count for a new account only. Those of an account that exists
    /// stay, so that a rename from an older copy can't undo an admin's change.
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
    async fn memberships_for_user(&mut self, user: UserId) -> Result<Vec<Membership>, StoreError> {
        Ok(self
            .named_memberships(user)
            .await?
            .into_iter()
            .map(|(m, _)| m)
            .collect())
    }
    /// Read each membership and its account name in one statement.
    async fn named_memberships(
        &mut self,
        user: UserId,
    ) -> Result<Vec<(Membership, String)>, StoreError>;
    /// Discover only the account IDs for ordered rights locking.
    async fn membership_accounts_any_status(
        &mut self,
        user: UserId,
    ) -> Result<Vec<AccountId>, StoreError>;
    async fn set_membership_default(
        &mut self,
        user: UserId,
        account: AccountId,
        value: bool,
    ) -> Result<(), StoreError>;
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
    /// The account's keys that an app without a secret can log in with: not
    /// disabled, and without a client secret. The oldest first.
    async fn public_integration_keys(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<IntegrationKey>, StoreError>;
    /// All keys of the account, the oldest first.
    async fn account_integration_keys(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<IntegrationKey>, StoreError>;
    /// [`get_integration_key`](Self::get_integration_key), and nobody disables it before the end of the transaction.
    async fn hold_integration_key(
        &mut self,
        key: IntegrationKeyId,
    ) -> Result<Option<IntegrationKey>, StoreError>;
    /// Deletes the key with everything that goes with it: its client
    /// secrets, RSA keys, consents, pending authorization requests,
    /// authorization codes and refresh tokens (the schema cascades them).
    /// False if there was none.
    async fn delete_integration_key(&mut self, id: IntegrationKeyId) -> Result<bool, StoreError>;
    /// Disabling also ends what was opened through the key. Returns whether
    /// there is such a key.
    async fn set_integration_key_disabled(
        &mut self,
        id: IntegrationKeyId,
        disabled: bool,
    ) -> Result<bool, StoreError>;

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
    /// The key's secret IDs and when each was made, oldest first.
    async fn client_secrets(
        &mut self,
        key: IntegrationKeyId,
    ) -> Result<Vec<(Uuid, OffsetDateTime)>, StoreError>;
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

    async fn insert_console_pending(
        &mut self,
        request: [u8; 32],
        binding: [u8; 32],
        expiry: OffsetDateTime,
    ) -> Result<(), StoreError>;
    async fn console_pending(
        &mut self,
        request: [u8; 32],
        binding: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<bool, StoreError>;
    async fn rebind_console_pending(
        &mut self,
        request: [u8; 32],
        old: [u8; 32],
        new: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<bool, StoreError>;
    async fn take_console_pending(
        &mut self,
        request: [u8; 32],
        binding: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<Option<OffsetDateTime>, StoreError>;
    /// Hold the login and its user's status and factor settings until commit.
    async fn hold_console_login(
        &mut self,
        binding: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<Option<LoginSession>, StoreError>;
    async fn delete_console_grant(&mut self, secret: [u8; 32]) -> Result<bool, StoreError>;
    async fn insert_console_grant(
        &mut self,
        secret: [u8; 32],
        grant: &ConsoleGrant,
    ) -> Result<(), StoreError>;
    async fn insert_upload(
        &mut self,
        key: &crate::ReceiptKey,
        hash: [u8; 32],
        file: &crate::ConsoleUpload,
    ) -> Result<(), StoreError>;
    async fn console_upload(
        &mut self,
        key: &crate::ReceiptKey,
        hash: [u8; 32],
        now: OffsetDateTime,
        consume: bool,
    ) -> Result<Option<crate::ConsoleUpload>, StoreError>;
    /// How many files that can still be used the scope of `key` has staged, and
    /// their bytes.
    async fn staged_uploads(
        &mut self,
        key: &crate::ReceiptKey,
        now: OffsetDateTime,
    ) -> Result<(u64, u64), StoreError>;
    async fn expire_upload(
        &mut self,
        account: AccountId,
        blob: BlobId,
        now: OffsetDateTime,
    ) -> Result<Option<BlobMeta>, StoreError>;
    async fn console_receipt(
        &mut self,
        key: &crate::ReceiptKey,
        now: OffsetDateTime,
    ) -> Result<Option<crate::ConsoleReceipt>, StoreError>;
    async fn save_receipt(
        &mut self,
        key: &crate::ReceiptKey,
        row: &crate::ConsoleReceipt,
        expires: OffsetDateTime,
    ) -> Result<(), StoreError>;
    async fn append_console_access(&mut self, event: &ConsoleAccess) -> Result<(), StoreError>;
    /// Deletes the console's access rows recorded before `before`, denied
    /// requests included. Returns how many it deleted.
    async fn delete_console_access(&mut self, before: OffsetDateTime) -> Result<u64, StoreError>;
    async fn insert_console_ticket(
        &mut self,
        hash: [u8; 32],
        ticket: &ConsoleTicket,
    ) -> Result<(), StoreError>;
    /// Spends the ticket. Only one caller gets it, however late it is.
    async fn take_console_ticket(
        &mut self,
        hash: [u8; 32],
    ) -> Result<Option<ConsoleTicket>, StoreError>;
    async fn set_visit_step(&mut self, id: Uuid, step: &str) -> Result<(), StoreError>;
    /// Where the holder of a visit that has ended may go until `deadline`.
    async fn insert_console_exit(
        &mut self,
        id: Uuid,
        secret: [u8; 32],
        deadline: OffsetDateTime,
        redirect: &str,
    ) -> Result<(), StoreError>;
    async fn console_exit(
        &mut self,
        id: Uuid,
        secret: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<Option<String>, StoreError>;
    async fn insert_console_visit(&mut self, visit: &ConsoleVisit) -> Result<(), StoreError>;
    /// Holds the visit, its issuer and its client until commit. `None` also if
    /// the issuer isn't active or the client is disabled.
    async fn hold_console_visit(&mut self, id: Uuid) -> Result<Option<ConsoleVisit>, StoreError>;
    async fn touch_console_visit(
        &mut self,
        id: Uuid,
        now: OffsetDateTime,
    ) -> Result<(), StoreError>;
    /// Ends the visit for whoever knows its secret.
    async fn end_console_visit(
        &mut self,
        id: Uuid,
        secret: [u8; 32],
    ) -> Result<Option<ConsoleVisit>, StoreError>;
    /// Read without locking the child so logout can cascade from the login.
    async fn console_binding(&mut self, secret: [u8; 32]) -> Result<Option<[u8; 32]>, StoreError>;
    async fn console_grant(
        &mut self,
        secret: [u8; 32],
        now: OffsetDateTime,
        lock: bool,
    ) -> Result<Option<ConsoleGrant>, StoreError>;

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
    /// Requires a live request and, for a forced login, a sufficiently recent sign-in.
    async fn rebind_auth_request(
        &mut self,
        id_hash: [u8; 32],
        old: [u8; 32],
        new: [u8; 32],
        now: OffsetDateTime,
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
    /// The family and integration key of the token with this hash, whether
    /// it is live, used, revoked or expired. `None` if there is none.
    /// Changes nothing.
    async fn refresh_token_family(
        &mut self,
        token_hash: [u8; 32],
    ) -> Result<Option<RefreshFamily>, StoreError>;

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
        kind: EnvelopeKind,
    ) -> Result<Option<EnvelopeRow>, StoreError> {
        Ok(self
            .versioned_envelope(account, id, viewer, kind)
            .await?
            .map(|(row, _)| row))
    }
    async fn consistent_list(&mut self) -> Result<(), StoreError> {
        Ok(())
    }
    async fn versioned_envelope(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
        viewer: &Viewer,
        kind: EnvelopeKind,
    ) -> Result<Option<(EnvelopeRow, u64)>, StoreError>;
    /// Writes every mutable column of `envelope` and adds one to `version`,
    /// only if the envelope is visible and its version is `expected`.
    /// Advances an enabled policy in the same transaction. Roll back on error.
    /// A lost version returns false and changes nothing.
    async fn update_envelope_if_version(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: &EnvelopeRow,
        expected: u64,
    ) -> Result<bool, StoreError> {
        self.update_with_policy(account, viewer, envelope, expected, None)
            .await
    }
    /// For a change whose time is `last_status_at`. Any other change names its
    /// time through [`Tx::update_versioned`].
    async fn update_with_policy(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: &EnvelopeRow,
        expected: u64,
        policy: Option<&WorkflowRow>,
    ) -> Result<bool, StoreError> {
        self.update_versioned(
            account,
            viewer,
            envelope,
            expected,
            policy,
            Some(envelope.last_status_at),
        )
        .await
    }
    /// `edited` is the time of the change; the stored one never goes back.
    /// Only preparation passes None. It still advances the storage version.
    async fn update_versioned(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: &EnvelopeRow,
        expected: u64,
        policy: Option<&WorkflowRow>,
        edited: Option<OffsetDateTime>,
    ) -> Result<bool, StoreError>;
    async fn edit_revision(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
        viewer: &Viewer,
        kind: EnvelopeKind,
    ) -> Result<Option<u64>, StoreError>;

    /// The envelope's recipients by routing order, then recipient ID.
    async fn recipients(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Vec<RecipientRow>, StoreError>;
    /// False if the envelope is not visible. `Conflict` on a repeated
    /// recipient ID in the envelope or a repeated GUID anywhere.
    async fn insert_recipient(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        recipient: &RecipientRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// Updates the recipient with the row's recipient ID; its GUID stays. A
    /// new name, address, client user ID or access code hash raises
    /// `auth_version` and clears the count of wrong codes and the lock; a new
    /// address or client user ID raises `link_version`; each but the code
    /// clears `disclosure`, whatever the row says, and deletes what the
    /// recipient has entered: their saved values, and their adopted signatures
    /// with the `blob` rows that nothing else refers to.
    /// False if there is none or the envelope is not visible.
    async fn update_recipient(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        recipient: &RecipientRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// Deletes the recipient with everything of theirs, and the `blob` rows of
    /// their adopted signatures that nothing else refers to. False if there is
    /// no such recipient or the envelope is not visible.
    async fn delete_recipient(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        recipient_id: u32,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;

    /// The envelope's documents by order, then document ID. A reflow comes
    /// with its settings only (`document` `None`): see
    /// [`Tx::document_reflow`].
    async fn documents(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Vec<DocumentRow>, StoreError>;
    /// False if the envelope is not visible, or the row's blob or its
    /// source's is not the account's. `Conflict` on a repeated document ID, or on a blob that
    /// already backs a document (a blob backs at most one). A row with a
    /// reflow needs its resolved document (`Db` error otherwise).
    async fn insert_document(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document: &DocumentRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// Moves a document to another place in the envelope's order.
    async fn order_document(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        order: u32,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// Points the document with the row's ID at the row's blob, source,
    /// reflow and metadata: a row without a source or a reflow clears the
    /// stored one. Deletes the old `blob` row, and the old source's if the
    /// row doesn't keep it, and returns their metas (the blob's first), in
    /// this transaction. `None`, and nothing changes, if there is no such
    /// document, the envelope is not visible or a new blob is not the
    /// account's. `Conflict` if the new blob already backs a document. A
    /// row with a reflow needs its resolved document (`Db` error otherwise).
    async fn replace_document(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document: &DocumentRow,
        kind: EnvelopeKind,
    ) -> Result<Option<Vec<BlobMeta>>, StoreError>;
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
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// Deletes the document and its `blob` row, and its source's, and
    /// returns their metas (the blob's first), in this transaction. `None`
    /// if there is no such document or the envelope is not visible.
    async fn delete_document(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        kind: EnvelopeKind,
    ) -> Result<Option<Vec<BlobMeta>>, StoreError>;
    /// The document's reflow settings and resolved document (Plan 2.4).
    /// `None` if it has none, there is no such document or the envelope is
    /// not visible.
    async fn document_reflow(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        kind: EnvelopeKind,
    ) -> Result<Option<StoredReflow>, StoreError>;

    /// The envelope's custom fields by field ID.
    async fn custom_fields(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Vec<CustomFieldRow>, StoreError>;
    /// False if the envelope is not visible. `Conflict` on a repeated field
    /// ID or name in the envelope.
    async fn insert_custom_field(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        field: &CustomFieldRow,
        kind: EnvelopeKind,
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
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// False if there is no such field or the envelope is not visible.
    async fn delete_custom_field(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        field_id: u32,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;

    /// Appends the event to its envelope's chain. False if the envelope is
    /// not visible. `Conflict` on a repeated `seq` in the envelope.
    async fn append_audit_event(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        event: &AuditEventRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// The envelope's event with the highest `seq`.
    async fn last_audit_event(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Option<AuditEventRow>, StoreError>;
    /// The envelope's events by `seq`.
    async fn audit_events(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Vec<AuditEventRow>, StoreError>;

    /// The template's row, if the template is visible to `viewer`.
    async fn template_row(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Option<TemplateRow>, StoreError>;
    /// Writes the template's row on create: `name`, `description`, who changed
    /// it and when. False if the template is not visible.
    async fn insert_template_row(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
        row: &TemplateRow,
    ) -> Result<bool, StoreError>;
    /// Writes the row's `name`, `description`, who changed it and when; never
    /// `last_used_at`. False if the template is not visible.
    async fn update_template_row(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
        row: &TemplateRow,
    ) -> Result<bool, StoreError>;
    /// Writes only `last_used_at` on use, and never an earlier time than it has. False if hidden or in the recycle bin.
    async fn use_template(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
        at: OffsetDateTime,
    ) -> Result<bool, StoreError>;
    /// People still expected to act at the current routing order.
    async fn next_people(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        ids: &[EnvelopeId],
    ) -> Result<Vec<(EnvelopeId, String)>, StoreError>;

    /// The account's envelopes visible to `viewer` that match `filter`
    /// (see [`EnvelopeFilter`]), in its order, then by ID, from
    /// `filter.start`, at most `filter.count` of them; and how many match in
    /// all, `start` and `count` aside. The account, viewer and every filter
    /// are in the statement's `WHERE`, each value a bound parameter.
    async fn list_envelopes(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        filter: &EnvelopeFilter,
    ) -> Result<(Vec<EnvelopeRow>, u64), StoreError>;
    /// The account's templates visible to `viewer` that match `filter`, with
    /// their `template` rows, sorted as `filter` says and then by ID, from
    /// `filter.start`, at most `filter.count`; and how many match in all.
    async fn list_templates(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        filter: &TemplateFilter,
    ) -> Result<(Vec<(EnvelopeRow, TemplateRow)>, u64), StoreError>;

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

    // ------------------------------------------- preparation, pages and tabs
    //
    // Plan 1.4b (spec §12). Every method takes the account and the `Viewer`
    // and checks in its first statement on the envelope's rows that the
    // envelope is visible (the trait doc names the later statements of the
    // same method that rely on it): an envelope of another account or
    // another sender reads as absent and changes nothing. A row whose
    // envelope differs from the call's is a `Db` error. None of these is a
    // compare-and-set: the caller runs the envelope's in the same
    // transaction.

    /// The envelope's preparation state.
    async fn envelope_prep(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Option<EnvelopePrepRow>, StoreError>;
    /// Writes the envelope's preparation state. False if it is not visible.
    async fn set_envelope_prep(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        prep: &EnvelopePrepRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// The preparation state of the envelope's documents, by order, then
    /// document ID.
    async fn document_preps(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Vec<DocumentPrepRow>, StoreError>;
    /// Writes the preparation state of the document with the row's ID, in
    /// one `UPDATE` of its row (which locks it on PostgreSQL). False if
    /// there is no such document, the envelope is not visible, or the
    /// working copy is not a blob of the account or is the document's own
    /// original. `Conflict` if the working copy already backs another
    /// document's.
    async fn set_document_prep(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        prep: &DocumentPrepRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;

    /// The document's stored pages, by page number.
    async fn pages(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        kind: EnvelopeKind,
    ) -> Result<Vec<PageRow>, StoreError>;
    /// Inside a preparation's transaction (spec §8.2, §9.1): keeps the
    /// stored pages, and their `pageId`s, when their count and sizes (as
    /// exact `f64`s) equal those of `pages`, and replaces them otherwise.
    /// True when it replaced. False, and nothing changes, if the document
    /// is not there or the envelope is not visible. Every row must name
    /// `document_id`, the pages must be numbered 1 to n in order with
    /// distinct `pageId`s, and there must be at least one (else a `Db`
    /// error before any write). A row that clashes with a stored one is an
    /// error, never skipped.
    async fn keep_or_replace_pages(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        pages: &[PageRow],
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// Stores the page list a read derived from `opened_blob` (spec §8.2),
    /// only if that blob is still the document's current one (its working
    /// copy, else its original) and the document has no page yet: one
    /// conditional insert, `ON CONFLICT DO NOTHING`, with no version change
    /// and no audit event. On PostgreSQL its condition locks the document
    /// row (`FOR SHARE`). The list has the shape `keep_or_replace_pages`
    /// asks for. [`InsertPages::Inserted`] only when every row was stored;
    /// when none was (the condition was false, or on PostgreSQL the
    /// primary key stopped each row of a list committed meanwhile), a
    /// second statement tells [`InsertPages::ListExists`] from
    /// [`InsertPages::BlobNotCurrent`]. Some rows but not all (a list mixed
    /// with one committed meanwhile) is a `Db` error: the caller rolls
    /// back, and no list is stored in part.
    #[allow(clippy::too_many_arguments)]
    async fn insert_pages_if_none(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        opened_blob: BlobId,
        pages: &[PageRow],
        kind: EnvelopeKind,
    ) -> Result<InsertPages, StoreError>;
    /// Deletes the document's page list; call it after the `UPDATE` of the
    /// document row. Returns how many pages it deleted.
    async fn delete_pages(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        kind: EnvelopeKind,
    ) -> Result<u64, StoreError>;

    /// The envelope's tabs that match `filter`, by `seq`.
    async fn tabs(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
        filter: &TabFilter,
    ) -> Result<Vec<TabRow>, StoreError>;
    /// The recipient's radio group on `document_id` named `group_name`,
    /// compared byte for byte (SQL `=` under the default collation, never a
    /// case fold).
    #[allow(clippy::too_many_arguments)]
    async fn find_radio_group(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        recipient_id: u32,
        group_name: &str,
        document_id: u32,
        kind: EnvelopeKind,
    ) -> Result<Option<TabRow>, StoreError>;
    /// Inserts the tab with the next `seq` of the envelope, whatever the
    /// row says. False if the envelope is not visible, or the row names a
    /// group that is not a radio group of the envelope with the row's
    /// recipient and document. `Conflict` on a repeated
    /// `tab_id`. A row of the wrong shape (see [`TabRow`]) is a `Db` error.
    async fn insert_tab(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        tab: &TabRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// Writes the document, position, label, value, flags, order and props
    /// of the tab with the row's `tab_id`; its type, recipient, group,
    /// origin and `seq` stay. With [`Detach::Yes`] an anchor-placed tab
    /// becomes `fixed` without a source in the same statement, and when its
    /// `tab_id` is its source's `source_id`, the source and its other
    /// placed tabs move to `new_source_id` (spec §6.6). A source that is
    /// left without a placed tab is `deleted`, as `delete_tab` leaves it.
    /// False if there is no such tab, the stored tab's type, group or
    /// recipient is not the row's, or the envelope is not visible.
    async fn update_tab(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        tab: &TabRow,
        detach: Detach,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// Gives a fixed tab another holder. A group's radios are moved one by
    /// one with it.
    async fn move_tab(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        tab_id: TabId,
        recipient_id: u32,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// Deletes the tab (a group with its radios). A tab placed from a
    /// source that leaves no tab placed from it sets the source `deleted`;
    /// a radio that leaves its group without radios deletes the group too,
    /// unless a source of the group is still `pending` or `placed`. False
    /// if there is no such tab or the envelope is not visible.
    async fn delete_tab(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        tab_id: TabId,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// Deletes the placed tabs `placed` names (see [`Placed`]) and returns
    /// how many.
    async fn delete_placed_tabs(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        placed: Placed,
        kind: EnvelopeKind,
    ) -> Result<u64, StoreError>;

    /// The envelope's anchor sources, by source ID.
    async fn anchor_sources(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<Vec<AnchorSourceRow>, StoreError>;
    /// False if the envelope is not visible, or the row names a group that
    /// is not a radio group of the envelope. `Conflict` on a repeated
    /// source ID.
    async fn insert_anchor_source(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        source: &AnchorSourceRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// Writes the sent fields (not the anchor) of the source `source_id`
    /// unless it is `deleted`. False otherwise. The tabs placed from it
    /// stay as they are.
    async fn update_anchor_source(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        source_id: TabId,
        source: &AnchorSourceRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// Sets the `pending` source `source_id` `deleted`; for an anchored
    /// radio, its group goes as `delete_tab` of its last radio would take
    /// it. False if there is no such pending source.
    async fn delete_anchor_source(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        source_id: TabId,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;
    /// Sets the source's state. A `deleted` source stays deleted: false.
    /// An anchored radio set `absent` takes its group, and with it the
    /// group's sources, when the group has no radio and no `pending` or
    /// `placed` source left.
    async fn set_anchor_source_state(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        source_id: TabId,
        state: SourceState,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;

    /// First locks the document row (`FOR UPDATE` on PostgreSQL), then
    /// deletes, in this order, the document's `page_image` rows, their
    /// image `blob` rows, and for [`Derived::All`] the working copy's
    /// column and `blob` row. Returns their metas (images, then the working
    /// copy) for the caller to delete after the commit. Call it before any
    /// write that deletes the document's blob or working copy. Nothing if
    /// there is no such document or the envelope is not visible.
    async fn take_derived_blobs(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        document_id: u32,
        derived: Derived,
        kind: EnvelopeKind,
    ) -> Result<Vec<BlobMeta>, StoreError>;
    /// The cached image of `page` of `rendered_blob` at `width` pixels.
    #[allow(clippy::too_many_arguments)]
    async fn page_image(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        rendered_blob: BlobId,
        page: u32,
        width: u32,
        kind: EnvelopeKind,
    ) -> Result<Option<PageImageRow>, StoreError>;
    /// One conditional insert, `ON CONFLICT DO NOTHING`: only if the
    /// row's `rendered_blob_id` is the document's current blob (its
    /// condition locks the document row `FOR SHARE` on PostgreSQL) and its
    /// `blob_id` is a blob of the account other than the document's
    /// original and working copy. Insert the image's `blob` row before it;
    /// on false, roll back.
    async fn insert_page_image_if_current(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        image: &PageImageRow,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;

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
    /// `blob` rows are deleted too, with those of their working copies and
    /// cached page images, read after the documents' lock: `Purged` with
    /// their metas (the documents' by document ID, then the working copies',
    /// then the images'), for the caller to delete the objects after the
    /// commit. Otherwise nothing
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

    async fn commit_for(self: Box<Self>, held: Held) -> Result<(), StoreError> {
        self.check_lock(&held.lock)?;
        self.commit().await
    }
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

pub struct ConsoleGrant {
    pub scope: String,
    pub session_hash: [u8; 32],
    pub user_id: UserId,
    pub account_id: Option<AccountId>,
    pub expires_at: OffsetDateTime,
}

/// What an application may open the console for, once.
pub struct ConsoleTicket {
    pub issuer: UserId,
    pub client: IntegrationKeyId,
    pub account: AccountId,
    pub kind: String,
    pub target: Option<EnvelopeId>,
    /// JSON.
    pub settings: String,
    pub return_url: Option<String>,
    pub expires_at: OffsetDateTime,
}

/// A browser that came in with a ticket.
pub struct ConsoleVisit {
    pub id: Uuid,
    pub secret_hash: [u8; 32],
    pub issuer: UserId,
    pub client: IntegrationKeyId,
    pub account: AccountId,
    pub kind: String,
    pub target: Option<EnvelopeId>,
    /// JSON.
    pub settings: String,
    pub return_url: Option<String>,
    pub start_step: String,
    pub current_step: String,
    pub started_at: OffsetDateTime,
    pub last_active_at: OffsetDateTime,
}

impl ConsoleVisit {
    /// When it ends unless somebody does something in it.
    pub fn ends_at(&self) -> OffsetDateTime {
        (self.last_active_at + VISIT_IDLE).min(self.started_at + VISIT_LIMIT)
    }

    /// The record of its end by time.
    pub fn timed_out(&self) -> ConsoleAccess {
        let kinds = ["sender", "edit", "correct", "console"];
        ConsoleAccess {
            owner: None,
            client: Some(self.client),
            visit_kind: kinds.into_iter().find(|kind| *kind == self.kind),
            envelope: self.target,
            affected_ids: vec![],
            version: None,
            request_id: None,
            at: self.ends_at(),
            kind: "sessionEnd",
            outcome: "success",
            actor: Some(self.issuer),
            account: Some(self.account),
        }
    }
}

/// Without a change that long, a visit is over.
pub const VISIT_IDLE: time::Duration = time::Duration::minutes(30);
/// For so long after its end a visit's holder can ask for the way back.
pub const VISIT_EXIT: time::Duration = time::Duration::minutes(5);
/// No visit lasts longer, whatever happens in it.
pub const VISIT_LIMIT: time::Duration = time::Duration::hours(2);

pub struct ReceiptKey {
    pub actor: UserId,
    pub account: AccountId,
    pub scope: String,
    pub request: String,
}
pub struct ConsoleUpload {
    pub envelope: Option<EnvelopeId>,
    pub meta: BlobMeta,
    pub name: String,
    pub extension: String,
    pub expires: OffsetDateTime,
}
pub struct ConsoleReceipt {
    pub digest: Vec<u8>,
    pub kind: String,
    pub id: String,
    pub revision: Option<String>,
}
pub struct ConsoleAccess {
    pub owner: Option<UserId>,
    pub client: Option<IntegrationKeyId>,
    pub visit_kind: Option<&'static str>,
    pub envelope: Option<EnvelopeId>,
    pub affected_ids: Vec<String>,
    pub version: Option<u64>,
    pub request_id: Option<String>,
    pub at: OffsetDateTime,
    pub kind: &'static str,
    pub outcome: &'static str,
    pub actor: Option<UserId>,
    pub account: Option<AccountId>,
}

impl ConsoleAccess {
    fn affected_json(&self) -> Result<String, StoreError> {
        serde_json::to_string(&self.affected_ids)
            .map_err(|_| StoreError::Db("invalid affected IDs".into()))
    }
}
