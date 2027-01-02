//! The envelope rows (Plan 1.3 spec §9.1): envelopes, their documents,
//! recipients and custom fields, audit events and consumer disclosures, and
//! the [`Viewer`] every envelope read and write is filtered by (spec §7.3).
//! No row here holds document bytes; a recipient's access code is held only
//! as its hash, which `Debug` does not show.

use std::fmt;
use std::time::Duration;

use signxline_core::audit::{Actor, AuditRecord};
pub use signxline_core::envelope::EnvelopeKind;
use signxline_core::envelope::{EnvelopeStatus, Folder, RecipientKind, RecipientStatus};
use signxline_core::{AccountId, BlobId, EnvelopeId, RecipientIdGuid, Secret, UserId};
use time::OffsetDateTime;

use crate::{BlobMeta, StoreError};

/// Who reads or writes an envelope. An envelope is visible to its sender
/// and to the account's admins; to anyone else it does not exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Viewer {
    pub actor: UserId,
    pub owner: UserId,
    pub scope: crate::Scope,
}
impl Viewer {
    pub fn new(user: UserId, admin: bool) -> Self {
        Self {
            actor: user,
            owner: user,
            scope: crate::Scope::for_admin(admin),
        }
    }
    pub fn is_admin(self) -> bool {
        self.scope == crate::Scope::Account
    }
}

/// An envelope. `version` is the compare-and-set counter: a new envelope
/// starts at 1 whatever the row says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvelopeRow {
    pub brand: Option<crate::BrandId>,
    pub brand_locked: bool,
    pub id: EnvelopeId,
    pub account_id: AccountId,
    pub sender_user_id: UserId,
    pub status: EnvelopeStatus,
    pub kind: EnvelopeKind,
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
    /// Set for a document with a reflowed view (Plan 2.4): its settings, and
    /// on a write its resolved document.
    pub reflow: Option<DocumentReflow>,
}

/// Where a document's reflowed view comes from (Plan 2.4, `reflow_kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReflowKind {
    /// An HTML source (`documents[].htmlDefinition`).
    Html,
    /// A resolved document without the HTML as sent: a create's copy of a
    /// template's HTML-source document (D-0245). Its definition is HTML
    /// written from the resolved document.
    Template,
}

impl ReflowKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Template => "template",
        }
    }

    pub(crate) fn from_db(s: &str) -> Result<Self, StoreError> {
        match s {
            "html" => Ok(Self::Html),
            "template" => Ok(Self::Template),
            _ => Err(StoreError::Db("bad reflow kind in the database".into())),
        }
    }
}

/// The settings of a document's reflowed view, from `htmlDefinition`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReflowSettings {
    pub kind: ReflowKind,
    /// `maxScreenWidth`, 1 to 10000; `None` reflows at every width.
    pub max_screen_width: Option<u16>,
    /// `showMobileOptimizedToggle`; `None` is true.
    pub toggle: Option<bool>,
    /// `headerLabel`, 1 to 200 characters.
    pub header_label: Option<String>,
    /// `removeEmptyTags`, normalised by the caller.
    pub remove_empty_tags: Option<String>,
}

/// A document's reflow on its row. [`crate::Tx::documents`] reads the
/// settings only, with `document` `None`; `insert_document` and
/// `replace_document` need the resolved document and refuse a row without
/// it, so a copy can't drop it.
#[derive(Clone, PartialEq, Eq)]
pub struct DocumentReflow {
    pub settings: ReflowSettings,
    /// The resolved document JSON with the laid-out spots.
    pub document: Option<Vec<u8>>,
}

impl fmt::Debug for DocumentReflow {
    // The resolved document holds the document's text: its length only.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocumentReflow")
            .field("settings", &self.settings)
            .field("document", &self.document.as_ref().map(Vec::len))
            .finish()
    }
}

/// What [`crate::Tx::document_reflow`] reads.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredReflow {
    pub settings: ReflowSettings,
    pub document: Vec<u8>,
}

impl fmt::Debug for StoredReflow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredReflow")
            .field("settings", &self.settings)
            .field("document", &self.document.len())
            .finish()
    }
}

/// The resolved document of a row that is written; refuses a reflow
/// without one.
pub(crate) fn reflow_to_write(
    d: &DocumentRow,
) -> Result<Option<(&ReflowSettings, &[u8])>, StoreError> {
    match &d.reflow {
        None => Ok(None),
        Some(DocumentReflow {
            settings,
            document: Some(doc),
        }) => Ok(Some((settings, doc))),
        Some(DocumentReflow { document: None, .. }) => Err(StoreError::Db(
            "a reflowed document is written with its resolved document".into(),
        )),
    }
}

