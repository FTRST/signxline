//! The preparer and the send (Plan 1.4b Task 9c; spec §6, §7, §9.1, §11):
//! pages, anchor tabs, the fixed-tab check, the transform and its working
//! copy, the error mapping by the call in flight, the completeness check
//! before any write, the `prepare` audit event and the draft's prepare job;
//! and the tabs of recipients added or changed after the send (Task 9d).
//! The tests read real PDFs of the test writer through the in-process
//! `LocalRenderer` (`env_pdf()`), or answer with a `ScriptedRenderer`.

mod common;
use common::on_postgres;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::{HeaderMap, Method, StatusCode, header};
use common::pdf::{
    Doc, Page, choice_field, form_pdf, hidden_text, letter_hello, many_x, pdf, radio_group,
    signed_form, text_field, two_pages,
};
use common::renderer::{LocalRenderer, ScriptedRenderer, empty_output, run_local};
use common::{
    Env, TEST_BUILD, account_path, assert_code, change_row, env, env_built, env_full, env_pdf,
    env_pdf_with, error_code, inline_doc, item_code, person,
};
use serde_json::{Value, json};
use signxline_api::jobs::{
    JobFailure, PREPARE_KIND, PURGE_KIND, draft_retention, prepare_job, purge,
};
use signxline_api::prepare::{DocumentWork, PrepareMode, PrepareWork, WorkerPreparer};
use signxline_api::render::{
    Call, FileJob, PdfFailure, RenderError, RenderFailure, RenderOutput, RenderRequest, Renderer,
    Reply, Slot, Space, send_account, waiting_for_slot,
};
use signxline_api::{ApiConfig, BuildId, PreparedInput, Preparer};
use signxline_convert::{ConvertError, ConvertInput, Converter};
use signxline_core::envelope::{EnvelopeStatus, RecipientStatus};
use signxline_core::geometry::{PageBox, round_px};
use signxline_core::tabs::TabType;
use signxline_core::tabs::transform::RecipientRef;
use signxline_core::{AccountId, BlobId, EnvelopeId, PageId};
use signxline_pdf::{AnchorMatch, AnchorQuery};
use signxline_store::{
    AnchorSourceRow, BlobMeta, Builtin, DocumentPrepRow, InsertPages, PageImageRow, PageRow,
    SourceState, TabFilter, TabKind, TabOrigin, TabRow,
};
use tokio::sync::Semaphore;

const BAD: &str = "INVALID_REQUEST_PARAMETER";
/// A value only the test sends, so that finding it means it leaked.
const MARKER: &str = "MARKER-9c-5e1";

common::on_both_databases! {
    a_form_field_of_a_type_that_is_off,
    a_type_turned_on_during_the_job,
}

// ----------------------------------------------------------------- helpers

/// `POST /envelopes` with `definition`.
async fn create(e: &Env, token: &str, definition: &Value) -> (StatusCode, Value) {
    let path = account_path(e.a.id, "/envelopes");
    let (status, _, body) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &path,
            Some(token),
            Some(definition),
        )
        .await;
    (status, body)
}

/// The envelope ID of a `201` answer.
fn created_id(got: &(StatusCode, Value)) -> EnvelopeId {
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
    got.1["envelopeId"].as_str().unwrap().parse().unwrap()
}

/// `PUT /envelopes/{id}` with `status=sent`.
async fn send(e: &Env, token: &str, id: EnvelopeId) -> (StatusCode, Value) {
    let body = json!({"status": "sent"});
    e.on_envelope(
        ("Envelopes_PutEnvelope", Method::PUT),
        id,
        "",
        token,
        Some(&body),
    )
    .await
}

/// A document with `transformPdfFields`.
fn transformed(id: u32, bytes: &[u8]) -> Value {
    let mut doc = inline_doc(id, bytes);
    doc["transformPdfFields"] = json!("true");
    doc
}

/// A definition with these documents, signer 1 holding `tabs`, and signer 2.
fn definition(status: &str, documents: Vec<Value>, tabs: Value) -> Value {
    let mut one = person(1, 1);
    one["tabs"] = tabs;
    json!({
        "status": status,
        "documents": documents,
        "recipients": {"signers": [one, person(2, 1)]},
    })
}

/// A fixed tab on page 1 of document 1.
fn fixed(x: &str, y: &str) -> Value {
    json!({"documentId": "1", "pageNumber": "1", "xPosition": x, "yPosition": y})
}

async fn tabs_of(e: &Env, id: EnvelopeId) -> Vec<TabRow> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx
        .tabs(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
            &TabFilter::default(),
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    rows
}

async fn sources_of(e: &Env, id: EnvelopeId) -> Vec<AnchorSourceRow> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx
        .anchor_sources(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    rows
}

async fn preps_of(e: &Env, id: EnvelopeId) -> Vec<DocumentPrepRow> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx
        .document_preps(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    rows
}

async fn pages_of(e: &Env, id: EnvelopeId, document_id: u32) -> Vec<PageRow> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx
        .pages(
            e.a.id,
            &e.admin_viewer(),
            id,
            document_id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    rows
}

async fn actions(e: &Env, id: EnvelopeId) -> Vec<String> {
    e.audit_records(id)
        .await
        .into_iter()
        .map(|r| r.action)
        .collect()
}

/// The tabs of this origin.
fn with_origin(tabs: &[TabRow], origin: TabOrigin) -> Vec<TabRow> {
    tabs.iter()
        .filter(|t| t.origin == origin)
        .cloned()
        .collect()
}

/// The tabs placed from anchors.
fn anchored(tabs: &[TabRow]) -> Vec<TabRow> {
    tabs.iter()
        .filter(|t| matches!(t.origin, TabOrigin::Anchor { .. }))
        .cloned()
        .collect()
}

/// The boxes `signxline_pdf` finds for `text` in `bytes`.
fn boxes(bytes: &[u8], text: &str) -> Vec<AnchorMatch> {
    let doc = signxline_pdf::Document::open(bytes.to_vec()).unwrap();
    doc.find_anchors(&[AnchorQuery::new(text)])
        .unwrap()
        .remove(0)
}

/// The stored bytes of a blob of account A.
async fn blob_bytes(e: &Env, meta: &BlobMeta) -> Vec<u8> {
    e.api.blobs.get(&e.a, meta).await.unwrap()
}

/// The message of an error body.
fn message(body: &Value) -> &str {
    body["message"].as_str().unwrap_or("")
}

/// A Letter page box.
fn letter_box() -> PageBox {
    PageBox {
        number: 1,
        width: 612.0,
        height: 792.0,
        rotation: 0,
    }
}

/// What a document of one Letter page without fields answers.
fn ok_reply(call: &Call) -> Result<Reply, PdfFailure> {
    match call {
        Call::Open => Ok(Reply::Pages(vec![letter_box()])),
        Call::HasSignatures => Ok(Reply::Signed(false)),
        Call::FormFields { .. } => Ok(Reply::Fields(Vec::new())),
        Call::RemoveFormFields => Ok(Reply::Unchanged),
        Call::FindAnchors { queries, .. } => Ok(Reply::Matches(vec![Vec::new(); queries.len()])),
        Call::StampCheck { .. } => Ok(Reply::Stamped),
        Call::Signature => unreachable!("no adoption here"),
        Call::Text => Ok(Reply::Text(vec![String::new()])),
        Call::Render { .. } => Err(PdfFailure::Internal),
    }
}

/// The environment whose preparer is the worker's on `renderer`.
async fn scripted_env(renderer: &Arc<ScriptedRenderer>) -> Env {
    let renderer: Arc<dyn Renderer> = renderer.clone();
    let preparer = WorkerPreparer::new(renderer, BuildId::new(TEST_BUILD));
    env_full(ApiConfig::default(), Some(Arc::new(preparer))).await
}

// ------------------------------------------------------------------- pages

#[tokio::test]
async fn send_prepares_pages() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let got = create(
        &e,
        &token,
        &definition("sent", vec![inline_doc(1, &two_pages())], json!({})),
    )
    .await;
    let id = created_id(&got);
    assert_eq!(got.1["status"], "sent");
    let pages: Vec<(u32, f64, f64, u16)> = pages_of(&e, id, 1)
        .await
        .iter()
        .map(|p| (p.page, p.width, p.height, p.rotation))
        .collect();
    assert_eq!(pages, vec![(1, 612.0, 792.0, 0), (2, 792.0, 612.0, 90)]);
    let prep = &preps_of(&e, id).await[0];
    assert_eq!(prep.prepared_build.as_deref(), Some(TEST_BUILD));
    assert_eq!(prep.page_count, Some(2));
    assert!(prep.working_blob_id.is_some());
    assert_eq!(actions(&e, id).await, vec!["create", "prepare", "send"]);
    let prepare = &e.audit_records(id).await[1];
    assert_eq!(prepare.details["document_ids"], "1");
    // The create's one write: no compare-and-set ran.
    assert_eq!(e.read_envelope(id).await.version, 1);
}

#[tokio::test]
async fn documents_answer_pages() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = created_id(
        &create(
            &e,
            &token,
            &definition("sent", vec![inline_doc(1, &two_pages())], json!({})),
        )
        .await,
    );
    let first = document_pages(&e, &token, id).await;
    let pages = first.as_array().unwrap();
    assert_eq!(pages.len(), 2);
    for (page, (sequence, width, height)) in
        pages.iter().zip([("1", "612", "792"), ("2", "792", "612")])
    {
        assert_eq!(page["sequence"], sequence);
        assert_eq!(page["width"], width);
        assert_eq!(page["height"], height);
        assert_eq!(page["dpi"], "72");
        assert!(page.get("imageBytes").is_none(), "{page}");
        let page_id: &str = page["pageId"].as_str().unwrap();
        assert!(uuid::Uuid::parse_str(page_id).is_ok(), "{page_id}");
    }
    assert_eq!(document_pages(&e, &token, id).await, first);

    let path = account_path(e.a.id, &format!("/envelopes/{id}?include=documents"));
    let (status, _, envelope) = e
        .call(
            "Envelopes_GetEnvelope",
            Method::GET,
            &path,
            Some(&token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{envelope}");
    assert_eq!(envelope["envelopeDocuments"][0]["pages"], first);
    let path = account_path(
        e.a.id,
        &format!("/envelopes?envelope_ids={id}&include=documents"),
    );
    let (status, _, list) = e
        .call(
            "Envelopes_GetEnvelopes",
            Method::GET,
            &path,
            Some(&token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["envelopes"][0]["envelopeDocuments"][0]["pages"], first);
}

/// The `pages` of document 1 that `GET …/documents` answers.
async fn document_pages(e: &Env, token: &str, id: EnvelopeId) -> Value {
    let path = account_path(e.a.id, &format!("/envelopes/{id}/documents"));
    let (status, _, body) = e
        .call(
            "Documents_GetDocuments",
            Method::GET,
            &path,
            Some(token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["envelopeDocuments"][0]["pages"].clone()
}

// Leave room for the whole signature on the rotated page as well.
fn signature_pages() -> Vec<u8> {
    pdf(&[
        Page::with_text("Sign /sn1/ here"),
        Page::default().text(72., 500., 12., "/sn1/").rotate(90),
    ])
}

#[tokio::test]
async fn anchor_tabs_placed_inline() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let tab = json!({"anchorString": "/sn1/", "anchorXOffset": "10", "anchorYOffset": "20"});
    let id = created_id(
        &create(
            &e,
            &token,
            &definition(
                "sent",
                vec![inline_doc(1, &signature_pages())],
                json!({"signHereTabs": [tab]}),
            ),
        )
        .await,
    );
    let sources = sources_of(&e, id).await;
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].state, SourceState::Placed);
    let placed = anchored(&tabs_of(&e, id).await);
    assert_eq!(placed.len(), 2, "{placed:?}");
    assert_eq!(placed[0].tab_id, sources[0].source_id);
    assert_ne!(placed[1].tab_id, sources[0].source_id);
    let found = boxes(&signature_pages(), "/sn1/");
    assert_eq!(found.len(), 2);
    for (tab, m) in placed.iter().zip(&found) {
        let p = tab.position.unwrap();
        assert_eq!(tab.document_id, Some(1));
        assert_eq!(p.page, m.page);
        assert_eq!(p.x, round_px(m.first.x + 10.0));
        assert_eq!(p.y, round_px(m.first.y + 20.0));
        assert_eq!((p.width, p.height), (140, 40));
        assert_eq!(tab.recipient_id, 1);
    }
    assert_eq!(actions(&e, id).await, vec!["create", "prepare", "send"]);
}

#[tokio::test]
async fn anchor_not_found_fails_send() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let got = create(
        &e,
        &token,
        &definition(
            "sent",
            vec![inline_doc(1, &letter_hello())],
            json!({"signHereTabs": [{"anchorString": "/zz/"}]}),
        ),
    )
    .await;
    assert_code(&got, "ANCHOR_TAB_STRING_NOT_FOUND");
    assert!(message(&got.1).contains("document 1"), "{}", got.1);
    assert!(!got.1.to_string().contains("/zz/"), "{}", got.1);
    assert_eq!(e.envelope_count().await, 0);
    assert_eq!(e.blob_count(), 0);

    let tab = json!({"anchorString": "/zz/", "anchorIgnoreIfNotPresent": "true"});
    let got = create(
        &e,
        &token,
        &definition(
            "sent",
            vec![inline_doc(1, &letter_hello())],
            json!({"signHereTabs": [tab]}),
        ),
    )
    .await;
    let id = created_id(&got);
    assert_eq!(got.1["status"], "sent");
    assert!(anchored(&tabs_of(&e, id).await).is_empty());
    assert_eq!(sources_of(&e, id).await[0].state, SourceState::Absent);
}

