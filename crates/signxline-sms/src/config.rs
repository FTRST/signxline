//! The optional sms section.
use crate::{Texter, http::Http, log::Log, twilio::Twilio};
use reqwest::{Url, header::HeaderValue};
use serde::{Deserialize, Serialize};
use signxline_core::Secret;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "driver", rename_all = "lowercase", deny_unknown_fields)]
pub enum SmsConfig {
    Twilio {
        account_sid: String,
        #[serde(default, deserialize_with = "private_text")]
        auth_token: Option<Secret>,
        auth_token_file: Option<PathBuf>,
        #[serde(default, deserialize_with = "private_text")]
        from: Option<Secret>,
        messaging_service: Option<String>,
        #[serde(default)]
        calls: bool,
        whatsapp: Option<Box<TwilioWhatsapp>>,
    },
    Http {
        url: Secret,
        #[serde(default, deserialize_with = "private_text")]
        secret: Option<Secret>,
        secret_file: Option<PathBuf>,
        #[serde(default)]
        calls: bool,
        #[serde(default)]
        whatsapp: bool,
    },
    Log {
        #[serde(default = "default_dir")]
        dir: PathBuf,
        #[serde(default)]
        calls: bool,
        #[serde(default)]
        whatsapp: bool,
    },
}

/// A sender for WhatsApp, with its approved templates by their content SIDs.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TwilioWhatsapp {
    #[serde(default, deserialize_with = "private_text")]
    pub(crate) from: Option<Secret>,
    pub(crate) templates: Templates,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Templates {
    invitation: String,
    reminder: String,
    warning: String,
    completed: String,
    voided: String,
    declined: String,
}

impl Templates {
    fn all(&self) -> [(&'static str, &str); 6] {
        [
            ("invitation", &self.invitation),
            ("reminder", &self.reminder),
            ("warning", &self.warning),
            ("completed", &self.completed),
            ("voided", &self.voided),
            ("declined", &self.declined),
        ]
    }
    /// The SID of a [`Notice::template`](crate::Notice::template).
    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.all().into_iter().find(|t| t.0 == name).map(|t| t.1)
    }
    pub(crate) fn valid(&self) -> bool {
        self.all().into_iter().all(|(_, sid)| {
            sid.strip_prefix("HX")
                .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        })
    }
}

// A YAML number may have lost leading zeros. Don't quote it in the error.
fn private_text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Secret>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Given {
        Text(Option<Secret>),
        Other(serde::de::IgnoredAny),
    }
    match Given::deserialize(d)? {
        Given::Text(value) => Ok(value),
        Given::Other(_) => Err(serde::de::Error::custom("put the sms value in quotes")),
    }
}

fn default_dir() -> PathBuf {
    "./data/sms".into()
}

#[derive(Debug, thiserror::Error)]
#[error("sms.{0}")]
pub struct SmsConfigError(pub(crate) &'static str);

fn credential(
    value: &Option<Secret>,
    file: &Option<PathBuf>,
    problem: &'static str,
) -> Result<Secret, SmsConfigError> {
    let secret = match (value, file) {
        (Some(s), None) => s.clone(),
        (None, Some(path)) => Secret(
            std::fs::read_to_string(path)
                .map_err(|_| SmsConfigError(problem))?
                .trim_end_matches(['\r', '\n'])
                .into(),
        ),
        _ => return Err(SmsConfigError(problem)),
    };
    if secret.expose().is_empty() || !secret.expose().bytes().all(|b| b.is_ascii_graphic()) {
        return Err(SmsConfigError(problem));
    }
    Ok(secret)
}

pub fn texter(config: &SmsConfig, dev: bool) -> Result<Arc<dyn Texter>, SmsConfigError> {
    Ok(match config {
        SmsConfig::Log {
            dir,
            calls,
            whatsapp,
        } => Arc::new(Log::new(dir, *calls, *whatsapp)?),
        SmsConfig::Http {
            url,
            secret,
            secret_file,
            calls,
            whatsapp,
        } => {
            let bad = SmsConfigError("url needs HTTPS except on loopback or in dev mode");
            let url = Url::parse(url.expose()).map_err(|_| SmsConfigError("url is invalid"))?;
            let host = url.host_str().ok_or(SmsConfigError("url needs a host"))?;
            let local = host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback());
            if !(url.scheme() == "https" || url.scheme() == "http" && (dev || local))
                || !url.username().is_empty()
                || url.password().is_some()
                || url.fragment().is_some()
            {
                return Err(bad);
            }
            let token = credential(
                secret,
                secret_file,
                "secret or secret_file must give one bearer secret",
            )?;
            let mut auth = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
                .map_err(|_| SmsConfigError("secret is invalid"))?;
            auth.set_sensitive(true);
            Arc::new(Http {
                client: crate::http::client()?,
                url,
                auth,
                calls: *calls,
                whatsapp: *whatsapp,
            })
        }
        SmsConfig::Twilio {
            account_sid,
            auth_token,
            auth_token_file,
            from,
            messaging_service,
            calls,
            whatsapp,
        } => {
            let token = credential(
                auth_token,
                auth_token_file,
                "auth_token or auth_token_file must give one token",
            )?;
            Arc::new(Twilio::new(
                account_sid,
                token,
                from.as_ref().map(Secret::expose),
                messaging_service.as_deref(),
                *calls,
                whatsapp.as_deref(),
            )?)
        }
    })
}
