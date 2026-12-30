//! Connect configurations and HMAC keys over HTTP (Plan 1.7 spec §5).

mod common;

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::http::{Method, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::{CommitMode, Env, REST_HOST, account_path, env, error_code, inline_doc, pdf, person};
use serde_json::{Value, json};
use signxline_api::ApiError;
use signxline_api::connect::NotificationInput;
use signxline_core::{EnvelopeId, SecretPurpose, UserId};
use signxline_store::{Builtin, CONNECT_DELIVER_KIND, ConnectTarget, DeliveryRow, DeliveryStatus};

const LIST: &str = "Connect_GetConnectConfigs";
const CREATE: &str = "Connect_PostConnectConfiguration";
const UPDATE: &str = "Connect_PutConnectConfiguration";
const GET: &str = "Connect_GetConnectConfig";
const DELETE: &str = "Connect_DeleteConnectConfig";
const BAD_PARAM: &str = "INVALID_REQUEST_PARAMETER";
const NOT_OFFERED: &str = "NOT_IMPLEMENTED_IN_THIS_RELEASE";

/// The least a configuration needs.
fn minimal() -> Value {
    json!({
        "configurationType": "custom",
        "name": "Orders",
        "urlToPublishTo": "https://hooks.example.test/in?token=abc",
        "allUsers": "true",
        "eventData": {"version": "restv2.1"},
    })
}

/// [`minimal`] with `fields` put over it; `null` removes one.
fn with(fields: Value) -> Value {
    let mut body = minimal();
    for (name, value) in fields.as_object().unwrap() {
        if value.is_null() {
            body.as_object_mut().unwrap().remove(name);
        } else {
            body[name] = value.clone();
        }
    }
    body
}

/// Calls `rest` of account A. The answer is checked against the contract.
async fn call(
    e: &Env,
    token: &str,
    (op, method): (&str, Method),
    rest: &str,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let path = account_path(e.a.id, rest);
    let (status, _, body) = e.call(op, method, &path, Some(token), body).await;
    (status, body)
}

async fn post(e: &Env, token: &str, body: &Value) -> (StatusCode, Value) {
    call(e, token, (CREATE, Method::POST), "/connect", Some(body)).await
}

async fn put(e: &Env, token: &str, body: &Value) -> (StatusCode, Value) {
    call(e, token, (UPDATE, Method::PUT), "/connect", Some(body)).await
}

async fn get(e: &Env, token: &str, id: &str) -> (StatusCode, Value) {
    let rest = format!("/connect/{id}");
    call(e, token, (GET, Method::GET), &rest, None).await
}

async fn delete(e: &Env, token: &str, id: &str) -> (StatusCode, Value) {
    let rest = format!("/connect/{id}");
    call(e, token, (DELETE, Method::DELETE), &rest, None).await
}

async fn list(e: &Env, token: &str) -> Value {
    let (status, body) = call(e, token, (LIST, Method::GET), "/connect", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

#[track_caller]
fn assert_refused((status, body): &(StatusCode, Value), code: &str, what: &str) {
    assert_eq!(*status, StatusCode::BAD_REQUEST, "{what}: {body}");
    assert_eq!(error_code(body), code, "{what}: {body}");
}

// ----------------------------------------------------------- configurations

#[tokio::test]
async fn create_read_update_delete() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    assert_eq!(
        list(&e, &token).await,
        json!({"configurations": [], "totalRecords": "0"})
    );

    // Defaults, and a connectId of the caller's is not taken.
    let (status, first) = post(&e, &token, &with(json!({"connectId": "77"}))).await;
    assert_eq!(status, StatusCode::CREATED, "{first}");
    let expected = json!({
        "connectId": "1",
        "configurationType": "custom",
        "name": "Orders",
        "urlToPublishTo": "https://hooks.example.test/in?token=abc",
        "allowEnvelopePublish": "false",
        "allUsers": "true",
        "allUsersExcept": "false",
        "userIds": [],
        "deliveryMode": "SIM",
        "eventData": {"version": "restv2.1", "format": "json", "includeData": []},
        "events": [],
        "includeDocuments": "false",
        "includeCertificateOfCompletion": "false",
        "includeEnvelopeVoidReason": "false",
        "includeHMAC": "false",
        "requiresAcknowledgement": "true",
    });
    assert_eq!(first, expected);

    // Every field, booleans in both forms.
    let user = e.sender_a.id.to_string();
    let full = json!({
        "configurationType": "custom",
        "name": "Full",
        "urlToPublishTo": "https://full.example.test/",
        "allowEnvelopePublish": true,
        "allUsers": "false",
        "allUsersExcept": "TRUE",
        "userIds": [user],
        "deliveryMode": "sim",
        "eventData": {
            "version": "restv2.1",
            "format": "json",
            "includeData": ["recipients", "", "documents"],
        },
        "events": ["envelope-sent", "envelope-corrected"],
        "includeDocuments": "true",
        "includeCertificateOfCompletion": "true",
        "includeEnvelopeVoidReason": true,
        "includeHMAC": "true",
        "requiresAcknowledgement": "false",
        // Ignored.
        "enableLog": "true",
        "includeTimeZoneInformation": "true",
        "madeUp": {"a": 1},
    });
    let (status, second) = post(&e, &token, &full).await;
    assert_eq!(status, StatusCode::CREATED, "{second}");
    let mut stored = json!({
        "connectId": "2",
        "configurationType": "custom",
        "name": "Full",
        "urlToPublishTo": "https://full.example.test/",
        "allowEnvelopePublish": "true",
        "allUsers": "false",
        "allUsersExcept": "true",
        "userIds": [user],
        "deliveryMode": "SIM",
        "eventData": {
            "version": "restv2.1",
            "format": "json",
            "includeData": ["recipients", "documents"],
        },
        "events": ["envelope-sent", "envelope-corrected"],
        "includeDocuments": "true",
        "includeCertificateOfCompletion": "true",
        "includeEnvelopeVoidReason": "true",
        "includeHMAC": "true",
        "requiresAcknowledgement": "false",
    });
    assert_eq!(second, stored);
    let both = json!({"configurations": [expected, stored], "totalRecords": "2"});
    assert_eq!(list(&e, &token).await, both);

    // An update keeps what it doesn't name: this one stays on.
    let (status, changed) = put(&e, &token, &json!({"connectId": 2, "name": "New"})).await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    stored["name"] = json!("New");
    assert_eq!(changed, stored);
    let update = json!({
        "connectId": "2",
        "allowEnvelopePublish": "false",
        "eventData": {"version": "restv2.1"},
        "events": [],
        "requiresAcknowledgement": "true",
    });
    let (status, changed) = put(&e, &token, &update).await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    stored["allowEnvelopePublish"] = json!("false");
    stored["eventData"]["includeData"] = json!([]);
    stored["events"] = json!([]);
    stored["requiresAcknowledgement"] = json!("true");
    let one = json!({"configurations": [stored], "totalRecords": "1"});
    assert_eq!(get(&e, &token, "2").await, (StatusCode::OK, one));

    assert_eq!(delete(&e, &token, "2").await, (StatusCode::OK, Value::Null));
    assert_refused(&delete(&e, &token, "2").await, BAD_PARAM, "a second delete");
    assert_refused(&get(&e, &token, "2").await, BAD_PARAM, "a deleted one");
    // Its ID is not given again.
    let (_, third) = post(&e, &token, &minimal()).await;
    assert_eq!(third["connectId"], "3");
}

#[tokio::test]
async fn only_admins() {
    let e = env().await;
    let admin = e.token_a(&e.admin_a).await;
    let sender = e.token_a(&e.sender_a).await;
    post(&e, &admin, &minimal()).await;
    let before = list(&e, &admin).await;
    let change = json!({"connectId": "1", "name": "x"});
    for (method, rest, body) in [
        (Method::GET, "/connect", None),
        (Method::POST, "/connect", Some(minimal())),
        (Method::PUT, "/connect", Some(change)),
        (Method::GET, "/connect/1", None),
        (Method::DELETE, "/connect/1", None),
        (Method::GET, "/connect/secret", None),
        (Method::POST, "/connect/secret", None),
        (Method::DELETE, "/connect/secret/1", None),
    ] {
        let path = account_path(e.a.id, rest);
        let (status, _, body) = e
            .call(LIST, method.clone(), &path, Some(&sender), body.as_ref())
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {rest}: {body}");
        assert_eq!(error_code(&body), "USER_LACKS_PERMISSIONS");
    }
    assert_eq!(list(&e, &admin).await, before);
}

/// An admin of both accounts reaches a configuration only through its own
/// account's path.
#[tokio::test]
async fn another_accounts_configuration_does_not_exist() {
    let e = env().await;
    e.add_member(e.admin_a.id, e.b.id, Builtin::Admin).await;
    let in_a = e.token_a(&e.admin_a).await;
    let in_b = e.token(&e.admin_a, e.b.id, &["signature"]).await;
    post(&e, &in_a, &minimal()).await;
    let path = account_path(e.b.id, "/connect/1");
    for (op, method) in [(GET, Method::GET), (DELETE, Method::DELETE)] {
        let (status, _, body) = e.call(op, method, &path, Some(&in_b), None).await;
        assert_refused(&(status, body), BAD_PARAM, op);
    }
    let path = account_path(e.b.id, "/connect");
    let change = json!({"connectId": "1", "name": "x"});
    let (status, _, body) = e
        .call(UPDATE, Method::PUT, &path, Some(&in_b), Some(&change))
        .await;
    assert_refused(&(status, body), BAD_PARAM, UPDATE);
    let (_, one) = get(&e, &in_a, "1").await;
    assert_eq!(one["configurations"][0]["name"], "Orders");
}

#[tokio::test]
async fn unsupported_fields_are_refused_by_name() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    let (_, _) = post(&e, &token, &minimal()).await;
    let before = list(&e, &token).await;
    for (field, value) in [
        ("useSoapInterface", json!("true")),
        ("envelopeEvents", json!(["Sent"])),
        ("recipientEvents", json!(["Sent"])),
        ("requireMutualTls", json!("true")),
        ("signMessageWithX509Certificate", json!(true)),
        ("includeCertSoapHeader", json!("true")),
        ("includeOAuth", json!("true")),
        ("enableOAuthPerConfiguration", json!("true")),
        ("oAuthConfiguration", json!({"clientId": "x"})),
        ("password", json!("x")),
        ("pausePublish", json!("true")),
        ("groupIds", json!(["1"])),
        ("integratorManaged", json!("true")),
        ("deliveryMode", json!("Aggregate")),
        ("configurationType", json!("salesforce")),
        ("configurationType", json!("customrecipient")),
        ("configurationType", json!("eOriginal")),
        ("eventData.version", json!({"version": "xml"})),
        ("eventData.version", json!({"includeData": []})),
        ("eventData.version", json!({"version": ""})),
        (
            "eventData.format",
            json!({"version": "restv2.1", "format": "xml"}),
        ),
    ] {
        let name = field.split('.').next().unwrap();
        let mut update = json!({"connectId": "1"});
        update[name] = value.clone();
        let created = post(&e, &token, &with(json!({name: value}))).await;
        for answer in [created, put(&e, &token, &update).await] {
            assert_refused(&answer, NOT_OFFERED, field);
            let message = answer.1["message"].as_str().unwrap();
            assert!(message.ends_with(&format!(": {field}")), "{message}");
        }
    }
    let missing = post(&e, &token, &with(json!({"eventData": null}))).await;
    assert_refused(&missing, NOT_OFFERED, "no eventData");
    assert_eq!(list(&e, &token).await, before);

    // Asking for nothing is fine, as SDKs send it.
    let neutral = with(json!({
        "useSoapInterface": "false",
        "envelopeEvents": [],
        "recipientEvents": [],
        "requireMutualTls": "false",
        "password": "",
        "groupIds": [],
        "integratorManaged": "false",
        "deliveryMode": "",
        "eventData": {"version": "restv2.1", "format": " ", "includeData": [""]},
    }));
    let (status, body) = post(&e, &token, &neutral).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn bad_values_are_refused() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    for fields in [
        json!({"name": null}),
        json!({"name": "  "}),
        json!({"configurationType": null}),
        json!({"configurationType": "other"}),
        json!({"urlToPublishTo": null}),
        json!({"urlToPublishTo": "not a url"}),
        json!({"urlToPublishTo": "http://hooks.example.test/"}),
        json!({"urlToPublishTo": "https://10.0.0.1/"}),
        json!({"urlToPublishTo": "https://2130706433/"}),
        json!({"urlToPublishTo": "https://ann:pw@hooks.example.test/"}),
        json!({"allUsers": null}),
        json!({"allUsers": "false", "userIds": []}),
        json!({"allUsers": "false", "allUsersExcept": "true"}),
        json!({"userIds": ["nobody"]}),
        json!({"events": vec!["envelope-sent"; 1001]}),
        json!({"userIds": vec![e.sender_a.id.to_string(); 1001]}),
    ] {
        let answer = post(&e, &token, &with(fields.clone())).await;
        assert_refused(&answer, BAD_PARAM, &fields.to_string());
        // The URL may hold a secret.
        assert!(!answer.1.to_string().contains("example.test"));
    }
    assert_eq!(list(&e, &token).await["totalRecords"], "0");

    post(&e, &token, &minimal()).await;
    for id in ["0", "2", "x", "+1", "-1", "99999999999999999999"] {
        assert_refused(&get(&e, &token, id).await, BAD_PARAM, id);
        let change = json!({"connectId": id, "name": "x"});
        assert_refused(&put(&e, &token, &change).await, BAD_PARAM, id);
    }
    assert_refused(
        &put(&e, &token, &json!({"name": "x"})).await,
        BAD_PARAM,
        "no ID",
    );
    let change = json!({"connectId": "1", "allUsers": "false"});
    assert_refused(&put(&e, &token, &change).await, BAD_PARAM, "nobody left");
}

/// Two updates at once lose nothing only if each locks what it reads
/// (`concurrent_config_updates_keep_both` in the store's tests).
#[tokio::test]
async fn an_update_locks_the_configuration() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    post(&e, &token, &minimal()).await;
    let locks = || {
        e.faults
            .config_locks
            .load(std::sync::atomic::Ordering::SeqCst)
    };
    assert_eq!(locks(), 0);
    let (status, _) = put(&e, &token, &json!({"connectId": "1", "name": "y"})).await;
    assert_eq!((status, locks()), (StatusCode::OK, 1));
}