/// The reflow settings from their five columns.
pub(crate) fn reflow_from_db(
    kind: Option<String>,
    max_screen_width: Option<i64>,
    toggle: Option<bool>,
    header_label: Option<String>,
    remove_empty_tags: Option<String>,
) -> Result<Option<ReflowSettings>, StoreError> {
    let Some(kind) = kind else {
        return Ok(None);
    };
    let max_screen_width = max_screen_width
        .map(|w| {
            u16::try_from(w).map_err(|_| StoreError::Db("bad reflow width in the database".into()))
        })
        .transpose()?;
    Ok(Some(ReflowSettings {
        kind: ReflowKind::from_db(&kind)?,
        max_screen_width,
        toggle,
        header_label,
        remove_empty_tags,
    }))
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

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Delivery {
    #[default]
    Email,
    Sms,
}

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Phone {
    #[serde(skip)]
    pub status: Option<String>,
    pub given: serde_json::Value,
    /// Where messages go: the number in its international form, for WhatsApp
    /// after [`WHATSAPP`]. So the same number by the other way is another contact.
    pub e164: String,
}

/// Starts the address of a number that gets its messages by WhatsApp.
pub const WHATSAPP: &str = "whatsapp:";

impl Phone {
    pub fn whatsapp(&self) -> bool {
        self.e164.starts_with(WHATSAPP)
    }
    /// The number alone, in its international form.
    pub fn number(&self) -> &str {
        self.e164.strip_prefix(WHATSAPP).unwrap_or(&self.e164)
    }
}

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PhoneCheck {
    pub given: serde_json::Value,
    pub numbers: Vec<String>,
}

impl PhoneCheck {
    pub fn key(&self) -> (&str, &[String]) {
        let form = if self.given.get("smsAuthentication").is_some() {
            "sms"
        } else if self.given.get("phoneAuthentication").is_some() {
            "phone"
        } else {
            "identity"
        };
        (form, &self.numbers)
    }
}

/// A recipient of an envelope. `Debug` shows no personal data, and the access
/// code hash only as `Secret(***)`. The count of wrong access codes and the
/// lock are not here, so that no write of an earlier read puts old ones back.
#[derive(Clone, PartialEq, Eq)]
pub struct RecipientRow {
    pub delivery: Delivery,
    pub access_result: Option<serde_json::Value>,
    pub phone_result: Option<serde_json::Value>,
    pub final_proof: Option<serde_json::Value>,
    pub phone: Option<Phone>,
    pub also: Option<Phone>,
    pub check: Option<PhoneCheck>,
    pub group: Option<GroupPlace>,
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
    pub role_name: Option<String>,
    /// Whether the role of a template must be filled when it is used (Plan 2.1 §5.1).
    pub template_required: Option<bool>,
    pub email_body: Option<String>,
    pub status: RecipientStatus,
    pub sent_at: Option<OffsetDateTime>,
    pub delivered_at: Option<OffsetDateTime>,
    pub completed_at: Option<OffsetDateTime>,
    pub declined_at: Option<OffsetDateTime>,
    /// Goes up when the name, address, client user ID or access code changes,
    /// and ends the sessions and views made before. The store counts it from
    /// 1; what a caller gives is ignored.
    pub auth_version: u32,
    /// The same for the address and client user ID, and for links.
    pub link_version: u32,
    /// Where the recipient opened the envelope from.
    pub delivery_ip: Option<String>,
    /// Where they signed or declined from.
    pub signing_ip: Option<String>,
    pub user_agent: Option<String>,
    /// The disclosure they accepted: when, from where, in which language, and
    /// the hash of its text. Opaque to the store, which clears it when the
    /// name, address or client user ID changes.
    pub disclosure: Option<serde_json::Value>,
    pub decline_reason: Option<String>,
    /// SHA-256 of what they signed.
    pub signed_hash: Option<[u8; 32]>,
    /// Who hands them the device, for a guest who signs in person.
    pub host: Option<Host>,
}

/// The member of the account who hosts a guest, by the profile they had then.
#[derive(Clone, PartialEq, Eq)]
pub struct Host {
    pub user: UserId,
    pub name: String,
    pub email: String,
    /// When they last handed the device over, and the guest then said who they
    /// are. [`Tx::update_recipient`](crate::Tx::update_recipient) ignores both,
    /// but clears them when it ends the recipient's sessions.
    pub handed_at: Option<OffsetDateTime>,
    pub confirmed_at: Option<OffsetDateTime>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct GroupPlace {
    pub id: crate::SigningGroupId,
    pub name: String,
    pub hold: u32,
    pub holder: Option<crate::Member>,
    /// Whether the last check found a session that still counts.
    pub active: bool,
    pub members: Option<Vec<crate::Member>>,
}

pub struct Person<'a> {
    pub name: &'a str,
    pub email: &'a str,
}
impl<'a> From<&'a crate::Member> for Person<'a> {
    fn from(m: &'a crate::Member) -> Self {
        Self {
            name: &m.name,
            email: &m.email,
        }
    }
}
impl RecipientRow {
    pub fn number(&self) -> Option<&str> {
        self.phone.as_ref().map(|p| p.e164.as_str())
    }
    /// The number that gets messages, alone or beside email.
    pub fn messaged(&self) -> Option<&Phone> {
        self.phone.as_ref().or(self.also.as_ref())
    }
    pub fn has_phone(&self) -> bool {
        self.phone.is_some() || self.also.is_some() || self.check.is_some()
    }
    pub fn reachable(&self) -> bool {
        self.phone.is_some()
            || self.group.is_some()
            || self.host.is_some()
            || !self.email.is_empty()
    }
    pub fn group_id(&self) -> Option<crate::SigningGroupId> {
        self.group.as_ref().map(|g| g.id)
    }
    pub fn is_filled(&self) -> bool {
        self.group.is_some() || (!self.name.trim().is_empty() && self.reachable())
    }
    pub fn incomplete_role(&self, slot: Option<u32>) -> bool {
        self.role_name.is_some()
            && !self.is_filled()
            && (self.name.trim().is_empty()
                || (self.host.is_none() && slot != Some(self.recipient_id)))
    }

