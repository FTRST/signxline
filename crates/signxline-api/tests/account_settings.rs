//! The account's settings (Plan 3.5 spec §3, §6, §8): what is shown, who may
//! read and change it, what is refused, and the record of each change.

mod common;

use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, StatusCode};
use common::{
    CommitMode, Env, account_path, assert_code, env, env_built, error_code, on_both_databases,
    on_postgres, t0,
};
use serde_json::{Map, Value, json};
use signxline_api::{ApiConfig, ContractType, Shape};
use signxline_store::{AccountChange, Role};

const GET: &str = "Settings_GetSettings";
const PUT: &str = "Settings_PutSettings";
const PUT_TABS: &str = "TabSettings_PutSettings";
const GET_TABS: &str = "TabSettings_GetTabSettings";
const NOT_IMPLEMENTED: &str = "NOT_IMPLEMENTED_IN_THIS_RELEASE";

on_both_databases! {
    defaults_are_todays,
    facts_of_the_server_show,
    members_read,
    every_property_has_a_class,
    an_echo_changes_nothing,
    fixed_settings_refuse_another_value,
    wrong_types_and_ranges,
    only_admins_write,
    changes_are_recorded,
    merged_defaults_are_checked,
    enforced_settings_change,
    two_admins_at_once,
    a_writer_waits_for_another,
    damaged_settings_are_an_error,
    account_with_settings,
    password_rules,
    password_rules_are_recorded,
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
    assert_eq!(tabs["checkBoxTabsMetadata"], json!({"rights": "editable"}));
    let fixed = &tabs["calculatedFieldsMetadata"];
    assert_eq!(*fixed, json!({"rights": "read_only"}));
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

// ------------------------------------------------------------------ writes

/// `PUT /settings` with `body`: the status and the answer.
async fn put(e: &Env, token: &str, body: &Value) -> (StatusCode, Value) {
    let path = account_path(e.a.id, "/settings");
    let (status, _, answer) = e
        .call(PUT, Method::PUT, &path, Some(token), Some(body))
        .await;
    (status, answer)
}

/// As [`put`], which must be accepted without an answer.
async fn put_ok(e: &Env, token: &str, body: &Value) {
    let got = put(e, token, body).await;
    assert_eq!(got, (StatusCode::OK, Value::Null), "{body}");
}

/// The recorded changes of account A.
async fn changes(e: &Env) -> Vec<AccountChange> {
    let mut tx = e.store.begin().await.unwrap();
    let changes = tx.account_changes(e.a.id).await.unwrap();
    changes.into_iter().map(|(_, change)| change).collect()
}

/// `{"a": {"b": value}}` for the path `a.b`.
fn nested(path: &str, value: Value) -> Value {
    path.rsplit('.')
        .fold(value, |value, name| json!({name: value}))
}

/// `value` at `path` in `settings`.
fn at<'a>(settings: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(settings, |v, name| v.get(name))
}

/// Every property of `object`, with its path. An object that GET shows is
/// followed; any other is one property.
fn properties(object: ContractType, prefix: &str, shown: &Value) -> Vec<String> {
    let mut found = Vec::new();
    for (name, shape) in object.fields() {
        let path = format!("{prefix}{name}");
        match shape {
            Shape::Object(inner) if !name.ends_with("Metadata") && at(shown, &path).is_some() => {
                found.extend(properties(*inner, &format!("{path}."), shown));
            }
            _ => found.push(path),
        }
    }
    found
}

async fn every_property_has_a_class() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    let shown = read(&e, &token).await;
    let all = properties(ContractType::AccountSettingsInformation, "", &shown);
    assert!(all.len() > 400, "{}", all.len());
    let (mut fixed, mut refused) = (0, 0);
    for path in &all {
        if path.ends_with("Metadata") {
            put_ok(&e, &token, &nested(path, json!({"rights": "editable"}))).await;
            continue;
        }
        let other = match at(&shown, path).map(|v| v.as_str().unwrap()) {
            Some("true") => json!("false"),
            // `false` also when it isn't offered, except for these two, which
            // an envelope takes as well when they ask for nothing.
            None if !SILENT.contains(&path.as_str()) => json!("false"),
            None | Some("false") => json!("true"),
            Some(number) if number.parse::<u32>().is_ok() => json!("7"),
            Some(_) => json!("other"),
        };
        if at(&enforced(), path).is_some() {
            continue;
        }
        let got = put(&e, &token, &nested(path, other)).await;
        assert_code(&got, NOT_IMPLEMENTED);
        let message = got.1["message"].as_str().unwrap();
        assert!(message.ends_with(&format!(": {path}")), "{path}: {message}");
        if at(&shown, path).is_some() {
            fixed += 1;
        } else {
            refused += 1;
        }
    }
    assert!(
        fixed > 35 && refused > 200,
        "{fixed} fixed, {refused} refused"
    );
    for path in SILENT {
        put_ok(&e, &token, &nested(path, json!("false"))).await;
    }
    assert_eq!(read(&e, &token).await, shown);
    assert_eq!(changes(&e).await, []);
}

