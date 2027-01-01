use crate::*;
use signxline_core::{
    layout::{Direction, FontId, Metrics},
    tabs::{RADIO_SIZE, TabType, default_size},
};
use signxline_fonts::Fonts;
use unicode_bidi::{BidiInfo, Level, ParagraphBidiInfo};

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("Spot {0} is too wide.")]
    SpotTooWide(String),
    #[error("Missing {0} at paragraph byte {1}.")]
    Missing(char, usize),
    #[error("Invalid document or content does not fit.")]
    Invalid,
    #[error("More than 500 pages.")]
    Pages,
    #[error("PDF creation failed: {0}")]
    Pdf(String),
}
use RenderError::Invalid;
#[cfg(test)]
thread_local! {static CALLS:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};}

#[derive(Clone, Copy)]
pub(crate) struct Style {
    pub size: f32,
    pub family: &'static str,
    pub bold: bool,
    pub align: Option<Align>,
}
pub(crate) struct Line {
    pub height: f32,
    pub baseline: f32,
    pub pieces: Vec<Piece>,
    /// A line that is one picture (#116): no pieces, its height the
    /// picture's, its baseline the picture's bottom.
    pub picture: Option<LinePicture>,
}
#[derive(Clone, Copy)]
pub(crate) struct LinePicture {
    /// Its place in the layout's pictures.
    pub index: usize,
    pub width: f32,
    /// No `alt`: drawn as an artifact.
    pub decorative: bool,
}
#[derive(Clone)]
pub(crate) struct Piece {
    pub x: f32,
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
    pub text: String,
    pub dir: Direction,
    pub font: Option<FontId>,
    pub underline: bool,
    pub size: f32,
    pub spot: Option<Spot>,
    level: Level,
    pub left: f32,
}
impl SpotKind {
    pub(crate) fn tab(self) -> TabType {
        match self {
            Self::Sign => TabType::SignHere,
            Self::Initial => TabType::InitialHere,
            Self::Date => TabType::DateSigned,
            Self::Name => TabType::FullName,
            Self::Email => TabType::EmailAddress,
            Self::Text => TabType::Text,
            Self::Number => TabType::Number,
            Self::Checkbox => TabType::Checkbox,
            Self::List => TabType::List,
            Self::Note => TabType::Note,
            Self::Radio => TabType::RadioGroup,
            Self::Company => TabType::Company,
            Self::Title => TabType::Title,
        }
    }
}
fn measure(fonts: &Fonts, p: &mut Piece, text: &str) -> bool {
    #[cfg(test)]
    CALLS.set(CALLS.get() + 1);
    let Some(id) = p.font else { return false };
    let Some(e) = fonts.measure(&id, p.size, text, p.dir) else {
        return false;
    };
    if !fonts.missing(&id, text, p.dir).is_empty() {
        return false;
    }
    p.left = (-e.ink_left).max(0.);
    p.width = e.advance.max(e.ink_right) + p.left;
    p.ascent = e.ascent;
    p.descent = e.descent.max(if p.underline { 2.5 } else { 0. });
    true
}