    pub fn person(&self) -> Person<'_> {
        if self.kind != RecipientKind::CarbonCopy
            && let Some(group) = &self.group
            && (group.active
                || matches!(
                    self.status,
                    RecipientStatus::Completed | RecipientStatus::Declined
                ))
            && let Some(holder) = &group.holder
        {
            return holder.into();
        }
        Person {
            name: &self.name,
            email: &self.email,
        }
    }
}

impl fmt::Debug for RecipientRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecipientRow")
            .field("envelope_id", &self.envelope_id)
            .field("recipient_id", &self.recipient_id)
            .field("recipient_id_guid", &self.recipient_id_guid)
            .field("kind", &self.kind)
            .field("routing_order", &self.routing_order)
            .field("access_code_hash", &self.access_code_hash)
            .field("status", &self.status)
            .field("sent_at", &self.sent_at)
            .field("delivered_at", &self.delivered_at)
            .field("completed_at", &self.completed_at)
            .field("declined_at", &self.declined_at)
            .field("auth_version", &self.auth_version)
            .field("link_version", &self.link_version)
            .field("hosted", &self.host.is_some())
            .finish_non_exhaustive()
    }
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
/// `from` is inclusive and `to` exclusive, on the selected ordering timestamp. The
/// spec does not say, and a half-open range lets two lists split at one time
/// without overlap. Envelopes in the recycle bin are listed only when
/// `folders` names `recyclebin` (D-0004). The list starts at `start` (from
/// 0) and holds at most `count` rows; a `count` of 0 lists none, but the
/// total is still counted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvelopeFilter {
    /// Envelopes or templates; a list never mixes them.
    pub kind: EnvelopeKind,
    /// Console lists order, filter and display by last change, including edits.
    pub newest_first: bool,
    pub from: Option<OffsetDateTime>,
    pub to: Option<OffsetDateTime>,
    pub statuses: Option<Vec<EnvelopeStatus>>,
    pub ids: Option<Vec<EnvelopeId>>,
    pub folders: Option<Vec<Folder>>,
    /// Only envelopes that every one of these names as the sender's.
    pub senders: Vec<SenderFilter>,
    /// Read only without `newest_first`.
    pub order: EnvelopeOrder,
    pub descending: bool,
    pub start: u32,
    pub count: u32,
}

/// The sender a list is limited to (D-0139). One that is nobody's matches
/// nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SenderFilter {
    User(UserId),
    /// The address in any ASCII case, the name as it is stored.
    Named {
        email: String,
        name: String,
    },
}

