//! The render worker (Plan 1.4b spec §10): every byte of a document is
//! parsed in a child process, `signxline render-worker`, under CPU-time,
//! memory and wall-clock limits.
//!
//! - [`protocol`]: the frames on the child's stdin and stdout, their caps,
//!   and the check of the replies against the calls.
//! - [`child`]: the child's guards, limits and loop.
//! - [`convert`]: the conversions and the call runner the child and the
//!   in-process test renderer share.
//! - [`html`]: reading and laying out an HTML source in the child.
//! - [`pool`]: the parent's `RenderPool`, its slots, limits and outcomes.
//! - [`config`]: the `render` section of the configuration.

pub mod child;
pub mod config;
pub mod convert;
mod finished;
pub mod html;
pub mod pool;
pub mod protocol;
