//! Tests of `extract`, `to_yaml` and `check` on the mini fixture spec.

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde_json::{Value, json};
use signxline_apitool::{
    ExtractError, LICENCE_NOTICE, OperationRef, Provenance, SdkRef, check, extract,
    parse_operations, to_yaml,
};

const POST: &str = "/v2.1/accounts/{accountId}/widgets";
const GET: &str = "/v2.1/accounts/{accountId}/widgets/{widgetId}";

const SCHEMA_KEYS: &[&str] = &[
    "type",
    "format",
    "items",
    "properties",
    "$ref",
    "additionalProperties",
    "enum",
];
const PARAMETER_KEYS: &[&str] = &[
    "name",
    "in",
    "type",
    "format",
    "required",
    "enum",
    "schema",
    "items",
    "collectionFormat",
];

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn spec() -> Value {
    let text = std::fs::read_to_string(fixture("mini-swagger.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn ops() -> Vec<OperationRef> {
    let text = std::fs::read_to_string(fixture("operations.yaml")).unwrap();
    parse_operations(&text).unwrap()
}

fn provenance() -> Provenance {
    Provenance {
        repository: "https://specs.example.invalid/widgets".to_owned(),
        file: "mini-swagger.json".to_owned(),
        commit: "0123456789abcdef0123456789abcdef01234567".to_owned(),
    }
}

fn contract() -> Value {
    extract(&spec(), &ops(), &provenance()).unwrap()
}

fn keys(value: &Value) -> BTreeSet<String> {
    value.as_object().unwrap().keys().cloned().collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

/// Asserts that a schema holds only schema keys, at every depth.
fn assert_schema_keys(schema: &Value, at: &str) {
    let Some(fields) = schema.as_object() else {
        return;
    };
    for key in fields.keys() {
        assert!(
            SCHEMA_KEYS.contains(&key.as_str()),
            "key {key} kept at {at}"
        );
    }
    for key in ["items", "additionalProperties"] {
        if let Some(inner) = fields.get(key) {
            assert_schema_keys(inner, &format!("{at}.{key}"));
        }
    }
    if let Some(properties) = fields.get("properties").and_then(Value::as_object) {
        for (name, property) in properties {
            assert_schema_keys(property, &format!("{at}.properties.{name}"));
        }
    }
}

/// Every object key anywhere in the document.
fn all_keys(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(fields) => {
            for (key, inner) in fields {
                out.insert(key.clone());
                all_keys(inner, out);
            }
        }
        Value::Array(list) => list.iter().for_each(|v| all_keys(v, out)),
        _ => {}
    }
}

#[test]
fn extract_keeps_only_listed_keys() {
    let c = contract();
    assert_eq!(keys(&c), set(&["swagger", "paths", "definitions"]));
    assert_eq!(c["swagger"], json!("2.0"));
    assert_eq!(keys(&c["paths"]), set(&[POST, GET]));
    assert_eq!(keys(&c["paths"][POST]), set(&["post"]));
    // The unlisted delete operation is not copied.
    assert_eq!(keys(&c["paths"][GET]), set(&["get"]));

    for (route, method) in [(POST, "post"), (GET, "get")] {
        let op = &c["paths"][route][method];
        assert_eq!(
            keys(op),
            set(&["operationId", "parameters", "responses", "x-source"])
        );
        for parameter in op["parameters"].as_array().unwrap() {
            for key in keys(parameter) {
                assert!(
                    PARAMETER_KEYS.contains(&key.as_str()),
                    "parameter key {key}"
                );
            }
            for key in ["schema", "items"] {
                if let Some(inner) = parameter.get(key) {
                    assert_schema_keys(inner, key);
                }
            }
        }
        for (status, response) in op["responses"].as_object().unwrap() {
            assert_eq!(keys(response), set(&["schema"]), "response {status}");
            assert_schema_keys(&response["schema"], status);
        }
    }
    for (name, schema) in c["definitions"].as_object().unwrap() {
        assert_schema_keys(schema, name);
    }

    let include = &c["paths"][GET]["get"]["parameters"][2];
    assert_eq!(
        include,
        &json!({
            "name": "include", "in": "query", "required": false, "type": "array",
            "items": {"type": "string", "enum": ["parts", "notes"]},
            "collectionFormat": "csv"
        })
    );
    assert_eq!(
        c["definitions"]["widgetPart"]["properties"]["count"],
        json!({"type": "integer", "format": "int32"})
    );
    // What extract writes passes its own check.
    assert_eq!(
        check(&spec(), &ops(), &provenance(), &c),
        Vec::<String>::new()
    );
}

#[test]
fn extract_drops_descriptions_and_extensions() {
    let c = contract();
    let mut found = BTreeSet::new();
    all_keys(&c, &mut found);
    for key in ["summary", "title", "example", "x-ds-foo", "x-ds-methodname"] {
        assert!(!found.contains(key), "{key} kept");
    }
    assert!(!found.iter().any(|k| k.starts_with("x-ds")));
    assert!(c["paths"][POST]["post"].get("description").is_none());
    assert!(
        c["paths"][POST]["post"]["parameters"][0]
            .get("description")
            .is_none()
    );
    assert!(
        c["definitions"]["widgetSummary"]
            .get("description")
            .is_none()
    );
    // A property literally named `description` survives; its own prose does not.
    assert_eq!(
        c["definitions"]["widgetSummary"]["properties"]["description"],
        json!({"type": "string"})
    );
    let text = serde_json::to_string(&c).unwrap();
    for prose in [
        "Builds a widget",
        "literally named",
        "What to build",
        "A short view",
        "One label",
    ] {
        assert!(!text.contains(prose), "{prose} kept");
    }
}

#[test]
fn extract_follows_refs_transitively() {
    let c = contract();
    assert_eq!(
        keys(&c["definitions"]),
        set(&[
            "errorDetails",
            "widget",
            "widgetPart",
            "widgetRecipients",
            "widgetRequest",
            "widgetSigner",
            "widgetSummary",
        ])
    );
    // widgetPart is reached only through widgetRequest's `parts.items`.
    assert_eq!(
        c["definitions"]["widgetRequest"]["properties"]["parts"]["items"],
        json!({"$ref": "#/definitions/widgetPart"})
    );
    assert!(c["definitions"].get("unusedThing").is_none());
}

#[test]
fn extract_drops_unlisted_keys() {
    let c = contract();
    assert_eq!(keys(&c), set(&["swagger", "paths", "definitions"]));
    let post = &c["paths"][POST]["post"];
    for key in ["tags", "consumes", "produces", "zzUnknownKey"] {
        assert!(post.get(key).is_none(), "{key} kept");
    }
    assert!(post["responses"]["201"].get("headers").is_none());
    assert_eq!(
        post["responses"]["201"],
        json!({"schema": {"$ref": "#/definitions/widgetSummary"}})
    );
}

#[test]
fn check_refuses_unlisted_key_in_contract() {
    let mut c = contract();
    c["definitions"]["widget"]["properties"]["widgetId"]["description"] = json!("Some prose.");
    let lines = check(&spec(), &ops(), &provenance(), &c);
    assert!(
        lines.iter().any(|l| l.contains("`description`")
            && l.contains("$.definitions.widget.properties.widgetId")
            && l.starts_with("unlisted key")),
        "{lines:?}"
    );

    let mut c = contract();
    c["paths"][POST]["post"]["tags"] = json!(["Widgets"]);
    let lines = check(&spec(), &ops(), &provenance(), &c);
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("unlisted key `tags`") && l.contains(".post")),
        "{lines:?}"
    );
}

