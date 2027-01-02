//! Signing rows (Plan 1.5 spec §7.3) and [`SigningTx`], the part of a
//! transaction that reads and writes them.
//!
//! **Whose.** Every row belongs to a recipient by GUID, and goes with it. The
//! account and the envelope come from the joins, never from the row.
//!
//! **Lock order.** The envelope, the recipient, the member, the session, then the rest.
//! Lock only the member being served. Read lists and queue mail without
//! locking other members. Delivery checks each addressee again.
//! On PostgreSQL each method that works on a session, or opens one, takes the
//! row locks of its envelope and its recipient before it checks anything;
//! whoever else writes the envelope takes that lock first
//! ([`SigningTx::lock_envelope`]). A SQLite transaction holds the
//! whole database's write lock.
//!
//! **Secrets.** Tokens and session secrets come in as SHA-256 only. No `Debug`
//! here shows a hash, an address, a value or a URL.
use crate::EnvelopeKind;

use std::collections::HashSet;
use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use sha2::{Digest, Sha256};
use signxline_core::access_code::CodeCheck;
use signxline_core::audit::Actor;
use signxline_core::mail::MailKind;
use signxline_core::{AccountId, BlobId, EnvelopeId, RecipientIdGuid, Secret};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{RecipientRow, StoreError, TabRow, Viewer};

/// The job kind that sends a mail. Its payload is `{mail}`.
pub const DELIVER_MAIL_KIND: &str = "deliver_mail";

/// How often a mail's job may run.
pub const DELIVER_MAIL_MAX_ATTEMPTS: u32 = 12;

/// How long a session lasts at most, however busy it is.
pub const SIGNING_SESSION_MAX: time::Duration = time::Duration::hours(12);

/// The wrong access codes in a row that lock a recipient.
pub(crate) const CODES_BEFORE_LOCK: i32 = 5;

/// How long that lock lasts.
pub(crate) const CODE_LOCK: time::Duration = time::Duration::minutes(15);

/// How long the check of an access code may take. It takes well under a second;
/// an attempt still open after this has lost whoever checked it.
pub const CODE_CHECK_MAX: time::Duration = time::Duration::minutes(1);

/// SQL: none of the attempts that led to the `code_lock` is open any more.
pub(crate) const LOCK_IS_KNOWN: &str = "NOT EXISTS (SELECT 1 FROM code_attempt a
     WHERE a.recipient_guid = code_lock.recipient_guid
       AND a.number BETWEEN code_lock.first_number AND code_lock.last_number)";

/// How long an ended session is kept, so that its page learns where to go.
pub(crate) const ENDED_SESSION_KEPT: time::Duration = time::Duration::hours(24);

/// How long a view is kept after it expired, for the same reason.
pub(crate) const EXPIRED_VIEW_KEPT: time::Duration = time::Duration::days(30);

/// A link of an invitation.
#[derive(Clone, PartialEq, Eq)]
pub struct SigningLinkRow {
    pub member: Option<crate::MemberId>,

    /// SHA-256 of the link's token.
    pub token_hash: [u8; 32],
    pub guid: RecipientIdGuid,
    /// The recipient's when it was made; the link ends when that goes up.
    pub link_version: u32,
    pub created_at: OffsetDateTime,
    /// The link is valid while `expires_at > now`.
    pub expires_at: OffsetDateTime,
}

impl fmt::Debug for SigningLinkRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SigningLinkRow")
            .field("guid", &self.guid)
            .field("link_version", &self.link_version)
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// Where a recipient is, from the joins; never stored twice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecipientAt {
    pub account: AccountId,
    pub envelope: EnvelopeId,
    pub recipient: u32,
    pub guid: RecipientIdGuid,
    pub auth_version: u32,
}

/// What a transaction needs to check a session again.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SessionGrant {
    pub member: Option<crate::MemberId>,
    pub hold: Option<u32>,
    pub session: Uuid,
    pub secret_hash: [u8; 32],
    pub at: RecipientAt,
}

impl fmt::Debug for SessionGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionGrant")
            .field("session", &self.session)
            .field("at", &self.at)
            .finish_non_exhaustive()
    }
}

/// An embedded view: a URL that opens one session, once.
#[derive(Clone, PartialEq)]
pub struct RecipientViewRow {
    /// SHA-256 of the URL's token.
    pub token_hash: [u8; 32],
    pub guid: RecipientIdGuid,
    /// The recipient's when it was made; the view ends when that goes up.
    pub auth_version: u32,
    /// May hold a token of the sender's app.
    pub return_url: String,
    pub frame_ancestors: Vec<String>,
    /// How the sender's app says it knows the recipient. Opaque to the store.
    pub authentication: Value,
    pub created_at: OffsetDateTime,
    /// The view opens while `expires_at > now`.
    pub expires_at: OffsetDateTime,
    pub used_at: Option<OffsetDateTime>,
}

impl fmt::Debug for RecipientViewRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecipientViewRow")
            .field("guid", &self.guid)
            .field("auth_version", &self.auth_version)
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .field("used_at", &self.used_at)
            .finish_non_exhaustive()
    }
}

