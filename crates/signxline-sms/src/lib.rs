//! Texts and calls.
mod config;
mod http;
mod log;
mod report;
mod twilio;
pub mod words;

use async_trait::async_trait;
pub use config::{SmsConfig, SmsConfigError, texter};
pub use report::{BadReport, Report};
use reqwest::header::HeaderMap;
use signxline_core::Secret;
use uuid::Uuid;
pub use words::Notice;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Number(Secret);

#[derive(Debug, thiserror::Error)]
#[error("invalid phone number")]
pub struct BadNumber;

impl Number {
    pub fn parse(country: &str, number: &str) -> Result<Self, BadNumber> {
        fn digits(s: &str) -> Result<String, BadNumber> {
            let digits: String = s.chars().filter(|c| !" .-()[]".contains(*c)).collect();
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(BadNumber);
            }
            Ok(digits)
        }
        let country = country.trim_start_matches(' ');
        let country = digits(country.strip_prefix('+').unwrap_or(country))?;
        let local = digits(number)?;
        if country.len() > 3 || local.len() > 15 {
            return Err(BadNumber);
        }
        let phone =
            phonenumber::parse(None, format!("+{country}{local}")).map_err(|_| BadNumber)?;
        if phone.code().value().to_string() != country || !phonenumber::is_valid(&phone) {
            return Err(BadNumber);
        }
        Ok(Self(Secret(
            phone.format().mode(phonenumber::Mode::E164).to_string(),
        )))
    }
    pub fn international(value: &str) -> Result<Self, BadNumber> {
        let digits = value.strip_prefix('+').ok_or(BadNumber)?;
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(BadNumber);
        }
        let n = phonenumber::parse(None, value).map_err(|_| BadNumber)?;
        let country = n.code().value().to_string();
        Self::parse(&country, digits.strip_prefix(&country).ok_or(BadNumber)?)
    }
    pub fn e164(&self) -> &str {
        self.0.expose()
    }
    pub fn masked(&self) -> String {
        let s = self.e164();
        format!("••••{}", &s[s.len() - 2..])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    NoSuchNumber,
    OptedOut,
    Other,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Outcome {
    Taken,
    Refused { why: Refusal, code: Option<String> },
    Busy,
    InDoubt,
}

impl std::fmt::Debug for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Taken => f.write_str("Taken"),
            Self::Busy => f.write_str("Busy"),
            Self::InDoubt => f.write_str("InDoubt"),
            Self::Refused { why, .. } => f
                .debug_struct("Refused")
                .field("why", why)
                .finish_non_exhaustive(),
        }
    }
}

impl Outcome {
    fn refused() -> Self {
        Self::Refused {
            why: Refusal::Other,
            code: None,
        }
    }
}

#[async_trait]
pub trait Texter: Send + Sync {
    /// `report` is where the provider can say later that the text did not arrive.
    async fn text(&self, id: Uuid, to: &Number, body: &str, report: Option<&str>) -> Outcome;
    async fn call(&self, id: Uuid, to: &Number, code: &str) -> Outcome;
    fn calls(&self) -> bool;
    /// Sends the approved template of `notice` by WhatsApp, with the name of the
    /// brand or account.
    async fn whatsapp(
        &self,
        _id: Uuid,
        _to: &Number,
        _name: &str,
        _notice: &Notice<'_>,
        _report: Option<&str>,
    ) -> Outcome {
        Outcome::refused()
    }
    fn has_whatsapp(&self) -> bool {
        false
    }
    /// Reads what came to the address `url`, once it is sure who sent it.
    fn report(&self, _url: &str, _headers: &HeaderMap, _body: &[u8]) -> Result<Report, BadReport> {
        Err(BadReport::Denied)
    }
}

#[derive(serde::Serialize)]
struct Message<'a> {
    id: Uuid,
    to: &'a str,
    #[serde(flatten)]
    content: Content<'a>,
}

#[derive(serde::Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Content<'a> {
    Text {
        body: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        report: Option<&'a str>,
    },
    Call {
        code: &'a str,
    },
    Whatsapp {
        template: &'static str,
        name: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        link: Option<&'a str>,
        /// The words of the text, for a provider that takes them.
        body: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        report: Option<&'a str>,
    },
}

#[async_trait]
trait Provider: Send + Sync {
    async fn send(&self, message: Message<'_>) -> Outcome;
    fn supports_calls(&self) -> bool;
    fn supports_whatsapp(&self) -> bool;
    fn read_report(
        &self,
        _url: &str,
        _headers: &HeaderMap,
        _body: &[u8],
    ) -> Result<Report, BadReport> {
        Err(BadReport::Denied)
    }
}

#[async_trait]
impl<T: Provider> Texter for T {
    async fn text(&self, id: Uuid, to: &Number, body: &str, report: Option<&str>) -> Outcome {
        self.send(Message {
            id,
            to: to.e164(),
            content: Content::Text { body, report },
        })
        .await
    }
    async fn call(&self, id: Uuid, to: &Number, code: &str) -> Outcome {
        if !self.calls() {
            return Outcome::refused();
        }
        self.send(Message {
            id,
            to: to.e164(),
            content: Content::Call { code },
        })
        .await
    }
    fn calls(&self) -> bool {
        self.supports_calls()
    }
    async fn whatsapp(
        &self,
        id: Uuid,
        to: &Number,
        name: &str,
        notice: &Notice<'_>,
        report: Option<&str>,
    ) -> Outcome {
        if !self.supports_whatsapp() {
            return Outcome::refused();
        }
        self.send(Message {
            id,
            to: to.e164(),
            content: Content::Whatsapp {
                template: notice.template(),
                name: &words::sender(name),
                link: notice.link(),
                body: &notice.text(name),
                report,
            },
        })
        .await
    }
    fn has_whatsapp(&self) -> bool {
        self.supports_whatsapp()
    }
    fn report(&self, url: &str, headers: &HeaderMap, body: &[u8]) -> Result<Report, BadReport> {
        self.read_report(url, headers, body)
    }
}
