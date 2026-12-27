//! The rows of Plan 1.4b (spec §12): the preparation state of envelopes and
//! documents, each document's page list, tabs, anchor sources and cached
//! page images, and the JSON the store keeps for a tab's other fields and
//! an anchor.
//!
//! A tab's label, value and props and an anchor's text are values of the
//! document: `Debug` of [`TabRow`], [`SourceFields`] and [`AnchorSourceRow`]
//! shows none of them, and no error here names one.

use std::fmt;

use serde_json::{Map, Value, json};
use signxline_core::tabs::numerical::{
    Amount, CURRENCY_CODES, LocalePolicy, NEGATIVE_FORMATS, Numerical, POSITIVE_FORMATS,
    ValidationType,
};
use signxline_core::tabs::{Alignment, AnchorSpec, FontSize, ListItem, TabProps, TabType, Units};
use signxline_core::{BlobId, EnvelopeId, PageId, TabId};

use crate::StoreError;

/// An envelope's preparation state (spec §9.2, §9.3).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnvelopePrepRow {
    pub envelope_id_stamping: bool,
    /// The stored error: its code and the document it names. Both columns
    /// are set or neither (a `CHECK` on both drivers).
    pub preparation_error: Option<(String, u32)>,
    pub preparation_blocked: bool,
    pub completion_budget: Option<i64>,
}

/// A document's preparation state (spec §9.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentPrepRow {
    pub document_id: u32,
    pub transform_pdf_fields: bool,
    pub assign_tabs_to_recipient_id: Option<u32>,
    /// The working copy (spec §7), once a preparation wrote one.
    pub working_blob_id: Option<BlobId>,
    /// The build ID of the server that prepared it; `None` is "not
    /// prepared".
    pub prepared_build: Option<String>,
    /// Some only for flattened working copies.
    pub omitted_files: Option<u32>,
    pub page_count: Option<u32>,
}

/// One page of a document (spec §8.2): its displayed size in points, kept
/// as an exact `f64` on both drivers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageRow {
    pub document_id: u32,
    pub page: u32,
    pub page_id: PageId,
    pub width: f64,
    pub height: f64,
    pub rotation: u16,
}

/// What `insert_pages_if_none` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertPages {
    /// The list is stored.
    Inserted,
    /// A list was there already, and the opened blob is still the
    /// document's current one: read the stored list.
    ListExists,
    /// The document's current blob is no longer the opened one (or the
    /// document is gone): nothing was stored.
    BlobNotCurrent,
}

/// What a tab row is: a tab of one of the 18 types, or one radio of a
/// radio group (whose `parent_tab_id` is the group's `tab_id`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabKind {
    Tab(TabType),
    Radio,
}

const RADIO: &str = "radio";

impl TabKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Tab(t) => t.type_name(),
            Self::Radio => RADIO,
        }
    }

    pub(crate) fn parse(s: &str) -> Result<Self, StoreError> {
        if s == RADIO {
            return Ok(Self::Radio);
        }
        TabType::ALL
            .into_iter()
            .find(|t| t.type_name() == s)
            .map(Self::Tab)
            .ok_or_else(|| StoreError::Db("unknown tab type in the database".into()))
    }
}

/// Where a tab came from (spec §6.6, §7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabOrigin {
    /// Sent with a position, or detached from its anchor source.
    Fixed,
    /// Placed by preparation from the anchor source `source_id`.
    Anchor { source_id: TabId },
    /// Made from a form field of the document `document_id`.
    Transform { document_id: u32 },
}

impl TabOrigin {
    /// The `origin`, `anchor_source_id` and `transform_document_id` columns.
    pub(crate) fn to_db(self) -> (&'static str, Option<String>, Option<u32>) {
        match self {
            Self::Fixed => ("fixed", None, None),
            Self::Anchor { source_id } => ("anchor", Some(source_id.to_string()), None),
            Self::Transform { document_id } => ("transform", None, Some(document_id)),
        }
    }