#[tokio::test]
async fn anchors_search_every_document() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let bytes = pdf(&[Page::with_text("Sign /sn1/ here")]);
    let tab = json!({"documentId": "2", "anchorString": "/sn1/"});
    let id = created_id(
        &create(
            &e,
            &token,
            &definition(
                "sent",
                vec![inline_doc(1, &bytes), inline_doc(2, &bytes)],
                json!({"signHereTabs": [tab]}),
            ),
        )
        .await,
    );
    let mut documents: Vec<u32> = anchored(&tabs_of(&e, id).await)
        .iter()
        .map(|t| t.document_id.unwrap())
        .collect();
    documents.sort_unstable();
    assert_eq!(documents, vec![1, 2]);
}

#[tokio::test]
async fn hidden_anchor_text_found() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let bytes = hidden_text("/hs1/");
    let id = created_id(
        &create(
            &e,
            &token,
            &definition(
                "sent",
                vec![inline_doc(1, &bytes)],
                json!({"signHereTabs": [{"anchorString": "/hs1/"}]}),
            ),
        )
        .await,
    );
    let placed = anchored(&tabs_of(&e, id).await);
    let found = boxes(&bytes, "/hs1/");
    assert_eq!((placed.len(), found.len()), (1, 1));
    let p = placed[0].position.unwrap();
    assert_eq!(p.x, round_px(found[0].first.x));
    assert_eq!(p.y, round_px(found[0].first.y));
}

#[tokio::test]
async fn anchor_match_limits() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    for count in [1001, 1002] {
        let got = create(
            &e,
            &token,
            &definition(
                "sent",
                vec![inline_doc(1, &many_x(count))],
                json!({"textTabs": [{"anchorString": "x"}]}),
            ),
        )
        .await;
        assert_code(&got, BAD);
        assert!(message(&got.1).contains("document 1"), "{count}: {}", got.1);
    }
    assert_eq!(e.envelope_count().await, 0);
    assert_eq!(e.blob_count(), 0);
}

// -------------------------------------------------------------- fixed tabs

#[tokio::test]
async fn fixed_tab_off_page_fails() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let got = create(
        &e,
        &token,
        &definition(
            "sent",
            vec![inline_doc(1, &letter_hello())],
            json!({"textTabs": [fixed("612", "20")]}),
        ),
    )
    .await;
    assert_code(&got, BAD);
    assert!(message(&got.1).contains("document 1"), "{}", got.1);
    assert_eq!(e.envelope_count().await, 0);
    assert_eq!(e.blob_count(), 0);

    let got = create(
        &e,
        &token,
        &definition(
            "sent",
            vec![inline_doc(1, &letter_hello())],
            json!({"textTabs": [fixed("611", "791")]}),
        ),
    )
    .await;
    // The origin is on the page, but even one glyph cannot fit.
    assert_code(&got, "PDF_VALIDATION_FAILED");
    assert_eq!(e.envelope_count().await, 0);
    assert_eq!(e.blob_count(), 0);

    let got = create(
        &e,
        &token,
        &definition(
            "sent",
            vec![inline_doc(1, &letter_hello())],
            json!({"textTabs": [fixed("580", "760")]}),
        ),
    )
    .await;
    let id = created_id(&got);
    assert_eq!(got.1["status"], "sent");
    let fixed_tabs = with_origin(&tabs_of(&e, id).await, TabOrigin::Fixed);
    assert_eq!(fixed_tabs.len(), 1);
    let p = fixed_tabs[0].position.unwrap();
    assert_eq!((p.x, p.y), (580, 760));
}

// --------------------------------------------------------------- transform

#[tokio::test]
async fn transform_makes_tabs() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let original = form_pdf();
    let got = create(
        &e,
        &token,
        &definition("sent", vec![transformed(1, &original)], json!({})),
    )
    .await;
    let id = created_id(&got);
    let tabs = tabs_of(&e, id).await;
    let made = with_origin(&tabs, TabOrigin::Transform { document_id: 1 });
    assert!(!made.is_empty());
    assert_eq!(made.len(), tabs.len());
    assert!(made.iter().all(|t| t.recipient_id == 1), "{made:?}");
    let prep = &preps_of(&e, id).await[0];
    let working = e
        .read_blob_meta(prep.working_blob_id.unwrap())
        .await
        .unwrap();
    let copy = signxline_pdf::Document::open(blob_bytes(&e, &working).await).unwrap();
    assert!(copy.form_fields().unwrap().is_empty());
    let document = &e.read_documents(id).await[0];
    assert_eq!(e.read_content(document).await, original);
    assert_eq!(actions(&e, id).await, vec!["create", "prepare", "send"]);

    let mut doc = transformed(1, &original);
    doc["assignTabsToRecipientId"] = json!("2");
    let id = created_id(&create(&e, &token, &definition("sent", vec![doc], json!({}))).await);
    let made = with_origin(
        &tabs_of(&e, id).await,
        TabOrigin::Transform { document_id: 1 },
    );
    assert!(!made.is_empty());
    assert!(made.iter().all(|t| t.recipient_id == 2), "{made:?}");

    let envelopes = e.envelope_count().await;
    let blobs = e.blob_count();
    let mut doc = transformed(1, &original);
    doc["assignTabsToRecipientId"] = json!("9");
    let got = create(&e, &token, &definition("sent", vec![doc], json!({}))).await;
    assert_code(&got, BAD);
    assert_eq!(e.envelope_count().await, envelopes);
    assert_eq!(e.blob_count(), blobs);
}

/// Converts a `.docx` to the PDF it holds, whatever the bytes sent.
struct ToPdf(Vec<u8>);

#[async_trait]
impl Converter for ToPdf {
    fn accepts(&self, file_extension: &str) -> bool {
        file_extension == "docx"
    }

    async fn convert(
        &self,
        _input: &ConvertInput,
        _max_bytes: u64,
    ) -> Result<axum::body::Bytes, ConvertError> {
        Ok(self.0.clone().into())
    }
}

/// `doc` as a Word document, which the send converts.
fn as_docx(mut doc: Value) -> Value {
    doc["name"] = json!("doc1.docx");
    doc
}

/// The pages stored of document 1 of `id`, as (page, width, height, rotation).
async fn page_list(e: &Env, id: EnvelopeId) -> Vec<(u32, f64, f64, u16)> {
    pages_of(e, id, 1)
        .await
        .iter()
        .map(|p| (p.page, p.width, p.height, p.rotation))
        .collect()
}

/// A send converts a document that is not a PDF, then prepares the PDF it
/// became through the render worker, on create and by `PUT` (Plan 1.7
/// merged with Plan 1.4b): its pages and mark are those of the PDF, and its
/// row points at the PDF with the original as its source.
#[tokio::test]
async fn converted_documents_prepared_on_send() {
    let e = env_pdf_with(|state| state.converter = Arc::new(ToPdf(two_pages()))).await;
    let token = e.token_a(&e.sender_a).await;
    let two = vec![(1, 612.0, 792.0, 0), (2, 792.0, 612.0, 90)];
    let word = || as_docx(inline_doc(1, b"PK\x03\x04word text"));

    let got = create(&e, &token, &definition("sent", vec![word()], json!({}))).await;
    let sent = created_id(&got);
    assert_eq!(got.1["status"], "sent");
    let draft =
        created_id(&create(&e, &token, &definition("created", vec![word()], json!({}))).await);
    let (status, got) = send(&e, &token, draft).await;
    assert_eq!(status, StatusCode::OK, "{got}");

    for id in [sent, draft] {
        assert_eq!(page_list(&e, id).await, two);
        let prep = &preps_of(&e, id).await[0];
        assert_eq!(prep.prepared_build.as_deref(), Some(TEST_BUILD));
        assert_eq!(prep.page_count, Some(2));
        assert!(prep.working_blob_id.is_some());
        let document = &e.read_documents(id).await[0];
        assert_eq!(document.file_extension, "pdf");
        let source = document.source.as_ref().expect("the original is kept");
        assert_eq!(source.file_extension, "docx");
        assert_eq!(e.read_content(document).await, two_pages());
        assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Sent);
    }
}

/// A document that is added after another one was converted counts with the
/// PDF of that one, not with its smaller original.
#[tokio::test]
async fn stored_conversion_keeps_to_the_envelope_limit() {
    let (big, small) = (two_pages(), letter_hello());
    // Room for each of them, also as the worker rewrites it, but not for both.
    let limit = (big.len() / 2 + small.len()) as u64;
    let e = env_pdf_with(|state| {
        state.converter = Arc::new(ToPdf(two_pages()));
        state.config.envelope_max_bytes = limit;
    })
    .await;
    let token = e.token_a(&e.sender_a).await;
    let word = as_docx(inline_doc(1, b"PK\x03\x04word text"));
    let id = created_id(&create(&e, &token, &definition("created", vec![word], json!({}))).await);
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    assert_eq!(page_list(&e, id).await.len(), 2);
    let path = account_path(e.a.id, &format!("/envelopes/{id}/documents"));
    let body = json!({"documents": [inline_doc(2, &small)]});
    let (status, _, got) = e
        .call(
            "Documents_PutDocuments",
            Method::PUT,
            &path,
            Some(&token),
            Some(&body),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let (status, got) = send(&e, &token, id).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{got}");
    assert_eq!(got["errorCode"], "UNABLE_TO_LOAD_DOCUMENT");
    assert!(message(&got).contains("Document 1"), "{got}");
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Created);
}

/// A refusal of the preparation's write, after the converted PDF and the
/// working copy were put, deletes both and stores nothing, on create and by
/// `PUT`: the transformed radio group clashes with one its recipient holds
/// on the document (spec §7.2), which only the write plan finds.
#[tokio::test]
async fn converted_send_refused_after_put_leaves_no_blob() {
    let form = Doc::new(vec![Page::default()])
        .field(radio_group(
            "DocusignRadioColor",
            &[
                (1, [72.0, 520.0, 86.0, 534.0], "red"),
                (1, [100.0, 520.0, 114.0, 534.0], "blue"),
            ],
            None,
        ))
        .build();
    let e = env_pdf_with(|state| state.converter = Arc::new(ToPdf(form))).await;
    let token = e.token_a(&e.sender_a).await;
    let clashing = |status: &str| {
        let group = json!({"documentId": "1", "groupName": "DocusignRadioColor", "radios": [
            {"pageNumber": "1", "xPosition": "10", "yPosition": "10", "value": "a"},
        ]});
        definition(
            status,
            vec![as_docx(transformed(1, b"PK\x03\x04word form"))],
            json!({"radioGroupTabs": [group]}),
        )
    };

    let got = create(&e, &token, &clashing("sent")).await;
    assert_code(&got, BAD);
    assert!(message(&got.1).contains("document 1"), "{}", got.1);
    assert_eq!(e.envelope_count().await, 0);
    assert_eq!(e.blob_count(), 0);

    let draft = created_id(&create(&e, &token, &clashing("created")).await);
    let blobs = e.blob_count();
    let got = send(&e, &token, draft).await;
    assert_code(&got, BAD);
    assert_eq!(e.blob_count(), blobs);
    assert_eq!(e.read_envelope(draft).await.status, EnvelopeStatus::Created);
    let document = &e.read_documents(draft).await[0];
    assert_eq!(document.file_extension, "docx");
    assert!(document.source.is_none());
    assert!(page_list(&e, draft).await.is_empty());
}

