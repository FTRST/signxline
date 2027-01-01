use crate::{
    RenderError::Invalid,
    line::{Piece, Style, lines},
    page::{Layout, Node},
    *,
};
use krilla::{
    Document, SerializeSettings,
    color::rgb,
    configure::{Archival, ConfigurationBuilder},
    geom::{PathBuilder, Point, Rect, Size, Transform},
    metadata::{DateTime, Metadata},
    page::PageSettings,
    paint::Fill,
    surface::Surface,
    tagging::{Artifact, ArtifactType, ContentTag, TagGroup, TagTree},
    text::Font,
};
use signxline_core::layout::FontId;
use signxline_fonts::Fonts;
use std::{collections::HashMap, sync::Arc};
use time::OffsetDateTime;
type Result<T> = std::result::Result<T, RenderError>;

pub struct Rendered {
    pub pdf: Vec<u8>,
    pub pages: u32,
    pub spots: Vec<PlacedSpot>,
}
impl std::fmt::Debug for Rendered {
    /// Nothing of what the contract says.
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.debug_struct("Rendered")
            .field("bytes", &self.pdf.len())
            .field("pages", &self.pages)
            .field("spots", &self.spots.len())
            .finish()
    }
}
/// Whole points from the top left of the page, with pages numbered from one.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlacedSpot {
    pub id: String,
    pub role: String,
    pub kind: SpotKind,
    pub label: Option<String>,
    pub required: bool,
    pub page: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}
