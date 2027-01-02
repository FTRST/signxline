//! Rate limits per process (spec §8.3, D-0128): buckets in memory, one per
//! kind of limit and key. Sign-in is limited by email address (or, from a
//! browser with a valid device cookie for that address, by that device at
//! that address) and by client address, the TOTP step by user, and the
//! token endpoint by integration key, by the key's account and by client
//! address. A client address is its IP, or for IPv6 its /64
//! ([`peer_key`]). The key's and the account's buckets are charged only
//! once the client has proved it is the key.
//!
//! Each bucket is GCRA (the generic cell rate algorithm), the exact
//! equivalent of a token bucket that holds `n` requests and refills at `n`
//! a minute. It keeps one time per key, when the bucket is full again, and
//! counts in [`Duration`]s, never in floats. A bucket that is full again is
//! the same as no bucket, so it is pruned. The time always comes from the
//! caller's clock, never from the system's.
//!
//! The buckets live in one process: a deployment with several API processes
//! multiplies each limit by their number (D-0128). Nothing here logs, and
//! `Debug` shows no key.

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Mutex, PoisonError};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use signxline_store::IntegrationKey;
use time::{Duration, OffsetDateTime};

use crate::random;
use crate::state::OAuthState;

/// The usual period (an hour for sign-up): a limit of `n` allows `n`
/// requests at once, then one more every `WINDOW / n`.
pub const WINDOW: Duration = Duration::minutes(1);

/// What a bucket limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    SignupIp,
    ActivationIp,
    /// Sign-in attempts at one email address, by [`email_bucket`], from
    /// browsers without a valid device cookie for that address.
    LoginEmail,
    /// Sign-in attempts at one email address from one device cookie, by
    /// [`device_bucket`].
    LoginDevice,
    /// Sign-in attempts from one client address.
    LoginIp,
    /// Sign-in pages opened from one client address (`GET /oauth/auth` and
    /// `GET /console/login`, in one bucket): each stores a pending request
    /// before anyone has signed in.
    LoginPageIp,
    OidcStart,
    OidcCallback,
    /// Addresses whose organisation is looked up, from one client address.
    OrganisationIp,
    /// TOTP codes posted for one user.
    TotpUser,
    /// Token requests of one integration key.
    TokenKey,
    /// Token requests of the integration keys of one account.
    TokenAccount,
    /// Token requests from one client address.
    TokenIp,
    /// A signer's access codes from one client address (Plan 1.5 spec §5.4).
    AccessCodeIp,
}

/// How long a refused client should wait before the next request, in whole
/// seconds and at least one: the value of `Retry-After` (RFC 9110 §10.2.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryAfter(pub u64);

impl RetryAfter {
    /// `wait` rounded up to whole seconds, and at least one second.
    fn ceil(wait: Duration) -> RetryAfter {
        let mut secs = wait.whole_seconds();
        if wait.subsec_nanoseconds() > 0 {
            secs = secs.saturating_add(1);
        }
        RetryAfter(u64::try_from(secs).unwrap_or(0).max(1))
    }
}

/// The buckets of one process. One serves the whole process, behind one
/// mutex that is never held across an `.await`. `Debug` shows nothing of
/// the keys (email addresses, client addresses, IDs).
#[derive(Default)]
pub struct Limiter {
    buckets: Mutex<Buckets>,
}

#[derive(Default)]
struct Buckets {
    /// Per kind and key, when the bucket is full again (GCRA's theoretical
    /// arrival time).
    full_at: HashMap<(Kind, String), OffsetDateTime>,
    /// When the buckets were last pruned.
    last_prune: Option<OffsetDateTime>,
}

impl Buckets {
    /// Drops every bucket that is full again at `now`, when a [`WINDOW`] or
    /// more has passed since the last prune, or the clock has gone back.
    fn prune(&mut self, now: OffsetDateTime) {
        let due = self
            .last_prune
            .is_none_or(|last| now < last || now - last >= WINDOW);
        if due {
            self.full_at.retain(|_, full_at| *full_at > now);
            self.last_prune = Some(now);
        }
    }
}

