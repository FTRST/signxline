//! Keep the destination and the bearer together. Callers supply only a path.
use super::{Address, Error, Secret, Zeroizing};
use crate::commands::Limit;
use bytes::Bytes;
use http_body::{Body, Frame, SizeHint};
use reqwest::{Client, Method, RequestBuilder, Response};
use serde::Deserialize;
use std::{
    convert::Infallible,
    pin::Pin,
    sync::{Arc, LazyLock},
    task::{Context, Poll},
    time::Duration,
};
use tokio::{sync::Notify, time::timeout};

pub const JSON: usize = 4 << 20;
pub const PDF: usize = 256 << 20;

#[derive(Debug, PartialEq, Eq)]
pub enum Delivery {
    NotSent,
    Lost,
    Answered,
    ConfirmedRefusal,
}
#[derive(Debug)]
pub struct Failure(pub Error, pub Delivery);
impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Self(e, Delivery::NotSent)
    }
}

/// The page can call a command without end, and a server can fail as often.
const MAX_REPORTS: u64 = 100;

pub fn report(operation: &'static str, error: &Error) {
    static LIMIT: LazyLock<Limit> = LazyLock::new(|| Limit::new("server failures", MAX_REPORTS));
    #[cfg(test)]
    crate::log::testing::install();
    // The tests of one process share the limit.
    if !cfg!(test) && !LIMIT.allows() {
        return;
    }
    tracing::warn!("{operation} failed: {error:?}");
}

pub fn status(code: u16, retry: Option<u64>, body: &[u8]) -> Error {
    #[derive(Deserialize)]
    struct Refusal {
        #[serde(rename = "errorCode")]
        code: String,
    }
    match code {
        401 => Error::LoggedOut,
        403 => Error::NotAllowed,
        413 => Error::TooLarge,
        429 | 503 => Error::Busy { seconds: retry },
        400..=599 => match serde_json::from_slice::<Refusal>(body) {
            Ok(Refusal { code })
                if (1..=64).contains(&code.len())
                    && code
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') =>
            {
                Error::Refused { code }
            }
            _ => Error::Unexpected,
        },
        _ => Error::Unexpected,
    }
}

fn network(e: reqwest::Error) -> Failure {
    use std::error::Error as _;
    let mut cause = e.source();
    let mut tls = false;
    while let Some(c) = cause {
        tls |= c
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::InvalidData)
            || c.to_string().contains("certificate");
        cause = c.source();
    }
    Failure(
        if tls {
            Error::Untrusted
        } else if e.is_builder() {
            Error::Unexpected
        } else {
            Error::Offline
        },
        if e.is_connect() || e.is_builder() {
            Delivery::NotSent
        } else {
            Delivery::Lost
        },
    )
}

/// A body that tells of each part it hands over. The limit of reqwest for silence also
/// counts while a body is sent, so it would end every long upload.
struct Upload {
    rest: Bytes,
    moved: Arc<Notify>,
}
const PART: usize = 64 << 10;
impl Body for Upload {
    type Data = Bytes;
    type Error = Infallible;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        if self.rest.is_empty() {
            return Poll::Ready(None);
        }
        let end = self.rest.len().min(PART);
        self.moved.notify_one();
        Poll::Ready(Some(Ok(Frame::data(self.rest.split_to(end)))))
    }
    fn is_end_stream(&self) -> bool {
        self.rest.is_empty()
    }
    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.rest.len() as u64)
    }
}

const SILENT: Failure = Failure(Error::Offline, Delivery::Lost);

/// Waits for `work` as long as it isn't silent for `silence`: each part moved starts
/// that time again.
async fn while_moving<T>(
    silence: Duration,
    moved: &Notify,
    work: impl Future<Output = T>,
) -> Result<T, Failure> {
    let mut work = std::pin::pin!(work);
    loop {
        let step = super::login::first(async { Some((&mut work).await) }, async {
            moved.notified().await;
            None
        });
        if let Some(done) = timeout(silence, step).await.map_err(|_| SILENT)? {
            return Ok(done);
        }
    }
}

