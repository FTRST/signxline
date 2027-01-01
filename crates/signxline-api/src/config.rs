//! The `api` configuration section (spec §9.3). It lives here because this
//! crate never depends on `apps/signxline`; the app's `Config` holds it and
//! its `check_serve_config` checks the ranges.

use serde::{Deserialize, Serialize};

/// What a request body may add to the envelope limit: JSON syntax, the
/// other fields and multipart framing (1 MiB).
const BODY_OVERHEAD: u64 = 1_048_576;

/// `api`: the limits of the envelope operations (spec §9.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApiConfig {
    /// The largest document, in bytes, after base64 decoding (25 MiB).
    pub document_max_bytes: u64,
    /// The most bytes of documents one envelope holds (100 MiB).
    pub envelope_max_bytes: u64,
    /// Days a draft stays in the recycle bin before it is purged (D-0136).
    pub draft_retention_days: u32,
    /// Default lifetime from dispatch. Zero disables expiry.
    pub default_expiry_days: u16,
    /// Seconds a send may spend preparing its documents (design §6.2).
    pub send_budget_secs: u64,
    /// Whether the worker deletes, once a day, stored objects that this
    /// database does not know (`jobs::sweep`). Off by default: it must stay
    /// off while the blob store is shared with a copy of this database, and
    /// after a restore of an older backup, whose newer documents it would
    /// take for orphans.
    pub sweep_orphans: bool,
}

impl Default for ApiConfig {
    fn default() -> Self {
        ApiConfig {
            document_max_bytes: 26_214_400,
            envelope_max_bytes: 104_857_600,
            draft_retention_days: 30,
            default_expiry_days: 120,
            send_budget_secs: 30,
            sweep_orphans: false,
        }
    }
}

impl ApiConfig {
    /// The largest request body, in bytes: `envelope_max_bytes · 4/3`
    /// (base64) plus 1 MiB, in integer arithmetic; with the defaults
    /// 140 858 709. A value too large for `usize` gives `usize::MAX`.
    pub fn body_limit(&self) -> usize {
        let limit = (self.envelope_max_bytes.saturating_mul(4) / 3).saturating_add(BODY_OVERHEAD);
        usize::try_from(limit).unwrap_or(usize::MAX)
    }
}

/// `console`: the page where senders make and send envelopes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConsoleConfig {
    /// The sites that may show an envelope's page in a frame, each exactly as
    /// `https://app.example.com`. Whoever is listed could mislead a sender
    /// into clicking, so list only your own applications.
    pub frame_ancestors: Vec<String>,
    /// How many days the record of who did what in the console is kept,
    /// denied requests included: 1 to 3650, 365 by default. The hourly
    /// cleanup deletes older rows.
    pub access_retention_days: u32,
}

impl Default for ConsoleConfig {
    fn default() -> Self {
        ConsoleConfig {
            frame_ancestors: Vec::new(),
            access_retention_days: 365,
        }
    }
}

impl ConsoleConfig {
    /// The origins as a browser writes them, or the first that isn't one.
    pub fn origins(&self) -> Result<Vec<String>, String> {
        let given = self.frame_ancestors.iter();
        given
            .map(|text| crate::views::origin(text, false).ok_or_else(|| text.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::ApiConfig;

    #[test]
    fn body_limit_of_the_defaults() {
        assert_eq!(ApiConfig::default().body_limit(), 140_858_709);
        let small = ApiConfig {
            envelope_max_bytes: 3000,
            ..ApiConfig::default()
        };
        assert_eq!(small.body_limit(), 1_052_576);
    }

    #[test]
    fn frame_origins_are_exact() {
        let origins = |text: &str| {
            let frame_ancestors = vec!["https://app.example".into(), text.into()];
            let console = super::ConsoleConfig {
                frame_ancestors,
                ..Default::default()
            };
            console.origins()
        };
        for good in ["https://APP2.example:8443", "https://127.0.0.1:9"] {
            assert_eq!(origins(good).unwrap()[1], good.to_lowercase());
        }
        for bad in [
            "https://*.example",
            "*",
            "'self'",
            "http://localhost",
            "https://app.example/",
            "https://app.example/finish",
            "app.example",
            "https://a.example https://b.example",
            "",
        ] {
            assert_eq!(origins(bad), Err(bad.to_owned()));
        }
    }
}
