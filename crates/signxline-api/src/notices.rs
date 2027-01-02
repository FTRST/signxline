//! One wakeup per active email recipient. All changes hold the envelope lock.
use crate::{
    ApiError,
    account_settings::{NotificationDefaults, rules},
    envelopes::store_error,
    timers::replace_due,
    write::{Target, enqueue_mail, millis},
};
use signxline_core::{
    envelope::{EnvelopeState, RecipientStatus},
    mail::MailKind,
};
use signxline_store::{
    DueKey, DueRow, MailRow, MailStatus, MailTarget, NoticeCursor, NoticeStamp, RecipientRow,
    StoreError, Tx, WorkflowRow,
};
use uuid::Uuid;

const DAY: i64 = 86_400_000;

#[derive(serde::Deserialize)]
struct Policy {
    // Generation when these settings were installed. Resends don't change it.
    generation: i64,
    delay: Option<u16>,
    #[serde(default)]
    frequency: u16,
    #[serde(default)]
    warning: u16,
    #[serde(skip)]
    expiry: Option<i64>,
}

impl Policy {
    fn read(w: &WorkflowRow) -> Result<Self, StoreError> {
        let invalid = || StoreError::Db("invalid notice policy".into());
        let mut p: Self = serde_json::from_value(w.notification.clone().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        if p.generation <= 0
            || p.generation as u64 > w.generation
            || p.delay.is_some_and(|d| d > 3650)
            || p.frequency > 3650
            || p.warning > 3650
        {
            return Err(invalid());
        }
        p.expiry = w.expires_at;
        Ok(p)
    }
    fn warning_at(&self) -> Option<i64> {
        if self.warning == 0 {
            return None;
        }
        Some(self.expiry?.saturating_sub(i64::from(self.warning) * DAY))
    }
    fn reminder_at(&self, c: &NoticeCursor) -> Option<i64> {
        if self.frequency == 0 && c.next_index > 0 {
            return None;
        }
        let days = i64::from(self.delay?)
            .checked_add(c.next_index.checked_mul(i64::from(self.frequency))?)?;
        c.activated_at.checked_add(days.checked_mul(DAY)?)
    }
    // Jump straight to the first future occurrence, even after a long outage.
    fn skip_through(&self, c: &mut NoticeCursor, now: i64) {
        if let Some(at) = self.reminder_at(c)
            && at <= now
        {
            let interval = i64::from(self.frequency) * DAY;
            let missed = now.saturating_sub(at).checked_div(interval).unwrap_or(0);
            c.next_index = c.next_index.saturating_add(1 + missed);
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum NoticeKind {
    Reminder,
    Warning,
}
impl NoticeKind {
    fn name(self) -> &'static str {
        match self {
            Self::Reminder => "reminder",
            Self::Warning => "warning",
        }
    }
    fn key(self, w: &WorkflowRow, r: &RecipientRow) -> DueKey {
        DueKey {
            account: w.account_id,
            envelope: w.envelope_id,
            kind: self.name().into(),
            subject: r.recipient_id_guid.to_string(),
        }
    }
}

fn next_notice(c: &NoticeCursor, p: &Policy, now: i64) -> Option<(NoticeKind, i64, i64)> {
    let reminder = p
        .reminder_at(c)
        .filter(|at| p.expiry.is_none_or(|e| *at < e));
    if c.warned_at.is_none()
        && let Some(at) = p.warning_at()
        && reminder.is_none_or(|r| at <= r.max(now))
    {
        return Some((NoticeKind::Warning, at, 0));
    }
    reminder.map(|at| (NoticeKind::Reminder, at, c.next_index))
}

pub(crate) async fn upcoming(
    tx: &mut dyn Tx,
    w: &WorkflowRow,
    r: &RecipientRow,
    now: i64,
) -> Result<Option<(&'static str, i64)>, ApiError> {
    if !active(r) || w.notification.is_none() {
        return Ok(None);
    }
    let Some(cursor) = tx
        .notice_cursor(w.account_id, w.envelope_id, r.recipient_id_guid)
        .await
        .map_err(store_error)?
    else {
        return Ok(None);
    };
    let policy = Policy::read(w).map_err(store_error)?;
    Ok(next_notice(&cursor, &policy, now).map(|(kind, at, _)| (kind.name(), at)))
}

fn active(r: &RecipientRow) -> bool {
    r.client_user_id.is_none()
        && r.kind.can_act()
        && matches!(r.status, RecipientStatus::Sent | RecipientStatus::Delivered)
}

pub(crate) async fn cancel(
    tx: &mut dyn Tx,
    t: &Target<'_>,
    r: &RecipientRow,
) -> Result<(), ApiError> {
    for kind in ["reminder", "warning"] {
        let key = DueKey {
            account: t.account().id,
            envelope: t.envelope_id,
            kind: kind.into(),
            subject: r.recipient_id_guid.to_string(),
        };
        replace_due(tx, &key, None).await.map_err(store_error)?;
    }
    tx.save_notice(t.account().id, t.envelope_id, r.recipient_id_guid, None)
        .await
        .map_err(store_error)
}

/// `warned`: whose invitation, queued in this transaction at `at`, carries the
/// warning.
pub(crate) async fn sync(
    tx: &mut dyn Tx,
    t: &Target<'_>,
    w: &WorkflowRow,
    rows: &[RecipientRow],
    state: &EnvelopeState,
    previous: Option<&WorkflowRow>,
    (warned, at): (&[u32], time::OffsetDateTime),
) -> Result<(), ApiError> {
    let p = Policy::read(w).map_err(store_error)?;
    let now = millis(at);
    let prior = previous
        .filter(|w| w.notification.is_some())
        .map(Policy::read)
        .transpose()
        .map_err(store_error)?;
    for r in rows {
        let old = tx
            .notice_cursor(w.account_id, w.envelope_id, r.recipient_id_guid)
            .await
            .map_err(store_error)?;
        if !state.status.is_open()
            || w.failure_code.is_some()
            || !active(r)
            || state.route_plan.skipped.contains(&r.recipient_id)
        {
            if old.is_some() {
                cancel(tx, t, r).await?;
            }
            continue;
        }
        let version = i64::from(r.link_version);
        let combined = warned.contains(&r.recipient_id);
        if !combined
            && old
                .as_ref()
                .is_some_and(|c| c.address_version == version && c.generation >= p.generation)
        {
            continue;
        }
        // Keep the anchor even while reminders are disabled.
        let mut anchor = now;
        let mut warned_at = combined.then_some(now);
        let mut next_index = i64::from(p.delay == Some(0));
        let generation = w.generation.try_into().map_err(|_| ApiError::Internal)?;
        // What is in the outbox still counts while its own settings are the same.
        let mut reminder_generation = generation;
        let mut warning_generation = None;
        if let Some(c) = old {
            if c.address_version == version {
                anchor = c.activated_at;
                if let Some(previous) = &prior {
                    if previous.warning_at() == p.warning_at() && !combined {
                        warned_at = c.warned_at;
                        warning_generation = c.warning_generation;
                    }
                    if previous.delay == p.delay && previous.frequency == p.frequency {
                        next_index = c.next_index;
                        reminder_generation = c.reminder_generation;
                    }
                }
            }
            cancel(tx, t, r).await?;
        }
        let mut c = NoticeCursor {
            activated_at: anchor,
            next_index,
            warned_at,
            address_version: version,
            generation,
            reminder_generation,
            warning_generation,
        };
        p.skip_through(&mut c, now);
        schedule(tx, w, r, c, &p, now).await?;
    }
    Ok(())
}

pub(crate) async fn advance_notice(
    tx: &mut dyn Tx,
    t: &Target<'_>,
    w: &WorkflowRow,
    row: &DueRow,
) -> Result<(), ApiError> {
    let rows = tx
        .recipients(
            w.account_id,
            &t.viewer(),
            w.envelope_id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?;
    let Some(r) = rows
        .iter()
        .find(|r| r.recipient_id_guid.to_string() == row.key.subject && active(r))
    else {
        return Ok(());
    };
    let Some(c) = tx
        .notice_cursor(w.account_id, w.envelope_id, r.recipient_id_guid)
        .await
        .map_err(store_error)?
    else {
        return Ok(());
    };
    let p = Policy::read(w).map_err(store_error)?;
    if c.generation < p.generation || c.address_version != i64::from(r.link_version) {
        return Ok(());
    }
    schedule(tx, w, r, c, &p, millis(t.now)).await
}

async fn schedule(
    tx: &mut dyn Tx,
    w: &WorkflowRow,
    r: &RecipientRow,
    mut c: NoticeCursor,
    p: &Policy,
    now: i64,
) -> Result<(), ApiError> {
    if let Some((kind, at, index)) = next_notice(&c, p, now)
        && at <= now
        && p.expiry.is_none_or(|e| now < e)
    {
        // The warning takes the place of all overdue reminders.
        let mut stamp = NoticeStamp {
            generation: c.reminder_generation,
            occurrence: index,
            address_version: c.address_version,
        };
        if kind == NoticeKind::Warning {
            c.warned_at = Some(now);
            c.warning_generation = Some(c.generation);
            stamp.generation = c.generation;
        }
        p.skip_through(&mut c, now);
        if kind == NoticeKind::Reminder {
            stamp.occurrence = c.next_index - 1;
        }
        queue_notice(tx, r, kind, stamp).await?;
    }
    tx.save_notice(w.account_id, w.envelope_id, r.recipient_id_guid, Some(&c))
        .await
        .map_err(store_error)?;
    if let Some((kind, at, index)) = next_notice(&c, p, now) {
        replace_due(tx, &kind.key(w, r), Some((at, index)))
            .await
            .map_err(store_error)?;
    }
    Ok(())
}

async fn queue_notice(
    tx: &mut dyn Tx,
    r: &RecipientRow,
    kind: NoticeKind,
    notice: NoticeStamp,
) -> Result<(), ApiError> {
    let kind = match kind {
        NoticeKind::Reminder => MailKind::Reminder,
        NoticeKind::Warning => MailKind::Warning,
    };
    for (channel, to) in crate::mails::targets(tx, r, kind)
        .await
        .map_err(store_error)?
    {
        enqueue_mail(
            tx,
            &MailRow {
                whatsapp: false,
                channel,
                id: Uuid::new_v4(),
                to,
                kind,
                notice: Some(notice),
                carries_warning: false,
                status: MailStatus::Queued,
            },
        )
        .await?;
    }
    Ok(())
}

/// Recheck the recipient and settings immediately before making a signing link.
pub async fn notice_applies(
    tx: &mut dyn Tx,
    w: &WorkflowRow,
    r: &RecipientRow,
    mail: &MailRow,
    now: time::OffsetDateTime,
) -> Result<bool, StoreError> {
    let Some(n) = mail.notice else {
        return Ok(false);
    };
    if r.envelope_id != w.envelope_id
        || !matches!(mail.to,MailTarget::Recipient(g)|MailTarget::Member(g,_) if g==r.recipient_id_guid)
        || !active(r)
        || w.failure_code.is_some()
        || w.notification.is_none()
        || n.address_version != i64::from(r.link_version)
    {
        return Ok(false);
    }
    let p = Policy::read(w)?;
    let Some(c) = tx
        .notice_cursor(w.account_id, w.envelope_id, r.recipient_id_guid)
        .await?
    else {
        return Ok(false);
    };
    Ok(c.address_version == n.address_version
        && match mail.kind {
            MailKind::Reminder => {
                // An overdue timer will queue the latest occurrence instead.
                let now = millis(now);
                c.reminder_generation == n.generation
                    && next_notice(&c, &p, now).is_none_or(|(_, at, _)| at > now)
                    && p.delay.is_some()
                    && n.occurrence == c.next_index - 1
                    && c.warned_at.is_none_or(|at| {
                        p.reminder_at(&NoticeCursor {
                            next_index: n.occurrence,
                            ..c
                        })
                        .is_some_and(|due| due > at)
                    })
            }
            MailKind::Warning => {
                p.warning_at().is_some() && c.warning_generation == Some(n.generation)
            }
            _ => false,
        })
}

use crate::{
    envelopes::{PathParams, path_envelope_id},
    guard::Caller,
    json::ApiJson,
    model::{opt_str_or_bool, opt_str_or_num},
    state::ApiState,
    write::{Change, Retry, audit_effect, write_envelope},
};
use axum::{Json, extract::State};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationInput {
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    use_account_defaults: Option<bool>,
    reminders: Option<Reminders>,
    expirations: Option<Expirations>,
    /// It sets fields, but only to what asks for nothing.
    #[serde(skip)]
    pub(crate) neutral: bool,
}
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reminders {
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    reminder_enabled: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    reminder_delay: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    reminder_frequency: Option<String>,
    #[serde(default, deserialize_with = "crate::fields::asks")]
    smart_reminder_enabled: bool,
    #[serde(default, deserialize_with = "crate::fields::asks")]
    maximum_reminder_count: bool,
}
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Expirations {
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    expire_enabled: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    expire_after: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    expire_warn: Option<String>,
}

/// An envelope's settings. What it leaves to the account is filled in by
/// [`EffectiveNotification::with`].
#[derive(Clone, Copy, Default, Deserialize, serde::Serialize)]
#[serde(default)]
pub(crate) struct EffectiveNotification {
    /// `useAccountDefaults`: everything is the account's.
    defaults: bool,
    /// Nothing was asked for. It is all the account's too, but the answer
    /// doesn't say that somebody wanted that.
    nothing: bool,
    delay: Option<u16>,
    frequency: u16,
    lifetime: u16,
    warning: u16,
    /// The expiry is the envelope's own.
    explicit: bool,
    legacy: bool,
    #[serde(skip)]
    pub(crate) neutral: bool,
}

fn days(s: Option<String>) -> Result<u16, ApiError> {
    let Some(s) = s.filter(|s| !s.is_empty()) else {
        return Ok(0);
    };
    s.parse()
        .ok()
        .filter(|n| *n <= 3650)
        .ok_or(ApiError::InvalidRequestParameter)
}

pub(crate) fn resolve_notification(
    input: NotificationInput,
) -> Result<EffectiveNotification, ApiError> {
    let r = input.reminders.unwrap_or_default();
    let e = input.expirations.unwrap_or_default();
    for (asked, field) in [
        (r.smart_reminder_enabled, "smartReminderEnabled"),
        (r.maximum_reminder_count, "maximumReminderCount"),
    ] {
        if asked {
            return Err(ApiError::NotImplementedInThisRelease { field });
        }
    }
    let defaults = input.use_account_defaults.unwrap_or(false);
    let blank = |s: &Option<String>| s.as_ref().is_none_or(|s| s.trim().is_empty());
    let mut result = EffectiveNotification {
        defaults,
        nothing: input.use_account_defaults.is_none()
            && r.reminder_enabled.is_none()
            && e.expire_enabled.is_none()
            && [
                &r.reminder_delay,
                &r.reminder_frequency,
                &e.expire_after,
                &e.expire_warn,
            ]
            .into_iter()
            .all(blank),
        neutral: input.neutral,
        ..Default::default()
    };
    if defaults || result.nothing {
        return Ok(result);
    }
    let delay = days(r.reminder_delay)?;
    let frequency = days(r.reminder_frequency)?;
    if r.reminder_enabled.unwrap_or(false) {
        result.delay = Some(delay);
        result.frequency = frequency;
    }
    if e.expire_enabled.unwrap_or(false) {
        result.explicit = true;
        result.lifetime = days(e.expire_after)?;
        result.warning = days(e.expire_warn)?;
        if result.warning >= result.lifetime {
            return Err(ApiError::InvalidRequestParameter);
        }
    }
    Ok(result)
}

impl EffectiveNotification {
    /// With the account's values where the envelope has none of its own.
    fn with(mut self, account: &NotificationDefaults) -> Self {
        if self.defaults || self.nothing {
            self.delay = account.reminder.map(|(delay, _)| delay);
            self.frequency = account.reminder.map_or(0, |(_, frequency)| frequency);
        }
        if !self.explicit {
            self.lifetime = account.lifetime;
            self.warning = account.warning;
        }
        // Sent before envelopes had a deadline.
        if self.legacy {
            self.lifetime = 0;
            self.warning = 0;
        }
        self
    }

    /// What it asks for an envelope that is out, and that was sent with `sent`.
    /// The account's settings of today count only if it asks for them.
    fn after_send(
        mut self,
        sent: EffectiveNotification,
        account: &NotificationDefaults,
    ) -> Result<Self, ApiError> {
        if sent.legacy && self.explicit {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        self.legacy = sent.legacy;
        if self.nothing {
            return Ok(sent);
        }
        if self.defaults {
            return Ok(self.with(account));
        }
        if !self.explicit {
            self.lifetime = sent.lifetime;
            self.warning = sent.warning;
        }
        Ok(self)
    }

    fn response(self) -> Json<Value> {
        Json(json!({
            "useAccountDefaults": self.defaults.to_string(),
            "reminders": {
                "reminderEnabled": self.delay.is_some().to_string(),
                "reminderDelay": self.delay.unwrap_or_default().to_string(),
                "reminderFrequency": self.frequency.to_string()
            },
            "expirations": {
                "expireEnabled": (self.lifetime != 0).to_string(),
                "expireAfter": self.lifetime.to_string(),
                "expireWarn": self.warning.to_string()
            }
        }))
    }
}

fn stored(value: Option<&Value>) -> Result<Option<EffectiveNotification>, ApiError> {
    let settings = value.map(EffectiveNotification::deserialize);
    settings.transpose().map_err(|_| ApiError::Internal)
}

/// The settings that hold for an envelope: those stored by its send, and for a
/// draft with those of the account now.
pub(crate) fn effective(
    w: Option<&WorkflowRow>,
    account: &NotificationDefaults,
    sent: bool,
) -> Result<EffectiveNotification, ApiError> {
    let settings = stored(w.and_then(|w| w.notification.as_ref()))?;
    Ok(if sent {
        // One sent before envelopes had a deadline never gets one.
        settings.unwrap_or(EffectiveNotification {
            legacy: true,
            ..Default::default()
        })
    } else {
        let nothing = EffectiveNotification {
            nothing: true,
            ..Default::default()
        };
        settings.unwrap_or(nothing).with(account)
    })
}

/// The notices as the console shows and edits them.
#[derive(Clone, Copy, PartialEq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Notice {
    defaults: bool,
    remind: bool,
    /// Days to the first reminder.
    delay: u16,
    /// Days between the next ones. 0: there is only one.
    repeat: u16,
    /// Whether the envelope has a deadline of its own.
    expire: bool,
    days: u16,
    /// Days before the deadline. 0: no warning.
    warn: u16,
}

impl From<EffectiveNotification> for Notice {
    fn from(of: EffectiveNotification) -> Self {
        Self {
            defaults: of.defaults || of.nothing,
            remind: of.delay.is_some(),
            delay: of.delay.unwrap_or_default(),
            repeat: of.frequency,
            expire: of.explicit,
            days: of.lifetime,
            warn: of.warning,
        }
    }
}

impl Notice {
    fn resolve(self) -> Result<EffectiveNotification, ApiError> {
        let input = NotificationInput {
            use_account_defaults: Some(self.defaults),
            reminders: Some(Reminders {
                reminder_enabled: Some(self.remind),
                reminder_delay: Some(self.delay.to_string()),
                reminder_frequency: Some(self.repeat.to_string()),
                ..Reminders::default()
            }),
            expirations: Some(Expirations {
                expire_enabled: Some(self.expire),
                expire_after: Some(self.days.to_string()),
                expire_warn: Some(self.warn.to_string()),
            }),
            neutral: false,
        };
        resolve_notification(input)
    }
}

/// Changes the notices of a draft, unless they are the same already.
pub(crate) fn edit_notices(
    fresh: &crate::write::Fresh,
    notice: Notice,
    change: &mut Change<()>,
) -> Result<(), ApiError> {
    let default = &fresh.rules()?.notification;
    let next = notice.resolve()?.with(default);
    let current = effective(fresh.workflow.as_ref(), default, false)?;
    if Notice::from(next) != Notice::from(current) {
        change.notice = Some(next);
        change.events.push((
            audit_effect("notification_updated", Default::default()),
            fresh.envelope.status,
        ));
    }
    Ok(())
}
/// The settings that an envelope was sent with, whatever it got since.
fn as_sent(
    w: Option<&WorkflowRow>,
    account: &NotificationDefaults,
) -> Result<EffectiveNotification, ApiError> {
    let first = w.and_then(|w| w.notification.as_ref()?.get(AS_SENT));
    match stored(first)? {
        Some(settings) => Ok(settings),
        None => effective(w, account, true),
    }
}

/// Where [`as_sent`] is kept once the envelope has other settings.
const AS_SENT: &str = "sent";

pub(crate) fn new_policy(t: &Target<'_>) -> WorkflowRow {
    WorkflowRow {
        account_id: t.account().id,
        envelope_id: t.envelope_id,
        generation: 1,
        definition: json!({"version":1}),
        phase: "draft".into(),
        current_step_id: None,
        manual_hold: false,
        schedule_ready: false,
        armed_at: None,
        send_due: None,
        released_at: None,
        expires_at: None,
        notification: None,
        visibility_enabled: false,
        failure_code: None,
        trial_since: None,
        trial_runs: 0,
        trial_timeouts: 0,
    }
}

/// Drafts follow the account until the first send, which stores its values.
/// `sent` says whether that has been.
pub(crate) fn start_clocks(
    t: &Target<'_>,
    policy: &mut Option<WorkflowRow>,
    input: Option<EffectiveNotification>,
    account: &NotificationDefaults,
    sent: bool,
    released: Option<i64>,
) -> Result<(), ApiError> {
    let before = sent
        .then(|| as_sent(policy.as_ref(), account))
        .transpose()?;
    let settings = match (input, before) {
        (Some(input), Some(before)) => input.after_send(before, account)?,
        (Some(input), None) => input.with(account),
        (None, _) => effective(policy.as_ref(), account, sent)?,
    };
    let w = policy.get_or_insert_with(|| new_policy(t));
    let mut value = json!(settings);
    if let Some(before) = before {
        value[AS_SENT] = json!(before);
    }
    value["version"] = json!(1);
    // Keep queued occurrences valid across a repeated settings update.
    let generation = w
        .notification
        .as_ref()
        .filter(|old| {
            ["delay", "frequency", "warning", "lifetime"]
                .iter()
                .all(|key| old[*key] == value[*key])
        })
        .and_then(|old| old["generation"].as_u64())
        .unwrap_or(w.generation);
    value["generation"] = json!(generation);
    w.notification = Some(value);
    w.released_at = released;
    w.expires_at = w
        .released_at
        .filter(|_| settings.lifetime != 0)
        .map(|at| at + i64::from(settings.lifetime) * DAY);
    Ok(())
}

pub(crate) async fn get_notification(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Result<Json<Value>, ApiError> {
    let id = path_envelope_id(&params)?;
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let row = tx
        .get_envelope(
            caller.account.id,
            id,
            &caller.viewer,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?
        .ok_or(ApiError::EnvelopeDoesNotExist)?;
    let w = tx
        .workflow(caller.account.id, id)
        .await
        .map_err(store_error)?;
    let account = rules(&mut *tx, &state, caller.account.id).await?;
    let sent = row.sent_at.is_some();
    Ok(effective(w.as_ref(), &account.notification, sent)?.response())
}

pub(crate) async fn put_notification(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    ApiJson(input): ApiJson<NotificationInput>,
) -> Result<Json<Value>, ApiError> {
    use signxline_core::envelope::{EnvelopeStatus, Folder, Transition};
    let id = path_envelope_id(&params)?;
    let writer = caller.writer();
    let target = Target::new(&state, &writer, id, None);
    let settings = resolve_notification(input)?;
    Ok(
        write_envelope(&target, Retry::Fresh, |fresh: &crate::write::Fresh| {
            let row = &fresh.envelope;
            let state = fresh.state();
            if row.folder == Folder::RecycleBin
                || (row.status != EnvelopeStatus::Created
                    && (!row.status.is_open() || state.all_acted()))
            {
                return Err(ApiError::EnvelopeInvalidStatus);
            }
            let account = &fresh.rules()?.notification;
            // As `start_clocks` stores it.
            let selected = if row.sent_at.is_some() {
                settings.after_send(as_sent(fresh.workflow.as_ref(), account)?, account)?
            } else {
                settings.with(account)
            };
            let mut change = Change::new(
                Transition {
                    state,
                    effects: vec![],
                },
                selected.response(),
            );
            change.notice = Some(settings);
            change.events.push((
                audit_effect("notification_updated", Default::default()),
                row.status,
            ));
            Ok(change)
        })
        .await?,
    )
}

/// Whether a warning is due, so that an invitation carries it.
pub(crate) fn in_warning_window(
    w: &WorkflowRow,
    now: time::OffsetDateTime,
) -> Result<bool, StoreError> {
    Ok(Policy::read(w)?
        .warning_at()
        .is_some_and(|at| at <= millis(now)))
}
