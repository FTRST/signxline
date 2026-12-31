//! `/settings/password_rules` (Plan 3.5 spec §4): what a password has to have
//! that somebody sets for a user of the account. Only the operator does so yet,
//! with `signxline`, which asks [`password_rules`].

use std::sync::Arc;

use axum::Json;
use axum::extract::{Request, State};
use serde_json::{Map, Value, json};
pub use signxline_core::password_rules::PasswordRules;
use signxline_core::{AccountId, UserId};
use signxline_store::{AccountChange, Tx};

use crate::account_settings::{Kind, VERSION, admin_only, body_of, check_stored, invalid};
use crate::envelopes::{client_ip, now_millis, store_error};
use crate::error::ApiError;
use crate::guard::Caller;
use crate::json::parse_json;
use crate::names::{ContractType, PasswordRules as PasswordRulesBody};
use crate::state::ApiState;

const TYPE: &str = "passwordStrengthType";
const LENGTH: &str = "minimumPasswordLength";

/// The section of `account.settings`.
const SECTION: &str = "password";

/// The action of a change of the rules in `account_change`.
const ACTION: &str = "password_rules";

const CUSTOM: &str = "custom";

/// The types with values of their own.
const NAMED: [(&str, PasswordRules); 3] = [
    ("basic", PasswordRules::BASIC),
    ("medium", PasswordRules::MEDIUM),
    ("strong", PasswordRules::STRONG),
];

const STRENGTH: Kind = Kind::Word {
    words: &["basic", "medium", "strong", CUSTOM],
    later: &[],
};

const SHORTEST: u32 = 6;
const LONGEST: u32 = 15;

/// Facts: no password expires, and there are no security questions.
const FIXED: [(&str, Kind, &str); 3] = [
    ("expirePassword", Kind::Flag, "false"),
    ("minimumPasswordAgeDays", Kind::Number(u32::MAX), "0"),
    ("questionsRequired", Kind::Number(u32::MAX), "0"),
];

/// A rule that has a value of its own.
struct Rule {
    name: &'static str,
    kind: Kind,
    get: fn(&PasswordRules) -> String,
    set: fn(&mut PasswordRules, &str),
}

macro_rules! flag {
    ($name:literal, $field:ident) => {
        Rule {
            name: $name,
            kind: Kind::Flag,
            get: |rules| rules.$field.to_string(),
            set: |rules, value| rules.$field = value == "true",
        }
    };
}

const RULES: [Rule; 6] = [
    Rule {
        name: LENGTH,
        kind: Kind::Number(LONGEST),
        get: |rules| rules.min.to_string(),
        set: |rules, value| rules.min = value.parse().unwrap_or(LONGEST),
    },
    flag!("passwordIncludeDigit", digit),
    flag!("passwordIncludeDigitOrSpecialCharacter", digit_or_special),
    flag!("passwordIncludeLowerCase", lower),
    flag!("passwordIncludeSpecialCharacter", special),
    flag!("passwordIncludeUpperCase", upper),
];

impl Rule {
    /// Whether an admin may set `value`.
    fn check(&self, value: &str) -> Result<(), ApiError> {
        self.kind.check(self.name, value)?;
        if self.name == LENGTH && value.parse().is_ok_and(|n: u32| n < SHORTEST) {
            return Err(invalid(self.name));
        }
        Ok(())
    }
}

fn named(strength: &str) -> Option<PasswordRules> {
    let mut named = NAMED.iter();
    named
        .find(|(name, _)| *name == strength)
        .map(|(_, rules)| *rules)
}

/// An account's type and what it stands for.
#[derive(Clone, PartialEq)]
struct Current {
    strength: String,
    rules: PasswordRules,
}

impl Current {
    /// From `account.settings`. The error is the place that no version so far
    /// has written.
    fn new(stored: &Map<String, Value>) -> Result<Self, String> {
        let damaged = |name: &str| format!("{SECTION}.{name}");
        let section = stored.get(SECTION);
        let strength = match section.and_then(|s| s.get(TYPE)) {
            None if section.is_some_and(|s| s.as_object().is_none_or(|s| !s.is_empty())) => {
                return Err(damaged(TYPE));
            }
            None => "basic".to_owned(),
            Some(value) => STRENGTH.load(value).ok_or_else(|| damaged(TYPE))?,
        };
        if let Some(rules) = named(&strength) {
            return Ok(Current { strength, rules });
        }
        let mut rules = PasswordRules::BASIC;
        for rule in &RULES {
            let value = section.and_then(|s| s.get(rule.name));
            let value = value.and_then(|value| rule.kind.load(value));
            let value = value.filter(|value| rule.check(value).is_ok());
            (rule.set)(&mut rules, &value.ok_or_else(|| damaged(rule.name))?);
        }
        Ok(Current { strength, rules })
    }

    /// The section to store. A named type's values are ours, so they aren't.
    fn store(&self) -> Value {
        let mut section = json!({ TYPE: self.strength });
        if self.strength == CUSTOM {
            for rule in &RULES {
                section[rule.name] = rule.kind.store(&(rule.get)(&self.rules));
            }
        }
        section
    }

