//! The operations on an envelope's documents (spec §8.3, plan Task 9):
//! `…/documents` and `…/documents/{documentId}`.
//!
//! **Read.** The list gives metadata, and on a draft the preparation error
//! the prepare job stored, as `errorDetails` of the document it names (Plan
//! 1.4b Task 10; `GET /envelopes/{envelopeId}?include=documents` answers it
//! the same). Downloads are served by the download module.
//!
//! **Write.** Only on a draft (`DOCUMENT_UPLOAD_NOT_ALLOWED`), and not in the
//! recycle bin (`ENVELOPE_INVALID_STATUS`). `PUT …/documents` adds a document
//! or replaces the one with its ID; `PUT …/documents/{documentId}` does so
//! with the body as the content; `DELETE …/documents` deletes. An error of
//! one document of a list is named on it in the answer, and the others are
//! committed; the envelope's visibility or status, a body that does not
//! parse, content that is not base64, a limit, and more than [`MAX_ITEMS`]
//! documents fail the whole call. An envelope has at most [`MAX_ITEMS`]
//! documents: a new one beyond them is `INVALID_REQUEST_PARAMETER`, decided in
//! the write on the rows it reads there; a replaced one takes no more room.
//!
//! A first read shows that the caller may change the envelope before any
//! content is decoded or stored; the write checks it again. The limits are
//! those of a create ([`crate::intake`]), with the envelope's stored
//! documents that stay counted in: before anything is decoded, again before
//! anything is stored, on the documents that passed their checks, and in the
//! write on the rows it reads there.
//!
//! The new blobs are put before the write's transaction. A failure before
//! `commit` is called deletes them; from that call on none is deleted, as the
//! commit may have been applied. A blob whose document the write did not
//! apply is deleted after it, and so are the ones replaced or deleted
//! (`write.rs`). The sweep (Task 10) removes what is left. What a document
//! added, replaced or deleted clears of the draft's preparation is
//! `write.rs`'s (spec §9.2).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, FailedToBufferBody, RawPathParamsRejection};
use axum::extract::{FromRequest, RawPathParams, Request, State};

use serde::Serialize;
use signxline_convert::Converter;
use signxline_core::envelope::{CALLER_ID_MAX, EnvelopeStatus, caller_id};
use signxline_core::{AccountId, EnvelopeId};
use signxline_store::{
    BlobMeta, ConsoleUpload, DocumentRow, EnvelopeKind, EnvelopePrepRow, EnvelopeRow, PageRow, Tx,
    Viewer,
};

use crate::envelopes::{
    assigned_recipients, client_ip, optional_json_body, path_envelope_id, path_param, store_error,
};
use crate::error::{ApiError, ErrorDetails};
use crate::fields::check_documents_fields_of;
use crate::guard::Caller;
use crate::html_definition::HtmlSpec;
use crate::intake::{self, OTHER_CONTENT_TYPE, PDF_CONTENT_TYPE};
use crate::json::{Body, content_type_is, parse_json};
use crate::model::{
    DocumentInput, DocumentRefs, DocumentsDefinition, EnvelopeDocumentResponse,
    EnvelopeDocumentsResult, FailedDocument, Item, MAX_ITEMS, PageResponse, check_count,
    envelope_uri, failed_id,
};
use crate::names::RequestBody;
use crate::render::HtmlLaid;
use crate::state::ApiState;
use crate::write::{
    Change, DocumentFlags, DocumentWrite, Fresh, Held, Retry, Target, WriteError, write_envelope,
    write_envelope_with,
};

/// The path parameter that names a document.
const DOCUMENT_ID_PARAM: &str = "documentId";

/// The detail of an audit event that names a document.
const DOCUMENT_ID_DETAIL: &str = "document_id";

/// What `PUT …/documents/{documentId}` takes as a body.
const BINARY_CONTENT_TYPES: [&str; 2] = [PDF_CONTENT_TYPE, OTHER_CONTENT_TYPE];

/// A document of a request: as stored, or why it was not applied.
pub type DocumentItem = Item<EnvelopeDocumentResponse, FailedDocument>;

// ------------------------------------------------------------ responses

pub(crate) async fn add_certificate(
    tx: &mut dyn Tx,
    row: &EnvelopeRow,
    documents: &mut Vec<EnvelopeDocumentResponse>,
) -> Result<(), ApiError> {
    if row.status == EnvelopeStatus::Completed {
        let files = tx.sealed_files(row.id).await.map_err(store_error)?;
        if files.is_empty() {
            return Ok(());
        }
        let cert = files
            .iter()
            .find(|f| f.kind == signxline_store::SealedKind::Certificate)
            .ok_or(ApiError::Internal)?;
        documents.push(EnvelopeDocumentResponse {
            document_id: "certificate".into(),
            name: "certificate.pdf".into(),
            order: (documents.len() + 1).to_string(),
            kind: "summary".into(),
            size_bytes: cert.size.to_string(),
            uri: format!("{}/documents/certificate", envelope_uri(row.id)),
            pages: None,
            error_details: None,
        });
    }
    Ok(())
}

/// The stored documents as `envelopeDocuments`, in the store's order.
pub fn response(rows: &[DocumentRow]) -> Vec<EnvelopeDocumentResponse> {
    rows.iter()
        .map(|row| document_response(row, EnvelopeKind::Envelope))
        .collect()
}

/// [`response`], each document with its stored page list from `pages`
/// (Plan 1.4b Task 9c), when it has one.
pub(crate) fn response_with_pages(
    rows: &[DocumentRow],
    pages: &BTreeMap<u32, Vec<PageRow>>,
) -> Vec<EnvelopeDocumentResponse> {
    rows.iter()
        .map(|row| {
            let mut document = document_response(row, EnvelopeKind::Envelope);
            document.pages = pages
                .get(&row.document_id)
                .filter(|list| !list.is_empty())
                .map(|list| list.iter().map(page_response).collect());
            document
        })
        .collect()
}

