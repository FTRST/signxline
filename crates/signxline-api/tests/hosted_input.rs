//! `inPersonSigners` of the REST API (D-0256).
mod common;
use axum::http::{Method, StatusCode};
use common::{account_path, env, on_both_databases, on_postgres};
use serde_json::{Value, json};
use signxline_store::Builtin;

const CREATE: &str = "Envelopes_PostEnvelopes";
const GET: (&str, Method) = ("Recipients_GetRecipients", Method::GET);
const PUT: (&str, Method) = ("Recipients_PutRecipients", Method::PUT);
const POST: (&str, Method) = ("Recipients_PostRecipients", Method::POST);

on_both_databases! {round_trip,refusals,changes,}

fn guest(id: &str) -> Value {
    json!({"recipientId": id, "hostName": "Hedda Host", "hostEmail": "hedda@example.test",
        "signerName": "Gus Guest"})
}
fn with(mut base: Value, more: Value) -> Value {
    for (key, value) in more.as_object().unwrap() {
        base[key] = value.clone();
    }
    base
}
fn draft(guest: Value) -> Value {
    json!({"status": "created", "emailSubject": "Lease", "recipients": {"inPersonSigners": [guest]}})
}
async fn host(e: &common::Env, name: &str, email: &str) {
    let user = e.add_user(name, email).await;
    e.add_member(user.id, e.a.id, Builtin::Sender).await;
}

async fn round_trip() {
    let e = env().await;
    host(&e, "Hedda Host", "hedda@example.test").await;
    let token = e.token_a(&e.sender_a).await;
    let tabs = json!({"signHereTabs": [{"anchorString": "Sign:", "documentId": "1"}]});
    let mut body = draft(with(guest("2"), json!({"tabs": tabs, "routingOrder": "2"})));
    body["recipients"]["inPersonSigners"][0]["phoneNumber"] = json!({});
    body["recipients"]["inPersonSigners"][0]["additionalNotifications"] = json!([]);
    body["documents"] =
        json!([{"documentId": "1", "name": "a.pdf", "documentBase64": "JVBERi0xLjcKYQ=="}]);
    body["recipients"]["signers"] =
        json!([{"recipientId": "1", "name": "Ada", "email": "ada@example.test"}]);
    let id = e.create_envelope(&token, &body).await;
    let (status, v) = e
        .on_envelope(GET, id, "/recipients?include_tabs=true", &token, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&v["signers"][0]["name"], &v["recipientCount"]),
        (&json!("Ada"), &json!("2"))
    );
    let got = &v["inPersonSigners"][0];
    for (key, value) in [
        ("hostName", json!("Hedda Host")),
        ("hostEmail", json!("hedda@example.test")),
        ("signerName", json!("Gus Guest")),
        ("inPersonSigningType", json!("inPersonSigner")),
        ("recipientType", json!("inpersonsigner")),
        ("signerEmail", Value::Null),
        ("name", Value::Null),
        ("email", Value::Null),
    ] {
        assert_eq!(got[key], value, "{key}: {got}");
    }
    assert_eq!(got["tabs"]["signHereTabs"].as_array().unwrap().len(), 1);
}

