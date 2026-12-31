use serde::{Serialize, Serializer};
use serde_json::Value;
use signxline_fonts::Fonts;
use signxline_templates::*;
use std::{collections::BTreeMap, fs};
use time::OffsetDateTime;

const NOTICE: &str = "This template is not legal advice. Laws differ from place to place, so have a lawyer check it before you rely on it.";

fn library() -> BTreeMap<String, Template> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir("../../templates").unwrap() {
        let path = entry.unwrap().path();
        if let Some(name) = path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .strip_suffix(".sxl.json")
        {
            let t = parse(&fs::read(&path).unwrap()).unwrap_or_else(|e| panic!("{name}: {e:?}"));
            files.insert(name.to_owned(), t);
        }
    }
    assert!(files.len() >= 8, "found {} templates", files.len());
    files
}

fn values(name: &str) -> Values {
    serde_json::from_slice(&fs::read(format!("tests/files/library/{name}.json")).unwrap()).unwrap()
}

// Value maps lose the source order. Restore the library's field order at
// every level before letting serde_json handle indentation and escaping.
struct LibraryOrder<'a>(&'a Value);

impl Serialize for LibraryOrder<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Object(map) => {
                let order: &[&str] = if map.contains_key("version") {
                    &[
                        "format",
                        "version",
                        "title",
                        "language",
                        "page",
                        "roles",
                        "variables",
                        "notice",
                        "body",
                    ]
                } else if map.contains_key("help") {
                    &[
                        "id", "label", "help", "type", "format", "required", "options",
                    ]
                } else if map.contains_key("type") {
                    &["type", "attrs", "text", "content"]
                } else {
                    // Role, page and spot attributes are alphabetical.
                    &[]
                };
                let mut fields: Vec<_> = map.iter().collect();
                fields.sort_by_key(|(key, _)| {
                    (
                        order.iter().position(|k| k == key).unwrap_or(order.len()),
                        *key,
                    )
                });
                serializer.collect_map(fields.into_iter().map(|(k, v)| (k, LibraryOrder(v))))
            }
            Value::Array(items) => serializer.collect_seq(items.iter().map(LibraryOrder)),
            value => value.serialize(serializer),
        }
    }
}

#[test]
fn every_template_is_canonical() {
    for (name, t) in library() {
        let text = fs::read_to_string(format!("../../templates/{name}.sxl.json")).unwrap();
        let written: Value = serde_json::from_slice(&t.to_json()).unwrap();
        let pretty = serde_json::to_string_pretty(&LibraryOrder(&written)).unwrap();
        assert_eq!(text, format!("{pretty}\n"), "{name}");
        assert_eq!(t.page().size, PageSize::Letter);
        assert_eq!(t.language(), "en-US");
    }
}

#[test]
fn every_notice_says_it() {
    for (name, t) in library() {
        let check = t.notice().unwrap().strip_prefix(NOTICE).unwrap();
        assert!(!check.trim().is_empty(), "{name}");
    }
}

fn nodes<'a>(node: &'a Value, kind: &str, found: &mut Vec<&'a Value>) {
    if node["type"] == kind {
        found.push(&node["attrs"]);
    }
    if let Some(children) = node["content"].as_array() {
        for child in children {
            nodes(child, kind, found);
        }
    }
}

#[test]
fn every_blank_and_role_is_used() {
    for (name, t) in library() {
        let doc: Value = serde_json::from_slice(&t.to_json()).unwrap();
        let mut examples = Values::new();
        let mut blanks = vec![];
        nodes(&doc["body"], "variable", &mut blanks);
        for v in t.variables() {
            assert!(v.required && v.default.is_none(), "{name}: {}", v.id);
            let (_, example) = v.help.as_deref().unwrap().split_once("Example: ").unwrap();
            assert!(!example.trim().is_empty(), "{name}: {}", v.id);
            examples.insert(v.id.clone(), example.to_owned());
            assert!(blanks.iter().any(|b| b["id"] == v.id), "{name}: {}", v.id);
        }
        t.fill(&examples)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(t.roles().len(), 2);
        let mut spots = vec![];
        nodes(&doc["body"], "spot", &mut spots);
        for r in t.roles() {
            assert!(spots.iter().any(|s| s["role"] == r.id));
            assert!(blanks.iter().any(|b| b["id"] == r.id));
        }
    }
}

fn individual(id: &str) -> bool {
    matches!(
        id,
        "seller" | "buyer" | "person" | "candidate" | "contractor"
    )
}

