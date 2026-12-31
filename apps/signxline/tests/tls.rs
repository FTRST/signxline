//! TLS serving (spec §8.1) with certificates from `dev certs` (§8.2).

mod common;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::routing::{get, post};
use hyper::body::{Body as HttpBody, Bytes, Frame};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use signxline::config::TlsConfig;
use signxline::devcerts::{DevCertFiles, write_dev_certs};
use signxline::tls::ConnLimits;
use signxline::{Boot, ServeRole, bootstrap};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_util::sync::CancellationToken;

/// The longest any step may take before the test fails.
const WAIT: Duration = Duration::from_secs(10);

/// New certificates from `dev certs`' library function in `dir`, and the
/// `server.tls` setting for them.
fn certs(dir: &Path) -> (DevCertFiles, TlsConfig) {
    let files = write_dev_certs(&dir.join("certs"), &[], false).unwrap();
    let tls = TlsConfig {
        cert_file: files.cert.clone(),
        key_file: files.key.clone(),
    };
    (files, tls)
}

/// A client that trusts only the CA in `ca`, speaks only `versions` and
/// offers `alpn`.
fn client(
    ca: &Path,
    versions: &[&'static rustls::SupportedProtocolVersion],
    alpn: &[&[u8]],
) -> Arc<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    for cert in CertificateDer::pem_file_iter(ca).unwrap() {
        roots.add(cert.unwrap()).unwrap();
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    Arc::new(config)
}

/// The usual test client: TLS 1.2 and 1.3, HTTP/1.1.
fn default_client(files: &DevCertFiles) -> Arc<rustls::ClientConfig> {
    client(
        &files.ca_cert,
        &[&rustls::version::TLS13, &rustls::version::TLS12],
        &[b"http/1.1"],
    )
}

/// A TLS connection for `localhost` over `tcp`.
async fn tls_over(tcp: TcpStream, config: Arc<rustls::ClientConfig>) -> TlsStream<TcpStream> {
    let name = ServerName::try_from("localhost").unwrap();
    tokio::time::timeout(WAIT, TlsConnector::from(config).connect(name, tcp))
        .await
        .expect("the handshake finishes in time")
        .expect("the handshake succeeds")
}

async fn tls_connect(addr: SocketAddr, config: Arc<rustls::ClientConfig>) -> TlsStream<TcpStream> {
    tls_over(TcpStream::connect(addr).await.unwrap(), config).await
}

/// `GET path` with `Host: localhost` over `stream` with HTTP/1.1: the
/// status, the headers and the body.
async fn get_over<S>(stream: S, path: &str) -> (StatusCode, HeaderMap, String)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(conn);
    let req = Request::get(path)
        .header("host", "localhost")
        .body(Body::empty())
        .unwrap();
    let res = tokio::time::timeout(WAIT, sender.send_request(req))
        .await
        .expect("an answer in time")
        .unwrap();
    let (parts, body) = res.into_parts();
    let body = to_bytes(Body::new(body), 1 << 26).await.unwrap();
    (
        parts.status,
        parts.headers,
        String::from_utf8(body.to_vec()).unwrap(),
    )
}

/// A running server: its address, its shutdown and its task.
struct Running {
    addr: SocketAddr,
    shutdown: CancellationToken,
    task: JoinHandle<anyhow::Result<()>>,
}

impl Running {
    /// Cancels the server and waits for it to end without an error.
    async fn stop(self) {
        self.shutdown.cancel();
        tokio::time::timeout(WAIT, self.task)
            .await
            .expect("the server stops in time")
            .unwrap()
            .unwrap();
    }
}

/// The whole API (`serve` with role `api`) on a migrated app, with `tls`
/// as `server.tls`, on a port the system picks.
async fn start_app(dir: &Path, tls: Option<TlsConfig>) -> Running {
    let mut config = common::config(dir);
    config.server.tls = tls;
    let mut app = bootstrap(config, Boot::Migrate).await.unwrap();
    common::set_render_for_tests(&mut app);
    let app = Arc::new(app);
    let api = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let metrics = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = api.local_addr().unwrap();
    let shutdown = CancellationToken::new();
    let task = tokio::spawn(signxline::server::serve_with_listeners(
        app,
        ServeRole::Api,
        HashMap::new(),
        shutdown.clone(),
        api,
        metrics,
    ));
    Running {
        addr,
        shutdown,
        task,
    }
}

/// The limits `serve` uses with the default configuration.
fn default_limits() -> ConnLimits {
    ConnLimits::from_config(&signxline::config::Config::default().server)
}

/// `serve_tls` alone with `router` and `limits`.
async fn start_tls(router: Router, tls: &TlsConfig, limits: ConnLimits) -> Running {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let shutdown = CancellationToken::new();
    let config = signxline::tls::server_config(tls).unwrap();
    let task = tokio::spawn(signxline::tls::serve_tls(
        listener,
        config,
        router,
        shutdown.clone(),
        limits,
    ));
    Running {
        addr,
        shutdown,
        task,
    }
}

