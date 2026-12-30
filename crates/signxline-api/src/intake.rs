//! Document intake of `POST /envelopes` (spec §8.3, plan Task 7, D-0006).
//!
//! [`check_documents`] checks the listed documents of a definition: at most
//! [`MAX_ITEMS`](crate::model::MAX_ITEMS) (`INVALID_REQUEST_PARAMETER`); a
//! `documentId` checked by [`caller_id`] (`INVALID_REQUEST_PARAMETER`) and
//! unique (`DUPLICATE_DOCUMENT_ID`); `fileExtension` defaulting from `name`
//! when that ends in a known one ([`KNOWN_EXTENSIONS`]), then `pdf`, and what is neither `pdf` nor
//! accepted by the converter refused (`UNSUPPORTED_FILE_TYPE`); `order` defaulting to the position (from 1).
//!
//! [`receive`] then gets each document's content, from its `documentBase64`
//! or from the multipart part that names it, and counts decoded bytes: each
//! document against `api.document_max_bytes`, the running sum against
//! `api.envelope_max_bytes`, all before any blob is written; over a limit is
//! `413` `REQUEST_TOO_LARGE`. Inline documents are counted from the length
//! of their base64 text (line breaks and other ASCII whitespace in it are
//! ignored) before they are decoded, and a part is counted as it
//! is read: reading stops at the first chunk that passes a limit. A part
//! takes its `documentId` from the `documentid` parameter of its own
//! `Content-Disposition` (disposition `form-data` or `file`, the parameter
//! name in any case); a part without one, naming no listed document, naming
//! one twice, or naming one that has `documentBase64` is
//! `INVALID_REQUEST_PARAMETER`. For a definition made from composite
//! templates a part names its document through [`PartNames`]: by its item's
//! `compositeTemplateId`, when the part gives one, and the `documentId` it
//! was sent with. A listed document with no content is
//! `NO_DOCUMENT_RECEIVED`, and so is an empty one that is no `pdf`. A `pdf`
//! that does not start with `%PDF-` is `PDF_VALIDATION_FAILED`, and an Office
//! file or picture that does not start as its format does
//! `UNABLE_TO_LOAD_DOCUMENT`; the rest shows when it is converted, on send.
//! Every step runs outside any transaction.
//!
//! [`put_all`] writes the blobs; [`discard`] deletes
//! them again. Clean-up is explicit, never in `Drop`: a request deletes the
//! blobs it put only for a failure that happens before it calls `commit`, and
//! the blobs it replaced or removed only after its commit succeeded.
//!
//! The document operations ([`crate::documents`]) check and decode what they
//! receive with the same functions; [`request_file_name`] reads the name of a
//! document sent as the body itself.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;

use axum::body::Bytes;
use axum::extract::Multipart;
use axum::extract::multipart::MultipartError;
use axum::http::{HeaderMap, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_PAD_INDIFFERENT;
use signxline_convert::Converter;
use signxline_core::envelope::caller_id;
use signxline_store::{Account, BlobMeta, Blobs};

use crate::config::ApiConfig;
use crate::error::ApiError;
use crate::html_definition::{HtmlSpec, Intake};
use crate::model::{DocumentInput, check_count};
use crate::prepare::PDF_HEADER;

/// The file extension of documents that need no conversion.
pub const PDF: &str = "pdf";
/// The extension of an HTML source kept as sent (Plan 2.4).
pub const HTML: &str = "html";

/// The endings of a document's name that are read as its file extension.
/// Any other text after a dot is part of the name, as in "Acme Inc.
/// Agreement" or "Contract v1.2"; the `%PDF-` header check then decides.
const KNOWN_EXTENSIONS: &[&str] = &[
    PDF, "bmp", "csv", "doc", "docm", "docx", "dot", "dotm", "dotx", "eml", "gif", "htm", "html",
    "jpeg", "jpg", "json", "key", "md", "msg", "numbers", "odp", "ods", "odt", "pages", "png",
    "pot", "potx", "pps", "ppsx", "ppt", "pptm", "pptx", "ps", "rtf", "svg", "tif", "tiff", "txt",
    "webp", "wpd", "wps", "xhtml", "xls", "xlsb", "xlsm", "xlsx", "xml", "xps", "zip",
];

/// The content type of a PDF.
pub const PDF_CONTENT_TYPE: &str = "application/pdf";

/// The content type of any other document, whatever the caller said it was.
pub const OTHER_CONTENT_TYPE: &str = "application/octet-stream";

/// The content type a document is stored and served with.
pub fn content_type(file_extension: &str) -> &'static str {
    if file_extension == PDF {
        PDF_CONTENT_TYPE
    } else {
        OTHER_CONTENT_TYPE
    }
}

