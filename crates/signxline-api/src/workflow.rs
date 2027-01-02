//! Workflow resources share the envelope's optimistic write and audit.
use crate::envelopes::store_error;
use crate::{
    envelopes::{PathParams, path_envelope_id, path_param},
    error::ApiError,
    guard::Caller,
    json::ApiJson,
    state::ApiState,
    write::{Change, Fresh, Retry, Target, audit_effect, millis, route_plan, write_envelope},
};
use ApiError::{
    InvalidRequestParameter as Invalid, ResourceNotFound as Missing,
    WorkflowUpdateNotAllowed as Frozen,
};
use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
pub use signxline_core::workflow::DelayRule;
use signxline_core::{
    envelope::{EnvelopeStatus, Folder, RecipientState, RecipientStatus},
    workflow::{GateState, RoutePhase, RoutePlan},
};
use signxline_store::{RecipientRow, StepRow, WorkflowRow};
use std::sync::{Arc, OnceLock};
use time::{Date, Duration, OffsetDateTime, format_description::well_known::Rfc3339};

pub(crate) mod conditions;
use conditions::{Routing, RoutingInput};
use signxline_core::conditions::BoundFilter;

fn digits(s: &str) -> Result<u32, ApiError> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Invalid);
    }
    s.parse().map_err(|_| Invalid)
}

fn midnight(s: &str) -> Result<OffsetDateTime, ApiError> {
    let (y, m, d) = if let [y, m, d] = s.split('-').collect::<Vec<_>>()[..] {
        (y, m, d)
    } else if let [m, d, y] = s.split('/').collect::<Vec<_>>()[..] {
        (y, m, d)
    } else {
        return Err(Invalid);
    };
    if (y.len(), m.len(), d.len()) != (4, 2, 2) {
        return Err(Invalid);
    }
    Ok(Date::from_calendar_date(
        digits(y)? as i32,
        (digits(m)? as u8).try_into().map_err(|_| Invalid)?,
        digits(d)? as u8,
    )
    .map_err(|_| Invalid)?
    .midnight()
    .assume_utc())
}

pub fn parse_rule(
    delay: Option<&str>,
    resume_date: Option<&str>,
    now: OffsetDateTime,
    schedule: bool,
) -> Result<DelayRule, ApiError> {
    let limit = Duration::days(30);
    match (delay, resume_date) {
        (Some(raw), None) => {
            let (days, clock) = match raw.split_once('.') {
                Some((days, clock)) => (digits(days)?, clock),
                None => (0, raw),
            };
            let [h, m, s] = clock.split(':').collect::<Vec<_>>()[..] else {
                return Err(Invalid);
            };
            if h.len() > 2 || m.len() != 2 || s.len() != 2 {
                return Err(Invalid);
            }
            let (h, m, s) = (digits(h)?, digits(m)?, digits(s)?);
            if days > 30 || h > 23 || m > 59 || s > 59 {
                return Err(Invalid);
            }
            let span = Duration::seconds((days * 86400 + h * 3600 + m * 60 + s).into());
            if span.is_zero() || span > limit || now.checked_add(span).is_none() {
                return Err(Invalid);
            }
            Ok(DelayRule::Duration(span))
        }
        (None, Some(raw)) => {
            let at = if schedule && raw.len() == 10 {
                midnight(raw)?
            } else {
                OffsetDateTime::parse(raw, &Rfc3339).map_err(|_| Invalid)?
            };
            if at - now > limit || (schedule && at <= now) {
                return Err(Invalid);
            }
            Ok(DelayRule::Instant(at))
        }
        _ => Err(Invalid),
    }
}

/// Read-only fields of our own answers are ignored, as unknown ones are.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowInput {
    workflow_status: Option<String>,
    workflow_steps: Option<Vec<StepInput>>,
    #[serde(default, deserialize_with = "crate::model::unless_empty")]
    scheduled_sending: Option<ScheduleInput>,
}

/// When to send. As above, `status` and its own `resumeDate` are read-only.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleInput {
    rules: Option<Vec<RuleInput>>,
    #[serde(default, deserialize_with = "crate::fields::asks")]
    bulk_list_id: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuleInput {
    delay: Option<String>,
    resume_date: Option<String>,
}

impl ScheduleInput {
    fn rule(self, now: OffsetDateTime) -> Result<Value, ApiError> {
        if self.bulk_list_id {
            return Err(ApiError::NotImplementedInThisRelease {
                field: "bulkListId",
            });
        }
        one_rule(self.rules, now, true)
    }
}

/// How long a routing order waits, with the same read-only fields.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelayInput {
    rules: Option<Vec<RuleInput>>,
}

