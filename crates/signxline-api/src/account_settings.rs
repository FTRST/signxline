//! The account's settings (Plan 3.5 spec §3, §6, §8): `/settings` and
//! `/settings/tabs`.
//!
//! [`ROWS`] has every property that is shown. A property of the contract
//! without a row is not offered: it is left out of the answer and refused in a
//! request. So the API never says that something is on when it does nothing.
//!
//! `account.settings` holds only what an admin has set, by section:
//! `{"version": 1, "settings": {}, "notification": {}, "accessCode": {},
//! "tabs": {}, "password": {}}`. What is missing has its default. The date format
//! has a column of its own, `account.date_format`.
//!
//! Every value is a string, as the contract types it. An object that goes with
//! a property and is called `…Metadata` in the contract says whether the caller
//! may change it.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Request, State};
use serde_json::{Map, Value, json};
use signxline_core::access_code::CodeFormat;
use signxline_core::tabs::{TabSwitches, TabType};
use signxline_core::{AccountId, Secret};
use signxline_store::{AccountChange, AccountFields, AccountSetup, DateSettings, TabKind, Tx};
use time::OffsetDateTime;

use crate::envelopes::{client_ip, now_millis, optional_json_body, store_error};
use crate::error::ApiError;
use crate::fields::asks;
use crate::guard::Caller;
use crate::json::{de_str_or_bool, de_str_or_num, parse_json};
use crate::names::{AccountSettings, ContractType, Shape, TabSettings};
use crate::state::ApiState;

/// The object with an envelope's default expiry.
const EXPIRATIONS: &str = "accountNotification.expirations.";

const SIGN_DATE_FORMAT: &str = "signDateFormat";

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

/// The contract's other date formats. We can't print them yet.
const LATER_DATE_FORMATS: &[&str] = &[
    "d/M/yyyy",
    "dd-MM-yy",
    "dd-MMM-yy",
    "dd-MMM-yyyy",
    "dd MMMM yyyy",
    "M/d/yyyy",
    "MM/dd/yy",
    "MMM-dd-yyyy",
    "MMM d, yyyy",
    "MMMM d, yyyy",
    "yyyy-MMM-dd",
    "yyyy MMMM d",
];

/// Not shown, but no error while they ask for nothing, as on an envelope.
const SILENT: &[&str] = &[
    "accountNotification.reminders.maximumReminderCount",
    "accountNotification.reminders.smartReminderEnabled",
];

/// The action of a change of settings in `account_change`.
const SETTINGS_ACTION: &str = "settings";

/// The version of what `account.settings` holds.
pub(crate) const VERSION: u32 = 1;

/// The longest expiry, warning and reminder time, in days (D-0252).
const MAX_DAYS: u32 = 3650;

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
    Enforced,
    /// A fact about this server or this account.
    Fixed,
}

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    /// `true` or `false`.
    Flag,
    /// An integer from 0 to this.
    Number(u32),
    /// One of `words`. Those in `later` are in the contract but not built.
    Word {
        words: &'static [&'static str],
        later: &'static [&'static str],
    },
    Text,
}

impl Kind {
    /// The value sent at `path`, as an answer shows it.
    pub(crate) fn read(self, path: &str, value: &Value) -> Result<String, ApiError> {
        let wrong_type = || ApiError::InvalidRequestBody {
            path: Some(path.to_owned()),
        };
        match self {
            Kind::Flag => match de_str_or_bool(value) {
                Ok(flag) => Ok(flag.to_string()),
                Err(_) => Err(wrong_type()),
            },
            Kind::Number(_) => {
                let text = de_str_or_num(value).map_err(|_| wrong_type())?;
                let digits = text.bytes().all(|b| b.is_ascii_digit());
                match text.parse::<u32>() {
                    Ok(number) if digits => Ok(number.to_string()),
                    _ => Err(invalid(path)),
                }
            }
            Kind::Word { .. } | Kind::Text => {
                value.as_str().map(str::to_owned).ok_or_else(wrong_type)
            }
        }
    }

    /// Whether an admin may set `value` at `path`.
    pub(crate) fn check(self, path: &str, value: &str) -> Result<(), ApiError> {
        match self {
            Kind::Number(max) if value.parse().is_ok_and(|n: u32| n > max) => Err(invalid(path)),
            Kind::Word { later, .. } if later.contains(&value) => {
                Err(ApiError::UnsupportedOption(path.to_owned()))
            }
            Kind::Word { words, .. } if !words.contains(&value) => Err(invalid(path)),
            _ => Ok(()),
        }
    }

