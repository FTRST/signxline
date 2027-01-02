use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq)]
pub struct Template {
    pub(crate) data: Document,
    pub(crate) json: Vec<u8>,
}

impl Template {
    /// Write the checked document, including optional metadata and explicit null attributes.
    pub fn to_json(&self) -> Vec<u8> {
        self.json.clone()
    }

    pub fn title(&self) -> &str {
        &self.data.title
    }

    pub fn language(&self) -> &str {
        &self.data.language
    }

    pub fn page(&self) -> &Page {
        &self.data.page
    }

    pub fn roles(&self) -> &[Role] {
        &self.data.roles
    }

    pub fn variables(&self) -> &[Variable] {
        &self.data.variables
    }

    pub fn notice(&self) -> Option<&str> {
        self.data.notice.as_deref()
    }

    pub fn sources(&self) -> &[Source] {
        &self.data.sources
    }

    pub fn footer(&self) -> &Footer {
        &self.data.footer
    }

    pub fn body(&self) -> &[Block] {
        &self.data.body.content
    }
}

#[derive(Debug, PartialEq, Deserialize)]
pub(crate) struct Document {
    pub title: String,
    pub language: String,
    pub page: Page,
    pub roles: Vec<Role>,
    pub variables: Vec<Variable>,
    pub notice: Option<String>,
    #[serde(default)]
    pub sources: Vec<Source>,
    #[serde(default)]
    pub footer: Footer,
    pub body: Body,
}

#[derive(Debug, PartialEq, Deserialize)]
pub(crate) struct Body {
    pub content: Vec<Block>,
}

fn yes() -> bool {
    true
}

fn margin() -> f64 {
    72.
}

fn size() -> f64 {
    11.
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub size: PageSize,
    #[serde(default = "margin")]
    pub margin: f64,
    #[serde(default)]
    pub font: Font,
    #[serde(default = "size")]
    pub font_size: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Copy, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PageSize {
    Letter,
    A4,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Copy, Eq)]
#[serde(rename_all = "camelCase")]
#[derive(Default)]
pub enum Font {
    #[default]
    Serif,
    Sans,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Footer {
    #[serde(default = "yes")]
    pub page_numbers: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Role {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub title: String,
    pub author: String,
    pub url: String,
    pub licence: String,
    pub changes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Variable {
    pub id: String,
    pub label: String,
    pub help: Option<String>,
    #[serde(rename = "type")]
    pub kind: VariableType,
    #[serde(default = "yes")]
    pub required: bool,
    pub default: Option<String>,
    #[serde(default)]
    pub options: Vec<String>,
    pub format: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Copy, Eq)]
#[serde(rename_all = "camelCase")]
pub enum VariableType {
    Text,
    Multiline,
    Date,
    Number,
    Choice,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
#[serde(bound(deserialize = "I: Deserialize<'de>"))]
pub enum Block<I = Inline> {
    Heading {
        attrs: Heading,
        content: Vec<I>,
    },
    Paragraph {
        #[serde(default)]
        attrs: Paragraph,
        #[serde(default)]
        content: Vec<I>,
    },
    BulletList {
        content: Vec<Block<I>>,
    },
    OrderedList {
        #[serde(default)]
        attrs: Ordered,
        content: Vec<Block<I>>,
    },
    ListItem {
        content: Vec<Block<I>>,
    },
    Table {
        content: Vec<Block<I>>,
    },
    TableRow {
        content: Vec<Block<I>>,
    },
    TableHeader {
        #[serde(default)]
        attrs: Cell,
        content: Vec<Block<I>>,
    },
    TableCell {
        #[serde(default)]
        attrs: Cell,
        content: Vec<Block<I>>,
    },
    KeepTogether {
        content: Vec<Block<I>>,
    },
    PageBreak,
    HorizontalRule,
    /// The resolved document only: a picture of an HTML source (#116).
    Image {
        attrs: Figure,
    },
}

/// A picture of an HTML source, as the render worker wrote it again
/// (#116, spec §3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Figure {
    pub format: crate::PictureFormat,
    /// The bytes the worker wrote, in base64.
    pub data: String,
    pub pixel_width: u32,
    pub pixel_height: u32,
    /// The size asked for, in points; the layout makes it smaller to fit its
    /// column and one page.
    pub width: u32,
    pub height: u32,
    /// `None` for a picture that only decorates.
    pub alt: Option<String>,
}

impl Figure {
    /// The bytes the worker wrote; `None` when `data` isn't base64.
    pub fn bytes(&self) -> Option<Vec<u8>> {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode(&self.data)
            .ok()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Heading {
    pub level: u8,
    pub text_align: Option<Align>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Paragraph {
    pub text_align: Option<Align>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Copy, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Ordered {
    pub start: Option<u16>,
    #[serde(rename = "type")]
    pub style: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cell {
    /// One width for each column the cell spans.
    pub colwidth: Option<Vec<u32>>,
    /// How many columns the cell spans. Left out when it is one, so a
    /// document without merged cells is written as before.
    #[serde(
        default = "one",
        skip_serializing_if = "is_one",
        deserialize_with = "one_if_null"
    )]
    pub colspan: u16,
    /// How many rows the cell spans, counting its own. Left out when it
    /// is one, like `colspan`.
    #[serde(
        default = "one",
        skip_serializing_if = "is_one",
        deserialize_with = "one_if_null"
    )]
    pub rowspan: u16,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            colwidth: None,
            colspan: 1,
            rowspan: 1,
        }
    }
}

fn one() -> u16 {
    1
}

fn is_one(n: &u16) -> bool {
    *n == 1
}

/// The template format allows `null` for a span of one.
fn one_if_null<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    Ok(Option::<u16>::deserialize(d)?.unwrap_or(1))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum Inline {
    Text {
        text: String,
        #[serde(default)]
        marks: Marks,
    },
    HardBreak,
    Variable {
        attrs: Reference,
        #[serde(default)]
        marks: Marks,
    },
    Spot {
        attrs: Spot,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Copy, Eq)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum Mark {
    Bold,
    Italic,
    Underline,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Spot {
    pub id: String,
    pub role: String,
    pub kind: SpotKind,
    pub label: Option<String>,
    pub required: Option<bool>,
    pub width: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Copy, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SpotKind {
    Sign,
    Initial,
    Date,
    Name,
    Title,
    Company,
    Email,
    Text,
    /// The resolved document only: a native template has no number spot.
    Number,
    Checkbox,
    /// The resolved document only: a drop-down of an HTML source (#116).
    List,
    /// The resolved document only: a read-only note of an HTML source (#116).
    Note,
    /// The resolved document only: one radio of a radio group of an HTML
    /// source (#116); the group is the tab.
    Radio,
}

pub type Marks = Vec<Mark>;
impl Default for Footer {
    fn default() -> Self {
        Self { page_numbers: true }
    }
}

impl Spot {
    pub fn is_required(&self) -> bool {
        self.required.unwrap_or(self.kind != SpotKind::Checkbox)
    }
}
