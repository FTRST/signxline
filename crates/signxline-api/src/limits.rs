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
    /// One take at a time for each account in this process, so that requests
    /// arriving together share one block instead of taking one each.
    takes: Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>,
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

/// The block's windows are later than `current`: another request, whose
/// clock reading came later, has already moved it on.
fn newer(block: &[CallWindow], current: &[CallWindow]) -> bool {
    block.iter().any(|b| {
        current
            .iter()
            .any(|c| c.seconds == b.seconds && b.end > c.end)
    })
}

enum Step {
    Served,
    Refused(ApiError),
    Take,
}

impl Block {
    /// Moves to the current windows, never back to earlier ones. Calls left from a window that goes on
    /// are given back to it at the next take; those of a window that ended
    /// are gone with it.
    fn settle(&mut self, current: &[CallWindow]) {
        if same(&self.windows, current) || newer(&self.windows, current) {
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
    /// The database's count for the window of `seconds`.
    fn count(&self, seconds: u32) -> Option<&CallCount> {
        let i = self.windows.iter().position(|w| w.seconds == seconds)?;
        self.counts.get(i)
    }
    fn refusal(&self, specs: &[Spec], now: i64, h: &mut HeaderMap) -> ApiError {
        let Some((s, c)) = specs
            .iter()
            .find_map(|s| self.count(s.seconds).filter(|c| c.full).map(|c| (s, c)))
        else {
            return ApiError::Internal;
        };
        h.insert("retry-after", (c.end - now).max(1).into());
        ApiError::AccountLacksPermissions { setting: s.setting }
    }
    /// The ends are the database's, like `retry-after`'s, so one answer names
    /// one time even when this process's clock differs.
    fn headers(&self, specs: &[Spec], h: &mut HeaderMap) {
        for s in specs {
            let Some(c) = self.count(s.seconds) else {
                continue;
            };
            let left =
                (i64::from(s.limit) - c.taken + i64::from(self.left)).clamp(0, i64::from(s.limit));
            h.insert(s.name, s.limit.into());
            h.insert(s.left, left.into());
            if s.seconds == 3600 {
                h.insert("x-ratelimit-reset", c.end.into());
            }
        }
    }
    fn step(
        &mut self,
        current: &[CallWindow],
        specs: &[Spec],
        now: i64,
        h: &mut HeaderMap,
    ) -> Step {
        self.settle(current);
        if self.left > 0 {
            self.left -= 1;
            self.headers(specs, h);
            Step::Served
        } else if self.refused(now) {
            self.headers(specs, h);
            Step::Refused(self.refusal(specs, now, h))
        } else {
            Step::Take
        }
    }
    /// The windows to take for and how many calls to ask. The calls given
    /// back go with this take only.
    fn start_take(&mut self) -> (Vec<CallWindow>, u32) {
        let windows = self.windows.clone();
        for w in &mut self.windows {
            w.returned = 0;
        }
        (windows, self.want())
    }
    /// A take that failed gives its calls back, unless the block moved on.
    fn undo_take(&mut self, windows: &[CallWindow]) {
        if same(&self.windows, windows) {
            for (w, t) in self.windows.iter_mut().zip(windows) {
                w.returned = w.returned.saturating_add(t.returned);
            }
        }
    }
    /// Keeps what a take got, if the block is still at the take's windows.
    /// A block that moved on meanwhile is left as it is: the calls taken for
    /// the earlier windows are then left unused.
    fn finish_take(
        &mut self,
        windows: &[CallWindow],
        granted: u32,
        counts: &[CallCount],
        now: i64,
    ) -> bool {
        if !same(&self.windows, windows) {
            return false;
        }
        self.left = self.left.saturating_add(granted.saturating_sub(1));
        self.counts = counts.to_vec();
        self.refused_at = (granted == 0).then_some(now);
        true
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
    let first = {
        let mut blocks = state.calls.blocks.lock().map_err(|_| ApiError::Internal)?;
        blocks
            .entry(a)
            .or_default()
            .step(&current, &specs, now, &mut h)
    };
    let result = match first {
        Step::Served => Ok(()),
        Step::Refused(e) => Err(e),
        Step::Take => {
            // Only a take writes: the read of the limits above needs no write lock (#118).
            tx.rollback().await.map_err(store_error)?;
            take(state, a, &specs, &current, now, &mut h).await
        }
    };
    if let Some(out) = parts.extensions.get::<Output>() {
        let _ = out.set(h);
    }
    result
}

/// Takes calls from the database, one take at a time for the account in this
/// process. A request that waited for its turn looks at the block again first:
/// the take before it has most likely filled it. The turn ends with the
/// future, so a request cancelled while it waits or takes doesn't keep it.
async fn take(
    state: &ApiState,
    a: AccountId,
    specs: &[Spec],
    current: &[CallWindow],
    now: i64,
    h: &mut HeaderMap,
) -> Result<(), ApiError> {
    let turn = {
        let mut takes = state.calls.takes.lock().map_err(|_| ApiError::Internal)?;
        takes.entry(a).or_default().clone()
    };
    let _turn = turn.lock().await;
    let (windows, want) = {
        let mut blocks = state.calls.blocks.lock().map_err(|_| ApiError::Internal)?;
        let block = blocks.entry(a).or_default();
        match block.step(current, specs, now, h) {
            Step::Served => return Ok(()),
            Step::Refused(e) => return Err(e),
            Step::Take => block.start_take(),
        }
    };
    // After a commit that failed nobody knows whether the database has the
    // calls back. Giving them back again could let too many calls through.
    let mut unsure = false;
    let taken = async {
        let mut tx = state.store.begin().await?;
        let got = tx.take_calls(a, &windows, want).await?;
        unsure = true;
        tx.commit().await?;
        Ok::<_, signxline_store::StoreError>(got)
    }
    .await;
    let mut blocks = state.calls.blocks.lock().map_err(|_| ApiError::Internal)?;
    let block = blocks.entry(a).or_default();
    let (granted, counts) = match taken {
        Ok(got) => got,
        Err(e) => {
            if !unsure {
                block.undo_take(&windows);
            }
            return Err(store_error(e));
        }
    };
    let late = Block {
        windows,
        counts,
        ..Block::default()
    };
    let shown = if block.finish_take(&late.windows, granted, &late.counts, now) {
        &*block
    } else {
        &late
    };
    shown.headers(specs, h);
    if granted > 0 {
        Ok(())
    } else {
        Err(shown.refusal(specs, now, h))
    }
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

    fn c(end: i64, taken: i64, full: bool) -> CallCount {
        CallCount { end, taken, full }
    }

    #[test]
    fn a_late_request_keeps_a_newer_block() {
        let mut b = Block {
            windows: vec![w(3600, 3600, 100), w(30, 60, 10)],
            counts: vec![c(3600, 20, false), c(60, 5, false)],
            left: 3,
            refused_at: None,
        };
        b.settle(&[w(3600, 3600, 100), w(30, 30, 10)]);
        assert_eq!(b.left, 3);
        assert_eq!(b.windows[1].end, 60);
        assert_eq!(b.counts.len(), 2);
    }

    #[test]
    fn a_late_take_leaves_a_newer_block() {
        let old = vec![w(3600, 3600, 100), w(30, 30, 10)];
        let mut b = Block {
            windows: vec![w(3600, 3600, 100), w(30, 60, 10)],
            counts: vec![c(3600, 20, false), c(60, 5, false)],
            left: 3,
            refused_at: None,
        };
        assert!(!b.finish_take(&old, 5, &[c(3600, 9, false), c(30, 9, false)], 1));
        assert_eq!((b.left, b.counts[0].taken, b.windows[1].end), (3, 20, 60));
        // A changed limit is a block that moved on too.
        let mut b = Block {
            windows: vec![w(3600, 3600, 50), w(30, 30, 10)],
            ..Block::default()
        };
        assert!(!b.finish_take(&old, 5, &[c(3600, 9, false), c(30, 9, false)], 1));
        assert_eq!((b.left, b.windows[0].limit), (0, 50));
        let mut b = Block {
            windows: old.clone(),
            left: 1,
            ..Block::default()
        };
        assert!(b.finish_take(&old, 5, &[c(3600, 9, false), c(30, 9, false)], 1));
        assert_eq!((b.left, b.counts[1].taken), (5, 9));
    }

    #[test]
    fn a_failed_take_gives_its_calls_back() {
        let mut b = Block {
            windows: vec![w(3600, 3600, 100)],
            ..Block::default()
        };
        b.windows[0].returned = 4;
        let (windows, _) = b.start_take();
        assert_eq!(b.windows[0].returned, 0);
        b.undo_take(&windows);
        assert_eq!(b.windows[0].returned, 4);
    }

    #[test]
    fn the_reset_is_the_databases_end() {
        let b = Block {
            windows: vec![w(3600, 3600, 100)],
            counts: vec![c(7200, 100, true)],
            ..Block::default()
        };
        let specs = specs(Quotas {
            api_calls_per_hour: Some(100),
            ..Quotas::default()
        });
        let mut h = HeaderMap::new();
        b.headers(&specs, &mut h);
        let e = b.refusal(&specs, 3590, &mut h);
        assert_eq!(h["x-ratelimit-reset"], "7200");
        assert_eq!(h["retry-after"], "3610");
        assert!(matches!(e, ApiError::AccountLacksPermissions { .. }));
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
