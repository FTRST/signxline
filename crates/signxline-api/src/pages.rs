//! The page operations (Plan 1.4b spec §8, Task 12):
//! `GET …/documents/{documentId}/pages/{pageNumber}/page_image` and
//! `GET …/documents/{documentId}/pages`, and the page-image cache (§8.3).
//!
//! **Access** (§8.4). The caller must see the envelope (D-0130), read with
//! the caller's account and `Viewer` in one transaction that is rolled back.
//! Page operations work in every state, a draft before its preparation
//! included. Every worker request takes an `Image` slot, never one of
//! preparation's; no free slot in time is `503` with `Retry-After: 5` and no
//! body, built here as a response rather than an [`ApiError`].
//!
//! **The document.** Its current blob: its working copy when it has one,
//! else its original (§8.1). A document that is not a PDF (a draft's
//! document before its conversion) is `PAGE_IMAGE_NOT_FOUND`, with no
//! worker request.
//!
//! **Page list** (§8.2). When the document has stored pages, a request
//! carries them in `page_sizes` and opens nothing. Otherwise the request
//! begins with `Open`, and the list it gives is stored by
//! `insert_pages_if_none` for the blob that was opened, in a transaction of
//! its own with no version change and no audit event (Global Constraints):
//! `Inserted` answers the list made here, `ListExists` the stored one, and
//! `BlobNotCurrent` (a preparation wrote a working copy, or the document
//! changed, meanwhile) runs the whole read once more on the current blob;
//! if that is not current either, the read is `PAGE_IMAGE_NOT_FOUND`.
//!
//! **Cache** (§8.3). Only the three widths of the signing app and the
//! default are cached, keyed by the rendered blob, the page and the width.
//! The cache is looked up only when the page's size is known from the
//! stored list, so that the planned size is known first; a row whose height
//! is not the plan's is a miss, and its result is not inserted. A hit is
//! served without the worker. A miss puts the PNG as a blob of the account,
//! then one transaction inserts its `blob` row and the `page_image` row only
//! if the rendered blob is still the document's current one; otherwise it
//! rolls back and the object is deleted. The cache is best effort: a failure
//! there is logged and the image is answered all the same.
//!
//! **Nothing of a document leaves its place.** The types here that hold PNG
//! bytes have a hand-written `Debug` that shows sizes and IDs only (§13).

use std::fmt;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use signxline_core::envelope::caller_id;
use signxline_core::geometry::PageBox;
use signxline_core::page_image::{APP_WIDTHS, DEFAULT_DPI, ImageRule, plan};
use signxline_core::{BlobId, EnvelopeId, PageId};
use signxline_store::{
    Account, BlobError, BlobMeta, EnvelopeKind, InsertPages, PageImageRow, PageRow, Tx,
};

use crate::envelopes::{PathParams, path_envelope_id, path_param, store_error};
use crate::error::ApiError;
use crate::guard::Caller;
use crate::intake::{self, PDF};
use crate::list::{end_position, parse_number};
use crate::model::envelope_uri;
use crate::render::{
    Call, RenderError, RenderFailure, RenderKind, RenderOutput, RenderRequest, Reply, Slot,
};
use crate::state::ApiState;
use crate::write::{Fresh, Target, Writer, page_boxes};

/// The bytes the images of one `GET …/pages` answer may take together,
/// before base64 (spec §8.2).
pub const WINDOW_BUDGET: u64 = 16 << 20;

/// `count` of `GET …/pages` when absent, and its largest value (spec §8.2).
const DEFAULT_COUNT: u32 = 10;
const MAX_COUNT: u32 = 10;

/// The largest `dpi` (spec §8.1).
const MAX_DPI: u32 = 310;

/// The `Retry-After` of a `503`, in seconds (spec §8.4, D-0148).
const RETRY_AFTER_SECS: &str = "5";

/// The content type of every page image (spec §8.1).
const PNG_CONTENT_TYPE: &str = "image/png";

/// The first bytes of every PNG file.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

const DOCUMENT_ID_PARAM: &str = "documentId";
const PAGE_NUMBER_PARAM: &str = "pageNumber";

/// How many times a read opens a document whose blob changes meanwhile:
/// once, then once more on the current blob (spec §8.2).
const ATTEMPTS: u32 = 2;

// ---------------------------------------------------------------- queries

/// The query of `GET …/page_image`. `show_changes` and `prefer_svg` are
/// accepted and ignored (spec §8.1).
#[derive(Debug, Default, Deserialize)]
pub struct PageImageQuery {
    #[serde(default)]
    pub dpi: Option<String>,
    #[serde(default)]
    pub max_width: Option<String>,
    #[serde(default)]
    pub max_height: Option<String>,
}

/// The query of `GET …/pages`. `nocache` and `show_changes` are accepted
/// and ignored (spec §8.2).
#[derive(Debug, Default, Deserialize)]
pub struct PagesQuery {
    #[serde(default)]
    pub count: Option<String>,
    #[serde(default)]
    pub start_position: Option<String>,
    #[serde(default)]
    pub dpi: Option<String>,
    #[serde(default)]
    pub max_width: Option<String>,
    #[serde(default)]
    pub max_height: Option<String>,
}

/// A decimal integer from `min` to `max`, else `INVALID_REQUEST_PARAMETER`.
fn bounded(raw: &str, min: u32, max: u32) -> Result<u32, ApiError> {
    let n = parse_number(raw)?;
    if (min..=max).contains(&n) {
        Ok(n)
    } else {
        Err(ApiError::InvalidRequestParameter)
    }
}

