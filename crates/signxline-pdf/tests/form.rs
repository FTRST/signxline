//! AcroForm fields and signatures.

mod common;

use common::{Page, add_field, set_form};
use lopdf::{Dictionary, Object, Stream, dictionary};
use signxline_pdf::{ChoiceOption, Document, FieldKind, FormField, PdfError, Rect};

fn one_page() -> lopdf::Document {
    common::document(&[Page::default()])
}

fn open(doc: lopdf::Document) -> Document {
    Document::open(common::save_classic(doc)).expect("the file must open")
}

#[track_caller]
fn fields(doc: lopdf::Document) -> Vec<FormField> {
    open(doc).form_fields().expect("the fields")
}

/// Reads a document whose only field has these entries.
#[track_caller]
fn field(entries: Dictionary) -> FormField {
    let mut doc = one_page();
    add_field(&mut doc, 1, entries);
    let mut fields = fields(doc);
    assert_eq!(fields.len(), 1);
    fields.remove(0)
}

fn names(fields: &[FormField]) -> Vec<&str> {
    fields.iter().map(|field| field.name.as_str()).collect()
}

fn string(text: &str) -> Object {
    Object::string_literal(text)
}

fn strings(texts: &[&str]) -> Vec<Object> {
    texts.iter().map(|text| string(text)).collect()
}

/// The value of a field flag. The lowest bit is 1.
fn bit(number: u32) -> u32 {
    1 << (number - 1)
}

/// The appearances of a button with these states, in this order.
fn states(doc: &mut lopdf::Document, names: &[&str]) -> Dictionary {
    let mut states = Dictionary::new();
    for name in names {
        let form = common::add_form(doc, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], "");
        states.set(*name, form);
    }
    dictionary! { "N" => states }
}

fn check_box(on_state: &str, checked: bool) -> FieldKind {
    FieldKind::CheckBox {
        on_state: on_state.into(),
        checked,
    }
}

/// What `has_signatures` says.
#[track_caller]
fn is_signed(doc: lopdf::Document) -> bool {
    open(doc).has_signatures().expect("an answer")
}

fn signature() -> Dictionary {
    dictionary! {
        "Type" => "Sig",
        "Filter" => "Adobe.PPKLite",
        "Contents" => string("not a real signature"),
    }
}

#[test]
fn text_field() {
    let full = field(dictionary! {
        "FT" => "Tx",
        "T" => string("city"),
        "TU" => string("Where you live"),
        "V" => string("Berlin"),
        "DV" => string("Paris"),
        "MaxLen" => 20,
        "Ff" => bit(1) | bit(2) | bit(13),
    });
    let expected = FormField {
        name: "city".into(),
        tooltip: Some("Where you live".into()),
        kind: FieldKind::Text {
            multiline: true,
            max_length: Some(20),
        },
        page: 1,
        bounds: Rect {
            x: 100.0,
            y: 672.0,
            width: 100.0,
            height: 20.0,
        },
        value: Some("Berlin".into()),
        default_value: Some("Paris".into()),
        read_only: true,
        required: true,
        hidden: false,
    };
    assert!(full == expected, "{full:?} is not {expected:?}");

    // An optional field that can be changed, without anything else.
    let bare = field(dictionary! { "FT" => "Tx", "T" => string("city") });
    let expected = FormField {
        tooltip: None,
        kind: FieldKind::Text {
            multiline: false,
            max_length: None,
        },
        value: None,
        default_value: None,
        read_only: false,
        required: false,
        ..expected
    };
    assert!(bare == expected, "{bare:?} is not {expected:?}");
}

#[test]
fn text_stream_is_a_value() {
    let mut doc = one_page();
    let text = doc.add_object(Stream::new(Dictionary::new(), b"a long text".to_vec()));
    add_field(&mut doc, 1, dictionary! { "FT" => "Tx", "V" => text });
    assert_eq!(fields(doc)[0].value.as_deref(), Some("a long text"));
}

#[test]
fn hidden_fields() {
    // Invisible, Hidden, Print and NoView.
    let table = [
        (0, false),
        (bit(1), false),
        (bit(2), true),
        (bit(3), false),
        (bit(6), true),
    ];
    for (flags, hidden) in table {
        let field = field(dictionary! { "FT" => "Tx", "F" => flags });
        assert_eq!(field.hidden, hidden, "{flags}");
    }
    assert!(!field(dictionary! { "FT" => "Tx" }).hidden);
}

