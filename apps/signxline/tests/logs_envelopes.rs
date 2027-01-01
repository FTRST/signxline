//! No document and no access code in the logs (Plan 1.3 Task 13; spec §10
//! "Logs"; the plan's "Review Focus" 4). One test creates envelopes through
//! the full API router (`signxline::server::router`, with its request
//! middleware), the system clock and a migrated SQLite store in a temporary
//! directory, as JSON and as multipart, each with a document and an access
//! code, once accepted and once refused, while `tracing-test` captures the
//! log of every crate. It then checks that the log holds the request lines
//! and no 32-byte window of the document in any form it could be logged in,
//! and not the code.
//!
//! A binary of its own, apart from `logs.rs` (the OAuth flow's test):
//! `tracing-test` keeps one log buffer per test binary, and the checks that
//! the capture saw a test's lines must not pass on another test's. The two
//! tests here share the buffer, so each such check names what only that
//! test's own requests log: a request line with a path under its own
//! account, which is new per test; and the DEBUG line of a refused body,
//! which only the first test logs (the second sends no malformed body). The
//! document and
//! the code are made by the test, per run, random enough that a match means
//! a leak. No assertion message prints a secret, a document or the log.
//!
//! `create_with_tabs_logs_no_values` (Plan 1.4b Task 13) does the same for
//! tabs and pages: a sent create whose tab values and labels, anchor string
//! and transformed field value are random tokens, then a `POST` of tabs, the
//! form data, a page image and the page list, while the log of every crate
//! is captured at every level (`tracing-test` with `no-env-filter` sets the
//! filter to `trace`), `debug` included. No token, no window of either PDF
//! sent or of its base64, and no window of a returned PNG may be in the log.

mod common;
#[path = "../../../crates/signxline-api/tests/common/pdf.rs"]
mod pdf;

use std::collections::{BTreeSet, HashSet};
use std::net::SocketAddr;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use signxline::server::router;
use signxline_api::ApiError;
use signxline_core::{AccountId, IntegrationKeyId, UserId};
use signxline_oauth::{SystemClock, TokenKeys, random};
use signxline_store::{
    Account, Builtin, IntegrationKey, Membership, RsaPublicKey, User, UserStatus,
};
use time::OffsetDateTime;
use tower::ServiceExt;
use uuid::Uuid;

/// The host `common::config` serves the OAuth and REST routes on.
const HOST: &str = "localhost";
const FORM: &str = "application/x-www-form-urlencoded";
const JWT_GRANT: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
const REDIRECT: &str = "https://app.example.test/cb";

// ------------------------------------------------------------ requests

struct Res {
    status: StatusCode,
    body: String,
}

async fn send(http: &Router, req: Request<Body>) -> Res {
    let res = http.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let body = to_bytes(res.into_body(), 1 << 20).await.unwrap().to_vec();
    Res {
        status,
        body: String::from_utf8(body).unwrap(),
    }
}

/// Every byte but RFC 3986 `unreserved` percent-encoded.
fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn urlencoded(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// A form `POST` to `path` on the OAuth host, with `cookie` and
/// `authorization` when given.
fn post_req(
    path: &str,
    form: &[(&str, &str)],
    cookie: Option<&str>,
    authorization: Option<&str>,
) -> Request<Body> {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, FORM);
    if let Some(cookie) = cookie {
        req = req.header(header::COOKIE, cookie);
    }
    if let Some(authorization) = authorization {
        req = req.header(header::AUTHORIZATION, authorization);
    }
    req.body(Body::from(urlencoded(form))).unwrap()
}

