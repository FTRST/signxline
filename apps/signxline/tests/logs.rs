//! No secret in the logs (Plan 1.2 Task 16; spec §2 anti-goals and §11
//! "Logs"; the plan's "Review Focus" 3). One test drives a whole
//! authorization code flow with a password and TOTP, a refresh,
//! `/oauth/userinfo`, a JWT grant and logout through the full API router
//! (`signxline::server::router`, with its request middleware), the system
//! clock and a migrated SQLite store in a temporary directory, while
//! `tracing-test` captures the log of every crate. It then checks that the
//! log holds the request lines and none of the secrets the flow saw or sent.
//!
//! One test only: `tracing-test` keeps one log buffer per test binary.
//! Every password, secret, key, code and token is made by the test, per
//! run, and long and random enough that a substring match means a leak. No
//! assertion message prints a secret or the log.

mod common;

use std::net::SocketAddr;
use std::time::Duration as StdDuration;

use aws_lc_rs::digest;
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use signxline::server::router;
use signxline_core::totp::{base32_encode, totp_code, totp_step};
use signxline_core::{AccountId, IntegrationKeyId, Secret, SecretPurpose, UserId};
use signxline_oauth::password::hash_password;
use signxline_oauth::{SystemClock, TokenKeys, random};
use signxline_store::{
    Account, Builtin, IntegrationKey, Membership, RsaPublicKey, User, UserStatus,
};
use time::OffsetDateTime;
use tower::ServiceExt;
use uuid::Uuid;

/// The first OAuth host of `common::config`; every request carries it.
const HOST: &str = "localhost";
const FORM: &str = "application/x-www-form-urlencoded";
const JWT_GRANT: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
const REDIRECT: &str = "https://app.example.test/cb";
/// The cookies of `dev` mode over plain HTTP, which `common::config` is.
const PRE: &str = "signxline_pre";
const SESSION: &str = "signxline_session";
const TOTP_FORM: &str = "<form method=\"post\" action=\"/oauth/login/totp\">";
const CONSENT_FORM: &str = "<form method=\"post\" action=\"/oauth/consent\">";

// ------------------------------------------------------------ requests

