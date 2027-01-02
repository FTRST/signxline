//! The OAuth router in process (Plan 1.2 Task 7): host routing (D-0120),
//! `no-store`, and the token endpoint's shell (D-0121). The store is a
//! throwaway SQLite file and the master key is made by the test.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, Version, header};
use axum::response::IntoResponse;
use signxline_core::{KeyRing, MasterKey};
use signxline_oauth::{
    Clock, FixedClock, HostsConfig, Limiter, LimitsConfig, OAuthError, OAuthState, ScopeLog,
    TokenKeys, router,
};
use signxline_store::Store;
use signxline_store::sqlite::SqliteStore;
use time::OffsetDateTime;
use tower::ServiceExt;

const OAUTH_HOST: &str = "auth.example";
const REST_HOST: &str = "api.example";
const FORM: &str = "application/x-www-form-urlencoded";

/// Every OAuth address with the method it answers.
const ROUTES: [(&str, &str); 5] = [
    ("POST", "/oauth/token"),
    ("GET", "/oauth/auth"),
    ("GET", "/oauth/userinfo"),
    ("GET", "/logout"),
    ("GET", "/oauth/logout"),
];

struct Env {
    _dir: tempfile::TempDir,
    app: Router,
}

/// The router on a migrated SQLite store in a temporary directory, a fresh
/// master key and a fixed clock, with one OAuth and one REST host.
async fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let url = format!(
        "sqlite://{}?mode=rwc",
        dir.path().join("db.sqlite").display()
    );
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open(&url).await.unwrap());
    store.migrate().await.unwrap();
    let keyring = KeyRing::new(MasterKey::generate());
    let now = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
    let clock: Arc<dyn Clock> = Arc::new(FixedClock::new(now));
    let state = OAuthState {
        signup: Default::default(),
        oidc: None,
        account_oidc: None,
        token_keys: TokenKeys::new(store.clone(), keyring.clone(), clock.clone()),
        store,
        keyring,
        clock,
        hosts: HostsConfig {
            oauth: vec![OAUTH_HOST.to_owned()],
            rest: vec![REST_HOST.to_owned()],
        },
        limits: LimitsConfig::default(),
        dev_http: true,
        scope_log: ScopeLog::default(),
        limiter: Limiter::default(),
    };
    // Every request comes from one client address.
    let peer = SocketAddr::from(([192, 0, 2, 1], 40000));
    Env {
        _dir: dir,
        app: router(Arc::new(state)).layer(MockConnectInfo(peer)),
    }
}

/// A request for `path` with `Host: host` (none when `None`) and no body.
fn request(method: &str, path: &str, host: Option<&str>) -> Request<Body> {
    let mut req = Request::builder()
        .method(Method::from_bytes(method.as_bytes()).unwrap())
        .uri(path);
    if let Some(host) = host {
        req = req.header(header::HOST, host);
    }
    req.body(Body::empty()).unwrap()
}

/// A form POST to `/oauth/token` on the OAuth host.
fn token_request(body: &str) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/oauth/token")
        .header(header::HOST, OAUTH_HOST)
        .header(header::CONTENT_TYPE, FORM)
        .body(Body::from(body.to_owned()))
        .unwrap()
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = to_bytes(res.into_body(), 1 << 20).await.unwrap().to_vec();
    (status, headers, body)
}

/// The status and the JSON body of `res`.
async fn json(res: axum::response::Response) -> (StatusCode, HeaderMap, serde_json::Value) {
    let status = res.status();
    let headers = res.headers().clone();
    let body = to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (status, headers, serde_json::from_slice(&body).unwrap())
}

fn assert_no_store(headers: &HeaderMap, what: &str) {
    assert_eq!(
        headers.get(header::CACHE_CONTROL).map(|v| v.as_bytes()),
        Some(&b"no-store"[..]),
        "{what}"
    );
    assert_eq!(
        headers.get(header::PRAGMA).map(|v| v.as_bytes()),
        Some(&b"no-cache"[..]),
        "{what}"
    );
}

