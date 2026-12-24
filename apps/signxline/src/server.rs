//! The HTTP API: health, readiness, request IDs and metrics, the OAuth
//! routes and the REST routes. Later plans `.merge()` their routes into
//! [`router`].

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Context;
use axum::extract::{MatchedPath, Request, State};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use signxline_api::ApiState;
use signxline_convert::{ConvertConfig, Converter, Gotenberg, NoConverter};
use signxline_oauth::{Clock, Limiter, OAuthState, ScopeLog, SystemClock, TokenKeys};
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use crate::config::{check_serve_config, dev_http};
use crate::worker::{JobHandler, WorkerPool};
use crate::{App, ServeRole, telemetry};

const REQUEST_ID: &str = "x-request-id";

/// The API's routes, with request IDs and request metrics: `/healthz` and
/// `/readyz` on every host, the OAuth routes on the OAuth hosts only, the
/// REST routes (`/restapi`) on the REST hosts only. Both use one OAuth
/// state (its keys, clock, hosts, rate limits and scope log).
pub fn router(app: Arc<App>) -> Router {
    telemetry::metrics_handle();
    let shared = Arc::new(oauth_state(&app));
    let mut api_state = ApiState::new(
        shared.clone(),
        app.store.clone(),
        app.blobs.clone(),
        app.config.api,
        app.config.connect,
    );
    match converter(&app.config.convert) {
        Ok(converter) => api_state.converter = converter,
        // `serve` has refused to start on it already.
        Err(e) => tracing::error!(error = %e, "no document can be converted"),
    }
    let oauth = signxline_oauth::router(shared);
    let api = signxline_api::router(Arc::new(api_state));
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .with_state::<()>(app)
        .merge(oauth)
        .merge(api)
        .route_layer(middleware::from_fn(keep_route))
        .layer(middleware::from_fn(track))
}

/// The converter of `convert`: a client of the sidecar, or one that accepts
/// nothing without `convert.gotenberg_url`.
fn converter(config: &ConvertConfig) -> anyhow::Result<Arc<dyn Converter>> {
    Ok(match config.base_url()? {
        Some(url) => {
            let what = "convert.gotenberg_url: an https URL needs the system's root certificates";
            Arc::new(Gotenberg::new(url, config).context(what)?)
        }
        None => Arc::new(NoConverter),
    })
}

