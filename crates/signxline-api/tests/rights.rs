#[macro_use]
mod common;
use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
    routing::get,
};
use common::{REST_HOST, account_path, env, on_postgres};
use serde_json::json;
use signxline_api::{Caller, Operation::*};
use signxline_core::rights::Right;
use signxline_store::{Builtin, MemberStatus};
use tower::ServiceExt;

on_both_databases! {
    rights_matrix,
    group_profiles,
    stale_lock,
    create_body_rights,
    two_changes_of_rights,
    a_right_taken_before_the_commit,
}

async fn rights_matrix() {
    let e = env().await;
    let viewer = e.add_user("Viewer", "viewer@example.test").await;
    let closed = e.add_user("Closed", "closed@example.test").await;
    let invited = e.add_user("Invited", "invited@example.test").await;
    e.add_member(invited.id, e.a.id, Builtin::Sender).await;
    let stranger = e.add_user("Stranger", "stranger@example.test").await;
    e.add_member(viewer.id, e.a.id, Builtin::Viewer).await;
    e.add_member(closed.id, e.a.id, Builtin::Admin).await;
    e.add_member(stranger.id, e.b.id, Builtin::Admin).await;
    let mut tx = e.store.begin().await.unwrap();
    let mut member = tx.memberships_for_user(closed.id).await.unwrap().remove(0);
    member.status = MemberStatus::Closed;
    tx.upsert_membership(&member).await.unwrap();
    let mut pending = tx.memberships_for_user(invited.id).await.unwrap().remove(0);
    pending.status = MemberStatus::Invited;
    tx.upsert_membership(&pending).await.unwrap();
    tx.commit().await.unwrap();
    let probe = Router::new()
        .route(
            "/restapi/v2.1/accounts/{accountId}/probe",
            get(|_: Caller| async { StatusCode::OK }),
        )
        .with_state(e.api.clone());
    let expected = [
        (BulkSendV2BatchGetBulkSendBatches, None),
        (BulkSendV2BatchGetBulkSendBatchStatus, None),
        (BulkSendV2BatchPutBulkSendBatchStatus, Some(Right::Bulk)),
        (BulkSendV2BatchPutBulkSendBatchAction, Some(Right::Bulk)),
        (BulkSendV2EnvelopesGetBulkSendBatchEnvelopes, None),
        (BulkSendV2CRUDGetBulkSendLists, None),
        (BulkSendV2CRUDPostBulkSendList, Some(Right::Bulk)),
        (BulkSendV2CRUDGetBulkSendList, None),
        (BulkSendV2CRUDPutBulkSendList, Some(Right::Bulk)),
        (BulkSendV2CRUDDeleteBulkSendList, Some(Right::Bulk)),
        (BulkSendV2SendPostBulkSendRequest, Some(Right::Bulk)),
        (BulkSendV2TestPostBulkSendTestRequest, Some(Right::Bulk)),
        (NotificationGetEnvelopesEnvelopeIdNotification, None),
        (
            NotificationPutEnvelopesEnvelopeIdNotification,
            Some(Right::Send),
        ),
        (RecipientsGetRecipientDocumentVisibility, None),
        (RecipientsPutRecipientDocumentVisibility, Some(Right::Send)),
        (RecipientsPutRecipientsDocumentVisibility, Some(Right::Send)),
        (
            EnvelopeWorkflowDefinitionV2GetEnvelopeWorkflowDefinition,
            None,
        ),
        (
            EnvelopeWorkflowDefinitionV2PutEnvelopeWorkflowDefinition,
            Some(Right::Send),
        ),
        (
            EnvelopeWorkflowDefinitionV2DeleteEnvelopeWorkflowDefinition,
            Some(Right::Send),
        ),
        (
            EnvelopeWorkflowScheduledSendingGetEnvelopeScheduledSendingDefinition,
            None,
        ),
        (
            EnvelopeWorkflowScheduledSendingPutEnvelopeScheduledSendingDefinition,
            Some(Right::Send),
        ),
        (
            EnvelopeWorkflowScheduledSendingDeleteEnvelopeScheduledSendingDefinition,
            Some(Right::Send),
        ),
        (
            EnvelopeWorkflowStepPostEnvelopeWorkflowStepDefinition,
            Some(Right::Send),
        ),
        (EnvelopeWorkflowStepGetEnvelopeWorkflowStepDefinition, None),
        (
            EnvelopeWorkflowStepPutEnvelopeWorkflowStepDefinition,
            Some(Right::Send),
        ),
        (
            EnvelopeWorkflowStepDeleteEnvelopeWorkflowStepDefinition,
            Some(Right::Send),
        ),
        (
            EnvelopeWorkflowDelayedRoutingGetEnvelopeDelayedRoutingDefinition,
            None,
        ),
        (
            EnvelopeWorkflowDelayedRoutingPutEnvelopeDelayedRoutingDefinition,
            Some(Right::Send),
        ),
        (
            EnvelopeWorkflowDelayedRoutingDeleteEnvelopeDelayedRoutingDefinition,
            Some(Right::Send),
        ),
        (NotificationDefaultsGetNotificationDefaults, None),
        (NotificationDefaultsPutNotificationDefaults, None),
        (AccountsGetAccount, None),
        (ConsumerDisclosureGetConsumerDisclosure, None),
        (ConsumerDisclosureGetConsumerDisclosureLangCode, None),
        (ConsumerDisclosurePutConsumerDisclosure, Some(Right::Admin)),
        (EnvelopesGetEnvelopes, None),
        (EnvelopesPostEnvelopes, Some(Right::Send)),
        (EnvelopesPutStatus, None),
        (EnvelopesGetEnvelope, None),
        (EnvelopesPutEnvelope, Some(Right::Send)),
        (AuditEventsGetAuditEvents, None),
        (CustomFieldsDeleteCustomFields, Some(Right::Send)),
        (CustomFieldsGetCustomFields, None),
        (CustomFieldsPostCustomFields, Some(Right::Send)),
        (CustomFieldsPutCustomFields, Some(Right::Send)),
        (DocumentsDeleteDocuments, Some(Right::Send)),
        (DocumentsGetDocuments, None),
        (TemplatesPostTemplates, Some(Right::Send)),
        (TemplatesGetTemplates, None),
        (TemplatesGetTemplate, None),
        (TemplatesPutTemplate, Some(Right::Send)),
        (DocumentsGetTemplateDocuments, None),
        (DocumentsPutTemplateDocuments, Some(Right::Upload)),
        (DocumentsDeleteTemplateDocuments, Some(Right::Send)),
        (DocumentsGetTemplateDocument, None),
        (DocumentsPutTemplateDocument, Some(Right::Upload)),
        (RecipientsGetTemplateRecipients, None),
        (RecipientsPostTemplateRecipients, Some(Right::Send)),
        (RecipientsPutTemplateRecipients, Some(Right::Send)),
        (RecipientsDeleteTemplateRecipients, Some(Right::Send)),
        (RecipientsDeleteTemplateRecipient, Some(Right::Send)),
        (RecipientsGetTemplateRecipientTabs, None),
        (RecipientsPostTemplateRecipientTabs, Some(Right::Send)),
        (RecipientsPutTemplateRecipientTabs, Some(Right::Send)),
        (RecipientsDeleteTemplateRecipientTabs, Some(Right::Send)),
        (TabsGetTemplateDocumentTabs, None),
        (CustomFieldsGetTemplateCustomFields, None),
        (CustomFieldsPostTemplateCustomFields, Some(Right::Send)),
        (CustomFieldsPutTemplateCustomFields, Some(Right::Send)),
        (CustomFieldsDeleteTemplateCustomFields, Some(Right::Send)),
        (PagesGetTemplatePageImages, None),
        (PagesGetTemplatePageImage, None),
        (DocumentsPutDocuments, Some(Right::Upload)),
        (DocumentsGetDocument, None),
        (ResponsiveHtmlGetEnvelopeHtmlDefinitions, None),
        (ResponsiveHtmlGetEnvelopeDocumentHtmlDefinitions, None),
        (ResponsiveHtmlPostResponsiveHtmlPreview, None),
        (ResponsiveHtmlPostDocumentResponsiveHtmlPreview, None),
        (DocumentsPutDocument, Some(Right::Upload)),
        (RecipientsDeleteRecipients, Some(Right::Send)),
        (RecipientsGetRecipients, None),
        (RecipientsPostRecipients, Some(Right::Send)),
        (RecipientsPutRecipients, Some(Right::Send)),
        (RecipientsDeleteRecipient, Some(Right::Send)),
        (
            ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientId,
            None,
        ),
        (
            ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientIdLangCode,
            None,
        ),
        (ViewsPostEnvelopeRecipientView, Some(Right::Send)),
        (ViewsPostEnvelopeSenderView, Some(Right::Send)),
        (ViewsPostEnvelopeEditView, Some(Right::Send)),
        (ViewsPostEnvelopeCorrectView, Some(Right::Send)),
        (ViewsPostAccountConsoleView, Some(Right::Send)),
        (FoldersGetFolders, None),
        (FoldersGetFolderItems, None),
        (FoldersPutFolderById, Some(Right::Send)),
        (RecipientsGetRecipientTabs, None),
        (RecipientsPostRecipientTabs, Some(Right::Send)),
        (RecipientsPutRecipientTabs, Some(Right::Send)),
        (RecipientsDeleteRecipientTabs, Some(Right::Send)),
        (TabsGetDocumentTabs, None),
        (PagesGetPageImages, None),
        (PagesGetPageImage, None),
        (FormDataGetFormData, None),
        (ConnectGetConnectConfigs, Some(Right::Admin)),
        (ConnectPostConnectConfiguration, Some(Right::Admin)),
        (ConnectPutConnectConfiguration, Some(Right::Admin)),
        (ConnectGetConnectConfig, Some(Right::Admin)),
        (ConnectDeleteConnectConfig, Some(Right::Admin)),
        (ConnectHmacGetConnectSecret, Some(Right::Admin)),
        (ConnectHmacCreateConnectSecret, Some(Right::Admin)),
        (ConnectHmacDeleteConnectSecret, Some(Right::Admin)),
        (SettingsGetSettings, None),
        (SettingsPutSettings, Some(Right::Admin)),
        (AccountPasswordRulesGetAccountPasswordRules, None),
        (
            AccountPasswordRulesPutAccountPasswordRules,
            Some(Right::Admin),
        ),
        (TabSettingsGetTabSettings, None),
        (UserAuthorizationCreateUserAuthorization, None),
        (UserAuthorizationGetUserAuthorization, None),
        (UserAuthorizationUpdateUserAuthorization, None),
        (UserAuthorizationDeleteUserAuthorization, None),
        (UserAuthorizationsGetPrincipalUserAuthorizations, None),
        (UserAuthorizationsPostUserAuthorizations, None),
        (UserAuthorizationsDeleteUserAuthorizations, None),
        (UserAgentAuthorizationsGetAgentUserAuthorizations, None),
        (UsersGetUsers, None),
        (UsersPostUsers, Some(Right::Admin)),
        (UsersPutUsers, Some(Right::Admin)),
        (UsersDeleteUsers, Some(Right::Admin)),
        (UserGetUser, None),
        (UserPutUser, None),
        // Not offered to anyone yet: export, resource files and brands of user groups.
        (BrandDeleteBrand, Some(Right::Admin)),
        (BrandExportGetBrandExportFile, None),
        (BrandGetBrand, None),
        (BrandLogoDeleteBrandLogo, Some(Right::Admin)),
        (BrandLogoGetBrandLogo, None),
        (BrandLogoPutBrandLogo, Some(Right::Admin)),
        (BrandPutBrand, Some(Right::Admin)),
        (BrandResourcesGetBrandResources, None),
        (BrandResourcesGetBrandResourcesList, None),
        (BrandResourcesPutBrandResources, None),
        (BrandsDeleteBrands, Some(Right::Admin)),
        (BrandsDeleteGroupBrands, Some(Right::Admin)),
        (BrandsGetBrands, None),
        (BrandsGetGroupBrands, None),
        (BrandsPostBrands, Some(Right::Admin)),
        (BrandsPutGroupBrands, Some(Right::Admin)),
        (SigningGroupsDeleteSigningGroupUsers, Some(Right::Admin)),
        (SigningGroupsDeleteSigningGroups, Some(Right::Admin)),
        (SigningGroupsGetSigningGroup, None),
        (SigningGroupsGetSigningGroupUsers, None),
        (
            AccountIdentityVerificationGetAccountIdentityVerification,
            Some(Right::Send),
        ),
        (SigningGroupsGetSigningGroups, None),
        (SigningGroupsPostSigningGroups, Some(Right::Admin)),
        (SigningGroupsPutSigningGroup, Some(Right::Admin)),
        (SigningGroupsPutSigningGroupUsers, Some(Right::Admin)),
        (SigningGroupsPutSigningGroups, Some(Right::Admin)),
        (GroupsGetGroups, None),
        (GroupsPostGroups, Some(Right::Admin)),
        (GroupsPutGroups, Some(Right::Admin)),
        (GroupsDeleteGroups, Some(Right::Admin)),
        (GroupsGetGroupUsers, None),
        (GroupsPutGroupUsers, Some(Right::Admin)),
        (GroupsDeleteGroupUsers, Some(Right::Admin)),
        (PermissionProfilesGetPermissionProfiles, None),
        (PermissionProfilesPostPermissionProfiles, Some(Right::Admin)),
        (PermissionProfilesGetPermissionProfile, None),
        (PermissionProfilesPutPermissionProfiles, Some(Right::Admin)),
        (
            PermissionProfilesDeletePermissionProfiles,
            Some(Right::Admin),
        ),
        (TabSettingsPutSettings, Some(Right::Admin)),
        (AccountCustomFieldsGetAccountCustomFields, None),
        (
            AccountCustomFieldsPostAccountCustomFields,
            Some(Right::Admin),
        ),
        (
            AccountCustomFieldsPutAccountCustomFields,
            Some(Right::Admin),
        ),
        (
            AccountCustomFieldsDeleteAccountCustomFields,
            Some(Right::Admin),
        ),
    ];
    assert_eq!(expected.len(), signxline_api::ROUTES.len());
    for (_, _, op) in signxline_api::ROUTES {
        assert_eq!(
            expected.iter().filter(|(listed, _)| listed == op).count(),
            1,
            "{op:?}"
        );
    }
    let token = e.token_a(&e.admin_a).await;
    // Derive the test table from the public paths, independently of access::for_others.
    for level in ["none", "manage", "edit", "send"] {
        if level != "none" {
            let mut tx = e.store.begin().await.unwrap();
            let lock = tx.change_rights(e.a.id).await.unwrap();
            let row = signxline_store::Authorization {
                id: "matrix".into(),
                principal: e.sender_a.id.to_string(),
                agent: e.admin_a.id.to_string(),
                permission: level.into(),
                start: None,
                end: None,
                task_source: None,
                task_type: None,
            };
            tx.save_authorization(&lock, &row, false).await.unwrap();
            tx.commit().await.unwrap();
        }
        for (method, path, op) in signxline_api::ROUTES {
            let req = Request::get(account_path(e.a.id, "/probe"))
                .extension(*op)
                .header("Authorization", format!("Bearer {token}"))
                .header("X-DocuSign-Act-On-Behalf", e.sender_a.id.to_string())
                .body(Body::empty())
                .unwrap();
            let eligible = (path.starts_with("/envelopes") || path.starts_with("/folders"))
                && !path.contains("/consumer_disclosure")
                && !path.contains("/views/");
            // The two responsive HTML previews are posts that change nothing (Plan 2.4).
            let read = method == Method::GET
                || *op == EnvelopesPutStatus
                || *op == ResponsiveHtmlPostResponsiveHtmlPreview
                || *op == ResponsiveHtmlPostDocumentResponsiveHtmlPreview;
            let allowed = eligible
                && match level {
                    "manage" => read || *op == FoldersPutFolderById,
                    "edit" => *op != EnvelopesPostEnvelopes,
                    "send" => true,
                    _ => false,
                };
            assert_eq!(
                probe.clone().oneshot(req).await.unwrap().status(),
                if allowed {
                    StatusCode::OK
                } else {
                    StatusCode::FORBIDDEN
                },
                "{level} {op:?}"
            );
        }
    }
    for (i, user) in [
        &e.admin_a,
        &e.sender_a,
        &viewer,
        &closed,
        &stranger,
        &invited,
    ]
    .into_iter()
    .enumerate()
    {
        let token = e.token_a(user).await;
        for (op, right) in expected {
            let req = Request::get(account_path(e.a.id, "/probe"))
                .extension(op)
                .header("Authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap();
            let status = probe.clone().oneshot(req).await.unwrap().status();
            let allowed = [
                true,
                right != Some(Right::Admin),
                right.is_none(),
                false,
                false,
                false,
            ][i];
            let want = if allowed {
                StatusCode::OK
            } else if i >= 3 {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::FORBIDDEN
            };
            assert_eq!(status, want, "{op:?} user {i}");
        }
    }
}

async fn two_changes_of_rights() {
    let e = env().await;
    let mut first = e.store.begin().await.unwrap();
    let lock = first.change_rights(e.a.id).await.unwrap();
    let user = e.sender_a.id;
    assert!(
        first
            .rights_of(&lock, user, user)
            .await
            .unwrap()
            .unwrap()
            .rights
            .has(Right::Send)
    );
    let mut member = first.memberships_for_user(user).await.unwrap().remove(0);
    member.profile = Builtin::Viewer.into();
    first.upsert_membership(&member).await.unwrap();
    let second = async {
        let mut tx = e.store.begin().await.unwrap();
        let lock = tx.change_rights(e.a.id).await.unwrap();
        let held = tx.rights_of(&lock, user, user).await.unwrap().unwrap();
        assert!(!held.rights.has(Right::Send));
        assert!(
            tx.rights_of(&lock, user, e.admin_a.id)
                .await
                .unwrap()
                .is_none()
        );
        tx.commit().await.unwrap();
    };
    tokio::join!(biased;second,async{first.commit().await.unwrap()});
}

async fn a_right_taken_before_the_commit() {
    let e = env().await;
    let account = e.a.id;
    let user = e.admin_a.id;
    let token = e.token_a(&e.admin_a).await;
    let id = e
        .create_envelope(&token, &json!({"status":"created"}))
        .await;
    let update = format!("/envelopes/{id}");
    let recipient = format!("{update}/views/recipient");
    let (_, _, created) = e
        .call(
            "Templates_PostTemplates",
            Method::POST,
            &account_path(account, "/templates"),
            Some(&token),
            Some(&json!({"name":"Original"})),
        )
        .await;
    let template = created["templateId"].as_str().unwrap();
    let edit = format!("/templates/{template}");
    let docs = format!("{edit}/documents");
    for (method, path, body) in [
        (Method::POST, "/envelopes", json!({"status":"created"})),
        (Method::POST, "/templates", json!({"name":"NDA"})),
        (Method::PUT, &edit, json!({"name":"Edited"})),
        (
            Method::PUT,
            &docs,
            json!({"documents":[common::inline_doc(1,&common::pdf(100))]}),
        ),
        (
            Method::PUT,
            "/folders/recyclebin",
            json!({"envelopeIds":[template]}),
        ),
        (Method::PUT, &update, json!({"emailSubject":"Edited"})),
        (Method::POST, "/bulk_send_lists", json!({"name":"Team"})),
        (Method::POST, "/views/console", json!({})),
        (
            Method::POST,
            &recipient,
            json!({"authenticationMethod":"Password","clientUserId":"c1","userName":"Person","email":"person@example.test","returnUrl":"https://app.example/back"}),
        ),
        (Method::PUT, "/settings", json!({})),
        (Method::PUT, "/settings/tabs", json!({})),
        (
            Method::POST,
            "/permission_profiles",
            json!({"permissionProfileName":"Team"}),
        ),
        (Method::POST, "/users", json!({"newUsers":[]})),
        (Method::PUT, "/users", json!({"users":[]})),
        (Method::DELETE, "/users", json!({"users":[]})),
        (Method::PUT, "/users/one", json!({"userName":"Name"})),
        (Method::POST, "/groups", json!({"groups":[]})),
        (Method::PUT, "/groups", json!({"groups":[]})),
        (Method::DELETE, "/groups", json!({"groups":[]})),
        (Method::PUT, "/groups/1/users", json!({"users":[]})),
        (Method::DELETE, "/groups/1/users", json!({"users":[]})),
        (Method::PUT, "/permission_profiles/1", json!({})),
        (Method::DELETE, "/permission_profiles/1", json!({})),
        (Method::PUT, "/settings/password_rules", json!({})),
        (Method::POST, "/custom_fields", json!({"name":"Team"})),
        (
            Method::POST,
            "/connect",
            json!({"configurationType":"custom","name":"Orders","urlToPublishTo":"https://hooks.example.test/in","allUsers":"true","eventData":{"version":"restv2.1"}}),
        ),
        (
            Method::PUT,
            "/consumer_disclosure/en",
            json!({"companyName":"New name"}),
        ),
    ] {
        e.add_member(user, account, Builtin::Admin).await;
        let store = e.store.clone();
        // The guard has released its transaction. Close before the writer can start.
        e.faults.set_after_rollback(0, async move {
            let mut change = store.begin().await.unwrap();
            change.change_rights(account).await.unwrap();
            let mut member = change.memberships_for_user(user).await.unwrap().remove(0);
            member.status = MemberStatus::Closed;
            change.upsert_membership(&member).await.unwrap();
            change.commit().await.unwrap();
        });
        let (status, _, bytes) = e
            .send(
                REST_HOST,
                method,
                &account_path(account, path),
                Some(&token),
                Some(&body),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{path} {}",
            String::from_utf8_lossy(&bytes)
        );
    }
}

async fn stale_lock() {
    let e = env().await;
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.share_rights(e.a.id).await.unwrap();
    assert!(tx.change_rights(e.a.id).await.is_err());
    let user = e.sender_a.id;
    let held = tx.rights_of(&lock, user, user).await.unwrap().unwrap();
    tx.rollback().await.unwrap();
    let mut other = e.store.begin().await.unwrap();
    assert!(other.rights_of(&lock, user, user).await.is_err());
    assert!(other.commit_for(held).await.is_err());
}

async fn group_profiles() {
    let e = env().await;
    let user = e.sender_a.id;
    e.add_member(user, e.a.id, Builtin::Viewer).await;
    let sql = [
        "INSERT INTO user_group (account_id,name,profile_id) SELECT account_id,'Team',id FROM permission_profile WHERE builtin='sender'",
        "INSERT INTO group_member (account_id,group_id,user_id) SELECT g.account_id,g.id,m.user_id FROM user_group g JOIN member_profile m ON m.account_id=g.account_id WHERE g.name='Team' AND m.builtin='viewer'",
        "DELETE FROM group_member WHERE group_id IN (SELECT id FROM user_group WHERE name='Team')",
        "UPDATE user_group SET profile_id=(SELECT id FROM permission_profile WHERE account_id=user_group.account_id AND builtin='sender') WHERE builtin='everyone'",
    ];
    for (i, statement) in sql.into_iter().enumerate() {
        if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
            let pool = sqlx::PgPool::connect(&url).await.unwrap();
            sqlx::query(statement).execute(&pool).await.unwrap();
            pool.close().await;
        } else {
            let url = format!(
                "sqlite://{}",
                e.blob_dir.parent().unwrap().join("db.sqlite").display()
            );
            let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
            sqlx::query(statement).execute(&pool).await.unwrap();
            pool.close().await;
        }
        let mut tx = e.store.begin().await.unwrap();
        let lock = tx.share_rights(e.a.id).await.unwrap();
        let held = tx.rights_of(&lock, user, user).await.unwrap().unwrap();
        assert_eq!(held.rights.has(Right::Send), i == 1 || i == 3);
        assert!(!held.rights.has(Right::Admin));
        tx.rollback().await.unwrap();
    }
}

