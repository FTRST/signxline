//! The address for a text and the numbers used to prove identity are independent.
use crate::{
    envelopes::store_error, error::ApiError, guard::Caller, recipients::RecipientInput,
    state::ApiState,
};
use axum::{
    Json,
    extract::{Query, State},
};
use serde_json::{Value, json};
use signxline_store::{Phone, PhoneCheck, RecipientRow};
use std::sync::Arc;

const ID: &str = "fd2a2133-6361-4af4-91bf-034000000001";
fn bad(path: &str) -> ApiError {
    ApiError::InvalidParameterAt { path: path.into() }
}
fn number(v: &Value, field: &str) -> Result<Phone, ApiError> {
    let n = signxline_sms::Number::parse(
        v["countryCode"].as_str().unwrap_or_default(),
        v["number"].as_str().unwrap_or_default(),
    )
    .map_err(|_| bad(field))?;
    Ok(Phone {
        status: None,
        given: v.clone(),
        e164: n.e164().into(),
    })
}
fn legacy(v: &Value, field: &str) -> Result<String, ApiError> {
    let s = v.as_str().ok_or_else(|| bad(field))?.trim();
    let parsed = if let Some(s) = s.strip_prefix('+') {
        (1..=3)
            .filter_map(|i| Some((s.get(..i)?, s.get(i..)?)))
            .find_map(|(c, n)| signxline_sms::Number::parse(c, n).ok())
    } else {
        signxline_sms::Number::parse("1", s).ok()
    };
    parsed.map(|n| n.e164().into()).ok_or_else(|| bad(field))
}

/// The address for messages, if `way` names a way to a phone.
fn address(way: &str, v: &Value, field: &str) -> Result<Option<Phone>, ApiError> {
    let whatsapp = way.eq_ignore_ascii_case("WhatsApp");
    if !whatsapp && !way.eq_ignore_ascii_case("SMS") {
        return Ok(None);
    }
    let mut phone = number(v, field)?;
    if whatsapp {
        phone.e164.insert_str(0, signxline_store::WHATSAPP);
    }
    Ok(Some(phone))
}
/// The contract's word for the way to this number.
fn way(p: &Phone) -> &'static str {
    if p.whatsapp() { "WhatsApp" } else { "SMS" }
}

/// What a request says about the check of a recipient's phone.
pub(crate) struct CheckInput<'a> {
    pub required: bool,
    pub configuration: Option<&'a str>,
    pub sms: Option<&'a Value>,
    pub phone: Option<&'a Value>,
    pub identity: Option<&'a Value>,
    /// From the console, whose errors name the number.
    pub console: bool,
}

/// Why it can't be read, and the field to name.
pub(crate) enum CheckError {
    Configuration(String),
    NoNumber(String),
    Number(String),
}
impl From<CheckError> for ApiError {
    fn from(e: CheckError) -> Self {
        let (CheckError::Configuration(path)
        | CheckError::NoNumber(path)
        | CheckError::Number(path)) = e;
        Self::InvalidParameterAt { path }
    }
}

/// One to five.
fn numbers<'a>(list: &'a Value, path: &str) -> Result<&'a [Value], CheckError> {
    match list.as_array().map(Vec::as_slice) {
        None | Some([]) => Err(CheckError::NoNumber(path.into())),
        Some(list) if list.len() > 5 => Err(CheckError::Configuration(path.into())),
        Some(list) => Ok(list),
    }
}

