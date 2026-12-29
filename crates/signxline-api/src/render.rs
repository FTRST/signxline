//! The render worker as the API sees it (Plan 1.4b spec §10, §11.1): the
//! trait [`Renderer`], a request of calls on one document, and what comes
//! back. `apps/signxline` implements it with `RenderPool`, which runs each
//! request in a child process; tests use an in-process one.
//!
//! No document leaves its place: the hand-written `Debug` of every type
//! here that holds document bytes, a query text, a field's name or value
//! or PNG bytes shows only kinds, counts, sizes and lengths (spec §13).

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use axum::body::Bytes;
use signxline_core::AccountId;
use signxline_core::geometry::PageBox;
use signxline_core::page_image::ImageRule;
use signxline_core::tabs::anchor::{AnchorQueryKey, MatchBoxes};
use signxline_core::tabs::transform::FieldRecord;
use tokio::time::{Instant, timeout_at};

pub use signxline_fonts::Fonts;
pub use signxline_pdf::{Drawn, Meta, Space};

// Legacy working_copy calls flatten without a FileJob. Scope the slot to
// this future so concurrent completions keep their own worker allocation.
tokio::task_local! {pub(crate) static DOWNLOADING: ();}
// A trial uses send slots even in a process that also runs background jobs.
tokio::task_local! {pub(crate) static TRIAL_WIDTH: usize;}
pub fn trying_completion() -> bool {
    TRIAL_WIDTH.try_with(|_| ()).is_ok()
}

pub fn downloading() -> bool {
    DOWNLOADING.try_with(|_| ()).is_ok()
}

tokio::task_local! {
    /// The account whose work takes a send slot (spec of #73, §1): one
    /// account holds at most `send_workers.div_ceil(2)` of them. Work
    /// spawned on another task does not see it.
    static SEND_ACCOUNT: AccountId;
}

/// Runs `work` for `account`, so that the send slots it asks for count
/// against that account's share. `work` goes on the heap once, here: it can
/// be a whole send or trial, and moving it by value through this wrapper's
/// futures overflowed a test thread's stack in a debug build.
pub fn for_account<F: Future>(account: AccountId, work: F) -> impl Future<Output = F::Output> {
    SEND_ACCOUNT.scope(account, Box::pin(work))
}

/// The account of the work in hand, where [`for_account`] named one.
pub fn send_account() -> Option<AccountId> {
    SEND_ACCOUNT.try_with(|account| *account).ok()
}

/// All inputs for one file, including a trial at send time.
pub struct FileJob {
    /// Mark every page of an unsigned own copy.
    pub in_progress: bool,
    pub parts: Vec<Part>,
    pub fonts: Vec<Vec<u8>>,
    pub meta: Meta,
    pub at: time::OffsetDateTime,
    /// Zero requests an unsigned download without a signature placeholder.
    pub space: usize,
}

pub enum Part {
    Document {
        source: Vec<u8>,
        items: Vec<Drawn>,
    },
    /// Already laid out, including the certificate’s own archival metadata.
    Certificate(Vec<u8>),
}

/// An HTML source to read and lay out in a worker (Plan 2.4 spec §4, §9):
/// the source as sent, what the document says beside it, the envelope's
/// recipients and the request's tabs placed by markers.
pub struct HtmlJob {
    pub source: Vec<u8>,
    pub settings: signxline_templates::HtmlSettings,
    pub recipients: Vec<signxline_templates::HtmlRecipient>,
    pub tabs: Vec<signxline_templates::MarkerTab>,
    pub made_at: time::OffsetDateTime,
}

/// The source's and the settings' sizes only.
impl fmt::Debug for HtmlJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HtmlJob")
            .field("source_len", &self.source.len())
            .field("recipients", &self.recipients.len())
            .field("tabs", &self.tabs.len())
            .finish_non_exhaustive()
    }
}

/// A read source: the resolved document and its tabs, and the PDF laid out
/// from it with the place of every spot.
#[derive(Debug)]
pub struct HtmlLaid {
    pub document: signxline_templates::HtmlDocument,
    pub rendered: signxline_templates::Rendered,
}

