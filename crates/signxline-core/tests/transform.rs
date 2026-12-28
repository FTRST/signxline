//! The transform mapping of form fields (Plan 1.4b Task 5; spec §7.2,
//! §7.3, D-0147).

use std::collections::BTreeMap;

use signxline_core::geometry::Rect;
use signxline_core::tabs::transform::{
    FieldRecord, FieldRecordKind, Fragment, RecipientRef, SenderLabel, SenderTab, TransformError,
    Transformed, fragment, map_fields, transform_recipient,
};
use signxline_core::tabs::{Placement, Tab, TabSwitches, TabType};

const BOUNDS: Rect = Rect {
    x: 72.0,
    y: 100.0,
    width: 120.0,
    height: 17.0,
};

fn text_kind() -> FieldRecordKind {
    FieldRecordKind::Text {
        multiline: false,
        max_length: None,
    }
}

/// A shown field on page 1 at [`BOUNDS`].
fn field(name: &str, kind: FieldRecordKind, value: Option<&str>) -> FieldRecord {
    FieldRecord {
        name: name.to_owned(),
        tooltip: None,
        kind,
        page: 1,
        bounds: BOUNDS,
        value: value.map(str::to_owned),
        default_value: None,
        read_only: false,
        required: false,
        hidden: false,
    }
}

fn text(name: &str, value: Option<&str>) -> FieldRecord {
    field(name, text_kind(), value)
}

fn map(fields: &[FieldRecord]) -> Result<Transformed, TransformError> {
    map_fields(1, fields, &BTreeMap::new(), 1, &TabSwitches::ON)
}

fn map_with(
    fields: &[FieldRecord],
    labels: Vec<(&str, SenderLabel)>,
) -> Result<Transformed, TransformError> {
    let labels = labels
        .into_iter()
        .map(|(l, s)| (l.to_owned(), s))
        .collect::<BTreeMap<_, _>>();
    map_fields(1, fields, &labels, 1, &TabSwitches::ON)
}

fn sender(tab_type: TabType, has_value: bool, list_values: &[&str]) -> SenderLabel {
    SenderLabel::One(SenderTab {
        tab_type,
        has_value,
        list_values: list_values.iter().map(|v| (*v).to_owned()).collect(),
    })
}