#[test]
fn name_joins_parents() {
    let mut doc = one_page();
    let person = doc.add_object(dictionary! {
        "T" => string("person"),
        "TU" => string("A person"),
    });
    let name = dictionary! { "FT" => "Tx", "T" => string("name"), "Parent" => person };
    let name = add_field(&mut doc, 1, name);
    // It has no name of its own, so it is another place of the same field.
    add_field(&mut doc, 1, dictionary! { "Parent" => name });
    let fields = fields(doc);
    assert_eq!(names(&fields), ["person.name", "person.name"]);
    // The tooltip of a parent field isn't inherited.
    assert!(fields.iter().all(|field| field.tooltip.is_none()));
}

#[test]
fn tooltip_of_a_field_with_several_widgets() {
    let mut doc = one_page();
    let parent = doc.add_object(dictionary! {
        "FT" => "Tx",
        "T" => string("name"),
        "TU" => string("Your name"),
    });
    add_field(&mut doc, 1, dictionary! { "Parent" => parent });
    assert_eq!(fields(doc)[0].tooltip.as_deref(), Some("Your name"));
}

#[test]
fn kind_and_flags_are_inherited() {
    let mut doc = one_page();
    let outer = doc.add_object(dictionary! {
        "FT" => "Tx",
        "Ff" => bit(1) | bit(2) | bit(13),
        "V" => string("value"),
        "DV" => string("default"),
        "MaxLen" => 9,
    });
    let inner = doc.add_object(dictionary! { "T" => string("a"), "Parent" => outer });
    add_field(&mut doc, 1, dictionary! { "Parent" => inner });
    // The nearest entry counts, and `null` is no entry.
    let nearer = dictionary! {
        "Parent" => inner,
        "Ff" => 0,
        "V" => string("own"),
        "DV" => Object::Null,
    };
    add_field(&mut doc, 1, nearer);

    let fields = fields(doc);
    let text = |multiline| FieldKind::Text {
        multiline,
        max_length: Some(9),
    };
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0].kind, text(true));
    assert!(fields[0].read_only && fields[0].required);
    assert_eq!(fields[0].value.as_deref(), Some("value"));
    assert_eq!(fields[0].default_value.as_deref(), Some("default"));
    assert_eq!(fields[1].kind, text(false));
    assert!(!fields[1].read_only && !fields[1].required);
    assert_eq!(fields[1].value.as_deref(), Some("own"));
    assert_eq!(fields[1].default_value.as_deref(), Some("default"));
}

#[test]
fn checkbox_states() {
    let mut doc = one_page();
    // With `/AS`, and without it, where the value decides.
    let table = [
        (Some("Yes"), "Yes", true),
        (Some("Off"), "Off", false),
        (Some("Off"), "Yes", false),
        (None, "Yes", true),
        (None, "Off", false),
    ];
    for (shown, value, _) in table {
        let appearance = states(&mut doc, &["Off", "Yes"]);
        let mut entries = dictionary! { "FT" => "Btn", "V" => value, "AP" => appearance };
        if let Some(shown) = shown {
            entries.set("AS", shown);
        }
        add_field(&mut doc, 1, entries);
    }
    let fields = fields(doc);
    assert_eq!(fields.len(), table.len());
    for (field, (shown, value, checked)) in fields.iter().zip(table) {
        let expected = check_box("Yes", checked);
        assert!(field.kind == expected, "{shown:?}, {value}");
        assert_eq!(field.value.as_deref(), Some(value));
    }
}

#[test]
fn checkbox_with_unusual_states() {
    // The first of several states, in the order of the file.
    let mut doc = one_page();
    let appearance = states(&mut doc, &["Off", "Zeta", "Alpha", "Mid"]);
    let entries = dictionary! { "FT" => "Btn", "AS" => "Zeta", "AP" => appearance };
    add_field(&mut doc, 1, entries);
    assert!(fields(doc)[0].kind == check_box("Zeta", true));

    // Without an appearance.
    let shown = field(dictionary! { "FT" => "Btn", "AS" => "On" });
    assert!(shown.kind == check_box("On", true));
    let value = field(dictionary! { "FT" => "Btn", "AS" => "Off", "V" => "On" });
    assert!(value.kind == check_box("On", false));
    let nothing = field(dictionary! { "FT" => "Btn" });
    assert!(nothing.kind == check_box("", false));
}

