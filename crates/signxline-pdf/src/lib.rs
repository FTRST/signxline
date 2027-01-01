//! The PDF engine of signxline.
//!
//! hayro does all the reading, and lopdf is used only to write files. Neither
//! crate's types are part of the public API. The values of an envelope are drawn
//! with krilla, as `signxline-core` laid them out with `signxline-fonts`.
//!
//! A panic in a dependency is returned as [`PdfError::Internal`]. Stack
//! overflow, memory exhaustion and endless loops can't be caught, so untrusted
//! files belong in a separate process. The panic hook still runs before a
//! panic is caught, and its message can quote the document: a program that
//! logs stderr should set a hook that prints no message.
#![forbid(unsafe_code)]

mod active;
mod anchor;
mod annotations;
mod ascent;
mod colors;
mod document;
mod draws;
mod error;
mod filters;
mod flatten;
mod form;
mod geometry;
mod inline;
mod layers;
mod merge;
mod nested;
mod overlay;
mod page_tree;
mod render;
mod space;
pub use space::Space;
mod rewrite;
mod text;
mod tokens;
mod xmp;

/// The PDF builder of the integration tests, for the unit tests.
#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

/// Compiles the example in the README.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

pub use anchor::{AnchorMatch, AnchorQuery};
pub use document::Document;
pub use error::PdfError;
pub use flatten::Flattened;
pub use form::{ChoiceOption, FieldKind, FormField};
pub use geometry::{PageInfo, Point, Rect};
pub use merge::merge;
pub use overlay::{Drawn, Meta, decode as signature_pixels};
pub use render::{PageImage, RenderSize};
pub use text::{Glyph, PageText};

/// Runs the anchor search on a plain list of glyphs and returns the first and
/// last glyph of each match. Only for the fuzz target `anchor`: it isn't part
/// of the API and can change at any time.
///
/// Each glyph is its text and 11 numbers: the box of the glyph (x, y, width,
/// height), its origin (x, y), the end of its advance (x, y), the writing
/// direction (x, y) and the em. A glyph whose origin has a coordinate that
/// isn't a number has no origin, which the search treats like any origin that
/// isn't finite.
#[doc(hidden)]
pub fn fuzz_anchor_search(
    glyphs: &[(String, [f64; 11])],
    query: &AnchorQuery,
) -> Vec<(usize, usize)> {
    let glyphs: Vec<text::RawGlyph> = glyphs
        .iter()
        .map(|(characters, values)| {
            let [
                x,
                y,
                width,
                height,
                origin_x,
                origin_y,
                end_x,
                end_y,
                right,
                down,
                em,
            ] = *values;
            let bounds = Rect {
                x,
                y,
                width,
                height,
            };
            let has_origin = !origin_x.is_nan() && !origin_y.is_nan();
            text::RawGlyph {
                text: characters.clone(),
                bounds,
                anchor_bounds: bounds,
                origin: has_origin.then_some(Point {
                    x: origin_x,
                    y: origin_y,
                }),
                pen: text::Pen {
                    end: Point { x: end_x, y: end_y },
                    direction: (right, down),
                    em,
                },
            }
        })
        .collect();
    anchor::search(&glyphs, query)
}
