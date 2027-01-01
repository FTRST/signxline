//! The browser hands back a code. Only the app has the verifier to use it.
use super::{
    client::{Answer, Http, JSON},
    *,
};
use base64::prelude::*;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    future::poll_fn,
    pin::pin,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinSet,
    time::timeout,
};
use url::Url;

pub type Browser = Arc<dyn Fn(Url) -> Result<(), Error> + Send + Sync>;
pub struct Settings {
    pub ports: Vec<u16>,
    pub wait: Duration,
    pub request: Duration,
    pub open: Browser,
    pub now: fn() -> Instant,
    /// Whether disconnecting asks the server to revoke the refresh token.
    /// Off in tests whose server addresses go nowhere.
    pub revoke: bool,
}
impl Settings {
    pub fn new(open: Browser) -> Self {
        Self {
            ports: vec![47811, 47812, 47813],
            wait: Duration::from_secs(600),
            request: Duration::from_secs(10),
            open,
            now: Instant::now,
            revoke: true,
        }
    }
}

pub async fn first<T>(a: impl Future<Output = T>, b: impl Future<Output = T>) -> T {
    let mut a = pin!(a);
    let mut b = pin!(b);
    poll_fn(|cx| match a.as_mut().poll(cx) {
        std::task::Poll::Pending => b.as_mut().poll(cx),
        ready => ready,
    })
    .await
}

type Callback = Option<Result<Secret, Error>>;
pub(super) fn parse(request: &str, host: &str, state: &str) -> (u16, Callback) {
    let mut lines = request.split("\r\n");
    let mut parts = lines.next().unwrap_or_default().split(' ');
    let method = parts.next();
    let target = parts.next().unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if method != Some("GET") || path != "/callback" {
        return (404, None);
    }
    let mut hosts = lines
        .filter_map(|line| line.split_once(':'))
        .filter(|(k, _)| k.trim().eq_ignore_ascii_case("host"));
    if hosts.next().map(|(_, v)| v.trim()) != Some(host) || hosts.next().is_some() {
        return (400, None);
    }
    let mut fields = HashMap::new();
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        if fields.insert(k, v).is_some() {
            return (400, None);
        }
    }
    if fields.get("state").map(|s| s.as_ref()) != Some(state) {
        return (400, None);
    }
    match fields.remove("code") {
        Some(code) if !code.is_empty() && !fields.contains_key("error") => {
            (200, Some(Ok(Secret::new(code.into_owned()))))
        }
        _ => (400, Some(Err(Error::Denied))),
    }
}

async fn callback(mut socket: TcpStream, host: String, state: String, limit: Duration) -> Callback {
    let mut buf = Zeroizing::new([0u8; 8192]);
    let mut used = 0;
    let deadline = tokio::time::Instant::now() + limit;
    let (status, result) = loop {
        if used == buf.len() {
            break (400, None);
        }
        let n = tokio::time::timeout_at(deadline, socket.read(&mut buf[used..]))
            .await
            .ok()?
            .ok()?;
        if n == 0 {
            return None;
        }
        used += n;
        if let Ok(s) = std::str::from_utf8(&buf[..used])
            && let Some((head, _)) = s.split_once("\r\n\r\n")
        {
            break parse(head, &host, &state);
        }
    };
    let (reason, text) = match status {
        200 => ("OK", "The browser has handed the login to the app."),
        404 => ("Not Found", "Not found."),
        _ => ("Bad Request", "The login could not be handed to the app."),
    };
    let page = format!(
        "HTTP/1.1 {status} {reason}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n{text}"
    );
    let _ = tokio::time::timeout_at(deadline, socket.write_all(page.as_bytes())).await;
    result
}

