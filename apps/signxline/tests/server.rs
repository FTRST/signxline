//! The HTTP router: health, readiness, request IDs and metrics; and log
//! redaction.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use signxline::config::{HostsConfig, LogConfig, LogFormat};
use signxline::server::{metrics_router, router};
use signxline::{Boot, bootstrap};
use signxline_core::{AccountId, IntegrationKeyId, UserId};
use signxline_oauth::{AccessClaims, SystemClock, TokenKeys, random, token};
use signxline_store::{Account, Builtin, KeyPurpose, Membership, User, UserStatus};
use time::{Duration, OffsetDateTime};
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
    let http = router(common::app(dir.path()).await, &common::render_setup());
    let (status, body, _) = get(http, "/healthz", None).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "ok"));
}

#[tokio::test]
async fn readyz_ok() {
    let dir = tempfile::tempdir().unwrap();
    let http = router(common::app(dir.path()).await, &common::render_setup());
    let (status, body, _) = get(http, "/readyz", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap(),
        serde_json::json!({"store":"ok","blobs":"ok","schema":"ok"})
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
    let (status, body, _) = get(router(app, &common::render_setup()), "/readyz", None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap(),
        serde_json::json!({"store":"ok","blobs":"error","schema":"ok"})
    );
}

/// A newer version migrates the database while this server runs.
#[tokio::test]
async fn readyz_follows_a_newer_schema() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let store = app.store.clone();
    let http = router(app, &common::render_setup());
    let mut list = store.migrations().to_vec();
    let latest = list.last().unwrap().version;
    for (step, oldest, expected) in [
        (1, latest.to_string(), StatusCode::OK),
        (2, "this".into(), StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let sql = format!("-- oldest-server: {oldest:0>4}\nCREATE TABLE new_{step} (x INTEGER);");
        list.push(signxline_store::Migration {
            version: latest + step,
            name: ["", "a", "b"][step as usize],
            sql: Box::leak(sql.into_boxed_str()),
        });
        store.migrate_with(&list).await.unwrap();
        let (status, body, _) = get(http.clone(), "/readyz", None).await;
        assert_eq!(status, expected, "{body}");
        assert_eq!(body.contains(r#""schema":"error""#), step == 2, "{body}");
    }
}

/// The OAuth routes are merged into the API router: served on an OAuth host
/// (`localhost` in the common config) with a request ID, `404` with an
/// empty body elsewhere; `/healthz` answers on every host.
#[tokio::test]
async fn oauth_routes_merged_behind_host_check() {
    let dir = tempfile::tempdir().unwrap();
    let app = router(common::app(dir.path()).await, &common::render_setup());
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

/// The REST routes are merged into the API router (Plan 1.3 Task 6):
/// served on a REST host, with a request ID; `404` with an empty body on an
/// OAuth host (D-0132); without a token, Plan 1.2's `401`.
#[tokio::test]
async fn serve_merges_restapi() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path());
    config.hosts = HostsConfig {
        oauth: vec!["auth.example".to_owned()],
        rest: vec!["api.example".to_owned()],
    };
    let app = Arc::new(bootstrap(config, Boot::Migrate).await.unwrap());
    // The first token signing key, as `serve` makes it before it listens.
    TokenKeys::ensure_first(&*app.store, &app.keys, &SystemClock)
        .await
        .unwrap();

    // An account with one member, and a `signature` token for the member.
    let now = OffsetDateTime::now_utc();
    let account = AccountId::new();
    let user = User {
        id: UserId::new(),
        email: "rest@example.test".to_owned(),
        name: "Rest User".to_owned(),
        password_hash: None,
        status: UserStatus::Active,
        created_at: now,
    };
    let mut tx = app.store.begin().await.unwrap();
    tx.upsert_account(&Account {
        id: account,
        name: "Primary".to_owned(),
        wrapped_key: app.keys.new_account_key().1,
        settings: serde_json::json!({}),
        created_at: now,
    })
    .await
    .unwrap();
    tx.upsert_user(&user).await.unwrap();
    tx.upsert_membership(&Membership {
        user_id: user.id,
        account_id: account,
        is_default: true,
        profile: Builtin::Sender.into(),
        status: signxline_store::MemberStatus::Active,
        added_at: None,
        closed_at: None,
    })
    .await
    .unwrap();
    let client_id = IntegrationKeyId::new();
    tx.insert_integration_key(&signxline_store::IntegrationKey {
        id: client_id,
        account_id: account,
        name: "App".to_owned(),
        redirect_uris: vec![],
        allowed_scopes: vec!["signature".to_owned()],
        created_at: now,
        disabled: false,
        members_only: false,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let keys = TokenKeys::new(app.store.clone(), app.keys.clone(), Arc::new(SystemClock));
    let signer = keys.signer().await.unwrap();
    let claims = AccessClaims {
        iss: "https://auth.example".to_owned(),
        sub: user.id,
        scope: "signature".to_owned(),
        iat: now,
        exp: now + Duration::hours(1),
        client_id,
        jti: random::token().expose().to_owned(),
        accounts: vec![account],
    };
    let token = token::issue(&signer, &claims).unwrap().expose().to_owned();

    let http = router(app, &common::render_setup());
    let path = format!("/restapi/v2.1/accounts/{account}");
    let send = |host: &str, token: Option<&str>| {
        let mut req = Request::get(path.as_str()).header("host", host);
        if let Some(token) = token {
            req = req.header("authorization", format!("Bearer {token}"));
        }
        http.clone().oneshot(req.body(Body::empty()).unwrap())
    };

    let res = send("api.example", Some(&token)).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers().get("x-request-id").is_some());
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(res.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(body["accountIdGuid"], account.to_string());

    let res = send("auth.example", Some(&token)).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(res.headers().get("x-request-id").is_some());
    assert!(to_bytes(res.into_body(), 1 << 20).await.unwrap().is_empty());

    let res = send("api.example", None).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        res.headers().get("www-authenticate").map(|v| v.as_bytes()),
        Some(&b"Bearer"[..])
    );
    assert!(to_bytes(res.into_body(), 1 << 20).await.unwrap().is_empty());
}

#[tokio::test]
async fn request_id_echoed() {
    let dir = tempfile::tempdir().unwrap();
    let (_, _, id) = get(
        router(common::app(dir.path()).await, &common::render_setup()),
        "/healthz",
        Some("abc-123"),
    )
    .await;
    assert_eq!(id.as_deref(), Some("abc-123"));
}

#[tokio::test]
async fn request_id_generated_when_absent_or_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let app = router(common::app(dir.path()).await, &common::render_setup());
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
    let http = router(common::app(dir.path()).await, &common::render_setup());
    let (status, _, _) = get(http.clone(), "/metrics", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        get(http, "/metrics/accounts", None).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn metrics_counts_requests() {
    let dir = tempfile::tempdir().unwrap();
    let env = common::app(dir.path()).await;
    let state = signxline::server::api_state(&env, &common::render_setup());
    let app = router(env, &common::render_setup());
    get(app.clone(), "/healthz", None).await;
    get(app, "/no-such-route", None).await;
    let (status, text, _) = get(metrics_router(state), "/metrics", None).await;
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
                cookie = "session-secret",
                uri = "/callback?code=secret",
                query = "code=secret",
                master_key = "mk",
                accessCode = "ac",
                documentBase64 = "JVBERi0",
                password = "pw",
                kept = "visible",
                "hello"
            );
        });
        let out = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        for secret in ["secret", "abc", "mk\"", "\"ac\"", "JVBERi0", "pw"] {
            assert!(!out.contains(secret), "{format:?} leaked {secret}: {out}");
        }
        assert!(
            out.contains("visible") && out.contains("hello") && out.contains("r-1"),
            "{format:?}: {out}"
        );
    }
}

