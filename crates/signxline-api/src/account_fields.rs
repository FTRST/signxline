//! The account's custom fields (Plan 3.5 spec §5): the four operations, what a
//! new envelope gets of them, and which of them a send needs.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, Request, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use signxline_core::envelope::{CALLER_ID_MAX, caller_id};
use signxline_store::{AccountChange, AccountFieldRow, AccountFields, CustomFieldRow, Tx};

use crate::account_settings::{admin_only, body_of, invalid};
use crate::custom_fields::{
    CustomFieldResponse, CustomFieldsResponse, LIST, NewCustomField, TEXT, check_name, listed,
};
use crate::envelopes::{PathParams, client_ip, now_millis, path_param, store_error};
use crate::error::ApiError;
use crate::guard::Caller;
use crate::json::parse_json;
use crate::model::{MAX_ITEMS, bool_text, opt_str_or_bool, opt_str_or_num};
use crate::state::ApiState;

/// The most fields of an account. Ours: the contract names none.
const MAX_FIELDS: usize = 100;
/// The most characters of a text and of one item of a list.
const MAX_TEXT: usize = 100;
/// The most characters of a list's items together, as the contract has it.
const MAX_LIST: usize = 2000;

// ---------------------------------------------------------- on envelopes

/// The custom fields of a new envelope: each of the account's, with the value
/// that the sender gave it, then the sender's own.
pub(crate) fn copy_fields(
    envelope_id: EnvelopeId,
    account: &AccountFields,
    sent: &[NewCustomField],
) -> Result<Vec<CustomFieldRow>, ApiError> {
    let mut rows: Vec<_> = account
        .rows
        .iter()
        .map(|field| CustomFieldRow {
            envelope_id,
            field_id: field.field_id,
            kind: field.kind.clone(),
            name: field.name.clone(),
            value: field.value.clone(),
            show: field.show,
            required: field.required,
            list_items: field.list_items.clone(),
        })
        .collect();
    let mut set = HashSet::new();
    let mut highest = highest_own(account, sent.iter().filter_map(|field| field.field_id));
    for field in sent {
        let by_id = |ours: &AccountFieldRow| Some(ours.field_id) == field.field_id;
        let by_name = |ours: &AccountFieldRow| Some(&ours.name) == field.name.as_ref();
        let at = account.rows.iter().position(by_id);
        let Some(at) = at.or_else(|| account.rows.iter().position(by_name)) else {
            rows.push(own_field(envelope_id, account, field, &mut highest)?);
            continue;
        };
        let ours = &account.rows[at];
        let renamed = field.name.as_ref().is_some_and(|name| *name != ours.name);
        if renamed || field.kind != ours.kind || !set.insert(at) {
            return Err(ApiError::InvalidRequestParameter);
        }
        let row = &mut rows[at];
        row.field_id = field.field_id.unwrap_or(row.field_id);
        if let Some(value) = &field.value {
            row.value.clone_from(value);
        }
        if row.kind == LIST && !row.value.is_empty() && !row.list_items.contains(&row.value) {
            return Err(ApiError::InvalidRequestParameter);
        }
    }
    if rows.len() > MAX_ITEMS {
        return Err(ApiError::InvalidRequestParameter);
    }
    Ok(rows)
}

/// A field that only the envelope has.
fn own_field(
    envelope_id: EnvelopeId,
    account: &AccountFields,
    field: &NewCustomField,
    highest: &mut u32,
) -> Result<CustomFieldRow, ApiError> {
    let field_id = match field.field_id {
        Some(id) => id,
        None => next_own(account, highest)?,
    };
    Ok(CustomFieldRow {
        envelope_id,
        field_id,
        kind: field.kind.to_owned(),
        // Only a field of the account is known without its name.
        name: field
            .name
            .clone()
            .ok_or(ApiError::InvalidRequestParameter)?,
        value: field.value.clone().unwrap_or_default(),
        show: field.show,
        required: field.required,
        list_items: field.list_items.clone(),
    })
}

/// The highest of `ids` that the account hasn't given out, for [`next_own`].
pub(crate) fn highest_own(account: &AccountFields, ids: impl IntoIterator<Item = u32>) -> u32 {
    let own = ids.into_iter().filter(|id| !account.ids.contains(id));
    own.max().unwrap_or(0)
}

