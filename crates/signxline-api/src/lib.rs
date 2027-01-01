//! The REST API of signxline (Plan 1.3): the operations of
//! `api/esignature.yaml` under `/restapi/v2.1/accounts/{accountId}`, behind
//! the REST host check (D-0132), the bearer check and account guard of
//! Plan 1.2 and the `signature` scope (D-0131). This crate holds the error
//! model (spec §7), the route table and router, the [`Caller`] extractor,
//! the `api` configuration (spec §9.3), the JSON body parser, field names
//! in any case (D-0180), the preparation hook (spec §8.4), the ignored and
//! refused fields (spec §8.8), document intake, the operations on
//! envelopes, their recipients, documents, custom fields and audit events
//! (spec §8.2, §8.3, §8.6), the account's consumer disclosure (spec §8.7),
//! its Connect configurations and HMAC keys (Plan 1.7), and the pages and
//! page images of a document with their cache (Plan 1.4b spec §8). It
//! depends on `signxline-core`, `signxline-store`, `signxline-oauth`,
//! `signxline-connect` and `signxline-convert`, never on `apps/signxline`
//! or `signxline-pdf` (its tests use `signxline-pdf` and `png` for an
//! in-process renderer, as dev-dependencies only).

mod access;
pub mod account;
pub mod account_fields;
pub mod account_settings;
pub mod audit;
mod authorizations;
mod brands;
mod bulk;
pub mod complete;
pub mod config;
pub mod connect;
mod console;
mod groups;
mod invitations;
mod limits;
mod phone;
mod profiles;
mod signing_groups;
mod users;
pub use console::console_router;
pub use console::{TicketInput, VisitKind, issue_visit};
#[rustfmt::skip] // generated
pub mod contract_names;
pub mod custom_fields;
pub mod disclosure;
pub mod documents;
pub mod download;
pub mod entry;
pub mod envelopes;
pub mod error;
pub mod fields;
pub mod folders;
pub mod from_templates;
pub mod guard;
pub mod host;
pub mod hosted;
pub mod hosting;
pub mod html_definition;
pub mod html_intake;
pub mod intake;
pub mod jobs;
pub mod json;
pub mod list;
pub mod mails;
pub mod model;
pub mod names;
pub mod notices;
pub mod pages;
pub mod password_rules;
pub mod prepare;
pub mod recipients;
pub mod render;
pub mod responsive;
pub mod routes;
mod same;
mod signed_tabs;
pub mod state;
pub mod tabs;
pub mod templates;
pub mod timers;
pub mod views;
pub mod write;

pub use config::{ApiConfig, ConsoleConfig};
pub use error::{ALL_CODES, ApiError};
pub use fields::IgnoredFieldLog;
pub use guard::{Caller, CallerRejection};
pub use json::{ApiJson, de_str_or_bool, de_str_or_num};
pub use names::{ContractType, RequestBody, Shape};
pub use prepare::{HeaderCheck, PageSize, Prepared, PreparedInput, Preparer};
pub use routes::{Operation, ROUTES, router};
pub use state::{ApiState, BuildId};
pub mod visibility;
pub mod workflow;
