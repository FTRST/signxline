#[macro_use]
mod common;

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::Request,
    response::Response,
};
use common::{OAUTH_HOST, env, on_postgres};
use serde_json::{Value, json};
use signxline_core::Secret;
use signxline_store::Role;
use tower::ServiceExt;

on_both_databases! {
    first_list,
    shell_assets,
    console_upgrade,
    console_totp,
}

async fn send(
    app: &Router,
    path: &str,
    cookie: &str,
    form: Option<&str>,
    binding: Option<&Value>,
) -> Response {
    let mut req = Request::builder()
        .uri(path)
        .header("host", OAUTH_HOST)
        .header("cookie", cookie)
        .extension(ConnectInfo(
            "127.0.0.1:1234".parse::<std::net::SocketAddr>().unwrap(),
        ));
    if form.is_some() {
        req = req
            .method("POST")
            .header("content-type", "application/x-www-form-urlencoded");
    }
    if let Some(s) = binding {
        for key in ["account", "scope"] {
            req = req.header(format!("x-console-{key}"), s[key].as_str().unwrap());
        }
    }
    app.clone()
        .oneshot(
            req.body(Body::from(form.unwrap_or_default().to_owned()))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn body(r: Response) -> String {
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["cache-control"], "no-store");
    String::from_utf8(to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap()
}

fn cookie(r: &Response, name: &str) -> String {
    r.headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap())
        .find(|s| s.starts_with(name))
        .unwrap()
        .to_owned()
}

fn hidden<'a>(html: &'a str, key: &str) -> &'a str {
    html.split_once(&format!("name=\"{key}\" value=\""))
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap()
}

async fn first_list() {
    let mut e = env().await;
    e.a.id = "00000000-0000-4000-8000-000000000042".parse().unwrap();
    let mut pat = e.add_user("Pat", "pat@example.test").await;
    pat.password_hash =
        Some(signxline_oauth::password::hash_password(&Secret("passphrase".into())).unwrap());
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_account(&e.a).await.unwrap();
    tx.upsert_user(&pat).await.unwrap();
    tx.commit().await.unwrap();
    e.add_member(pat.id, e.a.id, Role::Sender).await;
    e.add_member(e.admin_a.id, e.a.id, Role::Admin).await;
    let mut lease = None;
    for (user, subject) in [(&pat, "Lease"), (&e.admin_a, "Private")] {
        let token = e.token_a(user).await;
        let id = e
            .create_envelope(&token, &json!({"emailSubject":subject,"status":"created"}))
            .await;
        if user.id == pat.id {
            lease = Some(id);
        }
    }
    let app = e
        .app
        .clone()
        .merge(signxline_api::console_router(e.api.clone()))
        .merge(signxline_oauth::router(e.oauth.clone()));
    let page = send(&app, "/console/login", "", None, None).await;
    assert_eq!(page.status(), 200);
    let pre = cookie(&page, "signxline_pre=");
    let pre = pre.split(';').next().unwrap();
    let html = body(page).await;
    let form = format!(
        "request_id={}&csrf={}&email=pat@example.test&password=passphrase",
        hidden(&html, "request_id"),
        hidden(&html, "csrf")
    );
    for (i, binding) in ["signxline_pre=wrong", pre, pre].into_iter().enumerate() {
        let r = send(&app, "/oauth/login", binding, Some(&form), None).await;
        if i != 1 {
            assert_eq!(counts(&e).await, if i == 0 { (1, 0, 0) } else { (0, 1, 0) });
            assert!(r.status().is_client_error());
            assert!(!r.headers().contains_key("set-cookie"));
            continue;
        }
        assert_eq!(r.status(), 303);
        assert_eq!(r.headers()["location"], "/console/");
        let grant = cookie(&r, "__Host-signxline_console=");
        for attr in ["Secure", "HttpOnly", "Path=/", "SameSite=Lax"] {
            assert!(grant.contains(attr));
        }
        assert_eq!(counts(&e).await, (0, 1, 0));
        let shell = send(&app, "/console/", "", None, None).await;
        if std::path::Path::new("../../apps/console/dist/index.html").exists() {
            assert!(body(shell).await.contains("/console/assets/"));
        } else {
            assert_eq!(shell.status(), 503);
        }
        let c = grant.split(';').next().unwrap();
        let s: Value = serde_json::from_str(
            &body(send(&app, "/console/api/session", c, None, None).await).await,
        )
        .unwrap();
        assert_eq!(s["account"], json!(e.a.id));
        assert_eq!(s["name"], e.a.name);
        assert_ne!(s["csrf"], s["scope"]);
        let path = "/console/api/envelopes";
        assert!(
            send(&app, path, c, None, None)
                .await
                .status()
                .is_client_error()
        );
        let list: Value =
            serde_json::from_str(&body(send(&app, path, c, None, Some(&s)).await).await).unwrap();
        assert_eq!(
            list,
            json!({"rows":[{"id":lease.unwrap(),"subject":"Lease","owner":pat.id,"status":"created"}]})
        );
    }
}

