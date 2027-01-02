//! The command line.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use signxline_core::{AccountId, IntegrationKeyId, MasterKey, SealAuthorityId, SealKeyId, UserId};
use signxline_store::Builtin;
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
    /// Exits with 0 if the server of this configuration, on this machine, is
    /// ready to serve. Needs no database or master key.
    Healthcheck,
    /// Applies pending database migrations.
    Migrate,
    /// Creates or updates accounts, users and memberships from a YAML file.
    Seed { file: PathBuf },
    /// Checks the stored evidence for an envelope.
    Envelope {
        #[command(subcommand)]
        command: EnvelopeCommand,
    },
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
    /// Manages who may open the operator's page of the console.
    Operator {
        #[command(subcommand)]
        command: OperatorCommand,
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
    /// Runs one render request from standard input under resource limits.
    /// Started by the server only; reads no configuration.
    #[command(hide = true)]
    RenderWorker {
        /// The process ID of the parent.
        #[arg(long)]
        parent: u32,
        /// The address-space limit, in MiB.
        #[arg(long)]
        memory_mib: u64,
        /// The soft CPU-time limit, in seconds.
        #[arg(long)]
        cpu_secs: u64,
    },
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
pub enum EnvelopeCommand {
    Verify {
        #[arg(long)]
        id: signxline_core::EnvelopeId,
    },
}

#[derive(Subcommand, Debug)]
pub enum OperatorCommand {
    /// Lets a user see all accounts, limit them and suspend them.
    Add {
        #[arg(long)]
        user: UserId,
    },
    /// Takes that away at once.
    Remove {
        #[arg(long)]
        user: UserId,
    },
    /// Prints each operator: the user's ID, email address and since when.
    List,
}

#[derive(Subcommand, Debug)]
pub enum QuotaCommand {
    Set {
        #[arg(long)]
        account: AccountId,
        #[arg(long)]
        envelopes_per_month: Option<u32>,
        #[arg(long)]
        recipients_per_day: Option<u32>,
        #[arg(long)]
        users: Option<u32>,
        #[arg(long)]
        storage_mib: Option<u32>,
        #[arg(long)]
        api_calls_per_hour: Option<u32>,
        #[arg(long)]
        api_calls_per_30_seconds: Option<u32>,
        #[arg(long)]
        unlimited: Vec<String>,
        #[arg(long)]
        default: Vec<String>,
    },
}
#[derive(Subcommand, Debug)]
pub enum ProviderCommand {
    /// Lets the people of these domains sign in with a provider of their own.
    /// Be sure that the domains are the customer's: whoever runs the provider
    /// can sign in as everybody with such an address. Replaces an older one.
    Set {
        #[arg(long)]
        account: AccountId,
        /// Shown on the button.
        #[arg(long)]
        name: String,
        #[arg(long)]
        issuer: String,
        #[arg(long)]
        client_id: String,
        /// Reads the client secret from standard input. Left out, the one
        /// that is stored for this issuer and client ID stays.
        #[arg(long)]
        client_secret_stdin: bool,
        #[arg(long, default_value = "basic", value_parser = ["basic", "post"])]
        client_auth: String,
        /// Repeat for more. Subdomains don't count.
        #[arg(long, required = true)]
        domain: Vec<String>,
        /// Refuses passwords and the server's provider for these addresses.
        #[arg(long)]
        required: bool,
        #[arg(skip)]
        secret: Option<signxline_core::Secret>,
    },
    /// Prints it without the secret.
    Show {
        #[arg(long)]
        account: AccountId,
    },
    Remove {
        #[arg(long)]
        account: AccountId,
    },
}

#[derive(Subcommand, Debug)]
pub enum AccountCommand {
    /// A login provider for the account's own people.
    LoginProvider {
        #[command(subcommand)]
        command: ProviderCommand,
    },
    Suspend {
        #[arg(long)]
        account: AccountId,
        #[arg(long, value_parser=["sending","all"])]
        level: String,
        #[arg(long)]
        reason: String,
    },
    Resume {
        #[arg(long)]
        account: AccountId,
    },
    Quota {
        #[command(subcommand)]
        command: QuotaCommand,
    },
    Usage {
        #[arg(long)]
        account: Option<AccountId>,
        #[arg(long)]
        month: Option<String>,
        #[arg(long)]
        json: bool,
    },
    Set {
        #[arg(long, alias = "id")]
        account: AccountId,
        #[arg(long)]
        date_format: Option<String>,
        #[arg(long)]
        time_zone: Option<String>,
    },
    Create {
        #[arg(long)]
        name: String,
        #[arg(long)]
        id: Option<AccountId>,
    },
}

#[derive(Subcommand, Debug)]
pub enum IdentityCommand {
    List {
        #[arg(long)]
        user: UserId,
    },
    Link {
        #[arg(long)]
        user: UserId,
        #[arg(long)]
        subject: String,
        /// For the login provider of this account, not the server's.
        #[arg(long)]
        account: Option<AccountId>,
    },
    /// Vouch for the current addresses of the selected users.
    Allow {
        #[arg(long, required_unless_present = "all", conflicts_with = "all")]
        user: Option<UserId>,
        #[arg(long)]
        all: bool,
        #[arg(long, default_value_t = 14, value_parser = clap::value_parser!(u32).range(1..))]
        days: u32,
        /// For the login provider of this account, not the server's.
        #[arg(long)]
        account: Option<AccountId>,
    },
    /// Remove the configured issuer's link, revoke permission and end all login sessions.
    Unlink {
        #[arg(long)]
        user: UserId,
        /// For the login provider of this account, not the server's.
        #[arg(long)]
        account: Option<AccountId>,
    },
}

#[derive(Subcommand, Debug)]
pub enum UserCommand {
    Identity {
        #[command(subcommand)]
        command: IdentityCommand,
    },
    /// Replace an open invitation link and print it for private delivery.
    Activate {
        #[arg(long)]
        user: UserId,
        #[arg(long)]
        account: AccountId,
    },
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
        role: Option<Builtin>,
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
    /// Refuses the key: no new tokens, and what it opened in the console
    /// ends. Access tokens already given out last until they expire. During
    /// an upgrade it counts once every server has been replaced.
    Disable {
        #[arg(long)]
        key: IntegrationKeyId,
    },
    /// Lets a disabled key in again.
    Enable {
        #[arg(long)]
        key: IntegrationKeyId,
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
    /// Prints a new master key in base64, or saves it wrapped without printing it.
    GenerateMaster {
        #[arg(long, value_name = "FILE")]
        wrapped: Option<PathBuf>,
    },
    /// Wraps the configured plain master key in a new file.
    WrapMaster {
        #[arg(long, value_name = "FILE", alias = "wrapped")]
        out: PathBuf,
    },
    /// Replaces the wrapped file after rotation at the KMS.
    RewrapMaster,
    /// Makes a new live key and retires the old one; prints the new key's ID.
    Rotate {
        #[command(subcommand)]
        key: RotateKey,
    },
    /// Lists keys with their state. Prints no secret.
    List {
        #[command(subcommand)]
        key: ListKey,
    },
    /// Prints the certificate (PEM) of the authority that certifies the seal
    /// keys, for those who want to trust it.
    ExportCa {
        /// An earlier authority; without it the one in use.
        #[arg(long)]
        authority: Option<SealAuthorityId>,
    },
    /// Prints the authority's revocation list (PEM), for those who check a
    /// file and can't reach seal.public_url.
    ExportCrl {
        /// An earlier authority; without it the one in use.
        #[arg(long)]
        authority: Option<SealAuthorityId>,
    },
    /// Makes new revocation lists with the present time, after a clock that
    /// was ahead has been corrected. Check this server's clock first.
    ResetCrl,
}

/// The keys `keys list` lists.
#[derive(Subcommand, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListKey {
    /// All keys that signxline made to seal an account's finished files: ID,
    /// serial number of the certificate, dates and state.
    Seal {
        #[arg(long)]
        account: AccountId,
    },
}

/// The keys `keys rotate` rotates.
#[derive(Subcommand, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RotateKey {
    /// The access-token signing key. A retired key still verifies tokens
    /// for 8 hours.
    Token,
    /// The key that seals an account's finished files.
    Seal {
        #[arg(long)]
        account: AccountId,
        /// Revokes the old key as well, after it has leaked. Files sealed
        /// with it then no longer pass a check.
        #[arg(long)]
        revoke: bool,
        /// Revoke this internal key, even after replacement. Safe to repeat.
        #[arg(long, requires = "revoke")]
        key: Option<SealKeyId>,
    },
}

