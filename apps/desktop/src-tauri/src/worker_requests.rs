//! What a worker does for each request (Plan 4.2 spec §4.1, §4.3 and §5).
//!
//! Each function takes the bytes that came with its request, and gives its
//! reply with the bytes that go back. Nothing here writes a log or a message:
//! a refusal is one of a closed list of reasons.

use signxline_core::layout::{Area, Laid, LayoutError, MIN_SIZE, lay_out};
use signxline_fonts::Fonts;
use signxline_pdf::{
    Document, Drawn, FieldKind, FormField, Meta, PageImage, PdfError, RenderSize, Space,
    signature_pixels,
};
use time::OffsetDateTime;

use crate::items::{Choice, Field, Item, ItemKind, Kind, PageSize, Rect};
use crate::worker::{EXIT_CHECK, EXIT_OUTPUT, EXIT_REQUEST};
use crate::worker_protocol::{Build, Reason, Reply};

/// The font size that every text starts from, in points.
const TEXT_SIZE: f32 = 10.0;

/// How much smaller each try is than the one before.
const SIZE_STEP: f32 = 0.5;

/// Why a request has no answer.
#[derive(Debug)]
pub(crate) enum Failure {
    /// Because of the document or an item: the app is told.
    Refused(Reason),
    /// Because of the app or the worker itself: the worker ends with this code.
    /// A mistake of the app is never told as a damaged document.
    Exit(u8),
}

impl From<PdfError> for Failure {
    fn from(error: PdfError) -> Failure {
        match error {
            // The page, the width and the ID come from the app's request.
            PdfError::PageOutOfRange { .. } | PdfError::InvalidSize | PdfError::UnsupportedText => {
                Failure::Exit(EXIT_REQUEST)
            }
            error => Failure::Refused(reason(&error)),
        }
    }
}

/// The reply and the bytes frames that follow it.
pub(crate) type Outcome = Result<(Reply, Vec<Vec<u8>>), Failure>;

/// What the app is told about an error of the PDF engine. That a value can't
/// be drawn isn't in here, because [`build`] says which one it is. Nor are the
/// mistakes of the app, which [`Failure`] takes out first.
fn reason(error: &PdfError) -> Reason {
    match error {
        PdfError::PasswordRequired | PdfError::UnsupportedEncryption => Reason::Password,
        PdfError::Signed => Reason::Signed,
        PdfError::TooComplex | PdfError::ImageTooLarge { .. } => Reason::TooComplex,
        PdfError::LayersNotSupported => Reason::Layers,
        PdfError::AnnotationWithoutAppearance | PdfError::FieldWithoutAppearance => {
            Reason::CannotDraw
        }
        _ => Reason::Damaged,
    }
}

fn unusable(item: usize) -> Failure {
    Failure::Refused(Reason::Unusable { item })
}

fn load_fonts() -> Result<Fonts, Failure> {
    Fonts::load(None).map_err(|_| Failure::Exit(EXIT_REQUEST))
}

// ----------------------------------------------------------------- prepare

/// Makes the document ready to be drawn on, and lists its fields.
pub(crate) fn prepare(original: Vec<u8>) -> Outcome {
    let document = Document::open(original)?;
    // First, because signature fields are deleted below without a word.
    if document.has_signatures()? {
        return Err(Failure::Refused(Reason::Signed));
    }
    let found = document.form_fields()?;
    let without_fields = document.remove_form_fields()?;
    drop(document);
    let prepared = Document::open(without_fields)?.flatten()?.bytes;
    let pages: Vec<PageSize> = Document::open(prepared.clone())?
        .pages()
        .iter()
        .map(PageSize::from)
        .collect();

    let mut fields: Vec<Field> = Vec::new();
    for field in found {
        let index = fields.len();
        fields.extend(visible(field, &pages, index));
    }
    let fonts = load_fonts()?;
    let is_unusable = |field: &&Field| {
        let multiline = match field.kind {
            Kind::Text { multiline, .. } => multiline,
            _ => false,
        };
        let area = area(field.bounds, !multiline);
        field
            .shown()
            .is_some_and(|text| laid_out(text, area, &fonts).is_err())
    };
    let unusable = fields.iter().filter(is_unusable);
    let unusable = unusable.map(|field| field.index).collect();

    let reply = Reply::Prepared {
        pages,
        fields,
        unusable,
    };
    Ok((reply, vec![prepared]))
}

/// The field as the app knows it, or `None` for one that nobody sees and for a
/// push button, which has no value.
fn visible(field: FormField, pages: &[PageSize], index: usize) -> Option<Field> {
    if field.hidden {
        return None;
    }
    let is_text = matches!(field.kind, FieldKind::Text { .. });
    let kind = match field.kind {
        FieldKind::PushButton => return None,
        FieldKind::Text {
            multiline,
            max_length,
        } => Kind::Text {
            multiline,
            max_length,
        },
        FieldKind::CheckBox { on_state, checked } => Kind::CheckBox { on_state, checked },
        FieldKind::Radio { on_state, checked } => Kind::Radio { on_state, checked },
        FieldKind::Choice {
            options,
            combo,
            multi_select,
        } => {
            let options = options.into_iter().map(|option| Choice {
                export: option.export,
                display: option.display,
            });
            Kind::Choice {
                options: options.collect(),
                combo,
                multi_select,
            }
        }
        FieldKind::Signature { .. } => Kind::Signature,
    };
    // Every field is on one of the pages.
    let place = usize::try_from(field.page).ok()?.checked_sub(1)?;
    let bounds = cut(field.bounds.into(), pages.get(place)?)?;
    let value = if is_text {
        // Many programs write `\r` for a line break, and the layout refuses it.
        let lines = |value: String| value.replace("\r\n", "\n").replace('\r', "\n");
        field.value.map(lines)
    } else {
        field.value
    };
    let group = if field.name.is_empty() {
        format!("#{index}")
    } else {
        format!("={}", field.name)
    };
    Some(Field {
        index,
        name: field.name,
        group,
        kind,
        page: field.page,
        bounds,
        value,
        read_only: field.read_only,
        required: field.required,
    })
}

