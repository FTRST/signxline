//! OAuth for signxline (Plan 1.2): password hashing, the clock, random
//! values, integration keys' RSA public keys, the token signing keys and
//! access tokens, the bearer check with its account guard, and the axum
//! router for the OAuth addresses with its host routing, errors, the JWT
//! bearer grant with its scope checks, and `/oauth/userinfo`. It depends on
//! `signxline-core` and `signxline-store`, never on `apps/signxline` or
//! `signxline-pdf`.

pub mod bearer;
pub mod clock;
pub mod error;
pub mod host;
pub mod jwt_grant;
pub mod password;
pub mod random;
pub mod routes;
pub mod rsa;
pub mod scopes;
pub mod signing;
pub mod state;
pub mod token;
mod userinfo;

pub use bearer::{AccountGuard, AuthError, Principal};
pub use clock::{Clock, FixedClock, SystemClock};
pub use error::OAuthError;
pub use password::PasswordError;
pub use routes::router;
pub use rsa::{RsaKeyError, parse_public_pem};
pub use scopes::ScopeLog;
pub use signing::{KeyError, Signer, TokenKeys, VerifyKey};
pub use state::{HostsConfig, LimitsConfig, OAuthState};
pub use token::{AccessClaims, TokenError};
