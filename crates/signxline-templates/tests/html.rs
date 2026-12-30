//! The resolved document as reflowed HTML (Plan 2.4, spec §2.1 and §5).
use serde_json::json;
use signxline_templates::*;

mod support;
use support::every_node;

#[test]
fn every_block_mark_and_spot() {
    let spots: String = [
        "sign", "initial", "date", "name", "title", "company", "email", "text", "number",
        "checkbox",
    ]
    .iter()
    .map(|k| format!("<span data-ds-type=\"{k}\" data-ds-role=\"Seller\" data-tab-label=\"s_{k}\">L {k}</span>"))
    .collect();
    let expected = format!(
        "<div lang=\"en\"><h1>One</h1><h2 style=\"text-align: center\">Two</h2>\
         <h3 style=\"text-align: right\">Three</h3>\
         <p style=\"text-align: left\"><b>b</b><i>i</i><u>u</u><b><i><u>all</u></i></b><br>after</p>\
         <p>{spots}</p><ul><li><p>x</p></li></ul><ol start=\"3\" type=\"a\"><li><p>y</p></li></ol>\
         <ol><li><p>z</p></li></ol>\
         <table><tr><th><p>h</p></th></tr><tr><td><p>c</p></td></tr></table><p>kept</p><hr><p></p></div>"
    );
    let f = every_node();
    assert_eq!(html(&f).unwrap(), expected);
    // The same document gives the same bytes.
    assert_eq!(html(&f).unwrap(), html(&every_node()).unwrap());
}

#[test]
fn text_labels_and_names_escaped() {
    let mut f = every_node();
    let bad = "<script>&\"'</script>";
    let out = "&lt;script&gt;&amp;&quot;&#39;&lt;/script&gt;";
    f.language = bad.into();
    f.roles[1].name = bad.into();
    f.body = vec![Block::Paragraph {
        attrs: Default::default(),
        content: vec![
            FilledInline::Text {
                text: bad.into(),
                marks: vec![],
            },
            FilledInline::Spot {
                attrs: Spot {
                    id: bad.into(),
                    role: "b".into(),
                    kind: SpotKind::Text,
                    label: Some(bad.into()),
                    required: None,
                    width: None,
                },
            },
        ],
    }];
    assert_eq!(
        html(&f).unwrap(),
        format!(
            "<div lang=\"{out}\"><p>{out}<span data-ds-type=\"text\" data-ds-role=\"{out}\" \
             data-tab-label=\"{out}\">{out}</span></p></div>"
        )
    );
    // A spot whose role isn't listed is named by its ID, still escaped.
    if let Block::Paragraph { content, .. } = &mut f.body[0]
        && let FilledInline::Spot { attrs } = &mut content[1]
    {
        attrs.role = "<x>".into();
        attrs.label = None;
    }
    assert!(html(&f).unwrap().contains("data-ds-role=\"&lt;x&gt;\""));
    assert!(html(&f).unwrap().contains("\"></span>"));
}

#[test]
fn malformed_document_refused() {
    for bad in [
        json!({"type":"heading","attrs":{"level":4,"textAlign":null},"content":[]}),
        json!({"type":"heading","attrs":{"level":0,"textAlign":null},"content":[]}),
        json!({"type":"orderedList","attrs":{"start":null,"type":"\"><script>"},"content":[]}),
        json!({"type":"listItem","content":[{"type":"heading","attrs":{"level":9,"textAlign":null},"content":[]}]}),
    ] {
        let mut f = every_node();
        f.body = vec![serde_json::from_value(bad.clone()).unwrap()];
        assert!(matches!(html(&f), Err(RenderError::Invalid)), "{bad}");
        assert!(
            reflow_tree(&f, |s| Some(serde_json::json!({ "field": s.id }))).is_none(),
            "{bad}"
        );
    }
}

#[test]
fn number_spot_only_in_the_resolved_document() {
    let mut v: serde_json::Value = serde_json::from_str(include_str!("files/base.json")).unwrap();
    v["body"]["content"][0]["content"][0]["attrs"]["kind"] = json!("number");
    assert!(schema_check(&v).is_err());
    assert!(parse(v.to_string().as_bytes()).is_err());
    // The resolved document lays it out as a number tab.
    let mut f = every_node();
    f.body = vec![Block::Paragraph {
        attrs: Default::default(),
        content: vec![FilledInline::Spot {
            attrs: Spot {
                id: "n".into(),
                role: "b".into(),
                kind: SpotKind::Number,
                label: Some("Amount".into()),
                required: Some(false),
                width: Some(80),
            },
        }],
    }];
    let r = render(
        &f,
        &signxline_fonts::Fonts::load(None).unwrap(),
        time::OffsetDateTime::UNIX_EPOCH,
    )
    .unwrap();
    assert_eq!(r.spots.len(), 1);
    assert_eq!((r.spots[0].kind, r.spots[0].width), (SpotKind::Number, 80));
    let wire = r.tabs_json("1");
    let tab = &wire["b"]["numberTabs"][0];
    assert_eq!(
        (
            &tab["tabLabel"],
            &tab["tooltip"],
            &tab["required"],
            &tab["width"]
        ),
        (&json!("n"), &json!("Amount"), &json!("false"), &json!("80"))
    );
}

#[test]
fn preview_names_its_settings_and_escapes_them() {
    let mut f = every_node();
    f.title = "<T&C>".into();
    let body = html(&f).unwrap();
    let settings = PreviewSettings {
        max_screen_width: Some(640),
        toggle: false,
        header_label: Some("Read \"this\" <b>"),
    };
    assert_eq!(
        preview(&f, &settings).unwrap(),
        format!(
            "<section data-max-screen-width=\"640\" data-show-mobile-optimized-toggle=\"false\">\
             <header>Read &quot;this&quot; &lt;b&gt;</header><h1>&lt;T&amp;C&gt;</h1>{body}</section>"
        )
    );
    let bare = PreviewSettings {
        toggle: true,
        ..Default::default()
    };
    assert_eq!(
        preview(&f, &bare).unwrap(),
        format!(
            "<section data-show-mobile-optimized-toggle=\"true\"><h1>&lt;T&amp;C&gt;</h1>{body}</section>"
        )
    );
}
