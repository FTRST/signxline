//! Builds the PDFs the tests use.
//!
//! Unit tests in `src/` include this file with `#[path]`, so it uses lopdf
//! only and never `signxline_pdf`. Each test binary uses a part of it.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use lopdf::encryption::crypt_filters::{Aes128CryptFilter, CryptFilter};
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
/// before it is saved with [`save_classic`] or [`save_modern`]. The trailer has
/// an `/ID`, which encryption needs.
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

/// The root of the page tree.
pub fn page_tree(doc: &Document) -> ObjectId {
    let catalog = doc.catalog().expect("the catalog");
    let tree = catalog.get(b"Pages").and_then(Object::as_reference);
    tree.expect("the page tree")
}

/// The dictionary of a page. Page numbers start at 1.
pub fn page_mut(doc: &mut Document, page: u32) -> &mut Dictionary {
    let id = doc.get_pages()[&page];
    doc.get_dictionary_mut(id).expect("the page")
}

/// Adds an entry to the resources of a page, such as a form to `XObject`. Page
/// numbers start at 1.
pub fn add_resource(
    doc: &mut Document,
    page: u32,
    kind: &str,
    name: &str,
    value: impl Into<Object>,
) {
    let id = doc.get_pages()[&page];
    let page = doc.get_dictionary_mut(id).expect("the page");
    let resources = page.get_mut(b"Resources").and_then(Object::as_dict_mut);
    let resources = resources.expect("the resources");
    if !resources.has(kind.as_bytes()) {
        resources.set(kind, Dictionary::new());
    }
    let entries = resources.get_mut(kind.as_bytes());
    let entries = entries.and_then(Object::as_dict_mut).expect("the entries");
    entries.set(name, value);
}

/// Adds a form XObject as large as a Letter page. Its font `F1` is Helvetica.
pub fn add_form(doc: &mut Document, matrix: [f64; 6], content: &str) -> ObjectId {
    add_form_with_size(doc, (612.0, 792.0), matrix, content)
}

fn add_form_with_size(
    doc: &mut Document,
    (width, height): (f64, f64),
    matrix: [f64; 6],
    content: &str,
) -> ObjectId {
    let dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Form",
        "BBox" => numbers(&[0.0, 0.0, width, height]),
        "Matrix" => numbers(&matrix),
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => helvetica() } },
    };
    doc.add_object(Stream::new(dict, content.into()))
}

/// Adds an image XObject with 8 bits per channel. The rows start at the top.
pub fn add_image(doc: &mut Document, width: u32, height: u32, rgb: Vec<u8>) -> ObjectId {
    let dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => width,
        "Height" => height,
        "ColorSpace" => "DeviceRGB",
        "BitsPerComponent" => 8,
    };
    doc.add_object(Stream::new(dict, rgb))
}

/// Puts a text field on a page whose appearance shows the text in 18 point
/// Helvetica, 4 points from the left and 9 from the bottom of the field.
pub fn add_filled_field(doc: &mut Document, page: u32, rect: [f64; 4], text: &str) {
    let size = (rect[2] - rect[0], rect[3] - rect[1]);
    let content = format!("/Tx BMC q BT /F1 18 Tf 4 9 Td ({text}) Tj ET Q EMC");
    let appearance = add_form_with_size(doc, size, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], &content);
    add_widget(doc, page, rect, appearance);
}