/// The one rule of `rules` as it is stored: a delay as given, a date in UTC.
fn one_rule(
    rules: Option<Vec<RuleInput>>,
    now: OffsetDateTime,
    schedule: bool,
) -> Result<Value, ApiError> {
    let [rule] = <[RuleInput; 1]>::try_from(rules.unwrap_or_default()).map_err(|_| Invalid)?;
    let given = |s: Option<String>| s.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let (delay, date) = (given(rule.delay), given(rule.resume_date));
    Ok(
        match parse_rule(delay.as_deref(), date.as_deref(), now, schedule)? {
            DelayRule::Duration(_) => json!({"delay":delay}),
            DelayRule::Instant(at) => json!({"resumeDate":utc(at)?}),
        },
    )
}

pub(crate) fn delay(s: &StepRow) -> Option<&Value> {
    s.rule.get("delay")
}

/// When the delay of a step that is reached now is over. A date may have passed.
pub(crate) fn due(s: &StepRow, now: OffsetDateTime) -> Result<Option<i64>, ApiError> {
    delay(s).map(|rule| end(rule, now, false)).transpose()
}

/// The step that waits for the clock, and when it is over.
pub(crate) fn countdown<'a>(
    p: Option<&WorkflowRow>,
    steps: &'a [StepRow],
) -> Option<(&'a StepRow, i64)> {
    let id = p
        .filter(|p| p.phase == "waiting")?
        .current_step_id
        .as_ref()?;
    let s = steps.iter().find(|s| s.step_id == *id)?;
    Some((s, s.resume_at?))
}

fn utc(at: OffsetDateTime) -> Result<String, ApiError> {
    crate::model::date_time(at.to_offset(time::UtcOffset::UTC))
}

pub(crate) fn schedule(p: &WorkflowRow) -> Option<&Value> {
    p.definition.get("scheduledSending")
}

/// Checked again whenever its clock starts: a planned date may have passed.
pub(crate) fn deadline(rule: &Value, now: OffsetDateTime) -> Result<i64, ApiError> {
    end(rule, now, true)
}

