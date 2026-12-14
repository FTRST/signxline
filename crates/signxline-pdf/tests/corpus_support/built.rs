//! The files of the corpus that are made in code: whole ones and damaged ones.

use lopdf::{Dictionary, Object, Stream, dictionary};

use crate::common::{self, Page};

const ANCHOR: &str = "BT /F1 12 Tf 100 700 Td (/sn1/) Tj ET";
const IDENTITY: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// The names and contents of the `built` set. Some encrypted files have random
/// bytes in them, the others are always the same.
pub fn built_files() -> Vec<(String, Vec<u8>)> {
    let files = [
        // Pages.
        ("text", classic(ANCHOR)),
        ("several-pages", several_pages()),
        ("offset-rotate-0", offset_page(0)),
        ("offset-rotate-90", offset_page(90)),
        ("offset-rotate-180", offset_page(180)),
        ("offset-rotate-270", offset_page(270)),
        ("inherited-boxes", inherited_boxes()),
        ("box-without-area", sized_page(0.0, 792.0)),
        ("huge-page", sized_page(1_000_000.0, 1_000_000.0)),
        ("tall-page", sized_page(200.0, 200_000.0)),
        ("no-pages", common::save_classic(common::document(&[]))),
        ("page-listed-twice", page_listed_twice()),
        // Text and graphics.
        ("type0-font", type0_font(false)),
        ("type0-to-unicode", type0_font(true)),
        ("type3-font", type3_font()),
        ("ligatures", ligatures()),
        ("split-anchor", split_anchor()),
        ("hidden-text", hidden_text()),
        ("form-xobjects", form_xobjects()),
        ("image", image()),
        ("layers", layers()),
        (
            "unbalanced-content",
            classic(&format!("Q Q {ANCHOR} q 2 0 0 2 0 0 cm BT")),
        ),
        ("split-content", split_content()),
        // Form fields.
        ("filled-field", filled_field()),
        ("form-all-kinds", form_all_kinds()),
        ("signed-field", signature(true)),
        ("signature-without-widget", signature(false)),
        ("parent-cycle", parent_cycle()),
        // Encryption.
        ("rc4-empty-password", rc4("")),
        ("aes-empty-password", aes()),
        ("password-needed", rc4("x")),
        ("unknown-encryption", unknown_encryption()),
        ("encrypted-without-trailer", cut_table(rc4(""))),
        // Structure.
        ("object-streams", object_streams()),
        ("broken-startxref", broken_startxref()),
        ("without-table", cut_table(classic(ANCHOR))),
        ("without-header", without_header()),
        ("header-only", b"%PDF-1.7\n".to_vec()),
        ("empty", Vec::new()),
    ];
    let files = files.into_iter();
    files
        .map(|(name, bytes)| (name.to_string(), bytes))
        .collect()
}

fn page(content: &str) -> Page {
    Page {
        content: content.into(),
        ..Default::default()
    }
}

fn document(content: &str) -> lopdf::Document {
    common::document(&[page(content)])
}

fn classic(content: &str) -> Vec<u8> {
    common::save_classic(document(content))
}

fn string(text: &str) -> Object {
    Object::string_literal(text)
}

/// The value of a field flag. The lowest bit is 1.
fn bit(number: u32) -> u32 {
    1 << (number - 1)
}

fn several_pages() -> Vec<u8> {
    let second = "BT /F1 12 Tf 100 700 Td (Sign here) Tj ET";
    let pages = [page(ANCHOR), page(second), page(""), page(ANCHOR)];
    common::save_classic(common::document(&pages))
}

/// The origin of the visible box is (50, 60).
fn offset_page(rotate: i64) -> Vec<u8> {
    let page = Page {
        media_box: [0.0, 0.0, 700.0, 900.0],
        crop_box: Some([50.0, 60.0, 662.0, 852.0]),
        rotate: Some(rotate),
        ..page(ANCHOR)
    };
    let mut doc = common::document(&[page]);
    common::add_filled_field(&mut doc, 1, [150.0, 600.0, 250.0, 630.0], "typed");
    common::save_classic(doc)
}

