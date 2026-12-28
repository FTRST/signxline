//! `transformPdfFields` (Plan 1.4b spec §7.2, §7.3, D-0147): the tab type a
//! form field's name asks for, the recipient of the transformed tabs, and
//! the tabs a document's form fields make.
//!
//! Pure functions of plain data: the worker reads the fields with the PDF
//! library and hands them over as [`FieldRecord`]s. No field name, value,
//! tooltip or option leaves its place: the types that hold one show
//! lengths only, and an error names a field by its index in the
//! `form_fields` reply, never by its name.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use super::{
    Len, ListItemInput, MAX_SIZE, MIN_SIZE, OptLen, RadioInput, Tab, TabContext, TabError,
    TabInput, TabSwitches, TabType, check_tab, present, value_check,
};
use crate::geometry::{Rect, round_px};

// ---------------------------------------------------------------- fields

/// One widget of a form field, as the worker read it (the library's
/// `FormField` as plain data).
#[derive(Clone, PartialEq)]
pub struct FieldRecord {
    /// The full name, parts joined with `.`; empty when none has a name.
    pub name: String,
    pub tooltip: Option<String>,
    pub kind: FieldRecordKind,
    /// From 1.
    pub page: u32,
    /// In points of the displayed frame, top-left origin.
    pub bounds: Rect,
    pub value: Option<String>,
    pub default_value: Option<String>,
    pub read_only: bool,
    pub required: bool,
    pub hidden: bool,
}

impl fmt::Debug for FieldRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FieldRecord")
            .field("name", &Len(&self.name))
            .field("tooltip", &OptLen(&self.tooltip))
            .field("kind", &self.kind)
            .field("page", &self.page)
            .field("bounds", &self.bounds)
            .field("value", &OptLen(&self.value))
            .field("default_value", &OptLen(&self.default_value))
            .field("read_only", &self.read_only)
            .field("required", &self.required)
            .field("hidden", &self.hidden)
            .finish()
    }
}

/// The kind of a form field, and what only that kind has.
#[derive(Clone, PartialEq)]
pub enum FieldRecordKind {
    Text {
        multiline: bool,
        max_length: Option<u32>,
    },
    CheckBox {
        /// The state in which the box is ticked; empty when unknown.
        on_state: String,
        checked: bool,
    },
    Radio {
        /// Tells the buttons of a group apart; empty when unknown.
        on_state: String,
        checked: bool,
    },
    Choice {
        /// Each option's export value and displayed text.
        options: Vec<(String, String)>,
        combo: bool,
        multi_select: bool,
    },
    PushButton,
    Signature {
        signed: bool,
    },
}

impl fmt::Debug for FieldRecordKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text {
                multiline,
                max_length,
            } => f
                .debug_struct("Text")
                .field("multiline", multiline)
                .field("max_length", max_length)
                .finish(),
            Self::CheckBox { on_state, checked } => f
                .debug_struct("CheckBox")
                .field("on_state", &Len(on_state))
                .field("checked", checked)
                .finish(),
            Self::Radio { on_state, checked } => f
                .debug_struct("Radio")
                .field("on_state", &Len(on_state))
                .field("checked", checked)
                .finish(),
            Self::Choice {
                options,
                combo,
                multi_select,
            } => f
                .debug_struct("Choice")
                .field("options", &options.len())
                .field("combo", combo)
                .field("multi_select", multi_select)
                .finish(),
            Self::PushButton => f.write_str("PushButton"),
            Self::Signature { signed } => {
                f.debug_struct("Signature").field("signed", signed).finish()
            }
        }
    }
}

// ------------------------------------------------------------- fragments

/// What a field's name asks for (spec §7.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fragment {
    /// A tab of this type; the flag is `optional` (`…Optional` fragments).
    Tab(TabType, bool),
    /// `IgnoreTransform`: no tab; the field is still removed.
    Ignore,
    /// A type outside the 18, named as the spec file names it.
    Refused(&'static str),
    /// No fragment: a data field.
    None,
}