/// Puts a text field on a page, with this form XObject as its appearance.
pub fn add_widget(doc: &mut Document, page: u32, rect: [f64; 4], appearance: ObjectId) {
    let widget = dictionary! {
        "FT" => "Tx",
        "T" => Object::string_literal("field"),
        "F" => 4,
        "Rect" => numbers(&rect),
        "AP" => dictionary! { "N" => appearance },
    };
    add_field(doc, page, widget);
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

/// Gives the document a form with these fields at the top of its tree.
pub fn set_form(doc: &mut Document, fields: &[ObjectId]) {
    let fields: Vec<Object> = fields.iter().map(|id| Object::Reference(*id)).collect();
    let catalog = doc.catalog_mut().expect("the catalog");
    catalog.set("AcroForm", dictionary! { "Fields" => fields });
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

/// Adds a `/ToUnicode` map with one entry. The code is in hexadecimal.
pub fn add_to_unicode(doc: &mut Document, code: &str, text: &str) -> ObjectId {
    let (low, high) = ("0".repeat(code.len()), "F".repeat(code.len()));
    let units = text.encode_utf16().map(|unit| format!("{unit:04X}"));
    let text: String = units.collect();
    let map = format!(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CMapName /Test def\n/CMapType 2 def\n\
         1 begincodespacerange\n<{low}> <{high}>\nendcodespacerange\n\
         1 beginbfchar\n<{code}> <{text}>\nendbfchar\n\
         endcmap\nend\nend\n"
    );
    doc.add_object(Stream::new(Dictionary::new(), map.into()))
}

/// A Type 3 font whose only glyph is `a`, a square half an em wide.
pub fn type3_font(doc: &mut Document) -> Dictionary {
    let square = b"500 0 0 0 500 500 d1 0 0 500 500 re f".to_vec();
    let square = doc.add_object(Stream::new(Dictionary::new(), square));
    dictionary! {
        "Type" => "Font",
        "Subtype" => "Type3",
        "FontBBox" => numbers(&[0.0, 0.0, 500.0, 500.0]),
        "FontMatrix" => numbers(&[0.001, 0.0, 0.0, 0.001, 0.0, 0.0]),
        "CharProcs" => dictionary! { "a" => square },
        "Encoding" => dictionary! {
            "Type" => "Encoding",
            "Differences" => vec![Object::from(97), Object::from("a")],
        },
        "FirstChar" => 97,
        "LastChar" => 97,
        "Widths" => numbers(&[500.0]),
        "Resources" => Dictionary::new(),
    }
}

/// A composite font with two-byte codes, not embedded and without `/ToUnicode`.
pub fn type0_font() -> Dictionary {
    let descendant = dictionary! {
        "Type" => "Font",
        "Subtype" => "CIDFontType2",
        "BaseFont" => "Helvetica",
        "CIDSystemInfo" => dictionary! {
            "Registry" => Object::string_literal("Adobe"),
            "Ordering" => Object::string_literal("Identity"),
            "Supplement" => 0,
        },
        "DW" => 500,
    };
    dictionary! {
        "Type" => "Font",
        "Subtype" => "Type0",
        "BaseFont" => "Helvetica",
        "Encoding" => "Identity-H",
        "DescendantFonts" => vec![Object::Dictionary(descendant)],
    }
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

/// Encrypts the document with 128-bit AES (`/V 4`), with the empty user
/// password. The crypt filter is called `StdCF`.
pub fn encrypt_aes(doc: &mut Document) {
    encrypt_aes_with(doc, true);
}

/// Like [`encrypt_aes`]. Objects of the type `Metadata` can be left out.
pub fn encrypt_aes_with(doc: &mut Document, encrypt_metadata: bool) {
    let filter: Arc<dyn CryptFilter> = Arc::new(Aes128CryptFilter);
    let state = EncryptionState::try_from(EncryptionVersion::V4 {
        document: doc,
        encrypt_metadata,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), filter)]),
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: "owner",
        user_password: "",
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

/// Saves with object streams and a cross-reference stream. lopdf leaves out
/// the object streams when the document is encrypted.
pub fn save_modern(mut doc: Document) -> Vec<u8> {
    let mut bytes = Vec::new();
    doc.save_modern(&mut bytes).expect("save");
    bytes
}

/// Where the entry of an object in use starts in the cross-reference table.
#[track_caller]
pub fn table_entry(bytes: &[u8], id: ObjectId) -> usize {
    let table = bytes.windows(6).rposition(|window| window == b"\nxref\n");
    let table = table.expect("the table") + 6;
    let first = bytes[table..].iter().position(|byte| *byte == b'\n');
    let first = table + first.expect("the first entry") + 1;
    assert!(bytes[table..].starts_with(b"0 "), "not one section");
    let entry = first + 20 * id.0 as usize;
    assert_eq!(bytes[entry + 17], b'n');
    entry
}

/// Gives the second object the offset of the first one.
#[track_caller]
pub fn copy_offset(bytes: &mut [u8], from: ObjectId, to: ObjectId) {
    let from = table_entry(bytes, from);
    let to = table_entry(bytes, to);
    bytes.copy_within(from..from + 10, to);
}
