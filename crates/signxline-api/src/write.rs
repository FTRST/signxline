//! The one way an existing envelope is written (spec §8.1, §8.6, D-0137).
//!
//! [`write_envelope`] runs one transaction: it reads the envelope, its
//! recipients, its documents, its custom fields and its preparation state as
//! the caller may see them (spec §7.3, D-0130), lets a pure function decide on
//! a [`Change`], and writes the envelope's row with a compare-and-set on its
//! `version`, then its `envelopeIdStamping` if it changes, then what changes
//! of its recipients, its documents, its custom fields and its tabs, what a
//! signer's change does to their signing rows, then one audit event per
//! effect, the mails the change causes (Plan 1.5 spec §7.4) and the deliveries
//! of its Connect events, and commits. So two concurrent writes cannot both
//! win, and the audit chain cannot fork. [`write_envelope_with`] also
//! reads, in the same transaction, the envelope's tabs, anchor sources and
//! stored pages ([`Held`], Plan 1.4b Task 9b).
//!
//! **Who writes** ([`Writer`]). A user, the system, or a signing recipient.
//! The system is the `prepare_envelope` job, which reads and writes with the
//! account and a `Viewer` of the envelope's sender (never an admin's), or the
//! server's own bookkeeping of mails and codes; both are audited as
//! `Actor::System`. A recipient reads as the
//! envelope's sender, and has a narrower right: each run first checks that
//! their session still holds, and stops with [`WriteError::SessionOver`] if
//! it doesn't, and with [`WriteError::Barred`] before their turn or before the
//! access code. The function then works out from the same rows which of the
//! further steps they are at. A [`Fresh`] holds more than a recipient may see,
//! and never leaves the server. The few things a recipient does before the code
//! are in [`entry`](crate::entry), which gives none out.
//!
//! The compare-and-set comes before every other write: on PostgreSQL it
//! locks the envelope's row ahead of its children's, the order the purge
//! takes them in too, and a loser has written nothing yet. For a recipient,
//! whose row and session are locked for the check, the envelope's row is
//! locked before that. The store's compare-and-set is only ever run after a
//! read with the writer's `Viewer` in the same transaction.
//!
//! A write that loses is rolled back. [`Retry::Fresh`] runs the function again
//! on fresh rows, up to [`ATTEMPTS`] times in all, and then answers
//! `ENVELOPE_INVALID_STATUS`;
//! [`Retry::Never`] is for a write that rests on work done outside the
//! transaction, on an envelope of a known version: the caller is told
//! ([`WriteError::Lost`]) and does that work again.
//!
//! A commit that fails may have been applied ([`WriteError::AtCommit`]): it is
//! never tried again, and no blob is deleted for it. The objects of the
//! documents a write replaces or deletes go only after its commit succeeded,
//! as a best effort; the sweep (`jobs::sweep`), where it is on, removes what is left.
//!
//! **Preparation** (Plan 1.4b Task 9c). A change may carry the rows of a
//! preparation ([`PreparationWrite`], made by `prepare::plan_write`), which
//! [`write_preparation`] writes after its tabs, in the change's one
//! transaction: for each document `take_derived_blobs`, the new working
//! copy's `blob` row, the `UPDATE` of its preparation state, its pages and
//! its transformed tabs (Task 6's lock order), then the sources' values,
//! the placed anchor tabs, the sources' states and the sender tabs' values.
//! The metas it takes are deleted after the commit, best effort. No
//! preparation row is written outside such a write (brief point 2).
//!
//! **After the send** (spec §9.4, Plan 1.4b Task 9d). A change may carry
//! the tabs `tabs::place_after_send` placed inline ([`Change::add_placed`]):
//! the pages it opened ([`PagesWrite`]), written with
//! `insert_pages_if_none` after the custom fields and before the tabs, then
//! the tabs and pending sources, then the placed anchor tabs and the
//! sources' states through [`write_preparation`], all in the change's one
//! transaction, with no `prepare` event: the call's `add_tabs` event names
//! them. Such a write runs with [`Retry::Never`], so a call that loses
//! stores neither its pages nor its tabs.
//!
//! **What a change of a draft clears** (spec §9.2, its table). Only a
//! caller's write of a draft (status `created` before and after the change)
//! clears or enqueues anything; the system's own writes (the preparation's
//! rows, a stored error) go around the table, and so do a send and every
//! write after it. The rows a change matches, as their union, in its one
//! transaction after its documents and before its tabs:
//! - a document added, replaced or deleted: for a replace or a delete,
//!   `take_derived_blobs` (`All`) before `replace_document` or
//!   `delete_document` (Task 6's lock order); then, after the document's
//!   `UPDATE`, its mark and page count cleared, its pages deleted and its
//!   transformed tabs deleted; and once for the change every anchor
//!   placement (`Placed::Anchors`, which sets every source not `deleted`
//!   back to `pending`). A document changes only in such a write: anywhere
//!   else it is a fault (fail closed);
//! - a tab added while a document has `transformPdfFields`: the mark of
//!   every such document, nothing else;
//! - (Task 11, `PUT` and `DELETE …/tabs`, [`TabEdits`]) a tab or anchor
//!   source that is not transformed deleted, or its `tabLabel` or `value`
//!   changed: the same. A transformed tab changed or deleted clears
//!   nothing (a moved one keeps origin `transform`, and the next row that
//!   remakes transformed tabs remakes it);
//! - a recipient added or removed, or a `routingOrder` changed: for every
//!   document with `transformPdfFields`, `take_derived_blobs` (`All`), its
//!   transformed tabs deleted and its mark cleared (its pages stay).
//!
//! A document deleted clears the marks too, as one a sender's tab lay on
//! may have taken a field's place, and so does a document added or replaced
//! while a tab holds a value a form field gave it or an anchor has the label
//! of a field. With the marks go, after
//! the caller's edits, all values that fields gave.
//!
//! The metas taken are deleted after the commit, best effort. Every such
//! change clears a stored preparation error, unless the envelope is
//! blocked; a change of documents clears the block and its error.
//!
//! **The prepare job** (spec §9.2, reading 3). After those writes, in the
//! same transaction, a caller's write of a draft that is not in the recycle
//! bin, holds no stored error and no block, and has work left unprepared (a
//! document not marked by this build, or a `pending` source) enqueues the
//! `prepare_envelope` job at the envelope's new version.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde_json::{Value, json};
use signxline_core::audit::{Actor, AuditEvent, AuditRecord, audit_hash, next_record};
use signxline_core::connect::net_events;
use signxline_core::envelope::{
    Effect, EnvelopeState, EnvelopeStatus, Folder, RecipientState, RecipientStatus, RecipientTimes,
    StatusTimes, Transition,
};
use signxline_core::fields;
use signxline_core::geometry::{PageBox, on_page};
use signxline_core::mail::{self, MailRecipient, MailSide, MailTo};
use signxline_core::{AccountId, BlobId, EnvelopeId, TabId, UserId};
use signxline_store::{
    Account, AdoptedSignatureRow, AnchorSourceRow, AuditEventRow, BlobMeta, Checked,
    CustomFieldRow, DELIVER_MAIL_KIND, DELIVER_MAIL_MAX_ATTEMPTS, Derived, Detach, DocumentPrepRow,
    DocumentRow, EnvelopePrepRow, EnvelopeRow, InsertPages, MailRow, MailStatus, MailTarget,
    NewJob, PageRow, Placed, RecipientAt, RecipientRow, SessionGrant, SigningSessionRow,
    SourceState, TabFilter, TabRow, Tx, Viewer,
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::connect;
use crate::entry;
use crate::envelopes::{now_millis, store_error};
use crate::error::ApiError;
use crate::intake;
use crate::mails;
use crate::prepare::take_back_value;
use crate::signed_tabs;
use crate::state::ApiState;
use crate::tabs::{ADD_TABS_ACTION, PlacedTabs, TabWrites};

/// How often a write is run at most. A write loses only to one that won, so
/// this many writes of one envelope at the same time all succeed.
const ATTEMPTS: u32 = 10;

/// The wait before a write's second run; each later wait is this much longer.
const RETRY_WAIT: Duration = Duration::from_millis(5);

/// What happens to a write that loses its compare-and-set.
pub enum Retry {
    /// Again from a fresh read, up to [`ATTEMPTS`] runs, then
    /// `ENVELOPE_INVALID_STATUS`.
    Fresh,
    /// None. The envelope must still have `version`, the one the caller's
    /// work outside the transaction was done on.
    Never { version: u64 },
}

/// Why a write did not succeed. Nothing was written, except that after
/// [`WriteError::AtCommit`] it is not known.
#[derive(Debug)]
pub enum WriteError {
    /// The envelope has another version than expected.
    Lost,
    /// The recipient's session doesn't hold any more.
    SessionOver,
    /// The recipient's session holds, but the recipient isn't there yet.
    Barred(Barred),
    /// The change was refused, or a fault before `commit` was called.
    Refused(ApiError),
    /// `commit` was called and failed: the change may have been applied.
    AtCommit(ApiError),
}

/// What keeps a signer whose session holds from the envelope (Plan 1.5 spec
/// §6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Barred {
    /// It isn't their turn: someone was put before them.
    Waiting,
    /// There is an access code, and the session has not given it.
    AccessCode,
}

impl From<ApiError> for WriteError {
    fn from(e: ApiError) -> Self {
        WriteError::Refused(e)
    }
}

impl From<WriteError> for ApiError {
    fn from(e: WriteError) -> Self {
        match e {
            // No operation of this API writes with a session.
            WriteError::Lost | WriteError::SessionOver | WriteError::Barred(_) => {
                ApiError::EnvelopeInvalidStatus
            }
            WriteError::Refused(e) | WriteError::AtCommit(e) => e,
        }
    }
}

/// Who writes: a user, the system, or a recipient who signs.
#[derive(Clone)]
pub struct Writer {
    pub(crate) account: Account,
    /// What SQL limits every read and write to.
    pub(crate) viewer: Viewer,
    /// Who the audit events name.
    actor: Actor,
    /// The session of a recipient who signs, checked in every write.
    signer: Option<SessionGrant>,
}

impl Writer {
    pub fn user(account: Account, viewer: Viewer, name: String) -> Self {
        Self {
            account,
            viewer,
            actor: Actor::User {
                id: viewer.user,
                name,
            },
            signer: None,
        }
    }

    pub(crate) fn for_audit(&self, actor: Actor) -> Self {
        Self {
            actor,
            ..self.clone()
        }
    }

    pub fn signer(&self) -> Option<SessionGrant> {
        self.signer
    }
    pub fn account(&self) -> &Account {
        &self.account
    }
    pub fn viewer(&self) -> Viewer {
        self.viewer
    }

    /// The recipient `name` who signs in the session of `grant` an envelope
    /// that `sender` sent.
    pub fn recipient(account: Account, sender: UserId, grant: SessionGrant, name: &str) -> Writer {
        Writer {
            account,
            viewer: Viewer {
                user: sender,
                admin: false,
            },
            actor: Actor::Recipient {
                guid: grant.at.guid,
                name: name.to_owned(),
            },
            signer: Some(grant),
        }
    }

    /// The prepare job: the system, which sees what `sender` sees, never what
    /// an admin does.
    pub(crate) fn preparing(account: Account, sender: UserId) -> Writer {
        Writer {
            account,
            viewer: Viewer {
                user: sender,
                admin: false,
            },
            actor: Actor::System,
            signer: None,
        }
    }

    /// The server itself, which sees every envelope of the account.
    pub(crate) fn system(account: Account) -> Writer {
        Writer {
            account,
            viewer: Viewer {
                user: UserId::new(),
                admin: true,
            },
            actor: Actor::System,
            signer: None,
        }
    }
}

/// Who writes which envelope, when and from where.
pub struct Target<'a> {
    pub state: &'a ApiState,
    pub writer: &'a Writer,
    pub envelope_id: EnvelopeId,
    /// The time the write records, in whole milliseconds: that of the
    /// request, or the one after its slow work ([`Target::stamp`], and for a
    /// send the one after its preparation).
    pub now: OffsetDateTime,
    pub client_ip: Option<String>,
}