/// The fragments of spec §7.2. Compared without regard to ASCII case.
const FRAGMENTS: [(&str, Fragment); 27] = [
    ("SignHere", Fragment::Tab(TabType::SignHere, false)),
    ("SignHereOptional", Fragment::Tab(TabType::SignHere, true)),
    ("InitialHere", Fragment::Tab(TabType::InitialHere, false)),
    (
        "InitialHereOptional",
        Fragment::Tab(TabType::InitialHere, true),
    ),
    ("DateSigned", Fragment::Tab(TabType::DateSigned, false)),
    ("FullName", Fragment::Tab(TabType::FullName, false)),
    ("FirstName", Fragment::Tab(TabType::FirstName, false)),
    ("LastName", Fragment::Tab(TabType::LastName, false)),
    ("EmailAddress", Fragment::Tab(TabType::EmailAddress, false)),
    ("Company", Fragment::Tab(TabType::Company, false)),
    ("Title", Fragment::Tab(TabType::Title, false)),
    ("Number", Fragment::Tab(TabType::Number, false)),
    ("Date", Fragment::Tab(TabType::Date, false)),
    ("Note", Fragment::Tab(TabType::Note, false)),
    ("List", Fragment::Tab(TabType::List, false)),
    ("Checkbox", Fragment::Tab(TabType::Checkbox, false)),
    ("Radio", Fragment::Tab(TabType::RadioGroup, false)),
    ("IgnoreTransform", Fragment::Ignore),
    ("EnvelopeID", Fragment::Refused("envelopeId")),
    ("SSN", Fragment::Refused("ssn")),
    ("ZIP5", Fragment::Refused("zip")),
    ("ZIP5DASH4", Fragment::Refused("zip")),
    ("Approve", Fragment::Refused("approve")),
    ("Decline", Fragment::Refused("decline")),
    ("View", Fragment::Refused("view")),
    ("SignerAttachment", Fragment::Refused("signerAttachment")),
    (
        "SignerAttachmentOptional",
        Fragment::Refused("signerAttachment"),
    ),
];

/// The longest fragment found anywhere in the name directly after
/// `Docusign` in any ASCII case or after `eSign` in exactly that case
/// (spec §7.2, D-0147). Of two equally long ones, the first in the name.
pub fn fragment(name: &str) -> Fragment {
    const DOCUSIGN: &[u8] = b"Docusign";
    const ESIGN: &[u8] = b"eSign";
    let bytes = name.as_bytes();
    let mut best: Option<(usize, Fragment)> = None;
    for rest in (0..bytes.len()).map(|start| &bytes[start..]) {
        let after = if starts_with_any_case(rest, DOCUSIGN) {
            &rest[DOCUSIGN.len()..]
        } else if rest.starts_with(ESIGN) {
            &rest[ESIGN.len()..]
        } else {
            continue;
        };
        for (text, found) in FRAGMENTS {
            let len = text.len();
            if starts_with_any_case(after, text.as_bytes()) && best.is_none_or(|(l, _)| len > l) {
                best = Some((len, found));
            }
        }
    }
    best.map_or(Fragment::None, |(_, found)| found)
}

/// Whether `s` starts with `prefix` in any ASCII case.
fn starts_with_any_case(s: &[u8], prefix: &[u8]) -> bool {
    s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

// ------------------------------------------------------------- recipient

/// A recipient of the envelope, as far as §7.3's choice needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecipientRef {
    pub recipient_id: u32,
    pub signer: bool,
    pub routing_order: u32,
}

