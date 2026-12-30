mod common;
use axum::http::Method;
use common::{Env, account_path, env, on_both_databases, on_postgres};
use serde_json::{Value, json};
on_both_databases! {signup_answers,signup_twice,signup_invited,signup_limits,invalid_text, reopen_form, simultaneous_invitations, old_mail, known_and_new_addresses_look_the_same,the_link_works_once,expired,replaced,five_wrong_codes,passwords_follow_this_account_and_active_ones,someone_with_a_password_signs_in,a_disabled_user, the_old_id_still_works, #[tracing_test::traced_test] no_secret_in_the_logs, works_without_mail, batch_limits,}
async fn invite(e: &Env, rows: Value) -> Value {
    let t = e.token_a(&e.admin_a).await;
    let (s, _, v) = e
        .call(
            "Users_PostUsers",
            Method::POST,
            &account_path(e.a.id, "/users"),
            Some(&t),
            Some(&json!({"newUsers":rows})),
        )
        .await;
    assert_eq!(s.as_u16(), 201, "{v}");
    v["newUsers"].clone()
}
async fn known_and_new_addresses_look_the_same() {
    let e = env().await;
    e.add_user("Private", "known@example.org").await;
    let rows = json!([{"userName":"Guest","email":"known@example.org"},{"userName":"Guest","email":"fresh@example.org"}]);
    let v = invite(&e, rows.clone()).await;
    for i in 0..2 {
        assert_eq!(
            v[i],
            json!({"userName":"Guest","email":rows[i]["email"],"userStatus":"ActivationSent","userId":v[i]["userId"]})
        );
    }
    assert_ne!(v[0]["userId"], v[1]["userId"]);
    let errors = invite(&e, rows).await;
    assert_eq!(errors[0], errors[1]);
    assert_eq!(
        errors[0]["errorDetails"]["errorCode"],
        "USER_ALREADY_EXISTS_IN_ACCOUNT"
    );
}

use axum::{
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{Request, header},
};
use signxline_core::{Secret, UserId, rights::Builtin};
use signxline_oauth::{activate, password, random};
use signxline_store::{LoginSession, UserStatus};
use time::Duration;
use tower::ServiceExt;

const EMAIL: &str = "guest@example.org";
const PASS: &str = "Private2!password";
async fn issue(e: &Env) -> String {
    let v = invite(e, json!([{"userName":"Guest","email":EMAIL}])).await;
    v[0]["userId"].as_str().unwrap().into()
}
async fn links(e: &Env) -> Vec<String> {
    let sql = "SELECT payload FROM job WHERE kind='invite_user'";
    let rows: Vec<sqlx::types::Json<Value>> =
        if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
            let pool = sqlx::PgPool::connect(&url).await.unwrap();
            let rows = sqlx::query_scalar(sql).fetch_all(&pool).await.unwrap();
            pool.close().await;
            rows
        } else {
            let url = format!(
                "sqlite://{}",
                e.blob_dir.parent().unwrap().join("db.sqlite").display()
            );
            let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
            let rows = sqlx::query_scalar(sql).fetch_all(&pool).await.unwrap();
            pool.close().await;
            rows
        };
    rows.into_iter()
        .map(|v| {
            let link = activate::token(&e.ring, v["nonce"].as_str().unwrap());
            assert!(!v.to_string().contains(link.expose()));
            link.expose().into()
        })
        .collect()
}

