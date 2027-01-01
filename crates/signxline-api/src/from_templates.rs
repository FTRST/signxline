//! `POST /envelopes` with `templateId` or `compositeTemplates` (Plan 2.1
//! spec §2.2, §5, §6): the stored templates the request names are read as
//! `envelopeDefinition`s, [`signxline_core::from_template::resolve`] makes
//! one plain definition of them and the request, and the ordinary create
//! runs on it. The content of a template's documents is read from its blobs
//! and handed to the intake as `documentBase64`, as if it had been sent.
//!
//! A template's access codes are stored hashed and can't be sent again: a
//! recipient's code is handed to `resolve` as a token made for this request
//! only, and the create stores the template's hash for it (see
//! [`Used::codes`]). A request can't guess a token, so it can't name a hash.

use std::collections::BTreeMap;

use base64::Engine as _;
use serde_json::{Map, Value};
use signxline_core::envelope::Folder;
use signxline_core::envelope::caller_id;
use signxline_core::from_template::{self, DocumentFrom, FromTemplateError, RECIPIENT_LISTS};
use signxline_core::{EnvelopeId, Secret};
use signxline_store::EnvelopeKind;

use crate::envelopes::store_error;
use crate::error::ApiError;
use crate::guard::Caller;
use crate::intake::{PartName, PartNames};
use crate::model::Includes;
use crate::state::ApiState;

/// The fields of a template's recipient that go into its definition; the
/// others of the answer (`recipientIdGuid`, `status`, times) are the
/// template's own.
const RECIPIENT_FIELDS: [&str; 22] = [
    "deliveryMethod",
    "phoneNumber",
    "additionalNotifications",
    "identityVerification",
    "requireIdLookup",
    "idCheckConfigurationName",
    "smsAuthentication",
    "phoneAuthentication",
    "signingGroupId",
    "recipientId",
    "roleName",
    "name",
    "email",
    "hostName",
    "hostEmail",
    "signerName",
    "signerEmail",
    "inPersonSigningType",
    "routingOrder",
    "clientUserId",
    "note",
    "emailNotification",
];

/// The fields of a template's tab that are the template's own: the
/// envelope's tabs get IDs of their own, and `resolve` numbers recipients
/// again.
const TAB_FIELDS_LEFT: [&str; 5] = [
    "tabId",
    "recipientId",
    "recipientIdGuid",
    "status",
    "tabType",
];

/// What the create keeps of the templates used.
#[derive(Default)]
pub(crate) struct Used {
    pub(crate) brands: Vec<crate::brands::TemplateBrand>,
    /// Those that a stored template has. The others stand in the request.
    pub(crate) stored_brands: Vec<signxline_store::BrandId>,
    /// The stored templates used, each once.
    pub(crate) templates: Vec<EnvelopeId>,
    /// The roles left out because they had neither a name nor an address.
    pub(crate) roles_left_out: Vec<String>,
    /// A template's access code hash by the token that stands for it.
    pub(crate) codes: BTreeMap<String, Secret>,
    /// The documents sent in composite items, as the parts of a multipart
    /// request name them (spec §6).
    pub(crate) parts: PartNames,
    /// The reflow of each copied template document that has one, by its
    /// `documentId` in the envelope (Plan 2.4 spec §7).
    pub(crate) reflows: BTreeMap<u32, signxline_store::DocumentReflow>,
    /// For each document of a composite item, by its `documentId` in the
    /// envelope: the item's recipients (by `recipientId` in the envelope)
    /// with the IDs and roles the item named them by. An HTML source's tags
    /// name only these (PR #124 review 1 and 2.3).
    pub(crate) html_scopes:
        BTreeMap<u32, BTreeMap<u32, signxline_core::from_template::ItemRecipient>>,
}

impl Used {
    /// The stored hash a token stands for, if `code` is one of this
    /// request's tokens.
    pub(crate) fn hash_of(&self, code: &Secret) -> Option<Secret> {
        self.codes.get(code.expose()).cloned()
    }
}

