//! `POST …/views/recipient` (Plan 1.5 spec §5.2; D-0151): who gets a view, for
//! whom, and what the request may say. What the browser does with it is in the
//! tests of `signxline-signing`.

mod common;

use axum::http::{HeaderMap, Method, StatusCode, header};
use common::{
    Env, SIGNING_URL, account_path, assert_code, details, env, env_built, env_pdf, inline_doc,
    item_code, pdf, person,
};
use common::{on_both_databases, on_postgres};
use serde_json::{Value, json};
use signxline_api::ApiConfig;
use signxline_core::EnvelopeId;
use signxline_core::audit::Actor;
use signxline_core::envelope::{EnvelopeStatus, RecipientStatus};
use signxline_oauth::{Clock, random};
use signxline_store::RecipientViewRow;
use time::Duration;

const OPERATION: &str = "Views_PostEnvelopeRecipientView";
const NO_MATCH: &str = "UNKNOWN_ENVELOPE_RECIPIENT";
const PARAMETER: &str = "INVALID_REQUEST_PARAMETER";

/// A recipient who signs in the sender's own app.
fn embedded(id: u32, order: u32) -> Value {
    let mut person = person(id, order);
    person["clientUserId"] = format!("c{id}").into();
    person
}

async fn envelope(e: &Env, token: &str, status: &str, recipients: Value) -> EnvelopeId {
    let definition = json!({
        "status": status,
        "emailSubject": "The lease",
        "documents": [inline_doc(1, &pdf(100))],
        "recipients": recipients,
    });
    e.create_envelope(token, &definition).await
}

async fn sent(e: &Env, token: &str, signers: Vec<Value>) -> EnvelopeId {
    envelope(e, token, "sent", json!({ "signers": signers })).await
}

/// What asks for a view of the recipient [`embedded`] makes of `id`.
fn request(id: u32) -> Value {
    json!({
        "authenticationMethod": "Password",
        "clientUserId": format!("c{id}"),
        "email": format!("person{id}@example.test"),
        "returnUrl": "https://app.example/back",
        "userName": format!("Person {id}"),
    })
}

/// `request` with the fields of `change`; `null` takes a field out.
fn with(mut request: Value, change: Value) -> Value {
    for (name, value) in change.as_object().unwrap() {
        match value {
            Value::Null => drop(request.as_object_mut().unwrap().remove(name)),
            value => request[name] = value.clone(),
        }
    }
    request
}

async fn ask_all(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    body: &Value,
) -> (StatusCode, HeaderMap, Value) {
    let path = account_path(e.a.id, &format!("/envelopes/{id}/views/recipient"));
    e.call(OPERATION, Method::POST, &path, Some(token), Some(body))
        .await
}

async fn ask(e: &Env, token: &str, id: EnvelopeId, body: &Value) -> (StatusCode, Value) {
    let (status, _, body) = ask_all(e, token, id, body).await;
    (status, body)
}

/// The token of the view that `body` gets.
async fn token_of(e: &Env, token: &str, id: EnvelopeId, body: &Value) -> String {
    let (status, answer) = ask(e, token, id, body).await;
    assert_eq!(status, StatusCode::CREATED, "{answer} for {body}");
    let url = answer["url"].as_str().unwrap();
    let start = format!("{SIGNING_URL}/signing/view/");
    url.strip_prefix(&start).expect(url).to_owned()
}

async fn row(e: &Env, view: &str) -> RecipientViewRow {
    let mut tx = e.store.begin().await.unwrap();
    let row = tx.recipient_view(random::hash(view)).await.unwrap();
    tx.rollback().await.unwrap();
    row.expect("the view is stored under its token's hash")
}

/// How many views the envelope's trail knows of.
async fn made(e: &Env, id: EnvelopeId) -> usize {
    let records = e.audit_records(id).await;
    records
        .iter()
        .filter(|r| r.action == "view_created")
        .count()
}

