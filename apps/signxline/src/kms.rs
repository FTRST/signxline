//! The KMS wraps the instance master key. No calls while serving.
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use axum::http::{HeaderValue, Request};
use base64::{Engine, engine::general_purpose::STANDARD};
use object_store::aws::{AmazonS3Builder, AwsAuthorizer};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use signxline_core::MasterKey;

use crate::config::{AwsConfig, CryptoConfig, VaultConfig};

const LIMIT: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wrapped {
    version: u8,
    kms: String,
    key: String,
    master_key_id: String,
    wrapped: String,
}

enum Provider<'a> {
    Vault(&'a VaultConfig),
    Aws(&'a AwsConfig),
}

fn provider(config: &CryptoConfig) -> Result<Provider<'_>, String> {
    let kms = config
        .kms
        .as_ref()
        .ok_or("crypto.kms is required for a wrapped master key")?;
    match (&kms.vault, &kms.aws) {
        (Some(v), None) => Ok(Provider::Vault(v)),
        (None, Some(a)) => Ok(Provider::Aws(a)),
        _ => Err("set exactly one of crypto.kms.vault and crypto.kms.aws".into()),
    }
}

pub(crate) fn validate(config: &CryptoConfig) -> Result<(), String> {
    if config.wrapped_master_key_file.is_some() {
        if config.master_key.is_some() || config.master_key_file.is_some() {
            return Err("crypto.wrapped_master_key_file conflicts with crypto.master_key and crypto.master_key_file".into());
        }
        if config.kms.is_none() {
            return Err("crypto.wrapped_master_key_file requires crypto.kms".into());
        }
    }
    if config.kms.is_some() {
        provider(config)?.url("encrypt")?;
    }
    Ok(())
}

impl Provider<'_> {
    fn name(&self) -> &'static str {
        match self {
            Self::Vault(_) => "vault",
            Self::Aws(_) => "aws",
        }
    }

    fn key(&self) -> &str {
        match self {
            Self::Vault(v) => &v.key,
            Self::Aws(a) => &a.key_id,
        }
    }

    fn url(&self, step: &str) -> Result<Url, String> {
        let (raw, field) = match self {
            Self::Vault(v) => (v.url.clone(), "crypto.kms.vault.url"),
            Self::Aws(a) => {
                if a.region.is_empty()
                    || !a
                        .region
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                {
                    return Err("invalid crypto.kms.aws.region".into());
                }
                if a.key_id.trim().is_empty() {
                    return Err("empty crypto.kms.aws.key_id".into());
                }
                (
                    a.endpoint
                        .clone()
                        .unwrap_or_else(|| format!("https://kms.{}.amazonaws.com/", a.region)),
                    "crypto.kms.aws.endpoint",
                )
            }
        };
        let mut url = Url::parse(&raw).map_err(|_| format!("invalid {field}"))?;
        let local = match url.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        if !(url.scheme() == "https" || url.scheme() == "http" && local)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(format!(
                "invalid {field}: use HTTPS or HTTP on a loopback address, without credentials, query or fragment"
            ));
        }
        if let Self::Vault(v) = self {
            let mount = v.mount.as_deref().unwrap_or("transit");
            let invalid = |s: &str| s.trim().is_empty() || matches!(s, "." | "..");
            if mount.split('/').any(invalid) {
                return Err("invalid crypto.kms.vault.mount".into());
            }
            if invalid(&v.key) || v.key.contains('/') {
                return Err("invalid crypto.kms.vault.key".into());
            }
            url.path_segments_mut()
                .map_err(|_| format!("invalid {field}"))?
                .pop_if_empty()
                .push("v1")
                .extend(mount.split('/'))
                .push(step)
                .push(&v.key);
        }
        Ok(url)
    }
}

struct Kms<'a> {
    provider: Provider<'a>,
    client: Client,
    #[cfg(test)]
    server: Option<axum::Router>,
}