/// A client that sends back all it got can turn a configuration off, though
/// its URL is not one that could be saved today.
#[tokio::test]
async fn a_stored_url_can_be_sent_back() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    post(&e, &token, &minimal()).await;
    let mut tx = e.store.begin().await.unwrap();
    let mut row = tx.get_connect_config(e.a.id, 1).await.unwrap().unwrap();
    row.enabled = true;
    row.settings["url"] = json!("http://10.0.0.1/hook");
    assert!(tx.update_connect_config(&row).await.unwrap());
    tx.commit().await.unwrap();
    let mut whole = get(&e, &token, "1").await.1["configurations"][0].clone();
    whole["allowEnvelopePublish"] = json!("false");
    let (status, body) = put(&e, &token, &whole).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["allowEnvelopePublish"], "false");
    whole["urlToPublishTo"] = json!("http://10.0.0.1/other");
    let refused = put(&e, &token, &whole).await;
    assert_refused(&refused, "INVALID_REQUEST_PARAMETER", "another one");
}

/// A configuration is small, whatever the limit for documents.
#[tokio::test]
async fn a_large_body_is_refused() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    let body = with(json!({"name": "x".repeat(1 << 20)}));
    let answer = post(&e, &token, &body).await;
    assert_eq!(answer.0, StatusCode::PAYLOAD_TOO_LARGE, "{}", answer.1);
}