/// A certificate or key that cannot be read stops `serve` before anything
/// is made: the message names the file, never shows a key, and no token
/// signing key exists afterwards.
#[tokio::test]
async fn serve_refuses_unreadable_cert() {
    let dir = tempfile::tempdir().unwrap();
    let (files, good) = certs(dir.path());
    let missing = dir.path().join("missing.crt");
    let key_text = std::fs::read_to_string(&files.key).unwrap();
    let cases = [
        // The certificate file is missing.
        (
            TlsConfig {
                cert_file: missing.clone(),
                key_file: good.key_file.clone(),
            },
            missing.clone(),
        ),
        // The key file is missing.
        (
            TlsConfig {
                cert_file: good.cert_file.clone(),
                key_file: missing.clone(),
            },
            missing.clone(),
        ),
        // The certificate file holds a key, not a certificate.
        (
            TlsConfig {
                cert_file: files.key.clone(),
                key_file: good.key_file.clone(),
            },
            files.key.clone(),
        ),
        // The key file holds a certificate, not a key.
        (
            TlsConfig {
                cert_file: good.cert_file.clone(),
                key_file: files.cert.clone(),
            },
            files.cert.clone(),
        ),
    ];
    for (i, (tls, named)) in cases.into_iter().enumerate() {
        let case = dir.path().join(format!("case-{i}"));
        std::fs::create_dir(&case).unwrap();
        let mut config = common::config(&case);
        config.server.tls = Some(tls);
        let mut app = bootstrap(config, Boot::Migrate).await.unwrap();
        common::set_render_for_tests(&mut app);
        let app = Arc::new(app);
        for role in [ServeRole::All, ServeRole::Api] {
            let err = signxline::server::serve(
                app.clone(),
                role,
                HashMap::new(),
                CancellationToken::new(),
            )
            .await
            .expect_err("an unreadable certificate or key stops start-up");
            let text = format!("{err:#}");
            assert!(
                text.contains(&named.display().to_string()),
                "case {i}: {text}"
            );
            for line in key_text.lines().filter(|l| !l.starts_with("-----")) {
                assert!(!text.contains(line), "case {i} shows the key: {text}");
            }
        }
        let mut tx = app.store.begin().await.unwrap();
        let found = tx
            .signing_keys(signxline_store::KeyPurpose::Token)
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        assert!(found.is_empty(), "case {i}: {found:?}");
    }
}

/// The API over TLS, to a client that trusts only the generated CA.
#[tokio::test]
async fn tls_serves_with_dev_certs() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let server = start_app(dir.path(), Some(tls)).await;
    let stream = tls_connect(server.addr, default_client(&files)).await;
    let (status, _, body) = get_over(stream, "/healthz").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "ok"));

    // A client that trusts another CA refuses the server.
    let other = dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    let (other_files, _) = certs(&other);
    let tcp = TcpStream::connect(server.addr).await.unwrap();
    let name = ServerName::try_from("localhost").unwrap();
    let refused = tokio::time::timeout(
        WAIT,
        TlsConnector::from(default_client(&other_files)).connect(name, tcp),
    )
    .await
    .expect("the handshake ends in time");
    assert!(refused.is_err(), "a certificate from another CA is refused");

    server.stop().await;
}

/// `signxline healthcheck` follows `/readyz`, over TLS and over plain HTTP.
#[tokio::test]
async fn healthcheck_follows_readyz() {
    for tls in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut config = common::config(dir.path()).server;
        config.tls = tls.then(|| certs(dir.path()).1);
        let server = start_app(dir.path(), config.tls.clone()).await;
        config.listen = server.addr;
        signxline::healthcheck::check(&config).await.unwrap();

        // Without its folder no blob can be stored.
        let signxline_store::BlobConfig::Disk { path } = common::config(dir.path()).blobs else {
            panic!("the test configuration keeps its blobs on disk");
        };
        std::fs::remove_dir_all(&path).unwrap();
        std::fs::write(&path, "").unwrap();
        let err = signxline::healthcheck::check(&config).await.unwrap_err();
        let err = format!("{err:#}");
        assert!(
            err.contains("503") && err.contains(r#""blobs":"error""#),
            "{err}"
        );

        server.stop().await;
        let err = signxline::healthcheck::check(&config).await.unwrap_err();
        assert!(format!("{err:#}").contains("no answer"), "{err:#}");
    }
}

/// TLS 1.2 and TLS 1.3 each work alone; the server offers `h2` and
/// `http/1.1`, and HTTP/2 is served.
#[tokio::test]
async fn tls_versions_are_12_and_13() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let config = signxline::tls::server_config(&tls).unwrap();
    assert_eq!(
        config.alpn_protocols,
        [b"h2".to_vec(), b"http/1.1".to_vec()]
    );

    let server = start_app(dir.path(), Some(tls)).await;
    for (version, expected) in [
        (&rustls::version::TLS12, rustls::ProtocolVersion::TLSv1_2),
        (&rustls::version::TLS13, rustls::ProtocolVersion::TLSv1_3),
    ] {
        let stream = tls_connect(
            server.addr,
            client(&files.ca_cert, &[version], &[b"http/1.1"]),
        )
        .await;
        assert_eq!(stream.get_ref().1.protocol_version(), Some(expected));
        assert_eq!(stream.get_ref().1.alpn_protocol(), Some(&b"http/1.1"[..]));
        let (status, _, body) = get_over(stream, "/healthz").await;
        assert_eq!(
            (status, body.as_str()),
            (StatusCode::OK, "ok"),
            "{expected:?}"
        );
    }

    // HTTP/2 through ALPN.
    let stream = tls_connect(
        server.addr,
        client(
            &files.ca_cert,
            &[&rustls::version::TLS13, &rustls::version::TLS12],
            &[b"h2"],
        ),
    )
    .await;
    assert_eq!(stream.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
    let (mut sender, conn) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(stream))
            .await
            .unwrap();
    tokio::spawn(conn);
    let req = Request::get("https://localhost/healthz")
        .body(Body::empty())
        .unwrap();
    let res = tokio::time::timeout(WAIT, sender.send_request(req))
        .await
        .expect("an answer in time")
        .unwrap();
    assert_eq!(res.version(), axum::http::Version::HTTP_2);
    assert_eq!(res.status(), StatusCode::OK);
    let body = to_bytes(Body::new(res.into_body()), 1 << 20).await.unwrap();
    assert_eq!(&body[..], b"ok");

    server.stop().await;
}

