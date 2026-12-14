//! Stamping pages and removing form fields.

mod common;

use common::Page;
use lopdf::content::Content;
use lopdf::{Dictionary, Object, ObjectId, Stream, StringFormat, dictionary};
use signxline_pdf::{AnchorQuery, Document, Glyph, PageText, PdfError, RenderSize};

const STAMP: &str = "Envelope ID: 00000000-0000-4000-8000-000000000001";

fn page(content: &str) -> Page {
    Page {
        content: content.into(),
        ..Default::default()
    }
}

fn string(text: &str) -> Object {
    Object::string_literal(text)
}

fn open(doc: lopdf::Document) -> Document {
    Document::open(common::save_classic(doc)).expect("the file must open")
}

fn reopen(bytes: Vec<u8>) -> Document {
    Document::open(bytes).expect("the written file must open")
}

fn load(bytes: &[u8]) -> lopdf::Document {
    lopdf::Document::load_mem(bytes).expect("lopdf must load it")
}

#[track_caller]
fn stamp(doc: lopdf::Document) -> Vec<u8> {
    open(doc).stamp_all_pages(STAMP).expect("a stamped file")
}

#[track_caller]
fn without_fields(doc: lopdf::Document) -> Vec<u8> {
    let doc = open(doc);
    doc.remove_form_fields().expect("a file without fields")
}

/// Both operations refuse the file, although it opens.
#[track_caller]
fn assert_cannot_rewrite(doc: &Document) {
    let refused = Err(PdfError::CannotRewrite);
    assert_eq!(doc.stamp_all_pages(STAMP), refused, "stamping");
    assert_eq!(doc.remove_form_fields(), refused, "removing fields");
}

fn join(glyphs: &[Glyph]) -> String {
    glyphs.iter().map(|glyph| glyph.text.as_str()).collect()
}

/// The text of each page.
fn texts(doc: &Document) -> Vec<String> {
    let pages = doc.text().expect("the text");
    pages.iter().map(|page| join(&page.glyphs)).collect()
}

fn contains(bytes: &[u8], text: &str) -> bool {
    let mut windows = bytes.windows(text.len());
    windows.any(|window| window == text.as_bytes())
}

/// Whether anything is drawn in a part of a page, which is
/// `[left, top, right, bottom]` in the displayed page.
fn has_ink(doc: &Document, page: u32, [left, top, right, bottom]: [f64; 4]) -> bool {
    const SCALE: f64 = 2.0;
    let image = doc.render(page, RenderSize::Scale(SCALE));
    let image = image.expect("an image");
    let side = |points: f64| (points * SCALE) as usize;
    let pixels = image.rgba.as_chunks::<4>().0;
    let rows = pixels.chunks(image.width as usize);
    let rows = rows.take(side(bottom)).skip(side(top));
    rows.flat_map(|row| &row[side(left)..side(right)])
        .any(|pixel| *pixel != [255; 4])
}

/// Checks that the page ends with the stamp, at its place and upright. `E` and
/// `1` stand on the baseline, which is 5.03 points below the top.
#[track_caller]
fn assert_stamp(page: &PageText) {
    let start = page.glyphs.len().checked_sub(STAMP.len());
    let stamp = &page.glyphs[start.expect("no room for the stamp")..];
    assert_eq!(join(stamp), STAMP);

    let (first, last) = (stamp[0].bounds, stamp[STAMP.len() - 1].bounds);
    let pairs = [
        (first.x, 18.0),
        (first.y, 12.0),
        (first.y + first.height, 17.03),
        (last.y + last.height, 17.03),
    ];
    let close = |(actual, expected): &(f64, f64)| (actual - expected).abs() <= 0.2;
    assert!(pairs.iter().all(close), "{first:?}, {last:?}");
    assert!(last.x > first.x + 100.0, "{first:?}, {last:?}");
}

/// The stamp is on the only page, and the operators around it are balanced.
#[track_caller]
fn assert_stamped_and_balanced(bytes: &[u8]) {
    let written = reopen(bytes.to_vec());
    let pages = written.text().expect("the text");
    assert_eq!(pages.len(), 1);
    assert_stamp(&pages[0]);

    let file = load(bytes);
    let content = file.get_page_content(file.get_pages()[&1]);
    let content = Content::decode_strict(&content).expect("the operators");
    let (mut depth, mut in_text, mut marks) = (0, false, 0);
    let mut at_stamp = None;
    for operation in &content.operations {
        match operation.operator.as_str() {
            "q" => depth += 1,
            "Q" => depth -= 1,
            "BT" => {
                at_stamp = Some((depth, in_text, marks));
                in_text = true;
            }
            "ET" => in_text = false,
            "BMC" | "BDC" => marks += 1,
            "EMC" => marks -= 1,
            _ => {}
        }
        assert!(depth >= 0, "more Q than q");
    }
    assert_eq!(at_stamp, Some((0, false, 0)), "the state at the stamp");
    assert_eq!(
        (depth, in_text, marks),
        (0, false, 0),
        "the state at the end"
    );
}

/// Adds the first page to the end of the page tree again.
fn list_first_page_twice(doc: &mut lopdf::Document) {
    let first = doc.get_pages()[&1];
    let count = doc.get_pages().len() as i64 + 1;
    let tree = common::page_tree(doc);
    let root = doc.get_dictionary_mut(tree).expect("the tree");
    root.set("Count", count);
    let kids = root.get_mut(b"Kids").and_then(Object::as_array_mut);
    kids.expect("the kids").push(first.into());
}

/// A page with the origin of its visible box at (50, 60).
fn offset_page(rotate: i64) -> Page {
    Page {
        media_box: [0.0, 0.0, 700.0, 900.0],
        crop_box: Some([50.0, 60.0, 662.0, 852.0]),
        rotate: Some(rotate),
        ..Default::default()
    }
}

#[test]
fn stamp_is_on_every_page() {
    let pages = [Page::default(), page(""), Page::default()];
    let written = reopen(stamp(common::document(&pages)));
    let found = written.find_anchors(&[AnchorQuery::new(STAMP)]);
    let found = found.expect("the matches");
    let pages: Vec<u32> = found[0].iter().map(|found| found.page).collect();
    assert_eq!(pages, [1, 2, 3]);
}

#[test]
fn stamp_position_in_all_rotations() {
    let pages = [0, 90, 180, 270].map(offset_page);
    let written = reopen(stamp(common::document(&pages)));
    let pages = written.text().expect("the text");
    assert_eq!(pages.len(), 4);
    for page in &pages {
        let first = page.glyphs[page.glyphs.len() - STAMP.len()].bounds;
        assert!((first.x - 18.0).abs() <= 0.2, "{first:?}");
        assert!((first.y - 12.0).abs() <= 0.2, "{first:?}");
    }
}

#[test]
fn stamp_reads_left_to_right_when_rotated() {
    for rotate in [0, 90, 180, 270] {
        let written = reopen(stamp(common::document(&[offset_page(rotate)])));
        assert_stamp(&written.text().expect("the text")[0]);
    }
}

#[test]
fn stamp_is_visible() {
    for rotate in [0, 90] {
        let doc = common::document(&[offset_page(rotate)]);
        let place = [18.0, 12.0, 150.0, 17.0];
        assert!(!has_ink(&open(doc.clone()), 1, place), "before the stamp");
        assert!(has_ink(&reopen(stamp(doc)), 1, place), "{rotate} degrees");
    }
}

#[test]
fn stamp_ignores_a_changed_matrix() {
    let content = "BT /F1 12 Tf 72 720 Td (Hello) Tj ET 2 0 0 2 0 0 cm";
    assert_stamped_and_balanced(&stamp(common::document(&[page(content)])));
}

