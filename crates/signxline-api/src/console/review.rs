//! What an action would do, worked out by doing it: the action runs as it
//! would, and its transaction is rolled back at the end.
use super::*;
use crate::{
    envelopes::Gathered,
    write::{Before, Guard, Target, WriteError, Writer},
};
use aws_lc_rs::hmac;
use base64::Engine;
use serde::Deserialize;
use signxline_core::{
    envelope::{EnvelopeStatus, RecipientKind, RecipientStatus},
    mail::{Channel, MailKind, MailTo, own_or},
};
use signxline_store::RecipientRow;
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Action {
    Send,
    Correct,
    Resend,
    Void,
    Move,
    Restore,
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Correct => "correct",
            Self::Resend => "resend",
            Self::Void => "void",
            Self::Move => "move",
            Self::Restore => "restore",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Proposal {
    pub action: Action,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    changes: Option<Vec<Correction>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub resend: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    reason: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    folder: Option<String>,
}

fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Correction {
    id: String,
    name: String,
    email: String,
    order: u32,
}

impl Proposal {
    fn destination(&self) -> Result<Option<Folder>, ApiError> {
        match (self.action, self.folder.as_deref()) {
            (Action::Move, Some("recyclebin")) => Ok(Some(Folder::RecycleBin)),
            (Action::Restore, Some("inbox")) => Ok(Some(Folder::Inbox)),
            (Action::Restore, Some("sentitems")) => Ok(Some(Folder::SentItems)),
            (Action::Move | Action::Restore, _) | (_, Some(_)) => {
                Err(ApiError::InvalidRequestParameter)
            }
            _ => Ok(None),
        }
    }

    fn change(
        &self,
        fresh: &crate::write::Fresh,
        now: OffsetDateTime,
        person: &OnceLock<String>,
    ) -> Result<crate::write::Change<()>, ApiError> {
        use crate::{
            envelopes::transition_error,
            recipients::{self, PersonEdit, RecipientInput},
        };
        use signxline_core::envelope::{Action as Core, apply};
        if let Some(to) = self.destination()? {
            return Ok(crate::write::Change::new(
                crate::folders::move_transition(fresh, to, now)?,
                (),
            ));
        }
        let mut change = fresh.unchanged();
        if self.action == Action::Correct {
            if people::fixed(fresh) {
                return Err(ApiError::EnvelopeInvalidStatus);
            }
            let mut seen = std::collections::HashSet::new();
            for c in self.changes.iter().flatten() {
                let mut edit = || {
                    let id = recipients::checked_id(&c.id)?;
                    let row = fresh
                        .recipients
                        .iter()
                        .find(|r| r.recipient_id == id)
                        .ok_or(ApiError::InvalidRequestParameter)?;
                    if !row.status.is_unacted() || !seen.insert(id) {
                        return Err(ApiError::RecipientUpdateFailed);
                    }
                    let input =
                        RecipientInput::person(c.name.clone(), c.email.clone(), c.order, None);
                    let edit = PersonEdit::Put(Some(id), row.kind, Box::new(input), None);
                    recipients::edit_people(fresh, vec![edit], &mut change, now)
                };
                edit().inspect_err(|_| {
                    let _ = person.set(c.id.clone());
                })?;
            }
            // The turns are part of the state, not of the rows.
            if change.recipients_changed.is_empty() && change.state == fresh.state() {
                return Err(ApiError::InvalidRequestParameter);
            }
            if self.resend == Some(true) {
                change.take(apply(&change.state, &Core::Resend, now).map_err(transition_error)?);
                change.resend = true;
            }
        } else {
            let action = match self.action {
                Action::Void => Core::Void {
                    reason: self.reason.clone().unwrap_or_default(),
                },
                Action::Resend => Core::Resend,
                _ => return Err(ApiError::InvalidRequestParameter),
            };
            change.take(
                fresh
                    .sender_action(&action, now)
                    .map_err(transition_error)?,
            );
            change.resend = self.action == Action::Resend;
        }
        Ok(change)
    }
}

#[derive(Clone, Default, Serialize)]
pub(super) struct Review {
    /// Stands for all of this and for what it is about. Absent: it can't be
    /// confirmed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    delivery: Vec<Delivery>,
    mail: Vec<MailInfo>,
    /// Each is `kind:id` and has to be acknowledged.
    pub warnings: Vec<String>,
    errors: Vec<Problem>,
    deadlines: Vec<workflow::Due>,
    /// The reminders and the expiry that a send stores.
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<crate::notices::Notice>,
}

/// How a person learns of their turn.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Delivery {
    id: String,
    order: u32,
    method: &'static str,
    subject: String,
    body: String,
    /// Whether they get the completed files by mail.
    completion_copy: bool,
}