/// Each request over TLS carries `ConnectInfo` with the client's address.
#[tokio::test]
async fn connect_info_present() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let router = Router::new().route(
        "/peer",
        get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.to_string() }),
    );
    let server = start_tls(router, &tls, default_limits()).await;
    let tcp = TcpStream::connect(server.addr).await.unwrap();
    let local = tcp.local_addr().unwrap();
    let stream = tls_over(tcp, default_client(&files)).await;
    let (status, _, body) = get_over(stream, "/peer").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, local.to_string());
    server.stop().await;
}

/// A client that connects and sends nothing does not hold up others.
#[tokio::test]
async fn slow_handshake_does_not_block_accept() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let server = start_app(dir.path(), Some(tls)).await;
    let mut idle = Vec::new();
    for _ in 0..3 {
        idle.push(TcpStream::connect(server.addr).await.unwrap());
    }
    let answered = tokio::time::timeout(Duration::from_secs(5), async {
        let stream = tls_connect(server.addr, default_client(&files)).await;
        get_over(stream, "/healthz").await
    })
    .await
    .expect("served in under 5 s while silent connections wait");
    assert_eq!((answered.0, answered.2.as_str()), (StatusCode::OK, "ok"));
    drop(idle);
    server.stop().await;
}

/// TLS responses carry HSTS, the plain `dev` path does not.
#[tokio::test]
async fn hsts_on_tls() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let server = start_app(dir.path(), Some(tls)).await;
    for path in ["/healthz", "/no-such-route"] {
        let stream = tls_connect(server.addr, default_client(&files)).await;
        let (_, headers, _) = get_over(stream, path).await;
        assert_eq!(
            headers
                .get("strict-transport-security")
                .map(|v| v.to_str().unwrap()),
            Some("max-age=31536000"),
            "{path}"
        );
    }
    server.stop().await;

    let plain_dir = dir.path().join("plain");
    std::fs::create_dir(&plain_dir).unwrap();
    let server = start_app(&plain_dir, None).await;
    let tcp = TcpStream::connect(server.addr).await.unwrap();
    let (status, headers, _) = get_over(tcp, "/healthz").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers.get("strict-transport-security").is_none(),
        "{headers:?}"
    );
    server.stop().await;
}

/// On shutdown a request in flight still completes; then `serve_tls`
/// returns and the port is closed.
#[tokio::test]
async fn graceful_shutdown_with_tls() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let (started_tx, mut started) = mpsc::channel::<()>(1);
    let release = Arc::new(Notify::new());
    let handler_release = release.clone();
    let router = Router::new().route(
        "/slow",
        get(move || {
            let started_tx = started_tx.clone();
            let release = handler_release.clone();
            async move {
                started_tx.send(()).await.unwrap();
                release.notified().await;
                "done"
            }
        }),
    );
    let Running {
        addr,
        shutdown,
        mut task,
    } = start_tls(router, &tls, default_limits()).await;

    let stream = tls_connect(addr, default_client(&files)).await;
    let request = tokio::spawn(get_over(stream, "/slow"));
    tokio::time::timeout(WAIT, started.recv())
        .await
        .expect("the handler starts in time")
        .unwrap();

    shutdown.cancel();
    // The request is still in flight, so the server waits for it.
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut task)
            .await
            .is_err(),
        "serve_tls ended with a request in flight"
    );
    release.notify_one();

    let (status, _, body) = tokio::time::timeout(WAIT, request)
        .await
        .expect("the request completes in time")
        .unwrap();
    assert_eq!((status, body.as_str()), (StatusCode::OK, "done"));
    tokio::time::timeout(WAIT, task)
        .await
        .expect("serve_tls ends in time")
        .unwrap()
        .unwrap();
    assert!(
        TcpStream::connect(addr).await.is_err(),
        "the port no longer accepts"
    );
}

/// With `max_connections` 2 and two connections open, a third client is
/// not served (its handshake does not finish); once one of the two ends,
/// the third is served.
#[tokio::test]
async fn connection_cap_holds_extra_clients() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let router = Router::new().route("/healthz", get(|| async { "ok" }));
    let limits = ConnLimits {
        max_connections: 2,
        idle_timeout: Duration::from_secs(60),
        ..default_limits()
    };
    let server = start_tls(router, &tls, limits).await;
    let first = tls_connect(server.addr, default_client(&files)).await;
    let second = tls_connect(server.addr, default_client(&files)).await;

    // Refusal: the third handshake does not finish while two are open.
    let tcp = TcpStream::connect(server.addr).await.unwrap();
    let name = ServerName::try_from("localhost").unwrap();
    let third = TlsConnector::from(default_client(&files)).connect(name, tcp);
    tokio::pin!(third);
    assert!(
        tokio::time::timeout(Duration::from_millis(500), third.as_mut())
            .await
            .is_err(),
        "a third connection was served over the limit of 2"
    );

    // Control: once one connection ends, the waiting client is served.
    drop(first);
    let stream = tokio::time::timeout(WAIT, third)
        .await
        .expect("the third handshake finishes once a connection ends")
        .expect("the third handshake succeeds");
    let (status, _, body) = get_over(stream, "/healthz").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "ok"));
    drop(second);
    server.stop().await;
}