#[test]
fn every_role_signs_in_one_block() {
    for (name, t) in library() {
        let doc: Value = serde_json::from_slice(&t.to_json()).unwrap();
        let mut blocks = vec![];
        for block in doc["body"]["content"].as_array().unwrap() {
            let mut spots = vec![];
            nodes(block, "spot", &mut spots);
            if !spots.is_empty() {
                assert_eq!(block["type"], "keepTogether", "{name}");
                blocks.push(spots);
            }
        }
        assert_eq!(blocks.len(), 1, "{name}");
        for r in t.roles() {
            let mut kinds = vec![];
            for s in blocks[0].iter().filter(|s| s["role"] == r.id) {
                kinds.push(s["kind"].as_str().unwrap());
                if s["kind"] == "checkbox" {
                    assert_eq!(s["required"], false);
                    assert!(s["label"].as_str().unwrap().contains("commercial"));
                }
            }
            let mut expected = vec!["sign", "date"];
            if !individual(&r.id) {
                expected.extend(["name", "title"]);
            }
            if name == "media-release" && r.id == "person" {
                expected.push("checkbox");
            }
            expected.sort();
            kinds.sort();
            assert_eq!(kinds, expected, "{name}: {}", r.name);
        }
    }
}

fn compact(s: &str) -> String {
    s.split_whitespace().collect()
}

/// A date as the pages show it, anything else as it is.
fn printed(value: &str) -> String {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let parts: Vec<_> = value.split('-').map(str::parse::<usize>).collect();
    match parts[..] {
        [Ok(year), Ok(month @ 1..=12), Ok(day)] => {
            format!("{} {day}, {year}", MONTHS[month - 1])
        }
        _ => value.to_owned(),
    }
}

fn check_pages(long: bool) {
    let fonts = Fonts::load(None).unwrap();
    for (name, t) in library() {
        let mut inputs = values(&name);
        if long {
            for r in t.roles() {
                let n = if individual(&r.id) { 60 } else { 80 };
                inputs.insert(r.id.clone(), format!("{:M<width$}", r.name, width = n));
            }
        }
        let mut filled = t.fill(&inputs).unwrap();
        for size in [PageSize::Letter, PageSize::A4] {
            filled.page.size = size;
            let out = render(&filled, &fonts, OffsetDateTime::UNIX_EPOCH).unwrap();
            assert!((1..=3).contains(&out.pages), "{name}");
            for (i, s) in out.spots.iter().enumerate() {
                assert_eq!(s.page, out.spots[0].page, "{name}");
                for other in &out.spots[..i] {
                    assert!(
                        s.x + s.width <= other.x
                            || other.x + other.width <= s.x
                            || s.y + s.height <= other.y
                            || other.y + other.height <= s.y,
                        "{name}"
                    );
                }
            }
            let pdf = lopdf::Document::load_mem(&out.pdf).unwrap();
            let text = compact(
                &pdf.extract_text(&(1..=out.pages).collect::<Vec<_>>())
                    .unwrap(),
            );
            for (id, value) in &inputs {
                let count = if t.roles().iter().any(|r| r.id == *id) {
                    2
                } else {
                    1
                };
                let value = &printed(value);
                assert!(
                    text.matches(&compact(value)).count() >= count,
                    "{name} {size:?}: {value} in {text}"
                );
            }
        }
    }
}

#[test]
fn each_renders_on_both_sizes() {
    check_pages(false)
}
#[test]
fn long_names_fit() {
    check_pages(true)
}

#[test]
fn an_empty_blank_is_named() {
    for (name, t) in library() {
        for v in t.variables() {
            let mut input = values(&name);
            input.insert(v.id.clone(), String::new());
            let err = t.fill(&input).unwrap_err();
            assert_eq!(err.first.len(), 1);
            let problem = &err.first[0];
            assert_eq!(problem.code, Code::Missing);
            let field = t
                .variables()
                .iter()
                .find(|b| b.id == problem.place)
                .unwrap();
            assert_eq!(field.label, v.label);
            let draft = t.preview(&input).unwrap();
            let label = format!("[{}]", v.label);
            assert!(draft.body.iter().any(|block| {
                matches!(block, Block::Paragraph { content, .. } if content.iter().any(
                    |item| matches!(item, FilledInline::Text { text, .. } if text.contains(&label))
                ))
            }), "{name}: {label}");
        }
    }
}

#[test]
fn the_index_is_complete() {
    let files = library();
    let index = fs::read_to_string("../../templates/README.md").unwrap();
    assert!(index.contains(NOTICE));
    let mut listed = BTreeMap::new();
    for section in index.split("\n## ").skip(1) {
        let (link, body) = section.split_once('\n').unwrap();
        let name = link
            .strip_prefix('[')
            .unwrap()
            .split_once(".sxl.json]")
            .unwrap()
            .0;
        assert_eq!(link, format!("[{name}.sxl.json]({name}.sxl.json)"));
        assert!(listed.insert(name.to_owned(), body).is_none());
    }
    assert!(files.keys().eq(listed.keys()));
    for (name, t) in files {
        let mut lines = listed[&name]
            .lines()
            .filter_map(|line| line.strip_prefix("Roles: "));
        let roles = lines.next().unwrap().strip_suffix('.').unwrap();
        assert!(lines.next().is_none(), "{name}: duplicate roles list");
        let expected: Vec<_> = t.roles().iter().map(|r| r.name.as_str()).collect();
        assert_eq!(roles.split(", ").collect::<Vec<_>>(), expected, "{name}");
        for v in t.variables() {
            assert!(listed[&name].contains(&format!("`{}`", v.id)));
        }
    }
}
