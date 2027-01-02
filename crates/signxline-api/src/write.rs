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
use std::sync::Arc;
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
    Account, AccountFields, AdoptedSignatureRow, AnchorSourceRow, AuditEventRow, BlobMeta, Checked,
    CustomFieldRow, DELIVER_MAIL_KIND, DELIVER_MAIL_MAX_ATTEMPTS, Derived, Detach, DocumentPrepRow,
    DocumentRow, EnvelopePrepRow, EnvelopeRow, InsertPages, MailRow, MailStatus, MailTarget,
    NewJob, PageRow, Placed, RecipientAt, RecipientRow, SessionGrant, SigningSessionRow,
    SourceState, TabFilter, TabRow, Tx, Viewer,
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::account_settings::{Rules, rules, rules_and_fields};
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
use signxline_core::workflow::{GateState, RoutePhase, RoutePlan};
use signxline_store::{StepRow, WorkflowRow};

/// How often a write is run at most. A write loses only to one that won, so
/// this many writes of one envelope at the same time all succeed.
pub(crate) const ATTEMPTS: u32 = 10;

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
    /// The [`Guard`] only wanted to see the change.
    Stopped,
}

/// Stands beside every write of a [`Writer`] that has one. An error rolls the
/// write back.
#[async_trait::async_trait]
pub(crate) trait Guard: Send + Sync {
    fn seal(&self) -> &crate::console::Seal;
    /// Before anything is read or locked.
    async fn first(&self, _: &mut dyn Tx, _: &Target<'_>) -> Result<(), WriteError> {
        Ok(())
    }

    /// After the mails and their notice cursors are written, before commit.
    async fn last(
        &self,
        tx: &mut dyn Tx,
        target: &Target<'_>,
        before: Before<'_>,
    ) -> Result<(), WriteError>;
}

/// What the rows don't show once they are written.
pub(crate) struct Before<'a> {
    pub(crate) fresh: &'a Fresh,
    pub(crate) mails: Vec<mail::Mail>,
}

/// What keeps a signer whose session holds from the envelope (Plan 1.5 spec
/// §6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Barred {
    /// It isn't their turn: someone was put before them.
    Waiting,
    /// There is an access code, and the session has not given it.
    AccessCode,
    Phone,
    /// A guest has not said yet that they are the one named.
    Guest,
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
            WriteError::Stopped => ApiError::Internal,
            WriteError::Refused(e) | WriteError::AtCommit(e) => e,
        }
    }
}

#[derive(Clone)]
struct JobScope {
    id: EnvelopeId,
    version: u64,
}

/// Who writes: a user, the system, or a recipient who signs.
#[derive(Clone)]
pub struct Writer {
    pub(crate) check: Option<crate::access::Check>,
    pub(crate) account: Account,
    /// What SQL limits every read and write to.
    pub(crate) viewer: Viewer,
    /// Who the audit events name.
    actor: Actor,
    job: Option<JobScope>,
    pub(crate) bulk: bool,
    /// The session of a recipient who signs, checked in every write.
    signer: Option<SessionGrant>,
    pub(crate) guard: Option<Arc<dyn Guard>>,
}

impl Writer {
    pub fn user(account: Account, viewer: Viewer, name: String) -> Self {
        Self {
            account,
            viewer,
            actor: Actor::User {
                id: viewer.actor,
                name,
            },
            check: Some(crate::access::Check::console(crate::access::Need::Right(
                signxline_core::rights::Right::Send,
            ))),
            bulk: false,
            job: None,
            signer: None,
            guard: None,
        }
    }

