//! Anchors in whole documents. The matching rules are tested in
//! `src/anchor.rs`.

mod common;

use common::Page;
use lopdf::{Dictionary, Object, dictionary};
use signxline_pdf::{AnchorMatch, AnchorQuery, Document};

const ANCHOR: &str = "BT /F1 12 Tf 100 700 Td (/sn1/) Tj ET";

fn page(content: &str) -> Page {
    Page {
        content: content.into(),
        ..Default::default()
    }
}

fn find_all(doc: lopdf::Document, queries: &[AnchorQuery]) -> Vec<Vec<AnchorMatch>> {
    let doc = Document::open(common::save_classic(doc)).expect("the file must open");
    doc.find_anchors(queries).expect("the matches")
}

fn find(doc: lopdf::Document, query: AnchorQuery) -> Vec<AnchorMatch> {
    let mut found = find_all(doc, &[query]);
    assert_eq!(found.len(), 1);
    found.remove(0)
}

/// The matches of `/sn1/` in a document with one page.
fn find_sn1(content: &str) -> Vec<AnchorMatch> {
    find(
        common::document(&[page(content)]),
        AnchorQuery::new("/sn1/"),
    )
}

/// Without extra whitespace, so that a gap taken for a space is noticed.
fn exact(text: &str) -> AnchorQuery {
    AnchorQuery {
        allow_extra_whitespace: false,
        ..AnchorQuery::new(text)
    }
}

#[track_caller]
fn assert_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= 0.05,
        "{actual} is not {expected}"
    );
}

#[test]
fn split_across_tj() {
    let content = "BT /F1 12 Tf 100 700 Td (/sn) Tj (1/) Tj ET";
    let found = find(common::document(&[page(content)]), exact("/sn1/"));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].page, 1);
    assert_close(found[0].first.x, 100.0);
    // The widths of `/sn1` are 278, 500, 556 and 556.
    assert_close(found[0].last.x, 122.68);
}

#[test]
fn pages_in_order() {
    let twice = "BT /F1 12 Tf 100 700 Td (/sn1/) Tj 0 -100 Td (/sn1/) Tj ET";
    let doc = common::document(&[page(twice), page(""), page(ANCHOR)]);
    let found = find(doc, AnchorQuery::new("/sn1/"));
    let pages: Vec<u32> = found.iter().map(|found| found.page).collect();
    assert_eq!(pages, [1, 1, 3]);
    assert_close(found[1].first.y - found[0].first.y, 100.0);
}

#[test]
fn bold_by_overprinting_is_one_match() {
    let found = find_sn1(
        "BT /F1 12 Tf 100 700 Td (/sn1/) Tj ET \
         BT /F1 12 Tf 100.3 700 Td (/sn1/) Tj ET",
    );
    assert_eq!(found.len(), 1);
    assert_close(found[0].first.x, 100.0);
}

#[test]
fn two_matches_close_in_one_direction_only() {
    let found = find_sn1("BT /F1 12 Tf 100 700 Td (/sn1/) Tj 0 -14 Td (/sn1/) Tj ET");
    assert_eq!(found.len(), 2);
}

#[test]
fn results_follow_the_queries() {
    let content = "BT /F1 12 Tf 100 700 Td (/sn1/) Tj 0 -100 Td (/date/) Tj ET";
    let queries = ["/date/", "/missing/", "/sn1/"].map(AnchorQuery::new);
    let found = find_all(common::document(&[page(content)]), &queries);
    let counts: Vec<usize> = found.iter().map(Vec::len).collect();
    assert_eq!(counts, [1, 0, 1]);
    assert_close(found[0][0].first.y - found[2][0].first.y, 100.0);
}

#[test]
fn no_queries_give_no_lists() {
    let found = find_all(common::document(&[page(ANCHOR)]), &[]);
    assert!(found.is_empty());
}