    /// `value` as it is stored.
    pub(crate) fn store(self, value: &str) -> Value {
        match self {
            Kind::Flag => json!(value == "true"),
            Kind::Number(_) => value.parse::<u32>().map_or(Value::Null, |n| json!(n)),
            Kind::Word { .. } | Kind::Text => json!(value),
        }
    }

    /// The inverse of [`Kind::store`]. None if it can't have made `stored`.
    pub(crate) fn load(self, stored: &Value) -> Option<String> {
        let value = match stored {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        (self.store(&value) == *stored && self.check("", &value).is_ok()).then_some(value)
    }
}

pub(crate) fn invalid(path: &str) -> ApiError {
    ApiError::InvalidParameterAt {
        path: path.to_owned(),
    }
}

/// `account.settings`, if its outer form is one that we write. The error is the
/// place that isn't.
pub(crate) fn check_stored(stored: Value) -> Result<Map<String, Value>, String> {
    let Value::Object(stored) = stored else {
        return Err("the whole".to_owned());
    };
    if !stored.is_empty() && stored.get("version") != Some(&json!(VERSION)) {
        return Err("version".to_owned());
    }
    for section in ["settings", "notification", "accessCode", "tabs", "password"] {
        if stored.get(section).is_some_and(|value| !value.is_object()) {
            return Err(section.to_owned());
        }
    }
    Ok(stored)
}

/// Where the value comes from while no admin has set one.
#[derive(Clone, Copy)]
enum Origin {
    Is(&'static str),
    Of(fn(&Facts) -> String),
}

/// What values come from, besides constants.
struct Facts {
    has_provider: bool,
    has_whatsapp: bool,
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

const fn enforced(path: &'static str, kind: Kind, value: Origin) -> Property {
    Property {
        path,
        kind,
        class: Class::Enforced,
        value,
    }
}

const fn switch(path: &'static str, value: &'static str) -> Property {
    enforced(path, Kind::Flag, Origin::Is(value))
}

const fn on(path: &'static str) -> Property {
    fixed(path, Kind::Flag, Origin::Is("true"))
}

const fn off(path: &'static str) -> Property {
    fixed(path, Kind::Flag, Origin::Is("false"))
}

const fn only(words: &'static [&'static str]) -> Kind {
    Kind::Word { words, later: &[] }
}

/// A number of days, 0 by default.
const fn days(path: &'static str) -> Property {
    enforced(path, Kind::Number(MAX_DAYS), Origin::Is("0"))
}

/// Every property that is shown.
const ROWS: &[Property] = &[
    switch("allowSMSDelivery", "true"),
    switch("allowPhoneAuthentication", "true"),
    switch("allowWhatsAppDelivery", "true"),
    switch("allowSigningGroups", "true"),
    fixed("maximumSigningGroups", Kind::Number(50), Origin::Is("50")),
    fixed(
        "maximumUsersPerSigningGroup",
        Kind::Number(50),
        Origin::Is("50"),
    ),
    switch("canSelfBrandSend", "true"),
    switch("canSelfBrandSign", "true"),
    // Spec §3.2. The signing page and the PDF read this one from its column.
    enforced(
        SIGN_DATE_FORMAT,
        Kind::Word {
            words: DATE_FORMATS,
            later: LATER_DATE_FORMATS,
        },
        Origin::Of(|f| f.dates.date_format.clone()),
    ),
    enforced(
        "accountNotification.expirations.expireEnabled",
        Kind::Flag,
        Origin::Of(|f| (f.expiry_days != 0).to_string()),
    ),
    enforced(
        "accountNotification.expirations.expireAfter",
        Kind::Number(MAX_DAYS),
        Origin::Of(|f| f.expiry_days.to_string()),
    ),
    days("accountNotification.expirations.expireWarn"),
    switch("accountNotification.reminders.reminderEnabled", "false"),
    days("accountNotification.reminders.reminderDelay"),
    days("accountNotification.reminders.reminderFrequency"),
    switch("envelopeStampingDefaultValue", "false"),
    switch("accessCodeFormat.formatRequired", "false"),
    enforced(
        "accessCodeFormat.minimumLength",
        // An access code has at most 50 characters.
        Kind::Number(50),
        Origin::Is("0"),
    ),
    switch("accessCodeFormat.letterRequired", "false"),
    switch("accessCodeFormat.numberRequired", "false"),
    switch("accessCodeFormat.specialCharacterRequired", "false"),
    switch("allowBulkSend", "true"),
    switch("inSessionEnabled", "true"),
    switch("tabAccountSettings.textTabsEnabled", "true"),
    switch("tabAccountSettings.checkboxTabsEnabled", "true"),
    switch("tabAccountSettings.radioTabsEnabled", "true"),
    switch("tabAccountSettings.listTabsEnabled", "true"),
    switch("tabAccountSettings.noteTabsEnabled", "true"),
    switch("tabAccountSettings.numericalTabsEnabled", "true"),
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
    fixed("signTimeFormat", only(&["none"]), Origin::Is("none")),
    fixed(
        "documentConversionRestrictions",
        only(&["no_restrictions"]),
        Origin::Is("no_restrictions"),
    ),
    fixed(
        "accountName",
        Kind::Text,
        Origin::Of(|f| f.account_name.clone()),
    ),
    fixed(
        "signingSessionTimeout",
        Kind::Number(u32::MAX),
        Origin::Of(|f| f.idle_minutes.to_string()),
    ),
    fixed(
        "bulkSendMaxCopiesInBatch",
        Kind::Number(u32::MAX),
        Origin::Of(|_| crate::bulk::MAX_COPIES.to_string()),
    ),
    fixed(
        "bulkSendMaxUnprocessedEnvelopesCount",
        Kind::Number(u32::MAX),
        Origin::Of(|_| crate::bulk::LIMIT.to_string()),
    ),
    on("tabAccountSettings.tabDataLabelEnabled"),
    on("tabAccountSettings.tabLockingEnabled"),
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

/// What the settings mean for envelopes. Whoever acts on a setting reads this in
/// the transaction that uses it ([`rules`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Rules {
    pub(crate) notification: NotificationDefaults,
    /// `envelopeIdStamping` of an envelope that doesn't say.
    pub(crate) stamping: bool,
    /// None: any code is good.
    code_format: Option<CodeFormat>,
    bulk: bool,
    embedded: bool,
    /// Which types of fields can be added. Those that are there stay.
    pub(crate) tabs: TabSwitches,
}

impl Rules {
    /// Whether a sender may give a recipient this code. The error names the
    /// field, never the code nor what it lacks.
    pub(crate) fn check_access_code(&self, code: &Secret) -> Result<(), ApiError> {
        match &self.code_format {
            Some(format) if !format.accepts(code) => Err(invalid("accessCode")),
            _ => Ok(()),
        }
    }

