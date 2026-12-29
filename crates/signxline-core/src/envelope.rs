//! Envelope states, recipient routing and the caller's numeric IDs
//! (Plan 1.3 spec §8.1, §8.5, §8.6; SP1 design §4, §6.1).
//!
//! Everything here is a pure function of its arguments: no I/O, and the
//! time comes only from the `now` argument.

use std::collections::BTreeMap;
use std::fmt;

use time::OffsetDateTime;

use crate::connect::{self, ConnectEvent};

/// The most recipients, documents or custom fields one request may name in an
/// operation on an existing envelope; the most recipients and the most custom
/// fields one envelope may have; and the most documents an operation on an
/// existing envelope lets it have.
pub const MAX_ITEMS: usize = 1000;

/// The largest caller-supplied ID (`documentId`, `recipientId`, a
/// caller's `fieldId`): the largest signed 32-bit integer.
pub const CALLER_ID_MAX: u32 = 2_147_483_647;

/// The void reason of a `sent` or `delivered` envelope moved to the
/// recycle bin (spec §8.5).
pub const DELETED_BY_SENDER: &str = "Deleted by sender";

/// Why a caller-supplied ID was refused.
#[derive(thiserror::Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallerIdError {
    #[error("the ID is empty")]
    Empty,
    #[error("the ID must hold only the digits 0 to 9")]
    NotDigits,
    #[error("the ID must not start with 0")]
    LeadingZero,
    #[error("the ID must be at least 1")]
    Zero,
    #[error("the ID must be at most 2147483647")]
    OutOfRange,
}

/// A caller-supplied ID (design §4): ASCII digits only, no sign, no
/// leading zero, a value from 1 to 2 147 483 647.
pub fn caller_id(s: &str) -> Result<u32, CallerIdError> {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return Err(CallerIdError::Empty);
    }
    if !bytes.iter().all(u8::is_ascii_digit) {
        return Err(CallerIdError::NotDigits);
    }
    if bytes == b"0" {
        return Err(CallerIdError::Zero);
    }
    if bytes[0] == b'0' {
        return Err(CallerIdError::LeadingZero);
    }
    // At most ten digits fit; checked before any arithmetic.
    if bytes.len() > 10 {
        return Err(CallerIdError::OutOfRange);
    }
    let mut value: u64 = 0;
    for b in bytes {
        value = value * 10 + u64::from(b - b'0');
    }
    if value > u64::from(CALLER_ID_MAX) {
        return Err(CallerIdError::OutOfRange);
    }
    u32::try_from(value).map_err(|_| CallerIdError::OutOfRange)
}

/// Whether a row of `envelope` is an envelope or a template (Plan 2.1, D-0210).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EnvelopeKind {
    Envelope,
    Template,
}

impl EnvelopeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Envelope => "envelope",
            Self::Template => "template",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "envelope" => Self::Envelope,
            "template" => Self::Template,
            _ => return None,
        })
    }
}

/// An envelope's status (design §6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EnvelopeStatus {
    Created,
    Sent,
    Delivered,
    Completed,
    Declined,
    Voided,
}

impl EnvelopeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Sent => "sent",
            Self::Delivered => "delivered",
            Self::Completed => "completed",
            Self::Declined => "declined",
            Self::Voided => "voided",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "created" => Self::Created,
            "sent" => Self::Sent,
            "delivered" => Self::Delivered,
            "completed" => Self::Completed,
            "declined" => Self::Declined,
            "voided" => Self::Voided,
            _ => return None,
        })
    }

    /// `sent` or `delivered`: in process, open to routing and void.
    pub fn is_open(self) -> bool {
        matches!(self, Self::Sent | Self::Delivered)
    }
}

/// A recipient's status (design §6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RecipientStatus {
    Created,
    Sent,
    Delivered,
    Completed,
    Declined,
}

