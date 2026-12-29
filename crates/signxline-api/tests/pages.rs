//! The page operations and the page-image cache (Plan 1.4b Task 12; spec
//! §8): `GET …/pages/{pageNumber}/page_image` and `GET …/pages`, their
//! parameters and errors, the page list a read stores (§8.2), and the cache
//! (§8.3). The tests read real PDFs of the test writer through the
//! in-process `LocalRenderer` (`env_pdf()`), or answer page reads with a
//! `ScriptedRenderer` while preparation keeps the `LocalRenderer`.

mod common;

use std::future::Future;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::{Body, Bytes, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::pdf::{A4, LETTER, Page, empty_pages, form_pdf, letter_hello, noise, pdf, two_pages};
use common::renderer::{ScriptedRenderer, run_local};
use common::{Env, REST_HOST, account_path, env, env_pdf, env_pdf_with, error_code, person};
use serde_json::{Value, json};
use signxline_api::pages::{Failed, WINDOW_BUDGET, page_image_of, page_list_of, window_end};
use signxline_api::render::{
    Call, PdfFailure, RenderError, RenderFailure, RenderKind, RenderOutput, RenderRequest,
    Renderer, Reply, Slot,
};
use signxline_convert::{ConvertError, ConvertInput, Converter};
use signxline_core::page_image::ImageRule;
use signxline_core::{BlobId, EnvelopeId};
use signxline_store::{PageImageRow, PageRow};
use tower::ServiceExt;

const BAD: &str = "INVALID_REQUEST_PARAMETER";
const NOT_FOUND: &str = "PAGE_IMAGE_NOT_FOUND";
const IMAGE_OP: &str = "Pages_GetPageImage";
const PAGES_OP: &str = "Pages_GetPageImages";

// ----------------------------------------------------------------- helpers

/// A definition with the document 1 of `bytes` and the signer 1.
fn definition(status: &str, bytes: &[u8]) -> Value {
    json!({
        "status": status,
        "documents": [common::inline_doc(1, bytes)],
        "recipients": {"signers": [person(1, 1)]},
    })
}

/// A draft of `bytes`, before its prepare job.
async fn draft(e: &Env, token: &str, bytes: &[u8]) -> EnvelopeId {
    e.create_envelope(token, &definition("created", bytes))
        .await
}

/// A sent envelope of `bytes`: its send prepared it, so its pages are stored.
async fn sent(e: &Env, token: &str, bytes: &[u8]) -> EnvelopeId {
    e.create_envelope(token, &definition("sent", bytes)).await
}

fn image_path(e: &Env, id: EnvelopeId, page: &str, query: &str) -> String {
    account_path(
        e.a.id,
        &format!("/envelopes/{id}/documents/1/pages/{page}/page_image{query}"),
    )
}

fn pages_path(e: &Env, id: EnvelopeId, query: &str) -> String {
    account_path(e.a.id, &format!("/envelopes/{id}/documents/1/pages{query}"))
}

/// `GET …/pages/{page}/page_image{query}`: status, headers and raw body.
async fn image(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    page: &str,
    query: &str,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let path = image_path(e, id, page, query);
    e.send_bytes(REST_HOST, Method::GET, &path, Some(token), None)
        .await
}

/// [`image`], reading an answer of up to 32 MiB.
async fn image_large(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    page: &str,
    query: &str,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let path = image_path(e, id, page, query);
    e.send_bytes_large(REST_HOST, Method::GET, &path, Some(token), None)
        .await
}

/// `GET …/page_image` that must fail: a JSON body is checked against the
/// contract.
async fn image_error(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    page: &str,
    query: &str,
) -> (StatusCode, HeaderMap, Value) {
    let path = image_path(e, id, page, query);
    e.call(IMAGE_OP, Method::GET, &path, Some(token), None)
        .await
}

/// `GET …/pages{query}`, checked against the contract.
async fn pages(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    query: &str,
) -> (StatusCode, HeaderMap, Value) {
    let path = pages_path(e, id, query);
    e.call(PAGES_OP, Method::GET, &path, Some(token), None)
        .await
}

/// The width and height of a PNG, after checking its signature.
fn png_size(png: &[u8]) -> (u32, u32) {
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "not a PNG");
    assert_eq!(&png[12..16], b"IHDR");
    (
        u32::from_be_bytes(png[16..20].try_into().unwrap()),
        u32::from_be_bytes(png[20..24].try_into().unwrap()),
    )
}

/// A `200` page image with the four headers of spec §8.1: its size.
fn assert_png(got: &(StatusCode, HeaderMap, Vec<u8>)) -> (u32, u32) {
    let (status, headers, body) = got;
    assert_eq!(*status, StatusCode::OK, "{}", String::from_utf8_lossy(body));
    for (name, value) in [
        (header::CONTENT_TYPE, "image/png"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CONTENT_DISPOSITION, "inline"),
        (header::CACHE_CONTROL, "private, no-store"),
    ] {
        assert_eq!(
            headers.get(&name).and_then(|v| v.to_str().ok()),
            Some(value),
            "{name}"
        );
    }
    png_size(body)
}

/// `400` with this `errorCode`.
fn assert_error(got: &(StatusCode, HeaderMap, Value), code: &str) {
    assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.2);
    assert_eq!(error_code(&got.2), code, "{}", got.2);
}

/// `503` with `Retry-After: 5` and no body.
fn assert_busy(got: &(StatusCode, HeaderMap, Value)) {
    assert_eq!(got.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        got.1.get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()),
        Some("5")
    );
    assert_eq!(got.2, Value::Null, "a body");
}