/// Ends with an error soon after `most` lines.
pub(crate) fn lines(
    input: &[FilledInline],
    width: f32,
    s: &Style,
    fonts: &Fonts,
    most: usize,
) -> Result<Vec<Line>, RenderError> {
    let mut text = String::new();
    let mut spans: Vec<(usize, &FilledInline)> = vec![];
    for inline in input {
        match inline {
            FilledInline::Text { text: t, marks } => {
                if marks.len() > 3 || !parse::safe(t, false) {
                    return Err(Invalid);
                }
                text.push_str(t);
                if let Some((end, FilledInline::Text { marks: old, .. })) = spans.last_mut()
                    && old == marks
                {
                    *end = text.len();
                    continue;
                }
            }
            FilledInline::HardBreak => text.push('\u{2028}'),
            FilledInline::Spot { .. } => text.push('\u{fffc}'),
        }
        spans.push((text.len(), inline));
    }
    let bidi = ParagraphBidiInfo::new(&text, None);
    let seg = icu_segmenter::LineSegmenter::new_auto(Default::default());
    let mut breaks = seg.segment_str(&text).peekable();
    let mut span = 0;
    let mut row = Row {
        lines: vec![],
        parts: vec![],
        cuts: vec![],
        used: 0.,
        width,
        style: s,
        base: bidi.paragraph_level,
        fonts,
    };
    // What comes before the next place where a line may end. Of a very long
    // word only the start: it is broken between letters anyway.
    let mut word = vec![];
    let mut estimate = 0.;
    let mut long = false;
    let mut hard = false;
    let mut at = 0;
    let mut cache = std::collections::HashMap::new();
    for end in icu_segmenter::GraphemeClusterSegmenter::new()
        .segment_str(&text)
        .skip(1)
    {
        let i = at;
        let g = &text[i..end];
        at = end;
        while spans[span].0 <= i {
            span += 1
        }
        // Missing-glyph checks try subsets of the marks in one cluster.
        // Never pass an unbounded combining sequence to that search.
        if g.chars().count() > 64 {
            return Err(Invalid);
        }

        while breaks.peek().is_some_and(|b| *b < end) {
            breaks.next();
        }
        let allowed = breaks.peek() == Some(&end);
        hard = g == "\u{2028}";
        if row.lines.len() > most.min(50_000) {
            return Err(RenderError::Pages);
        }
        if hard {
            row.word(std::mem::take(&mut word), long)?;
            (estimate, long) = (0., false);
            row.end()?;
            continue;
        }
        let level = bidi.levels[i];
        let dir = if level.is_rtl() {
            Direction::RightToLeft
        } else {
            Direction::LeftToRight
        };
        let mut p = Piece {
            x: 0.,
            width: 0.,
            ascent: 0.,
            descent: 0.,
            text: String::new(),
            dir,
            font: None,
            underline: false,
            size: s.size,
            spot: None,
            level,
            left: 0.,
        };
        match spans[span].1 {
            FilledInline::Spot { attrs: a } => {
                if spans[span].0 != end
                    || a.width.is_some_and(|w| {
                        !(24..=400).contains(&w)
                            || matches!(
                                a.kind,
                                SpotKind::Sign | SpotKind::Checkbox | SpotKind::Radio
                            )
                    })
                {
                    return Err(Invalid);
                }
                // A radio has the size of a radio of a JSON group (D-0003).
                let (w, h) = if a.kind == SpotKind::Radio {
                    RADIO_SIZE
                } else {
                    default_size(a.kind.tab(), None, None, (a.width.map(u32::from), None))
                        .ok_or(Invalid)?
                };
                p.width = w as f32;
                // A field the source gave no width to takes the room there
                // is, down to the narrowest width a source may ask for: a
                // table of four columns has cells narrower than a text
                // field's usual 120 points (example 038, #116).
                if a.width.is_none()
                    && !matches!(
                        a.kind,
                        SpotKind::Sign | SpotKind::Checkbox | SpotKind::Radio
                    )
                    && p.width > width
                    && width >= 24.
                {
                    p.width = width.floor();
                }
                p.ascent = h as f32;
                p.descent = 2.5;
                p.spot = Some(a.clone());
                if p.width > width {
                    return Err(RenderError::SpotTooWide(a.id.clone()));
                }
            }
            FilledInline::Text { marks, .. } => {
                if spans[span].0 < end {
                    return Err(Invalid);
                }
                p.underline = marks.contains(&Mark::Underline);
                let bold = s.bold || marks.contains(&Mark::Bold);
                let italic = marks.contains(&Mark::Italic);
                let key = (g, bold, italic, p.underline, level.is_rtl());
                if let Some(&metrics) = cache.get(&key) {
                    (p.font, p.left, p.width, p.ascent, p.descent) = metrics;
                } else {
                    let id = fonts.styled(s.family, bold, italic).into_iter().find(|id| {
                        p.font = Some(*id);
                        measure(fonts, &mut p, g)
                    });
                    if id.is_none() {
                        return Err(RenderError::Missing(g.chars().next().ok_or(Invalid)?, i));
                    }
                    if cache.len() < 512 {
                        cache.insert(key, (p.font, p.left, p.width, p.ascent, p.descent));
                    }
                }
                p.text = g.into();
            }
            _ => return Err(Invalid),
        }
        if p.width > width {
            return Err(Invalid);
        }
        estimate += p.width;
        word.push(p);
        let cut = estimate > 2. * width || word.len() >= 1024;
        if allowed || cut {
            long |= !allowed;
            row.word(std::mem::take(&mut word), long)?;
            estimate = 0.;
        }
        if allowed {
            row.cuts.push(row.parts.len());
            long = false;
        }
    }
    row.word(word, long)?;
    if hard || !row.parts.is_empty() || row.lines.is_empty() {
        row.end()?;
    }
    Ok(row.lines)
}