impl RecipientStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Sent => "sent",
            Self::Delivered => "delivered",
            Self::Completed => "completed",
            Self::Declined => "declined",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "created" => Self::Created,
            "sent" => Self::Sent,
            "delivered" => Self::Delivered,
            "completed" => Self::Completed,
            "declined" => Self::Declined,
            _ => return None,
        })
    }

    /// Not yet acted: the only recipients that may change or go after the
    /// send (design §6.1 "Correction", D-0133).
    pub fn is_unacted(self) -> bool {
        matches!(self, Self::Created | Self::Sent)
    }

    pub(crate) fn is_done(self) -> bool {
        matches!(self, Self::Completed | Self::Declined)
    }
}

/// The recipient types of this plan, by their storage words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RecipientKind {
    Signer,
    CarbonCopy,
    CertifiedDelivery,
}

impl RecipientKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Signer => "signer",
            Self::CarbonCopy => "carbon_copy",
            Self::CertifiedDelivery => "certified_delivery",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "signer" => Self::Signer,
            "carbon_copy" => Self::CarbonCopy,
            "certified_delivery" => Self::CertifiedDelivery,
            _ => return None,
        })
    }

    /// A signer or certified delivery can act; a carbon copy cannot, so it
    /// never holds a routing order open (spec §8.1, D-0133).
    pub fn can_act(self) -> bool {
        matches!(self, Self::Signer | Self::CertifiedDelivery)
    }
}

/// The system folders (spec §8.5, D-0136); the `folderId` is the name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Folder {
    Draft,
    Inbox,
    SentItems,
    RecycleBin,
}

impl Folder {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Inbox => "inbox",
            Self::SentItems => "sentitems",
            Self::RecycleBin => "recyclebin",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "draft" => Self::Draft,
            "inbox" => Self::Inbox,
            "sentitems" => Self::SentItems,
            "recyclebin" => Self::RecycleBin,
            _ => return None,
        })
    }
}

/// An envelope's status times. `created` is set when the envelope is
/// made, not by a transition, so it is not here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatusTimes {
    pub sent: Option<OffsetDateTime>,
    pub delivered: Option<OffsetDateTime>,
    pub completed: Option<OffsetDateTime>,
    pub declined: Option<OffsetDateTime>,
    pub voided: Option<OffsetDateTime>,
}

/// A recipient's status times.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecipientTimes {
    pub sent: Option<OffsetDateTime>,
    pub delivered: Option<OffsetDateTime>,
    pub completed: Option<OffsetDateTime>,
    pub declined: Option<OffsetDateTime>,
}

/// What the state machine knows of a recipient. Names, emails and access
/// codes stay out of it, so they cannot reach an audit effect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipientState {
    pub recipient_id: u32,
    pub kind: RecipientKind,
    pub routing_order: u32,
    pub status: RecipientStatus,
    pub status_times: RecipientTimes,
    /// The role a recipient of a template fills, unique in its template byte
    /// for byte (spec §4). An envelope keeps the role it was made with.
    pub role_name: Option<String>,
    /// Whether the role must be filled when the template is used (spec §5.1).
    pub template_required: Option<bool>,
}

impl RecipientState {
    /// A new `created` recipient; a missing `routingOrder` is 1 (spec
    /// §8.1).
    pub fn new(recipient_id: u32, kind: RecipientKind, routing_order: Option<u32>) -> Self {
        Self {
            recipient_id,
            kind,
            routing_order: routing_order.unwrap_or(1),
            status: RecipientStatus::Created,
            status_times: RecipientTimes::default(),
            role_name: None,
            template_required: None,
        }
    }
}

/// What the state machine knows of an envelope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvelopeState {
    pub kind: EnvelopeKind,
    pub route_plan: crate::workflow::RoutePlan,
    pub status: EnvelopeStatus,
    pub folder: Folder,
    pub deleted_at: Option<OffsetDateTime>,
    pub current_routing_order: Option<u32>,
    pub has_documents: bool,
    pub recipients: Vec<RecipientState>,
    pub status_times: StatusTimes,
    /// Set when the envelope is voided (by `Void`, or by a move of a `sent`
    /// or `delivered` envelope to the recycle bin).
    pub voided_reason: Option<String>,
}

