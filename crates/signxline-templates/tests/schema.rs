use signxline_templates::parse;

#[test]
fn schema() {
    for s in [
        include_str!("files/base.json"),
        include_str!("../../../docs/template-format/example.sxl.json"),
    ] {
        let v: serde_json::Value = serde_json::from_str(s).unwrap();
        assert!(signxline_templates::schema_check(&v).is_ok());
        parse(s.as_bytes()).unwrap();
    }
}

#[test]
fn structural_rules() {
    use serde_json::{Value, json};
    let mut v: Value = serde_json::from_str(include_str!("files/base.json")).unwrap();
    let p = json!({"type":"paragraph"});
    let item = json!({"type":"listItem","content":[p]});
    for (path, bad, good) in [
        ("/format", json!("other"), json!("signxline-template")),
        ("/version", json!(0), json!(1)),
        (
            "/page",
            json!({"size":"legal"}),
            json!({"size":"a4","margin":144,"font":"sans","fontSize":16}),
        ),
        (
            "/page",
            json!({"size":"a4","fontSize":17}),
            json!({"size":"letter","fontSize":8,"margin":36}),
        ),
        (
            "/roles",
            json!(vec![json!({"id":"a","name":"A"}); 51]),
            json!([]),
        ),
        (
            "/variables",
            json!(vec![v["variables"][0].clone(); 501]),
            json!([]),
        ),
        (
            "/variables/0",
            json!({"id":"a","type":"choice","label":"A","options":["a","a"]}),
            json!({"id":"a","type":"choice","label":"A","options":["a"]}),
        ),
        (
            "/body/content/0",
            json!({"type":"heading","attrs":{"level":4},"content":[{"type":"hardBreak"}]}),
            json!({"type":"heading","attrs":{"level":1,"textAlign":"right"},"content":[{"type":"hardBreak"}]}),
        ),
        (
            "/body/content/0",
            json!({"type":"orderedList","attrs":{"start":0},"content":[item]}),
            json!({"type":"orderedList","attrs":{"start":9999},"content":[item]}),
        ),
        (
            "/body/content/0",
            json!({"type":"keepTogether","content":[{"type":"pageBreak"}]}),
            json!({"type":"keepTogether","content":[{"type":"horizontalRule"}]}),
        ),
        (
            "/body/content/0/content/0",
            json!({"type":"text","text":"abc","marks":[{"type":"link"}]}),
            json!({"type":"text","text":"abc","marks":[{"type":"italic"},{"type":"underline"},{"type":"bold"}]}),
        ),
        (
            "/body/content/0/content/0/attrs",
            json!({"id":"s","role":"r","kind":"text","width":401}),
            json!({"id":"s","role":"r","kind":"text","width":24,"label":"Name"}),
        ),
    ] {
        let old = v.pointer(path).unwrap().clone();
        for (x, expected) in [(bad, false), (good, true)] {
            *v.pointer_mut(path).unwrap() = x;
            assert_eq!(
                signxline_templates::schema_check(&v).is_ok(),
                expected,
                "{v}"
            );
        }
        *v.pointer_mut(path).unwrap() = old;
    }
}

#[test]
fn references_uniqueness_language_and_roman_range_need_more_than_schema() {
    use serde_json::{Value, json};
    for (path, x) in [
        ("/language", json!("en_US")),
        ("/body/content/0/content/0/attrs/role", json!("absent")),
        (
            "/roles",
            json!([{"id":"a","name":"A"},{"id":"r","name":"A"}]),
        ),
        (
            "/body/content/0",
            json!({"type":"orderedList","attrs":{"start":4000,"type":"i"},"content":[{"type":"listItem","content":[{"type":"paragraph"}]}]}),
        ),
    ] {
        let mut v: Value = serde_json::from_str(include_str!("files/base.json")).unwrap();
        *v.pointer_mut(path).unwrap() = x;
        signxline_templates::schema_check(&v).unwrap();
        assert!(parse(v.to_string().as_bytes()).is_err())
    }
}

#[test]
fn spot_attributes_by_kind() {
    use serde_json::{Value, json};
    let mut v: Value = serde_json::from_str(include_str!("files/base.json")).unwrap();
    for kind in [
        "sign", "initial", "date", "name", "email", "title", "company", "text", "checkbox",
    ] {
        let question = matches!(kind, "checkbox" | "text");
        let editable = question || matches!(kind, "title" | "company");
        for (key, x, ok) in [
            ("label", json!("Question"), editable),
            ("label", Value::Null, !question),
            ("required", json!(true), editable),
            ("width", json!(400), !matches!(kind, "sign" | "checkbox")),
            ("width", Value::Null, true),
        ] {
            let mut a = json!({"id":"s","role":"r","kind":kind});
            if question {
                a["label"] = json!("Question")
            }
            a[key] = x;
            v["body"]["content"][0]["content"][0]["attrs"] = a;
            assert_eq!(signxline_templates::schema_check(&v).is_ok(), ok, "{v}");
        }
    }
}

#[test]
fn numeric_equality() {
    for (number, valid) in [("1.0", true), ("1e0", true), ("1.5", false)] {
        let s = include_str!("files/base.json")
            .replace("\"version\":1", &format!("\"version\":{number}"));
        assert_eq!(parse(s.as_bytes()).is_ok(), valid, "{number}");
    }
}

#[test]
fn schema_integer() {
    let mut v: serde_json::Value = serde_json::from_str(include_str!("files/base.json")).unwrap();
    for (n, valid) in [(2.0, true), (2.5, false)] {
        v["version"] = serde_json::json!(1.0);
        v["body"]["content"][0] = serde_json::json!({"type":"heading","content":[{"type":"text","text":"Heading"}],"attrs":{"level":n}});
        assert_eq!(signxline_templates::schema_check(&v).is_ok(), valid);
    }
}

#[test]
fn a_native_template_has_no_pictures() {
    // Pictures come only from HTML sources (#116): the template format
    // doesn't take the resolved document's image block.
    use serde_json::{Value, json};
    let mut v: Value = serde_json::from_str(include_str!("files/base.json")).unwrap();
    assert!(signxline_templates::parse(v.to_string().as_bytes()).is_ok());
    v["body"]["content"].as_array_mut().unwrap().push(json!({
        "type": "image",
        "attrs": {"format": "png", "data": "", "pixelWidth": 1, "pixelHeight": 1,
                  "width": 1, "height": 1, "alt": null}
    }));
    assert!(signxline_templates::parse(v.to_string().as_bytes()).is_err());
}
