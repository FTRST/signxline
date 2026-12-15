//! The command line.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use signxline_core::{AccountId, MasterKey};
use signxline_store::Role;

use crate::ServeRole;
use crate::bootstrap::{Boot, bootstrap};
use crate::config::load_config;

#[derive(Parser, Debug)]
#[command(name = "signxline", about = "A DocuSign-compatible e-signature server")]
pub struct Cli {
    /// The YAML configuration file.
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Runs the API server and/or the job workers.
    Serve {
        #[arg(long, value_enum, default_value_t = ServeRole::All)]
        role: ServeRole,
    },
    /// Applies pending database migrations.
    Migrate,
    /// Creates or updates accounts, users and memberships from a YAML file.
    Seed { file: PathBuf },
    /// Manages accounts.
    Account {
        #[command(subcommand)]
        command: AccountCommand,
    },
    /// Manages users.
    User {
        #[command(subcommand)]
        command: UserCommand,
    },
    /// Manages keys.
    Keys {
        #[command(subcommand)]
        command: KeysCommand,
    },
    /// Prints the version.
    Version,
}

#[derive(Subcommand, Debug)]
pub enum AccountCommand {
    Create {
        #[arg(long)]
        name: String,
        #[arg(long)]
        id: Option<AccountId>,
    },
}

#[derive(Subcommand, Debug)]
pub enum UserCommand {
    Create {
        #[arg(long)]
        email: String,
        #[arg(long)]
        name: String,
        /// Reads the password from standard input.
        #[arg(long)]
        password_stdin: bool,
        #[arg(long, requires = "role")]
        account: Option<AccountId>,
        #[arg(long, value_parser = parse_role, requires = "account")]
        role: Option<Role>,
    },
}

#[derive(Subcommand, Debug)]
pub enum KeysCommand {
    /// Prints a new master key in base64.
    GenerateMaster,
}

fn parse_role(s: &str) -> Result<Role, String> {
    match s {
        "admin" => Ok(Role::Admin),
        "sender" => Ok(Role::Sender),
        _ => Err("expected admin or sender".into()),
    }
}

/// A failure, with the exit code it gives: 2 for configuration and
/// start-up refusals, 1 for everything else.
pub struct Failure {
    pub code: u8,
    pub message: String,
}

impl Failure {
    fn startup(e: impl std::fmt::Display) -> Failure {
        Failure {
            code: 2,
            message: e.to_string(),
        }
    }

    fn other(e: impl std::fmt::Display) -> Failure {
        Failure {
            code: 1,
            message: e.to_string(),
        }
    }
}

pub fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(f) => {
            eprintln!("signxline: {}", f.message);
            ExitCode::from(f.code)
        }
    }
}

fn run(cli: Cli) -> Result<(), Failure> {
    match cli.command {
        Command::Version => {
            println!("signxline {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Command::Keys {
            command: KeysCommand::GenerateMaster,
        } => {
            println!("{}", MasterKey::generate().to_base64());
            return Ok(());
        }
        _ => {}
    }
    let config = load_config(cli.config.as_deref()).map_err(Failure::startup)?;
    let runtime = tokio::runtime::Runtime::new().map_err(Failure::other)?;
    runtime.block_on(async move {
        let boot = match cli.command {
            Command::Migrate => Boot::Migrate,
            _ => Boot::Use,
        };
        let app = bootstrap(config, boot).await.map_err(Failure::startup)?;
        match cli.command {
            Command::Migrate => {
                let state = app
                    .store
                    .check_schema(app.store.migrations())
                    .await
                    .map_err(Failure::other)?;
                if let signxline_store::SchemaState::Current { version } = state {
                    println!("migrate: the database schema is at version {version}");
                }
                Ok(())
            }
            Command::Serve { role } => {
                crate::telemetry::init_tracing(&app.config.log);
                crate::server::serve(
                    std::sync::Arc::new(app),
                    role,
                    std::collections::HashMap::new(),
                    tokio_util::sync::CancellationToken::new(),
                )
                .await
                .map_err(Failure::other)
            }
            _ => Err(Failure::other("this command is not available yet")),
        }
    })
}