impl EnvelopeState {
    /// A new draft in the `draft` folder. Every recipient starts `created`
    /// with no status times, whatever the caller passed.
    pub fn draft(has_documents: bool, mut recipients: Vec<RecipientState>) -> Self {
        for r in &mut recipients {
            r.status = RecipientStatus::Created;
            r.status_times = RecipientTimes::default();
        }
        Self {
            kind: EnvelopeKind::Envelope,
            status: EnvelopeStatus::Created,
            route_plan: Default::default(),
            folder: Folder::Draft,
            deleted_at: None,
            current_routing_order: None,
            has_documents,
            recipients,
            status_times: StatusTimes::default(),
            voided_reason: None,
        }
    }

    /// A new template: a draft of kind `template`, never sent (spec §2.1).
    pub fn template(has_documents: bool, mut recipients: Vec<RecipientState>) -> Self {
        for r in &mut recipients {
            r.status = RecipientStatus::Created;
            r.status_times = RecipientTimes::default();
        }
        Self {
            kind: EnvelopeKind::Template,
            status: EnvelopeStatus::Created,
            route_plan: Default::default(),
            folder: Folder::Draft,
            deleted_at: None,
            current_routing_order: None,
            has_documents,
            recipients,
            status_times: StatusTimes::default(),
            voided_reason: None,
        }
    }

    /// Whether the envelope waits only for `Finalize`: it is open, and
    /// everyone who can act has (Plan 1.5 spec §4.4).
    pub fn all_acted(&self) -> bool {
        crate::workflow::can_finalize(self)
    }
}

/// An action on an envelope. `Delivered`, `Completed` and `Declined` are
/// recipient events for unit tests and later plans; no operation of Plan
/// 1.3 sends them (spec §2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Send,
    Void {
        reason: String,
    },
    Resend,
    AddRecipient(RecipientState),
    ChangeRecipient {
        recipient_id: u32,
        routing_order: Option<u32>,
    },
    RemoveRecipient {
        recipient_id: u32,
    },
    Move(Folder),
    Delivered {
        recipient_id: u32,
    },
    Completed {
        recipient_id: u32,
    },
    Declined {
        recipient_id: u32,
    },
    /// Completes an envelope on which everyone has acted: the sealed
    /// document exists (Plan 1.5 spec §4.4).
    Finalize,
    /// The recipient failed every attempt at an authentication check. It
    /// changes no status (Plan 1.7 spec §7.1).
    AuthenticationFailed {
        recipient_id: u32,
    },
}

/// Work the caller does in the same transaction as the new state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// An audit event. `details` name recipients and documents by their
    /// numeric ID only, never by name or email (spec §8.6).
    Audit {
        action: &'static str,
        details: BTreeMap<String, String>,
    },
    /// A draft moved to the recycle bin: enqueue its purge job at
    /// `deleted_at` plus the retention, which the caller knows (spec §8.5).
    SchedulePurge { deleted_at: OffsetDateTime },
    /// An event for the Connect receivers that want it (Plan 1.7 spec §7.1).
    /// These come after every other effect, in the order to deliver them.
    Connect {
        event: ConnectEvent,
        recipient_id: Option<u32>,
    },
}

/// The result of an action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transition {
    pub state: EnvelopeState,
    pub effects: Vec<Effect>,
}

