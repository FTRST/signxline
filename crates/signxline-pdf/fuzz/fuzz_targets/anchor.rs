//! Runs the anchor search on a generated list of glyphs and a generated query,
//! and checks each match:
//! - its first and last glyph are valid indices, in order, and a match never
//!   starts in a glyph before the last glyph of the match before it;
//! - the anchor is found in the text of its glyphs, after both are lower-cased
//!   (unless the query is case-sensitive), their ligatures are expanded and
//!   their whitespace is removed. *Found in*, not *equal to*, because a match
//!   can start or end inside a ligature, and a one-character match can cover
//!   several glyphs.
//!
//! It also checks that the search finds something when it must: a query made
//! of the text of a run of glyphs, each of which starts exactly where the one
//! before it ends, is found, unless it is blank, has U+FFFD or must be a whole
//! word (see `check`).
//!
//! A blank anchor, and one with U+FFFD, matches nothing. A panic fails, too.
#![no_main]

use std::ops::Range;

use libfuzzer_sys::arbitrary::{Result, Unstructured};
use libfuzzer_sys::fuzz_target;
use signxline_pdf::{fuzz_anchor_search, AnchorQuery};

/// Most characters come from here, so that matches are likely and the
/// characters that the search treats in a special way are frequent: spaces,
/// ligatures, letters whose lower case is longer or depends on the context,
/// combining marks and U+FFFD.
const CHARACTERS: [char; 26] = [
    'a', 'b', 'A', 'B', 's', 't', 'f', 'i', '/', '1', '_', ' ', '\t', '\u{A0}', '\u{FB00}',
    '\u{FB01}', '\u{FB02}', '\u{FB03}', '\u{FB04}', '\u{FB05}', '\u{FB06}', '\u{130}', '\u{307}',
    '\u{301}', '\u{3A3}', '\u{FFFD}',
];

/// Where each glyph starts, before a reset.
const START: (f64, f64) = (100.0, 100.0);

type RawGlyph = (String, [f64; 11]);

fuzz_target!(|data: &[u8]| {
    let mut input = Unstructured::new(data);
    let Ok(glyphs) = glyphs(&mut input) else {
        return;
    };
    let Ok((query, run)) = query(&mut input, &glyphs) else {
        return;
    };
    let found = fuzz_anchor_search(&glyphs, &query);
    check(&glyphs, &query, run, &found);
});

/// Mostly one of the usual values, sometimes any number.
fn number(input: &mut Unstructured, usual: &[f64]) -> Result<f64> {
    if input.ratio(1, 16)? {
        input.arbitrary()
    } else {
        input.choose(usual).copied()
    }
}

fn text(input: &mut Unstructured, longest: usize) -> Result<String> {
    let length = input.int_in_range(0..=longest)?;
    let mut text = String::new();
    for _ in 0..length {
        let character = if input.ratio(1, 16)? {
            input.arbitrary()?
        } else {
            *input.choose(&CHARACTERS)?
        };
        text.push(character);
    }
    Ok(text)
}

/// Glyphs along a line, with gaps, steps across, changes of direction and
/// size, glyphs without a position, and text drawn over earlier text. A
/// quarter of the lists, and some glyphs of the others, are a plain line: such
/// a glyph starts exactly where the one before it ends, so that the search
/// must find the text of a run of them (see `check`).
fn glyphs(input: &mut Unstructured) -> Result<Vec<RawGlyph>> {
    let count = input.int_in_range(0..=48)?;
    let plain_line = input.ratio(1, 4)?;
    let mut glyphs = Vec::with_capacity(count);
    let mut end = START;
    for _ in 0..count {
        let text = text(input, 3)?;
        let plain = plain_line || input.ratio(1, 8)?;
        // The em, the direction, the step along and across the direction from
        // the end of the glyph before, and the advance.
        let (em, (x, y), along, across, advance) = if plain {
            (10.0, (1.0, 0.0), 0.0, 0.0, 6.0)
        } else {
            let em = number(
                input,
                &[10.0, 10.0, 10.0, 12.0, 0.0, -10.0, f64::NAN, f64::INFINITY],
            )?;
            let directions = [
                (1.0, 0.0),
                (1.0, 0.0),
                (1.0, 0.0),
                (0.0, 1.0),
                (-1.0, 0.0),
                (0.0, -1.0),
                (0.0, 0.0),
                (f64::NAN, f64::NAN),
            ];
            let direction = *input.choose(&directions)?;
            let along = number(
                input,
                &[0.0, 0.0, 0.0, 1.0, 2.1, 3.0, 29.0, 31.0, -4.9, -5.1],
            )?;
            let across = number(input, &[0.0, 0.0, 0.0, 4.9, 5.1, -12.0])?;
            let advance = number(input, &[6.0, 6.0, 6.0, 0.0, 3.0, -6.0])?;
            (em, direction, along, across, advance)
        };
        if !plain && input.ratio(1, 16)? {
            end = START;
        }
        let origin = if !plain && input.ratio(1, 32)? {
            (f64::NAN, f64::NAN)
        } else {
            (
                end.0 + along * x + across * y,
                end.1 + along * y - across * x,
            )
        };
        let pen_end = (origin.0 + advance * x, origin.1 + advance * y);
        // Sometimes beside the place where it would be, so that text drawn
        // twice is near, but not at, the same place.
        let shift = number(input, &[0.0, 0.0, 0.0, 0.5, 1.0, 1.25, -1.0])?;
        // The box, the origin, the end of the advance, the direction, the em.
        let values = [
            origin.0 + shift,
            origin.1 - 8.0,
            advance,
            em,
            origin.0,
            origin.1,
            pen_end.0,
            pen_end.1,
            x,
            y,
            em,
        ];
        glyphs.push((text, values));
        let is_finite = pen_end.0.is_finite() && pen_end.1.is_finite();
        end = if is_finite { pen_end } else { START };
    }
    Ok(glyphs)
}