/// A draft's stored preparation error as the contract's `errorDetails` of
/// the document it names (Plan 1.4b spec §9.2): its code as the prepare job
/// stored it, and a message of our own that names the document by its ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredErrorDetails {
    pub error_code: String,
    pub message: String,
}

/// The stored preparation error to answer for `envelope`, whose preparation
/// state is `prep`: only a draft's. A send that succeeded prepared every
/// document again, so an error stored before it says nothing any more.
pub(crate) fn shown_error<'a>(
    envelope: &EnvelopeRow,
    prep: &'a EnvelopePrepRow,
) -> Option<&'a (String, u32)> {
    if envelope.status != EnvelopeStatus::Created {
        return None;
    }
    prep.preparation_error.as_ref()
}

/// [`response_with_pages`], with the stored preparation error `error`, when
/// given, as `errorDetails` on the document it names and no other.
pub(crate) fn response_with_error(
    rows: &[DocumentRow],
    pages: &BTreeMap<u32, Vec<PageRow>>,
    error: Option<&(String, u32)>,
) -> Vec<EnvelopeDocumentResponse> {
    let mut documents = response_with_pages(rows, pages);
    if let Some((code, document_id)) = error {
        for (row, document) in rows.iter().zip(&mut documents) {
            if row.document_id == *document_id {
                document.error_details = Some(StoredErrorDetails {
                    error_code: code.clone(),
                    message: format!("Preparation of document {document_id} failed."),
                });
            }
        }
    }
    documents
}

/// A stored page as the contract's `page`: its size rounded to whole points
/// at 72 dpi (spec §8.2).
fn page_response(page: &PageRow) -> PageResponse {
    PageResponse {
        page_id: page.page_id.to_string(),
        sequence: page.page.to_string(),
        width: round_points(page.width),
        height: round_points(page.height),
        dpi: "72".to_owned(),
    }
}

/// A size in points as a whole number.
fn round_points(points: f64) -> String {
    format!("{}", points.round() as i64)
}

