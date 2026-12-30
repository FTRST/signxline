//! Twilio's messages and calls.
use crate::{Content, Message, Outcome, Provider, Refusal, SmsConfigError, http, words};
use signxline_core::Secret;
const BASE: &str = "https://api.twilio.com/2010-04-01/Accounts";
pub(crate) struct Twilio {
    client: reqwest::Client,
    base: String,
    account: String,
    token: Secret,
    sender: (&'static str, String),
    calls: bool,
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
    ) -> Result<Self, SmsConfigError> {
        if !sid(account, "AC") {
            return Err(SmsConfigError("account_sid must start with AC"));
        }
        let sender = match (from, service) {
            (Some(n), None)
                if n.starts_with('+')
                    && n[1..].bytes().all(|b| b.is_ascii_digit())
                    && phonenumber::parse(None, n).is_ok_and(|p| {
                        phonenumber::is_valid(&p)
                            && p.format().mode(phonenumber::Mode::E164).to_string() == n
                    }) =>
            {
                ("From", n.into())
            }
            (None, Some(s)) if !calls && sid(s, "MG") => ("MessagingServiceSid", s.into()),
            _ => {
                return Err(SmsConfigError(
                    "from needs an international number, or use messaging_service (MG) for texts alone",
                ));
            }
        };
        Ok(Self {
            client: http::client()?,
            base: BASE.into(),
            account: account.into(),
            token,
            sender,
            calls,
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
    async fn send(&self, message: Message<'_>) -> Outcome {
        let Some(request) = self.request(message) else {
            return Outcome::refused();
        };
        http::deliver(request, true).await
    }
}

pub(crate) fn refusal(bytes: &[u8]) -> Outcome {
    #[derive(serde::Deserialize)]
    struct Error {
        code: u64,
    }
    let code = serde_json::from_slice::<Error>(bytes).ok().map(|e| e.code);
    let why = match code {
        Some(21610) => Refusal::OptedOut,
        Some(21211 | 21614) => Refusal::NoSuchNumber,
        _ => Refusal::Other,
    };
    Outcome::Refused {
        why,
        code: code.map(|n| n.to_string()),
    }
}

impl Twilio {
    fn request(&self, message: Message<'_>) -> Option<reqwest::RequestBuilder> {
        let xml;
        let (path, key, value, limit) = match message.content {
            Content::Text { body } => ("Messages", "Body", body, 1600),
            Content::Call { code } => {
                xml = words::twiml(code);
                ("Calls", "Twiml", xml.as_str(), 4000)
            }
        };
        if value.chars().count() > limit {
            return None;
        }
        let request = self
            .client
            .post(format!("{}/{}/{path}.json", self.base, self.account))
            .basic_auth(&self.account, Some(self.token.expose()))
            .form(&[
                ("To", message.to),
                (self.sender.0, self.sender.1.as_str()),
                (key, value),
            ]);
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
            (Content::Text { body: "a & b" }, "Messages", "Body=a+%26+b"),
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
                    body: &"é".repeat(1601)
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
            let send = driver.send(message(Content::Text { body: "hello" }));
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
}