async fn pages_of(e: &Env, id: EnvelopeId) -> Vec<PageRow> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx
        .pages(
            e.a.id,
            &e.admin_viewer(),
            id,
            1,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    rows
}

/// The document's working copy, if it has one.
async fn working_copy_of(e: &Env, id: EnvelopeId) -> Option<BlobId> {
    let mut tx = e.store.begin().await.unwrap();
    let preps = tx
        .document_preps(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    preps[0].working_blob_id
}

/// The cached image of page 1 of `rendered` at `width`.
async fn image_row(e: &Env, id: EnvelopeId, rendered: BlobId, width: u32) -> Option<PageImageRow> {
    page_image_row(e, id, rendered, 1, width).await
}

/// The cached image of `page` of `rendered` at `width`.
async fn page_image_row(
    e: &Env,
    id: EnvelopeId,
    rendered: BlobId,
    page: u32,
    width: u32,
) -> Option<PageImageRow> {
    let mut tx = e.store.begin().await.unwrap();
    let row = tx
        .page_image(
            e.a.id,
            &e.admin_viewer(),
            id,
            rendered,
            page,
            width,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    row
}

/// Caches `bytes` as the image of page 1 of `rendered`, `width` × `height`,
/// as a read would insert it. Returns the row.
async fn cache_fake_image(
    e: &Env,
    id: EnvelopeId,
    rendered: BlobId,
    (width, height): (u32, u32),
    bytes: &[u8],
) -> PageImageRow {
    let fake = e.api.blobs.put(&e.a, "image/png", bytes).await.unwrap();
    let row = PageImageRow {
        envelope_id: id,
        document_id: 1,
        rendered_blob_id: rendered,
        page: 1,
        width,
        height,
        blob_id: fake.id,
    };
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_blob_meta(&fake).await.unwrap();
    assert!(
        tx.insert_page_image_if_current(
            e.a.id,
            &e.admin_viewer(),
            id,
            &row,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    row
}

/// The first 24 bytes of a PNG whose header gives `width` × `height`.
fn png_header(width: u32, height: u32) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out
}

async fn original_of(e: &Env, id: EnvelopeId) -> BlobId {
    e.read_documents(id).await[0].blob_id
}

/// What the pages of a sent document are rendered from: its flattened copy.
async fn rendered_of(e: &Env, id: EnvelopeId) -> BlobId {
    let mut tx = e.store.begin().await.unwrap();
    let preps = tx
        .document_preps(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await;
    tx.rollback().await.unwrap();
    preps.unwrap()[0].working_blob_id.unwrap()
}

/// A renderer that runs every request in process, as `LocalRenderer` does,
/// and records it.
fn local_scripted() -> Arc<ScriptedRenderer> {
    ScriptedRenderer::new(|request| Ok(run_local(request)))
}

/// A renderer whose requests with a `Render` call get `answer`; every other
/// request runs in process.
fn renders_answer(
    answer: impl Fn() -> Result<RenderOutput, RenderError> + Send + Sync + 'static,
) -> Arc<ScriptedRenderer> {
    ScriptedRenderer::new(move |request| {
        if request
            .calls
            .iter()
            .any(|c| matches!(c, Call::Render { .. }))
        {
            answer()
        } else {
            Ok(run_local(request))
        }
    })
}

/// The environment whose page reads go to `renderer`. Its preparer stays
/// the worker's on the in-process `LocalRenderer` (`e.renderer`), which
/// `ApiState::new` built it with.
async fn env_reading(renderer: &Arc<ScriptedRenderer>) -> Env {
    let renderer: Arc<dyn Renderer> = renderer.clone();
    env_pdf_with(move |state| state.renderer = renderer).await
}

/// Work that gives the document 1 of `id` the working copy `bytes`, as a
/// preparation's write would, committed on the real store.
fn commit_working_copy(
    e: &Env,
    id: EnvelopeId,
    bytes: Vec<u8>,
) -> impl Future<Output = ()> + Send + 'static + use<> {
    let api = e.api.clone();
    let store = e.store.clone();
    let account = e.a.clone();
    let viewer = e.admin_viewer();
    async move {
        let meta = api
            .blobs
            .put(&account, "application/pdf", &bytes)
            .await
            .unwrap();
        let mut tx = store.begin().await.unwrap();
        let mut prep = tx
            .document_preps(
                account.id,
                &viewer,
                id,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap()
            .remove(0);
        tx.insert_blob_meta(&meta).await.unwrap();
        prep.working_blob_id = Some(meta.id);
        assert!(
            tx.set_document_prep(
                account.id,
                &viewer,
                id,
                &prep,
                signxline_store::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        tx.commit().await.unwrap();
    }
}

/// The `pageId` of the first page `GET …/documents` answers.
async fn documents_page_id(e: &Env, token: &str, id: EnvelopeId) -> Value {
    let (status, body) = e
        .on_envelope(
            ("Documents_GetDocuments", Method::GET),
            id,
            "/documents",
            token,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["envelopeDocuments"][0]["pages"][0]["pageId"].clone()
}

/// Takes `txt` documents on a draft; converts nothing.
struct TextAccepted;

#[async_trait]
impl Converter for TextAccepted {
    fn accepts(&self, file_extension: &str) -> bool {
        file_extension == "txt"
    }

    async fn convert(&self, _input: &ConvertInput, _max_bytes: u64) -> Result<Bytes, ConvertError> {
        Err(ConvertError::Status(500))
    }
}

// ------------------------------------------------------------- page_image

#[tokio::test]
async fn page_image_default() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    let got = image(&e, &token, id, "1", "").await;
    assert_eq!(assert_png(&got), (799, 1034));
}

#[tokio::test]
async fn page_image_widths() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    for (width, height) in [(480, 621), (960, 1242), (1600, 2071)] {
        let got = image(&e, &token, id, "1", &format!("?max_width={width}")).await;
        assert_eq!(assert_png(&got), (width, height), "max_width={width}");
    }
}

#[tokio::test]
async fn page_image_dpi_and_maxima() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    for (query, size) in [
        ("?dpi=1", (9, 11)),
        ("?dpi=310", (2635, 3410)),
        ("?max_width=500", (500, 647)),
        ("?max_height=500", (386, 500)),
    ] {
        let got = image_large(&e, &token, id, "1", query).await;
        assert_eq!(assert_png(&got), size, "{query}");
    }
    let giant = draft(
        &e,
        &token,
        &pdf(&[Page::empty([0.0, 0.0, 14400.0, 14400.0])]),
    )
    .await;
    let got = image_large(&e, &token, giant, "1", "").await;
    assert_eq!(assert_png(&got), (5656, 5656));
}

#[tokio::test]
async fn page_image_bad_parameters() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    for query in [
        "?dpi=0",
        "?dpi=311",
        "?dpi=x",
        "?max_width=0",
        "?max_height=-1",
    ] {
        let got = image_error(&e, &token, id, "1", query).await;
        assert_error(&got, BAD);
    }
}

#[tokio::test]
async fn page_image_not_found() {
    let e = env_pdf_with(|state| state.converter = Arc::new(TextAccepted)).await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    for page in ["2", "0"] {
        let got = image_error(&e, &token, id, page, "").await;
        assert_error(&got, NOT_FOUND);
    }
    for page in ["a", "-1", "1.5"] {
        let got = image_error(&e, &token, id, page, "").await;
        assert_error(&got, BAD);
    }

    // A draft's document that is not a PDF yet (spec §8.1).
    let text = json!({
        "status": "created",
        "documents": [{
            "documentId": "1",
            "name": "notes.txt",
            "documentBase64": STANDARD.encode(b"Hello, plain text."),
        }],
        "recipients": {"signers": [person(1, 1)]},
    });
    let text_id = e.create_envelope(&token, &text).await;
    e.renderer.clear();
    let blobs = e.blob_count();
    let got = image_error(&e, &token, text_id, "1", "").await;
    assert_error(&got, NOT_FOUND);
    assert!(e.renderer.requests().is_empty(), "a worker request");
    assert!(pages_of(&e, text_id).await.is_empty(), "a page list");
    assert_eq!(e.blob_count(), blobs, "an image cached");

    // A limit of the worker, and no free slot.
    let cpu = ScriptedRenderer::failing(RenderFailure::Cpu, 0);
    let e = env_reading(&cpu).await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    assert_error(&image_error(&e, &token, id, "1", "").await, NOT_FOUND);
    assert!(pages_of(&e, id).await.is_empty());

    let busy = ScriptedRenderer::failing(RenderFailure::Busy, 0);
    let e = env_reading(&busy).await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    assert_busy(&image_error(&e, &token, id, "1", "").await);
}

// ------------------------------------------------------------ pages errors

#[tokio::test]
async fn pages_errors() {
    // The `Open`-only request of a document without stored pages.
    let cpu = ScriptedRenderer::failing(RenderFailure::Cpu, 0);
    let e = env_reading(&cpu).await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    let got = pages(&e, &token, id, "").await;
    assert_error(&got, NOT_FOUND);
    assert!(got.2.get("pages").is_none());
    assert!(pages_of(&e, id).await.is_empty(), "a page list");
    let requests = cpu.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].calls, vec![Call::Open]);

    // No free slot for that `Open`-only request.
    let busy = ScriptedRenderer::failing(RenderFailure::Busy, 0);
    let e = env_reading(&busy).await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    assert_busy(&pages(&e, &token, id, "").await);
    assert!(pages_of(&e, id).await.is_empty(), "a page list");
    let requests = busy.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].calls, vec![Call::Open]);

    // On a prepared document of three pages: the window fails whole.
    let cases: Vec<(&str, Arc<ScriptedRenderer>)> = vec![
        (
            "a limit at the second render",
            renders_answer(|| {
                Err(RenderError {
                    at: 1,
                    failure: RenderFailure::Cpu,
                })
            }),
        ),
        (
            "the library refuses the first render",
            renders_answer(|| {
                Ok(RenderOutput {
                    replies: Vec::new(),
                    error: Some((0, PdfFailure::Malformed)),
                    window_ended: false,
                })
            }),
        ),
    ];
    for (what, renderer) in cases {
        let e = env_reading(&renderer).await;
        let token = e.token_a(&e.sender_a).await;
        let id = sent(&e, &token, &empty_pages(3, LETTER)).await;
        assert_eq!(pages_of(&e, id).await.len(), 3, "{what}");
        let got = pages(&e, &token, id, "").await;
        assert_error(&got, NOT_FOUND);
        assert!(got.2.get("pages").is_none(), "{what}: a page answered");
        assert_eq!(renderer.requests().len(), 1, "{what}");
    }

    let busy = renders_answer(|| {
        Err(RenderError {
            at: 0,
            failure: RenderFailure::Busy,
        })
    });
    let e = env_reading(&busy).await;
    let token = e.token_a(&e.sender_a).await;
    let id = sent(&e, &token, &empty_pages(3, LETTER)).await;
    assert_busy(&pages(&e, &token, id, "").await);

    let protocol = renders_answer(|| {
        Err(RenderError {
            at: 0,
            failure: RenderFailure::Protocol,
        })
    });
    let e = env_reading(&protocol).await;
    let token = e.token_a(&e.sender_a).await;
    let id = sent(&e, &token, &empty_pages(3, LETTER)).await;
    let got = pages(&e, &token, id, "").await;
    assert_eq!(got.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(got.2, Value::Null, "a body");
}