/// Prepares the draft `id` (document 1, `form_pdf`, transformed) as a
/// direct `WorkerPreparer` run, writes its working copy and its mark, then
/// clears the mark: the state a re-transform starts from. Returns the
/// first working copy's meta.
async fn prepared_then_unmarked(e: &Env, id: EnvelopeId) -> BlobMeta {
    let renderer: Arc<dyn Renderer> = e.renderer.clone();
    let preparer = WorkerPreparer::new(renderer, BuildId::new(TEST_BUILD));
    let mut work = PrepareWork::of(&[]);
    work.mode = PrepareMode::Job;
    work.documents.push(DocumentWork {
        input: PreparedInput {
            document_id: 1,
            file_extension: "pdf".to_owned(),
            bytes: form_pdf().into(),
        },
        transform: true,
        assign_to: None,
        prepared: false,
        pages: None,
    });
    work.recipients = vec![RecipientRef {
        recipient_id: 1,
        signer: true,
        routing_order: 1,
    }];
    let prepared = preparer.prepare(&work).await.unwrap();
    assert!(!prepared.transformed[0].1.is_empty());
    let bytes = prepared.working_copies[0].1.clone().unwrap();
    let meta = e
        .api
        .blobs
        .put(&e.a, "application/pdf", &bytes)
        .await
        .unwrap();
    let viewer = e.admin_viewer();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_blob_meta(&meta).await.unwrap();
    let mut prep = tx
        .document_preps(e.a.id, &viewer, id, signxline_store::EnvelopeKind::Envelope)
        .await
        .unwrap()
        .remove(0);
    prep.working_blob_id = Some(meta.id);
    prep.prepared_build = Some(TEST_BUILD.to_owned());
    prep.page_count = Some(1);
    assert!(
        tx.set_document_prep(
            e.a.id,
            &viewer,
            id,
            &prep,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    // The mark cleared, as a change of the draft would.
    prep.prepared_build = None;
    prep.page_count = None;
    assert!(
        tx.set_document_prep(
            e.a.id,
            &viewer,
            id,
            &prep,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    meta
}

#[tokio::test]
async fn retransform_reads_the_original() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = created_id(
        &create(
            &e,
            &token,
            &definition("created", vec![transformed(1, &form_pdf())], json!({})),
        )
        .await,
    );
    let first = prepared_then_unmarked(&e, id).await;
    e.renderer.clear();
    let (status, got) = send(&e, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let requests = e.renderer.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].document.to_vec(), form_pdf());
    assert!(
        requests[0]
            .calls
            .iter()
            .any(|c| matches!(c, Call::FormFields { .. }))
    );
    let made = with_origin(
        &tabs_of(&e, id).await,
        TabOrigin::Transform { document_id: 1 },
    );
    assert!(!made.is_empty());
    let prep = &preps_of(&e, id).await[0];
    let now = prep.working_blob_id.unwrap();
    assert_ne!(now, first.id);
    assert!(e.read_blob_meta(now).await.is_some());
    assert!(e.read_blob_meta(first.id).await.is_none());
    assert!(!e.blob_dir.join(&first.storage_key).exists());
    assert_eq!(actions(&e, id).await, vec!["create", "prepare", "send"]);
}

/// [`prepared_then_unmarked`], then an image of the first working copy
/// cached. Returns the working copy's and the image's metas.
async fn prepared_with_image(e: &Env, id: EnvelopeId) -> (BlobMeta, BlobMeta) {
    let first = prepared_then_unmarked(e, id).await;
    let image = e
        .api
        .blobs
        .put(&e.a, "image/png", b"not-a-real-png")
        .await
        .unwrap();
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_blob_meta(&image).await.unwrap();
    let row = PageImageRow {
        envelope_id: id,
        document_id: 1,
        rendered_blob_id: first.id,
        page: 1,
        width: 100,
        height: 129,
        blob_id: image.id,
    };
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
    (first, image)
}

#[tokio::test]
async fn retransform_with_cached_image() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let draft = || definition("created", vec![transformed(1, &form_pdf())], json!({}));
    let id = created_id(&create(&e, &token, &draft()).await);
    let (first, image) = prepared_with_image(&e, id).await;
    let (status, got) = send(&e, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    for meta in [&first, &image] {
        assert!(e.read_blob_meta(meta.id).await.is_none());
        assert!(!e.blob_dir.join(&meta.storage_key).exists());
    }
    let now = preps_of(&e, id).await[0].working_blob_id.unwrap();
    assert_ne!(now, first.id);
    assert!(e.read_blob_meta(now).await.is_some());

    // READING: a sent envelope is never purged, so `purge_draft` is checked
    // on a second draft in the same state: it leaves no `blob` row of it.
    let id = created_id(&create(&e, &token, &draft()).await);
    let (first, image) = prepared_with_image(&e, id).await;
    let original = e.read_documents(id).await[0].blob_id;
    let path = account_path(e.a.id, "/folders/recyclebin");
    let body = json!({"envelopeIds": [id.to_string()]});
    let (status, _, got) = e
        .call(
            "Folders_PutFolderById",
            Method::PUT,
            &path,
            Some(&token),
            Some(&body),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let (_, job) = e.faults.enqueued(PURGE_KIND).pop().unwrap();
    let later = e.read_envelope(id).await.deleted_at.unwrap() + time::Duration::days(400);
    let retention = draft_retention(&e.api.config);
    purge(&*e.api.store, &e.api.blobs, &job.payload, retention, later)
        .await
        .unwrap();
    let mut tx = e.store.begin().await.unwrap();
    let gone = tx
        .get_envelope(
            e.a.id,
            id,
            &e.admin_viewer(),
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert!(gone.is_none(), "the draft was not purged");
    for blob in [original, first.id, image.id] {
        assert!(e.read_blob_meta(blob).await.is_none());
    }
}

#[tokio::test]
async fn signed_form_refused() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let got = create(
        &e,
        &token,
        &definition("sent", vec![transformed(1, &signed_form())], json!({})),
    )
    .await;
    assert_code(&got, "UNABLE_TO_LOAD_DOCUMENT");
    assert_eq!(e.envelope_count().await, 0);
    assert_eq!(e.blob_count(), 0);

    let got = create(
        &e,
        &token,
        &definition("sent", vec![inline_doc(1, &signed_form())], json!({})),
    )
    .await;
    assert_code(&got, "UNABLE_TO_LOAD_DOCUMENT");
    assert_eq!(e.envelope_count().await, 0);
    assert_eq!(e.blob_count(), 0);
}

#[tokio::test]
async fn signed_wins_over_later_errors() {
    let refuse_rewrite = ScriptedRenderer::by_call(|call| match call {
        Call::HasSignatures => Ok(Reply::Signed(true)),
        Call::RemoveFormFields => Err(PdfFailure::CannotRewrite),
        other => ok_reply(other),
    });
    // `Cpu` at `FormFields`, after `Open` and `HasSignatures` answered.
    let cpu = ScriptedRenderer::failing(RenderFailure::Cpu, 2);
    for renderer in [refuse_rewrite, cpu] {
        let e = scripted_env(&renderer).await;
        let token = e.token_a(&e.sender_a).await;
        let got = create(
            &e,
            &token,
            &definition("sent", vec![transformed(1, &form_pdf())], json!({})),
        )
        .await;
        assert_code(&got, "UNABLE_TO_LOAD_DOCUMENT");
        assert_eq!(e.envelope_count().await, 0);
    }
}

#[tokio::test]
async fn stamp_check_failure_fails_send() {
    for failure in [PdfFailure::UnsupportedText, PdfFailure::CannotRewrite] {
        let renderer = ScriptedRenderer::by_call(move |call| match call {
            Call::StampCheck { .. } => Err(failure),
            other => ok_reply(other),
        });
        let e = scripted_env(&renderer).await;
        let token = e.token_a(&e.sender_a).await;
        let got = create(
            &e,
            &token,
            &definition("sent", vec![inline_doc(1, &letter_hello())], json!({})),
        )
        .await;
        assert_code(&got, "PDF_VALIDATION_FAILED");
        let requests = renderer.requests();
        assert_eq!(requests.len(), 1);
        for request in &requests {
            let stamps = request
                .calls
                .iter()
                .filter(|c| matches!(c, Call::StampCheck { .. }))
                .count();
            assert_eq!(stamps, 1);
        }
    }
}

/// What a create with `status=sent` of `letter_hello`, with an anchor tab
/// and, when `transform`, the transform, answers through `renderer`.
async fn answer_of(renderer: &Arc<ScriptedRenderer>, transform: bool) -> (StatusCode, Value) {
    let e = scripted_env(renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let doc = if transform {
        transformed(1, &letter_hello())
    } else {
        inline_doc(1, &letter_hello())
    };
    let got = create(
        &e,
        &token,
        &definition(
            "sent",
            vec![doc],
            json!({"signHereTabs": [{"anchorString": "/a/", "anchorIgnoreIfNotPresent": "true"}]}),
        ),
    )
    .await;
    assert_eq!(e.envelope_count().await, 0, "{}", got.1);
    got
}

#[tokio::test]
async fn error_mapping() {
    // The calls of a document with an anchor: Open, HasSignatures,
    // FindAnchors, StampCheck.
    let got = answer_of(&ScriptedRenderer::failing(RenderFailure::Cpu, 2), false).await;
    assert_code(&got, "ANCHOR_TAG_PROCESSING_FAILURE");
    let got = answer_of(&ScriptedRenderer::failing(RenderFailure::Cpu, 0), false).await;
    assert_code(&got, "PDF_VALIDATION_FAILED");
    for failure in [
        RenderFailure::Wall,
        RenderFailure::Aborted,
        RenderFailure::TooLarge,
        RenderFailure::Crashed {
            detail: "test".to_owned(),
        },
    ] {
        for (at, code) in [
            (0, "PDF_VALIDATION_FAILED"),
            (1, "PDF_VALIDATION_FAILED"),
            (2, "ANCHOR_TAG_PROCESSING_FAILURE"),
            (3, "PDF_VALIDATION_FAILED"),
        ] {
            let got = answer_of(&ScriptedRenderer::failing(failure.clone(), at), false).await;
            assert_code(&got, code);
        }
    }
    for failure in [RenderFailure::Protocol, RenderFailure::Unavailable] {
        let got = answer_of(&ScriptedRenderer::failing(failure, 0), false).await;
        assert_eq!(got.0, StatusCode::INTERNAL_SERVER_ERROR, "{}", got.1);
        assert_eq!(got.1, Value::Null);
    }

    // A library failure, by the call it came from.
    for failure in [
        PdfFailure::PasswordRequired,
        PdfFailure::UnsupportedEncryption,
        PdfFailure::Malformed,
        PdfFailure::NoPages,
        PdfFailure::InvalidSize,
        PdfFailure::TooComplex,
        PdfFailure::UnsupportedText,
        PdfFailure::CannotRewrite,
        PdfFailure::Internal,
    ] {
        let at_open = ScriptedRenderer::by_call(move |call| match call {
            Call::Open => Err(failure),
            other => ok_reply(other),
        });
        assert_code(&answer_of(&at_open, false).await, "PDF_VALIDATION_FAILED");
        let at_anchors = ScriptedRenderer::by_call(move |call| match call {
            Call::FindAnchors { .. } => Err(failure),
            other => ok_reply(other),
        });
        assert_code(
            &answer_of(&at_anchors, false).await,
            "ANCHOR_TAG_PROCESSING_FAILURE",
        );
        let at_fields = ScriptedRenderer::by_call(move |call| match call {
            Call::FormFields { .. } => Err(failure),
            other => ok_reply(other),
        });
        assert_code(&answer_of(&at_fields, true).await, "PDF_VALIDATION_FAILED");
    }
    let too_many_matches = ScriptedRenderer::by_call(|call| match call {
        Call::FindAnchors { .. } => Err(PdfFailure::TooManyMatches),
        other => ok_reply(other),
    });
    assert_code(&answer_of(&too_many_matches, false).await, BAD);
    let too_many_fields = ScriptedRenderer::by_call(|call| match call {
        Call::FormFields { .. } => Err(PdfFailure::TooManyFields),
        other => ok_reply(other),
    });
    assert_code(&answer_of(&too_many_fields, true).await, BAD);

    // READING: on a document with the transform, a limit or a crash after
    // `HasSignatures` has answered is `UNABLE_TO_LOAD_DOCUMENT`, as its
    // answer is not known (it may have been `Signed(true)`).
    let got = answer_of(&ScriptedRenderer::failing(RenderFailure::Cpu, 0), true).await;
    assert_code(&got, "PDF_VALIDATION_FAILED");
    let got = answer_of(&ScriptedRenderer::failing(RenderFailure::Cpu, 3), true).await;
    assert_code(&got, "UNABLE_TO_LOAD_DOCUMENT");
}

#[tokio::test]
async fn form_without_fields_still_gets_a_flattened_copy() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let got = create(
        &e,
        &token,
        &definition("sent", vec![transformed(1, &letter_hello())], json!({})),
    )
    .await;
    let id = created_id(&got);
    assert_eq!(got.1["status"], "sent");
    let prep = &preps_of(&e, id).await[0];
    assert!(prep.working_blob_id.is_some());
    assert_eq!(prep.omitted_files, Some(0));
    assert_eq!(prep.prepared_build.as_deref(), Some(TEST_BUILD));
    assert!(tabs_of(&e, id).await.is_empty());
    assert_eq!(e.blob_count(), 2);
}

#[tokio::test]
async fn draft_enqueues_prepare() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = created_id(
        &create(
            &e,
            &token,
            &definition("created", vec![inline_doc(1, &letter_hello())], json!({})),
        )
        .await,
    );
    let jobs = e.faults.enqueued(PREPARE_KIND);
    assert_eq!(jobs.len(), 1);
    let job = &jobs[0].1;
    assert_eq!(job.dedupe_key, Some(format!("prepare:{id}:1")));
    assert_eq!(job.payload["senderUserId"], e.sender_a.id.to_string());
    assert_eq!(job.payload["envelopeId"], id.to_string());
    assert_eq!(job.payload["accountId"], e.a.id.to_string());
    assert_eq!(job.payload["version"], 1);

    created_id(
        &create(
            &e,
            &token,
            &definition("sent", vec![inline_doc(1, &letter_hello())], json!({})),
        )
        .await,
    );
    assert_eq!(e.faults.enqueued(PREPARE_KIND).len(), 1);
}

#[tokio::test]
async fn transform_refusal_names_the_type() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let rect = [72.0, 600.0, 272.0, 620.0];
    let zip = Doc::new(vec![Page::default()])
        .field(text_field("DocusignZIP5Code", 1, rect, None))
        .build();
    let got = create(
        &e,
        &token,
        &definition("sent", vec![transformed(1, &zip)], json!({})),
    )
    .await;
    assert_code(&got, "NOT_IMPLEMENTED_IN_THIS_RELEASE");
    assert!(message(&got.1).contains("zip"), "{}", got.1);
    assert!(!got.1.to_string().contains("DocusignZIP5Code"), "{}", got.1);

    let number = Doc::new(vec![Page::default()])
        .field(text_field("DocusignNumber", 1, rect, Some("abc")))
        .build();
    let got = create(
        &e,
        &token,
        &definition("sent", vec![transformed(1, &number)], json!({})),
    )
    .await;
    assert_code(&got, BAD);
    assert!(message(&got.1).contains("document 1"), "{}", got.1);
    assert!(!got.1.to_string().contains("DocusignNumber"), "{}", got.1);

    let mut doc = transformed(1, &form_pdf());
    doc["assignTabsToRecipientId"] = json!("3");
    let definition = json!({
        "status": "sent",
        "documents": [doc],
        "recipients": {"signers": [person(1, 1)], "carbonCopies": [person(3, 1)]},
    });
    assert_code(&create(&e, &token, &definition).await, BAD);
    assert_eq!(e.envelope_count().await, 0);
    assert_eq!(e.blob_count(), 0);
}

#[tokio::test]
async fn transform_label_match_checked() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let rect = [300.0, 600.0, 400.0, 620.0];
    let form = |value: &str| {
        Doc::new(vec![
            Page::with_text("/tt/").text(72.0, 500.0, 12.0, "/tt/"),
        ])
        .field(text_field("Total", 1, rect, Some(value)))
        .build()
    };
    let labelled = |extra: Value| {
        let mut tab = fixed("10", "20");
        tab["tabLabel"] = json!("Total");
        for (key, value) in extra.as_object().unwrap() {
            tab[key] = value.clone();
        }
        tab
    };

    let got = create(
        &e,
        &token,
        &definition(
            "sent",
            vec![transformed(1, &form("abc"))],
            json!({"numberTabs": [labelled(json!({}))]}),
        ),
    )
    .await;
    assert_code(&got, BAD);
    assert!(message(&got.1).contains("document 1"), "{}", got.1);
    for hidden in ["Total", "abc"] {
        assert!(!got.1.to_string().contains(hidden), "{hidden}: {}", got.1);
    }
    assert_eq!(e.envelope_count().await, 0);

    let got = create(
        &e,
        &token,
        &definition(
            "sent",
            vec![transformed(1, &form("12"))],
            json!({"numberTabs": [labelled(json!({}))]}),
        ),
    )
    .await;
    let id = created_id(&got);
    let tabs = tabs_of(&e, id).await;
    let number = with_origin(&tabs, TabOrigin::Fixed);
    assert_eq!(number.len(), 1);
    assert_eq!(number[0].value, "12");
    let made = with_origin(&tabs, TabOrigin::Transform { document_id: 1 });
    assert!(made.iter().all(|t| t.label != "Total"), "{made:?}");

    for tabs in [
        json!({"textTabs": [labelled(json!({})), labelled(json!({"xPosition": "50"}))]}),
        json!({"signHereTabs": [labelled(json!({}))]}),
    ] {
        let got = create(
            &e,
            &token,
            &definition("sent", vec![transformed(1, &form("12"))], tabs),
        )
        .await;
        assert_code(&got, BAD);
    }

    let source = json!({"anchorString": "/tt/", "tabLabel": "Total"});
    let got = create(
        &e,
        &token,
        &definition(
            "sent",
            vec![transformed(1, &form("12"))],
            json!({"textTabs": [source]}),
        ),
    )
    .await;
    let id = created_id(&got);
    let placed = anchored(&tabs_of(&e, id).await);
    assert_eq!(placed.len(), 2, "{placed:?}");
    assert!(placed.iter().all(|t| t.value == "12"));
    assert_eq!(sources_of(&e, id).await[0].fields.value, "12");
}

