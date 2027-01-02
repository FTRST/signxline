//! The HTTP API: health, readiness, request IDs and metrics, the OAuth
//! routes, the REST routes and the signing routes. Later plans `.merge()`
//! their routes into [`router`].

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Context as _;
use axum::extract::{MatchedPath, Request, State};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use signxline_api::render::{NoRenderer, Renderer};
use signxline_api::{ApiState, BuildId};
use signxline_convert::{ConvertConfig, Converter, Gotenberg, NoConverter};
use signxline_oauth::{Clock, Limiter, OAuthState, ScopeLog, SystemClock, TokenKeys};
use signxline_signing::SigningState;
use signxline_store::{SchemaState, Store, StoreError};
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use crate::build_id::{build_id, build_id_of};
use crate::config::{ConfigError, Mode, check_serve_config, dev_http, signing_config};
use crate::render::pool::{RenderPool, WorkerExe};
use crate::worker::{JobHandler, PREPARE_KIND, PrepareHandler, WorkerPool};
use crate::{App, ServeRole, telemetry};

const REQUEST_ID: &str = "x-request-id";

/// What one process renders with (Plan 1.4b spec §10.4): its one render
/// pool and its build ID. `serve` builds it once, after every check that
/// can refuse and before it creates or binds anything.
pub struct RenderSetup {
    pub pool: Arc<RenderPool>,
    pub build: BuildId,
}

/// The process's one REST state: one OAuth state (its keys, clock, hosts,
/// rate limits and scope log), one [`IgnoredFieldLog`](signxline_api::IgnoredFieldLog),
/// the setup's pool as its renderer, the setup's build, the converter
/// of `convert` (Plan 1.7), and what `signing` says.
pub fn api_state(app: &App, setup: &RenderSetup) -> Arc<ApiState> {
    api_state_with(app, setup, oauth_state(app))
}

fn api_state_with(app: &App, setup: &RenderSetup, oauth: OAuthState) -> Arc<ApiState> {
    let mut state = plain_state(app, setup.pool.clone(), setup.build.clone(), oauth);
    match converter(&app.config.convert) {
        Ok(converter) => state.converter = converter,
        // `serve` has refused to start on it already.
        Err(e) => tracing::error!(error = %e, "no document can be converted"),
    }
    Arc::new(state)
}

/// The API's routes, with request IDs and request metrics: `/healthz` and
/// `/readyz` and the seal authorities' files (`/seal/…`) on every host, the
/// OAuth and console routes on the OAuth hosts only, the
/// REST routes (`/restapi`) on the REST hosts only, the signing routes on the
/// host of `signing.url` only. All use `state`, and its one OAuth state
/// (`state.oauth`).
pub fn router_with(app: Arc<App>, state: Arc<ApiState>) -> Router {
    telemetry::metrics_handle();
    let oauth = signxline_oauth::router(state.oauth.clone());
    let api = signxline_api::router(state.clone());
    let console = signxline_api::console_router(state.clone());
    let signing = match signing_config(&app.config) {
        Ok(config) => signxline_signing::router(Arc::new(SigningState {
            api: state,
            config: config.clone(),
        })),
        // `serve` has refused to start on it already.
        Err(e) => {
            tracing::error!(error = %e, "nobody can sign");
            Router::new()
        }
    };
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .merge(crate::seal::router())
        .with_state::<()>(app)
        .merge(oauth)
        .merge(console)
        .merge(api)
        .merge(signing)
        .route_layer(middleware::from_fn(keep_route))
        .layer(middleware::from_fn(track))
}

/// [`router_with`] on a new [`api_state`] of `app` and `setup`.
pub fn router(app: Arc<App>, setup: &RenderSetup) -> Router {
    let state = api_state(&app, setup);
    router_with(app, state)
}

