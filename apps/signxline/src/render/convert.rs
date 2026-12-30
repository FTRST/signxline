//! What the child and the in-process test renderer share (Plan 1.4b spec
//! §10.2, §11.1): the conversions between the PDF library's types and the
//! API's, the PNG encoding, the caps of `find_anchors` and `form_fields`,
//! and [`run_call`], which runs one call on a document.
//!
//! This file names external crates only, never `crate::`: the test crate
//! of `signxline-api` compiles it too (`#[path]`), so that the child and
//! `LocalRenderer` differ only in where the calls run. For the same reason
//! it holds no unit tests; `tests/render_worker.rs` tests it.

use signxline_api::render::{Call, PdfFailure, Reply};
use signxline_core::geometry::{PageBox, Rect};
use signxline_core::page_image::{PlanSize, plan};
use signxline_core::tabs::anchor::{AnchorQueryKey, MatchBoxes};
use signxline_core::tabs::transform::{FieldRecord, FieldRecordKind};
use signxline_pdf::{
    AnchorMatch, AnchorQuery, Document, FieldKind, FormField, PageImage, PageInfo, PdfError,
    RenderSize,
};

/// What a `form_fields` reply counts for itself, besides its records.
pub const FIELDS_REPLY_BASE: u64 = 64;

/// What a record counts besides its text: its keys, flags and numbers in
/// JSON, with room to spare.
pub const FIELD_RECORD_OVERHEAD: u64 = 512;

/// What a choice option counts besides its two texts.
pub const FIELD_OPTION_OVERHEAD: u64 = 16;

/// A page of the library as the API's page.
pub fn page_box(info: &PageInfo) -> PageBox {
    PageBox {
        number: info.number,
        width: info.width,
        height: info.height,
        rotation: info.rotation,
    }
}

/// A box of the library as the API's box. Both are in points of the
/// displayed page, top-left origin.
pub fn rect(r: &signxline_pdf::Rect) -> Rect {
    Rect {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    }
}

/// A widget of the library as a plain field record.
pub fn field_record(field: FormField) -> FieldRecord {
    let kind = match field.kind {
        FieldKind::Text {
            multiline,
            max_length,
        } => FieldRecordKind::Text {
            multiline,
            max_length,
        },
        FieldKind::CheckBox { on_state, checked } => {
            FieldRecordKind::CheckBox { on_state, checked }
        }
        FieldKind::Radio { on_state, checked } => FieldRecordKind::Radio { on_state, checked },
        FieldKind::Choice {
            options,
            combo,
            multi_select,
        } => FieldRecordKind::Choice {
            options: options
                .into_iter()
                .map(|option| (option.export, option.display))
                .collect(),
            combo,
            multi_select,
        },
        FieldKind::PushButton => FieldRecordKind::PushButton,
        FieldKind::Signature { signed } => FieldRecordKind::Signature { signed },
    };
    FieldRecord {
        name: field.name,
        tooltip: field.tooltip,
        kind,
        page: field.page,
        bounds: rect(&field.bounds),
        value: field.value,
        default_value: field.default_value,
        read_only: field.read_only,
        required: field.required,
        hidden: field.hidden,
    }
}

/// A match of the library as the boxes of its first and last glyph.
pub fn match_boxes(found: &AnchorMatch) -> MatchBoxes {
    MatchBoxes {
        page: found.page,
        first: rect(&found.first),
        last: rect(&found.last),
    }
}

/// A query of the API as the library's query.
pub fn anchor_query(key: &AnchorQueryKey) -> AnchorQuery {
    AnchorQuery {
        text: key.text.clone(),
        case_sensitive: key.case_sensitive,
        whole_word: key.whole_word,
        allow_extra_whitespace: key.allow_white_space,
    }
}

/// A plan's size as the library's.
pub fn render_size(size: PlanSize) -> RenderSize {
    match size {
        PlanSize::Width(width) => RenderSize::Width(width),
        PlanSize::Scale(scale) => RenderSize::Scale(scale),
    }
}

