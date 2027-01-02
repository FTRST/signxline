use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use signxline_core::Secret;
use url::{Host, Url};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ClientAuth {
    #[default]
    Basic,
    Post,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct OidcConfig {
    pub name: String,
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<Secret>,
    pub client_secret_file: Option<PathBuf>,
    pub client_auth: ClientAuth,
    pub ca_file: Option<PathBuf>,
    pub password_login: bool,
}

impl Default for OidcConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            issuer: String::new(),
            client_id: String::new(),
            client_secret: None,
            client_secret_file: None,
            client_auth: ClientAuth::Basic,
            ca_file: None,
            password_login: true,
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct OidcConfigError(&'static str);

/// Local settings only. The issuer is kept verbatim for identity comparisons.
pub struct Oidc {
    pub name: String,
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Secret,
    pub client_auth: ClientAuth,
    pub ca: Vec<reqwest::Certificate>,
    pub callback: Url,
    pub(super) dev: bool,
    pub(super) password_login: bool,
    /// Set for a customer's provider: only public addresses, unless `true`.
    pub(super) guard: Option<bool>,
}

impl std::fmt::Debug for OidcConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcConfig").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Oidc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Oidc").finish_non_exhaustive()
    }
}

impl Oidc {
    pub fn password_login(&self) -> bool {
        self.password_login
    }
}

impl OidcConfig {
    /// Also used by administration commands that need only the issuer.
    pub fn check_issuer(&self, dev: bool) -> Result<(), OidcConfigError> {
        let bad = || {
            OidcConfigError(
                "oidc.issuer requires https without user information, query or fragment (http only on loopback in dev)",
            )
        };
        let url = Url::parse(&self.issuer).map_err(|_| bad())?;
        let authority = self
            .issuer
            .split_once("://")
            .and_then(|(_, rest)| rest.split('/').next())
            .ok_or_else(bad)?;
        let local = match url.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            Some(Host::Domain(name)) => name == "localhost",
            None => return Err(bad()),
        };
        if authority.is_empty()
            || authority.contains('@')
            || self
                .issuer
                .contains(|c: char| c.is_control() || c.is_whitespace() || c == '\\')
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || !(url.scheme() == "https" || (dev && local && url.scheme() == "http"))
        {
            return Err(bad());
        }
        Ok(())
    }

    pub fn check(&self, dev: bool, oauth_url: Option<&Url>) -> Result<Oidc, OidcConfigError> {
        self.check_issuer(dev)?;
        if self.name.trim().is_empty() || self.name.chars().count() > 60 {
            return Err(OidcConfigError("oidc.name needs 1 to 60 characters"));
        }
        if self.client_id.trim().is_empty() {
            return Err(OidcConfigError("oidc.client_id is required"));
        }
        let secret = match (&self.client_secret, &self.client_secret_file) {
            (Some(s), None) => s.clone(),
            (None, Some(path)) => Secret(
                std::fs::read_to_string(path)
                    .map_err(|_| OidcConfigError("cannot read oidc.client_secret_file"))?
                    .trim_end_matches(['\r', '\n'])
                    .to_owned(),
            ),
            _ => {
                return Err(OidcConfigError(
                    "set exactly one of oidc.client_secret and oidc.client_secret_file",
                ));
            }
        };
        if secret.expose().trim().is_empty() {
            return Err(OidcConfigError("oidc.client_secret must not be empty"));
        }
        let mut callback = oauth_url
            .ok_or(OidcConfigError("oidc requires oauth_url"))?
            .clone();
        callback.set_path("/oauth/oidc/callback");
        let mut ca = vec![];
        if let Some(file) = &self.ca_file {
            let bad = || OidcConfigError("oidc.ca_file needs readable PEM certificates");
            let bytes = std::fs::read(file).map_err(|_| bad())?;
            ca = reqwest::Certificate::from_pem_bundle(&bytes).map_err(|_| bad())?;
            if ca.is_empty() {
                return Err(bad());
            }
            // PEM decoding alone accepts arbitrary bytes. Build a temporary
            // root store to ensure the TLS backend can actually use them.
            reqwest::Client::builder()
                .tls_certs_only(ca.clone())
                .build()
                .map_err(|_| bad())?;
        }
        Ok(Oidc {
            name: self.name.clone(),
            issuer: self.issuer.clone(),
            client_id: self.client_id.clone(),
            client_secret: secret,
            client_auth: self.client_auth,
            ca,
            callback,
            dev,
            password_login: self.password_login,
            guard: None,
        })
    }
}
