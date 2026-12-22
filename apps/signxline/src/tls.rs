//! TLS on the API listener (spec §8.1): rustls with the `aws-lc-rs`
//! provider, TLS 1.2 and 1.3 only, ALPN `h2` and `http/1.1`, and an accept
//! loop over `tokio-rustls` and `hyper-util`, since `axum::serve` takes no
//! TLS. The loop caps the connections served at once and closes a
//! connection that stays idle, so that idle clients cannot use up the
//! process's open files; it also bounds how long a request body may stall
//! and how long one request may stay in flight.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail};
use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderValue, Request, Response, StatusCode, Version, header};
use hyper::body::{Body as HttpBody, Bytes, Frame, Incoming, SizeHint};
use hyper::service::Service as _;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use hyper_util::service::TowerToHyperService;
use rustls::pki_types::pem::{self, PemObject};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};
use tokio::time::Sleep;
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

/// HTTP/2 limits, set here at hyper's own defaults so that a later hyper
/// cannot loosen them unseen: the largest request head (16 KiB), the most
/// streams open at once on one connection (200), and the most streams a
/// client may reset before they are served (20) or make the server reset
/// (1024) before the connection is closed.
const H2_MAX_HEADER_LIST_SIZE: u32 = 16 * 1024;
const H2_MAX_CONCURRENT_STREAMS: u32 = 200;
const H2_MAX_PENDING_ACCEPT_RESET_STREAMS: usize = 20;
const H2_MAX_LOCAL_ERROR_RESET_STREAMS: usize = 1024;

/// The largest piece of a response body handed to hyper at once. A request
/// counts as in flight until hyper takes the last piece, and hyper takes
/// one only when it has room, so a client that stops reading leaves at most
/// hyper's own buffer and one such piece unsent and uncounted.
const RESPONSE_CHUNK: usize = 16 * 1024;

/// How long requests in flight get after shutdown, as the jobs get.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(30);

/// How often, at most, the log says that the connection limit is reached.
const LIMIT_WARN_INTERVAL: Duration = Duration::from_secs(60);

/// The limits of the TLS accept loop, from `server.max_connections`,
/// `server.idle_timeout_secs`, `server.request_body_timeout_secs` and
/// `server.request_timeout_secs`.
#[derive(Clone, Copy, Debug)]
pub struct ConnLimits {
    /// The most connections served at once, handshakes included. Further
    /// clients wait in the listen queue.
    pub max_connections: u32,
    /// How long a connection may stay open with no request in flight.
    pub idle_timeout: Duration,
    /// How long a request body may make its handler wait for its next
    /// part, with no part of any other body read on the connection either,
    /// before the request gets `408 Request Timeout`.
    pub body_timeout: Duration,
    /// How long one request may stay in flight, until its response body is
    /// sent in full or dropped, before its connection is dropped.
    pub request_timeout: Duration,
}