async fn create_body_rights() {
    let e = env().await;
    let sender = e.token_a(&e.sender_a).await;
    let own = e
        .create_envelope(&sender, &json!({"status":"created"}))
        .await;
    e.add_member(e.sender_a.id, e.a.id, Builtin::Viewer).await;
    let token = e.token_a(&e.sender_a).await;
    for body in [
        json!({"status":"sent","emailSubject":"Offer","recipients":{"signers":[{"name":"Person","email":"person@example.test","recipientId":"1"}]}}),
        json!({"status":"created","documents":[common::inline_doc(1,&common::pdf(100))]}),
    ] {
        let (status, _, bytes) = e
            .send(
                REST_HOST,
                Method::POST,
                &account_path(e.a.id, "/envelopes"),
                Some(&token),
                Some(&body),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
    }
    for (method, body) in [
        (Method::GET, None),
        (
            Method::PUT,
            Some(json!({"status":"voided","voidedReason":"No longer needed"})),
        ),
        (Method::PUT, Some(json!({"emailSubject":"Changed"}))),
    ] {
        let read = method == Method::GET;
        let path = account_path(e.a.id, &format!("/envelopes/{own}"));
        let (status, ..) = e
            .send(REST_HOST, method, &path, Some(&token), body.as_ref())
            .await;
        assert_eq!(status == StatusCode::OK, read, "{body:?} {status}");
        assert!(read || status == StatusCode::FORBIDDEN);
    }
}