#[test]
fn radio_group() {
    let mut doc = one_page();
    let group = doc.add_object(dictionary! {
        "FT" => "Btn",
        "Ff" => bit(16),
        "T" => string("size"),
        "V" => "M",
    });
    for (state, shown) in [("S", "Off"), ("M", "M"), ("L", "Off")] {
        let appearance = states(&mut doc, &[state, "Off"]);
        let button = dictionary! { "Parent" => group, "AS" => shown, "AP" => appearance };
        add_field(&mut doc, 1, button);
    }
    let fields = fields(doc);
    assert_eq!(names(&fields), ["size"; 3]);
    for (field, (state, on)) in fields.iter().zip([("S", false), ("M", true), ("L", false)]) {
        let expected = FieldKind::Radio {
            on_state: state.into(),
            checked: on,
        };
        assert!(field.kind == expected, "{state}");
        assert_eq!(field.value.as_deref(), Some("M"));
    }
}

#[test]
fn choice_options() {
    let option = |export: &str, display: &str| ChoiceOption {
        export: export.into(),
        display: display.into(),
    };

    let combo = field(dictionary! {
        "FT" => "Ch",
        "Ff" => bit(18),
        "Opt" => strings(&["red", "blue"]),
        "V" => string("blue"),
        "DV" => string("red"),
    });
    let expected = FieldKind::Choice {
        options: vec![option("red", "red"), option("blue", "blue")],
        combo: true,
        multi_select: false,
    };
    assert!(combo.kind == expected);
    assert_eq!(combo.value.as_deref(), Some("blue"));
    assert_eq!(combo.default_value.as_deref(), Some("red"));

    let pairs: Vec<Object> = [["de", "Germany"], ["fr", "France"], ["es", "Spain"]]
        .iter()
        .map(|pair| strings(pair).into())
        .collect();
    let list = field(dictionary! {
        "FT" => "Ch",
        "Ff" => bit(22),
        "Opt" => pairs,
        "V" => strings(&["de", "es"]),
    });
    let expected = FieldKind::Choice {
        options: vec![
            option("de", "Germany"),
            option("fr", "France"),
            option("es", "Spain"),
        ],
        combo: false,
        multi_select: true,
    };
    assert!(list.kind == expected);
    assert_eq!(list.value.as_deref(), Some("de\nes"));
    assert_eq!(list.default_value, None);
}

#[test]
fn push_button_and_signature_kinds() {
    let button = field(dictionary! { "FT" => "Btn", "Ff" => bit(17), "V" => "Yes" });
    assert_eq!(button.kind, FieldKind::PushButton);
    assert_eq!(button.value, None);

    let unsigned = field(dictionary! { "FT" => "Sig" });
    assert_eq!(unsigned.kind, FieldKind::Signature { signed: false });

    let signed = field(dictionary! { "FT" => "Sig", "V" => signature() });
    assert_eq!(signed.kind, FieldKind::Signature { signed: true });
    assert_eq!(signed.value, None);
}

#[test]
fn bounds_in_all_rotations() {
    let table = [
        (0, [100.0, 132.0, 100.0, 20.0]),
        (90, [640.0, 100.0, 20.0, 100.0]),
        (180, [412.0, 640.0, 100.0, 20.0]),
        (270, [132.0, 412.0, 20.0, 100.0]),
    ];
    // The corners can be in any order.
    let rects: [[i32; 4]; 2] = [[150, 700, 250, 720], [250, 700, 150, 720]];
    for rect in rects {
        let pages = table.map(|(rotate, _)| Page {
            media_box: [0.0, 0.0, 700.0, 900.0],
            crop_box: Some([50.0, 60.0, 662.0, 852.0]),
            rotate: Some(rotate),
            ..Default::default()
        });
        let mut doc = common::document(&pages);
        for page in 1..=4 {
            let rect = rect.map(Object::from).to_vec();
            add_field(&mut doc, page, dictionary! { "FT" => "Tx", "Rect" => rect });
        }
        let fields = fields(doc);
        assert_eq!(fields.len(), 4);
        for ((field, (rotate, expected)), page) in fields.iter().zip(table).zip(1..) {
            assert_eq!(field.page, page);
            let Rect {
                x,
                y,
                width,
                height,
            } = field.bounds;
            let close = [x, y, width, height]
                .iter()
                .zip(expected)
                .all(|(actual, expected)| (actual - expected).abs() < 0.001);
            assert!(close, "{:?} at {rotate} degrees", field.bounds);
        }
    }
}

