use super::{Claims, ClientAuth, Expect, Oidc, jwks::Keys};
use crate::Clock;
use reqwest::{RequestBuilder, Response};
use serde::Deserialize;
use std::sync::{Arc, Mutex};
use time::{Duration, OffsetDateTime};
use tokio::{
    sync::watch,
    time::{Instant, timeout, timeout_at},
};
use url::{Host, Url, form_urlencoded};

#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
pub enum OidcError {
    #[error("metadata")]
    Metadata,
    #[error("keys")]
    Keys,
    #[error("token")]
    Token,
    #[error("id token ({0})")]
    IdToken(&'static str),
    #[error("deadline")]
    Late,
    #[error("client secret")]
    Secret,
}
pub struct Ask<'a> {
    pub state: &'a str,
    pub nonce: &'a str,
    pub challenge: &'a str,
    pub prompt_login: bool,
}
pub struct Tokens {
    pub(super) id_token: String,
}
/// The token endpoint's answer. The access token must be there but isn't used.
#[derive(Deserialize)]
struct Answer {
    id_token: String,
    access_token: String,
    token_type: String,
    error: Option<serde::de::IgnoredAny>,
}
pub struct Metadata {
    authorization: Url,
    token: Url,
    keys: Url,
    pub iss_required: bool,
}