/// The recipient of a document's transformed tabs (spec §7.3): the
/// document's `assignTabsToRecipientId`, which must name a signer; else
/// recipient 1 when it is a signer; else the first signer by routing order
/// and then `recipientId`.
pub fn transform_recipient(
    assign: Option<u32>,
    recipients: &[RecipientRef],
) -> Result<u32, TransformError> {
    let is_signer = |id: u32| recipients.iter().any(|r| r.recipient_id == id && r.signer);
    match assign {
        Some(id) if is_signer(id) => Ok(id),
        Some(_) => Err(TransformError::NotASigner),
        None if is_signer(1) => Ok(1),
        None => recipients
            .iter()
            .filter(|r| r.signer)
            .min_by_key(|r| (r.routing_order, r.recipient_id))
            .map(|r| r.recipient_id)
            .ok_or(TransformError::NotASigner),
    }
}

// ----------------------------------------------------------- sender tabs

/// What §7.3 needs of a tab the sender gave.
#[derive(Clone, PartialEq)]
pub struct SenderTab {
    pub tab_type: TabType,
    /// The sender gave a value or, for a `list`, selected an item.
    pub has_value: bool,
    /// A `list`'s item values; else empty.
    pub list_values: BTreeSet<String>,
}

impl fmt::Debug for SenderTab {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SenderTab")
            .field("tab_type", &self.tab_type)
            .field("has_value", &self.has_value)
            .field("list_values", &self.list_values.len())
            .finish()
    }
}

/// The sender's tabs that carry one `tabLabel`.
#[derive(Clone, Debug, PartialEq)]
pub enum SenderLabel {
    One(SenderTab),
    Several,
}

// ---------------------------------------------------------------- output

/// What a document's fields make.
#[derive(Clone, Default, PartialEq)]
pub struct Transformed {
    /// The transformed tabs, in the order of their first widget.
    pub tabs: Vec<Tab>,
    /// Label and checked value for sender tabs without a value; for a
    /// `list`, the value of the item to select.
    pub values_for_sender: Vec<(String, String)>,
    /// The labels that a field made no tab for, whether or not it gave a
    /// value.
    pub taken: BTreeSet<String>,
}

impl fmt::Debug for Transformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Transformed")
            .field("tabs", &self.tabs)
            .field("values_for_sender", &self.values_for_sender.len())
            .field("taken", &self.taken.len())
            .finish()
    }
}

/// Why a document's fields could not be transformed. Names a field by its
/// index, never by its name.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum TransformError {
    /// `NOT_IMPLEMENTED_IN_THIS_RELEASE`, naming the tab type.
    #[error("{tab_type} tabs are not implemented")]
    Refused { tab_type: &'static str },
    /// `ACCOUNT_LACKS_PERMISSIONS`: the account has turned the type off.
    #[error("{tab_type:?} tabs are turned off")]
    SwitchedOff { tab_type: TabType },
    /// `INVALID_REQUEST_PARAMETER`; the path is `fields[i]` or below it.
    #[error("{path} is not valid")]
    Invalid { path: String },
    /// `INVALID_REQUEST_PARAMETER`: the recipient asked for is not a
    /// signer, or the envelope has no signer.
    #[error("the transformed tabs have no signer to go to")]
    NotASigner,
}

/// A field that makes a tab, or the widgets of one radio group.
enum Item {
    One {
        index: usize,
        tab_type: TabType,
        optional: bool,
    },
    Group(usize),
}