#[tokio::test]
async fn radio_groups_in_preparation() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let bytes = pdf(&[Page::with_text("Pick /sn1/ here")]);
    let group = json!({"documentId": "2", "groupName": "g", "radios": [
        {"anchorString": "/sn1/", "value": "a"},
    ]});
    let id = created_id(
        &create(
            &e,
            &token,
            &definition(
                "sent",
                vec![inline_doc(1, &bytes), inline_doc(2, &bytes)],
                json!({"radioGroupTabs": [group]}),
            ),
        )
        .await,
    );
    let tabs = tabs_of(&e, id).await;
    let radios: Vec<&TabRow> = tabs
        .iter()
        .filter(|t| t.tab_type == TabKind::Radio)
        .collect();
    assert_eq!(radios.len(), 1, "{tabs:?}");
    assert_eq!(radios[0].document_id, Some(2));
    assert!(matches!(radios[0].origin, TabOrigin::Anchor { .. }));
    let group_row = tabs
        .iter()
        .find(|t| t.tab_type == TabKind::Tab(TabType::RadioGroup))
        .unwrap();
    assert_eq!(radios[0].parent_tab_id, Some(group_row.tab_id));

    let form = Doc::new(vec![Page::default()])
        .field(radio_group(
            "DocusignRadioColor",
            &[
                (1, [72.0, 520.0, 86.0, 534.0], "red"),
                (1, [100.0, 520.0, 114.0, 534.0], "blue"),
            ],
            None,
        ))
        .build();
    let sent_group = json!({"documentId": "1", "groupName": "DocusignRadioColor", "radios": [
        {"pageNumber": "1", "xPosition": "10", "yPosition": "10", "value": "a"},
    ]});
    let got = create(
        &e,
        &token,
        &definition(
            "sent",
            vec![transformed(1, &form)],
            json!({"radioGroupTabs": [sent_group]}),
        ),
    )
    .await;
    assert_code(&got, BAD);
    assert!(message(&got.1).contains("document 1"), "{}", got.1);
    assert_eq!(e.envelope_count().await, 1);
}

#[tokio::test]
async fn error_messages_name_ids_only() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let anchored_tab =
        json!({"anchorString": MARKER, "value": MARKER, "tabLabel": MARKER, "tooltip": MARKER});
    let mut off_page = fixed("700", "20");
    off_page["value"] = json!(MARKER);
    off_page["tabLabel"] = json!(MARKER);
    off_page["tooltip"] = json!(MARKER);
    let form = Doc::new(vec![Page::default()])
        .field(text_field(
            MARKER,
            1,
            [300.0, 600.0, 400.0, 620.0],
            Some(MARKER),
        ))
        .build();
    let mut number = fixed("10", "20");
    number["tabLabel"] = json!(MARKER);
    let mut bodies = Vec::new();
    for definition in [
        definition(
            "sent",
            vec![inline_doc(1, &letter_hello())],
            json!({"textTabs": [anchored_tab]}),
        ),
        definition(
            "sent",
            vec![inline_doc(1, &letter_hello())],
            json!({"textTabs": [off_page]}),
        ),
        definition(
            "sent",
            vec![transformed(1, &form)],
            json!({"numberTabs": [number]}),
        ),
    ] {
        let got = create(&e, &token, &definition).await;
        assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
        assert!(!error_code(&got.1).is_empty(), "{}", got.1);
        bodies.push(got.1);
    }
    for body in &bodies {
        assert!(!body.to_string().contains("MARKER"), "{body}");
    }
    assert_eq!(e.envelope_count().await, 0);
}

// ------------------------------------------------------------- draft sends

#[tokio::test]
async fn draft_put_send_prepares() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = created_id(
        &create(
            &e,
            &token,
            &definition(
                "created",
                vec![inline_doc(1, &letter_hello())],
                json!({"textTabs": [fixed("10", "20")]}),
            ),
        )
        .await,
    );
    let before = tabs_of(&e, id).await;
    let (status, got) = send(&e, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Sent);
    assert_eq!(tabs_of(&e, id).await, before);
    assert_eq!(pages_of(&e, id, 1).await.len(), 1);
    assert_eq!(actions(&e, id).await, vec!["create", "prepare", "send"]);

    let id = created_id(
        &create(
            &e,
            &token,
            &definition("created", vec![transformed(1, &form_pdf())], json!({})),
        )
        .await,
    );
    let (status, got) = send(&e, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Sent);
    let made = with_origin(
        &tabs_of(&e, id).await,
        TabOrigin::Transform { document_id: 1 },
    );
    assert!(!made.is_empty());
    let working = preps_of(&e, id).await[0].working_blob_id.unwrap();
    assert!(e.read_blob_meta(working).await.is_some());
    assert_eq!(actions(&e, id).await, vec!["create", "prepare", "send"]);
}

/// The stored preparation state of document `document_id`.
async fn prep_of(e: &Env, id: EnvelopeId, document_id: u32) -> DocumentPrepRow {
    preps_of(e, id)
        .await
        .into_iter()
        .find(|p| p.document_id == document_id)
        .unwrap()
}

/// Brief point 1, spec §7.1: `transformPdfFields` is each document's own.
/// `PUT …/documents` stores it, and `assignTabsToRecipientId`, for each
/// document it adds; a document without the flag is not transformed,
/// although the envelope's flag is set.
#[tokio::test]
async fn put_documents_keeps_each_documents_flag() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = created_id(
        &create(
            &e,
            &token,
            &definition("created", vec![transformed(1, &form_pdf())], json!({})),
        )
        .await,
    );
    let mut third = transformed(3, &form_pdf());
    third["assignTabsToRecipientId"] = json!("2");
    let body = json!({"documents": [inline_doc(2, &form_pdf()), third]});
    let (status, got) = e
        .on_envelope(
            ("Documents_PutDocuments", Method::PUT),
            id,
            "/documents",
            &token,
            Some(&body),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert!(e.read_envelope(id).await.transform_pdf_fields);
    let second = prep_of(&e, id, 2).await;
    assert!(!second.transform_pdf_fields);
    assert_eq!(second.assign_tabs_to_recipient_id, None);
    let stored = prep_of(&e, id, 3).await;
    assert!(stored.transform_pdf_fields);
    assert_eq!(stored.assign_tabs_to_recipient_id, Some(2));

    let (status, got) = send(&e, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let tabs = tabs_of(&e, id).await;
    let first = with_origin(&tabs, TabOrigin::Transform { document_id: 1 });
    assert!(!first.is_empty());
    assert!(first.iter().all(|t| t.recipient_id == 1), "{first:?}");
    let third = with_origin(&tabs, TabOrigin::Transform { document_id: 3 });
    assert!(!third.is_empty());
    assert!(third.iter().all(|t| t.recipient_id == 2), "{third:?}");
    assert!(with_origin(&tabs, TabOrigin::Transform { document_id: 2 }).is_empty());
    assert!(prep_of(&e, id, 1).await.working_blob_id.is_some());
    assert!(prep_of(&e, id, 3).await.working_blob_id.is_some());
    assert!(prep_of(&e, id, 2).await.working_blob_id.is_some());
    let documents = e.read_documents(id).await;
    let second = documents.iter().find(|d| d.document_id == 2).unwrap();
    let kept = signxline_pdf::Document::open(e.read_content(second).await).unwrap();
    assert!(!kept.form_fields().unwrap().is_empty());
}

/// A document `PUT …/documents` replaces takes the flag sent with it: an
/// unflagged `letter_hello` replaced by a flagged `form_pdf` is transformed
/// on the send.
#[tokio::test]
async fn put_documents_replace_takes_its_flag() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = created_id(
        &create(
            &e,
            &token,
            &definition("created", vec![inline_doc(1, &letter_hello())], json!({})),
        )
        .await,
    );
    assert!(!prep_of(&e, id, 1).await.transform_pdf_fields);
    let body = json!({"documents": [transformed(1, &form_pdf())]});
    let (status, got) = e
        .on_envelope(
            ("Documents_PutDocuments", Method::PUT),
            id,
            "/documents",
            &token,
            Some(&body),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert!(prep_of(&e, id, 1).await.transform_pdf_fields);
    let (status, got) = send(&e, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let made = with_origin(
        &tabs_of(&e, id).await,
        TabOrigin::Transform { document_id: 1 },
    );
    assert!(!made.is_empty());
    assert!(prep_of(&e, id, 1).await.working_blob_id.is_some());
}

// ------------------------------------------ a list given a field's value

/// Every job of the run succeeded.
fn all_ok(results: &[Result<(), signxline_api::jobs::JobFailure>]) {
    assert!(results.iter().all(Result::is_ok), "{results:?}");
}

/// Document 1 with `transformPdfFields`: one page with the list box
/// `colour`, whose options `First` and `Second` share the export value `A`
/// beside `Third` (`B`), and `value` chosen.
fn colour_form(value: &str) -> Value {
    let options = [("A", "First"), ("A", "Second"), ("B", "Third")];
    let rect = [72.0, 600.0, 272.0, 620.0];
    let field = choice_field("colour", 1, rect, &options, Some(value), false);
    transformed(1, &Doc::new(vec![Page::default()]).field(field).build())
}

/// The one `list` tab of the envelope, as stored.
async fn list_row(e: &Env, id: EnvelopeId) -> TabRow {
    let mut lists: Vec<TabRow> = tabs_of(e, id)
        .await
        .into_iter()
        .filter(|t| t.tab_type == TabKind::Tab(TabType::List))
        .collect();
    assert_eq!(lists.len(), 1, "{lists:?}");
    lists.remove(0)
}

/// Text and selection of each stored item, in order.
fn items_of(row: &TabRow) -> Vec<(String, bool)> {
    row.props
        .list_items
        .iter()
        .map(|i| (i.text.clone(), i.selected))
        .collect()
}

/// A draft whose signer 1 holds a fixed `list` tab labelled `colour` with
/// `items`, none selected, on [`colour_form`] with `A` chosen: once
/// prepared, the field's value is in the tab (`from_field`).
async fn list_from_field(e: &Env, token: &str, items: Value) -> (EnvelopeId, TabRow) {
    let mut list = fixed("10", "20");
    list["tabLabel"] = json!("colour");
    list["listItems"] = items;
    let tabs = json!({"listTabs": [list]});
    let got = create(
        e,
        token,
        &definition("created", vec![colour_form("A")], tabs),
    )
    .await;
    let id = created_id(&got);
    all_ok(&e.run_jobs().await);
    let row = list_row(e, id).await;
    assert!(row.props.from_field, "{row:?}");
    assert_eq!(row.value, "A");
    (id, row)
}

/// `…/recipients/1/tabs` with `method`, which must answer `200`.
async fn signer_tabs(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    method: Method,
    body: Option<&Value>,
) -> Value {
    let op = if method == Method::GET {
        "Recipients_GetRecipientTabs"
    } else {
        "Recipients_PutRecipientTabs"
    };
    let (status, got) = e
        .on_envelope((op, method), id, "/recipients/1/tabs", token, body)
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    got
}

/// `PUT …/recipients/1/tabs` of `body`, whose one list item must succeed.
async fn put_list(e: &Env, token: &str, id: EnvelopeId, body: &Value) {
    let got = signer_tabs(e, token, id, Method::PUT, Some(body)).await;
    assert_eq!(item_code(&got["listTabs"][0]), "", "{got}");
}

/// `PUT …/documents` replacing document 1 with [`colour_form`] of `value`,
/// and the preparation it enqueues.
async fn replace_form(e: &Env, token: &str, id: EnvelopeId, value: &str) {
    let body = json!({"documents": [colour_form(value)]});
    let (status, got) = e
        .on_envelope(
            ("Documents_PutDocuments", Method::PUT),
            id,
            "/documents",
            token,
            Some(&body),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    all_ok(&e.run_jobs().await);
}

/// #73, spec §3: two items of the field's value swapped, so that the other
/// one is selected at the same position, is the sender's choice: the tab
/// no longer holds the field's value, and a replaced PDF leaves the
/// sender's item selected.
#[tokio::test]
async fn list_swap_of_equal_values_clears_from_field() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let items = json!([
        {"text": "First", "value": "A"},
        {"text": "Second", "value": "A"},
    ]);
    let (id, row) = list_from_field(&e, &token, items).await;
    let sent = |s: &str| (s.to_owned(), true);
    let not = |s: &str| (s.to_owned(), false);
    assert_eq!(items_of(&row), [sent("First"), not("Second")]);

    let swapped = json!({"tabId": row.tab_id.to_string(), "listItems": [
        {"text": "Second", "value": "A", "selected": "true"},
        {"text": "First", "value": "A", "selected": "false"},
    ]});
    put_list(&e, &token, id, &json!({"listTabs": [swapped]})).await;
    let row = list_row(&e, id).await;
    assert!(!row.props.from_field, "{row:?}");
    assert_eq!(items_of(&row), [sent("Second"), not("First")]);

    replace_form(&e, &token, id, "A").await;
    let row = list_row(&e, id).await;
    assert!(!row.props.from_field, "{row:?}");
    assert_eq!(row.value, "A");
    assert_eq!(items_of(&row), [sent("Second"), not("First")]);
}

/// #73, spec §3: an earlier, unselected item given the selected value, the
/// selection's position and text unchanged, is the sender's choice: the
/// tab no longer holds the field's value, and a replaced PDF does not move
/// the selection to that earlier item.
#[tokio::test]
async fn list_earlier_item_given_selected_value_clears_from_field() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let items = json!([
        {"text": "First", "value": "B"},
        {"text": "Second", "value": "A"},
    ]);
    let (id, row) = list_from_field(&e, &token, items).await;
    let sent = |s: &str| (s.to_owned(), true);
    let not = |s: &str| (s.to_owned(), false);
    assert_eq!(items_of(&row), [not("First"), sent("Second")]);

    let changed = json!({"tabId": row.tab_id.to_string(), "listItems": [
        {"text": "First", "value": "A", "selected": "false"},
        {"text": "Second", "value": "A", "selected": "true"},
    ]});
    put_list(&e, &token, id, &json!({"listTabs": [changed]})).await;
    let row = list_row(&e, id).await;
    assert!(!row.props.from_field, "{row:?}");
    assert_eq!(items_of(&row), [not("First"), sent("Second")]);

    replace_form(&e, &token, id, "A").await;
    let row = list_row(&e, id).await;
    assert!(!row.props.from_field, "{row:?}");
    assert_eq!(row.value, "A");
    assert_eq!(items_of(&row), [not("First"), sent("Second")]);
}

/// #73, spec §3: the echo of a read, and a `PUT` without `listItems`, keep
/// the field's value in the tab, so a replaced PDF fills the list again
/// from the field.
#[tokio::test]
async fn list_echo_keeps_from_field() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let items = json!([
        {"text": "First", "value": "A"},
        {"text": "Second", "value": "B"},
    ]);
    let (id, row) = list_from_field(&e, &token, items).await;
    let sent = |s: &str| (s.to_owned(), true);
    let not = |s: &str| (s.to_owned(), false);
    assert_eq!(items_of(&row), [sent("First"), not("Second")]);

    let read = signer_tabs(&e, &token, id, Method::GET, None).await;
    put_list(&e, &token, id, &read).await;
    let row = list_row(&e, id).await;
    assert!(row.props.from_field, "{row:?}");
    assert_eq!(items_of(&row), [sent("First"), not("Second")]);

    let without = json!({"tabId": row.tab_id.to_string()});
    put_list(&e, &token, id, &json!({"listTabs": [without]})).await;
    let row = list_row(&e, id).await;
    assert!(row.props.from_field, "{row:?}");
    assert_eq!(items_of(&row), [sent("First"), not("Second")]);

    replace_form(&e, &token, id, "B").await;
    let row = list_row(&e, id).await;
    assert!(row.props.from_field, "{row:?}");
    assert_eq!(row.value, "B");
    assert_eq!(items_of(&row), [not("First"), sent("Second")]);
}

