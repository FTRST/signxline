//! The tab model (Plan 1.4b spec §5): the 18 tab types, the fields a
//! request may send, their checks (§5.3) and the default sizes (§5.4,
//! D-0003).
//!
//! Everything here is a pure function of its arguments. Nothing of a
//! document leaves its place: every type that holds a value, a label, an
//! anchor string, a name, a tooltip, a list item or a radio value has a
//! hand-written `Debug` that shows IDs, positions and lengths only, and an
//! error names the field by its path, never by its value.

pub mod anchor;
pub mod numerical;
pub mod transform;

use std::fmt;

use self::anchor::check_anchor_text;
use self::numerical::{Numerical, NumericalInput, check_numerical, display};
use crate::email::email_is_valid;
use crate::envelope::{CALLER_ID_MAX, caller_id};
use crate::geometry::{PageBox, on_page, round_px};
use crate::ids::TabId;

/// The most tab items one request may hold (D-0006, D-0145).
pub const MAX_TABS_PER_REQUEST: usize = 1000;

/// The most tabs one envelope may hold, counting every anchor match, radio
/// and transformed field (D-0145).
pub const MAX_TABS_PER_ENVELOPE: usize = 10_000;

/// The longest `value`, in bytes (the spec file, `text`).
pub const MAX_VALUE_BYTES: usize = 4000;

/// The longest `tabLabel`, in characters (the spec file).
pub const MAX_LABEL_CHARS: usize = 500;

/// The most `listItems` of a list, and the most `radios` of a group.
pub const MAX_ITEMS_IN_TAB: usize = 1000;

/// The smallest and largest `width` and `height`, in pixels.
const MIN_SIZE: u32 = 1;
const MAX_SIZE: u32 = 10_000;

/// The smallest and largest `scaleValue` (the spec file).
const MIN_SCALE: f64 = 0.5;
const MAX_SCALE: f64 = 2.0;

/// The size of each radio, in pixels (D-0003).
pub const RADIO_SIZE: (u32, u32) = (12, 12);

/// The font size, in points, when none is sent (D-0003).
pub const DEFAULT_FONT_POINTS: u32 = 11;

/// The lists of the spec file's `tabs` that signxline does not implement,
/// and `tabGroups`: refused when not empty, naming the list (spec §5.1).
pub const REFUSED_TAB_LISTS: [&str; 21] = [
    "approveTabs",
    "commentThreadTabs",
    "commissionCountyTabs",
    "commissionExpirationTabs",
    "commissionNumberTabs",
    "commissionStateTabs",
    "declineTabs",
    "drawTabs",
    "envelopeIdTabs",
    "formulaTabs",
    "notarizeTabs",
    "notarySealTabs",
    "phoneNumberTabs",
    "polyLineOverlayTabs",
    "prefillTabs",
    "signerAttachmentTabs",
    "smartSectionTabs",
    "ssnTabs",
    "viewTabs",
    "zipTabs",
    "tabGroups",
];

/// Tab fields that would change what is signed or who may fill a tab:
/// refused when their value asks for something, naming the field (spec
/// §5.2, D-0145). `stampType` is refused only for a value other than
/// `signature`, and `senderRequired` only when true.
pub const REFUSED_TAB_FIELDS: [&str; 18] = [
    "conditionalParentLabel",
    "conditionalParentValue",
    "shared",
    "requireAll",
    "requireInitialOnSharedChange",
    "shareToRecipients",
    "concealValueOnDocument",
    "validationPattern",
    "validationMessage",
    "tabGroupLabels",
    "customTabId",
    "mergeField",
    "formula",
    "handDrawRequired",
    "isSealSignTab",
    "stampType",
    "anchorTabScope",
    "senderRequired",
];

/// Tab fields that change only how a tab looks or is navigated: accepted
/// and ignored (spec §5.2). Every field whose name ends in `Metadata` is
/// ignored too.
pub const IGNORED_TAB_FIELDS: [&str; 10] = [
    "italic",
    "underline",
    "fontColor",
    "caption",
    "disableAutoSize",
    "templateLocked",
    "templateRequired",
    "anchorTabProcessorVersion",
    "source",
    "status",
];

/// The fonts of the spec file's `font` list.
pub const FONTS: [&str; 16] = [
    "Default",
    "Arial",
    "ArialNarrow",
    "Calibri",
    "CourierNew",
    "Garamond",
    "Georgia",
    "Helvetica",
    "LucidaConsole",
    "MSGothic",
    "MSMincho",
    "OCR-A",
    "Tahoma",
    "TimesNewRoman",
    "Trebuchet",
    "Verdana",
];

// ---------------------------------------------------------------- types

/// The 18 tab types of spec §5.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TabType {
    SignHere,
    InitialHere,
    DateSigned,
    FullName,
    FirstName,
    LastName,
    EmailAddress,
    Company,
    Title,
    Text,
    Email,
    Number,
    Numerical,
    Date,
    Note,
    Checkbox,
    RadioGroup,
    List,
}

/// Which types an account lets its senders add. The others have no switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabSwitches {
    pub text: bool,
    pub checkbox: bool,
    pub radio: bool,
    pub list: bool,
    pub note: bool,
    pub numerical: bool,
}

impl TabSwitches {
    pub const ON: Self = Self {
        text: true,
        checkbox: true,
        radio: true,
        list: true,
        note: true,
        numerical: true,
    };

