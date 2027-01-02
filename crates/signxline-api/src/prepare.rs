//! The preparation hook (Plan 1.3 spec §8.4; Plan 1.4b spec §9, §11.1): a
//! [`Preparer`] takes the work of an envelope being sent ([`PrepareWork`]:
//! its documents, its pending anchor sources, its fixed tabs) and returns
//! what preparing it gave ([`Preparation`]): per document its pages, the
//! working copies of the documents transformed again, the placed anchor
//! tabs, the transformed tabs and the values `tabLabel` matching gives to
//! sender tabs; or an error with the `documentId`. It gets PDFs only: what
//! is not one has been converted (Plan 1.7).
//!
//! [`HeaderCheck`] only checks the PDF header and returns no pages: tests of
//! Plan 1.3 keep it. [`WorkerPreparer`] is the server's: it runs spec §9.1
//! steps 1 to 3 with the render worker and core; in
//! [`PrepareMode::AfterSend`] (spec §9.4, Task 9d) only `Open` on a document
//! without stored pages, `FindAnchors` and the fixed-tab check. A send runs it under
//! the send's budget (`api.send_budget_secs`, more with documents to
//! convert); a timeout answers `UNABLE_TO_LOAD_DOCUMENT` with the first
//! document's `documentId` (Plan 1.3, D-0006).
//!
//! Whatever the preparer, the send checks that the preparation answers the
//! whole work before it writes anything ([`check_complete`]), and builds its
//! rows ([`plan_write`]); the write itself is `write.rs`'s.
//!
//! No document leaves its place: every type here that holds a value, a
//! label, an anchor string or document bytes has a hand-written `Debug` of
//! IDs, counts and lengths, and every error names a document ID or a path
//! of our own (spec §13).

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Bytes;
use signxline_core::geometry::{PageBox, on_page, onto_page};
use signxline_core::tabs::anchor::{
    AnchorError, AnchorSource, MatchBoxes, PlacedAnchor, absent, queries, resolve,
};
use signxline_core::tabs::transform::{
    FieldRecord, RecipientRef, SenderLabel, SenderTab, TransformError, map_fields,
    transform_recipient,
};
use signxline_core::tabs::{
    AnchorSpec, MAX_TABS_PER_ENVELOPE, Placement, Tab, TabProps, TabSwitches, TabType,
};
use signxline_core::{BlobId, EnvelopeId, PageId, TabId};
use signxline_store::{
    Account, AnchorSourceRow, BlobMeta, Derived, DocumentPrepRow, PageRow, SourceState, TabKind,
    TabOrigin, TabPosition, TabRow,
};

use crate::account_settings::tab_setting;
use crate::error::ApiError;
use crate::intake::PDF_CONTENT_TYPE;
use crate::render::{
    Call, PdfFailure, RenderError, RenderFailure, RenderKind, RenderOutput, RenderRequest,
    Renderer, Reply, Slot,
};
use crate::state::{ApiState, BuildId};
use crate::write::{DocumentPrepWrite, PreparationWrite};

/// The start of every PDF file (ISO 32000-2 §7.5.2). Intake checks it on
/// every document it receives, a draft's included (plan Task 7).
pub const PDF_HEADER: &[u8] = b"%PDF-";

/// The text the stamp check stamps: the length of the envelope ID that
/// 1.6 stamps (spec §9.3).
pub const STAMP_TEXT: &str = "00000000-0000-0000-0000-000000000000";

/// The most widgets one `form_fields` reply may hold: one past the
/// envelope's tab limit, so that core refuses the 10,001st (spec §10.2).
pub const MAX_FIELDS: u32 = 10_001;

/// The largest `form_fields` reply (spec §10.2).
pub const MAX_FIELDS_REPLY_BYTES: u64 = 8 << 20;

/// The most matches of one query a `find_anchors` reply may hold: one past
/// the per-source limit, so that core refuses the 1001st (spec §6.5).
pub const MAX_MATCHES_PER_QUERY: u32 = 1001;

/// The most matches of all queries of one `find_anchors` reply.
pub const MAX_MATCHES_TOTAL: u32 = 10_001;

/// The audit action of a preparation (spec §9.1): document IDs only.
pub const PREPARE_ACTION: &str = "prepare";

/// One document to prepare. `Debug` shows the content's length only, never
/// a byte of it.
#[derive(Clone)]
pub struct PreparedInput {
    /// The caller's `documentId`.
    pub document_id: u32,
    /// The extension the document is read as (`pdf`).
    pub file_extension: String,
    /// The decoded content.
    pub bytes: Bytes,
}

impl fmt::Debug for PreparedInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedInput")
            .field("document_id", &self.document_id)
            .field("file_extension", &self.file_extension)
            .field("bytes_len", &self.bytes.len())
            .finish()
    }
}

/// A page's size, in PDF points of the displayed page, and its rotation in
/// degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageSize {
    pub width: f64,
    pub height: f64,
    pub rotation: u16,
}

/// A prepared document: its `documentId` and its pages, in order (none
/// from [`HeaderCheck`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Prepared {
    pub document_id: u32,
    pub pages: Vec<PageSize>,
}

// -------------------------------------------------------------------- work

/// Why a preparation runs: the slot its worker requests take (spec §10.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrepareMode {
    /// A send, or a create with `status=sent`, inline.
    Send,
    /// The `prepare_envelope` job of a draft (Task 10).
    Job,
    /// Tabs added after the send (spec §9.4, Task 9d).
    AfterSend,
}

/// One document of the work. `input` holds the bytes the request reads:
/// the original when the work transforms it, else its working copy if it
/// has one (review round 7, M1).
#[derive(Clone)]
pub struct DocumentWork {
    pub input: PreparedInput,
    /// The work transforms its form fields (`transformPdfFields`).
    pub transform: bool,
    /// Its `assignTabsToRecipientId`.
    pub assign_to: Option<u32>,
    /// Marked prepared by this build (on a draft): only its pending
    /// anchors, if any, are searched.
    pub prepared: bool,
    /// Its stored pages, when it is marked prepared.
    pub pages: Option<Vec<PageBox>>,
}

impl fmt::Debug for DocumentWork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocumentWork")
            .field("input", &self.input)
            .field("transform", &self.transform)
            .field("assign_to", &self.assign_to)
            .field("prepared", &self.prepared)
            .field("pages", &self.pages.as_ref().map(Vec::len))
            .finish()
    }
}

/// A pending anchor source: its `tabId`, holder and anchor. `Debug` shows
/// the IDs and what [`AnchorSpec`]'s own `Debug` shows (the text by its
/// length).
#[derive(Clone)]
pub struct AnchorSourceWork {
    pub source_id: TabId,
    pub recipient_id: u32,
    pub spec: AnchorSpec,
}

impl fmt::Debug for AnchorSourceWork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnchorSourceWork")
            .field("source_id", &self.source_id)
            .field("recipient_id", &self.recipient_id)
            .field("spec", &self.spec)
            .finish()
    }
}

/// A fixed tab (or radio) to check against its page.
#[derive(Clone, Debug)]
pub struct FixedTabWork {
    pub tab_id: TabId,
    pub document_id: u32,
    pub page: u32,
    pub x: i64,
    pub y: i64,
}

/// A tab of the sender for `tabLabel` matching (spec §7.3): a fixed tab, a
/// pending source, or the tabs of a source placed before that have one
/// label, under the ID of one of them. `Debug` shows no label.
#[derive(Clone)]
pub struct SenderWork {
    pub tab_id: TabId,
    pub label: String,
    pub tab: SenderTab,
}

impl fmt::Debug for SenderWork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SenderWork")
            .field("tab_id", &self.tab_id)
            .field("label_len", &self.label.len())
            .field("tab", &self.tab)
            .finish()
    }
}

/// What a preparation has to do (spec §9.1 step 1). `Debug` shows IDs,
/// counts and lengths only.
#[derive(Clone)]
pub struct PrepareWork {
    pub mode: PrepareMode,
    pub documents: Vec<DocumentWork>,
    /// The pending anchor sources, in source order.
    pub sources: Vec<AnchorSourceWork>,
    /// The fixed tabs to check against their pages.
    pub fixed: Vec<FixedTabWork>,
    /// The sender's tabs, not the transformed tabs nor radios (review round
    /// 8, S1).
    pub senders: Vec<SenderWork>,
    pub recipients: Vec<RecipientRef>,
    /// The types that a form's fields can become.
    pub switches: TabSwitches,
    /// The envelope's tabs that stay, other than the pending sources and
    /// the transformed tabs made again (a radio group's own row is not
    /// counted, its radios are).
    pub stored_tab_count: usize,
    /// The migration's block (spec §9.2): preparation fails at once with it.
    pub blocked: Option<(ApiError, u32)>,
}