/// What reading an HTML source gave: a document, or the sender's problems
/// with it (a refusal of the request, never of the server).
#[derive(Debug)]
pub enum HtmlRead {
    Laid(HtmlLaid),
    Refused(signxline_templates::Problems),
}

/// A source past [`signxline_templates::MAX_SOURCE`]: refused before any
/// worker starts.
pub fn html_too_large(job: &HtmlJob) -> Option<signxline_templates::Problems> {
    (job.source.len() > signxline_templates::MAX_SOURCE).then(|| {
        let mut problems = signxline_templates::Problems::default();
        problems.add(
            "source",
            signxline_templates::Code::Limit,
            "The source exceeds 2 MiB.",
        );
        problems
    })
}

/// Runs requests on documents, each in a fresh worker.
#[async_trait]
pub trait Renderer: Send + Sync {
    /// Maximum number of document files in flight for a send.
    fn send_workers(&self) -> usize {
        1
    }

    /// Scripted renderers for earlier protocols have no file worker.
    fn completion_enabled(&self) -> bool {
        false
    }
    /// Runs the calls in order, stopping at the first error.
    async fn run(&self, request: RenderRequest) -> Result<RenderOutput, RenderError>;

    /// Flatten a document inside a render child.
    async fn flatten(&self, _source: &[u8]) -> Result<signxline_pdf::Flattened, RenderError> {
        Err(RenderError {
            at: 0,
            failure: RenderFailure::Unavailable,
        })
    }

    /// Build in memory. A send trial can discard the result.
    async fn make_file(&self, _job: &FileJob) -> Result<(Vec<u8>, Space), RenderError> {
        Err(RenderError {
            at: 0,
            failure: RenderFailure::Unavailable,
        })
    }

    /// Rebuild in a fresh process. Compare the returned space with the first
    /// one before sealing this exact buffer.
    async fn verify_file(&self, _job: &FileJob, _bytes: &[u8]) -> Result<Space, RenderError> {
        Err(RenderError {
            at: 0,
            failure: RenderFailure::Unavailable,
        })
    }

    /// Reads an HTML source and lays it out, in a fresh worker. The caller
    /// names the account with [`for_account`], as for a send.
    async fn read_html(&self, _job: &HtmlJob) -> Result<HtmlRead, RenderError> {
        Err(RenderError {
            at: 0,
            failure: RenderFailure::Unavailable,
        })
    }

    /// A page-image cache hit (`true`) or miss, for the metric of spec
    /// §10.6. The default counts nothing.
    fn observe_cache(&self, _hit: bool) {}
}

/// Why work with the render worker did not end by its deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutOfTime {
    /// It was waiting for a slot, or for a worker to start in one: the server
    /// was busy.
    NoSlot,
    /// A worker, or anything else, was at work.
    Working,
}

tokio::task_local! {
    /// Whether the work under [`run_until`] waits for a slot.
    static WAITS: Arc<AtomicBool>;
}

/// Runs `work` until `deadline`, and says what it was doing when it did not
/// end. The renderer has the slots and the caller the deadline, and between
/// them stands the [`Preparer`](crate::Preparer), so the renderer marks its
/// waits with [`waiting_for_slot`]. Work spawned on another task is not
/// seen.
pub async fn run_until<F: Future>(deadline: Instant, work: F) -> Result<F::Output, OutOfTime> {
    let waits = Arc::new(AtomicBool::new(false));
    timeout_at(deadline, WAITS.scope(waits.clone(), work))
        .await
        .map_err(|_| {
            if waits.load(Ordering::Relaxed) {
                OutOfTime::NoSlot
            } else {
                OutOfTime::Working
            }
        })
}