/// Why an action was refused. The API maps each to its error code.
#[derive(thiserror::Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionError {
    /// `ENVELOPE_INVALID_STATUS`.
    #[error("the envelope's status does not allow this action")]
    InvalidStatus,
    /// `ENVELOPE_CANNOT_VOID_INVALID_STATE`.
    #[error("only a sent or delivered envelope can be voided")]
    CannotVoidInvalidState,
    /// `VOIDED_REASON_REQUIRED`.
    #[error("a void needs a reason")]
    VoidedReasonRequired,
    /// `ENVELOPE_IS_INCOMPLETE`.
    #[error("the envelope needs a document and a recipient who can act")]
    Incomplete,
    /// `UNKNOWN_ENVELOPE_RECIPIENT`.
    #[error("no recipient has that ID")]
    RecipientNotFound,
    /// A recipient with that `recipientId` is already in the envelope.
    #[error("a recipient with that ID is already in the envelope")]
    DuplicateRecipientId,
    /// `DOCUMENT_UPLOAD_NOT_ALLOWED`: allowed on drafts only. Not
    /// returned by `apply`; kept for the document operations.
    #[error("allowed on a draft only")]
    DraftOnly,
    /// `ENVELOPE_DOES_NOT_EXIST`: the envelope was purged. Not returned by
    /// `apply` (a purged envelope has no state); kept for the store.
    #[error("the envelope was purged")]
    Purged,
    /// `INVALID_REQUEST_PARAMETER`: a folder move spec §8.5 does not name.
    #[error("the envelope cannot be moved to that folder")]
    BadMove,
    /// A recipient of a template needs a role name (spec §4).
    #[error("a recipient of a template needs a role name")]
    RoleNameRequired,
    /// No two recipients of one template have the same role name, byte for
    /// byte (spec §4).
    #[error("another recipient of the template has that role name")]
    DuplicateRoleName,
}

/// Applies `action` to `state` at time `now`.
pub fn apply(
    state: &EnvelopeState,
    action: &Action,
    now: OffsetDateTime,
) -> Result<Transition, TransitionError> {
    apply_inner(state, action, now, false)
}

/// A failed workflow cannot seal, even if everyone has acted.
pub fn apply_after_failure(
    state: &EnvelopeState,
    action: &Action,
    now: OffsetDateTime,
) -> Result<Transition, TransitionError> {
    if !matches!(action, Action::Move(_) | Action::Void { .. }) {
        return Err(TransitionError::InvalidStatus);
    }
    apply_inner(state, action, now, true)
}

fn apply_inner(
    state: &EnvelopeState,
    action: &Action,
    now: OffsetDateTime,
    failed: bool,
) -> Result<Transition, TransitionError> {
    // A draft in the bin is read-only until it is restored (spec §8.5).
    if state.status == EnvelopeStatus::Created
        && state.folder == Folder::RecycleBin
        && !matches!(action, Action::Move(_))
    {
        return Err(TransitionError::InvalidStatus);
    }
    // A template is never sent: only its recipients and its place in the
    // recycle bin change (spec §2.1).
    if state.kind == EnvelopeKind::Template {
        let allowed = match action {
            Action::AddRecipient(_)
            | Action::ChangeRecipient { .. }
            | Action::RemoveRecipient { .. } => true,
            Action::Move(target) => {
                *target == Folder::RecycleBin || state.folder == Folder::RecycleBin
            }
            _ => false,
        };
        if !allowed {
            return Err(TransitionError::InvalidStatus);
        }
    }
    if state.status.is_open()
        && (!state.route_plan.gates.is_empty()
            || state.route_plan.phase == crate::workflow::RoutePhase::Held)
        && matches!(
            action,
            Action::AddRecipient(_)
                | Action::RemoveRecipient { .. }
                | Action::ChangeRecipient {
                    routing_order: Some(_),
                    ..
                }
        )
    {
        return Err(TransitionError::InvalidStatus);
    }
    let mut next = state.clone();
    let mut effects = Vec::new();
    match action {
        Action::Send => send(&mut next, now, &mut effects)?,
        Action::Void { reason } => {
            if !next.status.is_open() || (!failed && next.all_acted()) {
                return Err(TransitionError::CannotVoidInvalidState);
            }
            if reason.trim().is_empty() {
                return Err(TransitionError::VoidedReasonRequired);
            }
            void_in_place(&mut next, reason, now, &mut effects);
        }
        Action::Resend => {
            if !next.status.is_open() {
                return Err(TransitionError::InvalidStatus);
            }
            effects.push(audit(
                "resend",
                [(
                    "current_routing_order",
                    order_text(next.current_routing_order),
                )],
            ));
        }
        Action::AddRecipient(recipient) => {
            if state.kind == EnvelopeKind::Template {
                check_role(&state.recipients, None, recipient.role_name.as_deref())?;
            }
            add_recipient(&mut next, recipient, now, &mut effects)?
        }
        Action::ChangeRecipient {
            recipient_id,
            routing_order,
        } => change_recipient(&mut next, *recipient_id, *routing_order, now, &mut effects)?,
        Action::RemoveRecipient { recipient_id } => {
            remove_recipient(&mut next, *recipient_id, now, &mut effects)?
        }
        Action::Move(target) => move_to(&mut next, *target, now, &mut effects, failed)?,
        Action::Delivered { recipient_id } => {
            delivered(&mut next, *recipient_id, now, &mut effects)?
        }
        Action::Completed { recipient_id } => {
            completed(&mut next, *recipient_id, now, &mut effects)?
        }
        Action::Declined { recipient_id } => declined(&mut next, *recipient_id, now, &mut effects)?,
        Action::Finalize => finalize(&mut next, now, &mut effects)?,
        Action::AuthenticationFailed { recipient_id } => {
            authentication_failed(&next, *recipient_id, &mut effects)?
        }
    }
    if !matches!(action, Action::Move(_) | Action::Void { .. }) {
        settle_delivered(&mut next, now);
    }
    effects.extend(connect::events(state, &next, action).into_iter().map(
        |(event, recipient_id)| Effect::Connect {
            event,
            recipient_id,
        },
    ));
    Ok(Transition {
        state: next,
        effects,
    })
}