fn parse_role(s: &str) -> Result<Builtin, String> {
    match s {
        "admin" => Ok(Builtin::Admin),
        "sender" => Ok(Builtin::Sender),
        "viewer" => Ok(Builtin::Viewer),
        _ => Err("expected admin, sender or viewer".into()),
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
    // The render worker's child returns its own exit code and reads no
    // configuration, so `run` never sees it.
    if let Command::RenderWorker {
        parent,
        memory_mib,
        cpu_secs,
    } = cli.command
    {
        return crate::render::child::run(crate::render::child::ChildArgs {
            parent,
            memory_mib,
            cpu_secs,
        });
    }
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
            command: KeysCommand::GenerateMaster { wrapped: None },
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
        if let Command::Healthcheck = cli.command {
            return crate::healthcheck::check(&config.server)
                .await
                .map_err(|e| Failure::other(format!("{e:#}")));
        }
        if let Command::Keys { ref command } = cli.command {
            use crate::bootstrap::kms;
            match command {
                KeysCommand::GenerateMaster {
                    wrapped: Some(path),
                } => {
                    return kms::wrap(&config.crypto, MasterKey::generate(), path)
                        .await
                        .map_err(Failure::startup);
                }
                KeysCommand::WrapMaster { out } => {
                    let key = crate::bootstrap::master_key(&config).map_err(Failure::startup)?;
                    return kms::wrap(&config.crypto, key, out)
                        .await
                        .map_err(Failure::startup);
                }
                KeysCommand::RewrapMaster => {
                    return kms::rewrap(&config.crypto).await.map_err(Failure::startup);
                }
                _ => {}
            }
        }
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
                if let signxline_store::SchemaState::Current { version }
                | signxline_store::SchemaState::Ahead { db: version, .. } = state
                {
                    println!("migrate: the database schema is at version {version}");
                }
                Ok(())
            }
            Command::Serve { role } => {
                // A start-up refusal (exit 2); `serve` checks it again. The
                // `api` ranges, `email` and `signing` for every role: the worker's
                // jobs read them. The `render` ranges for every role: the
                // worker role starts render children too.
                crate::config::check_api(&app.config.api).map_err(Failure::startup)?;
                crate::config::check_render(&app.config.render).map_err(Failure::startup)?;
                crate::config::check_connect(&app.config.connect).map_err(Failure::startup)?;
                app.fonts().map_err(Failure::startup)?;
                app.seal().map_err(Failure::startup)?;
                if role == ServeRole::Worker {
                    crate::config::check_mail_config(&app.config).map_err(Failure::startup)?;
                } else {
                    crate::config::check_serve_config(&app.config).map_err(Failure::startup)?;
                    if let Some(tls) = &app.config.server.tls {
                        crate::tls::server_config(tls).map_err(Failure::startup)?;
                    }
                }
                crate::telemetry::init_tracing(&app.config.log);
                if matches!(app.config.sms, Some(signxline_sms::SmsConfig::Log { .. })) {
                    tracing::warn!(
                        "sms.driver log writes numbers, links and codes to files and sends nothing"
                    );
                }
                let handlers = crate::worker::handlers(&app.config.api);
                crate::server::serve(
                    std::sync::Arc::new(app),
                    role,
                    handlers,
                    tokio_util::sync::CancellationToken::new(),
                )
                .await
                .map_err(Failure::other)
            }
            Command::Envelope {
                command: EnvelopeCommand::Verify { id },
            } => {
                signxline_api::complete::verify(&*app.store, &app.blobs, id)
                    .await
                    .map_err(Failure::other)?;
                println!("Verified envelope {id}");
                Ok(())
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
                command:
                    AccountCommand::Suspend {
                        account,
                        level,
                        reason,
                    },
            } => {
                let level = if level == "all" {
                    signxline_store::SuspensionLevel::All
                } else {
                    signxline_store::SuspensionLevel::Sending
                };
                crate::admin::suspension(&app, account, Some((level, reason)))
                    .await
                    .map_err(Failure::other)
            }
            Command::Account {
                command: AccountCommand::LoginProvider { mut command },
            } => {
                if let ProviderCommand::Set {
                    client_secret_stdin: true,
                    secret,
                    ..
                } = &mut command
                {
                    *secret = Some(read_password().map_err(Failure::other)?);
                }
                let output = crate::admin::account_provider(&app, command)
                    .await
                    .map_err(Failure::other)?;
                print!("{output}");
                Ok(())
            }
            Command::Account {
                command: AccountCommand::Resume { account },
            } => crate::admin::suspension(&app, account, None)
                .await
                .map_err(Failure::other),
            Command::Account {
                command:
                    AccountCommand::Quota {
                        command:
                            QuotaCommand::Set {
                                account,
                                unlimited,
                                default,
                                envelopes_per_month,
                                recipients_per_day,
                                users,
                                storage_mib,
                                api_calls_per_hour,
                                api_calls_per_30_seconds,
                            },
                    },
            } => {
                let q = signxline_core::quotas::Quotas {
                    envelopes_per_month,
                    recipients_per_day,
                    users,
                    storage_mib,
                    api_calls_per_hour,
                    api_calls_per_30_seconds,
                };
                let mut changes = std::collections::BTreeMap::new();
                for (field, value) in q.fields() {
                    if value.is_some() {
                        changes.insert(field.to_owned(), Some(value));
                    }
                }
                for (fields, value) in [(unlimited, Some(None)), (default, None)] {
                    for field in fields {
                        let key = field.replace('-', "_");
                        if !q.fields().iter().any(|(name, _)| *name == key)
                            || changes.insert(key, value).is_some()
                        {
                            return Err(Failure::other("Unknown or repeated quota field"));
                        }
                    }
                }
                if changes.is_empty() {
                    return Err(Failure::other("Choose a quota field"));
                }
                crate::admin::set_limits(&app, account, &changes)
                    .await
                    .map_err(Failure::other)
            }
            Command::Account {
                command:
                    AccountCommand::Usage {
                        account,
                        month,
                        json,
                    },
            } => usage(&app, account, month, json).await,
            Command::Account {
                command:
                    AccountCommand::Set {
                        account,
                        date_format,
                        time_zone,
                    },
            } => {
                let mut tx = app.store.begin().await.map_err(Failure::other)?;
                let change = |dates: &mut signxline_store::DateSettings| {
                    if let Some(value) = date_format {
                        dates.date_format = value;
                    }
                    if let Some(value) = time_zone {
                        dates.time_zone = value;
                    }
                };
                let now = time::OffsetDateTime::now_utc();
                signxline_api::account_settings::set_dates(&mut *tx, account, change, now)
                    .await
                    .map_err(Failure::other)?;
                tx.commit().await.map_err(Failure::other)?;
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
                command: UserCommand::Activate { user, account },
            } => {
                use signxline_oauth::{Clock, SystemClock, random};
                let token = random::token();
                let link = crate::worker::activation_link(&app, &token)
                    .ok_or_else(|| Failure::other("No OAuth host"))?;
                let mut tx = app.store.begin().await.map_err(Failure::other)?;
                let lock = tx.change_rights(account).await.map_err(Failure::other)?;
                let at = SystemClock.now();
                if !tx
                    .replace_link(&lock, user, random::hash(token.expose()), at)
                    .await
                    .map_err(Failure::other)?
                {
                    return Err(Failure::other("No open invitation"));
                }
                tx.audit_directory(
                    &lock,
                    &[signxline_store::AccountChange {
                        account_id: account,
                        at,
                        actor: None,
                        client_ip: None,
                        action: "user.activation_link".into(),
                        details: serde_json::json!({"userId":user}),
                    }],
                )
                .await
                .map_err(Failure::other)?;
                tx.commit().await.map_err(Failure::other)?;
                println!("{}", link.expose());
                Ok(())
            }
            Command::User {
                command: UserCommand::Identity { command },
            } => {
                let output = crate::admin::identity(&app, command)
                    .await
                    .map_err(Failure::other)?;
                print!("{output}");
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
            Command::Operator { command } => operator(&app, command).await,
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
            Command::Keys {
                command:
                    KeysCommand::Rotate {
                        key:
                            RotateKey::Seal {
                                account,
                                revoke,
                                key,
                            },
                    },
            } => {
                let out = crate::seal::rotate(&app, account, revoke, key).await;
                print_output(out.map_err(Failure::other)?);
                Ok(())
            }
            Command::Keys {
                command:
                    KeysCommand::List {
                        key: ListKey::Seal { account },
                    },
            } => {
                let out = crate::seal::list(&app, account).await;
                print_output(out.map_err(Failure::other)?);
                Ok(())
            }
            Command::Keys {
                command: KeysCommand::ExportCa { authority },
            } => {
                let pem = crate::seal::export_ca(&app, authority).await;
                print!("{}", pem.map_err(Failure::other)?);
                Ok(())
            }
            Command::Keys {
                command: KeysCommand::ExportCrl { authority },
            } => {
                let pem = crate::seal::export_crl(&app, authority).await;
                print!("{}", pem.map_err(Failure::other)?);
                Ok(())
            }
            Command::Keys {
                command: KeysCommand::ResetCrl,
            } => {
                let out = crate::seal::reset_crl(&app).await;
                println!("{}", out.map_err(Failure::other)?);
                Ok(())
            }
            Command::Version
            | Command::Healthcheck
            | Command::Dev { .. }
            | Command::RenderWorker { .. }
            | Command::Keys {
                command:
                    KeysCommand::GenerateMaster { .. }
                    | KeysCommand::WrapMaster { .. }
                    | KeysCommand::RewrapMaster,
            } => Ok(()),
        }
    })
}

