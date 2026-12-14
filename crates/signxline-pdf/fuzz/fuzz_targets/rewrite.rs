//! Opens the input, stamps it and removes its form fields. Every error is
//! fine, but a file that is written must open again with as many pages as the
//! input, and a file without form fields must have none. A panic fails, too.
#![no_main]

use libfuzzer_sys::fuzz_target;
use signxline_pdf::Document;

/// Larger inputs are skipped, so that time goes to many small files.
const MAX_INPUT: usize = 1 << 20;

/// A throwaway value of the kind the server stamps.
const STAMP: &str = "Envelope ID: 00000000-0000-4000-8000-000000000001";

fuzz_target!(|data: &[u8]| {
    if data.len() > MAX_INPUT {
        return;
    }
    let Ok(doc) = Document::open(data.to_vec()) else {
        return;
    };
    let pages = doc.pages().len();
    if let Ok(stamped) = doc.stamp_all_pages(STAMP) {
        reopen(stamped, pages, "stamped");
    }
    if let Ok(removed) = doc.remove_form_fields() {
        let written = reopen(removed, pages, "without form fields");
        // Only the count is shown: the fields hold text from the input.
        let fields = written.form_fields().map(|fields| fields.len());
        assert!(
            fields == Ok(0),
            "the file without form fields gives {fields:?} fields"
        );
    }
});

/// Opens a written file, which must have as many pages as the input.
fn reopen(bytes: Vec<u8>, pages: usize, what: &str) -> Document {
    let doc = match Document::open(bytes) {
        Ok(doc) => doc,
        Err(error) => panic!("the {what} file doesn't open: {error:?}"),
    };
    assert_eq!(
        doc.pages().len(),
        pages,
        "the {what} file has another page count"
    );
    doc
}