/// The stored page lists of `documents`, read in `tx` with the account and
/// `Viewer` (brief point 7). A document without pages has none here.
pub(crate) async fn read_pages(
    tx: &mut (dyn Tx + '_),
    account: AccountId,
    viewer: &Viewer,
    envelope_id: EnvelopeId,
    documents: &[DocumentRow],
    kind: signxline_store::EnvelopeKind,
) -> Result<BTreeMap<u32, Vec<PageRow>>, ApiError> {
    let mut pages = BTreeMap::new();
    for doc in documents {
        let rows = tx
            .pages(account, viewer, envelope_id, doc.document_id, kind)
            .await
            .map_err(store_error)?;
        if !rows.is_empty() {
            pages.insert(doc.document_id, rows);
        }
    }
    Ok(pages)
}

/// One stored document's metadata, never its content. Its `uri` is under the
/// envelope or the template it belongs to.
fn document_response(row: &DocumentRow, kind: EnvelopeKind) -> EnvelopeDocumentResponse {
    let uri = match kind {
        EnvelopeKind::Envelope => envelope_uri(row.envelope_id),
        EnvelopeKind::Template => crate::templates::template_uri(row.envelope_id),
    };
    EnvelopeDocumentResponse {
        document_id: row.document_id.to_string(),
        name: row.name.clone(),
        order: row.order.to_string(),
        kind: "content".to_owned(),
        size_bytes: row.size.to_string(),
        uri: format!("{uri}/documents/{}", row.document_id),
        pages: None,
        error_details: None,
    }
}

/// The answer's entry for a document of a request that has the ID `shown`.
fn answered(
    shown: Option<String>,
    outcome: Result<EnvelopeDocumentResponse, ApiError>,
) -> Result<DocumentItem, ApiError> {
    Ok(match outcome {
        Ok(document) => Item::Applied(document),
        Err(e) => Item::Failed(FailedDocument {
            document_id: shown,
            error_details: ErrorDetails::of_item(&e)?,
        }),
    })
}

// ----------------------------------------------------------------- read

/// `Documents_GetDocuments`: the metadata of the envelope's documents.
/// Refuse requests to combine visibility across routing orders.
pub async fn get_documents(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    uri: axum::http::Uri,
    params: Result<RawPathParams, RawPathParamsRejection>,
) -> Result<Json<EnvelopeDocumentsResult<EnvelopeDocumentResponse>>, ApiError> {
    crate::fields::check_query(uri.query(), crate::routes::Operation::DocumentsGetDocuments)?;
    let envelope_id = path_envelope_id(&params)?;
    let documents =
        get_documents_of(&state, &caller, (envelope_id, EnvelopeKind::Envelope)).await?;
    Ok(Json(EnvelopeDocumentsResult {
        envelope_id: envelope_id.to_string(),
        envelope_documents: documents,
    }))
}

/// The metadata of the documents of the envelope or template `subject`. A
/// template is never prepared (D-0218), so its documents carry no pages.
pub(crate) async fn get_documents_of(
    state: &ApiState,
    caller: &Caller,
    (envelope_id, kind): (EnvelopeId, EnvelopeKind),
) -> Result<Vec<EnvelopeDocumentResponse>, ApiError> {
    let writer = caller.writer();
    let target = Target::of(kind, state, &writer, envelope_id, None);
    // One read transaction for the rows and their pages.
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let fresh = Fresh::read(&mut *tx, &target).await?;
    if kind == EnvelopeKind::Template {
        tx.rollback().await.map_err(store_error)?;
        return Ok(fresh
            .documents
            .iter()
            .map(|row| document_response(row, kind))
            .collect());
    }
    let pages = read_pages(
        &mut *tx,
        caller.account.id,
        &caller.viewer,
        envelope_id,
        &fresh.documents,
        target.kind,
    )
    .await?;
    let error = shown_error(&fresh.envelope, &fresh.prep);
    let mut documents = response_with_error(&fresh.documents, &pages, error);
    add_certificate(&mut *tx, &fresh.envelope, &mut documents).await?;
    tx.rollback().await.map_err(store_error)?;
    Ok(documents)
}

// ---------------------------------------------------------------- write

/// `Documents_PutDocuments`: adds or replaces the documents of a JSON
/// definition (module documentation); nothing else of it is read. An absent
/// `name` or `order` keeps the stored one; on a new document the name is
/// empty and the order one above the envelope's highest.
pub async fn put_documents(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<EnvelopeDocumentsResult<DocumentItem>>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let client_ip = client_ip(&req);
    let raw = optional_json_body(req).await?;
    let subject = (envelope_id, EnvelopeKind::Envelope);
    let outcomes = put_documents_of(&state, &caller, subject, client_ip, raw, None).await?;
    let mut envelope_documents = Vec::with_capacity(outcomes.len());
    for (shown, outcome) in outcomes {
        envelope_documents.push(answered(shown, outcome)?);
    }
    Ok(Json(EnvelopeDocumentsResult {
        envelope_id: envelope_id.to_string(),
        envelope_documents,
    }))
}

/// What became of each document of a request, beside the ID a failed one
/// shows.
pub(crate) type Shown = Vec<(Option<String>, Result<EnvelopeDocumentResponse, ApiError>)>;

/// Adds or replaces the documents of the JSON definition `raw` on the
/// envelope or template `subject`, as `Documents_PutDocuments` does. With
/// `only`, the body must list exactly one document, with that ID: any error
/// of it is then the call's (`Documents_PutTemplateDocument`).
pub(crate) async fn put_documents_of(
    state: &ApiState,
    caller: &Caller,
    (envelope_id, kind): (EnvelopeId, EnvelopeKind),
    client_ip: Option<String>,
    raw: Bytes,
    only: Option<u32>,
) -> Result<Shown, ApiError> {
    let body = Body::new(&raw, DocumentsDefinition::CONTRACT)?;
    let ignored = check_documents_fields_of(&body)?;
    state.ignored.note_all(caller.account.id, &ignored);
    let definition: DocumentsDefinition = body.parse()?;
    drop(body);
    drop(raw);
    // The create's check and refusals, for the whole body (Plan 1.4b spec
    // §7.3): one in the order sent.
    let assigned = assigned_recipients(definition.documents.as_deref())?;
    let mut seen = HashSet::new();
    let listed: Vec<Listed> = definition
        .documents
        .into_iter()
        .flatten()
        .zip(assigned)
        .enumerate()
        .map(|(i, (document, assigned))| {
            Listed::new(i, document, assigned, &mut seen, &*state.converter)
        })
        .collect();
    check_count(&listed)?;
    if let Some(path_id) = only {
        match listed.as_slice() {
            [item] => match &item.spec {
                Ok(spec) if spec.document_id == path_id => {}
                Ok(_) => return Err(ApiError::InvalidRequestParameter),
                Err(e) => return Err(e.clone()),
            },
            _ => return Err(ApiError::InvalidRequestParameter),
        }
    }

    let writer = caller.writer();
    let target = Target::of(kind, state, &writer, envelope_id, client_ip);
    let fresh = Fresh::load(&target).await?;
    fresh.check_documents_open()?;
    // The recipients an HTML source's tags may name, as the read saw them.
    let recipients = recipient_keys(&fresh);
    // A document without content replaces none. One with an HTML source
    // replaces its stored one too: its size counts once laid out, in the
    // check after the layout.
    let replaced: HashSet<u32> = listed
        .iter()
        .filter(|item| {
            item.base64.is_some() || item.spec.as_ref().is_ok_and(|spec| spec.html.is_some())
        })
        .filter_map(|item| item.spec.as_ref().ok())
        .map(|spec| spec.document_id)
        .collect();
    let sizes: Vec<u64> = listed
        .iter()
        .filter_map(|item| item.base64.as_deref())
        .map(intake::decoded_len)
        .collect();
    check_limits(state, &fresh.documents, &replaced, &sizes)?;

    let mut shown = Vec::with_capacity(listed.len());
    let mut documents = Vec::with_capacity(listed.len());
    let now = crate::envelopes::now_millis(&*state.oauth.clock);
    // One budget for every HTML read of the call.
    let deadline = crate::html_intake::call_deadline(state);
    for (i, item) in listed.into_iter().enumerate() {
        // Also that of a document refused already: text that is not base64
        // is an error of the body.
        let bytes = item
            .base64
            .map(|text| intake::decode(&text, i))
            .transpose()?;
        shown.push(item.shown);
        let document = match item.spec {
            // An HTML source is read and laid out first: its content is the
            // PDF of the layout.
            Ok(mut spec) if spec.html.is_some() => {
                match read_html(state, caller, deadline, i, &mut spec, &recipients, now).await {
                    Ok(pdf) => with_content(spec, pdf),
                    Err(e @ (ApiError::Busy | ApiError::Internal)) => return Err(e),
                    Err(e) => Err(e),
                }
            }
            spec => spec.and_then(|spec| with_content(spec, bytes.unwrap_or_default().into())),
        };
        documents.push(document);
    }
    // Nor does one whose content was refused: the stored one stays.
    let (replaced, sizes): (HashSet<u32>, Vec<u64>) = documents
        .iter()
        .flatten()
        .map(|(spec, bytes)| (spec.document_id, bytes.len() as u64))
        .unzip();
    check_limits(state, &fresh.documents, &replaced, &sizes)?;
    let outcomes = store(target, documents, &recipients).await?;
    Ok(shown.into_iter().zip(outcomes).collect())
}

/// `Documents_PutDocument`: adds or replaces the document of the path, with
/// the body as its content and the `filename` of the request's
/// `Content-Disposition` as its name. Every error is the call's. The body is
/// read last, up to the limit of one document.
pub async fn put_document(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<EnvelopeDocumentResponse>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let raw_id = path_param(&params, DOCUMENT_ID_PARAM)?;
    let subject = (envelope_id, EnvelopeKind::Envelope);
    put_document_of(&state, &caller, subject, raw_id, req)
        .await
        .map(Json)
}

/// Whether `req` carries a document's content rather than JSON.
pub(crate) fn is_binary(req: &Request) -> bool {
    BINARY_CONTENT_TYPES
        .iter()
        .any(|essence| content_type_is(req.headers(), essence))
}

/// `Documents_PutDocument` on the envelope or template `subject`: the
/// document `raw_id` with the binary body of `req` as its content.
pub(crate) async fn put_document_of(
    state: &ApiState,
    caller: &Caller,
    (envelope_id, kind): (EnvelopeId, EnvelopeKind),
    raw_id: &str,
    req: Request,
) -> Result<EnvelopeDocumentResponse, ApiError> {
    if !BINARY_CONTENT_TYPES
        .iter()
        .any(|essence| content_type_is(req.headers(), essence))
    {
        return Err(ApiError::UnsupportedMediaType);
    }
    let writer = caller.writer();
    let target = Target::of(kind, state, &writer, envelope_id, client_ip(&req));
    let fresh = Fresh::load(&target).await?;
    fresh.check_documents_open()?;
    let document_id = caller_id(raw_id).map_err(|_| ApiError::InvalidRequestParameter)?;
    let name = intake::request_file_name(req.headers())?;
    let file_extension = intake::file_extension(None, name.as_deref().unwrap_or_default());
    intake::check_extension(&*state.converter, &file_extension)?;
    // READING: the binary content carries no `transformPdfFields` or
    // `assignTabsToRecipientId`, so a replaced document keeps its stored
    // ones and an added one has the defaults.
    let spec = Spec {
        document_id,
        name,
        file_extension,
        order: None,
        flags: None,
        html: None,
    };
    let bytes = binary_body(req).await?;
    let replaced = HashSet::from([document_id]);
    check_limits(state, &fresh.documents, &replaced, &[bytes.len() as u64])?;
    let document = with_content(spec, bytes)?;
    store(target, vec![Ok(document)], &recipient_keys(&fresh))
        .await?
        .pop()
        .unwrap_or_else(|| Err(ApiError::internal("documents", &"no outcome")))
}

/// `Documents_DeleteDocuments`: deletes the documents the body lists, by ID
/// alone. Answers with each as it was.
pub async fn delete_documents(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<EnvelopeDocumentsResult<DocumentItem>>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let client_ip = client_ip(&req);
    let raw = optional_json_body(req).await?;
    let subject = (envelope_id, EnvelopeKind::Envelope);
    let envelope_documents = delete_documents_of(&state, &caller, subject, client_ip, &raw).await?;
    Ok(Json(EnvelopeDocumentsResult {
        envelope_id: envelope_id.to_string(),
        envelope_documents,
    }))
}

/// `Documents_DeleteDocuments` on the envelope or template `subject`.
pub(crate) async fn delete_documents_of(
    state: &ApiState,
    caller: &Caller,
    (envelope_id, kind): (EnvelopeId, EnvelopeKind),
    client_ip: Option<String>,
    raw: &[u8],
) -> Result<Vec<DocumentItem>, ApiError> {
    let refs: DocumentRefs = parse_json(raw)?;
    let mut seen = HashSet::new();
    let items: Vec<(Option<String>, Result<u32, ApiError>)> = refs
        .documents
        .into_iter()
        .flatten()
        .map(|d| {
            let raw = d.document_id.as_deref();
            (failed_id(raw), checked_id(raw, &mut seen))
        })
        .collect();
    check_count(&items)?;
    let writer = caller.writer();
    let target = Target::of(kind, state, &writer, envelope_id, client_ip);
    Ok(write_envelope(&target, Retry::Fresh, |fresh: &Fresh| delete(&items, fresh)).await?)
}

/// The content of `PUT …/documents/{documentId}`: `413` over the route's
/// limit, `INVALID_REQUEST_BODY` when it cannot be read.
async fn binary_body(req: Request) -> Result<Bytes, ApiError> {
    Bytes::from_request(req, &())
        .await
        .map_err(|rejection| match rejection {
            BytesRejection::FailedToBufferBody(FailedToBufferBody::LengthLimitError(_)) => {
                ApiError::RequestTooLarge
            }
            _ => ApiError::InvalidRequestBody { path: None },
        })
}

/// The `documentId` of a document of a request: `INVALID_REQUEST_PARAMETER`
/// when it is missing or not valid, `DUPLICATE_DOCUMENT_ID` when it is in
/// `seen`, the valid IDs of the documents before it.
fn checked_id(raw: Option<&str>, seen: &mut HashSet<u32>) -> Result<u32, ApiError> {
    let document_id =
        caller_id(raw.unwrap_or_default()).map_err(|_| ApiError::InvalidRequestParameter)?;
    if !seen.insert(document_id) {
        return Err(ApiError::DuplicateDocumentId { document_id });
    }
    Ok(document_id)
}

/// What a request says of a document, besides its content.
struct Spec {
    document_id: u32,
    /// `None`: the stored name, or an empty one.
    name: Option<String>,
    /// Of the new content; the stored document's plays no part.
    file_extension: String,
    /// `None`: the stored order, or the next one.
    order: Option<u32>,
    /// The document's preparation state as sent; `None` keeps the stored
    /// one (the binary `PUT`).
    flags: Option<DocumentFlags>,
    /// An HTML source (`htmlDefinition`, Plan 2.4 spec §3): read and laid
    /// out before the write ([`read_html`]).
    html: Option<HtmlSource>,
}

/// An HTML source of `PUT …/documents`: what was checked, and once read,
/// the source as sent and its layout.
struct HtmlSource {
    /// The document's index in the request, for the paths of its errors.
    index: usize,
    spec: HtmlSpec,
    laid: Option<Box<HtmlLaid>>,
}

impl Spec {
    /// `document` checked as far as it can be without its content and the
    /// envelope; `assigned` is its `assignTabsToRecipientId`, checked as
    /// the create checks it ([`assigned_recipients`]).
    fn new(
        index: usize,
        document: DocumentInput,
        assigned: Option<u32>,
        seen: &mut HashSet<u32>,
        converter: &dyn Converter,
        has_bytes: bool,
    ) -> Result<Spec, ApiError> {
        let document_id = checked_id(document.document_id.as_deref(), seen)?;
        let name = document.name.as_deref().unwrap_or_default();
        // As on create (Plan 2.4 spec §3): `source: "document"` with bytes is
        // ignored; an HTML source has no bytes or extension of its own.
        let html = match document.html_definition {
            Some(def) => {
                crate::html_definition::check(index, document_id, def)?.resolve(index, has_bytes)?
            }
            None => None,
        };
        let file_extension = if html.is_some() {
            if document
                .file_extension
                .as_deref()
                .is_some_and(|e| !e.trim().is_empty())
            {
                return Err(crate::html_definition::beside(index, "fileExtension"));
            }
            intake::PDF.to_owned()
        } else {
            let file_extension = intake::file_extension(document.file_extension.as_deref(), name);
            intake::check_extension(converter, &file_extension)?;
            file_extension
        };
        let order = match document.order.as_deref() {
            None | Some("") => None,
            Some(raw) => Some(caller_id(raw).map_err(|_| ApiError::InvalidRequestParameter)?),
        };
        Ok(Spec {
            document_id,
            name: document.name,
            file_extension,
            order,
            flags: Some(DocumentFlags {
                transform_pdf_fields: document.transform_pdf_fields.unwrap_or(false),
                assign_tabs_to_recipient_id: assigned,
            }),
            html: html.map(|spec| HtmlSource {
                index,
                spec,
                laid: None,
            }),
        })
    }
}

/// A document of `PUT …/documents` before its content is decoded.
struct Listed {
    /// The ID as the answer shows it on a failed document.
    shown: Option<String>,
    spec: Result<Spec, ApiError>,
    /// The `documentBase64` text, when there is one that is not empty.
    base64: Option<String>,
}

impl Listed {
    fn new(
        index: usize,
        mut document: DocumentInput,
        assigned: Option<u32>,
        seen: &mut HashSet<u32>,
        converter: &dyn Converter,
    ) -> Listed {
        let base64 = document
            .document_base64
            .take()
            .filter(|text| !text.is_empty());
        Listed {
            shown: failed_id(document.document_id.as_deref()),
            spec: Spec::new(index, document, assigned, seen, converter, base64.is_some()),
            base64,
        }
    }
}

/// The recipients of `fresh` as an HTML source's tags see them: ID, role
/// and kind.
type RecipientKeys = Vec<(u32, Option<String>, signxline_core::envelope::RecipientKind)>;

fn recipient_keys(fresh: &Fresh) -> RecipientKeys {
    fresh
        .recipients
        .iter()
        .map(|r| (r.recipient_id, r.role_name.clone(), r.kind))
        .collect()
}

/// Reads the HTML source of `spec` in the render worker with the
/// envelope's `recipients` and keeps the layout in it; gives the PDF. A
/// request of `PUT …/documents` has no tabs, so it has no marker tabs.
async fn read_html(
    state: &ApiState,
    caller: &Caller,
    deadline: tokio::time::Instant,
    index: usize,
    spec: &mut Spec,
    recipients: &RecipientKeys,
    now: time::OffsetDateTime,
) -> Result<Bytes, ApiError> {
    let Some(html) = spec.html.as_mut() else {
        return Err(ApiError::internal("documents", &"not an HTML source"));
    };
    let readers = crate::html_intake::html_recipients(
        recipients
            .iter()
            .map(|(id, role, kind)| (*id, role.as_deref(), *kind)),
    );
    let name = spec.name.clone().unwrap_or_default();
    let (pdf, laid) = crate::html_intake::read_source(
        state,
        caller.account.id,
        deadline,
        index,
        spec.document_id,
        &name,
        html.spec.source.as_bytes(),
        &html.spec,
        &readers,
        &[],
        &[],
        now,
    )
    .await?;
    html.laid = Some(Box::new(laid));
    Ok(pdf)
}

/// `spec` with its content, which must be there and start as its format does.
fn with_content(spec: Spec, bytes: Bytes) -> Result<(Spec, Bytes), ApiError> {
    let document_id = spec.document_id;
    if bytes.is_empty() {
        return Err(ApiError::NoDocumentReceived { document_id });
    }
    intake::check_content(document_id, &spec.file_extension, &bytes)?;
    Ok((spec, bytes))
}

/// Holds new contents of these `sizes` against the limits: each against that
/// of a document, and their sum with the `stored` documents that are not
/// `replaced` against that of an envelope. Before the decoding every content
/// counts, also one whose document is refused; before the storing only those
/// to store.
fn check_limits(
    state: &ApiState,
    stored: &[DocumentRow],
    replaced: &HashSet<u32>,
    sizes: &[u64],
) -> Result<(), ApiError> {
    if sizes.is_empty() {
        return Ok(());
    }
    if sizes
        .iter()
        .any(|&len| len > state.config.document_max_bytes)
    {
        return Err(ApiError::RequestTooLarge);
    }
    let staying = stored
        .iter()
        .filter(|row| !replaced.contains(&row.document_id))
        .map(|row| row.size);
    check_sum(state, staying.chain(sizes.iter().copied()))
}

/// Holds the sum of `sizes` against the limit of an envelope.
fn check_sum(state: &ApiState, sizes: impl Iterator<Item = u64>) -> Result<(), ApiError> {
    if sizes.fold(0, u64::saturating_add) > state.config.envelope_max_bytes {
        return Err(ApiError::RequestTooLarge);
    }
    Ok(())
}

/// What became of each document of a write, in order.
type Outcomes = Vec<Result<EnvelopeDocumentResponse, ApiError>>;

/// Puts the blobs of the good ones of `documents` and writes them to the
/// envelope, with the time after the blobs. Blobs no document needs are
/// deleted as the module documentation says.
async fn store(
    mut target: Target<'_>,
    documents: Vec<Result<(Spec, Bytes), ApiError>>,
    recipients: &RecipientKeys,
) -> Result<Outcomes, ApiError> {
    let blobs = &target.state.blobs;
    let mut metas = Vec::new();
    let size = documents
        .iter()
        .flatten()
        .map(|(spec, b)| spec.html.as_ref().map_or(b.len(), |h| h.spec.source.len()) as u64)
        .sum();
    crate::limits::storage(target.state, target.account().id, size).await?;
    let mut items = Vec::with_capacity(documents.len());
    for document in documents {
        items.push(match document {
            Ok((spec, bytes)) => {
                // An HTML source's PDF, then the source as sent.
                let mut contents = vec![(intake::content_type(&spec.file_extension), bytes)];
                if let Some(html) = &spec.html {
                    let source = Bytes::from(html.spec.source.clone().into_bytes());
                    contents.push((intake::content_type(HTML_EXTENSION), source));
                }
                let mut put = Vec::with_capacity(contents.len());
                for (content_type, bytes) in contents {
                    match blobs.put(target.account(), content_type, &bytes).await {
                        Ok(meta) => {
                            metas.push(meta.clone());
                            put.push(meta);
                        }
                        Err(e) => {
                            let err = ApiError::internal("blob put", &e);
                            intake::discard(blobs, &metas).await;
                            return Err(err);
                        }
                    }
                }
                let mut put = put.into_iter();
                match (put.next(), put.next()) {
                    (Some(meta), source) => Ok(Stored { spec, meta, source }),
                    (None, _) => return Err(ApiError::internal("blob put", &"no blob")),
                }
            }
            Err(e) => Err(e),
        });
    }

    target.stamp();
    let read_held = items.iter().flatten().any(|item| item.spec.html.is_some());
    let written = write_envelope_with(&target, Retry::Fresh, read_held, |fresh, held| {
        put(target.state, &items, fresh, held, recipients)
    })
    .await;
    match written {
        Ok((outcomes, unused)) => {
            intake::discard(blobs, &unused).await;
            Ok(outcomes)
        }
        Err(WriteError::AtCommit(e)) => Err(e),
        Err(e) => {
            intake::discard(blobs, &metas).await;
            Err(e.into())
        }
    }
}

/// The extension an HTML source is kept under.
const HTML_EXTENSION: &str = "html";

/// A document of a write with its blobs put: the content, and for an HTML
/// source the source as sent.
struct Stored {
    spec: Spec,
    meta: BlobMeta,
    source: Option<BlobMeta>,
}

/// Adds or replaces the documents of `items` that can be. A new document
/// beyond the [`MAX_ITEMS`] of the envelope is `INVALID_REQUEST_PARAMETER`.
/// Gives what became of each, and the blobs of those not applied.
///
/// An HTML source's tabs are placed where its layout put them, through the
/// tab rules ([`crate::html_intake::place_source`]); one that replaces a
/// document takes the place of the fixed tabs on it (Plan 2.4 spec §13.4
/// item 6). The source was read with the envelope's `recipients`: if they
/// changed since, the call is `503` and can be sent again.
fn put(
    state: &ApiState,
    items: &[Result<Stored, ApiError>],
    fresh: &Fresh,
    held: &Held,
    recipients: &RecipientKeys,
) -> Result<Change<(Outcomes, Vec<BlobMeta>)>, ApiError> {
    fresh.check_documents_open()?;
    let has_html = items.iter().flatten().any(|item| item.spec.html.is_some());
    if has_html && recipient_keys(fresh) != *recipients {
        return Err(ApiError::Busy);
    }
    // The fixed tabs that stay, and the pages that do: those of a document
    // put go.
    let put_ids: HashSet<u32> = items
        .iter()
        .flatten()
        .map(|item| item.spec.document_id)
        .collect();
    let mut kept_tabs = held.tabs.clone();
    let pages: BTreeMap<u32, Vec<signxline_core::geometry::PageBox>> = held
        .pages
        .iter()
        .filter(|(document, _)| !put_ids.contains(document))
        .map(|(document, boxes)| (*document, boxes.clone()))
        .collect();
    let mut rows = fresh.documents.clone();
    // Where each document is in `rows`.
    let mut index: HashMap<u32, usize> = rows
        .iter()
        .enumerate()
        .map(|(at, row)| (row.document_id, at))
        .collect();
    let mut change = fresh.unchanged();
    let mut outcomes = Vec::with_capacity(items.len());
    let mut unused = Vec::new();
    for item in items {
        let Stored { spec, meta, source } = match item {
            Ok(item) => item,
            Err(e) => {
                outcomes.push(Err(e.clone()));
                continue;
            }
        };
        let at = index.get(&spec.document_id).copied();
        // A replaced document takes no more room; a new one beyond the cap
        // is refused.
        let row = if at.is_none() && rows.len() >= MAX_ITEMS {
            Err(ApiError::InvalidRequestParameter)
        } else {
            next_row(spec, meta, fresh.envelope.id, &rows, at)
        };
        let row = row.and_then(|row| match (&spec.html, source) {
            (Some(html), Some(source)) => {
                let mut documents: Vec<u32> = rows.iter().map(|r| r.document_id).collect();
                if at.is_none() {
                    documents.push(spec.document_id);
                }
                let replaced_tabs = replaced_tabs(&kept_tabs, spec.document_id);
                let staying: Vec<_> = kept_tabs
                    .iter()
                    .filter(|t| !replaced_tabs.contains(&t.tab_id))
                    .cloned()
                    .collect();
                let envelope = crate::tabs::EnvelopeTabs {
                    envelope_id: fresh.envelope.id,
                    draft: fresh.envelope.status == EnvelopeStatus::Created,
                    documents,
                    pages: &pages,
                    tabs: &staying,
                    sources: &held.sources,
                    switches: fresh.rules()?.tabs,
                };
                let laid = html
                    .laid
                    .as_deref()
                    .ok_or_else(|| ApiError::internal("documents", &"an HTML source not read"))?;
                let (placed, reflow) = crate::html_intake::place_source(
                    html.index,
                    spec.document_id,
                    &html.spec,
                    laid,
                    &[],
                    &envelope,
                    &change.tabs,
                )?;
                Ok((
                    DocumentRow {
                        source: Some(signxline_store::SourceDocument {
                            blob_id: source.id,
                            file_extension: HTML_EXTENSION.to_owned(),
                        }),
                        reflow: Some(reflow),
                        ..row
                    },
                    Some((placed, replaced_tabs)),
                ))
            }
            (Some(_), None) => Err(ApiError::internal("documents", &"an HTML source not put")),
            (None, _) => Ok((row, None)),
        });
        let (row, html_tabs) = match row {
            Ok(row) => row,
            Err(e @ ApiError::Internal) => return Err(e),
            Err(e) => {
                unused.push(meta.clone());
                unused.extend(source.clone());
                outcomes.push(Err(e));
                continue;
            }
        };
        if let Some((placed, replaced_tabs)) = html_tabs {
            kept_tabs.retain(|t| !replaced_tabs.contains(&t.tab_id));
            // A sender's tab deleted clears the transformed documents'
            // marks (it may have stood in a field's place), as the same
            // tab deleted through the tabs operations would; the source's
            // own tabs, when it has any, would do it too.
            change.tab_edits.clears_marks |= !replaced_tabs.is_empty();
            change.tab_edits.deleted.extend(replaced_tabs);
            change.tabs.extend(placed);
        }
        let action = match at {
            Some(at) => {
                rows[at] = row.clone();
                "replace_document"
            }
            None => {
                index.insert(row.document_id, rows.len());
                rows.push(row.clone());
                "add_document"
            }
        };
        change.audit_item(action, DOCUMENT_ID_DETAIL, row.document_id);
        change.transform_pdf_fields |= spec.flags.is_some_and(|f| f.transform_pdf_fields);
        outcomes.push(Ok(document_response(&row, fresh.envelope.kind)));
        change.documents.push(DocumentWrite::Put {
            row,
            meta: Some(Box::new(meta.clone())),
            source: source.clone().map(Box::new),
            flags: spec.flags,
        });
    }
    // Other documents may have come since the first check.
    if !change.documents.is_empty() {
        check_sum(state, rows.iter().map(|row| row.size))?;
    }
    Ok(change.with((outcomes, unused)))
}

/// The fixed tabs of `tabs` on the document `document_id` that an HTML
/// source put in its place replaces: their places were on the old pages.
/// A radio group's row goes with its last radio (`delete_tab`); tabs that
/// an anchor or a form field placed go with the document's change anyway.
fn replaced_tabs(tabs: &[signxline_store::TabRow], document_id: u32) -> Vec<signxline_core::TabId> {
    tabs.iter()
        .filter(|t| t.document_id == Some(document_id))
        .filter(|t| matches!(t.origin, signxline_store::TabOrigin::Fixed))
        .filter(|t| {
            t.tab_type != signxline_store::TabKind::Tab(signxline_core::tabs::TabType::RadioGroup)
        })
        .map(|t| t.tab_id)
        .collect()
}

/// The row of `spec` with the content `meta`, in place of `rows[at]` or
/// beside the envelope's `rows`. The order of a new document without one is
/// the next above theirs; past the largest order it is
/// `INVALID_REQUEST_PARAMETER`.
fn next_row(
    spec: &Spec,
    meta: &BlobMeta,
    envelope_id: EnvelopeId,
    rows: &[DocumentRow],
    at: Option<usize>,
) -> Result<DocumentRow, ApiError> {
    let stored = at.map(|at| &rows[at]);
    let order = match (spec.order, stored) {
        (Some(order), _) => order,
        (None, Some(stored)) => stored.order,
        (None, None) => rows
            .iter()
            .map(|row| row.order)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .filter(|order| *order <= CALLER_ID_MAX)
            .ok_or(ApiError::InvalidRequestParameter)?,
    };
    let name = match (&spec.name, stored) {
        (Some(name), _) => name.clone(),
        (None, Some(stored)) => stored.name.clone(),
        (None, None) => String::new(),
    };
    Ok(DocumentRow {
        envelope_id,
        document_id: spec.document_id,
        order,
        name,
        file_extension: spec.file_extension.clone(),
        blob_id: meta.id,
        size: meta.size,
        sha256: meta.sha256,
        source: None,
        reflow: None,
    })
}

/// One change of a draft's documents from the console.
pub(crate) enum FileEdit {
    Add(ConsoleUpload),
    Replace(u32, ConsoleUpload),
    Remove(u32),
    /// The IDs in their new order.
    Order(Vec<u32>),
}

/// Adds `edits` to `change`, in order. `change` is of `fresh`.
pub(crate) fn edit_files<T>(
    state: &ApiState,
    fresh: &Fresh,
    edits: Vec<FileEdit>,
    change: &mut Change<T>,
) -> Result<(), ApiError> {
    if edits.is_empty() {
        return Ok(());
    }
    fresh.check_documents_open()?;
    let mut rows = fresh.documents.clone();
    // A removed document's ID isn't given to another one of the same batch.
    let mut last = rows.iter().map(|row| row.document_id).max().unwrap_or(0);
    let place = |rows: &[DocumentRow], id: u32| {
        rows.iter()
            .position(|row| row.document_id == id)
            .ok_or(ApiError::DocumentDoesNotExist { document_id: id })
    };
    for edit in edits {
        let (at, file) = match edit {
            FileEdit::Remove(id) => {
                place(&fresh.documents, id)?;
                rows.remove(place(&rows, id)?);
                change.audit_item("delete_document", DOCUMENT_ID_DETAIL, id);
                change.documents.push(DocumentWrite::Delete(id));
                continue;
            }
            FileEdit::Order(ids) => {
                let known: BTreeSet<u32> = rows.iter().map(|row| row.document_id).collect();
                if ids.len() != rows.len() || BTreeSet::from_iter(ids.iter().copied()) != known {
                    return Err(ApiError::InvalidRequestParameter);
                }
                for (document_id, order) in ids.into_iter().zip(1..) {
                    let at = place(&rows, document_id)?;
                    if rows[at].order != order {
                        rows[at].order = order;
                        change.audit_item("order_document", DOCUMENT_ID_DETAIL, document_id);
                        let write = DocumentWrite::Order { document_id, order };
                        change.documents.push(write);
                    }
                }
                continue;
            }
            FileEdit::Replace(id, file) => {
                place(&fresh.documents, id)?;
                (Some(place(&rows, id)?), file)
            }
            FileEdit::Add(file) => (None, file),
        };
        if at.is_none() && rows.len() >= MAX_ITEMS {
            return Err(ApiError::InvalidRequestParameter);
        }
        let document_id = match at {
            Some(at) => rows[at].document_id,
            None => {
                last += 1;
                last
            }
        };
        if document_id > CALLER_ID_MAX {
            return Err(ApiError::InvalidRequestParameter);
        }
        let spec = Spec {
            document_id,
            name: Some(file.name),
            file_extension: file.extension,
            order: None,
            flags: None,
            html: None,
        };
        let row = next_row(&spec, &file.meta, fresh.envelope.id, &rows, at)?;
        match at {
            Some(at) => rows[at] = row.clone(),
            None => rows.push(row.clone()),
        }
        let action = if at.is_some() {
            "replace_document"
        } else {
            "add_document"
        };
        change.audit_item(action, DOCUMENT_ID_DETAIL, document_id);
        change.documents.push(DocumentWrite::Put {
            row,
            meta: None,
            source: None,
            flags: None,
        });
    }
    check_sum(state, rows.iter().map(|row| row.size))
}

/// Deletes the documents of `items` that the envelope has.
fn delete(
    items: &[(Option<String>, Result<u32, ApiError>)],
    fresh: &Fresh,
) -> Result<Change<Vec<DocumentItem>>, ApiError> {
    fresh.check_documents_open()?;
    let mut change = fresh.unchanged();
    let mut all = Vec::with_capacity(items.len());
    for (shown, document_id) in items {
        // No document is named twice, so the envelope's own rows will do.
        let outcome = document_id.clone().and_then(|document_id| {
            fresh
                .documents
                .iter()
                .find(|row| row.document_id == document_id)
                .ok_or(ApiError::DocumentDoesNotExist { document_id })
        });
        if let Ok(row) = &outcome {
            change.audit_item("delete_document", DOCUMENT_ID_DETAIL, row.document_id);
            change
                .documents
                .push(DocumentWrite::Delete(row.document_id));
        }
        let kind = fresh.envelope.kind;
        all.push(answered(
            shown.clone(),
            outcome.map(|row| document_response(row, kind)),
        )?);
    }
    Ok(change.with(all))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_document_is_checked_before_its_content() {
        let mut seen = HashSet::new();
        let mut errors = Vec::new();
        for document in [
            json!({"documentId": "1", "name": "a.pdf", "order": 3}),
            json!({"documentId": "1", "name": "a.docx"}),
            json!({"name": "a.pdf"}),
            json!({"documentId": "2", "name": "a.docx"}),
            // The ID was sent before, though that document failed.
            json!({"documentId": 2}),
            json!({"documentId": "3", "order": "0"}),
        ]
        .into_iter()
        .enumerate()
        {
            let (index, document) = (document.0, serde_json::from_value(document.1).unwrap());
            let converter = &signxline_convert::NoConverter;
            errors.push(Spec::new(index, document, None, &mut seen, converter, true).err());
        }
        assert_eq!(
            errors,
            vec![
                None,
                Some(ApiError::DuplicateDocumentId { document_id: 1 }),
                Some(ApiError::InvalidRequestParameter),
                Some(ApiError::UnsupportedFileType),
                Some(ApiError::DuplicateDocumentId { document_id: 2 }),
                Some(ApiError::InvalidRequestParameter),
            ]
        );
    }
}
