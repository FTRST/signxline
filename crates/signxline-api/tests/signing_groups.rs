mod common;
use axum::http::Method;
use common::{Env, account_path, env, on_both_databases, on_postgres};
use serde_json::{Value, json};
use signxline_core::rights::Builtin;
use signxline_store::SigningGroupId;
use sqlx::Connection;

on_both_databases! {
 create_read_change_delete, each_entry_alone, limits_by_count, an_address_once,
 a_new_address_is_a_new_member, admins_write_all_read, other_types_are_empty,
 a_group_in_use_stays, ids_of_another_account,
}

async fn call(e: &Env, m: Method, path: &str, body: Value) -> Value {
    let token = e.token_a(&e.admin_a).await;
    let status = if m == Method::POST { 201 } else { 200 };
    let suffix = if path.ends_with("/users") {
        "SigningGroupUsers"
    } else if path.starts_with('/') {
        "SigningGroup"
    } else {
        "SigningGroups"
    };
    let verb = match m {
        Method::GET => "Get",
        Method::POST => "Post",
        Method::PUT => "Put",
        _ => "Delete",
    };
    let (s, _, v) = e
        .call(
            &format!("SigningGroups_{verb}{suffix}"),
            m,
            &account_path(e.a.id, &format!("/signing_groups{path}")),
            Some(&token),
            (!body.is_null()).then_some(&body),
        )
        .await;
    assert_eq!(s.as_u16(), status, "{v}");
    v
}
fn user(n: usize) -> Value {
    json!({"userName":format!("Person {n}"),"email":format!("p{n}@example.org")})
}
async fn team(e: &Env) -> String {
    let v = call(
        e,
        Method::POST,
        "",
        json!({"groups":[{"groupName":"Team","groupEmail":"team@example.org","users":[user(1)]}]}),
    )
    .await;
    v["groups"][0]["signingGroupId"].as_str().unwrap().into()
}
async fn create_read_change_delete() {
    let e = env().await;
    let id = team(&e).await;
    assert!(id.parse::<i64>().unwrap() > 0);
    let path = format!("/{id}");
    let g = call(&e, Method::GET, &path, Value::Null).await;
    assert_eq!(g["groupEmail"], "team@example.org");
    assert_eq!(g["users"], json!([user(1)]));
    assert!(g["created"].is_string());
    let list = call(&e, Method::GET, "", Value::Null).await;
    assert!(list["groups"][0].get("users").is_none());
    let g = call(&e, Method::PUT, &path, json!({"users":[user(2)]})).await;
    assert_eq!(g["users"].as_array().unwrap().len(), 2);
    let body = json!({"groups":[{"signingGroupId":id,"groupName":"Next"}]});
    call(&e, Method::PUT, "", body.clone()).await;
    let list = call(&e, Method::GET, "?include_users=true", Value::Null).await;
    assert_eq!(list["groups"][0]["groupName"], "Next");
    assert_eq!(list["groups"][0]["users"].as_array().unwrap().len(), 2);
    call(&e, Method::DELETE, "", body).await;
    assert_eq!(
        call(&e, Method::GET, "", Value::Null).await["groups"],
        json!([])
    );
}
async fn each_entry_alone() {
    let e = env().await;
    let body = json!({"groups":[
        {"groupName":"One"},{"groupName":"ONE"},{"groupName":"bad\n"},
        {"groupName":"a".repeat(101)},{"groupName":"Two"}
    ]});
    let v = call(&e, Method::POST, "", body).await;
    for i in 1..4 {
        assert!(v["groups"][i]["errorDetails"].is_object())
    }
    let id = v["groups"][4]["signingGroupId"].as_str().unwrap();
    let path = format!("/{id}/users");
    let body = json!({"users":[
        user(1), {"email":"bad","userName":"Secret"},
        {"email":"a@example.org","userName":"a\r"},
        {"email":"a@example.org","userName":"x".repeat(101)}, user(2)
    ]});
    let v = call(&e, Method::PUT, &path, body).await;
    for i in 1..4 {
        assert!(v["users"][i]["errorDetails"].is_object());
        assert!(v["users"][i].get("email").is_none())
    }
    assert_eq!(
        call(&e, Method::GET, &path, Value::Null).await["users"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}
async fn limits_by_count() {
    let e = env().await;
    let groups: Vec<_> = (0..51)
        .map(|n| json!({"groupName":n.to_string()}))
        .collect();
    let v = call(&e, Method::POST, "", json!({"groups":groups})).await;
    assert!(v["groups"][50]["errorDetails"].is_object());
    let id = v["groups"][49]["signingGroupId"].as_str().unwrap();
    let users: Vec<_> = (0..51).map(user).collect();
    let v = call(
        &e,
        Method::PUT,
        &format!("/{id}/users"),
        json!({"users":users}),
    )
    .await;
    assert_eq!(v["users"][49], user(49));
    assert!(v["users"][50]["errorDetails"].is_object());
}
async fn member(e: &Env, id: &str) -> signxline_store::MemberId {
    e.store
        .begin()
        .await
        .unwrap()
        .signing_group(e.a.id, SigningGroupId(id.parse().unwrap()))
        .await
        .unwrap()
        .unwrap()
        .members[0]
        .id
}
async fn an_address_once() {
    let e = env().await;
    let id = team(&e).await;
    let before = member(&e, &id).await;
    let path = format!("/{id}/users");
    call(
        &e,
        Method::PUT,
        &path,
        json!({"users":[{"email":"P1@example.org","userName":"New"}]}),
    )
    .await;
    let v = call(&e, Method::GET, &path, Value::Null).await;
    assert_eq!(v["users"].as_array().unwrap().len(), 1);
    assert_eq!(v["users"][0]["userName"], "New");
    assert_eq!(before, member(&e, &id).await);
}
async fn a_new_address_is_a_new_member() {
    let e = env().await;
    let id = team(&e).await;
    let before = member(&e, &id).await;
    let path = format!("/{id}/users");
    call(&e, Method::DELETE, &path, json!({"users":[user(1)]})).await;
    call(&e, Method::PUT, &path, json!({"users":[user(2)]})).await;
    assert_ne!(before, member(&e, &id).await);
    assert!(
        e.store
            .begin()
            .await
            .unwrap()
            .member(before)
            .await
            .unwrap()
            .is_none()
    );
}
async fn admins_write_all_read() {
    let e = env().await;
    team(&e).await;
    let t = e.token_a(&e.sender_a).await;
    let path = account_path(e.a.id, "/signing_groups");
    assert_eq!(
        e.call(
            "SigningGroups_GetSigningGroups",
            Method::GET,
            &path,
            Some(&t),
            None
        )
        .await
        .0,
        200
    );
    let s = e.settings().await;
    for key in ["maximumSigningGroups", "maximumUsersPerSigningGroup"] {
        assert_eq!(s[key], "50")
    }
    assert_eq!(s["allowSigningGroups"], "true");
    for (admin, token) in [(false, t), (true, e.token_a(&e.admin_a).await)] {
        if admin {
            e.set_settings(&json!({"allowSigningGroups":"false"})).await;
        }
        assert_eq!(
            e.call(
                "SigningGroups_PostSigningGroups",
                Method::POST,
                &path,
                Some(&token),
                Some(&json!({"groups":[{"groupName":"New"}]}))
            )
            .await
            .0,
            403
        );
    }
}
async fn other_types_are_empty() {
    let e = env().await;
    team(&e).await;
    for ty in ["privateSigningGroup", "systemSigningGroup"] {
        assert_eq!(
            call(&e, Method::GET, &format!("?group_type={ty}"), Value::Null).await["groups"],
            json!([])
        );
    }
}
async fn a_group_in_use_stays() {
    let e = env().await;
    let id = team(&e).await;
    let definition = json!({"status":"created","recipients":{"signers":[
        {"recipientId":"1","name":"One","email":"one@example.org"}
    ]}});
    let envelope = e
        .create_envelope(&e.token_a(&e.admin_a).await, &definition)
        .await;
    macro_rules! fixture {
        ($db:expr) => {{
            let mut db = $db;
            sqlx::query(
                "UPDATE recipient SET signing_group_id=$1, signing_group_name='Team'
                         WHERE envelope_id=$2",
            )
            .bind(id.parse::<i64>().unwrap())
            .bind(envelope.to_string())
            .execute(&mut db)
            .await
            .unwrap();
            let mut tx = e.store.begin().await.unwrap();
            let key = SigningGroupId(id.parse().unwrap());
            assert!(!tx.waiting_for(e.a.id, key).await.unwrap());
            tx.commit().await.unwrap();
            sqlx::query("UPDATE envelope SET status='sent' WHERE id=$1")
                .bind(envelope.to_string())
                .execute(&mut db)
                .await
                .unwrap();
        }};
    }
    if let Ok(url) = common::POSTGRES.try_with(String::clone) {
        fixture!(sqlx::PgConnection::connect(&url).await.unwrap())
    } else {
        fixture!(
            sqlx::SqliteConnection::connect(e.sqlite_path().to_str().unwrap())
                .await
                .unwrap()
        )
    }
    let path = format!("/{id}/users");
    call(&e, Method::PUT, &path, json!({"users":[user(2)]})).await;
    let v = call(
        &e,
        Method::DELETE,
        &path,
        json!({"users":[user(2),user(1)]}),
    )
    .await;
    assert_eq!(v["users"][0], user(2));
    assert!(v["users"][1]["errorDetails"].is_object());
    let v = call(
        &e,
        Method::DELETE,
        "",
        json!({"groups":[{"signingGroupId":id}]}),
    )
    .await;
    assert!(v["groups"][0]["errorDetails"].is_object());
    assert_eq!(
        call(&e, Method::GET, &format!("/{id}"), Value::Null).await["users"],
        json!([user(1)])
    );
}
async fn ids_of_another_account() {
    let e = env().await;
    let id = team(&e).await;
    e.add_member(e.admin_a.id, e.b.id, Builtin::Admin).await;
    let t = e.token(&e.admin_a, e.b.id, &["signature"]).await;
    for key in [&id, "999999"] {
        let path = account_path(e.b.id, &format!("/signing_groups/{key}"));
        assert_eq!(
            e.call(
                "SigningGroups_GetSigningGroup",
                Method::GET,
                &path,
                Some(&t),
                None
            )
            .await
            .0,
            404
        );
    }
    let v = e
        .call(
            "SigningGroups_DeleteSigningGroups",
            Method::DELETE,
            &account_path(e.b.id, "/signing_groups"),
            Some(&t),
            Some(&json!({"groups":[{"signingGroupId":id}]})),
        )
        .await
        .2;
    assert!(v["groups"][0]["errorDetails"].is_object());
}
