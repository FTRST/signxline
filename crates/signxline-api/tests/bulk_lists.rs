//! Lists for bulk sends (D-0258).
mod common;
use axum::http::{Method, StatusCode};
use common::{Env, account_path, env, on_both_databases, on_postgres};
use serde_json::{Value, json};
use signxline_store::Builtin;

on_both_databases! {one_owner,checks,limits,}

fn person(role: &str) -> Value {
    json!({"roleName": role, "name": "Ada", "email": "ada@example.test", "tabs": []})
}
/// As the published examples send it.
fn list() -> Value {
    let copy = json!({"recipients": [person("signer"), person("cc")], "customFields": []});
    json!({"name": "sample.csv", "bulkCopies": [copy, copy]})
}
fn with(change: impl Fn(&mut Value)) -> Value {
    let mut list = list();
    change(&mut list["bulkCopies"][0]);
    list
}

async fn call(
    e: &Env,
    method: Method,
    id: Option<&str>,
    token: &str,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let (op, path) = match (&method, id) {
        (&Method::GET, None) => ("BulkSendV2CRUD_GetBulkSendLists", String::new()),
        (&Method::GET, Some(id)) => ("BulkSendV2CRUD_GetBulkSendList", format!("/{id}")),
        (&Method::PUT, Some(id)) => ("BulkSendV2CRUD_PutBulkSendList", format!("/{id}")),
        (&Method::DELETE, Some(id)) => ("BulkSendV2CRUD_DeleteBulkSendList", format!("/{id}")),
        _ => ("BulkSendV2CRUD_PostBulkSendList", String::new()),
    };
    let path = account_path(e.a.id, &format!("/bulk_send_lists{path}"));
    let (status, _, v) = e.call(op, method, &path, Some(token), body).await;
    (status, v)
}

async fn one_owner() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let (status, made) = call(&e, Method::POST, None, &token, Some(&list())).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let id = made["listId"].as_str().unwrap();
    assert_eq!(made["name"], "sample.csv");
    assert_eq!(made["bulkCopies"][1]["recipients"][1], person("cc"));
    assert_eq!(
        call(&e, Method::GET, Some(id), &token, None).await,
        (StatusCode::OK, made.clone())
    );

    let mut other = list();
    other["name"] = json!("Second");
    let (_, second) = call(&e, Method::POST, None, &token, Some(&other)).await;
    let (_, all) = call(&e, Method::GET, None, &token, None).await;
    let all = all["bulkListSummaries"].as_array().unwrap().clone();
    assert_eq!(all.len(), 2);
    assert!(
        all.iter()
            .all(|l| l["createdByUser"] == e.sender_a.id.to_string())
    );

    // Nobody else has it, an admin neither, and it stays as it was.
    let admin = e.add_user("Boss", "boss@example.test").await;
    e.add_member(admin.id, e.a.id, Builtin::Admin).await;
    for other in [e.token_a(&admin).await, e.other_sender().await] {
        let none = call(&e, Method::GET, None, &other, None).await;
        assert_eq!(none.1["bulkListSummaries"], json!([]));
        for (method, body) in [
            (Method::GET, None),
            (Method::PUT, Some(list())),
            (Method::DELETE, None),
        ] {
            let got = call(&e, method, Some(id), &other, body.as_ref()).await;
            assert_eq!(got.1["errorCode"], "BULK_SEND_LIST_NOT_FOUND");
        }
    }
    assert_eq!(call(&e, Method::GET, Some(id), &token, None).await.1, made);

    let (status, put) = call(
        &e,
        Method::PUT,
        Some(id),
        &token,
        Some(&json!({"name": "Empty"})),
    )
    .await;
    assert_eq!(
        (status, &put["name"], &put["bulkCopies"]),
        (StatusCode::OK, &json!("Empty"), &json!([]))
    );
    let (status, left) = call(&e, Method::DELETE, Some(id), &token, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(left["bulkListSummaries"].as_array().unwrap().len(), 1);
    assert_eq!(
        left["bulkListSummaries"][0]["bulkSendListId"],
        second["listId"]
    );
    for id in [id, "1"] {
        let gone = call(&e, Method::GET, Some(id), &token, None).await;
        assert_eq!(gone.1["errorCode"], "BULK_SEND_LIST_NOT_FOUND");
    }
}