/// The image a request asks for (spec §8.1): `dpi` from 1 to 310,
/// `max_width` and `max_height` of at least 1; `list_caps` for
/// `GET …/pages`.
fn image_rule(
    dpi: Option<&str>,
    max_width: Option<&str>,
    max_height: Option<&str>,
    list_caps: bool,
) -> Result<ImageRule, ApiError> {
    Ok(ImageRule {
        dpi: dpi.map(|raw| bounded(raw, 1, MAX_DPI)).transpose()?,
        max_width: max_width.map(|raw| bounded(raw, 1, u32::MAX)).transpose()?,
        max_height: max_height
            .map(|raw| bounded(raw, 1, u32::MAX))
            .transpose()?,
        list_caps,
    })
}

/// `{pageNumber}`: a decimal integer, else `INVALID_REQUEST_PARAMETER`
/// (`a`, `-1`, `1.5`; D-0148). `None` for a page no document has (`0`).
// READING: digits with a leading zero (`01`) name the page they count; a
// number too large for any page count is a page past the last one, so
// `PAGE_IMAGE_NOT_FOUND`, as `0` is.
fn page_number(raw: &str) -> Result<Option<u32>, ApiError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError::InvalidRequestParameter);
    }
    Ok(raw.parse::<u32>().ok().filter(|n| *n >= 1))
}

/// Whether the cache holds images of this rule (spec §8.3): the default
/// (no `dpi` or `dpi` 94, and no maximum), or a `max_width` of one of the
/// signing app's widths with no `dpi` or `max_height`.
// READING: `dpi=94` with no maximum is the default asked for by name; it
// gives the same image, so it shares the default's rows.
fn cached_rule(rule: &ImageRule) -> bool {
    if rule.list_caps || rule.max_height.is_some() {
        return false;
    }
    match rule.max_width {
        None => rule.dpi.is_none_or(|dpi| dpi == DEFAULT_DPI),
        Some(width) => rule.dpi.is_none() && APP_WIDTHS.contains(&width),
    }
}

/// The window `GET …/pages` asks for.
#[derive(Clone, Copy, Debug)]
struct Asked {
    start: u32,
    count: u32,
}

/// `count` from 1 to 10 (default 10); `start_position` a page index from 0
/// (spec §8.2). `start_position=thumbnail`, as any other value that is not
/// a number, is `INVALID_REQUEST_PARAMETER` (D-0148).
fn asked(query: &PagesQuery) -> Result<Asked, ApiError> {
    let count = query
        .count
        .as_deref()
        .map_or(Ok(DEFAULT_COUNT), |raw| bounded(raw, 1, MAX_COUNT))?;
    let start = query
        .start_position
        .as_deref()
        .map_or(Ok(0), parse_number)?;
    Ok(Asked { start, count })
}

// --------------------------------------------------------------- answers

/// How a page operation fails: an [`ApiError`], or no free image slot in
/// time (`503`, spec §8.4).
#[derive(Debug)]
pub enum Failed {
    Api(ApiError),
    SessionOver,
    Busy,
}

impl From<ApiError> for Failed {
    fn from(e: ApiError) -> Self {
        Failed::Api(e)
    }
}

/// `503` with `Retry-After: 5` and no body (spec §8.4, D-0148).
pub fn busy() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::RETRY_AFTER, RETRY_AFTER_SECS)],
    )
        .into_response()
}

fn answer(result: Result<Response, Failed>) -> Response {
    match result {
        Ok(response) => response,
        Err(Failed::Api(e)) => e.into_response(),
        Err(Failed::SessionOver) => ApiError::ResourceNotFound.into_response(),
        Err(Failed::Busy) => busy(),
    }
}

/// A page image as `GET …/page_image` answers it (spec §8.1).
fn png_response(png: Bytes) -> Response {
    let headers = [
        (header::CONTENT_TYPE, PNG_CONTENT_TYPE),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CONTENT_DISPOSITION, "inline"),
        (header::CACHE_CONTROL, "private, no-store"),
    ];
    (headers, png).into_response()
}

/// The contract's `page` of `GET …/pages`: the image base64 in
/// `imageBytes`. `Debug` shows the length of `imageBytes` only.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageImage {
    pub page_id: String,
    pub sequence: String,
    pub width: String,
    pub height: String,
    pub dpi: String,
    pub mime_type: String,
    pub image_bytes: String,
}

impl fmt::Debug for PageImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageImage")
            .field("page_id", &self.page_id)
            .field("sequence", &self.sequence)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("dpi", &self.dpi)
            .field("mime_type", &self.mime_type)
            .field("image_bytes_len", &self.image_bytes.len())
            .finish()
    }
}

/// The contract's `pageImages`: the window's pages and where it lies in
/// the document (spec §8.2, reading 5). `Debug` holds no image.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageImages {
    pub pages: Vec<PageImage>,
    pub start_position: String,
    pub end_position: String,
    pub result_set_size: String,
    pub total_set_size: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_uri: Option<String>,
}

/// One page image the worker rendered: its page, its size in pixels, the
/// effective `dpi` of its plan and its PNG. `Debug` shows the PNG's length
/// only.
struct Rendered {
    page: u32,
    width: u32,
    height: u32,
    dpi: u32,
    png: Bytes,
}

impl fmt::Debug for Rendered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rendered")
            .field("page", &self.page)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("dpi", &self.dpi)
            .field("png_len", &self.png.len())
            .finish()
    }
}

/// How many images of `sizes` (their bytes, in page order) one window
/// holds within `budget` (spec §8.2): the first always, then each while the
/// sum stays within the budget; none when `sizes` is empty. The parent ends
/// a window by the same rule (`RenderPool`), so the images an answer holds
/// keep it.
pub fn window_end(sizes: &[u64], budget: u64) -> usize {
    let mut used: u64 = 0;
    for (i, size) in sizes.iter().enumerate() {
        if i > 0 && *size > budget.saturating_sub(used) {
            return i;
        }
        used = used.saturating_add(*size);
    }
    sizes.len()
}

// ------------------------------------------------------------ the reads

/// A document as one read transaction found it: its ID, whether it is a
/// PDF, its current blob and its stored pages (none when not stored yet).
struct DocumentState {
    document_id: u32,
    pdf: bool,
    blob: BlobMeta,
    pages: Vec<PageRow>,
}

