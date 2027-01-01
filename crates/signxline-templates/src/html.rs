//! The resolved document as reflowed HTML and as the signing app's tree.
//!
//! Both read only the model: every tag and attribute name is fixed here, and
//! every text, label and ID is escaped, so nothing the sender wrote is
//! written out as markup. Page breaks and keep-together groups only matter on
//! pages, so neither appears: a group's blocks are written in its place.
use crate::*;
use serde_json::{Map, Value, json};
use std::fmt::Write;

impl SpotKind {
    /// The kind's name in the template format and in `data-ds-type`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Sign => "sign",
            Self::Initial => "initial",
            Self::Date => "date",
            Self::Name => "name",
            Self::Title => "title",
            Self::Company => "company",
            Self::Email => "email",
            Self::Text => "text",
            Self::Number => "number",
            Self::Checkbox => "checkbox",
            Self::List => "list",
            Self::Note => "note",
            Self::Radio => "radio",
        }
    }
}

/// The marks of a text in one fixed order, each once.
fn marks(marks: &Marks) -> impl Iterator<Item = Mark> + '_ {
    [Mark::Bold, Mark::Italic, Mark::Underline]
        .into_iter()
        .filter(|m| marks.contains(m))
}

fn mark_tag(m: Mark) -> &'static str {
    match m {
        Mark::Bold => "b",
        Mark::Italic => "i",
        Mark::Underline => "u",
    }
}

fn mark_name(m: Mark) -> &'static str {
    match m {
        Mark::Bold => "bold",
        Mark::Italic => "italic",
        Mark::Underline => "underline",
    }
}

fn align_name(a: Align) -> &'static str {
    match a {
        Align::Left => "left",
        Align::Center => "center",
        Align::Right => "right",
    }
}

/// The checks the model's types can't make: a stored document is read back
/// from JSON, and the reader of HTML sources builds one in code.
fn heading_level(attrs: &Heading) -> Result<u8, RenderError> {
    (1..=3)
        .contains(&attrs.level)
        .then_some(attrs.level)
        .ok_or(RenderError::Invalid)
}

fn list_style(attrs: &Ordered) -> Result<Option<&'static str>, RenderError> {
    match attrs.style.as_deref() {
        None => Ok(None),
        Some(s) => ["1", "a", "A", "i", "I"]
            .into_iter()
            .find(|x| *x == s)
            .map(Some)
            .ok_or(RenderError::Invalid),
    }
}

fn escape(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
}

/// The resolved document as HTML: a `div` carrying the document's language,
/// holding its blocks. The same document always gives the same bytes. Each
/// spot is a `span` naming its kind, its role's name and its tab label, with
/// the spot's label as its text.
pub fn html(filled: &Filled) -> Result<String, RenderError> {
    let mut out = String::from("<div lang=\"");
    escape(&mut out, &filled.language);
    out.push_str("\">");
    html_blocks(&mut out, filled, &filled.body)?;
    out.push_str("</div>");
    Ok(out)
}

/// The settings a preview shows beside the document (Plan 2.4 spec §5).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreviewSettings<'a> {
    /// `maxScreenWidth`: the widest screen the reflowed view opens on.
    pub max_screen_width: Option<u16>,
    /// `showMobileOptimizedToggle`: whether the signer may switch views.
    pub toggle: bool,
    /// `headerLabel`: the text of the bar above the document.
    pub header_label: Option<&'a str>,
}

/// A preview of the reflowed view of a document: a `section` naming the
/// settings in `data-` attributes, the header label in a `header` when there
/// is one, the document's title as its heading and then [`html`]. The same
/// document and settings always give the same bytes.
pub fn preview(filled: &Filled, settings: &PreviewSettings<'_>) -> Result<String, RenderError> {
    let mut out = String::from("<section");
    if let Some(width) = settings.max_screen_width {
        let _ = write!(out, " data-max-screen-width=\"{width}\"");
    }
    let _ = write!(
        out,
        " data-show-mobile-optimized-toggle=\"{}\">",
        settings.toggle
    );
    if let Some(label) = settings.header_label {
        out.push_str("<header>");
        escape(&mut out, label);
        out.push_str("</header>");
    }
    out.push_str("<h1>");
    escape(&mut out, &filled.title);
    out.push_str("</h1>");
    out.push_str(&html(filled)?);
    out.push_str("</section>");
    Ok(out)
}

