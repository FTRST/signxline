use std::fmt;

use hayro_font::UNITS_PER_EM;
use hayro_interpret::hayro_cmap::{BfString, WritingMode};
use hayro_interpret::kurbo::{self, Affine, BezPath, Shape, Vec2};
use hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, RenderContent, SoftMask, TransformExt, font,
    interpret_page,
};
use hayro_syntax::Pdf;

use crate::ascent::{DrawnWith, FontIndex};
use crate::draws::{Draws, MAX_FORMS};
use crate::{PdfError, Point, Rect};

/// Stands for a glyph that has no known text or no usable position.
pub(crate) const UNMAPPED: char = char::REPLACEMENT_CHARACTER;

/// The text of a page, in the order it is drawn. Annotations and form-field
/// values aren't part of it, hidden text is.
#[derive(Clone, PartialEq)]
pub struct PageText {
    /// Starts at 1.
    pub page: u32,
    pub glyphs: Vec<Glyph>,
}

/// A glyph, which can stand for several characters.
#[derive(Clone, PartialEq)]
pub struct Glyph {
    /// U+FFFD when the document doesn't say what the glyph means. Also U+FFFD,
    /// with all of `bounds` zero, when its position isn't finite.
    pub text: String,
    /// From the glyph's origin to its advance, and over the height of its ink,
    /// always including the baseline. A Type 3 glyph has no height.
    pub bounds: Rect,
}

/// Shows how many glyphs there are, so that a document can't end up in a log.
impl fmt::Debug for PageText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageText")
            .field("page", &self.page)
            .field("glyphs", &self.glyphs.len())
            .finish()
    }
}

/// Leaves out the text.
impl fmt::Debug for Glyph {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Glyph")
            .field("bounds", &self.bounds)
            .finish_non_exhaustive()
    }
}

impl From<RawGlyph> for Glyph {
    fn from(glyph: RawGlyph) -> Self {
        Glyph {
            text: glyph.text,
            bounds: glyph.bounds,
        }
    }
}

/// A glyph as the rest of the crate uses it.
pub(crate) struct RawGlyph {
    pub(crate) text: String,
    pub(crate) bounds: Rect,
    /// Like `bounds`, but up to the font's ascent instead of the top of the
    /// ink. Equal to `bounds` when the ascent isn't known.
    pub(crate) anchor_bounds: Rect,
    /// The origin in the displayed page. `None` if it has no usable position.
    pub(crate) origin: Option<Point>,
    pub(crate) pen: Pen,
}

/// Where the text goes on after a glyph, in the displayed page. The numbers may
/// not be finite.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pen {
    /// The end of the glyph's advance.
    pub(crate) end: Point,
    /// The x and y of the writing direction, with a length of 1.
    pub(crate) direction: (f64, f64),
    /// The length of 1000 glyph units, upwards.
    pub(crate) em: f64,
}

impl Pen {
    fn new(transform: Affine, advance: f64, stretch: f64, mode: WritingMode) -> Pen {
        let [a, b, c, d, _, _] = transform.as_coeffs();
        let (right, up) = (Vec2::new(a, b), Vec2::new(c, d));
        let em = f64::from(UNITS_PER_EM);
        let (end, direction) = match mode {
            // hayro gives horizontal advances only, so each one is taken as 1 em.
            WritingMode::Vertical => ((0.0, -em), -up),
            WritingMode::Horizontal => {
                // A stretch of 0 comes from an advance of 0. The transform has
                // no right then, so it is taken from up.
                let end = if stretch == 0.0 {
                    0.0
                } else {
                    advance / stretch
                };
                let has_right = right != Vec2::ZERO;
                let direction = if has_right { right } else { Vec2::new(-d, c) };
                ((end, 0.0), direction)
            }
        };
        let end = transform * kurbo::Point::from(end);
        let direction = direction.normalize();
        Pen {
            end: Point { x: end.x, y: end.y },
            direction: (direction.x, direction.y),
            em: up.hypot() * em,
        }
    }
}

/// What may be extracted from one document.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) glyphs: usize,
    /// The text of all glyphs in UTF-8.
    pub(crate) text_bytes: usize,
    /// The forms that are drawn, see `Draws::of_text`.
    pub(crate) forms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            glyphs: 2_000_000,
            text_bytes: 16 * 1024 * 1024,
            forms: MAX_FORMS,
        }
    }
}

