//! Bulk sends (D-0258): one draft goes out as many envelopes, each with the
//! people and texts of one copy of a list. Lists and batches belong to the
//! member who made them, and nobody else gets them, an admin neither.
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use signxline_core::{
    AccountId, EnvelopeId,
    envelope::EnvelopeStatus,
    tabs::{TabType, value_check},
};
use signxline_store::{
    BulkBatch, BulkCopy, BulkList, BulkListSummary, NewJob, Owner, PhoneCheck, SigningGroupId,
    SourceState, StoreError, TabKind, Tx,
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::envelopes::{Gathered, PathParams, now_millis, path_param, store_error};
use crate::error::ApiError;
use crate::fields::{asks, asks_unless_email};
use crate::guard::Caller;
use crate::json::ApiJson;
use crate::model::{date_time, opt_str_or_num};
use crate::names::{BulkSendRequest, ContractType, RequestBody};
use crate::phone::{CheckError, CheckInput};
use crate::recipients::email_is_valid;
use crate::signing_groups::bad_group;
use crate::state::ApiState;
use crate::write::millis;

mod worker;
pub use worker::bulk_job;
pub(crate) use worker::{claim_copy, copy_authority, finish_copy};

/// The most copies in a list.
pub const MAX_COPIES: usize = 1000;
/// The largest list, in bytes of the request.
pub const LIST_LIMIT: usize = 4 << 20;
/// The longest name of a list, role, person or field, in characters.
const MAX_NAME: usize = 255;

type Reply = Result<Json<Value>, ApiError>;

/// The contract's `bulkSendingList`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListInput {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    bulk_copies: Option<Vec<CopyInput>>,
}

impl RequestBody for ListInput {
    const CONTRACT: ContractType = ContractType::BulkSendingList;
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CopyInput {
    #[serde(default)]
    email_subject: Option<String>,
    #[serde(default)]
    email_blurb: Option<String>,
    #[serde(default)]
    custom_fields: Option<Vec<FieldValue>>,
    #[serde(default)]
    recipients: Option<Vec<RecipientInput>>,
    #[serde(default, deserialize_with = "asks")]
    doc_gen_form_fields: bool,
    #[serde(default, deserialize_with = "asks")]
    prefill_tabs: bool,
}

/// Reads the listed fields that would change who signs or how, and keeps the
/// first that asks for something.
macro_rules! refused {
    ($($field:ident $name:literal $read:literal),* $(,)?) => {
        #[derive(Default, Deserialize)]
        struct Refused {
            $(#[serde(default, rename = $name, deserialize_with = $read)] $field: bool,)*
        }
        impl Refused {
            fn first(&self) -> Option<&'static str> {
                [$((self.$field, $name)),*].into_iter().find(|(asked, _)| *asked).map(|(_, name)| name)
            }
        }
    };
}
refused! {
    access_code "accessCode" "asks",
    client_user_id "clientUserId" "asks",
    additional "additionalNotifications" "asks",
    phone_number "phoneNumber" "asks",
    delivery_method "deliveryMethod" "asks_unless_email",
    email_notification "emailNotification" "asks",
    note "note" "asks",
    host_name "hostName" "asks",
    host_email "hostEmail" "asks",
    signer_name "signerName" "asks",
    id_check_input "idCheckInformationInput" "asks",
    social "socialAuthentications" "asks",
    providers "recipientSignatureProviders" "asks",
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecipientInput {
    #[serde(default)]
    role_name: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    recipient_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    signing_group_id: Option<String>,
    #[serde(default)]
    tabs: Option<Vec<TabValue>>,
    #[serde(flatten)]
    check: CheckFields,
    #[serde(flatten)]
    refused: Refused,
}

/// The check of the recipient's phone, as the list gave it.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CheckFields {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_check_configuration_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sms_authentication: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone_authentication: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_verification: Option<Value>,
}

impl CheckFields {
    /// Without what says nothing.
    fn given(mut self) -> Self {
        self.id_check_configuration_name = self
            .id_check_configuration_name
            .filter(|name| !name.trim().is_empty());
        for field in [
            &mut self.sms_authentication,
            &mut self.phone_authentication,
            &mut self.identity_verification,
        ] {
            if field
                .as_ref()
                .is_some_and(|v| v.is_null() || *v == json!({}))
            {
                *field = None;
            }
        }
        self
    }

