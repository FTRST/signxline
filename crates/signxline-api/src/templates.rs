//! The template operations (Plan 2.1, spec §3, §4). A template is a row of
//! `envelope` with kind `template`; its documents, recipients, tabs and custom
//! fields are the draft's, read and written with the kind `template`.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::{QueryRejection, RawPathParamsRejection};
use axum::extract::{Query, RawPathParams, Request, State};
use axum::http::StatusCode;
use serde::Serialize;
use serde::de::DeserializeOwned;
use signxline_core::EnvelopeId;
use signxline_core::envelope::{Folder, Transition};
use signxline_store::EnvelopeKind;

use crate::contract_names::ContractType;
use crate::custom_fields::{
    CustomFieldInput, CustomFieldItem, CustomFieldRef, CustomFieldsInput, CustomFieldsResponse,
    read_fields,
};
use crate::envelopes::{
    TemplateMeta, UPDATE_ACTION, check_blurb, client_ip, create_from, embedded_response,
    optional_json_body, parse_definition, path_param, read_definition, store_error,
};
use crate::error::ApiError;
use crate::guard::Caller;
use crate::json::Body;
use crate::model::{
    EnvelopeDocumentResponse, EnvelopeUpdateSummary, IncludeQuery, Includes, date_time,
    includes_tabs, opt_date_time, opt_str_or_bool,
};
use crate::names::RequestBody;
use crate::recipients::{
    RECIPIENT_ID_PARAM, RecipientItem, RecipientsInput, RecipientsQuery, RecipientsResponse,
    RecipientsUpdateSummary,
};
use crate::state::ApiState;
use crate::tabs::TabsBody;
use crate::write::{Change, Fresh, Retry, Target, TemplateEdit, audit_effect, write_envelope};

/// The path parameter that names a template.
const TEMPLATE_ID_PARAM: &str = "templateId";

/// The body of `Templates_PostTemplates` and `Templates_PutTemplate`:
/// `envelopeTemplate` (spec §4). Only what a template has beside a draft's
/// fields is read here; the rest is read as an `envelopeDefinition`.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EnvelopeTemplateInput {
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) description: Option<String>,
    /// Only `false` until Plan 3.2 (D-0216).
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub(crate) shared: Option<bool>,
}

impl RequestBody for EnvelopeTemplateInput {
    const CONTRACT: ContractType = ContractType::EnvelopeTemplate;
}

/// The body of the template recipient operations: `templateRecipients`, read
/// as the envelope recipients are.
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct TemplateRecipientsInput(pub(crate) RecipientsInput);

impl RequestBody for TemplateRecipientsInput {
    const CONTRACT: ContractType = ContractType::TemplateRecipients;
}

/// The body of the template recipient tab operations: `templateTabs`, read as
/// the envelope recipient tabs are.
#[derive(serde::Deserialize)]
pub(crate) struct TemplateTabsInput(pub(crate) TabsBody);

impl RequestBody for TemplateTabsInput {
    const CONTRACT: ContractType = ContractType::TemplateTabs;
}

/// The body of the template custom field operations: `templateCustomFields`,
/// read as the envelope custom fields are.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(bound(deserialize = "F: serde::Deserialize<'de> + Default"))]
pub(crate) struct TemplateCustomFieldsInput<F = CustomFieldInput>(pub(crate) CustomFieldsInput<F>);

impl<F: DeserializeOwned + Default> RequestBody for TemplateCustomFieldsInput<F> {
    const CONTRACT: ContractType = ContractType::TemplateCustomFields;
}

/// The template ID of the path. A value that is no GUID names no template.
fn path_template_id(params: &crate::envelopes::PathParams) -> Result<EnvelopeId, ApiError> {
    if params.is_err() {
        return Err(ApiError::TemplateDoesNotExist);
    }
    path_param(params, TEMPLATE_ID_PARAM)?
        .parse()
        .map_err(|_| ApiError::TemplateDoesNotExist)
}

/// The URI of a template, as the contract's `uri` names it.
pub(crate) fn template_uri(id: EnvelopeId) -> String {
    format!("/templates/{id}")
}

// ------------------------------------------------------------------ create

/// The contract's `templateSummary`: the answer of a create.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSummary {
    pub template_id: String,
    pub name: String,
    pub uri: String,
}

/// The fields of a template's recipients refused by name when they ask for
/// something (spec §9, D-0216): a lock that ignoring would lift, and a default
/// recipient for form fields, which a template doesn't map.
const REFUSED_ON_TEMPLATE_RECIPIENT: [&str; 2] = ["templateLocked", "defaultRecipient"];

/// The field `name` of a JSON object, its name in any case, as the contract's
/// names match.
pub(crate) fn field_any_case<'v>(
    object: &'v serde_json::Value,
    name: &str,
) -> Option<&'v serde_json::Value> {
    object
        .as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v)
}

