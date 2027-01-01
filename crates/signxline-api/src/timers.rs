//! Durable deadlines. The queue wakes a worker, the locked row authorizes it.
use crate::{
    ApiError, ApiState,
    envelopes::{now_millis, store_error},
    write::{Target, Writer, append_audit, audit_effect},
};
use signxline_store::{DueKey, DueRow, NewJob, StoreError, Tx};
use time::OffsetDateTime;

pub const DUE_KIND: &str = "workflow_due";
const DISPATCH: &str = "dispatch";
const DELAY: &str = "delay";
pub const REPAIR_KIND: &str = "workflow_repair";

async fn enqueue(tx: &mut dyn Tx, row: &DueRow) -> Result<(), StoreError> {
    let at = OffsetDateTime::from_unix_timestamp_nanos(i128::from(row.due_at) * 1_000_000)
        .map_err(|_| StoreError::Db("invalid deadline".into()))?;
    tx.enqueue_job(NewJob {
        kind: DUE_KIND.into(),
        payload: serde_json::json!(row),
        run_at: Some(at),
        dedupe_key: Some(format!(
            "workflow:{}:{}:{}",
            row.key.envelope, row.generation, row.occurrence
        )),
        ..NewJob::default()
    })
    .await?;
    Ok(())
}

/// Pass None to cancel, or the absolute deadline in milliseconds and occurrence.
pub async fn replace_due(
    tx: &mut dyn Tx,
    key: &DueKey,
    next: Option<(i64, i64)>,
) -> Result<Option<DueRow>, StoreError> {
    if let Some(old) = tx.due_under_envelope_lock(key).await? {
        if next == Some((old.due_at, old.occurrence)) {
            return Ok(Some(old));
        }
        tx.take_due(&old).await?;
    }
    let Some((due_at, occurrence)) = next else {
        return Ok(None);
    };
    let row = DueRow {
        key: key.clone(),
        generation: tx.allocate_due(key).await?,
        occurrence,
        due_at,
        retry_at: due_at,
    };
    tx.save_due(&row).await?;
    enqueue(tx, &row).await?;
    Ok(Some(row))
}

fn now(state: &ApiState) -> i64 {
    (now_millis(&*state.oauth.clock).unix_timestamp_nanos() / 1_000_000) as i64
}

async fn deadline_lock(
    tx: &mut dyn Tx,
    key: &DueKey,
) -> Result<Option<signxline_store::RightsLock>, StoreError> {
    if tx.envelope_account(key.envelope).await? != Some(key.account) {
        return Ok(None);
    }
    Ok(Some(tx.share_rights(key.account).await?))
}

