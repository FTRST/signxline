mod common;

use axum::{body::Body, http::Request};
use tower::ServiceExt;

#[tokio::test]
async fn console_on_oauth_host() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let router = signxline::server::router(app, &common::render_setup());
    for (host, status) in [("localhost", 401), ("other.example", 404)] {
        let response = router
            .clone()
            .oneshot(
                Request::get("/console/api/session")
                    .header("host", host)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()["cache-control"], "no-store");
    }
}