/// The library's error by name, with its numbers only. Its `PdfError` is
/// `#[non_exhaustive]`: a variant it adds later is `Internal`.
pub fn pdf_failure(error: &PdfError) -> PdfFailure {
    match error {
        PdfError::PasswordRequired => PdfFailure::PasswordRequired,
        PdfError::UnsupportedEncryption => PdfFailure::UnsupportedEncryption,
        PdfError::Malformed => PdfFailure::Malformed,
        PdfError::NoPages => PdfFailure::NoPages,
        PdfError::PageOutOfRange { page, pages } => PdfFailure::PageOutOfRange {
            page: *page,
            pages: *pages,
        },
        PdfError::InvalidSize => PdfFailure::InvalidSize,
        PdfError::ImageTooLarge { width, height } => PdfFailure::ImageTooLarge {
            width: *width,
            height: *height,
        },
        PdfError::TooComplex => PdfFailure::TooComplex,
        PdfError::UnsupportedText => PdfFailure::UnsupportedText,
        PdfError::Signed => PdfFailure::Signed,
        PdfError::FieldWithoutAppearance => PdfFailure::FieldWithoutAppearance,
        PdfError::AnnotationWithoutAppearance => PdfFailure::AnnotationWithoutAppearance,
        PdfError::LayersNotSupported => PdfFailure::LayersNotSupported,
        PdfError::UnusableValue => PdfFailure::UnusableValue,
        PdfError::CannotRewrite => PdfFailure::CannotRewrite,
        // `Internal`, and whatever the library adds later.
        _ => PdfFailure::Internal,
    }
}

fn failed(error: PdfError) -> PdfFailure {
    pdf_failure(&error)
}

/// Opens a document.
pub fn open(bytes: Vec<u8>) -> Result<Document, PdfFailure> {
    Document::open(bytes).map_err(failed)
}

/// The pixels as an 8-bit RGB PNG. The library's pixels are opaque, so the
/// alpha channel is dropped.
pub fn encode_png(image: &PageImage) -> Result<Vec<u8>, PdfFailure> {
    let pixels = u64::from(image.width) * u64::from(image.height);
    if image.rgba.len() as u64 != pixels * 4 {
        return Err(PdfFailure::Internal);
    }
    let mut rgb = Vec::with_capacity(image.rgba.len() / 4 * 3);
    for pixel in image.rgba.as_chunks::<4>().0 {
        rgb.extend_from_slice(&pixel[..3]);
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|_| PdfFailure::Internal)?;
    writer
        .write_image_data(&rgb)
        .map_err(|_| PdfFailure::Internal)?;
    writer.finish().map_err(|_| PdfFailure::Internal)?;
    Ok(out)
}

/// The bytes a text takes in a JSON string, escapes included.
fn json_len(text: &str) -> u64 {
    text.chars()
        .map(|c| match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{08}' | '\u{0C}' => 2,
            c if u32::from(c) < 0x20 => 6,
            c => c.len_utf8() as u64,
        })
        .sum()
}

fn opt_json_len(text: Option<&str>) -> u64 {
    text.map_or(0, json_len)
}

/// At least the bytes a record takes in a `form_fields` reply.
pub fn record_bytes(record: &FieldRecord) -> u64 {
    let kind = match &record.kind {
        FieldRecordKind::CheckBox { on_state, .. } | FieldRecordKind::Radio { on_state, .. } => {
            json_len(on_state)
        }
        FieldRecordKind::Choice { options, .. } => options
            .iter()
            .map(|(export, display)| FIELD_OPTION_OVERHEAD + json_len(export) + json_len(display))
            .sum(),
        FieldRecordKind::Text { .. }
        | FieldRecordKind::PushButton
        | FieldRecordKind::Signature { .. } => 0,
    };
    FIELD_RECORD_OVERHEAD
        + json_len(&record.name)
        + opt_json_len(record.tooltip.as_deref())
        + opt_json_len(record.value.as_deref())
        + opt_json_len(record.default_value.as_deref())
        + kind
}