/// The access token and, when there is one, the refresh token of a `200`
/// grant.
fn granted(res: &Res, what: &str) -> (String, Option<String>) {
    assert_eq!(res.status, StatusCode::OK, "{what}");
    let v: Value = serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{what}: not JSON"));
    let access = v["access_token"]
        .as_str()
        .unwrap_or_else(|| panic!("{what}: no access token"))
        .to_owned();
    (access, v["refresh_token"].as_str().map(str::to_owned))
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// An RS256 assertion of `claims` signed by `pair`, with `kid`.
fn sign(kid: Uuid, claims: &Value, pair: &KeyPair) -> String {
    let header = json!({"alg": "RS256", "typ": "JWT", "kid": kid.to_string()});
    let mut s = b64(&serde_json::to_vec(&header).unwrap());
    s.push('.');
    s.push_str(&b64(&serde_json::to_vec(claims).unwrap()));
    let mut sig = vec![0u8; pair.public_modulus_len()];
    pair.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        s.as_bytes(),
        &mut sig,
    )
    .unwrap();
    s.push('.');
    s.push_str(&b64(&sig));
    s
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(char::from(DIGITS[usize::from(b >> 4)]));
        s.push(char::from(DIGITS[usize::from(b & 0x0f)]));
    }
    s
}

/// Whether `line` names `field` with exactly `value`: `field=value` and no
/// further path character after it, so `/oauth/login` is not
/// `/oauth/login/totp`.
fn has_field(line: &str, field: &str, value: &str) -> bool {
    let needle = format!("{field}={value}");
    line.match_indices(&needle).any(|(at, _)| {
        line[at + needle.len()..]
            .chars()
            .next()
            .is_none_or(|c| !path_char(c))
    })
}

/// Whether `c` can go on a path in a log line.
fn path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '.' | '~')
}

/// The whole log `tracing-test` captured in this binary, from every thread:
/// not only the lines inside this test's span, as sqlx and blocking tasks
/// log outside it.
fn captured_log() -> String {
    let buf = tracing_test::internal::global_buf()
        .lock()
        .expect("the log buffer")
        .clone();
    String::from_utf8_lossy(&buf).into_owned()
}

// ------------------------------------------------- envelope creates

/// How many bytes each window of the document, and of its base64, that is
/// looked for in the log has.
const WINDOW: usize = 32;
const BOUNDARY: &str = "sxl-logs-boundary-4c1f";

/// A PDF whose bytes are ASCII: the header, a comment line of eight random
/// tokens, then `x` bytes as the API tests' `pdf()` pads. The padding is
/// shorter than [`WINDOW`], so that every window of the bytes and of their
/// base64 holds part of the random line. In hex and in `Debug` a few windows
/// hold only the header or the padding, the same in every run: they can only
/// make the test fail where nothing leaked, never miss a leak.
fn random_pdf() -> Vec<u8> {
    let mut bytes = b"%PDF-1.7\n%".to_vec();
    for _ in 0..8 {
        let token = random::token().expose().to_owned();
        assert!(token.len() >= 20, "a token is too short to search for");
        bytes.extend_from_slice(token.as_bytes());
    }
    bytes.push(b'\n');
    bytes.extend_from_slice(&[b'x'; 16]);
    bytes
}

/// A multipart create: the definition, then `document` as the part of
/// document 1.
fn multipart(definition: &Value, document: &[u8]) -> (String, Vec<u8>) {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Type: application/json\r\n\
             Content-Disposition: form-data; name=\"envelopeDefinition\"\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&serde_json::to_vec(definition).unwrap());
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Type: application/pdf\r\n\
             Content-Disposition: form-data; name=\"file1\"; filename=\"doc1.pdf\"; \
             documentid=1\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(document);
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={BOUNDARY}"), body)
}

/// The answer is `want`: its status and its `errorCode`, as `error.rs`
/// answers it.
fn assert_refused(res: &Res, want: &ApiError, what: &str) {
    assert_eq!(res.status, want.status(), "{what}");
    let v: Value = serde_json::from_str(&res.body).unwrap_or_else(|_| panic!("{what}: not JSON"));
    assert_eq!(v["errorCode"].as_str(), Some(want.code()), "{what}");
}

/// A `POST` of `body` as `content_type` to `path` on the REST host (the
/// common config's hosts serve both), with the bearer `token`.
fn rest_post(path: &str, token: &str, content_type: &str, body: Vec<u8>) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body))
        .unwrap()
}

