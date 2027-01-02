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
use sha2::{Digest, Sha256};
use signxline_core::Secret;
use signxline_oauth::{Clock, random};
use signxline_store::Builtin;
use time::Duration;
use tower::ServiceExt;

on_both_databases! {
    console_members, console_members_grants, console_members_race, console_members_limits, console_brands, console_brand_edit, console_group_brands, console_desktop, console_keys, console_keys_limits, console_operator,
    login_lock_order,organize_without_upload,disabled_fields, account_defaults, denied_cells, one_open, visit_ends, first_exit, moving_limit, view_contract, frame_policy, frame_default,
    bin_race, lost_save,
    stage_once, file_dependencies, phone_people, whatsapp_people, phone_edits, phone_edits_without_provider, people_rules, bulk_lock, workflow_kept, page_window, field_box, field_types, review_mail, correct_mail, one_send, revoked_stage, mixed_prepare, mixed_race, mixed_failure,
group_review, text_review,
    full_slots, crowded_draft, long_lists, upload_room, one_review, abandoned_review,
    missing,
    edit_counter, hostile_text, revoked_download, remaining_account, evidence, first_list,
    list_page,
    access_fields,
    mixed_logout,
    removed_membership,
    logout_binding,
    session_names,
    viewer_console, upload_right_taken, console_without_api,
    old_tab, anonymous,
    factor_gate,
    issue_deadlines,
    added_factor,
    no_membership,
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

fn shell_available(page: &Response) -> bool {
    if page.status() != 503 {
        return true;
    }
    assert!(
        std::env::var_os("CI").is_none(),
        "run make console before building the server"
    );
    false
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
    e.add_member(pat.id, e.a.id, Builtin::Sender).await;
    e.add_member(e.admin_a.id, e.a.id, Builtin::Admin).await;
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
    let app = routes(&e);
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
    let second = send(&app, "/console/login", "", None, None).await;
    let other = cookie(&second, "signxline_pre=");
    let other = other.split(';').next().unwrap();
    let second = body(second).await;
    assert_ne!(other, pre);
    let crossed = form.replace(hidden(&html, "csrf"), hidden(&second, "csrf"));
    let refused = send(&app, "/oauth/login", other, Some(&crossed), None).await;
    assert!(refused.status().is_client_error());
    assert!(!refused.headers().contains_key("set-cookie"));
    // The two are the integration keys of the tokens above.
    assert_eq!(counts(&e).await, (2, 0, 2));
    let mut tx = e.store.begin().await.unwrap();
    for (page, binding) in [(&html, pre), (&second, other)] {
        assert!(
            tx.console_pending(
                random::hash(hidden(page, "request_id")),
                random::hash(binding.split_once('=').unwrap().1),
                e.clock.now()
            )
            .await
            .unwrap()
        );
    }
    tx.rollback().await.unwrap();
    for replay in [false, true] {
        let r = send(&app, "/oauth/login", pre, Some(&form), None).await;
        assert_eq!(counts(&e).await, (1, 1, 2));
        if replay {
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
        let shell = send(&app, "/console/", "", None, None).await;
        if shell_available(&shell) {
            assert!(body(shell).await.contains("/console/assets/"));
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
            json!({"total":1,"rows":[{
                "nextPeople":[],
                "changedAt": common::t0().format(&time::format_description::well_known::Rfc3339).unwrap(),
                "id":lease.unwrap(),"subject":"Lease","owner":pat.id,"status":"created"
            }]})
        );
    }
}

async fn counts(e: &common::Env) -> (i64, i64, i64) {
    const SQL: &str = "SELECT (SELECT count(*) FROM console_pending),
 (SELECT count(*) FROM console_grant),
 (SELECT count(*) FROM integration_key)+(SELECT count(*) FROM consent)
 +(SELECT count(*) FROM auth_request)+(SELECT count(*) FROM auth_code)
 +(SELECT count(*) FROM refresh_token)";
    query_counts(e, SQL).await
}

async fn access_counts(e: &common::Env) -> (i64, i64, i64) {
    query_counts(e,"SELECT (SELECT count(*) FROM console_access WHERE outcome='denied' AND kind='logout' AND actor_id IS NOT NULL AND account_id IS NOT NULL),
    (SELECT count(*) FROM console_access WHERE outcome='success' AND kind='logout'),
    (SELECT count(*) FROM console_access WHERE request_id IS NOT NULL)").await
}

async fn query_counts(e: &common::Env, sql: &'static str) -> (i64, i64, i64) {
    if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        let result = sqlx::query_as(sql).fetch_one(&pool).await.unwrap();
        pool.close().await;
        result
    } else {
        let url = format!(
            "sqlite://{}",
            e.blob_dir.parent().unwrap().join("db.sqlite").display()
        );
        let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
        let result = sqlx::query_as(sql).fetch_one(&pool).await.unwrap();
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
            .is_some()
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
    let e = env().await;
    let app = routes(&e);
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
    // Reach the client check with a valid session token and no factor gate.
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.set_totp_secret(user, None).await.unwrap());
    tx.commit().await.unwrap();
    let consent = format!(
        "request_id={}&csrf={}&decision=allow",
        hidden(&page, "request_id"),
        hidden(&page, "csrf")
    );
    assert!(
        send(&app, "/oauth/consent", &old, Some(&consent), None)
            .await
            .status()
            .is_client_error()
    );
    assert_eq!(counts(&e).await, (1, 0, 0));
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.set_totp_secret(user, Some(&sealed)).await.unwrap());
    tx.commit().await.unwrap();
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
    let app = routes(&e);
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
    if !shell_available(&page) {
        return;
    }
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

fn routes(e: &common::Env) -> Router {
    e.app
        .clone()
        .merge(signxline_api::console_router(e.api.clone()))
        .merge(signxline_oauth::router(e.oauth.clone()))
}

async fn login_cookie(e: &common::Env, remaining: Duration) -> String {
    let secret = random::token();
    let expires_at = e.clock.now() + remaining;
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_login_session(&signxline_store::LoginSession {
        session_hash: random::hash(secret.expose()),
        user_id: e.sender_a.id,
        created_at: expires_at - Duration::hours(8),
        expires_at,
        totp_passed: false,
        totp_failures: 0,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    format!("signxline_session={}", secret.expose())
}

fn hooked_login(e: &common::Env) -> Router {
    use signxline_oauth::{OAuthState, TokenKeys};
    let store = e.api.store.clone();
    signxline_oauth::console::login_router(std::sync::Arc::new(OAuthState {
        signup: Default::default(),
        oidc: None,
        account_oidc: None,
        token_keys: TokenKeys::new(store.clone(), e.ring.clone(), e.clock.clone()),
        store,
        keyring: e.ring.clone(),
        clock: e.clock.clone(),
        hosts: e.oauth.hosts.clone(),
        limits: e.oauth.limits,
        dev_http: true,
        scope_log: Default::default(),
        limiter: Default::default(),
    }))
}

async fn login_lock_order() {
    let e = env().await;
    let c = login_cookie(&e, Duration::hours(8)).await;
    e.faults.order.lock().unwrap().clear();
    let r = send(&hooked_login(&e), "/console/login", &c, None, None).await;
    assert!(r.status().is_redirection());
    assert_eq!(
        *e.faults.order.lock().unwrap(),
        ["share_rights", "hold_console_login", "rights_of"]
    );
}

async fn organize_without_upload() {
    let e = common::env_pdf().await;
    let app = routes(&e);
    let (c, _) = signed_in(&e, &app).await;
    let token = e.token_a(&e.sender_a).await;
    let id=e.create_envelope(&token,&json!({"status":"created","documents":[common::inline_doc(1,&common::pdf::letter_hello()),common::inline_doc(2,&common::pdf::letter_hello())]})).await;
    let query = if common::POSTGRES.try_with(Clone::clone).is_ok() {
        "UPDATE permission_profile SET settings=jsonb_set(settings,'{disableDocumentUpload}','true') WHERE builtin='sender'"
    } else {
        "UPDATE permission_profile SET settings=json_set(settings,'$.disableDocumentUpload',json('true')) WHERE builtin='sender'"
    };
    execute(&e, query).await;
    let s: Value =
        serde_json::from_str(&body(send(&app, "/console/api/session", &c, None, None).await).await)
            .unwrap();
    let snap = console_snapshot(&app, &c, &s, id).await;
    for r in [&s, &snap] {
        let rights = r["rights"].as_array().unwrap();
        assert!(rights.contains(&json!("organize")));
        assert!(!rights.contains(&json!("files")));
    }
    for (edit, status) in [
        (json!({"op":"addFile","handle":"unused"}), 403),
        (
            json!({"op":"replaceFile","id":"2","handle":"unused","deleteIds":[]}),
            403,
        ),
        (json!({"op":"orderFiles","ids":["2","1"]}), 200),
        (json!({"op":"removeFile","id":"2","deleteIds":[]}), 200),
    ] {
        let snap = console_snapshot(&app, &c, &s, id).await;
        let r = write(
            &app,
            &c,
            &s,
            "PATCH",
            &format!("envelopes/{id}"),
            snap["revision"].as_str(),
            &json!({"edits":[edit]}),
        )
        .await;
        assert_eq!(r.status(), status, "{}", body(r).await);
    }
}

async fn issue_deadlines() {
    let e = env().await;
    let app = hooked_login(&e);
    for minutes in [10, 1] {
        let c = login_cookie(&e, Duration::minutes(if minutes == 10 { 480 } else { 1 })).await;
        *e.faults.advance_on_login.lock().unwrap() =
            Some((e.clock.clone(), Duration::minutes(minutes)));
        let r = send(&app, "/console/login", &c, None, None).await;
        assert!(r.status().is_client_error());
        assert_eq!(counts(&e).await, (1, 0, 0));
        e.clock.advance(Duration::minutes(10));
        signxline_oauth::cleanup::run(&*e.store, e.clock.now())
            .await
            .unwrap();
        assert_eq!(counts(&e).await, (0, 0, 0));
    }
}

async fn added_factor() {
    let e = env().await;
    let c = login_cookie(&e, Duration::hours(8)).await;
    let id = e.sender_a.id;
    let sealed = e.ring.seal_secret(
        signxline_core::SecretPurpose::Totp,
        &id.to_string(),
        &random::bytes::<20>(),
    );
    let store = e.store.clone();
    e.faults.set_after_rollback(0, async move {
        let mut tx = store.begin().await.unwrap();
        assert!(tx.set_totp_secret(id, Some(&sealed)).await.unwrap());
        tx.commit().await.unwrap();
    });
    let r = send(&hooked_login(&e), "/console/login", &c, None, None).await;
    assert!(r.status().is_client_error());
    assert_eq!(counts(&e).await, (1, 0, 0));
}

async fn signed_in(e: &common::Env, app: &Router) -> (String, Value) {
    let login = login_cookie(e, Duration::hours(8)).await;
    let r = send(app, "/console/login", &login, None, None).await;
    let grant = cookie(&r, "__Host-signxline_console=");
    let cookies = format!("{login}; {}", grant.split(';').next().unwrap());
    let s = serde_json::from_str(
        &body(send(app, "/console/api/session", &cookies, None, None).await).await,
    )
    .unwrap();
    (cookies, s)
}

async fn post_logout(
    app: &Router,
    c: &str,
    s: &Value,
    host: &str,
    origin: Option<&str>,
    csrf: &str,
) -> Response {
    let mut r = Request::post("/console/api/logout")
        .header("host", host)
        .header("cookie", c)
        .header("content-type", "application/json")
        .header("x-console-scope", s["scope"].as_str().unwrap())
        .header("x-request-id", "logout-test")
        .header("x-console-csrf", csrf);
    if let Some(a) = s["account"].as_str() {
        r = r.header("x-console-account", a);
    }
    if let Some(o) = origin {
        r = r.header("origin", o);
    }
    app.clone()
        .oneshot(r.body(Body::from("{}")).unwrap())
        .await
        .unwrap()
}

async fn factor_gate() {
    let e = env().await;
    let app = routes(&e);
    let origin = Some("http://auth.example");
    for path in ["/console/api/logout", "/logout", "/oauth/logout"] {
        let (c, s) = signed_in(&e, &app).await;
        let csrf = s["csrf"].as_str().unwrap();
        let r = if path.starts_with("/console") {
            for (host, o, t, status) in [
                (common::REST_HOST, origin, csrf, 404),
                (OAUTH_HOST, None, csrf, 403),
                (OAUTH_HOST, Some("http://auth.example:81"), csrf, 403),
                (OAUTH_HOST, origin, "bad", 403),
            ] {
                assert_eq!(post_logout(&app, &c, &s, host, o, t).await.status(), status);
                assert_eq!(counts(&e).await, (0, 1, 0));
            }
            e.faults.set_commit(common::CommitMode::Fail);
            assert!(
                post_logout(&app, &c, &s, OAUTH_HOST, origin, csrf)
                    .await
                    .status()
                    .is_server_error()
            );
            e.faults.set_commit(common::CommitMode::Pass);
            assert_eq!(counts(&e).await, (0, 1, 0));
            assert_eq!(access_counts(&e).await, (3, 0, 3));
            assert_eq!(s["accounts"][0]["id"], json!(e.a.id));
            assert_eq!(s["accounts"][0]["role"], "sender");
            assert_eq!(s["maxBytes"], e.api.config.envelope_max_bytes);
            assert_eq!(s["maxFiles"], 1000);
            assert!(s["expiresAt"].is_string());
            post_logout(&app, &c, &s, OAUTH_HOST, origin, csrf).await
        } else {
            let cookies = if path == "/logout" {
                c.split_once("; ").unwrap().1
            } else {
                &c
            };
            send(&app, path, cookies, None, None).await
        };
        assert!(r.status().is_success());
        assert_eq!(access_counts(&e).await, (3, 1, 4));
        for name in ["signxline_session=", "__Host-signxline_console="] {
            assert!(cookie(&r, name).contains("Max-Age=0"));
        }
        assert_eq!(
            send(&app, "/console/api/session", &c, None, None)
                .await
                .status(),
            401
        );
        assert_eq!(
            send(&app, "/console/login", &c, None, None).await.status(),
            200
        );
        assert_eq!(counts(&e).await.1, 0);
        e.clock.advance(Duration::minutes(10));
        signxline_oauth::cleanup::run(&*e.store, e.clock.now())
            .await
            .unwrap();
        assert_eq!(counts(&e).await, (0, 0, 0));
    }
}

async fn no_membership() {
    let e = env().await;
    let mut tx = e.store.begin().await.unwrap();
    for m in tx.memberships_for_user(e.sender_a.id).await.unwrap() {
        tx.delete_membership(m.user_id, m.account_id).await.unwrap();
    }
    tx.commit().await.unwrap();
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    assert_eq!(s["accounts"], json!([]));
    assert_eq!(s["rights"], json!(["logout"]));
    assert_eq!(
        send(&app, "/console/api/envelopes", &c, None, None)
            .await
            .status(),
        403
    );
    assert_eq!(
        post_logout(
            &app,
            &c,
            &s,
            OAUTH_HOST,
            Some("http://auth.example"),
            s["csrf"].as_str().unwrap()
        )
        .await
        .status(),
        204
    );
}

#[tokio::test]
async fn postgres_logout_during_read() {
    on_postgres(async {
        let e = env().await;
        let app = routes(&e);
        let (c, _) = signed_in(&e, &app).await;
        let pool = sqlx::PgPool::connect(&common::POSTGRES.with(Clone::clone))
            .await
            .unwrap();
        let mut logout = pool.begin().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid() FROM login_session FOR UPDATE")
            .fetch_one(&mut *logout)
            .await
            .unwrap();
        let read = send(&app, "/console/api/session", &c, None, None);
        let mut read = std::pin::pin!(read);
        blocked(&pool, pid, read.as_mut()).await;
        sqlx::query("DELETE FROM login_session")
            .execute(&mut *logout)
            .await
            .unwrap();
        logout.commit().await.unwrap();
        let r = read.await;
        assert_eq!(r.status(), 401);
        pool.close().await;
    })
    .await;
}

async fn anonymous() {
    let e = env().await;
    let app = routes(&e);
    for c in ["", "__Host-signxline_console=unknown"] {
        assert_eq!(
            send(&app, "/console/api/session", c, None, None)
                .await
                .status(),
            401
        );
    }
    assert_eq!(
        query_counts(
            &e,
            "SELECT count(*), count(actor_id), count(account_id) FROM console_access"
        )
        .await,
        (0, 0, 0)
    );
}

async fn old_tab() {
    let e = env().await;
    let app = routes(&e);
    let (old, s) = signed_in(&e, &app).await;
    e.add_member(e.admin_a.id, e.b.id, Builtin::Sender).await;
    e.add_member(e.sender_a.id, e.b.id, Builtin::Admin).await;
    let mut own = Vec::new();
    for account in [e.a.id, e.b.id] {
        for user in [&e.sender_a, &e.admin_a] {
            let token = e.token(user, account, &["signature"]).await;
            let (status, _, row) = e
                .call(
                    "Envelopes_PostEnvelopes",
                    axum::http::Method::POST,
                    &common::account_path(account, "/envelopes"),
                    Some(&token),
                    Some(
                        &json!({"emailSubject":format!("{account} {}",user.id),"status":"created"}),
                    ),
                )
                .await;
            assert_eq!(status, 201, "{row}");
            if user.id == e.sender_a.id {
                own.push(row["envelopeId"].clone());
            }
        }
    }
    let rows = async |cookie: &str, session: &Value| {
        let data: Value = serde_json::from_str(
            &body(send(&app, "/console/api/envelopes", cookie, None, Some(session)).await).await,
        )
        .unwrap();
        data["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(rows(&old, &s).await, own[..1]);
    e.clock.advance(Duration::hours(7));
    let switch = || {
        app.clone().oneshot(
            Request::post("/console/api/account")
                .header("host", OAUTH_HOST)
                .header("origin", "http://auth.example")
                .header("cookie", &old)
                .header("content-type", "application/json")
                .header("x-console-account", e.a.id.to_string())
                .header("x-console-scope", s["scope"].as_str().unwrap())
                .header("x-console-csrf", s["csrf"].as_str().unwrap())
                .body(Body::from(json!({"accountId":e.b.id}).to_string()))
                .unwrap(),
        )
    };
    e.add_member(e.sender_a.id, e.b.id, Builtin::Admin).await;
    if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT account_id FROM account_rights WHERE account_id=$1 FOR UPDATE")
            .bind(e.b.id.to_string())
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        let pid: i32 = sqlx::query_scalar(
            "DELETE FROM membership WHERE user_id=$1 AND account_id=$2 RETURNING pg_backend_pid()",
        )
        .bind(e.sender_a.id.to_string())
        .bind(e.b.id.to_string())
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let mut request = std::pin::pin!(switch());
        blocked(&pool, pid, request.as_mut()).await;
        tx.commit().await.unwrap();
        let r = request.await;
        assert_eq!(r.unwrap().status(), 403);
        pool.close().await;
    } else {
        let mut tx = e.store.begin().await.unwrap();
        tx.delete_membership(e.sender_a.id, e.b.id).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(switch().await.unwrap().status(), 403);
    }
    e.add_member(e.sender_a.id, e.b.id, Builtin::Sender).await;
    e.faults.set_commit(common::CommitMode::Fail);
    assert!(switch().await.unwrap().status().is_server_error());
    e.faults.set_commit(common::CommitMode::Pass);
    let r = if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
        let mut third = e.b.clone();
        third.id = signxline_core::AccountId::new();
        third.name = "Removed".into();
        let mut setup = e.store.begin().await.unwrap();
        setup.upsert_account(&third).await.unwrap();
        setup.commit().await.unwrap();
        e.add_member(e.sender_a.id, third.id, Builtin::Sender).await;
        e.add_member(e.sender_a.id, e.b.id, Builtin::Admin).await;
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT account_id FROM account_rights WHERE account_id=$1 FOR UPDATE")
            .bind(e.b.id.to_string())
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        let pid: i32 = sqlx::query_scalar(
            "UPDATE membership SET profile_id=(SELECT id FROM permission_profile WHERE account_id=$2 AND builtin='sender') WHERE user_id=$1 AND account_id=$2
             RETURNING pg_backend_pid()",
        )
        .bind(e.sender_a.id.to_string())
        .bind(e.b.id.to_string())
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let mut request = std::pin::pin!(switch());
        blocked(&pool, pid, request.as_mut()).await;
        sqlx::query("DELETE FROM membership WHERE account_id=$1")
            .bind(third.id.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let response = request.await.unwrap();
        pool.close().await;
        response
    } else {
        switch().await.unwrap()
    };

    assert_eq!(r.status(), 200);
    let new = cookie(&r, "__Host-signxline_console=");
    let new = new.split(';').next().unwrap();
    let next: Value = serde_json::from_str(&body(r).await).unwrap();
    assert_eq!(next["accounts"].as_array().unwrap().len(), 2);
    for account in [&e.a, &e.b] {
        assert!(
            next["accounts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["id"] == json!(account.id)
                    && a["name"] == account.name
                    && a["role"] == "sender")
        );
    }
    assert_eq!(rows(new, &next).await, own[1..]);
    assert_eq!(next["account"], json!(e.b.id));
    assert_eq!(next["expiresAt"], s["expiresAt"]);
    for key in ["scope", "csrf"] {
        assert_ne!(s[key], next[key]);
    }
    assert_eq!(
        send(&app, "/console/api/session", &old, None, None)
            .await
            .status(),
        401
    );
    let path = "/console/api/envelopes";
    let mut stale = next.clone();
    stale["scope"] = s["scope"].clone();
    assert_eq!(
        send(&app, path, new, None, Some(&stale)).await.status(),
        403
    );
    assert_eq!(send(&app, path, new, None, Some(&next)).await.status(), 200);
    assert_eq!(query_counts(&e,"SELECT count(*),count(actor_id),count(account_id) FROM console_access WHERE kind='switch' AND outcome='success'").await,(1,1,1));
    e.clock.advance(Duration::hours(1));
    assert_eq!(send(&app, path, new, None, Some(&next)).await.status(), 401);
}

async fn blocked(pool: &sqlx::PgPool, pid: i32, request: impl Future) {
    tokio::select! {
        _ = request => panic!("request finished before waiting for the PostgreSQL lock"),
        () = wait_for_blocked_request(pool,pid) => {}
    }
}

async fn wait_for_blocked_request(pool: &sqlx::PgPool, pid: i32) {
    while !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
    )
    .bind(pid)
    .fetch_one(pool)
    .await
    .unwrap()
    {}
}

async fn mixed_logout() {
    let e = env().await;
    let app = routes(&e);
    for stale in [false, true] {
        let (a, _) = signed_in(&e, &app).await;
        let (b, _) = signed_in(&e, &app).await;
        if stale {
            send(&app, "/logout", &a, None, None).await;
        }
        let pair = format!(
            "{}; {}",
            a.split_once("; ").unwrap().0,
            b.split_once("; ").unwrap().1
        );
        assert_eq!(
            send(&app, "/oauth/logout", &pair, None, None)
                .await
                .status(),
            200
        );
        for c in [a, b] {
            assert_eq!(
                send(&app, "/console/api/session", &c, None, None)
                    .await
                    .status(),
                401
            );
        }
    }
}

async fn session_names() {
    let e = env().await;
    let app = routes(&e);
    let (c, _) = signed_in(&e, &app).await;
    e.add_member(e.sender_a.id, e.b.id, Builtin::Sender).await;
    e.faults
        .forbid_account_lookup
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let s: Value =
        serde_json::from_str(&body(send(&app, "/console/api/session", &c, None, None).await).await)
            .unwrap();
    assert!(
        s["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == json!(e.b.id) && m["name"] == e.b.name)
    );
}

async fn removed_membership() {
    let e = env().await;
    let app = routes(&e);
    let (c, old) = signed_in(&e, &app).await;
    let mut tx = e.store.begin().await.unwrap();
    tx.delete_membership(e.sender_a.id, e.a.id).await.unwrap();
    tx.commit().await.unwrap();
    let r = send(&app, "/console/api/session", &c, None, None).await;
    assert_eq!(r.status(), 200);
    let s: Value = serde_json::from_str(&body(r).await).unwrap();
    assert_eq!(s["rights"], json!(["logout"]));
    assert!(s.get("account").is_none() && s.get("name").is_none());
    assert_eq!(s["accounts"], json!([]));
    assert_eq!(
        send(&app, "/console/api/envelopes", &c, None, Some(&old))
            .await
            .status(),
        401
    );
    for binding in [&s, &old] {
        assert_eq!(
            post_logout(
                &app,
                &c,
                binding,
                OAUTH_HOST,
                Some("http://auth.example"),
                "bad"
            )
            .await
            .status(),
            403
        );
    }
    assert_eq!(
        post_logout(
            &app,
            &c,
            &s,
            OAUTH_HOST,
            Some("http://auth.example"),
            s["csrf"].as_str().unwrap()
        )
        .await
        .status(),
        204
    );
}

async fn access_fields() {
    let e = env().await;
    let mut tx = e.store.begin().await.unwrap();
    tx.append_console_access(&signxline_store::ConsoleAccess {
        at: e.clock.now(),
        kind: "download",
        outcome: "success",
        request_id: Some("request".into()),
        actor: Some(e.sender_a.id),
        account: Some(e.a.id),
        owner: Some("00000000-0000-4000-8000-000000000001".parse().unwrap()),
        client: Some("00000000-0000-4000-8000-000000000002".parse().unwrap()),
        envelope: Some("00000000-0000-4000-8000-000000000003".parse().unwrap()),
        visit_kind: Some("embedded"),
        affected_ids: vec!["a".into(), "b".into()],
        version: Some(42),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        query_counts(
            &e,
            r#"SELECT count(*), count(actor_id), count(account_id) FROM console_access
 WHERE owner_id='00000000-0000-4000-8000-000000000001'
 AND client_id='00000000-0000-4000-8000-000000000002'
 AND envelope_id='00000000-0000-4000-8000-000000000003'
 AND visit_kind='embedded' AND affected_ids='["a","b"]' AND version=42"#
        )
        .await,
        (1, 1, 1)
    );
}

async fn list_page() {
    use common::{account_path, inline_doc, pdf, person};
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let draft = json!({"emailSubject":"Draft","status":"created"});
    let foreign = e.token_a(&e.admin_a).await;
    e.create_envelope(&foreign, &draft).await;
    let recycled = e.create_envelope(&token, &draft).await;
    let (status, _, _) = e
        .call(
            "Folders_PutFolderById",
            axum::http::Method::PUT,
            &account_path(e.a.id, "/folders/recyclebin"),
            Some(&token),
            Some(&json!({"envelopeIds":[recycled]})),
        )
        .await;
    assert_eq!(status, 200);
    let mut ids = Vec::new();
    for _ in 0..50 {
        ids.push(e.create_envelope(&token, &draft).await.to_string());
    }
    ids.sort();
    e.clock.advance(Duration::seconds(1));
    let newest = e.create_envelope(&token, &draft).await;
    ids.insert(0, newest.to_string());
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let get = async |path: &str| {
        let r = send(&app, path, &c, None, Some(&s)).await;
        assert_eq!(r.status(), 200, "{path}");
        serde_json::from_str::<Value>(&body(r).await).unwrap()
    };
    // A sender's own template must never count as a draft or open in the console.
    let (status, _, template) = e
        .call(
            "Templates_PostTemplates",
            axum::http::Method::POST,
            &account_path(e.a.id, "/templates"),
            Some(&token),
            Some(&json!({"name":"Private","documents":[inline_doc(1,&pdf(100))]})),
        )
        .await;
    assert_eq!(status, 201);
    let id = template["templateId"].as_str().unwrap();
    for suffix in ["", "/files/1"] {
        let response = send(
            &app,
            &format!("/console/api/envelopes/{id}{suffix}"),
            &c,
            None,
            Some(&s),
        )
        .await;
        assert!(response.status().is_client_error());
    }
    let first = get("/console/api/envelopes?offset=0").await;
    let last = get("/console/api/envelopes?offset=50").await;
    assert_eq!(first["total"], 51);
    assert_eq!(first["rows"].as_array().unwrap().len(), 50);
    assert_eq!(last["rows"].as_array().unwrap().len(), 1);
    assert_eq!(
        [first, last]
            .iter()
            .flat_map(|p| p["rows"].as_array().unwrap())
            .map(|r| r["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ids
    );
    assert_eq!(
        get("/console/api/folders").await,
        json!({"names":["draft","inbox","sentitems","recyclebin"]})
    );
    assert_eq!(
        get("/console/api/envelopes?folder=recyclebin&offset=0").await["rows"][0]["id"],
        json!(recycled)
    );
    let sent = json!({
        "emailSubject":"Sent","status":"sent",
        "documents":[inline_doc(1,&pdf(100))],
        "recipients":{"signers":[person(1,1),person(2,1),person(3,2)]}
    });
    e.create_envelope(&token, &sent).await;
    e.clock.advance(Duration::seconds(1));
    e.create_envelope(&token, &draft).await;
    let range = "/console/api/envelopes?offset=0&from=2027-01-15T08:00:01Z&to=2027-01-15T08:00:02Z";
    let filtered = get(&format!("{range}&status=created")).await;
    assert_eq!(filtered["total"], 1);
    assert_eq!(filtered["rows"][0]["id"], json!(newest));
    assert_eq!(filtered["rows"][0]["changedAt"], "2027-01-15T08:00:01Z");
    let waiting = get(&format!("{range}&status=sent&folder=sentitems")).await;
    assert_eq!(
        waiting["rows"][0]["nextPeople"],
        json!(["Person 1", "Person 2"])
    );
    assert_eq!(
        get(&format!("{range}&status=sent&folder=draft")).await,
        json!({"rows":[],"total":0})
    );
    if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        e.faults.pause_at.lock().unwrap().push("next_people");
        let complete = async {
            e.faults.reached.notified().await;
            sqlx::query("UPDATE recipient SET status='completed'")
                .execute(&pool)
                .await
                .unwrap();
            e.faults.release.notify_one();
        };
        let (page, ()) = tokio::join!(get("/console/api/envelopes?status=sent"), complete);
        assert_eq!(
            page["rows"][0]["nextPeople"],
            waiting["rows"][0]["nextPeople"]
        );
        pool.close().await;
    }
    for bad in [
        "offset=-1",
        "unknown=a",
        "folder=x",
        "status=x",
        "from=no",
        "offset=1&offset=2",
    ] {
        let response = send(
            &app,
            &format!("/console/api/envelopes?{bad}"),
            &c,
            None,
            Some(&s),
        )
        .await;
        assert_eq!(response.status(), 400, "{bad}");
        assert_eq!(
            serde_json::from_slice::<Value>(&to_bytes(response.into_body(), 4096).await.unwrap())
                .unwrap()["errorCode"],
            "INVALID_REQUEST_PARAMETER",
            "{bad}"
        );
    }
}

async fn logout_binding() {
    let e = env().await;
    let app = routes(&e);
    let (c, mut s) = signed_in(&e, &app).await;
    let csrf = s["csrf"].as_str().unwrap().to_owned();
    let origin = Some("http://auth.example");
    s["account"] = Value::Null;
    assert_eq!(
        post_logout(&app, &c, &s, OAUTH_HOST, origin, &csrf)
            .await
            .status(),
        403
    );
    s["account"] = json!(e.b.id);
    assert_eq!(
        post_logout(&app, &c, &s, OAUTH_HOST, origin, &csrf)
            .await
            .status(),
        403
    );
    let mut tx = e.store.begin().await.unwrap();
    tx.delete_membership(e.sender_a.id, e.a.id).await.unwrap();
    tx.commit().await.unwrap();
    s["account"] = json!(e.a.id);
    assert_eq!(
        post_logout(&app, &c, &s, OAUTH_HOST, origin, &csrf)
            .await
            .status(),
        204
    );
}

async fn evidence() {
    use common::{inline_doc, pdf, person};
    use signxline_store::{SealedFile, SealedKind};
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id=e.create_envelope(&token,&json!({"emailSubject":"Evidence","status":"sent","documents":[inline_doc(1,&pdf(100)),inline_doc(2,&pdf(200))],"recipients":{"signers":[person(1,1),person(2,2)],"carbonCopies":[person(3,3)]}})).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let get = async |suffix: &str| {
        send(
            &app,
            &format!("/console/api/envelopes/{id}{suffix}"),
            &c,
            None,
            Some(&s),
        )
        .await
    };
    let snapshot = async || serde_json::from_str::<Value>(&body(get("").await).await).unwrap();
    assert_eq!(snapshot().await["turns"][0]["name"], "Person 1");
    assert!(!get("/files/certificate").await.status().is_success());
    assert!(!get("/files/archive").await.status().is_success());
    assert!(!get("?extra=1").await.status().is_success());
    assert_eq!(snapshot().await["files"][0]["signed"], false);
    assert_eq!(
        to_bytes(get("/files/1").await.into_body(), 1024)
            .await
            .unwrap(),
        pdf(100)
    );
    assert_eq!(snapshot().await["turns"][0]["state"], "active");
    assert_eq!(snapshot().await["turns"][1]["state"], "waiting");
    let h: Value = serde_json::from_str(&body(get("/history").await).await).unwrap();
    assert_eq!(h["version"], e.read_envelope(id).await.version.to_string());
    assert_eq!(snapshot().await["version"], h["version"]);
    assert!(body(get("/history").await).await.contains("create"));
    let update = async |sql: &'static str| execute(&e, sql).await;
    update("UPDATE document SET file_extension='xls' WHERE document_id=1").await;
    assert!(!get("/files/1").await.status().is_success());
    update("UPDATE document SET file_extension='doc', name='invoice.html' WHERE document_id=1")
        .await;
    assert_eq!(snapshot().await["files"].as_array().unwrap().len(), 1);
    assert!(!get("/files/1").await.status().is_success());
    update("UPDATE document SET page_count=1,working_blob_id=(SELECT blob_id FROM document WHERE document_id=2) WHERE document_id=1").await;
    // Without its pages the copy can't be used.
    assert!(!get("/files/1").await.status().is_success());
    update("INSERT INTO document_page (envelope_id,document_id,page,page_id,width,height,rotation) SELECT envelope_id,1,1,'b7c1f0c2-6a53-4c3e-9d0e-4a1d5b8f2e11',612,792,0 FROM document WHERE document_id=1").await;
    assert_eq!(snapshot().await["files"][0]["name"], "invoice.html.pdf");
    assert_eq!(
        to_bytes(get("/files/1").await.into_body(), 1024)
            .await
            .unwrap(),
        pdf(200)
    );
    update("UPDATE document SET file_extension='pdf',working_blob_id=NULL").await;
    update("UPDATE recipient SET status='completed'").await;
    update("UPDATE envelope SET completion_budget=1234").await;
    let version = e.read_envelope(id).await.version;
    let mut tx = e.store.begin().await.unwrap();
    tx.enqueue_job(signxline_store::NewJob {
        kind: signxline_api::jobs::COMPLETE_KIND.into(),
        payload: json!({"envelopeId":id}),
        dedupe_key: Some(format!("complete:{id}:{version}")),
        max_attempts: 10,
        ..Default::default()
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(snapshot().await["completion"], "pending");
    update("UPDATE job SET attempts=1 WHERE dedupe_key LIKE 'complete:%'").await;
    for _ in 0..2 {
        assert_eq!(snapshot().await["completion"], "retrying");
    }
    assert_eq!(
        query_counts(
            &e,
            "SELECT completion_budget,completion_budget,completion_budget FROM envelope"
        )
        .await
        .0,
        1234
    );
    update("UPDATE job SET status='failed' WHERE dedupe_key LIKE 'complete:%'").await;
    assert_eq!(snapshot().await["completion"], "operator");
    let source=e.create_envelope(&token,&json!({"status":"created","documents":(1..=4).map(|n|inline_doc(n,&pdf(300+n as usize))).collect::<Vec<_>>()})).await;
    let docs = e.read_documents(source).await;
    let mut files = vec![];
    for (kind, document, index) in [
        (SealedKind::Document, 1, 0),
        (SealedKind::Document, 2, 1),
        (SealedKind::Combined, 0, 2),
        (SealedKind::Certificate, 0, 3),
    ] {
        let m = e.read_blob_meta(docs[index].blob_id).await.unwrap();
        files.push(SealedFile {
            envelope: id,
            kind,
            document,
            blob: m.id,
            size: m.size,
            sha256: m.sha256,
        });
    }
    e.set_row(id, |r| {
        r.status = signxline_core::envelope::EnvelopeStatus::Completed
    })
    .await;
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_sealed_files(&files).await.unwrap();
    tx.commit().await.unwrap();
    update("UPDATE recipient SET status='sent' WHERE recipient_id=3").await;
    let completed = snapshot().await;
    assert_eq!(completed["turns"][2]["state"], "done");
    assert_eq!(completed["completion"], "completed");
    assert_eq!(completed["files"][3]["kind"], "certificate");
    assert_eq!(completed["files"][3]["signed"], true);
    for (index, file) in ["1", "2", "combined", "certificate"]
        .into_iter()
        .enumerate()
    {
        let path = common::account_path(e.a.id, &format!("/envelopes/{id}/documents/{file}"));
        let (code, _, bytes) = e
            .send(
                common::REST_HOST,
                axum::http::Method::GET,
                &path,
                Some(&token),
                None,
            )
            .await;
        assert_eq!(code, 200);
        assert_eq!(bytes, pdf(301 + index));
        let r = get(&format!("/files/{file}")).await;
        assert_eq!(r.status(), 200);
        assert_eq!(
            to_bytes(r.into_body(), 1 << 20).await.unwrap(),
            pdf(301 + index)
        );
    }
    let downloads = query_counts(
        &e,
        "SELECT count(*),count(owner_id),count(envelope_id) FROM console_access
         WHERE kind='download' AND outcome='success'",
    )
    .await;
    assert_eq!(downloads, (6, 6, 6));
    let mut tx = e.store.begin().await.unwrap();
    tx.delete_membership(e.sender_a.id, e.a.id).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(get("/files/1").await.status(), 401);
}

async fn remaining_account() {
    let e = env().await;
    let app = routes(&e);
    let (old, initial) = signed_in(&e, &app).await;
    e.add_member(e.sender_a.id, e.b.id, Builtin::Sender).await;
    let mut tx = e.store.begin().await.unwrap();
    tx.delete_membership(e.sender_a.id, e.a.id).await.unwrap();
    tx.commit().await.unwrap();
    let s: Value = serde_json::from_str(
        &body(send(&app, "/console/api/session", &old, None, None).await).await,
    )
    .unwrap();
    assert!(s["rights"].as_array().unwrap().contains(&json!("switch")));
    let switch = || {
        app.clone().oneshot(
            Request::post("/console/api/account")
                .header("host", OAUTH_HOST)
                .header("origin", "http://auth.example")
                .header("cookie", &old)
                .header("content-type", "application/json")
                .header("x-console-scope", s["scope"].as_str().unwrap())
                .header("x-console-csrf", s["csrf"].as_str().unwrap())
                .body(Body::from(json!({"accountId":e.b.id}).to_string()))
                .unwrap(),
        )
    };

    let r = switch().await.unwrap();
    assert_eq!(r.status(), 200);
    let next: Value = serde_json::from_str(&body(r).await).unwrap();
    assert_eq!(next["account"], json!(e.b.id));
    assert_ne!(next["scope"], initial["scope"]);
    assert_ne!(next["csrf"], initial["csrf"]);
    assert_eq!(
        send(&app, "/console/api/session", &old, None, None)
            .await
            .status(),
        401
    );
}
async fn revoked_download() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(
            &token,
            &json!({"status":"created","documents":[common::inline_doc(1,&common::pdf(100))]}),
        )
        .await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let store = e.store.clone();
    let hash = random::hash(c.rsplit_once('=').unwrap().1);
    e.faults.set_after_rollback(0, async move {
        let mut tx = store.begin().await.unwrap();
        assert!(tx.delete_console_grant(hash).await.unwrap());
        tx.commit().await.unwrap();
    });
    let r = send(
        &app,
        &format!("/console/api/envelopes/{id}/files/1"),
        &c,
        None,
        Some(&s),
    )
    .await;
    assert_eq!(r.status(), 401);
    assert!(serde_json::from_slice::<Value>(&to_bytes(r.into_body(), 4096).await.unwrap()).is_ok());
}
async fn edit_counter() {
    use common::{account_path, inline_doc, person};
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id=e.create_envelope(&token,&json!({"status":"created","documents":[inline_doc(1,&common::pdf::letter_hello())],"recipients":{"signers":[person(1,1)]}})).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let snapshot = async || {
        serde_json::from_str::<Value>(
            &body(
                send(
                    &app,
                    &format!("/console/api/envelopes/{id}"),
                    &c,
                    None,
                    Some(&s),
                )
                .await,
            )
            .await,
        )
        .unwrap()
    };
    assert_eq!(snapshot().await["revision"], "1");
    assert_eq!(snapshot().await["locks"], json!([]));
    assert!(
        snapshot().await["rights"]
            .as_array()
            .unwrap()
            .contains(&json!("save"))
    );
    let put = async |op: &'static str, path: String, data: Value| {
        let (status, _, result) = e
            .call(
                op,
                axum::http::Method::PUT,
                &account_path(e.a.id, &path),
                Some(&token),
                Some(&data),
            )
            .await;
        assert_eq!(status, 200, "{result}");
    };
    e.clock.advance(Duration::seconds(1));
    put(
        "Envelopes_PutEnvelope",
        format!("/envelopes/{id}"),
        json!({"emailSubject":"Revised"}),
    )
    .await;
    assert_eq!(snapshot().await["revision"], "2");
    let edited = send(
        &app,
        "/console/api/envelopes?from=2027-01-15T08:00:01Z",
        &c,
        None,
        Some(&s),
    )
    .await;
    let page: Value = serde_json::from_str(&body(edited).await).unwrap();
    assert_eq!(page["rows"][0]["changedAt"], "2027-01-15T08:00:01Z");
    let before = e.read_envelope(id).await;
    let version = before.version;
    signxline_api::jobs::prepare_job(
        &e.api,
        &json!({"accountId":e.a.id,"senderUserId":e.sender_a.id,"envelopeId":id,"version":version}),
    )
    .await
    .unwrap();
    let mut tx = e.store.begin().await.unwrap();
    let viewer = e.admin_viewer();
    assert!(
        !tx.update_envelope_if_version(e.a.id, &viewer, &before, version)
            .await
            .unwrap()
    );
    let fresh = tx
        .get_envelope(e.a.id, id, &viewer, signxline_store::EnvelopeKind::Envelope)
        .await
        .unwrap()
        .unwrap();
    assert!(fresh.version > version);
    assert_eq!(
        tx.edit_revision(e.a.id, id, &viewer, signxline_store::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(2)
    );
    assert!(
        tx.update_envelope_if_version(e.a.id, &viewer, &fresh, fresh.version)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.edit_revision(e.a.id, id, &viewer, signxline_store::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(3)
    );
    // That update names the older time of the status. The edit's time stays.
    let newest = signxline_store::EnvelopeFilter {
        kind: signxline_store::EnvelopeKind::Envelope,
        newest_first: true,
        senders: Vec::new(),
        order: Default::default(),
        descending: false,
        from: None,
        to: None,
        statuses: None,
        ids: None,
        folders: None,
        start: 0,
        count: 10,
    };
    let (rows, _) = tx.list_envelopes(e.a.id, &viewer, &newest).await.unwrap();
    assert!(fresh.last_status_at < e.clock.now());
    assert_eq!(rows[0].last_status_at, e.clock.now());
    tx.rollback().await.unwrap();
    assert_eq!(snapshot().await["revision"], "2");
    put(
        "Folders_PutFolderById",
        "/folders/recyclebin".into(),
        json!({"envelopeIds":[id]}),
    )
    .await;
    assert_eq!(snapshot().await["revision"], "3");
    assert!(
        !snapshot().await["rights"]
            .as_array()
            .unwrap()
            .contains(&json!("save"))
    );
    // Taking out the only signer of the first turn moves a sent envelope on.
    let routed = e
        .create_envelope(
            &token,
            &json!({
                "status":"sent","emailSubject":"Routed",
                "documents":[inline_doc(1,&common::pdf::letter_hello())],
                "recipients":{"signers":[person(1,1),person(2,2)]}
            }),
        )
        .await;
    let place = async || {
        let mut tx = e.store.begin().await.unwrap();
        let n = tx
            .edit_revision(
                e.a.id,
                routed,
                &viewer,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        (
            e.read_envelope(routed).await.current_routing_order,
            n.unwrap(),
        )
    };
    let (order, revision) = place().await;
    assert_eq!(order, Some(1));
    let (status, _, result) = e
        .call(
            "Recipients_DeleteRecipient",
            axum::http::Method::DELETE,
            &account_path(e.a.id, &format!("/envelopes/{routed}/recipients/1")),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(status, 200, "{result}");
    assert_eq!(place().await, (Some(2), revision + 1));
    let mut signer = person(1, 1);
    signer["tabs"] = json!({"signHereTabs":[{"anchorString":"/absent/"}]});
    let failed = e
        .create_envelope(
            &token,
            &json!({
                "status":"created","documents":[inline_doc(1,&common::pdf::letter_hello())],
                "recipients":{"signers":[signer]}
            }),
        )
        .await;
    let job = e
        .faults
        .enqueued(signxline_api::jobs::PREPARE_KIND)
        .pop()
        .unwrap()
        .1;
    signxline_api::jobs::prepare_job(&e.api, &job.payload)
        .await
        .unwrap();
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.envelope_prep(
            e.a.id,
            &viewer,
            failed,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
        .unwrap()
        .preparation_error
        .is_some()
    );
    assert_eq!(
        tx.edit_revision(
            e.a.id,
            failed,
            &viewer,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        Some(1)
    );
    tx.rollback().await.unwrap();
}

async fn full_slots() {
    let e = env().await;
    let mut held = vec![];
    for _ in 0..3 {
        held.push(signxline_api::download::slot(e.a.id).await.unwrap());
    }
    let r = send(
        &routes(&e),
        &format!(
            "/console/api/envelopes/{}/files/1",
            signxline_core::EnvelopeId::new()
        ),
        "",
        None,
        Some(&json!({"account":e.a.id,"scope":"bad"})),
    )
    .await;
    assert_eq!(r.status(), 401);
}

async fn missing() {
    let e = env().await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let r = send(
        &app,
        &format!(
            "/console/api/envelopes/{}",
            signxline_core::EnvelopeId::new()
        ),
        &c,
        None,
        Some(&s),
    )
    .await;
    assert!(!r.status().is_success());
    let token = e.token_a(&e.admin_a).await;
    let hidden = e
        .create_envelope(
            &token,
            &json!({"status":"created","documents":[common::inline_doc(1,&common::pdf(100))]}),
        )
        .await;
    let denied = send(
        &app,
        &format!("/console/api/envelopes/{hidden}"),
        &c,
        None,
        Some(&s),
    )
    .await;
    assert_eq!(denied.status(), r.status());
    assert_eq!(
        to_bytes(denied.into_body(), 4096).await.unwrap(),
        to_bytes(r.into_body(), 4096).await.unwrap()
    );
    let download = send(
        &app,
        &format!("/console/api/envelopes/{hidden}/files/1"),
        &c,
        None,
        Some(&s),
    )
    .await;
    assert!(!download.status().is_success());
    assert_eq!(query_counts(&e,"SELECT count(*),count(actor_id),count(envelope_id) FROM console_access WHERE outcome='denied' AND kind='download'").await,(1,1,1));
    assert_eq!(query_counts(&e,"SELECT count(*),count(actor_id),count(envelope_id) FROM console_access WHERE outcome='denied' AND kind='snapshot'").await,(2,2,2));
}

async fn lost_save() {
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id=e.create_envelope(&token,&json!({"status":"created","emailSubject":"Before","documents":[common::inline_doc(1,&common::pdf::letter_hello())]})).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let send_batch = async |key: &str, revision: Option<&str>, edits: Value| {
        let mut request = Request::patch(format!("/console/api/envelopes/{id}"))
            .header("host", OAUTH_HOST)
            .header("origin", "http://auth.example")
            .header("cookie", &c)
            .header("x-console-scope", s["scope"].as_str().unwrap())
            .header("x-console-account", s["account"].as_str().unwrap())
            .header("x-console-csrf", s["csrf"].as_str().unwrap())
            .header("content-type", "application/json")
            .header("x-request-id", key);
        if let Some(revision) = revision {
            request = request.header("if-match", format!("\"{revision}\""));
        }
        let req = request
            .body(Body::from(json!({"edits":edits}).to_string()))
            .unwrap();
        app.clone().oneshot(req).await.unwrap()
    };
    let patch = async |key: &str, revision: &str, value: &str| {
        send_batch(
            key,
            Some(revision),
            json!([
                {"op":"setSubject","value":value},
                {"op":"setMessage","value":"Hello"}
            ]),
        )
        .await
    };
    let admin = e.token_a(&e.admin_a).await;
    use signxline_core::connect::ConnectEvent;
    let config = json!({
        "configurationType":"custom","name":"Orders","urlToPublishTo":"https://hooks.example.test/in",
        "allUsers":"true","eventData":{"version":"restv2.1"},"allowEnvelopePublish":true,
        "events":ConnectEvent::ALL.map(ConnectEvent::as_str)
    });
    let (status, _, response) = e
        .call(
            "Connect_PostConnectConfiguration",
            axum::http::Method::POST,
            &common::account_path(e.a.id, "/connect"),
            Some(&admin),
            Some(&config),
        )
        .await;
    assert!(status.is_success(), "{response}");
    assert_eq!(response["allowEnvelopePublish"], "true");
    assert!(!response["events"].as_array().unwrap().is_empty());
    let before = e.audit_records(id).await.len();
    for op in ["setSubject", "setMessage"] {
        assert_eq!(
            send_batch(op, Some("1"), json!([{"op":op,"value":"bad\0"}]))
                .await
                .status(),
            400
        );
    }
    for field in ["emailSubject", "emailBlurb"] {
        let (status, _) = e
            .on_envelope(
                ("Envelopes_PutEnvelope", axum::http::Method::PUT),
                id,
                "",
                &token,
                Some(&json!({(field):"bad\0"})),
            )
            .await;
        assert_eq!(status, 400);
    }
    assert_eq!(
        query_counts(
            &e,
            "SELECT count(*),min(edit_revision),max(edit_revision) FROM envelope"
        )
        .await,
        (1, 1, 1)
    );
    assert_eq!(e.audit_records(id).await.len(), before);
    assert_eq!(
        query_counts(
            &e,
            "SELECT count(*),count(actor_id),count(account_id) FROM console_receipt"
        )
        .await,
        (0, 0, 0)
    );
    execute(&e,"UPDATE envelope SET preparation_error_code='INVALID_REQUEST_PARAMETER', preparation_error_document_id=1").await;
    let first = json!({"op":"setSubject","value":"Partial"});
    assert_eq!(
        send_batch("absent", None, json!([first])).await.status(),
        428
    );
    for (name, forged) in [
        ("origin", None),
        ("origin", Some("http://other.example")),
        ("x-console-csrf", None),
        ("x-console-csrf", Some("stale")),
    ] {
        let mut request = Request::patch(format!("/console/api/envelopes/{id}"));
        for (key, value) in [
            ("host", OAUTH_HOST),
            ("origin", "http://auth.example"),
            ("cookie", &c),
            ("x-console-scope", s["scope"].as_str().unwrap()),
            ("x-console-account", s["account"].as_str().unwrap()),
            ("x-console-csrf", s["csrf"].as_str().unwrap()),
            ("content-type", "application/json"),
            ("x-request-id", "forged"),
            ("if-match", "\"1\""),
        ] {
            if let Some(value) = if key == name { forged } else { Some(value) } {
                request = request.header(key, value);
            }
        }
        let request = request
            .body(Body::from(json!({"edits":[first]}).to_string()))
            .unwrap();
        let answer = app.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), 403, "{name} {forged:?}");
    }
    let invalid = json!([first,{"op":"setMessage","value":"bad","unknown":true}]);
    assert_eq!(
        send_batch("invalid", Some("1"), invalid).await.status(),
        400
    );
    assert_eq!(e.read_envelope(id).await.email_subject, "Before");
    let receipt = async |key: &str| {
        send(
            &app,
            &format!("/console/api/receipts/{key}"),
            &c,
            None,
            Some(&s),
        )
        .await
    };
    e.faults.set_commit(common::CommitMode::Fail);
    assert_eq!(patch("failed", "1", "After").await.status(), 500);
    e.faults.set_commit(common::CommitMode::Pass);
    assert_eq!(receipt("failed").await.status(), 404);
    assert_eq!(e.read_envelope(id).await.email_subject, "Before");
    e.faults.set_commit(common::CommitMode::Unclear);
    assert_eq!(patch("saved", "1", "After").await.status(), 500);
    e.faults.set_commit(common::CommitMode::Pass);
    assert_eq!(query_counts(&e,"SELECT count(preparation_error_code),(SELECT count(*) FROM connect_delivery),(SELECT count(*) FROM connect_config) FROM envelope").await,(0,0,1));
    let version = e.read_envelope(id).await.version;
    signxline_api::jobs::prepare_job(
        &e.api,
        &json!({"accountId":e.a.id,"senderUserId":e.sender_a.id,"envelopeId":id,"version":version}),
    )
    .await
    .unwrap();
    assert!(e.read_envelope(id).await.version > version);
    let (a, b) = tokio::join!(patch("saved", "1", "After"), patch("saved", "1", "After"));
    assert_eq!(a.status(), 200);
    assert_eq!(b.status(), 200);
    let saved: Value =
        serde_json::from_str(&body(patch("saved", "1", "After").await).await).unwrap();
    assert_eq!(saved["snapshot"]["revision"], "2");
    assert_eq!(saved["snapshot"]["message"], "Hello");
    assert_eq!(saved["ref"]["revision"], "2");
    assert_eq!(
        serde_json::from_str::<Value>(&body(receipt("saved").await).await).unwrap(),
        saved["ref"]
    );
    assert_eq!(patch("saved", "1", "Different").await.status(), 409);
    assert_eq!(patch("saved", "2", "After").await.status(), 409);
    assert_eq!(
        e.audit_records(id)
            .await
            .iter()
            .filter(|r| r.action == "update")
            .count(),
        1
    );
    assert_eq!(query_counts(&e,"SELECT (SELECT count(*) FROM console_access WHERE kind='save' AND outcome='success'),(SELECT count(*) FROM console_receipt),(SELECT count(*) FROM connect_delivery)").await,(1,1,0));
    let (other, scope) = signed_in(&e, &app).await;
    assert_eq!(
        send(
            &app,
            "/console/api/receipts/saved",
            &other,
            None,
            Some(&scope)
        )
        .await
        .status(),
        404
    );
    execute(&e,"UPDATE envelope SET preparation_blocked=TRUE, preparation_error_code='INVALID_REQUEST_PARAMETER', preparation_error_document_id=1").await;
    let (a, b) = tokio::join!(patch("race", "2", "Race"), patch("race", "2", "Race"));
    assert_eq!((a.status().as_u16(), b.status().as_u16()), (200, 200));
    let (a, b) = tokio::join!(patch("one", "3", "One"), patch("two", "3", "Two"));
    let mut codes = [a.status().as_u16(), b.status().as_u16()];
    codes.sort();
    assert_eq!(codes, [200, 412]);
    let replay: Value =
        serde_json::from_str(&body(patch("saved", "1", "After").await).await).unwrap();
    assert_eq!(replay["ref"], saved["ref"]);
    assert_eq!(replay["snapshot"]["revision"], "4");
    assert_eq!(query_counts(&e,"SELECT count(preparation_error_code),count(*),count(preparation_error_document_id) FROM envelope WHERE preparation_blocked").await,(1,1,1));
    // Prove the subscription receives real transitions from this sender.
    e.create_envelope(&token,&json!({
      "emailSubject":"Send","status":"sent","documents":[common::inline_doc(1,&common::pdf::letter_hello())],
      "recipients":{"signers":[common::person(1,1)]}
    })).await;
    assert_eq!(query_counts(&e,"SELECT count(*),count(DISTINCT event),count(DISTINCT envelope_id) FROM connect_delivery").await,(2,2,1));
    execute(&e, "UPDATE console_receipt SET result_kind='upload'").await;
    assert_eq!(receipt("saved").await.status(), 404);
    let mut tx = e.store.begin().await.unwrap();
    tx.delete_expired_oauth(e.clock.now() + Duration::hours(24))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        query_counts(
            &e,
            "SELECT count(*),count(actor_id),count(account_id) FROM console_receipt"
        )
        .await,
        (0, 0, 0)
    );
}

async fn execute(e: &common::Env, sql: &'static str) {
    if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::query(sql).execute(&pool).await.unwrap();
        pool.close().await;
    } else {
        let pool = sqlx::SqlitePool::connect(&format!(
            "sqlite://{}",
            e.blob_dir.parent().unwrap().join("db.sqlite").display()
        ))
        .await
        .unwrap();
        sqlx::query(sql).execute(&pool).await.unwrap();
        pool.close().await;
    }
}

async fn stage_once() {
    staging(false).await;
}
async fn revoked_stage() {
    staging(true).await;
}
async fn staging(revoke: bool) {
    let e = common::env_with(signxline_api::ApiConfig {
        document_max_bytes: 32,
        ..Default::default()
    })
    .await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let post = async |key: &str, path: &str, mime: &str, data: String, revision: Option<&str>| {
        let mut req = Request::post(format!("/console/api/{path}"))
            .header("host", OAUTH_HOST)
            .header("origin", "http://auth.example")
            .header("cookie", &c)
            .header("x-console-scope", s["scope"].as_str().unwrap())
            .header("x-console-account", s["account"].as_str().unwrap())
            .header("x-console-csrf", s["csrf"].as_str().unwrap())
            .header("content-type", mime)
            .header("x-request-id", key);
        if let Some(r) = revision {
            req = req.header("if-match", format!("\"{r}\""));
        }
        app.clone()
            .oneshot(req.body(Body::from(data)).unwrap())
            .await
            .unwrap()
    };
    let stage = async |key: &str, data: &str, id: Option<&str>, rev: Option<&str>| {
        let extra = id
            .map(|v| {
                format!(
                    "--part\r\nContent-Disposition: form-data; name=\"envelopeId\"\r\n\r\n{v}\r\n"
                )
            })
            .unwrap_or_default();
        post(key,"uploads","multipart/form-data; boundary=part",format!("{extra}--part\r\nContent-Disposition: form-data; name=\"file\"; filename=\"lease.pdf\"\r\n\r\n{data}\r\n--part--\r\n"),rev).await
    };
    if revoke {
        let store = e.store.clone();
        let hash = random::hash(c.rsplit_once('=').unwrap().1);
        e.api.blobs.before_next_put(async move {
            let mut tx = store.begin().await.unwrap();
            assert!(tx.delete_console_grant(hash).await.unwrap());
            tx.commit().await.unwrap();
        });
        assert_eq!(stage("cancel", "%PDF-1.4", None, None).await.status(), 401);
        assert_eq!(e.blob_count(), 0);
        // The job that names the object is there before the object is, so it
        // also finds one that a stopped server left without rows.
        let jobs = e.faults.enqueued(signxline_api::jobs::UPLOAD_EXPIRY);
        assert_eq!(jobs.len(), 1);
        let payload = &jobs[0].1.payload;
        let blob = payload["blobId"].as_str().unwrap();
        let path = e.blob_dir.join(e.a.id.to_string()).join(blob);
        std::fs::write(&path, b"orphan").unwrap();
        let now = e.clock.now() + Duration::hours(2);
        signxline_api::jobs::expire_upload(&*e.store, &e.api.blobs, payload, now)
            .await
            .unwrap();
        assert!(!path.exists());
        assert_eq!(query_counts(&e,"SELECT count(*),(SELECT count(*) FROM console_receipt),(SELECT count(*) FROM blob) FROM console_upload").await,(0,0,0));
        return;
    }
    let denied = Request::post("/console/api/uploads")
        .header("host", OAUTH_HOST)
        .header("cookie", &c)
        .header("content-type", "multipart/form-data; boundary=part")
        .body(Body::from("bad multipart"))
        .unwrap();
    assert_eq!(app.clone().oneshot(denied).await.unwrap().status(), 403);
    let pdf = "%PDF-1.4";
    assert_eq!(stage("bad", "html", None, None).await.status(), 400);
    assert_eq!(
        stage("large", &"x".repeat(33), None, None).await.status(),
        413
    );
    let upload = async |key: &str| {
        let response = stage(key, pdf, None, None).await;
        assert_eq!(response.status(), 200);
        serde_json::from_str::<Value>(&body(response).await).unwrap()
    };
    assert_eq!(e.blob_count(), 0);
    let faults = e.faults.clone();
    e.api
        .blobs
        .before_next_put(async move { faults.set_commit(common::CommitMode::Fail) });
    assert_eq!(stage("rollback", pdf, None, None).await.status(), 500);
    e.faults.set_commit(common::CommitMode::Pass);
    assert_eq!(e.blob_count(), 0);
    let faults = e.faults.clone();
    e.api
        .blobs
        .before_next_put(async move { faults.set_commit(common::CommitMode::Unclear) });
    assert_eq!(stage("first", pdf, None, None).await.status(), 500);
    e.faults.set_commit(common::CommitMode::Pass);
    let first = upload("first").await;
    assert_eq!(stage("first", "%PDF-other", None, None).await.status(), 409);
    assert_eq!(e.blob_count(), 1);
    assert_eq!(first, upload("first").await);
    let receipt = async || send(&app, "/console/api/receipts/first", &c, None, Some(&s)).await;
    assert_eq!(
        serde_json::from_str::<Value>(&body(receipt().await).await).unwrap()["id"],
        first["handle"]
    );
    let create = async |key: &str, file: &Value| {
        post(
            key,
            "envelopes",
            "application/json",
            json!({"handle":file["handle"]}).to_string(),
            None,
        )
        .await
    };
    e.clock.advance(Duration::hours(1));
    assert_eq!(receipt().await.status(), 404);
    assert_eq!(create("late", &first).await.status(), 404);
    let expire = async || {
        for (_, job) in e.faults.enqueued(signxline_api::jobs::UPLOAD_EXPIRY) {
            signxline_api::jobs::expire_upload(
                &*e.store,
                &e.api.blobs,
                &job.payload,
                e.clock.now(),
            )
            .await
            .unwrap();
        }
    };
    // An object that can't be deleted keeps its rows, and the job fails.
    let folder = e.blob_dir.join(e.a.id.to_string());
    let path = std::fs::read_dir(folder)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let blob = path.file_name().unwrap().to_str().unwrap();
    let payload = json!({"accountId":e.a.id,"blobId":blob});
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let now = e.clock.now();
    assert!(
        signxline_api::jobs::expire_upload(&*e.store, &e.api.blobs, &payload, now)
            .await
            .is_err()
    );
    let rows = "SELECT count(*),count(blob_id),count(account_id) FROM console_upload";
    assert_eq!(query_counts(&e, rows).await, (1, 1, 1));
    std::fs::remove_dir(path).unwrap();
    expire().await;
    assert_eq!(query_counts(&e, rows).await, (0, 0, 0));
    assert_eq!(e.blob_count(), 0);
    let admin = e.token_a(&e.admin_a).await;
    e.set_settings(&json!({"envelopeStampingDefaultValue":"true"}))
        .await;
    let (status, _, answer) = e
        .call(
            "AccountCustomFields_PostAccountCustomFields",
            axum::http::Method::POST,
            &common::account_path(e.a.id, "/custom_fields"),
            Some(&admin),
            Some(&json!({"name":"Order ID","required":"true"})),
        )
        .await;
    assert!(status.is_success(), "{answer}");
    let doc = upload("new").await;
    let hash = random::hash(doc["handle"].as_str().unwrap());
    for (actor, account, scope) in [
        (e.admin_a.id, e.a.id, s["scope"].as_str().unwrap()),
        (e.sender_a.id, e.b.id, s["scope"].as_str().unwrap()),
        (e.sender_a.id, e.a.id, "different"),
    ] {
        let key = signxline_store::ReceiptKey {
            actor,
            account,
            scope: scope.into(),
            request: "foreign".into(),
        };
        let mut tx = e.store.begin().await.unwrap();
        assert!(
            tx.console_upload(&key, hash, e.clock.now(), true)
                .await
                .unwrap()
                .is_none()
        );
        tx.rollback().await.unwrap();
    }
    e.faults.set_commit(common::CommitMode::Fail);
    assert_eq!(create("fail", &doc).await.status(), 500);
    e.faults.set_commit(common::CommitMode::Pass);
    let saved =
        async || serde_json::from_str::<Value>(&body(create("create", &doc).await).await).unwrap();
    let result = saved().await;
    assert_eq!(result["snapshot"]["subject"], "lease.pdf", "{result}");
    assert_eq!(result["snapshot"]["status"], "created");
    assert_eq!(result, saved().await);
    assert_eq!(create("reuse", &doc).await.status(), 404);
    let created = result["ref"]["id"].as_str().unwrap().parse().unwrap();
    let fields = e.read_custom_fields(created).await;
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].name, "Order ID");
    let mut tx = e.store.begin().await.unwrap();
    let prep = tx
        .envelope_prep(
            e.a.id,
            &e.admin_viewer(),
            created,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert!(prep.envelope_id_stamping);
    let path = format!("envelopes/{created}/review");
    let response = write(
        &app,
        &c,
        &s,
        "POST",
        &path,
        result["snapshot"]["revision"].as_str(),
        &json!({"action":"send"}),
    )
    .await;
    let review: Value = serde_json::from_str(&body(response).await).unwrap();
    assert!(
        review["errors"].as_array().unwrap().contains(
            &json!({"target":"envelope","path":"Order ID","message":"requiredCustomField"})
        )
    );
    let id = result["ref"]["id"].as_str();
    assert_eq!(stage("need", pdf, id, None).await.status(), 428);
    assert_eq!(stage("old", pdf, id, Some("0")).await.status(), 412);
    let later: Value =
        serde_json::from_str(&body(stage("later", pdf, id, Some("1")).await).await).unwrap();
    assert!(later["handle"].is_string(), "{later}");
    assert_eq!(create("wrong", &later).await.status(), 404);
    assert_eq!(query_counts(&e,"SELECT count(*),(SELECT count(*) FROM document),(SELECT count(*) FROM console_upload) FROM envelope").await,(1,1,1));
    let token = e.token_a(&e.admin_a).await;
    let hidden = e
        .create_envelope(
            &token,
            &json!({"status":"created","documents":[common::inline_doc(1,&common::pdf(20))]}),
        )
        .await;
    assert_eq!(
        stage("foreign", pdf, Some(&hidden.to_string()), Some("1"))
            .await
            .status(),
        400
    );
    execute(&e,"UPDATE console_upload SET envelope_id=(SELECT id FROM envelope WHERE email_subject <> 'lease.pdf')").await;
    assert_eq!(
        send(&app, "/console/api/receipts/later", &c, None, Some(&s))
            .await
            .status(),
        400
    );
    e.clock.advance(Duration::hours(1));
    expire().await;
    assert_eq!(e.blob_count(), 2);
    assert_eq!(
        e.read_documents(id.unwrap().parse().unwrap()).await.len(),
        1
    );
    let (resume, wait) = tokio::sync::oneshot::channel();
    let (entered, started) = tokio::sync::oneshot::channel();
    e.api.blobs.before_next_put(async move {
        entered.send(()).unwrap();
        wait.await.unwrap();
    });
    let before = e.blob_count();
    let (late, early) = tokio::join!(upload("race"), async {
        started.await.unwrap();
        let answer = upload("race").await;
        resume.send(()).unwrap();
        answer
    });
    assert_eq!(late, early);
    assert_eq!(e.blob_count(), before + 1);
}
#[derive(Default)]
struct Html {
    conversions: std::sync::atomic::AtomicUsize,
    version: std::sync::atomic::AtomicUsize,
    pause: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    resume: tokio::sync::Notify,
    broken: bool,
}
#[async_trait::async_trait]
impl signxline_convert::Converter for Html {
    fn identity(&self) -> String {
        self.version.load(Ordering::SeqCst).to_string()
    }
    fn accepts(&self, ext: &str) -> bool {
        ext == "html"
    }
    async fn convert(
        &self,
        _: &signxline_convert::ConvertInput,
        _: u64,
    ) -> Result<axum::body::Bytes, signxline_convert::ConvertError> {
        self.conversions.fetch_add(1, Ordering::SeqCst);
        if self.broken {
            return Err(signxline_convert::ConvertError::Status(400));
        }
        if self.pause.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            self.resume.notified().await;
        }
        Ok(common::pdf::two_pages().into())
    }
}
use std::sync::atomic::Ordering;
async fn mixed_prepare() {
    mixed(false, false).await;
}
async fn mixed_race() {
    mixed(true, false).await;
}
async fn mixed_failure() {
    mixed(false, true).await;
}
async fn mixed(race: bool, broken: bool) {
    let converter = std::sync::Arc::new(Html {
        broken,
        ..Default::default()
    });
    let e = common::env_pdf_with(|state| state.converter = converter.clone()).await;
    let token = e.token_a(&e.sender_a).await;
    let mut html = common::inline_doc(2, b"<p>Hello</p>");
    html["name"] = json!("lease.html");
    let definition = json!({
        "status":"created","emailSubject":"Lease",
        "documents":[common::inline_doc(1,&common::pdf::letter_hello()),html],
        "recipients":{"signers":[common::person(1,1)]}
    });
    let id = e.create_envelope(&token, &definition).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let snapshot = async || {
        serde_json::from_str::<Value>(
            &body(
                send(
                    &app,
                    &format!("/console/api/envelopes/{id}"),
                    &c,
                    None,
                    Some(&s),
                )
                .await,
            )
            .await,
        )
        .unwrap()
    };

    let job = json!({"accountId":e.a.id,"senderUserId":e.sender_a.id,"envelopeId":id,"version":1});
    let send_now = async || {
        let (status, _, result) = e
            .call(
                "Envelopes_PutEnvelope",
                axum::http::Method::PUT,
                &common::account_path(e.a.id, &format!("/envelopes/{id}")),
                Some(&token),
                Some(&json!({"status":"sent"})),
            )
            .await;
        assert_eq!(status, 200, "{result}");
    };
    if race {
        converter.pause.store(true, Ordering::SeqCst);
        let (result, ()) = tokio::join!(signxline_api::jobs::prepare_job(&e.api, &job), async {
            converter.entered.notified().await;
            send_now().await;
            converter.resume.notify_one();
        });
        result.unwrap();
        assert_eq!(query_counts(&e,"SELECT count(*),(SELECT count(*) FROM blob),(SELECT count(*) FROM document) FROM document_page").await,(3,5,2));
        assert_eq!(e.blob_count(), 5);
        return;
    }
    signxline_api::jobs::prepare_job(&e.api, &job)
        .await
        .unwrap();
    assert_eq!(converter.conversions.load(Ordering::SeqCst), 1);
    let snap = snapshot().await;
    if broken {
        let file = &snap["documents"][1];
        assert_eq!(file["name"], "lease.html");
        assert_eq!(file["state"], "failed", "{snap}");
        assert_eq!(file["remedy"], "replace");
        assert_eq!(e.blob_count(), 2);
        return;
    }
    for i in 0..2 {
        assert_eq!(snap["documents"][i]["state"], "ready", "{snap}");
    }
    assert_eq!(e.blob_count(), 4);
    let revision = snap["documents"][1]["revision"].clone();
    let change = async |sql: &'static str| execute(&e, sql).await;
    change("UPDATE document_page SET width=width+1 WHERE document_id=2 AND page=2").await;
    assert_ne!(snapshot().await["documents"][1]["revision"], revision);
    let post = async |method: &str, path: &str, revision: Option<&str>, body: Value| {
        let path = format!("envelopes/{id}{path}");
        write(&app, &c, &s, method, &path, revision, &body).await
    };
    let unusual = "UPDATE document SET sha256=(SELECT sha256 FROM document WHERE document_id=1) WHERE document_id=2";
    for (n, step) in ["converter", "option", "source", "page"]
        .into_iter()
        .enumerate()
    {
        match step {
            "converter" => converter.version.store(1, Ordering::SeqCst),
            "option" => {
                change("UPDATE document SET transform_pdf_fields=TRUE WHERE document_id=2").await
            }
            "source" => change(unusual).await,
            _ => change("DELETE FROM document_page WHERE document_id=2 AND page=2").await,
        }
        let stale = snapshot().await;
        let file = &stale["documents"][1];
        assert_eq!(
            (&file["state"], &file["remedy"]),
            (&json!("waiting"), &json!("retry")),
            "{step}"
        );
        // The old copy is neither offered nor served.
        assert!(!stale["files"].to_string().contains("lease"), "{stale}");
        let path = format!("/console/api/envelopes/{id}/files/2");
        assert_ne!(
            send(&app, &path, &c, None, Some(&s)).await.status(),
            200,
            "{step}"
        );
        let count = e.faults.enqueued(signxline_api::jobs::PREPARE_KIND).len();
        let edit = json!({"edits":[{"op":"setSubject","value":step}]});
        let saved = post("PATCH", "", stale["revision"].as_str(), edit).await;
        assert_eq!(saved.status(), 200, "{step}");
        let jobs = e.faults.enqueued(signxline_api::jobs::PREPARE_KIND);
        assert_eq!(jobs.len(), count + 1, "{step}");
        signxline_api::jobs::prepare_job(&e.api, &jobs[count].1.payload)
            .await
            .unwrap();
        let fresh = snapshot().await;
        let file = &fresh["documents"][1];
        assert_eq!(
            (&file["state"], &file["pages"]),
            (&json!("ready"), &json!(2)),
            "{step}"
        );
        assert_eq!(
            converter.conversions.load(Ordering::SeqCst),
            n + 2,
            "{step}"
        );
    }
    // A job that failed for good shows, and can be started again.
    change("DELETE FROM document_page WHERE document_id=2 AND page=2").await;
    let edit = json!({"edits":[{"op":"setSubject","value":"again"}]});
    let revision = snapshot().await["revision"].clone();
    assert_eq!(
        post("PATCH", "", revision.as_str(), edit).await.status(),
        200
    );
    assert_eq!(snapshot().await["documents"][1]["remedy"], Value::Null);
    change("UPDATE job SET status='failed' WHERE kind='prepare_envelope'").await;
    let failed = snapshot().await;
    let file = &failed["documents"][1];
    assert_eq!(
        (&file["state"], &file["remedy"]),
        (&json!("failed"), &json!("retry"))
    );
    let denied = Request::post(format!("/console/api/envelopes/{id}/preparation"))
        .header("host", OAUTH_HOST)
        .header("cookie", &c)
        .body(Body::empty())
        .unwrap();
    assert_eq!(app.clone().oneshot(denied).await.unwrap().status(), 403);
    let count = e.faults.enqueued(signxline_api::jobs::PREPARE_KIND).len();
    for _ in 0..2 {
        let answer = post("POST", "/preparation", None, json!({})).await;
        assert_eq!(answer.status(), 200);
        let snap: Value = serde_json::from_str(&body(answer).await).unwrap();
        assert_eq!(snap["documents"][1]["state"], "waiting", "{snap}");
    }
    let open = "SELECT count(*),count(kind),count(status) FROM job WHERE kind='prepare_envelope' AND status='queued'";
    assert_eq!(query_counts(&e, open).await, (1, 1, 1));
    let jobs = e.faults.enqueued(signxline_api::jobs::PREPARE_KIND);
    signxline_api::jobs::prepare_job(&e.api, &jobs[count].1.payload)
        .await
        .unwrap();
    assert_eq!(snapshot().await["documents"][1]["state"], "ready");
    // A block refuses the send, whatever the documents say.
    change("UPDATE envelope SET preparation_blocked=TRUE").await;
    let file = &snapshot().await["documents"][1];
    assert_eq!(
        (&file["state"], &file["remedy"]),
        (&json!("failed"), &json!("replace"))
    );
    change("UPDATE envelope SET preparation_blocked=FALSE").await;
    let conversions = converter.conversions.load(Ordering::SeqCst);
    send_now().await;
    assert_eq!(converter.conversions.load(Ordering::SeqCst), conversions);
}

/// A protected write as the page sends it. Its request ID follows its body.
/// Where the API of a login or of a visit is.
fn base(session: &Value) -> &str {
    session["base"].as_str().unwrap_or("/console/api")
}

async fn write(
    app: &axum::Router,
    cookie: &str,
    session: &Value,
    method: &str,
    path: &str,
    revision: Option<&str>,
    input: &Value,
) -> axum::response::Response {
    let field = |name: &str| session[name].as_str().unwrap().to_owned();
    let bytes = random::hash(&format!("{path}{revision:?}{input}"));
    let key: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let mut request = Request::builder()
        .method(method)
        .uri(format!("{}/{path}", base(session)))
        .header("host", OAUTH_HOST)
        .header("origin", "http://auth.example")
        .header("cookie", cookie)
        .header("x-console-scope", field("scope"))
        .header("x-console-account", field("account"))
        .header("x-request-id", key);
    if let Some(csrf) = session["csrf"].as_str() {
        request = request.header("x-console-csrf", csrf);
    }
    if let Some(r) = revision {
        request = request.header("if-match", format!("\"{r}\""));
    }
    let (mime, body) = match input["file"].as_str() {
        Some(file) if path.contains("/logos/") => {
            ("application/octet-stream", file.as_bytes().to_vec())
        }
        Some(file) => {
            let id = input["envelope"].as_str().map(|id| {
                format!(
                    "--part\r\nContent-Disposition: form-data; name=\"envelopeId\"\r\n\r\n{id}\r\n"
                )
            });
            let id = id.unwrap_or_default();
            ("multipart/form-data; boundary=part", {
                let text = format!(
                    "{id}--part\r\nContent-Disposition: form-data; name=\"file\"; filename=\"new.pdf\"\r\n\r\n{file}\r\n--part--\r\n"
                );
                text.chars()
                    .map(|c| u8::try_from(c).unwrap())
                    .collect::<Vec<_>>()
            })
        }
        None => ("application/json", input.to_string().into_bytes()),
    };
    let request = request.header("content-type", mime);
    app.clone()
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap()
}

async fn file_dependencies() {
    let converter = std::sync::Arc::new(Html {
        broken: true,
        ..Default::default()
    });
    let e = common::env_pdf_with(|state| state.converter = converter.clone()).await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let snapshot = async |id: &str| {
        let path = format!("/console/api/envelopes/{id}");
        let answer = send(&app, &path, &c, None, Some(&s)).await;
        serde_json::from_str::<Value>(&body(answer).await).unwrap()
    };
    let edit = async |id: &str, revision: &Value, edits: Value| {
        let path = format!("envelopes/{id}");
        let input = json!({ "edits": edits });
        write(&app, &c, &s, "PATCH", &path, revision.as_str(), &input).await
    };
    let stage = async |id: &str, bytes: &[u8]| {
        let revision = snapshot(id).await["revision"].clone();
        // One character for each byte.
        let file: String = bytes.iter().map(|b| char::from(*b)).collect();
        let input = json!({"envelope": id, "file": file});
        let answer = write(&app, &c, &s, "POST", "uploads", revision.as_str(), &input).await;
        assert_eq!(answer.status(), 200);
        serde_json::from_str::<Value>(&body(answer).await).unwrap()["handle"].clone()
    };
    let prepare = async || {
        let job = e.faults.enqueued(signxline_api::jobs::PREPARE_KIND);
        signxline_api::jobs::prepare_job(&e.api, &job.last().unwrap().1.payload)
            .await
            .unwrap();
    };
    let ids = |snap: &Value| {
        let all = snap["documents"].as_array().unwrap();
        all.iter()
            .map(|d| d["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let mut html = common::inline_doc(2, b"<p>Hello</p>");
    html["name"] = json!("lease.html");
    let mut signer = common::person(1, 1);
    let at = |document: &str, x: &str| json!({"documentId":document,"pageNumber":"1","xPosition":x,"yPosition":"20"});
    signer["tabs"] = json!({
        "textTabs": [at("1", "10"), at("2", "10"), at("2", "90")],
        "radioGroupTabs": [{"documentId":"2","groupName":"g","radios":[
            {"pageNumber":"1","xPosition":"30","yPosition":"40","value":"a"},
            {"pageNumber":"1","xPosition":"30","yPosition":"60","value":"b"}]}],
    });
    let definition = json!({
        "status":"created","emailSubject":"Lease",
        "documents":[common::inline_doc(1,&common::pdf::letter_hello()),html],
        "recipients":{"signers":[signer]}
    });
    let id = e.create_envelope(&token, &definition).await.to_string();
    let id = id.as_str();
    prepare().await;
    let before = snapshot(id).await;
    assert_eq!(before["documents"][1]["remedy"], "replace", "{before}");
    let rows = before["dependencies"].as_array().unwrap();
    let of = |parent: &str| {
        let rows = rows.iter().filter(|d| d["parent"] == parent);
        rows.map(|d| {
            assert_eq!(
                (&d["source"], &d["protected"]),
                (&json!("ordinary"), &json!(false))
            );
            d["id"].clone()
        })
        .collect::<Vec<_>>()
    };
    let affected = of("2");
    assert_eq!((of("1").len(), affected.len()), (1, 5), "{before}");

    // One field left out refuses the whole batch.
    let blobs = e.blob_count();
    let handle = stage(id, &common::pdf::two_pages()).await;
    let order = json!({"op":"orderFiles","ids":["2","1"]});
    let replace =
        |ids: &[Value]| json!({"op":"replaceFile","id":"2","handle":handle,"deleteIds":ids});
    let revision = &before["revision"];
    let partial = json!([order, replace(&affected[1..])]);
    assert_eq!(edit(id, revision, partial).await.status(), 400);
    assert_eq!(snapshot(id).await["revision"], *revision);
    assert_eq!(ids(&snapshot(id).await), ["1", "2"]);
    let mut foreign = affected.clone();
    foreign.push(of("1")[0].clone());
    assert_eq!(
        edit(id, revision, json!([replace(&foreign)]))
            .await
            .status(),
        400
    );
    // An unknown file, an unknown order and an outdated revision change nothing.
    let unknown = json!([order, {"op":"addFile","handle":"unknown"}]);
    assert_eq!(edit(id, revision, unknown).await.status(), 404);
    for list in [json!(["2"]), json!(["2", "2"]), json!(["2", "3"])] {
        let edits = json!([{"op":"orderFiles","ids":list}]);
        assert_eq!(edit(id, revision, edits).await.status(), 400);
    }
    assert_eq!(edit(id, &json!("0"), json!([order])).await.status(), 412);
    assert_eq!(ids(&snapshot(id).await), ["1", "2"]);

    let saved = edit(id, revision, json!([replace(&affected)])).await;
    assert_eq!(saved.status(), 200);
    let saved: Value = serde_json::from_str(&body(saved).await).unwrap();
    let snap = &saved["snapshot"];
    assert_ne!(snap["revision"], *revision);
    assert_eq!(snap["documents"][1]["state"], "waiting", "{snap}");
    assert_eq!(snap["documents"][1]["name"], "new.pdf");
    assert_eq!(snap["dependencies"].as_array().unwrap().len(), 1, "{snap}");
    // The old content is gone, the new one is there once.
    assert_eq!(e.blob_count(), blobs);
    let count = e.faults.enqueued(signxline_api::jobs::PREPARE_KIND).len();
    prepare().await;
    let snap = snapshot(id).await;
    assert_eq!(snap["documents"][1]["state"], "ready", "{snap}");
    assert_eq!(snap["documents"][1]["pages"], 2);

    // Another order needs no new preparation.
    let saved = edit(id, &snap["revision"], json!([order])).await;
    assert_eq!(saved.status(), 200);
    let snap = snapshot(id).await;
    assert_eq!(ids(&snap), ["2", "1"]);
    assert_eq!(snap["documents"][0]["state"], "ready");
    assert_eq!(
        e.faults.enqueued(signxline_api::jobs::PREPARE_KIND).len(),
        count
    );
    let again = json!([{"op":"addFile","handle":handle}]);
    assert_eq!(edit(id, &snap["revision"], again).await.status(), 404);

    let remove = json!([{"op":"removeFile","id":"2","deleteIds":[]}]);
    assert_eq!(edit(id, &snap["revision"], remove).await.status(), 200);
    let handle = stage(id, &common::pdf::two_pages()).await;
    let snap = snapshot(id).await;
    assert_eq!(ids(&snap), ["1"]);
    let add = json!([{"op":"addFile","handle":handle}]);
    let other = stage(id, &common::pdf::letter_hello()).await;
    for bad in [
        json!({"op":"removeFile","id":"2","deleteIds":[]}),
        json!({"op":"replaceFile","id":"2","handle":other,"deleteIds":[]}),
    ] {
        let answer = edit(id, &snap["revision"], json!([add[0], bad])).await;
        assert_eq!(answer.status(), 400);
        let bytes = to_bytes(answer.into_body(), 4096).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["errorCode"],
            "DOCUMENT_DOES_NOT_EXIST"
        );
    }
    assert_eq!(edit(id, &snap["revision"], add).await.status(), 200);
    assert_eq!(ids(&snapshot(id).await), ["1", "2"]);

    // Who sees which file is worked out again for an added one, and keeps
    // the others where they are.
    let mut signer = common::person(1, 1);
    signer["excludedDocuments"] = json!([1]);
    let page = || common::pdf::letter_hello();
    let definition = json!({"status":"created","emailSubject":"Rules","enforceSignerVisibility":true,
        "documents":[common::inline_doc(1,&page()),common::inline_doc(2,&page())],
        "recipients":{"signers":[signer]}});
    let rules = e.create_envelope(&token, &definition).await;
    let id = rules.to_string();
    let access = async || {
        let mut tx = e.store.begin().await.unwrap();
        let pairs = tx.read_access(e.a.id, rules).await.unwrap();
        tx.rollback().await.unwrap();
        let mut seen: Vec<_> = pairs.iter().map(|p| (p.document_id, p.excluded)).collect();
        seen.sort_unstable();
        seen
    };
    assert_eq!(access().await, [(1, true), (2, false)]);
    let handle = stage(&id, &common::pdf::two_pages()).await;
    let snap = snapshot(&id).await;
    let edits = json!([{"op":"removeFile","id":"2","deleteIds":["visibility"]}]);
    assert_eq!(edit(&id, &snap["revision"], edits).await.status(), 400);
    let edits = json!([{"op":"addFile","handle":handle}]);
    assert_eq!(edit(&id, &snap["revision"], edits).await.status(), 200);
    assert_eq!(access().await, [(1, true), (2, false), (3, false)]);

    // Fields made from a text or a form keep their document.
    let mut form = common::inline_doc(1, &common::pdf::form_pdf());
    form["transformPdfFields"] = json!("true");
    let mut anchored = common::person(1, 1);
    anchored["tabs"] = json!({"signHereTabs":[{"anchorString":"Hello"}]});
    let text = common::inline_doc(1, &common::pdf::letter_hello());
    for (document, person, source) in [
        (form, common::person(1, 1), "imported"),
        (text, anchored, "anchor"),
    ] {
        let definition = json!({"status":"created","emailSubject":source,
            "documents":[document, common::inline_doc(2,&common::pdf::two_pages())],
            "recipients":{"signers":[person]}});
        let id = e.create_envelope(&token, &definition).await.to_string();
        let pending = snapshot(&id).await;
        if source == "imported" {
            assert_eq!(
                pending["dependencies"],
                json!([{"parent":"1","id":"form","source":"imported","protected":true}])
            );
            let edits = json!([{"op":"removeFile","id":"1","deleteIds":[]}]);
            assert_eq!(edit(&id, &pending["revision"], edits).await.status(), 400);
        }
        if source == "anchor" {
            // Before the preparation the text can be in any document.
            let snap = snapshot(&id).await;
            assert_eq!(snap["dependencies"].as_array().unwrap().len(), 2, "{snap}");
            let edits = json!([{"op":"removeFile","id":"2","deleteIds":[]}]);
            assert_eq!(edit(&id, &snap["revision"], edits).await.status(), 400);
        }
        prepare().await;
        let snap = snapshot(&id).await;
        let source_id = &pending["documents"][0]["source"];
        assert!(source_id.is_string());
        assert_eq!(source_id, &snap["documents"][0]["source"]);
        let rows = snap["dependencies"].as_array().unwrap();
        assert!(!rows.is_empty(), "{snap}");
        for row in rows {
            assert_eq!(
                (&row["parent"], &row["source"], &row["protected"]),
                (&json!("1"), &json!(source), &json!(true))
            );
        }
        let all: Vec<_> = rows.iter().map(|d| d["id"].clone()).collect();
        let handle = stage(&id, &common::pdf::two_pages()).await;
        for edit_ in [
            json!({"op":"removeFile","id":"1","deleteIds":all}),
            json!({"op":"replaceFile","id":"1","handle":handle,"deleteIds":all}),
        ] {
            assert_eq!(
                edit(&id, &snap["revision"], json!([edit_])).await.status(),
                400
            );
        }
        assert_eq!(snapshot(&id).await["revision"], snap["revision"]);
        let edits = json!([{"op":"removeFile","id":"2","deleteIds":[]}]);
        assert_eq!(edit(&id, &snap["revision"], edits).await.status(), 200);
    }
}

async fn phone_people() {
    let e = common::env_pdf_with(|s| s.sms = Some(true)).await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let number = json!({"countryCode":"+1","number":"415-555-0100"});
    let d = json!({"status":"created","emailSubject":"Review",
    "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
    "recipients":{"signers":[
        {"recipientId":"1","name":"Jo","deliveryMethod":"SMS","phoneNumber":number,
         "requireIdLookup":"true","idCheckConfigurationName":"SMS Auth $","smsAuthentication":{"senderProvidedNumbers":["4155550101"]}},
        {"recipientId":"2","name":"Sam","email":"sam@example.org","additionalNotifications":[{"secondaryDeliveryMethod":"SMS","phoneNumber":number}]}
    ]}});
    let id = e.create_envelope(&token, &d).await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let before = e.read_recipients(id).await;
    let path = format!("envelopes/{id}");
    for (who, name, email) in [("2", "Alex", "sam@example.org"), ("1", "Pat", "")] {
        let snap = console_snapshot(&app, &c, &s, id).await;
        assert_eq!(snap["people"][0]["number"], "+14155550100");
        assert_eq!(snap["people"][0]["check"], "SMS code (+14155550101)");
        let input = json!({"edits":[{"op":"person","kind":"signer","id":who,"name":name,"email":email,"order":1}]});
        let answer = write(
            &app,
            &c,
            &s,
            "PATCH",
            &path,
            snap["revision"].as_str(),
            &input,
        )
        .await;
        assert_eq!(answer.status(), 200, "{}", body(answer).await);
        for (a, b) in before.iter().zip(e.read_recipients(id).await) {
            assert!(
                a.phone == b.phone
                    && a.also == b.also
                    && a.check == b.check
                    && a.delivery == b.delivery
            );
            if a.recipient_id.to_string() == who {
                assert_eq!(b.name, name);
            }
        }
    }
    let snap = console_snapshot(&app, &c, &s, id).await;
    let answer = write(
        &app,
        &c,
        &s,
        "POST",
        &format!("{path}/review"),
        snap["revision"].as_str(),
        &json!({"action":"send"}),
    )
    .await;
    let review: Value = serde_json::from_str(&body(answer).await).unwrap();
    assert_eq!(review["delivery"][0]["method"], "text", "{review}");
    assert_eq!(review["delivery"][1]["method"], "both");
    assert!(
        review["mail"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["channel"] == "text")
    );
}

async fn phone_edits() {
    phone_edits_with(true).await;
}

async fn phone_edits_without_provider() {
    phone_edits_with(false).await;
}

async fn phone_edits_with(provider: bool) {
    let e = common::env_pdf_with(|s| s.sms = provider.then_some(true)).await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let mut signer = common::person(1, 1);
    signer["clientUserId"] = json!("local");
    let id = e
        .create_envelope(
            &token,
            &json!({"status":"created","emailSubject":"Draft",
            "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
            "recipients":{"signers":[signer]}}),
        )
        .await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let snap = async || console_snapshot(&app, &c, &s, id).await;
    let edit = async |fields: Value, status: u16| {
        let mut person = json!({"op":"person","kind":"signer","id":"1","name":"Jo","email":"jo@example.org","order":1});
        person
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let response = write(
            &app,
            &c,
            &s,
            "PATCH",
            &format!("envelopes/{id}"),
            snap().await["revision"].as_str(),
            &json!({"edits":[person]}),
        )
        .await;
        let code = response.status();
        assert_eq!(code, status);
        String::from_utf8(
            to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap()
    };
    let address = json!({"countryCode":"+1","number":"415-555-0100"});
    let text = json!({"method":"text","address":address});
    let check = json!({"method":"text","numbers":["4155550101"]});
    let before = snap().await;
    assert_eq!(before["allowSmsDelivery"], provider);
    assert_eq!(before["allowPhoneAuthentication"], provider);
    assert_eq!(before["people"][0]["embedded"], true);
    if !provider {
        edit(json!({"delivery":text}), 400).await;
        edit(json!({"check":check}), 400).await;
        return;
    }
    edit(json!({"id":null,"kind":"carbonCopy","check":check}), 400).await;
    edit(json!({"id":null,"kind":"certifiedDelivery","name":"Sam","delivery":text,"email":"","check":check}), 200).await;
    let added = snap().await;
    assert_eq!(added["people"][1]["delivery"], "text");
    assert_eq!(added["people"][1]["verification"], check);
    edit(json!({"delivery":text,"check":check}), 200).await;
    edit(json!({"email":""}), 200).await;
    let first = snap().await;
    assert_eq!(first["people"][0]["address"], address);
    assert_eq!(first["people"][0]["verification"], check);
    assert_eq!(first["people"][0]["email"], "");
    let bad = edit(
        json!({"check":{"method":"call","numbers":["4155550101","99998"]}}),
        400,
    )
    .await;
    assert!(bad.contains("check.numbers[1]") && !bad.contains("99998"));
    let bad = edit(
        json!({"delivery":{"method":"both","address":{"countryCode":"1","number":"99998"}}}),
        400,
    )
    .await;
    assert!(bad.contains("additionalNotifications.phoneNumber") && !bad.contains("99998"));
    edit(json!({"delivery":{"method":"email","extra":true}}), 400).await;
    let call = json!({"method":"call","numbers":["+14155550102","4155550103"]});
    edit(
        json!({"delivery":{"method":"both","address":address},"check":call}),
        200,
    )
    .await;
    let second = snap().await;
    assert_eq!(second["people"][0]["delivery"], "both");
    assert_eq!(second["people"][0]["verification"], call);
    e.set_settings(&json!({"allowSMSDelivery":"false","allowPhoneAuthentication":"false"}))
        .await;
    let off = snap().await;
    assert_eq!(off["allowSmsDelivery"], false);
    assert_eq!(off["allowPhoneAuthentication"], false);
    edit(json!({"delivery":text}), 400).await;
    edit(json!({"check":check}), 400).await;
    edit(json!({"name":"Pat"}), 200).await;
    assert_eq!(snap().await["people"][0]["verification"], call);
    edit(
        json!({"delivery":{"method":"email"},"check":{"method":"none"}}),
        200,
    )
    .await;
    let last = snap().await;
    assert_eq!(last["people"][0]["delivery"], "email");
    assert!(last["people"][0]["verification"].is_null());
}

async fn whatsapp_people() {
    let e = common::env_pdf_with(|s| {
        s.sms = Some(true);
        s.whatsapp = true;
    })
    .await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let d = json!({"status":"created","emailSubject":"Draft",
        "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
        "recipients":{"signers":[common::person(1, 1)]}});
    let id = e.create_envelope(&token, &d).await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let snap = async || console_snapshot(&app, &c, &s, id).await;
    assert_eq!(snap().await["allowWhatsappDelivery"], true);
    let path = format!("envelopes/{id}");
    let address = json!({"countryCode":"+1","number":"415-555-0100"});
    for method in ["whatsapp", "bothWhatsapp"] {
        let edit = json!({"edits":[{"op":"person","kind":"signer","id":"1","name":"Jo",
            "email":"jo@example.org","order":1,"delivery":{"method":method,"address":address}}]});
        let revision = snap().await["revision"].clone();
        let answer = write(&app, &c, &s, "PATCH", &path, revision.as_str(), &edit).await;
        assert_eq!(answer.status(), 200);
        let now = snap().await;
        assert_eq!(now["people"][0]["delivery"], method);
        assert_eq!(now["people"][0]["number"], "+14155550100");
        let input = json!({"action":"send"});
        let to = format!("{path}/review");
        let answer = write(&app, &c, &s, "POST", &to, now["revision"].as_str(), &input).await;
        let review: Value = serde_json::from_str(&body(answer).await).unwrap();
        assert_eq!(review["delivery"][0]["method"], method, "{review}");
        let mails = review["mail"].as_array().unwrap();
        let by = |way: &str| mails.iter().filter(|m| m["channel"] == way).count();
        assert!(by("whatsapp") > 0 && by("text") == 0, "{review}");
    }
}

async fn people_rules() {
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let snapshot = async |id: &str| {
        let path = format!("/console/api/envelopes/{id}");
        let answer = send(&app, &path, &c, None, Some(&s)).await;
        serde_json::from_str::<Value>(&body(answer).await).unwrap()
    };
    let edit = async |id: &str, edits: Value| {
        let revision = snapshot(id).await["revision"].clone();
        let path = format!("envelopes/{id}");
        let input = json!({ "edits": edits });
        write(&app, &c, &s, "PATCH", &path, revision.as_str(), &input).await
    };
    let person = |id: Option<&str>, kind: &str, name: &str, order: u32| {
        let email = format!("{}@example.test", name.to_lowercase());
        let mut one = json!({"op":"person","kind":kind,"name":name,"email":email,"order":order});
        if let Some(id) = id {
            one["id"] = json!(id);
        }
        one
    };
    let code = |mut one: Value, code: &str| {
        one["accessCode"] = json!(code);
        one
    };
    let definition = json!({"status":"created","emailSubject":"Before",
        "documents":[common::inline_doc(1,&common::pdf::letter_hello())]});
    let id = e.create_envelope(&token, &definition).await;
    let text = id.to_string();
    let draft = text.as_str();

    let edits = json!([
        code(person(None, "signer", "Mina", 1), "Secret 1"),
        person(None, "carbonCopy", "Jo", 1),
        person(None, "certifiedDelivery", "Sam", 2),
        {"op":"setSubject","value":"After"},
    ]);
    let empty = snapshot(draft).await;
    assert_eq!(edit(draft, edits.clone()).await.status(), 200);
    let snap = snapshot(draft).await;
    assert_eq!(snap["subject"], "After");
    let shown = |snap: &Value| {
        let all = snap["people"].as_array().unwrap();
        all.iter()
            .map(|p| {
                format!(
                    "{} {} {} {} {}",
                    p["id"], p["name"], p["order"], p["eligible"], p["hasCode"]
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
            .replace('"', "")
    };
    assert_eq!(
        shown(&snap),
        "1 Mina 1 true true; 2 Jo 1 false false; 3 Sam 2 false false"
    );
    assert!(
        !snap.to_string().to_lowercase().contains("secret"),
        "{snap}"
    );
    let hash = async || {
        let rows = e.read_recipients(id).await;
        let mina = rows.iter().find(|r| r.recipient_id == 1).unwrap();
        mina.access_code_hash
            .as_ref()
            .map(|h| h.expose().to_owned())
    };
    // The receipt of a body with a code can't be used to guess the code.
    let path = format!("envelopes/{id}");
    let sent = json!({ "edits": edits }).to_string();
    let request = random::hash(&format!("{path}{:?}{sent}", empty["revision"].as_str()));
    let key = signxline_store::ReceiptKey {
        actor: e.sender_a.id,
        account: e.a.id,
        scope: s["scope"].as_str().unwrap().into(),
        request: request.iter().map(|b| format!("{b:02x}")).collect(),
    };
    let mut tx = e.store.begin().await.unwrap();
    let receipt = tx.console_receipt(&key, e.clock.now()).await.unwrap();
    tx.rollback().await.unwrap();
    let revision = format!("\"{}\"", empty["revision"].as_str().unwrap());
    let uri = format!("/console/api/{path}");
    for expected in [revision.as_str(), revision.trim_matches('"')] {
        let mut plain = Sha256::new();
        for part in ["PATCH", &uri, &sent, expected] {
            plain.update((part.len() as u64).to_be_bytes());
            plain.update(part);
        }
        assert_ne!(receipt.as_ref().unwrap().digest, plain.finalize().to_vec());
    }
    let first = hash().await.unwrap();
    assert!(first.starts_with("$argon2id$"));

    // One bad person refuses the whole batch.
    for bad in [
        person(Some("2"), "carbonCopy", "Jo", 0),
        person(Some("2"), "signer", "Jo", 1),
        person(Some("9"), "signer", "Jo", 1),
        person(None, "signer", " ", 1),
        code(person(Some("1"), "signer", "Mina", 1), "[omitted]"),
        json!({"op":"person","kind":"signer","name":"A","email":"nobody","order":1}),
        json!({"op":"removePerson","id":"9","deleteIds":[],"assign":[]}),
    ] {
        let edits = json!([{"op":"setSubject","value":"Lost"}, bad]);
        assert_eq!(edit(draft, edits).await.status(), 400, "{bad}");
    }
    assert_eq!(snapshot(draft).await["revision"], snap["revision"]);

    // Without a code the stored one stays, an empty one clears it.
    let edits = json!([person(Some("1"), "signer", "Mina", 3)]);
    assert_eq!(edit(draft, edits).await.status(), 200);
    assert_eq!(hash().await.as_ref(), Some(&first));
    let edits = json!([code(person(Some("1"), "signer", "Mina", 3), "another")]);
    assert_eq!(edit(draft, edits).await.status(), 200);
    assert_ne!(hash().await.unwrap(), first);
    let edits = json!([code(person(Some("1"), "signer", "Mina", 1), "")]);
    assert_eq!(edit(draft, edits).await.status(), 200);
    assert_eq!(hash().await, None);
    let reopened = snapshot(draft).await;
    assert_eq!(
        shown(&reopened),
        "1 Mina 1 true false; 2 Jo 1 false false; 3 Sam 2 false false"
    );
    assert_eq!(
        (&reopened["subject"], &reopened["message"]),
        (&json!("After"), &snap["message"])
    );

    // Fields go to a signer or are deleted, each named once.
    let at = |x: &str| json!({"documentId":"1","pageNumber":"1","xPosition":x,"yPosition":"20"});
    let mut holder = common::person(1, 1);
    holder["tabs"] = json!({"textTabs":[at("10"), at("90")],
        "radioGroupTabs":[{"documentId":"1","groupName":"g","radios":[
            {"pageNumber":"1","xPosition":"30","yPosition":"40","value":"a"},
            {"pageNumber":"1","xPosition":"30","yPosition":"60","value":"b"}]}]});
    let definition = json!({"status":"created","emailSubject":"Fields",
        "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
        "recipients":{"signers":[holder, common::person(2,2)],"carbonCopies":[common::person(3,3)]}});
    let fields = e.create_envelope(&token, &definition).await.to_string();
    let fields = fields.as_str();
    let before = snapshot(fields).await;
    let held: Vec<Value> = before["held"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            assert_eq!(
                (&d["parent"], &d["protected"]),
                (&json!("1"), &json!(false))
            );
            d["id"].clone()
        })
        .collect();
    assert_eq!(held.len(), 5);
    let remove = |delete: &[Value], assign: &[Value], owner: &str| {
        let assign: Vec<_> = assign
            .iter()
            .map(|f| json!({"fieldId":f,"ownerId":owner}))
            .collect();
        json!([{"op":"removePerson","id":"1","deleteIds":delete,"assign":assign}])
    };
    for bad in [
        json!([person(None, "signer", "New", 4), remove(&[], &held, "4")[0]]),
        json!([{"op":"removeFile","id":"1","deleteIds":held},remove(&held,&[],"2")[0]]),
        remove(&[], &[], "2"),
        remove(&held[1..], &[], "2"),
        remove(&held, &held[..1], "2"),
        remove(&held[..1], &held[1..], "3"),
        remove(&held[..1], &held[1..], "1"),
    ] {
        assert_eq!(edit(fields, bad.clone()).await.status(), 400, "{bad}");
    }
    let mut two = definition.clone();
    let mut other = common::person(4, 1);
    other["tabs"] = holder["tabs"].clone();
    two["recipients"]["signers"]
        .as_array_mut()
        .unwrap()
        .push(other);
    let another = e.create_envelope(&token, &two).await.to_string();
    let both = snapshot(&another).await;
    let moves: Vec<_> = ["1", "4"]
        .map(|id| {
            let ids: Vec<_> = both["held"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|f| f["parent"] == id)
                .map(|f| f["id"].clone())
                .collect();
            let mut request = remove(&[], &ids, "2")[0].clone();
            request["id"] = json!(id);
            request
        })
        .into();
    assert_eq!(edit(&another, json!(moves)).await.status(), 400);
    // A radio can't leave its group.
    let rows = before["held"].as_array().unwrap();
    assert_eq!(
        edit(fields, remove(&held[..4], &held[4..], "2"))
            .await
            .status(),
        400,
        "{rows:?}"
    );
    assert_eq!(snapshot(fields).await["revision"], before["revision"]);
    assert_eq!(
        edit(fields, remove(&held[..1], &held[1..], "2"))
            .await
            .status(),
        200
    );
    let after = snapshot(fields).await;
    let kept: std::collections::BTreeSet<_> = after["held"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            assert_eq!(d["parent"], "2");
            d["id"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(
        kept,
        held[1..]
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    );
    // The ID of somebody who left isn't used again.
    let edits = json!([
        {"op":"removePerson","id":"3","deleteIds":[],"assign":[]},
        person(None, "carbonCopy", "New", 1),
    ]);
    assert_eq!(edit(fields, edits).await.status(), 200);
    let ids: Vec<_> = snapshot(fields).await["people"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].clone())
        .collect();
    assert_eq!(ids, ["4", "2"]);

    // Fields that a text made, and people that a rule names, stay.
    let mut anchored = common::person(1, 1);
    anchored["tabs"] = json!({"signHereTabs":[{"anchorString":"Hello"}]});
    let mut hidden = common::person(1, 1);
    hidden["excludedDocuments"] = json!([1]);
    for (signer, rule) in [(anchored, false), (hidden, true)] {
        let definition = json!({"status":"created","emailSubject":"Kept","enforceSignerVisibility":rule,
            "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
            "recipients":{"signers":[signer, common::person(2,2)]}});
        let id = e.create_envelope(&token, &definition).await.to_string();
        let snap = snapshot(&id).await;
        assert_eq!(snap["people"][0]["locked"], rule, "{snap}");
        if rule {
            let mut locked = person(Some("1"), "signer", "Mina", 1);
            locked["delivery"] = json!({"method":"email"});
            assert_eq!(edit(&id, json!([locked])).await.status(), 400);
        }
        let ids: Vec<_> = snap["held"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["id"].clone())
            .collect();
        assert_eq!(ids.is_empty(), rule);
        assert_eq!(edit(&id, remove(&ids, &[], "2")).await.status(), 400);
        // Neither can they be gone and come back in one save.
        let mut both = remove(&ids, &[], "2");
        both.as_array_mut()
            .unwrap()
            .push(person(None, "signer", "Mina", 1));
        assert_eq!(edit(&id, both).await.status(), 400);
        let allowed = edit(&id, json!([person(None, "signer", "Mina", 1)]))
            .await
            .status();
        assert_eq!(allowed, if rule { 400 } else { 200 });
        assert_eq!(
            edit(&id, json!([{"op":"setSubject","value":"Free"}]))
                .await
                .status(),
            200
        );
    }
}

async fn console_snapshot(
    app: &Router,
    c: &str,
    s: &Value,
    id: signxline_core::EnvelopeId,
) -> Value {
    let path = format!("{}/envelopes/{id}", base(s));
    let answer = send(app, &path, c, None, Some(s)).await;
    serde_json::from_str(&body(answer).await).unwrap()
}

/// A bulk send that commits between the read and the save of the console.
async fn bulk_lock() {
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let definition = json!({"status":"created","emailSubject":"Before",
        "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
        "recipients":{"signers":[common::person(1,1)]}});
    let source = e.create_envelope(&token, &definition).await;
    let copy = e.create_envelope(&token, &definition).await;
    let other = e.create_envelope(&token, &definition).await;
    let batch = signxline_store::BulkBatch {
        id: uuid::Uuid::new_v4(),
        owner: signxline_store::Owner {
            account: e.a.id,
            user: e.sender_a.id,
        },
        list: uuid::Uuid::new_v4(),
        source,
        name: "Batch".into(),
        submitted_at: 1,
    };
    let edits = json!({"edits":[{"op":"setSubject","value":"After"}]});
    let before = console_snapshot(&app, &c, &s, source).await;
    let revision = before["revision"].as_str();
    let mut tx = e.store.begin().await.unwrap();
    let viewer = signxline_store::Viewer::new(e.sender_a.id, false);
    assert!(
        tx.lock_envelope(
            e.a.id,
            &viewer,
            source,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.insert_batch(&batch).await.unwrap();
    tx.insert_copy(&batch, 1, copy, "{}").await.unwrap();
    let path = format!("envelopes/{source}");
    // However long the save takes to get here, it finds the freeze.
    let (answer, ()) = tokio::join!(
        write(&app, &c, &s, "PATCH", &path, revision, &edits),
        async {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            tx.commit().await.unwrap();
        }
    );
    assert_eq!(answer.status(), 400);

    let handle = json!({"envelope": source.to_string(), "file": "%PDF-1.7"});
    for (id, origin) in [(source, "source"), (copy, "copy")] {
        let snap = console_snapshot(&app, &c, &s, id).await;
        assert_eq!(snap["workflow"]["bulk"], origin);
        assert_eq!(snap["locks"][0]["reason"], "bulk");
        assert!(!snap["rights"].as_array().unwrap().contains(&json!("save")));
        assert!(!snap["rights"].as_array().unwrap().contains(&json!("move")));
        let revision = snap["revision"].as_str();
        let path = format!("envelopes/{id}");
        let answer = write(&app, &c, &s, "PATCH", &path, revision, &edits).await;
        assert_eq!(answer.status(), 400);
        let path = format!("{path}/preparation");
        let answer = write(&app, &c, &s, "POST", &path, None, &json!({})).await;
        assert_eq!(answer.status(), 400);
        // What there is can still be looked at.
        // (Combining files takes the PDF worker, which isn't here.)
        let path = format!("/console/api/envelopes/{id}/files/1");
        assert_eq!(send(&app, &path, &c, None, Some(&s)).await.status(), 200);
    }
    let answer = write(&app, &c, &s, "POST", "uploads", revision, &handle).await;
    assert_eq!(answer.status(), 400);
    let snap = console_snapshot(&app, &c, &s, other).await;
    assert_eq!(
        (&snap["workflow"]["bulk"], &snap["locks"]),
        (&Value::Null, &json!([]))
    );

    let mut tx = e.store.begin().await.unwrap();
    tx.settle_copy(copy, Some("INVALID_REQUEST_PARAMETER"), 2)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let after = console_snapshot(&app, &c, &s, source).await;
    assert_eq!(
        (&after["revision"], &after["subject"]),
        (&before["revision"], &json!("Before"))
    );
    assert_eq!(after["locks"], json!([]));
    let path = format!("envelopes/{source}/preparation");
    let answer = write(&app, &c, &s, "POST", &path, None, &json!({})).await;
    assert_eq!(answer.status(), 200);
    let path = format!("envelopes/{source}");
    let mut again = edits.clone();
    again["edits"][0]["value"] = json!("Free");
    let answer = write(&app, &c, &s, "PATCH", &path, revision, &again).await;
    assert_eq!(answer.status(), 200);
}

/// The rules of an envelope are shown, and an edit of something else leaves
/// them as they were stored.
async fn workflow_kept() {
    let e = common::env_pdf().await;
    let host = e.add_user("Hedda Host", "hedda@example.test").await;
    e.add_member(host.id, e.a.id, Builtin::Sender).await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let edit = async |id: signxline_core::EnvelopeId, edits: Value| {
        let revision = console_snapshot(&app, &c, &s, id).await["revision"].clone();
        let path = format!("envelopes/{id}");
        let input = json!({ "edits": edits });
        write(&app, &c, &s, "PATCH", &path, revision.as_str(), &input)
            .await
            .status()
    };
    let stored = async |id: signxline_core::EnvelopeId| {
        let mut tx = e.store.begin().await.unwrap();
        let mut people = tx
            .recipients(
                e.a.id,
                &signxline_store::Viewer::new(e.sender_a.id, false),
                id,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap();
        people.sort_by_key(|r| r.recipient_id);
        let people: Vec<_> = people
            .iter()
            .map(|r| {
                (
                    r.recipient_id_guid,
                    r.routing_order,
                    r.name.clone(),
                    r.host
                        .as_ref()
                        .map(|h| (h.user, h.name.clone(), h.email.clone())),
                )
            })
            .collect();
        let mut rules = tx.workflow(e.a.id, id).await.unwrap();
        // It counts the versions of the envelope.
        rules.iter_mut().for_each(|r| r.generation = 0);
        let steps = tx.load_steps(e.a.id, id).await.unwrap();
        let access = tx.read_access(e.a.id, id).await.unwrap();
        let due: Vec<_> = tx
            .scan_due(i64::MAX, None, 100)
            .await
            .unwrap()
            .into_iter()
            .map(|d| (d.key.kind, d.key.subject))
            .collect();
        format!("{people:?} {rules:?} {steps:?} {access:?} {due:?}")
    };
    let pause = |order: &str, more: Value| {
        let mut step =
            json!({"action":"pause_before","triggerOnItem":"routing_order","itemId":order});
        for (key, value) in more.as_object().unwrap() {
            step[key] = value.clone();
        }
        step
    };
    let base = |more: Value| {
        let mut all = json!({"status":"created","emailSubject":"Before",
            "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
            "recipients":{"signers":[common::person(1,1), common::person(2,2)]}});
        for (key, value) in more.as_object().unwrap() {
            all[key] = value.clone();
        }
        all
    };
    let mut first = common::person(1, 1);
    first["excludedDocuments"] = json!([1]);
    let mut asked = common::person(1, 1);
    asked["tabs"] = json!({"checkboxTabs":[{"tabId":"ok","tabLabel":"Approval","documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10"}]});
    asked["tabs"]["radioGroupTabs"] = json!([{"documentId":"1","groupName":"Answer","radios":[
        {"pageNumber":"1","xPosition":"30","yPosition":"60","value":"b"},
        {"pageNumber":"1","xPosition":"30","yPosition":"40","value":"a"}]}]);
    let choice = |n: u32| json!({"recipientLabel":format!("c{n}"),"name":format!("Option {n}"),"email":format!("o{n}@example.test"),"roleName":"r"});
    let when = |n: u32, value: &str| json!({"order":n,"recipientLabel":format!("c{n}"),"filters":[{"scope":"tabs","recipientId":"1","tabId":"ok","tabLabel":"Approval","tabType":"checkbox","operator":"equals","value":value}]});
    let routing = json!({"recipientRouting":{"rules":{"conditionalRecipients":[{"recipientId":"2","order":"0",
        "recipientGroup":{"groupName":"g","groupMessage":"m","recipients":[choice(1),choice(2)]},
        "conditions":[when(1,"false"),when(2,"true")]}]}}});
    let delayed = json!({"delayedRouting":{"rules":[{"delay":"1.02:00:00"}]}});
    let cases = [
        (
            base(
                json!({"enforceSignerVisibility":true,"recipients":{"signers":[first, common::person(2,2)]}}),
            ),
            json!({"access":[{"personId":"2","documentId":"1"}]}),
        ),
        (
            base(
                json!({"workflow":{"scheduledSending":{"rules":[{"delay":"0.01:00:00"}]},"workflowSteps":[pause("2", delayed)]}}),
            ),
            json!({"schedule":{"delay":"0.01:00:00"},"pauses":[{"order":2,"clock":{"delay":"1.02:00:00"},"decided":false}]}),
        ),
        (
            base(
                json!({"recipients":{"inPersonSigners":[{"recipientId":"1","hostName":"Hedda Host","hostEmail":"hedda@example.test","signerName":"Gus Guest"}]}}),
            ),
            json!({"visits":[{"host":"Hedda Host","signer":"Gus Guest"}]}),
        ),
        (
            base(
                json!({"recipients":{"signers":[asked, common::person(2,2)]},"workflow":{"workflowSteps":[pause("2", routing)]}}),
            ),
            json!({"pauses":[{"order":2,"decided":true}],"branches":[
                {"slot":"2","signer":"Option 1","when":[{"person":"1","field":"Approval","operator":"equals","value":"false"}]},
                {"slot":"2","signer":"Option 2","when":[{"person":"1","field":"Approval","operator":"equals","value":"true"}]}]}),
        ),
    ];
    for (definition, shown) in cases {
        let id = e.create_envelope(&token, &definition).await;
        let snap = console_snapshot(&app, &c, &s, id).await;
        let mut expected =
            json!({"phase":"draft","waits":[],"visits":[],"pauses":[],"branches":[],"due":[]});
        for (key, value) in shown.as_object().unwrap() {
            expected[key] = value.clone();
        }
        if shown.get("visits").is_none() {
            expected["ruled"] = json!(true);
        }
        assert_eq!(snap["workflow"], expected);
        let before = stored(id).await;
        let edits = json!([{"op":"setSubject","value":"After"}]);
        assert_eq!(edit(id, edits).await, 200);
        assert_eq!(stored(id).await, before);

        // Notices change nothing of the rules either.
        let days = e.api.config.default_expiry_days;
        let installed = json!({"defaults":true,"remind":false,"delay":0,"repeat":0,"expire":false,"days":days,"warn":0});
        assert_eq!(snap["defaults"], installed);
        let own = json!({"defaults":false,"remind":true,"delay":3,"repeat":0,"expire":true,"days":30,"warn":0});
        assert_eq!(edit(id, json!([{"op":"notices","value":own}])).await, 200);
        let after = console_snapshot(&app, &c, &s, id).await;
        assert_eq!(
            (&after["notice"], &after["workflow"]),
            (&own, &snap["workflow"])
        );
        // The warning would come before the start.
        let mut bad = own.clone();
        bad["warn"] = json!(30);
        let edits = json!([{"op":"setSubject","value":"Lost"},{"op":"notices","value":bad}]);
        assert_eq!(edit(id, edits).await, 400);
        assert_eq!(edit(id, json!([{"op":"notices","value":own}])).await, 200);
        assert_eq!(
            console_snapshot(&app, &c, &s, id).await["revision"],
            after["revision"]
        );
        if shown.get("branches").is_some() || shown.get("visits").is_some() {
            assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
            let now = console_snapshot(&app, &c, &s, id).await;
            if shown.get("branches").is_some() {
                let radios: Vec<_> = now["fields"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|f| f["type"] == "radio")
                    .collect();
                let options:Vec<_> = radios.iter().map(|f|json!({"id":f["id"],"value":f["props"]["options"][0]["value"],"selected":false})).collect();
                let change = json!([{"op":"properties","id":radios[0]["id"],"ownerId":"1","label":"Answer","props":{"required":true,"options":options}}]);
                assert_eq!(edit(id, change).await, 200);
            }
            let now = console_snapshot(&app, &c, &s, id).await;
            let path = format!("envelopes/{id}/review");
            let answer = write(
                &app,
                &c,
                &s,
                "POST",
                &path,
                now["revision"].as_str(),
                &json!({"action":"send"}),
            )
            .await;
            let review: Value = serde_json::from_str(&body(answer).await).unwrap();
            let mail = review["mail"]
                .as_array()
                .unwrap_or_else(|| panic!("{review}"));
            if shown.get("visits").is_some() {
                assert!(
                    mail.iter()
                        .any(|m| m["when"] == "soon" && m["email"] == "hedda@example.test"),
                    "{review}"
                );
            } else {
                assert_eq!(
                    mail.iter().filter(|m| m["when"] == "maybe").count(),
                    2,
                    "{review}"
                );
            }
        }
    }
    // A rule of a later release, which nobody here can judge.
    let id = e
        .create_envelope(
            &token,
            &base(json!({"workflow":{"scheduledSending":{"rules":[{"delay":"0.01:00:00"}]}}})),
        )
        .await;
    let mut tx = e.store.begin().await.unwrap();
    let mut rules = tx.workflow(e.a.id, id).await.unwrap().unwrap();
    rules.definition["later"] = json!(true);
    let text = rules.definition.to_string();
    drop(tx);
    let sql: &'static str =
        format!("UPDATE workflow SET definition='{text}' WHERE envelope_id='{id}'").leak();
    execute(&e, sql).await;
    let snap = console_snapshot(&app, &c, &s, id).await;
    assert_eq!(snap["locks"][0]["reason"], "unknown");
    assert_eq!(
        edit(id, json!([{"op":"setSubject","value":"After"}])).await,
        400
    );
}

/// The sizes and places are those of the pages as they are displayed, also
/// for turned pages whose visible part starts elsewhere.
async fn page_window() {
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let get = async |path: &str| send(&app, path, &c, None, Some(&s)).await;
    let vectors = include_str!("../../../apps/page-layout/vectors.json");
    let vectors: Vec<Value> = serde_json::from_str(vectors).unwrap();
    let mut pages = Vec::new();
    let mut fixed = Vec::new();
    for (i, v) in vectors.iter().enumerate() {
        let crop = [0, 1, 2, 3].map(|i| v["crop"][i].as_f64().unwrap());
        let turned = v["rotate"].as_i64().unwrap() as i32;
        pages.push(common::pdf::Page::with_text("").crop(crop).rotate(turned));
        let at = |name: &str| v["box"][name].to_string();
        fixed.push(
            json!({"documentId":"1","pageNumber":(i + 1).to_string(),"tabLabel":format!("t{i}"),
            "xPosition":at("x"),"yPosition":at("y"),"width":at("width"),"height":at("height")}),
        );
    }
    // The same text twice, and more pages than one window has.
    let twice = common::pdf::Page::with_text("Sign").text(72.0, 500.0, 12.0, "Sign");
    pages.push(twice);
    pages.resize(130, common::pdf::Page::with_text(""));
    // Too long for any image.
    pages.push(common::pdf::Page::empty([0.0, 0.0, 10.0, 14_000.0]));
    let mut signer = common::person(1, 1);
    signer["tabs"] = json!({"textTabs": fixed, "signHereTabs":[
        {"anchorString":"Sign"},
        {"anchorString":"Nowhere","anchorIgnoreIfNotPresent":"true"}]});
    let definition = json!({"status":"created","emailSubject":"Pages",
        "documents":[common::inline_doc(1,&common::pdf::pdf(&pages))],
        "recipients":{"signers":[signer]}});
    let id = e.create_envelope(&token, &definition).await;
    let base = format!("/console/api/envelopes/{id}");
    // Never a guess at a size before the file is prepared.
    let window = format!("{base}/pages?documentId=1&start=1");
    assert_eq!(get(&window).await.status(), 404);
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));

    let snap = console_snapshot(&app, &c, &s, id).await;
    assert_eq!(
        (
            &snap["documents"][0]["state"],
            &snap["documents"][0]["pages"]
        ),
        (&json!("ready"), &json!(131))
    );
    let missing = snap["missing"].as_array().unwrap();
    assert_eq!(missing.len(), 1);
    assert_eq!(
        (
            &missing[0]["query"],
            &missing[0]["personId"],
            &missing[0]["required"]
        ),
        (&json!("Nowhere"), &json!("1"), &json!(false))
    );

    let text = body(get(&window).await).await;
    assert!(!text.contains("iVBOR"));
    let first: Value = serde_json::from_str(&text).unwrap();
    let first = first["pages"].as_array().unwrap();
    assert_eq!(first.len(), 100);
    for (i, v) in vectors.iter().enumerate() {
        let page = &first[i];
        assert_eq!(page["number"], i + 1);
        for side in ["width", "height"] {
            assert_eq!(page[side].as_f64(), v[side].as_f64(), "{page}");
        }
        assert_eq!(page["widths"], json!([480, 960, 1600]));
        let placed = &snap["fields"][i];
        assert_eq!(
            (&placed["box"], &placed["source"], &placed["ownerId"]),
            (&v["box"], &json!("ordinary"), &json!("1"))
        );
        assert_eq!(
            (&placed["type"], &placed["label"]),
            (&json!("text"), &json!(format!("t{i}")))
        );
    }
    let anchored = &snap["fields"].as_array().unwrap()[4..];
    assert_eq!(anchored.len(), 2);
    for one in anchored {
        assert_eq!(
            (&one["source"], &one["query"], &one["type"]),
            (&json!("anchor"), &json!("Sign"), &json!("signHere"))
        );
    }
    let rest = body(get(&format!("{base}/pages?documentId=1&start=101")).await).await;
    let rest: Value = serde_json::from_str(&rest).unwrap();
    assert_eq!(rest["pages"].as_array().unwrap().len(), 31);
    assert_eq!(
        (&rest["pages"][30]["number"], &rest["pages"][30]["widths"]),
        (&json!(131), &json!([]))
    );
    for (query, status) in [
        ("documentId=1&start=0", 400),
        ("documentId=2&start=1", 404),
        ("documentId=1", 400),
        ("documentId=1&start=1&x=1", 400),
    ] {
        assert_eq!(
            get(&format!("{base}/pages?{query}")).await.status(),
            status,
            "{query}"
        );
    }

    let revision = snap["documents"][0]["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let image = |page: u32, width: u32, revision: &str| {
        format!("{base}/image?documentId=1&page={page}&width={width}&revision={revision}")
    };
    let made = get(&image(2, 480, &revision)).await;
    assert_eq!(made.status(), 200);
    assert_eq!(made.headers()["content-type"], "image/png");
    assert_eq!(made.headers()["cache-control"], "no-store");
    let png = to_bytes(made.into_body(), 1 << 22).await.unwrap();
    let side = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
    // Turned once, by the server: 400 to 300.
    assert_eq!((side(16), side(20)), (480, 360));
    for (path, status) in [
        (image(2, 480, "old"), 412),
        (image(2, 500, &revision), 400),
        (image(131, 480, &revision), 400),
        (image(132, 480, &revision), 404),
        (image(0, 480, &revision), 404),
    ] {
        assert_eq!(get(&path).await.status(), status, "{path}");
    }
    // Somebody else of the account sees neither.
    let foreign = e.token_a(&e.admin_a).await;
    let hidden = e.create_envelope(&foreign, &definition).await;
    for path in [
        "pages?documentId=1&start=1".to_owned(),
        format!("image?documentId=1&page=1&width=480&revision={revision}"),
    ] {
        let answer = get(&format!("/console/api/envelopes/{hidden}/{path}")).await;
        assert!(!answer.status().is_success());
        let text = to_bytes(answer.into_body(), 4096).await.unwrap();
        assert!(String::from_utf8_lossy(&text).contains("ENVELOPE_DOES_NOT_EXIST"));
    }
    // An edit of something else keeps the pages.
    let path = format!("envelopes/{id}");
    let edits = json!({"edits":[{"op":"setSubject","value":"Same pages"}]});
    let answer = write(
        &app,
        &c,
        &s,
        "PATCH",
        &path,
        snap["revision"].as_str(),
        &edits,
    )
    .await;
    assert_eq!(answer.status(), 200);
    assert_eq!(get(&image(2, 480, &revision)).await.status(), 200);
}

/// Placing, moving and sizing one field as the page of the console does it.
async fn field_box() {
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let pages = [
        common::pdf::Page::with_text("Sign"),
        common::pdf::Page::with_text("").rotate(90),
    ];
    let mut signer = common::person(1, 1);
    signer["tabs"] = json!({"signHereTabs":[{"anchorString":"Sign"}],
        "textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"600","yPosition":"5","tabLabel":"raw"}],
        "radioGroupTabs":[{"documentId":"1","groupName":"g","radios":[
            {"pageNumber":"1","xPosition":"10","yPosition":"300","value":"a"},
            {"pageNumber":"1","xPosition":"10","yPosition":"330","value":"b"}]}]});
    let mut copy = common::person(3, 3);
    copy["email"] = json!("copy@example.com");
    let definition = json!({"status":"created","emailSubject":"Fields",
        "documents":[common::inline_doc(1,&common::pdf::pdf(&pages)), common::inline_doc(2,&common::pdf::letter_hello())],
        "recipients":{"signers":[signer, common::person(2, 2)],"carbonCopies":[copy]}});
    let id = e.create_envelope(&token, &definition).await;
    let path = format!("envelopes/{id}");
    let place = async |edits: Value| {
        let now = console_snapshot(&app, &c, &s, id).await;
        let edits = json!({"edits":edits});
        let answer = write(
            &app,
            &c,
            &s,
            "PATCH",
            &path,
            now["revision"].as_str(),
            &edits,
        )
        .await;
        let status = answer.status().as_u16();
        let after = console_snapshot(&app, &c, &s, id).await;
        if status != 200 {
            assert_eq!(after["fields"], now["fields"]);
        }
        (status, after)
    };
    let edit = |id: Option<&str>, t: &str, owner: &str, page: u32, at: [f64; 4]| {
        let mut edit = json!({"op":"place","type":t,"ownerId":owner,"documentId":"1","page":page,
            "box":{"x":at[0] as i64,"y":at[1] as i64,"width":at[2] as i64,"height":at[3] as i64}});
        if let Some(id) = id {
            edit["id"] = json!(id);
        }
        edit
    };
    let new =
        |t: &str, owner: &str, page: u32, at: [f64; 4]| json!([edit(None, t, owner, page, at)]);
    // Never on pages that nobody has measured.
    assert_eq!(
        place(new("text", "1", 1, [10., 10., 120., 17.])).await.0,
        400
    );
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));

    let find = |snap: &Value, test: &dyn Fn(&Value) -> bool| {
        let all = snap["fields"].as_array().unwrap();
        all.iter().find(|f| test(f)).cloned().unwrap_or_default()
    };
    // Every type fits exactly into the last corner of the turned page, and
    // not one unit further.
    let snap = console_snapshot(&app, &c, &s, id).await;
    let types = snap["fieldTypes"].as_array().unwrap();
    assert_eq!(types.len(), 18);
    let raw = find(&snap, &|f| f["label"] == "raw");
    assert_eq!(raw["box"]["x"], 600);
    let display = &raw["shown"];
    assert!(display["x"].as_f64().unwrap() + display["width"].as_f64().unwrap() <= 612.);
    assert_eq!(display["height"].as_f64(), raw["box"]["height"].as_f64());
    let revision = snap["documents"][0]["revision"].clone();
    let mut last = snap.clone();
    for one in types {
        let t = one["type"].as_str().unwrap();
        let [w, h] = ["width", "height"].map(|k| one[k].as_f64().unwrap());
        let corner = [792.0 - w, 612.0 - h, w, h];
        for over in [[1., 0., 0., 0.], [0., 1., 0., 0.]] {
            let at = [0, 1, 2, 3].map(|i| corner[i] + over[i]);
            assert_eq!(place(new(t, "2", 2, at)).await.0, 400, "{t}");
        }
        let (status, after) = place(new(t, "2", 2, corner)).await;
        assert_eq!(status, 200, "{t}");
        if t == "radioGroup" {
            // Two options, at the top and at the bottom of the box.
            let all = after["fields"].as_array().unwrap().iter();
            let mine = all.filter(|f| f["type"] == "radio" && f["ownerId"] == "2");
            let at: Vec<_> = mine.map(|f| f["box"]["y"].as_i64().unwrap()).collect();
            assert_eq!(at, [576, 600]);
            last = after;
            continue;
        }
        let made = find(&after, &|f| f["type"] == t && f["ownerId"] == "2");
        assert_eq!(
            made["box"],
            json!({"x":corner[0] as i64,"y":corner[1] as i64,"width":w as i64,"height":h as i64}),
            "{t}"
        );
        assert_eq!(
            (&made["page"], &made["source"]),
            (&json!(2), &json!("ordinary"))
        );
        last = after;
    }
    // The pages stay as they are.
    assert_eq!(
        (
            &last["documents"][0]["state"],
            &last["documents"][0]["revision"]
        ),
        (&json!("ready"), &revision)
    );

    for (why, bad) in [
        (
            "a copy takes no fields",
            new("text", "3", 1, [10., 10., 50., 17.]),
        ),
        ("nobody", new("text", "9", 1, [10., 10., 50., 17.])),
        ("no page", new("text", "1", 3, [10., 10., 50., 17.])),
        ("no size", new("text", "1", 1, [10., 10., 0., 17.])),
        ("outside", new("text", "1", 1, [-1., 10., 50., 17.])),
        ("no such type", new("radio", "1", 1, [10., 10., 12., 12.])),
        (
            "too small a signature",
            new("signHere", "1", 1, [10., 10., 69., 20.]),
        ),
    ] {
        assert_eq!(place(bad).await.0, 400, "{why}");
    }

    // One that lies over the edge stays as it was sent until it is moved.
    let raw = find(&last, &|f| f["label"] == "raw");
    assert_eq!(raw["box"], json!({"x":600,"y":5,"width":120,"height":17}));
    let key = raw["id"].as_str().unwrap();
    assert_eq!(
        place(json!([edit(
            Some(key),
            "text",
            "1",
            1,
            [600., 6., 120., 17.]
        )]))
        .await
        .0,
        400
    );
    // The person, the page and the place at once.
    let (status, after) = place(json!([edit(
        Some(key),
        "text",
        "2",
        2,
        [20., 30., 120., 17.]
    )]))
    .await;
    assert_eq!(status, 200);
    let moved = find(&after, &|f| f["id"] == key);
    assert_eq!(
        (&moved["ownerId"], &moved["page"], &moved["box"]["x"]),
        (&json!("2"), &json!(2), &json!(20))
    );
    let one_line = async || {
        let mut tx = e.store.begin().await.unwrap();
        let viewer = signxline_store::Viewer::new(e.sender_a.id, false);
        let rows = tx
            .tabs(
                e.a.id,
                &viewer,
                id,
                signxline_store::EnvelopeKind::Envelope,
                &Default::default(),
            )
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        let row = rows.iter().find(|t| t.tab_id.to_string() == key).unwrap();
        (row.props.auto_width, row.props.one_line)
    };
    // A move doesn't change how its text is drawn, a new size does.
    assert_eq!(one_line().await, (true, true));
    // Two edits of one field in a batch: the last one stays.
    let twice = json!([
        edit(Some(key), "text", "1", 2, [20., 30., 120., 17.]),
        edit(Some(key), "text", "2", 1, [21., 31., 90., 40.])
    ]);
    let (status, after) = place(twice).await;
    assert_eq!(status, 200);
    let moved = find(&after, &|f| f["id"] == key);
    assert_eq!(
        (&moved["ownerId"], &moved["page"], &moved["box"]),
        (
            &json!("2"),
            &json!(1),
            &json!({"x":21,"y":31,"width":90,"height":40})
        )
    );
    assert_eq!(one_line().await, (false, false));

    // The height of a signature follows its width.
    let sign = find(&after, &|f| {
        f["type"] == "signHere" && f["source"] == "ordinary"
    });
    let sign = sign["id"].as_str().unwrap();
    for (width, height) in [(70, 20), (99, 28), (280, 80)] {
        let at = [5., 5., f64::from(width), f64::from(height)];
        let (status, after) = place(json!([edit(Some(sign), "signHere", "2", 1, at)])).await;
        assert_eq!(status, 200);
        let made = find(&after, &|f| f["id"] == sign);
        assert_eq!(
            (&made["box"]["width"], &made["box"]["height"]),
            (&json!(width), &json!(height))
        );
    }

    // What was made from a text stays there, and an option in its group.
    let anchored = find(&after, &|f| f["source"] == "anchor");
    let at = [50., 50., 140., 40.];
    assert_eq!(
        place(json!([edit(
            anchored["id"].as_str(),
            "signHere",
            "1",
            1,
            at
        )]))
        .await
        .0,
        400
    );
    let radio = find(&after, &|f| f["type"] == "radio");
    let radio = radio["id"].as_str();
    for (owner, page, size) in [("2", 1, 12.), ("1", 1, 13.)] {
        assert_eq!(
            place(json!([edit(
                radio,
                "radio",
                owner,
                page,
                [40., 300., size, size]
            )]))
            .await
            .0,
            400
        );
    }
    let (status, after) = place(json!([edit(radio, "radio", "1", 2, [40., 300., 12., 12.])])).await;
    assert_eq!(status, 200);
    let made = find(&after, &|f| f["id"].as_str() == radio);
    assert_eq!((&made["page"], &made["box"]["x"]), (&json!(2), &json!(40)));
    let other = find(&after, &|f| {
        f["type"] == "radio" && f["id"].as_str() != radio
    });
    assert_eq!(
        (&other["page"], &other["box"]["x"]),
        (&json!(1), &json!(10))
    );

    // Nobody gets a field on a file they may not see.
    let mut blind = common::person(1, 1);
    blind["excludedDocuments"] = json!([1]);
    let definition = json!({"status":"created","emailSubject":"Hidden","enforceSignerVisibility":true,
        "documents":[common::inline_doc(1,&common::pdf::letter_hello()), common::inline_doc(2,&common::pdf::letter_hello())],
        "recipients":{"signers":[blind, common::person(2, 2)]}});
    let id = e.create_envelope(&token, &definition).await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let path = format!("envelopes/{id}");
    for (owner, status) in [("1", 400), ("2", 200)] {
        let now = console_snapshot(&app, &c, &s, id).await;
        let edits = json!({"edits":new("text", owner, 1, [10., 10., 50., 17.])});
        let answer = write(
            &app,
            &c,
            &s,
            "PATCH",
            &path,
            now["revision"].as_str(),
            &edits,
        )
        .await;
        assert_eq!(answer.status(), status, "{owner}");
    }
}

async fn field_types() {
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let mut signer = common::person(1, 1);
    signer["tabs"] = json!({"signHereTabs":[{"anchorString":"Hello"}]});
    let definition = json!({"status":"created","emailSubject":"Fields",
        "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
        "recipients":{"signers":[signer, common::person(2, 2)]}});
    let id = e.create_envelope(&token, &definition).await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let path = format!("envelopes/{id}");
    let save = async |edits: Value| {
        let now = console_snapshot(&app, &c, &s, id).await;
        let edits = json!({"edits":edits});
        let revision = now["revision"].as_str();
        let answer = write(&app, &c, &s, "PATCH", &path, revision, &edits).await;
        let status = answer.status().as_u16();
        let after = console_snapshot(&app, &c, &s, id).await;
        if status != 200 {
            assert_eq!(after["fields"], now["fields"]);
        }
        (status, after["fields"].as_array().unwrap().clone())
    };
    let anchored = save(json!([])).await.1[0].clone();
    assert_eq!(anchored["source"], "anchor");
    let of = |all: &[Value], t: &str| -> Vec<Value> {
        let mine = all
            .iter()
            .filter(|f| f["type"] == t && f["source"] != "anchor");
        mine.cloned().collect()
    };
    let field = |id: &Value, label: &str, props: Value| json!([{"op":"properties","id":id,"ownerId":"2","label":label,"props":props}]);
    let snap = console_snapshot(&app, &c, &s, id).await;

    // What a new field has, what it takes, what it refuses.
    let font = json!({"font":"CourierNew","size":14});
    let with = |more: Value| {
        let mut all = font.clone();
        all.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        all
    };
    let list = |a: &str, b: &str, both: bool| json!([{"name":"One","value":a,"selected":both},{"name":"Two","value":b,"selected":true}]);
    let plain = json!({"required":false});
    let texts = |good: &str, bad: Value| {
        let good = with(json!({"required":true,"text":good}));
        (json!({"required":false,"text":""}), good, bad)
    };
    let cases: Vec<(&str, Value, Value, Value)> = [
        ("signHere", (json!({"required":true,"scale":1.0}), json!({"required":false,"scale":1.5}),
            json!([{"scale":0.49},{"scale":2.01},{"text":"x"},{"font":"Arial"}]))),
        ("initialHere", (json!({"required":true,"scale":1.0}), json!({"required":false,"scale":0.5}),
            json!([{"scale":0.49},{"scale":2.01},{"checked":true}]))),
        ("dateSigned", (json!({}), font.clone(), json!([{"required":true},{"text":"x"}]))),
        ("fullName", (json!({}), font.clone(), json!([{"required":true},{"text":"x"}]))),
        ("firstName", (json!({}), font.clone(), json!([{"text":"x"}]))),
        ("lastName", (json!({}), font.clone(), json!([{"text":"x"}]))),
        ("emailAddress", (json!({}), font.clone(), json!([{"text":"x"}]))),
        ("company", (plain.clone(), with(json!({"required":true})), json!([{"text":"x"}]))),
        ("title", (plain.clone(), with(json!({"required":true})), json!([{"text":"x"}]))),
        ("text", texts("Some words", json!([{"size":13},{"font":"Papyrus"},{"decimal":"1"},{"options":[]},{"other":1}]))),
        ("email", texts("a@example.com", json!([{"text":"nobody"}]))),
        ("number", texts("-12.5", json!([{"text":"twelve"}]))),
        ("date", texts("02/29/2028", json!([{"text":"02/29/2027"},{"text":"2028-02-29"}]))),
        ("note", (json!({"text":""}), with(json!({"text":"Read this"})), json!([{"required":true}]))),
        ("numerical", (plain.clone(),
            with(json!({"required":true,"decimal":"1234.50","lower":"-1.00","upper":"2000.00"})),
            json!([{"decimal":"5","upper":"4"},{"decimal":"1.234"},{"lower":"3","upper":"2"},{"decimal":"1000000000"},{"text":"1"}]))),
        ("checkbox", (json!({"required":false,"checked":false}), json!({"required":true,"checked":true}),
            json!([{"size":9},{"text":"x"}]))),
        ("list", (json!({"required":false,"options":[{"name":"1","value":"1","selected":false},{"name":"2","value":"2","selected":false}]}),
            with(json!({"required":true,"options":list("a","b",false)})),
            json!([{}, {"options":[]}, {"options":list("a","b",true)}, {"options":[{"name":" ","value":"a","selected":false}]},
                {"options":[{"value":"a","selected":false}]}]))),
    ]
    .map(|(t, (first, good, bad))| (t, first, good, bad))
    .into();
    assert_eq!(
        cases.len() + 1,
        snap["fieldTypes"].as_array().unwrap().len()
    );
    for (t, first, good, bad) in cases {
        let types = snap["fieldTypes"].as_array().unwrap();
        let size = types.iter().find(|x| x["type"] == t).unwrap();
        let at = json!({"x":300,"y":300,"width":size["width"],"height":size["height"]});
        let add = json!([{"op":"place","type":t,"ownerId":"1","documentId":"1","page":1,"box":at}]);
        let (status, all) = save(add).await;
        assert_eq!(status, 200, "{t}");
        let made = of(&all, t)[0].clone();
        assert_eq!((&made["props"], &made["label"]), (&first, &json!(t)), "{t}");
        for bad in bad.as_array().unwrap() {
            let edit = field(&made["id"], "x", bad.clone());
            assert_eq!(save(edit).await.0, 400, "{t} {bad}");
        }
        let (status, all) = save(field(&made["id"], "Mine", good.clone())).await;
        assert_eq!(status, 200, "{t}");
        let set = of(&all, t)[0].clone();
        assert_eq!(set["props"], good, "{t}");
        assert_eq!(
            (&set["id"], &set["label"], &set["ownerId"]),
            (&made["id"], &json!("Mine"), &json!("2"))
        );
        // A line is as high as its font needs, a box keeps its size.
        let want = match t {
            "signHere" => (210, 60),
            "initialHere" => (28, 20),
            "checkbox" => (12, 12),
            "note" => (200, 51),
            _ => (120, 21),
        };
        assert_eq!(
            (&set["box"]["width"], &set["box"]["height"]),
            (&json!(want.0), &json!(want.1)),
            "{t}"
        );

        let mut at = set["box"].clone();
        at["x"] = json!(20);
        let mut wide = at.clone();
        wide["width"] = json!(want.0 + 1);
        for (at, status) in [
            (wide, 400),
            (json!({"x":611,"y":1,"width":want.0,"height":want.1}), 400),
            (at.clone(), 200),
        ] {
            let mut edit = json!([{"op":"duplicate","id":set["id"],"box":at}]);
            if t == "text" && status == 200 {
                edit = json!([
                    field(&set["id"], "Before", good.clone())[0],
                    edit[0],
                    field(&set["id"], "Mine", good.clone())[0]
                ]);
            }
            assert_eq!(save(edit).await.0, status, "{t}");
        }
        let both = of(&save(json!([])).await.1, t);
        assert_eq!(both.len(), 2, "{t}");
        let copy = both.iter().find(|f| f["id"] != set["id"]).unwrap();
        assert_eq!(copy["box"], at, "{t}");
        if t == "text" {
            assert_eq!(copy["label"], "Before");
            assert_eq!(
                both.iter().find(|f| f["id"] == set["id"]).unwrap()["label"],
                "Mine"
            );
        }
        for key in ["props", "label", "ownerId", "source"] {
            if t == "text" && key == "label" {
                continue;
            }
            assert_eq!(copy[key], set[key], "{t}");
        }
        // Everything goes back to the default that isn't given.
        let options = if t == "list" {
            json!({"options":first["options"]})
        } else {
            json!({})
        };
        let (status, all) = save(field(&set["id"], "", options)).await;
        assert_eq!(status, 200, "{t}");
        let back = of(&all, t)
            .into_iter()
            .find(|f| f["id"] == set["id"])
            .unwrap();
        assert_eq!((&back["props"], &back["label"]), (&first, &json!(t)), "{t}");
        let gone = json!([{"op":"delete","id":set["id"]},{"op":"delete","id":copy["id"]}]);
        let (status, all) = save(gone).await;
        assert_eq!((status, of(&all, t).len()), (200, 0), "{t}");
    }

    // The options of a group.
    let add = |owner: &str, y: i64| {
        json!({"op":"place","type":"radioGroup","ownerId":owner,"documentId":"1","page":1,
        "box":{"x":300,"y":y,"width":12,"height":36}})
    };
    let (status, all) = save(json!([add("1", 300)])).await;
    assert_eq!(status, 200);
    let made = of(&all, "radio");
    let [a, b] = made.as_slice() else {
        panic!("{made:?}")
    };
    assert_eq!(
        (&a["label"], &a["groupId"]),
        (&json!("Options"), &b["groupId"])
    );
    assert_eq!(
        a["props"],
        json!({"required":false,"options":[{"value":"1","selected":false}]})
    );
    let stay = |f: &Value, value: &str, selected: bool| json!({"id":f["id"],"value":value,"selected":selected});
    let new = |value: &str, side: i64, x: i64| json!({"value":value,"selected":false,"box":{"x":x,"y":400,"width":side,"height":side}});
    for (why, options) in [
        (
            "two defaults",
            json!([stay(a, "1", true), stay(b, "2", true)]),
        ),
        (
            "the same value",
            json!([stay(a, "1", true), stay(b, "1", false)]),
        ),
        ("no value", json!([stay(a, " ", true), stay(b, "1", false)])),
        ("nothing to choose", json!([])),
        (
            "twice the same",
            json!([stay(a, "1", true), stay(a, "2", false)]),
        ),
        (
            "another size",
            json!([stay(a, "1", true), new("3", 13, 300)]),
        ),
        (
            "over the edge",
            json!([stay(a, "1", true), new("3", 12, 601)]),
        ),
        ("somebody else's", json!([stay(&anchored, "1", true)])),
        ("without a place", json!([{"value":"1","selected":false}])),
    ] {
        assert_eq!(
            save(field(&a["id"], "Colour", json!({"options":options})))
                .await
                .0,
            400,
            "{why}"
        );
    }
    e.set_settings(&json!({"tabAccountSettings":{"radioTabsEnabled":false}}))
        .await;
    let existing = json!([stay(a, "1", true), stay(b, "2", false)]);
    assert_eq!(
        save(field(&a["id"], "Options", json!({"options":existing})))
            .await
            .0,
        200
    );
    let added = json!([stay(a, "1", true), stay(b, "2", false), new("3", 12, 330)]);
    assert_eq!(
        save(field(&a["id"], "Options", json!({"options":added})))
            .await
            .0,
        400
    );
    e.set_settings(&json!({"tabAccountSettings":{"radioTabsEnabled":true}}))
        .await;
    let options = json!([stay(b, "blue", true), new("red", 12, 330)]);
    let (status, all) = save(field(
        &b["id"],
        "Colour",
        json!({"required":true,"options":options}),
    ))
    .await;
    assert_eq!(status, 200);
    let now = of(&all, "radio");
    assert_eq!(now.len(), 2);
    assert!(now.iter().all(|f| f["ownerId"] == "2"
        && f["label"] == "Colour"
        && f["groupId"] == a["groupId"]
        && f["props"]["required"] == true));
    let blue = now.iter().find(|f| f["id"] == b["id"]).unwrap();
    assert_eq!(
        (&blue["props"]["options"], &blue["box"]),
        (&json!([{"value":"blue","selected":true}]), &b["box"])
    );
    let red = now.iter().find(|f| f["id"] != b["id"]).unwrap();
    assert_eq!(
        (&red["box"]["x"], &red["props"]["options"][0]["value"]),
        (&json!(330), &json!("red"))
    );
    // The copy has all options and a name of its own.
    let (status, all) = save(
        json!([{"op":"duplicate","id":blue["id"],"box":{"x":310,"y":100,"width":12,"height":12}}]),
    )
    .await;
    assert_eq!(status, 200);
    let copies: Vec<_> = of(&all, "radio")
        .into_iter()
        .filter(|f| f["groupId"] != a["groupId"])
        .collect();
    assert_eq!(
        copies.iter().map(|f| f["box"].clone()).collect::<Vec<_>>(),
        [
            json!({"x":310,"y":100,"width":12,"height":12}),
            json!({"x":340,"y":176,"width":12,"height":12})
        ]
    );
    assert!(copies.iter().all(|f| f["label"] == "Colour 2"));
    let same = json!({"options":[stay(&copies[0], "blue", true)]});
    assert_eq!(save(field(&copies[0]["id"], "Colour", same)).await.0, 400);
    let (status, all) = save(json!([{"op":"delete","id":red["id"]}])).await;
    assert_eq!((status, of(&all, "radio").len()), (200, 2));

    // Groups go to another person, unless that one has the name already.
    let (status, all) = save(json!([add("1", 500)])).await;
    assert_eq!(status, 200);
    let mine: Vec<_> = of(&all, "radio")
        .into_iter()
        .filter(|f| f["ownerId"] == "2")
        .collect();
    let ids = [&mine[0]["groupId"], &mine[0]["id"], &mine[1]["id"]];
    let assign: Vec<_> = ids
        .iter()
        .map(|id| json!({"fieldId":id,"ownerId":"1"}))
        .collect();
    let (status, all) =
        save(json!([{"op":"removePerson","id":"2","deleteIds":[],"assign":assign}])).await;
    assert_eq!(status, 200);
    assert_eq!(
        of(&all, "radio")
            .iter()
            .filter(|f| f["ownerId"] == "1")
            .count(),
        4
    );

    // What was made from a text can't change.
    let at = &anchored["box"];
    for edit in [
        json!({"op":"properties","id":anchored["id"],"ownerId":"1","label":"x","props":{}}),
        json!({"op":"duplicate","id":anchored["id"],"box":at}),
        json!({"op":"delete","id":anchored["id"]}),
        json!({"op":"delete","id":"nothing"}),
    ] {
        assert_eq!(save(json!([edit])).await.0, 400);
    }
}

fn files_in(folder: &std::path::Path) -> usize {
    let entries = std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().path());
    entries
        .map(|p| if p.is_dir() { files_in(&p) } else { 1 })
        .sum()
}

async fn review_mail() {
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let field = |x: u32, more: Value| {
        let mut one =
            json!({"documentId":"1","pageNumber":"1","xPosition":x.to_string(),"yPosition":"300"});
        one.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        one
    };
    let named = |id: u32, order: u32, name: &str, more: Value| {
        let mut one = common::person(id, order);
        one["name"] = json!(name);
        one["email"] = json!(format!("{}@example.test", name.to_lowercase()));
        one.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        one
    };
    let base = |signers: Value| {
        json!({"status":"created","emailSubject":"Lease","emailBlurb":"All","notification":{"reminders":{"reminderEnabled":true,"reminderDelay":1}},
            "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
            "recipients":{"signers":signers,"carbonCopies":[named(4,3,"Cora",json!({}))]}})
    };
    let jo = json!({"emailNotification":{"emailSubject":"Private"},
        "tabs":{"signHereTabs":[field(100,json!({}))]}});
    let definition = base(json!([
        named(
            1,
            1,
            "Mina",
            json!({"clientUserId":"7","tabs":{"signHereTabs":[field(300,json!({}))]}})
        ),
        named(2, 1, "Jo", jo),
        named(3, 2, "Sam", json!({})),
    ]));
    let id = e.create_envelope(&token, &definition).await;
    let path = format!("envelopes/{id}/review");
    let ask = json!({"action":"send"});
    let look = async |id: signxline_core::EnvelopeId| {
        let now = console_snapshot(&app, &c, &s, id).await;
        let path = format!("envelopes/{id}/review");
        let answer = write(&app, &c, &s, "POST", &path, now["revision"].as_str(), &ask).await;
        serde_json::from_str::<Value>(&body(answer).await).unwrap()
    };
    // Not before the file is prepared.
    let early = look(id).await;
    assert_eq!(
        early["errors"],
        json!([{"target":"file","path":"1","message":"waiting"}])
    );
    assert!(early["token"].is_null());
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));

    let totals = async || {
        query_counts(
            &e,
            "SELECT (SELECT count(*) FROM email_outbox)+(SELECT count(*) FROM job),
            (SELECT count(*) FROM audit_event),(SELECT count(*) FROM console_access)",
        )
        .await
    };
    let before = totals().await;
    let snap = console_snapshot(&app, &c, &s, id).await;
    let files = || files_in(&e.blob_dir);
    let stored = files();
    let review = look(id).await;
    assert_eq!(review["errors"], json!([]));
    assert_eq!(review["warnings"], json!([]));
    assert!(
        review["deadlines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["kind"] == "reminder" && d["person"] == "Jo"),
        "{review}"
    );
    let turn = |id: &str, order: u32, method: &str, subject: &str, copy: bool| json!({"id":id,"order":order,"method":method,"subject":subject,"body":"All","completionCopy":copy});
    assert_eq!(
        review["delivery"],
        json!([
            turn("1", 1, "application", "Lease", false),
            turn("2", 1, "mail", "Private", true),
            turn("3", 2, "mail", "Lease", true),
            turn("4", 3, "copy", "Lease", true),
        ])
    );
    let mail: Vec<_> = review["mail"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            ["email", "kind", "when"]
                .map(|k| m[k].as_str().unwrap())
                .join(" ")
        })
        .collect();
    let sender = format!("{} completed end", e.sender_a.email);
    assert_eq!(
        mail,
        [
            "jo@example.test invitation now",
            "sam@example.test invitation later",
            &sender,
            "jo@example.test completed end",
            "sam@example.test completed end",
            "cora@example.test completed end",
        ]
    );
    // Nothing is written, and the same question has the same answer.
    assert_eq!(totals().await, before);
    assert_eq!(files(), stored);
    assert_eq!(console_snapshot(&app, &c, &s, id).await, snap);
    assert!(!review["token"].as_str().unwrap().is_empty());
    e.clock.advance(Duration::minutes(1));
    assert_eq!(look(id).await["token"], review["token"]);

    // It is about one state of the envelope, and only for the send.
    let current = snap["revision"].as_str();
    for (revision, input, status) in [
        (None, &ask, 428),
        (Some("0"), &ask, 412),
        (current, &json!({"action":"burn"}), 400),
        (current, &json!({"action":"send","more":1}), 400),
    ] {
        let answer = write(&app, &c, &s, "POST", &path, revision, input).await;
        assert_eq!(answer.status(), status);
    }
    let edits = json!({"edits":[{"op":"place","type":"text","ownerId":"3","documentId":"1","page":1,
        "box":{"x":110,"y":310,"width":100,"height":20}}]});
    let saved = write(
        &app,
        &c,
        &s,
        "PATCH",
        &format!("envelopes/{id}"),
        current,
        &edits,
    )
    .await;
    assert_eq!(saved.status(), 200);
    let moved = look(id).await;
    assert_ne!(moved["token"], review["token"]);
    assert_eq!(moved["warnings"].as_array().unwrap().len(), 2, "{moved}");

    // What the sender has to put right, all at once.
    let role = json!({"recipientId":"3","roleName":"Witness","routingOrder":"2"});
    let lost = json!({"signHereTabs":[{"anchorString":"Nowhere"}]});
    let long = json!({"textTabs":[field(100,json!({"width":"12","height":"8","value":"Far too long for this"}))],
        "fullNameTabs":[field(200,json!({}))]});
    for (tabs, expected) in [
        (lost, vec!["file failed", "person role", "text missing"]),
        (long, vec!["field clipped", "person role"]),
    ] {
        let broken = base(json!([named(1, 1, "Mina", json!({ "tabs": tabs })), role]));
        let broken = e.create_envelope(&token, &broken).await;
        e.run_jobs().await;
        let found = look(broken).await;
        assert!(found["token"].is_null());
        let problems = found["errors"].as_array().unwrap().iter();
        let mut kinds: Vec<_> = problems
            .map(|p| format!("{} {}", p["target"], p["message"]).replace('"', ""))
            .collect();
        kinds.sort();
        assert_eq!(kinds, expected, "{found}");
    }

    // On hold nobody is invited yet.
    let mut held = definition.clone();
    held["workflow"] = json!({"workflowSteps":[{"action":"pause_before","triggerOnItem":"routing_order","itemId":"1"}]});
    let held = e.create_envelope(&token, &held).await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let found = look(held).await;
    assert_eq!(found["errors"], json!([]));
    let mail = found["mail"].as_array().unwrap();
    assert!(mail.iter().all(|m| m["when"] != "now"), "{found}");
    assert_eq!(mail.iter().filter(|m| m["when"] == "later").count(), 2);
}

async fn one_send() {
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let admin = e.token_a(&e.admin_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let config = json!({"configurationType":"custom","name":"Orders",
        "urlToPublishTo":"https://hooks.example.test/in","allUsers":"true",
        "eventData":{"version":"restv2.1"},"allowEnvelopePublish":true,"events":["envelope-sent"]});
    let (status, _, _) = e
        .call(
            "Connect_PostConnectConfiguration",
            axum::http::Method::POST,
            &common::account_path(e.a.id, "/connect"),
            Some(&admin),
            Some(&config),
        )
        .await;
    assert!(status.is_success());
    let field = |x: u32| json!({"documentId":"1","pageNumber":"1","xPosition":x.to_string(),"yPosition":"300"});
    let mut jo = common::person(1, 1);
    // Only the finished positions overlap: the right signature moves left.
    jo["tabs"] = json!({"signHereTabs":[field(350), field(600)]});
    let definition = json!({"status":"created","emailSubject":"Lease",
        "notification":{"expirations":{"expireEnabled":true,"expireAfter":10,"expireWarn":2}},
        "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
        "recipients":{"signers":[jo, common::person(2, 2)]}});
    let draft = async |definition: &Value| {
        let id = e.create_envelope(&token, definition).await;
        assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
        id
    };
    let post = async |id: signxline_core::EnvelopeId, what: &str, revision: &str, input: &Value| {
        let path = format!("envelopes/{id}/{what}");
        write(&app, &c, &s, "POST", &path, Some(revision), input).await
    };
    let read =
        async |answer: Response| -> Value { serde_json::from_str(&body(answer).await).unwrap() };
    let code = async |answer: Response| {
        let status = answer.status().as_u16();
        let bytes = to_bytes(answer.into_body(), 1 << 20).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        (status, body["errorCode"].as_str().unwrap_or("").to_owned())
    };
    let proposal = json!({"action":"send"});
    // What confirms the envelope as it is now, with its revision.
    let ask = async |id: signxline_core::EnvelopeId| {
        let snap = console_snapshot(&app, &c, &s, id).await;
        let revision = snap["revision"].as_str().unwrap().to_owned();
        let review = read(post(id, "review", &revision, &proposal).await).await;
        assert_eq!(review["errors"], json!([]));
        let given =
            json!({"proposal":proposal,"token":review["token"],"acknowledged":review["warnings"]});
        (revision, given)
    };
    // Sends, invitations and events.
    let effects = async || {
        query_counts(
            &e,
            "SELECT (SELECT count(*) FROM audit_event WHERE action='send'),
            (SELECT count(*) FROM email_outbox WHERE kind='invitation'),
            (SELECT count(*) FROM connect_delivery)",
        )
        .await
    };
    let id = draft(&definition).await;
    // Losing the version without an edit repeats the same review or confirmation.
    let lose = |n| {
        e.faults
            .lose_updates
            .store(n, std::sync::atomic::Ordering::SeqCst)
    };
    lose(1);
    let (revision, given) = ask(id).await;
    for (what, input) in [("review", &proposal), ("actions/send", &given)] {
        lose(3);
        assert_eq!(post(id, what, &revision, input).await.status(), 503);
    }
    lose(1);
    assert_eq!(given["acknowledged"].as_array().unwrap().len(), 2);

    // Every warning has to be seen, and only what was reviewed goes out.
    let mut hasty = given.clone();
    hasty["acknowledged"] = json!([given["acknowledged"][0]]);
    let mut forged = given.clone();
    forged["token"] = json!("AAAA");
    let refused = |status: u16, code: &str| (status, code.to_owned());
    for (input, expected) in [
        (hasty, refused(400, "INVALID_REQUEST_PARAMETER")),
        (forged, refused(409, "REVIEW_CHANGED")),
    ] {
        let answer = post(id, "actions/send", &revision, &input).await;
        assert_eq!(code(answer).await, expected);
    }
    let answer = post(id, "actions/burn", &revision, &given).await;
    assert_eq!(answer.status(), 400);

    // The sender's own mail would now go to another address.
    let mut sender = e.sender_a.clone();
    sender.email = "moved@example.test".into();
    let rename = async |user: &signxline_store::User| {
        let mut tx = e.store.begin().await.unwrap();
        tx.upsert_user(user).await.unwrap();
        tx.commit().await.unwrap();
    };
    let old = {
        let mut tx = e.store.begin().await.unwrap();
        let user = tx.get_user(e.sender_a.id).await.unwrap().unwrap();
        tx.rollback().await.unwrap();
        user
    };
    sender.password_hash.clone_from(&old.password_hash);
    rename(&sender).await;
    let answer = post(id, "actions/send", &revision, &given).await;
    assert_eq!(code(answer).await, refused(409, "REVIEW_CHANGED"));
    rename(&old).await;

    // A field that moved since asks for a new review, whichever revision.
    let snap = console_snapshot(&app, &c, &s, id).await;
    let mut at = snap["fields"][0].clone();
    let mut edit = json!({"op":"place"});
    for key in ["id", "type", "ownerId", "documentId", "page", "box"] {
        edit[key] = at[key].take();
    }
    edit["box"]["y"] = json!(500);
    let path = format!("envelopes/{id}");
    let edits = json!({"edits":[edit]});
    let saved = write(&app, &c, &s, "PATCH", &path, Some(&revision), &edits).await;
    assert_eq!(saved.status(), 200);
    let answer = post(id, "actions/send", &revision, &given).await;
    assert_eq!(code(answer).await, refused(412, "REVISION_CHANGED"));
    let (revision, now) = ask(id).await;
    let answer = post(id, "actions/send", &revision, &given).await;
    assert_eq!(code(answer).await, refused(409, "REVIEW_CHANGED"));
    let given = now;
    assert_eq!(given["acknowledged"], json!([]));

    // A commit that fails leaves a draft, one whose reply is lost is found.
    let files = files_in(&e.blob_dir);
    e.faults.set_commit(common::CommitMode::Fail);
    let answer = post(id, "actions/send", &revision, &given).await;
    assert_eq!(answer.status(), 500);
    e.faults.set_commit(common::CommitMode::Pass);
    assert_eq!(effects().await, (0, 0, 0));
    let snap = console_snapshot(&app, &c, &s, id).await;
    assert_eq!(snap["status"], "created");
    assert_eq!(files_in(&e.blob_dir), files);
    e.faults.set_commit(common::CommitMode::Unclear);
    let sent = read(post(id, "actions/send", &revision, &given).await).await;
    e.faults.set_commit(common::CommitMode::Pass);
    assert_eq!(sent["snapshot"]["status"], "sent");
    let snap = &sent["snapshot"];
    assert!(
        snap["workflow"]["due"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["kind"] == "warning" && d["person"] == snap["people"][0]["name"])
    );
    assert_eq!(effects().await, (1, 1, 1));
    let again = read(post(id, "actions/send", &revision, &given).await).await;
    assert_eq!(again["ref"], sent["ref"]);
    let mut other = given.clone();
    other["acknowledged"] = json!(["overlap:x"]);
    let answer = post(id, "actions/send", &revision, &other).await;
    assert_eq!(answer.status(), 412);
    assert_eq!(effects().await, (1, 1, 1));
    let access = "SELECT count(*),count(DISTINCT request_id),count(envelope_id) FROM console_access WHERE kind='send' AND outcome='success'";
    assert_eq!(query_counts(&e, access).await, (1, 1, 1));

    // The same request twice at once is one send.
    let twin = draft(&definition).await;
    let (revision, given) = ask(twin).await;
    let (a, b) = tokio::join!(
        post(twin, "actions/send", &revision, &given),
        post(twin, "actions/send", &revision, &given)
    );
    assert_eq!((a.status().as_u16(), b.status().as_u16()), (200, 200));
    assert_eq!(effects().await, (2, 2, 2));

    // Nobody is invited and no deadline runs before both waits are over.
    let mut planned = definition.clone();
    planned["workflow"] = json!({"scheduledSending":{"rules":[{"resumeDate":"DATE"}]},
        "workflowStatus":"paused"});
    let date = |after: Duration| {
        let at = e.clock.now() + after;
        at.format(&time::format_description::well_known::Rfc3339)
            .unwrap()
    };
    planned["workflow"]["scheduledSending"]["rules"][0]["resumeDate"] =
        json!(date(Duration::hours(2)));
    let id = draft(&planned).await;
    let (revision, given) = ask(id).await;
    let sent = read(post(id, "actions/send", &revision, &given).await).await;
    let snap = &sent["snapshot"];
    assert_eq!(snap["status"], "sent");
    let kinds = |snap: &Value| -> Vec<Value> {
        let due = snap["workflow"]["due"].as_array().unwrap();
        due.iter().map(|d| d["kind"].clone()).collect()
    };
    assert_eq!(kinds(snap), ["send"]);
    assert_eq!(snap["workflow"]["waits"], json!(["schedule", "pause"]));
    assert_eq!(effects().await.1, 2);

    // A completion trial that went on in a job (#83) is one more wait.
    let mut tx = e.store.begin().await.unwrap();
    let mut p = tx.workflow(e.a.id, id).await.unwrap().unwrap();
    p.trial_since = Some(1);
    p.generation += 1;
    tx.put_workflow(&p).await.unwrap();
    tx.commit().await.unwrap();
    let snap = console_snapshot(&app, &c, &s, id).await;
    assert_eq!(
        snap["workflow"]["waits"],
        json!(["schedule", "pause", "trial"])
    );
    let mut tx = e.store.begin().await.unwrap();
    p.trial_since = None;
    p.generation += 1;
    tx.put_workflow(&p).await.unwrap();
    tx.commit().await.unwrap();

    // A date that passes during the review refuses the send.
    let waiting = id;
    let id = draft(&planned).await;
    let (revision, given) = ask(id).await;
    e.clock.advance(Duration::hours(3));
    let answer = post(id, "actions/send", &revision, &given).await;
    assert!(answer.status().is_client_error(), "{}", answer.status());
    let snap = console_snapshot(&app, &c, &s, id).await;
    assert_eq!(snap["status"], "created");
    assert_eq!(effects().await.1, 2);
    let review = read(post(id, "review", &revision, &proposal).await).await;
    let passed = json!([{"target":"envelope","path":"","message":"datePassed"}]);
    assert_eq!(review["errors"], passed);

    // First the date comes, then the sender ends the pause.
    let mut tx = e.store.begin().await.unwrap();
    let due = tx.scan_due(i64::MAX, None, 100).await.unwrap();
    tx.rollback().await.unwrap();
    for row in due.iter().filter(|d| d.key.kind == "dispatch") {
        Box::pin(signxline_api::timers::run_due(&e.api, row))
            .await
            .unwrap();
    }
    let snap = console_snapshot(&app, &c, &s, waiting).await;
    assert_eq!(snap["workflow"]["waits"], json!(["pause"]));
    assert!(!kinds(&snap).contains(&json!("expire")));
    assert_eq!(effects().await.1, 2);
    let resume = json!({"workflow":{"workflowStatus":"in_progress"}});
    let put = ("Envelopes_PutEnvelope", axum::http::Method::PUT);
    let token = e.token_a(&e.sender_a).await;
    let (status, answer) = e.on_envelope(put, waiting, "", &token, Some(&resume)).await;
    assert_eq!(status, 200, "{answer}");
    let snap = console_snapshot(&app, &c, &s, waiting).await;
    assert_eq!(snap["workflow"]["waits"], json!([]));
    assert!(kinds(&snap).contains(&json!("expire")));
    assert_eq!(effects().await.1, 3);
}

async fn correct_mail() {
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    for resend in [false, true] {
        let mut embedded = common::person(4, 1);
        embedded["clientUserId"] = json!("local");
        use signxline_api::write::{
            Change, Retry, SessionChange, SigningChange, Target, write_envelope,
        };
        use signxline_core::{
            envelope::{Action, apply},
            fields,
        };
        let mut signer = common::person(5, 1);
        signer["tabs"] = json!({"textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"50","yPosition":"50","width":"120","height":"30","tabLabel":"firm"}]});
        let definition = json!({
            "status":"sent","emailSubject":"Lease",
            "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
            "recipients":{"signers":[common::person(1,1),common::person(2,1),common::person(3,2),embedded,signer]}
        });
        let id = e.create_envelope(&token, &definition).await;
        let rows = e.read_recipients(id).await;
        let link = async |n: u32| {
            common::link(&e, rows.iter().find(|r| r.recipient_id == n).unwrap()).await
        };
        let (a, b) = (link(1).await, link(2).await);
        // The fifth person signs while the confirmation is between its first check and its write.
        let initial = console_snapshot(&app, &c, &s, id).await;
        let early = json!({"action":"correct","changes":[{"id":"5","name":"Other","email":"other@example.test","order":1}]});
        let ask = async |path: &str, data: &Value| {
            write(
                &app,
                &c,
                &s,
                "POST",
                &format!("envelopes/{id}/{path}"),
                initial["revision"].as_str(),
                data,
            )
            .await
        };
        let preview: Value =
            serde_json::from_str(&body(ask("review", &early).await).await).unwrap();
        assert!(preview["token"].is_string());
        let writer = common::signer_writer(&e, id, 5).await;
        let api = e.api.clone();
        e.faults.set_after_rollback(0, async move {
            let target = Target::new(&api, &writer, id, None);
            for action in [
                Action::Delivered { recipient_id: 5 },
                Action::Completed { recipient_id: 5 },
            ] {
                write_envelope(&target, Retry::Fresh, |fresh| {
                    let mut change =
                        Change::new(apply(&fresh.state(), &action, target.now).unwrap(), ());
                    if matches!(action, Action::Completed { .. }) {
                        change.signing = Some(SigningChange {
                            recipient: fresh
                                .recipients
                                .iter()
                                .find(|r| r.recipient_id == 5)
                                .unwrap()
                                .clone(),
                            values: Some(std::collections::BTreeMap::from([(
                                fresh.tabs[0].tab_id.0,
                                fields::Value::Text("Mine".into()),
                            )])),
                            session: SessionChange::End,
                        });
                    }
                    Ok(change)
                })
                .await
                .unwrap();
            }
        });
        assert_eq!(
            ask(
                "actions/correct",
                &json!({"proposal":early,"token":preview["token"],"acknowledged":[]})
            )
            .await
            .status(),
            412
        );
        let signed = e.read_recipients(id).await;
        let fifth = signed.iter().find(|r| r.recipient_id == 5).unwrap();
        assert_eq!(
            (fifth.status.as_str(), fifth.email.as_str()),
            ("completed", "person5@example.test")
        );
        let count = async || {
            query_counts(
                &e,
                "SELECT count(*), count(*), count(*) FROM email_outbox WHERE kind='invitation'",
            )
            .await
            .0
        };
        let before = count().await;
        let snap = console_snapshot(&app, &c, &s, id).await;
        let post = async |what: &str, input: &Value| {
            write(
                &app,
                &c,
                &s,
                "POST",
                &format!("envelopes/{id}/{what}"),
                snap["revision"].as_str(),
                input,
            )
            .await
        };
        let read = async |r: Response| -> Value { serde_json::from_str(&body(r).await).unwrap() };
        let proposal = json!({"action":"correct","changes":[
            {"id":"1","name":"A","email":"a@example.test","order":1},
            {"id":"3","name":"Person 3","email":"person3@example.test","order":1}
        ],"resend":resend});
        let review = read(post("review", &proposal).await).await;
        assert_eq!(review["errors"], json!([]), "{review}");
        let mut emails: Vec<_> = review["mail"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["when"] == "now")
            .map(|m| m["email"].as_str().unwrap())
            .collect();
        emails.sort();
        let mut expected = vec!["a@example.test", "person3@example.test"];
        if resend {
            expected.insert(1, "person2@example.test");
        }
        assert_eq!(emails, expected);
        // Another turn alone is a correction too.
        let turn = json!({"action":"correct","changes":[proposal["changes"][1]]});
        let review_turn = read(post("review", &turn).await).await;
        let now: Vec<_> = review_turn["mail"].as_array().unwrap().iter().collect();
        let now: Vec<_> = now.iter().filter(|m| m["when"] == "now").collect();
        assert_eq!(now.len(), 1, "{review_turn}");
        assert_eq!(now[0]["email"], "person3@example.test");
        let same = json!({"action":"correct","changes":[{"id":"3","name":"Person 3","email":"person3@example.test","order":2}]});
        assert!(
            read(post("review", &same).await)
                .await
                .get("token")
                .is_none()
        );
        for invalid in [
            json!({"action":"resend","resend":false}),
            json!({"action":"void","changes":[]}),
            json!({"action":"correct","changes":[]}),
            json!({"action":"send","reason":null}),
        ] {
            assert_eq!(post("review", &invalid).await.status(), 400);
        }
        let mut bad = proposal.clone();
        bad["changes"][1]["email"] = json!("bad");
        let problem = read(post("review", &bad).await).await;
        assert_eq!(problem["errors"][0]["target"], "person");
        assert_eq!(problem["errors"][0]["path"], "3");
        let blank = post("review", &json!({"action":"void","reason":"  "})).await;
        let refusal = read(blank).await;
        assert!(refusal["token"].is_null());
        assert!(!refusal["errors"].as_array().unwrap().is_empty());
        let queued = e.faults.mails().len();
        let given =
            json!({"proposal":proposal,"token":review["token"],"acknowledged":review["warnings"]});
        let refused = read(post("review", &early).await).await;
        assert_eq!(refused["errors"][0]["path"], "5");
        assert_eq!(count().await, before);
        for _ in 0..2 {
            let saved = read(post("actions/correct", &given).await).await;
            assert_eq!(saved["snapshot"]["revision"], "4");
            assert_eq!(count().await - before, expected.len() as i64);
        }
        let mut told: Vec<u32> = e.faults.mails()[queued..]
            .iter()
            .map(|m| {
                let mut rows = rows.iter();
                let to = |r: &&signxline_store::RecipientRow| {
                    m.to == signxline_store::MailTarget::Recipient(r.recipient_id_guid)
                };
                rows.find(to).unwrap().recipient_id
            })
            .collect();
        told.sort_unstable();
        assert_eq!(told, if resend { vec![1, 2, 3] } else { vec![1, 3] });
        let mut tx = e.store.begin().await.unwrap();
        let viewer = signxline_store::Viewer::new(e.sender_a.id, false);
        let tabs = tx
            .tabs(
                e.a.id,
                &viewer,
                id,
                signxline_store::EnvelopeKind::Envelope,
                &Default::default(),
            )
            .await
            .unwrap();
        assert_eq!(tabs[0].value, "Mine");
        // Correction wins the other race. Only A loses the old link.
        for (token, opens) in [(a, false), (b, true)] {
            let result = tx
                .open_signing_link(
                    random::hash(&token),
                    uuid::Uuid::new_v4(),
                    [9; 32],
                    common::t0(),
                )
                .await
                .unwrap();
            assert_eq!(
                matches!(result, signxline_store::LinkUse::Opened(..)),
                opens
            );
        }
        tx.rollback().await.unwrap();
        for proposal in [
            json!({"action":"resend"}),
            json!({"action":"void","reason":"Wrong file"}),
        ] {
            let snap = console_snapshot(&app, &c, &s, id).await;
            let call = async |what: &str, data: &Value| {
                read(
                    write(
                        &app,
                        &c,
                        &s,
                        "POST",
                        &format!("envelopes/{id}/{what}"),
                        snap["revision"].as_str(),
                        data,
                    )
                    .await,
                )
                .await
            };
            let review = call("review", &proposal).await;
            let mails = review["mail"].as_array().unwrap();
            assert!(!mails.is_empty());
            let void = proposal["action"] == "void";
            if void {
                assert!(mails.iter().all(|m| m["kind"] == "voided"));
            } else {
                assert_eq!(mails.len(), 3);
            }
            let given = json!({"proposal":proposal,"token":review["token"],"acknowledged":[]});
            let saved = call(
                if void {
                    "actions/void"
                } else {
                    "actions/resend"
                },
                &given,
            )
            .await;
            if void {
                assert_eq!(saved["snapshot"]["status"], "voided");
                assert!(
                    !saved["snapshot"]["rights"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("correct"))
                );
            }
        }
    }
}

async fn bin_race() {
    use signxline_core::envelope::{DELETED_BY_SENDER, EnvelopeStatus as E, RecipientStatus as R};
    use signxline_store::Purge;
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let read = async |r: Response| -> Value { serde_json::from_str(&body(r).await).unwrap() };
    let has =
        |snap: &Value, right: &str| snap["rights"].as_array().unwrap().contains(&json!(right));
    let mails = async || {
        query_counts(
            &e,
            "SELECT count(*), count(*), count(*) FROM email_outbox WHERE kind='voided'",
        )
        .await
        .0
    };
    for (status, person, purge_first) in [
        (E::Created, R::Created, false),
        (E::Created, R::Created, true),
        (E::Sent, R::Sent, false),
        (E::Delivered, R::Delivered, false),
        (E::Completed, R::Completed, false),
        (E::Declined, R::Declined, false),
        (E::Voided, R::Sent, false),
        (E::Delivered, R::Completed, false),
    ] {
        let draft = status == E::Created;
        let mut signers = vec![common::person(1, 1)];
        if status == E::Sent {
            signers.push(common::person(2, 1));
        }
        let id = e
            .create_envelope(
                &token,
                &json!({
                    "status":if draft {"created"} else {"sent"},"emailSubject":"Lease",
                    "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
                    "recipients":{"signers":signers}
                }),
            )
            .await;
        let mut row = e.read_envelope(id).await;
        if row.status != status {
            row.status = status;
            let mut recipient = e.read_recipients(id).await.remove(0);
            recipient.status = person;
            let mut tx = e.store.begin().await.unwrap();
            assert!(
                tx.update_envelope_if_version(e.a.id, &e.admin_viewer(), &row, row.version)
                    .await
                    .unwrap()
            );
            assert!(
                tx.update_recipient(
                    e.a.id,
                    &e.admin_viewer(),
                    id,
                    &recipient,
                    signxline_store::EnvelopeKind::Envelope
                )
                .await
                .unwrap()
            );
            tx.commit().await.unwrap();
        }
        let path = format!("envelopes/{id}");
        let post = async |snap: &Value, what: &str, data: &Value| {
            write(
                &app,
                &c,
                &s,
                "POST",
                &format!("{path}/{what}"),
                snap["revision"].as_str(),
                data,
            )
            .await
        };
        let snap = console_snapshot(&app, &c, &s, id).await;
        let pending = status.is_open() && person == R::Completed;
        assert_eq!(has(&snap, "move"), !pending, "{snap}");
        assert!(!has(&snap, "restore") && snap.get("purgeAt").is_none());
        for bad in [
            json!({"action":"move"}),
            json!({"action":"move","folder":"inbox"}),
            json!({"action":"restore","folder":"draft"}),
            json!({"action":"restore","folder":"recyclebin"}),
            json!({"action":"send","folder":"inbox"}),
        ] {
            let refused = post(&snap, "review", &bad).await;
            assert_eq!(refused.status(), 400);
            let bytes = to_bytes(refused.into_body(), 1 << 20).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap()["errorCode"],
                "INVALID_REQUEST_PARAMETER"
            );
        }
        let proposal = json!({"action":"move","folder":"recyclebin"});
        let before = mails().await;
        let review = read(post(&snap, "review", &proposal).await).await;
        if pending {
            assert_eq!(snap["completion"], "pending");
            assert!(review.get("token").is_none() && review["errors"][0].is_object());
            assert_eq!(e.read_envelope(id).await.deleted_at, None);
            continue;
        }
        let open = status.is_open();
        let expected = if open { signers.len() } else { 0 };
        let mail = review["mail"].as_array().unwrap();
        assert_eq!(mail.len(), expected, "{review}");
        for n in 1..=expected {
            assert!(
                mail.iter()
                    .any(|m| m["kind"] == "voided"
                        && m["email"] == format!("person{n}@example.test"))
            );
        }
        assert_eq!(mails().await, before);
        e.clock.advance(Duration::seconds(1));
        let given = json!({"proposal":proposal,"token":review["token"],"acknowledged":[]});
        let (first, twin) = tokio::join!(
            post(&snap, "actions/move", &given),
            post(&snap, "actions/move", &given)
        );
        let saved = read(first).await;
        let replay = read(twin).await;
        assert_eq!(saved["ref"], replay["ref"]);
        let bin = &saved["snapshot"];
        assert_eq!(replay["snapshot"], *bin);
        assert_eq!(mails().await, before + expected as i64);
        assert!(has(bin, "restore") && !has(bin, "move") && !has(bin, "save"));
        assert_eq!(bin["folder"], "recyclebin");
        assert_eq!(bin["status"], if open { "voided" } else { status.as_str() });
        let row = e.read_envelope(id).await;
        if open {
            assert_eq!(row.voided_reason.as_deref(), Some(DELETED_BY_SENDER));
        }
        let deleted = row.deleted_at.unwrap();
        let retention = signxline_api::jobs::draft_retention(&e.api.config);
        let due = deleted + retention;
        let purge = async || {
            let mut tx = e.store.begin().await.unwrap();
            let result = tx
                .purge_draft(e.a.id, id, deleted, retention, due)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            result
        };
        if draft {
            let format = &time::format_description::well_known::Rfc3339;
            assert_eq!(
                review["deadlines"],
                json!([{"kind":"purge","at":(due-Duration::seconds(1)).format(format).unwrap()}])
            );
            assert_eq!(bin["purgeAt"], due.format(format).unwrap());
            let listing = read(
                send(
                    &app,
                    "/console/api/envelopes?folder=recyclebin&offset=0",
                    &c,
                    None,
                    Some(&s),
                )
                .await,
            )
            .await;
            assert_eq!(listing["rows"][0]["purgeAt"], bin["purgeAt"]);
            let rev = bin["revision"].as_str();
            assert_eq!(
                write(
                    &app,
                    &c,
                    &s,
                    "PATCH",
                    &path,
                    rev,
                    &json!({"edits":[{"op":"setSubject","value":"After"}]})
                )
                .await
                .status(),
                400
            );
            assert_eq!(
                write(
                    &app,
                    &c,
                    &s,
                    "POST",
                    "uploads",
                    rev,
                    &json!({"envelope":id,"file":"%PDF-1.7"})
                )
                .await
                .status(),
                400
            );
            assert_eq!(post(bin, "preparation", &json!({})).await.status(), 400);
            assert_eq!(
                post(bin, "review", &json!({"action":"send"}))
                    .await
                    .status(),
                400
            );
        } else {
            assert!(bin.get("purgeAt").is_none());
        }
        let folder = if draft || open { "inbox" } else { "sentitems" };
        let proposal = json!({"action":"restore","folder":folder});
        let review = read(post(bin, "review", &proposal).await).await;
        assert_eq!(review["mail"], json!([]));
        let given = json!({"proposal":proposal,"token":review["token"],"acknowledged":[]});
        if purge_first {
            assert!(matches!(purge().await, Purge::Purged(_)));
            let answer = post(bin, "actions/restore", &given).await;
            let bytes = to_bytes(answer.into_body(), 1 << 20).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap()["errorCode"],
                "ENVELOPE_DOES_NOT_EXIST"
            );
            continue;
        }
        let saved = read(post(bin, "actions/restore", &given).await).await;
        let restored = &saved["snapshot"];
        assert_eq!(restored["folder"], if draft { "draft" } else { folder });
        assert_eq!(restored["status"], bin["status"]);
        assert_eq!(has(restored, "save"), draft);
        assert!(restored.get("purgeAt").is_none());
        if draft {
            assert!(matches!(purge().await, Purge::Gone));
        }
        assert_eq!(mails().await, before + expected as i64);
    }
    let access = "SELECT count(*) FILTER (WHERE kind='move'),
        count(*) FILTER (WHERE kind='restore'), count(DISTINCT request_id)
        FROM console_access WHERE kind IN ('move','restore') AND outcome='success'";
    assert_eq!(query_counts(&e, access).await, (7, 6, 13));
}

async fn denied_cells() {
    use signxline_api::VisitKind::{Correct, Edit, Sender};
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let login = (c.clone(), s.clone());
    let client = e.integration_key().await;
    let come =
        async |kind, id, settings: &Value| visit(&e, &app, client, kind, Some(id), settings).await;
    let tagger = |settings: &Value| {
        let mut settings = settings.clone();
        settings["startingScreen"] = json!("Tagger");
        settings
    };
    let pdf = common::pdf::letter_hello();
    let definition = json!({"status":"created","emailSubject":"Original",
 "documents":[common::inline_doc(1,&pdf),common::inline_doc(2,&pdf)],
 "recipients":{"signers":[common::person(1,1),common::person(2,2)]}});
    let id = e.create_envelope(&token, &definition).await;
    let path = format!("envelopes/{id}");
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let snapshot = async || console_snapshot(&app, &c, &s, id).await;
    let start = snapshot().await;
    let patch = async |(c, s): &(String, Value), snap: &Value, edits: Value| {
        write(
            &app,
            c,
            s,
            "PATCH",
            &path,
            snap["revision"].as_str(),
            &json!({"edits":edits}),
        )
        .await
    };
    let restricted = json!({"recipientSettings":{"showEditRecipients":"false"}});
    let mut place = json!({"op":"place","type":"text","documentId":"1","ownerId":"1","page":1,"box":{"x":10,"y":10,"width":120,"height":17}});
    let result = patch(
        &come(Sender, id, &tagger(&restricted)).await,
        &start,
        json!([place]),
    )
    .await;
    assert_eq!(result.status(), 200, "{}", body(result).await);
    let now = snapshot().await;
    let field = &now["fields"][0]["id"];
    place["id"] = field.clone();
    place["box"]["x"] = json!(20);
    let file: String = pdf.iter().copied().map(char::from).collect();
    let upload = json!({"file":file,"envelope":id});
    let stage = async |(c, s): &(String, Value)| {
        let revision = now["revision"].as_str();
        let r = write(&app, c, s, "POST", "uploads", revision, &upload).await;
        serde_json::from_str::<Value>(&body(r).await).unwrap()["handle"].clone()
    };
    let handle = stage(&come(Edit, id, &json!({})).await).await;
    let counts = async || {
        query_counts(&e,"SELECT count(*),(SELECT count(*) FROM console_receipt),(SELECT count(*) FROM blob) FROM console_upload").await
    };
    let mut before = counts().await;
    let mut owner = place.clone();
    owner["ownerId"] = json!("2");
    let mut doc = place.clone();
    doc["documentId"] = json!("2");
    for (step, settings, edits) in [
        ("Prepare", json!({}), json!([place])),
        (
            "Prepare",
            json!({}),
            json!([{"op":"removeFile","id":"1","deleteIds":[field]}]),
        ),
        (
            "Prepare",
            json!({}),
            json!([{"op":"removePerson","id":"1","deleteIds":[field],"assign":[]},{"op":"person","kind":"signer","order":1,"name":"New","email":"new@example.org"}]),
        ),
        ("Tagger", restricted.clone(), json!([owner])),
        ("Tagger", restricted.clone(), json!([doc])),
        (
            "Tagger",
            json!({"documentSettings":{"showEditDocuments":"false"}}),
            json!([doc]),
        ),
        (
            "Tagger",
            restricted.clone(),
            json!([{"op":"replaceFile","id":"1","handle":handle,"deleteIds":[field]}]),
        ),
        (
            "Tagger",
            restricted.clone(),
            json!([{"op":"setSubject","value":"Changed"},{"op":"delete","id":field}]),
        ),
    ] {
        let settings = if step == "Tagger" {
            tagger(&settings)
        } else {
            settings
        };
        let who = come(Sender, id, &settings).await;
        let mut edits = edits;
        if edits[0]["op"] == "replaceFile" {
            // What another visit has uploaded isn't there for this one.
            assert_eq!(patch(&who, &now, edits.clone()).await.status(), 404);
            edits[0]["handle"] = stage(&who).await;
            before = counts().await;
        }
        let result = patch(&who, &now, edits.clone()).await;
        assert_eq!(result.status(), 403, "{edits} {}", said_by(result).await);
        assert_eq!(snapshot().await["revision"], now["revision"]);
        assert_eq!(counts().await, before);
    }
    let who = come(Edit, id, &tagger(&restricted)).await;
    let result = patch(&who, &now, json!([place])).await;
    assert_eq!(result.status(), 200, "{}", body(result).await);

    // Actions: refused at the review and at the confirmation alike.
    let read = async |r: Response| -> Value { serde_json::from_str(&body(r).await).unwrap() };
    let at = async |(c, s): &(String, Value), id, what: &str, data: &Value| {
        let snap = console_snapshot(&app, c, s, id).await;
        let path = format!("envelopes/{id}/{what}");
        write(&app, c, s, "POST", &path, snap["revision"].as_str(), data).await
    };
    let get = async |(c, s): &(String, Value), path: String| {
        let path = format!("{}/{path}", base(s));
        send(&app, &path, c, None, Some(s)).await.status()
    };
    let other = e.create_envelope(&token, &definition).await;
    let sender = come(Sender, id, &json!({})).await;
    for path in [
        "envelopes".to_owned(),
        "folders".to_owned(),
        format!("envelopes/{other}"),
        format!("envelopes/{other}/pages?documentId=1&start=1"),
        format!("envelopes/{other}/image?documentId=1&page=1&width=600&revision=1"),
        format!("envelopes/{other}/history"),
        format!("envelopes/{other}/files/combined"),
        format!("envelopes/{id}/history"),
        format!("envelopes/{id}/files/combined"),
    ] {
        assert_eq!(get(&sender, path.clone()).await, 403, "{path}");
    }
    assert_eq!(get(&sender, format!("envelopes/{id}")).await, 200);
    let continues =
        json!({"startingScreen":"Tagger","showBackButton":"false","sendButtonAction":"redirect"});
    let kept = json!({"showDiscardAction":"false"});
    let bin = json!({"action":"move","folder":"recyclebin"});
    let sends = json!({"action":"send"});
    let third = e
        .create_envelope(
            &token,
            &json!({"status":"created","emailSubject":"Lease",
        "documents":[common::inline_doc(1,&pdf)],"recipients":{"signers":[common::person(1,1)]}}),
        )
        .await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    // The token of the login's own review doesn't help a visit.
    let made = read(at(&login, id, "review", &sends).await).await;
    let confirmed = |made: &Value, proposal: &Value| json!({"proposal":proposal,"token":made["token"],"acknowledged":made["warnings"]});
    let refused = async |kind, id, settings: &Value, proposal: &Value| {
        let who = come(kind, id, settings).await;
        let act = format!("actions/{}", proposal["action"].as_str().unwrap());
        for (what, data) in [("review", proposal), (&act, &confirmed(&made, proposal))] {
            let r = at(&who, id, what, data).await;
            assert_eq!(r.status(), 403, "{kind:?} {what} {proposal}");
        }
    };
    let before = snapshot().await["revision"].clone();
    refused(Sender, id, &continues, &sends).await;
    refused(Edit, id, &kept, &bin).await;
    assert_eq!(snapshot().await["revision"], before);
    let act = async |kind, id, proposal: &Value| {
        let who = come(kind, id, &json!({})).await;
        let made = read(at(&who, id, "review", proposal).await).await;
        assert!(made["token"].is_string(), "{made}");
        let what = format!("actions/{}", proposal["action"].as_str().unwrap());
        let r = at(&who, id, &what, &confirmed(&made, proposal)).await;
        assert_eq!(r.status(), 200, "{kind:?} {proposal} {}", body(r).await);
    };
    act(Sender, other, &bin).await;
    let folder = e.read_envelope(other).await.folder;
    assert_eq!(folder, signxline_core::envelope::Folder::RecycleBin);
    act(Edit, third, &sends).await;
    assert_eq!(e.read_envelope(third).await.status.as_str(), "sent");
    for proposal in [
        json!({"action":"void","reason":"No"}),
        json!({"action":"resend"}),
        bin,
        sends,
    ] {
        refused(Correct, third, &json!({}), &proposal).await;
    }
    // A sender's visit from before outlives the sending, but not its rights.
    let fix = json!({"action":"correct","resend":true,"changes":[{"id":"1","name":"New","email":"new@example.test","order":1}]});
    act(Correct, third, &fix).await;
    assert_eq!(e.read_recipients(third).await[0].email, "new@example.test");
    let log = "SELECT count(*), count(client_id), count(CASE WHEN visit_kind IN ('sender','edit','correct') THEN 1 END)
        FROM console_access WHERE client_id IS NOT NULL OR visit_kind <> 'normal'";
    let (all, clients, kinds) = query_counts(&e, log).await;
    assert!(all > 20 && all == clients && all == kinds);
}

/// An application that opens the console.
async fn ticket(
    e: &common::Env,
    client: signxline_core::IntegrationKeyId,
    kind: signxline_api::VisitKind,
    target: Option<signxline_core::EnvelopeId>,
    settings: &Value,
) -> Result<String, signxline_api::ApiError> {
    ticket_by(e, e.sender_a.id, client, kind, target, settings).await
}

async fn ticket_by(
    e: &common::Env,
    issuer: signxline_core::UserId,
    client: signxline_core::IntegrationKeyId,
    kind: signxline_api::VisitKind,
    target: Option<signxline_core::EnvelopeId>,
    settings: &Value,
) -> Result<String, signxline_api::ApiError> {
    let input = signxline_api::TicketInput {
        client,
        account: e.a.id,
        kind,
        target,
        settings,
        return_url: Some("https://app.example/finish"),
    };
    let url = signxline_api::issue_visit(&e.api, issuer, input).await?;
    let path = url.strip_prefix("https://auth.example").unwrap().to_owned();
    assert!(path.starts_with("/console/open/") && path.len() > 50);
    Ok(path)
}

/// The visit's cookie and session.
async fn visit(
    e: &common::Env,
    app: &Router,
    client: signxline_core::IntegrationKeyId,
    kind: signxline_api::VisitKind,
    target: Option<signxline_core::EnvelopeId>,
    settings: &Value,
) -> (String, Value) {
    let path = ticket(e, client, kind, target, settings).await.unwrap();
    enter(app, &path).await
}

async fn enter(app: &Router, path: &str) -> (String, Value) {
    let r = send(app, path, "", None, None).await;
    assert_eq!(r.status(), 303, "{}", body(r).await);
    let to = r.headers()["location"].to_str().unwrap().to_owned();
    let set = r.headers()["set-cookie"].to_str().unwrap();
    assert!(
        set.contains(&format!("; Path={to}; ")) && set.contains("; Secure; HttpOnly; SameSite=Lax")
    );
    let c = set.split(';').next().unwrap().to_owned();
    let r = send(app, &format!("{to}api/session"), &c, None, None).await;
    let mut s: Value = serde_json::from_str(&body(r).await).unwrap();
    assert_eq!(s["accounts"].as_array().unwrap().len(), 1, "{s}");
    s["base"] = json!(format!("{to}api"));
    (c, s)
}

/// What confirms sending the envelope as it is now, with its revision.
async fn reviewed(
    app: &Router,
    c: &str,
    s: &Value,
    id: signxline_core::EnvelopeId,
    proposal: &Value,
) -> (String, Value) {
    let snap = console_snapshot(app, c, s, id).await;
    let revision = snap["revision"].as_str().unwrap().to_owned();
    let path = format!("envelopes/{id}/review");
    let answer = write(app, c, s, "POST", &path, Some(&revision), proposal).await;
    let review: Value = serde_json::from_str(&body(answer).await).unwrap();
    assert_eq!(review["errors"], json!([]));
    let given =
        json!({"proposal":proposal,"token":review["token"],"acknowledged":review["warnings"]});
    (revision, given)
}

/// Only an envelope's page can be framed, and only by the sites that the
/// operator lists. Where the visit leads back to says nothing about that.
async fn frame_policy() {
    framing(true).await;
}

async fn frame_default() {
    framing(false).await;
}

async fn framing(listed: bool) {
    use signxline_api::VisitKind::{Console, Correct, Edit, Sender};
    const APP: &str = "https://app.example";
    let e = common::env_pdf_with(|state| {
        if listed {
            state.console_frames = vec![APP.into(), "https://other.example:8443".into()];
        }
    })
    .await;
    let app = routes(&e);
    let client = e.integration_key().await;
    let token = e.token_a(&e.sender_a).await;
    let mut definition = json!({"status":"created","emailSubject":"Lease",
            "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
            "recipients":{"signers":[common::person(1,1)]}});
    let draft = e.create_envelope(&token, &definition).await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    definition["status"] = json!("sent");
    let sent = e.create_envelope(&token, &definition).await;
    let policy = |r: &Response| {
        let all = r.headers().get_all("content-security-policy");
        let all: Vec<_> = all.iter().map(|v| v.to_str().unwrap()).collect();
        assert_eq!(all.len(), 1);
        assert!(all[0].starts_with("default-src 'none'; "), "{}", all[0]);
        let (_, frames) = all[0].split_once("frame-ancestors ").unwrap();
        frames.to_owned()
    };
    let sites = if listed {
        "https://app.example https://other.example:8443"
    } else {
        "'none'"
    };
    for (kind, target, start) in [
        (Sender, Some(draft), "Prepare"),
        (Edit, Some(draft), "Prepare"),
        (Correct, Some(sent), "Prepare"),
        (Console, None, "list"),
        (Console, Some(draft), "draft"),
        (Console, Some(sent), "documents"),
    ] {
        let path = ticket(&e, client, kind, target, &json!({})).await.unwrap();
        let r = send(&app, &path, "", None, None).await;
        assert_eq!(r.status(), 303);
        let framed = listed && kind != Console;
        let set = r.headers()["set-cookie"].to_str().unwrap().to_owned();
        assert!(set.contains("; Secure; HttpOnly; "), "{set}");
        assert_eq!(set.ends_with("SameSite=None; Partitioned"), framed, "{set}");
        assert_eq!(set.ends_with("SameSite=Lax"), !framed, "{set}");
        let to = r.headers()["location"].to_str().unwrap().to_owned();
        // The page is the same for everybody, with or without a cookie.
        let expected = if framed { sites } else { "'none'" };
        let shell = send(&app, &to, "", None, None).await;
        assert_eq!(policy(&shell), expected, "{kind:?}");
        if !shell_available(&shell) {
            return;
        }
        assert_eq!(
            body(shell).await,
            body(send(&app, "/console/", "", None, None).await).await
        );
        let c = set.split(';').next().unwrap();
        let r = send(&app, &format!("{to}api/session"), c, None, None).await;
        assert_eq!(policy(&r), "'none'");
        let s: Value = serde_json::from_str(&body(r).await).unwrap();
        let visit = &s["visit"];
        assert_eq!(visit["start"], start);
        assert_eq!(visit["targetId"], json!(target), "{visit}");
        assert_eq!(visit["issuer"], json!(e.sender_a.name));
        assert_eq!(visit["accountId"], json!(e.a.id));
        assert_eq!(visit["accountName"], json!(e.a.name));
        assert_eq!(visit["idleAt"], s["expiresAt"]);
        assert_eq!(visit["canReturn"], true);
        assert!(!visit["application"].as_str().unwrap().is_empty());
        let (steps, exits) = match kind {
            Console => (json!([]), json!(["save", "cancel"])),
            Correct => (json!(["forward"]), json!(["cancel"])),
            Sender | Edit => (json!(["forward"]), json!(["save", "cancel"])),
        };
        assert_eq!(
            (&visit["steps"], &visit["exits"]),
            (&steps, &exits),
            "{kind:?}"
        );
    }
    // One that never was looks like one that is over.
    let unknown = format!("/console/visit/{}/", uuid::Uuid::new_v4());
    assert_eq!(policy(&send(&app, &unknown, "", None, None).await), sites);
    // The login and the list by itself are never framed.
    for path in ["/console/", "/console/login", "/console/api/session"] {
        let r = send(&app, path, "", None, None).await;
        assert!(policy(&r).contains("'none'"), "{path}");
    }
}

/// However a visit ends, it ends once and leads back for five minutes.
async fn first_exit() {
    use signxline_api::VisitKind::{Console, Correct, Edit, Sender};
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let client = e.integration_key().await;
    let definition = json!({"status":"created","emailSubject":"Lease",
        "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
        "recipients":{"signers":[common::person(1,1)]}});
    let draft = async || {
        let id = e.create_envelope(&token, &definition).await;
        assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
        id
    };
    let read = async |r: Response| -> Value { serde_json::from_str(&body(r).await).unwrap() };
    let back = async |c: &str, s: &Value| {
        read(send(&app, &format!("{}/exit", base(s)), c, None, None).await).await
    };
    let open = async |c: &str, s: &Value| {
        let path = format!("{}/session", base(s));
        send(&app, &path, c, None, None).await.status() == 200
    };
    let finish = async |c: &str, s: &Value, outcome: &str| {
        write(
            &app,
            c,
            s,
            "POST",
            "finish",
            None,
            &json!({"outcome":outcome}),
        )
        .await
    };
    let step = async |c: &str, s: &Value, direction: &str| {
        write(
            &app,
            c,
            s,
            "POST",
            "step",
            None,
            &json!({"direction":direction}),
        )
        .await
    };
    let to = |event: &str| json!({"redirect":format!("https://app.example/finish?event={event}")});
    let with = |event: &str, id: signxline_core::EnvelopeId| json!({"redirect":format!("https://app.example/finish?event={event}&envelopeId={id}")});

    // Two tabs: one cancels while the other sends.
    let id = draft().await;
    let (c, s) = visit(&e, &app, client, Sender, Some(id), &json!({})).await;
    assert_eq!(back(&c, &s).await, json!({}));
    let (revision, given) = reviewed(&app, &c, &s, id, &json!({"action":"send"})).await;
    let action = format!("envelopes/{id}/actions/send");
    let (sent, left) = tokio::join!(
        write(&app, &c, &s, "POST", &action, Some(&revision), &given),
        finish(&c, &s, "cancel")
    );
    let status = e.read_envelope(id).await.status;
    let first = if sent.status() == 200 {
        assert_eq!(left.status(), 401);
        assert_eq!(read(sent).await, json!({"exit":with("send", id)}));
        assert_eq!(status, signxline_core::envelope::EnvelopeStatus::Sent);
        with("send", id)
    } else {
        assert_eq!(
            (sent.status(), left.status().as_u16()),
            (axum::http::StatusCode::UNAUTHORIZED, 200)
        );
        assert_eq!(read(left).await, to("cancel"));
        assert_eq!(status, signxline_core::envelope::EnvelopeStatus::Created);
        to("cancel")
    };
    // Nothing else is left of it, for its holder and for five minutes.
    let receipt = format!("receipts/{}", "0".repeat(64));
    for path in [format!("envelopes/{id}"), receipt] {
        let r = send(&app, &format!("{}/{path}", base(&s)), &c, None, Some(&s)).await;
        assert_eq!(r.status(), 401);
    }
    assert_eq!(back(&c, &s).await, first);
    assert_eq!(back("__Secure-signxline_visit=wrong", &s).await, json!({}));
    assert_eq!(back("", &s).await, json!({}));
    e.clock.advance(Duration::seconds(299));
    assert_eq!(back(&c, &s).await, first);
    e.clock.advance(Duration::seconds(1));
    assert_eq!(back(&c, &s).await, json!({}));

    // Every other way to end it.
    let id = draft().await;
    let mut sent = definition.clone();
    sent["status"] = json!("sent");
    let sent = e.create_envelope(&token, &sent).await;
    let come =
        async |kind, settings: Value| visit(&e, &app, client, kind, Some(id), &settings).await;
    let (c, s) = come(Edit, json!({"showBackButton":"false"})).await;
    assert_eq!(finish(&c, &s, "cancel").await.status(), 403);
    assert_eq!(read(finish(&c, &s, "save").await).await, with("save", id));
    let (c, s) = come(Edit, json!({})).await;
    assert_eq!(read(finish(&c, &s, "error").await).await, to("error"));
    let (c, s) = come(Console, json!({})).await;
    assert_eq!(step(&c, &s, "forward").await.status(), 403);
    assert_eq!(step(&c, &s, "activity").await.status(), 200);
    let plain = json!({"redirect":"https://app.example/finish"});
    assert_eq!(read(finish(&c, &s, "save").await).await, plain);

    // The steps, and who may go back.
    let (c, s) = come(Sender, json!({})).await;
    for (direction, expected) in [
        ("back", "Prepare"),
        ("forward", "Tagger"),
        ("forward", "Tagger"),
        ("activity", "Tagger"),
        ("back", "Prepare"),
    ] {
        assert_eq!(read(step(&c, &s, direction).await).await["step"], expected);
    }
    let answer = step(&c, &s, "sideways").await;
    assert!(answer.status().is_client_error());
    for settings in [
        json!({"showBackButton":"false"}),
        json!({"backButtonAction":"redirect"}),
        // Nothing comes before the first step. It can be cancelled.
        json!({"startingScreen":"Tagger"}),
    ] {
        let (c, s) = come(Sender, settings).await;
        assert_eq!(read(step(&c, &s, "forward").await).await["step"], "Tagger");
        assert_eq!(step(&c, &s, "back").await.status(), 403);
    }

    // Time runs out: 30 minutes without a change, or two hours. The five
    // minutes count from then, whenever somebody asks.
    let (c, s) = come(Sender, json!({})).await;
    e.clock.advance(Duration::minutes(29));
    assert_eq!(step(&c, &s, "activity").await.status(), 200);
    e.clock.advance(Duration::minutes(29));
    assert!(open(&c, &s).await);
    assert_eq!(back(&c, &s).await, json!({}));
    e.clock.advance(Duration::minutes(1));
    assert!(!open(&c, &s).await);
    e.clock.advance(Duration::seconds(299));
    assert_eq!(back(&c, &s).await, to("sessionEnd"));
    e.clock.advance(Duration::seconds(1));
    assert_eq!(back(&c, &s).await, json!({}));
    let (c, s) = come(Sender, json!({})).await;
    for _ in 0..4 {
        e.clock.advance(Duration::minutes(29));
        assert_eq!(step(&c, &s, "activity").await.status(), 200);
    }
    e.clock.advance(Duration::minutes(4));
    // Asking for the way back is enough.
    assert_eq!(back(&c, &s).await, to("sessionEnd"));
    let (c, s) = come(Sender, json!({})).await;
    e.clock.advance(Duration::minutes(35));
    assert_eq!(back(&c, &s).await, json!({}));
    let log = "SELECT count(*), count(actor_id), count(client_id) FROM console_access
        WHERE kind='sessionEnd' AND outcome='success' AND visit_kind='sender'";
    assert_eq!(query_counts(&e, log).await, (3, 3, 3));

    // A visit that is refused leads nowhere.
    let (c, s) = come(Sender, json!({})).await;
    let user = e.sender_a.id;
    let set = |status| format!("UPDATE app_user SET status='{status}' WHERE id='{user}'").leak();
    execute(&e, set("closed")).await;
    assert_eq!(back(&c, &s).await, json!({}));
    execute(&e, set("active")).await;
    assert_eq!(back(&c, &s).await, json!({}));

    // A correction is applied or cancelled, a draft can be thrown away.
    for resend in [false, true] {
        let (c, s) = visit(&e, &app, client, Correct, Some(sent), &json!({})).await;
        assert_eq!(finish(&c, &s, "save").await.status(), 403);
        let snap = console_snapshot(&app, &c, &s, sent).await;
        let person = &snap["people"][0];
        let name = format!("Someone {resend}");
        let change =
            json!({"id":person["id"],"name":name,"email":person["email"],"order":person["order"]});
        let proposal = json!({"action":"correct","changes":[change],"resend":resend});
        let (revision, given) = reviewed(&app, &c, &s, sent, &proposal).await;
        let path = format!("envelopes/{sent}/actions/correct");
        let answer = write(&app, &c, &s, "POST", &path, Some(&revision), &given).await;
        let event = if resend { "send" } else { "save" };
        assert_eq!(read(answer).await, json!({"exit":with(event, sent)}));
        assert!(!open(&c, &s).await);
    }
    let (c, s) = come(Sender, json!({})).await;
    let proposal = json!({"action":"move","folder":"recyclebin"});
    let (revision, given) = reviewed(&app, &c, &s, id, &proposal).await;
    let path = format!("envelopes/{id}/actions/move");
    e.faults.set_commit(common::CommitMode::Fail);
    let answer = write(&app, &c, &s, "POST", &path, Some(&revision), &given).await;
    assert_eq!(answer.status(), 500);
    e.faults.set_commit(common::CommitMode::Pass);
    assert!(open(&c, &s).await);
    // The answer is lost after the commit: the way back is still there.
    e.faults.set_commit(common::CommitMode::Unclear);
    let answer = write(&app, &c, &s, "POST", &path, Some(&revision), &given).await;
    e.faults.set_commit(common::CommitMode::Pass);
    assert_ne!(answer.status(), 200);
    assert_eq!(back(&c, &s).await, to("cancel"));
}

/// The four operations that open the console for an application.
async fn view_contract() {
    use axum::http::Method;
    use common::{REST_HOST, account_path};
    let e = common::env_pdf().await;
    e.set_settings(&json!({"inSessionEnabled":false,"allowBulkSend":false}))
        .await;
    let app = routes(&e);
    let client = e.integration_key().await;
    let token = e
        .token_for(&e.sender_a, e.a.id, &["signature"], client)
        .await;
    let definition = json!({"status":"created","emailSubject":"Lease",
        "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
        "recipients":{"signers":[common::person(1,1)]}});
    let draft = e.create_envelope(&token, &definition).await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let mut sent = definition.clone();
    sent["status"] = json!("sent");
    let sent = e.create_envelope(&token, &sent).await;
    let of = |id: signxline_core::EnvelopeId, kind: &str| format!("/envelopes/{id}/views/{kind}");
    let good = json!({"returnUrl":"https://app.example/finish","viewAccess":"envelope",
        "settings":{"startingScreen":"Tagger"}});
    // As text, for names that JSON objects here can't have twice.
    let post = async |token: &str, op: &str, path: &str, text: Option<&str>| {
        let body = text.map(|t| ("application/json".to_owned(), t.as_bytes().to_vec()));
        let path = account_path(e.a.id, path);
        let answer = e
            .call_bytes(op, Method::POST, &path, Some(token), body)
            .await;
        (answer.0.as_u16(), answer.1, answer.2)
    };
    const SENDER: &str = "Views_PostEnvelopeSenderView";
    const EDIT: &str = "Views_PostEnvelopeEditView";
    const CORRECT: &str = "Views_PostEnvelopeCorrectView";
    const CONSOLE: &str = "Views_PostAccountConsoleView";
    let good_text = good.to_string();
    let to_draft = json!({"envelopeId":draft,"returnUrl":"https://app.example/finish"}).to_string();
    let mixed = r#"{"RETURNURL":"https://app.example/finish","ViewAccess":"envelope","madeUp":1,
        "Settings":{"STARTINGscreen":"Tagger","recipientsettings":{"ShowEditRecipients":"false"}}}"#;
    // Where it opens and what for: the kind of visit, and whether it lists.
    for (op, path, text, step, lists) in [
        (
            SENDER,
            of(draft, "sender"),
            Some(good_text.as_str()),
            "Tagger",
            false,
        ),
        (SENDER, of(draft, "sender"), Some(mixed), "Tagger", false),
        (
            EDIT,
            of(draft, "edit"),
            Some(good_text.as_str()),
            "Tagger",
            false,
        ),
        (
            CORRECT,
            of(sent, "correct"),
            Some(good_text.as_str()),
            "Tagger",
            false,
        ),
        (CONSOLE, "/views/console".into(), None, "Prepare", true),
        (
            CONSOLE,
            "/views/console".into(),
            Some("{}"),
            "Prepare",
            true,
        ),
        (
            CONSOLE,
            "/views/console".into(),
            Some(to_draft.as_str()),
            "Prepare",
            true,
        ),
    ] {
        let (status, headers, answer) = post(&token, op, &path, text).await;
        assert_eq!(status, 201, "{op}: {answer}");
        assert_eq!(headers["content-type"], "application/json");
        assert_eq!(headers["cache-control"], "no-store");
        assert_eq!(answer.as_object().unwrap().len(), 1);
        let url = answer["url"].as_str().unwrap();
        let path = url.strip_prefix("https://auth.example").unwrap();
        assert!(path.starts_with("/console/open/"));
        let r = send(&app, path, "", None, None).await;
        assert_eq!(r.status(), 303);
        let to = r.headers()["location"].to_str().unwrap().to_owned();
        let set = r.headers()["set-cookie"].to_str().unwrap();
        let c = set.split(';').next().unwrap().to_owned();
        let r = send(&app, &format!("{to}api/session"), &c, None, None).await;
        let s: Value = serde_json::from_str(&body(r).await).unwrap();
        assert_eq!(s["step"], step, "{op}");
        let rights = s["rights"].as_array().unwrap();
        assert_eq!(rights.contains(&json!("list")), lists, "{op}");
    }

    let with = |change: Value| {
        let mut one = good.clone();
        for (key, value) in change.as_object().unwrap() {
            one[key] = value.clone();
        }
        one.to_string()
    };
    let wrapped = json!({"envelopeViewRequest":good}).to_string();
    let unknown = signxline_core::EnvelopeId::new();
    let (parameter, malformed) = ("INVALID_REQUEST_PARAMETER", "INVALID_REQUEST_BODY");
    for (op, path, text, status, code) in [
        (
            SENDER,
            of(sent, "sender"),
            good_text.clone(),
            400,
            "ENVELOPE_INVALID_STATUS",
        ),
        (
            EDIT,
            of(sent, "edit"),
            good_text.clone(),
            400,
            "ENVELOPE_INVALID_STATUS",
        ),
        (
            CORRECT,
            of(draft, "correct"),
            good_text.clone(),
            400,
            "ENVELOPE_INVALID_STATUS",
        ),
        (
            SENDER,
            of(unknown, "sender"),
            good_text.clone(),
            400,
            "ENVELOPE_DOES_NOT_EXIST",
        ),
        // The old request, and one wrapped as an SDK holds it.
        (
            CORRECT,
            of(sent, "correct"),
            r#"{"returnUrl":"https://app.example/","suppressNavigation":"true"}"#.into(),
            400,
            parameter,
        ),
        (SENDER, of(draft, "sender"), wrapped, 400, parameter),
        (
            SENDER,
            of(draft, "sender"),
            with(json!({"viewAccess":"account"})),
            400,
            parameter,
        ),
        (
            SENDER,
            of(draft, "sender"),
            with(json!({"returnUrl":null})),
            400,
            parameter,
        ),
        (
            SENDER,
            of(draft, "sender"),
            with(json!({"returnUrl":"http://app.example/"})),
            400,
            parameter,
        ),
        (
            SENDER,
            of(draft, "sender"),
            with(json!({"settings":{"startingScreen":"x"}})),
            400,
            parameter,
        ),
        (
            SENDER,
            of(draft, "sender"),
            with(json!({"returnUrl":7})),
            400,
            malformed,
        ),
        (
            SENDER,
            of(draft, "sender"),
            with(json!({"settings":[]})),
            400,
            malformed,
        ),
        (SENDER, of(draft, "sender"), "{".into(), 400, malformed),
        (
            SENDER,
            of(draft, "sender"),
            r#"{"viewAccess":"envelope","VIEWACCESS":"account"}"#.into(),
            400,
            malformed,
        ),
        (
            SENDER,
            of(draft, "sender"),
            with(json!({"settings":{"lockToken":"a"}})),
            400,
            "NOT_IMPLEMENTED_IN_THIS_RELEASE",
        ),
        (
            CONSOLE,
            "/views/console".into(),
            json!({"envelopeId":unknown}).to_string(),
            400,
            "ENVELOPE_DOES_NOT_EXIST",
        ),
        (
            CONSOLE,
            "/views/console".into(),
            r#"{"envelopeId":"x"}"#.into(),
            400,
            "ENVELOPE_DOES_NOT_EXIST",
        ),
        (
            CONSOLE,
            "/views/console".into(),
            r#"{"returnUrl":"ftp://a.example/"}"#.into(),
            400,
            parameter,
        ),
    ] {
        let (got, _, answer) = post(&token, op, &path, Some(&text)).await;
        assert_eq!(
            (got, answer["errorCode"].as_str()),
            (status, Some(code)),
            "{op} {text}"
        );
    }
    // Another host has no such operation, and nobody is let in without a token.
    let path = account_path(e.a.id, "/views/console");
    let (status, _, _) = e
        .send(
            OAUTH_HOST,
            Method::POST,
            &path,
            Some(&token),
            Some(&json!({})),
        )
        .await;
    assert_eq!(status, 404);
    let (status, _, _) = e.send(REST_HOST, Method::POST, &path, None, None).await;
    assert_eq!(status, 401);
    // A key that is disabled issues nothing, though its token still reads.
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.set_integration_key_disabled(client, true).await.unwrap());
    tx.commit().await.unwrap();
    let (status, _, answer) = post(&token, CONSOLE, "/views/console", Some("{}")).await;
    assert_eq!(
        (status, answer["errorCode"].as_str()),
        (401, Some("USER_AUTHENTICATION_FAILED"))
    );
}

/// Another tab extends the visit while a confirmed send is on its way: before
/// each of its transactions in turn.
async fn moving_limit() {
    use signxline_core::envelope::EnvelopeStatus;
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let client = e.integration_key().await;
    let definition = json!({"status":"created","emailSubject":"Lease",
        "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
        "recipients":{"signers":[common::person(1,1)]}});
    let mut drafts = Vec::new();
    for _ in 0..12 {
        drafts.push(e.create_envelope(&token, &definition).await);
    }
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let pause = || e.faults.pause_at.lock().unwrap().push("begin");
    let mut last = 0;
    for (stop, id) in (1..).zip(drafts) {
        let kind = signxline_api::VisitKind::Sender;
        let (c, s) = visit(&e, &app, client, kind, Some(id), &json!({})).await;
        let (revision, given) = reviewed(&app, &c, &s, id, &json!({"action":"send"})).await;
        e.clock.advance(Duration::minutes(29));
        let path = format!("envelopes/{id}/actions/send");
        let sending = write(&app, &c, &s, "POST", &path, Some(&revision), &given);
        let mut sending = std::pin::pin!(sending);
        let (mut seen, mut sent) = (0, false);
        pause();
        let answer = loop {
            tokio::select! {
                answer = &mut sending => break answer,
                () = e.faults.reached.notified() => {
                    seen += 1;
                    if seen == stop {
                        let stay = json!({"direction":"activity"});
                        let stayed = write(&app, &c, &s, "POST", "step", None, &stay).await;
                        // After the write the visit is over.
                        sent = e.read_envelope(id).await.status == EnvelopeStatus::Sent;
                        assert_eq!(stayed.status(), if sent { 401 } else { 200 });
                        e.clock.advance(Duration::minutes(2));
                    } else {
                        pause();
                    }
                    e.faults.release.notify_one();
                }
            }
        };
        e.faults.pause_at.lock().unwrap().clear();
        assert_eq!(answer.status(), 200, "{stop}: {}", said_by(answer).await);
        if sent {
            break;
        }
        last = stop;
    }
    // Two pauses at the beginning of each. The write is at least the second.
    assert!((3..12).contains(&last), "{last}");
}

/// The text of any answer.
async fn said_by(r: Response) -> String {
    let bytes = to_bytes(r.into_body(), 1 << 20).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn one_open() {
    use signxline_api::VisitKind::{Console, Correct, Sender};
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let client = e.integration_key().await;
    let definition = json!({"status":"created","emailSubject":"Lease",
        "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
        "recipients":{"signers":[common::person(1,1)]}});
    let id = e.create_envelope(&token, &definition).await;
    let issue = async |kind, target| ticket(&e, client, kind, target, &json!({})).await;
    let open = async |path: &str| send(&app, path, "", None, None).await;

    // Two at once: one gets in. The other learns no more than with a ticket
    // that never was.
    let path = issue(Sender, Some(id)).await.unwrap();
    let head = Request::head(&path).header("host", OAUTH_HOST);
    let head = app.clone().oneshot(head.body(Body::empty()).unwrap()).await;
    assert_eq!(head.unwrap().status(), 405);
    let (a, b) = tokio::join!(open(&path), open(&path));
    let (won, late) = if a.status() == 303 { (a, b) } else { (b, a) };
    assert_eq!((won.status().as_u16(), late.status().as_u16()), (303, 410));
    for name in ["cache-control", "referrer-policy"] {
        let want = if name == "cache-control" {
            "no-store"
        } else {
            "no-referrer"
        };
        assert_eq!(
            (&won.headers()[name], &late.headers()[name]),
            (&want.parse().unwrap(), &want.parse().unwrap())
        );
    }
    assert!(late.headers().get("set-cookie").is_none());
    let said = said_by(late).await;
    assert_eq!(said_by(open("/console/open/unknown").await).await, said);

    // Ten minutes, whatever becomes of the bearer that asked for it.
    let (soon, over) = (
        issue(Console, None).await.unwrap(),
        issue(Console, None).await.unwrap(),
    );
    e.clock.advance(Duration::seconds(599));
    assert_eq!(open(&soon).await.status(), 303);
    e.clock.advance(Duration::seconds(1));
    let r = open(&over).await;
    assert_eq!((r.status().as_u16(), said_by(r).await), (410, said.clone()));

    // What isn't fit isn't issued, and what has become unfit isn't opened.
    let code = |r: Result<String, signxline_api::ApiError>| r.unwrap_err().code();
    assert_eq!(
        code(issue(Correct, Some(id)).await),
        "ENVELOPE_INVALID_STATUS"
    );
    let unknown = signxline_core::EnvelopeId::new();
    assert_eq!(
        code(issue(Sender, Some(unknown)).await),
        "ENVELOPE_DOES_NOT_EXIST"
    );
    assert_eq!(code(issue(Sender, None).await), "INVALID_REQUEST_PARAMETER");
    let nobody = signxline_core::IntegrationKeyId::new();
    assert!(ticket(&e, nobody, Console, None, &json!({})).await.is_err());
    let account = e.a.id;
    let user = e.sender_a.id;
    for (spoil, repair) in [
        (
            format!("UPDATE envelope SET folder='recyclebin' WHERE id='{id}'"),
            format!("UPDATE envelope SET folder='draft' WHERE id='{id}'"),
        ),
        (
            format!("UPDATE integration_key SET disabled=TRUE WHERE id='{client}'"),
            format!("UPDATE integration_key SET disabled=FALSE WHERE id='{client}'"),
        ),
        (
            format!("UPDATE app_user SET status='closed' WHERE id='{user}'"),
            format!("UPDATE app_user SET status='active' WHERE id='{user}'"),
        ),
    ] {
        let path = issue(Sender, Some(id)).await.unwrap();
        execute(&e, spoil.leak()).await;
        let r = open(&path).await;
        assert_eq!((r.status().as_u16(), said_by(r).await), (410, said.clone()));
        execute(&e, repair.leak()).await;
        // It is spent all the same.
        assert_eq!(open(&path).await.status(), 410);
    }
    // With the membership go its visits and tickets.
    let path = issue(Sender, Some(id)).await.unwrap();
    execute(
        &e,
        format!("DELETE FROM membership WHERE user_id='{user}' AND account_id='{account}'").leak(),
    )
    .await;
    assert_eq!(open(&path).await.status(), 410);
    let rows = "SELECT count(*), (SELECT count(*) FROM console_ticket),
        (SELECT count(*) FROM console_access WHERE kind='open' AND outcome='denied') FROM console_visit";
    assert_eq!(query_counts(&e, rows).await, (0, 0, 4));
}

/// Nothing but the visit's own cookie opens it, and it ends with the right to
/// it.
async fn visit_ends() {
    use signxline_api::VisitKind::{Console, Sender};
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let client = e.integration_key().await;
    let definition = json!({"status":"created","emailSubject":"Lease",
        "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
        "recipients":{"signers":[common::person(1,1)]}});
    let id = e.create_envelope(&token, &definition).await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let come = async |kind, target| visit(&e, &app, client, kind, target, &json!({})).await;
    let get = async |c: &str, s: &Value, path: &str| {
        let path = format!("{}/{path}", base(s));
        send(&app, &path, c, None, Some(s)).await.status().as_u16()
    };
    let file = format!("envelopes/{id}");
    let edit = async |c: &str, s: &Value, text: &str| {
        let snap = console_snapshot(&app, c, s, id).await;
        let data = json!({"edits":[{"op":"setSubject","value":text}]});
        write(&app, c, s, "PATCH", &file, snap["revision"].as_str(), &data)
            .await
            .status()
            .as_u16()
    };
    // The login's cookie and the visits' don't stand in for each other.
    let (login, session) = signed_in(&e, &app).await;
    let (c, s) = come(Sender, Some(id)).await;
    let (c2, s2) = come(Console, None).await;
    assert_eq!(get(&login, &s, &file).await, 401);
    assert_eq!(get(&c, &session, &file).await, 401);
    assert_eq!(get(&c2, &s, &file).await, 401);
    assert_eq!(get(&format!("{c}; {c}"), &s, &file).await, 401);
    assert_eq!(get(&format!("{login}; {c}"), &s, &file).await, 200);
    let mut foreign = s.clone();
    foreign["base"] = json!("/console/visit/x/api");
    assert_eq!(get(&c, &foreign, &file).await, 401);
    // The synchronizer secret is the visit's own as well.
    let mut mixed = s.clone();
    mixed["csrf"] = session["csrf"].clone();
    assert_eq!(edit(&c, &mixed, "No").await, 403);
    let saved_from = console_snapshot(&app, &c, &s, id).await;
    assert_eq!(edit(&c, &s, "Yes").await, 200);
    // Neither does a receipt of one help another.
    let revision = saved_from["revision"].as_str();
    let input = json!({"edits":[{"op":"setSubject","value":"Yes"}]});
    let request = random::hash(&format!("{file}{revision:?}{input}"));
    let request: String = request.iter().map(|b| format!("{b:02x}")).collect();
    let receipt = format!("receipts/{request}");
    assert_eq!(get(&c, &s, &receipt).await, 200);
    assert_eq!(get(&c2, &s2, &receipt).await, 404);
    assert_eq!(get(&c2, &s2, "envelopes").await, 200);
    for path in ["account", "logout"] {
        let data = if path == "account" {
            json!({"accountId":e.a.id})
        } else {
            json!({})
        };
        assert_eq!(
            write(&app, &c2, &s2, "POST", path, None, &data)
                .await
                .status(),
            403
        );
    }

    // Reading alone doesn't keep it open, a change does.
    e.clock.advance(Duration::minutes(29));
    assert_eq!(get(&c, &s, &file).await, 200);
    assert_eq!(edit(&c, &s, "Again").await, 200);
    e.clock.advance(Duration::minutes(1));
    assert_eq!(get(&c2, &s2, "envelopes").await, 401);
    assert_eq!(get(&c, &s, &file).await, 200);
    // Nor does any change after two hours.
    for turn in 1..=3 {
        assert_eq!(edit(&c, &s, &format!("After {turn}")).await, 200);
        e.clock.advance(Duration::minutes(29));
    }
    assert_eq!(edit(&c, &s, "Near the end").await, 200);
    e.clock.advance(Duration::minutes(2));
    assert_eq!(edit(&c, &s, "Last").await, 200);
    e.clock.advance(Duration::minutes(1));
    assert_eq!(get(&c, &s, &file).await, 401);
    let visits = "SELECT count(*), count(*), count(*) FROM console_visit";
    assert_eq!(query_counts(&e, visits).await.0, 0);

    // Lost rights end it, and it doesn't come back with them.
    let (account, user) = (e.a.id, e.sender_a.id);
    for (spoil, repair) in [
        (
            format!("UPDATE integration_key SET disabled=TRUE WHERE id='{client}'"),
            format!("UPDATE integration_key SET disabled=FALSE WHERE id='{client}'"),
        ),
        (
            format!("UPDATE app_user SET status='closed' WHERE id='{user}'"),
            format!("UPDATE app_user SET status='active' WHERE id='{user}'"),
        ),
        (
            format!("DELETE FROM membership WHERE user_id='{user}' AND account_id='{account}'"),
            format!(
                "INSERT INTO membership (user_id, account_id, is_default, profile_id)
                 SELECT '{user}', '{account}', TRUE, id FROM permission_profile WHERE account_id='{account}' AND builtin='sender'"
            ),
        ),
    ] {
        for write_first in [false, true] {
            let (c, s) = come(Sender, Some(id)).await;
            let snap = console_snapshot(&app, &c, &s, id).await;
            execute(&e, spoil.clone().leak()).await;
            let status = if write_first {
                let data = json!({"edits":[{"op":"setSubject","value":"Lost"}]});
                write(
                    &app,
                    &c,
                    &s,
                    "PATCH",
                    &file,
                    snap["revision"].as_str(),
                    &data,
                )
                .await
                .status()
                .as_u16()
            } else {
                get(&c, &s, &file).await
            };
            assert_eq!(status, 401, "{spoil}");
            execute(&e, repair.clone().leak()).await;
            assert_eq!(get(&c, &s, &file).await, 401);
        }
    }
    assert_eq!(e.read_envelope(id).await.email_subject, "Last");
    // So does an admin's visit to somebody else's draft with that role. There is
    // no way back then.
    let admin = e.admin_a.id;
    for path in ["session", "exit"] {
        let link = ticket_by(&e, admin, client, Sender, Some(id), &json!({})).await;
        let (c, s) = enter(&app, &link.unwrap()).await;
        let role = |role| {
            format!("UPDATE membership SET profile_id=(SELECT id FROM permission_profile WHERE account_id=membership.account_id AND builtin='{role}') WHERE user_id='{admin}'").leak()
        };
        execute(&e, role("sender")).await;
        let r = send(&app, &format!("{}/{path}", base(&s)), &c, None, Some(&s)).await;
        if path == "exit" {
            assert_eq!(body(r).await, "{}");
        } else {
            assert_eq!(r.status(), 401);
        }
        execute(&e, role("admin")).await;
        assert_eq!(get(&c, &s, "session").await, 401);
    }
    // Whoever only knows the ID can't end it.
    let (c, s) = come(Sender, Some(id)).await;
    assert_eq!(get("__Secure-signxline_visit=wrong", &s, &file).await, 401);
    assert_eq!(get(&c, &s, &file).await, 200);
    let denied = "SELECT count(*), count(actor_id), count(client_id) FROM console_access
        WHERE outcome='denied' AND visit_kind='sender' AND kind IN ('snapshot','save') AND envelope_id IS NULL";
    assert_eq!(query_counts(&e, denied).await, (5, 5, 5));
}

#[tracing_test::traced_test]
async fn hostile_text() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(
            &token,
            &json!({
                "status":"sent", "emailSubject":"Lease",
                "documents":[common::inline_doc(1,&common::pdf(100))],
                "recipients":{"signers":[common::person(1,1)]}
            }),
        )
        .await;
    // Read existing data independently of what a new draft accepts.
    execute(
        &e,
        "UPDATE envelope SET email_subject='<b>lease' || 'Marker</b>/\u{202e}\r\n'",
    )
    .await;
    execute(
        &e,
        "UPDATE document SET name='<b>lease' || 'Marker</b>/\u{202e}\r\n.pdf'",
    )
    .await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let snapshot = console_snapshot(&app, &c, &s, id).await;
    assert_eq!(snapshot["subject"], "<b>leaseMarker</b>/\u{202e}\r\n");
    let r = send(
        &app,
        &format!("/console/api/envelopes/{id}/files/1"),
        &c,
        None,
        Some(&s),
    )
    .await;
    assert_eq!(r.status(), 200);
    let header = r.headers()["content-disposition"].to_str().unwrap();
    assert!(header.starts_with("attachment; filename=\"_b_leaseMarker"));
    assert!(!header.contains(['<', '>', '/', '\r', '\n', '\u{202e}']));
    assert!(!logs_contain("leaseMarker"));
    let log = "SELECT count(*),count(envelope_id),count(actor_id) FROM console_access
        WHERE affected_ids LIKE '%lease' || 'Marker%' OR request_id LIKE '%lease' || 'Marker%' OR kind LIKE '%lease' || 'Marker%'";
    assert_eq!(query_counts(&e, log).await, (0, 0, 0));
}

async fn account_defaults() {
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let mut signer = common::person(1, 1);
    signer["tabs"] = json!({"dateSignedTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10"}]});
    let draft = json!({"status":"created","emailSubject":"Order",
        "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
        "recipients":{"signers":[signer]}});
    let id = e.create_envelope(&token, &draft).await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let settings = async |delay: &str| {
        let body = json!({"signDateFormat":"yyyy-MM-dd","allowBulkSend":"false","inSessionEnabled":"false",
          "accountNotification":{"reminders":{"reminderEnabled":"true","reminderDelay":delay,"reminderFrequency":"3"},
          "expirations":{"expireEnabled":"true","expireAfter":"30","expireWarn":"5"}},
          "accessCodeFormat":{"formatRequired":"true","minimumLength":"6"},
          "tabAccountSettings":{"textTabsEnabled":"false"}});
        e.set_settings(&body).await;
    };
    settings("2").await;
    let path = format!("envelopes/{id}");
    let snap = async || console_snapshot(&app, &c, &s, id).await;
    let before = snap().await;
    let defaults = json!({"defaults":true,"remind":true,"delay":2,"repeat":3,"expire":false,"days":30,"warn":5});
    assert_eq!(before["defaults"], defaults);
    assert!(
        !before["fieldTypes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["type"] == "text")
    );
    let patch = async |edit: Value| {
        write(
            &app,
            &c,
            &s,
            "PATCH",
            &path,
            snap().await["revision"].as_str(),
            &json!({"edits":[edit]}),
        )
        .await
    };
    let bad = patch(json!({"op":"person","id":"1","kind":"signer","name":"Jo","email":"jo@example.test","order":1,"accessCode":"abc"})).await;
    assert_eq!(bad.status(), 400);
    let error: Value =
        serde_json::from_slice(&to_bytes(bad.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(error["errorCode"], "INVALID_REQUEST_PARAMETER");
    assert!(
        error["message"].as_str().unwrap().ends_with(": accessCode"),
        "{error}"
    );
    let place = json!({"op":"place","type":"text","documentId":"1","ownerId":"1","page":1,"box":{"x":10,"y":10,"width":120,"height":17}});
    let denied = patch(place).await;
    assert_eq!(denied.status(), 400);
    let error: Value =
        serde_json::from_slice(&to_bytes(denied.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(error["errorCode"], "ACCOUNT_LACKS_PERMISSIONS");
    let mut own = defaults.clone();
    own["defaults"] = json!(false);
    own["delay"] = json!(7);
    assert_eq!(
        patch(json!({"op":"notices","value":own})).await.status(),
        200
    );
    assert_eq!(snap().await["notice"]["delay"], 7);
    assert_eq!(
        patch(json!({"op":"notices","value":defaults}))
            .await
            .status(),
        200
    );
    assert_eq!(snap().await["notice"], defaults);
    let proposal = json!({"action":"send"});
    let review = async || {
        let rev = snap().await["revision"].as_str().unwrap().to_owned();
        let answer = write(
            &app,
            &c,
            &s,
            "POST",
            &format!("{path}/review"),
            Some(&rev),
            &proposal,
        )
        .await;
        let r: Value = serde_json::from_str(&body(answer).await).unwrap();
        assert_eq!(r["errors"], json!([]), "{r}");
        let now = snap().await["defaults"]["delay"].clone();
        assert_eq!(
            (&r["notice"]["delay"], &r["notice"]["days"]),
            (&now, &json!(30))
        );
        (
            rev,
            json!({"proposal":proposal,"token":r["token"],"acknowledged":r["warnings"]}),
        )
    };
    let confirm = async |(rev, input): (String, Value)| {
        write(
            &app,
            &c,
            &s,
            "POST",
            &format!("{path}/actions/send"),
            Some(&rev),
            &input,
        )
        .await
    };
    let date_review = review().await;
    e.set_settings(&json!({"signDateFormat":"dd.MM.yyyy"}))
        .await;
    assert_eq!(confirm(date_review).await.status(), 409);
    e.set_settings(&json!({"signDateFormat":"yyyy-MM-dd"}))
        .await;
    let first = review().await;
    settings("4").await;
    assert_eq!(confirm(first).await.status(), 409);
    assert!(confirm(review().await).await.status().is_success());
    settings("6").await;
    let after = snap().await;
    assert_eq!(after["notice"]["delay"], 4);
    assert_eq!(after["defaults"]["delay"], 6);
}

async fn disabled_fields() {
    use common::pdf::{Doc, Page, text_field};
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let mut signer = common::person(1, 1);
    signer["tabs"] =
        json!({"textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10"}]});
    let draft = json!({"status":"created","emailSubject":"Text",
        "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
        "recipients":{"signers":[signer]}});
    let id = e.create_envelope(&token, &draft).await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    e.set_settings(&json!({"tabAccountSettings":{"textTabsEnabled":false}}))
        .await;
    let snap = async || console_snapshot(&app, &c, &s, id).await;
    let field = snap().await["fields"][0]["id"].clone();
    let patch = async |edit: Value| {
        write(
            &app,
            &c,
            &s,
            "PATCH",
            &format!("envelopes/{id}"),
            snap().await["revision"].as_str(),
            &json!({"edits":[edit]}),
        )
        .await
        .status()
    };
    let at = json!({"x":30,"y":30,"width":120,"height":17});
    assert_eq!(
        patch(json!({"op":"duplicate","id":field,"box":at})).await,
        400
    );
    assert_eq!(patch(json!({"op":"place","type":"text","id":field,"documentId":"1","ownerId":"1","page":1,"box":at})).await,200);
    assert_eq!(snap().await["fields"][0]["box"]["x"], 30);
    assert_eq!(patch(json!({"op":"delete","id":field})).await, 200);
    assert_eq!(snap().await["fields"], json!([]));

    let form = Doc::new(vec![Page::default()])
        .field(text_field("name", 1, [72.0, 600.0, 272.0, 620.0], None))
        .build();
    let mut doc = common::inline_doc(1, &form);
    doc["transformPdfFields"] = json!("true");
    let id=e.create_envelope(&token,&json!({"status":"created","emailSubject":"Form","documents":[doc],"recipients":{"signers":[common::person(1,1)]}})).await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let snapshot = console_snapshot(&app, &c, &s, id).await;
    assert_eq!(
        snapshot["documents"][0]["error"],
        "ACCOUNT_LACKS_PERMISSIONS"
    );
}

/// Copies of a long list are small requests that leave much behind.
async fn long_lists() {
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let items: Vec<_> = (0..1000)
        .map(|n| json!({"text":n.to_string(),"value":n.to_string()}))
        .collect();
    let list = json!({"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10","listItems":items});
    let mut person = common::person(1, 1);
    person["tabs"] = json!({"listTabs":[list]});
    let id = e
        .create_envelope(
            &token,
            &json!({"status":"created","emailSubject":"Lease",
                "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
                "recipients":{"signers":[person]}}),
        )
        .await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let copies = async |n: usize| {
        let snap = console_snapshot(&app, &c, &s, id).await;
        let field = &snap["fields"][0];
        let copy = json!({"op":"duplicate","id":field["id"],"box":field["box"]});
        let edits = json!({"edits":vec![copy; n]});
        let path = format!("envelopes/{id}");
        write(
            &app,
            &c,
            &s,
            "PATCH",
            &path,
            snap["revision"].as_str(),
            &edits,
        )
        .await
        .status()
    };
    assert_eq!(copies(10).await, 400);
    assert_eq!(copies(9).await, 200);
    assert_eq!(copies(1).await, 400);
    let snap = console_snapshot(&app, &c, &s, id).await;
    assert_eq!(snap["fields"].as_array().unwrap().len(), 10);
}

/// Files that no envelope takes can't pile up without end.
async fn upload_room() {
    let e = common::env_with(signxline_api::ApiConfig {
        envelope_max_bytes: 100,
        ..Default::default()
    })
    .await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let stage = async |mark: &str| {
        let file = json!({"file":format!("%PDF-{}", mark.repeat(95))});
        write(&app, &c, &s, "POST", "uploads", None, &file).await
    };
    for mark in ["a", "b", "c", "d"] {
        assert_eq!(stage(mark).await.status(), 200);
    }
    assert_eq!(stage("e").await.status(), 413);
    assert_eq!(e.blob_count(), 4);
    e.clock.advance(Duration::hours(1));
    let (c, s) = signed_in(&e, &app).await;
    let file = json!({"file":"%PDF-1"});
    let answer = write(&app, &c, &s, "POST", "uploads", None, &file).await;
    assert_eq!(answer.status(), 200);
}

/// A draft with a page of HTML, ready to be sent, and who may send it.
async fn converted_draft(e: &common::Env) -> signxline_core::EnvelopeId {
    let token = e.token_a(&e.sender_a).await;
    let mut html = common::inline_doc(1, b"<p>Hello</p>");
    html["name"] = json!("lease.html");
    let definition = json!({"status":"created","emailSubject":"Lease","documents":[html],
        "recipients":{"signers":[common::person(1,1)]}});
    let id = e.create_envelope(&token, &definition).await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    id
}

/// One account's reviews wait for each other and not in front of the others.
async fn one_review() {
    let converter = std::sync::Arc::new(Html::default());
    let e = common::env_pdf_with(|state| state.converter = converter).await;
    let id = converted_draft(&e).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let held = signxline_api::download::review_slot(e.a.id).await.unwrap();
    let send = json!({"action":"send"});
    let review = reviewed(&app, &c, &s, id, &send);
    tokio::pin!(review);
    let wait = std::time::Duration::from_millis(300);
    assert!(tokio::time::timeout(wait, &mut review).await.is_err());
    drop(signxline_api::download::review_slot(e.b.id).await.unwrap());
    drop(held);
    review.await;
}

/// Who closes the page during a review leaves no files behind.
async fn abandoned_review() {
    let converter = std::sync::Arc::new(Html::default());
    let e = common::env_pdf_with(|state| state.converter = converter).await;
    let id = converted_draft(&e).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let before = e.blob_count();
    e.renderer.gate.store(true, Ordering::SeqCst);
    let send = json!({"action":"send"});
    {
        let review = reviewed(&app, &c, &s, id, &send);
        tokio::pin!(review);
        tokio::select! {
            _ = &mut review => panic!("it should wait"),
            () = e.renderer.entered.notified() => {}
        }
    }
    assert!(e.blob_count() > before);
    e.renderer.resume.notify_one();
    // Its slot is free once it has cleared up.
    drop(signxline_api::download::review_slot(e.a.id).await.unwrap());
    assert_eq!(e.blob_count(), before);
}

/// One conversion too many is that document's fault, not the others'.
async fn crowded_draft() {
    use common::pdf::{Doc, Page, two_pages};
    let limit = 2 * two_pages().len() + 10;
    let converter = std::sync::Arc::new(Html::default());
    let e = common::env_pdf_with(|state| {
        state.converter = converter;
        state.config.envelope_max_bytes = limit as u64;
    })
    .await;
    let html = |id| {
        let mut doc = common::inline_doc(id, b"<p>Hello</p>");
        doc["name"] = json!("lease.html");
        doc
    };
    let token = e.token_a(&e.sender_a).await;
    let definition = json!({"status":"created","emailSubject":"Lease","documents":[html(1),html(2)],
        "recipients":{"signers":[common::person(1,1)]}});
    let id = e.create_envelope(&token, &definition).await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let copy = query_counts(
        &e,
        "SELECT count(*),max(size),count(*) FROM blob WHERE content_type='application/pdf'",
    )
    .await
    .1 as usize;
    let long = (1..)
        .map(|n| Doc::new((0..n).map(|_| Page::default()).collect()).build())
        .find(|pdf| pdf.len() + 2 * copy > limit)
        .unwrap();
    assert!(long.len() + copy <= limit);
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let states = async || {
        let snap = console_snapshot(&app, &c, &s, id).await;
        let all = snap["documents"].as_array().unwrap();
        all.iter().map(|d| d["state"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(states().await, ["ready", "ready"]);
    let documents = common::account_path(e.a.id, &format!("/envelopes/{id}/documents"));
    let call = async |op, method, body: Value| {
        let (status, _, answer) = e
            .call(op, method, &documents, Some(&token), Some(&body))
            .await;
        assert_eq!(status, 200, "{answer}");
        assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    };
    let add = json!({"documents":[common::inline_doc(3, &long)]});
    call("Documents_PutDocuments", axum::http::Method::PUT, add).await;
    let now = states().await;
    assert_eq!(now[..2], ["ready", "failed"]);
    let gone = json!({"documents":[{"documentId":"3"}]});
    call(
        "Documents_DeleteDocuments",
        axum::http::Method::DELETE,
        gone,
    )
    .await;
    assert_eq!(states().await, ["ready", "ready"]);
}

async fn viewer_console() {
    let e = env().await;
    let app = routes(&e);
    let (c, _) = signed_in(&e, &app).await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(
            &token,
            &json!({"status":"created","documents":[common::inline_doc(1,&common::pdf(100))]}),
        )
        .await;
    e.add_member(e.sender_a.id, e.a.id, Builtin::Viewer).await;
    let s: Value =
        serde_json::from_str(&body(send(&app, "/console/api/session", &c, None, None).await).await)
            .unwrap();
    let rights = s["rights"].as_array().unwrap();
    assert!(rights.contains(&json!("list")));
    assert!(!rights.contains(&json!("create")));
    assert!(!rights.contains(&json!("send")));

    let snap = console_snapshot(&app, &c, &s, id).await;
    let buttons = snap["rights"].as_array().unwrap();
    assert!(buttons.contains(&json!("history")));
    assert!(!buttons.contains(&json!("send")));
    assert!(!buttons.contains(&json!("save")));
    assert_eq!(snap["documents"].as_array().unwrap().len(), 1);
    // The record of a download asks for no right to send.
    let file = format!("/console/api/envelopes/{id}/files/1");
    let r = send(&app, &file, &c, None, Some(&s)).await;
    assert_eq!(r.status(), 200);
    assert_eq!(
        write(&app, &c, &s, "POST", "envelopes", None, &json!({}))
            .await
            .status(),
        403
    );
}

async fn upload_right_taken() {
    let e = env().await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let store = e.store.clone();
    let account = e.a.id;
    let user = e.sender_a.id;
    e.api.blobs.before_next_put(async move {
        let mut tx = store.begin().await.unwrap();
        tx.change_rights(account).await.unwrap();
        let mut member = tx.memberships_for_user(user).await.unwrap().remove(0);
        member.profile = Builtin::Viewer.into();
        tx.upsert_membership(&member).await.unwrap();
        tx.commit().await.unwrap();
    });
    let response = write(
        &app,
        &c,
        &s,
        "POST",
        "uploads",
        None,
        &json!({"file":"%PDF-1.4"}),
    )
    .await;
    assert_eq!(response.status(), 403);
    assert_eq!(e.blob_count(), 0);
}

async fn console_without_api() {
    let e = env().await;
    let app = routes(&e);
    let (c, _) = signed_in(&e, &app).await;
    let token = e.token_a(&e.sender_a).await;
    let query = if common::POSTGRES.try_with(Clone::clone).is_ok() {
        "UPDATE permission_profile SET settings=jsonb_set(settings,'{allowApiAccess}','false') WHERE builtin='sender'"
    } else {
        "UPDATE permission_profile SET settings=json_set(settings,'$.allowApiAccess',json('false')) WHERE builtin='sender'"
    };
    execute(&e, query).await;
    let (status, _, _) = e
        .send(
            common::REST_HOST,
            axum::http::Method::GET,
            &common::account_path(e.a.id, ""),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(status, 403);
    let s: Value =
        serde_json::from_str(&body(send(&app, "/console/api/session", &c, None, None).await).await)
            .unwrap();
    assert!(s["rights"].as_array().unwrap().contains(&json!("create")));
    let r = write(
        &app,
        &c,
        &s,
        "POST",
        "uploads",
        None,
        &json!({"file":"%PDF-1.4"}),
    )
    .await;
    assert!(r.status().is_success());
}

#[cfg(debug_assertions)]
#[path = "console/oidc.rs"]
mod oidc;

async fn group_review() {
    let e = common::env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let admin = e.token_a(&e.admin_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let (status,_,v)=e.call("SigningGroups_PostSigningGroups",axum::http::Method::POST,
 &common::account_path(e.a.id,"/signing_groups"),Some(&admin),
 Some(&json!({"groups":[{"groupName":"Team","users":[{"userName":"One","email":"one@example.org"},{"userName":"Two","email":"two@example.org"}]}]}))).await;
    assert_eq!(status, 201, "{v}");
    let id=e.create_envelope(&token,&json!({"status":"created","emailSubject":"Review",
 "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
 "recipients":{"signers":[{"routingOrder":"1","roleName":"reviewer","recipientId":"1","signingGroupId":v["groups"][0]["signingGroupId"]},{"recipientId":"2","routingOrder":"2","signingGroupId":v["groups"][0]["signingGroupId"]}],"carbonCopies":[{"recipientId":"3","routingOrder":"3","signingGroupId":v["groups"][0]["signingGroupId"]}]}})).await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let snap = console_snapshot(&app, &c, &s, id).await;
    let answer = write(
        &app,
        &c,
        &s,
        "POST",
        &format!("envelopes/{id}/review"),
        snap["revision"].as_str(),
        &json!({"action":"send"}),
    )
    .await;
    let review: Value = serde_json::from_str(&body(answer).await).unwrap();
    assert_eq!(review["errors"], json!([]), "{review}");
    let mut times = Vec::new();
    for m in review["mail"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["name"] == "Team")
    {
        assert_eq!(m["members"], 2, "{review}");
        times.push(m["when"].as_str().unwrap());
    }
    assert_eq!(times, ["now", "later", "end", "end", "end"], "{review}");
}

async fn text_review() {
    let e = common::env_pdf_with(|state| state.sms = Some(false)).await;
    let token = e.token_a(&e.sender_a).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let phone = json!({"countryCode":"1","number":"4155550102"});
    let id=e.create_envelope(&token,&json!({"status":"created","emailSubject":"Review",
        "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
        "recipients":{"signers":[
            {"recipientId":"1","routingOrder":"1","name":"Jo","deliveryMethod":"SMS","phoneNumber":phone},
            {"recipientId":"2","routingOrder":"2","name":"Bo","email":"bo@example.org","additionalNotifications":[{"secondaryDeliveryMethod":"SMS","phoneNumber":phone}]}
        ]}})).await;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    let snap = console_snapshot(&app, &c, &s, id).await;
    let answer = write(
        &app,
        &c,
        &s,
        "POST",
        &format!("envelopes/{id}/review"),
        snap["revision"].as_str(),
        &json!({"action":"send"}),
    )
    .await;
    let review: Value = serde_json::from_str(&body(answer).await).unwrap();
    assert_eq!(review["errors"], json!([]), "{review}");
    let rows = review["mail"].as_array().unwrap();
    assert_eq!(rows.len(), 7);
    assert_eq!(rows.iter().filter(|r| r["channel"] == "mail").count(), 3);
    let mut times = vec![];
    for row in rows.iter().filter(|r| r["channel"] == "text") {
        assert_eq!(row["email"], "••••02");
        times.push(row["when"].as_str().unwrap());
    }
    assert_eq!(times, ["now", "later", "end", "end"]);
}

/// Every member sees the keys that the desktop app can use, and no others.
async fn console_desktop() {
    let e = env().await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let read = async |path: &str| -> Value {
        let r = send(&app, path, &c, None, Some(&s)).await;
        assert_eq!(r.status(), 200);
        serde_json::from_str(&body(r).await).unwrap()
    };
    let all = [47811, 47812, 47813].map(|p| format!("http://127.0.0.1:{p}/callback"));
    let add = async |account, name: &str, uris: &[String], scope: &str| {
        let id = signxline_core::IntegrationKeyId::new();
        let mut tx = e.store.begin().await.unwrap();
        tx.insert_integration_key(&signxline_store::IntegrationKey {
            id,
            account_id: account,
            name: name.into(),
            redirect_uris: uris.to_vec(),
            allowed_scopes: vec![scope.into()],
            created_at: e.clock.now(),
            disabled: false,
            members_only: false,
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    };
    for role in [Builtin::Viewer, Builtin::Sender, Builtin::Admin] {
        e.add_member(e.sender_a.id, e.a.id, role).await;
        let session = read("/console/api/session").await;
        assert!(
            session["rights"]
                .as_array()
                .unwrap()
                .contains(&json!("desktop"))
        );
        let got = read("/console/api/desktop").await;
        assert_eq!(got["keys"], json!([]));
        assert_eq!(got["admin"], role == Builtin::Admin);
        assert_eq!(got["callbacks"], json!(all));
    }
    add(e.a.id, "Two addresses", &all[..2], "signature").await;
    add(e.a.id, "Scope", &all, "impersonation").await;
    add(e.b.id, "Other account", &all, "signature").await;
    let secret = add(e.a.id, "Secret", &all, "signature").await;
    let disabled = add(e.a.id, "Disabled", &all, "signature").await;
    let id = add(e.a.id, "Desktop app", &all, "signature").await;
    let mut tx = e.store.begin().await.unwrap();
    tx.add_client_secret(secret, uuid::Uuid::new_v4(), [3; 32], e.clock.now())
        .await
        .unwrap();
    tx.set_integration_key_disabled(disabled, true)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let got = read("/console/api/desktop").await;
    assert_eq!(got["keys"], json!([{"id":id,"name":"Desktop app"}]));
    let r = send(&app, "/console/api/desktop?x=1", &c, None, Some(&s)).await;
    assert_eq!(r.status(), 400);
}

async fn console_brands() {
    let e = env().await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let name = json!({"brandName":"Ocean","isSigningDefault":true});
    let call = async |method: &str, path: &str, rev: Option<&str>, v: &Value| {
        write(&app, &c, &s, method, path, rev, v).await
    };
    let read = async |r: Response| -> Value {
        assert_eq!(r.status(), 200);
        serde_json::from_str(&body(r).await).unwrap()
    };
    let session = async || read(send(&app, "/console/api/session", &c, None, None).await).await;
    for role in [Builtin::Sender, Builtin::Viewer] {
        e.add_member(e.sender_a.id, e.a.id, role).await;
        assert!(
            !session().await["rights"]
                .as_array()
                .unwrap()
                .contains(&json!("brands"))
        );
        for (method, path) in [
            ("GET", "brands"),
            ("POST", "brands"),
            ("PUT", "brands/00000000-0000-0000-0000-000000000000"),
        ] {
            assert_eq!(call(method, path, None, &name).await.status(), 403);
        }
    }
    e.add_member(e.sender_a.id, e.a.id, Builtin::Admin).await;
    assert!(
        session().await["rights"]
            .as_array()
            .unwrap()
            .contains(&json!("brands"))
    );
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.b.id).await.unwrap();
    let mut foreign = signxline_store::Brand::new(e.clock.now());
    foreign.name = "Other".into();
    tx.save_brand(&lock, &foreign).await.unwrap();
    tx.commit().await.unwrap();
    let path = format!("brands/{}", foreign.id.0);
    let logo = format!("{path}/logos/email");
    for (method, target) in [
        ("PUT", &path),
        ("DELETE", &path),
        ("GET", &logo),
        ("PUT", &logo),
        ("DELETE", &logo),
    ] {
        assert_eq!(call(method, target, None, &name).await.status(), 404);
    }
    let mut bad = s.clone();
    bad["csrf"] = json!("wrong");
    assert_eq!(
        write(&app, &c, &bad, "POST", "brands", None, &name)
            .await
            .status(),
        403
    );
    let b = read(call("POST", "brands", None, &name).await).await;
    assert_eq!(b["signing"], true);
    assert_eq!(read(call("GET", "brands", None, &name).await).await[0], b);
    let path = format!("brands/{}", b["id"].as_str().unwrap());
    let rev = b["revision"].as_str();
    let update = json!({"brandName":"Water","colors":[{"name":"headerText","value":"#abc"}],"isSigningDefault":false,"isSendingDefault":true});
    let mut current = read(call("PUT", &path, rev, &update).await).await;
    assert_eq!(current["colors"]["headerText"], "#abc");
    assert_eq!(current["sending"], true);
    assert_eq!(current["signing"], false);
    assert_eq!(call("PUT", &path, rev, &name).await.status(), 412);
    assert_eq!(call("DELETE", &path, rev, &name).await.status(), 412);
    for slot in ["primary", "secondary", "email"] {
        let url = format!("{path}/logos/{slot}");
        let file = "GIF87a\x02\0\x03\0\0\0\0";
        assert_eq!(
            call("PUT", &url, current["revision"].as_str(), &name)
                .await
                .status(),
            400
        );
        current = read(
            call(
                "PUT",
                &url,
                current["revision"].as_str(),
                &json!({"file":file}),
            )
            .await,
        )
        .await;
        let r = call("GET", &url, None, &name).await;
        assert_eq!(r.headers()["cache-control"], "no-store");
        assert_eq!(r.headers()["x-content-type-options"], "nosniff");
        assert_eq!(r.headers()["content-type"], "image/gif");
        assert_eq!(body(r).await, file);
        current = read(call("DELETE", &url, current["revision"].as_str(), &name).await).await;
        assert_eq!(call("GET", &url, None, &name).await.status(), 404);
        assert_eq!(files_in(&e.blob_dir), 0);
    }
    // A replaced logo goes, and so does one that lost a race or a brand's own.
    let url = format!("{path}/logos/primary");
    let file = json!({"file":"GIF87a\x02\0\x03\0\0\0\0"});
    current = read(call("PUT", &url, current["revision"].as_str(), &file).await).await;
    let rev = current["revision"].as_str();
    let (one, two) = tokio::join!(call("PUT", &url, rev, &file), call("PUT", &url, rev, &file));
    let (won, lost) = if one.status() == 200 {
        (one, two)
    } else {
        (two, one)
    };
    assert_eq!(lost.status(), 412);
    current = read(won).await;
    assert_eq!(files_in(&e.blob_dir), 1);
    assert_eq!(
        call("DELETE", &path, current["revision"].as_str(), &name)
            .await
            .status(),
        204
    );
    assert_eq!(files_in(&e.blob_dir), 0);
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.a.id).await.unwrap();
    tx.set_suspension(
        &lock,
        Some(&signxline_store::Suspension {
            level: signxline_store::SuspensionLevel::All,
            reason: "test".into(),
            since: e.clock.now(),
        }),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(call("POST", "brands", None, &name).await.status(), 403);
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.a.id).await.unwrap();
    tx.set_suspension(&lock, None).await.unwrap();
    tx.commit().await.unwrap();
    let token = e.token_a(&e.admin_a).await;
    assert_eq!(
        e.call(
            "Settings_PutSettings",
            axum::http::Method::PUT,
            &common::account_path(e.a.id, "/settings"),
            Some(&token),
            Some(&json!({"canSelfBrandSign":"false","canSelfBrandSend":"false"}))
        )
        .await
        .0,
        200
    );
    assert_eq!(call("GET", "brands", None, &name).await.status(), 403);
    assert_eq!(call("POST", "brands", None, &name).await.status(), 403);
    assert!(
        !session().await["rights"]
            .as_array()
            .unwrap()
            .contains(&json!("brands"))
    );
}

async fn console_brand_edit() {
    let e = common::env_pdf().await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let create = async |account, name: &str| {
        let mut tx = e.store.begin().await.unwrap();
        let lock = tx.change_rights(account).await.unwrap();
        let mut b = signxline_store::Brand::new(e.clock.now());
        b.name = name.into();
        tx.save_brand(&lock, &b).await.unwrap();
        tx.commit().await.unwrap();
        b.id
    };
    let a = create(e.a.id, "A").await;
    let b = create(e.a.id, "B").await;
    let other = create(e.b.id, "Other").await;
    let token = e.token_a(&e.sender_a).await;
    let draft = async |locked: bool| {
        e.create_envelope(&token,&json!({"status":"created","brandId":a,"brandLock":locked.to_string(),"documents":[common::inline_doc(1,&common::pdf::letter_hello())]})).await
    };
    let id = draft(false).await;
    let locked = draft(true).await;
    let edit = async |id: signxline_core::EnvelopeId, brand, revision: &str| {
        write(
            &app,
            &c,
            &s,
            "PATCH",
            &format!("envelopes/{id}"),
            Some(revision),
            &json!({"edits":[{"op":"setBrand","value":brand}]}),
        )
        .await
        .status()
    };
    let snap = console_snapshot(&app, &c, &s, id).await;
    assert_eq!(snap["brands"].as_array().unwrap().len(), 2);
    assert_eq!(snap["brand"]["name"], "A");
    assert_eq!(
        console_snapshot(&app, &c, &s, locked).await["brandLock"],
        true
    );
    assert_eq!(edit(locked, b, "1").await, 400);
    assert_eq!(edit(id, other, "1").await, 412);
    assert_eq!(edit(id, b, "1").await, 200);
    assert_eq!(edit(id, a, "1").await, 412);
    let saved = console_snapshot(&app, &c, &s, id).await;
    assert_eq!(saved["brand"]["name"], "B");
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.a.id).await.unwrap();
    tx.delete_brand(&lock, a).await.unwrap();
    tx.commit().await.unwrap();
    let cleared = console_snapshot(&app, &c, &s, locked).await;
    assert!(cleared["brand"].is_null());
    assert_eq!(cleared["brandLock"], false);
    assert_ne!(cleared["revision"], "1");
    assert_eq!(edit(id, a, saved["revision"].as_str().unwrap()).await, 412);
    e.add_member(e.sender_a.id, e.a.id, Builtin::Viewer).await;
    assert_eq!(edit(id, b, "2").await, 403);
}

async fn member_reason(r: Response) -> Value {
    let status = r.status();
    let bytes = to_bytes(r.into_body(), 4096).await.unwrap();
    let reason = serde_json::from_slice::<Value>(&bytes).unwrap()["reason"].clone();
    assert_eq!(status, if reason == "suspended" { 403 } else { 400 });
    reason
}

async fn console_members() {
    let e = env().await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let call =
        async |m: &str, p: &str, r: Option<&str>, v: &Value| write(&app, &c, &s, m, p, r, v).await;
    let get = async |p: &str| -> Value {
        let r = call("GET", p, None, &json!({})).await;
        assert_eq!(r.status(), 200, "{p}");
        serde_json::from_str(&body(r).await).unwrap()
    };
    let id = e.add_user("Elsewhere", "elsewhere@example.org").await.id;
    e.add_member(id, e.b.id, Builtin::Admin).await;
    e.add_member(e.admin_a.id, e.b.id, Builtin::Sender).await;
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.b.id).await.unwrap();
    let foreign = signxline_store::DirectoryGroup {
        id: 0,
        name: "Elsewhere".into(),
        profile: None,
        builtin: None,
    };
    let group = tx.save_groups(&lock, &[foreign], &[]).await.unwrap()[0].1;
    let grant = signxline_store::Authorization {
        id: signxline_core::UserId::new().to_string(),
        principal: id.to_string(),
        agent: e.admin_a.id.to_string(),
        permission: "send".into(),
        start: None,
        end: None,
        task_type: None,
        task_source: None,
    };
    tx.save_authorization(&lock, &grant, false).await.unwrap();
    tx.commit().await.unwrap();
    let group_path = format!("groups/{group}");
    let grant_path = format!("grants/{}", grant.id);
    let paths = [
        ("GET", "members"),
        ("GET", "groups"),
        ("GET", "grants"),
        ("POST", "members"),
        ("POST", "groups"),
        ("PATCH", "members/ID"),
        ("POST", "members/ID/resend"),
        ("POST", "members/ID/close"),
        ("POST", "members/ID/reopen"),
        ("DELETE", group_path.as_str()),
        ("PATCH", group_path.as_str()),
        ("DELETE", grant_path.as_str()),
    ];
    for role in [Builtin::Sender, Builtin::Viewer, Builtin::Admin] {
        e.add_member(e.sender_a.id, e.a.id, role).await;
        let session = get("session").await;
        assert_eq!(
            session["rights"]
                .as_array()
                .unwrap()
                .contains(&json!("members")),
            role == Builtin::Admin
        );
        assert!(session["mail"].is_boolean());
        for (m, path) in paths {
            let p = path.replace("ID", &id.to_string());
            if role != Builtin::Admin {
                assert_eq!(call(m, &p, None, &json!({})).await.status(), 403, "{p}");
                continue;
            }
            if m != "GET" {
                let mut bad = s.clone();
                bad["csrf"] = Value::Null;
                assert_eq!(
                    write(&app, &c, &bad, m, &p, None, &json!({}))
                        .await
                        .status(),
                    403,
                    "{p}"
                );
                if p.contains('/') {
                    assert_eq!(
                        call(m, &p, Some("old"), &json!({})).await.status(),
                        412,
                        "{p}"
                    );
                }
            }
        }
    }
    let (vc, vs) = visit(
        &e,
        &app,
        e.integration_key().await,
        signxline_api::VisitKind::Console,
        None,
        &json!({}),
    )
    .await;
    assert!(!vs["rights"].as_array().unwrap().contains(&json!("members")));
    for (m, path) in paths {
        let p = path.replace("ID", &id.to_string());
        assert_eq!(
            write(&app, &vc, &vs, m, &p, None, &json!({}))
                .await
                .status(),
            403,
            "visit {p}"
        );
    }
    assert_eq!(get("members?search=Elsewhere").await["total"], 0);
    assert_eq!(get("grants").await["total"], 0);
    let groups = get("groups").await;
    assert!(
        groups["groups"]
            .as_array()
            .unwrap()
            .iter()
            .all(|g| g["name"] != "Elsewhere")
    );
    let profile = groups["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["admin"] == false)
        .unwrap()["id"]
        .clone();
    let group = json!({"name":"Support","profile":profile});
    assert_eq!(call("POST", "groups", None, &group).await.status(), 204);
    let reason = async |m: &str, p: &str, r: Option<&str>, v: &Value| -> Value {
        member_reason(call(m, p, r, v).await).await
    };
    assert_eq!(reason("POST", "groups", None, &group).await, "name-taken");
    let g = get("groups").await["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["name"] == "Support")
        .unwrap()
        .clone();
    let path = format!("groups/{}", g["id"]);
    assert_eq!(
        call("PATCH", &path, Some("old"), &group).await.status(),
        412
    );
    assert_eq!(call("PATCH", &path, None, &group).await.status(), 428);
    let invite =
        json!({"name":"Sam","email":"sam@example.org","profile":profile,"groups":[g["id"]]});
    assert_eq!(call("POST", "members", None, &invite).await.status(), 204);
    assert_eq!(reason("POST", "members", None, &invite).await, "known");
    let member = async || get("members?search=sam%40example.org").await["members"][0].clone();
    let u = member().await;
    assert_eq!(u["groups"], invite["groups"]);
    let user = format!("members/{}", u["id"].as_str().unwrap());
    // A new link is a change for another admin who also wants to send one.
    let first = member().await["revision"].clone();
    e.clock.advance(Duration::seconds(1));
    let resend = format!("{user}/resend");
    for expected in [204, 412] {
        let r = call("POST", &resend, first.as_str(), &json!({})).await;
        assert_eq!(r.status(), expected);
    }
    assert_eq!(member().await["invited"], true);
    for (suffix, m, v) in [
        ("", "PATCH", json!({"profile":profile,"groups":[]})),
        ("/resend", "POST", json!({})),
        ("/close", "POST", json!({})),
        ("/reopen", "POST", json!({})),
    ] {
        let p = format!("{user}{suffix}");
        assert_eq!(call(m, &p, Some("old"), &v).await.status(), 412);
        assert_eq!(
            call(m, &p, member().await["revision"].as_str(), &v)
                .await
                .status(),
            204,
            "{p}"
        );
    }
    assert_eq!(
        call(
            "PATCH",
            &path,
            g["revision"].as_str(),
            &json!({"name":"Help","profile":null})
        )
        .await
        .status(),
        204
    );
    assert_eq!(
        call("DELETE", &path, g["revision"].as_str(), &json!({}))
            .await
            .status(),
        412
    );
    let list = get("groups").await;
    let updated = list["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == g["id"])
        .unwrap();
    assert_eq!(
        call("DELETE", &path, updated["revision"].as_str(), &json!({}))
            .await
            .status(),
        204
    );
    let admin = &groups["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["admin"] == true)
        .unwrap()["id"];
    assert_eq!(
        reason(
            "POST",
            "groups",
            None,
            &json!({"name":"Ops","profile":admin})
        )
        .await,
        "admin-group"
    );
    assert_eq!(
        reason("POST", "members", None, &json!({"other":true})).await,
        "invalid"
    );
    let token = e.token_a(&e.sender_a).await;
    let (status,_,_)=e.call("UserAuthorization_CreateUserAuthorization",axum::http::Method::POST,&common::account_path(e.a.id,&format!("/users/{}/authorization",e.sender_a.id)),Some(&token),Some(&json!({"agentUser":{"userId":e.admin_a.id},"permission":"Manage","startDate":"2040-01-01T00:00:00Z"}))).await;
    assert_eq!(status, 201);
    let grants = get("grants").await;
    assert_eq!(grants["total"], 1);
    let g = &grants["grants"][0];
    for (key, user) in [("principal", &e.sender_a), ("agent", &e.admin_a)] {
        assert_eq!(
            g[key],
            json!({"id":user.id,"name":user.name,"email":user.email})
        );
    }
    let path = format!("grants/{}", g["id"].as_str().unwrap());
    assert_eq!(
        call("DELETE", &path, Some("old"), &json!({}))
            .await
            .status(),
        412
    );
    assert_eq!(
        call("DELETE", &path, g["revision"].as_str(), &json!({}))
            .await
            .status(),
        204
    );
    assert_eq!(get("grants").await["total"], 0);
    let mut tx = e.store.begin().await.unwrap();
    let changes = tx.account_changes(e.a.id).await.unwrap();
    let actions: Vec<_> = changes.iter().map(|(_, c)| c.action.as_str()).collect();
    assert!(
        actions.ends_with(&[
            "group.create",
            "user.invite",
            "user.update",
            "user.update",
            "user.update",
            "user.close",
            "user.update",
            "group.update",
            "group.delete",
            "authorization.create",
            "authorization.delete"
        ]),
        "{actions:?}"
    );
    let mut disabled = e.admin_a.clone();
    disabled.status = signxline_store::UserStatus::Disabled;
    tx.upsert_user(&disabled).await.unwrap();
    tx.commit().await.unwrap();
    let rows = get("members").await;
    for (id, why) in [(e.admin_a.id, "disabled"), (e.sender_a.id, "last-admin")] {
        let rev = rows["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["id"] == id.to_string())
            .unwrap()["revision"]
            .as_str();
        assert_eq!(
            reason("POST", &format!("members/{id}/close"), rev, &json!({})).await,
            why
        );
    }
}

async fn console_members_race() {
    let mut e = env().await;
    e.add_member(e.sender_a.id, e.a.id, Builtin::Admin).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    std::mem::swap(&mut e.sender_a, &mut e.admin_a);
    let (d, t) = signed_in(&e, &app).await;
    let page: Value = serde_json::from_str(
        &body(write(&app, &c, &s, "GET", "members", None, &json!({})).await).await,
    )
    .unwrap();
    let close = async |cookie: &str, session: &Value, id: signxline_core::UserId| {
        let rev = page["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["id"] == id.to_string())
            .unwrap()["revision"]
            .as_str();
        write(
            &app,
            cookie,
            session,
            "POST",
            &format!("members/{id}/close"),
            rev,
            &json!({}),
        )
        .await
        .status()
    };
    let (x, y) = tokio::join!(close(&c, &s, e.sender_a.id), close(&d, &t, e.admin_a.id));
    assert_ne!(x == 204, y == 204, "{x} {y}");
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.a.id).await.unwrap();
    assert_eq!(tx.active_admins(&lock).await.unwrap(), 1);
}
async fn console_members_limits() {
    let e = env().await;
    e.add_member(e.sender_a.id, e.a.id, Builtin::Admin).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let read = async |path: &str| -> Value {
        serde_json::from_str(&body(write(&app, &c, &s, "GET", path, None, &json!({})).await).await)
            .unwrap()
    };
    let p = read("groups").await["profiles"][0]["id"].clone();
    let invite = json!({"name":"New","email":"new@example.org","profile":p,"groups":[]});
    let refused = async || -> Value {
        member_reason(write(&app, &c, &s, "POST", "members", None, &invite).await).await
    };
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.a.id).await.unwrap();
    tx.set_quota(&lock, "users", Some(Some(2))).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(refused().await, "seats");
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.a.id).await.unwrap();
    tx.set_quota(&lock, "users", None).await.unwrap();
    tx.set_suspension(
        &lock,
        Some(&signxline_store::Suspension {
            level: signxline_store::SuspensionLevel::Sending,
            reason: "test".into(),
            since: e.clock.now(),
        }),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(read("members").await["total"], 2);
    assert_eq!(refused().await, "suspended");
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.a.id).await.unwrap();
    tx.set_suspension(&lock, None).await.unwrap();
    tx.commit().await.unwrap();
    let token = e.token_a(&e.admin_a).await;
    for batch in 0..2 {
        let rows=(0..500).map(|i|json!({"userName":format!("Guest {batch}-{i:03}"),"email":format!("g{batch}-{i}@example.org")})).collect::<Vec<_>>();
        let (status, _, _) = e
            .call(
                "Users_PostUsers",
                axum::http::Method::POST,
                &common::account_path(e.a.id, "/users"),
                Some(&token),
                Some(&json!({"newUsers":rows})),
            )
            .await;
        assert_eq!(status, 201);
    }
    assert_eq!(refused().await, "mails");
    let page = read("members?status=ActivationSent&search=Guest&offset=50").await;
    assert_eq!(page["total"], 1000);
    assert_eq!(page["members"][0]["name"], "Guest 0-050");
    assert_eq!(page["members"].as_array().unwrap().len(), 50);
}

async fn console_members_grants() {
    let e = env().await;
    e.add_member(e.sender_a.id, e.a.id, Builtin::Admin).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let mut people = vec![e.sender_a.id, e.admin_a.id];
    for i in 0..6 {
        let id = e
            .add_user("Agent", &format!("agent{i}@example.org"))
            .await
            .id;
        e.add_member(id, e.a.id, Builtin::Sender).await;
        people.push(id);
    }
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.a.id).await.unwrap();
    let mut ids = vec![];
    for principal in &people {
        for agent in &people {
            if principal == agent {
                continue;
            }
            let grant = signxline_store::Authorization {
                id: signxline_core::UserId::new().to_string(),
                principal: principal.to_string(),
                agent: agent.to_string(),
                permission: "send".into(),
                start: None,
                end: Some(e.clock.now() - Duration::days(1)),
                task_type: None,
                task_source: None,
            };
            tx.save_authorization(&lock, &grant, false).await.unwrap();
            ids.push(grant.id);
        }
    }
    tx.commit().await.unwrap();
    ids.sort();
    for offset in [0, 50, 56] {
        let response = write(
            &app,
            &c,
            &s,
            "GET",
            &format!("grants?offset={offset}"),
            None,
            &json!({}),
        )
        .await;
        let page: Value = serde_json::from_str(&body(response).await).unwrap();
        assert_eq!(page["total"], ids.len());
        let rows = page["grants"].as_array().unwrap();
        assert_eq!(rows.len(), 50.min(ids.len() - offset));
        for (row, id) in rows.iter().zip(&ids[offset..]) {
            assert_eq!(row["id"], *id);
            assert!(row["end"].is_string());
        }
    }
}

/// The operator's page: who may open it, and what it changes.
async fn console_operator() {
    let e = env().await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let accounts = "/console/api/operator/accounts";
    let other = e.b.id;
    let at = format!("operator/accounts/{other}");
    let read = async |path: &str| send(&app, path, &c, None, Some(&s)).await;
    let call = async |method: &str, rest: &str, v: Value| {
        write(&app, &c, &s, method, &format!("{at}{rest}"), None, &v).await
    };
    let parsed = async |r: Response| -> Value { serde_json::from_str(&body(r).await).unwrap() };
    let rights = async || parsed(send(&app, "/console/api/session", &c, None, None).await).await;
    let operates = |s: &Value| s["rights"].as_array().unwrap().contains(&json!("operator"));
    let suspend = json!({"level":"all","reason":" Fraud report "});

    // An account's admin is no operator, not even for the own account.
    e.add_member(e.sender_a.id, e.a.id, Builtin::Admin).await;
    assert!(!operates(&rights().await));
    for path in [accounts.to_owned(), format!("{accounts}/{}", e.a.id)] {
        assert_eq!(read(&path).await.status(), 403);
    }
    assert_eq!(
        call("PUT", "/suspension", suspend.clone()).await.status(),
        403
    );
    assert_eq!(
        call("PUT", "/limits", json!({"users":1})).await.status(),
        403
    );
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.suspension(other).await.unwrap().is_none());
    assert!(tx.account_limits(other).await.unwrap().is_empty());
    let now = e.clock.now();
    assert!(tx.set_operator(e.sender_a.id, Some(now)).await.unwrap());
    tx.commit().await.unwrap();
    assert!(operates(&rights().await));

    let all = parsed(read(accounts).await).await;
    assert_eq!(all["total"], 2);
    let found = parsed(read(&format!("{accounts}?search={other}")).await).await;
    assert_eq!(found["accounts"][0]["id"], json!(other));
    assert_eq!(found["accounts"][0]["suspended"], Value::Null);
    for query in ["offset=-1", "search=%00", "other=1", "suspended=maybe"] {
        let r = read(&format!("{accounts}?{query}")).await;
        assert_eq!(r.status(), 400, "{query}");
    }

    let changes = json!({"users":5,"storage_mib":"unlimited","api_calls_per_hour":"default"});
    let shown = parsed(call("PUT", "/limits", changes).await).await;
    let own = |v: &Value, field: &str| {
        let limits = v["limits"].as_array().unwrap();
        limits.iter().find(|l| l["field"] == field).unwrap()["own"].clone()
    };
    assert_eq!(own(&shown, "users"), 5);
    assert_eq!(own(&shown, "storage_mib"), "unlimited");
    assert_eq!(own(&shown, "api_calls_per_hour"), Value::Null);
    let shown = parsed(call("PUT", "/limits", json!({"storage_mib":"default"})).await).await;
    assert_eq!(own(&shown, "users"), 5);
    assert_eq!(own(&shown, "storage_mib"), Value::Null);
    for bad in [
        json!({"seats":1}),
        json!({"users":-1}),
        json!({"users":1.5}),
        json!({"users":4294967296u64}),
        json!({"users":null}),
        json!({"users":1,"storage_mib":"none"}),
    ] {
        assert_eq!(call("PUT", "/limits", bad).await.status(), 400);
    }
    // Nothing of a refused change stays, and the same value again is no change.
    assert_eq!(
        call("PUT", "/limits", json!({"users":5})).await.status(),
        200
    );

    let none = json!({"level":"all","reason":"  "});
    assert_eq!(call("PUT", "/suspension", none).await.status(), 400);
    let shown = parsed(call("PUT", "/suspension", suspend.clone()).await).await;
    assert_eq!(shown["suspension"]["level"], "all");
    assert_eq!(shown["suspension"]["reason"], "Fraud report");
    let held = parsed(read(&format!("{accounts}?suspended=true")).await).await;
    assert_eq!(held["total"], 1);
    assert_eq!(held["accounts"][0]["suspended"], "all");
    for _ in 0..2 {
        let shown = parsed(call("DELETE", "/suspension", json!({})).await).await;
        assert_eq!(shown["suspension"], Value::Null);
    }
    let changes = "SELECT (SELECT count(*) FROM account_change WHERE action='account.quota' AND actor_user_id IS NOT NULL),
        (SELECT count(*) FROM account_change WHERE action='account.suspend' AND actor_user_id IS NOT NULL),
        (SELECT count(*) FROM account_change WHERE action='account.resume' AND actor_user_id IS NOT NULL)";
    assert_eq!(query_counts(&e, changes).await, (2, 1, 1));

    let missing = format!(
        "operator/accounts/{}/limits",
        signxline_core::AccountId::new()
    );
    let r = write(&app, &c, &s, "PUT", &missing, None, &json!({"users":1})).await;
    assert_eq!(r.status(), 404);
    let mut forged = s.clone();
    forged["csrf"] = json!("other");
    let path = format!("{at}/limits");
    let r = write(&app, &c, &forged, "PUT", &path, None, &json!({"users":9})).await;
    assert_eq!(r.status(), 403);
    forged = s.clone();
    forged["scope"] = json!("other");
    assert_eq!(
        send(&app, accounts, &c, None, Some(&forged)).await.status(),
        403
    );

    // Nor is a login that a customer controls.
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.b.id).await.unwrap();
    let provider = signxline_store::AccountProvider {
        account: e.b.id,
        name: "Acme".into(),
        issuer: "https://login.example.test".into(),
        client_id: "signxline".into(),
        client_secret: signxline_core::SealedSecret {
            kek_id: "k".into(),
            sealed: vec![1],
        },
        secret_in_body: false,
        required: false,
        domains: vec![signxline_store::email_domain(&e.sender_a.email)],
        revision: uuid::Uuid::new_v4(),
    };
    assert!(tx.set_account_provider(&lock, &provider).await.unwrap());
    tx.commit().await.unwrap();
    let r = read(accounts).await;
    assert_eq!(r.status(), 403);
    let text = to_bytes(r.into_body(), 4096).await.unwrap();
    let text: Value = serde_json::from_slice(&text).unwrap();
    assert_eq!(text["reason"], "organisation");
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.b.id).await.unwrap();
    assert!(tx.delete_account_provider(&lock).await.unwrap());
    tx.commit().await.unwrap();

    // A password alone isn't enough. The page says why.
    let mut tx = e.store.begin().await.unwrap();
    let mut user = e.sender_a.clone();
    user.password_hash =
        Some(signxline_oauth::password::hash_password(&Secret("passphrase".into())).unwrap());
    tx.upsert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
    let r = read(accounts).await;
    assert_eq!(r.status(), 403);
    let text = to_bytes(r.into_body(), 4096).await.unwrap();
    let text: Value = serde_json::from_slice(&text).unwrap();
    assert_eq!(text["reason"], "second_factor");
    assert_eq!(call("PUT", "/suspension", suspend).await.status(), 403);

    // It needs no account, and ends at once.
    user.password_hash = None;
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    for m in tx.memberships_for_user(user.id).await.unwrap() {
        tx.delete_membership(m.user_id, m.account_id).await.unwrap();
    }
    tx.commit().await.unwrap();
    assert_eq!(read(accounts).await.status(), 200);
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.set_operator(user.id, None).await.unwrap());
    tx.commit().await.unwrap();
    assert_eq!(read(accounts).await.status(), 403);
    assert!(!operates(&rights().await));
}

/// An account's admin makes, lists and removes its keys. The operator's are
/// only shown, and other accounts' aren't there.
async fn console_keys() {
    let e = env().await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let call = async |method: &str, path: &str, v: Value| {
        write(&app, &c, &s, method, path, None, &v).await
    };
    let read = async |r: Response| -> Value { serde_json::from_str(&body(r).await).unwrap() };
    let list = async || read(send(&app, "/console/api/keys", &c, None, Some(&s)).await).await;
    let uris = ["https://app.example.test/cb"];
    let new = json!({"name":" Shop ","redirectUris":uris,"scopes":["impersonation","signature"]});
    for role in [Builtin::Viewer, Builtin::Sender] {
        e.add_member(e.sender_a.id, e.a.id, role).await;
        let session = read(send(&app, "/console/api/session", &c, None, None).await).await;
        assert!(
            !session["rights"]
                .as_array()
                .unwrap()
                .contains(&json!("keys"))
        );
        let r = send(&app, "/console/api/keys", &c, None, Some(&s)).await;
        assert_eq!(r.status(), 403);
        assert_eq!(call("POST", "keys", new.clone()).await.status(), 403);
    }
    let operator = e.integration_key().await;
    e.add_member(e.sender_a.id, e.a.id, Builtin::Admin).await;
    let session = read(send(&app, "/console/api/session", &c, None, None).await).await;
    assert!(
        session["rights"]
            .as_array()
            .unwrap()
            .contains(&json!("keys"))
    );

    let made = read(call("POST", "keys", new).await).await;
    let id = made["id"].as_str().unwrap().to_owned();
    let of = |rest: &str| format!("keys/{id}{rest}");
    let secret = read(call("POST", &of("/secrets"), json!({})).await).await;
    let pem = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).unwrap();
    use aws_lc_rs::{encoding::AsDer, signature::KeyPair};
    use base64::Engine;
    let der = pem.public_key().as_der().unwrap();
    let der = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    let pem = format!("-----BEGIN PUBLIC KEY-----\n{der}\n-----END PUBLIC KEY-----\n");
    let rsa = read(call("POST", &of("/rsa"), json!({"pem":pem})).await).await;

    let got = list().await;
    let keys = got["keys"].as_array().unwrap();
    assert_eq!(keys.len(), 2);
    let find = |id: &str| keys.iter().find(|k| k["id"] == id).unwrap();
    assert_eq!(find(&operator.to_string())["operator"], true);
    let own = find(&id);
    assert_eq!(own["operator"], false);
    assert_eq!(own["name"], "Shop");
    assert_eq!(own["redirectUris"], json!(uris));
    assert_eq!(own["scopes"], json!(["signature", "impersonation"]));
    assert_eq!(own["secrets"][0]["id"], secret["id"]);
    assert_eq!(own["rsa"][0]["id"], rsa["id"]);
    let value = secret["secret"].as_str().unwrap();
    assert!(!got.to_string().contains(value));

    let mut tx = e.store.begin().await.unwrap();
    let row = tx
        .get_integration_key(id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert!(row.members_only && row.account_id == e.a.id);
    let hashes = tx.client_secret_hashes(row.id).await.unwrap();
    assert_eq!(hashes[0].1, random::hash(value));
    // A key of another account.
    let foreign = signxline_core::IntegrationKeyId::new();
    tx.insert_integration_key(&signxline_store::IntegrationKey {
        id: foreign,
        account_id: e.b.id,
        ..row
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();

    for (key, status) in [(operator, 403), (foreign, 404)] {
        for (method, rest) in [("DELETE", ""), ("POST", "/secrets"), ("POST", "/rsa")] {
            let r = call(method, &format!("keys/{key}{rest}"), json!({"pem":pem})).await;
            assert_eq!(r.status(), status, "{method} {rest}");
        }
    }
    for (kind, made) in [("secrets", &secret), ("rsa", &rsa)] {
        let path = of(&format!("/{kind}/{}", made["id"].as_str().unwrap()));
        assert_eq!(call("DELETE", &path, json!({})).await.status(), 200);
        assert_eq!(call("DELETE", &path, json!({})).await.status(), 404);
    }
    assert_eq!(call("DELETE", &of(""), json!({})).await.status(), 200);
    assert_eq!(call("DELETE", &of(""), json!({})).await.status(), 404);
    assert_eq!(list().await["keys"].as_array().unwrap().len(), 1);

    let mut tx = e.store.begin().await.unwrap();
    let changes = tx.account_changes(e.a.id).await.unwrap();
    let mut log: Vec<_> = changes
        .iter()
        .filter_map(|(_, c)| c.action.strip_prefix("integration_key."))
        .collect();
    log.sort_unstable();
    let all = [
        "add",
        "remove",
        "rsa_add",
        "rsa_remove",
        "secret_add",
        "secret_remove",
    ];
    assert_eq!(log, all);
    for (_, c) in changes
        .iter()
        .filter(|(_, c)| c.action.starts_with("integration_key."))
    {
        assert_eq!(c.actor.as_ref().unwrap().0, e.sender_a.id);
        assert!(!c.details.to_string().contains(value));
    }
}

async fn console_keys_limits() {
    let e = env().await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    e.add_member(e.sender_a.id, e.a.id, Builtin::Admin).await;
    let call = async |path: &str, v: Value| -> (u16, Value) {
        let r = write(&app, &c, &s, "POST", path, None, &v).await;
        let status = r.status().as_u16();
        let bytes = to_bytes(r.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    };
    let new = |name: &str, uris: Value, scopes: Value| json!({"name":name,"redirectUris":uris,"scopes":scopes});
    let ok = json!(["signature"]);
    for (what, v) in [
        ("name", new(" ", json!([]), ok.clone())),
        ("name", new(&"x".repeat(101), json!([]), ok.clone())),
        ("name", new("a\u{202e}b", json!([]), ok.clone())),
        (
            "uri",
            new("a", json!(["http://app.example.test/"]), ok.clone()),
        ),
        (
            "uri",
            new("a", json!(["https://app.example.test/#x"]), ok.clone()),
        ),
        ("scope", new("a", json!([]), json!([]))),
        ("scope", new("a", json!([]), json!(["admin"]))),
    ] {
        let (status, answer) = call("keys", v).await;
        assert_eq!(
            (status, answer["reason"].as_str()),
            (400, Some(what)),
            "{answer}"
        );
        assert_eq!(what == "uri", answer["detail"] != "", "{answer}");
    }
    let mut id = String::new();
    for n in 0..51 {
        let (status, answer) = call("keys", new(&format!("k{n}"), json!([]), ok.clone())).await;
        if n < 50 {
            assert_eq!(status, 200, "{answer}");
            id = answer["id"].as_str().unwrap().into();
        } else {
            assert_eq!((status, answer["reason"].as_str()), (400, Some("limit")));
        }
    }
    for n in 0..6 {
        let (status, answer) = call(&format!("keys/{id}/secrets"), json!({})).await;
        assert_eq!(status, if n < 5 { 200 } else { 400 }, "{answer}");
    }
    let pem = "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----";
    let (status, answer) = call(&format!("keys/{id}/rsa"), json!({"pem":pem})).await;
    assert_eq!((status, answer["reason"].as_str()), (400, Some("rsa")));
    assert!(answer["detail"].as_str().unwrap().contains("private key"));
}

async fn console_group_brands() {
    let e = env().await;
    e.add_member(e.sender_a.id, e.a.id, Builtin::Admin).await;
    let app = routes(&e);
    let (c, s) = signed_in(&e, &app).await;
    let call = async |method: &str, path: &str, rev: Option<&str>, v: &Value| {
        write(&app, &c, &s, method, path, rev, v).await.status()
    };
    let list = async || -> Value {
        let path = format!("{}/groups", base(&s));
        let r = send(&app, &path, &c, None, Some(&s)).await;
        serde_json::from_str(&body(r).await).unwrap()
    };
    let group = |of: &Value, kind: &str| -> Value {
        let all = of["groups"].as_array().unwrap();
        all.iter().find(|g| g["kind"] == kind).unwrap().clone()
    };
    for name in ["Open", "North"] {
        assert_eq!(
            call("POST", "brands", None, &json!({"brandName":name})).await,
            200
        );
    }
    let brands = list().await["brands"].clone();
    let id = |name: &str| -> Value {
        let all = brands.as_array().unwrap();
        all.iter().find(|b| b["name"] == name).unwrap()["id"].clone()
    };
    let (open, north) = (id("Open"), id("North"));

    let new = json!({"name":"Team","brands":[north]});
    assert_eq!(call("POST", "groups", None, &new).await, 204);
    let old = group(&list().await, "custom");
    assert_eq!(old["brands"], json!([north]));
    let path = format!("groups/{}", old["id"]);
    let revision = old["revision"].as_str();
    for bad in [json!(["x"]), json!([e.a.id])] {
        let refused = call("PATCH", &path, revision, &json!({"brands":bad})).await;
        assert_eq!(refused, 400);
    }
    // The rest stays when only the brands change, and the other way round.
    let both = json!({"brands":[north,open]});
    assert_eq!(call("PATCH", &path, revision, &both).await, 204);
    assert_eq!(call("PATCH", &path, revision, &both).await, 412);
    let now = group(&list().await, "custom");
    assert_eq!(now["name"], "Team");
    let renamed = json!({"name":"Crew"});
    assert_eq!(
        call("PATCH", &path, now["revision"].as_str(), &renamed).await,
        204
    );
    let now = group(&list().await, "custom");
    assert_eq!(now["brands"].as_array().unwrap().len(), 2);
    let only = json!({"brands":[north]});
    assert_eq!(
        call("PATCH", &path, now["revision"].as_str(), &only).await,
        204
    );
    let now = group(&list().await, "custom");
    assert_eq!(
        (&now["name"], &now["brands"]),
        (&json!("Crew"), &json!([north]))
    );

    // Somebody outside the group is offered only the other brand.
    let token = e.token_a(&e.sender_a).await;
    let draft = json!({"status":"created","documents":[common::inline_doc(1,&common::pdf::letter_hello())]});
    let draft = e.create_envelope(&token, &draft).await;
    let snap = console_snapshot(&app, &c, &s, draft).await;
    assert_eq!(snap["brands"], json!([{"id":open,"name":"Open"}]));
    let choose = json!({"edits":[{"op":"setBrand","value":north}]});
    let path = format!("envelopes/{draft}");
    assert_eq!(call("PATCH", &path, Some("1"), &choose).await, 412);
}