    /// Whether a list may be tested and sent. What was accepted goes out
    /// anyway.
    pub(crate) fn require_bulk(&self) -> Result<(), ApiError> {
        require(self.bulk, "allowBulkSend")
    }

    /// Whether a recipient may be given a `clientUserId`, and a draft that
    /// has one be sent. What is out goes on.
    pub(crate) fn require_embedded(&self) -> Result<(), ApiError> {
        require(self.embedded, "inSessionEnabled")
    }

    /// Whether these new fields may be written. They were made on an earlier
    /// read.
    pub(crate) fn require_tabs(
        &self,
        kinds: impl IntoIterator<Item = TabKind>,
    ) -> Result<(), ApiError> {
        kinds.into_iter().try_for_each(|kind| match kind {
            TabKind::Tab(t) => require_tab(&self.tabs, t),
            // Its group counts.
            TabKind::Radio => Ok(()),
        })
    }
}

/// Whether `switches` let a sender add a field of type `t`.
pub(crate) fn require_tab(switches: &TabSwitches, t: TabType) -> Result<(), ApiError> {
    require(switches.allows(t), tab_setting(t))
}

/// The setting that turns fields of type `t` off.
pub(crate) fn tab_setting(t: TabType) -> &'static str {
    match t {
        TabType::Text => "textTabsEnabled",
        TabType::Checkbox => "checkboxTabsEnabled",
        TabType::RadioGroup => "radioTabsEnabled",
        TabType::List => "listTabsEnabled",
        TabType::Note => "noteTabsEnabled",
        TabType::Numerical => "numericalTabsEnabled",
        // They have none.
        _ => TABS,
    }
}

fn require(on: bool, setting: &'static str) -> Result<(), ApiError> {
    on.then_some(())
        .ok_or(ApiError::AccountLacksPermissions { setting })
}

/// The account's default expiry and reminders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NotificationDefaults {
    /// Days before the first reminder and between the next ones.
    pub(crate) reminder: Option<(u16, u16)>,
    /// Days until the expiry, 0 for none.
    pub(crate) lifetime: u16,
    /// Days between the warning and the expiry, 0 for no warning.
    pub(crate) warning: u16,
}

