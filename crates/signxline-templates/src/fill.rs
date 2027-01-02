use crate::*;
use serde::{Deserialize, Serialize};

pub type FilledBlock = Block<FilledInline>;
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum FilledInline {
    Text { text: String, marks: Marks },
    Spot { attrs: Spot },
    HardBreak,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filled {
    #[serde(deserialize_with = "version")]
    pub(crate) version: u8,
    pub title: String,
    pub language: String,
    pub page: Page,
    pub footer: Footer,
    pub roles: Vec<Role>,
    pub body: Vec<FilledBlock>,
}

impl Filled {
    /// Whether a spot has a kind servers older than #116 don't know.
    pub fn has_new_field_kinds(&self) -> bool {
        let mut stack: Vec<&[FilledBlock]> = vec![&self.body];
        while let Some(blocks) = stack.pop() {
            for b in blocks {
                use Block::*;
                match b {
                    Heading { content, .. } | Paragraph { content, .. } => {
                        if content.iter().any(|i| {
                            matches!(i, FilledInline::Spot { attrs } if matches!(attrs.kind, SpotKind::List | SpotKind::Note | SpotKind::Radio))
                        }) {
                            return true;
                        }
                    }
                    TableHeader { content, .. }
                    | TableCell { content, .. }
                    | BulletList { content }
                    | OrderedList { content, .. }
                    | ListItem { content }
                    | Table { content }
                    | TableRow { content }
                    | KeepTogether { content } => stack.push(content),
                    PageBreak | HorizontalRule | Image { .. } => (),
                }
            }
        }
        false
    }

    /// The document's pictures in the order they are written, the order
    /// `reflow_tree` numbers them in (`ref`): the signing app fetches
    /// picture `n` of the reflowed view as `pictures()[n]`.
    pub fn pictures(&self) -> Vec<&Figure> {
        fn walk<'a>(blocks: &'a [FilledBlock], out: &mut Vec<&'a Figure>) {
            for b in blocks {
                use Block::*;
                match b {
                    Image { attrs } => out.push(attrs),
                    TableHeader { content, .. }
                    | TableCell { content, .. }
                    | BulletList { content }
                    | OrderedList { content, .. }
                    | ListItem { content }
                    | Table { content }
                    | TableRow { content }
                    | KeepTogether { content } => walk(content, out),
                    Heading { .. } | Paragraph { .. } | PageBreak | HorizontalRule => (),
                }
            }
        }
        let mut out = vec![];
        walk(&self.body, &mut out);
        out
    }

    /// Whether the document has a picture. Servers older than #116 can't
    /// read such a document.
    pub fn has_pictures(&self) -> bool {
        let mut stack: Vec<&[FilledBlock]> = vec![&self.body];
        while let Some(blocks) = stack.pop() {
            for b in blocks {
                use Block::*;
                match b {
                    Image { .. } => return true,
                    TableHeader { content, .. }
                    | TableCell { content, .. }
                    | BulletList { content }
                    | OrderedList { content, .. }
                    | ListItem { content }
                    | Table { content }
                    | TableRow { content }
                    | KeepTogether { content } => stack.push(content),
                    Heading { .. } | Paragraph { .. } | PageBreak | HorizontalRule => (),
                }
            }
        }
        false
    }

    /// Whether a cell spans more than one column or row. Servers older than merged
    /// cells can't lay such a document out (#116).
    pub fn has_merged_cells(&self) -> bool {
        let mut stack: Vec<&[FilledBlock]> = vec![&self.body];
        while let Some(blocks) = stack.pop() {
            for b in blocks {
                use Block::*;
                match b {
                    TableHeader { attrs, content } | TableCell { attrs, content } => {
                        if attrs.colspan != 1 || attrs.rowspan != 1 {
                            return true;
                        }
                        stack.push(content)
                    }
                    BulletList { content }
                    | OrderedList { content, .. }
                    | ListItem { content }
                    | Table { content }
                    | TableRow { content }
                    | KeepTogether { content } => stack.push(content),
                    Heading { .. }
                    | Paragraph { .. }
                    | PageBreak
                    | HorizontalRule
                    | Image { .. } => (),
                }
            }
        }
        false
    }
}

fn version<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    match u8::deserialize(d)? {
        1 => Ok(1),
        _ => Err(serde::de::Error::custom(
            "Unsupported filled document version.",
        )),
    }
}

#[derive(Debug, PartialEq)]
pub struct Draft {
    pub title: String,
    pub language: String,
    pub page: Page,
    pub footer: Footer,
    pub roles: Vec<Role>,
    pub body: Vec<FilledBlock>,
}

impl Template {
    /// Resolve the document for sending. Every required field needs a value.
    pub fn fill(&self, values: &Values) -> Result<Filled, Problems> {
        Ok(Filled {
            version: 1,
            title: self.title().into(),
            language: self.language().into(),
            page: self.page().clone(),
            footer: self.footer().clone(),
            roles: self.roles().to_vec(),
            body: self.expand(values, false)?,
        })
    }

    /// Show missing fields as bracketed labels, even for optional variables.
    pub fn preview(&self, values: &Values) -> Result<Draft, Problems> {
        Ok(Draft {
            title: self.title().into(),
            language: self.language().into(),
            page: self.page().clone(),
            footer: self.footer().clone(),
            roles: self.roles().to_vec(),
            body: self.expand(values, true)?,
        })
    }

