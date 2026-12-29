//! The client against a stand-in for Gotenberg on loopback.
//! `tests/gotenberg.rs` has the real one.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::Request;
use axum::http::{Response, StatusCode, header};
use signxline_convert::{
    ConvertConfig, ConvertError, ConvertInput, Converter, Gotenberg, NoConverter,
};
use tokio::net::TcpListener;

const PDF: &[u8] = b"%PDF-1.7 converted";

struct Got {
    path: String,
    content_type: String,
    body: Vec<u8>,
}

/// Answers every request with `status` and `body` after `delay`. Gives its
/// base URL and what it got.
async fn fake(
    status: StatusCode,
    body: &'static [u8],
    delay: Duration,
) -> (String, Arc<Mutex<Vec<Got>>>) {
    let got = Arc::new(Mutex::new(Vec::new()));
    let log = got.clone();
    let app = Router::new().fallback(move |req: Request| async move {
        let (parts, content) = req.into_parts();
        let content = to_bytes(content, usize::MAX).await.unwrap().to_vec();
        log.lock().unwrap().push(Got {
            path: parts.uri.path().to_owned(),
            content_type: parts.headers["content-type"].to_str().unwrap().to_owned(),
            body: content,
        });
        tokio::time::sleep(delay).await;
        Response::builder()
            .status(status)
            // Followed only by a redirect.
            .header(header::LOCATION, "/elsewhere")
            .body(Body::from(body))
            .unwrap()
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/base", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, got)
}

fn client(url: &str, max_output_bytes: u64) -> Gotenberg {
    let config = ConvertConfig {
        gotenberg_url: Some(url.to_owned()),
        timeout_secs: 1,
        max_output_bytes,
        ..ConvertConfig::default()
    };
    Gotenberg::new(config.base_url().unwrap().unwrap(), &config).unwrap()
}

fn input(file_extension: &str) -> ConvertInput {
    ConvertInput {
        file_extension: file_extension.to_owned(),
        bytes: Bytes::from_static(b"CONTENT\r\n--signxline-\r\n"),
    }
}

#[test]
fn an_upgrade_changes_the_identity() {
    let identity = |version: Option<&str>| {
        let config = ConvertConfig {
            gotenberg_version: version.map(str::to_owned),
            ..ConvertConfig::default()
        };
        Gotenberg::new("http://gotenberg:3000".to_owned(), &config)
            .unwrap()
            .identity()
    };
    assert_eq!(identity(Some("8.1")), identity(Some("8.1")));
    assert_ne!(identity(Some("8.1")), identity(Some("8.2")));
    assert_ne!(identity(None), identity(Some("8.1")));
}

#[tokio::test]
async fn each_format_takes_its_route() {
    let (url, got) = fake(StatusCode::OK, PDF, Duration::ZERO).await;
    let client = client(&url, 1000);
    let office = [
        "docx", "doc", "xlsx", "xls", "pptx", "odt", "rtf", "txt", "png", "jpg", "jpeg",
    ];
    for extension in ["html", "htm"].into_iter().chain(office) {
        assert!(client.accepts(extension), "{extension}");
        assert_eq!(
            client.convert(&input(extension), u64::MAX).await.unwrap(),
            PDF
        );
        let got = got.lock().unwrap().pop().unwrap();
        let boundary = got
            .content_type
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap();
        let (path, option, file) = if office.contains(&extension) {
            let file = format!("document.{}", extension.replace("jpeg", "jpg"));
            ("libreoffice/convert", "exportFormFields", file)
        } else {
            let option = "failOnResourceLoadingFailed";
            ("chromium/convert/html", option, "index.html".to_owned())
        };
        assert_eq!(got.path, format!("/base/forms/{path}"));
        let expected = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{option}\"\r\n\r\ntrue\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"files\"; \
             filename=\"{file}\"\r\n\r\nCONTENT\r\n--signxline-\r\n\r\n--{boundary}--\r\n"
        );
        assert_eq!(String::from_utf8(got.body).unwrap(), expected);
    }
    for extension in ["pdf", "exe", "DOCX", ""] {
        assert!(!client.accepts(extension), "{extension}");
        let refused = client.convert(&input(extension), u64::MAX).await;
        assert_eq!(refused, Err(ConvertError::Unsupported));
    }
    assert!(got.lock().unwrap().is_empty());
}

#[tokio::test]
async fn failures() {
    let exact = PDF.len() as u64;
    let error = StatusCode::INTERNAL_SERVER_ERROR;
    // Not followed: the document would go elsewhere.
    let redirect = StatusCode::TEMPORARY_REDIRECT;
    for (status, body, max, expected) in [
        (StatusCode::OK, PDF, exact, Ok(Bytes::from_static(PDF))),
        (StatusCode::OK, PDF, exact - 1, Err(ConvertError::TooLarge)),
        (StatusCode::OK, b"<html>", 1000, Err(ConvertError::NotPdf)),
        (StatusCode::OK, b"", 1000, Err(ConvertError::NotPdf)),
        (error, PDF, 1000, Err(ConvertError::Status(500))),
        (redirect, PDF, 1000, Err(ConvertError::Status(307))),
    ] {
        let (url, got) = fake(status, body, Duration::ZERO).await;
        assert_eq!(
            client(&url, max).convert(&input("docx"), u64::MAX).await,
            expected
        );
        assert_eq!(got.lock().unwrap().len(), 1);
    }
    let (url, _) = fake(StatusCode::OK, PDF, Duration::from_secs(5)).await;
    let late = client(&url, 1000).convert(&input("html"), u64::MAX).await;
    assert_eq!(late, Err(ConvertError::TimedOut));
    let nobody = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", nobody.local_addr().unwrap());
    drop(nobody);
    let gone = client(&url, 1000).convert(&input("html"), u64::MAX).await;
    assert_eq!(gone, Err(ConvertError::Unreachable));
}

/// The caller's limit holds beside the configured one: the smaller counts.
#[tokio::test]
async fn the_smaller_limit_counts() {
    let (url, _) = fake(StatusCode::OK, PDF, Duration::ZERO).await;
    let exact = PDF.len() as u64;
    for (configured, given, fits) in [
        (1000, exact, true),
        (1000, exact - 1, false),
        (exact - 1, 1000, false),
    ] {
        let answer = client(&url, configured)
            .convert(&input("docx"), given)
            .await;
        let expected = if fits {
            Ok(Bytes::from_static(PDF))
        } else {
            Err(ConvertError::TooLarge)
        };
        assert_eq!(answer, expected, "{configured} {given}");
    }
}

#[tokio::test]
async fn without_a_sidecar_nothing_is_accepted() {
    for extension in ["pdf", "docx", "html"] {
        assert!(!NoConverter.accepts(extension));
    }
    let refused = NoConverter.convert(&input("docx"), u64::MAX).await;
    assert_eq!(refused, Err(ConvertError::Unsupported));
}

#[test]
fn debug_holds_no_content() {
    let shown = format!("{:?}", input("docx"));
    assert!(
        !shown.contains("CONTENT") && shown.contains("bytes_len"),
        "{shown}"
    );
}

#[test]
fn defaults() {
    let config: ConvertConfig = serde_json::from_str("{}").unwrap();
    assert_eq!(config, ConvertConfig::default());
    assert_eq!(
        (config.timeout_secs, config.max_output_bytes),
        (30, 50 << 20)
    );
    assert!(serde_json::from_str::<ConvertConfig>(r#"{"url": "x"}"#).is_err());
}