pub struct Http {
    remote: Client,
    /// For plain HTTP, which only goes to this computer: a proxy must not see it.
    local: Client,
    silence: Duration,
}
pub struct Answer {
    pub bytes: Zeroizing<Vec<u8>>,
    pub code: u16,
    pub pdf: bool,
}
impl Http {
    pub fn new(connect: Duration, silence: Duration) -> Result<Self, Error> {
        let builder = || {
            Client::builder()
                .user_agent(concat!("signxline-desktop/", env!("CARGO_PKG_VERSION")))
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .connect_timeout(connect)
        };
        Ok(Self {
            remote: builder().build().map_err(|_| Error::Unexpected)?,
            local: builder()
                .no_proxy()
                .build()
                .map_err(|_| Error::Unexpected)?,
            silence,
        })
    }

    fn client(&self, url: &url::Url) -> &Client {
        if url.scheme() == "http" {
            &self.local
        } else {
            &self.remote
        }
    }

    pub async fn token(
        &self,
        server: &Address,
        fields: &[(&str, &str)],
    ) -> Result<Answer, Failure> {
        self.form(server, "/oauth/token", fields).await
    }

    /// Asks the server to end the login a refresh token belongs to (RFC 7009).
    pub async fn revoke(
        &self,
        server: &Address,
        fields: &[(&str, &str)],
    ) -> Result<Answer, Failure> {
        self.form(server, "/oauth/revoke", fields).await
    }

    async fn form(
        &self,
        server: &Address,
        path: &str,
        fields: &[(&str, &str)],
    ) -> Result<Answer, Failure> {
        // Give the encoded form straight to reqwest. Reserve for percent encoding
        // so it never has to move a partly written token.
        let capacity = fields
            .iter()
            .map(|(k, v)| 3 * (k.len() + v.len()) + 2)
            .sum();
        let body = url::form_urlencoded::Serializer::new(String::with_capacity(capacity))
            .extend_pairs(fields)
            .finish();
        let url = server.path(path);
        let request = self
            .client(&url)
            .post(url)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body);
        self.send(request, &Notify::new(), JSON, true).await
    }

    pub async fn bearer(
        &self,
        server: &Address,
        token: &Secret,
        method: Method,
        path: &str,
        body: Option<Bytes>,
        limit: usize,
    ) -> Result<Answer, Failure> {
        let (path, query) = path
            .split_once('?')
            .map_or((path, None), |(p, q)| (p, Some(q)));
        let mut url = server.path(path);
        url.set_query(query);
        let mut request = self
            .client(&url)
            .request(method, url)
            .bearer_auth(token.as_str());
        let moved = Arc::new(Notify::new());
        if let Some(rest) = body {
            let moved = moved.clone();
            request = request
                .header("content-type", "application/json")
                .body(reqwest::Body::wrap(Upload { rest, moved }));
        }
        self.send(request, &moved, limit, false).await
    }

    async fn send(
        &self,
        request: RequestBuilder,
        moved: &Notify,
        limit: usize,
        token: bool,
    ) -> Result<Answer, Failure> {
        let result = async {
            let response = while_moving(self.silence, moved, request.send())
                .await?
                .map_err(network)?;
            read(response, self.silence, limit, token).await
        }
        .await;
        if let Err(Failure(e, _)) = &result {
            report(if token { "token" } else { "request" }, e);
        }
        result
    }
}