async fn counts(e: &common::Env) -> (i64, i64, i64) {
    const SQL: &str = "SELECT (SELECT count(*) FROM console_pending),
 (SELECT count(*) FROM console_grant),
 (SELECT count(*) FROM integration_key)+(SELECT count(*) FROM consent)
 +(SELECT count(*) FROM auth_request)+(SELECT count(*) FROM auth_code)
 +(SELECT count(*) FROM refresh_token)";
    if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        let result = sqlx::query_as(SQL).fetch_one(&pool).await.unwrap();
        pool.close().await;
        result
    } else {
        let url = format!(
            "sqlite://{}",
            e.blob_dir.parent().unwrap().join("db.sqlite").display()
        );
        let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
        let result = sqlx::query_as(SQL).fetch_one(&pool).await.unwrap();
        pool.close().await;
        result
    }
}

async fn console_upgrade() {
    use signxline_store::{Store, postgres::PgStore, sqlite::SqliteStore};
    let dir = tempfile::tempdir().unwrap();
    let store: Box<dyn Store> = match common::POSTGRES.try_with(Clone::clone) {
        Ok(url) => Box::new(PgStore::open(&url).await.unwrap()),
        Err(_) => Box::new(
            SqliteStore::open(&format!(
                "sqlite://{}?mode=rwc",
                dir.path().join("upgrade.db").display()
            ))
            .await
            .unwrap(),
        ),
    };
    let all = store.migrations();
    let index = all.iter().position(|m| m.name == "console_login").unwrap();
    store.migrate_with(&all[..index]).await.unwrap();
    store.migrate().await.unwrap();
    let now = common::t0();
    let mut tx = store.begin().await.unwrap();
    tx.insert_console_pending([1; 32], [2; 32], now + time::Duration::minutes(10))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.take_console_pending([1; 32], [2; 32], now)
            .await
            .unwrap()
    );
    let grant = signxline_store::ConsoleGrant {
        scope: "scope".into(),
        session_hash: [2; 32],
        user_id: signxline_core::UserId::new(),
        account_id: None,
        expires_at: now + time::Duration::hours(8),
    };
    assert!(tx.insert_console_grant([3; 32], &grant).await.is_err());
    tx.rollback().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    assert!(tx.console_pending([1; 32], [2; 32], now).await.unwrap());
    assert!(
        !tx.console_pending([1; 32], [2; 32], now + time::Duration::minutes(10))
            .await
            .unwrap()
    );
    tx.rollback().await.unwrap();
}