async fn the_answer_is_a_link_for_five_minutes() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = sent(&e, &token, vec![embedded(1, 1)]).await;
    let (status, headers, body) = ask_all(&e, &token, id, &request(1)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(body.as_object().unwrap().len(), 1, "{body}");
    let view = body["url"].as_str().unwrap().rsplit('/').next().unwrap();
    // 256 bits, as base64url.
    assert_eq!(view.len(), 43);
    let row = row(&e, view).await;
    let recipient = e.read_recipients(id).await.remove(0);
    assert_eq!(row.guid, recipient.recipient_id_guid);
    assert_eq!(row.auth_version, recipient.auth_version);
    assert_eq!(row.return_url, "https://app.example/back");
    assert_eq!(row.created_at, e.clock.now());
    assert_eq!(row.expires_at, e.clock.now() + Duration::minutes(5));
    assert_eq!(row.used_at, None);
    // Each call makes another.
    assert_ne!(token_of(&e, &token, id, &request(1)).await, view);
}

async fn matching() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = sent(
        &e,
        &token,
        vec![embedded(1, 1), embedded(2, 1), person(3, 1)],
    )
    .await;
    let guids: Vec<_> = e
        .read_recipients(id)
        .await
        .iter()
        .map(|r| r.recipient_id_guid)
        .collect();
    let by_guid = |n: usize| json!({"userId": guids[n], "userName": null, "email": null});
    let right = [
        json!({}),
        json!({"recipientId": "1"}),
        json!({"recipientId": 1}),
        by_guid(0),
        json!({"userId": guids[0].to_string().to_uppercase(), "userName": "", "email": ""}),
        json!({"userId": guids[0]}),
    ];
    for change in right {
        let view = token_of(&e, &token, id, &with(request(1), change)).await;
        assert_eq!(row(&e, &view).await.guid, guids[0]);
    }
    let before = made(&e, id).await;
    let wrong = [
        (json!({"clientUserId": "c2"}), NO_MATCH),
        (json!({"clientUserId": "C1"}), NO_MATCH),
        (json!({"clientUserId": ""}), NO_MATCH),
        (json!({"clientUserId": null}), NO_MATCH),
        (json!({"userName": "Person 2"}), NO_MATCH),
        (json!({"email": "person2@example.test"}), NO_MATCH),
        (json!({"recipientId": "2"}), NO_MATCH),
        (json!({"recipientId": "9"}), NO_MATCH),
        (json!({"recipientId": "one"}), "INVALID_RECIPIENT_ID"),
        (by_guid(1), NO_MATCH),
        (
            json!({"userId": "1", "userName": null, "email": null}),
            NO_MATCH,
        ),
        // What is given must agree, also where it isn't needed.
        (json!({"userId": guids[1]}), NO_MATCH),
        (
            json!({"userId": guids[0], "userName": "Person 2"}),
            NO_MATCH,
        ),
        // Nobody is named.
        (json!({"userName": null}), PARAMETER),
        (json!({"email": null}), PARAMETER),
        (json!({"userName": null, "email": null}), PARAMETER),
        (json!({"authenticationMethod": null}), PARAMETER),
        (json!({"authenticationMethod": " "}), PARAMETER),
        (json!({"authenticationMethod": "x".repeat(256)}), PARAMETER),
        (json!({"assertionId": "x".repeat(256)}), PARAMETER),
        (json!({"securityDomain": "a\nb"}), PARAMETER),
        // Also where nothing else is in it.
        (json!({"securityDomain": "\n"}), PARAMETER),
        (json!({"assertionId": " ".repeat(256)}), PARAMETER),
        (json!({"authenticationMethod": ""}), PARAMETER),
    ];
    for (change, code) in wrong {
        let got = ask(&e, &token, id, &with(request(1), change)).await;
        assert_code(&got, code);
    }
    // The third has no `clientUserId`: they sign by email, whatever is asked.
    for change in [
        json!({}),
        json!({"clientUserId": null}),
        json!({"clientUserId": ""}),
    ] {
        let got = ask(&e, &token, id, &with(request(3), change)).await;
        assert_code(&got, "ACCOUNT_NOT_AUTHORIZED_FOR_ENVELOPE");
    }
    assert_eq!(made(&e, id).await, before);
}

