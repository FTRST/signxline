//! Finds the ascent of the font that drew a glyph, and how far the glyph was
//! stretched. hayro doesn't say which font that was, so each font of the
//! document is asked for its glyph.

use std::collections::{HashMap, HashSet};

use hayro_font::{Font, FontCache, FontGlyph, OutlineGlyph};
use hayro_syntax::Pdf;
use hayro_syntax::object::{Array, Dict, MaybeRef, Name, Object, Stream};
use hayro_syntax::page::Resources;

use crate::text;

/// How often a glyph is compared with a font's, for one document. It stops a
/// file with many fonts and glyphs from making the work quadratic.
const MAX_COMPARISONS: u32 = 2_000_000;

/// What is known about the font that drew a glyph.
#[derive(Clone, Copy)]
pub(crate) struct DrawnWith {
    /// In em. `None` if it isn't known for certain.
    pub(crate) ascent: Option<f64>,
    /// The factor by which hayro widened the glyph of a replacement font. It is
    /// part of the glyph's transform, but not of the distance to the next one.
    /// 1 if it isn't known.
    pub(crate) stretch: f64,
}

impl DrawnWith {
    pub(crate) const UNKNOWN: DrawnWith = DrawnWith {
        ascent: None,
        stretch: 1.0,
    };
}

/// The fonts of a document, loaded when the first glyph is looked up.
pub(crate) struct FontIndex<'a> {
    pdf: &'a Pdf,
    fonts: Option<Vec<IndexedFont<'a>>>,
    comparisons_left: u32,
    /// The results by glyph key, character code and the bits of the advance.
    known: HashMap<(u128, u32, Option<u32>), DrawnWith>,
}

impl<'a> FontIndex<'a> {
    pub(crate) fn new(pdf: &'a Pdf) -> Self {
        Self::with_limit(pdf, MAX_COMPARISONS)
    }

    fn with_limit(pdf: &'a Pdf, comparisons: u32) -> Self {
        FontIndex {
            pdf,
            fonts: None,
            comparisons_left: comparisons,
            known: HashMap::new(),
        }
    }

    /// Looks up the font of a drawn glyph. The result is `UNKNOWN` if the limit
    /// is used up and the same glyph wasn't looked up before.
    pub(crate) fn font_of(&mut self, drawn: &OutlineGlyph) -> DrawnWith {
        let key = drawn.identifier().cache_key();
        let advance = drawn.advance_width();
        let known_as = (key, drawn.char_code(), advance.map(f32::to_bits));
        if let Some(font) = self.known.get(&known_as) {
            return *font;
        }
        let font = self.find(key, drawn.char_code(), advance);
        let font = font.unwrap_or(DrawnWith::UNKNOWN);
        self.known.insert(known_as, font);
        font
    }

    /// Returns `None` when the limit is used up.
    fn find(&mut self, key: u128, code: u32, advance: Option<f32>) -> Option<DrawnWith> {
        let pdf = self.pdf;
        let fonts = self.fonts.get_or_insert_with(|| load_fonts(pdf));
        // Fonts that aren't embedded can share a replacement. Any of the
        // matching fonts may have drawn the glyph, so they must all agree.
        let mut ascent = Agreed::Nothing;
        let mut stretch = Agreed::Nothing;
        for font in fonts.iter().filter(|font| font.has_code(code)) {
            self.comparisons_left = self.comparisons_left.checked_sub(1)?;
            let Some(glyph) = font.glyph(code) else {
                continue;
            };
            if glyph.identifier().cache_key() != key {
                continue;
            }
            ascent.add(font.ascent);
            // The stretch follows from the advance, so a font with another
            // advance has no say in it.
            if glyph.advance_width() == advance {
                let factor = font.font.glyph_stretch(glyph.glyph_id(), code);
                stretch.add(factor.is_finite().then_some(factor));
            }
        }
        Some(DrawnWith {
            ascent: ascent.value(),
            stretch: stretch.value().unwrap_or(1.0),
        })
    }
}

/// A value that all matching fonts must have in common.
enum Agreed {
    Nothing,
    On(f64),
    Disagreed,
}

impl Agreed {
    fn add(&mut self, value: Option<f64>) {
        *self = match (&*self, value) {
            (Agreed::Nothing, Some(value)) => Agreed::On(value),
            (Agreed::On(other), Some(value)) if *other == value => Agreed::On(value),
            _ => Agreed::Disagreed,
        };
    }

    fn value(self) -> Option<f64> {
        match self {
            Agreed::On(value) => Some(value),
            Agreed::Nothing | Agreed::Disagreed => None,
        }
    }
}

struct IndexedFont<'a> {
    font: Font<'a>,
    /// A Type 0 font. The codes of all others are single bytes.
    composite: bool,
    /// In em. `None` if the font has no usable one.
    ascent: Option<f64>,
}

