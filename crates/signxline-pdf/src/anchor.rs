//! Finds anchor strings in the glyphs of a page.

use std::collections::HashMap;
use std::ops::RangeInclusive;

use crate::Rect;
use crate::text::{RawGlyph, UNMAPPED};

/// A text to search for, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchorQuery {
    /// Whitespace at both ends is ignored. A blank text matches nothing.
    pub text: String,
    /// Off by default.
    pub case_sensitive: bool,
    /// Whether the characters directly before and after a match must not be
    /// letters or digits. Off by default.
    pub whole_word: bool,
    /// Whether the document may have one whitespace character between any two
    /// characters of the anchor, and more of them where the anchor has one. On
    /// by default.
    pub allow_extra_whitespace: bool,
}

impl AnchorQuery {
    pub fn new(text: impl Into<String>) -> Self {
        AnchorQuery {
            text: text.into(),
            case_sensitive: false,
            whole_word: false,
            allow_extra_whitespace: true,
        }
    }
}

/// A place where an anchor was found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnchorMatch {
    /// Starts at 1.
    pub page: u32,
    /// The box of the first glyph. Its top is the ascent of the font, or the
    /// top of the ink if the ascent isn't known.
    pub first: Rect,
    /// The box of the last glyph, which can be the first one.
    pub last: Rect,
}

/// Returns the matches of one query on a page, each as the indices of its first
/// and last glyph.
pub(crate) fn search(glyphs: &[RawGlyph], query: &AnchorQuery) -> Vec<(usize, usize)> {
    SearchText::new(glyphs, query.case_sensitive).search(glyphs, query)
}

/// Returns the matches of several queries on a page, with one list for each
/// query. A match is the indices of its first and last glyph.
pub(crate) fn search_page(
    glyphs: &[RawGlyph],
    queries: &[AnchorQuery],
) -> Vec<Vec<(usize, usize)>> {
    // The text in lower case, and as it is.
    let mut texts: [Option<SearchText>; 2] = [None, None];
    let search = |query: &AnchorQuery| {
        let text = &mut texts[usize::from(query.case_sensitive)];
        text.get_or_insert_with(|| SearchText::new(glyphs, query.case_sensitive))
            .search(glyphs, query)
    };
    queries.iter().map(search).collect()
}

/// What an anchor is compared with.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Symbol {
    Char(char),
    /// Any whitespace character, or a gap as wide as one.
    Space,
    /// Never matches.
    Break,
}

/// Splits text into symbols: ligatures become their letters and, unless the
/// case matters, letters become lower case.
fn read(text: &str, case_sensitive: bool, mut push: impl FnMut(Symbol)) {
    for character in text.chars() {
        if character.is_whitespace() {
            push(Symbol::Space);
        } else if character == UNMAPPED {
            push(Symbol::Break);
        } else {
            let mut buffer = [0; 4];
            let letters: &str = match ligature(character) {
                Some(letters) => letters,
                None => character.encode_utf8(&mut buffer),
            };
            for letter in letters.chars() {
                if case_sensitive {
                    push(Symbol::Char(letter));
                } else {
                    letter.to_lowercase().map(Symbol::Char).for_each(&mut push);
                }
            }
        }
    }
}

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

/// How the text goes on from one glyph to the next.
enum Gap {
    Nothing,
    Space,
    Break,
}

/// Compares the origin of a glyph with the end of the one before it, along the
/// writing direction of the earlier one.
fn gap(earlier: &RawGlyph, later: &RawGlyph) -> Gap {
    let (Some(_), Some(origin)) = (earlier.origin, later.origin) else {
        return Gap::Break;
    };
    let pen = earlier.pen;
    if pen.em <= 0.0 || !pen.em.is_finite() {
        return Gap::Break;
    }
    let (x, y) = pen.direction;
    let (dx, dy) = (origin.x - pen.end.x, origin.y - pen.end.y);
    let forwards = (dx * x + dy * y) / pen.em;
    let across = (dx * y - dy * x).abs() / pen.em;
    // A distance that isn't a number fails this, so it is a break, too.
    let goes_on = across <= 0.5 && (-0.5..=3.0).contains(&forwards);
    if !goes_on {
        Gap::Break
    } else if forwards > 0.2 {
        Gap::Space
    } else {
        Gap::Nothing
    }
}

