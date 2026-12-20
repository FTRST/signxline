//! Ignored and refused request fields (spec §8.8, D-0005). This task holds
//! the log of ignored fields only; Task 7 adds the lists.
//!
//! A documented field outside sub-project 1 that changes only presentation
//! or notification is accepted, ignored and logged once per account and
//! field name in each process. [`IgnoredFieldLog`] remembers which pairs
//! were logged. Its memory cannot be flooded: at most [`MAX_PAIRS`] pairs
//! are remembered, and once it is full nothing more is remembered or
//! logged.

use std::collections::HashSet;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use signxline_core::AccountId;

/// The most `(account, field name)` pairs remembered.
pub const MAX_PAIRS: usize = 10_000;

/// The ignored fields already logged, per account, for this process
/// (D-0005). `Debug` shows nothing of the pairs.
#[derive(Default)]
pub struct IgnoredFieldLog {
    seen: Mutex<HashSet<(AccountId, String)>>,
}

impl fmt::Debug for IgnoredFieldLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IgnoredFieldLog").finish_non_exhaustive()
    }
}

impl IgnoredFieldLog {
    /// Records that `account` sent the ignored field `field`. True the first
    /// time the pair is seen (log it); false when it was seen before, or when
    /// [`MAX_PAIRS`] pairs are remembered already (then nothing is stored).
    pub fn note(&self, account: AccountId, field: &str) -> bool {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let pair = (account, field.to_owned());
        if seen.contains(&pair) || seen.len() >= MAX_PAIRS {
            return false;
        }
        seen.insert(pair)
    }
}

#[cfg(test)]
mod tests {
    use signxline_core::AccountId;

    use super::{IgnoredFieldLog, MAX_PAIRS};

    #[test]
    fn a_pair_is_new_once() {
        let log = IgnoredFieldLog::default();
        let (a, b) = (AccountId::new(), AccountId::new());
        assert!(log.note(a, "brandId"));
        assert!(!log.note(a, "brandId"));
        // Per account and per field name.
        assert!(log.note(b, "brandId"));
        assert!(log.note(a, "notification"));
        assert!(!log.note(b, "brandId"));
        assert_eq!(format!("{log:?}"), "IgnoredFieldLog { .. }");
    }

    #[test]
    fn the_cap_holds() {
        let log = IgnoredFieldLog::default();
        let account = AccountId::new();
        for i in 0..MAX_PAIRS {
            assert!(log.note(account, &format!("f{i}")), "{i}");
        }
        // Full: a new pair is neither new nor stored.
        let other = AccountId::new();
        assert!(!log.note(other, "brandId"));
        assert!(!log.note(other, "brandId"));
        assert!(!log.note(account, "one-more"));
        // An old pair is still not new.
        assert!(!log.note(account, "f0"));
        let len = log.seen.lock().unwrap().len();
        assert_eq!(len, MAX_PAIRS);
    }
}
