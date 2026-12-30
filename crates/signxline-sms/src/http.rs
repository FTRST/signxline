//! The operator's adapter and the transport shared with Twilio.
use crate::{Message, Outcome, Provider, Refusal, SmsConfigError};
use reqwest::{Certificate, Client, RequestBuilder, Url, header::HeaderValue};
use std::time::Duration;

pub(crate) fn client() -> Result<Client, SmsConfigError> {
    let mut store = rustls::RootCertStore::empty();
    let roots = rustls_native_certs::load_native_certs()
        .certs
        .into_iter()
        .filter(|cert| store.add(cert.clone()).is_ok())
        .filter_map(|cert| Certificate::from_der(&cert).ok())
        .collect::<Vec<_>>();
    Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .tls_certs_only(roots)
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| SmsConfigError("driver could not start its HTTP client"))
}

pub(crate) struct Http {
    pub client: Client,
    pub url: Url,
    pub auth: HeaderValue,
    pub calls: bool,
}

#[async_trait::async_trait]
impl Provider for Http {
    fn supports_calls(&self) -> bool {
        self.calls
    }
    async fn send(&self, message: Message<'_>) -> Outcome {
        let request = self.request(&message);
        deliver(request, false).await
    }
}

pub(crate) async fn deliver(request: RequestBuilder, twilio: bool) -> Outcome {
    let reply = match request.send().await {
        Ok(reply) => reply,
        Err(e) if e.is_connect() => return Outcome::Busy,
        Err(_) => return Outcome::InDoubt,
    };
    answer(reply, twilio).await
}

async fn answer(mut reply: reqwest::Response, twilio: bool) -> Outcome {
    match reply.status().as_u16() {
        200..=299 => return Outcome::Taken,
        429 => return Outcome::Busy,
        503 if !twilio => return Outcome::Busy,
        400..=499 => {}
        _ => return Outcome::InDoubt,
    }
    // A refusal stands even if its explanation is missing or cut short.
    let mut bytes = Vec::new();
    while bytes.len() < 65536 {
        match reply.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= 65536 - bytes.len() => {
                bytes.extend_from_slice(&chunk)
            }
            Ok(None) => break,
            _ => return Outcome::refused(),
        }
    }
    if twilio {
        return crate::twilio::refusal(&bytes);
    }
    #[derive(serde::Deserialize)]
    struct Error {
        reason: Option<String>,
        code: Option<String>,
    }
    let Ok(error) = serde_json::from_slice::<Error>(&bytes) else {
        return Outcome::refused();
    };
    let why = match error.reason.as_deref() {
        Some("opted_out") => Refusal::OptedOut,
        Some("no_such_number") => Refusal::NoSuchNumber,
        _ => Refusal::Other,
    };
    let code = error
        .code
        .map(|s| {
            s.chars()
                .filter(char::is_ascii_alphanumeric)
                .take(40)
                .collect::<String>()
        })
        .filter(|s| !s.is_empty());
    Outcome::Refused { why, code }
}

impl Http {
    fn request(&self, message: &Message<'_>) -> RequestBuilder {
        self.client
            .post(self.url.clone())
            .header("Authorization", self.auth.clone())
            .header("Idempotency-Key", message.id.to_string())
            .json(&message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Content;
    use uuid::Uuid;

    async fn result(status: u16, body: &str, twilio: bool) -> Outcome {
        let response = hyper::Response::builder()
            .status(status)
            .body(body.to_owned())
            .unwrap();
        answer(response.into(), twilio).await
    }

    #[tokio::test]
    async fn status_and_refusal() {
        for twilio in [true, false] {
            for (status, want) in [
                (201, Outcome::Taken),
                (302, Outcome::InDoubt),
                (429, Outcome::Busy),
                (500, Outcome::InDoubt),
                (400, Outcome::refused()),
            ] {
                assert_eq!(result(status, "", twilio).await, want);
            }
            assert_eq!(
                result(503, "", twilio).await,
                if twilio {
                    Outcome::InDoubt
                } else {
                    Outcome::Busy
                }
            );
        }
        for (code, why) in [
            (21211, Refusal::NoSuchNumber),
            (21614, Refusal::NoSuchNumber),
            (21610, Refusal::OptedOut),
            (123, Refusal::Other),
        ] {
            let body = format!(r#"{{"message":"private","code":{code}}}"#);
            assert_eq!(
                result(400, &body, true).await,
                Outcome::Refused {
                    why,
                    code: Some(code.to_string())
                }
            );
        }
        let body = format!(
            r#"{{"reason":"no_such_number","code":"{}"}}"#,
            "Z-".repeat(60)
        );
        assert_eq!(
            result(422, &body, false).await,
            Outcome::Refused {
                why: Refusal::NoSuchNumber,
                code: Some("Z".repeat(40))
            }
        );
        assert_eq!(
            result(400, &format!("{}{body}", " ".repeat(65536)), false).await,
            Outcome::refused()
        );
    }

    #[test]
    fn adapter_call() {
        let http = Http {
            url: "https://example.org".parse().unwrap(),
            auth: HeaderValue::from_static("Bearer private"),
            calls: true,
            client: client().unwrap(),
        };
        let id = Uuid::new_v4();
        let request = http
            .request(&Message {
                id,
                to: "+14155550100",
                content: Content::Call { code: "012345" },
            })
            .build()
            .unwrap();
        assert_eq!(request.headers()["Authorization"], "Bearer private");
        assert_eq!(request.headers()["Idempotency-Key"], id.to_string());
        let body = request.body().unwrap().as_bytes().unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(body).unwrap(),
            serde_json::json!({"id":id,"to":"+14155550100","kind":"call","code":"012345"})
        );
    }
}