/// A browser that came in by a link or a view.
#[derive(Clone, PartialEq, Eq)]
pub struct SigningSessionRow {
    pub member: Option<crate::MemberId>,
    pub hold: Option<u32>,
    /// In the API's paths; no secret.
    pub id: Uuid,
    /// SHA-256 of the cookie's secret.
    pub secret_hash: [u8; 32],
    pub guid: RecipientIdGuid,
    /// The recipient's when it was opened; the session ends when that goes up.
    pub auth_version: u32,
    /// The `token_hash` of the view that opened it; none for a link.
    pub view: Option<[u8; 32]>,
    /// The access code was given in this session.
    pub access_ok: bool,
    pub phone_proved_at: Option<OffsetDateTime>,
    pub read_only: bool,
    /// It is the host's, who only hands the device over.
    pub host: bool,
    pub ended_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    pub last_seen_at: OffsetDateTime,
}

impl fmt::Debug for SigningSessionRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SigningSessionRow")
            .field("id", &self.id)
            .field("guid", &self.guid)
            .field("auth_version", &self.auth_version)
            .field("by_view", &self.view.is_some())
            .field("access_ok", &self.access_ok)
            .field("read_only", &self.read_only)
            .field("host", &self.host)
            .field("ended_at", &self.ended_at)
            .field("created_at", &self.created_at)
            .field("last_seen_at", &self.last_seen_at)
            .finish_non_exhaustive()
    }
}

/// What became of a signer's write that has nothing else to tell.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checked {
    Done,
    /// The session doesn't hold, or may not do this. Nothing was written.
    Refused,
}

/// Whether an access code may be tried.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodeAttempt {
    /// It is counted already.
    Allowed {
        /// How many there are by now since the last right code: the fifth
        /// locks the recipient.
        attempt: u32,
        /// Names it for [`SigningTx::settle_code_attempt`]. It only grows.
        number: u64,
        /// The hash to check the code against.
        hash: Secret,
    },
    Locked {
        until: OffsetDateTime,
    },
    /// The session doesn't hold, or isn't asked for a code. Nothing was
    /// counted.
    Refused,
}

/// What became of an attempt at the access code.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Settled {
    /// The session has given the code.
    Right,
    Wrong {
        /// This was the last open one of the five that lock the recipient, and
        /// none of them was right. Given once for each lock, here or in
        /// [`LostCodes`]; whoever gets it tells of the lock.
        locks: Option<CodeLock>,
    },
    /// Right, but the session is over by now, so it was given nothing. The
    /// attempts up to this one don't count any more.
    Over,
    /// The session has no such attempt open. Nothing was settled.
    Refused,
}

/// A lock to tell of, as it was when it began.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeLock {
    /// The recipient, with the name they had.
    pub by: Actor,
    /// The recipient's then. If they have another now, the lock ended with it.
    pub auth_version: u32,
    pub began_at: OffsetDateTime,
}

/// An attempt at the access code whose result nobody will know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LostCode {
    /// The recipient, with the name they had.
    pub by: Actor,
    pub started_at: OffsetDateTime,
}

/// What [`SigningTx::settle_lost_codes`] settled. Whoever gets it records it.
#[must_use]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LostCodes {
    /// The attempts that now count as wrong, in their order.
    pub attempts: Vec<LostCode>,
    /// The locks to be told now, the oldest first. They may have ended.
    pub locks: Vec<CodeLock>,
}

/// The result of opening a link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkUse {
    Opened(Box<SigningSessionRow>, RecipientAt),
    /// It would open, but there is nothing left to sign: the envelope is
    /// final, or the recipient has signed. No more is told.
    Ended,
    /// There is none, it has expired, or it is from before a change of the
    /// recipient.
    Unknown,
}

/// The result of opening a view.
#[derive(Clone, Debug, PartialEq)]
pub enum ViewUse {
    Opened(Box<RecipientViewRow>, Box<SigningSessionRow>, RecipientAt),
    /// Opened before, expired, or made for the recipient as they were.
    Spent(RecipientViewRow),
    Unknown,
}

/// The result of saving a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Save {
    Saved,
    /// Another save got ahead, with this number.
    Behind {
        seq: u64,
    },
    /// The session is over, or can't fill in fields now.
    Refused,
}

/// Whom a mail goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailTarget {
    Recipient(RecipientIdGuid),
    Member(RecipientIdGuid, crate::MemberId),
    /// The sender of this envelope.
    Sender(EnvelopeId),
}
impl MailTarget {
    pub fn member(self) -> Option<crate::MemberId> {
        if let Self::Member(_, m) = self {
            Some(m)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailStatus {
    Queued,
    Sent,
    /// It no longer applied when it was to be sent.
    Dropped,
    /// Given up, when its job had failed. It may have arrived all the same, see [`MailPlace::in_doubt`].
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoticeStamp {
    pub generation: i64,
    pub occurrence: i64,
    pub address_version: i64,
}

/// A mail to send. Its text and its link are made when it is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailRow {
    pub channel: crate::Channel,
    /// Whether it goes by WhatsApp and not as a text. The store sets it from
    /// the recipient's address; what a caller gives is ignored.
    pub whatsapp: bool,
    pub id: Uuid,
    pub to: MailTarget,
    pub notice: Option<NoticeStamp>,
    /// An invitation that was queued close to the deadline names it, in place of
    /// a warning of its own.
    pub carries_warning: bool,
    pub kind: MailKind,
    pub status: MailStatus,
}

/// A mail with where it belongs, from the joins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailPlace {
    pub mail: MailRow,
    pub account: AccountId,
    pub envelope: EnvelopeId,
    /// The recipient still has the address they had when the mail was stored.
    /// True for a mail to the sender.
    pub same_address: bool,
    /// The result of an attempt isn't known: the mail may have arrived. So it
    /// is from [`SigningTx::begin_mail`] on, until [`SigningTx::refuse_mail`].
    pub in_doubt: bool,
    /// The provider said that the text did not arrive.
    pub undelivered: bool,
}

/// Never updated. The newest one is offered for further fields.
#[derive(Clone, PartialEq, Eq)]
pub struct AdoptedSignatureRow {
    pub id: Uuid,
    pub guid: RecipientIdGuid,
    pub initials: bool,
    pub method: String,
    pub font: Option<String>,
    pub blob: BlobId,
    pub sha256: [u8; 32],
    pub created_at: OffsetDateTime,
}

impl fmt::Debug for AdoptedSignatureRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdoptedSignatureRow")
            .field("id", &self.id)
            .field("guid", &self.guid)
            .field("initials", &self.initials)
            .field("method", &self.method)
            .field("blob", &self.blob)
            .field("created_at", &self.created_at)
            .finish_non_exhaustive()
    }
}