/// Whether a flag asks for something: `true`, or the text `true` in any case.
fn says_true(v: Option<&serde_json::Value>) -> bool {
    match v {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => s.trim().eq_ignore_ascii_case("true"),
        _ => false,
    }
}

/// The first of `fields` that a recipient of the recipients object
/// `recipients` sets true, in the order of `fields`.
pub(crate) fn refused_on_recipients(
    recipients: &serde_json::Value,
    fields: &[&'static str],
) -> Option<&'static str> {
    let lists = recipients.as_object()?;
    fields.iter().copied().find(|field| {
        lists
            .values()
            .filter_map(serde_json::Value::as_array)
            .flatten()
            .any(|r| says_true(field_any_case(r, field)))
    })
}

/// The first top-level field of a template's create or change refused by
/// name (D-0216): `allowRecipientRecursion` true, and a password, which
/// ignoring would leave the template open to every sender.
fn refused_on_template(body: &serde_json::Value) -> Option<&'static str> {
    if says_true(field_any_case(body, "allowRecipientRecursion")) {
        Some("allowRecipientRecursion")
    } else if says_true(field_any_case(body, "passwordProtected")) {
        Some("passwordProtected")
    } else if field_any_case(body, "newPassword")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        Some("newPassword")
    } else {
        None
    }
}

/// [`refused_on_template`], then on the template's recipients
/// [`REFUSED_ON_TEMPLATE_RECIPIENT`], as `NOT_IMPLEMENTED_IN_THIS_RELEASE`.
fn check_template_body(raw: &[u8], recipients_at: Option<&str>) -> Result<(), ApiError> {
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(raw) else {
        return Ok(());
    };
    let refused = match recipients_at {
        Some(name) => refused_on_template(&body).or_else(|| {
            field_any_case(&body, name)
                .and_then(|r| refused_on_recipients(r, &REFUSED_ON_TEMPLATE_RECIPIENT))
        }),
        None => refused_on_recipients(&body, &REFUSED_ON_TEMPLATE_RECIPIENT),
    };
    match refused {
        Some(field) => Err(ApiError::NotImplementedInThisRelease { field }),
        None => Ok(()),
    }
}

/// [`crate::recipients::read_recipients`] for a template: the envelope's checks, then
/// [`REFUSED_ON_TEMPLATE_RECIPIENT`].
async fn read_template_recipients(
    req: Request,
    sms: bool,
) -> Result<TemplateRecipientsInput, ApiError> {
    let raw = optional_json_body(req).await?;
    let body = Body::new(&raw, TemplateRecipientsInput::CONTRACT)?;
    crate::fields::check_recipients_fields_of(&body, sms)?;
    check_template_body(&raw, None)?;
    body.parse()
}

/// `Templates_PostTemplates`: creates a template from an `envelopeTemplate`,
/// as JSON or as the first part of a multipart body, the way a draft is
/// created (spec §4). Answers `201` with `templateSummary`.
///
/// Refused besides a draft's refusals: `status` other than `created`
/// (`INVALID_REQUEST_PARAMETER`: a template is never sent), `shared` true
/// (D-0216), and by name what a template does not offer (spec §3.2):
/// `workflow`, `notification`, `eventNotification` and
/// `enforceSignerVisibility`. A recipient without a `roleName`, or with one
/// another recipient has, is `INVALID_REQUEST_PARAMETER`.
pub async fn create_template(
    State(state): State<Arc<ApiState>>,
    mut caller: Caller,
    req: Request,
) -> Result<(StatusCode, Json<TemplateSummary>), ApiError> {
    let client_ip = client_ip(&req);
    let (raw, parts) = read_definition(req).await?;
    let own: EnvelopeTemplateInput = Body::new(&raw, ContractType::EnvelopeTemplate)?.parse()?;
    if own.shared == Some(true) {
        return Err(ApiError::NotImplementedInThisRelease { field: "shared" });
    }
    let definition = parse_definition(&state, &caller, &raw)?;
    caller.check_body(definition.documents.as_ref().is_some_and(|d| !d.is_empty()))?;
    check_template_body(&raw, Some("recipients"))?;
    drop(raw);
    // A template is never sent (spec §2.1): only `created`, in any case.
    if definition
        .status
        .as_deref()
        .is_some_and(|s| !s.eq_ignore_ascii_case("created"))
    {
        return Err(ApiError::InvalidRequestParameter);
    }
    let refused = if definition.workflow.is_some() {
        Some("workflow")
    } else if definition.notification.is_some() {
        Some("notification")
    } else if definition.event_notification.is_some() {
        Some("eventNotification")
    } else if definition.enforce_signer_visibility == Some(true) {
        Some("enforceSignerVisibility")
    } else {
        None
    };
    if let Some(field) = refused {
        return Err(ApiError::NotImplementedInThisRelease { field });
    }
    let name = own.name.unwrap_or_default();
    let meta = TemplateMeta {
        name: name.clone(),
        description: own.description.unwrap_or_default(),
    };
    let summary = create_from(
        &state,
        &caller,
        client_ip,
        definition,
        parts,
        Some(meta),
        None,
    )
    .await?;
    let id: EnvelopeId = summary
        .envelope_id
        .parse()
        .map_err(|e| ApiError::internal("template create", &e))?;
    Ok((
        StatusCode::CREATED,
        Json(TemplateSummary {
            template_id: id.to_string(),
            name,
            uri: template_uri(id),
        }),
    ))
}