/// The transaction of a page read. A signer's read checks their session,
/// which counts as activity and may settle a deadline, so it writes; any
/// other read only reads and takes no write lock (#118).
async fn begin_for(
    state: &ApiState,
    grant: Option<signxline_store::SessionGrant>,
) -> Result<Box<dyn Tx + '_>, ApiError> {
    if grant.is_some() {
        state.store.begin().await.map_err(store_error)
    } else {
        state.store.begin_read().await.map_err(store_error)
    }
}

/// Reads, in `tx`, the envelope as the caller may see it (else
/// `ENVELOPE_DOES_NOT_EXIST`, D-0130), then the document `raw` names.
// READING: a `documentId` that is not a caller ID names no document,
// `INVALID_REQUEST_PARAMETER`, and one the envelope does not have is
// `DOCUMENT_DOES_NOT_EXIST`, as for `GET …/documents/{documentId}/tabs`.
async fn read_document(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    raw: &str,
    grant: Option<signxline_store::SessionGrant>,
) -> Result<DocumentState, Failed> {
    if let Some(g) = grant {
        crate::write::check_session(tx, target, &g)
            .await
            .map_err(|e| match e {
                crate::write::WriteError::Refused(error) => Failed::Api(error),
                _ if g.member.is_some() => Failed::SessionOver,
                _ => Failed::Api(ApiError::ResourceNotFound),
            })?;
    }
    let fresh = Fresh::read(&mut *tx, target).await?;
    let document_id = caller_id(raw).map_err(|_| ApiError::InvalidRequestParameter)?;
    let audience = match grant.map(|g| g.at) {
        None => crate::visibility::Audience::Manager,
        Some(at)
            if at.account == fresh.envelope.account_id
                && at.envelope == fresh.envelope.id
                && fresh
                    .recipients
                    .iter()
                    .any(|r| r.recipient_id_guid == at.guid && r.recipient_id == at.recipient) =>
        {
            crate::visibility::Audience::Recipient(at.guid, at.auth_version)
        }
        Some(_) => return Err(ApiError::ResourceNotFound.into()),
    };
    let doc = fresh
        .visible_documents(audience)
        .into_iter()
        .find(|d| d.document_id == document_id)
        .ok_or(if grant.is_some() {
            ApiError::ResourceNotFound
        } else {
            ApiError::DocumentDoesNotExist { document_id }
        })?;
    let account = target.account().id;
    let viewer = target.viewer();
    let current = tx
        .document_preps(account, &viewer, target.envelope_id, target.kind)
        .await
        .map_err(store_error)?
        .iter()
        .find(|p| p.document_id == document_id)
        .and_then(|p| p.working_blob_id)
        .unwrap_or(doc.blob_id);
    let blob = tx
        .get_blob_meta(account, current)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::internal("pages", &"a document has no blob row"))?;
    let pages = tx
        .pages(
            account,
            &viewer,
            target.envelope_id,
            document_id,
            target.kind,
        )
        .await
        .map_err(store_error)?;
    Ok(DocumentState {
        document_id,
        pdf: doc.file_extension == PDF,
        blob,
        pages,
    })
}

/// A blob's bytes, read with no transaction open; `None` when its object
/// is gone (a write replaced or took it after the read).
async fn blob_bytes(target: &Target<'_>, blob: &BlobMeta) -> Result<Option<Bytes>, ApiError> {
    match target.state.blobs.get(target.account(), blob).await {
        Ok(bytes) => Ok(Some(Bytes::from(bytes))),
        Err(BlobError::NotFound) => Ok(None),
        Err(e) => Err(ApiError::internal("blob get", &e)),
    }
}

/// Stores the page list `opened` that a read derived from the blob
/// `opened_blob` (spec §8.2): one conditional insert in a transaction of its
/// own. Gives the list to answer, with its `pageId`s: the one stored now,
/// or the one stored before (`ListExists`); `None` when `opened_blob` is
/// no longer the document's current blob.
async fn store_pages(
    target: &Target<'_>,
    document_id: u32,
    opened_blob: BlobId,
    opened: &[PageBox],
) -> Result<Option<Vec<PageRow>>, ApiError> {
    let mut rows = Vec::with_capacity(opened.len());
    for (page_box, page) in opened.iter().zip(1..) {
        // The library numbers its pages from 1 in order (fail closed).
        if page_box.number != page {
            return Err(protocol());
        }
        rows.push(PageRow {
            document_id,
            page,
            page_id: PageId::new(),
            width: page_box.width,
            height: page_box.height,
            rotation: page_box.rotation,
        });
    }
    let account = target.account().id;
    let viewer = target.viewer();
    let mut tx = target.state.store.begin().await.map_err(store_error)?;
    let inserted = tx
        .insert_pages_if_none(
            account,
            &viewer,
            target.envelope_id,
            document_id,
            opened_blob,
            &rows,
            target.kind,
        )
        .await
        .map_err(store_error)?;
    match inserted {
        InsertPages::Inserted => {
            tx.commit().await.map_err(store_error)?;
            Ok(Some(rows))
        }
        InsertPages::ListExists => {
            let stored = tx
                .pages(
                    account,
                    &viewer,
                    target.envelope_id,
                    document_id,
                    target.kind,
                )
                .await
                .map_err(store_error)?;
            tx.rollback().await.map_err(store_error)?;
            Ok((!stored.is_empty()).then_some(stored))
        }
        InsertPages::BlobNotCurrent => {
            tx.rollback().await.map_err(store_error)?;
            Ok(None)
        }
    }
}

// ------------------------------------------------------------ the worker

/// A fault of the worker's replies: `500`.
fn protocol() -> ApiError {
    ApiError::internal("pages", &"the worker's replies do not fit the calls")
}