/// One person can sign twice, in different routing orders: the view is for
/// whoever of them can act.
async fn of_two_that_match_the_one_who_can_act() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut second = embedded(1, 2);
    second["recipientId"] = "2".into();
    let mut third = embedded(1, 3);
    third["recipientId"] = "3".into();
    let id = sent(&e, &token, vec![embedded(1, 1), second, third]).await;
    let rows = e.read_recipients(id).await;
    let viewer = e.admin_viewer();
    let of = async |n: &str| {
        let body = with(request(1), json!({ "recipientId": n }));
        ask(&e, &token, id, &body).await
    };
    let view = token_of(&e, &token, id, &request(1)).await;
    assert_eq!(row(&e, &view).await.guid, rows[0].recipient_id_guid);
    assert_code(&of("2").await, "RECIPIENT_NOT_IN_SEQUENCE");

    let mut tx = e.store.begin().await.unwrap();
    for (n, status) in [(0, RecipientStatus::Completed), (1, RecipientStatus::Sent)] {
        let mut row = rows[n].clone();
        row.status = status;
        assert!(
            tx.update_recipient(
                e.a.id,
                &viewer,
                id,
                &row,
                signxline_store::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
    }
    tx.commit().await.unwrap();
    let view = token_of(&e, &token, id, &request(1)).await;
    assert_eq!(row(&e, &view).await.guid, rows[1].recipient_id_guid);
    assert_eq!(of("1").await.0, StatusCode::CREATED);
}

async fn not_before_their_turn() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let draft = envelope(&e, &token, "created", json!({"signers": [embedded(1, 1)]})).await;
    assert_code(
        &ask(&e, &token, draft, &request(1)).await,
        "ENVELOPE_INVALID_STATUS",
    );
    assert_eq!(made(&e, draft).await, 0);

    let recipients = json!({
        "signers": [embedded(1, 1), embedded(2, 2)],
        "carbonCopies": [embedded(3, 1)],
    });
    let id = envelope(&e, &token, "sent", recipients).await;
    assert_eq!(
        ask(&e, &token, id, &request(1)).await.0,
        StatusCode::CREATED
    );
    // A copy is for the end, when there is something to read.
    for n in [2, 3] {
        let got = ask(&e, &token, id, &request(n)).await;
        assert_code(&got, "RECIPIENT_NOT_IN_SEQUENCE");
    }
    // Final now: whoever was reached may read, and nobody else.
    e.set_row(id, |row| row.status = EnvelopeStatus::Voided)
        .await;
    for n in [1, 3] {
        assert_eq!(
            ask(&e, &token, id, &request(n)).await.0,
            StatusCode::CREATED
        );
    }
    let got = ask(&e, &token, id, &request(2)).await;
    assert_code(&got, "RECIPIENT_NOT_IN_SEQUENCE");
}

/// As every other operation on an envelope: its sender and the admins.
async fn whoever_sees_the_envelope_may_ask() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = sent(&e, &token, vec![embedded(1, 1)]).await;
    let admin = e.token_a(&e.admin_a).await;
    assert_eq!(
        ask(&e, &admin, id, &request(1)).await.0,
        StatusCode::CREATED
    );
    let before = made(&e, id).await;
    let other = e.other_sender().await;
    for (token, id) in [(&other, id), (&token, EnvelopeId::new())] {
        let got = ask(&e, token, id, &request(1)).await;
        assert_code(&got, "ENVELOPE_DOES_NOT_EXIST");
    }
    let scopeless = e.token(&e.sender_a, e.a.id, &["impersonation"]).await;
    let (status, _) = ask(&e, &scopeless, id, &request(1)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(made(&e, id).await, before);
}