#[test]
fn strings_in_three_encodings() {
    let table: [(&[u8], &str); 10] = [
        (b"\xE9", "é"),
        (b"\xFE\xFF\x00\xE9", "é"),
        (b"\xEF\xBB\xBF\xC3\xA9", "é"),
        // Where PDFDocEncoding isn't Latin-1.
        (b"\x80 5 \xA0 \x18", "• 5 € ˘"),
        // Outside the basic plane.
        (b"\xFE\xFF\xD8\x3D\xDE\x00", "😀"),
        // Half a pair, and bytes that aren't UTF-8.
        (b"\xFE\xFF\xD8\x3D\x00A", "\u{FFFD}A"),
        (b"\xEF\xBB\xBF\xFFA", "\u{FFFD}A"),
        // The language is skipped, with and without a country.
        (b"\xFE\xFF\x00\x1Ben\x00\x1B\x00A", "A"),
        (b"\xFE\xFF\x00\x1BenUS\x00\x1B\x00A", "A"),
        // This escape character doesn't start a language.
        (b"\xFE\xFF\x00\x1B\x00A", "\u{1B}A"),
    ];
    for (bytes, expected) in table {
        let text = || Object::string_literal(bytes);
        let field = field(dictionary! { "FT" => "Tx", "T" => text(), "V" => text() });
        assert_eq!(field.value.as_deref(), Some(expected), "{bytes:?}");
        assert_eq!(field.name, expected, "{bytes:?}");
    }
}

#[test]
fn parent_cycle_ends() {
    let mut doc = one_page();
    let outer = doc.new_object_id();
    let inner = doc.add_object(dictionary! { "T" => string("inner"), "Parent" => outer });
    doc.set_object(
        outer,
        dictionary! { "T" => string("outer"), "Parent" => inner },
    );
    let entries = dictionary! { "FT" => "Tx", "T" => string("a"), "Parent" => inner };
    add_field(&mut doc, 1, entries);

    // A widget that is its own parent.
    let own = add_field(
        &mut doc,
        1,
        dictionary! { "FT" => "Tx", "T" => string("b") },
    );
    let widget = doc.get_dictionary_mut(own).expect("the widget");
    widget.set("Parent", own);

    assert!(!is_signed(doc.clone()));
    assert_eq!(names(&fields(doc)), ["outer.inner.a", "b"]);
}

#[test]
fn deep_parent_chain_ends() {
    // The type is at the 32nd parent, which is the last one, or beyond it.
    for (depth, found) in [(32, true), (33, false)] {
        let mut doc = one_page();
        let mut parent = doc.add_object(dictionary! { "FT" => "Tx", "T" => string("top") });
        for _ in 1..depth {
            let next = dictionary! { "T" => string("p"), "Parent" => parent };
            parent = doc.add_object(next);
        }
        let entries = dictionary! { "T" => string("a"), "Parent" => parent };
        add_field(&mut doc, 1, entries);
        let expected = format!("top.{}a", "p.".repeat(31));
        let expected = if found { vec![expected] } else { vec![] };
        assert_eq!(names(&fields(doc)), expected, "{depth} parents");
    }
}

#[test]
fn field_without_widget_is_left_out() {
    let mut doc = one_page();
    let alone = doc.add_object(dictionary! { "FT" => "Tx", "T" => string("alone") });
    let shown = add_field(
        &mut doc,
        1,
        dictionary! { "FT" => "Tx", "T" => string("shown") },
    );
    set_form(&mut doc, &[alone, shown]);
    assert_eq!(names(&fields(doc)), ["shown"]);
}

#[test]
fn unusable_widgets_are_left_out() {
    let mut doc = one_page();
    let unusable = [
        dictionary! { "T" => string("no type") },
        dictionary! { "T" => string("unknown type"), "FT" => "Xx" },
        dictionary! { "T" => string("no place"), "FT" => "Tx", "Rect" => Object::Null },
        dictionary! { "T" => string("a link"), "FT" => "Tx", "Subtype" => "Link" },
    ];
    for entries in unusable {
        add_field(&mut doc, 1, entries);
    }
    // Entries that can't be read don't hide the ones after them.
    common::add_annotation(&mut doc, 1, Object::Reference((9999, 0)));
    common::add_annotation(&mut doc, 1, Object::Null);
    add_field(
        &mut doc,
        1,
        dictionary! { "T" => string("a"), "FT" => "Tx" },
    );
    // A field without a name is still a field.
    add_field(&mut doc, 1, dictionary! { "FT" => "Tx" });
    assert_eq!(names(&fields(doc)), ["a", ""]);
}

/// `12 0` without its `R` is two numbers. The widget that it referred to would be
/// missing without an error.
#[test]
fn other_objects_in_the_annotations_are_an_error() {
    for item in [Object::from(7), "Name".into(), string("text")] {
        let mut doc = one_page();
        add_field(&mut doc, 1, dictionary! { "FT" => "Tx" });
        common::add_annotation(&mut doc, 1, item.clone());
        let doc = Document::open(common::save_classic(doc)).expect("the file must open");
        let result = doc.form_fields().map(|fields| fields.len());
        assert_eq!(result, Err(PdfError::Malformed), "{item:?}");
    }
}

