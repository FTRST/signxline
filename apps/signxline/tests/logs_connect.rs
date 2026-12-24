//! No HMAC secret, document or query of a receiver's URL in the logs (Plan
//! 1.7): messages that fail for good, and a conversion that fails, with the
//! log of every crate captured at every level. A binary of its own, as
//! `logs_envelopes.rs` says.

mod common;
#[path = "../../../crates/signxline-connect/tests/receiver/mod.rs"]
mod receiver;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::rest::rest;
use receiver::Receiver;
use serde_json::json;
use signxline::server::serve;
use signxline::worker::handlers;
use signxline::{ServeRole, telemetry};
use signxline_oauth::random;
use tokio_util::sync::CancellationToken;

fn captured_log() -> String {
    let buf = tracing_test::internal::global_buf().lock().unwrap().clone();
    String::from_utf8_lossy(&buf).into_owned()
}

#[tokio::test]
#[tracing_test::traced_test]
async fn failures_log_no_secret() {
    let hook = Receiver::start(StatusCode::INTERNAL_SERVER_ERROR).await;
    let sidecar = Receiver::start(StatusCode::INTERNAL_SERVER_ERROR).await;
    let e = rest(|config| {
        config.connect.allow_private_targets = true;
        config.convert.gotenberg_url = Some(sidecar.url(""));
    })
    .await;
    let token = random::token().expose().to_owned();
    let content = random::token().expose().to_owned();
    let key = e.call(Method::POST, "/connect/secret", json!({})).await;
    let secret = key["secrets"][0].as_str().unwrap().to_owned();
    let configuration = json!({
        "configurationType": "custom",
        "name": "x",
        "urlToPublishTo": hook.url(&format!("/in?token={token}")),
        "allowEnvelopePublish": "true",
        "allUsers": "true",
        "includeHMAC": "true",
        "includeDocuments": "true",
        // One attempt, then it gives up.
        "requiresAcknowledgement": "false",
        "events": ["envelope-sent"],
        "eventData": {"version": "restv2.1"},
    });
    e.call(Method::POST, "/connect", configuration).await;
    let envelope = |name: &str, bytes: String| {
        json!({
            "status": "sent",
            "documents": [{
                "documentId": "1", "name": name, "documentBase64": STANDARD.encode(bytes),
            }],
            "recipients": {"signers": [{
                "recipientId": "1", "name": "Ann", "email": "ann@example.test",
            }]},
        })
    };
    let pdf = envelope("a.pdf", format!("%PDF-1.7 {content}"));
    e.call(Method::POST, "/envelopes", pdf).await;
    let word = envelope("a.doc", content.clone());
    let (status, _) = e.send(Method::POST, "/envelopes", word).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(sidecar.requests().len(), 1);

    let stop = CancellationToken::new();
    let jobs = handlers(&e.app.config.api);
    let run = serve(e.app.clone(), ServeRole::Worker, jobs, stop.clone());
    let workers = tokio::spawn(run);
    for _ in 0..400 {
        if captured_log().contains("giving up") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    stop.cancel();
    workers.await.unwrap().unwrap();

    let log = captured_log();
    for line in ["giving up", "a document was not converted"] {
        assert!(log.contains(line), "the log lacks {line:?}");
    }
    let metrics = telemetry::metrics_handle().render();
    let line = "signxline_connect_deliveries_total{result=\"failed\"} 1";
    assert!(metrics.contains(line), "{metrics}");
    let got = hook.requests();
    assert_eq!(got.len(), 1);
    let signature = got[0].headers["x-docusign-signature-1"].to_str().unwrap();
    for (what, value) in [
        ("the URL's token", token),
        ("the HMAC secret", secret),
        ("the signature", signature.to_owned()),
        ("the document's base64", STANDARD.encode(&content)),
        ("the document", content),
    ] {
        assert!(!log.contains(&value), "{what} is in the log");
    }
}
