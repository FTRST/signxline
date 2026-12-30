//! Renderers for tests (Plan 1.4b Task 9a).
//!
//! - [`LocalRenderer`] runs each request's calls in this process, through
//!   the render worker's own `convert::run_call`, on Tokio's blocking pool.
//!   It runs them as the child does (a document that does not open fails
//!   the first call; the first error stops the calls) and ends a page
//!   window as the pool does; it differs from the child only in where the
//!   calls run. It enforces no frame caps, no slots and no limits.
//! - [`ScriptedRenderer`] answers what the test sets.
//!
//! Both record every request. The file is included by `#[path]` outside
//! `tests/common` too (`apps/signxline/tests/render_parity.rs`), which
//! declares the `convert` module this file reaches as `super::convert`;
//! hence its own `allow(dead_code)`.

#![allow(dead_code)]

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use axum::body::Bytes;
use signxline_api::render::{
    Call, PdfFailure, RenderError, RenderFailure, RenderKind, RenderOutput, RenderRequest,
    Renderer, Reply, Slot,
};

use super::convert;

/// One request a renderer was asked to run.
#[derive(Clone)]
pub struct Recorded {
    pub kind: RenderKind,
    pub slot: Slot,
    pub calls: Vec<Call>,
    /// The document's bytes, for a test that compares them.
    pub document: Bytes,
    /// How many stored pages came with the request, if any.
    pub page_sizes: Option<usize>,
    pub window_budget: Option<u64>,
}

impl Recorded {
    fn of(request: &RenderRequest) -> Recorded {
        Recorded {
            kind: request.kind,
            slot: request.slot,
            calls: request.calls.clone(),
            document: request.document.clone(),
            page_sizes: request.page_sizes.as_ref().map(Vec::len),
            window_budget: request.window_budget,
        }
    }
}

/// The document by its length only; the calls as their own `Debug` shows
/// them (kinds and numbers, a query text by its length).
impl fmt::Debug for Recorded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Recorded")
            .field("kind", &self.kind)
            .field("slot", &self.slot)
            .field("calls", &self.calls)
            .field("document_len", &self.document.len())
            .field("page_sizes", &self.page_sizes)
            .field("window_budget", &self.window_budget)
            .finish()
    }
}

/// A log of requests, shared by the renderers below.
#[derive(Default)]
struct Log(Mutex<Vec<Recorded>>);

impl Log {
    fn push(&self, request: &RenderRequest) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Recorded::of(request));
    }

    fn all(&self) -> Vec<Recorded> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

/// An output with no reply yet.
pub fn empty_output() -> RenderOutput {
    RenderOutput {
        replies: Vec::new(),
        error: None,
        window_ended: false,
    }
}

/// Runs the calls of `request` in this process, as the child runs them,
/// and ends a page window as the pool does: after the first image, an
/// image whose bytes would take the window past its budget ends it, with
/// the replies before it and `window_ended`.
pub fn run_local(request: &RenderRequest) -> RenderOutput {
    let mut output = empty_output();
    if request.calls.is_empty() {
        return output;
    }
    if request.calls == [Call::Signature] {
        match convert::signature(&request.document) {
            Ok(reply) => output.replies.push(reply),
            Err(e) => output.error = Some((0, e)),
        }
        return output;
    }
    let mut doc = match convert::open(request.document.to_vec()) {
        Ok(doc) => doc,
        Err(failure) => {
            output.error = Some((0, failure));
            return output;
        }
    };
    let mut used: u64 = 0;
    let mut images = 0;
    for (at, call) in request.calls.iter().enumerate() {
        match convert::run_call(&mut doc, call) {
            Ok(reply) => {
                if let Some(budget) = request.window_budget
                    && let Reply::Image { png, .. } = &reply
                {
                    let len = png.len() as u64;
                    if images > 0 && len > budget.saturating_sub(used) {
                        output.window_ended = true;
                        return output;
                    }
                    used = used.saturating_add(len);
                    images += 1;
                }
                output.replies.push(reply);
            }
            Err(failure) => {
                output.error = Some((at, failure));
                return output;
            }
        }
    }
    output
}

/// Runs every request in this process ([`run_local`]) and records it.
#[derive(Default)]
pub struct LocalRenderer {
    pub gate: std::sync::atomic::AtomicBool,
    pub entered: tokio::sync::Notify,
    pub resume: tokio::sync::Notify,
    pub failure: Mutex<Option<RenderFailure>>,
    /// How many files it was asked for.
    pub files: std::sync::atomic::AtomicUsize,
    /// Each file of one document waits here, if there is one.
    pub together: Mutex<Option<Arc<tokio::sync::Barrier>>>,
    /// The send slots it reports, if not 2.
    pub send_slots: Mutex<Option<usize>>,
    /// HTML reads never answer while set, as a child past its limits.
    pub html_hangs: std::sync::atomic::AtomicBool,
    /// HTML reads wait for a slot that never comes free while set.
    pub html_waits: std::sync::atomic::AtomicBool,
    /// How many HTML reads it was asked for.
    pub html_reads: std::sync::atomic::AtomicUsize,
    /// Changes each HTML read's reply after the wire, as a faulty worker.
    pub html_tamper: Mutex<Option<fn(&mut signxline_api::render::HtmlLaid)>>,
    log: Log,
}