/// All of these belong to the state that the wrapper restores.
#[test]
fn stamp_ignores_a_changed_state() {
    let content = "0 0 10 10 re W n 1 g 3 Tr 5 Tc 9 Tw 50 Tz 4 Ts 20 TL";
    let doc = common::document(&[page(content)]);
    let bytes = stamp(doc);
    assert_stamped_and_balanced(&bytes);
    assert!(has_ink(&reopen(bytes), 1, [18.0, 12.0, 150.0, 17.0]));
}

#[test]
fn stamp_survives_unbalanced_content() {
    let contents = [
        "q Q",
        "2 0 0 2 0 0 cm",
        "q q",
        "Q 2 0 0 2 0 0 cm",
        "q Q 2 0 0 2 0 0 cm Q",
        "Q Q q",
        "(q Q Q) Tj",
        // Left open at the end.
        "BT /F1 12 Tf 72 720 Td (Hello) Tj",
        "q /Span BMC BT /F1 12 Tf 72 720 Td (Hello) Tj",
        "Q q q % a comment without an end",
    ];
    for content in contents {
        println!("{content}");
        assert_stamped_and_balanced(&stamp(common::document(&[page(content)])));
    }
}

#[test]
fn content_split_inside_an_operator_pair() {
    let mut doc = common::document(&[page("")]);
    let parts = [
        "q 2 0 0 2 0 0 cm",
        "Q BT /F1 12 Tf 72 720 Td (Hello) Tj",
        "ET",
    ];
    let parts: Vec<Object> = parts
        .iter()
        .map(|part| Stream::new(Dictionary::new(), part.as_bytes().to_vec()))
        .map(|part| doc.add_object(part).into())
        .collect();
    // The list can be an object of its own.
    let list = doc.add_object(parts.clone());
    for contents in [Object::Array(parts), Object::Reference(list)] {
        let mut doc = doc.clone();
        common::page_mut(&mut doc, 1).set("Contents", contents);
        let bytes = stamp(doc);
        assert_stamped_and_balanced(&bytes);
        assert_eq!(texts(&reopen(bytes)), [format!("Hello{STAMP}")]);
    }
}

#[test]
fn page_without_content_is_stamped() {
    let mut doc = common::document(&[page("")]);
    let page = common::page_mut(&mut doc, 1);
    page.remove(b"Contents");
    page.remove(b"Resources");
    assert_stamped_and_balanced(&stamp(doc));
}

/// The content ends inside a layer that is switched off.
#[test]
fn stamp_is_not_in_a_hidden_layer() {
    let content = "BT /F1 12 Tf 72 720 Td (a) Tj ET \
                   /OC /Layer BDC BT /F1 12 Tf 72 700 Td (b) Tj ET";
    let mut doc = common::document(&[page(content)]);
    let layer = common::add_layer(&mut doc, false);
    common::add_resource(&mut doc, 1, "Properties", "Layer", layer);
    let bytes = stamp(doc);
    assert_stamped_and_balanced(&bytes);
    assert_eq!(texts(&reopen(bytes)), [format!("a{STAMP}")]);
}

#[test]
fn stamp_does_not_touch_shared_resources() {
    let pages = [Page::default(), Page::default()];
    let font_names = |file: &lopdf::Document, id: ObjectId, is_entry: bool| {
        let mut dict = file.get_dictionary(id).expect("the dictionary");
        if is_entry {
            let resources = dict.get(b"Resources").and_then(Object::as_dict);
            dict = resources.expect("the resources");
        }
        let fonts = dict.get(b"Font").and_then(Object::as_dict);
        let fonts = fonts.expect("the fonts").iter();
        fonts.map(|(name, _)| name.clone()).collect::<Vec<_>>()
    };
    // Both pages refer to the resources, or both inherit them.
    for inherited in [false, true] {
        let mut doc = common::document(&pages);
        let resources = common::page_mut(&mut doc, 1).remove(b"Resources");
        let resources = resources.expect("the resources");
        common::page_mut(&mut doc, 2).remove(b"Resources");
        let holder = if inherited {
            let tree = common::page_tree(&doc);
            let root = doc.get_dictionary_mut(tree).expect("the tree");
            root.set("Resources", resources);
            tree
        } else {
            let shared = doc.add_object(resources);
            for number in [1, 2] {
                common::page_mut(&mut doc, number).set("Resources", shared);
            }
            shared
        };

        let bytes = stamp(doc);
        let names = font_names(&load(&bytes), holder, inherited);
        assert_eq!(names, [b"F1".to_vec()], "inherited: {inherited}");
        let written = reopen(bytes);
        assert_eq!(texts(&written), vec![format!("Hello{STAMP}"); 2]);
        for page in &written.text().expect("the text") {
            assert_stamp(page);
        }
    }
}

#[test]
fn stamp_refuses_other_characters() {
    let doc = open(common::document(&[Page::default()]));
    for text in ["é", "a\nb", "a\tb", "\u{7F}", "a\0", "", "  "] {
        let result = doc.stamp_all_pages(text);
        assert_eq!(result, Err(PdfError::UnsupportedText), "{text:?}");
    }
    // The text is checked before the file.
    let mut twice = common::document(&[Page::default()]);
    list_first_page_twice(&mut twice);
    let result = open(twice).stamp_all_pages("é");
    assert_eq!(result, Err(PdfError::UnsupportedText));
}

#[test]
fn every_printable_character_is_stamped() {
    let all: String = (' '..='~').collect();
    let doc = open(common::document(&[Page::default()]));
    for text in [all.as_str(), "  two  spaces  ", r"(\) <(", "fi ffl"] {
        let written = doc.stamp_all_pages(text).expect("a stamped file");
        assert_eq!(texts(&reopen(written)), [format!("Hello{text}")]);
    }
}

#[test]
fn original_text_is_kept() {
    let pages = [
        page("BT /F1 12 Tf 72 720 Td (First) Tj ET"),
        // The same text as the stamp.
        page(&format!("BT /F1 12 Tf 72 720 Td ({STAMP}) Tj ET")),
    ];
    let doc = common::document(&pages);
    let before = open(doc.clone()).text().expect("the text");
    let after = reopen(stamp(doc)).text().expect("the text");
    for (before, after) in before.iter().zip(&after) {
        let (kept, _) = after.glyphs.split_at(before.glyphs.len());
        assert!(kept == before.glyphs, "page {}", before.page);
        assert_eq!(after.glyphs.len(), kept.len() + STAMP.len());
        assert_stamp(after);
    }
}

#[test]
fn file_can_be_stamped_twice() {
    let once = reopen(stamp(common::document(&[Page::default()])));
    let twice = once.stamp_all_pages(STAMP).expect("a stamped file");
    assert_stamped_and_balanced(&twice);
    assert_eq!(texts(&reopen(twice)), [format!("Hello{STAMP}{STAMP}")]);
}

#[test]
fn object_stream_file_is_rewritten() {
    let mut doc = common::document(&[Page::default()]);
    let field = dictionary! { "FT" => "Tx", "T" => string("a"), "V" => string("b") };
    let field = common::add_field(&mut doc, 1, field);
    common::set_form(&mut doc, &[field]);
    let doc = Document::open(common::save_modern(doc)).expect("the file must open");
    let stamped = doc.stamp_all_pages(STAMP).expect("a stamped file");
    assert_stamped_and_balanced(&stamped);

    let removed = reopen(doc.remove_form_fields().expect("a file without fields"));
    assert_eq!(removed.form_fields().expect("the fields").len(), 0);
    assert_eq!(texts(&removed), ["Hello"]);
}

