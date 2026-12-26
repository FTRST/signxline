//! Bulk sends (D-0258): one draft goes out as many envelopes, each with the
//! people and texts of one copy of a list. Lists and batches belong to the
//! member who made them, and nobody else gets them, an admin neither.
use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use signxline_store::{BulkList, BulkListSummary, Owner, Tx};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::envelopes::{PathParams, now_millis, path_param, store_error};
use crate::error::ApiError;
use crate::fields::{asks, asks_unless_email};
use crate::guard::Caller;
use crate::json::ApiJson;
use crate::model::{date_time, opt_str_or_num};
use crate::names::{ContractType, RequestBody};
use crate::recipients::email_is_valid;
use crate::state::ApiState;
use crate::write::millis;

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
    delivery_method "deliveryMethod" "asks_unless_email",
    email_notification "emailNotification" "asks",
    note "note" "asks",
    host_name "hostName" "asks",
    host_email "hostEmail" "asks",
    signer_name "signerName" "asks",
    id_check "idCheckConfigurationName" "asks",
    id_check_input "idCheckInformationInput" "asks",
    identity "identityVerification" "asks",
    phone "phoneAuthentication" "asks",
    sms "smsAuthentication" "asks",
    social "socialAuthentications" "asks",
    providers "recipientSignatureProviders" "asks",
    group "signingGroupId" "asks",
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
    #[serde(default)]
    tabs: Option<Vec<TabValue>>,
    #[serde(flatten)]
    refused: Refused,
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
    pub name: String,
    pub email: String,
    pub tabs: Vec<TabValue>,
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
    let (Some(name), Some(email)) = (given(input.name), given(input.email)) else {
        return invalid();
    };
    if !named(&name) {
        return invalid();
    }
    if !email_is_valid(&email) {
        return Err(ApiError::BulkSendEmailAddressNotValid);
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
        name,
        email,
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
        user: caller.viewer.user,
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
    tx.insert_bulk_list(owner, &list)
        .await
        .map_err(store_error)?;
    tx.audit_bulk(owner, list.id, "list_created", now)
        .await
        .map_err(store_error)?;
    tx.commit().await.map_err(store_error)?;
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
    let found = tx.replace_bulk_list(owner, id, &name, &copies).await;
    if !found.map_err(store_error)? {
        return Err(ApiError::BulkSendListNotFound);
    }
    tx.audit_bulk(owner, id, "list_replaced", now)
        .await
        .map_err(store_error)?;
    let list = tx.bulk_list(owner, id).await.map_err(store_error)?;
    tx.commit().await.map_err(store_error)?;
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
    if !tx.delete_bulk_list(owner, id).await.map_err(store_error)? {
        return Err(ApiError::BulkSendListNotFound);
    }
    tx.audit_bulk(owner, id, "list_deleted", now)
        .await
        .map_err(store_error)?;
    let lists = tx.bulk_lists(owner).await.map_err(store_error)?;
    tx.commit().await.map_err(store_error)?;
    summaries(owner, lists)
}