#[tokio::test]
#[tracing_test::traced_test]
async fn create_logs_no_document_or_code() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    TokenKeys::ensure_first(&*app.store, &app.keys, &SystemClock)
        .await
        .unwrap();
    let now = OffsetDateTime::now_utc();

    // An account; an integration key of it with an RSA key; an admin of it,
    // who consents to the key.
    let account = AccountId::new();
    let key = IntegrationKeyId::new();
    let kid = Uuid::new_v4();
    let pair = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let user = User {
        id: UserId::new(),
        email: format!("{}@example.test", hex(&random::bytes::<12>())),
        name: "Grace Hopper".to_owned(),
        password_hash: None,
        status: UserStatus::Active,
        created_at: now,
    };
    let scopes: BTreeSet<String> = ["signature", "impersonation"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let mut tx = app.store.begin().await.unwrap();
    tx.upsert_account(&Account {
        id: account,
        name: "Primary".to_owned(),
        wrapped_key: app.keys.new_account_key().1,
        settings: json!({}),
        created_at: now,
    })
    .await
    .unwrap();
    tx.insert_integration_key(&IntegrationKey {
        id: key,
        account_id: account,
        name: "Test app".to_owned(),
        redirect_uris: vec![REDIRECT.to_owned()],
        allowed_scopes: vec!["signature".to_owned(), "impersonation".to_owned()],
        created_at: now,
        disabled: false,
        members_only: false,
    })
    .await
    .unwrap();
    tx.add_rsa_key(&RsaPublicKey {
        kid,
        integration_key_id: key,
        spki_der: pair.public_key().as_der().unwrap().as_ref().to_vec(),
        created_at: now,
    })
    .await
    .unwrap();
    tx.upsert_user(&user).await.unwrap();
    tx.upsert_membership(&Membership {
        user_id: user.id,
        account_id: account,
        is_default: true,
        profile: Builtin::Admin.into(),
        status: signxline_store::MemberStatus::Active,
        added_at: None,
        closed_at: None,
    })
    .await
    .unwrap();
    tx.widen_consent(user.id, key, &scopes, now).await.unwrap();
    tx.commit().await.unwrap();

    // The full API router, as `serve` runs it, from one client address.
    let peer = SocketAddr::from(([127, 0, 0, 1], 40000));
    let http = router(app.clone(), &common::render_setup()).layer(MockConnectInfo(peer));

    // A `signature` token from the JWT grant.
    let iat = OffsetDateTime::now_utc().unix_timestamp();
    let claims = json!({
        "iss": key.to_string(),
        "sub": user.id.to_string(),
        "aud": HOST,
        "iat": iat,
        "exp": iat + 3600,
        "scope": "signature impersonation",
    });
    let assertion = sign(kid, &claims, &pair);
    let form = [("grant_type", JWT_GRANT), ("assertion", assertion.as_str())];
    let res = send(&http, post_req("/oauth/token", &form, None, None)).await;
    let (access, _) = granted(&res, "the JWT grant");

    // The document, its base64 and the access code, new per run.
    let document = random_pdf();
    let base64 = STANDARD.encode(&document);
    let code = random::token().expose().to_owned();
    let signer = json!({
        "recipientId": "1",
        "name": "Signer 1",
        "email": "signer1@example.test",
        "routingOrder": "1",
        "accessCode": code,
    });
    let path = format!("/restapi/v2.1/accounts/{account}/envelopes");

    // A JSON create, with the document inline.
    let definition = json!({
        "documents": [{"documentId": "1", "name": "doc1.pdf", "documentBase64": base64}],
        "recipients": {"signers": [signer.clone()]},
    });
    let body = serde_json::to_vec(&definition).unwrap();
    let res = send(&http, rest_post(&path, &access, "application/json", body)).await;
    assert_eq!(res.status, StatusCode::CREATED, "the JSON create");

    // A multipart create, with the document in its part.
    let definition = json!({
        "documents": [{"documentId": "1", "name": "doc1.pdf"}],
        "recipients": {"signers": [signer.clone()]},
    });
    let (content_type, body) = multipart(&definition, &document);
    let res = send(&http, rest_post(&path, &access, &content_type, body)).await;
    assert_eq!(res.status, StatusCode::CREATED, "the multipart create");

    // The same two creates, refused by the field check for a recipient
    // type this release does not take (`seals`, D-0005).
    let seals = ApiError::NotImplementedInThisRelease { field: "seals" };
    let definition = json!({
        "documents": [{"documentId": "1", "name": "doc1.pdf", "documentBase64": base64}],
        "recipients": {"signers": [signer.clone()], "seals": []},
    });
    let json_body = serde_json::to_vec(&definition).unwrap();
    let res = send(
        &http,
        rest_post(&path, &access, "application/json", json_body.clone()),
    )
    .await;
    assert_refused(&res, &seals, "the JSON create with seals");
    let definition = json!({
        "documents": [{"documentId": "1", "name": "doc1.pdf"}],
        "recipients": {"signers": [signer.clone()], "seals": []},
    });
    let (content_type, body) = multipart(&definition, &document);
    let res = send(&http, rest_post(&path, &access, &content_type, body)).await;
    assert_refused(&res, &seals, "the multipart create with seals");

    // Two malformed creates that still carry the document and the code: the
    // paths that log "request body refused" at DEBUG. JSON with a stray
    // byte at its end, and a multipart body cut before its closing boundary
    // (its document part read up to the end of the body).
    let malformed = ApiError::InvalidRequestBody { path: None };
    let mut body = json_body;
    body.push(b'}');
    let res = send(&http, rest_post(&path, &access, "application/json", body)).await;
    assert_refused(&res, &malformed, "the malformed JSON create");
    let definition = json!({
        "documents": [{"documentId": "1", "name": "doc1.pdf"}],
        "recipients": {"signers": [signer]},
    });
    let (content_type, mut body) = multipart(&definition, &document);
    let end = format!("\r\n--{BOUNDARY}--\r\n");
    assert!(body.ends_with(end.as_bytes()), "the closing boundary");
    body.truncate(body.len() - end.len());
    let res = send(&http, rest_post(&path, &access, &content_type, body)).await;
    assert_refused(&res, &malformed, "the cut multipart create");

    // The log holds the request lines of the creates, so the capture saw
    // them, and lines below INFO.
    let log = captured_log();
    assert!(
        log.lines()
            .any(|line| line.contains("request done") && has_field(line, "path", &path)),
        "no request line for the creates"
    );
    assert!(
        log.lines()
            .any(|line| line.contains(" DEBUG ") && line.contains("request body refused")),
        "no DEBUG refusal line was captured"
    );

    // No 32-byte window of the document is in it, in any form it could be
    // logged in (its bytes, their base64 and base64url, their `Debug` and
    // their hex), in linear time: every window of the log in a set, then a
    // lookup per window. The message names which, never the value.
    let seen: HashSet<&[u8]> = log.as_bytes().windows(WINDOW).collect();
    let debug = format!("{document:?}");
    let base64url = b64(&document);
    let hexed = hex(&document);
    for (what, value) in [
        ("the document", document.as_slice()),
        ("the document's base64", base64.as_bytes()),
        ("the document's base64url", base64url.as_bytes()),
        ("the document's Debug", debug.as_bytes()),
        ("the document's hex", hexed.as_bytes()),
    ] {
        assert!(value.len() >= WINDOW, "{what} is shorter than a window");
        assert!(
            !value.windows(WINDOW).any(|w| seen.contains(w)),
            "{what} is in the log, in whole or in part"
        );
    }
    // The code, as it is and in the forms its bytes could be logged in.
    for (what, value) in [
        ("the access code", code.clone()),
        ("the access code's base64", STANDARD.encode(&code)),
        ("the access code's base64url", b64(code.as_bytes())),
        ("the access code's hex", hex(code.as_bytes())),
    ] {
        assert!(!log.contains(value.as_str()), "{what} is in the log");
    }
}

