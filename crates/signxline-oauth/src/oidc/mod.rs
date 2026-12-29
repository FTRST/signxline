//! Operator-supplied OpenID Connect settings and provider client.
mod client;
mod config;
mod id_token;
mod jwks;
#[cfg(any(test, all(feature = "oidc-testing", debug_assertions)))]
pub mod testing;
#[cfg(test)]
mod tests;
pub use client::{Ask, Client, Metadata, OidcError, Tokens};
pub use config::{ClientAuth, Oidc, OidcConfig, OidcConfigError};
pub use id_token::{Claims, Expect};