impl PrepareWork {
    /// The work of these documents only, none of them marked, for test
    /// doubles and [`HeaderCheck`]'s tests.
    pub fn of(docs: &[PreparedInput]) -> PrepareWork {
        PrepareWork {
            mode: PrepareMode::Send,
            documents: docs
                .iter()
                .map(|input| DocumentWork {
                    input: input.clone(),
                    transform: false,
                    assign_to: None,
                    prepared: false,
                    pages: None,
                })
                .collect(),
            sources: Vec::new(),
            fixed: Vec::new(),
            senders: Vec::new(),
            recipients: Vec::new(),
            switches: TabSwitches::ON,
            stored_tab_count: 0,
            blocked: None,
        }
    }

    /// The documents' inputs, in order, for test doubles.
    pub fn inputs(&self) -> Vec<PreparedInput> {
        self.documents.iter().map(|d| d.input.clone()).collect()
    }

    /// The first document's ID, or 0: what an error names that has no
    /// document of its own.
    fn first_document(&self) -> u32 {
        self.documents.first().map_or(0, |d| d.input.document_id)
    }
}

impl fmt::Debug for PrepareWork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrepareWork")
            .field("mode", &self.mode)
            .field("documents", &self.documents)
            .field("sources", &self.sources)
            .field("fixed", &self.fixed)
            .field("senders", &self.senders)
            .field("recipients", &self.recipients)
            .field("switches", &self.switches)
            .field("stored_tab_count", &self.stored_tab_count)
            .field("blocked", &self.blocked)
            .finish()
    }
}

/// One tab placed from an anchor source.
pub type PlacedTab = PlacedAnchor;

/// What a preparation gave (spec §11.1). A `working_copies` entry names
/// every document transformed again, with `None` when its fields gave no
/// working copy (`Unchanged`). `Debug` shows IDs, counts and lengths only.
#[derive(Clone, Default)]
pub struct Preparation {
    pub documents: Vec<Prepared>,
    pub flattened: BTreeMap<u32, (u32, bool)>,
    pub working_copies: Vec<(u32, Option<Bytes>)>,
    pub placed: Vec<PlacedTab>,
    pub absent_sources: Vec<TabId>,
    /// The transformed tabs of each document transformed again, in its
    /// fields' order.
    pub transformed: Vec<(u32, Vec<Tab>)>,
    /// A checked value for a sender tab (a fixed tab, or a source and every
    /// tab placed from it), from `tabLabel` matching.
    pub sender_values: Vec<(TabId, String, Vec<u32>)>,
    /// The sender's tabs that took a field, by the ID of their
    /// [`SenderWork`], and the absent sources that would have.
    pub met_fields: Vec<TabId>,
}

impl Preparation {
    /// Documents only: what [`HeaderCheck`] and test doubles give.
    pub fn of(documents: Vec<Prepared>) -> Preparation {
        Preparation {
            documents,
            ..Preparation::default()
        }
    }
}

impl fmt::Debug for Preparation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let copies: Vec<(u32, Option<usize>)> = self
            .working_copies
            .iter()
            .map(|(id, bytes)| (*id, bytes.as_ref().map(Bytes::len)))
            .collect();
        let transformed: Vec<(u32, usize)> = self
            .transformed
            .iter()
            .map(|(id, tabs)| (*id, tabs.len()))
            .collect();
        let values: Vec<(TabId, usize)> = self
            .sender_values
            .iter()
            .map(|(id, value, _)| (*id, value.len()))
            .collect();
        f.debug_struct("Preparation")
            .field("documents", &self.documents)
            .field("working_copies", &copies)
            .field("placed", &self.placed)
            .field("absent_sources", &self.absent_sources)
            .field("transformed", &transformed)
            .field("sender_values", &values)
            .field("met_fields", &self.met_fields)
            .finish()
    }
}

/// Prepares an envelope's documents (spec §9.1, §11.1). On failure it
/// returns the error to answer with and the `documentId` it is about.
#[async_trait]
pub trait Preparer: Send + Sync {
    fn trial(&self) -> bool {
        false
    }
    /// When the completion trial of a call whose time ends at `deadline`
    /// must be over. Tests make a trial run out of time with it (#83).
    fn trial_deadline(&self, deadline: tokio::time::Instant) -> tokio::time::Instant {
        deadline
    }
    async fn prepare(&self, work: &PrepareWork) -> Result<Preparation, (ApiError, u32)>;
}

/// Plan 1.3's preparer: every document must start with `%PDF-`. The first
/// that does not is `PDF_VALIDATION_FAILED` with its `documentId`. It gives
/// no pages, places no anchor and transforms nothing, so a send of an
/// envelope with tabs fails closed through it ([`check_complete`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct HeaderCheck;

#[async_trait]
impl Preparer for HeaderCheck {
    async fn prepare(&self, work: &PrepareWork) -> Result<Preparation, (ApiError, u32)> {
        if let Some(blocked) = &work.blocked {
            return Err(blocked.clone());
        }
        work.documents
            .iter()
            .map(|doc| {
                let document_id = doc.input.document_id;
                if doc.input.bytes.starts_with(PDF_HEADER) {
                    Ok(Prepared {
                        document_id,
                        pages: Vec::new(),
                    })
                } else {
                    Err((ApiError::PdfValidationFailed { document_id }, document_id))
                }
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Preparation::of)
    }
}

// ------------------------------------------------------- the worker's one

/// `INVALID_REQUEST_PARAMETER` on a document: the message names the
/// document, never a field, a label or a value.
// READING: there is no variant that names a document with this code, so the
// path of our own `document <id>` names it.
pub fn invalid_on(document_id: u32) -> ApiError {
    ApiError::InvalidParameterAt {
        path: format!("document {document_id}"),
    }
}

/// The server's preparer (spec §9.1 steps 1 to 3): one worker request per
/// document that needs one, then core's anchors, transform and fixed-tab
/// check. The first error stops it.
pub struct WorkerPreparer {
    renderer: Arc<dyn Renderer>,
    build: BuildId,
}

impl WorkerPreparer {
    pub fn new(renderer: Arc<dyn Renderer>, build: BuildId) -> WorkerPreparer {
        WorkerPreparer { renderer, build }
    }
}

impl fmt::Debug for WorkerPreparer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerPreparer")
            .field("build", &self.build)
            .finish_non_exhaustive()
    }
}

/// What one document's request gave.
struct DocRun {
    document_id: u32,
    pages: Option<Vec<PageBox>>,
    fields: Option<Vec<FieldRecord>>,
    /// `Some` once `RemoveFormFields` answered: its bytes, or `None` for
    /// `Unchanged`.
    rewritten: Option<Option<Bytes>>,
    matches: Option<Vec<Vec<MatchBoxes>>>,
}