/// Another value for every setting that an admin can change.
fn enforced() -> Value {
    json!({
        "signDateFormat": "yyyy-MM-dd",
        "accountNotification": {
            "expirations": {"expireEnabled": "true", "expireAfter": "30", "expireWarn": "5"},
            "reminders": {
                "reminderEnabled": "true",
                "reminderDelay": "2",
                "reminderFrequency": "3",
            },
        },
        "envelopeStampingDefaultValue": "true",
        "accessCodeFormat": {
            "formatRequired": "true",
            "minimumLength": "6",
            "letterRequired": "true",
            "numberRequired": "true",
            "specialCharacterRequired": "true",
        },
        "allowBulkSend": "false",
        "inSessionEnabled": "false",
        "tabAccountSettings": {
            "textTabsEnabled": "false",
            "checkboxTabsEnabled": "false",
            "radioTabsEnabled": "false",
            "listTabsEnabled": "false",
            "noteTabsEnabled": "false",
            "numericalTabsEnabled": "false",
        },
    })
}

/// `into` with the values of `from`, at any depth.
fn merge(into: &mut Value, from: &Value) {
    match from.as_object() {
        Some(from) => from.iter().for_each(|(name, v)| merge(&mut into[name], v)),
        None => *into = from.clone(),
    }
}

async fn enforced_settings_change() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    put_ok(&e, &token, &enforced()).await;
    let mut expected = defaults();
    merge(&mut expected, &enforced());
    let settings = read(&e, &token).await;
    assert_eq!(values(&settings), expected);
    // The whole answer again is no change.
    put_ok(&e, &token, &settings).await;
    assert_eq!(changes(&e).await.len(), 1);
}

/// What holds after the merge must fit together, whichever part was sent.
async fn merged_defaults_are_checked() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    let expiry = |name: &str, value: Value| {
        nested(&format!("accountNotification.expirations.{name}"), value)
    };
    put_ok(&e, &token, &expiry("expireWarn", json!(119))).await;
    let before = read(&e, &token).await;
    for (name, value, at) in [
        ("expireWarn", json!(120), "expireWarn"),
        ("expireAfter", json!(119), "expireWarn"),
        ("expireAfter", json!(0), "expireAfter"),
        ("expireAfter", json!(3651), "expireAfter"),
    ] {
        let got = put(&e, &token, &expiry(name, value)).await;
        assert_code(&got, "INVALID_REQUEST_PARAMETER");
        let message = got.1["message"].as_str().unwrap();
        assert!(message.ends_with(&format!("expirations.{at}")), "{message}");
    }
    assert_eq!(read(&e, &token).await, before);
    // Without an expiry its numbers mean nothing.
    put_ok(&e, &token, &expiry("expireEnabled", json!(false))).await;
    put_ok(&e, &token, &expiry("expireAfter", json!(0))).await;
    let got = put(&e, &token, &expiry("expireEnabled", json!(true))).await;
    assert_code(&got, "INVALID_REQUEST_PARAMETER");
}

/// Two admins who change different settings lose nothing of each other.
async fn two_admins_at_once() {
    const ROUNDS: u32 = 15;
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    let change = async |name: &str, n: u32| {
        let path = format!("accountNotification.reminders.{name}");
        put_ok(&e, &token, &nested(&path, json!(n))).await;
    };
    // After each round: a later one would hide what an earlier one lost.
    for n in 1..=ROUNDS {
        tokio::join!(change("reminderDelay", n), change("reminderFrequency", n));
        let reminders = &read(&e, &token).await["accountNotification"]["reminders"];
        assert_eq!(reminders["reminderDelay"], n.to_string());
        assert_eq!(reminders["reminderFrequency"], n.to_string());
    }
    assert_eq!(changes(&e).await.len(), 2 * ROUNDS as usize);
}

