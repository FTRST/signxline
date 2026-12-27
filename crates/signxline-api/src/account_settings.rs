//! The account's settings (Plan 3.5 spec §3, §6): `GET /settings` and
//! `GET /settings/tabs`.
//!
//! [`ROWS`] has every property that is shown. A property of the contract
//! without a row is not offered: it is left out of the answer. So the API never
//! says that something is on when it does nothing.
//!
//! Every value is a string, as the contract types it. An object that goes with
//! a property and is called `…Metadata` in the contract says whether the caller
//! may change it.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde_json::{Map, Value, json};
use signxline_core::AccountId;
use signxline_store::{DateSettings, Tx};

use crate::envelopes::store_error;
use crate::error::ApiError;
use crate::guard::Caller;
use crate::names::{ContractType, Shape};
use crate::state::ApiState;

/// The object of `/settings` that `/settings/tabs` is about.
const TABS: &str = "tabAccountSettings";

/// The date formats that can be set. All have ten characters, so a change
/// can't make a date too long for its field on an envelope that is out.
const DATE_FORMATS: &[&str] = &[
    "MM/dd/yyyy",
    "MM-dd-yyyy",
    "dd-MM-yyyy",
    "dd.MM.yyyy",
    "yyyy-MM-dd",
    "yyyy/MM/dd",
];

/// One property that is shown.
#[derive(Clone, Copy)]
struct Property {
    /// Its place in `/settings`, such as `tabAccountSettings.textTabsEnabled`.
    path: &'static str,
    kind: Kind,
    class: Class,
    value: Origin,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    /// An admin can change it, and the change works at once.
    #[allow(dead_code, reason = "none can be changed before there is a PUT")]
    Enforced,
    /// A fact about this server or this account.
    Fixed,
}

#[derive(Clone, Copy)]
enum Kind {
    /// `true` or `false`.
    Flag,
    Number,
    /// One of these words.
    Word(&'static [&'static str]),
    Text,
}