/// Awaits a slot, or the start of a worker in it, marked as such for [`run_until`]. A wait that is cancelled
/// leaves its mark, which is what `run_until` then reads.
pub async fn waiting_for_slot<F: Future>(wait: F) -> F::Output {
    let mark = |waits: bool| {
        // Outside `run_until` no one asks.
        let _ = WAITS.try_with(|w| w.store(waits, Ordering::Relaxed));
    };
    mark(true);
    let slot = wait.await;
    mark(false);
    slot
}

/// What a request is for: the `kind` label of `signxline_render_seconds`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RenderKind {
    Prepare,
    Image,
    Pages,
}

impl RenderKind {
    /// The metric label.
    pub fn label(self) -> &'static str {
        match self {
            RenderKind::Prepare => "prepare",
            RenderKind::Image => "image",
            RenderKind::Pages => "pages",
        }
    }
}

/// Which kind of worker slot a request takes (spec §10.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    Send,
    Job,
    Image,
}

/// One call on the document of a request (spec §10.2).
#[derive(Clone, PartialEq)]
pub enum Call {
    Signature,
    Text,
    /// The page list.
    Open,
    HasSignatures,
    /// The form fields; `TooManyFields` past `max_fields` widgets or
    /// `max_reply_bytes` of reply.
    FormFields {
        max_fields: u32,
        max_reply_bytes: u64,
    },
    /// Its output replaces the document for the later calls; `Unchanged`
    /// when the document has no form field.
    RemoveFormFields,
    /// One list of matches per query; `TooManyMatches` when a query has
    /// more than `max_per_query` or all more than `max_total`.
    FindAnchors {
        queries: Vec<AnchorQueryKey>,
        max_per_query: u32,
        max_total: u32,
    },
    /// Stamps every page with `text`, keeping only the outcome.
    StampCheck {
        text: String,
    },
    /// One page as an 8-bit RGB PNG.
    Render {
        page: u32,
        rule: ImageRule,
    },
}

impl Call {
    /// The call's name on the wire, for logs.
    pub fn name(&self) -> &'static str {
        match self {
            Call::Signature => "signature",
            Call::Text => "text",
            Call::Open => "open",
            Call::HasSignatures => "has_signatures",
            Call::FormFields { .. } => "form_fields",
            Call::RemoveFormFields => "remove_form_fields",
            Call::FindAnchors { .. } => "find_anchors",
            Call::StampCheck { .. } => "stamp_check",
            Call::Render { .. } => "render",
        }
    }
}

/// The kind and the numbers of a call; a query text or a stamp text by its
/// length only.
impl fmt::Debug for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Call::Signature
            | Call::Text
            | Call::Open
            | Call::HasSignatures
            | Call::RemoveFormFields => f.write_str(self.name()),
            Call::FormFields {
                max_fields,
                max_reply_bytes,
            } => f
                .debug_struct("FormFields")
                .field("max_fields", max_fields)
                .field("max_reply_bytes", max_reply_bytes)
                .finish(),
            Call::FindAnchors {
                queries,
                max_per_query,
                max_total,
            } => f
                .debug_struct("FindAnchors")
                .field("queries", &queries.len())
                .field("max_per_query", max_per_query)
                .field("max_total", max_total)
                .finish(),
            Call::StampCheck { text } => f
                .debug_struct("StampCheck")
                .field("text_len", &text.len())
                .finish(),
            Call::Render { page, rule } => f
                .debug_struct("Render")
                .field("page", page)
                .field("rule", rule)
                .finish(),
        }
    }
}

/// One document and the calls to run on it.
#[derive(Clone)]
pub struct RenderRequest {
    pub kind: RenderKind,
    pub slot: Slot,
    pub document: Bytes,
    /// The stored pages, when known, for the check of a PNG's size; when
    /// `None`, the calls begin with [`Call::Open`].
    pub page_sizes: Option<Vec<PageBox>>,
    pub calls: Vec<Call>,
    /// For `GET …/pages`: the bytes of images the window may take.
    pub window_budget: Option<u64>,
}