/// The OAuth routes' state, from the app: the system clock, and plain HTTP
/// in `dev` mode without `server.tls` ([`dev_http`]).
pub fn oauth_state(app: &App) -> OAuthState {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    OAuthState {
        store: app.store.clone(),
        keyring: app.keys.clone(),
        token_keys: TokenKeys::new(app.store.clone(), app.keys.clone(), clock.clone()),
        clock,
        hosts: app.config.hosts.clone(),
        limits: app.config.limits,
        dev_http: dev_http(&app.config),
        scope_log: ScopeLog::default(),
        limiter: Limiter::default(),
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
/// SIGTERM or Ctrl-C, which cancel it. `handlers` are those of the first
/// worker pool; the second sends webhook messages
/// ([`connect_handlers`](crate::worker::connect_handlers)). Jobs in flight get
/// up to 30 s. With any role it first refuses the `api` and `connect` ranges
/// that [`check_api`](crate::config::check_api) and
/// [`check_connect`](crate::config::check_connect) refuse; with role `api` or
/// `all` also a configuration that [`check_serve_config`] refuses, and a
/// `server.tls` certificate or key that cannot be read, before it creates
/// or binds anything. The API is
/// served over TLS when `server.tls` is set, else as plain HTTP.
pub async fn serve(
    app: Arc<App>,
    role: ServeRole,
    handlers: HashMap<&'static str, Arc<dyn JobHandler>>,
    shutdown: CancellationToken,
) -> anyhow::Result<()> {
    run(app, role, handlers, shutdown, None).await
}

/// [`serve`] on listeners the caller has bound already, in place of
/// `server.listen` and `server.metrics_listen`; tests use it to learn the
/// ports. Every check of [`serve`] runs as there.
pub async fn serve_with_listeners(
    app: Arc<App>,
    role: ServeRole,
    handlers: HashMap<&'static str, Arc<dyn JobHandler>>,
    shutdown: CancellationToken,
    api: TcpListener,
    metrics: TcpListener,
) -> anyhow::Result<()> {
    run(app, role, handlers, shutdown, Some((api, metrics))).await
}

async fn run(
    app: Arc<App>,
    role: ServeRole,
    handlers: HashMap<&'static str, Arc<dyn JobHandler>>,
    shutdown: CancellationToken,
    listeners: Option<(TcpListener, TcpListener)>,
) -> anyhow::Result<()> {
    let mut tasks: JoinSet<anyhow::Result<()>> = JoinSet::new();
    // Every role: the worker's jobs read `api` too.
    crate::config::check_api(&app.config.api)?;
    crate::config::check_connect(&app.config.connect)?;
    if role != ServeRole::Worker {
        check_serve_config(&app.config)?;
        converter(&app.config.convert)?;
        // A certificate or key that cannot be read stops start-up here,
        // with nothing made or bound yet (spec §8.1).
        let tls = match &app.config.server.tls {
            Some(tls) => Some(crate::tls::server_config(tls)?),
            None => None,
        };
        // Plain HTTP only on loopback, also on a listener the caller bound
        // ([`serve_with_listeners`]), which `check_serve_config` does not see.
        if tls.is_none()
            && let Some((api, _)) = &listeners
        {
            let addr = api.local_addr()?;
            if !addr.ip().is_loopback() {
                anyhow::bail!(
                    "the API listener is on {addr}, but plain HTTP needs a loopback address; \
                     set server.tls to serve elsewhere"
                );
            }
        }
        // The first token signing key, before the API listens (spec §7.6).
        // API processes starting at once leave one key between them.
        signxline_oauth::TokenKeys::ensure_first(
            &*app.store,
            &app.keys,
            &signxline_oauth::SystemClock,
        )
        .await?;
        let (api, metrics) = match listeners {
            Some(given) => given,
            None => (
                TcpListener::bind(app.config.server.listen).await?,
                TcpListener::bind(app.config.server.metrics_listen).await?,
            ),
        };
        tracing::info!(
            listen = %api.local_addr()?,
            metrics = %metrics.local_addr()?,
            tls = tls.is_some(),
            "serving"
        );
        let stop = shutdown.clone();
        let api_router = router(app.clone());
        match tls {
            Some(tls) => {
                let limits = crate::tls::ConnLimits::from_config(&app.config.server);
                tasks.spawn(crate::tls::serve_tls(api, tls, api_router, stop, limits));
            }
            None => {
                tasks.spawn(async move {
                    axum::serve(
                        api,
                        api_router.into_make_service_with_connect_info::<SocketAddr>(),
                    )
                    .with_graceful_shutdown(stop.cancelled_owned())
                    .await?;
                    Ok(())
                });
            }
        }
        let stop = shutdown.clone();
        tasks.spawn(async move {
            axum::serve(metrics, metrics_router())
                .with_graceful_shutdown(stop.cancelled_owned())
                .await?;
            Ok(())
        });
    }
    if role != ServeRole::Api {
        let connect = app.config.connect;
        let pools = [
            WorkerPool::new(app.clone(), handlers, 4),
            WorkerPool::new(
                app.clone(),
                crate::worker::connect_handlers(&connect)?,
                usize::try_from(connect.workers)?,
            )
            .per_lane(connect.workers.div_ceil(2)),
        ];
        for pool in pools {
            let stop = shutdown.clone();
            tasks.spawn(async move {
                pool.run(stop).await;
                Ok(())
            });
        }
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
