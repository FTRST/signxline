mod common;
use axum::http::Method;
use common::*;
use serde_json::{Value, json};
use signxline_core::envelope::EnvelopeStatus;
use signxline_store::{
    Suspension,
    SuspensionLevel::{self, *},
};
use time::Duration;
on_both_databases! {levels,reopening,scheduled,bulk,invitation,console_access,review,action,reads,}
async fn set(e: &Env, level: Option<SuspensionLevel>) {
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.a.id).await.unwrap();
    tx.set_suspension(
        &lock,
        level
            .map(|level| Suspension {
                level,
                reason: "private".into(),
                since: time::OffsetDateTime::UNIX_EPOCH,
            })
            .as_ref(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}
async fn levels() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    for (level, name) in [(Sending, "sending"), (All, "all")] {
        set(&e, Some(level)).await;
        let (status, _, v) = e
            .call(
                "Accounts_GetAccount",
                Method::GET,
                &account_path(e.a.id, ""),
                Some(&t),
                None,
            )
            .await;
        assert_eq!(status, 200);
        assert_eq!(v["suspensionStatus"], name);
        assert_eq!(v["envelopeSendingBlocked"], "true");
        assert!(!v.to_string().contains("private"));
        let (status, _, v) = e
            .call(
                "Users_PostUsers",
                Method::POST,
                &account_path(e.a.id, "/users"),
                Some(&t),
                Some(&json!({"newUsers":[{"email":"a@example.org","userName":"A"}]})),
            )
            .await;
        assert_eq!(status, 403, "{v}");
        assert_eq!(v["errorCode"], "ACCOUNT_SUSPENDED");
        assert_eq!(
            post(&e, &body("sent")).await["errorCode"],
            "ACCOUNT_SUSPENDED"
        );
        let draft = post(&e, &body("created")).await;
        if level == All {
            assert_eq!(draft["errorCode"], "ACCOUNT_SUSPENDED");
        } else {
            assert!(draft["envelopeId"].is_string());
        }
    }
    set(&e, None).await;
    e.create_envelope(&t, &body("sent")).await;
}
async fn reopening() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let path = account_path(e.a.id, "/users");
    let users = json!({"users":[{"userId":e.sender_a.id.to_string()}]});
    e.call(
        "Users_DeleteUsers",
        Method::DELETE,
        &path,
        Some(&t),
        Some(&users),
    )
    .await;
    let open = async || {
        let id = e.sender_a.id.to_string();
        let users = json!({"users":[{"userId":id,"userStatus":"Active"}]});
        e.call("Users_PutUsers", Method::PUT, &path, Some(&t), Some(&users))
            .await
            .2["users"][0]
            .clone()
    };
    set(&e, Some(Sending)).await;
    let refused = open().await;
    assert_eq!(
        refused["errorDetails"]["errorCode"], "ACCOUNT_SUSPENDED",
        "{refused}"
    );
    set(&e, None).await;
    let opened = open().await;
    assert!(opened.get("errorDetails").is_none(), "{opened}");
}
fn body(status: &str) -> Value {
    json!({"status":status,"emailSubject":"Suspension","documents":[inline_doc(1,&pdf::letter_hello())],"recipients":{"signers":[person(1,1)]}})
}
async fn post(e: &Env, b: &Value) -> Value {
    let t = e.token_a(&e.sender_a).await;
    e.call(
        "Envelopes_PostEnvelopes",
        Method::POST,
        &account_path(e.a.id, "/envelopes"),
        Some(&t),
        Some(b),
    )
    .await
    .2
}
async fn scheduled() {
    let kind = "dispatch";
    let w = json!({"scheduledSending":{"rules":[{"delay":"1:00:00"}]}});
    let e = env().await;

    let mut b = body("sent");
    b["workflow"] = w;
    let id = e.create_envelope(&e.token_a(&e.sender_a).await, &b).await;
    set(&e, Some(All)).await;
    e.clock.advance(Duration::HOUR);
    let row = e
        .store
        .begin()
        .await
        .unwrap()
        .scan_due(i64::MAX, None, 100)
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.key.kind == kind)
        .unwrap();
    Box::pin(signxline_api::timers::run_due(&e.api, &row))
        .await
        .unwrap();
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Created);
}
async fn submit(e: &Env, token: &str, n: usize) -> serde_json::Value {
    let tab = json!({
        "documentId":1,"pageNumber":1,"xPosition":10,"yPosition":10,
        "tabLabel":"Amount","locked":true
    });
    let source = e
        .create_envelope(
            token,
            &json!({
                "status":"created","emailSubject":"Draft",
                "documents":[inline_doc(1,&pdf::pdf(&[pdf::Page::default()]))],
                "recipients":{"signers":[{"recipientId":1,"roleName":"Signer",
                    "emailNotification":{"emailSubject":"Builtin","emailBody":"Body"},"note":"Note",
                    "tabs":{"textTabs":[tab,tab]}}]},
                "customFields":{"textCustomFields":[{"name":"Ref","value":"source"}]}
            }),
        )
        .await;
    let copies:Vec<_>=(0..n).map(|i|json!({
        "emailSubject":format!("Order {i}"),
        "customFields":[{"name":"Ref","value":i}],
        "recipients":[{"roleName":"signer","name":"Ada","email":format!("ada{i}@example.test"),
            "tabs":[{"tabLabel":"Amount","initialValue":i}]}]
    })).collect();
    let (_, _, list) = e
        .call(
            "BulkSendV2CRUD_PostBulkSendList",
            Method::POST,
            &account_path(e.a.id, "/bulk_send_lists"),
            Some(token),
            Some(&json!({"name":"test","bulkCopies":copies})),
        )
        .await;
    let id = list["listId"].as_str().unwrap_or_else(|| panic!("{list}"));
    let (status, v) = e
        .on_envelope(
            ("CustomFields_PostCustomFields", Method::POST),
            source,
            "/custom_fields",
            token,
            Some(&json!({"textCustomFields":[{"name":"mailingListId","value":id}]})),
        )
        .await;
    assert_eq!(status, 201, "{v}");
    let path = account_path(e.a.id, &format!("/bulk_send_lists/{id}/send"));
    let (_, _, mut v) = e
        .call(
            "BulkSendV2Send_PostBulkSendRequest",
            Method::POST,
            &path,
            Some(token),
            Some(&json!({"envelopeOrTemplateId":source.to_string()})),
        )
        .await;
    v["testListId"] = json!(id);
    v
}
async fn bulk() {
    let e = env_pdf().await;
    let t = e.token_a(&e.sender_a).await;
    let batch = submit(&e, &t, 2).await;
    set(&e, Some(Sending)).await;
    for (_, job) in e.faults.enqueued("bulk.copy") {
        Box::pin(signxline_api::jobs::bulk_job(&e.api, &job.payload, false))
            .await
            .unwrap();
        set(&e, None).await;
    }
    let path = account_path(
        e.a.id,
        &format!("/bulk_send_batch/{}", batch["batchId"].as_str().unwrap()),
    );
    let v = e
        .call(
            "BulkSendV2Batch_GetBulkSendBatchStatus",
            Method::GET,
            &path,
            Some(&t),
            None,
        )
        .await
        .2;
    assert_eq!(v["failed"], "1", "{v}");
    assert_eq!(e.envelope_count().await, 2);
}

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{Request, header},
    response::Response,
};
use signxline_oauth::{Clock, activate, random};
use tower::ServiceExt;