#[test]
fn unreadable_option_does_not_hide_others() {
    let options = vec![
        string("a"),
        Object::Reference((9999, 0)),
        Object::Null,
        string("b"),
    ];
    let field = field(dictionary! { "FT" => "Ch", "Opt" => options });
    let FieldKind::Choice { options, .. } = &field.kind else {
        panic!("{field:?} is not a choice");
    };
    let exports: Vec<_> = options.iter().map(|option| &option.export).collect();
    assert_eq!(exports, ["a", "b"]);
}

#[test]
fn signature_without_widget_is_found() {
    // Directly in the form.
    let mut doc = one_page();
    let field = doc.add_object(dictionary! { "FT" => "Sig", "V" => signature() });
    set_form(&mut doc, &[field]);
    assert!(fields(doc.clone()).is_empty());
    assert!(is_signed(doc));

    // Below another field, whose type it inherits. The kids also lead back to
    // the parent.
    let mut doc = one_page();
    let value = doc.add_object(signature());
    let parent = doc.new_object_id();
    let empty = doc.add_object(dictionary! { "Parent" => parent });
    let signed = doc.add_object(dictionary! { "Parent" => parent, "V" => value });
    let kids: Vec<Object> = vec![parent.into(), empty.into(), signed.into()];
    doc.set_object(parent, dictionary! { "FT" => "Sig", "Kids" => kids });
    set_form(&mut doc, &[parent]);
    assert!(is_signed(doc));
}

#[test]
fn signature_outside_the_form_tree_is_found() {
    let mut doc = one_page();
    set_form(&mut doc, &[]);
    let value = doc.add_object(signature());
    add_field(&mut doc, 1, dictionary! { "FT" => "Sig", "V" => value });
    assert!(is_signed(doc));

    // On the second page, with the entries in a parent.
    let mut doc = common::document(&[Page::default(), Page::default()]);
    let parent = doc.add_object(dictionary! { "FT" => "Sig", "V" => signature() });
    add_field(&mut doc, 2, dictionary! { "Parent" => parent });
    assert!(is_signed(doc));
}

/// The kid is in the list before its parent, whose type it inherits.
#[test]
fn signature_listed_before_its_parent_is_found() {
    for kid_first in [true, false] {
        let mut doc = one_page();
        let parent = doc.new_object_id();
        let value = doc.add_object(signature());
        let kid = doc.add_object(dictionary! { "Parent" => parent, "V" => value });
        let kids = vec![Object::Reference(kid)];
        doc.set_object(parent, dictionary! { "FT" => "Sig", "Kids" => kids });
        let fields = if kid_first {
            [kid, parent]
        } else {
            [parent, kid]
        };
        set_form(&mut doc, &fields);
        assert!(is_signed(doc), "kid first: {kid_first}");
    }
}

/// A usage-rights signature is in no field. Nor is one whose field is lost.
#[test]
fn signature_without_a_field_is_found() {
    let mut doc = one_page();
    let mut value = signature();
    value.remove(b"Type");
    value.set("ByteRange", vec![Object::from(0); 4]);
    let value = doc.add_object(value);
    let catalog = doc.catalog_mut().expect("the catalog");
    catalog.set("Perms", dictionary! { "UR3" => value });
    assert!(is_signed(doc));

    // Written directly inside other objects.
    let mut doc = one_page();
    let catalog = doc.catalog_mut().expect("the catalog");
    let inner = vec![Object::Dictionary(dictionary! { "X" => signature() })];
    catalog.set("Outer", dictionary! { "List" => inner });
    assert!(is_signed(doc));
}

/// Very old signatures have neither a type nor a byte range.
#[test]
fn field_with_a_dictionary_as_its_value_is_signed() {
    let mut value = signature();
    value.remove(b"Type");
    let mut doc = one_page();
    add_field(&mut doc, 1, dictionary! { "FT" => "Sig", "V" => value });
    assert!(is_signed(doc));
}

/// The cross-reference table lacks the signature, and has a wrong offset for an
/// object that isn't needed to open the file. hayro notices that, and finds the
/// signature, only while the objects are being looked at.
#[test]
fn signature_found_by_a_late_repair() {
    let mut doc = one_page();
    let unused = doc.add_object(dictionary! { "Unused" => 1 });
    let signed = doc.add_object(signature());
    let mut bytes = common::save_classic(doc);

    let table = bytes.windows(6).rposition(|window| window == b"\nxref\n");
    let table = table.expect("the table") + 6;
    let first = bytes[table..].iter().position(|byte| *byte == b'\n');
    let first = table + first.expect("the first entry") + 1;
    assert!(bytes[table..].starts_with(b"0 "), "not one section");
    let entry = |id: lopdf::ObjectId| first + 20 * id.0 as usize;
    assert_eq!(bytes[entry(unused) + 17], b'n');
    assert_eq!(bytes[entry(signed) + 17], b'n');
    bytes[entry(unused)..][..10].copy_from_slice(b"0000000003");
    bytes[entry(signed)..][..18].copy_from_slice(b"0000000000 65535 f");

    let doc = Document::open(bytes).expect("the file must open");
    assert_eq!(doc.has_signatures(), Ok(true));
}