// ------------------------------------------------------------------ update

/// What `Templates_PutTemplate` reads of an `envelopeTemplate` (spec §4):
/// what it changes, and what it refuses. Every other field is ignored.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TemplateUpdate {
    pub brand_id: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub brand_lock: Option<bool>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    email_subject: Option<String>,
    #[serde(default)]
    email_blurb: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    envelope_id_stamping: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    shared: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    enforce_signer_visibility: Option<bool>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    purge_state: Option<String>,
    #[serde(default)]
    recipients: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    documents: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    custom_fields: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    workflow: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    notification: Option<serde::de::IgnoredAny>,
}

impl RequestBody for TemplateUpdate {
    const CONTRACT: ContractType = ContractType::EnvelopeTemplate;
}

impl TemplateUpdate {
    /// The first field refused by name: `purgeState` (D-0212: no operation
    /// purges a template), `shared` true (D-0216), what changes through its
    /// own operations, and what a template doesn't offer (spec §3.2).
    fn refused(&self) -> Option<&'static str> {
        if self.purge_state.as_deref().is_some_and(|s| !s.is_empty()) {
            Some("purgeState")
        } else if self.shared == Some(true) {
            Some("shared")
        } else if self.recipients.is_some() {
            Some("recipients")
        } else if self.documents.is_some() {
            Some("documents")
        } else if self.custom_fields.is_some() {
            Some("customFields")
        } else if self.workflow.is_some() {
            Some("workflow")
        } else if self.notification.is_some() {
            Some("notification")
        } else if self.enforce_signer_visibility == Some(true) {
            Some("enforceSignerVisibility")
        } else {
            None
        }
    }
}

/// `Templates_PutTemplate`: changes a template's `name`, `description`,
/// `emailSubject`, `emailBlurb` and `envelopeIdStamping` (spec §4). A value
/// equal to the stored one is no change; a change is audited by the names of
/// the fields and moves `lastModified`. Answers `200` with
/// `templateUpdateSummary`, whose `envelopeId` is the template's ID.
///
/// Refused: the fields of [`TemplateUpdate::refused`] by name, a `status`
/// other than `created` (`INVALID_REQUEST_PARAMETER`), and any change of a
/// template in the recycle bin (`ENVELOPE_INVALID_STATUS`, as a draft's,
/// D-0212).
pub async fn put_template(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<EnvelopeUpdateSummary>, ApiError> {
    let template_id = path_template_id(&params)?;
    let client_ip = client_ip(&req);
    let raw = optional_json_body(req).await?;
    let update: TemplateUpdate = Body::new(&raw, TemplateUpdate::CONTRACT)?.parse()?;
    if let Some(field) = update.refused() {
        return Err(ApiError::NotImplementedInThisRelease { field });
    }
    check_template_body(&raw, Some("recipients"))?;
    drop(raw);
    if update
        .status
        .as_deref()
        .is_some_and(|s| !s.eq_ignore_ascii_case("created"))
    {
        return Err(ApiError::InvalidRequestParameter);
    }
    check_blurb(update.email_blurb.as_deref())?;

    let writer = caller.writer();
    let target = Target::template(&state, &writer, template_id, client_ip);
    let summary = write_envelope(&target, Retry::Fresh, |fresh: &Fresh| {
        let row = &fresh.envelope;
        let differs = |new: &Option<String>, old: &String| new.clone().filter(|n| n != old);
        let own = fresh
            .template
            .as_ref()
            .ok_or(ApiError::TemplateDoesNotExist)?;
        let name = differs(&update.name, &own.name);
        let description = differs(&update.description, &own.description);
        let brand = crate::brands::change(row, update.brand_id.as_deref(), update.brand_lock)?;
        let email_subject = differs(&update.email_subject, &row.email_subject);
        let email_blurb = differs(&update.email_blurb, &row.email_blurb);
        let envelope_id_stamping = update
            .envelope_id_stamping
            .filter(|&new| new != fresh.prep.envelope_id_stamping);
        let fields: Vec<&str> = [
            ("brandId", brand.is_some()),
            ("name", name.is_some()),
            ("description", description.is_some()),
            ("emailSubject", email_subject.is_some()),
            ("emailBlurb", email_blurb.is_some()),
            ("envelopeIdStamping", envelope_id_stamping.is_some()),
        ]
        .into_iter()
        .filter_map(|(field, changed)| changed.then_some(field))
        .collect();
        if !fields.is_empty() && row.folder == Folder::RecycleBin {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        let summary = EnvelopeUpdateSummary {
            envelope_id: template_id.to_string(),
        };
        let mut change = Change::new(
            Transition {
                state: fresh.state(),
                effects: Vec::new(),
            },
            summary,
        );
        if !fields.is_empty() {
            let details = BTreeMap::from([("fields".to_owned(), fields.join(","))]);
            change
                .events
                .push((audit_effect(UPDATE_ACTION, details), row.status));
            change.brand = brand;
            change.email_subject = email_subject;
            change.email_blurb = email_blurb;
            change.envelope_id_stamping = envelope_id_stamping;
            if name.is_some() || description.is_some() {
                change.template = Some(TemplateEdit { name, description });
            }
        }
        Ok(change)
    })
    .await?;
    Ok(Json(summary))
}

// --------------------------------------------------------------------- get

/// The contract's `userInfo` of a template's owner: its ID only.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerResponse {
    pub user_id: String,
}

/// The contract's `envelopeTemplate`, the answer of
/// `GET /templates/{templateId}` (spec §4).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brand_id: Option<signxline_store::BrandId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brand_lock: Option<String>,
    pub template_id: String,
    pub uri: String,
    pub name: String,
    pub description: String,
    pub shared: String,
    pub owner: OwnerResponse,
    pub created: String,
    pub last_modified: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used: Option<String>,
    pub email_subject: String,
    pub email_blurb: String,
    pub envelope_id_stamping: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_date_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipients: Option<RecipientsResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub documents: Option<Vec<TemplateDocumentResponse>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_fields: Option<CustomFieldsResponse>,
}

