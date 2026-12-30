//! The envelope `htmlDefinitions` operations (Plan 2.4 spec §5, D-0243).
//!
//! - `ResponsiveHtml_GetEnvelopeHtmlDefinitions` and
//!   `…GetEnvelopeDocumentHtmlDefinitions` answer each document's original
//!   definition: for an HTML source the HTML as sent, for a template's
//!   document the HTML written from its resolved document, with the stored
//!   settings. A document without a reflowed view, or a `documentId` that
//!   names none of the envelope's documents, is `{}` as the public
//!   description says.
//! - `ResponsiveHtml_PostResponsiveHtmlPreview` and
//!   `…PostDocumentResponsiveHtmlPreview` answer `201` with one preview per
//!   document, `""` for a document without a reflowed view. A preview is
//!   written by `signxline-templates` from the stored resolved document: no
//!   source is read again, and the server parses no sender HTML here. The
//!   body's settings change this answer only; `removeEmptyTags` other than
//!   the stored is `NOT_IMPLEMENTED_IN_THIS_RELEASE`, as it would need the
//!   source read again.
//!
//! The caller needs `getEnvelope`'s access; every state of the envelope is
//! answered.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::RawPathParamsRejection;
use axum::extract::{RawPathParams, Request, State};
use axum::http::StatusCode;
use serde::Serialize;

use signxline_core::envelope::caller_id;
use signxline_store::{DocumentRow, ReflowKind, ReflowSettings};
use signxline_templates::{Filled, PreviewSettings};

use crate::envelopes::{client_ip, optional_json_body, path_envelope_id, path_param, store_error};
use crate::error::ApiError;
use crate::guard::Caller;
use crate::html_definition::{HtmlDefinitionInput, PreviewOverrides, check_preview};
use crate::html_intake::stored_filled;
use crate::json::Body;
use crate::names::RequestBody;
use crate::state::ApiState;
use crate::write::{Fresh, Target};

type PathParams = Result<RawPathParams, RawPathParamsRejection>;

/// `documentHtmlDefinitionOriginals`. `htmlDefinitions` is left out for a
/// document without a reflowed view (`{}`).
#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Originals {
    #[serde(skip_serializing_if = "Option::is_none")]
    html_definitions: Option<Vec<Original>>,
}

/// `documentHtmlDefinitionOriginal`. `documentIdGuid` is left out: documents
/// have no GUID.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Original {
    document_id: String,
    html_definition: Definition,
}

/// `documentHtmlDefinition` as answered: the stored settings, as strings
/// like the contract's.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Definition {
    source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_screen_width: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    show_mobile_optimized_toggle: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    header_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remove_empty_tags: Option<String>,
}

impl std::fmt::Debug for Definition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Definition")
            .field("source_len", &self.source.len())
            .finish_non_exhaustive()
    }
}

/// `documentHtmlDefinitions`: one preview per document.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Previews {
    html_definitions: Vec<String>,
}

/// The documents an operation is about: all of them, or the one the path
/// names when it names one of the envelope's.
fn chosen(fresh: &Fresh, one: Option<Option<u32>>) -> Vec<&DocumentRow> {
    fresh
        .documents
        .iter()
        .filter(|d| match one {
            None => true,
            Some(id) => id == Some(d.document_id),
        })
        .collect()
}

/// The path's `documentId` as a document ID; `None` when it can be none.
fn path_document(params: &PathParams) -> Result<Option<u32>, ApiError> {
    Ok(caller_id(path_param(params, "documentId")?.trim()).ok())
}

/// The definition of a document with a reflowed view, its settings beside
/// the source.
fn definition(settings: &ReflowSettings, source: String) -> Definition {
    Definition {
        source,
        max_screen_width: settings.max_screen_width.map(|w| w.to_string()),
        show_mobile_optimized_toggle: settings.toggle.map(|t| t.to_string()),
        header_label: settings.header_label.clone(),
        remove_empty_tags: settings.remove_empty_tags.clone(),
    }
}