/// The path of an `Invalid` answer; anything else fails the test.
fn path(r: Result<Transformed, TransformError>) -> String {
    match r {
        Err(TransformError::Invalid { path }) => path,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

/// The one tab the fields make.
fn only_tab(r: Result<Transformed, TransformError>) -> Tab {
    let out = r.expect("transformed");
    assert_eq!(out.tabs.len(), 1, "{out:?}");
    out.tabs.into_iter().next().expect("one tab")
}

/// Three fields that make plain text tabs, so the field under test is the
/// fourth.
fn three_before(last: FieldRecord) -> Vec<FieldRecord> {
    vec![
        text("A", Some("a")),
        text("B", None),
        text("C", Some("c")),
        last,
    ]
}

fn fixed(x: i64, y: i64) -> Placement {
    Placement::Fixed {
        document_id: 1,
        page: 1,
        x,
        y,
    }
}

// -------------------------------------------------------------- fragments

#[test]
fn fragments() {
    let tab = |t, o| Fragment::Tab(t, o);
    let cases = [
        ("DocusignSignHere", tab(TabType::SignHere, false)),
        ("eSignSignHereOptional_1", tab(TabType::SignHere, true)),
        (
            "docusigninitialhereoptional",
            tab(TabType::InitialHere, true),
        ),
        ("Form.DocuSignDateSigned", tab(TabType::DateSigned, false)),
        ("MyeSignfullnameX", tab(TabType::FullName, false)),
        ("MyESIGNFullNameX", Fragment::None),
        ("esignDate", Fragment::None),
        ("DesignDate", Fragment::None),
        ("ResignNumber", Fragment::None),
        ("RedesignNumber", Fragment::None),
        ("DesignNote", Fragment::None),
        ("DocusignIgnoreTransform", Fragment::Ignore),
        ("DocusignZIP5DASH4", Fragment::Refused("zip")),
        ("eSignEnvelopeID", Fragment::Refused("envelopeId")),
        (
            "DocusignSignerAttachmentOptional",
            Fragment::Refused("signerAttachment"),
        ),
        ("Docusign", Fragment::None),
        ("SignHere", Fragment::None),
        ("Total", Fragment::None),
    ];
    for (name, want) in cases {
        assert_eq!(fragment(name), want, "{name}");
    }
}

/// Upper and lower case taking turns, from upper.
fn mixed(s: &str) -> String {
    s.chars()
        .enumerate()
        .map(|(i, c)| {
            if i % 2 == 0 {
                c.to_ascii_uppercase()
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect()
}

#[test]
fn every_fragment_any_case() {
    let tab = |t| Fragment::Tab(t, false);
    let table = [
        ("SignHere", tab(TabType::SignHere)),
        ("SignHereOptional", Fragment::Tab(TabType::SignHere, true)),
        ("InitialHere", tab(TabType::InitialHere)),
        (
            "InitialHereOptional",
            Fragment::Tab(TabType::InitialHere, true),
        ),
        ("DateSigned", tab(TabType::DateSigned)),
        ("FullName", tab(TabType::FullName)),
        ("FirstName", tab(TabType::FirstName)),
        ("LastName", tab(TabType::LastName)),
        ("EmailAddress", tab(TabType::EmailAddress)),
        ("Company", tab(TabType::Company)),
        ("Title", tab(TabType::Title)),
        ("Number", tab(TabType::Number)),
        ("Date", tab(TabType::Date)),
        ("Note", tab(TabType::Note)),
        ("List", tab(TabType::List)),
        ("Checkbox", tab(TabType::Checkbox)),
        ("Radio", tab(TabType::RadioGroup)),
        ("IgnoreTransform", Fragment::Ignore),
        ("EnvelopeID", Fragment::Refused("envelopeId")),
        ("SSN", Fragment::Refused("ssn")),
        ("ZIP5", Fragment::Refused("zip")),
        ("ZIP5DASH4", Fragment::Refused("zip")),
        ("Approve", Fragment::Refused("approve")),
        ("Decline", Fragment::Refused("decline")),
        ("View", Fragment::Refused("view")),
        ("SignerAttachment", Fragment::Refused("signerAttachment")),
        (
            "SignerAttachmentOptional",
            Fragment::Refused("signerAttachment"),
        ),
    ];
    for (text, want) in table {
        let forms = [
            text.to_ascii_lowercase(),
            text.to_ascii_uppercase(),
            mixed(text),
        ];
        for form in &forms {
            for prefix in ["docusign", "DOCUSIGN", "DoCuSiGn", "Docusign", "eSign"] {
                let name = format!("x{prefix}{form}y");
                assert_eq!(fragment(&name), want, "{name}");
            }
            for prefix in ["ESIGN", "esign"] {
                let name = format!("x{prefix}{form}y");
                assert_eq!(fragment(&name), Fragment::None, "{name}");
            }
        }
    }
}

// ----------------------------------------------------------------- fields

#[test]
fn data_fields() {
    let check = |on: &str, checked| FieldRecordKind::CheckBox {
        on_state: on.to_owned(),
        checked,
    };
    let choice = FieldRecordKind::Choice {
        options: [("a", "A"), ("b", "B"), ("c", "C")]
            .iter()
            .map(|(e, d)| ((*e).to_owned(), (*d).to_owned()))
            .collect(),
        combo: false,
        multi_select: true,
    };
    let mut hidden = text("Hidden", Some("h"));
    hidden.hidden = true;
    let fields = [
        text("Plain", Some("hello")),
        field("Agree", check("Yes", true), Some("Yes")),
        field("Agree2", check("Yes", false), Some("Off")),
        field("Pick", choice, Some("a\nc")),
        field("Sig", FieldRecordKind::Signature { signed: false }, None),
        field("Button", FieldRecordKind::PushButton, None),
        hidden,
    ];
    let out = map(&fields).expect("transformed");
    let got: Vec<(TabType, &str)> = out
        .tabs
        .iter()
        .map(|t| (t.tab_type, t.value.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (TabType::Text, "hello"),
            (TabType::Text, "Yes"),
            (TabType::Text, ""),
            (TabType::Text, "a\nc"),
            (TabType::Text, ""),
        ]
    );
    for tab in &out.tabs {
        assert_eq!(tab.placement, fixed(72, 100));
    }
    assert!(out.values_for_sender.is_empty());
}

#[test]
fn fragment_beats_kind() {
    let tab = only_tab(map(&[text("DocusignCheckbox", Some("Yes"))]));
    assert_eq!(tab.tab_type, TabType::Checkbox);
    assert_eq!(tab.props.selected, Some(false));
}

#[test]
fn radio_group() {
    let radio = |on: &str, checked, x| FieldRecord {
        bounds: Rect {
            x,
            y: 100.0,
            width: 14.6,
            height: 14.4,
        },
        ..field(
            "DocusignRadioColor",
            FieldRecordKind::Radio {
                on_state: on.to_owned(),
                checked,
            },
            None,
        )
    };
    let fields = [
        radio("r", false, 72.0),
        radio("g", true, 100.0),
        radio("b", false, 128.0),
    ];
    let tab = only_tab(map(&fields));
    assert_eq!(tab.tab_type, TabType::RadioGroup);
    assert_eq!(tab.props.group_name, "DocusignRadioColor");
    let radios: Vec<_> = tab
        .props
        .radios
        .iter()
        .map(|r| {
            (
                r.placement.clone(),
                r.width,
                r.height,
                r.value.as_str(),
                r.selected,
            )
        })
        .collect();
    assert_eq!(
        radios,
        [
            (fixed(72, 100), 15, 14, "r", false),
            (fixed(100, 100), 15, 14, "g", true),
            (fixed(128, 100), 15, 14, "b", false),
        ]
    );
}

#[test]
fn list_field() {
    let choice = FieldRecordKind::Choice {
        options: vec![
            ("s".to_owned(), "Small".to_owned()),
            ("m".to_owned(), "Medium".to_owned()),
        ],
        combo: true,
        multi_select: false,
    };
    let tab = only_tab(map(&[field("DocusignListSize", choice, Some("m"))]));
    assert_eq!(tab.tab_type, TabType::List);
    let items: Vec<_> = tab
        .props
        .list_items
        .iter()
        .map(|i| (i.text.as_str(), i.value.as_str(), i.selected))
        .collect();
    assert_eq!(items, [("Small", "s", false), ("Medium", "m", true)]);
    assert_eq!(tab.value, "m");
}

#[test]
fn properties() {
    let full = FieldRecord {
        tooltip: Some("Tip".to_owned()),
        read_only: true,
        required: true,
        default_value: Some("def".to_owned()),
        bounds: Rect {
            x: 72.4,
            y: 100.5,
            width: 150.5,
            height: 19.49,
        },
        ..field(
            "Field1",
            FieldRecordKind::Text {
                multiline: false,
                max_length: Some(5),
            },
            Some("cur"),
        )
    };
    let tab = only_tab(map(std::slice::from_ref(&full)));
    assert_eq!(tab.tab_type, TabType::Text);
    assert_eq!(tab.label, "Field1");
    assert_eq!(tab.props.name, "Tip");
    assert_eq!(tab.locked, Some(true));
    assert_eq!(tab.required, Some(true));
    assert_eq!(tab.props.max_length, Some(5));
    assert_eq!(tab.value, "cur");
    assert_eq!(tab.placement, fixed(72, 101));
    assert_eq!((tab.width, tab.height), (Some(151), Some(19)));

    let default_only = FieldRecord {
        value: None,
        ..full.clone()
    };
    assert_eq!(only_tab(map(&[default_only])).value, "def");

    let unnamed = FieldRecord {
        name: String::new(),
        ..full
    };
    assert_eq!(only_tab(map(&[unnamed])).label, "text");
}

// -------------------------------------------------------- label matching

#[test]
fn label_matching() {
    let labels = || vec![("Agreement", sender(TabType::Text, false, &[]))];
    let out = map_with(&[text("Agreement", Some("yes"))], labels()).expect("transformed");
    assert!(out.tabs.is_empty());
    assert_eq!(
        out.values_for_sender,
        [("Agreement".to_owned(), "yes".to_owned())]
    );
    assert_eq!(out.taken.iter().collect::<Vec<_>>(), ["Agreement"]);
    let out = map_with(&[text("Agreement", None)], labels()).expect("transformed");
    assert!(out.tabs.is_empty() && out.values_for_sender.is_empty());
    assert_eq!(out.taken.len(), 1);

    let out = map_with(&[text("agreement", Some("yes"))], labels()).expect("transformed");
    assert_eq!(out.tabs.len(), 1);
    assert_eq!(out.tabs[0].label, "agreement");
    assert!(out.values_for_sender.is_empty() && out.taken.is_empty());
}

#[test]
fn label_match_value_checked() {
    let run = |label: &str, tab: SenderLabel, value: Option<&str>| {
        map_with(&three_before(text(label, value)), vec![(label, tab)])
    };
    let values = |r: Result<Transformed, TransformError>| r.expect("transformed").values_for_sender;
    let pair = |l: &str, v: &str| vec![(l.to_owned(), v.to_owned())];

    let number = || sender(TabType::Number, false, &[]);
    assert_eq!(path(run("Total", number(), Some("abc"))), "fields[3].value");
    let out = run("Total", number(), Some("12")).expect("transformed");
    assert_eq!(out.values_for_sender, pair("Total", "12"));
    assert_eq!(out.tabs.len(), 3, "the matched field makes no tab");

    let email = sender(TabType::Email, false, &[]);
    assert_eq!(path(run("Mail", email, Some("a@b"))), "fields[3].value");

    let long = "x".repeat(4001);
    let text_tab = || sender(TabType::Text, false, &[]);
    assert_eq!(
        path(run("Long", text_tab(), Some(long.as_str()))),
        "fields[3].value"
    );
    let fits = "x".repeat(4000);
    assert_eq!(
        values(run("Long", text_tab(), Some(fits.as_str()))),
        pair("Long", &fits)
    );

    let list = || sender(TabType::List, false, &["s", "m"]);
    assert_eq!(values(run("Size", list(), Some("m"))), pair("Size", "m"));
    assert_eq!(path(run("Size", list(), Some("x"))), "fields[3].value");

    let out = run("Total", number(), None).expect("transformed");
    assert_eq!(out.tabs.len(), 3);
    assert!(out.values_for_sender.is_empty());
}

#[test]
fn label_match_unsettable_type_fails() {
    for t in [
        TabType::SignHere,
        TabType::DateSigned,
        TabType::Company,
        TabType::Numerical,
        TabType::Checkbox,
    ] {
        for value in [Some("x"), None] {
            let r = map_with(&[text("L", value)], vec![("L", sender(t, false, &[]))]);
            assert_eq!(path(r), "fields[0]", "{t:?} {value:?}");
        }
    }
}

#[test]
fn label_match_two_tabs_fail() {
    let r = map_with(
        &[text("Agreement", Some("yes"))],
        vec![("Agreement", SenderLabel::Several)],
    );
    assert_eq!(path(r), "fields[0]");
}

#[test]
fn label_match_sender_value_wins() {
    let r = map_with(
        &[text("Total", Some("abc"))],
        vec![("Total", sender(TabType::Number, true, &[]))],
    );
    let out = r.expect("transformed");
    assert!(out.tabs.is_empty());
    assert!(out.values_for_sender.is_empty());
}

#[test]
fn number_value_checked() {
    let r = map(&three_before(text("DocusignNumber", Some("abc"))));
    assert_eq!(path(r), "fields[3].value");
}

#[test]
fn refused_and_ignored_fields() {
    let r = map(&[text("A", None), text("DocusignSSN", None)]);
    assert_eq!(r, Err(TransformError::Refused { tab_type: "ssn" }));
    let out = map(&[text("DocusignIgnoreTransform", Some("v"))]).expect("transformed");
    assert!(out.tabs.is_empty());
}

#[test]
fn ignored_field_passes_no_value_to_sender() {
    let name = "DocusignIgnoreTransform";
    let r = map_with(
        &[text(name, Some("v"))],
        vec![(name, sender(TabType::Text, false, &[]))],
    );
    let out = r.expect("transformed");
    assert!(out.tabs.is_empty());
    assert!(out.values_for_sender.is_empty());
}

#[test]
fn signed_signature_field_fails() {
    let signed = FieldRecordKind::Signature { signed: true };
    let r = map(&[text("A", None), field("Sig", signed.clone(), None)]);
    assert_eq!(path(r), "fields[1]");
    let mut hidden = field("Sig", signed, None);
    hidden.hidden = true;
    assert_eq!(path(map(&[hidden])), "fields[0]");
}

#[test]
fn transform_error_debug_hides_names() {
    let r = map(&[text("DocusignNumberMARKER-16", Some("abc"))]);
    let err = r.expect_err("not a number");
    let TransformError::Invalid { path } = &err else {
        panic!("expected Invalid, got {err:?}");
    };
    assert!(!path.contains("MARKER-16"));
    assert!(!format!("{err:?}").contains("MARKER-16"));
    assert!(!err.to_string().contains("MARKER-16"));
}

// -------------------------------------------------------------- recipient

#[test]
fn recipient_choice() {
    let signer = |id, order| RecipientRef {
        recipient_id: id,
        signer: true,
        routing_order: order,
    };
    let copy = |id| RecipientRef {
        recipient_id: id,
        signer: false,
        routing_order: 1,
    };
    assert_eq!(
        transform_recipient(None, &[signer(1, 1), signer(2, 1)]),
        Ok(1)
    );
    assert_eq!(
        transform_recipient(None, &[copy(1), signer(3, 1), signer(2, 2)]),
        Ok(3)
    );
    assert_eq!(
        transform_recipient(None, &[signer(5, 2), signer(4, 2)]),
        Ok(4)
    );
    assert_eq!(
        transform_recipient(Some(2), &[signer(1, 1), signer(2, 1)]),
        Ok(2)
    );
    assert_eq!(
        transform_recipient(Some(7), &[signer(1, 1)]),
        Err(TransformError::NotASigner)
    );
    assert_eq!(
        transform_recipient(Some(7), &[signer(1, 1), copy(7)]),
        Err(TransformError::NotASigner)
    );
    assert_eq!(
        transform_recipient(None, &[copy(1)]),
        Err(TransformError::NotASigner)
    );
}

// ------------------------------------------------------------------ Debug

#[test]
fn field_record_debug_hides_text() {
    let mut f = field(
        "MARKER-1",
        FieldRecordKind::Choice {
            options: vec![("MARKER-2".to_owned(), "MARKER-3".to_owned())],
            combo: false,
            multi_select: false,
        },
        Some("MARKER-4"),
    );
    f.tooltip = Some("MARKER-7".to_owned());
    f.default_value = Some("MARKER-8".to_owned());
    let shown = format!("{f:?}");
    assert!(!shown.contains("MARKER"), "{shown}");

    for kind in [
        FieldRecordKind::CheckBox {
            on_state: "MARKER-9".to_owned(),
            checked: true,
        },
        FieldRecordKind::Radio {
            on_state: "MARKER-9".to_owned(),
            checked: false,
        },
    ] {
        let shown = format!("{kind:?}");
        assert!(!shown.contains("MARKER"), "{shown}");
    }
}

#[test]
fn transformed_debug_hides_values() {
    let mut out = map(&[text("MARKER-5", Some("MARKER-5"))]).expect("transformed");
    out.values_for_sender
        .push(("MARKER-5".to_owned(), "MARKER-5".to_owned()));
    out.taken.insert("MARKER-5".to_owned());
    let shown = format!("{out:?}");
    assert!(!shown.contains("MARKER-5"), "{shown}");
}

#[test]
fn sender_tab_debug_hides_values() {
    let label = sender(TabType::List, false, &["MARKER-6"]);
    let SenderLabel::One(tab) = &label else {
        panic!("one tab");
    };
    for shown in [format!("{tab:?}"), format!("{label:?}")] {
        assert!(!shown.contains("MARKER-6"), "{shown}");
    }
}

/// Every text of a field a tab is made of, or a sender's tab takes, is
/// looked at for U+0000; a field that makes no tab is not.
#[test]
fn nul_in_a_field_fails() {
    let nul = || "a\0b".to_owned();
    let mut tooltip = text("x", None);
    tooltip.tooltip = Some(nul());
    let mut default = text("x", None);
    default.default_value = Some(nul());
    let radio = FieldRecordKind::Radio {
        on_state: nul(),
        checked: false,
    };
    let choice = |option: (String, String)| FieldRecordKind::Choice {
        options: vec![option],
        combo: true,
        multi_select: false,
    };
    let fields = [
        text("a\0b", None),
        text("x", Some("a\0b")),
        tooltip,
        default,
        field("x_DocusignRadio", radio, None),
        field("x", choice((nul(), String::new())), None),
        field("x", choice((String::new(), nul())), None),
    ];
    for f in &fields {
        assert_eq!(path(map(std::slice::from_ref(f))), "fields[0]", "{f:?}");
    }
    let taken = map_with(
        &fields[1..2],
        vec![("x", sender(TabType::Text, false, &[]))],
    );
    assert_eq!(path(taken), "fields[0]");
    let mut hidden = text("a\0b", None);
    hidden.hidden = true;
    assert!(map(&[hidden]).unwrap().tabs.is_empty());
}

/// A widget without a size makes no tab, unless its field is required or
/// asks for a tab type.
#[test]
fn widget_without_size() {
    let mut plain = text("x", Some("v"));
    plain.bounds.width = 0.4;
    assert!(map(std::slice::from_ref(&plain)).unwrap().tabs.is_empty());
    let mut required = plain.clone();
    required.required = true;
    let mut typed = plain;
    typed.name = "x_DocusignSignHere".to_owned();
    for f in [required, typed] {
        assert_eq!(path(map(&[f])), "fields[0].width");
    }
}

/// Only what would make a tab of its type fails.
#[test]
fn a_switched_off_type_fails() {
    let off = TabSwitches {
        text: false,
        ..TabSwitches::ON
    };
    let map =
        |fields: &[FieldRecord], labels: &BTreeMap<_, _>| map_fields(1, fields, labels, 1, &off);
    let none = BTreeMap::new();
    let tab_type = TabType::Text;
    let failed = Err(TransformError::SwitchedOff { tab_type });
    assert_eq!(map(&[text("A", None)], &none), failed);
    let ignored = text("DocusignIgnoreTransform", None);
    assert!(map(&[ignored], &none).is_ok());
    let labels = BTreeMap::from([("A".to_owned(), sender(TabType::Text, false, &[]))]);
    assert!(map(&[text("A", Some("v"))], &labels).is_ok());
}