    pub fn allows(&self, t: TabType) -> bool {
        match t {
            TabType::Text => self.text,
            TabType::Checkbox => self.checkbox,
            TabType::RadioGroup => self.radio,
            TabType::List => self.list,
            TabType::Note => self.note,
            TabType::Numerical => self.numerical,
            TabType::SignHere
            | TabType::InitialHere
            | TabType::DateSigned
            | TabType::FullName
            | TabType::FirstName
            | TabType::LastName
            | TabType::EmailAddress
            | TabType::Company
            | TabType::Title
            | TabType::Email
            | TabType::Number
            | TabType::Date => true,
        }
    }
}

/// Which size fields a type takes from the request (spec §5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeRule {
    /// `scaleValue` only; `width` and `height` are ignored.
    ScaleOnly,
    /// `width`, `height` and `scaleValue`, the size scaled.
    SizeAndScale,
    /// `width` and `height`.
    Size,
    /// None: a radio group has no size of its own.
    NoSize,
}

impl TabType {
    /// Every type, in the order of spec §5.1.
    pub const ALL: [TabType; 18] = [
        Self::SignHere,
        Self::InitialHere,
        Self::DateSigned,
        Self::FullName,
        Self::FirstName,
        Self::LastName,
        Self::EmailAddress,
        Self::Company,
        Self::Title,
        Self::Text,
        Self::Email,
        Self::Number,
        Self::Numerical,
        Self::Date,
        Self::Note,
        Self::Checkbox,
        Self::RadioGroup,
        Self::List,
    ];

    /// The name of the type's list in a request (`signHereTabs` …).
    pub fn list_name(self) -> &'static str {
        match self {
            Self::SignHere => "signHereTabs",
            Self::InitialHere => "initialHereTabs",
            Self::DateSigned => "dateSignedTabs",
            Self::FullName => "fullNameTabs",
            Self::FirstName => "firstNameTabs",
            Self::LastName => "lastNameTabs",
            Self::EmailAddress => "emailAddressTabs",
            Self::Company => "companyTabs",
            Self::Title => "titleTabs",
            Self::Text => "textTabs",
            Self::Email => "emailTabs",
            Self::Number => "numberTabs",
            Self::Numerical => "numericalTabs",
            Self::Date => "dateTabs",
            Self::Note => "noteTabs",
            Self::Checkbox => "checkboxTabs",
            Self::RadioGroup => "radioGroupTabs",
            Self::List => "listTabs",
        }
    }

    /// The name of the type's definition in the spec file (`signHere` …),
    /// answered as `tabType`.
    pub fn type_name(self) -> &'static str {
        match self {
            Self::SignHere => "signHere",
            Self::InitialHere => "initialHere",
            Self::DateSigned => "dateSigned",
            Self::FullName => "fullName",
            Self::FirstName => "firstName",
            Self::LastName => "lastName",
            Self::EmailAddress => "emailAddress",
            Self::Company => "company",
            Self::Title => "title",
            Self::Text => "text",
            Self::Email => "email",
            Self::Number => "number",
            Self::Numerical => "numerical",
            Self::Date => "date",
            Self::Note => "note",
            Self::Checkbox => "checkbox",
            Self::RadioGroup => "radioGroup",
            Self::List => "list",
        }
    }

    /// The type whose list has this name, if any.
    pub fn from_list_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.list_name() == name)
    }

    /// Whether the sender may set the type's `value`: false for the nine
    /// types the signer or completion fills (spec §5.3).
    pub fn value_settable(self) -> bool {
        !matches!(
            self,
            Self::SignHere
                | Self::InitialHere
                | Self::DateSigned
                | Self::FullName
                | Self::FirstName
                | Self::LastName
                | Self::EmailAddress
                | Self::Company
                | Self::Title
        )
    }

    /// Which size fields the type takes from the request (spec §5.1).
    pub fn size_rule(self) -> SizeRule {
        match self {
            Self::SignHere => SizeRule::ScaleOnly,
            Self::InitialHere => SizeRule::SizeAndScale,
            Self::RadioGroup => SizeRule::NoSize,
            _ => SizeRule::Size,
        }
    }

    /// Whether the type takes `font`, `fontSize`, `bold` and `maxLength`:
    /// the single-line types, `note` and `list`.
    fn is_text_like(self) -> bool {
        !matches!(
            self,
            Self::SignHere | Self::InitialHere | Self::Checkbox | Self::RadioGroup
        )
    }

    /// Whether the type keeps the `value` the sender sends: the text-like
    /// types the signer enters or that are shown (spec §5.2, §5.3).
    fn keeps_sent_value(self) -> bool {
        matches!(
            self,
            Self::Text | Self::Email | Self::Number | Self::Date | Self::Note
        )
    }
}

/// A font size of the spec file's list, `Size7` to `Size72`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontSize {
    Size7,
    Size8,
    Size9,
    Size10,
    Size11,
    Size12,
    Size14,
    Size16,
    Size18,
    Size20,
    Size22,
    Size24,
    Size26,
    Size28,
    Size36,
    Size48,
    Size72,
}

impl FontSize {
    /// Every size of the spec file's list.
    pub const ALL: [FontSize; 17] = [
        Self::Size7,
        Self::Size8,
        Self::Size9,
        Self::Size10,
        Self::Size11,
        Self::Size12,
        Self::Size14,
        Self::Size16,
        Self::Size18,
        Self::Size20,
        Self::Size22,
        Self::Size24,
        Self::Size26,
        Self::Size28,
        Self::Size36,
        Self::Size48,
        Self::Size72,
    ];

