//! The command line.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use signxline_core::{AccountId, IntegrationKeyId, MasterKey, UserId};
use signxline_store::Role;
use uuid::Uuid;

use crate::App;
use crate::ServeRole;
use crate::admin;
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
    /// Manages integration keys (OAuth clients), their secrets and RSA keys.
    IntegrationKey {
        #[command(subcommand)]
        command: IntegrationKeyCommand,
    },
    /// Records users' consent to integration keys.
    Consent {
        #[command(subcommand)]
        command: ConsentCommand,
    },
    /// Tools for local development and testing.
    Dev {
        #[command(subcommand)]
        command: DevCommand,
    },
    /// Prints the version.
    Version,
}

#[derive(Subcommand, Debug)]
pub enum DevCommand {
    /// Writes a throwaway CA and a TLS certificate signed by it, for local
    /// testing only: ca.crt, ca.key, tls.crt and tls.key. Needs no
    /// configuration.
    Certs {
        /// A host name or IP address the certificate is for. Repeat for
        /// more. Default: localhost and 127.0.0.1.
        #[arg(long = "name")]
        name: Vec<String>,
        /// The folder to write the files into; created when missing.
        #[arg(long)]
        out: PathBuf,
        /// Replaces files that exist already.
        #[arg(long)]
        force: bool,
    },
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
    /// Turns a user's second factor (TOTP) on or off.
    Totp {
        #[command(subcommand)]
        command: TotpCommand,
    },
}

#[derive(Subcommand, Debug)]
pub enum TotpCommand {
    /// Enrols a new TOTP secret, prints its otpauth:// URI once and ends the
    /// user's login sessions.
    Enable {
        #[arg(long)]
        user: UserId,
    },
    /// Removes the user's TOTP secret and ends the user's login sessions.
    Disable {
        #[arg(long)]
        user: UserId,
    },
}

#[derive(Subcommand, Debug)]
pub enum IntegrationKeyCommand {
    /// Creates an integration key of an account; prints its ID (the
    /// client_id).
    Create {
        #[arg(long)]
        account: AccountId,
        #[arg(long)]
        name: String,
        /// A redirect URI: https, or http on localhost, 127.0.0.1 or [::1];
        /// no fragment. Repeat for more.
        #[arg(long)]
        redirect_uri: Vec<String>,
        /// signature, impersonation or extended. Repeat for more. Without
        /// it the key allows signature and impersonation.
        #[arg(long)]
        scope: Vec<String>,
    },
    /// Manages the key's client secrets.
    Secret {
        #[command(subcommand)]
        command: SecretCommand,
    },
    /// Manages the key's RSA public keys for the JWT grant.
    Rsa {
        #[command(subcommand)]
        command: RsaCommand,
    },
}

#[derive(Subcommand, Debug)]
pub enum SecretCommand {
    /// Makes a new client secret; prints its ID and the secret, once.
    Add {
        #[arg(long)]
        key: IntegrationKeyId,
    },
    /// Removes a client secret.
    Remove {
        #[arg(long)]
        key: IntegrationKeyId,
        #[arg(long)]
        secret: Uuid,
    },
}

