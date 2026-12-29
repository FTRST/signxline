mod common;
use axum::{
    body::{Body, to_bytes},
    http::{Method, Request},
};
use common::{Env, REST_HOST, account_path, env, on_both_databases, on_postgres};
use serde_json::{Value, json};
use signxline_core::UserId;
use tower::ServiceExt;
on_both_databases! {
    mixed_batches,
templates_are_personal,
    the_published_table,
    sign_is_refused,
    an_unknown_principal_looks_the_same,
    the_agent_needs_the_right_too,
    a_hundred_agents,
    an_admin_as_agent_sees_only_the_principals,
    a_move_that_voids_or_deletes,
    it_ends_before_the_commit,
    history_and_certificate_name_both,
    other_operations_refuse_the_header,
    agent_list_filters_before_paging,
    invitation_ids,
    unavailable_users,
    revoked_after_the_guard,
    no_chain_or_lost_right,
}
async fn grant(e: &Env, agent: UserId, p: &str) -> (u16, Value) {
    let t = e.token_a(&e.sender_a).await;
    let (s, _, v) = e
        .call(
            "UserAuthorization_CreateUserAuthorization",
            Method::POST,
            &account_path(e.a.id, &format!("/users/{}/authorization", e.sender_a.id)),
            Some(&t),
            Some(&json!({"agentUser":{"userId":agent},"permission":p})),
        )
        .await;
    (s.as_u16(), v)
}
async fn act(e: &Env, t: &str, ids: &[String], path: &str) -> (u16, Vec<u8>) {
    let mut req = Request::get(account_path(e.a.id, path))
        .header("Host", REST_HOST)
        .header("Authorization", format!("Bearer {t}"));
    for id in ids {
        req = req.header("X-DocuSign-Act-On-Behalf", id);
    }
    let res = e
        .app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    (
        res.status().as_u16(),
        to_bytes(res.into_body(), 1 << 20).await.unwrap().to_vec(),
    )
}
async fn sign_is_refused() {
    let e = env().await;
    let (_, v) = grant(&e, e.admin_a.id, "Sign").await;
    assert_eq!(v["errorCode"], "NOT_IMPLEMENTED_IN_THIS_RELEASE");
}
async fn the_published_table() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    let t = e.token_a(&e.sender_a).await;
    let path = format!("/users/{}/authorization", e.sender_a.id);
    for p in ["Manage", "Edit", "Send"] {
        let (s, v) = grant(&e, e.admin_a.id, p).await;
        assert_eq!(s, 201, "{v}");
        let id = v["authorizationId"].as_str().unwrap();
        let (s, _, list) = e
            .call(
                "UserAuthorizations_GetPrincipalUserAuthorizations",
                Method::GET,
                &account_path(e.a.id, &format!("{path}s?count=1&active_only=true")),
                Some(&t),
                None,
            )
            .await;
        assert_eq!(s, 200, "{list}");
        assert_eq!(list["authorizations"][0]["permission"], p);
        let (s, b) = act(&e, &token, &[e.sender_a.id.to_string()], "/folders").await;
        assert_eq!(s, 200, "{}", String::from_utf8_lossy(&b));
        let draft = e.create_envelope(&t, &json!({"status":"created"})).await;
        let (s, v) = write(
            &e,
            &token,
            Method::PUT,
            &format!("/envelopes/{draft}"),
            json!({"emailSubject":"Updated"}),
        )
        .await;
        assert_eq!(s, if p == "Send" { 200 } else { 403 }, "{p} {v}");
        let (s, v) = write(
            &e,
            &token,
            Method::POST,
            "/envelopes",
            json!({"status":"created"}),
        )
        .await;
        assert_eq!(s, if p == "Send" { 201 } else { 403 }, "{p} {v}");
        let (s, _, v) = e
            .call(
                "UserAuthorization_DeleteUserAuthorization",
                Method::DELETE,
                &account_path(e.a.id, &format!("{path}/{id}")),
                Some(&t),
                None,
            )
            .await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(
            act(&e, &token, &[e.sender_a.id.to_string()], "/folders")
                .await
                .0,
            403
        );
    }
}
async fn an_unknown_principal_looks_the_same() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let denied = act(&e, &t, &[e.sender_a.id.to_string()], "/folders").await;
    assert_eq!(denied.0, 403);
    let other = e.add_user("Outside", "outside@example.test").await;
    e.add_member(other.id, e.b.id, signxline_store::Builtin::Admin)
        .await;
    assert_eq!(grant(&e, e.admin_a.id, "Manage").await.0, 201);
    for ids in [
        vec![other.id.to_string()],
        vec![UserId::new().to_string()],
        vec!["bad".into()],
        vec![e.sender_a.id.to_string(); 2],
        vec![e.admin_a.id.to_string()],
    ] {
        assert_eq!(act(&e, &t, &ids, "/folders").await, denied);
    }
    for disabled in [true, false] {
        let mut tx = e.store.begin().await.unwrap();
        tx.change_rights(e.a.id).await.unwrap();
        let mut user = e.sender_a.clone();
        if disabled {
            user.status = signxline_store::UserStatus::Disabled;
        }
        tx.upsert_user(&user).await.unwrap();
        if !disabled {
            let mut m = tx.memberships_for_user(user.id).await.unwrap().remove(0);
            m.status = signxline_store::MemberStatus::Closed;
            tx.upsert_membership(&m).await.unwrap();
        }
        tx.commit().await.unwrap();
        assert_eq!(
            act(&e, &t, &[user.id.to_string()], "/folders").await,
            denied
        );
    }
}
async fn the_agent_needs_the_right_too() {
    let e = env().await;
    let u = e.add_user("Other", "other@example.test").await;
    e.add_member(u.id, e.a.id, signxline_store::Builtin::Sender)
        .await;
    assert_eq!(grant(&e, u.id, "Send").await.0, 201);
    assert_eq!(
        act(
            &e,
            &e.token_a(&u).await,
            &[e.sender_a.id.to_string()],
            "/folders"
        )
        .await
        .0,
        403
    );
}
async fn a_hundred_agents() {
    let e = env().await;
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.a.id).await.unwrap();
    for i in 0..100 {
        let mut u = e.admin_a.clone();
        u.id = UserId::new();
        u.email = format!("agent{i}@example.test");
        tx.upsert_user(&u).await.unwrap();
        let mut member = tx
            .memberships_for_user(e.admin_a.id)
            .await
            .unwrap()
            .remove(0);
        member.user_id = u.id;
        tx.upsert_membership(&member).await.unwrap();
        tx.save_authorization(
            &lock,
            &signxline_store::Authorization {
                task_source: None,
                task_type: None,
                id: UserId::new().to_string(),
                agent: u.id.to_string(),
                principal: e.sender_a.id.to_string(),
                permission: "manage".into(),
                start: None,
                end: None,
            },
            false,
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    assert_eq!(grant(&e, e.admin_a.id, "Manage").await.0, 400);
}
async fn write(e: &Env, t: &str, m: Method, path: &str, v: Value) -> (u16, Value) {
    let req = Request::builder()
        .method(m)
        .uri(account_path(e.a.id, path))
        .header("Host", REST_HOST)
        .header("Authorization", format!("Bearer {t}"))
        .header("X-DocuSign-Act-On-Behalf", e.sender_a.id.to_string())
        .header("Content-Type", "application/json")
        .body(Body::from(v.to_string()))
        .unwrap();
    let res = e.app.clone().oneshot(req).await.unwrap();
    (
        res.status().as_u16(),
        serde_json::from_slice(&to_bytes(res.into_body(), 1 << 20).await.unwrap()).unwrap(),
    )
}
async fn an_admin_as_agent_sees_only_the_principals() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let mut ids = vec![];
    for token in [&t, &e.token_a(&e.sender_a).await] {
        ids.push(e.create_envelope(token, &json!({"status":"created"})).await);
    }
    assert_eq!(grant(&e, e.admin_a.id, "Manage").await.0, 201);
    for (i, id) in ids.iter().enumerate() {
        let (s, _) = act(
            &e,
            &t,
            &[e.sender_a.id.to_string()],
            &format!("/envelopes/{id}"),
        )
        .await;
        assert_eq!(s, if i == 0 { 400 } else { 200 });
    }
    let (_, body) = act(&e, &t, &[e.sender_a.id.to_string()], "/folders/draft").await;
    let text = String::from_utf8(body).unwrap();
    assert!(
        text.contains(&ids[1].to_string()) && !text.contains(&ids[0].to_string()),
        "{text}"
    );
}
async fn a_move_that_voids_or_deletes() {
    let e = env().await;
    let owner = e.token_a(&e.sender_a).await;
    for (i, p) in ["Manage", "Edit", "Send"].into_iter().enumerate() {
        let u = e.add_user(p, &format!("agent{i}@example.test")).await;
        e.add_member(u.id, e.a.id, signxline_store::Builtin::Admin)
            .await;
        let t = e.token_a(&u).await;
        assert_eq!(grant(&e, u.id, p).await.0, 201);
        for status in ["created", "sent"] {
            let id=e.create_envelope(&owner,&json!({"status":status,"emailSubject":"Subject","documents":[common::inline_doc(1,&common::pdf(100))],"recipients":{"signers":[common::person(1,1)]}})).await;
            let (s, v) = write(
                &e,
                &t,
                Method::PUT,
                "/folders/recyclebin",
                json!({"envelopeIds":[id]}),
            )
            .await;
            assert_eq!(
                s,
                if i == 2 || i == 1 && status == "sent" {
                    200
                } else {
                    403
                },
                "{p} {status} {v}"
            );
        }
    }
}
async fn it_ends_before_the_commit() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let (_, g) = grant(&e, e.admin_a.id, "Send").await;
    let path = format!(
        "/users/{}/authorization/{}",
        e.sender_a.id,
        g["authorizationId"].as_str().unwrap()
    );
    let end = common::t0() + time::Duration::minutes(1);
    let (s, _, v) = e
        .call(
            "UserAuthorization_UpdateUserAuthorization",
            Method::PUT,
            &account_path(e.a.id, &path),
            Some(&t),
            Some(&json!({"endDate":signxline_api::model::date_time(end).unwrap()})),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let clock = e.clock.clone();
    e.faults.set_after_rollback(1, async move {
        clock.set(end);
    });
    let (s, v) = write(
        &e,
        &t,
        Method::POST,
        "/envelopes",
        json!({"status":"created"}),
    )
    .await;
    assert_eq!(s, 403, "{v}");
    assert_eq!(e.envelope_count().await, 0);
}
async fn history_and_certificate_name_both() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    assert_eq!(grant(&e, e.admin_a.id, "Send").await.0, 201);
    let (s, v) = write(
        &e,
        &t,
        Method::POST,
        "/envelopes",
        json!({"status":"created"}),
    )
    .await;
    assert_eq!(s, 201, "{v}");
    let id = v["envelopeId"].as_str().unwrap().parse().unwrap();
    assert_eq!(e.read_envelope(id).await.sender_user_id, e.sender_a.id);
    let mut tx = e.store.begin().await.unwrap();
    for u in [&e.admin_a, &e.sender_a] {
        let mut user = u.clone();
        user.name = "New".into();
        tx.upsert_user(&user).await.unwrap();
    }
    tx.commit().await.unwrap();
    let records = e.audit_records(id).await;
    let record = &records[0];
    let signxline_core::audit::Actor::User { id, name } = &record.actor else {
        panic!()
    };
    assert_eq!(*id, e.admin_a.id);
    assert_eq!(record.details["principal_id"], e.sender_a.id.to_string());
    let expected = format!("{} on behalf of {}", e.admin_a.name, e.sender_a.name);
    assert_eq!(name, &expected);
    assert!(
        signxline_certificate::delegated_event(record.at, &record.action, name).contains(&expected)
    );
}
async fn other_operations_refuse_the_header() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    assert_eq!(grant(&e, e.admin_a.id, "Send").await.0, 201);
    for path in [
        "/users",
        "/settings",
        "/groups",
        "/bulk_send_lists",
        "/permission_profiles",
    ] {
        assert_eq!(
            act(&e, &t, &[e.sender_a.id.to_string()], path).await.0,
            403,
            "{path}"
        );
    }
}
async fn invitation_ids() {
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
    let (status, _, v) = e
        .call(
            "UserAuthorization_CreateUserAuthorization",
            Method::POST,
            &account_path(e.a.id, &format!("/users/{id}/authorization")),
            Some(&t),
            Some(&json!({"agentUser":{"userId":e.sender_a.id},"permission":"Manage"})),
        )
        .await;
    assert_eq!(status, 201, "{v}");
    let agent = e.token_a(&e.sender_a).await;
    assert_eq!(
        act(&e, &agent, std::slice::from_ref(&id), "/folders")
            .await
            .0,
        200
    );
    assert_eq!(grant(&e, id.parse().unwrap(), "Manage").await.0, 201);
}
async fn agent_list_filters_before_paging() {
    let e = env().await;
    let agent = e.add_user("Agent", "agent@example.test").await;
    e.add_member(agent.id, e.a.id, signxline_store::Builtin::Sender)
        .await;
    let admin = e.token_a(&e.admin_a).await;
    let sender = e.token_a(&e.sender_a).await;
    let own = e.token_a(&agent).await;
    for user in [&e.sender_a, &e.admin_a] {
        let (s,_,v)=e.call("UserAuthorizations_PostUserAuthorizations",Method::POST,&account_path(e.a.id,&format!("/users/{}/authorizations",user.id)),Some(&admin),Some(&json!({"authorizations":[{"agentUser":{"userId":agent.id},"permission":"Edit","taskSource":"test","taskType":"shared"}]}))).await;
        assert_eq!(s, 201, "{v}");
    }
    for (token, total) in [(&admin, "2"), (&sender, "1"), (&own, "0")] {
        let (s,_,v)=e.call("UserAgentAuthorizations_GetAgentUserAuthorizations",Method::GET,&account_path(e.a.id,&format!("/users/{}/authorizations/agent?permissions=Edit&count=1&task_type=shared&task_source=test",agent.id)),Some(token),None).await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["totalSetSize"], total, "{v}");
        if token == &sender {
            assert_eq!(
                v["authorizations"][0]["principalUser"]["userId"],
                e.sender_a.id.to_string()
            );
        }
    }
}
async fn revoked_after_the_guard() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    assert_eq!(grant(&e, e.admin_a.id, "Send").await.0, 201);
    let store = e.store.clone();
    let account = e.a.id;
    let user = e.sender_a.id.to_string();
    e.faults.set_after_rollback(1, async move {
        let mut tx = store.begin().await.unwrap();
        let lock = tx.change_rights(account).await.unwrap();
        let row = tx
            .authorizations(
                account,
                &signxline_store::AuthorizationQuery {
                    user,
                    count: 1,
                    ..Default::default()
                },
            )
            .await
            .unwrap()
            .1
            .pop()
            .unwrap();
        tx.save_authorization(&lock, &row, true).await.unwrap();
        tx.commit().await.unwrap();
    });
    let (s, v) = write(
        &e,
        &token,
        Method::POST,
        "/envelopes",
        json!({"status":"created"}),
    )
    .await;
    assert_eq!(s, 403, "{v}");
    assert_eq!(e.envelope_count().await, 0);
}