async fn refusals() {
    let e = env().await;
    host(&e, "Hedda Host", "hedda@example.test").await;
    let token = e.token_a(&e.sender_a).await;
    let path = account_path(e.a.id, "/envelopes");
    let invalid = "INVALID_REQUEST_PARAMETER";
    for (more, code) in [
        (json!({"hostName": "hedda host"}), invalid),
        (json!({"hostEmail": "nobody@example.test"}), invalid),
        (json!({"hostName": null}), invalid),
        (json!({"signerName": " "}), invalid),
        (json!({"signerName": "x".repeat(101)}), invalid),
        (json!({"clientUserId": "7"}), invalid),
        (json!({"inPersonSigningType": "other"}), invalid),
        (
            json!({"inPersonSigningType": "notary"}),
            "NOT_IMPLEMENTED_IN_THIS_RELEASE",
        ),
        (
            json!({"signerEmail": "no address"}),
            "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT",
        ),
    ] {
        let body = draft(with(guest("1"), more));
        let (status, _, v) = e
            .call(CREATE, Method::POST, &path, Some(&token), Some(&body))
            .await;
        assert_eq!(
            (status, &v["errorCode"]),
            (StatusCode::BAD_REQUEST, &json!(code)),
            "{body}"
        );
    }
    // A host's guest cannot receive a text, even as a second delivery.
    let number = json!({"countryCode":"+1","number":"415-555-0100"});
    for (field, value) in [
        ("phoneNumber", number.clone()),
        (
            "additionalNotifications",
            json!([{"secondaryDeliveryMethod":"SMS","phoneNumber":number}]),
        ),
    ] {
        let body = draft(with(guest("1"), json!({(field): value})));
        let (status, _, v) = e
            .call(CREATE, Method::POST, &path, Some(&token), Some(&body))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(v["errorCode"], "NOT_IMPLEMENTED_IN_THIS_RELEASE");
        assert!(v["message"].as_str().unwrap().contains(field), "{v}");
    }
    assert_eq!(e.envelope_count().await, 0);
}

async fn changes() {
    let e = env().await;
    host(&e, "Hedda Host", "hedda@example.test").await;
    host(&e, "Hugo Host", "hugo@example.test").await;
    let token = e.token_a(&e.sender_a).await;
    let empty = json!({"status": "created", "emailSubject": "Lease"});
    let id = e.create_envelope(&token, &empty).await;
    let body =
        json!({"inPersonSigners": [guest("1"), with(guest("2"), json!({"hostName": "Otto"}))]});
    let (status, v) = e
        .on_envelope(POST, id, "/recipients", &token, Some(&body))
        .await;
    let list = v["inPersonSigners"].as_array().unwrap();
    assert_eq!((status, list.len()), (StatusCode::CREATED, 2), "{v}");
    assert_eq!(list[0]["signerName"], "Gus Guest");
    assert_eq!(
        list[1]["errorDetails"]["errorCode"],
        "INVALID_REQUEST_PARAMETER"
    );

    let put = async |body: Value| {
        let (_, v) = e
            .on_envelope(PUT, id, "/recipients", &token, Some(&body))
            .await;
        v["recipientUpdateResults"][0]["errorDetails"]["errorCode"].clone()
    };
    let one = |more| json!({"inPersonSigners": [with(json!({"recipientId": "1"}), more)]});
    let refused = json!("INVALID_REQUEST_PARAMETER");
    assert_eq!(
        put(one(json!({"signerEmail": "gus@example.test"}))).await,
        Value::Null
    );
    // Half of another host is no host.
    assert_eq!(put(one(json!({"hostName": "Hugo Host"}))).await, refused);
    let hugo = json!({"hostName": "Hugo Host", "hostEmail": "hugo@example.test"});
    assert_eq!(put(one(hugo)).await, Value::Null);
    assert_eq!(put(one(json!({"clientUserId": "7"}))).await, refused);
    // A guest doesn't become an ordinary signer, nor the other way round.
    assert_eq!(
        put(json!({"signers": [{"recipientId": "1", "name": "X"}]})).await,
        refused
    );

    let (_, v) = e.on_envelope(GET, id, "/recipients", &token, None).await;
    let got = &v["inPersonSigners"][0];
    assert_eq!(
        (&got["hostName"], &got["signerEmail"]),
        (&json!("Hugo Host"), &json!("gus@example.test"))
    );
    assert_eq!(v["signers"], json!([]));
    // What a GET gave can be sent back, also when the host has left.
    let hugo = e
        .store
        .begin()
        .await
        .unwrap()
        .find_user_by_email("hugo@example.test")
        .await;
    let mut tx = e.store.begin().await.unwrap();
    tx.delete_membership(hugo.unwrap().unwrap().id, e.a.id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(put(json!({"inPersonSigners": [got]})).await, Value::Null);
    assert_eq!(put(one(json!({"signerEmail": ""}))).await, Value::Null);
}