    pub(crate) fn from_db(
        origin: &str,
        source: Option<TabId>,
        document: Option<u32>,
    ) -> Result<Self, StoreError> {
        match (origin, source, document) {
            ("fixed", None, None) => Ok(Self::Fixed),
            ("anchor", Some(source_id), None) => Ok(Self::Anchor { source_id }),
            ("transform", None, Some(document_id)) => Ok(Self::Transform { document_id }),
            _ => Err(StoreError::Db("bad tab origin in the database".into())),
        }
    }
}

/// A tab's page, top-left corner and size, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabPosition {
    pub page: u32,
    pub x: i64,
    pub y: i64,
    pub width: u32,
    pub height: u32,
}

impl TabPosition {
    /// All five columns set, or none.
    pub(crate) fn from_db(
        page: Option<u32>,
        x: Option<i64>,
        y: Option<i64>,
        width: Option<u32>,
        height: Option<u32>,
    ) -> Result<Option<Self>, StoreError> {
        match (page, x, y, width, height) {
            (Some(page), Some(x), Some(y), Some(width), Some(height)) => Ok(Some(Self {
                page,
                x,
                y,
                width,
                height,
            })),
            (None, None, None, None, None) => Ok(None),
            _ => Err(StoreError::Db("bad tab position in the database".into())),
        }
    }
}

/// A stored tab. A radio group has a `document_id` but no position, and
/// its `props.radios` is empty: each radio is a row of its own, of kind
/// [`TabKind::Radio`], whose `parent_tab_id` is the group's `tab_id`. The
/// group's own placement is never stored (it is only a copy of its first
/// radio's). `seq` is set by the store on insert: it keeps the order tabs
/// were made in, and `tabs` answers by it.
#[derive(Clone, PartialEq)]
pub struct TabRow {
    pub envelope_id: EnvelopeId,
    pub tab_id: TabId,
    pub recipient_id: u32,
    pub tab_type: TabKind,
    pub parent_tab_id: Option<TabId>,
    pub origin: TabOrigin,
    pub document_id: Option<u32>,
    pub position: Option<TabPosition>,
    pub label: String,
    pub value: String,
    /// What the sender had set, once a signer's finish has written over it:
    /// see [`SigningTx::fill_tabs`](crate::SigningTx::fill_tabs), the only
    /// writer. The other methods that take a row don't write it.
    pub original_value: Option<String>,
    pub locked: Option<bool>,
    pub required: Option<bool>,
    pub tab_order: Option<u32>,
    pub props: TabProps,
    pub seq: u64,
}

impl fmt::Debug for TabRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TabRow")
            .field("envelope_id", &self.envelope_id)
            .field("tab_id", &self.tab_id)
            .field("recipient_id", &self.recipient_id)
            .field("tab_type", &self.tab_type)
            .field("parent_tab_id", &self.parent_tab_id)
            .field("origin", &self.origin)
            .field("document_id", &self.document_id)
            .field("position", &self.position)
            .field("locked", &self.locked)
            .field("required", &self.required)
            .field("tab_order", &self.tab_order)
            .field("props", &format_args!(".."))
            .field("seq", &self.seq)
            .finish()
    }
}

/// The shape a tab row must have: a radio group has a document and no
/// position; every other row has both; a radio, and only a radio, has a
/// group; a radio group is never placed from an anchor (its radios are);
/// the props of a row never hold radios.
pub(crate) fn check_tab_row(t: &TabRow) -> Result<(), StoreError> {
    let group = t.tab_type == TabKind::Tab(TabType::RadioGroup);
    let radio = t.tab_type == TabKind::Radio;
    let anchored = matches!(t.origin, TabOrigin::Anchor { .. });
    let ok = t.document_id.is_some()
        && t.position.is_none() == group
        && t.parent_tab_id.is_some() == radio
        && !(group && anchored)
        && t.props.radios.is_empty();
    if ok {
        Ok(())
    } else {
        Err(StoreError::Db("a tab row of the wrong shape".into()))
    }
}

/// The state of an anchor source (spec §6.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceState {
    Pending,
    Placed,
    Absent,
    Deleted,
}

impl SourceState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Placed => "placed",
            Self::Absent => "absent",
            Self::Deleted => "deleted",
        }
    }

    pub(crate) fn parse(s: &str) -> Result<Self, StoreError> {
        match s {
            "pending" => Ok(Self::Pending),
            "placed" => Ok(Self::Placed),
            "absent" => Ok(Self::Absent),
            "deleted" => Ok(Self::Deleted),
            _ => Err(StoreError::Db("unknown anchor source state".into())),
        }
    }
}