/// The text of a page, ready for searching.
struct SearchText {
    /// Each with the index of its glyph. A space or break that stands for a gap
    /// has the glyph after it, but a match never starts or ends on one.
    symbols: Vec<(Symbol, u32)>,
}

impl SearchText {
    fn new(glyphs: &[RawGlyph], case_sensitive: bool) -> Self {
        let mut symbols: Vec<(Symbol, u32)> = Vec::new();
        let mut earlier: Option<&RawGlyph> = None;
        for (index, glyph) in (0..).zip(glyphs) {
            match earlier.map_or(Gap::Nothing, |earlier| gap(earlier, glyph)) {
                Gap::Nothing => {}
                Gap::Space => {
                    let after_space = matches!(symbols.last(), Some((Symbol::Space, _)));
                    if !after_space && !glyph.text.starts_with(char::is_whitespace) {
                        symbols.push((Symbol::Space, index));
                    }
                }
                Gap::Break => symbols.push((Symbol::Break, index)),
            }
            read(&glyph.text, case_sensitive, |symbol| {
                symbols.push((symbol, index));
            });
            earlier = Some(glyph);
        }
        SearchText { symbols }
    }

    /// The text must have been made from these glyphs, with the case of the
    /// query.
    fn search(&self, glyphs: &[RawGlyph], query: &AnchorQuery) -> Vec<(usize, usize)> {
        let Some(pattern) = Pattern::new(query) else {
            return Vec::new();
        };
        // The start of each match, and the end, which isn't part of it.
        let mut found: Vec<(usize, usize)> = Vec::new();
        let mut at = 0;
        while at < self.symbols.len() {
            let end = pattern.match_at(&self.symbols, at);
            let end = end.filter(|end| !query.whole_word || self.is_word(at, *end));
            let Some(end) = end else {
                at += 1;
                continue;
            };
            match found.last_mut() {
                // Repeats of a single character count as one match.
                Some((_, last_end)) if pattern.single && *last_end == at => *last_end = end,
                _ => found.push((at, end)),
            }
            at = end;
        }
        let glyph_at = |at: usize| self.symbols[at].1 as usize;
        let mut kept = KeptMatches::default();
        found
            .into_iter()
            .map(|(start, end)| (glyph_at(start), glyph_at(end - 1)))
            .filter(|(first, _)| kept.add(glyphs[*first].anchor_bounds))
            .collect()
    }

    /// Whether there is no letter or digit directly before `start` or at `end`.
    fn is_word(&self, start: usize, end: usize) -> bool {
        let follows_one = start > 0 && self.is_letter_or_digit(start - 1);
        !follows_one && !self.is_letter_or_digit(end)
    }

    fn is_letter_or_digit(&self, at: usize) -> bool {
        match self.symbols.get(at) {
            Some((Symbol::Char(character), _)) => character.is_alphanumeric(),
            _ => false,
        }
    }
}

/// An anchor that can match something.
struct Pattern {
    /// Each character, with the number of spaces that may be before it. Never
    /// empty.
    parts: Vec<(RangeInclusive<usize>, char)>,
    /// Whether the anchor is one character long. A ligature counts as one.
    single: bool,
}

impl Pattern {
    /// Returns `None` if the anchor is blank or holds a character that never
    /// matches.
    fn new(query: &AnchorQuery) -> Option<Pattern> {
        let anchor = query.text.trim();
        if anchor.contains(UNMAPPED) {
            return None;
        }
        let mut parts = Vec::new();
        let mut spaces = 0;
        read(anchor, query.case_sensitive, |symbol| {
            let Symbol::Char(character) = symbol else {
                spaces += 1;
                return;
            };
            let allowed = if parts.is_empty() || !query.allow_extra_whitespace {
                spaces..=spaces
            } else if spaces == 0 {
                0..=1
            } else {
                1..=usize::MAX
            };
            parts.push((allowed, character));
            spaces = 0;
        });
        let single = anchor.chars().count() == 1;
        (!parts.is_empty()).then_some(Pattern { parts, single })
    }