async fn invitation() {
    let e = env().await;
    // Queue leases use the database clock. Issue the link in its past.
    e.clock.advance(Duration::days(-1000));
    let token = e.token_a(&e.admin_a).await;
    let (_, _, answer) = e
        .call(
            "Users_PostUsers",
            Method::POST,
            &account_path(e.a.id, "/users"),
            Some(&token),
            Some(&json!({"newUsers":[{"userName":"Guest","email":"guest@example.org"}]})),
        )
        .await;
    assert!(answer["newUsers"][0]["userId"].is_string());
    let jobs = e
        .store
        .claim_jobs(
            "test",
            &[signxline_store::INVITATION_KIND],
            1,
            std::time::Duration::from_secs(60),
        )
        .await
        .unwrap();
    let secret = activate::token(&e.ring, jobs[0].payload["nonce"].as_str().unwrap());
    let link = secret.expose();
    let (cookie, start) = page(&e, "", &[]).await;
    let (_, review) = page(&e, &cookie, &[("link", link), ("csrf", csrf(&start))]).await;
    let accept = async || {
        page(
            &e,
            &cookie,
            &[
                ("link", link),
                ("csrf", csrf(&review)),
                ("accept", "true"),
                ("password", "Private2!password"),
            ],
        )
        .await
        .1
    };
    set(&e, Some(All)).await;
    assert!(accept().await.contains("cannot be used"));
    set(&e, Some(Sending)).await;
    assert!(accept().await.contains("have joined"));
}
async fn review() {
    let e = env().await;
    let id = e
        .create_envelope(&e.token_a(&e.sender_a).await, &body("created"))
        .await;
    let app = routes(&e);
    let (cookie, s) = signed_in(&e, &app).await;
    let path = format!("/console/api/envelopes/{id}");
    set(&e, Some(All)).await;
    let snapshot: Value = serde_json::from_str(
        &response_body(send(&app, &path, &cookie, None, Some(&s)).await).await,
    )
    .unwrap();
    let request = Request::post(format!("{path}/review"))
        .header("host", OAUTH_HOST)
        .header("origin", "http://auth.example")
        .header("cookie", cookie)
        .header("x-console-scope", s["scope"].as_str().unwrap())
        .header("x-console-account", s["account"].as_str().unwrap())
        .header("x-console-csrf", s["csrf"].as_str().unwrap())
        .header("if-match", snapshot["revision"].to_string())
        .header("content-type", "application/json")
        .header("x-request-id", "review")
        .body(Body::from(r#"{"action":"send"}"#))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Created);
}

async fn console_access() {
    let e = env().await;
    let app = routes(&e);
    let (cookie, s) = signed_in(&e, &app).await;
    for (level, status) in [(Some(All), 403), (Some(Sending), 200), (None, 200)] {
        set(&e, level).await;
        assert_eq!(
            send(&app, "/console/api/envelopes", &cookie, None, Some(&s))
                .await
                .status(),
            200
        );
        let req=Request::post("/console/api/uploads")
 .header("host",OAUTH_HOST).header("origin","http://auth.example")
 .header("cookie",&cookie).header("x-console-scope",s["scope"].as_str().unwrap())
 .header("x-console-account",s["account"].as_str().unwrap()).header("x-console-csrf",s["csrf"].as_str().unwrap())
 .header("content-type","multipart/form-data; boundary=part").header("x-request-id","file")
 .body(Body::from("--part\r\nContent-Disposition: form-data; name=\"file\"; filename=\"lease.pdf\"\r\n\r\n%PDF-1.4\r\n--part--\r\n")).unwrap();
        let answer = app.clone().oneshot(req).await.unwrap();
        assert_eq!(answer.status(), status);
        if status == 403 {
            let b = to_bytes(answer.into_body(), 1 << 20).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&b).unwrap()["errorCode"],
                "ACCOUNT_SUSPENDED"
            );
        }
    }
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

async fn response_body(r: Response) -> String {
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

async fn signed_in(e: &common::Env, app: &Router) -> (String, Value) {
    let login = login_cookie(e, Duration::hours(8)).await;
    let r = send(app, "/console/login", &login, None, None).await;
    let grant = cookie(&r, "__Host-signxline_console=");
    let cookies = format!("{login}; {}", grant.split(';').next().unwrap());
    let s = serde_json::from_str(
        &response_body(send(app, "/console/api/session", &cookies, None, None).await).await,
    )
    .unwrap();
    (cookies, s)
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

async fn action() {
    use signxline_api::write::{Change, Retry, Target, WriteError, write_envelope};
    use signxline_core::envelope::{Action, apply};
    let e = env().await;
    let id = e
        .create_envelope(&e.token_a(&e.sender_a).await, &body("sent"))
        .await;
    let writer = signer_writer(&e, id, 1).await;
    let target = Target::new(&e.api, &writer, id, None);
    let act = async |action: Action| {
        write_envelope(&target, Retry::Fresh, |fresh| {
            Ok(Change::new(
                apply(&fresh.state(), &action, target.now).unwrap(),
                (),
            ))
        })
        .await
    };
    set(&e, Some(Sending)).await;
    act(Action::Delivered { recipient_id: 1 }).await.unwrap();
    set(&e, Some(All)).await;
    assert!(
        matches!(act(Action::Completed{recipient_id:1}).await,Err(WriteError::Refused(e)) if e.code()=="ACCOUNT_SUSPENDED")
    );
    set(&e, None).await;
    act(Action::Completed { recipient_id: 1 }).await.unwrap();
}
async fn reads() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &body("sent")).await;
    e.add_member(e.sender_a.id, e.b.id, signxline_store::Builtin::Sender)
        .await;
    let other = e.token(&e.sender_a, e.b.id, &["signature"]).await;
    for level in [Sending, All] {
        set(&e, Some(level)).await;
        let (status, _, v) = e
            .call(
                "Envelopes_PutStatus",
                Method::PUT,
                &account_path(e.a.id, "/envelopes/status?envelope_ids=request_body"),
                Some(&token),
                Some(&json!({"envelopeIds":[id]})),
            )
            .await;
        assert_eq!(status, 200, "{v}");
        let (status, _, _) = e
            .send(
                REST_HOST,
                Method::GET,
                &account_path(e.a.id, &format!("/envelopes/{id}/documents/1")),
                Some(&token),
                None,
            )
            .await;
        assert_eq!(status, 200);
        let (status, _, v) = e
            .call(
                "Envelopes_PostEnvelopes",
                Method::POST,
                &account_path(e.b.id, "/envelopes"),
                Some(&other),
                Some(&body("sent")),
            )
            .await;
        assert_eq!(status, 201, "{v}");
    }
}