/// The idle timeout of the idle-connection test.
const IDLE: Duration = Duration::from_secs(1);

/// An HTTP/2 connection to `addr` over TLS: its sender and the task that
/// drives it, which ends when the connection does.
async fn h2_connect(
    addr: SocketAddr,
    files: &DevCertFiles,
) -> (
    hyper::client::conn::http2::SendRequest<Body>,
    JoinHandle<hyper::Result<()>>,
) {
    let config = client(
        &files.ca_cert,
        &[&rustls::version::TLS13, &rustls::version::TLS12],
        &[b"h2"],
    );
    let stream = tls_connect(addr, config).await;
    assert_eq!(stream.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
    let (sender, conn) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(stream))
            .await
            .unwrap();
    (sender, tokio::spawn(conn))
}

/// `GET path` over an HTTP/2 connection: the status and the body.
async fn h2_get(
    sender: &mut hyper::client::conn::http2::SendRequest<Body>,
    path: &str,
) -> (StatusCode, String) {
    let req = Request::get(format!("https://localhost{path}"))
        .body(Body::empty())
        .unwrap();
    let res = tokio::time::timeout(WAIT, sender.send_request(req))
        .await
        .expect("an answer in time")
        .unwrap();
    let status = res.status();
    let body = to_bytes(Body::new(res.into_body()), 1 << 20).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

/// A connection with no request in flight for `idle_timeout` is closed,
/// over HTTP/2 and HTTP/1.1, while a request that takes longer than the
/// timeout is not cut and its connection stays usable.
#[tokio::test]
async fn idle_connection_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let (started_tx, mut started) = mpsc::channel::<()>(1);
    let release = Arc::new(Notify::new());
    let handler_release = release.clone();
    let router = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route(
            "/wait",
            get(move || {
                let started_tx = started_tx.clone();
                let release = handler_release.clone();
                async move {
                    started_tx.send(()).await.unwrap();
                    release.notified().await;
                    "done"
                }
            }),
        );
    let limits = ConnLimits {
        max_connections: 16,
        idle_timeout: IDLE,
        ..default_limits()
    };
    let server = start_tls(router, &tls, limits).await;

    // HTTP/2: after one answer, the server closes the idle connection, and
    // not before the idle timeout.
    let (mut sender, conn) = h2_connect(server.addr, &files).await;
    let sent = Instant::now();
    assert_eq!(
        h2_get(&mut sender, "/healthz").await,
        (StatusCode::OK, "ok".to_owned())
    );
    // Only that the connection ended matters, not how the client saw it end.
    let _ = tokio::time::timeout(WAIT, conn)
        .await
        .expect("the server closes the idle HTTP/2 connection")
        .expect("the client connection task does not panic");
    assert!(
        sent.elapsed() >= IDLE,
        "closed after {:?}, before the idle timeout",
        sent.elapsed()
    );
    drop(sender);

    // HTTP/1.1 keep-alive: closed well before the 10 s header-read timeout,
    // so by the idle timeout.
    let stream = tls_connect(server.addr, default_client(&files)).await;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    let conn = tokio::spawn(conn);
    let sent = Instant::now();
    let req = Request::get("/healthz")
        .header("host", "localhost")
        .body(Body::empty())
        .unwrap();
    let res = tokio::time::timeout(WAIT, sender.send_request(req))
        .await
        .expect("an answer in time")
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = to_bytes(Body::new(res.into_body()), 1 << 20).await.unwrap();
    assert_eq!(&body[..], b"ok");
    let _ = tokio::time::timeout(Duration::from_secs(5), conn)
        .await
        .expect("the server closes the idle HTTP/1.1 connection in under 5 s")
        .expect("the client connection task does not panic");
    assert!(
        sent.elapsed() >= IDLE,
        "closed after {:?}, before the idle timeout",
        sent.elapsed()
    );
    drop(sender);

    // Control: a request in flight for 3 times the idle timeout is not cut,
    // and the connection takes another request right after it.
    let (mut sender, conn) = h2_connect(server.addr, &files).await;
    let mut slow_sender = sender.clone();
    let slow = tokio::spawn(async move { h2_get(&mut slow_sender, "/wait").await });
    tokio::time::timeout(WAIT, started.recv())
        .await
        .expect("the handler starts in time")
        .unwrap();
    tokio::time::sleep(IDLE * 3).await;
    assert!(
        !conn.is_finished(),
        "the connection was closed with a request in flight"
    );
    release.notify_one();
    let answered = tokio::time::timeout(WAIT, slow)
        .await
        .expect("the slow request completes in time")
        .unwrap();
    assert_eq!(answered, (StatusCode::OK, "done".to_owned()));
    assert_eq!(
        h2_get(&mut sender, "/healthz").await,
        (StatusCode::OK, "ok".to_owned())
    );
    drop(sender);

    server.stop().await;
}