#[test]
fn extract_refuses_missing_operation() {
    let mut list = ops();
    list[1].path = "/v2.1/accounts/{accountId}/gadgets".to_owned();
    match extract(&spec(), &list, &provenance()) {
        Err(ExtractError::MissingOperation { operation_id, .. }) => {
            assert_eq!(operation_id, "Widgets_GetWidget");
        }
        other => panic!("expected MissingOperation, got {other:?}"),
    }

    // The right route with another operationId is missing too.
    let mut list = ops();
    list[1].operation_id = "Widgets_ReadWidget".to_owned();
    match extract(&spec(), &list, &provenance()) {
        Err(ExtractError::MissingOperation { operation_id, .. }) => {
            assert_eq!(operation_id, "Widgets_ReadWidget");
        }
        other => panic!("expected MissingOperation, got {other:?}"),
    }
}

#[test]
fn extract_refuses_dangling_ref() {
    let mut s = spec();
    s["definitions"]["widgetPart"]["properties"]["partId"] =
        json!({"$ref": "#/definitions/nowhere"});
    match extract(&s, &ops(), &provenance()) {
        Err(ExtractError::DanglingRef { definition }) => assert_eq!(definition, "nowhere"),
        other => panic!("expected DanglingRef, got {other:?}"),
    }
}

