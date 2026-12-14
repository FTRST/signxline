/// Why a PDF operation failed.
///
/// No variant carries text from the document, so an error can be logged.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum PdfError {
    /// The file can't be opened with the empty password.
    #[error("the PDF needs a password")]
    PasswordRequired,
    /// The file's encryption is invalid or of an unknown kind.
    #[error("the PDF's encryption is invalid or not supported")]
    UnsupportedEncryption,
    /// The file can't be parsed, even after repair, or pages or fields would be
    /// missing.
    #[error("the file is not a readable PDF")]
    Malformed,
    /// The file parses but has no pages.
    #[error("the PDF has no pages")]
    NoPages,
    /// There is no such page. Page numbers start at 1.
    #[error("page {page} does not exist, the PDF has {pages} page(s)")]
    PageOutOfRange { page: u32, pages: u32 },
    /// The requested width is 0, or the scale isn't a positive finite number.
    #[error("the requested image size is not valid")]
    InvalidSize,
    /// The requested image exceeds the size limit. The sizes are in pixels,
    /// and `u64` because a request can exceed what an image can have.
    #[error("the requested image of {width} x {height} pixels is too large")]
    ImageTooLarge { width: u64, height: u64 },
    /// The document exceeds one of the limits on what is read from it.
    #[error("the PDF is too complex")]
    TooComplex,
    /// The stamp text is blank or has a character that the stamp font lacks.
    #[error("the stamp text is blank or has a character that can't be drawn")]
    UnsupportedText,
    /// The file opened, but it can't be loaded for writing, or the written
    /// file failed its check.
    #[error("the PDF can't be rewritten")]
    CannotRewrite,
    /// A dependency panicked.
    #[error("internal error in the PDF engine")]
    Internal,
}
