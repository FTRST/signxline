//! TLS on the API listener (spec §8.1): rustls with the `aws-lc-rs`
//! provider, TLS 1.2 and 1.3 only, ALPN `h2` and `http/1.1`, and an accept
//! loop over `tokio-rustls` and `hyper-util`, since `axum::serve` takes no
//! TLS. The loop caps the connections served at once and closes a
//! connection that stays idle, so that idle clients cannot use up the
//! process's open files.

use std::convert::Infallible;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail};
use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderValue, Request, header};
use hyper::body::{Body as HttpBody, Bytes, Frame, Incoming, SizeHint};
use hyper::service::Service as _;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use hyper_util::service::TowerToHyperService;
use rustls::pki_types::pem::{self, PemObject};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

use crate::config::TlsConfig;

/// The `Strict-Transport-Security` value on every TLS response: one year.
pub const HSTS: &str = "max-age=31536000";

/// How long a client has to finish the TLS handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long an HTTP/1 client has to send a request's headers.
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// How often an idle HTTP/2 connection is pinged, and how long the answer
/// may take before the connection is closed.
const H2_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(30);
const H2_KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long requests in flight get after shutdown, as the jobs get.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(30);

/// How often, at most, the log says that the connection limit is reached.
const LIMIT_WARN_INTERVAL: Duration = Duration::from_secs(60);

/// The limits of the TLS accept loop, from `server.max_connections` and
/// `server.idle_timeout_secs`.
#[derive(Clone, Copy, Debug)]
pub struct ConnLimits {
    /// The most connections served at once, handshakes included. Further
    /// clients wait in the listen queue.
    pub max_connections: u32,
    /// How long a connection may stay open with no request in flight.
    pub idle_timeout: Duration,
}

impl ConnLimits {
    /// The limits `server` sets.
    pub fn from_config(server: &crate::config::ServerConfig) -> Self {
        ConnLimits {
            max_connections: server.max_connections,
            idle_timeout: Duration::from_secs(server.idle_timeout_secs),
        }
    }
}

/// The server side of TLS from `tls`'s PEM files: TLS 1.3 and 1.2 only, no
/// client certificates, ALPN `h2` and `http/1.1`. A file that cannot be
/// read or used gives an error that names its path (never its content).
pub fn server_config(tls: &TlsConfig) -> anyhow::Result<Arc<rustls::ServerConfig>> {
    let certs = read_certs(&tls.cert_file)?;
    let key = read_key(&tls.key_file)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|e| anyhow!("cannot set up TLS: {e}"))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| {
            anyhow!(
                "the TLS certificate file {} and key file {} cannot be used together: {e}",
                tls.cert_file.display(),
                tls.key_file.display()
            )
        })?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// The certificates of a PEM file, the server's own first.
fn read_certs(path: &Path) -> anyhow::Result<Vec<CertificateDer<'static>>> {
    let certs = CertificateDer::pem_file_iter(path)
        .and_then(|items| items.collect::<Result<Vec<_>, _>>())
        .map_err(|e| {
            anyhow!(
                "cannot read the TLS certificate file {}: {}",
                path.display(),
                reason(&e)
            )
        })?;
    if certs.is_empty() {
        bail!(
            "the TLS certificate file {} holds no certificate (a PEM \"BEGIN CERTIFICATE\" section)",
            path.display()
        );
    }
    Ok(certs)
}

/// The private key of a PEM file (PKCS#8, PKCS#1 or SEC1).
fn read_key(path: &Path) -> anyhow::Result<PrivateKeyDer<'static>> {
    PrivateKeyDer::from_pem_file(path).map_err(|e| {
        anyhow!(
            "cannot read the TLS key file {}: {}",
            path.display(),
            reason(&e)
        )
    })
}

