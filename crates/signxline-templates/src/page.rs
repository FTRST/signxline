use crate::{
    RenderError::Invalid,
    line::{Line, Style, lines},
    *,
};
use krilla::tagging::{ListNumbering, TableHeaderScope, Tag, TagGroup};
use signxline_fonts::Fonts;
use std::ops::Range;

type Result<T> = std::result::Result<T, RenderError>;

pub(crate) struct Node {
    pub group: TagGroup,
    pub children: Vec<usize>,
}
pub(crate) struct Layout<'a> {
    pub fonts: &'a Fonts,
    pub nodes: Vec<Node>,
    pub bands: Vec<Band>,
    pub pages: Vec<Vec<Placement>>,
    pub w: f32,
    pub h: f32,
    pub margin: f32,
    pub style: Style,
    /// Lines that are still allowed: 500 pages of the smallest ones, in twelve
    /// columns. More can't fit, and would only take memory.
    lines: usize,
}
pub(crate) struct Placement {
    pub index: usize,
    pub y: f32,
    pub repeat: bool,
    /// The space above it, unless it is the first on its page.
    pub gap: f32,
    pub baseline: f32,
}
pub(crate) struct Run {
    pub x: f32,
    pub line: Line,
    pub tag: usize,
}

// Each band is indivisible. In a table it holds one line from each
// column that still has text. Keeps and header ranges refer to bands.
#[derive(Default)]
pub(crate) struct Band {
    pub runs: Vec<Run>,
    pub height: f32,
    pub baseline: f32,
    pub borders: Vec<f32>,
    pub top: bool,
    pub bottom: bool,
    gap: f32,
    // How many bands from this one on stay together if a page can hold them:
    // lines of a paragraph, a row, a table's header rows with the row after
    // them, and a keepTogether. Each is weaker than the next.
    keep: usize,
    row: usize,
    lead: usize,
    group: usize,
    headers: Range<usize>,
    new_page: bool,
    heading: bool,
}
impl Band {
    fn add(&mut self, r: Run) {
        let below = (self.height - self.baseline).max(r.line.height - r.line.baseline);
        self.baseline = self.baseline.max(r.line.baseline);
        self.height = self.baseline + below;
        self.runs.push(r)
    }
    fn spot(&self) -> bool {
        self.runs
            .iter()
            .any(|r| r.line.pieces.iter().any(|p| p.spot.is_some()))
    }
}
fn number(mut n: usize, style: &str) -> Result<String> {
    if n == 0 {
        return Err(Invalid);
    }
    let mut out = String::new();
    match style {
        "1" => out = n.to_string(),
        "a" | "A" => {
            while n > 0 {
                n -= 1;
                out.insert(0, (b'A' + (n % 26) as u8) as char);
                n /= 26
            }
        }
        "i" | "I" if n <= 3999 => {
            for (v, t) in [
                (1000, "M"),
                (900, "CM"),
                (500, "D"),
                (400, "CD"),
                (100, "C"),
                (90, "XC"),
                (50, "L"),
                (40, "XL"),
                (10, "X"),
                (9, "IX"),
                (5, "V"),
                (4, "IV"),
                (1, "I"),
            ] {
                while n >= v {
                    out.push_str(t);
                    n -= v
                }
            }
        }
        _ => return Err(Invalid),
    }
    if matches!(style, "a" | "i") {
        out.make_ascii_lowercase()
    }
    out.push('.');
    Ok(out)
}
#[derive(Clone, Copy)]
struct Area {
    x: f32,
    width: f32,
    depth: usize,
    header: bool,
    cell: bool,
    inside: bool,
}
// Stored documents bypass parse and can also have more inline nodes
// than the source after a multiline variable has been expanded.
fn check(body: &[FilledBlock], roles: &[Role]) -> Result<()> {
    use Block::*;
    if roles.len() > 50 || roles.iter().any(|r| r.id.len() > 64) {
        return Err(Invalid);
    }
    let mut spots = std::collections::BTreeSet::new();
    let mut blocks = 20_000usize;
    let mut bytes = 2 * 1024 * 1024usize;
    let mut inlines = 100_000usize;
    let mut stack = vec![(body, 1)];
    while let Some((children, depth)) = stack.pop() {
        if depth > 32 {
            return Err(Invalid);
        }
        blocks = blocks.checked_sub(children.len()).ok_or(Invalid)?;
        for b in children {
            match b {
                Heading { content, .. } | Paragraph { content, .. } => {
                    inlines = inlines.checked_sub(content.len()).ok_or(Invalid)?;
                    for inline in content {
                        match inline {
                            FilledInline::Text { text, .. } => {
                                bytes = bytes.checked_sub(text.len()).ok_or(Invalid)?
                            }
                            FilledInline::Spot { attrs } => {
                                if spots.len() >= 1000
                                    || attrs.id.is_empty()
                                    || attrs.id.len() > 64
                                    || !spots.insert(&attrs.id)
                                    || !roles.iter().any(|r| r.id == attrs.role)
                                    || attrs.label.as_ref().is_some_and(|s| {
                                        s.chars().count() > 200 || !parse::safe(s, false)
                                    })
                                {
                                    return Err(Invalid);
                                }
                            }
                            FilledInline::HardBreak => (),
                        }
                    }
                }
                BulletList { content }
                | OrderedList { content, .. }
                | ListItem { content }
                | KeepTogether { content }
                | Table { content }
                | TableRow { content }
                | TableCell { content, .. }
                | TableHeader { content, .. } => stack.push((content, depth + 1)),
                PageBreak | HorizontalRule => (),
            }
        }
    }
    Ok(())
}

