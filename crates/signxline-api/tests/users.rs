mod common;
use axum::http::Method;
use common::{Env, account_path, env, on_both_databases, on_postgres};
use serde_json::{Value, json};
use signxline_core::rights::Builtin;

on_both_databases! {
    empty_page, ordered_renames, list_filters_and_pages,
    only_requested_rows,
    names_and_duplicates,
    bounded_legacy_answers,
    audit_both_directions,
    echoed_groups_on_demotion,

    profile_and_group_changes,
    invitation_identity,
    the_old_id_still_works,
    a_member_sees_little_of_others,
    closing_ends_access,
    and_opening_again_revives_no_visit,
    other_accounts_stay_open,
    the_name_of_someone_elsewhere,
    each_entry_alone,
    two_admins_close_each_other,
    ids_of_another_account,
}

async fn request(e: &Env, token: &str, m: Method, suffix: &str, body: Value, status: u16) -> Value {
    let one = suffix.starts_with('/');
    let op = match (&m, one) {
        (&Method::GET, true) => "User_GetUser",
        (&Method::GET, false) => "Users_GetUsers",
        (&Method::PUT, true) => "User_PutUser",
        (&Method::PUT, false) => "Users_PutUsers",
        _ => "Users_DeleteUsers",
    };
    let (s, _, v) = e
        .call(
            op,
            m,
            &account_path(e.a.id, &format!("/users{suffix}")),
            Some(token),
            (!body.is_null()).then_some(&body),
        )
        .await;
    assert_eq!(s.as_u16(), status, "{v}");
    v
}

async fn list_filters_and_pages() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let v = request(
        &e,
        &t,
        Method::GET,
        "?count=1&start_position=1&status=Active",
        Value::Null,
        200,
    )
    .await;
    assert_eq!(v["totalSetSize"], "2");
    assert_eq!(v["users"].as_array().unwrap().len(), 1);
    let first = request(
        &e,
        &t,
        Method::GET,
        v["previousUri"].as_str().unwrap(),
        Value::Null,
        200,
    )
    .await;
    assert_ne!(first["users"][0]["userId"], v["users"][0]["userId"]);
    assert!(first["nextUri"].as_str().unwrap().contains("status=Active"));
    let filtered = request(
        &e,
        &t,
        Method::GET,
        "?user_name_substring=SEND&email_substring=example",
        Value::Null,
        200,
    )
    .await;
    assert_eq!(filtered["totalSetSize"], "1");
    let v = request(
        &e,
        &t,
        Method::GET,
        &format!("?email={}", e.sender_a.email),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(v["totalSetSize"], "1");
    assert_eq!(v["users"][0]["userId"], e.sender_a.id.to_string());
}

async fn a_member_sees_little_of_others() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let v = request(&e, &t, Method::GET, "", Value::Null, 200).await;
    for u in v["users"].as_array().unwrap() {
        assert_eq!(u.as_object().unwrap().len(), 4);
    }
    request(
        &e,
        &t,
        Method::GET,
        &format!("/{}", e.admin_a.id),
        Value::Null,
        403,
    )
    .await;
    let path = format!("/{}", e.sender_a.id);
    request(&e, &t, Method::PUT, &path, json!({"userName":"Self"}), 200).await;
    request(
        &e,
        &t,
        Method::PUT,
        &path,
        json!({"permissionProfileId":"1"}),
        403,
    )
    .await;
}

async fn close(e: &Env) {
    let t = e.token_a(&e.admin_a).await;
    let v = request(
        e,
        &t,
        Method::DELETE,
        "",
        json!({"users":[{"userId":e.sender_a.id.to_string()}]}),
        200,
    )
    .await;
    assert_eq!(v["users"][0]["userStatus"], "Closed");
}

async fn closing_ends_access() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    close(&e).await;
    let (s, _, _) = e
        .call(
            "Users_GetUsers",
            Method::GET,
            &account_path(e.a.id, "/users"),
            Some(&t),
            None,
        )
        .await;
    assert!(s.is_client_error());
    let a = e.token_a(&e.admin_a).await;
    request(
        &e,
        &a,
        Method::PUT,
        &format!("/{}", e.sender_a.id),
        json!({"userStatus":"Active"}),
        200,
    )
    .await;
    request(&e, &t, Method::GET, "", Value::Null, 200).await;
}