#[async_trait]
impl Preparer for WorkerPreparer {
    fn trial(&self) -> bool {
        self.renderer.completion_enabled()
    }
    async fn prepare(&self, work: &PrepareWork) -> Result<Preparation, (ApiError, u32)> {
        let first = work.first_document();
        if let Some(blocked) = &work.blocked {
            return Err(blocked.clone());
        }
        let slot = match work.mode {
            PrepareMode::Job => Slot::Job,
            PrepareMode::Send | PrepareMode::AfterSend => Slot::Send,
        };
        // Every document searched gets every query, in this order, so that
        // `resolve` reads one list per query (brief point 3).
        let specs: Vec<&AnchorSpec> = work.sources.iter().map(|s| &s.spec).collect();
        let keys = queries(&specs).map_err(|_| (invalid_on(first), first))?;

        // After the send (spec §9.4) only `Open`, for a document without
        // stored pages, and `FindAnchors` run: no signature check, no
        // transform, no stamp check.
        let after_send = work.mode == PrepareMode::AfterSend;
        let mut flattened = BTreeMap::new();
        let mut runs = Vec::with_capacity(work.documents.len());
        for doc in &work.documents {
            let document_id = doc.input.document_id;
            let search = !keys.is_empty()
                && work
                    .sources
                    .iter()
                    .any(|s| s.spec.only_document.is_none_or(|d| d == document_id));
            if doc.prepared && !search {
                continue;
            }
            let mut calls = Vec::new();
            if !doc.prepared {
                calls.push(Call::Open);
            }
            if !doc.prepared && !after_send {
                calls.push(Call::HasSignatures);
                if doc.transform {
                    calls.push(Call::FormFields {
                        max_fields: MAX_FIELDS,
                        max_reply_bytes: MAX_FIELDS_REPLY_BYTES,
                    });
                    calls.push(Call::RemoveFormFields);
                }
            }
            let mut source = doc.input.bytes.clone();
            let mut before = None;
            if !doc.prepared && !after_send && self.renderer.completion_enabled() {
                let result = self
                    .renderer
                    .run(RenderRequest {
                        kind: RenderKind::Prepare,
                        slot,
                        document: source.clone(),
                        page_sizes: None,
                        calls: calls.clone(),
                        window_budget: None,
                    })
                    .await;
                let run = read_run(doc, &calls, result).map_err(|e| (e, document_id))?;
                let bytes = run
                    .rewritten
                    .as_ref()
                    .and_then(Option::as_ref)
                    .unwrap_or(&source);
                let flat = self.renderer.flatten(bytes).await.map_err(|e| {
                    (
                        match e.failure {
                            RenderFailure::Pdf(PdfFailure::Signed) => {
                                ApiError::UnableToLoadDocument { document_id }
                            }
                            RenderFailure::Pdf(_) => ApiError::PdfValidationFailed { document_id },
                            // A server fault: a `503` would invite a retry
                            // that can never succeed.
                            RenderFailure::NoAccount => {
                                ApiError::internal("prepare", &"a send slot without an account")
                            }
                            _ => ApiError::Busy,
                        },
                        document_id,
                    )
                })?;
                source = flat.bytes.into();
                flattened.insert(
                    document_id,
                    (flat.attachments_removed, flat.claim_removed, source.clone()),
                );
                before = Some(run);
                calls = vec![Call::Open];
            }
            if search {
                calls.push(Call::FindAnchors {
                    queries: keys.clone(),
                    max_per_query: MAX_MATCHES_PER_QUERY,
                    max_total: MAX_MATCHES_TOTAL,
                });
            }
            if !doc.prepared && !after_send {
                calls.push(Call::StampCheck {
                    text: STAMP_TEXT.to_owned(),
                });
            }
            let request = RenderRequest {
                kind: RenderKind::Prepare,
                slot,
                document: source,
                page_sizes: if doc.prepared {
                    doc.pages.clone()
                } else {
                    None
                },
                calls: calls.clone(),
                window_budget: None,
            };
            let result = self.renderer.run(request).await;
            let mut run = read_run(doc, &calls, result).map_err(|e| (e, document_id))?;
            if let Some(before) = before {
                run.fields = before.fields;
                run.rewritten = before.rewritten;
            }
            runs.push(run);
        }
        let mut prep = compute(work, runs)?;
        for (id, (n, claim, bytes)) in flattened {
            prep.flattened.insert(id, (n, claim));
            prep.working_copies.retain(|(d, _)| *d != id);
            prep.working_copies.push((id, Some(bytes)));
        }
        Ok(prep)
    }
}

/// The replies of one document's request, or the error its failure maps
/// to (spec §11.2, by the call in flight).
fn read_run(
    doc: &DocumentWork,
    calls: &[Call],
    result: Result<RenderOutput, RenderError>,
) -> Result<DocRun, ApiError> {
    let document_id = doc.input.document_id;
    let unable = ApiError::UnableToLoadDocument { document_id };
    let protocol = || ApiError::internal("prepare", &"the worker's replies do not fit the calls");
    let output = match result {
        Ok(output) => output,
        Err(RenderError { at, failure }) => {
            return Err(match failure {
                RenderFailure::Pdf(_)
                | RenderFailure::Protocol
                | RenderFailure::Unavailable
                | RenderFailure::NoAccount => {
                    ApiError::internal("prepare", &"the render worker failed")
                }
                RenderFailure::Busy => ApiError::Busy,
                RenderFailure::Cpu
                | RenderFailure::Wall
                | RenderFailure::TooLarge
                | RenderFailure::Aborted
                | RenderFailure::Crashed { .. } => {
                    // READING: a limit or a crash carries no replies, so once
                    // `HasSignatures` has answered on a document with the
                    // transform its answer is unknown; it may have been
                    // `Signed(true)`, which wins (spec §7.1).
                    let signatures = calls.iter().position(|c| *c == Call::HasSignatures);
                    if doc.transform && signatures.is_some_and(|i| at > i) {
                        unable
                    } else {
                        match calls.get(at).or(calls.last()) {
                            Some(Call::FindAnchors { .. }) => {
                                ApiError::AnchorTagProcessingFailure { document_id }
                            }
                            _ => ApiError::PdfValidationFailed { document_id },
                        }
                    }
                }
            });
        }
    };
    if output.replies.len() > calls.len() {
        return Err(protocol());
    }
    let mut run = DocRun {
        document_id,
        pages: None,
        fields: None,
        rewritten: None,
        matches: None,
    };
    for (call, reply) in calls.iter().zip(&output.replies) {
        match (call, reply) {
            // The library opens no document without pages (review of
            // WO-162, N3).
            (Call::Open, Reply::Pages(pages)) if pages.is_empty() => return Err(protocol()),
            (Call::Open, Reply::Pages(pages)) => run.pages = Some(pages.clone()),
            (Call::HasSignatures, Reply::Signed(signed)) => {
                if *signed {
                    // Wins over anything later (spec §7.1).
                    return Err(unable);
                }
            }
            (Call::FormFields { .. }, Reply::Fields(fields)) => run.fields = Some(fields.clone()),
            (Call::RemoveFormFields, Reply::Rewritten(bytes)) => {
                run.rewritten = Some(Some(bytes.clone()));
            }
            (Call::RemoveFormFields, Reply::Unchanged) => run.rewritten = Some(None),
            (Call::FindAnchors { queries, .. }, Reply::Matches(lists)) => {
                if lists.len() != queries.len() {
                    return Err(protocol());
                }
                run.matches = Some(lists.clone());
            }
            (Call::StampCheck { .. }, Reply::Stamped) => {}
            _ => return Err(protocol()),
        }
    }
    if let Some((at, failure)) = output.error {
        if at != output.replies.len() {
            return Err(protocol());
        }
        return Err(match failure {
            PdfFailure::TooManyMatches | PdfFailure::TooManyFields => invalid_on(document_id),
            _ => match calls.get(at) {
                Some(Call::FindAnchors { .. }) => {
                    ApiError::AnchorTagProcessingFailure { document_id }
                }
                Some(_) => ApiError::PdfValidationFailed { document_id },
                None => protocol(),
            },
        });
    }
    if output.replies.len() != calls.len() {
        return Err(protocol());
    }
    Ok(run)
}

/// How many tabs these count for: every tab, a radio group by its radios.
fn tab_count(tabs: &[Tab]) -> usize {
    tabs.iter()
        .map(|t| {
            if t.tab_type == TabType::RadioGroup {
                t.props.radios.len()
            } else {
                1
            }
        })
        .sum()
}

/// Whether every placement of these tabs (a group's radios) lies on
/// `pages`.
fn tabs_on_pages(tabs: &[Tab], pages: &[PageBox]) -> bool {
    let fits = |placement: &Placement| match placement {
        Placement::Fixed { page, x, y, .. } => pages
            .iter()
            .find(|p| p.number == *page)
            .is_some_and(|p| on_page(*x, *y, p)),
        Placement::Anchor(_) => false,
    };
    tabs.iter().all(|t| {
        if t.tab_type == TabType::RadioGroup {
            t.props.radios.iter().all(|r| fits(&r.placement))
        } else {
            fits(&t.placement)
        }
    })
}

/// A transform error as the API's (spec §7.2, §11.2).
fn transform_error(e: TransformError, document_id: u32) -> ApiError {
    match e {
        TransformError::Refused { tab_type } => {
            ApiError::NotImplementedInThisRelease { field: tab_type }
        }
        TransformError::SwitchedOff { tab_type } => ApiError::AccountLacksPermissions {
            setting: tab_setting(tab_type),
        },
        TransformError::Invalid { .. } | TransformError::NotASigner => invalid_on(document_id),
    }
}

/// An anchor error as the API's (spec §6.4, §6.5, §11.2).
fn anchor_error(e: AnchorError, first: u32) -> (ApiError, u32) {
    match e {
        AnchorError::OffPage { document_id }
        | AnchorError::TooManyMatches { document_id }
        | AnchorError::TooManyTabs { document_id } => (invalid_on(document_id), document_id),
        AnchorError::NotFound { first_document } => {
            let document_id = if first_document == 0 {
                first
            } else {
                first_document
            };
            (
                ApiError::AnchorTabStringNotFound { document_id },
                document_id,
            )
        }
        AnchorError::Mismatch { document_id } => (
            ApiError::internal("prepare", &"the anchor matches do not fit the queries"),
            document_id,
        ),
        AnchorError::Text | AnchorError::TooManyQueries => (invalid_on(first), first),
    }
}

