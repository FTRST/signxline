//! The in-process renderer of the tests and the real worker answer alike
//! (Plan 1.4b Task 9a): the same calls on the same PDFs, through
//! `LocalRenderer` and through a `RenderPool` over the `signxline` binary,
//! give equal outputs, the rewritten document's and the PNG's bytes
//! included. The API's tests use `LocalRenderer`, so this is what makes
//! them stand for the child.

#![cfg(target_os = "linux")]

#[path = "../../../crates/signxline-api/tests/common/pdf.rs"]
mod pdf;
#[path = "../../../crates/signxline-api/tests/common/renderer.rs"]
mod renderer;

/// What `renderer.rs` reaches as `super::convert`: the app's own module.
mod convert {
    pub use signxline::render::convert::*;
}

use axum::body::Bytes;
use signxline::ServeRole;
use signxline::config::RenderConfig;
use signxline::render::pool::{RenderPool, WorkerExe};
use signxline_api::render::{Call, RenderKind, RenderRequest, Renderer, Slot, for_account};
use signxline_core::AccountId;
use signxline_core::page_image::ImageRule;
use signxline_core::tabs::anchor::AnchorQueryKey;

use crate::renderer::LocalRenderer;

const EXE: &str = env!("CARGO_BIN_EXE_signxline");

/// `api.document_max_bytes` by default.
const DOCUMENT_MAX: u64 = 26_214_400;

const FORM_FIELDS: Call = Call::FormFields {
    max_fields: 10_001,
    max_reply_bytes: 8 << 20,
};

fn calls() -> Vec<Call> {
    vec![
        Call::Open,
        FORM_FIELDS,
        Call::RemoveFormFields,
        FORM_FIELDS,
        Call::FindAnchors {
            queries: vec![AnchorQueryKey {
                text: "/sn1/".to_owned(),
                case_sensitive: false,
                whole_word: false,
                allow_white_space: true,
            }],
            max_per_query: 1001,
            max_total: 10_001,
        },
        Call::Render {
            page: 1,
            rule: ImageRule {
                max_width: Some(480),
                ..ImageRule::default()
            },
        },
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_renderer_answers_as_the_worker() {
    let pool = RenderPool::new(
        &RenderConfig::default(),
        WorkerExe::given(EXE),
        DOCUMENT_MAX,
        ServeRole::All,
    );
    let local = LocalRenderer::new();
    for (name, document) in [
        ("form_pdf", pdf::form_pdf()),
        ("two_pages", pdf::two_pages()),
    ] {
        let request = RenderRequest {
            kind: RenderKind::Prepare,
            slot: Slot::Send,
            document: Bytes::from(document),
            page_sizes: None,
            calls: calls(),
            window_budget: None,
        };
        // A send slot is taken within an account's share (#73).
        let worker = for_account(AccountId::new(), pool.run(request.clone()))
            .await
            .unwrap_or_else(|e| panic!("{name}: the worker failed: {e:?}"));
        let in_process = local
            .run(request)
            .await
            .unwrap_or_else(|e| panic!("{name}: the local renderer failed: {e:?}"));
        assert_eq!(worker.error, None, "{name}: {worker:?}");
        assert_eq!(worker.replies.len(), calls().len(), "{name}: {worker:?}");
        assert_eq!(in_process, worker, "{name}");
    }
    assert_eq!(local.requests().len(), 2);
}
