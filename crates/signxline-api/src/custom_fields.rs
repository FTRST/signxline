//! Custom fields (spec §8.3, plan Task 9): the `customFields` of an envelope
//! definition, parsed and checked, the shape they are answered in, and the
//! operations on `…/custom_fields`.
//!
//! `textCustomFields` and `listCustomFields`; a caller's `fieldId` is
//! checked by [`caller_id`], an absent one is ours (the next integer above
//! the highest in the envelope); `name` is required, at most
//! [`MAX_NAME_LEN`] bytes long and unique in the envelope, also across the
//! two kinds. An envelope has at most [`MAX_ITEMS`] fields. A repeated
//! `fieldId` or name, a longer name and a field beyond that are
//! `INVALID_REQUEST_PARAMETER`.
//!
//! **Add, update, delete.** The fields may change until the envelope is
//! completed, declined or voided, and not on a draft in the recycle bin
//! (D-0135); then, when the envelope is not visible, and when the request
//! names more than [`MAX_ITEMS`], the whole call fails. Any other error is one
//! field's: the answer names it on that field, and the others are committed.
//! Each field is decided on the fields as the ones before it left them,
//! inside the write's transaction (`write.rs`). An ID a request names twice
//! is refused the second time, whatever became of the first.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::RawPathParamsRejection;
use axum::extract::{RawPathParams, Request, State};
use axum::http::StatusCode;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use signxline_core::EnvelopeId;
use signxline_core::envelope::caller_id;
use signxline_store::{AccountFields, CustomFieldRow, EnvelopeKind};

use crate::account_fields::{highest_own, keep_filled, next_own};
use crate::envelopes::{client_ip, optional_json_body, path_envelope_id};
use crate::error::{ApiError, ErrorDetails};
use crate::guard::Caller;
use crate::json::Body;
use crate::model::{
    Item, MAX_ITEMS, bool_text, check_count, failed_id, opt_str_or_bool, opt_str_or_num,
};
use crate::names::{ContractType, RequestBody};
use crate::state::ApiState;
use crate::write::{Change, CustomFieldWrite, Fresh, Retry, Target, write_envelope};

/// The detail of an audit event that names a custom field.
const FIELD_ID_DETAIL: &str = "field_id";

/// The stored `kind` of a text custom field.
pub const TEXT: &str = "text";
/// The stored `kind` of a list custom field.
pub const LIST: &str = "list";

/// The longest name of a custom field, in bytes. The names of an envelope are
/// unique by an index, and an index entry of PostgreSQL holds about 2700
/// bytes.
pub const MAX_NAME_LEN: usize = 1000;

// ------------------------------------------------------------- requests

/// The custom fields of a request. `F` is what is read of each: all of a
/// [`CustomFieldInput`], or the [`CustomFieldRef`] of one to delete.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomFieldsInput<F = CustomFieldInput> {
    #[serde(default)]
    pub text_custom_fields: Option<Vec<F>>,
    #[serde(default)]
    pub list_custom_fields: Option<Vec<F>>,
}

impl<F: DeserializeOwned + Default> RequestBody for CustomFieldsInput<F> {
    const CONTRACT: ContractType = ContractType::EnvelopeCustomFields;
}

pub(crate) fn read_fields<T: RequestBody>(bytes: &[u8]) -> Result<T, ApiError> {
    let body = Body::new(bytes, T::CONTRACT)?;

    body.parse()
}

impl<F> CustomFieldsInput<F> {
    /// Every field with the kind of the list it came in ([`TEXT`] or
    /// [`LIST`]): text fields, then list fields, each in the order sent.
    fn by_kind(self) -> Vec<(&'static str, F)> {
        let text = self.text_custom_fields.into_iter().flatten();
        let list = self.list_custom_fields.into_iter().flatten();
        text.map(|f| (TEXT, f))
            .chain(list.map(|f| (LIST, f)))
            .collect()
    }
}