/// Our number for the next field of an envelope: above `highest`, which goes
/// up, and never one of the account's.
pub(crate) fn next_own(account: &AccountFields, highest: &mut u32) -> Result<u32, ApiError> {
    let next = highest.saturating_add(1);
    *highest = if account.ids.contains(&next) {
        account.ids.end
    } else {
        next
    };
    if *highest > CALLER_ID_MAX {
        return Err(ApiError::InvalidRequestParameter);
    }
    Ok(*highest)
}

/// Whether `field` is the envelope's one for `ours`: names are unique in both.
fn is_for(field: &CustomFieldRow, ours: &AccountFieldRow) -> bool {
    field.name == ours.name && field.kind == ours.kind
}

/// Whether `field` has a value that `ours` takes. The sender can change the
/// items of a list in the envelope, so those of the account count as well.
fn filled(ours: &AccountFieldRow, field: &CustomFieldRow) -> bool {
    let item = |items: &[String]| items.contains(&field.value);
    !field.value.trim().is_empty()
        && (field.kind != LIST || (item(&field.list_items) && item(&ours.list_items)))
}

/// Before a send, every field that the account requires has a value.
pub(crate) fn require_filled(
    account: &AccountFields,
    fields: &[CustomFieldRow],
) -> Result<(), ApiError> {
    let good = |ours: &AccountFieldRow| fields.iter().any(|f| is_for(f, ours) && filled(ours, f));
    let mut required = account.rows.iter().filter(|ours| ours.required);
    match required.find(|ours| !good(ours)) {
        Some(ours) => Err(ApiError::RequiredFieldEmpty {
            field_id: ours.field_id,
        }),
        None => Ok(()),
    }
}

/// After the send, a field that the account requires now keeps a value. `after`
/// is none for a deletion.
pub(crate) fn keep_filled(
    account: &AccountFields,
    before: &CustomFieldRow,
    after: Option<&CustomFieldRow>,
) -> Result<(), ApiError> {
    let mut required = account.rows.iter().filter(|ours| ours.required);
    let Some(ours) = required.find(|ours| is_for(before, ours)) else {
        return Ok(());
    };
    let same = |after: &CustomFieldRow| {
        after.value == before.value && after.list_items == before.list_items
    };
    let kept = after.is_some_and(|a| is_for(a, ours) && (same(a) || filled(ours, a)));
    if kept || before.value.trim().is_empty() {
        return Ok(());
    }
    Err(ApiError::InvalidRequestParameter)
}

// ----------------------------------------------------------- operations

/// The contract's `customField`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FieldInput {
    #[serde(default)]
    custom_field_type: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    field_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    value: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    show: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    required: Option<bool>,
    #[serde(default)]
    list_items: Option<Vec<String>>,
}

impl FieldInput {
    fn kind(&self) -> Result<Option<&'static str>, ApiError> {
        match self.custom_field_type.as_deref() {
            None | Some("") => Ok(None),
            Some(kind) if kind.eq_ignore_ascii_case(TEXT) => Ok(Some(TEXT)),
            Some(kind) if kind.eq_ignore_ascii_case(LIST) => Ok(Some(LIST)),
            Some(_) => Err(invalid("customFieldType")),
        }
    }

    /// Puts what is given into `row`, and checks the whole beside `others`.
    fn apply(self, row: &mut AccountFieldRow, others: &[AccountFieldRow]) -> Result<(), ApiError> {
        row.name = self.name.unwrap_or_else(|| std::mem::take(&mut row.name));
        row.value = self.value.unwrap_or_else(|| std::mem::take(&mut row.value));
        row.show = self.show.unwrap_or(row.show);
        row.required = self.required.unwrap_or(row.required);
        if let Some(items) = self.list_items {
            row.list_items = items;
        }

        check_name(&row.name).map_err(|_| invalid("name"))?;
        // Bulk sending uses this name, and an ordinary send refuses it.
        if row.name.eq_ignore_ascii_case("mailingListId") {
            return Err(ApiError::NotImplementedInThisRelease {
                field: "mailingListId",
            });
        }
        let taken =
            |other: &AccountFieldRow| other.field_id != row.field_id && other.name == row.name;
        if others.iter().any(taken) {
            return Err(invalid("name"));
        }
        let items = &row.list_items;
        let lengths = items.iter().map(|item| item.chars().count());
        let mut seen = HashSet::new();
        let good = if row.kind == LIST {
            !items.is_empty()
                && lengths.clone().all(|n| (1..=MAX_TEXT).contains(&n))
                && lengths.sum::<usize>() <= MAX_LIST
                && items.iter().all(|item| seen.insert(item))
        } else {
            items.is_empty()
        };
        if !good {
            return Err(invalid("listItems"));
        }
        let good = if row.kind == LIST {
            row.value.is_empty() || items.contains(&row.value)
        } else {
            row.value.chars().count() <= MAX_TEXT
        };
        if good { Ok(()) } else { Err(invalid("value")) }
    }
}