/// Runs one request. A limit or a crash is `PAGE_IMAGE_NOT_FOUND`, no free
/// slot is [`Failed::Busy`], and a protocol fault or a worker that cannot
/// start is `500` (spec §8.1, §8.2, §10.3).
async fn run(state: &ApiState, request: RenderRequest) -> Result<RenderOutput, Failed> {
    match state.renderer.run(request).await {
        Ok(output) => Ok(output),
        Err(RenderError { failure, .. }) => Err(match failure {
            RenderFailure::Busy => Failed::Busy,
            // Page operations take image slots, which need no account: a
            // `NoAccount` here is a fault of the server.
            RenderFailure::Pdf(_)
            | RenderFailure::Protocol
            | RenderFailure::Unavailable
            | RenderFailure::NoAccount => {
                Failed::Api(ApiError::internal("pages", &"the render worker failed"))
            }
            RenderFailure::Cpu
            | RenderFailure::Wall
            | RenderFailure::Aborted
            | RenderFailure::TooLarge
            | RenderFailure::Crashed { .. } => Failed::Api(ApiError::PageImageNotFound),
        }),
    }
}

/// The replies of a request, each the kind its call asks for, and whether
/// the library refused the call after them.
struct Answered {
    replies: Vec<Reply>,
    failed: bool,
}

/// Checks an output against its calls, failing closed: replies that do not
/// fit their calls, an error that is not at the first call without a
/// reply, or a window that ended where none was asked (`windowed`) or
/// without an image, are a protocol fault.
fn check_output(
    calls: &[Call],
    output: RenderOutput,
    windowed: bool,
) -> Result<Answered, ApiError> {
    let RenderOutput {
        replies,
        error,
        window_ended,
    } = output;
    if replies.len() > calls.len() {
        return Err(protocol());
    }
    for (call, reply) in calls.iter().zip(&replies) {
        let fits = match (call, reply) {
            (Call::Open, Reply::Pages(pages)) => !pages.is_empty(),
            (Call::Text, Reply::Text(text)) => !text.is_empty(),
            (Call::Render { page, .. }, Reply::Image { page: got, .. }) => got == page,
            _ => false,
        };
        if !fits {
            return Err(protocol());
        }
    }
    let failed = match error {
        None => false,
        Some((at, _)) if at == replies.len() && !window_ended => true,
        Some(_) => return Err(protocol()),
    };
    let complete = replies.len() == calls.len();
    let fits = if failed {
        !complete
    } else if window_ended {
        windowed && !replies.is_empty() && !complete
    } else {
        complete
    };
    if !fits {
        return Err(protocol());
    }
    Ok(Answered { replies, failed })
}

/// The width and height a PNG's header gives.
fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    if !png.starts_with(PNG_SIGNATURE) || png.get(12..16)? != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(png.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(png.get(20..24)?.try_into().ok()?);
    Some((width, height))
}

/// The image of `reply`, which must be a PNG of `page` at the size the
/// plan of `rule` gives for it (fail closed: a protocol fault otherwise).
fn checked_image(reply: Reply, page: &PageBox, rule: &ImageRule) -> Result<Rendered, ApiError> {
    let planned = plan(page, rule);
    match reply {
        Reply::Image {
            page: got,
            width,
            height,
            png,
        } if got == page.number
            && width == planned.width
            && height == planned.height
            && png_size(&png) == Some((width, height)) =>
        {
            Ok(Rendered {
                page: got,
                width,
                height,
                dpi: planned.dpi,
                png,
            })
        }
        _ => Err(protocol()),
    }
}

// ------------------------------------------------------------ the cache

/// What the cache lookup of a `page_image` read found.
enum Lookup {
    /// Not looked up: the page's size was not known, or the rule is not
    /// cached.
    NotLooked,
    /// No row for the key.
    Absent,
    /// A row whose height is not the plan's, or whose image `blob` row is
    /// gone: a miss whose result is not inserted.
    Unusable,
    /// The image's `blob` row, and the width and height the plan gives: its
    /// PNG is served only when its header shows that size.
    Hit {
        meta: Box<BlobMeta>,
        size: (u32, u32),
    },
}

/// How a cache insert ended.
enum CacheEnd {
    Inserted,
    /// The rendered blob is no longer the document's current one, or a
    /// row for the key is there already: nothing was inserted.
    NotInserted,
    /// A fault before `commit` was called: nothing was inserted.
    BeforeCommit,
    /// `commit` failed: the insert may have been applied.
    AtCommit,
}

/// Inserts the image's `blob` row and its `page_image` row in one
/// transaction, the latter only if `row.rendered_blob_id` is still the
/// document's current blob (spec §8.3).
async fn insert_image(target: &Target<'_>, meta: &BlobMeta, row: &PageImageRow) -> CacheEnd {
    let account = target.account().id;
    let viewer = target.viewer();
    let mut tx = match target.state.store.begin().await {
        Ok(tx) => tx,
        Err(e) => {
            store_error(e);
            return CacheEnd::BeforeCommit;
        }
    };
    if let Err(e) = tx.insert_blob_meta(meta).await {
        store_error(e);
        return CacheEnd::BeforeCommit;
    }
    match tx
        .insert_page_image_if_current(account, &viewer, target.envelope_id, row, target.kind)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            if let Err(e) = tx.rollback().await {
                store_error(e);
            }
            return CacheEnd::NotInserted;
        }
        Err(e) => {
            store_error(e);
            return CacheEnd::BeforeCommit;
        }
    }
    match tx.commit().await {
        Ok(()) => CacheEnd::Inserted,
        Err(e) => {
            store_error(e);
            CacheEnd::AtCommit
        }
    }
}