/// The part of a rectangle that is on the page, because a value must be drawn
/// there as a whole. `None` if there is none.
fn cut(rect: Rect, page: &PageSize) -> Option<Rect> {
    let (x, y) = (rect.x.max(0.0), rect.y.max(0.0));
    let width = (rect.x + rect.width).min(page.width) - x;
    let height = (rect.y + rect.height).min(page.height) - y;
    (width > 0.0 && height > 0.0).then_some(Rect {
        x,
        y,
        width,
        height,
    })
}

// ------------------------------------------------------------------ render

/// Draws a page of the prepared file, this many pixels wide.
pub(crate) fn render(prepared: Vec<u8>, page: u32, width: u32) -> Outcome {
    let image = Document::open(prepared)?.render(page, RenderSize::Width(width))?;
    let png = to_png(&image).map_err(|_| Failure::Exit(EXIT_OUTPUT))?;
    Ok((Reply::Rendered, vec![png]))
}

fn to_png(image: &PageImage) -> Result<Vec<u8>, png::EncodingError> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&image.rgba)?;
    writer.finish()?;
    Ok(bytes)
}

// ------------------------------------------------------------------- build

/// Draws the items on the prepared file, and adds the space for a seal if one
/// is asked for.
pub(crate) fn build(build: Build, frames: Vec<Vec<u8>>) -> Outcome {
    let Build {
        items,
        space,
        seconds,
        id,
    } = build;
    let mut frames = frames.into_iter();
    let mut next = || frames.next().ok_or(Failure::Exit(EXIT_REQUEST));
    let document = Document::open(next()?)?;
    let fonts = load_fonts()?;

    // Looked at once each, however many items use it.
    let mut image = |kind: ItemKind| -> Result<Vec<u8>, Failure> {
        let Some(first) = items.iter().position(|item| item.kind == kind) else {
            return Ok(Vec::new());
        };
        let png = next()?;
        match signature_pixels(&png) {
            Some(_) => Ok(png),
            None => Err(unusable(first)),
        }
    };
    let signature = image(ItemKind::Signature)?;
    let initials = image(ItemKind::Initials)?;

    let mut drawn = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let item = to_drawn(item, &fonts, &signature, &initials);
        drawn.push(item.map_err(|_| unusable(index))?);
    }
    let meta = Meta {
        envelope_id: id,
        audit_hash: None,
        stamp: false,
    };
    let copy = match document.draw(&drawn, &fonts, &meta) {
        Err(PdfError::UnusableValue) => {
            return Err(find_unusable(&document, &drawn, &fonts, &meta));
        }
        copy => copy?,
    };
    if space == 0 {
        return Ok((Reply::Built { space: None }, vec![copy]));
    }

    let at = OffsetDateTime::from_unix_timestamp(seconds);
    let at = at.map_err(|_| Failure::Exit(EXIT_REQUEST))?;
    let (copy, space) = Document::open(copy)?.with_space(space, at)?;
    checked(copy, space)
}

/// The answer with a copy that has a space for a seal, if the space is found
/// again in the copy as it is.
fn checked(copy: Vec<u8>, space: Space) -> Outcome {
    if !holds_space(copy.clone(), &space) {
        return Err(Failure::Exit(EXIT_CHECK));
    }
    Ok((Reply::Built { space: Some(space) }, vec![copy]))
}

fn to_drawn(
    item: &Item,
    fonts: &Fonts,
    signature: &[u8],
    initials: &[u8],
) -> Result<Drawn, LayoutError> {
    let page = item.page;
    // Only a text looks at `one_line`.
    let whole = area(item.rect, false);
    let image = |png: &[u8]| Drawn::Image {
        page,
        area: whole,
        png: png.to_vec(),
    };
    Ok(match &item.kind {
        ItemKind::Text { value, multiline } => {
            let area = area(item.rect, !multiline);
            let laid = laid_out(value, area, fonts)?;
            Drawn::Text { page, area, laid }
        }
        ItemKind::Check { on } => Drawn::Check {
            page,
            area: whole,
            on: *on,
        },
        ItemKind::Radio { on } => Drawn::Radio {
            page,
            area: whole,
            on: *on,
        },
        ItemKind::Signature => image(signature),
        ItemKind::Initials => image(initials),
    })
}

fn area(rect: Rect, one_line: bool) -> Area {
    Area {
        x: rect.x as f32,
        y: rect.y as f32,
        width: rect.width as f32,
        height: rect.height as f32,
        one_line,
    }
}

