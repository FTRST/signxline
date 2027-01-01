//! Request and response types of the envelope operations (spec §8.2, plan
//! Tasks 7 to 9), and the helpers they share.
//!
//! Request types hold structs and lists only: no `#[serde(flatten)]`, no
//! `#[serde(deny_unknown_fields)]` and no map keyed by the caller's text, so
//! that an error path names only our own fields (see
//! [`parse_json`](crate::json::parse_json)) and an unknown field is accepted
//! and ignored (spec §8.8). Where the contract types a number or a boolean
//! as a string, a request may send either ([`opt_str_or_num`],
//! [`opt_str_or_bool`]); `null` reads as absent. Responses carry the types
//! the contract declares: strings, never JSON numbers or booleans, and no
//! `null` (an absent value is left out).
//!
//! A type that holds document content or an access code writes its `Debug`
//! by hand and shows neither (plan "Global Constraints").

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};
use signxline_core::EnvelopeId;
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

use crate::connect::NotificationInput;
use crate::custom_fields::{CustomFieldsInput, CustomFieldsResponse};
use crate::error::{ApiError, ErrorDetails};
use crate::json::{de_str_or_bool, de_str_or_num};
use crate::names::{ContractType, RequestBody};
use crate::recipients::{RecipientsInput, RecipientsResponse};

/// The longest caller ID an error message repeats.
pub const MAX_SHOWN_ID: usize = 64;

/// What an error message says in place of an ID that is neither digits nor
/// a GUID: the caller's text is never repeated.
pub const ID_NOT_SHOWN: &str = "(not shown)";

/// A string, or an integer as its digits.
#[derive(Deserialize)]
struct StrOrNum(#[serde(deserialize_with = "de_str_or_num")] String);

/// A boolean, or `"true"` / `"false"`.
#[derive(Deserialize)]
struct StrOrBool(#[serde(deserialize_with = "de_str_or_bool")] bool);

/// An optional field the contract types as a string that holds a number:
/// absent or `null` is `None`; a string or an integer is its text.
pub(crate) fn opt_str_or_num<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(Option::<StrOrNum>::deserialize(deserializer)?.map(|StrOrNum(s)| s))
}

/// [`opt_str_or_num`] of each item of a list.
pub(crate) fn opt_strs_or_nums<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<String>>, D::Error> {
    let list = Option::<Vec<StrOrNum>>::deserialize(deserializer)?;
    Ok(list.map(|list| list.into_iter().map(|StrOrNum(s)| s).collect()))
}

/// An optional field the contract types as a string that holds a boolean:
/// absent or `null` is `None`.
pub(crate) fn opt_str_or_bool<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<bool>, D::Error> {
    Ok(Option::<StrOrBool>::deserialize(deserializer)?.map(|StrOrBool(b)| b))
}

/// The ID a multi-item answer gives a failed item: what [`shown_id`] shows of
/// the one the request sent; none when it sent none, or an empty one.
pub(crate) fn failed_id(raw: Option<&str>) -> Option<String> {
    raw.filter(|raw| !raw.is_empty()).map(shown_id)
}

pub use signxline_core::envelope::MAX_ITEMS;

/// More than [`MAX_ITEMS`] items are `INVALID_REQUEST_PARAMETER` for the whole
/// call: each is decided on the state the ones before it left while the write
/// holds its transaction, and a new access code costs an argon2 hash.
pub(crate) fn check_count<T>(items: &[T]) -> Result<(), ApiError> {
    if items.len() > MAX_ITEMS {
        return Err(ApiError::InvalidRequestParameter);
    }
    Ok(())
}

/// What an error message may repeat of a caller's ID (lead of the Task 6
/// review): digits, cut to [`MAX_SHOWN_ID`] characters, or a GUID in its
/// lower-case hyphenated form; anything else is [`ID_NOT_SHOWN`].
pub fn shown_id(raw: &str) -> String {
    if !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()) {
        // ASCII only, so any byte index is a character boundary.
        return raw[..raw.len().min(MAX_SHOWN_ID)].to_owned();
    }
    if raw.len() == 36
        && let Ok(id) = raw.parse::<EnvelopeId>()
    {
        return id.to_string();
    }
    ID_NOT_SHOWN.to_owned()
}