    /// The rules after `body`, an `accountPasswordRules`. The error is about the
    /// first property that can't be taken, in the order of the contract.
    fn changed(&self, body: &Map<String, Value>) -> Result<Current, ApiError> {
        let sent = |name: &str| body.get(name).filter(|value| !value.is_null());
        let strength = match sent(TYPE) {
            Some(value) => {
                let strength = STRENGTH.read(TYPE, value)?;
                STRENGTH.check(TYPE, &strength)?;
                strength
            }
            None => self.strength.clone(),
        };
        // The values of a named type can't change. Others start from those in
        // force.
        let fixed = named(&strength);
        let mut rules = fixed.unwrap_or(self.rules);
        for (name, _) in ContractType::AccountPasswordRules.fields() {
            let Some(value) = sent(name) else { continue };
            if *name == TYPE || name.ends_with("Metadata") {
                continue;
            }
            if let Some(rule) = RULES.iter().find(|rule| rule.name == *name) {
                let value = rule.kind.read(name, value)?;
                if value == (rule.get)(&rules) {
                    continue;
                }
                rule.check(&value)?;
                if fixed.is_some() {
                    return Err(invalid(name));
                }
                (rule.set)(&mut rules, &value);
            } else if let Some((_, kind, fact)) = FIXED.iter().find(|(fact, ..)| fact == name) {
                if kind.read(name, value)? != *fact {
                    return Err(ApiError::UnsupportedOption((*name).to_owned()));
                }
            } else {
                return Err(ApiError::UnsupportedOption((*name).to_owned()));
            }
        }
        Ok(Current { strength, rules })
    }

    /// The old and the new value of each property that differs in `new`.
    fn record(&self, new: &Current) -> Value {
        let mut record = json!({});
        if self.strength != new.strength {
            record[TYPE] = json!({"old": self.strength, "new": new.strength});
        }
        for Rule {
            name, kind, get, ..
        } in &RULES
        {
            let (old, new) = (get(&self.rules), get(&new.rules));
            if old != new {
                record[*name] = json!({"old": kind.store(&old), "new": kind.store(&new)});
            }
        }
        record
    }

    /// The contract's `accountPasswordRules`.
    fn answer(&self) -> Value {
        let mut answer = json!({
            TYPE: self.strength,
            "passwordStrengthTypeMetadata": {"options": options()},
            "minimumPasswordLengthMetadata": {
                "minimumLength": SHORTEST.to_string(),
                "maximumLength": LONGEST.to_string(),
            },
        });
        for rule in &RULES {
            answer[rule.name] = json!((rule.get)(&self.rules));
        }
        for (name, _, value) in FIXED {
            answer[name] = json!(value);
        }
        answer
    }
}

/// The types, each with its values. Those of `custom` are the least it takes.
fn options() -> Vec<Value> {
    let custom = (CUSTOM, PasswordRules::BASIC);
    let types = NAMED.into_iter().chain([custom]);
    let option = |(name, rules): (&str, PasswordRules)| {
        let mut option = json!({ "name": name });
        for rule in &RULES {
            let name = if rule.name == LENGTH {
                "minimumLength"
            } else {
                rule.name
            };
            option[name] = json!((rule.get)(&rules));
        }
        option
    };
    types.map(option).collect()
}

/// `account.settings` of `account` with the rules in it.
async fn read(
    tx: &mut dyn Tx,
    account: AccountId,
) -> Result<(Map<String, Value>, Current), ApiError> {
    let row = tx.get_account(account).await.map_err(store_error)?;
    let row = row.ok_or_else(|| ApiError::internal("password rules", &"no such account"))?;
    let read = check_stored(row.settings).and_then(|stored| {
        let current = Current::new(&stored)?;
        Ok((stored, current))
    });
    read.map_err(|place| {
        // Never the defaults: they could be weaker.
        let error = format!("account {account}: {place} is damaged");
        ApiError::internal("password rules", &error)
    })
}

/// The rules of each account that `user` belongs to, as `tx` sees them; the
/// default ones for a user without an account. A new password has to pass all.
pub async fn password_rules(tx: &mut dyn Tx, user: UserId) -> anyhow::Result<Vec<PasswordRules>> {
    let mut rules = Vec::new();
    for membership in tx.memberships_for_user(user).await? {
        let account = membership.account_id;
        let read = read(tx, account).await;
        let (_, current) = read.map_err(|_| {
            anyhow::anyhow!("the password rules of account {account} can't be read")
        })?;
        rules.push(current.rules);
    }
    if rules.is_empty() {
        rules.push(PasswordRules::BASIC);
    }
    Ok(rules)
}

/// `AccountPasswordRules_GetAccountPasswordRules`.
pub async fn get_password_rules(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let (_, current) = read(&mut *tx, caller.account.id).await?;
    tx.rollback().await.map_err(store_error)?;
    Ok(Json(current.answer()))
}

/// `AccountPasswordRules_PutAccountPasswordRules`: only what is sent changes.
/// Passwords that are set already stay valid.
pub async fn put_password_rules(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    admin_only(&caller)?;
    let client_ip = client_ip(&req);
    let PasswordRulesBody(body) = parse_json(&body_of(req).await?)?;
    let account = caller.account.id;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let held = caller.hold(&mut *tx).await?;
    // Before anything is read, so that no other admin's change is lost.
    let locked = tx.lock_account_settings(account).await;
    locked.map_err(store_error)?;
    let (mut stored, current) = read(&mut *tx, account).await?;
    let new = current.changed(&body)?;
    if new == current {
        tx.rollback().await.map_err(store_error)?;
        return Ok(Json(current.answer()));
    }
    stored.insert("version".to_owned(), json!(VERSION));
    stored.insert(SECTION.to_owned(), new.store());
    let stored = Value::Object(stored);
    let written = tx.set_account_settings(account, &stored).await;
    written.map_err(store_error)?;
    let user = &caller.guard.principal.user;
    let recorded = tx
        .append_account_change(&AccountChange {
            account_id: account,
            at: now_millis(&*state.oauth.clock),
            actor: Some((user.id, user.name.clone())),
            client_ip,
            action: ACTION.to_owned(),
            details: current.record(&new),
        })
        .await;
    recorded.map_err(store_error)?;
    tx.commit_for(held).await.map_err(store_error)?;
    tracing::info!(%account, user = %user.id, "password rules changed");
    Ok(Json(new.answer()))
}