/// `UNSUPPORTED_FILE_TYPE` for what is neither a PDF nor convertible.
pub(crate) fn check_extension(
    converter: &dyn Converter,
    file_extension: &str,
) -> Result<(), ApiError> {
    if file_extension == PDF || converter.accepts(file_extension) {
        Ok(())
    } else {
        Err(ApiError::UnsupportedFileType)
    }
}

/// Checks the start of a document's content (module documentation).
pub(crate) fn check_content(
    document_id: u32,
    file_extension: &str,
    bytes: &[u8],
) -> Result<(), ApiError> {
    if file_extension != PDF {
        if bytes.is_empty() {
            return Err(ApiError::NoDocumentReceived { document_id });
        }
        // LibreOffice goes by the content, and prints what it doesn't know as
        // text: an error page saved as `.docx` would be sent for signing.
        let start: &[u8] = match file_extension {
            "docx" | "xlsx" | "pptx" | "odt" => b"PK\x03\x04",
            "png" => b"\x89PNG\r\n\x1a\n",
            "jpg" | "jpeg" => b"\xff\xd8\xff",
            // `doc` and `xls` often hold RTF, HTML or text, and open.
            _ => b"",
        };
        if !bytes.starts_with(start) {
            return Err(ApiError::UnableToLoadDocument { document_id });
        }
    } else if !bytes.starts_with(PDF_HEADER) {
        return Err(ApiError::PdfValidationFailed { document_id });
    }
    Ok(())
}

/// One listed document, checked; its content not read yet. `Debug` shows
/// the length of an inline content's base64 text, never the text.
pub struct DocumentSpec {
    pub document_id: u32,
    pub name: String,
    pub file_extension: String,
    pub order: u32,
    pub transform_pdf_fields: bool,
    /// The `documentBase64` text, when the definition has one that is not
    /// empty.
    base64: Option<String>,
    /// `htmlDefinition`, checked; whether it applies depends on the bytes
    /// (Plan 2.4 spec §3).
    html: Option<Intake>,
}

impl DocumentSpec {
    /// Whether the document is an HTML source (`htmlDefinition` with HTML
    /// code), which has no bytes of its own.
    pub fn has_html_source(&self) -> bool {
        matches!(self.html, Some(Intake::Source(_)))
    }
}

impl fmt::Debug for DocumentSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocumentSpec")
            .field("document_id", &self.document_id)
            .field("name", &self.name)
            .field("file_extension", &self.file_extension)
            .field("order", &self.order)
            .field("transform_pdf_fields", &self.transform_pdf_fields)
            .field("base64_len", &self.base64.as_ref().map(String::len))
            .field("html", &self.html)
            .finish()
    }
}

/// A document with its decoded content. `Debug` shows the content's length,
/// never a byte of it.
#[derive(Clone)]
pub struct Received {
    pub document_id: u32,
    pub name: String,
    pub file_extension: String,
    pub order: u32,
    pub transform_pdf_fields: bool,
    pub bytes: Bytes,
    /// An HTML source (`htmlDefinition`): `bytes` are its HTML until
    /// [`crate::html_intake::read_sources`] reads it.
    pub html: Option<HtmlSpec>,
    /// Set by [`crate::html_intake::read_sources`] for an HTML source.
    pub reflow: Option<signxline_store::DocumentReflow>,
}

impl fmt::Debug for Received {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Received")
            .field("document_id", &self.document_id)
            .field("name", &self.name)
            .field("file_extension", &self.file_extension)
            .field("order", &self.order)
            .field("transform_pdf_fields", &self.transform_pdf_fields)
            .field("bytes_len", &self.bytes.len())
            .field("html", &self.html)
            .field("reflow", &self.reflow)
            .finish()
    }
}