/// How pages are interpreted. The ascents are looked up with the same fonts.
pub(crate) fn settings() -> InterpreterSettings {
    InterpreterSettings {
        render_content: RenderContent::PAGE,
        ..Default::default()
    }
}

/// Returns the glyphs of each page, or `TooComplex` when the document has more
/// than the limits allow, or draws too many forms. The result is never cut short. The ascents aren't
/// looked up.
pub(crate) fn extract(pdf: &Pdf, limits: Limits) -> Result<Vec<Vec<RawGlyph>>, PdfError> {
    extract_with(pdf, limits, None)
}

/// Like [`extract`], and looks up the ascents in the fonts of the document.
pub(crate) fn extract_with(
    pdf: &Pdf,
    limits: Limits,
    fonts: Option<FontIndex<'_>>,
) -> Result<Vec<Vec<RawGlyph>>, PdfError> {
    let cache = InterpreterCache::new();
    let settings = settings();
    let mut collector = Collector {
        glyphs: Vec::new(),
        fonts,
        last_fill: None,
        left: limits,
        limit_reached: false,
        draws: Draws::of_text(limits.forms),
    };
    let mut pages = Vec::new();
    for page in pdf.pages().iter() {
        let (width, height) = page.render_dimensions();
        let mut context = Context::new(
            page.initial_transform(true).to_kurbo(),
            kurbo::Rect::new(0.0, 0.0, width.into(), height.into()),
            &cache,
            page.xref(),
            settings.clone(),
        );
        collector.last_fill = None;
        collector.draws.add_text_of(page);
        interpret_page(page, &mut context, &mut collector);
        if collector.limit_reached {
            return Err(PdfError::TooComplex);
        }
        pages.push(std::mem::take(&mut collector.glyphs));
    }
    Ok(pages)
}

/// The character code and the bits of the transform of a drawn glyph.
type Placement = (u32, [u64; 6]);

fn placements(run: &font::GlyphRun<'_, '_>, transform: Affine) -> impl Iterator<Item = Placement> {
    run.glyphs().iter().map(move |glyph| {
        let coefficients = (transform * glyph.transform()).as_coeffs();
        (glyph.char_code(), coefficients.map(f64::to_bits))
    })
}

/// Records the glyphs of a page and ignores everything else that is drawn.
struct Collector<'f> {
    glyphs: Vec<RawGlyph>,
    /// `None` if the ascents aren't needed.
    fonts: Option<FontIndex<'f>>,
    /// The run drawn last on this page, if it was filled.
    last_fill: Option<Vec<Placement>>,
    /// What is left of the document's limits.
    left: Limits,
    limit_reached: bool,
    draws: Draws,
}

impl Collector<'_> {
    /// Returns `None` when the glyph exceeds a limit.
    fn record(
        &mut self,
        glyph: &font::Glyph<'_>,
        transform: Affine,
        mode: WritingMode,
    ) -> Option<()> {
        let text = match glyph.as_unicode() {
            Some(BfString::Char(character)) => character.into(),
            Some(BfString::String(text)) => text,
            None => String::from(UNMAPPED),
        };
        self.left = Limits {
            glyphs: self.left.glyphs.checked_sub(1)?,
            text_bytes: self.left.text_bytes.checked_sub(text.len())?,
            ..self.left
        };
        let glyph_box = glyph_box(glyph);
        let raw = match displayed(glyph_box, transform) {
            Some(bounds) => {
                let origin = transform * kurbo::Point::ORIGIN;
                let DrawnWith { ascent, stretch } = self.font_of(glyph);
                let anchor_box = ascent.map(|ascent| kurbo::Rect {
                    y1: ascent * f64::from(UNITS_PER_EM),
                    ..glyph_box
                });
                let anchor_bounds = anchor_box.and_then(|anchor| displayed(anchor, transform));
                RawGlyph {
                    text,
                    bounds,
                    anchor_bounds: anchor_bounds.unwrap_or(bounds),
                    origin: Some(Point {
                        x: origin.x,
                        y: origin.y,
                    }),
                    pen: Pen::new(transform, glyph_box.x1, stretch, mode),
                }
            }
            // It can't be placed on the page, so it must not match an anchor.
            // It stays in the list to keep the text around it apart.
            None => {
                let empty = Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 0.0,
                    height: 0.0,
                };
                RawGlyph {
                    text: String::from(UNMAPPED),
                    bounds: empty,
                    anchor_bounds: empty,
                    origin: None,
                    pen: Pen {
                        end: Point { x: 0.0, y: 0.0 },
                        direction: (0.0, 0.0),
                        em: 0.0,
                    },
                }
            }
        };
        self.glyphs.push(raw);
        Some(())
    }

    fn font_of(&mut self, glyph: &font::Glyph<'_>) -> DrawnWith {
        match (&mut self.fonts, glyph) {
            (Some(fonts), font::Glyph::Outline(glyph)) => fonts.font_of(glyph),
            _ => DrawnWith::UNKNOWN,
        }
    }
}