    /// The contract has no `requireIdLookup` here: naming a check asks for it.
    fn read(&self) -> Result<Option<PhoneCheck>, ApiError> {
        CheckInput {
            required: self.id_check_configuration_name.is_some(),
            configuration: self.id_check_configuration_name.as_deref(),
            sms: self.sms_authentication.as_ref(),
            phone: self.phone_authentication.as_ref(),
            identity: self.identity_verification.as_ref(),
            console: false,
        }
        .read()
        .map_err(|e| match e {
            CheckError::Configuration(_) => ApiError::BulkSendInvalidIdCheck,
            CheckError::NoNumber(_) => ApiError::BulkSendPhoneNumberRequired,
            CheckError::Number(_) => ApiError::BulkSendPhoneNumberInvalid,
        })
    }
}

fn text<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    opt_str_or_num(d).map(Option::unwrap_or_default)
}

/// A custom field of the draft, and its value in this copy.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct FieldValue {
    #[serde(default, deserialize_with = "text")]
    pub name: String,
    #[serde(default, deserialize_with = "text")]
    pub value: String,
}

/// A text tab of the draft, and its value in this copy.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TabValue {
    #[serde(default, deserialize_with = "text")]
    pub tab_label: String,
    #[serde(default, deserialize_with = "text")]
    pub initial_value: String,
}

/// A checked copy, as it is stored and answered.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListCopy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_blurb: Option<String>,
    pub custom_fields: Vec<FieldValue>,
    pub recipients: Vec<CopyRecipient>,
}

/// Exactly one of the role and the ID is there, and in a list always the same.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CopyRecipient {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient_id: Option<String>,
    /// A person has a name and an address. A group has no address, and its own name if
    /// this is empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_group_id: Option<String>,
    #[serde(flatten)]
    pub check: CheckFields,
    pub tabs: Vec<TabValue>,
}

impl CopyRecipient {
    fn group(&self) -> Option<SigningGroupId> {
        let id = self.signing_group_id.as_ref()?;
        id.parse().ok().map(SigningGroupId)
    }
}

fn invalid<T>() -> Result<T, ApiError> {
    Err(ApiError::InvalidRequestParameter)
}

fn named(text: &str) -> bool {
    !text.trim().is_empty() && text.chars().count() <= MAX_NAME
}

/// Whether two of the names are the same, ignoring ASCII case.
fn repeats<'a>(names: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = HashSet::new();
    !names
        .map(str::to_ascii_lowercase)
        .all(|name| seen.insert(name))
}

fn check_recipient(
    input: RecipientInput,
    by_role: &mut Option<bool>,
) -> Result<CopyRecipient, ApiError> {
    if let Some(field) = input.refused.first() {
        return Err(ApiError::NotImplementedInThisRelease { field });
    }
    let given = |text: Option<String>| text.filter(|t| !t.trim().is_empty());
    let (role_name, recipient_id) = (given(input.role_name), given(input.recipient_id));
    let role = match (&role_name, &recipient_id) {
        (Some(role), None) if named(role) => true,
        (None, Some(id)) if id.parse::<u32>().is_ok_and(|n| n > 0) => false,
        _ => return invalid(),
    };
    if *by_role.get_or_insert(role) != role {
        return invalid();
    }
    let (name, email) = (given(input.name), given(input.email));
    let signing_group_id = match given(input.signing_group_id) {
        None => None,
        Some(id) => match id.trim().parse::<i64>() {
            Ok(n) if n > 0 => Some(n.to_string()),
            _ => return Err(bad_group("Expected a group ID.")),
        },
    };
    if name.as_ref().is_some_and(|n| !named(n)) {
        return invalid();
    }
    match &email {
        Some(_) if signing_group_id.is_some() => {
            return Err(bad_group("Leave email empty for a group."));
        }
        Some(email) if name.is_some() && !email_is_valid(email) => {
            return Err(ApiError::BulkSendEmailAddressNotValid);
        }
        _ if signing_group_id.is_some() || (name.is_some() && email.is_some()) => {}
        _ => return invalid(),
    }
    let check = input.check.given();
    if check.read()?.is_some() && signing_group_id.is_some() {
        return Err(bad_group("A group can't have a phone check."));
    }
    let tabs = input.tabs.unwrap_or_default();
    if tabs.iter().any(|t| t.tab_label.trim().is_empty())
        || repeats(tabs.iter().map(|t| &*t.tab_label))
    {
        return invalid();
    }
    // As the number that it is, so that 1 and 01 are one recipient.
    let recipient_id = recipient_id.map(|id| id.trim_start_matches('0').to_owned());
    Ok(CopyRecipient {
        role_name,
        recipient_id,
        name: name.unwrap_or_default(),
        email: email.unwrap_or_default(),
        signing_group_id,
        check,
        tabs,
    })
}

