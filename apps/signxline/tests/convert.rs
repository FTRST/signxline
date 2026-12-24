//! Conversion through the whole server with a real Gotenberg (Plan 1.7,
//! done-when 5). Skipped without `SIGNXLINE_TEST_GOTENBERG_URL`, which
//! `make test-convert` sets.

mod common;

use axum::http::Method;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::rest::rest;
use serde_json::json;
use signxline_core::EnvelopeId;
use signxline_core::envelope::EnvelopeStatus;
use signxline_pdf::Document;
use signxline_store::Viewer;

const DOCUMENTS: [(&str, &str, &[u8]); 3] = [
    ("html", "marker-html", b"<p>marker-html</p>"),
    (
        "docx",
        "marker-docx",
        include_bytes!("../../../crates/signxline-convert/tests/fixtures/agreement.docx"),
    ),
    (
        "xlsx",
        "marker-xlsx",
        include_bytes!("../../../crates/signxline-convert/tests/fixtures/prices.xlsx"),
    ),
];

/// The server gives its converter the limits of `convert`.
#[tokio::test]
async fn the_time_limit_of_the_configuration_counts() {
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", silent.local_addr().unwrap());
    let e = rest(|config| {
        config.convert.gotenberg_url = Some(url);
        config.convert.timeout_secs = 1;
    })
    .await;
    let body = json!({
        "status": "sent",
        "documents": [{
            "documentId": "1", "name": "a.txt", "documentBase64": STANDARD.encode("text"),
        }],
        "recipients": {"signers": [{
            "recipientId": "1", "name": "Ann", "email": "ann@example.test",
        }]},
    });
    let start = std::time::Instant::now();
    let (_, answer) = e.send(Method::POST, "/envelopes", body).await;
    assert_eq!(answer["errorCode"], "UNABLE_TO_LOAD_DOCUMENT");
    // The default is 30 s.
    assert!(start.elapsed() < std::time::Duration::from_secs(15));
}

#[tokio::test]
async fn html_word_and_excel_are_sent_as_pdfs() {
    let Ok(url) = std::env::var("SIGNXLINE_TEST_GOTENBERG_URL") else {
        println!("skipped: SIGNXLINE_TEST_GOTENBERG_URL unset");
        return;
    };
    let e = rest(|config| config.convert.gotenberg_url = Some(url)).await;
    let documents: Vec<_> = DOCUMENTS
        .iter()
        .zip(1..)
        .map(|((extension, _, content), id)| {
            json!({
                "documentId": id.to_string(),
                "name": format!("document.{extension}"),
                "documentBase64": STANDARD.encode(content),
            })
        })
        .collect();
    // Sent as it is created, and as a draft first.
    for status in ["sent", "created"] {
        let body = json!({
            "status": status,
            "documents": documents,
            "recipients": {"signers": [{
                "recipientId": "1", "name": "Ann", "email": "ann@example.test",
            }]},
        });
        let answer = e.call(Method::POST, "/envelopes", body).await;
        let id = answer["envelopeId"].as_str().unwrap();
        if status == "created" {
            let send = json!({"status": "sent"});
            e.call(Method::PUT, &format!("/envelopes/{id}"), send).await;
        }

        let id: EnvelopeId = id.parse().unwrap();
        let viewer = Viewer {
            user: e.admin,
            admin: true,
        };
        let mut tx = e.app.store.begin().await.unwrap();
        let envelope = tx.get_envelope(e.account, id, &viewer).await.unwrap();
        assert_eq!(envelope.unwrap().status, EnvelopeStatus::Sent);
        let rows = tx.documents(e.account, &viewer, id).await.unwrap();
        assert_eq!(rows.len(), DOCUMENTS.len());
        for (row, (extension, marker, content)) in rows.iter().zip(DOCUMENTS) {
            let source = row.source.as_ref().unwrap();
            assert_eq!(
                (row.file_extension.as_str(), &*source.file_extension),
                ("pdf", extension)
            );
            let mut blobs = Vec::new();
            for blob in [row.blob_id, source.blob_id] {
                let meta = tx.get_blob_meta(e.account, blob).await.unwrap().unwrap();
                blobs.push(e.app.blobs.get(&e.owner, &meta).await.unwrap());
            }
            assert_eq!(blobs[1], content);
            let pdf = Document::open(blobs.swap_remove(0)).unwrap();
            let pages = pdf.text().unwrap();
            let glyphs = pages.iter().flat_map(|page| &page.glyphs);
            let text: String = glyphs.map(|glyph| glyph.text.as_str()).collect();
            assert!(text.contains(marker), "{extension}: {text:?}");
        }
        tx.rollback().await.unwrap();
    }
}