#[derive(Debug, Deserialize)]
pub struct WriteQuery {
    apply_to_templates: Option<String>,
}

type GivenQuery = Result<Query<WriteQuery>, QueryRejection>;

/// There are no templates that a field could be applied to.
fn no_templates(query: GivenQuery) -> Result<(), ApiError> {
    let Query(query) = query.map_err(|_| ApiError::InvalidRequestParameter)?;
    let given = query.apply_to_templates.unwrap_or_default();
    match given.trim() {
        "" => Ok(()),
        no if no.eq_ignore_ascii_case("false") => Ok(()),
        yes if yes.eq_ignore_ascii_case("true") => Err(ApiError::NotImplementedInThisRelease {
            field: "apply_to_templates",
        }),
        _ => Err(ApiError::InvalidRequestParameter),
    }
}

/// The contract's `AccountCustomFields` with these fields.
fn response(rows: &[AccountFieldRow]) -> Json<CustomFieldsResponse> {
    Json(listed(rows.iter().map(|row| {
        let list = if row.kind == LIST { LIST } else { TEXT };
        let field = CustomFieldResponse {
            field_id: row.field_id.to_string(),
            name: row.name.clone(),
            value: row.value.clone(),
            show: bool_text(row.show),
            required: bool_text(row.required),
            list_items: (list == LIST).then(|| row.list_items.clone()),
        };
        (list, field)
    })))
}

/// The field as `account_change` keeps it.
fn recorded(row: &AccountFieldRow) -> Value {
    json!({
        "kind": row.kind,
        "name": row.name,
        "value": row.value,
        "show": row.show,
        "required": row.required,
        "listItems": row.list_items,
    })
}

/// A write of one field: under the lock of the account, with its record.
struct Write<'a> {
    held: signxline_store::Held,
    state: &'a ApiState,
    caller: &'a Caller,
    client_ip: Option<String>,
    tx: Box<dyn Tx + 'a>,
    fields: AccountFields,
}

impl<'a> Write<'a> {
    async fn begin(
        state: &'a ApiState,
        caller: &'a Caller,
        client_ip: Option<String>,
    ) -> Result<Self, ApiError> {
        let account = caller.account.id;
        let mut tx = state.store.begin().await.map_err(store_error)?;
        let held = caller.hold(&mut *tx).await?;
        // Before anything is read: the names and the count have to hold.
        let locked = tx.lock_account_settings(account).await;
        locked.map_err(store_error)?;
        let fields = tx.account_fields(account).await.map_err(store_error)?;
        Ok(Write {
            held,
            state,
            caller,
            client_ip,
            tx,
            fields,
        })
    }

    /// The field that the path names.
    fn find(&self, id: u32) -> Result<AccountFieldRow, ApiError> {
        let found = self.fields.rows.iter().find(|row| row.field_id == id);
        found
            .cloned()
            .ok_or_else(|| ApiError::CustomFieldDoesNotExist {
                field_id: id.to_string(),
            })
    }

    async fn commit(
        mut self,
        action: &str,
        field_id: u32,
        old: Option<&AccountFieldRow>,
        new: Option<&AccountFieldRow>,
    ) -> Result<(), ApiError> {
        let account = self.caller.account.id;
        let user = &self.caller.guard.principal.user;
        let change = AccountChange {
            account_id: account,
            at: now_millis(&*self.state.oauth.clock),
            actor: Some((user.id, user.name.clone())),
            client_ip: self.client_ip,
            action: action.to_owned(),
            details: json!({
                "fieldId": field_id,
                "old": old.map(recorded),
                "new": new.map(recorded),
            }),
        };
        let appended = self.tx.append_account_change(&change).await;
        appended.map_err(store_error)?;
        self.tx.commit_for(self.held).await.map_err(store_error)?;
        tracing::info!(%account, user = %user.id, action, field_id, "account custom fields changed");
        Ok(())
    }
}