impl<'a> Target<'a> {
    /// The target of a request that came in now.
    pub fn new(
        state: &'a ApiState,
        writer: &'a Writer,
        envelope_id: EnvelopeId,
        client_ip: Option<String>,
    ) -> Target<'a> {
        Target {
            state,
            writer,
            envelope_id,
            now: now_millis(&*state.oauth.clock),
            client_ip,
        }
    }

    /// The account every read and write names.
    pub fn account(&self) -> &'a Account {
        &self.writer.account
    }

    /// The `Viewer` every read and write names.
    pub fn viewer(&self) -> Viewer {
        self.writer.viewer
    }

    /// Whether a user's request writes: not the system, nor a signer.
    pub(crate) fn is_caller(&self) -> bool {
        matches!(self.writer.actor, Actor::User { .. })
    }

    /// Takes the time anew. For right before the write, after work that may
    /// be slow (a hash, a blob): another request may have written meanwhile,
    /// and the times an envelope records must not run backwards.
    pub fn stamp(&mut self) {
        self.now = now_millis(&*self.state.oauth.clock);
    }
}

/// An envelope as it is now, read in one transaction.
pub struct Fresh {
    pub signing_date: String,
    pub areas: crate::complete::Areas,
    pub laid: Vec<signxline_store::LaidValue>,
    pub envelope: EnvelopeRow,
    pub recipients: Vec<RecipientRow>,
    /// By order, then ID. Like every list a signer's content revision is made
    /// of, always in the same order.
    pub documents: Vec<DocumentRow>,
    /// Digests of working copies shown in place of originals, for signing.
    pub working_hashes: BTreeMap<u32, [u8; 32]>,
    pub custom_fields: Vec<CustomFieldRow>,
    /// The envelope's preparation state (`envelopeIdStamping`, Plan 1.4b spec
    /// §4).
    pub(crate) prep: EnvelopePrepRow,
    /// The signer's session as this transaction found it. None for a user.
    pub session: Option<SigningSessionRow>,
    /// The signer's own tabs, by `seq`: a radio group and each of its radios
    /// are rows. Empty for a user.
    pub tabs: Vec<TabRow>,
    /// What the signer has saved so far, by field ID. Empty for a user.
    pub signing_values: Vec<(Uuid, u64, Option<Value>)>,
    /// The signer's adoptions, newest first. Empty for a user.
    pub adopted: Vec<AdoptedSignatureRow>,
}

/// What a signer may be told, by the first steps of the spec's table (Plan 1.5
/// spec §6). Until they have given the code, nothing of the envelope is in it.
pub enum SignerView {
    /// It isn't their turn: someone was put before them.
    Waiting,
    /// The session has not given the access code.
    AccessCode {
        /// Set while no code can be tried.
        locked_until: Option<OffsetDateTime>,
    },
    /// Past the code. The further steps follow from it.
    Envelope(Box<Fresh>),
}

impl Fresh {
    /// [`Fresh::read`] in a transaction of its own, which ends before this
    /// returns.
    ///
    /// [`Fresh::load_for_signer`] is the one for a signer.
    pub async fn load(target: &Target<'_>) -> Result<Fresh, ApiError> {
        let mut tx = target.state.store.begin().await.map_err(store_error)?;
        let fresh = Fresh::read(&mut *tx, target).await?;
        tx.rollback().await.map_err(store_error)?;
        Ok(fresh)
    }

    /// What the signer who reads the target may be told. The session is
    /// checked in the transaction that reads: it holds, and is one of this
    /// account, envelope and recipient, or this is
    /// [`WriteError::SessionOver`]. It counts as activity of the session.
    pub async fn load_for_signer(target: &Target<'_>) -> Result<SignerView, WriteError> {
        let Some(grant) = &target.writer.signer else {
            return Err(ApiError::internal("read", &"a signer without a session").into());
        };
        let mut tx = target.state.store.begin().await.map_err(store_error)?;
        let view = match Fresh::read_for_signer(&mut *tx, target, grant).await {
            Ok(fresh) => SignerView::Envelope(Box::new(fresh)),
            Err(WriteError::Barred(Barred::Waiting)) => SignerView::Waiting,
            Err(WriteError::Barred(Barred::AccessCode)) => SignerView::AccessCode {
                locked_until: tx
                    .code_locked_until(&grant.at, target.now)
                    .await
                    .map_err(store_error)?,
            },
            Err(e) => return Err(e),
        };
        tx.commit().await.map_err(store_error)?;
        Ok(view)
    }