/// The sent fields of an anchor source other than its anchor: what each
/// tab placed from it takes.
#[derive(Clone, Default, PartialEq)]
pub struct SourceFields {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub label: String,
    pub value: String,
    pub locked: Option<bool>,
    pub required: Option<bool>,
    pub tab_order: Option<u32>,
    pub props: TabProps,
    /// A form field of a transformed document has the `tabLabel` of this
    /// source or of a tab placed from it: a document change that places the
    /// anchor again has the fields read again (D-0147).
    pub meets_field: bool,
}

impl fmt::Debug for SourceFields {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SourceFields")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("locked", &self.locked)
            .field("required", &self.required)
            .field("tab_order", &self.tab_order)
            .field("props", &format_args!(".."))
            .field("meets_field", &self.meets_field)
            .finish()
    }
}

/// An anchor tab as sent (spec §6.6). `group_tab_id` is the group's
/// `tab_id` for an anchored radio.
#[derive(Clone, PartialEq)]
pub struct AnchorSourceRow {
    pub envelope_id: EnvelopeId,
    pub source_id: TabId,
    pub recipient_id: u32,
    pub group_tab_id: Option<TabId>,
    pub tab_type: TabKind,
    pub anchor: AnchorSpec,
    pub fields: SourceFields,
    pub state: SourceState,
}

impl fmt::Debug for AnchorSourceRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnchorSourceRow")
            .field("envelope_id", &self.envelope_id)
            .field("source_id", &self.source_id)
            .field("recipient_id", &self.recipient_id)
            .field("group_tab_id", &self.group_tab_id)
            .field("tab_type", &self.tab_type)
            .field("anchor", &format_args!(".."))
            .field("fields", &self.fields)
            .field("state", &self.state)
            .finish()
    }
}

/// A cached page image (spec §8.3), keyed by the blob that was rendered,
/// the page and the width in pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageImageRow {
    pub envelope_id: EnvelopeId,
    pub document_id: u32,
    pub rendered_blob_id: BlobId,
    pub page: u32,
    pub width: u32,
    pub height: u32,
    pub blob_id: BlobId,
}

/// Which tabs `tabs` reads. Each `Some` narrows; `pages` keeps a tab on
/// one of the pages, and a radio group one of whose radios is on one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabFilter {
    pub recipient: Option<u32>,
    pub document: Option<u32>,
    pub pages: Option<Vec<u32>>,
}

/// Whether `update_tab` detaches an anchor-placed tab from its source
/// (spec §6.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detach {
    No,
    /// `new_source_id` is the source's new ID when the tab holds the
    /// source's ID.
    Yes {
        new_source_id: TabId,
    },
}

/// Which placed tabs `delete_placed_tabs` deletes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placed {
    /// Every tab placed by an anchor (never a radio group, whose origin is
    /// not `anchor`); every source not `deleted` becomes `pending`.
    Anchors,
    /// The tabs transformed from this document's form fields.
    Transform(u32),
    /// Every transformed tab.
    AllTransform,
}

/// What `take_derived_blobs` takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Derived {
    /// The cached images and the working copy.
    All,
    /// The cached images only.
    Images,
}

/// The stored error from its two columns: both set, or neither.
pub(crate) fn prep_error_from_db(
    code: Option<String>,
    document: Option<u32>,
) -> Result<Option<(String, u32)>, StoreError> {
    match (code, document) {
        (Some(code), Some(document)) => Ok(Some((code, document))),
        (None, None) => Ok(None),
        _ => Err(StoreError::Db(
            "bad preparation error in the database".into(),
        )),
    }
}

/// A rotation as stored.
pub(crate) fn rotation_from_db(n: i64) -> Result<u16, StoreError> {
    u16::try_from(n).map_err(|_| StoreError::Db("bad rotation in the database".into()))
}

// ---------------------------------------------------------------- pages