/// One custom field to delete: only its ID is read.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomFieldRef {
    #[serde(default, deserialize_with = "opt_str_or_num")]
    pub field_id: Option<String>,
}

/// One custom field of a request: a `textCustomField` or a
/// `listCustomField` (`listItems` is read for the list kind only).
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomFieldInput {
    #[serde(default, deserialize_with = "opt_str_or_num")]
    pub field_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    pub value: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub show: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub required: Option<bool>,
    #[serde(default)]
    pub list_items: Option<Vec<String>>,
}

/// A custom field that passed the checks. What it means beside the account's
/// fields is for [`crate::account_fields::copy_fields`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewCustomField {
    /// The caller's.
    pub field_id: Option<u32>,
    /// [`TEXT`] or [`LIST`].
    pub kind: &'static str,
    /// None is fine for a field of the account.
    pub name: Option<String>,
    pub value: Option<String>,
    pub show: bool,
    pub required: bool,
    pub list_items: Vec<String>,
}

/// `INVALID_REQUEST_PARAMETER` for a name that is blank or longer than
/// [`MAX_NAME_LEN`].
pub(crate) fn check_name(name: &str) -> Result<(), ApiError> {
    if name.trim().is_empty() || name.len() > MAX_NAME_LEN {
        return Err(ApiError::InvalidRequestParameter);
    }
    Ok(())
}

/// The custom fields of a new envelope, checked: at most [`MAX_ITEMS`], text
/// fields first, then list fields, each in the order sent. `show` and
/// `required` are `false` when absent.
pub fn check_new(input: Option<CustomFieldsInput>) -> Result<Vec<NewCustomField>, ApiError> {
    let Some(input) = input else {
        return Ok(Vec::new());
    };
    let items = input.by_kind();
    check_count(&items)?;

    let mut used = HashSet::new();
    let mut names = HashSet::new();
    let mut checked = Vec::with_capacity(items.len());
    for (kind, field) in items {
        let field_id = match field.field_id.as_deref() {
            None | Some("") => None,
            Some(raw) => {
                let id = caller_id(raw).map_err(|_| ApiError::InvalidRequestParameter)?;
                if !used.insert(id) {
                    return Err(ApiError::InvalidRequestParameter);
                }
                Some(id)
            }
        };
        let name = field.name.filter(|name| !name.trim().is_empty());
        if let Some(name) = &name {
            check_name(name)?;
            if !names.insert(name.clone()) {
                return Err(ApiError::InvalidRequestParameter);
            }
        }
        checked.push(NewCustomField {
            field_id,
            kind,
            name,
            value: field.value,
            show: field.show.unwrap_or(false),
            required: field.required.unwrap_or(false),
            list_items: if kind == LIST {
                field.list_items.unwrap_or_default()
            } else {
                Vec::new()
            },
        });
    }
    Ok(checked)
}

// ------------------------------------------------------------ responses

/// The contract's `AccountCustomFields` (as the `envelope` embeds it) and
/// `EnvelopeCustomFields`: both lists, always present. They hold the
/// envelope's fields, or with [`CustomFieldItem`] one entry per field of the
/// request.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomFieldsResponse<F = CustomFieldResponse> {
    pub text_custom_fields: Vec<F>,
    pub list_custom_fields: Vec<F>,
}

/// A custom field of a request: as stored, or why it was not applied.
pub type CustomFieldItem = Item<CustomFieldResponse, FailedCustomField>;

/// A custom field of a request that was not applied.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedCustomField {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field_id: Option<String>,
    pub error_details: ErrorDetails,
}

/// One custom field as `textCustomField` and `listCustomField` share it;
/// `listItems` only on the list kind.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomFieldResponse {
    pub field_id: String,
    pub name: String,
    pub value: String,
    pub show: String,
    pub required: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub list_items: Option<Vec<String>>,
}