#[derive(Clone, Serialize)]
struct MailInfo {
    channel: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    members: Option<usize>,
    #[serde(skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    email: String,
    kind: &'static str,
    /// A host waits briefly. A rule may still choose somebody else.
    when: &'static str,
}

/// `target` is `envelope`, `file`, `person`, `field` or `text`, `path` the ID
/// or required field name, and `message` a key for the page’s own words.
#[derive(Clone, Serialize)]
struct Problem {
    target: &'static str,
    path: String,
    message: &'static str,
}

/// An action whose request was checked, to be tried while no transaction is
/// open.
pub(super) struct Trial {
    writer: Writer,
    id: EnvelopeId,
    version: u64,
    proposal: Proposal,
    seal: Seal,
}

/// A trial that ends for good in what its guard decides.
pub(super) struct Guarded {
    writer: Writer,
    id: EnvelopeId,
    version: u64,
    proposal: Proposal,
}

pub(super) enum Begun {
    Refused(Review),
    Trial(Box<Trial>),
}

/// Whether the caller may ask, and asks about the envelope as it is.
pub(super) async fn check(
    ctx: &mut Context<'_>,
    input: read::Id,
) -> Result<(Writer, String), ApiError> {
    let writer = read::open(ctx, Operation::Review(input), input.id).await?;
    let revision = revision::current(ctx, &writer, input.id).await?;
    revision::compare(policy::single(ctx.headers, "if-match"), &revision)?;
    Ok((writer, revision))
}