    /// The size in points.
    pub fn points(self) -> u32 {
        match self {
            Self::Size7 => 7,
            Self::Size8 => 8,
            Self::Size9 => 9,
            Self::Size10 => 10,
            Self::Size11 => 11,
            Self::Size12 => 12,
            Self::Size14 => 14,
            Self::Size16 => 16,
            Self::Size18 => 18,
            Self::Size20 => 20,
            Self::Size22 => 22,
            Self::Size24 => 24,
            Self::Size26 => 26,
            Self::Size28 => 28,
            Self::Size36 => 36,
            Self::Size48 => 48,
            Self::Size72 => 72,
        }
    }

    /// The name as the spec file lists it (`Size12`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Size7 => "Size7",
            Self::Size8 => "Size8",
            Self::Size9 => "Size9",
            Self::Size10 => "Size10",
            Self::Size11 => "Size11",
            Self::Size12 => "Size12",
            Self::Size14 => "Size14",
            Self::Size16 => "Size16",
            Self::Size18 => "Size18",
            Self::Size20 => "Size20",
            Self::Size22 => "Size22",
            Self::Size24 => "Size24",
            Self::Size26 => "Size26",
            Self::Size28 => "Size28",
            Self::Size36 => "Size36",
            Self::Size48 => "Size48",
            Self::Size72 => "Size72",
        }
    }

    /// The size with this name in any ASCII case, if the spec file lists it.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|f| f.as_str().eq_ignore_ascii_case(s))
    }
}

/// The line height in pixels: `ceil(1.5 × points)`, with 11 points when
/// no size is sent (D-0003).
pub fn line_height(size: Option<FontSize>) -> u32 {
    let points = size.map_or(DEFAULT_FONT_POINTS, FontSize::points);
    (3 * points).div_ceil(2)
}

/// A tab's size in pixels (D-0003): the sent `width` and `height` where the
/// type takes them, else the default, times `scaleValue` for `signHere`
/// and `initialHere`. `None` for a radio group, which has no size of its
/// own.
pub fn default_size(
    t: TabType,
    size: Option<FontSize>,
    scale: Option<f64>,
    sent: (Option<u32>, Option<u32>),
) -> Option<(u32, u32)> {
    let scale = scale.unwrap_or(1.0);
    let scaled = |v: u32| scaled_px(v, scale);
    let line = line_height(size);
    let (w, h) = sent;
    match t {
        TabType::SignHere => Some((scaled(140), scaled(40))),
        TabType::InitialHere => Some((scaled(w.unwrap_or(56)), scaled(h.unwrap_or(40)))),
        TabType::RadioGroup => None,
        TabType::Checkbox => Some((w.unwrap_or(12), h.unwrap_or(12))),
        TabType::Note => Some((w.unwrap_or(200), h.unwrap_or(3 * line))),
        _ => Some((w.unwrap_or(120), h.unwrap_or(line))),
    }
}

/// `v` times `scale`, rounded half away from zero. Computed on the decimal
/// digits of the scale (the shortest that name the number, so those of a
/// checked `scaleValue`): in binary, 50 × 0.57 is a little less than 28.5.
fn scaled_px(v: u32, scale: f64) -> u32 {
    let exact = || {
        let text = scale.to_string();
        let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
        let digits: u128 = format!("{whole}{fraction}").parse().ok()?;
        let unit = 10u128.checked_pow(u32::try_from(fraction.len()).ok()?)?;
        let twice = digits.checked_mul(2 * u128::from(v))?.checked_add(unit)?;
        u32::try_from(twice / unit.checked_mul(2)?).ok()
    };
    // A scale outside the checked range may not fit.
    exact().unwrap_or_else(|| px(f64::from(v) * scale))
}

/// A computed size rounded to whole pixels, kept within `u32`.
fn px(v: f64) -> u32 {
    let n = round_px(v).clamp(0, i64::from(u32::MAX));
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The check of spec §5.3 on a sent `value`: at most [`MAX_VALUE_BYTES`];
/// for `number` a decimal number, for `email` an address of the shape
/// [`email_is_valid`] accepts. An empty value passes. Not asked for the
/// types whose value the sender may not set, nor for `numerical`, whose
/// `value` is computed from `numericalValue` (spec §5.5).
pub fn value_check(tab_type: TabType, value: &str) -> bool {
    if value.len() > MAX_VALUE_BYTES {
        return false;
    }
    if value.is_empty() {
        return true;
    }
    match tab_type {
        TabType::Number => is_decimal(value),
        TabType::Email => email_is_valid(value),
        _ => true,
    }
}

// ---------------------------------------------------------------- input

/// One tab item of a request, every field as the request gave it. The API
/// layer parses the JSON into it; numbers and booleans arrive as strings.
#[derive(Clone, Default)]
pub struct TabInput {
    pub tab_id: Option<String>,
    pub document_id: Option<String>,
    pub page_number: Option<String>,
    pub x_position: Option<String>,
    pub y_position: Option<String>,
    pub anchor: AnchorInput,
    pub tab_label: Option<String>,
    pub name: Option<String>,
    pub tooltip: Option<String>,
    pub locked: Option<String>,
    pub required: Option<String>,
    pub tab_order: Option<String>,
    pub recipient_id: Option<String>,
    pub width: Option<String>,
    pub height: Option<String>,
    pub scale_value: Option<String>,
    pub value: Option<String>,
    pub font: Option<String>,
    pub font_size: Option<String>,
    pub bold: Option<String>,
    pub max_length: Option<String>,
    pub optional: Option<String>,
    pub selected: Option<String>,
    pub group_name: Option<String>,
    pub radios: Vec<RadioInput>,
    pub list_items: Vec<ListItemInput>,
    /// The fields of `numericalTabs` (spec §5.5).
    pub numerical: NumericalInput,
}

impl fmt::Debug for TabInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TabInput")
            .field("tab_id", &OptLen(&self.tab_id))
            .field("document_id", &OptLen(&self.document_id))
            .field("page_number", &OptLen(&self.page_number))
            .field("x_position", &OptLen(&self.x_position))
            .field("y_position", &OptLen(&self.y_position))
            .field("anchor", &self.anchor)
            .field("tab_label", &OptLen(&self.tab_label))
            .field("name", &OptLen(&self.name))
            .field("tooltip", &OptLen(&self.tooltip))
            .field("locked", &OptLen(&self.locked))
            .field("required", &OptLen(&self.required))
            .field("tab_order", &OptLen(&self.tab_order))
            .field("recipient_id", &OptLen(&self.recipient_id))
            .field("width", &OptLen(&self.width))
            .field("height", &OptLen(&self.height))
            .field("scale_value", &OptLen(&self.scale_value))
            .field("value", &OptLen(&self.value))
            .field("font", &OptLen(&self.font))
            .field("font_size", &OptLen(&self.font_size))
            .field("bold", &OptLen(&self.bold))
            .field("max_length", &OptLen(&self.max_length))
            .field("optional", &OptLen(&self.optional))
            .field("selected", &OptLen(&self.selected))
            .field("group_name", &OptLen(&self.group_name))
            .field("radios", &self.radios)
            .field("list_items", &self.list_items)
            .field("numerical", &self.numerical)
            .finish()
    }
}

