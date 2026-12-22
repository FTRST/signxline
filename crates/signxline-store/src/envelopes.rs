//! The envelope rows (Plan 1.3 spec §9.1): envelopes, their documents,
//! recipients and custom fields, audit events and consumer disclosures, and
//! the [`Viewer`] every envelope read and write is filtered by (spec §7.3).
//! No row here holds document bytes; a recipient's access code is held only
//! as its hash, which `Debug` does not show.

use std::time::Duration;

use signxline_core::audit::{Actor, AuditRecord};
use signxline_core::envelope::{EnvelopeStatus, Folder, RecipientKind, RecipientStatus};
use signxline_core::{AccountId, BlobId, EnvelopeId, RecipientIdGuid, Secret, UserId};
use time::OffsetDateTime;

use crate::{BlobMeta, StoreError};

/// Who reads or writes an envelope. An envelope is visible to its sender
/// and to the account's admins; to anyone else it does not exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Viewer {
    pub user: UserId,
    /// Whether the user is an admin of the account.
    pub admin: bool,
}

/// An envelope. `version` is the compare-and-set counter: a new envelope
/// starts at 1 whatever the row says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvelopeRow {
    pub id: EnvelopeId,
    pub account_id: AccountId,
    pub sender_user_id: UserId,
    pub status: EnvelopeStatus,
    pub version: u64,
    pub folder: Folder,
    /// When it was moved to the recycle bin.
    pub deleted_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    pub sent_at: Option<OffsetDateTime>,
    pub delivered_at: Option<OffsetDateTime>,
    pub completed_at: Option<OffsetDateTime>,
    pub declined_at: Option<OffsetDateTime>,
    pub voided_at: Option<OffsetDateTime>,
    pub last_status_at: OffsetDateTime,
    pub email_subject: String,
    pub email_blurb: String,
    pub current_routing_order: Option<u32>,
    pub voided_reason: Option<String>,
    /// Opaque to the store.
    pub purge_state: String,
    pub transform_pdf_fields: bool,
}

/// A document of an envelope: its metadata and the blob that holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentRow {
    pub envelope_id: EnvelopeId,
    pub document_id: u32,
    pub order: u32,
    pub name: String,
    pub file_extension: String,
    pub blob_id: BlobId,
    pub size: u64,
    pub sha256: [u8; 32],
    /// What the document was converted from. The rest of the row is then
    /// about the PDF.
    pub source: Option<SourceDocument>,
}

/// The original of a converted document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceDocument {
    pub blob_id: BlobId,
    pub file_extension: String,
}

/// A document's source from its two columns, which are set together.
pub(crate) fn source_from_db(
    blob_id: Option<String>,
    file_extension: Option<String>,
) -> Result<Option<SourceDocument>, StoreError> {
    match (blob_id, file_extension) {
        (None, None) => Ok(None),
        (Some(blob_id), Some(file_extension)) => Ok(Some(SourceDocument {
            blob_id: crate::time_text::id(&blob_id)?,
            file_extension,
        })),
        _ => Err(StoreError::Db("bad document source in the database".into())),
    }
}

/// A recipient of an envelope. `Debug` shows the access code hash only as
/// `Secret(***)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipientRow {
    pub envelope_id: EnvelopeId,
    pub recipient_id: u32,
    pub recipient_id_guid: RecipientIdGuid,
    pub kind: RecipientKind,
    pub routing_order: u32,
    pub name: String,
    pub email: String,
    pub client_user_id: Option<String>,
    /// The argon2id hash of the access code, never the code.
    pub access_code_hash: Option<Secret>,
    pub note: Option<String>,
    pub email_subject: Option<String>,
    pub email_body: Option<String>,
    pub status: RecipientStatus,
    pub sent_at: Option<OffsetDateTime>,
    pub delivered_at: Option<OffsetDateTime>,
    pub completed_at: Option<OffsetDateTime>,
    pub declined_at: Option<OffsetDateTime>,
}

/// A custom field of an envelope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomFieldRow {
    pub envelope_id: EnvelopeId,
    pub field_id: u32,
    /// `text` or `list`; opaque to the store.
    pub kind: String,
    pub name: String,
    pub value: String,
    pub show: bool,
    pub required: bool,
    pub list_items: Vec<String>,
}

/// A stored audit event: the record, its account and its hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEventRow {
    pub account_id: AccountId,
    pub record: AuditRecord,
    pub hash: [u8; 32],
}

/// An account's consumer disclosure in one language.
#[derive(Clone, Debug, PartialEq)]
pub struct DisclosureRow {
    pub account_id: AccountId,
    pub lang: String,
    pub fields: serde_json::Value,
    pub updated_at: OffsetDateTime,
}