/// The tabs a document's fields make (spec §7.2, §7.3), all for
/// `recipient`. Push buttons, hidden fields and `IgnoreTransform` fields
/// make none; a signed signature field is `Invalid`. A field whose name is
/// a key of `sender_labels` makes no tab: its value goes to the sender's
/// tab, after the check a sent value of that type gets (D-0147). Every tab
/// is checked as a sent one is, and keeps its widget's size; a widget whose
/// size rounds to zero makes none if its field has no fragment and is not
/// required.
///
/// A field that would make a tab of a type that `switches` turns off is
/// [`TransformError::SwitchedOff`]: without it the signer would be asked less
/// than the form asks.
///
/// Errors are found in two passes, labels and fragments first, then the
/// tab checks: with several failing fields, the error answered need not be
/// the one of the lowest index.
pub fn map_fields(
    document_id: u32,
    fields: &[FieldRecord],
    sender_labels: &BTreeMap<String, SenderLabel>,
    recipient: u32,
    switches: &TabSwitches,
) -> Result<Transformed, TransformError> {
    let mut out = Transformed::default();
    let mut items = Vec::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut group_of: BTreeMap<&str, usize> = BTreeMap::new();
    let mut given: BTreeMap<&str, String> = BTreeMap::new();

    for (i, field) in fields.iter().enumerate() {
        // A signed document is refused before the transform (spec §7.1); a
        // signed field here fails closed rather than being dropped.
        if matches!(field.kind, FieldRecordKind::Signature { signed: true }) {
            return Err(invalid(i, ""));
        }
        if field.hidden || field.kind == FieldRecordKind::PushButton {
            continue;
        }
        let found = fragment(&field.name);
        // An ignored field passes no value to a sender's tab either.
        if found == Fragment::Ignore {
            continue;
        }
        // READING: U+0000 in a field's text fails its document, as not every
        // database can store it.
        if holds_nul(field) {
            return Err(invalid(i, ""));
        }
        // A field without a name matches nothing: a radio group's stored
        // label is empty.
        let label = sender_labels
            .get(field.name.as_str())
            .filter(|_| !field.name.is_empty());
        if let Some(label) = label {
            out.taken.insert(field.name.clone());
            if let Some(value) = label_value(i, field, label)? {
                match given.get(field.name.as_str()) {
                    Some(v) if *v == value => {}
                    // Two widgets of one name with different values: nothing
                    // says which one the tab takes.
                    Some(_) => return Err(invalid(i, ".value")),
                    None => {
                        out.values_for_sender
                            .push((field.name.clone(), value.clone()));
                        given.insert(&field.name, value);
                    }
                }
            }
            continue;
        }
        // READING: a data field that rounds to no size shows nothing, so it
        // makes no tab, unless it has to be filled (D-0147).
        let empty = round_px(field.bounds.width) == 0 || round_px(field.bounds.height) == 0;
        if empty && found == Fragment::None && !field.required {
            continue;
        }
        let (tab_type, optional) = match found {
            Fragment::Tab(t, optional) => (t, optional),
            Fragment::None => (TabType::Text, false),
            Fragment::Ignore => continue,
            Fragment::Refused(tab_type) => return Err(TransformError::Refused { tab_type }),
        };
        if !switches.allows(tab_type) {
            return Err(TransformError::SwitchedOff { tab_type });
        }
        if tab_type == TabType::RadioGroup {
            if let Some(&g) = group_of.get(field.name.as_str()) {
                groups[g].push(i);
            } else {
                group_of.insert(field.name.as_str(), groups.len());
                items.push(Item::Group(groups.len()));
                groups.push(vec![i]);
            }
        } else {
            items.push(Item::One {
                index: i,
                tab_type,
                optional,
            });
        }
    }

    let documents = [document_id];
    for item in items {
        let tab = match item {
            Item::One {
                index,
                tab_type,
                optional,
            } => one_tab(&documents, recipient, fields, index, tab_type, optional)?,
            Item::Group(g) => radio_group(&documents, recipient, fields, &groups[g])?,
        };
        out.tabs.push(tab);
    }
    Ok(out)
}

/// §7.3's rules for a field whose name is a sender's label, the first that
/// applies deciding: the value to give that tab, if any.
fn label_value(
    i: usize,
    field: &FieldRecord,
    label: &SenderLabel,
) -> Result<Option<String>, TransformError> {
    let tab = match label {
        SenderLabel::Several => return Err(invalid(i, "")),
        SenderLabel::One(tab) => tab,
    };
    if !takes_value_from_sender(tab.tab_type) {
        return Err(invalid(i, ""));
    }
    if tab.has_value {
        return Ok(None);
    }
    let Some(value) = field_value(field) else {
        return Ok(None);
    };
    let passes = if tab.tab_type == TabType::List {
        tab.list_values.contains(&value)
    } else {
        value_check(tab.tab_type, &value)
    };
    if passes {
        Ok(Some(value))
    } else {
        Err(invalid(i, ".value"))
    }
}

