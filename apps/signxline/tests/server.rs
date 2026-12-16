//! The HTTP router: health, readiness, request IDs and metrics; and log
//! redaction.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use signxline::config::{LogConfig, LogFormat};
use signxline::server::{metrics_router, router};
use tower::ServiceExt;

async fn get(
    app: axum::Router,
    uri: &str,
    request_id: Option<&str>,
) -> (StatusCode, String, Option<String>) {
    let mut req = Request::get(uri);
    if let Some(id) = request_id {
        req = req.header("x-request-id", id);
    }
    let res = app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    let status = res.status();
    let id = res
        .headers()
        .get("x-request-id")
        .map(|v| v.to_str().unwrap().to_owned());
    let body = to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap(), id)
}

#[tokio::test]
async fn healthz_ok() {
    let dir = tempfile::tempdir().unwrap();
    let (status, body, _) = get(router(common::app(dir.path()).await), "/healthz", None).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "ok"));
}

#[tokio::test]
async fn readyz_ok() {
    let dir = tempfile::tempdir().unwrap();
    let (status, body, _) = get(router(common::app(dir.path()).await), "/readyz", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap(),
        serde_json::json!({"store":"ok","blobs":"ok"})
    );
}

#[tokio::test]
async fn readyz_reports_blob_failure() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    // The blob directory becomes a file.
    let blobs = dir.path().join("blobs");
    std::fs::remove_dir_all(&blobs).unwrap();
    std::fs::write(&blobs, b"not a directory").unwrap();
    let (status, body, _) = get(router(app), "/readyz", None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap(),
        serde_json::json!({"store":"ok","blobs":"error"})
    );
}

/// The OAuth routes are merged into the API router: served on an OAuth host
/// (`localhost` in the common config) with a request ID, `404` with an
/// empty body elsewhere; `/healthz` answers on every host.
#[tokio::test]
async fn oauth_routes_merged_behind_host_check() {
    let dir = tempfile::tempdir().unwrap();
    let app = router(common::app(dir.path()).await);
    let send = |path: &str, host: &str| {
        let req = Request::get(path)
            .header("host", host)
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(req)
    };
    let res = send("/oauth/userinfo", "localhost:8080").await.unwrap();
    // Served (Task 9): no bearer token, so 401 with a plain challenge.
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        res.headers().get("www-authenticate").map(|v| v.as_bytes()),
        Some(&b"Bearer"[..])
    );
    assert!(res.headers().get("x-request-id").is_some());
    let res = send("/oauth/userinfo", "api.example").await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(res.headers().get("x-request-id").is_some());
    let body = to_bytes(res.into_body(), 1 << 20).await.unwrap();
    assert!(body.is_empty());
    let res = send("/healthz", "api.example").await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    // A method the address does not serve: 404 without `Allow` elsewhere.
    let req = Request::post("/oauth/userinfo")
        .header("host", "api.example")
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(res.headers().get("allow").is_none());
}

#[tokio::test]
async fn request_id_echoed() {
    let dir = tempfile::tempdir().unwrap();
    let (_, _, id) = get(
        router(common::app(dir.path()).await),
        "/healthz",
        Some("abc-123"),
    )
    .await;
    assert_eq!(id.as_deref(), Some("abc-123"));
}

#[tokio::test]
async fn request_id_generated_when_absent_or_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let app = router(common::app(dir.path()).await);
    let long = "x".repeat(200);
    for given in [None, Some(long.as_str()), Some("has space")] {
        let (_, _, id) = get(app.clone(), "/healthz", given).await;
        let id = id.expect("a request id");
        assert!(uuid::Uuid::parse_str(&id).is_ok(), "{given:?} gave {id}");
    }
}

#[tokio::test]
async fn metrics_not_on_main_listener() {
    let dir = tempfile::tempdir().unwrap();
    let (status, _, _) = get(router(common::app(dir.path()).await), "/metrics", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn metrics_counts_requests() {
    let dir = tempfile::tempdir().unwrap();
    let app = router(common::app(dir.path()).await);
    get(app.clone(), "/healthz", None).await;
    get(app, "/no-such-route", None).await;
    let (status, text, _) = get(metrics_router(), "/metrics", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        text.lines()
            .any(|l| l.starts_with("signxline_http_requests_total{")
                && l.contains(r#"method="GET""#)
                && l.contains(r#"route="/healthz""#)
                && l.contains(r#"status="200""#)),
        "{text}"
    );
    assert!(text.contains(r#"route="unmatched""#), "{text}");
    assert!(
        text.contains("signxline_http_request_duration_seconds"),
        "{text}"
    );
}

#[derive(Clone, Default)]
struct Buf(Arc<Mutex<Vec<u8>>>);

impl Write for Buf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn redaction_drops_secret_fields() {
    for format in [LogFormat::Json, LogFormat::Pretty] {
        let buf = Buf::default();
        let writer = buf.clone();
        let cfg = LogConfig {
            format,
            level: "info".to_owned(),
        };
        let subscriber = signxline::telemetry::subscriber(&cfg, move || writer.clone());
        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!("request", password = "pw-in-span", request_id = "r-1");
            let _g = span.enter();
            tracing::info!(
                authorization = "Bearer abc",
                master_key = "mk",
                accessCode = "ac",
                documentBase64 = "JVBERi0",
                password = "pw",
                kept = "visible",
                "hello"
            );
        });
        let out = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        for secret in ["abc", "mk\"", "\"ac\"", "JVBERi0", "pw"] {
            assert!(!out.contains(secret), "{format:?} leaked {secret}: {out}");
        }
        assert!(
            out.contains("visible") && out.contains("hello") && out.contains("r-1"),
            "{format:?}: {out}"
        );
    }
}