async fn other_accounts_stay_open() {
    let e = env().await;
    e.add_member(e.sender_a.id, e.b.id, Builtin::Sender).await;
    let t = e.token_a(&e.sender_a).await;
    close(&e).await;
    let (s, _, _) = e
        .call(
            "Users_GetUsers",
            Method::GET,
            &account_path(e.b.id, "/users"),
            Some(&t),
            None,
        )
        .await;
    assert_eq!(s, 200);
}

async fn the_name_of_someone_elsewhere() {
    let e = env().await;
    e.add_member(e.sender_a.id, e.b.id, Builtin::Sender).await;
    let t = e.token_a(&e.admin_a).await;
    let v=request(
 &e,&t,Method::PUT,"",json!({"users":[{"userId":e.sender_a.id.to_string(),"userName":"Other"},{"userId":e.admin_a.id.to_string(),"userName":"Me"}]}),200).await;
    assert!(v["users"][0]["errorDetails"].is_object());
    assert_eq!(v["users"][1]["userName"], "Me");
}

async fn each_entry_alone() {
    let e = env().await;
    e.add_member(e.sender_a.id, e.a.id, Builtin::Admin).await;
    let t = e.token_a(&e.admin_a).await;
    let v = request(
        &e,
        &t,
        Method::DELETE,
        "",
        json!({"users":[{"userId":e.sender_a.id.to_string()},{"userId":e.admin_a.id.to_string()}]}),
        200,
    )
    .await;
    assert_eq!(v["users"][0]["userStatus"], "Closed");
    assert!(v["users"][1]["errorDetails"].is_object());
}

async fn two_admins_close_each_other() {
    let e = env().await;
    e.add_member(e.sender_a.id, e.a.id, Builtin::Admin).await;
    let a = e.token_a(&e.admin_a).await;
    let b = e.token_a(&e.sender_a).await;
    let path = account_path(e.a.id, "/users");
    let first = json!({"users":[{"userId":e.sender_a.id.to_string()}]});
    let second = json!({"users":[{"userId":e.admin_a.id.to_string()}]});
    let mut tx = e.store.begin().await.unwrap();
    tx.change_rights(e.a.id).await.unwrap();
    let (x, y, released) = tokio::join!(biased;
        e.call("Users_DeleteUsers", Method::DELETE, &path, Some(&a), Some(&first)),
        e.call("Users_DeleteUsers", Method::DELETE, &path, Some(&b), Some(&second)),
        tx.commit()
    );
    released.unwrap();
    let rows = e
        .store
        .begin()
        .await
        .unwrap()
        .profiles(e.a.id)
        .await
        .unwrap();
    assert_eq!(
        rows.iter()
            .filter(|p| p.settings.allow_account_management)
            .map(|p| p.active)
            .sum::<i64>(),
        1
    );
    assert_ne!(x.0.is_success(), y.0.is_success());
}

async fn ids_of_another_account() {
    let e = env().await;
    let u = e.add_user("Other", "other@example.org").await;
    e.add_member(u.id, e.b.id, Builtin::Admin).await;
    let t = e.token_a(&e.admin_a).await;
    let v=request(
 &e,&t,Method::DELETE,"",json!({"users":[{"userId":u.id.to_string()},{"userId":signxline_core::UserId::new().to_string()}]}),200).await;
    assert_eq!(v["users"][0]["errorDetails"]["errorCode"], "USER_NOT_FOUND");
    assert_eq!(v["users"][0]["errorDetails"], v["users"][1]["errorDetails"]);
}

