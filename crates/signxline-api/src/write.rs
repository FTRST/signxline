//! The one way an existing envelope is written (spec §8.1, §8.6, D-0137).
//!
//! [`write_envelope`] runs one transaction: it reads the envelope, its
//! recipients and its documents as the caller may see them (spec §7.3,
//! D-0130), lets a pure function decide on a [`Change`], and writes the
//! envelope's row with a compare-and-set on its `version`, then the
//! recipients that changed, then one audit event per effect, and commits. So
//! two concurrent writes cannot both win, and the audit chain cannot fork.
//!
//! The compare-and-set comes before every other write: on PostgreSQL it
//! locks the envelope's row ahead of its children's, the order the purge
//! takes them in too, and a loser has written nothing yet. The store's
//! compare-and-set is only ever run after a read with the caller's `Viewer`
//! in the same transaction.
//!
//! A write that loses is rolled back. [`Retry::Once`] runs the function again
//! on fresh rows and then answers `ENVELOPE_INVALID_STATUS`;
//! [`Retry::Never`] is for a write that rests on work done outside the
//! transaction, on an envelope of a known version: the caller is told
//! ([`WriteError::Lost`]) and does that work again.

use std::collections::BTreeMap;

use signxline_core::EnvelopeId;
use signxline_core::audit::{Actor, AuditEvent, AuditRecord, audit_hash, next_record};
use signxline_core::envelope::{
    Effect, EnvelopeState, EnvelopeStatus, RecipientState, RecipientTimes, StatusTimes, Transition,
};
use signxline_store::{AuditEventRow, DocumentRow, EnvelopeRow, RecipientRow, Tx};
use time::OffsetDateTime;

use crate::envelopes::store_error;
use crate::error::ApiError;
use crate::guard::Caller;
use crate::state::ApiState;

/// What happens to a write that loses its compare-and-set.
pub(crate) enum Retry {
    /// One more run from a fresh read, then `ENVELOPE_INVALID_STATUS`.
    Once,
    /// None. The envelope must still have `version`, the one the caller's
    /// work outside the transaction was done on.
    Never { version: u64 },
}

/// Why nothing was written.
pub(crate) enum WriteError {
    /// The envelope has another version than expected.
    Lost,
    /// The change was refused, or a fault.
    Refused(ApiError),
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
            WriteError::Refused(e) => e,
        }
    }
}

/// Who writes which envelope, when and from where.
pub(crate) struct Target<'a> {
    pub(crate) state: &'a ApiState,
    pub(crate) caller: &'a Caller,
    pub(crate) envelope_id: EnvelopeId,
    /// The time the write records, in whole milliseconds: that of the
    /// request, or for a send the one after its preparation.
    pub(crate) now: OffsetDateTime,
    pub(crate) client_ip: Option<String>,
}

/// An envelope as it is now, read in one transaction.
pub(crate) struct Fresh {
    pub(crate) envelope: EnvelopeRow,
    pub(crate) recipients: Vec<RecipientRow>,
    pub(crate) documents: Vec<DocumentRow>,
}

impl Fresh {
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
        Ok(Fresh {
            envelope,
            recipients,
            documents,
        })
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

/// What a write does to an envelope. One without events writes nothing: the
/// envelope keeps its version.
pub(crate) struct Change<T> {
    /// The effects in order, each with the envelope's status after it.
    pub(crate) events: Vec<(Effect, EnvelopeStatus)>,
    /// The new state.
    pub(crate) state: EnvelopeState,
    /// The new subject, when it changes. The core does not know it.
    pub(crate) email_subject: Option<String>,
    /// The new blurb, when it changes.
    pub(crate) email_blurb: Option<String>,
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
            state,
            email_subject: None,
            email_blurb: None,
            value,
        }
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
        row
    }

    /// The rows of the recipients whose status, routing order or times
    /// change. No change of this kind adds or removes a recipient, so a state
    /// that names others than the rows is a fault.
    fn recipients(&self, old: &[RecipientRow]) -> Result<Vec<RecipientRow>, ApiError> {
        let differ = || ApiError::internal("write", &"the recipients and their states differ");
        if self.state.recipients.len() != old.len() {
            return Err(differ());
        }
        let mut changed = Vec::new();
        for row in old {
            let state = self
                .state
                .recipients
                .iter()
                .find(|s| s.recipient_id == row.recipient_id)
                .ok_or_else(differ)?;
            let mut next = row.clone();
            next.routing_order = state.routing_order;
            next.status = state.status;
            next.sent_at = state.status_times.sent;
            next.delivered_at = state.status_times.delivered;
            next.completed_at = state.status_times.completed;
            next.declined_at = state.status_times.declined;
            if next != *row {
                changed.push(next);
            }
        }
        Ok(changed)
    }
}

/// Writes the change `f` decides on (module documentation). `f` is pure: it
/// may run twice, each time on fresh rows, and its transaction is open.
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
        Retry::Once => {
            for _ in 0..2 {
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
        if envelope != fresh.envelope || !recipients.is_empty() {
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
    for recipient in &recipients {
        let written = tx
            .update_recipient(account, &viewer, envelope_id, recipient)
            .await
            .map_err(store_error)?;
        if !written {
            return Err(ApiError::internal("write", &"a recipient was not written").into());
        }
    }
    let last = tx
        .last_audit_event(account, &viewer, envelope_id)
        .await
        .map_err(store_error)?
        .map(|row| (row.record, row.hash));
    for event in audit_rows(target, last, change.events)? {
        let written = tx
            .append_audit_event(account, &viewer, &event)
            .await
            .map_err(store_error)?;
        if !written {
            return Err(ApiError::internal("write", &"an audit event was not written").into());
        }
    }
    tx.commit()
        .await
        .map_err(|e| ApiError::internal("store commit", &e))?;
    Ok(change.value)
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
            // Only a move to the recycle bin schedules a purge, and no
            // operation moves an envelope yet: the job comes with the folder
            // operations. Until then nothing is committed, rather than a
            // deleted draft that is never purged.
            Effect::SchedulePurge { .. } => {
                return Err(ApiError::internal("write", &"a purge cannot be scheduled"));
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