/// The roles of `templateRoles` and the recipients of each inline template
/// get the checks of a create's recipients first (D-0005): a field such as
/// `deliveryMethod` that the create refuses would
/// otherwise be dropped with the role, or with a recipient left out for want
/// of a name and an email. `defaultRecipient` true is refused there too
/// (D-0216).
fn check_role_fields(request: &Value, sms: bool) -> Result<(), ApiError> {
    let any = crate::templates::field_any_case;
    let mut objects = Vec::new();
    if let Some(roles) = any(request, "templateRoles").filter(|r| r.is_array()) {
        objects.push(serde_json::json!({ "signers": roles }));
    }
    for item in any(request, "compositeTemplates")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for inline in any(item, "inlineTemplates")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(recipients) = any(inline, "recipients").filter(|r| r.is_object()) {
                objects.push(recipients.clone());
            }
        }
    }
    for recipients in &objects {
        let bytes = serde_json::to_vec(&serde_json::json!({"recipients":recipients}))
            .map_err(|e| ApiError::internal("roles", &e))?;
        let body = crate::json::Body::new(
            &bytes,
            crate::contract_names::ContractType::EnvelopeDefinition,
        )?;
        crate::fields::check_fields_of(&body, sms)?;
        if let Some(field) =
            crate::templates::refused_on_recipients(recipients, &["defaultRecipient"])
        {
            return Err(ApiError::NotImplementedInThisRelease { field });
        }
    }
    Ok(())
}

/// The fields of an inline template's `envelope` that the create would read
/// at the top of a request but that the template doesn't take: the brand,
/// `emailSubject` and `emailBlurb` are taken (spec §6), so any of these with
/// a value is refused by name rather than dropped (D-0216, our choice).
const LOST_FROM_INLINE_ENVELOPE: [&str; 10] = [
    "status",
    "documents",
    "recipients",
    "customFields",
    "notification",
    "eventNotification",
    "workflow",
    "enforceSignerVisibility",
    "allowReassign",
    "envelopeIdStamping",
];

/// Each inline template's `envelope` gets the create's checks first (a field
/// the create refuses, such as `anySigner` or `signingLocation` asking for
/// something, is refused here too), then a field of
/// [`LOST_FROM_INLINE_ENVELOPE`] with a value is refused by name.
fn check_inline_envelopes(request: &Value, sms: bool) -> Result<(), ApiError> {
    let any = crate::templates::field_any_case;
    for item in any(request, "compositeTemplates")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for inline in any(item, "inlineTemplates")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(envelope) = any(inline, "envelope").filter(|e| e.is_object()) else {
                continue;
            };
            let bytes =
                serde_json::to_vec(envelope).map_err(|e| ApiError::internal("envelope", &e))?;
            let body = crate::json::Body::new(
                &bytes,
                crate::contract_names::ContractType::EnvelopeDefinition,
            )?;
            crate::fields::check_fields_of(&body, sms)?;
            if let Some(field) = LOST_FROM_INLINE_ENVELOPE
                .iter()
                .copied()
                .find(|f| any(envelope, f).is_some_and(|v| !v.is_null()))
            {
                return Err(ApiError::NotImplementedInThisRelease { field });
            }
        }
    }
    Ok(())
}

// Multipart documents have descriptors here too. Stored documents appear only after resolution.
fn brings_documents(value: &serde_json::Value) -> bool {
    value["documents"]
        .as_array()
        .is_some_and(|docs| !docs.is_empty())
        || value["compositeTemplates"].as_array().is_some_and(|items| {
            items.iter().any(|item| {
                !item["document"].is_null()
                    || item["inlineTemplates"]
                        .as_array()
                        .is_some_and(|inline| inline.iter().any(brings_documents))
            })
        })
}

