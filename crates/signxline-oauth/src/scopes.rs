//! The scopes a grant asks for (spec §7.2, D-0124): `signature`,
//! `impersonation` and `extended` are recognised; a recognised scope outside
//! the integration key's allowed scopes is `invalid_scope`; any other scope
//! is accepted, left out of the token, and logged once per integration key
//! and scope name in each process by [`ScopeLog`].
//!
//! The log and its memory cannot be flooded: at most
//! [`MAX_NAMES_PER_KEY`] names are remembered per integration key, a name
//! is cut to [`MAX_NAME_CHARS`] characters, and every character outside
//! printable ASCII (control characters included) and every backslash is
//! escaped before it is remembered or logged. Callers log only once the
//! request is the integration key's own (in the JWT grant: after the
//! assertion's signature verified).

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::{Mutex, PoisonError};

use signxline_core::IntegrationKeyId;
use signxline_core::oauth::{RequestedScopes, Scope, parse_scopes};

use crate::error::OAuthError;

/// The most unrecognised scope names remembered (and logged) per
/// integration key.
pub const MAX_NAMES_PER_KEY: usize = 32;

/// The most characters of an unrecognised scope name that are remembered
/// and logged; the rest is cut.
pub const MAX_NAME_CHARS: usize = 64;

/// Parses `scope` (RFC 6749 §3.3) and checks it against the integration
/// key's `allowed` scopes. A malformed or empty value, or a recognised scope
/// that is not allowed, is `invalid_scope`. Unrecognised scopes pass; the
/// caller leaves them out of the token and logs them.
pub fn check_requested(scope: &str, allowed: &[String]) -> Result<RequestedScopes, OAuthError> {
    let requested = parse_scopes(scope).map_err(|_| OAuthError::InvalidScope)?;
    let all_allowed = requested
        .recognised
        .iter()
        .all(|s| allowed.iter().any(|a| a == s.as_str()));
    if !all_allowed {
        return Err(OAuthError::InvalidScope);
    }
    Ok(requested)
}

/// The token's `scope`: the recognised scopes, space-separated, in the
/// order of [`Scope`] (`signature`, `impersonation`, `extended`).
pub fn scope_string(recognised: &BTreeSet<Scope>) -> String {
    recognised
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A scope name as it may be remembered and logged: its first
/// [`MAX_NAME_CHARS`] characters, each character outside printable ASCII
/// and each backslash escaped as Rust escapes them (`\n`, `\u{1b}`, `\\`).
/// The flag tells whether the name was cut.
pub fn loggable(name: &str) -> (String, bool) {
    let mut out = String::new();
    let mut chars = name.chars();
    for c in chars.by_ref().take(MAX_NAME_CHARS) {
        if c.is_ascii_graphic() && c != '\\' {
            out.push(c);
        } else {
            out.extend(c.escape_default());
        }
    }
    (out, chars.next().is_some())
}

/// What [`ScopeLog::note`] decided for one name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// The first time this key sent this name: log it. `name` is the
    /// [`loggable`] form; `cut` tells whether it was cut.
    First { name: String, cut: bool },
    /// The key's memory just became full with an earlier name and this is a
    /// new one: log, once, that further names go unlogged.
    Full,
    /// Nothing to log: the name was logged before, or the memory is full
    /// and that was logged already.
    Quiet,
}

/// The names remembered for one integration key.
#[derive(Default)]
struct Remembered {
    names: BTreeSet<String>,
    full_noted: bool,
}

/// The unrecognised scope names already logged, per integration key, for
/// this process (D-0124). `Debug` shows nothing of the names.
#[derive(Default)]
pub struct ScopeLog {
    seen: Mutex<HashMap<IntegrationKeyId, Remembered>>,
}

impl fmt::Debug for ScopeLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScopeLog").finish_non_exhaustive()
    }
}

impl ScopeLog {
    /// Records that `key` sent the unrecognised scope `name`, and says what
    /// to log. A name is remembered in its [`loggable`] form, so two names
    /// that agree in their first [`MAX_NAME_CHARS`] characters count as one.
    /// Once [`MAX_NAMES_PER_KEY`] names are remembered for a key, no further
    /// name is remembered.
    pub fn note(&self, key: IntegrationKeyId, name: &str) -> Note {
        let (name, cut) = loggable(name);
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = seen.entry(key).or_default();
        if entry.names.contains(&name) {
            return Note::Quiet;
        }
        if entry.names.len() >= MAX_NAMES_PER_KEY {
            if entry.full_noted {
                return Note::Quiet;
            }
            entry.full_noted = true;
            return Note::Full;
        }
        entry.names.insert(name.clone());
        Note::First { name, cut }
    }

    /// Notes each of `names` for `key` and logs what [`ScopeLog::note`]
    /// says to log. Call it only once the request is the key's own.
    pub fn log_unrecognised(&self, key: IntegrationKeyId, names: &[String]) {
        for name in names {
            match self.note(key, name) {
                Note::First { name, cut } => tracing::info!(
                    client_id = %key,
                    scope = %name,
                    cut,
                    "unrecognised scope left out of the token (D-0124)"
                ),
                Note::Full => tracing::info!(
                    client_id = %key,
                    max = MAX_NAMES_PER_KEY,
                    "further unrecognised scopes of this integration key are left out \
                     of its tokens without a log line (D-0124)"
                ),
                Note::Quiet => {}
            }
        }
    }

