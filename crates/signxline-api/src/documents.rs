//! The operations on an envelope's documents (spec §8.3, plan Task 9):
//! `…/documents` and `…/documents/{documentId}`.
//!
//! **Read.** The list gives metadata. One document is its stored bytes,
//! which are the caller's and had a header check at most, so they are served as
//! an attachment that a browser neither sniffs nor runs. The downloads of
//! Plan 1.6 (`combined`, `archive`, `certificate`) are refused by name.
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
//! (`write.rs`). The sweep (Task 10) removes what is left.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{
    BytesRejection, FailedToBufferBody, QueryRejection, RawPathParamsRejection,
};
use axum::extract::{FromRequest, Query, RawPathParams, Request, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use signxline_convert::Converter;
use signxline_core::EnvelopeId;
use signxline_core::envelope::{CALLER_ID_MAX, caller_id};
use signxline_store::{BlobError, BlobMeta, DocumentRow};

use crate::envelopes::{client_ip, optional_json_body, path_envelope_id, path_param, store_error};
use crate::error::{ApiError, ErrorDetails};
use crate::fields::check_documents_fields;
use crate::guard::Caller;
use crate::intake::{self, OTHER_CONTENT_TYPE, PDF_CONTENT_TYPE};
use crate::json::{content_type_is, parse_json};
use crate::model::{
    DocumentInput, DocumentQuery, DocumentRefs, DocumentsDefinition, EnvelopeDocumentResponse,
    EnvelopeDocumentsResult, FailedDocument, Item, MAX_ITEMS, check_count, envelope_uri, failed_id,
};
use crate::state::ApiState;
use crate::write::{Change, DocumentWrite, Fresh, Retry, Target, WriteError, write_envelope};

/// The path parameter that names a document.
const DOCUMENT_ID_PARAM: &str = "documentId";

/// The detail of an audit event that names a document.
const DOCUMENT_ID_DETAIL: &str = "document_id";

/// The words the contract takes in place of a `documentId`, built by 1.6.
const DOWNLOADS: [&str; 3] = ["combined", "archive", CERTIFICATE];

/// The word, and the query parameter, for the certificate.
const CERTIFICATE: &str = "certificate";

/// What `PUT …/documents/{documentId}` takes as a body.
const BINARY_CONTENT_TYPES: [&str; 2] = [PDF_CONTENT_TYPE, OTHER_CONTENT_TYPE];

/// A document of a request: as stored, or why it was not applied.
pub type DocumentItem = Item<EnvelopeDocumentResponse, FailedDocument>;

// ------------------------------------------------------------ responses

/// The stored documents as `envelopeDocuments`, in the store's order.
pub fn response(rows: &[DocumentRow]) -> Vec<EnvelopeDocumentResponse> {
    rows.iter().map(document_response).collect()
}

/// One stored document's metadata, never its content.
fn document_response(row: &DocumentRow) -> EnvelopeDocumentResponse {
    let uri = envelope_uri(row.envelope_id);
    EnvelopeDocumentResponse {
        document_id: row.document_id.to_string(),
        name: row.name.clone(),
        order: row.order.to_string(),
        kind: "content".to_owned(),
        size_bytes: row.size.to_string(),
        uri: format!("{uri}/documents/{}", row.document_id),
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

/// `Documents_GetDocuments`: the metadata of the envelope's documents. The
/// query parameters the contract lists are ignored.
pub async fn get_documents(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
) -> Result<Json<EnvelopeDocumentsResult<EnvelopeDocumentResponse>>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let target = Target::new(&state, &caller, envelope_id, None);
    let fresh = Fresh::load(&target).await?;
    Ok(Json(EnvelopeDocumentsResult {
        envelope_id: envelope_id.to_string(),
        envelope_documents: response(&fresh.documents),
    }))
}

/// `Documents_GetDocument`: the stored bytes of one document (module
/// documentation). The blob is read with no transaction open, so a request
/// that replaces the document meanwhile may have deleted it: then the rows
/// are read once more.
pub async fn get_document(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    query: Result<Query<DocumentQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let asked = asked_document(path_param(&params, DOCUMENT_ID_PARAM)?, query);

    let first = read_stored(&state, &caller, envelope_id, &asked).await?;
    let (stored, bytes) = match first.bytes(&state, &caller).await {
        Ok(bytes) => (first, bytes),
        Err(cause) => {
            let now = read_stored(&state, &caller, envelope_id, &asked).await?;
            if now.row.blob_id == first.row.blob_id {
                return Err(ApiError::internal("blob get", &cause));
            }
            let bytes = now
                .bytes(&state, &caller)
                .await
                .map_err(|e| ApiError::internal("blob get", &e))?;
            (now, bytes)
        }
    };
    let content_type = intake::content_type(&stored.row.file_extension);
    let headers = [
        (header::CONTENT_TYPE, content_type),
        (header::CONTENT_DISPOSITION, "attachment"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        ),
    ];
    Ok((headers, bytes).into_response())
}

/// The `documentId` a download asks for. One of [`DOWNLOADS`], or
/// `certificate=true`, is `NOT_IMPLEMENTED_IN_THIS_RELEASE`; any other that
/// is no caller ID is `INVALID_REQUEST_PARAMETER`.
fn asked_document(
    raw: &str,
    query: Result<Query<DocumentQuery>, QueryRejection>,
) -> Result<u32, ApiError> {
    if let Some(field) = DOWNLOADS.into_iter().find(|w| raw.eq_ignore_ascii_case(w)) {
        return Err(ApiError::NotImplementedInThisRelease { field });
    }
    let Query(query) = query.map_err(|_| ApiError::InvalidRequestParameter)?;
    if query
        .certificate
        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    {
        return Err(ApiError::NotImplementedInThisRelease { field: CERTIFICATE });
    }
    caller_id(raw).map_err(|_| ApiError::InvalidRequestParameter)
}

/// A document's row and its blob's.
struct Stored {
    row: DocumentRow,
    meta: Option<BlobMeta>,
}

impl Stored {
    async fn bytes(&self, state: &ApiState, caller: &Caller) -> Result<Vec<u8>, BlobError> {
        match &self.meta {
            Some(meta) => state.blobs.get(&caller.account, meta).await,
            None => Err(BlobError::NotFound),
        }
    }
}

/// Reads the rows of the document `asked` in one transaction, which ends
/// before this returns. The envelope's visibility comes before any error of
/// `asked`.
async fn read_stored(
    state: &ApiState,
    caller: &Caller,
    envelope_id: EnvelopeId,
    asked: &Result<u32, ApiError>,
) -> Result<Stored, ApiError> {
    let account = caller.account.id;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    tx.get_envelope(account, envelope_id, &caller.viewer)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::EnvelopeDoesNotExist)?;
    let document_id = asked.clone()?;
    let row = tx
        .documents(account, &caller.viewer, envelope_id)
        .await
        .map_err(store_error)?
        .into_iter()
        .find(|row| row.document_id == document_id)
        .ok_or(ApiError::DocumentDoesNotExist { document_id })?;
    let meta = tx
        .get_blob_meta(account, row.blob_id)
        .await
        .map_err(store_error)?;
    tx.rollback().await.map_err(store_error)?;
    Ok(Stored { row, meta })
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
    let ignored = check_documents_fields(&raw)?;
    state.ignored.note_all(caller.account.id, &ignored);
    let definition: DocumentsDefinition = parse_json(&raw)?;
    drop(raw);
    let mut seen = HashSet::new();
    let listed: Vec<Listed> = definition
        .documents
        .into_iter()
        .flatten()
        .map(|document| Listed::new(document, &mut seen, &*state.converter))
        .collect();
    check_count(&listed)?;

    let target = Target::new(&state, &caller, envelope_id, client_ip);
    let fresh = Fresh::load(&target).await?;
    fresh.check_documents_open()?;
    // A document without content replaces none.
    let replaced: HashSet<u32> = listed
        .iter()
        .filter(|item| item.base64.is_some())
        .filter_map(|item| item.spec.as_ref().ok())
        .map(|spec| spec.document_id)
        .collect();
    let sizes: Vec<u64> = listed
        .iter()
        .filter_map(|item| item.base64.as_deref())
        .map(intake::decoded_len)
        .collect();
    check_limits(&state, &fresh.documents, &replaced, &sizes)?;

    let mut shown = Vec::with_capacity(listed.len());
    let mut documents = Vec::with_capacity(listed.len());
    for (i, item) in listed.into_iter().enumerate() {
        // Also that of a document refused already: text that is not base64
        // is an error of the body.
        let bytes = item
            .base64
            .map(|text| intake::decode(&text, i))
            .transpose()?;
        shown.push(item.shown);
        documents.push(
            item.spec
                .and_then(|spec| with_content(spec, bytes.unwrap_or_default().into())),
        );
    }
    // Nor does one whose content was refused: the stored one stays.
    let (replaced, sizes): (HashSet<u32>, Vec<u64>) = documents
        .iter()
        .flatten()
        .map(|(spec, bytes)| (spec.document_id, bytes.len() as u64))
        .unzip();
    check_limits(&state, &fresh.documents, &replaced, &sizes)?;
    let outcomes = store(target, documents).await?;
    let mut envelope_documents = Vec::with_capacity(outcomes.len());
    for (shown, outcome) in shown.into_iter().zip(outcomes) {
        envelope_documents.push(answered(shown, outcome)?);
    }
    Ok(Json(EnvelopeDocumentsResult {
        envelope_id: envelope_id.to_string(),
        envelope_documents,
    }))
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
    if !BINARY_CONTENT_TYPES
        .iter()
        .any(|essence| content_type_is(req.headers(), essence))
    {
        return Err(ApiError::UnsupportedMediaType);
    }
    let target = Target::new(&state, &caller, envelope_id, client_ip(&req));
    let fresh = Fresh::load(&target).await?;
    fresh.check_documents_open()?;
    let document_id = caller_id(raw_id).map_err(|_| ApiError::InvalidRequestParameter)?;
    let name = intake::request_file_name(req.headers())?;
    let file_extension = intake::file_extension(None, name.as_deref().unwrap_or_default());
    intake::check_extension(&*state.converter, &file_extension)?;
    let spec = Spec {
        document_id,
        name,
        file_extension,
        order: None,
        transform_pdf_fields: false,
    };
    let bytes = binary_body(req).await?;
    let replaced = HashSet::from([document_id]);
    check_limits(&state, &fresh.documents, &replaced, &[bytes.len() as u64])?;
    let document = with_content(spec, bytes)?;
    store(target, vec![Ok(document)])
        .await?
        .pop()
        .unwrap_or_else(|| Err(ApiError::internal("documents", &"no outcome")))
        .map(Json)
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
    let refs: DocumentRefs = parse_json(&optional_json_body(req).await?)?;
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
    let target = Target::new(&state, &caller, envelope_id, client_ip);
    let envelope_documents =
        write_envelope(&target, Retry::Fresh, |fresh: &Fresh| delete(&items, fresh)).await?;
    Ok(Json(EnvelopeDocumentsResult {
        envelope_id: envelope_id.to_string(),
        envelope_documents,
    }))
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
    transform_pdf_fields: bool,
}

impl Spec {
    /// `document` checked as far as it can be without its content and the
    /// envelope.
    fn new(
        document: DocumentInput,
        seen: &mut HashSet<u32>,
        converter: &dyn Converter,
    ) -> Result<Spec, ApiError> {
        let document_id = checked_id(document.document_id.as_deref(), seen)?;
        let name = document.name.as_deref().unwrap_or_default();
        let file_extension = intake::file_extension(document.file_extension.as_deref(), name);
        intake::check_extension(converter, &file_extension)?;
        let order = match document.order.as_deref() {
            None | Some("") => None,
            Some(raw) => Some(caller_id(raw).map_err(|_| ApiError::InvalidRequestParameter)?),
        };
        Ok(Spec {
            document_id,
            name: document.name,
            file_extension,
            order,
            transform_pdf_fields: document.transform_pdf_fields.unwrap_or(false),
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
        mut document: DocumentInput,
        seen: &mut HashSet<u32>,
        converter: &dyn Converter,
    ) -> Listed {
        let base64 = document.document_base64.take();
        Listed {
            shown: failed_id(document.document_id.as_deref()),
            spec: Spec::new(document, seen, converter),
            base64: base64.filter(|text| !text.is_empty()),
        }
    }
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
) -> Result<Outcomes, ApiError> {
    let blobs = &target.state.blobs;
    let mut metas = Vec::new();
    let mut items = Vec::with_capacity(documents.len());
    for document in documents {
        items.push(match document {
            Ok((spec, bytes)) => {
                let content_type = intake::content_type(&spec.file_extension);
                let put = blobs.put(&target.caller.account, content_type, &bytes);
                match put.await {
                    Ok(meta) => {
                        metas.push(meta.clone());
                        Ok((spec, meta))
                    }
                    Err(e) => {
                        let err = ApiError::internal("blob put", &e);
                        intake::discard(blobs, &metas).await;
                        return Err(err);
                    }
                }
            }
            Err(e) => Err(e),
        });
    }

    target.stamp();
    let written = write_envelope(&target, Retry::Fresh, |fresh: &Fresh| {
        put(target.state, &items, fresh)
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

/// Adds or replaces the documents of `items` that can be. A new document
/// beyond the [`MAX_ITEMS`] of the envelope is `INVALID_REQUEST_PARAMETER`.
/// Gives what became of each, and the blobs of those not applied.
fn put(
    state: &ApiState,
    items: &[Result<(Spec, BlobMeta), ApiError>],
    fresh: &Fresh,
) -> Result<Change<(Outcomes, Vec<BlobMeta>)>, ApiError> {
    fresh.check_documents_open()?;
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
        let (spec, meta) = match item {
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
        let row = match row {
            Ok(row) => row,
            Err(e) => {
                unused.push(meta.clone());
                outcomes.push(Err(e));
                continue;
            }
        };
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
        change.transform_pdf_fields |= spec.transform_pdf_fields;
        outcomes.push(Ok(document_response(&row)));
        change.documents.push(DocumentWrite::Put {
            row,
            meta: Box::new(meta.clone()),
        });
    }
    // Other documents may have come since the first check.
    if !change.documents.is_empty() {
        check_sum(state, rows.iter().map(|row| row.size))?;
    }
    Ok(change.with((outcomes, unused)))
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
    })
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
        all.push(answered(shown.clone(), outcome.map(document_response))?);
    }
    Ok(change.with(all))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn asked(raw: &str, certificate: Option<&str>) -> Result<u32, ApiError> {
        let certificate = certificate.map(str::to_owned);
        asked_document(raw, Ok(Query(DocumentQuery { certificate })))
    }

    #[test]
    fn downloads_are_named() {
        for (raw, certificate, field) in [
            ("combined", None, "combined"),
            ("Archive", None, "archive"),
            ("CERTIFICATE", None, "certificate"),
            ("1", Some("True"), "certificate"),
        ] {
            assert_eq!(
                asked(raw, certificate),
                Err(ApiError::NotImplementedInThisRelease { field })
            );
        }
        assert_eq!(asked("12", Some("false")), Ok(12));
        for raw in ["0", "01", "x", "portfolio"] {
            assert_eq!(asked(raw, None), Err(ApiError::InvalidRequestParameter));
        }
    }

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
        ] {
            let document = serde_json::from_value(document).unwrap();
            errors.push(Spec::new(document, &mut seen, &signxline_convert::NoConverter).err());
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