fn inherited_boxes() -> Vec<u8> {
    let mut doc = document(ANCHOR);
    common::page_mut(&mut doc, 1).remove(b"MediaBox");
    let tree = common::page_tree(&doc);
    let tree = doc.get_dictionary_mut(tree).expect("the page tree");
    let numbers = |values: [i64; 4]| values.map(Object::from).to_vec();
    tree.set("MediaBox", numbers([0, 0, 700, 900]));
    tree.set("CropBox", numbers([50, 60, 662, 852]));
    tree.set("Rotate", 90);
    common::save_classic(doc)
}

fn sized_page(width: f64, height: f64) -> Vec<u8> {
    let page = Page {
        media_box: [0.0, 0.0, width, height],
        ..page(ANCHOR)
    };
    common::save_classic(common::document(&[page]))
}

fn page_listed_twice() -> Vec<u8> {
    let mut doc = document(ANCHOR);
    let first = Object::Reference(doc.get_pages()[&1]);
    let tree = common::page_tree(&doc);
    let tree = doc.get_dictionary_mut(tree).expect("the page tree");
    tree.set("Count", 2);
    tree.set("Kids", vec![first.clone(), first]);
    common::save_classic(doc)
}

fn type0_font(mapped: bool) -> Vec<u8> {
    let mut doc = document("BT /F1 12 Tf 100 700 Td (x) Tj /F0 12 Tf <0041> Tj ET");
    let mut font = common::type0_font();
    if mapped {
        font.set("ToUnicode", common::add_to_unicode(&mut doc, "0041", "A"));
    }
    common::add_resource(&mut doc, 1, "Font", "F0", font);
    common::save_classic(doc)
}

fn type3_font() -> Vec<u8> {
    let mut doc = document("BT /T3 12 Tf 100 700 Td (aaa) Tj ET");
    let font = common::type3_font(&mut doc);
    common::add_resource(&mut doc, 1, "Font", "T3", font);
    common::save_classic(doc)
}

/// `office`, with one glyph for `ffi`.
fn ligatures() -> Vec<u8> {
    let mut doc = document("BT /F2 12 Tf 100 700 Td (oAce) Tj ET");
    let mut font = common::helvetica();
    font.set(
        "ToUnicode",
        common::add_to_unicode(&mut doc, "41", "\u{FB03}"),
    );
    common::add_resource(&mut doc, 1, "Font", "F2", font);
    common::save_classic(doc)
}

/// Anchors in several parts: without a gap, with a small one, with one as wide
/// as a space, with one as wide as a column, and on two lines.
fn split_anchor() -> Vec<u8> {
    classic(
        "BT /F1 12 Tf 100 700 Td (/sn) Tj (1/) Tj ET \
         BT /F1 12 Tf 100 660 Td [(/sn) -100 (1/)] TJ ET \
         BT /F1 12 Tf 100 620 Td [(/sn) -400 (1/)] TJ ET \
         BT /F1 12 Tf 100 580 Td [(/sn) -4000 (1/)] TJ ET \
         BT /F1 12 Tf 100 540 Td (/sn) Tj 0 -20 Td (1/) Tj ET",
    )
}

fn hidden_text() -> Vec<u8> {
    classic(
        "BT 3 Tr /F1 12 Tf 100 700 Td (/sn1/) Tj ET \
         q BT 7 Tr /F1 12 Tf 100 660 Td (/sn1/) Tj ET Q \
         q 1 g BT 0 Tr /F1 12 Tf 100 620 Td (/sn1/) Tj ET Q \
         BT 2 Tr /F1 0.5 Tf 100 580 Td (/sn1/) Tj ET",
    )
}