async fn repair_one(state: &ApiState, row: &DueRow) -> Result<bool, StoreError> {
    let mut tx = state.store.begin().await?;
    let Some(lock) = deadline_lock(&mut *tx, &row.key).await? else {
        return Ok(false);
    };
    let Some(mut current) = tx.lock_due(&lock, &row.key).await? else {
        return Ok(false);
    };
    let at = now(state);
    if current != *row || current.retry_at > at {
        return Ok(false);
    }
    enqueue(&mut *tx, row).await?;
    current.retry_at = at.saturating_add(60_000);
    tx.save_due(&current).await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn repair_due(state: &ApiState, limit: u32) -> Result<usize, StoreError> {
    let mut tx = state.store.begin().await?;
    let missing = tx.missing_copies(i64::from(limit)).await?;
    for &(account, child) in &missing {
        crate::bulk::enqueue(&mut *tx, account, child).await?;
    }
    tx.commit().await?;
    let cutoff = now(state);
    let mut cursor = None;
    let mut count = missing.len();
    let mut error = None;
    loop {
        let mut tx = state.store.begin().await?;
        let page = tx.scan_due(cutoff, cursor.as_ref(), limit).await?;
        tx.rollback().await?;
        if page.is_empty() {
            break;
        }
        for row in &page {
            match repair_one(state, row).await {
                Ok(repaired) => count += usize::from(repaired),
                Err(e) => {
                    tracing::warn!(error=%e,"workflow repair failed");
                    error = Some(e);
                }
            }
        }
        cursor = page.into_iter().last();
    }
    error.map_or(Ok(count), Err)
}

pub async fn run_due(state: &ApiState, row: &DueRow) -> Result<(), ApiError> {
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let k = &row.key;
    let Some(lock) = deadline_lock(&mut *tx, k).await.map_err(store_error)? else {
        return Ok(());
    };
    let Some(current) = tx.lock_due(&lock, k).await.map_err(store_error)? else {
        return Ok(());
    };
    let decision = now_millis(&*state.oauth.clock);
    // Repair can move retry_at while a claim is running.
    if current.generation != row.generation
        || current.occurrence != row.occurrence
        || current.due_at != row.due_at
        || crate::write::millis(decision) < current.due_at
    {
        return Ok(());
    }
    if !tx.take_due(&current).await.map_err(store_error)? {
        return Ok(());
    }
    let mut policy = tx
        .workflow(k.account, k.envelope)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::Internal)?;
    if policy.failure_code.is_none() {
        let account = tx
            .get_account(k.account)
            .await
            .map_err(store_error)?
            .ok_or(ApiError::Internal)?;
        let writer = Writer::system(account);
        let target = Target {
            kind: signxline_store::EnvelopeKind::Envelope,
            state,
            writer: &writer,
            envelope_id: k.envelope,
            now: decision,
            client_ip: None,
        };
        let envelope = tx
            .get_envelope(
                k.account,
                k.envelope,
                &target.viewer(),
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .map_err(store_error)?
            .ok_or(ApiError::Internal)?;
        use signxline_core::envelope::EnvelopeStatus::{Completed, Declined, Voided};
        if matches!(envelope.status, Completed | Voided | Declined)
            || expire_at(&mut *tx, state, k.account, k.envelope, decision).await? == Gate::Expired
        {
            return tx.commit().await.map_err(store_error);
        }
        if k.kind == "expiry" && policy.expires_at.is_some() {
            // A live envelope still needs its wakeup.
            return tx.rollback().await.map_err(store_error);
        }
        if matches!(k.kind.as_str(), "warning" | "reminder") && policy.notification.is_some() {
            crate::notices::advance_notice(&mut *tx, &target, &policy, &current).await?;
            return tx.commit().await.map_err(store_error);
        }
        if k.kind == DISPATCH && policy.phase == "armed" && policy.send_due == Some(current.due_at)
        {
            Box::pin(crate::write::dispatch_due(&mut *tx, &target, policy, &lock)).await?;
            return tx.commit().await.map_err(store_error);
        }
        if k.kind == DELAY {
            let steps = tx
                .load_steps(k.account, k.envelope)
                .await
                .map_err(store_error)?;
            if crate::workflow::countdown(Some(&policy), &steps)
                .is_some_and(|(_, at)| at <= current.due_at)
            {
                Box::pin(crate::write::release_due(&mut *tx, &target, policy, &lock)).await?;
                return tx.commit().await.map_err(store_error);
            }
        }
        // No enabled transition owns this deadline. Keep the gate closed.
        let code = "WORKFLOW_INVALID_TIMER";
        policy.failure_code = Some(code.into());
        policy.generation = policy.generation.checked_add(1).ok_or(ApiError::Internal)?;
        tx.put_workflow(&policy).await.map_err(store_error)?;
        // Administrators can read the audit trail too.
        let event = audit_effect("workflow_failure", Default::default());
        append_audit(&mut *tx, &target, vec![(event, envelope.status)]).await?;
    }
    tx.commit().await.map_err(store_error)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Gate {
    Live,
    Blocked,
    Expired,
}

/// Before a sender or an admin reads an envelope: a due expiry shows at once.
pub(crate) async fn expire_for_read(
    state: &ApiState,
    caller: &crate::guard::Caller,
    id: signxline_core::EnvelopeId,
) -> Result<(), ApiError> {
    let account = caller.account.id;
    // Most reads find nothing due: look without the write lock first (#118).
    let mut read = state.store.begin_read().await.map_err(store_error)?;
    let policy = read.workflow(account, id).await.map_err(store_error)?;
    // After the wait for a connection, during which the deadline can pass.
    let now = crate::write::millis(now_millis(&*state.oauth.clock));
    let due = policy
        .is_some_and(|p| p.failure_code.is_none() && p.expires_at.is_some_and(|at| at <= now));
    read.rollback().await.map_err(store_error)?;
    if !due {
        return Ok(());
    }
    let mut tx = state.store.begin().await.map_err(store_error)?;
    if tx
        .workflow(account, id)
        .await
        .map_err(store_error)?
        .is_some_and(|p| p.expires_at.is_some())
        && tx
            .lock_envelope(
                account,
                &caller.viewer,
                id,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .map_err(store_error)?
        && expire_if_due(&mut *tx, state, account, id).await? == Gate::Expired
    {
        return tx.commit().await.map_err(store_error);
    }
    tx.rollback().await.map_err(store_error)
}

/// Call with the envelope locked. Commit Expired even when refusing the request.
pub async fn expire_if_due(
    tx: &mut dyn Tx,
    state: &ApiState,
    account: signxline_core::AccountId,
    id: signxline_core::EnvelopeId,
) -> Result<Gate, ApiError> {
    expire_at(tx, state, account, id, now_millis(&*state.oauth.clock)).await
}

async fn expire_at(
    tx: &mut dyn Tx,
    state: &ApiState,
    account: signxline_core::AccountId,
    id: signxline_core::EnvelopeId,
    decision: OffsetDateTime,
) -> Result<Gate, ApiError> {
    let Some(policy) = tx.workflow(account, id).await.map_err(store_error)? else {
        return Ok(Gate::Live);
    };
    if policy.failure_code.is_some() {
        return Ok(Gate::Blocked);
    }
    let Some(at) = policy.expires_at else {
        return Ok(Gate::Live);
    };
    if crate::write::millis(decision) < at {
        return Ok(Gate::Live);
    }
    let writer = Writer::system(
        tx.get_account(account)
            .await
            .map_err(store_error)?
            .ok_or(ApiError::Internal)?,
    );
    let target = Target {
        kind: signxline_store::EnvelopeKind::Envelope,
        state,
        writer: &writer,
        envelope_id: id,
        now: decision,
        client_ip: None,
    };
    crate::write::expire_locked(tx, &target, policy).await
}

pub(crate) async fn set_expiry(
    tx: &mut dyn Tx,
    p: &signxline_store::WorkflowRow,
    deadline: Option<i64>,
) -> Result<(), ApiError> {
    let key = DueKey {
        account: p.account_id,
        envelope: p.envelope_id,
        kind: "expiry".into(),
        subject: "envelope".into(),
    };
    replace_due(tx, &key, deadline.map(|at| (at, 0)))
        .await
        .map_err(store_error)?;
    Ok(())
}

/// A committed expiry ends the authority of the old grant.
pub async fn require_live<'a>(
    tx: Box<dyn Tx + 'a>,
    state: &'a ApiState,
    at: &signxline_store::RecipientAt,
) -> Result<Box<dyn Tx + 'a>, crate::write::WriteError> {
    locked(tx, state, at)
        .await?
        .ok_or(crate::write::WriteError::SessionOver)
}

/// Entry can still show the terminal page after expiry. Read the session anew.
pub(crate) async fn enter<'a>(
    tx: Box<dyn Tx + 'a>,
    state: &'a ApiState,
    at: &signxline_store::RecipientAt,
) -> Result<Box<dyn Tx + 'a>, crate::write::WriteError> {
    match locked(tx, state, at).await? {
        Some(tx) => Ok(tx),
        None => Ok(state.store.begin().await.map_err(store_error)?),
    }
}