// ------------------------------------------------------- the page list

#[tokio::test]
async fn page_image_on_a_draft_before_preparation() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    let version = e.read_envelope(id).await.version;
    let events = e.audit_records(id).await.len();
    assert!(pages_of(&e, id).await.is_empty());

    let got = image(&e, &token, id, "1", "").await;
    assert_eq!(assert_png(&got), (799, 1034));
    let stored: Vec<(u32, f64, f64)> = pages_of(&e, id)
        .await
        .iter()
        .map(|p| (p.page, p.width, p.height))
        .collect();
    assert_eq!(stored, vec![(1, 612.0, 792.0)]);
    let row = image_row(&e, id, original_of(&e, id).await, 799)
        .await
        .unwrap();
    assert_eq!(row.height, 1034);
    let meta = e.read_blob_meta(row.blob_id).await.unwrap();
    assert_eq!(meta.content_type, "image/png");
    let cached = e.api.blobs.get(&e.a, &meta).await.unwrap();
    assert_eq!(cached, got.2);
    assert_eq!(e.read_envelope(id).await.version, version);
    assert_eq!(e.audit_records(id).await.len(), events);
}

#[tokio::test]
async fn page_ids_stable_before_preparation() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    let got = pages(&e, &token, id, "").await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.2);
    let page_id = got.2["pages"][0]["pageId"].clone();
    assert!(page_id.as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(documents_page_id(&e, &token, id).await, page_id);

    let results = e.run_jobs().await;
    assert!(!results.is_empty());
    assert!(results.iter().all(Result::is_ok), "{results:?}");
    let again = pages(&e, &token, id, "").await;
    assert_eq!(again.0, StatusCode::OK, "{}", again.2);
    assert_eq!(again.2["pages"][0]["pageId"], page_id);
    assert_eq!(documents_page_id(&e, &token, id).await, page_id);
    let (status, envelope) = e
        .on_envelope(
            ("Envelopes_GetEnvelope", Method::GET),
            id,
            "?include=documents",
            &token,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    assert_eq!(
        envelope["envelopeDocuments"][0]["pages"][0]["pageId"],
        page_id
    );
}

#[tokio::test]
async fn read_retries_once_on_a_new_blob() {
    // The working copy is committed while the read's `Open` runs.
    let renderer = local_scripted();
    let e = env_reading(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    let original = original_of(&e, id).await;
    let copy = pdf(&[Page::empty(A4)]);
    renderer.before_next(commit_working_copy(&e, id, copy.clone()));
    let got = image(&e, &token, id, "1", "").await;
    assert_eq!(
        assert_png(&got),
        (777, 1099),
        "not the working copy's image"
    );
    let requests = renderer.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].document.to_vec(), letter_hello());
    assert_eq!(requests[1].document.to_vec(), copy);
    for request in &requests {
        assert_eq!(request.calls[0], Call::Open);
    }
    // Nothing stored for the old blob: the list is the working copy's (A4,
    // as the library reads its box).
    let stored = pages_of(&e, id).await;
    assert_eq!(stored.len(), 1);
    assert!((stored[0].width - A4[2]).abs() < 0.01, "{stored:?}");
    assert!((stored[0].height - A4[3]).abs() < 0.01, "{stored:?}");
    assert!(image_row(&e, id, original, 799).await.is_none());
    let working = working_copy_of(&e, id).await.unwrap();
    assert!(image_row(&e, id, working, 777).await.is_some());

    // The blob changes during both attempts.
    let renderer = local_scripted();
    let e = env_reading(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    let original = original_of(&e, id).await;
    let blobs = e.blob_count();
    let second = commit_working_copy(&e, id, two_pages());
    let first = commit_working_copy(&e, id, pdf(&[Page::empty(A4)]));
    let chained = renderer.clone();
    renderer.before_next(async move {
        first.await;
        chained.before_next(second);
    });
    let got = image_error(&e, &token, id, "1", "").await;
    assert_error(&got, NOT_FOUND);
    assert_eq!(renderer.requests().len(), 2);
    assert!(pages_of(&e, id).await.is_empty(), "a page list");
    // No image row and no image object: the two working copies alone were
    // added.
    let working = working_copy_of(&e, id).await.unwrap();
    for (blob, width) in [(original, 799), (working, 799), (working, 777)] {
        assert!(image_row(&e, id, blob, width).await.is_none(), "{width}");
    }
    assert_eq!(e.blob_count(), blobs + 2);
}

#[tokio::test]
async fn read_takes_a_list_stored_meanwhile() {
    let renderer = local_scripted();
    let e = env_reading(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    let second: Arc<Mutex<Option<Value>>> = Arc::default();
    let (app, path, bearer, slot) = (
        e.app.clone(),
        pages_path(&e, id, ""),
        format!("Bearer {token}"),
        second.clone(),
    );
    renderer.before_next(async move {
        let request = Request::builder()
            .method(Method::GET)
            .uri(path)
            .header(header::HOST, REST_HOST)
            .header(header::AUTHORIZATION, bearer)
            .body(Body::empty())
            .unwrap();
        let res = app.oneshot(request).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
        *slot.lock().unwrap() = Some(serde_json::from_slice(&bytes).unwrap());
    });
    let got = pages(&e, &token, id, "").await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.2);
    let second = second.lock().unwrap().take().expect("the second read ran");
    let stored = pages_of(&e, id).await;
    assert_eq!(stored.len(), 1);
    let stored_id = stored[0].page_id.to_string();
    assert_eq!(second["pages"][0]["pageId"], stored_id.as_str());
    assert_eq!(got.2["pages"][0]["pageId"], stored_id.as_str());
    // One `Open` per read: the first read's insert found the list.
    let calls: Vec<Vec<Call>> = renderer.requests().into_iter().map(|r| r.calls).collect();
    assert_eq!(calls.len(), 4, "{calls:?}");
    assert_eq!(calls[0], vec![Call::Open]);
    assert_eq!(calls[1], vec![Call::Open]);
    for window in &calls[2..] {
        assert!(
            window.iter().all(|c| matches!(c, Call::Render { .. })),
            "{window:?}"
        );
    }
}

#[tokio::test]
async fn pre_plan_sent_envelope_gets_pages_on_read() {
    // `env()` keeps Plan 1.3's preparer: a send stores no pages.
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = sent(&e, &token, &letter_hello()).await;
    assert!(pages_of(&e, id).await.is_empty());
    let got = image(&e, &token, id, "1", "").await;
    assert_eq!(assert_png(&got), (799, 1034));
    let page_id = documents_page_id(&e, &token, id).await;
    assert!(page_id.as_str().is_some_and(|s| !s.is_empty()));
    let listed = pages(&e, &token, id, "").await;
    assert_eq!(listed.0, StatusCode::OK, "{}", listed.2);
    assert_eq!(listed.2["pages"][0]["pageId"], page_id);
}

#[tokio::test]
async fn a4_image_from_stored_sizes() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = sent(&e, &token, &pdf(&[Page::empty(A4)])).await;
    assert_eq!(pages_of(&e, id).await.len(), 1);
    let locks = || {
        e.faults
            .envelope_locks
            .load(std::sync::atomic::Ordering::SeqCst)
    };
    let before = locks();
    e.renderer.clear();
    let got = image(&e, &token, id, "1", "").await;
    assert_eq!(assert_png(&got), (777, 1099));
    let got = image(&e, &token, id, "1", "?max_width=960").await;
    assert_eq!(assert_png(&got), (960, 1358));
    assert_eq!(locks(), before);
    let requests = e.renderer.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert!(!request.calls.contains(&Call::Open), "{request:?}");
        assert_eq!(request.page_sizes, Some(1));
        assert_eq!(request.slot, Slot::Image);
        assert_eq!(request.kind, RenderKind::Image);
    }
}