fn open(out: &mut String, tag: &str, align: Option<Align>) {
    out.push('<');
    out.push_str(tag);
    if let Some(a) = align {
        let _ = write!(out, " style=\"text-align: {}\"", align_name(a));
    }
    out.push('>');
}

fn html_blocks(out: &mut String, f: &Filled, blocks: &[FilledBlock]) -> Result<(), RenderError> {
    use Block::*;
    for b in blocks {
        let (tag, children) = match b {
            Heading { attrs, content } => {
                let tag = ["h1", "h2", "h3"][usize::from(heading_level(attrs)? - 1)];
                open(out, tag, attrs.text_align);
                html_inlines(out, f, content);
                let _ = write!(out, "</{tag}>");
                continue;
            }
            Paragraph { attrs, content } => {
                open(out, "p", attrs.text_align);
                html_inlines(out, f, content);
                out.push_str("</p>");
                continue;
            }
            OrderedList { attrs, content } => {
                let style = list_style(attrs)?;
                out.push_str("<ol");
                if let Some(start) = attrs.start {
                    let _ = write!(out, " start=\"{start}\"");
                }
                if let Some(style) = style {
                    let _ = write!(out, " type=\"{style}\"");
                }
                out.push('>');
                ("ol", content)
            }
            BulletList { content } => ("ul", content),
            ListItem { content } => ("li", content),
            Table { content } => ("table", content),
            TableRow { content } => ("tr", content),
            TableHeader { content, attrs } | TableCell { content, attrs } => {
                let tag = if matches!(b, TableHeader { .. }) {
                    "th"
                } else {
                    "td"
                };
                if attrs.colspan != 1 || attrs.rowspan != 1 {
                    let _ = write!(out, "<{tag}");
                    if attrs.colspan != 1 {
                        let _ = write!(out, " colspan=\"{}\"", attrs.colspan);
                    }
                    if attrs.rowspan != 1 {
                        let _ = write!(out, " rowspan=\"{}\"", attrs.rowspan);
                    }
                    let _ = write!(out, ">");
                    html_blocks(out, f, content)?;
                    let _ = write!(out, "</{tag}>");
                    continue;
                }
                (tag, content)
            }
            KeepTogether { content } => {
                html_blocks(out, f, content)?;
                continue;
            }
            PageBreak => continue,
            HorizontalRule => {
                out.push_str("<hr>");
                continue;
            }
            Image { attrs } => {
                out.push_str("<img alt=\"");
                if let Some(alt) = &attrs.alt {
                    escape(out, alt);
                }
                let _ = write!(
                    out,
                    "\" width=\"{}\" height=\"{}\" src=\"data:{};base64,",
                    attrs.width,
                    attrs.height,
                    attrs.format.content_type()
                );
                // Base64 is letters, digits, `+`, `/` and `=`; escaped all
                // the same, since the stored document is read back.
                escape(out, &attrs.data);
                out.push_str("\">");
                continue;
            }
        };
        if tag != "ol" {
            open(out, tag, None);
        }
        html_blocks(out, f, children)?;
        let _ = write!(out, "</{tag}>");
    }
    Ok(())
}

fn role_name<'a>(f: &'a Filled, id: &'a str) -> &'a str {
    f.roles
        .iter()
        .find(|r| r.id == id)
        .map_or(id, |r| r.name.as_str())
}

fn html_inlines(out: &mut String, f: &Filled, inlines: &[FilledInline]) {
    for i in inlines {
        match i {
            FilledInline::Text { text, marks: m } => {
                let m: Vec<_> = marks(m).collect();
                for &x in &m {
                    let _ = write!(out, "<{}>", mark_tag(x));
                }
                escape(out, text);
                for &x in m.iter().rev() {
                    let _ = write!(out, "</{}>", mark_tag(x));
                }
            }
            FilledInline::HardBreak => out.push_str("<br>"),
            FilledInline::Spot { attrs } => {
                let _ = write!(
                    out,
                    "<span data-ds-type=\"{}\" data-ds-role=\"",
                    attrs.kind.name()
                );
                escape(out, role_name(f, &attrs.role));
                out.push_str("\" data-tab-label=\"");
                escape(out, &attrs.id);
                out.push_str("\">");
                if let Some(label) = &attrs.label {
                    escape(out, label);
                }
                out.push_str("</span>");
            }
        }
    }
}