/// `customFieldId` of the path.
fn path_field_id(params: &PathParams) -> Result<u32, ApiError> {
    let refused = |_| ApiError::InvalidRequestParameter;
    let raw = path_param(params, "customFieldId").map_err(refused)?;
    caller_id(raw).map_err(|_| ApiError::InvalidRequestParameter)
}

/// `AccountCustomFields_GetAccountCustomFields`.
pub async fn get_account_fields(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
) -> Result<Json<CustomFieldsResponse>, ApiError> {
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let fields = tx.account_fields(caller.account.id).await;
    let fields = fields.map_err(store_error)?;
    tx.rollback().await.map_err(store_error)?;
    Ok(response(&fields.rows))
}

/// `AccountCustomFields_PostAccountCustomFields`: answers `201` with the new
/// field alone. A `fieldId` is ignored: the number is ours.
pub async fn add_account_field(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    query: GivenQuery,
    req: Request,
) -> Result<(StatusCode, Json<CustomFieldsResponse>), ApiError> {
    admin_only(&caller)?;
    no_templates(query)?;
    let client_ip = client_ip(&req);
    let input: FieldInput = parse_json(&body_of(req).await?)?;
    let kind = input.kind()?.unwrap_or(TEXT);

    let mut write = Write::begin(&state, &caller, client_ip).await?;
    if write.fields.rows.len() >= MAX_FIELDS {
        return Err(ApiError::InvalidRequestParameter);
    }
    let mut row = AccountFieldRow {
        account_id: caller.account.id,
        // None has it.
        field_id: 0,
        kind: kind.to_owned(),
        name: String::new(),
        value: String::new(),
        show: false,
        required: false,
        list_items: Vec::new(),
    };
    input.apply(&mut row, &write.fields.rows)?;
    let given = write.tx.insert_account_field(&row).await;
    row.field_id = given.map_err(store_error)?;
    let answer = response(std::slice::from_ref(&row));
    let id = row.field_id;
    write
        .commit("add_custom_field", id, None, Some(&row))
        .await?;
    Ok((StatusCode::CREATED, answer))
}

/// `AccountCustomFields_PutAccountCustomFields`: what isn't sent stays. Answers
/// with the field alone.
pub async fn update_account_field(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    query: GivenQuery,
    req: Request,
) -> Result<Json<CustomFieldsResponse>, ApiError> {
    admin_only(&caller)?;
    no_templates(query)?;
    let id = path_field_id(&params)?;
    let client_ip = client_ip(&req);
    let input: FieldInput = parse_json(&body_of(req).await?)?;
    let kind = input.kind()?;
    let same = |raw: &str| raw.is_empty() || caller_id(raw).is_ok_and(|given| given == id);
    if !input.field_id.as_deref().is_none_or(same) {
        return Err(invalid("fieldId"));
    }

    let mut write = Write::begin(&state, &caller, client_ip).await?;
    let old = write.find(id)?;
    if kind.is_some_and(|kind| kind != old.kind) {
        return Err(invalid("customFieldType"));
    }
    let mut row = old.clone();
    input.apply(&mut row, &write.fields.rows)?;
    let answer = response(std::slice::from_ref(&row));
    if row != old {
        let changed = write.tx.update_account_field(&row).await;
        if !changed.map_err(store_error)? {
            return Err(ApiError::internal(
                "account fields",
                &"a locked field is gone",
            ));
        }
        let commit = write.commit("update_custom_field", id, Some(&old), Some(&row));
        commit.await?;
    }
    Ok(answer)
}

/// `AccountCustomFields_DeleteAccountCustomFields`. The copies in envelopes
/// stay.
pub async fn delete_account_field(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    query: GivenQuery,
    req: Request,
) -> Result<(), ApiError> {
    admin_only(&caller)?;
    no_templates(query)?;
    let id = path_field_id(&params)?;
    let mut write = Write::begin(&state, &caller, client_ip(&req)).await?;
    let old = write.find(id)?;
    let deleted = write.tx.delete_account_field(caller.account.id, id).await;
    if !deleted.map_err(store_error)? {
        return Err(ApiError::internal(
            "account fields",
            &"a locked field is gone",
        ));
    }
    write
        .commit("delete_custom_field", id, Some(&old), None)
        .await
}