/// A plain definition and what it was made of, or `None` when the request
/// names no template.
pub(crate) async fn resolve_request(
    state: &ApiState,
    caller: &mut Caller,
    raw: &[u8],
) -> Result<Option<(Vec<u8>, Used)>, ApiError> {
    let body =
        crate::json::Body::new(raw, crate::contract_names::ContractType::EnvelopeDefinition)?;
    // Leave malformed bodies to the ordinary typed read for its error path.
    let Ok(request) = body.value() else {
        return Ok(None);
    };
    caller.check_body(brings_documents(&request))?;
    if !from_template::uses_templates(&request) {
        return Ok(None);
    }
    if request["templateId"].is_null() && request["compositeTemplates"].is_null() {
        return Err(ApiError::InvalidParameterAt {
            path: "templateRoles".into(),
        });
    }
    let ids = from_template::template_ids(&request).map_err(error)?;
    if !ids.is_empty() && caller.permission().is_some() {
        return Err(ApiError::UserLacksPermissions);
    }
    check_role_fields(&request, state.sms.is_some())?;
    check_inline_envelopes(&request, state.sms.is_some())?;
    // A replacement or purge may remove a blob after the snapshot.
    for _ in 0..=2 {
        if let Some(resolved) = resolve_once(state, caller, &request, &ids).await? {
            return Ok(Some(resolved));
        }
    }
    Err(ApiError::TemplateDoesNotExist)
}