/// hayro stops at such an item, and would hide the ones after it.
#[test]
fn damaged_list_is_an_error() {
    let damaged = |doc: lopdf::Document| {
        let mut bytes = common::save_classic(doc);
        let mark = b"/DamagedItem";
        let at = bytes.windows(mark.len()).position(|window| window == mark);
        let at = at.expect("the mark");
        bytes[at..at + mark.len()].copy_from_slice(b"<<>>stream  ");
        let doc = Document::open(bytes).expect("the file must open");
        doc.form_fields().expect_err("a damaged list")
    };

    let mut doc = one_page();
    common::add_annotation(&mut doc, 1, "DamagedItem");
    add_field(&mut doc, 1, dictionary! { "FT" => "Tx" });
    assert_eq!(damaged(doc), PdfError::Malformed);

    let list = || vec![Object::from("DamagedItem"), string("a")];
    for key in ["Opt", "V"] {
        let mut doc = one_page();
        let mut entries = dictionary! { "FT" => "Ch" };
        entries.set(key, list());
        add_field(&mut doc, 1, entries);
        assert_eq!(damaged(doc), PdfError::Malformed, "{key}");
    }
}

/// The fields of the page would be lost without an error.
#[test]
fn annotations_of_the_wrong_type_are_an_error() {
    // A number, a dictionary, a name, and a reference to a number.
    let wrong: [fn(&mut lopdf::Document) -> Object; 4] = [
        |_| Object::from(7),
        |_| Object::Dictionary(Dictionary::new()),
        |_| Object::from("Widget"),
        |doc| Object::from(doc.add_object(7)),
    ];
    for (index, value) in wrong.into_iter().enumerate() {
        let mut doc = one_page();
        add_field(&mut doc, 1, dictionary! { "FT" => "Tx" });
        let value = value(&mut doc);
        common::page_mut(&mut doc, 1).set("Annots", value);
        let result = open(doc).form_fields().map(|fields| fields.len());
        assert_eq!(result, Err(PdfError::Malformed), "{index}");
    }
}

/// A reference to an object that doesn't exist is `null` (ISO 32000-2, 7.3.10).
#[test]
fn annotations_that_are_null_are_none() {
    for value in [Object::Null, Object::Reference((9999, 0))] {
        let mut doc = one_page();
        common::page_mut(&mut doc, 1).set("Annots", value.clone());
        assert!(fields(doc).is_empty(), "{value:?}");
    }
}

/// The widget in the inner list would be missing without an error.
#[test]
fn list_in_the_annotations_is_an_error() {
    type Item = fn(&mut lopdf::Document, Dictionary) -> Object;
    let lists: [(&str, Item); 2] = [
        ("a list", |_, widget| vec![widget.into()].into()),
        ("a reference to a list", |doc, widget| {
            doc.add_object(vec![widget.into()]).into()
        }),
    ];
    for (name, item) in lists {
        let mut doc = one_page();
        add_field(&mut doc, 1, dictionary! { "FT" => "Tx" });
        let widget = dictionary! {
            "Subtype" => "Widget",
            "FT" => "Tx",
            "Rect" => vec![Object::from(100); 4],
        };
        let item = item(&mut doc, widget);
        common::add_annotation(&mut doc, 1, item);
        let result = open(doc).form_fields().map(|fields| fields.len());
        assert_eq!(result, Err(PdfError::Malformed), "{name}");
    }
}

/// hayro takes all up to `endstream` as data, which could be other items.
#[test]
fn stream_in_the_annotations_is_an_error() {
    let mut doc = one_page();
    common::add_annotation(&mut doc, 1, dictionary! { "Subtype" => "Link" });
    common::add_annotation(&mut doc, 1, "StreamWithOneByte");
    add_field(&mut doc, 1, dictionary! { "FT" => "Tx" });
    let mut bytes = common::save_classic(doc);
    let mark = b"/StreamWithOneByte";
    let at = bytes.windows(mark.len()).position(|window| window == mark);
    let at = at.expect("the mark");
    bytes[at..at + mark.len()].copy_from_slice(b"stream\nx\nendstream");
    let doc = Document::open(bytes).expect("the file must open");
    let result = doc.form_fields().map(|fields| fields.len());
    assert_eq!(result, Err(PdfError::Malformed));
}