/// Spec §7.1: a create transforms only the documents that ask.
#[tokio::test]
async fn create_transforms_only_flagged_documents() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let got = create(
        &e,
        &token,
        &definition(
            "sent",
            vec![inline_doc(1, &form_pdf()), transformed(2, &form_pdf())],
            json!({}),
        ),
    )
    .await;
    let id = created_id(&got);
    assert_eq!(got.1["status"], "sent");
    let tabs = tabs_of(&e, id).await;
    assert!(with_origin(&tabs, TabOrigin::Transform { document_id: 1 }).is_empty());
    assert!(!with_origin(&tabs, TabOrigin::Transform { document_id: 2 }).is_empty());
    assert!(prep_of(&e, id, 1).await.working_blob_id.is_some());
    assert!(prep_of(&e, id, 2).await.working_blob_id.is_some());
}

/// Through `env()`, whose preparer is `HeaderCheck`: it answers no source
/// and no pages, so a send that needs them fails closed (spec §9.1).
#[tokio::test]
async fn send_with_incomplete_preparation_fails_closed() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = created_id(
        &create(
            &e,
            &token,
            &definition(
                "created",
                vec![inline_doc(1, &common::pdf(100))],
                json!({"signHereTabs": [{"anchorString": "/sn1/"}]}),
            ),
        )
        .await,
    );
    let before = e.read_envelope(id).await;
    let tabs = tabs_of(&e, id).await;
    let sources = sources_of(&e, id).await;
    let (status, got) = send(&e, &token, id).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{got}");
    assert_eq!(got, Value::Null);
    let after = e.read_envelope(id).await;
    assert_eq!(
        (after.status, after.version),
        (EnvelopeStatus::Created, before.version)
    );
    assert_eq!(tabs_of(&e, id).await, tabs);
    assert_eq!(sources_of(&e, id).await, sources);
    assert_eq!(sources[0].state, SourceState::Pending);
    let done = actions(&e, id).await;
    assert!(
        !done.iter().any(|a| a == "prepare" || a == "send"),
        "{done:?}"
    );

    let envelopes = e.envelope_count().await;
    let blobs = e.blob_count();
    let got = create(
        &e,
        &token,
        &definition(
            "sent",
            vec![inline_doc(1, &common::pdf(100))],
            json!({"textTabs": [fixed("10", "20")]}),
        ),
    )
    .await;
    assert_eq!(got.0, StatusCode::INTERNAL_SERVER_ERROR, "{}", got.1);
    assert_eq!(e.envelope_count().await, envelopes);
    assert_eq!(e.blob_count(), blobs);

    let got = create(
        &e,
        &token,
        &definition("sent", vec![inline_doc(1, &common::pdf(100))], json!({})),
    )
    .await;
    let id = created_id(&got);
    assert_eq!(got.1["status"], "sent");
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Sent);
    assert_eq!(actions(&e, id).await, vec!["create", "send"]);
}

// ---------------------------------------------------------- after the send

/// `POST …/recipients` with `body`.
async fn post_recipients(
    e: &Env,
    token: &str,
    id: EnvelopeId,
    body: &Value,
) -> (StatusCode, Value) {
    let op = ("Recipients_PostRecipients", Method::POST);
    e.on_envelope(op, id, "/recipients", token, Some(body))
        .await
}

/// `PUT …/recipients` with `body`.
async fn put_recipients(e: &Env, token: &str, id: EnvelopeId, body: &Value) -> (StatusCode, Value) {
    let op = ("Recipients_PutRecipients", Method::PUT);
    e.on_envelope(op, id, "/recipients", token, Some(body))
        .await
}

/// The error code of each item of the list `list`; empty for none.
fn codes<'a>(body: &'a Value, list: &str) -> Vec<&'a str> {
    body[list]
        .as_array()
        .unwrap()
        .iter()
        .map(item_code)
        .collect()
}

/// The tabs of the recipient `recipient_id`.
fn of_recipient(tabs: &[TabRow], recipient_id: u32) -> Vec<TabRow> {
    tabs.iter()
        .filter(|t| t.recipient_id == recipient_id)
        .cloned()
        .collect()
}

/// The envelope's recipient IDs, in ascending order.
async fn recipient_ids(e: &Env, id: EnvelopeId) -> Vec<u32> {
    let mut ids: Vec<u32> = e
        .read_recipients(id)
        .await
        .iter()
        .map(|r| r.recipient_id)
        .collect();
    ids.sort_unstable();
    ids
}

/// Makes document `document_id` of the envelope one sent before this plan:
/// no stored page and not prepared.
async fn forget_pages(e: &Env, id: EnvelopeId, document_id: u32) {
    let viewer = e.admin_viewer();
    let mut tx = e.store.begin().await.unwrap();
    let mut prep = tx
        .document_preps(e.a.id, &viewer, id, signxline_store::EnvelopeKind::Envelope)
        .await
        .unwrap()
        .into_iter()
        .find(|p| p.document_id == document_id)
        .unwrap();
    prep.prepared_build = None;
    prep.page_count = None;
    let set = tx
        .set_document_prep(
            e.a.id,
            &viewer,
            id,
            &prep,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await;
    assert!(set.unwrap());
    let deleted = tx
        .delete_pages(
            e.a.id,
            &viewer,
            id,
            document_id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    assert!(deleted > 0);
    tx.commit().await.unwrap();
}

/// No call of the worker after the send checks signatures, stamps, reads or
/// removes form fields (spec §9.4).
fn assert_no_send_checks(requests: &[common::renderer::Recorded]) {
    for request in requests {
        assert_eq!(request.slot, Slot::Send, "{request:?}");
        let other = request
            .calls
            .iter()
            .any(|c| !matches!(c, Call::Open | Call::FindAnchors { .. }));
        assert!(!other, "{request:?}");
    }
}

/// Plan 1.4b Task 9d: tabs of a recipient added after the send are placed
/// at once; a fixed tab off its page fails that item alone; a recipient no
/// longer `created` takes no tab (reading 6).
#[tokio::test]
async fn after_send_recipient_tabs_placed() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = created_id(
        &create(
            &e,
            &token,
            &definition("sent", vec![inline_doc(1, &signature_pages())], json!({})),
        )
        .await,
    );
    assert!(tabs_of(&e, id).await.is_empty());
    let version = e.read_envelope(id).await.version;
    let records = e.audit_records(id).await.len();
    e.renderer.clear();

    let mut three = person(3, 2);
    three["tabs"] = json!({"signHereTabs": [{"anchorString": "/sn1/"}, fixed("10", "20")]});
    let mut four = person(4, 2);
    four["tabs"] = json!({"signHereTabs": [fixed("700", "20")]});
    let body = json!({"signers": [three, four]});
    let got = post_recipients(&e, &token, id, &body).await;
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
    assert_eq!(codes(&got.1, "signers"), vec!["", BAD]);
    assert_eq!(recipient_ids(&e, id).await, vec![1, 2, 3]);

    let tabs = tabs_of(&e, id).await;
    assert!(of_recipient(&tabs, 4).is_empty());
    let sources = sources_of(&e, id).await;
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].recipient_id, 3);
    assert_eq!(sources[0].state, SourceState::Placed);
    let placed = anchored(&tabs);
    assert_eq!(placed.len(), 2, "{placed:?}");
    assert_eq!(placed[0].tab_id, sources[0].source_id);
    let found = boxes(&signature_pages(), "/sn1/");
    assert_eq!(found.len(), 2);
    for (tab, m) in placed.iter().zip(&found) {
        let p = tab.position.unwrap();
        assert_eq!(tab.recipient_id, 3);
        assert_eq!(tab.document_id, Some(1));
        let at = (m.page, round_px(m.first.x), round_px(m.first.y));
        assert_eq!((p.page, p.x, p.y), at);
    }
    let fixed_tabs = with_origin(&tabs, TabOrigin::Fixed);
    assert_eq!(fixed_tabs.len(), 1);
    assert_eq!(fixed_tabs[0].recipient_id, 3);
    let p = fixed_tabs[0].position.unwrap();
    assert_eq!((p.page, p.x, p.y), (1, 10, 20));

    // The pages were stored by the send: the worker only searched them.
    let requests = e.renderer.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(
        matches!(requests[0].calls.as_slice(), [Call::FindAnchors { .. }]),
        "{requests:?}"
    );
    assert_no_send_checks(&requests);

    // One write: one compare-and-set, one `add_tabs` naming the three tabs
    // by ID and type, and no preparation.
    assert_eq!(e.read_envelope(id).await.version, version + 1);
    let after = e.audit_after(id, records).await;
    let added: Vec<_> = after.iter().filter(|(a, _)| a == "add_tabs").collect();
    assert_eq!(added.len(), 1, "{after:?}");
    assert_eq!(added[0].1["recipient_id"], "3");
    let listed: Vec<&str> = added[0].1["tabs"].split(',').collect();
    assert_eq!(listed.len(), 3, "{listed:?}");
    for tab in &tabs {
        assert!(listed.contains(&format!("{}:signHere", tab.tab_id).as_str()));
    }
    assert!(!after.iter().any(|(a, _)| a == "prepare"), "{after:?}");

    // Recipient 1 is `sent`: a tab left to add fails its item.
    let recipients = e.read_recipients(id).await;
    let one = recipients.iter().find(|r| r.recipient_id == 1).unwrap();
    assert_eq!(one.status, RecipientStatus::Sent);
    let mut one = person(1, 1);
    one["tabs"] = json!({"textTabs": [fixed("10", "100")]});
    let body = json!({"signers": [one]});
    let got = put_recipients(&e, &token, id, &body).await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert_eq!(
        codes(&got.1, "recipientUpdateResults"),
        vec!["ENVELOPE_INVALID_STATUS"]
    );
    assert_eq!(tabs_of(&e, id).await, tabs);
}