/// Lay out the resolved contract and return the matching signing rectangles.
pub fn render(filled: &Filled, fonts: &Fonts, made_at: OffsetDateTime) -> Result<Rendered> {
    let layout = Layout::build(&filled.body, &filled.page, &filled.roles, fonts)?;
    write(
        layout,
        &filled.title,
        &filled.language,
        &filled.footer,
        made_at,
        false,
    )
}
/// Draw a watermarked preview with labelled boxes and no usable tabs.
pub fn render_draft(draft: &Draft, fonts: &Fonts, made_at: OffsetDateTime) -> Result<Vec<u8>> {
    let layout = Layout::build(&draft.body, &draft.page, &draft.roles, fonts)?;
    Ok(write(
        layout,
        &draft.title,
        &draft.language,
        &draft.footer,
        made_at,
        true,
    )?
    .pdf)
}
fn artifact(s: &mut Surface, kind: ArtifactType) {
    s.start_tagged(ContentTag::Artifact(Artifact::with_kind(kind)));
}
fn rule(s: &mut Surface, x: f32, y: f32, w: f32, h: f32) -> Result<()> {
    let mut path = PathBuilder::new();
    path.push_rect(Rect::from_xywh(x, y, w, h).ok_or(Invalid)?);
    artifact(s, ArtifactType::Layout);
    s.draw_path(&path.finish().ok_or(Invalid)?);
    s.end_tagged();
    Ok(())
}
struct Writer<'a> {
    fonts: &'a Fonts,
    loaded: HashMap<FontId, Font>,
    style: Style,
    spots: Vec<PlacedSpot>,
}
impl Writer<'_> {
    fn glyphs(&mut self, s: &mut Surface, p: &Piece, x: f32, y: f32) -> Result<()> {
        let id = p.font.ok_or(Invalid)?;
        let glyphs = self.fonts.shape(&id, &p.text, p.dir).ok_or(Invalid)?;
        let font = match self.loaded.entry(id) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(
                Font::new(Arc::new(self.fonts.bytes(&id).to_vec()).into(), id.index)
                    .ok_or(Invalid)?,
            ),
        };
        s.draw_glyphs(
            Point::from_xy(x, y),
            &glyphs,
            font.clone(),
            &p.text,
            p.size,
            false,
        );
        Ok(())
    }
    fn caption(
        &mut self,
        s: &mut Surface,
        text: String,
        rect: [f32; 4],
        size: f32,
        kind: ArtifactType,
    ) -> Result<()> {
        let [x, y, width, height] = rect;
        let mut style = Style {
            size,
            align: Some(Align::Center),
            ..self.style
        };
        let input = [FilledInline::Text {
            text,
            marks: vec![],
        }];
        let mut ls = lines(&input, width, &style, self.fonts, 50_000)?;
        let total = ls.iter().map(|l| l.height).sum::<f32>();
        if total > height {
            style.size *= height / total;
            ls = lines(&input, width, &style, self.fonts, 50_000)?;
        }
        artifact(s, kind);
        let mut top = y;
        for l in ls {
            for p in &l.pieces {
                self.glyphs(s, p, x + p.x, top + l.baseline)?
            }
            top += l.height;
        }
        s.end_tagged();
        Ok(())
    }
    fn spot(&mut self, s: &mut Surface, spot: PlacedSpot, draft: bool) -> Result<()> {
        let (x, y, w, h) = (
            spot.x as f32,
            spot.y as f32,
            spot.width as f32,
            spot.height as f32,
        );
        // A checkbox and a radio are their box, and a note is read-only: none
        // is a line to write on.
        if !matches!(
            spot.kind,
            SpotKind::Checkbox | SpotKind::Note | SpotKind::Radio
        ) {
            rule(s, x, y + h + 1.75, w, 0.5)?
        }
        if draft {
            for dy in [0., h - 0.5] {
                rule(s, x, y + dy, w, 0.5)?
            }
            for dx in [0., w - 0.5] {
                rule(s, x + dx, y, 0.5, h)?
            }
            self.caption(
                s,
                spot.label.clone().unwrap_or_else(|| spot.id.clone()),
                [x + 1., y + 1., w - 2., h - 2.],
                7.,
                ArtifactType::Layout,
            )?;
        } else {
            self.spots.push(spot);
        }
        Ok(())
    }
}
fn assemble(nodes: &mut [Option<Node>], index: usize) -> Result<TagGroup> {
    let mut node = nodes[index].take().ok_or(Invalid)?;
    for child in node.children {
        node.group.push(assemble(nodes, child)?)
    }
    Ok(node.group)
}
fn write(
    mut layout: Layout,
    title: &str,
    language: &str,
    footer: &Footer,
    t: OffsetDateTime,
    draft: bool,
) -> Result<Rendered> {
    if title.is_empty()
        || title.chars().count() > 200
        || !parse::safe(title, false)
        || !parse::language(language)
    {
        return Err(Invalid);
    }
    let configuration = ConfigurationBuilder::new()
        .with_archival_validator(Archival::A2_B)
        .finish()
        .map_err(|_| Invalid)?;
    let mut doc = Document::new_with(SerializeSettings {
        configuration,
        enable_tagging: true,
        ..Default::default()
    });
    let t = t.checked_to_offset(time::UtcOffset::UTC).ok_or(Invalid)?;
    if !(1..=9999).contains(&t.year()) {
        return Err(Invalid);
    }
    let date = DateTime::new(t.year() as u16)
        .month(t.month() as u8)
        .day(t.day())
        .hour(t.hour())
        .minute(t.minute())
        .second(t.second());
    doc.set_metadata(
        Metadata::new()
            .title(title.into())
            .language(language.into())
            .creation_date(date),
    );
    let mut writer = Writer {
        fonts: layout.fonts,
        loaded: HashMap::new(),
        spots: vec![],
        style: layout.style,
    };
    let pages = layout.pages.len() as u32;
    for (i, placements) in layout.pages.iter().enumerate() {
        let number = i as u32 + 1;
        let mut page =
            doc.start_page_with(PageSettings::from_wh(layout.w, layout.h).ok_or(Invalid)?);
        let mut s = page.surface();
        if draft {
            s.set_fill(Some(Fill {
                paint: rgb::Color::new(224, 224, 224).into(),
                ..Default::default()
            }));
            writer.caption(
                &mut s,
                "DRAFT".into(),
                [0., layout.h / 2. - 60., layout.w, 130.],
                92.,
                ArtifactType::Watermark,
            )?;
        }
        s.set_fill(Some(Fill::default()));
        if footer.page_numbers {
            writer.caption(
                &mut s,
                format!("{number} / {pages}"),
                [0., layout.h - layout.margin / 2. - 6., layout.w, 15.],
                9.,
                ArtifactType::PageNumber,
            )?
        }
        for place in placements {
            let band = &layout.bands[place.index];
            let y = place.y;
            if let (Some(&x), Some(&end)) = (band.borders.first(), band.borders.last()) {
                if band.top {
                    for (from, to) in pieces(x, end, &band.top_gaps) {
                        rule(&mut s, from, y, to - from, 0.5)?
                    }
                }
                if band.bottom {
                    for (from, to) in pieces(x, end, &band.bottom_gaps) {
                        rule(&mut s, from, y + band.height - 0.5, to - from, 0.5)?
                    }
                }
                if band.cells || !band.runs.is_empty() {
                    // Also beside the space between two paragraphs of a cell.
                    let above = if band.top { 0. } else { place.gap };
                    for &edge in &band.borders {
                        let x = edge.min(end - 0.5);
                        rule(&mut s, x, y - above, 0.5, band.height + above)?
                    }
                }
            }
            let base = place.baseline;
            for r in &band.runs {
                if let Some(picture) = r.line.picture {
                    let image = layout.pictures.get(picture.index).ok_or(Invalid)?.clone();
                    let top = base - r.line.baseline;
                    if place.repeat || picture.decorative {
                        artifact(&mut s, ArtifactType::Layout)
                    } else {
                        layout.nodes[r.tag]
                            .group
                            .push(s.start_tagged(ContentTag::Other))
                    }
                    s.push_transform(&Transform::from_translate(r.x, top));
                    s.draw_image(
                        image,
                        Size::from_wh(picture.width, r.line.height).ok_or(Invalid)?,
                    );
                    s.pop();
                    s.end_tagged();
                }
                for p in &r.line.pieces {
                    let x = r.x + p.x;
                    if let Some(a) = &p.spot {
                        writer.spot(
                            &mut s,
                            PlacedSpot {
                                id: a.id.clone(),
                                role: a.role.clone(),
                                kind: a.kind,
                                label: a.label.clone(),
                                required: a.is_required(),
                                page: number,
                                x: x as u32,
                                y: (base - p.ascent) as u32,
                                width: p.width as u32,
                                height: p.ascent as u32,
                            },
                            draft,
                        )?;
                    } else {
                        if place.repeat {
                            artifact(&mut s, ArtifactType::Layout)
                        } else {
                            layout.nodes[r.tag]
                                .group
                                .push(s.start_tagged(ContentTag::Other))
                        }
                        writer.glyphs(&mut s, p, x, base)?;
                        s.end_tagged();
                        if p.underline && p.width > 0. {
                            rule(&mut s, x - p.left, base + 1.5, p.width, 0.5)?
                        }
                    }
                }
            }
        }
    }
    let mut tree = TagTree::new().with_lang(Some(language.into()));
    tree.push(assemble(
        &mut layout.nodes.into_iter().map(Some).collect::<Vec<_>>(),
        0,
    )?);
    doc.set_tag_tree(tree);
    let pdf = doc
        .finish()
        .map_err(|e| RenderError::Pdf(format!("{e:?}")))?;
    Ok(Rendered {
        pdf,
        pages,
        spots: writer.spots,
    })
}

/// The parts of a rule from `x` to `end` outside the gaps, which are sorted
/// and don't overlap.
fn pieces(x: f32, end: f32, gaps: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut out = vec![];
    let mut from = x;
    for &(start, stop) in gaps {
        if start > from {
            out.push((from, start))
        }
        from = from.max(stop)
    }
    if end > from {
        out.push((from, end))
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_rule_is_drawn_around_its_gaps() {
        assert_eq!(super::pieces(0., 10., &[]), vec![(0., 10.)]);
        assert_eq!(super::pieces(0., 10., &[(0., 4.)]), vec![(4., 10.)]);
        assert_eq!(
            super::pieces(0., 10., &[(2., 4.), (6., 10.)]),
            vec![(0., 2.), (4., 6.)]
        );
        assert!(super::pieces(0., 10., &[(0., 10.)]).is_empty());
    }
}