/// The stored custom fields, in the store's order (by field ID). A kind
/// other than [`LIST`] is answered as a text field.
pub fn response(rows: &[CustomFieldRow]) -> CustomFieldsResponse {
    listed(rows.iter().map(|row| {
        let list = if row.kind == LIST { LIST } else { TEXT };
        (list, field_response(row, list))
    }))
}

/// One stored field as an entry of the list `list`: `listItems` only there
/// where the contract declares it.
fn field_response(row: &CustomFieldRow, list: &str) -> CustomFieldResponse {
    CustomFieldResponse {
        field_id: row.field_id.to_string(),
        name: row.name.clone(),
        value: row.value.clone(),
        show: bool_text(row.show),
        required: bool_text(row.required),
        list_items: (list == LIST).then(|| row.list_items.clone()),
    }
}

/// `all` in the list each names ([`LIST`], or the text fields), in order.
pub(crate) fn listed<F>(
    all: impl IntoIterator<Item = (&'static str, F)>,
) -> CustomFieldsResponse<F> {
    let mut out = CustomFieldsResponse {
        text_custom_fields: Vec::new(),
        list_custom_fields: Vec::new(),
    };
    for (list, field) in all {
        if list == LIST {
            out.list_custom_fields.push(field);
        } else {
            out.text_custom_fields.push(field);
        }
    }
    out
}

// ----------------------------------------------------------- operations

/// `CustomFields_GetCustomFields`: the envelope's custom fields.
pub async fn get_custom_fields(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
) -> Result<Json<CustomFieldsResponse>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    get_custom_fields_of(&state, &caller, (envelope_id, EnvelopeKind::Envelope)).await
}

/// The custom fields of the envelope or template `subject` names.
pub(crate) async fn get_custom_fields_of(
    state: &ApiState,
    caller: &Caller,
    (id, kind): (EnvelopeId, EnvelopeKind),
) -> Result<Json<CustomFieldsResponse>, ApiError> {
    let writer = caller.writer();
    let target = Target::of(kind, state, &writer, id, None);
    let fresh = Fresh::load(&target).await?;
    Ok(Json(response(&fresh.custom_fields)))
}

/// `CustomFields_PostCustomFields`: adds custom fields (module
/// documentation). Answers `201` with each field of the request.
pub async fn add_custom_fields(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<(StatusCode, Json<CustomFieldsResponse<CustomFieldItem>>), ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let client_ip = client_ip(&req);
    let input: CustomFieldsInput = read_fields(&optional_json_body(req).await?)?;
    let subject = (envelope_id, EnvelopeKind::Envelope);
    add_custom_fields_to(&state, &caller, subject, client_ip, input).await
}

/// Adds the custom fields of `input` to the envelope or template `subject`
/// names, as [`add_custom_fields`] does.
pub(crate) async fn add_custom_fields_to(
    state: &ApiState,
    caller: &Caller,
    (id, kind): (EnvelopeId, EnvelopeKind),
    client_ip: Option<String>,
    input: CustomFieldsInput,
) -> Result<(StatusCode, Json<CustomFieldsResponse<CustomFieldItem>>), ApiError> {
    let items = named(input, |f| f.field_id.as_deref());
    check_count(&items)?;
    let writer = caller.writer();
    let target = Target::of(kind, state, &writer, id, client_ip);
    let answer = write_envelope(&target, Retry::Fresh, |fresh: &Fresh| add(&items, fresh)).await?;
    Ok((StatusCode::CREATED, Json(answer)))
}

/// `CustomFields_PutCustomFields`: changes custom fields the envelope has,
/// never adds one (module documentation). An absent field keeps its value.
pub async fn update_custom_fields(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<CustomFieldsResponse<CustomFieldItem>>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let client_ip = client_ip(&req);
    let input: CustomFieldsInput = read_fields(&optional_json_body(req).await?)?;
    let subject = (envelope_id, EnvelopeKind::Envelope);
    update_custom_fields_of(&state, &caller, subject, client_ip, input).await
}

