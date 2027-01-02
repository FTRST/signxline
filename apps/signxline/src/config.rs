//! Configuration: defaults, then the YAML file, then `SIGNXLINE_*`
//! environment variables (`SIGNXLINE_STORE__URL` sets `store.url`).

use std::collections::HashSet;
use std::net::{Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};

use figment::Figment;
use figment::providers::{Env, Format, Serialized, Yaml};
use serde::{Deserialize, Serialize};
use signxline_core::Secret;
use signxline_fonts::Fonts;
use signxline_store::BlobConfig;

pub use crate::render::config::RenderConfig;
pub use crate::seal::SealConfig;
pub use signxline_api::{ApiConfig, ConsoleConfig};
pub use signxline_connect::ConnectConfig;
pub use signxline_convert::ConvertConfig;
pub use signxline_mail::EmailConfig;
pub use signxline_oauth::{HostsConfig, LimitsConfig};
pub use signxline_signing::SigningConfig;

/// The whole configuration. Its `Debug` output never shows a secret.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub server: ServerConfig,
    pub store: StoreConfig,
    pub blobs: BlobConfig,
    pub crypto: CryptoConfig,
    pub log: LogConfig,
    /// Needed by `serve` with role `api` or `all` only
    /// ([`check_serve_config`]); other commands start without it.
    #[serde(default)]
    pub hosts: HostsConfig,
    #[serde(default)]
    pub limits: LimitsConfig,
    #[serde(default)]
    pub abuse_url: Option<url::Url>,
    #[serde(default)]
    pub quotas: signxline_core::quotas::Quotas,
    /// The REST API's limits (Plan 1.3 spec §9.3). [`check_api`] checks
    /// their ranges. `serve` runs it for every role, the worker included
    /// (its jobs read `api`): once at the CLI's start-up, before tracing
    /// starts, and again in `server::run`; [`check_serve_config`], which
    /// role `api` or `all` runs as well, calls it too.
    #[serde(default)]
    pub api: ApiConfig,
    /// The render worker's slots and limits (Plan 1.4b spec §10.4).
    /// [`check_render`] checks their ranges; `serve` runs it for every
    /// role, as the worker role starts children too: once at the CLI's
    /// start-up and again in `server::run`.
    /// The page where senders work.
    #[serde(default)]
    pub console: ConsoleConfig,
    #[serde(default)]
    pub render: RenderConfig,
    /// How webhook messages are delivered (Plan 1.7 spec §9).
    /// [`check_connect`] checks its ranges wherever [`check_api`] runs.
    #[serde(default)]
    pub connect: ConnectConfig,
    /// The sidecar that converts documents to PDF (Plan 1.7 spec §8).
    #[serde(default)]
    pub convert: ConvertConfig,
    /// How mails are sent (Plan 1.5 spec §7.4); read it with
    /// [`email_config`], which knows what holds without the section.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<EmailConfig>,
    #[serde(default)]
    pub sms: Option<signxline_sms::SmsConfig>,
    /// Where the signing pages are, and how long a way in lasts (Plan 1.5 spec
    /// §5). `serve` needs it ([`signing_config`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing: Option<SigningConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oidc: Option<signxline_oauth::oidc::OidcConfig>,
    #[serde(default)]
    pub signup: signxline_oauth::signup::Config,
    /// Public origin for invitation links.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_url: Option<url::Url>,
    /// The files made of a signed envelope (Plan 1.6 spec §5).
    /// [`App::fonts`](crate::App::fonts) reads it.
    #[serde(default)]
    pub completion: CompletionConfig,
    #[serde(default)]
    pub seal: SealConfig,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    pub listen: SocketAddr,
    pub metrics_listen: SocketAddr,
    pub mode: Mode,
    /// TLS on `listen` (spec §8.1). Needed in `prod` mode; without it,
    /// `dev` mode serves plain HTTP on a loopback address only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls: Option<TlsConfig>,
    /// The most TLS connections served at once, handshakes included.
    /// Further clients wait in the listen queue until one ends. Keep it well
    /// below the process's open-file limit (`ulimit -n`). Used on the TLS
    /// listener only; `serve` refuses 0.
    #[serde(default = "default_max_connections")]
    pub max_connections: u32,
    /// Seconds a TLS connection may stay open with no request in flight
    /// before it is closed, for HTTP/2 and HTTP/1 alike. Used on the TLS
    /// listener only; `serve` refuses 0.
    #[serde(default = "default_idle_timeout_secs")]
    pub idle_timeout_secs: u64,
    /// Seconds the server waits for the next part of a request body while
    /// the request's handler reads it; a body that stalls that long gets
    /// `408 Request Timeout`. A body that keeps arriving, however slowly,
    /// is never cut off by it, nor one that waits while another body on the
    /// same HTTP/2 connection arrives. Used on the TLS listener only; `serve`
    /// refuses 0.
    #[serde(default = "default_request_body_timeout_secs")]
    pub request_body_timeout_secs: u64,
    /// Seconds one request may stay in flight, from when it reaches the
    /// service until its response body is sent in full or dropped: a body
    /// that never quite stalls, a handler that hangs and a client that
    /// stops reading the response all end there, with the connection
    /// closed (on HTTP/2, with the other requests on it). Allow for the
    /// largest request body at the slowest upload rate to be served. Used
    /// on the TLS listener only; `serve` refuses 0.
    #[serde(default = "default_request_timeout_secs")]
    pub request_timeout_secs: u64,
}