/// The signing part of a [`Tx`](crate::Tx).
///
/// The methods that write for a signer take a [`SessionGrant`]. Each first
/// checks, under the row locks of the envelope and the recipient, that its
/// session holds at `now`, as [`signing_session`](Self::signing_session) says,
/// and is the one of `grant.at`. If not, the answer is `Refused` and nothing is written; an error
/// is only ever a fault.
#[async_trait]
pub trait SigningTx: Send {
    /// Admit a member after any required code, under the envelope lock.
    async fn enter_hold(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Hold, StoreError>;
    /// Back a download code challenge with the shared attempt ledger.
    /// The hash has no corresponding wire credential.
    async fn download_challenge(
        &mut self,
        grant: &SessionGrant,
        now: OffsetDateTime,
    ) -> Result<(), StoreError>;
    /// Locks the envelope's row until the end of the transaction. For one that
    /// takes a recipient's lock and then writes the envelope, which would
    /// otherwise take the two in the wrong order. False if it is not visible.
    async fn lock_envelope(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError>;

    /// Locate the envelope before consuming a view or creating a session.
    /// This lookup grants no access.
    async fn signing_place(
        &mut self,
        token_hash: [u8; 32],
        view: bool,
    ) -> Result<Option<RecipientAt>, StoreError>;

    async fn insert_signing_link(&mut self, link: &SigningLinkRow) -> Result<(), StoreError>;
    /// Opens a session by the link, if it has not expired, is at its
    /// recipient's `link_version`, the recipient has no `client_user_id` and
    /// hasn't signed, and the envelope is open. Takes the locks of the envelope
    /// and the recipient first, so that a void at the same moment either comes
    /// later or ends the link.
    async fn open_signing_link(
        &mut self,
        token_hash: [u8; 32],
        session: Uuid,
        secret_hash: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<LinkUse, StoreError>;

    async fn insert_recipient_view(&mut self, view: &RecipientViewRow) -> Result<(), StoreError>;
    /// The view, whether it can still be opened or not.
    async fn recipient_view(
        &mut self,
        token_hash: [u8; 32],
    ) -> Result<Option<RecipientViewRow>, StoreError>;
    /// Opens a session by the view, which then is used: of two at once, one
    /// gets `Opened`. The session may only read if there was nothing left to
    /// sign by then. Locks as [`open_signing_link`](Self::open_signing_link).
    async fn open_recipient_view(
        &mut self,
        token_hash: [u8; 32],
        session: Uuid,
        secret_hash: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<ViewUse, StoreError>;

    /// Check membership and the session for a code or waiting screen.
    /// This allows a pending session. It never grants access to content.
    async fn challenge_session(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Option<SigningSessionRow>, StoreError>;

    /// The session of `grant`, if it holds at `now` as
    /// [`signing_session`](Self::signing_session) says, and is the one of the
    /// whole `grant.at`. One that isn't stays as it was: a refused call is no
    /// activity.
    async fn granted_session(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Option<SigningSessionRow>, StoreError>;
    /// The same for the session of a host, which `granted_session` and
    /// everything that acts for the signer refuse.
    async fn host_session(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Option<SigningSessionRow>, StoreError>;
    /// Makes the host's session `grant` the guest's `session`, and ends every
    /// other session and view of the recipient. The guest starts anew: they have
    /// not said who they are, given a code or accepted a disclosure. None, and
    /// nothing changes, if the session doesn't hold or nothing is left to sign.
    async fn hand_over(
        &mut self,
        grant: &SessionGrant,
        session: Uuid,
        secret_hash: [u8; 32],
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Option<(SigningSessionRow, RecipientAt)>, StoreError>;
    /// The guest says once, after the access code, that they are the one named.
    async fn confirm_guest(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Checked, StoreError>;
    /// Includes members waiting for a code or hold. Use granted_session for content.
    /// The session, for whoever knows only its ID and secret, if it holds at
    /// `now`: not ended, seen less than `idle` ago, no older than [`SIGNING_SESSION_MAX`], and at its recipient's
    /// `auth_version`. Moves its `last_seen_at`. Takes the row locks of the
    /// envelope and the recipient first, so what it says stays true until the
    /// end of the transaction, which may go on to write either.
    async fn signing_session(
        &mut self,
        id: Uuid,
        secret_hash: [u8; 32],
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Option<(SigningSessionRow, RecipientAt)>, StoreError>;
    /// The row of a session whatever its state, with its recipient as they are
    /// now, only for where its page goes
    /// after [`signing_session`](Self::signing_session) gave none. It never
    /// authorises anything: it checks neither that the session holds nor that
    /// it is over. A row is kept 24 hours after its end.
    async fn session_for_redirect(
        &mut self,
        id: Uuid,
        secret_hash: [u8; 32],
    ) -> Result<Option<(SigningSessionRow, RecipientAt)>, StoreError>;
    /// Gives the session the right to read only.
    async fn grant_read_only(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Checked, StoreError>;
    /// Ends the session.
    async fn end_signing_session(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Checked, StoreError>;

    /// Checks membership, without requiring or taking a hold.
    /// Counts an attempt at the access code, before the code is checked, under
    /// the recipient's lock. The fifth in a row still counts as allowed and
    /// locks the recipient for 15 minutes; after that the count starts again.
    /// Commit it before checking the code. `Refused`, and not counted, unless
    /// the session is asked for one: there is a code, the session has not given
    /// it, and the recipient isn't waiting for their turn. Whether they or the
    /// envelope have finished doesn't matter: the code comes first.
    async fn begin_code_attempt(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<CodeAttempt, StoreError>;
    /// Only a right code tries to take the hold. Busy leaves the code accepted.
    /// Ends the open attempt `number` of the session, once, with what `check`
    /// says of its code. One compared with another hash than the attempt was
    /// given is wrong, and so is any begun [`CODE_CHECK_MAX`] ago or longer.
    ///
    /// A right one lets the session in. It and those before it don't count any
    /// more, those begun later do, and the lock is lifted if fewer than 5 are
    /// left. In whatever order right ones come, the latest decides. One from
    /// before a lock that has run out changes nothing in the count that started
    /// after it. A new code ends the session, so the right old one gives
    /// nothing.
    async fn settle_code_attempt(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
        number: u64,
        check: &CodeCheck,
    ) -> Result<Settled, StoreError>;
    /// Settles as wrong the recipient's attempts begun [`CODE_CHECK_MAX`] ago
    /// or longer: whoever checked them has died. Also gives the locks that
    /// nobody has told of though none of their attempts is open any more. Each
    /// attempt and each lock is given once. Locks the rows of the envelope and
    /// the recipient, in this order.
    async fn settle_lost_codes(
        &mut self,
        at: &RecipientAt,
        now: OffsetDateTime,
    ) -> Result<LostCodes, StoreError>;
    /// The same for all open attempts, however recent, and so for all locks:
    /// for a recipient who is about to be removed, and their attempts with them.
    /// The check that is still going on finds its attempt settled.
    async fn settle_open_codes(&mut self, at: &RecipientAt) -> Result<LostCodes, StoreError>;
    /// Up to `max` recipients for whom
    /// [`settle_lost_codes`](Self::settle_lost_codes) has something to do.
    async fn recipients_with_lost_codes(
        &mut self,
        now: OffsetDateTime,
        max: u32,
    ) -> Result<Vec<RecipientAt>, StoreError>;
    /// Until when no code can be tried, if the recipient is locked at `now`.
    async fn code_locked_until(
        &mut self,
        at: &RecipientAt,
        now: OffsetDateTime,
    ) -> Result<Option<OffsetDateTime>, StoreError>;

    /// Saves what the signer entered in `field`, or with `None` that they
    /// cleared it, if `seq` is above the stored one. The same number with the
    /// same value is `Saved` again. `Refused` unless the signer may fill in
    /// fields: the session has given the access code, if there is one, and is
    /// not read-only, and the recipient is `delivered` in an open envelope. A
    /// `field` that is no tab of the signer is a fault: whoever saves checks
    /// the value against the signer's fields first.
    async fn put_signing_value(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
        field: Uuid,
        seq: u64,
        value: Option<&Value>,
    ) -> Result<Save, StoreError>;
    /// Each answer, including a clear, with its last sequence number.
    async fn saved_answers(
        &mut self,
        at: &RecipientAt,
    ) -> Result<Vec<(Uuid, u64, Option<Value>)>, StoreError>;
    /// The saved values by field ID, without the cleared ones.
    async fn signing_values(&mut self, at: &RecipientAt) -> Result<Vec<(Uuid, Value)>, StoreError> {
        Ok(self
            .saved_answers(at)
            .await?
            .into_iter()
            .filter_map(|(id, _, v)| v.map(|value| (id, value)))
            .collect())
    }
    /// Deletes the signer's saved values, the cleared ones too.
    async fn delete_signing_values(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Checked, StoreError>;

    /// Writes what the signer finished with into their `tabs`: the `value`,
    /// the `props` and the `original_value` of each. Missing originals and repeated fills are faults.
    /// Nothing else of a row is written. A row that is no tab of the signer,
    /// or of another type than the stored one, is a fault. Asks only that the
    /// session holds, not that the recipient is `delivered`: a finish writes
    /// the recipient first.
    async fn fill_tabs(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
        tabs: &[TabRow],
    ) -> Result<Checked, StoreError>;

    /// Stores an adoption of the signer. `Refused` as in
    /// [`put_signing_value`](Self::put_signing_value). `Conflict` if the blob
    /// backs another adoption. A `Db` error if the blob isn't the account's or
    /// the adoption isn't the signer's.
    async fn insert_adopted_signature(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
        adopted: &AdoptedSignatureRow,
    ) -> Result<Checked, StoreError>;
    /// Remove an unused adoption and its blob metadata while the envelope is locked.
    async fn remove_adoption(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
        row: &AdoptedSignatureRow,
    ) -> Result<Checked, StoreError>;
    /// The recipient's adoptions, newest first.
    async fn adopted_signatures(
        &mut self,
        at: &RecipientAt,
    ) -> Result<Vec<AdoptedSignatureRow>, StoreError>;

    /// End queued texts without ending signing links. Their jobs record the drops.
    async fn invalidate_texts(&mut self, guid: RecipientIdGuid) -> Result<(), StoreError>;

    /// A handoff for this recipient and number, across reminder plans.
    async fn text_reminded(
        &mut self,
        guid: RecipientIdGuid,
        number: &str,
    ) -> Result<bool, StoreError>;

    /// Under the envelope lock. False at the limit.
    async fn reserve_text(&mut self, envelope: EnvelopeId, mail: Uuid) -> Result<bool, StoreError>;

    /// Only for a provider that was busy.
    async fn return_text(&mut self, envelope: EnvelopeId, mail: Uuid) -> Result<(), StoreError>;

    /// True once, when no outstanding attempt can give a slot back.
    async fn stop_texts(&mut self, envelope: EnvelopeId) -> Result<bool, StoreError>;

    async fn mark_text_link(&mut self, hash: &[u8; 32], download: bool) -> Result<(), StoreError>;
    async fn copy_download_origin(
        &mut self,
        hash: &[u8; 32],
        link: &[u8; 32],
    ) -> Result<(), StoreError>;
    async fn wait_for_text(
        &mut self,
        envelope: EnvelopeId,
        job: signxline_core::JobId,
        lease: &str,
    ) -> Result<bool, StoreError>;
    async fn reserve_phone_send(
        &mut self,
        job: Uuid,
        session: Uuid,
        way: &str,
        masked: &str,
    ) -> Result<(), StoreError>;
    /// Job and session IDs of reservations left by failed workers.
    async fn failed_phone_sends(&mut self) -> Result<Vec<(Uuid, Uuid)>, StoreError>;
    async fn take_phone_send(
        &mut self,
        job: Uuid,
        session: Uuid,
    ) -> Result<Option<(String, String)>, StoreError>;
    async fn report_opt_out(
        &mut self,
        envelope: EnvelopeId,
        number: &str,
        refused: bool,
    ) -> Result<(), StoreError>;

    /// Stores a mail, and with one to a recipient a hash of the address they
    /// have now. Mails about a guest go to the host's, but for the completed
    /// documents.
    async fn insert_mail(&mut self, mail: &MailRow) -> Result<(), StoreError>;
    async fn mail(&mut self, id: Uuid) -> Result<Option<MailRow>, StoreError>;
    /// The mail, and where it belongs. For the server's own work: it checks
    /// nobody's right to see the envelope.
    async fn mail_place(&mut self, id: Uuid) -> Result<Option<MailPlace>, StoreError>;
    /// Notes that an attempt to hand over the queued mail starts, which from
    /// then on may have been taken. False if the mail isn't queued.
    async fn begin_mail(&mut self, id: Uuid) -> Result<bool, StoreError>;
    /// Notes that an attempt was not taken, for certain. It takes back that one
    /// only: another whose result isn't known stays in doubt. False if none was.
    async fn refuse_mail(&mut self, id: Uuid) -> Result<bool, StoreError>;
    /// Notes that a text which the provider took, or may have taken, did not
    /// arrive. Its status stays. False if that is known already, or if it is
    /// no such text.
    async fn text_undelivered(&mut self, id: Uuid) -> Result<bool, StoreError>;
    /// Ends a queued mail. One that has ended otherwise can still turn out to be
    /// [`Sent`](MailStatus::Sent), and nothing else. False, and nothing changes,
    /// if it can't.
    async fn finish_mail(&mut self, id: Uuid, status: MailStatus) -> Result<bool, StoreError>;
    /// Drops queued notices and any other queued mails that are
    /// [in doubt](MailPlace::in_doubt), and returns them: for a recipient who is
    /// about to be removed, and their mails with them.
    async fn drop_doubtful_mails(
        &mut self,
        guid: RecipientIdGuid,
    ) -> Result<Vec<MailRow>, StoreError>;
    /// Drops the invitations to the recipient that are only queued. Returns how
    /// many.
    async fn drop_invitations(&mut self, guid: RecipientIdGuid) -> Result<u64, StoreError>;
    /// The mails still queued whose job has failed for good.
    async fn mails_of_failed_jobs(&mut self) -> Result<Vec<MailRow>, StoreError>;
    /// The envelope's recipients to whom an invitation may have gone at the
    /// address they have now: one that was sent, or is
    /// [in doubt](MailPlace::in_doubt). One that is only queued doesn't count,
    /// nor one that was refused.
    async fn invited_recipients(
        &mut self,
        account: AccountId,
        envelope: EnvelopeId,
    ) -> Result<HashSet<(RecipientIdGuid, Option<crate::MemberId>)>, StoreError>;

    /// Deletes links that have expired, sessions 24 hours after their end and
    /// views 30 days after they expired. One that nobody ended counts as ended
    /// at its greatest age. A session with an open attempt at the access code
    /// stays until that is settled, and so does its view. A row another
    /// transaction holds is left for the next call. Returns how many it
    /// deleted.
    async fn delete_expired_signing(&mut self, now: OffsetDateTime) -> Result<u64, StoreError>;
}

/// Who a recipient is, as far as what they entered depends on it.
pub(crate) struct Person {
    pub(crate) additional: Option<String>,
    pub(crate) number: Option<String>,
    pub(crate) group_id: Option<i64>,
    pub(crate) guid: String,
    pub(crate) name: String,
    pub(crate) email: String,
    pub(crate) client_user_id: Option<String>,
}

impl Person {
    /// Whether `row` makes the recipient someone else.
    pub(crate) fn is_replaced_by(&self, row: &RecipientRow) -> bool {
        self.name != row.name
            || self.number.as_deref() != row.number()
            || (self.number.is_none() && self.email != row.email)
            || self.group_id != row.group_id().map(|id| id.0)
            || self.client_user_id != row.client_user_id
    }
}

/// A session as it begins, by a link.
pub(crate) fn new_session(
    id: Uuid,
    secret_hash: [u8; 32],
    at: &RecipientAt,
    now: OffsetDateTime,
) -> SigningSessionRow {
    SigningSessionRow {
        member: None,
        hold: None,
        id,
        secret_hash,
        guid: at.guid,
        auth_version: at.auth_version,
        view: None,
        access_ok: false,
        phone_proved_at: None,
        read_only: false,
        host: false,
        ended_at: None,
        created_at: now,
        last_seen_at: now,
    }
}

/// The check of every method that writes for a signer, on both drivers: the
/// session of `grant` holds at `now` and is the one of `grant.at`. The rows of
/// the envelope and the recipient stay locked until the end of the transaction.
pub(crate) async fn session_holds(
    tx: &mut impl SigningTx,
    grant: &SessionGrant,
    idle: Duration,
    now: OffsetDateTime,
) -> Result<bool, StoreError> {
    Ok(tx
        .granted_session(grant, idle, now)
        .await?
        .is_some_and(|s| s.member.is_none() || !s.read_only))
}

/// `now` minus `idle`: a session last seen at or before it is over.
pub(crate) fn idle_cutoff(
    now: OffsetDateTime,
    idle: Duration,
) -> Result<OffsetDateTime, StoreError> {
    time::Duration::try_from(idle)
        .ok()
        .and_then(|idle| now.checked_sub(idle))
        .ok_or_else(|| StoreError::Db("idle time out of range".into()))
}

/// What a save does to the stored number and value of its field.
pub(crate) fn save_over(
    stored: Option<(u64, Option<Value>)>,
    seq: u64,
    value: Option<&Value>,
) -> SaveStep {
    match stored {
        Some((old, _)) if seq < old => SaveStep::Answer(Save::Behind { seq: old }),
        Some((old, kept)) if seq == old => SaveStep::Answer(if kept.as_ref() == value {
            Save::Saved
        } else {
            Save::Behind { seq: old }
        }),
        _ => SaveStep::Write,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SaveStep {
    Write,
    Answer(Save),
}

/// What an outbox row keeps of a recipient's address. It is tied to the
/// recipient, so equal addresses don't show as equal.
pub(crate) fn address_hash(guid: &str, channel: &str, address: &str) -> [u8; 32] {
    Sha256::new()
        .chain_update(guid)
        .chain_update([0])
        // Keep the hashes of existing mail.
        .chain_update(if channel == "sms" { "sms\0" } else { "" })
        .chain_update(address)
        .finalize()
        .into()
}

pub(crate) fn missing(what: &str) -> StoreError {
    StoreError::Db(format!("{what} is not there"))
}

pub(crate) fn mail_kind(kind: MailKind) -> &'static str {
    match kind {
        MailKind::Reminder => "reminder",
        MailKind::Warning => "warning",
        MailKind::Invitation => "invitation",
        MailKind::Declined => "declined",
        MailKind::Voided => "voided",
        MailKind::Completed => "completed",
        MailKind::NotSent => "not_sent",
        MailKind::NoMatch => "no_match",
        MailKind::TextFailed => "text_failed",
    }
}

fn mail_kind_from_db(s: &str) -> Result<MailKind, StoreError> {
    match s {
        "reminder" => Ok(MailKind::Reminder),
        "warning" => Ok(MailKind::Warning),
        "invitation" => Ok(MailKind::Invitation),
        "declined" => Ok(MailKind::Declined),
        "voided" => Ok(MailKind::Voided),
        "completed" => Ok(MailKind::Completed),
        "not_sent" => Ok(MailKind::NotSent),
        "no_match" => Ok(MailKind::NoMatch),
        "text_failed" => Ok(MailKind::TextFailed),
        _ => Err(StoreError::Db(format!("unknown mail kind {s:?}"))),
    }
}

impl MailStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            MailStatus::Queued => "queued",
            MailStatus::Sent => "sent",
            MailStatus::Dropped => "dropped",
            MailStatus::Failed => "failed",
        }
    }

    fn from_db(s: &str) -> Result<Self, StoreError> {
        match s {
            "queued" => Ok(MailStatus::Queued),
            "sent" => Ok(MailStatus::Sent),
            "dropped" => Ok(MailStatus::Dropped),
            "failed" => Ok(MailStatus::Failed),
            _ => Err(StoreError::Db(format!("unknown mail status {s:?}"))),
        }
    }
}

/// A mail from its columns. Exactly one of the two targets is set.
pub(crate) fn mail_from_db(
    id: &str,
    recipient_guid: Option<String>,
    envelope_id: Option<String>,
    kind: &str,
    status: &str,
) -> Result<MailRow, StoreError> {
    let to = match (recipient_guid, envelope_id) {
        (Some(guid), None) => MailTarget::Recipient(crate::time_text::id(&guid)?),
        (None, Some(envelope)) => MailTarget::Sender(crate::time_text::id(&envelope)?),
        _ => return Err(StoreError::Db("bad mail target in the database".into())),
    };
    Ok(MailRow {
        channel: crate::Channel::Email,
        whatsapp: false,
        id: crate::time_text::id(id)?,
        to,
        notice: None,
        carries_warning: false,
        kind: mail_kind_from_db(kind)?,
        status: MailStatus::from_db(status)?,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hold {
    Mine { number: u32, taken_over: bool },
    Busy,
    Over,
}

// Both drivers have the envelope and recipient locked before looking at members.
macro_rules! group_hold {
    ($tx:ty, $share:literal, $stamp:path) => {
        impl $tx {
            // Completing a group recipient closes the other tabs, including any waiting for a code.
            async fn close_other_tabs(&mut self, grant: &SessionGrant) -> Result<(), StoreError> {
                if grant.member.is_some() {
                    sqlx::query(
                        "UPDATE signing_session SET ended_at = last_seen_at
                         WHERE recipient_guid = $1 AND id <> $2 AND ended_at IS NULL
                           AND EXISTS (SELECT 1 FROM recipient WHERE recipient_id_guid = $1
                                       AND status IN ('completed','declined'))",
                    )
                    .bind(grant.at.guid.to_string())
                    .bind(grant.session.to_string())
                    .execute(&mut *self.tx)
                    .await?;
                }
                Ok(())
            }

            // A rename keeps the link, hold and work. A finished name stays fixed.
            async fn refresh_holder(&mut self,grant:&SessionGrant)->Result<(),StoreError>{
                if let Some(id)=grant.member && let Some(person)=crate::SigningGroupTx::member(self,id).await? {
                    sqlx::query("UPDATE recipient SET holder_name=$1 WHERE recipient_id_guid=$2 AND holder_id=$3
                        AND holder_name<>$1 AND status IN ('sent','delivered')")
                        .bind(person.name).bind(grant.at.guid.to_string()).bind(id.0.to_string())
                        .execute(&mut *self.tx).await?;
                }
                Ok(())
            }

            async fn current_member(
                &mut self,
                member: Option<crate::MemberId>,
                group: Option<i64>,
            ) -> Result<bool, StoreError> {
                match (member, group) {
                    (None, None) => Ok(true),
                    (Some(m), Some(g)) => Ok(sqlx::query(concat!(
                        "SELECT id FROM signing_group_member WHERE id=$1 AND group_id=$2",
                        $share
                    ))
                    .bind(m.0.to_string())
                    .bind(g)
                    .fetch_optional(&mut *self.tx)
                    .await?
                    .is_some()),
                    _ => Ok(false),
                }
            }

            // Before renewing last_seen_at. A pending session can only check its code or try entry.
            async fn valid_hold(
                &mut self,
                session: Uuid,
                secret: [u8; 32],
                expected: Option<&SessionGrant>,
            ) -> Result<bool, StoreError> {
                let row = sqlx::query(
                    "SELECT s.member_id,s.hold,r.signing_group_id,
                         (s.hold IS NULL OR (s.hold=r.hold AND s.member_id=COALESCE(r.holder_id,''))) AS current_hold
                         FROM signing_session s JOIN recipient r ON r.recipient_id_guid=s.recipient_guid
                         WHERE s.id=$1 AND s.secret_hash=$2",
                )
                .bind(session.to_string())
                .bind(secret.to_vec())
                .fetch_optional(&mut *self.tx)
                .await?;
                let Some(row) = row else { return Ok(false) };
                let member = row
                    .try_get::<Option<String>, _>("member_id")?
                    .as_deref()
                    .map(id)
                    .transpose()?
                    .map(crate::MemberId);
                let hold = row
                    .try_get::<Option<i64>, _>("hold")?
                    .map(u32_from_db)
                    .transpose()?;
                if expected.is_some_and(|g| g.member != member || g.hold != hold)
                    || !row.try_get::<bool, _>("current_hold")?
                {
                    return Ok(false);
                }
                self.current_member(member, row.try_get("signing_group_id")?)
                    .await
            }

            async fn admit(
                &mut self,
                grant: &SessionGrant,
                idle: Duration,
                now: OffsetDateTime,
            ) -> Result<crate::Hold, StoreError> {
                use crate::Hold;
                let Some(member) = grant.member else {
                    return Ok(Hold::Over);
                };
                let Some((session, _)) = self
                    .hold_session(grant.session, grant.secret_hash, Some(grant), idle, now)
                    .await?
                else {
                    return Ok(Hold::Over);
                };
                if session.read_only || !session.access_ok {
                    return Ok(Hold::Over);
                }
                let guid = grant.at.guid.to_string();
                let row = sqlx::query(
                    "SELECT r.hold, r.holder_id,
                            EXISTS (SELECT 1 FROM signing_session s
                                    JOIN signing_group_member m ON m.id = s.member_id
                                    WHERE s.recipient_guid = r.recipient_id_guid
                                      AND s.member_id = r.holder_id AND m.group_id = r.signing_group_id
                                      AND s.hold = r.hold AND s.auth_version = r.auth_version
                                      AND NOT s.read_only AND s.ended_at IS NULL
                                      AND s.last_seen_at > $2 AND s.created_at > $3) AS busy
                     FROM recipient r JOIN envelope e ON e.id = r.envelope_id
                     WHERE r.recipient_id_guid = $1 AND e.status IN ('sent','delivered')
                       AND r.status IN ('sent','delivered')",
                )
                .bind(&guid)
                .bind($stamp(idle_cutoff(now, idle)?))
                .bind($stamp(now - SIGNING_SESSION_MAX))
                .fetch_optional(&mut *self.tx)
                .await?;
                let Some(row) = row else {
                    return Ok(Hold::Over);
                };
                let mut number = u32_from_db(row.try_get("hold")?)?;
                let taken_over =
                    row.try_get::<Option<String>, _>("holder_id")? != Some(member.0.to_string());
                if taken_over {
                    if row.try_get::<bool, _>("busy")? {
                        return Ok(Hold::Busy);
                    }
                    number = number
                        .checked_add(1)
                        .ok_or_else(|| StoreError::Db("hold overflow".into()))?;
                    let Some(person) = crate::SigningGroupTx::member(self, member).await? else {
                        return Ok(Hold::Over);
                    };
                    delete_entered(&mut self.tx, grant.at.account, &guid).await?;
                    sqlx::query(
                        "UPDATE recipient SET hold=$1, holder_id=$2, holder_name=$3,
                          holder_email=$4, disclosure=NULL WHERE recipient_id_guid=$5",
                    )
                    .bind(i64::from(number))
                    .bind(member.0.to_string())
                    .bind(person.name)
                    .bind(person.email)
                    .bind(&guid)
                    .execute(&mut *self.tx)
                    .await?;
                } else {
                    self.refresh_holder(grant).await?;
                }
                sqlx::query("UPDATE signing_session SET hold=$1 WHERE id=$2")
                    .bind(i64::from(number))
                    .bind(grant.session.to_string())
                    .execute(&mut *self.tx)
                    .await?;
                Ok(Hold::Mine { number, taken_over })
            }
        }
    };
}
pub(crate) use group_hold;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn debug_hides_hashes_urls_and_details() {
        let at = OffsetDateTime::UNIX_EPOCH;
        let hash = [171u8; 32];
        let guid = RecipientIdGuid::new();
        let link = SigningLinkRow {
            member: None,
            token_hash: hash,
            guid,
            link_version: 1,
            created_at: at,
            expires_at: at,
        };
        let grant = SessionGrant {
            member: None,
            hold: None,
            session: Uuid::new_v4(),
            secret_hash: hash,
            at: RecipientAt {
                account: AccountId::new(),
                envelope: EnvelopeId::new(),
                recipient: 1,
                guid,
                auth_version: 1,
            },
        };
        let view = RecipientViewRow {
            token_hash: hash,
            guid,
            auth_version: 1,
            return_url: "https://a.example/?token=marker".to_owned(),
            frame_ancestors: vec!["https://marker.example".to_owned()],
            authentication: json!({ "assertionId": "marker" }),
            created_at: at,
            expires_at: at,
            used_at: None,
        };
        let session = SigningSessionRow {
            member: None,
            hold: None,
            id: Uuid::new_v4(),
            secret_hash: hash,
            guid,
            auth_version: 1,
            view: Some(hash),
            access_ok: false,
            phone_proved_at: None,
            read_only: false,
            host: false,
            ended_at: None,
            created_at: at,
            last_seen_at: at,
        };
        let adopted = AdoptedSignatureRow {
            id: Uuid::new_v4(),
            guid,
            initials: false,
            method: "typed".to_owned(),
            font: None,
            blob: BlobId::new(),
            sha256: hash,
            created_at: at,
        };
        let opened = ViewUse::Opened(Box::new(view.clone()), Box::new(session.clone()), grant.at);
        let attempt = CodeAttempt::Allowed {
            attempt: 1,
            number: 1,
            hash: Secret("marker".to_owned()),
        };
        let text =
            format!("{link:?} {grant:?} {view:?} {session:?} {adopted:?} {opened:?} {attempt:?}");
        assert!(text.contains(&guid.to_string()), "{text}");
        for hidden in ["171, 171", "marker"] {
            assert!(!text.contains(hidden), "{hidden} in {text}");
        }
    }

    #[test]
    fn an_address_hash_is_one_recipients() {
        let (a, b) = ("guid-a", "guid-b");
        assert_eq!(
            address_hash(a, "email", "x@a.test"),
            address_hash(a, "email", "x@a.test")
        );
        assert_ne!(
            address_hash(a, "email", "x@a.test"),
            address_hash(a, "email", "y@a.test")
        );
        assert_ne!(
            address_hash(a, "email", "x@a.test"),
            address_hash(b, "email", "x@a.test")
        );
    }

    #[test]
    fn bad_mail_columns_are_errors() {
        let id = Uuid::new_v4().to_string();
        let some = || Some(Uuid::new_v4().to_string());
        assert!(mail_from_db(&id, some(), None, "invitation", "queued").is_ok());
        assert!(mail_from_db(&id, None, some(), "declined", "failed").is_ok());
        assert!(mail_from_db(&id, some(), some(), "voided", "sent").is_err());
        assert!(mail_from_db(&id, None, None, "voided", "sent").is_err());
        assert!(mail_from_db(&id, some(), None, "other", "sent").is_err());
        assert!(mail_from_db(&id, some(), None, "voided", "other").is_err());
    }
}