/// The line that is being filled, and those before it.
struct Row<'a> {
    lines: Vec<Line>,
    parts: Vec<Piece>,
    /// Where in `parts` the line may end.
    cuts: Vec<usize>,
    used: f32,
    width: f32,
    style: &'a Style,
    base: Level,
    fonts: &'a Fonts,
}

impl Row<'_> {
    /// Visual order can put a fractional pen position before each spot, which
    /// is then moved to a whole point. Not on a line of nothing but spots.
    fn fits(&self, more: &[Piece], width: f32) -> bool {
        let all = self.parts.iter().chain(more);
        let spots = all.clone().filter(|p| p.spot.is_some()).count();
        let only = all.count() == spots;
        self.used + width + if only { 0. } else { spots as f32 } <= self.width
    }

    fn word(&mut self, word: Vec<Piece>, long: bool) -> Result<(), RenderError> {
        // Spaces that hang over the edge need no line for nothing after them.
        if word.is_empty() {
            return Ok(());
        }
        let (inked, all) = width(self.fonts, &word)?;
        if !long && self.fits(&word, inked) {
            self.used += all;
            self.parts.extend(word);
            return Ok(());
        }
        if !long && !self.parts.is_empty() {
            self.line()?;
            // Some of the line before may still be there, if its letters
            // turned out wider together.
            return self.word(word, false);
        }
        for p in word {
            while !blank(&p)
                && !self.parts.is_empty()
                && !self.fits(std::slice::from_ref(&p), p.width)
            {
                self.line()?;
            }
            self.used += p.width;
            self.parts.push(p);
        }
        Ok(())
    }

    /// Closes the line. Letters can be wider together than one by one: then it
    /// ends earlier, and the rest begins the next one.
    fn line(&mut self) -> Result<(), RenderError> {
        let mut end = self.parts.len();
        for attempt in 0.. {
            if let Some(line) = finish(
                &self.parts[..end],
                self.width,
                self.style,
                self.base,
                self.fonts,
            )? {
                self.lines.push(line);
                break;
            }
            if end <= 1 {
                return Err(Invalid);
            }
            // By halves after a few, so that the work stays bounded, but inside a
            // word only if not even the first one fits.
            let half = end.div_ceil(2).min(end - 1);
            let last = if attempt < 3 { end - 1 } else { half };
            let mut cuts = self.cuts.iter().copied().filter(|c| (1..end).contains(c));
            let first = cuts.next();
            end = cuts
                .take_while(|c| *c <= last)
                .last()
                .or(first)
                .unwrap_or(half);
        }
        self.parts.drain(..end);
        self.cuts.retain(|c| *c > end);
        self.cuts.iter_mut().for_each(|c| *c -= end);
        self.used = width(self.fonts, &self.parts)?.1;
        Ok(())
    }

    fn end(&mut self) -> Result<(), RenderError> {
        self.line()?;
        while !self.parts.is_empty() {
            self.line()?;
        }
        Ok(())
    }
}

