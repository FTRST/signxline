//! The state of the signing routes, their configuration, and [`State`], what
//! the page is told.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use signxline_api::ApiState;
use signxline_api::views::is_safe;
use signxline_api::write;
use url::Url;

/// `signing`: where the signing pages are and how long a way in lasts (Plan
/// 1.5 spec §5).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SigningConfig {
    /// Scheme, host and port of the signing pages, as recipients reach them.
    /// They answer on this host only.
    pub url: Url,
    #[serde(default = "default_link_days")]
    pub link_days: u32,
    #[serde(default = "default_session_idle_minutes")]
    pub session_idle_minutes: u32,
}

fn default_link_days() -> u32 {
    120
}

fn default_session_idle_minutes() -> u32 {
    20
}

/// A setting of `signing` that can't be used.
#[derive(thiserror::Error, Clone, Copy, Debug, PartialEq, Eq)]
#[error("signing.{key} {problem}")]
pub struct SigningConfigError {
    key: &'static str,
    problem: &'static str,
}

impl SigningConfig {
    /// The configuration of `url`, with the defaults.
    pub fn new(url: Url) -> SigningConfig {
        SigningConfig {
            url,
            link_days: default_link_days(),
            session_idle_minutes: default_session_idle_minutes(),
        }
    }

    /// Whether the settings can be used; `dev` is `server.mode` `dev`.
    pub fn check(&self, dev: bool) -> Result<(), SigningConfigError> {
        let wrong = |key, problem| Err(SigningConfigError { key, problem });
        let url = &self.url;
        if !is_safe(url, dev) {
            return wrong(
                "url",
                "needs https; http is for a loopback address in server.mode dev",
            );
        }
        if url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return wrong(
                "url",
                "takes scheme, host and port only, as https://sign.example.com",
            );
        }
        if !(1..=3650).contains(&self.link_days) {
            return wrong("link_days", "needs 1 to 3650");
        }
        if !(1..=720).contains(&self.session_idle_minutes) {
            return wrong(
                "session_idle_minutes",
                "needs 1 to 720, the 12 hours a session can last",
            );
        }
        Ok(())
    }

    /// For [`ApiState::session_idle`].
    pub fn session_idle(&self) -> Duration {
        Duration::from_secs(u64::from(self.session_idle_minutes) * 60)
    }

    /// The address in an invitation.
    pub(crate) fn link(&self, token: &str) -> String {
        format!("{}/s/{token}", self.origin())
    }

    /// Where the provider says what became of a text.
    pub(crate) fn text_report(&self, text: uuid::Uuid) -> String {
        format!("{}/signing/texts/{text}", self.origin())
    }

    pub(crate) fn origin(&self) -> String {
        self.url.origin().ascii_serialization()
    }

    /// Plain HTTP, which [`check`](Self::check) allows for development only.
    pub(crate) fn plain_http(&self) -> bool {
        self.url.scheme() == "http"
    }
}

/// What the signing routes and the mail job need. The `api` state's
/// `session_idle` must be [`SigningConfig::session_idle`].
#[derive(Clone, Debug)]
pub struct SigningState {
    pub api: Arc<ApiState>,
    pub config: SigningConfig,
}

/// Which screen comes next (Plan 1.5 spec §6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Held,
    Waiting,
    Later,
    /// The host of a guest is asked whether the guest is there.
    HostPresence,
    /// The guest is asked whether they are the one named.
    GuestIdentity,
    /// The device goes back to the host. It says nothing of the envelope.
    Returned,
    AccessCode,
    Phone,
    PhoneCode,
    Locked,
    Disclosure,
    Overview,
    Fields,
    ReadOnly,
    Done,
    Declined,
    Voided,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct PageLink {
    pub text: String,
    pub address: String,
}
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct PageBrand {
    pub name: String,
    pub header: signxline_core::look::Pair,
    pub button: signxline_core::look::Pair,
    pub logo: bool,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub links: std::collections::BTreeMap<String, PageLink>,
}