// ------------------------------------------------- tabs and pages (1.4b)

/// The signature every PNG file starts with.
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

/// An account; an admin of it who consents to an integration key of it;
/// the full API router, as `serve` runs it, with a render setup whose pool
/// starts the real binary (`common::render_setup()`); and the admin's
/// `signature` token from the JWT grant.
struct Api {
    _dir: tempfile::TempDir,
    http: Router,
    account: AccountId,
    access: String,
}

async fn api() -> Api {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    TokenKeys::ensure_first(&*app.store, &app.keys, &SystemClock)
        .await
        .unwrap();
    let now = OffsetDateTime::now_utc();

    let account = AccountId::new();
    let key = IntegrationKeyId::new();
    let kid = Uuid::new_v4();
    let pair = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let user = User {
        id: UserId::new(),
        email: format!("{}@example.test", hex(&random::bytes::<12>())),
        name: "Grace Hopper".to_owned(),
        password_hash: None,
        status: UserStatus::Active,
        created_at: now,
    };
    let scopes: BTreeSet<String> = ["signature", "impersonation"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let mut tx = app.store.begin().await.unwrap();
    tx.upsert_account(&Account {
        id: account,
        name: "Primary".to_owned(),
        wrapped_key: app.keys.new_account_key().1,
        settings: json!({}),
        created_at: now,
    })
    .await
    .unwrap();
    tx.insert_integration_key(&IntegrationKey {
        id: key,
        account_id: account,
        name: "Test app".to_owned(),
        redirect_uris: vec![REDIRECT.to_owned()],
        allowed_scopes: vec!["signature".to_owned(), "impersonation".to_owned()],
        created_at: now,
        disabled: false,
        members_only: false,
    })
    .await
    .unwrap();
    tx.add_rsa_key(&RsaPublicKey {
        kid,
        integration_key_id: key,
        spki_der: pair.public_key().as_der().unwrap().as_ref().to_vec(),
        created_at: now,
    })
    .await
    .unwrap();
    tx.upsert_user(&user).await.unwrap();
    tx.upsert_membership(&Membership {
        user_id: user.id,
        account_id: account,
        is_default: true,
        profile: Builtin::Admin.into(),
        status: signxline_store::MemberStatus::Active,
        added_at: None,
        closed_at: None,
    })
    .await
    .unwrap();
    tx.widen_consent(user.id, key, &scopes, now).await.unwrap();
    tx.commit().await.unwrap();

    let peer = SocketAddr::from(([127, 0, 0, 1], 40000));
    let http = router(app.clone(), &common::render_setup()).layer(MockConnectInfo(peer));

    let iat = OffsetDateTime::now_utc().unix_timestamp();
    let claims = json!({
        "iss": key.to_string(),
        "sub": user.id.to_string(),
        "aud": HOST,
        "iat": iat,
        "exp": iat + 3600,
        "scope": "signature impersonation",
    });
    let assertion = sign(kid, &claims, &pair);
    let form = [("grant_type", JWT_GRANT), ("assertion", assertion.as_str())];
    let res = send(&http, post_req("/oauth/token", &form, None, None)).await;
    let (access, _) = granted(&res, "the JWT grant");
    Api {
        _dir: dir,
        http,
        account,
        access,
    }
}

/// A random token of 32 hex digits, new per call: one word, so that it can
/// be found as an anchor in a PDF's text, and random enough that a match in
/// the log means a leak.
fn secret() -> String {
    hex(&random::bytes::<16>())
}

/// A `GET` of `path` on the REST host with the bearer `token`.
fn rest_get(path: &str, token: &str) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(path)
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap()
}