/// The box of a glyph in glyph units, with y pointing up. `x1` is the advance.
fn glyph_box(glyph: &font::Glyph<'_>) -> kurbo::Rect {
    let (advance, ink) = match glyph {
        font::Glyph::Outline(glyph) => (glyph.advance_width(), glyph.outline().bounding_box()),
        font::Glyph::Type3(glyph) => (glyph.advance_width(), kurbo::Rect::ZERO),
    };
    // Without a width, hayro doesn't advance either.
    let advance = f64::from(advance.unwrap_or(0.0));
    kurbo::Rect::new(0.0, ink.y0.min(0.0), advance, ink.y1.max(0.0))
}

/// The box around a glyph's box in the displayed page, or `None` if it isn't
/// finite.
fn displayed(glyph_box: kurbo::Rect, transform: Affine) -> Option<Rect> {
    if !transform.is_finite() {
        return None;
    }
    let displayed = transform.transform_rect_bbox(glyph_box);
    let rect = Rect {
        x: displayed.x0,
        y: displayed.y0,
        width: displayed.width(),
        height: displayed.height(),
    };
    [rect.x, rect.y, rect.width, rect.height]
        .iter()
        .all(|value| value.is_finite())
        .then_some(rect)
}

impl<'a> Device<'a> for Collector<'_> {
    fn draw_glyph_run(
        &mut self,
        run: &font::GlyphRun<'_, 'a>,
        props: DrawProps<'a>,
        mode: &DrawMode,
    ) {
        if self.limit_reached {
            return;
        }
        // hayro draws fill-and-stroke text as a filled and then a stroked run.
        let last_fill = self.last_fill.take();
        if matches!(mode, DrawMode::Stroke(_))
            && last_fill.is_some_and(|fill| placements(run, props.transform).eq(fill))
        {
            return;
        }
        if matches!(mode, DrawMode::Fill(_)) {
            self.last_fill = Some(placements(run, props.transform).collect());
        }
        let writing_mode = run.writing_mode();
        for glyph in run.glyphs() {
            let transform = props.transform * glyph.transform();
            if self.record(glyph, transform, writing_mode).is_none() {
                self.limit_reached = true;
                return;
            }
        }
    }

    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {
        self.draws.start();
    }
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode) {}
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

#[cfg(test)]
mod tests {
    use lopdf::dictionary;

    use super::*;
    use crate::common;

    fn page(content: &str) -> common::Page {
        common::Page {
            content: content.into(),
            ..Default::default()
        }
    }

    fn open(doc: lopdf::Document) -> Pdf {
        Pdf::new(common::save_classic(doc)).expect("the file must open")
    }

    /// The number of glyphs on each page.
    fn count(pdf: &Pdf, limits: Limits) -> Result<Vec<usize>, PdfError> {
        extract(pdf, limits).map(|pages| pages.iter().map(Vec::len).collect())
    }

    #[test]
    fn offset_page_origins_in_all_rotations() {
        let table = [
            (0, 100.0, 152.0),
            (90, 640.0, 100.0),
            (180, 512.0, 640.0),
            (270, 152.0, 512.0),
        ];
        for (rotate, x, y) in table {
            let page = common::Page {
                media_box: [0.0, 0.0, 700.0, 900.0],
                crop_box: Some([50.0, 60.0, 662.0, 852.0]),
                rotate: Some(rotate),
                ..page("BT /F1 12 Tf 150 700 Td (/sn1/) Tj ET")
            };
            let pdf = open(common::document(&[page]));
            let pages = extract(&pdf, Limits::default()).expect("the text");
            let origin = pages[0][0].origin.expect("an origin");
            assert!(
                (origin.x - x).abs() < 0.01 && (origin.y - y).abs() < 0.01,
                "{origin:?} at {rotate} degrees"
            );
        }
    }

