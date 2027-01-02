//! Limits how much a page draws. Content can draw other content many times, and that
//! can do the same: with 40 forms that each draw the next one twice, a file of a few
//! kilobytes draws the last one 2^40 times. hayro limits only how deep they nest, and
//! has no way to stop it (<https://github.com/LaurenzV/hayro/issues/1865>).

use std::collections::HashSet;
use std::panic::resume_unwind;

use hayro_interpret::kurbo::{Affine, BezPath, Rect};
use hayro_interpret::pattern::{Pattern, TilingPattern};
use hayro_interpret::{
    BlendMode, CacheKey, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, Paint, SoftMask, TransformExt, font, interpret_page,
};
use hayro_syntax::page::Page;

use crate::PdfError;

/// What it costs to start with a form, a glyph with content of its own, a mask or a tile
/// of a pattern. An image or an ordinary glyph costs 1, and a path a little more if it is long.
const START: u64 = 40;
/// How many forms rendering a page, and reading the text of a document, may draw. A build
/// for fuzzing is so much slower that it would take this many for a hang.
pub(crate) const MAX_FORMS: u64 = if cfg!(fuzzing) { 5000 } else { 250_000 };
/// What rendering a page may cost: `MAX_FORMS`, or 10 million paths.
const MAX_PAGE: u64 = MAX_FORMS * START;
/// How many forms and clips each page adds to what the text of a document may take.
const PER_PAGE: u64 = 2000;
/// How deep glyphs of Type 3 fonts may be drawn inside each other. hayro limits how deep
/// forms nest, but not glyphs: a glyph that shows itself is drawn until the stack runs
/// out, and costs too little each time for the count to end it first.
const MAX_DEPTH: u32 = 16;
/// The content of a page adds one more for this many bytes. hayro doesn't tell a clip from
/// a form, and a spreadsheet clips every cell. Each of those takes more bytes than this.
const BYTES_PER_CLIP: u64 = 8;

/// What may still be drawn. At the end, `spend` unwinds to `document::guarded`, which
/// makes it `TooComplex`: a device can't end the drawing in another way.
pub(crate) struct Draws {
    left: u64,
}

impl Draws {
    pub(crate) fn of_page() -> Self {
        Self { left: MAX_PAGE }
    }

    /// For the text of a whole document: `forms`, and some more for each page.
    pub(crate) fn of_text(forms: u64) -> Self {
        Self {
            left: forms.saturating_mul(START),
        }
    }

    /// Adds what the text of this page may take. Only when it is its turn: hayro repairs
    /// the list of objects of a damaged file while it reads, so to read the content of a
    /// later page first can change what an earlier one shows.
    pub(crate) fn add_text_of(&mut self, page: &Page<'_>) {
        let content = page.page_stream().map_or(0, |content| content.len() as u64);
        let clips = PER_PAGE + content / BYTES_PER_CLIP;
        self.left = self.left.saturating_add(clips * START);
    }

    /// Counts a clip. hayro makes one for each form that it draws, and tells a device
    /// nothing else about it.
    pub(crate) fn start(&mut self) {
        self.spend(START);
    }

    fn spend(&mut self, cost: u64) {
        match self.left.checked_sub(cost) {
            Some(left) => self.left = left,
            // Doesn't run the panic hook: nothing went wrong.
            None => resume_unwind(Box::new(PdfError::TooComplex)),
        }
    }
}

/// Counts what rendering a page draws, before it is done. It follows everything that the
/// renderer does. What is outside the image counts too. `page` can't be the one that is
/// rendered, see `Document::read`.
pub(crate) fn check_page<'a>(page: &'a Page<'a>, settings: &InterpreterSettings) {
    check_page_with(page, settings, Draws::of_page());
}

/// Returns what is left.
fn check_page_with<'a>(page: &'a Page<'a>, settings: &InterpreterSettings, draws: Draws) -> u64 {
    let cache = InterpreterCache::new();
    let (width, height) = page.render_dimensions();
    let mut context = Context::new(
        page.initial_transform(true).to_kurbo(),
        Rect::new(0.0, 0.0, width.into(), height.into()),
        &cache,
        page.xref(),
        settings.clone(),
    );
    let mut counter = Counter {
        draws,
        depth: 0,
        masks: HashSet::new(),
        in_tile: false,
        can_have_patterns: page.resources().patterns.keys().next().is_some(),
    };
    interpret_page(page, &mut context, &mut counter);
    counter.draws.left
}