pub(super) fn endpoint(raw: &str, dev: bool) -> Result<Url, OidcError> {
    let url = Url::parse(raw).map_err(|_| OidcError::Metadata)?;
    let local = match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain("localhost")) => true,
        _ => false,
    };
    if url.fragment().is_some()
        || url.password().is_some()
        || !url.username().is_empty()
        || !(url.scheme() == "https" || dev && local && url.scheme() == "http")
    {
        return Err(OidcError::Metadata);
    }
    Ok(url)
}
type Outcome<T> = Result<Arc<T>, OidcError>;
struct Cache<T> {
    saved: Option<(OffsetDateTime, Arc<T>)>,
    failed: Option<(OffsetDateTime, OidcError)>,
    refresh: Option<OffsetDateTime>,
    flight: Option<watch::Receiver<Option<Outcome<T>>>>,
}
impl<T: Send + Sync + 'static> Cache<T> {
    fn new() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            saved: None,
            failed: None,
            refresh: None,
            flight: None,
        }))
    }
    // The worker owns the fetch. Each generation has its own result channel
    // so a late waiter cannot see the next generation's result.
    async fn get(
        cache: &Arc<Mutex<Self>>,
        clock: Arc<dyn Clock>,
        refresh: impl Fn(&T) -> bool + Send + 'static,
        fetch: impl Future<Output = Result<T, OidcError>> + Send + 'static,
    ) -> Outcome<T> {
        let mut rx = {
            let mut state = cache.lock().unwrap();
            let now = clock.now();
            // A fetch that panicked leaves a closed channel. It is no fetch.
            if let Some(rx) = &state.flight
                && rx.has_changed().is_ok()
            {
                rx.clone()
            } else {
                let mut forced = false;
                if let Some((at, value)) = &state.saved
                    && now - *at < Duration::HOUR
                {
                    if !refresh(value) {
                        return Ok(value.clone());
                    }
                    forced = true;
                }
                if let Some((at, error)) = state.failed
                    && now - at < Duration::seconds(5)
                {
                    return Err(error);
                }
                if forced {
                    if state.refresh.is_some_and(|at| now - at < Duration::MINUTE) {
                        return Ok(state.saved.as_ref().unwrap().1.clone());
                    }
                    state.refresh = Some(now);
                }
                let (tx, rx) = watch::channel(None);
                state.flight = Some(rx.clone());
                let cache = cache.clone();
                tokio::spawn(async move {
                    let result = fetch.await.map(Arc::new);
                    let mut state = cache.lock().unwrap();
                    match &result {
                        Ok(value) => {
                            // An initial fetch that also missed this ID counts toward
                            // the same minute as a forced refresh.
                            if !forced && refresh(value) {
                                state.refresh = Some(now);
                            }
                            state.saved = Some((clock.now(), value.clone()));
                            state.failed = None;
                        }
                        Err(e) => state.failed = Some((clock.now(), *e)),
                    }
                    state.flight = None;
                    tx.send_replace(Some(result));
                });
                rx
            }
        };
        rx.changed().await.map_err(|_| OidcError::Late)?;
        rx.borrow_and_update().clone().ok_or(OidcError::Late)?
    }
}
#[derive(Clone)]
pub struct Client {
    pub(super) config: Arc<Oidc>,
    pub(super) clock: Arc<dyn Clock>,
    http: reqwest::Client,
    metadata: Arc<Mutex<Cache<Metadata>>>,
    keys: Arc<Mutex<Cache<Keys>>>,
    #[cfg(any(test, all(feature = "oidc-testing", debug_assertions)))]
    pub(super) provider: Option<super::testing::Provider>,
}
pub(super) fn direct(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    builder
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
}
impl Client {
    pub fn new(config: Arc<Oidc>, clock: Arc<dyn Clock>) -> Result<Self, OidcError> {
        let mut http = direct(reqwest::Client::builder()).tls_certs_merge(config.ca.clone());
        if let Some(private) = config.guard {
            http = http
                .dns_resolver(signxline_connect::client::guarded_resolver(private))
                .pool_max_idle_per_host(0);
        }
        let http = http.build().map_err(|_| OidcError::Metadata)?;
        Ok(Self {
            config,
            clock,
            http,
            metadata: Cache::new(),
            keys: Cache::new(),
            #[cfg(any(test, all(feature = "oidc-testing", debug_assertions)))]
            provider: None,
        })
    }
    async fn read(&self, builder: RequestBuilder, error: OidcError) -> Result<Vec<u8>, OidcError> {
        timeout(std::time::Duration::from_secs(10), async {
            let request = builder.build().map_err(|_| error)?;
            // The resolver never sees a host that is an address.
            if let Some(private) = self.config.guard {
                signxline_connect::guard::check_url(request.url().as_str(), private)
                    .map_err(|_| error)?;
            }
            #[cfg(any(test, all(feature = "oidc-testing", debug_assertions)))]
            if let Some(p) = &self.provider {
                return bounded(p.respond(request).await, error).await;
            }
            let response = self.http.execute(request).await.map_err(|_| error)?;
            bounded(response, error).await
        })
        .await
        .map_err(|_| OidcError::Late)?
    }
    pub async fn metadata(&self) -> Outcome<Metadata> {
        let c = self.clone();
        Cache::get(&self.metadata, self.clock.clone(), |_| false, async move {
            #[derive(Deserialize)]
            struct Discovery {
                issuer: String,
                authorization_endpoint: String,
                token_endpoint: String,
                jwks_uri: String,
                #[serde(default)]
                authorization_response_iss_parameter_supported: bool,
            }
            let issuer = &c.config.issuer;
            let url = format!(
                "{}/.well-known/openid-configuration",
                issuer.strip_suffix('/').unwrap_or(issuer)
            );
            let body = c.read(c.http.get(url), OidcError::Metadata).await?;
            let d: Discovery = serde_json::from_slice(&body).map_err(|_| OidcError::Metadata)?;
            if d.issuer != *issuer {
                return Err(OidcError::Metadata);
            }
            let dev = c.config.dev;
            Ok(Metadata {
                authorization: endpoint(&d.authorization_endpoint, dev)?,
                token: endpoint(&d.token_endpoint, dev)?,
                keys: endpoint(&d.jwks_uri, dev)?,
                iss_required: d.authorization_response_iss_parameter_supported,
            })
        })
        .await
    }
    pub(super) async fn keys(&self, kid: Option<&str>) -> Outcome<Keys> {
        let c = self.clone();
        let kid = kid.map(str::to_owned);
        Cache::get(
            &self.keys,
            self.clock.clone(),
            move |k| kid.is_some() && k.select(kid.as_deref()).is_none(),
            async move {
                let url = c.metadata().await?.keys.clone();
                Keys::parse(&c.read(c.http.get(url), OidcError::Keys).await?)
            },
        )
        .await
    }
    pub async fn authorize_url(&self, ask: &Ask<'_>) -> Result<Url, OidcError> {
        let mut url = self.metadata().await?.authorization.clone();
        url.query_pairs_mut().extend_pairs([
            ("client_id", self.config.client_id.as_str()),
            ("redirect_uri", self.config.callback.as_str()),
            ("response_type", "code"),
            ("scope", "openid email"),
            ("state", ask.state),
            ("nonce", ask.nonce),
            ("code_challenge", ask.challenge),
            ("code_challenge_method", "S256"),
        ]);
        if ask.prompt_login {
            url.query_pairs_mut()
                .extend_pairs([("prompt", "login"), ("max_age", "0")]);
        }
        Ok(url)
    }
    pub async fn exchange(&self, code: &str, verifier: &str) -> Result<Tokens, OidcError> {
        let mut req = self.http.post(self.metadata().await?.token.clone());
        let id = self.config.client_id.as_str();
        let secret = self.config.client_secret.expose();
        let encoded = {
            let mut form = form_urlencoded::Serializer::new(String::new());
            form.extend_pairs([
                ("grant_type", "authorization_code"),
                ("code", code),
                ("code_verifier", verifier),
                ("redirect_uri", self.config.callback.as_str()),
            ]);
            match self.config.client_auth {
                ClientAuth::Basic => {
                    let encode =
                        |s: &str| form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
                    req = req.basic_auth(encode(id), Some(encode(secret)));
                }
                ClientAuth::Post => {
                    form.append_pair("client_id", id)
                        .append_pair("client_secret", secret);
                }
            }
            form.finish()
        };
        let body = self
            .read(
                req.header("content-type", "application/x-www-form-urlencoded")
                    .body(encoded),
                OidcError::Token,
            )
            .await?;
        let answer: Answer = serde_json::from_slice(&body).map_err(|_| OidcError::Token)?;
        if answer.error.is_some()
            || answer.access_token.is_empty()
            || !answer.token_type.eq_ignore_ascii_case("bearer")
        {
            return Err(OidcError::Token);
        }
        Ok(Tokens {
            id_token: answer.id_token,
        })
    }
    /// Task 4 supplies a deadline measured from callback entry, including
    /// checks and the attempt claim. Dropping a waiter leaves shared work alive.
    pub async fn redeem(
        &self,
        deadline: Instant,
        code: &str,
        verifier: &str,
        expect: &Expect<'_>,
    ) -> Result<Claims, OidcError> {
        let now = Instant::now();
        if deadline <= now {
            return Err(OidcError::Late);
        }
        let deadline = deadline.min(now + std::time::Duration::from_secs(20));
        timeout_at(deadline, async {
            let tokens = self.exchange(code, verifier).await?;
            let claims = self.claims(&tokens, expect).await?;
            if Instant::now() >= deadline {
                return Err(OidcError::Late);
            }
            Ok(claims)
        })
        .await
        .map_err(|_| OidcError::Late)?
    }
}
pub(super) async fn bounded(response: Response, error: OidcError) -> Result<Vec<u8>, OidcError> {
    if !response.status().is_success() {
        return Err(error);
    }
    read_chunks(response, Response::chunk, error).await
}

pub(super) async fn read_chunks<T>(
    mut source: T,
    mut next: impl AsyncFnMut(&mut T) -> Result<Option<axum::body::Bytes>, reqwest::Error>,
    error: OidcError,
) -> Result<Vec<u8>, OidcError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = next(&mut source).await.map_err(|_| error)? {
        if chunk.len() > 256 * 1024 - bytes.len() {
            return Err(error);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_fetch_that_panics_does_not_block_the_next() {
        let cache = Cache::<u8>::new();
        let clock: Arc<dyn Clock> = Arc::new(crate::SystemClock);
        let broken = async { panic!("on purpose") };
        let first = Cache::get(&cache, clock.clone(), |_| false, broken).await;
        assert_eq!(first.unwrap_err(), OidcError::Late);
        let second = Cache::get(&cache, clock, |_| false, async { Ok(7) }).await;
        assert_eq!(*second.unwrap(), 7);
    }
}
