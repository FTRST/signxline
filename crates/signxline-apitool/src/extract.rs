//! Extracts the contract from the swagger 2.0 spec, writes it as YAML and
//! checks a committed contract against it (design spec §5).

use std::collections::BTreeSet;

use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

/// The repository the pinned spec file comes from.
pub const PINNED_REPOSITORY: &str = "https://github.com/docusign/OpenAPI-Specifications";
/// The pinned spec file in that repository.
pub const PINNED_FILE: &str = "esignature.rest.swagger-v2.1.json";
/// The pinned commit of that repository.
pub const PINNED_COMMIT: &str = "858a3ae59b0edbc8beea4fa3a6d7fe803833dd68";

/// The MIT copyright and licence notice of the source repository, written as
/// a leading YAML comment of the contract file.
pub const LICENCE_NOTICE: &str = r##"# The MIT License
#
# Copyright (c) 2017- DocuSign, Inc. (https://www.docusign.com)
#
# Permission is hereby granted, free of charge, to any person obtaining a copy
# of this software and associated documentation files (the "Software"), to deal
# in the Software without restriction, including without limitation the rights
# to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
# copies of the Software, and to permit persons to whom the Software is
# furnished to do so, subject to the following conditions:
#
# The above copyright notice and this permission notice shall be included in all
# copies or substantial portions of the Software.
#
# THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
# IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
# FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
# AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
# LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
# OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
# SOFTWARE.
"##;

/// Top-level keys of the contract document.
const DOCUMENT_KEYS: &[&str] = &["swagger", "paths", "definitions"];
/// Keys kept on an operation (`x-source` is added by `extract`).
const OPERATION_KEYS: &[&str] = &["operationId", "parameters", "responses", "x-source"];
/// Keys kept on a parameter.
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
/// Keys kept on a response.
const RESPONSE_KEYS: &[&str] = &["schema"];
/// Keys kept anywhere in a schema.
const SCHEMA_KEYS: &[&str] = &[
    "type",
    "format",
    "items",
    "properties",
    "$ref",
    "additionalProperties",
    "enum",
];
/// Keys of `x-source`, of its `spec` and of its `sdk`.
const X_SOURCE_KEYS: &[&str] = &["docs", "spec", "sdk"];
const X_SOURCE_SPEC_KEYS: &[&str] = &["repository", "file", "commit"];
const X_SOURCE_SDK_KEYS: &[&str] = &["repository", "file", "version"];
/// HTTP methods a swagger 2.0 path item may hold.
const METHODS: &[&str] = &["get", "put", "post", "delete", "options", "head", "patch"];
/// The only kind of `$ref` the contract follows.
pub(crate) const DEFINITION_PREFIX: &str = "#/definitions/";

/// SDK code that was needed to understand an operation's names
/// (CLEAN_ROOM "Record provenance").
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SdkRef {
    pub repository: String,
    pub file: String,
    pub version: String,
}

/// One entry of `api/operations.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OperationRef {
    pub operation_id: String,
    /// Stored in lower case; either case is accepted in the file.
    #[serde(deserialize_with = "lowercase")]
    pub method: String,
    pub path: String,
    pub docs: String,
    #[serde(default)]
    pub sdk: Option<SdkRef>,
}

fn lowercase<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let method = String::deserialize(deserializer)?;
    Ok(method.to_ascii_lowercase())
}

/// Reads the YAML list of `api/operations.yaml`.
pub fn parse_operations(yaml: &str) -> Result<Vec<OperationRef>, serde_norway::Error> {
    serde_norway::from_str(yaml)
}

/// Where the spec file comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    pub repository: String,
    pub file: String,
    pub commit: String,
}