/// Before the code the page gets its look, step and idle time. A lock
/// adds the time to try again and, if set, the destination.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub abuse_url: Option<String>,
    pub step: Step,
    #[serde(flatten)]
    pub phone: Option<signxline_api::entry::phone::Challenge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brand: Option<PageBrand>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_page: Option<String>,
    /// A view’s return URL or the landing page for this event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect: Option<String>,
    /// RFC 3339, in UTC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked_until: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lock_seconds: Option<i64>,
    /// How long a session lasts without a request.
    pub idle_seconds: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender: Option<Sender>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub envelope: Option<Envelope>,
    /// Who meets at the device, when a guest signs in person.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_person: Option<InPerson>,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InPerson {
    pub host_name: String,
    pub guest_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guest_email: Option<String>,
}

impl From<write::InPerson> for InPerson {
    fn from(p: write::InPerson) -> InPerson {
        InPerson {
            host_name: p.host,
            guest_name: p.guest,
            guest_email: p.guest_email,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct Sender {
    pub name: String,
    pub email: String,
    /// The account's name.
    pub company: String,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct Envelope {
    pub subject: String,
    pub message: String,
    pub documents: Vec<Document>,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct Document {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages: Option<usize>,
    #[serde(rename = "withoutText", skip_serializing_if = "Option::is_none")]
    pub without_text: Option<Vec<usize>>,
    pub id: u32,
    pub name: String,
}

impl State {
    /// A step alone.
    pub(crate) fn only(step: Step, idle: Duration) -> State {
        State {
            step,
            phone: None,
            redirect: None,
            abuse_url: None,
            brand: None,
            timeout_page: None,
            locked_until: None,
            lock_seconds: None,
            idle_seconds: idle.as_secs(),
            sender: None,
            envelope: None,
            in_person: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(url: &str) -> SigningConfig {
        SigningConfig::new(Url::parse(url).unwrap())
    }

    #[test]
    fn https_or_loopback_in_dev() {
        for (url, prod, dev) in [
            ("https://sign.example.com", true, true),
            ("https://sign.example.com:8443/", true, true),
            ("https://127.0.0.1", true, true),
            ("http://localhost:8080", false, true),
            ("http://127.0.0.1:8080", false, true),
            ("http://[::1]:8080", false, true),
            ("http://sign.example.com", false, false),
            ("http://localhost.example.com", false, false),
            ("http://10.0.0.1", false, false),
            ("ftp://localhost", false, false),
            ("https://sign.example.com/app", false, false),
            ("https://sign.example.com/?a=b", false, false),
            ("https://sign.example.com/#a", false, false),
            ("https://u@sign.example.com", false, false),
            ("https://:p@sign.example.com", false, false),
        ] {
            assert_eq!(config(url).check(false).is_ok(), prod, "{url}");
            assert_eq!(config(url).check(true).is_ok(), dev, "{url} in dev");
        }
    }

    #[test]
    fn limits_and_defaults() {
        let good = config("https://sign.example.com:8443");
        assert_eq!((good.link_days, good.session_idle_minutes), (120, 20));
        assert_eq!(good.session_idle(), Duration::from_secs(1200));
        assert_eq!(good.link("T"), "https://sign.example.com:8443/s/T");
        for (link_days, session_idle_minutes, ok) in [
            (1, 1, true),
            (3650, 720, true),
            (0, 20, false),
            (3651, 20, false),
            (120, 0, false),
            (120, 721, false),
        ] {
            let config = SigningConfig {
                link_days,
                session_idle_minutes,
                ..good.clone()
            };
            assert_eq!(config.check(false).is_ok(), ok, "{config:?}");
        }
    }
}

#[test]
fn debug_omits_private_data() {
    let mut state = State::only(Step::Done, Duration::ZERO);
    state.redirect = Some("private".into());
    let sender = Sender {
        name: "private".into(),
        email: "private".into(),
        company: "private".into(),
    };
    let doc = Document {
        pages: None,
        without_text: None,
        id: 1,
        name: "private".into(),
    };
    let envelope = Envelope {
        subject: "private".into(),
        message: "private".into(),
        documents: vec![doc.clone()],
    };
    assert!(!format!("{state:?}{sender:?}{doc:?}{envelope:?}").contains("private"));
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("step", &self.step)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Sender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sender").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Document").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Envelope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Envelope").finish_non_exhaustive()
    }
}