/// Operations signxline doesn't have are not found, rather than bad IDs.
#[tokio::test]
async fn operations_not_offered_are_not_found() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    for word in ["logs", "failures", "oauth"] {
        let path = account_path(e.a.id, &format!("/connect/{word}"));
        for method in [Method::GET, Method::POST, Method::PUT, Method::DELETE] {
            let (status, _, body) = e
                .send(REST_HOST, method.clone(), &path, Some(&token), None)
                .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {word}");
            let body = String::from_utf8_lossy(&body);
            assert!(
                body.contains("RESOURCE_NOT_FOUND"),
                "{method} {word}: {body}"
            );
        }
    }
}

/// The settings are read at every change and every attempt, so their texts
/// have limits, in an envelope's own notification too.
#[tokio::test]
async fn long_texts_are_refused() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    let url = |len: usize| {
        let start = "https://hooks.example.test/";
        format!("{start}{}", "x".repeat(len - start.len()))
    };
    let data = |len| json!({"version": "restv2.1", "includeData": ["x".repeat(len)]});
    for (field, longest, longer) in [
        ("name", json!("x".repeat(500)), json!("x".repeat(501))),
        ("urlToPublishTo", json!(url(4096)), json!(url(4097))),
        ("events", json!(["x".repeat(100)]), json!(["x".repeat(101)])),
        ("eventData", data(100), data(101)),
    ] {
        let (status, body) = post(&e, &token, &with(json!({ field: longest }))).await;
        assert_eq!(status, StatusCode::CREATED, "{field}: {body}");
        let refused = post(&e, &token, &with(json!({ field: longer }))).await;
        assert_refused(&refused, "INVALID_REQUEST_PARAMETER", field);
    }
    let long: NotificationInput = serde_json::from_value(json!({
        "url": "https://hooks.example.test/",
        "events": ["x".repeat(101)],
        "eventData": {"version": "restv2.1"},
    }))
    .unwrap();
    assert!(long.into_settings(false).is_err());
}