fn audit<const N: usize>(action: &'static str, details: [(&str, String); N]) -> Effect {
    Effect::Audit {
        action,
        details: details
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    }
}

fn order_text(order: Option<u32>) -> String {
    order.map(|o| o.to_string()).unwrap_or_default()
}

/// A role name a template's recipient can have: present and not taken by
/// another recipient of the template, byte for byte (spec §4). `own_id` is the
/// recipient being changed, which may keep its own role.
pub fn check_role(
    recipients: &[RecipientState],
    own_id: Option<u32>,
    role_name: Option<&str>,
) -> Result<(), TransitionError> {
    let Some(role) = role_name.filter(|r| !r.trim().is_empty()) else {
        return Err(TransitionError::RoleNameRequired);
    };
    if recipients
        .iter()
        .any(|r| Some(r.recipient_id) != own_id && r.role_name.as_deref() == Some(role))
    {
        return Err(TransitionError::DuplicateRoleName);
    }
    Ok(())
}

fn find(state: &EnvelopeState, recipient_id: u32) -> Result<usize, TransitionError> {
    state
        .recipients
        .iter()
        .position(|r| r.recipient_id == recipient_id)
        .ok_or(TransitionError::RecipientNotFound)
}

/// A `sent` envelope is `delivered` once everyone who can act has opened it,
/// those of later routing orders too (Plan 1.5 spec §4.1, D-0150). It never
/// goes back to `sent`.
pub(crate) fn settle_delivered(state: &mut EnvelopeState, now: OffsetDateTime) {
    let all_opened = crate::workflow::actors(state).all(|r| r.status_times.delivered.is_some());
    if state.status == EnvelopeStatus::Sent && all_opened {
        state.status = EnvelopeStatus::Delivered;
        state.status_times.delivered = Some(now);
    }
}

/// Completes the envelope; carbon copies complete with it.
fn complete(state: &mut EnvelopeState, now: OffsetDateTime) {
    state.status = EnvelopeStatus::Completed;
    state.status_times.completed = Some(now);
    // Every order has been reached.
    state.current_routing_order = state.recipients.iter().map(|r| r.routing_order).max();
    for r in &mut state.recipients {
        if r.kind == RecipientKind::CarbonCopy {
            if r.status_times.sent.is_none() {
                r.status_times.sent = Some(now);
            }
            r.status = RecipientStatus::Completed;
            r.status_times.completed = Some(now);
        }
    }
}

