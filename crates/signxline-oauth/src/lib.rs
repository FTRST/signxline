//! OAuth for signxline (Plan 1.2): password hashing, the clock, random
//! values, integration keys' RSA public keys, the token signing keys and
//! access tokens, and the axum router for the OAuth addresses with its
//! host routing and errors. It depends on
//! `signxline-core` and `signxline-store`, never on `apps/signxline` or
//! `signxline-pdf`.

pub mod clock;
pub mod error;
pub mod host;
pub mod password;
pub mod random;
pub mod routes;
pub mod rsa;
pub mod signing;
pub mod state;
pub mod token;

pub use clock::{Clock, FixedClock, SystemClock};
pub use error::OAuthError;
pub use password::PasswordError;
pub use routes::router;
pub use rsa::{RsaKeyError, parse_public_pem};
pub use signing::{KeyError, Signer, TokenKeys, VerifyKey};
pub use state::{HostsConfig, LimitsConfig, OAuthState};
pub use token::{AccessClaims, TokenError};