fn end(rule: &Value, now: OffsetDateTime, schedule: bool) -> Result<i64, ApiError> {
    let (delay, date) = (rule["delay"].as_str(), rule["resumeDate"].as_str());
    Ok(millis(match parse_rule(delay, date, now, schedule)? {
        DelayRule::Duration(span) => now + span,
        DelayRule::Instant(at) => at,
    }))
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepInput {
    action: String,
    trigger_on_item: String,
    #[serde(default, deserialize_with = "crate::model::opt_str_or_num")]
    item_id: Option<String>,
    status: Option<String>,
    #[serde(default, deserialize_with = "crate::model::unless_empty")]
    delayed_routing: Option<DelayInput>,
    #[serde(default, deserialize_with = "crate::model::unless_empty")]
    recipient_routing: Option<RoutingInput>,
}

impl StepInput {
    fn row(self, now: OffsetDateTime) -> Result<StepRow, ApiError> {
        if self.action != "pause_before"
            || self.trigger_on_item != "routing_order"
            || self.status.is_some_and(|s| s != "pending")
        {
            return Err(Invalid);
        }
        let mut rule = json!({"version":1});
        if let Some(delay) = self.delayed_routing {
            rule["delay"] = one_rule(delay.rules, now, false)?;
        }
        let routing = self.recipient_routing.map(RoutingInput::check);
        let routing = routing.transpose()?;
        let mut step = StepRow {
            step_id: uuid::Uuid::new_v4().to_string(),
            routing_order: digits(&self.item_id.ok_or(Invalid)?)?,
            rule,
            status: GateState::Pending,
            triggered_at: None,
            resume_at: None,
            completed_at: None,
            selected_rule_order: None,
            selected_label: None,
        };
        if let Some(routing) = routing {
            routing.store(&mut step)?;
        }
        Ok(step)
    }
}

pub(crate) fn validate_graph(steps: &[StepRow], actors: &[RecipientState]) -> Result<(), ApiError> {
    let mut orders = std::collections::BTreeSet::new();
    for s in steps {
        if !orders.insert(s.routing_order)
            || !actors
                .iter()
                .any(|r| r.kind.can_act() && r.routing_order == s.routing_order)
        {
            return Err(Invalid);
        }
    }
    let mut conditional = 0;
    for s in steps {
        if let Some(routing) = Routing::of(s)? {
            conditional += 1;
            if conditional > 1 || !routing.fits(s.routing_order, actors) {
                return Err(Invalid);
            }
        }
    }
    Ok(())
}

/// The step with the conditional signer, and their rules.
pub(crate) fn conditional(steps: &[StepRow]) -> Result<Option<(&StepRow, Routing)>, ApiError> {
    for s in steps {
        if let Some(routing) = Routing::of(s)? {
            return Ok(Some((s, routing)));
        }
    }
    Ok(None)
}

/// The signer nobody has been chosen for, yet or at all. Only those who manage
/// the envelope hear of them.
pub(crate) fn open_slot(steps: &[StepRow]) -> Result<Option<u32>, ApiError> {
    let found = conditional(steps)?;
    Ok(found
        .filter(|(s, _)| s.selected_label.is_none())
        .map(|(_, routing)| routing.slot))
}

/// Ties the conditions to the fields that were placed, when the envelope is
/// sent. Groups, a conditional signer and a guest who
/// signs in person may be without an address.
pub(crate) async fn bind(
    tx: &mut dyn signxline_store::Tx,
    target: &Target<'_>,
    generation: u64,
    steps: &mut [StepRow],
) -> Result<(), ApiError> {
    let (a, v, id) = (target.account().id, target.viewer(), target.envelope_id);
    let rows = tx
        .recipients(a, &v, id, signxline_store::EnvelopeKind::Envelope)
        .await
        .map_err(store_error)?;
    let slot = open_slot(steps)?;
    let mut nobody = rows.iter().filter(|r| !r.is_filled() && r.host.is_none());
    if let Some(r) = nobody.find(|r| Some(r.recipient_id) != slot) {
        return Err(ApiError::InvalidEmailAddressForRecipient {
            recipient_id: r.recipient_id.to_string(),
        });
    }
    for step in &mut *steps {
        if let Some(mut routing) = Routing::of(step)? {
            let tabs = tx
                .tabs(
                    a,
                    &v,
                    id,
                    signxline_store::EnvelopeKind::Envelope,
                    &Default::default(),
                )
                .await;
            routing.bind(step.routing_order, &rows, &tabs.map_err(store_error)?)?;
            routing.store(step)?;
            tx.save_steps(a, id, generation, steps)
                .await
                .map_err(store_error)?;
            break;
        }
    }
    Ok(())
}

pub(crate) fn initial_pause(p: &WorkflowRow) -> bool {
    p.definition["initialPause"] == true
}

fn initial(f: &Fresh) -> bool {
    f.workflow.as_ref().is_some_and(initial_pause)
}

/// Whether nobody is reached yet though the envelope is sent, or nobody will be
/// when this draft is.
pub(crate) fn held(p: &WorkflowRow) -> bool {
    p.released_at.is_none()
        && (p.armed_at.is_some()
            || p.trial_since.is_some()
            || initial_pause(p)
            || schedule(p).is_some())
}

/// A send that is not dispatched yet, or a new date for one.
pub(crate) fn arm(p: &mut WorkflowRow, now: OffsetDateTime) -> Result<(), ApiError> {
    p.send_due = schedule(p).map(|rule| deadline(rule, now)).transpose()?;
    p.schedule_ready = false;
    if p.armed_at.is_none() {
        p.armed_at = Some(millis(now));
        p.manual_hold = initial_pause(p);
    }
    Ok(())
}

pub(crate) fn disarm(p: &mut WorkflowRow) {
    p.phase = "draft".into();
    p.current_step_id = None;
    p.armed_at = None;
    p.send_due = None;
    p.released_at = None;
    p.expires_at = None;
    p.manual_hold = false;
    p.schedule_ready = false;
    p.trial_since = None;
}

/// A hold that the sender can end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Hold {
    /// Of the send at this time.
    Initial(Option<i64>),
    Order(String),
}

fn hold(f: &Fresh) -> Option<Hold> {
    let p = f.workflow.as_ref()?;
    match p.phase.as_str() {
        "armed" if p.manual_hold => Some(Hold::Initial(p.armed_at)),
        // The clock ends a delay.
        "waiting" if countdown(Some(p), &f.steps).is_none() => {
            p.current_step_id.clone().map(Hold::Order)
        }
        _ => None,
    }
}

/// Ends the current hold. `seen` has the one that the first try of this request
/// found: a retry must not end the next one.
pub(crate) fn resume_current<T>(
    f: &Fresh,
    seen: &OnceLock<Hold>,
    now: OffsetDateTime,
    value: T,
) -> Result<Change<T>, ApiError> {
    let current = hold(f).ok_or(Frozen)?;
    let initial = matches!(current, Hold::Initial(_));
    if *seen.get_or_init(|| current.clone()) != current || f.failed() {
        return Err(Frozen);
    }
    let waits = initial
        && f.workflow.as_ref().is_some_and(|p| {
            (p.send_due.is_some() && !p.schedule_ready) || p.trial_since.is_some()
        });
    let mut c = if waits {
        // The planned date still holds it.
        f.unchanged().with(value)
    } else {
        let next = signxline_core::workflow::resume(&f.state(), now).map_err(|_| Frozen)?;
        Change::new(next, value)
    };
    c.resume = true;
    // The end of a step is audited where its row is written.
    if initial {
        c.events.insert(
            0,
            (
                audit_effect(
                    if waits {
                        "workflow_resume"
                    } else {
                        "workflow_dispatch"
                    },
                    Default::default(),
                ),
                f.envelope.status,
            ),
        );
    }
    Ok(c)
}
pub(crate) fn present(f: &Fresh) -> bool {
    exists(&f.steps, f.workflow.as_ref())
}
fn exists(steps: &[StepRow], policy: Option<&WorkflowRow>) -> bool {
    !steps.is_empty()
        || policy.is_some_and(|p| {
            initial_pause(p) || p.manual_hold || p.send_due.is_some() || schedule(p).is_some()
        })
}