/// Whether a sender's tab of this type may take a value (spec §7.3): not
/// the nine of §5.3, `numerical` (computed, §5.5), `checkbox` (no
/// `value`), nor `radioGroup` (the selection is on its radios, §5.2).
fn takes_value_from_sender(t: TabType) -> bool {
    t.value_settable()
        && !matches!(
            t,
            TabType::Numerical | TabType::Checkbox | TabType::RadioGroup
        )
}

/// The field's value: for a check box or radio its on-state when checked;
/// else the current value, or the default one. An empty one is none.
fn field_value(field: &FieldRecord) -> Option<String> {
    match &field.kind {
        FieldRecordKind::CheckBox { on_state, checked }
        | FieldRecordKind::Radio { on_state, checked } => {
            (*checked && !on_state.is_empty()).then(|| on_state.clone())
        }
        _ => present(&field.value)
            .or_else(|| present(&field.default_value))
            .map(str::to_owned),
    }
}

/// Whether a text of the field holds U+0000.
fn holds_nul(field: &FieldRecord) -> bool {
    let nul = |s: &str| s.contains('\0');
    let of_kind = match &field.kind {
        FieldRecordKind::CheckBox { on_state, .. } | FieldRecordKind::Radio { on_state, .. } => {
            nul(on_state)
        }
        FieldRecordKind::Choice { options, .. } => options.iter().any(|(e, d)| nul(e) || nul(d)),
        _ => false,
    };
    let texts = [&field.tooltip, &field.value, &field.default_value];
    of_kind || nul(&field.name) || texts.into_iter().flatten().any(|s| nul(s))
}

/// Whether the field is a check box or radio that is checked.
fn is_checked(field: &FieldRecord) -> bool {
    match field.kind {
        FieldRecordKind::CheckBox { checked, .. } | FieldRecordKind::Radio { checked, .. } => {
            checked
        }
        _ => false,
    }
}

/// A check box's or radio's on-state; empty for any other kind.
fn on_state(field: &FieldRecord) -> String {
    match &field.kind {
        FieldRecordKind::CheckBox { on_state, .. } | FieldRecordKind::Radio { on_state, .. } => {
            on_state.clone()
        }
        _ => String::new(),
    }
}

/// The tab of one field, checked as a sent one, with its widget's size.
fn one_tab(
    documents: &[u32],
    recipient: u32,
    fields: &[FieldRecord],
    index: usize,
    tab_type: TabType,
    optional: bool,
) -> Result<Tab, TransformError> {
    let field = &fields[index];
    let (width, height) = widget_size(index, field)?;
    let value = field_value(field);
    let mut input = TabInput {
        document_id: Some(documents[0].to_string()),
        tab_label: Some(field.name.clone()),
        name: field.tooltip.clone(),
        locked: Some(field.read_only.to_string()),
        required: Some(field.required.to_string()),
        value: value.clone(),
        optional: optional.then(|| "true".to_owned()),
        ..TabInput::default()
    };
    [input.page_number, input.x_position, input.y_position] = position(field);
    if let FieldRecordKind::Text {
        max_length: Some(n),
        ..
    } = field.kind
    {
        input.max_length = Some(n.to_string());
    }
    if tab_type == TabType::Checkbox {
        input.selected = Some(is_checked(field).to_string());
    }
    if tab_type == TabType::List
        && let FieldRecordKind::Choice { options, .. } = &field.kind
    {
        let chosen = options
            .iter()
            .position(|(export, _)| Some(export) == value.as_ref());
        input.list_items = options
            .iter()
            .enumerate()
            .map(|(k, (export, display))| ListItemInput {
                text: Some(display.clone()),
                value: Some(export.clone()),
                selected: Some((chosen == Some(k)).to_string()),
            })
            .collect();
    }
    let ctx = TabContext {
        holder: recipient,
        documents,
        pages: None,
        index,
    };
    let mut tab =
        check_tab(tab_type, &input, &ctx).map_err(|e| field_error(e, tab_type, index, &[]))?;
    tab.width = Some(width);
    tab.height = Some(height);
    if tab_type == TabType::InitialHere {
        tab.props.unscaled = Some((width, height));
    }
    Ok(tab)
}