impl LocalRenderer {
    pub fn new() -> Arc<LocalRenderer> {
        Arc::new(LocalRenderer::default())
    }

    /// Every request so far, in order.
    pub fn requests(&self) -> Vec<Recorded> {
        self.log.all()
    }

    /// Forgets the requests so far.
    pub fn clear(&self) {
        self.log.clear();
    }
}

#[async_trait]
impl Renderer for LocalRenderer {
    async fn verify_file(
        &self,
        _: &signxline_api::render::FileJob,
        b: &[u8],
    ) -> Result<signxline_api::render::Space, RenderError> {
        Ok(signxline_pdf::Document::open(b.to_vec())
            .unwrap()
            .find_space()
            .unwrap())
    }
    async fn make_file(
        &self,
        j: &signxline_api::render::FileJob,
    ) -> Result<(Vec<u8>, signxline_api::render::Space), RenderError> {
        self.files.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.gate.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.entered.notify_one();
            self.resume.notified().await;
        }
        if let Some(failure) = self.failure.lock().unwrap().take() {
            return Err(RenderError { at: 0, failure });
        }
        use signxline_api::render::{Meta, Part};
        use signxline_pdf::{Document, merge};
        let together = self.together.lock().unwrap().clone();
        if let ([Part::Document { .. }], Some(together)) = (&j.parts[..], together) {
            together.wait().await;
        }
        let f = signxline_api::render::Fonts::load(None)
            .unwrap()
            .with(j.fonts.clone())
            .unwrap();
        let failed = |e: signxline_pdf::PdfError| RenderError {
            at: 0,
            failure: RenderFailure::Pdf(convert::pdf_failure(&e)),
        };
        let mut parts = vec![];
        for part in &j.parts {
            let pdf = match part {
                Part::Certificate(b) => b.clone(),
                Part::Document { source, items } => {
                    let doc = Document::open(source.clone()).map_err(failed)?;
                    if j.in_progress {
                        doc.draw_in_progress(items, &f, &j.meta)
                    } else {
                        doc.draw(items, &f, &j.meta)
                    }
                    .map_err(failed)?
                }
            };
            if j.space == 0 && j.parts.len() == 1 {
                return Ok((
                    pdf,
                    signxline_api::render::Space {
                        contents: 0..0,
                        byte_range: 0..0,
                    },
                ));
            }
            parts.push(Document::open(pdf).map_err(failed)?);
        }
        let doc = if parts.len() == 1 {
            parts.remove(0)
        } else {
            let merged = Document::open(merge(&parts).map_err(failed)?).map_err(failed)?;
            Document::open(
                merged
                    .draw(
                        &[],
                        &f,
                        &Meta {
                            stamp: false,
                            ..j.meta.clone()
                        },
                    )
                    .map_err(failed)?,
            )
            .map_err(failed)?
        };
        doc.with_space(j.space, j.at).map_err(failed)
    }

    fn send_workers(&self) -> usize {
        self.send_slots.lock().unwrap().unwrap_or(2)
    }

    fn completion_enabled(&self) -> bool {
        true
    }
    /// The child's own reader, in this process ([`convert::read_html`]).
    async fn read_html(
        &self,
        job: &signxline_api::render::HtmlJob,
    ) -> Result<signxline_api::render::HtmlRead, RenderError> {
        self.html_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(failure) = self.failure.lock().unwrap().take() {
            return Err(RenderError { at: 0, failure });
        }
        if self.html_hangs.load(std::sync::atomic::Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        if self.html_waits.load(std::sync::atomic::Ordering::SeqCst) {
            signxline_api::render::waiting_for_slot(std::future::pending::<()>()).await;
        }
        let fonts = signxline_fonts::Fonts::load(None).expect("the bundled fonts");
        // The child sends the read document as JSON: cross the same wire,
        // so a field the wire drops is dropped here too.
        Ok(match convert::read_html(job, &fonts) {
            signxline_api::render::HtmlRead::Laid(mut laid) => {
                let json = serde_json::to_vec(&laid.document).expect("the read document as JSON");
                laid.document = serde_json::from_slice(&json).expect("the read document back");
                if let Some(tamper) = *self.html_tamper.lock().unwrap() {
                    tamper(&mut laid);
                }
                signxline_api::render::HtmlRead::Laid(laid)
            }
            refused => refused,
        })
    }
    async fn flatten(&self, source: &[u8]) -> Result<signxline_pdf::Flattened, RenderError> {
        signxline_pdf::Document::open(source.to_vec())
            .and_then(|d| d.flatten())
            .map_err(|e| RenderError {
                at: 0,
                failure: RenderFailure::Pdf(convert::pdf_failure(&e)),
            })
    }
    async fn run(&self, request: RenderRequest) -> Result<RenderOutput, RenderError> {
        self.log.push(&request);
        // A panic in the library is a crash, as the child's would be.
        tokio::task::spawn_blocking(move || run_local(&request))
            .await
            .map_err(|_| RenderError {
                at: 0,
                failure: RenderFailure::Crashed {
                    detail: "a panic".to_owned(),
                },
            })
    }
}