struct Counter {
    draws: Draws,
    /// How many glyphs are being drawn inside each other.
    depth: u32,
    /// The masks that the image has already. A tile has its own.
    masks: HashSet<u128>,
    in_tile: bool,
    /// Whether an image can be painted with a pattern. To see its paint takes decoding
    /// it, which would double the work for a scanned page.
    can_have_patterns: bool,
}

impl Counter {
    /// Draws the content of a glyph. Deeper than `MAX_DEPTH` is `TooComplex`.
    fn inside(&mut self, draw: impl FnOnce(&mut Self)) {
        if self.depth == MAX_DEPTH {
            resume_unwind(Box::new(PdfError::TooComplex));
        }
        self.depth += 1;
        draw(self);
        self.depth -= 1;
    }

    /// Counts what is drawn into an image of its own, `times` times. A mask and a tile begin
    /// with a clip, which costs `START`.
    fn draw_apart(&mut self, times: u64, draw: impl FnOnce(&mut Self)) {
        let before = self.draws.left;
        self.draws.spend(1);
        let masks = std::mem::take(&mut self.masks);
        draw(self);
        self.masks = masks;
        let once = before - self.draws.left;
        self.draws.spend(once.saturating_mul(times - 1));
    }

    fn mask(&mut self, mask: Option<&SoftMask<'_>>) {
        if let Some(mask) = mask
            && self.masks.insert(mask.cache_key())
        {
            self.draw_apart(1, |own| mask.interpret(own));
        }
    }

    fn paint(&mut self, paint: &Paint<'_>, is_stroke: bool) {
        if let Paint::Pattern(pattern) = paint
            && let Pattern::Tiling(tile) = &**pattern
        {
            let copies = copies(tile, self.in_tile);
            let in_tile = std::mem::replace(&mut self.in_tile, true);
            self.draw_apart(copies, |own| {
                tile.interpret(own, Affine::IDENTITY, is_stroke);
            });
            self.in_tile = in_tile;
        }
    }

    fn paint_for(&mut self, paint: &Paint<'_>, mode: &DrawMode) {
        match mode {
            DrawMode::Fill(_) => self.paint(paint, false),
            DrawMode::Stroke(_) => self.paint(paint, true),
            DrawMode::FillAndStroke(..) => {
                self.paint(paint, false);
                self.paint(paint, true);
            }
            DrawMode::Invisible => {}
        }
    }
}

/// How often the content of a pattern is drawn for one use. The renderer draws one step of
/// it and repeats that, but a tile can reach over several steps. Something smaller than a
/// step can touch one tile more in each direction. That is left out on the page itself, where
/// it is at most four times as much, but in tiles inside tiles it multiplies.
fn copies(tile: &TilingPattern<'_>, in_tile: bool) -> u64 {
    let along = |length: f64, step: f32| {
        // Converting an `f64` to an integer saturates.
        ((length / f64::from(step.abs())).ceil() as u64)
            .max(1)
            .saturating_add(in_tile.into())
    };
    let across = along(tile.bbox.width().abs(), tile.x_step);
    across.saturating_mul(along(tile.bbox.height().abs(), tile.y_step))
}

