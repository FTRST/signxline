mod common;
use axum::http::Method;
use common::{Env, account_path, env, on_both_databases, on_postgres};
use serde_json::{Value, json};
use signxline_core::rights::{Builtin, Right};
on_both_databases! {
    invalid_group_text, everyone_profile_and_foreign_ids,
    membership_limits_and_audit,
    system_groups_are_derived_and_fixed,
    rights_add_up,
    deleting_a_group_takes_its_rights,
    members_each_alone,
    limits_by_count,
    filtered_pages,
}

async fn call(e: &Env, m: Method, id: &str, body: Value, status: u16) -> Value {
    let (suffix, n) = if id.is_empty() {
        (String::new(), "Groups")
    } else {
        (format!("/{id}/users"), "GroupUsers")
    };
    let verb = match m {
        Method::GET => "Get",
        Method::PUT => "Put",
        Method::POST => "Post",
        _ => "Delete",
    };
    let t = e.token_a(&e.admin_a).await;
    let (s, _, v) = e
        .call(
            &format!("Groups_{verb}{n}"),
            m,
            &account_path(e.a.id, &format!("/groups{suffix}")),
            Some(&t),
            (!body.is_null()).then_some(&body),
        )
        .await;
    assert_eq!(s.as_u16(), status, "{v}");
    v
}

async fn system_groups_are_derived_and_fixed() {
    let e = env().await;
    let v = call(&e, Method::GET, "", Value::Null, 200).await;
    for g in v["groups"].as_array().unwrap() {
        assert!(g["usersCount"].is_string());
        let users = call(
            &e,
            Method::GET,
            g["groupId"].as_str().unwrap(),
            Value::Null,
            200,
        )
        .await;
        assert_eq!(
            users["totalSetSize"],
            if g["groupName"] == "Everyone" {
                "2"
            } else {
                "1"
            }
        );
        let r = call(
            &e,
            Method::DELETE,
            "",
            json!({"groups":[{"groupId":g["groupId"]}]}),
            200,
        )
        .await;
        assert!(r["groups"][0]["errorDetails"].is_object());
    }
}

async fn team(e: &Env) -> String {
    let p = e
        .store
        .begin()
        .await
        .unwrap()
        .profiles(e.a.id)
        .await
        .unwrap()
        .into_iter()
        .find(|p| p.name == "DS Sender")
        .unwrap();
    let v = call(
        e,
        Method::POST,
        "",
        json!({"groups":[{"groupName":"Team","permissionProfileId":p.id.to_string()}]}),
        201,
    )
    .await;
    v["groups"][0]["groupId"].as_str().unwrap().into()
}

async fn check_rights(delete: bool) {
    let e = env().await;
    e.add_member(e.sender_a.id, e.a.id, Builtin::Viewer).await;
    let id = team(&e).await;
    call(
        &e,
        Method::PUT,
        &id,
        json!({"users":[{"userId":e.sender_a.id.to_string()}]}),
        200,
    )
    .await;
    if delete {
        call(
            &e,
            Method::DELETE,
            "",
            json!({"groups":[{"groupId":id}]}),
            200,
        )
        .await;
    }
    let mut tx = e.store.begin().await.unwrap();
    let rights = tx
        .read_rights(e.a.id, e.sender_a.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rights.has(Right::Send), !delete);
}

async fn rights_add_up() {
    check_rights(false).await;
}

async fn deleting_a_group_takes_its_rights() {
    check_rights(true).await;
}

async fn members_each_alone() {
    let e = env().await;
    let id = team(&e).await;
    let t = e.token_a(&e.admin_a).await;
    e.call(
        "Users_DeleteUsers",
        Method::DELETE,
        &account_path(e.a.id, "/users"),
        Some(&t),
        Some(&json!({"users":[{"userId":e.sender_a.id.to_string()}]})),
    )
    .await;
    let v=call(
 &e,Method::PUT,&id,json!({"users":[{"userId":"unknown"},{"userId":e.sender_a.id.to_string()},{"userId":e.admin_a.id.to_string()}]}),200).await;
    assert_eq!(v["users"][0]["errorDetails"]["errorCode"], "USER_NOT_FOUND");
    assert_eq!(
        v["users"][1]["errorDetails"]["errorCode"],
        "USER_LACKS_MEMBERSHIP"
    );
    assert!(v["users"][2]["errorDetails"].is_null());
}

async fn limits_by_count() {
    let e = env().await;
    for i in [0, 500] {
        let rows: Vec<_> = (i..i + 500)
            .map(|n| json!({"groupName":format!("G{n}")}))
            .collect();
        let v = call(&e, Method::POST, "", json!({"groups":rows}), 201).await;
        assert!(v["groups"][499]["groupId"].is_string());
    }
    let v = call(
        &e,
        Method::POST,
        "",
        json!({"groups":[{"groupName":"Extra"}]}),
        201,
    )
    .await;
    assert!(v["groups"][0]["errorDetails"].is_object());
}

