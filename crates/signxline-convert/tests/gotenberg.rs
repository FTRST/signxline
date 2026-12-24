//! Conversion by a real Gotenberg (`make test-convert`). Without these
//! variables the tests are skipped:
//!
//! - `SIGNXLINE_TEST_GOTENBERG_URL`: one on a network without a way out, as
//!   signxline needs it run.
//! - `SIGNXLINE_TEST_GOTENBERG_OPEN_URL`: one on an ordinary network, which
//!   shows that a document does fetch what it links where nothing stops it.
//! - `SIGNXLINE_TEST_GOTENBERG_HOST` and `…_OPEN_HOST`: a service of the
//!   Docker host, at the gateway address of the network of each.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::Request;
use axum::http::header;
use axum::serve::ListenerExt;
use signxline_convert::{ConvertConfig, ConvertError, ConvertInput, Converter, Gotenberg};
use signxline_pdf::Document;
use tokio::net::TcpListener;

fn client(variable: &str) -> Option<Gotenberg> {
    let Ok(url) = std::env::var(variable) else {
        println!("skipped: {variable} unset");
        return None;
    };
    let config = ConvertConfig {
        gotenberg_url: Some(url),
        // The first conversion also starts the engine.
        timeout_secs: 120,
        ..ConvertConfig::default()
    };
    Some(Gotenberg::new(config.base_url().unwrap().unwrap(), &config).unwrap())
}

fn closed() -> Option<Gotenberg> {
    client("SIGNXLINE_TEST_GOTENBERG_URL")
}

fn input(file_extension: &str, content: &[u8]) -> ConvertInput {
    ConvertInput {
        file_extension: file_extension.to_owned(),
        bytes: Bytes::copy_from_slice(content),
    }
}

fn text(pdf: &Document) -> String {
    let pages = pdf.text().unwrap();
    let glyphs = pages.iter().flat_map(|page| &page.glyphs);
    glyphs.map(|glyph| glyph.text.as_str()).collect()
}

const DOCX: &[u8] = include_bytes!("fixtures/agreement.docx");
const XLSX: &[u8] = include_bytes!("fixtures/prices.xlsx");
const PNG: &[u8] = include_bytes!("fixtures/scan.png");

#[tokio::test]
async fn documents_keep_their_text() {
    let Some(client) = closed() else { return };
    for (extension, content, marker) in [
        ("html", &b"<p>marker-html</p>"[..], "marker-html"),
        ("docx", DOCX, "marker-docx"),
        ("xlsx", XLSX, "marker-xlsx"),
        ("txt", b"marker-txt", "marker-txt"),
        ("rtf", b"{\\rtf1 marker-rtf}", "marker-rtf"),
    ] {
        let pdf = client
            .convert(&input(extension, content), u64::MAX)
            .await
            .unwrap();
        let pdf = Document::open(pdf.to_vec()).unwrap();
        assert_eq!(pdf.pages().len(), 1, "{extension}");
        let text = text(&pdf);
        assert!(text.contains(marker), "{extension}: {text:?}");
        // What a Word form asks for stays a field.
        let fields = pdf.form_fields().unwrap();
        assert_eq!(
            fields.len(),
            usize::from(extension == "docx"),
            "{extension}"
        );
    }
}

/// No text is made up for a picture (D-0177).
#[tokio::test]
async fn an_image_becomes_a_page_without_text() {
    let Some(client) = closed() else { return };
    let pdf = client.convert(&input("png", PNG), u64::MAX).await.unwrap();
    let pdf = Document::open(pdf.to_vec()).unwrap();
    assert_eq!((pdf.pages().len(), text(&pdf).as_str()), (1, ""));
}

/// A listener on every address of the test host, and what it was asked for.
/// `connected` stands for a connection.
async fn listener() -> (u16, Arc<Mutex<Vec<String>>>) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind("0.0.0.0:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let connections = log.clone();
    let listener = listener.tap_io(move |_| {
        connections.lock().unwrap().push("connected".to_owned());
    });
    let paths = log.clone();
    let app = Router::new().fallback(move |req: Request| async move {
        paths.lock().unwrap().push(req.uri().path().to_owned());
        ([(header::CONTENT_TYPE, "text/css")], "p { color: red }")
    });
    tokio::spawn(async move { axum::serve(listener, app).await });
    (port, log)
}

#[tokio::test]
async fn a_linked_address_is_not_fetched() {
    let Some(closed) = closed() else { return };
    let Some(open) = client("SIGNXLINE_TEST_GOTENBERG_OPEN_URL") else {
        return;
    };
    let (port, log) = listener().await;
    // LibreOffice goes by the content, so the second is HTML to it.
    for extension in ["html", "rtf"] {
        let page = format!(
            "<html><head><link rel=\"stylesheet\" \
             href=\"http://host.docker.internal:{port}/{extension}.css\"></head>\
             <body><p>text</p></body></html>"
        );
        let document = input(extension, page.as_bytes());
        // It may convert without the sheet, or fail.
        let outcome = closed.convert(&document, u64::MAX).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(*log.lock().unwrap(), [""; 0], "{extension}: {outcome:?}");

        open.convert(&document, u64::MAX).await.unwrap();
        let seen = std::mem::take(&mut *log.lock().unwrap());
        // Gotenberg 9.16 refuses the second by itself, on any network.
        if extension == "html" {
            assert!(seen.contains(&"/html.css".to_owned()), "{seen:?}");
        }
    }
}

/// The Docker host has an address on most networks, internal ones included,
/// and with it all that listens there.
#[tokio::test]
async fn services_of_the_docker_host_are_out_of_reach() {
    let Some(closed) = closed() else { return };
    let open = client("SIGNXLINE_TEST_GOTENBERG_OPEN_URL").unwrap();
    let page = |variable: &str| {
        let host = std::env::var(variable).unwrap();
        let page = format!("<link rel=\"stylesheet\" href=\"{host}/a.css\"><p>text</p>");
        input("html", page.as_bytes())
    };
    // That the service answers at all. Gotenberg fetches through a proxy of
    // its own, which dials once: a connection that is refused or reset, as
    // seen once in some 200 runs, fails the page. The logs that
    // `make test-convert` prints name the reason.
    let there = page("SIGNXLINE_TEST_GOTENBERG_OPEN_HOST");
    let mut reached = open.convert(&there, u64::MAX).await;
    for _ in 0..2 {
        if reached.is_err() {
            tokio::time::sleep(Duration::from_secs(1)).await;
            reached = open.convert(&there, u64::MAX).await;
        }
    }
    reached.expect("the service answers");
    let there = page("SIGNXLINE_TEST_GOTENBERG_HOST");
    for _ in 0..3 {
        let outcome = closed.convert(&there, u64::MAX).await;
        assert!(
            outcome == Err(ConvertError::Status(409)),
            "reached, or another error"
        );
    }
}