impl<'a> Kms<'a> {
    fn new(config: &'a CryptoConfig) -> Result<Self, String> {
        validate(config)?;
        let provider = provider(config)?;
        let mut builder = Client::builder()
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never());
        if let Provider::Vault(v) = &provider
            && let Some(path) = &v.ca_file
        {
            let bad = "vault: invalid crypto.kms.vault.ca_file";
            let pem = fs::read(path).map_err(|_| bad)?;
            let roots = reqwest::Certificate::from_pem_bundle(&pem).map_err(|_| bad)?;
            if roots.is_empty() {
                return Err(bad.into());
            }
            builder = builder.tls_certs_merge(roots);
        }
        let client = builder
            .build()
            .map_err(|_| format!("{}: cannot build HTTP client", provider.name()))?;
        Ok(Self {
            provider,
            client,
            #[cfg(test)]
            server: config.kms.as_ref().and_then(|k| k.test_server.clone()),
        })
    }

    async fn request(
        &self,
        step: &str,
        id: &str,
        input: &str,
    ) -> Result<reqwest::Request, &'static str> {
        let url = self.provider.url(step).map_err(|_| "invalid URL")?;
        let context = json!({"purpose":"signxline-master-key","master_key_id":id});
        let encrypt = step == "encrypt";
        let bad = "cannot build request";
        match &self.provider {
            Provider::Vault(v) => {
                let token = zeroize::Zeroizing::new(
                    fs::read_to_string(&v.token_file)
                        .map_err(|_| "cannot read crypto.kms.vault.token_file")?,
                );
                let mut token =
                    HeaderValue::from_str(token.trim()).map_err(|_| "invalid vault token")?;
                if token.is_empty() {
                    return Err("empty vault token");
                }
                token.set_sensitive(true);
                let field = if encrypt { "plaintext" } else { "ciphertext" };
                let body =
                    json!({(field):input,"associated_data":STANDARD.encode(associated_data(id))});
                let mut request = self
                    .client
                    .post(url)
                    .header("X-Vault-Token", token)
                    .header("content-type", "application/json");
                if let Some(ns) = &v.namespace {
                    request = request.header("X-Vault-Namespace", ns);
                }
                request.body(body.to_string()).build().map_err(|_| bad)
            }
            Provider::Aws(a) => {
                let builder = AmazonS3Builder::from_env();
                #[cfg(test)]
                let builder = if self.server.is_some() {
                    AmazonS3Builder::new()
                        .with_access_key_id("test")
                        .with_secret_access_key("secret")
                        .with_token("session")
                } else {
                    builder
                };
                let credentials = "cannot load AWS credentials";
                let store = builder
                    .with_bucket_name("signxline")
                    .with_region(&a.region)
                    .build()
                    .map_err(|_| credentials)?;
                let cred = store
                    .credentials()
                    .get_credential()
                    .await
                    .map_err(|_| credentials)?;
                // The authorizer expects header-safe credentials.
                HeaderValue::from_str(&cred.key_id).map_err(|_| credentials)?;
                if let Some(token) = &cred.token {
                    HeaderValue::from_str(token).map_err(|_| credentials)?;
                }
                let (field, target) = if encrypt {
                    ("Plaintext", "TrentService.Encrypt")
                } else {
                    ("CiphertextBlob", "TrentService.Decrypt")
                };
                let body =
                    json!({"KeyId":a.key_id,"EncryptionContext":context,(field):input}).to_string();
                let mut signed = Request::post(url.as_str())
                    .header("content-type", "application/x-amz-json-1.1")
                    .header("x-amz-target", target)
                    .body(body.clone().into())
                    .map_err(|_| bad)?;
                AwsAuthorizer::new(&cred, "kms", &a.region)
                    .try_authorize(&mut signed, None)
                    .map_err(|_| "cannot sign request")?;
                let (mut parts, _) = signed.into_parts();
                for name in ["authorization", "x-amz-security-token"] {
                    if let Some(value) = parts.headers.get_mut(name) {
                        value.set_sensitive(true);
                    }
                }
                self.client
                    .post(url)
                    .headers(parts.headers)
                    .body(body)
                    .build()
                    .map_err(|_| bad)
            }
        }
    }

    async fn execute(&self, request: reqwest::Request) -> reqwest::Result<reqwest::Response> {
        #[cfg(test)]
        if let Some(server) = &self.server {
            return Ok(tests::send(server.clone(), request).await);
        }
        self.client.execute(request).await
    }

    async fn call(&self, step: &str, id: &str, input: &str) -> Result<String, String> {
        let fail = |why: &str| format!("{} {step}: {why}", self.provider.name());
        for attempt in 0..3 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(200 * attempt)).await;
            }
            let start = tokio::time::Instant::now();
            let mut request = tokio::time::timeout(TIMEOUT, self.request(step, id, input))
                .await
                .map_err(|_| fail("request setup timed out"))?
                .map_err(fail)?;
            *request.timeout_mut() = Some(TIMEOUT.saturating_sub(start.elapsed()));
            let mut response = match self.execute(request).await {
                Ok(r) => r,
                Err(e) if attempt < 2 && (e.is_connect() || e.is_timeout()) => continue,
                Err(_) => return Err(fail("connection failed")),
            };
            let status = response.status();
            if attempt < 2 && (status.is_server_error() || status.as_u16() == 429) {
                continue;
            }
            if !status.is_success() {
                return Err(fail(&format!("HTTP {}", status.as_u16())));
            }
            let invalid = || fail(&format!("invalid HTTP {} response", status.as_u16()));
            let mut bytes = zeroize::Zeroizing::new(Vec::new());
            while let Some(chunk) = response.chunk().await.map_err(|_| invalid())? {
                if bytes.len() + chunk.len() > LIMIT {
                    return Err(fail(&format!(
                        "HTTP {} response too large",
                        status.as_u16()
                    )));
                }
                bytes.extend_from_slice(&chunk);
            }
            let answer: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
            let encrypt = step == "encrypt";
            let value = match self.provider {
                Provider::Vault(_) => {
                    &answer["data"][if encrypt { "ciphertext" } else { "plaintext" }]
                }
                Provider::Aws(_) => {
                    if answer["KeyId"].as_str().is_none_or(str::is_empty) {
                        return Err(invalid());
                    }
                    &answer[if encrypt {
                        "CiphertextBlob"
                    } else {
                        "Plaintext"
                    }]
                }
            };
            let value = value
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(invalid)?;
            if encrypt
                && (value == input
                    || matches!(self.provider, Provider::Aws(_)) && STANDARD.decode(value).is_err())
            {
                return Err(invalid());
            }
            return Ok(value.to_owned());
        }
        unreachable!()
    }

    async fn unwrap(&self, file: &Wrapped) -> Result<MasterKey, String> {
        if file.version != 1
            || file.kms != self.provider.name()
            || file.key != self.provider.key()
            || file.master_key_id.len() != 16
            || !file.master_key_id.bytes().all(|b| b.is_ascii_hexdigit())
            || file.wrapped.is_empty()
        {
            return Err(format!(
                "{} decrypt: invalid or mismatched wrapped master key file",
                self.provider.name()
            ));
        }
        let text = zeroize::Zeroizing::new(
            self.call("decrypt", &file.master_key_id, &file.wrapped)
                .await?,
        );
        MasterKey::from_base64(&text)
            .ok()
            .filter(|key| key.id() == file.master_key_id)
            .ok_or_else(|| format!("{} decrypt: master key ID mismatch", self.provider.name()))
    }

    async fn verified(&self, key: &MasterKey) -> Result<Vec<u8>, String> {
        let id = key.id();
        let plain = zeroize::Zeroizing::new(key.to_base64());
        let wrapped = self.call("encrypt", &id, &plain).await?;
        let file = Wrapped {
            version: 1,
            kms: self.provider.name().into(),
            key: self.provider.key().into(),
            master_key_id: id,
            wrapped,
        };
        if self.unwrap(&file).await?.to_base64() != *plain {
            return Err(format!(
                "{} decrypt: master key differs",
                self.provider.name()
            ));
        }
        let bytes = serde_json::to_vec(&file).map_err(|_| "cannot encode wrapped master key")?;
        if bytes.len() > LIMIT {
            return Err("wrapped master key file too large".into());
        }
        Ok(bytes)
    }
}