async fn usage(
    app: &App,
    account: Option<AccountId>,
    month: Option<String>,
    json: bool,
) -> Result<(), Failure> {
    let day = if let Some(m) = month {
        let invalid = || Failure::other("Expected YYYY-MM");
        let (y, n) = m.split_once('-').ok_or_else(invalid)?;
        if y.len() != 4 || n.len() != 2 || !y.bytes().chain(n.bytes()).all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        time::Date::from_calendar_date(
            y.parse().map_err(|_| invalid())?,
            time::Month::try_from(n.parse::<u8>().map_err(|_| invalid())?)
                .map_err(|_| invalid())?,
            1,
        )
        .map_err(|_| invalid())?
    } else {
        time::OffsetDateTime::now_utc().date()
    };
    let month = format!("{:04}-{:02}", day.year(), day.month() as u8);
    let mut tx = app.store.begin().await.map_err(Failure::other)?;
    let ids = match account {
        Some(a) => vec![a],
        None => tx.hosted_accounts().await.map_err(Failure::other)?,
    };
    let mut rows = vec![];
    if !json {
        println!("ACCOUNT\tNAME\tMONTH\tENVELOPES\tRECIPIENTS\tUSERS\tBYTES\tSUSPENSION\tLIMITS");
    }
    for a in ids {
        let name = tx
            .get_account(a)
            .await
            .map_err(Failure::other)?
            .ok_or_else(|| Failure::other("Unknown account"))?
            .name;
        let q = app
            .config
            .quotas
            .resolve(&tx.account_limits(a).await.map_err(Failure::other)?);
        let u = tx.usage(a, day).await.map_err(Failure::other)?;
        let suspension = tx
            .suspension(a)
            .await
            .map_err(Failure::other)?
            .map(|s| format!("{:?}", s.level).to_lowercase());
        if json {
            rows.push(serde_json::json!({"account":a,"name":name,"month":month,"envelopes":u.month_envelopes,"recipients":u.month_recipients,"users":u.users,"storage_bytes":u.stored_bytes,"limits":q,"suspension":suspension}));
        } else {
            println!(
                "{a}\t{name:?}\t{month}\t{}\t{}\t{}\t{}\t{}\t{}",
                u.month_envelopes,
                u.month_recipients,
                u.users,
                u.stored_bytes,
                suspension.as_deref().unwrap_or("-"),
                serde_json::json!(q)
            );
        }
    }
    if json {
        println!("{}", serde_json::Value::Array(rows));
    }
    Ok(())
}
fn print_output(out: crate::seal::Output) {
    for note in out.notes {
        eprintln!("{note}");
    }
    if !out.result.is_empty() {
        println!("{}", out.result);
    }
}

