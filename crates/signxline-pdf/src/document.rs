use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};

use hayro_syntax::object::{Dict, Name, Object};
use hayro_syntax::{DecryptionError, LoadPdfError, Pdf, PdfData};
use signxline_fonts::Fonts;

use crate::ascent::FontIndex;
use crate::form::white_space;
use crate::geometry::Frame;
use crate::text::{self, Limits};
use crate::{
    AnchorMatch, AnchorQuery, Drawn, Flattened, FormField, Glyph, Meta, PageImage, PageInfo,
    PageText, PdfError, RenderSize, anchor, flatten, form, overlay, page_tree, render, rewrite,
};

/// An open PDF with at least one page.
pub struct Document {
    pub(crate) data: PdfData,
    pages: Vec<PageInfo>,
}

impl Document {
    /// Opens a PDF. A broken cross-reference table is repaired when possible,
    /// and an encrypted file is accepted when the empty password opens it. One whose
    /// page tree has a page that can't be opened with the others, or is damaged in
    /// another way that could hide pages, is `Malformed`. A page tree that is too
    /// large is `TooComplex`.
    pub fn open(bytes: Vec<u8>) -> Result<Document, PdfError> {
        guarded(|| {
            let pdf = Pdf::new(bytes).map_err(load_error)?;
            let infos = (1..)
                .zip(pdf.pages().iter())
                .map(|(number, page)| Frame::new(page).map(|frame| frame.page_info(number)))
                .collect::<Result<Vec<_>, _>>();
            // It reads all objects, so it comes last, see `read`.
            check_encryption(&pdf)?;
            // hayro gives an empty list when the page tree can be read but
            // holds no usable page. Without a readable page tree it searches
            // all objects for pages, and finding none is `Invalid`.
            if pdf.pages().is_empty() {
                return Err(PdfError::NoPages);
            }
            let document = Document {
                data: pdf.data().clone(),
                pages: infos?,
            };
            // It can repair the list of objects, so it has a `Pdf` of its own. That
            // one has the same pages.
            page_tree::check(&document.read()?, form::Limits::default())?;
            Ok(document)
        })
    }

    /// Reads the file again, for one operation. hayro repairs its list of objects
    /// when it meets a wrong offset, and can find other versions of objects then.
    /// With a `Pdf` for all operations, the result of one could depend on which
    /// others ran before it.
    pub(crate) fn read(&self) -> Result<Pdf, PdfError> {
        Pdf::new(self.data.clone()).map_err(load_error)
    }

    /// The pages in order, at least one.
    pub fn pages(&self) -> &[PageInfo] {
        &self.pages
    }

    /// The text of every page, in page order. A page without text has no
    /// glyphs. A document with too much text is `TooComplex`.
    pub fn text(&self) -> Result<Vec<PageText>, PdfError> {
        guarded(|| {
            let pages = text::extract(&self.read()?, Limits::default())?;
            let pages = (1..).zip(pages).map(|(page, glyphs)| PageText {
                page,
                glyphs: glyphs.into_iter().map(Glyph::from).collect(),
            });
            Ok(pages.collect())
        })
    }

    /// Searches the text of every page. Returns one list of matches for each
    /// query, in the same order. A list is in page order, and on a page in the
    /// order in which the text is drawn. A document with too much text is
    /// `TooComplex`.
    pub fn find_anchors(&self, queries: &[AnchorQuery]) -> Result<Vec<Vec<AnchorMatch>>, PdfError> {
        guarded(|| {
            let mut found = vec![Vec::new(); queries.len()];
            if queries.is_empty() {
                return Ok(found);
            }
            // The fonts are searched for in all objects, so they have a `Pdf` of
            // their own, see `read`.
            let (pdf, font_pdf) = (self.read()?, self.read()?);
            let fonts = FontIndex::new(&font_pdf);
            let pages = text::extract_with(&pdf, Limits::default(), Some(fonts))?;
            for (page, glyphs) in (1..).zip(&pages) {
                let on_page = anchor::search_page(glyphs, queries);
                for (matches, on_page) in found.iter_mut().zip(on_page) {
                    matches.extend(on_page.into_iter().map(|(first, last)| AnchorMatch {
                        page,
                        first: glyphs[first].anchor_bounds,
                        last: glyphs[last].anchor_bounds,
                    }));
                }
            }
            Ok(found)
        })
    }