/// Where the value comes from while no admin has set one.
#[derive(Clone, Copy)]
enum Origin {
    Is(&'static str),
    Of(fn(&Facts) -> String),
}

/// What values come from, besides constants.
struct Facts {
    account_name: String,
    dates: DateSettings,
    /// `api.default_expiry_days`.
    expiry_days: u16,
    /// Of a signing session without a request.
    idle_minutes: u64,
}

const fn fixed(path: &'static str, kind: Kind, value: Origin) -> Property {
    Property {
        path,
        kind,
        class: Class::Fixed,
        value,
    }
}

const fn on(path: &'static str) -> Property {
    fixed(path, Kind::Flag, Origin::Is("true"))
}

const fn off(path: &'static str) -> Property {
    fixed(path, Kind::Flag, Origin::Is("false"))
}

const fn zero(path: &'static str) -> Property {
    fixed(path, Kind::Number, Origin::Is("0"))
}

/// Every property that is shown. What an admin will be able to change stays
/// fixed until the server acts on it.
const ROWS: &[Property] = &[
    // To be enforced (spec §3.2).
    fixed(
        "signDateFormat",
        Kind::Word(DATE_FORMATS),
        Origin::Of(|f| f.dates.date_format.clone()),
    ),
    fixed(
        "accountNotification.expirations.expireEnabled",
        Kind::Flag,
        Origin::Of(|f| (f.expiry_days != 0).to_string()),
    ),
    fixed(
        "accountNotification.expirations.expireAfter",
        Kind::Number,
        Origin::Of(|f| f.expiry_days.to_string()),
    ),
    zero("accountNotification.expirations.expireWarn"),
    off("accountNotification.reminders.reminderEnabled"),
    zero("accountNotification.reminders.reminderDelay"),
    zero("accountNotification.reminders.reminderFrequency"),
    off("envelopeStampingDefaultValue"),
    off("accessCodeFormat.formatRequired"),
    zero("accessCodeFormat.minimumLength"),
    off("accessCodeFormat.letterRequired"),
    off("accessCodeFormat.numberRequired"),
    off("accessCodeFormat.specialCharacterRequired"),
    on("allowBulkSend"),
    on("inSessionEnabled"),
    on("tabAccountSettings.textTabsEnabled"),
    on("tabAccountSettings.checkboxTabsEnabled"),
    on("tabAccountSettings.radioTabsEnabled"),
    on("tabAccountSettings.listTabsEnabled"),
    on("tabAccountSettings.noteTabsEnabled"),
    on("tabAccountSettings.numericalTabsEnabled"),
    // Facts (spec §3.3, §6).
    on("accountNotification.userOverrideEnabled"),
    on("usesAPI"),
    on("enableSequentialSigningAPI"),
    on("allowEnvelopeCustomFields"),
    on("allowReminders"),
    on("allowScheduledSending"),
    on("allowDelayedRouting"),
    on("allowAdvancedRecipientRoutingConditional"),
    on("specifyDocumentVisibility"),
    on("inPersonSigningEnabled"),
    on("sendToCertifiedDeliveryEnabled"),
    on("envelopeIntegrationEnabled"),
    on("allowDataDownload"),
    on("requireDeclineReason"),
    on("enableEnvelopeStampingByAccountAdmin"),
    off("attachCompletedEnvelope"),
    off("require21CFRpt11Compliance"),
    off("singleSignOnEnabled"),
    off("signTimeShowAmPm"),
    fixed("signTimeFormat", Kind::Word(&["none"]), Origin::Is("none")),
    fixed(
        "documentConversionRestrictions",
        Kind::Word(&["no_restrictions"]),
        Origin::Is("no_restrictions"),
    ),
    fixed(
        "accountName",
        Kind::Text,
        Origin::Of(|f| f.account_name.clone()),
    ),
    fixed(
        "signingSessionTimeout",
        Kind::Number,
        Origin::Of(|f| f.idle_minutes.to_string()),
    ),
    fixed(
        "bulkSendMaxCopiesInBatch",
        Kind::Number,
        Origin::Of(|_| crate::bulk::MAX_COPIES.to_string()),
    ),
    fixed(
        "bulkSendMaxUnprocessedEnvelopesCount",
        Kind::Number,
        Origin::Of(|_| crate::bulk::LIMIT.to_string()),
    ),
    on("tabAccountSettings.tabDataLabelEnabled"),
    on("tabAccountSettings.tabLockingEnabled"),
    on("tabAccountSettings.tabTextFormattingEnabled"),
    on("tabAccountSettings.dataFieldSizeEnabled"),
    off("tabAccountSettings.allowTabOrder"),
    off("tabAccountSettings.approveDeclineTabsEnabled"),
    off("tabAccountSettings.calculatedFieldsEnabled"),
    off("tabAccountSettings.dataFieldRegexEnabled"),
    off("tabAccountSettings.drawTabsEnabled"),
    off("tabAccountSettings.prefillTabsEnabled"),
    off("tabAccountSettings.savingCustomTabsEnabled"),
    off("tabAccountSettings.sharedCustomTabsEnabled"),
];

/// The settings of an account, as one transaction sees them.
struct Current {
    /// The value of each of [`ROWS`], in their order.
    values: Vec<String>,
}

impl Current {
    async fn read(
        tx: &mut dyn Tx,
        state: &ApiState,
        account: AccountId,
    ) -> Result<Current, ApiError> {
        let dates = tx.account_dates(account).await.map_err(store_error)?;
        let row = tx.get_account(account).await.map_err(store_error)?;
        let row = row.ok_or_else(|| ApiError::internal("account settings", &"no such account"))?;
        let facts = Facts {
            account_name: row.name,
            dates,
            expiry_days: state.config.default_expiry_days,
            idle_minutes: state.session_idle.as_secs() / 60,
        };
        let values = ROWS.iter().map(|row| match row.value {
            Origin::Is(value) => value.to_owned(),
            Origin::Of(value) => value(&facts),
        });
        Ok(Current {
            values: values.collect(),
        })
    }