/// The sender's tabs by label, and the ID of the one tab of each label that
/// has only one. An `absent` source is dropped, so it takes no field.
fn by_label(
    senders: &[SenderWork],
    absent: &BTreeSet<TabId>,
) -> (BTreeMap<String, SenderLabel>, BTreeMap<String, TabId>) {
    let mut labels = BTreeMap::new();
    let mut owners = BTreeMap::new();
    for sender in senders.iter().filter(|s| !absent.contains(&s.tab_id)) {
        let label = &sender.label;
        if labels.contains_key(label) {
            labels.insert(label.clone(), SenderLabel::Several);
            owners.remove(label);
        } else {
            labels.insert(label.clone(), SenderLabel::One(sender.tab.clone()));
            owners.insert(label.clone(), sender.tab_id);
        }
    }
    (labels, owners)
}

/// Spec §9.1 step 3 on what the requests gave: the transforms, the anchors,
/// then the fixed-tab check. The first error stops it.
fn compute(work: &PrepareWork, runs: Vec<DocRun>) -> Result<Preparation, (ApiError, u32)> {
    let first = work.first_document();
    let mut out = Preparation::default();
    // The pages of every document: opened now, or stored for one marked.
    let mut pages_of: BTreeMap<u32, Vec<PageBox>> = BTreeMap::new();
    for doc in &work.documents {
        if doc.prepared
            && let Some(pages) = &doc.pages
        {
            pages_of.insert(doc.input.document_id, pages.clone());
        }
    }
    for run in &runs {
        if let Some(pages) = &run.pages {
            pages_of.insert(run.document_id, pages.clone());
            out.documents.push(Prepared {
                document_id: run.document_id,
                pages: pages
                    .iter()
                    .map(|p| PageSize {
                        width: p.width,
                        height: p.height,
                        rotation: p.rotation,
                    })
                    .collect(),
            });
        }
    }

    let sources: Vec<AnchorSource<'_>> = work
        .sources
        .iter()
        .map(|s| AnchorSource {
            tab_id: s.source_id,
            spec: &s.spec,
        })
        .collect();
    let per_document: Vec<(u32, Vec<Vec<MatchBoxes>>)> = runs
        .iter()
        .filter_map(|r| r.matches.clone().map(|m| (r.document_id, m)))
        .collect();
    let dropped = absent(&sources, &per_document).map_err(|e| anchor_error(e, first))?;
    let (labels, owners) = by_label(&work.senders, &dropped);
    let mut names: BTreeSet<&str> = BTreeSet::new();
    let mut taken: BTreeSet<String> = BTreeSet::new();

    // The transforms (spec §7).
    let mut total = work.stored_tab_count;
    let mut values: BTreeMap<String, (String, Vec<u32>)> = BTreeMap::new();
    for run in &runs {
        let document_id = run.document_id;
        let Some(doc) = work
            .documents
            .iter()
            .find(|d| d.input.document_id == document_id)
        else {
            return Err((
                ApiError::internal("prepare", &"a run of no document"),
                document_id,
            ));
        };
        // No transform runs after the send (spec §9.4).
        if !doc.transform || doc.prepared || work.mode == PrepareMode::AfterSend {
            continue;
        }
        let (Some(fields), Some(rewritten)) = (&run.fields, &run.rewritten) else {
            return Err((
                ApiError::internal("prepare", &"a transform without its fields"),
                document_id,
            ));
        };
        // The recipient is decided below, only when there are tabs (brief
        // point 4); it is no input of the mapping's checks.
        let pages = pages_of.get(&document_id).map_or(&[][..], Vec::as_slice);
        names.extend(fields.iter().map(|f| f.name.as_str()));
        // A widget partly on its page keeps its tab (D-0147).
        let fields: Vec<FieldRecord> = fields
            .iter()
            .cloned()
            .map(|mut field| {
                if let Some(page) = pages.iter().find(|p| p.number == field.page) {
                    field.bounds = onto_page(field.bounds, page);
                }
                field
            })
            .collect();
        let mapped = map_fields(document_id, &fields, &labels, 0, &work.switches)
            .map_err(|e| (transform_error(e, document_id), document_id))?;
        if !mapped.tabs.is_empty() {
            transform_recipient(doc.assign_to, &work.recipients)
                .map_err(|e| (transform_error(e, document_id), document_id))?;
            // READING: a transformed tab is checked against its page as a
            // fixed one is (fail closed).
            if !tabs_on_pages(&mapped.tabs, pages) {
                return Err((invalid_on(document_id), document_id));
            }
        }
        total += tab_count(&mapped.tabs);
        if total > MAX_TABS_PER_ENVELOPE {
            return Err((invalid_on(document_id), document_id));
        }
        for (label, value) in mapped.values_for_sender {
            match values.get_mut(&label) {
                // READING: two documents giving one sender tab two values
                // fail the later document (fail closed).
                Some((v, _)) if *v != value => return Err((invalid_on(document_id), document_id)),
                Some((_, docs)) => docs.push(document_id),
                None => {
                    values.insert(label, (value, vec![document_id]));
                }
            }
        }
        taken.extend(mapped.taken);
        out.working_copies.push((document_id, rewritten.clone()));
        out.transformed.push((document_id, mapped.tabs));
    }
    for (label, (value, docs)) in values {
        let Some(owner) = owners.get(&label) else {
            return Err((
                ApiError::internal("prepare", &"a matched label has no one sender tab"),
                first,
            ));
        };
        out.sender_values.push((*owner, value, docs));
    }
    out.met_fields = taken
        .iter()
        .filter_map(|l| owners.get(l).copied())
        .collect();
    let would_take = |s: &&SenderWork| {
        dropped.contains(&s.tab_id) && !s.label.is_empty() && names.contains(s.label.as_str())
    };
    out.met_fields
        .extend(work.senders.iter().filter(would_take).map(|s| s.tab_id));

    // The anchors (spec §6).
    if !sources.is_empty() {
        let pages: Vec<(u32, Vec<PageBox>)> =
            pages_of.iter().map(|(id, p)| (*id, p.clone())).collect();
        let resolved =
            resolve(&sources, &per_document, &pages, total).map_err(|e| anchor_error(e, first))?;
        out.placed = resolved.placed;
        out.absent_sources = resolved.absent;
    }

    // The fixed tabs against their pages (spec §5.3, reading 8). A document
    // without known pages is left to `check_complete`, which fails closed.
    for tab in &work.fixed {
        let Some(pages) = pages_of.get(&tab.document_id) else {
            continue;
        };
        let fits = pages
            .iter()
            .find(|p| p.number == tab.page)
            .is_some_and(|p| on_page(tab.x, tab.y, p));
        if !fits {
            return Err((invalid_on(tab.document_id), tab.document_id));
        }
    }
    Ok(out)
}

// --------------------------------------------------------- building work

/// Whether a tab has a value: for a `list`, a selected item.
fn has_value(tab_type: TabKind, value: &str, props: &TabProps) -> bool {
    if tab_type == TabKind::Tab(TabType::List) {
        props.list_items.iter().any(|i| i.selected)
    } else {
        !value.is_empty()
    }
}

/// The sender's tab a stored row or source is, for `tabLabel` matching.
fn sender_tab(tab_type: TabType, value: &str, props: &TabProps) -> SenderTab {
    SenderTab {
        tab_type,
        has_value: has_value(TabKind::Tab(tab_type), value, props),
        list_values: if tab_type == TabType::List {
            props.list_items.iter().map(|i| i.value.clone()).collect()
        } else {
            BTreeSet::new()
        },
    }
}