async fn everyone_profile_and_foreign_ids() {
    let e = env().await;
    let mut tx = e.store.begin().await.unwrap();
    let everyone = tx.everyone_group(e.a.id).await.unwrap().to_string();
    let other = tx.everyone_group(e.b.id).await.unwrap().to_string();
    let profiles = tx.profiles(e.a.id).await.unwrap();
    let profile = |name: &str| {
        profiles
            .iter()
            .find(|p| p.name == name)
            .unwrap()
            .id
            .to_string()
    };
    let foreign = tx.profiles(e.b.id).await.unwrap()[0].id.to_string();
    tx.rollback().await.unwrap();
    let v = call(
        &e,
        Method::PUT,
        "",
        json!({"groups":[
        {"groupId":other,"permissionProfileId":profile("DS Sender")},
        {"groupId":"999999","permissionProfileId":profile("DS Sender")},
        {"groupId":everyone,"permissionProfileId":foreign},
        {"groupId":everyone,"permissionProfileId":profile("DS Admin")},
        {"groupId":everyone,"permissionProfileId":profile("DS Sender")}
        ]}),
        200,
    )
    .await;
    assert_eq!(
        v["groups"][0]["errorDetails"],
        v["groups"][1]["errorDetails"]
    );
    assert_eq!(v["groups"][1]["groupId"], "999999");
    for i in 0..4 {
        assert!(v["groups"][i]["errorDetails"].is_object());
    }
    assert_eq!(v["groups"][4]["permissionProfileId"], profile("DS Sender"));
    for id in [other.as_str(), "999999"] {
        call(&e, Method::GET, id, Value::Null, 404).await;
    }
}

async fn membership_limits_and_audit() {
    let e = env().await;
    let id = team(&e).await;
    let mut rows = vec![json!({"userId":"unknown"}); 500];
    rows[499] = json!({"userId":e.sender_a.id.to_string()});
    let v = call(&e, Method::PUT, &id, json!({"users":rows}), 200).await;
    assert_eq!(v["users"][499]["userId"], e.sender_a.id.to_string());
    rows.push(json!({"userId":"unknown"}));
    call(&e, Method::DELETE, &id, json!({"users":rows}), 400).await;
    let mut tx = e.store.begin().await.unwrap();
    let changes = tx.account_changes(e.a.id).await.unwrap();
    assert_eq!(changes.len(), 2);
    let c = &changes
        .iter()
        .find(|(_, c)| c.action == "group.add_member")
        .unwrap()
        .1;
    assert_eq!(c.actor.as_ref().unwrap().0, e.admin_a.id);
    assert_eq!(c.details["old"]["groups"], json!([]));
    assert_eq!(
        c.details["new"]["groups"],
        json!([id.parse::<i64>().unwrap()])
    );
}

async fn filtered_pages() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let made = call(
        &e,
        Method::POST,
        "",
        json!({"groups":[
            {"groupName":"É%_1"},{"groupName":"É%_2"},{"groupName":"Éab"}
        ]}),
        201,
    )
    .await;
    let id = made["groups"][1]["groupId"].as_str().unwrap();
    let users =
        json!({"users":[{"userId":e.sender_a.id.to_string()},{"userId":e.admin_a.id.to_string()}]});
    call(&e, Method::PUT, id, users, 200).await;
    let get = async |op: &str, path: String| {
        let (s, _, v) = e
            .call(
                op,
                Method::GET,
                &account_path(e.a.id, &path),
                Some(&t),
                None,
            )
            .await;
        assert_eq!(s.as_u16(), 200, "{v}");
        v
    };
    use std::sync::atomic::Ordering;
    e.faults.directory_rows.store(0, Ordering::SeqCst);
    e.faults.directory_groups.store(0, Ordering::SeqCst);
    let v = get(
        "Groups_GetGroups",
        "/groups?search_text=%C3%A9%25_&group_type=customGroup&start_position=1&count=1".into(),
    )
    .await;
    assert_eq!(v["totalSetSize"], "2");
    assert_eq!(v["groups"][0]["groupId"], id);
    assert_eq!(v["groups"][0]["usersCount"], "2");
    assert_eq!(e.faults.directory_rows.load(Ordering::SeqCst), 0);
    assert_eq!(e.faults.directory_groups.load(Ordering::SeqCst), 1);
    let v = get(
        "Groups_GetGroupUsers",
        format!("/groups/{id}/users?count=1"),
    )
    .await;
    assert_eq!(v["totalSetSize"], "2");
    assert_eq!(e.faults.directory_rows.load(Ordering::SeqCst), 1);
    let v = get("Groups_GetGroups", "/groups?start_position=100".into()).await;
    assert_eq!(v["totalSetSize"], "5");
    assert_eq!(v["groups"], json!([]));
}

async fn invalid_group_text() {
    let e = env().await;
    let v = call(
        &e,
        Method::POST,
        "",
        json!({"groups":[{"groupName":"Bad\0Name"},{"groupName":"Good"}]}),
        201,
    )
    .await;
    assert!(v["groups"][0]["errorDetails"].is_object(), "{v}");
    assert_eq!(v["groups"][1]["groupName"], "Good");
}