/// Page reads already check the grant. Only lock to settle a due deadline.
pub(crate) async fn for_page<'a>(
    mut tx: Box<dyn Tx + 'a>,
    state: &'a ApiState,
    at: &signxline_store::RecipientAt,
) -> Result<Box<dyn Tx + 'a>, crate::write::WriteError> {
    if tx
        .workflow(at.account, at.envelope)
        .await
        .map_err(store_error)?
        .is_none_or(|w| w.failure_code.is_none() && w.expires_at.is_none_or(|at| at > now(state)))
    {
        crate::limits::available(&mut *tx, at.account, false).await?;
        return Ok(tx);
    }
    require_live(tx, state, at).await
}

async fn locked<'a>(
    mut tx: Box<dyn Tx + 'a>,
    state: &'a ApiState,
    at: &signxline_store::RecipientAt,
) -> Result<Option<Box<dyn Tx + 'a>>, crate::write::WriteError> {
    use crate::write::WriteError;
    let viewer = signxline_store::Viewer::new(signxline_core::UserId::new(), true);
    if !tx
        .lock_envelope(
            at.account,
            &viewer,
            at.envelope,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?
    {
        return Err(WriteError::SessionOver);
    }
    let gate = expire_if_due(&mut *tx, state, at.account, at.envelope).await?;
    // A refusal must not roll back an expiry or expose the terminal page.
    let access = crate::limits::available(&mut *tx, at.account, false).await;
    match gate {
        Gate::Live => {
            access?;
            Ok(Some(tx))
        }
        Gate::Blocked => {
            access?;
            Err(WriteError::SessionOver)
        }
        Gate::Expired => {
            tx.commit().await.map_err(store_error)?;
            access?;
            Ok(None)
        }
    }
}

