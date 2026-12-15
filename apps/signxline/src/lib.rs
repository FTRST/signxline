//! The signxline server: configuration, start-up checks, the HTTP server,
//! the job workers and the admin commands.

pub mod bootstrap;
pub mod cli;
pub mod config;

pub use bootstrap::{App, Boot, BootError, bootstrap};
pub use config::{Config, load_config};

/// Which parts `serve` runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum ServeRole {
    Api,
    Worker,
    All,
}
