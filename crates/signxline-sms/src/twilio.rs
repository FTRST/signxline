//! Twilio's messages and calls.
use crate::config::{Templates, TwilioWhatsapp};
use crate::{
    BadReport, Content, Message, Outcome, Provider, Refusal, Report, SmsConfigError, http, words,
};
use aws_lc_rs::hmac;
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::header::HeaderMap;
use signxline_core::Secret;
const BASE: &str = "https://api.twilio.com/2010-04-01/Accounts";
pub(crate) struct Twilio {
    client: reqwest::Client,
    base: String,
    account: String,
    token: Secret,
    sender: (&'static str, String),
    calls: bool,
    whatsapp: Option<(String, Templates)>,
}

/// A number as Twilio wants it.
fn international(n: &str) -> bool {
    n.starts_with('+')
        && n[1..].bytes().all(|b| b.is_ascii_digit())
        && phonenumber::parse(None, n).is_ok_and(|p| {
            phonenumber::is_valid(&p) && p.format().mode(phonenumber::Mode::E164).to_string() == n
        })
}

fn sid(value: &str, prefix: &str) -> bool {
    value.starts_with(prefix) && value.len() > 2 && value.bytes().all(|b| b.is_ascii_alphanumeric())
}

impl Twilio {
    pub(crate) fn new(
        account: &str,
        token: Secret,
        from: Option<&str>,
        service: Option<&str>,
        calls: bool,
        whatsapp: Option<&TwilioWhatsapp>,
    ) -> Result<Self, SmsConfigError> {
        if !sid(account, "AC") {
            return Err(SmsConfigError("account_sid must start with AC"));
        }
        let sender = match (from, service) {
            (Some(n), None) if international(n) => ("From", n.into()),
            (None, Some(s)) if !calls && sid(s, "MG") => ("MessagingServiceSid", s.into()),
            _ => {
                return Err(SmsConfigError(
                    "from needs an international number, or use messaging_service (MG) for texts alone",
                ));
            }
        };
        let whatsapp = whatsapp
            .map(|w| {
                let from = w
                    .from
                    .as_ref()
                    .map(Secret::expose)
                    .filter(|n| international(n));
                let from = from.ok_or(SmsConfigError(
                    "whatsapp.from needs an international number",
                ))?;
                if !w.templates.valid() {
                    return Err(SmsConfigError(
                        "whatsapp.templates needs a content SID (HX…) for each message",
                    ));
                }
                Ok((format!("whatsapp:{from}"), w.templates.clone()))
            })
            .transpose()?;
        Ok(Self {
            client: http::client()?,
            base: BASE.into(),
            account: account.into(),
            token,
            sender,
            calls,
            whatsapp,
        })
    }
    #[cfg(test)]
    fn with_base(mut self, base: String) -> Self {
        self.base = base;
        self
    }
}

#[async_trait::async_trait]
impl Provider for Twilio {
    fn supports_calls(&self) -> bool {
        self.calls
    }
    fn supports_whatsapp(&self) -> bool {
        self.whatsapp.is_some()
    }
    async fn send(&self, message: Message<'_>) -> Outcome {
        let Some(request) = self.request(message) else {
            return Outcome::refused();
        };
        http::deliver(request, true).await
    }
    fn read_report(
        &self,
        url: &str,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Result<Report, BadReport> {
        let mut fields: Vec<_> = url::form_urlencoded::parse(body).collect();
        fields.sort();
        let mut signatures = headers.get_all("x-twilio-signature").iter();
        let given = signatures
            .next()
            .and_then(|v| STANDARD.decode(v.as_bytes()).ok())
            .ok_or(BadReport::Denied)?;
        let key = hmac::Key::new(
            hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
            self.token.expose().as_bytes(),
        );
        // Twilio signs the address that we gave it, then the sorted fields. Its own libraries
        // say that the port can be left out or added there.
        let signed = |url: &str| {
            let mut text = url.to_owned();
            for (name, value) in &fields {
                text.push_str(name);
                text.push_str(value);
            }
            hmac::verify(&key, text.as_bytes(), &given).is_ok()
        };
        if signatures.next().is_some() || !(signed(url) || signed(&other_port(url))) {
            return Err(BadReport::Denied);
        }
        let field = |name| fields.iter().find(|f| f.0 == name).map(|f| &*f.1);
        match field("MessageStatus").ok_or(BadReport::Malformed)? {
            "failed" | "undelivered" => {}
            _ => return Ok(Report::Other),
        }
        let code = field("ErrorCode").and_then(|c| c.parse().ok());
        Ok(Report::Undelivered {
            why: meaning(code),
            code: code.map(|n: u64| n.to_string()),
        })
    }
}

/// The address without its port, or with the usual one if it has none.
fn other_port(url: &str) -> String {
    let Ok(mut url) = url::Url::parse(url) else {
        return String::new();
    };
    if url.port().is_some() {
        let _ = url.set_port(None);
        return url.into();
    }
    let at = url::Position::AfterHost;
    format!("{}:443{}", &url[..at], &url[at..])
}

/// The part of a link that a template takes: it holds the host itself, and a
/// value in an address has to follow a slash.
fn after_host(link: &str) -> Option<&str> {
    let (_, rest) = link.split_once("://")?;
    Some(rest.split_once('/')?.1).filter(|path| !path.is_empty())
}

/// What Twilio can call. It refuses a message with another address.
fn reachable(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| {
        url.scheme() == "https"
            && url
                .domain()
                .is_some_and(|host| host.contains('.') && !host.contains('_'))
    })
}

fn meaning(code: Option<u64>) -> Refusal {
    match code {
        Some(21610) => Refusal::OptedOut,
        // 30005 is a number that doesn't exist, 30006 one without texts, and
        // 63003 and 63024 are ones without WhatsApp.
        Some(21211 | 21614 | 30005 | 30006 | 63003 | 63024) => Refusal::NoSuchNumber,
        _ => Refusal::Other,
    }
}

pub(crate) fn refusal(bytes: &[u8]) -> Outcome {
    #[derive(serde::Deserialize)]
    struct Error {
        code: u64,
    }
    let code = serde_json::from_slice::<Error>(bytes).ok().map(|e| e.code);
    Outcome::Refused {
        why: meaning(code),
        code: code.map(|n| n.to_string()),
    }
}

impl Twilio {
    fn request(&self, message: Message<'_>) -> Option<reqwest::RequestBuilder> {
        let report = match message.content {
            Content::Text { report, .. } | Content::Whatsapp { report, .. } => {
                report.filter(|url| reachable(url))
            }
            Content::Call { .. } => None,
        };
        let (path, form) = match message.content {
            Content::Text { body, .. } => {
                if body.chars().count() > 1600 {
                    return None;
                }
                (
                    "Messages",
                    vec![
                        ("To", message.to.to_owned()),
                        (self.sender.0, self.sender.1.clone()),
                        ("Body", body.to_owned()),
                    ],
                )
            }
            Content::Call { code } => {
                let xml = words::twiml(code);
                if xml.chars().count() > 4000 {
                    return None;
                }
                (
                    "Calls",
                    vec![
                        ("To", message.to.to_owned()),
                        (self.sender.0, self.sender.1.clone()),
                        ("Twiml", xml),
                    ],
                )
            }
            Content::Whatsapp {
                template,
                name,
                link,
                ..
            } => {
                let (from, templates) = self.whatsapp.as_ref()?;
                let mut values = serde_json::json!({"1": name});
                if let Some(link) = link {
                    values["2"] = after_host(link)?.into();
                }
                (
                    "Messages",
                    vec![
                        ("To", format!("whatsapp:{}", message.to)),
                        ("From", from.clone()),
                        ("ContentSid", templates.get(template)?.to_owned()),
                        ("ContentVariables", values.to_string()),
                    ],
                )
            }
        };
        let request = self
            .client
            .post(format!("{}/{}/{path}.json", self.base, self.account))
            .basic_auth(&self.account, Some(self.token.expose()))
            .form(
                &form
                    .into_iter()
                    .chain(report.map(|url| ("StatusCallback", url.to_owned())))
                    .collect::<Vec<_>>(),
            );
        Some(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    fn driver() -> Twilio {
        Twilio::new(
            "ACtest",
            Secret("private".into()),
            Some("+14155550100"),
            None,
            true,
            None,
        )
        .unwrap()
    }
    fn message(content: Content<'_>) -> Message<'_> {
        Message {
            id: Uuid::nil(),
            to: "+14155550101",
            content,
        }
    }
    #[test]
    fn forms() {
        let driver = driver();
        for (content, path, field) in [
            (
                Content::Text {
                    body: "a & b",
                    report: None,
                },
                "Messages",
                "Body=a+%26+b",
            ),
            (
                Content::Call { code: "012345" },
                "Calls",
                "Twiml=%3CResponse%3E",
            ),
        ] {
            let req = driver.request(message(content)).unwrap().build().unwrap();
            assert_eq!(req.url().as_str(), format!("{BASE}/ACtest/{path}.json"));
            assert_eq!(req.headers()["Authorization"], "Basic QUN0ZXN0OnByaXZhdGU=");
            assert!(!req.headers().contains_key("Idempotency-Key"));
            let body = std::str::from_utf8(req.body().unwrap().as_bytes().unwrap()).unwrap();
            assert!(body.starts_with("To=%2B14155550101&From=%2B14155550100&"));
            assert!(body.contains(field));
        }
        assert!(
            driver
                .request(message(Content::Text {
                    body: &"é".repeat(1601),
                    report: None,
                }))
                .is_none()
        );
        assert!(
            driver
                .request(message(Content::Call {
                    code: &"1".repeat(1100)
                }))
                .is_none()
        );
    }
    #[test]
    fn callback_only_where_twilio_can_call() {
        for (url, sent) in [
            ("https://sign.example.org/signing/texts/1", true),
            ("https://sign.example.org:8443/signing/texts/1", true),
            ("http://127.0.0.1:8080/signing/texts/1", false),
            ("https://127.0.0.1/signing/texts/1", false),
            ("https://localhost/signing/texts/1", false),
            ("https://my_sign.example.org/signing/texts/1", false),
        ] {
            let content = Content::Text {
                body: "x",
                report: Some(url),
            };
            let request = driver().request(message(content)).unwrap().build().unwrap();
            let body = request.body().unwrap().as_bytes().unwrap();
            let given = url::form_urlencoded::parse(body).find(|f| f.0 == "StatusCallback");
            assert_eq!(given.map(|f| f.1 == url), sent.then_some(true), "{url}");
        }
    }
    // The signatures were made with another program.
    #[test]
    fn reports() {
        let url = "https://sign.example.org/signing/texts/1";
        let failed =
            "To=%2B14155550101&MessageStatus=undelivered&ErrorCode=30005&AccountSid=ACtest";
        let read = |url: &str, signature: &str, body: &str| {
            let mut headers = HeaderMap::new();
            headers.insert("x-twilio-signature", signature.parse().unwrap());
            driver().read_report(url, &headers, body.as_bytes())
        };
        let undelivered = Ok(Report::Undelivered {
            why: Refusal::NoSuchNumber,
            code: Some("30005".into()),
        });
        let good = "Fj2lVqcWJl2WXs7Rt5ObbUNfawQ=";
        assert_eq!(read(url, good, failed), undelivered);
        assert_eq!(
            read(
                url,
                "Ma4pOx2HWm/qaDCZMjhj8EC/qwY=",
                "MessageStatus=delivered&AccountSid=ACtest"
            ),
            Ok(Report::Other)
        );
        // With and without a port.
        for (url, signature) in [
            (
                "https://sign.example.org:8443/a",
                "waTtS0j/lm4DSC3QRzKB5CNGk9Y=",
            ),
            (
                "https://sign.example.org:8443/a",
                "zyIwAkExqAaq/mkIWuPuTFNC5n0=",
            ),
            (url, "d1Nqlsr0ytQV0BdjQRmJaoWZWqk="),
        ] {
            assert_eq!(read(url, signature, failed), undelivered, "{url}");
        }
        for (url, signature, body) in [
            ("https://sign.example.org/signing/texts/2", good, failed),
            (url, "", failed),
            (url, "???", failed),
            (url, good, "MessageStatus=undelivered"),
            (url, "Ma4pOx2HWm/qaDCZMjhj8EC/qwY=", failed),
        ] {
            assert_eq!(read(url, signature, body), Err(BadReport::Denied));
        }
        let none = driver().read_report(url, &HeaderMap::new(), failed.as_bytes());
        assert_eq!(none, Err(BadReport::Denied));
        let mut twice = HeaderMap::new();
        for _ in 0..2 {
            twice.append("x-twilio-signature", good.parse().unwrap());
        }
        let twice = driver().read_report(url, &twice, failed.as_bytes());
        assert_eq!(twice, Err(BadReport::Denied));
    }
    #[tokio::test]
    async fn twilio_server() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for status in [0, 201, 302, 400, 429, 503] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let driver = driver().with_base(format!("http://{}", listener.local_addr().unwrap()));
            let server = async {
                let (mut socket, _) = listener.accept().await.unwrap();
                drop(listener);
                let mut received = Vec::new();
                while !received.ends_with(b"Body=hello") {
                    assert_ne!(socket.read_buf(&mut received).await.unwrap(), 0);
                }
                if status != 0 {
                    let body = r#"{"code":21610,"message":"private"}"#;
                    let response = format!(
                        "HTTP/1.1 {status} Test\r\nLocation: /again\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                }
            };
            let send = driver.send(message(Content::Text {
                body: "hello",
                report: None,
            }));
            let (_, outcome) = tokio::join!(server, send);
            assert_eq!(
                outcome,
                match status {
                    201 => Outcome::Taken,
                    400 => Outcome::Refused {
                        why: Refusal::OptedOut,
                        code: Some("21610".into())
                    },
                    429 => Outcome::Busy,
                    _ => Outcome::InDoubt,
                }
            );
        }
    }

    /// Twilio's public page on sending templates: the address with its channel, the
    /// template and its values as JSON, and no `Body`.
    #[test]
    fn whatsapp_forms() {
        let sid = |n: u32| format!("HX{n:032x}");
        let whatsapp =
            serde_json::from_value(serde_json::json!({"from":"+14155550199","templates":{
            "invitation":sid(1),"reminder":sid(2),"warning":sid(3),
            "completed":sid(4),"voided":sid(5),"declined":sid(6)}}))
            .unwrap();
        let token = Secret("private".into());
        let service = Some("MGtest");
        let driver = Twilio::new("ACtest", token, None, service, false, Some(&whatsapp)).unwrap();
        let link = "https://sign.example.org/signing/e/a?b=c";
        use crate::Notice::*;
        for (notice, n, values) in [
            (
                Invitation(link),
                1,
                r#"{"1":"Nord & Süd","2":"signing/e/a?b=c"}"#,
            ),
            (
                Reminder(link),
                2,
                r#"{"1":"Nord & Süd","2":"signing/e/a?b=c"}"#,
            ),
            (
                Warning(link),
                3,
                r#"{"1":"Nord & Süd","2":"signing/e/a?b=c"}"#,
            ),
            (
                Completed(link),
                4,
                r#"{"1":"Nord & Süd","2":"signing/e/a?b=c"}"#,
            ),
            (Voided, 5, r#"{"1":"Nord & Süd"}"#),
            (Declined, 6, r#"{"1":"Nord & Süd"}"#),
        ] {
            let report = "https://sign.example.org/signing/texts/1";
            let content = Content::Whatsapp {
                template: notice.template(),
                name: "Nord & Süd",
                link: notice.link(),
                body: "unused",
                report: Some(report),
            };
            let request = driver.request(message(content)).unwrap().build().unwrap();
            assert_eq!(
                request.url().as_str(),
                format!("{BASE}/ACtest/Messages.json")
            );
            let body = request.body().unwrap().as_bytes().unwrap();
            let form: Vec<(String, String)> =
                url::form_urlencoded::parse(body).into_owned().collect();
            let want = [
                ("To", "whatsapp:+14155550101"),
                ("From", "whatsapp:+14155550199"),
                ("ContentSid", &sid(n)),
                ("ContentVariables", values),
                ("StatusCallback", report),
            ];
            assert_eq!(form, want.map(|(k, v)| (k.to_owned(), v.to_owned())));
        }
        assert_eq!(after_host("https://sign.example.org"), None);
        assert_eq!(after_host("https://sign.example.org/"), None);
        for code in [63003, 63024] {
            assert!(meaning(Some(code)) == Refusal::NoSuchNumber);
        }
    }
}