// Only status/code pairs the envelope update route can return. A proxy
// can also answer with JSON. Unknown pairs must never enable a fresh send.
fn signxline_refusal(status: u16, body: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Reply {
        #[serde(rename = "errorCode")]
        code: String,
        message: String,
    }
    let Ok(reply) = serde_json::from_slice::<Reply>(body) else {
        return false;
    };
    !reply.message.is_empty()
        && matches!(
            (status, reply.code.as_str()),
            (
                400,
                "ENVELOPE_INVALID_STATUS"
                    | "ENVELOPE_DOES_NOT_EXIST"
                    | "ENVELOPE_IS_INCOMPLETE"
                    | "ENVELOPE_HAS_DUPLICATE_RECIPIENTS"
                    | "INVALID_REQUEST_PARAMETER"
                    | "INVALID_REQUEST_BODY"
                    | "ACCOUNT_NOT_AUTHORIZED_FOR_ENVELOPE"
                    | "ACCOUNT_LACKS_PERMISSIONS"
                    | "ENVELOPE_ALLOWANCE_EXCEEDED"
                    | "DOCUMENT_DOES_NOT_EXIST"
                    | "NO_DOCUMENT_RECEIVED"
                    | "UNABLE_TO_LOAD_DOCUMENT"
                    | "PDF_VALIDATION_FAILED"
                    | "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT"
                    | "INVALID_USERNAME_FOR_RECIPIENT"
                    | "NOT_IMPLEMENTED_IN_THIS_RELEASE"
                    | "ANCHOR_TAB_STRING_NOT_FOUND"
                    | "ANCHOR_TAG_PROCESSING_FAILURE"
                    | "WORKFLOW_UPDATE_NOT_ALLOWED"
                    | "STORAGE_LIMIT_EXCEEDED"
            ) | (401, "USER_AUTHENTICATION_FAILED")
                | (403, "USER_LACKS_PERMISSIONS" | "ACCOUNT_SUSPENDED")
                | (404, "RESOURCE_NOT_FOUND")
                | (413, "REQUEST_TOO_LARGE")
                | (415, "INVALID_REQUEST_BODY")
                | (
                    429,
                    "HOURLY_APIINVOCATION_LIMIT_EXCEEDED" | "BURST_APIINVOCATION_LIMIT_EXCEEDED"
                )
        )
}

async fn read(
    mut response: Response,
    silence: Duration,
    limit: usize,
    token: bool,
) -> Result<Answer, Failure> {
    let code = response.status().as_u16();
    let ok = response.status().is_success();
    let limit = if ok { limit } else { JSON };
    if response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
        .is_some_and(|n| n > limit as u64)
    {
        return Err(Failure(Error::TooLarge, Delivery::Lost));
    }
    let retry = response
        .headers()
        .get("retry-after")
        .and_then(|s| s.to_str().ok()?.parse().ok());
    let pdf = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| {
            s.split(';')
                .next()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/pdf"))
        });
    // Growing a token buffer would leave its old allocation unwiped.
    let mut bytes = Zeroizing::new(Vec::with_capacity(if token { limit } else { 0 }));
    while let Some(chunk) = timeout(silence, response.chunk())
        .await
        .map_err(|_| SILENT)?
        .map_err(network)?
    {
        if chunk.len() > limit - bytes.len() {
            return Err(Failure(Error::TooLarge, Delivery::Lost));
        }
        bytes.extend_from_slice(&chunk);
    }
    if !ok {
        #[derive(Deserialize)]
        struct OAuth<'a> {
            error: &'a str,
        }
        let error = if token
            && matches!(code, 400 | 401)
            && serde_json::from_slice::<OAuth>(&bytes)
                .is_ok_and(|v| matches!(v.error, "invalid_grant" | "invalid_client"))
        {
            Error::LoggedOut
        } else if token && code == 401 {
            Error::Unexpected
        } else {
            status(code, retry, &bytes)
        };
        let confirmed = !token && signxline_refusal(code, &bytes);
        return Err(Failure(
            error,
            if confirmed {
                Delivery::ConfirmedRefusal
            } else {
                Delivery::Answered
            },
        ));
    }
    Ok(Answer { bytes, code, pdf })
}