pub(super) async fn begin(
    ctx: &mut Context<'_>,
    id: EnvelopeId,
    (writer, revision): (Writer, String),
    proposal: &Proposal,
) -> Result<Begun, ApiError> {
    let target = Target::new(ctx.state, &writer, id, None);
    let gathered = Gathered::read_in(ctx.tx, &target)
        .await?
        .ok_or(ApiError::Busy)?;
    if (proposal.action != Action::Correct
        && (proposal.changes.is_some() || proposal.resend.is_some()))
        || (proposal.action != Action::Void && proposal.reason.is_some())
        || (proposal.action == Action::Correct
            && proposal.changes.as_ref().is_none_or(Vec::is_empty))
    {
        return Err(ApiError::InvalidRequestParameter);
    }
    ctx.entry
        .action(proposal.action, Some(gathered.fresh.envelope.status))?;
    let in_bin = gathered.fresh.envelope.folder == Folder::RecycleBin;
    if proposal.destination()?.is_some() {
        if in_bin != (proposal.action == Action::Restore) {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
    } else if in_bin {
        return Err(ApiError::EnvelopeInvalidStatus);
    } else if proposal.action == Action::Send {
        if gathered.fresh.envelope.status != EnvelopeStatus::Created {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        let dates = ctx.tx.account_dates(writer.account.id).await;
        let errors = problems(ctx.state, &gathered, &dates.map_err(store_error)?, ctx.now)?;
        if !errors.is_empty() {
            return Ok(Begun::Refused(Review {
                errors,
                ..Review::default()
            }));
        }
    } else if !gathered.fresh.envelope.status.is_open() || crate::workflow::unknown(&gathered.fresh)
    {
        return Err(ApiError::EnvelopeInvalidStatus);
    }
    let seal = Seal {
        entry: ctx.entry,
        key: hmac::Key::new(hmac::HMAC_SHA256, ctx.secret.expose().as_bytes()),
        action: proposal.action,
        about: serde_json::to_string(&(&ctx.grant.scope, id, revision, proposal))
            .map_err(|_| ApiError::Internal)?,
    };
    let version = gathered.fresh.envelope.version;
    Ok(Begun::Trial(Box::new(Trial {
        writer,
        id,
        version,
        proposal: proposal.clone(),
        seal,
    })))
}

/// What the sender has to put right first. The send itself would name only
/// the first of these, and seldom what it is about.
fn problems(
    state: &ApiState,
    gathered: &Gathered,
    dates: &signxline_store::DateSettings,
    now: OffsetDateTime,
) -> Result<Vec<Problem>, ApiError> {
    let fresh = &gathered.fresh;
    let mut all = Vec::new();
    let mut add = |target, path: String, message| {
        all.push(Problem {
            target,
            path,
            message,
        });
    };
    let account = fresh.account_fields()?;
    match crate::account_fields::require_filled(account, &fresh.custom_fields) {
        Err(ApiError::RequiredFieldEmpty { field_id }) => {
            let field = account
                .rows
                .iter()
                .find(|f| f.field_id == field_id)
                .ok_or(ApiError::Internal)?;
            add("envelope", field.name.clone(), "requiredCustomField");
        }
        other => other?,
    }
    if fresh.documents.is_empty() {
        add("envelope", String::new(), "noFiles");
    }
    if !fresh.recipients.iter().any(|r| r.kind.can_act()) {
        add("envelope", String::new(), "noPeople");
    }
    let plan = fresh.workflow.as_ref().and_then(crate::workflow::schedule);
    if plan.is_some_and(|rule| crate::workflow::deadline(rule, now).is_err()) {
        add("envelope", String::new(), "datePassed");
    }
    for document in preparation::preparation(state, gathered, None) {
        if document.state != "ready" {
            add("file", document.id, document.state);
        }
    }
    for text in pages::missing(gathered) {
        if text.required {
            add("text", text.id, "missing");
        }
    }
    let slot = crate::workflow::open_slot(&fresh.steps)?;
    for r in &fresh.recipients {
        if r.incomplete_role(slot) {
            add("person", r.recipient_id.to_string(), "role");
        }
    }
    // This holds the envelope, so what takes long is left to the trial, which
    // names one of them only.
    if fields::options(&gathered.tabs) > fields::MAX_OPTIONS {
        return Ok(all);
    }
    let unfit = crate::complete::unfit(
        &state.fonts,
        &gathered.tabs,
        &gathered.pages,
        &fresh.recipients,
        dates,
        now,
    )?;
    for tab in unfit {
        add("field", tab.to_string(), "clipped");
    }
    Ok(all)
}

/// What the refused action was about.
fn refused(error: ApiError) -> Result<Problem, ApiError> {
    use ApiError::*;
    let path = match &error {
        Internal
        | Busy
        | EnvelopeDoesNotExist
        | UserLacksPermissions
        | UserAuthenticationFailed => return Err(error),
        PdfValidationFailed { document_id }
        | FieldDoesNotFit { document_id, .. }
        | AnchorTagProcessingFailure { document_id }
        | AnchorTabStringNotFound { document_id }
        | UnableToLoadDocument { document_id } => document_id.to_string(),
        _ => String::new(),
    };
    Ok(Problem {
        target: if path.is_empty() { "envelope" } else { "file" },
        path,
        message: error.code(),
    })
}

impl Guarded {
    /// Runs the action. The receipt tells whether it came through.
    pub async fn run(self, state: &ApiState) -> Result<(), WriteError> {
        self.execute(state, &OnceLock::new()).await
    }

    async fn execute(self, state: &ApiState, person: &OnceLock<String>) -> Result<(), WriteError> {
        let target = Target::new(state, &self.writer, self.id, None);
        if self.proposal.action != Action::Send {
            return crate::write::write_envelope(
                &target,
                crate::write::Retry::Never {
                    version: self.version,
                },
                |fresh| self.proposal.change(fresh, target.now, person),
            )
            .await;
        }
        crate::envelopes::send_checked(&target, self.version)
            .await
            .map(|_| ())
    }
}

impl Trial {
    pub fn guarded<G: Guard + 'static>(self, guard: impl FnOnce(Seal) -> G) -> Guarded {
        let mut writer = self.writer;
        writer.guard = Some(Arc::new(guard(self.seal)));
        Guarded {
            writer,
            id: self.id,
            version: self.version,
            proposal: self.proposal,
        }
    }

    /// A review changes nothing and so can be asked for again and again. One
    /// runs at a time for an account, ahead of the memory that all share. Its
    /// files are cleared away even when nobody waits for the answer any more.
    pub async fn run(self, state: &Arc<ApiState>) -> Result<Option<Review>, ApiError> {
        if self.proposal.action != Action::Send {
            return self.rehearse(state).await;
        }
        let slot = crate::download::review_slot(self.writer.account.id).await?;
        let state = state.clone();
        tokio::spawn(async move {
            let review = self.rehearse(&state).await;
            drop(slot);
            review
        })
        .await
        .map_err(|e| ApiError::internal("review", &e))?
    }

    async fn rehearse(self, state: &ApiState) -> Result<Option<Review>, ApiError> {
        let rehearsal = Arc::new(Rehearsal {
            seal: self.seal,
            seen: OnceLock::new(),
        });
        let mut writer = self.writer;
        writer.guard = Some(rehearsal.clone());
        let trial = Guarded {
            writer,
            id: self.id,
            version: self.version,
            proposal: self.proposal,
        };
        let person = OnceLock::new();
        match trial.execute(state, &person).await {
            Err(WriteError::Stopped) => rehearsal.seen.get().cloned().ok_or(ApiError::Internal),
            Err(WriteError::Lost) => return Ok(None),
            Err(WriteError::Refused(error)) => Ok(Review {
                errors: vec![{
                    let mut problem = refused(error)?;
                    if let Some(id) = person.into_inner() {
                        problem.target = "person";
                        problem.path = id;
                    }
                    problem
                }],
                ..Review::default()
            }),
            Err(error) => Err(error.into()),
            Ok(()) => Err(ApiError::internal("review", &"a review was committed")),
        }
        .map(Some)
    }
}

/// Makes the token. Only the caller's own session gives the key.
pub(crate) struct Seal {
    pub(super) entry: policy::Entry,
    pub(super) action: Action,
    key: hmac::Key,
    /// The scope, envelope, revision and proposal.
    about: String,
}

impl Seal {
    pub(crate) fn check<T>(
        &self,
        fresh: &crate::write::Fresh,
        change: &crate::write::Change<T>,
    ) -> Result<(), ApiError> {
        self.entry
            .check_changes(fresh, &[], &[], change, Some(self.action))
    }
    /// Instants stay out: most count from the moment of the action.
    fn token(
        &self,
        review: &Review,
        rows: &Gathered,
        state: &ApiState,
        dates: &signxline_store::DateSettings,
        rules: &crate::account_settings::Rules,
    ) -> Result<String, ApiError> {
        let files: Vec<_> = preparation::preparation(state, rows, None)
            .into_iter()
            .map(|d| (d.id, d.revision))
            .collect();
        let due: Vec<_> = review
            .deadlines
            .iter()
            .filter(|d| d.person.is_none())
            .map(|d| d.kind)
            .collect();
        let parts = (
            &self.about,
            (&dates.date_format, &dates.time_zone),
            (format!("{rules:?}"), &review.notice),
            (&review.delivery, &review.mail, &review.warnings, due),
            files,
            fields::fields(rows),
        );
        let bytes = serde_json::to_vec(&parts).map_err(|_| ApiError::Internal)?;
        let tag = hmac::sign(&self.key, &bytes);
        Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(tag))
    }
}