/// The anchor fields of a tab or a radio, as the request gave them (spec
/// §6.1).
#[derive(Clone, Default)]
pub struct AnchorInput {
    /// `anchorString`.
    pub text: Option<String>,
    pub x_offset: Option<String>,
    pub y_offset: Option<String>,
    pub units: Option<String>,
    pub ignore_if_not_present: Option<String>,
    pub case_sensitive: Option<String>,
    pub match_whole_word: Option<String>,
    pub allow_white_space: Option<String>,
    pub horizontal_alignment: Option<String>,
}

impl fmt::Debug for AnchorInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnchorInput")
            .field("text", &OptLen(&self.text))
            .field("x_offset", &OptLen(&self.x_offset))
            .field("y_offset", &OptLen(&self.y_offset))
            .field("units", &OptLen(&self.units))
            .field(
                "ignore_if_not_present",
                &OptLen(&self.ignore_if_not_present),
            )
            .field("case_sensitive", &OptLen(&self.case_sensitive))
            .field("match_whole_word", &OptLen(&self.match_whole_word))
            .field("allow_white_space", &OptLen(&self.allow_white_space))
            .field("horizontal_alignment", &OptLen(&self.horizontal_alignment))
            .finish()
    }
}

/// One radio of a `radioGroup`, as the request gave it. A radio has no
/// `documentId` of its own: it lies on its group's document.
#[derive(Clone, Default)]
pub struct RadioInput {
    pub tab_id: Option<String>,
    pub page_number: Option<String>,
    pub x_position: Option<String>,
    pub y_position: Option<String>,
    pub anchor: AnchorInput,
    pub value: Option<String>,
    pub selected: Option<String>,
    pub locked: Option<String>,
    pub required: Option<String>,
}

impl fmt::Debug for RadioInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RadioInput")
            .field("tab_id", &OptLen(&self.tab_id))
            .field("page_number", &OptLen(&self.page_number))
            .field("x_position", &OptLen(&self.x_position))
            .field("y_position", &OptLen(&self.y_position))
            .field("anchor", &self.anchor)
            .field("value", &OptLen(&self.value))
            .field("selected", &OptLen(&self.selected))
            .field("locked", &OptLen(&self.locked))
            .field("required", &OptLen(&self.required))
            .finish()
    }
}

/// One item of a `list`, as the request gave it.
#[derive(Clone, Default)]
pub struct ListItemInput {
    pub text: Option<String>,
    pub value: Option<String>,
    pub selected: Option<String>,
}

impl fmt::Debug for ListItemInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ListItemInput")
            .field("text", &OptLen(&self.text))
            .field("value", &OptLen(&self.value))
            .field("selected", &OptLen(&self.selected))
            .finish()
    }
}

// --------------------------------------------------------------- output

/// A checked tab, ready to store.
#[derive(Clone, PartialEq)]
pub struct Tab {
    pub tab_type: TabType,
    pub tab_id: TabId,
    /// For a radio group, a copy of its first radio's placement: never
    /// placed, counted toward any limit or answered. Only `props.radios`
    /// are placed.
    pub placement: Placement,
    /// `None` for a radio group, which has no size of its own.
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// The `tabLabel`, or the type's name when none was sent.
    pub label: String,
    /// The value: empty for the types whose value the sender may not set.
    pub value: String,
    /// As sent; `None` when not sent.
    pub locked: Option<bool>,
    /// As sent; `None` when not sent.
    pub required: Option<bool>,
    pub tab_order: Option<u32>,
    pub props: TabProps,
}

impl fmt::Debug for Tab {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tab")
            .field("tab_type", &self.tab_type)
            .field("tab_id", &self.tab_id)
            .field("placement", &self.placement)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("label", &Len(&self.label))
            .field("value", &Len(&self.value))
            .field("locked", &self.locked)
            .field("required", &self.required)
            .field("tab_order", &self.tab_order)
            .field("props", &self.props)
            .finish()
    }
}