impl IndexedFont<'_> {
    /// hayro-font panics in debug builds, and cuts the code off in others, when
    /// a simple font is asked about a longer code.
    fn has_code(&self, code: u32) -> bool {
        self.composite || code <= u32::from(u8::MAX)
    }

    fn glyph(&self, code: u32) -> Option<OutlineGlyph> {
        match self.font.glyph(self.font.map_code(code), code) {
            FontGlyph::Outline(glyph) => Some(glyph),
            FontGlyph::Type3(_) => None,
        }
    }
}

/// Loads the numbered fonts, then the ones written inline in resources.
fn load_fonts(pdf: &Pdf) -> Vec<IndexedFont<'_>> {
    // The keys are only equal if the fonts are replaced in the same way as for
    // drawing.
    let settings = text::settings();
    let cache = FontCache::new();
    let mut seen = HashSet::new();
    let objects = pdf.objects().into_iter();
    objects
        .filter_map(Object::into_dict)
        .chain(inline_fonts(pdf))
        .filter_map(|dict| {
            let composite = is_composite(&dict)?;
            // The same bytes are the same font, for example one that is written
            // inline on every page.
            if !seen.insert(dict.data()) {
                return None;
            }
            let font = cache.font(&dict, &settings.font_resolver, &settings.cmap_resolver)?;
            Some(IndexedFont {
                font,
                composite,
                ascent: usable_ascent(&dict, composite),
            })
        })
        .collect()
}

/// `None` for a Type 3 font, whose glyphs have no identifier, and for a
/// dictionary that isn't a font. Like hayro, it looks at `/Subtype` only.
fn is_composite(dict: &Dict<'_>) -> Option<bool> {
    match dict.get::<Name<'_>>("Subtype")?.as_str() {
        "Type0" => Some(true),
        "Type1" | "MMType1" | "TrueType" | "OpenType" => Some(false),
        _ => None,
    }
}

/// The font dictionaries written inline in the resources of the pages and of
/// the form XObjects they use, in page order.
fn inline_fonts(pdf: &Pdf) -> Vec<Dict<'_>> {
    let mut fonts = Vec::new();
    // Forms can be shared, and can refer to each other in a circle.
    let mut seen_forms = HashSet::new();
    for page in pdf.pages().iter() {
        let mut pending = vec![page.resources().clone()];
        while let Some(resources) = pending.pop() {
            for (_, font) in resources.fonts.entries() {
                if let MaybeRef::NotRef(Object::Dict(font)) = font {
                    fonts.push(font);
                }
            }
            for (name, object) in resources.x_objects.entries() {
                // A stream is always a numbered object. Images are followed
                // too, but have no resources.
                if let MaybeRef::Ref(id) = object
                    && seen_forms.insert(id)
                    && let Some(form) = resources.x_objects.get::<Stream<'_>>(name)
                    && let Some(resources) = form.dict().get::<Dict<'_>>("Resources")
                {
                    pending.push(Resources::new(resources));
                }
            }
        }
    }
    fonts
}

/// The usable `/Ascent` of a font in em. A composite font has it in its
/// descendant font.
fn usable_ascent(font: &Dict<'_>, composite: bool) -> Option<f64> {
    let descriptor = if composite {
        let descendants = font.get::<Array<'_>>("DescendantFonts")?;
        let descendant = descendants.iter::<Dict<'_>>().next()?;
        descendant.get::<Dict<'_>>("FontDescriptor")?
    } else {
        font.get::<Dict<'_>>("FontDescriptor")?
    };
    let ascent = descriptor.get::<f64>("Ascent")?;
    (ascent > 0.0 && ascent <= 2000.0).then_some(ascent / 1000.0)
}

#[cfg(test)]
mod tests {
    use lopdf::{Dictionary, Object, ObjectId, dictionary};

    use super::*;
    use crate::common;
    use crate::text::{Limits, RawGlyph, extract_with};

    const ANCHOR: &str = "BT /F1 12 Tf 100 700 Td (/sn1/) Tj ET";
    /// A slash in `F1` and one in `F2`.
    const TWO_FONTS: &str = "BT /F1 12 Tf 100 700 Td (/) Tj /F2 12 Tf (/) Tj ET";

    /// The top of a slash at y 700 with an ascent of 900: 792 - 700 - 10.8.
    const ASCENT_900: f64 = 81.2;
    /// The top of its ink.
    const INK_TOP: f64 = 83.156;

    fn descriptor(ascent: i32) -> Dictionary {
        dictionary! {
            "Type" => "FontDescriptor",
            "FontName" => "Test",
            "Flags" => 32,
            "Ascent" => ascent,
        }
    }

