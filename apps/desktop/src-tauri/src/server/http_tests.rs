//! Each test owns its ports. The browser and server wait for requests,
//! never for a guessed amount of time.
use super::{
    client::{Delivery, Failure, JSON},
    connection::Connection,
    tests::{Memory, app},
    *,
};
use base64::prelude::*;
use reqwest::Method;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, atomic::Ordering},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};
use url::Url;

async fn bind() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").await.unwrap()
}
fn origin(listener: &TcpListener) -> String {
    format!("http://{}", listener.local_addr().unwrap())
}
fn browser(app: &mut Connection) -> mpsc::UnboundedReceiver<Url> {
    let (tx, rx) = mpsc::unbounded_channel();
    app.settings.open = Arc::new(move |url| tx.send(url).map_err(|_| Error::Browser));
    rx
}
fn params(url: Url) -> HashMap<String, String> {
    url.query_pairs().into_owned().collect()
}
async fn visit(url: &Url, query: &str, host: &str) -> String {
    let mut s = TcpStream::connect(url.socket_addrs(|| None).unwrap()[0])
        .await
        .unwrap();
    s.write_all(format!("GET /callback?{query} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut response = String::new();
    s.read_to_string(&mut response).await.unwrap();
    assert!(
        response.contains("Cache-Control: no-store")
            && response.contains("Referrer-Policy: no-referrer")
            && response.contains("default-src 'none'")
    );
    assert!(!response.contains(query));
    response
}

async fn receive(listener: &TcpListener) -> (TcpStream, String) {
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut bytes = Vec::new();
    loop {
        let n = socket.read_buf(&mut bytes).await.unwrap();
        assert_ne!(n, 0);
        let text = std::str::from_utf8(&bytes).unwrap();
        if let Some((headers, body)) = text.split_once("\r\n\r\n") {
            let len = headers
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .map_or(0, |(_, s)| s.trim().parse().unwrap());
            if body.len() == len {
                return (socket, text.into());
            }
        }
    }
}
async fn reply(mut s: TcpStream, status: u16, body: &str) {
    let response = format!(
        "HTTP/1.1 {status} Result\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(response.as_bytes()).await.unwrap();
}
fn grant(refresh: &str, expires: u32) -> String {
    format!(
        r#"{{"token_type":"Bearer","access_token":"private-access","refresh_token":"{refresh}","expires_in":{expires}}}"#
    )
}
async fn userinfo(server: &TcpListener, ids: &[AccountId]) {
    let (s, r) = receive(server).await;
    assert!(r.starts_with("GET /oauth/userinfo ") && r.contains("Bearer private-access"));
    let accounts:Vec<_>=ids.iter().map(|id|serde_json::json!({"account_id":id,"account_name":"company","base_uri":"https://127.0.0.1"})).collect();
    reply(
        s,
        200,
        &serde_json::json!({"accounts":accounts,"name":"person","email":"private@example.org","sub":UserId::new()})
            .to_string(),
    )
    .await;
}

async fn login(
    app: &mut Connection,
    server: &TcpListener,
    ids: &[AccountId],
    expires: u32,
) -> Result<connection::State, Error> {
    let mut opened = browser(app);
    let key = IntegrationKeyId::new();
    let address = origin(server);
    let flow = async {
        let url = opened.recv().await.unwrap();
        assert_eq!(url.path(), "/oauth/auth");
        let fields = params(url);
        assert_eq!(fields["client_id"], key.to_string());
        assert_eq!(fields["scope"], "signature");
        assert_eq!(fields["response_type"], "code");
        assert_eq!(fields["code_challenge_method"], "S256");
        let callback = Url::parse(&fields["redirect_uri"]).unwrap();
        let host = callback.socket_addrs(|| None).unwrap()[0];
        let _silent = TcpStream::connect(host).await.unwrap();
        let state = &fields["state"];
        assert_eq!(state.len(), 43);
        let query = format!("state={state}&code=private-code");
        for bad in ["code=x", "state=wrong&code=x", &format!("{query}&code=x")] {
            assert!(
                visit(&callback, bad, &host.to_string())
                    .await
                    .starts_with("HTTP/1.1 400")
            );
        }
        assert!(
            visit(&callback, &query, "wrong")
                .await
                .starts_with("HTTP/1.1 400")
        );
        assert!(
            visit(&callback, &query, &host.to_string())
                .await
                .starts_with("HTTP/1.1 200")
        );
        let (s, r) = receive(server).await;
        assert!(r.starts_with("POST /oauth/token ") && r.contains("signxline-desktop/"));
        let f: HashMap<_, _> =
            url::form_urlencoded::parse(r.split_once("\r\n\r\n").unwrap().1.as_bytes())
                .into_owned()
                .collect();
        assert_eq!(f["redirect_uri"], fields["redirect_uri"]);
        assert_eq!(f["code"], "private-code");
        assert_eq!(f["grant_type"], "authorization_code");
        assert_eq!(f["code_verifier"].len(), 43);
        assert_eq!(
            BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(f["code_verifier"].as_bytes())),
            fields["code_challenge"]
        );
        reply(s, 200, &grant("private-refresh", expires)).await;
        userinfo(server, ids).await;
    };
    tokio::join!(app.connect(&address, key), flow).0
}

#[tokio::test]
async fn login_account_choice_restart_and_disconnect() {
    let server = bind().await;
    let taken = bind().await;
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Memory::default());
    let mut c = app(&dir, store.clone());
    c.settings
        .ports
        .insert(0, taken.local_addr().unwrap().port());
    assert!(matches!(
        login(&mut c, &server, &[], 3600).await,
        Err(Error::NoAccount)
    ));
    let ids = [AccountId::new(), AccountId::new()];
    let state = login(&mut c, &server, &ids, 3600).await.unwrap();
    assert_eq!(state.choices.len(), 2);
    assert!(store.entries.lock().unwrap().is_empty());
    let state = c.choose_account(ids[1]).await.unwrap();
    assert!(state.kept);
    assert!(!format!("{state:?}").contains("person"));
    for s in [
        serde_json::to_string(&state).unwrap(),
        std::fs::read_to_string(dir.path().join("connection.json")).unwrap(),
    ] {
        for secret in [
            "private-access",
            "private-refresh",
            "private-code",
            "base_uri",
            "verifier",
        ] {
            assert!(!s.contains(secret))
        }
    }
    drop(c);
    // A file from before the user was kept gets it from the server.
    let path = dir.path().join("connection.json");
    let file = || {
        let text = std::fs::read_to_string(&path).unwrap();
        serde_json::from_str::<serde_json::Value>(&text).unwrap()
    };
    let mut old = file();
    assert!(old["user"].is_string());
    old.as_object_mut().unwrap().remove("user");
    std::fs::write(&path, old.to_string()).unwrap();
    let c = app(&dir, store.clone());
    let flow = async {
        rotate(&server).await;
        userinfo(&server, &ids).await;
    };
    let target = tokio::join!(c.target(), flow).0.unwrap();
    assert!(file()["user"].is_string());
    assert_eq!(target.account, ids[1]);
    assert_eq!(target.rest.as_str(), format!("{}/", origin(&server)));
    let key = c.state().await.unwrap().current.unwrap().key;
    let mut c = c;
    c.settings.revoke = true;
    assert!(c.disconnect().await.unwrap().current.is_none());
    assert!(store.entries.lock().unwrap().is_empty());
    // The server is told, after the login is gone here.
    let (s, r) = receive(&server).await;
    assert!(r.starts_with("POST /oauth/revoke "), "{r}");
    let f: HashMap<_, _> =
        url::form_urlencoded::parse(r.split_once("\r\n\r\n").unwrap().1.as_bytes())
            .into_owned()
            .collect();
    assert_eq!(f["token"], "rotated");
    assert_eq!(f["token_type_hint"], "refresh_token");
    assert_eq!(f["client_id"], key.to_string());
    assert_eq!(f.len(), 3);
    reply(s, 200, "").await;
}

#[tokio::test]
async fn disconnect_revokes_the_stored_token_and_ignores_an_old_server() {
    let server = bind().await;
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Memory::default());
    let mut c = app(&dir, store.clone());
    let ids = [AccountId::new()];
    login(&mut c, &server, &ids, 3600).await.unwrap();
    assert_eq!(store.entries.lock().unwrap().len(), 1);
    drop(c);
    // After a restart the token is only in the store.
    let mut c = app(&dir, store.clone());
    c.settings.revoke = true;
    assert!(c.disconnect().await.unwrap().current.is_none());
    assert!(store.entries.lock().unwrap().is_empty());
    let (s, r) = receive(&server).await;
    assert!(r.starts_with("POST /oauth/revoke "), "{r}");
    assert!(r.contains("token=private-refresh&"), "{r}");
    // A server without the address: the disconnect has already finished.
    reply(s, 404, "").await;
    assert!(c.state().await.unwrap().current.is_none());
}