// ------------------------------------------------------------------ cache

#[tokio::test]
async fn cache_hit_skips_worker() {
    let renderer = local_scripted();
    let e = env_reading(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    let first = image(&e, &token, id, "1", "?max_width=960").await;
    assert_eq!(assert_png(&first), (960, 1242));
    let second = image(&e, &token, id, "1", "?max_width=960").await;
    assert_eq!(assert_png(&second), (960, 1242));
    assert_eq!(first.2, second.2);
    assert_eq!(renderer.requests().len(), 1);
    assert_eq!(renderer.cache_reports(), vec![false, true]);

    // `dpi=100` is not cached: each request renders, and no row is made.
    for _ in 0..2 {
        let got = image(&e, &token, id, "1", "?dpi=100").await;
        assert_eq!(assert_png(&got), (850, 1100));
    }
    assert_eq!(renderer.requests().len(), 3);
    assert_eq!(renderer.cache_reports(), vec![false, true]);
    assert!(
        image_row(&e, id, original_of(&e, id).await, 850)
            .await
            .is_none()
    );
}

#[tokio::test]
async fn cache_height_mismatch_is_a_miss() {
    let renderer = local_scripted();
    let e = env_reading(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let id = sent(&e, &token, &letter_hello()).await;
    let rendered = rendered_of(&e, id).await;
    let fake = e
        .api
        .blobs
        .put(&e.a, "image/png", b"not-the-planned-image")
        .await
        .unwrap();
    let row = PageImageRow {
        envelope_id: id,
        document_id: 1,
        rendered_blob_id: rendered,
        page: 1,
        width: 960,
        height: 999,
        blob_id: fake.id,
    };
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_blob_meta(&fake).await.unwrap();
    assert!(
        tx.insert_page_image_if_current(
            e.a.id,
            &e.admin_viewer(),
            id,
            &row,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();

    let got = image(&e, &token, id, "1", "?max_width=960").await;
    assert_eq!(assert_png(&got), (960, 1242));
    assert_eq!(renderer.requests().len(), 1);
    assert_eq!(renderer.cache_reports(), vec![false]);
    // Its result is not inserted: the row is the one that was there.
    assert_eq!(image_row(&e, id, rendered, 960).await, Some(row));
}

#[tokio::test]
async fn cache_png_of_wrong_size_is_a_miss() {
    // A row of the planned size whose object is a PNG of another size, or
    // no PNG at all: rendered again, not served, and nothing inserted.
    let wrong_size = png_header(100, 129);
    for fake in [wrong_size.as_slice(), b"not-a-real-png".as_slice()] {
        let renderer = local_scripted();
        let e = env_reading(&renderer).await;
        let token = e.token_a(&e.sender_a).await;
        let id = sent(&e, &token, &letter_hello()).await;
        let rendered = rendered_of(&e, id).await;
        let row = cache_fake_image(&e, id, rendered, (960, 1242), fake).await;

        let got = image(&e, &token, id, "1", "?max_width=960").await;
        assert_eq!(assert_png(&got), (960, 1242));
        assert_ne!(got.2, fake, "the cached object was served");
        assert_eq!(renderer.requests().len(), 1);
        assert_eq!(renderer.cache_reports(), vec![false]);
        assert_eq!(image_row(&e, id, rendered, 960).await, Some(row));
    }
}

#[tokio::test]
async fn cache_key_holds_the_page() {
    // Two pages of the same box and different content, with stored pages.
    let renderer = local_scripted();
    let e = env_reading(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let file = pdf(&[Page::with_text("one"), Page::with_text("two")]);
    let id = sent(&e, &token, &file).await;
    assert_eq!(pages_of(&e, id).await.len(), 2);
    let rendered = rendered_of(&e, id).await;

    let one = image(&e, &token, id, "1", "?max_width=960").await;
    assert_eq!(assert_png(&one), (960, 1242));
    let two = image(&e, &token, id, "2", "?max_width=960").await;
    assert_eq!(assert_png(&two), (960, 1242));
    assert_eq!(renderer.requests().len(), 2);
    assert_ne!(one.2, two.2, "the two pages gave the same image");
    let row_one = page_image_row(&e, id, rendered, 1, 960).await.unwrap();
    let row_two = page_image_row(&e, id, rendered, 2, 960).await.unwrap();
    assert_eq!((row_one.page, row_two.page), (1, 2));
    assert_ne!(row_one.blob_id, row_two.blob_id);

    // Page 2 again: from the cache, and page 2's image.
    let again = image(&e, &token, id, "2", "?max_width=960").await;
    assert_eq!(assert_png(&again), (960, 1242));
    assert_eq!(renderer.requests().len(), 2, "a third worker request");
    assert_eq!(again.2, two.2);
    assert_eq!(renderer.cache_reports(), vec![false, false, true]);
}

#[tokio::test]
async fn no_stale_image_after_working_copy() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut doc = common::inline_doc(1, &form_pdf());
    doc["transformPdfFields"] = json!("true");
    let definition = json!({
        "status": "created",
        "documents": [doc],
        "recipients": {"signers": [person(1, 1)]},
    });
    let id = e.create_envelope(&token, &definition).await;
    let original = original_of(&e, id).await;
    assert_png(&image(&e, &token, id, "1", "").await);
    let old = image_row(&e, id, original, 799).await.unwrap();
    let old_meta = e.read_blob_meta(old.blob_id).await.unwrap();

    let results = e.run_jobs().await;
    assert!(results.iter().all(Result::is_ok), "{results:?}");
    let working = working_copy_of(&e, id).await.expect("a working copy");
    assert!(image_row(&e, id, original, 799).await.is_none());
    assert!(e.read_blob_meta(old.blob_id).await.is_none());
    assert!(!e.blob_dir.join(&old_meta.storage_key).exists());

    e.renderer.clear();
    assert_png(&image(&e, &token, id, "1", "").await);
    let requests = e.renderer.requests();
    assert_eq!(requests.len(), 1);
    let working_meta = e.read_blob_meta(working).await.unwrap();
    let working_bytes = e.api.blobs.get(&e.a, &working_meta).await.unwrap();
    assert_eq!(requests[0].document.to_vec(), working_bytes);
    assert!(image_row(&e, id, working, 799).await.is_some());
}

#[tokio::test]
async fn no_stale_image_after_replace() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    let original = original_of(&e, id).await;
    assert_eq!(
        assert_png(&image(&e, &token, id, "1", "").await),
        (799, 1034)
    );
    let old = image_row(&e, id, original, 799).await.unwrap();
    let old_meta = e.read_blob_meta(old.blob_id).await.unwrap();

    let headers = [(header::CONTENT_TYPE, "application/pdf")];
    let (status, body) = e
        .put_binary(&token, id, "1", &headers, pdf(&[Page::empty(A4)]))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(image_row(&e, id, original, 799).await.is_none());
    assert!(e.read_blob_meta(old.blob_id).await.is_none());
    assert!(!e.blob_dir.join(&old_meta.storage_key).exists());
    assert_eq!(
        assert_png(&image(&e, &token, id, "1", "").await),
        (777, 1099)
    );
}

#[tokio::test]
async fn render_racing_preparation_inserts_nothing() {
    let renderer = local_scripted();
    let e = env_reading(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    let results = e.run_jobs().await;
    assert!(results.iter().all(Result::is_ok), "{results:?}");
    assert_eq!(pages_of(&e, id).await.len(), 1);
    let original = original_of(&e, id).await;
    let blobs = e.blob_count();
    renderer.before_next(commit_working_copy(&e, id, letter_hello()));
    let got = image(&e, &token, id, "1", "?max_width=960").await;
    assert_eq!(assert_png(&got), (960, 1242));
    assert_eq!(renderer.requests().len(), 1);
    let working = working_copy_of(&e, id).await.unwrap();
    assert!(image_row(&e, id, original, 960).await.is_none());
    assert!(image_row(&e, id, working, 960).await.is_none());
    // The working copy's object alone was added: no image is left.
    assert_eq!(e.blob_count(), blobs + 1);
}

// ----------------------------------------------------------------- pages

/// The pages of an answer.
fn listed(body: &Value) -> &Vec<Value> {
    body["pages"].as_array().expect("pages")
}

#[tokio::test]
async fn pages_window_uses_stored_list() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = sent(&e, &token, &empty_pages(3, LETTER)).await;
    e.renderer.clear();
    let got = pages(&e, &token, id, "").await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.2);
    assert_eq!(listed(&got.2).len(), 3);
    let requests = e.renderer.requests();
    assert_eq!(requests.len(), 1);
    let window = &requests[0];
    assert_eq!(window.kind, RenderKind::Pages);
    assert_eq!(window.slot, Slot::Image);
    assert_eq!(window.page_sizes, Some(3));
    assert_eq!(window.window_budget, Some(WINDOW_BUDGET));
    assert_eq!(window.calls.len(), 3);
    assert!(!window.calls.contains(&Call::Open));

    e.renderer.clear();
    let got = pages(&e, &token, id, "?start_position=3").await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.2);
    assert!(listed(&got.2).is_empty());
    assert!(e.renderer.requests().is_empty());

    // A document without stored pages: an `Open`-only request first.
    let id = draft(&e, &token, &empty_pages(3, LETTER)).await;
    e.renderer.clear();
    let got = pages(&e, &token, id, "").await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.2);
    let requests = e.renderer.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].calls, vec![Call::Open]);
    assert_eq!(requests[0].slot, Slot::Image);
    assert_eq!(requests[1].calls.len(), 3);
    assert!(!requests[1].calls.contains(&Call::Open));
}