/// Where a tab lies: a fixed position, or an anchor that preparation
/// places (spec §6).
#[derive(Clone, Debug, PartialEq)]
pub enum Placement {
    Fixed {
        document_id: u32,
        page: u32,
        x: i64,
        y: i64,
    },
    Anchor(AnchorSpec),
}

/// An anchor as checked (spec §6.1). Task 4's placement reads it.
#[derive(Clone, PartialEq)]
pub struct AnchorSpec {
    /// The `anchorString` as sent.
    pub text: String,
    pub x_offset: f64,
    pub y_offset: f64,
    pub units: Units,
    pub ignore_if_not_present: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub allow_white_space: bool,
    pub alignment: Alignment,
    /// The one document searched: the group's `documentId` for an
    /// anchored radio (spec §6.2), else `None` (every document).
    pub only_document: Option<u32>,
}

impl fmt::Debug for AnchorSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnchorSpec")
            .field("text", &Len(&self.text))
            .field("x_offset", &self.x_offset)
            .field("y_offset", &self.y_offset)
            .field("units", &self.units)
            .field("ignore_if_not_present", &self.ignore_if_not_present)
            .field("case_sensitive", &self.case_sensitive)
            .field("whole_word", &self.whole_word)
            .field("allow_white_space", &self.allow_white_space)
            .field("alignment", &self.alignment)
            .field("only_document", &self.only_document)
            .finish()
    }
}

/// The units of an anchor's offsets (spec §6.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Units {
    #[default]
    Pixels,
    Points,
    Inches,
    Mms,
    Cms,
}

impl Units {
    /// The unit with this name, in any case.
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "pixels" => Some(Self::Pixels),
            "points" => Some(Self::Points),
            "inches" => Some(Self::Inches),
            "mms" => Some(Self::Mms),
            "cms" => Some(Self::Cms),
            _ => None,
        }
    }
}

/// `anchorHorizontalAlignment` (spec §6.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Alignment {
    #[default]
    Left,
    Right,
}

impl Alignment {
    /// The alignment with this name, in any case.
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            _ => None,
        }
    }
}

/// The fields of a tab beyond its place, size, label and value (spec
/// §5.2). A field the type does not take stays at its default.
#[derive(Clone, Default, PartialEq)]
pub struct TabProps {
    /// Preserve omitted dimensions across the default sizing of the REST tab.
    pub auto_width: bool,
    pub one_line: bool,
    /// Stored as sent; empty for a radio group.
    pub name: String,
    /// Stored as sent; empty for a radio group, which keeps none.
    pub tooltip: String,
    /// Kept for `signHere` and `initialHere` only.
    pub scale_value: Option<f64>,
    /// `initialHere`: its size before `scaleValue`, which a change of
    /// either is computed from.
    pub unscaled: Option<(u32, u32)>,
    /// `signHere`, `initialHere`.
    pub optional: Option<bool>,
    /// `checkbox`.
    pub selected: Option<bool>,
    /// `radioGroup`.
    pub group_name: String,
    /// `radioGroup`.
    pub radios: Vec<Radio>,
    /// `list`.
    pub list_items: Vec<ListItem>,
    /// The text-like types: one of [`FONTS`].
    pub font: Option<String>,
    pub font_size: Option<FontSize>,
    pub bold: Option<bool>,
    pub max_length: Option<u32>,
    /// `numerical`: the checked amounts and locale policy.
    pub numerical: Option<Numerical>,
    /// The value came from a form field of a transformed document
    /// (`tabLabel` matching), not from the sender: it goes when that field
    /// is read again (D-0147).
    pub from_field: bool,
    /// All PDFs that supplied the same value for this label.
    pub field_documents: Vec<u32>,
}

impl fmt::Debug for TabProps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TabProps")
            .field("name", &Len(&self.name))
            .field("tooltip", &Len(&self.tooltip))
            .field("scale_value", &self.scale_value)
            .field("unscaled", &self.unscaled)
            .field("optional", &self.optional)
            .field("selected", &self.selected)
            .field("group_name", &Len(&self.group_name))
            .field("radios", &self.radios)
            .field("list_items", &self.list_items)
            .field("font", &self.font.as_deref().map(Len))
            .field("font_size", &self.font_size)
            .field("bold", &self.bold)
            .field("max_length", &self.max_length)
            .field("numerical", &self.numerical)
            .field("from_field", &self.from_field)
            .finish()
    }
}

/// One radio of a group, checked. Its size is [`RADIO_SIZE`] (D-0003).
#[derive(Clone, PartialEq)]
pub struct Radio {
    pub tab_id: TabId,
    pub placement: Placement,
    pub width: u32,
    pub height: u32,
    pub value: String,
    pub selected: bool,
    pub locked: Option<bool>,
    pub required: Option<bool>,
}

impl fmt::Debug for Radio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Radio")
            .field("tab_id", &self.tab_id)
            .field("placement", &self.placement)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("value", &Len(&self.value))
            .field("selected", &self.selected)
            .field("locked", &self.locked)
            .field("required", &self.required)
            .finish()
    }
}

/// One item of a list, checked.
#[derive(Clone, PartialEq)]
pub struct ListItem {
    pub text: String,
    pub value: String,
    pub selected: bool,
}

impl fmt::Debug for ListItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ListItem")
            .field("text", &Len(&self.text))
            .field("value", &Len(&self.value))
            .field("selected", &self.selected)
            .finish()
    }
}

// --------------------------------------------------------------- checks

