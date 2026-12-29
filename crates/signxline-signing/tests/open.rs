//! The way in: links, views, cookies, sessions and who may ask.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::{HOST, Jar, Signing, URL, attributes, signer, signing, signing_at};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use signxline_core::envelope::{EnvelopeStatus, RecipientStatus};
use signxline_oauth::Clock as _;
use signxline_signing::Signer;
use signxline_store::Checked;
use time::Duration;

const COOKIE: &str = "__Secure-signxline_signing";
const BACK: &str = "https://app.example/back?s=1&event=";

/// A signer with a session: `(envelope, link token)`.
async fn invited(s: &Signing) -> (EnvelopeId, String) {
    let envelope = s.sent(vec![signer(1, 1)]).await;
    (envelope, s.invitation().await)
}

#[tokio::test]
async fn get_changes_nothing() {
    let s = signing().await;
    let (envelope, token) = invited(&s).await;
    let before = s.trail(envelope).await;
    let view = s.view(envelope, &[]).await;
    for _ in 0..10 {
        for path in [format!("/s/{token}"), format!("/signing/view/{view}")] {
            let page = s.page(Method::GET, &path, None, None).await;
            // 503 without a build of the app.
            assert!(
                [StatusCode::OK, StatusCode::SERVICE_UNAVAILABLE].contains(&page.status),
                "{page:?}"
            );
            assert!(!page.headers.contains_key(header::SET_COOKIE));
            assert_eq!(page.headers[header::CACHE_CONTROL], "no-store");
            assert_eq!(page.headers[header::REFERRER_POLICY], "no-referrer");
        }
    }
    assert_eq!(s.trail(envelope).await, before);
    let opened = s.enter("link", &token).await.opened;
    assert_eq!(opened.body["state"]["step"], "overview");
    assert_eq!(s.count(envelope, "link_opened").await, 1);
    assert_eq!(s.trail(envelope).await.len(), before.len() + 1);
    // The view is still unused.
    s.enter("view", &view).await;
}