async fn checks() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let invalid = "INVALID_REQUEST_PARAMETER";
    let first = |more: Value| {
        with(|copy| {
            for (key, value) in more.as_object().unwrap() {
                copy["recipients"][0][key] = value.clone();
            }
        })
    };
    for (body, code) in [
        (
            first(json!({"email": "nobody"})),
            "BULK_SEND_EMAIL_ADDRESS_NOT_VALID",
        ),
        (
            first(json!({"roleName": "CC"})),
            "BULK_SEND_RECIPIENT_IDS_MUST_BE_UNIQUE",
        ),
        (first(json!({"recipientId": "1"})), invalid),
        (first(json!({"roleName": null, "recipientId": 1})), invalid),
        (first(json!({"roleName": null})), invalid),
        (first(json!({"name": " "})), invalid),
        (
            first(json!({"tabs": [{"tabLabel": "a"}, {"tabLabel": "A"}]})),
            invalid,
        ),
        (
            first(json!({"accessCode": "1"})),
            "NOT_IMPLEMENTED_IN_THIS_RELEASE",
        ),
        (
            first(json!({"deliveryMethod": "SMS"})),
            "NOT_IMPLEMENTED_IN_THIS_RELEASE",
        ),
        (
            with(|c| c["prefillTabs"] = json!([{}])),
            "NOT_IMPLEMENTED_IN_THIS_RELEASE",
        ),
        (
            with(|c| c["customFields"] = json!([{"value": "x"}])),
            invalid,
        ),
    ] {
        let (status, v) = call(&e, Method::POST, None, &token, Some(&body)).await;
        assert_eq!(
            (status, &v["errorCode"]),
            (StatusCode::BAD_REQUEST, &json!(code)),
            "{body}"
        );
    }
    // Numbers and names in any case, and null where nothing is asked for.
    let id = |n: Value| {
        json!({"RECIPIENTID": n, "name": "Ada", "email": "ada@example.test",
        "deliveryMethod": "Email", "accessCode": null, "tabs": [{"tabLabel": "Total", "initialValue": 12}]})
    };
    let body = json!({"bulkCopies": [{"recipients": [id(json!(1)), id(json!("02"))]}]});
    let (status, v) = call(&e, Method::POST, None, &token, Some(&body)).await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    let people = &v["bulkCopies"][0]["recipients"];
    assert_eq!(
        (&people[0]["recipientId"], &people[1]["recipientId"]),
        (&json!("1"), &json!("2"))
    );
    assert_eq!(people[0]["tabs"][0]["initialValue"], "12");
}

async fn limits() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let copy = list()["bulkCopies"][0].clone();
    for (count, status, code) in [
        (1000, StatusCode::CREATED, Value::Null),
        (
            1001,
            StatusCode::BAD_REQUEST,
            json!("BULK_SEND_MAX_COPIES_EXCEEDED"),
        ),
    ] {
        let body = json!({"bulkCopies": vec![copy.clone(); count]});
        let got = call(&e, Method::POST, None, &token, Some(&body)).await;
        assert_eq!((got.0, &got.1["errorCode"]), (status, &code));
    }
    let body = json!({"name": "x", "bulkCopies": [], "other": "y".repeat(4 << 20)});
    let got = call(&e, Method::POST, None, &token, Some(&body)).await;
    assert_eq!(
        (got.0, &got.1["errorCode"]),
        (StatusCode::PAYLOAD_TOO_LARGE, &json!("REQUEST_TOO_LARGE"))
    );
}
