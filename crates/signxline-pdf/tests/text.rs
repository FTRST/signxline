//! Text extraction and the boxes of glyphs.

mod common;

use common::Page;
use signxline_pdf::{Document, Glyph, PageText};

const ANCHOR: &str = "BT /F1 12 Tf 100 700 Td (/sn1/) Tj ET";

fn document(content: &str) -> lopdf::Document {
    common::document(&[page(content)])
}

fn page(content: &str) -> Page {
    Page {
        content: content.into(),
        ..Default::default()
    }
}

fn pages(doc: lopdf::Document) -> Vec<PageText> {
    let doc = Document::open(common::save_classic(doc)).expect("the file must open");
    doc.text().expect("the text")
}

/// The glyphs of a document with one page.
fn glyphs(doc: lopdf::Document) -> Vec<Glyph> {
    let mut pages = pages(doc);
    assert_eq!(pages.len(), 1);
    pages.remove(0).glyphs
}

fn join(glyphs: &[Glyph]) -> String {
    glyphs.iter().map(|glyph| glyph.text.as_str()).collect()
}

fn text(doc: lopdf::Document) -> String {
    join(&glyphs(doc))
}

#[track_caller]
fn assert_bounds(glyph: &Glyph, [x, y, width, height]: [f64; 4]) {
    let bounds = glyph.bounds;
    let pairs = [
        (bounds.x, x),
        (bounds.y, y),
        (bounds.width, width),
        (bounds.height, height),
    ];
    assert!(
        pairs.iter().all(|(a, b)| (a - b).abs() <= 0.05),
        "{bounds:?} is not {:?}",
        [x, y, width, height]
    );
}

#[test]
fn every_page_is_listed() {
    // The second page strokes what the first one fills, in the same place.
    let stroked = "BT 1 Tr /F1 12 Tf 100 700 Td (/sn1/) Tj ET";
    let pages = pages(common::document(&[page(ANCHOR), page(stroked), page("")]));
    let actual: Vec<_> = pages.iter().map(|p| (p.page, join(&p.glyphs))).collect();
    let expected = [(1, "/sn1/"), (2, "/sn1/"), (3, "")];
    let expected = expected.map(|(page, text)| (page, text.to_string()));
    assert_eq!(actual, expected);
}

#[test]
fn encrypted_text_is_decrypted() {
    let mut rc4 = document(ANCHOR);
    common::encrypt(&mut rc4, "owner", "");
    assert_eq!(text(rc4), "/sn1/");

    let mut aes = document(ANCHOR);
    common::encrypt_aes(&mut aes);
    assert_eq!(text(aes), "/sn1/");
}

#[test]
fn first_glyph_bounds() {
    let glyphs = glyphs(document(ANCHOR));
    assert_eq!(join(&glyphs), "/sn1/");
    assert_eq!(glyphs.len(), 5);
    assert_bounds(&glyphs[0], [100.0, 83.156, 3.336, 9.072]);
}

#[test]
fn text_in_a_scaled_form() {
    let mut doc = document("/Fm Do");
    let content = "BT /F1 12 Tf 50 350 Td (/sn1/) Tj ET";
    let form = common::add_form(&mut doc, [2.0, 0.0, 0.0, 2.0, 0.0, 0.0], content);
    common::add_resource(&mut doc, 1, "XObject", "Fm", form);
    let glyphs = glyphs(doc);
    assert_eq!(join(&glyphs), "/sn1/");
    assert_bounds(&glyphs[0], [100.0, 74.312, 6.672, 18.144]);
}

#[test]
fn hidden_text_is_extracted() {
    let kinds = [
        ("invisible", "BT 3 Tr /F1 12 Tf 100 700 Td (/sn1/) Tj ET"),
        ("clip only", "BT 7 Tr /F1 12 Tf 100 700 Td (/sn1/) Tj ET"),
        ("white", "1 g BT /F1 12 Tf 100 700 Td (/sn1/) Tj ET"),
        ("tiny", "BT /F1 0.5 Tf 100 700 Td (/sn1/) Tj ET"),
    ];
    for (kind, content) in kinds {
        assert_eq!(text(document(content)), "/sn1/", "{kind}");
    }
}

#[test]
fn switched_off_layer_is_left_out() {
    let content = "BT /F1 12 Tf 100 700 Td (a) Tj ET \
                   /OC /Layer BDC BT /F1 12 Tf 100 680 Td (b) Tj ET EMC \
                   BT /F1 12 Tf 100 660 Td (c) Tj ET";
    for (on, expected) in [(true, "abc"), (false, "ac")] {
        let mut doc = document(content);
        let layer = common::add_layer(&mut doc, on);
        common::add_resource(&mut doc, 1, "Properties", "Layer", layer);
        assert_eq!(text(doc), expected, "on: {on}");
    }
}

