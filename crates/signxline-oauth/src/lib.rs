//! OAuth for signxline (Plan 1.2): password hashing, the clock, random
//! values, integration keys' RSA public keys, the token signing keys and
//! access tokens, the bearer check with its account guard, and the axum
//! router for the OAuth addresses with its host routing, errors, the JWT
//! bearer grant with its scope checks, `/oauth/userinfo`, and the
//! authorization endpoint with its pending requests, login cookies, CSRF
//! tokens, password login, TOTP step, consent, authorization codes and
//! pages, and the token endpoint's client authentication with the
//! authorization code and refresh grants, logout, the clean-up of expired
//! rows, and the rate limits. It depends on `signxline-core` and `signxline-store`, never
//! on `apps/signxline` or `signxline-pdf`.

pub mod activate;
mod authorize;
pub mod bearer;
pub mod cleanup;
mod client_auth;
pub mod clock;
mod code;
pub mod code_grant;
mod consent;
pub mod console;
mod csrf;
pub mod error;
pub mod host;
pub mod jwt_grant;
pub mod limits;
mod login;
mod logout;
pub mod oidc;
mod pages;
pub mod password;
pub mod random;
mod reach;
pub mod redirect;
pub mod refresh_grant;
mod revoke;
pub mod routes;
pub mod rsa;
pub mod scopes;
mod session;
pub mod signing;
pub mod signup;
pub mod state;
pub mod token;
mod totp_step;
mod userinfo;

pub use bearer::{AccountGuard, AuthError, Principal};
pub use clock::{Clock, FixedClock, SystemClock};
pub use error::OAuthError;
pub use limits::{Limiter, RetryAfter};
pub use login::{MAX_EMAIL_LEN, MAX_PASSWORD_LEN};
pub use password::PasswordError;
pub use routes::router;
pub use rsa::{RsaKeyError, parse_public_pem};
pub use scopes::ScopeLog;
pub use signing::{KeyError, Signer, TokenKeys, VerifyKey};
pub use state::{HostsConfig, LimitsConfig, OAuthState};
pub use token::{AccessClaims, TokenError};