/// The work of an envelope (spec §9.1 step 1) from its documents' work and
/// its tabs and anchor sources as stored (or, on a create, as about to be).
pub(crate) fn build_work(
    mode: PrepareMode,
    documents: Vec<DocumentWork>,
    tabs: &[TabRow],
    sources: &[AnchorSourceRow],
    recipients: Vec<RecipientRef>,
    switches: TabSwitches,
    blocked: Option<(ApiError, u32)>,
) -> PrepareWork {
    let again: BTreeSet<u32> = documents
        .iter()
        .filter(|d| d.transform && !d.prepared)
        .map(|d| d.input.document_id)
        .collect();
    let pending: BTreeSet<TabId> = sources
        .iter()
        .filter(|s| s.state == SourceState::Pending)
        .map(|s| s.source_id)
        .collect();
    let group = TabKind::Tab(TabType::RadioGroup);
    let mut fixed = Vec::new();
    let mut senders = Vec::new();
    // The tabs of the placed sources, as one for each source and label: with
    // a value only if every one has it, and of a list the items that all
    // those without one have.
    let mut placed: BTreeMap<(TabId, &str), (TabId, SenderTab)> = BTreeMap::new();
    let mut stored = 0;
    for t in tabs {
        let stays = match t.origin {
            TabOrigin::Transform { document_id } => !again.contains(&document_id),
            TabOrigin::Anchor { source_id } => !pending.contains(&source_id),
            TabOrigin::Fixed => true,
        };
        if stays && t.tab_type != group {
            stored += 1;
        }
        if let TabOrigin::Anchor { source_id } = t.origin
            && let TabKind::Tab(tab_type) = t.tab_type
            && stays
        {
            let tab = sender_tab(tab_type, &t.value, &t.props);
            match placed.entry((source_id, &t.label)) {
                Entry::Vacant(slot) => {
                    slot.insert((t.tab_id, tab));
                }
                Entry::Occupied(mut slot) if !tab.has_value => {
                    let (_, one) = slot.get_mut();
                    if one.has_value {
                        *one = tab;
                    } else {
                        one.list_values.retain(|v| tab.list_values.contains(v));
                    }
                }
                Entry::Occupied(_) => {}
            }
        }
        if t.origin != TabOrigin::Fixed {
            continue;
        }
        if let (Some(document_id), Some(p)) = (t.document_id, t.position) {
            fixed.push(FixedTabWork {
                tab_id: t.tab_id,
                document_id,
                page: p.page,
                x: p.x,
                y: p.y,
            });
        }
        if let TabKind::Tab(tab_type) = t.tab_type {
            senders.push(SenderWork {
                tab_id: t.tab_id,
                label: t.label.clone(),
                tab: sender_tab(tab_type, &t.value, &t.props),
            });
        }
    }
    senders.extend(
        placed
            .into_iter()
            .map(|((_, label), (tab_id, tab))| SenderWork {
                tab_id,
                label: label.to_owned(),
                tab,
            }),
    );
    let mut work_sources = Vec::new();
    for s in sources.iter().filter(|s| s.state == SourceState::Pending) {
        if let TabKind::Tab(tab_type) = s.tab_type {
            senders.push(SenderWork {
                tab_id: s.source_id,
                label: s.fields.label.clone(),
                tab: sender_tab(tab_type, &s.fields.value, &s.fields.props),
            });
        }
        work_sources.push(AnchorSourceWork {
            source_id: s.source_id,
            recipient_id: s.recipient_id,
            spec: s.anchor.clone(),
        });
    }
    PrepareWork {
        mode,
        documents,
        sources: work_sources,
        fixed,
        senders,
        recipients,
        switches,
        stored_tab_count: stored,
        blocked,
    }
}

// ------------------------------------------------------------ the checks

/// The pages a fixed tab's document has for this preparation: in its
/// [`Prepared`], or stored for a document this build marked.
fn known_pages(work: &PrepareWork, prep: &Preparation, document_id: u32) -> Option<Vec<PageBox>> {
    if let Some(p) = prep
        .documents
        .iter()
        .find(|p| p.document_id == document_id)
        .filter(|p| !p.pages.is_empty())
    {
        return Some(
            p.pages
                .iter()
                .zip(1..)
                .map(|(s, number)| PageBox {
                    number,
                    width: s.width,
                    height: s.height,
                    rotation: s.rotation,
                })
                .collect(),
        );
    }
    work.documents
        .iter()
        .find(|d| d.input.document_id == document_id && d.prepared)
        .and_then(|d| d.pages.clone())
        .filter(|p| !p.is_empty())
}

/// Before any row is written (review round 10, S1; spec §9.1): the
/// preparation answers the whole work. Every document not marked has a
/// [`Prepared`]; every one with the transform a working-copy entry; every
/// pending source is placed or absent, and only absent when it may be;
/// every placed and fixed tab lies on a page of a document with pages; every
/// working copy is of a document the work transforms, one at most each.
/// Otherwise `500`, whatever the preparer was.
pub(crate) fn check_complete(work: &PrepareWork, prep: &Preparation) -> Result<(), ApiError> {
    let fault = |what: &'static str| Err(ApiError::internal("prepare", &what));
    for doc in work.documents.iter().filter(|d| !d.prepared) {
        let id = doc.input.document_id;
        if !prep.documents.iter().any(|p| p.document_id == id) {
            return fault("a document of the work was not prepared");
        }
        // READING: a document the work transforms must have been
        // transformed, `Unchanged` included (fail closed).
        if doc.transform && !prep.working_copies.iter().any(|(d, _)| *d == id) {
            return fault("a document of the work was not transformed");
        }
    }
    // A working copy only of a document the work transforms, one at most
    // each, so that none is put without its row (review of WO-162, S2).
    let mut copied = BTreeSet::new();
    for (id, _) in &prep.working_copies {
        let transformed = work.documents.iter().any(|d| {
            d.input.document_id == *id
                && (d.transform || prep.flattened.contains_key(id))
                && !d.prepared
        });
        if !transformed || !copied.insert(*id) {
            return fault("a working copy of no document the work transforms");
        }
    }
    let placed: BTreeSet<TabId> = prep.placed.iter().map(|p| p.source).collect();
    let absent: BTreeSet<TabId> = prep.absent_sources.iter().copied().collect();
    let sources: BTreeSet<TabId> = work.sources.iter().map(|s| s.source_id).collect();
    for source in &work.sources {
        let id = source.source_id;
        let absent = absent.contains(&id);
        if placed.contains(&id) == absent {
            return fault("an anchor source of the work was not answered once");
        }
        // Absent only where a missing anchor may be ignored (spec §6.4;
        // review of WO-162, S1).
        if absent && !source.spec.ignore_if_not_present {
            return fault("an anchor source was dropped that may not be");
        }
    }
    if !absent.is_subset(&sources) {
        return fault("an absent source of no source of the work");
    }
    if !placed.is_subset(&sources) {
        return fault("a placed tab of no source of the work");
    }
    let pages: BTreeMap<u32, Vec<PageBox>> = work
        .documents
        .iter()
        .map(|d| d.input.document_id)
        .chain(prep.documents.iter().map(|p| p.document_id))
        .filter_map(|id| Some((id, known_pages(work, prep, id)?)))
        .collect();
    let fits = |pages: &[PageBox], page: u32, x: i64, y: i64| {
        pages
            .iter()
            .find(|p| p.number == page)
            .is_some_and(|p| on_page(x, y, p))
    };
    for tab in &prep.placed {
        let at = &tab.position;
        let known = pages.get(&at.document_id);
        if !known.is_some_and(|pages| fits(pages, at.page, at.x, at.y)) {
            return fault("a placed tab lies off a known page");
        }
    }
    for tab in &work.fixed {
        let Some(pages) = pages.get(&tab.document_id) else {
            return fault("a fixed tab lies on a document without pages");
        };
        if !fits(pages, tab.page, tab.x, tab.y) {
            return fault("a fixed tab lies off its page");
        }
    }
    Ok(())
}

// ---------------------------------------------------------- the write plan

/// Puts each working copy of `prep` as a blob of `account`, the envelope's
/// (the caller's, or for the prepare job the one its payload names), with
/// no transaction open. On a failure the copies already put are deleted
/// again (best effort). The caller deletes them when its write does not
/// commit (brief point 8).
pub(crate) async fn put_working_copies(
    state: &ApiState,
    account: &Account,
    prep: &Preparation,
) -> Result<Vec<(u32, BlobMeta)>, ApiError> {
    let mut put: Vec<(u32, BlobMeta)> = Vec::new();
    for (document_id, bytes) in &prep.working_copies {
        let Some(bytes) = bytes else {
            continue;
        };
        match state.blobs.put(account, PDF_CONTENT_TYPE, bytes).await {
            Ok(meta) => put.push((*document_id, meta)),
            Err(e) => {
                let err = ApiError::internal("blob put", &e);
                let metas: Vec<BlobMeta> = put.into_iter().map(|(_, m)| m).collect();
                crate::intake::discard(&state.blobs, &metas).await;
                return Err(err);
            }
        }
    }
    Ok(put)
}

/// What the write of a preparation needs beside the work and the result.
pub(crate) struct WriteInput<'a> {
    pub(crate) envelope_id: EnvelopeId,
    pub(crate) build: &'a BuildId,
    /// The documents' preparation state as stored (or, on a create, as
    /// about to be).
    pub(crate) preps: &'a [DocumentPrepRow],
    pub(crate) tabs: &'a [TabRow],
    pub(crate) sources: &'a [AnchorSourceRow],
    /// The blob of each working copy put for this write.
    pub(crate) working: &'a [(u32, BlobMeta)],
}

