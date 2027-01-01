use serde_json::{Value, json};
use signxline_templates::parse;

fn base() -> Value {
    serde_json::from_str(include_str!("files/base.json")).unwrap()
}

#[test]
fn rules() {
    for (path, value, code) in [
        ("/version", json!(2), "newer"),
        ("/title", json!(""), "invalid"),
        ("/language", json!("en_US"), "invalid"),
        ("/page", json!({"size":"letter","margin":35}), "invalid"),
        ("/roles/0/id", json!("A"), "invalid"),
        ("/variables/0/type", json!("choice"), "invalid"),
        ("/variables/0/label", json!("x".repeat(201)), "invalid"),
        ("/body/content/0/attrs", json!({"unknown":null}), "unknown"),
        (
            "/body/content/0/content/0/attrs/role",
            json!("missing"),
            "reference",
        ),
        (
            "/body/content/0/content/1/attrs/id",
            json!("missing"),
            "reference",
        ),
        (
            "/body/content/0/content/0/attrs/width",
            json!(100),
            "invalid",
        ),
        (
            "/body/content/0/content/1/marks",
            json!([{"type":"bold"},{"type":"bold"}]),
            "invalid",
        ),
        (
            "/body/content/0/content/1",
            base()["body"]["content"][0]["content"][0].clone(),
            "duplicate",
        ),
        ("/body/content", json!([]), "invalid"),
        ("/title", json!("a\u{2800}"), "invalid"),
    ] {
        let mut v = base();
        let (parent, key) = path.rsplit_once('/').unwrap();
        if let Some(slot) = v.pointer_mut(path) {
            *slot = value
        } else {
            v.pointer_mut(parent).unwrap()[key] = value
        }
        let e = parse(v.to_string().as_bytes()).unwrap_err();
        assert!(
            e.first.iter().any(|p| (p.place.starts_with(path)
                || (path == "/variables/0/type" && p.place == "/variables/0/options"))
                && p.code.as_str() == code),
            "{path} {e:?}"
        );
    }
}

