//! The REST API of signxline (Plan 1.3): the operations of
//! `api/esignature.yaml` under `/restapi/v2.1/accounts/{accountId}`, behind
//! the REST host check (D-0132), the bearer check and account guard of
//! Plan 1.2 and the `signature` scope (D-0131). This crate holds the error
//! model (spec §7), the route table and router, the [`Caller`] extractor,
//! the `api` configuration (spec §9.3), the JSON body parser, the
//! preparation hook (spec §8.4), the ignored and refused fields (spec
//! §8.8), document intake, the operations on envelopes, their recipients,
//! documents, custom fields and audit events (spec §8.2, §8.3, §8.6), and
//! the account's consumer disclosure (spec §8.7), and its Connect
//! configurations and HMAC keys (Plan 1.7). It depends on `signxline-core`,
//! `signxline-store`, `signxline-oauth`, `signxline-connect` and
//! `signxline-convert`, never on `apps/signxline` or `signxline-pdf`.

pub mod account;
pub mod audit;
pub mod config;
pub mod connect;
pub mod custom_fields;
pub mod disclosure;
pub mod documents;
pub mod envelopes;
pub mod error;
pub mod fields;
pub mod folders;
pub mod guard;
pub mod host;
pub mod intake;
pub mod jobs;
pub mod json;
pub mod list;
pub mod model;
pub mod prepare;
pub mod recipients;
pub mod routes;
pub mod state;
mod write;

pub use config::ApiConfig;
pub use error::{ALL_CODES, ApiError};
pub use fields::IgnoredFieldLog;
pub use guard::{Caller, CallerRejection};
pub use json::{ApiJson, de_str_or_bool, de_str_or_num};
pub use prepare::{HeaderCheck, PageSize, Prepared, PreparedInput, Preparer};
pub use routes::{Operation, ROUTES, router};
pub use state::ApiState;