impl<'a> Layout<'a> {
    pub fn build(
        body: &[FilledBlock],
        page: &Page,
        roles: &[Role],
        fonts: &'a Fonts,
    ) -> Result<Self> {
        check(body, roles)?;
        if !(36.0..=144.).contains(&page.margin)
            || !(8.0..=16.).contains(&page.font_size)
            || body.is_empty()
        {
            return Err(Invalid);
        }
        let (w, h) = match page.size {
            PageSize::A4 => (595., 842.),
            PageSize::Letter => (612., 792.),
        };
        let margin = page.margin.ceil() as f32;
        let style = Style {
            size: page.font_size as f32,
            family: match page.font {
                Font::Sans => "sans",
                Font::Serif => "serif",
            },
            bold: false,
            align: None,
        };
        let mut l = Self {
            fonts,
            nodes: vec![Node {
                group: TagGroup::new(Tag::Div),
                children: vec![],
            }],
            bands: vec![],
            pages: vec![],
            w,
            h,
            margin,
            style,
            lines: 500 * 72 * 12,
        };
        let area = Area {
            x: margin,
            width: w - 2. * margin,
            depth: 0,
            header: false,
            cell: false,
            inside: false,
        };
        l.bands = l.blocks(body, area, 0)?;
        l.paginate()?;
        Ok(l)
    }
    fn node(&mut self, parent: usize, group: TagGroup) -> usize {
        let id = self.nodes.len();
        self.nodes[parent].children.push(id);
        self.nodes.push(Node {
            group,
            children: vec![],
        });
        id
    }
    fn blocks(&mut self, body: &[FilledBlock], a: Area, parent: usize) -> Result<Vec<Band>> {
        use Block::*;
        let mut out = Vec::<Band>::new();
        let size = self.style.size;
        let mut gap = 0.;
        if body.is_empty() || a.width <= 0. || a.depth > 6 {
            return Err(Invalid);
        }
        for b in body {
            let start = out.len();
            let mut after = size * 0.6;
            match b {
                PageBreak if !a.inside => out.push(Band {
                    new_page: true,
                    ..Default::default()
                }),
                HorizontalRule if !a.cell && a.depth == 0 => out.push(Band {
                    height: 0.5,
                    borders: vec![a.x, a.x + a.width],
                    top: true,
                    ..Default::default()
                }),
                KeepTogether { content } if !a.inside => {
                    out.extend(self.blocks(content, Area { inside: true, ..a }, parent)?);
                    for band in &mut out[start..] {
                        if !band.headers.is_empty() {
                            band.headers = band.headers.start + start..band.headers.end + start;
                        }
                    }
                    out[start].group = out.len() - start;
                }
                Paragraph { content, .. } | Heading { content, .. } => {
                    let (group, style, heading) = match b {
                        Heading { attrs, .. } if !a.cell && a.depth == 0 => {
                            let factor = match attrs.level {
                                1 => 1.6,
                                2 => 1.3,
                                3 => 1.1,
                                _ => return Err(Invalid),
                            };
                            gap += size * 1.2;
                            after = size * 0.4;
                            (
                                TagGroup::new(Tag::Hn(
                                    u16::from(attrs.level).try_into().map_err(|_| Invalid)?,
                                    None,
                                )),
                                Style {
                                    size: size * factor,
                                    bold: true,
                                    align: attrs.text_align,
                                    ..self.style
                                },
                                true,
                            )
                        }
                        Paragraph { attrs, .. } => (
                            TagGroup::new(Tag::P),
                            Style {
                                bold: a.header,
                                align: attrs.text_align,
                                ..self.style
                            },
                            false,
                        ),
                        _ => return Err(Invalid),
                    };
                    let tag = self.node(parent, group);
                    let ls = lines(content, a.width, &style, self.fonts, self.lines)?;
                    let n = ls.len();
                    self.lines = self.lines.checked_sub(n).ok_or(RenderError::Pages)?;
                    for (i, line) in ls.into_iter().enumerate() {
                        let mut band = Band::default();
                        band.add(Run { x: a.x, line, tag });
                        if n >= 4 && (i == 0 || i == n - 2) {
                            band.keep = 2
                        }
                        out.push(band);
                    }
                    if heading {
                        out[start].heading = true;
                        out[start].keep = n
                    }
                }
                BulletList { content } | OrderedList { content, .. }
                    if !content.is_empty() && a.depth < 6 =>
                {
                    let (start_num, kind) = match b {
                        OrderedList { attrs, .. } => (
                            attrs.start.unwrap_or(1) as usize,
                            attrs.style.as_deref().unwrap_or("1"),
                        ),
                        _ => (1, "bullet"),
                    };
                    let numbering = match kind {
                        "1" => ListNumbering::Decimal,
                        "a" => ListNumbering::LowerAlpha,
                        "A" => ListNumbering::UpperAlpha,
                        "i" => ListNumbering::LowerRoman,
                        "I" => ListNumbering::UpperRoman,
                        _ => ListNumbering::Disc,
                    };
                    let list = self.node(parent, TagGroup::new(Tag::L(numbering)));
                    for (i, item) in content.iter().enumerate() {
                        let ListItem { content } = item else {
                            return Err(Invalid);
                        };
                        if !matches!(content.first(), Some(Paragraph { .. })) {
                            return Err(Invalid);
                        }
                        let li = self.node(list, TagGroup::new(Tag::LI));
                        let label = self.node(li, TagGroup::new(Tag::Lbl));
                        let body = self.node(li, TagGroup::new(Tag::LBody));
                        let marker = if kind == "bullet" {
                            ["•", "◦", "▪"][a.depth % 3].into()
                        } else {
                            number(start_num + i, kind)?
                        };
                        let inline = FilledInline::Text {
                            text: marker,
                            marks: vec![],
                        };
                        let mut style = Style {
                            bold: a.header,
                            align: Some(Align::Right),
                            ..self.style
                        };
                        let mut marker = lines(
                            std::slice::from_ref(&inline),
                            a.width,
                            &style,
                            self.fonts,
                            50,
                        )?;
                        let length = marker
                            .iter()
                            .flat_map(|l| &l.pieces)
                            .map(|p| p.width)
                            .sum::<f32>();
                        // Keep the marker inside its indent, including long Roman numerals.
                        style.size *= (17.99 / length).min(1.);
                        marker = lines(&[inline], 18., &style, self.fonts, 50)?;
                        if marker.len() != 1 {
                            return Err(Invalid);
                        }
                        let mut bands = self.blocks(
                            content,
                            Area {
                                x: a.x + 24.,
                                width: a.width - 24.,
                                depth: a.depth + 1,
                                inside: true,
                                ..a
                            },
                            body,
                        )?;
                        bands[0].add(Run {
                            x: a.x,
                            line: marker.pop().ok_or(Invalid)?,
                            tag: label,
                        });
                        if i > 0 {
                            bands[0].gap = size * 0.3
                        }
                        out.extend(bands);
                    }
                }
                Table { content } if !a.cell && a.depth == 0 => {
                    let table = self.node(parent, TagGroup::new(Tag::Table));
                    self.table(content, a, table, &mut out)?;
                }
                _ => return Err(Invalid),
            }
            out[start].gap += gap;
            gap = after;
        }
        Ok(out)
    }
    fn table(
        &mut self,
        rows: &[FilledBlock],
        a: Area,
        table: usize,
        out: &mut Vec<Band>,
    ) -> Result<()> {
        use Block::*;
        // The first column of each cell of a row, and the column after the
        // last; a merged cell spans the columns between.
        let starts = |content: &[FilledBlock]| -> Result<Vec<usize>> {
            let mut at = vec![0];
            for c in content {
                let (TableCell { attrs, .. } | TableHeader { attrs, .. }) = c else {
                    return Err(Invalid);
                };
                let span = usize::from(attrs.colspan);
                if span == 0 {
                    return Err(Invalid);
                }
                at.push(at.last().copied().unwrap_or(0) + span)
            }
            Ok(at)
        };
        let Some(TableRow { content: first }) = rows.first() else {
            return Err(Invalid);
        };
        let columns = starts(first)?.last().copied().unwrap_or(0);
        if !(1..=12).contains(&columns) {
            return Err(Invalid);
        }
        let mut weights = vec![None; columns];
        let mut spans = Vec::with_capacity(rows.len());
        for row in rows {
            let TableRow { content } = row else {
                return Err(Invalid);
            };
            let at = starts(content)?;
            if at.last() != Some(&columns) {
                return Err(Invalid);
            }
            for (c, s) in content.iter().zip(at.windows(2)) {
                let (TableCell { attrs, .. } | TableHeader { attrs, .. }) = c else {
                    return Err(Invalid);
                };
                if let Some(widths) = &attrs.colwidth {
                    if widths.len() != s[1] - s[0] {
                        return Err(Invalid);
                    }
                    for (&v, w) in widths.iter().zip(&mut weights[s[0]..s[1]]) {
                        if v == 0 || w.replace(v).is_some_and(|old| old != v) {
                            return Err(Invalid);
                        }
                    }
                }
            }
            spans.push(at)
        }
        let total: f64 = weights.iter().map(|w| f64::from(w.unwrap_or(1))).sum();
        let mut edges = vec![a.x];
        let mut sum = 0.;
        for w in weights {
            sum += f64::from(w.unwrap_or(1));
            edges.push(a.x + (sum / total * f64::from(a.width)).round() as f32)
        }
        let start = out.len();
        let mut head = true;
        let mut end = start;
        for (row, at_columns) in rows.iter().zip(&spans) {
            let TableRow { content } = row else {
                return Err(Invalid);
            };
            head &= content.iter().all(|c| matches!(c, TableHeader { .. }));
            let tr = self.node(table, TagGroup::new(Tag::TR));
            let at = out.len();
            // A merged cell has no rule inside it.
            let row_edges: Vec<f32> = at_columns.iter().map(|&c| edges[c]).collect();
            for (column, (cell, e)) in content.iter().zip(row_edges.windows(2)).enumerate() {
                // A merged cell tells a screen reader how many columns it takes.
                let span = |c: &crate::Cell| {
                    std::num::NonZeroU32::new(u32::from(c.colspan)).filter(|n| n.get() != 1)
                };
                let (group, content, header) = match cell {
                    TableHeader { content, attrs } => (
                        // Below the header rows, one at the start names its row.
                        TagGroup::new(
                            Tag::TH(if head || column > 0 {
                                TableHeaderScope::Column
                            } else {
                                TableHeaderScope::Row
                            })
                            .with_col_span(span(attrs)),
                        ),
                        content,
                        true,
                    ),
                    TableCell { content, attrs } => (
                        TagGroup::new(Tag::TD.with_col_span(span(attrs))),
                        content,
                        false,
                    ),
                    _ => return Err(Invalid),
                };
                let tag = self.node(tr, group);
                let bands = self.blocks(
                    content,
                    Area {
                        x: e[0] + 4.,
                        width: e[1] - e[0] - 8.,
                        cell: true,
                        inside: true,
                        header,
                        ..a
                    },
                    tag,
                )?;
                for (i, band) in bands.into_iter().enumerate() {
                    if head && band.spot() {
                        return Err(Invalid);
                    }
                    if out.len() == at + i {
                        out.push(Band {
                            borders: row_edges.clone(),
                            ..Default::default()
                        })
                    }
                    let dest = &mut out[at + i];
                    dest.keep = dest.keep.max(band.keep);
                    dest.gap = dest.gap.max(band.gap);
                    for r in band.runs {
                        dest.add(r)
                    }
                }
            }
            out[at].top = true;
            out[at].height += 4.;
            out[at].baseline += 4.;
            let last = out.last_mut().ok_or(Invalid)?;
            last.bottom = true;
            last.height += 4.;
            out[at].row = out.len() - at;
            if head {
                end = out.len()
            } else {
                for band in &mut out[at..] {
                    band.headers = start..end
                }
            }
        }
        if end > start {
            out[start].lead = end - start + out.get(end).map_or(0, |b| b.row)
        }
        Ok(())
    }
    fn paginate(&mut self) -> Result<()> {
        // Sums of many heights aren't exact.
        let limit = f64::from(self.h - 2. * self.margin) + 0.01;
        // Prefix heights make each lookahead constant work, even for
        // a long table with a multi-row header.
        let mut heights = vec![0f64];
        for b in &mut self.bands {
            if b.spot() {
                b.height += 1.
            }
            heights.push(heights.last().copied().unwrap_or_default() + f64::from(b.height + b.gap));
        }
        let bands = &self.bands;
        // From the top of the first to the bottom of the last.
        let height =
            |r: Range<usize>| heights[r.end] - heights[r.start] - f64::from(bands[r.start].gap);
        // How far each band reaches that has to be on its page: the strongest rule
        // that an empty page can satisfy, with all that the bands inside take along
        // if that fits too. From the end, so that those are known.
        let mut stay = vec![0; bands.len()];
        for (i, b) in bands.iter().enumerate().rev() {
            let fits = |end: &usize| height(i..*end) <= limit;
            // A heading takes two lines, but none that will move on without it.
            let mut lines = i + 1;
            if b.heading {
                let first = i + b.keep;
                lines = first;
                while lines < first + 2
                    && let Some(next) = bands.get(lines)
                    && !next.new_page
                    && fits(&stay[lines])
                {
                    lines = stay[lines]
                }
            }
            stay[i] = [b.group, b.lead, b.row, b.keep.max(1)]
                .into_iter()
                .filter(|n| *n > 0)
                .flat_map(|n| {
                    let inside = stay[i + 1..i + n].iter().copied().max();
                    [inside.unwrap_or(0).max(lines).max(i + n), i + n]
                })
                .find(fits)
                .unwrap_or(i + 1);
        }
        // Whether a row has the table's header above it on a new page. That is one
        // answer for all pages of a row: not if a part of it would have no room
        // left, and not if the header takes most of the page.
        let mut repeats = vec![false; bands.len()];
        for (i, b) in bands.iter().enumerate() {
            if b.row == 0 || b.headers.is_empty() {
                continue;
            }
            let row = i..i + b.row;
            let need = |j: usize| height(j..stay[j]) + f64::from(bands[j].gap);
            let most = if stay[i] >= row.end {
                need(i)
            } else {
                row.clone().map(need).fold(0., f64::max)
            };
            let header = height(b.headers.clone());
            repeats[row].fill(header <= limit / 2. && header + most <= limit);
        }
        let mut pages = vec![];
        let mut page = vec![];
        let mut protected_until = 0;
        let mut used = 0f64;
        let top = self.margin;
        for (i, b) in bands.iter().enumerate() {
            let need = height(i..if i < protected_until { i + 1 } else { stay[i] });
            protected_until = protected_until.max(stay[i]);
            if b.new_page || (!page.is_empty() && used + f64::from(b.gap) + need > limit) {
                pages.push(std::mem::take(&mut page));
                used = 0.;
                if pages.len() >= 500 {
                    return Err(RenderError::Pages);
                }
                if b.new_page {
                    continue;
                }
                if repeats[i] {
                    for index in b.headers.clone() {
                        let h = &bands[index];
                        let gap = if page.is_empty() { 0. } else { h.gap };
                        used += f64::from(gap);
                        page.push(Placement {
                            index,
                            y: top + used as f32,
                            repeat: true,
                            gap,
                            baseline: top + used as f32 + h.baseline,
                        });
                        used += f64::from(h.height);
                    }
                }
            }
            let gap = if page.is_empty() { 0. } else { b.gap };
            used += f64::from(gap);
            if used + f64::from(b.height) > limit {
                return Err(Invalid);
            }
            let y = top + used as f32;
            page.push(Placement {
                index: i,
                y,
                repeat: false,
                gap,
                baseline: if b.spot() {
                    (y + b.baseline).ceil()
                } else {
                    y + b.baseline
                },
            });
            used += f64::from(b.height);
        }
        pages.push(page);
        self.pages = pages;
        Ok(())
    }
}
