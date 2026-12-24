//! The preparation hook (spec §8.4): a [`Preparer`] takes the documents of
//! an envelope being sent and returns, per document, a prepared record (its
//! pages; later its anchors) or an error with the `documentId`. This plan's
//! [`HeaderCheck`] only checks the PDF header and returns no pages; Plan
//! 1.4b replaces it with the render worker. It gets PDFs only: what is not
//! one has been converted. A create
//! with `status=sent` runs it after intake and before its transaction, under
//! the send's budget (`api.send_budget_secs`, more with documents to convert); a timeout answers
//! `UNABLE_TO_LOAD_DOCUMENT` with the first document's `documentId` (Task 7,
//! D-0006).

use std::fmt;

use async_trait::async_trait;
use axum::body::Bytes;

use crate::error::ApiError;

/// The start of every PDF file (ISO 32000-2 §7.5.2). Intake checks it on
/// every document it receives, a draft's included (plan Task 7).
pub const PDF_HEADER: &[u8] = b"%PDF-";

/// One document to prepare. `Debug` shows the content's length only, never
/// a byte of it.
#[derive(Clone)]
pub struct PreparedInput {
    /// The caller's `documentId`.
    pub document_id: u32,
    /// The extension the document is read as (`pdf`).
    pub file_extension: String,
    /// The decoded content.
    pub bytes: Bytes,
}

impl fmt::Debug for PreparedInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedInput")
            .field("document_id", &self.document_id)
            .field("file_extension", &self.file_extension)
            .field("bytes_len", &self.bytes.len())
            .finish()
    }
}

/// A page's size, in PDF points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageSize {
    pub width: f64,
    pub height: f64,
}

/// A prepared document: its `documentId` and its pages (none yet from
/// [`HeaderCheck`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Prepared {
    pub document_id: u32,
    pub pages: Vec<PageSize>,
}

/// Prepares an envelope's documents for sending (spec §8.4). On failure it
/// returns the error to answer with and the `documentId` it is about.
#[async_trait]
pub trait Preparer: Send + Sync {
    async fn prepare(&self, docs: &[PreparedInput]) -> Result<Vec<Prepared>, (ApiError, u32)>;
}

/// The preparer of this plan: every document must start with `%PDF-`. The
/// first that does not is `PDF_VALIDATION_FAILED` with its `documentId`.
#[derive(Clone, Copy, Debug, Default)]
pub struct HeaderCheck;

#[async_trait]
impl Preparer for HeaderCheck {
    async fn prepare(&self, docs: &[PreparedInput]) -> Result<Vec<Prepared>, (ApiError, u32)> {
        docs.iter()
            .map(|doc| {
                if doc.bytes.starts_with(PDF_HEADER) {
                    Ok(Prepared {
                        document_id: doc.document_id,
                        pages: Vec::new(),
                    })
                } else {
                    let document_id = doc.document_id;
                    Err((ApiError::PdfValidationFailed { document_id }, document_id))
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Bytes;

    use super::{HeaderCheck, Prepared, PreparedInput, Preparer};
    use crate::error::ApiError;

    fn input(document_id: u32, bytes: &'static [u8]) -> PreparedInput {
        PreparedInput {
            document_id,
            file_extension: "pdf".to_owned(),
            bytes: Bytes::from_static(bytes),
        }
    }

    #[tokio::test]
    async fn header_check_accepts_pdf() {
        let docs = [input(1, b"%PDF-1.7\n%..."), input(7, b"%PDF-2.0")];
        assert_eq!(
            HeaderCheck.prepare(&docs).await.unwrap(),
            vec![
                Prepared {
                    document_id: 1,
                    pages: vec![]
                },
                Prepared {
                    document_id: 7,
                    pages: vec![]
                },
            ]
        );
    }

    #[tokio::test]
    async fn header_check_refuses_other_bytes() {
        let docs = [
            input(1, b"%PDF-1.7"),
            input(3, b"PDF-1.7"),
            input(4, b"not a pdf"),
        ];
        assert_eq!(
            HeaderCheck.prepare(&docs).await.unwrap_err(),
            (ApiError::PdfValidationFailed { document_id: 3 }, 3)
        );
        assert_eq!(
            HeaderCheck.prepare(&[input(9, b"")]).await.unwrap_err(),
            (ApiError::PdfValidationFailed { document_id: 9 }, 9)
        );
    }

    #[test]
    fn prepared_input_debug_holds_no_content() {
        let doc = input(5, b"%PDF-1.7 secret-marker-4711");
        let shown = format!("{doc:?}");
        assert!(!shown.contains("secret-marker"), "{shown}");
        assert!(!shown.contains("PDF"), "{shown}");
        assert!(!shown.contains("37, 80, 68, 70"), "{shown}");
        assert!(shown.contains("document_id: 5"), "{shown}");
        assert!(shown.contains("bytes_len: 27"), "{shown}");
    }
}