async fn resolve_once(
    state: &ApiState,
    caller: &Caller,
    request: &Value,
    ids: &[String],
) -> Result<Option<(Vec<u8>, Used)>, ApiError> {
    let mut used = Used::default();
    let mut templates = BTreeMap::new();
    let mut blobs = BTreeMap::new();
    let mut reflows = BTreeMap::new();
    let account = caller.account.id;
    let kind = EnvelopeKind::Template;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    tx.consistent_list().await.map_err(store_error)?;
    for raw_id in ids {
        let id: EnvelopeId = raw_id.parse().map_err(|_| ApiError::TemplateDoesNotExist)?;
        let row = tx
            .get_envelope(account, id, &caller.viewer, kind)
            .await
            .map_err(store_error)?
            .ok_or(ApiError::TemplateDoesNotExist)?;
        // A template in the recycle bin is not used (spec §5, ours).
        if row.folder == Folder::RecycleBin {
            return Err(ApiError::TemplateDoesNotExist);
        }
        let own = tx
            .template_row(account, &caller.viewer, id, kind)
            .await
            .map_err(store_error)?
            .ok_or(ApiError::TemplateDoesNotExist)?;
        let includes = Includes {
            recipients: false,
            documents: false,
            custom_fields: true,
        };
        let rows = tx
            .recipients(account, &caller.viewer, id, kind)
            .await
            .map_err(store_error)?;
        // The public fields, tabs and private settings all refer to these rows.
        let mut answer =
            crate::templates::template_answer(&mut *tx, caller, &row, own, includes, false).await?;
        let mut people = crate::recipients::response(&rows, row.current_routing_order)?;
        let (tabs, sources) = crate::tabs::read_all(&mut *tx, caller, id, kind).await?;
        crate::tabs::embed(&mut people, &rows, &tabs, &sources)?;
        answer.recipients = Some(people);
        let answer = serde_json::to_value(answer)
            .map_err(|e| ApiError::internal("template definition", &e))?;
        let documents = tx
            .documents(account, &caller.viewer, id, kind)
            .await
            .map_err(store_error)?;
        let mut definition = Map::new();
        for field in ["emailSubject", "emailBlurb", "brandId", "brandLock"] {
            if let Some(v) = answer.get(field).filter(|v| v.as_str() != Some("")) {
                definition.insert(field.to_owned(), v.clone());
            }
        }
        let preps = tx
            .document_preps(account, &caller.viewer, id, kind)
            .await
            .map_err(store_error)?;
        let mut docs = Vec::new();
        for doc in &documents {
            let mut d = Map::new();
            d.insert("documentId".into(), doc.document_id.to_string().into());
            d.insert("name".into(), doc.name.clone().into());
            d.insert("fileExtension".into(), doc.file_extension.clone().into());
            d.insert("order".into(), doc.order.to_string().into());
            if let Some(prep) = preps.iter().find(|p| p.document_id == doc.document_id) {
                d.insert(
                    "transformPdfFields".into(),
                    prep.transform_pdf_fields.into(),
                );
                if let Some(id) = prep.assign_tabs_to_recipient_id {
                    d.insert("assignTabsToRecipientId".into(), id.to_string().into());
                }
            }
            docs.push(Value::Object(d));
            blobs.insert((raw_id.clone(), doc.document_id.to_string()), doc.blob_id);
            if doc.reflow.is_some() {
                let stored = tx
                    .document_reflow(account, &caller.viewer, id, doc.document_id, kind)
                    .await
                    .map_err(store_error)?
                    .ok_or_else(|| ApiError::internal("template document", &"no reflow"))?;
                reflows.insert((raw_id.clone(), doc.document_id.to_string()), stored);
            }
        }
        if !docs.is_empty() {
            definition.insert("documents".into(), Value::Array(docs));
        }
        let mut recipients = Map::new();
        for list in RECIPIENT_LISTS {
            let mut items = Vec::new();
            for r in answer["recipients"][list].as_array().into_iter().flatten() {
                let mut out = Map::new();
                for field in RECIPIENT_FIELDS {
                    if let Some(v) = r.get(field).filter(|v| !v.is_null()) {
                        out.insert(field.to_owned(), v.clone());
                    }
                }
                if let Some(tabs) = r.get("tabs").filter(|v| v.is_object()) {
                    out.insert("tabs".into(), definition_tabs(tabs));
                }
                let stored = rows.iter().find(|row| {
                    Some(row.recipient_id.to_string().as_str()) == r["recipientId"].as_str()
                });
                if let Some(stored) = stored {
                    if let Some(required) = stored.template_required {
                        out.insert("templateRequired".into(), required.to_string().into());
                    }
                    if let Some(hash) = &stored.access_code_hash {
                        let token = format!("template-code-{}", uuid::Uuid::new_v4().simple());
                        out.insert("accessCode".into(), token.clone().into());
                        used.codes.insert(token, hash.clone());
                    }
                }
                items.push(Value::Object(out));
            }
            recipients.insert(list.to_owned(), Value::Array(items));
        }
        definition.insert("recipients".into(), Value::Object(recipients));
        if let Some(fields) = answer.get("customFields").filter(|v| v.is_object()) {
            let mut fields = fields.clone();
            for list in ["textCustomFields", "listCustomFields"] {
                for field in fields
                    .get_mut(list)
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    if let Some(field) = field.as_object_mut() {
                        field.remove("fieldId");
                    }
                }
            }
            definition.insert("customFields".into(), fields);
        }
        templates.insert(raw_id.clone(), Value::Object(definition));
        used.templates.push(id);
    }
    tx.rollback().await.map_err(store_error)?;

    let resolved =
        from_template::resolve(request, &templates).map_err(|e| role_error(e, &templates))?;
    for raw in templates.values().filter_map(|t| t["brandId"].as_str()) {
        used.stored_brands.push(crate::brands::brand_id(raw)?);
    }
    for (raw, locked) in resolved.brands {
        let id = crate::brands::brand_id(&raw)?;
        used.brands.push((Some(id), locked));
    }
    for path in &resolved.ignored {
        tracing::debug!(path = %path, "tab item left out: neither a label nor a place");
    }
    let mut definition = resolved.definition;
    // `templateRequired` is a template's only.
    if let Some(recipients) = definition
        .get_mut("recipients")
        .and_then(Value::as_object_mut)
    {
        for list in recipients.values_mut() {
            for r in list.as_array_mut().into_iter().flatten() {
                if let Some(r) = r.as_object_mut() {
                    r.remove("templateRequired");
                }
            }
        }
    }
    // The templates' documents count against the limits before any is read:
    // a short request can name one large template a thousand times.
    let Some(metas) = template_blobs(state, caller, &resolved.documents, &blobs).await? else {
        return Ok(None);
    };
    // The content of the templates' documents, as if it had been sent.
    for source in &resolved.documents {
        let (Some(scope), Ok(document_id)) = (&source.recipients, caller_id(&source.document_id))
        else {
            continue;
        };
        let scope = scope
            .iter()
            .filter_map(|(new, named)| Some((caller_id(new).ok()?, named.clone())))
            .collect();
        used.html_scopes.insert(document_id, scope);
    }
    for (source, meta) in resolved.documents.iter().zip(metas) {
        match &source.from {
            DocumentFrom::Template { .. } => {}
            DocumentFrom::Request {
                composite_template_id,
                document_id: sent,
                ..
            } => {
                // A document of the request whose ID can't be a part's is
                // refused by the create's own check of its new ID's content.
                if let (Ok(sent), Ok(document_id)) =
                    (caller_id(sent), caller_id(&source.document_id))
                {
                    used.parts.0.push(PartName {
                        composite_template_id: composite_template_id.clone(),
                        sent,
                        document_id,
                    });
                }
                continue;
            }
        }
        let meta = meta.ok_or_else(|| ApiError::internal("template document", &"no blob"))?;
        let bytes = match state.blobs.get(&caller.account, &meta).await {
            Ok(bytes) => bytes,
            Err(signxline_store::BlobError::NotFound) => return Ok(None),
            Err(e) => return Err(ApiError::internal("template blob", &e)),
        };
        let doc = definition["documents"]
            .as_array_mut()
            .and_then(|docs| {
                docs.iter_mut()
                    .find(|d| d["documentId"].as_str() == Some(source.document_id.as_str()))
            })
            .ok_or_else(|| ApiError::internal("template document", &"not in the definition"))?;
        doc["documentBase64"] =
            Value::from(base64::engine::general_purpose::STANDARD.encode(&bytes));
    }
    for source in &resolved.documents {
        let DocumentFrom::Template {
            template_id,
            document_id,
        } = &source.from
        else {
            continue;
        };
        let Some(stored) = reflows.get(&(template_id.clone(), document_id.clone())) else {
            continue;
        };
        let new_id: u32 = source
            .document_id
            .parse()
            .map_err(|_| ApiError::internal("template document", &"not a document ID"))?;
        used.reflows.insert(
            new_id,
            copied_reflow(stored, &source.document_id, &definition)?,
        );
    }
    used.roles_left_out = resolved.roles_left_out;
    let raw = serde_json::to_vec(&definition)
        .map_err(|e| ApiError::internal("template definition", &e))?;
    Ok(Some((raw, used)))
}

