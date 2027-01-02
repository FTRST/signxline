use super::*;
use crate::workflow::{conditional, conditions::Routing, delay, initial_pause, instant, schedule};
use crate::write::Fresh;

/// What the rules of an envelope say, for display only.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkflowInfo {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    ruled: bool,
    phase: String,
    /// What a sent envelope still waits for before anybody is invited:
    /// `schedule`, `pause` or both.
    waits: Vec<&'static str>,
    visits: Vec<Visit>,
    /// Who sees which document. Absent: everybody sees all of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    access: Option<Vec<AccessPair>>,
    pauses: Vec<Pause>,
    #[serde(skip_serializing_if = "Option::is_none")]
    schedule: Option<Clock>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bulk: Option<String>,
    branches: serde_json::Value,
    due: Vec<Due>,
}

/// A host meets the signer.
#[derive(Serialize)]
struct Visit {
    host: String,
    signer: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AccessPair {
    person_id: String,
    document_id: String,
}

/// Either a time to wait, as it was given, or an instant.
#[derive(Serialize)]
struct Clock {
    #[serde(skip_serializing_if = "Option::is_none")]
    delay: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<String>,
}

impl Clock {
    fn of(rule: &serde_json::Value) -> Self {
        let text = |key: &str| rule[key].as_str().map(str::to_owned);
        Self {
            delay: text("delay"),
            at: text("resumeDate"),
        }
    }
}

#[derive(Serialize)]
struct Pause {
    /// Before this turn. Absent: before anybody is invited.
    #[serde(skip_serializing_if = "Option::is_none")]
    order: Option<u32>,
    /// Absent: the sender ends it, or for `decided` the answers do.
    #[serde(skip_serializing_if = "Option::is_none")]
    clock: Option<Clock>,
    decided: bool,
}

/// An instant that is known already.
#[derive(Clone, Serialize)]
pub(super) struct Due {
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    pub at: String,
}

pub(super) async fn due(
    tx: &mut dyn Tx,
    fresh: &Fresh,
    now: time::OffsetDateTime,
) -> Result<Vec<Due>, ApiError> {
    let policy = fresh.workflow.as_ref();
    let mut all = Vec::new();
    let mut known = |kind, at: Option<i64>| -> Result<(), ApiError> {
        if let Some(at) = at {
            let at = instant(at)?;
            all.push(Due {
                kind,
                at,
                person: None,
            });
        }
        Ok(())
    };
    known("send", policy.and_then(|p| p.send_due))?;
    for step in &fresh.steps {
        let waits = step.completed_at.is_none();
        known("resume", step.resume_at.filter(|_| waits))?;
    }
    known("expire", policy.and_then(|p| p.expires_at))?;
    if let Some(w) = policy {
        for r in &fresh.recipients {
            if let Some((kind, at)) =
                crate::notices::upcoming(tx, w, r, crate::write::millis(now)).await?
            {
                all.push(Due {
                    kind,
                    at: instant(at)?,
                    person: Some(r.person().name.to_owned()),
                });
            }
        }
    }
    Ok(all)
}

pub(super) async fn workflow_info(
    ctx: &mut Context<'_>,
    fresh: &Fresh,
) -> Result<WorkflowInfo, ApiError> {
    let (account, id) = (fresh.envelope.account_id, fresh.envelope.id);
    let policy = fresh.workflow.as_ref();
    let mut access = None;
    if policy.is_some_and(|p| p.visibility_enabled) {
        let pairs = ctx.tx.read_access(account, id).await.map_err(store_error)?;
        let mut shown = Vec::new();
        for pair in pairs.iter().filter(|p| p.allowed) {
            let mut people = fresh.recipients.iter();
            if let Some(r) = people.find(|r| r.recipient_id_guid == pair.recipient_guid) {
                shown.push(AccessPair {
                    person_id: r.recipient_id.to_string(),
                    document_id: pair.document_id.to_string(),
                });
            }
        }
        access = Some(shown);
    }
    let mut pauses = Vec::new();
    if policy.is_some_and(initial_pause) {
        pauses.push(Pause {
            order: None,
            clock: None,
            decided: false,
        });
    }
    for step in &fresh.steps {
        pauses.push(Pause {
            order: Some(step.routing_order),
            clock: delay(step).map(Clock::of),
            decided: Routing::of(step)?.is_some(),
        });
    }
    let branches = match conditional(&fresh.steps)? {
        Some((_, routing)) => serde_json::to_value(routing.branches()),
        None => Ok(serde_json::json!([])),
    };
    let mut waits = Vec::new();
    if let Some(p) = policy.filter(|p| p.phase == "armed") {
        if schedule(p).is_some() && !p.schedule_ready {
            waits.push("schedule");
        }
        if p.manual_hold {
            waits.push("pause");
        }
        if p.trial_since.is_some() {
            waits.push("trial");
        }
    }
    let visit = |r: &signxline_store::RecipientRow| {
        let host = r.host.as_ref()?;
        Some(Visit {
            host: host.name.clone(),
            signer: r.name.clone(),
        })
    };
    Ok(WorkflowInfo {
        ruled: people::ruled(fresh),
        phase: policy.map_or("draft", |p| p.phase.as_str()).to_owned(),
        waits,
        visits: fresh.recipients.iter().filter_map(visit).collect(),
        access,
        pauses,
        schedule: policy.and_then(schedule).map(Clock::of),
        bulk: ctx.tx.bulk_origin(account, id).await.map_err(store_error)?,
        branches: branches.map_err(|_| ApiError::Internal)?,
        due: due(ctx.tx, fresh, ctx.now).await?,
    })
}
