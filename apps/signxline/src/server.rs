//! The HTTP API: health, readiness, request IDs and metrics, and the OAuth
//! routes. Later plans `.merge()` their routes into [`router`].

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{MatchedPath, Request, State};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use signxline_oauth::{Clock, OAuthState, ScopeLog, SystemClock, TokenKeys};
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use crate::config::{Mode, check_serve_config};
use crate::worker::{JobHandler, WorkerPool};
use crate::{App, ServeRole, telemetry};

const REQUEST_ID: &str = "x-request-id";

/// The API's routes, with request IDs and request metrics: `/healthz` and
/// `/readyz` on every host, the OAuth routes on the OAuth hosts only.
pub fn router(app: Arc<App>) -> Router {
    telemetry::metrics_handle();
    let oauth = signxline_oauth::router(Arc::new(oauth_state(&app)));
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .with_state::<()>(app)
        .merge(oauth)
        .route_layer(middleware::from_fn(keep_route))
        .layer(middleware::from_fn(track))
}

/// The OAuth routes' state, from the app: the system clock, and plain HTTP
/// in `dev` mode (TLS serving comes with Task 14).
pub fn oauth_state(app: &App) -> OAuthState {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    OAuthState {
        store: app.store.clone(),
        keyring: app.keys.clone(),
        token_keys: TokenKeys::new(app.store.clone(), app.keys.clone(), clock.clone()),
        clock,
        hosts: app.config.hosts.clone(),
        limits: app.config.limits,
        dev_http: app.config.server.mode == Mode::Dev,
        scope_log: ScopeLog::default(),
    }
}

/// `/metrics`, served on `server.metrics_listen` only.
pub fn metrics_router() -> Router {
    let handle = telemetry::metrics_handle();
    Router::new().route("/metrics", get(move || async move { handle.render() }))
}

async fn healthz() -> &'static str {
    "ok"
}

async fn readyz(State(app): State<Arc<App>>) -> Response {
    let state = |ok: bool| if ok { "ok" } else { "error" };
    let store = app.store.ping().await.is_ok();
    let blobs = app.blobs.ping().await.is_ok();
    let status = if store && blobs {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let body = serde_json::json!({ "store": state(store), "blobs": state(blobs) });
    (status, Json(body)).into_response()
}

/// Copies the matched route onto the response, where [`track`] (which runs
/// before routing) can read it.
async fn keep_route(req: Request, next: Next) -> Response {
    let route = req.extensions().get::<MatchedPath>().cloned();
    let mut res = next.run(req).await;
    if let Some(route) = route {
        res.extensions_mut().insert(route);
    }
    res
}

/// An incoming request ID is kept when it is 1 to 128 visible ASCII
/// characters; otherwise a new one is made.
fn request_id(given: Option<&HeaderValue>) -> String {
    given
        .and_then(|v| v.to_str().ok())
        .filter(|s| (1..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic()))
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
}

async fn track(mut req: Request, next: Next) -> Response {
    let started = Instant::now();
    let id = request_id(req.headers().get(REQUEST_ID));
    let header = HeaderValue::from_str(&id).expect("request IDs are visible ASCII");
    req.headers_mut().insert(REQUEST_ID, header.clone());
    let method = req.method().clone();
    let span = tracing::info_span!("request", request_id = %id, method = %method, path = %req.uri().path());
    let mut res = next.run(req).instrument(span.clone()).await;
    res.headers_mut().insert(REQUEST_ID, header);
    let route = res
        .extensions()
        .get::<MatchedPath>()
        .map_or("unmatched".to_owned(), |p| p.as_str().to_owned());
    let status = res.status().as_u16().to_string();
    let elapsed = started.elapsed();
    metrics::counter!("signxline_http_requests_total",
        "method" => method.to_string(), "route" => route.clone(), "status" => status.clone())
    .increment(1);
    metrics::histogram!("signxline_http_request_duration_seconds", "route" => route)
        .record(elapsed.as_secs_f64());
    span.in_scope(|| {
        tracing::info!(status = %status, elapsed_ms = elapsed.as_millis() as u64, "request done");
    });
    res
}

/// Runs the API and/or the workers until `shutdown` is cancelled, or until
/// SIGTERM or Ctrl-C, which cancel it. Jobs in flight get up to 30 s. With
/// role `api` or `all` it first refuses a configuration that
/// [`check_serve_config`] refuses, before it creates or binds anything.
pub async fn serve(
    app: Arc<App>,
    role: ServeRole,
    handlers: HashMap<&'static str, Arc<dyn JobHandler>>,
    shutdown: CancellationToken,
) -> anyhow::Result<()> {
    let mut tasks: JoinSet<anyhow::Result<()>> = JoinSet::new();
    if role != ServeRole::Worker {
        check_serve_config(&app.config)?;
        // The first token signing key, before the API listens (spec §7.6).
        // API processes starting at once leave one key between them.
        signxline_oauth::TokenKeys::ensure_first(
            &*app.store,
            &app.keys,
            &signxline_oauth::SystemClock,
        )
        .await?;
        let api = TcpListener::bind(app.config.server.listen).await?;
        let metrics = TcpListener::bind(app.config.server.metrics_listen).await?;
        tracing::info!(listen = %api.local_addr()?, metrics = %metrics.local_addr()?, "serving");
        let stop = shutdown.clone();
        let api_router = router(app.clone());
        tasks.spawn(async move {
            axum::serve(api, api_router)
                .with_graceful_shutdown(stop.cancelled_owned())
                .await?;
            Ok(())
        });
        let stop = shutdown.clone();
        tasks.spawn(async move {
            axum::serve(metrics, metrics_router())
                .with_graceful_shutdown(stop.cancelled_owned())
                .await?;
            Ok(())
        });
    }
    if role != ServeRole::Api {
        let pool = WorkerPool::new(app.clone(), handlers, 4);
        let stop = shutdown.clone();
        tasks.spawn(async move {
            pool.run(stop).await;
            Ok(())
        });
    }
    let signals = tokio::spawn(cancel_on_signal(shutdown.clone()));
    let mut result = Ok(());
    while let Some(done) = tasks.join_next().await {
        let outcome = done.map_err(anyhow::Error::from).and_then(|r| r);
        if let Err(e) = outcome {
            // One part failed: stop the others too.
            shutdown.cancel();
            if result.is_ok() {
                result = Err(e);
            }
        }
    }
    signals.abort();
    result
}

async fn cancel_on_signal(shutdown: CancellationToken) {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = term => {}
        _ = shutdown.cancelled() => return,
    }
    tracing::info!("shutting down");
    shutdown.cancel();
}