fn step_value(s: &StepRow) -> Result<Value, ApiError> {
    let status = match s.status {
        GateState::Pending => "pending",
        GateState::Waiting => "paused",
        GateState::Released | GateState::Skipped => "completed",
    };
    let mut value = json!({"workflowStepId":s.step_id,"itemId":s.routing_order.to_string(),"action":"pause_before","triggerOnItem":"routing_order","status":status});
    for (key, at) in [
        ("triggeredDate", s.triggered_at),
        ("completedDate", s.completed_at),
    ] {
        if let Some(ms) = at {
            value[key] = instant(ms)?.into();
        }
    }
    if delay(s).is_some() {
        value["delayedRouting"] = delay_value(s)?;
    }
    if let Some(routing) = Routing::of(s)? {
        value["recipientRouting"] = routing.value();
    }
    Ok(value)
}

fn delay_value(s: &StepRow) -> Result<Value, ApiError> {
    let mut v = planned(delay(s).ok_or(Missing)?);
    v["status"] = json!(match s.status {
        GateState::Pending => "pending",
        GateState::Waiting => "started",
        GateState::Released | GateState::Skipped => "completed",
    });
    if let Some(ms) = s.resume_at {
        v["resumeDate"] = instant(ms)?.into();
    }
    Ok(v)
}

fn definition(steps: &[StepRow], status: &str) -> Result<Value, ApiError> {
    let values = steps
        .iter()
        .map(step_value)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({"workflowStatus":status,"workflowSteps":values}))
}

/// `step` as it is shown. Nothing waits in an envelope that was voided or
/// declined.
fn settled_step(step: &StepRow, over: bool) -> StepRow {
    let mut step = step.clone();
    if over && matches!(step.status, GateState::Pending | GateState::Waiting) {
        step.status = GateState::Skipped;
        step.resume_at = None;
    }
    step
}
fn is_over(policy: Option<&WorkflowRow>) -> bool {
    policy.is_some_and(|p| matches!(p.phase.as_str(), "voided" | "declined"))
}
fn shown(f: &Fresh, id: &str) -> Result<StepRow, ApiError> {
    let step = f.steps.iter().find(|s| s.step_id == id).ok_or(Missing)?;
    Ok(settled_step(step, is_over(f.workflow.as_ref())))
}

pub fn read_definition(f: &Fresh) -> Result<Value, ApiError> {
    read(&f.steps, f.workflow.as_ref())?.ok_or(Missing)
}

/// None without a workflow.
pub(crate) fn read(
    steps: &[StepRow],
    policy: Option<&WorkflowRow>,
) -> Result<Option<Value>, ApiError> {
    if !exists(steps, policy) {
        return Ok(None);
    }
    let p = policy.ok_or(ApiError::Internal)?;
    let status = match p.phase.as_str() {
        "draft" if initial_pause(p) => "paused",
        "draft" => "pending",
        "waiting" => "paused",
        _ if p.manual_hold => "paused",
        "completed" | "voided" | "declined" => "completed",
        _ => "in_progress",
    };
    let over = is_over(policy);
    let steps: Vec<_> = steps.iter().map(|s| settled_step(s, over)).collect();
    let mut v = definition(&steps, status)?;
    if let Some(rule) = schedule(p) {
        v["scheduledSending"] = schedule_value(p, rule)?;
    }
    if let Some(id) = p.current_step_id.as_ref().filter(|_| !over) {
        v["currentWorkflowStepId"] = json!(id)
    }
    Ok(Some(v))
}

fn schedule_value(p: &WorkflowRow, rule: &Value) -> Result<Value, ApiError> {
    let mut v = planned(rule);
    if p.phase != "draft" {
        let started = p.phase == "armed";
        v["status"] = json!(if started { "started" } else { "completed" });
    }
    if let Some(ms) = p.send_due {
        v["resumeDate"] = instant(ms)?.into();
    }
    Ok(v)
}

pub(crate) fn instant(ms: i64) -> Result<String, ApiError> {
    let at = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .map_err(|_| ApiError::Internal)?;
    crate::model::date_time(at)
}

pub fn get_step(f: &Fresh, id: &str) -> Result<Value, ApiError> {
    step_value(&shown(f, id)?)
}

#[derive(Clone, Debug)]
pub(crate) struct Edit {
    pub steps: Vec<StepRow>,
    pub paused: bool,
    /// The rule of a planned send.
    pub schedule: Option<Value>,
}