#[test]
fn type3_glyph_has_no_height() {
    let mut doc = document("BT /T3 12 Tf 100 700 Td (a) Tj ET");
    let font = common::type3_font(&mut doc);
    common::add_resource(&mut doc, 1, "Font", "T3", font);
    let glyphs = glyphs(doc);
    assert_eq!(join(&glyphs), "a");
    assert_bounds(&glyphs[0], [100.0, 92.0, 6.0, 0.0]);
    assert_eq!(glyphs[0].bounds.height, 0.0);
}

#[test]
fn fill_and_stroke_is_one_glyph_each() {
    // Mode 6 also clips.
    for mode in [2, 6] {
        let content = format!("BT {mode} Tr /F1 12 Tf 100 700 Td (/sn1/) Tj ET");
        assert_eq!(text(document(&content)), "/sn1/", "mode {mode}");
    }
}

#[test]
fn same_text_filled_twice_is_kept() {
    assert_eq!(text(document(&format!("{ANCHOR} {ANCHOR}"))), "/sn1//sn1/");
}

#[test]
fn stroke_after_other_text_is_kept() {
    let cases = [
        (
            "the same text elsewhere",
            "BT /F1 12 Tf 100 700 Td (abc) Tj 1 Tr 0 -20 Td (abc) Tj ET",
            "abcabc",
        ),
        (
            // `b` and `d` are equally wide, so only one code differs.
            "one other character in the middle",
            "BT /F1 12 Tf 100 700 Td (abc) Tj 1 Tr 0 0 Td (adc) Tj ET",
            "abcadc",
        ),
        (
            "one moved character in the middle",
            "BT /F1 12 Tf 100 700 Td (abc) Tj 1 Tr 0 0 Td [(a) -100 (b) 100 (c)] TJ ET",
            "abcabc",
        ),
        (
            "fewer characters",
            "BT /F1 12 Tf 100 700 Td (abc) Tj 1 Tr 0 0 Td (ab) Tj ET",
            "abcab",
        ),
        (
            "another run in between",
            "BT /F1 12 Tf 100 700 Td (abc) Tj 0 -20 Td (x) Tj 1 Tr 0 20 Td (abc) Tj ET",
            "abcxabc",
        ),
        (
            "an invisible run before it",
            "BT 3 Tr /F1 12 Tf 100 700 Td (abc) Tj 1 Tr 0 0 Td (abc) Tj ET",
            "abcabc",
        ),
        (
            "a second stroke",
            "BT 2 Tr /F1 12 Tf 100 700 Td (abc) Tj 1 Tr 0 0 Td (abc) Tj ET",
            "abcabc",
        ),
    ];
    for (case, content, expected) in cases {
        assert_eq!(text(document(content)), expected, "{case}");
    }
}

#[test]
fn annotation_text_is_left_out() {
    let mut doc = document(ANCHOR);
    let content = "BT /F1 12 Tf 10 10 Td (typed) Tj ET";
    let form = common::add_form(&mut doc, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], content);
    common::add_widget(&mut doc, 1, [0.0, 0.0, 612.0, 792.0], form);
    assert_eq!(text(doc.clone()), "/sn1/");

    // The same form counts when the page itself draws it.
    let mut drawn = document("/Fm Do");
    let form = common::add_form(&mut drawn, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], content);
    common::add_resource(&mut drawn, 1, "XObject", "Fm", form);
    assert_eq!(text(drawn), "typed");
}

#[test]
fn unmapped_glyph_is_replacement_character() {
    let content = "BT /F1 12 Tf 100 700 Td (x) Tj /F0 12 Tf <0041> Tj /F1 12 Tf (y) Tj ET";
    let mut doc = document(content);
    common::add_resource(&mut doc, 1, "Font", "F0", common::type0_font());
    assert_eq!(text(doc), "x\u{FFFD}y");

    let mut doc = document(content);
    let mut font = common::type0_font();
    font.set("ToUnicode", common::add_to_unicode(&mut doc, "0041", "A"));
    common::add_resource(&mut doc, 1, "Font", "F0", font);
    assert_eq!(text(doc), "xAy");
}

#[test]
fn glyph_without_a_finite_position_is_replaced() {
    // The size is too large for hayro's `f32`.
    let size = format!("1{}", "0".repeat(39));
    let content = format!(
        "BT /F1 {size} Tf 100 700 Td (ab) Tj ET \
         BT /F1 12 Tf 100 700 Td (/) Tj ET"
    );
    let glyphs = glyphs(document(&content));
    assert_eq!(join(&glyphs), "\u{FFFD}\u{FFFD}/");
    for glyph in &glyphs[..2] {
        assert_bounds(glyph, [0.0, 0.0, 0.0, 0.0]);
    }
    assert_bounds(&glyphs[2], [100.0, 83.156, 3.336, 9.072]);
}

#[test]
fn debug_output_has_no_text() {
    let pages = pages(document("BT /F1 12 Tf 100 700 Td (QZQZ) Tj ET"));
    assert_eq!(join(&pages[0].glyphs), "QZQZ");
    let output = format!("{pages:?} {:?}", pages[0].glyphs);
    assert!(!output.contains(['Q', 'Z']), "{output}");
    assert!(
        output.contains("PageText { page: 1, glyphs: 4 }"),
        "{output}"
    );
}