struct Res {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

async fn send(http: &Router, req: Request<Body>) -> Res {
    let res = http.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = to_bytes(res.into_body(), 1 << 20).await.unwrap().to_vec();
    Res {
        status,
        headers,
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

/// The value the one `Set-Cookie` of `res` for `name` sets.
fn cookie_value(res: &Res, name: &str) -> String {
    let prefix = format!("{name}=");
    let found: Vec<&str> = res
        .headers
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap())
        .filter(|c| c.starts_with(&prefix))
        .collect();
    assert_eq!(found.len(), 1, "one Set-Cookie for {name}");
    found[0][prefix.len()..]
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

/// The value of the page's hidden field `name`.
fn hidden(body: &str, name: &str) -> String {
    let marker = format!("name=\"{name}\" value=\"");
    let start = body
        .find(&marker)
        .unwrap_or_else(|| panic!("no {name} on the page"))
        + marker.len();
    let end = start + body[start..].find('"').expect("the value ends");
    body[start..end].to_owned()
}

/// A `GET` of `uri` on the OAuth host, with `cookie` and `bearer` when
/// given.
fn get_req(uri: &str, cookie: Option<&str>, bearer: Option<&str>) -> Request<Body> {
    let mut req = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .header(header::HOST, HOST);
    if let Some(cookie) = cookie {
        req = req.header(header::COOKIE, cookie);
    }
    if let Some(token) = bearer {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    req.body(Body::empty()).unwrap()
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

/// The last of the three parts of a JWT: its signature.
fn signature_of(jwt: &str) -> &str {
    jwt.rsplit('.').next().expect("a JWT")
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

/// Waits into the next 30 s TOTP step when fewer than 3 s are left in this
/// one, so that a code computed right after is still current when posted.
async fn leave_room_in_step() {
    let millis = OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000;
    let left = 30_000 - millis.rem_euclid(30_000);
    if left < 3_000 {
        let wait = u64::try_from(left).expect("under three seconds") + 100;
        tokio::time::sleep(StdDuration::from_millis(wait)).await;
    }
}

// --------------------------------------------------------- the secrets

/// Every secret value the flow saw or sent, each with what it is.
#[derive(Default)]
struct Secrets(Vec<(&'static str, String)>);

impl Secrets {
    /// Keeps `value` as `kind`. It must be long enough that finding it in
    /// the log by chance is out of the question.
    fn add(&mut self, kind: &'static str, value: &str) {
        assert!(value.len() >= 20, "{kind} is too short to search for");
        self.0.push((kind, value.to_owned()));
    }
}

/// Whether `code` (six digits) is in `log` with no ASCII letter or digit
/// right before or after it. Six digits alone would match by chance inside
/// timestamps, IDs and durations; a code that leaked stands as a value of
/// its own.
fn contains_alone(log: &str, code: &str) -> bool {
    log.match_indices(code).any(|(at, _)| {
        let before = log[..at].chars().next_back();
        let after = log[at + code.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_alphanumeric())
            && !after.is_some_and(|c| c.is_ascii_alphanumeric())
    })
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

// ------------------------------------------------------------------ test

#[tokio::test]
#[tracing_test::traced_test]
async fn full_flow_logs_no_secret() {
    let mut secrets = Secrets::default();
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let master = app
        .config
        .crypto
        .master_key
        .as_ref()
        .expect("common::config sets a master key");
    secrets.add("the master key", master.expose());
    // The first token signing key, as `serve` makes it before it listens.
    TokenKeys::ensure_first(&*app.store, &app.keys, &SystemClock)
        .await
        .unwrap();
    let now = OffsetDateTime::now_utc();

    // An account; a confidential integration key of it with a client
    // secret and an RSA key; a user of it with a password and TOTP.
    let account = AccountId::new();
    let key = IntegrationKeyId::new();
    let key_id = key.to_string();
    let client_secret = random::token().expose().to_owned();
    let kid = Uuid::new_v4();
    let pair = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let password = random::token().expose().to_owned();
    // Random, so that finding it in the log means it was logged.
    let email = format!("{}@example.test", hex(&random::bytes::<12>()));
    let user = User {
        id: UserId::new(),
        email: email.clone(),
        name: "Ada Lovelace".to_owned(),
        password_hash: Some(hash_password(&Secret(password.clone())).unwrap()),
        status: UserStatus::Active,
        created_at: now,
    };
    let totp: [u8; 20] = random::bytes();
    let sealed = app
        .keys
        .seal_secret(SecretPurpose::Totp, &user.id.to_string(), &totp);
    let (account_key, wrapped_key) = app.keys.new_account_key();
    let mut tx = app.store.begin().await.unwrap();
    tx.upsert_account(&Account {
        id: account,
        name: "Primary".to_owned(),
        wrapped_key,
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
    tx.add_client_secret(key, Uuid::new_v4(), random::hash(&client_secret), now)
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
        profile: Builtin::Sender.into(),
        status: signxline_store::MemberStatus::Active,
        added_at: None,
        closed_at: None,
    })
    .await
    .unwrap();
    assert!(tx.set_totp_secret(user.id, Some(&sealed)).await.unwrap());
    tx.commit().await.unwrap();

    secrets.add("the password", &password);
    secrets.add("the email address", &email);
    secrets.add("the account key in hex", &hex(&account_key));
    secrets.add("the account key in base64", &STANDARD.encode(account_key));
    secrets.add(
        "the account key in base64url",
        &URL_SAFE_NO_PAD.encode(account_key),
    );
    secrets.add(
        "the account key as Debug bytes",
        &format!("{account_key:?}"),
    );
    secrets.add("the client secret", &client_secret);
    // The TOTP secret as `user totp enable` shows it (base32), and in the
    // other encodings a log line might use; and its sealed form as stored.
    secrets.add("the TOTP secret in base32", &base32_encode(&totp));
    secrets.add("the TOTP secret in hex", &hex(&totp));
    secrets.add(
        "the TOTP secret in upper-case hex",
        &hex(&totp).to_uppercase(),
    );
    secrets.add("the TOTP secret in base64", &STANDARD.encode(totp));
    secrets.add(
        "the TOTP secret in base64url",
        &URL_SAFE_NO_PAD.encode(totp),
    );
    secrets.add("the TOTP secret as Debug bytes", &format!("{totp:?}"));
    secrets.add(
        "the sealed TOTP secret as Debug bytes",
        &format!("{:?}", sealed.sealed),
    );
    secrets.add("the sealed TOTP secret in hex", &hex(&sealed.sealed));
    secrets.add(
        "the sealed TOTP secret in base64",
        &STANDARD.encode(&sealed.sealed),
    );
    secrets.add(
        "the sealed TOTP secret in base64url",
        &URL_SAFE_NO_PAD.encode(&sealed.sealed),
    );

    // The full API router, as `serve` runs it, from one client address.
    let peer = SocketAddr::from(([127, 0, 0, 1], 40000));
    let http = router(app.clone(), &common::render_setup()).layer(MockConnectInfo(peer));

    // The authorization request, with PKCE.
    let verifier = random::token().expose().to_owned();
    secrets.add("the PKCE verifier", &verifier);
    let state = random::token().expose().to_owned();
    secrets.add("the client's state", &state);
    let challenge = URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
    let query = urlencoded(&[
        ("response_type", "code"),
        ("client_id", key_id.as_str()),
        ("redirect_uri", REDIRECT),
        ("scope", "signature impersonation"),
        ("state", state.as_str()),
        ("code_challenge", challenge.as_str()),
        ("code_challenge_method", "S256"),
    ]);
    let page = send(&http, get_req(&format!("/oauth/auth?{query}"), None, None)).await;
    assert_eq!(page.status, StatusCode::OK, "the login page");
    let pre = cookie_value(&page, PRE);
    let request_id = hidden(&page.body, "request_id");
    let csrf = hidden(&page.body, "csrf");
    secrets.add("the pre-login cookie", &pre);
    secrets.add("the pending request ID", &request_id);
    secrets.add("the login page's CSRF token", &csrf);

    // The password: the TOTP page, under a session cookie.
    let form = [
        ("request_id", request_id.as_str()),
        ("csrf", csrf.as_str()),
        ("email", email.as_str()),
        ("password", password.as_str()),
    ];
    let cookie = format!("{PRE}={pre}");
    let res = send(&http, post_req("/oauth/login", &form, Some(&cookie), None)).await;
    assert_eq!(res.status, StatusCode::OK, "the password");
    assert!(res.body.contains(TOTP_FORM), "the TOTP page");
    let session = cookie_value(&res, SESSION);
    let csrf = hidden(&res.body, "csrf");
    secrets.add("the first session cookie", &session);
    secrets.add("the TOTP page's CSRF token", &csrf);

    // The TOTP code of now: the consent page, under a new session cookie.
    leave_room_in_step().await;
    let code = format!(
        "{:06}",
        totp_code(&totp, totp_step(OffsetDateTime::now_utc()))
    );
    let form = [
        ("request_id", request_id.as_str()),
        ("csrf", csrf.as_str()),
        ("code", code.as_str()),
    ];
    let cookie = format!("{SESSION}={session}");
    let res = send(
        &http,
        post_req("/oauth/login/totp", &form, Some(&cookie), None),
    )
    .await;
    assert_eq!(res.status, StatusCode::OK, "the TOTP code");
    assert!(res.body.contains(CONSENT_FORM), "the consent page");
    let session = cookie_value(&res, SESSION);
    let csrf = hidden(&res.body, "csrf");
    secrets.add("the second session cookie", &session);
    secrets.add("the consent page's CSRF token", &csrf);
    let session_cookie = format!("{SESSION}={session}");

    // Allow: the code.
    let form = [
        ("request_id", request_id.as_str()),
        ("csrf", csrf.as_str()),
        ("decision", "allow"),
    ];
    let res = send(
        &http,
        post_req("/oauth/consent", &form, Some(&session_cookie), None),
    )
    .await;
    assert_eq!(res.status, StatusCode::SEE_OTHER, "Allow");
    let location = res
        .headers
        .get(header::LOCATION)
        .expect("a Location header")
        .to_str()
        .expect("a visible Location");
    let auth_code = location
        .strip_prefix(&format!("{REDIRECT}?code="))
        .and_then(|rest| rest.split_once("&state="))
        .map(|(code, _)| code.to_owned())
        .expect("a code in the redirect");
    secrets.add("the authorization code", &auth_code);

    // The code exchange, with Basic and the verifier.
    let credentials = STANDARD.encode(format!("{}:{}", enc(&key_id), enc(&client_secret)));
    secrets.add("the client's Basic credentials", &credentials);
    let basic = format!("Basic {credentials}");
    let form = [
        ("grant_type", "authorization_code"),
        ("code", auth_code.as_str()),
        ("redirect_uri", REDIRECT),
        ("code_verifier", verifier.as_str()),
    ];
    let res = send(&http, post_req("/oauth/token", &form, None, Some(&basic))).await;
    let (access, refresh) = granted(&res, "the code exchange");
    let refresh = refresh.expect("a refresh token from the code");
    secrets.add("the first access token", &access);
    secrets.add("the first access token's signature", signature_of(&access));
    secrets.add("the first refresh token", &refresh);

    // One refresh.
    let form = [
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh.as_str()),
    ];
    let res = send(&http, post_req("/oauth/token", &form, None, Some(&basic))).await;
    let (access, refresh) = granted(&res, "the refresh");
    let refresh = refresh.expect("a new refresh token");
    secrets.add("the second access token", &access);
    secrets.add("the second access token's signature", signature_of(&access));
    secrets.add("the second refresh token", &refresh);

    // userinfo with the refreshed token.
    let res = send(&http, get_req("/oauth/userinfo", None, Some(&access))).await;
    assert_eq!(res.status, StatusCode::OK, "userinfo");

    // A JWT grant for the same key and user, now consented with
    // `impersonation`.
    let iat = OffsetDateTime::now_utc().unix_timestamp();
    let claims = json!({
        "iss": key_id,
        "sub": user.id.to_string(),
        "aud": HOST,
        "iat": iat,
        "exp": iat + 3600,
        "scope": "signature impersonation",
    });
    let assertion = sign(kid, &claims, &pair);
    secrets.add("the JWT assertion", &assertion);
    secrets.add("the JWT assertion's signature", signature_of(&assertion));
    let form = [("grant_type", JWT_GRANT), ("assertion", assertion.as_str())];
    let res = send(&http, post_req("/oauth/token", &form, None, None)).await;
    let (access, _) = granted(&res, "the JWT grant");
    secrets.add("the JWT grant's access token", &access);
    secrets.add(
        "the JWT grant's access token's signature",
        signature_of(&access),
    );
    let res = send(&http, get_req("/oauth/userinfo", None, Some(&access))).await;
    assert_eq!(
        res.status,
        StatusCode::OK,
        "userinfo with the JWT grant's token"
    );

    // Logout.
    let res = send(&http, get_req("/logout", Some(&session_cookie), None)).await;
    assert_eq!(res.status, StatusCode::OK, "logout");

    // The log holds the request lines, so the capture worked.
    assert!(
        logs_contain("request done"),
        "no request line in this test's span"
    );
    let log = captured_log();
    assert!(!log.is_empty(), "nothing was captured");
    // Events below INFO are captured too (sqlx logs its queries at DEBUG).
    assert!(
        log.lines().any(|line| line.contains(" DEBUG ")),
        "no DEBUG line was captured"
    );
    for path in [
        "/oauth/auth",
        "/oauth/login",
        "/oauth/login/totp",
        "/oauth/consent",
        "/oauth/token",
        "/oauth/userinfo",
        "/logout",
    ] {
        assert!(
            log.lines()
                .any(|line| line.contains("request done") && has_field(line, "path", path)),
            "no request line for {path}"
        );
    }

    // None of the secrets is in it. The message names the kind, never the
    // value.
    for (kind, value) in &secrets.0 {
        assert!(!log.contains(value.as_str()), "{kind} is in the log");
    }
    // The TOTP code is six digits: it is looked for only where no ASCII
    // letter or digit stands right before or after it, so that timestamps,
    // IDs and durations cannot match it by chance.
    assert!(!contains_alone(&log, &code), "the TOTP code is in the log");
}