/// The rows of a document's transformed tabs for `holder`: a group's row
/// (no position) before its radios.
fn transformed_rows(
    envelope_id: EnvelopeId,
    holder: u32,
    document_id: u32,
    tabs: &[Tab],
) -> Result<Vec<TabRow>, ApiError> {
    let fault = || ApiError::internal("prepare", &"a transformed tab of the wrong shape");
    let origin = TabOrigin::Transform { document_id };
    let mut rows = Vec::new();
    for tab in tabs {
        if tab.tab_type == TabType::RadioGroup {
            rows.push(TabRow {
                envelope_id,
                tab_id: tab.tab_id,
                recipient_id: holder,
                tab_type: TabKind::Tab(TabType::RadioGroup),
                parent_tab_id: None,
                origin,
                document_id: Some(document_id),
                position: None,
                label: tab.label.clone(),
                value: tab.value.clone(),
                original_value: None,
                locked: tab.locked,
                required: tab.required,
                tab_order: tab.tab_order,
                props: TabProps {
                    radios: Vec::new(),
                    ..tab.props.clone()
                },
                seq: 0,
            });
            for radio in &tab.props.radios {
                let Placement::Fixed {
                    document_id: on,
                    page,
                    x,
                    y,
                } = radio.placement
                else {
                    return Err(fault());
                };
                if on != document_id {
                    return Err(fault());
                }
                rows.push(TabRow {
                    envelope_id,
                    tab_id: radio.tab_id,
                    recipient_id: holder,
                    tab_type: TabKind::Radio,
                    parent_tab_id: Some(tab.tab_id),
                    origin,
                    document_id: Some(document_id),
                    position: Some(TabPosition {
                        page,
                        x,
                        y,
                        width: radio.width,
                        height: radio.height,
                    }),
                    label: String::new(),
                    value: radio.value.clone(),
                    original_value: None,
                    locked: radio.locked,
                    required: radio.required,
                    tab_order: None,
                    props: TabProps {
                        selected: Some(radio.selected),
                        ..TabProps::default()
                    },
                    seq: 0,
                });
            }
            continue;
        }
        let Placement::Fixed {
            document_id: on,
            page,
            x,
            y,
        } = tab.placement
        else {
            return Err(fault());
        };
        let (Some(width), Some(height)) = (tab.width, tab.height) else {
            return Err(fault());
        };
        if on != document_id {
            return Err(fault());
        }
        rows.push(TabRow {
            envelope_id,
            tab_id: tab.tab_id,
            recipient_id: holder,
            tab_type: TabKind::Tab(tab.tab_type),
            parent_tab_id: None,
            origin,
            document_id: Some(document_id),
            position: Some(TabPosition {
                page,
                x,
                y,
                width,
                height,
            }),
            label: tab.label.clone(),
            value: tab.value.clone(),
            original_value: None,
            locked: tab.locked,
            required: tab.required,
            tab_order: tab.tab_order,
            props: tab.props.clone(),
            seq: 0,
        });
    }
    Ok(rows)
}

/// Gives a sender tab of `tab_type` the value `value` of a form field: for
/// a `list`, the item with that value is selected and every other one is
/// not.
fn set_value(
    docs: &[u32],
    tab_type: TabKind,
    value: &str,
    row_value: &mut String,
    props: &mut TabProps,
) -> Result<(), ApiError> {
    if tab_type == TabKind::Tab(TabType::List) {
        if !props.list_items.iter().any(|i| i.value == value) {
            return Err(ApiError::internal("prepare", &"a list has no such item"));
        }
        let mut chosen = false;
        for item in &mut props.list_items {
            item.selected = !chosen && item.value == value;
            chosen |= item.selected;
        }
    }
    *row_value = value.to_owned();
    props.from_field = true;
    props.field_documents = docs.to_vec();
    Ok(())
}

/// Takes the value a form field gave ([`set_value`]) back: a `list` then
/// has no item selected.
pub(crate) fn take_back_value(row_value: &mut String, props: &mut TabProps) {
    row_value.clear();
    for item in &mut props.list_items {
        item.selected = false;
    }
    props.from_field = false;
    props.field_documents.clear();
}

/// The radio groups that have a selected radio, while anchored radios are
/// placed in them: each match of a source would else be selected, or one
/// beside a selected radio that stayed (D-0146).
pub(crate) struct Chosen(BTreeSet<TabId>);

impl Chosen {
    /// From the groups' radios that are there already.
    pub(crate) fn of<'a>(tabs: impl IntoIterator<Item = &'a TabRow>) -> Chosen {
        let selected = tabs
            .into_iter()
            .filter(|t| t.tab_type == TabKind::Radio && t.props.selected == Some(true));
        Chosen(selected.filter_map(|t| t.parent_tab_id).collect())
    }

    /// The props of the next tab placed from `source`: a radio is selected
    /// only as the first of its group.
    pub(crate) fn props(&mut self, source: &AnchorSourceRow) -> TabProps {
        let mut props = source.fields.props.clone();
        if props.selected == Some(true)
            && let Some(group) = source.group_tab_id
            && !self.0.insert(group)
        {
            props.selected = Some(false);
        }
        props
    }
}