async fn and_opening_again_revives_no_visit() {
    use signxline_store::{ConsoleGrant, ConsoleVisit, LoginSession};
    let e = env().await;
    let user_id = e.sender_a.id;
    let client = e.integration_key().await;
    let id = uuid::Uuid::new_v4();
    let now = common::t0();
    let expires_at = now + time::Duration::hours(1);
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_console_visit(&ConsoleVisit {
        id,
        secret_hash: [5; 32],
        issuer: user_id,
        client,
        account: e.a.id,
        kind: "console".into(),
        target: None,
        settings: "{}".into(),
        return_url: None,
        start_step: "home".into(),
        current_step: "home".into(),
        started_at: now,
        last_active_at: now,
    })
    .await
    .unwrap();
    let session_hash = [3; 32];
    tx.insert_login_session(&LoginSession {
        session_hash,
        user_id,
        created_at: now,
        expires_at,
        totp_passed: true,
        totp_failures: 0,
    })
    .await
    .unwrap();
    tx.insert_console_grant(
        [4; 32],
        &ConsoleGrant {
            scope: "example".into(),
            session_hash,
            user_id,
            account_id: Some(e.a.id),
            expires_at,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    authorizations(&e, true).await;
    close(&e).await;
    for reopened in [false, true] {
        if reopened {
            let t = e.token_a(&e.admin_a).await;
            request(
                &e,
                &t,
                Method::PUT,
                &format!("/{user_id}"),
                json!({"userStatus":"Active"}),
                200,
            )
            .await;
        }
        let mut tx = e.store.begin().await.unwrap();
        assert!(tx.hold_console_visit(id).await.unwrap().is_none());
        assert!(
            tx.console_grant([4; 32], now, false)
                .await
                .unwrap()
                .is_none()
        );
        tx.rollback().await.unwrap();
        authorizations(&e, false).await;
    }
}

async fn authorizations(e: &Env, insert: bool) {
    macro_rules! check {
        ($pool:expr) => {{
            let pool = $pool;
            if insert {
                sqlx::query(
                    "INSERT INTO user_authorization(id,account_id,principal_id,agent_id,permission,start_at,end_at)
                     VALUES('from',$1,$2,$3,'send',$4,$5),('to',$1,$3,$2,'edit',NULL,NULL)",
                )
                .bind(e.a.id.to_string())
                .bind(e.sender_a.id.to_string())
                .bind(e.admin_a.id.to_string())
                .bind(common::t0()).bind(common::t0()+time::Duration::days(1))
                .execute(&pool)
                .await
                .unwrap();
            }
            let count: i64 =
                sqlx::query_scalar("SELECT count(*) FROM user_authorization WHERE account_id=$1")
                    .bind(e.a.id.to_string())
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(count, if insert { 2 } else { 0 });
            pool.close().await;
        }};
    }
    if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
        check!(sqlx::PgPool::connect(&url).await.unwrap());
    } else {
        let url = format!(
            "sqlite://{}",
            e.blob_dir.parent().unwrap().join("db.sqlite").display()
        );
        check!(sqlx::SqlitePool::connect(&url).await.unwrap());
    }
}

async fn profile_and_group_changes() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let mut tx = e.store.begin().await.unwrap();
    let profiles = tx.profiles(e.a.id).await.unwrap();
    let profile = |name: &str| {
        profiles
            .iter()
            .find(|p| p.name == name)
            .unwrap()
            .id
            .to_string()
    };
    tx.rollback().await.unwrap();
    let (_, _, v) = e
        .call(
            "Groups_PostGroups",
            Method::POST,
            &account_path(e.a.id, "/groups"),
            Some(&t),
            Some(&json!({"groups":[{"groupName":"Team"}]})),
        )
        .await;
    let id = v["groups"][0]["groupId"].as_str().unwrap();
    let sender = e.sender_a.id.to_string();
    let admin = e.admin_a.id.to_string();
    let v = request(
        &e,
        &t,
        Method::PUT,
        "",
        json!({"users":[
        {"userId":admin,"permissionProfileId":profile("DS Viewer")},
        {"userId":sender,"groupList":[{"groupId":id}],"permissionProfileId":profile("DS Admin")}
        ]}),
        200,
    )
    .await;
    assert!(v["users"][0]["errorDetails"].is_object());
    assert_eq!(v["users"][1]["isAdmin"], "true");
    // An admin reads, changes one thing and sends all of it back.
    let path = format!("/{sender}");
    let mut whole = request(&e, &t, Method::GET, &path, Value::Null, 200).await;
    whole["userName"] = json!("Renamed");
    let back = request(&e, &t, Method::PUT, &path, whole.clone(), 200).await;
    assert_eq!(back, whole);
    whole["email"] = json!("other@example.test");
    request(&e, &t, Method::PUT, &path, whole, 400).await;
    for (filter, user) in [("group_id", &sender), ("not_group_id", &admin)] {
        let v = request(
            &e,
            &t,
            Method::GET,
            &format!("?{filter}={id}"),
            Value::Null,
            200,
        )
        .await;
        assert_eq!(v["totalSetSize"], "1");
        assert_eq!(v["users"][0]["userId"], *user);
    }
    request(
        &e,
        &t,
        Method::DELETE,
        "?delete=Groups,PermissionSet",
        json!({"users":[{"userId":sender}]}),
        200,
    )
    .await;
    let user = request(&e, &t, Method::GET, &format!("/{sender}"), Value::Null, 200).await;
    assert_eq!(user["groupList"], json!([]));
    assert_eq!(user["permissionProfileName"], "DS Viewer");
    assert_eq!(user["userStatus"], "Closed");
}