/// The worker role checks the `api` ranges too: its purge job reads the
/// draft retention, and `check_serve_config` runs for `api` and `all` only.
#[tokio::test]
async fn worker_checks_api_limits() {
    worker_refuses("api.draft_retention_days", |config| {
        config.api.draft_retention_days = 0;
    })
    .await;
}

/// It is the worker that sends webhooks.
#[tokio::test]
async fn worker_checks_connect_limits() {
    worker_refuses("connect.workers", |config| config.connect.workers = 0).await;
}

/// The fonts are checked in `serve` too, not only by the command.
#[tokio::test]
async fn worker_checks_the_font_folder() {
    worker_refuses("completion.font_dir", |config| {
        config.completion.font_dir = Some("no-such-folder".into());
    })
    .await;
}

async fn worker_refuses(key: &str, change: impl FnOnce(&mut signxline::config::Config)) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path());
    change(&mut config);
    let mut app = bootstrap(config, Boot::Migrate).await.unwrap();
    common::set_render_for_tests(&mut app);
    let app = std::sync::Arc::new(app);
    // Already cancelled: without the check the worker stops at once with
    // `Ok`, and the test fails rather than hangs.
    let shutdown = tokio_util::sync::CancellationToken::new();
    shutdown.cancel();
    let err = signxline::server::serve(
        app,
        signxline::ServeRole::Worker,
        std::collections::HashMap::new(),
        shutdown,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains(key), "{err}");
}