/// Changes the custom fields of the envelope or template `subject` names, as
/// [`update_custom_fields`] does.
pub(crate) async fn update_custom_fields_of(
    state: &ApiState,
    caller: &Caller,
    (id, kind): (EnvelopeId, EnvelopeKind),
    client_ip: Option<String>,
    input: CustomFieldsInput,
) -> Result<Json<CustomFieldsResponse<CustomFieldItem>>, ApiError> {
    let items = named(input, |f| f.field_id.as_deref());
    check_count(&items)?;
    let writer = caller.writer();
    let target = Target::of(kind, state, &writer, id, client_ip);
    let answer =
        write_envelope(&target, Retry::Fresh, |fresh: &Fresh| update(&items, fresh)).await?;
    Ok(Json(answer))
}

/// `CustomFields_DeleteCustomFields`: deletes the custom fields the body
/// lists, by ID alone, whatever list each is in. Answers with each as it was.
pub async fn delete_custom_fields(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<CustomFieldsResponse<CustomFieldItem>>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let client_ip = client_ip(&req);
    let input: CustomFieldsInput<CustomFieldRef> = read_fields(&optional_json_body(req).await?)?;
    let subject = (envelope_id, EnvelopeKind::Envelope);
    delete_custom_fields_of(&state, &caller, subject, client_ip, input).await
}

/// Deletes the custom fields `input` lists from the envelope or template
/// `subject` names, as [`delete_custom_fields`] does.
pub(crate) async fn delete_custom_fields_of(
    state: &ApiState,
    caller: &Caller,
    (id, kind): (EnvelopeId, EnvelopeKind),
    client_ip: Option<String>,
    input: CustomFieldsInput<CustomFieldRef>,
) -> Result<Json<CustomFieldsResponse<CustomFieldItem>>, ApiError> {
    let items = named(input, |f| f.field_id.as_deref());
    check_count(&items)?;
    let writer = caller.writer();
    let target = Target::of(kind, state, &writer, id, client_ip);
    let answer =
        write_envelope(&target, Retry::Fresh, |fresh: &Fresh| delete(&items, fresh)).await?;
    Ok(Json(answer))
}

/// The `fieldId` of a field of a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GivenId {
    /// None, or an empty one.
    Absent,
    /// A valid one, the first of its kind in the request.
    Valid(u32),
    /// One that is not valid, or that an earlier field of the request has.
    Refused,
}

/// A field of a request: the list it came in, and its ID.
struct Named<F> {
    /// [`TEXT`] or [`LIST`].
    list: &'static str,
    /// The ID as the answer shows it on a failed field.
    shown: Option<String>,
    id: GivenId,
    field: F,
}

/// The fields of `input` with what their IDs (`id_of`) say before the
/// envelope is read.
fn named<F>(input: CustomFieldsInput<F>, id_of: impl Fn(&F) -> Option<&str>) -> Vec<Named<F>> {
    let mut seen = HashSet::new();
    input
        .by_kind()
        .into_iter()
        .map(|(list, field)| {
            let raw = id_of(&field);
            let id = match raw {
                None | Some("") => GivenId::Absent,
                Some(raw) => match caller_id(raw) {
                    Ok(id) if seen.insert(id) => GivenId::Valid(id),
                    _ => GivenId::Refused,
                },
            };
            Named {
                list,
                shown: failed_id(raw),
                id,
                field,
            }
        })
        .collect()
}

impl<F> Named<F> {
    /// The answer's entry for this field: the row in the list it came in, or
    /// its error.
    fn answered(
        &self,
        outcome: Result<&CustomFieldRow, ApiError>,
    ) -> Result<(&'static str, CustomFieldItem), ApiError> {
        let item = match outcome {
            Ok(row) => Item::Applied(field_response(row, self.list)),
            Err(e) => Item::Failed(FailedCustomField {
                field_id: self.shown.clone(),
                error_details: ErrorDetails::of_item(&e)?,
            }),
        };
        Ok((self.list, item))
    }