/// The contract's `document`, as `envelopeTemplate.documents` answers it:
/// `pages` is the count of a document whose pages are known.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateDocumentResponse {
    pub document_id: String,
    pub name: String,
    pub order: String,
    pub uri: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages: Option<String>,
}

impl TemplateDocumentResponse {
    fn of(template_id: EnvelopeId, doc: EnvelopeDocumentResponse) -> Self {
        TemplateDocumentResponse {
            uri: format!(
                "{}/documents/{}",
                template_uri(template_id),
                doc.document_id
            ),
            document_id: doc.document_id,
            name: doc.name,
            order: doc.order,
            pages: doc.pages.map(|p| p.len().to_string()),
        }
    }
}

/// `Templates_GetTemplate`: the template with its recipients and custom
/// fields; `include=documents` adds its documents and `include=tabs` each
/// signer's tabs. Other `include` values are ignored (READING: the reference
/// lists `documents` and `tabs` as what `include` adds, so recipients and
/// custom fields are always answered).
pub async fn get_template(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    query: Result<Query<IncludeQuery>, QueryRejection>,
) -> Result<Json<TemplateResponse>, ApiError> {
    let template_id = path_template_id(&params)?;
    let Query(query) = query.map_err(|_| ApiError::InvalidRequestParameter)?;
    let asked = Includes::parse(query.include.as_deref());
    let includes = Includes {
        recipients: true,
        documents: asked.documents,
        custom_fields: true,
    };
    let with_tabs = includes_tabs(query.include.as_deref());
    let kind = EnvelopeKind::Template;
    let account = caller.account.id;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let row = tx
        .get_envelope(account, template_id, &caller.viewer, kind)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::TemplateDoesNotExist)?;
    let own = tx
        .template_row(account, &caller.viewer, template_id, kind)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::TemplateDoesNotExist)?;
    let answer = template_answer(&mut *tx, &caller, &row, own, includes, with_tabs).await?;
    tx.rollback().await.map_err(store_error)?;
    Ok(Json(answer))
}