/// Written out, since every byte counts: a key wrapped with one text never opens
/// with another, not even with the same fields in another order.
fn associated_data(id: &str) -> String {
    format!(r#"{{"master_key_id":"{id}","purpose":"signxline-master-key"}}"#)
}

fn read(config: &CryptoConfig) -> Result<(&Path, Wrapped), String> {
    let path = config
        .wrapped_master_key_file
        .as_deref()
        .ok_or("crypto.wrapped_master_key_file is required")?;
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(LIMIT as u64 + 1).read_to_end(&mut bytes))
        .map_err(|_| "cannot read crypto.wrapped_master_key_file")?;
    if bytes.len() > LIMIT {
        return Err("wrapped master key file too large".into());
    }
    let file =
        serde_json::from_slice(&bytes).map_err(|_| "invalid crypto.wrapped_master_key_file")?;
    Ok((path, file))
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("cannot create wrapped master key file: {e}"))?;
    if let Err(e) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        let _ = fs::remove_file(path);
        return Err(format!("cannot write wrapped master key file: {e}"));
    }
    Ok(())
}

pub(crate) async fn load(config: &CryptoConfig) -> Result<MasterKey, String> {
    let (_, file) = read(config)?;
    Kms::new(config)?.unwrap(&file).await
}

pub(crate) async fn wrap(config: &CryptoConfig, key: MasterKey, path: &Path) -> Result<(), String> {
    if path.exists() {
        return Err("wrapped master key file already exists".into());
    }
    let bytes = Kms::new(config)?.verified(&key).await?;
    write_new(path, &bytes)
}

pub(crate) async fn rewrap(config: &CryptoConfig) -> Result<(), String> {
    let (path, file) = read(config)?;
    let kms = Kms::new(config)?;
    let key = kms.unwrap(&file).await?;
    let bytes = kms.verified(&key).await?;
    let temp = path.with_file_name(format!(".master-{}", uuid::Uuid::new_v4()));
    write_new(&temp, &bytes)?;
    fs::rename(&temp, path).map_err(|e| {
        let _ = fs::remove_file(temp);
        format!("cannot replace wrapped master key file: {e}")
    })
}

#[cfg(test)]
#[path = "../tests/common/kms.rs"]
mod tests;