    /// Where `rows` hold the field this one names. No ID, or one that is
    /// refused, is `INVALID_REQUEST_PARAMETER`; an unknown one
    /// `CUSTOM_FIELD_DOES_NOT_EXIST`.
    fn position(&self, rows: &[CustomFieldRow]) -> Result<usize, ApiError> {
        let GivenId::Valid(id) = self.id else {
            return Err(ApiError::InvalidRequestParameter);
        };
        rows.iter()
            .position(|row| row.field_id == id)
            .ok_or_else(|| ApiError::CustomFieldDoesNotExist {
                field_id: id.to_string(),
            })
    }
}

fn check_edit(items: &[Named<CustomFieldInput>], fresh: &Fresh) -> Result<(), ApiError> {
    if fresh.envelope.status != signxline_core::envelope::EnvelopeStatus::Created
        && items.iter().any(|i| {
            i.field
                .name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case("mailingListId"))
        })
    {
        return Err(ApiError::NotImplementedInThisRelease {
            field: "mailingListId",
        });
    }
    fresh.check_open()
}

/// Adds the fields of `items` that can be added. Our own IDs start above
/// every ID of the envelope and every valid one of the request, except those
/// that the account has given out.
fn add(
    items: &[Named<CustomFieldInput>],
    fresh: &Fresh,
) -> Result<Change<CustomFieldsResponse<CustomFieldItem>>, ApiError> {
    check_edit(items, fresh)?;
    let mut rows = fresh.custom_fields.clone();
    let account = fresh.account_fields()?;
    let given = items.iter().filter_map(|item| match item.id {
        GivenId::Valid(id) => Some(id),
        _ => None,
    });
    let ids = rows.iter().map(|row| row.field_id).chain(given);
    let mut highest = highest_own(account, ids);
    let mut change = fresh.unchanged();
    let mut all = Vec::with_capacity(items.len());
    for item in items {
        let added = new_row(item, fresh.envelope.id, &rows, account, &mut highest);
        all.push(item.answered(added.as_ref().map_err(Clone::clone))?);
        if let Ok(row) = added {
            change.audit_item("add_custom_field", FIELD_ID_DETAIL, row.field_id);
            rows.push(row.clone());
            change.custom_fields.push(CustomFieldWrite::Insert(row));
        }
    }
    Ok(change.with(listed(all)))
}

/// The row of a new field, beside the envelope's `rows`, of which there are
/// at most [`MAX_ITEMS`] with it. `highest` goes up when the ID is ours.
fn new_row(
    item: &Named<CustomFieldInput>,
    envelope_id: EnvelopeId,
    rows: &[CustomFieldRow],
    account: &AccountFields,
    highest: &mut u32,
) -> Result<CustomFieldRow, ApiError> {
    let given = match item.id {
        GivenId::Refused => return Err(ApiError::InvalidRequestParameter),
        GivenId::Valid(id) if rows.iter().any(|row| row.field_id == id) => {
            return Err(ApiError::InvalidRequestParameter);
        }
        GivenId::Valid(id) => Some(id),
        GivenId::Absent => None,
    };
    let field = &item.field;
    let name = field.name.clone().unwrap_or_default();
    check_name(&name)?;
    if rows.len() >= MAX_ITEMS || rows.iter().any(|row| row.name == name) {
        return Err(ApiError::InvalidRequestParameter);
    }
    let field_id = match given {
        Some(id) => id,
        None => next_own(account, highest)?,
    };
    Ok(CustomFieldRow {
        envelope_id,
        field_id,
        kind: item.list.to_owned(),
        name,
        value: field.value.clone().unwrap_or_default(),
        show: field.show.unwrap_or(false),
        required: field.required.unwrap_or(false),
        list_items: if item.list == LIST {
            field.list_items.clone().unwrap_or_default()
        } else {
            Vec::new()
        },
    })
}