#[derive(Subcommand, Debug)]
pub enum RsaCommand {
    /// Adds an RSA public key from a PEM file; prints its kid.
    Add {
        #[arg(long)]
        key: IntegrationKeyId,
        /// A PEM file with the public key only ("BEGIN PUBLIC KEY" or
        /// "BEGIN RSA PUBLIC KEY"), 2048 to 8192 bits.
        #[arg(long)]
        pem: PathBuf,
    },
    /// Removes an RSA public key.
    Remove {
        #[arg(long)]
        key: IntegrationKeyId,
        #[arg(long)]
        kid: Uuid,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConsentCommand {
    /// Adds scopes to a user's consent for an integration key; it never
    /// removes any.
    Grant {
        #[arg(long)]
        user: UserId,
        #[arg(long)]
        key: IntegrationKeyId,
        /// One or more scopes the key allows.
        #[arg(long, required = true, num_args = 1..)]
        scope: Vec<String>,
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
        // Needs no configuration, store or master key.
        Command::Dev {
            command:
                DevCommand::Certs {
                    ref name,
                    ref out,
                    force,
                },
        } => {
            let files =
                crate::devcerts::write_dev_certs(out, name, force).map_err(Failure::other)?;
            print!("{}", crate::devcerts::instructions(&files, name));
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
                // A start-up refusal (exit 2); `serve` checks it again. The
                // `api` ranges for every role: the worker's jobs read them.
                crate::config::check_api(&app.config.api).map_err(Failure::startup)?;
                if role != ServeRole::Worker {
                    crate::config::check_serve_config(&app.config).map_err(Failure::startup)?;
                    if let Some(tls) = &app.config.server.tls {
                        crate::tls::server_config(tls).map_err(Failure::startup)?;
                    }
                }
                crate::telemetry::init_tracing(&app.config.log);
                let mut handlers: std::collections::HashMap<
                    &'static str,
                    std::sync::Arc<dyn crate::worker::JobHandler>,
                > = std::collections::HashMap::new();
                handlers.insert(
                    crate::worker::CLEANUP_KIND,
                    std::sync::Arc::new(crate::worker::CleanupHandler),
                );
                handlers.insert(
                    crate::worker::PURGE_KIND,
                    std::sync::Arc::new(crate::worker::PurgeHandler),
                );
                handlers.insert(
                    crate::worker::SWEEP_KIND,
                    std::sync::Arc::new(crate::worker::SweepHandler),
                );
                crate::server::serve(
                    std::sync::Arc::new(app),
                    role,
                    handlers,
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
            Command::User {
                command: UserCommand::Totp { command },
            } => match command {
                TotpCommand::Enable { user } => {
                    let uri = crate::admin::enable_totp(&app, user)
                        .await
                        .map_err(Failure::other)?;
                    println!("{}", uri.expose());
                    Ok(())
                }
                TotpCommand::Disable { user } => crate::admin::disable_totp(&app, user)
                    .await
                    .map_err(Failure::other),
            },
            Command::IntegrationKey { command } => integration_key(&app, command).await,
            Command::Consent {
                command: ConsentCommand::Grant { user, key, scope },
            } => crate::admin::grant_consent(&app, user, key, &scope)
                .await
                .map_err(Failure::other),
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
            | Command::Dev { .. }
            | Command::Keys {
                command: KeysCommand::GenerateMaster,
            } => Ok(()),
        }
    })
}

/// Runs an `integration-key` command.
async fn integration_key(app: &App, command: IntegrationKeyCommand) -> Result<(), Failure> {
    match command {
        IntegrationKeyCommand::Create {
            account,
            name,
            redirect_uri,
            scope,
        } => {
            let id = admin::create_integration_key(app, account, &name, &redirect_uri, &scope)
                .await
                .map_err(Failure::other)?;
            println!("{id}");
        }
        IntegrationKeyCommand::Secret {
            command: SecretCommand::Add { key },
        } => {
            let (id, secret) = admin::add_client_secret(app, key)
                .await
                .map_err(Failure::other)?;
            println!("secret_id: {id}");
            println!("secret: {}", secret.expose());
        }
        IntegrationKeyCommand::Secret {
            command: SecretCommand::Remove { key, secret },
        } => admin::remove_client_secret(app, key, secret)
            .await
            .map_err(Failure::other)?,
        IntegrationKeyCommand::Rsa {
            command: RsaCommand::Add { key, pem },
        } => {
            let text = std::fs::read_to_string(&pem)
                .map_err(|e| Failure::other(format!("cannot read {}: {e}", pem.display())))?;
            let kid = admin::add_rsa_key(app, key, &text)
                .await
                .map_err(Failure::other)?;
            println!("{kid}");
        }
        IntegrationKeyCommand::Rsa {
            command: RsaCommand::Remove { key, kid },
        } => admin::remove_rsa_key(app, key, kid)
            .await
            .map_err(Failure::other)?,
    }
    Ok(())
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
