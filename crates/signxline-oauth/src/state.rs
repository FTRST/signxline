//! The OAuth router's state, and the configuration sections it reads
//! (spec §6). The sections live here because this crate never depends on
//! `apps/signxline`; the app's `Config` holds them.

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use signxline_core::KeyRing;
use signxline_store::Store;

use crate::clock::Clock;
use crate::limits::Limiter;
use crate::scopes::ScopeLog;
use crate::signing::TokenKeys;

/// `hosts`: the OAuth and REST host names, without scheme, port or path.
/// `load_config` stores them lower-case; `serve` checks them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HostsConfig {
    /// The hosts `/oauth/*` and `/logout` answer on (D-0120).
    pub oauth: Vec<String>,
    /// The REST hosts; Plan 1.3 routes `/restapi/*` by them.
    pub rest: Vec<String>,
}

/// `limits`: requests per minute, per process (spec §8.3, D-0128), enforced
/// by [`crate::limits`]. `login_per_minute` limits sign-in per email address
/// and per client address, and the TOTP step per user; `token_per_minute`
/// limits the token endpoint per integration key, per account and per
/// client address; `access_code_per_minute` limits the access codes of signers
/// per client address; `login_page_per_minute` limits the sign-in pages that
/// store a pending request (`GET /oauth/auth` and `GET /console/login`) per
/// client address. `0` refuses every request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimitsConfig {
    pub login_per_minute: u32,
    pub token_per_minute: u32,
    pub access_code_per_minute: u32,
    pub login_page_per_minute: u32,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        LimitsConfig {
            login_per_minute: 10,
            token_per_minute: 60,
            access_code_per_minute: 10,
            login_page_per_minute: 60,
        }
    }
}

/// What the OAuth routes need. `Debug` shows the configuration only,
/// nothing of the store or the keys.
pub struct OAuthState {
    pub signup: crate::signup::Config,
    pub oidc: Option<Arc<crate::oidc::Oidc>>,
    /// For the providers of accounts. None without a public address.
    pub account_oidc: Option<crate::oidc::AccountProviders>,
    pub store: Arc<dyn Store>,
    pub keyring: KeyRing,
    pub token_keys: TokenKeys,
    pub clock: Arc<dyn Clock>,
    pub hosts: HostsConfig,
    pub limits: LimitsConfig,
    /// Plain HTTP in `dev` mode (no TLS until Task 14): cookies then drop
    /// `__Host-` and `Secure` (spec §7.3).
    pub dev_http: bool,
    /// The unrecognised scopes already logged in this process (D-0124).
    /// One state serves the whole process; start with
    /// `ScopeLog::default()`.
    pub scope_log: ScopeLog,
    /// The rate limits' buckets (spec §8.3, D-0128). One state serves the
    /// whole process; start with `Limiter::default()`.
    pub limiter: Limiter,
}

impl OAuthState {
    /// The address whose host the providers know.
    pub(crate) fn callback_host(&self) -> Option<&url::Url> {
        let accounts = self.account_oidc.as_ref().map(|a| a.oauth_url());
        self.oidc.as_ref().map(|o| &o.callback).or(accounts)
    }
    /// The access tokens' `iss`: `https://` and the first OAuth host (spec
    /// §7.6). `https://` also in `dev` mode: the issuer names the server, not
    /// the transport of one request, so a token's `iss` does not change when
    /// TLS is switched on. `None` when no OAuth host is configured.
    pub fn issuer(&self) -> Option<String> {
        self.hosts
            .oauth
            .first()
            .map(|host| format!("https://{host}"))
    }

    /// The accounts' `base_uri` in `/oauth/userinfo`: `https://` and the
    /// first REST host (spec §7.4, D-0126). `https://` also in `dev` mode,
    /// since the SDKs build their URLs that way. `None` when no REST host is
    /// configured.
    pub fn rest_base_uri(&self) -> Option<String> {
        self.hosts
            .rest
            .first()
            .map(|host| format!("https://{host}"))
    }
}

impl fmt::Debug for OAuthState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthState")
            .field("hosts", &self.hosts)
            .field("limits", &self.limits)
            .field("dev_http", &self.dev_http)
            .finish_non_exhaustive()
    }
}
