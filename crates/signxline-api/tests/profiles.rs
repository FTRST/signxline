mod common;
use axum::http::Method;
use common::{Env, account_path, env, on_both_databases, on_postgres};
use serde_json::{Value, json};
use signxline_core::rights::{Right, Rights};
use signxline_store::Profile;

on_both_databases! {
    the_published_example_works,
    builtin_profiles_stay,
    admin_contradiction_is_refused,
    a_profile_in_use_stays,
    a_group_gets_no_admin_profile,
    the_last_admin_keeps_it,
    a_change_counts_at_once,
    foreign_profiles_are_absent,
    invitation_profiles,
    counts_and_audit,
    invalid_values_and_names,
}

async fn call(e: &Env, m: Method, suffix: &str, body: Value, status: u16) -> Value {
    let op = match m {
        Method::GET if suffix.starts_with('/') => "GetPermissionProfile",
        Method::GET => "GetPermissionProfiles",
        Method::POST => "PostPermissionProfiles",
        Method::PUT => "PutPermissionProfiles",
        _ => "DeletePermissionProfiles",
    };
    let token = e.token_a(&e.admin_a).await;
    let (s, _, v) = e
        .call(
            &format!("PermissionProfiles_{op}"),
            m,
            &account_path(e.a.id, &format!("/permission_profiles{suffix}")),
            Some(&token),
            (!body.is_null()).then_some(&body),
        )
        .await;
    assert_eq!(s.as_u16(), status, "{suffix} {v}");
    v
}

fn admin() -> Value {
    json!({"allowAccountManagement":"true"})
}

async fn create(e: &Env, settings: Value) -> i64 {
    let v = call(
        e,
        Method::POST,
        "",
        json!({"permissionProfileName":"Team","settings":settings}),
        201,
    )
    .await;
    v["permissionProfileId"].as_str().unwrap().parse().unwrap()
}

async fn assign(e: &Env, id: i64, admin: bool) {
    let mut tx = e.store.begin().await.unwrap();
    tx.change_rights(e.a.id).await.unwrap();
    let user = if admin { e.admin_a.id } else { e.sender_a.id };
    let mut m = tx.memberships_for_user(user).await.unwrap().remove(0);
    m.profile = Profile::Own {
        id,
        rights: Rights::default(),
    };
    tx.upsert_membership(&m).await.unwrap();
    tx.commit().await.unwrap();
}

async fn the_published_example_works() {
    let e = env().await;
    // As the MIT-licensed example 24 sends them.
    let settings = json!({
        "useNewDocuSignExperienceInterface": 0,
        "allowBulkSending": "true",
        "allowEnvelopeSending": "true",
        "allowSignerAttachments": "true",
        "allowTaggingInSendAndCorrect": "true",
        "allowWetSigningOverride": "true",
        "allowedAddressBookAccess": "personalAndShared",
        "allowedTemplateAccess": "share",
        "enableRecipientViewingNotifications": "true",
        "enableSequentialSigningInterface": "true",
        "receiveCompletedSelfSignedDocumentsAsEmailLinks": "false",
        "signingUiVersion": "v2",
        "useNewSendingInterface": "true",
        "allowApiAccess": "true",
        "allowApiAccessToAccount": "true",
        "allowApiSendingOnBehalfOfOthers": "true",
        "allowApiSequentialSigning": "true",
        "enableApiRequestLogging": "true",
        "allowDocuSignDesktopClient": "false",
        "allowSendersToSetRecipientEmailLanguage": "true",
        "allowVaulting": "false",
        "allowedToBeEnvelopeTransferRecipient": "true",
        "enableTransactionPointIntegration": "false",
        "powerFormRole": "admin",
        "vaultingMode": "none"
    });
    assert_eq!(settings.as_object().unwrap().len(), 25);
    let id = create(&e, settings).await;
    let v = call(
        &e,
        Method::GET,
        &format!("/{id}?include=user_count,closed_users,metadata"),
        Value::Null,
        200,
    )
    .await;
    assert!(v.get("userCount").is_none());
    assert_eq!(v["settings"]["useNewDocuSignExperienceInterface"], "false");
    assert_eq!(
        v["settings"]["allowApiAccessMetadata"]["rights"],
        "editable"
    );
    assert!(v["settings"].get("signingUiVersion").is_none());
    let v = call(
        &e,
        Method::PUT,
        &format!("/{id}"),
        json!({"settings":{"allowBulkSending":0}}),
        200,
    )
    .await;
    assert_eq!(v["settings"]["powerFormRole"], "admin");
    assert_eq!(v["settings"]["allowBulkSending"], "false");
    for (sent, expected) in [("1", "true"), ("optional", "optional")] {
        let v = call(
            &e,
            Method::PUT,
            &format!("/{id}"),
            json!({"settings":{"useNewDocuSignExperienceInterface":sent}}),
            200,
        )
        .await;
        assert_eq!(v["settings"]["useNewDocuSignExperienceInterface"], expected);
    }
}