/// Half of the time the text of a run of glyphs, so that it matches, with the
/// run.
fn query(
    input: &mut Unstructured,
    glyphs: &[RawGlyph],
) -> Result<(AnchorQuery, Option<Range<usize>>)> {
    let (text, run) = if !glyphs.is_empty() && input.arbitrary()? {
        let start = input.choose_index(glyphs.len())?;
        let length = input.int_in_range(1..=4)?;
        let run = start..(start + length).min(glyphs.len());
        let joined: String = glyphs[run.clone()]
            .iter()
            .map(|(text, _)| text.as_str())
            .collect();
        (joined, Some(run))
    } else {
        (text(input, 6)?, None)
    };
    let query = AnchorQuery {
        text,
        case_sensitive: input.arbitrary()?,
        whole_word: input.arbitrary()?,
        allow_extra_whitespace: input.arbitrary()?,
    };
    Ok((query, run))
}

/// A copy of the search's table, kept on purpose: the list is the
/// specification (Plan 1.4 design §6.4, "U+FB00 to U+FB06 are expanded on
/// both sides"; D-0141, "Ligatures match their letters"), and no crate in the
/// workspace offers the compatibility decompositions that would give it
/// independently.
fn ligature(character: char) -> Option<&'static str> {
    Some(match character {
        '\u{FB00}' => "ff",
        '\u{FB01}' => "fi",
        '\u{FB02}' => "fl",
        '\u{FB03}' => "ffi",
        '\u{FB04}' => "ffl",
        '\u{FB05}' | '\u{FB06}' => "st",
        _ => return None,
    })
}

/// Expands the ligatures, removes the whitespace and, if `lower` is set,
/// lower-cases each character on its own, as the search does. Each character
/// on its own is the specification too (Plan 1.4 design §6.4, "by
/// lower-casing each character"): `str::to_lowercase` would differ from it,
/// as it turns a final capital sigma into a final small sigma.
fn normalise(text: &str, lower: bool) -> String {
    let mut normal = String::new();
    for character in text.chars().filter(|character| !character.is_whitespace()) {
        let mut buffer = [0; 4];
        let letters: &str = match ligature(character) {
            Some(letters) => letters,
            None => character.encode_utf8(&mut buffer),
        };
        for letter in letters.chars() {
            if lower {
                normal.extend(letter.to_lowercase());
            } else {
                normal.push(letter);
            }
        }
    }
    normal
}

/// Whether `later` starts exactly where `earlier` ends, and `earlier` has all
/// the search needs to measure that: a position, an end, a direction that are
/// finite numbers, and an em that is a positive number. Then the distance is
/// 0 along and across the line, which is neither a space nor a break, so
/// nothing comes between the texts of the two glyphs.
fn joins((_, earlier): &RawGlyph, (_, later): &RawGlyph) -> bool {
    let [_, _, _, _, origin_x, origin_y, end_x, end_y, x, y, em] = *earlier;
    let is_finite = [origin_x, origin_y, end_x, end_y, x, y, em]
        .iter()
        .all(|value| value.is_finite());
    is_finite && em > 0.0 && later[4] == end_x && later[5] == end_y
}

fn check(
    glyphs: &[RawGlyph],
    query: &AnchorQuery,
    run: Option<Range<usize>>,
    found: &[(usize, usize)],
) {
    let lower = !query.case_sensitive;
    let anchor = normalise(&query.text, lower);
    if anchor.is_empty() || query.text.contains('\u{FFFD}') {
        assert!(found.is_empty(), "{query:?} matches {found:?}");
        return;
    }
    let mut last_before: Option<usize> = None;
    for &(first, last) in found {
        assert!(
            first <= last && last < glyphs.len(),
            "match {first}..={last} in {} glyphs",
            glyphs.len()
        );
        if let Some(before) = last_before {
            assert!(
                before <= first,
                "match {first}..={last} starts before {before}"
            );
        }
        last_before = Some(last);
        let matched: String = glyphs[first..=last]
            .iter()
            .map(|(text, _)| text.as_str())
            .collect();
        let matched = normalise(&matched, lower);
        assert!(
            matched.contains(&anchor),
            "{query:?} isn't in {matched:?}, glyphs {first}..={last}"
        );
    }
    // A query made of the text of a run of glyphs that join must be found.
    // Here the query isn't blank and has no U+FFFD. With nothing between the
    // glyphs of the run, the search reads the run's text as it reads the
    // query, character by character, and the trimmed query is a part of it
    // that starts with a character: a match starts there, with the same
    // whitespace between the same characters, so whether extra whitespace is
    // allowed doesn't matter. The first match found is always kept, as there
    // is no earlier one that it could be a copy of. Left out: whole words, as
    // the characters beside the run can be letters, and runs with a gap that
    // the search reads as a space, which would need its thresholds.
    if let Some(run) = run {
        let is_joined = glyphs[run.clone()]
            .windows(2)
            .all(|pair| joins(&pair[0], &pair[1]));
        if is_joined && !query.whole_word {
            assert!(!found.is_empty(), "{query:?} not found in glyphs {run:?}");
        }
    }
}