impl Kind {
    fn window(self) -> Duration {
        match self {
            Self::SignupIp => Duration::hours(1),
            _ => WINDOW,
        }
    }
}
impl Limiter {
    /// Takes one request at `now` from the bucket of `kind` and `key`, which
    /// holds `per_minute` requests and refills over the kind’s window.
    /// Refused, with nothing taken, when the bucket is empty: the error says
    /// how long until it holds one again. A limit of `0` refuses every
    /// request with a wait of a [`WINDOW`] (fail closed). A clock that goes
    /// back is no error: the bucket then waits for the time it had reached.
    pub fn check(
        &self,
        kind: Kind,
        key: &str,
        per_minute: u32,
        now: OffsetDateTime,
    ) -> Result<(), RetryAfter> {
        self.admit(kind, key, per_minute, now, true)
    }

    /// Whether [`Limiter::check`] would take one request at `now`, without
    /// taking it: the same answer, and no bucket changes. For a bucket that
    /// is charged only once a request has succeeded.
    pub fn peek(
        &self,
        kind: Kind,
        key: &str,
        per_minute: u32,
        now: OffsetDateTime,
    ) -> Result<(), RetryAfter> {
        self.admit(kind, key, per_minute, now, false)
    }

    /// Takes one request at `now` from the bucket of `kind` and `key`
    /// whether or not it is empty, so that a request already served is
    /// counted all the same: an empty bucket then waits one interval longer.
    /// A limit of `0` takes nothing (every request is refused anyway).
    pub fn charge(&self, kind: Kind, key: &str, per_minute: u32, now: OffsetDateTime) {
        if per_minute == 0 {
            return;
        }
        let interval = kind.window() / per_minute;
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        buckets.prune(now);
        let slot = (kind, key.to_owned());
        let full_at = buckets
            .full_at
            .get(&slot)
            .map_or(now, |&full_at| full_at.max(now));
        if let Some(next) = full_at.checked_add(interval) {
            buckets.full_at.insert(slot, next);
        }
    }

    /// [`Limiter::check`] when `take`, else [`Limiter::peek`].
    fn admit(
        &self,
        kind: Kind,
        key: &str,
        per_minute: u32,
        now: OffsetDateTime,
        take: bool,
    ) -> Result<(), RetryAfter> {
        if per_minute == 0 {
            return Err(RetryAfter::ceil(kind.window()));
        }
        // One request every `interval`; `tolerance` is how far ahead of the
        // clock a bucket may be and still hold one request.
        let window = kind.window();
        let interval = window / per_minute;
        let tolerance = window - interval;
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        buckets.prune(now);
        let slot = (kind, key.to_owned());
        let full_at = buckets
            .full_at
            .get(&slot)
            .map_or(now, |&full_at| full_at.max(now));
        let ahead = full_at - now;
        if ahead > tolerance {
            return Err(RetryAfter::ceil(ahead - tolerance));
        }
        let Some(next) = full_at.checked_add(interval) else {
            return Err(RetryAfter::ceil(kind.window()));
        };
        if take {
            buckets.full_at.insert(slot, next);
        }
        Ok(())
    }
}

impl fmt::Debug for Limiter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Limiter").finish_non_exhaustive()
    }
}

/// The key of a client address, without the port: an IPv4 address as it
/// is, an IPv4-mapped IPv6 address as its IPv4 address, and any other IPv6
/// address as its /64 prefix (`2001:db8:1:2::/64`), since one client
/// usually holds a whole /64 and could otherwise take a new bucket per
/// address.
pub fn peer_key(peer: SocketAddr) -> String {
    match peer.ip().to_canonical() {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            let prefix = Ipv6Addr::from_bits(v6.to_bits() & !u128::from(u64::MAX));
            format!("{prefix}/64")
        }
    }
}

/// The key of an email address: lower-cased one character at a time. The
/// stores compare `lower(email)`, which PostgreSQL applies per character,
/// so two addresses one store takes as the same must share one bucket. The
/// key may join more addresses than the store does: `İ` (U+0130) becomes a
/// plain `i` (glibc's `towlower`), a dotless `ı` becomes `i` (Turkish and
/// Azeri collations lower `I` to `ı`), a final `ς` becomes `σ` (ICU's
/// final-sigma rule), and the combining dot above (U+0307, which ICU adds
/// to a lowered `İ`) is dropped. That covers SQLite and PostgreSQL's glibc
/// and ICU collations, except Lithuanian ones, whose lowered `Ì`, `Í` and
/// `Ĩ` keep a dot and an accent: there an address may get a second bucket.
pub(crate) fn email_key(email: &str) -> String {
    email
        .chars()
        .map(|c| if c == '\u{130}' { 'i' } else { c })
        .flat_map(char::to_lowercase)
        .filter(|&c| c != '\u{307}')
        .map(|c| match c {
            'ς' => 'σ',
            'ı' => 'i',
            c => c,
        })
        .collect()
}