/// A time as the responses give it: RFC 3339 in UTC.
pub fn date_time(t: OffsetDateTime) -> Result<String, ApiError> {
    t.to_offset(UtcOffset::UTC)
        .format(&Rfc3339)
        .map_err(|e| ApiError::internal("date time", &e))
}

/// [`date_time`] of an optional time.
pub fn opt_date_time(t: Option<OffsetDateTime>) -> Result<Option<String>, ApiError> {
    t.map(date_time).transpose()
}

/// A boolean as the contract's strings give it.
pub fn bool_text(b: bool) -> String {
    if b { "true" } else { "false" }.to_owned()
}

/// The envelope's `uri`, relative to the account (`/envelopes/{id}`).
pub fn envelope_uri(id: EnvelopeId) -> String {
    format!("/envelopes/{id}")
}

// ------------------------------------------------------------- requests

fn any_leaf(v: &serde_json::Value, leaf: fn(&serde_json::Value) -> bool) -> bool {
    match v {
        serde_json::Value::Object(o) => o.values().any(|v| any_leaf(v, leaf)),
        v => leaf(v),
    }
}

fn asks_leaf(v: &serde_json::Value) -> bool {
    crate::fields::asks(v).unwrap_or(true)
}

/// An object that asks for nothing is as good as absent.
pub(crate) fn unless_empty<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(d)?;
    if !any_leaf(&value, asks_leaf) {
        return Ok(None);
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(serde::de::Error::custom)
}

/// `notification` in an envelope's body. A placeholder (`null`, `false`, `{}`
/// and the like) is as good as absent. An object that sets something, if only to
/// false, is kept, and marked when it asks for nothing: a draft takes it, while
/// on a sent envelope it must not stand in the way of a resend or a void.
fn optional_notification<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<crate::notices::NotificationInput>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    let sets = |v: &serde_json::Value| match v {
        serde_json::Value::Null => false,
        serde_json::Value::String(s) => !s.trim().is_empty(),
        serde_json::Value::Array(a) => !a.is_empty(),
        _ => true,
    };
    let asks = any_leaf(&value, asks_leaf);
    if !asks && !(value.is_object() && any_leaf(&value, sets)) {
        return Ok(None);
    }
    match serde_json::from_value::<crate::notices::NotificationInput>(value) {
        Ok(mut input) => {
            input.neutral = !asks;
            Ok(Some(input))
        }
        Err(_) if !asks => Ok(None),
        Err(e) => Err(serde::de::Error::custom(e)),
    }
}

/// The body of `POST /envelopes` (the contract's `envelopeDefinition`): the
/// fields signxline reads (design §2.3, spec §8.2). Every other field is
/// ignored here; [`crate::fields`] refuses or logs, before this type is
/// parsed, the ones spec §8.8 names and the further ones its rule refuses.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeDefinition {
    pub brand_id: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub brand_lock: Option<bool>,
    #[serde(default, deserialize_with = "unless_empty")]
    pub workflow: Option<crate::workflow::WorkflowInput>,
    #[serde(default, deserialize_with = "optional_notification")]
    pub notification: Option<crate::notices::NotificationInput>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub enforce_signer_visibility: Option<bool>,
    /// `created` (the default) or `sent`, in any case (D-0181).
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub email_subject: Option<String>,
    #[serde(default)]
    pub email_blurb: Option<String>,
    #[serde(default)]
    pub documents: Option<Vec<DocumentInput>>,
    #[serde(default)]
    pub recipients: Option<RecipientsInput>,
    #[serde(default)]
    pub custom_fields: Option<CustomFieldsInput>,
    /// Only `false` is allowed (design §2.3).
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub allow_reassign: Option<bool>,
    /// Stored with the envelope; absent is `false` (spec §4, D-0149).
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub envelope_id_stamping: Option<bool>,
    #[serde(default)]
    pub event_notification: Option<NotificationInput>,
}

impl RequestBody for EnvelopeDefinition {
    const CONTRACT: ContractType = ContractType::EnvelopeDefinition;
}