/// Runs an `operator` command.
async fn operator(app: &App, command: OperatorCommand) -> Result<(), Failure> {
    let (user, on) = match command {
        OperatorCommand::Add { user } => (user, true),
        OperatorCommand::Remove { user } => (user, false),
        OperatorCommand::List => {
            let mut tx = app.store.begin().await.map_err(Failure::other)?;
            for (id, since) in tx.operators().await.map_err(Failure::other)? {
                let user = tx.get_user(id).await.map_err(Failure::other)?;
                let email = user.map(|u| u.email).unwrap_or_default();
                println!("{id}\t{email:?}\t{}", since.date());
            }
            return Ok(());
        }
    };
    admin::set_operator(app, user, on)
        .await
        .map_err(Failure::other)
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
        IntegrationKeyCommand::Disable { key } => admin::set_key_disabled(app, key, true)
            .await
            .map_err(Failure::other)?,
        IntegrationKeyCommand::Enable { key } => admin::set_key_disabled(app, key, false)
            .await
            .map_err(Failure::other)?,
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
        .map_err(|e| format!("cannot read standard input: {e}"))?;
    let password = line.trim_end_matches(['\n', '\r']);
    if password.is_empty() {
        return Err("standard input is empty".into());
    }
    Ok(signxline_core::Secret(password.to_owned()))
}