/// The account's rules as `tx` sees them.
pub(crate) async fn rules(
    tx: &mut dyn Tx,
    state: &ApiState,
    account: AccountId,
) -> Result<Rules, ApiError> {
    Ok(rules_and_fields(tx, state, account).await?.0)
}

/// The same with the account's custom fields, both of one moment.
pub(crate) async fn rules_and_fields(
    tx: &mut dyn Tx,
    state: &ApiState,
    account: AccountId,
) -> Result<(Rules, AccountFields), ApiError> {
    let setup = tx.account_setup(account).await.map_err(store_error)?;
    let fields = setup.fields.clone();
    Ok((Current::of(setup, state, account)?.rules(), fields))
}

/// A value that a request changes.
struct Change {
    /// Its place in the rows.
    row: usize,
    new: String,
}

/// The settings of an account, as one transaction sees them.
struct Current<'r> {
    has_provider: bool,
    has_whatsapp: bool,
    /// [`ROWS`], except in tests.
    rows: &'r [Property],
    /// The value of each row, in their order.
    values: Vec<String>,
    dates: DateSettings,
    /// `account.settings`, with what this version doesn't know.
    stored: Map<String, Value>,
}

impl Current<'static> {
    async fn read(tx: &mut dyn Tx, state: &ApiState, account: AccountId) -> Result<Self, ApiError> {
        let setup = tx.account_setup(account).await.map_err(store_error)?;
        Current::of(setup, state, account)
    }

    fn of(setup: AccountSetup, state: &ApiState, account: AccountId) -> Result<Self, ApiError> {
        let facts = Facts {
            has_provider: state.sms.is_some(),
            has_whatsapp: state.whatsapp,
            account_name: setup.name,
            dates: setup.dates,
            expiry_days: state.config.default_expiry_days,
            idle_minutes: state.session_idle.as_secs() / 60,
        };
        Current::new(ROWS, facts, setup.settings).map_err(|place| {
            // Never the defaults: that could turn a rule off.
            let error = format!("account {account}: {place} is damaged");
            ApiError::internal("account settings", &error)
        })
    }
}

impl<'r> Current<'r> {
    /// The error is the place in `stored` that no version so far has written.
    fn new(rows: &'r [Property], facts: Facts, stored: Value) -> Result<Self, String> {
        let stored = check_stored(stored)?;
        let mut values = Vec::with_capacity(rows.len());
        for row in rows {
            let set = place(row).and_then(|(section, name)| stored.get(section)?.get(name));
            values.push(match (set, row.value) {
                (Some(set), _) => row.kind.load(set).ok_or_else(|| row.path.to_owned())?,
                (None, Origin::Is(value)) => value.to_owned(),
                (None, Origin::Of(value)) => value(&facts),
            });
        }
        let current = Current {
            rows,
            values,
            has_provider: facts.has_provider,
            has_whatsapp: facts.has_whatsapp,
            dates: facts.dates,
            stored,
        };
        // Also what no admin could have set together.
        match current.check() {
            Ok(()) => Ok(current),
            Err(_) => Err(EXPIRATIONS.to_owned()),
        }
    }

    /// What `body`, an `accountSettingsInformation`, changes. The error is about
    /// the first property that can't be taken, in the order of the contract.
    fn changes(&self, body: &Map<String, Value>) -> Result<Vec<Change>, ApiError> {
        let mut found = Vec::new();
        self.collect(
            ContractType::AccountSettingsInformation,
            "",
            body,
            &mut found,
        )?;
        Ok(found)
    }

    /// [`Current::changes`] for the `object` whose path is `at`.
    fn collect(
        &self,
        object: ContractType,
        at: &str,
        body: &Map<String, Value>,
        found: &mut Vec<Change>,
    ) -> Result<(), ApiError> {
        for (name, shape) in object.fields() {
            let Some(value) = body.get(*name).filter(|value| !value.is_null()) else {
                continue;
            };
            // It is only ever an answer.
            if name.ends_with("Metadata") {
                continue;
            }
            let path = format!("{at}{name}");
            if let Some(row) = self.rows.iter().position(|row| row.path == path) {
                found.extend(self.change(row, value)?);
                continue;
            }
            let inside = format!("{path}.");
            match shape {
                Shape::Object(inner)
                    if self.rows.iter().any(|row| row.path.starts_with(&inside)) =>
                {
                    let body = value
                        .as_object()
                        .ok_or(ApiError::InvalidRequestBody { path: Some(path) })?;
                    self.collect(*inner, &inside, body, found)?;
                }
                _ if SILENT.contains(&path.as_str()) && !asks(value).unwrap_or(true) => {}
                _ => return Err(ApiError::UnsupportedOption(path)),
            }
        }
        Ok(())
    }