async fn builtin_profiles_stay() {
    let e = env().await;
    let v = call(&e, Method::GET, "", Value::Null, 200).await;
    assert_eq!(v["permissionProfiles"].as_array().unwrap().len(), 3);
    for p in v["permissionProfiles"].as_array().unwrap() {
        let path = format!("/{}", p["permissionProfileId"].as_str().unwrap());
        call(
            &e,
            Method::PUT,
            &path,
            json!({"permissionProfileName":"Other"}),
            400,
        )
        .await;
        call(&e, Method::DELETE, &path, Value::Null, 400).await;
    }
}

async fn admin_contradiction_is_refused() {
    let e = env().await;
    let body = json!({
        "permissionProfileName":"Team",
        "settings":{"allowAccountManagement":1,"allowApiAccess":0}
    });
    let v = call(&e, Method::POST, "", body, 400).await;
    assert_eq!(v["errorCode"], "INVALID_REQUEST_PARAMETER");
    // The rights that come with it are shown, and none can be taken away.
    let path = format!("/{}", create(&e, admin()).await);
    let v = call(&e, Method::GET, &path, Value::Null, 200).await;
    assert_eq!(v["settings"]["allowApiSendingOnBehalfOfOthers"], "true");
    let body = json!({"settings":{"allowEnvelopeSending":false}});
    call(&e, Method::PUT, &path, body, 400).await;
    // A name taken later, perhaps in another account, stays out of the answer.
    let mut tx = e.store.begin().await.unwrap();
    let mut user = tx.get_user(e.admin_a.id).await.unwrap().unwrap();
    let old = std::mem::replace(&mut user.name, "Renamed elsewhere".into());
    tx.upsert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
    let v = call(&e, Method::GET, &path, Value::Null, 200).await;
    assert_eq!(v["modifiedByUsername"], old);
    // This one alone is sent by a published example. The answer tells the truth.
    let body = json!({"settings":{"allowApiSendingOnBehalfOfOthers":"false"}});
    let v = call(&e, Method::PUT, &path, body, 200).await;
    assert_eq!(v["settings"]["allowApiSendingOnBehalfOfOthers"], "true");
}

async fn builtin(e: &Env, name: &str) -> i64 {
    let mut tx = e.store.begin().await.unwrap();
    tx.profiles(e.a.id)
        .await
        .unwrap()
        .into_iter()
        .find(|p| p.name == name)
        .unwrap()
        .id
}

async fn a_profile_in_use_stays() {
    let e = env().await;
    let id = create(&e, json!({})).await;
    assign(&e, id, false).await;
    call(&e, Method::DELETE, &format!("/{id}"), Value::Null, 400).await;
    let to = builtin(&e, "DS Viewer").await;
    call(
        &e,
        Method::DELETE,
        &format!("/{id}?move_users_to={to}"),
        Value::Null,
        200,
    )
    .await;
    assert!(
        !e.store
            .begin()
            .await
            .unwrap()
            .read_rights(e.a.id, e.sender_a.id)
            .await
            .unwrap()
            .unwrap()
            .has(Right::Send)
    );
}

