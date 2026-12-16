//! OAuth for signxline (Plan 1.2): password hashing, the clock, random
//! values, integration keys' RSA public keys, the token signing keys and
//! access tokens. It depends on
//! `signxline-core` and `signxline-store`, never on `apps/signxline` or
//! `signxline-pdf`.

pub mod clock;
pub mod password;
pub mod random;
pub mod rsa;
pub mod signing;
pub mod token;

pub use clock::{Clock, FixedClock, SystemClock};
pub use password::PasswordError;
pub use rsa::{RsaKeyError, parse_public_pem};
pub use signing::{KeyError, Signer, TokenKeys, VerifyKey};
pub use token::{AccessClaims, TokenError};