#[tokio::test]
async fn the_21st_configuration_is_refused() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    for n in 1..=20 {
        let (status, body) = post(&e, &token, &minimal()).await;
        assert_eq!(status, StatusCode::CREATED, "{n}: {body}");
    }
    assert_refused(&post(&e, &token, &minimal()).await, BAD_PARAM, "the 21st");
    assert_eq!(delete(&e, &token, "5").await.0, StatusCode::OK);
    let (status, body) = post(&e, &token, &minimal()).await;
    assert_eq!(
        (status, &body["connectId"]),
        (StatusCode::CREATED, &json!("21"))
    );
}

// --------------------------------------------------------------------- keys

/// `/connect/secret{tail}`. The contract declares no body for these, so the
/// answers are read without it.
async fn secret(e: &Env, token: &str, method: Method, tail: &str) -> (StatusCode, Value) {
    let path = account_path(e.a.id, &format!("/connect/secret{tail}"));
    let (status, headers, bytes) = e
        .send(REST_HOST, method.clone(), &path, Some(token), None)
        .await;
    if method == Method::POST && status == StatusCode::CREATED {
        assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
    }
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, body)
}

#[tokio::test]
async fn secrets_are_shown_once_and_go_by_index() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    let mut secrets = Vec::new();
    for _ in 0..2 {
        let (status, body) = secret(&e, &token, Method::POST, "").await;
        assert_eq!(status, StatusCode::CREATED);
        let text = body["secrets"][0].as_str().unwrap().to_owned();
        assert_eq!(body, json!({"secrets": [text]}));
        assert_eq!(STANDARD.decode(&text).unwrap().len(), 32);
        secrets.push(text);
    }
    assert_ne!(secrets[0], secrets[1]);
    let third = secret(&e, &token, Method::POST, "").await;
    assert_refused(&third, BAD_PARAM, "a third key");

    let (status, shown) = secret(&e, &token, Method::GET, "").await;
    assert_eq!(status, StatusCode::OK);
    let starts = [&secrets[0][..4], &secrets[1][..4]];
    assert_eq!(shown, json!({"secrets": starts}));

    // What is stored opens to the secret's text.
    let mut tx = e.store.begin().await.unwrap();
    let keys = tx.hmac_keys(e.a.id).await.unwrap();
    tx.rollback().await.unwrap();
    let purpose = SecretPurpose::ConnectHmac;
    let opened = e
        .ring
        .open_secret(purpose, &keys[0].id.to_string(), &keys[0].secret);
    assert!(opened.unwrap().as_slice() == secrets[0].as_bytes());

    for tail in ["/0", "/3", "/x"] {
        let answer = secret(&e, &token, Method::DELETE, tail).await;
        assert_refused(&answer, BAD_PARAM, tail);
    }
    // The oldest goes, and the other is the first from then on.
    let gone = secret(&e, &token, Method::DELETE, "/1").await;
    assert_eq!(gone, (StatusCode::OK, Value::Null));
    let (_, shown) = secret(&e, &token, Method::GET, "").await;
    assert_eq!(shown, json!({"secrets": [&secrets[1][..4]]}));
}

