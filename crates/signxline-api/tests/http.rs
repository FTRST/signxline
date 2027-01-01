//! The REST router (Plan 1.3 Task 6; spec §6, §7; D-0131, D-0132): the
//! route table against the contract, the host check, the caller checks,
//! `Accounts_GetAccount`, the error model and the JSON body parser.

mod common;

use std::collections::BTreeSet;

use axum::body::{Body, to_bytes};
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use common::{OAUTH_HOST, account_path, env, error_code};
use serde::Deserialize;
use serde_json::{Value, json};
use signxline_api::{
    ALL_CODES, ApiConfig, ApiError, ApiJson, Caller, ContractType, ROUTES, RequestBody,
    de_str_or_num,
};
use signxline_oauth::AuthError;
use signxline_store::Builtin;
use tower::ServiceExt;

/// Path parameters filled in: a fresh GUID, `1`, or `en`.
fn fill(path: &str) -> String {
    let guid = uuid_like();
    path.replace("{envelopeId}", &guid)
        .replace("{logoType}", "email")
        .replace("{resourceContentType}", "email")
        .replace("{folderId}", &uuid_like())
        .replace("{documentId}", "1")
        .replace("{recipientId}", "1")
        .replace("{langCode}", "en")
        .replace("{pageNumber}", "1")
        .replace("{connectId}", "1")
        .replace("{bulkSendBatchId}", "1")
        .replace("{bulkSendListId}", "1")
        .replace("{workflowStepId}", "1")
        .replace("{bulkAction}", "1")
        .replace("{keyId}", "1")
        .replace("{customFieldId}", "1")
        .replace("{permissionProfileId}", "1")
        .replace("{groupId}", "1")
        .replace("{userId}", &uuid_like())
}

fn uuid_like() -> String {
    signxline_core::EnvelopeId::new().to_string()
}

/// Whether the method of a row carries a body in these tests.
fn has_body(method: &Method) -> bool {
    [Method::POST, Method::PUT, Method::DELETE].contains(method)
}

#[test]
fn routes_match_contract() {
    let contract = signxline_apitool::Contract::load(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../api/esignature.yaml"),
    )
    .unwrap();
    let ours: BTreeSet<(String, String, String)> = ROUTES
        .iter()
        .map(|(method, path, op)| {
            (
                method.as_str().to_owned(),
                format!("/v2.1/accounts/{{accountId}}{path}"),
                op.operation_id().to_owned(),
            )
        })
        .collect();
    let theirs: BTreeSet<(String, String, String)> = contract.operations().into_iter().collect();
    assert_eq!(ours, theirs);
    assert_eq!(ROUTES.len(), 173);
    // Each operation once.
    let ops: BTreeSet<&str> = ROUTES.iter().map(|(_, _, op)| op.operation_id()).collect();
    assert_eq!(ops.len(), 173);
}