#[test]
fn anchor_after_many_glyphs_is_found() {
    let line = format!("({}) Tj 0 -0.5 Td ", "x".repeat(100));
    let lines = line.repeat(1000);
    let content = format!("BT /F1 1 Tf 10 780 Td {lines} ET {ANCHOR}");
    let found = find_sn1(&content);
    assert_eq!(found.len(), 1);
    assert_close(found[0].first.x, 100.0);
}

#[test]
fn offset_page_in_all_rotations() {
    let table = [
        (0, 100.0, 152.0),
        (90, 640.0, 100.0),
        (180, 512.0, 640.0),
        (270, 152.0, 512.0),
    ];
    for (rotate, x, y) in table {
        let page = Page {
            media_box: [0.0, 0.0, 700.0, 900.0],
            crop_box: Some([50.0, 60.0, 662.0, 852.0]),
            rotate: Some(rotate),
            ..page("BT /F1 12 Tf 150 700 Td (/sn1/) Tj ET")
        };
        let found = find(common::document(&[page]), exact("/sn1/"));
        assert_eq!(found.len(), 1, "at {rotate} degrees");
        let first = found[0].first;
        let contains = |start: f64, length: f64, value: f64| {
            (start - 0.01..=start + length + 0.01).contains(&value)
        };
        assert!(
            contains(first.x, first.width, x) && contains(first.y, first.height, y),
            "{first:?} at {rotate} degrees"
        );
    }
}

#[test]
fn rotated_and_mirrored_text() {
    for matrix in ["0 1 -1 0", "-1 0 0 1", "1 0 0 -1", "0.6 0.8 -0.8 0.6"] {
        let content = format!("BT /F1 12 Tf {matrix} 300 400 Tm (/sn1/) Tj ET");
        let found = find(common::document(&[page(&content)]), exact("/sn1/"));
        assert_eq!(found.len(), 1, "{matrix}");
    }
}

fn descriptor(ascent: i32) -> Dictionary {
    dictionary! {
        "Type" => "FontDescriptor",
        "FontName" => "Test",
        "Flags" => 32,
        "Ascent" => ascent,
    }
}

#[test]
fn top_is_the_ascent() {
    let mut font = common::helvetica();
    font.set("FontDescriptor", descriptor(900));
    let page = Page {
        fonts: vec![("F1".to_string(), font)],
        ..page(ANCHOR)
    };
    let found = find(common::document(&[page]), AnchorQuery::new("/sn1/"));
    assert_eq!(found.len(), 1);
    assert_close(found[0].first.y, 81.2);
    assert_close(found[0].last.y, 81.2);
}

/// hayro draws a monospaced font that isn't embedded with Helvetica, and
/// stretches each glyph to the width in the file. A slash becomes twice as wide,
/// which must not look like a step back.
#[test]
fn stretched_replacement_font() {
    let mut font = common::helvetica();
    font.set("BaseFont", "Consolas");
    font.set("FontDescriptor", descriptor(900));
    font.set("FirstChar", 32);
    font.set("LastChar", 126);
    font.set("Widths", vec![Object::from(550); 95]);
    let page = Page {
        fonts: vec![("F1".to_string(), font)],
        ..page(ANCHOR)
    };
    let found = find(common::document(&[page]), exact("/sn1/"));
    assert_eq!(found.len(), 1);
    assert_close(found[0].last.x, 126.4);
}

#[test]
fn vertical_text_in_a_document() {
    let content = "BT /F0 12 Tf 300 700 Td <004100410041> Tj ET";
    let mut doc = common::document(&[page(content)]);
    let mut font = common::type0_font();
    font.set("Encoding", "Identity-V");
    font.set("ToUnicode", common::add_to_unicode(&mut doc, "0041", "A"));
    common::add_resource(&mut doc, 1, "Font", "F0", font);
    let found = find(doc, exact("AAA"));
    assert_eq!(found.len(), 1);
    assert_close(found[0].last.y - found[0].first.y, 24.0);
}