/// A form that draws another one, which is twice as large.
fn form_xobjects() -> Vec<u8> {
    let mut doc = document("q /Outer Do Q q 1 0 0 1 0 -100 cm /Outer Do Q");
    let content = "BT /F1 12 Tf 50 350 Td (/sn1/) Tj ET";
    let inner = common::add_form(&mut doc, [2.0, 0.0, 0.0, 2.0, 0.0, 0.0], content);
    let outer = common::add_form(&mut doc, IDENTITY, "/Inner Do");
    let form = doc.get_object_mut(outer).and_then(Object::as_stream_mut);
    let resources = dictionary! { "XObject" => dictionary! { "Inner" => inner } };
    form.expect("the form").dict.set("Resources", resources);
    common::add_resource(&mut doc, 1, "XObject", "Outer", outer);
    common::save_classic(doc)
}

fn image() -> Vec<u8> {
    let mut doc = document("q 200 0 0 200 100 300 cm /Im Do Q");
    let rgb = vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0];
    let image = common::add_image(&mut doc, 2, 2, rgb);
    common::add_resource(&mut doc, 1, "XObject", "Im", image);
    common::save_classic(doc)
}

/// The page ends inside a layer that is switched off.
fn layers() -> Vec<u8> {
    let content = format!("{ANCHOR} /OC /Layer BDC BT /F1 12 Tf 100 680 Td (off) Tj ET");
    let mut doc = document(&content);
    let layer = common::add_layer(&mut doc, false);
    common::add_resource(&mut doc, 1, "Properties", "Layer", layer);
    common::save_classic(doc)
}

fn split_content() -> Vec<u8> {
    let mut doc = document("");
    let parts = [
        "q 2 0 0 2 0 0 cm",
        "Q BT /F1 12 Tf 100 700 Td (/sn1/) Tj",
        "ET",
    ];
    let parts: Vec<Object> = parts
        .iter()
        .map(|part| Stream::new(Dictionary::new(), part.as_bytes().to_vec()))
        .map(|part| doc.add_object(part).into())
        .collect();
    common::page_mut(&mut doc, 1).set("Contents", parts);
    common::save_classic(doc)
}

fn filled_field() -> Vec<u8> {
    let mut doc = document(ANCHOR);
    common::add_filled_field(&mut doc, 1, [100.0, 500.0, 300.0, 530.0], "typed");
    common::save_classic(doc)
}

/// The appearances of a button that is on in the first state.
fn button(doc: &mut lopdf::Document, on_state: &str) -> Dictionary {
    let on = common::add_form(doc, IDENTITY, "0 0 10 10 re f");
    let off = common::add_form(doc, IDENTITY, "");
    dictionary! { "N" => dictionary! { on_state => on, "Off" => off } }
}

fn form_all_kinds() -> Vec<u8> {
    let mut doc = document(ANCHOR);
    let person = doc.add_object(dictionary! { "T" => string("person") });
    let group = doc.add_object(dictionary! {
        "FT" => "Btn",
        "Ff" => bit(16),
        "T" => string("size"),
        "V" => "M",
    });
    let check_box = button(&mut doc, "Yes");
    let pair = vec![string("de"), string("Germany")];
    let fields = [
        dictionary! {
            "FT" => "Tx",
            "T" => string("city"),
            "TU" => string("Where you live"),
            "V" => string("Berlin"),
            "DV" => string("Paris"),
            "MaxLen" => 20,
            "Ff" => bit(1) | bit(2) | bit(13),
            "Parent" => person,
        },
        dictionary! { "FT" => "Btn", "T" => string("agree"), "AS" => "Yes", "AP" => check_box },
        dictionary! {
            "FT" => "Ch",
            "T" => string("colour"),
            "Ff" => bit(18),
            "Opt" => vec![string("red"), string("blue")],
            "V" => string("blue"),
        },
        dictionary! {
            "FT" => "Ch",
            "T" => string("countries"),
            "Ff" => bit(22),
            "Opt" => vec![Object::Array(pair), string("fr")],
            "V" => vec![string("de"), string("fr")],
        },
        dictionary! { "FT" => "Btn", "T" => string("send"), "Ff" => bit(17) },
        dictionary! { "FT" => "Sig", "T" => string("signature") },
    ];
    let mut top = vec![person, group];
    for field in fields {
        let has_parent = field.has(b"Parent");
        let id = common::add_field(&mut doc, 1, field);
        if !has_parent {
            top.push(id);
        }
    }
    for (state, shown) in [("S", "Off"), ("M", "M")] {
        let appearance = button(&mut doc, state);
        let entries = dictionary! { "Parent" => group, "AS" => shown, "AP" => appearance };
        common::add_field(&mut doc, 1, entries);
    }
    common::set_form(&mut doc, &top);
    common::save_classic(doc)
}