/// Whether `given` has the count and the sizes of `stored` (in page order),
/// compared as exact `f64`s.
pub(crate) fn same_pages(stored: &[PageRow], given: &[PageRow]) -> bool {
    let mut given: Vec<&PageRow> = given.iter().collect();
    given.sort_by_key(|p| p.page);
    stored.len() == given.len()
        && stored
            .iter()
            .zip(given)
            .all(|(s, g)| s.page == g.page && s.width == g.width && s.height == g.height)
}

/// At least one row; every row names the call's document; the pages are
/// numbered 1 to n in order; no two share a `pageId`.
pub(crate) fn check_pages(document: u32, pages: &[PageRow]) -> Result<(), StoreError> {
    let mut ids = std::collections::HashSet::new();
    let ok = !pages.is_empty()
        && pages
            .iter()
            .zip(1u32..)
            .all(|(p, n)| p.document_id == document && p.page == n && ids.insert(p.page_id));
    if ok {
        Ok(())
    } else {
        Err(StoreError::Db("a page list of the wrong shape".into()))
    }
}

/// What an insert of a page list of `expected` rows that stored `inserted`
/// rows means: all of them is [`InsertPages::Inserted`]; none leaves the
/// caller to tell [`InsertPages::ListExists`] from
/// [`InsertPages::BlobNotCurrent`] (`None`); any other count is a list
/// mixed with one committed meanwhile, which fails closed with an error so
/// that the caller rolls back.
pub(crate) fn pages_inserted(
    inserted: u64,
    expected: usize,
) -> Result<Option<InsertPages>, StoreError> {
    match inserted {
        0 => Ok(None),
        n if usize::try_from(n).is_ok_and(|n| n == expected) => Ok(Some(InsertPages::Inserted)),
        _ => Err(StoreError::Db("a page list was stored meanwhile".into())),
    }
}

// ------------------------------------------------------------------ JSON

fn bad() -> StoreError {
    StoreError::Db("bad tab JSON in the database".into())
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a Value, StoreError> {
    v.get(key).ok_or_else(bad)
}

fn text(v: &Value, key: &str) -> Result<String, StoreError> {
    field(v, key)?.as_str().map(str::to_owned).ok_or_else(bad)
}

fn opt_text(v: &Value, key: &str) -> Result<Option<String>, StoreError> {
    match field(v, key)? {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        _ => Err(bad()),
    }
}

fn flag(v: &Value, key: &str) -> Result<bool, StoreError> {
    field(v, key)?.as_bool().ok_or_else(bad)
}

fn opt_flag(v: &Value, key: &str) -> Result<Option<bool>, StoreError> {
    match field(v, key)? {
        Value::Null => Ok(None),
        Value::Bool(b) => Ok(Some(*b)),
        _ => Err(bad()),
    }
}

/// A flag that rows written before it was added do not have: false there.
fn added_flag(v: &Value, key: &str) -> Result<bool, StoreError> {
    match v.get(key) {
        None => Ok(false),
        Some(b) => b.as_bool().ok_or_else(bad),
    }
}

/// A number that rows written before it was added do not have: none there.
fn added_u32(v: &Value, key: &str) -> Result<Option<u32>, StoreError> {
    match v.get(key) {
        None => Ok(None),
        Some(_) => opt_u32(v, key),
    }
}

fn opt_u32(v: &Value, key: &str) -> Result<Option<u32>, StoreError> {
    match field(v, key)? {
        Value::Null => Ok(None),
        n => n
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .map(Some)
            .ok_or_else(bad),
    }
}

fn int(v: &Value, key: &str) -> Result<i64, StoreError> {
    field(v, key)?.as_i64().ok_or_else(bad)
}

/// An `f64` as the text of its shortest exact form, so it reads back
/// exactly whatever the JSON parser of either database does with numbers.
fn f64_text(n: f64) -> String {
    n.to_string()
}

fn f64_of(v: &Value, key: &str) -> Result<f64, StoreError> {
    text(v, key)?
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
        .ok_or_else(bad)
}

fn opt_f64(v: &Value, key: &str) -> Result<Option<f64>, StoreError> {
    match field(v, key)? {
        Value::Null => Ok(None),
        _ => f64_of(v, key).map(Some),
    }
}

/// The name in `list` equal to `s`, as the list's `&'static str`.
fn listed(list: &'static [&'static str], s: &str) -> Result<&'static str, StoreError> {
    list.iter().copied().find(|n| *n == s).ok_or_else(bad)
}