/// `req`'s status and raw body, read up to 32 MiB: a page image is binary,
/// and a page list holds images.
async fn send_bytes(http: &Router, req: Request<Body>) -> (StatusCode, Vec<u8>) {
    let res = http.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let body = to_bytes(res.into_body(), 32 << 20).await.unwrap().to_vec();
    (status, body)
}

/// Signer `id` in routing order `order`.
fn signer_of(id: u32, order: u32) -> Value {
    json!({
        "recipientId": id.to_string(),
        "name": format!("Signer {id}"),
        "email": format!("signer{id}@example.test"),
        "routingOrder": order.to_string(),
    })
}

/// A text tab on page 1 of document 1 at x 100 and `y`, with `label` and
/// `value`.
fn text_tab(y: &str, label: &str, value: &str) -> Value {
    json!({
        "documentId": "1", "pageNumber": "1", "xPosition": "100", "yPosition": y,
        "tabLabel": label, "value": value,
    })
}

/// Plan 1.4b Task 13: no tab value, label, anchor string or field value,
/// no part of a document sent, and no part of a page image, is logged. The
/// capture holds every level (see the module comment); the test asserts its
/// own request line, not a `debug` line, as no `debug` line is sure to be
/// logged for requests that succeed.
#[tokio::test]
#[tracing_test::traced_test]
async fn create_with_tabs_logs_no_values() {
    let api = api().await;
    let http = &api.http;
    let access = api.access.as_str();

    // Every value, label, anchor and field value, new per run.
    let text_value = secret();
    let text_label = secret();
    let anchor = secret();
    let field_value = secret();
    let posted_value = secret();
    let posted_label = secret();

    // Document 1 shows the anchor in its text. Document 2 is a form whose
    // text field (its name carries no type) holds the field value; it is
    // transformed into a text tab of signer 1.
    let shown = pdf::pdf(&[pdf::Page::with_text(&format!("Sign {anchor} here"))]);
    let form = pdf::Doc::new(vec![pdf::Page::default()])
        .field(pdf::text_field(
            "notes",
            1,
            [72.0, 600.0, 272.0, 620.0],
            Some(field_value.as_str()),
        ))
        .build();
    let mut one = signer_of(1, 1);
    one["tabs"] = json!({
        "signHereTabs": [{"anchorString": anchor}],
        "textTabs": [text_tab("100", &text_label, &text_value)],
    });
    let definition = json!({
        "status": "sent",
        "emailSubject": "Tabs and pages",
        "documents": [
            {"documentId": "1", "name": "doc1.pdf", "documentBase64": STANDARD.encode(&shown)},
            {"documentId": "2", "name": "doc2.pdf", "documentBase64": STANDARD.encode(&form),
             "transformPdfFields": "true"},
        ],
        "recipients": {"signers": [one, signer_of(2, 2)]},
    });

    // The create, sent at once: prepared in the call.
    let envelopes = format!("/restapi/v2.1/accounts/{}/envelopes", api.account);
    let body = serde_json::to_vec(&definition).unwrap();
    let res = send(
        http,
        rest_post(&envelopes, access, "application/json", body),
    )
    .await;
    assert_eq!(res.status, StatusCode::CREATED, "the create");
    let created: Value = serde_json::from_str(&res.body).expect("the summary is JSON");
    assert_eq!(created["status"], "sent", "the create");
    let id = created["envelopeId"].as_str().expect("an envelopeId");
    let envelope = format!("{envelopes}/{id}");

    // The work happened: signer 1 holds the anchor tab, placed on page 1 of
    // document 1, the transformed tab with the field's value, and the text
    // tab sent.
    let res = send(
        http,
        rest_get(&format!("{envelope}/recipients/1/tabs"), access),
    )
    .await;
    assert_eq!(res.status, StatusCode::OK, "signer 1's tabs");
    let tabs: Value = serde_json::from_str(&res.body).expect("the tabs are JSON");
    let signs = tabs["signHereTabs"].as_array().expect("signHere tabs");
    let placed = |t: &Value| {
        t["anchorString"] == anchor.as_str() && t["documentId"] == "1" && t["pageNumber"] == "1"
    };
    assert!(signs.iter().any(placed), "the anchor tab was not placed");
    let texts = tabs["textTabs"].as_array().expect("text tabs");
    let holds = |value: &str| texts.iter().any(|t| t["value"] == value);
    assert!(holds(field_value.as_str()), "no transformed tab's value");
    assert!(holds(text_value.as_str()), "no text tab's value");

    // A `POST` of a tab for signer 2, who is still `created`.
    let body = json!({"textTabs": [text_tab("200", &posted_label, &posted_value)]});
    let body = serde_json::to_vec(&body).unwrap();
    let path = format!("{envelope}/recipients/2/tabs");
    let res = send(http, rest_post(&path, access, "application/json", body)).await;
    assert_eq!(res.status, StatusCode::CREATED, "the POST of tabs");
    let posted: Value = serde_json::from_str(&res.body).expect("the POST answers JSON");
    let items = posted["textTabs"].as_array().expect("the posted text tabs");
    assert_eq!(items.len(), 1, "the posted text tabs");
    assert!(
        items[0].get("errorDetails").is_none(),
        "the posted tab failed"
    );

    // The form data holds the values.
    let form_data = format!("{envelope}/form_data");
    let res = send(http, rest_get(&form_data, access)).await;
    assert_eq!(res.status, StatusCode::OK, "the form data");
    assert!(
        res.body.contains(text_value.as_str()),
        "the form data lacks the text tab's value"
    );
    assert!(
        res.body.contains(field_value.as_str()),
        "the form data lacks the transformed tab's value"
    );

    // Page 1's image, and the page list with its image.
    let path = format!("{envelope}/documents/1/pages/1/page_image");
    let (status, png) = send_bytes(http, rest_get(&path, access)).await;
    assert_eq!(status, StatusCode::OK, "the page image");
    assert!(png.starts_with(PNG_MAGIC), "the page image is not a PNG");
    let path = format!("{envelope}/documents/1/pages");
    let (status, body) = send_bytes(http, rest_get(&path, access)).await;
    assert_eq!(status, StatusCode::OK, "the pages");
    let listed: Value = serde_json::from_slice(&body).expect("the pages are JSON");
    let pages = listed["pages"].as_array().expect("the pages");
    assert_eq!(pages.len(), 1, "the pages");
    let listed_base64 = pages[0]["imageBytes"].as_str().expect("the image bytes");
    let listed_png = STANDARD
        .decode(listed_base64)
        .expect("the image bytes are base64");
    assert!(
        listed_png.starts_with(PNG_MAGIC),
        "the listed image is not a PNG"
    );

    // The log holds the request line of the form data, so the capture saw
    // this test's requests.
    let log = captured_log();
    assert!(
        log.lines()
            .any(|line| line.contains("request done") && has_field(line, "path", &form_data)),
        "no request line for the form data"
    );

    // No token is in it, as it is or in base64 or base64url.
    for (what, token) in [
        ("a tab value", &text_value),
        ("a tab label", &text_label),
        ("the anchor string", &anchor),
        ("the transformed field's value", &field_value),
        ("the posted tab's value", &posted_value),
        ("the posted tab's label", &posted_label),
    ] {
        for (shape, value) in [
            ("as is", token.clone()),
            ("base64", STANDARD.encode(token)),
            ("base64url", b64(token.as_bytes())),
        ] {
            assert!(
                !log.contains(value.as_str()),
                "{what} ({shape}) is in the log"
            );
        }
    }

    // No 32-byte window of either image, or of its base64, is in it: every
    // window of the log in a set, then a lookup per window.
    let seen: HashSet<&[u8]> = log.as_bytes().windows(WINDOW).collect();
    // The documents' windows also cover a token logged inside a dump of
    // the request body, at any offset of its base64.
    let image_base64 = STANDARD.encode(&png);
    let shown_base64 = STANDARD.encode(&shown);
    let form_base64 = STANDARD.encode(&form);
    for (what, value) in [
        ("document 1", shown.as_slice()),
        ("document 1's base64", shown_base64.as_bytes()),
        ("document 2", form.as_slice()),
        ("document 2's base64", form_base64.as_bytes()),
        ("the page image", png.as_slice()),
        ("the page image's base64", image_base64.as_bytes()),
        ("the listed image", listed_png.as_slice()),
        ("the listed image's base64", listed_base64.as_bytes()),
    ] {
        assert!(value.len() >= WINDOW, "{what} is shorter than a window");
        assert!(
            !value.windows(WINDOW).any(|w| seen.contains(w)),
            "{what} is in the log, in whole or in part"
        );
    }
}
