//! The client that posts messages (spec §7.5), behind the address guard
//! (§7.7).
//!
//! The URL is checked before every request ([`check_url`]). A host name is
//! looked up by the client's own resolver, which refuses it if any address it
//! has is not allowed, and the connection goes to one of the addresses it
//! checked: there is no second lookup to answer differently. Redirects are
//! not followed and proxies not used, since either would go around both. Nor
//! is the operating system asked to verify certificates: on macOS and Windows
//! it can fetch the URLs that a receiver's certificate names.

use std::error::Error;
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use reqwest::Certificate;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::CONTENT_TYPE;
use reqwest::redirect::Policy;
use rustls::RootCertStore;

use crate::config::ConnectConfig;
use crate::guard::{allowed, check_url};
use crate::sign::{header_name, signature};

/// What became of one attempt. No text in it repeats the URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Attempt {
    /// Answered with this 2xx status.
    Delivered(u16),
    /// Anything else that may go better next time.
    Failed { status: Option<u16>, error: String },
    /// The target is not allowed; no request was made.
    Refused,
}

/// `last_error` of a refused target.
pub const NOT_ALLOWED: &str = "target not allowed";

/// Looks a host name up.
pub type Lookup = Arc<dyn Fn(String) -> LookupFuture + Send + Sync>;
pub type LookupFuture = Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>>;

/// The operating system's lookup.
fn system_lookup() -> Lookup {
    Arc::new(|name| {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            Ok(found.map(|addr| addr.ip()).collect())
        })
    })
}

#[derive(thiserror::Error, Debug)]
#[error("{NOT_ALLOWED}")]
struct NotAllowed;

/// For other clients that call what a customer names: the system's lookup, and
/// unless `allow_private`, no name with an address that isn't public.
pub fn guarded_resolver(allow_private: bool) -> impl Resolve + 'static {
    GuardedResolver {
        lookup: system_lookup(),
        allow_private,
    }
}

/// Refuses a name with any address that is not allowed.
struct GuardedResolver {
    lookup: Lookup,
    allow_private: bool,
}

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let found = (self.lookup)(name.as_str().to_owned());
        let allow_private = self.allow_private;
        Box::pin(async move {
            let found = found.await?;
            if !allow_private && !found.iter().all(|ip| allowed(*ip)) {
                return Err(NotAllowed.into());
            }
            // Port 0 stands for the URL's.
            let addrs: Addrs = Box::new(found.into_iter().map(|ip| SocketAddr::new(ip, 0)));
            Ok(addrs)
        })
    }
}

/// The system's root certificates. Ones that do not parse are left out;
/// without any, no `https` receiver can be reached, which is logged here.
fn system_roots() -> Vec<Certificate> {
    let mut store = RootCertStore::empty();
    let found = rustls_native_certs::load_native_certs();
    let roots: Vec<_> = found
        .certs
        .into_iter()
        .filter(|cert| store.add(cert.clone()).is_ok())
        .filter_map(|cert| Certificate::from_der(&cert).ok())
        .collect();
    if roots.is_empty() {
        tracing::warn!(
            errors = ?found.errors,
            "no root certificates on this system: webhooks to https receivers will fail"
        );
    }
    roots
}

/// Posts messages to receivers. Each goes over a connection of its own.
#[derive(Clone)]
pub struct Client {
    receiver: Option<Receiver>,
    http: reqwest::Client,
    allow_private: bool,
}

type Receiver = Arc<dyn Fn(reqwest::Request) -> Attempt + Send + Sync>;
impl Client {
    /// Capture the final signed request in process for delivery tests.
    pub fn with_receiver(
        mut self,
        receiver: impl Fn(reqwest::Request) -> Attempt + Send + Sync + 'static,
    ) -> Self {
        self.receiver = Some(Arc::new(receiver));
        self
    }
    pub fn new(config: &ConnectConfig) -> Result<Client, reqwest::Error> {
        Client::with_lookup(config, system_lookup())
    }

    /// [`Client::new`] with another way to look names up, for tests.
    pub fn with_lookup(config: &ConnectConfig, lookup: Lookup) -> Result<Client, reqwest::Error> {
        let allow_private = config.allow_private_targets;
        let http = reqwest::Client::builder()
            .user_agent(concat!("signxline-connect/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(config.timeout_secs))
            .redirect(Policy::none())
            .no_proxy()
            .tls_certs_only(system_roots())
            // Senders choose the receivers: idle connections to ever new ones
            // would add up until the process has no file left to open.
            .pool_max_idle_per_host(0)
            .https_only(!allow_private)
            .dns_resolver(GuardedResolver {
                lookup,
                allow_private,
            })
            .build()?;
        Ok(Client {
            receiver: None,
            http,
            allow_private,
        })
    }

    /// Posts `body` to `url` with a signature for each of `secrets`, in
    /// order. The answer's body is not read.
    pub async fn post(&self, url: &str, body: Vec<u8>, secrets: &[Vec<u8>]) -> Attempt {
        let Ok(url) = check_url(url, self.allow_private) else {
            return Attempt::Refused;
        };
        let mut request = self.http.post(url).header(CONTENT_TYPE, "application/json");
        for (secret, index) in secrets.iter().zip(1..) {
            request = request.header(header_name(index), signature(secret, &body));
        }
        let request = request.body(body);
        if let Some(receiver) = &self.receiver {
            return request.build().map_or(Attempt::Refused, |r| receiver(r));
        }
        match request.send().await {
            Ok(answer) if answer.status().is_success() => {
                Attempt::Delivered(answer.status().as_u16())
            }
            Ok(answer) => {
                let status = answer.status().as_u16();
                Attempt::Failed {
                    status: Some(status),
                    error: format!("answered {status}"),
                }
            }
            Err(e) if is_not_allowed(&e) => Attempt::Refused,
            // The error's own text holds the URL.
            Err(e) => Attempt::Failed {
                status: None,
                error: if e.is_timeout() {
                    "timed out"
                } else if e.is_connect() {
                    "could not connect"
                } else {
                    "the request failed"
                }
                .to_owned(),
            },
        }
    }
}

fn is_not_allowed(e: &reqwest::Error) -> bool {
    let mut cause = e.source();
    while let Some(e) = cause {
        if e.is::<NotAllowed>() {
            return true;
        }
        cause = e.source();
    }
    false
}