    #[track_caller]
    fn assert_pen(pen: Pen, end: (f64, f64), direction: (f64, f64)) {
        let pairs = [
            (pen.end.x, end.0),
            (pen.end.y, end.1),
            (pen.direction.0, direction.0),
            (pen.direction.1, direction.1),
            (pen.em, 12.0),
        ];
        assert!(
            pairs.iter().all(|(a, b)| (a - b).abs() < 1e-6),
            "{pen:?} is not {end:?}, {direction:?}"
        );
    }

    #[test]
    fn pen_follows_the_transform() {
        use WritingMode::{Horizontal, Vertical};
        // 12 points, with the origin at (100, 92).
        let upright = |stretch| Affine::new([0.012 * stretch, 0.0, 0.0, -0.012, 100.0, 92.0]);
        let right = (1.0, 0.0);
        let pen = Pen::new(upright(1.0), 500.0, 1.0, Horizontal);
        assert_pen(pen, (106.0, 92.0), right);
        // The advance isn't stretched.
        let pen = Pen::new(upright(2.0), 500.0, 2.0, Horizontal);
        assert_pen(pen, (106.0, 92.0), right);
        // Without an advance there is still a direction.
        let pen = Pen::new(upright(1.0), 0.0, 1.0, Horizontal);
        assert_pen(pen, (100.0, 92.0), right);
        let pen = Pen::new(upright(0.0), 0.0, 0.0, Horizontal);
        assert_pen(pen, (100.0, 92.0), right);

        let pen = Pen::new(upright(1.0), 0.0, 1.0, Vertical);
        assert_pen(pen, (100.0, 104.0), (0.0, 1.0));

        // Text that runs down the displayed page.
        let turned = Affine::new([0.0, 0.012, 0.012, 0.0, 100.0, 92.0]);
        let pen = Pen::new(turned, 500.0, 1.0, Horizontal);
        assert_pen(pen, (100.0, 98.0), (0.0, 1.0));
    }

    #[test]
    fn glyph_limit_is_an_error() {
        let limits = |glyphs| Limits {
            glyphs,
            ..Default::default()
        };
        let eleven = page("BT /F1 12 Tf 100 700 Td (abcdefghijk) Tj ET");
        let one_page = open(common::document(&[eleven]));
        assert_eq!(count(&one_page, limits(10)), Err(PdfError::TooComplex));
        assert_eq!(count(&one_page, limits(11)), Ok(vec![11]));

        // The limit is for the document, not for each page.
        let two_pages = open(common::document(&[
            page("BT /F1 12 Tf 100 700 Td (abcdef) Tj ET"),
            page("BT /F1 12 Tf 100 700 Td (ghijk) Tj ET"),
        ]));
        assert_eq!(count(&two_pages, limits(10)), Err(PdfError::TooComplex));
        assert_eq!(count(&two_pages, limits(11)), Ok(vec![6, 5]));
    }

    /// The form has no resources, so it finds itself in those of the page.
    #[test]
    fn a_form_that_draws_itself_ends() {
        let mut doc = common::document(&[page("/Own Do")]);
        let form = dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => vec![lopdf::Object::from(0), 0.into(), 9.into(), 9.into()],
        };
        let form = doc.add_object(lopdf::Stream::new(form, b"/Own Do /Own Do".to_vec()));
        common::add_resource(&mut doc, 1, "XObject", "Own", form);
        let pdf = open(doc);
        let limits = Limits {
            forms: 0,
            ..Default::default()
        };
        let result = crate::document::guarded(|| count(&pdf, limits));
        assert_eq!(result, Err(PdfError::TooComplex));
    }

    #[test]
    fn text_size_limit_is_an_error() {
        let limits = |text_bytes| Limits {
            text_bytes,
            ..Default::default()
        };
        let content = "BT /F2 12 Tf 100 700 Td (AAAAAAAAAAA) Tj ET";
        let mut doc = common::document(&[page(content)]);
        let mut font = common::helvetica();
        font.set(
            "ToUnicode",
            common::add_to_unicode(&mut doc, "41", &"x".repeat(100)),
        );
        common::add_resource(&mut doc, 1, "Font", "F2", font);
        let pdf = open(doc);
        assert_eq!(count(&pdf, limits(1000)), Err(PdfError::TooComplex));
        assert_eq!(count(&pdf, limits(1100)), Ok(vec![11]));
    }
}