#[tokio::test]
async fn oauth_on_other_host_is_404() {
    let e = env().await;
    for (method, path) in ROUTES {
        for host in [Some(REST_HOST), Some("other.example"), Some("::1"), None] {
            let (status, headers, body) = send(&e.app, request(method, path, host)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path} on {host:?}");
            assert!(body.is_empty(), "{method} {path} on {host:?}: {body:?}");
            assert!(
                headers.get(header::CONTENT_TYPE).is_none(),
                "{method} {path} on {host:?}"
            );
        }
        let (status, _, _) = send(&e.app, request(method, path, Some(OAUTH_HOST))).await;
        assert_ne!(
            status,
            StatusCode::NOT_FOUND,
            "{method} {path} on the OAuth host"
        );
    }
}

/// A method an OAuth address does not answer is refused like any other
/// request off the OAuth hosts: `404`, not `405`, so another host learns
/// nothing about the routes.
#[tokio::test]
async fn wrong_method_on_other_host_is_404() {
    let e = env().await;
    for (method, path) in [("GET", "/oauth/token"), ("POST", "/logout")] {
        let (status, headers, body) = send(&e.app, request(method, path, Some(REST_HOST))).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
        assert!(body.is_empty(), "{method} {path}");
        assert!(headers.get(header::ALLOW).is_none(), "{method} {path}");
        // On the OAuth host: 405, and no-store like every answer there.
        let (status, headers, _) = send(&e.app, request(method, path, Some(OAUTH_HOST))).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
        assert_no_store(&headers, path);
    }
}

#[tokio::test]
async fn oauth_host_with_port_and_case_matches() {
    let e = env().await;
    for host in ["Auth.Example:8443", "AUTH.EXAMPLE", "auth.example:80"] {
        let (status, _, _) = send(&e.app, request("GET", "/oauth/auth", Some(host))).await;
        // Served (Task 10): a request without parameters gets the 400
        // error page.
        assert_eq!(status, StatusCode::BAD_REQUEST, "{host}");
    }
    // A longer name that starts with the OAuth host is another host.
    for host in ["auth.example.other", "xauth.example", "auth.example:x"] {
        let (status, _, _) = send(&e.app, request("GET", "/oauth/auth", Some(host))).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{host}");
    }
}

#[tokio::test]
async fn oauth_http2_authority_used() {
    let e = env().await;
    let h2 = |uri: &str, host: &str| {
        Request::builder()
            .version(Version::HTTP_2)
            .uri(uri)
            .header(header::HOST, host)
            .body(Body::empty())
            .unwrap()
    };
    let served = h2("https://Auth.Example:8443/oauth/auth", "other.example");
    let (status, _, _) = send(&e.app, served).await;
    // Served (Task 10): no parameters, so the 400 error page.
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let refused = h2("https://other.example/oauth/auth", OAUTH_HOST);
    let (status, _, body) = send(&e.app, refused).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.is_empty());
}