/// The second writer reads what the first one wrote, although it came while the
/// first one was still at it.
async fn a_writer_waits_for_another() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    let mut first = e.store.begin().await.unwrap();
    first.lock_account_settings(e.a.id).await.unwrap();
    let body = nested("accountNotification.reminders.reminderFrequency", json!(3));
    let mut second = std::pin::pin!(put(&e, &token, &body));
    if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
        // Until it waits for the row.
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        let sql = "SELECT EXISTS (SELECT 1 FROM pg_locks \
                   WHERE locktype = 'tuple' AND relation = 'account'::regclass)";
        loop {
            tokio::select! {
                biased;
                waits = sqlx::query_scalar::<_, bool>(sql).fetch_one(&pool) => {
                    if waits.unwrap() {
                        break;
                    }
                }
                got = &mut second => panic!("it didn't wait: {got:?}"),
            }
            tokio::select! {
                () = tokio::time::sleep(std::time::Duration::from_millis(5)) => {}
                got = &mut second => panic!("it didn't wait: {got:?}"),
            }
        }
        pool.close().await;
    }
    let settings = json!({"version": 1, "notification": {"reminderDelay": 2}});
    first.set_account_settings(e.a.id, &settings).await.unwrap();
    let (committed, got) = tokio::join!(first.commit(), second);
    committed.unwrap();
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    let mut tx = e.store.begin().await.unwrap();
    assert_eq!(
        tx.lock_account_settings(e.a.id).await.unwrap(),
        json!({"version": 1, "notification": {"reminderDelay": 2, "reminderFrequency": 3}})
    );
    drop(tx);
    let [change] = &changes(&e).await[..] else {
        panic!("one record");
    };
    let recorded = json!({
        "accountNotification.reminders.reminderFrequency": {"old": 0, "new": 3},
    });
    assert_eq!(change.details, recorded);
}

/// Not shown, but no error while they ask for nothing.
const SILENT: [&str; 2] = [
    "accountNotification.reminders.maximumReminderCount",
    "accountNotification.reminders.smartReminderEnabled",
];

async fn an_echo_changes_nothing() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    let mut tx = e.store.begin().await.unwrap();
    let mut dates = tx.account_dates(e.a.id).await.unwrap();
    // A format that no admin can set.
    dates.date_format = "dd/MM/yyyy".to_owned();
    tx.set_account_dates(e.a.id, &dates).await.unwrap();
    tx.commit().await.unwrap();
    let settings = read(&e, &token).await;
    for body in [
        settings.clone(),
        json!({}),
        json!({"signDateFormat": null, "accessCodeFormat": null, "idCheckRequired": null}),
        json!({"accessCodeFormat": {}}),
        // Not in the contract.
        json!({"unheardOf": "true", "tabAccountSettings": {"unheardOf": 1}}),
    ] {
        put_ok(&e, &token, &body).await;
    }
    let path = account_path(e.a.id, "/settings");
    let (status, _, body) = e.call(PUT, Method::PUT, &path, Some(&token), None).await;
    assert_eq!((status, body), (StatusCode::OK, Value::Null), "no body");
    // Nor with a Content-Type, as some clients send it.
    let empty = async |op, path: &str| {
        let path = account_path(e.a.id, path);
        let body = Some(("application/json".to_owned(), Vec::new()));
        let (status, _, body) = e
            .call_bytes(op, Method::PUT, &path, Some(&token), body)
            .await;
        (status, body)
    };
    assert_eq!(empty(PUT, "/settings").await, (StatusCode::OK, Value::Null));
    let tabs = settings["tabAccountSettings"].clone();
    assert_eq!(
        empty(PUT_TABS, "/settings/tabs").await,
        (StatusCode::OK, tabs)
    );

    let path = account_path(e.a.id, "/settings/tabs");
    let tabs = &settings["tabAccountSettings"];
    for body in [tabs, &json!({}), &json!({"TEXTTABSENABLED": true})] {
        let (status, _, answer) = e
            .call(PUT_TABS, Method::PUT, &path, Some(&token), Some(body))
            .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer, *tabs);
    }
    assert_eq!(read(&e, &token).await, settings);
    assert_eq!(changes(&e).await, []);
}

