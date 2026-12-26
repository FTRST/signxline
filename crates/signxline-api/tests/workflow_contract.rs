mod common;
use axum::http::{Method, StatusCode};
use common::{account_path, env, on_both_databases, on_postgres};
use serde_json::json;
use signxline_api::routes::ROUTES;

const CREATE: &str = "Envelopes_PostEnvelopes";
const U: &str = "NOT_IMPLEMENTED_IN_THIS_RELEASE";

on_both_databases! {refuses_every_entry,malformed_precedes_write,delete_fields_echo,delete_recipients_echo,}
async fn refuses_every_entry() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let path = account_path(e.a.id, "/envelopes");
    for body in [
        json!({"workflow":{"scheduledSending":{"bulkListId":"x"}}}),
        json!({"recipients":{"inPersonSigners":null}}),
        json!({"recipients":{"carbonCopies":[{"BULKSENDV2RECIPIENT":true}]}}),
        json!({"customFields":{"textCustomFields":[{"name":"MailingListId","value":"1"}]}}),
    ] {
        let (status, _, v) = e
            .call(CREATE, Method::POST, &path, Some(&token), Some(&body))
            .await;
        assert_eq!(
            (status, &v["errorCode"]),
            (StatusCode::BAD_REQUEST, &json!(U)),
            "{body} {v}"
        );
    }
    assert_eq!(e.envelope_count().await, 0);
    let id = e
        .create_envelope(&token, &json!({"status":"created","emailSubject":"Draft"}))
        .await;
    for (op, rest) in [
        (
            "Documents_GetDocuments",
            "/documents?documents_by_userid=true",
        ),
        (
            "Documents_GetDocument",
            "/documents/1?documents_by_userid=TRUE",
        ),
    ] {
        let (_, v) = e
            .on_envelope((op, Method::GET), id, rest, &token, None)
            .await;
        assert_eq!(v["errorCode"], U, "{op} {v}");
    }
    for query in [
        "?folder_ids=draft,expiring_soon",
        "?folder_ids=draft&order_by=expire",
    ] {
        let (_, _, v) = e
            .call(
                "Envelopes_GetEnvelopes",
                Method::GET,
                &format!("{path}{query}"),
                Some(&token),
                None,
            )
            .await;
        assert_eq!(v["errorCode"], U, "{query} {v}");
    }
    for (op, m, rest, body) in [
        (
            "Envelopes_PutEnvelope",
            Method::PUT,
            "",
            json!({"TEMPLATEID":"unused","emailSubject":"Lost"}),
        ),
        (
            "Envelopes_PutEnvelope",
            Method::PUT,
            "",
            json!({"templateRoles":[{}]}),
        ),
        (
            "Envelopes_PutEnvelope",
            Method::PUT,
            "",
            json!({"compositeTemplates":[{}]}),
        ),
        (
            "Envelopes_PutEnvelope",
            Method::PUT,
            "",
            json!({"customFields":{"textCustomFields":[{"name":"mailingListId"}]}}),
        ),
        (
            "Recipients_PutRecipients",
            Method::PUT,
            "/recipients",
            json!({"signers":[{"bulkSendV2Recipient":true}]}),
        ),
        (
            "CustomFields_PutCustomFields",
            Method::PUT,
            "/custom_fields",
            json!({"textCustomFields":[{"name":"mailingListId"}]}),
        ),
        (
            "Envelopes_PutEnvelope",
            Method::PUT,
            "",
            json!({"workflow":{"scheduledSending":{"bulkListId":"x"}}}),
        ),
        (
            "Recipients_PostRecipients",
            Method::POST,
            "/recipients",
            json!({"signers":[{"bulkSendV2Recipient":"true"}]}),
        ),
        (
            "CustomFields_PostCustomFields",
            Method::POST,
            "/custom_fields",
            json!({"listCustomFields":[{"name":"mailingListId"}]}),
        ),
    ] {
        let (_, v) = e.on_envelope((op, m), id, rest, &token, Some(&body)).await;
        assert_eq!(v["errorCode"], U, "{op} {v}");
    }
    assert_eq!(e.read_envelope(id).await.version, 1);
    for (name, method, path) in [
        (
            "BulkSendV2Batch_GetBulkSendBatches",
            Method::GET,
            "/bulk_send_batch",
        ),
        (
            "BulkSendV2Batch_GetBulkSendBatchStatus",
            Method::GET,
            "/bulk_send_batch/{bulkSendBatchId}",
        ),
        (
            "BulkSendV2Batch_PutBulkSendBatchStatus",
            Method::PUT,
            "/bulk_send_batch/{bulkSendBatchId}",
        ),
        (
            "BulkSendV2Batch_PutBulkSendBatchAction",
            Method::PUT,
            "/bulk_send_batch/{bulkSendBatchId}/{bulkAction}",
        ),
        (
            "BulkSendV2Envelopes_GetBulkSendBatchEnvelopes",
            Method::GET,
            "/bulk_send_batch/{bulkSendBatchId}/envelopes",
        ),
        (
            "BulkSendV2CRUD_GetBulkSendLists",
            Method::GET,
            "/bulk_send_lists",
        ),
        (
            "BulkSendV2CRUD_PostBulkSendList",
            Method::POST,
            "/bulk_send_lists",
        ),
        (
            "BulkSendV2CRUD_GetBulkSendList",
            Method::GET,
            "/bulk_send_lists/{bulkSendListId}",
        ),
        (
            "BulkSendV2CRUD_PutBulkSendList",
            Method::PUT,
            "/bulk_send_lists/{bulkSendListId}",
        ),
        (
            "BulkSendV2CRUD_DeleteBulkSendList",
            Method::DELETE,
            "/bulk_send_lists/{bulkSendListId}",
        ),
        (
            "BulkSendV2Send_PostBulkSendRequest",
            Method::POST,
            "/bulk_send_lists/{bulkSendListId}/send",
        ),
        (
            "BulkSendV2Test_PostBulkSendTestRequest",
            Method::POST,
            "/bulk_send_lists/{bulkSendListId}/test",
        ),
        (
            "NotificationDefaults_GetNotificationDefaults",
            Method::GET,
            "/settings/notification_defaults",
        ),
        (
            "NotificationDefaults_PutNotificationDefaults",
            Method::PUT,
            "/settings/notification_defaults",
        ),
    ]
    .iter()
    {
        let op = ROUTES
            .iter()
            .find(|(m, p, _)| m == method && p == path)
            .unwrap()
            .2;
        assert_eq!(op.operation_id(), *name);
        assert!(signxline_api::fields::refused_feature(b"{}", op).is_some());
        let path = path
            .split('/')
            .map(|s| if s.starts_with('{') { "1" } else { s })
            .collect::<Vec<_>>()
            .join("/");
        let body = json!({});
        let (status, _, v) = e
            .call(
                name,
                method.clone(),
                &account_path(e.a.id, &path),
                Some(&token),
                matches!(*method, Method::POST | Method::PUT).then_some(&body),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name} {v}");
        assert_eq!(v["errorCode"], U, "{name} {v}");
        if matches!(*method, Method::POST | Method::PUT) {
            let (_, _, bad) = e
                .call_bytes(
                    name,
                    method.clone(),
                    &account_path(e.a.id, &path),
                    Some(&token),
                    Some(("application/json".into(), b"{".to_vec())),
                )
                .await;
            assert_eq!(bad["errorCode"], "INVALID_REQUEST_BODY", "{name} {bad}");
        }
    }
}