/// The contract's `envelopeTemplate` of `row` and its `template` row `own`,
/// with what `includes` names and, with `with_tabs`, each recipient's tabs.
/// A template purged meanwhile is `ENVELOPE_DOES_NOT_EXIST`, as
/// [`embedded_response`] answers it.
pub(crate) async fn template_answer(
    tx: &mut (dyn signxline_store::Tx + '_),
    caller: &Caller,
    row: &signxline_store::EnvelopeRow,
    own: signxline_store::TemplateRow,
    includes: Includes,
    with_tabs: bool,
) -> Result<TemplateResponse, ApiError> {
    let kind = EnvelopeKind::Template;
    let template_id = row.id;
    let mut answer = embedded_response(&mut *tx, caller, row, includes).await?;
    if with_tabs && let Some(recipients) = answer.recipients.as_mut() {
        let rows = tx
            .recipients(caller.account.id, &caller.viewer, template_id, kind)
            .await
            .map_err(store_error)?;
        let (tabs, sources) = crate::tabs::read_all(&mut *tx, caller, template_id, kind).await?;
        crate::tabs::embed(recipients, &rows, &tabs, &sources)?;
    }
    Ok(TemplateResponse {
        template_id: template_id.to_string(),
        uri: template_uri(template_id),
        name: own.name,
        description: own.description,
        shared: "false".to_owned(),
        owner: OwnerResponse {
            user_id: row.sender_user_id.to_string(),
        },
        created: date_time(row.created_at)?,
        last_modified: date_time(own.changed_at)?,
        last_used: opt_date_time(own.last_used_at)?,
        brand_id: answer.brand_id,
        brand_lock: answer.brand_lock,
        email_subject: answer.email_subject,
        email_blurb: answer.email_blurb,
        envelope_id_stamping: answer.envelope_id_stamping,
        deleted_date_time: answer.deleted_date_time,
        recipients: answer.recipients,
        documents: answer.envelope_documents.map(|docs| {
            docs.into_iter()
                .map(|doc| TemplateDocumentResponse::of(template_id, doc))
                .collect()
        }),
        custom_fields: answer.custom_fields,
    })
}

/// `count` of `Templates_GetTemplates` when the request has none, and the
/// largest: the reference's default limit of 2,000 templates (D-0211).
pub const TEMPLATE_LIST_COUNT: u32 = 2000;

/// The longest `search_text`, in characters (the reference's limit).
pub const SEARCH_TEXT_MAX: usize = 48;

/// The query of `GET /templates`: the parameters read (spec §3.1). The others
/// the contract lists are ignored; one of these given twice does not parse.
#[derive(Debug, Default, serde::Deserialize)]
pub struct TemplateListQuery {
    #[serde(default)]
    pub search_text: Option<String>,
    #[serde(default)]
    pub count: Option<String>,
    #[serde(default)]
    pub start_position: Option<String>,
    #[serde(default)]
    pub order: Option<String>,
    #[serde(default)]
    pub order_by: Option<String>,
    #[serde(default)]
    pub folder_types: Option<String>,
    #[serde(default)]
    pub include: Option<String>,
}

/// The contract's `envelopeTemplateResults`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateResults {
    pub result_set_size: String,
    pub total_set_size: String,
    pub start_position: String,
    pub end_position: String,
    pub envelope_templates: Vec<TemplateResponse>,
}

/// `Templates_GetTemplates`: the caller's templates (an admin's: the
/// account's), outside the recycle bin unless `folder_types` names it, by
/// name unless `order_by` says otherwise (D-0211), with what `include` names
/// (`recipients`, `documents`, `custom_fields`).
pub async fn list_templates(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    query: Result<Query<TemplateListQuery>, QueryRejection>,
) -> Result<Json<TemplateResults>, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::InvalidRequestParameter)?;
    let filter = template_filter(&query)?;
    let includes = Includes::parse(query.include.as_deref());
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let (rows, total) = tx
        .list_templates(caller.account.id, &caller.viewer, &filter)
        .await
        .map_err(store_error)?;
    let mut templates = Vec::with_capacity(rows.len());
    for (row, own) in rows {
        // Under READ COMMITTED a purge may commit after the list was read:
        // that template is gone and is left out.
        match template_answer(&mut *tx, &caller, &row, own, includes, false).await {
            Ok(template) => templates.push(template),
            Err(ApiError::EnvelopeDoesNotExist) => {}
            Err(e) => return Err(e),
        }
    }
    tx.rollback().await.map_err(store_error)?;
    Ok(Json(TemplateResults {
        result_set_size: templates.len().to_string(),
        total_set_size: total.to_string(),
        start_position: filter.start.to_string(),
        end_position: crate::list::end_position(filter.start, templates.len()).to_string(),
        envelope_templates: templates,
    }))
}