#[test]
fn empty_password_file_is_stamped_unencrypted() {
    let mut rc4 = common::document(&[Page::default()]);
    common::encrypt(&mut rc4, "owner", "");
    // An older encryption dictionary, which the trailer doesn't name.
    let id = rc4.trailer.get(b"Encrypt").and_then(Object::as_reference);
    let dict = rc4.get_dictionary(id.expect("a reference"));
    let dict = dict.expect("the dictionary").clone();
    rc4.add_object(dict);

    let mut aes = common::document(&[Page::default()]);
    common::encrypt_aes(&mut aes);

    for doc in [rc4, aes] {
        let bytes = common::save_classic(doc);
        assert!(contains(&bytes, "/Encrypt"), "not encrypted");
        let doc = Document::open(bytes).expect("the file must open");
        let stamped = doc.stamp_all_pages(STAMP).expect("a stamped file");
        let removed = doc.remove_form_fields().expect("a file without fields");
        let with_stamp = format!("Hello{STAMP}");
        for (bytes, text) in [(stamped, with_stamp.as_str()), (removed, "Hello")] {
            let file = load(&bytes);
            assert!(!file.was_encrypted() && !file.trailer.has(b"Encrypt"));
            let mut dicts = file.objects.values().filter_map(|o| o.as_dict().ok());
            assert!(!dicts.any(|dict| dict.has(b"O") && dict.has(b"U")));
            assert_eq!(texts(&reopen(bytes)), [text]);
        }
    }
}

/// The name in the text doesn't make the file an encrypted one.
#[test]
fn plain_file_with_the_name_encrypt_is_rewritten() {
    let doc = common::document(&[page("BT /F1 12 Tf 72 720 Td (/Encrypt) Tj ET")]);
    for bytes in [common::save_classic(doc.clone()), common::save_modern(doc)] {
        assert!(contains(&bytes, "(/Encrypt)"), "no name");
        let doc = reopen(bytes);
        let stamped = doc.stamp_all_pages(STAMP).expect("a stamped file");
        assert_eq!(texts(&reopen(stamped)), [format!("/Encrypt{STAMP}")]);
        let removed = doc.remove_form_fields().expect("a file without fields");
        assert_eq!(texts(&reopen(removed)), ["/Encrypt"]);
    }
}

/// With the older dictionary in it, our own file would not open.
#[test]
fn older_encryption_dict_of_a_stream_is_deleted() {
    let mut doc = common::document(&[Page::default()]);
    common::encrypt(&mut doc, "owner", "");
    let id = doc.trailer.get(b"Encrypt").and_then(Object::as_reference);
    let dict = doc.get_dictionary(id.expect("a reference"));
    let dict = dict.expect("the dictionary").clone();
    doc.add_object(Stream::new(dict, vec![b'x'; 16]));
    let doc = Document::open(common::save_classic(doc)).expect("the file must open");
    let stamped = doc.stamp_all_pages(STAMP).expect("a stamped file");
    assert!(!contains(&stamped, "/Standard"));
    assert_eq!(texts(&reopen(stamped)), [format!("Hello{STAMP}")]);
}

/// lopdf would keep the encrypted data of an object that it can't decrypt.
#[test]
fn object_that_cannot_be_decrypted_is_refused() {
    let encrypted = |change: &dyn Fn(&mut lopdf::Document, ObjectId, ObjectId)| {
        let mut doc = common::document(&[Page::default()]);
        let stream = doc.add_object(Stream::new(Dictionary::new(), vec![b'x'; 40]));
        // The contents of a signature are never encrypted.
        let dict = doc.add_object(dictionary! {
            "Text" => string("some text"),
            "List" => vec![string("more text")],
            "Signature" => dictionary! { "Type" => "Sig", "Contents" => string("signature") },
        });
        let catalog = doc.catalog_mut().expect("the catalog");
        catalog.set("Extra", vec![stream.into(), Object::from(dict)]);
        common::encrypt_aes(&mut doc);
        change(&mut doc, stream, dict);
        open(doc)
    };

    let intact = encrypted(&|_, _, _| {});
    let stamped = intact.stamp_all_pages(STAMP).expect("a stamped file");
    assert!(contains(&stamped, "some text") && contains(&stamped, "more text"));
    assert!(contains(&stamped, &"x".repeat(40)));
    assert!(intact.remove_form_fields().is_ok());

    // The length must be a multiple of 16.
    assert_cannot_rewrite(&encrypted(&|doc, stream, _| {
        let stream = doc.get_object_mut(stream).and_then(Object::as_stream_mut);
        let stream = stream.expect("the stream");
        let mut content = stream.content.clone();
        content.push(0);
        stream.set_content(content);
    }));
    assert_cannot_rewrite(&encrypted(&|doc, _, dict| {
        let dict = doc.get_dictionary_mut(dict).expect("the dictionary");
        let text = dict.get_mut(b"Text").and_then(Object::as_str_mut);
        text.expect("the text").push(0);
    }));
}

/// The table has a wrong offset for an annotation. hayro finds the object, and
/// lopdf goes on without it, so it would be missing in the written file.
#[test]
fn object_that_only_hayro_finds_is_refused() {
    let mut doc = common::document(&[page("")]);
    let note = dictionary! { "Type" => "Annot", "Subtype" => "Text", "Contents" => string("note") };
    let note = doc.add_object(note);
    common::add_annotation(&mut doc, 1, note);
    let mut bytes = common::save_classic(doc);
    assert!(reopen(bytes.clone()).stamp_all_pages("a").is_ok());

    let table = bytes.windows(6).rposition(|window| window == b"\nxref\n");
    let table = table.expect("the table") + 6;
    let first = bytes[table..].iter().position(|byte| *byte == b'\n');
    let entry = table + first.expect("the first entry") + 1 + 20 * note.0 as usize;
    assert_eq!(bytes[entry + 17], b'n');
    bytes[entry..][..10].copy_from_slice(b"0000000003");
    assert!(!load(&bytes).has_object(note), "lopdf finds it");
    assert_cannot_rewrite(&reopen(bytes));
}

#[test]
fn content_that_cannot_be_decoded_is_refused() {
    let mut doc = common::document(&[Page::default()]);
    let dict = dictionary! { "Filter" => "JBIG2Decode" };
    let broken = doc.add_object(Stream::new(dict, b"q q".to_vec()));
    let page = common::page_mut(&mut doc, 1);
    let content = page.get(b"Contents").expect("the content").clone();
    page.set("Contents", vec![content, broken.into()]);
    let doc = open(doc);
    assert_eq!(texts(&doc), ["Hello"]);
    let result = doc.stamp_all_pages(STAMP);
    assert_eq!(result, Err(PdfError::CannotRewrite));
}

/// hayro inherits resources from the node that lists the page, lopdf only from
/// the `/Parent`.
#[test]
fn resources_that_are_inherited_differently_are_refused() {
    let mut doc = common::document(&[Page::default()]);
    let page = common::page_mut(&mut doc, 1);
    let resources = page.remove(b"Resources").expect("the resources");
    let tree = common::page_tree(&doc);
    let root = doc.get_dictionary_mut(tree).expect("the tree");
    root.set("Resources", resources);
    assert_stamped_and_balanced(&stamp(doc.clone()));

    common::page_mut(&mut doc, 1).remove(b"Parent");
    let result = open(doc).stamp_all_pages(STAMP);
    assert_eq!(result, Err(PdfError::CannotRewrite));
}

