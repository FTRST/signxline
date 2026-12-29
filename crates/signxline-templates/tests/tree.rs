//! The signing app's reflow tree (Plan 2.4, spec §6).
use serde_json::json;
use signxline_templates::*;

mod support;
use support::every_node;

#[test]
fn every_block_mark_and_spot() {
    let f = every_node();
    let tree = reflow_tree(&f, |s| Some(json!({ "field": format!("field-{}", s.id) }))).unwrap();
    let p = |t: &str| json!({"type":"paragraph","content":[{"text":t}]});
    let fields: Vec<_> = [
        "sign", "initial", "date", "name", "title", "company", "email", "text", "number",
        "checkbox",
    ]
    .iter()
    .map(|k| json!({"field": format!("field-s_{k}")}))
    .collect();
    assert_eq!(
        tree,
        json!([
            {"type":"heading","level":1,"content":[{"text":"One"}]},
            {"type":"heading","level":2,"align":"center","content":[{"text":"Two"}]},
            {"type":"heading","level":3,"align":"right","content":[{"text":"Three"}]},
            {"type":"paragraph","align":"left","content":[
                {"text":"b","marks":["bold"]},{"text":"i","marks":["italic"]},
                {"text":"u","marks":["underline"]},{"text":"all","marks":["bold","italic","underline"]},
                {"break":true},{"text":"after"}
            ]},
            {"type":"paragraph","content":fields},
            {"type":"bulletList","content":[{"type":"listItem","content":[p("x")]}]},
            {"type":"orderedList","start":3,"style":"a","content":[{"type":"listItem","content":[p("y")]}]},
            {"type":"orderedList","content":[{"type":"listItem","content":[p("z")]}]},
            {"type":"table","content":[
                {"type":"tableRow","content":[{"type":"tableHeader","content":[p("h")]}]},
                {"type":"tableRow","content":[{"type":"tableCell","content":[p("c")]}]}
            ]},
            p("kept"),
            {"type":"horizontalRule"},
            {"type":"paragraph","content":[]}
        ])
    );
    // Text stays text: markup in it is a string for the app, never parsed.
    let mut f = every_node();
    f.body = vec![Block::Paragraph {
        attrs: Default::default(),
        content: vec![FilledInline::Text {
            text: "<b>x</b>".into(),
            marks: vec![],
        }],
    }];
    assert_eq!(
        reflow_tree(&f, |_| None).unwrap(),
        json!([{"type":"paragraph","content":[{"text":"<b>x</b>"}]}])
    );
}

#[test]
fn spot_without_field_shows_pages() {
    let f = every_node();
    assert!(
        reflow_tree(&f, |s| {
            (s.kind != SpotKind::Number).then(|| json!({ "field": s.id }))
        })
        .is_none()
    );
}