fn edit<T>(f: &Fresh, mut edit: Edit, value: T) -> Result<Change<T>, ApiError> {
    let mut c = f.unchanged().with(value);
    if armed(f) {
        signxline_core::workflow::reset_intent(&mut c.state).map_err(|_| Frozen)?;
        c.events.push((
            audit_effect("workflow_cancel", Default::default()),
            c.state.status,
        ));
    } else if f.envelope.status != EnvelopeStatus::Created
        || f.envelope.folder == Folder::RecycleBin
        || f.envelope.sent_at.is_some()
    {
        return Err(Frozen);
    }
    edit.steps.sort_by_key(|s| s.routing_order);
    validate_graph(&edit.steps, &c.state.recipients)?;
    c.state.route_plan = edit.plan(&f.recipients);
    c.definition = Some(edit);
    c.events.push((
        audit_effect("workflow_update", Default::default()),
        c.state.status,
    ));
    Ok(c)
}
impl WorkflowInput {
    /// The `recipientId` of the conditional signer, who needs no address.
    pub(crate) fn slot(&self) -> Option<u32> {
        let mut steps = self.workflow_steps.iter().flatten();
        steps.find_map(|s| s.recipient_routing.as_ref()?.slot())
    }

    /// Whether it asks to end a hold rather than to describe a workflow.
    pub(crate) fn resumes(&self) -> bool {
        self.workflow_status
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("in_progress"))
            && self.workflow_steps.as_ref().is_none_or(Vec::is_empty)
            && self.scheduled_sending.is_none()
    }

    /// The workflow of a draft, checked as far as it can be without the
    /// recipients.
    pub(crate) fn edit(self, now: OffsetDateTime) -> Result<Edit, ApiError> {
        let schedule = self.scheduled_sending.map(|s| s.rule(now)).transpose()?;
        let status = self.workflow_status.map(|s| s.trim().to_ascii_lowercase());
        let paused = match status.as_deref() {
            Some("paused") => true,
            None | Some("" | "pending") => false,
            _ => return Err(Invalid),
        };
        let mut steps = self
            .workflow_steps
            .into_iter()
            .flatten()
            .map(|s| s.row(now))
            .collect::<Result<Vec<_>, _>>()?;
        if !paused && steps.is_empty() && schedule.is_none() {
            return Err(Invalid);
        }
        steps.sort_by_key(|s| s.routing_order);
        Ok(Edit {
            steps,
            paused,
            schedule,
        })
    }
}

impl Edit {
    /// In the envelope's policy. The steps have rows of their own.
    pub(crate) fn store(&self, p: &mut WorkflowRow) {
        p.definition = json!({"version":1,"initialPause":self.paused});
        if let Some(rule) = &self.schedule {
            p.definition["scheduledSending"] = rule.clone();
        }
    }

    pub(crate) fn plan(&self, recipients: &[RecipientRow]) -> RoutePlan {
        let mut plan = route_plan(None, &self.steps, recipients);
        if self.held() {
            plan.phase = RoutePhase::Held;
        }
        plan
    }

    pub(crate) fn held(&self) -> bool {
        self.paused || self.schedule.is_some()
    }

    fn of(f: &Fresh) -> Edit {
        Edit {
            steps: f.steps.clone(),
            paused: initial(f),
            schedule: f.workflow.as_ref().and_then(schedule).cloned(),
        }
    }

    /// Steps at the same order keep their IDs.
    fn keep_ids(&mut self, f: &Fresh) {
        for s in &mut self.steps {
            if let Some(old) = f
                .steps
                .iter()
                .find(|old| old.routing_order == s.routing_order)
            {
                s.step_id.clone_from(&old.step_id)
            }
        }
    }
}

/// The workflow of an envelope update on a draft, which the same request may
/// send.
pub(crate) fn define(f: &Fresh, input: &Edit) -> Result<Change<()>, ApiError> {
    let mut new = input.clone();
    new.keep_ids(f);
    if armed(f) {
        return Err(Frozen);
    }
    edit(f, new, ())
}

/// Replaces the whole definition. Before the dispatch this takes the send back.
pub fn replace_definition(
    f: &Fresh,
    input: WorkflowInput,
    now: OffsetDateTime,
) -> Result<Change<Value>, ApiError> {
    if input.resumes() && f.envelope.sent_at.is_some() {
        return Err(Frozen);
    }
    let mut new = input.edit(now)?;
    new.keep_ids(f);
    let status = if new.paused { "paused" } else { "pending" };
    let mut value = definition(&new.steps, status)?;
    if let Some(rule) = &new.schedule {
        value["scheduledSending"] = planned(rule);
    }
    edit(f, new, value)
}