/// A field with a value and a black appearance, a link, a signature, and a
/// structure tree that refers to both fields.
#[test]
fn remove_fields() {
    let mut doc = common::document(&[Page::default()]);
    let black = common::add_form(&mut doc, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], "0 0 612 792 re f");
    let parent = doc.new_object_id();
    let rect = [100, 500, 300, 530].map(Object::from).to_vec();
    let field = common::add_field(
        &mut doc,
        1,
        dictionary! { "Parent" => parent, "Rect" => rect, "AP" => dictionary! { "N" => black } },
    );
    let parent_field = dictionary! {
        "FT" => "Tx",
        "T" => string("SecretName"),
        "V" => string("SecretValue"),
        "Kids" => vec![Object::Reference(field)],
    };
    doc.set_object(parent, parent_field);
    let link = dictionary! {
        "Type" => "Annot",
        "Subtype" => "Link",
        "Rect" => [10, 10, 20, 20].map(Object::from).to_vec(),
    };
    let link = doc.add_object(link);
    common::add_annotation(&mut doc, 1, link);

    let value = doc.add_object(dictionary! {
        "Type" => "Sig",
        "Filter" => "Adobe.PPKLite",
        "Contents" => string("SecretSignature"),
    });
    let signature = dictionary! { "FT" => "Sig", "T" => string("s"), "V" => value };
    let signature = common::add_field(&mut doc, 1, signature);
    common::set_form(&mut doc, &[parent, signature]);

    let refer = |id: ObjectId| -> Object { dictionary! { "Type" => "OBJR", "Obj" => id }.into() };
    let element = doc.add_object(dictionary! {
        "Type" => "StructElem",
        "S" => "Form",
        "K" => vec![refer(field), refer(parent), refer(signature)],
    });
    let root = dictionary! { "Type" => "StructTreeRoot", "K" => element };
    let root = doc.add_object(root);
    let catalog = doc.catalog_mut().expect("the catalog");
    catalog.set("StructTreeRoot", root);
    // A certification refers to the signature as well.
    catalog.set("Perms", dictionary! { "DocMDP" => value });

    let place = [100.0, 262.0, 300.0, 292.0];
    let before = open(doc.clone());
    assert!(has_ink(&before, 1, place));
    assert_eq!(before.form_fields().expect("the fields").len(), 2);
    assert_eq!(before.has_signatures(), Ok(true));
    assert!(contains(&common::save_classic(doc.clone()), "SecretValue"));

    let bytes = without_fields(doc);
    assert!(!contains(&bytes, "Secret"));
    let file = load(&bytes);
    assert!(!file.catalog().expect("the catalog").has(b"AcroForm"));
    for id in [field, parent, signature, value, black] {
        assert!(!file.has_object(id), "{id:?}");
    }
    assert!(file.has_object(element));
    let annotations = file.get_page_annotations(file.get_pages()[&1]);
    let annotations = annotations.expect("the annotations");
    assert_eq!(annotations.len(), 1);
    let subtype = annotations[0].get(b"Subtype").and_then(Object::as_name);
    assert_eq!(subtype.expect("the type"), b"Link");

    let written = reopen(bytes);
    assert!(!has_ink(&written, 1, place));
    assert!(has_ink(&written, 1, [72.0, 60.0, 110.0, 73.0]), "the text");
    assert_eq!(written.form_fields().expect("the fields").len(), 0);
    assert_eq!(written.has_signatures(), Ok(false));
    assert!(written.text() == before.text());
}

#[test]
fn remove_fields_without_a_form_succeeds() {
    let mut doc = common::document(&[Page::default()]);
    let link = dictionary! { "Type" => "Annot", "Subtype" => "Link" };
    common::add_annotation(&mut doc, 1, link);
    let bytes = without_fields(doc);
    let file = load(&bytes);
    let annotations = file.get_page_annotations(file.get_pages()[&1]);
    assert_eq!(annotations.expect("the annotations").len(), 1);
    assert_eq!(texts(&reopen(bytes)), ["Hello"]);
}

/// Two pages share a list, which is an object of its own. With only widgets in
/// it, the pages have no list afterwards.
#[test]
fn shared_lists_of_annotations_are_cleaned() {
    for with_link in [true, false] {
        let mut doc = common::document(&[Page::default(), Page::default()]);
        let widget = |name: &str| {
            dictionary! { "Subtype" => "Widget", "FT" => "Tx", "T" => string(name) }
        };
        // One is an object, and one is written inside the list. Its parent is
        // in no form.
        let parent = doc.add_object(dictionary! { "V" => string("SecretValue") });
        let mut inner = widget("SecretB");
        inner.set("Parent", parent);
        let outer = doc.add_object(widget("SecretA"));
        let mut items: Vec<Object> = vec![outer.into(), inner.into()];
        if with_link {
            items.push(dictionary! { "Subtype" => "Link" }.into());
        }
        let list = doc.add_object(items);
        for number in [1, 2] {
            common::page_mut(&mut doc, number).set("Annots", list);
        }

        let bytes = without_fields(doc);
        assert!(!contains(&bytes, "Secret"));
        let mut file = load(&bytes);
        assert_eq!(file.has_object(list), with_link);
        for number in [1, 2] {
            let page = common::page_mut(&mut file, number);
            assert_eq!(page.has(b"Annots"), with_link, "page {number}");
        }
        if with_link {
            let items = file.get_object(list).and_then(Object::as_array);
            assert_eq!(items.expect("the list").len(), 1);
        }
    }
}

/// A widget that is written there, or that is a stream, would stay in the file
/// without an error. A stamp leaves the annotations as they are.
#[test]
fn annotations_that_are_not_a_list_are_refused() {
    let widget = || {
        let value = string("SecretValue");
        dictionary! { "Subtype" => "Widget", "FT" => "Tx", "V" => value }
    };
    type Value = fn(&mut lopdf::Document, Dictionary) -> Object;
    let wrong: [(&str, Value); 7] = [
        ("a widget", |_, widget| widget.into()),
        ("a reference to a widget", |doc, widget| {
            doc.add_object(widget).into()
        }),
        ("a reference to a stream", |doc, widget| {
            doc.add_object(Stream::new(widget, Vec::new())).into()
        }),
        ("a reference to a reference", |doc, widget| {
            let link = dictionary! { "Subtype" => "Link" };
            let list = doc.add_object(vec![widget.into(), link.into()]);
            doc.add_object(Object::Reference(list)).into()
        }),
        ("a number", |_, _| 7.into()),
        ("a name", |_, _| "Widget".into()),
        ("a reference to a number", |doc, _| doc.add_object(7).into()),
    ];
    for (name, value) in wrong {
        let mut doc = common::document(&[Page::default(), Page::default()]);
        let value = value(&mut doc, widget());
        // The first page is as it should be.
        common::add_annotation(&mut doc, 1, widget());
        common::page_mut(&mut doc, 2).set("Annots", value);
        let doc = open(doc);
        let removed = doc.remove_form_fields().map(|bytes| bytes.len());
        assert_eq!(removed, Err(PdfError::CannotRewrite), "{name}");
        assert!(doc.stamp_all_pages(STAMP).is_ok(), "{name}");
    }
}