#[cfg(test)]
mod tests {
    use super::*;
    const SILENCE: Duration = Duration::from_secs(600);

    /// Without a socket, because the paused clock doesn't wait for one.
    #[tokio::test(start_paused = true)]
    async fn an_upload_may_take_long_but_not_stop() {
        let silence = Duration::from_secs(60);
        for (pause, ends) in [(59, true), (61, false)] {
            let moved = Notify::new();
            let work = async {
                for _ in 0..10 {
                    tokio::time::sleep(Duration::from_secs(pause)).await;
                    moved.notify_one();
                }
            };
            let result = while_moving(silence, &moved, work).await;
            assert_eq!(result.is_ok(), ends);
        }
    }

    #[test]
    fn an_upload_is_whole_and_tells_of_each_part() {
        let moved = Arc::new(Notify::new());
        let content: Vec<u8> = (0..PART + 7).map(|n| n as u8).collect();
        let mut body = Upload {
            rest: content.clone().into(),
            moved: moved.clone(),
        };
        assert_eq!(body.size_hint().exact(), Some(content.len() as u64));
        let mut context = Context::from_waker(std::task::Waker::noop());
        let mut got = Vec::new();
        while let Poll::Ready(Some(Ok(frame))) = Pin::new(&mut body).poll_frame(&mut context) {
            got.extend_from_slice(&frame.into_data().unwrap());
            assert!(
                std::pin::pin!(moved.notified())
                    .poll(&mut context)
                    .is_ready()
            );
        }
        assert!(got == content && body.is_end_stream());
    }

    fn response(code: u16, body: &str) -> Response {
        tauri::http::Response::builder()
            .status(code)
            .header("retry-after", "42")
            .body(body.to_owned())
            .unwrap()
            .into()
    }

    #[tokio::test]
    async fn limits_and_refusals() {
        let body = br#"{"errorCode":"ENVELOPE_INVALID_STATUS","message":"private"}"#;
        assert!(signxline_refusal(400, body));
        for code in [403, 408, 500, 502, 503] {
            assert!(!signxline_refusal(code, body));
        }
        assert!(!signxline_refusal(
            400,
            br#"{"errorCode":"PROXY","message":"bad"}"#
        ));
        assert_eq!(PDF, 256 * 1024 * 1024);
        let big: Response = tauri::http::Response::builder()
            .status(200)
            .header("content-length", (PDF + 1).to_string())
            .body(reqwest::Body::from("%PDF-"))
            .unwrap()
            .into();
        assert!(matches!(
            read(big, SILENCE, PDF, false).await,
            Err(Failure(Error::TooLarge, _))
        ));

        for (code, body, token, expected) in [
            (400, r#"{"error":"invalid_grant"}"#, true, Error::LoggedOut),
            (401, r#"{"error":"invalid_client"}"#, true, Error::LoggedOut),
            (401, "unknown", true, Error::Unexpected),
            (500, r#"{"error":"invalid_grant"}"#, true, Error::Unexpected),
            (403, "", false, Error::NotAllowed),
            (413, "", false, Error::TooLarge),
            (429, "", false, Error::Busy { seconds: Some(42) }),
            (503, "", false, Error::Busy { seconds: Some(42) }),
            (
                400,
                r#"{"errorCode":"INVALID_ID","message":"private"}"#,
                false,
                Error::Refused {
                    code: "INVALID_ID".into(),
                },
            ),
        ] {
            assert!(
                matches!(read(response(code,body),SILENCE,JSON,token).await,Err(Failure(e,Delivery::Answered|Delivery::ConfirmedRefusal)) if e==expected)
            );
        }
        assert!(read(response(200, "1234"), SILENCE, 4, false).await.is_ok());
        assert!(matches!(
            read(response(200, "12345"), SILENCE, 4, false).await,
            Err(Failure(Error::TooLarge, _))
        ));
    }
}