impl<'a> Device<'a> for Counter {
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, mode: &DrawMode) {
        self.draws.spend(1 + path.elements().len() as u64 / 16);
        self.mask(props.soft_mask.as_ref());
        self.paint_for(&props.paint, mode);
    }

    fn push_clip_path(&mut self, clip: &ClipPath) {
        self.draws.start();
        self.draws.spend(clip.path.elements().len() as u64 / 16);
        self.can_have_patterns = true;
    }

    fn push_transparency_group(&mut self, _: f32, mask: Option<SoftMask<'a>>, _: BlendMode) {
        self.draws.spend(1);
        self.mask(mask.as_ref());
    }

    fn draw_glyph_run(
        &mut self,
        run: &font::GlyphRun<'_, 'a>,
        props: DrawProps<'a>,
        mode: &DrawMode,
    ) {
        self.draws.spend(run.glyphs().len() as u64);
        if matches!(mode, DrawMode::Invisible) {
            return;
        }
        self.mask(props.soft_mask.as_ref());
        let mut has_outlines = false;
        for glyph in run.glyphs() {
            match &**glyph {
                font::Glyph::Outline(_) => has_outlines = true,
                // It is drawn right here, with the paint of the text.
                font::Glyph::Type3(inner) => {
                    self.draws.start();
                    self.inside(|own| {
                        inner.interpret(own, props.transform, glyph.transform(), &props.paint);
                    });
                }
            }
        }
        if has_outlines {
            self.paint_for(&props.paint, mode);
        }
    }

    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        self.draws.spend(1);
        self.mask(props.soft_mask.as_ref());
        if let Image::Stencil(stencil) = image
            && self.can_have_patterns
        {
            stencil.with_stencil(|_, paint| self.paint(paint, false), Some((1, 1)));
        }
    }

    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

#[cfg(test)]
mod tests {
    use hayro_syntax::Pdf;
    use lopdf::{Dictionary, Document, Object, Stream, dictionary};

    use super::*;
    use crate::common;
    use crate::document::guarded;

    fn one_page(content: &str) -> Document {
        common::document(&[common::Page {
            content: content.into(),
            ..Default::default()
        }])
    }

    /// Enough for these tests. A build without optimization takes long for `MAX_PAGE`.
    const LIMIT: u64 = 20_000 * START;

    /// What it costs to render the first page.
    fn cost(doc: Document) -> Result<u64, PdfError> {
        let pdf = Pdf::new(common::save_classic(doc)).expect("the file must open");
        guarded(|| {
            let settings = InterpreterSettings::default();
            let left = check_page_with(&pdf.pages()[0], &settings, Draws { left: LIMIT });
            Ok(LIMIT - left)
        })
    }

    /// A page with a chain of `levels`, each of which draws the next one twice. The
    /// last one draws a path.
    fn chain(way: &str, levels: usize) -> Document {
        let twice = match way {
            "form" => "/N Do /N Do",
            "pattern" => "/Pattern cs /N scn 0 0 9 9 re f 20 20 9 9 re f",
            "stencil" => {
                "/Pattern cs /N scn \
                 BI /W 1 /H 1 /IM true /BPC 1 ID \0 EI BI /W 1 /H 1 /IM true /BPC 1 ID \0 EI"
            }
            "mask" => "q /N gs 0 0 9 9 re f Q q 2 0 0 2 0 0 cm /N gs 0 0 9 9 re f Q",
            "glyph" => "BT /N 9 Tf (aa) Tj ET",
            _ => unreachable!("{way}"),
        };
        let mut doc = one_page(twice);
        let mut next: Option<Object> = None;
        let kind = match way {
            "form" => "XObject",
            "pattern" | "stencil" => "Pattern",
            "mask" => "ExtGState",
            _ => "Font",
        };
        for _ in 0..levels {
            let content = if next.is_some() {
                twice
            } else {
                "0 0 1 1 re f"
            };
            let mut resources = Dictionary::new();
            if let Some(next) = next.take() {
                resources.set(kind, dictionary! { "N" => next });
            }
            let sides = |to: i64| vec![Object::from(0), 0.into(), to.into(), to.into()];
            let mut dict = dictionary! { "Resources" => resources, "BBox" => sides(600) };
            next = Some(match way {
                "pattern" | "stencil" => {
                    dict.extend(&dictionary! {
                        "PatternType" => 1, "PaintType" => 1, "TilingType" => 1,
                        "XStep" => 600, "YStep" => 600,
                    });
                    doc.add_object(Stream::new(dict, content.into())).into()
                }
                "glyph" => {
                    let resources = dict.get(b"Resources").expect("them").clone();
                    let content = format!("500 0 d0 {content}");
                    let glyph = doc.add_object(Stream::new(Dictionary::new(), content.into()));
                    let mut font = common::type3_font(&mut doc);
                    font.set("CharProcs", dictionary! { "a" => glyph });
                    font.set("Resources", resources);
                    doc.add_object(font).into()
                }
                _ => {
                    dict.extend(&dictionary! {
                        "Type" => "XObject", "Subtype" => "Form",
                        "Group" => dictionary! { "S" => "Transparency", "CS" => "DeviceGray" },
                    });
                    let form = doc.add_object(Stream::new(dict, content.into()));
                    if way == "mask" {
                        let mask = dictionary! { "S" => "Alpha", "G" => form };
                        doc.add_object(dictionary! { "SMask" => mask }).into()
                    } else {
                        form.into()
                    }
                }
            });
        }
        common::add_resource(&mut doc, 1, kind, "N", next.expect("a level"));
        doc
    }