fn check_copy(input: CopyInput, by_role: &mut Option<bool>) -> Result<ListCopy, ApiError> {
    for (asked, field) in [
        (input.doc_gen_form_fields, "docGenFormFields"),
        (input.prefill_tabs, "prefillTabs"),
    ] {
        if asked {
            return Err(ApiError::NotImplementedInThisRelease { field });
        }
    }
    let custom_fields = input.custom_fields.unwrap_or_default();
    if custom_fields.iter().any(|f| !named(&f.name))
        || repeats(custom_fields.iter().map(|f| &*f.name))
    {
        return invalid();
    }
    let recipients = input
        .recipients
        .unwrap_or_default()
        .into_iter()
        .map(|r| check_recipient(r, by_role))
        .collect::<Result<Vec<_>, _>>()?;
    let key = |r: &'_ CopyRecipient| {
        r.role_name
            .clone()
            .or(r.recipient_id.clone())
            .unwrap_or_default()
    };
    let keys: Vec<_> = recipients.iter().map(key).collect();
    if repeats(keys.iter().map(|k| &**k)) {
        return Err(ApiError::BulkSendRecipientIdsMustBeUnique);
    }
    Ok(ListCopy {
        email_subject: input.email_subject,
        email_blurb: input.email_blurb,
        custom_fields,
        recipients,
    })
}

/// The name and the copies, as JSON.
fn check_list(input: ListInput) -> Result<(String, String), ApiError> {
    let name = input.name.unwrap_or_default();
    if name.chars().count() > MAX_NAME {
        return invalid();
    }
    let copies = input.bulk_copies.unwrap_or_default();
    if copies.len() > MAX_COPIES {
        return Err(ApiError::BulkSendMaxCopiesExceeded);
    }
    let mut by_role = None;
    let copies = copies
        .into_iter()
        .map(|copy| check_copy(copy, &mut by_role))
        .collect::<Result<Vec<_>, _>>()?;
    let copies = serde_json::to_string(&copies).map_err(|e| ApiError::internal("bulk list", &e))?;
    Ok((name, copies))
}

pub(crate) fn owner(caller: &Caller) -> Owner {
    Owner {
        account: caller.account.id,
        user: caller.viewer.owner,
    }
}

/// No list has an ID that is no GUID.
pub(crate) fn list_id(params: &PathParams) -> Result<Uuid, ApiError> {
    path_param(params, "bulkSendListId")?
        .parse()
        .map_err(|_| ApiError::BulkSendListNotFound)
}

pub(crate) fn read_copies(list: &BulkList) -> Result<Vec<ListCopy>, ApiError> {
    serde_json::from_str(&list.copies).map_err(|e| ApiError::internal("bulk list", &e))
}

fn list_view(list: &BulkList) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({
        "listId": list.id,
        "name": list.name,
        "bulkCopies": read_copies(list)?,
    })))
}

fn time_text(at: i64) -> Result<String, ApiError> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(at) * 1_000_000)
        .map_err(|e| ApiError::internal("bulk", &e))
        .and_then(date_time)
}