#[tokio::test]
async fn pages_window_default() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    let got = pages(&e, &token, id, "").await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.2);
    assert_eq!(got.1[header::CACHE_CONTROL], "private, no-store");
    assert_eq!(got.1[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    let body = &got.2;
    let entries = listed(body);
    assert_eq!(entries.len(), 1);
    let page = &entries[0];
    let page_id = page["pageId"].as_str().unwrap();
    assert!(page_id.parse::<uuid::Uuid>().is_ok(), "{page_id}");
    assert_eq!(
        documents_page_id(&e, &token, id).await.as_str(),
        Some(page_id)
    );
    assert_eq!(page["sequence"], "1");
    assert_eq!(page["width"], "799");
    assert_eq!(page["height"], "1034");
    assert_eq!(page["dpi"], "94");
    assert_eq!(page["mimeType"], "image/png");
    let png = STANDARD
        .decode(page["imageBytes"].as_str().unwrap())
        .unwrap();
    assert_eq!(png_size(&png), (799, 1034));
    assert_eq!(body["startPosition"], "0");
    assert_eq!(body["endPosition"], "0");
    assert_eq!(body["resultSetSize"], "1");
    assert_eq!(body["totalSetSize"], "1");
    assert!(body.get("nextUri").is_none());
    assert!(body.get("previousUri").is_none());
}

#[tokio::test]
async fn pages_window_paging() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &empty_pages(12, LETTER)).await;
    let sequences = |body: &Value| -> Vec<String> {
        listed(body)
            .iter()
            .map(|p| p["sequence"].as_str().unwrap().to_owned())
            .collect()
    };
    let got = pages(&e, &token, id, "").await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.2);
    let want: Vec<String> = (1..=10).map(|n: u32| n.to_string()).collect();
    assert_eq!(sequences(&got.2), want);
    assert_eq!(got.2["startPosition"], "0");
    assert_eq!(got.2["endPosition"], "9");
    assert_eq!(got.2["resultSetSize"], "10");
    assert_eq!(got.2["totalSetSize"], "12");
    assert_eq!(
        got.2["nextUri"],
        format!("/envelopes/{id}/documents/1/pages?start_position=10&count=10")
    );
    assert!(got.2.get("previousUri").is_none());

    let got = pages(&e, &token, id, "?start_position=10").await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.2);
    assert_eq!(sequences(&got.2), vec!["11", "12"]);
    assert_eq!(got.2["startPosition"], "10");
    assert_eq!(got.2["endPosition"], "11");
    assert_eq!(got.2["totalSetSize"], "12");
    assert_eq!(
        got.2["previousUri"],
        format!("/envelopes/{id}/documents/1/pages?start_position=0&count=10")
    );
    assert!(got.2.get("nextUri").is_none());

    for query in ["?count=11", "?count=0", "?start_position=thumbnail"] {
        assert_error(&pages(&e, &token, id, query).await, BAD);
    }
    let got = pages(&e, &token, id, "?start_position=12").await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.2);
    assert!(listed(&got.2).is_empty());
    assert_eq!(got.2["resultSetSize"], "0");
}