#[tokio::test]
async fn taken_ports_denial_cancel_and_replacement() {
    let taken = bind().await;
    let dir = tempfile::tempdir().unwrap();
    let mut c = app(&dir, Arc::new(Memory::default()));
    let mut opened = browser(&mut c);
    let key = IntegrationKeyId::new();
    let address = "https://example.org";
    c.settings.ports = vec![taken.local_addr().unwrap().port()];
    assert_eq!(c.connect(address, key).await.unwrap_err(), Error::Ports);
    c.settings.ports = vec![0];
    let replace = async {
        let _old = opened.recv().await.unwrap();
        let cancel = async {
            let _new = opened.recv().await.unwrap();
            c.cancel_connect().await.unwrap();
        };
        assert_eq!(
            tokio::join!(c.connect(address, key), cancel).0.unwrap_err(),
            Error::Cancelled
        );
    };
    assert_eq!(
        tokio::join!(c.connect(address, key), replace)
            .0
            .unwrap_err(),
        Error::Cancelled
    );
    let deny = async {
        let f = params(opened.recv().await.unwrap());
        let url = Url::parse(&f["redirect_uri"]).unwrap();
        let host = url.socket_addrs(|| None).unwrap()[0];
        let page = visit(
            &url,
            &format!("state={}&error=denied", f["state"]),
            &host.to_string(),
        )
        .await;
        assert!(page.starts_with("HTTP/1.1 400"));
    };
    assert_eq!(
        tokio::join!(c.connect(address, key), deny).0.unwrap_err(),
        Error::Denied
    );
}