/// Why a PEM file could not be read, without any of its content: only an
/// I/O error's own text is passed on.
fn reason(e: &pem::Error) -> String {
    match e {
        pem::Error::Io(io) => io.to_string(),
        pem::Error::NoItemsFound => "it holds no PEM section of the expected kind".to_owned(),
        _ => "it is not a usable PEM file".to_owned(),
    }
}

/// Serves `router` over TLS on `listener` until `shutdown` is cancelled.
///
/// At most `limits.max_connections` connections are served at once: the
/// loop takes a permit before it accepts, and each connection's task holds
/// it until the connection ends, so further clients wait in the listen
/// queue instead of using up the process's open files. Each connection runs
/// in its own task: the handshake (at most 10 s, so a client that sends
/// nothing never holds up the accept loop), then HTTP/1 or HTTP/2. A
/// connection with no request in flight for `limits.idle_timeout` is closed
/// (for HTTP/2 with a GOAWAY). Each request gets `ConnectInfo(peer)`; each
/// response gets `Strict-Transport-Security`. On shutdown the loop stops
/// accepting and requests in flight finish, as `axum::serve`'s graceful
/// shutdown lets them on the plain path: the loop waits until every
/// connection's task has returned its permit, which includes handshakes
/// under way. The wait is bounded by 30 s, as for the jobs.
pub async fn serve_tls(
    listener: TcpListener,
    config: Arc<rustls::ServerConfig>,
    router: Router,
    shutdown: CancellationToken,
    limits: ConnLimits,
) -> anyhow::Result<()> {
    let acceptor = TlsAcceptor::from(config);
    let permits = Arc::new(Semaphore::new(limits.max_connections as usize));
    let mut last_limit_warn: Option<Instant> = None;
    loop {
        let permit = tokio::select! {
            _ = shutdown.cancelled() => break,
            permit = permits.clone().acquire_owned() => {
                permit.expect("the connection semaphore is never closed")
            }
        };
        if permits.available_permits() == 0
            && last_limit_warn.is_none_or(|at| at.elapsed() >= LIMIT_WARN_INTERVAL)
        {
            tracing::warn!(
                max_connections = limits.max_connections,
                "the connection limit (server.max_connections) is reached; \
                 further clients wait until a connection ends"
            );
            last_limit_warn = Some(Instant::now());
        }
        let (tcp, peer) = tokio::select! {
            _ = shutdown.cancelled() => break,
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(e) => {
                    // Such as too many open files: one connection's
                    // failure never ends the loop. The pause keeps it
                    // from spinning while the error lasts. The permit
                    // goes back as the loop goes round.
                    tracing::warn!(error = %e, "accepting a connection failed");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
        };
        let acceptor = acceptor.clone();
        let router = router.clone();
        let shutdown = shutdown.clone();
        let idle_timeout = limits.idle_timeout;
        tokio::spawn(async move {
            // Held until the task ends, however it ends; the drain after
            // the loop waits for it.
            let _permit = permit;
            let stream = match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await {
                Ok(Ok(stream)) => stream,
                Ok(Err(e)) => {
                    tracing::debug!(peer = %peer, error = %e, "TLS handshake failed");
                    return;
                }
                Err(_) => {
                    tracing::debug!(peer = %peer, "TLS handshake timed out");
                    return;
                }
            };
            // The number of requests in flight on this connection: a
            // request counts from when it reaches the service until its
            // response body is sent in full or dropped.
            let (in_flight_tx, in_flight) = watch::channel(0usize);
            let in_flight_tx = Arc::new(in_flight_tx);
            let router = TowerToHyperService::new(router);
            let service = hyper::service::service_fn(move |mut req: Request<Incoming>| {
                let guard = InFlight::start(&in_flight_tx);
                req.extensions_mut().insert(ConnectInfo(peer));
                let response = router.call(req);
                async move {
                    let mut res = response.await?;
                    res.headers_mut().insert(
                        header::STRICT_TRANSPORT_SECURITY,
                        HeaderValue::from_static(HSTS),
                    );
                    Ok::<_, Infallible>(res.map(|inner| GuardedBody {
                        inner,
                        _guard: guard,
                    }))
                }
            });
            let mut builder = Builder::new(TokioExecutor::new());
            builder
                .http1()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_READ_TIMEOUT);
            // HTTP/2 has no header timeout: pings find a peer that is gone
            // and close its connection. A peer that answers them is closed
            // by the idle timeout below once no request is in flight, and
            // the permit caps how many such connections exist at once.
            builder
                .http2()
                .timer(TokioTimer::new())
                .keep_alive_interval(H2_KEEP_ALIVE_INTERVAL)
                .keep_alive_timeout(H2_KEEP_ALIVE_TIMEOUT);
            let conn = builder.serve_connection(TokioIo::new(stream), service);
            tokio::pin!(conn);
            let idle = idle_for(in_flight.clone(), idle_timeout);
            tokio::pin!(idle);
            // Once closing, the connection finishes the requests in flight
            // and ends; the shutdown branch does not start it again.
            let mut closing = false;
            loop {
                tokio::select! {
                    result = conn.as_mut() => {
                        if let Err(e) = result {
                            tracing::debug!(
                                peer = %peer,
                                error = %e,
                                "connection ended with an error"
                            );
                        }
                        break;
                    }
                    _ = shutdown.cancelled(), if !closing => {
                        closing = true;
                        conn.as_mut().graceful_shutdown();
                        // A whole timeout from now before the drop below,
                        // so hyper has time to close the connection itself.
                        idle.set(idle_for(in_flight.clone(), idle_timeout));
                    }
                    _ = idle.as_mut() => {
                        if closing {
                            // Asked to close, yet still open and idle a
                            // whole timeout later: hyper keeps reading a
                            // request head it has begun (until the 10 s
                            // header-read timeout), and a switch from
                            // HTTP/1 to HTTP/2 would drop the request to
                            // close. The connection is dropped.
                            tracing::debug!(peer = %peer, "dropping an idle connection");
                            break;
                        }
                        tracing::debug!(peer = %peer, "closing an idle connection");
                        closing = true;
                        conn.as_mut().graceful_shutdown();
                        idle.set(idle_for(in_flight.clone(), idle_timeout));
                    }
                }
            }
        });
    }
    drop(listener);
    // Every connection's task holds a permit until it ends, so all of them
    // back means every handshake and request in flight has finished.
    if tokio::time::timeout(DRAIN_TIMEOUT, permits.acquire_many(limits.max_connections))
        .await
        .is_err()
    {
        tracing::warn!("requests still in flight after 30 s; shutting down without them");
    }
    Ok(())
}