/// The rows a preparation writes (spec §9.1 step 4), after
/// [`check_complete`]. A document is marked prepared only when its
/// [`Prepared`] has at least one page. A transformed radio group whose
/// (`groupName`, `documentId`) its recipient already holds fails the
/// document (spec §7.2).
pub(crate) fn plan_write(
    input: &WriteInput<'_>,
    work: &PrepareWork,
    prep: &Preparation,
) -> Result<PreparationWrite, (ApiError, u32)> {
    let internal = |what: &'static str, id: u32| (ApiError::internal("prepare", &what), id);
    let envelope_id = input.envelope_id;
    let mut out = PreparationWrite::default();

    for doc in work.documents.iter().filter(|d| !d.prepared) {
        let id = doc.input.document_id;
        let stored = input
            .preps
            .iter()
            .find(|p| p.document_id == id)
            .cloned()
            .unwrap_or(DocumentPrepRow {
                document_id: id,
                transform_pdf_fields: false,
                assign_tabs_to_recipient_id: None,
                working_blob_id: None,
                omitted_files: None,
                prepared_build: None,
                page_count: None,
            });
        let pages = prep
            .documents
            .iter()
            .find(|p| p.document_id == id)
            .map(|p| p.pages.clone())
            .unwrap_or_default();
        let copy = prep.working_copies.iter().find(|(d, _)| *d == id);
        let mut write = DocumentPrepWrite {
            prep: stored.clone(),
            derived: None,
            working: None,
            pages: None,
            transformed: false,
            tabs: Vec::new(),
        };
        let had_copy = stored.working_blob_id.is_some();
        let mut next = stored;
        if let Some((_, bytes)) = copy {
            // Task 9c's write order, steps 1 and 2: the old working copy and
            // every cached image go when one was there; a first working copy
            // takes the images only.
            write.derived = if had_copy {
                Some(Derived::All)
            } else if bytes.is_some() {
                Some(Derived::Images)
            } else {
                None
            };
            write.transformed = doc.transform;
            next.omitted_files = prep.flattened.get(&id).map(|(n, _)| *n);
            if prep.flattened.get(&id).is_some_and(|(_, claim)| *claim) {
                tracing::info!(envelope=%envelope_id,document=id,"removed PDF conformance claim");
            }
            next.working_blob_id = match bytes {
                Some(_) => {
                    let meta = input
                        .working
                        .iter()
                        .find(|(d, _)| *d == id)
                        .map(|(_, m)| m.clone())
                        .ok_or_else(|| internal("a working copy was not put", id))?;
                    let blob: BlobId = meta.id;
                    write.working = Some(meta);
                    Some(blob)
                }
                None => None,
            };
            let tabs = prep
                .transformed
                .iter()
                .find(|(d, _)| *d == id)
                .map_or(&[][..], |(_, t)| t.as_slice());
            if !tabs.is_empty() {
                // Only when there are tabs (brief point 4).
                let holder = transform_recipient(doc.assign_to, &work.recipients)
                    .map_err(|e| (transform_error(e, id), id))?;
                let rows = transformed_rows(envelope_id, holder, id, tabs).map_err(|e| (e, id))?;
                // A group beside one its recipient holds on this document,
                // other than the transformed ones this write replaces.
                let group = TabKind::Tab(TabType::RadioGroup);
                let held: BTreeSet<&str> = input
                    .tabs
                    .iter()
                    .filter(|t| {
                        t.recipient_id == holder
                            && t.tab_type == group
                            && t.document_id == Some(id)
                            && t.origin != TabOrigin::Transform { document_id: id }
                    })
                    .map(|t| t.props.group_name.as_str())
                    .collect();
                let clash =
                    |r: &TabRow| r.tab_type == group && held.contains(r.props.group_name.as_str());
                if rows.iter().any(clash) {
                    return Err((invalid_on(id), id));
                }
                write.tabs = rows;
            }
        }
        if !pages.is_empty() {
            let count = u32::try_from(pages.len()).map_err(|_| internal("too many pages", id))?;
            next.prepared_build = Some(input.build.as_str().to_owned());
            next.page_count = Some(count);
            write.pages = Some(
                pages
                    .iter()
                    .zip(1..)
                    .map(|(p, page)| PageRow {
                        document_id: id,
                        page,
                        page_id: PageId::new(),
                        width: p.width,
                        height: p.height,
                        rotation: p.rotation,
                    })
                    .collect(),
            );
            out.marked.push(id);
        }
        if write.pages.is_none() && !write.transformed {
            continue;
        }
        write.prep = next;
        out.documents.push(write);
    }

    // The sender values (spec §7.3): on a fixed tab's row; on a source,
    // whose placed tabs take it below; or on every tab of a source placed
    // before that has the label and no value, and on that source.
    let tabs: BTreeMap<TabId, &TabRow> = input.tabs.iter().map(|t| (t.tab_id, t)).collect();
    let sources: BTreeMap<TabId, &AnchorSourceRow> =
        input.sources.iter().map(|s| (s.source_id, s)).collect();
    let source_of = |t: &TabRow| match t.origin {
        TabOrigin::Anchor { source_id } => Some(source_id),
        TabOrigin::Fixed | TabOrigin::Transform { .. } => None,
    };
    let mut of_label: BTreeMap<(TabId, &str), Vec<&TabRow>> = BTreeMap::new();
    for tab in input.tabs {
        if let Some(source_id) = source_of(tab) {
            of_label
                .entry((source_id, &tab.label))
                .or_default()
                .push(tab);
        }
    }
    // The sources that change, as they will be.
    let mut source_rows: BTreeMap<TabId, AnchorSourceRow> = BTreeMap::new();
    for id in &prep.met_fields {
        let source_id = tabs.get(id).map_or(Some(*id), |t| source_of(t));
        let source = source_id.and_then(|id| sources.get(&id));
        if let Some(source) = source.filter(|s| !s.fields.meets_field) {
            let mut source = (*source).clone();
            source.fields.meets_field = true;
            source_rows.insert(source.source_id, source);
        }
    }
    for (tab_id, value, docs) in &prep.sender_values {
        let mut source_id = Some(*tab_id);
        if let Some(named) = tabs.get(tab_id) {
            source_id = source_of(named);
            let same = source_id
                .and_then(|id| of_label.get(&(id, named.label.as_str())))
                .into_iter()
                .flatten()
                .filter(|t| !has_value(t.tab_type, &t.value, &t.props));
            let rows: Vec<&TabRow> = if source_id.is_some() {
                same.copied().collect()
            } else {
                vec![*named]
            };
            for row in rows {
                let mut row = row.clone();
                set_value(docs, row.tab_type, value, &mut row.value, &mut row.props)
                    .map_err(|e| (e, row.document_id.unwrap_or(0)))?;
                out.tab_updates.push(row);
            }
            // The source's list may have other items than the matches left,
            // when its first match was moved away: it then stays without.
            source_id = source_id.filter(|id| {
                sources.get(id).is_some_and(|s| {
                    let f = &s.fields;
                    f.label == named.label
                        && !has_value(s.tab_type, &f.value, &f.props)
                        && (s.tab_type != TabKind::Tab(TabType::List)
                            || f.props.list_items.iter().any(|i| i.value == *value))
                })
            });
        } else if !sources.contains_key(tab_id) {
            return Err(internal("a sender value of no tab", work.first_document()));
        }
        if let Some(stored) = source_id.and_then(|id| sources.get(&id)) {
            let source = source_rows
                .entry(stored.source_id)
                .or_insert_with(|| (*stored).clone());
            let fields = &mut source.fields;
            set_value(
                docs,
                source.tab_type,
                value,
                &mut fields.value,
                &mut fields.props,
            )
            .map_err(|e| (e, work.first_document()))?;
        }
    }

    // The placed anchor tabs (spec §6.3, §6.6), each with its source's
    // fields.
    let mut placed_sources = BTreeSet::new();
    let mut chosen = Chosen::of(input.tabs.iter().filter(|t| {
        // The tabs of a pending source are not there any more.
        let source = source_of(t).and_then(|id| sources.get(&id));
        source.is_none_or(|s| s.state != SourceState::Pending)
    }));
    for placed in &prep.placed {
        let document_id = placed.position.document_id;
        let source = source_rows
            .get(&placed.source)
            .or_else(|| sources.get(&placed.source).copied())
            .ok_or_else(|| internal("a placed tab of no source", document_id))?;
        if source.state != SourceState::Pending {
            return Err(internal(
                "a placed tab of a source not pending",
                document_id,
            ));
        }
        let (Some(width), Some(height)) = (source.fields.width, source.fields.height) else {
            return Err(internal("an anchor source has no size", document_id));
        };
        let radio = source.tab_type == TabKind::Radio;
        out.placed.push(TabRow {
            envelope_id,
            tab_id: placed.tab_id,
            recipient_id: source.recipient_id,
            tab_type: source.tab_type,
            parent_tab_id: if radio { source.group_tab_id } else { None },
            origin: TabOrigin::Anchor {
                source_id: source.source_id,
            },
            document_id: Some(document_id),
            position: Some(TabPosition {
                page: placed.position.page,
                x: placed.position.x,
                y: placed.position.y,
                width,
                height,
            }),
            label: source.fields.label.clone(),
            value: source.fields.value.clone(),
            original_value: None,
            locked: source.fields.locked,
            required: source.fields.required,
            tab_order: source.fields.tab_order,
            props: chosen.props(source),
            seq: 0,
        });
        if placed_sources.insert(placed.source) {
            out.placed_sources.push(placed.source);
        }
        if !out.marked.contains(&document_id) && !out.placed_documents.contains(&document_id) {
            out.placed_documents.push(document_id);
        }
    }
    out.source_updates = source_rows.into_values().collect();
    out.absent_sources = prep.absent_sources.clone();
    Ok(out)
}

/// Supply the final fixed, transformed and anchor rows together. A radio group
/// shares one answer across all documents containing its choices.
pub fn document_access(
    documents: &[u32],
    recipients: &[signxline_store::RecipientRow],
    tabs: &[TabRow],
    exclusions: &[(u32, u32)],
    overrides: &[(u32, u32, bool)],
) -> Result<Vec<signxline_core::visibility::AccessPair>, ApiError> {
    placement_access(documents, recipients, tabs, exclusions, overrides, false)
}

pub(crate) fn placement_access(
    documents: &[u32],
    recipients: &[signxline_store::RecipientRow],
    tabs: &[TabRow],
    exclusions: &[(u32, u32)],
    overrides: &[(u32, u32, bool)],
    draft: bool,
) -> Result<Vec<signxline_core::visibility::AccessPair>, ApiError> {
    use signxline_core::visibility::{AccessError, Placed, placement_matrix};
    let ids: BTreeMap<_, _> = recipients
        .iter()
        .map(|r| (r.recipient_id, r.recipient_id_guid))
        .collect();
    let guid = |id: u32| {
        ids.get(&id)
            .copied()
            .ok_or_else(|| ApiError::UnknownEnvelopeRecipient {
                recipient_id: id.to_string(),
            })
    };
    let document = |id| {
        if documents.contains(&id) {
            Ok(id)
        } else {
            Err(ApiError::DocumentDoesNotExist { document_id: id })
        }
    };
    let mut placed = Vec::new();
    let mut groups = BTreeMap::new();
    let mut dependencies = Vec::new();
    let mut values = Vec::new();
    for t in tabs {
        if let Some(d) = t.document_id {
            placed.push((guid(t.recipient_id)?, document(d)?));
            if t.props.from_field {
                // Older rows lack provenance. Any PDF could have supplied the value.
                let sources = if t.props.field_documents.is_empty() {
                    documents
                } else {
                    &t.props.field_documents
                };
                values.extend(sources.iter().map(|&source| (source, d)));
            }
            if let Some(group) = t.parent_tab_id
                && let Some(other) = groups.insert(group, d)
                && other != d
            {
                dependencies.push((other, d));
            }
        }
    }
    let roles = recipients
        .iter()
        .map(|r| (r.recipient_id_guid, r.kind))
        .collect::<Vec<_>>();
    let exclusions = exclusions
        .iter()
        .map(|&(r, d)| Ok((guid(r)?, document(d)?)))
        .collect::<Result<Vec<_>, ApiError>>()?;
    let overrides = overrides
        .iter()
        .map(|&(r, d, v)| Ok((guid(r)?, document(d)?, v)))
        .collect::<Result<Vec<_>, ApiError>>()?;
    let pairs = placement_matrix(
        &Placed {
            documents,
            recipients: &roles,
            tabs: &placed,
            dependencies: &dependencies,
        },
        &exclusions,
        &overrides,
        draft,
    )
    .map_err(|e| match e {
        AccessError::Invalid => ApiError::InvalidRequestParameter,
        _ => ApiError::internal("visibility", &"unresolved placement"),
    })?;
    // Checked here, to name the document.
    let allowed: BTreeMap<_, _> = pairs
        .iter()
        .map(|p| ((p.document_id, p.recipient_guid), p.allowed))
        .collect();
    for (source, document) in values {
        let sees = |d, r| allowed.get(&(d, r)).copied();
        if roles
            .iter()
            .any(|&(r, _)| sees(source, r) != sees(document, r))
        {
            return Err(ApiError::ValueOfOtherViewers {
                document_id: source,
            });
        }
    }
    Ok(pairs)
}

