//! Opening files: good, damaged, encrypted and empty ones.

mod common;

use common::Page;
use lopdf::{Object, dictionary};
use signxline_pdf::{Document, PdfError};

fn open_error(bytes: impl Into<Vec<u8>>) -> PdfError {
    Document::open(bytes.into()).expect_err("the file must not open")
}

/// Opens the file and checks its page count.
#[track_caller]
fn assert_opens(bytes: Vec<u8>, pages: usize) {
    let doc = Document::open(bytes).expect("the file must open");
    assert_eq!(doc.pages().len(), pages);
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

/// Replaces a name that is in the file once.
#[track_caller]
fn replace_name(bytes: &mut Vec<u8>, name: &[u8], new: &[u8]) {
    let at = find(bytes, name).expect("the name");
    bytes.splice(at..at + name.len(), new.iter().copied());
    assert!(find(bytes, name).is_none(), "the name is still there");
}

#[test]
fn opens_a_minimal_pdf() {
    let bytes = common::save_classic(common::document(&[Page::default()]));
    assert!(find(&bytes, b"\nxref\n").is_some(), "no classic table");
    assert_opens(bytes, 1);
}

#[test]
fn opens_object_stream_pdf() {
    let pages = [Page::default(), Page::default()];
    let bytes = common::save_modern(common::document(&pages));
    assert!(find(&bytes, b"/ObjStm").is_some(), "no object stream");
    assert!(find(&bytes, b"\nxref\n").is_none(), "a classic table");
    assert_opens(bytes, 2);
}

#[test]
fn empty_and_garbage_are_malformed() {
    for bytes in [&b""[..], b"hello", b"%PDF-1.7"] {
        assert_eq!(open_error(bytes), PdfError::Malformed, "{bytes:?}");
    }
}

#[test]
fn opens_with_a_broken_startxref() {
    let mut bytes = common::save_classic(common::document(&[Page::default()]));
    let number = find(&bytes, b"startxref\n").expect("startxref") + b"startxref\n".len();
    bytes.truncate(number);
    bytes.extend_from_slice(b"9999999\n%%EOF");
    assert_opens(bytes, 1);
}

#[test]
fn no_pages_is_an_error() {
    let bytes = common::save_classic(common::document(&[]));
    assert_eq!(open_error(bytes), PdfError::NoPages);
}

/// Puts each of these pages below a node of its own.
fn nested_tree(pages: usize) -> (lopdf::Document, Vec<lopdf::ObjectId>) {
    let mut doc = common::document(&vec![Page::default(); pages]);
    let root = common::page_tree(&doc);
    let nodes: Vec<_> = doc
        .page_iter()
        .collect::<Vec<_>>()
        .into_iter()
        .map(|page| {
            let kids = vec![Object::from(page)];
            let node = doc.add_object(dictionary! {
                "Type" => "Pages", "Parent" => root, "Count" => 1, "Kids" => kids,
            });
            let page = doc.get_dictionary_mut(page).expect("the page");
            page.set("Parent", node);
            node
        })
        .collect();
    let kids: Vec<Object> = nodes.iter().map(|node| Object::from(*node)).collect();
    let root = doc.get_dictionary_mut(root).expect("the root");
    root.set("Kids", kids);
    (doc, nodes)
}

/// Saves the file with the offset of a number for this object.
fn save_with_wrong_offset(mut doc: lopdf::Document, id: lopdf::ObjectId) -> Vec<u8> {
    let number = doc.add_object(7);
    let mut bytes = common::save_classic(doc);
    common::copy_offset(&mut bytes, number, id);
    bytes
}

/// hayro passes over an object that isn't a dictionary, and the page would be
/// missing without an error.
#[test]
fn page_with_the_offset_of_a_number_is_malformed() {
    let (doc, nodes) = nested_tree(2);
    assert_opens(common::save_classic(doc.clone()), 2);
    let pages: Vec<_> = doc.page_iter().collect();
    for id in [pages[0], pages[1], nodes[0], nodes[1]] {
        let bytes = save_with_wrong_offset(doc.clone(), id);
        assert_eq!(open_error(bytes), PdfError::Malformed, "{id:?}");
    }
}

#[test]
fn entry_of_a_page_node_with_the_offset_of_a_number_is_malformed() {
    for key in ["Kids", "Type"] {
        let (mut doc, nodes) = nested_tree(2);
        let node = doc.get_dictionary_mut(nodes[0]).expect("the node");
        let value = node.remove(key.as_bytes()).expect("the entry");
        let value = doc.add_object(value);
        let node = doc.get_dictionary_mut(nodes[0]).expect("the node");
        node.set(key, value);
        assert_opens(common::save_classic(doc.clone()), 2);
        let bytes = save_with_wrong_offset(doc, value);
        assert_eq!(open_error(bytes), PdfError::Malformed, "{key}");
    }
}

/// Without the root of the tree, hayro searches the file for pages. It finds them
/// in the order of the file, which isn't always theirs.
#[test]
fn pages_in_the_wrong_order_are_malformed() {
    let mut doc = common::document(&[Page::default(), Page::default()]);
    let tree = common::page_tree(&doc);
    assert_opens(save_with_wrong_offset(doc.clone(), tree), 2);

    let root = doc.get_dictionary_mut(tree).expect("the root");
    let kids = root.get_mut(b"Kids").and_then(Object::as_array_mut);
    kids.expect("the pages").reverse();
    assert_opens(common::save_classic(doc.clone()), 2);
    let bytes = save_with_wrong_offset(doc, tree);
    assert_eq!(open_error(bytes), PdfError::Malformed);
}

/// hayro takes every dictionary with `/Contents` as a page when it searches the file.
#[test]
fn other_objects_among_the_pages_are_malformed() {
    let mut doc = common::document(&[Page::default()]);
    let note = dictionary! { "Subtype" => "Text", "Contents" => Object::string_literal("a") };
    doc.add_object(note);
    let tree = common::page_tree(&doc);
    assert_opens(common::save_classic(doc.clone()), 1);
    let bytes = save_with_wrong_offset(doc, tree);
    assert_eq!(open_error(bytes), PdfError::Malformed);
}

/// hayro takes this for a cycle and doesn't notice the wrong offset.
#[test]
fn kids_with_the_offset_of_their_node_are_malformed() {
    let (mut doc, nodes) = nested_tree(2);
    let node = doc.get_dictionary_mut(nodes[0]).expect("the node");
    let kids = node.remove(b"Kids").expect("the kids");
    let kids = doc.add_object(kids);
    let node = doc.get_dictionary_mut(nodes[0]).expect("the node");
    node.set("Kids", kids);
    let mut bytes = common::save_classic(doc);
    assert_opens(bytes.clone(), 2);
    common::copy_offset(&mut bytes, nodes[0], kids);
    assert_eq!(open_error(bytes), PdfError::Malformed);
}

/// hayro finds the first page only after the wrong offset in the second one.
#[test]
fn page_found_by_a_late_repair_is_malformed() {
    let mut doc = common::document(&[Page::default(), Page::default()]);
    let kind = doc.add_object(Object::from("Page"));
    common::page_mut(&mut doc, 2).set("Type", kind);
    let first = doc.page_iter().next().expect("a page");
    let mut bytes = save_with_wrong_offset(doc, kind);
    let entry = common::table_entry(&bytes, first);
    bytes[entry + 17] = b'f';
    assert_eq!(open_error(bytes), PdfError::Malformed);
}

/// The second page is in an object stream. With the offset of another object for
/// that stream, hayro finds nothing in it.
#[test]
fn page_in_an_object_stream_with_a_wrong_offset_is_malformed() {
    let file = |wrong: bool| {
        let mut bytes = b"%PDF-1.7\n".to_vec();
        let page = "<</Type/Page/Parent 2 0 R/MediaBox[0 0 9 9]>>";
        let stream = format!("5 0 {page}");
        let objects = [
            "<</Type/Catalog/Pages 2 0 R>>".to_string(),
            "<</Type/Pages/Count 2/Kids[3 0 R 5 0 R]>>".to_string(),
            page.to_string(),
            format!(
                "<</Type/ObjStm/N 1/First 4/Length {}>>stream\n{stream}\nendstream",
                stream.len()
            ),
        ];
        let mut offsets = Vec::new();
        for (number, object) in (1..).zip(objects) {
            offsets.push(bytes.len());
            bytes.extend(format!("{number} 0 obj\n{object}\nendobj\n").bytes());
        }
        if wrong {
            offsets[3] = offsets[2];
        }
        let table = bytes.len();
        offsets.push(table);
        // Objects 0 to 6. The fifth is the first one in the stream, the sixth is
        // this table.
        let mut entries = vec![0, 0, 0, 0];
        for (number, offset) in (1..).zip(offsets) {
            if number == 5 {
                entries.extend([2, 0, 4, 0]);
            }
            let offset = u16::try_from(offset).expect("a small file").to_be_bytes();
            entries.extend([1, offset[0], offset[1], 0]);
        }
        let dict = "/Type/XRef/Size 7/W[1 2 1]/Root 1 0 R/Length 28";
        bytes.extend(format!("6 0 obj\n<<{dict}>>stream\n").bytes());
        bytes.extend(entries);
        bytes.extend(format!("\nendstream\nendobj\nstartxref\n{table}\n%%EOF").bytes());
        bytes
    };
    assert_opens(file(false), 2);
    assert_eq!(open_error(file(true)), PdfError::Malformed);
}

/// hayro stops at such an item, and the pages after it would be missing without an
/// error.
#[test]
fn damaged_list_in_the_page_tree_is_malformed() {
    let (doc, nodes) = nested_tree(2);
    for id in [common::page_tree(&doc), nodes[0], nodes[1]] {
        let mut doc = doc.clone();
        let node = doc.get_dictionary_mut(id).expect("the node");
        let kids = node.get_mut(b"Kids").and_then(Object::as_array_mut);
        let kids = kids.expect("the kids");
        kids.insert(kids.len() - 1, "DamagedItem".into());
        let mut bytes = common::save_classic(doc);
        let at = find(&bytes, b"/DamagedItem").expect("the mark");
        bytes[at..at + 12].copy_from_slice(b"<<>>stream  ");
        assert_eq!(open_error(bytes), PdfError::Malformed, "{id:?}");
    }
}

/// It could be a page whose reference is damaged.
#[test]
fn other_objects_in_the_page_tree_are_malformed() {
    let open = |by_reference: bool, value: Object| {
        let mut doc = common::document(&[Page::default(), Page::default()]);
        let item = if by_reference {
            doc.add_object(value).into()
        } else {
            value
        };
        let tree = common::page_tree(&doc);
        let root = doc.get_dictionary_mut(tree).expect("the root");
        let kids = root.get_mut(b"Kids").and_then(Object::as_array_mut);
        kids.expect("the pages").insert(1, item);
        Document::open(common::save_classic(doc)).map(|doc| doc.pages().len())
    };
    for by_reference in [false, true] {
        assert_eq!(open(by_reference, Object::Null), Ok(2));
        assert_eq!(open(by_reference, 7.into()), Err(PdfError::Malformed));
        let list = Object::Array(Vec::new());
        assert_eq!(open(by_reference, list), Err(PdfError::Malformed));
    }
    assert_eq!(open(false, Object::Reference((999, 0))), Ok(2));
}

#[test]
fn password_required() {
    let mut doc = common::document(&[Page::default()]);
    common::encrypt(&mut doc, "owner", "x");
    let bytes = common::save_classic(doc);
    assert_eq!(open_error(bytes), PdfError::PasswordRequired);
}

#[test]
fn opens_with_empty_user_password() {
    let mut doc = common::document(&[Page::default()]);
    common::encrypt(&mut doc, "owner", "");
    let bytes = common::save_classic(doc);
    assert!(find(&bytes, b"/Encrypt").is_some(), "not encrypted");
    assert_opens(bytes, 1);
}

#[test]
fn unsupported_encryption() {
    let mut doc = common::document(&[Page::default()]);
    let encrypt = doc.add_object(dictionary! {
        "Filter" => "Standard",
        "V" => 9,
        "R" => 9,
        "Length" => 256,
        "O" => Object::string_literal(vec![b'o'; 48]),
        "U" => Object::string_literal(vec![b'u'; 48]),
        "P" => -4,
    });
    doc.trailer.set("Encrypt", encrypt);
    let bytes = common::save_classic(doc);
    assert_eq!(open_error(bytes), PdfError::UnsupportedEncryption);
}

/// Without its trailer, hayro would read the encrypted content as plain.
#[test]
fn encrypted_file_without_a_trailer_is_refused() {
    for user_password in ["x", ""] {
        let mut doc = common::document(&[Page::default()]);
        common::encrypt(&mut doc, "owner", user_password);
        let mut bytes = common::save_classic(doc);
        bytes.truncate(find(&bytes, b"\nxref\n").expect("table"));
        assert!(find(&bytes, b"/Encrypt").is_none(), "the trailer is there");
        assert_eq!(open_error(bytes), PdfError::UnsupportedEncryption);
    }
}

/// hayro decodes `#61` to `a`, so this is the same encryption dictionary.
#[test]
fn escaped_encryption_dict_without_a_trailer_is_refused() {
    for user_password in ["x", ""] {
        let mut doc = common::document(&[Page::default()]);
        common::encrypt(&mut doc, "owner", user_password);
        let mut bytes = common::save_classic(doc);
        bytes.truncate(find(&bytes, b"\nxref\n").expect("table"));
        assert!(find(&bytes, b"/Encrypt").is_none(), "the trailer is there");
        replace_name(&mut bytes, b"/Standard", b"/Stand#61rd");
        assert_eq!(open_error(bytes), PdfError::UnsupportedEncryption);
    }
}

/// Adds an update with a new object and a trailer without `/Encrypt`.
fn add_plain_update(bytes: &mut Vec<u8>) {
    let previous = last_table(bytes);
    let root = find(bytes, b"/Root ").expect("the root") + b"/Root ".len();
    let end = bytes[root..].iter().position(|byte| *byte == b'R');
    let root = String::from_utf8_lossy(&bytes[root..=root + end.expect("a reference")]);
    let mut update = String::from("\n900 0 obj\nnull\nendobj\n");
    let object = bytes.len() + 1;
    let table = bytes.len() + update.len();
    update += &format!(
        "xref\n900 1\n{object:010} 00000 n \ntrailer\n\
         <</Size 901/Root {root}/Prev {previous}>>\nstartxref\n{table}\n%%EOF\n"
    );
    bytes.extend_from_slice(update.as_bytes());
}

/// The number after the last `startxref`.
fn last_table(bytes: &[u8]) -> usize {
    let number = find(bytes, b"startxref").expect("startxref") + b"startxref".len();
    let number = String::from_utf8_lossy(&bytes[number..]);
    let number = number.split_whitespace().next().expect("a number");
    number.parse().expect("a number")
}

/// A contract can write about encryption.
#[test]
fn plain_file_with_the_name_encrypt_opens() {
    for text in ["/Encrypt", "The /Encrypt entry", "/Encr#79pt, for example"] {
        let page = Page {
            content: format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET").into(),
            ..Page::default()
        };
        let mut doc = common::document(&[page]);
        doc.add_object(Object::string_literal(text));
        let classic = common::save_classic(doc.clone());
        let mut updated = classic.clone();
        add_plain_update(&mut updated);
        for bytes in [classic, updated, common::save_modern(doc)] {
            assert!(find(&bytes, text.as_bytes()).is_some(), "no name");
            assert_opens(bytes, 1);
        }
    }
}

/// From outside, this can't be told from an entry of a trailer.
#[test]
fn name_encrypt_before_a_value_is_refused() {
    for text in ["/Encrypt 5 0 R", "/Encrypt<<", "/Encrypt\n%"] {
        let mut doc = common::document(&[Page::default()]);
        doc.add_object(Object::string_literal(text));
        let bytes = common::save_classic(doc);
        assert_eq!(open_error(bytes), PdfError::UnsupportedEncryption);
    }
}

#[test]
fn plain_trailer_beside_an_encryption_dict_is_refused() {
    let mut doc = common::document(&[Page::default()]);
    common::encrypt(&mut doc, "owner", "");
    doc.trailer.remove(b"Encrypt");
    doc.add_object(Object::string_literal("(/Encrypt)"));
    let bytes = common::save_classic(doc);
    assert_eq!(open_error(bytes), PdfError::UnsupportedEncryption);
}

/// hayro uses the newest trailer only, and would read the encrypted content as
/// plain. Without the name in the older one, two of these files open: their
/// encryption dictionary isn't found among the objects.
#[test]
fn encrypted_file_with_a_plain_update_is_refused() {
    let mut referred = common::document(&[Page::default()]);
    common::encrypt(&mut referred, "owner", "");
    let mut direct = referred.clone();
    let id = direct
        .trailer
        .get(b"Encrypt")
        .and_then(Object::as_reference);
    let dict = direct.delete_object(id.expect("a reference"));
    direct.trailer.set("Encrypt", dict.expect("the dictionary"));
    let mut other = common::document(&[Page::default()]);
    let dict = other.add_object(dictionary! { "Filter" => "Vendor" });
    other.trailer.set("Encrypt", dict);

    let files = [
        (referred, true, false),
        (direct, true, true),
        (other, false, true),
    ];
    for (doc, is_known, opens_without) in files {
        let mut bytes = common::save_classic(doc);
        let older = last_table(&bytes);
        add_plain_update(&mut bytes);
        assert_eq!(open_error(bytes.clone()), PdfError::UnsupportedEncryption);

        // As long as the name, so that all offsets stay.
        let mut without = bytes.clone();
        let name = find(&without, b"/Encrypt").expect("the entry");
        without[name..name + 8].copy_from_slice(b"/Removed");
        assert_eq!(Document::open(without).is_ok(), opens_without);

        // A second `startxref` that leads to the older trailer.
        bytes.extend_from_slice(format!("startxref\n{older}\n%%EOF\n").as_bytes());
        if is_known {
            let doc = Document::open(bytes).expect("hayro decrypts it");
            let text = doc.text().expect("the text");
            let text: String = text[0].glyphs.iter().map(|glyph| &*glyph.text).collect();
            assert_eq!(text, "Hello");
        } else {
            assert_eq!(open_error(bytes), PdfError::UnsupportedEncryption);
        }
    }
}

/// Other readers can take these bytes for white space, or pass over them. hayro
/// doesn't find the entry, and the dictionary isn't among the objects.
#[test]
fn encrypt_entry_for_other_readers_is_refused() {
    let mut doc = common::document(&[Page::default()]);
    common::encrypt(&mut doc, "owner", "");
    let id = doc.trailer.get(b"Encrypt").and_then(Object::as_reference);
    let dict = doc.delete_object(id.expect("a reference"));
    doc.trailer.set("Encrypt", dict.expect("the dictionary"));
    let whole = common::save_classic(doc);
    assert_opens(whole.clone(), 1);
    for byte in *b"\x80\xFF)" {
        let mut bytes = whole.clone();
        let end = find(&bytes, b"/Encrypt").expect("the entry") + b"/Encrypt".len();
        bytes.insert(end, byte);
        assert_eq!(open_error(bytes), PdfError::UnsupportedEncryption, "{byte}");
    }
}

/// The last `startxref` leads to the plain trailer before an encrypted one.
#[test]
fn encrypted_trailer_that_is_not_used_is_refused() {
    let mut bytes = common::save_classic(common::document(&[Page::default()]));
    let older = last_table(&bytes);
    add_plain_update(&mut bytes);
    let trailer = find(&bytes, b"/Prev").expect("the trailer");
    bytes.splice(trailer..trailer, b"/Encrypt 900 0 R".iter().copied());
    bytes.extend_from_slice(format!("startxref\n{older}\n%%EOF\n").as_bytes());
    assert_eq!(open_error(bytes), PdfError::UnsupportedEncryption);
}

#[test]
fn encrypt_entry_that_leads_nowhere_is_refused() {
    let mut doc = common::document(&[Page::default()]);
    doc.trailer.set("Encrypt", Object::Reference((999, 0)));
    let bytes = common::save_classic(doc);
    assert_eq!(open_error(bytes), PdfError::UnsupportedEncryption);
}

/// The trailer is after the table, so the offsets stay right.
#[test]
fn escaped_encrypt_entry_that_leads_nowhere_is_refused() {
    let mut doc = common::document(&[Page::default()]);
    doc.trailer.set("Encrypt", Object::Reference((999, 0)));
    let mut bytes = common::save_classic(doc);
    replace_name(&mut bytes, b"/Encrypt", b"/Encr#79pt");
    assert_eq!(open_error(bytes), PdfError::UnsupportedEncryption);
}

/// Newer public-key encryption keeps its `/Recipients` inside `/CF`.
#[test]
fn public_key_encryption_without_a_trailer_is_refused() {
    let recipients = vec![Object::string_literal("recipient")];
    let nested = dictionary! {
        "Filter" => "Adobe.PubSec", "SubFilter" => "adbe.pkcs7.s5", "V" => 4,
        "StmF" => "DefaultCryptFilter", "StrF" => "DefaultCryptFilter",
        "CF" => dictionary! { "DefaultCryptFilter" => dictionary! {
            "CFM" => "AESV2", "Recipients" => recipients.clone(),
        } },
    };
    let direct = dictionary! {
        "Filter" => "Adobe.PubSec", "SubFilter" => "adbe.pkcs7.s4", "V" => 2,
        "Recipients" => recipients,
    };
    for encrypt in [nested, direct] {
        let mut doc = common::document(&[Page::default()]);
        doc.add_object(encrypt);
        let mut bytes = common::save_classic(doc);
        bytes.truncate(find(&bytes, b"\nxref\n").expect("table"));
        assert_eq!(open_error(bytes), PdfError::UnsupportedEncryption);
    }
}

#[test]
fn aes_encryption_opens_only_with_a_known_filter() {
    let mut doc = common::document(&[Page::default()]);
    common::encrypt_aes(&mut doc);
    assert_opens(common::save_classic(doc.clone()), 1);

    let id = doc.trailer.get(b"Encrypt").and_then(Object::as_reference);
    let id = id.expect("a reference");
    let filter = |doc: &mut lopdf::Document, method: &str| {
        let dict = doc.get_dictionary_mut(id).expect("the dictionary");
        let filters = dict.get_mut(b"CF").and_then(Object::as_dict_mut);
        let filter = filters.expect("CF").get_mut(b"StdCF");
        let filter = filter.and_then(Object::as_dict_mut).expect("StdCF");
        filter.set("CFM", method);
    };
    for method in ["Unknown", "None"] {
        filter(&mut doc, method);
        let bytes = common::save_classic(doc.clone());
        assert_eq!(open_error(bytes), PdfError::UnsupportedEncryption);
    }

    filter(&mut doc, "AESV2");
    let dict = doc.get_dictionary_mut(id).expect("the dictionary");
    dict.set("StmF", "Missing");
    let bytes = common::save_classic(doc);
    assert_eq!(open_error(bytes), PdfError::UnsupportedEncryption);
}

/// hayro uses the dictionary of a stream as the encryption dictionary.
#[test]
fn encryption_dict_of_a_stream_is_checked() {
    let mut doc = common::document(&[Page::default()]);
    common::encrypt_aes(&mut doc);
    let id = doc.trailer.get(b"Encrypt").and_then(Object::as_reference);
    let id = id.expect("a reference");
    let mut dict = doc.get_dictionary(id).expect("the dictionary").clone();
    let mut save = |dict: lopdf::Dictionary| {
        // `/Length` is the size of the stream and of the key, which has 128 bits.
        doc.set_object(id, lopdf::Stream::new(dict, vec![b'x'; 128]));
        common::save_classic(doc.clone())
    };
    let known = save(dict.clone());
    assert_opens(known.clone(), 1);

    let table = find(&known, b"\nxref\n").expect("table");
    assert_eq!(open_error(&known[..table]), PdfError::UnsupportedEncryption);

    dict.set("StmF", "Missing");
    assert_eq!(open_error(save(dict)), PdfError::UnsupportedEncryption);
}

/// The method `Abc` makes the dictionary as much shorter as the escape makes it
/// longer, and the trailer is after the table, so the offsets stay right.
#[test]
fn escaped_names_do_not_hide_an_unknown_filter() {
    let mut doc = common::document(&[Page::default()]);
    common::encrypt_aes(&mut doc);
    let mut bytes = common::save_classic(doc);
    replace_name(&mut bytes, b"/AESV2", b"/Abc");
    replace_name(&mut bytes, b"/Standard", b"/Stand#61rd");
    // Not `/EncryptMetadata`.
    replace_name(&mut bytes, b"/Encrypt ", b"/Encr#79pt ");
    assert_eq!(open_error(bytes), PdfError::UnsupportedEncryption);
}

/// Word processors use `/Standard` as a paragraph style.
#[test]
fn plain_file_with_the_name_standard_opens() {
    let mut doc = common::document(&[Page::default()]);
    doc.add_object(dictionary! { "Type" => "StructElem", "S" => "Standard" });
    let mut bytes = common::save_classic(doc);
    assert_opens(bytes.clone(), 1);
    bytes.truncate(find(&bytes, b"\nxref\n").expect("table"));
    assert_opens(bytes, 1);
}

#[test]
fn errors_hold_no_document_text() {
    let files = [
        &b"SECRET"[..],
        b"%PDF-1.7\nSECRET\n1 0 obj\n<< /SECRET (SECRET) >>\nendobj\nstartxref\nSECRET\n%%EOF",
    ];
    for bytes in files {
        let error = open_error(bytes);
        let (display, debug) = (format!("{error}"), format!("{error:?}"));
        assert!(!display.contains("SECRET"), "{display}");
        assert!(!debug.contains("SECRET"), "{debug}");
    }
}

#[test]
fn debug_shows_only_the_page_count() {
    let bytes = common::save_classic(common::document(&[Page::default()]));
    let doc = Document::open(bytes).expect("the file must open");
    assert_eq!(format!("{doc:?}"), "Document { pages: 1, .. }");
}

#[test]
fn no_signxline_dependency() {
    let manifest = include_str!("../Cargo.toml");
    let name = "name = \"signxline-pdf\"\n";
    assert_eq!(manifest.matches(name).count(), 1);
    let rest = manifest.replacen(name, "", 1);
    assert!(!rest.contains("signxline-"), "{rest}");
}