    #[test]
    fn each_level_at_least_doubles_the_cost() {
        for way in ["form", "pattern", "stencil", "mask", "glyph"] {
            let costs: Vec<u64> = (1..=4)
                .map(|levels| cost(chain(way, levels)).expect("a cost"))
                .collect();
            for (at, cost) in costs.iter().enumerate() {
                let drawn = 2 << at;
                assert!(*cost >= drawn * START, "{way}: {costs:?}");
            }
            assert_eq!(cost(chain(way, 40)), Err(PdfError::TooComplex), "{way}");
        }
    }

    #[test]
    fn a_page_is_checked_before_it_is_rendered() {
        // Patterns reach the limit soonest.
        let file = common::save_classic(chain("pattern", 40));
        let doc = crate::Document::open(file).expect("the file must open");
        let image = doc.render(1, crate::RenderSize::Width(10));
        assert_eq!(image, Err(PdfError::TooComplex));
    }

    /// Clips count as forms do, so a page can have as many as it has room for.
    #[test]
    fn a_spreadsheet_with_a_clip_for_every_cell_has_text() {
        let cell = "q 0 0 9 9 re W n BT /F1 9 Tf (1) Tj ET Q ";
        let cells = PER_PAGE as usize + 500;
        let read = |doc: Document, forms| {
            let pdf = Pdf::new(common::save_classic(doc)).expect("the file must open");
            let limits = crate::text::Limits {
                forms,
                ..Default::default()
            };
            guarded(|| crate::text::extract(&pdf, limits)).map(|pages| pages[0].len())
        };
        assert_eq!(read(one_page(&cell.repeat(cells)), 0), Ok(cells));
        assert_eq!(read(chain("form", 40), 0), Err(PdfError::TooComplex));
    }

    #[test]
    fn long_text_and_long_paths_cost_more() {
        let text = |letters: usize| {
            let letters = "a".repeat(letters);
            cost(one_page(&format!("BT /F1 9 Tf ({letters}) Tj ET"))).expect("a cost")
        };
        assert_eq!(text(500), text(1) + 499);
        let path = |lines: usize| {
            let lines = "9 9 l ".repeat(lines);
            cost(one_page(&format!("0 0 m {lines} S"))).expect("a cost")
        };
        assert!(path(1600) >= path(1) + 99);
    }

    /// A map can have very many hatched areas.
    #[test]
    fn a_hatched_area_costs_one_tile() {
        let areas = |areas: usize| {
            let mut doc = chain("pattern", 1);
            let content = "/Pattern cs /N scn ".to_string() + &"0 0 9 9 re f ".repeat(areas);
            let id = common::page_mut(&mut doc, 1).get(b"Contents");
            let id = id.and_then(Object::as_reference).expect("the content");
            doc.set_object(id, Stream::new(Dictionary::new(), content.into()));
            cost(doc).expect("a cost")
        };
        // The area, the image of the tile, its clip and the path in it.
        assert_eq!(areas(11) - areas(1), 10 * (1 + 1 + START + 1));
    }

    /// The renderer keeps a mask, so using it again costs nothing more.
    #[test]
    fn a_mask_counts_once() {
        let of = |times: usize| {
            let mut doc = chain("mask", 1);
            let content = "/N gs ".to_string() + &"0 0 9 9 re f ".repeat(times);
            let page = common::page_mut(&mut doc, 1);
            let content_id = page.get(b"Contents").and_then(Object::as_reference);
            let content = Stream::new(Dictionary::new(), content.into());
            doc.set_object(content_id.expect("the content"), content);
            cost(doc).expect("a cost")
        };
        assert_eq!(of(11), of(1) + 10);
    }

