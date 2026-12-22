//! Connect configurations and HMAC keys over HTTP (Plan 1.7 spec §5).

mod common;

use axum::http::{Method, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::{Env, REST_HOST, account_path, env, error_code};
use serde_json::{Value, json};
use signxline_api::ApiError;
use signxline_api::connect::parse_notification;
use signxline_core::SecretPurpose;
use signxline_store::Role;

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
    e.add_member(e.admin_a.id, e.b.id, Role::Admin).await;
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
        ("deliveryMode", json!("Aggregate")),
        ("configurationType", json!("salesforce")),
        ("eventData.version", json!({"version": "xml"})),
        ("eventData.version", json!({"includeData": []})),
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
        "eventData": {"version": "restv2.1", "includeData": [""]},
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
    for index in ["1", "2"] {
        let (status, body) = secret(&e, &token, Method::POST, "").await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(body["keyId"], index);
        assert!(body["createdDateTime"].is_string());
        let text = body["secret"].as_str().unwrap().to_owned();
        assert_eq!(STANDARD.decode(&text).unwrap().len(), 32);
        secrets.push(text);
    }
    assert_ne!(secrets[0], secrets[1]);
    let third = secret(&e, &token, Method::POST, "").await;
    assert_refused(&third, BAD_PARAM, "a third key");

    let (status, shown) = secret(&e, &token, Method::GET, "").await;
    assert_eq!(status, StatusCode::OK);
    let entries = shown["secrets"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    for (n, entry) in entries.iter().enumerate() {
        assert_eq!(entry["keyId"], (n + 1).to_string());
        assert_eq!(entry["secret"], secrets[n][..4]);
    }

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
    assert_eq!(shown["secrets"].as_array().unwrap().len(), 1);
    assert_eq!(shown["secrets"][0]["keyId"], "1");
    assert_eq!(shown["secrets"][0]["secret"], secrets[1][..4]);
}

// ------------------------------------------------------- eventNotification

#[test]
fn a_notification_follows_the_same_rules() {
    let parse = |body: Value| parse_notification(&serde_json::to_vec(&body).unwrap(), false);
    let base = json!({
        "url": "https://hooks.example.test/",
        "events": ["envelope-sent"],
        "eventData": {"version": "restv2.1", "includeData": ["", "recipients"]},
        "includeHMAC": "true",
        "requireAcknowledgment": "false",
    });
    let settings = parse(base.clone()).unwrap();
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