/// The props as the store keeps them. Radios are rows of their own, so
/// props that hold any are refused.
pub(crate) fn props_to_json(p: &TabProps) -> Result<Value, StoreError> {
    if !p.radios.is_empty() {
        return Err(StoreError::Db(
            "radios are stored as rows of their own".into(),
        ));
    }
    let items: Vec<Value> = p
        .list_items
        .iter()
        .map(|i| json!({ "text": i.text, "value": i.value, "selected": i.selected }))
        .collect();
    Ok(json!({
        "name": p.name,
        "tooltip": p.tooltip,
        "scaleValue": p.scale_value.map(f64_text),
        "optional": p.optional,
        "selected": p.selected,
        "groupName": p.group_name,
        "listItems": items,
        "font": p.font,
        "fontSize": p.font_size.map(FontSize::as_str),
        "bold": p.bold,
        "maxLength": p.max_length,
        "numerical": p.numerical.as_ref().map(numerical_to_json),
        "fieldDocuments":p.field_documents, "fromField": p.from_field,"autoWidth":p.auto_width,"oneLine":p.one_line,
        "unscaledWidth": p.unscaled.map(|(width, _)| width),
        "unscaledHeight": p.unscaled.map(|(_, height)| height),
    }))
}

pub(crate) fn props_from_json(v: &Value) -> Result<TabProps, StoreError> {
    let list_items = field(v, "listItems")?
        .as_array()
        .ok_or_else(bad)?
        .iter()
        .map(|i| {
            Ok(ListItem {
                text: text(i, "text")?,
                value: text(i, "value")?,
                selected: flag(i, "selected")?,
            })
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
    let font_size = match opt_text(v, "fontSize")? {
        None => None,
        Some(s) => Some(
            FontSize::ALL
                .into_iter()
                .find(|f| f.as_str() == s)
                .ok_or_else(bad)?,
        ),
    };
    let numerical = match field(v, "numerical")? {
        Value::Null => None,
        n => Some(numerical_from_json(n)?),
    };
    Ok(TabProps {
        name: text(v, "name")?,
        tooltip: text(v, "tooltip")?,
        scale_value: opt_f64(v, "scaleValue")?,
        optional: opt_flag(v, "optional")?,
        selected: opt_flag(v, "selected")?,
        group_name: text(v, "groupName")?,
        radios: Vec::new(),
        list_items,
        font: opt_text(v, "font")?,
        font_size,
        bold: opt_flag(v, "bold")?,
        max_length: opt_u32(v, "maxLength")?,
        numerical,
        field_documents: v
            .get("fieldDocuments")
            .map(|ids| serde_json::from_value(ids.clone()).map_err(|_| bad()))
            .transpose()?
            .unwrap_or_default(),
        from_field: added_flag(v, "fromField")?,
        auto_width: added_flag(v, "autoWidth")?,
        one_line: added_flag(v, "oneLine")?,
        unscaled: added_u32(v, "unscaledWidth")?.zip(added_u32(v, "unscaledHeight")?),
    })
}

fn numerical_to_json(n: &Numerical) -> Value {
    json!({
        "value": n.value.map(|a| a.0),
        "min": n.min.0,
        "max": n.max.0,
        "validationType": n.validation_type.as_str(),
        "policy": {
            "culture": n.policy.culture,
            "currencyCode": n.policy.currency_code,
            "positive": n.policy.positive,
            "negative": n.policy.negative,
            "longCurrency": n.policy.long_currency,
        },
        "currencyCode": n.currency_code,
        "positiveFormat": n.positive_format,
        "negativeFormat": n.negative_format,
    })
}

/// The names in force are looked up in the spec file's lists, so a name
/// the lists do not hold is an error, never a new `&'static str`.
fn numerical_from_json(v: &Value) -> Result<Numerical, StoreError> {
    let value = match field(v, "value")? {
        Value::Null => None,
        _ => Some(Amount(int(v, "value")?)),
    };
    let policy = field(v, "policy")?;
    Ok(Numerical {
        value,
        min: Amount(int(v, "min")?),
        max: Amount(int(v, "max")?),
        validation_type: match text(v, "validationType")?.as_str() {
            "number" => ValidationType::Number,
            "currency" => ValidationType::Currency,
            _ => return Err(bad()),
        },
        policy: LocalePolicy {
            culture: opt_text(policy, "culture")?,
            currency_code: opt_text(policy, "currencyCode")?,
            positive: opt_text(policy, "positive")?,
            negative: opt_text(policy, "negative")?,
            long_currency: flag(policy, "longCurrency")?,
        },
        currency_code: listed(&CURRENCY_CODES, &text(v, "currencyCode")?)?,
        positive_format: listed(&POSITIVE_FORMATS, &text(v, "positiveFormat")?)?,
        negative_format: listed(&NEGATIVE_FORMATS, &text(v, "negativeFormat")?)?,
    })
}

fn units_str(u: Units) -> &'static str {
    match u {
        Units::Pixels => "pixels",
        Units::Points => "points",
        Units::Inches => "inches",
        Units::Mms => "mms",
        Units::Cms => "cms",
    }
}

fn alignment_str(a: Alignment) -> &'static str {
    match a {
        Alignment::Left => "left",
        Alignment::Right => "right",
    }
}

