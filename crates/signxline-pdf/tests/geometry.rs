//! Page sizes and rotation.

mod common;

use common::Page;
use lopdf::Object;
use signxline_pdf::{Document, PageInfo, PdfError};

fn pages_of(doc: lopdf::Document) -> Vec<PageInfo> {
    let doc = Document::open(common::save_classic(doc)).expect("the file must open");
    doc.pages().to_vec()
}

#[track_caller]
fn assert_size(page: &PageInfo, width: f64, height: f64, tolerance: f64) {
    let (dw, dh) = (page.width - width, page.height - height);
    assert!(
        dw.abs() <= tolerance && dh.abs() <= tolerance,
        "{page:?} is not {width} x {height}"
    );
}

#[test]
fn rotation_is_normalised() {
    let rotated = |rotate| Page {
        rotate: Some(rotate),
        ..Default::default()
    };
    let pages = pages_of(common::document(&[rotated(-90), rotated(450)]));
    let expected = [(1, 270), (2, 90)];
    let actual: Vec<_> = pages.iter().map(|p| (p.number, p.rotation)).collect();
    assert_eq!(actual, expected);
    for page in &pages {
        assert_size(page, 792.0, 612.0, 0.001);
    }
}

#[test]
fn boxes_and_rotation_are_inherited() {
    let mut doc = common::document(&[Page::default()]);
    let page = doc.get_pages()[&1];
    let page = doc.get_dictionary_mut(page).expect("the page");
    page.remove(b"MediaBox").expect("a media box");
    assert!(!page.has(b"CropBox") && !page.has(b"Rotate"));

    let tree = doc.catalog().and_then(|catalog| catalog.get(b"Pages"));
    let tree = tree.and_then(Object::as_reference).expect("a reference");
    let tree = doc.get_dictionary_mut(tree).expect("the page tree");
    let numbers = |values: [i64; 4]| values.map(Object::from).to_vec();
    tree.set("MediaBox", numbers([0, 0, 700, 900]));
    tree.set("CropBox", numbers([50, 60, 662, 852]));
    tree.set("Rotate", 90);

    let pages = pages_of(doc);
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].rotation, 90);
    assert_size(&pages[0], 792.0, 612.0, 0.001);
}

#[test]
fn crop_box_is_cut_to_the_media_box() {
    let page = Page {
        crop_box: Some([-50.0, 100.0, 500.0, 1000.0]),
        ..Default::default()
    };
    let pages = pages_of(common::document(&[page]));
    assert_size(&pages[0], 500.0, 692.0, 0.001);
}

#[test]
fn box_without_area_is_a4() {
    let page = Page {
        media_box: [0.0, 0.0, 0.0, 792.0],
        ..Default::default()
    };
    let pages = pages_of(common::document(&[page]));
    assert_size(&pages[0], 595.0, 842.0, 1.0);
}

#[test]
fn user_unit_is_ignored() {
    let mut doc = common::document(&[Page::default()]);
    let page = doc.get_pages()[&1];
    let page = doc.get_dictionary_mut(page).expect("the page");
    page.set("UserUnit", 2);
    assert_size(&pages_of(doc)[0], 612.0, 792.0, 0.001);
}

/// hayro reads the boxes as `f32`, where a size or a corner can overflow.
#[test]
fn box_that_is_not_finite_is_malformed() {
    let max = f64::from(f32::MAX);
    let file = |media_box| {
        let page = Page {
            media_box,
            ..Default::default()
        };
        common::save_classic(common::document(&[page]))
    };

    // The corners are finite, but the width is not.
    let error = Document::open(file([-max, 0.0, max, 792.0])).expect_err("infinite width");
    assert_eq!(error, PdfError::Malformed);

    // lopdf can't write a number above `f32::MAX`, so raise its first digits.
    let mut bytes = file([max, 0.0, max, 792.0]);
    let mut raised = 0;
    while let Some(at) = bytes.windows(8).position(|window| window == b"34028235") {
        bytes[at..at + 8].copy_from_slice(b"99999999");
        raised += 1;
    }
    assert_eq!(raised, 2);
    let error = Document::open(bytes).expect_err("infinite corner");
    assert_eq!(error, PdfError::Malformed);
}
