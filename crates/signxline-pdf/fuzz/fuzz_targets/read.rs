//! Opens the input and reads it in every way. Every error is fine; only a
//! panic or a crash fails. libfuzzer-sys aborts on a panic before the library
//! can catch it, so a panic that would become `PdfError::Internal` is found.
#![no_main]

use libfuzzer_sys::fuzz_target;
use signxline_pdf::{AnchorQuery, Document, RenderSize};

/// Larger inputs are skipped, so that time goes to many small files.
const MAX_INPUT: usize = 1 << 20;

fuzz_target!(|data: &[u8]| {
    if data.len() > MAX_INPUT {
        return;
    }
    let Ok(doc) = Document::open(data.to_vec()) else {
        return;
    };
    assert!(!doc.pages().is_empty(), "an open document has no pages");
    let _ = doc.text();
    let _ = doc.find_anchors(&[AnchorQuery::new("/sn1/")]);
    let _ = doc.form_fields();
    let _ = doc.has_signatures();
    // Small, so that rendering doesn't take the time. The library limits the
    // size of the image, so a tall page is `ImageTooLarge`.
    let _ = doc.render(1, RenderSize::Width(48));
});