    /// Renders a page on white, with its annotations, so filled form fields
    /// show. Page numbers start at 1. The longest side is at most 8192 pixels
    /// and the image at most 32 million pixels, otherwise the result is
    /// `ImageTooLarge`.
    pub fn render(&self, page: u32, size: RenderSize) -> Result<PageImage, PdfError> {
        guarded(|| {
            let pdf = self.read()?;
            let mut pages = self.pages.iter().zip(pdf.pages().iter());
            let Some((info, found)) = pages.find(|(info, _)| info.number == page) else {
                return Err(PdfError::PageOutOfRange {
                    page,
                    pages: self.pages.len() as u32,
                });
            };
            let apart = self.read()?;
            let counted = apart.pages().get(info.number as usize - 1);
            render::render(found, counted.ok_or(PdfError::Internal)?, info, size)
        })
    }

    /// The form fields, one for each place where a field is shown. They are in
    /// page order, and on a page in the order in which the file lists them. A
    /// field that isn't shown on any page is left out. A document with too many
    /// fields, or too much text in them, is `TooComplex`, and so is one whose
    /// annotations are too large together. What several of them refer to counts for
    /// each, except for a shared parent. Streams without an end that are read too
    /// often, and very many references that lead nowhere, are `TooComplex` too. One
    /// with a list of fields or choices that can't be read to its end is
    /// `Malformed`, and so is one whose annotations aren't a list, or are a list
    /// that holds another one, a whole stream, a number, a name or a string.
    pub fn form_fields(&self) -> Result<Vec<FormField>, PdfError> {
        guarded(|| form::read(&self.read()?, form::Limits::default()))
    }

    /// Whether the document has a signature. Writing the file again breaks it.
    pub fn has_signatures(&self) -> Result<bool, PdfError> {
        guarded(|| Ok(form::has_signatures(&self.read()?)))
    }

    /// Draws a line of small text at the top left of every page and returns the
    /// new file. It isn't encrypted, and signatures in it are broken. The text
    /// can have the printable characters of ASCII only. Other characters and a
    /// blank text are `UnsupportedText`. Text that is wider than the page is cut
    /// off there. Pages with too much content are `TooComplex`. A file that opens
    /// can still be impossible to write again, which is `CannotRewrite`. So is one with a
    /// form, a pattern or the like that could hide the text.
    pub fn stamp_all_pages(&self, text: &str) -> Result<Vec<u8>, PdfError> {
        guarded(|| rewrite::stamp_all_pages(&self.data, text))
    }

    /// Deletes all form fields with their values and returns the new file.
    /// Nothing is drawn in their place, and other annotations stay. The file
    /// isn't encrypted. Signatures in fields are deleted, and others are broken.
    /// A file that opens can still be impossible to write again, which is
    /// `CannotRewrite`.
    pub fn remove_form_fields(&self) -> Result<Vec<u8>, PdfError> {
        guarded(|| rewrite::remove_form_fields(&self.data))
    }