pub(crate) fn anchor_to_json(a: &AnchorSpec) -> Value {
    json!({
        "text": a.text,
        "xOffset": f64_text(a.x_offset),
        "yOffset": f64_text(a.y_offset),
        "units": units_str(a.units),
        "ignoreIfNotPresent": a.ignore_if_not_present,
        "caseSensitive": a.case_sensitive,
        "wholeWord": a.whole_word,
        "allowWhiteSpace": a.allow_white_space,
        "alignment": alignment_str(a.alignment),
        "onlyDocument": a.only_document,
    })
}

pub(crate) fn anchor_from_json(v: &Value) -> Result<AnchorSpec, StoreError> {
    let units = text(v, "units")?;
    let alignment = text(v, "alignment")?;
    Ok(AnchorSpec {
        text: text(v, "text")?,
        x_offset: f64_of(v, "xOffset")?,
        y_offset: f64_of(v, "yOffset")?,
        // Exactly the names written above, never a case fold.
        units: [
            Units::Pixels,
            Units::Points,
            Units::Inches,
            Units::Mms,
            Units::Cms,
        ]
        .into_iter()
        .find(|u| units_str(*u) == units)
        .ok_or_else(bad)?,
        ignore_if_not_present: flag(v, "ignoreIfNotPresent")?,
        case_sensitive: flag(v, "caseSensitive")?,
        whole_word: flag(v, "wholeWord")?,
        allow_white_space: flag(v, "allowWhiteSpace")?,
        alignment: [Alignment::Left, Alignment::Right]
            .into_iter()
            .find(|a| alignment_str(*a) == alignment)
            .ok_or_else(bad)?,
        only_document: opt_u32(v, "onlyDocument")?,
    })
}

pub(crate) fn fields_to_json(f: &SourceFields) -> Result<Value, StoreError> {
    let mut m = Map::new();
    m.insert("width".into(), json!(f.width));
    m.insert("height".into(), json!(f.height));
    m.insert("label".into(), json!(f.label));
    m.insert("value".into(), json!(f.value));
    m.insert("locked".into(), json!(f.locked));
    m.insert("required".into(), json!(f.required));
    m.insert("tabOrder".into(), json!(f.tab_order));
    m.insert("props".into(), props_to_json(&f.props)?);
    m.insert("meetsField".into(), json!(f.meets_field));
    Ok(Value::Object(m))
}