impl fmt::Debug for RenderRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenderRequest")
            .field("kind", &self.kind)
            .field("slot", &self.slot)
            .field("document_len", &self.document.len())
            .field("page_sizes", &self.page_sizes.as_ref().map(Vec::len))
            .field("calls", &self.calls)
            .field("window_budget", &self.window_budget)
            .finish()
    }
}

/// The answer to one call.
#[derive(Clone, PartialEq)]
pub enum Reply {
    Text(Vec<String>),
    Pages(Vec<PageBox>),
    Signed(bool),
    Fields(Vec<FieldRecord>),
    Rewritten(Bytes),
    /// `RemoveFormFields` on a document without form fields: no bytes, no
    /// working copy.
    Unchanged,
    Matches(Vec<Vec<MatchBoxes>>),
    Stamped,
    Image {
        page: u32,
        width: u32,
        height: u32,
        png: Bytes,
    },
}

/// Counts and lengths only: no field's name or value, no bytes.
impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reply::Pages(pages) => f.debug_tuple("Pages").field(&pages.len()).finish(),
            Reply::Signed(signed) => f.debug_tuple("Signed").field(signed).finish(),
            Reply::Fields(fields) => f.debug_tuple("Fields").field(&fields.len()).finish(),
            Reply::Rewritten(bytes) => f
                .debug_struct("Rewritten")
                .field("len", &bytes.len())
                .finish(),
            Reply::Unchanged => f.write_str("Unchanged"),
            Reply::Matches(lists) => {
                let counts: Vec<usize> = lists.iter().map(Vec::len).collect();
                f.debug_tuple("Matches").field(&counts).finish()
            }
            Reply::Text(pages) => f.debug_tuple("Text").field(&pages.len()).finish(),
            Reply::Stamped => f.write_str("Stamped"),
            Reply::Image {
                page,
                width,
                height,
                png,
            } => f
                .debug_struct("Image")
                .field("page", page)
                .field("width", width)
                .field("height", height)
                .field("png_len", &png.len())
                .finish(),
        }
    }
}

/// Why the library refused a call: its variants by name, with their
/// numbers only, and the worker's own two caps. A variant the library adds
/// later arrives as `Internal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PdfFailure {
    Signed,
    FieldWithoutAppearance,
    AnnotationWithoutAppearance,
    LayersNotSupported,
    UnusableValue,
    PasswordRequired,
    UnsupportedEncryption,
    Malformed,
    NoPages,
    PageOutOfRange {
        page: u32,
        pages: u32,
    },
    InvalidSize,
    ImageTooLarge {
        width: u64,
        height: u64,
    },
    TooComplex,
    UnsupportedText,
    CannotRewrite,
    Internal,
    /// A query passed `max_per_query`, or all passed `max_total`.
    TooManyMatches,
    /// The widgets passed `max_fields`, or the reply `max_reply_bytes`.
    TooManyFields,
}

/// The replies of the calls that succeeded, in order, and the first error
/// with the index of its call.
#[derive(Clone, PartialEq)]
pub struct RenderOutput {
    pub replies: Vec<Reply>,
    pub error: Option<(usize, PdfFailure)>,
    /// For `GET …/pages`: the window's budget ended the images early.
    pub window_ended: bool,
}

impl fmt::Debug for RenderOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenderOutput")
            .field("replies", &self.replies)
            .field("error", &self.error)
            .field("window_ended", &self.window_ended)
            .finish()
    }
}

/// A request that failed outside the library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderError {
    /// The index of the call in flight: the number of complete replies read
    /// before the failure (0 when no child ran).
    pub at: usize,
    pub failure: RenderFailure,
}

/// How a worker failed (spec §10.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderFailure {
    Pdf(PdfFailure),
    /// Killed by `SIGXCPU`.
    Cpu,
    /// Past the wall clock, killed by the parent.
    Wall,
    /// Killed by `SIGABRT`: an allocation under the memory limit, or a
    /// stack overflow.
    Aborted,
    /// A reply frame over its cap.
    TooLarge,
    /// Any other end before `done`; `detail` names the signal or the exit
    /// code, never output of the child.
    Crashed {
        detail: String,
    },
    /// Replies that do not fit the calls, after a normal exit.
    Protocol,
    /// The worker cannot be started in time, its executable changed, or it
    /// was stopped from outside.
    Unavailable,
    /// No free slot in time.
    Busy,
    /// A send slot was asked for with no account in scope
    /// ([`for_account`]), so its share could not be counted. A fault of the
    /// server, never of the document: refused, never served without the
    /// limit.
    NoAccount,
}

