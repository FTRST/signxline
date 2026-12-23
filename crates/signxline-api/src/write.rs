//! The one way an existing envelope is written (spec §8.1, §8.6, D-0137).
//!
//! [`write_envelope`] runs one transaction: it reads the envelope, its
//! recipients, its documents and its custom fields as the caller may see them
//! (spec §7.3, D-0130), lets a pure function decide on a [`Change`], and
//! writes the envelope's row with a compare-and-set on its `version`, then
//! what changes of its recipients, its documents and its custom fields, then
//! one audit event per effect and the deliveries of its Connect events, and
//! commits. So two concurrent writes cannot
//! both win, and the audit chain cannot fork.
//!
//! The compare-and-set comes before every other write: on PostgreSQL it
//! locks the envelope's row ahead of its children's, the order the purge
//! takes them in too, and a loser has written nothing yet. The store's
//! compare-and-set is only ever run after a read with the caller's `Viewer`
//! in the same transaction.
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

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use signxline_core::EnvelopeId;
use signxline_core::audit::{Actor, AuditEvent, AuditRecord, audit_hash, next_record};
use signxline_core::connect::net_events;
use signxline_core::envelope::{
    Effect, EnvelopeState, EnvelopeStatus, Folder, RecipientState, RecipientTimes, StatusTimes,
    Transition,
};
use signxline_store::{
    AuditEventRow, BlobMeta, CustomFieldRow, DocumentRow, EnvelopeRow, RecipientRow, Tx,
};
use time::OffsetDateTime;

use crate::connect;
use crate::envelopes::{now_millis, store_error};
use crate::error::ApiError;
use crate::guard::Caller;
use crate::intake;
use crate::state::ApiState;

/// How often a write is run at most. A write loses only to one that won, so
/// this many writes of one envelope at the same time all succeed.
const ATTEMPTS: u32 = 10;

/// The wait before a write's second run; each later wait is this much longer.
const RETRY_WAIT: Duration = Duration::from_millis(5);

/// What happens to a write that loses its compare-and-set.
pub(crate) enum Retry {
    /// Again from a fresh read, up to [`ATTEMPTS`] runs, then
    /// `ENVELOPE_INVALID_STATUS`.
    Fresh,
    /// None. The envelope must still have `version`, the one the caller's
    /// work outside the transaction was done on.
    Never { version: u64 },
}

/// Why a write did not succeed. Nothing was written, except that after
/// [`WriteError::AtCommit`] it is not known.
pub(crate) enum WriteError {
    /// The envelope has another version than expected.
    Lost,
    /// The change was refused, or a fault before `commit` was called.
    Refused(ApiError),
    /// `commit` was called and failed: the change may have been applied.
    AtCommit(ApiError),
}

impl From<ApiError> for WriteError {
    fn from(e: ApiError) -> Self {
        WriteError::Refused(e)
    }
}

impl From<WriteError> for ApiError {
    fn from(e: WriteError) -> Self {
        match e {
            WriteError::Lost => ApiError::EnvelopeInvalidStatus,
            WriteError::Refused(e) | WriteError::AtCommit(e) => e,
        }
    }
}

/// Who writes which envelope, when and from where.
pub(crate) struct Target<'a> {
    pub(crate) state: &'a ApiState,
    pub(crate) caller: &'a Caller,
    pub(crate) envelope_id: EnvelopeId,
    /// The time the write records, in whole milliseconds: that of the
    /// request, or the one after its slow work ([`Target::stamp`], and for a
    /// send the one after its preparation).
    pub(crate) now: OffsetDateTime,
    pub(crate) client_ip: Option<String>,
}

impl<'a> Target<'a> {
    /// The target of a request that came in now.
    pub(crate) fn new(
        state: &'a ApiState,
        caller: &'a Caller,
        envelope_id: EnvelopeId,
        client_ip: Option<String>,
    ) -> Target<'a> {
        Target {
            state,
            caller,
            envelope_id,
            now: now_millis(&*state.oauth.clock),
            client_ip,
        }
    }

    /// Takes the time anew. For right before the write, after work that may
    /// be slow (a hash, a blob): another request may have written meanwhile,
    /// and the times an envelope records must not run backwards.
    pub(crate) fn stamp(&mut self) {
        self.now = now_millis(&*self.state.oauth.clock);
    }
}

/// An envelope as it is now, read in one transaction.
pub(crate) struct Fresh {
    pub(crate) envelope: EnvelopeRow,
    pub(crate) recipients: Vec<RecipientRow>,
    pub(crate) documents: Vec<DocumentRow>,
    pub(crate) custom_fields: Vec<CustomFieldRow>,
}

