use crate::{envelopes::store_error, error::ApiError, state::ApiState, write::Target};
use axum::{
    http::{HeaderMap, request::Parts},
    response::Response,
};
use signxline_core::{
    AccountId,
    envelope::{EnvelopeState, RecipientStatus},
    quotas::Quotas,
};
use signxline_store::{SendLimits, SendReservation, Tx};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

pub async fn available(tx: &mut dyn Tx, a: AccountId, sending: bool) -> Result<(), ApiError> {
    check(
        tx.suspension(a)
            .await
            .map_err(store_error)?
            .map(|s| s.level),
        sending,
    )
}
pub fn check(
    level: Option<signxline_store::SuspensionLevel>,
    sending: bool,
) -> Result<(), ApiError> {
    if level.is_some_and(|l| sending || l == signxline_store::SuspensionLevel::All) {
        return Err(ApiError::AccountLacksPermissions {
            setting: "suspended",
        });
    }
    Ok(())
}
pub const SEND: &str = "ENVELOPE_ALLOWANCE_EXCEEDED";
pub async fn limits(tx: &mut dyn Tx, state: &ApiState, a: AccountId) -> Result<Quotas, ApiError> {
    Ok(state
        .quotas
        .resolve(&tx.account_limits(a).await.map_err(store_error)?))
}
pub async fn seats(tx: &mut dyn Tx, state: &ApiState, a: AccountId) -> Result<i64, ApiError> {
    Ok(match limits(tx, state, a).await?.users {
        Some(n) => i64::from(n) - tx.users_in_use(a).await.map_err(store_error)?,
        None => i64::MAX / 2,
    })
}
pub async fn storage(state: &ApiState, a: AccountId, size: u64) -> Result<(), ApiError> {
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let q = limits(&mut *tx, state, a).await?;
    check_storage(&mut *tx, q, a, size).await
}
pub async fn check_storage(
    tx: &mut dyn Tx,
    q: Quotas,
    a: AccountId,
    size: u64,
) -> Result<(), ApiError> {
    if size > 0
        && let Some(n) = q.storage_mib
        && (tx.stored_bytes(a).await.map_err(store_error)? as u64).saturating_add(size)
            > u64::from(n) * 1048576
    {
        return Err(ApiError::AccountLacksPermissions {
            setting: "quotas.storage_mib",
        });
    }
    Ok(())
}
pub fn dispatched(s: &EnvelopeState) -> bool {
    s.recipients
        .iter()
        .any(|r| r.status != RecipientStatus::Created)
}
pub async fn reserve(tx: &mut dyn Tx, t: &Target<'_>, s: &EnvelopeState) -> Result<(), ApiError> {
    if t.kind != signxline_store::EnvelopeKind::Envelope
        || !(s.status.is_open() || s.status == signxline_core::envelope::EnvelopeStatus::Completed)
        || !dispatched(s)
    {
        return Ok(());
    }
    let a = t.account().id;
    let overrides = tx.dispatch_limits(a).await.map_err(store_error)?.ok_or(
        ApiError::AccountLacksPermissions {
            setting: "suspended",
        },
    )?;
    let q = t.state.quotas.resolve(&overrides);
    let limits = SendLimits {
        envelopes_per_month: q.envelopes_per_month,
        recipients_per_day: q.recipients_per_day,
    };
    match tx
        .reserve_send(a, t.envelope_id, s.recipients.len() as u32, limits, t.now)
        .await
        .map_err(store_error)?
    {
        SendReservation::Counted | SendReservation::AlreadyCounted => Ok(()),
        SendReservation::EnvelopesPerMonth => Err(ApiError::AccountLacksPermissions {
            setting: "quotas.envelopes_per_month",
        }),
        SendReservation::RecipientsPerDay => Err(ApiError::AccountLacksPermissions {
            setting: "quotas.recipients_per_day",
        }),
    }
}

type Output = Arc<OnceLock<HeaderMap>>;
pub async fn headers(mut req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let out = Output::default();
    req.extensions_mut().insert(out.clone());
    let mut response = next.run(req).await;
    if let Some(h) = out.get() {
        response.headers_mut().extend(h.clone());
    }
    response
}
#[derive(Default)]
pub struct Calls {
    windows: Mutex<HashMap<AccountId, [Window; 2]>>,
    totals: Mutex<HashMap<AccountId, u64>>,
}

impl ApiState {
    pub fn api_calls(&self) -> HashMap<AccountId, u64> {
        self.calls
            .totals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}
#[derive(Default)]
struct Window {
    end: i64,
    used: u64,
}
fn count(
    windows: &mut [Window; 2],
    now: i64,
    q: Quotas,
    h: &mut HeaderMap,
) -> Result<(), ApiError> {
    let mut refusal = None;
    for (w, (seconds, limit, name, left, setting)) in windows.iter_mut().zip([
        (
            3600,
            q.api_calls_per_hour,
            "x-ratelimit-limit",
            "x-ratelimit-remaining",
            "quotas.api_calls_per_hour",
        ),
        (
            30,
            q.api_calls_per_30_seconds,
            "x-burstlimit-limit",
            "x-burstlimit-remaining",
            "quotas.api_calls_per_30_seconds",
        ),
    ]) {
        let Some(limit) = limit else { continue };
        let end = (now.div_euclid(seconds) + 1) * seconds;
        if end != w.end {
            *w = Window { end, used: 0 };
        }
        w.used += 1;
        h.insert(name, limit.into());
        h.insert(left, u64::from(limit).saturating_sub(w.used).into());
        if seconds == 3600 {
            h.insert("x-ratelimit-reset", end.into());
        }
        if w.used > u64::from(limit) && refusal.is_none() {
            h.insert("retry-after", (end - now).into());
            refusal = Some(ApiError::AccountLacksPermissions { setting });
        }
    }
    refusal.map_or(Ok(()), Err)
}
pub async fn call(parts: &Parts, state: &ApiState, a: AccountId) -> Result<(), ApiError> {
    {
        let mut totals = state.calls.totals.lock().map_err(|_| ApiError::Internal)?;
        let total = totals.entry(a).or_default();
        *total = total.saturating_add(1);
    }
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let q = limits(&mut *tx, state, a).await?;
    if q.api_calls_per_hour.is_none() && q.api_calls_per_30_seconds.is_none() {
        return Ok(());
    }
    let mut h = HeaderMap::new();
    let mut calls = state.calls.windows.lock().map_err(|_| ApiError::Internal)?;
    let result = count(
        calls.entry(a).or_default(),
        state.oauth.clock.now().unix_timestamp(),
        q,
        &mut h,
    );
    if let Some(out) = parts.extensions.get::<Output>() {
        let _ = out.set(h);
    }
    result
}