/// The signing app's tree of the resolved document (spec §6): the blocks as
/// JSON nodes, each spot replaced by the inline node `field` gives it
/// (`{"field": <ID>}` for one of the signer's fields). `None` when `field`
/// gives no node for a spot or the document is malformed: the caller then
/// shows the document's pages.
///
/// A picture is `{"type": "image", "ref": <n>, ...}`: `n` counts the
/// pictures of the document from 0 in the order they are written, the number
/// the signing app fetches it by.
pub fn reflow_tree(filled: &Filled, field: impl Fn(&Spot) -> Option<Value>) -> Option<Value> {
    tree_blocks(&filled.body, &field, &mut 0).map(Value::Array)
}

fn tree_blocks(
    blocks: &[FilledBlock],
    field: &impl Fn(&Spot) -> Option<Value>,
    pictures: &mut usize,
) -> Option<Vec<Value>> {
    use Block::*;
    let mut out = vec![];
    for b in blocks {
        let mut node = Map::new();
        let (kind, children) = match b {
            Heading { attrs, content } => {
                node.insert("level".into(), heading_level(attrs).ok()?.into());
                if let Some(a) = attrs.text_align {
                    node.insert("align".into(), align_name(a).into());
                }
                node.insert("content".into(), tree_inlines(content, field)?);
                ("heading", None)
            }
            Paragraph { attrs, content } => {
                if let Some(a) = attrs.text_align {
                    node.insert("align".into(), align_name(a).into());
                }
                node.insert("content".into(), tree_inlines(content, field)?);
                ("paragraph", None)
            }
            OrderedList { attrs, content } => {
                let style = list_style(attrs).ok()?;
                if let Some(start) = attrs.start {
                    node.insert("start".into(), start.into());
                }
                if let Some(style) = style {
                    node.insert("style".into(), style.into());
                }
                ("orderedList", Some(content))
            }
            BulletList { content } => ("bulletList", Some(content)),
            ListItem { content } => ("listItem", Some(content)),
            Table { content } => ("table", Some(content)),
            TableRow { content } => ("tableRow", Some(content)),
            TableHeader { content, attrs } | TableCell { content, attrs } => {
                if attrs.colspan != 1 {
                    node.insert("colspan".into(), attrs.colspan.into());
                }
                if attrs.rowspan != 1 {
                    node.insert("rowspan".into(), attrs.rowspan.into());
                }
                let kind = if matches!(b, TableHeader { .. }) {
                    "tableHeader"
                } else {
                    "tableCell"
                };
                (kind, Some(content))
            }
            KeepTogether { content } => {
                out.extend(tree_blocks(content, field, pictures)?);
                continue;
            }
            PageBreak => continue,
            HorizontalRule => ("horizontalRule", None),
            Image { attrs } => {
                node.insert("ref".into(), (*pictures).into());
                *pictures += 1;
                node.insert("width".into(), attrs.width.into());
                node.insert("height".into(), attrs.height.into());
                node.insert("alt".into(), attrs.alt.clone().unwrap_or_default().into());
                ("image", None)
            }
        };
        if let Some(children) = children {
            node.insert(
                "content".into(),
                Value::Array(tree_blocks(children, field, pictures)?),
            );
        }
        node.insert("type".into(), kind.into());
        out.push(Value::Object(node));
    }
    Some(out)
}

fn tree_inlines(
    inlines: &[FilledInline],
    field: &impl Fn(&Spot) -> Option<Value>,
) -> Option<Value> {
    let mut out = vec![];
    for i in inlines {
        out.push(match i {
            FilledInline::Text { text, marks: m } => {
                let m: Vec<_> = marks(m).map(mark_name).collect();
                if m.is_empty() {
                    json!({ "text": text })
                } else {
                    json!({ "text": text, "marks": m })
                }
            }
            FilledInline::HardBreak => json!({ "break": true }),
            FilledInline::Spot { attrs } => field(attrs)?,
        });
    }
    Some(Value::Array(out))
}