/// The reflow of a template document as its copy `document_id` in
/// `definition` keeps it (Plan 2.4 spec §7, §12.1 item 3). The copy's
/// recipients have new IDs, and equal recipients of composite items are
/// one, so each spot takes the `recipientId` of the recipient that holds
/// the copied tab in its place: the same tab on the same document, page and
/// point. A spot whose tab was not copied (its role was left out) is dropped,
/// and the signing view shows it as plain text. The copy is a `template`
/// reflow: it has the PDF, not the HTML as sent, so its definition is the
/// HTML written from the resolved document.
fn copied_reflow(
    stored: &signxline_store::StoredReflow,
    document_id: &str,
    definition: &Value,
) -> Result<signxline_store::DocumentReflow, ApiError> {
    let mut read: Value = serde_json::from_slice(&stored.document)
        .map_err(|e| ApiError::internal("reflow document", &e))?;
    let spots = read
        .get_mut("spots")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| ApiError::internal("reflow document", &"no spots"))?;
    spots.retain_mut(|spot| match holder(definition, document_id, spot) {
        Some(id) => {
            spot["recipientId"] = Value::String(id);
            true
        }
        None => false,
    });
    let document =
        serde_json::to_vec(&read).map_err(|e| ApiError::internal("reflow document", &e))?;
    Ok(signxline_store::DocumentReflow {
        settings: signxline_store::ReflowSettings {
            kind: signxline_store::ReflowKind::Template,
            ..stored.settings.clone()
        },
        document: Some(document),
    })
}

/// The `recipientId` of the one recipient of `definition` with a tab at
/// `spot` on document `document_id`.
fn holder(definition: &Value, document_id: &str, spot: &Value) -> Option<String> {
    fn number(v: &Value) -> Option<i64> {
        v.as_i64().or_else(|| v.as_str()?.trim().parse().ok())
    }
    let at = |tab: &Value| {
        tab["documentId"].as_str() == Some(document_id)
            && tab["tabLabel"].as_str().is_some()
            && tab["tabLabel"] == spot["tabLabel"]
            && number(&tab["pageNumber"]).is_some()
            && number(&tab["pageNumber"]) == number(&spot["page"])
            && number(&tab["xPosition"]) == number(&spot["x"])
            && number(&tab["yPosition"]) == number(&spot["y"])
    };
    let mut found = None;
    for list in RECIPIENT_LISTS {
        for r in definition["recipients"][list]
            .as_array()
            .into_iter()
            .flatten()
        {
            let holds = r["tabs"]
                .as_object()
                .into_iter()
                .flat_map(|lists| lists.values())
                .filter_map(Value::as_array)
                .flatten()
                .any(at);
            if holds {
                let id = r["recipientId"].as_str()?.to_owned();
                if found.as_ref().is_some_and(|f| f != &id) {
                    return None;
                }
                found = Some(id);
            }
        }
    }
    found
}