fn send(
    state: &mut EnvelopeState,
    now: OffsetDateTime,
    effects: &mut Vec<Effect>,
) -> Result<(), TransitionError> {
    if state.status != EnvelopeStatus::Created {
        return Err(TransitionError::InvalidStatus);
    }
    if !state.has_documents
        || crate::workflow::next_order(state).is_none()
        || state.route_plan.gates.keys().any(|&order| {
            !state
                .recipients
                .iter()
                .any(|r| r.kind.can_act() && r.routing_order == order)
        })
    {
        return Err(TransitionError::Incomplete);
    }
    state.status = EnvelopeStatus::Sent;
    state.folder = Folder::SentItems;
    state.status_times.sent = Some(now);
    crate::workflow::enter_order(state, now);
    effects.push(audit(
        "send",
        [(
            "current_routing_order",
            order_text(state.current_routing_order),
        )],
    ));
    if state.route_plan.phase == crate::workflow::RoutePhase::Held {
        effects.push(audit("workflow_arm", []));
    }
    Ok(())
}

fn void_in_place(
    state: &mut EnvelopeState,
    reason: &str,
    now: OffsetDateTime,
    effects: &mut Vec<Effect>,
) {
    state.status = EnvelopeStatus::Voided;
    state.status_times.voided = Some(now);
    // The reason is free text that may hold a name or an email, and audit
    // rows are never changed or deleted: it stays on the envelope only.
    state.voided_reason = Some(reason.to_owned());
    effects.push(audit("void", []));
}

/// Whether `order` is below the order of a recipient who can act and has
/// opened the envelope (`delivered`). Such a recipient can never go back
/// to waiting, so adding or moving anyone below it is refused.
fn below_a_delivered_actor(state: &EnvelopeState, order: u32) -> bool {
    state.recipients.iter().any(|r| {
        r.kind.can_act() && r.status == RecipientStatus::Delivered && order < r.routing_order
    })
}

fn add_recipient(
    state: &mut EnvelopeState,
    recipient: &RecipientState,
    now: OffsetDateTime,
    effects: &mut Vec<Effect>,
) -> Result<(), TransitionError> {
    let open = state.status.is_open();
    if state.status != EnvelopeStatus::Created && !open {
        return Err(TransitionError::InvalidStatus);
    }
    if find(state, recipient.recipient_id).is_ok() {
        return Err(TransitionError::DuplicateRecipientId);
    }
    if open && below_a_delivered_actor(state, recipient.routing_order) {
        return Err(TransitionError::InvalidStatus);
    }
    // A new recipient has not acted, whatever the caller passed.
    let added = RecipientState {
        status: RecipientStatus::Created,
        status_times: RecipientTimes::default(),
        ..recipient.clone()
    };
    effects.push(audit(
        "add_recipient",
        [
            ("recipient_id", added.recipient_id.to_string()),
            ("recipient_type", added.kind.as_str().to_owned()),
            ("routing_order", added.routing_order.to_string()),
        ],
    ));
    state.recipients.push(added);
    if open {
        crate::workflow::enter_order(state, now);
    }
    Ok(())
}