#[test]
fn references_to_a_number_or_null_do_not_hide_others() {
    for value in [Object::from(7), Object::Null] {
        let mut doc = one_page();
        let id = doc.add_object(value.clone());
        common::add_annotation(&mut doc, 1, id);
        let field = dictionary! { "FT" => "Tx", "T" => string("a") };
        add_field(&mut doc, 1, field);
        assert_eq!(names(&fields(doc)), ["a"], "{value:?}");
    }
}

/// The offset of the widget leads to a number. hayro only notices that when it
/// doesn't look for a dictionary.
#[test]
fn widget_with_the_offset_of_a_number_is_read() {
    let mut doc = one_page();
    let number = doc.add_object(7);
    let [widget, _] = ["a", "b"].map(|name| {
        let field = dictionary! { "FT" => "Tx", "T" => string(name) };
        add_field(&mut doc, 1, field)
    });
    let mut bytes = common::save_classic(doc);
    common::copy_offset(&mut bytes, number, widget);

    let doc = Document::open(bytes).expect("the file must open");
    let fields = doc.form_fields().expect("the fields");
    assert_eq!(names(&fields), ["a", "b"]);
}

/// The type is inherited, so without the parent the field would be missing
/// without an error.
#[test]
fn parent_with_the_offset_of_a_number_is_read() {
    let mut doc = one_page();
    let number = doc.add_object(7);
    let parent = doc.add_object(dictionary! { "FT" => "Tx", "T" => string("p") });
    for name in ["a", "b"] {
        let field = dictionary! { "Parent" => parent, "T" => string(name) };
        add_field(&mut doc, 1, field);
    }
    let mut bytes = common::save_classic(doc);
    common::copy_offset(&mut bytes, number, parent);

    let doc = Document::open(bytes).expect("the file must open");
    let fields = doc.form_fields().expect("the fields");
    assert_eq!(names(&fields), ["p.a", "p.b"]);
}

/// The table says that the parent isn't in use. The wrong offset of the second
/// widget makes hayro search the file for objects, so the third one has it.
#[test]
fn parent_found_by_a_late_repair_is_read() {
    let mut doc = one_page();
    let number = doc.add_object(7);
    let parent = doc.add_object(dictionary! { "FT" => "Tx", "T" => string("p") });
    let [_, second, _] = ["a", "b", "c"].map(|name| {
        let field = dictionary! { "Parent" => parent, "T" => string(name) };
        add_field(&mut doc, 1, field)
    });
    let mut bytes = common::save_classic(doc);
    common::copy_offset(&mut bytes, number, second);
    let entry = common::table_entry(&bytes, parent);
    bytes[entry + 17] = b'f';

    let doc = Document::open(bytes).expect("the file must open");
    let fields = doc.form_fields().expect("the fields");
    assert!(names(&fields).ends_with(&["p.b", "p.c"]));
}

/// Without them the widget would be missing without an error.
#[test]
fn subtype_and_place_with_the_offset_of_a_number_are_read() {
    for key in ["Subtype", "Rect"] {
        let mut doc = one_page();
        let number = doc.add_object(7);
        let widget = add_field(&mut doc, 1, dictionary! { "FT" => "Tx" });
        let expected = fields(doc.clone());
        assert_eq!(expected.len(), 1);

        let field = doc.get_dictionary_mut(widget).expect("the field");
        let value = field.remove(key.as_bytes()).expect("the entry");
        let value = doc.add_object(value);
        let field = doc.get_dictionary_mut(widget).expect("the field");
        field.set(key, value);
        let mut bytes = common::save_classic(doc);
        common::copy_offset(&mut bytes, number, value);

        let doc = Document::open(bytes).expect("the file must open");
        let fields = doc.form_fields().expect("the fields");
        assert!(fields == expected, "{key}");
    }
}

/// The offset of an entry leads to a stream without an end. hayro only notices
/// the wrong number when it looks for a dictionary.
#[test]
fn entry_with_the_offset_of_a_damaged_stream_is_read() {
    let mut doc = one_page();
    let value = doc.add_object(string("text"));
    add_field(&mut doc, 1, dictionary! { "FT" => "Tx", "V" => value });
    // The last one in the file.
    let stream = doc.add_object(lopdf::Stream::new(dictionary! {}, b"Marked".to_vec()));
    let mut bytes = common::save_classic(doc);
    let mark = bytes.windows(6).position(|window| window == b"Marked");
    let mark = mark.expect("the stream");
    let end = bytes[mark..].windows(9).position(|w| w == b"endstream");
    bytes[mark + end.expect("its end")] = b'X';
    common::copy_offset(&mut bytes, stream, value);

    let doc = Document::open(bytes).expect("the file must open");
    let fields = doc.form_fields().expect("the fields");
    assert_eq!(fields[0].value.as_deref(), Some("text"));
}