/// Plan reading 6 after the send: the tabs a recipient no longer `created`
/// holds may come back with a change; one more is refused.
#[tokio::test]
async fn put_recipients_leaves_held_tabs_after_send() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let group = json!({"documentId": "1", "groupName": "g", "radios": [
        {"pageNumber": "1", "xPosition": "10", "yPosition": "10", "value": "a"},
        {"pageNumber": "1", "xPosition": "40", "yPosition": "10", "value": "b"},
    ]});
    let tabs = json!({"textTabs": [fixed("10", "20")], "radioGroupTabs": [group.clone()]});
    let id = created_id(
        &create(
            &e,
            &token,
            &definition("created", vec![inline_doc(1, &two_pages())], tabs),
        )
        .await,
    );
    let (status, got) = send(&e, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let one_row = |rows: Vec<signxline_store::RecipientRow>| {
        rows.into_iter().find(|r| r.recipient_id == 1).unwrap()
    };
    let one = one_row(e.read_recipients(id).await);
    assert_eq!(one.status, RecipientStatus::Sent);
    let held = tabs_of(&e, id).await;
    assert_eq!(held.len(), 4, "{held:?}");
    let text = held
        .iter()
        .find(|t| t.tab_type == TabKind::Tab(TabType::Text))
        .unwrap();
    let held_group = held
        .iter()
        .find(|t| t.tab_type == TabKind::Tab(TabType::RadioGroup))
        .unwrap();
    let radios: Vec<String> = held
        .iter()
        .filter(|t| t.parent_tab_id == Some(held_group.tab_id))
        .map(|t| t.tab_id.to_string())
        .collect();
    assert_eq!(radios.len(), 2);

    let mut text_echo = fixed("10", "20");
    text_echo["tabId"] = json!(text.tab_id.to_string());
    let mut group_echo = group;
    group_echo["radios"][0]["tabId"] = json!(radios[0]);
    group_echo["radios"][1]["tabId"] = json!(radios[1]);
    let echo = |text_tabs: Value, email: &str| {
        let mut one = person(1, 1);
        one["email"] = json!(email);
        one["tabs"] = json!({"textTabs": text_tabs, "radioGroupTabs": [group_echo.clone()]});
        json!({"signers": [one]})
    };
    let version = e.read_envelope(id).await.version;
    let records = e.audit_records(id).await.len();
    e.renderer.clear();

    // The held tabs come back with a new email: the email changes (D-0133),
    // the tabs do not, and no worker work runs.
    let body = echo(json!([text_echo.clone()]), "changed@example.test");
    let got = put_recipients(&e, &token, id, &body).await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert_eq!(codes(&got.1, "recipientUpdateResults"), vec![""]);
    assert_eq!(
        one_row(e.read_recipients(id).await).email,
        "changed@example.test"
    );
    assert_eq!(tabs_of(&e, id).await, held);
    assert!(sources_of(&e, id).await.is_empty());
    assert!(e.renderer.requests().is_empty());
    let after = e.audit_after(id, records).await;
    assert!(!after.iter().any(|(a, _)| a == "add_tabs"), "{after:?}");
    let version = {
        let now = e.read_envelope(id).await.version;
        assert!(now > version);
        now
    };
    let records = e.audit_records(id).await.len();

    // One tab without a `tabId`: that item fails, and nothing changes.
    let body = echo(json!([text_echo, fixed("70", "20")]), "again@example.test");
    let got = put_recipients(&e, &token, id, &body).await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert_eq!(
        codes(&got.1, "recipientUpdateResults"),
        vec!["ENVELOPE_INVALID_STATUS"]
    );
    assert_eq!(
        one_row(e.read_recipients(id).await).email,
        "changed@example.test"
    );
    assert_eq!(tabs_of(&e, id).await, held);
    assert_eq!(e.read_envelope(id).await.version, version);
    assert_eq!(e.audit_records(id).await.len(), records);
}

/// A sent envelope with no stored pages (as before this plan): the worker
/// work of an add is done, but another change commits before its write.
/// The call fails as a whole: no page row, no tab, no recipient of it.
#[tokio::test]
async fn after_send_pages_rolled_back_with_the_call() {
    let renderer = ScriptedRenderer::by_call(ok_reply);
    let e = scripted_env(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let id = created_id(
        &create(
            &e,
            &token,
            &definition("sent", vec![inline_doc(1, &letter_hello())], json!({})),
        )
        .await,
    );
    forget_pages(&e, id, 1).await;
    let version = e.read_envelope(id).await.version;
    let records = e.audit_records(id).await.len();
    let seen = renderer.requests().len();
    let subject = |row: &mut signxline_store::EnvelopeRow| {
        row.email_subject = "Changed meanwhile".to_owned();
    };
    let meanwhile = change_row(e.store.clone(), e.a.id, e.admin_viewer(), id, subject);
    renderer.before_next(meanwhile);

    let mut three = person(3, 2);
    three["tabs"] = json!({"signHereTabs": [fixed("10", "20")]});
    let body = json!({"signers": [three]});
    let got = post_recipients(&e, &token, id, &body).await;
    assert_code(&got, "ENVELOPE_INVALID_STATUS");

    // The worker opened the document; the other change committed first.
    let requests = renderer.requests().split_off(seen);
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(
        matches!(requests[0].calls.as_slice(), [Call::Open]),
        "{requests:?}"
    );
    let row = e.read_envelope(id).await;
    assert_eq!(row.version, version + 1);
    assert_eq!(row.email_subject, "Changed meanwhile");
    assert!(pages_of(&e, id, 1).await.is_empty());
    assert!(tabs_of(&e, id).await.is_empty());
    assert!(sources_of(&e, id).await.is_empty());
    assert_eq!(recipient_ids(&e, id).await, vec![1, 2]);
    assert_eq!(e.audit_records(id).await.len(), records);
}

/// The pages an add after the send opened are stored with its write, and
/// a later call checks its tabs on them without opening the document again.
/// No call of the worker after the send checks signatures or stamps.
#[tokio::test]
async fn after_send_pages_stored_with_the_call() {
    let renderer = ScriptedRenderer::by_call(ok_reply);
    let e = scripted_env(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let id = created_id(
        &create(
            &e,
            &token,
            &definition("sent", vec![inline_doc(1, &letter_hello())], json!({})),
        )
        .await,
    );
    forget_pages(&e, id, 1).await;
    let version = e.read_envelope(id).await.version;
    let seen = renderer.requests().len();

    let mut three = person(3, 2);
    three["tabs"] = json!({"signHereTabs": [fixed("10", "20")]});
    let got = post_recipients(&e, &token, id, &json!({"signers": [three]})).await;
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
    assert_eq!(codes(&got.1, "signers"), vec![""]);
    let requests = renderer.requests().split_off(seen);
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(
        matches!(requests[0].calls.as_slice(), [Call::Open]),
        "{requests:?}"
    );
    assert_no_send_checks(&requests);

    let pages: Vec<(u32, f64, f64, u16)> = pages_of(&e, id, 1)
        .await
        .iter()
        .map(|p| (p.page, p.width, p.height, p.rotation))
        .collect();
    assert_eq!(pages, vec![(1, 612.0, 792.0, 0)]);
    // The pages only: the document is not marked prepared after the send.
    let prep = &preps_of(&e, id).await[0];
    assert_eq!(prep.prepared_build, None);
    assert_eq!(prep.working_blob_id, None);
    let tabs = tabs_of(&e, id).await;
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].recipient_id, 3);
    assert_eq!(e.read_envelope(id).await.version, version + 1);

    // Now stored: the next add is checked on them, with no worker call.
    let stored = pages_of(&e, id, 1).await;
    let mut four = person(4, 2);
    four["tabs"] = json!({"signHereTabs": [fixed("612", "20")]});
    let mut five = person(5, 2);
    five["tabs"] = json!({"signHereTabs": [fixed("611", "791")]});
    let body = json!({"signers": [four, five]});
    let got = post_recipients(&e, &token, id, &body).await;
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
    assert_eq!(codes(&got.1, "signers"), vec![BAD, ""]);
    assert_eq!(renderer.requests().len(), seen + 1);
    assert_eq!(pages_of(&e, id, 1).await, stored);
    assert_eq!(recipient_ids(&e, id).await, vec![1, 2, 3, 5]);
    let five_tabs = of_recipient(&tabs_of(&e, id).await, 5);
    assert_eq!(five_tabs.len(), 1);
    let p = five_tabs[0].position.unwrap();
    assert_eq!((p.x, p.y), (611, 791));
}

/// A sent envelope of `letter_hello` without stored pages, and the blob of
/// its document 1.
async fn sent_without_pages(e: &Env, token: &str) -> (EnvelopeId, BlobId) {
    let body = definition("sent", vec![inline_doc(1, &letter_hello())], json!({}));
    let id = created_id(&create(e, token, &body).await);
    forget_pages(e, id, 1).await;
    (id, e.read_documents(id).await[0].blob_id)
}

/// The next worker request of `renderer` waits until a page list of these
/// sizes is stored for document 1 of `id` from `blob`, as by another read.
fn store_meanwhile(
    renderer: &ScriptedRenderer,
    e: &Env,
    (id, blob): (EnvelopeId, BlobId),
    sizes: &[(f64, f64)],
) -> Vec<PageRow> {
    let rows: Vec<PageRow> = sizes
        .iter()
        .zip(1..)
        .map(|(&(width, height), page)| PageRow {
            document_id: 1,
            page,
            page_id: PageId::new(),
            width,
            height,
            rotation: 0,
        })
        .collect();
    let (store, account, viewer) = (e.store.clone(), e.a.id, e.admin_viewer());
    let list = rows.clone();
    renderer.before_next(async move {
        let mut tx = store.begin().await.unwrap();
        let got = tx
            .insert_pages_if_none(
                account,
                &viewer,
                id,
                1,
                blob,
                &list,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await;
        assert!(matches!(got, Ok(InsertPages::Inserted)));
        tx.commit().await.unwrap();
    });
    rows
}

/// A page list stored by another read while the call's worker work ran is
/// not written again: the call's tabs are checked on it in the write, and
/// one off it fails its item alone (`PlacedTabs::checked_against`).
#[tokio::test]
async fn after_send_list_stored_meanwhile() {
    let renderer = ScriptedRenderer::by_call(ok_reply);
    let e = scripted_env(&renderer).await;
    let token = e.token_a(&e.sender_a).await;

    // The same list as `Open` answers: the add commits on it.
    let (id, blob) = sent_without_pages(&e, &token).await;
    let stored = store_meanwhile(&renderer, &e, (id, blob), &[(612.0, 792.0)]);
    let mut three = person(3, 2);
    three["tabs"] = json!({"signHereTabs": [fixed("10", "20")]});
    let got = post_recipients(&e, &token, id, &json!({"signers": [three.clone()]})).await;
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
    assert_eq!(codes(&got.1, "signers"), vec![""]);
    assert_eq!(pages_of(&e, id, 1).await, stored);
    let tabs = tabs_of(&e, id).await;
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].recipient_id, 3);

    // A smaller page than the tab's corner: that item fails, the other
    // item of the call commits.
    let (id, blob) = sent_without_pages(&e, &token).await;
    let stored = store_meanwhile(&renderer, &e, (id, blob), &[(100.0, 100.0)]);
    three["tabs"] = json!({"signHereTabs": [fixed("200", "20")]});
    let body = json!({"signers": [three, person(4, 2)]});
    let got = post_recipients(&e, &token, id, &body).await;
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
    assert_eq!(codes(&got.1, "signers"), vec![BAD, ""]);
    let detail = &got.1["signers"][0]["errorDetails"]["message"];
    assert!(detail.as_str().unwrap().contains("document 1"), "{}", got.1);
    assert_eq!(pages_of(&e, id, 1).await, stored);
    assert!(tabs_of(&e, id).await.is_empty());
    assert_eq!(recipient_ids(&e, id).await, vec![1, 2, 4]);
}

/// A budget that no machine is too slow for. A renderer that stands for one
/// that takes too long ends it with [`out_of_time`].
const LONG_BUDGET_SECS: u64 = 3600;

/// Moves Tokio's clock past every budget, then never ends. So a budget runs
/// out exactly when the work has come this far, however slow the machine is.
async fn out_of_time() {
    struct Running;
    impl Drop for Running {
        fn drop(&mut self) {
            tokio::time::resume();
        }
    }
    tokio::time::pause();
    {
        let _running = Running;
        tokio::time::advance(Duration::from_secs(4 * LONG_BUDGET_SECS)).await;
    }
    std::future::pending::<()>().await;
}

/// Never gets a slot, or never ends once it has one.
struct StuckRenderer {
    waits: bool,
}

#[async_trait]
impl Renderer for StuckRenderer {
    async fn run(&self, _request: RenderRequest) -> Result<RenderOutput, RenderError> {
        if self.waits {
            waiting_for_slot(out_of_time()).await;
        }
        out_of_time().await;
        unreachable!("it never ends")
    }
}

/// A send that gets no worker slot in time is the server's fault, not the
/// document's: `503` with `Retry-After` and no body, and nothing is sent.
/// One whose preparation outlasts the budget names its document.
#[tokio::test]
async fn send_without_a_free_slot_is_503() {
    for waits in [true, false] {
        let worker: Arc<dyn Renderer> = Arc::new(StuckRenderer { waits });
        let preparer = WorkerPreparer::new(worker, BuildId::new(TEST_BUILD));
        let config = ApiConfig {
            send_budget_secs: LONG_BUDGET_SECS,
            ..ApiConfig::default()
        };
        let e = env_full(config, Some(Arc::new(preparer))).await;
        let token = e.token_a(&e.sender_a).await;
        let doc = inline_doc(1, &common::pdf::letter());
        let id =
            created_id(&create(&e, &token, &definition("created", vec![doc], json!({}))).await);
        let got = send(&e, &token, id).await;
        if waits {
            assert_eq!(got, (StatusCode::SERVICE_UNAVAILABLE, Value::Null));
        } else {
            assert_code(&got, "UNABLE_TO_LOAD_DOCUMENT");
        }
        assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Created);
    }
}