/// The bucket name of an email address: SHA-256 of [`email_key`], in
/// base64url. Fixed in size, and no address is kept in memory.
pub(crate) fn email_bucket(email: &str) -> String {
    URL_SAFE_NO_PAD.encode(random::hash(&email_key(email)))
}

/// The bucket name of the device `device_id` at the address `email`: the
/// device ID in base64url, a dot, and [`email_bucket`]. The cookie's tag
/// already binds the ID to the address (byte for byte);
/// the address in the name keeps the buckets apart all the same.
pub(crate) fn device_bucket(device_id: &[u8; 16], email: &str) -> String {
    format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(device_id),
        email_bucket(email)
    )
}

/// Takes one request from the bucket of the client address `peer` for the
/// sign-in pages that store a pending request (`GET /oauth/auth` and
/// `GET /console/login`), at `login_page_per_minute`. Over the limit is the
/// "try again later" page, before anything is read or stored.
pub(crate) fn check_login_page(
    state: &OAuthState,
    peer: SocketAddr,
    now: OffsetDateTime,
) -> Result<(), crate::pages::PageError> {
    let per_minute = state.limits.login_page_per_minute;
    state
        .limiter
        .check(Kind::LoginPageIp, &peer_key(peer), per_minute, now)
        .map_err(crate::pages::PageError::TooManyAttempts)
}

/// Takes one request from the bucket of the integration key `key`, then
/// from the bucket of its account, each at `token_per_minute`. A refusal by
/// the key's bucket leaves the account's untouched. Called only once the
/// client has proved it is the key (a matching secret or signature), so
/// that nobody drains these buckets with a public ID.
pub(crate) fn check_token_key(state: &OAuthState, key: &IntegrationKey) -> Result<(), RetryAfter> {
    let now = state.clock.now();
    let per_minute = state.limits.token_per_minute;
    let limiter = &state.limiter;
    limiter.check(Kind::TokenKey, &key.id.to_string(), per_minute, now)?;
    limiter.check(
        Kind::TokenAccount,
        &key.account_id.to_string(),
        per_minute,
        now,
    )
}

/// Refuses a token request of the public integration key `key` while its
/// bucket (at `token_per_minute`) is empty, and takes nothing from it. A
/// public key has no secret and its client ID is public, so a request that
/// only names it must not drain its bucket: [`charge_public_key`] takes from
/// it once a grant has succeeded. Its account's bucket is left alone, so
/// that one public key cannot shut out the account's other keys.
pub(crate) fn peek_public_key(state: &OAuthState, key: &IntegrationKey) -> Result<(), RetryAfter> {
    let now = state.clock.now();
    let per_minute = state.limits.token_per_minute;
    state
        .limiter
        .peek(Kind::TokenKey, &key.id.to_string(), per_minute, now)
}

/// Takes one request from the bucket of the public integration key `key`,
/// after a grant of it succeeded (a code redeemed, a refresh token rotated).
/// The tokens are issued already, so this refuses nothing; but grants that
/// passed [`peek_public_key`] together and overran the bucket are all
/// counted, and the next peek waits for them.
pub(crate) fn charge_public_key(state: &OAuthState, key: &IntegrationKey) {
    let now = state.clock.now();
    let per_minute = state.limits.token_per_minute;
    state
        .limiter
        .charge(Kind::TokenKey, &key.id.to_string(), per_minute, now);
}

#[cfg(test)]
impl Limiter {
    /// How many buckets are kept.
    fn len(&self) -> usize {
        self.buckets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .full_at
            .len()
    }
}

/// The wait a client is told when the store stayed locked for its whole
/// wait (issue #118): `503` with this `Retry-After`, as the API answers.
pub(crate) const BUSY_RETRY: RetryAfter = RetryAfter(5);