/// What a check needs to know of the envelope: the given document's
/// stored pages, or `None` while they are not stored (spec §8.2).
pub type PagesOf<'a> = &'a dyn Fn(u32) -> Option<Vec<PageBox>>;

/// The envelope around one tab item.
pub struct TabContext<'a> {
    /// The `recipientId` of the recipient that holds the tab.
    pub holder: u32,
    /// The envelope's `documentId`s.
    pub documents: &'a [u32],
    /// The stored pages of a document, when any are known.
    pub pages: Option<PagesOf<'a>>,
    /// The item's index in its list, for the path of an error.
    pub index: usize,
}

/// Why a tab item was refused. The path names the field, never its value.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum TabError {
    /// `INVALID_REQUEST_PARAMETER` on the item.
    #[error("{path} is not valid")]
    Invalid { path: String },
    /// `DOCUMENT_DOES_NOT_EXIST`.
    #[error("document {0} does not exist")]
    UnknownDocument(u32),
}

/// Checks one tab item of the given type (spec §5.2, §5.3) and builds the
/// tab: a new `tabId`, the placement, the size (D-0003), the label and the
/// value.
pub fn check_tab(
    tab_type: TabType,
    input: &TabInput,
    ctx: &TabContext<'_>,
) -> Result<Tab, TabError> {
    let at = Prefix(format!("{}[{}]", tab_type.list_name(), ctx.index));
    if let Some(raw) = present(&input.recipient_id)
        && caller_id(raw).ok() != Some(ctx.holder)
    {
        return Err(at.invalid("recipientId"));
    }
    if tab_type == TabType::RadioGroup {
        return radio_group(input, ctx, &at);
    }

    let placement = match anchor_text(&input.anchor.text) {
        Some(text) => {
            // A sent `documentId` must name a document of the envelope, as
            // for a fixed tab; it is then dropped, as it does not limit the
            // search (spec §5.3, §6.2).
            if present(&input.document_id).is_some() {
                document(&input.document_id, ctx, &at)?;
            }
            Placement::Anchor(anchor_spec(text, &input.anchor, None, &at)?)
        }
        None => {
            let doc = document(&input.document_id, ctx, &at)?;
            let position = [&input.page_number, &input.x_position, &input.y_position];
            fixed(doc, position, ctx, &at)?
        }
    };

    let label = match present(&input.tab_label) {
        Some(l) if l.chars().count() > MAX_LABEL_CHARS => return Err(at.invalid("tabLabel")),
        Some(l) => l.to_owned(),
        None => tab_type.type_name().to_owned(),
    };

    let mut props = TabProps {
        name: input.name.clone().unwrap_or_default(),
        tooltip: input.tooltip.clone().unwrap_or_default(),
        ..TabProps::default()
    };
    if tab_type.is_text_like() {
        if let Some(font) = present(&input.font) {
            // Matched in any ASCII case, stored as the spec file names it.
            let Some(name) = FONTS.into_iter().find(|f| f.eq_ignore_ascii_case(font)) else {
                return Err(at.invalid("font"));
            };
            props.font = Some(name.to_owned());
        }
        if let Some(size) = present(&input.font_size) {
            let size = FontSize::parse(size).ok_or_else(|| at.invalid("fontSize"))?;
            props.font_size = Some(size);
        }
        props.bold = opt_bool(&input.bold, &at, "bold")?;
        props.max_length = opt_count(&input.max_length, &at, "maxLength")?;
    }
    if matches!(tab_type, TabType::SignHere | TabType::InitialHere) {
        props.optional = opt_bool(&input.optional, &at, "optional")?;
        if let Some(raw) = present(&input.scale_value) {
            let scale = parse_decimal(raw)
                .filter(|s| (MIN_SCALE..=MAX_SCALE).contains(s))
                .ok_or_else(|| at.invalid("scaleValue"))?;
            props.scale_value = Some(scale);
        }
    }
    if tab_type == TabType::Checkbox {
        props.selected = opt_bool(&input.selected, &at, "selected")?;
    }

    let sent = match tab_type.size_rule() {
        SizeRule::Size | SizeRule::SizeAndScale => (
            opt_size(&input.width, &at, "width")?,
            opt_size(&input.height, &at, "height")?,
        ),
        SizeRule::ScaleOnly | SizeRule::NoSize => (None, None),
    };
    if tab_type.is_text_like() {
        props.auto_width = sent.0.is_none();
        props.one_line = sent.1.is_none();
    }
    let size = default_size(tab_type, props.font_size, props.scale_value, sent);
    if tab_type == TabType::InitialHere {
        props.unscaled = default_size(tab_type, None, None, sent);
    }

    let value = if tab_type == TabType::List {
        props.list_items = list_items(&input.list_items, &at)?;
        props
            .list_items
            .iter()
            .find(|i| i.selected)
            .map(|i| i.value.clone())
            .unwrap_or_default()
    } else if tab_type.keeps_sent_value() {
        let value = input.value.clone().unwrap_or_default();
        if !value_check(tab_type, &value) {
            return Err(at.invalid("value"));
        }
        value
    } else if tab_type == TabType::Numerical {
        // A sent `value` is ignored: it is computed (spec §5.5).
        let numerical = check_numerical(&input.numerical).map_err(|e| at.invalid(e.field()))?;
        let value = display(&numerical);
        props.numerical = Some(numerical);
        value
    } else {
        // The nine types the signer or completion fills, and `checkbox`
        // (whose definition has no `value`).
        String::new()
    };

    Ok(Tab {
        tab_type,
        tab_id: TabId::new(),
        placement,
        width: size.map(|s| s.0),
        height: size.map(|s| s.1),
        label,
        value,
        locked: opt_bool(&input.locked, &at, "locked")?,
        required: opt_bool(&input.required, &at, "required")?,
        tab_order: opt_count(&input.tab_order, &at, "tabOrder")?,
        props,
    })
}

