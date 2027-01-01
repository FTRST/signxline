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
use signxline_store::{CallCount, CallWindow, SendLimits, SendReservation, Tx};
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
/// Calls are counted in the database, shared by every process (D-0367). A
/// process takes a block of calls at once and serves from it, so most calls
/// write nothing; the block shrinks as the windows fill, so that calls left
/// unused in one process can't keep another one out for long.
#[derive(Default)]
pub struct Calls {
    blocks: Mutex<HashMap<AccountId, Block>>,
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

/// One process's share of an account's calls.
#[derive(Default)]
struct Block {
    /// The windows as this process's clock and the account's limits make them,
    /// each with the calls to give back at the next take.
    windows: Vec<CallWindow>,
    /// The counts of the database at the last take.
    counts: Vec<CallCount>,
    left: u32,
    /// The second of the last take that got nothing. Until the next second,
    /// calls are refused without asking the database again.
    refused_at: Option<i64>,
}

/// At most this many calls are taken at once.
const BLOCK_MAX: u32 = 50;
/// A take asks for this share of the room left in the fullest window.
const BLOCK_SHARE: i64 = 8;

struct Spec {
    seconds: u32,
    limit: u32,
    name: &'static str,
    left: &'static str,
    setting: &'static str,
}

fn specs(q: Quotas) -> Vec<Spec> {
    [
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
    ]
    .into_iter()
    .filter_map(|(seconds, limit, name, left, setting)| {
        limit.map(|limit| Spec {
            seconds,
            limit,
            name,
            left,
            setting,
        })
    })
    .collect()
}

fn same(a: &[CallWindow], b: &[CallWindow]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| (x.seconds, x.end, x.limit) == (y.seconds, y.end, y.limit))
}

impl Block {
    /// Moves to the current windows. Calls left from a window that goes on
    /// are given back to it at the next take; those of a window that ended
    /// are gone with it.
    fn settle(&mut self, current: &[CallWindow]) {
        if same(&self.windows, current) {
            return;
        }
        let windows = current
            .iter()
            .map(|c| {
                let returned = self
                    .windows
                    .iter()
                    .find(|o| o.seconds == c.seconds && o.end == c.end)
                    .map_or(0, |o| o.returned.saturating_add(self.left));
                CallWindow { returned, ..*c }
            })
            .collect();
        *self = Block {
            windows,
            ..Block::default()
        };
    }
    /// A take in this second got nothing, and no call was taken since.
    fn refused(&self, now: i64) -> bool {
        self.left == 0 && self.refused_at == Some(now)
    }
    fn want(&self) -> u32 {
        let room = self
            .windows
            .iter()
            .enumerate()
            .map(|(i, w)| i64::from(w.limit) - self.counts.get(i).map_or(0, |c| c.taken))
            .min()
            .unwrap_or(0);
        (room / BLOCK_SHARE).clamp(1, i64::from(BLOCK_MAX)) as u32
    }
    fn refusal(&self, specs: &[Spec], now: i64, h: &mut HeaderMap) -> ApiError {
        let Some((s, c)) = specs.iter().zip(&self.counts).find(|(_, c)| c.full) else {
            return ApiError::Internal;
        };
        h.insert("retry-after", (c.end - now).max(1).into());
        ApiError::AccountLacksPermissions { setting: s.setting }
    }
    fn headers(&self, specs: &[Spec], h: &mut HeaderMap) {
        for ((s, w), c) in specs.iter().zip(&self.windows).zip(&self.counts) {
            let left =
                (i64::from(s.limit) - c.taken + i64::from(self.left)).clamp(0, i64::from(s.limit));
            h.insert(s.name, s.limit.into());
            h.insert(s.left, left.into());
            if s.seconds == 3600 {
                h.insert("x-ratelimit-reset", w.end.into());
            }
        }
    }
}