fn blank(p: &Piece) -> bool {
    p.spot.is_none() && p.text.trim().is_empty()
}

/// Without the spaces at the end, which may hang over the edge.
fn inked(parts: &[Piece]) -> usize {
    parts.iter().rposition(|p| !blank(p)).map_or(0, |i| i + 1)
}

/// How wide these are, without and with the spaces at the end.
fn width(fonts: &Fonts, parts: &[Piece]) -> Result<(f32, f32), RenderError> {
    let (text, spaces) = parts.split_at(inked(parts));
    let text = joined(fonts, text)?.iter().map(|p| p.width).sum::<f32>();
    Ok((text, text + spaces.iter().map(|p| p.width).sum::<f32>()))
}

/// Neighbours that look the same become one piece, shaped as a whole.
fn joined(fonts: &Fonts, parts: &[Piece]) -> Result<Vec<Piece>, RenderError> {
    let mut pieces: Vec<Piece> = vec![];
    let mut parts = parts.iter().peekable();
    while let Some(first) = parts.next() {
        let mut p = first.clone();
        let mut letters = 1;
        while p.font.is_some()
            && let Some(q) = parts.next_if(|q| {
                p.text.len() + q.text.len() <= 1024
                    && q.font == p.font
                    && q.level == p.level
                    && q.underline == p.underline
            })
        {
            p.text.push_str(&q.text);
            letters += 1;
        }
        if letters > 1 {
            let text = std::mem::take(&mut p.text);
            if !measure(fonts, &mut p, &text) {
                return Err(Invalid);
            }
            p.text = text;
        }
        pieces.push(p);
    }
    Ok(pieces)
}