/// Changes the fields of `items` that can be changed. One that stays as it is
/// is neither written nor audited.
fn update(
    items: &[Named<CustomFieldInput>],
    fresh: &Fresh,
) -> Result<Change<CustomFieldsResponse<CustomFieldItem>>, ApiError> {
    check_edit(items, fresh)?;
    let mut rows = fresh.custom_fields.clone();
    let mut change = fresh.unchanged();
    let mut all = Vec::with_capacity(items.len());
    for item in items {
        let changed = item.position(&rows).and_then(|at| {
            let row = changed_row(item, &rows, at)?;
            still_filled(fresh, &rows[at], Some(&row))?;
            Ok((at, row))
        });
        let outcome = changed.as_ref().map(|(_, row)| row).map_err(Clone::clone);
        all.push(item.answered(outcome)?);
        if let Ok((at, row)) = changed
            && row != rows[at]
        {
            change.audit_item("update_custom_field", FIELD_ID_DETAIL, row.field_id);
            rows[at] = row.clone();
            change.custom_fields.push(CustomFieldWrite::Update(row));
        }
    }
    Ok(change.with(listed(all)))
}

/// Once the envelope is out, the fields that the account requires keep a value.
fn still_filled(
    fresh: &Fresh,
    before: &CustomFieldRow,
    after: Option<&CustomFieldRow>,
) -> Result<(), ApiError> {
    if fresh.envelope.sent_at.is_none() {
        return Ok(());
    }
    keep_filled(fresh.account_fields()?, before, after)
}

/// `rows[at]` with the fields `item` gives. Another kind than the stored
/// one, a name [`check_name`] refuses, or one another field has now is
/// `INVALID_REQUEST_PARAMETER`.
fn changed_row(
    item: &Named<CustomFieldInput>,
    rows: &[CustomFieldRow],
    at: usize,
) -> Result<CustomFieldRow, ApiError> {
    let mut row = rows[at].clone();
    let field = &item.field;
    if row.kind != item.list {
        return Err(ApiError::InvalidRequestParameter);
    }
    if let Some(name) = &field.name {
        check_name(name)?;
        let taken = |other: &CustomFieldRow| other.field_id != row.field_id && other.name == *name;
        if rows.iter().any(taken) {
            return Err(ApiError::InvalidRequestParameter);
        }
        row.name = name.clone();
    }
    if let Some(value) = &field.value {
        row.value = value.clone();
    }
    row.show = field.show.unwrap_or(row.show);
    row.required = field.required.unwrap_or(row.required);
    if let Some(list_items) = &field.list_items
        && item.list == LIST
    {
        row.list_items = list_items.clone();
    }
    Ok(row)
}