    /// A font that isn't embedded. hayro draws Helvetica and ArialMT with the
    /// same replacement.
    fn font(name: &str, ascent: i32) -> Dictionary {
        dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => name,
            "FontDescriptor" => descriptor(ascent),
        }
    }

    /// A document with one page, whose fonts are `F1`, `F2` and so on.
    fn document(content: &str, fonts: &[Dictionary]) -> lopdf::Document {
        let names = (1..).map(|number| format!("F{number}"));
        common::document(&[common::Page {
            content: content.into(),
            fonts: names.zip(fonts.iter().cloned()).collect(),
            ..Default::default()
        }])
    }

    fn open(doc: lopdf::Document) -> Pdf {
        Pdf::new(common::save_classic(doc)).expect("the file must open")
    }

    /// The glyphs of the first page.
    fn glyphs(doc: lopdf::Document) -> Vec<RawGlyph> {
        let pdf = open(doc);
        let pages = extract_with(&pdf, Limits::default(), Some(FontIndex::new(&pdf)));
        pages.expect("the text").remove(0)
    }

    /// The same with a limit on the comparisons.
    fn glyphs_within(doc: lopdf::Document, comparisons: u32) -> Vec<RawGlyph> {
        let pdf = open(doc);
        let fonts = FontIndex::with_limit(&pdf, comparisons);
        let pages = extract_with(&pdf, Limits::default(), Some(fonts));
        pages.expect("the text").remove(0)
    }

    #[track_caller]
    fn assert_tops(glyphs: &[RawGlyph], expected: &[f64]) {
        let tops: Vec<f64> = glyphs.iter().map(|glyph| glyph.anchor_bounds.y).collect();
        let is_close = |(top, expected): (&f64, &f64)| (top - expected).abs() <= 0.05;
        assert!(
            tops.len() == expected.len() && tops.iter().zip(expected).all(is_close),
            "{tops:?} is not {expected:?}"
        );
    }

    #[track_caller]
    fn assert_anchor_bounds(glyph: &RawGlyph, [x, y, width, height]: [f64; 4]) {
        let bounds = glyph.anchor_bounds;
        let pairs = [
            (bounds.x, x),
            (bounds.y, y),
            (bounds.width, width),
            (bounds.height, height),
        ];
        assert!(
            pairs.iter().all(|(a, b)| (a - b).abs() <= 0.05),
            "{bounds:?} is not {:?}",
            [x, y, width, height]
        );
    }

    #[test]
    fn descriptor_ascent_is_used() {
        let glyphs = glyphs(document(ANCHOR, &[font("Helvetica", 900)]));
        // The top doesn't depend on the letter.
        assert_tops(&glyphs, &[ASCENT_900; 5]);
        // The slash reaches 0.228 below the baseline.
        assert_anchor_bounds(&glyphs[0], [100.0, ASCENT_900, 3.336, 11.028]);
        // The box of the ink stays as it is.
        assert!((glyphs[0].bounds.y - INK_TOP).abs() <= 0.05);
    }

    #[test]
    fn rotated_page_uses_the_glyphs_up_direction() {
        let page = common::Page {
            media_box: [0.0, 0.0, 700.0, 900.0],
            crop_box: Some([50.0, 60.0, 662.0, 852.0]),
            rotate: Some(90),
            content: "BT /F1 12 Tf 150 700 Td (/sn1/) Tj ET".into(),
            fonts: vec![("F1".to_string(), font("Helvetica", 900))],
        };
        let glyphs = glyphs(common::document(&[page]));
        // The origin is (640, 100). Up is to the right, and the text runs down:
        // x from 640 - 0.228 to 650.8.
        assert_anchor_bounds(&glyphs[0], [639.772, 100.0, 11.028, 3.336]);
    }

    #[test]
    fn no_descriptor_uses_ink_top() {
        let glyphs = glyphs(document(ANCHOR, &[common::helvetica()]));
        assert_tops(&glyphs[..1], &[INK_TOP]);
        for glyph in &glyphs {
            assert_eq!(glyph.anchor_bounds, glyph.bounds);
        }
    }

    #[test]
    fn fonts_sharing_a_replacement_use_ink_top() {
        let fonts = [font("Helvetica", 900), font("ArialMT", 700)];
        assert_tops(&glyphs(document(TWO_FONTS, &fonts)), &[INK_TOP; 2]);
    }

    #[test]
    fn one_font_with_and_one_without_ascent_use_ink_top() {
        let with = font("ArialMT", 900);
        let without = common::helvetica();
        for fonts in [[with.clone(), without.clone()], [without, with]] {
            assert_tops(&glyphs(document(TWO_FONTS, &fonts)), &[INK_TOP; 2]);
        }
    }

    #[test]
    fn equal_ascents_are_used() {
        let fonts = [font("Helvetica", 900), font("ArialMT", 900)];
        assert_tops(&glyphs(document(TWO_FONTS, &fonts)), &[ASCENT_900; 2]);
    }

    #[test]
    fn unusable_ascent_uses_ink_top() {
        let content = "BT /F1 12 Tf 100 700 Td (/) Tj ET";
        let with = |ascent| glyphs(document(content, &[font("Helvetica", ascent)]));
        for ascent in [0, -200, 2001] {
            assert_tops(&with(ascent), &[INK_TOP]);
        }
        // 2000 is the highest usable one: 792 - 700 - 24.
        assert_tops(&with(2000), &[68.0]);
    }

    #[test]
    fn composite_and_simple_fonts_together() {
        let content = "BT /F1 12 Tf 100 700 Td (/) Tj /F2 12 Tf <0141> Tj ET";
        let mut doc = document(content, &[font("Helvetica", 900)]);
        let mut composite = common::type0_font();
        let descendants = composite.get_mut(b"DescendantFonts");
        let descendants = descendants.and_then(Object::as_array_mut);
        let descendant = descendants.expect("the descendants")[0].as_dict_mut();
        let descendant = descendant.expect("the descendant");
        descendant.set("FontDescriptor", descriptor(900));
        // Only the code 0x141 stands for a slash.
        let to_unicode = common::add_to_unicode(&mut doc, "0141", "/");
        composite.set("ToUnicode", to_unicode);
        common::add_resource(&mut doc, 1, "Font", "F2", composite);

        let glyphs = glyphs(doc);
        let text: String = glyphs.iter().map(|glyph| glyph.text.as_str()).collect();
        assert_eq!(text, "//");
        // The first needs the simple font, the second the composite one.
        assert_tops(&glyphs, &[ASCENT_900; 2]);
    }

    #[test]
    fn type3_fonts_are_skipped() {
        let content = "BT /T3 12 Tf 100 700 Td (a) Tj /F1 12 Tf (/) Tj ET";
        let mut doc = document(content, &[]);
        let mut type3 = common::type3_font(&mut doc);
        type3.set("FontDescriptor", descriptor(900));
        let type3 = doc.add_object(type3);
        common::add_resource(&mut doc, 1, "Font", "T3", type3);
        common::add_resource(&mut doc, 1, "Font", "F1", font("Helvetica", 900));

        // The Type 3 font is a numbered object, so it would come first and use
        // up the only comparison.
        let glyphs = glyphs_within(doc, 1);
        assert_eq!(glyphs.len(), 2);
        assert_eq!(glyphs[0].anchor_bounds, glyphs[0].bounds);
        assert_tops(&glyphs[1..], &[ASCENT_900]);
    }

    /// Replaces the resources of a form XObject.
    fn set_resources(doc: &mut lopdf::Document, form: ObjectId, resources: Dictionary) {
        let form = doc.get_object_mut(form).and_then(Object::as_stream_mut);
        form.expect("the form").dict.set("Resources", resources);
    }

    #[test]
    fn inline_font_dictionary_is_found() {
        let mut doc = document(ANCHOR, &[]);
        common::add_resource(&mut doc, 1, "Font", "F1", font("Helvetica", 900));
        assert_tops(&glyphs(doc), &[ASCENT_900; 5]);

        // In a form inside another form. The inner one also refers back to the
        // outer one, without drawing it.
        let mut doc = document("/Outer Do", &[]);
        let identity = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let outer = common::add_form(&mut doc, identity, "/Inner Do");
        let inner = common::add_form(&mut doc, identity, ANCHOR);
        let forms = dictionary! { "Inner" => inner };
        set_resources(&mut doc, outer, dictionary! { "XObject" => forms });
        let forms = dictionary! { "Outer" => outer };
        let fonts = dictionary! { "F1" => font("Helvetica", 900) };
        let resources = dictionary! { "Font" => fonts, "XObject" => forms };
        set_resources(&mut doc, inner, resources);
        common::add_resource(&mut doc, 1, "XObject", "Outer", outer);
        assert_tops(&glyphs(doc), &[ASCENT_900; 5]);
    }

    #[test]
    fn comparison_limit_falls_back() {
        let doc = document(ANCHOR, &[font("Helvetica", 900)]);
        let glyphs = glyphs_within(doc, 1);
        assert_eq!(glyphs.len(), 5);
        assert_tops(&glyphs[..1], &[ASCENT_900]);
        for glyph in &glyphs[1..4] {
            assert_eq!(glyph.anchor_bounds, glyph.bounds);
        }
        // The last slash is the first one again, which needs no comparison.
        assert_tops(&glyphs[4..], &[ASCENT_900]);
    }
}