    fn expand(&self, given: &Values, draft: bool) -> Result<Vec<FilledBlock>, Problems> {
        let values = self.resolve(given, draft)?;
        // Charge each occurrence before copying any of the resolved text.
        charge(self.body(), &values, &mut Budget::default(), "/body")?;
        Ok(blocks(self.body(), &values))
    }
}

#[derive(Default)]
struct Budget {
    bytes: usize,
    elements: usize,
}

fn charge(body: &[Block], values: &Values, used: &mut Budget, path: &str) -> Result<(), Problems> {
    use Block::*;
    for (i, b) in body.iter().enumerate() {
        match b {
            Paragraph { content, .. } | Heading { content, .. } => {
                for (j, inline) in content.iter().enumerate() {
                    let (bytes, elements) = match inline {
                        Inline::Text { text, .. } => (text.len(), 1),
                        Inline::Variable { attrs, .. } => {
                            let value = values.get(&attrs.id).map_or("", String::as_str);
                            // Each newline makes a break, each nonempty run makes text.
                            let count = value
                                .split('\n')
                                .enumerate()
                                .map(|(i, s)| usize::from(i > 0) + usize::from(!s.is_empty()))
                                .sum();
                            (value.len(), count)
                        }
                        _ => (0, 1),
                    };
                    used.bytes += bytes;
                    used.elements += elements;
                    let message = if used.bytes > 2 * 1024 * 1024 {
                        "The filled text exceeds 2 MiB."
                    } else if used.elements > 100_000 {
                        "The filled document exceeds 100,000 inline elements."
                    } else {
                        continue;
                    };
                    let mut e = Problems::default();
                    let place = match inline {
                        Inline::Variable { attrs, .. } => &attrs.id,
                        _ => &format!("{path}/content/{i}/content/{j}"),
                    };
                    e.add(place, Code::Limit, message);
                    return Err(e);
                }
            }
            BulletList { content }
            | OrderedList { content, .. }
            | ListItem { content }
            | Table { content }
            | TableRow { content }
            | TableHeader { content, .. }
            | TableCell { content, .. }
            | KeepTogether { content } => {
                charge(content, values, used, &format!("{path}/content/{i}"))?
            }
            PageBreak | HorizontalRule | Image { .. } => (),
        }
    }
    Ok(())
}

fn inlines(src: &[Inline], values: &Values) -> Vec<FilledInline> {
    let mut out = vec![];
    for i in src {
        match i {
            Inline::Text { text, marks } => out.push(FilledInline::Text {
                text: text.clone(),
                marks: marks.clone(),
            }),
            Inline::HardBreak => out.push(FilledInline::HardBreak),
            Inline::Spot { attrs } => out.push(FilledInline::Spot {
                attrs: attrs.clone(),
            }),
            Inline::Variable { attrs, marks } => {
                let value = values.get(&attrs.id).map_or("", String::as_str);
                for (i, text) in value.split('\n').enumerate() {
                    if i > 0 {
                        out.push(FilledInline::HardBreak)
                    }
                    if !text.is_empty() {
                        out.push(FilledInline::Text {
                            text: text.into(),
                            marks: marks.clone(),
                        })
                    }
                }
            }
        }
    }
    out
}

fn blocks(src: &[Block], values: &Values) -> Vec<FilledBlock> {
    use Block::*;
    src.iter()
        .map(|b| match b {
            Paragraph { content, attrs } => Paragraph {
                content: inlines(content, values),
                attrs: attrs.clone(),
            },
            Heading { content, attrs } => Heading {
                content: inlines(content, values),
                attrs: attrs.clone(),
            },
            BulletList { content } => BulletList {
                content: blocks(content, values),
            },
            OrderedList { content, attrs } => OrderedList {
                content: blocks(content, values),
                attrs: attrs.clone(),
            },
            ListItem { content } => ListItem {
                content: blocks(content, values),
            },
            Table { content } => Table {
                content: blocks(content, values),
            },
            TableRow { content } => TableRow {
                content: blocks(content, values),
            },
            TableHeader { content, attrs } => TableHeader {
                content: blocks(content, values),
                attrs: attrs.clone(),
            },
            TableCell { content, attrs } => TableCell {
                content: blocks(content, values),
                attrs: attrs.clone(),
            },
            KeepTogether { content } => KeepTogether {
                content: blocks(content, values),
            },
            PageBreak => PageBreak,
            HorizontalRule => HorizontalRule,
            Image { attrs } => Image {
                attrs: attrs.clone(),
            },
        })
        .collect()
}

#[test]
fn charge_before_expansion() {
    let mut v: serde_json::Value =
        serde_json::from_str(include_str!("../tests/files/base.json")).unwrap();
    v["variables"][0]["type"] = "multiline".into();
    let p = &mut v["body"]["content"][0]["content"];
    *p = serde_json::json!(vec![p[1].clone(); 10]);
    let values = Values::from([("v".into(), "\n".repeat(10000))]);
    let t = parse(v.to_string().as_bytes()).unwrap();
    let mut used = Budget::default();
    charge(t.body(), &values, &mut used, "/body").unwrap();
    assert_eq!(used.elements, 100_000);
    v["body"]["content"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"type":"paragraph","content":[{"type":"hardBreak"}]}));
    let t = parse(v.to_string().as_bytes()).unwrap();
    assert!(charge(t.body(), &values, &mut Budget::default(), "/body").is_err());
}
