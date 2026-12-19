//! Tests of `Contract` on the contract extracted from the mini fixture spec.

use std::path::PathBuf;

use serde_json::{Value, json};
use signxline_apitool::{Contract, Provenance, extract, parse_operations, to_yaml};

const GET: &str = "Widgets_GetWidget";

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// Extracts the fixture's contract, writes it as YAML and loads it back.
fn contract() -> (tempfile::TempDir, Contract) {
    let spec: Value =
        serde_json::from_str(&std::fs::read_to_string(fixture("mini-swagger.json")).unwrap())
            .unwrap();
    let ops =
        parse_operations(&std::fs::read_to_string(fixture("operations.yaml")).unwrap()).unwrap();
    let provenance = Provenance {
        repository: "https://specs.example.invalid/widgets".to_owned(),
        file: "mini-swagger.json".to_owned(),
        commit: "0123456789abcdef0123456789abcdef01234567".to_owned(),
    };
    let yaml = to_yaml(&extract(&spec, &ops, &provenance).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("esignature.yaml");
    std::fs::write(&path, yaml).unwrap();
    let contract = Contract::load(&path).unwrap();
    (dir, contract)
}

#[test]
fn contract_accepts_declared_properties() {
    let (_dir, c) = contract();
    assert_eq!(
        c.operations(),
        vec![
            (
                "GET".to_owned(),
                "/v2.1/accounts/{accountId}/widgets/{widgetId}".to_owned(),
                GET.to_owned()
            ),
            (
                "POST".to_owned(),
                "/v2.1/accounts/{accountId}/widgets".to_owned(),
                "Widgets_PostWidget".to_owned()
            ),
        ]
    );
    let body = json!({
        "widgetId": "w-1",
        "weight": 2.5,
        "labels": {"colour": "blue", "size": "small"},
        "recipients": {
            "signers": [
                {"email": "a@example.invalid", "routingOrder": 1, "active": true},
                {"email": "b@example.invalid"}
            ]
        }
    });
    assert_eq!(c.check_response(GET, 200, &body), Ok(()));
    // Missing properties are fine.
    assert_eq!(c.check_response(GET, 200, &json!({})), Ok(()));
    assert_eq!(
        c.check_response(
            "Widgets_PostWidget",
            201,
            &json!({"widgetId": "w-1", "status": "built", "description": "a widget"})
        ),
        Ok(())
    );
}

#[test]
fn contract_refuses_undeclared_property() {
    let (_dir, c) = contract();
    let body = json!({
        "recipients": {"signers": [{"email": "a@example.invalid", "nickname": "A"}]},
        "colour": "blue"
    });
    let errors = c.check_response(GET, 200, &body).unwrap_err();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors
            .iter()
            .any(|e| e.contains("$.recipients.signers[0].nickname")),
        "{errors:?}"
    );
    assert!(errors.iter().any(|e| e.contains("$.colour")), "{errors:?}");
}

#[test]
fn contract_refuses_wrong_type() {
    let (_dir, c) = contract();
    let body = json!({
        "widgetId": 1,
        "recipients": {"signers": [{"routingOrder": "1"}]}
    });
    let errors = c.check_response(GET, 200, &body).unwrap_err();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors
            .iter()
            .any(|e| e.contains("$.widgetId") && e.contains("expected string")),
        "{errors:?}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains("$.recipients.signers[0].routingOrder")
                && e.contains("expected integer")),
        "{errors:?}"
    );
    // A number that is not whole is not an integer.
    let body = json!({"recipients": {"signers": [{"routingOrder": 1.5}]}});
    assert!(c.check_response(GET, 200, &body).is_err());
}