impl Fresh {
    /// [`Fresh::read`] in a transaction of its own, which ends before this
    /// returns.
    pub(crate) async fn load(target: &Target<'_>) -> Result<Fresh, ApiError> {
        let mut tx = target.state.store.begin().await.map_err(store_error)?;
        let fresh = Fresh::read(&mut *tx, target).await?;
        tx.rollback().await.map_err(store_error)?;
        Ok(fresh)
    }

    /// Reads the target in `tx`. One the caller may not see is
    /// `ENVELOPE_DOES_NOT_EXIST`, as one that does not exist (D-0130).
    pub(crate) async fn read(
        tx: &mut (dyn Tx + '_),
        target: &Target<'_>,
    ) -> Result<Fresh, ApiError> {
        let account = target.caller.account.id;
        let viewer = target.caller.viewer;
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
        Ok(Fresh {
            envelope,
            recipients,
            documents,
            custom_fields,
        })
    }

    /// The change that changes nothing, for a function that goes through the
    /// items of a request to add to.
    pub(crate) fn unchanged(&self) -> Change<()> {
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
    pub(crate) fn state(&self) -> EnvelopeState {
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

/// One write of a document's row.
pub(crate) enum DocumentWrite {
    /// Replaces the document with the row's ID if the envelope has one, else
    /// adds it. `meta` is the new blob's, whose object is there already.
    Put {
        row: DocumentRow,
        meta: Box<BlobMeta>,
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

/// What a write does to an envelope. One without events writes nothing: the
/// envelope keeps its version.
pub(crate) struct Change<T> {
    /// The effects in order, each with the envelope's status after it.
    pub(crate) events: Vec<(Effect, EnvelopeStatus)>,
    /// Whether [`take`](Self::take) made it of several transitions. Their
    /// Connect events are then those of the whole (`net_events`).
    several: bool,
    /// The new state. The status, routing order and times of every
    /// recipient's row come from here, an added one's too.
    pub(crate) state: EnvelopeState,
    /// The new subject, when it changes. The core does not know it.
    pub(crate) email_subject: Option<String>,
    /// The new blurb, when it changes.
    pub(crate) email_blurb: Option<String>,
    /// Sets the envelope's `transformPdfFields`; `false` leaves it.
    pub(crate) transform_pdf_fields: bool,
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
    /// What [`write_envelope`] returns once the change is committed.
    pub(crate) value: T,
}

impl<T> Change<T> {
    /// The change a core transition makes.
    pub(crate) fn new(transition: Transition, value: T) -> Change<T> {
        let Transition { state, effects } = transition;
        let status = state.status;
        Change {
            events: effects.into_iter().map(|e| (e, status)).collect(),
            several: false,
            state,
            email_subject: None,
            email_blurb: None,
            transform_pdf_fields: false,
            recipients_added: Vec::new(),
            recipients_changed: Vec::new(),
            recipients_removed: Vec::new(),
            documents: Vec::new(),
            custom_fields: Vec::new(),
            value,
        }
    }

    /// The same change with another value.
    pub(crate) fn with<U>(self, value: U) -> Change<U> {
        Change {
            events: self.events,
            several: self.several,
            state: self.state,
            email_subject: self.email_subject,
            email_blurb: self.email_blurb,
            transform_pdf_fields: self.transform_pdf_fields,
            recipients_added: self.recipients_added,
            recipients_changed: self.recipients_changed,
            recipients_removed: self.recipients_removed,
            documents: self.documents,
            custom_fields: self.custom_fields,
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

    /// Whether anything of the envelope's documents or custom fields is
    /// written.
    fn writes_items(&self) -> bool {
        !self.documents.is_empty() || !self.custom_fields.is_empty()
    }

    /// The envelope's row after the change. `last_status_at` moves only with
    /// the status; `version` is the store's.
    fn envelope(&self, old: &EnvelopeRow, now: OffsetDateTime) -> EnvelopeRow {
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
        for row in &self.recipients_changed {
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
pub(crate) async fn write_envelope<T, F>(
    target: &Target<'_>,
    retry: Retry,
    f: F,
) -> Result<T, WriteError>
where
    T: Send,
    F: Fn(&Fresh) -> Result<Change<T>, ApiError> + Send + Sync,
{
    match retry {
        Retry::Never { version } => attempt(target, Some(version), &f).await,
        Retry::Fresh => {
            for run in 0..ATTEMPTS {
                if run > 0 {
                    tokio::time::sleep(RETRY_WAIT * run).await;
                }
                match attempt(target, None, &f).await {
                    Err(WriteError::Lost) => {}
                    done => return done,
                }
            }
            Err(ApiError::EnvelopeInvalidStatus.into())
        }
    }
}

/// One transaction. Every return before the commit drops it, which rolls it
/// back.
async fn attempt<T, F>(target: &Target<'_>, version: Option<u64>, f: &F) -> Result<T, WriteError>
where
    T: Send,
    F: Fn(&Fresh) -> Result<Change<T>, ApiError> + Send + Sync,
{
    let caller = target.caller;
    let account = caller.account.id;
    let viewer = caller.viewer;
    let envelope_id = target.envelope_id;

    let mut tx = target.state.store.begin().await.map_err(store_error)?;
    let fresh = Fresh::read(&mut *tx, target).await?;
    if version.is_some_and(|v| v != fresh.envelope.version) {
        return Err(WriteError::Lost);
    }
    let change = f(&fresh)?;
    let envelope = change.envelope(&fresh.envelope, target.now);
    let recipients = change.recipients(&fresh.recipients)?;
    if change.events.is_empty() {
        if envelope != fresh.envelope
            || recipients != RecipientWrites::default()
            || !change.recipients_removed.is_empty()
            || change.writes_items()
        {
            return Err(ApiError::internal("write", &"a change without an audit event").into());
        }
        tx.rollback().await.map_err(store_error)?;
        return Ok(change.value);
    }

    let won = tx
        .update_envelope_if_version(account, &viewer, &envelope, fresh.envelope.version)
        .await
        .map_err(store_error)?;
    if !won {
        return Err(WriteError::Lost);
    }
    write_recipients(&mut *tx, target, &change.recipients_removed, &recipients).await?;
    let replaced = write_documents(&mut *tx, target, &fresh.documents, &change.documents).await?;
    write_custom_fields(&mut *tx, target, &change.custom_fields).await?;
    // A move of a draft to the recycle bin enqueues its purge in this
    // transaction (spec §8.5), so a committed deletion always has its job.
    // Only the audit effects go on to `audit_rows`, which refuses any other.
    let retention = crate::jobs::draft_retention(&target.state.config);
    let mut events = Vec::with_capacity(change.events.len());
    let mut connect_events = Vec::new();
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
    connect::enqueue(&mut *tx, target, envelope.sender_user_id, &connect_events).await?;
    let last = tx
        .last_audit_event(account, &viewer, envelope_id)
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
    tx.commit()
        .await
        .map_err(|e| WriteError::AtCommit(ApiError::internal("store commit", &e)))?;
    intake::discard(&target.state.blobs, &replaced).await;
    Ok(change.value)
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
    let account = target.caller.account.id;
    let viewer = target.caller.viewer;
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
/// Returns the blobs the envelope no longer needs, for the caller to delete
/// after the commit.
async fn write_documents(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    stored: &[DocumentRow],
    writes: &[DocumentWrite],
) -> Result<Vec<BlobMeta>, ApiError> {
    let account = target.caller.account.id;
    let viewer = target.caller.viewer;
    let envelope_id = target.envelope_id;
    let mut replaced = Vec::new();
    for write in writes {
        match write {
            DocumentWrite::Put { row, meta } => {
                tx.insert_blob_meta(meta).await.map_err(store_error)?;
                if stored.iter().any(|d| d.document_id == row.document_id) {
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
                let old = tx
                    .delete_document(account, &viewer, envelope_id, *document_id)
                    .await
                    .map_err(store_error)?;
                done(old.is_some(), "a document was not deleted")?;
                replaced.extend(old);
            }
        }
    }
    Ok(replaced)
}

/// Writes custom fields in `tx`, in order, so that a name one field gives up
/// is free for a later one.
async fn write_custom_fields(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    writes: &[CustomFieldWrite],
) -> Result<(), ApiError> {
    let account = target.caller.account.id;
    let viewer = target.caller.viewer;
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

/// An audit effect with these details.
pub(crate) fn audit_effect(action: &'static str, details: BTreeMap<String, String>) -> Effect {
    Effect::Audit { action, details }
}

/// The audit rows of `events`, each with the envelope's status after it,
/// chained after `last` (none for a new envelope). The actor is the caller
/// (D-0137).
pub(crate) fn audit_rows(
    target: &Target<'_>,
    last: Option<(AuditRecord, [u8; 32])>,
    events: Vec<(Effect, EnvelopeStatus)>,
) -> Result<Vec<AuditEventRow>, ApiError> {
    let caller = target.caller;
    let actor = Actor::User {
        id: caller.viewer.user,
        name: caller.guard.principal.user.name.clone(),
    };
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
                actor: actor.clone(),
                action: action.to_owned(),
                details,
                client_ip: target.client_ip.clone(),
                envelope_status,
            },
        );
        let hash = audit_hash(&record).map_err(|e| ApiError::internal("audit hash", &e))?;
        rows.push(AuditEventRow {
            account_id: caller.account.id,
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