/// Answers as `ok_reply` every request for document 1 (`first`: its
/// bytes). Once `stuck` is set, a request for any other document never
/// ends: it waits for a slot, as when every send slot is held, if `waits`;
/// else it never ends at work.
struct HeldRenderer {
    first: Vec<u8>,
    waits: bool,
    stuck: AtomicBool,
    runs: AtomicUsize,
}

#[async_trait]
impl Renderer for HeldRenderer {
    async fn run(&self, request: RenderRequest) -> Result<RenderOutput, RenderError> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        let other = request.document[..] != self.first[..];
        if other && self.stuck.load(Ordering::SeqCst) {
            if self.waits {
                waiting_for_slot(out_of_time()).await;
            }
            out_of_time().await;
        }
        let mut output = empty_output();
        for call in &request.calls {
            output.replies.push(ok_reply(call).unwrap());
        }
        Ok(output)
    }
}

/// An environment whose worker is a [`HeldRenderer`] (not yet stuck) and
/// whose budget ends only when that is stuck, and an envelope sent with document 1 and
/// document 2, signer 1 holding no tab; document 2's pages are forgotten,
/// so that a tab on it needs worker work.
async fn held_env(waits: bool) -> (Arc<HeldRenderer>, Env, String, EnvelopeId) {
    let first = letter_hello();
    let renderer = Arc::new(HeldRenderer {
        first: first.clone(),
        waits,
        stuck: AtomicBool::new(false),
        runs: AtomicUsize::new(0),
    });
    let worker: Arc<dyn Renderer> = renderer.clone();
    let preparer = WorkerPreparer::new(worker, BuildId::new(TEST_BUILD));
    let config = ApiConfig {
        send_budget_secs: LONG_BUDGET_SECS,
        ..ApiConfig::default()
    };
    let e = env_full(config, Some(Arc::new(preparer))).await;
    let token = e.token_a(&e.sender_a).await;
    let documents = vec![inline_doc(1, &first), inline_doc(2, &two_pages())];
    let id = created_id(&create(&e, &token, &definition("sent", documents, json!({}))).await);
    forget_pages(&e, id, 2).await;
    (renderer, e, token, id)
}

/// A fixed tab on page 1 of document 2.
fn on_two(x: &str, y: &str) -> Value {
    let mut tab = fixed(x, y);
    tab["documentId"] = json!("2");
    tab
}

/// A call on envelope `id`, with the answer's headers.
async fn on_envelope_with_headers(
    e: &Env,
    (op_id, method): (&str, Method),
    id: EnvelopeId,
    rest: &str,
    token: &str,
    body: Option<&Value>,
) -> (StatusCode, HeaderMap, Value) {
    let path = account_path(e.a.id, &format!("/envelopes/{id}{rest}"));
    e.call(op_id, method, &path, Some(token), body).await
}

/// `503` with `Retry-After: 5` and no body.
fn assert_busy(got: &(StatusCode, HeaderMap, Value)) {
    assert_eq!(got.0, StatusCode::SERVICE_UNAVAILABLE, "{}", got.2);
    assert_eq!(
        got.1.get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()),
        Some("5")
    );
    assert_eq!(got.2, Value::Null, "a body");
}

/// #73 (spec §2): a recipient added after the send with tabs, while every
/// send slot is held, gets no slot within the call's budget: the whole
/// call answers `503` with `Retry-After: 5` and no body, and the recipient
/// is not added.
#[tokio::test]
async fn after_send_recipients_busy_is_503() {
    let (renderer, e, token, id) = held_env(true).await;
    let version = e.read_envelope(id).await.version;
    let records = e.audit_records(id).await.len();
    let runs = renderer.runs.load(Ordering::SeqCst);
    renderer.stuck.store(true, Ordering::SeqCst);

    let mut three = person(3, 2);
    three["tabs"] = json!({"signHereTabs": [on_two("10", "20")]});
    let body = json!({"signers": [three]});
    let post = ("Recipients_PostRecipients", Method::POST);
    let got = on_envelope_with_headers(&e, post, id, "/recipients", &token, Some(&body)).await;
    assert_busy(&got);

    // It waited on document 2; nothing of the call is stored.
    assert_eq!(renderer.runs.load(Ordering::SeqCst), runs + 1);
    assert_eq!(recipient_ids(&e, id).await, vec![1, 2]);
    assert!(tabs_of(&e, id).await.is_empty());
    assert!(sources_of(&e, id).await.is_empty());
    assert!(pages_of(&e, id, 2).await.is_empty());
    assert_eq!(e.read_envelope(id).await.version, version);
    assert_eq!(e.audit_records(id).await.len(), records);
}

/// #73 (spec §2): tabs of a recipient added after the send, while the
/// worker waits for a slot until the budget ends: `POST …/tabs` and the
/// `PUT …/tabs` that moves a tab onto a document not yet opened each answer
/// `503` with `Retry-After: 5` and no body; nothing of either is stored.
#[tokio::test]
async fn after_send_tabs_busy_is_503() {
    let (renderer, e, token, id) = held_env(true).await;
    // Recipient 3, added after the send with a tab on document 1, whose
    // pages the send stored: no worker work.
    let mut three = person(3, 2);
    three["tabs"] = json!({"signHereTabs": [fixed("10", "20")]});
    let got = post_recipients(&e, &token, id, &json!({"signers": [three]})).await;
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
    assert_eq!(codes(&got.1, "signers"), vec![""]);
    let tabs = tabs_of(&e, id).await;
    assert_eq!(tabs.len(), 1, "{tabs:?}");
    assert_eq!(tabs[0].recipient_id, 3);
    let rest = "/recipients/3/tabs";
    let get = || ("Recipients_GetRecipientTabs", Method::GET);
    let shown = e.on_envelope(get(), id, rest, &token, None).await;
    assert_eq!(shown.0, StatusCode::OK, "{}", shown.1);
    let version = e.read_envelope(id).await.version;
    let records = e.audit_records(id).await.len();
    let runs = renderer.runs.load(Ordering::SeqCst);
    renderer.stuck.store(true, Ordering::SeqCst);

    let post = ("Recipients_PostRecipientTabs", Method::POST);
    let body = json!({"signHereTabs": [on_two("10", "20")]});
    let got = on_envelope_with_headers(&e, post, id, rest, &token, Some(&body)).await;
    assert_busy(&got);

    let mut moved = on_two("30", "40");
    moved["tabId"] = json!(tabs[0].tab_id.to_string());
    let put = ("Recipients_PutRecipientTabs", Method::PUT);
    let body = json!({"signHereTabs": [moved]});
    let got = on_envelope_with_headers(&e, put, id, rest, &token, Some(&body)).await;
    assert_busy(&got);

    // Each waited on document 2; neither stored anything.
    assert_eq!(renderer.runs.load(Ordering::SeqCst), runs + 2);
    assert_eq!(e.on_envelope(get(), id, rest, &token, None).await, shown);
    assert_eq!(tabs_of(&e, id).await, tabs);
    assert!(sources_of(&e, id).await.is_empty());
    assert!(pages_of(&e, id, 2).await.is_empty());
    assert_eq!(e.read_envelope(id).await.version, version);
    assert_eq!(e.audit_records(id).await.len(), records);
}

/// #73 (spec §2): a `POST …/recipients` of two items, the first placed
/// (its worker request on document 1 answered), the second meeting `Busy`
/// on document 2: `503`, and neither item's tabs nor pages are stored,
/// although the first item's opened pages were kept for the call.
#[tokio::test]
async fn after_send_busy_drops_earlier_items() {
    let (renderer, e, token, id) = held_env(true).await;
    forget_pages(&e, id, 1).await;
    let version = e.read_envelope(id).await.version;
    let records = e.audit_records(id).await.len();
    let runs = renderer.runs.load(Ordering::SeqCst);
    renderer.stuck.store(true, Ordering::SeqCst);

    let mut three = person(3, 2);
    three["tabs"] = json!({"signHereTabs": [fixed("10", "20")]});
    let mut four = person(4, 2);
    four["tabs"] = json!({"signHereTabs": [on_two("10", "20")]});
    let body = json!({"signers": [three, four]});
    let post = ("Recipients_PostRecipients", Method::POST);
    let got = on_envelope_with_headers(&e, post, id, "/recipients", &token, Some(&body)).await;
    assert_busy(&got);

    // Two worker requests: document 1 for the first item, answered, and
    // document 2 for the second, which waited.
    assert_eq!(renderer.runs.load(Ordering::SeqCst), runs + 2);
    assert_eq!(recipient_ids(&e, id).await, vec![1, 2]);
    assert!(tabs_of(&e, id).await.is_empty());
    assert!(sources_of(&e, id).await.is_empty());
    assert!(pages_of(&e, id, 1).await.is_empty());
    assert!(pages_of(&e, id, 2).await.is_empty());
    assert_eq!(e.read_envelope(id).await.version, version);
    assert_eq!(e.audit_records(id).await.len(), records);
}

/// #73 (spec §2): a worker still at work when the call's budget ends is
/// not `Busy`: that item fails with `UNABLE_TO_LOAD_DOCUMENT` on its first
/// document, as before (D-0006), and the call's other items commit.
#[tokio::test]
async fn after_send_working_stays_unable_to_load() {
    let (renderer, e, token, id) = held_env(false).await;
    let runs = renderer.runs.load(Ordering::SeqCst);
    renderer.stuck.store(true, Ordering::SeqCst);

    let mut three = person(3, 2);
    three["tabs"] = json!({"signHereTabs": [on_two("10", "20")]});
    let body = json!({"signers": [three, person(4, 2)]});
    let got = post_recipients(&e, &token, id, &body).await;
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
    assert_eq!(
        codes(&got.1, "signers"),
        vec!["UNABLE_TO_LOAD_DOCUMENT", ""]
    );
    let detail = &got.1["signers"][0]["errorDetails"]["message"];
    assert_eq!(detail, "Document 2 could not be loaded.", "{}", got.1);
    assert_eq!(renderer.runs.load(Ordering::SeqCst), runs + 1);
    assert_eq!(recipient_ids(&e, id).await, vec![1, 2, 4]);
    assert!(tabs_of(&e, id).await.is_empty());
    assert!(pages_of(&e, id, 2).await.is_empty());
}

/// Answers as `ok_reply`; once `late` is set, only after two seconds.
#[derive(Default)]
struct LateRenderer {
    late: AtomicBool,
    runs: AtomicUsize,
}

#[async_trait]
impl Renderer for LateRenderer {
    async fn run(&self, request: RenderRequest) -> Result<RenderOutput, RenderError> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        if self.late.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        let mut output = empty_output();
        for call in &request.calls {
            output.replies.push(ok_reply(call).unwrap());
        }
        Ok(output)
    }
}

/// One `api.send_budget_secs` holds for the worker work of the whole call:
/// the item whose work outlasts it fails with `UNABLE_TO_LOAD_DOCUMENT` on
/// its first document, and so does a later item that needs worker work;
/// an item without it commits.
#[tokio::test]
async fn after_send_budget_fails_items() {
    let renderer = Arc::new(LateRenderer::default());
    let worker: Arc<dyn Renderer> = renderer.clone();
    let preparer = WorkerPreparer::new(worker, BuildId::new(TEST_BUILD));
    let config = ApiConfig {
        send_budget_secs: 1,
        ..ApiConfig::default()
    };
    let e = env_full(config, Some(Arc::new(preparer))).await;
    let token = e.token_a(&e.sender_a).await;
    let (id, _) = sent_without_pages(&e, &token).await;
    let runs = renderer.runs.load(Ordering::SeqCst);
    renderer.late.store(true, Ordering::SeqCst);

    let mut three = person(3, 2);
    three["tabs"] = json!({"signHereTabs": [fixed("10", "20")]});
    let mut five = person(5, 2);
    five["tabs"] = json!({"signHereTabs": [fixed("30", "20")]});
    let body = json!({"signers": [three, person(4, 2), five]});
    let got = post_recipients(&e, &token, id, &body).await;
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
    let unable = "UNABLE_TO_LOAD_DOCUMENT";
    assert_eq!(codes(&got.1, "signers"), vec![unable, "", unable]);
    for at in [0, 2] {
        let detail = &got.1["signers"][at]["errorDetails"]["message"];
        assert_eq!(detail, "Document 1 could not be loaded.", "{}", got.1);
    }
    // The budget is spent once the first item's work ends: the second item
    // fails before its worker request.
    assert_eq!(renderer.runs.load(Ordering::SeqCst), runs + 1);
    assert!(pages_of(&e, id, 1).await.is_empty());
    assert!(tabs_of(&e, id).await.is_empty());
    assert_eq!(recipient_ids(&e, id).await, vec![1, 2, 4]);
}