/// One document of an envelope definition. `Debug` shows the length of
/// `documentBase64`, never its text.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentInput {
    #[serde(default, deserialize_with = "opt_str_or_num")]
    pub document_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    pub order: Option<String>,
    #[serde(default)]
    pub file_extension: Option<String>,
    #[serde(default)]
    pub document_base64: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub transform_pdf_fields: Option<bool>,
    /// The signer the document's transformed tabs go to (Plan 1.4b spec
    /// §7.3), stored per document on create.
    #[serde(default, deserialize_with = "opt_str_or_num")]
    pub assign_tabs_to_recipient_id: Option<String>,
    /// An HTML source, or `source: "document"` (Plan 2.4 spec §3).
    #[serde(default)]
    pub html_definition: Option<crate::html_definition::DocumentDefinition>,
}

impl fmt::Debug for DocumentInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocumentInput")
            .field("document_id", &self.document_id)
            .field("name", &self.name)
            .field("order", &self.order)
            .field("file_extension", &self.file_extension)
            .field(
                "document_base64_len",
                &self.document_base64.as_ref().map(String::len),
            )
            .field("transform_pdf_fields", &self.transform_pdf_fields)
            .field(
                "assign_tabs_to_recipient_id",
                &self.assign_tabs_to_recipient_id.as_ref().map(String::len),
            )
            .field("html_definition", &self.html_definition)
            .finish()
    }
}

/// The query of `GET /envelopes/{envelopeId}`: `include` only; the other
/// parameters the contract lists are ignored.
#[derive(Debug, Default, Deserialize)]
pub struct IncludeQuery {
    #[serde(default)]
    pub include: Option<String>,
}

/// What `include` embeds (spec §8.2): `recipients`, `documents`,
/// `custom_fields`, in any case and order; other values are ignored
/// (D-0005).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Includes {
    pub recipients: bool,
    pub documents: bool,
    pub custom_fields: bool,
}

impl Includes {
    /// The comma list `raw`; `None` embeds nothing.
    pub fn parse(raw: Option<&str>) -> Includes {
        let mut includes = Includes::default();
        for item in raw.unwrap_or_default().split(',').map(str::trim) {
            if item.eq_ignore_ascii_case("recipients") {
                includes.recipients = true;
            } else if item.eq_ignore_ascii_case("documents") {
                includes.documents = true;
            } else if item.eq_ignore_ascii_case("custom_fields") {
                includes.custom_fields = true;
            }
        }
        includes
    }
}

/// Whether the comma list `raw` of `include` names `tabs` (in any case, as
/// [`Includes::parse`] reads its items). It embeds tabs only together with
/// `recipients` (Plan 1.4b Task 11): the caller checks both.
pub fn includes_tabs(raw: Option<&str>) -> bool {
    raw.unwrap_or_default()
        .split(',')
        .map(str::trim)
        .any(|item| item.eq_ignore_ascii_case("tabs"))
}

/// The body of `PUT /envelopes/{envelopeId}` (the contract's `envelope`): the
/// fields an update reads. [`crate::fields`] refuses or logs others before
/// this type is parsed.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeUpdate {
    pub brand_id: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub brand_lock: Option<bool>,
    #[serde(default, deserialize_with = "unless_empty")]
    pub workflow: Option<crate::workflow::WorkflowInput>,
    #[serde(default, deserialize_with = "optional_notification")]
    pub notification: Option<crate::notices::NotificationInput>,
    /// `created`, `sent` or `voided`, in any case (D-0181).
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub voided_reason: Option<String>,
    #[serde(default)]
    pub email_subject: Option<String>,
    #[serde(default)]
    pub email_blurb: Option<String>,
    /// Only `false` is allowed, as on create (design §2.3).
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub allow_reassign: Option<bool>,
    /// Changes on a draft as `emailSubject` does (spec §4, D-0149).
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub envelope_id_stamping: Option<bool>,
}

impl RequestBody for EnvelopeUpdate {
    const CONTRACT: ContractType = ContractType::Envelope;
}

/// The query of `PUT /envelopes/{envelopeId}`: `resend_envelope` only; the
/// other parameters the contract lists are ignored.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateQuery {
    #[serde(default)]
    pub resend_envelope: Option<String>,
}

/// The query of `GET /envelopes`: the filters signxline reads. The other
/// parameters the contract lists are ignored; one of these given twice does
/// not parse.
#[derive(Debug, Default, Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    pub from_date: Option<String>,
    #[serde(default)]
    pub to_date: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub envelope_ids: Option<String>,
    #[serde(default)]
    pub folder_ids: Option<String>,
    #[serde(default)]
    pub count: Option<String>,
    #[serde(default)]
    pub start_position: Option<String>,
    #[serde(default)]
    pub include: Option<String>,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub user_filter: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub user_name: Option<String>,
    #[serde(default)]
    pub order: Option<String>,
    #[serde(default)]
    pub order_by: Option<String>,
}