async fn rotate(server: &TcpListener) {
    let (s, r) = receive(server).await;
    assert!(r.contains("grant_type=refresh_token") && r.contains("refresh_token=private-refresh"));
    reply(s, 200, &grant("rotated", 3600)).await;
}

#[tokio::test]
async fn simultaneous_requests_rotate_once_and_handle_store_failures() {
    let server = bind().await;
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Memory::default());
    let mut c = app(&dir, store.clone());
    let id = login(&mut c, &server, &[AccountId::new()], 299)
        .await
        .unwrap()
        .current
        .unwrap()
        .id;
    store.no_write.store(true, Ordering::SeqCst);
    store.no_delete.store(true, Ordering::SeqCst);
    let flow = async {
        rotate(&server).await;
        for _ in 0..2 {
            let (s, r) = receive(&server).await;
            assert!(
                r.starts_with("GET /restapi/v2.1/accounts/") && r.contains("Bearer private-access")
            );
            reply(s, 200, "{}").await;
        }
    };
    let request = || c.request(id, Method::GET, "envelopes", None, JSON);
    let (a, b, ()) = tokio::join!(request(), request(), flow);
    a.unwrap();
    b.unwrap();
    let state = c.state().await.unwrap();
    assert!(state.logged_in && !state.kept);
    assert_eq!(state.removal_failed, [id]);
}