impl Provenance {
    /// The pinned spec file of design spec §5.
    pub fn pinned() -> Self {
        Self {
            repository: PINNED_REPOSITORY.to_owned(),
            file: PINNED_FILE.to_owned(),
            commit: PINNED_COMMIT.to_owned(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ExtractError {
    #[error("operation {operation_id} ({method} {path}) is not in the spec")]
    MissingOperation {
        operation_id: String,
        method: String,
        path: String,
    },
    #[error("operation {operation_id} ({method} {path}) is listed more than once")]
    DuplicateOperation {
        operation_id: String,
        method: String,
        path: String,
    },
    #[error("definition {definition} is referenced but not in the spec")]
    DanglingRef { definition: String },
    #[error("reference {reference} does not point into #/definitions/")]
    UnsupportedRef { reference: String },
    #[error("path {path} has parameters on its path item, which the contract does not carry")]
    PathParameters { path: String },
    #[error("the spec has no `{0}` mapping")]
    Shape(&'static str),
    #[error("cannot write YAML: {0}")]
    Yaml(#[from] serde_norway::Error),
}

/// Copies each listed operation and every definition it references,
/// transitively, keeping only the keys of design spec §5.
pub fn extract(
    spec: &Value,
    ops: &[OperationRef],
    provenance: &Provenance,
) -> Result<Value, ExtractError> {
    let spec_paths = spec
        .get("paths")
        .and_then(Value::as_object)
        .ok_or(ExtractError::Shape("paths"))?;
    let spec_definitions = spec.get("definitions").and_then(Value::as_object);

    let mut refs = BTreeSet::new();
    let mut seen_ids = BTreeSet::new();
    let mut seen_routes = BTreeSet::new();
    let mut paths = Map::new();
    for op in ops {
        if !seen_ids.insert(op.operation_id.clone())
            || !seen_routes.insert((op.method.clone(), op.path.clone()))
        {
            return Err(ExtractError::DuplicateOperation {
                operation_id: op.operation_id.clone(),
                method: op.method.clone(),
                path: op.path.clone(),
            });
        }
        // Parameters on the path item would be lost by copying only the
        // method object: refuse a non-empty list instead.
        if spec_paths
            .get(&op.path)
            .and_then(|item| item.get("parameters"))
            .is_some_and(|p| p.as_array().is_none_or(|list| !list.is_empty()))
        {
            return Err(ExtractError::PathParameters {
                path: op.path.clone(),
            });
        }
        let source = spec_paths
            .get(&op.path)
            .and_then(|item| item.get(&op.method))
            .and_then(Value::as_object)
            .filter(|_| METHODS.contains(&op.method.as_str()))
            .ok_or_else(|| missing(op))?;
        if source.get("operationId").and_then(Value::as_str) != Some(op.operation_id.as_str()) {
            return Err(missing(op));
        }
        let mut kept = filter_operation(source, &mut refs)?;
        kept.insert("x-source".to_owned(), x_source(op, provenance));
        let item = paths
            .entry(op.path.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(methods) = item {
            methods.insert(op.method.clone(), Value::Object(kept));
        }
    }

    let mut definitions = Map::new();
    let mut queue: Vec<String> = refs.into_iter().collect();
    while let Some(name) = queue.pop() {
        if definitions.contains_key(&name) {
            continue;
        }
        let definition = spec_definitions
            .and_then(|all| all.get(&name))
            .ok_or_else(|| ExtractError::DanglingRef {
                definition: name.clone(),
            })?;
        let mut found = BTreeSet::new();
        let kept = filter_schema(definition, &mut found)?;
        definitions.insert(name, kept);
        queue.extend(found.into_iter().filter(|n| !definitions.contains_key(n)));
    }

    let mut document = Map::new();
    document.insert("swagger".to_owned(), Value::String("2.0".to_owned()));
    document.insert("paths".to_owned(), Value::Object(paths));
    document.insert("definitions".to_owned(), Value::Object(definitions));
    Ok(sort_keys(&Value::Object(document)))
}

fn missing(op: &OperationRef) -> ExtractError {
    ExtractError::MissingOperation {
        operation_id: op.operation_id.clone(),
        method: op.method.clone(),
        path: op.path.clone(),
    }
}

fn x_source(op: &OperationRef, provenance: &Provenance) -> Value {
    let mut spec = Map::new();
    spec.insert(
        "repository".to_owned(),
        Value::String(provenance.repository.clone()),
    );
    spec.insert("file".to_owned(), Value::String(provenance.file.clone()));
    spec.insert(
        "commit".to_owned(),
        Value::String(provenance.commit.clone()),
    );
    let mut source = Map::new();
    source.insert("docs".to_owned(), Value::String(op.docs.clone()));
    source.insert("spec".to_owned(), Value::Object(spec));
    if let Some(sdk) = &op.sdk {
        let mut code = Map::new();
        code.insert(
            "repository".to_owned(),
            Value::String(sdk.repository.clone()),
        );
        code.insert("file".to_owned(), Value::String(sdk.file.clone()));
        code.insert("version".to_owned(), Value::String(sdk.version.clone()));
        source.insert("sdk".to_owned(), Value::Object(code));
    }
    Value::Object(source)
}

fn note_ref(reference: &Value, refs: &mut BTreeSet<String>) -> Result<(), ExtractError> {
    match reference
        .as_str()
        .and_then(|r| r.strip_prefix(DEFINITION_PREFIX))
    {
        Some(name) => {
            refs.insert(name.to_owned());
            Ok(())
        }
        None => Err(ExtractError::UnsupportedRef {
            reference: reference.to_string(),
        }),
    }
}

fn filter_operation(
    source: &Map<String, Value>,
    refs: &mut BTreeSet<String>,
) -> Result<Map<String, Value>, ExtractError> {
    let mut out = Map::new();
    if let Some(id) = source.get("operationId") {
        out.insert("operationId".to_owned(), id.clone());
    }
    if let Some(parameters) = source.get("parameters") {
        let kept = match parameters {
            Value::Array(list) => Value::Array(
                list.iter()
                    .map(|p| filter_parameter(p, refs))
                    .collect::<Result<_, _>>()?,
            ),
            _ => return Err(ExtractError::Shape("parameters (a list)")),
        };
        out.insert("parameters".to_owned(), kept);
    }
    if let Some(responses) = source.get("responses") {
        let kept = match responses {
            Value::Object(by_status) => {
                let mut kept = Map::new();
                for (status, response) in by_status {
                    kept.insert(status.clone(), filter_response(response, refs)?);
                }
                Value::Object(kept)
            }
            _ => return Err(ExtractError::Shape("responses (a mapping)")),
        };
        out.insert("responses".to_owned(), kept);
    }
    Ok(out)
}

fn filter_parameter(parameter: &Value, refs: &mut BTreeSet<String>) -> Result<Value, ExtractError> {
    let Value::Object(fields) = parameter else {
        return Err(ExtractError::Shape("parameter (a mapping)"));
    };
    // A parameter `$ref` (into `#/parameters/`) would be lost by the key
    // filter: refuse it instead.
    if let Some(reference) = fields.get("$ref") {
        return Err(ExtractError::UnsupportedRef {
            reference: reference.to_string(),
        });
    }
    let mut out = Map::new();
    for (key, value) in fields {
        if !PARAMETER_KEYS.contains(&key.as_str()) {
            continue;
        }
        let kept = match key.as_str() {
            "schema" | "items" => filter_schema(value, refs)?,
            _ => value.clone(),
        };
        out.insert(key.clone(), kept);
    }
    Ok(Value::Object(out))
}

fn filter_response(response: &Value, refs: &mut BTreeSet<String>) -> Result<Value, ExtractError> {
    let Value::Object(fields) = response else {
        return Err(ExtractError::Shape("response (a mapping)"));
    };
    // A response `$ref` (into `#/responses/`) would be lost: refuse it.
    if let Some(reference) = fields.get("$ref") {
        return Err(ExtractError::UnsupportedRef {
            reference: reference.to_string(),
        });
    }
    let mut out = Map::new();
    if let Some(schema) = fields.get("schema") {
        out.insert("schema".to_owned(), filter_schema(schema, refs)?);
    }
    Ok(Value::Object(out))
}

/// Keeps only the schema keys of design spec §5, at every depth. Property
/// names are kept; only the schemas they map to are filtered.
fn filter_schema(schema: &Value, refs: &mut BTreeSet<String>) -> Result<Value, ExtractError> {
    match schema {
        Value::Object(fields) => {
            let mut out = Map::new();
            for (key, value) in fields {
                let kept = match key.as_str() {
                    "type" | "format" | "enum" => value.clone(),
                    "$ref" => {
                        note_ref(value, refs)?;
                        value.clone()
                    }
                    "items" | "additionalProperties" => filter_schema(value, refs)?,
                    "properties" => match value {
                        Value::Object(by_name) => {
                            let mut kept = Map::new();
                            for (name, property) in by_name {
                                kept.insert(name.clone(), filter_schema(property, refs)?);
                            }
                            Value::Object(kept)
                        }
                        _ => return Err(ExtractError::Shape("properties (a mapping)")),
                    },
                    _ => continue,
                };
                out.insert(key.clone(), kept);
            }
            Ok(Value::Object(out))
        }
        Value::Array(list) => Ok(Value::Array(
            list.iter()
                .map(|s| filter_schema(s, refs))
                .collect::<Result<_, _>>()?,
        )),
        other => Ok(other.clone()),
    }
}

/// The same document with every object's keys in sorted order, at every depth.
pub fn sort_keys(value: &Value) -> Value {
    match value {
        Value::Object(fields) => {
            let mut entries: Vec<(&String, &Value)> = fields.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            let mut out = Map::new();
            for (key, inner) in entries {
                out.insert(key.clone(), sort_keys(inner));
            }
            Value::Object(out)
        }
        Value::Array(list) => Value::Array(list.iter().map(sort_keys).collect()),
        other => other.clone(),
    }
}

/// The licence notice as a leading comment, then the document with its keys
/// sorted: the same contract always gives the same bytes.
pub fn to_yaml(contract: &Value) -> Result<String, ExtractError> {
    let body = serde_norway::to_string(&sort_keys(contract))?;
    Ok(format!("{LICENCE_NOTICE}{body}"))
}

/// The differences between what `extract` writes and the committed contract,
/// plus one line per key of the committed contract that is not on the kept
/// lists. Empty when they agree.
pub fn check(
    spec: &Value,
    ops: &[OperationRef],
    provenance: &Provenance,
    committed: &Value,
) -> Vec<String> {
    let mut out = Vec::new();
    unlisted_in_document(committed, &mut out);
    match extract(spec, ops, provenance) {
        Ok(expected) => diff(&expected, committed, "$", &mut out),
        Err(e) => out.push(format!("extract failed: {e}")),
    }
    out
}

/// The JSON path of `key` below `path`.
pub(crate) fn child(path: &str, key: &str) -> String {
    let plain = !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if plain {
        format!("{path}.{key}")
    } else {
        format!("{path}[{}]", Value::String(key.to_owned()))
    }
}

fn unlisted(key: &str, path: &str) -> String {
    format!("unlisted key `{key}` at {path}")
}

fn unlisted_in_keys(value: &Value, allowed: &[&str], path: &str, out: &mut Vec<String>) {
    if let Value::Object(fields) = value {
        for key in fields.keys() {
            if !allowed.contains(&key.as_str()) {
                out.push(unlisted(key, path));
            }
        }
    }
}

fn unlisted_in_document(document: &Value, out: &mut Vec<String>) {
    unlisted_in_keys(document, DOCUMENT_KEYS, "$", out);
    if let Some(paths) = document.get("paths").and_then(Value::as_object) {
        let at = child("$", "paths");
        for (route, item) in paths {
            let route_at = child(&at, route);
            let Some(methods) = item.as_object() else {
                continue;
            };
            for (method, operation) in methods {
                if METHODS.contains(&method.as_str()) {
                    unlisted_in_operation(operation, &child(&route_at, method), out);
                } else {
                    out.push(unlisted(method, &route_at));
                }
            }
        }
    }
    if let Some(definitions) = document.get("definitions").and_then(Value::as_object) {
        let at = child("$", "definitions");
        for (name, schema) in definitions {
            unlisted_in_schema(schema, &child(&at, name), out);
        }
    }
}

fn wrong_shape(
    value: Option<&Value>,
    ok: fn(&Value) -> bool,
    what: &str,
    path: &str,
    out: &mut Vec<String>,
) {
    if value.is_some_and(|v| !ok(v)) {
        out.push(format!("{path}: `{what}` has the wrong shape"));
    }
}

fn unlisted_in_operation(operation: &Value, path: &str, out: &mut Vec<String>) {
    if !operation.is_object() {
        out.push(format!("{path}: operation is not a mapping"));
        return;
    }
    unlisted_in_keys(operation, OPERATION_KEYS, path, out);
    wrong_shape(
        operation.get("parameters"),
        Value::is_array,
        "parameters",
        path,
        out,
    );
    wrong_shape(
        operation.get("responses"),
        Value::is_object,
        "responses",
        path,
        out,
    );
    if let Some(parameters) = operation.get("parameters").and_then(Value::as_array) {
        let at = child(path, "parameters");
        for (i, parameter) in parameters.iter().enumerate() {
            let p = format!("{at}[{i}]");
            if !parameter.is_object() {
                out.push(format!("{p}: parameter is not a mapping"));
            }
            unlisted_in_keys(parameter, PARAMETER_KEYS, &p, out);
            for key in ["schema", "items"] {
                if let Some(schema) = parameter.get(key) {
                    unlisted_in_schema(schema, &child(&p, key), out);
                }
            }
        }
    }
    if let Some(responses) = operation.get("responses").and_then(Value::as_object) {
        let at = child(path, "responses");
        for (status, response) in responses {
            let p = child(&at, status);
            if !response.is_object() {
                out.push(format!("{p}: response is not a mapping"));
            }
            unlisted_in_keys(response, RESPONSE_KEYS, &p, out);
            if let Some(schema) = response.get("schema") {
                unlisted_in_schema(schema, &child(&p, "schema"), out);
            }
        }
    }
    if let Some(source) = operation.get("x-source") {
        let at = child(path, "x-source");
        unlisted_in_keys(source, X_SOURCE_KEYS, &at, out);
        if let Some(spec) = source.get("spec") {
            unlisted_in_keys(spec, X_SOURCE_SPEC_KEYS, &child(&at, "spec"), out);
        }
        if let Some(sdk) = source.get("sdk") {
            unlisted_in_keys(sdk, X_SOURCE_SDK_KEYS, &child(&at, "sdk"), out);
        }
    }
}

fn unlisted_in_schema(schema: &Value, path: &str, out: &mut Vec<String>) {
    match schema {
        Value::Object(fields) => {
            unlisted_in_keys(schema, SCHEMA_KEYS, path, out);
            wrong_shape(
                fields.get("properties"),
                Value::is_object,
                "properties",
                path,
                out,
            );
            for key in ["items", "additionalProperties"] {
                if let Some(inner) = fields.get(key) {
                    unlisted_in_schema(inner, &child(path, key), out);
                }
            }
            if let Some(properties) = fields.get("properties").and_then(Value::as_object) {
                let at = child(path, "properties");
                for (name, property) in properties {
                    unlisted_in_schema(property, &child(&at, name), out);
                }
            }
        }
        Value::Array(list) => {
            for (i, inner) in list.iter().enumerate() {
                unlisted_in_schema(inner, &format!("{path}[{i}]"), out);
            }
        }
        _ => {}
    }
}

fn diff(expected: &Value, found: &Value, path: &str, out: &mut Vec<String>) {
    match (expected, found) {
        (Value::Object(want), Value::Object(have)) => {
            for (key, want_value) in want {
                match have.get(key) {
                    Some(have_value) => diff(want_value, have_value, &child(path, key), out),
                    None => out.push(format!("{path}: missing key `{key}`")),
                }
            }
            for key in have.keys() {
                if !want.contains_key(key) {
                    out.push(format!("{path}: unexpected key `{key}`"));
                }
            }
        }
        (Value::Array(want), Value::Array(have)) => {
            if want.len() != have.len() {
                out.push(format!(
                    "{path}: {} items, expected {}",
                    have.len(),
                    want.len()
                ));
            }
            for (i, (w, h)) in want.iter().zip(have).enumerate() {
                diff(w, h, &format!("{path}[{i}]"), out);
            }
        }
        _ => {
            if expected != found {
                out.push(format!("{path}: expected {expected}, found {found}"));
            }
        }
    }
}