/// The query of `PUT /envelopes/status`. The contract gives this operation no
/// `folder_ids` and no `include`, so they are ignored like any other.
#[derive(Debug, Default, Deserialize)]
pub struct StatusQuery {
    /// Only `request_body`.
    #[serde(default)]
    pub envelope_ids: Option<String>,
    #[serde(default)]
    pub from_date: Option<String>,
    #[serde(default)]
    pub to_date: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub count: Option<String>,
    #[serde(default)]
    pub start_position: Option<String>,
}

/// The body of `PUT /envelopes/status` (the contract's
/// `envelopeIdsRequest`).
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeIdsRequest {
    #[serde(default)]
    pub envelope_ids: Option<Vec<String>>,
}

impl RequestBody for EnvelopeIdsRequest {
    const CONTRACT: ContractType = ContractType::EnvelopeIdsRequest;
}

/// The body of `PUT …/documents` (the contract's `envelopeDefinition`): its
/// documents only. [`crate::fields`] refuses or logs other fields before this
/// type is parsed.
#[derive(Debug, Default, Deserialize)]
pub struct DocumentsDefinition {
    #[serde(default)]
    pub documents: Option<Vec<DocumentInput>>,
}

impl RequestBody for DocumentsDefinition {
    const CONTRACT: ContractType = ContractType::EnvelopeDefinition;
}

/// The body of `DELETE …/documents` (the contract's `envelopeDefinition`):
/// which documents go.
#[derive(Debug, Default, Deserialize)]
pub struct DocumentRefs {
    #[serde(default)]
    pub documents: Option<Vec<DocumentRef>>,
}

impl RequestBody for DocumentRefs {
    const CONTRACT: ContractType = ContractType::EnvelopeDefinition;
}

/// One document to delete: only its ID is read.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentRef {
    #[serde(default, deserialize_with = "opt_str_or_num")]
    pub document_id: Option<String>,
}

/// The query of `GET …/documents/{documentId}`: `certificate` and `encrypt`; the
/// other parameters the contract lists are ignored.
#[derive(Debug, Default, Deserialize)]
pub struct DocumentQuery {
    pub encrypt: Option<String>,
    #[serde(default)]
    pub certificate: Option<String>,
}

// ------------------------------------------------------------ responses

/// One item of a multi-item answer (spec §7.1, D-0006): `T` as it is stored,
/// or `F`, which holds the item's ID and its `errorDetails`.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum Item<T, F> {
    Applied(T),
    Failed(F),
}

/// The contract's `envelopeUpdateSummary`, the answer of
/// `PUT /envelopes/{envelopeId}`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeUpdateSummary {
    pub envelope_id: String,
}

/// The contract's `envelopesInformation`, the answer of `GET /envelopes` and
/// `PUT /envelopes/status`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopesInformation {
    /// How many envelopes this answer holds.
    pub result_set_size: String,
    /// How many match in all.
    pub total_set_size: String,
    pub start_position: String,
    /// The position of the last envelope in this answer, or `startPosition`
    /// when it holds none.
    pub end_position: String,
    pub envelopes: Vec<EnvelopeResponse>,
}

/// The contract's `envelopeSummary`, the answer of `POST /envelopes`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeSummary {
    pub envelope_id: String,
    pub status: String,
    pub status_date_time: String,
    pub uri: String,
}

/// The contract's `envelope`, the answer of `GET /envelopes/{envelopeId}`
/// (spec §8.2). The current routing order is in `recipients`, where the
/// contract declares it (`EnvelopeRecipients.currentRoutingOrder`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brand_id: Option<signxline_store::BrandId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brand_lock: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<serde_json::Value>,
    pub envelope_id: String,
    pub status: String,
    pub status_changed_date_time: String,
    pub created_date_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_date_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivered_date_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_date_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declined_date_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voided_date_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_date_time: Option<String>,
    pub email_subject: String,
    pub email_blurb: String,
    /// `"true"` or `"false"`, on every envelope (spec §4).
    pub envelope_id_stamping: String,
    pub purge_state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voided_reason: Option<String>,
    pub envelope_uri: String,
    pub recipients_uri: String,
    pub documents_uri: String,
    pub custom_fields_uri: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipients: Option<RecipientsResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub envelope_documents: Option<Vec<EnvelopeDocumentResponse>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_fields: Option<CustomFieldsResponse>,
}

