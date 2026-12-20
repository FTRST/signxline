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
    /// Seconds a send may spend preparing its documents (design §6.2).
    pub send_budget_secs: u64,
}

impl Default for ApiConfig {
    fn default() -> Self {
        ApiConfig {
            document_max_bytes: 26_214_400,
            envelope_max_bytes: 104_857_600,
            draft_retention_days: 30,
            send_budget_secs: 30,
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
}