fn default_max_connections() -> u32 {
    512
}

fn default_idle_timeout_secs() -> u64 {
    60
}

fn default_request_body_timeout_secs() -> u64 {
    60
}

fn default_request_timeout_secs() -> u64 {
    1800
}

/// The PEM files `serve` reads at start-up: the certificate chain (the
/// server's certificate first) and its private key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TlsConfig {
    pub cert_file: PathBuf,
    pub key_file: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Dev,
    Prod,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreConfig {
    /// Can hold a password (`postgres://user:password@host/db`), which
    /// `Debug` hides.
    pub url: String,
    /// A file with the password for a PostgreSQL `url` that has none, so
    /// that the password is in no configuration file or environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_file: Option<PathBuf>,
}

impl std::fmt::Debug for StoreConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreConfig")
            .field("url", &without_password(&self.url))
            .field("password_file", &self.password_file)
            .finish()
    }
}

/// `url` with the password of its `user:password@` part replaced by `***`.
fn without_password(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    match authority.rsplit_once('@') {
        Some((userinfo, host)) => {
            let user = userinfo.split_once(':').map_or(userinfo, |(u, _)| u);
            format!("{scheme}://{user}:***@{host}{tail}")
        }
        None => url.to_owned(),
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CryptoConfig {
    pub master_key: Option<Secret>,
    pub master_key_file: Option<PathBuf>,
    pub wrapped_master_key_file: Option<PathBuf>,
    pub kms: Option<KmsConfig>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KmsConfig {
    pub vault: Option<VaultConfig>,
    pub aws: Option<AwsConfig>,
    #[cfg(test)]
    #[serde(skip)]
    pub(crate) test_server: Option<axum::Router>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaultConfig {
    pub url: String,
    pub key: String,
    pub mount: Option<String>,
    pub token_file: PathBuf,
    pub ca_file: Option<PathBuf>,
    pub namespace: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AwsConfig {
    pub region: String,
    pub key_id: String,
    pub endpoint: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompletionConfig {
    /// A folder with fonts for characters that the bundled ones lack. `serve`
    /// refuses one with a font file that it can't use.
    pub font_dir: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogConfig {
    pub format: LogFormat,
    pub level: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    Json,
    Pretty,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            server: ServerConfig {
                listen: ([127, 0, 0, 1], 8080).into(),
                metrics_listen: ([127, 0, 0, 1], 9090).into(),
                mode: Mode::Prod,
                tls: None,
                max_connections: default_max_connections(),
                idle_timeout_secs: default_idle_timeout_secs(),
                request_body_timeout_secs: default_request_body_timeout_secs(),
                request_timeout_secs: default_request_timeout_secs(),
            },
            store: StoreConfig {
                url: "sqlite://signxline.db?mode=rwc".to_owned(),
                password_file: None,
            },
            blobs: BlobConfig::Disk {
                path: PathBuf::from("signxline-blobs"),
            },
            crypto: CryptoConfig::default(),
            log: LogConfig {
                format: LogFormat::Json,
                level: "info".to_owned(),
            },
            hosts: HostsConfig::default(),
            limits: LimitsConfig::default(),
            abuse_url: None,
            quotas: Default::default(),
            api: ApiConfig::default(),
            console: ConsoleConfig::default(),
            render: RenderConfig::default(),
            connect: ConnectConfig::default(),
            convert: ConvertConfig::default(),
            email: None,
            sms: None,
            signing: None,
            signup: Default::default(),
            oauth_url: None,
            oidc: None,
            completion: CompletionConfig::default(),
            seal: SealConfig::default(),
        }
    }
}

#[derive(thiserror::Error, Debug)]
pub enum ConfigError {
    #[error("config file {0} does not exist")]
    NoFile(PathBuf),
    #[error("invalid configuration: {0}")]
    Invalid(String),
}

/// Loads the configuration. Only `SIGNXLINE_` variables with a `__` are read,
/// since every setting is nested; others, such as the test suites'
/// `SIGNXLINE_TEST_PG_URL`, are ignored.
pub fn load_config(path: Option<&Path>) -> Result<Config, ConfigError> {
    let mut figment = Figment::from(Serialized::defaults(Config::default()));
    if let Some(path) = path {
        if !path.is_file() {
            return Err(ConfigError::NoFile(path.to_path_buf()));
        }
        figment = figment.merge(Yaml::file_exact(path));
    }
    figment = figment.merge(
        Env::prefixed("SIGNXLINE_")
            .filter(|k| k.as_str().contains("__"))
            .split("__"),
    );
    let mut config: Config = figment
        .extract()
        .map_err(|e| ConfigError::Invalid(e.to_string()))?;
    if config.crypto.master_key.is_some() && config.crypto.master_key_file.is_some() {
        return Err(ConfigError::Invalid(
            "set only one of crypto.master_key and crypto.master_key_file".into(),
        ));
    }
    crate::bootstrap::kms::validate(&config.crypto).map_err(ConfigError::Invalid)?;
    // Host names are kept lower-case; `serve` checks them.
    for host in config
        .hosts
        .oauth
        .iter_mut()
        .chain(config.hosts.rest.iter_mut())
    {
        *host = host.to_ascii_lowercase();
    }
    check_oauth_url(&config)?;
    Ok(config)
}

fn check_oauth_url(config: &Config) -> Result<(), ConfigError> {
    if let Some(url) = &config.oauth_url {
        SigningConfig::new(url.clone())
            .check(config.server.mode == Mode::Dev)
            .map_err(|e| ConfigError::Invalid(e.to_string().replace("signing.url", "oauth_url")))?;
    }
    Ok(())
}

fn check_signup(config: &Config) -> Result<(), ConfigError> {
    if config.signup.enabled {
        for (field, missing) in [
            ("email", config.email.is_none()),
            ("oauth_url", config.oauth_url.is_none()),
            ("signup.quotas", config.signup.quotas.is_none()),
        ] {
            if missing {
                return Err(ConfigError::Invalid(format!(
                    "signup.enabled requires {field}"
                )));
            }
        }
        if config
            .signup
            .terms_url
            .as_ref()
            .is_some_and(|url| !matches!(url.scheme(), "http" | "https"))
        {
            return Err(ConfigError::Invalid(
                "signup.terms_url needs http or https".into(),
            ));
        }
    }
    Ok(())
}

/// What `serve` with role `api` or `all` needs beyond what every command
/// needs (spec §6): both host lists, each name once per list and a bare
/// host name; `server.max_connections`, `server.idle_timeout_secs`,
/// `server.request_body_timeout_secs` and `server.request_timeout_secs`
/// above 0 (checked with or without TLS, though only the TLS listener uses
/// them);
/// the ranges of `api` (`check_api`); `server.tls`, which only `dev`
/// mode on a loopback address may leave out; and what the worker needs too
/// ([`check_mail_config`]). One name may be in both host lists.
pub fn check_serve_config(
    config: &Config,
) -> Result<Option<signxline_oauth::oidc::Oidc>, ConfigError> {
    check_signup(config)?;
    check_hosts("hosts.oauth", &config.hosts.oauth)?;
    check_hosts("hosts.rest", &config.hosts.rest)?;
    check_api(&config.api)?;
    check_connect(&config.connect)?;
    check_convert(&config.convert)?;
    if config.server.max_connections == 0 {
        return Err(ConfigError::Invalid(
            "server.max_connections is 0; it needs at least 1 so that a client can connect".into(),
        ));
    }
    if config.server.idle_timeout_secs == 0 {
        return Err(ConfigError::Invalid(
            "server.idle_timeout_secs is 0; it needs at least 1 so that a connection can \
             carry a request"
                .into(),
        ));
    }
    if config.server.request_body_timeout_secs == 0 {
        return Err(ConfigError::Invalid(
            "server.request_body_timeout_secs is 0; it needs at least 1 so that a request \
             body can arrive"
                .into(),
        ));
    }
    if config.server.request_timeout_secs == 0 {
        return Err(ConfigError::Invalid(
            "server.request_timeout_secs is 0; it needs at least 1 so that a request can \
             be served"
                .into(),
        ));
    }
    if !(1..=3650).contains(&config.console.access_retention_days) {
        return Err(ConfigError::Invalid(format!(
            "console.access_retention_days is {}; it needs 1 to 3650",
            config.console.access_retention_days
        )));
    }
    if let Err(origin) = config.console.origins() {
        return Err(ConfigError::Invalid(format!(
            "console.frame_ancestors has {origin:?}; it takes exact origins, as \
             https://app.example.com"
        )));
    }
    match config.server.mode {
        _ if config.server.tls.is_some() => {}
        Mode::Prod => {
            return Err(ConfigError::Invalid(
                "server.mode is prod and server.tls is not set; set server.tls.cert_file and \
                 server.tls.key_file: plain HTTP is only for server.mode dev on a loopback address"
                    .into(),
            ));
        }
        Mode::Dev if !config.server.listen.ip().is_loopback() => {
            return Err(ConfigError::Invalid(format!(
                "server.listen is {}, but plain HTTP in dev mode needs a loopback address \
                 (such as 127.0.0.1 or [::1]); set server.tls to serve elsewhere",
                config.server.listen
            )));
        }
        Mode::Dev => {}
    }
    check_mail_config(config)?;
    oidc_settings(config)
}

/// What the login providers of accounts need: a public address to come back to.
pub(crate) fn account_providers(
    config: &Config,
) -> Option<signxline_oauth::oidc::AccountProviders> {
    let url = config.oauth_url.clone()?;
    let host = url.host_str()?;
    let known = |h: &String| h.eq_ignore_ascii_case(host);
    if !config.hosts.oauth.iter().any(known) {
        return None;
    }
    Some(signxline_oauth::oidc::AccountProviders::new(
        url,
        config.server.mode == Mode::Dev,
        config.connect.allow_private_targets,
    ))
}

pub(crate) fn oidc_settings(
    config: &Config,
) -> Result<Option<signxline_oauth::oidc::Oidc>, ConfigError> {
    let Some(section) = &config.oidc else {
        return Ok(None);
    };
    let settings = section
        .check(config.server.mode == Mode::Dev, config.oauth_url.as_ref())
        .map_err(|e| ConfigError::Invalid(e.to_string()))?;
    if !settings.callback.host_str().is_some_and(|host| {
        config
            .hosts
            .oauth
            .iter()
            .any(|h| h.eq_ignore_ascii_case(host))
    }) {
        return Err(ConfigError::Invalid(
            "oauth_url must name a host in hosts.oauth when oidc is configured".into(),
        ));
    }
    Ok(Some(settings))
}

/// `email` and `signing`, which every role of `serve` needs: the API opens the
/// links, and the worker writes them into the mails it sends.
pub fn check_mail_config(config: &Config) -> Result<(), ConfigError> {
    check_signup(config)?;
    email_config(config)?;
    sms_config(config)?;
    check_oauth_url(config)?;
    if let Some(url) = &config.abuse_url
        && !match url.scheme() {
            "https" => {
                url.host().is_some() && url.username().is_empty() && url.password().is_none()
            }
            "mailto" => {
                url.host().is_none()
                    && url
                        .path()
                        .split_once('@')
                        .is_some_and(|(user, host)| !user.is_empty() && !host.is_empty())
            }
            _ => false,
        }
    {
        return Err(ConfigError::Invalid(
            "abuse_url needs an https or mailto address".into(),
        ));
    }
    signing_config(config)?;
    Ok(())
}

/// `signing`, checked. It has no default: the links in the mails hold its
/// `url`.
pub fn signing_config(config: &Config) -> Result<&SigningConfig, ConfigError> {
    let Some(signing) = &config.signing else {
        return Err(ConfigError::Invalid(
            "signing.url is not set; it is the address recipients sign at, as \
             https://sign.example.com"
                .into(),
        ));
    };
    let checked = signing.check(config.server.mode == Mode::Dev);
    checked.map_err(|e| ConfigError::Invalid(e.to_string()))?;
    Ok(signing)
}

/// Open the provider at startup so even a bad delivery folder is caught.
pub fn sms_config(
    config: &Config,
) -> Result<Option<std::sync::Arc<dyn signxline_sms::Texter>>, ConfigError> {
    config
        .sms
        .as_ref()
        .map(|section| {
            signxline_sms::texter(section, config.server.mode == Mode::Dev)
                .map_err(|e| ConfigError::Invalid(e.to_string()))
        })
        .transpose()
}

/// How mails are sent: `email`, checked, or without it files in
/// `./data/mail` in `dev` mode. In `prod` mode a driver must be chosen, so
/// that no invitation ends in a file nobody reads.
pub fn email_config(config: &Config) -> Result<EmailConfig, ConfigError> {
    let email = match (&config.email, config.server.mode) {
        (Some(email), _) => email.clone(),
        (None, Mode::Dev) => EmailConfig::dev(),
        (None, Mode::Prod) => {
            return Err(ConfigError::Invalid(
                "email is not set; outside server.mode dev, choose email.driver: smtp, or log \
                 to write mails to files and send none"
                    .into(),
            ));
        }
    };
    let invalid = |e: signxline_mail::EmailConfigError| ConfigError::Invalid(e.to_string());
    email.check().map_err(invalid)?;
    Ok(email)
}

/// Whether the API serves plain HTTP: `dev` mode without `server.tls`
/// (which [`check_serve_config`] allows on a loopback address only).
pub fn dev_http(config: &Config) -> bool {
    config.server.mode == Mode::Dev && config.server.tls.is_none()
}

/// The ranges of `api` (Plan 1.3 spec §9.3): `api.envelope_max_bytes` up
/// to [`MAX_ENVELOPE_BYTES`] (a request body is read into memory whole),
/// `api.document_max_bytes` from 1 to `api.envelope_max_bytes`,
/// `api.draft_retention_days` from 1 to 3650 and `api.send_budget_secs`
/// from 1 to 120. Every role of `serve` checks them, the worker too: its
/// purge job reads the retention.
pub fn check_api(api: &ApiConfig) -> Result<(), ConfigError> {
    if api.default_expiry_days > 3650 {
        return Err(ConfigError::Invalid(
            "api.default_expiry_days needs 0 to 3650".into(),
        ));
    }
    if api.envelope_max_bytes > MAX_ENVELOPE_BYTES {
        return Err(ConfigError::Invalid(format!(
            "api.envelope_max_bytes is {}; it needs at most {MAX_ENVELOPE_BYTES} (1 GiB)",
            api.envelope_max_bytes
        )));
    }
    if api.document_max_bytes == 0 || api.document_max_bytes > api.envelope_max_bytes {
        return Err(ConfigError::Invalid(format!(
            "api.document_max_bytes is {}; it needs 1 to api.envelope_max_bytes ({})",
            api.document_max_bytes, api.envelope_max_bytes
        )));
    }
    if !(1..=3650).contains(&api.draft_retention_days) {
        return Err(ConfigError::Invalid(format!(
            "api.draft_retention_days is {}; it needs 1 to 3650",
            api.draft_retention_days
        )));
    }
    if !(1..=120).contains(&api.send_budget_secs) {
        return Err(ConfigError::Invalid(format!(
            "api.send_budget_secs is {}; it needs 1 to 120",
            api.send_budget_secs
        )));
    }
    Ok(())
}

/// The ranges of `connect` (Plan 1.7 spec §9). Every role of `serve` checks
/// them: the API reads `allow_private_targets`, the worker the rest. A
/// message without documents fits in the smallest `max_payload_bytes`, unless
/// it has very many recipients.
pub fn check_connect(connect: &ConnectConfig) -> Result<(), ConfigError> {
    let ranges = [
        (
            "max_payload_bytes",
            connect.max_payload_bytes,
            64 << 10,
            1 << 30,
        ),
        ("timeout_secs", connect.timeout_secs, 1, 120),
        ("workers", connect.workers.into(), 1, 64),
        ("retention_days", connect.retention_days.into(), 1, 3650),
    ];
    for (key, value, min, max) in ranges {
        if !(min..=max).contains(&value) {
            return Err(ConfigError::Invalid(format!(
                "connect.{key} is {value}; it needs {min} to {max}"
            )));
        }
    }
    Ok(())
}

/// `convert.gotenberg_url` and the ranges of `convert` (Plan 1.7 spec §9).
/// Only the API converts, so only it checks them.
pub fn check_convert(convert: &ConvertConfig) -> Result<(), ConfigError> {
    let invalid = ConfigError::Invalid;
    convert.base_url().map_err(|e| invalid(e.to_string()))?;
    let ranges = [
        ("timeout_secs", convert.timeout_secs, 120),
        ("max_output_bytes", convert.max_output_bytes, 1 << 30),
    ];
    for (key, value, max) in ranges {
        if !(1..=max).contains(&value) {
            return Err(invalid(format!(
                "convert.{key} is {value}; it needs 1 to {max}"
            )));
        }
    }
    Ok(())
}

/// The fonts of `completion.font_dir`, all of whose font files can be used, and the
/// bundled ones. [`App::fonts`](crate::App::fonts) keeps them.
pub(crate) fn load_fonts(completion: &CompletionConfig) -> Result<Fonts, ConfigError> {
    Fonts::load(completion.font_dir.as_deref())
        .map_err(|e| ConfigError::Invalid(format!("completion.font_dir: {e}")))
}

/// The largest `api.envelope_max_bytes`: 1 GiB.
pub const MAX_ENVELOPE_BYTES: u64 = 1 << 30;

/// The ranges of `render` (Plan 1.4b spec §10.4): each kind of slot 1 to
/// 64, `render.memory_mib` 256 to 65,536, each CPU-time and wall-clock
/// limit 1 to 600 seconds. A refusal names the key. Every role of `serve`
/// checks them: the worker role starts children too.
pub fn check_render(render: &RenderConfig) -> Result<(), ConfigError> {
    use crate::render::config::{MEMORY_MIB_RANGE, SECS_RANGE, WORKERS_RANGE};

    let ranges = [
        (
            "render.send_workers",
            u64::from(render.send_workers),
            &WORKERS_RANGE,
        ),
        (
            "render.job_workers",
            u64::from(render.job_workers),
            &WORKERS_RANGE,
        ),
        (
            "render.image_workers",
            u64::from(render.image_workers),
            &WORKERS_RANGE,
        ),
        ("render.memory_mib", render.memory_mib, &MEMORY_MIB_RANGE),
        (
            "render.prepare_cpu_secs",
            render.prepare_cpu_secs,
            &SECS_RANGE,
        ),
        (
            "render.prepare_wall_secs",
            render.prepare_wall_secs,
            &SECS_RANGE,
        ),
        ("render.image_cpu_secs", render.image_cpu_secs, &SECS_RANGE),
        (
            "render.image_wall_secs",
            render.image_wall_secs,
            &SECS_RANGE,
        ),
    ];
    for (key, value, range) in ranges {
        if !range.contains(&value) {
            return Err(ConfigError::Invalid(format!(
                "{key} is {value}; it needs {} to {}",
                range.start(),
                range.end()
            )));
        }
    }
    Ok(())
}

/// `hosts` is not empty and holds each name once (without case), each a
/// bare host name.
fn check_hosts(setting: &str, hosts: &[String]) -> Result<(), ConfigError> {
    if hosts.is_empty() {
        return Err(ConfigError::Invalid(format!(
            "{setting} is empty; serve with role api or all needs at least one host name there"
        )));
    }
    let mut seen = HashSet::new();
    for host in hosts {
        if let Some(problem) = host_problem(host) {
            return Err(ConfigError::Invalid(format!(
                "{setting} entry {host:?} is not usable: {problem}; \
                 give host names only, without scheme, port or path"
            )));
        }
        if !seen.insert(host.to_ascii_lowercase()) {
            return Err(ConfigError::Invalid(format!(
                "{setting} names {host:?} twice (names are compared without case)"
            )));
        }
    }
    Ok(())
}

/// Why `host` is not a bare host name, or `None` when it is one. An IPv6
/// address is accepted in brackets only, as `[::1]`.
fn host_problem(host: &str) -> Option<&'static str> {
    if host.is_empty() {
        return Some("it is empty");
    }
    if host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Some("it contains whitespace");
    }
    if host.contains("://") {
        return Some("it has a scheme");
    }
    if host.contains(['/', '?', '#']) {
        return Some("it has a path, query or fragment");
    }
    if host.contains('@') {
        return Some("it has user information");
    }
    if let Some(inner) = host.strip_prefix('[') {
        return match inner.split_once(']') {
            Some((addr, "")) if addr.parse::<Ipv6Addr>().is_ok() => short_form(host),
            Some((_, rest)) if rest.starts_with(':') => Some("it has a port"),
            _ => Some("brackets may only hold an IPv6 address, as [::1]"),
        };
    }
    if host.contains([']', '[']) {
        return Some("brackets may only hold an IPv6 address, as [::1]");
    }
    if host.parse::<Ipv6Addr>().is_ok() {
        return Some("an IPv6 address must be in brackets, as [::1]");
    }
    if host.contains(':') {
        return Some("it has a port");
    }
    short_form(host)
}

/// Why `host` is not the form a request's host is matched in (the same
/// normaliser, so a configured name is one a request can match), or `None`.
fn short_form(host: &str) -> Option<&'static str> {
    if signxline_oauth::host::normalise_host(host) == Some(host.to_ascii_lowercase()) {
        return None;
    }
    Some(
        "a host name holds only ASCII letters, digits, '-', '.', '_' and '~', \
         and an IPv6 address is written in its short form, as [::1]",
    )
}

#[cfg(test)]
#[test]
fn invitation_origin_rejects_paths() {
    let config = Config {
        oauth_url: Some("https://localhost:9443/wrong".parse().unwrap()),
        ..Default::default()
    };
    assert!(check_oauth_url(&config).is_err());
}

#[test]
fn signup_requires_mail_origin_and_limits() {
    let mut config = Config::default();
    config.signup.enabled = true;
    for field in ["email", "oauth_url", "signup.quotas"] {
        let error = check_serve_config(&config).unwrap_err();
        assert!(error.to_string().contains(field), "{error}");
        match field {
            "email" => config.email = Some(EmailConfig::dev()),
            "oauth_url" => config.oauth_url = Some("https://localhost".parse().unwrap()),
            _ => {}
        }
    }
    assert!(
        serde_json::from_value::<signxline_oauth::signup::Config>(
            serde_json::json!({"quotas":{"unknown":2}})
        )
        .is_err()
    );
}