/// Keeps the logical order, for the tags, and assigns the places in visual
/// order, without copying the paragraph's bidi levels for each line. `None` if
/// it is wider than the line.
fn finish(
    parts: &[Piece],
    width: f32,
    s: &Style,
    base: Level,
    fonts: &Fonts,
) -> Result<Option<Line>, RenderError> {
    let (text, spaces) = parts.split_at(inked(parts));
    let mut pieces = joined(fonts, text)?;
    let levels: Vec<_> = pieces.iter().map(|p| p.level).collect();
    let order = BidiInfo::reorder_visual(&levels);
    let mut x = 0f32;
    let mut baseline = s.size;
    let mut below = 0.35 * s.size;
    let mut snap = false;
    for i in order {
        let p = &mut pieces[i];
        if p.spot.is_some() {
            x = x.ceil();
            snap = true
        }
        p.x = x + p.left;
        x += p.width;
        baseline = baseline.max(p.ascent);
        below = below.max(p.descent);
    }
    if x > width + 0.001 {
        return Ok(None);
    }
    let mut shift = match s.align.unwrap_or(if base.is_rtl() {
        Align::Right
    } else {
        Align::Left
    }) {
        Align::Left => 0.,
        Align::Center => (width - x) / 2.,
        Align::Right => width - x,
    };
    if snap {
        shift = shift.max(0.).floor();
        baseline = baseline.ceil()
    }
    for p in &mut pieces {
        p.x += shift
    }
    // One space stays, so that a reader keeps the words of two lines apart. It
    // takes no room.
    if let (Some(space), false) = (spaces.first(), pieces.is_empty()) {
        let mut space = space.clone();
        space.level = base;
        space.underline = false;
        space.x = shift + if base.is_rtl() { -space.width } else { x };
        space.width = 0.;
        pieces.push(space);
    }
    Ok(Some(Line {
        height: baseline + below,
        baseline,
        pieces,
        picture: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrapping() {
        let fonts = Fonts::load(Some(std::path::Path::new(
            "../signxline-fonts/tests/fixtures",
        )))
        .unwrap();
        let style = Style {
            size: 11.,
            family: "serif",
            bold: false,
            align: None,
        };
        let wrap = |s: &str, w| {
            lines(
                &[FilledInline::Text {
                    text: s.into(),
                    marks: vec![],
                }],
                w,
                &style,
                &fonts,
                50_000,
            )
        };
        for (s, w, first) in [
            ("one two", 23., "one "),
            ("one-two", 23., "one-"),
            ("a two.", 24., "a "),
            ("李小龙", 23., "李小"),
            ("ééé", 7., "é"),
        ] {
            let l = wrap(s, w).unwrap();
            assert_eq!(text(&l[0]), first);
        }
        for s in ["O’Neil علي André", "علي André علي"] {
            let l = wrap(s, 200.).unwrap();
            assert!(l[0].pieces.iter().any(|p| p.dir == Direction::RightToLeft));
            assert_eq!(l[0].pieces[0].x > 80., s.starts_with('ع'));
        }
        assert!(matches!(
            wrap("🦀", 40.),
            Err(RenderError::Missing('🦀', 0))
        ));
        let spot = FilledInline::Spot {
            attrs: Spot {
                id: "ink".into(),
                role: "a".into(),
                kind: SpotKind::Sign,
                label: None,
                width: None,
                required: None,
            },
        };
        assert!(
            matches!(lines(std::slice::from_ref(&spot),139.,&style,&fonts, 50_000),Err(RenderError::SpotTooWide(id)) if id=="ink")
        );
        assert_eq!(
            lines(&[spot], 140., &style, &fonts, 50_000).unwrap()[0].baseline,
            40.
        );
        // A field without a width takes the room there is, down to 24.
        let field = |width| FilledInline::Spot {
            attrs: Spot {
                id: "qty".into(),
                role: "a".into(),
                kind: SpotKind::Number,
                label: None,
                width,
                required: None,
            },
        };
        let laid = lines(&[field(None)], 100.5, &style, &fonts, 50_000).unwrap();
        assert_eq!(laid[0].pieces[0].width, 100.);
        let laid = lines(&[field(None)], 300., &style, &fonts, 50_000).unwrap();
        assert_eq!(laid[0].pieces[0].width, 120.);
        assert!(matches!(
            lines(&[field(None)], 23., &style, &fonts, 50_000),
            Err(RenderError::SpotTooWide(id)) if id == "qty"
        ));
        // A width the source asked for is kept, or refused.
        assert!(matches!(
            lines(&[field(Some(120))], 100., &style, &fonts, 50_000),
            Err(RenderError::SpotTooWide(id)) if id == "qty"
        ));
        let marked = lines(
            &[
                FilledInline::Text {
                    text: "pre".into(),
                    marks: vec![],
                },
                FilledInline::Text {
                    text: "fix".into(),
                    marks: vec![Mark::Italic, Mark::Underline],
                },
            ],
            120.,
            &style,
            &fonts,
            50_000,
        )
        .unwrap();
        assert_eq!(marked[0].pieces.len(), 2);
        assert!(marked[0].pieces[1].underline);
        assert_ne!(marked[0].pieces[0].font, marked[0].pieces[1].font);
        let count = |n| {
            CALLS.set(0);
            let l = wrap(&"abc ".repeat(n), 65.).unwrap();
            for line in l {
                for p in line.pieces {
                    assert!(p.x + p.width <= 65.001)
                }
            }
            CALLS.get()
        };
        assert!(count(200) <= 2 * count(100) + 4);
    }

    fn text(line: &Line) -> String {
        line.pieces.iter().map(|p| p.text.as_str()).collect()
    }

    fn test_fonts() -> Fonts {
        Fonts::load(Some(std::path::Path::new(
            "../signxline-fonts/tests/fixtures",
        )))
        .unwrap()
    }

    fn style(align: Align) -> Style {
        Style {
            size: 11.,
            family: "serif",
            bold: false,
            align: Some(align),
        }
    }

    fn plain(text: &str) -> [FilledInline; 1] {
        [FilledInline::Text {
            text: text.into(),
            marks: vec![],
        }]
    }

    #[test]
    fn spaces_hang_at_the_end_of_a_line() {
        let fonts = test_fonts();
        let one = &lines(&plain("one two"), 200., &style(Align::Left), &fonts, 50_000).unwrap()[0];
        let exact = one.pieces[0].width;
        for align in [Align::Left, Align::Right] {
            // Two words fit exactly, their space is over the edge.
            let l = lines(
                &plain("one two   one two"),
                exact,
                &style(align),
                &fonts,
                50_000,
            )
            .unwrap();
            assert_eq!(l.len(), 2);
            assert_eq!(text(&l[0]), "one two ");
            assert_eq!(text(&l[1]), "one two");
            for line in &l {
                assert!(line.pieces[0].x.abs() < 0.01, "{}", line.pieces[0].x);
            }
        }
        let l = lines(&plain("one two"), 40., &style(Align::Right), &fonts, 50_000).unwrap();
        let p = &l[0].pieces[0];
        assert!((p.x + p.width - 40.).abs() < 0.01);
    }

    #[test]
    fn spaces_over_the_edge_make_no_line() {
        let fonts = test_fonts();
        let far = |rest: &[FilledInline]| {
            let start = plain(&format!("A{}", " ".repeat(100)));
            let input = [&start, rest].concat();
            let l = lines(&input, 60., &style(Align::Left), &fonts, 50_000).unwrap();
            l.iter()
                .map(|l| text(l).trim().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(far(&[]), ["A"]);
        let after = [&[FilledInline::HardBreak], plain("B").as_slice()].concat();
        assert_eq!(far(&after), ["A", "B"]);
    }

    #[test]
    fn lines_end_at_their_limit() {
        let breaks = vec![FilledInline::HardBreak; 1000];
        let end = lines(&breaks, 60., &style(Align::Left), &test_fonts(), 10);
        assert!(matches!(end, Err(RenderError::Pages)));
    }

    #[test]
    fn joined_letters_fill_the_line() {
        let fonts = test_fonts();
        // Alone each letter has its wide form.
        let words = "علي ".repeat(60);
        for width in [30u8, 41, 77, 120, 200] {
            let width = f32::from(width);
            let l = lines(&plain(&words), width, &style(Align::Right), &fonts, 50_000).unwrap();
            let word = lines(&plain("علي "), 200., &style(Align::Left), &fonts, 50_000).unwrap()[0]
                .pieces[0]
                .width;
            assert_eq!(l.iter().map(text).collect::<String>().trim(), words.trim());
            for line in &l[..l.len() - 1] {
                // The last piece is the space over the edge.
                let words = &line.pieces[..line.pieces.len() - 1];
                let left = words.iter().map(|p| p.x).fold(f32::MAX, f32::min);
                assert!(words.iter().all(|p| p.x + p.width <= width + 0.001));
                assert!(left >= -0.001 && left < word + 4., "{left} at {width}");
            }
        }
    }

    #[test]
    fn hostile_paragraphs_take_bounded_work() {
        let fonts = test_fonts();
        for part in ["a", "علي", "é", "i\u{200d}", " ", "a-"] {
            let work = |n| {
                CALLS.set(0);
                let l = lines(
                    &plain(&part.repeat(n)),
                    65.,
                    &style(Align::Left),
                    &fonts,
                    50_000,
                )
                .unwrap();
                assert!(
                    l.iter()
                        .flat_map(|l| &l.pieces)
                        .all(|p| p.x + p.width <= 65.001)
                );
                CALLS.get()
            };
            assert!(work(8000) <= 2 * work(4000) + 8, "{part:?}");
        }
    }
}
