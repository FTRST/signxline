//! Reads the committed contract and checks response bodies against it.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::extract::{DEFINITION_PREFIX, child};

/// The definition an error status without its own entry is checked against.
const ERROR_DEFINITION: &str = "errorDetails";
/// The longest chain of `$ref`s followed before giving up (a cycle).
const MAX_REF_HOPS: usize = 32;

#[derive(Debug, thiserror::Error)]
pub enum ContractError {
    #[error("cannot read {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("cannot parse {}: {source}", path.display())]
    Yaml {
        path: PathBuf,
        source: serde_norway::Error,
    },
    #[error("{}: the contract has no `paths` mapping", path.display())]
    Shape { path: PathBuf },
}

/// The contract of `api/esignature.yaml`.
#[derive(Debug, Clone)]
pub struct Contract {
    document: Value,
}

impl Contract {
    /// Reads a contract file (YAML; comments allowed).
    pub fn load(path: &Path) -> Result<Contract, ContractError> {
        let text = std::fs::read_to_string(path).map_err(|source| ContractError::Io {
            path: path.to_owned(),
            source,
        })?;
        let document: Value =
            serde_norway::from_str(&text).map_err(|source| ContractError::Yaml {
                path: path.to_owned(),
                source,
            })?;
        if !document.get("paths").is_some_and(Value::is_object) {
            return Err(ContractError::Shape {
                path: path.to_owned(),
            });
        }
        Ok(Contract { document })
    }

    /// Every operation as (HTTP method in upper case, path, operationId),
    /// sorted.
    pub fn operations(&self) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        if let Some(paths) = self.document.get("paths").and_then(Value::as_object) {
            for (route, item) in paths {
                let Some(methods) = item.as_object() else {
                    continue;
                };
                for (method, operation) in methods {
                    if let Some(id) = operation.get("operationId").and_then(Value::as_str) {
                        out.push((method.to_ascii_uppercase(), route.clone(), id.to_owned()));
                    }
                }
            }
        }
        out.sort();
        out
    }

    fn operation(&self, operation_id: &str) -> Option<&Map<String, Value>> {
        self.document
            .get("paths")
            .and_then(Value::as_object)?
            .values()
            .filter_map(Value::as_object)
            .flat_map(|methods| methods.values())
            .filter_map(Value::as_object)
            .find(|op| op.get("operationId").and_then(Value::as_str) == Some(operation_id))
    }

    /// Checks a response body against the schema the contract declares for
    /// `status`. An error status (400 and up) without its own entry is
    /// checked against `errorDetails`; any other undeclared status fails.
    /// Every difference is returned, not only the first.
    pub fn check_response(
        &self,
        operation_id: &str,
        status: u16,
        body: &Value,
    ) -> Result<(), Vec<String>> {
        let Some(operation) = self.operation(operation_id) else {
            return Err(vec![format!(
                "operation {operation_id} is not in the contract"
            )]);
        };
        let declared = operation
            .get("responses")
            .and_then(|responses| responses.get(status.to_string()));
        let error_schema;
        let schema = match declared {
            Some(response) => match response.get("schema") {
                Some(schema) => schema,
                None if body.is_null() => return Ok(()),
                None => {
                    return Err(vec![format!(
                        "status {status} of {operation_id} declares no body"
                    )]);
                }
            },
            None if status >= 400 => {
                let mut reference = Map::new();
                reference.insert(
                    "$ref".to_owned(),
                    Value::String(format!("{DEFINITION_PREFIX}{ERROR_DEFINITION}")),
                );
                error_schema = Value::Object(reference);
                &error_schema
            }
            None => {
                return Err(vec![format!(
                    "status {status} not declared for {operation_id}"
                )]);
            }
        };
        let mut errors = Vec::new();
        self.walk(schema, body, "$", &mut errors);
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    /// Follows `$ref`s to the schema they name.
    fn resolve<'a>(
        &'a self,
        schema: &'a Value,
        path: &str,
        errors: &mut Vec<String>,
    ) -> Option<&'a Value> {
        let mut current = schema;
        for _ in 0..MAX_REF_HOPS {
            let Some(reference) = current.get("$ref") else {
                return Some(current);
            };
            let Some(name) = reference
                .as_str()
                .and_then(|r| r.strip_prefix(DEFINITION_PREFIX))
            else {
                errors.push(format!("{path}: unsupported $ref {reference}"));
                return None;
            };
            match self
                .document
                .get("definitions")
                .and_then(|definitions| definitions.get(name))
            {
                Some(definition) => current = definition,
                None => {
                    errors.push(format!("{path}: dangling $ref {reference}"));
                    return None;
                }
            }
        }
        errors.push(format!("{path}: $ref chain longer than {MAX_REF_HOPS}"));
        None
    }

    fn walk(&self, schema: &Value, body: &Value, path: &str, errors: &mut Vec<String>) {
        let Some(schema) = self.resolve(schema, path, errors) else {
            return;
        };
        // A schema without a type is an object when it lists properties;
        // any other schema the checker cannot read fails closed.
        let ty = match schema.get("type") {
            Some(Value::String(ty)) => ty.as_str(),
            None if schema.get("properties").is_some() => "object",
            _ => {
                errors.push(format!("{path}: schema has no usable type"));
                return;
            }
        };
        // A file body is bytes, not JSON: its tests check it themselves, and
        // a JSON body checked against it fails.
        if ty == "file" {
            errors.push(format!("{path}: type file cannot be checked as JSON"));
            return;
        }
        if !type_matches(ty, body) {
            errors.push(format!("{path}: expected {ty}, found {}", kind(body)));
            return;
        }
        if let Some(allowed) = schema.get("enum") {
            match allowed.as_array() {
                Some(values) if values.contains(body) => {}
                Some(_) => errors.push(format!("{path}: {body} is not in the enum")),
                None => errors.push(format!("{path}: enum is not a list")),
            }
        }
        match body {
            Value::Object(fields) => {
                let properties = schema.get("properties").and_then(Value::as_object);
                let additional = schema.get("additionalProperties");
                for (name, value) in fields {
                    let at = child(path, name);
                    if let Some(property) = properties.and_then(|p| p.get(name)) {
                        self.walk(property, value, &at, errors);
                        continue;
                    }
                    match additional {
                        Some(Value::Bool(true)) => {}
                        Some(extra @ Value::Object(_)) => self.walk(extra, value, &at, errors),
                        Some(Value::Bool(false)) => {
                            errors.push(format!("{at}: undeclared property"));
                        }
                        Some(_) => errors.push(format!(
                            "{path}: additionalProperties is neither a schema nor a boolean"
                        )),
                        None if properties.is_some() => {
                            errors.push(format!("{at}: undeclared property"));
                        }
                        // Neither properties nor additionalProperties: the
                        // contract says nothing of the keys, so fail closed.
                        None => errors.push(format!("{at}: undeclared property")),
                    }
                }
            }
            Value::Array(items) => match schema.get("items") {
                Some(item_schema) => {
                    for (i, item) in items.iter().enumerate() {
                        self.walk(item_schema, item, &format!("{path}[{i}]"), errors);
                    }
                }
                None if items.is_empty() => {}
                None => errors.push(format!("{path}: array schema has no items")),
            },
            _ => {}
        }
    }
}

fn type_matches(ty: &str, value: &Value) -> bool {
    match ty {
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        // An unknown type fails closed.
        _ => false,
    }
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}