    /// The change to `value`, or none if it is the value already. So a client may
    /// send back what it got, also a value that only the operator can set.
    fn change(&self, at: usize, value: &Value) -> Result<Option<Change>, ApiError> {
        let row = &self.rows[at];
        let new = row.kind.read(row.path, value)?;
        if new == self.shown(at) {
            return Ok(None);
        }
        // A number out of range is one also where no number can be set.
        if row.class == Class::Enforced || matches!(row.kind, Kind::Number(_)) {
            row.kind.check(row.path, &new)?;
        }
        if row.class == Class::Fixed || self.unavailable(row) {
            return Err(ApiError::UnsupportedOption(row.path.to_owned()));
        }
        Ok(Some(Change { row: at, new }))
    }

    /// Makes the changes, and returns the old and the new values for the record.
    fn apply(&mut self, changes: Vec<Change>) -> Map<String, Value> {
        let mut record = Map::new();
        for Change { row: at, new } in changes {
            let row = &self.rows[at];
            let new_value = row.kind.store(&new);
            match place(row) {
                Some((section, name)) => {
                    self.stored.insert("version".to_owned(), json!(VERSION));
                    let section = self.stored.entry(section).or_insert_with(|| json!({}));
                    section[name] = new_value.clone();
                }
                None => self.dates.date_format.clone_from(&new),
            }
            let old = std::mem::replace(&mut self.values[at], new);
            record.insert(
                row.path.to_owned(),
                json!({"old": row.kind.store(&old), "new": new_value}),
            );
        }
        // All three, as they were checked together: else the operator could
        // later change one of them, and they wouldn't fit.
        if record.keys().any(|path| path.starts_with(EXPIRATIONS)) {
            for (row, value) in self.rows.iter().zip(&self.values) {
                if let Some((section, name)) = place(row)
                    && row.path.starts_with(EXPIRATIONS)
                {
                    self.stored[section][name] = row.kind.store(value);
                }
            }
        }
        record
    }

    /// The rules between properties, after [`Current::apply`].
    fn check(&self) -> Result<(), ApiError> {
        if !self.flag("accountNotification.expirations.expireEnabled") {
            return Ok(());
        }
        let expiry = self.notification();
        if expiry.lifetime == 0 {
            return Err(invalid("accountNotification.expirations.expireAfter"));
        }
        if expiry.warning >= expiry.lifetime {
            return Err(invalid("accountNotification.expirations.expireWarn"));
        }
        Ok(())
    }

    fn value(&self, path: &str) -> &str {
        let mut values = self.rows.iter().zip(&self.values);
        let (_, value) = values
            .find(|(row, _)| row.path == path)
            .expect("a path of the table");
        value
    }

    fn flag(&self, path: &str) -> bool {
        self.value(path) == "true"
    }

    /// Of a row that an admin can change. None allows more than [`MAX_DAYS`].
    fn number(&self, path: &str) -> u16 {
        self.value(path).parse().expect("a small number")
    }

    fn rules(&self) -> Rules {
        Rules {
            notification: self.notification(),
            stamping: self.flag("envelopeStampingDefaultValue"),
            code_format: self.code_format(),
            bulk: self.flag("allowBulkSend"),
            embedded: self.flag("inSessionEnabled"),
            tabs: self.tab_switches(),
        }
    }

    fn tab_switches(&self) -> TabSwitches {
        let on = |t| self.flag(&format!("{TABS}.{}", tab_setting(t)));
        TabSwitches {
            text: on(TabType::Text),
            checkbox: on(TabType::Checkbox),
            radio: on(TabType::RadioGroup),
            list: on(TabType::List),
            note: on(TabType::Note),
            numerical: on(TabType::Numerical),
        }
    }

    fn code_format(&self) -> Option<CodeFormat> {
        self.flag("accessCodeFormat.formatRequired")
            .then(|| CodeFormat {
                min: self.number("accessCodeFormat.minimumLength").into(),
                letter: self.flag("accessCodeFormat.letterRequired"),
                digit: self.flag("accessCodeFormat.numberRequired"),
                special: self.flag("accessCodeFormat.specialCharacterRequired"),
            })
    }