async fn return_url() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = sent(&e, &token, vec![embedded(1, 1)]).await;
    let long = |len: usize| {
        let start = "https://app.example/";
        format!("{start}{}", "x".repeat(len - start.len()))
    };
    for url in [
        long(470),
        "https://app.example".to_owned(),
        "https://app.example:8443/a/b?c=d&e#f".to_owned(),
        "HTTPS://app.example/A".to_owned(),
        "https://app.example/?name=Zoë".to_owned(),
    ] {
        let body = with(request(1), json!({ "returnUrl": url }));
        let view = token_of(&e, &token, id, &body).await;
        assert_eq!(row(&e, &view).await.return_url, url, "as it was given");
    }
    for url in [
        &*long(471),
        "https://u:p@a.test",
        "https://u@a.test/",
        "https://:p@a.test/",
        "http://example.test",
        // Loopback is for dev mode only.
        "http://localhost:3000/",
        "javascript:alert(1)",
        "JavaScript://a.test/%0aalert(1)",
        "data:text/html,x",
        "ftp://a.test/",
        "/back",
        "//a.test/back",
        "app.example/back",
        "https:a.test",
        "https:///a.test",
        "https:\\\\a.test",
        "https://a.test\\@b.test",
        " https://a.test",
        "https://a.test/\nx",
        "https://a.te\tst/",
        "https://",
        "",
    ] {
        let body = with(request(1), json!({ "returnUrl": url }));
        assert_code(&ask(&e, &token, id, &body).await, PARAMETER);
    }
    let without = with(request(1), json!({ "returnUrl": null }));
    assert_code(&ask(&e, &token, id, &without).await, PARAMETER);
}

/// Neither an origin nor the header made of it may be anything else.
const NO_ORIGINS: [&str; 39] = [
    "https://a.test; script-src *",
    "https://a.test;script-src",
    "https://a.test,https://b.test",
    "https://a.test https://b.test",
    "https://a.test\r\nX-Evil: 1",
    "https://a.test\t",
    " https://a.test",
    "https://a.test'",
    "https://.",
    "https://a..test",
    "https://.a.test",
    // CSP Level 3 allows this one. It is refused all the same: to a browser it is
    // another origin than the name without the dot.
    "https://a.test.",
    // `_` is no character of a host there.
    "https://a_b.test",
    "https://_a.test",
    "https://-",
    "https://a.-.test",
    "https://a.---",
    "https://*.a.test",
    "https://*",
    "*",
    "https:",
    "'self'",
    "https://u@a.test",
    "https://u:p@a.test",
    "https://@a.test",
    "https://a.test/x",
    "https://a.test/",
    "https://a.test?x",
    "https://a.test#x",
    "https://a.test:*",
    "https://a.test:99999",
    "https:\\\\a.test",
    "https://bücher.test",
    "https://0x7f.1",
    "https://[::1]",
    "http://a.test",
    "a.test",
    "null",
    "",
];

async fn frame_ancestors() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = sent(&e, &token, vec![embedded(1, 1)]).await;
    for (given, stored) in [
        (json!([]), json!([])),
        (
            json!(["https://a.test", "https://b.test:8443"]),
            json!(["https://a.test", "https://b.test:8443"]),
        ),
        // Stored as a browser writes them, each once.
        (
            json!(["HTTPS://A.Test", "https://a.test:443", "https://192.0.2.1"]),
            json!(["https://a.test", "https://192.0.2.1"]),
        ),
        (
            json!(["https://a-b.test", "https://localhost"]),
            json!(["https://a-b.test", "https://localhost"]),
        ),
        (
            json!(["https://xn--bcher-kva.test"]),
            json!(["https://xn--bcher-kva.test"]),
        ),
    ] {
        let body = with(request(1), json!({ "frameAncestors": given }));
        let view = token_of(&e, &token, id, &body).await;
        assert_eq!(json!(row(&e, &view).await.frame_ancestors), stored);
    }
    let before = made(&e, id).await;
    for bad in NO_ORIGINS {
        let origins = json!(["https://a.test", bad]);
        let got = ask(
            &e,
            &token,
            id,
            &with(request(1), json!({ "frameAncestors": origins })),
        )
        .await;
        assert_code(&got, PARAMETER);
    }
    let many: Vec<_> = (0..21).map(|n| format!("https://a{n}.test")).collect();
    let got = ask(
        &e,
        &token,
        id,
        &with(request(1), json!({ "frameAncestors": many })),
    )
    .await;
    assert_code(&got, PARAMETER);
    let long = format!("https://{}.test", "a".repeat(300));
    let got = ask(
        &e,
        &token,
        id,
        &with(request(1), json!({ "frameAncestors": [long] })),
    )
    .await;
    assert_code(&got, PARAMETER);
    let got = ask(
        &e,
        &token,
        id,
        &with(request(1), json!({ "frameAncestors": "https://a.test" })),
    )
    .await;
    assert_code(&got, "INVALID_REQUEST_BODY");
    assert_eq!(made(&e, id).await, before);
}