/// The store works again, but the file can't say so. Nobody would know of the entry after
/// a restart, so it must not stay.
#[tokio::test]
async fn a_renewal_that_cannot_be_recorded_leaves_no_entry() {
    let server = bind().await;
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Memory::default());
    store.no_write.store(true, Ordering::SeqCst);
    let mut c = app(&dir, store.clone());
    let id = login(&mut c, &server, &[AccountId::new()], 299)
        .await
        .unwrap()
        .current
        .unwrap()
        .id;
    store.no_write.store(false, Ordering::SeqCst);
    // A folder in the place of the file can't be replaced by one.
    let path = dir.path().join("connection.json");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir_all(path.join("in the way")).unwrap();
    let flow = async {
        rotate(&server).await;
        let (s, _) = receive(&server).await;
        reply(s, 200, "{}").await;
    };
    let request = c.request(id, Method::GET, "envelopes", None, JSON);
    tokio::join!(request, flow).0.unwrap();
    let state = c.state().await.unwrap();
    assert!(state.logged_in && !state.kept);
    assert!(store.entries.lock().unwrap().is_empty());
}

#[tokio::test]
async fn lost_answer_and_server_error_preserve_login_until_invalid_grant() {
    let server = bind().await;
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Memory::default());
    let mut c = app(&dir, store.clone());
    login(&mut c, &server, &[AccountId::new()], 1)
        .await
        .unwrap();
    for (status, body, expected) in [
        (0, "", Error::Offline),
        (500, "internal", Error::Unexpected),
        (400, r#"{"error":"invalid_grant"}"#, Error::LoggedOut),
    ] {
        let flow = async {
            let (s, r) = receive(&server).await;
            assert!(r.contains("refresh_token=private-refresh"));
            if status != 0 {
                reply(s, status, body).await;
            }
        };
        let result = tokio::join!(c.target(), flow).0;
        assert!(matches!(result,Err(e) if e==expected));
        assert_eq!(c.state().await.unwrap().logged_in, status != 400);
        assert_eq!(store.entries.lock().unwrap().is_empty(), status == 400);
    }
}