/// A build ID that cannot be read refuses the start before anything is
/// made or bound (Plan 1.4b Task 9a): no token signing key, no `serving`
/// line (`run` writes it right after the binds), and the listen port can be
/// bound again at once; with the worker role too. The message names the
/// build ID and no path.
#[tokio::test]
#[tracing_test::traced_test]
async fn unreadable_build_id_refuses_before_anything() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path());
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let listen = free.local_addr().unwrap();
    drop(free);
    config.server.listen = listen;
    let mut app = bootstrap(config, Boot::Migrate).await.unwrap();
    app.render_exe = Some(std::path::PathBuf::from(common::EXE));
    app.build = None;
    app.build_from = Some(dir.path().join("no-such-signxline"));
    let app = Arc::new(app);
    for role in [signxline::ServeRole::All, signxline::ServeRole::Worker] {
        // Already cancelled: a start that is not refused ends at once with
        // `Ok`, and the test fails rather than hangs.
        let shutdown = tokio_util::sync::CancellationToken::new();
        shutdown.cancel();
        let err = signxline::server::serve(
            app.clone(),
            role,
            std::collections::HashMap::new(),
            shutdown,
        )
        .await
        .expect_err("a build ID that cannot be read refuses the start");
        assert!(err.to_string().contains("build ID"), "{role:?}: {err}");
        let text = format!("{err:#}");
        assert!(!text.contains("no-such-signxline"), "{role:?}: {text}");
    }
    let mut tx = app.store.begin().await.unwrap();
    let found = tx.signing_keys(KeyPurpose::Token).await.unwrap();
    tx.rollback().await.unwrap();
    assert!(found.is_empty(), "{found:?}");
    assert!(!logs_contain("serving"));
    std::net::TcpListener::bind(listen).expect("the listen port is still free");
}

#[tokio::test]
async fn oidc_startup_checks_are_local() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = common::app(dir.path()).await;
    let cfg = &mut std::sync::Arc::get_mut(&mut app).unwrap().config;
    cfg.oidc = Some(signxline_oauth::oidc::OidcConfig {
        ca_file: Some(
            signxline::devcerts::write_dev_certs(&dir.path().join("certs"), &[], false)
                .unwrap()
                .ca_cert,
        ),
        name: "Example".into(),
        issuer: "http://127.0.0.1:1".into(),
        client_id: "client".into(),
        client_secret: Some(signxline_core::Secret("not-shown".into())),
        ..Default::default()
    });
    let refused = |cfg: &signxline::config::Config| {
        signxline::config::check_serve_config(cfg)
            .unwrap_err()
            .to_string()
    };
    assert!(refused(cfg).contains("oauth_url"));
    cfg.oauth_url = Some("https://other.example".parse().unwrap());
    assert!(refused(cfg).contains("hosts.oauth"));
    cfg.oauth_url = Some("http://localhost:8080".parse().unwrap());
    signxline::config::check_serve_config(cfg).unwrap();
    let state = signxline::server::api_state(&app, &common::render_setup());
    assert_eq!(
        state.oauth.oidc.as_ref().unwrap().callback.as_str(),
        "http://localhost:8080/oauth/oidc/callback"
    );
    let http = signxline::server::router_with(app, state);
    assert_eq!(get(http, "/readyz", None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn account_metrics() {
    let e = common::rest::rest(|c| {
        c.quotas.users = Some(4);
        c.quotas.storage_mib = Some(8);
        c.quotas.recipients_per_day = Some(12);
    })
    .await;
    let mut tx = e.app.store.begin().await.unwrap();
    let lock = tx.change_rights(e.account).await.unwrap();
    tx.set_quota(&lock, "users", Some(Some(0))).await.unwrap();
    tx.set_quota(&lock, "storage_mib", Some(None))
        .await
        .unwrap();
    tx.set_suspension(
        &lock,
        Some(&signxline_store::Suspension {
            level: signxline_store::SuspensionLevel::Sending,
            reason: "private".into(),
            since: OffsetDateTime::now_utc(),
        }),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let metrics = metrics_router(e.state.clone());
    let scrape = async || get(metrics.clone(), "/metrics/accounts", None).await;
    let (status, text, _) = scrape().await;
    assert_eq!(status, StatusCode::OK);
    let label = format!(r#"account="{}""#, e.account);
    for sample in [
        "envelopes_sent_total",
        "recipients_total",
        "storage_bytes",
        "api_calls_total",
    ] {
        assert!(
            text.contains(&format!("signxline_account_{sample}{{{label}}} 0")),
            "{text}"
        );
    }
    for sample in [
        "users{*} 1",
        r#"quota{*,limit="users"} 0"#,
        r#"quota{*,limit="recipients_per_day"} 12"#,
        r#"suspended{*,level="sending"} 1"#,
    ] {
        let sample = sample.replace('*', &label);
        assert!(
            text.contains(&format!("signxline_account_{sample}")),
            "{text}"
        );
    }
    for absent in ["storage_mib", "private", "Primary", "@", "Admin"] {
        assert!(!text.contains(absent));
    }
    e.call(axum::http::Method::GET, "", serde_json::Value::Null)
        .await;
    assert!(
        scrape()
            .await
            .1
            .contains(&format!("signxline_account_api_calls_total{{{label}}} 1"))
    );
    assert!(
        !get(metrics, "/metrics", None)
            .await
            .1
            .contains("signxline_account_")
    );
}