/// Caches `image` of the blob `rendered` (spec §8.3), best effort: the PNG
/// is put as a blob of the account, then inserted; an insert that did not
/// happen deletes the object again. One whose commit failed keeps it, as
/// the commit may have been applied; the sweep removes it otherwise.
async fn cache_image(target: &Target<'_>, document_id: u32, rendered: BlobId, image: &Rendered) {
    let blobs = &target.state.blobs;
    let meta = match blobs
        .put(target.account(), PNG_CONTENT_TYPE, &image.png)
        .await
    {
        Ok(meta) => meta,
        Err(e) => {
            tracing::warn!(error = %e, "a page image was not cached");
            return;
        }
    };
    let row = PageImageRow {
        envelope_id: target.envelope_id,
        document_id,
        rendered_blob_id: rendered,
        page: image.page,
        width: image.width,
        height: image.height,
        blob_id: meta.id,
    };
    match insert_image(target, &meta, &row).await {
        CacheEnd::Inserted => {}
        CacheEnd::NotInserted | CacheEnd::BeforeCommit => {
            intake::discard(blobs, std::slice::from_ref(&meta)).await;
        }
        CacheEnd::AtCommit => {
            tracing::warn!("a page image's cache insert may not have been applied");
        }
    }
}

// ----------------------------------------------------------- page_image

/// `Pages_GetPageImage`: one page of the document as a PNG (spec §8.1).
pub async fn get_page_image(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    query: Result<Query<PageImageQuery>, QueryRejection>,
) -> Response {
    answer(page_image(&state, &caller, &params, query).await)
}

async fn page_image(
    state: &ApiState,
    caller: &Caller,
    params: &PathParams,
    query: Result<Query<PageImageQuery>, QueryRejection>,
) -> Result<Response, Failed> {
    let envelope_id = path_envelope_id(params)?;
    page_image_in(
        state,
        caller,
        (envelope_id, EnvelopeKind::Envelope),
        params,
        query,
    )
    .await
}

/// `Pages_GetPageImage` or `Pages_GetTemplatePageImage`, on the envelope or
/// the template `subject` names. A template is never prepared: its pages
/// are opened and rendered when asked, as a draft's before its preparation.
pub(crate) async fn get_page_image_in(
    state: &ApiState,
    caller: &Caller,
    subject: (EnvelopeId, EnvelopeKind),
    params: &PathParams,
    query: Result<Query<PageImageQuery>, QueryRejection>,
) -> Response {
    answer(page_image_in(state, caller, subject, params, query).await)
}

async fn page_image_in(
    state: &ApiState,
    caller: &Caller,
    (envelope_id, kind): (EnvelopeId, EnvelopeKind),
    params: &PathParams,
    query: Result<Query<PageImageQuery>, QueryRejection>,
) -> Result<Response, Failed> {
    let raw_document = path_param(params, DOCUMENT_ID_PARAM)?;
    let raw_page = path_param(params, PAGE_NUMBER_PARAM)?;
    let Query(query) = query.map_err(|_| ApiError::InvalidRequestParameter)?;
    let rule = image_rule(
        query.dpi.as_deref(),
        query.max_width.as_deref(),
        query.max_height.as_deref(),
        false,
    )?;
    let writer = caller.writer();
    let target = Target::of(kind, state, &writer, envelope_id, None);
    read_page_image(&target, raw_document, raw_page, &rule, None).await
}

async fn read_page_image(
    target: &Target<'_>,
    raw_document: &str,
    raw_page: &str,
    rule: &ImageRule,
    grant: Option<signxline_store::SessionGrant>,
) -> Result<Response, Failed> {
    for _ in 0..ATTEMPTS {
        if let Some(response) = page_image_once(target, raw_document, raw_page, rule, grant).await?
        {
            return Ok(response);
        }
    }
    Err(ApiError::PageImageNotFound.into())
}

/// One read of `page_image`: `None` when the blob it read changed before
/// its page list was stored, or its object went meanwhile.
// READING: the page list an `Open` gave is stored even when the `Render`
// after it fails: it is a fact of the document's bytes that any read
// derives the same way (spec §8.2).
async fn page_image_once(
    target: &Target<'_>,
    raw_document: &str,
    raw_page: &str,
    rule: &ImageRule,
    grant: Option<signxline_store::SessionGrant>,
) -> Result<Option<Response>, Failed> {
    let state = target.state;
    let account = target.account().id;
    let viewer = target.viewer();
    let mut tx = begin_for(state, grant).await?;
    if let Some(g) = grant {
        tx = crate::timers::for_page(tx, state, &g.at)
            .await
            .map_err(|_| ApiError::ResourceNotFound)?;
    }
    let doc = read_document(&mut *tx, target, raw_document, grant).await?;
    let page = page_number(raw_page)?.ok_or(ApiError::PageImageNotFound)?;
    if !doc.pdf {
        return Err(ApiError::PageImageNotFound.into());
    }
    let stored = page_boxes(&doc.pages);
    let cached = cached_rule(rule);
    let mut known: Option<PageBox> = None;
    let mut lookup = Lookup::NotLooked;
    if !stored.is_empty() {
        let page_box = *stored
            .iter()
            .find(|p| p.number == page)
            .ok_or(ApiError::PageImageNotFound)?;
        known = Some(page_box);
        if cached {
            let planned = plan(&page_box, rule);
            let row = tx
                .page_image(
                    account,
                    &viewer,
                    target.envelope_id,
                    doc.blob.id,
                    page,
                    planned.width,
                    target.kind,
                )
                .await
                .map_err(store_error)?;
            lookup = match row {
                None => Lookup::Absent,
                Some(row) if row.height != planned.height => Lookup::Unusable,
                Some(row) => match tx
                    .get_blob_meta(account, row.blob_id)
                    .await
                    .map_err(store_error)?
                {
                    Some(meta) => Lookup::Hit {
                        meta: Box::new(meta),
                        size: (planned.width, planned.height),
                    },
                    None => Lookup::Unusable,
                },
            };
        }
    }
    tx.rollback().await.map_err(store_error)?;

    if let Lookup::Hit { meta, size } = &lookup
        && let Some(png) = blob_bytes(target, meta).await?
        && png_size(&png) == Some(*size)
    {
        state.renderer.observe_cache(true);
        return Ok(Some(png_response(png)));
    }
    if cached {
        state.renderer.observe_cache(false);
    }
    // A hit whose object a write took meanwhile, or whose bytes are not a
    // PNG of the planned size, is a miss too, rendered without an insert.
    let insert = cached && matches!(lookup, Lookup::NotLooked | Lookup::Absent);

    let Some(document) = blob_bytes(target, &doc.blob).await? else {
        return Ok(None);
    };
    let mut calls = Vec::with_capacity(2);
    if known.is_none() {
        calls.push(Call::Open);
    }
    calls.push(Call::Render { page, rule: *rule });
    let request = RenderRequest {
        kind: RenderKind::Image,
        slot: Slot::Image,
        document,
        page_sizes: known.is_some().then(|| stored.clone()),
        calls: calls.clone(),
        window_budget: None,
    };
    let Answered { replies, failed } = check_output(&calls, run(state, request).await?, false)?;
    let mut replies = replies.into_iter();
    let page_box = match known {
        Some(page_box) => page_box,
        None => {
            let Some(Reply::Pages(opened)) = replies.next() else {
                // The `Open` failed: nothing is stored.
                return Err(ApiError::PageImageNotFound.into());
            };
            if store_pages(target, doc.document_id, doc.blob.id, &opened)
                .await?
                .is_none()
            {
                return Ok(None);
            }
            *opened
                .iter()
                .find(|p| p.number == page)
                .ok_or(ApiError::PageImageNotFound)?
        }
    };
    if failed {
        return Err(ApiError::PageImageNotFound.into());
    }
    let reply = replies.next().ok_or_else(protocol)?;
    let image = checked_image(reply, &page_box, rule)?;
    if insert {
        cache_image(target, doc.document_id, doc.blob.id, &image).await;
    }
    Ok(Some(png_response(image.png)))
}