async fn plain_http_only_on_loopback_in_dev() {
    let e = env_built(ApiConfig::default(), |api| api.dev = true).await;
    let token = e.token_a(&e.sender_a).await;
    let id = sent(&e, &token, vec![embedded(1, 1)]).await;
    for (origin, ok) in [
        ("http://localhost:3000", true),
        ("http://127.0.0.1:3000", true),
        ("https://a.test", true),
        ("http://a.test", false),
        ("http://localhost.a.test", false),
        ("http://192.0.2.1", false),
    ] {
        for change in [
            json!({ "returnUrl": format!("{origin}/back") }),
            json!({ "frameAncestors": [origin] }),
        ] {
            let got = ask(&e, &token, id, &with(request(1), change)).await;
            if ok {
                assert_eq!(got.0, StatusCode::CREATED, "{origin}: {}", got.1);
            } else {
                assert_code(&got, PARAMETER);
            }
        }
    }
}

async fn authentication_is_in_the_audit() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = sent(&e, &token, vec![embedded(1, 1)]).await;
    let before = e.audit_records(id).await.len();
    let row_before = e.read_envelope(id).await;
    let given = json!({
        "assertionId": "a-17",
        "authenticationInstant": "2027-01-15T07:59:00Z",
        "authenticationMethod": "SingleSignOn_SAML",
        "securityDomain": "app.example",
    });
    let view = token_of(&e, &token, id, &with(request(1), given.clone())).await;
    assert_eq!(row(&e, &view).await.authentication, given);
    // An empty text is none; any other is kept as it was sent.
    let sparse = json!({"assertionId": "", "securityDomain": "  "});
    token_of(&e, &token, id, &with(request(1), sparse)).await;
    let records = e.audit_records(id).await;
    let [first, second] = &records[before..] else {
        panic!("one event for each view");
    };
    assert_eq!(first.action, "view_created");
    let Actor::User { id: by, .. } = first.actor else {
        panic!("it is the caller's");
    };
    assert_eq!(by, e.sender_a.id);
    let all = details(&[
        ("recipient_id", "1"),
        ("assertion_id", "a-17"),
        ("authentication_instant", "2027-01-15T07:59:00Z"),
        ("authentication_method", "SingleSignOn_SAML"),
        ("security_domain", "app.example"),
    ]);
    assert_eq!(first.details, all);
    let few = details(&[
        ("recipient_id", "1"),
        ("authentication_method", "Password"),
        ("security_domain", "  "),
    ]);
    assert_eq!(second.details, few);
    assert_eq!(first.envelope_status, EnvelopeStatus::Sent);
    // A view is no change of the envelope.
    assert_eq!(e.read_envelope(id).await, row_before);

    let (status, events) = e
        .on_envelope(
            ("AuditEvents_GetAuditEvents", Method::GET),
            id,
            "/audit_events",
            &token,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let events = events.to_string();
    assert!(events.contains("Signing view created"), "{events}");
    assert!(!events.contains(&view));
}