/// A client that sends half a request head and then stalls is closed by
/// the idle timeout: not before it, and well before the 10 s header-read
/// timeout.
#[tokio::test]
async fn stalled_request_head_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let router = Router::new().route("/healthz", get(|| async { "ok" }));
    let limits = ConnLimits {
        max_connections: 16,
        idle_timeout: IDLE,
        ..default_limits()
    };
    let server = start_tls(router, &tls, limits).await;
    let mut stream = tls_connect(server.addr, default_client(&files)).await;
    let sent = Instant::now();
    stream
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: local")
        .await
        .unwrap();
    stream.flush().await.unwrap();
    let mut seen = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut seen))
        .await
        .expect("the server closes the stalled connection in under 5 s");
    assert!(
        sent.elapsed() >= IDLE,
        "closed after {:?}, before the idle timeout",
        sent.elapsed()
    );
    assert!(
        !String::from_utf8_lossy(&seen).contains("200 OK"),
        "the half request was not served"
    );
    server.stop().await;
}

/// Garbage instead of a handshake, or a client that refuses the
/// certificate, ends that connection only.
#[tokio::test]
async fn bad_handshake_keeps_serving() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let server = start_app(dir.path(), Some(tls)).await;

    let mut raw = TcpStream::connect(server.addr).await.unwrap();
    raw.write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    raw.write_all(&[0x16, 0x03, 0x01, 0xff, 0xff, 0x00, 0x13, 0x37])
        .await
        .unwrap();
    let mut seen = Vec::new();
    // The server ends the connection (an alert, then EOF or a reset).
    let _ = tokio::time::timeout(WAIT, raw.read_to_end(&mut seen))
        .await
        .expect("the server closes the bad connection in time");
    assert!(
        !String::from_utf8_lossy(&seen).contains("200 OK"),
        "plain HTTP is not served on the TLS port"
    );

    let other = dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    let (other_files, _) = certs(&other);
    let tcp = TcpStream::connect(server.addr).await.unwrap();
    let name = ServerName::try_from("localhost").unwrap();
    let refused = tokio::time::timeout(
        WAIT,
        TlsConnector::from(default_client(&other_files)).connect(name, tcp),
    )
    .await
    .expect("the handshake ends in time");
    assert!(refused.is_err());

    let stream = tls_connect(server.addr, default_client(&files)).await;
    let (status, _, body) = get_over(stream, "/healthz").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "ok"));
    server.stop().await;
}

/// Another process migrates the database while a server runs: it goes on while it is new
/// enough, and ends by itself, with an error, once it is too old.
#[tokio::test]
async fn a_server_that_is_too_old_ends() {
    for role in [ServeRole::Api, ServeRole::Worker] {
        let dir = tempfile::tempdir().unwrap();
        let config = common::config(dir.path());
        let mut app = bootstrap(config, Boot::Migrate).await.unwrap();
        common::set_render_for_tests(&mut app);
        let store = app.store.clone();
        let mut list = store.migrations().to_vec();
        let latest = list.last().unwrap().version;
        let mut migrate = async |name, oldest: String| {
            let sql = format!("-- oldest-server: {oldest}\nCREATE TABLE {name} (x INTEGER);");
            list.push(signxline_store::Migration {
                version: list.last().unwrap().version + 1,
                name,
                sql: Box::leak(sql.into_boxed_str()),
            });
            store.migrate_with(&list).await.unwrap();
        };
        migrate("a", format!("{latest:0>4}")).await;
        let mut task = tokio::spawn(signxline::server::serve_with_listeners(
            Arc::new(app),
            role,
            HashMap::new(),
            CancellationToken::new(),
            TcpListener::bind("127.0.0.1:0").await.unwrap(),
            TcpListener::bind("127.0.0.1:0").await.unwrap(),
        ));
        // Longer than it takes to ask once.
        let early = tokio::time::timeout(Duration::from_secs(7), &mut task).await;
        assert!(early.is_err(), "{role:?} ended early: {early:?}");
        migrate("b", "this".to_owned()).await;
        let err = task.await.unwrap().expect_err("too old");
        assert!(
            format!("{err:#}").contains("newer than this binary's"),
            "{err:#}"
        );
    }
}

/// Without `server.tls`, a listener the caller bound off loopback is
/// refused like `server.listen` off loopback, before anything is made.
#[tokio::test]
async fn plain_listener_off_loopback_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = bootstrap(common::config(dir.path()), Boot::Migrate)
        .await
        .unwrap();
    common::set_render_for_tests(&mut app);
    let app = Arc::new(app);
    let api = TcpListener::bind("0.0.0.0:0").await.unwrap();
    let metrics = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let err = signxline::server::serve_with_listeners(
        app.clone(),
        ServeRole::Api,
        HashMap::new(),
        CancellationToken::new(),
        api,
        metrics,
    )
    .await
    .expect_err("plain HTTP off loopback is refused");
    assert!(err.to_string().contains("loopback"), "{err}");
    let mut tx = app.store.begin().await.unwrap();
    let found = tx
        .signing_keys(signxline_store::KeyPurpose::Token)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert!(found.is_empty(), "{found:?}");
}