async fn invitation_identity() {
    let e = env().await;
    let other = e.add_user("Private", "guest@example.org").await;
    e.add_member(other.id, e.b.id, Builtin::Sender).await;
    let id = signxline_core::UserId::new().to_string();
    let sql = "INSERT INTO invitation(id,account_id,name,email,profile_id,added_at)
 SELECT $1,account_id,'Guest','guest@example.org',id,$2 FROM permission_profile
 WHERE account_id=$3 AND builtin='sender'";
    if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::query(sql)
            .bind(&id)
            .bind(common::t0())
            .bind(e.a.id.to_string())
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    } else {
        let url = format!(
            "sqlite://{}",
            e.blob_dir.parent().unwrap().join("db.sqlite").display()
        );
        let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
        sqlx::query(sql)
            .bind(&id)
            .bind(common::t0())
            .bind(e.a.id.to_string())
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }
    let t = e.token_a(&e.admin_a).await;
    let v = request(
        &e,
        &t,
        Method::GET,
        "?status=ActivationSent",
        Value::Null,
        200,
    )
    .await;
    assert_eq!(
        v["users"],
        json!([{"userId":id,"email":"guest@example.org","userName":"Guest","userStatus":"ActivationSent"}])
    );
    let path = format!("/{id}");
    let v = request(
        &e,
        &t,
        Method::PUT,
        &path,
        json!({"userName":"Updated"}),
        200,
    )
    .await;
    assert_eq!(v["userName"], "Updated");
    request(
        &e,
        &t,
        Method::DELETE,
        "",
        json!({"users":[{"userId":id}]}),
        200,
    )
    .await;
    let v = request(&e, &t, Method::GET, &path, Value::Null, 200).await;
    assert_eq!(v["userStatus"], "Closed");
    assert_eq!(v["userId"], id);
    assert_eq!(v["userName"], "Updated");
    e.clock.advance(time::Duration::minutes(1));
    let mut tx = e.store.begin().await.unwrap();
    let viewer = tx
        .profiles(e.a.id)
        .await
        .unwrap()
        .into_iter()
        .find(|p| p.name == "DS Viewer")
        .unwrap()
        .id;
    tx.rollback().await.unwrap();
    request(
        &e,
        &t,
        Method::PUT,
        &path,
        json!({"permissionProfileId":viewer.to_string()}),
        200,
    )
    .await;
    let sql = "SELECT closed_at FROM invitation WHERE id=$1";
    let closed: time::OffsetDateTime = if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
        sqlx::query_scalar(sql)
            .bind(&id)
            .fetch_one(&sqlx::PgPool::connect(&url).await.unwrap())
            .await
            .unwrap()
    } else {
        let url = format!(
            "sqlite://{}",
            e.blob_dir.parent().unwrap().join("db.sqlite").display()
        );
        sqlx::query_scalar(sql)
            .bind(&id)
            .fetch_one(&sqlx::SqlitePool::connect(&url).await.unwrap())
            .await
            .unwrap()
    };
    assert_eq!(closed, common::t0());
}
async fn the_old_id_still_works() {
    let e = env().await;
    let id = signxline_core::UserId::new().to_string();
    let sql = "INSERT INTO invitation(id,account_id,user_id,name,email,profile_id,added_at)
 SELECT $1,account_id,$4,'Guest','guest@example.org',id,$2 FROM permission_profile
 WHERE account_id=$3 AND builtin='sender'";
    if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::query(sql)
            .bind(&id)
            .bind(common::t0())
            .bind(e.a.id.to_string())
            .bind(e.admin_a.id.to_string())
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    } else {
        let url = format!(
            "sqlite://{}",
            e.blob_dir.parent().unwrap().join("db.sqlite").display()
        );
        let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
        sqlx::query(sql)
            .bind(&id)
            .bind(common::t0())
            .bind(e.a.id.to_string())
            .bind(e.admin_a.id.to_string())
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }

    let t = e.token_a(&e.admin_a).await;
    let v = request(&e, &t, Method::GET, &format!("/{id}"), Value::Null, 200).await;
    assert_eq!(v["userId"], e.admin_a.id.to_string());
    let v = request(
        &e,
        &t,
        Method::PUT,
        "",
        json!({"users":[{"userId":id}]}),
        200,
    )
    .await;
    assert_eq!(v["users"][0]["userId"], e.admin_a.id.to_string());
    let v = request(
        &e,
        &t,
        Method::PUT,
        "",
        json!({"users":[
            {"userId":id},{"userId":e.admin_a.id.to_string(),"userName":"Duplicate"}
        ]}),
        200,
    )
    .await;
    assert!(v["users"][1]["errorDetails"].is_object());
}
async fn only_requested_rows() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let path = format!("/{}", e.sender_a.id);
    use std::sync::atomic::Ordering::SeqCst;
    let single = json!({"users":[{"userId":e.sender_a.id.to_string()}]});
    let both =
        json!({"users":[{"userId":e.sender_a.id.to_string()},{"userId":e.admin_a.id.to_string()}]});
    for (m, url, body, n) in [
        (Method::GET, path.as_str(), Value::Null, 1),
        (Method::GET, "?count=1", Value::Null, 1),
        (Method::GET, "?count=2", Value::Null, 2),
        (Method::PUT, "", single, 1),
        (Method::PUT, "", both, 2),
    ] {
        request(&e, &t, m, url, body, 200).await;
        assert_eq!(e.faults.directory_rows.swap(0, SeqCst), n);
        assert_eq!(e.faults.directory_groups.swap(0, SeqCst), 2);
        assert_eq!(e.faults.directory_profiles.swap(0, SeqCst), n);
        assert_eq!(e.faults.directory_reads.swap(0, SeqCst), 3);
    }
}
async fn names_and_duplicates() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let id = e.sender_a.id.to_string();
    let name = format!("É%_İΟΣ {}", "x".repeat(93));
    let body = json!({"users":[
        {"userId":e.admin_a.id.to_string(),"userName":format!("{name}x")},
        {"userId":id,"userName":name},
        {"userId":id,"userName":"duplicate"}
    ]});
    let v = request(&e, &t, Method::PUT, "", body, 200).await;
    assert!(
        v["users"][0]["errorDetails"]["message"]
            .as_str()
            .unwrap()
            .contains("100")
    );
    assert_eq!(v["users"][1]["userName"], name);
    for i in [0, 2] {
        assert_eq!(
            v["users"][i]["errorDetails"]["errorCode"],
            "INVALID_REQUEST_PARAMETER"
        );
    }
    for (needle, n) in [
        ("%C3%A9%25_", "1"),
        ("i%CC%87%CE%BF%CF%82", "1"),
        ("%25z", "0"),
        ("_%25", "0"),
    ] {
        let v = request(
            &e,
            &t,
            Method::GET,
            &format!("?user_name_substring={needle}"),
            Value::Null,
            200,
        )
        .await;
        assert_eq!(v["totalSetSize"], n);
    }
}
async fn audit_both_directions() {
    let e = env().await;
    authorizations(&e, true).await;
    close(&e).await;
    let mut tx = e.store.begin().await.unwrap();
    let changes = tx.account_changes(e.a.id).await.unwrap();
    let removed: Vec<_> = changes
        .iter()
        .filter(|(_, c)| c.action == "authorization.delete")
        .collect();
    assert_eq!(removed.len(), 2);
    for (i, id, p, a, right) in [
        (0, "from", e.sender_a.id, e.admin_a.id, "send"),
        (1, "to", e.admin_a.id, e.sender_a.id, "edit"),
    ] {
        let d = &removed[i].1.details;
        assert_eq!(d["authorizationId"], id);
        assert_eq!(d["old"]["principalId"], p.to_string());
        assert_eq!(d["old"]["agentId"], a.to_string());
        assert_eq!(d["old"]["permission"], right);
        for k in ["startAt", "endAt"] {
            assert_eq!(d["old"][k].is_string(), i == 0);
        }
        assert_eq!(d.get("new"), Some(&Value::Null));
    }
}
async fn echoed_groups_on_demotion() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let path = format!("/{}", e.sender_a.id);
    let sender = request(&e, &t, Method::GET, &path, Value::Null, 200).await;
    e.add_member(e.sender_a.id, e.a.id, Builtin::Admin).await;
    let mut record = request(&e, &t, Method::GET, &path, Value::Null, 200).await;
    record["permissionProfileId"] = sender["permissionProfileId"].clone();
    let back = request(&e, &t, Method::PUT, &path, record, 200).await;
    assert_eq!(back["isAdmin"], "false");
    assert_eq!(back["groupList"], sender["groupList"]);
}

