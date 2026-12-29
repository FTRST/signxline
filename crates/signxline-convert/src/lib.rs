//! Conversion of documents to PDF (Plan 1.7 spec §8). signxline converts
//! nothing itself: [`Gotenberg`] has a sidecar do it, a process of its own,
//! and without one [`NoConverter`] accepts nothing.
//!
//! **The sidecar must run without outbound network.** A document can link to
//! addresses, and the sidecar would fetch them. signxline cannot see or
//! enforce that; whoever runs the sidecar must.

mod config;
mod form;
mod gotenberg;

use std::fmt;

use async_trait::async_trait;
use bytes::Bytes;

pub use config::{ConvertConfig, UrlError};
pub use gotenberg::Gotenberg;

/// A document to convert. `Debug` shows its content's length only.
#[derive(Clone)]
pub struct ConvertInput {
    /// Lower case, without the dot.
    pub file_extension: String,
    pub bytes: Bytes,
}

impl fmt::Debug for ConvertInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConvertInput")
            .field("file_extension", &self.file_extension)
            .field("bytes_len", &self.bytes.len())
            .finish()
    }
}

/// Why there is no PDF. It holds nothing of the document or the sidecar's
/// address.
#[derive(thiserror::Error, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConvertError {
    #[error("the format is not one the converter accepts")]
    Unsupported,
    #[error("the converter did not answer in time")]
    TimedOut,
    #[error("the converter could not be reached")]
    Unreachable,
    #[error("the converter answered {0}")]
    Status(u16),
    #[error("the converter's answer is not a PDF")]
    NotPdf,
    #[error("the PDF is larger than allowed")]
    TooLarge,
}

impl ConvertError {
    /// Whether it says nothing about the document, so that a later try can
    /// succeed. A sidecar that is busy or starting answers `429` or `5xx`.
    pub fn is_temporary(self) -> bool {
        match self {
            Self::TimedOut | Self::Unreachable => true,
            Self::Status(status) => status == 429 || status >= 500,
            Self::Unsupported | Self::NotPdf | Self::TooLarge => false,
        }
    }
}

#[test]
fn only_the_service_is_tried_again() {
    use ConvertError::*;
    for error in [TimedOut, Unreachable, Status(429), Status(503)] {
        assert!(error.is_temporary(), "{error}");
    }
    for error in [Unsupported, NotPdf, TooLarge, Status(400), Status(409)] {
        assert!(!error.is_temporary(), "{error}");
    }
}

/// Turns documents into PDFs.
#[async_trait]
pub trait Converter: Send + Sync {
    /// Change this when the conversion service or its options change.
    fn identity(&self) -> String {
        std::any::type_name::<Self>().to_owned()
    }

    /// Whether it takes documents of this extension (lower case, without the
    /// dot). Never for `pdf`, which needs no conversion.
    fn accepts(&self, file_extension: &str) -> bool;
    /// The PDF, of at most `max_bytes`; a larger one is
    /// [`ConvertError::TooLarge`].
    async fn convert(&self, input: &ConvertInput, max_bytes: u64) -> Result<Bytes, ConvertError>;
}

/// The converter when no sidecar is configured.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoConverter;

#[async_trait]
impl Converter for NoConverter {
    fn accepts(&self, _: &str) -> bool {
        false
    }

    async fn convert(&self, _: &ConvertInput, _: u64) -> Result<Bytes, ConvertError> {
        Err(ConvertError::Unsupported)
    }
}