#[cfg(test)]
mod tests {
    use axum::body::Bytes;
    use signxline_core::tabs::anchor::PlacedPosition;
    use signxline_core::tabs::{Alignment, Units};

    use super::*;

    fn input(document_id: u32, bytes: &'static [u8]) -> PreparedInput {
        PreparedInput {
            document_id,
            file_extension: "pdf".to_owned(),
            bytes: Bytes::from_static(bytes),
        }
    }

    #[tokio::test]
    async fn header_check_accepts_pdf() {
        let docs = [input(1, b"%PDF-1.7\n%..."), input(7, b"%PDF-2.0")];
        assert_eq!(
            HeaderCheck
                .prepare(&PrepareWork::of(&docs))
                .await
                .unwrap()
                .documents,
            vec![
                Prepared {
                    document_id: 1,
                    pages: vec![]
                },
                Prepared {
                    document_id: 7,
                    pages: vec![]
                },
            ]
        );
    }

    #[tokio::test]
    async fn header_check_refuses_other_bytes() {
        let docs = [
            input(1, b"%PDF-1.7"),
            input(3, b"PDF-1.7"),
            input(4, b"not a pdf"),
        ];
        assert_eq!(
            HeaderCheck
                .prepare(&PrepareWork::of(&docs))
                .await
                .unwrap_err(),
            (ApiError::PdfValidationFailed { document_id: 3 }, 3)
        );
        assert_eq!(
            HeaderCheck
                .prepare(&PrepareWork::of(&[input(9, b"")]))
                .await
                .unwrap_err(),
            (ApiError::PdfValidationFailed { document_id: 9 }, 9)
        );
    }

    #[test]
    fn prepared_input_debug_holds_no_content() {
        let doc = input(5, b"%PDF-1.7 secret-marker-4711");
        let shown = format!("{doc:?}");
        assert!(!shown.contains("secret-marker"), "{shown}");
        assert!(!shown.contains("PDF"), "{shown}");
        assert!(!shown.contains("37, 80, 68, 70"), "{shown}");
        assert!(shown.contains("document_id: 5"), "{shown}");
        assert!(shown.contains("bytes_len: 27"), "{shown}");
    }

    const MARKER: &str = "MARKER-9c-31";

    fn spec(text: &str) -> AnchorSpec {
        AnchorSpec {
            text: text.to_owned(),
            x_offset: 0.0,
            y_offset: 0.0,
            units: Units::Pixels,
            ignore_if_not_present: false,
            case_sensitive: false,
            whole_word: false,
            allow_white_space: true,
            alignment: Alignment::Left,
            only_document: None,
        }
    }

    fn assert_hidden(shown: &str) {
        for marker in ["MARKER", "77, 65, 82"] {
            assert!(!shown.contains(marker), "{marker} in {shown}");
        }
    }

    #[test]
    fn prepare_work_debug_hides_values() {
        let mut work = PrepareWork::of(&[input(1, b"%PDF-1.7 MARKER-9c-31")]);
        work.sources.push(AnchorSourceWork {
            source_id: TabId::new(),
            recipient_id: 1,
            spec: spec(MARKER),
        });
        work.fixed.push(FixedTabWork {
            tab_id: TabId::new(),
            document_id: 1,
            page: 1,
            x: 3,
            y: 4,
        });
        work.senders.push(SenderWork {
            tab_id: TabId::new(),
            label: MARKER.to_owned(),
            tab: SenderTab {
                tab_type: TabType::List,
                has_value: false,
                list_values: BTreeSet::from([MARKER.to_owned()]),
            },
        });
        let shown = format!("{work:?}");
        assert_hidden(&shown);
        assert!(shown.contains("document_id: 1"), "{shown}");
        assert!(shown.contains("label_len: 12"), "{shown}");
    }

    #[test]
    fn preparation_debug_hides_values() {
        let source = TabId::new();
        let prep = Preparation {
            documents: vec![Prepared {
                document_id: 2,
                pages: vec![PageSize {
                    width: 612.0,
                    height: 792.0,
                    rotation: 0,
                }],
            }],
            flattened: Default::default(),
            working_copies: vec![(2, Some(Bytes::from_static(b"%PDF-1.7 MARKER-9c-31")))],
            placed: vec![PlacedAnchor {
                source,
                tab_id: source,
                position: PlacedPosition {
                    document_id: 2,
                    page: 1,
                    x: 5,
                    y: 6,
                },
            }],
            absent_sources: vec![TabId::new()],
            transformed: vec![(2, Vec::new())],
            sender_values: vec![(source, MARKER.to_owned(), vec![1])],
            met_fields: vec![source],
        };
        let shown = format!("{prep:?}");
        assert_hidden(&shown);
        assert!(!shown.contains("PDF"), "{shown}");
        assert!(shown.contains(&source.to_string()), "{shown}");
    }

    /// Review of WO-162, S1, S2: `check_complete` holds whatever the
    /// preparer gives.
    #[test]
    fn check_complete_fails_closed() {
        let letter = || Prepared {
            document_id: 1,
            pages: vec![PageSize {
                width: 612.0,
                height: 792.0,
                rotation: 0,
            }],
        };
        let source = TabId::new();
        let mut work = PrepareWork::of(&[input(1, b"%PDF-1.7")]);
        work.sources.push(AnchorSourceWork {
            source_id: source,
            recipient_id: 1,
            spec: spec("/a/"),
        });
        let at = |x: i64| PlacedAnchor {
            source,
            tab_id: source,
            position: PlacedPosition {
                document_id: 1,
                page: 1,
                x,
                y: 10,
            },
        };
        let placed = Preparation {
            placed: vec![at(10)],
            ..Preparation::of(vec![letter()])
        };
        assert_eq!(check_complete(&work, &placed), Ok(()));
        let fails = |work: &PrepareWork, prep: Preparation| check_complete(work, &prep).is_err();
        // Absent, though the anchor may not be ignored.
        assert!(fails(
            &work,
            Preparation {
                absent_sources: vec![source],
                ..Preparation::of(vec![letter()])
            }
        ));
        // Placed and absent.
        assert!(fails(
            &work,
            Preparation {
                absent_sources: vec![source],
                ..placed.clone()
            }
        ));
        // Placed off its page, or on a page the document does not have.
        assert!(fails(
            &work,
            Preparation {
                placed: vec![at(612)],
                ..Preparation::of(vec![letter()])
            }
        ));
        let mut on_two = at(10);
        on_two.position.page = 2;
        assert!(fails(
            &work,
            Preparation {
                placed: vec![on_two],
                ..Preparation::of(vec![letter()])
            }
        ));
        // A source or a working copy the work does not hold.
        let mut other = at(10);
        other.source = TabId::new();
        assert!(fails(
            &work,
            Preparation {
                placed: vec![at(10), other],
                ..Preparation::of(vec![letter()])
            }
        ));
        assert!(fails(
            &work,
            Preparation {
                working_copies: vec![(1, None)],
                ..placed.clone()
            }
        ));
        work.documents[0].transform = true;
        let copied = |copies: Vec<(u32, Option<Bytes>)>| Preparation {
            working_copies: copies,
            ..placed.clone()
        };
        assert_eq!(check_complete(&work, &copied(vec![(1, None)])), Ok(()));
        assert!(fails(&work, copied(vec![(1, None), (1, None)])));
        assert!(fails(&work, copied(vec![(1, None), (2, None)])));
        // A missing anchor that may be ignored is absent.
        work.sources[0].spec.ignore_if_not_present = true;
        assert_eq!(
            check_complete(
                &work,
                &Preparation {
                    absent_sources: vec![source],
                    placed: Vec::new(),
                    ..copied(vec![(1, None)])
                }
            ),
            Ok(())
        );
    }

    #[test]
    fn errors_name_documents_only() {
        let e = invalid_on(4);
        assert_eq!(e.code(), "INVALID_REQUEST_PARAMETER");
        assert!(e.message().contains("document 4"), "{}", e.message());
        let (e, id) = anchor_error(AnchorError::NotFound { first_document: 0 }, 3);
        assert_eq!(
            (e, id),
            (ApiError::AnchorTabStringNotFound { document_id: 3 }, 3)
        );
        assert_eq!(
            transform_error(TransformError::Refused { tab_type: "zip" }, 1),
            ApiError::NotImplementedInThisRelease { field: "zip" }
        );
        let e = transform_error(
            TransformError::Invalid {
                path: "fields[0]".to_owned(),
            },
            1,
        );
        assert!(!e.message().contains("fields"), "{}", e.message());
    }
}