/// A signature field with a value that isn't a real signature.
fn signature(with_widget: bool) -> Vec<u8> {
    let mut doc = document(ANCHOR);
    let value = doc.add_object(dictionary! {
        "Type" => "Sig",
        "Filter" => "Adobe.PPKLite",
        "Contents" => string("not a real signature"),
    });
    let field = dictionary! { "FT" => "Sig", "T" => string("signature"), "V" => value };
    let field = if with_widget {
        common::add_field(&mut doc, 1, field)
    } else {
        doc.add_object(field)
    };
    common::set_form(&mut doc, &[field]);
    common::save_classic(doc)
}

fn parent_cycle() -> Vec<u8> {
    let mut doc = document(ANCHOR);
    let outer = doc.new_object_id();
    let inner = doc.add_object(dictionary! { "T" => string("inner"), "Parent" => outer });
    let entries = dictionary! { "T" => string("outer"), "Parent" => inner };
    doc.set_object(outer, entries);
    let entries = dictionary! { "FT" => "Tx", "T" => string("a"), "Parent" => inner };
    let field = common::add_field(&mut doc, 1, entries);
    common::set_form(&mut doc, &[field]);
    common::save_classic(doc)
}

fn rc4(user_password: &str) -> Vec<u8> {
    let mut doc = document(ANCHOR);
    common::encrypt(&mut doc, "owner", user_password);
    common::save_classic(doc)
}

fn aes() -> Vec<u8> {
    let mut doc = document(ANCHOR);
    common::encrypt_aes(&mut doc);
    common::save_classic(doc)
}

fn unknown_encryption() -> Vec<u8> {
    let mut doc = document(ANCHOR);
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
    common::save_classic(doc)
}

fn object_streams() -> Vec<u8> {
    let mut doc = common::document(&[page(ANCHOR), page("")]);
    common::add_filled_field(&mut doc, 1, [100.0, 500.0, 300.0, 530.0], "typed");
    common::save_modern(doc)
}

fn broken_startxref() -> Vec<u8> {
    let mut bytes = classic(ANCHOR);
    bytes.truncate(after_last(&bytes, b"startxref\n").expect("startxref"));
    bytes.extend_from_slice(b"9999999\n%%EOF");
    bytes
}

/// Cuts the file before its table, so the trailer is gone, too.
fn cut_table(mut bytes: Vec<u8>) -> Vec<u8> {
    let after = after_last(&bytes, TABLE).expect("the table");
    bytes.truncate(after - TABLE.len());
    bytes
}

fn without_header() -> Vec<u8> {
    let mut bytes = classic(ANCHOR);
    assert!(bytes.starts_with(b"%PDF-1.7\n"));
    bytes.drain(..9);
    bytes
}

const TABLE: &[u8] = b"\nxref\n";

/// The place after the last occurrence.
fn after_last(bytes: &[u8], text: &[u8]) -> Option<usize> {
    let at = bytes.windows(text.len()).rposition(|window| window == text);
    at.map(|at| at + text.len())
}

/// The built files that are damaged. None is encrypted, because some of those
/// have random bytes in them.
const BASES: [&str; 10] = [
    "text",
    "several-pages",
    "offset-rotate-90",
    "type0-to-unicode",
    "type3-font",
    "form-xobjects",
    "image",
    "layers",
    "form-all-kinds",
    "object-streams",
];

type Damage = fn(Vec<u8>, &mut Random) -> Vec<u8>;

const DAMAGES: [(&str, Damage); 6] = [
    ("cut", cut),
    ("flipped", flip),
    ("overwritten", overwrite),
    ("deleted", delete),
    ("offset", change_offset),
    ("length", change_length),
];

/// Changing it changes all files of the `mutated` set.
const SEED: u64 = 0x7369_676E_786C_696E;