/// A widget in a list inside the list would stay too. One that is a stream would
/// as well, but the comparison finds it.
#[test]
fn items_that_are_not_annotations_are_refused() {
    type Item = fn(&mut lopdf::Document, Dictionary) -> Object;
    let wrong: [(&str, Item); 5] = [
        ("a list", |_, widget| vec![widget.into()].into()),
        ("a reference to a list", |doc, widget| {
            doc.add_object(vec![widget.into()]).into()
        }),
        ("a reference to a stream", |doc, widget| {
            doc.add_object(Stream::new(widget, Vec::new())).into()
        }),
        ("a number", |_, _| 7.into()),
        ("a reference to a number", |doc, _| doc.add_object(7).into()),
    ];
    for (name, item) in wrong {
        let mut doc = common::document(&[Page::default()]);
        let value = string("SecretValue");
        let widget = dictionary! { "Subtype" => "Widget", "FT" => "Tx", "V" => value };
        let item = item(&mut doc, widget);
        common::add_annotation(&mut doc, 1, dictionary! { "Subtype" => "Link" });
        common::add_annotation(&mut doc, 1, item);
        let doc = open(doc);
        let removed = doc.remove_form_fields().map(|bytes| bytes.len());
        assert_eq!(removed, Err(PdfError::CannotRewrite), "{name}");
        assert!(doc.stamp_all_pages(STAMP).is_ok(), "{name}");
    }
}

/// Such an item leads to no annotation, and the others are still removed or kept.
#[test]
fn items_that_are_null_are_no_obstacle() {
    let mut doc = common::document(&[Page::default()]);
    let null = doc.add_object(Object::Null);
    for item in [Object::Null, Object::Reference((9999, 0)), null.into()] {
        common::add_annotation(&mut doc, 1, item);
    }
    let value = string("SecretValue");
    let widget = dictionary! { "Subtype" => "Widget", "FT" => "Tx", "V" => value };
    common::add_annotation(&mut doc, 1, widget);
    common::add_annotation(&mut doc, 1, dictionary! { "Subtype" => "Link" });
    let bytes = without_fields(doc);
    assert!(!contains(&bytes, "SecretValue"));
    assert!(contains(&bytes, "/Link"));
}

/// All of these mean that the page has no annotations (ISO 32000-2, 7.3.10).
#[test]
fn annotations_that_are_null_are_no_obstacle() {
    let null: [fn(&mut lopdf::Document) -> Object; 3] = [
        |_| Object::Null,
        |_| Object::Reference((9999, 0)),
        |doc| doc.add_object(Object::Null).into(),
    ];
    for (index, value) in null.into_iter().enumerate() {
        let mut doc = common::document(&[Page::default()]);
        let value = value(&mut doc);
        common::page_mut(&mut doc, 1).set("Annots", value);
        let removed = open(doc).remove_form_fields();
        let removed = removed.unwrap_or_else(|error| panic!("{index}: {error}"));
        assert_eq!(texts(&reopen(removed)), ["Hello"], "{index}");
    }
}

/// A structure element can refer to the text in an appearance, which shows the
/// value of the field.
#[test]
fn appearance_in_a_structure_tree_is_deleted() {
    let mut doc = common::document(&[page("")]);
    common::add_filled_field(&mut doc, 1, [100.0, 500.0, 300.0, 530.0], "SecretValue");
    let is_form = |object: &Object| object.as_stream().is_ok_and(|s| s.dict.has(b"BBox"));
    let forms = doc.objects.iter().filter(|(_, object)| is_form(object));
    let forms: Vec<_> = forms.map(|(id, _)| *id).collect();
    let [appearance] = forms[..] else {
        panic!("not one appearance: {forms:?}");
    };
    let element = doc.add_object(dictionary! {
        "Type" => "StructElem",
        "S" => "Form",
        "K" => dictionary! { "Type" => "MCR", "Stm" => appearance, "MCID" => 0 },
    });
    let tree = doc.add_object(dictionary! { "Type" => "StructTreeRoot", "K" => element });
    doc.catalog_mut()
        .expect("the catalog")
        .set("StructTreeRoot", tree);

    let written = without_fields(doc);
    assert!(load(&written).has_object(element));
    assert!(!contains(&written, "SecretValue"));
}

/// A damaged file can use one dictionary for the states of one widget and for
/// all appearances of another. Each has other streams to delete then.
#[test]
fn appearances_that_are_also_states_are_deleted() {
    for states_first in [true, false] {
        let mut doc = common::document(&[page("")]);
        let identity = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let content = "BT /F1 12 Tf 10 10 Td (SecretState) Tj ET";
        let secret = common::add_form(&mut doc, identity, content);
        let inner = doc.add_object(dictionary! { "On" => secret });
        let shared = doc.add_object(dictionary! { "N" => inner });
        let as_states = dictionary! { "FT" => "Btn", "AP" => dictionary! { "N" => shared } };
        let as_appearances = dictionary! { "FT" => "Btn", "AP" => shared };
        let widgets = if states_first {
            [as_states, as_appearances]
        } else {
            [as_appearances, as_states]
        };
        for widget in widgets {
            common::add_field(&mut doc, 1, widget);
        }
        let catalog = doc.catalog_mut().expect("the catalog");
        catalog.set("Outside", secret);
        let written = without_fields(doc);
        assert!(
            !contains(&written, "SecretState"),
            "states first: {states_first}"
        );
    }
}

/// The page draws the appearance of the field, and its font is in the form.
#[test]
fn objects_shared_with_a_field_are_kept() {
    let mut doc = common::document(&[page("BT /F1 12 Tf 72 720 Td (Hello) Tj ET /Fm Do")]);
    let content = "BT /F1 12 Tf 72 600 Td (shared) Tj ET";
    let form = common::add_form(&mut doc, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], content);
    common::add_resource(&mut doc, 1, "XObject", "Fm", form);
    let font = doc.add_object(common::helvetica());
    common::add_resource(&mut doc, 1, "Font", "F1", font);
    let appearance = dictionary! { "N" => form };
    let field = dictionary! { "FT" => "Tx", "T" => string("a"), "AP" => appearance };
    let field = common::add_field(&mut doc, 1, field);
    let acro_form = doc.add_object(dictionary! {
        "Fields" => vec![Object::Reference(field)],
        "DR" => dictionary! { "Font" => dictionary! { "F1" => font } },
    });
    let catalog = doc.catalog_mut().expect("the catalog");
    catalog.set("AcroForm", acro_form);

    let before = open(doc.clone()).text().expect("the text");
    let bytes = without_fields(doc);
    let file = load(&bytes);
    assert!(file.has_object(form) && file.has_object(font));
    assert!(!file.has_object(field) && !file.has_object(acro_form));
    let after = reopen(bytes).text().expect("the text");
    assert_eq!(join(&after[0].glyphs), "Helloshared");
    assert!(after == before);
}

/// Fields that lead to each other, to a page, to the catalog and to another
/// annotation.
#[test]
fn damaged_field_tree_is_removed() {
    let mut doc = common::document(&[Page::default(), Page::default()]);
    let first = doc.get_pages()[&1];
    let catalog = doc.trailer.get(b"Root").and_then(Object::as_reference);
    let catalog = catalog.expect("the catalog");
    let link = dictionary! { "Subtype" => "Link", "Contents" => string("kept") };
    let link = doc.add_object(link);
    common::add_annotation(&mut doc, 1, link);

    let parent = doc.new_object_id();
    let field = dictionary! { "FT" => "Tx", "V" => string("SecretA"), "Parent" => parent };
    let field = common::add_field(&mut doc, 2, field);
    let targets = [parent, field, first, catalog, link, (9999, 0)];
    let kids: Vec<Object> = targets.map(Object::Reference).to_vec();
    let dict = dictionary! { "T" => string("SecretB"), "Kids" => kids, "Parent" => first };
    doc.set_object(parent, dict);
    common::set_form(&mut doc, &[field, parent]);

    let bytes = without_fields(doc);
    assert!(!contains(&bytes, "Secret"));
    assert!(contains(&bytes, "kept"));
    assert_eq!(texts(&reopen(bytes)), ["Hello", "Hello"]);
}