#[tokio::test]
async fn token_response_no_store() {
    let e = env().await;
    let (status, headers, _) = send(&e.app, token_request("grant_type=client_credentials")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_no_store(&headers, "an error");
    for (method, path) in &ROUTES[1..] {
        let (status, headers, body) = send(&e.app, request(method, path, Some(OAUTH_HOST))).await;
        if *path == "/oauth/auth" {
            // Built in Task 10: without parameters, the 400 error page,
            // never a redirect.
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
            assert!(headers.get(header::LOCATION).is_none(), "{path}");
            assert_eq!(
                headers.get(header::CONTENT_TYPE).map(|v| v.as_bytes()),
                Some(&b"text/html; charset=utf-8"[..]),
                "{path}"
            );
            assert!(!body.is_empty(), "{path}");
        } else if *path == "/oauth/userinfo" {
            // Built in Task 9: without a bearer token, 401 with a plain
            // challenge (RFC 6750 §3.1).
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
            assert_eq!(
                headers.get(header::WWW_AUTHENTICATE).map(|v| v.as_bytes()),
                Some(&b"Bearer"[..]),
                "{path}"
            );
            assert!(body.is_empty(), "{path}");
        } else {
            // Built in Task 13: logout without a cookie or a query gets the
            // signed-out page, and the session cookie is deleted.
            assert!(path.ends_with("/logout"), "{path}");
            assert_eq!(status, StatusCode::OK, "{path}");
            assert!(headers.get(header::LOCATION).is_none(), "{path}");
            assert_eq!(
                headers.get(header::CONTENT_TYPE).map(|v| v.as_bytes()),
                Some(&b"text/html; charset=utf-8"[..]),
                "{path}"
            );
            assert!(!body.is_empty(), "{path}");
            let cookies: Vec<&[u8]> = headers
                .get_all(header::SET_COOKIE)
                .iter()
                .map(|v| v.as_bytes())
                .collect();
            assert_eq!(
                cookies,
                [&b"signxline_session=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax"[..]],
                "{path}"
            );
        }
        assert_no_store(&headers, path);
    }
}

#[tokio::test]
async fn unknown_grant_type_unsupported() {
    let e = env().await;
    for grant in [
        "client_credentials",
        "password",
        "implicit",
        // The JWT bearer grant is offered since Task 8 (tests/jwt_grant.rs);
        // another URN grant, still unsupported, keeps a value with colons.
        "urn:ietf:params:oauth:grant-type:saml2-bearer",
        // The authorization code and refresh grants are offered since
        // Task 12 (tests/code_grant.rs).
        "no-such-grant",
    ] {
        let body = format!("grant_type={}&scope=signature", grant.replace(':', "%3A"));
        let res = e.app.clone().oneshot(token_request(&body)).await.unwrap();
        let (status, headers, value) = json(res).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{grant}");
        assert_eq!(value["error"], "unsupported_grant_type", "{grant}");
        let description = value["error_description"].as_str().expect("a description");
        assert!(!description.contains(grant), "{grant}: {description}");
        assert_eq!(
            headers.get(header::CONTENT_TYPE).unwrap(),
            "application/json",
            "{grant}"
        );
    }

    // No grant_type, an empty or a repeated one, another content type, or
    // a body that is not a form: invalid_request.
    let mut cases: Vec<Request<Body>> = [
        "scope=signature",
        "",
        "grant_type=",
        "grant_type=password&grant_type=password",
        "grant_type=client_credentials&grant_type=password",
    ]
    .into_iter()
    .map(token_request)
    .collect();
    cases.push(
        Request::builder()
            .method(Method::POST)
            .uri("/oauth/token")
            .header(header::HOST, OAUTH_HOST)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"grant_type":"client_credentials"}"#))
            .unwrap(),
    );
    cases.push(request("POST", "/oauth/token", Some(OAUTH_HOST)));
    for (i, req) in cases.into_iter().enumerate() {
        let res = e.app.clone().oneshot(req).await.unwrap();
        let (status, _, value) = json(res).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "case {i}");
        assert_eq!(value["error"], "invalid_request", "case {i}");
    }

    // invalid_client: 401 with a Basic challenge; server_error: 500.
    let (status, headers, value) = json(OAuthError::InvalidClient.into_response()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        headers.get(header::WWW_AUTHENTICATE).unwrap(),
        r#"Basic realm="signxline""#
    );
    assert_eq!(value["error"], "invalid_client");
    assert!(value["error_description"].is_string());
    let (status, _, value) = json(OAuthError::ServerError.into_response()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(value["error"], "server_error");
    let (status, headers, _) = json(OAuthError::InvalidGrant.into_response()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(headers.get(header::WWW_AUTHENTICATE).is_none());
}