#[tokio::test]
async fn pages_dpi_lowered() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;
    let got = pages(&e, &token, id, "?dpi=310").await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.2);
    let page = &listed(&got.2)[0];
    assert_eq!(page["width"], "1600");
    assert_eq!(page["height"], "2071");
    assert_eq!(page["dpi"], "188");
}

/// Three Letter pages that each draw the one image XObject of 1600 × 2071
/// pixels of noise, stored once: each page's image at `dpi=310` within the
/// list's caps is about 9.9 MB of PNG, the file about 9.9 MB. The test
/// writer stores an XObject once per page, so this file is written here.
fn shared_noise_pdf() -> Vec<u8> {
    let (width, height) = (1600usize, 2071usize);
    let data = noise(7, width * height * 3);
    let stream = |entries: &str, data: &[u8]| {
        let mut body = format!("<<{entries} /Length {}>>\nstream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        body
    };
    let page = b"<</Type/Page /Parent 2 0 R /MediaBox [0 0 612 792] \
        /Resources <</XObject <</Im0 3 0 R>>>> /Contents 4 0 R>>"
        .to_vec();
    let objects = [
        b"<</Type/Catalog /Pages 2 0 R>>".to_vec(),
        b"<</Type/Pages /Count 3 /Kids [5 0 R 6 0 R 7 0 R]>>".to_vec(),
        stream(
            &format!(
                "/Type/XObject /Subtype/Image /Width {width} /Height {height} \
                 /ColorSpace /DeviceRGB /BitsPerComponent 8"
            ),
            &data,
        ),
        stream("", b"q 612 0 0 792 0 0 cm /Im0 Do Q"),
        page.clone(),
        page.clone(),
        page,
    ];
    let mut out = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    let size = objects.len() + 1;
    let mut table = format!("xref\n0 {size}\n0000000000 65535 f \n");
    for offset in offsets {
        table.push_str(&format!("{offset:010} 00000 n \n"));
    }
    table.push_str(&format!(
        "trailer\n<</Size {size} /Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n"
    ));
    out.extend_from_slice(table.as_bytes());
    out
}

#[tokio::test]
async fn pages_budget_ends_window() {
    let file = shared_noise_pdf();
    // Each page's PNG as the window's rule renders it, measured first.
    let rule = ImageRule {
        dpi: Some(310),
        list_caps: true,
        ..ImageRule::default()
    };
    let measured = run_local(&RenderRequest {
        kind: RenderKind::Pages,
        slot: Slot::Image,
        document: Bytes::from(file.clone()),
        page_sizes: None,
        calls: vec![
            Call::Open,
            Call::Render { page: 1, rule },
            Call::Render { page: 2, rule },
            Call::Render { page: 3, rule },
        ],
        window_budget: None,
    });
    assert_eq!(measured.error, None);
    let sizes: Vec<u64> = measured
        .replies
        .iter()
        .filter_map(|r| match r {
            Reply::Image { png, .. } => Some(png.len() as u64),
            _ => None,
        })
        .collect();
    assert_eq!(sizes.len(), 3);
    let expected = window_end(&sizes, WINDOW_BUDGET);
    assert!(expected < 3, "the file is wrong: {sizes:?}");

    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &file).await;
    let path = pages_path(&e, id, "?dpi=310");
    let (status, _, body) = e
        .call_large(PAGES_OP, Method::GET, &path, Some(&token), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let entries = listed(&body);
    assert_eq!(entries.len(), expected);
    assert_eq!(body["endPosition"], (expected - 1).to_string());
    assert_eq!(
        body["nextUri"],
        format!("/envelopes/{id}/documents/1/pages?start_position={expected}&count=10")
    );
    let decoded: usize = entries
        .iter()
        .map(|p| {
            STANDARD
                .decode(p["imageBytes"].as_str().unwrap())
                .unwrap()
                .len()
        })
        .sum();
    assert!(decoded as u64 <= WINDOW_BUDGET, "{decoded}");
    let body_len = serde_json::to_vec(&body).unwrap().len();
    assert!(body_len <= 23_592_960, "{body_len}");
}

/// The signing pages, which have no caller, get the same images from the same
/// cache, and the page sizes.
#[tokio::test]
async fn pages_without_a_caller() {
    let renderer = local_scripted();
    let e = env_reading(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let id = draft(&e, &token, &letter_hello()).await;

    // Nothing is stored yet: the list is made once, and kept.
    for _ in 0..2 {
        let pages = page_list_of(
            &e.api,
            &e.a,
            signxline_api::pages::PageScope::full_account_view(id),
            1,
        )
        .await
        .unwrap();
        let sizes: Vec<_> = pages
            .iter()
            .map(|p| (p.number, p.width, p.height))
            .collect();
        assert_eq!(sizes, [(1, 612.0, 792.0)]);
        assert_eq!(renderer.requests().len(), 1);
    }
    let of_api = image(&e, &token, id, "1", "?max_width=960").await;
    let got = page_image_of(
        &e.api,
        &e.a,
        signxline_api::pages::PageScope::full_account_view(id),
        1,
        1,
        960,
    )
    .await
    .unwrap();
    let (parts, body) = got.into_parts();
    let png = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let got = (parts.status, parts.headers, png.to_vec());
    assert_eq!(assert_png(&got), (960, 1242));
    assert_eq!(got.2, of_api.2);
    assert_eq!(renderer.cache_reports(), vec![false, true]);

    // Another width, page or document, and another account's envelope.
    let asked = [
        (&e.a, id, 1, 1, 961, "INVALID_REQUEST_PARAMETER"),
        (&e.a, id, 1, 2, 960, "PAGE_IMAGE_NOT_FOUND"),
        (&e.a, id, 1, 0, 960, "PAGE_IMAGE_NOT_FOUND"),
        (&e.a, id, 2, 1, 960, "DOCUMENT_DOES_NOT_EXIST"),
        (&e.b, id, 1, 1, 960, "ENVELOPE_DOES_NOT_EXIST"),
    ];
    for (account, id, document, page, width, code) in asked {
        let got = page_image_of(
            &e.api,
            account,
            signxline_api::pages::PageScope::full_account_view(id),
            document,
            page,
            width,
        )
        .await;
        let Err(Failed::Api(error)) = got else {
            panic!("{code}: {got:?}");
        };
        assert_eq!(error.code(), code);
    }
    let Err(Failed::Api(error)) = page_list_of(
        &e.api,
        &e.b,
        signxline_api::pages::PageScope::full_account_view(id),
        1,
    )
    .await
    else {
        panic!("another account's envelope");
    };
    assert_eq!(error.code(), "ENVELOPE_DOES_NOT_EXIST");
}