    /// The sender who came by the link in a mail: no right to send is needed.
    pub fn by_link(account: Account, sender: UserId, name: String) -> Self {
        Self {
            check: Some(crate::access::Check::console(crate::access::Need::Member)),
            ..Self::user(account, Viewer::new(sender, false), name)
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

    /// The recipient who signs in the session of `grant` an envelope
    /// that `sender` sent.
    pub fn recipient(
        account: Account,
        sender: UserId,
        grant: SessionGrant,
        person: signxline_store::Person<'_>,
    ) -> Writer {
        Writer {
            account,
            viewer: Viewer::new(sender, false),
            actor: Actor::Recipient {
                guid: grant.at.guid,
                name: person.name.to_owned(),
            },
            check: None,
            bulk: false,
            job: None,
            signer: Some(grant),
            guard: None,
        }
    }

    /// A job only sees what the sender sees.
    pub(crate) fn preparation_job(
        account: Account,
        sender: UserId,
        id: EnvelopeId,
        version: u64,
    ) -> Writer {
        Writer {
            account,
            viewer: Viewer::new(sender, false),
            actor: Actor::System,
            check: None,
            bulk: false,
            job: Some(JobScope { id, version }),
            signer: None,
            guard: None,
        }
    }

    /// The server itself, which sees every envelope of the account.
    pub(crate) fn system(account: Account) -> Writer {
        Writer {
            account,
            viewer: Viewer::new(UserId::new(), true),
            actor: Actor::System,
            check: None,
            bulk: false,
            job: None,
            signer: None,
            guard: None,
        }
    }
}

/// Who writes which envelope, when and from where.
pub struct Target<'a> {
    pub state: &'a ApiState,
    pub writer: &'a Writer,
    pub envelope_id: EnvelopeId,
    /// Whether `envelope_id` names an envelope or a template (Plan 2.1 spec
    /// §2.1): every read and write names it, so a template's ID given to an
    /// envelope operation finds nothing, and the other way round.
    pub kind: signxline_store::EnvelopeKind,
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
            kind: signxline_store::EnvelopeKind::Envelope,
            now: now_millis(&*state.oauth.clock),
            client_ip,
        }
    }

    /// The target of a request on the template `template_id`.
    pub fn template(
        state: &'a ApiState,
        writer: &'a Writer,
        template_id: EnvelopeId,
        client_ip: Option<String>,
    ) -> Target<'a> {
        Target {
            kind: signxline_store::EnvelopeKind::Template,
            ..Target::new(state, writer, template_id, client_ip)
        }
    }

    /// [`Target::new`] or [`Target::template`], as `kind` says.
    pub fn of(
        kind: signxline_store::EnvelopeKind,
        state: &'a ApiState,
        writer: &'a Writer,
        envelope_id: EnvelopeId,
        client_ip: Option<String>,
    ) -> Target<'a> {
        Target {
            kind,
            ..Target::new(state, writer, envelope_id, client_ip)
        }
    }

    /// What a target that isn't there, or that the caller may not see,
    /// answers (D-0130): `TEMPLATE_DOES_NOT_EXIST` for a template,
    /// `ENVELOPE_DOES_NOT_EXIST` for an envelope.
    pub fn missing(&self) -> ApiError {
        match self.kind {
            signxline_store::EnvelopeKind::Envelope => ApiError::EnvelopeDoesNotExist,
            signxline_store::EnvelopeKind::Template => ApiError::TemplateDoesNotExist,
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
#[derive(Clone)]
pub struct Fresh {
    pub(crate) template: Option<signxline_store::TemplateRow>,
    pub(crate) steps: Vec<StepRow>,
    pub(crate) access: Vec<signxline_core::visibility::AccessPair>,
    pub(crate) workflow: Option<signxline_store::WorkflowRow>,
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
    /// Set in a sender's write only ([`Fresh::rules`]).
    pub(crate) rules: Option<Rules>,
    /// Read with them.
    pub(crate) account_fields: Option<AccountFields>,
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
    Phone(crate::entry::phone::Challenge),
    Held,
    /// It isn't their turn: someone was put before them.
    Waiting,
    /// The session has not given the access code.
    AccessCode {
        /// Set while no code can be tried.
        locked_until: Option<OffsetDateTime>,
    },
    /// The session is the host's of a guest (D-0256). They see nothing of the
    /// envelope either.
    Host(InPerson, HostStep),
    /// The guest has the device, and has not said who they are.
    Guest(InPerson),
    /// Past all that. The further steps follow from it.
    Envelope(Box<Fresh>),
}

/// Who meets at the device.
#[derive(Clone, PartialEq, Eq)]
pub struct InPerson {
    pub host: String,
    pub guest: String,
    pub guest_email: Option<String>,
}

impl InPerson {
    pub fn of(row: &RecipientRow) -> Option<InPerson> {
        Some(InPerson {
            host: row.host.as_ref()?.name.clone(),
            guest: row.name.clone(),
            guest_email: Some(row.email.clone()).filter(|email| !email.is_empty()),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostStep {
    /// It isn't the guest's turn.
    Waiting,
    /// They can hand the device over.
    Present,
    /// Nothing is left to sign for the guest, who got as far as this.
    Over(RecipientStatus),
}

fn validate_steps(
    policy: Option<&WorkflowRow>,
    steps: &[StepRow],
    rows: &[RecipientRow],
) -> Result<(), ApiError> {
    let mut waiting = None;
    for step in steps {
        if !rows
            .iter()
            .any(|r| r.kind.can_act() && r.routing_order == step.routing_order)
        {
            return Err(ApiError::internal("workflow", &"missing acting order"));
        }
        if let Some(id) = step.skipped_recipient()
            && !rows.iter().any(|r| {
                r.recipient_id == id && r.kind.can_act() && r.routing_order == step.routing_order
            })
        {
            return Err(ApiError::internal("workflow", &"missing skipped slot"));
        }
        if step.status == GateState::Waiting && waiting.replace(&step.step_id).is_some() {
            return Err(ApiError::internal("workflow", &"multiple waiting orders"));
        }
    }
    if let Some(w) = policy
        && matches!(
            w.phase.as_str(),
            "waiting" | "routing" | "delivered" | "sealing" | "draft"
        )
        && (waiting != w.current_step_id.as_ref() || (waiting.is_some() != (w.phase == "waiting")))
    {
        return Err(ApiError::internal(
            "workflow",
            &"inconsistent waiting order",
        ));
    }
    Ok(())
}

pub(crate) fn route_plan(
    policy: Option<&WorkflowRow>,
    steps: &[StepRow],
    rows: &[RecipientRow],
) -> RoutePlan {
    let mut plan = RoutePlan::default();
    if policy.is_some_and(crate::workflow::held) {
        plan.phase = RoutePhase::Held;
    }
    for step in steps {
        let order = step.routing_order;
        plan.gates.insert(order, step.status);
        if let Some(id) = step.skipped_recipient() {
            plan.skipped.insert(id);
        }
        match step.status {
            GateState::Waiting => plan.phase = RoutePhase::Waiting(order),
            GateState::Skipped => plan.skipped.extend(
                rows.iter()
                    .filter(|r| r.kind.can_act() && r.routing_order == order)
                    .map(|r| r.recipient_id),
            ),
            _ => {}
        }
    }
    plan
}

impl Fresh {
    pub(crate) fn sender_action(
        &self,
        action: &signxline_core::envelope::Action,
        now: OffsetDateTime,
    ) -> Result<Transition, signxline_core::envelope::TransitionError> {
        use signxline_core::envelope::{apply, apply_after_failure};
        if self.failed() {
            apply_after_failure(&self.state(), action, now)
        } else {
            apply(&self.state(), action, now)
        }
    }

    pub(crate) fn failed(&self) -> bool {
        self.workflow
            .as_ref()
            .is_some_and(|p| p.failure_code.is_some())
    }

    /// The account's settings, read in the transaction of the write.
    pub(crate) fn rules(&self) -> Result<&Rules, ApiError> {
        let missing = || ApiError::internal("write", &"the account's settings were not read");
        self.rules.as_ref().ok_or_else(missing)
    }

    /// The account's custom fields, read with [`Fresh::rules`].
    pub(crate) fn account_fields(&self) -> Result<&AccountFields, ApiError> {
        let missing = || ApiError::internal("write", &"the account's fields were not read");
        self.account_fields.as_ref().ok_or_else(missing)
    }

    /// For a write that rests on what `first`, the rules of an earlier read,
    /// allowed: with others now it loses, as when the envelope has changed.
    pub(crate) fn check_rules(&self, first: &Rules) -> Result<(), ApiError> {
        if self.rules()? == first {
            Ok(())
        } else {
            Err(ApiError::EnvelopeInvalidStatus)
        }
    }

    pub fn policy(&self) -> Result<Option<signxline_store::WorkflowRow>, ApiError> {
        if let Some(row) = &self.workflow {
            if row.account_id != self.envelope.account_id || row.envelope_id != self.envelope.id {
                return Err(ApiError::internal("workflow", &"wrong envelope"));
            }
            row.validate().map_err(store_error)?;
        }
        Ok(self.workflow.clone())
    }

    /// [`Fresh::read`] in a transaction of its own, which ends before this
    /// returns.
    ///
    /// [`Fresh::load_for_signer`] is the one for a signer.
    /// It only reads, so it takes no write lock (#118).
    pub async fn load(target: &Target<'_>) -> Result<Fresh, ApiError> {
        let mut tx = target.state.store.begin_read().await.map_err(store_error)?;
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
        let tx = target.state.store.begin().await.map_err(store_error)?;
        let mut tx = crate::timers::enter(tx, target.state, &grant.at).await?;
        if grant.member.is_some() && grant.hold.is_none() {
            let session = tx
                .challenge_session(grant, target.state.session_idle, target.now)
                .await
                .map_err(store_error)?
                .ok_or(WriteError::SessionOver)?;
            let view = if session.access_ok {
                SignerView::Held
            } else {
                SignerView::AccessCode {
                    locked_until: tx
                        .code_locked_until(&grant.at, target.now)
                        .await
                        .map_err(store_error)?,
                }
            };
            tx.commit().await.map_err(store_error)?;
            return Ok(view);
        }
        if check_host(&mut *tx, target, grant).await? {
            let fresh = Fresh::read_held(&mut *tx, target).await?;
            let row = signer_row(&fresh, grant)?;
            let open = matches!(
                fresh.envelope.status,
                EnvelopeStatus::Sent | EnvelopeStatus::Delivered
            );
            let step = match row.status {
                RecipientStatus::Created if open => HostStep::Waiting,
                RecipientStatus::Sent | RecipientStatus::Delivered if open => HostStep::Present,
                status => HostStep::Over(status),
            };
            let people = in_person(row)?;
            tx.commit().await.map_err(store_error)?;
            return Ok(SignerView::Host(people, step));
        }
        let view = match Fresh::read_for_signer(&mut *tx, target, grant).await {
            Ok(fresh) => SignerView::Envelope(Box::new(fresh)),
            Err(WriteError::Barred(Barred::Waiting)) => SignerView::Waiting,
            Err(WriteError::Barred(Barred::AccessCode)) => SignerView::AccessCode {
                locked_until: tx
                    .code_locked_until(&grant.at, target.now)
                    .await
                    .map_err(store_error)?,
            },
            Err(WriteError::Barred(Barred::Phone)) => {
                let r = crate::entry::recipient(&mut *tx, &grant.at).await?;
                SignerView::Phone(
                    crate::entry::phone::challenge(
                        &mut *tx,
                        target.state,
                        grant,
                        r.check.as_ref().ok_or(ApiError::Internal)?,
                    )
                    .await?,
                )
            }
            Err(WriteError::Barred(Barred::Guest)) => {
                let fresh = Fresh::read_held(&mut *tx, target).await?;
                SignerView::Guest(in_person(signer_row(&fresh, grant)?)?)
            }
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
        let signer = signer_row(&fresh, grant)?;
        if signer.status == RecipientStatus::Created {
            return Err(WriteError::Barred(Barred::Waiting));
        }
        if signer.access_code_hash.is_some() && !session.access_ok {
            return Err(WriteError::Barred(Barred::AccessCode));
        }
        if signer.check.is_some() && session.phone_proved_at.is_none() {
            return Err(WriteError::Barred(Barred::Phone));
        }
        if signer
            .host
            .as_ref()
            .is_some_and(|h| h.confirmed_at.is_none())
        {
            return Err(WriteError::Barred(Barred::Guest));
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
        let mut fresh = Fresh::read_held(&mut *tx, target).await?;
        // The rest does nothing that the settings are about.
        if target.is_caller() || target.writer.bulk || target.writer.job.is_some() {
            let account = target.account().id;
            let (rules, fields) = rules_and_fields(tx, target.state, account).await?;
            fresh.rules = Some(rules);
            fresh.account_fields = Some(fields);
        }
        Ok(fresh)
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
        for _ in 0..ATTEMPTS {
            let (envelope, marker) = tx
                .versioned_envelope(account, target.envelope_id, &viewer, target.kind)
                .await
                .map_err(store_error)?
                .ok_or_else(|| target.missing())?;
            let recipients = tx
                .recipients(account, &viewer, target.envelope_id, target.kind)
                .await
                .map_err(store_error)?;
            let documents = tx
                .documents(account, &viewer, target.envelope_id, target.kind)
                .await
                .map_err(store_error)?;
            let custom_fields = tx
                .custom_fields(account, &viewer, target.envelope_id, target.kind)
                .await
                .map_err(store_error)?;
            // Every envelope row holds its preparation state, but under READ
            // COMMITTED a purge may commit after the envelope was read: then
            // it is gone, as one the caller may not see is.
            let prep = tx
                .envelope_prep(account, &viewer, target.envelope_id, target.kind)
                .await
                .map_err(store_error)?
                .ok_or_else(|| target.missing())?;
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
            let access = if marker != 0 {
                tx.read_access(account, target.envelope_id)
                    .await
                    .map_err(store_error)?
            } else {
                Vec::new()
            };
            let steps = if marker == 0 {
                Vec::new()
            } else {
                tx.load_steps(account, target.envelope_id)
                    .await
                    .map_err(store_error)?
            };
            // A template has no workflow (Plan 2.1 spec §3.2), and the
            // store reads workflows of envelopes only.
            let workflow = if target.kind == signxline_store::EnvelopeKind::Template {
                if marker != 0 {
                    return Err(ApiError::internal("read", &"a template with a workflow"));
                }
                None
            } else {
                match tx
                    .workflow_at(account, target.envelope_id, Some(marker))
                    .await
                {
                    Err(signxline_store::StoreError::Conflict(_)) => continue,
                    result => result.map_err(store_error)?,
                }
            };
            if target.writer.signer.is_some()
                && workflow.as_ref().is_some_and(|p| p.failure_code.is_some())
            {
                return Err(ApiError::EnvelopeInvalidStatus);
            }
            let allowed = target
                .writer
                .signer
                .filter(|_| workflow.as_ref().is_some_and(|w| w.visibility_enabled))
                .map(|g| {
                    access
                        .iter()
                        .filter(|p| p.recipient_guid == g.at.guid && p.allowed)
                        .map(|p| p.document_id)
                        .collect::<std::collections::HashSet<_>>()
                });
            let visible = |id| allowed.as_ref().is_none_or(|ids| ids.contains(&id));
            let mut working_hashes = BTreeMap::new();
            if target.writer.signer.is_some() {
                for doc in tx
                    .document_preps(account, &viewer, target.envelope_id, target.kind)
                    .await
                    .map_err(store_error)?
                {
                    if visible(doc.document_id)
                        && let Some(id) = doc.working_blob_id
                    {
                        let meta = tx
                            .get_blob_meta(account, id)
                            .await
                            .map_err(store_error)?
                            .ok_or_else(|| {
                                ApiError::internal("signing", &"missing working copy")
                            })?;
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
                    .tabs(
                        account,
                        &viewer,
                        target.envelope_id,
                        target.kind,
                        &Default::default(),
                    )
                    .await
                    .map_err(store_error)?;
                for doc in documents.iter().filter(|d| visible(d.document_id)) {
                    let pages = tx
                        .pages(
                            account,
                            &viewer,
                            target.envelope_id,
                            doc.document_id,
                            target.kind,
                        )
                        .await
                        .map_err(store_error)?;
                    areas.extend(crate::complete::areas(&all, &pages));
                }
                areas.retain(|id, _| tabs.iter().any(|t| t.tab_id.0 == *id));
                for saved in &laid {
                    areas.insert(saved.tab.0, saved.area);
                }
            }

            if target.writer.signer.is_some() {
                match tx
                    .workflow_at(account, target.envelope_id, Some(marker))
                    .await
                {
                    Err(signxline_store::StoreError::Conflict(_)) => continue,
                    result => {
                        result.map_err(store_error)?;
                    }
                }
            }
            validate_steps(workflow.as_ref(), &steps, &recipients)?;
            let template = if target.kind == signxline_store::EnvelopeKind::Template {
                Some(
                    tx.template_row(account, &viewer, target.envelope_id, target.kind)
                        .await
                        .map_err(store_error)?
                        .ok_or_else(|| target.missing())?,
                )
            } else {
                None
            };
            return Ok(Fresh {
                template,
                steps,
                workflow,
                access,
                areas,
                signing_date,
                laid,
                working_hashes,
                envelope,
                recipients,
                documents,
                custom_fields,
                prep,
                rules: None,
                account_fields: None,
                session: None,
                tabs,
                signing_values,
                adopted,
            });
        }
        Err(ApiError::EnvelopeInvalidStatus)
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
            kind: row.kind,
            route_plan: route_plan(self.workflow.as_ref(), &self.steps, &self.recipients),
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
                    role_name: r.role_name.clone(),
                    template_required: r.template_required,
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
            .tabs(
                account,
                &viewer,
                envelope_id,
                target.kind,
                &TabFilter::default(),
            )
            .await
            .map_err(store_error)?;
        let sources = tx
            .anchor_sources(account, &viewer, envelope_id, target.kind)
            .await
            .map_err(store_error)?;
        let mut pages = BTreeMap::new();
        for doc in &fresh.documents {
            let rows = tx
                .pages(account, &viewer, envelope_id, doc.document_id, target.kind)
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
    /// adds it. `meta` is the new blob's, whose object is there already, or
    /// `None` when its row is too.
    /// `flags`, when given, become the document's preparation state; `None`
    /// keeps the stored ones (a new document's are the defaults).
    Put {
        row: DocumentRow,
        meta: Option<Box<BlobMeta>>,
        /// The blob of the row's source (an HTML source as sent), whose
        /// object is there already.
        source: Option<Box<BlobMeta>>,
        flags: Option<DocumentFlags>,
    },
    /// Gives a document another place in the order.
    Order { document_id: u32, order: u32 },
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
    pub(crate) definition: Option<crate::workflow::Edit>,
    pub(crate) notice: Option<crate::notices::EffectiveNotification>,
    pub(crate) access: Option<Vec<crate::visibility::AccessPair>>,
    /// The effects in order, each with the envelope's status after it.
    pub events: Vec<(Effect, EnvelopeStatus)>,
    /// Whether [`take`](Self::take) made it of several transitions. Their
    /// Connect events are then those of the whole (`net_events`).
    several: bool,
    /// The new state. The status, routing order and times of every
    /// recipient's row come from here, an added one's too.
    pub state: EnvelopeState,
    /// The new brand and its lock, when one of them changes.
    pub(crate) brand: Option<(signxline_store::BrandId, bool)>,
    /// The new subject, when it changes. The core does not know it.
    pub(crate) email_subject: Option<String>,
    /// The new blurb, when it changes.
    pub(crate) email_blurb: Option<String>,
    /// Sets the envelope's `transformPdfFields`; `false` leaves it.
    pub(crate) transform_pdf_fields: bool,
    /// The new `envelopeIdStamping`, when it changes (spec §4).
    pub(crate) envelope_id_stamping: Option<bool>,
    /// The new name and description of a template, when they change
    /// (Plan 2.1 spec §4). Every written change of a template moves its
    /// `lastModified`, with or without this.
    pub(crate) template: Option<TemplateEdit>,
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
    /// Whether the sender ends the hold the envelope is in.
    pub(crate) resume: bool,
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
    /// Fixed tabs that get another holder, only on a draft from the console.
    /// Written before a recipient goes, who would take theirs along.
    pub(crate) moved: Vec<(TabId, u32)>,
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
            && self.moved.is_empty()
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
            access: None,
            definition: None,
            events: effects.into_iter().map(|e| (e, status)).collect(),
            several: false,
            state,
            brand: None,
            email_subject: None,
            email_blurb: None,
            transform_pdf_fields: false,
            envelope_id_stamping: None,
            template: None,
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
            notice: None,
            resend: false,
            resume: false,
            value,
        }
    }

    /// The same change with another value.
    pub fn with<U>(self, value: U) -> Change<U> {
        Change {
            notice: self.notice,
            access: self.access,
            definition: self.definition,
            events: self.events,
            several: self.several,
            state: self.state,
            brand: self.brand,
            email_subject: self.email_subject,
            email_blurb: self.email_blurb,
            transform_pdf_fields: self.transform_pdf_fields,
            envelope_id_stamping: self.envelope_id_stamping,
            template: self.template,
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
            resume: self.resume,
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
        mine.moved.extend(edits.moved);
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
        let details = write.job_details();
        self.events.push((
            audit_effect(crate::prepare::PREPARE_ACTION, details),
            self.state.status,
        ));
        self.preparation = Some(write);
    }

    fn matches_transition(&self, replay: Option<Transition>) -> bool {
        replay.is_some_and(|next| {
            let expected = Change::new(next, ());
            self.state == expected.state && self.events == expected.events
        })
    }

    fn replay_preparation(&self, old: &EnvelopeState) -> bool {
        if self.signing.is_some()
            || self.state != *old
            || old.status != EnvelopeStatus::Created
            || old.folder == Folder::RecycleBin
        {
            return false;
        }
        let details = match (&self.preparation, &self.store_error) {
            (Some(write), None) if !write.is_empty() => write.job_details(),
            (None, Some((code, id))) => BTreeMap::from([
                ("error_code".into(), code.clone()),
                ("document_id".into(), id.to_string()),
            ]),
            _ => return false,
        };
        self.events
            == [(
                audit_effect(crate::prepare::PREPARE_ACTION, details),
                old.status,
            )]
    }

    /// Replay the permitted actions against this snapshot. A closure can
    /// supply both a state and arbitrary events, so check both before CAS.
    fn authorized(&self, target: &Target<'_>, fresh: &Fresh) -> bool {
        use signxline_core::envelope::Action;
        if target.is_caller() {
            return self.signing.is_none();
        }
        if self.notice.is_some()
            || self.access.is_some()
            || self.definition.is_some()
            || self.brand.is_some()
            || self.email_subject.is_some()
            || self.email_blurb.is_some()
            || self.transform_pdf_fields
            || self.envelope_id_stamping.is_some()
            || self.template.is_some()
            || !self.recipients_added.is_empty()
            || !self.recipients_changed.is_empty()
            || !self.recipients_removed.is_empty()
            || !self.documents.is_empty()
            || !self.custom_fields.is_empty()
            || !self.tabs.is_empty()
            || !self.pages.is_empty()
            || !self.tab_edits.is_empty()
            || self.resend
            || self.resume
        {
            return false;
        }
        let old = fresh.state();
        let Some(grant) = target.writer.signer else {
            let Some(job) = &target.writer.job else {
                return false;
            };
            if (job.id, job.version) != (fresh.envelope.id, fresh.envelope.version)
                || target.writer.viewer.owner != fresh.envelope.sender_user_id
            {
                return false;
            }
            return self.replay_preparation(&old);
        };
        if self.events.is_empty() {
            return self.state == old && self.signing.is_none();
        }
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
                            template_required: None,
                            disclosure: r.disclosure.clone(),
                            ..row.clone()
                        })
                    && self.state == old
                    && self.events == [(expected, old.status)];
            }
            let allowed = RecipientRow {
                template_required: None,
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
            self.matches_transition(replay_transition(
                fresh,
                action,
                self.signing.as_ref().and_then(|s| s.values.as_ref()),
                target.now,
            ))
        })
    }

    /// Whether a document's content changes, or one goes.
    fn changes_documents(&self) -> bool {
        self.documents
            .iter()
            .any(|w| matches!(w, DocumentWrite::Put { .. } | DocumentWrite::Delete(_)))
    }

    /// Whether anything of the envelope's documents, custom fields, tabs or
    /// preparation is written.
    pub(crate) fn writes_items(&self) -> bool {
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
        if let Some((id, lock)) = self.brand {
            row.brand = Some(id);
            row.brand_locked = lock;
        }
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

/// What a change of a template sets of its own row (Plan 2.1 spec §4).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TemplateEdit {
    pub(crate) name: Option<String>,
    pub(crate) description: Option<String>,
}

/// Writes the template row of a written change of a template: who changed
/// it and when (its `lastModified`), and the name and description the change
/// sets. A template without its row is a fault: both are written together.
async fn write_template_row(
    tx: &mut (dyn signxline_store::Tx + Send),
    target: &Target<'_>,
    viewer: &signxline_store::Viewer,
    mut row: signxline_store::TemplateRow,
    edit: Option<&TemplateEdit>,
) -> Result<(), WriteError> {
    let account = target.writer.account.id;
    let kind = signxline_store::EnvelopeKind::Template;
    let envelope_id = row.envelope_id;
    if let Some(edit) = edit {
        if let Some(name) = &edit.name {
            row.name.clone_from(name);
        }
        if let Some(description) = &edit.description {
            row.description.clone_from(description);
        }
    }
    row.changed_by = viewer.actor;
    row.changed_at = target.now;
    let written = tx
        .update_template_row(account, viewer, envelope_id, kind, &row)
        .await
        .map_err(store_error)?;
    done(written, "the template row was not written")?;
    Ok(())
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
    // On the heap, as every write goes through it: in a debug build it takes much
    // of a thread's stack.
    match retry {
        Retry::Never { version } => Box::pin(attempt(target, Some(version), read_held, &f)).await,
        Retry::Fresh => {
            for run in 0..ATTEMPTS {
                if run > 0 {
                    tokio::time::sleep(RETRY_WAIT * run).await;
                }
                match Box::pin(attempt(target, None, read_held, &f)).await {
                    Err(WriteError::Lost) => {}
                    done => return done,
                }
            }
            Err(ApiError::EnvelopeInvalidStatus.into())
        }
    }
}

fn replay_transition(
    fresh: &Fresh,
    action: &signxline_core::envelope::Action,
    answers: Option<&BTreeMap<Uuid, fields::Value>>,
    now: OffsetDateTime,
) -> Option<Transition> {
    if let Some(values) = answers {
        signed_tabs::filled(&fresh.tabs, values).ok()?;
    }
    signxline_core::envelope::apply(&fresh.state(), action, now).ok()
}

#[derive(PartialEq, Eq)]
pub(crate) enum TrialMode {
    Required,
    Retained,
}

impl<T> Change<T> {
    fn trial_mode(&self, before: EnvelopeStatus) -> TrialMode {
        if self.state.status.is_open()
            && (before == EnvelopeStatus::Created
                || self.writes_items()
                || !self.recipients_changed.is_empty()
                || !self.recipients_added.is_empty()
                || !self.recipients_removed.is_empty()
                || self.email_subject.is_some())
        {
            TrialMode::Required
        } else {
            TrialMode::Retained
        }
    }
}

enum Pass<T> {
    Done(T),
    Replay(u64, Box<crate::complete::TrialBudget>),
    /// The send ran out of time for its completion trial: it is written
    /// again at this version, held until the trial's job ends (#83).
    Hold(u64),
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

/// A trial rolls back its write. Replay at the same version.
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
    let mut run = 0;
    let mut hold = false;
    loop {
        match write_once(target, version, read_held, f, budget.take(), hold).await? {
            Pass::Done(value) => return Ok(value),
            Pass::Replay(base, prep) => {
                run += 1;
                version = Some(base);
                budget = Some((prep, run));
            }
            Pass::Hold(base) if !hold => {
                version = Some(base);
                hold = true;
            }
            Pass::Hold(_) => return Err(ApiError::Internal.into()),
        }
    }
}

async fn check_contacts(
    tx: &mut dyn Tx,
    state: &ApiState,
    fresh: &Fresh,
    envelope: &EnvelopeRow,
    recipients: &mut RecipientWrites,
    removed: &[u32],
    slot: Option<u32>,
) -> Result<(), ApiError> {
    let sending_now = fresh.envelope.status == EnvelopeStatus::Created && envelope.status.is_open();
    let updated: BTreeSet<_> = recipients.updated.iter().map(|r| r.recipient_id).collect();
    let unchanged = fresh
        .recipients
        .iter()
        .filter(|old| !removed.contains(&old.recipient_id) && !updated.contains(&old.recipient_id));
    let all = unchanged
        .clone()
        .chain(&recipients.updated)
        .chain(&recipients.inserted);
    if sending_now || !recipients.updated.is_empty() || !recipients.inserted.is_empty() {
        crate::phone::validate(
            all.clone(),
            if sending_now { &[] } else { &fresh.recipients },
            slot,
            crate::account_settings::phones(tx, state, envelope.account_id).await?,
        )?;
    }
    if !fresh
        .recipients
        .iter()
        .chain(&recipients.inserted)
        .chain(&recipients.updated)
        .any(|r| r.group.is_some())
    {
        return Ok(());
    }
    crate::signing_groups::unique(all)?;
    if sending_now {
        for id in unchanged.filter_map(RecipientRow::group_id) {
            crate::signing_groups::lookup(tx, state, envelope.account_id, id, true)
                .await?
                .map_err(crate::signing_groups::bad_group)?;
        }
    }
    for row in recipients
        .updated
        .iter_mut()
        .chain(&mut recipients.inserted)
    {
        let old = fresh
            .recipients
            .iter()
            .find(|r| r.recipient_id == row.recipient_id);
        let switched = old.and_then(RecipientRow::group_id) != row.group_id();
        if switched && old.is_some_and(|r| r.completed_at.is_some() || r.declined_at.is_some()) {
            return Err(ApiError::RecipientUpdateFailed);
        }
        if row.group.is_some()
            && (!row.email.is_empty()
                || row.client_user_id.is_some()
                || row.host.is_some()
                || slot == Some(row.recipient_id))
        {
            return Err(crate::signing_groups::bad_group(
                "Incompatible recipient fields.",
            ));
        }
        if sending_now || switched {
            crate::signing_groups::resolve(
                tx,
                state,
                envelope.account_id,
                row,
                envelope.status.is_open(),
            )
            .await?;
        }
    }
    Ok(())
}

async fn send_refusal(
    tx: &mut dyn Tx,
    state: &ApiState,
    lock: &signxline_store::RightsLock,
    sender: UserId,
    rows: &[RecipientRow],
) -> Result<Option<&'static str>, ApiError> {
    if rows.iter().any(RecipientRow::has_phone) {
        let phones = crate::account_settings::phones(tx, state, lock.account()).await?;
        let mut numbers = rows.iter().filter_map(RecipientRow::messaged);
        if let Some(phone) = numbers.find(|p| !phones.allows(p)) {
            return Ok(Some(if phone.whatsapp() {
                "WhatsApp delivery is unavailable."
            } else {
                "SMS delivery is unavailable."
            }));
        }
        if !phones.check && rows.iter().any(|r| r.check.is_some()) {
            return Ok(Some("Phone authentication is unavailable."));
        }
    }
    for id in rows.iter().filter_map(RecipientRow::group_id) {
        if let Err(reason) =
            crate::signing_groups::lookup(tx, state, lock.account(), id, true).await?
        {
            return Ok(Some(reason));
        }
    }
    Ok(
        match tx
            .rights_of(lock, sender, sender)
            .await
            .map_err(store_error)?
        {
            None => Some("sender_inactive"),
            Some(h) if !h.rights.has(signxline_core::rights::Right::Send) => {
                Some("sender_lacks_send")
            }
            Some(_) => None,
        },
    )
}

/// What the answers made of the conditional signer.
struct Decision {
    step_id: String,
    slot: u32,
    /// None: no condition held, and the signer is skipped.
    chosen: Option<(signxline_core::conditions::OptionKey, String, String)>,
}

impl Decision {
    /// The slot's row with the chosen person in it.
    fn signer(&self, fresh: &Fresh) -> Option<RecipientRow> {
        let (_, name, email) = self.chosen.as_ref()?;
        let row = fresh
            .recipients
            .iter()
            .find(|r| r.recipient_id == self.slot)?;
        Some(RecipientRow {
            template_required: None,
            name: name.clone(),
            email: email.clone(),
            ..row.clone()
        })
    }

    fn step<'a>(&self, steps: &'a mut [StepRow]) -> Option<&'a mut StepRow> {
        steps.iter_mut().find(|s| s.step_id == self.step_id)
    }

    fn record(&self, steps: &mut [StepRow]) -> Result<(), ApiError> {
        let step = self.step(steps).ok_or(ApiError::Internal)?;
        if let Some((key, _, _)) = &self.chosen {
            step.selected_rule_order = Some(key.rule_order);
            step.selected_label = Some(key.label.clone());
        }
        Ok(())
    }

    fn audit(&self, status: EnvelopeStatus) -> (Effect, EnvelopeStatus) {
        let mut details = BTreeMap::from([
            ("step_id".to_owned(), self.step_id.clone()),
            ("recipient_id".to_owned(), self.slot.to_string()),
        ]);
        let result = match &self.chosen {
            Some((key, _, _)) => {
                details.insert("rule_order".into(), key.rule_order.to_string());
                "chosen"
            }
            None => "no_match",
        };
        details.insert("result".into(), result.into());
        (audit_effect("workflow_decision", details), status)
    }
}

/// Decides who the conditional signer is once `change` reaches their routing
/// order, from the answers of everyone who has finished, this change's own
/// included. It puts what follows into the change's state: they are next, or a
/// delay runs, or nobody matched and they are skipped.
async fn decide<T>(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    fresh: &Fresh,
    change: &mut Change<T>,
) -> Result<Option<Decision>, ApiError> {
    use crate::workflow::conditions::Answers;
    let RoutePhase::Waiting(order) = change.state.route_plan.phase else {
        return Ok(None);
    };
    let reached = crate::workflow::conditional(&fresh.steps)?
        .filter(|(s, _)| s.routing_order == order && s.status == GateState::Pending);
    let Some((step, routing)) = reached else {
        return Ok(None);
    };
    let rules = routing.bound().ok_or(ApiError::Internal)?;
    let (account, viewer) = (target.account().id, target.viewer());
    let mut tabs = tx
        .tabs(
            account,
            &viewer,
            target.envelope_id,
            target.kind,
            &TabFilter::default(),
        )
        .await
        .map_err(store_error)?;
    if let Some(values) = change.signing.as_ref().and_then(|s| s.values.as_ref()) {
        for new in signed_tabs::filled(&fresh.tabs, values)? {
            if let Some(tab) = tabs.iter_mut().find(|t| t.tab_id == new.tab_id) {
                *tab = new;
            }
        }
    }
    let answers = Answers::of(&tabs, |id| {
        let mut people = change.state.recipients.iter();
        people.any(|r| r.recipient_id == id && r.status_times.completed.is_some())
    });
    let key = signxline_core::conditions::choose(|f| answers.get(f), rules);
    let chosen = match key {
        Some(key) => {
            let (key, who) = routing
                .choices()
                .find(|(k, _)| *k == key)
                .ok_or(ApiError::Internal)?;
            Some((key, who.name.clone(), who.email.clone()))
        }
        None => None,
    };
    let state = &mut change.state;
    if chosen.is_none() {
        state.route_plan.skipped.insert(routing.slot);
    }
    let alone = !state.recipients.iter().any(|r| {
        r.kind.can_act()
            && r.routing_order == order
            && !state.route_plan.skipped.contains(&r.recipient_id)
    });

    if alone {
        signxline_core::workflow::enter_order(state, target.now);
    } else if step.rule.get("delay").is_none() {
        signxline_core::workflow::release_order(state, order, target.now)
            .map_err(|_| ApiError::Internal)?;
    }
    change.several = true;
    Ok(Some(Decision {
        step_id: step.step_id.clone(),
        slot: routing.slot,
        chosen,
    }))
}

async fn write_once<T, F>(
    target: &Target<'_>,
    version: Option<u64>,
    read_held: bool,
    f: &F,
    budget: Option<(Box<crate::complete::TrialBudget>, u32)>,
    hold: bool,
) -> Result<Pass<T>, WriteError>
where
    T: Send,
    F: Fn(&Fresh, &Held) -> Result<Change<T>, ApiError> + Send + Sync,
{
    let account = target.account().id;
    let viewer = target.viewer();
    let envelope_id = target.envelope_id;

    let mut tx = target.state.store.begin().await.map_err(store_error)?;
    let mut authority = match target.writer.check {
        Some(check) if !target.writer.bulk => Some(
            check
                .hold(&mut *tx, account, viewer, Some(&*target.state.oauth.clock))
                .await?,
        ),
        _ => None,
    };
    if let Some(guard) = &target.writer.guard {
        guard.first(&mut *tx, target).await?;
    }
    if let Some(grant) = &target.writer.signer {
        tx = crate::timers::require_live(tx, target.state, &grant.at).await?;
    }
    // Settlement and dispatch take the copy lock before the child lock.
    let bulk_batch = if target.writer.bulk {
        let (batch, _, lock) = crate::bulk::claim_copy(&mut *tx, envelope_id)
            .await?
            .ok_or(ApiError::EnvelopeInvalidStatus)?;
        if batch.owner.account != account || batch.owner.user != viewer.actor {
            return Err(ApiError::EnvelopeInvalidStatus.into());
        }
        authority = Some(crate::bulk::copy_authority(&mut *tx, &lock, batch.owner).await?);
        Some(batch)
    } else {
        None
    };
    if viewer.actor != viewer.owner
        && !tx
            .lock_envelope(account, &viewer, envelope_id, target.kind)
            .await
            .map_err(store_error)?
    {
        return Err(ApiError::EnvelopeDoesNotExist.into());
    }
    let mut fresh = match &target.writer.signer {
        Some(grant) => Fresh::read_for_signer(&mut *tx, target, grant).await?,
        None => Fresh::read(&mut *tx, target).await?,
    };
    // The draft's send waits for its completion trial in a job: the
    // request's change is made on a state whose route is held, as for a
    // scheduled send (#83, spec §3.1). The policy gets the hold below.
    let unheld = fresh.workflow.clone();
    if hold {
        if fresh.envelope.sent_at.is_some() {
            return Err(WriteError::Lost);
        }
        let p = fresh
            .workflow
            .get_or_insert_with(|| crate::notices::new_policy(target));
        p.trial_since = Some(millis(target.now));
    }
    if fresh.envelope.status == EnvelopeStatus::Created || target.writer.guard.is_some() {
        if !tx
            .lock_envelope(account, &viewer, envelope_id, target.kind)
            .await
            .map_err(store_error)?
        {
            return Err(WriteError::Lost);
        }
        if bulk_batch.is_none()
            && tx
                .bulk_frozen(account, envelope_id)
                .await
                .map_err(store_error)?
        {
            return Err(ApiError::EnvelopeInvalidStatus.into());
        }
    }
    if target.writer.signer.is_none()
        && fresh
            .workflow
            .as_ref()
            .is_some_and(|p| p.expires_at.is_some())
    {
        if !tx
            .lock_envelope(account, &viewer, envelope_id, target.kind)
            .await
            .map_err(store_error)?
        {
            return Err(WriteError::Lost);
        }
        if crate::timers::expire_if_due(&mut *tx, target.state, account, envelope_id).await?
            == crate::timers::Gate::Expired
        {
            // A review or refused confirmation must leave expiry to the timer.
            if target.writer.guard.is_none() {
                tx.commit().await.map_err(store_error)?;
            }
            return Err(ApiError::EnvelopeInvalidStatus.into());
        }
    }
    if version.is_some_and(|v| v != fresh.envelope.version) {
        return Err(WriteError::Lost);
    }
    let held = if read_held {
        Held::read(&mut *tx, target, &fresh).await?
    } else {
        Held::default()
    };
    let mut change = f(&fresh, &held)?;
    fresh.workflow = unheld;
    if let Some((id, _)) = change.brand {
        // Only its lock may change, which chooses nothing.
        if fresh.envelope.brand == Some(id) {
            crate::brands::validate(&mut *tx, account, id).await?;
        } else {
            crate::brands::may_choose(&mut *tx, account, target.viewer().owner, id).await?;
        }
    }
    // The account disclosure or company may change without an envelope edit.
    if let Some(signing) = &change.signing
        && let Some(accepted) = &signing.recipient.disclosure
        && fresh
            .recipients
            .iter()
            .any(|r| r.recipient_id == signing.recipient.recipient_id && r.disclosure.is_none())
    {
        let lang = accepted["language"].as_str().ok_or(WriteError::Lost)?;
        let d = crate::disclosure::in_language(&mut *tx, account, lang).await?;
        let shown =
            crate::disclosure::effective(&mut *tx, target.account(), fresh.envelope.brand, d)
                .await?;
        if !shown.required || accepted["hash"] != shown.hash || accepted["company"] != shown.company
        {
            return Err(WriteError::Lost);
        }
    }
    if let Some(permission) = authority.as_ref().and_then(|h| h.permission) {
        use signxline_store::Permission;
        let needed = if target
            .writer
            .check
            .is_some_and(crate::access::Check::folder_move)
        {
            crate::folders::move_permission(&fresh.envelope, change.state.folder)
        } else if fresh.envelope.status == EnvelopeStatus::Created {
            Permission::Send
        } else {
            Permission::Edit
        };
        if permission < needed {
            return Err(ApiError::UserLacksPermissions.into());
        }
    }
    if let Some(guard) = &target.writer.guard {
        guard.seal().check(&fresh, &change)?;
    }
    if fresh.failed() {
        use signxline_core::envelope::Action;
        let action = if fresh.envelope.folder != change.state.folder {
            Action::Move(change.state.folder)
        } else if let Some(reason) = &change.state.voided_reason {
            Action::Void {
                reason: reason.clone(),
            }
        } else {
            return Err(ApiError::EnvelopeInvalidStatus.into());
        };
        if !target.is_caller()
            || !change.matches_transition(fresh.sender_action(&action, target.now).ok())
        {
            return Err(ApiError::EnvelopeInvalidStatus.into());
        }
    }
    if !change.authorized(target, &fresh) {
        return Err(ApiError::internal("write", &"change outside writer authority").into());
    }
    if target.is_caller() {
        crate::workflow::check_edit(&fresh, &change)?;
    }
    if change.resume
        && let Some(policy) = fresh.workflow.as_ref()
        && signxline_core::workflow::undispatched(&fresh.state())
    {
        let held = authority.as_ref().ok_or(ApiError::Internal)?;
        if let Some(reason) = send_refusal(
            &mut *tx,
            target.state,
            held.lock(),
            fresh.envelope.sender_user_id,
            &fresh.recipients,
        )
        .await?
        {
            cancel_send(&mut *tx, target, &fresh, policy.clone(), reason).await?;
            tx.commit_for(authority.ok_or(ApiError::Internal)?)
                .await
                .map_err(|e| WriteError::AtCommit(store_error(e)))?;
            return Ok(Pass::Done(change.value));
        }
    }
    // Somebody else may send the draft, but it goes out in its sender's name.
    if let Some(held) = &authority
        && fresh.envelope.status == EnvelopeStatus::Created
        && change.state.status.is_open()
        && send_refusal(
            &mut *tx,
            target.state,
            held.lock(),
            fresh.envelope.sender_user_id,
            &[],
        )
        .await?
        .is_some()
    {
        return Err(ApiError::UserLacksPermissions.into());
    }
    let trial = change.trial_mode(fresh.envelope.status);
    let decision = decide(&mut *tx, target, &fresh, &mut change).await?;
    let envelope = change.envelope(&fresh.envelope, target.now);
    let mut recipients = change.recipients(&fresh.recipients)?;
    let slot = crate::workflow::open_slot(&fresh.steps)?;
    check_contacts(
        &mut *tx,
        target.state,
        &fresh,
        &envelope,
        &mut recipients,
        &change.recipients_removed,
        slot,
    )
    .await?;
    if envelope.status != EnvelopeStatus::Created
        && recipients
            .inserted
            .iter()
            .chain(&recipients.updated)
            .any(|r| r.incomplete_role(slot))
    {
        return Err(ApiError::EnvelopeIsIncomplete.into());
    }
    if let Some(row) = decision.as_ref().and_then(|d| d.signer(&fresh)) {
        match recipients
            .updated
            .iter_mut()
            .find(|r| r.recipient_id == row.recipient_id)
        {
            Some(r) => (r.name, r.email) = (row.name, row.email),
            None => recipients.updated.push(row),
        }
    }
    // Spec §9.2: only a caller's change of a draft, one that stays a draft,
    // clears or enqueues anything (module documentation).
    let clearing = target.is_caller()
        && !change.events.is_empty()
        && envelope.status == EnvelopeStatus::Created;
    let documents_change = change.changes_documents();
    // A document's content changes only in such a write, so that no path
    // keeps the mark of a replaced document (fail closed).
    if documents_change && !clearing {
        return Err(ApiError::internal(
            "write",
            &"a document changes outside a caller's write of a draft",
        )
        .into());
    }
    if budget.is_some() && trial != TrialMode::Required {
        return Err(WriteError::Lost);
    }
    let prep = change.prep(&fresh.prep, clearing, clearing && documents_change);
    if change.events.is_empty() {
        if envelope != fresh.envelope
            || change.state.route_plan != fresh.state().route_plan
            || prep.is_some()
            || recipients != RecipientWrites::default()
            || !change.recipients_removed.is_empty()
            || change.writes_items()
            || change.signing.is_some()
            || change.template.is_some()
        {
            return Err(ApiError::internal("write", &"a change without an audit event").into());
        }
        tx.rollback().await.map_err(store_error)?;
        return Ok(Pass::Done(change.value));
    }
    // A replay writes the preparation state once, with the trial's budget,
    // and only beside the state the trial ran on (spec §4 of #73): a pass
    // that would not run a trial stores no trial's budget (fail closed).
    // `untried` is that row with the budget it read, for the check of the
    // trial and, if that fails, for the next trial.
    let (prep, untried) = match &budget {
        Some(_) if !(trial == TrialMode::Required && target.state.preparer.trial()) => {
            return Err(WriteError::Lost);
        }
        Some((tried, _)) => {
            let row = prep.unwrap_or_else(|| fresh.prep.clone());
            let written = with_budget(&row, tried.row()).ok_or(WriteError::Lost)?;
            (Some(written), Some(row))
        }
        None => (prep, None),
    };

    // The first pass of a trial always rolls back. Only a replay can commit.
    let trying = trial == TrialMode::Required && target.state.preparer.trial() && budget.is_none();
    if !trying && !crate::limits::dispatched(&fresh.state()) {
        crate::limits::reserve(&mut *tx, target, &change.state).await?;
    }

    let enforced = fresh
        .workflow
        .as_ref()
        .is_some_and(|w| w.visibility_enabled);
    let sending = fresh.envelope.sent_at.is_none() && envelope.sent_at.is_some();
    let mut policy = if enforced && sending {
        Some(
            crate::visibility::freeze(&mut *tx, target, &fresh, change.preparation.as_ref())
                .await?,
        )
    } else {
        None
    };
    if policy.is_none() {
        policy = fresh.policy()?;
        if let Some(p) = &mut policy {
            p.generation = p.generation.checked_add(1).ok_or(ApiError::Internal)?;
        }
    }
    let mut steps = fresh.steps.clone();
    if let Some(edit) = &change.definition {
        steps.clone_from(&edit.steps);
        let p = policy.get_or_insert_with(|| crate::notices::new_policy(target));
        edit.store(p);
    }
    if hold {
        policy.get_or_insert_with(|| crate::notices::new_policy(target));
    }
    // A send that is held has no deadline yet: its clocks start with the
    // dispatch.
    let held = change.state.route_plan.phase == RoutePhase::Held;
    let dispatched = !held && fresh.workflow.as_ref().is_some_and(crate::workflow::held);
    let sent = envelope.sent_at.is_some();
    let reset = sending || (sent && dispatched) || change.notice.is_some();
    if reset {
        let released = policy.as_ref().and_then(|p| p.released_at);
        let base = if !sent || held {
            None
        } else if sending || dispatched {
            Some(millis(target.now))
        } else {
            released.or(envelope.sent_at.map(millis))
        };
        let defaults = &fresh.rules()?.notification;
        let was_sent = fresh.envelope.sent_at.is_some();
        crate::notices::start_clocks(target, &mut policy, change.notice, defaults, was_sent, base)?;
    }
    let mut route_events = Vec::new();
    if let Some(p) = &mut policy {
        if sent && held && (sending || change.definition.is_some()) {
            crate::workflow::arm(p, target.now)?;
        }
        if hold {
            // Only a send falls back.
            if !sending {
                return Err(ApiError::Internal.into());
            }
            p.trial_since = Some(millis(target.now));
        }
        if !sent {
            crate::workflow::disarm(p);
        }
        if change.resume {
            p.manual_hold = false;
        }
        if let Some(d) = &decision {
            d.record(&mut steps)?;
        }
        route_events = advance_steps(&mut steps, &change.state, target.now)?;
        if let Some(d) = &decision {
            route_events.insert(0, d.audit(change.state.status));
        }
        set_phase(p, &steps, &change.state)?;
    }
    if steps.iter().any(|step| {
        !change
            .state
            .recipients
            .iter()
            .any(|r| r.kind.can_act() && r.routing_order == step.routing_order)
    }) {
        return Err(ApiError::EnvelopeInvalidStatus.into());
    }
    if change.state.route_plan != route_plan(policy.as_ref(), &steps, &fresh.recipients) {
        return Err(ApiError::EnvelopeInvalidStatus.into());
    }
    let won = tx
        .update_versioned(
            account,
            &viewer,
            &envelope,
            fresh.envelope.version,
            policy.as_ref(),
            target.writer.job.is_none().then_some(target.now),
        )
        .await
        .map_err(|err| match err {
            signxline_store::StoreError::Conflict(_) => WriteError::Lost,
            e => store_error(e).into(),
        })?;
    if !won {
        return Err(WriteError::Lost);
    }
    if let Some(row) = &fresh.template {
        write_template_row(
            &mut *tx,
            target,
            &viewer,
            row.clone(),
            change.template.as_ref(),
        )
        .await?;
    }
    if let Some(p) = &policy
        && p.expires_at.is_some()
        && (!envelope.status.is_open() || change.state.all_acted())
    {
        crate::timers::cancel_expiry(&mut *tx, p).await?;
    } else if reset && let Some(p) = &policy {
        crate::timers::set_expiry(&mut *tx, p, p.expires_at).await?;
    }
    if let Some(p) = &policy
        && (p.send_due.is_some()
            || fresh
                .workflow
                .as_ref()
                .is_some_and(|w| w.send_due.is_some()))
    {
        crate::timers::set_dispatch(&mut *tx, p).await?;
    }
    let before = crate::workflow::countdown(fresh.workflow.as_ref(), &fresh.steps);
    crate::timers::set_delay(&mut *tx, before, policy.as_ref(), &steps).await?;
    if steps != fresh.steps {
        let generation = policy.as_ref().ok_or(ApiError::Internal)?.generation;
        tx.save_steps(account, envelope_id, generation, &steps)
            .await
            .map_err(store_error)?;
    }
    save_prep(&mut *tx, target, prep.as_ref()).await?;
    let images = write_people(
        &mut *tx,
        target,
        &fresh,
        &change.recipients_removed,
        &recipients,
        policy.as_ref(),
        &envelope,
    )
    .await?;
    let mut discard = write_content(&mut *tx, target, &fresh, &change, clearing).await?;
    discard.extend(images);
    if let Some(preparation) = &change.preparation {
        discard
            .extend(write_preparation(&mut *tx, account, &viewer, envelope_id, preparation).await?);
    }
    if let Some(pairs) = &change.access {
        let policy = fresh
            .workflow
            .as_ref()
            .ok_or(ApiError::EnvelopeInvalidStatus)?;
        tx.replace_access(account, envelope_id, policy.generation + 1, pairs)
            .await
            .map_err(store_error)?;
    } else if enforced
        && (sending
            || (envelope.sent_at.is_none() && fresh.envelope.sent_at.is_some())
            || change.writes_items()
            || !change.recipients_added.is_empty()
            || !change.recipients_removed.is_empty()
            || !change.recipients_changed.is_empty())
    {
        crate::visibility::after_edit(&mut *tx, target, &fresh, envelope.sent_at.is_none()).await?;
    }
    if let Some(signing) = &change.signing {
        write_signing(&mut *tx, target, signing, &recipients.updated).await?;
    }
    if clearing {
        let stored = prep.as_ref().unwrap_or(&fresh.prep);
        enqueue_if_unprepared(
            &mut *tx,
            target.state,
            target.viewer(),
            &envelope,
            stored,
            true,
        )
        .await?;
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
    events.extend(route_events);
    if hold {
        let deferred = audit_effect(crate::complete::TRIAL_DEFERRED_ACTION, BTreeMap::new());
        events.push((deferred, change.state.status));
    }
    append_audit(&mut *tx, target, events).await?;
    if sending {
        let generation = policy.as_ref().map_or(0, |p| p.generation);
        crate::workflow::bind(&mut *tx, target, generation, &mut steps).await?;
    }
    if hold {
        let generation = policy.as_ref().ok_or(ApiError::Internal)?.generation;
        let batch = bulk_batch.as_ref().map(|b| b.id.to_string());
        crate::complete::enqueue_trial(&mut *tx, target, generation, batch)
            .await
            .map_err(store_error)?;
    }
    if trial == TrialMode::Required && target.state.preparer.trial() && !hold {
        let accepted = if let Some((prep, run)) = budget {
            let before = untried
                .as_ref()
                .ok_or(ApiError::Internal)?
                .completion_budget;
            let accepted = crate::complete::accept_trial(&mut *tx, target, &prep, before).await?;
            if !accepted && run == ATTEMPTS {
                return Err(ApiError::Busy.into());
            }
            accepted
        } else {
            false
        };
        if !accepted {
            // The next trial runs on the budget that was read, not on the
            // last trial's (rolled back with the trial's transaction).
            if let Some(row) = &untried {
                crate::complete::save_budget(&mut *tx, target, row).await?;
            }
            let prep = match crate::complete::trial(tx, target, change.deadline).await? {
                crate::complete::TrialEnd::Done(prep) => prep,
                crate::complete::TrialEnd::Out if sending => {
                    return Ok(Pass::Hold(fresh.envelope.version));
                }
                // An edit after the send has no deadline (spec §3.4).
                crate::complete::TrialEnd::Out => return Err(ApiError::Internal.into()),
            };
            return Ok(Pass::Replay(fresh.envelope.version, prep));
        }
    }
    if decision.is_some_and(|d| d.chosen.is_none()) {
        tell_sender(&mut *tx, target, mail::MailKind::NoMatch).await?;
    }
    let mails = commit_route(
        &mut *tx,
        target,
        Some(&fresh),
        &envelope,
        &change.state,
        change.resend,
        &connect_events,
    )
    .await?;
    if let Some(guard) = &target.writer.guard {
        let before = Before {
            fresh: &fresh,
            mails,
        };
        guard.last(&mut *tx, target, before).await?;
    }
    if reset && policy.as_ref().and_then(|p| p.expires_at).is_some() {
        crate::timers::expire_if_due(&mut *tx, target.state, account, envelope_id).await?;
    }
    // A copy whose trial waits in a job is settled by the job (spec §6).
    if let Some(batch) = bulk_batch.filter(|_| !hold) {
        crate::bulk::finish_copy(&mut *tx, target.state, &batch, envelope_id, None).await?;
    }
    if authority.as_ref().is_some_and(|h| {
        h.permission.is_some() && h.current_rights(target.state.oauth.clock.now()).is_none()
    }) {
        return Err(ApiError::UserLacksPermissions.into());
    }
    match authority {
        Some(held) => tx.commit_for(held).await,
        None => tx.commit().await,
    }
    .map_err(|e| WriteError::AtCommit(ApiError::internal("store commit", &e)))?;
    intake::discard(&target.state.blobs, &discard).await;
    Ok(Pass::Done(change.value))
}

/// Writes and removes recipients, and ends what a removed or replaced one had.
/// Returns the metas of the blobs to delete after the commit.
async fn write_people(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    fresh: &Fresh,
    gone: &[u32],
    recipients: &RecipientWrites,
    policy: Option<&WorkflowRow>,
    envelope: &EnvelopeRow,
) -> Result<Vec<BlobMeta>, ApiError> {
    let account = target.account().id;
    // Keep the storage keys while the adoption rows still exist. After
    // the write, discard only objects whose metadata the store removed.
    let mut images = Vec::new();
    for row in &fresh.recipients {
        let removed = gone.contains(&row.recipient_id);
        let updated = recipients
            .updated
            .iter()
            .find(|new| new.recipient_id == row.recipient_id);
        if let Some(old) = &row.also
            && let Some(new) = updated
            && new.also.as_ref().map(|p| &p.e164) != Some(&old.e164)
        {
            // Putting the number back later must not revive a waiting text.
            tx.invalidate_texts(row.recipient_id_guid)
                .await
                .map_err(store_error)?;
        }
        let replaced = updated.is_some_and(|new| {
            new.name != row.name
                || new.number() != row.number()
                || (row.phone.is_none() && new.email != row.email)
                || new.group_id() != row.group_id()
                || new.client_user_id != row.client_user_id
        });
        if removed || replaced {
            let at = RecipientAt {
                account,
                envelope: target.envelope_id,
                recipient: row.recipient_id,
                guid: row.recipient_id_guid,
                auth_version: row.auth_version,
            };
            images.extend(adopted_images(tx, &at).await?);
            if !removed {
                continue;
            }
            if policy.is_some_and(|p| p.notification.is_some()) {
                crate::notices::cancel(tx, target, row).await?;
            }
            entry::settle_removed(tx, target, &at).await?;
            mails::settle_removed(tx, target, envelope, row).await?;
        }
    }
    write_recipients(tx, target, gone, recipients).await?;
    without_row(tx, account, images).await
}

/// The images of the signatures a recipient has adopted.
pub(crate) async fn adopted_images(
    tx: &mut (dyn Tx + '_),
    at: &RecipientAt,
) -> Result<Vec<BlobMeta>, ApiError> {
    let mut images = Vec::new();
    for adoption in tx.adopted_signatures(at).await.map_err(store_error)? {
        let meta = tx.get_blob_meta(at.account, adoption.blob).await;
        images.extend(meta.map_err(store_error)?);
    }
    Ok(images)
}

/// Those of `images` that the store has dropped. Their files may go once the
/// transaction is committed.
pub(crate) async fn without_row(
    tx: &mut (dyn Tx + '_),
    account: signxline_core::AccountId,
    images: Vec<BlobMeta>,
) -> Result<Vec<BlobMeta>, ApiError> {
    let mut discard = Vec::new();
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
    Ok(discard)
}

/// The documents, fields and pages of `change`, and with `clearing` what a
/// caller's change of a draft clears of its preparation. Returns the metas of
/// the blobs to delete after the commit.
async fn write_content<T>(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    fresh: &Fresh,
    change: &Change<T>,
    clearing: bool,
) -> Result<Vec<BlobMeta>, ApiError> {
    let documents_change = change.changes_documents();
    let mut discard = write_documents(tx, target, &fresh.documents, &change.documents).await?;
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
            || documents_change && depends_on_fields(tx, target).await?;
        let routing = routing_changed(&fresh.recipients, &change.state.recipients);
        remakes = tabs_added || routing;
        discard.extend(clear_transforms(tx, target, tabs_added, routing).await?);
    }
    write_custom_fields(tx, target, &change.custom_fields).await?;
    write_pages(tx, target, &change.pages).await?;
    write_tabs(tx, target, &change.tabs).await?;
    write_tab_edits(tx, target, &change.tab_edits).await?;
    if remakes {
        // After the caller's own edits: a value they gave stays.
        take_back_field_values(tx, target).await?;
    }
    Ok(discard)
}

pub(crate) fn millis(now: OffsetDateTime) -> i64 {
    (now.unix_timestamp_nanos() / 1_000_000) as i64
}

pub(crate) fn advance_steps(
    steps: &mut [StepRow],
    after: &EnvelopeState,
    now: OffsetDateTime,
) -> Result<Vec<(Effect, EnvelopeStatus)>, ApiError> {
    let mut events = Vec::new();
    for step in steps {
        let mut skipped = after.recipients.iter().filter(|r| {
            r.routing_order == step.routing_order
                && after.route_plan.skipped.contains(&r.recipient_id)
        });
        if let Some(slot) = skipped.next()
            && step.skipped_recipient().is_none()
        {
            if skipped.next().is_some() {
                return Err(ApiError::EnvelopeInvalidStatus);
            }
            step.rule["skippedRecipientId"] = json!(slot.recipient_id);
        }
        let next = *after
            .route_plan
            .gates
            .get(&step.routing_order)
            .ok_or(ApiError::Internal)?;
        if step.status == next {
            continue;
        }
        let action = match (step.status, next) {
            (GateState::Pending, GateState::Waiting) => "workflow_trigger",
            // A conditional step only waits if it has a delay.
            (GateState::Pending | GateState::Waiting, GateState::Released) => "workflow_release",
            (GateState::Pending | GateState::Waiting, GateState::Skipped) => "workflow_skip",
            _ => return Err(ApiError::EnvelopeInvalidStatus),
        };
        step.triggered_at.get_or_insert(millis(now));
        if next == GateState::Waiting {
            step.resume_at = crate::workflow::due(step, now)?;
        }
        if next != GateState::Waiting {
            step.completed_at = Some(millis(now));
        }
        step.status = next;
        events.push((
            audit_effect(
                action,
                BTreeMap::from([
                    ("step_id".into(), step.step_id.clone()),
                    (
                        "reason".into(),
                        match next {
                            GateState::Waiting => "order_reached",
                            GateState::Released if step.rule.get("delay").is_some() => "delay_over",
                            GateState::Released if step.rule.get("routing").is_some() => "decided",
                            GateState::Released => "resumed",
                            _ => "no_actor",
                        }
                        .into(),
                    ),
                    ("routing_order".into(), step.routing_order.to_string()),
                ]),
            ),
            after.status,
        ));
    }
    Ok(events)
}

pub(crate) fn set_phase(
    p: &mut WorkflowRow,
    steps: &[StepRow],
    state: &EnvelopeState,
) -> Result<(), ApiError> {
    if state.status == EnvelopeStatus::Created {
        return Ok(());
    }
    if state.status == EnvelopeStatus::Voided {
        p.manual_hold = false;
    }
    p.current_step_id = None;
    let phase = if state.all_acted() {
        "sealing"
    } else if state.status.is_open() {
        if state.route_plan.phase == RoutePhase::Held {
            "armed"
        } else if let RoutePhase::Waiting(order) = state.route_plan.phase {
            let step = steps
                .iter()
                .find(|s| s.routing_order == order && s.status == GateState::Waiting)
                .ok_or(ApiError::Internal)?;
            p.current_step_id = Some(step.step_id.clone());
            "waiting"
        } else if state.status == EnvelopeStatus::Delivered {
            "delivered"
        } else {
            "routing"
        }
    } else {
        state.status.as_str()
    };
    if phase != "armed" {
        // A void, or the dispatch, ends the wait for the completion trial.
        p.trial_since = None;
    }
    p.phase = phase.into();
    Ok(())
}

pub(crate) async fn expire_locked(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    policy: signxline_store::WorkflowRow,
) -> Result<crate::timers::Gate, ApiError> {
    use crate::timers::Gate;
    use signxline_core::{
        envelope::{Action, apply},
        workflow::{Expiry, expiry_at},
    };
    let fresh = Fresh::read(tx, target).await?;
    let old = fresh.state();
    if expiry_at(policy.expires_at, &old, millis(target.now)) != Expiry::Due {
        return Ok(Gate::Live);
    }
    let transition = apply(
        &old,
        &Action::Void {
            reason: "Expired".into(),
        },
        target.now,
    )
    .map_err(|_| ApiError::Internal)?;
    apply_locked(tx, target, &fresh, policy, Change::new(transition, ())).await?;
    Ok(Gate::Expired)
}

/// Commits a change that the clock causes, in `tx`, which holds the envelope's
/// lock and has read `fresh` and `policy`. It changes only what the state
/// machine decides.
async fn apply_locked(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    fresh: &Fresh,
    policy: WorkflowRow,
    change: Change<()>,
) -> Result<(), ApiError> {
    let (account, id) = (target.account().id, target.envelope_id);
    let envelope = change.envelope(&fresh.envelope, target.now);
    let recipients = change.recipients(&fresh.recipients)?;
    let mut steps = fresh.steps.clone();
    if envelope.status == EnvelopeStatus::Created {
        for step in &mut steps {
            step.status = GateState::Pending;
            step.triggered_at = None;
            step.resume_at = None;
            step.completed_at = None;
            step.selected_rule_order = None;
            step.selected_label = None;
            if let Some(rule) = step.rule.as_object_mut() {
                rule.remove("skippedRecipientId");
            }
        }
    }
    let route_events = advance_steps(&mut steps, &change.state, target.now)?;
    let dispatched = envelope.status.is_open()
        && crate::workflow::held(&policy)
        && change.state.route_plan.phase != RoutePhase::Held;
    let mut policy = Some(policy);
    if dispatched {
        let now = Some(millis(target.now));
        let defaults = rules(&mut *tx, target.state, account).await?.notification;
        crate::notices::start_clocks(target, &mut policy, None, &defaults, true, now)?;
    }
    let mut policy = policy.ok_or(ApiError::Internal)?;
    if envelope.sent_at.is_none() {
        crate::workflow::disarm(&mut policy);
    }
    policy.generation = policy.generation.checked_add(1).ok_or(ApiError::Internal)?;
    set_phase(&mut policy, &steps, &change.state)?;
    if !tx
        .update_versioned(
            account,
            &target.viewer(),
            &envelope,
            fresh.envelope.version,
            Some(&policy),
            Some(target.now),
        )
        .await
        .map_err(store_error)?
    {
        return Err(ApiError::Busy);
    }
    if dispatched {
        crate::timers::set_expiry(tx, &policy, policy.expires_at).await?;
    } else if !envelope.status.is_open() {
        crate::timers::cancel_expiry(tx, &policy).await?;
    }
    crate::timers::set_dispatch(tx, &policy).await?;
    let before = crate::workflow::countdown(fresh.workflow.as_ref(), &fresh.steps);
    crate::timers::set_delay(tx, before, Some(&policy), &steps).await?;
    if steps != fresh.steps {
        tx.save_steps(account, id, policy.generation, &steps)
            .await
            .map_err(store_error)?;
    }
    write_recipients(tx, target, &[], &recipients).await?;
    let mut audit = vec![];
    let mut events = vec![];
    for (effect, status) in change.events {
        match effect {
            Effect::Connect {
                event,
                recipient_id,
            } => events.push((event, recipient_id)),
            Effect::Audit { .. } => audit.push((effect, status)),
            Effect::SchedulePurge { .. } => return Err(ApiError::Internal),
        }
    }
    audit.extend(route_events);
    append_audit(tx, target, audit).await?;
    commit_route(
        tx,
        target,
        Some(fresh),
        &envelope,
        &change.state,
        false,
        &events,
    )
    .await
    .map(|_| ())
}

/// The planned time of a send has come: `tx` holds the envelope's lock and has
/// consumed the timer.
pub(crate) async fn dispatch_due(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    mut policy: WorkflowRow,
    lock: &signxline_store::RightsLock,
) -> Result<(), ApiError> {
    let fresh = Fresh::read(tx, target).await?;
    let status = fresh.envelope.status;
    let sender = fresh.envelope.sender_user_id;
    if let Some(reason) = send_refusal(tx, target.state, lock, sender, &fresh.recipients).await? {
        return cancel_send(tx, target, &fresh, policy, reason).await;
    }
    if policy.manual_hold || policy.trial_since.is_some() {
        // The pause goes on, or the completion trial's job is still running:
        // whichever ends last dispatches at once.
        policy.schedule_ready = true;
        policy.generation = policy.generation.checked_add(1).ok_or(ApiError::Internal)?;
        tx.put_workflow(&policy).await.map_err(store_error)?;
        let event = audit_effect("workflow_ready", BTreeMap::new());
        return append_audit(tx, target, vec![(event, status)]).await;
    }
    let next = signxline_core::workflow::resume(&fresh.state(), target.now)
        .map_err(|_| ApiError::Internal)?;
    if let Err(e) = crate::limits::reserve(tx, target, &next.state).await {
        if matches!(e.code(), crate::limits::SEND | "ACCOUNT_SUSPENDED") {
            return cancel_send(tx, target, &fresh, policy, e.code()).await;
        }
        return Err(e);
    }
    let mut change = Change::new(next, ());
    change.events.insert(
        0,
        (
            audit_effect(
                "workflow_dispatch",
                BTreeMap::from([("reason".into(), "scheduled".into())]),
            ),
            change.state.status,
        ),
    );
    apply_locked(tx, target, &fresh, policy, change).await
}

async fn cancel_send(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    fresh: &Fresh,
    policy: WorkflowRow,
    reason: &str,
) -> Result<(), ApiError> {
    let mut change = fresh.unchanged();
    signxline_core::workflow::reset_intent(&mut change.state).map_err(|_| ApiError::Internal)?;
    change.events.insert(
        0,
        (
            audit_effect(
                "workflow_cancel",
                BTreeMap::from([("reason".into(), reason.into())]),
            ),
            change.state.status,
        ),
    );
    let enforced = policy.visibility_enabled;
    apply_locked(tx, target, fresh, policy, change).await?;
    if enforced {
        crate::visibility::after_edit(tx, target, fresh, true).await?;
    }
    tell_sender(tx, target, mail::MailKind::NotSent).await
}

pub(crate) async fn tell_sender(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    kind: mail::MailKind,
) -> Result<(), ApiError> {
    let row = MailRow {
        whatsapp: false,
        channel: mail::Channel::Email,
        notice: None,
        carries_warning: false,
        id: Uuid::new_v4(),
        to: MailTarget::Sender(target.envelope_id),
        kind,
        status: MailStatus::Queued,
    };
    enqueue_mail(tx, &row).await
}

/// The delay of the current step is over: `tx` holds the envelope's lock and has
/// consumed the timer.
pub(crate) async fn release_due(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    policy: WorkflowRow,
    lock: &signxline_store::RightsLock,
) -> Result<(), ApiError> {
    let fresh = Fresh::read(tx, target).await?;
    if signxline_core::workflow::undispatched(&fresh.state())
        && let Some(reason) = send_refusal(
            tx,
            target.state,
            lock,
            fresh.envelope.sender_user_id,
            &fresh.recipients,
        )
        .await?
    {
        return cancel_send(tx, target, &fresh, policy, reason).await;
    }
    let next = signxline_core::workflow::resume(&fresh.state(), target.now)
        .map_err(|_| ApiError::Internal)?;
    if !crate::limits::dispatched(&fresh.state())
        && let Err(e) = crate::limits::reserve(tx, target, &next.state).await
    {
        if matches!(e.code(), crate::limits::SEND | "ACCOUNT_SUSPENDED") {
            return cancel_send(tx, target, &fresh, policy, e.code()).await;
        }
        return Err(e);
    }
    apply_locked(tx, target, &fresh, policy, Change::new(next, ())).await
}

pub(crate) async fn commit_route(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    before: Option<&Fresh>,
    envelope: &EnvelopeRow,
    after: &EnvelopeState,
    resend: bool,
    events: &[(signxline_core::connect::ConnectEvent, Option<u32>)],
) -> Result<Vec<mail::Mail>, ApiError> {
    if target.kind == signxline_store::EnvelopeKind::Envelope
        && after.status.is_open()
        && let Some(f) = before.filter(|f| crate::limits::dispatched(&f.state()))
    {
        let added = after
            .recipients
            .iter()
            .filter(|r| {
                !f.recipients
                    .iter()
                    .any(|old| old.recipient_id == r.recipient_id)
            })
            .count();
        if added > 0 {
            tx.add_recipients(target.account().id, added as u32, target.now)
                .await
                .map_err(store_error)?;
        }
    }
    if before.is_some_and(|f| f.failed() && f.envelope.status == after.status) {
        return Ok(vec![]);
    }
    if envelope.sent_at.is_some() && before.is_none_or(|f| f.envelope.sent_at.is_none()) {
        crate::signing_groups::sent(tx, target, after.status).await?;
    }
    if before.is_some_and(|f| f.recipients.iter().any(|r| r.group.is_some())) {
        crate::signing_groups::holds(tx, target, false).await?;
    }
    if matches!(
        after.status,
        EnvelopeStatus::Voided | EnvelopeStatus::Declined
    ) {
        crate::signing_groups::freeze(tx, target).await?;
    }
    if after.all_acted() {
        let version = before.map_or(envelope.version, |f| f.envelope.version + 1);
        crate::jobs::schedule_completion(tx, envelope.id, version)
            .await
            .map_err(store_error)?;
    }
    let mails = queue_mails(tx, target, before, after, resend).await?;
    connect::enqueue(tx, target, envelope.sender_user_id, events).await?;
    Ok(mails)
}

/// The session of `grant`, if it still holds and is one of this envelope. The
/// rows of the envelope, the recipient and the session stay locked, in this
/// order, until the transaction ends.
/// Whether the session of `grant` holds and is a host's.
pub(crate) async fn check_host(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    grant: &SessionGrant,
) -> Result<bool, WriteError> {
    let account = target.writer.account.id;
    if grant.at.account != account || grant.at.envelope != target.envelope_id {
        return Err(WriteError::SessionOver);
    }
    let now = now_millis(&*target.state.oauth.clock);
    let held = tx.host_session(grant, target.state.session_idle, now).await;
    Ok(held.map_err(store_error)?.is_some())
}

fn signer_row<'a>(fresh: &'a Fresh, grant: &SessionGrant) -> Result<&'a RecipientRow, ApiError> {
    let mut rows = fresh.recipients.iter();
    rows.find(|r| r.recipient_id_guid == grant.at.guid)
        .ok_or_else(|| ApiError::internal("read", &"a session without its recipient"))
}

fn in_person(row: &RecipientRow) -> Result<InPerson, ApiError> {
    InPerson::of(row).ok_or_else(|| ApiError::internal("read", &"a host without a guest"))
}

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
    tx.granted_session(grant, idle, now_millis(&*target.state.oauth.clock))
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
        .last_audit_event(account, &viewer, target.envelope_id, target.kind)
        .await
        .map_err(store_error)?
        .map(|row| (row.record, row.hash));
    let mut actor = target.writer.actor.clone();
    // The writer was read in an earlier transaction. A member may have a new
    // name since, and the signed values have it.
    if let (Actor::Recipient { name, .. }, Some(id)) =
        (&mut actor, target.writer.signer.and_then(|s| s.member))
        && let Some(member) = tx.member(id).await.map_err(store_error)?
    {
        *name = member.name;
    }
    let rows = audit_rows_by(target, &actor, last, events)?;
    write_audit_rows(tx, target, &rows).await
}

pub(crate) async fn write_audit_rows(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    events: &[AuditEventRow],
) -> Result<(), ApiError> {
    let (account, viewer) = (target.account().id, target.viewer());
    for event in events {
        let written = tx
            .append_audit_event(account, &viewer, event, target.kind)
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
        target.kind,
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
    updated: &[RecipientRow],
) -> Result<(), WriteError> {
    let row = &signing.recipient;
    let grant = target
        .writer
        .signer
        .filter(|g| g.at.guid == row.recipient_id_guid && g.at.recipient == row.recipient_id)
        .ok_or_else(|| ApiError::internal("write", &"a signing change of someone else"))?;
    // Each checks the session once more. It still holds: `attempt` has checked
    // it in this transaction, and its row is locked.
    let (idle, now) = (
        target.state.session_idle,
        now_millis(&*target.state.oauth.clock),
    );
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
    // Only the routed rows carry the result of this action.
    if (row.check.is_some() || row.access_code_hash.is_some())
        && updated.iter().any(|next| {
            next.recipient_id_guid == grant.at.guid
                && matches!(
                    next.status,
                    RecipientStatus::Completed | RecipientStatus::Declined
                )
        })
    {
        tx.keep_phone_proof(grant.session, &grant.at, None, true)
            .await
            .map_err(store_error)?;
    }
    match signing.session {
        SessionChange::OwnCopy(hash) => {
            use signxline_store::{DownloadKind, DownloadSession, DownloadTarget};
            done.push(tx.end_signing_session(&grant, idle, now).await);
            tx.insert_download_session(&DownloadSession {
                hash,
                kind: DownloadKind::OwnCopy,
                envelope: grant.at.envelope,
                target: DownloadTarget::recipient(
                    grant.at.guid,
                    grant.at.auth_version,
                    grant.member,
                ),
                created_at: now,
                expires_at: now + time::Duration::minutes(20),
            })
            .await
            .map_err(store_error)?;
            if row.check.is_some() {
                tx.keep_phone_proof(grant.session, &grant.at, Some(hash), false)
                    .await
                    .map_err(store_error)?;
            }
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

/// The mails of a change, and the recipients' rows after it.
pub(crate) struct Caused {
    pub(crate) mails: Vec<(mail::Mail, MailTarget)>,
    rows: Vec<RecipientRow>,
}

/// The mails that a change of the envelope causes. `before` is `None` for a
/// create. The recipients' rows are read again, so they must be written
/// already.
pub(crate) async fn caused_mails(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    before: Option<&Fresh>,
    after: &EnvelopeState,
    resend: bool,
) -> Result<Caused, ApiError> {
    let account = target.account().id;
    let envelope_id = target.envelope_id;
    let rows = tx
        .recipients(account, &target.viewer(), envelope_id, target.kind)
        .await
        .map_err(store_error)?;
    let invited = tx
        .invited_recipients(account, envelope_id)
        .await
        .map_err(store_error)?;
    let recipient = |row: &RecipientRow, invited_before| MailRecipient {
        recipient_id: row.recipient_id,
        guid: row.recipient_id_guid,
        // About a guest, the host is told.
        // The route compares addresses. A group's identity stays the same as members change.
        email: row
            .group_id()
            .map(|g| format!("group:{}", g.0))
            .unwrap_or_else(|| row.host.as_ref().map_or(&row.email, |h| &h.email).clone()),
        phone: row.number().map(str::to_owned),
        also: row.also.as_ref().map(|p| p.e164.clone()),
        embedded: row.client_user_id.is_some(),
        invited_before,
    };
    let now: Vec<_> = rows
        .iter()
        .map(|row| {
            recipient(
                row,
                invited.contains(&(row.recipient_id_guid, None))
                    || (row.group.is_some()
                        && invited
                            .iter()
                            .any(|(guid, _)| *guid == row.recipient_id_guid)),
            )
        })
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
    let mut mails = mail::mails(old, new, resend);
    // The route excludes the declining recipient. Its other members still need word.
    if mails.iter().any(|m| m.kind == mail::MailKind::Declined)
        && let Some(r) = rows
            .iter()
            .find(|r| r.group.is_some() && r.status == RecipientStatus::Declined)
    {
        mails.push(mail::Mail {
            kind: mail::MailKind::Declined,
            to: MailTo::Recipient(r.recipient_id),
        });
    }
    let mut deliveries = Vec::new();
    for mail in mails {
        match mail.to {
            MailTo::Sender => deliveries.push((mail, MailTarget::Sender(envelope_id))),
            MailTo::Recipient(id) | MailTo::Text(id) => {
                let r = rows
                    .iter()
                    .find(|r| r.recipient_id == id)
                    .ok_or_else(|| ApiError::internal("write", &"a mail to no recipient"))?;
                for (channel, to) in mails::targets(tx, r, mail.kind)
                    .await
                    .map_err(store_error)?
                {
                    if channel != mail.to.channel() {
                        continue;
                    }
                    if let MailTarget::Member(guid, m) = to
                        && matches!(mail.kind, mail::MailKind::Declined | mail::MailKind::Voided)
                        && !invited.contains(&(guid, Some(m)))
                    {
                        continue;
                    }
                    deliveries.push((mail, to));
                }
            }
        }
    }
    Ok(Caused {
        mails: deliveries,
        rows,
    })
}

/// Queues in `tx` the [`caused_mails`], each with its job.
pub(crate) async fn queue_mails(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    before: Option<&Fresh>,
    after: &EnvelopeState,
    resend: bool,
) -> Result<Vec<mail::Mail>, ApiError> {
    let Caused { mails, rows } = caused_mails(tx, target, before, after, resend).await?;
    let account = target.account().id;
    let envelope_id = target.envelope_id;
    let policy = tx
        .workflow(account, envelope_id)
        .await
        .map_err(store_error)?
        .filter(|policy| policy.notification.is_some());
    // One time for both decisions: what the invitation says and whether a
    // warning of its own follows.
    let at = now_millis(&*target.state.oauth.clock);
    let late = match &policy {
        Some(policy) => crate::notices::in_warning_window(policy, at).map_err(store_error)?,
        None => false,
    };
    let mut warned = Vec::new();
    for &(mail, to) in &mails {
        if late
            && mail.kind == mail::MailKind::Invitation
            && let MailTo::Recipient(id) | MailTo::Text(id) = mail.to
        {
            warned.push(id);
        }
        let row = MailRow {
            whatsapp: false,
            channel: mail.to.channel(),
            notice: None,
            carries_warning: late && mail.kind == mail::MailKind::Invitation,
            id: Uuid::new_v4(),
            to,
            kind: mail.kind,
            status: MailStatus::Queued,
        };
        // The sender's app may be about to open the host's session itself.
        let hosted = matches!(to, MailTarget::Recipient(guid)
            if rows.iter().any(|r| r.recipient_id_guid == guid && r.host.is_some()));
        if hosted && mail.kind == mail::MailKind::Invitation {
            enqueue_mail_at(tx, &row, Some(at + HOST_GRACE)).await?;
        } else {
            enqueue_mail(tx, &row).await?;
        }
    }
    if let Some(policy) = policy {
        crate::notices::sync(
            tx,
            target,
            &policy,
            &rows,
            after,
            before.and_then(|f| f.workflow.as_ref()),
            (&warned, at),
        )
        .await?;
    }
    // Review shows one line per recipient and kind, even for a group.
    let mut preview: Vec<_> = mails.into_iter().map(|(mail, _)| mail).collect();
    preview.dedup();
    Ok(preview)
}
pub(crate) async fn enqueue_mail(tx: &mut dyn Tx, row: &MailRow) -> Result<(), ApiError> {
    enqueue_mail_at(tx, row, None).await
}

/// How long a host's invitation waits. A recipient view made meanwhile takes its
/// place (D-0256).
const HOST_GRACE: time::Duration = time::Duration::minutes(1);

async fn enqueue_mail_at(
    tx: &mut dyn Tx,
    row: &MailRow,
    run_at: Option<OffsetDateTime>,
) -> Result<(), ApiError> {
    tx.insert_mail(row).await.map_err(store_error)?;
    tx.enqueue_job(NewJob {
        kind: DELIVER_MAIL_KIND.to_owned(),
        payload: json!({ "mail": row.id }),
        max_attempts: DELIVER_MAIL_MAX_ATTEMPTS,
        run_at,
        ..NewJob::default()
    })
    .await
    .map_err(store_error)?;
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
        .document_preps(account, &viewer, envelope_id, target.kind)
        .await
        .map_err(store_error)?;
    let mut taken = Vec::new();
    for stored in preps.iter().filter(|p| p.transform_pdf_fields) {
        let document_id = stored.document_id;
        let mut next = stored.clone();
        if routing {
            // The lock of the document row first (Task 6's order).
            taken.extend(
                tx.take_derived_blobs(
                    account,
                    &viewer,
                    envelope_id,
                    document_id,
                    Derived::All,
                    target.kind,
                )
                .await
                .map_err(store_error)?,
            );
            tx.delete_placed_tabs(
                account,
                &viewer,
                envelope_id,
                Placed::Transform(document_id),
                target.kind,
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
                .set_document_prep(account, &viewer, envelope_id, &next, target.kind)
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
        .tabs(
            account,
            &viewer,
            envelope_id,
            target.kind,
            &TabFilter::default(),
        )
        .await
        .map_err(store_error)?;
    tabs.retain(|t| t.props.from_field);
    let mut sources = tx
        .anchor_sources(account, &viewer, envelope_id, target.kind)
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
            .update_tab(account, &viewer, envelope_id, &tab, Detach::No, target.kind)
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
            .update_anchor_source(
                account,
                &viewer,
                envelope_id,
                source.source_id,
                &source,
                target.kind,
            )
            .await
            .map_err(store_error)?;
        done(written, "a field's value was not taken back")?;
    }
    Ok(())
}

/// Reading 3: enqueues in `tx` the prepare job at the envelope's new version
/// when the draft `envelope`, as written, is not in the recycle bin, its
/// preparation state `prep` holds no error and no block, and work is left
/// unprepared: a document whose working copy can't be used, or a `pending` source.
/// Read after every other write of the change. A template is never prepared
/// (Plan 2.1 spec §4, D-0218): nothing is enqueued for one.
pub(crate) async fn enqueue_if_unprepared(
    tx: &mut (dyn Tx + '_),
    state: &ApiState,
    viewer: Viewer,
    envelope: &EnvelopeRow,
    prep: &EnvelopePrepRow,
    advancing: bool,
) -> Result<(), ApiError> {
    if envelope.kind == signxline_store::EnvelopeKind::Template
        || envelope.status != EnvelopeStatus::Created
        || envelope.folder == Folder::RecycleBin
        || prep.preparation_error.is_some()
        || prep.preparation_blocked
    {
        return Ok(());
    }
    let account = envelope.account_id;
    let envelope_id = envelope.id;
    let documents = tx
        .documents(
            account,
            &viewer,
            envelope_id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?;
    let preps = tx
        .document_preps(
            account,
            &viewer,
            envelope_id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?;
    let sources = tx
        .anchor_sources(
            account,
            &viewer,
            envelope_id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?;
    let mut unprepared = sources.iter().any(|s| s.state == SourceState::Pending);
    for doc in &documents {
        if unprepared {
            break;
        }
        unprepared = match preps.iter().find(|p| p.document_id == doc.document_id) {
            Some(prep) => {
                !crate::envelopes::read_prepared(tx, state, &viewer, envelope, doc, prep).await?
            }
            None => true,
        };
    }
    if !unprepared {
        return Ok(());
    }
    crate::jobs::schedule_prepare(
        &mut *tx,
        account,
        envelope_id,
        envelope.sender_user_id,
        envelope.version + u64::from(advancing),
        // A job for the same version may still be finishing its frozen read.
        advancing,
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
            .delete_recipient(account, &viewer, envelope_id, recipient_id, target.kind)
            .await
            .map_err(store_error)?;
        done(written, "a recipient was not deleted")?;
    }
    for recipient in &writes.updated {
        let written = tx
            .update_recipient(account, &viewer, envelope_id, recipient, target.kind)
            .await
            .map_err(store_error)?;
        done(written, "a recipient was not written")?;
    }
    for recipient in &writes.inserted {
        let written = tx
            .insert_recipient(account, &viewer, envelope_id, recipient, target.kind)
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
            DocumentWrite::Put {
                row,
                meta,
                source,
                flags,
            } => {
                changed = true;
                for meta in [meta, source].into_iter().flatten() {
                    tx.insert_blob_meta(meta).await.map_err(store_error)?;
                }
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
                            target.kind,
                        )
                        .await
                        .map_err(store_error)?,
                    );
                    let old = tx
                        .replace_document(account, &viewer, envelope_id, row, target.kind)
                        .await
                        .map_err(store_error)?;
                    done(old.is_some(), "a document was not replaced")?;
                    replaced.extend(old.into_iter().flatten());
                } else {
                    let written = tx
                        .insert_document(account, &viewer, envelope_id, row, target.kind)
                        .await
                        .map_err(store_error)?;
                    done(written, "a document was not added")?;
                }
                let entry = put.entry(row.document_id).or_insert(None);
                if flags.is_some() {
                    *entry = *flags;
                }
            }
            DocumentWrite::Order { document_id, order } => {
                let written = tx
                    .order_document(
                        account,
                        &viewer,
                        envelope_id,
                        *document_id,
                        *order,
                        target.kind,
                    )
                    .await
                    .map_err(store_error)?;
                done(written, "a document was not moved")?;
            }
            DocumentWrite::Convert { row, meta } => {
                tx.insert_blob_meta(meta).await.map_err(store_error)?;
                let written = tx
                    .store_converted_document(account, &viewer, envelope_id, row, target.kind)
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
                        target.kind,
                    )
                    .await
                    .map_err(store_error)?,
                );
                let old = tx
                    .delete_document(account, &viewer, envelope_id, *document_id, target.kind)
                    .await
                    .map_err(store_error)?;
                done(old.is_some(), "a document was not deleted")?;
                replaced.extend(old.into_iter().flatten());
                put.remove(document_id);
            }
        }
    }
    if !changed {
        return Ok(replaced);
    }
    if !put.is_empty() {
        let preps = tx
            .document_preps(account, &viewer, envelope_id, target.kind)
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
                    .set_document_prep(account, &viewer, envelope_id, &prep, target.kind)
                    .await
                    .map_err(store_error)?;
                done(written, "a document's preparation state was not written")?;
            }
            tx.delete_pages(account, &viewer, envelope_id, document_id, target.kind)
                .await
                .map_err(store_error)?;
            tx.delete_placed_tabs(
                account,
                &viewer,
                envelope_id,
                Placed::Transform(document_id),
                target.kind,
            )
            .await
            .map_err(store_error)?;
        }
    }
    // Every anchor placement, once: a source may match on the documents
    // that changed (spec §9.2).
    tx.delete_placed_tabs(account, &viewer, envelope_id, Placed::Anchors, target.kind)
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
                tx.insert_custom_field(account, &viewer, envelope_id, row, target.kind)
                    .await
            }
            CustomFieldWrite::Update(row) => {
                tx.update_custom_field(account, &viewer, envelope_id, row, target.kind)
                    .await
            }
            CustomFieldWrite::Delete(field_id) => {
                tx.delete_custom_field(account, &viewer, envelope_id, *field_id, target.kind)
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
                target.kind,
            )
            .await
            .map_err(store_error)?;
        match inserted {
            InsertPages::Inserted => {}
            InsertPages::ListExists => {
                let stored = tx
                    .pages(
                        account,
                        &viewer,
                        envelope_id,
                        write.document_id,
                        target.kind,
                    )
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
            .insert_tab(account, &viewer, envelope_id, tab, target.kind)
            .await
            .map_err(store_error)?;
        done(written, "a tab was not added")?;
    }
    for source in &writes.sources {
        let written = tx
            .insert_anchor_source(account, &viewer, envelope_id, source, target.kind)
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
            .update_anchor_source(
                account,
                &viewer,
                envelope_id,
                source.source_id,
                source,
                target.kind,
            )
            .await
            .map_err(store_error)?;
        done(written, "an anchor source was not changed")?;
    }
    for (tab, detach) in &edits.updated {
        let written = tx
            .update_tab(account, &viewer, envelope_id, tab, *detach, target.kind)
            .await
            .map_err(store_error)?;
        done(written, "a tab was not changed")?;
    }
    for tab_id in &edits.deleted {
        let written = tx
            .delete_tab(account, &viewer, envelope_id, *tab_id, target.kind)
            .await
            .map_err(store_error)?;
        done(written, "a tab was not deleted")?;
    }
    for source_id in &edits.sources_deleted {
        let written = tx
            .delete_anchor_source(account, &viewer, envelope_id, *source_id, target.kind)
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
    /// The fields that forms make with this write.
    pub(crate) fn made(&self) -> impl Iterator<Item = signxline_store::TabKind> {
        self.documents
            .iter()
            .flat_map(|d| d.tabs.iter().map(|t| t.tab_type))
    }

    fn job_details(&self) -> BTreeMap<String, String> {
        self.audit_details().unwrap_or_else(|| {
            let ids = self
                .documents
                .iter()
                .map(|d| d.prep.document_id.to_string())
                .collect::<Vec<_>>();
            BTreeMap::from([("document_ids".into(), ids.join(","))])
        })
    }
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
                tx.take_derived_blobs(
                    account,
                    viewer,
                    envelope_id,
                    document_id,
                    derived,
                    signxline_store::EnvelopeKind::Envelope,
                )
                .await
                .map_err(store_error)?,
            );
        }
        if let Some(meta) = &doc.working {
            tx.insert_blob_meta(meta).await.map_err(store_error)?;
        }
        let written = tx
            .set_document_prep(
                account,
                viewer,
                envelope_id,
                &doc.prep,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .map_err(store_error)?;
        done(written, "a document's preparation state was not written")?;
        if let Some(pages) = &doc.pages {
            // True when it replaced the stored list, false when it kept it.
            tx.keep_or_replace_pages(
                account,
                viewer,
                envelope_id,
                document_id,
                pages,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .map_err(store_error)?;
        }
        if doc.transformed {
            tx.delete_placed_tabs(
                account,
                viewer,
                envelope_id,
                Placed::Transform(document_id),
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .map_err(store_error)?;
        }
        for tab in &doc.tabs {
            let written = tx
                .insert_tab(
                    account,
                    viewer,
                    envelope_id,
                    tab,
                    signxline_store::EnvelopeKind::Envelope,
                )
                .await
                .map_err(store_error)?;
            done(written, "a transformed tab was not added")?;
        }
    }
    for source in &write.source_updates {
        let written = tx
            .update_anchor_source(
                account,
                viewer,
                envelope_id,
                source.source_id,
                source,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .map_err(store_error)?;
        done(written, "an anchor source was not written")?;
    }
    for tab in &write.placed {
        let written = tx
            .insert_tab(
                account,
                viewer,
                envelope_id,
                tab,
                signxline_store::EnvelopeKind::Envelope,
            )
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
                .set_anchor_source_state(
                    account,
                    viewer,
                    envelope_id,
                    *source_id,
                    state,
                    signxline_store::EnvelopeKind::Envelope,
                )
                .await
                .map_err(store_error)?;
            done(written, "an anchor source's state was not written")?;
        }
    }
    for tab in &write.tab_updates {
        let written = tx
            .update_tab(
                account,
                viewer,
                envelope_id,
                tab,
                Detach::No,
                signxline_store::EnvelopeKind::Envelope,
            )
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

async fn save_prep(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    prep: Option<&EnvelopePrepRow>,
) -> Result<(), ApiError> {
    if let Some(prep) = prep {
        let written = tx
            .set_envelope_prep(
                target.account().id,
                &target.viewer(),
                target.envelope_id,
                prep,
                target.kind,
            )
            .await
            .map_err(store_error)?;
        done(written, "the preparation state was not written")?;
    }
    Ok(())
}

/// The audit rows of `events`, each with the envelope's status after it,
/// chained after `last` (none for a new envelope). The actor is the writer's
/// (D-0137).
pub(crate) fn audit_rows(
    target: &Target<'_>,
    last: Option<(AuditRecord, [u8; 32])>,
    events: Vec<(Effect, EnvelopeStatus)>,
) -> Result<Vec<AuditEventRow>, ApiError> {
    audit_rows_by(target, &target.writer.actor, last, events)
}

fn audit_rows_by(
    target: &Target<'_>,
    actor: &Actor,
    last: Option<(AuditRecord, [u8; 32])>,
    events: Vec<(Effect, EnvelopeStatus)>,
) -> Result<Vec<AuditEventRow>, ApiError> {
    let mut rows = Vec::with_capacity(events.len());
    let mut prev = last;
    for (effect, envelope_status) in events {
        let (action, mut details) = match effect {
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
        if target.writer.viewer.actor != target.writer.viewer.owner && target.is_caller() {
            details.insert(
                "principal_id".into(),
                target.writer.viewer.owner.to_string(),
            );
        }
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
            account_id: target.account().id,
            record: record.clone(),
            hash,
        });
        prev = Some((record, hash));
    }
    Ok(rows)
}

pub(crate) async fn save_draft(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    fresh: &Fresh,
    change: Change<()>,
) -> Result<Vec<BlobMeta>, ApiError> {
    let account = target.account().id;
    let viewer = target.viewer();
    if tx
        .bulk_frozen(account, target.envelope_id)
        .await
        .map_err(store_error)?
    {
        return Err(ApiError::EnvelopeInvalidStatus);
    }
    if change.events.is_empty() {
        return Ok(Vec::new());
    }
    let row = change.envelope(&fresh.envelope, target.now);
    let mut recipients = change.recipients(&fresh.recipients)?;
    let people = recipients != RecipientWrites::default() || !change.recipients_removed.is_empty();
    if people {
        check_contacts(
            tx,
            target.state,
            fresh,
            &row,
            &mut recipients,
            &change.recipients_removed,
            crate::workflow::open_slot(&fresh.steps)?,
        )
        .await?;
    }
    // The workflow's rows are written again only with what they rest on.
    let mut policy = None;
    if change.writes_items() || people || change.notice.is_some() {
        policy = fresh.policy()?;
        if let Some(p) = &mut policy {
            p.generation = p.generation.checked_add(1).ok_or(ApiError::Internal)?;
        }
    }
    if change.notice.is_some() {
        crate::notices::start_clocks(
            target,
            &mut policy,
            change.notice,
            &fresh.rules()?.notification,
            false,
            None,
        )?;
    }
    if !tx
        .update_versioned(
            account,
            &viewer,
            &row,
            fresh.envelope.version,
            policy.as_ref(),
            Some(target.now),
        )
        .await
        .map_err(store_error)?
    {
        return Err(ApiError::Busy);
    }
    let prep = change.prep(&fresh.prep, true, change.changes_documents());
    save_prep(tx, target, prep.as_ref()).await?;
    for (tab, holder) in &change.tab_edits.moved {
        let written = tx
            .move_tab(
                account,
                &viewer,
                target.envelope_id,
                *tab,
                *holder,
                target.kind,
            )
            .await
            .map_err(store_error)?;
        done(written, "a tab was not moved")?;
    }
    let mut discard = write_people(
        tx,
        target,
        fresh,
        &change.recipients_removed,
        &recipients,
        policy.as_ref(),
        &row,
    )
    .await?;
    discard.extend(write_content(tx, target, fresh, &change, true).await?);
    if policy.is_some_and(|p| p.visibility_enabled) {
        crate::visibility::after_edit(tx, target, fresh, true).await?;
    }
    append_audit(tx, target, change.events).await?;
    enqueue_if_unprepared(
        tx,
        target.state,
        viewer,
        &row,
        prep.as_ref().unwrap_or(&fresh.prep),
        true,
    )
    .await?;
    commit_route(
        tx,
        target,
        Some(fresh),
        &row,
        &change.state,
        false,
        &net_events(&fresh.state(), &change.state),
    )
    .await?;
    Ok(discard)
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
            delivery: Default::default(),
            access_result: None,
            phone_result: None,
            final_proof: None,
            phone: None,
            also: None,
            check: None,
            group: None,
            template_required: None,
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
            role_name: None,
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
            host: None,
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
    fn exact_worker() {
        let mut c = change(&[1]);
        c.store_error = Some(("bad".into(), 1));
        c.events.push((
            audit_effect(crate::prepare::PREPARE_ACTION, BTreeMap::new()),
            EnvelopeStatus::Created,
        ));
        assert!(!c.replay_preparation(&c.state));
        c.events[0].0 = audit_effect(
            crate::prepare::PREPARE_ACTION,
            BTreeMap::from([
                ("error_code".into(), "bad".into()),
                ("document_id".into(), "1".into()),
            ]),
        );
        assert!(c.replay_preparation(&c.state));
        let old = c.state.clone();
        c.state.current_routing_order = Some(1);
        assert!(!c.replay_preparation(&old));
    }

    #[test]
    fn recipients_are_the_old_less_the_removed_plus_the_added() {
        let old = [row(1, "A"), row(2, "B"), row(3, "C")];
        let mut c = change(&[4, 3, 1]);
        c.recipients_removed = vec![2];
        c.recipients_added = vec![row(4, "D")];
        let renamed = RecipientRow {
            template_required: None,
            name: "New".to_owned(),
            ..old[0].clone()
        };
        c.recipients_changed = vec![renamed.clone()];
        // An added recipient has the state's order and status, not the row's.
        c.state.recipients[0].routing_order = 7;
        c.state.recipients[0].status = RecipientStatus::Sent;
        let added = RecipientRow {
            template_required: None,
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
