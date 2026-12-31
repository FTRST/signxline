//! Builds the PDFs the unit tests use: copies of the functions they need from
//! `crates/signxline-pdf/tests/common/mod.rs` at commit 4737cb8.

use std::fs;
use std::path::PathBuf;

use lopdf::xref::XrefType;
use lopdf::{
    Dictionary, Document, EncryptionState, EncryptionVersion, Object, ObjectId, Permissions,
    Stream, dictionary,
};

/// One page. The default is a Letter page with a line of text in Helvetica.
#[derive(Clone)]
pub struct Page {
    /// `[x0, y0, x1, y1]` in user space, like `crop_box`.
    pub media_box: [f64; 4],
    pub crop_box: Option<[f64; 4]>,
    pub rotate: Option<i64>,
    /// The content stream, written uncompressed.
    pub content: Vec<u8>,
    /// The font resources: name and font dictionary.
    pub fonts: Vec<(String, Dictionary)>,
}

impl Default for Page {
    fn default() -> Self {
        Page {
            media_box: [0.0, 0.0, 612.0, 792.0],
            crop_box: None,
            rotate: None,
            content: b"BT /F1 12 Tf 72 720 Td (Hello) Tj ET".to_vec(),
            fonts: vec![("F1".to_string(), helvetica())],
        }
    }
}

/// The standard Helvetica, not embedded.
pub fn helvetica() -> Dictionary {
    dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    }
}

/// Builds a document with these pages in a flat page tree. It can be changed
/// before it is saved with [`save_classic`]. The trailer has an `/ID`, which
/// encryption needs.
pub fn document(pages: &[Page]) -> Document {
    let mut doc = Document::with_version("1.7");
    let tree = doc.new_object_id();

    let mut kids: Vec<Object> = Vec::new();
    for page in pages {
        let mut fonts = Dictionary::new();
        for (name, font) in &page.fonts {
            let font = doc.add_object(font.clone());
            fonts.set(name.as_str(), font);
        }
        let content = doc.add_object(Stream::new(Dictionary::new(), page.content.clone()));
        let mut dict = dictionary! {
            "Type" => "Page",
            "Parent" => tree,
            "MediaBox" => numbers(&page.media_box),
            "Resources" => dictionary! { "Font" => fonts },
            "Contents" => content,
        };
        if let Some(crop_box) = &page.crop_box {
            dict.set("CropBox", numbers(crop_box));
        }
        if let Some(rotate) = page.rotate {
            dict.set("Rotate", rotate);
        }
        kids.push(doc.add_object(dict).into());
    }

    let root = dictionary! {
        "Type" => "Pages",
        "Count" => kids.len() as i64,
        "Kids" => kids,
    };
    doc.set_object(tree, root);
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
    doc.trailer.set("Root", catalog);
    let id = Object::string_literal("signxline-test-1");
    doc.trailer.set("ID", vec![id.clone(), id]);
    doc
}

fn numbers(values: &[f64]) -> Vec<Object> {
    values.iter().map(|value| Object::from(*value)).collect()
}

/// Adds a form XObject as large as a Letter page. Its font `F1` is Helvetica.
pub fn add_form(doc: &mut Document, matrix: [f64; 6], content: &str) -> ObjectId {
    let dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Form",
        "BBox" => numbers(&[0.0, 0.0, 612.0, 792.0]),
        "Matrix" => numbers(&matrix),
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => helvetica() } },
    };
    doc.add_object(Stream::new(dict, content.into()))
}

/// Puts a widget with these entries on a page. Without a `/Rect` it is at
/// `100 100 200 120`.
pub fn add_field(doc: &mut Document, page: u32, entries: Dictionary) -> ObjectId {
    let mut widget = dictionary! {
        "Type" => "Annot",
        "Subtype" => "Widget",
        "Rect" => numbers(&[100.0, 100.0, 200.0, 120.0]),
    };
    for (key, value) in entries {
        widget.set(key, value);
    }
    let widget = doc.add_object(widget);
    add_annotation(doc, page, widget);
    widget
}

/// Adds an annotation to the end of a page's list.
pub fn add_annotation(doc: &mut Document, page: u32, annotation: impl Into<Object>) {
    let id = doc.get_pages()[&page];
    let page = doc.get_dictionary_mut(id).expect("the page");
    if !page.has(b"Annots") {
        page.set("Annots", Vec::<Object>::new());
    }
    let list = page.get_mut(b"Annots").and_then(Object::as_array_mut);
    list.expect("the annotations").push(annotation.into());
}

/// Adds an optional content group that is switched on or off.
pub fn add_layer(doc: &mut Document, on: bool) -> ObjectId {
    let layer = doc.add_object(dictionary! {
        "Type" => "OCG",
        "Name" => Object::string_literal("Layer"),
    });
    let layers = vec![Object::Reference(layer)];
    let state = if on { "ON" } else { "OFF" };
    let properties = dictionary! {
        "OCGs" => layers.clone(),
        "D" => dictionary! { state => layers },
    };
    let catalog = doc.catalog_mut().expect("the catalog");
    catalog.set("OCProperties", properties);
    layer
}

/// Encrypts the document with 128-bit RC4 (`/V 2`).
pub fn encrypt(doc: &mut Document, owner_password: &str, user_password: &str) {
    let state = EncryptionState::try_from(EncryptionVersion::V2 {
        document: doc,
        owner_password,
        user_password,
        key_length: 128,
        permissions: Permissions::all(),
    })
    .expect("encryption state");
    doc.encrypt(&state).expect("encrypt");
}

/// Saves with a classic cross-reference table.
pub fn save_classic(mut doc: Document) -> Vec<u8> {
    doc.reference_table.cross_reference_type = XrefType::CrossReferenceTable;
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).expect("save");
    bytes
}

/// The file that `release/open-test.mjs` opens with the built app.
fn sample_path() -> PathBuf {
    [env!("CARGO_MANIFEST_DIR"), "..", "release", "sample.pdf"]
        .iter()
        .collect()
}

/// A page with one text field. The zero byte, which counts as a space in a PDF, is there
/// for Git: without it, Git on Windows would take the file for text and change the ends of
/// its lines, and with them the places that its cross-reference table names.
fn sample() -> Vec<u8> {
    let page = Page {
        content: b"BT /F1 12 Tf 72 720 Td\0(Sample for the start test. Name:) Tj ET".to_vec(),
        ..Page::default()
    };
    let mut doc = document(&[page]);
    let entries = dictionary! {
        "FT" => "Tx",
        "T" => Object::string_literal("name"),
        "Rect" => numbers(&[72.0, 680.0, 272.0, 704.0]),
    };
    add_field(&mut doc, 1, entries);
    save_classic(doc)
}

/// `cargo test --lib write_sample -- --ignored` writes the file again.
#[test]
#[ignore = "writes release/sample.pdf: run by hand"]
fn write_sample() {
    fs::write(sample_path(), sample()).unwrap();
}

#[test]
fn sample_is_a_page_with_a_text_field() {
    let bytes = fs::read(sample_path()).unwrap();
    assert!(bytes.contains(&0), "Git could take it for text");
    let doc = Document::load_mem(&bytes).unwrap();
    let pages = doc.get_pages();
    assert_eq!(pages.len(), 1);
    let annotations = doc.get_page_annotations(pages[&1]).unwrap();
    let [field] = annotations.as_slice() else {
        panic!("{} annotations", annotations.len());
    };
    assert_eq!(field.get(b"FT").unwrap().as_name().unwrap(), b"Tx");
}