#[test]
fn contract_checks_array_items() {
    let (_dir, c) = contract();
    let body = json!({
        "recipients": {"signers": [{"email": "a@example.invalid"}, {"email": 5}]}
    });
    let errors = c.check_response(GET, 200, &body).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].contains("$.recipients.signers[1].email"),
        "{errors:?}"
    );

    let body = json!({"recipients": {"signers": "everyone"}});
    let errors = c.check_response(GET, 200, &body).unwrap_err();
    assert!(
        errors[0].contains("$.recipients.signers") && errors[0].contains("expected array"),
        "{errors:?}"
    );

    // additionalProperties is a schema: every extra value is checked.
    let body = json!({"labels": {"colour": "blue", "size": 3}});
    let errors = c.check_response(GET, 200, &body).unwrap_err();
    assert!(errors[0].contains("$.labels.size"), "{errors:?}");
}

#[test]
fn contract_error_status_uses_error_details() {
    let (_dir, c) = contract();
    // 404 has no entry of its own: errorDetails applies.
    let body = json!({"errorCode": "WIDGET_NOT_FOUND", "message": "No such widget."});
    assert_eq!(c.check_response(GET, 404, &body), Ok(()));
    let errors = c
        .check_response(GET, 404, &json!({"errorCode": "X", "trace": "t"}))
        .unwrap_err();
    assert!(errors[0].contains("$.trace"), "{errors:?}");
    // A declared error status uses its own schema (errorDetails here too).
    assert_eq!(c.check_response(GET, 400, &body), Ok(()));
}

#[test]
fn contract_refuses_undeclared_success_status() {
    let (_dir, c) = contract();
    let errors = c.check_response(GET, 201, &json!({})).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].contains("201") && errors[0].contains(GET),
        "{errors:?}"
    );
}

/// Loads a contract written by hand, for shapes the fixture spec lacks.
fn hand_contract(yaml: &str) -> (tempfile::TempDir, Contract) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("esignature.yaml");
    std::fs::write(&path, yaml).unwrap();
    let contract = Contract::load(&path).unwrap();
    (dir, contract)
}

const HAND: &str = r#"
swagger: '2.0'
paths:
  /things:
    get:
      operationId: Things_Get
      responses:
        '200':
          schema:
            $ref: '#/definitions/thing'
definitions:
  thing:
    properties:
      state:
        type: string
        enum: [open, closed]
      count:
        type: integer
      tags:
        type: array
      loose:
        type: object
      odd: {}
      blob:
        type: file
"#;

#[test]
fn contract_fails_closed_on_unreadable_schemas() {
    let (_dir, c) = hand_contract(HAND);
    // A schema with properties but no type is an object.
    assert!(
        c.check_response("Things_Get", 200, &json!({"state": "open"}))
            .is_ok()
    );
    assert!(c.check_response("Things_Get", 200, &json!("open")).is_err());
    // A value outside the enum.
    let errors = c
        .check_response("Things_Get", 200, &json!({"state": "ajar"}))
        .unwrap_err();
    assert!(errors.iter().any(|e| e.contains("$.state")), "{errors:?}");
    // An integer is a whole JSON integer, not 1.0.
    assert!(
        c.check_response("Things_Get", 200, &json!({"count": 1}))
            .is_ok()
    );
    assert!(
        c.check_response("Things_Get", 200, &json!({"count": 1.0}))
            .is_err()
    );
    // An array schema without items accepts only an empty array.
    assert!(
        c.check_response("Things_Get", 200, &json!({"tags": []}))
            .is_ok()
    );
    assert!(
        c.check_response("Things_Get", 200, &json!({"tags": ["a"]}))
            .is_err()
    );
    // An object schema without properties or additionalProperties accepts no keys.
    assert!(
        c.check_response("Things_Get", 200, &json!({"loose": {}}))
            .is_ok()
    );
    assert!(
        c.check_response("Things_Get", 200, &json!({"loose": {"k": "v"}}))
            .is_err()
    );
    // A schema without a type or properties fails closed.
    assert!(
        c.check_response("Things_Get", 200, &json!({"odd": "x"}))
            .is_err()
    );
    // A file schema is never passed as JSON.
    assert!(
        c.check_response("Things_Get", 200, &json!({"blob": "x"}))
            .is_err()
    );
}