#[test]
fn bounds() {
    for (s, code) in [
        (r#"{"a":1,"\u0061":2}"#.into(), "duplicate"),
        ("[".repeat(33), "limit"),
        (" ".repeat(2097153), "limit"),
    ] {
        assert_eq!(
            parse(s.as_bytes()).unwrap_err().first[0].code.as_str(),
            code
        )
    }
    let mut v = base();
    v["body"]["content"] = json!(vec![json!({"type":"paragraph"}); 20000]);
    assert_eq!(
        parse(v.to_string().as_bytes()).unwrap_err().first[0]
            .code
            .as_str(),
        "limit"
    );
    v["body"]["content"].as_array_mut().unwrap().pop();
    parse(v.to_string().as_bytes()).unwrap();
    v["body"]["content"] = json!(vec![json!({"type":"bad"}); 101]);
    let e = parse(v.to_string().as_bytes()).unwrap_err();
    assert_eq!((e.first.len(), e.more), (100, 1));
}

#[test]
fn tables() {
    let mut v = base();
    let p = &v["body"]["content"][0];
    let cell = json!({"type":"tableHeader","content":[p],"attrs":{"colwidth":[2]}});
    let row = json!({"type":"tableRow","content":[cell]});
    let mut t = json!({"type":"table","content":[row,row]});
    for (change, ok) in [
        ("", false),
        ("ordinary", false),
        ("unique", true),
        ("conflict", false),
        ("nested", false),
    ] {
        let rows = &mut t["content"];
        match change {
            "ordinary" => rows[0]["content"][0]["type"] = json!("tableCell"),
            "unique" => rows[1]["content"][0]["content"] = json!([{"type":"paragraph"}]),
            "conflict" => rows[1]["content"][0]["attrs"]["colwidth"] = json!([1]),
            "nested" => {
                rows[1]["content"][0] = json!({"type":"tableCell","content":[{"type":"bulletList","content":[{"type":"listItem","content":[{"type":"paragraph"},v["body"]["content"][0]]}]}]})
            }
            _ => (),
        }
        v["body"]["content"][0] = t.clone();
        assert_eq!(parse(v.to_string().as_bytes()).is_ok(), ok, "{change}");
    }
}

#[test]
fn roundtrip() {
    let mut v = base();
    v["body"]["content"][0]["attrs"] = json!({"textAlign":null});
    for s in [
        v.to_string(),
        include_str!("../../../docs/template-format/example.sxl.json").into(),
    ] {
        let t = parse(s.as_bytes()).unwrap();
        let b = t.to_json();
        assert_eq!(b, t.to_json());
        assert_eq!(parse(&b).unwrap(), t);
    }
}

#[test]
fn first_hundred_follow_input_order() {
    let mut file = String::from("{");
    for i in (0..101).rev() {
        file.push_str(&format!(r#""extra{i}":0,"#))
    }
    file.push_str(&include_str!("files/base.json")[1..]);
    let e = parse(file.as_bytes()).unwrap_err();
    assert_eq!(e.first[0].place, "/extra100");
    assert_eq!(e.first[99].place, "/extra1");
    assert_eq!(e.more, 1);
}

#[test]
fn spot_and_list_limits() {
    let mut v = base();
    let mut list = json!({"type":"paragraph"});
    for n in 1..=7 {
        list = json!({"type":"bulletList","content":[{"type":"listItem","content":[{"type":"paragraph"},list]}]});
        v["body"]["content"][0] = list.clone();
        assert_eq!(parse(v.to_string().as_bytes()).is_ok(), n <= 6);
    }
    let mut v = base();
    for n in [1000, 1001] {
        v["body"]["content"][0]["content"]=json!((0..n).map(|i|json!({"type":"spot","attrs":{"id":format!("s{i}"),"role":"r","kind":"sign"}})).collect::<Vec<_>>());
        assert_eq!(parse(v.to_string().as_bytes()).is_ok(), n == 1000);
    }
}

#[test]
fn exact_file_limit_and_escaped_pointer() {
    let mut bytes = include_bytes!("files/base.json").to_vec();
    bytes.resize(2 * 1024 * 1024, b' ');
    parse(&bytes).unwrap();
    let mut v = base();
    v["page"]["a/b~c"] = json!(0);
    assert_eq!(
        parse(v.to_string().as_bytes()).unwrap_err().first[0].place,
        "/page/a~1b~0c"
    );
}

#[test]
fn references_settings_and_sources() {
    let mut v = base();
    v["language"] = json!("de-DE");
    v["variables"][0] = json!({"type":"date","id":"v","label":"Datum","format":"D MMMM YYYY"});
    assert!(parse(v.to_string().as_bytes()).is_err());
    v["variables"][0]["format"] = json!("DD.MM.YYYY");
    v["sources"] = json!([{"title":"Example","author":"Team","url":"https://example.org","licence":"CC-BY-4.0"}]);
    let t = parse(v.to_string().as_bytes()).unwrap();
    assert_eq!(t.sources().len(), 1);
    assert!(t.footer().page_numbers);
    assert_eq!(t.page().margin, 72.);
    assert_eq!(t.page().font_size, 11.);
    v["sources"][0]["licence"] = json!("unknown");
    assert!(parse(v.to_string().as_bytes()).is_err());
}

#[test]
fn repeated_header_is_the_only_error() {
    let mut v = base();
    let p = &v["body"]["content"][0];
    let cell = json!({"type":"tableHeader","content":[p]});
    v["body"]["content"] =
        json!([{"type":"table","content":[{"type":"tableRow","content":[cell]}]}]);
    let e = parse(v.to_string().as_bytes()).unwrap_err();
    assert_eq!(e.first.len(), 1);
    assert_eq!(
        e.first[0].place,
        "/body/content/0/content/0/content/0/content/0/content/0"
    );
    assert_eq!(e.first[0].code.as_str(), "invalid");
}

#[test]
fn table_shape_and_weights() {
    let mut v = base();
    let cell = json!({"type":"tableCell","content":[{"type":"paragraph"}]});
    let row = json!({"type":"tableRow","content":[cell,cell]});
    let mut table = json!({"type":"table","content":[row,row]});
    for (path, value, ok) in [
        (
            "/content/0/content/0",
            json!({"type":"tableCell","attrs":{"colwidth":[1]},"content":[{"type":"paragraph"}]}),
            false,
        ),
        (
            "/content/1/content/1",
            json!({"type":"tableCell","attrs":{"colwidth":[3],"rowspan":1,"colspan":1},"content":[{"type":"paragraph"}]}),
            true,
        ),
        ("/content/1/content/1/attrs/rowspan", json!(2), false),
        ("/content/1/content/1/attrs/rowspan", Value::Null, true),
        // A template keeps one column per cell: merged cells come from HTML sources only.
        ("/content/1/content/1/attrs/colspan", json!(2), false),
        ("/content/1/content/1/attrs/colspan", Value::Null, true),
        ("/content/1/content/1/attrs/colwidth", json!([0]), false),
        ("/content/1/content/1/attrs/colwidth", json!([1, 2]), false),
        ("/content/1/content/1/attrs/colwidth", json!([3]), true),
        ("/content/0/content", json!([cell]), false),
    ] {
        *table.pointer_mut(path).unwrap() = value;
        v["body"]["content"][0] = table.clone();
        assert_eq!(parse(v.to_string().as_bytes()).is_ok(), ok, "{v}");
    }
}