async fn bounded_legacy_answers() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let mut rows = vec![];
    // These names predate the limit. JSON escapes each control character.
    let name = "\u{1}".repeat(20_000);
    for i in 0..9 {
        let u = e.add_user(&name, &format!("legacy{i}@example.org")).await;
        e.add_member(u.id, e.a.id, Builtin::Sender).await;
        rows.push(json!({"userId":u.id.to_string()}));
    }
    let last = rows[8]["userId"].as_str().unwrap().to_owned();
    let mut tx = e.store.begin().await.unwrap();
    let viewer = tx
        .profiles(e.a.id)
        .await
        .unwrap()
        .into_iter()
        .find(|p| p.name == "DS Viewer")
        .unwrap()
        .id;
    tx.rollback().await.unwrap();
    rows[8]["permissionProfileId"] = json!(viewer.to_string());
    rows.push(json!({"userId":e.sender_a.id.to_string(),"userName":"Small"}));
    let v = request(&e, &t, Method::PUT, "", json!({"users":rows}), 200).await;
    assert_eq!(v["users"][0]["userName"], name);
    assert_eq!(
        v["users"][8]["errorDetails"]["errorCode"],
        "REQUEST_TOO_LARGE"
    );
    assert_eq!(v["users"][9]["userName"], "Small");
    assert!(serde_json::to_vec(&v).unwrap().len() <= 1024 * 1024);
    let v = request(&e, &t, Method::GET, &format!("/{last}"), Value::Null, 200).await;
    assert_eq!(v["permissionProfileName"], "DS Sender");
    let v = request(
        &e,
        &t,
        Method::GET,
        "?email_substring=legacy",
        Value::Null,
        200,
    )
    .await;
    assert_eq!(v["totalSetSize"], "9");
    assert_eq!(v["resultSetSize"], "8");
    let next = request(
        &e,
        &t,
        Method::GET,
        v["nextUri"].as_str().unwrap(),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(next["resultSetSize"], "1");
}