/// Lays a text out in the largest size that fits. `lay_out` makes a single
/// line smaller only if it is too wide, so one that is too high is tried
/// again in each smaller size.
fn laid_out(text: &str, area: Area, fonts: &Fonts) -> Result<Laid, LayoutError> {
    let chain = fonts.chain("", false);
    let mut size = TEXT_SIZE;
    loop {
        match lay_out(text, &chain, size, area, fonts) {
            Err(LayoutError::TooLong) if area.one_line && size > MIN_SIZE => size -= SIZE_STEP,
            laid => return laid,
        }
    }
}

/// Finds the first item that can't be drawn, once drawing all of them has
/// failed for one: the last of the shortest list of first items that fails
/// too.
fn find_unusable(document: &Document, drawn: &[Drawn], fonts: &Fonts, meta: &Meta) -> Failure {
    // So many of the first items can be drawn, and so many can't.
    let (mut good, mut bad) = (0, drawn.len());
    while bad - good > 1 {
        let middle = good + (bad - good) / 2;
        match document.draw(&drawn[..middle], fonts, meta) {
            Ok(_) => good = middle,
            Err(PdfError::UnusableValue) => bad = middle,
            Err(error) => return error.into(),
        }
    }
    match bad.checked_sub(1) {
        Some(item) => unusable(item),
        // Without an item, it is the document.
        None => Failure::Refused(Reason::Damaged),
    }
}

// ------------------------------------------------------------------ verify

/// Whether the copy still has this space. One that can't be read has none.
pub(crate) fn verify(copy: Vec<u8>, space: &Space) -> Outcome {
    let same = holds_space(copy, space);
    Ok((Reply::Verified { same }, Vec::new()))
}