type Answer = Box<dyn Fn(&RenderRequest) -> Result<RenderOutput, RenderError> + Send + Sync>;

/// Work a test runs before a renderer answers.
type Hook = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Answers each request with what the test's function gives for it, and
/// records the requests and the page-image cache reports. A request may
/// first wait for work the test set ([`ScriptedRenderer::before_next`]).
pub struct ScriptedRenderer {
    answer: Answer,
    log: Log,
    cache: Mutex<Vec<bool>>,
    before: Mutex<Option<Hook>>,
}

impl ScriptedRenderer {
    pub fn new<F>(answer: F) -> Arc<ScriptedRenderer>
    where
        F: Fn(&RenderRequest) -> Result<RenderOutput, RenderError> + Send + Sync + 'static,
    {
        Arc::new(ScriptedRenderer {
            answer: Box::new(answer),
            log: Log::default(),
            cache: Mutex::new(Vec::new()),
            before: Mutex::new(None),
        })
    }

    /// The next request, once recorded, waits until `work` has run before
    /// it is answered (for a test of what commits meanwhile). Once only.
    pub fn before_next(&self, work: impl Future<Output = ()> + Send + 'static) {
        *self.before.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::pin(work));
    }

    /// Answers each call by `reply`, in order, stopping at the first error
    /// as the child does.
    pub fn by_call(
        reply: impl Fn(&Call) -> Result<Reply, PdfFailure> + Send + Sync + 'static,
    ) -> Arc<ScriptedRenderer> {
        ScriptedRenderer::new(move |request| {
            let mut output = empty_output();
            for (at, call) in request.calls.iter().enumerate() {
                match reply(call) {
                    Ok(answer) => output.replies.push(answer),
                    Err(failure) => {
                        output.error = Some((at, failure));
                        break;
                    }
                }
            }
            Ok(output)
        })
    }

    /// Fails every request with `failure`, `at` complete replies in.
    pub fn failing(failure: RenderFailure, at: usize) -> Arc<ScriptedRenderer> {
        ScriptedRenderer::new(move |_| {
            Err(RenderError {
                at,
                failure: failure.clone(),
            })
        })
    }

    /// Every request so far, in order.
    pub fn requests(&self) -> Vec<Recorded> {
        self.log.all()
    }

    /// Every `observe_cache` report so far, in order.
    pub fn cache_reports(&self) -> Vec<bool> {
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl Renderer for ScriptedRenderer {
    // Scripts override page and adoption requests only.
    async fn make_file(
        &self,
        j: &signxline_api::render::FileJob,
    ) -> Result<(Vec<u8>, signxline_api::render::Space), RenderError> {
        LocalRenderer::new().make_file(j).await
    }
    async fn verify_file(
        &self,
        j: &signxline_api::render::FileJob,
        b: &[u8],
    ) -> Result<signxline_api::render::Space, RenderError> {
        LocalRenderer::new().verify_file(j, b).await
    }
    async fn run(&self, request: RenderRequest) -> Result<RenderOutput, RenderError> {
        self.log.push(&request);
        let hook = self
            .before
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(work) = hook {
            work.await;
        }
        (self.answer)(&request)
    }

    fn observe_cache(&self, hit: bool) {
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(hit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_debug_hides_document() {
        let request = RenderRequest {
            kind: RenderKind::Prepare,
            slot: Slot::Send,
            document: Bytes::from_static(b"%PDF-1.7 MARKER-DOC"),
            page_sizes: None,
            calls: vec![
                Call::Open,
                Call::StampCheck {
                    text: "MARKER-STAMP".to_owned(),
                },
            ],
            window_budget: None,
        };
        let shown = format!("{:?}", Recorded::of(&request));
        for marker in ["MARKER-DOC", "MARKER-STAMP", "PDF"] {
            assert!(!shown.contains(marker), "{marker} in {shown}");
        }
        assert!(shown.contains("document_len: 19"), "{shown}");
    }
}