/// It fails its document. Without the field the signer would be asked less
/// than the form asks. One that gives a sender's field its value adds none.
async fn a_form_field_of_a_type_that_is_off() {
    const OFF: &str = "ACCOUNT_LACKS_PERMISSIONS";
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let form = Doc::new(vec![Page::default()])
        .field(text_field(
            "name",
            1,
            [72.0, 600.0, 272.0, 620.0],
            Some("Ada"),
        ))
        .build();
    let form = || vec![transformed(1, &form)];
    let converted = |tabs: &[TabRow]| {
        let origin = TabOrigin::Transform { document_id: 1 };
        with_origin(tabs, origin).len()
    };
    let set = async |on: bool| {
        e.set_settings(&json!({"tabAccountSettings": {"textTabsEnabled": on}}))
            .await;
    };
    // One was converted before.
    let older = created_id(&create(&e, &token, &definition("created", form(), json!({}))).await);
    assert!(e.run_jobs().await.iter().all(Result::is_ok));
    assert_eq!(converted(&tabs_of(&e, older).await), 1);
    let mut own = fixed("10", "20");
    own["tabLabel"] = json!("name");
    let own = json!({"textTabs": [own]});
    let owned = created_id(&create(&e, &token, &definition("created", form(), own)).await);

    set(false).await;
    let count = e.envelope_count().await;
    let got = create(&e, &token, &definition("sent", form(), json!({}))).await;
    assert_code(&got, OFF);
    assert!(message(&got.1).ends_with("textTabsEnabled"), "{}", got.1);
    assert_eq!(e.envelope_count().await, count);

    let draft = created_id(&create(&e, &token, &definition("created", form(), json!({}))).await);
    assert!(e.run_jobs().await.iter().all(Result::is_ok));
    assert!(tabs_of(&e, draft).await.is_empty());
    assert_code(&send(&e, &token, draft).await, OFF);

    for id in [older, owned] {
        let got = send(&e, &token, id).await;
        assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    }
    assert_eq!(converted(&tabs_of(&e, owned).await), 0);

    // The failed draft isn't stuck.
    set(true).await;
    let got = send(&e, &token, draft).await;
    assert_eq!(got.0, StatusCode::OK, "{}", got.1);
    assert_eq!(converted(&tabs_of(&e, draft).await), 1);
}

/// The job has read that the type is off. An error from then would stay with
/// the draft, so it runs again.
async fn a_type_turned_on_during_the_job() {
    let renderer = ScriptedRenderer::new(|request| Ok(run_local(request)));
    let e = scripted_env(&renderer).await;
    let token = e.token_a(&e.sender_a).await;
    let set = |on: bool| json!({"tabAccountSettings": {"textTabsEnabled": on}});
    e.set_settings(&set(false)).await;
    let form = Doc::new(vec![Page::default()])
        .field(text_field("name", 1, [72.0, 600.0, 272.0, 620.0], None))
        .build();
    let body = definition("created", vec![transformed(1, &form)], json!({}));
    let draft = created_id(&create(&e, &token, &body).await);
    let jobs = e.faults.enqueued(PREPARE_KIND);
    let [(_, job)] = &jobs[..] else {
        panic!("one job: {}", jobs.len());
    };
    let records = e.audit_records(draft).await.len();
    let error = async || {
        let mut tx = e.store.begin().await.unwrap();
        let prep = tx
            .envelope_prep(
                e.a.id,
                &e.admin_viewer(),
                draft,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await;
        tx.rollback().await.unwrap();
        prep.unwrap().unwrap().preparation_error
    };

    renderer.before_next(e.later_put("/settings", &set(true)).await);
    let got = prepare_job(&e.api, &job.payload).await;
    assert!(matches!(got, Err(JobFailure::Retry(_))), "{got:?}");
    assert_eq!(error().await, None);
    assert_eq!(e.audit_records(draft).await.len(), records);

    prepare_job(&e.api, &job.payload).await.unwrap();
    assert_eq!(error().await, None);
    let origin = TabOrigin::Transform { document_id: 1 };
    assert_eq!(with_origin(&tabs_of(&e, draft).await, origin).len(), 1);
}

// ------------------------------------------- one account's share (#73, §1)

/// Keeps one account's share of the send slots as the pool does (#73, §1):
/// one slot per account, awaited inside `waiting_for_slot`; a request with
/// no account in scope is refused, and one that finds the share held waits
/// until its budget ends. Answers as `run_local`, and records the
/// account each request ran for.
#[derive(Default)]
struct ShareRenderer {
    shares: Mutex<BTreeMap<AccountId, Arc<Semaphore>>>,
    seen: Mutex<Vec<AccountId>>,
}

impl ShareRenderer {
    fn share(&self, account: AccountId) -> Arc<Semaphore> {
        let mut shares = self.shares.lock().unwrap();
        shares
            .entry(account)
            .or_insert_with(|| Arc::new(Semaphore::new(1)))
            .clone()
    }

    fn seen(&self) -> Vec<AccountId> {
        self.seen.lock().unwrap().clone()
    }
}

#[async_trait]
impl Renderer for ShareRenderer {
    fn send_workers(&self) -> usize {
        2
    }

    async fn run(&self, request: RenderRequest) -> Result<RenderOutput, RenderError> {
        let Some(account) = send_account() else {
            return Err(RenderError {
                at: 0,
                failure: RenderFailure::NoAccount,
            });
        };
        self.seen.lock().unwrap().push(account);
        let share = self.share(account);
        let _permit = waiting_for_slot(async {
            if let Ok(permit) = share.try_acquire_owned() {
                return permit;
            }
            out_of_time().await;
            unreachable!("it never ends")
        })
        .await;
        Ok(run_local(&request))
    }
}

/// `POST /envelopes` of `account` with `definition`, with the answer's
/// headers.
async fn post_envelope(
    e: &Env,
    account: AccountId,
    token: &str,
    definition: &Value,
) -> (StatusCode, HeaderMap, Value) {
    let path = account_path(account, "/envelopes");
    e.call(
        "Envelopes_PostEnvelopes",
        Method::POST,
        &path,
        Some(token),
        Some(definition),
    )
    .await
}

/// #73 (spec §1): a send of account A while A holds its share of the send
/// slots waits for that share, so when the budget ends it answers `503` with
/// `Retry-After: 5` and no body; a send of account B in the same state goes
/// through. Each request runs for the account of its call.
#[tokio::test]
async fn send_waits_for_its_accounts_share() {
    let renderer = Arc::new(ShareRenderer::default());
    let worker: Arc<dyn Renderer> = renderer.clone();
    let preparer = WorkerPreparer::new(worker, BuildId::new(TEST_BUILD));
    let config = ApiConfig {
        send_budget_secs: LONG_BUDGET_SECS,
        ..ApiConfig::default()
    };
    let e = env_full(config, Some(Arc::new(preparer))).await;
    let token_a = e.token_a(&e.sender_a).await;
    e.add_member(e.sender_a.id, e.b.id, Builtin::Sender).await;
    let token_b = e.token(&e.sender_a, e.b.id, &["signature"]).await;
    let doc = inline_doc(1, &common::pdf::letter());
    let sent = definition("sent", vec![doc], json!({}));

    // A holds its share, as while a send of its own is at work.
    let held = renderer
        .share(e.a.id)
        .try_acquire_owned()
        .expect("A's share is free");
    let got = post_envelope(&e, e.a.id, &token_a, &sent).await;
    assert_busy(&got);
    assert_eq!(renderer.seen(), vec![e.a.id]);

    // B's send goes through, A's share still held.
    let got = post_envelope(&e, e.b.id, &token_b, &sent).await;
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.2);
    assert_eq!(got.2["status"], "sent");
    let seen = renderer.seen();
    assert!(seen.len() > 1, "{seen:?}");
    assert!(
        seen[1..].iter().all(|account| *account == e.b.id),
        "{seen:?}"
    );
    drop(held);
}

/// Each file of the completion trial counts while it is in flight and waits
/// on `gate`, which stays closed until a second file is in flight at the
/// same time, and then opens for good. If none comes, the budget ends.
/// Records the account in scope. Everything else is a [`LocalRenderer`]'s. Two send slots, so one account's share is one
/// (#73, §1).
struct GatedFiles {
    local: Arc<LocalRenderer>,
    gate: Semaphore,
    in_flight: AtomicUsize,
    most: AtomicUsize,
    opened: AtomicBool,
    accounts: Mutex<Vec<Option<AccountId>>>,
}

impl GatedFiles {
    async fn file<T>(&self, work: impl Future<Output = T>) -> T {
        self.accounts.lock().unwrap().push(send_account());
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(now, Ordering::SeqCst);
        if now >= 2 && !self.opened.swap(true, Ordering::SeqCst) {
            // A trial wider than the share: let every file through, once.
            self.gate.add_permits(Semaphore::MAX_PERMITS / 2);
        }
        // Real time for a second file to come. Too little of it on a slow
        // machine can hide a wider trial, never fail a right one.
        let alone = async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            out_of_time().await;
        };
        tokio::select! {
            open = self.gate.acquire() => open.unwrap().forget(),
            () = alone => unreachable!("it never ends"),
        }
        let done = work.await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        done
    }
}

#[async_trait]
impl Renderer for GatedFiles {
    fn send_workers(&self) -> usize {
        2
    }

    fn completion_enabled(&self) -> bool {
        true
    }

    async fn run(&self, request: RenderRequest) -> Result<RenderOutput, RenderError> {
        self.local.run(request).await
    }

    async fn flatten(&self, source: &[u8]) -> Result<signxline_pdf::Flattened, RenderError> {
        self.local.flatten(source).await
    }

    async fn make_file(&self, job: &FileJob) -> Result<(Vec<u8>, Space), RenderError> {
        self.file(self.local.make_file(job)).await
    }

    async fn verify_file(&self, job: &FileJob, bytes: &[u8]) -> Result<Space, RenderError> {
        self.file(self.local.verify_file(job, bytes)).await
    }
}

/// #73 (spec §1): the completion trial of a send runs no more documents at
/// once than the account's share of the send slots, here one of two.
///
/// Each document's file first lays out its fonts on a blocking thread, so
/// the files of a trial do not reach the renderer within one poll. The gate
/// therefore stays closed until a second file is in flight: with the trial
/// at its share that never happens: the first file waits alone, then ends
/// the budget, and the send is stored held, waiting for its trial in a job
/// (#83), with the gate still unopened. A trial of two at once would bring
/// the second file to the gate and open it. Each file runs for the sender's
/// account, without which the pool refuses it.
#[tokio::test]
async fn trial_width_is_the_share() {
    let gated = Arc::new(GatedFiles {
        local: LocalRenderer::new(),
        gate: Semaphore::new(0),
        in_flight: AtomicUsize::new(0),
        most: AtomicUsize::new(0),
        opened: AtomicBool::new(false),
        accounts: Mutex::default(),
    });
    let renderer: Arc<dyn Renderer> = gated.clone();
    let config = ApiConfig {
        send_budget_secs: LONG_BUDGET_SECS,
        ..ApiConfig::default()
    };
    let e = env_built(config, move |state| {
        state.preparer = Arc::new(WorkerPreparer::new(
            renderer.clone(),
            BuildId::new(TEST_BUILD),
        ));
        state.renderer = renderer;
    })
    .await;
    let token = e.token_a(&e.sender_a).await;
    let documents = (1..=3).map(|n| inline_doc(n, &letter_hello())).collect();
    let body = definition("sent", documents, json!({}));
    let got = create(&e, &token, &body).await;
    // One file came to the gate, and no second one joined it.
    assert_eq!(gated.most.load(Ordering::SeqCst), 1, "files at once");
    assert_eq!(*gated.accounts.lock().unwrap(), vec![Some(e.a.id)]);
    assert!(!gated.opened.load(Ordering::SeqCst), "the gate opened");
    assert_eq!(got.0, StatusCode::CREATED, "{:?}", got.1);
    assert_eq!(got.1["status"], "sent");
    assert_eq!(e.envelope_count().await, 1);
}

/// Refuses a send slot as the pool does when no account is in scope
/// (`RenderFailure::NoAccount`): in `run` if `in_run`, else in `flatten`;
/// everything else is a [`LocalRenderer`]'s. With completion on, so that a
/// send's preparation flattens each new document after its first request.
struct NoAccountRenderer {
    local: Arc<LocalRenderer>,
    in_run: bool,
    flattens: AtomicUsize,
}

fn no_account() -> RenderError {
    RenderError {
        at: 0,
        failure: RenderFailure::NoAccount,
    }
}

#[async_trait]
impl Renderer for NoAccountRenderer {
    fn completion_enabled(&self) -> bool {
        true
    }

    async fn run(&self, request: RenderRequest) -> Result<RenderOutput, RenderError> {
        if self.in_run {
            return Err(no_account());
        }
        self.local.run(request).await
    }

    async fn flatten(&self, _source: &[u8]) -> Result<signxline_pdf::Flattened, RenderError> {
        self.flattens.fetch_add(1, Ordering::SeqCst);
        Err(no_account())
    }
}

/// #73 (spec §1): a send slot asked for with no account is a fault of the
/// server, never a busy one: a send whose preparation meets
/// `RenderFailure::NoAccount`, in a worker request or in the flatten of a
/// new document, answers `500`, not `503`, and nothing is stored.
#[tokio::test]
async fn send_slot_without_account_is_500() {
    for in_run in [true, false] {
        let renderer = Arc::new(NoAccountRenderer {
            local: LocalRenderer::new(),
            in_run,
            flattens: AtomicUsize::new(0),
        });
        let worker: Arc<dyn Renderer> = renderer.clone();
        let e = env_built(ApiConfig::default(), move |state| {
            state.preparer = Arc::new(WorkerPreparer::new(
                worker.clone(),
                BuildId::new(TEST_BUILD),
            ));
            state.renderer = worker;
        })
        .await;
        let token = e.token_a(&e.sender_a).await;
        let body = definition("sent", vec![inline_doc(1, &letter_hello())], json!({}));
        let got = post_envelope(&e, e.a.id, &token, &body).await;
        assert_eq!(
            got.0,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{in_run}: {}",
            got.2
        );
        assert!(got.1.get(header::RETRY_AFTER).is_none(), "{in_run}");
        assert_eq!(got.2, Value::Null, "{in_run}: a body");
        // Refused where it was asked for: in the request, or in the
        // flatten after the request was answered.
        let flattens = if in_run { 0 } else { 1 };
        assert_eq!(renderer.flattens.load(Ordering::SeqCst), flattens);
        assert_eq!(e.envelope_count().await, 0, "{in_run}");
        assert_eq!(e.blob_count(), 0, "{in_run}");
    }
}