async fn malformed_precedes_write() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for raw in [
        r#"{"notification":{"useAccountDefaults":true,"USEACCOUNTDEFAULTS":false}}"#,
        r#"{"workflow":{"status":true},"bad":}"#,
    ] {
        let (_, _, v) = e
            .call_bytes(
                CREATE,
                Method::POST,
                &account_path(e.a.id, "/envelopes"),
                Some(&token),
                Some(("application/json".into(), raw.as_bytes().to_vec())),
            )
            .await;
        assert_eq!(v["errorCode"], "INVALID_REQUEST_BODY");
    }
    assert_eq!(e.envelope_count().await, 0);
}

async fn delete_fields_echo() {
    delete_echo(true).await
}
async fn delete_recipients_echo() {
    delete_echo(false).await
}
async fn delete_echo(fields: bool) {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id=e.create_envelope(&token,&json!({"status":"created","emailSubject":"Draft","recipients":{"signers":[common::person(1,1)]},"customFields":{"textCustomFields":[{"fieldId":"5","name":"A"}]}})).await;
    let (op, path, body) = if fields {
        (
            "CustomFields_DeleteCustomFields",
            "/custom_fields",
            json!({"textCustomFields":[{"fieldId":"5","name":42}]}),
        )
    } else {
        (
            "Recipients_DeleteRecipients",
            "/recipients",
            json!({"signers":[{"recipientId":"1","deliveryMethod":"email","signingGroupName":"echo"}]}),
        )
    };
    let (status, v) = e
        .on_envelope((op, Method::DELETE), id, path, &token, Some(&body))
        .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(e.read_envelope(id).await.version, 2);
}

#[test]
fn active_operations() {
    use signxline_api::{fields::refused_feature, routes::Operation::*};
    for op in [
        NotificationGetEnvelopesEnvelopeIdNotification,
        NotificationPutEnvelopesEnvelopeIdNotification,
        RecipientsGetRecipientDocumentVisibility,
        RecipientsPutRecipientDocumentVisibility,
        RecipientsPutRecipientsDocumentVisibility,
    ] {
        assert_eq!(refused_feature(b"{}", op), None);
    }
}