/// Checks the listed documents (see the module documentation), in order.
pub fn check_documents(
    docs: Vec<DocumentInput>,
    converter: &dyn Converter,
) -> Result<Vec<DocumentSpec>, ApiError> {
    check_count(&docs)?;
    let mut seen = HashSet::new();
    let mut specs = Vec::with_capacity(docs.len());
    for (i, doc) in docs.into_iter().enumerate() {
        let raw = doc.document_id.unwrap_or_default();
        let document_id = caller_id(&raw).map_err(|_| ApiError::InvalidRequestParameter)?;
        if !seen.insert(document_id) {
            return Err(ApiError::DuplicateDocumentId { document_id });
        }
        let name = doc.name.unwrap_or_default();
        let html = doc
            .html_definition
            .map(|def| crate::html_definition::check(i, document_id, def))
            .transpose()?;
        let base64 = doc.document_base64.filter(|text| !text.is_empty());
        // An HTML source has no bytes of its own: it is laid out as a PDF.
        let file_extension = if let Some(Intake::Source(_)) = &html {
            if base64.is_some() {
                return Err(crate::html_definition::with_bytes(i));
            }
            if doc
                .file_extension
                .as_deref()
                .is_some_and(|e| !e.trim().is_empty())
            {
                return Err(crate::html_definition::beside(i, "fileExtension"));
            }
            PDF.to_owned()
        } else {
            let file_extension = file_extension(doc.file_extension.as_deref(), &name);
            check_extension(converter, &file_extension)?;
            file_extension
        };
        let order = match doc.order.as_deref() {
            None | Some("") => {
                u32::try_from(i + 1).map_err(|_| ApiError::InvalidRequestParameter)?
            }
            Some(raw) => caller_id(raw).map_err(|_| ApiError::InvalidRequestParameter)?,
        };
        specs.push(DocumentSpec {
            document_id,
            name,
            file_extension,
            order,
            transform_pdf_fields: doc.transform_pdf_fields.unwrap_or(false),
            base64,
            html,
        });
    }
    Ok(specs)
}

/// The extension a document is read as, lower case: `given` without a
/// leading dot, else the part of `name` after its last dot when that is one of
/// [`KNOWN_EXTENSIONS`], else `pdf`.
pub(crate) fn file_extension(given: Option<&str>, name: &str) -> String {
    let given = given.map(str::trim).filter(|e| !e.is_empty());
    if let Some(e) = given {
        return e.trim_start_matches('.').to_ascii_lowercase();
    }
    name.rsplit_once('.')
        .map(|(_, e)| e.trim().to_ascii_lowercase())
        .filter(|e| KNOWN_EXTENSIONS.contains(&e.as_str()))
        .unwrap_or_else(|| PDF.to_owned())
}

/// The decoded bytes counted so far, against the two limits.
pub(crate) struct Budget {
    document_max: u64,
    envelope_max: u64,
    total: u64,
}

impl Budget {
    pub(crate) fn new(config: &ApiConfig) -> Budget {
        Budget {
            document_max: config.document_max_bytes,
            envelope_max: config.envelope_max_bytes,
            total: 0,
        }
    }

    /// Whether one more document of `len` bytes fits.
    pub(crate) fn fits(&self, len: u64) -> Result<(), ApiError> {
        if len > self.document_max || self.total.saturating_add(len) > self.envelope_max {
            return Err(ApiError::RequestTooLarge);
        }
        Ok(())
    }

    /// Counts one more document of `len` bytes, if it fits.
    fn add(&mut self, len: u64) -> Result<(), ApiError> {
        self.fits(len)?;
        self.total += len;
        Ok(())
    }
}

/// The number of bytes `text` decodes to, from its length alone: six bits a
/// character, without whitespace and the trailing padding. Exact for valid base64; text
/// that is not valid fails when it is decoded.
pub fn decoded_len(text: &str) -> u64 {
    let digits = || text.bytes().filter(|b| !b.is_ascii_whitespace());
    let padding = digits().rev().take(2).take_while(|&b| b == b'=').count();
    let chars = (digits().count() - padding) as u64;
    chars * 6 / 8
}