async fn no_chain_or_lost_right() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let third = e.add_user("Third", "third@example.test").await;
    e.add_member(third.id, e.a.id, signxline_store::Builtin::Sender)
        .await;
    assert_eq!(grant(&e, e.admin_a.id, "Send").await.0, 201);
    let (s, _, v) = e
        .call(
            "UserAuthorization_CreateUserAuthorization",
            Method::POST,
            &account_path(e.a.id, &format!("/users/{}/authorization", third.id)),
            Some(&t),
            Some(&json!({"agentUser":{"userId":e.sender_a.id},"permission":"Manage"})),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(
        act(&e, &t, &[third.id.to_string()], "/folders").await.0,
        403
    );
    e.add_member(e.sender_a.id, e.a.id, signxline_store::Builtin::Viewer)
        .await;
    assert_eq!(
        write(
            &e,
            &t,
            Method::POST,
            "/envelopes",
            json!({"status":"created"})
        )
        .await
        .0,
        403
    );
    let mut tx = e.store.begin().await.unwrap();
    let changes = tx.account_changes(e.a.id).await.unwrap();
    assert_eq!(
        changes[0].1.details["new"]["agentId"],
        e.admin_a.id.to_string()
    );
    assert_eq!(changes[0].1.details["old"], Value::Null);
}