async fn fixed_settings_refuse_another_value() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    // The first one in the contract's order is named, not in the body's.
    let body = json!({
        "usesAPI": "false",
        "signDateFormat": "yyyy-MM-dd",
        "accountName": "Mine",
    });
    let got = put(&e, &token, &body).await;
    assert_code(&got, NOT_IMPLEMENTED);
    let message = got.1["message"].as_str().unwrap();
    assert!(message.ends_with(": accountName"), "{message}");
    assert!(!message.contains("Mine"));

    let path = account_path(e.a.id, "/settings/tabs");
    let body = json!({"drawTabsEnabled": true});
    let (status, _, answer) = e
        .call(PUT_TABS, Method::PUT, &path, Some(&token), Some(&body))
        .await;
    assert_code(&(status, answer.clone()), NOT_IMPLEMENTED);
    let message = answer["message"].as_str().unwrap();
    assert!(message.ends_with(": tabAccountSettings.drawTabsEnabled"));
    assert_eq!(values(&read(&e, &token).await), defaults());
    assert_eq!(changes(&e).await, []);
}

async fn wrong_types_and_ranges() {
    const BODY: &str = "INVALID_REQUEST_BODY";
    const PARAMETER: &str = "INVALID_REQUEST_PARAMETER";
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    // Every form of the value that holds now.
    for (path, value) in [
        ("usesAPI", json!(true)),
        ("usesAPI", json!("TRUE")),
        ("accountNotification.expirations.expireAfter", json!(120)),
        ("accountNotification.expirations.expireAfter", json!("120")),
    ] {
        put_ok(&e, &token, &nested(path, value)).await;
    }
    for (path, value, code) in [
        ("usesAPI", json!("yes"), BODY),
        ("usesAPI", json!(1), BODY),
        ("signDateFormat", json!(1), BODY),
        ("accountName", json!({}), BODY),
        ("accessCodeFormat", json!("true"), BODY),
        ("accessCodeFormat.minimumLength", json!(1.5), BODY),
        ("accessCodeFormat.minimumLength", json!(true), BODY),
        ("accessCodeFormat.minimumLength", json!(-1), PARAMETER),
        ("accessCodeFormat.minimumLength", json!("+1"), PARAMETER),
        ("accessCodeFormat.minimumLength", json!("six"), PARAMETER),
        ("accessCodeFormat.minimumLength", json!(51), PARAMETER),
        (
            "accountNotification.reminders.reminderDelay",
            json!("3651"),
            PARAMETER,
        ),
        ("signDateFormat", json!("yyyy-mm-dd"), PARAMETER),
        ("signDateFormat", json!("dd/MM/yyyy"), PARAMETER),
        ("signDateFormat", json!(""), PARAMETER),
        // The contract's other formats.
        ("signDateFormat", json!("d/M/yyyy"), NOT_IMPLEMENTED),
        ("signDateFormat", json!("dd-MM-yy"), NOT_IMPLEMENTED),
        ("signDateFormat", json!("dd-MMM-yy"), NOT_IMPLEMENTED),
        ("signDateFormat", json!("dd-MMM-yyyy"), NOT_IMPLEMENTED),
        ("signDateFormat", json!("dd MMMM yyyy"), NOT_IMPLEMENTED),
        ("signDateFormat", json!("M/d/yyyy"), NOT_IMPLEMENTED),
        ("signDateFormat", json!("MM/dd/yy"), NOT_IMPLEMENTED),
        ("signDateFormat", json!("MMM-dd-yyyy"), NOT_IMPLEMENTED),
        ("signDateFormat", json!("MMM d, yyyy"), NOT_IMPLEMENTED),
        ("signDateFormat", json!("MMMM d, yyyy"), NOT_IMPLEMENTED),
        ("signDateFormat", json!("yyyy-MMM-dd"), NOT_IMPLEMENTED),
        ("signDateFormat", json!("yyyy MMMM d"), NOT_IMPLEMENTED),
    ] {
        let body = nested(path, value);
        let got = put(&e, &token, &body).await;
        assert_code(&got, code);
        let message = got.1["message"].as_str().unwrap();
        assert!(message.ends_with(&format!(": {path}")), "{body}: {message}");
    }
    // A name twice, in another case.
    let twice = br#"{"signDateFormat": "yyyy-MM-dd", "SignDateFormat": "yyyy/MM/dd"}"#;
    let body = Some(("application/json".to_owned(), twice.to_vec()));
    let path = account_path(e.a.id, "/settings");
    let (status, _, answer) = e
        .call_bytes(PUT, Method::PUT, &path, Some(&token), body)
        .await;
    assert_code(&(status, answer), BODY);
    assert_eq!(values(&read(&e, &token).await), defaults());
    assert_eq!(changes(&e).await, []);
}

