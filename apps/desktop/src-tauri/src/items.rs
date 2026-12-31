//! What the app and its workers both know of a document: its pages, its form
//! fields, and what is drawn on it (Plan 4.2 spec §4).
//!
//! Positions are those of the displayed page: the origin is at the top left,
//! y grows downwards, and a point is 1/72 inch. No `Debug` here shows a name,
//! a value or an option.

use std::fmt;

use serde::{Deserialize, Serialize};
use signxline_pdf::PageInfo;

/// A rectangle on a page. `x` and `y` are its top left corner.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl From<signxline_pdf::Rect> for Rect {
    fn from(rect: signxline_pdf::Rect) -> Rect {
        Rect {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
        }
    }
}

/// The size of a page as it is displayed. Lists of them are in page order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageSize {
    pub width: f64,
    pub height: f64,
    /// 0, 90, 180 or 270 degrees clockwise. The width and the height already
    /// include it.
    pub rotation: u16,
}

impl From<&PageInfo> for PageSize {
    fn from(page: &PageInfo) -> PageSize {
        PageSize {
            width: page.width,
            height: page.height,
            rotation: page.rotation,
        }
    }
}

/// Something to draw on a page.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    /// Starts at 1.
    pub page: u32,
    pub rect: Rect,
    pub kind: ItemKind,
}

/// What an item is. The images of `Signature` and `Initials` aren't in it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ItemKind {
    Text { value: String, multiline: bool },
    Check { on: bool },
    Radio { on: bool },
    Signature,
    Initials,
}

/// Of a text only the number of its characters.
impl fmt::Debug for ItemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ItemKind::Text { value, multiline } => f
                .debug_struct("Text")
                .field("characters", &value.chars().count())
                .field("multiline", multiline)
                .finish(),
            ItemKind::Check { on } => f.debug_struct("Check").field("on", on).finish(),
            ItemKind::Radio { on } => f.debug_struct("Radio").field("on", on).finish(),
            ItemKind::Signature => f.write_str("Signature"),
            ItemKind::Initials => f.write_str("Initials"),
        }
    }
}

/// A form field of the document at one of its places.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    /// Its place in the list of fields.
    pub index: usize,
    /// Empty if it has none.
    pub name: String,
    /// The same for all places of one field, such as the buttons of a radio
    /// group: `=` and the name, or `#` and the index where there is none, so
    /// that no name can be taken for a field without one.
    pub group: String,
    pub kind: Kind,
    /// Starts at 1.
    pub page: u32,
    /// Cut to the page.
    pub bounds: Rect,
    /// Lines end with `\n`. Several selected choices are one line each.
    pub value: Option<String>,
    pub read_only: bool,
    pub required: bool,
}

impl Field {
    /// The export value of the choice that is shown, which need not be one of
    /// the options. Of several selected ones it is the first.
    pub fn export(&self) -> Option<&str> {
        let Kind::Choice { options, .. } = &self.kind else {
            return None;
        };
        let value = self.value.as_deref()?;
        // The whole value first: one option can have several lines.
        if options.iter().any(|option| option.export == value) {
            return Some(value);
        }
        Some(value.split_once('\n').map_or(value, |(first, _)| first))
    }

    /// The text that is drawn for the field's value. Of several selected
    /// choices it is the first.
    pub fn shown(&self) -> Option<&str> {
        let text = match &self.kind {
            Kind::Text { .. } => self.value.as_deref()?,
            Kind::Choice { options, .. } => {
                let export = self.export()?;
                let chosen = options.iter().find(|option| option.export == export);
                chosen.map_or(export, |option| option.display.as_str())
            }
            Kind::CheckBox { .. } | Kind::Radio { .. } | Kind::Signature => return None,
        };
        (!text.is_empty()).then_some(text)
    }
}

/// The kind and the page only.
impl fmt::Debug for Field {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Field")
            .field("kind", &self.kind)
            .field("page", &self.page)
            .finish_non_exhaustive()
    }
}

/// The type of a field, and what only that type has.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Kind {
    Text {
        multiline: bool,
        max_length: Option<u32>,
    },
    CheckBox {
        on_state: String,
        checked: bool,
    },
    Radio {
        /// Tells the buttons of a group apart.
        on_state: String,
        checked: bool,
    },
    Choice {
        options: Vec<Choice>,
        combo: bool,
        multi_select: bool,
    },
    Signature,
}

/// The name of the variant only.
impl fmt::Debug for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Kind::Text { .. } => "Text",
            Kind::CheckBox { .. } => "CheckBox",
            Kind::Radio { .. } => "Radio",
            Kind::Choice { .. } => "Choice",
            Kind::Signature => "Signature",
        })
    }
}

/// An option of a choice field. No `Debug`: both are text of the document.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    /// What the field's value is when this is selected.
    pub export: String,
    /// What is shown.
    pub display: String,
}