/// The form fields, refused as `TooManyFields` past `max_fields` widgets
/// or `max_reply_bytes` of reply.
fn form_fields(
    doc: &Document,
    max_fields: u32,
    max_reply_bytes: u64,
) -> Result<Vec<FieldRecord>, PdfFailure> {
    let fields = doc.form_fields().map_err(failed)?;
    if fields.len() as u64 > u64::from(max_fields) {
        return Err(PdfFailure::TooManyFields);
    }
    let mut bytes = FIELDS_REPLY_BASE;
    let mut records = Vec::with_capacity(fields.len());
    for field in fields {
        let record = field_record(field);
        bytes = bytes.saturating_add(record_bytes(&record));
        if bytes > max_reply_bytes {
            return Err(PdfFailure::TooManyFields);
        }
        records.push(record);
    }
    Ok(records)
}

/// The matches of each query, refused as `TooManyMatches` when a query has
/// more than `max_per_query` or all more than `max_total`.
fn find_anchors(
    doc: &Document,
    queries: &[AnchorQueryKey],
    max_per_query: u32,
    max_total: u32,
) -> Result<Vec<Vec<MatchBoxes>>, PdfFailure> {
    let queries: Vec<AnchorQuery> = queries.iter().map(anchor_query).collect();
    let found = doc.find_anchors(&queries).map_err(failed)?;
    let mut total: u64 = 0;
    for list in &found {
        let count = list.len() as u64;
        if count > u64::from(max_per_query) {
            return Err(PdfFailure::TooManyMatches);
        }
        total += count;
    }
    if total > u64::from(max_total) {
        return Err(PdfFailure::TooManyMatches);
    }
    Ok(found
        .iter()
        .map(|list| list.iter().map(match_boxes).collect())
        .collect())
}

/// Runs one call on the document. `RemoveFormFields` replaces the document
/// with its output for the later calls; on a document without form fields
/// it answers `Unchanged` and leaves the document as it is
/// (`remove_form_fields` would always rewrite it).
pub fn run_call(doc: &mut Document, call: &Call) -> Result<Reply, PdfFailure> {
    match call {
        Call::Signature => Err(PdfFailure::Malformed),
        Call::Text => {
            let mut remaining = 4usize << 20;
            let mut pages = Vec::new();
            for page in doc.text().map_err(failed)? {
                let mut text = String::new();
                // Compare advances along the reading axis and centres across it.
                let vertical = matches!(doc.pages()[page.page as usize - 1].rotation, 90 | 270);
                let mut previous: Option<(f64, f64, f64, f64)> = None;
                for glyph in page.glyphs {
                    let b = glyph.bounds;
                    let (x, y, w, h) = if vertical {
                        (b.y, b.x, b.height, b.width)
                    } else {
                        (b.x, b.y, b.width, b.height)
                    };
                    if let Some((px, py, pw, ph)) = previous {
                        let scale = ph.max(h).max(1.);
                        let gap = (x - px - pw).max(px - x - w);
                        let newline = (y + h / 2. - py - ph / 2.).abs() > scale * 0.65;
                        if newline
                            || (gap > scale * 0.2
                                && !text.ends_with(char::is_whitespace)
                                && !glyph.text.starts_with(char::is_whitespace))
                        {
                            remaining = remaining.checked_sub(1).ok_or(PdfFailure::TooComplex)?;
                            text.push(if newline { '\n' } else { ' ' });
                        }
                    }
                    previous = Some((x, y, w, h));
                    remaining = remaining
                        .checked_sub(glyph.text.len())
                        .ok_or(PdfFailure::TooComplex)?;
                    text.push_str(&glyph.text);
                }
                pages.push(text);
            }
            Ok(Reply::Text(pages))
        }
        Call::Open => Ok(Reply::Pages(doc.pages().iter().map(page_box).collect())),
        Call::HasSignatures => doc.has_signatures().map(Reply::Signed).map_err(failed),
        Call::FormFields {
            max_fields,
            max_reply_bytes,
        } => form_fields(doc, *max_fields, *max_reply_bytes).map(Reply::Fields),
        Call::RemoveFormFields => {
            if doc.form_fields().map_err(failed)?.is_empty() {
                return Ok(Reply::Unchanged);
            }
            let bytes = doc.remove_form_fields().map_err(failed)?;
            *doc = open(bytes.clone())?;
            Ok(Reply::Rewritten(bytes.into()))
        }
        Call::FindAnchors {
            queries,
            max_per_query,
            max_total,
        } => find_anchors(doc, queries, *max_per_query, *max_total).map(Reply::Matches),
        Call::StampCheck { text } => doc
            .stamp_all_pages(text)
            .map(|_| Reply::Stamped)
            .map_err(failed),
        Call::Render { page, rule } => {
            let pages = doc.pages();
            let Some(info) = pages.iter().find(|info| info.number == *page) else {
                return Err(PdfFailure::PageOutOfRange {
                    page: *page,
                    pages: pages.len() as u32,
                });
            };
            let planned = plan(&page_box(info), rule);
            let image = doc
                .render(*page, render_size(planned.size))
                .map_err(failed)?;
            let png = encode_png(&image)?;
            Ok(Reply::Image {
                page: *page,
                width: image.width,
                height: image.height,
                png: png.into(),
            })
        }
    }
}