// ------------------------------------------------------- eventNotification

#[test]
fn a_notification_follows_the_same_rules() {
    let parse = |body: Value| {
        let input: NotificationInput = serde_json::from_value(body).unwrap();
        input.into_settings(false)
    };
    assert_eq!(parse(json!({})), Ok(None));
    let base = json!({
        "url": "https://hooks.example.test/",
        "events": ["envelope-sent"],
        "eventData": {"version": "restv2.1", "includeData": ["", "recipients"]},
        "includeHMAC": "true",
        "requireAcknowledgment": "false",
    });
    // The URL may hold a token.
    let input: NotificationInput = serde_json::from_value(base.clone()).unwrap();
    assert!(!format!("{input:?}").contains("hooks.example"));
    let settings = parse(base.clone()).unwrap().unwrap();
    assert!(!format!("{settings:?}").contains("hooks.example"));
    assert_eq!(settings.url, "https://hooks.example.test/");
    assert_eq!(settings.events, ["envelope-sent"]);
    assert_eq!(settings.include_data, ["recipients"]);
    assert!(settings.include_hmac && !settings.requires_acknowledgement);
    assert!(!settings.include_documents);

    let refused = |field| Err(ApiError::NotImplementedInThisRelease { field });
    for (field, name, value) in [
        ("useSoapInterface", "useSoapInterface", json!("true")),
        // The legacy form's entries are objects.
        (
            "envelopeEvents",
            "envelopeEvents",
            json!([{"envelopeEventStatusCode": "Completed"}]),
        ),
        (
            "recipientEvents",
            "recipientEvents",
            json!([{"recipientEventStatusCode": "Sent"}]),
        ),
        (
            "signMessageWithX509Cert",
            "signMessageWithX509Cert",
            json!("true"),
        ),
        (
            "includeCertificateWithSoap",
            "includeCertificateWithSoap",
            json!("true"),
        ),
        ("includeOAuth", "includeOAuth", json!("true")),
        ("integratorManaged", "integratorManaged", json!("true")),
        ("deliveryMode", "deliveryMode", json!("Aggregate")),
        ("eventData.version", "eventData", json!({})),
    ] {
        let mut body = base.clone();
        body[name] = value;
        assert_eq!(parse(body), refused(field), "{field}");
    }
    for url in [
        json!(null),
        json!("http://hooks.example.test/"),
        json!("https://127.0.0.1/"),
    ] {
        let mut body = base.clone();
        body["url"] = url;
        assert_eq!(parse(body), Err(ApiError::InvalidRequestParameter));
    }
}

// -------------------------------------------------------------- deliveries

const ALL_EVENTS: [&str; 5] = [
    "envelope-sent",
    "envelope-voided",
    "recipient-sent",
    "envelope-corrected",
    "envelope-completed",
];