#[tokio::test]
#[tracing_test::traced_test]
async fn ignored_fields_are_logged_once() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = sent(&e, &token, vec![embedded(1, 1)]).await;
    let ignored = json!({
        "pingUrl": "https://marker.example/ping",
        "pingFrequency": "600",
        "messageOrigins": ["https://marker.example"],
        "displayFormat": "marker",
        "xFrameOptions": "allow_from",
        "xFrameOptionsAllowFromUrl": "https://marker.example",
        "clientURLs": {"onDecline": "https://marker.example/no"},
    });
    let mut body = with(request(1), ignored.clone());
    body["returnUrl"] = "https://app.example/?state=marker".into();
    body["assertionId"] = "marker".into();
    body["somethingNew"] = "marker".into();
    let mut views = Vec::new();
    for _ in 0..2 {
        let view = token_of(&e, &token, id, &body).await;
        assert!(row(&e, &view).await.frame_ancestors.is_empty());
        views.push(view);
    }
    // What has no effect is not judged either.
    for odd in [
        json!(["https://marker.example/x", "*", "null", ""]),
        json!(vec!["https://marker.example"; 50]),
        json!("marker"),
        json!({"marker": 1}),
        json!(null),
    ] {
        body["messageOrigins"] = odd;
        views.push(token_of(&e, &token, id, &body).await);
    }
    logs_assert(|lines: &[&str]| {
        let logged: Vec<_> = lines
            .iter()
            .filter(|line| line.contains("ignored request field"))
            .collect();
        for field in ignored.as_object().unwrap().keys() {
            let named = format!("field=\"{field}\"");
            let n = logged.iter().filter(|line| line.contains(&named)).count();
            if n != 1 {
                return Err(format!("{field} logged {n} times"));
            }
        }
        if logged.len() != 7 {
            return Err(format!("{} lines", logged.len()));
        }
        for secret in views.iter().map(String::as_str).chain(["marker"]) {
            if lines.iter().any(|line| line.contains(secret)) {
                return Err("a value is in the log".to_owned());
            }
        }
        Ok(())
    });
}

on_both_databases! {
    embedded_switched_off,
    the_answer_is_a_link_for_five_minutes,
    matching,
    of_two_that_match_the_one_who_can_act,
    not_before_their_turn,
    whoever_sees_the_envelope_may_ask,
    return_url,
    frame_ancestors,
    plain_http_only_on_loopback_in_dev,
    authentication_is_in_the_audit,
}