/// What `list_envelopes` sorts by (D-0139), then by ID. An envelope without
/// the time sorted by comes last, whichever the direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EnvelopeOrder {
    #[default]
    StatusChanged,
    /// The last status change or edit, whichever is later.
    Modified,
    Created,
    Sent,
    Completed,
    /// The status word, byte by byte.
    Status,
    /// The mail's subject, byte by byte.
    Subject,
    /// The sender's name, byte by byte.
    Sender,
}

/// What `list_templates` sorts by (spec §3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateOrder {
    /// The name, byte by byte.
    Name,
    /// When the template was last changed.
    Modified,
    /// When it was last used; a template never used comes last.
    Used,
}

/// The filters of `list_templates` (spec §3.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateFilter {
    /// Part of the name, ASCII letters in any case; `None` matches all.
    pub search: Option<String>,
    /// The recycle bin instead of the templates outside it.
    pub recycle_bin: bool,
    pub order: TemplateOrder,
    pub descending: bool,
    pub start: u32,
    pub count: u32,
}

const MODIFIED_AT: &str =
    "CASE WHEN edit_changed_at > last_status_at THEN edit_changed_at ELSE last_status_at END";

impl EnvelopeFilter {
    pub(crate) fn list_time(&self) -> &'static str {
        if self.newest_first {
            MODIFIED_AT
        } else {
            "last_status_at"
        }
    }

    /// The `ORDER BY` without the ID that settles ties. `collate` makes text
    /// compare byte by byte.
    pub(crate) fn order_sql(&self, collate: &str) -> String {
        if self.newest_first {
            return "changed_at DESC".to_owned();
        }
        let dir = if self.descending { " DESC" } else { "" };
        match self.order {
            EnvelopeOrder::StatusChanged => format!("last_status_at{dir}"),
            EnvelopeOrder::Modified => format!("{MODIFIED_AT}{dir}"),
            EnvelopeOrder::Created => format!("created_at{dir}"),
            // SQLite and PostgreSQL put NULL at different ends.
            EnvelopeOrder::Sent => format!("(sent_at IS NULL), sent_at{dir}"),
            EnvelopeOrder::Completed => format!("(completed_at IS NULL), completed_at{dir}"),
            EnvelopeOrder::Status => format!("status{collate}{dir}"),
            EnvelopeOrder::Subject => format!("email_subject{collate}{dir}"),
            EnvelopeOrder::Sender => format!(
                "(SELECT u.name FROM app_user u WHERE u.id = envelope.sender_user_id){collate}{dir}"
            ),
        }
    }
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

/// The `template` row of a template: what a list shows, who changed it last
/// and when, and when it was last used (spec §4, §7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateRow {
    pub envelope_id: EnvelopeId,
    pub name: String,
    pub description: String,
    pub changed_by: UserId,
    pub changed_at: OffsetDateTime,
    pub last_used_at: Option<OffsetDateTime>,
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