async fn only_admins_write() {
    let e = env().await;
    let sender = e.token_a(&e.sender_a).await;
    for (operation, path) in [(PUT, "/settings"), (PUT_TABS, "/settings/tabs")] {
        let path = account_path(e.a.id, path);
        // Not even read.
        let broken = Some(("text/plain".to_owned(), b"{".to_vec()));
        let (status, _, answer) = e
            .call_bytes(operation, Method::PUT, &path, Some(&sender), broken)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(error_code(&answer), "USER_LACKS_PERMISSIONS");
    }
    assert_eq!(changes(&e).await, []);
    let admin = read(&e, &e.token_a(&e.admin_a).await).await;
    assert_eq!(admin["signDateFormatMetadata"]["rights"], "editable");
    let member = read(&e, &sender).await;
    assert_eq!(member["signDateFormatMetadata"]["rights"], "read_only");
}

async fn changes_are_recorded() {
    let mut e = env().await;
    let peer: std::net::SocketAddr = "192.0.2.7:4711".parse().unwrap();
    e.app = e.app.clone().layer(MockConnectInfo(peer));
    let token = e.token_a(&e.admin_a).await;
    let body = json!({"SIGNDATEFORMAT": "yyyy-MM-dd", "usesAPI": "true"});
    // Neither is stored without the other.
    e.faults.set_commit(CommitMode::Fail);
    let got = put(&e, &token, &body).await;
    assert_eq!(got.0, StatusCode::INTERNAL_SERVER_ERROR);
    e.faults.set_commit(CommitMode::Pass);
    assert_eq!(read(&e, &token).await["signDateFormat"], "MM/dd/yyyy");
    assert_eq!(changes(&e).await, []);

    // The second time it is no change.
    for _ in 0..2 {
        put_ok(&e, &token, &body).await;
        assert_eq!(read(&e, &token).await["signDateFormat"], "yyyy-MM-dd");
        assert_eq!(
            changes(&e).await,
            [AccountChange {
                account_id: e.a.id,
                at: t0(),
                actor: Some((e.admin_a.id, e.admin_a.name.clone())),
                client_ip: Some("192.0.2.7".to_owned()),
                action: "settings".to_owned(),
                details: json!({"signDateFormat": {"old": "MM/dd/yyyy", "new": "yyyy-MM-dd"}}),
            }]
        );
    }
    // The time zone is the operator's.
    let mut tx = e.store.begin().await.unwrap();
    assert_eq!(tx.account_dates(e.a.id).await.unwrap().time_zone, "UTC");
}

async fn damaged_settings_are_an_error() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    let path = account_path(e.a.id, "/settings");
    for damaged in [
        json!([]),
        json!({"settings": {}}),
        json!({"version": 2, "settings": {}}),
        json!({"version": 1, "tabs": "all"}),
        // Each value is one that can be set, but not with the others.
        json!({"version": 1, "notification":
            {"expireEnabled": true, "expireAfter": 0, "expireWarn": 0}}),
        json!({"version": 1, "notification":
            {"expireEnabled": true, "expireAfter": 20, "expireWarn": 20}}),
    ] {
        let mut tx = e.store.begin().await.unwrap();
        tx.set_account_settings(e.a.id, &damaged).await.unwrap();
        tx.commit().await.unwrap();
        let (status, _, body) = e.call(GET, Method::GET, &path, Some(&token), None).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        let got = put(&e, &token, &json!({"signDateFormat": "yyyy-MM-dd"})).await;
        assert_eq!(got.0, StatusCode::INTERNAL_SERVER_ERROR, "{damaged}");
        let mut tx = e.store.begin().await.unwrap();
        assert_eq!(tx.lock_account_settings(e.a.id).await.unwrap(), damaged);
    }
    assert_eq!(changes(&e).await, []);
}

