//! Conversion through the whole server with a real Gotenberg (Plan 1.7,
//! done-when 5). Skipped without `SIGNXLINE_TEST_GOTENBERG_URL`, which
//! `make test-convert` sets.

mod common;

use axum::http::Method;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::rest::rest;
use serde_json::{Value, json};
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
        let envelope = tx
            .get_envelope(
                e.account,
                id,
                &viewer,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap();
        assert_eq!(envelope.unwrap().status, EnvelopeStatus::Sent);
        let rows = tx
            .documents(
                e.account,
                &viewer,
                id,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap();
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

/// Plan 1.4b Task 13a (spec §9.5, conformance scenario 2): anchor tabs are
/// placed on the PDFs that documents of other formats were converted to,
/// when sent as created and when a draft is sent.
#[tokio::test]
async fn anchor_tabs_placed_on_converted_documents() {
    let Ok(url) = std::env::var("SIGNXLINE_TEST_GOTENBERG_URL") else {
        println!("skipped: SIGNXLINE_TEST_GOTENBERG_URL unset");
        return;
    };
    let e = rest(|config| config.convert.gotenberg_url = Some(url)).await;
    let documents: Vec<_> = DOCUMENTS[..2]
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
    let anchors: Vec<_> = DOCUMENTS[..2]
        .iter()
        .map(|(_, marker, _)| json!({"anchorString": marker}))
        .collect();
    // Sent as it is created, and as a draft first.
    for status in ["sent", "created"] {
        let body = json!({
            "status": status,
            "documents": documents,
            "recipients": {"signers": [{
                "recipientId": "1", "name": "Ann", "email": "ann@example.test",
                "tabs": {"signHereTabs": anchors},
            }]},
        });
        let answer = e.call(Method::POST, "/envelopes", body).await;
        let id = answer["envelopeId"].as_str().unwrap().to_owned();
        if status == "created" {
            let send = json!({"status": "sent"});
            e.call(Method::PUT, &format!("/envelopes/{id}"), send).await;
        }

        let path = format!("/envelopes/{id}");
        let envelope = e.call(Method::GET, &path, Value::Null).await;
        assert_eq!(envelope["status"], "sent", "{status}");
        let path = format!("/envelopes/{id}/recipients/1/tabs");
        let tabs = e.call(Method::GET, &path, Value::Null).await;
        let signs = tabs["signHereTabs"].as_array().unwrap();
        assert_eq!(signs.len(), 2, "{status}: {tabs}");
        let mut on: Vec<_> = signs
            .iter()
            .map(|tab| tab["documentId"].as_str().unwrap())
            .collect();
        on.sort_unstable();
        assert_eq!(on, ["1", "2"], "{status}: {tabs}");
        for tab in signs {
            assert_eq!(tab["pageNumber"], "1", "{status}: {tab}");
            for position in ["xPosition", "yPosition"] {
                let value = tab[position].as_str().unwrap();
                assert!(value.parse::<i64>().is_ok(), "{status}: {tab}");
            }
        }
        for document in ["1", "2"] {
            let path = format!("/envelopes/{id}/documents/{document}/pages");
            let pages = e.call(Method::GET, &path, Value::Null).await;
            let count = pages["pages"].as_array().map(Vec::len);
            assert_eq!(count, Some(1), "{status}: document {document}");
        }
    }
}
