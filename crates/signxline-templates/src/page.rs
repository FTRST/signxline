use crate::{
    RenderError::Invalid,
    line::{Line, LinePicture, Style, lines},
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
    /// The pictures, in the order they are laid out (#116).
    pub pictures: Vec<krilla::image::Image>,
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
    // Where the top or bottom rule stops: a cell spanning rows passes there.
    pub top_gaps: Vec<(f32, f32)>,
    pub bottom_gaps: Vec<(f32, f32)>,
    // A band of a table: its cell rules are drawn even where it has no text.
    pub cells: bool,
    gap: f32,
    // How many bands from this one on stay together if a page can hold them:
    // lines of a paragraph, a row, a table's header rows with the row after
    // them, and a keepTogether. Each is weaker than the next.
    keep: usize,
    row: usize,
    // The rows from this band on are joined by a cell spanning them: they
    // are never split between pages.
    whole: bool,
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
/// A picture's size on the page: the size asked for, made smaller, keeping
/// its ratio, to fit `width` and `height`.
pub(crate) fn fit(f: &Figure, width: f32, height: f32) -> (f32, f32) {
    let (w, h) = (f.width as f32, f.height as f32);
    let scale = (width / w).min(height / h).min(1.);
    (w * scale, h * scale)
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
    let mut pictures = picture::MAX_PICTURES;
    let mut kept = picture::MAX_KEPT.div_ceil(3) * 4;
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
                Image { attrs } => {
                    pictures = pictures.checked_sub(1).ok_or(Invalid)?;
                    kept = kept.checked_sub(attrs.data.len()).ok_or(Invalid)?;
                    let side = 1..=picture::MAX_SIDE;
                    if !side.contains(&attrs.pixel_width)
                        || !side.contains(&attrs.pixel_height)
                        || !(1..=10_000).contains(&attrs.width)
                        || !(1..=10_000).contains(&attrs.height)
                        || attrs.alt.as_ref().is_some_and(|s| {
                            s.is_empty() || s.chars().count() > 200 || !parse::safe(s, false)
                        })
                    {
                        return Err(Invalid);
                    }
                }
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
            pictures: vec![],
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
                        if !matches!(content.first(), Some(Paragraph { .. } | Image { .. })) {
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
                Image { attrs } => {
                    // A cell adds its space above and below.
                    let space = if a.cell { 8. } else { 0. };
                    let (width, height) = fit(attrs, a.width, self.h - 2. * self.margin - space);
                    let tag = match &attrs.alt {
                        Some(alt) => {
                            self.node(parent, TagGroup::new(Tag::Figure(Some(alt.clone()))))
                        }
                        None => parent,
                    };
                    let bytes = base64::Engine::decode(
                        &base64::engine::general_purpose::STANDARD,
                        &attrs.data,
                    )
                    .map_err(|_| Invalid)?;
                    let data = std::sync::Arc::new(bytes).into();
                    // PDF/A doesn't allow a picture to be smoothed.
                    let image = match attrs.format {
                        PictureFormat::Png => krilla::image::Image::from_png(data, false),
                        PictureFormat::Jpeg => krilla::image::Image::from_jpeg(data, false),
                    }
                    .map_err(|_| Invalid)?;
                    if image.size() != (attrs.pixel_width, attrs.pixel_height) {
                        return Err(Invalid);
                    }
                    self.pictures.push(image);
                    let mut band = Band::default();
                    band.add(Run {
                        x: a.x,
                        line: Line {
                            height,
                            baseline: height,
                            pieces: vec![],
                            picture: Some(LinePicture {
                                index: self.pictures.len() - 1,
                                width,
                                decorative: attrs.alt.is_none(),
                            }),
                        },
                        tag,
                    });
                    out.push(band);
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
        // A cell placed on the grid: its first row and column, and how
        // many of each it spans.
        struct Placed<'b> {
            row: usize,
            column: usize,
            across: usize,
            down: usize,
            header: bool,
            attrs: &'b crate::Cell,
            content: &'b [FilledBlock],
        }
        let mut cells: Vec<Placed> = vec![];
        // The cell that covers each column of each row.
        let mut owner: Vec<Vec<usize>> = Vec::with_capacity(rows.len());
        let mut columns = 0;
        // How many more rows each column stays covered from above.
        let mut coming: Vec<usize> = vec![];
        for (r, row) in rows.iter().enumerate() {
            let TableRow { content } = row else {
                return Err(Invalid);
            };
            if r == 0 {
                for c in content {
                    let (TableCell { attrs, .. } | TableHeader { attrs, .. }) = c else {
                        return Err(Invalid);
                    };
                    columns += usize::from(attrs.colspan)
                }
                if !(1..=12).contains(&columns) {
                    return Err(Invalid);
                }
                coming = vec![0; columns];
            }
            let mut mine: Vec<Option<usize>> = (0..columns)
                .map(|c| (coming[c] > 0).then(|| owner[r - 1][c]))
                .collect();
            let mut at = 0;
            for c in content {
                let (header, attrs, content) = match c {
                    TableCell { attrs, content } => (false, attrs, content),
                    TableHeader { attrs, content } => (true, attrs, content),
                    _ => return Err(Invalid),
                };
                let (across, down) = (usize::from(attrs.colspan), usize::from(attrs.rowspan));
                if across == 0 || down == 0 || r + down > rows.len() {
                    return Err(Invalid);
                }
                // The next column no cell from above covers.
                while at < columns && mine[at].is_some() {
                    at += 1
                }
                if at + across > columns || mine[at..at + across].iter().any(Option::is_some) {
                    return Err(Invalid);
                }
                for m in &mut mine[at..at + across] {
                    *m = Some(cells.len())
                }
                for k in &mut coming[at..at + across] {
                    *k = down
                }
                cells.push(Placed {
                    row: r,
                    column: at,
                    across,
                    down,
                    header,
                    attrs,
                    content,
                });
                at += across
            }
            // A hole in the row is refused: a browser would move cells into it.
            let Some(mine) = mine.into_iter().collect::<Option<Vec<_>>>() else {
                return Err(Invalid);
            };
            owner.push(mine);
            for k in &mut coming {
                *k = k.saturating_sub(1)
            }
        }
        if owner.is_empty() {
            return Err(Invalid);
        }
        let mut weights = vec![None; columns];
        for cell in &cells {
            if let Some(widths) = &cell.attrs.colwidth {
                if widths.len() != cell.across {
                    return Err(Invalid);
                }
                let spanned = &mut weights[cell.column..cell.column + cell.across];
                for (&v, w) in widths.iter().zip(spanned) {
                    if v == 0 || w.replace(v).is_some_and(|old| old != v) {
                        return Err(Invalid);
                    }
                }
            }
        }
        let total: f64 = weights.iter().map(|w| f64::from(w.unwrap_or(1))).sum();
        let mut edges = vec![a.x];
        let mut sum = 0.;
        for w in weights {
            sum += f64::from(w.unwrap_or(1));
            edges.push(a.x + (sum / total * f64::from(a.width)).round() as f32)
        }
        // The rules of each row: a merged cell has none inside it.
        let row_edges: Vec<Vec<f32>> = owner
            .iter()
            .map(|o| {
                let mut e = vec![edges[0]];
                for c in 1..columns {
                    if o[c] != o[c - 1] {
                        e.push(edges[c])
                    }
                }
                e.push(edges[columns]);
                e
            })
            .collect();
        // Where a cell passes a row's top or bottom, in x.
        let gaps = |r: usize, passes: &dyn Fn(&Placed) -> bool| {
            let mut out: Vec<(f32, f32)> = vec![];
            for c in 0..columns {
                if passes(&cells[owner[r][c]]) {
                    match out.last_mut() {
                        Some(last) if last.1 == edges[c] => last.1 = edges[c + 1],
                        _ => out.push((edges[c], edges[c + 1])),
                    }
                }
            }
            out
        };
        let start = out.len();
        let mut head = true;
        let mut end = start;
        let mut first = 0;
        while first < rows.len() {
            // Rows joined by cells spanning them are laid out together.
            let mut last = first + 1;
            let mut r = first;
            while r < last {
                for cell in cells.iter().filter(|c| c.row == r) {
                    last = last.max(r + cell.down)
                }
                r += 1
            }
            let group = first..last;
            let members: Vec<usize> = (0..cells.len())
                .filter(|&i| group.contains(&cells[i].row))
                .collect();
            head &= members.iter().all(|&i| cells[i].header);
            // Each cell's tag, in reading order under its row's.
            let mut tags = vec![0; cells.len()];
            for r in group.clone() {
                let tr = self.node(table, TagGroup::new(Tag::TR));
                for &i in members.iter().filter(|&&i| cells[i].row == r) {
                    let cell = &cells[i];
                    let span = |n: usize| {
                        u32::try_from(n)
                            .ok()
                            .and_then(std::num::NonZeroU32::new)
                            .filter(|n| n.get() != 1)
                    };
                    let tag: krilla::tagging::TagKind = if cell.header {
                        // Below the header rows, one at the start names its row.
                        Tag::TH(if head || cell.column > 0 {
                            TableHeaderScope::Column
                        } else {
                            TableHeaderScope::Row
                        })
                        .with_col_span(span(cell.across))
                        .with_row_span(span(cell.down))
                        .into()
                    } else {
                        Tag::TD
                            .with_col_span(span(cell.across))
                            .with_row_span(span(cell.down))
                            .into()
                    };
                    tags[i] = self.node(tr, TagGroup::new(tag));
                }
            }
            // The bands of each row of the group, cells of one row first.
            let mut laid: Vec<Vec<Band>> = group.clone().map(|_| vec![]).collect();
            let mut spanning: Vec<(usize, Vec<Band>)> = vec![];
            for &i in &members {
                let cell = &cells[i];
                let bands = self.blocks(
                    cell.content,
                    Area {
                        x: edges[cell.column] + 4.,
                        width: edges[cell.column + cell.across] - edges[cell.column] - 8.,
                        cell: true,
                        inside: true,
                        header: cell.header,
                        ..a
                    },
                    tags[i],
                )?;
                if head && bands.iter().any(Band::spot) {
                    return Err(Invalid);
                }
                if cell.down == 1 {
                    merge(&mut laid[cell.row - first], 0, bands, &row_edges[cell.row])
                } else {
                    spanning.push((i, bands))
                }
            }
            // A cell spanning rows that needs more lines than they have adds
            // them to its last row. Those that end first go first, so a cell
            // ending later sees them.
            spanning.sort_by_key(|(i, _)| cells[*i].row + cells[*i].down);
            for (i, bands) in &spanning {
                let cell = &cells[*i];
                let (from, to) = (cell.row - first, cell.row + cell.down - first);
                let have: usize = laid[from..to].iter().map(Vec::len).sum();
                let last_row = cell.row + cell.down - 1;
                for _ in have..bands.len() {
                    laid[to - 1].push(Band {
                        borders: row_edges[last_row].clone(),
                        ..Default::default()
                    })
                }
            }
            for (r, bands) in laid.iter_mut().enumerate() {
                if bands.is_empty() {
                    bands.push(Band {
                        borders: row_edges[first + r].clone(),
                        ..Default::default()
                    })
                }
            }
            let group_at = out.len();
            let mut row_at = vec![];
            for bands in laid {
                row_at.push(out.len());
                out.extend(bands)
            }
            for (i, bands) in spanning {
                let at = row_at[cells[i].row - first];
                for (j, band) in bands.into_iter().enumerate() {
                    let dest = &mut out[at + j];
                    dest.keep = dest.keep.max(band.keep);
                    dest.gap = dest.gap.max(band.gap);
                    for run in band.runs {
                        dest.add(run)
                    }
                }
            }
            row_at.push(out.len());
            for (k, r) in group.clone().enumerate() {
                let (at, stop) = (row_at[k], row_at[k + 1]);
                for band in &mut out[at..stop] {
                    band.cells = true
                }
                out[at].top = true;
                out[at].top_gaps = gaps(r, &|c| c.row < r);
                out[at].height += 4.;
                out[at].baseline += 4.;
                let bottom = &mut out[stop - 1];
                bottom.bottom = true;
                bottom.bottom_gaps = gaps(r, &|c| c.row + c.down > r + 1);
                bottom.height += 4.;
            }
            out[group_at].row = out.len() - group_at;
            out[group_at].whole = group.len() > 1;
            if head {
                end = out.len()
            } else {
                for band in &mut out[group_at..] {
                    band.headers = start..end
                }
            }
            first = last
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
        // Rows joined by a cell spanning them are never split: a group
        // taller than a page can't be laid out.
        for (i, b) in bands.iter().enumerate() {
            if b.whole && height(i..i + b.row) > limit {
                return Err(Invalid);
            }
        }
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

/// Lays a cell's bands over a row's from `at` on, adding bands as needed.
fn merge(row: &mut Vec<Band>, at: usize, bands: Vec<Band>, borders: &[f32]) {
    for (i, band) in bands.into_iter().enumerate() {
        if row.len() == at + i {
            row.push(Band {
                borders: borders.to_vec(),
                ..Default::default()
            })
        }
        let dest = &mut row[at + i];
        dest.keep = dest.keep.max(band.keep);
        dest.gap = dest.gap.max(band.gap);
        for r in band.runs {
            dest.add(r)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cell, FilledInline};

    fn cell(t: &str, rowspan: u16) -> FilledBlock {
        Block::TableCell {
            attrs: Cell {
                rowspan,
                ..Default::default()
            },
            content: vec![Block::Paragraph {
                attrs: Default::default(),
                content: vec![FilledInline::Text {
                    text: t.into(),
                    marks: Default::default(),
                }],
            }],
        }
    }

    #[test]
    fn rules_stop_where_a_cell_spans_rows() {
        // | A | B |
        // |   | C |
        let body = vec![Block::Table {
            content: vec![
                Block::TableRow {
                    content: vec![cell("A", 2), cell("B", 1)],
                },
                Block::TableRow {
                    content: vec![cell("C", 1)],
                },
            ],
        }];
        let fonts = Fonts::load(Some(std::path::Path::new(
            "../signxline-fonts/tests/fixtures",
        )))
        .unwrap();
        let page = crate::Page {
            size: crate::PageSize::Letter,
            margin: 72.,
            font: Default::default(),
            font_size: 10.,
        };
        let l = Layout::build(&body, &page, &[], &fonts).unwrap();
        let (x, end) = (72., l.w - 72.);
        let mid = ((x + end) / 2.).round();
        let [first, second] = &l.bands[..] else {
            panic!("{} bands", l.bands.len())
        };
        // Both rows have the rule between the columns.
        assert_eq!(first.borders, vec![x, mid, end]);
        assert_eq!(second.borders, vec![x, mid, end]);
        // Between the rows, the rule stops at A.
        assert!(first.top && first.top_gaps.is_empty());
        assert_eq!(
            (first.bottom, &first.bottom_gaps[..]),
            (true, &[(x, mid)][..])
        );
        assert_eq!((second.top, &second.top_gaps[..]), (true, &[(x, mid)][..]));
        assert!(second.bottom && second.bottom_gaps.is_empty());
        // The two rows are one unit for pages.
        assert_eq!((first.row, first.whole, second.row), (2, true, 0));
    }
}