async fn account_with_settings() {
    let e = env().await;
    for user in [&e.admin_a, &e.sender_a] {
        let token = e.token_a(user).await;
        let settings = read(&e, &token).await;
        for (query, with) in [
            ("", false),
            ("?include_account_settings=false", false),
            ("?include_trial_eligibility=true", false),
            ("?include_account_settings=true", true),
            ("?include_account_settings=True", true),
        ] {
            let path = account_path(e.a.id, query);
            let (status, _, account) = e
                .call(
                    "Accounts_GetAccount",
                    Method::GET,
                    &path,
                    Some(&token),
                    None,
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{account}");
            assert_eq!(account["accountName"], "Account A");
            let shown = account.get("accountSettings");
            assert_eq!(shown, with.then_some(&settings), "{query}");
        }
        // Which of the two counts?
        let twice = "?include_account_settings=true&include_account_settings=false";
        let path = account_path(e.a.id, twice);
        let op = "Accounts_GetAccount";
        let (status, _, body) = e.call(op, Method::GET, &path, Some(&token), None).await;
        assert_code(&(status, body), "INVALID_REQUEST_PARAMETER");
    }
}

/// The log says who changed which properties, not their values.
#[tokio::test]
#[tracing_test::traced_test]
async fn a_change_is_logged_without_values() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    put_ok(&e, &token, &json!({"signDateFormat": "yyyy-MM-dd"})).await;
    assert!(logs_contain("account settings changed"));
    assert!(logs_contain("properties=signDateFormat"));
    assert!(logs_contain(&format!("user={}", e.admin_a.id)));
    assert!(!logs_contain("yyyy-MM-dd"));
}

/// The values of `medium`, `strong` and so on, as the rules show them.
fn password_values(strength: &str, min: u32, on: &[&str]) -> Value {
    let mut rules = json!({
        "passwordStrengthType": strength,
        "minimumPasswordLength": min.to_string(),
        "expirePassword": "false",
        "minimumPasswordAgeDays": "0",
        "questionsRequired": "0",
    });
    for name in [
        "UpperCase",
        "LowerCase",
        "Digit",
        "SpecialCharacter",
        "DigitOrSpecialCharacter",
    ] {
        rules[format!("passwordInclude{name}")] = json!(on.contains(&name).to_string());
    }
    rules
}

async fn put_rules(e: &Env, token: &str, body: &Value) -> (StatusCode, Value) {
    let op = "AccountPasswordRules_PutAccountPasswordRules";
    let path = account_path(e.a.id, "/settings/password_rules");
    let (status, _, body) = e
        .call(op, Method::PUT, &path, Some(token), Some(body))
        .await;
    (status, body)
}