/// What `list_envelopes` returns (spec §8.2). Each `Some` narrows the list;
/// `None` does not filter. An empty list (`Some(vec![])`) matches nothing.
/// `from` is inclusive and `to` exclusive, both on `last_status_at`: the
/// spec does not say, and a half-open range lets two lists split at one time
/// without overlap. Envelopes in the recycle bin are listed only when
/// `folders` names `recyclebin` (D-0004). The list starts at `start` (from
/// 0) and holds at most `count` rows; a `count` of 0 lists none, but the
/// total is still counted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnvelopeFilter {
    pub from: Option<OffsetDateTime>,
    pub to: Option<OffsetDateTime>,
    pub statuses: Option<Vec<EnvelopeStatus>>,
    pub ids: Option<Vec<EnvelopeId>>,
    pub folders: Option<Vec<Folder>>,
    pub start: u32,
    pub count: u32,
}

/// The result of `purge_draft`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Purge {
    /// The draft and its children are gone, with its documents' `blob`
    /// rows. The caller deletes these blobs' objects after the commit.
    Purged(Vec<BlobMeta>),
    /// The same deletion (the stored `deleted_at` equals the job's, to the
    /// millisecond) is not due yet: the retention was raised since the job
    /// was enqueued. The caller enqueues it again at `deleted_at` plus the
    /// retention. `deleted_at` is the stored one.
    NotDue { deleted_at: OffsetDateTime },
    /// Nothing to do: purged already, restored, sent, never there, or
    /// deleted again later (that deletion has its own job).
    Gone,
}

// ------------------------------------------------------- column conversions

/// How many `(account, blob)` pairs one `blob_ids_present` statement checks:
/// two parameters each, under SQLite's oldest limit of 999.
pub(crate) const BLOB_CHECK_CHUNK: usize = 400;

/// `now` minus the retention: a draft deleted at or before it is due.
pub(crate) fn purge_cutoff(
    now: OffsetDateTime,
    retention: Duration,
) -> Result<OffsetDateTime, StoreError> {
    time::Duration::try_from(retention)
        .ok()
        .and_then(|r| now.checked_sub(r))
        .ok_or_else(|| StoreError::Db("retention out of range".into()))
}

/// Two times in the same millisecond: what both drivers keep of a
/// `deleted_at` (SQLite stores milliseconds).
pub(crate) fn same_millis(a: OffsetDateTime, b: OffsetDateTime) -> bool {
    a.unix_timestamp_nanos().div_euclid(1_000_000) == b.unix_timestamp_nanos().div_euclid(1_000_000)
}

/// An envelope's status, folder and `deleted_at`, as `purge_miss` reads them.
pub(crate) type PurgeState = (EnvelopeStatus, Folder, Option<OffsetDateTime>);

/// The result of a purge whose `DELETE` removed no row, from the envelope's
/// state as read after it (`None`: no envelope of the account with that ID).
/// `payload` is the job's `deleted_at`.
pub(crate) fn purge_miss(found: Option<PurgeState>, payload: OffsetDateTime) -> Purge {
    match found {
        Some((EnvelopeStatus::Created, Folder::RecycleBin, Some(stored)))
            if same_millis(stored, payload) =>
        {
            Purge::NotDue { deleted_at: stored }
        }
        _ => Purge::Gone,
    }
}

pub(crate) fn envelope_status(s: &str) -> Result<EnvelopeStatus, StoreError> {
    EnvelopeStatus::parse(s).ok_or_else(|| StoreError::Db(format!("unknown envelope status {s:?}")))
}

pub(crate) fn recipient_status(s: &str) -> Result<RecipientStatus, StoreError> {
    RecipientStatus::parse(s)
        .ok_or_else(|| StoreError::Db(format!("unknown recipient status {s:?}")))
}

pub(crate) fn recipient_kind(s: &str) -> Result<RecipientKind, StoreError> {
    RecipientKind::parse(s).ok_or_else(|| StoreError::Db(format!("unknown recipient kind {s:?}")))
}

pub(crate) fn folder(s: &str) -> Result<Folder, StoreError> {
    Folder::parse(s).ok_or_else(|| StoreError::Db(format!("unknown folder {s:?}")))
}

/// A `u32` (caller ID, order) as PostgreSQL's `INTEGER`. Values above
/// `i32::MAX` are refused, never wrapped.
pub(crate) fn u32_to_i32(n: u32) -> Result<i32, StoreError> {
    i32::try_from(n).map_err(|_| StoreError::Db("number out of range".into()))
}

/// A stored `u32`. A negative value, or one above `u32::MAX`, is an error.
pub(crate) fn u32_from_db(n: i64) -> Result<u32, StoreError> {
    u32::try_from(n).map_err(|_| StoreError::Db("bad number in the database".into()))
}