/// What one read transaction gathers for a document with a reflowed view.
enum Gathered {
    /// The HTML as sent: its blob, read after the transaction.
    Sent(signxline_store::BlobMeta),
    /// The resolved document.
    Resolved(Filled),
}

/// The definitions of the chosen documents. A source blob is read after
/// the transaction, so a `PUT …/documents` that commits meanwhile can delete
/// it: the read is made again once, as a download does.
async fn originals(
    state: &Arc<ApiState>,
    caller: &Caller,
    params: &PathParams,
    one: Option<Option<u32>>,
) -> Result<Originals, ApiError> {
    match read_originals(state, caller, params, one, false).await? {
        Some(read) => Ok(read),
        None => read_originals(state, caller, params, one, true)
            .await?
            .ok_or(ApiError::Internal),
    }
}

/// One read of [`originals`]; `None` when a source blob had gone and this
/// was not the `last` try.
async fn read_originals(
    state: &Arc<ApiState>,
    caller: &Caller,
    params: &PathParams,
    one: Option<Option<u32>>,
    last: bool,
) -> Result<Option<Originals>, ApiError> {
    let envelope_id = path_envelope_id(params)?;
    let writer = caller.writer();
    let target = Target::new(state, &writer, envelope_id, None);
    let (account, viewer) = (caller.account.id, &caller.viewer);
    let mut tx = state.store.begin().await.map_err(store_error)?;
    // The rows and each document's stored reflow are read by several
    // queries: one snapshot keeps a document change between them from
    // pairing one version's settings with another's document.
    tx.consistent_list().await.map_err(store_error)?;
    let fresh = Fresh::read(&mut *tx, &target).await?;
    let mut gathered = Vec::new();
    for d in chosen(&fresh, one) {
        let Some(reflow) = &d.reflow else { continue };
        let what = match (reflow.settings.kind, &d.source) {
            (ReflowKind::Html, Some(source)) => Gathered::Sent(
                tx.get_blob_meta(account, source.blob_id)
                    .await
                    .map_err(store_error)?
                    .ok_or_else(|| ApiError::internal("html definition", &"no source blob"))?,
            ),
            (ReflowKind::Html, None) => {
                return Err(ApiError::internal("html definition", &"no source"));
            }
            (ReflowKind::Template, _) => {
                let stored = tx
                    .document_reflow(
                        account,
                        viewer,
                        envelope_id,
                        d.document_id,
                        signxline_store::EnvelopeKind::Envelope,
                    )
                    .await
                    .map_err(store_error)?
                    .ok_or_else(|| ApiError::internal("html definition", &"no reflow"))?;
                Gathered::Resolved(stored_filled(&stored.document)?)
            }
        };
        gathered.push((d.document_id, reflow.settings.clone(), what));
    }
    tx.rollback().await.map_err(store_error)?;
    if gathered.is_empty() && one.is_some() {
        return Ok(Some(Originals::default()));
    }
    let mut out = Vec::with_capacity(gathered.len());
    for (document_id, settings, what) in gathered {
        let source = match what {
            Gathered::Sent(meta) => {
                let bytes = match state.blobs.get(target.account(), &meta).await {
                    Ok(bytes) => bytes,
                    Err(_) if !last => return Ok(None),
                    Err(e) => return Err(ApiError::internal("html definition", &e)),
                };
                String::from_utf8(bytes).map_err(|e| ApiError::internal("html definition", &e))?
            }
            Gathered::Resolved(filled) => signxline_templates::html(&filled)
                .map_err(|e| ApiError::internal("html definition", &e))?,
        };
        out.push(Original {
            document_id: document_id.to_string(),
            html_definition: definition(&settings, source),
        });
    }
    Ok(Some(Originals {
        html_definitions: Some(out),
    }))
}

