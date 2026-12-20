//! Custom fields (spec §8.3, the rules of plan Task 9). This task holds what
//! `POST /envelopes` needs: the `customFields` of an envelope definition,
//! parsed and checked, and the shape `GET ?include=custom_fields` answers
//! with. Task 9 adds the custom field routes.
//!
//! `textCustomFields` and `listCustomFields`; a caller's `fieldId` is
//! checked by [`caller_id`], an absent one is ours (the next integer above
//! the highest in the envelope); `name` is required and unique in the
//! envelope, also across the two kinds. A repeated `fieldId` or name is
//! `INVALID_REQUEST_PARAMETER`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use signxline_core::envelope::{CALLER_ID_MAX, caller_id};
use signxline_store::CustomFieldRow;

use crate::error::ApiError;
use crate::model::{bool_text, opt_str_or_bool, opt_str_or_num};

/// The stored `kind` of a text custom field.
pub const TEXT: &str = "text";
/// The stored `kind` of a list custom field.
pub const LIST: &str = "list";

// ------------------------------------------------------------- requests

/// The `customFields` of a request.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomFieldsInput {
    #[serde(default)]
    pub text_custom_fields: Option<Vec<CustomFieldInput>>,
    #[serde(default)]
    pub list_custom_fields: Option<Vec<CustomFieldInput>>,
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

/// A custom field that passed the checks, with its field ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewCustomField {
    pub field_id: u32,
    /// [`TEXT`] or [`LIST`].
    pub kind: &'static str,
    pub name: String,
    pub value: String,
    pub show: bool,
    pub required: bool,
    pub list_items: Vec<String>,
}

/// The custom fields of a new envelope, checked: text fields first, then
/// list fields, each in the order sent. `show` and `required` are `false`
/// when absent, `value` empty.
pub fn check_new(input: Option<CustomFieldsInput>) -> Result<Vec<NewCustomField>, ApiError> {
    let Some(input) = input else {
        return Ok(Vec::new());
    };
    let items: Vec<(&'static str, CustomFieldInput)> = input
        .text_custom_fields
        .into_iter()
        .flatten()
        .map(|f| (TEXT, f))
        .chain(
            input
                .list_custom_fields
                .into_iter()
                .flatten()
                .map(|f| (LIST, f)),
        )
        .collect();

    // The caller's IDs first, so that ours start above all of them.
    let mut used = HashSet::new();
    let mut highest = 0u32;
    let mut ids = Vec::with_capacity(items.len());
    for (_, field) in &items {
        match field.field_id.as_deref() {
            None | Some("") => ids.push(None),
            Some(raw) => {
                let id = caller_id(raw).map_err(|_| ApiError::InvalidRequestParameter)?;
                if !used.insert(id) {
                    return Err(ApiError::InvalidRequestParameter);
                }
                highest = highest.max(id);
                ids.push(Some(id));
            }
        }
    }

    let mut names = HashSet::new();
    let mut next = highest;
    let mut checked = Vec::with_capacity(items.len());
    for ((kind, field), id) in items.into_iter().zip(ids) {
        let field_id = match id {
            Some(id) => id,
            None => {
                next = next
                    .checked_add(1)
                    .filter(|n| *n <= CALLER_ID_MAX)
                    .ok_or(ApiError::InvalidRequestParameter)?;
                next
            }
        };
        let name = field.name.unwrap_or_default();
        if name.trim().is_empty() || !names.insert(name.clone()) {
            return Err(ApiError::InvalidRequestParameter);
        }
        checked.push(NewCustomField {
            field_id,
            kind,
            name,
            value: field.value.unwrap_or_default(),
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
/// `EnvelopeCustomFields`: both lists, always present.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomFieldsResponse {
    pub text_custom_fields: Vec<CustomFieldResponse>,
    pub list_custom_fields: Vec<CustomFieldResponse>,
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
    let mut out = CustomFieldsResponse {
        text_custom_fields: Vec::new(),
        list_custom_fields: Vec::new(),
    };
    for row in rows {
        let list = row.kind == LIST;
        let field = CustomFieldResponse {
            field_id: row.field_id.to_string(),
            name: row.name.clone(),
            value: row.value.clone(),
            show: bool_text(row.show),
            required: bool_text(row.required),
            list_items: list.then(|| row.list_items.clone()),
        };
        if list {
            out.list_custom_fields.push(field);
        } else {
            out.text_custom_fields.push(field);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn fields(value: serde_json::Value) -> Result<Vec<NewCustomField>, ApiError> {
        check_new(Some(serde_json::from_value(value).unwrap()))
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