/// Returns once the connection has had no request in flight for `timeout`
/// in a row; never returns while one is in flight.
async fn idle_for(mut in_flight: watch::Receiver<usize>, timeout: Duration) {
    loop {
        let open = in_flight.wait_for(|n| *n == 0).await.is_ok();
        if !open {
            // Every sender is gone, so the connection is ending anyway.
            return std::future::pending().await;
        }
        match tokio::time::timeout(timeout, in_flight.changed()).await {
            Err(_) => return,
            Ok(Ok(())) => continue,
            Ok(Err(_)) => return std::future::pending().await,
        }
    }
}

/// One request in flight on a connection: counted when made, uncounted
/// when dropped.
struct InFlight(Arc<watch::Sender<usize>>);

impl InFlight {
    fn start(count: &Arc<watch::Sender<usize>>) -> Self {
        count.send_modify(|n| *n += 1);
        InFlight(count.clone())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n = n.saturating_sub(1));
    }
}

/// A response body that keeps its request counted as in flight until the
/// body is sent in full or dropped. Frames, the end of the stream and the
/// size hint (so `Content-Length`) are the inner body's own.
struct GuardedBody {
    inner: Body,
    _guard: InFlight,
}

impl HttpBody for GuardedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        // `axum::body::Body` is `Unpin`, and so is this type.
        Pin::new(&mut self.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}