#[test]
fn corner_with_the_offset_of_a_name_is_read() {
    let mut doc = one_page();
    let name = doc.add_object(Object::from("Name"));
    let corner = doc.add_object(100);
    let place = vec![corner.into(), 100.into(), 200.into(), 120.into()];
    add_field(&mut doc, 1, dictionary! { "FT" => "Tx", "Rect" => place });
    let expected = fields(doc.clone());
    assert_eq!(expected.len(), 1);
    let mut bytes = common::save_classic(doc);
    common::copy_offset(&mut bytes, name, corner);

    let doc = Document::open(bytes).expect("the file must open");
    let fields = doc.form_fields().expect("the fields");
    assert!(fields == expected);
}

/// Without the appearances, the name of the state would be empty.
#[test]
fn appearances_with_the_offset_of_a_number_are_read() {
    let mut doc = one_page();
    let number = doc.add_object(7);
    let appearances = states(&mut doc, &["Yes"]);
    let appearances = doc.add_object(appearances);
    let entries = dictionary! { "FT" => "Btn", "AP" => appearances };
    add_field(&mut doc, 1, entries);
    let mut bytes = common::save_classic(doc);
    common::copy_offset(&mut bytes, number, appearances);

    let doc = Document::open(bytes).expect("the file must open");
    let fields = doc.form_fields().expect("the fields");
    assert!(fields[0].kind == check_box("Yes", false));
}

#[test]
fn annotations_through_a_reference_are_read() {
    let mut doc = one_page();
    add_field(
        &mut doc,
        1,
        dictionary! { "FT" => "Tx", "T" => string("a") },
    );
    let list = common::page_mut(&mut doc, 1).remove(b"Annots");
    let list = doc.add_object(list.expect("the annotations"));
    common::page_mut(&mut doc, 1).set("Annots", list);
    assert_eq!(names(&fields(doc)), ["a"]);
}

#[test]
fn unsigned_signature_field_is_not_a_signature() {
    let mut doc = one_page();
    let parent = doc.new_object_id();
    let unsigned = dictionary! { "FT" => "Sig", "Parent" => parent };
    let unsigned = add_field(&mut doc, 1, unsigned);
    let null = dictionary! { "FT" => "Sig", "Parent" => parent, "V" => Object::Null };
    let null = add_field(&mut doc, 1, null);
    let text = dictionary! { "FT" => "Tx", "Parent" => parent, "V" => string("signed") };
    let text = add_field(&mut doc, 1, text);
    // The kids lead back to the parent.
    let kids: Vec<Object> = vec![unsigned.into(), null.into(), text.into(), parent.into()];
    doc.set_object(parent, dictionary! { "T" => string("all"), "Kids" => kids });
    set_form(&mut doc, &[parent]);
    assert!(!is_signed(doc));
}

#[test]
fn no_form_gives_an_empty_list() {
    assert!(fields(one_page()).is_empty());
    assert!(!is_signed(one_page()));
}

#[test]
fn debug_output_has_no_text() {
    let mut doc = one_page();
    let secrets = || strings(&["SecretA", "SecretB"]);
    let choice = dictionary! {
        "FT" => "Ch",
        "T" => string("SecretName"),
        "TU" => string("SecretTip"),
        "Opt" => secrets(),
        "V" => secrets(),
        "DV" => string("SecretDefault"),
    };
    add_field(&mut doc, 1, choice);
    add_field(
        &mut doc,
        1,
        dictionary! { "FT" => "Btn", "AS" => "SecretState" },
    );
    let radio = dictionary! { "FT" => "Btn", "Ff" => bit(16), "AS" => "SecretState" };
    add_field(&mut doc, 1, radio);

    let fields = fields(doc);
    assert_eq!(fields[0].value.as_deref(), Some("SecretA\nSecretB"));
    let FieldKind::Choice { options, .. } = &fields[0].kind else {
        panic!("not a choice");
    };
    assert_eq!(options[0].export, "SecretA");
    let output = format!("{fields:?} {options:?}");
    assert!(!output.contains("Secret"), "{output}");
    assert!(output.contains("Choice { options: 2"), "{output}");
}
