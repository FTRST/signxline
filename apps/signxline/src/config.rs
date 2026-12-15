//! Configuration: defaults, then the YAML file, then `SIGNXLINE_*`
//! environment variables (`SIGNXLINE_STORE__URL` sets `store.url`).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use figment::Figment;
use figment::providers::{Env, Format, Serialized, Yaml};
use serde::{Deserialize, Serialize};
use signxline_core::Secret;
use signxline_store::BlobConfig;

/// The whole configuration. Its `Debug` output never shows a secret.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub server: ServerConfig,
    pub store: StoreConfig,
    pub blobs: BlobConfig,
    pub crypto: CryptoConfig,
    pub log: LogConfig,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    pub listen: SocketAddr,
    pub metrics_listen: SocketAddr,
    pub mode: Mode,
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
}

impl std::fmt::Debug for StoreConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreConfig")
            .field("url", &without_password(&self.url))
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
            },
            store: StoreConfig {
                url: "sqlite://signxline.db?mode=rwc".to_owned(),
            },
            blobs: BlobConfig::Disk {
                path: PathBuf::from("signxline-blobs"),
            },
            crypto: CryptoConfig::default(),
            log: LogConfig {
                format: LogFormat::Json,
                level: "info".to_owned(),
            },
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
    let config: Config = figment
        .extract()
        .map_err(|e| ConfigError::Invalid(e.to_string()))?;
    if config.crypto.master_key.is_some() && config.crypto.master_key_file.is_some() {
        return Err(ConfigError::Invalid(
            "set only one of crypto.master_key and crypto.master_key_file".into(),
        ));
    }
    Ok(config)
}