/// A REST state without the converter.
fn plain_state(
    app: &App,
    renderer: Arc<dyn Renderer>,
    build: BuildId,
    oauth: OAuthState,
) -> ApiState {
    let mut state = ApiState::new(
        Arc::new(oauth),
        app.store.clone(),
        app.blobs.clone(),
        app.config.api,
        app.config.connect,
        renderer,
        build,
    );
    state.abuse_url = app.config.abuse_url.clone();
    state.quotas = app.config.quotas;
    state.texter = crate::config::sms_config(&app.config).expect("checked SMS configuration");
    state.mail = app
        .config
        .email
        .as_ref()
        .is_some_and(|e| e.driver == signxline_mail::Driver::Smtp);
    state.sms = state.texter.as_ref().map(|p| p.calls());
    state.whatsapp = state.texter.as_ref().is_some_and(|p| p.has_whatsapp());
    if let Some(signing) = &app.config.signing {
        state.session_idle = signing.session_idle();
        state.signing_url = Some(signing.url.clone());
    }
    if let Ok(fonts) = app.fonts() {
        state.fonts = fonts.clone();
    }
    // `check_serve_config` has refused what isn't an origin.
    state.console_frames = app.config.console.origins().unwrap_or_default();
    state.dev = app.config.server.mode == Mode::Dev;
    state
}

/// What the worker's mail and clean-up jobs need. They open no document, so
/// their state has [`NoRenderer`], and no build that a preparation could name.
pub fn signing_state(app: &App) -> Result<SigningState, ConfigError> {
    let config = signing_config(&app.config)?.clone();
    let api = plain_state(
        app,
        Arc::new(NoRenderer),
        BuildId::new("none"),
        oauth_state_with(app, None),
    );
    Ok(SigningState {
        api: Arc::new(api),
        config,
    })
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
    oauth_state_with(
        app,
        crate::config::oidc_settings(&app.config).expect("checked OAuth configuration"),
    )
}