/// It is no field, so it stays, and the caller still hears about it.
#[test]
fn usage_rights_signature_stays() {
    let mut doc = common::document(&[Page::default()]);
    let value = doc.add_object(dictionary! { "Type" => "Sig", "Contents" => string("x") });
    let catalog = doc.catalog_mut().expect("the catalog");
    catalog.set("Perms", dictionary! { "UR3" => value });
    assert_eq!(reopen(without_fields(doc)).has_signatures(), Ok(true));
}

#[test]
fn file_that_lopdf_cannot_load() {
    let mut bytes = common::save_classic(common::document(&[Page::default()]));
    assert!(bytes.starts_with(b"%PDF-1.7\n"));
    bytes[..8].fill(b' ');
    let doc = Document::open(bytes).expect("the file must open");
    assert_eq!(texts(&doc), ["Hello"]);
    assert_cannot_rewrite(&doc);
}

const HELLO: &str = "BT /F1 12 Tf 72 720 Td (Hello) Tj ET";

fn stream(entries: &str, data: &str) -> String {
    let length = data.len();
    format!("<<{entries}/Length {length}>>stream\n{data}\nendstream")
}

/// Writes a file by hand, with what lopdf wouldn't write. It has one page, whose
/// content is object 4 and whose font is object 5. The table leads from each
/// number to the text beside it, which can be another object.
fn by_hand(content: &str, page_entries: &str, more: &[(u32, &str)]) -> Vec<u8> {
    let page = format!(
        "3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Contents 4 0 R\
         /Resources<</Font<</F1 5 0 R>>>>{page_entries}>>endobj"
    );
    let objects = [
        (1, "1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj"),
        (2, "2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj"),
        (3, page.as_str()),
        (4, content),
        (
            5,
            "5 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj",
        ),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut table = "0 1\n0000000000 65535 f \n".to_string();
    for (number, object) in objects.iter().chain(more) {
        let offset = bytes.len();
        table += &format!("{number} 1\n{offset:010} 00000 n \n");
        bytes.extend_from_slice(object.as_bytes());
        bytes.push(b'\n');
    }
    let start = bytes.len();
    let end = format!("xref\n{table}trailer\n<</Root 1 0 R/Size 20>>\nstartxref\n{start}\n%%EOF");
    bytes.extend_from_slice(end.as_bytes());
    bytes
}

/// The file shows "Hello", and both operations work.
#[track_caller]
fn assert_can_rewrite(bytes: Vec<u8>) {
    let doc = reopen(bytes);
    assert_eq!(texts(&doc), ["Hello"]);
    let stamped = doc.stamp_all_pages(STAMP).expect("a stamped file");
    assert_eq!(texts(&reopen(stamped)), [format!("Hello{STAMP}")]);
    let removed = doc.remove_form_fields().expect("a file without fields");
    assert_eq!(texts(&reopen(removed)), ["Hello"]);
}

/// hayro looks for the end of the stream, and lopdf keeps it without its data.
#[test]
fn stream_without_a_length_is_refused() {
    let content = format!("4 0 obj{}endobj", stream("", HELLO));
    assert_can_rewrite(by_hand(&content, "", &[]));

    for length in ["", "/Length 99 0 R"] {
        let content = format!("4 0 obj<<{length}>>stream\n{HELLO}\nendstream endobj");
        let bytes = by_hand(&content, "", &[]);
        let file = load(&bytes);
        let lost = file.get_object((4, 0)).and_then(Object::as_stream);
        assert!(lost.expect("the stream").content.is_empty(), "{length}");
        let doc = reopen(bytes);
        assert_eq!(texts(&doc), ["Hello"]);
        assert_cannot_rewrite(&doc);
    }
}

/// The entry of another object leads to an old version of the content, which
/// lopdf takes for the current one.
#[test]
fn old_version_of_an_object_is_refused() {
    let content = format!("4 0 obj{}endobj", stream("", HELLO));
    let old = content.replace("Hello", "Older");
    let bytes = by_hand(&content, "", &[(9, &old)]);
    let file = load(&bytes);
    let loaded = file.get_object((4, 0)).and_then(Object::as_stream);
    assert!(contains(&loaded.expect("the stream").content, "Older"));
    let doc = reopen(bytes);
    assert_eq!(texts(&doc), ["Hello"]);
    assert_cannot_rewrite(&doc);

    // Looking at every object makes hayro find the old version too. That must
    // not change what the document is for the next operation.
    assert_eq!(doc.has_signatures(), Ok(false));
    assert_eq!(
        doc.find_anchors(&[AnchorQuery::new("Hello")])
            .expect("the matches")[0]
            .len(),
        1
    );
    assert_eq!(texts(&doc), ["Hello"]);
    assert_cannot_rewrite(&doc);
}

/// The old content is after the current one, and only another object's wrong
/// entry leads to it. When hayro meets that entry, it repairs its list and takes
/// the old content too, so both files would look the same.
#[test]
fn old_version_that_a_repair_brings_back_is_refused() {
    let content = format!("4 0 obj{}endobj", stream("", HELLO));
    let old = content.replace("Hello", "Older");
    let doc = reopen(by_hand(&content, "/Annots[9 0 R]", &[(9, &old)]));
    assert_eq!(texts(&doc), ["Hello"]);
    assert_cannot_rewrite(&doc);

    // The wrong entry is for a second content stream.
    let bytes = by_hand(&content, "/Contents[4 0 R 9 0 R]", &[(9, &old)]);
    let doc = reopen(bytes);
    assert_cannot_rewrite(&doc);
}

/// lopdf can't read the note, because of the number between its entries, and
/// takes the old one from an object stream.
#[test]
fn old_version_in_an_object_stream_is_refused() {
    let content = format!("4 0 obj{}endobj", stream("", HELLO));
    let note = |text: &str, garbage: &str| {
        format!("<</Type/Annot/Subtype/Text/Contents({text}){garbage}/Rect[1 2 3 4]>>")
    };
    let old = stream(
        "/Type/ObjStm/N 1/First 4",
        &format!("6 0 {}", note("old", "")),
    );
    let old = format!("7 0 obj{old}endobj");
    let file = |garbage: &str| {
        let note = format!("6 0 obj{}endobj", note("new", garbage));
        by_hand(&content, "/Annots[6 0 R]", &[(6, &note), (7, &old)])
    };
    assert_can_rewrite(file(""));

    let bytes = file(" 2000 ");
    let loaded = load(&bytes);
    let text = loaded
        .get_dictionary((6, 0))
        .and_then(|note| note.get(b"Contents"));
    assert_eq!(text.and_then(Object::as_str).expect("the text"), b"old");
    assert_cannot_rewrite(&reopen(bytes));
}

/// lopdf has both generations, but the table it writes leads to only one.
#[test]
fn two_generations_of_an_object_are_refused() {
    let content = format!("4 0 obj{}endobj", stream("", HELLO));
    let first = "6 0 obj<</Type/Annot/Subtype/Text/Contents(first)>>endobj";
    let second = "6 1 obj<</Type/Annot/Subtype/Text/Contents(second)>>endobj";
    assert_can_rewrite(by_hand(&content, "/Annots[6 0 R]", &[(6, first)]));

    let bytes = by_hand(&content, "/Annots[6 0 R]", &[(6, first), (8, second)]);
    let file = load(&bytes);
    assert!(file.has_object((6, 0)) && file.has_object((6, 1)));
    let doc = reopen(bytes);
    assert_eq!(doc.stamp_all_pages("a"), Err(PdfError::CannotRewrite));

    // Nothing refers to the second one, so it is deleted together with the
    // fields, and the right one is written.
    let written = doc.remove_form_fields().expect("a file");
    let file = load(&written);
    let note = file.get_dictionary((6, 0)).expect("the note");
    let text = note.get(b"Contents").and_then(Object::as_str);
    assert_eq!(text.expect("the text"), b"first");
    assert!(!contains(&written, "second"));
}

/// lopdf takes these for parts of the file's structure and leaves them out.
#[test]
fn objects_that_lopdf_does_not_write_are_refused() {
    let content = format!("4 0 obj{}endobj", stream("", HELLO));
    let file = |entry: &str| {
        let note = format!("6 0 obj<<{entry}/Subtype/Text/Contents(note)>>endobj");
        by_hand(&content, "/Annots[6 0 R]", &[(6, &note)])
    };
    assert_can_rewrite(file("/Type/Annot"));
    for entry in [
        "/Type/XRef",
        "/Type/ObjStm",
        "/Type/Linearized",
        "/Linearized 1",
    ] {
        println!("{entry}");
        assert_cannot_rewrite(&reopen(file(entry)));
    }
}

/// The metadata of an encrypted file can be unencrypted. hayro decrypts it
/// nevertheless, and lopdf decrypts nothing that has its type.
#[test]
fn only_metadata_can_be_unencrypted() {
    let encrypted = |change: &dyn Fn(&mut lopdf::Document, ObjectId, ObjectId)| {
        let mut doc = common::document(&[Page::default()]);
        let dict = dictionary! { "Type" => "Metadata", "Subtype" => "XML" };
        let data = b"<x:xmpmeta>the metadata of the file</x:xmpmeta>".to_vec();
        let metadata = doc.add_object(Stream::new(dict, data));
        let catalog = doc.catalog_mut().expect("the catalog");
        catalog.set("Metadata", metadata);
        let content = common::page_mut(&mut doc, 1).get(b"Contents");
        let content = content.and_then(Object::as_reference).expect("the content");
        common::encrypt_aes_with(&mut doc, false);
        change(&mut doc, content, metadata);
        open(doc)
    };

    let intact = encrypted(&|_, _, _| {});
    let stamped = intact.stamp_all_pages(STAMP).expect("a stamped file");
    let removed = intact.remove_form_fields().expect("a file without fields");
    for bytes in [stamped, removed] {
        assert!(contains(&bytes, "the metadata of the file"));
        assert!(contains(&bytes, "(Hello)"));
    }

    // The content has the type, but it is encrypted.
    let typed = encrypted(&|doc, content, _| {
        let content = doc.get_object_mut(content).and_then(Object::as_stream_mut);
        let content = content.expect("the content");
        content.dict.set("Type", "Metadata");
        content.dict.set("Subtype", "XML");
    });
    assert_eq!(texts(&typed), ["Hello"]);
    assert_cannot_rewrite(&typed);

    // The metadata is a part of the content as well.
    assert_cannot_rewrite(&encrypted(&|doc, content, metadata| {
        let contents: Vec<Object> = vec![content.into(), metadata.into()];
        common::page_mut(doc, 1).set("Contents", contents);
    }));
}

/// lopdf takes a note with a `/ByteRange` for a signature, and keeps its
/// encrypted text.
#[test]
fn only_signatures_can_be_unencrypted() {
    let encrypted = |is_damaged: bool| {
        let mut doc = common::document(&[Page::default()]);
        let signature = doc.add_object(dictionary! {
            "Type" => "Sig",
            "ByteRange" => [0, 1, 2, 3].map(Object::from).to_vec(),
            "Contents" => string("the contents of the signature"),
        });
        let catalog = doc.catalog_mut().expect("the catalog");
        catalog.set("Perms", dictionary! { "UR3" => signature });
        let note = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Text",
            "Contents" => string("the text of the note"),
        });
        common::add_annotation(&mut doc, 1, note);
        common::encrypt_aes(&mut doc);
        if is_damaged {
            let note = doc.get_dictionary_mut(note).expect("the note");
            note.set("ByteRange", Vec::<Object>::new());
        }
        open(doc)
    };
    let stamped = encrypted(false).stamp_all_pages(STAMP);
    let stamped = stamped.expect("a stamped file");
    assert!(contains(&stamped, "the contents of the signature"));
    assert!(contains(&stamped, "the text of the note"));
    assert_cannot_rewrite(&encrypted(true));
}