/// A `radioGroup`: its `documentId` is required, also when every radio is
/// anchored; anchored radios are searched on that document only. The group
/// keeps no properties beyond `groupName` and `documentId`, and its `value`
/// must be empty or equal the selected radio's (spec §5.2, §5.3).
fn radio_group(input: &TabInput, ctx: &TabContext<'_>, at: &Prefix) -> Result<Tab, TabError> {
    let doc = document(&input.document_id, ctx, at)?;
    if input.radios.is_empty() || input.radios.len() > MAX_ITEMS_IN_TAB {
        return Err(at.invalid("radios"));
    }
    let mut radios = Vec::with_capacity(input.radios.len());
    for (j, r) in input.radios.iter().enumerate() {
        let rp = Prefix(format!("{}.radios[{j}]", at.0));
        let position = [&r.page_number, &r.x_position, &r.y_position];
        let placement = match anchor_text(&r.anchor.text) {
            Some(text) => Placement::Anchor(anchor_spec(text, &r.anchor, Some(doc), &rp)?),
            None => fixed(doc, position, ctx, &rp)?,
        };
        let value = r.value.clone().unwrap_or_default();
        if value.len() > MAX_VALUE_BYTES {
            return Err(rp.invalid("value"));
        }
        radios.push(Radio {
            tab_id: TabId::new(),
            placement,
            width: RADIO_SIZE.0,
            height: RADIO_SIZE.1,
            value,
            selected: opt_bool(&r.selected, &rp, "selected")?.unwrap_or(false),
            locked: opt_bool(&r.locked, &rp, "locked")?,
            required: opt_bool(&r.required, &rp, "required")?,
        });
    }
    let mut selected = radios.iter().filter(|r| r.selected);
    let first_selected = selected.next();
    if selected.next().is_some() {
        return Err(at.invalid("radios"));
    }
    if let Some(v) = present(&input.value)
        && first_selected.map(|r| r.value.as_str()) != Some(v)
    {
        return Err(at.invalid("value"));
    }
    // The group lies where its first radio lies.
    let placement = radios[0].placement.clone();
    Ok(Tab {
        tab_type: TabType::RadioGroup,
        tab_id: TabId::new(),
        placement,
        width: None,
        height: None,
        label: String::new(),
        value: String::new(),
        locked: None,
        required: None,
        tab_order: None,
        props: TabProps {
            group_name: input.group_name.clone().unwrap_or_default(),
            radios,
            ..TabProps::default()
        },
    })
}

/// The items of a `list`: at most [`MAX_ITEMS_IN_TAB`], at most one
/// selected, each `value` at most [`MAX_VALUE_BYTES`].
fn list_items(items: &[ListItemInput], at: &Prefix) -> Result<Vec<ListItem>, TabError> {
    if items.len() > MAX_ITEMS_IN_TAB {
        return Err(at.invalid("listItems"));
    }
    let mut out = Vec::with_capacity(items.len());
    for (k, item) in items.iter().enumerate() {
        let ip = Prefix(format!("{}.listItems[{k}]", at.0));
        let value = item.value.clone().unwrap_or_default();
        if value.len() > MAX_VALUE_BYTES {
            return Err(ip.invalid("value"));
        }
        out.push(ListItem {
            text: item.text.clone().unwrap_or_default(),
            value,
            selected: opt_bool(&item.selected, &ip, "selected")?.unwrap_or(false),
        });
    }
    if out.iter().filter(|i| i.selected).count() > 1 {
        return Err(at.invalid("listItems"));
    }
    Ok(out)
}

/// The item's `documentId`: required, a caller ID, and a document of the
/// envelope.
fn document(raw: &Option<String>, ctx: &TabContext<'_>, at: &Prefix) -> Result<u32, TabError> {
    let id = present(raw)
        .and_then(|s| caller_id(s).ok())
        .ok_or_else(|| at.invalid("documentId"))?;
    if !ctx.documents.contains(&id) {
        return Err(TabError::UnknownDocument(id));
    }
    Ok(id)
}

/// A fixed position: `pageNumber` at least 1, positions at least 0, and,
/// once the document's pages are stored, the page exists and the top-left
/// corner lies on it.
fn fixed(
    doc: u32,
    [page, x, y]: [&Option<String>; 3],
    ctx: &TabContext<'_>,
    at: &Prefix,
) -> Result<Placement, TabError> {
    let page = count(page, at, "pageNumber")?;
    if page == 0 {
        return Err(at.invalid("pageNumber"));
    }
    let x = i64::from(count(x, at, "xPosition")?);
    let y = i64::from(count(y, at, "yPosition")?);
    if let Some(pages) = ctx.pages.and_then(|pages_of| pages_of(doc)) {
        let Some(page_box) = pages.iter().find(|p| p.number == page) else {
            return Err(at.invalid("pageNumber"));
        };
        if !on_page(x, y, page_box) {
            let field = if on_page(x, 0, page_box) {
                "yPosition"
            } else {
                "xPosition"
            };
            return Err(at.invalid(field));
        }
    }
    Ok(Placement::Fixed {
        document_id: doc,
        page,
        x,
        y,
    })
}

