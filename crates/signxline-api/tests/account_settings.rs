//! The account's settings (Plan 3.5 spec §3, §6, §8): what is shown, who may
//! read and change it, what is refused, and the record of each change.

mod common;

use axum::http::{Method, StatusCode};
use common::{
    Env, account_path, assert_code, env, env_built, error_code, on_both_databases, on_postgres,
};
use serde_json::{Map, Value, json};
use signxline_api::{ApiConfig, ContractType};
use signxline_store::Role;

const GET: &str = "Settings_GetSettings";
const GET_TABS: &str = "TabSettings_GetTabSettings";
const NOT_IMPLEMENTED: &str = "NOT_IMPLEMENTED_IN_THIS_RELEASE";

on_both_databases! {
    defaults_are_todays,
    facts_of_the_server_show,
    members_read,
}

// ----------------------------------------------------------------- helpers

/// `GET /settings`, which must answer `200`: the body.
async fn read(e: &Env, token: &str) -> Value {
    let path = account_path(e.a.id, "/settings");
    let (status, _, body) = e.call(GET, Method::GET, &path, Some(token), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// `GET /settings/tabs`, which must answer `200`: the body.
async fn read_tabs(e: &Env, token: &str) -> Value {
    let path = account_path(e.a.id, "/settings/tabs");
    let (status, _, body) = e
        .call(GET_TABS, Method::GET, &path, Some(token), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// `settings` without its `…Metadata` objects, at any depth.
fn values(settings: &Value) -> Value {
    let object = settings.as_object().unwrap().iter();
    let kept = object.filter(|(name, _)| !name.ends_with("Metadata"));
    kept.map(|(name, value)| {
        let value = if value.is_object() {
            values(value)
        } else {
            value.clone()
        };
        (name.clone(), value)
    })
    .collect::<Map<_, _>>()
    .into()
}

/// The `rights` of every `…Metadata` object, at any depth, by its name.
fn rights(settings: &Value) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for (name, value) in settings.as_object().unwrap() {
        if name.ends_with("Metadata") {
            let rights = value["rights"].as_str().unwrap().to_owned();
            found.push((name.clone(), rights));
        } else if value.is_object() {
            found.extend(rights(value));
        }
    }
    found
}

/// The values of a new account (spec §3.2, §3.3, §6).
fn defaults() -> Value {
    json!({
        "signDateFormat": "MM/dd/yyyy",
        "accountNotification": {
            "expirations": {
                "expireEnabled": "true",
                "expireAfter": "120",
                "expireWarn": "0",
            },
            "reminders": {
                "reminderEnabled": "false",
                "reminderDelay": "0",
                "reminderFrequency": "0",
            },
            "userOverrideEnabled": "true",
        },
        "envelopeStampingDefaultValue": "false",
        "accessCodeFormat": {
            "formatRequired": "false",
            "minimumLength": "0",
            "letterRequired": "false",
            "numberRequired": "false",
            "specialCharacterRequired": "false",
        },
        "allowBulkSend": "true",
        "inSessionEnabled": "true",
        "tabAccountSettings": {
            "textTabsEnabled": "true",
            "checkboxTabsEnabled": "true",
            "radioTabsEnabled": "true",
            "listTabsEnabled": "true",
            "noteTabsEnabled": "true",
            "numericalTabsEnabled": "true",
            "tabDataLabelEnabled": "true",
            "tabLockingEnabled": "true",
            "tabTextFormattingEnabled": "true",
            "dataFieldSizeEnabled": "true",
            "allowTabOrder": "false",
            "approveDeclineTabsEnabled": "false",
            "calculatedFieldsEnabled": "false",
            "dataFieldRegexEnabled": "false",
            "drawTabsEnabled": "false",
            "prefillTabsEnabled": "false",
            "savingCustomTabsEnabled": "false",
            "sharedCustomTabsEnabled": "false",
        },
        "usesAPI": "true",
        "enableSequentialSigningAPI": "true",
        "allowEnvelopeCustomFields": "true",
        "allowReminders": "true",
        "allowScheduledSending": "true",
        "allowDelayedRouting": "true",
        "allowAdvancedRecipientRoutingConditional": "true",
        "specifyDocumentVisibility": "true",
        "inPersonSigningEnabled": "true",
        "sendToCertifiedDeliveryEnabled": "true",
        "envelopeIntegrationEnabled": "true",
        "allowDataDownload": "true",
        "requireDeclineReason": "true",
        "enableEnvelopeStampingByAccountAdmin": "true",
        "attachCompletedEnvelope": "false",
        "require21CFRpt11Compliance": "false",
        "singleSignOnEnabled": "false",
        "signTimeShowAmPm": "false",
        "signTimeFormat": "none",
        "documentConversionRestrictions": "no_restrictions",
        "accountName": "Account A",
        "signingSessionTimeout": "20",
        "bulkSendMaxCopiesInBatch": "1000",
        "bulkSendMaxUnprocessedEnvelopesCount": "2000",
    })
}

// ------------------------------------------------------------------- reads

async fn defaults_are_todays() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    let settings = read(&e, &token).await;
    assert_eq!(values(&settings), defaults());
    assert_eq!(
        read_tabs(&e, &token).await,
        settings["tabAccountSettings"],
        "the same data in both places"
    );
    // Each value of the top level has its metadata where the contract has one.
    let fields = ContractType::AccountSettingsInformation.fields();
    for name in defaults().as_object().unwrap().keys() {
        let metadata = format!("{name}Metadata");
        let known = fields.iter().any(|(field, _)| *field == metadata);
        assert_eq!(settings.get(&metadata).is_some(), known, "{metadata}");
    }
    assert_eq!(
        settings["signDateFormatMetadata"]["options"],
        json!([
            "MM/dd/yyyy",
            "MM-dd-yyyy",
            "dd-MM-yyyy",
            "dd.MM.yyyy",
            "yyyy-MM-dd",
            "yyyy/MM/dd"
        ])
    );
    let tabs = &settings["tabAccountSettings"];
    assert_eq!(tabs["checkBoxTabsMetadata"], json!({"rights": "read_only"}));
}

async fn facts_of_the_server_show() {
    let config = ApiConfig {
        default_expiry_days: 0,
        ..ApiConfig::default()
    };
    let e = env_built(config, |state| {
        state.session_idle = std::time::Duration::from_secs(45 * 60);
    })
    .await;
    let mut tx = e.store.begin().await.unwrap();
    let mut dates = tx.account_dates(e.a.id).await.unwrap();
    // Only the operator can set this one.
    dates.date_format = "dd/MM/yyyy".to_owned();
    tx.set_account_dates(e.a.id, &dates).await.unwrap();
    tx.commit().await.unwrap();

    let settings = read(&e, &e.token_a(&e.sender_a).await).await;
    assert_eq!(settings["signDateFormat"], "dd/MM/yyyy");
    assert_eq!(settings["signingSessionTimeout"], "45");
    let expiry = &settings["accountNotification"]["expirations"];
    assert_eq!(expiry["expireEnabled"], "false");
    assert_eq!(expiry["expireAfter"], "0");
}

async fn members_read() {
    let e = env().await;
    let settings = read(&e, &e.token_a(&e.sender_a).await).await;
    assert_eq!(values(&settings), defaults());
    let rights = rights(&settings);
    assert!(rights.len() > 40, "{rights:?}");
    for (name, rights) in rights {
        assert_eq!(rights, "read_only", "{name}");
    }
    // A member of another account gets nothing.
    let other = e.add_user("Other", "other@example.test").await;
    e.add_member(other.id, e.b.id, Role::Admin).await;
    let token = e.token(&other, e.b.id, &["signature"]).await;
    for path in ["/settings", "/settings/tabs"] {
        let path = account_path(e.a.id, path);
        let (status, _, body) = e.call(GET, Method::GET, &path, Some(&token), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(error_code(&body), "USER_AUTHENTICATION_FAILED");
    }
}

/// Until something enforces them, their answers would not be true.
#[tokio::test]
async fn later_operations_are_refused() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    for (operation, method, path) in [
        (
            "AccountPasswordRules_GetAccountPasswordRules",
            Method::GET,
            "/settings/password_rules",
        ),
        (
            "AccountPasswordRules_PutAccountPasswordRules",
            Method::PUT,
            "/settings/password_rules",
        ),
        (
            "AccountCustomFields_GetAccountCustomFields",
            Method::GET,
            "/custom_fields",
        ),
        (
            "AccountCustomFields_PostAccountCustomFields",
            Method::POST,
            "/custom_fields",
        ),
        (
            "AccountCustomFields_PutAccountCustomFields",
            Method::PUT,
            "/custom_fields/1",
        ),
        (
            "AccountCustomFields_DeleteAccountCustomFields",
            Method::DELETE,
            "/custom_fields/1",
        ),
    ] {
        let path = account_path(e.a.id, path);
        let body = json!({});
        let body = [Method::POST, Method::PUT]
            .contains(&method)
            .then_some(&body);
        let (status, _, answer) = e.call(operation, method, &path, Some(&token), body).await;
        assert_code(&(status, answer), NOT_IMPLEMENTED);
    }
}