/// An enabled configuration for every sender and [`ALL_EVENTS`], with
/// `fields` over it: its ID.
async fn configure(e: &Env, fields: Value) -> u32 {
    let token = e.token_a(&e.admin_a).await;
    let mut body = with(json!({"allowEnvelopePublish": "true", "events": ALL_EVENTS}));
    for (name, value) in fields.as_object().unwrap() {
        body[name] = value.clone();
    }
    let (status, answer) = post(e, &token, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    answer["connectId"].as_str().unwrap().parse().unwrap()
}

/// An envelope with one document and these signers, all in one order.
fn definition(status: &str, signers: &[u32]) -> Value {
    let signers: Vec<Value> = signers.iter().map(|id| person(*id, 1)).collect();
    json!({
        "status": status,
        "emailSubject": "Subject",
        "documents": [inline_doc(1, &pdf(100))],
        "recipients": {"signers": signers},
        "customFields": {"textCustomFields": [{"fieldId": "5", "name": "A", "value": "a"}]},
    })
}

/// Sends everything that waits, as the worker would: claims each job, takes
/// its delivery and ends it as delivered. In the order of each stream.
async fn drain(e: &Env) -> Vec<DeliveryRow> {
    let mut sent = Vec::new();
    loop {
        let lease = Duration::from_secs(3600);
        let kinds = [CONNECT_DELIVER_KIND];
        let jobs = e.store.claim_jobs("w", &kinds, 100, lease).await.unwrap();
        if jobs.is_empty() {
            return sent;
        }
        for job in jobs {
            let account = job.payload["accountId"].as_str().unwrap().parse().unwrap();
            let id = job.payload["deliveryId"].as_str().unwrap().parse().unwrap();
            let mut tx = e.store.begin().await.unwrap();
            sent.push(tx.get_delivery(account, id).await.unwrap().unwrap());
            let ok = DeliveryStatus::Delivered;
            let at = common::t0();
            let done = tx
                .finish_delivery(account, id, ok, Some(200), None, at)
                .await;
            assert!(done.unwrap());
            tx.commit().await.unwrap();
        }
    }
}

type Got = (&'static str, Option<u32>);

/// The events `target` got, in order.
fn events_of(sent: &[DeliveryRow], target: ConnectTarget) -> Vec<Got> {
    sent.iter()
        .filter(|d| d.target == target)
        .map(|d| (d.event.as_str(), d.recipient_id))
        .collect()
}

async fn snapshot(e: &Env, delivery: &DeliveryRow) -> Value {
    let mut tx = e.store.begin().await.unwrap();
    let id = delivery.snapshot_id.unwrap();
    tx.get_connect_snapshot(e.a.id, id).await.unwrap().unwrap()
}

async fn put_envelope(e: &Env, token: &str, id: EnvelopeId, body: Value) {
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    let (status, answer) = e.on_envelope(op, id, "", token, Some(&body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

const SENT_TO_TWO: [Got; 3] = [
    ("recipient-sent", Some(1)),
    ("recipient-sent", Some(2)),
    ("envelope-sent", None),
];

#[tokio::test]
async fn a_send_queues_its_events_in_order() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let config = ConnectTarget::Config(configure(&e, json!({})).await);

    // Created as sent, with a receiver of its own that wants one event.
    let mut body = definition("sent", &[2, 1]);
    body["eventNotification"] = json!({
        "url": "https://own.example.test/",
        "events": ["recipient-sent"],
        "eventData": {"version": "restv2.1"},
    });
    let id = e.create_envelope(&token, &body).await;
    let sent = drain(&e).await;
    assert!(
        sent.iter()
            .all(|d| d.envelope_id == id && d.snapshot_id.is_none())
    );
    assert_eq!(events_of(&sent, config), SENT_TO_TWO);
    assert_eq!(events_of(&sent, ConnectTarget::Envelope), SENT_TO_TWO[..2]);

    // A draft says nothing until it is sent, and then to its own receiver too.
    body["status"] = json!("created");
    let id = e.create_envelope(&token, &body).await;
    assert_eq!(drain(&e).await, []);
    put_envelope(&e, &token, id, json!({"status": "sent"})).await;
    let sent = drain(&e).await;
    assert_eq!(events_of(&sent, config), SENT_TO_TWO);
    assert_eq!(events_of(&sent, ConnectTarget::Envelope), SENT_TO_TWO[..2]);

    // A signer added after the send, then the void.
    let added = json!({"signers": [person(3, 1)]});
    let op = ("Recipients_PostRecipients", Method::POST);
    let (status, answer) = e
        .on_envelope(op, id, "/recipients", &token, Some(&added))
        .await;
    assert!(status.is_success(), "{answer}");
    let void = json!({"status": "voided", "voidedReason": "why"});
    put_envelope(&e, &token, id, void).await;
    let sent = drain(&e).await;
    let expected = [("recipient-sent", Some(3)), ("envelope-voided", None)];
    assert_eq!(events_of(&sent, config), expected);

    // A sent envelope moved to the recycle bin is voided.
    let id = e.create_envelope(&token, &definition("sent", &[1])).await;
    drain(&e).await;
    let path = account_path(e.a.id, "/folders/recyclebin");
    let body = json!({"envelopeIds": [id.to_string()]});
    let (status, _, answer) = e
        .call(
            "Folders_PutFolderById",
            Method::PUT,
            &path,
            Some(&token),
            Some(&body),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let sent = drain(&e).await;
    assert_eq!(events_of(&sent, config), [("envelope-voided", None)]);
}

/// Every attempt at every message reads the summary, so it has a limit that
/// no sender can get around with long texts.
#[tokio::test]
async fn a_huge_summary_is_not_stored() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let data = json!({"version": "restv2.1", "includeData": ["recipients"]});
    configure(&e, json!({"eventData": data})).await;
    let mut body = definition("sent", &[1, 2, 3, 4, 5]);
    for (length, stored) in [(300_000, true), (500_000, false)] {
        for signer in body["recipients"]["signers"].as_array_mut().unwrap() {
            signer["emailNotification"] = json!({"emailBody": "x".repeat(length)});
        }
        e.create_envelope(&token, &body).await;
        let sent = drain(&e).await;
        assert_eq!(sent.len(), 6);
        assert!(
            sent.iter().all(|d| d.snapshot_id.is_some() == stored),
            "{length}"
        );
    }
}

/// The limit of the public reference, in characters.
#[tokio::test]
async fn an_email_blurb_has_a_limit() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = definition("created", &[1]);
    body["emailBlurb"] = json!("é".repeat(10_000));
    let id = e.create_envelope(&token, &body).await;
    let path = account_path(e.a.id, "/envelopes");
    body["emailBlurb"] = json!("é".repeat(10_001));
    let op = "Envelopes_PostEnvelopes";
    let (status, _, answer) = e
        .call(op, Method::POST, &path, Some(&token), Some(&body))
        .await;
    assert_refused(&(status, answer), BAD_PARAM, "create");
    let long = json!({"emailBlurb": body["emailBlurb"]});
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    let refused = e.on_envelope(op, id, "", &token, Some(&long)).await;
    assert_refused(&refused, BAD_PARAM, "update");
}

/// The items of a request are made one after the other, and a later one can
/// undo what an earlier one did. Receivers hear of the outcome only.
#[tokio::test]
async fn a_request_with_many_recipients_tells_of_its_outcome() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    configure(&e, json!({})).await;
    let post = ("Recipients_PostRecipients", Method::POST);
    let put = ("Recipients_PutRecipients", Method::PUT);
    let delete = ("Recipients_DeleteRecipients", Method::DELETE);
    // Recipients as (ID, routing order).
    type People<'a> = &'a [(u32, u32)];
    let cases: [(&str, People, _, People, &[u32]); 5] = [
        (
            "the first two go",
            &[(1, 1), (2, 2), (3, 3)],
            delete,
            &[(1, 1), (2, 2)],
            &[3],
        ),
        (
            "the order is reversed",
            &[(1, 1), (2, 2), (3, 3)],
            put.clone(),
            &[(1, 3), (2, 2), (3, 1)],
            &[3],
        ),
        (
            "all move back",
            &[(1, 1), (2, 2)],
            put,
            &[(1, 3), (2, 4)],
            &[],
        ),
        (
            "two before the current one",
            &[(1, 5)],
            post.clone(),
            &[(2, 3), (3, 2)],
            &[3],
        ),
        (
            "two beside the current one",
            &[(1, 1)],
            post,
            &[(3, 1), (2, 1)],
            &[2, 3],
        ),
    ];
    let signers = |people: People| -> Vec<Value> {
        people
            .iter()
            .map(|(id, order)| person(*id, *order))
            .collect()
    };
    for (name, before, op, change, activated) in cases {
        let mut body = definition("sent", &[]);
        body["recipients"]["signers"] = json!(signers(before));
        let id = e.create_envelope(&token, &body).await;
        drain(&e).await;
        let change = json!({ "signers": signers(change) });
        let (status, answer) = e
            .on_envelope(op, id, "/recipients", &token, Some(&change))
            .await;
        assert!(status.is_success(), "{name}: {answer}");
        let sent = drain(&e).await;
        let expected: Vec<Got> = activated
            .iter()
            .map(|id| ("recipient-sent", Some(*id)))
            .collect();
        assert_eq!(
            events_of(&sent, ConnectTarget::Config(1)),
            expected,
            "{name}"
        );
    }
}

#[tokio::test]
async fn only_receivers_that_asked_get_an_event() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let sender = e.sender_a.id.to_string();
    let other = UserId::new().to_string();
    let off = json!({"allowEnvelopePublish": "false"});
    let only = |id: &str| json!({"allUsers": "false", "userIds": [id]});
    let except = |id: &str| json!({"allUsersExcept": "true", "userIds": [id]});
    configure(&e, off).await;
    configure(&e, only(&other)).await;
    configure(&e, except(&sender)).await;
    configure(&e, json!({"events": ["envelope-completed"]})).await;
    e.create_envelope(&token, &definition("sent", &[1])).await;
    assert_eq!(e.faults.deliveries.load(Ordering::SeqCst), 0);

    let chosen = [
        configure(&e, only(&sender)).await,
        configure(&e, except(&other)).await,
    ];
    let id = e.create_envelope(&token, &definition("sent", &[1])).await;
    let targets: HashSet<_> = drain(&e).await.iter().map(|d| d.target).collect();
    assert_eq!(targets, HashSet::from(chosen.map(ConnectTarget::Config)));

    // The envelope's sender counts, not the admin who voids it.
    let admin = e.token_a(&e.admin_a).await;
    let void = json!({"status": "voided", "voidedReason": "why"});
    put_envelope(&e, &admin, id, void).await;
    let targets: HashSet<_> = drain(&e).await.iter().map(|d| d.target).collect();
    assert_eq!(targets, HashSet::from(chosen.map(ConnectTarget::Config)));

    // Another account's envelope is not A's to tell of.
    e.add_member(e.sender_a.id, e.b.id, Builtin::Sender).await;
    let in_b = e.token(&e.sender_a, e.b.id, &["signature"]).await;
    let path = account_path(e.b.id, "/envelopes");
    let body = definition("sent", &[1]);
    let (status, _, answer) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &path,
            Some(&in_b),
            Some(&body),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    assert_eq!(drain(&e).await, []);
}

#[tokio::test]
async fn one_snapshot_holds_what_anyone_asked_for() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let data = |parts: &[&str]| json!({"eventData": {"version": "restv2.1", "includeData": parts}});
    let bare = configure(&e, json!({})).await;
    configure(&e, data(&["recipients"])).await;
    configure(&e, data(&["custom_fields"])).await;
    let id = e
        .create_envelope(&token, &definition("sent", &[1, 2]))
        .await;
    let sent = drain(&e).await;
    assert_eq!(sent.len(), 9);
    let mut ids = HashSet::new();
    for d in &sent {
        let bare = d.target == ConnectTarget::Config(bare);
        assert_eq!(d.snapshot_id.is_none(), bare, "{d:?}");
        ids.extend(d.snapshot_id);
    }
    assert_eq!(ids.len(), 1);
    let with_one = sent.iter().find(|d| d.snapshot_id.is_some()).unwrap();
    let summary = snapshot(&e, with_one).await;
    // As the envelope is after the send.
    assert_eq!(summary["envelopeId"], id.to_string());
    assert_eq!(summary["status"], "sent");
    assert_eq!(summary["recipients"]["signers"][1]["status"], "sent");
    assert_eq!(summary["customFields"]["textCustomFields"][0]["value"], "a");
    assert!(summary.get("envelopeDocuments").is_none());

    // The void has its own, and the first is as it was.
    let void = json!({"status": "voided", "voidedReason": "why"});
    put_envelope(&e, &token, id, void).await;
    let voided = drain(&e).await;
    let with_two = voided.iter().find(|d| d.snapshot_id.is_some()).unwrap();
    assert_eq!(snapshot(&e, with_two).await["voidedReason"], "why");
    assert_eq!(snapshot(&e, with_one).await, summary);
}

