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
    /// Makes a new live key and retires the old one; prints the new `kid`.
    Rotate {
        #[arg(value_enum)]
        key: RotateKey,
    },
}

/// The keys `keys rotate` rotates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum RotateKey {
    /// The access-token signing key. A retired key still verifies tokens
    /// for 8 hours.
    Token,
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
            Command::Seed { file } => {
                let text = std::fs::read_to_string(&file)
                    .map_err(|e| Failure::other(format!("cannot read {}: {e}", file.display())))?;
                let seed = crate::seed::parse_seed(&text).map_err(Failure::other)?;
                let report = crate::seed::apply_seed(&app, &seed)
                    .await
                    .map_err(Failure::other)?;
                println!("{report}");
                Ok(())
            }
            Command::Account {
                command: AccountCommand::Create { name, id },
            } => {
                let id = crate::admin::create_account(&app, &name, id)
                    .await
                    .map_err(Failure::other)?;
                println!("{id}");
                Ok(())
            }
            Command::User {
                command:
                    UserCommand::Create {
                        email,
                        name,
                        password_stdin,
                        account,
                        role,
                    },
            } => {
                let password = if password_stdin {
                    Some(read_password().map_err(Failure::other)?)
                } else {
                    None
                };
                let id = crate::admin::create_user_with_password(
                    &app,
                    &email,
                    &name,
                    password,
                    account.zip(role),
                )
                .await
                .map_err(Failure::other)?;
                println!("{id}");
                Ok(())
            }
            Command::Keys {
                command:
                    KeysCommand::Rotate {
                        key: RotateKey::Token,
                    },
            } => {
                let kid = signxline_oauth::TokenKeys::rotate(
                    &*app.store,
                    &app.keys,
                    &signxline_oauth::SystemClock,
                )
                .await
                .map_err(Failure::other)?;
                println!("{kid}");
                Ok(())
            }
            Command::Version
            | Command::Keys {
                command: KeysCommand::GenerateMaster,
            } => Ok(()),
        }
    })
}

/// The first line of standard input, without its line ending.
fn read_password() -> Result<signxline_core::Secret, String> {
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| format!("cannot read the password from standard input: {e}"))?;
    let password = line.trim_end_matches(['\n', '\r']);
    if password.is_empty() {
        return Err("the password on standard input is empty".into());
    }
    Ok(signxline_core::Secret(password.to_owned()))
}