pub(crate) fn envelope_kind(s: &str) -> Result<EnvelopeKind, StoreError> {
    EnvelopeKind::parse(s).ok_or_else(|| StoreError::Db(format!("unknown envelope kind {s:?}")))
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

/// The actor's columns `actor_kind`, `actor_user_id` and `actor_name`.
#[derive(PartialEq, Eq)]
pub(crate) struct ActorColumns {
    pub(crate) kind: Option<&'static str>,
    pub(crate) id: Option<String>,
    pub(crate) name: Option<String>,
}

/// Leaves out the name.
impl fmt::Debug for ActorColumns {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActorColumns")
            .field("kind", &self.kind)
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// The `actor_kind` of a recipient. A user and the system have none.
const RECIPIENT_ACTOR: &str = "recipient";

/// The ID and name are both NULL for the system.
pub(crate) fn actor_to_db(actor: &Actor) -> ActorColumns {
    let (kind, id, name) = match actor {
        Actor::User { id, name } => (None, Some(id.to_string()), Some(name.clone())),
        Actor::Recipient { guid, name } => (
            Some(RECIPIENT_ACTOR),
            Some(guid.to_string()),
            Some(name.clone()),
        ),
        Actor::System => (None, None, None),
    };
    ActorColumns { kind, id, name }
}

/// The actor from its columns. An unknown kind, or an ID without a name or the
/// other way round, is an error.
pub(crate) fn actor_from_db(
    kind: Option<String>,
    id: Option<String>,
    name: Option<String>,
) -> Result<Actor, StoreError> {
    match (kind.as_deref(), id, name) {
        (None, None, None) => Ok(Actor::System),
        (None, Some(id), Some(name)) => Ok(Actor::User {
            id: crate::time_text::id(&id)?,
            name,
        }),
        (Some(RECIPIENT_ACTOR), Some(id), Some(name)) => Ok(Actor::Recipient {
            guid: crate::time_text::id(&id)?,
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

    #[test]
    fn audit_debug_hides_the_name_and_ip_address() {
        let id = Uuid::new_v4();
        let actors = [
            Actor::User {
                id: signxline_core::UserId(id),
                name: "marker".to_owned(),
            },
            Actor::Recipient {
                guid: RecipientIdGuid(id),
                name: "marker".to_owned(),
            },
        ];
        for actor in actors {
            let columns = format!("{:?}", actor_to_db(&actor));
            assert!(columns.contains(&id.to_string()), "{columns}");
            assert!(!columns.contains("marker"), "{columns}");
            let row = AuditEventRow {
                account_id: AccountId(Uuid::nil()),
                record: AuditRecord {
                    envelope_id: EnvelopeId(Uuid::nil()),
                    seq: 1,
                    at: OffsetDateTime::UNIX_EPOCH,
                    actor,
                    action: "send".to_owned(),
                    details: Default::default(),
                    client_ip: Some("192.0.2.1".to_owned()),
                    envelope_status: EnvelopeStatus::Sent,
                    prev_hash: [0; 32],
                },
                hash: [0; 32],
            };
            let text = format!("{row:?}");
            assert!(text.contains(&id.to_string()), "{text}");
            assert!(text.contains("send"), "{text}");
            assert!(!text.contains("marker"), "{text}");
            assert!(!text.contains("192.0.2.1"), "{text}");
        }
    }

    #[test]
    fn recipient_debug_hides_personal_data() {
        let hidden = || "marker".to_owned();
        let r = RecipientRow {
            delivery: Default::default(),
            access_result: None,
            phone_result: None,
            final_proof: None,
            phone: None,
            also: None,
            check: None,
            group: None,
            template_required: None,
            envelope_id: EnvelopeId(Uuid::nil()),
            recipient_id: 1,
            recipient_id_guid: RecipientIdGuid(Uuid::nil()),
            kind: RecipientKind::Signer,
            routing_order: 1,
            name: hidden(),
            email: hidden(),
            client_user_id: Some(hidden()),
            access_code_hash: Some(Secret(hidden())),
            note: Some(hidden()),
            email_subject: Some(hidden()),
            role_name: None,
            email_body: Some(hidden()),
            status: RecipientStatus::Created,
            sent_at: None,
            delivered_at: None,
            completed_at: None,
            declined_at: None,
            auth_version: 1,
            link_version: 1,
            delivery_ip: Some(hidden()),
            signing_ip: Some(hidden()),
            user_agent: Some(hidden()),
            disclosure: Some(serde_json::json!({ "ip": "marker" })),
            decline_reason: Some(hidden()),
            signed_hash: Some([171; 32]),
            host: Some(Host {
                user: UserId(Uuid::nil()),
                name: hidden(),
                email: hidden(),
                handed_at: None,
                confirmed_at: None,
            }),
        };
        let text = format!("{r:?}");
        assert!(text.contains("Secret(***)"), "{text}");
        for hidden in ["marker", "171"] {
            assert!(!text.contains(hidden), "{text}");
        }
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
    fn actors_need_an_id_and_a_name_or_neither() {
        let id = || Some(Uuid::new_v4().to_string());
        let name = || Some("A".to_owned());
        let recipient = || Some("recipient".to_owned());
        assert_eq!(actor_from_db(None, None, None).unwrap(), Actor::System);
        assert!(matches!(
            actor_from_db(None, id(), name()).unwrap(),
            Actor::User { .. }
        ));
        assert!(matches!(
            actor_from_db(recipient(), id(), name()).unwrap(),
            Actor::Recipient { .. }
        ));
        for (kind, id, name) in [
            (None, id(), None),
            (None, None, name()),
            (recipient(), id(), None),
            (recipient(), None, None),
            (Some("other".to_owned()), id(), name()),
        ] {
            assert!(actor_from_db(kind, id, name).is_err());
        }
    }
}