/// Deletes the fields of `items` that the envelope has.
fn delete(
    items: &[Named<CustomFieldRef>],
    fresh: &Fresh,
) -> Result<Change<CustomFieldsResponse<CustomFieldItem>>, ApiError> {
    fresh.check_open()?;
    let mut rows = fresh.custom_fields.clone();
    let mut change = fresh.unchanged();
    let mut all = Vec::with_capacity(items.len());
    for item in items {
        let gone = item.position(&rows).and_then(|at| {
            still_filled(fresh, &rows[at], None)?;
            Ok(rows.remove(at))
        });
        let outcome = gone.as_ref().map_err(Clone::clone);
        if let Ok(row) = outcome.as_ref() {
            change.audit_item("delete_custom_field", FIELD_ID_DETAIL, row.field_id);
            change
                .custom_fields
                .push(CustomFieldWrite::Delete(row.field_id));
        }
        all.push(item.answered(outcome)?);
    }
    Ok(change.with(listed(all)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The fields of a new envelope of an account without any.
    fn fields(value: serde_json::Value) -> Result<Vec<CustomFieldRow>, ApiError> {
        let first = signxline_store::FIRST_ACCOUNT_FIELD_ID;
        let none = AccountFields {
            rows: Vec::new(),
            ids: first..first,
        };
        let sent = check_new(Some(serde_json::from_value(value).unwrap()))?;
        crate::account_fields::copy_fields(EnvelopeId::new(), &none, &sent)
    }

    #[test]
    fn custom_fields_input_accepts_unknown_fields() {
        let c: CustomFieldsInput = serde_json::from_value(json!({
            "textCustomFields": [],
            "somethingNew": 1,
        }))
        .unwrap();
        assert!(c.text_custom_fields.unwrap().is_empty());
    }

    #[test]
    fn custom_field_input_accepts_unknown_fields() {
        let c: CustomFieldInput = serde_json::from_value(json!({
            "fieldId": 4,
            "name": "N",
            "show": "true",
            "configurationType": "x",
            "errorDetails": {"errorCode": "X"},
        }))
        .unwrap();
        assert_eq!(c.field_id.as_deref(), Some("4"));
        assert_eq!(c.show, Some(true));
    }

    #[test]
    fn custom_field_ref_accepts_unknown_fields() {
        // Any type in a field that is not read.
        let c: CustomFieldRef =
            serde_json::from_value(json!({"fieldId": 4, "name": 1, "listItems": "x"})).unwrap();
        assert_eq!(c.field_id.as_deref(), Some("4"));
    }

    #[test]
    fn a_repeated_id_is_refused_the_second_time() {
        let input: CustomFieldsInput<CustomFieldRef> = serde_json::from_value(json!({
            "textCustomFields": [{"fieldId": "2"}, {"fieldId": "02"}, {}],
            "listCustomFields": [{"fieldId": 2}, {"fieldId": ""}],
        }))
        .unwrap();
        let ids: Vec<_> = named(input, |f| f.field_id.as_deref())
            .iter()
            .map(|n| (n.list, n.id))
            .collect();
        assert_eq!(
            ids,
            vec![
                (TEXT, GivenId::Valid(2)),
                (TEXT, GivenId::Refused),
                (TEXT, GivenId::Absent),
                (LIST, GivenId::Refused),
                (LIST, GivenId::Absent),
            ]
        );
    }

    #[test]
    fn ids_are_ours_above_the_callers() {
        let got = fields(json!({
            "textCustomFields": [{"name": "a"}, {"name": "b", "fieldId": "5"}],
            "listCustomFields": [{"name": "c", "listItems": ["x", "y"], "value": "x"}],
        }))
        .unwrap();
        let ids: Vec<(u32, &str)> = got.iter().map(|f| (f.field_id, f.name.as_str())).collect();
        assert_eq!(ids, vec![(6, "a"), (5, "b"), (7, "c")]);
        assert_eq!(got[2].kind, LIST);
        assert_eq!(got[2].list_items, vec!["x", "y"]);
        assert!(got[0].list_items.is_empty());
    }

    #[test]
    fn repeats_and_bad_ids_refused() {
        for body in [
            json!({"textCustomFields": [{"name": "a"}, {"name": "a"}]}),
            json!({"textCustomFields": [{"name": "a"}], "listCustomFields": [{"name": "a"}]}),
            json!({"textCustomFields": [{"name": "a", "fieldId": 1}, {"name": "b", "fieldId": "1"}]}),
            json!({"textCustomFields": [{"name": "a", "fieldId": "0"}]}),
            json!({"textCustomFields": [{"name": " "}]}),
            json!({"textCustomFields": [{"name": "a", "fieldId": "2147483647"}, {"name": "b"}]}),
        ] {
            assert_eq!(
                fields(body.clone()).unwrap_err(),
                ApiError::InvalidRequestParameter,
                "{body}"
            );
        }
    }
}