/// Moves the resources and the fonts of the first page to objects of their own.
fn separate_resources(doc: &mut lopdf::Document) -> [ObjectId; 2] {
    let resources = common::page_mut(doc, 1).get(b"Resources");
    let fonts = resources
        .and_then(Object::as_dict)
        .and_then(|resources| resources.get(b"Font"));
    let fonts = fonts.expect("the fonts").clone();
    let fonts = doc.add_object(fonts);
    let resources = doc.add_object(dictionary! { "Font" => fonts });
    common::page_mut(doc, 1).set("Resources", resources);
    [resources, fonts]
}

#[test]
fn damaged_field_does_not_delete_resources() {
    for key in ["Kids", "Parent", "V"] {
        for index in [0, 1] {
            let mut doc = common::document(&[Page::default()]);
            let target = Object::Reference(separate_resources(&mut doc)[index]);
            let target = if key == "Kids" {
                Object::Array(vec![target])
            } else {
                target
            };
            let field = dictionary! { "FT" => "Tx", "T" => string("Secret"), key => target };
            let field = common::add_field(&mut doc, 1, field);
            common::set_form(&mut doc, &[field]);

            let before = open(doc.clone()).text().expect("the text");
            let bytes = without_fields(doc);
            assert!(!contains(&bytes, "Secret"), "{key}, {index}");
            let after = reopen(bytes).text().expect("the text");
            assert!(after == before, "{key}, {index}");
        }
    }
}

/// A font has the name of an entry that only fields have.
#[test]
fn drawn_object_that_looks_like_a_field_is_refused() {
    let mut doc = common::document(&[Page {
        content: HELLO.replace("F1", "V").into(),
        fonts: vec![("V".to_string(), common::helvetica())],
        ..Default::default()
    }]);
    let [_, fonts] = separate_resources(&mut doc);
    let kids = vec![Object::Reference(fonts)];
    let field = common::add_field(&mut doc, 1, dictionary! { "FT" => "Tx", "Kids" => kids });
    common::set_form(&mut doc, &[field]);
    let doc = open(doc);
    assert_eq!(texts(&doc), ["Hello"]);
    assert_eq!(doc.remove_form_fields(), Err(PdfError::CannotRewrite));
}

#[test]
fn signatures_without_a_type_are_deleted() {
    let contents = || string("SecretSignature");
    let values = [
        dictionary! { "Filter" => "Adobe.PPKLite", "Contents" => contents() },
        dictionary! { "ByteRange" => Vec::<Object>::new(), "Contents" => contents() },
    ];
    for value in values {
        let mut doc = common::document(&[Page::default()]);
        let value = doc.add_object(value);
        let field = dictionary! { "FT" => "Sig", "T" => string("s"), "V" => value };
        let field = common::add_field(&mut doc, 1, field);
        common::set_form(&mut doc, &[field]);
        // It would stay in the file if it weren't deleted.
        let catalog = doc.catalog_mut().expect("the catalog");
        catalog.set("Perms", dictionary! { "DocMDP" => value });
        assert!(!contains(&without_fields(doc), "Secret"));
    }
}