/// An `anchorString` that is not blank. One of white space only is no
/// anchor: the tab then needs a position (spec §5.3, §6.5).
fn anchor_text(raw: &Option<String>) -> Option<&str> {
    present(raw).filter(|s| !s.trim().is_empty())
}

/// The anchor fields (spec §6.1, §6.3) with their defaults (D-0141):
/// offsets 0 in pixels, case-insensitive, not whole-word, white space
/// allowed, aligned left. The `anchorString` is checked as §6.5 says.
fn anchor_spec(
    text: &str,
    a: &AnchorInput,
    only_document: Option<u32>,
    at: &Prefix,
) -> Result<AnchorSpec, TabError> {
    check_anchor_text(text).map_err(|_| at.invalid("anchorString"))?;
    let offset = |raw: &Option<String>, field: &str| match present(raw) {
        None => Ok(0.0),
        Some(s) => parse_decimal(s).ok_or_else(|| at.invalid(field)),
    };
    let flag = |raw: &Option<String>, field: &str, default: bool| {
        opt_bool(raw, at, field).map(|b| b.unwrap_or(default))
    };
    let units = match present(&a.units).map(Units::parse) {
        None => Units::default(),
        Some(Some(units)) => units,
        Some(None) => return Err(at.invalid("anchorUnits")),
    };
    let alignment = match present(&a.horizontal_alignment).map(Alignment::parse) {
        None => Alignment::default(),
        Some(Some(alignment)) => alignment,
        Some(None) => return Err(at.invalid("anchorHorizontalAlignment")),
    };
    let ignore = flag(&a.ignore_if_not_present, "anchorIgnoreIfNotPresent", false)?;
    let case_sensitive = flag(&a.case_sensitive, "anchorCaseSensitive", false)?;
    let whole_word = flag(&a.match_whole_word, "anchorMatchWholeWord", false)?;
    let allow_white_space = flag(
        &a.allow_white_space,
        "anchorAllowWhiteSpaceInCharacters",
        true,
    )?;
    Ok(AnchorSpec {
        text: text.to_owned(),
        x_offset: offset(&a.x_offset, "anchorXOffset")?,
        y_offset: offset(&a.y_offset, "anchorYOffset")?,
        units,
        ignore_if_not_present: ignore,
        case_sensitive,
        whole_word,
        allow_white_space,
        alignment,
        only_document,
    })
}

// -------------------------------------------------------------- helpers

/// The path of an item (`signHereTabs[2]`, `radioGroupTabs[0].radios[1]`).
struct Prefix(String);

impl Prefix {
    /// `INVALID_REQUEST_PARAMETER` naming the field under this path.
    fn invalid(&self, field: &str) -> TabError {
        TabError::Invalid {
            path: format!("{}.{field}", self.0),
        }
    }
}

/// A field as sent, with an empty string read as not sent.
fn present(raw: &Option<String>) -> Option<&str> {
    raw.as_deref().filter(|s| !s.is_empty())
}

/// A boolean sent as `true` or `false`, in any case.
fn opt_bool(raw: &Option<String>, at: &Prefix, field: &str) -> Result<Option<bool>, TabError> {
    match present(raw) {
        None => Ok(None),
        Some(s) if s.eq_ignore_ascii_case("true") => Ok(Some(true)),
        Some(s) if s.eq_ignore_ascii_case("false") => Ok(Some(false)),
        Some(_) => Err(at.invalid(field)),
    }
}

/// A whole number of digits only, from 0 to [`CALLER_ID_MAX`].
fn opt_count(raw: &Option<String>, at: &Prefix, field: &str) -> Result<Option<u32>, TabError> {
    let Some(s) = present(raw) else {
        return Ok(None);
    };
    // Leading zeros are accepted here, unlike in caller IDs.
    if s.len() > 10 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(at.invalid(field));
    }
    s.parse::<u32>()
        .ok()
        .filter(|n| *n <= CALLER_ID_MAX)
        .map(Some)
        .ok_or_else(|| at.invalid(field))
}

/// A required whole number, as [`opt_count`] reads it.
fn count(raw: &Option<String>, at: &Prefix, field: &str) -> Result<u32, TabError> {
    opt_count(raw, at, field)?.ok_or_else(|| at.invalid(field))
}

/// A `width` or `height`: a whole number from 1 to 10,000.
fn opt_size(raw: &Option<String>, at: &Prefix, field: &str) -> Result<Option<u32>, TabError> {
    match opt_count(raw, at, field)? {
        Some(n) if !(MIN_SIZE..=MAX_SIZE).contains(&n) => Err(at.invalid(field)),
        n => Ok(n),
    }
}

/// A decimal number: an optional `-`, digits, and an optional `.` with
/// digits (spec §5.3).
fn is_decimal(s: &str) -> bool {
    let digits = s.strip_prefix('-').unwrap_or(s);
    let (whole, fraction) = match digits.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (digits, None),
    };
    let all_digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    all_digits(whole) && fraction.is_none_or(all_digits)
}

/// A decimal number of [`is_decimal`]'s shape that is finite as `f64`.
fn parse_decimal(s: &str) -> Option<f64> {
    if !is_decimal(s) {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Shows a text by its length only.
struct Len<'a>(&'a str);

impl fmt::Debug for Len<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "len({})", self.0.len())
    }
}

/// Shows an optional text by its length only.
struct OptLen<'a>(&'a Option<String>);

impl fmt::Debug for OptLen<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            None => f.write_str("None"),
            Some(s) => write!(f, "len({})", s.len()),
        }
    }
}