/// Gets every listed document's content within the limits (see the module
/// documentation). `parts` is the rest of a multipart body after its first
/// part, the definition; `None` for a JSON body.
pub async fn receive(
    config: &ApiConfig,
    specs: Vec<DocumentSpec>,
    parts: Option<&mut Multipart>,
    names: Option<&PartNames>,
) -> Result<Vec<Received>, ApiError> {
    let mut budget = Budget::new(config);
    for spec in &specs {
        if let Some(text) = &spec.base64 {
            budget.add(decoded_len(text))?;
        }
    }
    let mut from_parts = match parts {
        Some(parts) => read_parts(parts, &specs, names, &mut budget).await?,
        None => HashMap::new(),
    };
    let mut received = Vec::with_capacity(specs.len());
    for (i, spec) in specs.into_iter().enumerate() {
        let DocumentSpec {
            document_id,
            name,
            file_extension,
            order,
            transform_pdf_fields,
            base64,
            html,
        } = spec;
        let part = from_parts.remove(&document_id);
        if let Some(intake) = html {
            let has_bytes = base64.is_some() || part.is_some();
            if let Some(spec) = intake.resolve(i, has_bytes)? {
                // Read and laid out in the render worker by the caller
                // (`html_intake::read_sources`); the source's own limit
                // (2 MiB) is the reader's.
                received.push(Received {
                    document_id,
                    name,
                    file_extension: HTML.to_owned(),
                    order,
                    transform_pdf_fields,
                    bytes: Bytes::from(spec.source.clone().into_bytes()),
                    html: Some(HtmlSpec {
                        source: String::new(),
                        ..spec
                    }),
                    reflow: None,
                });
                continue;
            }
        }
        let bytes = match (base64, part) {
            (Some(text), _) => Bytes::from(decode(&text, i)?),
            (None, Some(bytes)) => bytes,
            (None, None) => return Err(ApiError::NoDocumentReceived { document_id }),
        };
        // Counted before decoding; checked once more on what was decoded.
        if bytes.len() as u64 > config.document_max_bytes {
            return Err(ApiError::RequestTooLarge);
        }
        check_content(document_id, &file_extension, &bytes)?;
        received.push(Received {
            document_id,
            name,
            file_extension,
            order,
            transform_pdf_fields,
            bytes,
            html: None,
            reflow: None,
        });
    }
    Ok(received)
}

/// Decodes the inline content of the `index`th document, without the ASCII
/// whitespace in it: many encoders wrap base64 at 60 or 76 characters. Text that is not
/// base64 is `INVALID_REQUEST_BODY` with the field's path, never its text.
pub(crate) fn decode(text: &str, index: usize) -> Result<Vec<u8>, ApiError> {
    let mut digits = Cow::Borrowed(text.as_bytes());
    if digits.iter().any(u8::is_ascii_whitespace) {
        digits.to_mut().retain(|b| !b.is_ascii_whitespace());
    }
    STANDARD_PAD_INDIFFERENT
        .decode(&digits)
        .map_err(|_| ApiError::InvalidRequestBody {
            path: Some(format!("documents[{index}].documentBase64")),
        })
}

/// The documents of a definition made from composite templates (Plan 2.1
/// spec §6) as the parts of a multipart request name them: each by the
/// `compositeTemplateId` of its item, if it has one, and the `documentId`
/// it was sent with, which the definition has numbered again.
#[derive(Debug, Default, Clone)]
pub struct PartNames(pub Vec<PartName>);

/// One document of a composite item, see [`PartNames`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartName {
    /// The `compositeTemplateId` of its item.
    pub composite_template_id: Option<String>,
    /// The `documentId` it was sent with.
    pub sent: u32,
    /// Its `documentId` in the definition.
    pub document_id: u32,
}

impl PartNames {
    /// The document a part names: with a `compositeTemplateId`, the one
    /// document of that item with the `documentId`; without, the one
    /// document of the request with it. None, or more than one, is no
    /// document.
    #[must_use]
    pub fn find(&self, composite_template_id: Option<&str>, sent: u32) -> Option<u32> {
        let mut found = self.0.iter().filter(|n| {
            n.sent == sent
                && composite_template_id
                    .is_none_or(|id| n.composite_template_id.as_deref() == Some(id))
        });
        match (found.next(), found.next()) {
            (Some(one), None) => Some(one.document_id),
            _ => None,
        }
    }
}

/// Reads every remaining part as a document's content, by the `documentId`
/// its `Content-Disposition` names, through `names` when the definition was
/// made from composite templates.
async fn read_parts(
    parts: &mut Multipart,
    specs: &[DocumentSpec],
    names: Option<&PartNames>,
    budget: &mut Budget,
) -> Result<HashMap<u32, Bytes>, ApiError> {
    let mut got: HashMap<u32, Bytes> = HashMap::new();
    while let Some(mut field) = parts.next_field().await.map_err(multipart_error)? {
        let document_id =
            part_document_id(field.headers()).ok_or(ApiError::InvalidRequestParameter)?;
        let document_id = match names {
            Some(names) => {
                let item = part_composite_template_id(field.headers())
                    .ok_or(ApiError::InvalidRequestParameter)?;
                names
                    .find(item.as_deref(), document_id)
                    .ok_or(ApiError::InvalidRequestParameter)?
            }
            None => document_id,
        };
        let listed = specs
            .iter()
            .find(|spec| spec.document_id == document_id)
            .ok_or(ApiError::InvalidRequestParameter)?;
        if listed.base64.is_some() || got.contains_key(&document_id) {
            return Err(ApiError::InvalidRequestParameter);
        }
        let mut content = Vec::new();
        let mut len: u64 = 0;
        while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
            len = len.saturating_add(chunk.len() as u64);
            budget.fits(len)?;
            content.extend_from_slice(&chunk);
        }
        budget.add(len)?;
        got.insert(document_id, Bytes::from(content));
    }
    Ok(got)
}