/// `ResponsiveHtml_GetEnvelopeHtmlDefinitions`.
pub async fn get_envelope_definitions(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Result<Json<Originals>, ApiError> {
    Ok(Json(originals(&state, &caller, &params, None).await?))
}

/// `ResponsiveHtml_GetEnvelopeDocumentHtmlDefinitions`.
pub async fn get_document_definitions(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Result<Json<Originals>, ApiError> {
    let one = path_document(&params)?;
    Ok(Json(originals(&state, &caller, &params, Some(one)).await?))
}

/// The body of a preview, checked.
async fn preview_body(
    req: Request,
    document_id: Option<u32>,
) -> Result<PreviewOverrides, ApiError> {
    let raw = optional_json_body(req).await?;
    let input: HtmlDefinitionInput = if raw.iter().all(u8::is_ascii_whitespace) {
        HtmlDefinitionInput::default()
    } else {
        Body::new(&raw, HtmlDefinitionInput::CONTRACT)?.parse()?
    };
    check_preview(input, document_id)
}

/// The preview of one document with its stored settings and the body's.
fn preview_of(
    filled: &Filled,
    stored: &ReflowSettings,
    body: &PreviewOverrides,
) -> Result<String, ApiError> {
    if let Some(tags) = &body.remove_empty_tags
        && stored.remove_empty_tags.as_deref() != Some(tags.join(",").as_str())
    {
        return Err(ApiError::NotImplementedInThisRelease {
            field: "removeEmptyTags",
        });
    }
    let settings = PreviewSettings {
        max_screen_width: body.max_screen_width.or(stored.max_screen_width),
        toggle: body.toggle.or(stored.toggle).unwrap_or(true),
        header_label: body
            .header_label
            .as_deref()
            .or(stored.header_label.as_deref()),
    };
    signxline_templates::preview(filled, &settings).map_err(|e| ApiError::internal("preview", &e))
}

async fn previews(
    state: &Arc<ApiState>,
    caller: &Caller,
    params: &PathParams,
    req: Request,
    one: Option<Option<u32>>,
) -> Result<(StatusCode, Json<Previews>), ApiError> {
    let envelope_id = path_envelope_id(params)?;
    let client = client_ip(&req);
    let body = preview_body(req, one.flatten()).await?;
    let writer = caller.writer();
    let target = Target::new(state, &writer, envelope_id, client);
    let (account, viewer) = (caller.account.id, &caller.viewer);
    let mut tx = state.store.begin().await.map_err(store_error)?;
    // The rows and each document's stored reflow are read by several
    // queries: one snapshot keeps a document change between them from
    // pairing one version's settings with another's document.
    tx.consistent_list().await.map_err(store_error)?;
    let fresh = Fresh::read(&mut *tx, &target).await?;
    let docs = chosen(&fresh, one);
    if let Some(named) = one
        && docs.is_empty()
    {
        return Err(match named {
            Some(document_id) => ApiError::DocumentDoesNotExist { document_id },
            None => ApiError::InvalidParameterAt {
                path: "documentId".into(),
            },
        });
    }
    // Gathered under the transaction, drawn after it: SQLite's
    // transaction holds the one writer while it is open.
    let mut gathered = Vec::with_capacity(docs.len());
    for d in docs {
        let Some(reflow) = &d.reflow else {
            gathered.push(None);
            continue;
        };
        let stored = tx
            .document_reflow(
                account,
                viewer,
                envelope_id,
                d.document_id,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::internal("preview", &"no reflow"))?;
        gathered.push(Some((reflow.settings.clone(), stored.document)));
    }
    tx.rollback().await.map_err(store_error)?;
    let mut out = Vec::with_capacity(gathered.len());
    for g in gathered {
        out.push(match g {
            None => String::new(),
            Some((settings, document)) => preview_of(&stored_filled(&document)?, &settings, &body)?,
        });
    }
    Ok((
        StatusCode::CREATED,
        Json(Previews {
            html_definitions: out,
        }),
    ))
}

/// `ResponsiveHtml_PostResponsiveHtmlPreview`.
pub async fn post_envelope_preview(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    req: Request,
) -> Result<(StatusCode, Json<Previews>), ApiError> {
    previews(&state, &caller, &params, req, None).await
}

/// `ResponsiveHtml_PostDocumentResponsiveHtmlPreview`.
pub async fn post_document_preview(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    req: Request,
) -> Result<(StatusCode, Json<Previews>), ApiError> {
    let one = path_document(&params)?;
    previews(&state, &caller, &params, req, Some(one)).await
}