async fn mixed_batches() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let path = account_path(e.a.id, &format!("/users/{}/authorizations", e.sender_a.id));
    let entry = json!({"agentUser":{"userId":e.admin_a.id},"permission":"Edit",
        "endDate":"2100-01-01T00:00:00.0009999Z"});
    let mut bad = entry.clone();
    bad["taskSource"] = json!("bad\0source");
    let (s, _, v) = e
        .call(
            "UserAuthorizations_PostUserAuthorizations",
            Method::POST,
            &path,
            Some(&t),
            Some(&json!({"authorizations":[bad,entry,{"permission":"Sign"},entry]})),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let rows = &v["results"];
    for i in [0, 2, 3] {
        assert_eq!(rows[i]["success"], "false", "{v}");
        assert!(rows[i]["errorMessage"].is_string());
    }
    assert!(
        rows[2]["errorMessage"]
            .as_str()
            .unwrap()
            .contains("NOT_IMPLEMENTED_IN_THIS_RELEASE")
    );
    assert_eq!(rows[1]["success"], "true");
    assert_eq!(rows[1]["errorMessage"], "");
    assert_eq!(rows[1]["authorization"]["endDate"], "2100-01-01T00:00:00Z");
    let id = &rows[1]["authorization"]["authorizationId"];
    let (s, _, v) = e
        .call(
            "UserAuthorizations_DeleteUserAuthorizations",
            Method::DELETE,
            &path,
            Some(&t),
            Some(&json!({"authorizations":["unknown",id,id]})),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    for (i, ok) in ["false", "true", "false"].iter().enumerate() {
        assert_eq!(v["results"][i]["success"], *ok, "{v}");
    }
}

async fn unavailable_users() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let foreign = e.add_user("Other", "other-account@example.org").await;
    e.add_member(foreign.id, e.b.id, signxline_store::Builtin::Sender)
        .await;
    let closed = e.add_user("Former", "former@example.org").await;
    e.add_member(closed.id, e.a.id, signxline_store::Builtin::Sender)
        .await;
    let path = account_path(e.a.id, "/users");
    let (s, _, v) = e
        .call(
            "Users_DeleteUsers",
            Method::DELETE,
            &path,
            Some(&t),
            Some(&json!({"users":[{"userId":closed.id}]})),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let (s, _, v) = e
        .call(
            "Users_PostUsers",
            Method::POST,
            &path,
            Some(&t),
            Some(&json!({"newUsers":[{"userName":"Guest","email":"guest@example.org"}]})),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let invited = serde_json::from_value(v["newUsers"][0]["userId"].clone()).unwrap();
    for id in [UserId::new(), foreign.id, closed.id, invited] {
        let (s, v) = grant(&e, id, "Manage").await;
        assert_eq!(s, 400, "{v}");
        assert_eq!(v["errorCode"], "USER_NOT_FOUND");
        for (op, suffix) in [
            (
                "UserAgentAuthorizations_GetAgentUserAuthorizations",
                "/agent",
            ),
            ("UserAuthorizations_GetPrincipalUserAuthorizations", ""),
        ] {
            let (s, _, answer) = e
                .call(
                    op,
                    Method::GET,
                    &format!("{path}/{id}/authorizations{suffix}"),
                    Some(&t),
                    None,
                )
                .await;
            assert_eq!(s, 400, "{answer}");
            assert_eq!(answer["errorCode"], "USER_NOT_FOUND");
        }
    }
}
async fn templates_are_personal() {
    let e = env().await;
    let owner = e.token_a(&e.sender_a).await;
    let agent = e.token_a(&e.admin_a).await;
    let (_, _, v) = e
        .call(
            "Templates_PostTemplates",
            Method::POST,
            &account_path(e.a.id, "/templates"),
            Some(&owner),
            Some(&json!({"name":"Private"})),
        )
        .await;
    let id = v["templateId"].as_str().unwrap();
    assert_eq!(grant(&e, e.admin_a.id, "Send").await.0, 201);
    let (s, v) = write(
        &e,
        &agent,
        Method::POST,
        "/envelopes",
        json!({"status":"created"}),
    )
    .await;
    assert_eq!(s, 201, "{v}");
    let draft = v["envelopeId"].as_str().unwrap();
    let (_, items) = act(&e, &agent, &[e.sender_a.id.to_string()], "/folders/draft").await;
    let items = String::from_utf8(items).unwrap();
    assert!(items.contains(draft) && !items.contains(id));
    for body in [
        json!({"templateId":id}),
        json!({"templateId":signxline_core::EnvelopeId::new()}),
        json!({"compositeTemplates":[{"serverTemplates":[{"sequence":"1","templateId":id}]}]}),
    ] {
        let (s, v) = write(&e, &agent, Method::POST, "/envelopes", body).await;
        assert_eq!(s, 403, "{v}");
        assert_eq!(v["errorCode"], "USER_LACKS_PERMISSIONS");
    }
    // A template looks like an ID that nothing has.
    let unknown = signxline_core::EnvelopeId::new().to_string();
    let mut answers = Vec::new();
    for item in [id, &unknown, draft] {
        answers.push(
            write(
                &e,
                &agent,
                Method::PUT,
                "/folders/recyclebin",
                json!({"envelopeIds":[item]}),
            )
            .await,
        );
    }
    assert_eq!(answers[0].0, 400);
    assert_eq!(answers[0].1["errorCode"], "ENVELOPE_DOES_NOT_EXIST");
    assert_eq!(answers[0], answers[1]);
    assert_eq!(answers[2].0, 200);

    // The history names the template and its empty roles to the owner only.
    let (s, _, v) = e
        .call(
            "Templates_PostTemplates",
            Method::POST,
            &account_path(e.a.id, "/templates"),
            Some(&owner),
            Some(&json!({"name":"Private too","recipients":{"signers":[
                {"recipientId":"1","roleName":"SecretRole"}]}})),
        )
        .await;
    assert_eq!(s.as_u16(), 201, "{v}");
    let id = v["templateId"].as_str().unwrap();
    let (s, _, v) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &account_path(e.a.id, "/envelopes"),
            Some(&owner),
            Some(&json!({"templateId":id})),
        )
        .await;
    assert_eq!(s.as_u16(), 201, "{v}");
    let path = format!(
        "/envelopes/{}/audit_events",
        v["envelopeId"].as_str().unwrap()
    );
    let (s, _, seen) = e
        .call(
            "AuditEvents_GetAuditEvents",
            Method::GET,
            &account_path(e.a.id, &path),
            Some(&owner),
            None,
        )
        .await;
    assert_eq!(s.as_u16(), 200);
    let seen = seen.to_string();
    assert!(seen.contains(id) && seen.contains("SecretRole"), "{seen}");
    let (s, seen) = act(&e, &agent, &[e.sender_a.id.to_string()], &path).await;
    let seen = String::from_utf8(seen).unwrap();
    assert_eq!(s, 200, "{seen}");
    assert!(seen.contains("Envelope created"));
    assert!(!seen.contains(id) && !seen.contains("SecretRole"), "{seen}");
}