/// A rule whose clock doesn't run yet.
fn planned(rule: &Value) -> Value {
    let mut v = json!({"status":"pending","rules":[rule]});
    if let Some(at) = rule.get("resumeDate") {
        v["resumeDate"] = at.clone();
    }
    v
}
pub fn delete_definition(f: &Fresh) -> Result<Change<()>, ApiError> {
    if !present(f) {
        return Err(Missing);
    }
    let none = Edit {
        steps: vec![],
        paused: false,
        schedule: None,
    };
    edit(f, none, ())
}
pub fn create_step(
    f: &Fresh,
    input: StepInput,
    now: OffsetDateTime,
) -> Result<Change<Value>, ApiError> {
    settled(f)?;
    let s = input.row(now)?;
    let value = step_value(&s)?;
    let mut new = Edit::of(f);
    new.steps.push(s);
    edit(f, new, value)
}
/// In a draft, or while the step is still to come.
pub fn put_step(
    f: &Fresh,
    id: &str,
    input: StepInput,
    now: OffsetDateTime,
) -> Result<Change<Value>, ApiError> {
    let new = StepRow {
        step_id: id.into(),
        ..input.row(now)?
    };
    with_step(f, id, |s| {
        // The recipients of a sent envelope stay where they are.
        if f.envelope.sent_at.is_some()
            && (s.status != GateState::Pending || s.routing_order != new.routing_order)
        {
            return Err(Frozen);
        }
        let routing = Routing::of(s)?;
        *s = new.clone();
        if f.envelope.sent_at.is_some() {
            // The recipients were tried and their conditions tied to fields.
            match (routing, Routing::of(s)?) {
                (None, None) => {}
                (Some(old), Some(new)) if old.same(&new) => old.store(s)?,
                _ => return Err(Frozen),
            }
        }
        step_value(s)
    })
}

/// `f`'s workflow with the step `id` changed by `change`.
fn with_step<T>(
    f: &Fresh,
    id: &str,
    change: impl FnOnce(&mut StepRow) -> Result<T, ApiError>,
) -> Result<Change<T>, ApiError> {
    let mut new = Edit::of(f);
    let s = new.steps.iter_mut().find(|s| s.step_id == id);
    let s = s.ok_or(Missing)?;
    settled(f)?;
    let value = change(s)?;
    if f.envelope.sent_at.is_none() {
        return edit(f, new, value);
    }
    if !f.envelope.status.is_open() || f.failed() || f.envelope.folder == Folder::RecycleBin {
        return Err(Frozen);
    }
    let mut c = f.unchanged().with(value);
    c.definition = Some(new);
    let details = std::collections::BTreeMap::from([("step_id".to_owned(), id.to_owned())]);
    c.events
        .push((audit_effect("workflow_update", details), f.envelope.status));
    Ok(c)
}

pub fn get_delay(f: &Fresh, id: &str) -> Result<Value, ApiError> {
    delay_value(&shown(f, id)?)
}

/// Sets the delay of a step that is still to come, or starts a running one
/// again with another rule.
pub fn put_delay(
    f: &Fresh,
    id: &str,
    input: DelayInput,
    now: OffsetDateTime,
) -> Result<Change<Value>, ApiError> {
    let rule = one_rule(input.rules, now, false)?;
    with_step(f, id, |s| {
        let runs = s.status == GateState::Waiting && delay(s).is_some();
        if s.status != GateState::Pending && !runs {
            return Err(Frozen);
        }
        s.rule["delay"] = rule;
        if runs {
            s.resume_at = due(s, now)?;
        }
        delay_value(s)
    })
}

/// Before the step is reached. What is left is a pause that the sender ends.
pub fn delete_delay(f: &Fresh, id: &str) -> Result<Change<()>, ApiError> {
    get_delay(f, id)?;
    with_step(f, id, |s| {
        if s.status != GateState::Pending {
            return Err(Frozen);
        }
        if let Some(rule) = s.rule.as_object_mut() {
            rule.remove("delay");
        }
        Ok(())
    })
}
/// Only a change of the whole definition takes a send back.
fn settled(f: &Fresh) -> Result<(), ApiError> {
    if armed(f) { Err(Frozen) } else { Ok(()) }
}
pub fn delete_step(f: &Fresh, id: &str) -> Result<Change<()>, ApiError> {
    settled(f)?;
    let mut new = Edit::of(f);
    let i = new.steps.iter().position(|s| s.step_id == id);
    new.steps.remove(i.ok_or(Missing)?);
    edit(f, new, ())
}

pub fn get_schedule(f: &Fresh) -> Result<Value, ApiError> {
    let p = f.workflow.as_ref().ok_or(Missing)?;
    schedule_value(p, schedule(p).ok_or(Missing)?)
}