    /// Reads the target in `tx` for the signer of `grant`. The one way to a
    /// signer's [`Fresh`], for reads and writes: their session holds, it is
    /// their turn, and the session has given the access code, if there is one.
    /// The rows stay locked as [`check_session`] says.
    async fn read_for_signer(
        tx: &mut (dyn Tx + '_),
        target: &Target<'_>,
        grant: &SessionGrant,
    ) -> Result<Fresh, WriteError> {
        let session = check_session(&mut *tx, target, grant).await?;
        let mut fresh = Fresh::read_held(tx, target).await?;
        let signer = fresh
            .recipients
            .iter()
            .find(|r| r.recipient_id_guid == grant.at.guid)
            .ok_or_else(|| ApiError::internal("read", &"a session without its recipient"))?;
        if signer.status == RecipientStatus::Created {
            return Err(WriteError::Barred(Barred::Waiting));
        }
        if signer.access_code_hash.is_some() && !session.access_ok {
            return Err(WriteError::Barred(Barred::AccessCode));
        }
        fresh.session = Some(session);
        Ok(fresh)
    }

    /// Reads the target in `tx` for a user. One the caller may not see is
    /// `ENVELOPE_DOES_NOT_EXIST`, as one that does not exist (D-0130). A signer
    /// is refused: this checks no session.
    pub async fn read(tx: &mut (dyn Tx + '_), target: &Target<'_>) -> Result<Fresh, ApiError> {
        if target.writer.signer.is_some() {
            return Err(ApiError::internal(
                "read",
                &"a signer's session is not checked",
            ));
        }
        Fresh::read_held(tx, target).await
    }

    /// [`Fresh::read`] for a signer too, without checking anything: only for a
    /// transaction that has checked their session and holds its locks, and
    /// never to answer the signer from.
    pub(crate) async fn read_held(
        tx: &mut (dyn Tx + '_),
        target: &Target<'_>,
    ) -> Result<Fresh, ApiError> {
        let account = target.account().id;
        let viewer = target.viewer();
        let envelope = tx
            .get_envelope(account, target.envelope_id, &viewer)
            .await
            .map_err(store_error)?
            .ok_or(ApiError::EnvelopeDoesNotExist)?;
        let recipients = tx
            .recipients(account, &viewer, target.envelope_id)
            .await
            .map_err(store_error)?;
        let documents = tx
            .documents(account, &viewer, target.envelope_id)
            .await
            .map_err(store_error)?;
        let custom_fields = tx
            .custom_fields(account, &viewer, target.envelope_id)
            .await
            .map_err(store_error)?;
        // Every envelope row holds its preparation state, but under READ
        // COMMITTED a purge may commit after the envelope was read: then
        // it is gone, as one the caller may not see is.
        let prep = tx
            .envelope_prep(account, &viewer, target.envelope_id)
            .await
            .map_err(store_error)?
            .ok_or(ApiError::EnvelopeDoesNotExist)?;
        let (tabs, signing_values, adopted) = match &target.writer.signer {
            Some(grant) => (
                own_tabs(&mut *tx, target, grant.at.recipient).await?,
                tx.saved_answers(&grant.at).await.map_err(store_error)?,
                tx.adopted_signatures(&grant.at)
                    .await
                    .map_err(store_error)?,
            ),
            None => (Vec::new(), Vec::new(), Vec::new()),
        };
        let mut working_hashes = BTreeMap::new();
        if target.writer.signer.is_some() {
            for doc in tx
                .document_preps(account, &viewer, target.envelope_id)
                .await
                .map_err(store_error)?
            {
                if let Some(id) = doc.working_blob_id {
                    let meta = tx
                        .get_blob_meta(account, id)
                        .await
                        .map_err(store_error)?
                        .ok_or_else(|| ApiError::internal("signing", &"missing working copy"))?;
                    working_hashes.insert(doc.document_id, meta.sha256);
                }
            }
        }
        let (signing_date, laid) = if target.writer.signer.is_some() {
            let dates = tx.account_dates(account).await.map_err(store_error)?;
            let printed = crate::complete::date(&dates, target.now)
                .map_err(|e| ApiError::internal("date", &e))?;
            let mut laid = tx
                .laid_values(target.envelope_id)
                .await
                .map_err(store_error)?;
            laid.retain(|v| tabs.iter().any(|t| t.tab_id == v.tab));
            (printed, laid)
        } else {
            Default::default()
        };
        let mut areas = crate::complete::Areas::new();
        if target.writer.signer.is_some() && !tabs.is_empty() {
            let all = tx
                .tabs(account, &viewer, target.envelope_id, &Default::default())
                .await
                .map_err(store_error)?;
            for doc in &documents {
                let pages = tx
                    .pages(account, &viewer, target.envelope_id, doc.document_id)
                    .await
                    .map_err(store_error)?;
                areas.extend(crate::complete::areas(&all, &pages));
            }
            areas.retain(|id, _| tabs.iter().any(|t| t.tab_id.0 == *id));
            for saved in &laid {
                areas.insert(saved.tab.0, saved.area);
            }
        }
        Ok(Fresh {
            areas,
            signing_date,
            laid,
            working_hashes,
            envelope,
            recipients,
            documents,
            custom_fields,
            prep,
            session: None,
            tabs,
            signing_values,
            adopted,
        })
    }

    /// The change that changes nothing, for a function that goes through the
    /// items of a request to add to.
    pub fn unchanged(&self) -> Change<()> {
        let transition = Transition {
            state: self.state(),
            effects: Vec::new(),
        };
        Change::new(transition, ())
    }

    /// Whether the envelope's recipients and custom fields may change at all:
    /// not once it is completed, declined or voided (D-0135), nor while it is
    /// a draft in the recycle bin (spec §8.5).
    pub(crate) fn check_open(&self) -> Result<(), ApiError> {
        match self.envelope.status {
            EnvelopeStatus::Created if self.envelope.folder == Folder::RecycleBin => {
                Err(ApiError::EnvelopeInvalidStatus)
            }
            EnvelopeStatus::Created | EnvelopeStatus::Sent | EnvelopeStatus::Delivered => Ok(()),
            EnvelopeStatus::Completed | EnvelopeStatus::Declined | EnvelopeStatus::Voided => {
                Err(ApiError::EnvelopeInvalidStatus)
            }
        }
    }

    /// Whether the envelope's documents may change: only those of a draft
    /// that is not in the recycle bin (spec §8.3, §8.5).
    pub(crate) fn check_documents_open(&self) -> Result<(), ApiError> {
        if self.envelope.status != EnvelopeStatus::Created {
            return Err(ApiError::DocumentUploadNotAllowed);
        }
        self.check_open()
    }

    /// The state the core's rules run on.
    pub fn state(&self) -> EnvelopeState {
        let row = &self.envelope;
        EnvelopeState {
            status: row.status,
            folder: row.folder,
            deleted_at: row.deleted_at,
            current_routing_order: row.current_routing_order,
            has_documents: !self.documents.is_empty(),
            recipients: self
                .recipients
                .iter()
                .map(|r| RecipientState {
                    recipient_id: r.recipient_id,
                    kind: r.kind,
                    routing_order: r.routing_order,
                    status: r.status,
                    status_times: RecipientTimes {
                        sent: r.sent_at,
                        delivered: r.delivered_at,
                        completed: r.completed_at,
                        declined: r.declined_at,
                    },
                })
                .collect(),
            status_times: StatusTimes {
                sent: row.sent_at,
                delivered: row.delivered_at,
                completed: row.completed_at,
                declined: row.declined_at,
                voided: row.voided_at,
            },
            voided_reason: row.voided_reason.clone(),
        }
    }
}

/// The envelope's tabs and anchor sources, every one, and the stored pages
/// of its documents (those that have any), read in the transaction of the
/// write after [`Fresh::read`], with the same account and `Viewer`. Empty
/// for a write that does not ask for them.
#[derive(Debug, Default)]
pub(crate) struct Held {
    pub(crate) tabs: Vec<TabRow>,
    pub(crate) sources: Vec<AnchorSourceRow>,
    pub(crate) pages: BTreeMap<u32, Vec<PageBox>>,
}

impl Held {
    /// Reads what `fresh` holds of tabs in `tx`.
    pub(crate) async fn read(
        tx: &mut (dyn Tx + '_),
        target: &Target<'_>,
        fresh: &Fresh,
    ) -> Result<Held, ApiError> {
        let account = target.account().id;
        let viewer = target.viewer();
        let envelope_id = target.envelope_id;
        let tabs = tx
            .tabs(account, &viewer, envelope_id, &TabFilter::default())
            .await
            .map_err(store_error)?;
        let sources = tx
            .anchor_sources(account, &viewer, envelope_id)
            .await
            .map_err(store_error)?;
        let mut pages = BTreeMap::new();
        for doc in &fresh.documents {
            let rows = tx
                .pages(account, &viewer, envelope_id, doc.document_id)
                .await
                .map_err(store_error)?;
            if rows.is_empty() {
                continue;
            }
            let boxes = rows
                .iter()
                .map(|p| PageBox {
                    number: p.page,
                    width: p.width,
                    height: p.height,
                    rotation: p.rotation,
                })
                .collect();
            pages.insert(doc.document_id, boxes);
        }
        Ok(Held {
            tabs,
            sources,
            pages,
        })
    }
}

/// A document's own `transformPdfFields` and `assignTabsToRecipientId`, as
/// `PUT …/documents` sent them (Plan 1.4b spec §7.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DocumentFlags {
    pub(crate) transform_pdf_fields: bool,
    pub(crate) assign_tabs_to_recipient_id: Option<u32>,
}

/// One write of a document's row.
pub(crate) enum DocumentWrite {
    /// Replaces the document with the row's ID if the envelope has one, else
    /// adds it. `meta` is the new blob's, whose object is there already.
    /// `flags`, when given, become the document's preparation state; `None`
    /// keeps the stored ones (a new document's are the defaults).
    Put {
        row: DocumentRow,
        meta: Box<BlobMeta>,
        flags: Option<DocumentFlags>,
    },
    /// Points the document with the row's ID at the PDF it was converted to,
    /// and keeps the original as its source. `meta` is the PDF's blob, whose
    /// object is there already.
    Convert {
        row: DocumentRow,
        meta: Box<BlobMeta>,
    },
    /// Deletes the document with this ID.
    Delete(u32),
}

/// One write of a custom field's row.
pub(crate) enum CustomFieldWrite {
    Insert(CustomFieldRow),
    Update(CustomFieldRow),
    /// Deletes the field with this ID.
    Delete(u32),
}

/// What a signer's change writes besides the envelope's rows.
pub struct SigningChange {
    /// The signer's own row, as it will be.
    pub recipient: RecipientRow,
    /// The values they finished with, by field ID. The saved ones are then
    /// deleted, in the same transaction. They are written into the signer's
    /// tabs as they are ([`crate::signed_tabs`]): whoever sets them has
    /// checked them. A tab that isn't named keeps the sender's value, so a
    /// cleared field is named, with an empty text.
    pub values: Option<BTreeMap<Uuid, fields::Value>>,
    pub session: SessionChange,
}

/// What becomes of the signer's session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionChange {
    /// Exchange the signing grant for a download cookie in the same commit.
    OwnCopy([u8; 32]),
    Keep,
    /// It may only read from now on.
    ReadOnly,
    End,
}

/// What a write does to an envelope. One without events writes nothing: the
/// envelope keeps its version.
pub struct Change<T> {
    /// The effects in order, each with the envelope's status after it.
    pub events: Vec<(Effect, EnvelopeStatus)>,
    /// Whether [`take`](Self::take) made it of several transitions. Their
    /// Connect events are then those of the whole (`net_events`).
    several: bool,
    /// The new state. The status, routing order and times of every
    /// recipient's row come from here, an added one's too.
    pub state: EnvelopeState,
    /// The new subject, when it changes. The core does not know it.
    pub(crate) email_subject: Option<String>,
    /// The new blurb, when it changes.
    pub(crate) email_blurb: Option<String>,
    /// Sets the envelope's `transformPdfFields`; `false` leaves it.
    pub(crate) transform_pdf_fields: bool,
    /// The new `envelopeIdStamping`, when it changes (spec §4).
    pub(crate) envelope_id_stamping: Option<bool>,
    /// New recipients.
    pub(crate) recipients_added: Vec<RecipientRow>,
    /// Recipients whose own fields (name, email, ...) change, as they will
    /// be. One whose state alone changes need not be here.
    pub(crate) recipients_changed: Vec<RecipientRow>,
    /// The IDs of the recipients that go.
    pub(crate) recipients_removed: Vec<u32>,
    /// The writes of documents, in order.
    pub(crate) documents: Vec<DocumentWrite>,
    /// The writes of custom fields, in order.
    pub(crate) custom_fields: Vec<CustomFieldWrite>,
    /// The tabs and anchor sources added, in order (a radio group before
    /// its radios), written after the custom fields.
    pub(crate) tabs: TabWrites,
    /// The send deadline, shared with conversion and preparation.
    pub(crate) deadline: Option<tokio::time::Instant>,
    /// The rows of a preparation, written after the tabs
    /// ([`write_preparation`]).
    pub(crate) preparation: Option<PreparationWrite>,
    /// The pages tabs placed after the send rest on, written before the
    /// tabs ([`write_pages`]); one entry per document.
    pub(crate) pages: Vec<PagesWrite>,
    /// The tabs and sources `PUT` and `DELETE …/tabs` change or delete,
    /// written after the tabs added ([`write_tab_edits`], Plan 1.4b Task 11).
    pub(crate) tab_edits: TabEdits,
    /// The preparation error the prepare job stores: its code and the
    /// document it names (spec §9.2). Written in the envelope's
    /// preparation state ([`Change::prep`]).
    pub(crate) store_error: Option<(String, u32)>,
    /// Only with a [`Writer::signer`], whose recipient it must be.
    pub signing: Option<SigningChange>,
    /// Whether everyone whose turn it is gets their invitation again. The
    /// state doesn't show it.
    pub(crate) resend: bool,
    /// What [`write_envelope`] returns once the change is committed.
    pub value: T,
}

/// The pages of a document that a call after the send opened (spec §9.4),
/// with the blob it opened (its working copy, else its original) and the
/// top-left corners (page, x, y) of the call's tabs that lie on that
/// document. Page sizes and positions only: nothing of the document.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PagesWrite {
    pub(crate) document_id: u32,
    pub(crate) opened_blob: BlobId,
    pub(crate) pages: Vec<PageRow>,
    pub(crate) checks: Vec<(u32, i64, i64)>,
}

/// What `PUT` and `DELETE …/recipients/{recipientId}/tabs` write of the
/// envelope's stored tabs (Plan 1.4b Task 11): rows and `pending` sources
/// changed, then rows and `pending` sources deleted, in that order.
/// `Debug` shows what the rows' own `Debug` shows.
#[derive(Clone, Debug, Default)]
pub(crate) struct TabEdits {
    /// Each row as it will be, and whether `update_tab` detaches it from
    /// its anchor source (a moved anchor-placed tab, spec §6.6).
    pub(crate) updated: Vec<(TabRow, Detach)>,
    /// `pending` sources as they will be (their anchor unchanged).
    pub(crate) sources_updated: Vec<AnchorSourceRow>,
    pub(crate) deleted: Vec<TabId>,
    /// `pending` sources set `deleted`.
    pub(crate) sources_deleted: Vec<TabId>,
    /// The rows of spec §9.2's table that only these operations reach: a
    /// tab or source that is not transformed deleted, or its `tabLabel` or
    /// `value` changed. On a caller's write of a draft it clears the mark
    /// of every document with `transformPdfFields`, as a tab added does.
    pub(crate) clears_marks: bool,
}

impl TabEdits {
    pub(crate) fn is_empty(&self) -> bool {
        self.updated.is_empty()
            && self.sources_updated.is_empty()
            && self.deleted.is_empty()
            && self.sources_deleted.is_empty()
    }
}

/// Whether every corner of `checks` lies on its page of `pages`.
pub(crate) fn corners_on(checks: &[(u32, i64, i64)], pages: &[PageBox]) -> bool {
    checks.iter().all(|(page, x, y)| {
        pages
            .iter()
            .find(|p| p.number == *page)
            .is_some_and(|p| on_page(*x, *y, p))
    })
}

/// Page rows as boxes.
pub(crate) fn page_boxes(rows: &[PageRow]) -> Vec<PageBox> {
    rows.iter()
        .map(|p| PageBox {
            number: p.page,
            width: p.width,
            height: p.height,
            rotation: p.rotation,
        })
        .collect()
}

impl<T> Change<T> {
    /// The change a core transition makes.
    pub fn new(transition: Transition, value: T) -> Change<T> {
        let Transition { state, effects } = transition;
        let status = state.status;
        Change {
            events: effects.into_iter().map(|e| (e, status)).collect(),
            several: false,
            state,
            email_subject: None,
            email_blurb: None,
            transform_pdf_fields: false,
            envelope_id_stamping: None,
            recipients_added: Vec::new(),
            recipients_changed: Vec::new(),
            recipients_removed: Vec::new(),
            documents: Vec::new(),
            custom_fields: Vec::new(),
            tabs: TabWrites::default(),
            deadline: None,
            preparation: None,
            pages: Vec::new(),
            tab_edits: TabEdits::default(),
            store_error: None,
            signing: None,
            resend: false,
            value,
        }
    }

    /// The same change with another value.
    pub fn with<U>(self, value: U) -> Change<U> {
        Change {
            events: self.events,
            several: self.several,
            state: self.state,
            email_subject: self.email_subject,
            email_blurb: self.email_blurb,
            transform_pdf_fields: self.transform_pdf_fields,
            envelope_id_stamping: self.envelope_id_stamping,
            recipients_added: self.recipients_added,
            recipients_changed: self.recipients_changed,
            recipients_removed: self.recipients_removed,
            documents: self.documents,
            custom_fields: self.custom_fields,
            tabs: self.tabs,
            deadline: self.deadline,
            preparation: self.preparation,
            pages: self.pages,
            tab_edits: self.tab_edits,
            store_error: self.store_error,
            signing: self.signing,
            resend: self.resend,
            value,
        }
    }

    /// Goes on with the core transition `next`, made from this change's
    /// state: its state, and its effects after the ones so far. Only for
    /// transitions that no recipient makes.
    pub(crate) fn take(&mut self, next: Transition) {
        let status = next.state.status;
        self.events
            .extend(next.effects.into_iter().map(|e| (e, status)));
        self.state = next.state;
        self.several = true;
    }

    /// An audit event of one item the core does not know, named by its ID
    /// only (spec §8.6).
    pub(crate) fn audit_item(&mut self, action: &'static str, key: &'static str, id: u32) {
        let details = BTreeMap::from([(key.to_owned(), id.to_string())]);
        self.events
            .push((audit_effect(action, details), self.state.status));
    }

