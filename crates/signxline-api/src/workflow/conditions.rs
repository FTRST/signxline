//! Conditional recipients: a signer whose identity earlier answers choose.
//!
//! The rules are stored as they were sent, checked. Their filters name fields
//! by the sender's words, and are tied to placed fields when the envelope is
//! sent, since an anchor has no field before.

use super::{Invalid, digits};
use crate::error::ApiError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use signxline_core::{
    conditions::{Answer, BoundCondition, BoundFilter, BoundRule, FieldType, OptionKey, Predicate},
    email::email_is_valid,
    envelope::{RecipientKind, RecipientState},
    tabs::TabType,
};
use signxline_store::{RecipientRow, StepRow, TabKind, TabRow};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Where a step's rule has them.
const RULE: &str = "routing";

/// Of one envelope.
const MAX_OPTIONS: usize = 8;
const MAX_CONDITIONS: usize = 32;
/// Of one condition.
const MAX_FILTERS: usize = 8;

#[derive(Clone, Debug, Deserialize)]
pub(super) struct RoutingInput {
    rules: Option<RulesInput>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RulesInput {
    conditional_recipients: Option<Vec<RuleInput>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuleInput {
    #[serde(default, deserialize_with = "crate::model::opt_str_or_num")]
    order: Option<String>,
    #[serde(default, deserialize_with = "crate::model::opt_str_or_num")]
    recipient_id: Option<String>,
    recipient_group: Option<GroupInput>,
    conditions: Option<Vec<ConditionInput>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GroupInput {
    group_name: Option<String>,
    group_message: Option<String>,
    recipients: Option<Vec<OptionInput>>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OptionInput {
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
    recipient_label: Option<String>,
    name: Option<String>,
    email: Option<String>,
    role_name: Option<String>,
    #[serde(default, deserialize_with = "crate::fields::asks")]
    signing_group_id: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConditionInput {
    #[serde(default, deserialize_with = "crate::model::opt_str_or_num")]
    order: Option<String>,
    recipient_label: Option<String>,
    filters: Option<Vec<FilterInput>>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilterInput {
    scope: Option<String>,
    #[serde(default, deserialize_with = "crate::model::opt_str_or_num")]
    recipient_id: Option<String>,
    #[serde(default, deserialize_with = "crate::model::opt_str_or_num")]
    tab_id: Option<String>,
    tab_label: Option<String>,
    tab_type: Option<String>,
    operator: Option<String>,
    /// A string, a boolean or a number.
    value: Option<Value>,
}

/// The conditional signer of an envelope, as its step stores it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Routing {
    /// Its `recipientId`.
    pub slot: u32,
    rules: Vec<Rule>,
    /// Once the envelope is sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bound: Option<Vec<BoundRule>>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Rule {
    order: u32,
    name: String,
    message: String,
    options: Vec<Choice>,
    conditions: Vec<Condition>,
}

/// If all of `when` hold, `signer` acts in the place of the person `slot`.
#[derive(Serialize)]
pub(crate) struct Branch<'a> {
    slot: String,
    signer: String,
    when: Vec<Premise<'a>>,
}

#[derive(Serialize)]
struct Premise<'a> {
    person: String,
    field: &'a str,
    operator: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<&'a str>,
}

/// Who may sign.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Choice {
    pub label: String,
    pub name: String,
    pub email: String,
    pub role: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Condition {
    order: u32,
    label: String,
    filters: Vec<Filter>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Filter {
    recipient: u32,
    #[serde(rename = "tabId")]
    id: String,
    #[serde(rename = "tabLabel")]
    label: String,
    #[serde(rename = "tabType")]
    kind: String,
    operator: String,
    value: Option<String>,
}

macro_rules! hidden {
    ($($name:ident),*) => {$(
        impl std::fmt::Debug for $name {
            /// Names, addresses and answers stay out of logs.
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(concat!(stringify!($name), "(..)"))
            }
        }
    )*};
}
hidden!(OptionInput, FilterInput, Routing);

fn text(value: Option<String>) -> Result<String, ApiError> {
    value.filter(|s| !s.trim().is_empty()).ok_or(Invalid)
}

fn number(value: Option<String>) -> Result<u32, ApiError> {
    digits(text(value)?.trim())
}

/// What the filters of a field type compare. None for a type that has no
/// answer to compare.
fn field_type(name: &str) -> Option<(TabType, FieldType)> {
    let found = TabType::ALL
        .into_iter()
        .find(|t| t.type_name().eq_ignore_ascii_case(name.trim()))?;
    let of = match found {
        TabType::Checkbox => FieldType::Checkbox,
        TabType::Text
        | TabType::Number
        | TabType::Numerical
        | TabType::Email
        | TabType::Date
        | TabType::List => FieldType::Text,
        _ => return None,
    };
    Some((found, of))
}

impl FilterInput {
    fn check(self) -> Result<Filter, ApiError> {
        if !text(self.scope)?.trim().eq_ignore_ascii_case("tabs") {
            return Err(Invalid);
        }
        let value = match self.value {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s),
            Some(v @ (Value::Bool(_) | Value::Number(_))) => Some(v.to_string()),
            Some(_) => return Err(Invalid),
        };
        let filter = Filter {
            recipient: number(self.recipient_id)?,
            id: self.tab_id.unwrap_or_default().trim().to_owned(),
            label: self.tab_label.unwrap_or_default(),
            kind: text(self.tab_type)?,
            operator: text(self.operator)?,
            value,
        };
        if filter.id.is_empty() && filter.label.is_empty() {
            return Err(Invalid);
        }
        filter.predicate()?;
        Ok(filter)
    }
}

impl Filter {
    fn predicate(&self) -> Result<Predicate, ApiError> {
        let (_, of) = field_type(&self.kind).ok_or(Invalid)?;
        Predicate::parse(&self.operator, self.value.as_deref(), of).ok_or(Invalid)
    }

    /// The one placed field it means. A client can name its tab by an ID of its
    /// own, which no answer of ours has: then the label has to do.
    fn bind(&self, tabs: &[TabRow]) -> Result<BoundFilter, ApiError> {
        let (kind, _) = field_type(&self.kind).ok_or(Invalid)?;
        let own = || {
            tabs.iter().filter(|t| {
                t.recipient_id == self.recipient && matches!(t.tab_type, TabKind::Tab(_))
            })
        };
        let by_id = own().find(|t| t.tab_id.to_string().eq_ignore_ascii_case(&self.id));
        let found = match by_id {
            Some(tab) if self.label.is_empty() || tab.label == self.label => tab,
            Some(_) => return Err(Invalid),
            None => {
                let mut named = own().filter(|t| !self.label.is_empty() && t.label == self.label);
                let first = named.next().ok_or(Invalid)?;
                if named.next().is_some() {
                    return Err(Invalid);
                }
                first
            }
        };
        if found.tab_type != TabKind::Tab(kind) {
            return Err(Invalid);
        }
        Ok(BoundFilter {
            placed_id: found.tab_id.0,
            recipient: self.recipient,
            predicate: self.predicate()?,
        })
    }

    fn value(&self) -> Value {
        json!({
            "scope": "tabs",
            "recipientId": self.recipient.to_string(),
            "tabId": self.id,
            "tabLabel": self.label,
            "tabType": self.kind,
            "operator": self.operator,
            "value": self.value,
        })
    }
}

impl OptionInput {
    fn check(self, slot: u32) -> Result<Choice, ApiError> {
        for field in [
            "deliveryMethod",
            "phoneNumber",
            "additionalNotifications",
            "identityVerification",
            "requireIdLookup",
            "idCheckConfigurationName",
            "smsAuthentication",
            "phoneAuthentication",
        ] {
            if let Some(v) = self.extra.get(field)
                && !v.is_null()
                && v != "email"
                && v != "false"
                && v != false
                && !v.as_array().is_some_and(Vec::is_empty)
            {
                return Err(ApiError::InvalidParameterAt { path: field.into() });
            }
        }
        if self.signing_group_id {
            return Err(ApiError::NotImplementedInThisRelease {
                field: "signingGroupId",
            });
        }
        let email = self.email.unwrap_or_default();
        if !email_is_valid(&email) {
            return Err(ApiError::InvalidEmailAddressForRecipient {
                recipient_id: slot.to_string(),
            });
        }
        Ok(Choice {
            label: text(self.recipient_label)?,
            name: text(self.name)?,
            email,
            role: self.role_name.unwrap_or_default(),
        })
    }
}

impl Choice {
    /// One person, however often they are listed.
    fn is(&self, name: &str, email: &str) -> bool {
        self.name.trim() == name.trim() && self.email.eq_ignore_ascii_case(email)
    }
}

impl RuleInput {
    fn check(self) -> Result<(u32, Rule), ApiError> {
        let slot = number(self.recipient_id)?;
        let group = self.recipient_group.ok_or(Invalid)?;
        let options = group.recipients.unwrap_or_default();
        let conditions = self.conditions.unwrap_or_default();
        if options.len() > MAX_OPTIONS || conditions.len() > MAX_CONDITIONS {
            return Err(Invalid);
        }
        let options = options.into_iter().map(|o| o.check(slot));
        let options = options.collect::<Result<Vec<Choice>, _>>()?;
        let labels: BTreeSet<&str> = options.iter().map(|o| o.label.as_str()).collect();
        let twice = options
            .iter()
            .enumerate()
            .any(|(i, o)| options[..i].iter().any(|p| p.is(&o.name, &o.email)));
        if options.is_empty() || labels.len() != options.len() || twice {
            return Err(Invalid);
        }
        let mut orders = BTreeSet::new();
        let mut checked = Vec::with_capacity(conditions.len());
        for c in conditions {
            let (order, label) = (number(c.order)?, text(c.recipient_label)?);
            let filters = c.filters.unwrap_or_default();
            if order == 0
                || !orders.insert(order)
                || !labels.contains(label.as_str())
                || filters.is_empty()
                || filters.len() > MAX_FILTERS
            {
                return Err(Invalid);
            }
            let filters = filters.into_iter().map(FilterInput::check);
            checked.push(Condition {
                order,
                label,
                filters: filters.collect::<Result<_, _>>()?,
            });
        }
        if checked.is_empty() {
            return Err(Invalid);
        }
        Ok((
            slot,
            Rule {
                order: number(self.order)?,
                name: group.group_name.unwrap_or_default(),
                message: group.group_message.unwrap_or_default(),
                options,
                conditions: checked,
            },
        ))
    }
}

impl RoutingInput {
    /// The slot of the first rule, as far as it can be read.
    pub(super) fn slot(&self) -> Option<u32> {
        let rules = self.rules.as_ref()?.conditional_recipients.as_ref()?;
        digits(rules.first()?.recipient_id.as_deref()?.trim()).ok()
    }

    /// Everything that needs neither the recipients nor their fields.
    pub(super) fn check(self) -> Result<Routing, ApiError> {
        let rules = self.rules.and_then(|r| r.conditional_recipients);
        let rules = rules.unwrap_or_default();
        if rules.is_empty() || rules.len() > MAX_OPTIONS {
            return Err(Invalid);
        }
        let mut slots = BTreeSet::new();
        let mut checked = Vec::with_capacity(rules.len());
        for rule in rules {
            let (slot, rule) = rule.check()?;
            slots.insert(slot);
            checked.push(rule);
        }
        let orders: BTreeSet<u32> = checked.iter().map(|r| r.order).collect();
        let sum = |of: fn(&Rule) -> usize| checked.iter().map(of).sum::<usize>();
        // One slot, and one order for each rule.
        if slots.len() != 1
            || orders.len() != checked.len()
            || sum(|r| r.options.len()) > MAX_OPTIONS
            || sum(|r| r.conditions.len()) > MAX_CONDITIONS
        {
            return Err(Invalid);
        }
        Ok(Routing {
            slot: slots.pop_first().ok_or(Invalid)?,
            rules: checked,
            bound: None,
        })
    }
}

impl Routing {
    /// Of a step, if it has one.
    pub(crate) fn of(step: &StepRow) -> Result<Option<Routing>, ApiError> {
        let stored = step.rule.get(RULE).cloned();
        let read = |e| ApiError::internal("conditional recipients", &e);
        stored.map(serde_json::from_value).transpose().map_err(read)
    }

    pub(crate) fn store(&self, step: &mut StepRow) -> Result<(), ApiError> {
        let value = serde_json::to_value(self).map_err(|_| ApiError::Internal)?;
        step.rule[RULE] = value;
        Ok(())
    }

    /// Who signs after which answers, for display.
    pub(crate) fn branches(&self) -> Vec<Branch<'_>> {
        let of = |rule: &'_ Rule, c: &'_ Condition| {
            let mut all = rule.options.iter();
            all.find(|o| o.label == c.label).map(|o| o.name.clone())
        };
        let mut all = Vec::new();
        for rule in &self.rules {
            for c in &rule.conditions {
                all.push(Branch {
                    slot: self.slot.to_string(),
                    signer: of(rule, c).unwrap_or_else(|| c.label.clone()),
                    when: c
                        .filters
                        .iter()
                        .map(|f| Premise {
                            person: f.recipient.to_string(),
                            field: &f.label,
                            operator: &f.operator,
                            value: f.value.as_deref(),
                        })
                        .collect(),
                });
            }
        }
        all
    }

    /// Whether a client asks for these same rules again.
    pub(crate) fn same(&self, other: &Routing) -> bool {
        self.slot == other.slot && self.rules == other.rules
    }

    /// Whether the slot is a signer at the step's routing order `order`, and the
    /// answers come from signers before it.
    pub(crate) fn fits(&self, order: u32, people: &[RecipientState]) -> bool {
        let signer = |id: u32| {
            let found = people.iter().find(|r| r.recipient_id == id);
            found.filter(|r| r.kind == RecipientKind::Signer)
        };
        let mut filters = self
            .rules
            .iter()
            .flat_map(|r| r.conditions.iter().flat_map(|c| &c.filters));
        signer(self.slot).is_some_and(|r| r.routing_order == order)
            && filters.all(|f| signer(f.recipient).is_some_and(|r| r.routing_order < order))
    }

    /// Ties each filter to its placed field. The step stands before the routing
    /// order `order`.
    pub(crate) fn bind(
        &mut self,
        order: u32,
        recipients: &[RecipientRow],
        tabs: &[TabRow],
    ) -> Result<(), ApiError> {
        let slot = recipients.iter().find(|r| r.recipient_id == self.slot);
        let slot = slot.ok_or(Invalid)?;
        if slot.has_phone() {
            return Err(ApiError::InvalidParameterAt {
                path: "conditionalRecipients".into(),
            });
        }
        if slot.group.is_some() {
            return Err(crate::signing_groups::bad_group(
                "A conditional recipient cannot be a group.",
            ));
        }
        let states: Vec<_> = recipients
            .iter()
            .map(|r| RecipientState::new(r.recipient_id, r.kind, Some(r.routing_order)))
            .collect();
        if !self.fits(order, &states)
            || slot.client_user_id.is_some()
            || slot.access_code_hash.is_some()
            || slot.host.is_some()
        {
            return Err(Invalid);
        }
        // Nobody signs twice at one order.
        let mut peers = recipients
            .iter()
            .filter(|r| r.routing_order == order && r.recipient_id != self.slot);
        if peers.any(|p| p.phone.is_none() && self.choices().any(|(_, o)| o.is(&p.name, &p.email)))
        {
            return Err(Invalid);
        }
        let condition = |c: &Condition| -> Result<_, ApiError> {
            Ok(BoundCondition {
                order: c.order,
                label: c.label.clone(),
                filters: c
                    .filters
                    .iter()
                    .map(|f| f.bind(tabs))
                    .collect::<Result<_, _>>()?,
            })
        };
        let rule = |r: &Rule| -> Result<_, ApiError> {
            Ok(BoundRule {
                order: r.order,
                conditions: r
                    .conditions
                    .iter()
                    .map(condition)
                    .collect::<Result<_, _>>()?,
            })
        };
        let bound = self.rules.iter().map(rule);
        self.bound = Some(bound.collect::<Result<_, _>>()?);
        Ok(())
    }

    pub(crate) fn bound(&self) -> Option<&[BoundRule]> {
        self.bound.as_deref()
    }

    /// The fields that decide.
    pub(crate) fn placed(&self) -> impl Iterator<Item = &BoundFilter> {
        let rules = self.bound.iter().flatten();
        rules.flat_map(|r| r.conditions.iter().flat_map(|c| &c.filters))
    }

    pub(crate) fn choices(&self) -> impl Iterator<Item = (OptionKey, &Choice)> {
        self.rules.iter().flat_map(|r| {
            r.options.iter().map(|o| {
                let key = OptionKey {
                    rule_order: r.order,
                    label: o.label.clone(),
                };
                (key, o)
            })
        })
    }

    pub(super) fn value(&self) -> Value {
        let rule = |r: &Rule| {
            let options = r.options.iter().map(|o| {
                json!({
                    "recipientLabel": o.label,
                    "name": o.name,
                    "email": o.email,
                    "roleName": o.role,
                })
            });
            let conditions = r.conditions.iter().map(|c| {
                json!({
                    "order": c.order.to_string(),
                    "recipientLabel": c.label,
                    "filters": c.filters.iter().map(Filter::value).collect::<Vec<_>>(),
                })
            });
            json!({
                "recipientId": self.slot.to_string(),
                "order": r.order.to_string(),
                "recipientGroup": {
                    "groupName": r.name,
                    "groupMessage": r.message,
                    "recipients": options.collect::<Vec<_>>(),
                },
                "conditions": conditions.collect::<Vec<_>>(),
            })
        };
        let rules: Vec<Value> = self.rules.iter().map(rule).collect();
        json!({"rules": {"conditionalRecipients": rules}})
    }
}

/// The answers in the fields of the signers who finished, by field.
pub(crate) struct Answers(BTreeMap<Uuid, Stored>);

enum Stored {
    Checked(bool),
    Text(String),
}

impl Answers {
    /// `tabs` as they are after the finish that is being decided.
    pub(crate) fn of(tabs: &[TabRow], finished: impl Fn(u32) -> bool) -> Answers {
        let of = |t: &TabRow| {
            let TabKind::Tab(kind) = t.tab_type else {
                return None;
            };
            let (_, of) = field_type(kind.type_name())?;
            Some(match of {
                FieldType::Checkbox => Stored::Checked(t.props.selected.unwrap_or(false)),
                // Its amount, not how the locale writes it.
                FieldType::Text => match &t.props.numerical {
                    Some(n) => Stored::Text(n.value.map(plain).unwrap_or_default()),
                    None => Stored::Text(t.value.clone()),
                },
            })
        };
        let done = tabs.iter().filter(|t| finished(t.recipient_id));
        Answers(done.filter_map(|t| Some((t.tab_id.0, of(t)?))).collect())
    }

    pub(crate) fn get(&self, f: &BoundFilter) -> Option<Answer<'_>> {
        Some(match self.0.get(&f.placed_id)? {
            Stored::Checked(checked) => Answer::Checked(*checked),
            Stored::Text(text) => Answer::Text(text),
        })
    }
}

/// Without separators between the thousands.
fn plain(amount: signxline_core::tabs::numerical::Amount) -> String {
    signxline_core::tabs::numerical::stored_text(amount).replace(',', "")
}

#[cfg(test)]
mod tests;