#[tokio::test]
async fn every_route_is_served() {
    let e = env().await;
    // Only a registered key can open the console.
    let client = e.integration_key().await;
    let scopes = ["signature"];
    let token = e.token_for(&e.sender_a, e.a.id, &scopes, client).await;
    // Both report routes deliberately return 404 for a missing batch.
    let batch = signxline_store::BulkBatch {
        id: uuid::Uuid::new_v4(),
        owner: signxline_store::Owner {
            account: e.a.id,
            user: e.sender_a.id,
        },
        list: uuid::Uuid::new_v4(),
        source: signxline_core::EnvelopeId::new(),
        name: "Test".into(),
        submitted_at: 0,
    };
    let mut tx = e.store.begin().await.unwrap();
    let mut brand = signxline_store::Brand::new(common::t0());
    brand.name = "Test".into();
    let lock = tx.change_rights(e.a.id).await.unwrap();
    tx.save_brand(&lock, &brand).await.unwrap();
    let group = tx.everyone_group(e.a.id).await.unwrap();
    let profile = tx.profiles(e.a.id).await.unwrap()[0].id;
    tx.insert_batch(&batch).await.unwrap();
    tx.insert_copy(&batch, 1, signxline_core::EnvelopeId::new(), "{}")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let admin = e.token_a(&e.admin_a).await;
    let (status, _, _) = e
        .send_bytes(
            common::REST_HOST,
            Method::PUT,
            &account_path(e.a.id, &format!("/brands/{}/logos/email", brand.id.0)),
            Some(&admin),
            Some(("image/gif".into(), b"GIF89a\x01\0\x01\0\0\0\0".to_vec())),
        )
        .await;
    assert_eq!(status, 200);
    // A missing template is `404` too (D-0217): the template routes name a
    // real one.
    let (status, _, made) = e
        .call(
            "Templates_PostTemplates",
            Method::POST,
            &account_path(e.a.id, "/templates"),
            Some(&token),
            Some(&json!({"name": "T"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let template = made["templateId"].as_str().unwrap();
    let (_, _, made) = e
        .call(
            "SigningGroups_PostSigningGroups",
            Method::POST,
            &account_path(e.a.id, "/signing_groups"),
            Some(&admin),
            Some(&json!({"groups":[{"groupName":"Team"}]})),
        )
        .await;
    let team = made["groups"][0]["signingGroupId"].as_str().unwrap();
    for (method, path, op) in ROUTES {
        let uri = account_path(
            e.a.id,
            &fill(
                &path
                    .replace("{signingGroupId}", team)
                    .replace("{brandId}", &brand.id.0.to_string())
                    .replace("{templateId}", template)
                    .replace("{bulkSendBatchId}", &batch.id.to_string())
                    .replace("{userId}", &e.admin_a.id.to_string())
                    .replace("{groupId}", &group.to_string())
                    .replace("{permissionProfileId}", &profile.to_string()),
            ),
        );
        let body = has_body(method).then(|| json!({}));
        let (status, _, value) = e
            .call(
                op.operation_id(),
                method.clone(),
                &uri,
                Some(&token),
                body.as_ref(),
            )
            .await;
        assert_ne!(status, StatusCode::NOT_FOUND, "{method} {path}: {value}");
        assert_ne!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path}: {value}"
        );
        // Reached the handler: the caller checks passed.
        assert_ne!(status, StatusCode::UNAUTHORIZED, "{method} {path}: {value}");
    }
}

#[tokio::test]
async fn unknown_path_is_resource_not_found() {
    let e = env().await;
    for path in [
        account_path(e.a.id, "/nope"),
        "/restapi/nope".to_owned(),
        "/restapi".to_owned(),
        "/restapi/v2.1/accounts".to_owned(),
    ] {
        let (status, headers, body) = e
            .call("Accounts_GetAccount", Method::GET, &path, None, None)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(error_code(&body), "RESOURCE_NOT_FOUND", "{path}: {body}");
        assert_eq!(
            headers.get(header::CONTENT_TYPE).unwrap(),
            "application/json",
            "{path}"
        );
    }
}

#[tokio::test]
async fn wrong_method_is_405() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let (status, headers, body) = e
        .call(
            "Accounts_GetAccount",
            Method::DELETE,
            &account_path(e.a.id, ""),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body, Value::Null);
    assert!(headers.get(header::ALLOW).is_some());
}

#[tokio::test]
async fn restapi_on_other_host_is_404() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for host in [OAUTH_HOST, "other.example"] {
        let mut requests: Vec<(Method, String)> = ROUTES
            .iter()
            .map(|(method, path, _)| (method.clone(), account_path(e.a.id, &fill(path))))
            .collect();
        requests.push((Method::GET, account_path(e.a.id, "/nope")));
        requests.push((Method::DELETE, account_path(e.a.id, "")));
        for (method, path) in requests {
            let body = has_body(&method).then(|| json!({}));
            let (status, headers, bytes) = e
                .send(host, method.clone(), &path, Some(&token), body.as_ref())
                .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{host} {method} {path}");
            assert!(bytes.is_empty(), "{host} {method} {path}");
            assert!(
                headers.get(header::ALLOW).is_none(),
                "{host} {method} {path}"
            );
        }
    }
}