/// A `u64` (version, seq, size) as the databases store it. Values above
/// `i64::MAX` are refused, never wrapped.
pub(crate) fn u64_to_db(n: u64) -> Result<i64, StoreError> {
    i64::try_from(n).map_err(|_| StoreError::Db("number out of range".into()))
}

/// A stored `u64`. A negative value is an error.
pub(crate) fn u64_from_db(n: i64) -> Result<u64, StoreError> {
    u64::try_from(n).map_err(|_| StoreError::Db("bad number in the database".into()))
}

/// The actor's `actor_user_id` and `actor_name` columns: both NULL for the
/// system.
pub(crate) fn actor_to_db(actor: &Actor) -> (Option<String>, Option<String>) {
    match actor {
        Actor::User { id, name } => (Some(id.to_string()), Some(name.clone())),
        Actor::System => (None, None),
    }
}

/// The actor from its columns. One set without the other is an error.
pub(crate) fn actor_from_db(
    user_id: Option<String>,
    name: Option<String>,
) -> Result<Actor, StoreError> {
    match (user_id, name) {
        (None, None) => Ok(Actor::System),
        (Some(id), Some(name)) => Ok(Actor::User {
            id: crate::time_text::id(&id)?,
            name,
        }),
        _ => Err(StoreError::Db("bad audit actor in the database".into())),
    }
}

/// A row must belong to the account the call names.
pub(crate) fn check_account(row: AccountId, account: AccountId) -> Result<(), StoreError> {
    if row != account {
        return Err(StoreError::Db(
            "the row's account does not match the call's".into(),
        ));
    }
    Ok(())
}

/// A child row must belong to the envelope the call names.
pub(crate) fn check_envelope(row: EnvelopeId, envelope: EnvelopeId) -> Result<(), StoreError> {
    if row != envelope {
        return Err(StoreError::Db(
            "the row's envelope does not match the call's".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    /// The access code hash never shows in `Debug` output.
    #[test]
    fn recipient_debug_hides_access_code_hash() {
        let r = RecipientRow {
            envelope_id: EnvelopeId(Uuid::nil()),
            recipient_id: 1,
            recipient_id_guid: RecipientIdGuid(Uuid::nil()),
            kind: RecipientKind::Signer,
            routing_order: 1,
            name: "A".to_owned(),
            email: "a@example.test".to_owned(),
            client_user_id: None,
            access_code_hash: Some(Secret("$argon2id$hidden-value".to_owned())),
            note: None,
            email_subject: None,
            email_body: None,
            status: RecipientStatus::Created,
            sent_at: None,
            delivered_at: None,
            completed_at: None,
            declined_at: None,
        };
        let text = format!("{r:?}");
        assert!(text.contains("Secret(***)"), "{text}");
        assert!(!text.contains("hidden-value"), "{text}");
    }

    #[test]
    fn purge_miss_not_due_only_for_the_same_deletion() {
        let d = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
            + time::Duration::milliseconds(250);
        let bin = |status, deleted_at| Some((status, Folder::RecycleBin, deleted_at));
        assert_eq!(
            purge_miss(bin(EnvelopeStatus::Created, Some(d)), d),
            Purge::NotDue { deleted_at: d }
        );
        // The same millisecond: what SQLite keeps of the payload's time.
        let finer = d + time::Duration::microseconds(400);
        assert_eq!(
            purge_miss(bin(EnvelopeStatus::Created, Some(d)), finer),
            Purge::NotDue { deleted_at: d }
        );
        let next_ms = d + time::Duration::milliseconds(1);
        for found in [
            bin(EnvelopeStatus::Created, Some(next_ms)),
            bin(EnvelopeStatus::Created, None),
            bin(EnvelopeStatus::Voided, Some(d)),
            Some((EnvelopeStatus::Created, Folder::Draft, Some(d))),
            None,
        ] {
            assert_eq!(purge_miss(found, d), Purge::Gone, "{found:?}");
        }
    }

    #[test]
    fn purge_cutoff_subtracts_the_retention() {
        let now = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
        assert_eq!(
            purge_cutoff(now, Duration::from_secs(30 * 86_400)).unwrap(),
            now - time::Duration::days(30)
        );
        assert!(matches!(
            purge_cutoff(now, Duration::MAX),
            Err(StoreError::Db(_))
        ));
    }

    #[test]
    fn actor_needs_both_columns_or_neither() {
        assert_eq!(actor_from_db(None, None).unwrap(), Actor::System);
        let id = Uuid::new_v4().to_string();
        assert!(actor_from_db(Some(id.clone()), None).is_err());
        assert!(actor_from_db(None, Some("A".into())).is_err());
        assert!(matches!(
            actor_from_db(Some(id), Some("A".into())).unwrap(),
            Actor::User { .. }
        ));
    }
}