fn summaries(owner: Owner, lists: Vec<BulkListSummary>) -> Reply {
    let lists = lists
        .into_iter()
        .map(|list| {
            Ok(json!({
                "bulkSendListId": list.id,
                "name": list.name,
                "createdByUser": owner.user.to_string(),
                "createdDate": time_text(list.created_at)?,
            }))
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    Ok(Json(json!({ "bulkListSummaries": lists })))
}

async fn begin(state: &ApiState) -> Result<Box<dyn Tx + '_>, ApiError> {
    state.store.begin().await.map_err(store_error)
}

pub(crate) async fn get_lists(State(state): State<Arc<ApiState>>, caller: Caller) -> Reply {
    let owner = owner(&caller);
    let mut tx = begin(&state).await?;
    let lists = tx.bulk_lists(owner).await.map_err(store_error)?;
    tx.rollback().await.map_err(store_error)?;
    summaries(owner, lists)
}

pub(crate) async fn post_list(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    ApiJson(input): ApiJson<ListInput>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let owner = owner(&caller);
    let (name, copies) = check_list(input)?;
    let now = millis(now_millis(&*state.oauth.clock));
    let list = BulkList {
        id: Uuid::new_v4(),
        revision: 1,
        name,
        copies,
        created_at: now,
    };
    let mut tx = begin(&state).await?;
    let held = caller.hold(&mut *tx).await?;
    tx.insert_bulk_list(owner, &list)
        .await
        .map_err(store_error)?;
    tx.audit_bulk(owner, list.id, "list_created", now)
        .await
        .map_err(store_error)?;
    tx.commit_for(held).await.map_err(store_error)?;
    Ok((StatusCode::CREATED, list_view(&list)?))
}

pub(crate) async fn get_list(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Reply {
    let id = list_id(&params)?;
    let mut tx = begin(&state).await?;
    let list = tx
        .bulk_list(owner(&caller), id)
        .await
        .map_err(store_error)?;
    tx.rollback().await.map_err(store_error)?;
    list_view(&list.ok_or(ApiError::BulkSendListNotFound)?)
}

pub(crate) async fn put_list(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    ApiJson(input): ApiJson<ListInput>,
) -> Reply {
    let (owner, id) = (owner(&caller), list_id(&params)?);
    let (name, copies) = check_list(input)?;
    let now = millis(now_millis(&*state.oauth.clock));
    let mut tx = begin(&state).await?;
    let held = caller.hold(&mut *tx).await?;
    let found = tx.replace_bulk_list(owner, id, &name, &copies).await;
    if !found.map_err(store_error)? {
        return Err(ApiError::BulkSendListNotFound);
    }
    tx.audit_bulk(owner, id, "list_replaced", now)
        .await
        .map_err(store_error)?;
    let list = tx.bulk_list(owner, id).await.map_err(store_error)?;
    tx.commit_for(held).await.map_err(store_error)?;
    list_view(&list.ok_or(ApiError::BulkSendListNotFound)?)
}

/// Answers with the lists that are left.
pub(crate) async fn delete_list(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Reply {
    let (owner, id) = (owner(&caller), list_id(&params)?);
    let now = millis(now_millis(&*state.oauth.clock));
    let mut tx = begin(&state).await?;
    let held = caller.hold(&mut *tx).await?;
    if !tx.delete_bulk_list(owner, id).await.map_err(store_error)? {
        return Err(ApiError::BulkSendListNotFound);
    }
    tx.audit_bulk(owner, id, "list_deleted", now)
        .await
        .map_err(store_error)?;
    let lists = tx.bulk_lists(owner).await.map_err(store_error)?;
    tx.commit_for(held).await.map_err(store_error)?;
    summaries(owner, lists)
}

fn check_source(source: &Gathered, list: &BulkList, owner: Owner) -> Result<(), ApiError> {
    let f = &source.fresh;
    if f.envelope.sender_user_id != owner.user {
        return Err(ApiError::BulkSendEnvelopeNotFound);
    }
    if f.envelope.status != EnvelopeStatus::Created || f.envelope.deleted_at.is_some() {
        return Err(ApiError::BulkSendEnvelopeNotInSendableState);
    }
    if f.documents.is_empty() {
        return Err(ApiError::EnvelopeIsIncomplete);
    }
    crate::phone::reject_bulk(&f.recipients)?;
    for (asked, field) in [
        (
            f.recipients.iter().any(|r| r.access_code_hash.is_some()),
            "accessCode",
        ),
        (
            f.recipients.iter().any(|r| r.client_user_id.is_some()),
            "clientUserId",
        ),
        (
            f.recipients.iter().any(|r| r.host.is_some()),
            "inPersonSigners",
        ),
        (
            crate::workflow::conditional(&f.steps)?.is_some(),
            "conditionalRecipients",
        ),
        (
            f.workflow
                .as_ref()
                .is_some_and(|w| w.definition.get("scheduledSending").is_some()),
            "scheduledSending",
        ),
    ] {
        if asked {
            return Err(ApiError::NotImplementedInThisRelease { field });
        }
    }
    if f.custom_fields.iter().any(|field| {
        field.name.eq_ignore_ascii_case("mailingListId")
            && !field.value.is_empty()
            && field.value != list.id.to_string()
    }) {
        return invalid();
    }
    Ok(())
}

/// Recipient IDs in copy order. A repeated source role can't identify a person.
fn map_copy(source: &Gathered, copy: &ListCopy) -> Result<Vec<u32>, ApiError> {
    let f = &source.fresh;
    let missing = || ApiError::BulkSendRecipientIdDoesNotExistInEnvelope;
    if copy.recipients.len() != f.recipients.len() || copy.recipients.is_empty() {
        return Err(missing());
    }
    let mut ids = Vec::new();
    let mut groups = BTreeSet::new();
    for person in &copy.recipients {
        let mut found = f.recipients.iter().filter(|r| match &person.role_name {
            Some(role) => r
                .role_name
                .as_ref()
                .is_some_and(|n| n.eq_ignore_ascii_case(role)),
            None => {
                person.recipient_id.as_ref().and_then(|id| id.parse().ok()) == Some(r.recipient_id)
            }
        });
        let row = found.next().ok_or_else(missing)?;
        let id = row.recipient_id;
        if found.next().is_some() || ids.contains(&id) {
            return Err(missing());
        }
        if let Some(group) = person.group()
            && !groups.insert((row.routing_order, group))
        {
            return Err(crate::signing_groups::twice());
        }
        // Never without the check that the draft asks for, nor with the draft's number.
        match person.check.read()? {
            None if row.check.is_some() => return Err(ApiError::BulkSendPhoneNumberRequired),
            Some(_) if !row.kind.can_act() => return Err(ApiError::BulkSendInvalidIdCheck),
            _ => {}
        }
        ids.push(id);
        for tab in &person.tabs {
            let text = TabKind::Tab(TabType::Text);
            if !source
                .tabs
                .iter()
                .any(|t| t.recipient_id == id && t.tab_type == text && t.label == tab.tab_label)
                && !source.sources.iter().any(|s| {
                    s.state == SourceState::Pending
                        && s.recipient_id == id
                        && s.tab_type == text
                        && s.fields.label == tab.tab_label
                })
            {
                return Err(ApiError::BulkSendTabLabelDoesNotExistInEnvelope);
            }
            if !value_check(TabType::Text, &tab.initial_value) {
                return invalid();
            }
        }
    }
    for field in &copy.custom_fields {
        let Some(row) = f.custom_fields.iter().find(|r| r.name == field.name) else {
            return invalid();
        };
        if field.name.eq_ignore_ascii_case("mailingListId")
            || (row.kind == "list" && !row.list_items.contains(&field.value))
        {
            return invalid();
        }
    }
    crate::envelopes::check_blurb(copy.email_blurb.as_deref())?;
    Ok(ids)
}

/// Whether `copy` has a value in every custom field that the account requires.
fn can_be_sent(source: &Gathered, copy: &ListCopy) -> Result<(), ApiError> {
    let mut fields = source.fresh.custom_fields.clone();
    set_values(&mut fields, copy);
    crate::account_fields::require_filled(source.fresh.account_fields()?, &fields)
}

/// The groups of the account, if a copy names one.
async fn groups_for(
    tx: &mut dyn Tx,
    state: &ApiState,
    account: AccountId,
    copies: &[ListCopy],
) -> Result<Groups, ApiError> {
    let mut people = copies.iter().flat_map(|copy| &copy.recipients);
    if !people.any(|person| person.group().is_some()) {
        return Ok(Groups::Known(BTreeMap::new()));
    }
    if !crate::account_settings::allow_signing_groups(tx, state, account).await? {
        return Ok(Groups::Off);
    }
    // An account has few, and a list can name very many that don't exist.
    let groups = tx
        .signing_groups(account, true)
        .await
        .map_err(store_error)?;
    let groups = groups.into_iter().map(|g| (g.id, !g.members.is_empty()));
    Ok(Groups::Known(groups.collect()))
}

enum Groups {
    Off,
    /// Whether each has members.
    Known(BTreeMap<SigningGroupId, bool>),
}

impl Groups {
    fn check(&self, copy: &ListCopy) -> Result<(), ApiError> {
        use crate::signing_groups::{NO_GROUP, NO_MEMBERS, OFF};
        for id in copy.recipients.iter().filter_map(CopyRecipient::group) {
            let reason = match self {
                Groups::Off => OFF,
                Groups::Known(groups) => match groups.get(&id) {
                    None => NO_GROUP,
                    Some(false) => NO_MEMBERS,
                    Some(true) => continue,
                },
            };
            return Err(bad_group(reason));
        }
        Ok(())
    }
}

/// Gives the fields the values of `copy`.
fn set_values(fields: &mut [signxline_store::CustomFieldRow], copy: &ListCopy) {
    for field in fields {
        if let Some(v) = copy.custom_fields.iter().find(|v| v.name == field.name) {
            field.value.clone_from(&v.value);
        }
    }
}

/// The most copies of an account that wait to be sent.
pub(crate) const LIMIT: i64 = 2000;
pub const KIND: &str = "bulk.copy";

pub(crate) async fn enqueue(
    tx: &mut dyn Tx,
    account: AccountId,
    child: EnvelopeId,
) -> Result<(), StoreError> {
    tx.enqueue_job(NewJob {
        kind: KIND.into(),
        payload: json!({"childId":child.to_string()}),
        dedupe_key: Some(format!("bulk:{child}")),
        lane: Some(format!("bulk:{account}")),
        ..NewJob::default()
    })
    .await?;
    Ok(())
}

pub(crate) async fn send_bulk(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    ApiJson(input): ApiJson<BulkSendRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    submit(&state, &caller, params, input, true).await
}
pub(crate) async fn test_bulk(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    ApiJson(input): ApiJson<BulkSendRequest>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    submit(&state, &caller, params, input, false).await
}

// Only echo parameter names, never arbitrary request text.
fn unsupported(name: &str) -> ApiError {
    if name.len() <= 100 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        ApiError::UnsupportedOption(name.to_owned())
    } else {
        ApiError::InvalidRequestParameter
    }
}

async fn submit(
    state: &ApiState,
    caller: &Caller,
    params: PathParams,
    input: BulkSendRequest,
    send: bool,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    for (name, value) in input.options {
        if value == true
            || value == 1
            || value
                .as_str()
                .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
        {
            return Err(unsupported(&name));
        }
    }
    let id = list_id(&params)?;
    let owner = owner(caller);
    let mut tx = begin(state).await?;
    let held = caller.hold(&mut *tx).await?;
    let list = tx
        .bulk_list(owner, id)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::BulkSendListNotFound)?;
    crate::account_settings::rules(&mut *tx, state, owner.account)
        .await?
        .require_bulk()?;

    let copies = read_copies(&list)?;
    let mut errors = Vec::new();
    let mut details = Vec::new();
    let writer = caller.writer();
    let checked = async {
        if copies.is_empty() {
            return Err(ApiError::BulkSendEnvelopeListContainsNoCopies);
        }
        let envelope = input
            .envelope_or_template_id
            .unwrap_or_default()
            .parse()
            .map_err(|_| ApiError::BulkSendEnvelopeNotFound)?;
        let target = crate::write::Target::new(state, &writer, envelope, None);
        if send {
            tx.lock_bulk_account(owner.account)
                .await
                .map_err(store_error)?;
            if !tx
                .lock_envelope(
                    owner.account,
                    &caller.viewer,
                    envelope,
                    signxline_store::EnvelopeKind::Envelope,
                )
                .await
                .map_err(store_error)?
            {
                return Err(ApiError::BulkSendEnvelopeNotFound);
            }
        }
        let source = Gathered::read_in(&mut *tx, &target)
            .await
            .map_err(|e| match e {
                ApiError::EnvelopeDoesNotExist => ApiError::BulkSendEnvelopeNotFound,
                e => e,
            })?
            .ok_or(ApiError::Busy)?;
        check_source(&source, &list, owner)?;
        if source.frozen {
            return Err(ApiError::BulkSendEnvelopeNotInSendableState);
        }
        let groups = groups_for(&mut *tx, state, owner.account, &copies).await?;
        let phones = crate::account_settings::phones(&mut *tx, state, owner.account).await?;
        let checks = |copy: &ListCopy| {
            for person in &copy.recipients {
                if person.check.read()?.is_some() && !phones.check {
                    return Err(ApiError::BulkSendInvalidIdCheck);
                }
            }
            Ok(())
        };
        for (i, copy) in copies.iter().enumerate() {
            if let Err(e) = map_copy(&source, copy)
                .and_then(|_| groups.check(copy))
                .and_then(|_| checks(copy))
                .and_then(|_| can_be_sent(&source, copy))
            {
                if send {
                    return Err(e);
                }
                errors.push(e.code());
                details.push(format!("Copy {}: {}", i + 1, e.message()));
                if errors.len() == 100 {
                    break;
                }
            }
        }
        let total = tx.bulk_queued(owner.account).await.map_err(store_error)? + copies.len() as i64;
        if total > LIMIT {
            return Err(ApiError::BulkSendAccountHasTooManyQueuedEnvelopes);
        }
        Ok((envelope, total))
    }
    .await;
    match checked {
        Err(e) if !send && e.status().is_client_error() => {
            if errors.len() < 100 {
                errors.push(e.code());
                details.push(e.message());
            }
        }
        Err(e) => return Err(e),
        Ok((source, total)) if send => {
            let batch = BulkBatch {
                id: Uuid::new_v4(),
                owner,
                list: id,
                source,
                name: input.batch_name.unwrap_or(list.name),
                submitted_at: millis(now_millis(&*state.oauth.clock)),
            };
            tx.insert_batch(&batch).await.map_err(store_error)?;
            for (i, copy) in copies.iter().enumerate() {
                let child = EnvelopeId::new();
                let data =
                    serde_json::to_string(copy).map_err(|e| ApiError::internal("bulk copy", &e))?;
                tx.insert_copy(&batch, (i + 1) as i32, child, &data)
                    .await
                    .map_err(store_error)?;
                enqueue(&mut *tx, owner.account, child)
                    .await
                    .map_err(store_error)?;
            }
            tx.audit_bulk(owner, batch.id, "send", batch.submitted_at)
                .await
                .map_err(store_error)?;
            tx.commit_for(held).await.map_err(store_error)?;
            return Ok((
                StatusCode::CREATED,
                Json(
                    json!({"batchId":batch.id.to_string(),"batchName":batch.name,"batchSize":copies.len().to_string(),"envelopeOrTemplateId":source.to_string(),"queueLimit":LIMIT.to_string(),"totalQueued":total.to_string()}),
                ),
            ));
        }
        Ok(_) => {}
    }
    tx.rollback().await.map_err(store_error)?;
    Ok((
        StatusCode::CREATED,
        Json(
            json!({"canBeSent":errors.is_empty(),"validationErrors":errors,"validationErrorDetails":details}),
        ),
    ))
}

async fn report(
    tx: &mut dyn Tx,
    caller: &Caller,
    params: &PathParams,
) -> Result<(BulkBatch, Vec<BulkCopy>), ApiError> {
    let id = path_param(params, "bulkSendBatchId")
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or(ApiError::ResourceNotFound)?;
    tx.bulk_report(owner(caller), id)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::ResourceNotFound)
}

