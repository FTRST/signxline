//! Pure domain types and crypto for signxline. This crate does no I/O.

pub mod access_code;
pub mod audit;
pub mod completion;
pub mod conditions;
pub mod connect;
pub mod crypto;
pub mod email;
pub mod envelope;
pub mod fields;
pub mod from_template;
pub mod geometry;
pub mod ids;
pub mod layout;
pub mod logo;
pub mod look;
pub mod mail;
pub mod oauth;
pub mod page_image;
pub mod password_rules;
pub mod quotas;
pub mod rights;
pub mod secret;
pub mod tabs;
pub mod totp;

pub use crypto::{CryptoError, KeyRing, MasterKey, SealedSecret, SecretPurpose, WrappedKey};
pub use ids::{
    AccountId, BlobId, EnvelopeId, IntegrationKeyId, JobId, PageId, RecipientIdGuid,
    SealAuthorityId, SealKeyId, TabId, UserId,
};
pub use secret::Secret;
pub mod visibility;
pub mod workflow;