    /// A glyph that shows itself is drawn again and again, and each time adds little to
    /// the cost: it must end on how deep it goes, before the stack runs out. hayro itself
    /// stops a tile that paints with itself.
    #[test]
    fn content_that_draws_itself_is_too_complex() {
        let glyph = {
            let mut doc = one_page("BT /T3 9 Tf (a) Tj ET");
            let mut font = common::type3_font(&mut doc);
            // The glyph takes the resources of the page, which have the font.
            font.remove(b"Resources");
            let content = Stream::new(
                Dictionary::new(),
                b"500 0 d0 BT /T3 9 Tf (a) Tj ET".to_vec(),
            );
            let glyph = doc.add_object(content);
            font.set("CharProcs", dictionary! { "a" => glyph });
            let font = doc.add_object(font);
            common::add_resource(&mut doc, 1, "Font", "T3", font);
            doc
        };
        let tile = {
            let mut doc = one_page("/Pattern cs /N scn 0 0 9 9 re f");
            let dict = dictionary! {
                "PatternType" => 1, "PaintType" => 1, "TilingType" => 1,
                "BBox" => vec![Object::from(0), 0.into(), 600.into(), 600.into()],
                "XStep" => 600, "YStep" => 600,
            };
            let id = doc.new_object_id();
            let mut dict = dict;
            dict.set(
                "Resources",
                dictionary! { "Pattern" => dictionary! { "N" => id } },
            );
            let content = b"/Pattern cs /N scn 0 0 9 9 re f".to_vec();
            doc.objects
                .insert(id, Object::Stream(Stream::new(dict, content)));
            common::add_resource(&mut doc, 1, "Pattern", "N", id);
            doc
        };
        let left = |doc: Document| {
            let pdf = Pdf::new(common::save_classic(doc)).expect("the file must open");
            let settings = InterpreterSettings::default();
            // The whole limit of a page: the depth must end it, not the cost.
            guarded(|| {
                let draws = Draws::of_page();
                Ok(check_page_with(&pdf.pages()[0], &settings, draws))
            })
        };
        assert_eq!(left(glyph), Err(PdfError::TooComplex));
        let tile = left(tile).expect("a cost");
        assert!(MAX_PAGE - tile < 10 * START, "{}", MAX_PAGE - tile);
    }

    /// Glyphs inside glyphs are drawn up to `MAX_DEPTH`, and render on the small stack of
    /// a test.
    #[test]
    fn glyphs_nest_to_the_depth_limit() {
        let depth = usize::try_from(MAX_DEPTH).expect("small");
        let deep = |levels| {
            let pdf = Pdf::new(common::save_classic(chain("glyph", levels))).expect("a file");
            let settings = InterpreterSettings::default();
            // Without a limit on the cost, only the depth can end it.
            let draws = Draws { left: u64::MAX };
            guarded(|| Ok(check_page_with(&pdf.pages()[0], &settings, draws))).map(|_| ())
        };
        assert_eq!(deep(depth), Ok(()));
        assert_eq!(deep(depth + 1), Err(PdfError::TooComplex));
        let file = common::save_classic(chain("glyph", depth));
        let doc = crate::Document::open(file).expect("the file must open");
        let image = doc.render(1, crate::RenderSize::Width(10));
        assert!(image.is_ok(), "{image:?}");
    }

    /// Tiles that overlap are drawn again and again.
    #[test]
    fn a_small_step_counts_every_tile() {
        let of = |step: f32| {
            let mut doc = one_page("/Pattern cs /N scn 0 0 600 700 re f");
            let dict = dictionary! {
                "PatternType" => 1, "PaintType" => 1, "TilingType" => 1,
                "BBox" => vec![Object::from(0), 0.into(), 100.into(), 100.into()],
                "XStep" => step, "YStep" => step, "Resources" => Dictionary::new(),
            };
            let tile = doc.add_object(Stream::new(dict, b"0 0 9 9 re f".to_vec()));
            common::add_resource(&mut doc, 1, "Pattern", "N", tile);
            cost(doc)
        };
        assert!(of(100.0).expect("a cost") < 10 * START);
        assert!(of(10.0).expect("a cost") >= 100 * START);
        assert_eq!(of(0.01), Err(PdfError::TooComplex));
    }
}