/// A multipart read error: `413` when the body passed the router's limit,
/// else `INVALID_REQUEST_BODY` (the parser's text is not used).
pub fn multipart_error(err: MultipartError) -> ApiError {
    if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
        ApiError::RequestTooLarge
    } else {
        tracing::debug!("request body refused: not a valid multipart body");
        ApiError::InvalidRequestBody { path: None }
    }
}

/// The `documentid` parameter of the part's one `Content-Disposition`, when
/// its disposition is `form-data` or `file` (in any case) and the parameter
/// (its name in any case, its value quoted or not) is there once and is a
/// valid caller ID. It may follow a quote that is never closed
/// ([`split_params`]).
pub fn part_document_id(headers: &HeaderMap) -> Option<u32> {
    caller_id(&part_param(headers, "documentid")??).ok()
}

/// The `compositeTemplateId` parameter of the part's one
/// `Content-Disposition`, read as [`part_document_id`] reads `documentId`:
/// `Some(None)` without it, `None` when it is there twice, empty, or the
/// header can't be read.
pub fn part_composite_template_id(headers: &HeaderMap) -> Option<Option<String>> {
    match part_param(headers, "compositetemplateid")? {
        Some(id) if id.is_empty() => None,
        found => Some(found),
    }
}

/// The parameter `name` (lower case; matched in any case) of the part's one
/// `Content-Disposition` whose disposition is `form-data` or `file`:
/// `Some(None)` without it, `None` when it is there twice or the header
/// isn't one such.
fn part_param(headers: &HeaderMap, name: &str) -> Option<Option<String>> {
    let mut values = headers.get_all(header::CONTENT_DISPOSITION).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return None;
    };
    let text = value.to_str().ok()?;
    let mut items = split_params(text).into_iter();
    let disposition = items.next()?;
    let disposition = disposition.trim();
    if !(disposition.eq_ignore_ascii_case("form-data") || disposition.eq_ignore_ascii_case("file"))
    {
        return None;
    }
    let mut found = None;
    for item in items {
        let Some((key, value)) = item.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case(name) {
            if found.is_some() {
                return None;
            }
            found = Some(unquote(value.trim()));
        }
    }
    Some(found)
}

/// The `filename` parameter (its name in any case, its value quoted or not)
/// of a request's own `Content-Disposition`; none without the header or the
/// parameter, or when it is empty. A quote that is never closed is not part
/// of the name (D-0182). Two headers or two such parameters, or a
/// value that is not UTF-8, are `INVALID_REQUEST_PARAMETER`: which name is
/// meant cannot be told.
pub fn request_file_name(headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    let mut values = headers.get_all(header::CONTENT_DISPOSITION).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(ApiError::InvalidRequestParameter);
    }
    let text =
        std::str::from_utf8(value.as_bytes()).map_err(|_| ApiError::InvalidRequestParameter)?;
    let mut found = None;
    // The first item is the disposition itself.
    for item in split_params(text).into_iter().skip(1) {
        let Some((name, value)) = item.split_once('=') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("filename") {
            if found.is_some() {
                return Err(ApiError::InvalidRequestParameter);
            }
            let value = value.trim();
            found = Some(unclosed(value).map_or_else(|| unquote(value), unescape));
        }
    }
    Ok(found.filter(|name| !name.is_empty()))
}

/// `text` split at each `;` that is not inside a quoted string. If its last
/// quote is never closed, a `;documentid=` with nothing but digits after it
/// ends that string (D-0182): a published C# example sends
/// `file; filename="a.pdf;documentid=3`.
fn split_params(text: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                items.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    let last = &text[start..];
    let id = last
        .rsplit_once(";documentid=")
        .filter(|(_, id)| quoted && !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
    if let Some((before, _)) = id {
        items.push(before);
        items.push(&last[before.len() + 1..]);
    } else {
        items.push(last);
    }
    items
}

/// A parameter value without its quotes and escapes.
fn unquote(value: &str) -> String {
    let Some(inner) = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return value.to_owned();
    };
    unescape(inner)
}