/// The timer of a planned send: there is one while nothing but the clock, or a
/// pause beside it, holds the envelope.
pub(crate) async fn set_dispatch(
    tx: &mut dyn Tx,
    p: &signxline_store::WorkflowRow,
) -> Result<(), ApiError> {
    let key = DueKey {
        account: p.account_id,
        envelope: p.envelope_id,
        kind: DISPATCH.into(),
        subject: "envelope".into(),
    };
    let due = p
        .send_due
        .filter(|_| p.phase == "armed" && !p.schedule_ready);
    replace_due(tx, &key, due.map(|at| (at, 0)))
        .await
        .map_err(store_error)?;
    Ok(())
}

/// The timer of the step that a change leaves waiting for the clock. A change
/// beside it leaves the timer alone.
pub(crate) async fn set_delay(
    tx: &mut dyn Tx,
    before: Option<(&signxline_store::StepRow, i64)>,
    p: Option<&signxline_store::WorkflowRow>,
    steps: &[signxline_store::StepRow],
) -> Result<(), ApiError> {
    let of = |found: Option<(&signxline_store::StepRow, i64)>| {
        found.map(|(s, at)| (s.step_id.clone(), at))
    };
    let next = of(crate::workflow::countdown(p, steps));
    let Some(p) = p.filter(|_| of(before) != next) else {
        return Ok(());
    };
    let key = DueKey {
        account: p.account_id,
        envelope: p.envelope_id,
        kind: DELAY.into(),
        subject: "envelope".into(),
    };
    replace_due(tx, &key, next.map(|(_, at)| (at, 0)))
        .await
        .map_err(store_error)?;
    Ok(())
}

pub(crate) async fn cancel_expiry(
    tx: &mut dyn Tx,
    p: &signxline_store::WorkflowRow,
) -> Result<(), ApiError> {
    set_expiry(tx, p, None).await
}