    fn notification(&self) -> NotificationDefaults {
        let expires = self.flag("accountNotification.expirations.expireEnabled");
        let reminds = self.flag("accountNotification.reminders.reminderEnabled");
        let when = |on: bool, path| if on { self.number(path) } else { 0 };
        NotificationDefaults {
            reminder: reminds.then(|| {
                (
                    self.number("accountNotification.reminders.reminderDelay"),
                    self.number("accountNotification.reminders.reminderFrequency"),
                )
            }),
            lifetime: when(expires, "accountNotification.expirations.expireAfter"),
            warning: when(expires, "accountNotification.expirations.expireWarn"),
        }
    }

    fn unavailable(&self, row: &Property) -> bool {
        match row.path {
            "allowSMSDelivery" | "allowPhoneAuthentication" => !self.has_provider,
            "allowWhatsAppDelivery" => !self.has_whatsapp,
            _ => false,
        }
    }

    // Compare a request with what the admin sees, even during a provider outage.
    fn shown(&self, at: usize) -> &str {
        if self.unavailable(&self.rows[at]) {
            "false"
        } else {
            &self.values[at]
        }
    }

    /// The contract's `accountSettingsInformation`.
    fn answer(&self, admin: bool) -> Map<String, Value> {
        let mut answer = Map::new();
        for (at, row) in self.rows.iter().enumerate() {
            let value = self.shown(at);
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
                if let Kind::Word { words, .. } = row.kind {
                    about["options"] = json!(words);
                }
                object.insert(metadata.to_owned(), about);
            }
        }
        answer
    }
}