/// The `radioGroup` of the widgets that share a name: each a radio whose
/// value is its on-state, with its widget's size.
fn radio_group(
    documents: &[u32],
    recipient: u32,
    fields: &[FieldRecord],
    widgets: &[usize],
) -> Result<Tab, TransformError> {
    let first = widgets[0];
    let mut sizes = Vec::with_capacity(widgets.len());
    let mut radios = Vec::with_capacity(widgets.len());
    for &k in widgets {
        let field = &fields[k];
        sizes.push(widget_size(k, field)?);
        let [page_number, x_position, y_position] = position(field);
        radios.push(RadioInput {
            page_number,
            x_position,
            y_position,
            value: Some(on_state(field)),
            selected: Some(is_checked(field).to_string()),
            locked: Some(field.read_only.to_string()),
            required: Some(field.required.to_string()),
            ..RadioInput::default()
        });
    }
    let input = TabInput {
        document_id: Some(documents[0].to_string()),
        group_name: Some(fields[first].name.clone()),
        radios,
        ..TabInput::default()
    };
    let ctx = TabContext {
        holder: recipient,
        documents,
        pages: None,
        index: first,
    };
    let mut tab = check_tab(TabType::RadioGroup, &input, &ctx)
        .map_err(|e| field_error(e, TabType::RadioGroup, first, widgets))?;
    for (radio, (width, height)) in tab.props.radios.iter_mut().zip(sizes) {
        radio.width = width;
        radio.height = height;
    }
    Ok(tab)
}

/// The widget's page and top-left corner, rounded, as a request sends them.
fn position(field: &FieldRecord) -> [Option<String>; 3] {
    [
        Some(field.page.to_string()),
        Some(round_px(field.bounds.x).to_string()),
        Some(round_px(field.bounds.y).to_string()),
    ]
}

/// The widget's size, rounded (spec §5.4), within the limits of §5.3.
fn widget_size(index: usize, field: &FieldRecord) -> Result<(u32, u32), TransformError> {
    let side = |v: f64, name: &str| {
        u32::try_from(round_px(v))
            .ok()
            .filter(|n| (MIN_SIZE..=MAX_SIZE).contains(n))
            .ok_or_else(|| invalid(index, &format!(".{name}")))
    };
    Ok((
        side(field.bounds.width, "width")?,
        side(field.bounds.height, "height")?,
    ))
}

/// `Invalid` under the field's path.
fn invalid(index: usize, rest: &str) -> TransformError {
    TransformError::Invalid {
        path: format!("fields[{index}]{rest}"),
    }
}

/// A tab check's error with the field's path in place of the list's: a
/// radio's error names that radio's own field.
fn field_error(e: TabError, tab_type: TabType, index: usize, widgets: &[usize]) -> TransformError {
    let TabError::Invalid { path } = e else {
        // The one document is always the envelope's.
        return invalid(index, "");
    };
    let prefix = format!("{}[{index}]", tab_type.list_name());
    let rest = path.strip_prefix(&prefix).unwrap_or("");
    let radio = || {
        let (j, below) = rest.strip_prefix(".radios[")?.split_once(']')?;
        let k = widgets.get(j.parse::<usize>().ok()?)?;
        Some(invalid(*k, below))
    };
    radio().unwrap_or_else(|| invalid(index, rest))
}