/// A failed test says why, and leaves nothing in the database.
#[tokio::test]
async fn a_panic_drops_the_schema() {
    use sqlx::{Connection, PgConnection, query_scalar};
    let Ok(base) = std::env::var("SIGNXLINE_TEST_PG_URL") else {
        println!("skipped: SIGNXLINE_TEST_PG_URL unset");
        return;
    };
    let (tell, told) = tokio::sync::oneshot::channel();
    let failing = tokio::spawn(common::on_postgres(async {
        let _e = env().await;
        let mut c = PgConnection::connect(&common::POSTGRES.get())
            .await
            .unwrap();
        let schema: String = query_scalar("SELECT current_schema()::text")
            .fetch_one(&mut c)
            .await
            .unwrap();
        tell.send(schema).unwrap();
        panic!("the test's own words");
    }));
    let schema = told.await.unwrap();
    let panic = failing.await.unwrap_err().into_panic();
    assert_eq!(panic.downcast_ref(), Some(&"the test's own words"));
    let mut c = PgConnection::connect(&base).await.unwrap();
    let left: i64 = query_scalar("SELECT count(*) FROM pg_namespace WHERE nspname = $1")
        .bind(schema)
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

/// Off: nobody new signs in the sender's app, but those who were asked to can.
async fn embedded_switched_off() {
    const OFF: &str = "ACCOUNT_LACKS_PERMISSIONS";
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    // A real PDF: fields are placed on an envelope that is out.
    let made = async |status: &str, recipients: Value| {
        let definition = json!({
            "status": status,
            "documents": [inline_doc(1, &pdf::letter())],
            "recipients": recipients,
        });
        e.create_envelope(&token, &definition).await
    };
    let out = made("sent", json!({"signers": [embedded(1, 1), person(2, 2)]})).await;
    let draft = made("created", json!({"signers": [embedded(1, 1)]})).await;
    let plain = made("created", json!({"signers": [person(1, 1)]})).await;
    e.set_settings(&json!({"inSessionEnabled": false})).await;

    // A create, also of a draft.
    let count = e.envelope_count().await;
    let path = account_path(e.a.id, "/envelopes");
    for status in ["created", "sent"] {
        let body = json!({
            "status": status,
            "documents": [inline_doc(1, &pdf::letter())],
            "recipients": {"signers": [person(1, 1), embedded(2, 1)]},
        });
        let (code, _, v) = e
            .call(
                "Envelopes_PostEnvelopes",
                Method::POST,
                &path,
                Some(&token),
                Some(&body),
            )
            .await;
        assert_code(&(code, v.clone()), OFF);
        assert!(v["message"].as_str().unwrap().contains("inSessionEnabled"));
    }
    assert_eq!(e.envelope_count().await, count);

    // On a list only that item fails, before and after the send.
    let post = ("Recipients_PostRecipients", Method::POST);
    let put = ("Recipients_PutRecipients", Method::PUT);
    let tab = json!({"documentId": "1", "pageNumber": "1", "xPosition": "9", "yPosition": "9"});
    for id in [plain, out] {
        for tabs in [json!({}), json!({"textTabs": [tab]})] {
            let mut new = embedded(8, 9);
            new["tabs"] = tabs;
            let body = json!({"signers": [new]});
            let (_, v) = e
                .on_envelope(post.clone(), id, "/recipients", &token, Some(&body))
                .await;
            assert_eq!(item_code(&v["signers"][0]), OFF, "{v}");
        }
    }
    let results = async |id: EnvelopeId, signers: Value| {
        let body = json!({"signers": signers});
        let (_, v) = e
            .on_envelope(put.clone(), id, "/recipients", &token, Some(&body))
            .await;
        let items = v["recipientUpdateResults"].as_array().expect("results");
        items
            .iter()
            .map(|v| item_code(v).to_owned())
            .collect::<Vec<_>>()
    };
    let change = json!([
        {"recipientId": "1", "clientUserId": "new"},
        embedded(3, 1),
        person(4, 1),
    ]);
    assert_eq!(results(plain, change).await, [OFF, OFF, ""]);
    let change = json!([
        // Who they are to the sender's app stays, or goes.
        {"recipientId": "1", "clientUserId": "c1", "note": "Hello"},
        {"recipientId": "2", "clientUserId": "c2", "tabs": {"textTabs": [tab]}},
    ]);
    assert_eq!(results(out, change).await, ["", OFF]);

    // An older draft can't be sent until they sign by email.
    let send = json!({"status": "sent"});
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    let got = e
        .on_envelope(op.clone(), draft, "", &token, Some(&send))
        .await;
    assert_code(&got, OFF);
    assert_eq!(e.read_envelope(draft).await.status, EnvelopeStatus::Created);
    let change = json!([{"recipientId": "1", "clientUserId": ""}]);
    assert_eq!(results(draft, change).await, [""]);
    let (status, v) = e
        .on_envelope(op.clone(), draft, "", &token, Some(&send))
        .await;
    assert_eq!(status, StatusCode::OK, "{v}");

    // The one that was out goes on.
    token_of(&e, &token, out, &request(1)).await;

    // A guest signs on the host's device, not in the sender's app.
    let guest = json!({
        "recipientId": "1",
        "hostName": e.sender_a.name,
        "hostEmail": e.sender_a.email,
        "signerName": "Guest",
    });
    made("sent", json!({"inPersonSigners": [guest]})).await;
}
