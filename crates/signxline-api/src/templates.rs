//! The template operations (Plan 2.1, spec §3, §4). A template is a row of
//! `envelope` with kind `template`; its documents, recipients, tabs and custom
//! fields are the draft's, read and written with the kind `template`.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::{QueryRejection, RawPathParamsRejection};
use axum::extract::{Query, RawPathParams, Request, State};
use axum::http::StatusCode;
use serde::Serialize;
use serde::de::DeserializeOwned;
use signxline_core::EnvelopeId;
use signxline_store::EnvelopeKind;

use crate::contract_names::ContractType;
use crate::custom_fields::{CustomFieldInput, CustomFieldsInput, CustomFieldsResponse};
use crate::envelopes::{
    TemplateMeta, client_ip, create_from, embedded_response, parse_definition, path_param,
    read_definition, store_error,
};
use crate::error::ApiError;
use crate::guard::Caller;
use crate::json::Body;
use crate::model::{
    EnvelopeDocumentResponse, IncludeQuery, Includes, date_time, includes_tabs, opt_date_time,
    opt_str_or_bool,
};
use crate::names::RequestBody;
use crate::recipients::{RecipientsInput, RecipientsResponse};
use crate::state::ApiState;
use crate::tabs::TabsBody;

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
#[expect(
    dead_code,
    reason = "read by the template handlers that follow in Plan 2.1 Task 4"
)]
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct TemplateRecipientsInput(pub(crate) RecipientsInput);

impl RequestBody for TemplateRecipientsInput {
    const CONTRACT: ContractType = ContractType::TemplateRecipients;
}

/// The body of the template recipient tab operations: `templateTabs`, read as
/// the envelope recipient tabs are.
#[expect(
    dead_code,
    reason = "read by the template handlers that follow in Plan 2.1 Task 4"
)]
#[derive(serde::Deserialize)]
pub(crate) struct TemplateTabsInput(pub(crate) TabsBody);

impl RequestBody for TemplateTabsInput {
    const CONTRACT: ContractType = ContractType::TemplateTabs;
}

/// The body of the template custom field operations: `templateCustomFields`,
/// read as the envelope custom fields are.
#[expect(
    dead_code,
    reason = "read by the template handlers that follow in Plan 2.1 Task 4"
)]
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
fn template_uri(id: EnvelopeId) -> String {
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
    caller: Caller,
    req: Request,
) -> Result<(StatusCode, Json<TemplateSummary>), ApiError> {
    let client_ip = client_ip(&req);
    let (raw, parts) = read_definition(req).await?;
    let own: EnvelopeTemplateInput = Body::new(&raw, ContractType::EnvelopeTemplate)?.parse()?;
    if own.shared == Some(true) {
        return Err(ApiError::NotImplementedInThisRelease { field: "shared" });
    }
    let definition = parse_definition(&state, &caller, &raw)?;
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
    let summary = create_from(&state, &caller, client_ip, definition, parts, Some(meta)).await?;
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
    pub recipients: Option<RecipientsResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub documents: Option<Vec<TemplateDocumentResponse>>,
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
    let mut answer = embedded_response(&mut *tx, &caller, &row, includes).await?;
    if with_tabs && let Some(recipients) = answer.recipients.as_mut() {
        let rows = tx
            .recipients(account, &caller.viewer, template_id, kind)
            .await
            .map_err(store_error)?;
        let (tabs, sources) = crate::tabs::read_all(&mut *tx, &caller, template_id, kind).await?;
        crate::tabs::embed(recipients, &rows, &tabs, &sources)?;
    }
    tx.rollback().await.map_err(store_error)?;
    Ok(Json(TemplateResponse {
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
    }))
}