// ---------------------------------------------------------------- pages

/// `Pages_GetPageImages`: a window of the document's pages, each with its
/// image (spec §8.2). It answers whole or fails whole.
// READING: the images of this operation are not cached and no cached image
// is served: with the list's caps they are another rule, and the window is
// one worker request (plan Task 12).
pub async fn get_page_images(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    query: Result<Query<PagesQuery>, QueryRejection>,
) -> Response {
    answer(page_images(&state, &caller, &params, query).await)
}

async fn page_images(
    state: &ApiState,
    caller: &Caller,
    params: &PathParams,
    query: Result<Query<PagesQuery>, QueryRejection>,
) -> Result<Response, Failed> {
    let envelope_id = path_envelope_id(params)?;
    page_images_in(
        state,
        caller,
        (envelope_id, EnvelopeKind::Envelope),
        params,
        query,
    )
    .await
}

/// `Pages_GetPageImages` or `Pages_GetTemplatePageImages`, on the envelope
/// or the template `subject` names (see [`get_page_image_in`]).
pub(crate) async fn get_page_images_in(
    state: &ApiState,
    caller: &Caller,
    subject: (EnvelopeId, EnvelopeKind),
    params: &PathParams,
    query: Result<Query<PagesQuery>, QueryRejection>,
) -> Response {
    answer(page_images_in(state, caller, subject, params, query).await)
}

async fn page_images_in(
    state: &ApiState,
    caller: &Caller,
    (envelope_id, kind): (EnvelopeId, EnvelopeKind),
    params: &PathParams,
    query: Result<Query<PagesQuery>, QueryRejection>,
) -> Result<Response, Failed> {
    let raw_document = path_param(params, DOCUMENT_ID_PARAM)?;
    let Query(query) = query.map_err(|_| ApiError::InvalidRequestParameter)?;
    let window = asked(&query)?;
    let rule = image_rule(
        query.dpi.as_deref(),
        query.max_width.as_deref(),
        query.max_height.as_deref(),
        true,
    )?;
    let writer = caller.writer();
    let target = Target::of(kind, state, &writer, envelope_id, None);
    for _ in 0..ATTEMPTS {
        if let Some(found) = page_images_once(&target, raw_document, window, &rule).await? {
            // The images' own headers, as on the single image.
            let headers = [
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CACHE_CONTROL, "private, no-store"),
            ];
            return Ok((headers, Json(found)).into_response());
        }
    }
    Err(ApiError::PageImageNotFound.into())
}

/// One read of `GET …/pages`: `None` when the blob it read changed before
/// its page list was stored, or its object went meanwhile.
async fn page_images_once(
    target: &Target<'_>,
    raw_document: &str,
    window: Asked,
    rule: &ImageRule,
) -> Result<Option<PageImages>, Failed> {
    let state = target.state;
    let mut tx = begin_for(state, None).await?;
    let doc = read_document(&mut *tx, target, raw_document, None).await?;
    tx.rollback().await.map_err(store_error)?;
    if !doc.pdf {
        return Err(ApiError::PageImageNotFound.into());
    }
    let Some(document) = blob_bytes(target, &doc.blob).await? else {
        return Ok(None);
    };
    let Some(rows) = page_rows(target, &doc, &document).await? else {
        return Ok(None);
    };

    let boxes = page_boxes(&rows);
    let first = usize::try_from(window.start).unwrap_or(usize::MAX);
    let count = usize::try_from(window.count).unwrap_or(usize::MAX);
    let shown: &[PageRow] = rows
        .get(first..)
        .map_or(&[][..], |rest| &rest[..rest.len().min(count)]);
    let images = if shown.is_empty() {
        // At or past the page count: an empty window, no worker request.
        Vec::new()
    } else {
        render_window(state, document, &boxes, shown, rule).await?
    };
    Ok(Some(page_images_answer(
        target.envelope_id,
        target.kind,
        doc.document_id,
        window,
        rows.len(),
        shown,
        images,
    )))
}