    /// Makes the document ready to be drawn on, and returns the new file. Pages look
    /// as [`render`](Self::render) shows them, and then:
    ///
    /// - Form fields and visible annotations are part of the page. One that can't be
    ///   drawn is `FieldWithoutAppearance` or `AnnotationWithoutAppearance`. Hidden ones
    ///   are deleted. Links stay, without an appearance or a border of their own.
    /// - Nothing in the file acts any more but links to web addresses and to places in
    ///   the document. Scripts, automatic actions, media and embedded files are gone.
    /// - It doesn't say any more that it conforms to PDF/A or PDF/UA.
    /// - Colours of the device are only that. What the file has as a default for them,
    ///   which `render` doesn't use, is gone.
    ///
    /// A document with a digital signature is `Signed`. One whose layers can be shown
    /// in another way than by default, without anybody choosing that, is
    /// `LayersNotSupported`. The file isn't encrypted. A file that opens can still be
    /// impossible to write again, which is `CannotRewrite`. So is one with a page that
    /// leaves a state behind in which its annotations would look different, or with a form,
    /// a pattern or the like that could change what is drawn after it.
    ///
    /// Borders of links are drawn too, which page images of the original don't show. So
    /// show people the flattened document.
    pub fn flatten(&self) -> Result<Flattened, PdfError> {
        guarded(|| flatten::flatten(&self.data))
    }

    /// Draws values over the pages of a flattened document, in their order, and writes
    /// the envelope's ID and the hash of its audit trail into the metadata. Returns the
    /// new file. The same input always gives the same bytes.
    ///
    /// Annotations are drawn over the page by every viewer, so a document that still has
    /// any but bare links is `CannotRewrite`, as is one where something else would hide a
    /// value, or could in some viewer. A value that can't be drawn whole is `UnusableValue`. The ID can have the
    /// printable characters of ASCII only, otherwise it is `UnsupportedText`.
    pub fn draw(&self, items: &[Drawn], fonts: &Fonts, meta: &Meta) -> Result<Vec<u8>, PdfError> {
        guarded(|| overlay::draw(&self.data, items, fonts, meta))
    }

    /// Draw an unsigned own copy with the progress marker on every page.
    pub fn draw_in_progress(
        &self,
        items: &[Drawn],
        fonts: &Fonts,
        meta: &Meta,
    ) -> Result<Vec<u8>, PdfError> {
        if meta.audit_hash.is_some() {
            return Err(PdfError::Signed);
        }
        guarded(|| overlay::draw_copy(&self.data, items, fonts, meta, true))
    }
}

/// Shows the page count only, so that a document can't end up in a log.
impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document")
            .field("pages", &self.pages.len())
            .finish_non_exhaustive()
    }
}

/// Refuses a file that hayro would read without decrypting it.
fn check_encryption(pdf: &Pdf) -> Result<(), PdfError> {
    let bytes: &[u8] = pdf.data().as_ref();
    let has_entry = may_name_encryption(bytes);
    // Reading every object is slow, so look for the names first.
    if !has_entry && !has_name(bytes, b"/Standard") && !has_name(bytes, b"/Recipients") {
        return Ok(());
    }
    // Without a trailer, nothing refers to the encryption dictionary, so it is
    // searched for.
    let dicts: Vec<Dict<'_>> = pdf
        .objects()
        .into_iter()
        .filter_map(|object| match object {
            Object::Dict(dict) => Some(dict),
            // hayro also uses the dictionary of a stream.
            Object::Stream(stream) => Some(stream.dict().clone()),
            _ => None,
        })
        .filter(is_encryption_dict)
        .collect();
    if !has_entry && dicts.is_empty() {
        return Ok(());
    }
    if dicts.iter().all(has_known_filters) && is_decrypted(pdf) {
        Ok(())
    } else {
        Err(PdfError::UnsupportedEncryption)
    }
}

/// Password encryption has `/O`, `/U` and `/R`. Public-key encryption has
/// `/Recipients`, either directly or inside `/CF`.
fn is_encryption_dict(dict: &Dict<'_>) -> bool {
    let has = |keys: &[&str]| keys.iter().all(|key| dict.contains_key(key));
    has(&["Filter", "V"]) && (has(&["O", "U", "R"]) || has(&["Recipients"]) || has(&["CF"]))
}