impl CheckInput<'_> {
    pub fn read(&self) -> Result<Option<PhoneCheck>, CheckError> {
        let wrong = |path: &str| CheckError::Configuration(path.into());
        let old = self.sms.is_some() || self.phone.is_some() || self.configuration.is_some();
        if let Some(v) = self.identity {
            if old || self.required {
                return Err(wrong("identityVerification"));
            }
            if v["workflowId"] != ID {
                return Err(wrong("identityVerification.workflowId"));
            }
            let options = &v["inputOptions"];
            let o = &options[0];
            if options.as_array().map(Vec::len) != Some(1)
                || o["name"] != "phone_number_list"
                || o["valueType"] != "PhoneNumberList"
            {
                return Err(wrong("identityVerification.inputOptions"));
            }
            let path = "identityVerification.inputOptions.phoneNumberList";
            let numbers = numbers(&o["phoneNumberList"], path)?
                .iter()
                .map(|n| number(n, path).map(|p| p.e164))
                .collect::<Result<_, _>>()
                .map_err(|_| CheckError::Number(path.into()))?;
            return Ok(Some(PhoneCheck {
                numbers,
                given: json!({"identityVerification":v}),
            }));
        }
        if !old && !self.required {
            return Ok(None);
        }
        let (key, value) = match self.configuration {
            Some("SMS Auth $") if self.phone.is_none() => ("smsAuthentication", self.sms),
            Some("Phone Auth $") if self.sms.is_none() => ("phoneAuthentication", self.phone),
            _ => {
                return Err(wrong(if self.configuration.is_some() {
                    "idCheckConfigurationName"
                } else if self.sms.is_some() {
                    "smsAuthentication"
                } else if self.phone.is_some() {
                    "phoneAuthentication"
                } else {
                    "requireIdLookup"
                }));
            }
        };
        if !self.required {
            return Err(wrong("requireIdLookup"));
        }
        let value = value.ok_or_else(|| CheckError::NoNumber(key.into()))?;
        for k in ["recipMayProvideNumber", "recordVoicePrint"] {
            if !matches!(value.get(k), None | Some(Value::Bool(false))) && value[k] != "false" {
                return Err(wrong(k));
            }
        }
        let numbers = numbers(&value["senderProvidedNumbers"], key)?
            .iter()
            .enumerate()
            .map(|(i, n)| {
                legacy(n, key).map_err(|_| {
                    CheckError::Number(if self.console {
                        format!("check.numbers[{i}]")
                    } else {
                        key.into()
                    })
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Some(PhoneCheck {
            numbers,
            given: json!({"requireIdLookup":"true","idCheckConfigurationName":self.configuration,(key):value}),
        }))
    }
}

#[derive(Clone, Default)]
pub(crate) struct Contact {
    pub phone: Option<Phone>,
    pub also: Option<Phone>,
    pub check: Option<PhoneCheck>,
    delivery_given: bool,
    also_given: bool,
    check_given: bool,
}
impl std::fmt::Debug for Contact {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Contact(..)")
    }
}
impl Contact {
    pub fn read(r: &RecipientInput) -> Result<Self, ApiError> {
        let mut c = Self {
            delivery_given: r.delivery_method.is_some() || r.phone_number.is_some(),
            also_given: r.additional_notifications.is_some(),
            check_given: r.require_id_lookup.is_some() || r.identity_verification.is_some(),
            ..Self::default()
        };
        let method = r.delivery_method.as_deref().unwrap_or("email").trim();
        if method.eq_ignore_ascii_case("email") {
            if r.phone_number.is_some() {
                return Err(bad("phoneNumber"));
            }
        } else {
            let given = r.phone_number.as_ref().unwrap_or(&Value::Null);
            let phone = address(method, given, "phoneNumber")?;
            c.phone = Some(phone.ok_or_else(|| bad("deliveryMethod"))?);
        }
        if let Some(items) = &r.additional_notifications
            && !items.is_empty()
        {
            let wrong = || bad("additionalNotifications");
            if items.len() != 1 || c.phone.is_some() {
                return Err(wrong());
            }
            let also = address(
                items[0]["secondaryDeliveryMethod"]
                    .as_str()
                    .unwrap_or_default(),
                &items[0]["phoneNumber"],
                "additionalNotifications.phoneNumber",
            )?;
            c.also = Some(also.ok_or_else(wrong)?);
        }
        c.check = CheckInput {
            required: r.require_id_lookup == Some(true),
            configuration: r.id_check_configuration_name.as_deref(),
            sms: r.sms_authentication.as_ref(),
            phone: r.phone_authentication.as_ref(),
            identity: r.identity_verification.as_ref(),
            console: r.console_person,
        }
        .read()?;
        Ok(c)
    }
    pub fn apply(&self, r: &mut RecipientRow) {
        if self.delivery_given {
            r.phone = self.phone.clone();
            r.delivery = self.delivery();
            if r.phone.is_some() {
                r.also = None
            }
        }
        if self.also_given {
            r.also = self.also.clone()
        }
        if self.check_given {
            r.check = self.check.clone()
        }
    }
    pub fn delivery(&self) -> signxline_store::Delivery {
        if self.phone.is_some() {
            signxline_store::Delivery::Sms
        } else {
            signxline_store::Delivery::Email
        }
    }
}
pub fn show(r: &RecipientRow) -> Value {
    let mut v = r
        .check
        .as_ref()
        .map_or_else(|| json!({}), |c| c.given.clone());
    if let Some(p) = &r.phone {
        v["deliveryMethod"] = json!(way(p));
        v["phoneNumber"] = p.given.clone()
    }
    if let Some(p) = &r.also {
        v["deliveryMethod"] = json!("email");
        v["additionalNotifications"] =
            json!([{"secondaryDeliveryMethod":way(p),"phoneNumber":p.given}]);
        if let Some(status) = &p.status {
            v["additionalNotifications"][0]["secondaryDeliveryStatus"] = json!(status);
        }
    }
    let mut status = json!({});
    if let Some(result) = &r.access_result {
        status["accessCodeResult"] = result.clone();
    }
    if let (Some(check), Some(result)) = (&r.check, &r.phone_result) {
        let field = match check.key().0 {
            "sms" => "smsAuthResult",
            "phone" => "phoneAuthResult",
            _ => "identityVerificationResult",
        };
        status[field] = result.clone();
    }
    if status != json!({}) {
        v["recipientAuthenticationStatus"] = status;
    }
    v
}
/// Each copy brings the numbers of its own checks, but the contract has no number for texts.
pub fn reject_bulk(rows: &[RecipientRow]) -> Result<(), ApiError> {
    for r in rows {
        let field = if r.phone.is_some() {
            "deliveryMethod"
        } else if r.also.is_some() {
            "additionalNotifications"
        } else {
            continue;
        };
        return Err(ApiError::NotImplementedInThisRelease { field });
    }
    Ok(())
}

pub fn validate<'a>(
    rows: impl Iterator<Item = &'a RecipientRow>,
    old: &[RecipientRow],
    slot: Option<u32>,
    allowed: crate::account_settings::Phones,
) -> Result<(), ApiError> {
    let mut count = 0;
    for r in rows {
        let before = old.iter().find(|o| o.recipient_id == r.recipient_id);
        if before.is_some_and(|o| o.phone.is_some()) && !r.reachable() {
            return Err(bad("email"));
        }
        if !r.has_phone() {
            continue;
        }
        if r.group.is_some() {
            return Err(bad("signingGroupId"));
        }
        if r.host.is_some() {
            return Err(bad("inPersonSigners"));
        }
        if slot == Some(r.recipient_id) {
            return Err(bad("conditionalRecipients"));
        }
        if r.phone.is_some() && r.also.is_some() {
            return Err(bad("additionalNotifications"));
        }
        if let Some(phone) = r.messaged() {
            count += 1;
            if count > 10
                || (!allowed.allows(phone)
                    && !before.is_some_and(|o| {
                        o.number() == r.number()
                            && o.also.as_ref().map(|p| &p.e164) == r.also.as_ref().map(|p| &p.e164)
                    }))
            {
                return Err(bad(if r.phone.is_some() {
                    "deliveryMethod"
                } else {
                    "additionalNotifications"
                }));
            }
        }
        if let Some(c) = &r.check
            && (!r.kind.can_act()
                || (!allowed.check
                    && !before
                        .is_some_and(|o| o.check.as_ref().is_some_and(|v| v.key() == c.key()))))
        {
            return Err(bad(if c.given.get("identityVerification").is_some() {
                "identityVerification"
            } else {
                "requireIdLookup"
            }));
        }
    }
    Ok(())
}
pub(crate) async fn list(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    Query(q): Query<crate::users::Options>,
) -> Result<Json<Value>, ApiError> {
    let active = match q
        .get("identity_verification_workflow_status")
        .map(String::as_str)
    {
        None | Some("active" | "all") => true,
        Some("deactivated") => false,
        _ => return Err(bad("identity_verification_workflow_status")),
    };
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let enabled = crate::account_settings::phones(&mut *tx, &state, caller.account.id)
        .await?
        .check;
    tx.rollback().await.map_err(store_error)?;
    let mut items = vec![];
    if enabled && active {
        items.push(json!({"defaultName":"Phone Authentication","workflowId":ID,"inputOptions":[{"optionName":"phone_number_list","valueType":"PhoneNumberList"}]}))
    }
    Ok(Json(json!({"identityVerification":items})))
}