async fn empty_page() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let v = request(&e, &t, Method::GET, "?start_position=500", Value::Null, 200).await;
    assert_eq!(v["startPosition"], "500");
    assert_eq!(v["endPosition"], "500");
}
async fn ordered_renames() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let mut ids = [e.sender_a.id, e.admin_a.id];
    ids.sort();
    let body = json!({"users":ids.iter().rev().map(|id|json!({"userId":id,"userName":"Edited"})).collect::<Vec<_>>()});
    let mut tx = e.store.begin().await.unwrap();
    tx.change_rights(e.b.id).await.unwrap();
    tx.lock_seed_user(e.sender_a.id).await.unwrap();
    tx.upsert_membership(&signxline_store::Membership {
        user_id: e.sender_a.id,
        account_id: e.b.id,
        is_default: false,
        profile: Builtin::Sender.into(),
        status: signxline_store::MemberStatus::Active,
        added_at: None,
        closed_at: None,
    })
    .await
    .unwrap();
    let (v, done) = tokio::join!(biased;request(&e,&t,Method::PUT,"",body,200),tx.commit());
    done.unwrap();
    assert_eq!(
        *e.faults.user_locks.lock().unwrap(),
        ids.map(|id| id.to_string())
    );
    let index = usize::from(ids[0] == e.sender_a.id);
    assert!(v["users"][index]["errorDetails"].is_object(), "{v}");
}