/// For a state whose work opens no document: every request fails.
pub struct NoRenderer;

#[async_trait]
impl Renderer for NoRenderer {
    async fn run(&self, _: RenderRequest) -> Result<RenderOutput, RenderError> {
        Err(RenderError {
            at: 0,
            failure: RenderFailure::Unavailable,
        })
    }
}

#[cfg(test)]
mod tests {
    use signxline_core::geometry::Rect;
    use signxline_core::tabs::transform::FieldRecordKind;

    use super::*;

    fn field(value: &str) -> FieldRecord {
        FieldRecord {
            name: "MARKER-9-name".to_owned(),
            tooltip: Some("MARKER-9-tip".to_owned()),
            kind: FieldRecordKind::Text {
                multiline: false,
                max_length: None,
            },
            page: 1,
            bounds: Rect {
                x: 1.0,
                y: 2.0,
                width: 3.0,
                height: 4.0,
            },
            value: Some(value.to_owned()),
            default_value: Some(value.to_owned()),
            read_only: false,
            required: false,
            hidden: false,
        }
    }

    fn replies() -> Vec<Reply> {
        let rect = Rect {
            x: 1.0,
            y: 2.0,
            width: 3.0,
            height: 4.0,
        };
        vec![
            Reply::Fields(vec![field("MARKER-9")]),
            Reply::Matches(vec![vec![MatchBoxes {
                page: 1,
                first: rect,
                last: rect,
            }]]),
            Reply::Image {
                page: 1,
                width: 10,
                height: 20,
                png: Bytes::from_static(b"MARKER-PNG"),
            },
            Reply::Rewritten(Bytes::from_static(b"%PDF-MARKER-PDF")),
        ]
    }

    fn assert_hidden(shown: &str) {
        for marker in ["MARKER-9", "MARKER-PNG", "MARKER-PDF", "77, 65, 82"] {
            assert!(!shown.contains(marker), "{marker} in {shown}");
        }
    }

    #[test]
    fn reply_debug_hides_content() {
        for reply in replies() {
            let shown = format!("{reply:?}");
            assert_hidden(&shown);
        }
        let shown = format!("{:?}", replies()[2]);
        assert!(shown.contains("png_len: 10"), "{shown}");
    }

    #[test]
    fn render_output_debug_hides_content() {
        let output = RenderOutput {
            replies: replies(),
            error: Some((4, PdfFailure::PageOutOfRange { page: 3, pages: 2 })),
            window_ended: false,
        };
        let shown = format!("{output:?}");
        assert_hidden(&shown);
        assert!(shown.contains("PageOutOfRange"), "{shown}");
    }

    #[test]
    fn request_debug_hides_document() {
        let request = RenderRequest {
            kind: RenderKind::Prepare,
            slot: Slot::Send,
            document: Bytes::from_static(b"%PDF-1.7 MARKER-PDF"),
            page_sizes: None,
            calls: vec![
                Call::Open,
                Call::FindAnchors {
                    queries: vec![AnchorQueryKey {
                        text: "MARKER-9-query".to_owned(),
                        case_sensitive: false,
                        whole_word: false,
                        allow_white_space: true,
                    }],
                    max_per_query: 1001,
                    max_total: 10_001,
                },
                Call::StampCheck {
                    text: "MARKER-9-stamp".to_owned(),
                },
            ],
            window_budget: None,
        };
        let shown = format!("{request:?}");
        assert_hidden(&shown);
        assert!(!shown.contains("PDF"), "{shown}");
        assert!(shown.contains("document_len: 19"), "{shown}");
    }
}