async fn listen(
    listener: TcpListener,
    host: String,
    state: String,
    limit: Duration,
) -> Result<Secret, Error> {
    let mut tasks = JoinSet::new();
    loop {
        let full = tasks.len() >= 8;
        let empty = tasks.is_empty();
        enum Event {
            Done(Callback),
            Socket(TcpStream),
        }
        let next = async {
            if empty {
                std::future::pending::<()>().await;
            }
            Ok(Event::Done(
                tasks.join_next().await.and_then(Result::ok).flatten(),
            ))
        };
        let incoming = async {
            if full {
                std::future::pending::<()>().await;
            }
            listener
                .accept()
                .await
                .map(|(s, _)| Event::Socket(s))
                .map_err(|_| Error::Ports)
        };
        match first(next, incoming).await? {
            Event::Done(Some(answer)) => return answer,
            Event::Done(None) => (),
            Event::Socket(s) => {
                tasks.spawn(callback(s, host.clone(), state.clone(), limit));
            }
        }
    }
}

#[derive(Deserialize)]
pub struct Info {
    /// The user's ID on the server.
    pub sub: UserId,
    pub name: String,
    pub email: String,
    pub accounts: Vec<Account>,
}
#[derive(Deserialize)]
pub struct Account {
    pub account_id: AccountId,
    pub account_name: String,
    pub base_uri: String,
}

pub struct Tokens {
    pub access: Secret,
    pub refresh: Secret,
    pub expires: Instant,
}
pub fn tokens(answer: Answer, now: Instant) -> Result<Tokens, Error> {
    #[derive(Deserialize)]
    struct Grant<'a> {
        access_token: &'a str,
        refresh_token: &'a str,
        expires_in: u64,
        token_type: &'a str,
    }
    let g: Grant = serde_json::from_slice(&answer.bytes).map_err(|_| Error::Unexpected)?;
    if g.access_token.is_empty()
        || g.refresh_token.is_empty()
        || !g.token_type.eq_ignore_ascii_case("bearer")
    {
        return Err(Error::Unexpected);
    }
    Ok(Tokens {
        access: Secret::new(g.access_token.into()),
        refresh: Secret::new(g.refresh_token.into()),
        expires: now
            .checked_add(Duration::from_secs(g.expires_in))
            .ok_or(Error::Unexpected)?,
    })
}

pub async fn info(http: &Http, server: &Address, access: &Secret) -> Result<Info, Error> {
    let answer = http
        .bearer(
            server,
            access,
            reqwest::Method::GET,
            "/oauth/userinfo",
            None,
            JSON,
        )
        .await
        .map_err(|e| e.0)?;
    let info: Info = serde_json::from_slice(&answer.bytes).map_err(|_| Error::Unexpected)?;
    if info.accounts.is_empty() {
        return Err(Error::NoAccount);
    }
    for a in &info.accounts {
        server.rest(&a.base_uri)?;
    }
    Ok(info)
}

pub struct Login {
    pub server: Address,
    pub key: IntegrationKeyId,
    pub tokens: Tokens,
    pub info: Info,
}
pub async fn run(
    settings: &Settings,
    http: &Http,
    server: Address,
    key: IntegrationKeyId,
) -> Result<Login, Error> {
    let mut bound = None;
    for port in &settings.ports {
        if let Ok(socket) = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, *port)).await {
            bound = Some(socket);
            break;
        }
    }
    let listener = bound.ok_or(Error::Ports)?;
    let host = listener.local_addr().map_err(|_| Error::Ports)?.to_string();
    let redirect = format!("http://{host}/callback");
    let random = || BASE64_URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
    let state = random();
    let verifier = Secret::new(random());
    let challenge = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut url = server.path("/oauth/auth");
    url.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("scope", "signature"),
        ("client_id", &key.to_string()),
        ("redirect_uri", &redirect),
        ("state", &state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);
    let open = settings.open.clone();
    let code = timeout(settings.wait, async {
        tokio::task::spawn_blocking(move || open(url))
            .await
            .map_err(|_| Error::Browser)??;
        listen(listener, host, state, settings.request).await
    })
    .await
    .map_err(|_| Error::Timeout)??;
    let now = (settings.now)();
    let answer = http
        .token(
            &server,
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("client_id", &key.to_string()),
                ("code_verifier", &verifier),
                ("redirect_uri", &redirect),
            ],
        )
        .await
        .map_err(|e| e.0)?;
    let tokens = tokens(answer, now)?;
    let info = info(http, &server, &tokens.access).await?;
    Ok(Login {
        server,
        key,
        tokens,
        info,
    })
}