async fn console_totp() {
    use signxline_core::{
        SecretPurpose,
        totp::{totp_code, totp_step},
    };
    use signxline_oauth::{Clock, random};
    use time::Duration;
    let e = env().await;
    let app = e
        .app
        .clone()
        .merge(signxline_api::console_router(e.api.clone()))
        .merge(signxline_oauth::router(e.oauth.clone()));
    let user = e.sender_a.id;
    let secret = random::bytes::<20>();
    let sealed = e
        .ring
        .seal_secret(SecretPurpose::Totp, &user.to_string(), &secret);
    let session = random::token();
    let start = e.clock.now();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_login_session(&signxline_store::LoginSession {
        session_hash: random::hash(session.expose()),
        user_id: user,
        created_at: start,
        expires_at: start + Duration::hours(8),
        totp_passed: false,
        totp_failures: 0,
    })
    .await
    .unwrap();
    assert!(tx.set_totp_secret(user, Some(&sealed)).await.unwrap());
    tx.commit().await.unwrap();
    let old = format!("signxline_session={}", session.expose());
    let page = body(send(&app, "/console/login", &old, None, None).await).await;
    assert_eq!(counts(&e).await, (1, 0, 0));
    e.clock.advance(Duration::minutes(2));
    let form = format!(
        "request_id={}&csrf={}&code={:06}",
        hidden(&page, "request_id"),
        hidden(&page, "csrf"),
        totp_code(&secret, totp_step(e.clock.now()))
    );
    let r = send(&app, "/oauth/login/totp", &old, Some(&form), None).await;
    assert_eq!(r.status(), 303);
    let grant = cookie(&r, "__Host-signxline_console=");
    let grant = grant.split(';').next().unwrap();
    assert_eq!(counts(&e).await, (0, 1, 0));
    let path = "/console/api/session";
    assert_eq!(send(&app, path, grant, None, None).await.status(), 200);
    e.clock.set(start + Duration::hours(8));
    assert_eq!(send(&app, path, grant, None, None).await.status(), 401);
}

async fn shell_assets() {
    use std::io::Read;
    let e = env().await;
    let app = e
        .app
        .clone()
        .merge(signxline_api::console_router(e.api.clone()))
        .merge(signxline_oauth::router(e.oauth.clone()));
    assert_eq!(
        send(&app, "/oauth/userinfo", "", None, None).await.status(),
        401
    );
    let account = format!("/restapi/v2.1/accounts/{}", e.a.id);
    for (path, expected) in [("/console/", 404), (account.as_str(), 401)] {
        let r = app
            .clone()
            .oneshot(
                Request::get(path)
                    .header("host", common::REST_HOST)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), expected);
        if expected == 404 {
            assert_eq!(r.headers()["cache-control"], "no-store");
        }
    }
    let page = send(&app, "/console/", "", None, None).await;
    assert!(
        page.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("frame-ancestors 'none'")
    );
    let html = body(page).await;
    let mut count = 0;
    for path in html
        .split('"')
        .filter(|p| p.starts_with("/console/assets/"))
    {
        count += 1;
        assert!(path.contains('-'));
        let plain = send(&app, path, "", None, None).await;
        assert_eq!(
            plain.headers()["cache-control"],
            "public, max-age=31536000, immutable"
        );
        assert_eq!(plain.headers()["vary"], "accept-encoding");
        let packed = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header("host", OAUTH_HOST)
                    .header("accept-encoding", "gzip")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(packed.headers()["content-encoding"], "gzip");
        let bytes = to_bytes(packed.into_body(), 1 << 24).await.unwrap();
        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(&bytes[..])
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, to_bytes(plain.into_body(), 1 << 24).await.unwrap());
    }
    assert!(count > 0, "run `make console` first");
    for path in ["/console/fake", "/console/assets/missing.js"] {
        let r = send(&app, path, "", None, None).await;
        assert_eq!(r.status(), 404);
        assert_eq!(r.headers()["cache-control"], "no-store");
        assert_eq!(r.headers()["referrer-policy"], "no-referrer");
        assert_eq!(r.headers()["x-content-type-options"], "nosniff");
        assert!(r.headers().contains_key("content-security-policy"));
    }
}