#[tokio::test]
async fn a_thousand_recipients_share_one_snapshot() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let parts = json!({"eventData": {"version": "restv2.1", "includeData": ["recipients"]}});
    configure(&e, parts).await;
    let ids: Vec<u32> = (1..=1000).collect();
    e.create_envelope(&token, &definition("sent", &ids)).await;
    let sent = drain(&e).await;
    assert_eq!(sent.len(), 1001);
    let snapshots: HashSet<_> = sent.iter().map(|d| d.snapshot_id).collect();
    assert_eq!(snapshots.len(), 1);
}

#[tokio::test]
async fn a_change_that_is_not_committed_queues_nothing() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    configure(&e, json!({})).await;
    let draft = e
        .create_envelope(&token, &definition("created", &[1]))
        .await;
    e.faults.set_commit(CommitMode::Fail);
    let path = account_path(e.a.id, "/envelopes");
    let body = definition("sent", &[1]);
    let (status, _, _) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &path,
            Some(&token),
            Some(&body),
        )
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    let send = json!({"status": "sent"});
    let (status, _) = e.on_envelope(op, draft, "", &token, Some(&send)).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    e.faults.set_commit(CommitMode::Pass);
    // Both got as far as queueing their two events.
    assert_eq!(e.faults.deliveries.load(Ordering::SeqCst), 4);
    assert_eq!(drain(&e).await, []);
}

