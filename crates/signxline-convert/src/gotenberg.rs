//! The client of a Gotenberg sidecar (spec §8.2).

use std::time::Duration;

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use reqwest::header::CONTENT_TYPE;
use reqwest::redirect::Policy;

use crate::config::ConvertConfig;
use crate::form::Form;
use crate::{ConvertError, ConvertInput, Converter};

/// What Chromium converts.
const HTML: &[&str] = &["html", "htm"];

/// What LibreOffice converts. Images too: signxline never decodes one itself
/// (D-0177).
const OFFICE: &[&str] = &[
    "docx", "doc", "xlsx", "xls", "pptx", "odt", "rtf", "txt", "png", "jpg", "jpeg",
];

/// Has a Gotenberg sidecar convert documents.
#[derive(Clone, Debug)]
pub struct Gotenberg {
    http: reqwest::Client,
    base_url: String,
    version: Option<String>,
    max_output_bytes: u64,
}

impl Gotenberg {
    /// The client of the sidecar at `base_url`, which is
    /// [`ConvertConfig::base_url`]'s. The address is the operator's, usually
    /// a private one, so Connect's address guard has no place here.
    pub fn new(base_url: String, config: &ConvertConfig) -> Result<Gotenberg, reqwest::Error> {
        let mut http = reqwest::Client::builder()
            .user_agent(concat!("signxline-convert/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(config.timeout_secs))
            // Documents go to the sidecar and nowhere else.
            .redirect(Policy::none())
            .no_proxy();
        if base_url.starts_with("http:") {
            // Nothing to verify, as no redirect is followed. By default the
            // client can't be made on a system without root certificates.
            http = http.tls_certs_only([]);
        }
        Ok(Gotenberg {
            http: http.build()?,
            base_url,
            version: config.gotenberg_version.clone(),
            max_output_bytes: config.max_output_bytes,
        })
    }
}

#[async_trait]
impl Converter for Gotenberg {
    fn identity(&self) -> String {
        format!(
            "gotenberg-v1:{:?}",
            (&self.base_url, &self.version, self.max_output_bytes)
        )
    }

    fn accepts(&self, file_extension: &str) -> bool {
        HTML.contains(&file_extension) || OFFICE.contains(&file_extension)
    }

    async fn convert(&self, input: &ConvertInput, max_bytes: u64) -> Result<Bytes, ConvertError> {
        let extension = input.file_extension.as_str();
        let (route, form) = if HTML.contains(&extension) {
            let form = Form::new()
                .field("failOnResourceLoadingFailed", "true")
                .file("index.html", &input.bytes);
            ("chromium/convert/html", form)
        } else if OFFICE.contains(&extension) {
            let extension = if extension == "jpeg" {
                "jpg"
            } else {
                extension
            };
            let form = Form::new()
                .field("exportFormFields", "true")
                .file(&format!("document.{extension}"), &input.bytes);
            ("libreoffice/convert", form)
        } else {
            return Err(ConvertError::Unsupported);
        };
        let (content_type, body) = form.finish();
        let mut answer = self
            .http
            .post(format!("{}/forms/{route}", self.base_url))
            .header(CONTENT_TYPE, content_type)
            .body(body)
            .send()
            .await
            .map_err(failure)?;
        if !answer.status().is_success() {
            return Err(ConvertError::Status(answer.status().as_u16()));
        }
        // Read piece by piece, so that no more than the cap is ever held.
        let max_bytes = max_bytes.min(self.max_output_bytes);
        let mut pdf = BytesMut::new();
        while let Some(chunk) = answer.chunk().await.map_err(failure)? {
            if (pdf.len() + chunk.len()) as u64 > max_bytes {
                return Err(ConvertError::TooLarge);
            }
            pdf.extend_from_slice(&chunk);
        }
        if !pdf.starts_with(b"%PDF-") {
            return Err(ConvertError::NotPdf);
        }
        Ok(pdf.freeze())
    }
}

fn failure(e: reqwest::Error) -> ConvertError {
    if e.is_timeout() {
        ConvertError::TimedOut
    } else {
        ConvertError::Unreachable
    }
}