/// A template's tabs as a definition's: without what is the template's own.
fn definition_tabs(tabs: &Value) -> Value {
    let mut tabs = tabs.clone();
    if let Some(lists) = tabs.as_object_mut() {
        for list in lists.values_mut() {
            for tab in list.as_array_mut().into_iter().flatten() {
                if let Some(tab) = tab.as_object_mut() {
                    for field in TAB_FIELDS_LEFT {
                        tab.remove(field);
                    }
                    for radio in tab
                        .get_mut("radios")
                        .and_then(Value::as_array_mut)
                        .into_iter()
                        .flatten()
                    {
                        if let Some(radio) = radio.as_object_mut() {
                            for field in TAB_FIELDS_LEFT {
                                radio.remove(field);
                            }
                        }
                    }
                }
            }
        }
    }
    tabs
}

/// The stored blob of each template document among `sources`, in their
/// order (`None` for a document of the request), once their sizes have kept
/// to `api.document_max_bytes` each and `api.envelope_max_bytes` together:
/// over either is `413` `REQUEST_TOO_LARGE`, as the intake answers, but
/// before any is read into memory. The intake counts them again with the
/// request's own documents.
async fn template_blobs(
    state: &ApiState,
    caller: &Caller,
    sources: &[from_template::DocumentSource],
    blobs: &BTreeMap<(String, String), signxline_core::BlobId>,
) -> Result<Option<Vec<Option<signxline_store::BlobMeta>>>, ApiError> {
    let mut metas = Vec::with_capacity(sources.len());
    let mut total: u64 = 0;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    for source in sources {
        let DocumentFrom::Template {
            template_id,
            document_id,
        } = &source.from
        else {
            metas.push(None);
            continue;
        };
        let blob = blobs
            .get(&(template_id.clone(), document_id.clone()))
            .copied()
            .ok_or_else(|| ApiError::internal("template document", &"no blob"))?;
        let Some(meta) = tx
            .get_blob_meta(caller.account.id, blob)
            .await
            .map_err(store_error)?
        else {
            return Ok(None);
        };
        total = total.saturating_add(meta.size);
        if meta.size > state.config.document_max_bytes || total > state.config.envelope_max_bytes {
            return Err(ApiError::RequestTooLarge);
        }
        metas.push(Some(meta));
    }
    tx.rollback().await.map_err(store_error)?;
    Ok(Some(metas))
}

/// The answer to a request the core refused before it read a template.
fn error(e: FromTemplateError) -> ApiError {
    role_error(e, &BTreeMap::new())
}

/// The answer to a request the core refused. A role's error names the
/// `recipientId` of the first template recipient with that role, never the
/// role's name, as the other recipient errors do (D-0006).
fn role_error(e: FromTemplateError, templates: &BTreeMap<String, Value>) -> ApiError {
    let recipient_of = |role: &str| {
        templates
            .values()
            .flat_map(|t| {
                RECIPIENT_LISTS
                    .iter()
                    .map(move |list| &t["recipients"][*list])
            })
            .flat_map(|list| list.as_array().into_iter().flatten())
            .find(|r| r["roleName"].as_str() == Some(role))
            .and_then(|r| r["recipientId"].as_str())
            .unwrap_or_default()
            .to_owned()
    };
    match e {
        FromTemplateError::InvalidRequestParameter { path } => {
            ApiError::InvalidParameterAt { path }
        }
        FromTemplateError::InvalidUserName { role } => ApiError::InvalidUserNameForRecipient {
            recipient_id: recipient_of(&role),
        },
        FromTemplateError::InvalidEmail { role } => ApiError::InvalidEmailAddressForRecipient {
            recipient_id: recipient_of(&role),
        },
        FromTemplateError::TemplateDoesNotExist { .. } => ApiError::TemplateDoesNotExist,
    }
}