#[tokio::test]
async fn cookie_is_limited_to_its_session() {
    let s = signing().await;
    let (envelope, token) = invited(&s).await;
    let path = |id: &str| format!("/signing/api/sessions/{id}");
    let given = |pairs: &[(&str, &str)]| {
        let pairs = pairs.iter().map(|&(k, v)| (k.to_owned(), v.to_owned()));
        pairs.collect()
    };

    let by_link = s.enter("link", &token).await;
    assert!(by_link.cookie.starts_with(&format!("{COOKIE}=")));
    let lax = |id| {
        let path = path(id);
        let pairs = [
            ("Path", path.as_str()),
            ("Secure", ""),
            ("HttpOnly", ""),
            ("SameSite", "Lax"),
        ];
        given(&pairs)
    };
    assert_eq!(attributes(&by_link.opened), lax(&by_link.id));
    s.set_first(envelope, |r| r.client_user_id = Some("c1".to_owned()))
        .await;
    let view = s.view(envelope, &[]).await;
    let by_view = s.enter("view", &view).await;
    assert_eq!(attributes(&by_view.opened), lax(&by_view.id));

    let framed = s.view(envelope, &["https://app.example"]).await;
    let framed = s.enter("view", &framed).await;
    let own = path(&framed.id);
    let none = [
        ("Path", own.as_str()),
        ("Secure", ""),
        ("HttpOnly", ""),
        ("SameSite", "None"),
        ("Partitioned", ""),
    ];
    assert!(framed.cookie.starts_with(&format!("{COOKIE}=")));
    assert_eq!(attributes(&framed.opened), given(&none));
    assert_eq!(s.look(&framed).await.status, StatusCode::OK);
    let secret = framed.cookie.split_once('=').unwrap().1;
    assert_eq!(
        framed.opened.headers[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert!(framed.opened.body["secret"] == secret);
    let get = |id: &str, auth: &str, cookie: &str| {
        let req = Request::get(path(id))
            .header(header::HOST, HOST)
            .header(header::AUTHORIZATION, auth)
            .header(header::COOKIE, cookie);
        s.request(req.body(Body::empty()).unwrap())
    };
    let auth = format!("Bearer {secret}");
    for plain in [&by_link, &by_view] {
        assert!(plain.opened.body.get("secret").is_none());
        let own = format!("Bearer {}", plain.cookie.split_once('=').unwrap().1);
        let answer = get(&plain.id, &own, &plain.cookie).await;
        assert_eq!(answer.body, json!({"error":"no_cookie"}));
    }
    for bad in ["Bearer wrong", "Basic wrong", ""] {
        let answer = get(&framed.id, bad, &framed.cookie).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
        assert!(answer.body.get("redirect").is_none());
    }
    let other = s.sent(vec![signer(1, 1)]).await;
    let view = s.view(other, &["https://app.example"]).await;
    let second = s.enter("view", &view).await;
    assert_eq!(
        get(&second.id, &auth, &second.cookie).await.status,
        StatusCode::UNAUTHORIZED
    );
    let second_auth = format!("Bearer {}", second.cookie.split_once('=').unwrap().1);
    let over = json!({"error":"session_over","redirect":format!("{BACK}session_timeout")});
    // Only the first session stays active until the absolute limit.
    for tick in 0..48 {
        if tick == 2 {
            assert_eq!(get(&second.id, &second_auth, "").await.body, over);
        }
        let answer = get(&framed.id, &auth, "").await;
        assert_eq!(answer.status, StatusCode::OK);
        assert!(answer.body.get("secret").is_none());
        assert!(
            !answer
                .headers
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        );
        s.advance(Duration::minutes(15));
    }
    assert_eq!(get(&framed.id, &auth, "").await.body, over);
}

/// Without TLS a browser takes neither the prefix nor `Secure`.
#[tokio::test]
async fn a_plain_cookie_only_without_tls() {
    let s = signing_at("http://localhost:8080").await;
    let envelope = s.sent(vec![signer(1, 1)]).await;
    let view = s.view(envelope, &["http://localhost:3000"]).await;
    let body = json!({"kind": "view", "token": view});
    let req = Request::post("/signing/api/sessions")
        .header(header::HOST, "localhost:8080")
        .header(header::ORIGIN, "http://localhost:8080")
        .header("x-signxline-signing", "1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()));
    let opened = s.request(req.unwrap()).await;
    assert_eq!(opened.status, StatusCode::CREATED, "{opened:?}");
    let cookie = opened.cookie();
    assert!(cookie.starts_with("signxline_signing="), "{cookie}");
    let given = attributes(&opened);
    assert!(!given.contains_key("Secure"), "{given:?}");
    assert_eq!(given["SameSite"], "Lax");
    assert!(given.contains_key("HttpOnly"));
}

#[tokio::test]
async fn two_envelopes_side_by_side() {
    let s = signing().await;
    let (_, first) = invited(&s).await;
    let (_, second) = invited(&s).await;
    let first = s.enter("link", &first).await;
    let second = s.enter("link", &second).await;
    assert_ne!(first.id, second.id);
    let mut jar = Jar::default();
    jar.take(&first.opened);
    jar.take(&second.opened);
    assert_eq!(jar.len(), 2);
    for browser in [&first, &second, &first] {
        let path = format!("/signing/api/sessions/{}", browser.id);
        let cookies = jar.header(&path);
        assert_eq!(cookies, browser.cookie);
        let state = s.page(Method::GET, &path, Some(&cookies), None).await;
        assert_eq!(state.status, StatusCode::OK);
    }
    assert_eq!(jar.header("/signing/api/sessions"), "");
    // The cookie of one is none of the other.
    let path = format!("/signing/api/sessions/{}", first.id);
    let swapped = s.page(Method::GET, &path, Some(&second.cookie), None).await;
    assert_eq!(swapped.status, StatusCode::UNAUTHORIZED);
    assert_eq!(swapped.body, json!({"error": "session_over"}));
}

/// Every route of the signing API that changes something. Later tasks add
/// theirs.
fn changing(id: &str) -> Vec<(Method, String)> {
    vec![
        (Method::POST, "/signing/api/sessions".to_owned()),
        (
            Method::POST,
            format!("/signing/api/sessions/{id}/disclosure"),
        ),
        (Method::POST, format!("/signing/api/sessions/{id}/continue")),
        (
            Method::POST,
            format!("/signing/api/sessions/{id}/access-code"),
        ),
    ]
}

#[tokio::test]
async fn foreign_origin_and_missing_header_are_refused() {
    let s = signing().await;
    let envelope = s.sent(vec![signer(1, 1)]).await;
    let hash = signxline_oauth::password::hash_password(&signxline_core::Secret("x".into()));
    let hash = hash.unwrap();
    s.set_first(envelope, |r| r.access_code_hash = Some(hash))
        .await;
    let token = s.invitation().await;
    let by_link = s.enter("link", &token).await;
    let framed = s.view(envelope, &["https://app.example"]).await;
    let framed = s.enter("view", &framed).await;
    let before = s.trail(envelope).await;
    let good = Some("1");
    let cases: &[(&[&str], Option<&str>)] = &[
        (&[], good),
        (&["null"], good),
        (&["https://sign.example:8443"], good),
        (&["http://sign.example"], good),
        (&["https://sign.example.evil.test"], good),
        (&["https://app.example"], good),
        (&["https://sign.example/"], good),
        (&[URL, "https://app.example"], good),
        (&[URL], None),
        (&[URL], Some("0")),
    ];
    for (browser, bearer) in [(&by_link, false), (&framed, false), (&framed, true)] {
        for (method, path) in changing(&browser.id) {
            for (origins, marker) in cases {
                let mut req = Request::builder()
                    .method(&method)
                    .uri(&path)
                    .header(header::HOST, HOST)
                    .header(header::COOKIE, &browser.cookie)
                    .header(header::CONTENT_TYPE, "application/json");
                if bearer {
                    req = req.header(
                        header::AUTHORIZATION,
                        format!("Bearer {}", browser.cookie.split_once('=').unwrap().1),
                    );
                }
                for origin in *origins {
                    req = req.header(header::ORIGIN, *origin);
                }
                if let Some(marker) = marker {
                    req = req.header("x-signxline-signing", *marker);
                }
                let body = json!({"kind": "link", "token": token, "code": "x"});
                let answer = s.request(req.body(Body::from(body.to_string())).unwrap());
                let status = answer.await.status;
                assert_eq!(
                    status,
                    StatusCode::FORBIDDEN,
                    "{path} {origins:?} {marker:?}"
                );
            }
        }
    }
    assert_eq!(s.trail(envelope).await, before);
    // The table names every route that changes something: the others take GET
    // alone.
    let path = format!("/signing/api/sessions/{}", by_link.id);
    let answer = s.page(Method::POST, &path, Some(&by_link.cookie), None);
    assert_eq!(answer.await.status, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn only_on_its_own_host() {
    let s = signing().await;
    let (_, token) = invited(&s).await;
    for host in ["api.example", "sign.example.evil.test", "localhost"] {
        for path in [
            format!("/s/{token}"),
            format!("/signing/view/{token}"),
            "/signing/api/sessions".to_owned(),
        ] {
            let req = Request::get(&path).header(header::HOST, host);
            let answer = s.request(req.body(Body::empty()).unwrap()).await;
            assert_eq!(answer.status, StatusCode::NOT_FOUND, "{host}{path}");
        }
    }
}

#[tokio::test]
async fn a_body_that_is_none_is_refused() {
    let s = signing().await;
    for body in [
        json!({}),
        json!({"kind": "door", "token": "t"}),
        json!({"kind": "link"}),
        json!({"kind": "link", "token": 1}),
        json!({"kind": "link", "token": "t".repeat(20_000)}),
    ] {
        let answer = s
            .page(Method::POST, "/signing/api/sessions", None, Some(&body))
            .await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST);
        assert_eq!(answer.body, json!({"error": "invalid_value"}));
    }
    for kind in ["link", "view"] {
        let answer = s.open(kind, "nobody-has-this").await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND);
        assert_eq!(answer.body, json!({"error": "unknown_link"}));
    }
}

#[tokio::test]
async fn a_changed_recipient_ends_the_session() {
    let s = signing().await;
    let mut ann = signer(1, 1);
    ann["accessCode"] = "first".into();
    let envelope = s.sent(vec![ann.clone()]).await;
    let token = s.invitation().await;
    let browser = s.enter("link", &token).await;
    let state = s.code(&browser, "first").await;
    assert_eq!(state.body["step"], "overview");

    ann["accessCode"] = "second".into();
    s.change(envelope, ann.clone()).await;
    let over = s.look(&browser).await;
    assert_eq!(over.status, StatusCode::UNAUTHORIZED);
    assert_eq!(over.body, json!({"error": "session_over"}));
    assert_eq!(s.code(&browser, "second").await.error(), "session_over");

    let again = s.enter("link", &token).await;
    assert_eq!(again.opened.body["state"]["step"], "access_code");
    assert_eq!(s.code(&again, "first").await.error(), "wrong_code");
    assert_eq!(s.code(&again, "second").await.body["step"], "overview");

    // The link is for the address it was sent to.
    ann["email"] = "new@example.test".into();
    s.change(envelope, ann).await;
    assert_eq!(s.open("link", &token).await.error(), "unknown_link");
}

#[tokio::test]
async fn a_finished_link_says_only_done() {
    let s = signing().await;
    let done = json!({"state": {"step": "done", "idleSeconds": 1200}});
    for how in ["voided", "declined", "signed"] {
        let (envelope, token) = invited(&s).await;
        let before = s.count(envelope, "link_opened").await;
        match how {
            "voided" => s.void(envelope).await,
            "declined" => {
                let viewer = s.env.admin_viewer();
                let mut tx = s.env.store.begin().await.unwrap();
                let row = tx
                    .get_envelope(
                        s.env.a.id,
                        envelope,
                        &viewer,
                        signxline_store::EnvelopeKind::Envelope,
                    )
                    .await;
                let mut row = row.unwrap().unwrap();
                row.status = EnvelopeStatus::Declined;
                let version = row.version;
                let won = tx.update_envelope_if_version(s.env.a.id, &viewer, &row, version);
                assert!(won.await.unwrap());
                tx.commit().await.unwrap();
            }
            _ => {
                s.set_first(envelope, |r| r.status = RecipientStatus::Completed)
                    .await;
            }
        }
        let answer = s.open("link", &token).await;
        assert_eq!(answer.status, StatusCode::OK, "{how}");
        assert_eq!(answer.body, done, "{how}");
        assert!(!answer.headers.contains_key(header::SET_COOKIE), "{how}");
        assert_eq!(s.count(envelope, "link_opened").await, before);
        s.mails().await;
    }
}

#[tokio::test]
async fn a_view_opens_once() {
    let s = signing().await;
    let envelope = s.sent(vec![signer(1, 1)]).await;
    let spent = json!({"redirect": format!("{BACK}ttl_expired")});
    let view = s.view(envelope, &[]).await;
    let opened = s.enter("view", &view).await.opened;
    assert_eq!(opened.body["state"]["step"], "overview");
    let again = s.open("view", &view).await;
    assert_eq!((again.status, again.body), (StatusCode::OK, spent.clone()));
    let late = s.view(envelope, &[]).await;
    s.advance(Duration::minutes(5));
    assert_eq!(s.open("view", &late).await.body, spent);
    assert_eq!(s.count(envelope, "view_opened").await, 1);
}

#[tokio::test]
async fn an_ended_session_knows_its_way() {
    let s = signing().await;
    let envelope = s.sent(vec![signer(1, 1)]).await;
    let view = s.view(envelope, &[]).await;
    let by_view = s.enter("view", &view).await;
    let token = s.invitation().await;
    let by_link = s.enter("link", &token).await;
    s.advance(Duration::minutes(21));
    let over = json!({"error": "session_over", "redirect": format!("{BACK}session_timeout")});
    // Also after a reload.
    for _ in 0..2 {
        let answer = s.look(&by_view).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
        assert_eq!(answer.body, over);
    }
    assert_eq!(s.code(&by_view, "x").await.body, over);
    assert_eq!(
        s.look(&by_link).await.body,
        json!({"error": "session_over"})
    );

    let path = format!("/signing/api/sessions/{}", by_view.id);
    let answer = s.page(Method::GET, &path, None, None).await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer.body, json!({"error": "no_cookie"}));
    // Only for whoever has the secret.
    let wrong = format!("{COOKIE}=guess");
    let answer = s.page(Method::GET, &path, Some(&wrong), None).await;
    assert_eq!(answer.body, json!({"error": "session_over"}));

    // A change of the recipient is no timeout.
    let view = s.view(envelope, &[]).await;
    let by_view = s.enter("view", &view).await;
    let mut ann = signer(1, 1);
    ann["name"] = "Someone else".into();
    s.change(envelope, ann).await;
    let answer = s.look(&by_view).await;
    assert_eq!(answer.body["redirect"], format!("{BACK}exception"));
}

/// The session ends while a request is under way, after it was let in: the
/// answer has the way back all the same.
#[tokio::test]
async fn an_end_meanwhile_knows_its_way() {
    let s = signing().await;
    // While the session is let in, before the attempt is counted, and while the
    // code is checked.
    for (nth, code) in [(1, "right"), (2, "right"), (3, "right"), (3, "wrong")] {
        let mut ann = signer(1, 1);
        ann["accessCode"] = "right".into();
        let envelope = s.sent(vec![ann]).await;
        let view = s.view(envelope, &[]).await;
        let browser = s.enter("view", &view).await;
        let grant = s.grant(&browser).await;
        let answer = s.after_commit(nth, s.code(&browser, code), async {
            let mut tx = s.env.store.begin().await.unwrap();
            let idle = s.state.api.session_idle;
            let ended = tx.end_signing_session(&grant, idle, s.env.clock.now());
            assert_eq!(ended.await.unwrap(), Checked::Done);
            tx.commit().await.unwrap();
        });
        let answer = answer.await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{nth} {code}");
        let over = json!({"error": "session_over", "redirect": format!("{BACK}cancel")});
        assert_eq!(answer.body, over, "{nth} {code}");
    }
    // At the reload of the state.
    let envelope = s.sent(vec![signer(1, 1)]).await;
    let view = s.view(envelope, &[]).await;
    let browser = s.enter("view", &view).await;
    let mut ann = signer(1, 1);
    ann["name"] = "Someone else".into();
    let answer = s.after_commit(1, s.look(&browser), s.change(envelope, ann));
    let answer = answer.await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer.body["redirect"], format!("{BACK}exception"));
}

#[tokio::test]
async fn a_session_that_was_open_sees_the_end() {
    let s = signing().await;
    let envelope = s.sent(vec![signer(1, 1)]).await;
    let view = s.view(envelope, &[]).await;
    let open = s.enter("view", &view).await;
    s.void(envelope).await;
    let state = s.look(&open).await.body;
    assert_eq!(state["step"], "voided");
    assert_eq!(state["redirect"], format!("{BACK}exception"));
    // One opened now may read.
    let view = s.view(envelope, &[]).await;
    let late = s.enter("view", &view).await.opened;
    assert_eq!(late.body["state"]["step"], "read_only");
}

/// What the overview needs, and the disclosure's switches.
#[tokio::test]
async fn the_state_follows_the_table() {
    let s = signing().await;
    let (envelope, token) = invited(&s).await;
    s.disclosure(json!({"esignAgreement": "Text"})).await;
    let browser = s.enter("link", &token).await;
    let state = &browser.opened.body["state"];
    assert_eq!(state["step"], "disclosure");
    assert_eq!(state["idleSeconds"], 1200);
    let sender = json!({
        "name": "Admin A", "email": "admin-a@example.test", "company": "Account A",
    });
    assert_eq!(state["sender"], sender);
    let lease = json!({
        "subject": "The lease",
        "message": "Please read it.",
        "documents": [{"id": 1, "name": "lease.pdf"}],
    });
    assert_eq!(state["envelope"], lease);
    assert_eq!(state["redirect"], Value::Null);

    // Either switch turns it off.
    for (off, step) in [
        (json!({"enableEsign": "false"}), "overview"),
        (json!({"mustAgreeToEsign": "false"}), "overview"),
        (
            json!({"enableEsign": "true", "mustAgreeToEsign": "true"}),
            "disclosure",
        ),
    ] {
        s.disclosure(off).await;
        assert_eq!(s.look(&browser).await.body["step"], step);
    }
    s.set_first(envelope, |r| r.disclosure = Some(json!({})))
        .await;
    assert_eq!(s.look(&browser).await.body["step"], "overview");
    s.set_first(envelope, |r| r.status = RecipientStatus::Delivered)
        .await;
    assert_eq!(s.look(&browser).await.body["step"], "fields");
    s.set_first(envelope, |r| r.status = RecipientStatus::Completed)
        .await;
    assert_eq!(s.look(&browser).await.body["step"], "done");
}

/// The extractor that the later steps' handlers take.
#[tokio::test]
async fn a_handler_gets_no_signer_before_the_code() {
    let s = signing().await;
    let mut ann = signer(1, 1);
    ann["accessCode"] = "x".into();
    s.sent(vec![ann]).await;
    let token = s.invitation().await;
    let browser = s.enter("link", &token).await;
    let app = axum::Router::new()
        .route(
            "/{id}",
            axum::routing::get(|signer: Signer| async move {
                assert!(signer.session.access_ok && signer.fresh.session.is_some());
                assert_eq!(signer.writer.signer().unwrap().session, signer.session.id);
                signer.recipient.name
            }),
        )
        .with_state(s.state.clone());
    let ask = async || {
        let req = Request::get(format!("/{}", browser.id))
            .header(header::COOKIE, &browser.cookie)
            .body(Body::empty());
        let answer = tower::ServiceExt::oneshot(app.clone(), req.unwrap()).await;
        answer.unwrap().status()
    };
    assert_eq!(ask().await, StatusCode::CONFLICT);
    s.code(&browser, "x").await;
    assert_eq!(ask().await, StatusCode::OK);
}

#[tokio::test]
async fn disclosure_gate_uses_browser_language() {
    let s = signing().await;
    let (_, token) = invited(&s).await;
    s.rest(
        Method::PUT,
        "/consumer_disclosure/es",
        &json!({"esignAgreement":"Texto"}),
    )
    .await;
    let browser = s.enter("link", &token).await;
    let req = Request::builder()
        .uri(format!("/signing/api/sessions/{}", browser.id))
        .header(header::HOST, HOST)
        .header(header::COOKIE, browser.cookie)
        .header(header::ACCEPT_LANGUAGE, "es, en;q=0.5")
        .body(Body::empty())
        .unwrap();
    assert_eq!(s.request(req).await.body["step"], "disclosure");
}