/// Plans the send of a draft that has a workflow, or gives a send that is not
/// dispatched yet a new date.
pub fn put_schedule(
    f: &Fresh,
    input: ScheduleInput,
    now: OffsetDateTime,
) -> Result<Change<Value>, ApiError> {
    if !present(f) {
        return Err(Missing);
    }
    let rule = input.rule(now)?;
    let mut value = planned(&rule);
    let mut new = Edit::of(f);
    new.schedule = Some(rule.clone());
    if !armed(f) {
        return edit(f, new, value);
    }
    if f.failed() {
        return Err(Frozen);
    }
    value["status"] = json!("started");
    value["resumeDate"] = instant(deadline(&rule, now)?)?.into();
    let mut c = f.unchanged().with(value);
    c.definition = Some(new);
    c.events.push((
        audit_effect("workflow_reschedule", Default::default()),
        f.envelope.status,
    ));
    Ok(c)
}

/// Only in a draft. Afterwards the whole workflow has to go.
pub fn delete_schedule(f: &Fresh) -> Result<Change<()>, ApiError> {
    get_schedule(f)?;
    settled(f)?;
    let mut new = Edit::of(f);
    new.schedule = None;
    edit(f, new, ())
}

/// Whether a later release wrote something here that this one doesn't know.
/// The console then changes nothing, as it can't tell what rests on it.
pub(crate) fn unknown(f: &Fresh) -> bool {
    let beyond = |v: &Value, known: &[&str]| {
        v.as_object()
            .is_none_or(|all| all.keys().any(|k| !known.contains(&k.as_str())))
    };
    f.workflow.as_ref().is_some_and(|p| {
        beyond(
            &p.definition,
            &["version", "initialPause", "scheduledSending"],
        ) || p.notification.as_ref().is_some_and(|n| {
            let known = [
                "version",
                "generation",
                "defaults",
                "nothing",
                "sent",
                "delay",
                "frequency",
                "lifetime",
                "warning",
                "explicit",
                "legacy",
            ];
            beyond(n, &known)
        })
    }) || f.steps.iter().any(|s| {
        beyond(
            &s.rule,
            &["version", "delay", "routing", "skippedRecipientId"],
        )
    })
}

pub(crate) fn structure_frozen(f: &Fresh) -> bool {
    present(f) && (f.envelope.sent_at.is_some() || armed(f))
}

/// Sent, but not dispatched yet. A draft with a schedule isn't.
pub(crate) fn armed(f: &Fresh) -> bool {
    f.workflow.as_ref().is_some_and(|p| p.phase == "armed")
}

pub(crate) fn check_edit<T>(f: &Fresh, c: &Change<T>) -> Result<(), ApiError> {
    if !present(f) {
        return Ok(());
    }
    if c.resend
        && !f.recipients.iter().any(|r| {
            r.kind.can_act()
                && matches!(r.status, RecipientStatus::Sent | RecipientStatus::Delivered)
        })
    {
        return Err(ApiError::EnvelopeInvalidStatus);
    }
    let armed = armed(f);
    let structure = !c.recipients_added.is_empty()
        || !c.recipients_removed.is_empty()
        || c.state.recipients.iter().any(|r| {
            f.recipients.iter().any(|old| {
                old.recipient_id == r.recipient_id && old.routing_order != r.routing_order
            })
        });
    if armed
        && (c.email_subject.is_some()
            || c.email_blurb.is_some()
            || c.envelope_id_stamping.is_some()
            || c.writes_items()
            || !c.recipients_changed.is_empty())
    {
        return Err(Frozen);
    }
    if armed || f.envelope.sent_at.is_some() {
        if structure
            || c.access.is_some()
            || c.recipients_changed.iter().any(|r| {
                f.recipients.iter().any(|old| {
                    old.recipient_id == r.recipient_id && old.status == RecipientStatus::Delivered
                })
            })
        {
            return Err(Frozen);
        }
        let open = conditional(&f.steps)?
            .filter(|(s, _)| s.status != GateState::Released || s.skipped_recipient().is_some());
        if let Some((s, routing)) = open {
            let edits = &c.tab_edits;
            let decides = |f: &BoundFilter| {
                edits.deleted.iter().any(|t| t.0 == f.placed_id)
                    || edits.updated.iter().any(|(t, _)| t.tab_id.0 == f.placed_id)
            };
            let slot = |r: &RecipientRow| r.recipient_id == routing.slot;
            if c.recipients_changed.iter().any(slot)
                || (s.status == GateState::Pending && routing.placed().any(decides))
            {
                return Err(Frozen);
            }
        }
    } else if c.definition.is_none() && validate_graph(&f.steps, &c.state.recipients).is_err() {
        return Err(ApiError::RecipientUpdateFailed);
    }
    Ok(())
}

const STEP_ID_PARAM: &str = "workflowStepId";

async fn load(state: &ApiState, caller: &Caller, params: &PathParams) -> Result<Fresh, ApiError> {
    let id = path_envelope_id(params)?;
    crate::timers::expire_for_read(state, caller, id).await?;
    let writer = caller.writer();
    Fresh::load(&Target::new(state, &writer, id, None)).await
}