async fn read_rules(e: &Env, token: &str) -> Value {
    let op = "AccountPasswordRules_GetAccountPasswordRules";
    let path = account_path(e.a.id, "/settings/password_rules");
    let (status, _, body) = e.call(op, Method::GET, &path, Some(token), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

async fn password_rules() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    let sender = e.token_a(&e.sender_a).await;
    let basic = password_values("basic", 6, &[]);
    let shown = read_rules(&e, &sender).await;
    assert_eq!(values(&shown), basic);
    assert_eq!(
        shown["minimumPasswordLengthMetadata"],
        json!({"minimumLength": "6", "maximumLength": "15"})
    );
    let options = shown["passwordStrengthTypeMetadata"]["options"].as_array();
    let options = options.unwrap();
    let names: Vec<_> = options.iter().map(|o| o["name"].clone()).collect();
    assert_eq!(names, ["basic", "medium", "strong", "custom"]);
    assert_eq!(options[1]["minimumLength"], "7");
    assert_eq!(options[1]["passwordIncludeUpperCase"], "true");

    let (status, refused) = put_rules(&e, &sender, &json!({})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    // What was read, sent back.
    assert_eq!(put_rules(&e, &token, &shown).await.1, shown);
    assert!(changes(&e).await.is_empty());

    let medium = ["UpperCase", "LowerCase", "DigitOrSpecialCharacter"];
    let strong = ["UpperCase", "LowerCase", "Digit", "SpecialCharacter"];
    for (body, expected) in [
        (
            json!({"passwordStrengthType": "medium"}),
            password_values("medium", 7, &medium),
        ),
        // Its own values may come with it.
        (
            json!({"passwordStrengthType": "strong", "minimumPasswordLength": 9}),
            password_values("strong", 9, &strong),
        ),
        // The others start from those in force.
        (
            json!({"passwordStrengthType": "custom", "minimumPasswordLength": "12"}),
            password_values("custom", 12, &strong),
        ),
        (
            json!({"passwordIncludeDigit": false, "minimumPasswordLength": null}),
            password_values(
                "custom",
                12,
                &["UpperCase", "LowerCase", "SpecialCharacter"],
            ),
        ),
        (json!({"passwordStrengthType": "basic"}), basic.clone()),
    ] {
        let (status, got) = put_rules(&e, &token, &body).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        assert_eq!(values(&got), expected, "{body}");
        assert_eq!(read_rules(&e, &sender).await, got);
    }

    let invalid = "INVALID_REQUEST_PARAMETER";
    for (body, code) in [
        (json!({"minimumPasswordLength": 12}), invalid),
        (json!({"passwordIncludeDigit": true}), invalid),
        (
            json!({"passwordStrengthType": "basic", "minimumPasswordLength": 12}),
            invalid,
        ),
        (json!({"passwordStrengthType": "weak"}), invalid),
        (
            json!({"passwordStrengthType": "custom", "minimumPasswordLength": 5}),
            invalid,
        ),
        (
            json!({"passwordStrengthType": "custom", "minimumPasswordLength": 16}),
            invalid,
        ),
        (
            json!({"passwordIncludeDigit": "maybe"}),
            "INVALID_REQUEST_BODY",
        ),
        (json!({"expirePassword": true}), NOT_IMPLEMENTED),
        (json!({"expirePasswordDays": "90"}), NOT_IMPLEMENTED),
        (json!({"minimumPasswordAgeDays": 1}), NOT_IMPLEMENTED),
        (json!({"questionsRequired": 1}), NOT_IMPLEMENTED),
        (json!({"lockoutDurationMinutes": "2"}), NOT_IMPLEMENTED),
        (json!({"lockoutDurationType": "minutes"}), NOT_IMPLEMENTED),
    ] {
        let got = put_rules(&e, &token, &body).await;
        assert_code(&got, code);
        assert_eq!(values(&read_rules(&e, &token).await), basic, "{body}");
    }

    // Stored values that nobody could have set are an error, not weaker rules.
    for damaged in [
        json!({"minimumPasswordLength": 12}),
        json!({"passwordStrengthType": "weak"}),
        json!({"passwordStrengthType": "custom", "minimumPasswordLength": 12}),
    ] {
        let mut tx = e.store.begin().await.unwrap();
        let stored = json!({"version": 1, "password": damaged});
        tx.set_account_settings(e.a.id, &stored).await.unwrap();
        tx.commit().await.unwrap();
        let got = put_rules(&e, &token, &json!({"passwordStrengthType": "basic"})).await;
        assert_eq!(got.0, StatusCode::INTERNAL_SERVER_ERROR, "{damaged}");
    }
}

/// Beside the other settings, which stay.
async fn password_rules_are_recorded() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    put_ok(&e, &token, &json!({"allowBulkSend": false})).await;
    let body = json!({"passwordStrengthType": "custom", "passwordIncludeDigit": true});
    assert_eq!(put_rules(&e, &token, &body).await.0, StatusCode::OK);
    assert_eq!(read(&e, &token).await["allowBulkSend"], "false");
    let changes = changes(&e).await;
    let last = changes.last().unwrap();
    assert_eq!((changes.len(), last.action.as_str()), (2, "password_rules"));
    assert_eq!(last.actor.as_ref().unwrap().0, e.admin_a.id);
    let details = json!({
        "passwordStrengthType": {"old": "basic", "new": "custom"},
        "passwordIncludeDigit": {"old": false, "new": true},
    });
    assert_eq!(last.details, details);
    // And the other way round.
    put_ok(&e, &token, &json!({"allowBulkSend": true})).await;
    assert_eq!(
        read_rules(&e, &token).await["passwordStrengthType"],
        "custom"
    );
}