/// The store filter of `query`. A value that does not parse, a
/// `search_text` longer than [`SEARCH_TEXT_MAX`], or an `order` or
/// `order_by` the reference doesn't list is `INVALID_REQUEST_PARAMETER`.
fn template_filter(query: &TemplateListQuery) -> Result<signxline_store::TemplateFilter, ApiError> {
    use signxline_store::TemplateOrder;
    let search = match query.search_text.as_deref() {
        Some(text) if text.contains(char::REPLACEMENT_CHARACTER) => {
            return Err(ApiError::InvalidRequestParameter);
        }
        Some(text) if text.chars().count() > SEARCH_TEXT_MAX => {
            return Err(ApiError::InvalidRequestParameter);
        }
        Some("") | None => None,
        Some(text) => Some(text.to_owned()),
    };
    let order = match query.order_by.as_deref().map(str::trim) {
        None => TemplateOrder::Name,
        Some(v) if v.eq_ignore_ascii_case("name") => TemplateOrder::Name,
        Some(v) if v.eq_ignore_ascii_case("modified") => TemplateOrder::Modified,
        Some(v) if v.eq_ignore_ascii_case("used") => TemplateOrder::Used,
        Some(_) => return Err(ApiError::InvalidRequestParameter),
    };
    let descending = match query.order.as_deref().map(str::trim) {
        None => false,
        Some(v) if v.eq_ignore_ascii_case("asc") => false,
        Some(v) if v.eq_ignore_ascii_case("desc") => true,
        Some(_) => return Err(ApiError::InvalidRequestParameter),
    };
    // The reference lists `recylebin`; `recyclebin` is read too.
    let recycle_bin = query.folder_types.as_deref().is_some_and(|raw| {
        raw.split(',').map(str::trim).any(|item| {
            item.eq_ignore_ascii_case("recyclebin") || item.eq_ignore_ascii_case("recylebin")
        })
    });
    Ok(signxline_store::TemplateFilter {
        search,
        recycle_bin,
        order,
        descending,
        start: query
            .start_position
            .as_deref()
            .map_or(Ok(0), crate::list::parse_number)?,
        count: query
            .count
            .as_deref()
            .map_or(Ok(TEMPLATE_LIST_COUNT), crate::list::parse_number)?
            .min(TEMPLATE_LIST_COUNT),
    })
}

// ------------------------------------------------------------ recipients

/// The template and the kind its recipient operations name.
fn template_subject(
    params: &crate::envelopes::PathParams,
) -> Result<(EnvelopeId, EnvelopeKind), ApiError> {
    Ok((path_template_id(params)?, EnvelopeKind::Template))
}

/// `Recipients_GetTemplateRecipients`: the template's recipients, as
/// `Recipients_GetRecipients` gives an envelope's (`include_tabs` too).
pub async fn get_template_recipients(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    query: Result<Query<RecipientsQuery>, QueryRejection>,
) -> Result<Json<RecipientsResponse>, ApiError> {
    let (template_id, kind) = template_subject(&params)?;
    crate::recipients::get_recipients_of(&state, &caller, template_id, kind, query).await
}