/// The document's page list: the stored one, else the one an `Open` of its
/// blob `document` gives, which is then stored; `None` when the blob changed
/// before that.
async fn page_rows(
    target: &Target<'_>,
    doc: &DocumentState,
    document: &Bytes,
) -> Result<Option<Vec<PageRow>>, Failed> {
    if !doc.pages.is_empty() {
        return Ok(Some(doc.pages.clone()));
    }
    let calls = vec![Call::Open];
    let request = RenderRequest {
        kind: RenderKind::Pages,
        slot: Slot::Image,
        document: document.clone(),
        page_sizes: None,
        calls: calls.clone(),
        window_budget: None,
    };
    let output = run(target.state, request).await?;
    let Answered { replies, failed } = check_output(&calls, output, false)?;
    if failed {
        return Err(ApiError::PageImageNotFound.into());
    }
    let Some(Reply::Pages(opened)) = replies.into_iter().next() else {
        return Err(protocol().into());
    };
    Ok(store_pages(target, doc.document_id, doc.blob.id, &opened).await?)
}

/// The images of the pages `shown`, in one worker request with the stored
/// sizes `boxes` and no `Open`, within [`WINDOW_BUDGET`]: those before the
/// page whose image would pass it (spec §8.2). Any page that fails or passes
/// a limit fails the whole call.
async fn render_window(
    state: &ApiState,
    document: Bytes,
    boxes: &[PageBox],
    shown: &[PageRow],
    rule: &ImageRule,
) -> Result<Vec<Rendered>, Failed> {
    let calls: Vec<Call> = shown
        .iter()
        .map(|row| Call::Render {
            page: row.page,
            rule: *rule,
        })
        .collect();
    let request = RenderRequest {
        kind: RenderKind::Pages,
        slot: Slot::Image,
        document,
        page_sizes: Some(boxes.to_vec()),
        calls: calls.clone(),
        window_budget: Some(WINDOW_BUDGET),
    };
    let Answered { replies, failed } = check_output(&calls, run(state, request).await?, true)?;
    if failed {
        return Err(ApiError::PageImageNotFound.into());
    }
    let mut images = Vec::with_capacity(replies.len());
    for (row, reply) in shown.iter().zip(replies) {
        let page_box = boxes
            .iter()
            .find(|b| b.number == row.page)
            .ok_or_else(protocol)?;
        images.push(checked_image(reply, page_box, rule)?);
    }
    // The parent kept the budget; checked again here (fail closed).
    let sizes: Vec<u64> = images.iter().map(|i| i.png.len() as u64).collect();
    if window_end(&sizes, WINDOW_BUDGET) != sizes.len() {
        return Err(protocol().into());
    }
    Ok(images)
}

/// The answer of a window: `images` are those of the first pages of
/// `shown`, in order; `total` the document's page count.
// READING: `nextUri` and `previousUri` carry `start_position` and `count`
// only, as reading 5 writes them; each is given when it applies, so a
// window in the middle answers both.
fn page_images_answer(
    envelope_id: EnvelopeId,
    kind: EnvelopeKind,
    document_id: u32,
    window: Asked,
    total: usize,
    shown: &[PageRow],
    images: Vec<Rendered>,
) -> PageImages {
    let returned = images.len();
    let pages = shown
        .iter()
        .zip(images)
        .map(|(row, image)| PageImage {
            page_id: row.page_id.to_string(),
            sequence: row.page.to_string(),
            width: image.width.to_string(),
            height: image.height.to_string(),
            dpi: image.dpi.to_string(),
            mime_type: PNG_CONTENT_TYPE.to_owned(),
            image_bytes: STANDARD.encode(&image.png),
        })
        .collect();
    let base = match kind {
        EnvelopeKind::Envelope => envelope_uri(envelope_id),
        EnvelopeKind::Template => crate::templates::template_uri(envelope_id),
    };
    let uri = |start: u64| {
        format!(
            "{base}/documents/{document_id}/pages?start_position={start}&count={}",
            window.count
        )
    };
    let next = u64::from(window.start) + returned as u64;
    PageImages {
        pages,
        start_position: window.start.to_string(),
        end_position: end_position(window.start, returned).to_string(),
        result_set_size: returned.to_string(),
        total_set_size: total.to_string(),
        next_uri: (next < total as u64).then(|| uri(next)),
        previous_uri: (window.start > 0)
            .then(|| uri(u64::from(window.start.saturating_sub(window.count)))),
    }
}

// ------------------------------------------------- for the signing pages

/// Signing callers supply their checked grant. A bare envelope is for trusted
/// account reads only.
pub struct PageScope(EnvelopeId, Option<signxline_store::SessionGrant>);
impl PageScope {
    pub fn full_account_view(id: EnvelopeId) -> Self {
        Self(id, None)
    }
}
impl From<signxline_store::SessionGrant> for PageScope {
    fn from(g: signxline_store::SessionGrant) -> Self {
        Self(g.at.envelope, Some(g))
    }
}

/// The page `page` of a document, `width` pixels wide, with the answer, the
/// cache and the limits of `GET …/page_image?max_width=`. `width` is one of
/// [`APP_WIDTHS`], else `INVALID_REQUEST_PARAMETER`.
///
/// Recheck the recipient's document rights before each cache lookup.
pub async fn page_image_of(
    state: &ApiState,
    account: &Account,
    scope: impl Into<PageScope>,
    document_id: u32,
    page: u32,
    width: u32,
) -> Result<Response, Failed> {
    if !APP_WIDTHS.contains(&width) {
        return Err(ApiError::InvalidRequestParameter.into());
    }
    let rule = ImageRule {
        dpi: None,
        max_width: Some(width),
        max_height: None,
        list_caps: false,
    };
    let PageScope(envelope_id, grant) = scope.into();
    let writer = Writer::system(account.clone());
    let target = Target::new(state, &writer, envelope_id, None);
    read_page_image(
        &target,
        &document_id.to_string(),
        &page.to_string(),
        &rule,
        grant,
    )
    .await
}

