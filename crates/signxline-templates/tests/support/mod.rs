//! Fixtures shared by the reflow tests.
use serde_json::json;
use signxline_templates::*;

/// A document with every block, mark and spot kind, from the stored JSON
/// form, as a template-made envelope keeps it.
pub fn every_node() -> Filled {
    let spots: Vec<_> = [
        "sign", "initial", "date", "name", "title", "company", "email", "text", "number",
        "checkbox",
    ]
    .iter()
    .map(|k| json!({"type":"spot","attrs":{"id":format!("s_{k}"),"role":"b","kind":k,"label":format!("L {k}"),"required":null,"width":null}}))
    .collect();
    let p = |t: &str| json!({"type":"paragraph","attrs":{"textAlign":null},"content":[{"type":"text","text":t,"marks":[]}]});
    serde_json::from_value(json!({
        "version": 1, "title": "T", "language": "en", "page": {"size":"letter","margin":72.0,"font":"serif","fontSize":11.0},
        "footer": {"pageNumbers": true}, "roles": [{"id":"a","name":"Buyer"},{"id":"b","name":"Seller"}],
        "body": [
            {"type":"heading","attrs":{"level":1,"textAlign":null},"content":[{"type":"text","text":"One","marks":[]}]},
            {"type":"heading","attrs":{"level":2,"textAlign":"center"},"content":[{"type":"text","text":"Two","marks":[]}]},
            {"type":"heading","attrs":{"level":3,"textAlign":"right"},"content":[{"type":"text","text":"Three","marks":[]}]},
            {"type":"paragraph","attrs":{"textAlign":"left"},"content":[
                {"type":"text","text":"b","marks":[{"type":"bold"}]},
                {"type":"text","text":"i","marks":[{"type":"italic"}]},
                {"type":"text","text":"u","marks":[{"type":"underline"}]},
                {"type":"text","text":"all","marks":[{"type":"underline"},{"type":"bold"},{"type":"italic"},{"type":"bold"}]},
                {"type":"hardBreak"},
                {"type":"text","text":"after","marks":[]}
            ]},
            {"type":"paragraph","attrs":{"textAlign":null},"content":spots},
            {"type":"bulletList","content":[{"type":"listItem","content":[p("x")]}]},
            {"type":"orderedList","attrs":{"start":3,"type":"a"},"content":[{"type":"listItem","content":[p("y")]}]},
            {"type":"orderedList","attrs":{"start":null,"type":null},"content":[{"type":"listItem","content":[p("z")]}]},
            {"type":"table","content":[
                {"type":"tableRow","content":[{"type":"tableHeader","attrs":{"colwidth":[100]},"content":[p("h")]}]},
                {"type":"tableRow","content":[{"type":"tableCell","attrs":{"colwidth":null},"content":[p("c")]}]}
            ]},
            {"type":"keepTogether","content":[p("kept")]},
            {"type":"pageBreak"},
            {"type":"horizontalRule"},
            {"type":"paragraph","attrs":{"textAlign":null},"content":[]}
        ]
    }))
    .unwrap()
}