/// `Recipients_PostTemplateRecipients`: adds recipients to the template, as
/// to a draft. Each needs a role name no other recipient of the template has,
/// byte for byte; name and email may be left out (spec §4).
pub async fn add_template_recipients(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<(StatusCode, Json<RecipientsResponse<RecipientItem>>), ApiError> {
    let subject = template_subject(&params)?;
    let client_ip = client_ip(&req);
    let TemplateRecipientsInput(input) = read_template_recipients(req, state.sms.is_some()).await?;
    crate::recipients::add_recipients_to(&state, &caller, subject, client_ip, input).await
}

/// `Recipients_PutTemplateRecipients`: changes the template's recipients
/// and adds those it does not have, as on a draft, with the role rules of
/// [`add_template_recipients`]; `templateRequired` changes too.
pub async fn update_template_recipients(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<RecipientsUpdateSummary>, ApiError> {
    let subject = template_subject(&params)?;
    let client_ip = client_ip(&req);
    let TemplateRecipientsInput(input) = read_template_recipients(req, state.sms.is_some()).await?;
    crate::recipients::update_recipients_of(&state, &caller, subject, client_ip, input).await
}

/// `Recipients_DeleteTemplateRecipients`: removes the recipients the body
/// lists, by ID alone.
pub async fn remove_template_recipients(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<RecipientsResponse<RecipientItem>>, ApiError> {
    let subject = template_subject(&params)?;
    let client_ip = client_ip(&req);
    let raw = optional_json_body(req).await?;
    crate::recipients::remove_recipients_of(&state, &caller, subject, client_ip, &raw).await
}

/// `Recipients_DeleteTemplateRecipient`: removes the recipient of the path.
/// A body is not read, as for an envelope's recipient.
pub async fn remove_template_recipient(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<RecipientsResponse>, ApiError> {
    let subject = template_subject(&params)?;
    let recipient_id = path_param(&params, RECIPIENT_ID_PARAM)?;
    let client_ip = client_ip(&req);
    drop(req);
    crate::recipients::remove_recipient_of(&state, &caller, subject, client_ip, recipient_id).await
}

// ------------------------------------------------------------------ tabs

/// A tab call on the template of the path, its body read as `templateTabs`.
async fn template_tab_call(
    params: &crate::envelopes::PathParams,
    req: Request,
) -> Result<crate::tabs::TabCall, ApiError> {
    let subject = template_subject(params)?;
    crate::tabs::TabCall::read_as(subject, params, req, |body| {
        crate::json::parse_json::<TemplateTabsInput>(body).map(|TemplateTabsInput(TabsBody(v))| v)
    })
    .await
}

/// `Recipients_GetTemplateRecipientTabs`: the tabs of a recipient of the
/// template, as `Recipients_GetRecipientTabs` gives a draft's.
pub async fn get_template_recipient_tabs(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let subject = template_subject(&params)?;
    let raw = path_param(&params, RECIPIENT_ID_PARAM)?;
    crate::tabs::get_recipient_tabs_of(&state, &caller, subject, raw).await
}

/// `Recipients_PostTemplateRecipientTabs`: adds tabs to a signer of the
/// template, as to a draft's (spec §4).
pub async fn add_template_recipient_tabs(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let call = template_tab_call(&params, req).await?;
    crate::tabs::post_recipient_tabs_of(&state, &caller, call).await
}

/// `Recipients_PutTemplateRecipientTabs`: changes tabs of a signer of the
/// template, as a draft's.
pub async fn update_template_recipient_tabs(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<serde_json::Value>, ApiError> {
    let call = template_tab_call(&params, req).await?;
    crate::tabs::put_recipient_tabs_of(&state, &caller, call).await
}

/// `Recipients_DeleteTemplateRecipientTabs`: removes tabs of a signer of the
/// template, as a draft's.
pub async fn remove_template_recipient_tabs(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<serde_json::Value>, ApiError> {
    let call = template_tab_call(&params, req).await?;
    crate::tabs::delete_recipient_tabs_of(&state, &caller, call).await
}

/// `Tabs_GetTemplateDocumentTabs`: the tabs on a document of the template,
/// as `Tabs_GetDocumentTabs` gives a draft's (`page_numbers` too).
pub async fn get_template_document_tabs(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    query: Result<Query<crate::tabs::DocumentTabsQuery>, QueryRejection>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let subject = template_subject(&params)?;
    let raw = path_param(&params, crate::tabs::DOCUMENT_ID_PARAM)?;
    crate::tabs::get_document_tabs_of(&state, &caller, subject, raw, query).await
}

// --------------------------------------------------------- custom fields

/// `CustomFields_GetTemplateCustomFields`: the template's custom fields, as
/// `CustomFields_GetCustomFields` gives an envelope's.
pub async fn get_template_custom_fields(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
) -> Result<Json<CustomFieldsResponse>, ApiError> {
    let subject = template_subject(&params)?;
    crate::custom_fields::get_custom_fields_of(&state, &caller, subject).await
}

/// `CustomFields_PostTemplateCustomFields`: adds custom fields to the
/// template, with the rules of a draft's (spec §4).
pub async fn add_template_custom_fields(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<(StatusCode, Json<CustomFieldsResponse<CustomFieldItem>>), ApiError> {
    let subject = template_subject(&params)?;
    let client_ip = client_ip(&req);
    let TemplateCustomFieldsInput(input) = read_fields(&optional_json_body(req).await?)?;
    crate::custom_fields::add_custom_fields_to(&state, &caller, subject, client_ip, input).await
}

/// `CustomFields_PutTemplateCustomFields`: changes custom fields the
/// template has, as a draft's.
pub async fn update_template_custom_fields(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<CustomFieldsResponse<CustomFieldItem>>, ApiError> {
    let subject = template_subject(&params)?;
    let client_ip = client_ip(&req);
    let TemplateCustomFieldsInput(input) = read_fields(&optional_json_body(req).await?)?;
    crate::custom_fields::update_custom_fields_of(&state, &caller, subject, client_ip, input).await
}

/// `CustomFields_DeleteTemplateCustomFields`: deletes the custom fields the
/// body lists, by ID alone, as a draft's.
pub async fn remove_template_custom_fields(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<CustomFieldsResponse<CustomFieldItem>>, ApiError> {
    let subject = template_subject(&params)?;
    let client_ip = client_ip(&req);
    let TemplateCustomFieldsInput::<CustomFieldRef>(input) =
        read_fields(&optional_json_body(req).await?)?;
    crate::custom_fields::delete_custom_fields_of(&state, &caller, subject, client_ip, input).await
}

// -------------------------------------------------------------- documents

/// The contract's `templateDocumentsResult`: the template's documents, or
/// with [`crate::documents::DocumentItem`] one entry per document of the
/// request.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateDocumentsResult<D> {
    pub template_id: String,
    pub template_documents: Vec<D>,
}

/// `Documents_GetTemplateDocuments`: the metadata of the template's
/// documents, as `Documents_GetDocuments` gives a draft's, without pages: a
/// template isn't prepared (D-0218).
pub async fn get_template_documents(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
) -> Result<Json<TemplateDocumentsResult<EnvelopeDocumentResponse>>, ApiError> {
    let subject = template_subject(&params)?;
    let template_documents = crate::documents::get_documents_of(&state, &caller, subject).await?;
    Ok(Json(TemplateDocumentsResult {
        template_id: subject.0.to_string(),
        template_documents,
    }))
}

/// `Documents_PutTemplateDocuments`: adds or replaces documents of the
/// template, as `Documents_PutDocuments` does on a draft.
pub async fn put_template_documents(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<TemplateDocumentsResult<crate::documents::DocumentItem>>, ApiError> {
    let subject = template_subject(&params)?;
    let client_ip = client_ip(&req);
    let raw = optional_json_body(req).await?;
    let outcomes =
        crate::documents::put_documents_of(&state, &caller, subject, client_ip, raw, None).await?;
    let mut template_documents = Vec::with_capacity(outcomes.len());
    for (shown, outcome) in outcomes {
        template_documents.push(match outcome {
            Ok(document) => crate::model::Item::Applied(document),
            Err(e) => crate::model::Item::Failed(crate::model::FailedDocument {
                document_id: shown,
                error_details: crate::error::ErrorDetails::of_item(&e)?,
            }),
        });
    }
    Ok(Json(TemplateDocumentsResult {
        template_id: subject.0.to_string(),
        template_documents,
    }))
}

/// `Documents_DeleteTemplateDocuments`: deletes the documents the body
/// lists, by ID alone, as on a draft.
pub async fn delete_template_documents(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<TemplateDocumentsResult<crate::documents::DocumentItem>>, ApiError> {
    let subject = template_subject(&params)?;
    let client_ip = client_ip(&req);
    let raw = optional_json_body(req).await?;
    let template_documents =
        crate::documents::delete_documents_of(&state, &caller, subject, client_ip, &raw).await?;
    Ok(Json(TemplateDocumentsResult {
        template_id: subject.0.to_string(),
        template_documents,
    }))
}

/// `Documents_GetTemplateDocument`: one document of the template as it was
/// stored. `combined`, `archive` and `certificate` are refused by name: they
/// need a prepared envelope (D-0218).
pub async fn get_template_document(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    query: Result<Query<crate::model::DocumentQuery>, QueryRejection>,
    req: Request,
) -> Result<axum::response::Response, ApiError> {
    let subject = template_subject(&params)?;
    crate::download::get_document_of(&state, &caller, subject, &params, query, req).await
}

/// `Documents_PutTemplateDocument`: adds or replaces the document of the
/// path. The contract's body is an `envelopeDefinition`, whose `documents`
/// must then list that one document, with its `documentBase64`; a body of
/// the content itself (`application/pdf` or `application/octet-stream`) is
/// read as `Documents_PutDocument` reads it. Every error is the call's.
pub async fn put_template_document(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<EnvelopeDocumentResponse>, ApiError> {
    let subject = template_subject(&params)?;
    let raw_id = path_param(&params, crate::tabs::DOCUMENT_ID_PARAM)?;
    if crate::documents::is_binary(&req) {
        return crate::documents::put_document_of(&state, &caller, subject, raw_id, req)
            .await
            .map(Json);
    }
    let document_id = signxline_core::envelope::caller_id(raw_id)
        .map_err(|_| ApiError::InvalidRequestParameter)?;
    let client_ip = client_ip(&req);
    let raw = optional_json_body(req).await?;
    let only = Some(document_id);
    crate::documents::put_documents_of(&state, &caller, subject, client_ip, raw, only)
        .await?
        .pop()
        .map(|(_, outcome)| outcome)
        .unwrap_or_else(|| Err(ApiError::internal("documents", &"no outcome")))
        .map(Json)
}

// ----------------------------------------------------------------- pages

/// `Pages_GetTemplatePageImages`: a window of a template document's pages
/// with their images, as `Pages_GetPageImages` gives a draft's. A template
/// is never prepared, so its pages are opened when first asked and their
/// list is kept, as a draft's before its preparation (D-0218).
pub async fn get_template_page_images(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    query: Result<Query<crate::pages::PagesQuery>, QueryRejection>,
) -> Result<axum::response::Response, ApiError> {
    let subject = template_subject(&params)?;
    Ok(crate::pages::get_page_images_in(&state, &caller, subject, &params, query).await)
}

/// `Pages_GetTemplatePageImage`: one page of a template document as a PNG,
/// as `Pages_GetPageImage` gives a draft's.
pub async fn get_template_page_image(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    query: Result<Query<crate::pages::PageImageQuery>, QueryRejection>,
) -> Result<axum::response::Response, ApiError> {
    let subject = template_subject(&params)?;
    Ok(crate::pages::get_page_image_in(&state, &caller, subject, &params, query).await)
}