/// Only the worker decodes untrusted images. Keep straight alpha and the
/// original samples, including 16-bit channels. Expand indexed transparency.
pub fn signature(bytes: &[u8]) -> Result<Reply, PdfFailure> {
    let bad = PdfFailure::Malformed;
    if bytes.len() > 1024 * 1024 {
        return Err(bad);
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    let mut reader = decoder.read_info().map_err(|_| bad)?;
    let info = reader.info();
    if info.animation_control.is_some() || info.width > 1600 || info.height > 600 {
        return Err(bad);
    }
    let mut data = vec![0; reader.output_buffer_size().ok_or(bad)?];
    let frame = reader.next_frame(&mut data).map_err(|_| bad)?;
    reader.finish().map_err(|_| bad)?;
    let pixels = &data[..frame.buffer_size()];
    if matches!(
        frame.color_type,
        png::ColorType::Rgba | png::ColorType::GrayscaleAlpha
    ) {
        let size = if frame.bit_depth == png::BitDepth::Sixteen {
            2
        } else {
            1
        };
        if pixels
            .chunks_exact(frame.color_type.samples() * size)
            .all(|p| p[p.len() - size..].iter().all(|b| *b == 0))
        {
            return Err(bad);
        }
    }
    let mut output = Vec::new();
    let mut encoder = png::Encoder::new(&mut output, frame.width, frame.height);
    encoder.set_color(frame.color_type);
    encoder.set_depth(frame.bit_depth);
    let mut writer = encoder.write_header().map_err(|_| bad)?;
    writer.write_image_data(pixels).map_err(|_| bad)?;
    writer.finish().map_err(|_| bad)?;
    Ok(Reply::Rewritten(output.into()))
}

/// Reads an HTML source and lays out what it gave (Plan 2.4 spec §4, §9).
/// What the sender wrote wrong comes back as problems: a source that is
/// not UTF-8, a refused tag, content that does not fit the page.
pub fn read_html(
    job: &signxline_api::render::HtmlJob,
    fonts: &signxline_fonts::Fonts,
) -> signxline_api::render::HtmlRead {
    use signxline_api::render::{HtmlLaid, HtmlRead, html_too_large};
    use signxline_templates::{Code, Problems, RenderError};
    let refused = |place: &str, code: Code, text: &str| {
        let mut problems = Problems::default();
        problems.add(place, code, text);
        HtmlRead::Refused(problems)
    };
    if let Some(problems) = html_too_large(job) {
        return HtmlRead::Refused(problems);
    }
    let Ok(source) = std::str::from_utf8(&job.source) else {
        return refused("source", Code::Invalid, "The source is not UTF-8.");
    };
    let document =
        match signxline_templates::read_html(source, &job.settings, &job.recipients, &job.tabs) {
            Ok(document) => document,
            Err(problems) => return HtmlRead::Refused(problems),
        };
    match signxline_templates::render(&document.filled, fonts, job.made_at) {
        Ok(rendered) => HtmlRead::Laid(HtmlLaid { document, rendered }),
        // The library's own text is not the sender's to read.
        Err(RenderError::Pdf(_)) => {
            refused("", Code::Invalid, "The document could not be laid out.")
        }
        Err(RenderError::Pages) => refused("", Code::Limit, &RenderError::Pages.to_string()),
        Err(e) => refused("", Code::Invalid, &e.to_string()),
    }
}