async fn a_group_gets_no_admin_profile() {
    let e = env().await;
    let id = create(&e, json!({})).await;
    let to = builtin(&e, "DS Admin").await;
    let mut tx = e.store.begin().await.unwrap();
    let l = tx.change_rights(e.a.id).await.unwrap();
    let group = tx.everyone_group(e.a.id).await.unwrap();
    assert!(!tx.set_group_profile(&l, group, Some(to)).await.unwrap());
    assert!(tx.set_group_profile(&l, group, Some(id)).await.unwrap());
    tx.commit().await.unwrap();
    call(
        &e,
        Method::PUT,
        &format!("/{id}"),
        json!({"settings":admin()}),
        400,
    )
    .await;
    call(
        &e,
        Method::DELETE,
        &format!("/{id}?move_users_to={to}"),
        Value::Null,
        400,
    )
    .await;
    let to = builtin(&e, "DS Viewer").await;
    call(
        &e,
        Method::DELETE,
        &format!("/{id}?move_users_to={to}"),
        Value::Null,
        200,
    )
    .await;
}

async fn the_last_admin_keeps_it() {
    let e = env().await;
    let id = create(&e, admin()).await;
    assign(&e, id, true).await;
    call(
        &e,
        Method::PUT,
        &format!("/{id}"),
        json!({"settings":{"allowAccountManagement":false}}),
        400,
    )
    .await;
    let to = builtin(&e, "DS Sender").await;
    call(
        &e,
        Method::DELETE,
        &format!("/{id}?move_users_to={to}"),
        Value::Null,
        400,
    )
    .await;
    let to = builtin(&e, "DS Admin").await;
    call(
        &e,
        Method::DELETE,
        &format!("/{id}?move_users_to={to}"),
        Value::Null,
        200,
    )
    .await;
}

async fn a_change_counts_at_once() {
    let e = env().await;
    let id = create(&e, json!({})).await;
    assign(&e, id, false).await;
    let mut tx = e.store.begin().await.unwrap();
    tx.share_rights(e.a.id).await.unwrap();
    let path = format!("/{id}");
    let body = json!({"settings":{"allowEnvelopeSending":false}});
    let change = call(&e, Method::PUT, &path, body, 200);
    tokio::join!(biased; change, async { tx.commit().await.unwrap() });
    assert!(
        !e.store
            .begin()
            .await
            .unwrap()
            .read_rights(e.a.id, e.sender_a.id)
            .await
            .unwrap()
            .unwrap()
            .has(Right::Send)
    );
}

async fn foreign_profiles_are_absent() {
    let e = env().await;
    let id = e
        .store
        .begin()
        .await
        .unwrap()
        .profiles(e.b.id)
        .await
        .unwrap()[0]
        .id;
    let own = create(&e, json!({})).await;
    for target in [id, 99999999] {
        call(
            &e,
            Method::DELETE,
            &format!("/{own}?move_users_to={target}"),
            Value::Null,
            404,
        )
        .await;
    }
    for m in [Method::GET, Method::PUT, Method::DELETE] {
        let body = if m == Method::PUT {
            json!({})
        } else {
            Value::Null
        };
        assert_eq!(
            call(&e, m.clone(), &format!("/{id}"), body.clone(), 404).await,
            call(&e, m, "/99999999", body, 404).await
        );
    }
}