fn change_recipient(
    state: &mut EnvelopeState,
    recipient_id: u32,
    routing_order: Option<u32>,
    now: OffsetDateTime,
    effects: &mut Vec<Effect>,
) -> Result<(), TransitionError> {
    let open = state.status.is_open();
    if state.status != EnvelopeStatus::Created && !open {
        return Err(TransitionError::InvalidStatus);
    }
    let idx = find(state, recipient_id)?;
    if open && !state.recipients[idx].status.is_unacted() {
        return Err(TransitionError::InvalidStatus);
    }
    let resulting = routing_order.unwrap_or(state.recipients[idx].routing_order);
    if open && below_a_delivered_actor(state, resulting) {
        return Err(TransitionError::InvalidStatus);
    }
    if let Some(order) = routing_order {
        state.recipients[idx].routing_order = order;
    }
    if open {
        crate::workflow::enter_order(state, now);
    }
    let r = &state.recipients[idx];
    effects.push(audit(
        "change_recipient",
        [
            ("recipient_id", r.recipient_id.to_string()),
            ("routing_order", r.routing_order.to_string()),
        ],
    ));
    Ok(())
}

fn remove_recipient(
    state: &mut EnvelopeState,
    recipient_id: u32,
    now: OffsetDateTime,
    effects: &mut Vec<Effect>,
) -> Result<(), TransitionError> {
    let open = state.status.is_open();
    if state.status != EnvelopeStatus::Created && !open {
        return Err(TransitionError::InvalidStatus);
    }
    let idx = find(state, recipient_id)?;
    if open {
        if !state.recipients[idx].status.is_unacted() {
            return Err(TransitionError::InvalidStatus);
        }
        // The last recipient who can act and has not completed may not go
        // (D-0133). A carbon copy may.
        let others_can_act = state
            .recipients
            .iter()
            .enumerate()
            .any(|(i, r)| i != idx && r.kind.can_act() && !r.status.is_done());
        if state.recipients[idx].kind.can_act() && !others_can_act {
            return Err(TransitionError::Incomplete);
        }
    }
    state.recipients.remove(idx);
    if open {
        crate::workflow::enter_order(state, now);
    }
    effects.push(audit(
        "remove_recipient",
        [("recipient_id", recipient_id.to_string())],
    ));
    Ok(())
}

/// Folder moves, exactly as spec §8.5 names them; every other move is
/// refused.
fn move_to(
    state: &mut EnvelopeState,
    target: Folder,
    now: OffsetDateTime,
    effects: &mut Vec<Effect>,
    failed: bool,
) -> Result<(), TransitionError> {
    let from = state.folder;
    if target == Folder::Draft {
        return Err(TransitionError::BadMove);
    }
    if target == from {
        return Ok(());
    }
    match target {
        Folder::RecycleBin => {
            if !failed && state.all_acted() {
                return Err(TransitionError::CannotVoidInvalidState);
            }
            if state.status.is_open() {
                void_in_place(state, DELETED_BY_SENDER, now, effects);
            }
            state.folder = Folder::RecycleBin;
            state.deleted_at = Some(now);
            effects.push(move_audit(from, Folder::RecycleBin));
            if state.status == EnvelopeStatus::Created {
                effects.push(Effect::SchedulePurge { deleted_at: now });
            }
        }
        Folder::SentItems | Folder::Inbox => {
            if from != Folder::RecycleBin {
                return Err(TransitionError::BadMove);
            }
            let to = if state.status == EnvelopeStatus::Created {
                Folder::Draft
            } else {
                target
            };
            state.folder = to;
            state.deleted_at = None;
            effects.push(move_audit(from, to));
        }
        Folder::Draft => return Err(TransitionError::BadMove),
    }
    Ok(())
}

fn move_audit(from: Folder, to: Folder) -> Effect {
    audit(
        "move",
        [
            ("from", from.as_str().to_owned()),
            ("to", to.as_str().to_owned()),
        ],
    )
}

/// The recipient of a recipient event: the envelope is open and the
/// recipient can act.
fn actor_index(state: &EnvelopeState, recipient_id: u32) -> Result<usize, TransitionError> {
    if !state.status.is_open() {
        return Err(TransitionError::InvalidStatus);
    }
    let idx = find(state, recipient_id)?;
    if state.route_plan.skipped.contains(&recipient_id) || !state.recipients[idx].kind.can_act() {
        return Err(TransitionError::InvalidStatus);
    }
    Ok(idx)
}