/// The pages of a document with their sizes, in order: the stored list, else
/// one made and stored as `GET …/pages` does. Checks as little as
/// [`page_image_of`].
pub async fn page_list_of(
    state: &ApiState,
    account: &Account,
    scope: impl Into<PageScope>,
    document_id: u32,
) -> Result<Vec<PageBox>, Failed> {
    let PageScope(envelope_id, grant) = scope.into();
    let writer = Writer::system(account.clone());
    let target = Target::new(state, &writer, envelope_id, None);
    for _ in 0..ATTEMPTS {
        let mut tx = begin_for(state, grant).await?;
        if let Some(g) = grant {
            tx = crate::timers::for_page(tx, state, &g.at)
                .await
                .map_err(|_| ApiError::ResourceNotFound)?;
        }
        let doc = read_document(&mut *tx, &target, &document_id.to_string(), grant).await?;
        tx.rollback().await.map_err(store_error)?;
        if !doc.pdf {
            return Err(ApiError::PageImageNotFound.into());
        }
        if !doc.pages.is_empty() {
            return Ok(page_boxes(&doc.pages));
        }
        let Some(document) = blob_bytes(&target, &doc.blob).await? else {
            continue;
        };
        if let Some(rows) = page_rows(&target, &doc, &document).await? {
            return Ok(page_boxes(&rows));
        }
    }
    Err(ApiError::PageImageNotFound.into())
}

/// Text of the same working copy as the page images. The caller authorizes
/// the document. A single extraction serves all pages of the overview.
pub async fn document_text(
    state: &ApiState,
    account: &Account,
    scope: impl Into<PageScope>,
    id: u32,
    count: usize,
) -> Result<Vec<String>, Failed> {
    let PageScope(envelope_id, grant) = scope.into();
    let writer = Writer::system(account.clone());
    let target = Target::new(state, &writer, envelope_id, None);
    let mut tx = begin_for(state, grant).await?;
    if let Some(g) = grant {
        tx = crate::timers::for_page(tx, state, &g.at)
            .await
            .map_err(|_| ApiError::ResourceNotFound)?;
    }
    let doc = read_document(&mut *tx, &target, &id.to_string(), grant).await?;
    tx.rollback().await.map_err(store_error)?;
    if !doc.pdf {
        return Err(ApiError::PageImageNotFound.into());
    }
    let document = blob_bytes(&target, &doc.blob)
        .await?
        .ok_or(ApiError::PageImageNotFound)?;
    let output = run(
        state,
        RenderRequest {
            kind: RenderKind::Pages,
            slot: Slot::Image,
            document,
            page_sizes: None,
            calls: vec![Call::Text],
            window_budget: None,
        },
    )
    .await?;
    let Answered {
        mut replies,
        failed,
    } = check_output(&[Call::Text], output, false)?;
    if failed {
        return Err(ApiError::PageImageNotFound.into());
    }
    match replies.pop() {
        Some(Reply::Text(text)) if text.len() == count => Ok(text),
        _ => Err(protocol().into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1_000_000;
    const MIB: u64 = 1 << 20;

    #[test]
    fn text_answers_must_match_the_call() {
        let output = |window_ended| RenderOutput {
            replies: vec![Reply::Text(vec![String::new()])],
            error: None,
            window_ended,
        };
        assert!(check_output(&[Call::Text], output(false), false).is_ok());
        assert!(check_output(&[Call::Text], output(true), false).is_err());
        assert!(check_output(&[Call::Open], output(false), false).is_err());
    }

    #[test]
    fn window_end_cases() {
        let budget = 16 * MIB;
        assert_eq!(window_end(&[9_900_000, 9_900_000, MB], budget), 1);
        assert_eq!(window_end(&[5 * MB, 5 * MB, 5 * MB], budget), 3);
        // The first image is always sent.
        assert_eq!(window_end(&[20 * MIB, 1], budget), 1);
        assert_eq!(window_end(&[], budget), 0);
        assert_eq!(budget, WINDOW_BUDGET);
    }

    #[test]
    fn image_debug_hides_pixels() {
        let marker = b"MARKER-PNG-12";
        let encoded = STANDARD.encode(marker);
        let row = PageImageRow {
            envelope_id: EnvelopeId::new(),
            document_id: 1,
            rendered_blob_id: BlobId::new(),
            page: 1,
            width: 960,
            height: 1242,
            blob_id: BlobId::new(),
        };
        let rendered = Rendered {
            page: 1,
            width: 960,
            height: 1242,
            dpi: 112,
            png: Bytes::from_static(marker),
        };
        let page = PageImage {
            page_id: PageId::new().to_string(),
            sequence: "1".to_owned(),
            width: "960".to_owned(),
            height: "1242".to_owned(),
            dpi: "112".to_owned(),
            mime_type: PNG_CONTENT_TYPE.to_owned(),
            image_bytes: encoded.clone(),
        };
        let window = PageImages {
            pages: vec![page],
            start_position: "0".to_owned(),
            end_position: "0".to_owned(),
            result_set_size: "1".to_owned(),
            total_set_size: "1".to_owned(),
            next_uri: None,
            previous_uri: None,
        };
        let shown = [
            format!("{row:?}"),
            format!("{rendered:?}"),
            format!("{window:?}"),
        ];
        for text in &shown {
            for hidden in ["MARKER-PNG", encoded.as_str(), "77, 65, 82"] {
                assert!(!text.contains(hidden), "{hidden} in {text}");
            }
        }
        assert!(shown[1].contains("png_len: 13"), "{}", shown[1]);
        let len = encoded.len();
        assert!(
            shown[2].contains(&format!("image_bytes_len: {len}")),
            "{}",
            shown[2]
        );
    }
}