/// The section of `account.settings` and the name there of a value that an admin
/// can set. None for one that isn't stored there.
fn place(row: &Property) -> Option<(&'static str, &'static str)> {
    if row.class == Class::Fixed || row.path == SIGN_DATE_FORMAT {
        return None;
    }
    let (_, name) = split(row.path);
    let section = match row.path.split('.').next() {
        Some("accountNotification") => "notification",
        Some("accessCodeFormat") => "accessCode",
        Some(TABS) => "tabs",
        _ => "settings",
    };
    Some((section, name))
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
pub(crate) async fn read(
    state: &ApiState,
    caller: &Caller,
) -> Result<Map<String, Value>, ApiError> {
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let current = Current::read(&mut *tx, state, caller.account.id).await?;
    tx.rollback().await.map_err(store_error)?;
    Ok(current.answer(caller.viewer.is_admin()))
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

/// `Settings_PutSettings`: only what is sent changes. The answer has no body.
pub async fn put_settings(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    req: Request,
) -> Result<(), ApiError> {
    admin_only(&caller)?;
    let ip = client_ip(&req);
    let AccountSettings(body) = parse_json(&body_of(req).await?)?;
    write(&state, &caller, ip, &body).await?;
    Ok(())
}

/// `TabSettings_PutSettings`: as [`put_settings`] with only these settings, and
/// an error names their place there.
pub async fn put_tab_settings(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    admin_only(&caller)?;
    let ip = client_ip(&req);
    let TabSettings(tabs) = parse_json(&body_of(req).await?)?;
    let body = Map::from_iter([(TABS.to_owned(), Value::Object(tabs))]);
    let mut settings = write(&state, &caller, ip, &body).await?;
    Ok(Json(settings.remove(TABS).unwrap_or_default()))
}

/// A body that is empty changes nothing, with or without a `Content-Type`
/// (spec §8).
pub(crate) async fn body_of(req: Request) -> Result<Bytes, ApiError> {
    let body = optional_json_body(req).await?;
    Ok(if body.is_empty() {
        Bytes::from_static(b"{}")
    } else {
        body
    })
}

pub(crate) fn admin_only(caller: &Caller) -> Result<(), ApiError> {
    if caller.viewer.is_admin() {
        Ok(())
    } else {
        Err(ApiError::UserLacksPermissions)
    }
}

/// Changes what `body` asks for, all of it or nothing, with its record, and
/// returns the settings after it.
async fn write(
    state: &ApiState,
    caller: &Caller,
    client_ip: Option<String>,
    body: &Map<String, Value>,
) -> Result<Map<String, Value>, ApiError> {
    let account = caller.account.id;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let held = caller.hold(&mut *tx).await?;
    // Before anything is read, so that no other admin's change is lost.
    let locked = tx.lock_account_settings(account).await;
    locked.map_err(store_error)?;
    let mut current = Current::read(&mut *tx, state, account).await?;
    let changes = current.changes(body)?;
    if changes.is_empty() {
        tx.rollback().await.map_err(store_error)?;
        return Ok(current.answer(true));
    }
    let record = current.apply(changes);
    current.check()?;
    let names = record.keys().cloned().collect::<Vec<_>>().join(", ");
    let stored = Value::Object(current.stored.clone());
    let written = tx.set_account_settings(account, &stored).await;
    written.map_err(store_error)?;
    let written = tx.set_account_dates(account, &current.dates).await;
    written.map_err(store_error)?;
    let user = &caller.guard.principal.user;
    let change = AccountChange {
        account_id: account,
        at: now_millis(&*state.oauth.clock),
        actor: Some((user.id, user.name.clone())),
        client_ip,
        action: SETTINGS_ACTION.to_owned(),
        details: Value::Object(record),
    };
    let recorded = tx.append_account_change(&change).await;
    recorded.map_err(store_error)?;
    tx.commit_for(held).await.map_err(store_error)?;
    tracing::info!(%account, user = %user.id, properties = %names, "account settings changed");
    Ok(current.answer(true))
}

/// The operator's change of how the account writes dates. A new format is
/// recorded without a user. False if nothing changes.
pub async fn set_dates(
    tx: &mut dyn Tx,
    account: AccountId,
    change: impl FnOnce(&mut DateSettings) + Send,
    at: OffsetDateTime,
) -> anyhow::Result<bool> {
    tx.lock_account_settings(account).await?;
    let before = tx.account_dates(account).await?;
    let mut dates = before.clone();
    change(&mut dates);
    crate::complete::date(&dates, at)?;
    if dates == before {
        return Ok(false);
    }
    tx.set_account_dates(account, &dates).await?;
    if dates.date_format != before.date_format {
        let details = json!({
            SIGN_DATE_FORMAT: {"old": before.date_format, "new": dates.date_format},
        });
        tx.append_account_change(&AccountChange {
            account_id: account,
            at,
            actor: None,
            client_ip: None,
            action: SETTINGS_ACTION.to_owned(),
            details,
        })
        .await?;
    }
    Ok(true)
}

/// What an account may use of the configured provider.
#[derive(Clone, Copy, Default)]
pub(crate) struct Phones {
    pub sms: bool,
    pub whatsapp: bool,
    pub check: bool,
}

impl Phones {
    /// Whether messages may go to this number in its way.
    pub fn allows(self, phone: &signxline_store::Phone) -> bool {
        if phone.whatsapp() {
            self.whatsapp
        } else {
            self.sms
        }
    }
}

pub(crate) async fn phones(
    tx: &mut dyn Tx,
    state: &ApiState,
    account: AccountId,
) -> Result<Phones, ApiError> {
    if state.sms.is_none() {
        return Ok(Phones::default());
    }
    let c = Current::read(tx, state, account).await?;
    Ok(Phones {
        sms: c.flag("allowSMSDelivery"),
        whatsapp: state.whatsapp && c.flag("allowWhatsAppDelivery"),
        check: c.flag("allowPhoneAuthentication"),
    })
}
pub(crate) async fn allow_signing_groups(
    tx: &mut dyn Tx,
    state: &ApiState,
    account: AccountId,
) -> Result<bool, ApiError> {
    Ok(Current::read(tx, state, account)
        .await?
        .flag("allowSigningGroups"))
}

pub(crate) async fn can_brand(
    tx: &mut dyn Tx,
    state: &ApiState,
    account: AccountId,
) -> Result<bool, ApiError> {
    let current = Current::read(tx, state, account).await?;
    Ok(current.flag("canSelfBrandSign") || current.flag("canSelfBrandSend"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::{Map, Value, json};
    use signxline_store::DateSettings;

    use super::{
        Class, Current, Facts, NotificationDefaults, Property, ROWS, metadata, parent, split,
    };

    fn facts() -> Facts {
        Facts {
            has_provider: true,
            has_whatsapp: true,
            account_name: "Account".to_owned(),
            dates: DateSettings {
                date_format: "MM/dd/yyyy".to_owned(),
                time_zone: "UTC".to_owned(),
            },
            expiry_days: 120,
            idle_minutes: 20,
        }
    }

    /// The rows as if an admin could change all of them.
    fn enforced() -> Vec<Property> {
        let enforce = |row: &Property| Property {
            class: Class::Enforced,
            ..*row
        };
        ROWS.iter().map(enforce).collect()
    }

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn partial_updates_merge() {
        let rows = enforced();
        let mut stored = json!({});
        for (body, record, after) in [
            (
                json!({"accessCodeFormat": {"minimumLength": "6"}}),
                json!({"accessCodeFormat.minimumLength": {"old": 0, "new": 6}}),
                json!({"version": 1, "accessCode": {"minimumLength": 6}}),
            ),
            (
                json!({
                    "allowBulkSend": "false",
                    "accessCodeFormat": {"formatRequired": true, "minimumLength": 6},
                }),
                json!({
                    "allowBulkSend": {"old": true, "new": false},
                    "accessCodeFormat.formatRequired": {"old": false, "new": true},
                }),
                json!({
                    "version": 1,
                    "settings": {"allowBulkSend": false},
                    "accessCode": {"minimumLength": 6, "formatRequired": true},
                }),
            ),
            (
                json!({
                    "accountNotification": {"reminders": {"reminderDelay": 3}},
                    "tabAccountSettings": {"noteTabsEnabled": false},
                }),
                json!({
                    "accountNotification.reminders.reminderDelay": {"old": 0, "new": 3},
                    "tabAccountSettings.noteTabsEnabled": {"old": true, "new": false},
                }),
                json!({
                    "version": 1,
                    "settings": {"allowBulkSend": false},
                    "accessCode": {"minimumLength": 6, "formatRequired": true},
                    "notification": {"reminderDelay": 3},
                    "tabs": {"noteTabsEnabled": false},
                }),
            ),
        ] {
            let mut current = Current::new(&rows, facts(), stored).unwrap();
            let changes = current.changes(&object(body)).unwrap();
            assert_eq!(Value::Object(current.apply(changes)), record);
            stored = Value::Object(current.stored.clone());
            assert_eq!(stored, after);
            // What is read back is what was shown.
            let again = Current::new(&rows, facts(), stored.clone()).unwrap();
            assert_eq!(again.answer(true), current.answer(true));
        }
    }

    /// Until an admin sets a part of the expiry: then all of it is theirs.
    #[test]
    fn the_operator_sets_an_unset_expiry() {
        let operator = |expiry_days| Facts {
            expiry_days,
            ..facts()
        };
        let read = |days, stored: &Value| {
            let current = Current::new(ROWS, operator(days), stored.clone()).unwrap();
            current.check().unwrap();
            current.rules().notification
        };
        let expiry = |lifetime, warning| NotificationDefaults {
            reminder: None,
            lifetime,
            warning,
        };
        assert_eq!(read(120, &json!({})), expiry(120, 0));
        assert_eq!(read(0, &json!({})), expiry(0, 0));
        let mut current = Current::new(ROWS, operator(120), json!({})).unwrap();
        let body = json!({"accountNotification": {"expirations": {"expireWarn": 20}}});
        let changes = current.changes(&object(body)).unwrap();
        let record = current.apply(changes);
        assert_eq!(record.len(), 1, "only what the admin changed");
        let stored = Value::Object(current.stored);
        for days in [0, 10, 120] {
            assert_eq!(read(days, &stored), expiry(120, 20));
        }
    }

    /// Written by a later version of the same shape.
    #[test]
    fn unknown_settings_are_kept() {
        let rows = enforced();
        let stored = json!({"version": 1, "later": [1], "tabs": {"later": "x"}});
        let mut current = Current::new(&rows, facts(), stored).unwrap();
        let body = object(json!({"tabAccountSettings": {"textTabsEnabled": false}}));
        let changes = current.changes(&body).unwrap();
        current.apply(changes);
        assert_eq!(
            Value::Object(current.stored),
            json!({
                "version": 1,
                "later": [1],
                "tabs": {"later": "x", "textTabsEnabled": false},
            })
        );
    }

    #[test]
    fn damaged_values_are_refused() {
        let rows = enforced();
        for (section, name, value) in [
            ("settings", "allowBulkSend", json!("true")),
            ("settings", "allowBulkSend", json!(null)),
            ("accessCode", "minimumLength", json!("6")),
            ("accessCode", "minimumLength", json!(51)),
            ("accessCode", "minimumLength", json!(-1)),
            ("accessCode", "minimumLength", json!(1.0)),
            ("tabs", "textTabsEnabled", json!(1)),
        ] {
            let stored = json!({"version": 1, section: {name: value}});
            let error = Current::new(&rows, facts(), stored.clone()).err();
            let error = error.unwrap_or_else(|| panic!("{stored}"));
            assert!(error.ends_with(name), "{stored}: {error}");
        }
    }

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