    /// Adds the tabs `placed` adds to the recipient `holder`, with their
    /// audit event (by `tabId` and type only, spec §5.7): its rows and
    /// sources, and, after the send, the anchor tabs placed inline, the
    /// sources' states and the pages they rest on (module documentation).
    /// Nothing for none.
    pub(crate) fn add_placed(&mut self, holder: u32, placed: PlacedTabs) {
        if placed.is_empty() {
            return;
        }
        let details = placed.audit_details(holder);
        self.events
            .push((audit_effect(ADD_TABS_ACTION, details), self.state.status));
        let PlacedTabs {
            writes,
            placed,
            placed_sources,
            absent_sources,
            pages,
        } = placed;
        self.tabs.extend(writes);
        if !(placed.is_empty() && placed_sources.is_empty() && absent_sources.is_empty()) {
            let preparation = self
                .preparation
                .get_or_insert_with(PreparationWrite::default);
            preparation.placed.extend(placed);
            preparation.placed_sources.extend(placed_sources);
            preparation.absent_sources.extend(absent_sources);
        }
        for write in pages {
            match self
                .pages
                .iter_mut()
                .find(|p| p.document_id == write.document_id)
            {
                Some(known) => known.checks.extend(write.checks),
                None => self.pages.push(write),
            }
        }
    }

    /// Changes or deletes stored tabs with this change (`PUT` and `DELETE
    /// …/tabs`), with its one audit event `action` of `details` (by `tabId`
    /// and type only, spec §5.7). Nothing for none: a call that writes
    /// nothing writes no event and keeps the version.
    pub(crate) fn edit_tabs(
        &mut self,
        action: &'static str,
        details: BTreeMap<String, String>,
        edits: TabEdits,
    ) {
        if edits.is_empty() {
            return;
        }
        self.events
            .push((audit_effect(action, details), self.state.status));
        let mine = &mut self.tab_edits;
        mine.updated.extend(edits.updated);
        mine.sources_updated.extend(edits.sources_updated);
        mine.deleted.extend(edits.deleted);
        mine.sources_deleted.extend(edits.sources_deleted);
        mine.clears_marks |= edits.clears_marks;
    }

    /// Writes the preparation `write` with this change, with its `prepare`
    /// audit event (when it has one) before the core's `send`, with the
    /// status before it. Nothing for an empty one.
    pub(crate) fn add_preparation(&mut self, write: PreparationWrite, before: EnvelopeStatus) {
        if write.is_empty() {
            return;
        }
        if let Some(details) = write.audit_details() {
            let at = self
                .events
                .iter()
                .position(|(e, _)| matches!(e, Effect::Audit { action, .. } if *action == "send"))
                .unwrap_or(self.events.len());
            self.events.insert(
                at,
                (
                    audit_effect(crate::prepare::PREPARE_ACTION, details),
                    before,
                ),
            );
        }
        self.preparation = Some(write);
    }

    /// Writes the prepare job's preparation `write` with this change
    /// (Plan 1.4b Task 10), with its `prepare` audit event in every case: a
    /// write that only sets sources' states or writes a working copy has no
    /// event of [`PreparationWrite::audit_details`], and a change that
    /// writes rows needs one. Its details are then the IDs of the documents
    /// it writes (none: empty). Nothing for an empty one.
    pub(crate) fn add_job_preparation(&mut self, write: PreparationWrite) {
        if write.is_empty() {
            return;
        }
        let details = write.audit_details().unwrap_or_else(|| {
            let ids: Vec<String> = write
                .documents
                .iter()
                .map(|d| d.prep.document_id.to_string())
                .collect();
            BTreeMap::from([("document_ids".to_owned(), ids.join(","))])
        });
        self.events.push((
            audit_effect(crate::prepare::PREPARE_ACTION, details),
            self.state.status,
        ));
        self.preparation = Some(write);
    }

    /// Replay the permitted actions against this snapshot. A closure can
    /// supply both a state and arbitrary events, so check both before CAS.
    fn authorized(&self, target: &Target<'_>, fresh: &Fresh) -> bool {
        use signxline_core::envelope::{Action, apply};
        if target.is_caller() {
            return self.signing.is_none();
        }
        if self.email_subject.is_some()
            || self.email_blurb.is_some()
            || self.transform_pdf_fields
            || self.envelope_id_stamping.is_some()
            || !self.recipients_added.is_empty()
            || !self.recipients_changed.is_empty()
            || !self.recipients_removed.is_empty()
            || !self.documents.is_empty()
            || !self.custom_fields.is_empty()
            || !self.tabs.is_empty()
            || !self.pages.is_empty()
            || !self.tab_edits.is_empty()
            || self.resend
        {
            return false;
        }
        let old = fresh.state();
        if self.events.is_empty() {
            return self.state == old && self.signing.is_none();
        }
        let Some(grant) = target.writer.signer else {
            return self.signing.is_none()
                && self.state == old
                && old.status == EnvelopeStatus::Created
                && (self.preparation.is_some() ^ self.store_error.is_some())
                && matches!(
                    self.events.as_slice(),
                    [(
                        Effect::Audit {
                            action: crate::prepare::PREPARE_ACTION,
                            ..
                        },
                        EnvelopeStatus::Created
                    )]
                );
        };
        if self.preparation.is_some() || self.store_error.is_some() {
            return false;
        }
        let recipient_id = grant.at.recipient;
        let Some(row) = fresh
            .recipients
            .iter()
            .find(|r| r.recipient_id == recipient_id)
        else {
            return false;
        };
        if let Some(signing) = &self.signing {
            let r = &signing.recipient;
            if row.disclosure != r.disclosure {
                let expected = audit_effect(
                    "disclosure_accepted",
                    BTreeMap::from([("recipient_id".into(), recipient_id.to_string())]),
                );
                return row.disclosure.is_none()
                    && r.disclosure.is_some()
                    && matches!(
                        row.status,
                        RecipientStatus::Sent | RecipientStatus::Delivered
                    )
                    && signing.values.is_none()
                    && signing.session == SessionChange::Keep
                    && *r
                        == (RecipientRow {
                            disclosure: r.disclosure.clone(),
                            ..row.clone()
                        })
                    && self.state == old
                    && self.events == [(expected, old.status)];
            }
            let allowed = RecipientRow {
                delivery_ip: r.delivery_ip.clone(),
                signing_ip: r.signing_ip.clone(),
                user_agent: r.user_agent.clone(),
                disclosure: r.disclosure.clone(),
                decline_reason: r.decline_reason.clone(),
                signed_hash: r.signed_hash,
                ..row.clone()
            };
            if &allowed != r {
                return false;
            }
        }
        let filling = self.signing.as_ref().is_some_and(|s| s.values.is_some());
        [
            Action::Delivered { recipient_id },
            Action::Completed { recipient_id },
            Action::Declined { recipient_id },
        ]
        .iter()
        .any(|action| {
            if filling && !matches!(action, Action::Completed { .. }) {
                return false;
            }
            apply(&old, action, target.now).is_ok_and(|next| {
                let expected = Change::new(next, ());
                self.state == expected.state && self.events == expected.events
            })
        })
    }

    /// Whether anything of the envelope's documents, custom fields, tabs or
    /// preparation is written.
    fn writes_items(&self) -> bool {
        !self.documents.is_empty()
            || !self.custom_fields.is_empty()
            || !self.tabs.is_empty()
            || self.preparation.as_ref().is_some_and(|p| !p.is_empty())
            || !self.pages.is_empty()
            || !self.tab_edits.is_empty()
    }

    /// The envelope's row after the change. `last_status_at` moves only with
    /// the status; `version` is the store's.
    pub(crate) fn envelope(&self, old: &EnvelopeRow, now: OffsetDateTime) -> EnvelopeRow {
        let state = &self.state;
        let mut row = old.clone();
        if state.status != old.status {
            row.last_status_at = now;
        }
        row.status = state.status;
        row.folder = state.folder;
        row.deleted_at = state.deleted_at;
        row.sent_at = state.status_times.sent;
        row.delivered_at = state.status_times.delivered;
        row.completed_at = state.status_times.completed;
        row.declined_at = state.status_times.declined;
        row.voided_at = state.status_times.voided;
        row.current_routing_order = state.current_routing_order;
        row.voided_reason = state.voided_reason.clone();
        if let Some(subject) = &self.email_subject {
            row.email_subject = subject.clone();
        }
        if let Some(blurb) = &self.email_blurb {
            row.email_blurb = blurb.clone();
        }
        if self.transform_pdf_fields {
            row.transform_pdf_fields = true;
        }
        row
    }

    /// The envelope's preparation state after the change, if it differs from
    /// `old`: its `envelopeIdStamping`, the error it stores, and what it
    /// clears (spec §9.2). `clear_error` clears a stored error unless the
    /// envelope is blocked; `clear_block` clears the block and its error.
    fn prep(
        &self,
        old: &EnvelopePrepRow,
        clear_error: bool,
        clear_block: bool,
    ) -> Option<EnvelopePrepRow> {
        let mut next = old.clone();
        if let Some(stamping) = self.envelope_id_stamping {
            next.envelope_id_stamping = stamping;
        }
        if clear_block {
            next.preparation_blocked = false;
            next.preparation_error = None;
        } else if clear_error && !old.preparation_blocked {
            next.preparation_error = None;
        }
        if let Some(error) = &self.store_error {
            next.preparation_error = Some(error.clone());
        }
        (next != *old).then_some(next)
    }