/// Opens the file anew, and compares the space found in it.
fn holds_space(file: Vec<u8>, space: &Space) -> bool {
    Document::open(file)
        .and_then(|document| document.find_space())
        .is_ok_and(|found| found == *space)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use lopdf::{Dictionary, Object, StringFormat, dictionary};

    use super::{Failure, area, checked, find_unusable, laid_out, reason};
    use crate::items::{Choice, Field, Item, ItemKind, Kind, PageSize, Rect};
    use crate::test_pdfs::{
        Page, add_annotation, add_field, add_form, add_layer, document, encrypt, save_classic,
    };
    use crate::worker::tests::workers;
    use crate::worker::{EXIT_CHECK, EXIT_REQUEST};
    use crate::worker_protocol::{Answer, Build, Reason, Reply, Request, WorkerFailure};
    use crate::workers::Deadline;
    use signxline_core::layout::{LayoutError, lay_out};
    use signxline_fonts::Fonts;
    use signxline_pdf::{Document, Drawn, Meta, PageImage, PdfError, RenderSize, Space};

    const ID: &str = "offline-0123456789abcdef0123456789abcdef";
    const UPRIGHT: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

    // ------------------------------------------------------- the documents

    fn one_page() -> lopdf::Document {
        document(&[Page::default()])
    }

    fn string(text: &str) -> Object {
        Object::string_literal(text)
    }

    /// The value of a field flag. The lowest bit is 1.
    fn bit(number: u32) -> u32 {
        1 << (number - 1)
    }

    /// `[x0 y0 x1 y1]` in the page's own space.
    fn corners(values: [i64; 4]) -> Vec<Object> {
        values.map(Object::from).to_vec()
    }

    /// The appearances of a button that is on in this state.
    fn states(doc: &mut lopdf::Document, on: &str) -> Dictionary {
        let mut states = Dictionary::new();
        for name in ["Off", on] {
            let form = add_form(doc, UPRIGHT, "");
            states.set(name, form);
        }
        dictionary! { "N" => states }
    }

    /// A PNG with one colour for each pixel.
    fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        let mut data = Vec::new();
        for y in 0..height {
            for x in 0..width {
                data.extend(pixel(x, y));
            }
        }
        writer.write_image_data(&data).unwrap();
        writer.finish().unwrap();
        bytes
    }

    /// Transparent on the left, black on the right.
    fn half_black() -> Vec<u8> {
        png(40, 20, |x, _| if x < 20 { [0; 4] } else { BLACK })
    }

    const BLACK: [u8; 4] = [0, 0, 0, 255];
    const RED: [u8; 4] = [255, 0, 0, 255];

    // --------------------------------------------------------- the workers

    /// Sends a request to a real worker.
    async fn call(request: Request, bytes: Vec<Vec<u8>>) -> Result<Answer, WorkerFailure> {
        let deadline = match request {
            Request::Prepare => Deadline::Prepare,
            Request::Render { .. } => Deadline::Render,
            Request::Build(_) => Deadline::Build,
            Request::Verify { .. } | Request::Echo(_) => Deadline::Verify,
        };
        workers().call(request, bytes, deadline).await
    }

    fn reason_of(result: Result<Answer, WorkerFailure>) -> Reason {
        match result {
            Err(WorkerFailure::Refused(reason)) => reason,
            other => panic!("not refused: {other:?}"),
        }
    }

    /// What `prepare` answers, and the prepared file.
    struct Ready {
        pages: Vec<PageSize>,
        fields: Vec<Field>,
        unusable: Vec<usize>,
        file: Vec<u8>,
    }

    async fn ready(doc: lopdf::Document) -> Ready {
        let mut answer = call(Request::Prepare, vec![save_classic(doc)])
            .await
            .unwrap();
        let Reply::Prepared {
            pages,
            fields,
            unusable,
        } = answer.reply
        else {
            panic!("the reply to another request");
        };
        Ready {
            pages,
            fields,
            unusable,
            file: answer.bytes.remove(0),
        }
    }

    /// The prepared file of a page with nothing but "Hello" near its top.
    async fn plain() -> Vec<u8> {
        ready(one_page()).await.file
    }

    async fn refused_to_prepare(file: Vec<u8>) -> Reason {
        reason_of(call(Request::Prepare, vec![file]).await)
    }

    fn order(items: Vec<Item>, space: usize) -> Request {
        Request::Build(Build {
            items,
            space,
            seconds: 1_800_000_000,
            id: ID.into(),
        })
    }

    /// The copy, and its space for a seal. `frames` begins with the prepared
    /// file.
    async fn copy_with(
        items: Vec<Item>,
        space: usize,
        frames: Vec<Vec<u8>>,
    ) -> (Vec<u8>, Option<Space>) {
        let mut answer = call(order(items, space), frames).await.unwrap();
        let Reply::Built { space } = answer.reply else {
            panic!("the reply to another request");
        };
        (answer.bytes.remove(0), space)
    }

    async fn copy(items: Vec<Item>, frames: Vec<Vec<u8>>) -> Vec<u8> {
        copy_with(items, 0, frames).await.0
    }

    // ----------------------------------------------------------- the items

    const fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn item(rect: Rect, kind: ItemKind) -> Item {
        Item {
            page: 1,
            rect,
            kind,
        }
    }

    fn line(rect: Rect, value: &str) -> Item {
        let value = value.into();
        let multiline = false;
        item(rect, ItemKind::Text { value, multiline })
    }

    // ------------------------------------------------------- what is there

    fn open(file: &[u8]) -> Document {
        Document::open(file.to_vec()).unwrap()
    }

    /// The text of the first page.
    fn text(file: &[u8]) -> String {
        let pages = open(file).text().unwrap();
        let glyphs = pages[0].glyphs.iter();
        glyphs.map(|glyph| glyph.text.as_str()).collect()
    }

    fn has(file: &[u8], part: &str) -> bool {
        file.windows(part.len())
            .any(|bytes| bytes == part.as_bytes())
    }

    /// The first page with one pixel for each point.
    fn image(file: &[u8]) -> PageImage {
        open(file).render(1, RenderSize::Scale(1.0)).unwrap()
    }

    fn pixel(image: &PageImage, x: usize, y: usize) -> [u8; 4] {
        image.rgba.as_chunks::<4>().0[y * image.width as usize + x]
    }

    /// Whether two images are the same inside a rectangle, and outside it.
    fn is_same(one: &PageImage, other: &PageImage, rect: Rect) -> (bool, bool) {
        assert_eq!((one.width, one.height), (other.width, other.height));
        let (mut inside, mut outside) = (true, true);
        for y in 0..one.height as usize {
            for x in 0..one.width as usize {
                let is_equal = pixel(one, x, y) == pixel(other, x, y);
                let (across, down) = (x as f64 + 0.5 - rect.x, y as f64 + 0.5 - rect.y);
                let is_inside =
                    (0.0..rect.width).contains(&across) && (0.0..rect.height).contains(&down);
                if is_inside {
                    inside &= is_equal;
                } else {
                    outside &= is_equal;
                }
            }
        }
        (inside, outside)
    }

    // ------------------------------------------------------------- prepare

    #[tokio::test]
    async fn prepare_lists_fields() {
        let mut doc = one_page();
        // One below the other.
        let place = |row: i64| corners([100, 700 - 40 * row, 200, 720 - 40 * row]);
        let entries = dictionary! {
            "FT" => "Tx", "T" => string("city"), "V" => string("Berlin"), "MaxLen" => 20,
            "Rect" => place(0),
        };
        add_field(&mut doc, 1, entries);
        let entries = dictionary! {
            "FT" => "Tx", "T" => string("story"), "Ff" => bit(1) | bit(2) | bit(13),
            "Rect" => place(1),
        };
        add_field(&mut doc, 1, entries);
        let look = states(&mut doc, "Yes");
        let entries = dictionary! {
            "FT" => "Btn", "T" => string("agree"), "AS" => "Yes", "AP" => look,
            "Rect" => place(2),
        };
        add_field(&mut doc, 1, entries);
        let group = doc.add_object(dictionary! {
            "FT" => "Btn", "Ff" => bit(16), "T" => string("size"), "V" => "M",
        });
        for (row, state, shown) in [(3, "S", "Off"), (4, "M", "M")] {
            let look = states(&mut doc, state);
            let entries = dictionary! {
                "Parent" => group, "AS" => shown, "AP" => look, "Rect" => place(row),
            };
            add_field(&mut doc, 1, entries);
        }
        let option = |export: &str, display: &str| -> Object {
            vec![string(export), string(display)].into()
        };
        let entries = dictionary! {
            "FT" => "Ch", "T" => string("colour"), "Ff" => bit(18), "V" => string("r"),
            "Opt" => vec![option("r", "Red"), option("b", "Blue")],
            "Rect" => place(5),
        };
        add_field(&mut doc, 1, entries);
        let entries = dictionary! { "FT" => "Sig", "T" => string("sign"), "Rect" => place(6) };
        add_field(&mut doc, 1, entries);
        let entries = dictionary! {
            "FT" => "Btn", "T" => string("push"), "Ff" => bit(17), "Rect" => place(7),
        };
        add_field(&mut doc, 1, entries);
        let entries = dictionary! {
            "FT" => "Tx", "T" => string("secret"), "V" => string("hidden"), "F" => bit(2),
            "Rect" => place(8),
        };
        add_field(&mut doc, 1, entries);

        let ready = ready(doc).await;
        let choice = |export: &str, display: &str| Choice {
            export: export.into(),
            display: display.into(),
        };
        let radio = |state: &str, checked| Kind::Radio {
            on_state: state.into(),
            checked,
        };
        let expected = [
            (
                "city",
                Kind::Text {
                    multiline: false,
                    max_length: Some(20),
                },
            ),
            (
                "story",
                Kind::Text {
                    multiline: true,
                    max_length: None,
                },
            ),
            (
                "agree",
                Kind::CheckBox {
                    on_state: "Yes".into(),
                    checked: true,
                },
            ),
            ("size", radio("S", false)),
            ("size", radio("M", true)),
            (
                "colour",
                Kind::Choice {
                    options: vec![choice("r", "Red"), choice("b", "Blue")],
                    combo: true,
                    multi_select: false,
                },
            ),
            ("sign", Kind::Signature),
        ];
        assert_eq!(ready.fields.len(), expected.len());
        for (at, (field, (name, kind))) in ready.fields.iter().zip(expected).enumerate() {
            assert_eq!(field.index, at);
            assert_eq!(field.name, name);
            assert_eq!(field.group, format!("={name}"));
            assert!(field.kind == kind, "{name}: {field:?}");
            assert_eq!(field.page, 1, "{name}");
            let top = 72.0 + 40.0 * at as f64;
            assert_eq!(field.bounds, rect(100.0, top, 100.0, 20.0), "{name}");
            // Only the second is read-only and required.
            assert_eq!((field.read_only, field.required), (at == 1, at == 1));
        }
        assert_eq!(ready.fields[0].value.as_deref(), Some("Berlin"));
        assert_eq!(ready.fields[5].value.as_deref(), Some("r"));
        assert!(ready.unusable.is_empty(), "{:?}", ready.unusable);
    }

    #[tokio::test]
    async fn places_of_one_field_share_a_group() {
        let mut doc = one_page();
        let parent = doc.add_object(dictionary! { "FT" => "Tx", "T" => string("name") });
        for _ in 0..2 {
            add_field(&mut doc, 1, dictionary! { "Parent" => parent });
        }
        for _ in 0..2 {
            add_field(&mut doc, 1, dictionary! { "FT" => "Tx" });
        }
        // A name that looks like the group of a field without one.
        let entries = dictionary! { "FT" => "Tx", "T" => string("#2") };
        add_field(&mut doc, 1, entries);
        let fields = ready(doc).await.fields;
        let groups: Vec<&str> = fields.iter().map(|field| field.group.as_str()).collect();
        assert_eq!(groups, ["=name", "=name", "#2", "#3", "=#2"]);
        let names: Vec<&str> = fields.iter().map(|field| field.name.as_str()).collect();
        assert_eq!(names, ["name", "name", "", "", "#2"]);
    }

    #[tokio::test]
    async fn prepared_file_has_no_fields() {
        let turned = Page {
            rotate: Some(90),
            ..Page::default()
        };
        let mut doc = document(&[Page::default(), turned]);
        for page in [1, 2] {
            let entries = dictionary! { "FT" => "Tx", "V" => string("old") };
            add_field(&mut doc, page, entries);
        }
        let ready = ready(doc).await;
        assert_eq!(ready.fields.len(), 2);
        assert!(open(&ready.file).form_fields().unwrap().is_empty());
        let size = |width, height, rotation| PageSize {
            width,
            height,
            rotation,
        };
        let expected = [size(612.0, 792.0, 0), size(792.0, 612.0, 90)];
        assert_eq!(ready.pages, expected);
    }

    #[tokio::test]
    async fn signed_is_refused() {
        let mut doc = one_page();
        let signature = dictionary! {
            "Type" => "Sig", "Filter" => "Adobe.PPKLite", "Contents" => string("none"),
        };
        add_field(&mut doc, 1, dictionary! { "FT" => "Sig", "V" => signature });
        let reason = refused_to_prepare(save_classic(doc)).await;
        assert_eq!(reason, Reason::Signed);
    }

    #[tokio::test]
    async fn password_is_refused() {
        let mut doc = one_page();
        encrypt(&mut doc, "owner", "user");
        let reason = refused_to_prepare(save_classic(doc)).await;
        assert_eq!(reason, Reason::Password);
    }

    #[tokio::test]
    async fn empty_password_opens() {
        let mut doc = one_page();
        encrypt(&mut doc, "owner", "");
        assert_eq!(text(&ready(doc).await.file), "Hello");
    }

    #[tokio::test]
    async fn damaged_is_refused() {
        let reason = refused_to_prepare(b"not a PDF".to_vec()).await;
        assert_eq!(reason, Reason::Damaged);
    }

    #[tokio::test]
    async fn layers_are_refused() {
        let mut doc = one_page();
        let layer = add_layer(&mut doc, false);
        let look = add_form(&mut doc, UPRIGHT, "0 0 1 rg 0 0 612 792 re f");
        let stamp = dictionary! {
            "Type" => "Annot",
            "Subtype" => "Stamp",
            "Rect" => corners([300, 300, 350, 350]),
            "AP" => dictionary! { "N" => look },
            "OC" => layer,
        };
        let stamp = doc.add_object(stamp);
        add_annotation(&mut doc, 1, stamp);
        let reason = refused_to_prepare(save_classic(doc)).await;
        assert_eq!(reason, Reason::Layers);
    }

    #[tokio::test]
    async fn existing_value_that_cannot_be_drawn() {
        let mut doc = one_page();
        // U+4E2D U+6587.
        let chinese = Object::string_literal(b"\xFE\xFF\x4E\x2D\x65\x87".to_vec());
        for value in [string("ok"), chinese] {
            add_field(&mut doc, 1, dictionary! { "FT" => "Tx", "V" => value });
        }
        let ready = ready(doc).await;
        assert_eq!(ready.fields.len(), 2);
        assert_eq!(ready.unusable, [1]);
    }

    #[tokio::test]
    async fn line_breaks_of_a_value() {
        let mut doc = one_page();
        // In hexadecimal, because a reader changes line breaks in the other kind.
        let value = Object::String(b"one\rtwo\r\nthree".to_vec(), StringFormat::Hexadecimal);
        let entries = dictionary! {
            "FT" => "Tx", "Ff" => bit(13), "V" => value,
            "Rect" => corners([100, 600, 300, 660]),
        };
        add_field(&mut doc, 1, entries);
        let ready = ready(doc).await;
        let value = ready.fields[0].value.as_deref();
        assert_eq!(value, Some("one\ntwo\nthree"));
        assert!(ready.unusable.is_empty());
    }

    #[tokio::test]
    async fn a_field_over_the_edge_is_cut_to_its_page() {
        let mut doc = one_page();
        // Off the page, without a width, and over the edge.
        for place in [
            [700, 700, 720, 720],
            [100, 700, 100, 720],
            [600, 700, 630, 720],
        ] {
            let entries = dictionary! { "FT" => "Btn", "Rect" => corners(place) };
            add_field(&mut doc, 1, entries);
        }
        let ready = ready(doc).await;
        assert_eq!(ready.fields.len(), 1);
        let bounds = ready.fields[0].bounds;
        assert_eq!(bounds, rect(600.0, 72.0, 12.0, 20.0));

        let before = image(&ready.file);
        let check = item(bounds, ItemKind::Check { on: true });
        let after = image(&copy(vec![check], vec![ready.file]).await);
        assert!(!is_same(&before, &after, bounds).0, "nothing is drawn");
    }

    #[test]
    fn a_choice_shows_its_option() {
        let choice = |export: &str, display: &str| Choice {
            export: export.into(),
            display: display.into(),
        };
        let field = |kind: Kind, value: Option<&str>| Field {
            index: 0,
            name: String::new(),
            group: "#0".into(),
            kind,
            page: 1,
            bounds: rect(0.0, 0.0, 10.0, 10.0),
            value: value.map(str::to_owned),
            read_only: false,
            required: false,
        };
        for (value, shown) in [
            (Some("r"), Some("Red")),
            (Some("r\nb"), Some("Red")),
            (Some("b\nr"), Some("Two lines")),
            (Some("other"), Some("other")),
            (Some(""), None),
            (None, None),
        ] {
            let kind = Kind::Choice {
                options: vec![
                    choice("b", "Blue"),
                    choice("r", "Red"),
                    choice("b\nr", "Two lines"),
                ],
                combo: false,
                multi_select: true,
            };
            assert_eq!(field(kind, value).shown(), shown, "{value:?}");
        }
        let text = Kind::Text {
            multiline: true,
            max_length: None,
        };
        let lines = Some("one\ntwo");
        assert_eq!(field(text.clone(), lines).shown(), lines);
        assert_eq!(field(text, Some("")).shown(), None);
        let check_box = Kind::CheckBox {
            on_state: "Yes".into(),
            checked: true,
        };
        assert_eq!(field(check_box, Some("Yes")).shown(), None);
    }

    #[test]
    fn errors_have_their_reason() {
        for (error, expected) in [
            (PdfError::PasswordRequired, Reason::Password),
            (PdfError::UnsupportedEncryption, Reason::Password),
            (PdfError::Signed, Reason::Signed),
            (PdfError::TooComplex, Reason::TooComplex),
            (
                PdfError::ImageTooLarge {
                    width: 9000,
                    height: 9000,
                },
                Reason::TooComplex,
            ),
            (PdfError::LayersNotSupported, Reason::Layers),
            (PdfError::AnnotationWithoutAppearance, Reason::CannotDraw),
            (PdfError::FieldWithoutAppearance, Reason::CannotDraw),
            (PdfError::NoPages, Reason::Damaged),
            (PdfError::CannotRewrite, Reason::Damaged),
        ] {
            assert_eq!(reason(&error), expected, "{error:?}");
        }
    }

    #[test]
    fn a_mistake_of_the_app_is_no_refusal() {
        for error in [
            PdfError::PageOutOfRange { page: 2, pages: 1 },
            PdfError::InvalidSize,
            PdfError::UnsupportedText,
        ] {
            let failure = Failure::from(error);
            assert!(
                matches!(failure, Failure::Exit(EXIT_REQUEST)),
                "{failure:?}"
            );
        }
        let failure = Failure::from(PdfError::Malformed);
        assert!(
            matches!(failure, Failure::Refused(Reason::Damaged)),
            "{failure:?}"
        );
    }

    /// Only the worker knows how many pages there are, so it is started.
    #[tokio::test]
    async fn a_page_past_the_end_is_crashed() {
        let file = plain().await;
        let check = item(rect(100.0, 200.0, 20.0, 20.0), ItemKind::Check { on: true });
        let render = Request::Render {
            page: 2,
            width: 100,
        };
        let build = order(vec![Item { page: 2, ..check }], 0);
        for request in [render, build] {
            let shown = format!("{request:?}");
            let workers = workers();
            let result = workers.call(request, vec![file.clone()], Deadline::Build);
            let failure = result.await.unwrap_err();
            assert_eq!(failure, WorkerFailure::Crashed, "{shown}");
            assert_eq!(workers.started(), 1, "{shown}");
        }
    }

    // -------------------------------------------------------------- render

    #[tokio::test]
    async fn render_is_a_png() {
        let file = plain().await;
        let request = Request::Render {
            page: 1,
            width: 100,
        };
        let answer = call(request, vec![file.clone()]).await.unwrap();
        let decoder = png::Decoder::new(Cursor::new(&answer.bytes[0]));
        let mut reader = decoder.read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((info.width, info.height), (100, 129));
        let format = (info.color_type, info.bit_depth);
        assert_eq!(format, (png::ColorType::Rgba, png::BitDepth::Eight));
        let expected = open(&file).render(1, RenderSize::Width(100)).unwrap();
        assert!(pixels == expected.rgba, "another image");

        for width in [0, 8193] {
            let workers = workers();
            let request = Request::Render { page: 1, width };
            let result = workers.call(request, vec![file.clone()], Deadline::Render);
            assert_eq!(result.await.unwrap_err(), WorkerFailure::Crashed, "{width}");
            assert_eq!(workers.started(), 0, "{width}");
        }
    }

    // --------------------------------------------------------------- build

    #[tokio::test]
    async fn build_draws_values() {
        let mut doc = one_page();
        add_field(
            &mut doc,
            1,
            dictionary! { "FT" => "Tx", "V" => string("old") },
        );
        let file = ready(doc).await.file;
        let (check, radio) = (
            rect(100.0, 300.0, 20.0, 20.0),
            rect(100.0, 340.0, 20.0, 20.0),
        );
        let lines = ItemKind::Text {
            value: "second row\nthird row".into(),
            multiline: true,
        };
        let items = vec![
            line(rect(100.0, 200.0, 200.0, 20.0), "Ada Lovelace"),
            item(rect(100.0, 240.0, 200.0, 40.0), lines),
            item(check, ItemKind::Check { on: true }),
            item(radio, ItemKind::Radio { on: true }),
        ];
        let copy = copy(items, vec![file.clone()]).await;
        let found = text(&copy);
        for value in ["Hello", "Ada Lovelace", "second row", "third row"] {
            assert!(found.contains(value), "{value} is not in {found}");
        }
        assert!(!found.contains("old"), "{found}");
        assert!(open(&copy).form_fields().unwrap().is_empty());
        let (before, after) = (image(&file), image(&copy));
        assert!(!is_same(&before, &after, check).0, "no check");
        assert!(!is_same(&before, &after, radio).0, "no radio button");
    }

    #[tokio::test]
    async fn hidden_values_are_absent() {
        const VALUE: &str = "hidden-value-1";
        let mut doc = one_page();
        // Its appearance shows the value too.
        let content = format!("BT /F1 18 Tf 4 9 Td ({VALUE}) Tj ET");
        let look = add_form(&mut doc, UPRIGHT, &content);
        let entries = dictionary! {
            "FT" => "Tx", "T" => string("secret"), "V" => string(VALUE), "F" => bit(2),
            "AP" => dictionary! { "N" => look },
        };
        add_field(&mut doc, 1, entries);
        assert!(has(&save_classic(doc.clone()), VALUE));
        let ready = ready(doc).await;
        assert!(ready.fields.is_empty());
        let copy = copy(Vec::new(), vec![ready.file.clone()]).await;
        for file in [ready.file, copy] {
            assert_eq!(text(&file), "Hello");
            assert!(!has(&file, VALUE));
        }
    }

    #[tokio::test]
    async fn long_text_shrinks_then_is_refused() {
        const LONG: &str = "Long enough name";
        let place = rect(100.0, 200.0, 60.0, 14.0);
        let fonts = Fonts::load(None).unwrap();
        let laid = laid_out(LONG, area(place, true), &fonts).unwrap();
        assert!(laid.size < 10.0, "{}", laid.size);

        let file = plain().await;
        let copy = copy(vec![line(place, LONG)], vec![file.clone()]).await;
        let found = text(&copy);
        assert!(found.contains(LONG), "{found}");

        let items = vec![line(place, "short"), line(place, &"n".repeat(60))];
        let reason = reason_of(call(order(items, 0), vec![file]).await);
        assert_eq!(reason, Reason::Unusable { item: 1 });
    }

    /// A line of 10 points is higher than this one's place.
    #[tokio::test]
    async fn a_low_line_shrinks() {
        let place = rect(100.0, 200.0, 100.0, 9.0);
        let fonts = Fonts::load(None).unwrap();
        let chain = fonts.chain("", false);
        let at_once = lay_out("low", &chain, 10.0, area(place, true), &fonts);
        assert_eq!(at_once.err(), Some(LayoutError::TooLong));

        let copy = copy(vec![line(place, "low")], vec![plain().await]).await;
        let found = text(&copy);
        assert!(found.contains("low"), "{found}");
    }

    #[tokio::test]
    async fn an_item_off_its_page_is_named() {
        let items = vec![
            line(rect(100.0, 200.0, 100.0, 20.0), "one"),
            item(rect(700.0, 200.0, 20.0, 20.0), ItemKind::Check { on: true }),
            line(rect(100.0, 240.0, 100.0, 20.0), "two"),
        ];
        let reason = reason_of(call(order(items, 0), vec![plain().await]).await);
        assert_eq!(reason, Reason::Unusable { item: 1 });
    }

    #[tokio::test]
    async fn without_an_item_it_is_the_document() {
        let document = open(&plain().await);
        let fonts = Fonts::load(None).unwrap();
        let meta = Meta {
            envelope_id: ID.into(),
            audit_hash: None,
            stamp: false,
        };
        let failure = find_unusable(&document, &[], &fonts, &meta);
        assert!(
            matches!(failure, Failure::Refused(Reason::Damaged)),
            "{failure:?}"
        );

        let off_the_page = [Drawn::Check {
            page: 1,
            area: area(rect(700.0, 200.0, 20.0, 20.0), false),
            on: true,
        }];
        let error = document.draw(&off_the_page, &fonts, &meta).err();
        assert_eq!(error, Some(PdfError::UnusableValue));
        let failure = find_unusable(&document, &off_the_page, &fonts, &meta);
        assert!(
            matches!(failure, Failure::Refused(Reason::Unusable { item: 0 })),
            "{failure:?}"
        );
    }

    #[tokio::test]
    async fn signature_png_is_drawn() {
        let file = plain().await;
        let before = image(&file);
        let place = rect(100.0, 200.0, 80.0, 40.0);
        let signature = item(place, ItemKind::Signature);
        let frames = vec![file.clone(), half_black()];
        let after = image(&copy(vec![signature.clone()], frames).await);
        assert_eq!(is_same(&before, &after, place), (false, true));
        // The transparent half shows the page.
        assert_eq!(pixel(&after, 120, 220), pixel(&before, 120, 220));
        assert_eq!(pixel(&after, 160, 220), BLACK);

        // The initials are the first item, and their PNG comes last.
        let initials = item(rect(300.0, 300.0, 40.0, 20.0), ItemKind::Initials);
        let red = png(20, 10, |_, _| RED);
        let items = vec![initials.clone(), signature.clone()];
        let frames = vec![file.clone(), half_black(), red];
        let both = image(&copy(items, frames).await);
        assert_eq!(pixel(&both, 160, 220), BLACK);
        assert_eq!(pixel(&both, 320, 310), RED);

        // The first item that uses an image is named.
        let check = item(place, ItemKind::Check { on: true });
        let bad = b"not a PNG".to_vec();
        let items = vec![check, signature.clone(), signature.clone()];
        let frames = vec![file.clone(), bad.clone()];
        let reason = reason_of(call(order(items, 0), frames).await);
        assert_eq!(reason, Reason::Unusable { item: 1 });
        let items = vec![signature, initials.clone(), initials];
        let frames = vec![file, half_black(), bad];
        let reason = reason_of(call(order(items, 0), frames).await);
        assert_eq!(reason, Reason::Unusable { item: 1 });
    }

    #[tokio::test]
    async fn meta_id_is_written() {
        let copy = copy(Vec::new(), vec![plain().await]).await;
        // Metadata isn't compressed.
        assert!(has(&copy, ID));
    }

    // -------------------------------------------------------------- verify

    async fn holds(file: Vec<u8>, space: &Space) -> bool {
        let space = space.clone();
        let answer = call(Request::Verify { space }, vec![file]).await.unwrap();
        assert!(answer.bytes.is_empty());
        let Reply::Verified { same } = answer.reply else {
            panic!("the reply to another request");
        };
        same
    }

    #[tokio::test]
    async fn build_with_space() {
        let items = vec![line(rect(100.0, 200.0, 100.0, 20.0), "Ada")];
        let (copy, space) = copy_with(items, 256, vec![plain().await]).await;
        let space = space.unwrap();
        // Two digits for each byte, and the brackets.
        assert_eq!(space.contents.len(), 2 * 256 + 2);
        assert_eq!(open(&copy).find_space(), Ok(space.clone()));
        assert!(text(&copy).contains("Ada"));
        assert!(holds(copy.clone(), &space).await);

        let mut changed = copy;
        let mut range = space.byte_range.clone();
        let digit = range.rfind(|at| changed[*at].is_ascii_digit()).unwrap();
        changed[digit] = if changed[digit] == b'9' { b'8' } else { b'9' };
        assert!(!holds(changed, &space).await);
        assert!(!holds(b"not a PDF".to_vec(), &space).await);
    }

    #[tokio::test]
    async fn a_copy_that_fails_its_check_is_no_answer() {
        let (copy, space) = copy_with(Vec::new(), 256, vec![plain().await]).await;
        let space = space.unwrap();
        let (reply, frames) = checked(copy.clone(), space.clone()).unwrap();
        let Reply::Built { space: Some(found) } = reply else {
            panic!("another reply");
        };
        assert_eq!(found, space);
        assert!(frames == [copy.clone()], "another copy");

        let mut changed = copy;
        let mut range = space.byte_range.clone();
        let digit = range.rfind(|at| changed[*at].is_ascii_digit()).unwrap();
        changed[digit] = if changed[digit] == b'9' { b'8' } else { b'9' };
        let failure = checked(changed, space).unwrap_err();
        assert!(matches!(failure, Failure::Exit(EXIT_CHECK)), "{failure:?}");
    }
}