async fn page(e: &Env, cookie: &str, body: &[(&str, &str)]) -> (String, String) {
    let (_, set, html) = oauth_page(e, "/oauth/activate", cookie, body).await;
    (set, html)
}
async fn oauth_page(
    e: &Env,
    path: &str,
    cookie: &str,
    body: &[(&str, &str)],
) -> (
    (axum::http::StatusCode, axum::http::HeaderMap),
    String,
    String,
) {
    let data = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(body.iter().copied())
        .finish();
    let req = Request::builder()
        .uri(path)
        .method(if body.is_empty() { "GET" } else { "POST" })
        .header(header::HOST, common::OAUTH_HOST)
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .extension(ConnectInfo(
            "127.0.0.1:2345".parse::<std::net::SocketAddr>().unwrap(),
        ))
        .body(Body::from(data))
        .unwrap();
    let res = signxline_oauth::router(e.oauth.clone())
        .oneshot(req)
        .await
        .unwrap();
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(res.headers()[header::REFERRER_POLICY], "no-referrer");
    let set = res
        .headers()
        .get(header::SET_COOKIE)
        .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_owned())
        .unwrap_or_default();
    (
        (res.status(), res.headers().clone()),
        set,
        String::from_utf8(to_bytes(res.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap(),
    )
}
fn csrf(html: &str) -> &str {
    html.split("name=\"csrf\" value=\"")
        .nth(1)
        .expect("csrf field")
        .split('"')
        .next()
        .unwrap()
}
struct Review {
    cookie: String,
    html: String,
    link: String,
}
async fn review(e: &Env, link: &str, session: &str) -> Review {
    let (mut cookie, start) = page(e, "", &[]).await;
    cookie.push_str(session);
    let (_, html) = page(e, &cookie, &[("link", link), ("csrf", csrf(&start))]).await;
    Review {
        cookie,
        html,
        link: link.into(),
    }
}
impl Review {
    async fn accept(&self, e: &Env, pass: &str, code: &str) -> String {
        page(
            e,
            &self.cookie,
            &[
                ("link", &self.link),
                ("csrf", csrf(&self.html)),
                ("accept", "true"),
                ("password", pass),
                ("code", code),
            ],
        )
        .await
        .1
    }
}
async fn the_link_works_once() {
    let e = env().await;
    issue(&e).await;
    let r = review(&e, &links(&e).await[0], "").await;
    assert!(r.html.contains("Choose a password"));
    let mut tx = e.store.begin().await.unwrap();
    tx.change_rights(e.a.id).await.unwrap();
    let (a, b, _) = tokio::join!(biased;r.accept(&e,PASS,""),r.accept(&e,PASS,""),tx.commit());
    assert_eq!(
        [a, b].iter().filter(|v| v.contains("have joined")).count(),
        1
    );
    assert!(
        review(&e, &r.link, "")
            .await
            .html
            .contains("no longer valid")
    );
}
async fn expired() {
    let e = env().await;
    issue(&e).await;
    let r = review(&e, &links(&e).await[0], "").await;
    e.clock.advance(Duration::days(7));
    assert!(r.accept(&e, PASS, "").await.contains("no longer valid"));
}
async fn update(e: &Env, id: &str, status: &str) -> Value {
    let t = e.token_a(&e.admin_a).await;
    let (op, m) = if status == "Closed" {
        ("Users_DeleteUsers", Method::DELETE)
    } else {
        ("Users_PutUsers", Method::PUT)
    };
    let (_, _, v) = e
        .call(
            op,
            m,
            &account_path(e.a.id, "/users"),
            Some(&t),
            Some(&json!({"users":[{"userId":id,"userStatus":status}]})),
        )
        .await;
    v["users"][0].clone()
}
async fn replaced() {
    let e = env().await;
    let id = issue(&e).await;
    let old = links(&e).await.remove(0);
    assert_eq!(
        update(&e, &id, "ActivationSent").await["userStatus"],
        "ActivationSent"
    );
    assert!(review(&e, &old, "").await.html.contains("no longer valid"));
    let next = links(&e).await.into_iter().find(|v| v != &old).unwrap();
    assert!(
        review(&e, &next, "")
            .await
            .html
            .contains("Choose a password")
    );
    assert_eq!(update(&e, &id, "Closed").await["userStatus"], "Closed");
    assert_eq!(
        update(&e, &id, "Active").await["userStatus"],
        "ActivationSent"
    );
    assert!(review(&e, &next, "").await.html.contains("no longer valid"));
    assert_eq!(links(&e).await.len(), 3);
}
async fn five_wrong_codes() {
    let e = env().await;
    invite(
        &e,
        json!([{"userName":"Guest","email":EMAIL,"activationAccessCode":"Secret99"}]),
    )
    .await;
    let r = review(&e, &links(&e).await[0], "").await;
    assert!(r.html.contains("Access code"));
    let mut tx = e.store.begin().await.unwrap();
    tx.change_rights(e.a.id).await.unwrap();
    let wrong = || r.accept(&e, PASS, "wrong");
    let (a, b, c, d, f, result) =
        tokio::join!(biased;wrong(),wrong(),wrong(),wrong(),wrong(),tx.commit());
    result.unwrap();
    let pages = [a, b, c, d, f];
    assert_eq!(
        pages
            .iter()
            .filter(|s| s.contains("Check your access code"))
            .count(),
        4
    );
    assert_eq!(
        pages
            .iter()
            .filter(|s| s.contains("no longer valid"))
            .count(),
        1
    );
    assert!(
        r.accept(&e, PASS, "Secret99")
            .await
            .contains("no longer valid")
    );
}
async fn passwords_follow_this_account_and_active_ones() {
    let e = env().await;
    let u = e.add_user("Guest", EMAIL).await;
    e.add_member(u.id, e.b.id, Builtin::Sender).await;
    let mut tx = e.store.begin().await.unwrap();
    for (a, level) in [(e.a.id, "medium"), (e.b.id, "strong")] {
        tx.lock_account_settings(a).await.unwrap();
        tx.set_account_settings(
            a,
            &json!({"version":1,"password":{"passwordStrengthType":level}}),
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    issue(&e).await;
    let r = review(&e, &links(&e).await[0], "").await;
    assert!(r.accept(&e, "short", "").await.contains("at least 7"));
    assert!(
        r.accept(&e, "LongEnough2", "")
            .await
            .contains("special character")
    );
    assert!(r.accept(&e, PASS, "").await.contains("have joined"));
}
async fn session(e: &Env, user_id: UserId) -> String {
    let cookie = random::token();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_login_session(&LoginSession {
        session_hash: random::hash(cookie.expose()),
        user_id,
        created_at: common::t0(),
        expires_at: common::t0() + Duration::hours(1),
        totp_passed: true,
        totp_failures: 0,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    format!("; signxline_session={}", cookie.expose())
}
async fn someone_with_a_password_signs_in() {
    let e = env().await;
    let mut u = e.add_user("Guest", EMAIL).await;
    u.password_hash = Some(password::hash_password(&Secret(PASS.into())).unwrap());
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_user(&u).await.unwrap();
    tx.commit().await.unwrap();
    issue(&e).await;
    let link = &links(&e).await[0];
    assert!(review(&e, link, "").await.html.contains("/console/login"));
    assert!(
        review(&e, link, &session(&e, e.admin_a.id).await)
            .await
            .html
            .contains("another address")
    );
    let r = review(&e, link, &session(&e, u.id).await).await;
    assert!(!r.html.contains("Choose a password"));
    assert!(r.accept(&e, "malicious", "").await.contains("have joined"));
    assert_eq!(
        e.store
            .begin()
            .await
            .unwrap()
            .get_user(u.id)
            .await
            .unwrap()
            .unwrap()
            .password_hash,
        u.password_hash
    );
}
async fn a_disabled_user() {
    let e = env().await;
    let mut u = e.add_user("Guest", EMAIL).await;
    u.status = UserStatus::Disabled;
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_user(&u).await.unwrap();
    tx.commit().await.unwrap();
    issue(&e).await;
    let link = &links(&e).await[0];
    assert!(review(&e, link, "").await.html.contains("cannot be used"));
    u.status = UserStatus::Active;
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_user(&u).await.unwrap();
    tx.commit().await.unwrap();
    assert!(
        review(&e, link, "")
            .await
            .accept(&e, PASS, "")
            .await
            .contains("have joined")
    );
}
async fn the_old_id_still_works() {
    let e = env().await;
    let id = issue(&e).await;
    assert!(
        review(&e, &links(&e).await[0], "")
            .await
            .accept(&e, PASS, "")
            .await
            .contains("have joined")
    );
    let actual = e
        .store
        .begin()
        .await
        .unwrap()
        .resolve_user(e.a.id, id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_ne!(id, actual.to_string());
    let token = e.token_a(&e.admin_a).await;
    let (_, _, groups) = e
        .call(
            "Groups_PostGroups",
            Method::POST,
            &account_path(e.a.id, "/groups"),
            Some(&token),
            Some(&json!({"groups":[{"groupName":"New colleagues"}]})),
        )
        .await;
    let group = groups["groups"][0]["groupId"].as_str().unwrap();
    for (operation, method, path, body) in [
        ("User_GetUser", Method::GET, format!("/users/{id}"), None),
        (
            "User_PutUser",
            Method::PUT,
            format!("/users/{actual}"),
            Some(json!({"userId":id,"userName":"Colleague"})),
        ),
        (
            "Groups_PutGroupUsers",
            Method::PUT,
            format!("/groups/{group}/users"),
            Some(json!({"users":[{"userId":id}]})),
        ),
        (
            "Users_GetUsers",
            Method::GET,
            format!("/users?group_id={group}"),
            None,
        ),
        (
            "Groups_DeleteGroupUsers",
            Method::DELETE,
            format!("/groups/{group}/users"),
            Some(json!({"users":[{"userId":id}]})),
        ),
    ] {
        let (status, _, answer) = e
            .call(
                operation,
                method,
                &account_path(e.a.id, &path),
                Some(&token),
                body.as_ref(),
            )
            .await;
        assert_eq!(status.as_u16(), 200, "{operation}: {answer}");
        let row = if operation.starts_with("User_") {
            &answer
        } else {
            &answer["users"][0]
        };
        assert_eq!(row["userId"], actual.to_string(), "{operation}: {answer}");
    }
    assert_eq!(
        update(&e, &id, "Closed").await["userId"],
        actual.to_string()
    );
}
async fn works_without_mail() {
    let e = env().await;
    let id = issue(&e).await;
    let token = random::token();
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.a.id).await.unwrap();
    assert!(
        tx.replace_link(
            &lock,
            id.parse().unwrap(),
            random::hash(token.expose()),
            common::t0()
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    assert!(
        review(&e, token.expose(), "")
            .await
            .accept(&e, PASS, "")
            .await
            .contains("have joined")
    );
}
async fn no_secret_in_the_logs() {
    let e = env().await;
    invite(
        &e,
        json!([{"userName":"Guest","email":EMAIL,"activationAccessCode":"PrivateCode"}]),
    )
    .await;
    let link = &links(&e).await[0];
    let r = review(&e, link, "").await;
    assert!(
        r.accept(&e, PASS, "privatecode")
            .await
            .contains("have joined")
    );
    let buf = tracing_test::internal::global_buf().lock().unwrap();
    let log = String::from_utf8_lossy(&buf);
    for secret in [PASS, link, "PrivateCode", "privatecode"] {
        assert!(!log.contains(secret))
    }
}
async fn batch_limits() {
    let e = env().await;
    let mixed = invite(
        &e,
        json!([
            {"userName":"Guest","email":"bad address"},
            {"userName":"   ","email":"test@example.org"},
            {"userName":"Guest","email":"test@example.org"},
            {"userName":"Guest","email":"Test@example.org"}
        ]),
    )
    .await;
    for i in [0, 1] {
        assert!(mixed[i]["errorDetails"].is_object());
    }
    assert_eq!(mixed[2]["userStatus"], "ActivationSent");
    assert_eq!(
        mixed[3]["errorDetails"]["errorCode"],
        "USER_ALREADY_EXISTS_IN_ACCOUNT"
    );
    e.clock.advance(Duration::hours(1));
    for batch in 0..2 {
        let v = invite(
            &e,
            Value::Array(
                (0..500)
                    .map(
                        |i| json!({"userName":"Guest","email":format!("g{batch}-{i}@example.org")}),
                    )
                    .collect(),
            ),
        )
        .await;
        assert_eq!(v.as_array().unwrap().len(), 500);
        assert_eq!(v[499]["userStatus"], "ActivationSent");
        assert_eq!(v[0]["userStatus"], "ActivationSent");
    }
    let v = invite(&e, json!([{"userName":"Guest","email":EMAIL}])).await;
    assert_eq!(v[0]["errorDetails"]["errorCode"], "RATE_LIMIT_EXCEEDED");
    e.clock.advance(Duration::hours(1));
    issue(&e).await;
}

async fn invalid_text() {
    let e = env().await;
    let rows=invite(&e,json!([{"userName":"Bad\0Name","email":"bad@example.org"},{"userName":"Guest","email":"bad\0@example.org"},{"userName":"Good","email":EMAIL}])).await;
    assert!(rows[0]["errorDetails"].is_object());
    assert!(rows[1]["errorDetails"].is_object());
    assert_eq!(rows[2]["userStatus"], "ActivationSent");
    assert_eq!(links(&e).await.len(), 1);
}
async fn reopen_form() {
    let e = env().await;
    issue(&e).await;
    let r = review(&e, &links(&e).await[0], "").await;
    let (cookie, _) = page(&e, &r.cookie, &[]).await;
    assert!(cookie.is_empty() || cookie == r.cookie);
    for c in ["", "signxline_activation=wrong"] {
        let (_, html) = page(&e, c, &[("link", &r.link), ("csrf", csrf(&r.html))]).await;
        assert!(html.contains("form has expired") && html.contains("Reopen"));
    }
    assert!(r.accept(&e, PASS, "").await.contains("have joined"));
}
async fn simultaneous_invitations() {
    let mut e = env().await;
    e.oauth = common::oauth_state(e.api.store.clone(), e.ring.clone(), e.clock.clone());
    issue(&e).await;
    e.add_member(e.admin_a.id, e.b.id, Builtin::Admin).await;
    let t = e.token(&e.admin_a, e.b.id, &["signature"]).await;
    let (s, _, v) = e
        .call(
            "Users_PostUsers",
            Method::POST,
            &account_path(e.b.id, "/users"),
            Some(&t),
            Some(&json!({"newUsers":[{"userName":"Other","email":EMAIL}]})),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let links = links(&e).await;
    let a = review(&e, &links[0], "").await;
    let b = review(&e, &links[1], "").await;
    let mut tx = e.store.begin().await.unwrap();
    for id in std::collections::BTreeSet::from([e.a.id, e.b.id]) {
        tx.change_rights(id).await.unwrap();
    }
    let other = "Other2!password";
    let (first, second, done) =
        tokio::join!(biased;a.accept(&e,PASS,""),b.accept(&e,other,""),tx.commit());
    done.unwrap();
    let (winner, loser, pass) = if first.contains("have joined") {
        (first, second, PASS)
    } else {
        (second, first, other)
    };
    assert!(winner.contains("have joined") && loser.contains("Sign in to join"));
    let mut tx = e.store.begin().await.unwrap();
    let u = tx.find_user_by_email(EMAIL).await.unwrap().unwrap();
    assert!(password::verify_password(
        &u.password_hash.clone().unwrap(),
        pass
    ));
    tx.rollback().await.unwrap();
    // SQLite serializes writers. Replay the losing form with both pre-insert reads stale.
    let losing_form = if pass == PASS { &b } else { &a };
    e.faults
        .missing_user_reads
        .store(2, std::sync::atomic::Ordering::SeqCst);
    assert!(
        losing_form
            .accept(&e, "Different2!password", "")
            .await
            .contains("Sign in to join")
    );
    let mut tx = e.store.begin().await.unwrap();
    let current = tx.find_user_by_email(EMAIL).await.unwrap().unwrap();
    assert_eq!(u.password_hash, current.password_hash);
}
async fn old_mail() {
    let e = env().await;
    issue(&e).await;
    let mut tx = e.store.begin().await.unwrap();
    tx.enqueue_job(signxline_store::NewJob {
        kind: "authorization_mail".into(),
        run_at: Some(common::t0()),
        ..Default::default()
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let finish = "UPDATE job SET status=CASE WHEN kind='invite_user' THEN 'done' ELSE 'failed' END WHERE kind IN ('invite_user','authorization_mail')";
    let count = "SELECT (SELECT count(*) FROM invitation_mail)+(SELECT count(*) FROM job WHERE kind IN ('invite_user','authorization_mail'))";
    macro_rules! check {
        ($pool:expr) => {{
            let pool = $pool;
            assert_eq!(
                sqlx::query(finish)
                    .execute(&pool)
                    .await
                    .unwrap()
                    .rows_affected(),
                2
            );
            for (before, n) in [(common::t0(), 3i64), (common::t0() + Duration::days(31), 0)] {
                let mut tx = e.store.begin().await.unwrap();
                tx.delete_finished_deliveries(before).await.unwrap();
                tx.commit().await.unwrap();
                let actual: i64 = sqlx::query_scalar(count).fetch_one(&pool).await.unwrap();
                assert_eq!(actual, n);
            }
            pool.close().await;
        }};
    }
    if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
        check!(sqlx::PgPool::connect(&url).await.unwrap());
    } else {
        check!(
            sqlx::SqlitePool::connect(&format!(
                "sqlite://{}",
                e.blob_dir.parent().unwrap().join("db.sqlite").display()
            ))
            .await
            .unwrap()
        );
    }
}

use signxline_oauth::signup;
const FINISH: &str = "/oauth/signup/finish";
async fn hosted() -> Env {
    let mut e = env().await;
    let mut state = common::oauth_state(e.store.clone(), e.ring.clone(), e.clock.clone());
    std::sync::Arc::get_mut(&mut state).unwrap().signup = signup::Config {
        enabled: true,
        per_day: 1,
        blocked_domains: vec!["blocked.test".into()],
        terms_url: Some("https://example.org/terms".parse().unwrap()),
        quotas: Some(signxline_core::quotas::Quotas {
            users: Some(3),
            ..Default::default()
        }),
    };
    e.oauth = state;
    e
}
async fn jobs(e: &Env, kind: &str) -> Vec<signxline_store::Job> {
    e.store
        .claim_jobs("test", &[kind], 20, std::time::Duration::from_secs(120))
        .await
        .unwrap()
}
async fn prepare(e: &Env, email: &str) {
    signup::prepare(&*e.store, &e.ring, &e.oauth.signup, email, common::t0())
        .await
        .unwrap();
}
async fn signup_answers() {
    let e = hosted().await;
    let mut disabled = e.add_user("Disabled", "disabled@example.org").await;
    disabled.status = UserStatus::Disabled;
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_user(&disabled).await.unwrap();
    tx.commit().await.unwrap();
    let path = "/oauth/signup";
    let (_, cookie, html) = oauth_page(&e, path, "", &[]).await;
    let mut previous = None;
    for _ in 0..3 {
        prepare(&e, EMAIL).await;
    }
    for email in [
        "fresh@example.org",
        &e.admin_a.email,
        "a@blocked.test",
        &disabled.email,
        EMAIL,
        "limited@example.org",
    ] {
        let (meta, _, answer) = oauth_page(
            &e,
            path,
            &cookie,
            &[("email", email), ("csrf", csrf(&html))],
        )
        .await;
        assert_eq!(meta.0, 200);
        assert!(answer.contains("Check your email"));
        let result = (meta, answer);
        if let Some(old) = previous.as_ref() {
            assert_eq!(old, &result)
        }
        previous = Some(result);
    }
    let requests = jobs(&e, signup::REQUEST).await;
    assert_eq!(requests.len(), 5);
    for job in requests {
        let (email, _) = signup::read_job(&e.ring, signup::REQUEST, &job.payload).unwrap();
        assert!(!job.payload.to_string().contains(&email));
        prepare(&e, &email).await;
        e.store
            .complete_job(job.id, job.lease.as_ref().unwrap())
            .await
            .unwrap();
        assert_eq!(
            e.store.get_job(job.id).await.unwrap().unwrap().payload,
            json!({})
        );
    }
    let mails = jobs(&e, signup::MAIL).await;
    assert_eq!(mails.len(), 5);
    let mut known = 0;
    for job in mails {
        let (email, token) = signup::read_job(&e.ring, signup::MAIL, &job.payload).unwrap();
        if let Some(t) = token {
            assert!(email == EMAIL || email == "fresh@example.org");
            assert!(!job.payload.to_string().contains(t.expose()));
        } else {
            assert_eq!(email, e.admin_a.email);
            known += 1
        }
        e.store
            .fail_job(job.id, job.lease.as_ref().unwrap(), "failed", true)
            .await
            .unwrap();
        assert_eq!(
            e.store.get_job(job.id).await.unwrap().unwrap().payload,
            json!({})
        );
    }
    assert_eq!(known, 1);
    for i in 0..6 {
        prepare(&e, &format!("new{i}@example.org")).await;
    }
    assert_eq!(jobs(&e, signup::MAIL).await.len(), 5);
}
async fn signup_form(e: &Env) -> Review {
    prepare(e, EMAIL).await;
    let job = jobs(e, signup::MAIL).await.pop().unwrap();
    let link = signup::read_job(&e.ring, signup::MAIL, &job.payload)
        .unwrap()
        .1
        .unwrap();
    let (_, cookie, start) = oauth_page(e, FINISH, "", &[]).await;
    let (_, _, bad) = oauth_page(
        e,
        FINISH,
        &cookie,
        &[
            ("csrf", csrf(&start)),
            ("link", &format!("{}x", link.expose())),
        ],
    )
    .await;
    assert!(bad.contains("no longer valid"));
    let (_, _, html) = oauth_page(
        e,
        FINISH,
        &cookie,
        &[("csrf", csrf(&start)), ("link", link.expose())],
    )
    .await;
    assert!(html.contains("Read the terms"));
    Review {
        cookie,
        html,
        link: link.expose().into(),
    }
}
impl Review {
    async fn create(&self, e: &Env, terms: &str) -> String {
        oauth_page(
            e,
            FINISH,
            &self.cookie,
            &[
                ("link", &self.link),
                ("csrf", csrf(&self.html)),
                ("create", "true"),
                ("terms", terms),
                ("name", "Ada"),
                ("account", "Test"),
                ("password", PASS),
            ],
        )
        .await
        .2
    }
}
async fn signup_twice() {
    let e = hosted().await;
    issue(&e).await;
    let form = signup_form(&e).await;
    assert!(
        form.create(&e, "false")
            .await
            .contains("Agree to the terms")
    );
    let (a, b) = tokio::join!(form.create(&e, "true"), form.create(&e, "true"));
    assert_eq!(
        [&a, &b]
            .iter()
            .filter(|s| s.contains("account is ready"))
            .count(),
        1,
        "{a} {b}"
    );
    assert!(a.contains("already have") || b.contains("already have"));
    assert!(form.create(&e, "true").await.contains("already have"));
    let mut tx = e.store.begin().await.unwrap();
    let u = tx.find_user_by_email(EMAIL).await.unwrap().unwrap();
    let memberships = tx.memberships_for_user(u.id).await.unwrap();
    assert_eq!(memberships.len(), 1);
    let m = &memberships[0];
    assert!(m.is_default);
    assert_eq!(m.profile, Builtin::Admin.into());
    let changes = tx.account_changes(m.account_id).await.unwrap();
    assert_eq!(changes.len(), 1);
    let change = &changes[0].1;
    assert_eq!(change.action, "account.signup");
    assert_eq!(change.actor.as_ref().unwrap().0, u.id);
    assert_eq!(change.at, common::t0());
    assert_eq!(change.client_ip.as_deref(), Some("127.0.0.1"));
    assert_eq!(change.details["terms_url"], "https://example.org/terms");
    assert_eq!(
        tx.account_limits(m.account_id).await.unwrap()["users"],
        Some(3)
    );
    tx.rollback().await.unwrap();
    let r = review(&e, &links(&e).await[0], &session(&e, u.id).await).await;
    assert!(r.accept(&e, "", "").await.contains("have joined"));
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.memberships_for_user(u.id)
            .await
            .unwrap()
            .iter()
            .any(|n| n.account_id == m.account_id && n.is_default)
    );
}
async fn signup_invited() {
    let e = hosted().await;
    let form = signup_form(&e).await;
    issue(&e).await;
    let r = review(&e, &links(&e).await[0], "").await;
    assert!(r.accept(&e, PASS, "").await.contains("have joined"));
    assert!(form.create(&e, "true").await.contains("already have"));
}
async fn signup_limits() {
    let e = hosted().await;
    let form = signup_form(&e).await;
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.raise_day(common::t0().date(), "account", &[], 1)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert!(form.create(&e, "true").await.contains("tomorrow"));
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.signup(random::hash(&form.link))
            .await
            .unwrap()
            .unwrap()
            .used_at
            .is_none()
    );
    tx.rollback().await.unwrap();
    e.clock.advance(Duration::days(1));
    assert!(form.create(&e, "true").await.contains("no longer valid"));

    signxline_oauth::cleanup::run(&*e.store, common::t0() + Duration::days(7))
        .await
        .unwrap();
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.signup(random::hash(&form.link)).await.unwrap().is_none());
    assert!(
        tx.raise_day(common::t0().date(), "account", &[], 1)
            .await
            .unwrap()
    );
}