    /// Whether the [`loggable`] form of `name` is remembered for `key`.
    pub fn remembers(&self, key: IntegrationKeyId, name: &str) -> bool {
        let (name, _) = loggable(name);
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            .is_some_and(|r| r.names.contains(&name))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use signxline_core::IntegrationKeyId;
    use signxline_core::oauth::Scope;

    use super::{
        MAX_NAME_CHARS, MAX_NAMES_PER_KEY, Note, ScopeLog, check_requested, loggable, scope_string,
    };
    use crate::error::OAuthError;

    fn allowed(scopes: &[&str]) -> Vec<String> {
        scopes.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn check_requested_allowed_and_unrecognised() {
        let two = allowed(&["signature", "impersonation"]);
        let r = check_requested("signature cors impersonation openid cors", &two).unwrap();
        assert_eq!(
            r.recognised,
            BTreeSet::from([Scope::Signature, Scope::Impersonation])
        );
        assert_eq!(r.unrecognised, vec!["cors".to_owned(), "openid".to_owned()]);
        // Only unrecognised scopes: accepted, nothing recognised.
        let r = check_requested("cors", &two).unwrap();
        assert!(r.recognised.is_empty());
    }

    #[test]
    fn check_requested_refuses_not_allowed_and_malformed() {
        let two = allowed(&["signature", "impersonation"]);
        for scope in [
            "signature extended",
            "extended",
            "",
            "   ",
            "signature \"x\"",
            "a\\b",
        ] {
            assert_eq!(
                check_requested(scope, &two).unwrap_err(),
                OAuthError::InvalidScope,
                "{scope:?}"
            );
        }
        // An allowed list that names a scope in another case allows nothing.
        let upper = allowed(&["Signature"]);
        assert_eq!(
            check_requested("signature", &upper).unwrap_err(),
            OAuthError::InvalidScope
        );
    }

    #[test]
    fn scope_string_is_ordered() {
        let all = BTreeSet::from([Scope::Extended, Scope::Impersonation, Scope::Signature]);
        assert_eq!(scope_string(&all), "signature impersonation extended");
        assert_eq!(scope_string(&BTreeSet::new()), "");
    }

    #[test]
    fn scope_log_first_time_only() {
        let log = ScopeLog::default();
        let (a, b) = (IntegrationKeyId::new(), IntegrationKeyId::new());
        assert_eq!(
            log.note(a, "cors"),
            Note::First {
                name: "cors".to_owned(),
                cut: false
            }
        );
        assert_eq!(log.note(a, "cors"), Note::Quiet);
        assert!(log.remembers(a, "cors"));
        // Per integration key.
        assert!(!log.remembers(b, "cors"));
        assert!(matches!(log.note(b, "cors"), Note::First { .. }));
        assert_eq!(log.note(b, "cors"), Note::Quiet);
    }

    #[test]
    fn scope_log_caps_names_per_key() {
        let log = ScopeLog::default();
        let key = IntegrationKeyId::new();
        for i in 0..MAX_NAMES_PER_KEY {
            assert!(
                matches!(log.note(key, &format!("s{i}")), Note::First { .. }),
                "{i}"
            );
        }
        // The next new name: one line that further names go unlogged.
        assert_eq!(log.note(key, "one-more"), Note::Full);
        assert!(!log.remembers(key, "one-more"));
        // Then nothing, for new and old names alike.
        assert_eq!(log.note(key, "and-another"), Note::Quiet);
        assert_eq!(log.note(key, "one-more"), Note::Quiet);
        assert_eq!(log.note(key, "s0"), Note::Quiet);
        // Another key is not affected.
        assert!(matches!(
            log.note(IntegrationKeyId::new(), "one-more"),
            Note::First { .. }
        ));
    }

    #[test]
    fn scope_log_cuts_long_names() {
        let long = "a".repeat(MAX_NAME_CHARS + 36);
        let (name, cut) = loggable(&long);
        assert_eq!(name, "a".repeat(MAX_NAME_CHARS));
        assert!(cut);
        let (name, cut) = loggable(&"a".repeat(MAX_NAME_CHARS));
        assert_eq!(name.chars().count(), MAX_NAME_CHARS);
        assert!(!cut);

        let log = ScopeLog::default();
        let key = IntegrationKeyId::new();
        assert_eq!(
            log.note(key, &long),
            Note::First {
                name: "a".repeat(MAX_NAME_CHARS),
                cut: true
            }
        );
        // Another name with the same first characters counts as the same.
        let other = format!("{}{}", "a".repeat(MAX_NAME_CHARS), "zzz");
        assert_eq!(log.note(key, &other), Note::Quiet);
    }

    #[test]
    fn scope_log_escapes_control_characters() {
        assert_eq!(
            loggable("a\u{1b}[31m\nb\r\t\\c\u{202e}"),
            ("a\\u{1b}[31m\\nb\\r\\t\\\\c\\u{202e}".to_owned(), false)
        );
        // The cut is by characters, before escaping.
        let (name, cut) = loggable(&"\n".repeat(MAX_NAME_CHARS + 1));
        assert_eq!(name, "\\n".repeat(MAX_NAME_CHARS));
        assert!(cut);
        let log = ScopeLog::default();
        let key = IntegrationKeyId::new();
        assert_eq!(
            log.note(key, "x\ny"),
            Note::First {
                name: "x\\ny".to_owned(),
                cut: false
            }
        );
        assert!(log.remembers(key, "x\ny"));
    }
}