/// What follows the quote that opens `value`, if no other quote closes it.
fn unclosed(value: &str) -> Option<&str> {
    let inner = value.strip_prefix('"')?;
    let mut escaped = false;
    for c in inner.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return None,
            _ => {}
        }
    }
    Some(inner)
}

fn unescape(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut escaped = false;
    for c in inner.chars() {
        if !escaped && c == '\\' {
            escaped = true;
        } else {
            out.push(c);
            escaped = false;
        }
    }
    out
}

/// Writes each document's blob of `account`, in order. If one fails, the
/// ones written before it are deleted and the request fails (`500`).
pub async fn put_all(
    blobs: &Blobs,
    account: &Account,
    docs: &[Received],
) -> Result<Vec<BlobMeta>, ApiError> {
    let mut put = Vec::with_capacity(docs.len());
    for doc in docs {
        let content_type = content_type(&doc.file_extension);
        match blobs.put(account, content_type, &doc.bytes).await {
            Ok(meta) => put.push(meta),
            Err(e) => {
                let err = ApiError::internal("blob put", &e);
                discard(blobs, &put).await;
                return Err(err);
            }
        }
    }
    Ok(put)
}

/// Deletes the objects of `metas`, as a best effort: a deletion that fails
/// is logged at `warn` with the blob's ID only, and the sweep (Task 10)
/// removes the object later.
pub async fn discard(blobs: &Blobs, metas: &[BlobMeta]) {
    for meta in metas {
        if blobs.delete(meta).await.is_err() {
            tracing::warn!(blob = %meta.id, "could not delete a blob no document needs");
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;
    use serde_json::json;
    use signxline_convert::NoConverter;

    use super::*;

    fn disposition(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(value).unwrap(),
        );
        headers
    }

    #[test]
    fn composite_template_id_from_disposition() {
        for (value, expected) in [
            ("form-data; documentId=1", Some(None)),
            (
                "form-data; documentId=1; compositeTemplateId=a",
                Some(Some("a")),
            ),
            (
                "file; COMPOSITETEMPLATEID=\"x y\"; documentid=2",
                Some(Some("x y")),
            ),
            ("form-data; compositeTemplateId=\"\"", None),
            (
                "form-data; compositeTemplateId=a; compositetemplateid=b",
                None,
            ),
            ("attachment; compositeTemplateId=a", None),
        ] {
            assert_eq!(
                part_composite_template_id(&disposition(value)),
                expected.map(|v| v.map(str::to_owned)),
                "{value}"
            );
        }
    }

    #[test]
    fn parts_named_through_composite_items() {
        let name = |item: Option<&str>, sent, document_id| PartName {
            composite_template_id: item.map(str::to_owned),
            sent,
            document_id,
        };
        let names = PartNames(vec![
            name(Some("a"), 1, 1),
            name(Some("b"), 1, 2),
            name(None, 5, 3),
        ]);
        assert_eq!(names.find(Some("a"), 1), Some(1));
        assert_eq!(names.find(Some("b"), 1), Some(2));
        // Two items sent 1: without the item, neither.
        assert_eq!(names.find(None, 1), None);
        assert_eq!(names.find(None, 5), Some(3));
        assert_eq!(names.find(Some("a"), 5), None);
        assert_eq!(names.find(Some("c"), 1), None);
        assert_eq!(names.find(None, 2), None);
    }

    #[test]
    fn document_id_from_disposition() {
        for (value, expected) in [
            (
                "form-data; name=\"file\"; filename=\"a.pdf\"; documentid=1",
                Some(1),
            ),
            ("file; filename=\"a.pdf\"; documentId=\"12\"", Some(12)),
            ("FILE; DOCUMENTID=3", Some(3)),
            (
                "form-data; filename=\"a;documentid=9.pdf\"; documentid=4",
                Some(4),
            ),
            ("form-data; name=\"x\"", None),
            ("attachment; documentid=1", None),
            ("inline; documentid=1", None),
            ("form-data; documentid=1; documentid=2", None),
            ("form-data; documentid=0", None),
            ("form-data; documentid=abc", None),
            ("form-data; documentid=", None),
            ("documentid=1", None),
            // The last quote is never closed (D-0182).
            ("file; filename=\"a.pdf;documentid=3", Some(3)),
            ("file; filename=\"a;documentid=1;documentid=2", Some(2)),
            ("file; name=\"x\"; filename=\"a.pdf;documentid=3", Some(3)),
            ("file; filename=\"a\\\";documentid=3", Some(3)),
            ("file; filename=\"a;documentid=x", None),
            ("file; filename=\"a;documentid=", None),
            ("file; filename=\"a;documentid=+3", None),
            ("file; filename=\"a;documentid=3 ", None),
            ("file; filename=\"a;documentid=0", None),
            ("file; filename=\"a;documentid=99999999999", None),
            ("file; filename=\"a documentid=3", None),
            ("file; documentid=1; filename=\"a;documentid=3", None),
            ("attachment; filename=\"a.pdf;documentid=3", None),
            // It is closed: the name may say what it likes.
            (
                "file; filename=\"a;documentid=9.pdf\";documentid=3",
                Some(3),
            ),
            ("file; filename=\"a;documentid=9\"", None),
        ] {
            assert_eq!(part_document_id(&disposition(value)), expected, "{value}");
        }
        assert_eq!(part_document_id(&HeaderMap::new()), None);
        let mut two = disposition("form-data; documentid=1");
        two.append(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("form-data; documentid=1"),
        );
        assert_eq!(part_document_id(&two), None);
    }

    #[test]
    fn file_name_from_disposition() {
        for (value, expected) in [
            ("attachment; filename=\"a;b.pdf\"", Ok(Some("a;b.pdf"))),
            ("file; FileName=a.pdf; documentid=1", Ok(Some("a.pdf"))),
            ("file; filename=\"a\\\"b.pdf\"", Ok(Some("a\"b.pdf"))),
            ("file; filename=\"\"", Ok(None)),
            ("file; documentid=1", Ok(None)),
            ("filename=a.pdf", Ok(None)),
            // The last quote is never closed (D-0182): neither it nor the ID
            // after it is in the name.
            ("file; filename=\"a.pdf;documentid=3", Ok(Some("a.pdf"))),
            ("file; filename=\"a.pdf", Ok(Some("a.pdf"))),
            ("file; filename=\"a\\\"b\\\"", Ok(Some("a\"b\""))),
            ("file; filename=\"", Ok(None)),
            // It is closed, or no quote opens the name: nothing is stripped.
            ("file; filename=\"a\"b.pdf", Ok(Some("\"a\"b.pdf"))),
            ("file; filename=a\"b.pdf", Ok(Some("a\"b.pdf"))),
            (
                "file; filename=a.pdf; filename=b.pdf",
                Err(ApiError::InvalidRequestParameter),
            ),
        ] {
            assert_eq!(
                request_file_name(&disposition(value)),
                expected.map(|name| name.map(str::to_owned)),
                "{value}"
            );
        }
        assert_eq!(request_file_name(&HeaderMap::new()), Ok(None));
        let mut headers = HeaderMap::new();
        let mut insert = |bytes: &[u8]| {
            headers.insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_bytes(bytes).unwrap(),
            );
            request_file_name(&headers)
        };
        assert_eq!(
            insert("file; filename=\"é.pdf\"".as_bytes()),
            Ok(Some("é.pdf".to_owned()))
        );
        assert_eq!(
            insert(b"file; filename=\"\xff.pdf\""),
            Err(ApiError::InvalidRequestParameter)
        );
        let mut two = disposition("file; filename=a.pdf");
        two.append(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("file; filename=a.pdf"),
        );
        assert_eq!(
            request_file_name(&two),
            Err(ApiError::InvalidRequestParameter)
        );
    }

    #[test]
    fn decoded_len_is_exact_for_valid_base64() {
        for n in 0..40usize {
            let bytes = vec![7u8; n];
            let text = base64::engine::general_purpose::STANDARD.encode(&bytes);
            assert_eq!(decoded_len(&text), n as u64, "{n}");
            let unpadded = base64::engine::general_purpose::STANDARD_NO_PAD.encode(&bytes);
            assert_eq!(decoded_len(&unpadded), n as u64, "{n}");
        }
    }

    #[test]
    fn wrapped_base64_is_counted_and_decoded() {
        for n in 0..200usize {
            let bytes = vec![7u8; n];
            let text = base64::engine::general_purpose::STANDARD.encode(&bytes);
            for (width, end) in [(60, "\n"), (76, "\r\n"), (1, " \t")] {
                let mut wrapped = String::new();
                for line in text.as_bytes().chunks(width) {
                    wrapped.push_str(std::str::from_utf8(line).unwrap());
                    wrapped.push_str(end);
                }
                assert_eq!(decoded_len(&wrapped), n as u64, "{n} {width}");
                assert_eq!(decode(&wrapped, 0).unwrap(), bytes, "{n} {width}");
            }
        }
        assert!(decode("JVBE\n!!!!", 0).is_err());
    }

    #[test]
    fn only_a_known_ending_is_an_extension() {
        for name in [
            "Acme Inc. Agreement",
            "Contract v1.2",
            "Contract.",
            "Contract",
            "",
            "a.PDF",
        ] {
            assert_eq!(file_extension(None, name), PDF, "{name}");
        }
        assert_eq!(file_extension(None, "Acme Inc. Agreement.DOCX"), "docx");
        // An extension that is given counts, known or not.
        assert_eq!(file_extension(Some(".Agreement"), "a.pdf"), "agreement");
    }

    #[test]
    fn a_create_lists_at_most_1000_documents() {
        let many = |n: usize| {
            let docs: Vec<_> = (1..=n).map(|i| json!({"documentId": i})).collect();
            check_documents(input(json!(docs)), &NoConverter)
        };
        assert_eq!(many(1000).unwrap().len(), 1000);
        assert_eq!(many(1001).unwrap_err(), ApiError::InvalidRequestParameter);
    }

    fn input(value: serde_json::Value) -> Vec<DocumentInput> {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn documents_checked() {
        let specs = check_documents(
            input(json!([
                {"documentId": "3", "name": "a.PDF"},
                {"documentId": 1, "name": "b", "order": "7", "documentBase64": ""},
                {"documentId": "2", "name": "c.docx", "fileExtension": ".Pdf"},
            ])),
            &NoConverter,
        )
        .unwrap();
        let got: Vec<(u32, &str, u32)> = specs
            .iter()
            .map(|s| (s.document_id, s.file_extension.as_str(), s.order))
            .collect();
        assert_eq!(got, vec![(3, "pdf", 1), (1, "pdf", 7), (2, "pdf", 3)]);
        // An empty `documentBase64` is no content.
        assert!(specs[1].base64.is_none());

        let refused = |v| check_documents(input(v), &NoConverter).unwrap_err();
        assert_eq!(
            refused(json!([{"documentId": "1"}, {"documentId": 1}])),
            ApiError::DuplicateDocumentId { document_id: 1 }
        );
        assert_eq!(
            refused(json!([{"documentId": "1", "name": "a.docx"}])),
            ApiError::UnsupportedFileType
        );
        assert_eq!(
            refused(json!([{"documentId": "1", "fileExtension": "html"}])),
            ApiError::UnsupportedFileType
        );
        for bad in [json!([{"name": "a.pdf"}]), json!([{"documentId": "01"}])] {
            assert_eq!(refused(bad), ApiError::InvalidRequestParameter);
        }
        assert_eq!(
            refused(json!([{"documentId": "1", "order": "0"}])),
            ApiError::InvalidRequestParameter
        );
    }

    #[test]
    fn debug_holds_no_content() {
        let specs = check_documents(
            input(json!([
                {"documentId": "1", "documentBase64": "SECRET-MARKER"},
            ])),
            &NoConverter,
        )
        .unwrap();
        let shown = format!("{specs:?}");
        assert!(!shown.contains("SECRET-MARKER"), "{shown}");
        let received = Received {
            html: None,
            reflow: None,
            document_id: 1,
            name: "a".into(),
            file_extension: PDF.into(),
            order: 1,
            transform_pdf_fields: false,
            bytes: Bytes::from_static(b"%PDF-1.7 SECRET-MARKER"),
        };
        let shown = format!("{received:?}");
        assert!(!shown.contains("SECRET-MARKER"), "{shown}");
        assert!(shown.contains("bytes_len: 22"), "{shown}");
    }

    #[test]
    fn budget_counts_both_limits() {
        let config = ApiConfig {
            document_max_bytes: 10,
            envelope_max_bytes: 25,
            ..ApiConfig::default()
        };
        let mut budget = Budget::new(&config);
        assert_eq!(budget.add(11), Err(ApiError::RequestTooLarge));
        budget.add(10).unwrap();
        budget.add(10).unwrap();
        assert_eq!(budget.fits(6), Err(ApiError::RequestTooLarge));
        budget.add(5).unwrap();
        assert_eq!(budget.total, 25);
    }
}