/// A server certificate for `name`, signed with the `dev certs` CA's key
/// under the CA's name, written next to the CA as `<name>.crt`/`.key`.
fn leaf_from_dev_ca(files: &DevCertFiles, name: &str) -> TlsConfig {
    let ca_key =
        rcgen::KeyPair::from_pem(&std::fs::read_to_string(&files.ca_key).unwrap()).unwrap();
    let mut ca = rcgen::CertificateParams::default();
    let mut dn = rcgen::DistinguishedName::new();
    dn.push(rcgen::DnType::CommonName, "signxline dev CA");
    ca.distinguished_name = dn;
    let issuer = rcgen::Issuer::new(ca, ca_key);
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let mut leaf = rcgen::CertificateParams::new(vec![name.to_owned()]).unwrap();
    leaf.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let cert = leaf.signed_by(&key, &issuer).unwrap();
    let dir = files.ca_cert.parent().unwrap();
    let tls = TlsConfig {
        cert_file: dir.join(format!("{name}.crt")),
        key_file: dir.join(format!("{name}.key")),
    };
    std::fs::write(&tls.cert_file, cert.pem()).unwrap();
    std::fs::write(&tls.key_file, key.serialize_pem()).unwrap();
    tls
}

/// The `dev certs` CA is constrained to its names, for both kinds of name
/// also when only one kind is given: a certificate its key signs for
/// another host or address is not trusted, while one for its own name is
/// (which shows the test's certificate is otherwise sound).
#[tokio::test]
async fn dev_ca_signs_only_its_names() {
    let cases: [(&[&str], &str, bool); 7] = [
        (&[], "localhost", true),
        (&[], "127.0.0.1", true),
        (&[], "other.example", false),
        (&["10.0.0.5"], "localhost", false),
        (&["10.0.0.5"], "127.0.0.1", false),
        (&["app.test"], "127.0.0.1", false),
        (&["app.test"], "other.example", false),
    ];
    let router = Router::new().route("/", get(|| async { "ok" }));
    for (ca_names, name, trusted) in cases {
        let dir = tempfile::tempdir().unwrap();
        let names: Vec<String> = ca_names.iter().map(|n| (*n).to_owned()).collect();
        let files = write_dev_certs(&dir.path().join("certs"), &names, false).unwrap();
        let tls = leaf_from_dev_ca(&files, name);
        let server = start_tls(router.clone(), &tls, default_limits()).await;
        let tcp = TcpStream::connect(server.addr).await.unwrap();
        let server_name = ServerName::try_from(name.to_owned()).unwrap();
        let result = tokio::time::timeout(
            WAIT,
            TlsConnector::from(default_client(&files)).connect(server_name, tcp),
        )
        .await
        .expect("the handshake finishes in time");
        assert_eq!(
            result.is_ok(),
            trusted,
            "CA for {ca_names:?}, leaf for {name}: {:?}",
            result.err()
        );
        server.stop().await;
    }
}

/// A wildcard name is refused before anything is written.
#[test]
fn dev_certs_refuses_wildcard() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("certs");
    let err = write_dev_certs(&out, &["*.app.test".to_owned()], false).unwrap_err();
    assert!(err.to_string().contains("wildcard"), "{err}");
    assert!(!out.exists());
}

/// Limits for the request timeout tests: `body` and `request` as given,
/// the idle timeout far above both, so that it never ends a connection
/// within these tests' bounds.
fn request_limits(body: Duration, request: Duration) -> ConnLimits {
    ConnLimits {
        max_connections: 16,
        idle_timeout: Duration::from_secs(60),
        body_timeout: body,
        request_timeout: request,
    }
}

/// A router with `/echo`, which answers a POST with its body, `/healthz`,
/// `/hang`, which never answers, and `/endless`, whose response never ends.
fn timeout_router() -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/echo", post(|body: Bytes| async move { body }))
        .route("/hang", get(std::future::pending::<&'static str>))
        .route("/endless", get(|| async { Body::new(Endless) }))
        .route("/big", get(|| async { Bytes::from(vec![7u8; BIG]) }))
        .route("/refuse", post(refuse))
}

/// The size of `/big`'s response, one chunk as a document download is: far
/// above what the sockets and hyper buffer.
const BIG: usize = 25 * 1024 * 1024;

/// Reads the body; a failed read is a 400 with a body and a header.
async fn refuse(req: Request<Body>) -> axum::response::Response {
    use axum::response::IntoResponse;
    match to_bytes(req.into_body(), usize::MAX).await {
        Ok(body) => body.into_response(),
        Err(_) => (StatusCode::BAD_REQUEST, [("x-request-id", "abc")], "why").into_response(),
    }
}

/// A response body that never ends: 64 KiB of zeros at a time.
struct Endless;

impl HttpBody for Endless {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(&[0; 64 * 1024])))))
    }
}

/// A request body that sends two bytes and then nothing, never ending.
struct Stuck {
    sent: bool,
}

impl HttpBody for Stuck {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        if self.sent {
            return Poll::Pending;
        }
        self.sent = true;
        Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(b"ab")))))
    }
}

/// A request body that sends one byte every 200 ms, `left` in all.
struct Trickle {
    left: usize,
    tick: tokio::time::Interval,
}

impl Trickle {
    fn new(left: usize) -> Self {
        let tick = tokio::time::interval(Duration::from_millis(200));
        Trickle { left, tick }
    }
}

impl HttpBody for Trickle {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        if self.left == 0 {
            return Poll::Ready(None);
        }
        std::task::ready!(self.tick.poll_tick(cx));
        self.left -= 1;
        Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(b"x")))))
    }
}