    /// The contract's `accountSettingsInformation`.
    fn answer(&self, admin: bool) -> Map<String, Value> {
        let mut answer = Map::new();
        for (row, value) in ROWS.iter().zip(&self.values) {
            let mut object = &mut answer;
            let (parents, name) = split(row.path);
            for parent in parents {
                let inner = object.entry(parent).or_insert_with(|| json!({}));
                object = inner.as_object_mut().expect("only objects are parents");
            }
            object.insert(name.to_owned(), json!(value));
            if let Some(metadata) = metadata(row.path) {
                let editable = admin && row.class == Class::Enforced;
                let mut about = json!({
                    "rights": if editable { "editable" } else { "read_only" },
                });
                if let Kind::Word(words) = row.kind {
                    about["options"] = json!(words);
                }
                object.insert(metadata.to_owned(), about);
            }
        }
        answer
    }
}

/// The names of the objects that `path` is in, and its own.
fn split(path: &'static str) -> (impl Iterator<Item = &'static str>, &'static str) {
    let (parents, name) = path.rsplit_once('.').unwrap_or(("", path));
    (parents.split('.').filter(|p| !p.is_empty()), name)
}

/// The type of the object that `path` is in.
fn parent(path: &'static str) -> Option<ContractType> {
    let root = ContractType::AccountSettingsInformation;
    split(path).0.try_fold(root, |object, name| {
        let field = object.fields().iter().find(|(field, _)| *field == name)?;
        match field.1 {
            Shape::Object(inner) => Some(inner),
            _ => None,
        }
    })
}

/// The name of the object that says whether `path` can be changed, if the
/// contract has one. That of `textTabsEnabled` is `textTabsMetadata`.
fn metadata(path: &'static str) -> Option<&'static str> {
    let (_, name) = split(path);
    let fields = parent(path)?.fields();
    let short = name.strip_suffix("Enabled").unwrap_or(name);
    [name, short].into_iter().find_map(|name| {
        let wanted = format!("{name}Metadata");
        let is_it = |(field, shape): &&(&str, Shape)| {
            field.eq_ignore_ascii_case(&wanted)
                && *shape == Shape::Object(ContractType::SettingsMetadata)
        };
        fields.iter().find(is_it).map(|(field, _)| *field)
    })
}

/// The settings as the caller gets them, read in a transaction of their own.
async fn read(state: &ApiState, caller: &Caller) -> Result<Map<String, Value>, ApiError> {
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let current = Current::read(&mut *tx, state, caller.account.id).await?;
    tx.rollback().await.map_err(store_error)?;
    Ok(current.answer(caller.viewer.admin))
}

/// `Settings_GetSettings`.
pub async fn get_settings(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(Value::Object(read(&state, &caller).await?)))
}

/// `TabSettings_GetTabSettings`: the same data as in `/settings`.
pub async fn get_tab_settings(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
) -> Result<Json<Value>, ApiError> {
    let mut settings = read(&state, &caller).await?;
    Ok(Json(settings.remove(TABS).unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{ROWS, metadata, parent, split};

    #[test]
    fn every_row_is_in_the_contract() {
        let paths: BTreeSet<_> = ROWS.iter().map(|row| row.path).collect();
        assert_eq!(paths.len(), ROWS.len(), "a path is there twice");
        for path in paths {
            let object = parent(path).unwrap_or_else(|| panic!("{path}"));
            let name = split(path).1;
            assert!(
                object.fields().iter().any(|(field, _)| *field == name),
                "{path}"
            );
        }
    }

    #[test]
    fn metadata_names_are_the_contracts() {
        for (path, expected) in [
            ("signDateFormat", Some("signDateFormatMetadata")),
            // `inSessionEnabledMetadata` keeps the word, and tabs drop it.
            ("inSessionEnabled", Some("inSessionEnabledMetadata")),
            (
                "tabAccountSettings.checkboxTabsEnabled",
                Some("checkBoxTabsMetadata"),
            ),
            (
                "tabAccountSettings.allowTabOrder",
                Some("allowTabOrderMetadata"),
            ),
            (
                "accessCodeFormat.minimumLength",
                Some("minimumLengthMetadata"),
            ),
            ("bulkSendMaxCopiesInBatch", None),
            ("accountNotification.reminders.reminderDelay", None),
        ] {
            assert_eq!(metadata(path), expected, "{path}");
        }
    }
}