#[tokio::test]
async fn redirect_cannot_move_a_bearer_and_a_late_answer_is_discarded() {
    let server = bind().await;
    let other = bind().await;
    let dir = tempfile::tempdir().unwrap();
    let mut c = app(&dir, Arc::new(Memory::default()));
    let id = login(&mut c, &server, &[AccountId::new()], 3600)
        .await
        .unwrap()
        .current
        .unwrap()
        .id;
    let redirect = async {
        let (mut s, r) = receive(&server).await;
        assert!(r.contains("Bearer private-access"));
        s.write_all(
            format!(
                "HTTP/1.1 307 Redirect\r\nLocation: {}/elsewhere\r\nContent-Length: 0\r\n\r\n",
                origin(&other)
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    };
    let request = || c.request(id, Method::GET, "//other.invalid/", None, JSON);
    let test = async {
        assert!(matches!(
            tokio::join!(request(), redirect).0,
            Err(Failure(Error::Unexpected, Delivery::Answered))
        ))
    };
    login::first(test, async {
        other.accept().await.unwrap();
        panic!("followed redirect")
    })
    .await;
    let late = async {
        let (s, _) = receive(&server).await;
        c.disconnect().await.unwrap();
        reply(s, 200, "{}").await;
    };
    assert!(matches!(
        tokio::join!(request(), late).0,
        Err(Failure(Error::Cancelled, _))
    ));
}

#[tokio::test]
async fn a_request_that_never_left() {
    let dir = tempfile::tempdir().unwrap();
    let c = app(&dir, Arc::new(Memory::default()));
    let server = Address::parse("http://127.0.0.1:0").unwrap();
    let http = client::Http::new(c.settings.wait, c.settings.wait).unwrap();
    assert!(matches!(
        http.token(&server, &[]).await,
        Err(Failure(Error::Offline, Delivery::NotSent))
    ));
}

#[tokio::test]
async fn unauthorized_retries_only_once() {
    let server = bind().await;
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Memory::default());
    let mut c = app(&dir, store.clone());
    let id = login(&mut c, &server, &[AccountId::new()], 3600)
        .await
        .unwrap()
        .current
        .unwrap()
        .id;
    let flow = async {
        let (s, _) = receive(&server).await;
        reply(s, 401, "{}").await;
        rotate(&server).await;
        let (s, _) = receive(&server).await;
        assert!(store.entries.lock().unwrap()[&id.to_string()].ends_with("rotated"));
        reply(s, 401, "{}").await;
    };
    let result = tokio::join!(c.request(id, Method::GET, "envelopes", None, JSON), flow).0;
    assert!(matches!(
        result,
        Err(Failure(Error::LoggedOut, Delivery::Answered))
    ));
    assert!(c.state().await.unwrap().kept);
}

#[tokio::test]
async fn replacement_during_exchange_cannot_install_the_first_login() {
    let server = bind().await;
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Memory::default());
    let mut c = app(&dir, store.clone());
    let mut opened = browser(&mut c);
    let address = origin(&server);
    let first = IntegrationKeyId::new();
    let second = IntegrationKeyId::new();
    let handover = |url: Url| async move {
        let f = params(url);
        let url = Url::parse(&f["redirect_uri"]).unwrap();
        let host = url.socket_addrs(|| None).unwrap()[0];
        visit(
            &url,
            &format!("state={}&code=one", f["state"]),
            &host.to_string(),
        )
        .await;
    };
    let flow = async {
        handover(opened.recv().await.unwrap()).await;
        let (mut old, _) = receive(&server).await;
        let new = async {
            handover(opened.recv().await.unwrap()).await;
            let (s, _) = receive(&server).await;
            reply(s, 200, &grant("new", 3600)).await;
            userinfo(&server, &[AccountId::new()]).await;
        };
        tokio::join!(c.connect(&address, second), new).0.unwrap();
        // The app may already have closed the old socket.
        let _ = old
            .write_all(b"HTTP/1.1 400 Error\r\nContent-Length: 0\r\n\r\n")
            .await;
    };
    assert_eq!(
        tokio::join!(c.connect(&address, first), flow)
            .0
            .unwrap_err(),
        Error::Cancelled
    );
    assert_eq!(c.state().await.unwrap().current.unwrap().key, second);
    assert_eq!(store.entries.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn send_restart_retry_and_download() {
    use super::{
        envelopes::Session,
        sent::{List, Origins, Phase},
    };
    use serde_json::json;
    use signxline_core::EnvelopeId;
    let server = bind().await;
    let dir = tempfile::tempdir().unwrap();
    let mut c = app(&dir, Arc::new(Memory::default()));
    let account = AccountId::new();
    let r = login(&mut c, &server, &[account], 3600)
        .await
        .unwrap()
        .current
        .unwrap();
    let path = dir.path().join("sent.json");
    let docs = crate::document::Documents::default();
    let mut origins = Origins::default();
    let mut op = Session {
        c: &c,
        r,
        list: List::load(path.clone()).unwrap(),
        origins: &mut origins,
        docs: &docs,
    };
    let id = EnvelopeId::new();
    let root = format!("/restapi/v2.1/accounts/{account}/envelopes");
    let stop = tokio::sync::Notify::new();
    let check =
        |status: &str| json!({"envelopeId":id,"emailSubject":"a","status":status}).to_string();
    let flow = async {
        let (s, req) = receive(&server).await;
        assert!(req.starts_with(&format!("POST {root} ")));
        reply(s, 201, &check("created")).await;
        let (s, req) = receive(&server).await;
        assert!(req.starts_with(&format!("PUT {root}/{id} ")));
        assert!(List::load(path.clone()).unwrap().rows[0].state == Phase::Unknown);
        drop(s);
        let (s, req) = receive(&server).await;
        assert!(req.starts_with(&format!("GET {root}/{id} ")));
        reply(s, 200, &check("created")).await;
    };
    // As if the connection was from before the user was kept.
    let user = op.r.user.take();
    let outcome = tokio::join!(op.upload("{}".into(), &stop, (1, 1)), flow)
        .0
        .unwrap();
    assert!(user.is_some() && op.list.rows[0].user == user);
    assert!(outcome.state == Phase::Unknown);
    op.list = List::load(path.clone()).unwrap();
    for code in [400, 503] {
        let flow = async {
            let (s, req) = receive(&server).await;
            assert!(req.starts_with(&format!("PUT {root}/{id} ")));
            reply(
                s,
                code,
                r#"{"errorCode":"ENVELOPE_INVALID_STATUS","message":"private"}"#,
            )
            .await;
            let (s, req) = receive(&server).await;
            assert!(req.starts_with(&format!("GET {root}/{id} ")));
            reply(s, 200, &check("created")).await;
        };
        let result = tokio::join!(op.retry(id, true), flow).0.unwrap();
        assert!(result.state == Phase::Unknown);
    }
    // While the server has it, it stays on the list. One in the recycle bin, or that the server
    // doesn't know, can be taken off. No answer changes nothing.
    let mut deleted: serde_json::Value = serde_json::from_str(&check("created")).unwrap();
    deleted["deletedDateTime"] = json!("2027-01-01T00:00:00Z");
    for (code, body, gone) in [
        (
            200,
            format!(r#"{{"envelopes":[{}]}}"#, check("created")),
            false,
        ),
        (503, String::new(), false),
        (200, json!({"envelopes":[deleted]}).to_string(), true),
        (200, r#"{"envelopes":[]}"#.to_owned(), true),
    ] {
        let flow = async {
            let (s, req) = receive(&server).await;
            assert!(req.starts_with(&format!("GET {root}?envelope_ids={id} ")));
            reply(s, code, &body).await;
        };
        let result = tokio::join!(op.forget(id), flow).0;
        assert_eq!(result.is_ok(), gone, "{code} {body}");
        let saved = List::load(path.clone()).unwrap();
        assert_eq!(saved.rows.len(), usize::from(!gone));
        if gone {
            assert_eq!(op.forget(id).await, Err(Error::NotAllowed));
            op.list.prepare(&op.r, false).unwrap();
            op.list.add(&op.r, id, (1, 1), op.origins).unwrap();
        }
    }
    // Without a user, it can be somebody else's, whose envelopes the server hides.
    let user = op.list.rows[0].user.take();
    assert!(user.is_some());
    let flow = async {
        let (s, _) = receive(&server).await;
        reply(s, 200, r#"{"envelopes":[]}"#).await;
    };
    assert_eq!(tokio::join!(op.forget(id), flow).0, Err(Error::NotAllowed));
    op.list.rows[0].user = user;
    // One that was sent is void in the recycle bin.
    deleted["status"] = json!("voided");
    let flow = async {
        let (s, _) = receive(&server).await;
        reply(s, 200, &json!({"envelopes":[deleted]}).to_string()).await;
    };
    assert_eq!(tokio::join!(op.forget(id), flow).0, Err(Error::StillThere));
    assert!(List::load(path.clone()).unwrap().rows[0].state == Phase::Sent);
    op.list.rows[0].state = Phase::Unknown;
    let flow = async {
        let (s, req) = receive(&server).await;
        assert!(req.starts_with(&format!("GET {root}?envelope_ids={id} ")));
        reply(
            s,
            200,
            &format!(r#"{{"envelopes":[{}]}}"#, check("completed")),
        )
        .await;
        // This server ignores who sent it, so the list is the one of this computer. What
        // was just resolved isn't asked for twice.
        let (s, req) = receive(&server).await;
        assert!(req.contains("&count=1&user_id="));
        reply(
            s,
            200,
            &format!(r#"{{"envelopes":[{}],"totalSetSize":"7"}}"#, check("sent")),
        )
        .await;
    };
    let page = json!(tokio::join!(op.page(0), flow).0.unwrap());
    assert_eq!(page["items"][0]["id"], json!(id));
    assert_eq!(page["items"][0]["envelope"]["status"], "completed");
    assert_eq!(
        (&page["total"], &page["everywhere"]),
        (&json!(1), &json!(false))
    );
    assert!(List::load(path).unwrap().rows[0].state == Phase::Sent);
    assert_eq!(op.forget(id).await, Err(Error::AlreadySent));

    // One that answers for the sender. Its list has what this computer doesn't know.
    let other = EnvelopeId::new();
    let declined = json!({"envelopeId":other,"emailSubject":"b","status":"declined","recipients":{
        "signers":[{"name":"N","email":"e","status":"declined","routingOrder":"1","declinedReason":"Wrong price"}]}});
    assert!(matches!(op.detail(other).await, Err(Error::NotAllowed)));
    assert!(matches!(op.pdf(other, &stop).await, Err(Error::NotAllowed)));
    let flow = async {
        let (s, req) = receive(&server).await;
        assert!(req.contains("&count=1&user_id="));
        reply(s, 200, r#"{"envelopes":[],"totalSetSize":"0"}"#).await;
        let (s, req) = receive(&server).await;
        assert!(req.starts_with(&format!(
            "GET {root}?from_date=2000-01-01&status=sent,delivered,completed,declined,voided\
             &user_filter=sender&order_by=sent&order=desc&count=25&start_position=25 "
        )));
        let body = json!({"envelopes":[declined],"totalSetSize":"26"});
        reply(s, 200, &body.to_string()).await;
    };
    let page = json!(tokio::join!(op.page(25), flow).0.unwrap());
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["id"], json!(other));
    assert_eq!(
        (&page["total"], &page["everywhere"]),
        (&json!(26), &json!(true))
    );
    for status in ["declined", "created"] {
        let flow = async {
            let (s, _) = receive(&server).await;
            let mut body = declined.clone();
            body["status"] = json!(status);
            reply(s, 200, &body.to_string()).await;
        };
        match tokio::join!(op.detail(other), flow).0 {
            Ok(view) => {
                let view = json!(view);
                assert_eq!((status, &view["state"]), ("declined", &json!("sent")));
                assert_eq!(view["signers"][0]["reason"], "Wrong price");
            }
            Err(e) => assert_eq!((status, e), ("created", Error::Unexpected)),
        }
    }
    for cut in [true, false] {
        let flow = async {
            let (s, req) = receive(&server).await;
            assert!(req.starts_with(&format!("GET {root}/{id}?include=documents ")));
            reply(s,200,&json!({"envelopeId":id,"emailSubject":"a","status":"completed","envelopeDocuments":[{"documentId":"certificate"}]}).to_string()).await;
            let (mut s, req) = receive(&server).await;
            assert!(req.starts_with(&format!(
                "GET {root}/{id}/documents/combined?certificate=true "
            )));
            let n = if cut { 9 } else { 5 };
            s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/pdf\r\nContent-Length: {n}\r\nConnection: close\r\n\r\n%PDF-").as_bytes()).await.unwrap();
        };
        assert_eq!(tokio::join!(op.pdf(id, &stop), flow).0.is_err(), cut);
    }
}

#[tokio::test]
async fn cancellation_waits_for_rotated_token() {
    for method in [Method::POST, Method::GET] {
        let server = bind().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Memory::default());
        let mut c = app(&dir, store.clone());
        let r = login(&mut c, &server, &[AccountId::new()], 299)
            .await
            .unwrap()
            .current
            .unwrap();
        let stop = tokio::sync::Notify::new();
        let flow = async {
            let (socket, request) = receive(&server).await;
            assert!(request.contains("grant_type=refresh_token"));
            stop.notify_one();
            reply(socket, 200, &grant("rotated", 3600)).await;
        };
        let result = tokio::join!(
            c.transfer(r.id, method, "envelopes", None, JSON, Some(&stop)),
            flow
        )
        .0;
        assert!(matches!(result, Err(Failure(Error::Cancelled, _))));
        let saved = vault::get(&(store as vault::Store), r.id, &r.server, r.key)
            .await
            .unwrap();
        assert!(saved.as_str() == "rotated");
    }
}