/// The contract's `envelopeDocument`: a document's metadata, never its
/// content.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeDocumentResponse {
    pub document_id: String,
    pub name: String,
    pub order: String,
    /// `content`: every document of this plan is one.
    #[serde(rename = "type")]
    pub kind: String,
    pub size_bytes: String,
    pub uri: String,
    /// The stored page list (Plan 1.4b Task 9c), on a document that has
    /// one; none on another.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages: Option<Vec<PageResponse>>,
    /// The stored preparation error of a draft, on the document it names
    /// only (Plan 1.4b spec §9.2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_details: Option<crate::documents::StoredErrorDetails>,
}

/// The contract's `page`, as `envelopeDocument.pages` answers it: its ID,
/// number and displayed size in whole points at 72 dpi, never an image.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageResponse {
    pub page_id: String,
    pub sequence: String,
    pub width: String,
    pub height: String,
    pub dpi: String,
}

/// The contract's `envelopeDocumentsResult`: every document of the envelope,
/// or with [`Item`] one entry per document of the request.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeDocumentsResult<D> {
    pub envelope_id: String,
    pub envelope_documents: Vec<D>,
}

/// A document of a request that was not applied.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedDocument {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document_id: Option<String>,
    pub error_details: ErrorDetails,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn shown_id_repeats_digits_and_guids_only() {
        assert_eq!(shown_id("17"), "17");
        assert_eq!(shown_id(&"9".repeat(100)), "9".repeat(MAX_SHOWN_ID));
        let guid = EnvelopeId::new().to_string();
        assert_eq!(shown_id(&guid), guid);
        assert_eq!(shown_id(&guid.to_uppercase()), guid);
        for raw in [
            "",
            "1a",
            "<script>",
            "-1",
            " 1",
            "1 ",
            "x".repeat(36).as_str(),
        ] {
            assert_eq!(shown_id(raw), ID_NOT_SHOWN, "{raw:?}");
        }
    }

    #[test]
    fn includes_parse() {
        assert_eq!(Includes::parse(None), Includes::default());
        assert_eq!(
            Includes::parse(Some("recipients, Documents ,custom_fields,tabs,,x")),
            Includes {
                recipients: true,
                documents: true,
                custom_fields: true,
            }
        );
        assert_eq!(Includes::parse(Some("tabs,folders")), Includes::default());
    }

    #[test]
    fn includes_tabs_reads_its_own_item() {
        assert!(!includes_tabs(None));
        assert!(!includes_tabs(Some("")));
        assert!(!includes_tabs(Some("recipients,documents")));
        assert!(!includes_tabs(Some("tabsx,xtabs")));
        assert!(includes_tabs(Some("recipients, Tabs ")));
        assert!(includes_tabs(Some("tabs")));
    }

    /// Lead 2 of the Task 6 review: each request type accepts an unknown
    /// field.
    #[test]
    fn envelope_definition_accepts_unknown_fields() {
        let d: EnvelopeDefinition = serde_json::from_value(json!({
            "status": "created",
            "somethingNew": {"nested": [1, 2]},
            "allowReassign": "false",
        }))
        .unwrap();
        assert_eq!(d.status.as_deref(), Some("created"));
        assert_eq!(d.allow_reassign, Some(false));
    }

    #[test]
    fn document_input_accepts_unknown_fields() {
        let d: DocumentInput = serde_json::from_value(json!({
            "documentId": 3,
            "order": "2",
            "remoteUrl": "ignored",
            "transformPdfFields": true,
            "documentBase64": null,
        }))
        .unwrap();
        assert_eq!(d.document_id.as_deref(), Some("3"));
        assert_eq!(d.order.as_deref(), Some("2"));
        assert_eq!(d.transform_pdf_fields, Some(true));
        assert!(d.document_base64.is_none());
    }

    /// Plan 1.4b Task 9b: `assignTabsToRecipientId` is read as a string or
    /// an integer; the other document fields of 1.4b stay unknown here.
    #[test]
    fn document_input_reads_assign_tabs_to_recipient_id() {
        let d: DocumentInput = serde_json::from_value(json!({
            "documentId": "1",
            "assignTabsToRecipientId": 2,
            "applyAnchorTabs": "true",
            "tabs": {"textTabs": []},
        }))
        .unwrap();
        assert_eq!(d.assign_tabs_to_recipient_id.as_deref(), Some("2"));
        let d: DocumentInput =
            serde_json::from_value(json!({"assignTabsToRecipientId": "3"})).unwrap();
        assert_eq!(d.assign_tabs_to_recipient_id.as_deref(), Some("3"));
        let d: DocumentInput = serde_json::from_value(json!({})).unwrap();
        assert!(d.assign_tabs_to_recipient_id.is_none());
    }

    #[test]
    fn include_query_accepts_unknown_fields() {
        let q: IncludeQuery =
            serde_json::from_value(json!({"include": "recipients", "advanced_update": "true"}))
                .unwrap();
        assert_eq!(q.include.as_deref(), Some("recipients"));
    }

    #[test]
    fn update_and_list_types_accept_unknown_fields() {
        let u: EnvelopeUpdate = serde_json::from_value(json!({
            "status": "voided",
            "voidedReason": "R",
            "emailSubject": null,
            "purgeState": "unpurged",
        }))
        .unwrap();
        assert_eq!(u.status.as_deref(), Some("voided"));
        assert_eq!(u.voided_reason.as_deref(), Some("R"));
        assert!(u.email_subject.is_none());
        let q: UpdateQuery =
            serde_json::from_value(json!({"resend_envelope": "true", "advanced_update": "x"}))
                .unwrap();
        assert_eq!(q.resend_envelope.as_deref(), Some("true"));
        let q: ListQuery =
            serde_json::from_value(json!({"from_date": "2027-01-15", "order": "desc"})).unwrap();
        assert_eq!(q.from_date.as_deref(), Some("2027-01-15"));
        let q: StatusQuery =
            serde_json::from_value(json!({"envelope_ids": "request_body", "include": "x"}))
                .unwrap();
        assert_eq!(q.envelope_ids.as_deref(), Some("request_body"));
        let b: EnvelopeIdsRequest =
            serde_json::from_value(json!({"envelopeIds": ["a"], "transactionIds": ["b"]})).unwrap();
        assert_eq!(b.envelope_ids.unwrap(), vec!["a"]);
    }

    #[test]
    fn documents_definition_accepts_unknown_fields() {
        let d: DocumentsDefinition = serde_json::from_value(json!({
            "documents": [{"documentId": "1"}],
            "emailSubject": 7,
        }))
        .unwrap();
        assert_eq!(d.documents.unwrap().len(), 1);
    }

    #[test]
    fn document_refs_accepts_unknown_fields() {
        let d: DocumentRefs =
            serde_json::from_value(json!({"documents": null, "recipients": 1})).unwrap();
        assert!(d.documents.is_none());
    }

    #[test]
    fn document_ref_accepts_unknown_fields() {
        // A field that is not read may have any type.
        let d: DocumentRef =
            serde_json::from_value(json!({"documentId": 4, "name": 1, "order": []})).unwrap();
        assert_eq!(d.document_id.as_deref(), Some("4"));
    }

    #[test]
    fn document_query_accepts_unknown_fields() {
        let q: DocumentQuery =
            serde_json::from_value(json!({"certificate": "true", "watermark": "x"})).unwrap();
        assert_eq!(q.certificate.as_deref(), Some("true"));
    }

    #[test]
    fn failed_id_only_when_one_was_sent() {
        assert_eq!(failed_id(None), None);
        assert_eq!(failed_id(Some("")), None);
        assert_eq!(failed_id(Some("7")).as_deref(), Some("7"));
        assert_eq!(failed_id(Some("a b")).as_deref(), Some(ID_NOT_SHOWN));
    }

    #[test]
    fn document_input_debug_hides_content() {
        let d = DocumentInput {
            document_id: Some("1".into()),
            document_base64: Some("SECRET-MARKER-BASE64".into()),
            ..DocumentInput::default()
        };
        let shown = format!("{d:?}");
        assert!(!shown.contains("SECRET-MARKER"), "{shown}");
        assert!(shown.contains("document_base64_len: Some(20)"), "{shown}");
    }
}