/// Whether hayro knows the crypt filters for strings and streams. It reads the
/// data of any other filter as if it were plain.
fn has_known_filters(dict: &Dict<'_>) -> bool {
    if !matches!(dict.get::<i32>("V"), Some(4 | 5)) {
        return true;
    }
    ["StmF", "StrF"].iter().all(|key| {
        let Some(name) = dict.get::<Name<'_>>(key) else {
            return false;
        };
        if name.as_str() == "Identity" {
            return true;
        }
        dict.get::<Dict<'_>>("CF")
            .and_then(|filters| filters.get::<Dict<'_>>(&*name))
            .and_then(|filter| filter.get::<Name<'_>>("CFM"))
            .is_some_and(|method| matches!(method.as_str(), "V2" | "AESV2" | "AESV3"))
    })
}

/// Whether hayro really decrypts the file. When it repairs a file without a
/// usable trailer, it reads the encrypted content as if it were plain, and then
/// any password opens the file.
fn is_decrypted(pdf: &Pdf) -> bool {
    const WRONG_PASSWORD: &str = "signxline: not the password";
    Pdf::new_with_password(pdf.data().clone(), WRONG_PASSWORD).is_err()
}

/// Whether the bytes contain this name. One that goes on with a letter or a digit
/// is another name. One that goes on with anything else counts, though it can be
/// another name too. Any character of a name can be written as `#` and two hex
/// digits. hayro decodes that, so a search for the plain spelling alone would miss
/// names that hayro reads.
pub(crate) fn has_name(bytes: &[u8], name: &[u8]) -> bool {
    after_name(bytes, name).next().is_some()
}

/// What follows the name at each place where `has_name` finds it.
fn after_name<'a>(bytes: &'a [u8], name: &'a [u8]) -> impl Iterator<Item = &'a [u8]> {
    let name = name.strip_prefix(b"/").unwrap_or(name);
    let starts = bytes.iter().enumerate().filter(|(_, byte)| **byte == b'/');
    starts
        .filter_map(move |(at, _)| skip_name(&bytes[at + 1..], name))
        .filter(|rest| !rest.first().is_some_and(u8::is_ascii_alphanumeric))
}

/// Whether a trailer of the file can have an `/Encrypt` entry. Trailers are never
/// compressed. hayro doesn't show which one it uses, and an older one can name an
/// encryption that the newest doesn't. So this doesn't look for trailers: the name
/// counts anywhere in the file, unless what follows it can't be the value of an
/// entry, as in the text `(/Encrypt)` of a page. A value is a reference or a
/// dictionary, but anything that isn't clearly neither counts too. Other readers
/// take more bytes for white space than hayro, and can pass over a stray bracket.
fn may_name_encryption(bytes: &[u8]) -> bool {
    let is_closing = |byte: &u8| matches!(byte, b')' | b']' | b'}');
    after_name(bytes, b"/Encrypt").any(|rest| {
        let rest = &rest[white_space(rest)..];
        let Some(next) = rest.first() else {
            return true;
        };
        if !is_closing(next) {
            return next.is_ascii_digit()
                || !next.is_ascii_graphic()
                || b"+-.#%/<>([".contains(next);
        }
        let value = rest
            .iter()
            .position(|byte| byte.is_ascii_graphic() && !is_closing(byte));
        value.is_some_and(|at| {
            let value = &rest[at..];
            value[0].is_ascii_digit() || b"+-%".contains(&value[0]) || value.starts_with(b"<<")
        })
    })
}

/// What follows the name, if the bytes start with it. Both are without the `/`.
/// A `#` without two hex digits stands for itself, as in hayro.
fn skip_name<'a>(mut bytes: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    let digit = |byte: u8| char::from(byte).to_digit(16);
    for expected in name {
        let escaped = match bytes {
            [b'#', high, low, rest @ ..] => digit(*high)
                .zip(digit(*low))
                .map(|(high, low)| (high * 16 + low, rest)),
            _ => None,
        };
        let (found, rest) = match escaped {
            Some(escaped) => escaped,
            None => {
                let (first, rest) = bytes.split_first()?;
                (u32::from(*first), rest)
            }
        };
        if found != u32::from(*expected) {
            return None;
        }
        bytes = rest;
    }
    Some(bytes)
}