pub async fn call(parts: &Parts, state: &ApiState, a: AccountId) -> Result<(), ApiError> {
    {
        let mut totals = state.calls.totals.lock().map_err(|_| ApiError::Internal)?;
        let total = totals.entry(a).or_default();
        *total = total.saturating_add(1);
    }
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let q = limits(&mut *tx, state, a).await?;
    let specs = specs(q);
    if specs.is_empty() {
        return Ok(());
    }
    let now = state.oauth.clock.now().unix_timestamp();
    let current: Vec<_> = specs
        .iter()
        .map(|s| {
            let seconds = i64::from(s.seconds);
            CallWindow {
                seconds: s.seconds,
                end: (now.div_euclid(seconds) + 1) * seconds,
                limit: s.limit,
                returned: 0,
            }
        })
        .collect();
    let mut h = HeaderMap::new();
    let taking = {
        let mut blocks = state.calls.blocks.lock().map_err(|_| ApiError::Internal)?;
        let block = blocks.entry(a).or_default();
        block.settle(&current);
        if block.left > 0 {
            block.left -= 1;
            block.headers(&specs, &mut h);
            None
        } else if block.refused(now) {
            block.headers(&specs, &mut h);
            let e = block.refusal(&specs, now, &mut h);
            if let Some(out) = parts.extensions.get::<Output>() {
                let _ = out.set(h);
            }
            return Err(e);
        } else {
            // The calls given back go with this take only.
            let windows = block.windows.clone();
            for w in &mut block.windows {
                w.returned = 0;
            }
            Some((windows, block.want()))
        }
    };
    let result = match taking {
        None => Ok(()),
        Some((windows, want)) => {
            // Only a take writes: the read of the limits above needs no write lock (#118).
            tx.rollback().await.map_err(store_error)?;
            let mut tx = state.store.begin().await.map_err(store_error)?;
            let (granted, counts) = tx
                .take_calls(a, &windows, want)
                .await
                .map_err(store_error)?;
            tx.commit().await.map_err(store_error)?;
            let mut blocks = state.calls.blocks.lock().map_err(|_| ApiError::Internal)?;
            let block = blocks.entry(a).or_default();
            block.settle(&current);
            // Calls taken for windows that ended meanwhile are left unused.
            let shown = if same(&block.windows, &windows) {
                block.left = block.left.saturating_add(granted.saturating_sub(1));
                block.counts = counts;
                block.refused_at = (granted == 0).then_some(now);
                block
            } else {
                &mut Block {
                    windows,
                    counts,
                    ..Block::default()
                }
            };
            shown.headers(&specs, &mut h);
            if granted > 0 {
                Ok(())
            } else {
                Err(shown.refusal(&specs, now, &mut h))
            }
        }
    };
    if let Some(out) = parts.extensions.get::<Output>() {
        let _ = out.set(h);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(seconds: u32, end: i64, limit: u32) -> CallWindow {
        CallWindow {
            seconds,
            end,
            limit,
            returned: 0,
        }
    }

    #[test]
    fn calls_left_go_back_to_a_window_that_goes_on() {
        let mut b = Block {
            windows: vec![w(3600, 3600, 100), w(30, 30, 10)],
            counts: vec![
                CallCount {
                    end: 3600,
                    taken: 9,
                    full: false,
                },
                CallCount {
                    end: 30,
                    taken: 9,
                    full: false,
                },
            ],
            left: 4,
            refused_at: None,
        };
        b.settle(&[w(3600, 3600, 100), w(30, 30, 10)]);
        assert_eq!(b.left, 4);
        b.settle(&[w(3600, 3600, 100), w(30, 60, 10)]);
        assert_eq!((b.left, b.counts.len()), (0, 0));
        assert_eq!(b.windows[0].returned, 4);
        assert_eq!(b.windows[1].returned, 0);
        assert_eq!(b.windows[1].end, 60);
    }

    #[test]
    fn a_new_limit_drops_the_block() {
        let mut b = Block {
            windows: vec![w(3600, 3600, 10)],
            left: 3,
            ..Block::default()
        };
        b.settle(&[w(3600, 3600, 0)]);
        assert_eq!(b.left, 0);
        assert_eq!(b.windows[0].limit, 0);
        assert_eq!(b.windows[0].returned, 3);
    }

    #[test]
    fn a_refusal_holds_for_its_second_only() {
        let b = Block {
            refused_at: Some(10),
            ..Block::default()
        };
        assert!(b.refused(10));
        assert!(!b.refused(11));
        assert!(!Block { left: 1, ..b }.refused(10));
    }

    #[test]
    fn blocks_shrink_as_the_window_fills() {
        let mut b = Block {
            windows: vec![w(3600, 3600, 1000), w(30, 30, 80)],
            ..Block::default()
        };
        assert_eq!(b.want(), 10);
        b.windows[1].limit = 10_000;
        assert_eq!(b.want(), BLOCK_MAX);
        b.counts = vec![
            CallCount {
                end: 3600,
                taken: 990,
                full: false,
            },
            CallCount {
                end: 30,
                taken: 0,
                full: false,
            },
        ];
        assert_eq!(b.want(), 1);
    }
}