impl ConnLimits {
    /// The limits `server` sets.
    pub fn from_config(server: &crate::config::ServerConfig) -> Self {
        ConnLimits {
            max_connections: server.max_connections,
            idle_timeout: Duration::from_secs(server.idle_timeout_secs),
            body_timeout: Duration::from_secs(server.request_body_timeout_secs),
            request_timeout: Duration::from_secs(server.request_timeout_secs),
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
/// (for HTTP/2 with a GOAWAY). A request body that makes its handler wait
/// `limits.body_timeout` for its next part, while no other body on the
/// connection moves either, fails, and an error response to that request
/// gets the status `408 Request Timeout`. A connection with a request
/// in flight for `limits.request_timeout` is dropped, with every request on
/// it. Each request gets `ConnectInfo(peer)`; each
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
        let body_timeout = limits.body_timeout;
        let request_timeout = limits.request_timeout;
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
            // The requests in flight on this connection, each with when it
            // started: a request counts from when it reaches the service
            // until its response body is sent in full or dropped.
            let (in_flight_tx, in_flight) = watch::channel(Starts::new());
            let in_flight_tx = Arc::new(in_flight_tx);
            let next_id = Arc::new(AtomicU64::new(0));
            let progress = Progress::default();
            let router = TowerToHyperService::new(router);
            let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                let guard = InFlight::start(&in_flight_tx, &next_id);
                let stalled = Arc::new(AtomicBool::new(false));
                let http1 = req.version() != Version::HTTP_2;
                let mut req = req.map(|inner| {
                    Body::new(StallBody::new(
                        inner,
                        body_timeout,
                        stalled.clone(),
                        progress.clone(),
                    ))
                });
                req.extensions_mut().insert(ConnectInfo(peer));
                let response = router.call(req);
                async move {
                    let mut res = response.await?;
                    // The body stalled and the handler failed: say why. A
                    // handler that got past the stall keeps its answer. The
                    // error's body and headers (`x-request-id`) stay.
                    if stalled.load(Ordering::Acquire)
                        && (res.status().is_client_error() || res.status().is_server_error())
                    {
                        mark_request_timeout(&mut res, http1);
                    }
                    res.headers_mut().insert(
                        header::STRICT_TRANSPORT_SECURITY,
                        HeaderValue::from_static(HSTS),
                    );
                    Ok::<_, Infallible>(res.map(|inner| GuardedBody {
                        inner,
                        rest: Bytes::new(),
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
            // A stream whose head never completes never reaches the service,
            // so it is not in flight and the idle timeout closes a
            // connection that holds nothing else.
            builder
                .http2()
                .timer(TokioTimer::new())
                .keep_alive_interval(H2_KEEP_ALIVE_INTERVAL)
                .keep_alive_timeout(H2_KEEP_ALIVE_TIMEOUT)
                .max_header_list_size(H2_MAX_HEADER_LIST_SIZE)
                .max_concurrent_streams(H2_MAX_CONCURRENT_STREAMS)
                .max_pending_accept_reset_streams(H2_MAX_PENDING_ACCEPT_RESET_STREAMS)
                .max_local_error_reset_streams(H2_MAX_LOCAL_ERROR_RESET_STREAMS);
            let conn = builder.serve_connection(TokioIo::new(stream), service);
            tokio::pin!(conn);
            let idle = idle_for(in_flight.clone(), idle_timeout);
            tokio::pin!(idle);
            let overdue = overdue(in_flight.clone(), request_timeout);
            tokio::pin!(overdue);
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
                    _ = overdue.as_mut() => {
                        // A response may have begun, so there is no answer
                        // to give: the connection is dropped.
                        tracing::debug!(
                            peer = %peer,
                            "dropping a connection with a request in flight past \
                             server.request_timeout_secs"
                        );
                        break;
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
async fn idle_for(mut in_flight: watch::Receiver<Starts>, timeout: Duration) {
    loop {
        let open = in_flight.wait_for(|starts| starts.is_empty()).await.is_ok();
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

/// Returns once a request has been in flight for `timeout`: when the
/// oldest request in flight started `timeout` ago. Looks again whenever a
/// request starts or ends; never returns while none is in flight, or for a
/// `timeout` too large to add to an instant.
async fn overdue(mut in_flight: watch::Receiver<Starts>, timeout: Duration) {
    loop {
        // Ids rise with time, so the first entry is the oldest.
        let deadline = in_flight
            .borrow_and_update()
            .values()
            .next()
            .and_then(|start| start.checked_add(timeout));
        let changed = match deadline {
            Some(deadline) => tokio::select! {
                _ = tokio::time::sleep_until(deadline) => return,
                changed = in_flight.changed() => changed,
            },
            None => in_flight.changed().await,
        };
        if changed.is_err() {
            // Every sender is gone, so the connection is ending anyway.
            return std::future::pending().await;
        }
    }
}

/// The requests in flight on one connection: id to when it started.
type Starts = BTreeMap<u64, tokio::time::Instant>;

/// One request in flight on a connection: entered when made, removed when
/// dropped.
struct InFlight {
    starts: Arc<watch::Sender<Starts>>,
    id: u64,
}

impl InFlight {
    fn start(starts: &Arc<watch::Sender<Starts>>, next_id: &AtomicU64) -> Self {
        let id = next_id.fetch_add(1, Ordering::Relaxed);
        let now = tokio::time::Instant::now();
        starts.send_modify(|starts| {
            starts.insert(id, now);
        });
        InFlight {
            starts: starts.clone(),
            id,
        }
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.starts.send_modify(|starts| {
            starts.remove(&self.id);
        });
    }
}

/// Makes a handler's error answer to a request whose body stalled a `408`;
/// on HTTP/1 also `Connection: close`, which HTTP/2 does not allow.
fn mark_request_timeout(res: &mut Response<Body>, http1: bool) {
    *res.status_mut() = StatusCode::REQUEST_TIMEOUT;
    if http1 {
        res.headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
}

/// When a part of any request body was last read on one connection. HTTP/2
/// streams share the connection's bandwidth, so one body may wait while
/// another arrives.
#[derive(Clone, Default)]
struct Progress(Arc<Mutex<Option<tokio::time::Instant>>>);

impl Progress {
    fn mark(&self) {
        *self.0.lock().expect("never poisoned") = Some(tokio::time::Instant::now());
    }

    /// `timeout` after the last part read, if that is still to come.
    fn deadline(&self, timeout: Duration) -> Option<tokio::time::Instant> {
        let last = *self.0.lock().expect("never poisoned");
        last.and_then(|at| at.checked_add(timeout))
            .filter(|at| *at > tokio::time::Instant::now())
    }
}

/// A request body that fails when its handler waits `timeout` for its next
/// part. Only waiting counts: the timer starts when a read finds nothing
/// ready and stops with the next frame, so a handler that reads late or
/// slowly is never cut off, nor is a body that keeps arriving, nor one that
/// waits while another body on the connection is being read. On the
/// stall it sets `stalled`, yields one error and then ends; it never reads
/// the connection again.
struct StallBody {
    inner: Incoming,
    timeout: Duration,
    waiting: Option<Pin<Box<Sleep>>>,
    stalled: Arc<AtomicBool>,
    progress: Progress,
    ended: bool,
}

impl StallBody {
    fn new(
        inner: Incoming,
        timeout: Duration,
        stalled: Arc<AtomicBool>,
        progress: Progress,
    ) -> Self {
        StallBody {
            inner,
            timeout,
            waiting: None,
            stalled,
            progress,
            ended: false,
        }
    }
}

impl HttpBody for StallBody {
    type Data = Bytes;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        // `Incoming` is `Unpin`, and so is this type.
        let this = &mut *self;
        if this.ended {
            return Poll::Ready(None);
        }
        if let Poll::Ready(frame) = Pin::new(&mut this.inner).poll_frame(cx) {
            this.waiting = None;
            if matches!(frame, Some(Ok(_))) {
                this.progress.mark();
            }
            return Poll::Ready(frame.map(|frame| frame.map_err(Into::into)));
        }
        let timeout = this.timeout;
        // Made and polled here, after the body said `Pending`, so that the
        // timer will wake this task.
        let waiting = this
            .waiting
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(timeout)));
        while waiting.as_mut().poll(cx).is_ready() {
            if let Some(deadline) = this.progress.deadline(timeout) {
                waiting.as_mut().reset(deadline);
                continue;
            }
            this.waiting = None;
            this.ended = true;
            this.stalled.store(true, Ordering::Release);
            return Poll::Ready(Some(Err(
                "the request body stalled (server.request_body_timeout_secs)".into(),
            )));
        }
        Poll::Pending
    }

    fn is_end_stream(&self) -> bool {
        self.ended || self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        if self.ended {
            SizeHint::with_exact(0)
        } else {
            self.inner.size_hint()
        }
    }
}

/// A response body that keeps its request counted as in flight until the
/// body is sent in full or dropped. Data goes out in pieces of at most
/// `RESPONSE_CHUNK`: handed over whole, a large body would end the count
/// while the client had read none of it. The size hint (so
/// `Content-Length`) is the inner body's, with what is left of its last
/// frame.
struct GuardedBody {
    inner: Body,
    /// What is left of the inner body's last data frame.
    rest: Bytes,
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
        let this = &mut *self;
        if this.rest.is_empty() {
            match std::task::ready!(Pin::new(&mut this.inner).poll_frame(cx)) {
                Some(Ok(frame)) => match frame.into_data() {
                    Ok(data) => this.rest = data,
                    Err(trailers) => return Poll::Ready(Some(Ok(trailers))),
                },
                end => return Poll::Ready(end),
            }
        }
        let piece = this.rest.split_to(this.rest.len().min(RESPONSE_CHUNK));
        Poll::Ready(Some(Ok(Frame::data(piece))))
    }

    fn is_end_stream(&self) -> bool {
        self.rest.is_empty() && self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        let rest = self.rest.len() as u64;
        let inner = self.inner.size_hint();
        let mut hint = SizeHint::new();
        hint.set_lower(inner.lower().saturating_add(rest));
        if let Some(upper) = inner.upper().and_then(|upper| upper.checked_add(rest)) {
            hint.set_upper(upper);
        }
        hint
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `overdue` follows the oldest request still in flight: once the first
    /// request ends, the deadline moves to the second one's start. Real
    /// time, with 1 s on each side of each check.
    #[tokio::test]
    async fn overdue_follows_the_oldest_request() {
        let limit = Duration::from_secs(4);
        let (tx, rx) = watch::channel(Starts::new());
        let tx = Arc::new(tx);
        let ids = AtomicU64::new(0);
        let fired = tokio::spawn(async move {
            overdue(rx, limit).await;
            tokio::time::Instant::now()
        });
        let a = InFlight::start(&tx, &ids);
        tokio::time::sleep(Duration::from_secs(2)).await;
        let b = InFlight::start(&tx, &ids);
        let b_started = tokio::time::Instant::now();
        drop(a);
        // A's deadline (4 s after its start) passes with A gone; B's is at
        // 6 s.
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(
            !fired.is_finished(),
            "fired on the deadline of a request that ended"
        );
        let at = tokio::time::timeout(Duration::from_secs(5), fired)
            .await
            .expect("fires on the second request's deadline")
            .unwrap();
        assert!(
            at >= b_started + limit,
            "fired before the second request's deadline"
        );
        drop(b);
    }

    /// With nothing in flight `overdue` never fires, and a limit too large
    /// to add to an instant never fires either.
    #[tokio::test]
    async fn overdue_waits_without_requests_or_with_a_huge_limit() {
        let (tx, rx) = watch::channel(Starts::new());
        let tx = Arc::new(tx);
        let idle = tokio::spawn(overdue(rx.clone(), Duration::from_millis(50)));
        let huge = tokio::spawn(overdue(rx, Duration::MAX));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!idle.is_finished(), "fired with nothing in flight");
        let _a = InFlight::start(&tx, &AtomicU64::new(0));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(idle.is_finished(), "did not fire for a request in flight");
        assert!(!huge.is_finished(), "fired for a limit beyond any instant");
        huge.abort();
    }
}