/// Notes what the write did, then stops it.
struct Rehearsal {
    seal: Seal,
    seen: OnceLock<Review>,
}

#[async_trait::async_trait]
impl Guard for Rehearsal {
    fn seal(&self) -> &Seal {
        &self.seal
    }
    async fn last(
        &self,
        tx: &mut dyn Tx,
        target: &Target<'_>,
        before: Before<'_>,
    ) -> Result<(), WriteError> {
        let review = effects(tx, target, before, &self.seal).await?;
        let _ = self.seen.set(review);
        Err(WriteError::Stopped)
    }
}

fn named(kind: MailKind) -> &'static str {
    match kind {
        MailKind::Invitation => "invitation",
        MailKind::Reminder => "reminder",
        MailKind::Warning => "warning",
        MailKind::Declined => "declined",
        MailKind::Voided => "voided",
        MailKind::Completed => "completed",
        MailKind::NotSent => "notSent",
        MailKind::NoMatch => "noMatch",
        MailKind::TextFailed => "textFailed",
    }
}

/// Reads what the transaction has written.
pub(super) async fn effects(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    before: Before<'_>,
    seal: &Seal,
) -> Result<Review, ApiError> {
    let rows = Gathered::read_in(tx, target).await?.ok_or(ApiError::Busy)?;
    let fresh = &rows.fresh;
    let sender = tx
        .get_user(fresh.envelope.sender_user_id)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::Internal)?;
    let slot = crate::workflow::open_slot(&fresh.steps)?;
    let mut people: Vec<&RecipientRow> = fresh.recipients.iter().collect();
    people.sort_by_key(|r| (r.routing_order, r.recipient_id));

    let mut counts = std::collections::BTreeMap::new();
    for id in people.iter().filter_map(|r| r.group_id()) {
        if let std::collections::btree_map::Entry::Vacant(entry) = counts.entry(id) {
            entry.insert(tx.mail_members(id, None).await.map_err(store_error)?.len());
        }
    }
    let mail = |to: Option<&RecipientRow>, kind: MailKind, when, channel: Channel| {
        let text = channel == Channel::Sms;
        let host = to.and_then(|r| r.host.as_ref());
        let (name, email): (&str, &str) = match (to, host) {
            (None, _) => (&sender.name, &sender.email),
            (
                Some(RecipientRow {
                    group: Some(group), ..
                }),
                _,
            ) => (&group.name, ""),
            // The host is told of the guest's turn, the guest gets the files.
            (_, Some(h)) if kind != MailKind::Completed => (&h.name, &h.email),
            (Some(r), _) => (r.person().name, r.person().email),
        };
        let when = if to.is_some_and(|r| slot == Some(r.recipient_id)) {
            "maybe"
        } else if host.is_some() && kind == MailKind::Invitation && when == "now" {
            "soon"
        } else {
            when
        };
        MailInfo {
            members: to.and_then(RecipientRow::group_id).map(|id| counts[&id]),
            name: name.to_owned(),
            channel: match to.and_then(RecipientRow::messaged) {
                Some(phone) if text && phone.whatsapp() => "whatsapp",
                _ if text => "text",
                _ => "mail",
            },
            email: if text {
                to.and_then(RecipientRow::messaged)
                    .map(|p| format!("••••{}", &p.e164[p.e164.len() - 2..]))
                    .unwrap_or_default()
            } else {
                email.to_owned()
            },
            kind: named(kind),
            when,
        }
    };
    let mut mails = Vec::new();
    for m in &before.mails {
        let to = match m.to {
            MailTo::Sender => None,
            MailTo::Recipient(id) | MailTo::Text(id) => Some(
                *people
                    .iter()
                    .find(|r| r.recipient_id == id)
                    .ok_or(ApiError::Internal)?,
            ),
        };
        mails.push(mail(to, m.kind, "now", m.to.channel()));
    }
    if fresh.envelope.status.is_open() && seal.action != Action::Resend {
        for r in &people {
            let waits = r.kind.can_act() && r.status == RecipientStatus::Created;
            if waits && r.client_user_id.is_none() {
                mails.extend(
                    crate::mails::channels(r)
                        .map(|c| mail(Some(r), MailKind::Invitation, "later", c)),
                );
            }
        }
        mails.push(mail(None, MailKind::Completed, "end", Channel::Email));
        for r in people
            .iter()
            .filter(|r| slot == Some(r.recipient_id) || crate::complete::gets_copy(r))
        {
            mails.extend(
                crate::mails::channels(r).map(|c| mail(Some(r), MailKind::Completed, "end", c)),
            );
        }
    }

    let delivery = people.iter().map(|r| Delivery {
        id: r.recipient_id.to_string(),
        order: r.routing_order,
        method: match r.kind {
            _ if slot == Some(r.recipient_id) => "decided",
            RecipientKind::CarbonCopy => "copy",
            _ if r.client_user_id.is_some() => "application",
            _ if r.host.is_some() => "host",
            _ => super::people::way(r).unwrap_or("mail"),
        },
        subject: own_or(&r.email_subject, &fresh.envelope.email_subject),
        body: own_or(&r.email_body, &fresh.envelope.email_blurb),
        completion_copy: crate::complete::gets_copy(r),
    });
    let mut review = Review {
        token: None,
        delivery: delivery.collect(),
        mail: mails,
        warnings: fields::overlapping(&fields::fields(&rows))
            .map(|id| format!("overlap:{id}"))
            .collect(),
        errors: Vec::new(),
        deadlines: match seal.action {
            Action::Move | Action::Restore => Vec::new(),
            _ => workflow::due(tx, fresh, target.now).await?,
        },
        notice: match seal.action {
            Action::Send => Some(
                crate::notices::effective(
                    fresh.workflow.as_ref(),
                    &before.fresh.rules()?.notification,
                    true,
                )?
                .into(),
            ),
            _ => None,
        },
    };
    if seal.action != Action::Send {
        review.warnings.clear();
        review.delivery.clear();
    }
    if let Some(at) = read::purge_at(target.state, &fresh.envelope)? {
        review.deadlines.push(workflow::Due {
            kind: "purge",
            person: None,
            at,
        });
    }
    let dates = tx
        .account_dates(target.account().id)
        .await
        .map_err(store_error)?;
    // The rules that the write went by. On PostgreSQL a read now may find others.
    let rules = before.fresh.rules()?;
    review.token = Some(seal.token(&review, &rows, target.state, &dates, rules)?);
    Ok(review)
}