pub(crate) async fn get_batch(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Reply {
    let mut tx = begin(&state).await?;
    let (batch, rows) = report(&mut *tx, &caller, &params).await?;
    tx.rollback().await.map_err(store_error)?;
    let mut errors = vec![];
    for row in &rows {
        if let Some(code) = &row.error {
            let copy: ListCopy = serde_json::from_str(&row.copy)
                .map_err(|e| ApiError::internal("bulk report", &e))?;
            let emails: Vec<_> = copy
                .recipients
                .iter()
                .map(|r| &r.email)
                .filter(|e| !e.is_empty())
                .collect();
            errors.push(json!({"created":time_text(row.settled_at.ok_or(ApiError::Internal)?)?,"envelopeId":row.child.to_string(),"errorMessage":format!("{code}: The copy could not be sent."),"recipientEmails":emails}));
        }
    }
    let count = |state: &str| rows.iter().filter(|r| r.state == state).count().to_string();
    Ok(Json(json!({
    "batchId":batch.id.to_string(),"batchName":batch.name,"batchSize":rows.len().to_string(),
    "queued":count("queued"),"sent":count("sent"),"failed":count("failed"),
    "ownerUserId":batch.owner.user.to_string(),"senderUserId":batch.owner.user.to_string(),
    "submittedDate":time_text(batch.submitted_at)?,"bulkErrors":errors,
    "mailingListId":batch.list.to_string(),"envelopeIdOrTemplateId":batch.source.to_string(),"envelopesUri":format!("/bulk_send_batch/{}/envelopes",batch.id)
    })))
}

pub(crate) async fn get_batch_envelopes(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    uri: axum::http::Uri,
) -> Result<Json<crate::model::EnvelopesInformation>, ApiError> {
    use crate::model::{EnvelopesInformation, Includes};
    let mut tx = begin(&state).await?;
    let (_, copies) = report(&mut *tx, &caller, &params).await?;
    let mut start = None;
    let mut count = None;
    for (key, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        let slot = match key.as_ref() {
            "start_position" => &mut start,
            "count" => &mut count,
            other => return Err(unsupported(other)),
        };
        if slot.replace(value).is_some() {
            return invalid();
        }
    }
    let page = crate::list::common_filter(None, None, None, count.as_deref(), start.as_deref())?;
    let filter = signxline_store::EnvelopeFilter {
        kind: signxline_store::EnvelopeKind::Envelope,
        newest_first: false,
        senders: Vec::new(),
        order: Default::default(),
        descending: false,
        from: None,
        to: None,
        statuses: None,
        ids: Some(copies.iter().map(|c| c.child).collect()),
        folders: Some(crate::folders::FOLDERS.to_vec()),
        start: 0,
        count: MAX_COPIES as u32,
    };
    let (rows, total) = tx
        .list_envelopes(caller.account.id, &caller.viewer, &filter)
        .await
        .map_err(store_error)?;
    let by_id: std::collections::HashMap<_, _> = rows.iter().map(|r| (r.id, r)).collect();
    let mut envelopes = vec![];
    for row in copies
        .iter()
        .filter_map(|c| by_id.get(&c.child))
        .skip(page.start as usize)
        .take(page.count as usize)
    {
        match crate::envelopes::embedded_response(&mut *tx, &caller, row, Includes::default()).await
        {
            Ok(v) => envelopes.push(v),
            Err(ApiError::EnvelopeDoesNotExist) => {}
            Err(e) => return Err(e),
        }
    }
    tx.rollback().await.map_err(store_error)?;
    Ok(Json(EnvelopesInformation {
        result_set_size: envelopes.len().to_string(),
        total_set_size: total.to_string(),
        start_position: page.start.to_string(),
        end_position: crate::list::end_position(page.start, envelopes.len()).to_string(),
        envelopes,
    }))
}