async fn counts_and_audit() {
    let e = env().await;
    let id = create(&e, json!({})).await;
    assign(&e, id, false).await;
    let mut tx = e.store.begin().await.unwrap();
    tx.change_rights(e.a.id).await.unwrap();
    let mut m = tx
        .memberships_for_user(e.sender_a.id)
        .await
        .unwrap()
        .remove(0);
    m.status = signxline_store::MemberStatus::Closed;
    tx.upsert_membership(&m).await.unwrap();
    tx.commit().await.unwrap();
    for (include, count) in [("user_count", "0"), ("user_count,closed_users", "1")] {
        let list = call(
            &e,
            Method::GET,
            &format!("?include={include}"),
            Value::Null,
            200,
        )
        .await;
        let p = list["permissionProfiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["permissionProfileName"] == "Team")
            .unwrap();
        assert_eq!(p["userCount"], count);
    }
    let path = format!("/{id}");
    call(&e, Method::DELETE, &path, Value::Null, 400).await;
    call(
        &e,
        Method::PUT,
        &path,
        json!({"permissionProfileName":"Edited"}),
        200,
    )
    .await;
    let to = builtin(&e, "DS Sender").await;
    call(
        &e,
        Method::DELETE,
        &format!("{path}?move_users_to={to}"),
        Value::Null,
        200,
    )
    .await;
    let changes = e
        .store
        .begin()
        .await
        .unwrap()
        .account_changes(e.a.id)
        .await
        .unwrap();
    assert_eq!(changes.len(), 3);
    let change = |action: &str| &changes.iter().find(|(_, c)| c.action == action).unwrap().1;
    assert_eq!(
        change("profile.create").actor.as_ref().unwrap().0,
        e.admin_a.id
    );
    assert_eq!(change("profile.update").details["old"]["name"], "Team");
    assert_eq!(change("profile.update").details["new"]["name"], "Edited");
    assert_eq!(change("profile.delete").details["move_users_to"], to);
}

async fn invalid_values_and_names() {
    let e = env().await;
    let id = create(
        &e,
        json!({"accountManagementGranular":{},"allowTransactions":"none"}),
    )
    .await;
    for name in ["team", "DS ADMIN", "", "x".repeat(101).as_str()] {
        call(
            &e,
            Method::POST,
            "",
            json!({"permissionProfileName":name}),
            400,
        )
        .await;
    }
    let path = format!("/{id}");
    for setting in [
        json!({"powerFormRole":"owner"}),
        json!({"allowApiAccess":2}),
        json!({"allowSignerAttachments":"maybe"}),
    ] {
        call(&e, Method::PUT, &path, json!({"settings":setting}), 400).await;
    }
    let v = call(
        &e,
        Method::PUT,
        &path,
        json!({"settings":{"allowTransactions":true}}),
        400,
    )
    .await;
    assert_eq!(v["errorCode"], "NOT_IMPLEMENTED_IN_THIS_RELEASE");
    assert!(v["message"].as_str().unwrap().contains("allowTransactions"));
}

async fn invitation_profiles() {
    let e = env().await;
    let id = create(&e, json!({})).await;
    for key in ["open", "closed", "accepted"] {
        let statement = "INSERT INTO invitation
            (id,account_id,name,email,profile_id,added_at,closed_at,user_id)
            SELECT $1,account_id,'Guest',$2,id,CURRENT_TIMESTAMP,
                   CASE WHEN $1='closed' THEN CURRENT_TIMESTAMP END,
                   CASE WHEN $1='accepted' THEN $4 END
            FROM permission_profile WHERE id=$3";
        if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
            let pool = sqlx::PgPool::connect(&url).await.unwrap();
            sqlx::query(statement)
                .bind(key)
                .bind(format!("{key}@example.org"))
                .bind(id)
                .bind(e.sender_a.id.to_string())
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
            sqlx::query(statement)
                .bind(key)
                .bind(format!("{key}@example.org"))
                .bind(id)
                .bind(e.sender_a.id.to_string())
                .execute(&pool)
                .await
                .unwrap();
            pool.close().await;
        }
    }
    for (include, count) in [("user_count", "1"), ("user_count,closed_users", "2")] {
        let list = call(
            &e,
            Method::GET,
            &format!("?include={include}"),
            Value::Null,
            200,
        )
        .await;
        let v = list["permissionProfiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["permissionProfileName"] == "Team")
            .unwrap();
        assert_eq!(v["userCount"], count);
    }
    call(&e, Method::DELETE, &format!("/{id}"), Value::Null, 400).await;
    let to = builtin(&e, "DS Viewer").await;
    call(
        &e,
        Method::DELETE,
        &format!("/{id}?move_users_to={to}"),
        Value::Null,
        200,
    )
    .await;
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx.profiles(e.a.id).await.unwrap();
    let p = rows.iter().find(|p| p.id == to).unwrap();
    assert_eq!((p.users, p.closed), (2, 1));
}