    /// The rows of the recipients this change writes: of the old ones those
    /// that differ after it, in their own fields or in their state, and the
    /// added ones. The state must name exactly the old recipients less the
    /// removed ones plus the added ones; anything else is a fault.
    fn recipients(&self, old: &[RecipientRow]) -> Result<RecipientWrites, ApiError> {
        let differ = || ApiError::internal("write", &"the recipients and their states differ");
        let mut expected: BTreeSet<u32> = old.iter().map(|row| row.recipient_id).collect();
        for id in &self.recipients_removed {
            if !expected.remove(id) {
                return Err(differ());
            }
        }
        let mut own = BTreeMap::new();
        let signer = self.signing.iter().map(|signing| &signing.recipient);
        for row in self.recipients_changed.iter().chain(signer) {
            let id = row.recipient_id;
            if !expected.contains(&id) || own.insert(id, row).is_some() {
                return Err(differ());
            }
        }
        for row in &self.recipients_added {
            if !expected.insert(row.recipient_id) {
                return Err(differ());
            }
        }
        let mut states = BTreeMap::new();
        for state in &self.state.recipients {
            if states.insert(state.recipient_id, state).is_some() {
                return Err(differ());
            }
        }
        if !states.keys().eq(expected.iter()) {
            return Err(differ());
        }

        let mut writes = RecipientWrites::default();
        for row in old {
            let id = row.recipient_id;
            if self.recipients_removed.contains(&id) {
                continue;
            }
            let state = states.get(&id).ok_or_else(differ)?;
            let next = routed(own.get(&id).copied().unwrap_or(row), state);
            if next != *row {
                writes.updated.push(next);
            }
        }
        for row in &self.recipients_added {
            let state = states.get(&row.recipient_id).ok_or_else(differ)?;
            writes.inserted.push(routed(row, state));
        }
        Ok(writes)
    }
}

/// The rows of recipients a change writes, besides those it deletes.
#[derive(Debug, Default, PartialEq, Eq)]
struct RecipientWrites {
    updated: Vec<RecipientRow>,
    inserted: Vec<RecipientRow>,
}

/// `row` with the routing order, status and times of `state`, its recipient's
/// state.
pub(crate) fn routed(row: &RecipientRow, state: &RecipientState) -> RecipientRow {
    let mut next = row.clone();
    next.routing_order = state.routing_order;
    next.status = state.status;
    next.sent_at = state.status_times.sent;
    next.delivered_at = state.status_times.delivered;
    next.completed_at = state.status_times.completed;
    next.declined_at = state.status_times.declined;
    next
}

/// Writes the change `f` decides on (module documentation). `f` is pure: it
/// may run several times, each time on fresh rows, and its transaction is open.
pub async fn write_envelope<T, F>(target: &Target<'_>, retry: Retry, f: F) -> Result<T, WriteError>
where
    T: Send,
    F: Fn(&Fresh) -> Result<Change<T>, ApiError> + Send + Sync,
{
    write_envelope_with(target, retry, false, |fresh: &Fresh, _: &Held| f(fresh)).await
}

/// [`write_envelope`], whose `f` also sees what the envelope holds of tabs
/// ([`Held`]), read in the same transaction when `read_held` is set (else
/// empty).
pub(crate) async fn write_envelope_with<T, F>(
    target: &Target<'_>,
    retry: Retry,
    read_held: bool,
    f: F,
) -> Result<T, WriteError>
where
    T: Send,
    F: Fn(&Fresh, &Held) -> Result<Change<T>, ApiError> + Send + Sync,
{
    match retry {
        Retry::Never { version } => attempt(target, Some(version), read_held, &f).await,
        Retry::Fresh => {
            for run in 0..ATTEMPTS {
                if run > 0 {
                    tokio::time::sleep(RETRY_WAIT * run).await;
                }
                match attempt(target, None, read_held, &f).await {
                    Err(WriteError::Lost) => {}
                    done => return done,
                }
            }
            Err(ApiError::EnvelopeInvalidStatus.into())
        }
    }
}

enum Pass<T> {
    Done(T),
    Replay(u64, EnvelopePrepRow),
}

/// The row a replay writes (spec §4 of #73): `computed` with the budget of
/// the trial's row, or `None` when the two differ in any other field. The
/// budget depends on the state the trial ran on, so it is never stored beside
/// another one. Every field is named, so that a new one does not compile
/// until it is compared here.
fn with_budget(computed: &EnvelopePrepRow, trial: &EnvelopePrepRow) -> Option<EnvelopePrepRow> {
    let EnvelopePrepRow {
        envelope_id_stamping,
        preparation_error,
        preparation_blocked,
        completion_budget: _,
    } = computed;
    let same = *envelope_id_stamping == trial.envelope_id_stamping
        && *preparation_error == trial.preparation_error
        && *preparation_blocked == trial.preparation_blocked;
    same.then(|| EnvelopePrepRow {
        completion_budget: trial.completion_budget,
        ..computed.clone()
    })
}

/// A trial rolls back its write. Replay exactly once at the same version.
/// A conflict goes back to the caller's retry policy.
async fn attempt<T, F>(
    target: &Target<'_>,
    version: Option<u64>,
    read_held: bool,
    f: &F,
) -> Result<T, WriteError>
where
    T: Send,
    F: Fn(&Fresh, &Held) -> Result<Change<T>, ApiError> + Send + Sync,
{
    let mut version = version;
    let mut budget = None;
    loop {
        match write_once(target, version, read_held, f, budget).await? {
            Pass::Done(value) => return Ok(value),
            Pass::Replay(base, prep) => {
                version = Some(base);
                budget = Some(prep);
            }
        }
    }
}

async fn write_once<T, F>(
    target: &Target<'_>,
    version: Option<u64>,
    read_held: bool,
    f: &F,
    budget: Option<EnvelopePrepRow>,
) -> Result<Pass<T>, WriteError>
where
    T: Send,
    F: Fn(&Fresh, &Held) -> Result<Change<T>, ApiError> + Send + Sync,
{
    let account = target.account().id;
    let viewer = target.viewer();
    let envelope_id = target.envelope_id;

    let mut tx = target.state.store.begin().await.map_err(store_error)?;
    let fresh = match &target.writer.signer {
        Some(grant) => Fresh::read_for_signer(&mut *tx, target, grant).await?,
        None => Fresh::read(&mut *tx, target).await?,
    };
    if version.is_some_and(|v| v != fresh.envelope.version) {
        return Err(WriteError::Lost);
    }
    let held = if read_held {
        Held::read(&mut *tx, target, &fresh).await?
    } else {
        Held::default()
    };
    let change = f(&fresh, &held)?;
    if !change.authorized(target, &fresh) {
        return Err(ApiError::internal("write", &"change outside writer authority").into());
    }
    let envelope = change.envelope(&fresh.envelope, target.now);
    let recipients = change.recipients(&fresh.recipients)?;
    // Spec §9.2: only a caller's change of a draft, one that stays a draft,
    // clears or enqueues anything (module documentation).
    let clearing = target.is_caller()
        && !change.events.is_empty()
        && fresh.envelope.status == EnvelopeStatus::Created
        && envelope.status == EnvelopeStatus::Created;
    let documents_change = change
        .documents
        .iter()
        .any(|w| matches!(w, DocumentWrite::Put { .. } | DocumentWrite::Delete(_)));
    // A document's content changes only in such a write, so that no path
    // keeps the mark of a replaced document (fail closed).
    if documents_change && !clearing {
        return Err(ApiError::internal(
            "write",
            &"a document changes outside a caller's write of a draft",
        )
        .into());
    }
    let trial = target.is_caller()
        && matches!(
            envelope.status,
            EnvelopeStatus::Sent | EnvelopeStatus::Delivered
        )
        && (fresh.envelope.status == EnvelopeStatus::Created
            || change.writes_items()
            || !change.recipients_changed.is_empty()
            || !change.recipients_added.is_empty()
            || !change.recipients_removed.is_empty()
            || change.email_subject.is_some());
    let prep = change.prep(&fresh.prep, clearing, clearing && documents_change);
    if change.events.is_empty() {
        if envelope != fresh.envelope
            || prep.is_some()
            || recipients != RecipientWrites::default()
            || !change.recipients_removed.is_empty()
            || change.writes_items()
            || change.signing.is_some()
        {
            return Err(ApiError::internal("write", &"a change without an audit event").into());
        }
        tx.rollback().await.map_err(store_error)?;
        return Ok(Pass::Done(change.value));
    }
    // A replay writes the preparation state once, with the trial's budget,
    // and only beside the state the trial ran on (spec §4 of #73): a pass
    // that would not run a trial stores no trial's budget (fail closed).
    let prep = match &budget {
        Some(_) if !(trial && target.state.preparer.trial()) => {
            return Err(WriteError::Lost);
        }
        Some(tried) => {
            let row = prep.unwrap_or_else(|| fresh.prep.clone());
            Some(with_budget(&row, tried).ok_or(WriteError::Lost)?)
        }
        None => prep,
    };

    let won = tx
        .update_envelope_if_version(account, &viewer, &envelope, fresh.envelope.version)
        .await
        .map_err(store_error)?;
    if !won {
        return Err(WriteError::Lost);
    }
    if let Some(prep) = &prep {
        let written = tx
            .set_envelope_prep(account, &viewer, envelope_id, prep)
            .await
            .map_err(store_error)?;
        done(written, "the preparation state was not written")?;
    }
    // Keep the storage keys while the adoption rows still exist. After
    // the write, discard only objects whose metadata the store removed.
    let mut images = Vec::new();
    for row in &fresh.recipients {
        let removed = change.recipients_removed.contains(&row.recipient_id);
        let replaced = recipients.updated.iter().any(|new| {
            new.recipient_id == row.recipient_id
                && (new.name != row.name
                    || new.email != row.email
                    || new.client_user_id != row.client_user_id)
        });
        if removed || replaced {
            let at = RecipientAt {
                account,
                envelope: envelope_id,
                recipient: row.recipient_id,
                guid: row.recipient_id_guid,
                auth_version: row.auth_version,
            };
            for adoption in tx.adopted_signatures(&at).await.map_err(store_error)? {
                if let Some(meta) = tx
                    .get_blob_meta(account, adoption.blob)
                    .await
                    .map_err(store_error)?
                {
                    images.push(meta);
                }
            }
            if !removed {
                continue;
            }
            entry::settle_removed(&mut *tx, target, &at).await?;
            mails::settle_removed(&mut *tx, target, &envelope, row).await?;
        }
    }
    write_recipients(&mut *tx, target, &change.recipients_removed, &recipients).await?;
    // The blobs to delete after the commit: of the documents replaced or
    // deleted, and every meta `take_derived_blobs` took.
    let mut discard =
        write_documents(&mut *tx, target, &fresh.documents, &change.documents).await?;
    for meta in images {
        if tx
            .get_blob_meta(account, meta.id)
            .await
            .map_err(store_error)?
            .is_none()
        {
            discard.push(meta);
        }
    }
    let mut remakes = false;
    if clearing {
        // A tab added, and (Plan 1.4b Task 11) a tab that is not
        // transformed deleted or its label or value changed, clear the
        // marks alike.
        // So does a document deleted: a sender's tab that went with it may
        // have taken the place of a field of another document.
        let deleted = change
            .documents
            .iter()
            .any(|w| matches!(w, DocumentWrite::Delete(_)));
        // And a document changed while a field's value is in a sender's
        // tab, or an anchor has a field's label: the fields left have to
        // give the value again, and the anchors, placed again, may leave
        // the field its own tab.
        let tabs_added = !change.tabs.is_empty()
            || change.tab_edits.clears_marks
            || deleted
            || documents_change && depends_on_fields(&mut *tx, target).await?;
        let routing = routing_changed(&fresh.recipients, &change.state.recipients);
        remakes = tabs_added || routing;
        discard.extend(clear_transforms(&mut *tx, target, tabs_added, routing).await?);
    }
    write_custom_fields(&mut *tx, target, &change.custom_fields).await?;
    write_pages(&mut *tx, target, &change.pages).await?;
    write_tabs(&mut *tx, target, &change.tabs).await?;
    write_tab_edits(&mut *tx, target, &change.tab_edits).await?;
    if remakes {
        // After the caller's own edits: a value they gave stays.
        take_back_field_values(&mut *tx, target).await?;
    }
    if let Some(preparation) = &change.preparation {
        discard
            .extend(write_preparation(&mut *tx, account, &viewer, envelope_id, preparation).await?);
    }
    if let Some(signing) = &change.signing {
        write_signing(&mut *tx, target, signing).await?;
    }
    if clearing {
        let stored = prep.as_ref().unwrap_or(&fresh.prep);
        enqueue_if_unprepared(&mut *tx, target, &envelope, stored).await?;
    }
    // A move of a draft to the recycle bin enqueues its purge in this
    // transaction (spec §8.5), so a committed deletion always has its job.
    // Only the audit effects go on to `audit_rows`, which refuses any other.
    let retention = crate::jobs::draft_retention(&target.state.config);
    let mut events = Vec::with_capacity(change.events.len());
    let mut connect_events = Vec::new();
    // Derive audit entries from the unique images actually signed, under
    // the same lock as the fill. Never audit an abandoned adoption.
    if let Some(values) = change.signing.as_ref().and_then(|s| s.values.as_ref()) {
        for adoption in fresh.adopted.iter().rev() {
            if values
                .values()
                .any(|v| matches!(v,fields::Value::Adopted(id) if *id==adoption.id))
            {
                events.push((
                    audit_effect(
                        "signature_adopted",
                        BTreeMap::from([
                            ("method".into(), adoption.method.clone()),
                            (
                                "kind".into(),
                                if adoption.initials {
                                    "initials"
                                } else {
                                    "signature"
                                }
                                .into(),
                            ),
                        ]),
                    ),
                    fresh.envelope.status,
                ));
            }
        }
    }
    for (effect, status) in change.events {
        match effect {
            Effect::SchedulePurge { deleted_at } => {
                crate::jobs::schedule_purge(&mut *tx, account, envelope_id, deleted_at, retention)
                    .await
                    .map_err(store_error)?;
            }
            Effect::Connect {
                event,
                recipient_id,
            } => connect_events.push((event, recipient_id)),
            effect @ Effect::Audit { .. } => events.push((effect, status)),
        }
    }
    if change.several {
        connect_events = net_events(&fresh.state(), &change.state);
    }
    append_audit(&mut *tx, target, events).await?;
    // A replay wrote the trial's budget with the preparation state above.
    if trial && target.state.preparer.trial() && budget.is_none() {
        let prep = crate::complete::trial(tx, target, change.deadline).await?;
        return Ok(Pass::Replay(fresh.envelope.version, prep));
    }
    if change.state.all_acted() {
        crate::jobs::schedule_completion(&mut *tx, envelope_id, fresh.envelope.version + 1)
            .await
            .map_err(store_error)?;
    }
    queue_mails(&mut *tx, target, Some(&fresh), &change.state, change.resend).await?;
    connect::enqueue(&mut *tx, target, envelope.sender_user_id, &connect_events).await?;
    tx.commit()
        .await
        .map_err(|e| WriteError::AtCommit(ApiError::internal("store commit", &e)))?;
    intake::discard(&target.state.blobs, &discard).await;
    Ok(Pass::Done(change.value))
}

/// The session of `grant`, if it still holds and is one of this envelope. The
/// rows of the envelope, the recipient and the session stay locked, in this
/// order, until the transaction ends.
pub(crate) async fn check_session(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    grant: &SessionGrant,
) -> Result<SigningSessionRow, WriteError> {
    let writer = target.writer;
    let account = writer.account.id;
    if grant.at.account != account || grant.at.envelope != target.envelope_id {
        return Err(WriteError::SessionOver);
    }
    let idle = target.state.session_idle;
    tx.granted_session(grant, idle, target.now)
        .await
        .map_err(store_error)?
        .ok_or(WriteError::SessionOver)
}

/// Appends `events` to the envelope's audit chain in `tx`, which holds the lock
/// of the envelope's row.
pub(crate) async fn append_audit(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    events: Vec<(Effect, EnvelopeStatus)>,
) -> Result<(), ApiError> {
    let (account, viewer) = (target.account().id, target.viewer());
    let last = tx
        .last_audit_event(account, &viewer, target.envelope_id)
        .await
        .map_err(store_error)?
        .map(|row| (row.record, row.hash));
    for event in audit_rows(target, last, events)? {
        let written = tx
            .append_audit_event(account, &viewer, &event)
            .await
            .map_err(store_error)?;
        done(written, "an audit event was not written")?;
    }
    Ok(())
}

/// The tabs of the recipient, by `seq`.
async fn own_tabs(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    recipient: u32,
) -> Result<Vec<TabRow>, ApiError> {
    let own = TabFilter {
        recipient: Some(recipient),
        ..TabFilter::default()
    };
    tx.tabs(
        target.account().id,
        &target.viewer(),
        target.envelope_id,
        &own,
    )
    .await
    .map_err(store_error)
}

/// Writes the signing rows of a signer's change in `tx`. Their recipient's row
/// is written with the others.
async fn write_signing(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    signing: &SigningChange,
) -> Result<(), WriteError> {
    let row = &signing.recipient;
    let grant = target
        .writer
        .signer
        .filter(|g| g.at.guid == row.recipient_id_guid && g.at.recipient == row.recipient_id)
        .ok_or_else(|| ApiError::internal("write", &"a signing change of someone else"))?;
    // Each checks the session once more. It still holds: `attempt` has checked
    // it in this transaction, and its row is locked.
    let (idle, now) = (target.state.session_idle, target.now);
    let mut done = Vec::new();
    if let Some(values) = &signing.values {
        if !values.is_empty() {
            let own = own_tabs(&mut *tx, target, row.recipient_id).await?;
            let filled = signed_tabs::filled(&own, values)?;
            crate::complete::keep_values(tx, target, &filled).await?;
            done.push(tx.fill_tabs(&grant, idle, now, &filled).await);
        }
        done.push(tx.delete_signing_values(&grant, idle, now).await);
    }
    match signing.session {
        SessionChange::OwnCopy(hash) => {
            use signxline_store::{DownloadKind, DownloadSession, DownloadTarget};
            done.push(tx.end_signing_session(&grant, idle, now).await);
            tx.insert_download_session(&DownloadSession {
                hash,
                kind: DownloadKind::OwnCopy,
                envelope: grant.at.envelope,
                target: DownloadTarget::Recipient {
                    guid: grant.at.guid,
                    version: grant.at.auth_version,
                },
                created_at: now,
                expires_at: now + time::Duration::minutes(20),
            })
            .await
            .map_err(store_error)?;
        }
        SessionChange::Keep => {}
        SessionChange::ReadOnly => done.push(tx.grant_read_only(&grant, idle, now).await),
        SessionChange::End => done.push(tx.end_signing_session(&grant, idle, now).await),
    }
    for done in done {
        if done.map_err(store_error)? == Checked::Refused {
            return Err(WriteError::SessionOver);
        }
    }
    Ok(())
}

/// Queues in `tx` the mails that a change of the envelope causes, each with
/// its job. `before` is `None` for a create. The recipients' rows are read
/// again, so they must be written already.
pub(crate) async fn queue_mails(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    before: Option<&Fresh>,
    after: &EnvelopeState,
    resend: bool,
) -> Result<(), ApiError> {
    let account = target.account().id;
    let envelope_id = target.envelope_id;
    let rows = tx
        .recipients(account, &target.viewer(), envelope_id)
        .await
        .map_err(store_error)?;
    let invited = tx
        .invited_recipients(account, envelope_id)
        .await
        .map_err(store_error)?;
    let recipient = |row: &RecipientRow, invited_before| MailRecipient {
        recipient_id: row.recipient_id,
        guid: row.recipient_id_guid,
        email: row.email.clone(),
        embedded: row.client_user_id.is_some(),
        invited_before,
    };
    let now: Vec<_> = rows
        .iter()
        .map(|row| recipient(row, invited.contains(&row.recipient_id_guid)))
        .collect();
    // Who was invited before counts on the side after the change only.
    let old = before.map(|fresh| {
        let rows = fresh.recipients.iter().map(|row| recipient(row, false));
        (fresh.state(), rows.collect::<Vec<_>>())
    });
    let old = old
        .as_ref()
        .map(|(state, recipients)| MailSide { state, recipients });
    let new = MailSide {
        state: after,
        recipients: &now,
    };
    for mail in mail::mails(old, new, resend) {
        let to = match mail.to {
            MailTo::Sender => MailTarget::Sender(envelope_id),
            MailTo::Recipient(id) => rows
                .iter()
                .find(|row| row.recipient_id == id)
                .map(|row| MailTarget::Recipient(row.recipient_id_guid))
                .ok_or_else(|| ApiError::internal("write", &"a mail to no recipient"))?,
        };
        let row = MailRow {
            id: Uuid::new_v4(),
            to,
            kind: mail.kind,
            status: MailStatus::Queued,
        };
        tx.insert_mail(&row).await.map_err(store_error)?;
        tx.enqueue_job(NewJob {
            kind: DELIVER_MAIL_KIND.to_owned(),
            payload: json!({ "mail": row.id }),
            max_attempts: DELIVER_MAIL_MAX_ATTEMPTS,
            ..NewJob::default()
        })
        .await
        .map_err(store_error)?;
    }
    Ok(())
}

/// Whether a recipient was added or removed, or one's routing order changed,
/// between the rows `old` and the change's state `new`.
fn routing_changed(old: &[RecipientRow], new: &[RecipientState]) -> bool {
    let before: BTreeMap<u32, u32> = old
        .iter()
        .map(|r| (r.recipient_id, r.routing_order))
        .collect();
    let after: BTreeMap<u32, u32> = new
        .iter()
        .map(|r| (r.recipient_id, r.routing_order))
        .collect();
    before != after
}

/// The rows of the clearing table that tabs and recipients match (module
/// documentation), for a caller's write of a draft, in `tx` after its
/// documents: a tab added (`tabs_added`) clears the mark of every document
/// with `transformPdfFields`; a recipient added or removed, or a routing
/// order changed (`routing`), also takes its working copy and cached images
/// and deletes its transformed tabs. Returns the metas taken, for deletion
/// after the commit.
async fn clear_transforms(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    tabs_added: bool,
    routing: bool,
) -> Result<Vec<BlobMeta>, ApiError> {
    if !tabs_added && !routing {
        return Ok(Vec::new());
    }
    let account = target.account().id;
    let viewer = target.viewer();
    let envelope_id = target.envelope_id;
    let preps = tx
        .document_preps(account, &viewer, envelope_id)
        .await
        .map_err(store_error)?;
    let mut taken = Vec::new();
    for stored in preps.iter().filter(|p| p.transform_pdf_fields) {
        let document_id = stored.document_id;
        let mut next = stored.clone();
        if routing {
            // The lock of the document row first (Task 6's order).
            taken.extend(
                tx.take_derived_blobs(account, &viewer, envelope_id, document_id, Derived::All)
                    .await
                    .map_err(store_error)?,
            );
            tx.delete_placed_tabs(
                account,
                &viewer,
                envelope_id,
                Placed::Transform(document_id),
            )
            .await
            .map_err(store_error)?;
            // `take_derived_blobs` cleared it in the row.
            next.working_blob_id = None;
            next.omitted_files = None;
        }
        next.prepared_build = None;
        if next != *stored {
            let written = tx
                .set_document_prep(account, &viewer, envelope_id, &next)
                .await
                .map_err(store_error)?;
            done(written, "a document's preparation state was not written")?;
        }
    }
    Ok(taken)
}

/// The tabs whose value came from a form field, and the sources (but the
/// `deleted` ones) with such a value or a field's label, as `tx` sees them.
async fn of_fields(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
) -> Result<(Vec<TabRow>, Vec<AnchorSourceRow>), ApiError> {
    let account = target.account().id;
    let viewer = target.viewer();
    let envelope_id = target.envelope_id;
    let mut tabs = tx
        .tabs(account, &viewer, envelope_id, &TabFilter::default())
        .await
        .map_err(store_error)?;
    tabs.retain(|t| t.props.from_field);
    let mut sources = tx
        .anchor_sources(account, &viewer, envelope_id)
        .await
        .map_err(store_error)?;
    sources.retain(|s| {
        s.state != SourceState::Deleted && (s.fields.props.from_field || s.fields.meets_field)
    });
    Ok((tabs, sources))
}

/// Whether [`of_fields`] finds any.
async fn depends_on_fields(tx: &mut (dyn Tx + '_), target: &Target<'_>) -> Result<bool, ApiError> {
    let (tabs, sources) = of_fields(tx, target).await?;
    Ok(!tabs.is_empty() || !sources.is_empty())
}

/// Takes back every value a form field gave a sender's tab, as the marks of
/// the transformed documents are cleared: the next preparation gives the
/// values their fields have then (D-0147).
async fn take_back_field_values(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
) -> Result<(), ApiError> {
    let account = target.account().id;
    let viewer = target.viewer();
    let envelope_id = target.envelope_id;
    let (tabs, sources) = of_fields(tx, target).await?;
    for mut tab in tabs {
        take_back_value(&mut tab.value, &mut tab.props);
        let written = tx
            .update_tab(account, &viewer, envelope_id, &tab, Detach::No)
            .await
            .map_err(store_error)?;
        done(written, "a field's value was not taken back")?;
    }
    for mut source in sources {
        if source.fields.props.from_field {
            take_back_value(&mut source.fields.value, &mut source.fields.props);
        }
        // An absent source is not looked for again until a document changes.
        if source.state != SourceState::Absent {
            source.fields.meets_field = false;
        }
        let written = tx
            .update_anchor_source(account, &viewer, envelope_id, source.source_id, &source)
            .await
            .map_err(store_error)?;
        done(written, "a field's value was not taken back")?;
    }
    Ok(())
}

/// Reading 3: enqueues in `tx` the prepare job at the envelope's new version
/// when the draft `envelope`, as written, is not in the recycle bin, its
/// preparation state `prep` holds no error and no block, and work is left
/// unprepared: a document not marked by this build, or a `pending` source.
/// Read after every other write of the change.
async fn enqueue_if_unprepared(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    envelope: &EnvelopeRow,
    prep: &EnvelopePrepRow,
) -> Result<(), ApiError> {
    if envelope.status != EnvelopeStatus::Created
        || envelope.folder == Folder::RecycleBin
        || prep.preparation_error.is_some()
        || prep.preparation_blocked
    {
        return Ok(());
    }
    let account = target.account().id;
    let viewer = target.viewer();
    let envelope_id = target.envelope_id;
    let build = target.state.build.as_str();
    let preps = tx
        .document_preps(account, &viewer, envelope_id)
        .await
        .map_err(store_error)?;
    let sources = tx
        .anchor_sources(account, &viewer, envelope_id)
        .await
        .map_err(store_error)?;
    let unprepared = preps
        .iter()
        .any(|p| p.prepared_build.as_deref() != Some(build))
        || sources.iter().any(|s| s.state == SourceState::Pending);
    if !unprepared {
        return Ok(());
    }
    crate::jobs::schedule_prepare(
        &mut *tx,
        account,
        envelope_id,
        envelope.sender_user_id,
        envelope.version + 1,
    )
    .await
    .map_err(store_error)
}

/// A row the store did not write where it must be there is a fault.
fn done(written: bool, what: &'static str) -> Result<(), ApiError> {
    if written {
        Ok(())
    } else {
        Err(ApiError::internal("write", &what))
    }
}

/// Deletes, updates, then inserts recipients in `tx`.
async fn write_recipients(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    removed: &[u32],
    writes: &RecipientWrites,
) -> Result<(), ApiError> {
    let account = target.account().id;
    let viewer = target.viewer();
    let envelope_id = target.envelope_id;
    for &recipient_id in removed {
        let written = tx
            .delete_recipient(account, &viewer, envelope_id, recipient_id)
            .await
            .map_err(store_error)?;
        done(written, "a recipient was not deleted")?;
    }
    for recipient in &writes.updated {
        let written = tx
            .update_recipient(account, &viewer, envelope_id, recipient)
            .await
            .map_err(store_error)?;
        done(written, "a recipient was not written")?;
    }
    for recipient in &writes.inserted {
        let written = tx
            .insert_recipient(account, &viewer, envelope_id, recipient)
            .await
            .map_err(store_error)?;
        done(written, "a recipient was not added")?;
    }
    Ok(())
}

/// Writes documents in `tx`, in order; `stored` are the envelope's before.
/// Returns the blobs the envelope no longer needs, and the metas
/// `take_derived_blobs` took, for the caller to delete after the commit.
///
/// A document put with [`DocumentFlags`] then takes them as its
/// preparation state, in the same transaction (Plan 1.4b spec §7.1). A
/// document added, replaced or deleted clears what the first row of the
/// clearing table says (module documentation, spec §9.2): a replace or a
/// delete takes the document's derived blobs first; after the document
/// rows, each document put loses its mark, its page count, its pages and
/// its transformed tabs; then every anchor placement goes. A deleted
/// document's pages and tabs go with its row.
async fn write_documents(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    stored: &[DocumentRow],
    writes: &[DocumentWrite],
) -> Result<Vec<BlobMeta>, ApiError> {
    let account = target.account().id;
    let viewer = target.viewer();
    let envelope_id = target.envelope_id;
    let mut replaced = Vec::new();
    // The documents put, each with the flags sent (`None` keeps the stored).
    let mut put: BTreeMap<u32, Option<DocumentFlags>> = BTreeMap::new();
    let mut changed = false;
    for write in writes {
        match write {
            DocumentWrite::Put { row, meta, flags } => {
                changed = true;
                tx.insert_blob_meta(meta).await.map_err(store_error)?;
                let replacing = stored.iter().any(|d| d.document_id == row.document_id);
                if replacing {
                    // Its working copy and cached images first, with the
                    // lock of its row (Task 6's order).
                    replaced.extend(
                        tx.take_derived_blobs(
                            account,
                            &viewer,
                            envelope_id,
                            row.document_id,
                            Derived::All,
                        )
                        .await
                        .map_err(store_error)?,
                    );
                    let old = tx
                        .replace_document(account, &viewer, envelope_id, row)
                        .await
                        .map_err(store_error)?;
                    done(old.is_some(), "a document was not replaced")?;
                    replaced.extend(old);
                } else {
                    let written = tx
                        .insert_document(account, &viewer, envelope_id, row)
                        .await
                        .map_err(store_error)?;
                    done(written, "a document was not added")?;
                }
                let entry = put.entry(row.document_id).or_insert(None);
                if flags.is_some() {
                    *entry = *flags;
                }
            }
            DocumentWrite::Convert { row, meta } => {
                tx.insert_blob_meta(meta).await.map_err(store_error)?;
                let written = tx
                    .store_converted_document(account, &viewer, envelope_id, row)
                    .await
                    .map_err(store_error)?;
                done(written, "a converted document was not written")?;
            }
            DocumentWrite::Delete(document_id) => {
                changed = true;
                // Its working copy and cached images first, with the lock
                // of its row (Task 6's order); its pages and tabs go with
                // the row.
                replaced.extend(
                    tx.take_derived_blobs(
                        account,
                        &viewer,
                        envelope_id,
                        *document_id,
                        Derived::All,
                    )
                    .await
                    .map_err(store_error)?,
                );
                let old = tx
                    .delete_document(account, &viewer, envelope_id, *document_id)
                    .await
                    .map_err(store_error)?;
                done(old.is_some(), "a document was not deleted")?;
                replaced.extend(old);
                put.remove(document_id);
            }
        }
    }
    if !changed {
        return Ok(replaced);
    }
    if !put.is_empty() {
        let preps = tx
            .document_preps(account, &viewer, envelope_id)
            .await
            .map_err(store_error)?;
        for (document_id, flags) in put {
            let Some(stored) = preps.iter().find(|p| p.document_id == document_id) else {
                return Err(ApiError::internal(
                    "documents",
                    &"a document has no preparation state",
                ));
            };
            let mut prep = stored.clone();
            if let Some(flags) = flags {
                prep.transform_pdf_fields = flags.transform_pdf_fields;
                prep.assign_tabs_to_recipient_id = flags.assign_tabs_to_recipient_id;
            }
            // Its content is new: nothing prepared of it counts any more
            // (spec §9.2). `take_derived_blobs` cleared its working copy.
            prep.prepared_build = None;
            prep.page_count = None;
            if prep != *stored {
                let written = tx
                    .set_document_prep(account, &viewer, envelope_id, &prep)
                    .await
                    .map_err(store_error)?;
                done(written, "a document's preparation state was not written")?;
            }
            tx.delete_pages(account, &viewer, envelope_id, document_id)
                .await
                .map_err(store_error)?;
            tx.delete_placed_tabs(
                account,
                &viewer,
                envelope_id,
                Placed::Transform(document_id),
            )
            .await
            .map_err(store_error)?;
        }
    }
    // Every anchor placement, once: a source may match on the documents
    // that changed (spec §9.2).
    tx.delete_placed_tabs(account, &viewer, envelope_id, Placed::Anchors)
        .await
        .map_err(store_error)?;
    Ok(replaced)
}

/// Writes custom fields in `tx`, in order, so that a name one field gives up
/// is free for a later one.
async fn write_custom_fields(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    writes: &[CustomFieldWrite],
) -> Result<(), ApiError> {
    let account = target.account().id;
    let viewer = target.viewer();
    let envelope_id = target.envelope_id;
    for write in writes {
        let written = match write {
            CustomFieldWrite::Insert(row) => {
                tx.insert_custom_field(account, &viewer, envelope_id, row)
                    .await
            }
            CustomFieldWrite::Update(row) => {
                tx.update_custom_field(account, &viewer, envelope_id, row)
                    .await
            }
            CustomFieldWrite::Delete(field_id) => {
                tx.delete_custom_field(account, &viewer, envelope_id, *field_id)
                    .await
            }
        }
        .map_err(store_error)?;
        done(written, "a custom field was not written")?;
    }
    Ok(())
}

/// Stores the pages a call after the send opened, in `tx`, each with
/// `insert_pages_if_none` (spec §9.4, Task 6's conditions). `Inserted`: done.
/// `ListExists`: the list a read stored meanwhile is read in `tx`, and every
/// corner of the call's tabs on that document must lie on it.
// READING: a stored list that the call's tabs do not fit ends the whole
// call as a lost race (`ENVELOPE_INVALID_STATUS`, nothing stored): the
// change has been decided and cannot leave out one item any more. The
// closure of such a write already checks each item against a list that a
// read stored before the write's own read (`Held::pages`), so this only
// meets a list committed between that read and this insert.
// READING: `BlobNotCurrent` cannot happen after the send, as documents and
// working copies no longer change: it is a server fault, the whole call
// fails closed with `500`.
async fn write_pages(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    writes: &[PagesWrite],
) -> Result<(), WriteError> {
    let account = target.account().id;
    let viewer = target.viewer();
    let envelope_id = target.envelope_id;
    for write in writes {
        let inserted = tx
            .insert_pages_if_none(
                account,
                &viewer,
                envelope_id,
                write.document_id,
                write.opened_blob,
                &write.pages,
            )
            .await
            .map_err(store_error)?;
        match inserted {
            InsertPages::Inserted => {}
            InsertPages::ListExists => {
                let stored = tx
                    .pages(account, &viewer, envelope_id, write.document_id)
                    .await
                    .map_err(store_error)?;
                let stored = page_boxes(&stored);
                if stored.is_empty() || !corners_on(&write.checks, &stored) {
                    return Err(WriteError::Lost);
                }
            }
            InsertPages::BlobNotCurrent => {
                return Err(ApiError::internal(
                    "write",
                    &"an opened document's blob is no longer current",
                )
                .into());
            }
        }
    }
    Ok(())
}

/// Inserts tabs, then anchor sources, in `tx`, in order: a radio group
/// before its radios, and before a source of one of them. Used by the
/// writes here; a create writes its tabs in its own transaction.
pub(crate) async fn write_tabs(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    writes: &TabWrites,
) -> Result<(), ApiError> {
    let account = target.account().id;
    let viewer = target.viewer();
    let envelope_id = target.envelope_id;
    for tab in &writes.tabs {
        let written = tx
            .insert_tab(account, &viewer, envelope_id, tab)
            .await
            .map_err(store_error)?;
        done(written, "a tab was not added")?;
    }
    for source in &writes.sources {
        let written = tx
            .insert_anchor_source(account, &viewer, envelope_id, source)
            .await
            .map_err(store_error)?;
        done(written, "an anchor source was not added")?;
    }
    Ok(())
}

/// Writes in `tx` what `PUT` and `DELETE …/tabs` change ([`TabEdits`]):
/// the rows, then the `pending` sources, changed; then the rows deleted
/// (`delete_tab`: a source left with no placed tab becomes `deleted`, a
/// group goes with its last radio), then the `pending` sources deleted. A
/// row or source the store did not write is a fault: the call's own read in
/// the same transaction found it.
async fn write_tab_edits(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    edits: &TabEdits,
) -> Result<(), ApiError> {
    let account = target.account().id;
    let viewer = target.viewer();
    let envelope_id = target.envelope_id;
    // The sources first: a detached tab may give its source a new ID.
    for source in &edits.sources_updated {
        let written = tx
            .update_anchor_source(account, &viewer, envelope_id, source.source_id, source)
            .await
            .map_err(store_error)?;
        done(written, "an anchor source was not changed")?;
    }
    for (tab, detach) in &edits.updated {
        let written = tx
            .update_tab(account, &viewer, envelope_id, tab, *detach)
            .await
            .map_err(store_error)?;
        done(written, "a tab was not changed")?;
    }
    for tab_id in &edits.deleted {
        let written = tx
            .delete_tab(account, &viewer, envelope_id, *tab_id)
            .await
            .map_err(store_error)?;
        done(written, "a tab was not deleted")?;
    }
    for source_id in &edits.sources_deleted {
        let written = tx
            .delete_anchor_source(account, &viewer, envelope_id, *source_id)
            .await
            .map_err(store_error)?;
        done(written, "an anchor source was not deleted")?;
    }
    Ok(())
}

// ------------------------------------------------------------ preparation

/// What a preparation writes of one document. `Debug` shows IDs, counts and
/// what the rows' own `Debug` shows.
#[derive(Clone, Debug)]
pub(crate) struct DocumentPrepWrite {
    /// Its preparation state after the write.
    pub(crate) prep: DocumentPrepRow,
    /// What `take_derived_blobs` takes first: `All` for a document
    /// transformed again.
    pub(crate) derived: Option<Derived>,
    /// The new working copy's `blob` row, written before the state.
    pub(crate) working: Option<BlobMeta>,
    /// Its pages, when it is marked prepared.
    pub(crate) pages: Option<Vec<PageRow>>,
    /// Transformed again: its transformed tabs are deleted, then `tabs`
    /// inserted.
    pub(crate) transformed: bool,
    pub(crate) tabs: Vec<TabRow>,
}

/// The rows of a preparation (spec §9.1 step 4), in the order
/// [`write_preparation`] writes them.
#[derive(Clone, Debug, Default)]
pub(crate) struct PreparationWrite {
    pub(crate) documents: Vec<DocumentPrepWrite>,
    /// The sources whose fields take a sender value, before their tabs are
    /// placed.
    pub(crate) source_updates: Vec<AnchorSourceRow>,
    pub(crate) placed: Vec<TabRow>,
    pub(crate) placed_sources: Vec<TabId>,
    pub(crate) absent_sources: Vec<TabId>,
    /// The fixed tabs that take a sender value.
    pub(crate) tab_updates: Vec<TabRow>,
    /// The documents marked prepared, in order.
    pub(crate) marked: Vec<u32>,
    /// The other documents that tabs were placed on.
    pub(crate) placed_documents: Vec<u32>,
}

impl PreparationWrite {
    pub(crate) fn is_empty(&self) -> bool {
        self.documents.is_empty()
            && self.source_updates.is_empty()
            && self.placed.is_empty()
            && self.placed_sources.is_empty()
            && self.absent_sources.is_empty()
            && self.tab_updates.is_empty()
    }

    /// The details of its `prepare` audit event: the document IDs, when a
    /// document was marked or a tab placed; else no event.
    pub(crate) fn audit_details(&self) -> Option<BTreeMap<String, String>> {
        if self.marked.is_empty() && self.placed.is_empty() {
            return None;
        }
        let ids: Vec<String> = self
            .marked
            .iter()
            .chain(&self.placed_documents)
            .map(u32::to_string)
            .collect();
        Some(BTreeMap::from([("document_ids".to_owned(), ids.join(","))]))
    }
}

/// Writes a preparation in `tx`, with the account and `Viewer` on every
/// call (module documentation). Returns the metas `take_derived_blobs`
/// took, for the caller to delete after the commit. A row the store did not
/// write is a fault.
pub(crate) async fn write_preparation(
    tx: &mut (dyn Tx + '_),
    account: AccountId,
    viewer: &Viewer,
    envelope_id: EnvelopeId,
    write: &PreparationWrite,
) -> Result<Vec<BlobMeta>, ApiError> {
    let mut taken = Vec::new();
    for doc in &write.documents {
        let document_id = doc.prep.document_id;
        if let Some(derived) = doc.derived {
            taken.extend(
                tx.take_derived_blobs(account, viewer, envelope_id, document_id, derived)
                    .await
                    .map_err(store_error)?,
            );
        }
        if let Some(meta) = &doc.working {
            tx.insert_blob_meta(meta).await.map_err(store_error)?;
        }
        let written = tx
            .set_document_prep(account, viewer, envelope_id, &doc.prep)
            .await
            .map_err(store_error)?;
        done(written, "a document's preparation state was not written")?;
        if let Some(pages) = &doc.pages {
            // True when it replaced the stored list, false when it kept it.
            tx.keep_or_replace_pages(account, viewer, envelope_id, document_id, pages)
                .await
                .map_err(store_error)?;
        }
        if doc.transformed {
            tx.delete_placed_tabs(account, viewer, envelope_id, Placed::Transform(document_id))
                .await
                .map_err(store_error)?;
        }
        for tab in &doc.tabs {
            let written = tx
                .insert_tab(account, viewer, envelope_id, tab)
                .await
                .map_err(store_error)?;
            done(written, "a transformed tab was not added")?;
        }
    }
    for source in &write.source_updates {
        let written = tx
            .update_anchor_source(account, viewer, envelope_id, source.source_id, source)
            .await
            .map_err(store_error)?;
        done(written, "an anchor source was not written")?;
    }
    for tab in &write.placed {
        let written = tx
            .insert_tab(account, viewer, envelope_id, tab)
            .await
            .map_err(store_error)?;
        done(written, "a placed tab was not added")?;
    }
    for (ids, state) in [
        (&write.placed_sources, SourceState::Placed),
        (&write.absent_sources, SourceState::Absent),
    ] {
        for source_id in ids {
            let written = tx
                .set_anchor_source_state(account, viewer, envelope_id, *source_id, state)
                .await
                .map_err(store_error)?;
            done(written, "an anchor source's state was not written")?;
        }
    }
    for tab in &write.tab_updates {
        let written = tx
            .update_tab(account, viewer, envelope_id, tab, Detach::No)
            .await
            .map_err(store_error)?;
        done(written, "a sender tab's value was not written")?;
    }
    Ok(taken)
}

/// An audit effect with these details.
pub(crate) fn audit_effect(action: &'static str, details: BTreeMap<String, String>) -> Effect {
    Effect::Audit { action, details }
}

/// The audit rows of `events`, each with the envelope's status after it,
/// chained after `last` (none for a new envelope). The actor is the writer's
/// (D-0137).
pub(crate) fn audit_rows(
    target: &Target<'_>,
    last: Option<(AuditRecord, [u8; 32])>,
    events: Vec<(Effect, EnvelopeStatus)>,
) -> Result<Vec<AuditEventRow>, ApiError> {
    let mut rows = Vec::with_capacity(events.len());
    let mut prev = last;
    for (effect, envelope_status) in events {
        let (action, details) = match effect {
            Effect::Audit { action, details } => (action, details),
            // `attempt` enqueues it as a job and passes only audit effects;
            // anywhere else it would commit a deletion with no purge.
            Effect::SchedulePurge { .. } => {
                return Err(ApiError::internal(
                    "write",
                    &"a purge cannot be scheduled here",
                ));
            }
            // Its callers enqueue it (`connect::enqueue`); dropped here, a
            // receiver would never hear of it.
            Effect::Connect { .. } => {
                return Err(ApiError::internal(
                    "write",
                    &"a Connect event cannot be delivered here",
                ));
            }
        };
        let record = next_record(
            prev.as_ref().map(|(record, hash)| (record, *hash)),
            AuditEvent {
                envelope_id: target.envelope_id,
                at: target.now,
                actor: target.writer.actor.clone(),
                action: action.to_owned(),
                details,
                client_ip: target.client_ip.clone(),
                envelope_status,
            },
        );
        let hash = audit_hash(&record).map_err(|e| ApiError::internal("audit hash", &e))?;
        rows.push(AuditEventRow {
            account_id: target.account().id,
            record: record.clone(),
            hash,
        });
        prev = Some((record, hash));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use signxline_core::RecipientIdGuid;
    use signxline_core::envelope::{RecipientKind, RecipientStatus};

    use super::*;

    fn prep_row(budget: Option<i64>) -> EnvelopePrepRow {
        EnvelopePrepRow {
            envelope_id_stamping: true,
            preparation_error: None,
            preparation_blocked: false,
            completion_budget: budget,
        }
    }

    #[test]
    fn with_budget_takes_the_trials_budget_when_all_else_is_equal() {
        let computed = prep_row(Some(10));
        let trial = prep_row(Some(7));
        assert_eq!(with_budget(&computed, &trial), Some(prep_row(Some(7))));
        assert_eq!(
            with_budget(&prep_row(None), &trial),
            Some(prep_row(Some(7)))
        );
        assert_eq!(
            with_budget(&computed, &prep_row(None)),
            Some(prep_row(None))
        );
    }

    #[test]
    fn with_budget_refuses_a_row_that_differs_in_another_field() {
        let computed = prep_row(None);
        let stamping = EnvelopePrepRow {
            envelope_id_stamping: false,
            ..prep_row(Some(7))
        };
        assert_eq!(with_budget(&computed, &stamping), None);
        let error = EnvelopePrepRow {
            preparation_error: Some(("UNABLE_TO_LOAD_DOCUMENT".to_owned(), 1)),
            ..prep_row(Some(7))
        };
        assert_eq!(with_budget(&computed, &error), None);
        assert_eq!(with_budget(&error, &computed), None);
        let blocked = EnvelopePrepRow {
            preparation_blocked: true,
            ..prep_row(Some(7))
        };
        assert_eq!(with_budget(&computed, &blocked), None);
    }

    fn row(recipient_id: u32, name: &str) -> RecipientRow {
        RecipientRow {
            envelope_id: EnvelopeId::new(),
            recipient_id,
            recipient_id_guid: RecipientIdGuid::new(),
            kind: RecipientKind::Signer,
            routing_order: 1,
            name: name.to_owned(),
            email: "a@example.test".to_owned(),
            client_user_id: None,
            access_code_hash: None,
            note: None,
            email_subject: None,
            email_body: None,
            status: RecipientStatus::Created,
            sent_at: None,
            delivered_at: None,
            completed_at: None,
            declined_at: None,
            auth_version: 1,
            link_version: 1,
            delivery_ip: None,
            signing_ip: None,
            user_agent: None,
            disclosure: None,
            decline_reason: None,
            signed_hash: None,
        }
    }

    /// A change whose state names these recipients, each in routing order 1.
    fn change(ids: &[u32]) -> Change<()> {
        let recipients = ids
            .iter()
            .map(|id| RecipientState::new(*id, RecipientKind::Signer, None))
            .collect();
        let transition = Transition {
            state: EnvelopeState::draft(true, recipients),
            effects: Vec::new(),
        };
        Change::new(transition, ())
    }

    #[test]
    fn recipients_are_the_old_less_the_removed_plus_the_added() {
        let old = [row(1, "A"), row(2, "B"), row(3, "C")];
        let mut c = change(&[4, 3, 1]);
        c.recipients_removed = vec![2];
        c.recipients_added = vec![row(4, "D")];
        let renamed = RecipientRow {
            name: "New".to_owned(),
            ..old[0].clone()
        };
        c.recipients_changed = vec![renamed.clone()];
        // An added recipient has the state's order and status, not the row's.
        c.state.recipients[0].routing_order = 7;
        c.state.recipients[0].status = RecipientStatus::Sent;
        let added = RecipientRow {
            routing_order: 7,
            status: RecipientStatus::Sent,
            ..c.recipients_added[0].clone()
        };
        // The third differs in nothing, so it is not written.
        assert_eq!(
            c.recipients(&old),
            Ok(RecipientWrites {
                updated: vec![renamed],
                inserted: vec![added],
            })
        );
    }

    #[test]
    fn a_state_alone_is_enough_to_write_a_recipient() {
        let old = [row(1, "A")];
        let mut c = change(&[1]);
        c.state.recipients[0].routing_order = 2;
        let writes = c.recipients(&old).unwrap();
        assert_eq!(writes.updated.len(), 1);
        assert_eq!(writes.updated[0].routing_order, 2);
        // A changed row that equals the old one is not written.
        let mut c = change(&[1]);
        c.recipients_changed = vec![old[0].clone()];
        assert_eq!(c.recipients(&old), Ok(RecipientWrites::default()));
    }

    #[test]
    fn states_that_differ_from_the_rows_are_a_fault() {
        let old = [row(1, "A"), row(2, "B")];
        let faults: [Change<()>; 9] = [
            // Missing, unknown and repeated in the state.
            change(&[1]),
            change(&[1, 3]),
            change(&[1, 2, 3]),
            change(&[1, 1, 2]),
            // Removed, but still in the state.
            Change {
                recipients_removed: vec![2],
                ..change(&[1, 2])
            },
            // Removed, but never there.
            Change {
                recipients_removed: vec![3],
                ..change(&[1, 2])
            },
            // Added, but there already, and added without a state.
            Change {
                recipients_added: vec![row(2, "C")],
                ..change(&[1, 2])
            },
            Change {
                recipients_added: vec![row(3, "C")],
                ..change(&[1, 2])
            },
            // Changed, but removed.
            Change {
                recipients_removed: vec![2],
                recipients_changed: vec![old[1].clone()],
                ..change(&[1])
            },
        ];
        for (i, fault) in faults.iter().enumerate() {
            assert_eq!(fault.recipients(&old), Err(ApiError::Internal), "{i}");
        }
    }
}