async fn change<T, F>(
    state: &ApiState,
    caller: &Caller,
    params: &PathParams,
    f: F,
) -> Result<T, ApiError>
where
    T: Send,
    F: Fn(&Fresh, OffsetDateTime) -> Result<Change<T>, ApiError> + Send + Sync,
{
    let id = path_envelope_id(params)?;
    let writer = caller.writer();
    let target = Target::new(state, &writer, id, None);
    Ok(write_envelope(&target, Retry::Fresh, |fresh: &Fresh| f(fresh, target.now)).await?)
}

pub(crate) async fn get_scheduled_sending(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Result<Json<Value>, ApiError> {
    get_schedule(&load(&state, &caller, &params).await?).map(Json)
}

pub(crate) async fn put_scheduled_sending(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    ApiJson(input): ApiJson<ScheduleInput>,
) -> Result<Json<Value>, ApiError> {
    change(&state, &caller, &params, |f, now| {
        put_schedule(f, input.clone(), now)
    })
    .await
    .map(Json)
}

pub(crate) async fn delete_scheduled_sending(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Result<(), ApiError> {
    change(&state, &caller, &params, |f, _| delete_schedule(f)).await
}

pub(crate) async fn get_workflow(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Result<Json<Value>, ApiError> {
    read_definition(&load(&state, &caller, &params).await?).map(Json)
}

pub(crate) async fn put_workflow(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    ApiJson(input): ApiJson<WorkflowInput>,
) -> Result<Json<Value>, ApiError> {
    change(&state, &caller, &params, |f, now| {
        replace_definition(f, input.clone(), now)
    })
    .await
    .map(Json)
}

pub(crate) async fn delete_workflow(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Result<(), ApiError> {
    change(&state, &caller, &params, |f, _| delete_definition(f)).await
}

pub(crate) async fn post_workflow_step(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    ApiJson(input): ApiJson<StepInput>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let step = change(&state, &caller, &params, |f, now| {
        create_step(f, input.clone(), now)
    })
    .await?;
    Ok((StatusCode::CREATED, Json(step)))
}

pub(crate) async fn get_workflow_step(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Result<Json<Value>, ApiError> {
    let id = path_param(&params, STEP_ID_PARAM)?;
    get_step(&load(&state, &caller, &params).await?, id).map(Json)
}

pub(crate) async fn put_workflow_step(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    ApiJson(input): ApiJson<StepInput>,
) -> Result<Json<Value>, ApiError> {
    let id = path_param(&params, STEP_ID_PARAM)?;
    change(&state, &caller, &params, |f, now| {
        put_step(f, id, input.clone(), now)
    })
    .await
    .map(Json)
}

pub(crate) async fn get_delayed_routing(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Result<Json<Value>, ApiError> {
    let id = path_param(&params, STEP_ID_PARAM)?;
    get_delay(&load(&state, &caller, &params).await?, id).map(Json)
}

pub(crate) async fn put_delayed_routing(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    ApiJson(input): ApiJson<DelayInput>,
) -> Result<Json<Value>, ApiError> {
    let id = path_param(&params, STEP_ID_PARAM)?;
    change(&state, &caller, &params, |f, now| {
        put_delay(f, id, input.clone(), now)
    })
    .await
    .map(Json)
}

pub(crate) async fn delete_delayed_routing(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Result<(), ApiError> {
    let id = path_param(&params, STEP_ID_PARAM)?;
    change(&state, &caller, &params, |f, _| delete_delay(f, id)).await
}

pub(crate) async fn delete_workflow_step(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Result<(), ApiError> {
    let id = path_param(&params, STEP_ID_PARAM)?;
    change(&state, &caller, &params, |f, _| delete_step(f, id)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rule_dates() {
        let now = OffsetDateTime::UNIX_EPOCH;
        for v in ["1970-01-31", "01/31/1970", "1970-01-31T01:00:00+01:00"] {
            assert_eq!(
                parse_rule(None, Some(v), now, true).unwrap(),
                DelayRule::Instant(now + Duration::days(30))
            );
        }
        for v in ["1:00:00", "0.01:00:00", "30.00:00:00"] {
            assert!(parse_rule(Some(v), None, now, true).is_ok());
        }
        for v in [
            "0:00:00",
            "24:00:00",
            "30.00:00:01",
            "99999999999999999999999.01:00:00",
            "1:60:00",
            "1:2:03",
        ] {
            assert!(parse_rule(Some(v), None, now, false).is_err());
        }
        for v in ["1970-02-01", "1970-01-01T01:00:00", "1969-12-31T00:00:00Z"] {
            assert!(parse_rule(None, Some(v), now, true).is_err());
        }
        assert!(parse_rule(None, Some("1969-12-31T00:00:00Z"), now, false).is_ok());
        assert!(parse_rule(Some("1:00:00"), Some("1970-01-02"), now, true).is_err());
    }
}