/// Everything the server sends on `stream` until it closes the
/// connection, as text; fails the test if that takes longer than `WAIT`.
async fn read_until_closed<S: AsyncRead + Unpin>(stream: &mut S) -> String {
    let mut seen = Vec::new();
    let _ = tokio::time::timeout(WAIT, stream.read_to_end(&mut seen))
        .await
        .expect("the server closes the connection in time");
    String::from_utf8_lossy(&seen).into_owned()
}

/// A request body that stalls for `request_body_timeout` gets `408` over
/// HTTP/1.1, with `Connection: close`, and not before the limit; a body
/// sent a byte at a time, slower in total than the limit but never
/// stalling that long, is served.
#[tokio::test]
async fn stalled_body_gets_408() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let body_limit = Duration::from_secs(1);
    let limits = request_limits(body_limit, Duration::from_secs(60));
    let server = start_tls(timeout_router(), &tls, limits).await;

    let mut stream = tls_connect(server.addr, default_client(&files)).await;
    let sent = Instant::now();
    stream
        .write_all(
            b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 10\r\n\
              Connection: close\r\n\r\nab",
        )
        .await
        .unwrap();
    stream.flush().await.unwrap();
    let answer = read_until_closed(&mut stream).await;
    assert!(
        sent.elapsed() >= body_limit,
        "answered after {:?}, before the limit",
        sent.elapsed()
    );
    assert!(answer.starts_with("HTTP/1.1 408 "), "{answer}");
    assert!(
        answer
            .to_ascii_lowercase()
            .contains("\r\nconnection: close\r\n"),
        "{answer}"
    );

    // Control: ten bytes, one every 150 ms, take 1.5 s in all.
    let mut stream = tls_connect(server.addr, default_client(&files)).await;
    stream
        .write_all(
            b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 10\r\n\
              Connection: close\r\n\r\n",
        )
        .await
        .unwrap();
    stream.flush().await.unwrap();
    let sent = Instant::now();
    for byte in b"0123456789" {
        tokio::time::sleep(Duration::from_millis(150)).await;
        stream.write_all(&[*byte]).await.unwrap();
        stream.flush().await.unwrap();
    }
    assert!(sent.elapsed() > body_limit, "the control was not slow");
    let answer = read_until_closed(&mut stream).await;
    assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    assert!(answer.ends_with("\r\n\r\n0123456789"), "{answer}");

    server.stop().await;
}

/// Over HTTP/2 a stalled request body gets `408` without a `connection`
/// header, and the connection serves the next request.
#[tokio::test]
async fn h2_stalled_body_gets_408() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let limits = request_limits(Duration::from_secs(1), Duration::from_secs(60));
    let server = start_tls(timeout_router(), &tls, limits).await;
    let (mut sender, conn) = h2_connect(server.addr, &files).await;
    let req = Request::post("https://localhost/echo")
        .body(Body::new(Stuck { sent: false }))
        .unwrap();
    let res = tokio::time::timeout(WAIT, sender.send_request(req))
        .await
        .expect("an answer in time")
        .unwrap();
    assert_eq!(res.status(), StatusCode::REQUEST_TIMEOUT);
    assert!(res.headers().get("connection").is_none());
    assert_eq!(
        h2_get(&mut sender, "/healthz").await,
        (StatusCode::OK, "ok".to_owned())
    );
    assert!(!conn.is_finished());
    drop(sender);
    server.stop().await;
}

/// A request in flight for `request_timeout` loses its connection, not
/// before the limit: a handler that never answers, and a response the
/// client stops reading. A quick request on the same limits is served.
#[tokio::test]
async fn request_timeout_closes_connection() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let request_limit = Duration::from_secs(1);
    let limits = request_limits(Duration::from_secs(60), request_limit);
    let server = start_tls(timeout_router(), &tls, limits).await;

    // A handler that never answers.
    let mut stream = tls_connect(server.addr, default_client(&files)).await;
    let sent = Instant::now();
    stream
        .write_all(b"GET /hang HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    stream.flush().await.unwrap();
    let answer = read_until_closed(&mut stream).await;
    assert!(
        sent.elapsed() >= request_limit,
        "closed after {:?}, before the limit",
        sent.elapsed()
    );
    assert!(answer.is_empty(), "{answer}");

    // A response the client stops reading: the server's writes block, and
    // only the request limit can end it.
    let mut stream = tls_connect(server.addr, default_client(&files)).await;
    stream
        .write_all(b"GET /endless HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    stream.flush().await.unwrap();
    let mut head = [0u8; 12];
    tokio::time::timeout(WAIT, stream.read_exact(&mut head))
        .await
        .expect("the response starts in time")
        .unwrap();
    assert_eq!(&head, b"HTTP/1.1 200");
    tokio::time::sleep(request_limit * 3).await;
    // Whatever was buffered, then the end: an endless body would not end.
    let _ = read_until_closed(&mut stream).await;

    // Control.
    let stream = tls_connect(server.addr, default_client(&files)).await;
    let (status, _, body) = get_over(stream, "/healthz").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "ok"));

    server.stop().await;
}