fn delivered(
    state: &mut EnvelopeState,
    recipient_id: u32,
    now: OffsetDateTime,
    effects: &mut Vec<Effect>,
) -> Result<(), TransitionError> {
    let idx = actor_index(state, recipient_id)?;
    let r = &mut state.recipients[idx];
    if r.status != RecipientStatus::Sent {
        return Err(TransitionError::InvalidStatus);
    }
    r.status = RecipientStatus::Delivered;
    r.status_times.delivered = Some(now);
    let certified = r.kind == RecipientKind::CertifiedDelivery;
    if certified {
        // Certified delivery completes on view (design §6.1).
        r.status = RecipientStatus::Completed;
        r.status_times.completed = Some(now);
    }
    if certified {
        crate::workflow::enter_order(state, now);
    }
    effects.push(audit(
        "delivered",
        [("recipient_id", recipient_id.to_string())],
    ));
    Ok(())
}

fn completed(
    state: &mut EnvelopeState,
    recipient_id: u32,
    now: OffsetDateTime,
    effects: &mut Vec<Effect>,
) -> Result<(), TransitionError> {
    let idx = actor_index(state, recipient_id)?;
    let r = &mut state.recipients[idx];
    if r.status != RecipientStatus::Delivered {
        return Err(TransitionError::InvalidStatus);
    }
    r.status = RecipientStatus::Completed;
    r.status_times.completed = Some(now);
    crate::workflow::enter_order(state, now);
    effects.push(audit(
        "completed",
        [("recipient_id", recipient_id.to_string())],
    ));
    Ok(())
}

fn declined(
    state: &mut EnvelopeState,
    recipient_id: u32,
    now: OffsetDateTime,
    effects: &mut Vec<Effect>,
) -> Result<(), TransitionError> {
    let idx = actor_index(state, recipient_id)?;
    let r = &mut state.recipients[idx];
    // Also before opening it (Plan 1.5 spec §4.2).
    if !matches!(r.status, RecipientStatus::Sent | RecipientStatus::Delivered) {
        return Err(TransitionError::InvalidStatus);
    }
    r.status = RecipientStatus::Declined;
    r.status_times.declined = Some(now);
    state.status = EnvelopeStatus::Declined;
    state.status_times.declined = Some(now);
    effects.push(audit(
        "declined",
        [("recipient_id", recipient_id.to_string())],
    ));
    Ok(())
}

fn finalize(
    state: &mut EnvelopeState,
    now: OffsetDateTime,
    effects: &mut Vec<Effect>,
) -> Result<(), TransitionError> {
    if !state.all_acted() {
        return Err(TransitionError::InvalidStatus);
    }
    complete(state, now);
    // The envelope's own event, so it names no recipient.
    effects.push(audit("completed", []));
    Ok(())
}

/// Only a recipient whose turn it is can be asked to authenticate.
fn authentication_failed(
    state: &EnvelopeState,
    recipient_id: u32,
    effects: &mut Vec<Effect>,
) -> Result<(), TransitionError> {
    let idx = actor_index(state, recipient_id)?;
    if !matches!(
        state.recipients[idx].status,
        RecipientStatus::Sent | RecipientStatus::Delivered
    ) {
        return Err(TransitionError::InvalidStatus);
    }
    effects.push(audit(
        "authentication_failed",
        [("recipient_id", recipient_id.to_string())],
    ));
    Ok(())
}

/// A document as intake hands it to the core.
#[derive(Clone, PartialEq, Eq)]
pub struct Document {
    pub document_id: u32,
    pub name: String,
    pub file_extension: String,
    pub order: u32,
    pub bytes: Vec<u8>,
}

impl fmt::Debug for Document {
    /// Prints the length of the bytes, never the bytes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document")
            .field("document_id", &self.document_id)
            .field("name", &self.name)
            .field("file_extension", &self.file_extension)
            .field("order", &self.order)
            .field("bytes_len", &self.bytes.len())
            .finish()
    }
}