#[test]
fn extract_refuses_path_level_parameters() {
    let mut s = spec();
    s["paths"][GET]["parameters"] = json!([{"name": "accountId", "in": "path", "type": "string"}]);
    match extract(&s, &ops(), &provenance()) {
        Err(ExtractError::PathParameters { path }) => assert_eq!(path, GET),
        other => panic!("expected PathParameters, got {other:?}"),
    }
    // An empty list on the path item loses nothing.
    let mut s = spec();
    s["paths"][GET]["parameters"] = json!([]);
    assert!(extract(&s, &ops(), &provenance()).is_ok());
}

#[test]
fn extract_adds_x_source() {
    let c = contract();
    assert_eq!(
        c["paths"][GET]["get"]["x-source"],
        json!({
            "docs": "https://docs.example.invalid/widgets/get",
            "spec": {
                "repository": "https://specs.example.invalid/widgets",
                "file": "mini-swagger.json",
                "commit": "0123456789abcdef0123456789abcdef01234567"
            }
        })
    );

    let mut list = ops();
    list[0].sdk = Some(SdkRef {
        repository: "https://sdk.example.invalid/widgets".to_owned(),
        file: "src/widgets.rs".to_owned(),
        version: "1.2.3".to_owned(),
    });
    let c = extract(&spec(), &list, &provenance()).unwrap();
    assert_eq!(
        c["paths"][POST]["post"]["x-source"]["sdk"],
        json!({
            "repository": "https://sdk.example.invalid/widgets",
            "file": "src/widgets.rs",
            "version": "1.2.3"
        })
    );
    assert!(c["paths"][GET]["get"]["x-source"].get("sdk").is_none());
}

#[test]
fn yaml_is_byte_stable() {
    let first = to_yaml(&contract()).unwrap();
    let second = to_yaml(&contract()).unwrap();
    assert_eq!(first, second);
    assert!(first.starts_with(LICENCE_NOTICE));
    assert!(first.starts_with(
        "# The MIT License\n#\n# Copyright (c) 2017- DocuSign, Inc. (https://www.docusign.com)\n"
    ));
    // The YAML reads back as the same document.
    let back: Value = serde_norway::from_str(&first).unwrap();
    assert_eq!(back, contract());
    // Keys come out sorted: `definitions` before `paths` before `swagger`.
    let body = &first[LICENCE_NOTICE.len()..];
    let definitions = body.find("definitions:");
    let paths = body.find("\npaths:");
    let swagger = body.find("\nswagger:");
    assert!(definitions < paths && paths < swagger, "{body}");
}

#[test]
fn check_reports_difference() {
    let mut c = contract();
    c["paths"][GET]["get"]["responses"]["200"]["schema"]["$ref"] =
        json!("#/definitions/widgetSummary");
    let lines = check(&spec(), &ops(), &provenance(), &c);
    assert!(!lines.is_empty());
    assert!(
        lines
            .iter()
            .any(|l| l.contains("responses") && l.contains("widgetSummary")),
        "{lines:?}"
    );

    let mut c = contract();
    c["definitions"]
        .as_object_mut()
        .unwrap()
        .remove("widgetSigner");
    let lines = check(&spec(), &ops(), &provenance(), &c);
    assert!(
        lines
            .iter()
            .any(|l| l.contains("missing key `widgetSigner`")),
        "{lines:?}"
    );
}

#[test]
fn extract_refuses_wrong_shapes() {
    let mut s = spec();
    s["paths"][GET]["get"]["parameters"] = json!({"name": "widgetId"});
    assert!(matches!(
        extract(&s, &ops(), &provenance()),
        Err(ExtractError::Shape(_))
    ));
    let mut s = spec();
    s["paths"][GET]["get"]["responses"] = json!(["200"]);
    assert!(matches!(
        extract(&s, &ops(), &provenance()),
        Err(ExtractError::Shape(_))
    ));
    let mut s = spec();
    s["definitions"]["widgetPart"]["properties"] = json!("free text");
    assert!(matches!(
        extract(&s, &ops(), &provenance()),
        Err(ExtractError::Shape(_))
    ));
}

#[test]
fn check_reports_wrong_shapes() {
    let mut committed = contract();
    committed["paths"][GET]["get"]["parameters"] = json!("free text");
    let found = check(&spec(), &ops(), &provenance(), &committed);
    assert!(
        found
            .iter()
            .any(|l| l.contains("`parameters` has the wrong shape")),
        "{found:?}"
    );
}