/// An HTTP/2 client that sends half a request head (HEADERS without
/// END_HEADERS) and then nothing is closed by the idle timeout: the
/// stream never reaches the service, so nothing is in flight.
#[tokio::test]
async fn h2_incomplete_head_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let limits = ConnLimits {
        max_connections: 16,
        idle_timeout: IDLE,
        ..default_limits()
    };
    let server = start_tls(timeout_router(), &tls, limits).await;
    let config = client(
        &files.ca_cert,
        &[&rustls::version::TLS13, &rustls::version::TLS12],
        &[b"h2"],
    );
    let mut stream = tls_connect(server.addr, config).await;
    assert_eq!(stream.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
    let sent = Instant::now();
    let mut frames = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
    // SETTINGS, empty.
    frames.extend_from_slice(&[0, 0, 0, 0x4, 0, 0, 0, 0, 0]);
    // HEADERS on stream 1, END_STREAM but not END_HEADERS: `:method GET`.
    frames.extend_from_slice(&[0, 0, 1, 0x1, 0x1, 0, 0, 0, 1, 0x82]);
    stream.write_all(&frames).await.unwrap();
    stream.flush().await.unwrap();
    let mut seen = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut seen))
        .await
        .expect("the server closes the connection in under 5 s");
    assert!(
        sent.elapsed() >= IDLE,
        "closed after {:?}, before the idle timeout",
        sent.elapsed()
    );
    server.stop().await;
}

/// A stalled body's `408` keeps the handler's error body and headers.
#[tokio::test]
async fn stalled_body_keeps_the_error() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let limits = request_limits(Duration::from_secs(1), Duration::from_secs(60));
    let server = start_tls(timeout_router(), &tls, limits).await;
    let mut stream = tls_connect(server.addr, default_client(&files)).await;
    stream
        .write_all(b"POST /refuse HTTP/1.1\r\nHost: localhost\r\nContent-Length: 10\r\n\r\nab")
        .await
        .unwrap();
    stream.flush().await.unwrap();
    let answer = read_until_closed(&mut stream).await;
    assert!(answer.starts_with("HTTP/1.1 408 "), "{answer}");
    assert!(answer.contains("\r\nx-request-id: abc\r\n"), "{answer}");
    assert!(answer.ends_with("\r\n\r\nwhy"), "{answer}");
    server.stop().await;
}

/// A large response in one chunk that an HTTP/1 client does not read ends
/// at the request limit; read at once, it arrives whole.
#[tokio::test]
async fn unread_large_response_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let limits = request_limits(Duration::from_secs(60), Duration::from_secs(3));
    let server = start_tls(timeout_router(), &tls, limits).await;
    let get_big = b"GET /big HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";

    let mut stream = tls_connect(server.addr, default_client(&files)).await;
    stream.write_all(get_big).await.unwrap();
    stream.flush().await.unwrap();
    tokio::time::sleep(Duration::from_secs(5)).await;
    let answer = read_until_closed(&mut stream).await;
    assert!(answer.starts_with("HTTP/1.1 200 "));
    assert!(answer.len() < BIG, "the whole response was still sent");

    // Control: the whole body, with its length.
    let stream = tls_connect(server.addr, default_client(&files)).await;
    let (status, headers, body) = get_over(stream, "/big").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-length"], BIG.to_string().as_str());
    assert_eq!(body.len(), BIG);
    server.stop().await;
}

/// The same over HTTP/2, where small requests keep the connection from
/// being idle: the unread response still ends it.
#[tokio::test]
async fn h2_unread_large_response_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let limits = request_limits(Duration::from_secs(60), Duration::from_secs(2));
    let server = start_tls(timeout_router(), &tls, limits).await;
    let (mut sender, conn) = h2_connect(server.addr, &files).await;
    let req = Request::get("https://localhost/big")
        .body(Body::empty())
        .unwrap();
    let unread = sender.send_request(req).await.unwrap();
    let sent = Instant::now();
    while !conn.is_finished() {
        assert!(sent.elapsed() < WAIT, "still open past the request limit");
        tokio::time::sleep(Duration::from_millis(200)).await;
        let req = Request::get("https://localhost/healthz")
            .body(Body::empty())
            .unwrap();
        let _ = sender.send_request(req).await;
    }
    drop(unread);
    server.stop().await;
}

/// Over HTTP/2 a body that waits while another on the connection arrives
/// is not stalled; once nothing arrives, it is.
#[tokio::test]
async fn h2_body_waits_for_another() {
    let dir = tempfile::tempdir().unwrap();
    let (files, tls) = certs(dir.path());
    let limit = Duration::from_secs(1);
    let limits = request_limits(limit, Duration::from_secs(60));
    let server = start_tls(timeout_router(), &tls, limits).await;
    let (sender, _conn) = h2_connect(server.addr, &files).await;
    let post = |body: Body| {
        let mut sender = sender.clone();
        let req = Request::post("https://localhost/echo").body(body).unwrap();
        async move {
            let res = tokio::time::timeout(WAIT, sender.send_request(req)).await;
            (
                res.expect("an answer in time").unwrap().status(),
                Instant::now(),
            )
        }
    };
    let ((slow, slow_at), (stuck, stuck_at)) = tokio::join!(
        post(Body::new(Trickle::new(12))),
        post(Body::new(Stuck { sent: false })),
    );
    assert_eq!(slow, StatusCode::OK);
    assert_eq!(stuck, StatusCode::REQUEST_TIMEOUT);
    assert!(stuck_at > slow_at, "cut off while another body arrived");
    server.stop().await;
}