fn oauth_state_with(app: &App, oidc: Option<signxline_oauth::oidc::Oidc>) -> OAuthState {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    OAuthState {
        signup: app.config.signup.clone(),
        oidc: oidc.map(Arc::new),
        account_oidc: crate::config::account_providers(&app.config),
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

mod accounts;

/// How often a running server asks whether the database still accepts it.
const SCHEMA_PERIOD: std::time::Duration = std::time::Duration::from_secs(5);

/// Process and account metrics, served on `server.metrics_listen` only.
pub fn metrics_router(state: Arc<ApiState>) -> Router {
    let handle = telemetry::metrics_handle();
    accounts::route(state).route("/metrics", get(move || async move { handle.render() }))
}

async fn healthz() -> &'static str {
    "ok"
}

async fn readyz(State(app): State<Arc<App>>) -> Response {
    let state = |ok: bool| if ok { "ok" } else { "error" };
    let store = app.store.ping().await.is_ok();
    let blobs = app.blobs.ping().await.is_ok();
    // A newer version can migrate the database while this server runs.
    let schema = app.store.check_schema(app.store.migrations()).await;
    let schema = matches!(
        schema,
        Ok(SchemaState::Current { .. } | SchemaState::Ahead { .. })
    );
    let status = if store && blobs && schema {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let body = serde_json::json!({
        "store": state(store), "blobs": state(blobs), "schema": state(schema)
    });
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

/// The path as the log shows it. A link's or a view's token opens an envelope,
/// so those show their route only.
fn logged_path(path: &str) -> &str {
    if path.starts_with("/console/open/") {
        "/console/open/{ticket}"
    } else if path.starts_with("/s/") {
        "/s/{token}"
    } else if path.starts_with("/signing/d/") {
        "/signing/d/{token}"
    } else if path.starts_with("/signing/view/") {
        "/signing/view/{token}"
    } else {
        path
    }
}

async fn track(mut req: Request, next: Next) -> Response {
    let started = Instant::now();
    let id = request_id(req.headers().get(REQUEST_ID));
    let header = HeaderValue::from_str(&id).expect("request IDs are visible ASCII");
    req.headers_mut().insert(REQUEST_ID, header.clone());
    let method = req.method().clone();
    let span = tracing::info_span!("request", request_id = %id, method = %method, path = %logged_path(req.uri().path()));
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
/// SIGTERM or Ctrl-C, which cancel it. If another process migrates the database
/// to a schema that this version doesn't work with, it ends with an error. `handlers` are those of the first
/// worker pool, to which it adds the prepare job's on the API's state
/// ([`PrepareHandler`]); the second sends webhook messages
/// ([`connect_handlers`](crate::worker::connect_handlers)) and the third mails
/// ([`mail_handlers`](crate::worker::mail_handlers)). Jobs in flight get
/// up to 30 s. With any role it first refuses what
/// [`check_api`](crate::config::check_api),
/// [`check_connect`](crate::config::check_connect),
/// [`check_render`](crate::config::check_render) and
/// [`check_mail_config`](crate::config::check_mail_config) refuse and, outside
/// Linux, a `render.allow_unenforced_memory_limit` that is not `true`; or a font folder or a `seal`
/// section that can't be used ([`App::fonts`], [`App::seal`]); with role `api` or
/// `all` also a configuration that [`check_serve_config`] refuses, and a
/// `server.tls` certificate or key that cannot be read. After these checks,
/// and still before it creates or binds anything, it reads the build ID
/// and builds the one render pool of the process ([`RenderSetup`]); a build
/// ID or a worker executable that cannot be read refuses the start too.
/// The API is served over TLS when `server.tls` is set, else as plain HTTP.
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
    // Every role: the worker's jobs read `api` too, and every role starts
    // render children.
    crate::config::check_api(&app.config.api)?;
    crate::config::check_connect(&app.config.connect)?;
    crate::config::check_render(&app.config.render)?;
    // Outside Linux the children's memory limit is not enforced (Plan 1.4b
    // spec §10.5): start only when the configuration says so on purpose.
    // On Linux the setting changes nothing.
    if !cfg!(target_os = "linux") {
        if !app.config.render.allow_unenforced_memory_limit {
            anyhow::bail!(
                "the render worker's memory limit is not enforced on this system; set \
                 render.allow_unenforced_memory_limit to true to start anyway"
            );
        }
        tracing::warn!(
            "the render worker's memory limit is not enforced on this system \
             (render.allow_unenforced_memory_limit is true)"
        );
    }
    app.fonts()?;
    let seal = app.seal()?;
    seal.keys.log_operator();
    seal.keys.warn_of_expiry();
    // The checks of the API roles, mail's among them. They return the TLS
    // configuration.
    let (tls, oidc) = if role == ServeRole::Worker {
        crate::config::check_mail_config(&app.config)?;
        (None, None)
    } else {
        let oidc = check_serve_config(&app.config)?;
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
        (tls, oidc)
    };
    // Every check that can refuse has passed, the `render` ranges that
    // `RenderPool::new` trusts among them. Now the one render setup and the
    // one REST state of this process (Plan 1.4b spec §10.4), before anything
    // is made or bound. The API serves this state; the worker's jobs get the
    // same one (Plan 1.4b Task 10).
    let setup = render_setup(&app, role).await?;
    let state = api_state_with(&app, &setup, oauth_state_with(&app, oidc));
    if role != ServeRole::Worker {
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
        let api_router = router_with(app.clone(), state.clone());
        let metrics_router = metrics_router(state.clone());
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
            axum::serve(metrics, metrics_router)
                .with_graceful_shutdown(stop.cancelled_owned())
                .await?;
            Ok(())
        });
    }
    if role != ServeRole::Api {
        let mut handlers = handlers;
        let workflow = Arc::new(crate::worker::WorkflowHandler(state.clone()));
        handlers.insert(signxline_api::timers::DUE_KIND, workflow.clone());
        handlers.insert(signxline_api::timers::REPAIR_KIND, workflow);
        if let Err(e) = signxline_api::timers::repair_due(&state, 100).await {
            tracing::warn!(error=%e,"startup workflow repair failed");
        }
        // Preparation and completion share the API state and render slots:
        // the same preparer, render pool, blob store and build. It has a
        // pool of its own with a worker for each job slot: a job that runs
        // has its slot, and slow drafts hold up no other kind of job.
        let prepare: Arc<dyn JobHandler> = Arc::new(PrepareHandler {
            state: state.clone(),
        });
        let complete: Arc<dyn JobHandler> = Arc::new(crate::worker::CompleteHandler {
            state: state.clone(),
        });
        let render_jobs = HashMap::from([
            (PREPARE_KIND, prepare),
            (
                signxline_api::jobs::BULK_KIND,
                Arc::new(crate::worker::BulkHandler(state.clone())) as Arc<dyn JobHandler>,
            ),
            (signxline_api::jobs::COMPLETE_KIND, complete),
        ]);
        let job_workers = app.config.render.job_workers;
        let connect = app.config.connect;
        let pools = [
            WorkerPool::new(app.clone(), handlers, 4),
            WorkerPool::new(app.clone(), render_jobs, usize::try_from(job_workers)?)
                .per_lane(job_workers.div_ceil(2)),
            WorkerPool::new(
                app.clone(),
                crate::worker::connect_handlers(&connect)?,
                usize::try_from(connect.workers)?,
            )
            .per_lane(connect.workers.div_ceil(2)),
            WorkerPool::new(app.clone(), crate::worker::mail_handlers(&app)?, 4),
        ];
        for pool in pools {
            let stop = shutdown.clone();
            tasks.spawn(async move {
                pool.run(stop).await;
                Ok(())
            });
        }
    }
    tasks.spawn(watch_schema(app.store.clone(), shutdown.clone()));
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

/// The build ID, then the render pool with the slots of `role`. The ID is
/// `app.build` when set, else the hash of `app.build_from` when set (tests
/// only), else [`build_id`]: read on the blocking pool, as hashing the
/// executable would stall the runtime's thread. An ID that cannot be read,
/// or an executable for the workers that cannot be, refuses the start; the
/// messages name no path.
async fn render_setup(app: &App, role: ServeRole) -> anyhow::Result<RenderSetup> {
    let build = match (&app.build, &app.build_from) {
        (Some(build), _) => build.clone(),
        (None, from) => {
            let from = from.clone();
            let read = tokio::task::spawn_blocking(move || match from {
                Some(path) => build_id_of(&path),
                None => build_id(),
            })
            .await
            .map_err(|_| "the hashing stopped".to_owned())
            .and_then(|read| read);
            read.map_err(|why| {
                anyhow::anyhow!("the build ID cannot be read ({why}); signxline does not start")
            })?
        }
    };
    let exe = WorkerExe::for_app(app.render_exe.as_deref())
        .context("the render worker's executable cannot be found; signxline does not start")?;
    let pool = RenderPool::new(
        &app.config.render,
        exe,
        app.config.api.document_max_bytes,
        role,
    );
    Ok(RenderSetup { pool, build })
}

/// Fails once the database no longer accepts this version, which ends the server.
/// Until it notices, the store gives its workers no more jobs. A database that
/// doesn't answer is no reason to end.
async fn watch_schema(store: Arc<dyn Store>, shutdown: CancellationToken) -> anyhow::Result<()> {
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return Ok(()),
            () = tokio::time::sleep(SCHEMA_PERIOD) => {}
        }
        // One that hangs mustn't hold up the shutdown or the next question.
        let asked = tokio::select! {
            () = shutdown.cancelled() => return Ok(()),
            asked = tokio::time::timeout(SCHEMA_PERIOD, store.check_schema(store.migrations())) => asked,
        };
        if let Ok(Err(e @ StoreError::SchemaTooNew { .. })) = asked {
            tracing::error!(error = %e, "shutting down: this version is too old for the database");
            return Err(anyhow::Error::new(e)
                .context("this version is too old for the database; start the new one"));
        }
    }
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

#[test]
fn redact_download() {
    assert_eq!(
        logged_path("/console/open/private"),
        "/console/open/{ticket}"
    );
    assert_eq!(logged_path("/signing/d/private"), "/signing/d/{token}");
}