    /// Returns the end of the match that starts here. What each part takes is
    /// certain, so nothing is tried twice.
    fn match_at(&self, symbols: &[(Symbol, u32)], start: usize) -> Option<usize> {
        let mut at = start;
        for (allowed, character) in &self.parts {
            let mut spaces = 0;
            while symbols.get(at)?.0 == Symbol::Space {
                spaces += 1;
                at += 1;
                if spaces > *allowed.end() {
                    return None;
                }
            }
            if !allowed.contains(&spaces) || symbols.get(at)?.0 != Symbol::Char(*character) {
                return None;
            }
            at += 1;
        }
        Some(at)
    }
}

/// The places of the matches so far, to notice text that is drawn twice.
#[derive(Default)]
struct KeptMatches {
    /// By whole points. Two places in one cell are always within 1 point, so a
    /// cell never needs a second one.
    cells: HashMap<(i64, i64), (f64, f64)>,
}

impl KeptMatches {
    /// Returns whether the match is kept: no earlier one is within 1 point of
    /// it in both directions.
    fn add(&mut self, bounds: Rect) -> bool {
        let Rect { x, y, .. } = bounds;
        let (column, row) = (x.floor() as i64, y.floor() as i64);
        let is_near = |(other_x, other_y): &(f64, f64)| {
            (other_x - x).abs() <= 1.0 && (other_y - y).abs() <= 1.0
        };
        for dx in -1..=1 {
            for dy in -1..=1 {
                let cell = (column.saturating_add(dx), row.saturating_add(dy));
                if self.cells.get(&cell).is_some_and(is_near) {
                    return false;
                }
            }
        }
        self.cells.insert((column, row), (x, y));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Point;
    use crate::text::Pen;

    const NONE: [(usize, usize); 0] = [];

    /// A glyph of a monospaced font: the em is 10 and the advance 6.
    fn glyph(text: &str, x: f64, y: f64) -> RawGlyph {
        let bounds = Rect {
            x,
            y: y - 8.0,
            width: 6.0,
            height: 10.0,
        };
        RawGlyph {
            text: text.to_string(),
            bounds,
            anchor_bounds: bounds,
            origin: Some(Point { x, y }),
            pen: Pen {
                end: Point { x: x + 6.0, y },
                direction: (1.0, 0.0),
                em: 10.0,
            },
        }
    }

    /// A glyph for each character, from this point to the right.
    fn line(text: &str, x: f64, y: f64) -> Vec<RawGlyph> {
        let mut x = x;
        let glyphs = text.chars().map(|character| {
            let glyph = glyph(&character.to_string(), x, y);
            x += 6.0;
            glyph
        });
        glyphs.collect()
    }

    /// Two pieces of text. The second starts this far from the end of the first.
    fn pieces(first: &str, second: &str, dx: f64, dy: f64) -> Vec<RawGlyph> {
        let mut glyphs = line(first, 100.0, 100.0);
        let end = 100.0 + 6.0 * glyphs.len() as f64;
        glyphs.extend(line(second, end + dx, 100.0 + dy));
        glyphs
    }

    fn query(text: &str) -> AnchorQuery {
        AnchorQuery::new(text)
    }

    fn word(text: &str) -> AnchorQuery {
        AnchorQuery {
            whole_word: true,
            ..query(text)
        }
    }

    fn case_sensitive_query(text: &str) -> AnchorQuery {
        AnchorQuery {
            case_sensitive: true,
            ..query(text)
        }
    }

    /// Without extra whitespace.
    fn exact(text: &str) -> AnchorQuery {
        AnchorQuery {
            allow_extra_whitespace: false,
            ..query(text)
        }
    }

    /// Compares the first and last glyph of each match.
    #[track_caller]
    fn check_glyphs(glyphs: &[RawGlyph], query: &AnchorQuery, expected: &[(usize, usize)]) {
        assert_eq!(search(glyphs, query), expected, "{query:?}");
    }

    /// The same for a line of text.
    #[track_caller]
    fn check(document: &str, query: &AnchorQuery, expected: &[(usize, usize)]) {
        check_glyphs(&line(document, 100.0, 100.0), query, expected);
    }

    #[test]
    fn defaults() {
        let expected = AnchorQuery {
            text: "a".to_string(),
            case_sensitive: false,
            whole_word: false,
            allow_extra_whitespace: true,
        };
        assert_eq!(AnchorQuery::new("a"), expected);
    }

    #[test]
    fn case_insensitive_by_default() {
        check("/SN1/", &query("/sn1/"), &[(0, 4)]);
        check("/sn1/", &query("/SN1/"), &[(0, 4)]);
    }

    #[test]
    fn case_sensitive() {
        check("/SN1/", &case_sensitive_query("/sn1/"), &[]);
        check("/SN1/", &case_sensitive_query("/SN1/"), &[(0, 4)]);
    }

    #[test]
    fn lower_case_can_be_longer() {
        // The lower case of U+0130 is an i and a combining dot.
        check("a\u{130}b", &query("A\u{130}B"), &[(0, 2)]);
        check("a\u{130}b", &query("\u{307}b"), &[(1, 2)]);
    }

    #[test]
    fn one_extra_space_inside_a_word() {
        check("Docu Sign", &query("DocuSign"), &[(0, 8)]);
    }

    #[test]
    fn three_extra_spaces_inside_a_word() {
        check("Docu   Sign", &query("DocuSign"), &[]);
        check("Docu  Sign", &query("DocuSign"), &[]);
    }

    #[test]
    fn many_spaces_for_one() {
        check("Docu   Sign", &query("Docu Sign"), &[(0, 10)]);
        check("Docu Sign", &query("Docu   Sign"), &[(0, 8)]);
    }

    #[test]
    fn missing_space() {
        check("DocuSign", &query("Docu Sign"), &[]);
    }

    #[test]
    fn exact_whitespace() {
        check("Docu Sign", &exact("DocuSign"), &[]);
        check("Docu Sign", &exact("Docu Sign"), &[(0, 8)]);
        check("Docu  Sign", &exact("Docu Sign"), &[]);
        check("Docu Sign", &exact("Docu  Sign"), &[]);
        check("Docu  Sign", &exact("Docu  Sign"), &[(0, 9)]);
    }

    #[test]
    fn tab_equals_space() {
        check("Docu\tSign", &exact("Docu Sign"), &[(0, 8)]);
    }

    #[test]
    fn no_break_space_equals_space() {
        check("Docu\u{A0}Sign", &exact("Docu Sign"), &[(0, 8)]);
    }

    #[test]
    fn anchor_is_trimmed() {
        check("x /sn1/ y", &query(" /sn1/ "), &[(2, 6)]);
        check("x/sn1/y", &exact("\t/sn1/\u{A0}"), &[(1, 5)]);
    }

    #[test]
    fn blank_anchor() {
        check("a b", &query(" "), &[]);
        check("a b", &query(""), &[]);
    }

    #[test]
    fn whole_word() {
        check("manpower fireman man", &word("man"), &[(17, 19)]);
    }

    #[test]
    fn part_of_word() {
        let expected = [(0, 2), (13, 15), (17, 19)];
        check("manpower fireman man", &query("man"), &expected);
    }

    #[test]
    fn dash_separates_words() {
        check("forget-me-not", &word("forget"), &[(0, 5)]);
    }

    #[test]
    fn digits_are_word_characters() {
        check("-cat- 1cat2", &word("cat"), &[(1, 3)]);
        // One side is enough.
        check("1cat cat2", &word("cat"), &[]);
    }

    #[test]
    fn full_stop_after_the_match() {
        check("pail of water.", &query("water"), &[(8, 12)]);
        check("pail of water.", &word("water"), &[(8, 12)]);
    }

    #[test]
    fn accents_are_distinct() {
        check("r\u{E9}sum\u{E9}", &query("resume"), &[]);
        check("r\u{E9}sum\u{E9}", &query("R\u{C9}SUM\u{C9}"), &[(0, 5)]);
    }

    #[test]
    fn ligature_in_the_document() {
        check("o\u{FB03}ce", &query("office"), &[(0, 3)]);
        check("o\u{FB03}ce", &case_sensitive_query("office"), &[(0, 3)]);
        check("office", &query("o\u{FB03}ce"), &[(0, 5)]);
    }

    #[test]
    fn all_ligatures_are_expanded() {
        let ligatures = [
            ("\u{FB00}", "ff"),
            ("\u{FB01}", "fi"),
            ("\u{FB02}", "fl"),
            ("\u{FB03}", "ffi"),
            ("\u{FB04}", "ffl"),
            ("\u{FB05}", "st"),
            ("\u{FB06}", "st"),
        ];
        for (ligature, letters) in ligatures {
            check(ligature, &exact(letters), &[(0, 0)]);
        }
    }

    #[test]
    fn starts_inside_a_ligature() {
        check("o\u{FB03}ce", &query("fice"), &[(1, 3)]);
    }

    #[test]
    fn one_character_repeats() {
        check("skiing", &query("i"), &[(2, 3)]);
    }

    #[test]
    fn one_character_apart() {
        check("i i", &query("i"), &[(0, 0), (2, 2)]);
        // A gap as wide as a space keeps them apart as well.
        let glyphs = pieces("i", "i", 3.0, 0.0);
        check_glyphs(&glyphs, &query("i"), &[(0, 0), (1, 1)]);
    }

    #[test]
    fn one_character_as_a_whole_word() {
        // Each i has a letter beside it.
        check("ii", &word("i"), &[]);
        check("ii i", &word("i"), &[(3, 3)]);
        check("___", &word("_"), &[(0, 2)]);
    }

    #[test]
    fn no_overlap() {
        check("aaaa", &query("aa"), &[(0, 1), (2, 3)]);
        check("aaa", &query("aa"), &[(0, 1)]);
    }

    #[test]
    fn replacement_character_never_matches() {
        for anchor in ["ab", "a\u{FFFD}b", "\u{FFFD}"] {
            check("a\u{FFFD}b", &query(anchor), &[]);
        }
    }

    #[test]
    fn combining_mark_alone() {
        check("e\u{301}", &query("\u{301}"), &[(1, 1)]);
    }

    #[test]
    fn several_queries_share_the_text() {
        let glyphs = line("Ab ab", 100.0, 100.0);
        let queries = [query("ab"), case_sensitive_query("ab"), query("x")];
        let expected: [&[(usize, usize)]; 3] = [&[(0, 1), (3, 4)], &[(3, 4)], &[]];
        assert_eq!(search_page(&glyphs, &queries), expected);
    }

    #[test]
    fn gap_of_0_3_em_is_a_space() {
        let glyphs = pieces("Sign", "here", 3.0, 0.0);
        assert_eq!(search(&glyphs, &exact("Sign here")), [(0, 7)]);
        let glyphs = pieces("Sign", "here", 1.9, 0.0);
        assert_eq!(search(&glyphs, &exact("Sign here")), NONE);
    }

    #[test]
    fn gap_of_0_1_em_is_nothing() {
        let glyphs = pieces("/sn", "1/", 1.0, 0.0);
        assert_eq!(search(&glyphs, &exact("/sn1/")), [(0, 4)]);
        let glyphs = pieces("/sn", "1/", 2.1, 0.0);
        assert_eq!(search(&glyphs, &exact("/sn1/")), NONE);
    }

    #[test]
    fn wide_gap_after_a_real_space_adds_none() {
        let glyphs = pieces("Sign ", "here", 3.0, 0.0);
        assert_eq!(search(&glyphs, &exact("Sign here")), [(0, 8)]);
        let glyphs = pieces("Sign", " here", 3.0, 0.0);
        assert_eq!(search(&glyphs, &exact("Sign here")), [(0, 8)]);
    }

    #[test]
    fn no_match_across_columns() {
        let glyphs = pieces("/sn", "1/", 31.0, 0.0);
        assert_eq!(search(&glyphs, &query("/sn1/")), NONE);
        // The gap is one space, which is allowed.
        let glyphs = pieces("/sn", "1/", 29.0, 0.0);
        assert_eq!(search(&glyphs, &query("/sn1/")), [(0, 4)]);
    }

    #[test]
    fn no_match_across_lines() {
        let glyphs = pieces("/sn", "1/", -18.0, 12.0);
        assert_eq!(search(&glyphs, &query("/sn1/")), NONE);
        // Only the distance between the lines counts here.
        for dy in [5.1, -5.1] {
            let glyphs = pieces("/sn", "1/", 0.0, dy);
            assert_eq!(search(&glyphs, &query("/sn1/")), NONE);
        }
        for dy in [4.9, -4.9] {
            let glyphs = pieces("/sn", "1/", 0.0, dy);
            assert_eq!(search(&glyphs, &query("/sn1/")), [(0, 4)]);
        }
    }

    #[test]
    fn no_match_after_moving_back() {
        let glyphs = pieces("/sn", "1/", -5.1, 0.0);
        assert_eq!(search(&glyphs, &query("/sn1/")), NONE);
        let glyphs = pieces("/sn", "1/", -4.9, 0.0);
        assert_eq!(search(&glyphs, &query("/sn1/")), [(0, 4)]);
    }

    #[test]
    fn a_break_is_a_word_boundary() {
        let glyphs = pieces("fire", "man", 31.0, 0.0);
        assert_eq!(search(&glyphs, &word("man")), [(4, 6)]);
        let glyphs = pieces("fire", "man", 0.0, 0.0);
        assert_eq!(search(&glyphs, &word("man")), NONE);
    }

    #[test]
    fn zero_em_is_a_break() {
        for em in [0.0, f64::NAN, f64::INFINITY] {
            let mut glyphs = line("/sn1/", 100.0, 100.0);
            glyphs[2].pen.em = em;
            assert_eq!(search(&glyphs, &query("/sn1/")), NONE, "{em}");
            assert_eq!(search(&glyphs, &query("/sn")), [(0, 2)], "{em}");
        }
    }

    #[test]
    fn glyph_without_a_position_is_a_break() {
        let mut glyphs = line("/sn1/", 100.0, 100.0);
        glyphs[2].origin = None;
        assert_eq!(search(&glyphs, &query("/sn1/")), NONE);
        assert_eq!(search(&glyphs, &query("1/")), [(3, 4)]);
    }

    #[test]
    fn zero_advance_is_no_break() {
        let mut glyphs = line("e", 100.0, 100.0);
        let mut accent = glyph("\u{301}", 106.0, 100.0);
        accent.pen.end.x = 106.0;
        glyphs.push(accent);
        glyphs.extend(line("t", 106.0, 100.0));
        assert_eq!(search(&glyphs, &exact("e\u{301}t")), [(0, 2)]);
    }

    /// Text that runs down the page, with an advance of 1 em.
    fn column(text: &str, x: f64) -> Vec<RawGlyph> {
        let mut glyphs = line(text, x, 100.0);
        for (index, glyph) in glyphs.iter_mut().enumerate() {
            let y = 100.0 + 10.0 * index as f64;
            glyph.origin = Some(Point { x, y });
            glyph.pen.end = Point { x, y: y + 10.0 };
            glyph.pen.direction = (0.0, 1.0);
        }
        glyphs
    }

    #[test]
    fn vertical_text_matches() {
        let glyphs = column("/sn1/", 100.0);
        assert_eq!(search(&glyphs, &exact("/sn1/")), [(0, 4)]);

        // The next column starts at the top again.
        let mut glyphs = column("/sn", 100.0);
        glyphs.extend(column("1/", 88.0));
        assert_eq!(search(&glyphs, &query("/sn1/")), NONE);
    }

    #[test]
    fn overprinted_matches_are_compared_with_kept_ones() {
        // The second is dropped, so the third has nothing within 1 point.
        let mut glyphs = line("ab", 100.0, 100.0);
        glyphs.extend(line("ab", 100.8, 100.0));
        glyphs.extend(line("ab", 101.6, 100.0));
        assert_eq!(search(&glyphs, &query("ab")), [(0, 1), (4, 5)]);

        // In all directions, also where the coordinates change their sign.
        let near = [(1.0, 0.0), (-1.0, 0.0), (0.75, 0.75), (-0.75, -0.75)];
        let far = [(1.25, 0.0), (-1.25, 0.0), (0.5, 1.25), (0.5, -1.25)];
        let count = |(dx, dy): (f64, f64)| {
            let mut glyphs = line("ab", 0.25, 8.25);
            glyphs.extend(line("ab", 0.25 + dx, 8.25 + dy));
            search(&glyphs, &query("ab")).len()
        };
        assert_eq!(near.map(count), [1; 4]);
        assert_eq!(far.map(count), [2; 4]);
    }
}