#[tokio::test]
async fn token_without_signature_is_401() {
    let e = env().await;
    let cases: [&[&str]; 3] = [&["impersonation"], &["extended"], &[]];
    for scopes in cases {
        let token = e.token(&e.sender_a, e.a.id, scopes).await;
        let (status, headers, body) = e
            .call(
                "Accounts_GetAccount",
                Method::GET,
                &account_path(e.a.id, ""),
                Some(&token),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{scopes:?}");
        assert_eq!(
            error_code(&body),
            "USER_AUTHENTICATION_FAILED",
            "{scopes:?}"
        );
        assert!(
            headers.get(header::WWW_AUTHENTICATE).is_none(),
            "{scopes:?}"
        );
    }
}

#[tokio::test]
async fn other_account_path_is_401_with_body() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for account in [e.b.id.to_string(), uuid_like(), "not-a-guid".to_owned()] {
        let (status, _, body) = e
            .call(
                "Accounts_GetAccount",
                Method::GET,
                &format!("/restapi/v2.1/accounts/{account}"),
                Some(&token),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{account}");
        assert_eq!(error_code(&body), "USER_AUTHENTICATION_FAILED", "{account}");
    }
}

#[tokio::test]
async fn missing_token_keeps_plan_1_2_answer() {
    let e = env().await;
    let plan_1_2 = AuthError::MissingToken.into_response();
    let expected = plan_1_2.headers().get(header::WWW_AUTHENTICATE).cloned();
    assert!(expected.is_some());
    let invalid = AuthError::InvalidToken.into_response();
    let expected_invalid = invalid.headers().get(header::WWW_AUTHENTICATE).cloned();
    for (method, path, _) in ROUTES {
        let uri = account_path(e.a.id, &fill(path));
        let (status, headers, bytes) = e
            .send(common::REST_HOST, method.clone(), &uri, None, None)
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        assert!(bytes.is_empty(), "{method} {path}");
        assert_eq!(
            headers.get(header::WWW_AUTHENTICATE),
            expected.as_ref(),
            "{method} {path}"
        );
    }
    // An invalid token keeps Plan 1.2's answer too.
    let (status, headers, bytes) = e
        .send(
            common::REST_HOST,
            Method::GET,
            &account_path(e.a.id, ""),
            Some("not.a.token"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(bytes.is_empty());
    assert_eq!(
        headers.get(header::WWW_AUTHENTICATE),
        expected_invalid.as_ref()
    );
}

#[tokio::test]
async fn get_account_minimal_fields() {
    let e = env().await;
    for user in [&e.admin_a, &e.sender_a] {
        let token = e.token_a(user).await;
        let (status, _, body) = e
            .call(
                "Accounts_GetAccount",
                Method::GET,
                &account_path(e.a.id, ""),
                Some(&token),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let keys: BTreeSet<&str> = body
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            BTreeSet::from(["accountIdGuid", "accountName", "createdDate"])
        );
        assert_eq!(body["accountIdGuid"], e.a.id.to_string());
        assert_eq!(body["accountName"], "Account A");
        assert_eq!(body["createdDate"], "2023-11-14T22:13:20Z");
    }
}

/// The viewer of [`Caller`]: the user, and `admin` from the membership's
/// role (spec §7.3).
#[tokio::test]
async fn caller_viewer_admin_from_role() {
    let e = env().await;
    let probe = Router::new()
        .route(
            "/restapi/v2.1/accounts/{accountId}/probe",
            get(|c: Caller| async move {
                Json(json!({
                    "user": c.viewer.actor.to_string(),
                    "admin": c.viewer.is_admin(),
                    "account": c.account.id.to_string(),
                }))
            }),
        )
        .with_state(e.api.clone());
    // A sender in A who is an admin of B: admin of B gives nothing in A.
    let mixed = e.add_user("Mixed", "mixed@example.test").await;
    e.add_member(mixed.id, e.a.id, Builtin::Sender).await;
    e.add_member(mixed.id, e.b.id, Builtin::Admin).await;
    for (user, admin) in [(&e.admin_a, true), (&e.sender_a, false), (&mixed, false)] {
        let token = e.token_a(user).await;
        let req = Request::get(account_path(e.a.id, "/probe"))
            .extension(signxline_api::Operation::AccountsGetAccount)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let res = probe.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 1 << 20).await.unwrap()).unwrap();
        assert_eq!(
            body,
            json!({
                "user": user.id.to_string(),
                "admin": admin,
                "account": e.a.id.to_string(),
            })
        );
    }
}

/// Lists every variant; a variant added to `ApiError` without a line here
/// does not compile.
fn listed(e: &ApiError) {
    match e {
        ApiError::EnvelopeDoesNotExist
        | ApiError::TemplateDoesNotExist
        | ApiError::EnvelopeInvalidStatus
        | ApiError::EnvelopeCannotVoidInvalidState
        | ApiError::InvalidRequestParameter
        | ApiError::InvalidSetting(_)
        | ApiError::InvalidRecipientId { .. }
        | ApiError::InvalidEmailAddressForRecipient { .. }
        | ApiError::InvalidUserNameForRecipient { .. }
        | ApiError::EnvelopeHasDuplicateRecipients
        | ApiError::ValueOfOtherViewers { .. }
        | ApiError::DocumentDoesNotExist { .. }
        | ApiError::DocumentUploadNotAllowed
        | ApiError::UnknownEnvelopeRecipient { .. }
        | ApiError::NoSuchPerson
        | ApiError::RecipientNotInSequence
        | ApiError::AccountNotAuthorizedForEnvelope
        | ApiError::RecipientUpdateFailed
        | ApiError::NoDocumentReceived { .. }
        | ApiError::UnableToLoadDocument { .. }
        | ApiError::PdfValidationFailed { .. }
        | ApiError::FieldDoesNotFit { .. }
        | ApiError::UserAuthenticationFailed
        | ApiError::UserLacksPermissions
        | ApiError::AccountLacksPermissions { .. }
        | ApiError::UserNotFound
        | ApiError::ResourceNotFound
        | ApiError::InvalidRequestBody { .. }
        | ApiError::UnsupportedMediaType
        | ApiError::VoidedReasonRequired
        | ApiError::DuplicateDocumentId { .. }
        | ApiError::EnvelopeIsIncomplete
        | ApiError::RequiredFieldEmpty { .. }
        | ApiError::FolderDoesNotExist
        | ApiError::CustomFieldDoesNotExist { .. }
        | ApiError::UnsupportedFileType
        | ApiError::RequestTooLarge
        | ApiError::BulkSendAccountHasTooManyQueuedEnvelopes
        | ApiError::BulkSendTabLabelDoesNotExistInEnvelope
        | ApiError::BulkSendRecipientIdDoesNotExistInEnvelope
        | ApiError::BulkSendEnvelopeListContainsNoCopies
        | ApiError::BulkSendEnvelopeNotInSendableState
        | ApiError::BulkSendListNotFound
        | ApiError::BulkSendEnvelopeNotFound
        | ApiError::BulkSendEmailAddressNotValid
        | ApiError::BulkSendPhoneNumberRequired
        | ApiError::BulkSendPhoneNumberInvalid
        | ApiError::BulkSendInvalidIdCheck
        | ApiError::BulkSendRecipientIdsMustBeUnique
        | ApiError::BulkSendMaxCopiesExceeded
        | ApiError::WorkflowUpdateNotAllowed
        | ApiError::UnsupportedOption(_)
        | ApiError::NotImplementedInThisRelease { .. }
        | ApiError::AnchorTagProcessingFailure { .. }
        | ApiError::PageImageNotFound
        | ApiError::AnchorTabStringNotFound { .. }
        | ApiError::TabDoesNotExist { .. }
        | ApiError::InvalidParameterAt { .. }
        | ApiError::SourceRefused { .. }
        | ApiError::RevisionRequired
        | ApiError::ReceiptConflict
        | ApiError::RevisionChanged
        | ApiError::ReviewChanged
        | ApiError::Busy
        | ApiError::Unprintable(_)
        | ApiError::Internal => {}
    }
}

#[tokio::test]
async fn error_codes_listed() {
    let bad = StatusCode::BAD_REQUEST;
    let cases = [
        (
            ApiError::EnvelopeDoesNotExist,
            "ENVELOPE_DOES_NOT_EXIST",
            bad,
        ),
        (
            ApiError::TemplateDoesNotExist,
            "TEMPLATE_DOES_NOT_EXIST",
            StatusCode::NOT_FOUND,
        ),
        (
            ApiError::EnvelopeInvalidStatus,
            "ENVELOPE_INVALID_STATUS",
            bad,
        ),
        (
            ApiError::EnvelopeCannotVoidInvalidState,
            "ENVELOPE_CANNOT_VOID_INVALID_STATE",
            bad,
        ),
        (
            ApiError::InvalidSetting("settings.startingScreen".into()),
            "INVALID_REQUEST_PARAMETER",
            bad,
        ),
        (
            ApiError::InvalidRequestParameter,
            "INVALID_REQUEST_PARAMETER",
            bad,
        ),
        (
            ApiError::InvalidRecipientId {
                recipient_id: "x7".to_owned(),
            },
            "INVALID_RECIPIENT_ID",
            bad,
        ),
        (
            ApiError::InvalidEmailAddressForRecipient {
                recipient_id: "2".to_owned(),
            },
            "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT",
            bad,
        ),
        (
            ApiError::InvalidUserNameForRecipient {
                recipient_id: "3".to_owned(),
            },
            "INVALID_USERNAME_FOR_RECIPIENT",
            bad,
        ),
        (
            ApiError::EnvelopeHasDuplicateRecipients,
            "ENVELOPE_HAS_DUPLICATE_RECIPIENTS",
            bad,
        ),
        (
            ApiError::ValueOfOtherViewers { document_id: 4 },
            "INVALID_REQUEST_PARAMETER",
            bad,
        ),
        (
            ApiError::DocumentDoesNotExist { document_id: 4 },
            "DOCUMENT_DOES_NOT_EXIST",
            bad,
        ),
        (
            ApiError::DocumentUploadNotAllowed,
            "DOCUMENT_UPLOAD_NOT_ALLOWED",
            bad,
        ),
        (
            ApiError::UnknownEnvelopeRecipient {
                recipient_id: "3".to_owned(),
            },
            "UNKNOWN_ENVELOPE_RECIPIENT",
            bad,
        ),
        (ApiError::NoSuchPerson, "UNKNOWN_ENVELOPE_RECIPIENT", bad),
        (
            ApiError::RecipientNotInSequence,
            "RECIPIENT_NOT_IN_SEQUENCE",
            bad,
        ),
        (
            ApiError::AccountNotAuthorizedForEnvelope,
            "ACCOUNT_NOT_AUTHORIZED_FOR_ENVELOPE",
            bad,
        ),
        (
            ApiError::RecipientUpdateFailed,
            "RECIPIENT_UPDATE_FAILED",
            bad,
        ),
        (
            ApiError::NoDocumentReceived { document_id: 5 },
            "NO_DOCUMENT_RECEIVED",
            bad,
        ),
        (
            ApiError::UnableToLoadDocument { document_id: 6 },
            "UNABLE_TO_LOAD_DOCUMENT",
            bad,
        ),
        (
            ApiError::PdfValidationFailed { document_id: 7 },
            "PDF_VALIDATION_FAILED",
            bad,
        ),
        (
            ApiError::UserAuthenticationFailed,
            "USER_AUTHENTICATION_FAILED",
            StatusCode::UNAUTHORIZED,
        ),
        (
            ApiError::AccountLacksPermissions {
                setting: "allowBulkSend",
            },
            "ACCOUNT_LACKS_PERMISSIONS",
            StatusCode::BAD_REQUEST,
        ),
        (
            ApiError::UserLacksPermissions,
            "USER_LACKS_PERMISSIONS",
            StatusCode::FORBIDDEN,
        ),
        (
            ApiError::UserNotFound,
            "USER_NOT_FOUND",
            StatusCode::BAD_REQUEST,
        ),
        (
            ApiError::ResourceNotFound,
            "RESOURCE_NOT_FOUND",
            StatusCode::NOT_FOUND,
        ),
        (
            ApiError::InvalidRequestBody {
                path: Some("recipients.signers[0].routingOrder".to_owned()),
            },
            "INVALID_REQUEST_BODY",
            bad,
        ),
        (
            ApiError::InvalidRequestBody { path: None },
            "INVALID_REQUEST_BODY",
            bad,
        ),
        (
            ApiError::UnsupportedMediaType,
            "INVALID_REQUEST_BODY",
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (
            ApiError::VoidedReasonRequired,
            "VOIDED_REASON_REQUIRED",
            bad,
        ),
        (
            ApiError::DuplicateDocumentId { document_id: 8 },
            "DUPLICATE_DOCUMENT_ID",
            bad,
        ),
        (
            ApiError::EnvelopeIsIncomplete,
            "ENVELOPE_IS_INCOMPLETE",
            bad,
        ),
        (
            ApiError::RequiredFieldEmpty { field_id: 9 },
            "ENVELOPE_IS_INCOMPLETE",
            bad,
        ),
        (ApiError::FolderDoesNotExist, "FOLDER_DOES_NOT_EXIST", bad),
        (
            ApiError::CustomFieldDoesNotExist {
                field_id: "9".to_owned(),
            },
            "CUSTOM_FIELD_DOES_NOT_EXIST",
            bad,
        ),
        (ApiError::UnsupportedFileType, "UNSUPPORTED_FILE_TYPE", bad),
        (
            ApiError::RequestTooLarge,
            "REQUEST_TOO_LARGE",
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        (
            ApiError::BulkSendAccountHasTooManyQueuedEnvelopes,
            "BULK_SEND_ACCOUNT_HAS_TOO_MANY_QUEUED_ENVELOPES",
            bad,
        ),
        (
            ApiError::BulkSendTabLabelDoesNotExistInEnvelope,
            "BULK_SEND_TAB_LABEL_DOES_NOT_EXIST_IN_ENVELOPE",
            bad,
        ),
        (
            ApiError::BulkSendRecipientIdDoesNotExistInEnvelope,
            "BULK_SEND_RECIPIENT_ID_DOES_NOT_EXIST_IN_ENVELOPE",
            bad,
        ),
        (
            ApiError::BulkSendEnvelopeListContainsNoCopies,
            "BULK_SEND_ENVELOPE_LIST_CONTAINS_NO_COPIES",
            bad,
        ),
        (
            ApiError::BulkSendEnvelopeNotInSendableState,
            "BULK_SEND_ENVELOPE_NOT_IN_SENDABLE_STATE",
            bad,
        ),
        (
            ApiError::BulkSendListNotFound,
            "BULK_SEND_LIST_NOT_FOUND",
            bad,
        ),
        (
            ApiError::BulkSendEnvelopeNotFound,
            "BULK_SEND_ENVELOPE_NOT_FOUND",
            bad,
        ),
        (
            ApiError::BulkSendEmailAddressNotValid,
            "BULK_SEND_EMAIL_ADDRESS_NOT_VALID",
            bad,
        ),
        (
            ApiError::BulkSendPhoneNumberRequired,
            "BULK_SEND_PHONE_NUMBER_REQURED_FOR_SMS_AUTH",
            bad,
        ),
        (
            ApiError::BulkSendPhoneNumberInvalid,
            "BULK_SEND_PHONE_NUMBER_INVALID_FOR_SMS_AUTH",
            bad,
        ),
        (
            ApiError::BulkSendInvalidIdCheck,
            "BULK_SEND_INVALID_ID_CHECK_CONFIGURATION",
            bad,
        ),
        (
            ApiError::BulkSendRecipientIdsMustBeUnique,
            "BULK_SEND_RECIPIENT_IDS_MUST_BE_UNIQUE",
            bad,
        ),
        (
            ApiError::BulkSendMaxCopiesExceeded,
            "BULK_SEND_MAX_COPIES_EXCEEDED",
            bad,
        ),
        (
            ApiError::WorkflowUpdateNotAllowed,
            "WORKFLOW_UPDATE_NOT_ALLOWED",
            bad,
        ),
        (
            ApiError::UnsupportedOption("order_by".into()),
            "NOT_IMPLEMENTED_IN_THIS_RELEASE",
            bad,
        ),
        (
            ApiError::NotImplementedInThisRelease {
                field: "templateId",
            },
            "NOT_IMPLEMENTED_IN_THIS_RELEASE",
            bad,
        ),
        (
            ApiError::AnchorTagProcessingFailure { document_id: 2 },
            "ANCHOR_TAG_PROCESSING_FAILURE",
            bad,
        ),
        (ApiError::PageImageNotFound, "PAGE_IMAGE_NOT_FOUND", bad),
        (
            ApiError::AnchorTabStringNotFound { document_id: 1 },
            "ANCHOR_TAB_STRING_NOT_FOUND",
            bad,
        ),
        (
            ApiError::TabDoesNotExist {
                path: "textTabs[2]".to_owned(),
            },
            "TAB_DOES_NOT_EXIST",
            bad,
        ),
        (
            ApiError::InvalidParameterAt {
                path: "radioGroupTabs[0].value".to_owned(),
            },
            "INVALID_REQUEST_PARAMETER",
            bad,
        ),
    ];
    let distinct: BTreeSet<&str> = ALL_CODES.iter().copied().collect();
    assert_eq!(ALL_CODES.len(), 50);
    assert_eq!(distinct.len(), 50);
    let mut seen = BTreeSet::new();
    for (error, code, status) in cases {
        listed(&error);
        assert_eq!(error.code(), code, "{error:?}");
        assert_eq!(error.status(), status, "{error:?}");
        assert!(distinct.contains(code), "{code} is not in ALL_CODES");
        seen.insert(code);
        let message = error.message();
        let res = error.clone().into_response();
        assert_eq!(res.status(), status, "{error:?}");
        assert_eq!(
            res.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/json",
            "{error:?}"
        );
        let body: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 1 << 20).await.unwrap()).unwrap();
        assert_eq!(body, json!({"errorCode": code, "message": message}));
    }
    assert_eq!(seen, distinct, "a code of ALL_CODES has no variant listed");

    // Console preconditions are private to the browser API.
    for (error, status) in [
        (ApiError::RevisionRequired, 428),
        (ApiError::ReceiptConflict, 409),
        (ApiError::RevisionChanged, 412),
        (ApiError::ReviewChanged, 409),
    ] {
        listed(&error);
        assert!(!distinct.contains(error.code()));
        assert_eq!(error.into_response().status(), status);
    }

    // A server fault: 500 with an empty body, and a code that is never sent.
    listed(&ApiError::Internal);
    assert_eq!(
        ApiError::Internal.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(!distinct.contains(ApiError::Internal.code()));
    let res = ApiError::Internal.into_response();
    assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(res.headers().get(header::CONTENT_TYPE).is_none());
    assert!(to_bytes(res.into_body(), 1 << 20).await.unwrap().is_empty());

    // No free worker slot: 503, when to try again, and no body.
    listed(&ApiError::Busy);
    let res = ApiError::Busy.into_response();
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(res.headers().get(header::RETRY_AFTER).unwrap(), "5");
    assert!(res.headers().get(header::CONTENT_TYPE).is_none());
    assert!(to_bytes(res.into_body(), 1 << 20).await.unwrap().is_empty());
}

// ------------------------------------------------------- JSON request bodies

/// A body with the shape of an envelope definition's fields that matter
/// here.
#[derive(Deserialize)]
struct Probe {
    documents: Vec<ProbeDocument>,
    recipients: ProbeRecipients,
}

impl RequestBody for Probe {
    const CONTRACT: ContractType = ContractType::EnvelopeDefinition;
}

#[derive(Deserialize)]
struct ProbeDocument {
    #[serde(rename = "documentBase64")]
    document_base64: String,
}

#[derive(Deserialize)]
struct ProbeRecipients {
    signers: Vec<ProbeSigner>,
}

#[derive(Deserialize)]
struct ProbeSigner {
    #[serde(rename = "accessCode")]
    access_code: String,
    #[serde(rename = "routingOrder", deserialize_with = "de_str_or_num")]
    routing_order: String,
}

/// Answers the routing orders, comma-separated, after the lengths of the
/// documents and access codes (so every field is read).
async fn probe(ApiJson(p): ApiJson<Probe>) -> String {
    let docs: usize = p.documents.iter().map(|d| d.document_base64.len()).sum();
    let codes: usize = p
        .recipients
        .signers
        .iter()
        .map(|s| s.access_code.len())
        .sum();
    let orders: Vec<&str> = p
        .recipients
        .signers
        .iter()
        .map(|s| s.routing_order.as_str())
        .collect();
    format!("{docs}:{codes}:{}", orders.join(","))
}

fn probe_router(config: &ApiConfig) -> Router {
    Router::new()
        .route("/probe", post(probe))
        .layer(DefaultBodyLimit::max(config.body_limit()))
}

/// Posts `body` to the probe with `content_type` when given.
async fn post_probe(
    app: &Router,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> (StatusCode, HeaderMap, String) {
    let mut req = Request::post("/probe");
    if let Some(content_type) = content_type {
        req = req.header(header::CONTENT_TYPE, content_type);
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (status, headers, String::from_utf8(bytes.to_vec()).unwrap())
}

fn valid_body() -> Vec<u8> {
    serde_json::to_vec(&json!({
        "documents": [{"documentBase64": "JVBERi0="}],
        "recipients": {"signers": [{"accessCode": "abc", "routingOrder": "1"}]},
    }))
    .unwrap()
}

fn assert_error(res: &(StatusCode, HeaderMap, String), status: StatusCode, code: &str) {
    assert_eq!(res.0, status, "{}", res.2);
    assert_eq!(
        res.1.get(header::CONTENT_TYPE).unwrap(),
        "application/json",
        "{}",
        res.2
    );
    let body: Value = serde_json::from_str(&res.2).unwrap();
    assert_eq!(body["errorCode"], code, "{}", res.2);
}

#[tokio::test]
async fn wrong_content_type_is_415() {
    let app = probe_router(&ApiConfig::default());
    for content_type in [
        Some("text/plain"),
        None,
        Some("application/x-www-form-urlencoded"),
        Some("application/jsonx"),
        Some("multipart/form-data; boundary=x"),
    ] {
        let res = post_probe(&app, content_type, valid_body()).await;
        assert_error(
            &res,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "INVALID_REQUEST_BODY",
        );
    }
    for content_type in [
        "application/json",
        "Application/JSON",
        "application/json; charset=utf-8",
    ] {
        let res = post_probe(&app, Some(content_type), valid_body()).await;
        assert_eq!(res.0, StatusCode::OK, "{content_type}: {}", res.2);
        assert_eq!(res.2, "8:3:1");
    }
}

/// A value only the test sends, so that finding it means it leaked.
const MARKER: &str = "987654321123";

/// The log `tracing-test` captured in this test binary, every test's.
fn captured_log() -> String {
    let buf = tracing_test::internal::global_buf()
        .lock()
        .expect("the log buffer")
        .clone();
    String::from_utf8_lossy(&buf).into_owned()
}

#[tokio::test]
#[tracing_test::traced_test]
async fn bad_json_is_invalid_request_body() {
    let app = probe_router(&ApiConfig::default());
    let ct = Some("application/json");

    // A syntax error, and trailing data: no path.
    let broken: [&[u8]; 3] = [
        b"{",
        b"",
        b"{\"documents\": [], \"recipients\": {\"signers\": []}} x",
    ];
    for body in broken {
        let res = post_probe(&app, ct, body.to_vec()).await;
        assert_error(&res, StatusCode::BAD_REQUEST, "INVALID_REQUEST_BODY");
        let body: Value = serde_json::from_str(&res.2).unwrap();
        assert!(
            !body["message"].as_str().unwrap().contains(':'),
            "{}",
            res.2
        );
    }

    // A document's content and an access code sent as numbers: the path,
    // never the value.
    let marker: u64 = MARKER.parse().unwrap();
    for (body, path) in [
        (
            json!({
                "documents": [{"documentBase64": marker}],
                "recipients": {"signers": []},
            }),
            "documents[0].documentBase64",
        ),
        (
            json!({
                "documents": [],
                "recipients": {"signers": [{"accessCode": marker, "routingOrder": "1"}]},
            }),
            "recipients.signers[0].accessCode",
        ),
    ] {
        let res = post_probe(&app, ct, serde_json::to_vec(&body).unwrap()).await;
        assert_error(&res, StatusCode::BAD_REQUEST, "INVALID_REQUEST_BODY");
        assert!(!res.2.contains(MARKER), "the answer holds the value");
        let body: Value = serde_json::from_str(&res.2).unwrap();
        assert!(
            body["message"].as_str().unwrap().ends_with(path),
            "{}",
            res.2
        );
    }

    // A routing order may be a number or a string; a float is refused.
    let body = json!({
        "documents": [],
        "recipients": {"signers": [
            {"accessCode": "", "routingOrder": 2},
            {"accessCode": "", "routingOrder": "3"},
        ]},
    });
    let res = post_probe(&app, ct, serde_json::to_vec(&body).unwrap()).await;
    assert_eq!(res.0, StatusCode::OK, "{}", res.2);
    assert_eq!(res.2, "0:0:2,3");
    let body = json!({
        "documents": [],
        "recipients": {"signers": [{"accessCode": "", "routingOrder": 2.5}]},
    });
    let res = post_probe(&app, ct, serde_json::to_vec(&body).unwrap()).await;
    assert_error(&res, StatusCode::BAD_REQUEST, "INVALID_REQUEST_BODY");
    assert!(
        res.2.contains("recipients.signers[0].routingOrder"),
        "{}",
        res.2
    );
    assert!(!res.2.contains("2.5"), "{}", res.2);

    // A syntax error inside a field the caller named: the name is the
    // caller's text, so the message gives no path at all.
    let body = format!("{{\"documents\": [], \"x{MARKER}\": [1,}}");
    let res = post_probe(&app, ct, body.into_bytes()).await;
    assert_error(&res, StatusCode::BAD_REQUEST, "INVALID_REQUEST_BODY");
    assert!(!res.2.contains(MARKER), "the answer holds the name");
    let body: Value = serde_json::from_str(&res.2).unwrap();
    assert!(
        !body["message"].as_str().unwrap().contains(':'),
        "{}",
        res.2
    );

    // The refusals were logged, without the value.
    assert!(logs_contain("request body refused"));
    assert!(!logs_contain(MARKER));
    assert!(!captured_log().contains(MARKER), "the log holds the value");
}

#[tokio::test]
async fn oversized_body_is_413_with_code() {
    let config = ApiConfig {
        envelope_max_bytes: 3000,
        document_max_bytes: 1000,
        ..ApiConfig::default()
    };
    let limit = config.body_limit();
    assert_eq!(limit, 1_052_576);
    let app = probe_router(&config);

    // A valid body of exactly `len` bytes, padded in the document.
    let body_of = |len: usize| {
        let head = br#"{"documents":[{"documentBase64":""#;
        let tail = br#""}],"recipients":{"signers":[]}}"#;
        let mut body = head.to_vec();
        body.resize(len - tail.len(), b'A');
        body.extend_from_slice(tail);
        assert_eq!(body.len(), len);
        body
    };
    let res = post_probe(&app, Some("application/json"), body_of(limit + 1)).await;
    assert_error(&res, StatusCode::PAYLOAD_TOO_LARGE, "REQUEST_TOO_LARGE");
    // At the limit, and under it: accepted.
    for len in [limit, limit - 1] {
        let res = post_probe(&app, Some("application/json"), body_of(len)).await;
        assert_eq!(res.0, StatusCode::OK, "{len}");
    }
}