fn load_error(error: LoadPdfError) -> PdfError {
    match error {
        LoadPdfError::Decryption(DecryptionError::PasswordProtected) => PdfError::PasswordRequired,
        LoadPdfError::Decryption(
            DecryptionError::MissingIDEntry
            | DecryptionError::InvalidEncryption
            | DecryptionError::UnsupportedAlgorithm,
        ) => PdfError::UnsupportedEncryption,
        LoadPdfError::Invalid => PdfError::Malformed,
    }
}

/// Runs `f` and turns a panic into [`PdfError::Internal`]. Every public method
/// that does fallible work goes through it. `Draws` unwinds with the error itself.
///
/// `AssertUnwindSafe` is sound here: what `f` can leave half-done is hayro's
/// caches, and using those again can at worst give another error or panic,
/// which is caught the same way.
pub(crate) fn guarded<T>(f: impl FnOnce() -> Result<T, PdfError>) -> Result<T, PdfError> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|panic| {
        let error = panic.downcast::<PdfError>();
        Err(error.map_or(PdfError::Internal, |error| *error))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_becomes_internal() {
        let result: Result<(), PdfError> = guarded(|| panic!("a dependency panicked"));
        assert_eq!(result, Err(PdfError::Internal));

        // Results that aren't panics pass through.
        assert_eq!(guarded(|| Ok(7)), Ok(7));
        assert_eq!(
            guarded(|| Err::<(), _>(PdfError::NoPages)),
            Err(PdfError::NoPages)
        );
    }

    #[test]
    fn encrypt_entries_are_told_from_text() {
        let entries = [
            "/Encrypt 5 0 R",
            "/Encrypt\0\t\n\x0C\r 5 0 R",
            "/Encr#79pt<</Filter/Standard>>",
            "/Encrypt%comment\n5 0 R",
            "/Encrypt +5 0 R",
            "/Encrypt/Name",
            "/Encrypt>>",
            "/Encrypt ",
            "/Encrypt",
            "(/Encrypt) /Encrypt 5 0 R",
            "/Encrypt) 5 0 R",
            "/Encrypt)%comment\n5 0 R",
            "/Encrypt ]\x7F}<</Filter/Standard>>",
        ];
        for text in entries {
            assert!(may_name_encryption(text.as_bytes()), "{text}");
        }
        // White space in other readers, or nothing that can be in text.
        for byte in *b"\x80\xFF\x0B\x7F" {
            let text = [b"/Encrypt".as_slice(), &[byte], b" 5 0 R"].concat();
            assert!(may_name_encryption(&text), "{byte}");
        }
        let others = [
            "(/Encrypt)",
            "(/Encrypt entry)",
            "(/Encrypt, or another)",
            "[/Encrypt]",
            "(/Encrypt)]TJ",
            "<</V(/Encrypt)/T(a)>>",
            "[(/Encrypt)<41>]",
            "<</V(/Encrypt)>>",
            "/Encrypted 5 0 R",
            "",
        ];
        for text in others {
            assert!(!may_name_encryption(text.as_bytes()), "{text}");
        }
    }

    #[test]
    fn names_are_found_with_escapes() {
        let found = [
            "/Encrypt 5 0 R",
            "/Encr#79pt 5 0 R",
            "/#45#6e#63#72#79#70#74<<",
            "/#45#6E#63rypt",
        ];
        for text in found {
            assert!(has_name(text.as_bytes(), b"/Encrypt"), "{text}");
        }
        let not_found = [
            "/Encrypted",
            "/Encr#79pted",
            "/Encr#7",
            "/Encr#7apt",
            "Encrypt",
            "",
        ];
        for text in not_found {
            assert!(!has_name(text.as_bytes(), b"/Encrypt"), "{text}");
        }
    }
}