/// Whether `error` is the store's [`StoreError::Busy`]: the database stayed
/// locked for the whole wait, so the request may succeed a moment later.
///
/// [`StoreError::Busy`]: signxline_store::StoreError::Busy
pub(crate) fn is_busy(error: &(dyn std::error::Error + 'static)) -> bool {
    use crate::signing::KeyError;
    use signxline_store::StoreError;
    matches!(error.downcast_ref(), Some(StoreError::Busy(_)))
        || matches!(
            error.downcast_ref(),
            Some(KeyError::Store(StoreError::Busy(_)))
        )
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use time::{Duration, OffsetDateTime};

    use super::{Kind, Limiter, RetryAfter, email_bucket, email_key, peer_key};

    fn t0() -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
    }

    /// `n` requests for `key` at `at`, a limit of `n`: each allowed.
    fn fill(l: &Limiter, key: &str, n: u32, at: OffsetDateTime) {
        for i in 0..n {
            assert_eq!(l.check(Kind::LoginIp, key, n, at), Ok(()), "{key}: {i}");
        }
    }

    #[test]
    fn signup_refills_over_an_hour() {
        let limiter = Limiter::default();
        for _ in 0..5 {
            assert_eq!(limiter.check(Kind::SignupIp, "a", 5, t0()), Ok(()));
        }
        assert_eq!(
            limiter.check(Kind::SignupIp, "a", 5, t0()),
            Err(RetryAfter(720))
        );
        assert_eq!(
            limiter.check(Kind::SignupIp, "a", 5, t0() + Duration::minutes(12)),
            Ok(())
        );
    }

    #[test]
    fn peek_answers_like_check_and_takes_nothing() {
        let l = Limiter::default();
        // Any number of peeks at a bucket take nothing from it.
        for _ in 0..10 {
            assert_eq!(l.peek(Kind::LoginIp, "a", 3, t0()), Ok(()));
        }
        fill(&l, "a", 3, t0());
        // Empty: a peek is refused with the wait a check would give.
        assert_eq!(l.peek(Kind::LoginIp, "a", 3, t0()), Err(RetryAfter(20)));
        assert_eq!(l.check(Kind::LoginIp, "a", 3, t0()), Err(RetryAfter(20)));
        // A limit of zero refuses a peek too (fail closed).
        assert_eq!(l.peek(Kind::LoginIp, "b", 0, t0()), Err(RetryAfter(60)));
    }

    #[test]
    fn charge_counts_past_an_empty_bucket() {
        let l = Limiter::default();
        fill(&l, "a", 3, t0());
        // Two more served past the limit: each makes the wait one interval
        // (20 s) longer.
        l.charge(Kind::LoginIp, "a", 3, t0());
        l.charge(Kind::LoginIp, "a", 3, t0());
        assert_eq!(l.peek(Kind::LoginIp, "a", 3, t0()), Err(RetryAfter(60)));
        // A limit of zero takes nothing and does not panic.
        l.charge(Kind::LoginIp, "b", 0, t0());
        assert_eq!(l.peek(Kind::LoginIp, "b", 3, t0()), Ok(()));
    }

    #[test]
    fn n_allowed_then_refused() {
        let l = Limiter::default();
        fill(&l, "a", 3, t0());
        // The next one may come one interval on: 60 s / 3.
        assert_eq!(l.check(Kind::LoginIp, "a", 3, t0()), Err(RetryAfter(20)));
        // A refusal takes nothing: the wait is the same.
        assert_eq!(l.check(Kind::LoginIp, "a", 3, t0()), Err(RetryAfter(20)));
        // A limit of one: a whole minute.
        fill(&l, "b", 1, t0());
        assert_eq!(l.check(Kind::LoginIp, "b", 1, t0()), Err(RetryAfter(60)));
    }

    #[test]
    fn refills_after_a_minute() {
        let l = Limiter::default();
        fill(&l, "a", 3, t0());
        let later = t0() + Duration::minutes(1);
        fill(&l, "a", 3, later);
        assert_eq!(l.check(Kind::LoginIp, "a", 3, later), Err(RetryAfter(20)));
    }

    #[test]
    fn partial_refill_after_one_interval() {
        let l = Limiter::default();
        fill(&l, "a", 3, t0());
        let before = t0() + Duration::seconds(19);
        assert_eq!(l.check(Kind::LoginIp, "a", 3, before), Err(RetryAfter(1)));
        let after = t0() + Duration::seconds(20);
        assert_eq!(l.check(Kind::LoginIp, "a", 3, after), Ok(()));
        assert_eq!(l.check(Kind::LoginIp, "a", 3, after), Err(RetryAfter(20)));
    }

    #[test]
    fn retry_after_rounds_up_to_at_least_one() {
        let l = Limiter::default();
        fill(&l, "a", 3, t0());
        // Half a second and one nanosecond before a request may come: 1 s.
        for early in [Duration::milliseconds(500), Duration::nanoseconds(1)] {
            let at = t0() + Duration::seconds(20) - early;
            assert_eq!(
                l.check(Kind::LoginIp, "a", 3, at),
                Err(RetryAfter(1)),
                "{early}"
            );
        }
        // 19.5 s to wait: 20.
        let at = t0() + Duration::milliseconds(500);
        assert_eq!(l.check(Kind::LoginIp, "a", 3, at), Err(RetryAfter(20)));
        // An interval of no whole number of seconds, 60 s / 7: after seven
        // requests at once the eighth waits 8 × 60/7 − 60 = 8.57… s, so 9.
        fill(&l, "b", 7, t0());
        assert_eq!(l.check(Kind::LoginIp, "b", 7, t0()), Err(RetryAfter(9)));
    }

    #[test]
    fn zero_refuses_every_request() {
        let l = Limiter::default();
        for at in [t0(), t0() + Duration::hours(1)] {
            assert_eq!(l.check(Kind::TokenKey, "a", 0, at), Err(RetryAfter(60)));
        }
        assert_eq!(l.len(), 0);
    }

    #[test]
    fn clock_going_back_never_panics() {
        let l = Limiter::default();
        fill(&l, "a", 3, t0());
        // An hour back: the bucket waits for the time it had reached, an
        // hour and a minute ahead, less the 40 s of tolerance.
        let earlier = t0() - Duration::hours(1);
        assert_eq!(
            l.check(Kind::LoginIp, "a", 3, earlier),
            Err(RetryAfter(3620))
        );
        // Another key at the earlier time is a new bucket.
        fill(&l, "b", 3, earlier);
        // Forward again, the first bucket has refilled as before.
        fill(&l, "a", 3, t0() + Duration::minutes(1));
    }

    #[test]
    fn prune_drops_full_buckets_only() {
        let l = Limiter::default();
        // At t0 the first prune runs; `a` is full again at t0 + 20 s.
        assert_eq!(l.check(Kind::LoginIp, "a", 3, t0()), Ok(()));
        // Less than a minute on: no prune, so `a` is kept although full.
        let t30 = t0() + Duration::seconds(30);
        assert_eq!(l.check(Kind::LoginIp, "e", 3, t30), Ok(()));
        assert_eq!(l.len(), 2);
        // `d` is emptied at t0 + 50 s and is full again at t0 + 110 s.
        fill(&l, "d", 3, t0() + Duration::seconds(50));
        assert_eq!(l.len(), 3);
        // A minute after the first prune: `a` and `e` are full and dropped,
        // `d` is kept, and `c` is added.
        let t60 = t0() + Duration::minutes(1);
        assert_eq!(l.check(Kind::LoginIp, "c", 3, t60), Ok(()));
        assert_eq!(l.len(), 2);
        // `d` still holds what it had: 50 s ahead, 10 s past the tolerance.
        assert_eq!(l.check(Kind::LoginIp, "d", 3, t60), Err(RetryAfter(10)));
    }

    #[test]
    fn kinds_and_keys_are_apart() {
        let l = Limiter::default();
        fill(&l, "a", 3, t0());
        assert_eq!(l.check(Kind::LoginIp, "a", 3, t0()), Err(RetryAfter(20)));
        for kind in [
            Kind::LoginEmail,
            Kind::LoginDevice,
            Kind::TotpUser,
            Kind::TokenKey,
            Kind::TokenAccount,
            Kind::TokenIp,
        ] {
            assert_eq!(l.check(kind, "a", 3, t0()), Ok(()), "{kind:?}");
        }
        assert_eq!(l.check(Kind::LoginIp, "b", 3, t0()), Ok(()));
    }

    #[test]
    fn peer_key_is_the_canonical_ip() {
        for (addr, key) in [
            ("192.0.2.1:443", "192.0.2.1"),
            ("192.0.2.1:50000", "192.0.2.1"),
            ("[::ffff:192.0.2.1]:443", "192.0.2.1"),
            ("[2001:db8::1]:443", "2001:db8::/64"),
            ("[2001:db8:1:2:a:b:c:d]:443", "2001:db8:1:2::/64"),
        ] {
            let addr: SocketAddr = addr.parse().unwrap();
            assert_eq!(peer_key(addr), key, "{addr}");
        }
    }

    #[test]
    fn peer_key_of_ipv6_is_its_64_prefix() {
        let key = |addr: &str| peer_key(addr.parse().unwrap());
        // Two addresses of one /64, on any port: one key.
        let one = key("[2001:db8:1:2::1]:443");
        assert_eq!(one, "2001:db8:1:2::/64");
        assert_eq!(key("[2001:db8:1:2:ffff:ffff:ffff:ffff]:50000"), one);
        // The next /64: another key.
        assert_ne!(key("[2001:db8:1:3::1]:443"), one);
        // A mapped IPv4 address keeps its own key, not a prefix.
        assert_eq!(key("[::ffff:198.51.100.7]:443"), "198.51.100.7");
        assert_ne!(
            key("[::ffff:198.51.100.7]:443"),
            key("[::ffff:198.51.100.8]:443")
        );
    }

    #[test]
    fn email_key_lowers_each_character() {
        // Σ lower-cases to σ wherever it stands, as PostgreSQL's `lower`
        // does; `str::to_lowercase` would give a final ς before `@`.
        let key = email_key("aσ.bσ@x");
        for email in ["aΣ.bσ@x", "aσ.bΣ@x", "AΣ.BΣ@X"] {
            assert_eq!(email_key(email), key, "{email}");
        }
        // İ joins plain i, as glibc's `lower` makes it, and `i` with a
        // combining dot above, as ICU's makes it.
        assert_eq!(email_key("adİ@x"), "adi@x");
        assert_eq!(email_key("adi\u{307}@x"), "adi@x");
        // A final ς joins σ, as ICU's `lower` makes Σ there.
        assert_eq!(email_key("aς@x"), email_key("aΣ@x"));
        assert_eq!(email_key("aς@x"), "aσ@x");
        // A dotless ı joins i, and I, as Turkish collations make I ı.
        assert_eq!(email_key("admın@x"), email_key("ADMIN@x"));
        assert_eq!(email_key("admın@x"), "admin@x");
        assert_eq!(
            email_key("Ada.Lovelace@Example.TEST"),
            "ada.lovelace@example.test"
        );
    }

    #[test]
    fn email_bucket_is_a_fixed_size_hash() {
        let bucket = email_bucket("Ada.Lovelace@Example.TEST");
        assert_eq!(bucket, email_bucket("ada.lovelace@example.test"));
        assert_ne!(bucket, email_bucket("ada@example.test"));
        // 32 bytes in base64url without padding, and no trace of the address.
        assert_eq!(bucket.len(), 43);
        assert!(!bucket.to_lowercase().contains("ada"));
    }

    #[test]
    fn debug_shows_no_key() {
        let l = Limiter::default();
        l.check(Kind::LoginEmail, "ada@example.test", 3, t0())
            .unwrap();
        let shown = format!("{l:?}");
        assert!(!shown.contains("ada"), "{shown}");
    }

    /// A store that stayed locked is `503` with `Retry-After` on every kind
    /// of answer (issue #118); any other store error stays `500`.
    #[test]
    fn a_busy_store_is_503() {
        use axum::http::{StatusCode, header};
        use axum::response::IntoResponse;
        use signxline_store::StoreError;

        let busy = StoreError::Busy("database is locked".into());
        let other = StoreError::Db("disk I/O error".into());
        assert!(super::is_busy(&busy));
        assert!(!super::is_busy(&other));
        let keys = crate::signing::KeyError::Store(StoreError::Busy("database is locked".into()));
        assert!(super::is_busy(&keys));
        let answers = [
            (
                crate::bearer::server_error("t", &busy).into_response(),
                crate::bearer::server_error("t", &other).into_response(),
            ),
            (
                crate::pages::server_error("t", &busy).into_response(),
                crate::pages::server_error("t", &other).into_response(),
            ),
            (
                crate::code_grant::server_error("t", &busy).into_response(),
                crate::code_grant::server_error("t", &other).into_response(),
            ),
        ];
        for (busy, other) in answers {
            assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(busy.headers()[header::RETRY_AFTER], "5");
            assert_eq!(other.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert!(other.headers().get(header::RETRY_AFTER).is_none());
        }
    }
}