pub(crate) fn fields_from_json(v: &Value) -> Result<SourceFields, StoreError> {
    Ok(SourceFields {
        width: opt_u32(v, "width")?,
        height: opt_u32(v, "height")?,
        label: text(v, "label")?,
        value: text(v, "value")?,
        locked: opt_flag(v, "locked")?,
        required: opt_flag(v, "required")?,
        tab_order: opt_u32(v, "tabOrder")?,
        props: props_from_json(field(v, "props")?)?,
        meets_field: added_flag(v, "meetsField")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_props() -> TabProps {
        TabProps {
            name: "n".into(),
            tooltip: "t".into(),
            scale_value: Some(1.5),
            optional: Some(true),
            selected: Some(false),
            group_name: "G".into(),
            radios: Vec::new(),
            list_items: vec![ListItem {
                text: "a".into(),
                value: "b".into(),
                selected: true,
            }],
            font: Some("Arial".into()),
            font_size: Some(FontSize::Size12),
            bold: Some(true),
            max_length: Some(40),
            numerical: Some(Numerical {
                value: Some(Amount(-12_345)),
                min: Amount(-99_999_999_999),
                max: Amount(99_999_999_999),
                validation_type: ValidationType::Currency,
                policy: LocalePolicy {
                    culture: Some("fr".into()),
                    currency_code: Some("EUR".into()),
                    positive: None,
                    negative: Some("Default".into()),
                    long_currency: true,
                },
                currency_code: "EUR",
                positive_format: POSITIVE_FORMATS[1],
                negative_format: NEGATIVE_FORMATS[2],
            }),
            from_field: true,
            field_documents: vec![1, 3],
            auto_width: true,
            one_line: false,
            unscaled: Some((80, 60)),
        }
    }

    #[test]
    fn props_roundtrip_through_json() {
        let p = full_props();
        // Through text, as SQLite keeps it.
        let back: Value = serde_json::from_str(&props_to_json(&p).unwrap().to_string()).unwrap();
        assert!(props_from_json(&back).unwrap() == p);
        let empty = TabProps::default();
        let mut stored = props_to_json(&empty).unwrap();
        assert!(props_from_json(&stored).unwrap() == empty);
        // As rows were written before these were added.
        for key in [
            "fieldDocuments",
            "fromField",
            "unscaledWidth",
            "unscaledHeight",
        ] {
            assert!(stored.as_object_mut().unwrap().remove(key).is_some());
        }
        assert!(props_from_json(&stored).unwrap() == empty);
    }

    #[test]
    fn source_fields_roundtrip_through_json() {
        let fields = SourceFields {
            label: "l".into(),
            meets_field: true,
            ..SourceFields::default()
        };
        assert!(fields_from_json(&fields_to_json(&fields).unwrap()).unwrap() == fields);
        // As rows were written before it was added.
        let mut stored = fields_to_json(&fields).unwrap();
        assert!(
            stored
                .as_object_mut()
                .unwrap()
                .remove("meetsField")
                .is_some()
        );
        assert!(!fields_from_json(&stored).unwrap().meets_field);
    }

    #[test]
    fn numerical_name_not_in_the_lists_is_refused() {
        let mut v = props_to_json(&full_props()).unwrap();
        v["numerical"]["currencyCode"] = json!("XYZ");
        assert!(matches!(props_from_json(&v), Err(StoreError::Db(_))));
    }

    #[test]
    fn props_with_radios_are_refused() {
        let mut p = full_props();
        p.radios.push(signxline_core::tabs::Radio {
            tab_id: TabId::new(),
            placement: signxline_core::tabs::Placement::Fixed {
                document_id: 1,
                page: 1,
                x: 1,
                y: 1,
            },
            width: 12,
            height: 12,
            value: "v".into(),
            selected: false,
            locked: None,
            required: None,
        });
        assert!(props_to_json(&p).is_err());
    }

    #[test]
    fn anchor_offsets_read_back_exactly() {
        let a = AnchorSpec {
            text: "Sign here".into(),
            x_offset: 0.1 + 0.2,
            y_offset: -595.2800000000001,
            units: Units::Mms,
            ignore_if_not_present: true,
            case_sensitive: false,
            whole_word: true,
            allow_white_space: false,
            alignment: Alignment::Right,
            only_document: Some(3),
        };
        let back: Value = serde_json::from_str(&anchor_to_json(&a).to_string()).unwrap();
        let read = anchor_from_json(&back).unwrap();
        assert!(read == a);
        assert_eq!(read.x_offset.to_bits(), a.x_offset.to_bits());
    }
}