/// Other viewers can take the stamp for a part of the image.
#[test]
fn inline_image_without_an_end_is_refused() {
    let file = |end: &str| {
        let content = format!("q BI /W 1 /H 1 /BPC 8 /CS /G ID x {end}");
        open(common::document(&[page(&content)]))
    };
    assert!(file("EI Q").stamp_all_pages(STAMP).is_ok());
    let result = file("Q").stamp_all_pages(STAMP);
    assert_eq!(result, Err(PdfError::CannotRewrite));
}

/// The comment hides the first line of the next stream, but only in viewers that
/// join the streams without a line break.
#[test]
fn ambiguous_end_of_a_stream_is_refused() {
    let file = |end: &str| {
        let mut doc = common::document(&[page("")]);
        let parts = [format!("q 2 0 0 2 0 0 cm {end}"), format!("Q {HELLO}")];
        let parts: Vec<Object> = parts
            .into_iter()
            .map(|part| Stream::new(Dictionary::new(), part.into_bytes()))
            .map(|part| doc.add_object(part).into())
            .collect();
        common::page_mut(&mut doc, 1).set("Contents", parts);
        open(doc)
    };
    assert!(file("% a comment\n").stamp_all_pages(STAMP).is_ok());
    let result = file("% a comment").stamp_all_pages(STAMP);
    assert_eq!(result, Err(PdfError::CannotRewrite));
}

#[test]
fn large_stream_that_is_listed_often_is_refused() {
    let mut doc = common::document(&[page(&" ".repeat(1024 * 1024))]);
    let page = common::page_mut(&mut doc, 1);
    let content = page.get(b"Contents").expect("the content").clone();
    page.set("Contents", vec![content; 300]);
    let result = open(doc).stamp_all_pages(STAMP);
    assert_eq!(result, Err(PdfError::TooComplex));
}

/// A structure tree still refers to the field. None of the new objects may have
/// its number.
#[test]
fn stamp_does_not_take_the_place_of_a_deleted_field() {
    let mut doc = common::document(&[Page::default()]);
    let (root, element) = (doc.new_object_id(), doc.new_object_id());
    let field = dictionary! { "FT" => "Tx", "T" => string("a") };
    let field = common::add_field(&mut doc, 1, field);
    common::set_form(&mut doc, &[field]);
    let kid = dictionary! { "Type" => "OBJR", "Obj" => field };
    let entries = dictionary! { "Type" => "StructElem", "S" => "Form", "K" => kid };
    doc.set_object(element, entries);
    let entries = dictionary! { "Type" => "StructTreeRoot", "K" => element };
    doc.set_object(root, entries);
    let catalog = doc.catalog_mut().expect("the catalog");
    catalog.set("StructTreeRoot", root);

    let removed = without_fields(doc);
    assert!(load(&removed).objects.keys().all(|id| id.0 < field.0));
    let stamped = reopen(removed).stamp_all_pages(STAMP);
    let stamped = stamped.expect("a stamped file");
    assert!(!load(&stamped).has_object(field));
    assert_stamped_and_balanced(&stamped);
}

/// Two pages and many kinds of objects.
fn varied_document() -> lopdf::Document {
    let mut doc = common::document(&[Page::default(), Page::default()]);
    let pages = doc.get_pages();
    let values = doc.add_object(vec![
        Object::Real(0.1),
        Object::Real(-1234.567),
        Object::Real(0.000_001),
        Object::Real(16_777_216.0),
        Object::Integer(9_007_199_254_740_993),
        Object::Integer(-5),
        Object::Null,
        Object::Boolean(true),
        Object::Array(vec![
            Object::Array(vec![Object::Integer(1)]),
            Object::Array(Vec::new()),
        ]),
        Object::Name(b"A B#/(\xE9)".to_vec()),
        Object::Name(Vec::new()),
        Object::string_literal(b"a\r\n(b)\\ \xFE\xFF)".to_vec()),
        Object::String(vec![0, 13, 255], StringFormat::Hexadecimal),
        // It leads nowhere.
        Object::Reference((9999, 0)),
    ]);
    let appearance = common::add_form(&mut doc, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], "0 0 9 9 re f");
    let square = doc.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Square",
        "Rect" => [10.5, 10.25, 20.1, 20.3].map(Object::Real).to_vec(),
        "P" => pages[&1],
        "AP" => dictionary! { "N" => appearance },
        "Contents" => Object::Null,
        "A key (with/others)" => values,
        "Again" => values,
    });
    common::add_annotation(&mut doc, 1, square);
    common::add_annotation(
        &mut doc,
        2,
        dictionary! {
            "Subtype" => "Link",
            "Dest" => vec![pages[&1].into(), Object::from("Fit")],
        },
    );
    let field = dictionary! { "FT" => "Tx", "T" => string("a"), "V" => string("Secret") };
    let field = common::add_field(&mut doc, 1, field);
    common::set_form(&mut doc, &[field]);

    let (outlines, item) = (doc.new_object_id(), doc.new_object_id());
    let entries = dictionary! {
        "Title" => string("Chapter"),
        "Parent" => outlines,
        "Dest" => vec![pages[&2].into(), Object::from("Fit")],
    };
    doc.set_object(item, entries);
    let entries = dictionary! { "First" => item, "Last" => item, "Count" => 1 };
    doc.set_object(outlines, entries);
    let catalog = doc.catalog_mut().expect("the catalog");
    catalog.set("Outlines", outlines);
    let info = doc.add_object(dictionary! {
        "Title" => string("The title"),
        "CreationDate" => string("D:20260102030405Z"),
        "Custom" => string("Something else"),
    });
    doc.trailer.set("Info", info);
    doc
}

#[test]
fn healthy_files_are_rewritten() {
    let doc = varied_document();
    let classic = common::save_classic(doc.clone());
    let mut encrypted = doc.clone();
    common::encrypt_aes(&mut encrypted);
    let encrypted = common::save_classic(encrypted);
    for bytes in [classic, common::save_modern(doc), encrypted] {
        let doc = reopen(bytes);
        let stamped = doc.stamp_all_pages(STAMP).expect("a stamped file");
        assert!(contains(&stamped, "Something else"));
        assert!(contains(&stamped, "Chapter"));
        assert_eq!(texts(&reopen(stamped)), vec![format!("Hello{STAMP}"); 2]);

        let removed = doc.remove_form_fields().expect("a file without fields");
        assert!(contains(&removed, "Something else"));
        assert!(!contains(&removed, "Secret"));
        assert_eq!(texts(&reopen(removed)), ["Hello", "Hello"]);
    }
}

/// Spellings that lopdf doesn't write itself.
#[test]
fn healthy_file_with_unusual_spellings_is_rewritten() {
    let length = format!("7 0 obj {} endobj", HELLO.len());
    let content =
        format!("4 0 obj % a comment\n<</Length 7 0 R>> stream\r\n{HELLO}\r\nendstream\nendobj");
    let note = "6 0 obj\n<< /Type /Annot /Subtype /Text /Contents <48 65 6C6C6F2> \
                /Name /A#20B /Rect [0.123456789012 2. .5 -3] /X null % a comment\n\
                /Y [[1 0 R] null (a\\\nb\\101\\))] >>\nendobj";
    let more = [(6, note), (7, length.as_str())];
    assert_can_rewrite(by_hand(&content, "/Annots[6 0 R]", &more));
}

#[test]
fn page_trees_read_differently_are_refused() {
    let mut twice = common::document(&[Page::default(), Page::default()]);
    list_first_page_twice(&mut twice);
    assert_cannot_rewrite(&open(twice));

    let mut other_type = common::document(&[Page::default(), Page::default()]);
    common::page_mut(&mut other_type, 2).set("Type", "Foo");
    let doc = open(other_type);
    assert_eq!(doc.pages().len(), 2);
    assert_cannot_rewrite(&doc);
}