#[tokio::test]
async fn a_refused_notification_stores_nothing() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let path = account_path(e.a.id, "/envelopes");
    let legacy = json!({
        "url": "https://own.example.test/",
        "envelopeEvents": [{"envelopeEventStatusCode": "Completed"}],
    });
    let private = json!({
        "url": "https://169.254.169.254/",
        "events": ["envelope-sent"],
        "eventData": {"version": "restv2.1"},
    });
    for (notification, code) in [(legacy, NOT_OFFERED), (private, BAD_PARAM)] {
        let mut body = definition("sent", &[1]);
        body["eventNotification"] = notification;
        let (status, _, answer) = e
            .call(
                "Envelopes_PostEnvelopes",
                Method::POST,
                &path,
                Some(&token),
                Some(&body),
            )
            .await;
        assert_refused(&(status, answer), code, code);
    }
    assert_eq!((e.envelope_count().await, e.blob_count()), (0, 0));
}

/// Only the create reads it; an update and new documents ignore it, a legacy
/// one too (D-0005).
#[tokio::test]
async fn a_later_notification_is_ignored() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(&token, &definition("created", &[1]))
        .await;
    let own = json!({"url": "x", "envelopeEvents": [{"envelopeEventStatusCode": "Sent"}]});
    let body = json!({"documents": [inline_doc(2, &pdf(20))], "eventNotification": own});
    let op = ("Documents_PutDocuments", Method::PUT);
    let (status, answer) = e
        .on_envelope(op, id, "/documents", &token, Some(&body))
        .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let body = json!({"status": "sent", "eventNotification": own});
    put_envelope(&e, &token, id, body).await;
    let mut tx = e.store.begin().await.unwrap();
    assert_eq!(tx.get_event_notification(e.a.id, id).await.unwrap(), None);
    tx.rollback().await.unwrap();
    assert_eq!(drain(&e).await, []);
}

use common::on_postgres;
common::on_both_databases! { authentication_snapshot, }

async fn authentication_snapshot() {
    let e = common::env_built(Default::default(), |s| s.sms = Some(true)).await;
    let token = e.token_a(&e.sender_a).await;
    configure(
        &e,
        json!({"eventData":{"version":"restv2.1","includeData":["recipients"]}}),
    )
    .await;
    let mut body = definition("sent", &[1]);
    let signer = &mut body["recipients"]["signers"][0];
    signer["requireIdLookup"] = json!("true");
    signer["idCheckConfigurationName"] = json!("SMS Auth $");
    signer["smsAuthentication"] = json!({"senderProvidedNumbers":["4155550100"]});
    let id = e.create_envelope(&token, &body).await;
    let sent = drain(&e).await;
    let first = snapshot(&e, &sent[0]).await;
    assert!(
        first["recipients"]["signers"][0]
            .get("recipientAuthenticationStatus")
            .is_none()
    );
    let r = e.read_recipients(id).await.remove(0);
    let at = signxline_store::RecipientAt {
        account: e.a.id,
        envelope: id,
        recipient: 1,
        guid: r.recipient_id_guid,
        auth_version: r.auth_version,
    };
    let result = json!({"status":"Fail","eventTimestamp":"2026-12-30T12:00:00Z"});
    let mut tx = e.store.begin().await.unwrap();
    tx.authentication_result(&at, true, &result.to_string())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    put_envelope(
        &e,
        &token,
        id,
        json!({"status":"voided","voidedReason":"Cancelled"}),
    )
    .await;
    let voided = drain(&e).await;
    let last = snapshot(&e, &voided[0]).await;
    assert_eq!(
        last["recipients"]["signers"][0]["recipientAuthenticationStatus"],
        json!({"smsAuthResult":result})
    );
}