/// The names and contents of the `mutated` set: each damage to each base. They
/// are the same on every machine.
pub fn mutated_files() -> Vec<(String, Vec<u8>)> {
    let built = built_files();
    let mut files = Vec::new();
    for base in BASES {
        let (_, original) = built
            .iter()
            .find(|(name, _)| name == base)
            .expect("a built file");
        for (kind, damage) in DAMAGES {
            let mut random = Random(SEED.wrapping_add(files.len() as u64));
            let bytes = damage(original.clone(), &mut random);
            assert!(bytes != *original, "{base}-{kind} is not damaged");
            files.push((format!("{base}-{kind}"), bytes));
        }
    }
    files
}

/// SplitMix64, a small public-domain generator.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ (mixed >> 31)
    }

    /// A number from 0 up to the limit, which isn't included.
    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }
}

fn cut(mut bytes: Vec<u8>, random: &mut Random) -> Vec<u8> {
    let quarter = bytes.len() / 4;
    bytes.truncate(quarter + random.below(bytes.len() - quarter));
    bytes
}

fn flip(mut bytes: Vec<u8>, random: &mut Random) -> Vec<u8> {
    for _ in 0..=random.below(8) {
        let at = random.below(bytes.len());
        bytes[at] ^= 1 + random.below(255) as u8;
    }
    bytes
}

fn overwrite(mut bytes: Vec<u8>, random: &mut Random) -> Vec<u8> {
    let length = 16 + random.below(48);
    let start = random.below(bytes.len() - length);
    for byte in &mut bytes[start..start + length] {
        *byte = random.below(256) as u8;
    }
    bytes
}

fn delete(mut bytes: Vec<u8>, random: &mut Random) -> Vec<u8> {
    let length = 1 + random.below(200);
    let start = random.below(bytes.len() - length);
    bytes.drain(start..start + length);
    bytes
}

/// Changes an offset in the table. A file with object streams has no table in
/// text form, so there it is the offset of the stream that replaces it.
fn change_offset(bytes: Vec<u8>, random: &mut Random) -> Vec<u8> {
    let offsets: Vec<usize> = match after_last(&bytes, TABLE) {
        Some(table) => {
            // An entry in use: `0000000015 00000 n`.
            let is_entry = |entry: &[u8]| {
                entry[..10].iter().all(u8::is_ascii_digit)
                    && entry[10] == b' '
                    && entry[16..] == *b" n"
            };
            let entries = bytes[table..].windows(18).enumerate();
            let entries = entries.filter(|(_, entry)| is_entry(entry));
            entries.map(|(at, _)| table + at).collect()
        }
        None => after_last(&bytes, b"startxref\n").into_iter().collect(),
    };
    change_one(bytes, &offsets, random)
}

fn change_length(bytes: Vec<u8>, random: &mut Random) -> Vec<u8> {
    const KEY: &[u8] = b"/Length ";
    let keys = bytes.windows(KEY.len() + 1).enumerate();
    let keys =
        keys.filter(|(_, window)| window.starts_with(KEY) && window[KEY.len()].is_ascii_digit());
    let lengths: Vec<usize> = keys.map(|(at, _)| at + KEY.len()).collect();
    change_one(bytes, &lengths, random)
}

/// Gives the number at one of these places another value below the size of the
/// file. It keeps its count of digits, so nothing else moves.
fn change_one(mut bytes: Vec<u8>, places: &[usize], random: &mut Random) -> Vec<u8> {
    let at = places[random.below(places.len())];
    let digits = bytes[at..].iter().take_while(|byte| byte.is_ascii_digit());
    let width = digits.count();
    let old = bytes[at..at + width]
        .iter()
        .fold(0_u64, |old, digit| old * 10 + u64::from(digit - b'0'));
    let limit = 10_u64.pow(width as u32).min(bytes.len() as u64);
    let new = (old + 1 + random.below(limit as usize - 1) as u64) % limit;
    bytes[at..at + width].copy_from_slice(format!("{new:0width$}").as_bytes());
    bytes
}
