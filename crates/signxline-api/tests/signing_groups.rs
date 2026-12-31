mod common;
use axum::http::Method;
use common::{Env, account_path, env, on_both_databases, on_postgres};
use serde_json::{Value, json};
use signxline_core::rights::Builtin;
use signxline_store::SigningGroupId;
use sqlx::Connection;

on_both_databases! {
 disabled_uses, disabled_planned, disabled_group, an_empty_group_id_is_none,
    create_read_change_delete, each_entry_alone, limits_by_count, an_address_once,
    a_new_address_is_a_new_member, admins_write_all_read, other_types_are_empty,
    name_defaults_to_the_groups, group_conflicts,
    html_for_a_group, duplicate_and_hosted_groups, copies_and_certified,
    no_switch_after_the_end, fixed_group_in_template,
    add_a_group, bulk_groups_and_people, bulk_group_errors, a_group_emptied_before_its_bulk_copy,
    a_group_fills_a_role, switching_ends_links_and_work, an_empty_group_cant_be_sent, a_deleted_group_cant_be_sent, a_scheduled_send_becomes_a_draft, a_delayed_send_becomes_a_draft,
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
/// Every mail so far is an invitation, each to a member.
fn invitations(e: &Env, count: usize) {
    let mails = e.faults.mails();
    assert_eq!(mails.len(), count);
    for mail in mails {
        assert_eq!(mail.kind, signxline_core::mail::MailKind::Invitation);
        assert!(matches!(mail.to, signxline_store::MailTarget::Member(..)));
    }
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

async fn name_defaults_to_the_groups() {
    let e = env().await;
    let id = team(&e).await;
    let token = e.token_a(&e.sender_a).await;
    for list in ["signers", "carbonCopies", "certifiedDeliveries"] {
        let envelope=e.create_envelope(&token,&json!({"status":"created","recipients":{list:[{"recipientId":"1","signingGroupId":id,"signingGroupName":"Ignored","signingGroupUsers":[user(2)]}]}})).await;
        let r = &e.read_recipients(envelope).await[0];
        assert_eq!(r.name, "Team");
        assert!(r.email.is_empty());
        assert_eq!(r.group.as_ref().unwrap().id.0.to_string(), id);
    }
}
async fn group_conflicts() {
    let e = env().await;
    let id = team(&e).await;
    let token = e.token_a(&e.sender_a).await;
    let group = json!({"recipientId":"1","signingGroupId":id});
    for (key, value) in [
        ("email", "a@example.org"),
        ("clientUserId", "one"),
        ("signingGroupId", "999999"),
    ] {
        let mut r = group.clone();
        r[key] = json!(value);
        let (s, _, v) = e
            .call(
                "Envelopes_PostEnvelopes",
                Method::POST,
                &account_path(e.a.id, "/envelopes"),
                Some(&token),
                Some(&json!({"status":"created","recipients":{"signers":[r]}})),
            )
            .await;
        assert_eq!(s, 400, "{v}");
        assert_eq!(v["errorCode"], "INVALID_REQUEST_PARAMETER");
        assert!(v["message"].as_str().unwrap().contains("signingGroupId"));
    }
}

fn definition(id: &str) -> Value {
    json!({"status":"sent","emailSubject":"Review","documents":[common::inline_doc(1,&common::pdf::letter_hello())],"recipients":{"signers":[{"recipientId":"1","roleName":"reviewer","signingGroupId":id}]}})
}

async fn a_group_fills_a_role() {
    let e = env().await;
    let id = team(&e).await;
    let token = e.token_a(&e.sender_a).await;
    let mut template = definition(&id);
    template["name"] = json!("Review");
    template["status"] = json!("created");
    template["recipients"]["signers"][0] =
        json!({"roleName":"reviewer","recipientId":"1","templateRequired":"true"});
    let (s, _, v) = e
        .call(
            "Templates_PostTemplates",
            Method::POST,
            &account_path(e.a.id, "/templates"),
            Some(&token),
            Some(&template),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let envelope=e.create_envelope(&token,&json!({"status":"sent","templateId":v["templateId"],"templateRoles":[{"roleName":"reviewer","signingGroupId":id}]})).await;
    assert_eq!(e.read_recipients(envelope).await[0].name, "Team");
    invitations(&e, 1);
}

async fn switching_ends_links_and_work() {
    let e = env().await;
    let id = team(&e).await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = definition(&id);
    body["recipients"]["signers"][0]["name"] = json!("Review");
    let envelope = e.create_envelope(&token, &body).await;
    let other = call(
        &e,
        Method::POST,
        "",
        json!({"groups":[{"groupName":"Other","users":[user(2)]}]}),
    )
    .await;
    let next = &other["groups"][0]["signingGroupId"];
    let (s, v) = e
        .on_envelope(
            ("Recipients_PutRecipients", Method::PUT),
            envelope,
            "/recipients",
            &token,
            Some(&json!({"signers":[{"recipientId":"1","signingGroupId":next,"name":"Review"}]})),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let r = &e.read_recipients(envelope).await[0];
    assert_eq!(r.group.as_ref().unwrap().name, "Other", "{v}");
    assert_eq!((r.auth_version, r.link_version), (2, 2));
    invitations(&e, 2);
}

async fn empty(e: &Env, id: &str) {
    let answer = call(
        e,
        Method::DELETE,
        &format!("/{id}/users"),
        json!({"users":[user(1)]}),
    )
    .await;
    assert!(answer["users"][0]["errorDetails"].is_null(), "{answer}");
}
async fn an_empty_group_cant_be_sent() {
    unsendable(false).await;
}

async fn a_deleted_group_cant_be_sent() {
    unsendable(true).await;
}

async fn disabled_uses() {
    let e = env().await;
    let id = team(&e).await;
    let token = e.token_a(&e.sender_a).await;
    let mut template = definition(&id);
    template["name"] = json!("Review");
    template["status"] = json!("created");
    let path = account_path(e.a.id, "/templates");
    let (s, _, fixed) = e
        .call(
            "Templates_PostTemplates",
            Method::POST,
            &path,
            Some(&token),
            Some(&template),
        )
        .await;
    assert_eq!(s, 201, "{fixed}");
    let mut role = template.clone();
    role["name"] = json!("Role");
    role["recipients"]["signers"][0] =
        json!({"roleName":"reviewer","recipientId":"1","templateRequired":"true"});
    let (s, _, roles) = e
        .call(
            "Templates_PostTemplates",
            Method::POST,
            &path,
            Some(&token),
            Some(&role),
        )
        .await;
    assert_eq!(s, 201, "{roles}");
    let draft = e
        .create_envelope(&token, &json!({"status":"created","emailSubject":"Review"}))
        .await;
    let sent = e.create_envelope(&token, &definition(&id)).await;
    let other = call(
        &e,
        Method::POST,
        "",
        json!({"groups":[{"groupName":"Other","users":[user(2)]}]}),
    )
    .await;
    let next = &other["groups"][0]["signingGroupId"];
    e.set_settings(&json!({"allowSigningGroups":"false"})).await;
    for body in [
        definition(&id),
        json!({"status":"created","recipients":template["recipients"]}),
        json!({"status":"sent","templateId":fixed["templateId"]}),
        json!({"status":"sent","templateId":roles["templateId"],"templateRoles":[{"roleName":"reviewer","signingGroupId":id}]}),
    ] {
        let (s, _, v) = e
            .call(
                "Envelopes_PostEnvelopes",
                Method::POST,
                &account_path(e.a.id, "/envelopes"),
                Some(&token),
                Some(&body),
            )
            .await;
        assert_eq!(s, 400, "{v}");
        assert!(v.to_string().contains("signingGroupId"), "{v}");
    }
    let (s, _, v) = e
        .call(
            "Templates_PostTemplates",
            Method::POST,
            &path,
            Some(&token),
            Some(&template),
        )
        .await;
    assert_eq!(s, 400, "{v}");
    assert!(v.to_string().contains("signingGroupId"), "{v}");
    for (op, m, envelope) in [
        ("Recipients_PostRecipients", Method::POST, draft),
        ("Recipients_PutRecipients", Method::PUT, sent),
    ] {
        let (_, v) = e
            .on_envelope(
                (op, m),
                envelope,
                "/recipients",
                &token,
                Some(&json!({"signers":[{"recipientId":"1","signingGroupId":next}]})),
            )
            .await;
        assert!(
            v.to_string().contains("turned off") && v.to_string().contains("signingGroupId"),
            "{v}"
        );
    }
}
async fn disabled_group() {
    blocked_send(false, true).await
}
async fn unsendable(delete: bool) {
    blocked_send(delete, false).await
}
async fn blocked_send(delete: bool, disabled: bool) {
    let e = env().await;
    let id = team(&e).await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = definition(&id);
    body["status"] = json!("created");
    let envelope = e.create_envelope(&token, &body).await;
    if disabled {
        e.set_settings(&json!({"allowSigningGroups":"false"})).await;
    } else if delete {
        call(
            &e,
            Method::DELETE,
            "",
            json!({"groups":[{"signingGroupId":id}]}),
        )
        .await;
    } else {
        empty(&e, &id).await;
    }
    let (s, v) = e
        .on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            envelope,
            "",
            &token,
            Some(&json!({"status":"sent"})),
        )
        .await;
    assert_eq!(s, 400, "{v}");
    assert!(
        v["message"].as_str().unwrap().contains("signingGroupId"),
        "{v}"
    );
    assert!(e.faults.mails().is_empty());
}

async fn a_scheduled_send_becomes_a_draft() {
    let plan = json!({"scheduledSending":{"rules":[{"delay":"1:00:00"}]}});
    becomes_a_draft("dispatch", plan).await;
}

async fn a_delayed_send_becomes_a_draft() {
    let delay = json!({"rules":[{"delay":"1:00:00"}]});
    let plan = json!({"workflowSteps":[{"action":"pause_before","triggerOnItem":"routing_order",
        "itemId":"1","status":"pending","delayedRouting":delay}]});
    becomes_a_draft("delay", plan).await;
}

async fn becomes_a_draft(kind: &str, plan: serde_json::Value) {
    planned(kind, plan, false).await
}
async fn disabled_planned() {
    planned(
        "dispatch",
        json!({"scheduledSending":{"rules":[{"delay":"1:00:00"}]}}),
        true,
    )
    .await
}
async fn planned(kind: &str, plan: Value, disabled: bool) {
    let e = env().await;
    let id = team(&e).await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = definition(&id);
    body["workflow"] = plan;
    let envelope = e.create_envelope(&token, &body).await;
    if disabled {
        e.set_settings(&json!({"allowSigningGroups":"false"})).await;
    } else {
        empty(&e, &id).await;
    }
    e.clock.advance(time::Duration::HOUR);
    let mut tx = e.store.begin().await.unwrap();
    let all = tx.scan_due(i64::MAX, None, 9).await.unwrap();
    drop(tx);
    let due = all.iter().find(|d| d.key.kind == kind).unwrap();
    Box::pin(signxline_api::timers::run_due(&e.api, due))
        .await
        .unwrap();
    let audit = e.audit_records(envelope).await;
    let cancel = audit
        .iter()
        .find(|r| r.action == "workflow_cancel")
        .unwrap();
    assert_eq!(
        cancel.details["reason"],
        if disabled {
            "Signing groups are turned off."
        } else {
            "The signing group has no members."
        }
    );
    assert_eq!(
        e.faults.mails()[0].kind,
        signxline_core::mail::MailKind::NotSent
    );
    assert_eq!(
        e.read_envelope(envelope).await.status,
        signxline_core::envelope::EnvelopeStatus::Created
    );
}

async fn html_for_a_group() {
    let e = common::env_pdf().await;
    let id = team(&e).await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = definition(&id);
    body["documents"] = json!([{"documentId":"1","name":"Terms","htmlDefinition":{
 "source":r#"<h1>Terms</h1><p>Sign: <ds-signature data-ds-role="reviewer"/></p>"#}}]);
    let envelope = e.create_envelope(&token, &body).await;
    assert!(e.read_documents(envelope).await[0].reflow.is_some());
    invitations(&e, 1);
}

async fn duplicate_and_hosted_groups() {
    let e = env().await;
    let id = team(&e).await;
    let token = e.token_a(&e.sender_a).await;
    for recipients in [
        json!({"signers":[{"recipientId":"1","signingGroupId":id}],"carbonCopies":[{"recipientId":"2","signingGroupId":id}]}),
        json!({"inPersonSigners":[{"recipientId":"1","signerName":"One","signingGroupId":id}]}),
    ] {
        let (s, _, v) = e
            .call(
                "Envelopes_PostEnvelopes",
                Method::POST,
                &account_path(e.a.id, "/envelopes"),
                Some(&token),
                Some(&json!({"status":"created","recipients":recipients})),
            )
            .await;
        assert_eq!(s, 400, "{v}");
        assert_eq!(v["errorCode"], "INVALID_REQUEST_PARAMETER");
        assert!(
            v["message"].as_str().unwrap().contains("signingGroupId"),
            "{v}"
        );
    }
}

async fn copies_and_certified() {
    let e = env().await;
    let id = team(&e).await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = definition(&id);
    body["recipients"] = json!({"certifiedDeliveries":[{"recipientId":"1","signingGroupId":id}],
 "carbonCopies":[{"recipientId":"2","routingOrder":"2","signingGroupId":id}]});
    let envelope = e.create_envelope(&token, &body).await;
    let (s, v) = e
        .on_envelope(
            ("Recipients_GetRecipients", Method::GET),
            envelope,
            "/recipients",
            &token,
            None,
        )
        .await;
    assert_eq!(s, 200, "{v}");
    for list in ["carbonCopies", "certifiedDeliveries"] {
        assert_eq!(v[list][0]["signingGroupId"], id);
        assert_eq!(v[list][0]["signingGroupName"], "Team");
        assert_eq!(v[list][0]["signingGroupUsers"], json!([user(1)]));
    }
    invitations(&e, 1);
}

async fn no_switch_after_the_end() {
    use signxline_core::envelope::RecipientStatus;
    let e = env().await;
    let id = team(&e).await;
    let token = e.token_a(&e.sender_a).await;
    let other = call(
        &e,
        Method::POST,
        "",
        json!({"groups":[{"groupName":"Other","users":[user(2)]}]}),
    )
    .await;
    let next = &other["groups"][0]["signingGroupId"];
    for status in [RecipientStatus::Completed, RecipientStatus::Declined] {
        let envelope = e.create_envelope(&token, &definition(&id)).await;
        let mut row = e.read_recipients(envelope).await.remove(0);
        row.status = status;
        let mut tx = e.store.begin().await.unwrap();
        assert!(
            tx.update_recipient(
                e.a.id,
                &e.admin_viewer(),
                envelope,
                &row,
                signxline_store::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        tx.commit().await.unwrap();
        let (s, v) = e
            .on_envelope(
                ("Recipients_PutRecipients", Method::PUT),
                envelope,
                "/recipients",
                &token,
                Some(&json!({"signers":[{"recipientId":"1","signingGroupId":next}]})),
            )
            .await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(
            v["recipientUpdateResults"][0]["errorDetails"]["errorCode"], "RECIPIENT_UPDATE_FAILED",
            "{v}"
        );
        assert_eq!(e.read_recipients(envelope).await[0], row);
    }
}

async fn add_a_group() {
    let e = env().await;
    let id = team(&e).await;
    let token = e.token_a(&e.sender_a).await;
    let envelope = e
        .create_envelope(&token, &json!({"status":"created","emailSubject":"Review"}))
        .await;
    let (s,v)=e.on_envelope(("Recipients_PostRecipients",Method::POST),envelope,"/recipients",&token,Some(&json!({"signers":[{"recipientId":"1","signingGroupId":id,"accessCode":"code123"}]}))).await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["signers"][0]["signingGroupName"], "Team", "{v}");
    assert_eq!(v["signers"][0]["name"], "Team");
    assert_eq!(v["signers"][0]["signingGroupUsers"], json!([user(1)]));
    assert!(
        e.read_recipients(envelope).await[0]
            .access_code_hash
            .is_some()
    );
}

/// Makes a list and answers what came of it.
async fn list(e: &Env, token: &str, copies: Value) -> Value {
    let (_, _, v) = e
        .call(
            "BulkSendV2CRUD_PostBulkSendList",
            Method::POST,
            &account_path(e.a.id, "/bulk_send_lists"),
            Some(token),
            Some(&json!({"name":"Test","bulkCopies":copies})),
        )
        .await;
    v
}

/// Tests the list against the draft, or sends it.
async fn bulk(e: &Env, token: &str, list: &Value, source: &str, send: bool) -> Value {
    let (op, end) = match send {
        true => ("BulkSendV2Send_PostBulkSendRequest", "send"),
        false => ("BulkSendV2Test_PostBulkSendTestRequest", "test"),
    };
    let list = list["listId"].as_str().unwrap_or_else(|| panic!("{list}"));
    let (_, _, v) = e
        .call(
            op,
            Method::POST,
            &account_path(e.a.id, &format!("/bulk_send_lists/{list}/{end}")),
            Some(token),
            Some(&json!({"envelopeOrTemplateId":source})),
        )
        .await;
    v
}

async fn other_team(e: &Env) -> String {
    let body = json!({"groups":[{"groupName":"Other","users":[user(2)]}]});
    let v = call(e, Method::POST, "", body).await;
    v["groups"][0]["signingGroupId"].as_str().unwrap().into()
}

/// A line names a group or a person, whichever of them the draft has.
async fn bulk_groups_and_people() {
    let e = common::env_pdf().await;
    let (id, other) = (team(&e).await, other_team(&e).await);
    let token = e.token_a(&e.sender_a).await;
    let mut body = definition(&id);
    body["status"] = json!("created");
    let source = e.create_envelope(&token, &body).await;
    let list = list(
        &e,
        &token,
        json!([
            {"recipients":[{"recipientId":"1","signingGroupId":id}]},
            {"recipients":[{"recipientId":"1","name":"Lawyers","signingGroupId":other.parse::<i64>().unwrap()}]},
            {"recipients":[{"recipientId":"1","name":"One","email":"one@example.org","signingGroupId":""}]},
        ]),
    )
    .await;
    assert_eq!(
        list["bulkCopies"][1]["recipients"][0],
        json!({"recipientId":"1","name":"Lawyers","signingGroupId":other,"tabs":[]})
    );
    assert_eq!(
        list["bulkCopies"][0]["recipients"][0],
        json!({"recipientId":"1","signingGroupId":id,"tabs":[]})
    );
    let v = bulk(&e, &token, &list, &source.to_string(), false).await;
    assert_eq!(v["canBeSent"], true, "{v}");
    let v = bulk(&e, &token, &list, &source.to_string(), true).await;
    assert_eq!(v["batchSize"], "3", "{v}");
    let jobs = e.faults.enqueued("bulk.copy");
    assert_eq!(jobs.len(), 3);
    let expected = [
        ("Team", "", Some(&id), "p1@example.org"),
        ("Lawyers", "", Some(&other), "p2@example.org"),
        ("One", "one@example.org", None, "one@example.org"),
    ];
    for ((_, job), (name, email, group, to)) in jobs.iter().zip(expected) {
        signxline_api::jobs::bulk_job(&e.api, &job.payload, false)
            .await
            .unwrap();
        let child = job.payload["childId"].as_str().unwrap().parse().unwrap();
        let envelope = e.read_envelope(child).await;
        assert_eq!(
            envelope.status,
            signxline_core::envelope::EnvelopeStatus::Sent
        );
        let row = e.read_recipients(child).await.remove(0);
        assert_eq!((&*row.name, &*row.email), (name, email));
        assert_eq!(row.group_id().map(|g| g.0.to_string()).as_ref(), group);
        assert_eq!(invited(&e, child).await, [to]);
    }
}

/// Whom the only mails to a recipient went to: its group's members, or itself.
async fn invited(e: &Env, envelope: signxline_core::EnvelopeId) -> Vec<String> {
    let row = e.read_recipients(envelope).await.remove(0);
    let mut tx = e.store.begin().await.unwrap();
    let mut found = vec![];
    for mail in e.faults.mails() {
        let to = match mail.to {
            signxline_store::MailTarget::Recipient(guid) if guid == row.recipient_id_guid => {
                row.email.clone()
            }
            signxline_store::MailTarget::Member(guid, member) if guid == row.recipient_id_guid => {
                let group = row.group_id().expect("a group");
                let mut members = tx.mail_members(group, Some(member)).await.unwrap();
                members.remove(0).email
            }
            _ => continue,
        };
        assert_eq!(mail.kind, signxline_core::mail::MailKind::Invitation);
        found.push(to);
    }
    tx.rollback().await.unwrap();
    found
}

async fn bulk_group_errors() {
    let e = env().await;
    let (id, other) = (team(&e).await, other_team(&e).await);
    let token = e.token_a(&e.sender_a).await;
    for (group, email) in [
        (json!(id), "one@example.org"),
        (json!("x"), ""),
        (json!(-1), ""),
    ] {
        let person = json!({"recipientId":"1","email":email,"signingGroupId":group});
        let v = list(&e, &token, json!([{"recipients":[person]}])).await;
        assert_eq!(v["errorCode"], "INVALID_REQUEST_PARAMETER", "{v}");
        assert!(v["message"].as_str().unwrap().contains("signingGroupId"));
    }
    empty(&e, &id).await;
    let two = |routing: [u32; 2]| {
        json!({"status":"created","emailSubject":"Review",
            "documents":[common::inline_doc(1,&common::pdf::letter_hello())],
            "recipients":{"signers":[
                {"recipientId":"1","roleName":"A","routingOrder":routing[0]},
                {"recipientId":"2","roleName":"B","routingOrder":routing[1]}]}})
    };
    let copy = |a: &str, b: &str| {
        json!({"recipients":[
            {"recipientId":"1","signingGroupId":a},{"recipientId":"2","signingGroupId":b}]})
    };
    let person = json!({"recipients":[{"recipientId":"1","signingGroupId":other},
        {"recipientId":"2","name":"One","email":"one@example.org"}]});
    let list = list(
        &e,
        &token,
        json!([
            person,
            copy(&other, &other),
            copy(&other, &id),
            copy("999999", &other)
        ]),
    )
    .await;
    for (routing, wrong) in [([1, 1], 3), ([1, 2], 2)] {
        let source = e.create_envelope(&token, &two(routing)).await.to_string();
        let v = bulk(&e, &token, &list, &source, false).await;
        let details = v["validationErrorDetails"].as_array().unwrap();
        assert_eq!(details.len(), wrong, "{v}");
        let reasons = [
            ("Copy 2", "twice"),
            ("Copy 3", "no members"),
            ("Copy 4", "does not exist"),
        ];
        for (detail, (copy, reason)) in details.iter().zip(&reasons[3 - wrong..]) {
            let detail = detail.as_str().unwrap();
            assert!(detail.contains(copy) && detail.contains(reason), "{detail}");
        }
        let v = bulk(&e, &token, &list, &source, true).await;
        assert_eq!(v["errorCode"], "INVALID_REQUEST_PARAMETER", "{v}");
    }
}

/// Only the copy with that group fails.
async fn a_group_emptied_before_its_bulk_copy() {
    let e = common::env_pdf().await;
    let (id, other) = (team(&e).await, other_team(&e).await);
    let token = e.token_a(&e.sender_a).await;
    let mut body = definition(&id);
    body["status"] = json!("created");
    let source = e.create_envelope(&token, &body).await.to_string();
    let copy = |id: &str| json!({"recipients":[{"recipientId":"1","signingGroupId":id}]});
    let list = list(&e, &token, json!([copy(&id), copy(&other)])).await;
    let batch = bulk(&e, &token, &list, &source, true).await;
    empty(&e, &id).await;
    let jobs = e.faults.enqueued("bulk.copy");
    for (_, job) in &jobs {
        signxline_api::jobs::bulk_job(&e.api, &job.payload, false)
            .await
            .unwrap();
    }
    let batch = batch["batchId"].as_str().unwrap();
    let (_, _, v) = e
        .call(
            "BulkSendV2Batch_GetBulkSendBatchStatus",
            Method::GET,
            &account_path(e.a.id, &format!("/bulk_send_batch/{batch}")),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(
        (&v["sent"], &v["failed"]),
        (&json!("1"), &json!("1")),
        "{v}"
    );
    let error = &v["bulkErrors"][0];
    assert_eq!(error["recipientEmails"], json!([]));
    assert_eq!(error["envelopeId"], jobs[0].1.payload["childId"]);
    let healthy = jobs[1].1.payload["childId"].as_str().unwrap();
    let to = invited(&e, healthy.parse().unwrap()).await;
    assert_eq!(to, ["p2@example.org"]);
    let text = error["errorMessage"].as_str().unwrap();
    assert!(text.starts_with("INVALID_REQUEST_PARAMETER"), "{v}");
}

async fn fixed_group_in_template() {
    let e = env().await;
    let id = team(&e).await;
    let token = e.token_a(&e.sender_a).await;
    let mut template = definition(&id);
    template["name"] = json!("Review");
    template["status"] = json!("created");
    let (s, _, v) = e
        .call(
            "Templates_PostTemplates",
            Method::POST,
            &account_path(e.a.id, "/templates"),
            Some(&token),
            Some(&template),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    let body = json!({"status":"created","templateId":v["templateId"]});
    let envelope = e.create_envelope(&token, &body).await;
    assert_eq!(
        e.read_recipients(envelope).await[0]
            .group_id()
            .unwrap()
            .0
            .to_string(),
        id
    );
    empty(&e, &id).await;
    let (s, _, v) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &account_path(e.a.id, "/envelopes"),
            Some(&token),
            Some(&json!({"status":"sent","templateId":v["templateId"]})),
        )
        .await;
    assert_eq!(s, 400, "{v}");
    assert!(
        v["message"].as_str().unwrap().contains("signingGroupId"),
        "{v}"
    );
}

async fn an_empty_group_id_is_none() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    let person =
        json!({"recipientId":"1","name":"One","email":"one@example.org","signingGroupId":""});
    let definition = json!({"status":"created","recipients":{"signers":[person]}});
    let envelope = e.create_envelope(&token, &definition).await;
    let row = e.read_recipients(envelope).await.remove(0);
    assert!(row.group.is_none());
    assert_eq!(row.email, "one@example.org");
}
