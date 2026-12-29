//! Tab intake (Plan 1.4b spec §4, §5, Task 9b): the `tabs` of a signer in
//! `POST /envelopes` and in `POST` and `PUT …/recipients`, read from the
//! request's JSON into core's [`TabInput`], refused where this release does
//! not build what they ask, checked by [`check_tab`], and turned into the
//! store's rows.
//!
//! **Reading.** [`parse_tabs`] reads one signer's `tabs` object. A non-empty
//! list of [`REFUSED_TAB_LISTS`], and a field of [`REFUSED_TAB_FIELDS`] whose
//! value asks for something (`stampType` other than `signature`,
//! `senderRequired` when true), are `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming
//! the list or the field, for the whole call. A value of the wrong JSON type
//! is `INVALID_REQUEST_BODY` with its path, and a radio group without radios
//! `INVALID_REQUEST_PARAMETER`, both for the whole call, before any tab is
//! checked. JSON numbers reach core as their JSON text, never reformatted, so
//! core decides what a `10.0` is. Other fields are unknown and ignored. A
//! group's `tooltip` is only noted ([`ParsedTabs::tooltip`]) for the
//! handler's log of ignored fields ([`TOOLTIP_FIELD`]).
//!
//! **Who.** Tabs belong to signers. Non-empty `tabs` on a carbon copy fail
//! that recipient with `INVALID_REQUEST_PARAMETER`; on a certified delivery
//! they are ignored ([`recipient_tabs`]).
//!
//! **Checking.** [`plan`] checks one signer's items with core, each with its
//! index (the path of an error comes from it), and refuses a second radio
//! group with the same `groupName` (byte for byte) and `documentId` on the
//! recipient, in the request or beside the stored ones. With `leave_held`
//! (`PUT …/recipients`, plan reading 6) it first leaves out the items the
//! recipient already holds. It then builds the rows ([`TabWrites`]): a
//! fixed tab is a `tab` row, an anchor tab a `pending` anchor source, a
//! radio group a row of its own and one row or source per radio. A group's
//! own placement is a copy of its first radio's: it is never placed or
//! counted, only its radios are. [`check_rows`] checks what the store does
//! not: every row is the recipient's, a radio lies on its group's document,
//! and an anchored radio's group is the source's recipient's and its search
//! is limited to that group's document. Last come the envelope's limits:
//! 10,000 tabs and 100 distinct anchor queries.
//!
//! **After the send** (spec §5.7, §9.4, plan reading 6, Task 9d). Tabs go
//! only to a holder still `created`; for any other, an item with tabs left
//! to add is `ENVELOPE_INVALID_STATUS` ([`EnvelopeTabs::draft`]). The rows
//! [`plan`] made are then placed inline by [`place_after_send`], with no
//! transaction open: `Open` on each document they need that has no stored
//! pages, `FindAnchors` for their anchors on the working copy or the
//! original, and the fixed-tab check, through the preparer in
//! [`PrepareMode::AfterSend`] within `api.send_budget_secs`. No signature
//! check, transform, stamp check or working copy runs. It gives the rows to
//! write, the placed anchor tabs, the sources' states and the pages it
//! opened ([`PlacedTabs`]), or the item's error; `write.rs` writes them in
//! the call's one compare-and-set transaction.
//!
//! **The tab operations** (Task 11, spec §5.6, §5.7, §9.4). `GET
//! …/recipients/{recipientId}/tabs` and `GET …/documents/{documentId}/tabs`
//! answer stored tabs with only the properties each type's definition in
//! the spec file declares ([`tab_json`]); [`embed`] puts them in the
//! signers of `include_tabs=true` and `include=recipients,tabs`. `POST`,
//! `PUT` and `DELETE …/recipients/{recipientId}/tabs` change one signer's
//! tabs item by item, an item's error answered on it (D-0006), in one
//! write with one audit event (`add_tabs`, `update_tabs`, `delete_tabs`);
//! a call that writes nothing writes no event. After the send a `POST`
//! places its tabs inline as `POST …/recipients` does, and a `PUT` that
//! moves a tab onto a document without stored pages opens it first: both
//! write at the version of their first read.
//!
//! **Form data** (Task 11a, spec §5.8). `GET …/envelopes/{envelopeId}/form_data`
//! answers one item per tab of each recipient ([`form_data_items`]), read
//! from that recipient's tabs as `GET …/recipients/{recipientId}/tabs`
//! answers them, in one read transaction that writes nothing.
//!
//! Nothing here names a value: errors carry item paths (`textTabs[2]`,
//! `radioGroupTabs[0].value`) and IDs only, and every type that holds request
//! text has a hand-written `Debug` of lengths and IDs.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, Request, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use signxline_core::envelope::{EnvelopeStatus, RecipientKind, caller_id};
use signxline_core::geometry::PageBox;
use signxline_core::tabs::anchor::queries;
use signxline_core::tabs::numerical::{
    LocalePolicy, MAX_AMOUNT, MIN_AMOUNT, Numerical, NumericalInput, stored_text,
};
use signxline_core::tabs::{
    Alignment, AnchorInput, AnchorSpec, ListItemInput, MAX_ITEMS_IN_TAB, MAX_TABS_PER_ENVELOPE,
    MAX_TABS_PER_REQUEST, Placement, REFUSED_TAB_FIELDS, REFUSED_TAB_LISTS, RadioInput, SizeRule,
    Tab, TabContext, TabError, TabInput, TabProps, TabSwitches, TabType, Units, check_tab,
};
use signxline_core::{AccountId, EnvelopeId, PageId, TabId};
use signxline_store::{
    Account, AnchorSourceRow, BlobMeta, Detach, DocumentRow, PageRow, RecipientRow, SourceFields,
    SourceState, TabFilter, TabKind, TabOrigin, TabPosition, TabRow, Tx, Viewer,
};

use crate::account_settings::{Rules, require_tab};
use crate::envelopes::{
    PathParams, client_ip, optional_json_body, path_envelope_id, path_param, store_error,
};
use crate::error::{ApiError, ErrorDetails};
use crate::guard::Caller;
use crate::json::parse_json;
use crate::model::{bool_text, opt_date_time, shown_id};
use crate::names::{ContractType, RequestBody};
use crate::prepare::{
    AnchorSourceWork, Chosen, DocumentWork, FixedTabWork, PrepareMode, PrepareWork, PreparedInput,
    check_complete, invalid_on,
};
use crate::recipients::{RecipientsInput, RecipientsResponse, checked_id, takes_tabs};
use crate::signed_tabs::{Original, Originals};
use crate::state::ApiState;
use crate::write::{
    Change, Fresh, Held, PagesWrite, Retry, TabEdits, Target, corners_on, page_boxes,
    write_envelope_with,
};

/// The name a radio group's ignored `tooltip` is logged under, once per
/// account and process (spec §5.2, D-0005).
pub const TOOLTIP_FIELD: &str = "radioGroupTabs.tooltip";

/// The audit action of tabs added to a recipient by `POST` or
/// `PUT …/recipients`: the tabs by `tabId` and type only (spec §5.7).
pub const ADD_TABS_ACTION: &str = "add_tabs";

// ------------------------------------------------------------------ reading

/// One tab item of a request: its type, its index in its list, and its
/// fields as the request gave them. `Debug` shows the type, the index and
/// what [`TabInput`]'s own `Debug` shows (lengths), never a value.
#[derive(Clone)]
pub struct TabItem {
    pub tab_type: TabType,
    pub index: usize,
    pub input: TabInput,
    /// `localePolicy.useLongCurrencyFormat` was sent as neither `true` nor
    /// `false`: the item fails when it is checked.
    bad_long_currency: bool,
}

impl TabItem {
    /// An item that is alone in its list, as the console makes one.
    pub(crate) fn one(tab_type: TabType, input: TabInput) -> TabItem {
        TabItem {
            tab_type,
            index: 0,
            input,
            bad_long_currency: false,
        }
    }

    /// The item's path in the request (`textTabs[2]`).
    pub fn path(&self) -> String {
        format!("{}[{}]", self.tab_type.list_name(), self.index)
    }
}

impl fmt::Debug for TabItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TabItem")
            .field("tab_type", &self.tab_type)
            .field("index", &self.index)
            .field("input", &self.input)
            .field("bad_long_currency", &self.bad_long_currency)
            .finish()
    }
}

/// The tab items of one signer, in the order of [`TabType::ALL`], each list
/// in the order sent.
#[derive(Clone, Default)]
pub struct ParsedTabs {
    pub items: Vec<TabItem>,
    /// A radio group of these tabs carries a `tooltip` (accepted, not
    /// stored, logged by its name only).
    pub tooltip: bool,
}

impl ParsedTabs {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

impl fmt::Debug for ParsedTabs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParsedTabs")
            .field("items", &self.items)
            .field("tooltip", &self.tooltip)
            .finish()
    }
}

/// `INVALID_REQUEST_BODY` at `path`, a path of our own field names and
/// indices.
fn body_error(path: String) -> ApiError {
    ApiError::InvalidRequestBody { path: Some(path) }
}

/// Whether a value asks for something, as `crate::fields` reads one:
/// `null`, `false`, an empty list or object, and a string that is blank or
/// says `false` (trimmed, any ASCII case) ask for nothing.
fn asks(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(_) => true,
        Value::String(s) => {
            let s = s.trim();
            !(s.is_empty() || s.eq_ignore_ascii_case("false"))
        }
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
    }
}

/// `null` or an empty list.
fn empty_list(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

/// Whether `tabs` hold no tab: absent, `null`, or an object whose every
/// value is `null` or an empty list.
// READING: any other value (a list, a string, `{"textTabs": [{}]}`) holds
// tabs, so a carbon copy that sends it is refused (fail closed).
pub fn tabs_are_empty(tabs: Option<&Value>) -> bool {
    match tabs {
        None | Some(Value::Null) => true,
        Some(Value::Object(lists)) => lists.values().all(empty_list),
        Some(_) => false,
    }
}

/// A field that holds one value: `None` when absent or `null`; a string as
/// it is; a number as its JSON text; a boolean as `true` or `false`. A list
/// or an object is `INVALID_REQUEST_BODY` at the field's path.
fn scalar(fields: &Map<String, Value>, key: &str, at: &str) -> Result<Option<String>, ApiError> {
    match fields.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        // Never reformatted: `10.0` stays `10.0` (core refuses it where it
        // wants a whole number).
        Some(Value::Number(n)) => Ok(Some(n.to_string())),
        Some(Value::Bool(b)) => Ok(Some(b.to_string())),
        Some(_) => Err(body_error(format!("{at}.{key}"))),
    }
}

/// A field that holds a list: empty when absent or `null`.
fn list<'a>(fields: &'a Map<String, Value>, key: &str, at: &str) -> Result<&'a [Value], ApiError> {
    match fields.get(key) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(_) => Err(body_error(format!("{at}.{key}"))),
    }
}

/// An item of a list, which must be an object.
fn object<'a>(value: &'a Value, at: &str) -> Result<&'a Map<String, Value>, ApiError> {
    match value {
        Value::Object(fields) => Ok(fields),
        _ => Err(body_error(at.to_owned())),
    }
}

/// The first field of [`REFUSED_TAB_FIELDS`] whose value asks for something:
/// `stampType` other than `signature` (any case; absent, `null` and `""`
/// ask for nothing), every other one as [`asks`] reads it (so
/// `senderRequired` when it is true).
fn refuse_fields(fields: &Map<String, Value>) -> Result<(), ApiError> {
    for field in REFUSED_TAB_FIELDS {
        let Some(value) = fields.get(field) else {
            continue;
        };
        let refused = if field == "stampType" {
            !(value.is_null()
                || value
                    .as_str()
                    .is_some_and(|s| s.is_empty() || s.eq_ignore_ascii_case("signature")))
        } else {
            asks(value)
        };
        if refused {
            return Err(ApiError::NotImplementedInThisRelease { field });
        }
    }
    Ok(())
}

/// The anchor fields of a tab or a radio (spec §6.1).
fn anchor_input(fields: &Map<String, Value>, at: &str) -> Result<AnchorInput, ApiError> {
    let s = |key: &str| scalar(fields, key, at);
    Ok(AnchorInput {
        text: s("anchorString")?,
        x_offset: s("anchorXOffset")?,
        y_offset: s("anchorYOffset")?,
        units: s("anchorUnits")?,
        ignore_if_not_present: s("anchorIgnoreIfNotPresent")?,
        case_sensitive: s("anchorCaseSensitive")?,
        match_whole_word: s("anchorMatchWholeWord")?,
        allow_white_space: s("anchorAllowWhiteSpaceInCharacters")?,
        horizontal_alignment: s("anchorHorizontalAlignment")?,
    })
}

/// One radio of a group.
fn radio_input(value: &Value, at: &str) -> Result<RadioInput, ApiError> {
    let fields = object(value, at)?;
    // READING: the refused fields are refused on a radio too, although the
    // spec file's `radio` declares few of them (fail closed).
    refuse_fields(fields)?;
    let s = |key: &str| scalar(fields, key, at);
    Ok(RadioInput {
        tab_id: s("tabId")?,
        page_number: s("pageNumber")?,
        x_position: s("xPosition")?,
        y_position: s("yPosition")?,
        anchor: anchor_input(fields, at)?,
        value: s("value")?,
        selected: s("selected")?,
        locked: s("locked")?,
        required: s("required")?,
    })
}

/// One item of a list.
fn list_item_input(value: &Value, at: &str) -> Result<ListItemInput, ApiError> {
    let fields = object(value, at)?;
    let s = |key: &str| scalar(fields, key, at);
    Ok(ListItemInput {
        text: s("text")?,
        value: s("value")?,
        selected: s("selected")?,
    })
}

/// The numerical fields of a `numericalTabs` tab (spec §5.5), and whether
/// `localePolicy.useLongCurrencyFormat` was sent as something other than
/// `true` or `false` (in any case, as a boolean or a string).
fn numerical_input(
    fields: &Map<String, Value>,
    at: &str,
) -> Result<(NumericalInput, bool), ApiError> {
    let s = |key: &str| scalar(fields, key, at);
    let mut bad_long_currency = false;
    let locale_policy = match fields.get("localePolicy") {
        None | Some(Value::Null) => LocalePolicy::default(),
        Some(Value::Object(policy)) => {
            let at = format!("{at}.localePolicy");
            let p = |key: &str| scalar(policy, key, &at);
            let long_currency = match p("useLongCurrencyFormat")?.as_deref() {
                None | Some("") => false,
                Some(v) if v.eq_ignore_ascii_case("true") => true,
                Some(v) if v.eq_ignore_ascii_case("false") => false,
                Some(_) => {
                    bad_long_currency = true;
                    false
                }
            };
            LocalePolicy {
                culture: p("cultureName")?,
                currency_code: p("currencyCode")?,
                positive: p("currencyPositiveFormat")?,
                negative: p("currencyNegativeFormat")?,
                long_currency,
            }
        }
        Some(_) => return Err(body_error(format!("{at}.localePolicy"))),
    };
    let input = NumericalInput {
        numerical_value: s("numericalValue")?,
        min_numerical_value: s("minNumericalValue")?,
        max_numerical_value: s("maxNumericalValue")?,
        validation_type: s("validationType")?,
        locale_policy,
    };
    Ok((input, bad_long_currency))
}

/// One tab item of type `tab_type` at `at`.
fn tab_item(
    tab_type: TabType,
    index: usize,
    fields: &Map<String, Value>,
    at: &str,
) -> Result<TabItem, ApiError> {
    let s = |key: &str| scalar(fields, key, at);
    let mut input = TabInput {
        tab_id: s("tabId")?,
        document_id: s("documentId")?,
        page_number: s("pageNumber")?,
        x_position: s("xPosition")?,
        y_position: s("yPosition")?,
        anchor: anchor_input(fields, at)?,
        tab_label: s("tabLabel")?,
        name: s("name")?,
        tooltip: s("tooltip")?,
        locked: s("locked")?,
        required: s("required")?,
        tab_order: s("tabOrder")?,
        recipient_id: s("recipientId")?,
        width: s("width")?,
        height: s("height")?,
        scale_value: s("scaleValue")?,
        value: s("value")?,
        font: s("font")?,
        font_size: s("fontSize")?,
        bold: s("bold")?,
        max_length: s("maxLength")?,
        optional: s("optional")?,
        selected: s("selected")?,
        group_name: s("groupName")?,
        radios: Vec::new(),
        list_items: Vec::new(),
        numerical: NumericalInput::default(),
    };
    let mut bad_long_currency = false;
    match tab_type {
        TabType::RadioGroup => {
            for (j, radio) in list(fields, "radios", at)?.iter().enumerate() {
                input
                    .radios
                    .push(radio_input(radio, &format!("{at}.radios[{j}]"))?);
            }
        }
        TabType::List => {
            for (k, item) in list(fields, "listItems", at)?.iter().enumerate() {
                input
                    .list_items
                    .push(list_item_input(item, &format!("{at}.listItems[{k}]"))?);
            }
        }
        TabType::Numerical => {
            let (numerical, bad) = numerical_input(fields, at)?;
            input.numerical = numerical;
            bad_long_currency = bad;
        }
        _ => {}
    }
    Ok(TabItem {
        tab_type,
        index,
        input,
        bad_long_currency,
    })
}

/// Reads one signer's `tabs` (module documentation). Every error is the
/// whole call's.
pub fn parse_tabs(tabs: Option<&Value>) -> Result<ParsedTabs, ApiError> {
    let lists = match tabs {
        None | Some(Value::Null) => return Ok(ParsedTabs::default()),
        Some(Value::Object(lists)) => lists,
        Some(_) => return Err(body_error("tabs".to_owned())),
    };
    // READING: a refused list counts as empty only when it is `null` or
    // `[]`; any other value is refused (fail closed).
    for name in REFUSED_TAB_LISTS {
        if lists.get(name).is_some_and(|v| !empty_list(v)) {
            return Err(ApiError::NotImplementedInThisRelease { field: name });
        }
    }
    let mut parsed = ParsedTabs::default();
    for tab_type in TabType::ALL {
        let name = tab_type.list_name();
        let items: &[Value] = match lists.get(name) {
            None | Some(Value::Null) => continue,
            Some(Value::Array(items)) => items,
            Some(_) => return Err(body_error(name.to_owned())),
        };
        for (index, item) in items.iter().enumerate() {
            let at = format!("{name}[{index}]");
            let fields = object(item, &at)?;
            refuse_fields(fields)?;
            let item = tab_item(tab_type, index, fields, &at)?;
            if tab_type == TabType::RadioGroup {
                // A group without radios refuses the whole call, before any
                // tab is checked (spec §5.7).
                if item.input.radios.is_empty() {
                    return Err(ApiError::InvalidParameterAt {
                        path: format!("{at}.radios"),
                    });
                }
                if fields
                    .get("tooltip")
                    .is_some_and(|t| !(t.is_null() || t.as_str() == Some("")))
                {
                    parsed.tooltip = true;
                }
            }
            parsed.items.push(item);
        }
    }
    Ok(parsed)
}

/// The tabs of a recipient of type `kind`: a signer's as [`parse_tabs`]
/// reads them; for a carbon copy none, or, when it sent some, the item's
/// `INVALID_REQUEST_PARAMETER`; for a certified delivery none, whatever it
/// sent. The outer error is the whole call's, the inner one the item's.
pub fn recipient_tabs(
    kind: RecipientKind,
    tabs: Option<&Value>,
) -> Result<Result<ParsedTabs, ApiError>, ApiError> {
    match kind {
        RecipientKind::Signer => parse_tabs(tabs).map(Ok),
        RecipientKind::CarbonCopy if tabs_are_empty(tabs) => Ok(Ok(ParsedTabs::default())),
        RecipientKind::CarbonCopy => Ok(Err(ApiError::InvalidParameterAt {
            path: "tabs".to_owned(),
        })),
        RecipientKind::CertifiedDelivery => Ok(Ok(ParsedTabs::default())),
    }
}

/// More than [`MAX_TABS_PER_REQUEST`] tab items in one request are
/// `INVALID_REQUEST_PARAMETER` for the whole call (D-0006, D-0145).
pub fn check_request_count(items: usize) -> Result<(), ApiError> {
    if items > MAX_TABS_PER_REQUEST {
        return Err(ApiError::InvalidRequestParameter);
    }
    Ok(())
}

/// Takes the `tabs` of every recipient of a definition (`POST /envelopes`):
/// those of the signers, read by [`parse_tabs`], one entry per signer in
/// the order sent. Every error is the create's: a carbon copy's tabs
/// (`INVALID_REQUEST_PARAMETER` at `recipients.carbonCopies[i].tabs`)
/// included. A certified delivery's are dropped.
pub fn take_definition_tabs(
    recipients: Option<&mut RecipientsInput>,
) -> Result<Vec<ParsedTabs>, ApiError> {
    let Some(recipients) = recipients else {
        return Ok(Vec::new());
    };
    let mut signers = Vec::new();
    let mut items = 0;
    let guests = recipients.in_person_signers.iter_mut().flatten();
    for signer in recipients.signers.iter_mut().flatten().chain(guests) {
        let parsed = parse_tabs(signer.tabs.take().as_ref())?;
        items += parsed.items.len();
        signers.push(parsed);
    }
    for (i, copy) in recipients.carbon_copies.iter_mut().flatten().enumerate() {
        if !tabs_are_empty(copy.tabs.take().as_ref()) {
            return Err(ApiError::InvalidParameterAt {
                path: format!("recipients.carbonCopies[{i}].tabs"),
            });
        }
    }
    for delivery in recipients.certified_deliveries.iter_mut().flatten() {
        delivery.tabs = None;
    }
    check_request_count(items)?;
    Ok(signers)
}

// ------------------------------------------------------------------ the rows

/// The rows a request adds: tabs (a radio group before its radios) and
/// `pending` anchor sources. `Debug` shows what the store rows' own
/// `Debug` shows: IDs, places and sizes, never a label, a value or an
/// anchor string.
#[derive(Clone, Default, PartialEq)]
pub struct TabWrites {
    pub tabs: Vec<TabRow>,
    pub sources: Vec<AnchorSourceRow>,
}

impl fmt::Debug for TabWrites {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TabWrites")
            .field("tabs", &self.tabs)
            .field("sources", &self.sources)
            .finish()
    }
}

/// The name of a row's type in an audit event.
fn kind_name(kind: TabKind) -> &'static str {
    match kind {
        TabKind::Tab(t) => t.type_name(),
        TabKind::Radio => "radio",
    }
}

/// How many tabs these rows count for (spec §5.3): every row but a radio
/// group's own (its radios count), and every `pending` source.
pub(crate) fn count_of(tabs: &[TabRow], sources: &[AnchorSourceRow]) -> usize {
    let group = TabKind::Tab(TabType::RadioGroup);
    tabs.iter().filter(|t| t.tab_type != group).count()
        + sources
            .iter()
            .filter(|s| s.state == SourceState::Pending)
            .count()
}

impl TabWrites {
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty() && self.sources.is_empty()
    }

    /// Adds `other`'s rows after these.
    pub fn extend(&mut self, other: TabWrites) {
        self.tabs.extend(other.tabs);
        self.sources.extend(other.sources);
    }

    /// How many tabs these rows count for ([`count_of`]).
    pub fn count(&self) -> usize {
        count_of(&self.tabs, &self.sources)
    }

    /// The details of the audit event of these rows, added to `holder`:
    /// each row and source as `tabId:type`, nothing else (spec §5.7).
    pub fn audit_details(&self, holder: u32) -> BTreeMap<String, String> {
        let rows = self.tabs.iter().map(|t| (t.tab_id, t.tab_type));
        let sources = self.sources.iter().map(|s| (s.source_id, s.tab_type));
        let tabs: Vec<String> = rows
            .chain(sources)
            .map(|(id, kind)| format!("{id}:{}", kind_name(kind)))
            .collect();
        BTreeMap::from([
            ("recipient_id".to_owned(), holder.to_string()),
            ("tabs".to_owned(), tabs.join(",")),
        ])
    }

    /// The rows of a checked tab that is not a radio group: a `tab` row for
    /// a fixed one, a `pending` source for an anchored one.
    fn push_tab(
        &mut self,
        envelope_id: EnvelopeId,
        holder: u32,
        tab: &Tab,
    ) -> Result<(), ApiError> {
        let (Some(width), Some(height)) = (tab.width, tab.height) else {
            return Err(ApiError::internal("tabs", &"a checked tab has no size"));
        };
        match &tab.placement {
            Placement::Fixed {
                document_id,
                page,
                x,
                y,
            } => self.tabs.push(TabRow {
                envelope_id,
                tab_id: tab.tab_id,
                recipient_id: holder,
                tab_type: TabKind::Tab(tab.tab_type),
                parent_tab_id: None,
                origin: TabOrigin::Fixed,
                document_id: Some(*document_id),
                position: Some(TabPosition {
                    page: *page,
                    x: *x,
                    y: *y,
                    width,
                    height,
                }),
                label: tab.label.clone(),
                value: tab.value.clone(),
                original_value: None,
                locked: tab.locked,
                required: tab.required,
                tab_order: tab.tab_order,
                props: tab.props.clone(),
                seq: 0,
            }),
            Placement::Anchor(spec) => self.sources.push(AnchorSourceRow {
                envelope_id,
                source_id: tab.tab_id,
                recipient_id: holder,
                group_tab_id: None,
                tab_type: TabKind::Tab(tab.tab_type),
                anchor: spec.clone(),
                fields: SourceFields {
                    width: Some(width),
                    height: Some(height),
                    label: tab.label.clone(),
                    value: tab.value.clone(),
                    locked: tab.locked,
                    required: tab.required,
                    tab_order: tab.tab_order,
                    props: tab.props.clone(),
                    meets_field: false,
                },
                state: SourceState::Pending,
            }),
        }
        Ok(())
    }

    /// The rows of a checked radio group on `document`: the group's row,
    /// with no position (its own placement is a copy and is never used),
    /// then one row per fixed radio and one `pending` source per anchored
    /// one. A radio keeps whether it is selected in its props.
    fn push_group(&mut self, envelope_id: EnvelopeId, holder: u32, document: u32, group: &Tab) {
        self.tabs.push(TabRow {
            envelope_id,
            tab_id: group.tab_id,
            recipient_id: holder,
            tab_type: TabKind::Tab(TabType::RadioGroup),
            parent_tab_id: None,
            origin: TabOrigin::Fixed,
            document_id: Some(document),
            position: None,
            label: group.label.clone(),
            value: group.value.clone(),
            original_value: None,
            locked: group.locked,
            required: group.required,
            tab_order: group.tab_order,
            props: TabProps {
                radios: Vec::new(),
                ..group.props.clone()
            },
            seq: 0,
        });
        for radio in &group.props.radios {
            let props = TabProps {
                selected: Some(radio.selected),
                ..TabProps::default()
            };
            match &radio.placement {
                Placement::Fixed {
                    document_id,
                    page,
                    x,
                    y,
                } => self.tabs.push(TabRow {
                    envelope_id,
                    tab_id: radio.tab_id,
                    recipient_id: holder,
                    tab_type: TabKind::Radio,
                    parent_tab_id: Some(group.tab_id),
                    origin: TabOrigin::Fixed,
                    document_id: Some(*document_id),
                    position: Some(TabPosition {
                        page: *page,
                        x: *x,
                        y: *y,
                        width: radio.width,
                        height: radio.height,
                    }),
                    label: String::new(),
                    value: radio.value.clone(),
                    original_value: None,
                    locked: radio.locked,
                    required: radio.required,
                    tab_order: None,
                    props,
                    seq: 0,
                }),
                Placement::Anchor(spec) => self.sources.push(AnchorSourceRow {
                    envelope_id,
                    source_id: radio.tab_id,
                    recipient_id: holder,
                    group_tab_id: Some(group.tab_id),
                    tab_type: TabKind::Radio,
                    anchor: spec.clone(),
                    fields: SourceFields {
                        width: Some(radio.width),
                        height: Some(radio.height),
                        label: String::new(),
                        value: radio.value.clone(),
                        locked: radio.locked,
                        required: radio.required,
                        tab_order: None,
                        props,
                        meets_field: false,
                    },
                    state: SourceState::Pending,
                }),
            }
        }
    }
}

/// What the store does not check of rows `holder` adds (brief point 6):
/// every row and source is of the envelope and of `holder`; a radio row
/// names a group row before it, of `holder`, and lies on that group's
/// document; an anchored radio's source names such a group and its search
/// is limited to that group's document; any other source is not a radio's
/// and searches every document. A row that breaks one is a fault of this
/// code, never of the request: `500`, nothing written.
pub fn check_rows(
    writes: &TabWrites,
    envelope_id: EnvelopeId,
    holder: u32,
) -> Result<(), ApiError> {
    let fault = |what: &'static str| Err(ApiError::internal("tabs", &what));
    let mut groups: BTreeMap<TabId, Option<u32>> = BTreeMap::new();
    for t in &writes.tabs {
        if t.envelope_id != envelope_id || t.recipient_id != holder {
            return fault("a tab row of another envelope or recipient");
        }
        match t.tab_type {
            TabKind::Tab(TabType::RadioGroup) => {
                if t.document_id.is_none() || t.position.is_some() {
                    return fault("a radio group of the wrong shape");
                }
                groups.insert(t.tab_id, t.document_id);
            }
            TabKind::Radio => {
                let on_its_document = t
                    .parent_tab_id
                    .and_then(|group| groups.get(&group))
                    .is_some_and(|document| document.is_some() && *document == t.document_id);
                if !on_its_document {
                    return fault("a radio off its group's document");
                }
            }
            TabKind::Tab(_) => {
                if t.parent_tab_id.is_some() {
                    return fault("a tab with a group");
                }
            }
        }
    }
    for s in &writes.sources {
        if s.envelope_id != envelope_id || s.recipient_id != holder {
            return fault("an anchor source of another envelope or recipient");
        }
        let ok = match (s.tab_type, s.group_tab_id) {
            (TabKind::Radio, Some(group)) => groups
                .get(&group)
                .is_some_and(|document| document.is_some() && s.anchor.only_document == *document),
            (TabKind::Tab(t), None) => t != TabType::RadioGroup && s.anchor.only_document.is_none(),
            _ => false,
        };
        if !ok {
            return fault("an anchor source off its group or of the wrong shape");
        }
    }
    Ok(())
}

// ----------------------------------------------------------------- checking

/// What a tab check knows of the envelope: its documents, the stored pages
/// of those that have them, and its stored tabs and anchor sources, as the
/// caller may see them.
pub struct EnvelopeTabs<'a> {
    pub envelope_id: EnvelopeId,
    /// The holder may take tabs (spec §5.7, Task 9d): the envelope is a
    /// draft, or it is sent and the holder is still `created` (its tabs are
    /// then placed inline, [`place_after_send`]). When false, an item with
    /// tabs left to add is `ENVELOPE_INVALID_STATUS`, before it is checked;
    /// one whose tabs are all held passes.
    // READING: the field keeps Task 9b's name `draft`, as the create
    // (`envelopes.rs`, not a file of Task 9d) builds it too; it now means
    // "the holder takes tabs". The create sets it true: its recipients are
    // all `created` before its send.
    pub draft: bool,
    pub documents: Vec<u32>,
    pub pages: &'a BTreeMap<u32, Vec<PageBox>>,
    pub tabs: &'a [TabRow],
    pub sources: &'a [AnchorSourceRow],
    /// The types that can be added.
    pub switches: TabSwitches,
}

/// A core refusal as the API's error: the path of the field, or the
/// document the caller named.
fn tab_error(e: TabError) -> ApiError {
    match e {
        TabError::Invalid { path } => ApiError::InvalidParameterAt { path },
        TabError::UnknownDocument(document_id) => ApiError::DocumentDoesNotExist { document_id },
    }
}

/// The `tabId` `sent` names, in the hyphenated form the API answers and in
/// any ASCII case (a client may send a GUID back upper-cased).
fn parse_id(sent: &str) -> Option<TabId> {
    // The other forms a UUID may be written in have other lengths.
    (sent.len() == 36).then(|| sent.parse().ok()).flatten()
}

/// Whether the recipient `holder` already holds this item (plan reading 6):
/// a tab whose `tabId` names one of its tabs or `pending` sources (answered
/// under that ID), or a group whose `groupName` (byte for byte) and
/// `documentId` it holds, every radio of the item carrying the `tabId` of a
/// radio or a `pending` source of that group.
// READING: a `tabId` counts as held in the hyphenated form the server
// answers, in any ASCII case; any other form is added as a new tab, its
// `tabId` ignored.
fn is_held(item: &TabItem, env: &EnvelopeTabs<'_>, holder: u32) -> bool {
    let pending = |s: &&AnchorSourceRow| s.state == SourceState::Pending;
    if item.tab_type != TabType::RadioGroup {
        let Some(sent) = item.input.tab_id.as_deref().and_then(parse_id) else {
            return false;
        };
        let own_tab = env
            .tabs
            .iter()
            .any(|t| t.recipient_id == holder && t.tab_id == sent);
        let own_source = env
            .sources
            .iter()
            .filter(pending)
            .any(|s| s.recipient_id == holder && s.source_id == sent);
        return own_tab || own_source;
    }
    let Some(document) = item
        .input
        .document_id
        .as_deref()
        .and_then(|d| caller_id(d).ok())
    else {
        return false;
    };
    let name = item.input.group_name.as_deref().unwrap_or_default();
    let group = env.tabs.iter().find(|t| {
        t.recipient_id == holder
            && t.tab_type == TabKind::Tab(TabType::RadioGroup)
            && t.document_id == Some(document)
            && t.props.group_name == name
    });
    let Some(group) = group else {
        return false;
    };
    let of_group = |sent: TabId| {
        env.tabs
            .iter()
            .any(|t| t.parent_tab_id == Some(group.tab_id) && t.tab_id == sent)
            || env
                .sources
                .iter()
                .filter(pending)
                .any(|s| s.group_tab_id == Some(group.tab_id) && s.source_id == sent)
    };
    !item.input.radios.is_empty()
        && item
            .input
            .radios
            .iter()
            .all(|r| r.tab_id.as_deref().and_then(parse_id).is_some_and(of_group))
}

/// The radio groups of `holder` among these rows, as (`groupName`,
/// `documentId`).
fn groups_of(tabs: &[TabRow], holder: u32) -> Vec<(String, u32)> {
    tabs.iter()
        .filter(|t| t.recipient_id == holder && t.tab_type == TabKind::Tab(TabType::RadioGroup))
        .filter_map(|t| Some((t.props.group_name.clone(), t.document_id?)))
        .collect()
}

/// Checks the tab items of the signer `holder` and builds their rows (module
/// documentation). `added` are the rows this call adds already, for other
/// recipients. With `leave_held`, the items `holder` holds are left out:
/// neither checked, added nor changed. Every error is the item's (on a
/// create, the create's), except a server fault.
pub fn plan(
    env: &EnvelopeTabs<'_>,
    added: &TabWrites,
    holder: u32,
    parsed: &ParsedTabs,
    leave_held: bool,
) -> Result<TabWrites, ApiError> {
    if parsed.is_empty() {
        return Ok(TabWrites::default());
    }
    let pages_of = |document: u32| env.pages.get(&document).cloned();
    let pages: &dyn Fn(u32) -> Option<Vec<PageBox>> = &pages_of;
    let mut groups = groups_of(env.tabs, holder);
    groups.extend(groups_of(&added.tabs, holder));
    let mut writes = TabWrites::default();
    for item in &parsed.items {
        if leave_held && is_held(item, env, holder) {
            continue;
        }
        if !env.draft {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        require_tab(&env.switches, item.tab_type)?;
        if item.bad_long_currency {
            return Err(ApiError::InvalidParameterAt {
                path: format!("{}.localePolicy.useLongCurrencyFormat", item.path()),
            });
        }
        let ctx = TabContext {
            holder,
            documents: &env.documents,
            pages: Some(pages),
            index: item.index,
        };
        let tab = check_tab(item.tab_type, &item.input, &ctx).map_err(tab_error)?;
        if item.tab_type != TabType::RadioGroup {
            writes.push_tab(env.envelope_id, holder, &tab)?;
            continue;
        }
        // Core has checked the group's `documentId`.
        let document = item
            .input
            .document_id
            .as_deref()
            .and_then(|d| caller_id(d).ok())
            .ok_or_else(|| ApiError::internal("tabs", &"a checked radio group has no document"))?;
        let pair = (tab.props.group_name.clone(), document);
        if groups.contains(&pair) {
            return Err(ApiError::InvalidParameterAt { path: item.path() });
        }
        groups.push(pair);
        writes.push_group(env.envelope_id, holder, document, &tab);
    }
    check_rows(&writes, env.envelope_id, holder)?;

    let total = count_of(env.tabs, env.sources) + added.count() + writes.count();
    if total > MAX_TABS_PER_ENVELOPE {
        return Err(ApiError::InvalidRequestParameter);
    }
    let specs: Vec<&AnchorSpec> = env
        .sources
        .iter()
        .filter(|s| s.state != SourceState::Deleted)
        .chain(&added.sources)
        .chain(&writes.sources)
        .map(|s| &s.anchor)
        .collect();
    if queries(&specs).is_err() {
        return Err(ApiError::InvalidRequestParameter);
    }
    Ok(writes)
}

/// Whether the envelope holds a tab or an anchor source that is not
/// `deleted`.
pub fn holds_tabs(tabs: &[TabRow], sources: &[AnchorSourceRow]) -> bool {
    !tabs.is_empty() || sources.iter().any(|s| s.state != SourceState::Deleted)
}

// ---------------------------------------------------------- after the send

/// What the tabs of one holder add (spec §5.7, §9.4): on a draft only its
/// rows ([`TabWrites`]); after the send also the anchor tabs placed inline,
/// the sources placed and absent, and the pages the call opened that the
/// rows rest on. `Debug` shows IDs, counts and what the rows' own `Debug`
/// shows, never a label, a value or an anchor string.
#[derive(Clone, Default)]
pub(crate) struct PlacedTabs {
    /// The rows and the sources, which are written `pending`.
    pub(crate) writes: TabWrites,
    /// The anchor tabs placed (origin `anchor`).
    pub(crate) placed: Vec<TabRow>,
    pub(crate) placed_sources: Vec<TabId>,
    pub(crate) absent_sources: Vec<TabId>,
    /// The pages of the documents this call opened that the rows need.
    pub(crate) pages: Vec<PagesWrite>,
}

impl fmt::Debug for PlacedTabs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pages: Vec<(u32, usize, usize)> = self
            .pages
            .iter()
            .map(|p| (p.document_id, p.pages.len(), p.checks.len()))
            .collect();
        f.debug_struct("PlacedTabs")
            .field("writes", &self.writes)
            .field("placed", &self.placed)
            .field("placed_sources", &self.placed_sources)
            .field("absent_sources", &self.absent_sources)
            .field("pages", &pages)
            .finish()
    }
}

impl PlacedTabs {
    /// The rows of a draft, which preparation places later.
    pub(crate) fn of(writes: TabWrites) -> PlacedTabs {
        PlacedTabs {
            writes,
            ..PlacedTabs::default()
        }
    }

    /// Adds `other`'s rows, placed tabs, sources' states and pages after
    /// these, one page list per document (Task 11: the items of one call
    /// make one write and one audit event).
    pub(crate) fn merge(&mut self, other: PlacedTabs) {
        self.writes.extend(other.writes);
        self.placed.extend(other.placed);
        self.placed_sources.extend(other.placed_sources);
        self.absent_sources.extend(other.absent_sources);
        for write in other.pages {
            match self
                .pages
                .iter_mut()
                .find(|p| p.document_id == write.document_id)
            {
                Some(known) => known.checks.extend(write.checks),
                None => self.pages.push(write),
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.writes.is_empty()
            && self.placed.is_empty()
            && self.placed_sources.is_empty()
            && self.absent_sources.is_empty()
            && self.pages.is_empty()
    }

    /// How many tabs these leave on the envelope once written: every row
    /// but a radio group's own, and every placed tab (a source placed or
    /// absent no longer counts).
    pub(crate) fn count(&self) -> usize {
        let group = TabKind::Tab(TabType::RadioGroup);
        let rows = self.writes.tabs.iter().filter(|t| t.tab_type != group);
        let pending = self
            .writes
            .sources
            .iter()
            .filter(|s| !self.placed_sources.contains(&s.source_id))
            .filter(|s| !self.absent_sources.contains(&s.source_id));
        rows.count() + pending.count() + self.placed.len()
    }

    /// The details of their audit event: [`TabWrites::audit_details`], and
    /// after it each placed tab with an ID of its own (the first tab of a
    /// source has the source's ID, which is listed already), as
    /// `tabId:type`.
    pub(crate) fn audit_details(&self, holder: u32) -> BTreeMap<String, String> {
        let mut details = self.writes.audit_details(holder);
        let listed: BTreeSet<TabId> = self
            .writes
            .tabs
            .iter()
            .map(|t| t.tab_id)
            .chain(self.writes.sources.iter().map(|s| s.source_id))
            .collect();
        let more: Vec<String> = self
            .placed
            .iter()
            .filter(|t| !listed.contains(&t.tab_id))
            .map(|t| format!("{}:{}", t.tab_id, kind_name(t.tab_type)))
            .collect();
        if !more.is_empty()
            && let Some(tabs) = details.get_mut("tabs")
        {
            for entry in more {
                if !tabs.is_empty() {
                    tabs.push(',');
                }
                tabs.push_str(&entry);
            }
        }
        details
    }

    /// These tabs as the write's own read finds the stored pages (`stored`):
    /// a document this call opened whose list a read has stored since the
    /// call's first read is not written again, and the tabs on it must lie
    /// on that list, else the item fails with `INVALID_REQUEST_PARAMETER`
    /// on that document (spec §9.4, Task 6's `ListExists`).
    pub(crate) fn checked_against(
        mut self,
        stored: &BTreeMap<u32, Vec<PageBox>>,
    ) -> Result<PlacedTabs, ApiError> {
        let mut kept = Vec::with_capacity(self.pages.len());
        for write in self.pages {
            match stored.get(&write.document_id) {
                Some(pages) if !corners_on(&write.checks, pages) => {
                    return Err(invalid_on(write.document_id));
                }
                Some(_) => {}
                None => kept.push(write),
            }
        }
        self.pages = kept;
        Ok(self)
    }
}

/// A document of a sent envelope as [`place_after_send`] needs it: its
/// current blob (its working copy, else its original), its stored pages,
/// the pages this call opened, and its bytes once read. `Debug` shows IDs,
/// counts and the bytes' length only.
struct SentDocument {
    document_id: u32,
    file_extension: String,
    blob: BlobMeta,
    stored: Option<Vec<PageBox>>,
    opened: Option<Vec<PageRow>>,
    bytes: Option<Bytes>,
}

impl fmt::Debug for SentDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SentDocument")
            .field("document_id", &self.document_id)
            .field("file_extension", &self.file_extension)
            .field("blob_id", &self.blob.id)
            .field("stored", &self.stored.as_ref().map(Vec::len))
            .field("opened", &self.opened.as_ref().map(Vec::len))
            .field("bytes_len", &self.bytes.as_ref().map(Bytes::len))
            .finish()
    }
}

impl SentDocument {
    /// Its pages: the stored ones, else those this call opened.
    fn pages(&self) -> Option<Vec<PageBox>> {
        self.stored
            .clone()
            .or_else(|| self.opened.as_deref().map(page_boxes))
    }

    /// Its current blob's bytes, read once per call, with no transaction
    /// open.
    async fn bytes(&mut self, state: &ApiState, account: &Account) -> Result<Bytes, ApiError> {
        if let Some(bytes) = &self.bytes {
            return Ok(bytes.clone());
        }
        let bytes = state
            .blobs
            .get(account, &self.blob)
            .await
            .map_err(|e| ApiError::internal("blob get", &e))?;
        let bytes = Bytes::from(bytes);
        self.bytes = Some(bytes.clone());
        Ok(bytes)
    }
}

/// A sent envelope's documents as [`place_after_send`] reads and keeps
/// them for one call: what one item's placement opened, the next one's
/// uses. `Debug` shows IDs and counts.
#[derive(Debug)]
pub(crate) struct SentEnvelope {
    pub(crate) envelope_id: EnvelopeId,
    documents: Vec<SentDocument>,
}

impl SentEnvelope {
    /// Reads, in `tx` (the call's first read), the current blob of each of
    /// `documents`, with the account and the `Viewer`; `stored` are their
    /// stored pages (`Held::pages`).
    // READING: after the send a document's stored list counts whatever
    // build stored it or marked the document (spec §9.4); only a document
    // without any stored page is opened.
    pub(crate) async fn read(
        tx: &mut (dyn Tx + '_),
        account: AccountId,
        viewer: &Viewer,
        envelope_id: EnvelopeId,
        documents: &[DocumentRow],
        stored: &BTreeMap<u32, Vec<PageBox>>,
    ) -> Result<SentEnvelope, ApiError> {
        let preps = tx
            .document_preps(
                account,
                viewer,
                envelope_id,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .map_err(store_error)?;
        let mut out = Vec::with_capacity(documents.len());
        for doc in documents {
            let current = preps
                .iter()
                .find(|p| p.document_id == doc.document_id)
                .and_then(|p| p.working_blob_id)
                .unwrap_or(doc.blob_id);
            let blob = tx
                .get_blob_meta(account, current)
                .await
                .map_err(store_error)?
                .ok_or_else(|| ApiError::internal("tabs", &"a document has no blob row"))?;
            out.push(SentDocument {
                document_id: doc.document_id,
                file_extension: doc.file_extension.clone(),
                blob,
                stored: stored.get(&doc.document_id).cloned(),
                opened: None,
                bytes: None,
            });
        }
        Ok(SentEnvelope {
            envelope_id,
            documents: out,
        })
    }

    /// The pages known now: the stored ones, and those this call opened.
    pub(crate) fn pages(&self) -> BTreeMap<u32, Vec<PageBox>> {
        self.documents
            .iter()
            .filter_map(|d| Some((d.document_id, d.pages()?)))
            .collect()
    }

    /// The pages this call opened of the documents that had none stored,
    /// each with the blob it opened, and no corner to check yet (Task 11).
    pub(crate) fn opened(&self) -> Vec<PagesWrite> {
        self.documents
            .iter()
            .filter(|d| d.stored.is_none())
            .filter_map(|d| {
                Some(PagesWrite {
                    document_id: d.document_id,
                    opened_blob: d.blob.id,
                    pages: d.opened.clone()?,
                    checks: Vec::new(),
                })
            })
            .collect()
    }

    fn find(&self, document_id: u32) -> Option<&SentDocument> {
        self.documents.iter().find(|d| d.document_id == document_id)
    }

    fn find_mut(&mut self, document_id: u32) -> Option<&mut SentDocument> {
        self.documents
            .iter_mut()
            .find(|d| d.document_id == document_id)
    }
}

/// Places the rows `writes` that [`plan`] made for `holder` on a sent
/// envelope (spec §9.4, plan reading 6), with no transaction open:
///
/// - the documents they need: a fixed tab's or radio's document, every
///   document for an anchor tab, the group's document for an anchored
///   radio;
/// - one request per document that needs one, through the preparer in
///   [`PrepareMode::AfterSend`] on the `Send` slot, before `deadline` (the
///   call's `api.send_budget_secs`): `Open` when it has no pages yet, and
///   `FindAnchors` with every query of these anchors when one may search
///   it;
/// - the fixed-tab check, and the anchors placed, against those pages.
///
/// `others` counts the envelope's tabs besides these (stored, and added by
/// the call before). Gives the rows to write, the placed tabs, the sources'
/// states and the pages the rows need that this call opened, or the item's
/// error (`ApiError::Internal` is a server fault and `ApiError::Busy` the
/// server's state when no render slot came free in time, each the whole
/// call's). The
/// pages it opens are kept in `sent` for the next item, whatever becomes of
/// this one. Task 11's `POST …/tabs` calls it too.
pub(crate) async fn place_after_send(
    state: &ApiState,
    account: &Account,
    sent: &mut SentEnvelope,
    holder: u32,
    writes: TabWrites,
    others: usize,
    deadline: tokio::time::Instant,
) -> Result<PlacedTabs, ApiError> {
    if writes.is_empty() {
        return Ok(PlacedTabs::default());
    }
    let fault = |what: &'static str| ApiError::internal("tabs", &what);
    check_rows(&writes, sent.envelope_id, holder)?;
    let group = TabKind::Tab(TabType::RadioGroup);
    let others = others + writes.tabs.iter().filter(|t| t.tab_type != group).count();
    if others > MAX_TABS_PER_ENVELOPE {
        return Err(ApiError::InvalidRequestParameter);
    }

    let mut needed: BTreeSet<u32> = BTreeSet::new();
    let mut fixed = Vec::new();
    for t in &writes.tabs {
        if let (Some(document_id), Some(p)) = (t.document_id, t.position) {
            needed.insert(document_id);
            fixed.push(FixedTabWork {
                tab_id: t.tab_id,
                document_id,
                page: p.page,
                x: p.x,
                y: p.y,
            });
        }
    }
    for s in &writes.sources {
        match s.anchor.only_document {
            Some(document_id) => {
                needed.insert(document_id);
            }
            None => needed.extend(sent.documents.iter().map(|d| d.document_id)),
        }
    }
    if needed.iter().any(|d| sent.find(*d).is_none()) {
        return Err(fault("a tab of no document of the envelope"));
    }

    let mut out = PlacedTabs::of(writes);
    let opens = needed
        .iter()
        .any(|d| sent.find(*d).is_some_and(|doc| doc.pages().is_none()));
    // When every page is known and no anchor is searched, the fixed-tab
    // check below is all, as on a draft.
    if !out.writes.sources.is_empty() || opens {
        let mut documents = Vec::with_capacity(needed.len());
        for document_id in &needed {
            let doc = sent
                .find_mut(*document_id)
                .ok_or_else(|| fault("a tab of no document of the envelope"))?;
            let bytes = doc.bytes(state, account).await?;
            let pages = doc.pages();
            documents.push(DocumentWork {
                input: PreparedInput {
                    document_id: *document_id,
                    file_extension: doc.file_extension.clone(),
                    bytes,
                },
                transform: false,
                assign_to: None,
                prepared: pages.is_some(),
                pages,
            });
        }
        let sources = out
            .writes
            .sources
            .iter()
            .map(|s| AnchorSourceWork {
                source_id: s.source_id,
                recipient_id: s.recipient_id,
                spec: s.anchor.clone(),
            })
            .collect();
        let work = PrepareWork {
            mode: PrepareMode::AfterSend,
            documents,
            sources,
            // Checked below, once the pages this call opened are kept.
            fixed: Vec::new(),
            // No `tabLabel` matching after the send: no transform runs.
            senders: Vec::new(),
            recipients: Vec::new(),
            switches: TabSwitches::ON,
            stored_tab_count: others,
            blocked: None,
        };
        let first = needed.first().copied().unwrap_or(0);
        // READING: one budget of `api.send_budget_secs` holds for the
        // worker work of the whole call, run under `run_until` as a send
        // does (#73, D-0149). When it ends while the work still waits for a
        // render slot, the server is busy: `ApiError::Busy`, which ends the
        // whole call with `503` and `Retry-After: 5` (every caller returns
        // it as it does `Internal`). When it ends while a worker is at
        // work, the item fails with `UNABLE_TO_LOAD_DOCUMENT` on its first
        // document (D-0006), and so does every later item that needs
        // worker work.
        // The budget may be spent before this item's work starts: then it
        // fails at once with `UNABLE_TO_LOAD_DOCUMENT`, whatever the worker
        // would answer: no slot was waited for.
        if tokio::time::Instant::now() >= deadline {
            return Err(ApiError::UnableToLoadDocument { document_id: first });
        }
        // The work counts against the account's share of the send slots
        // (#73, §1); a wait for that share is a wait for a slot.
        let run = crate::render::for_account(account.id, state.preparer.prepare(&work));
        let prepared = match crate::render::run_until(deadline, run).await {
            Ok(Ok(prepared)) => prepared,
            Ok(Err((err, _document_id))) => return Err(err),
            Err(crate::render::OutOfTime::NoSlot) => {
                tracing::warn!("no render slot came free within a call's budget");
                return Err(ApiError::Busy);
            }
            Err(crate::render::OutOfTime::Working) => {
                return Err(ApiError::UnableToLoadDocument { document_id: first });
            }
        };
        // Fails closed, whatever the preparer was.
        check_complete(&work, &prepared)?;
        if !prepared.working_copies.is_empty()
            || !prepared.transformed.is_empty()
            || !prepared.sender_values.is_empty()
        {
            return Err(fault("a placement after the send changed a document"));
        }
        for doc in work.documents.iter().filter(|d| !d.prepared) {
            let document_id = doc.input.document_id;
            let sizes = prepared
                .documents
                .iter()
                .find(|p| p.document_id == document_id)
                .map_or(&[][..], |p| p.pages.as_slice());
            if sizes.is_empty() {
                return Err(fault("a document after the send was not opened"));
            }
            let rows = sizes
                .iter()
                .zip(1..)
                .map(|(s, page)| PageRow {
                    document_id,
                    page,
                    page_id: PageId::new(),
                    width: s.width,
                    height: s.height,
                    rotation: s.rotation,
                })
                .collect();
            let opened = sent
                .find_mut(document_id)
                .ok_or_else(|| fault("a tab of no document of the envelope"))?;
            opened.opened = Some(rows);
        }
        let mut chosen = Chosen::of(&out.writes.tabs);
        for placed in &prepared.placed {
            let source = out
                .writes
                .sources
                .iter()
                .find(|s| s.source_id == placed.source)
                .ok_or_else(|| fault("a placed tab of no source"))?;
            let (Some(width), Some(height)) = (source.fields.width, source.fields.height) else {
                return Err(fault("an anchor source has no size"));
            };
            let radio = source.tab_type == TabKind::Radio;
            out.placed.push(TabRow {
                envelope_id: sent.envelope_id,
                tab_id: placed.tab_id,
                recipient_id: source.recipient_id,
                tab_type: source.tab_type,
                parent_tab_id: if radio { source.group_tab_id } else { None },
                origin: TabOrigin::Anchor {
                    source_id: source.source_id,
                },
                document_id: Some(placed.position.document_id),
                position: Some(TabPosition {
                    page: placed.position.page,
                    x: placed.position.x,
                    y: placed.position.y,
                    width,
                    height,
                }),
                label: source.fields.label.clone(),
                value: source.fields.value.clone(),
                original_value: None,
                locked: source.fields.locked,
                required: source.fields.required,
                tab_order: source.fields.tab_order,
                props: chosen.props(source),
                seq: 0,
            });
            if !out.placed_sources.contains(&placed.source) {
                out.placed_sources.push(placed.source);
            }
        }
        out.absent_sources = prepared.absent_sources.clone();
        if out.placed.iter().any(|t| t.recipient_id != holder) {
            return Err(fault("a placed tab of another recipient"));
        }
    }

    // The fixed tabs against the pages known now, stored or opened above
    // (Task 11): the pages a call opened stay known in `sent` when a fixed
    // tab off its page fails the item, for the next item and for the call.
    for tab in &fixed {
        let pages = sent
            .find(tab.document_id)
            .and_then(SentDocument::pages)
            .ok_or_else(|| fault("a fixed tab on a document without pages"))?;
        if !corners_on(&[(tab.page, tab.x, tab.y)], &pages) {
            return Err(invalid_on(tab.document_id));
        }
    }

    // The pages this call opened that the rows need, with the corners on
    // them, for the write (`write.rs`, `write_pages`).
    for document_id in &needed {
        let doc = sent
            .find(*document_id)
            .ok_or_else(|| fault("a tab of no document of the envelope"))?;
        if doc.stored.is_some() {
            continue;
        }
        let Some(rows) = &doc.opened else {
            return Err(fault("a document after the send has no pages"));
        };
        let on_it = |d: Option<u32>| d == Some(*document_id);
        let checks = fixed
            .iter()
            .filter(|t| t.document_id == *document_id)
            .map(|t| (t.page, t.x, t.y))
            .chain(
                out.placed
                    .iter()
                    .filter(|t| on_it(t.document_id))
                    .filter_map(|t| t.position.map(|p| (p.page, p.x, p.y))),
            )
            .collect();
        out.pages.push(PagesWrite {
            document_id: *document_id,
            opened_blob: doc.blob.id,
            pages: rows.clone(),
            checks,
        });
    }
    Ok(out)
}

// ------------------------------------------- the tab operations (Task 11)

/// The audit action of tabs changed by `PUT …/recipients/{recipientId}/tabs`:
/// the tabs by `tabId` and type only (spec §5.7).
pub const UPDATE_TABS_ACTION: &str = "update_tabs";

/// The audit action of tabs deleted by
/// `DELETE …/recipients/{recipientId}/tabs`: the tabs by `tabId` and type
/// only (spec §5.7).
pub const DELETE_TABS_ACTION: &str = "delete_tabs";

/// The path parameters of the tab operations.
const RECIPIENT_ID_PARAM: &str = "recipientId";
pub(crate) const DOCUMENT_ID_PARAM: &str = "documentId";

const ACTIVE: &str = "active";

/// Every tab row and anchor source of the envelope, as `caller` may see
/// them, read in `tx`: the rows by `seq`, the sources by ID.
pub(crate) async fn read_all(
    tx: &mut (dyn Tx + '_),
    caller: &Caller,
    envelope_id: EnvelopeId,
    kind: signxline_store::EnvelopeKind,
) -> Result<(Vec<TabRow>, Vec<AnchorSourceRow>), ApiError> {
    read_all_as(tx, caller.account.id, &caller.viewer, envelope_id, kind).await
}

/// [`read_all`] as `viewer` of `account`, for a write without a caller (a
/// Connect message of the system's job, Task 13a).
pub(crate) async fn read_all_as(
    tx: &mut (dyn Tx + '_),
    account: AccountId,
    viewer: &Viewer,
    envelope_id: EnvelopeId,
    kind: signxline_store::EnvelopeKind,
) -> Result<(Vec<TabRow>, Vec<AnchorSourceRow>), ApiError> {
    // READING: the store's `tabs` does not check the kind; every caller has
    // read the envelope with `kind` in this transaction first, and the
    // sources below are read with it.
    let tabs = tx
        .tabs(account, viewer, envelope_id, &TabFilter::default())
        .await
        .map_err(store_error)?;
    let sources = tx
        .anchor_sources(account, viewer, envelope_id, kind)
        .await
        .map_err(store_error)?;
    Ok((tabs, sources))
}

// -------------------------------------------------------------- answers

fn set(m: &mut Map<String, Value>, key: &str, value: impl Into<String>) {
    m.insert(key.to_owned(), Value::String(value.into()));
}

/// `anchorUnits` as the spec file spells it.
fn units_name(units: Units) -> &'static str {
    match units {
        Units::Pixels => "pixels",
        Units::Points => "points",
        Units::Inches => "inches",
        Units::Mms => "mms",
        Units::Cms => "cms",
    }
}

/// `anchorHorizontalAlignment` as the spec file spells it.
fn alignment_name(alignment: Alignment) -> &'static str {
    match alignment {
        Alignment::Left => "left",
        Alignment::Right => "right",
    }
}

/// The anchor fields of a tab that came from an anchor, as checked (their
/// defaults filled in, D-0141).
fn set_anchor(m: &mut Map<String, Value>, a: &AnchorSpec) {
    set(m, "anchorString", a.text.clone());
    set(m, "anchorXOffset", a.x_offset.to_string());
    set(m, "anchorYOffset", a.y_offset.to_string());
    set(m, "anchorUnits", units_name(a.units));
    set(
        m,
        "anchorIgnoreIfNotPresent",
        bool_text(a.ignore_if_not_present),
    );
    set(m, "anchorCaseSensitive", bool_text(a.case_sensitive));
    set(m, "anchorMatchWholeWord", bool_text(a.whole_word));
    set(
        m,
        "anchorAllowWhiteSpaceInCharacters",
        bool_text(a.allow_white_space),
    );
    set(m, "anchorHorizontalAlignment", alignment_name(a.alignment));
}

/// The types whose definition in the spec file declares `locked` and
/// `required`.
fn declares_flags(t: TabType) -> bool {
    matches!(
        t,
        TabType::Checkbox
            | TabType::Company
            | TabType::Date
            | TabType::Email
            | TabType::List
            | TabType::Number
            | TabType::Numerical
            | TabType::Text
            | TabType::Title
    )
}

/// The types whose definition in the spec file declares `maxLength`.
fn declares_max_length(t: TabType) -> bool {
    matches!(
        t,
        TabType::Company
            | TabType::Date
            | TabType::Email
            | TabType::Number
            | TabType::Numerical
            | TabType::Text
            | TabType::Title
    )
}

/// One tab as an answer shows it: a placed row, or a `pending` anchor
/// source, which has no document, page or position yet (spec §5.6).
struct Shown<'a> {
    tab_id: TabId,
    recipient_id: u32,
    document_id: Option<u32>,
    position: Option<(u32, i64, i64)>,
    size: Option<(u32, u32)>,
    label: &'a str,
    value: &'a str,
    locked: Option<bool>,
    required: Option<bool>,
    tab_order: Option<u32>,
    props: &'a TabProps,
    /// The anchor it came from: its own for a source, its source's for a
    /// tab placed from one.
    anchor: Option<&'a AnchorSpec>,
}

impl<'a> Shown<'a> {
    /// A stored row; `sources` hold the source of an anchor-placed one.
    fn row(row: &'a TabRow, sources: &'a [AnchorSourceRow]) -> Shown<'a> {
        let anchor = match row.origin {
            TabOrigin::Anchor { source_id } => sources
                .iter()
                .find(|s| s.source_id == source_id)
                .map(|s| &s.anchor),
            TabOrigin::Fixed | TabOrigin::Transform { .. } => None,
        };
        Shown {
            tab_id: row.tab_id,
            recipient_id: row.recipient_id,
            document_id: row.document_id,
            position: row.position.map(|p| (p.page, p.x, p.y)),
            size: row.position.map(|p| (p.width, p.height)),
            label: &row.label,
            value: &row.value,
            locked: row.locked,
            required: row.required,
            tab_order: row.tab_order,
            props: &row.props,
            anchor,
        }
    }

    /// A source not placed yet, under its own ID.
    // READING: a `pending` source answers the size its tabs will have
    // (`width`, `height`), but no document, page or position.
    fn source(source: &'a AnchorSourceRow) -> Shown<'a> {
        let f = &source.fields;
        Shown {
            tab_id: source.source_id,
            recipient_id: source.recipient_id,
            document_id: None,
            position: None,
            size: f.width.zip(f.height),
            label: &f.label,
            value: &f.value,
            locked: f.locked,
            required: f.required,
            tab_order: f.tab_order,
            props: &f.props,
            anchor: Some(&source.anchor),
        }
    }
}

fn set_position(m: &mut Map<String, Value>, s: &Shown<'_>) {
    if let Some((page, x, y)) = s.position {
        set(m, "pageNumber", page.to_string());
        set(m, "xPosition", x.to_string());
        set(m, "yPosition", y.to_string());
    }
}

fn set_flags(m: &mut Map<String, Value>, s: &Shown<'_>) {
    if let Some(locked) = s.locked {
        set(m, "locked", bool_text(locked));
    }
    if let Some(required) = s.required {
        set(m, "required", bool_text(required));
    }
}

fn set_font(m: &mut Map<String, Value>, p: &TabProps) {
    if let Some(font) = &p.font {
        set(m, "font", font.clone());
    }
    if let Some(size) = p.font_size {
        set(m, "fontSize", size.as_str());
    }
    if let Some(bold) = p.bold {
        set(m, "bold", bool_text(bold));
    }
}

/// The numerical fields of a `numerical` tab (spec §5.5): the amounts as
/// `stored_text`, the bounds only where they are not the defaults, and the
/// locale policy as checked when one was sent.
// READING: the default bounds (`MIN_AMOUNT`, `MAX_AMOUNT`) are not
// answered, as they were not sent.
fn set_numerical(m: &mut Map<String, Value>, n: &Numerical) {
    if let Some(value) = n.value {
        set(m, "numericalValue", stored_text(value));
    }
    if n.min != MIN_AMOUNT {
        set(m, "minNumericalValue", stored_text(n.min));
    }
    if n.max != MAX_AMOUNT {
        set(m, "maxNumericalValue", stored_text(n.max));
    }
    set(m, "validationType", n.validation_type.as_str());
    let p = &n.policy;
    let sent = p.culture.is_some()
        || p.currency_code.is_some()
        || p.positive.is_some()
        || p.negative.is_some()
        || p.long_currency;
    if sent {
        let mut policy = Map::new();
        for (key, field) in [
            ("cultureName", &p.culture),
            ("currencyCode", &p.currency_code),
            ("currencyPositiveFormat", &p.positive),
            ("currencyNegativeFormat", &p.negative),
        ] {
            if let Some(v) = field {
                set(&mut policy, key, v.clone());
            }
        }
        set(
            &mut policy,
            "useLongCurrencyFormat",
            bool_text(p.long_currency),
        );
        m.insert("localePolicy".to_owned(), Value::Object(policy));
    }
}

/// A tab of type `t` (not a radio group), held by the recipient whose
/// `recipientIdGuid` is `guid`, with only the properties its type's
/// definition in the spec file declares (spec §5.6): numbers as strings,
/// `name` and `tooltip` when they are not empty, the flags and the font
/// when they were sent.
fn tab_json(t: TabType, s: &Shown<'_>, guid: &str) -> Value {
    let mut m = Map::new();
    set(&mut m, "tabId", s.tab_id.to_string());
    set(&mut m, "recipientId", s.recipient_id.to_string());
    set(&mut m, "recipientIdGuid", guid);
    if let Some(document_id) = s.document_id {
        set(&mut m, "documentId", document_id.to_string());
    }
    set_position(&mut m, s);
    if let Some((width, height)) = s.size {
        set(&mut m, "width", width.to_string());
        set(&mut m, "height", height.to_string());
    }
    set(&mut m, "tabType", t.type_name());
    set(&mut m, "tabLabel", s.label);
    set(&mut m, "status", ACTIVE);
    if let Some(a) = s.anchor {
        set_anchor(&mut m, a);
    }
    if let Some(order) = s.tab_order {
        set(&mut m, "tabOrder", order.to_string());
    }
    let p = s.props;
    if !p.tooltip.is_empty() {
        set(&mut m, "tooltip", p.tooltip.clone());
    }
    if t != TabType::List && !p.name.is_empty() {
        set(&mut m, "name", p.name.clone());
    }
    if declares_flags(t) {
        set_flags(&mut m, s);
    }
    let signing = matches!(t, TabType::SignHere | TabType::InitialHere);
    if signing {
        if let Some(scale) = p.scale_value {
            set(&mut m, "scaleValue", scale.to_string());
        }
        if let Some(optional) = p.optional {
            set(&mut m, "optional", bool_text(optional));
        }
    } else {
        if t != TabType::Checkbox {
            set(&mut m, "value", s.value);
        }
        set_font(&mut m, p);
    }
    if declares_max_length(t)
        && let Some(max) = p.max_length
    {
        set(&mut m, "maxLength", max.to_string());
    }
    if t == TabType::Checkbox {
        set(&mut m, "selected", bool_text(p.selected.unwrap_or(false)));
    }
    if t == TabType::List {
        let items = p
            .list_items
            .iter()
            .map(|i| {
                let mut item = Map::new();
                set(&mut item, "text", i.text.clone());
                set(&mut item, "value", i.value.clone());
                set(&mut item, "selected", bool_text(i.selected));
                Value::Object(item)
            })
            .collect();
        m.insert("listItems".to_owned(), Value::Array(items));
    }
    if t == TabType::Numerical
        && let Some(n) = &p.numerical
    {
        set_numerical(&mut m, n);
    }
    Value::Object(m)
}

/// A radio, with the properties the spec file's `radio` declares (no size,
/// no document: its group's).
fn radio_json(s: &Shown<'_>) -> Value {
    let mut m = Map::new();
    set(&mut m, "tabId", s.tab_id.to_string());
    set_position(&mut m, s);
    set(&mut m, "status", ACTIVE);
    set(&mut m, "value", s.value);
    set(
        &mut m,
        "selected",
        bool_text(s.props.selected.unwrap_or(false)),
    );
    set_flags(&mut m, s);
    if let Some(order) = s.tab_order {
        set(&mut m, "tabOrder", order.to_string());
    }
    set_font(&mut m, s.props);
    if let Some(a) = s.anchor {
        set_anchor(&mut m, a);
    }
    Value::Object(m)
}

/// A radio group with `radios` (spec §5.6): its `groupName`, `documentId`,
/// recipient and type; not the `tooltip` (ignored, spec §5.2) nor a `value`
/// (the selection is answered on the radios).
fn group_json(group: &TabRow, guid: &str, radios: Vec<Value>) -> Value {
    let mut m = Map::new();
    if let Some(document_id) = group.document_id {
        set(&mut m, "documentId", document_id.to_string());
    }
    set(&mut m, "groupName", group.props.group_name.clone());
    set(&mut m, "recipientId", group.recipient_id.to_string());
    set(&mut m, "recipientIdGuid", guid);
    set(&mut m, "tabType", TabType::RadioGroup.type_name());
    m.insert("radios".to_owned(), Value::Array(radios));
    Value::Object(m)
}

/// Which tabs an answer holds: those of one recipient, or those on one
/// document, on some of its pages.
#[derive(Clone, Copy)]
struct Scope<'a> {
    recipient: Option<u32>,
    document: Option<u32>,
    pages: Option<&'a [u32]>,
}

/// The tabs `scope` names as the contract's `EnvelopeRecipientTabs` or
/// `EnvelopeDocumentTabs` (spec §5.6, "Order"): one list per type in the
/// order of [`TabType::ALL`], empty ones left out; in each list the placed
/// rows by `seq`, then (for a recipient) the type's `pending` sources by ID.
/// A radio group holds its radios by `seq`, then its `pending` anchored
/// radios; a page filter leaves out the radios on other pages (and those
/// not placed), and a group with none left. `guids` give each recipient's
/// `recipientIdGuid`.
fn tabs_object(
    scope: Scope<'_>,
    tabs: &[TabRow],
    sources: &[AnchorSourceRow],
    guids: &BTreeMap<u32, (String, &'static str)>,
) -> Result<Map<String, Value>, ApiError> {
    let guid = |recipient_id: u32| {
        guids
            .get(&recipient_id)
            .map(|(guid, _)| guid.as_str())
            .ok_or_else(|| ApiError::internal("tabs", &"a tab of no recipient"))
    };
    let of_recipient = |id: u32| scope.recipient.is_none_or(|r| r == id);
    let on_document = |id: Option<u32>| scope.document.is_none_or(|d| Some(d) == id);
    let on_pages = |p: Option<TabPosition>| match scope.pages {
        None => true,
        Some(pages) => p.is_some_and(|p| pages.contains(&p.page)),
    };
    let pending = |s: &&AnchorSourceRow| s.state == SourceState::Pending;
    let mut out = Map::new();
    for t in TabType::ALL {
        let kind = TabKind::Tab(t);
        let mut list = Vec::new();
        let rows = tabs
            .iter()
            .filter(|r| r.tab_type == kind && of_recipient(r.recipient_id))
            .filter(|r| on_document(r.document_id));
        for row in rows {
            if t != TabType::RadioGroup {
                if on_pages(row.position) {
                    let mut tab = tab_json(t, &Shown::row(row, sources), guid(row.recipient_id)?);
                    tab["status"] = Value::from(guids[&row.recipient_id].1);
                    list.push(tab);
                }
                continue;
            }
            let mut radios: Vec<Value> = tabs
                .iter()
                .filter(|r| r.tab_type == TabKind::Radio && r.parent_tab_id == Some(row.tab_id))
                .filter(|r| on_pages(r.position))
                .map(|r| radio_json(&Shown::row(r, sources)))
                .collect();
            if scope.pages.is_none() {
                radios.extend(
                    sources
                        .iter()
                        .filter(pending)
                        .filter(|s| s.group_tab_id == Some(row.tab_id))
                        .map(|s| radio_json(&Shown::source(s))),
                );
            }
            if !radios.is_empty() {
                let guid = guid(row.recipient_id)?;
                for radio in &mut radios {
                    radio["status"] = Value::from(guids[&row.recipient_id].1);
                }
                list.push(group_json(row, guid, radios));
            }
        }
        // A source not placed lies on no document yet.
        if t != TabType::RadioGroup && scope.document.is_none() {
            let unplaced = sources
                .iter()
                .filter(pending)
                .filter(|s| s.tab_type == kind && s.group_tab_id.is_none())
                .filter(|s| of_recipient(s.recipient_id));
            for s in unplaced {
                list.push(tab_json(t, &Shown::source(s), guid(s.recipient_id)?));
            }
        }
        if !list.is_empty() {
            out.insert(t.list_name().to_owned(), Value::Array(list));
        }
    }
    Ok(out)
}

/// Each recipient's `recipientIdGuid`, by `recipientId`.
fn guids_of(rows: &[RecipientRow]) -> BTreeMap<u32, (String, &'static str)> {
    use signxline_core::envelope::RecipientStatus;

    rows.iter()
        .map(|r| {
            (
                r.recipient_id,
                (
                    r.recipient_id_guid.to_string(),
                    match r.status {
                        RecipientStatus::Completed => "signed",
                        RecipientStatus::Declined => "declined",
                        _ => ACTIVE,
                    },
                ),
            )
        })
        .collect()
}

/// Embeds in each signer of `response` its tabs (`include_tabs=true`,
/// `include=recipients,tabs`), as `GET …/recipients/{recipientId}/tabs`
/// answers them; a signer without tabs gets an empty object. `rows` are the
/// envelope's recipients, `tabs` and `sources` its tabs, all read in the
/// transaction of the answer.
pub(crate) fn embed(
    response: &mut RecipientsResponse,
    rows: &[RecipientRow],
    tabs: &[TabRow],
    sources: &[AnchorSourceRow],
) -> Result<(), ApiError> {
    let guids = guids_of(rows);
    let guests = response.in_person_signers.iter_mut();
    for signer in response.signers.iter_mut().chain(guests) {
        let id = signer
            .recipient_id
            .parse::<u32>()
            .map_err(|e| ApiError::internal("tabs", &e))?;
        let scope = Scope {
            recipient: Some(id),
            document: None,
            pages: None,
        };
        signer.tabs = Some(Value::Object(tabs_object(scope, tabs, sources, &guids)?));
    }
    Ok(())
}

// ---------------------------------------------------------------- reads

/// The recipient `raw` names in `fresh`, or `INVALID_RECIPIENT_ID`, which
/// repeats the ID only as [`shown_id`] allows.
fn recipient_of<'a>(fresh: &'a Fresh, raw: &str) -> Result<&'a RecipientRow, ApiError> {
    let id = checked_id(raw)?;
    fresh
        .recipients
        .iter()
        .find(|r| r.recipient_id == id)
        .ok_or_else(|| ApiError::InvalidRecipientId {
            recipient_id: shown_id(raw),
        })
}

/// The signer `raw` names in `fresh`, whose tabs a write changes.
// READING: tabs belong to signers (spec §5.7). A write naming a carbon
// copy or a certified delivery, which hold none, is refused as a whole
// with `INVALID_REQUEST_PARAMETER`, as a carbon copy's tabs are.
fn signer_of<'a>(fresh: &'a Fresh, raw: &str) -> Result<&'a RecipientRow, ApiError> {
    let row = recipient_of(fresh, raw)?;
    if row.kind != RecipientKind::Signer {
        return Err(ApiError::InvalidRequestParameter);
    }
    Ok(row)
}

fn document_ids(fresh: &Fresh) -> Vec<u32> {
    fresh.documents.iter().map(|d| d.document_id).collect()
}

/// `Recipients_GetRecipientTabs`: the tabs of the recipient, read in one
/// transaction (spec §5.6). An unknown recipient is `INVALID_RECIPIENT_ID`.
pub async fn get_recipient_tabs(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Result<Json<Value>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let raw = path_param(&params, RECIPIENT_ID_PARAM)?;
    let subject = (envelope_id, signxline_store::EnvelopeKind::Envelope);
    get_recipient_tabs_of(&state, &caller, subject, raw).await
}

/// [`get_recipient_tabs`] on `subject`, an envelope or a template.
pub(crate) async fn get_recipient_tabs_of(
    state: &ApiState,
    caller: &Caller,
    subject: (EnvelopeId, signxline_store::EnvelopeKind),
    raw: &str,
) -> Result<Json<Value>, ApiError> {
    let (envelope_id, kind) = subject;
    let writer = caller.writer();
    let target = Target::of(kind, state, &writer, envelope_id, None);
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let fresh = Fresh::read(&mut *tx, &target).await?;
    let holder = recipient_of(&fresh, raw)?.recipient_id;
    let (tabs, sources) = read_all(&mut *tx, caller, envelope_id, target.kind).await?;
    tx.rollback().await.map_err(store_error)?;
    let scope = Scope {
        recipient: Some(holder),
        document: None,
        pages: None,
    };
    let guids = guids_of(&fresh.recipients);
    let object = tabs_object(scope, &tabs, &sources, &guids)?;
    Ok(Json(Value::Object(object)))
}

/// The query of `GET …/documents/{documentId}/tabs`: `page_numbers` only;
/// `include_anchor_tab_locations` and `include_metadata` are ignored.
#[derive(Debug, Default, Deserialize)]
pub struct DocumentTabsQuery {
    #[serde(default)]
    pub page_numbers: Option<String>,
}

/// `page_numbers`: a comma list of page numbers, each at least 1, else
/// `INVALID_REQUEST_PARAMETER`.
// READING: each number is read as a caller ID (digits, no sign, no leading
// zero), with white space around it allowed; an empty item (`"1,"`, `""`)
// is refused.
fn page_numbers(raw: &str) -> Result<Vec<u32>, ApiError> {
    raw.split(',')
        .map(|n| caller_id(n.trim()).map_err(|_| ApiError::InvalidRequestParameter))
        .collect()
}

/// `Tabs_GetDocumentTabs`: the tabs of every recipient on the document,
/// filtered by `page_numbers` (spec §5.6). A source not placed yet lies on
/// no document and is left out; an anchored radio not placed yet is in its
/// group, unless pages are named. An unknown document is
/// `DOCUMENT_DOES_NOT_EXIST`.
// READING: a `documentId` that is not a caller ID names no document:
// `INVALID_REQUEST_PARAMETER`.
pub async fn get_document_tabs(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    query: Result<Query<DocumentTabsQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let raw = path_param(&params, DOCUMENT_ID_PARAM)?;
    let subject = (envelope_id, signxline_store::EnvelopeKind::Envelope);
    get_document_tabs_of(&state, &caller, subject, raw, query).await
}

/// [`get_document_tabs`] on `subject`, an envelope or a template.
pub(crate) async fn get_document_tabs_of(
    state: &ApiState,
    caller: &Caller,
    subject: (EnvelopeId, signxline_store::EnvelopeKind),
    raw: &str,
    query: Result<Query<DocumentTabsQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let (envelope_id, kind) = subject;
    let Query(query) = query.map_err(|_| ApiError::InvalidRequestParameter)?;
    let pages = query
        .page_numbers
        .as_deref()
        .map(page_numbers)
        .transpose()?;
    let writer = caller.writer();
    let target = Target::of(kind, state, &writer, envelope_id, None);
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let fresh = Fresh::read(&mut *tx, &target).await?;
    let document_id = caller_id(raw).map_err(|_| ApiError::InvalidRequestParameter)?;
    if !fresh.documents.iter().any(|d| d.document_id == document_id) {
        return Err(ApiError::DocumentDoesNotExist { document_id });
    }
    let (tabs, sources) = read_all(&mut *tx, caller, envelope_id, target.kind).await?;
    tx.rollback().await.map_err(store_error)?;
    let scope = Scope {
        recipient: None,
        document: Some(document_id),
        pages: pages.as_deref(),
    };
    let guids = guids_of(&fresh.recipients);
    let object = tabs_object(scope, &tabs, &sources, &guids)?;
    Ok(Json(Value::Object(object)))
}

// ------------------------------------------------------------ form data

/// One item of a `formData` list (Task 11a, spec §5.8): a tab's name and
/// its value as stored. It holds a label and a value, so `Debug` shows
/// their lengths only.
pub(crate) struct FormDataItem {
    /// The `tabLabel` as stored; a radio group's `groupName`.
    name: String,
    /// The value as stored, `""` when there is none.
    value: String,
    /// On a `list` only: the `value` of its selected item.
    list_selected_value: Option<String>,
    /// On a `numerical` tab only: its amount as `stored_text`.
    numerical_value: Option<String>,
    /// What the sender had set, once a signer's value has taken its place.
    original: Option<Original>,
}

impl fmt::Debug for FormDataItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FormDataItem")
            .field("name_len", &self.name.len())
            .field("value_len", &self.value.len())
            .field(
                "list_selected_value_len",
                &self.list_selected_value.as_ref().map(String::len),
            )
            .field(
                "numerical_value_len",
                &self.numerical_value.as_ref().map(String::len),
            )
            .field("signed", &self.original.is_some())
            .finish()
    }
}

impl FormDataItem {
    /// The contract's `formDataItem`: `originalValue` and
    /// `originalNumericalValue` are the sender's, the same as `value` and
    /// `numericalValue` until the signer finishes (spec §5.8). No
    /// `errorDetails`: no item has an error of its own.
    fn json(&self) -> Value {
        let mut m = Map::new();
        set(&mut m, "name", self.name.as_str());
        set(&mut m, "value", self.value.as_str());
        let original = self.original.as_ref();
        let sent = original.map_or(&self.value, |o| &o.value);
        set(&mut m, "originalValue", sent.as_str());
        if let Some(selected) = &self.list_selected_value {
            set(&mut m, "listSelectedValue", selected.as_str());
        }
        if let Some(amount) = &self.numerical_value {
            set(&mut m, "numericalValue", amount.as_str());
            let sent = original.and_then(|o| o.amount.as_ref()).unwrap_or(amount);
            set(&mut m, "originalNumericalValue", sent.as_str());
        }
        Value::Object(m)
    }
}

/// The string `key` of a tab as an answer shows it, `""` when it has none.
fn text_of<'a>(tab: &'a Map<String, Value>, key: &str) -> &'a str {
    tab.get(key).and_then(Value::as_str).unwrap_or("")
}

/// The `value` of the first entry of `entries` (a group's `radios`, a
/// list's `listItems`) whose `selected` is `"true"`; `""` when none is.
fn selected_value(entries: Option<&Value>) -> String {
    entries
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .find(|entry| text_of(entry, "selected") == "true")
        .map(|entry| text_of(entry, "value").to_owned())
        .unwrap_or_default()
}

/// The item of one tab of type `t` (a radio group with its radios), as an
/// answer shows it.
// READING: a `numerical` tab with no amount stored answers
// `numericalValue` and `originalNumericalValue` as `""`, as nothing is
// stored (spec §5.8), rather than leaving them out.
fn form_data_item(t: TabType, tab: &Map<String, Value>, originals: &Originals<'_>) -> FormDataItem {
    let name = if t == TabType::RadioGroup {
        text_of(tab, "groupName")
    } else {
        text_of(tab, "tabLabel")
    };
    let value = match t {
        TabType::Checkbox => bool_text(text_of(tab, "selected") == "true"),
        TabType::RadioGroup => selected_value(tab.get("radios")),
        TabType::List => selected_value(tab.get("listItems")),
        // A signature is an image: no value stands for it.
        TabType::SignHere | TabType::InitialHere => String::new(),
        // `numerical` as its display (spec §5.5). The other types a sender
        // can't set are empty until the signer finishes (spec §5.3).
        _ => text_of(tab, "value").to_owned(),
    };
    let original = match t {
        TabType::SignHere | TabType::InitialHere => None,
        TabType::RadioGroup => {
            let radios = tab.get("radios").and_then(Value::as_array);
            let radios = radios.into_iter().flatten().filter_map(Value::as_object);
            originals.group(radios.map(|r| text_of(r, "tabId")))
        }
        _ => originals.tab(text_of(tab, "tabId")),
    };
    FormDataItem {
        name: name.to_owned(),
        list_selected_value: (t == TabType::List).then(|| value.clone()),
        numerical_value: (t == TabType::Numerical)
            .then(|| text_of(tab, "numericalValue").to_owned()),
        value,
        original,
    }
}

/// The `formData` items of one recipient (spec §5.8): `tabs` are that
/// recipient's tabs as [`tabs_object`] builds them for `GET
/// …/recipients/{recipientId}/tabs`, read in the same transaction. One item
/// per tab, unplaced anchor source and radio group, in that answer's order
/// (spec §5.6, "Order"): the lists in the order of [`TabType::ALL`], each
/// list as answered. `originals` are those of the same tabs. The one place
/// items are built.
// READING: the items are read from the built answer rather than from the
// rows, so that the two cannot differ in order or in which tabs they hold
// (an unplaced source once, each placed match once, a `deleted` source or
// a dropped anchor not at all).
fn form_data_items(tabs: &Map<String, Value>, originals: &Originals<'_>) -> Vec<FormDataItem> {
    let mut items = Vec::new();
    for t in TabType::ALL {
        let Some(list) = tabs.get(t.list_name()).and_then(Value::as_array) else {
            continue;
        };
        for tab in list.iter().filter_map(Value::as_object) {
            items.push(form_data_item(t, tab, originals));
        }
    }
    items
}

/// `FormData_GetFormData`: the envelope's form data (spec §5.8), read in one
/// transaction that is rolled back: it writes nothing and starts no worker
/// request. An envelope that does not exist, is purged or is not visible to
/// the caller is `ENVELOPE_DOES_NOT_EXIST`, through the lookup of the other
/// envelope reads (D-0130). `emailSubject`, `status` and `sentDateTime` are
/// answered as `GET /envelopes/{envelopeId}` answers them; the recipients
/// in the order of `GET …/recipients`, with that answer's `name`, `email`
/// and times; the envelope's `formData` holds every recipient's items in
/// turn. No `prefillFormData`.
// READING: the recipients' order is that of `GET …/recipients`: its signers,
// then its carbon copies, then its certified deliveries, each list in the
// store's order (routing order, then recipient ID).
pub async fn get_form_data(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Result<Json<Value>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let writer = caller.writer();
    let target = Target::new(&state, &writer, envelope_id, None);
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let fresh = Fresh::read(&mut *tx, &target).await?;
    let (tabs, sources) = read_all(&mut *tx, &caller, envelope_id, target.kind).await?;
    tx.rollback().await.map_err(store_error)?;

    let envelope = &fresh.envelope;
    let guids = guids_of(&fresh.recipients);
    let listed = crate::recipients::response(&fresh.recipients, envelope.current_routing_order)?;
    let originals = Originals::of(&tabs);
    let mut all = Vec::new();
    let mut recipients = Vec::new();
    let in_order = listed
        .signers
        .iter()
        .chain(&listed.in_person_signers)
        .chain(&listed.carbon_copies)
        .chain(&listed.certified_deliveries);
    for r in in_order {
        let id = r
            .recipient_id
            .parse::<u32>()
            .map_err(|e| ApiError::internal("form data", &e))?;
        let scope = Scope {
            recipient: Some(id),
            document: None,
            pages: None,
        };
        let held = tabs_object(scope, &tabs, &sources, &guids)?;
        let items: Vec<Value> = form_data_items(&held, &originals)
            .iter()
            .map(FormDataItem::json)
            .collect();
        let mut m = Map::new();
        set(&mut m, "recipientId", r.recipient_id.as_str());
        let name = r.name.as_ref().or(r.signer_name.as_ref());
        let email = r.email.as_ref().or(r.signer_email.as_ref());
        set(&mut m, "name", name.cloned().unwrap_or_default());
        set(&mut m, "email", email.cloned().unwrap_or_default());
        // The times of the recipient row (`sent_at`, `delivered_at`,
        // `completed_at`, `declined_at`), as `GET …/recipients` answers
        // them; each left out when the recipient has none.
        for (key, time) in [
            ("SentTime", &r.sent_date_time),
            ("DeliveredTime", &r.delivered_date_time),
            ("SignedTime", &r.signed_date_time),
            ("DeclinedTime", &r.declined_date_time),
        ] {
            if let Some(time) = time {
                set(&mut m, key, time.as_str());
            }
        }
        all.extend(items.iter().cloned());
        m.insert("formData".to_owned(), Value::Array(items));
        recipients.push(Value::Object(m));
    }

    let mut out = Map::new();
    set(&mut out, "envelopeId", envelope.id.to_string());
    set(&mut out, "emailSubject", envelope.email_subject.as_str());
    set(&mut out, "status", envelope.status.as_str());
    if let Some(sent) = opt_date_time(envelope.sent_at)? {
        set(&mut out, "sentDateTime", sent);
    }
    out.insert("recipientFormData".to_owned(), Value::Array(recipients));
    out.insert("formData".to_owned(), Value::Array(all));
    Ok(Json(Value::Object(out)))
}

// --------------------------------------------------------------- writes

/// What a tab write reads before the envelope: the envelope and the
/// recipient its path names, the client's address, and its items
/// ([`parse_tabs`]: every error there is the whole call's, and so is more
/// than [`MAX_TABS_PER_REQUEST`] items).
pub(crate) struct TabCall {
    envelope_id: EnvelopeId,
    /// Whether `envelope_id` names an envelope or a template.
    kind: signxline_store::EnvelopeKind,
    recipient: String,
    client_ip: Option<String>,
    parsed: ParsedTabs,
}

/// The body of a tab write. Its names are in the contract's spelling
/// ([`crate::names`], D-0180), and [`parse_tabs`] reads it.
#[derive(Deserialize)]
pub(crate) struct TabsBody(pub(crate) Value);

impl RequestBody for TabsBody {
    const CONTRACT: ContractType = ContractType::EnvelopeRecipientTabs;
}

impl TabCall {
    async fn read(params: &PathParams, req: Request) -> Result<TabCall, ApiError> {
        let subject = (
            path_envelope_id(params)?,
            signxline_store::EnvelopeKind::Envelope,
        );
        TabCall::read_as(subject, params, req, |body| {
            parse_json::<TabsBody>(body).map(|TabsBody(value)| value)
        })
        .await
    }

    /// The call on `subject` (an envelope or a template), whose body
    /// `parse` reads as the operation's contract type names it.
    pub(crate) async fn read_as(
        subject: (EnvelopeId, signxline_store::EnvelopeKind),
        params: &PathParams,
        req: Request,
        parse: fn(&[u8]) -> Result<Value, ApiError>,
    ) -> Result<TabCall, ApiError> {
        let (envelope_id, kind) = subject;
        let recipient = path_param(params, RECIPIENT_ID_PARAM)?.to_owned();
        let client_ip = client_ip(&req);
        let body = optional_json_body(req).await?;
        let value = parse(&body)?;
        let parsed = parse_tabs(Some(&value))?;
        check_request_count(parsed.items.len())?;
        Ok(TabCall {
            envelope_id,
            kind,
            recipient,
            client_ip,
            parsed,
        })
    }

    /// Logs the ignored `tooltip` of a radio group, once per account and
    /// process, after the write committed (as `…/recipients` does).
    fn note_tooltip(&self, state: &ApiState, caller: &Caller) {
        if self.parsed.tooltip {
            state.ignored.note_all(caller.account.id, &[TOOLTIP_FIELD]);
        }
    }
}

/// One item alone, for [`plan`].
fn one_item(item: &TabItem) -> ParsedTabs {
    ParsedTabs {
        items: vec![item.clone()],
        tooltip: false,
    }
}

/// The `errorDetails` of `error`, as JSON.
fn details_json(error: &ApiError) -> Result<Value, ApiError> {
    let details = ErrorDetails::of_item(error)?;
    serde_json::to_value(details).map_err(|e| ApiError::internal("tabs", &e))
}

/// The answer of an item that failed with `error` (D-0006): its
/// `errorDetails`; for a radio group, which declares none, in each of the
/// radios it sent (spec §5.7). Nothing of what it sent is repeated.
fn item_error(item: &TabItem, error: &ApiError) -> Result<Value, ApiError> {
    let details = details_json(error)?;
    if item.tab_type != TabType::RadioGroup {
        return Ok(json!({"errorDetails": details}));
    }
    let radios: Vec<Value> = item
        .input
        .radios
        .iter()
        .map(|_| json!({"errorDetails": details.clone()}))
        .collect();
    Ok(json!({"radios": radios}))
}

/// The answer of one radio of an item that failed with `error`.
fn radio_error_json(error: &ApiError) -> Result<Value, ApiError> {
    Ok(json!({"errorDetails": details_json(error)?}))
}

/// The answers of `items` in the lists of their types, each in the order
/// sent: the request's tabs (D-0006).
fn listed_answers(items: &[TabItem], answers: Vec<Value>) -> Value {
    let mut out = Map::new();
    for (item, answer) in items.iter().zip(answers) {
        let list = out
            .entry(item.tab_type.list_name())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(list) = list {
            list.push(answer);
        }
    }
    Value::Object(out)
}

/// The answer of an item a `POST` added, as written: its row; its source,
/// as the first tab placed from it when one was placed at once (after the
/// send), else as a source not placed; or its group with its radios.
fn placed_json(t: TabType, placed: &PlacedTabs, guid: &str) -> Result<Value, ApiError> {
    let fault = || ApiError::internal("tabs", &"an added item has no row");
    let sources = &placed.writes.sources;
    let rows: Vec<&TabRow> = placed.writes.tabs.iter().chain(&placed.placed).collect();
    let unplaced: Vec<&AnchorSourceRow> = sources
        .iter()
        .filter(|s| !placed.placed_sources.contains(&s.source_id))
        .collect();
    if t == TabType::RadioGroup {
        let group = rows
            .iter()
            .find(|r| r.tab_type == TabKind::Tab(TabType::RadioGroup))
            .ok_or_else(fault)?;
        let mut radios: Vec<Value> = rows
            .iter()
            .filter(|r| r.parent_tab_id == Some(group.tab_id))
            .map(|r| radio_json(&Shown::row(r, sources)))
            .collect();
        radios.extend(
            unplaced
                .iter()
                .filter(|s| s.group_tab_id == Some(group.tab_id))
                .map(|s| radio_json(&Shown::source(s))),
        );
        return Ok(group_json(group, guid, radios));
    }
    if let Some(row) = rows.first() {
        return Ok(tab_json(t, &Shown::row(row, sources), guid));
    }
    let source = unplaced.first().ok_or_else(fault)?;
    Ok(tab_json(t, &Shown::source(source), guid))
}

/// `Recipients_PostRecipientTabs`: adds the request's tabs to the signer
/// (spec §5.7), each item checked by [`plan`] beside those before it; an
/// item that fails is answered with its `errorDetails` and the others are
/// committed, with one `add_tabs` event. On a draft one write with
/// [`Retry::Fresh`]. After the send only a signer still `created` takes
/// tabs, placed inline as `POST …/recipients` places them (spec §9.4):
/// worker work first on a read that is rolled back, then one write at its
/// version ([`Retry::Never`]); the pages it opened are stored after the
/// write ([`store_opened`]). Answers `201`.
pub async fn post_recipient_tabs(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    req: Request,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let call = TabCall::read(&params, req).await?;
    post_recipient_tabs_of(&state, &caller, call).await
}

/// [`post_recipient_tabs`] once its call is read, on an envelope or a
/// template. A template is a draft: its tabs are placed as a draft's.
pub(crate) async fn post_recipient_tabs_of(
    state: &ApiState,
    caller: &Caller,
    call: TabCall,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let writer = caller.writer();
    let client_ip = call.client_ip.clone();
    let mut target = Target::of(call.kind, state, &writer, call.envelope_id, client_ip);
    let first = Fresh::load(&target).await?;
    first.check_open()?;
    signer_of(&first, &call.recipient)?;
    let answers = if first.envelope.status == EnvelopeStatus::Created {
        let write = |fresh: &Fresh, held: &Held| post_on_draft(fresh, held, &call);
        write_envelope_with(&target, Retry::Fresh, true, write).await?
    } else {
        let posted = place_posted(&target, &call).await?;
        // The worker work may take long: the write has the time after it.
        target.stamp();
        let version = posted.version;
        let write = |fresh: &Fresh, held: &Held| post_after_send(fresh, held, &call, &posted);
        let answers = write_envelope_with(&target, Retry::Never { version }, true, write).await?;
        store_opened(&target, posted.sent.opened()).await;
        answers
    };
    call.note_tooltip(state, caller);
    let answer = listed_answers(&call.parsed.items, answers);
    Ok((StatusCode::CREATED, Json(answer)))
}

/// The write of a `POST` on a draft: each item planned on the envelope as
/// the write reads it, beside the items before it.
// READING: an envelope sent between the call's first read and its write had
// no worker work done for it: its items fail with `ENVELOPE_INVALID_STATUS`
// ([`EnvelopeTabs::draft`] false), as in `POST …/recipients`.
fn post_on_draft(
    fresh: &Fresh,
    held: &Held,
    call: &TabCall,
) -> Result<Change<Vec<Value>>, ApiError> {
    fresh.check_open()?;
    let row = signer_of(fresh, &call.recipient)?;
    let holder = row.recipient_id;
    let guid = row.recipient_id_guid.to_string();
    let env = EnvelopeTabs {
        envelope_id: fresh.envelope.id,
        draft: fresh.envelope.status == EnvelopeStatus::Created,
        documents: document_ids(fresh),
        pages: &held.pages,
        tabs: &held.tabs,
        sources: &held.sources,
        switches: fresh.rules()?.tabs,
    };
    let mut added = TabWrites::default();
    let mut answers = Vec::with_capacity(call.parsed.items.len());
    for item in &call.parsed.items {
        match plan(&env, &added, holder, &one_item(item), false) {
            Ok(writes) => {
                answers.push(placed_json(
                    item.tab_type,
                    &PlacedTabs::of(writes.clone()),
                    &guid,
                )?);
                added.extend(writes);
            }
            Err(ApiError::Internal) => return Err(ApiError::Internal),
            Err(e) => answers.push(item_error(item, &e)?),
        }
    }
    let mut change = fresh.unchanged().with(answers);
    change.add_placed(holder, PlacedTabs::of(added));
    Ok(change)
}

/// The tabs of a `POST` after the send, placed on the read at `version`,
/// one result per item; and the documents that read opened.
struct Posted {
    version: u64,
    rules: Rules,
    items: Vec<Result<PlacedTabs, ApiError>>,
    sent: SentEnvelope,
}

/// The first read of a `POST` after the send (rolled back), then each item
/// planned on it and placed inline with no transaction open, within one
/// `api.send_budget_secs` for the call, as `POST …/recipients` does: what
/// an item opened, the next one uses. An item's error fails that item; a
/// server fault fails the call.
async fn place_posted(target: &Target<'_>, call: &TabCall) -> Result<Posted, ApiError> {
    let state = target.state;
    let viewer = target.viewer();
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let fresh = Fresh::read(&mut *tx, target).await?;
    let held = Held::read(&mut *tx, target, &fresh).await?;
    let mut sent = SentEnvelope::read(
        &mut *tx,
        target.account().id,
        &viewer,
        target.envelope_id,
        &fresh.documents,
        &held.pages,
    )
    .await?;
    tx.rollback().await.map_err(store_error)?;
    fresh.check_open()?;
    // A sent envelope never becomes a draft again; fail closed.
    if fresh.envelope.status == EnvelopeStatus::Created {
        return Err(ApiError::EnvelopeInvalidStatus);
    }
    let holder = signer_of(&fresh, &call.recipient)?.recipient_id;
    let rules = fresh.rules()?.clone();
    let takes = takes_tabs(&fresh.state(), holder);
    // Only a caller's request places tabs after the send (fail closed).
    if !target.is_caller() {
        return Err(ApiError::internal(
            "tabs",
            &"tabs placed after the send without a caller",
        ));
    }
    let budget = Duration::from_secs(state.config.send_budget_secs);
    let deadline = tokio::time::Instant::now() + budget;
    let stored = count_of(&held.tabs, &held.sources);
    let documents = document_ids(&fresh);
    let mut added = TabWrites::default();
    let mut counted = 0;
    let mut items = Vec::with_capacity(call.parsed.items.len());
    for item in &call.parsed.items {
        let pages = sent.pages();
        let env = EnvelopeTabs {
            envelope_id: fresh.envelope.id,
            draft: takes,
            documents: documents.clone(),
            pages: &pages,
            tabs: &held.tabs,
            sources: &held.sources,
            switches: rules.tabs,
        };
        let planned = plan(&env, &added, holder, &one_item(item), false);
        let placed = match planned {
            Ok(writes) => {
                let others = stored + counted;
                place_after_send(
                    state,
                    target.account(),
                    &mut sent,
                    holder,
                    writes,
                    others,
                    deadline,
                )
                .await
            }
            Err(e) => Err(e),
        };
        // `Busy` (no render slot came free within the budget) is the
        // server's state, not the item's: like `Internal` it ends the call
        // (#73, D-0149). Nothing of the call is stored by then: the read
        // above was rolled back, `place_after_send` only reads blobs and
        // keeps what it opens in `sent`, and the write and `store_opened`
        // come after this function.
        if let Err(e @ (ApiError::Internal | ApiError::Busy)) = &placed {
            return Err(e.clone());
        }
        if let Ok(p) = &placed {
            added.extend(p.writes.clone());
            counted += p.count();
        }
        items.push(placed);
    }
    Ok(Posted {
        version: fresh.envelope.version,
        rules,
        items,
        sent,
    })
}

/// The write of a `POST` after the send, at the version of its first read:
/// each item's placement, checked against the pages the write's own read
/// finds stored ([`PlacedTabs::checked_against`]); one `add_tabs` event for
/// the items applied.
fn post_after_send(
    fresh: &Fresh,
    held: &Held,
    call: &TabCall,
    posted: &Posted,
) -> Result<Change<Vec<Value>>, ApiError> {
    fresh.check_rules(&posted.rules)?;
    fresh.check_open()?;
    let row = signer_of(fresh, &call.recipient)?;
    let guid = row.recipient_id_guid.to_string();
    if posted.items.len() != call.parsed.items.len() {
        return Err(ApiError::internal("tabs", &"an item was not placed"));
    }
    let mut merged = PlacedTabs::default();
    let mut answers = Vec::with_capacity(posted.items.len());
    for (item, placed) in call.parsed.items.iter().zip(&posted.items) {
        match placed.clone().and_then(|p| p.checked_against(&held.pages)) {
            Ok(p) => {
                answers.push(placed_json(item.tab_type, &p, &guid)?);
                merged.merge(p);
            }
            Err(ApiError::Internal) => return Err(ApiError::Internal),
            Err(e) => answers.push(item_error(item, &e)?),
        }
    }
    let mut change = fresh.unchanged().with(answers);
    change.add_placed(row.recipient_id, merged);
    Ok(change)
}

/// Stores the pages a call after the send opened (`opened`), each with
/// `insert_pages_if_none` in one transaction of its own, once the call's
/// write committed; a list stored meanwhile is kept (`ListExists`). A
/// failure is logged and changes nothing of the answer.
// READING: the pages an item opened stay stored when that item fails
// after its `Open` (a fixed tab off its page, an anchor not found, a move
// off its page), as a read of the document would store them (spec §9.4):
// they are the document's, whatever became of the item. They are stored
// only after a write that committed, so a call that lost its race stores
// none, and with no audit event and no version, like a read's. Those an
// applied item rests on were written with its tabs already.
async fn store_opened(target: &Target<'_>, opened: Vec<PagesWrite>) {
    if opened.is_empty() {
        return;
    }
    if insert_opened(target, &opened).await.is_err() {
        tracing::warn!("the pages a tab call opened were not stored");
    }
}

async fn insert_opened(target: &Target<'_>, opened: &[PagesWrite]) -> Result<(), ApiError> {
    let account = target.account().id;
    let viewer = target.viewer();
    let mut tx = target.state.store.begin().await.map_err(store_error)?;
    for write in opened {
        tx.insert_pages_if_none(
            account,
            &viewer,
            target.envelope_id,
            write.document_id,
            write.opened_blob,
            &write.pages,
            target.kind,
        )
        .await
        .map_err(store_error)?;
    }
    tx.commit().await.map_err(store_error)
}

// ----------------------------------------------- finding the stored tabs

/// A stored tab a `PUT` or `DELETE` item names: a row, or a `pending`
/// source (answered under its own ID, spec §5.6).
#[derive(Clone, Copy)]
enum Found<'a> {
    Row(&'a TabRow),
    Source(&'a AnchorSourceRow),
}

impl<'a> Found<'a> {
    fn id(self) -> TabId {
        match self {
            Found::Row(row) => row.tab_id,
            Found::Source(source) => source.source_id,
        }
    }

    fn kind(self) -> TabKind {
        match self {
            Found::Row(row) => row.tab_type,
            Found::Source(source) => source.tab_type,
        }
    }

    fn shown(self, sources: &'a [AnchorSourceRow]) -> Shown<'a> {
        match self {
            Found::Row(row) => Shown::row(row, sources),
            Found::Source(source) => Shown::source(source),
        }
    }
}

/// The stored tabs and the `pending` sources by ID, for the items of a
/// `PUT` or `DELETE`.
struct ById<'a> {
    tabs: BTreeMap<TabId, &'a TabRow>,
    sources: BTreeMap<TabId, &'a AnchorSourceRow>,
}

impl<'a> ById<'a> {
    fn of(held: &'a Held) -> ById<'a> {
        ById::only(held, |_| true)
    }

    /// Those that `item` names, for one item among many held.
    fn named(held: &'a Held, item: &TabItem) -> ById<'a> {
        let radios = item.input.radios.iter().map(|r| r.tab_id.as_deref());
        let ids = radios.chain([item.input.tab_id.as_deref()]);
        let ids: BTreeSet<TabId> = ids.flatten().filter_map(parse_id).collect();
        ById::only(held, |id| ids.contains(&id))
    }

    fn only(held: &'a Held, wanted: impl Fn(TabId) -> bool) -> ById<'a> {
        let pending = |s: &&AnchorSourceRow| s.state == SourceState::Pending && wanted(s.source_id);
        let tabs = held.tabs.iter().filter(|t| wanted(t.tab_id));
        ById {
            tabs: tabs.map(|t| (t.tab_id, t)).collect(),
            sources: held
                .sources
                .iter()
                .filter(pending)
                .map(|s| (s.source_id, s))
                .collect(),
        }
    }

    /// The tab of `holder` that a non-group item names by `tabId` in its
    /// own list (a tab of another type is not found): a row, else a
    /// `pending` source. A radio is only ever named through its group.
    fn tab(&self, holder: u32, item: &TabItem) -> Option<Found<'a>> {
        let id = parse_id(item.input.tab_id.as_deref()?)?;
        let kind = TabKind::Tab(item.tab_type);
        let row = self.tabs.get(&id).filter(|t| {
            t.recipient_id == holder && t.tab_type == kind && t.parent_tab_id.is_none()
        });
        let source = || {
            self.sources.get(&id).filter(|s| {
                s.recipient_id == holder && s.tab_type == kind && s.group_tab_id.is_none()
            })
        };
        row.map(|t| Found::Row(t))
            .or_else(|| source().map(|s| Found::Source(s)))
    }

    /// The radio of `group` a radio of a group item names by `tabId`: a
    /// row, else a `pending` anchored radio.
    fn radio(&self, group: &TabRow, sent: Option<&str>) -> Option<Found<'a>> {
        let id = parse_id(sent?)?;
        let row = self
            .tabs
            .get(&id)
            .filter(|t| t.tab_type == TabKind::Radio && t.parent_tab_id == Some(group.tab_id));
        let source = || {
            self.sources
                .get(&id)
                .filter(|s| s.group_tab_id == Some(group.tab_id))
        };
        row.map(|t| Found::Row(t))
            .or_else(|| source().map(|s| Found::Source(s)))
    }
}

/// Fails a group item of a `PUT` or `DELETE` that names more radios than a
/// tab may have, as `check_tab` fails one of a `POST`.
fn check_radio_count(item: &TabItem) -> Result<(), ApiError> {
    if item.input.radios.len() > MAX_ITEMS_IN_TAB {
        return Err(ApiError::InvalidParameterAt {
            path: format!("{}.radios", item.path()),
        });
    }
    Ok(())
}

/// The radio group of `holder` a group item names by its `groupName` (byte
/// for byte) together with its `documentId` (the spec file's `radioGroup`
/// has no `tabId`).
fn find_group<'a>(tabs: &'a [TabRow], holder: u32, item: &TabItem) -> Option<&'a TabRow> {
    let document = item
        .input
        .document_id
        .as_deref()
        .and_then(|d| caller_id(d).ok())?;
    let name = item.input.group_name.as_deref().unwrap_or_default();
    tabs.iter().find(|t| {
        t.recipient_id == holder
            && t.tab_type == TabKind::Tab(TabType::RadioGroup)
            && t.document_id == Some(document)
            && t.props.group_name == name
    })
}

/// The details of the one audit event of a `PUT` or `DELETE`: the recipient
/// and each tab the call wrote as `tabId:type`, as `add_tabs` names them.
pub(crate) fn edit_details(holder: u32, written: &[(TabId, TabKind)]) -> BTreeMap<String, String> {
    let tabs: Vec<String> = written
        .iter()
        .map(|(id, kind)| format!("{id}:{}", kind_name(*kind)))
        .collect();
    BTreeMap::from([
        ("recipient_id".to_owned(), holder.to_string()),
        ("tabs".to_owned(), tabs.join(",")),
    ])
}

/// Whether a field was sent with a value.
fn present_text(field: &Option<String>) -> bool {
    field.as_deref().is_some_and(|s| !s.is_empty())
}

// ------------------------------------------------------------------- PUT

/// `Recipients_PutRecipientTabs`: changes the signer's tabs the request
/// names (spec §5.7, plan reading 9): each by `tabId` in its own list, a
/// radio group by `groupName` and `documentId`, its radios by `tabId`. The
/// stored tab is read back into core's input, the sent fields laid over it
/// (anchor fields, `tabId` and `recipientId` ignored) and the whole checked
/// again by `check_tab`, so every move is checked at once against the
/// stored pages. A moved anchor-placed tab is detached (spec §6.6); a moved
/// transformed tab stays `transform`. One `update_tabs` event for the
/// call. After the send only a signer still `created` takes changes, and a
/// move onto a document without stored pages opens it first
/// ([`open_for_put`]); that call writes at the version of its read
/// ([`Retry::Never`]), every other one with [`Retry::Fresh`]. Answers
/// `200` with the request's tabs.
pub async fn put_recipient_tabs(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let call = TabCall::read(&params, req).await?;
    put_recipient_tabs_of(&state, &caller, call).await
}

/// [`put_recipient_tabs`] once its call is read, on an envelope or a
/// template.
pub(crate) async fn put_recipient_tabs_of(
    state: &ApiState,
    caller: &Caller,
    call: TabCall,
) -> Result<Json<Value>, ApiError> {
    let writer = caller.writer();
    let client_ip = call.client_ip.clone();
    let mut target = Target::of(call.kind, state, &writer, call.envelope_id, client_ip);
    let opened = open_for_put(&target, &call).await?;
    let answers = match &opened {
        None => {
            let write = |fresh: &Fresh, held: &Held| put_change(fresh, held, &call, None);
            write_envelope_with(&target, Retry::Fresh, true, write).await?
        }
        Some(opened) => {
            // The worker work may take long: the write has the time after it.
            target.stamp();
            let version = opened.version;
            let write = |fresh: &Fresh, held: &Held| put_change(fresh, held, &call, Some(opened));
            let retry = Retry::Never { version };
            let answers = write_envelope_with(&target, retry, true, write).await?;
            store_opened(&target, opened.sent.opened()).await;
            answers
        }
    };
    call.note_tooltip(state, caller);
    Ok(Json(listed_answers(&call.parsed.items, answers)))
}

/// The documents a `PUT` after the send opened, on its read at `version`,
/// and the error of each that could not be opened.
struct Opened {
    version: u64,
    sent: SentEnvelope,
    errors: BTreeMap<u32, ApiError>,
}

/// The documents the items of a `PUT` move a stored row onto with a
/// position they send (`documentId`, `pageNumber`, `xPosition` or
/// `yPosition`): those whose pages the check of the move needs.
fn moved_onto(held: &Held, holder: u32, parsed: &ParsedTabs) -> BTreeSet<u32> {
    let mut out = BTreeSet::new();
    let by_id = ById::of(held);
    for item in &parsed.items {
        if item.tab_type == TabType::RadioGroup {
            if check_radio_count(item).is_err() {
                continue;
            }
            let Some(group) = find_group(&held.tabs, holder, item) else {
                continue;
            };
            for radio in &item.input.radios {
                let found = by_id.radio(group, radio.tab_id.as_deref());
                let moves = [&radio.page_number, &radio.x_position, &radio.y_position]
                    .into_iter()
                    .any(present_text);
                if moves && matches!(found, Some(Found::Row(_))) {
                    out.extend(group.document_id);
                }
            }
            continue;
        }
        let Some(Found::Row(row)) = by_id.tab(holder, item) else {
            continue;
        };
        let i = &item.input;
        let moves = [&i.document_id, &i.page_number, &i.x_position, &i.y_position]
            .into_iter()
            .any(present_text);
        if moves {
            let sent = i.document_id.as_deref().and_then(|d| caller_id(d).ok());
            out.extend(sent.or(row.document_id));
        }
    }
    out
}

/// A row that is never written: a fixed tab at the top-left corner of page
/// 1 of `document_id`, for [`place_after_send`] to `Open` the document
/// (only the pages it opens are kept).
fn probe_row(envelope_id: EnvelopeId, holder: u32, document_id: u32) -> TabRow {
    TabRow {
        envelope_id,
        tab_id: TabId::new(),
        recipient_id: holder,
        tab_type: TabKind::Tab(TabType::Text),
        parent_tab_id: None,
        origin: TabOrigin::Fixed,
        document_id: Some(document_id),
        position: Some(TabPosition {
            page: 1,
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }),
        label: String::new(),
        value: String::new(),
        original_value: None,
        locked: None,
        required: None,
        tab_order: None,
        props: TabProps::default(),
        seq: 0,
    }
}

/// The first read of a `PUT` (rolled back). After the send, for a signer
/// still `created`, each document the items move a stored row onto that has
/// no stored pages is opened through the preparer, with no transaction
/// open, within one `api.send_budget_secs` (spec §5.7, §9.4). `None` when no
/// document needs it: the write then rests on nothing outside its
/// transaction.
async fn open_for_put(target: &Target<'_>, call: &TabCall) -> Result<Option<Opened>, ApiError> {
    let state = target.state;
    let viewer = target.viewer();
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let fresh = Fresh::read(&mut *tx, target).await?;
    let held = Held::read(&mut *tx, target, &fresh).await?;
    fresh.check_open()?;
    let holder = signer_of(&fresh, &call.recipient)?.recipient_id;
    let after_send = fresh.envelope.status != EnvelopeStatus::Created;
    let documents = document_ids(&fresh);
    let wanted: BTreeSet<u32> = if after_send && takes_tabs(&fresh.state(), holder) {
        moved_onto(&held, holder, &call.parsed)
            .into_iter()
            .filter(|d| documents.contains(d) && !held.pages.contains_key(d))
            .collect()
    } else {
        BTreeSet::new()
    };
    if wanted.is_empty() {
        tx.rollback().await.map_err(store_error)?;
        return Ok(None);
    }
    let mut sent = SentEnvelope::read(
        &mut *tx,
        target.account().id,
        &viewer,
        target.envelope_id,
        &fresh.documents,
        &held.pages,
    )
    .await?;
    tx.rollback().await.map_err(store_error)?;
    // Only a caller's request opens a document after the send (fail closed).
    if !target.is_caller() {
        return Err(ApiError::internal(
            "tabs",
            &"tabs moved after the send without a caller",
        ));
    }
    let budget = Duration::from_secs(state.config.send_budget_secs);
    let deadline = tokio::time::Instant::now() + budget;
    let mut errors = BTreeMap::new();
    for document_id in wanted {
        let probe = TabWrites {
            tabs: vec![probe_row(fresh.envelope.id, holder, document_id)],
            sources: Vec::new(),
        };
        match place_after_send(
            state,
            target.account(),
            &mut sent,
            holder,
            probe,
            0,
            deadline,
        )
        .await
        {
            Ok(_) => {}
            // `Busy` (no render slot came free within the budget) is the
            // server's state, not the document's: like `Internal` it ends
            // the call (#73, D-0149). Nothing is stored by then: the read
            // above was rolled back, `place_after_send` only reads blobs and
            // keeps what it opens in `sent`, and the write comes after.
            Err(e @ (ApiError::Internal | ApiError::Busy)) => return Err(e),
            Err(e) => {
                errors.insert(document_id, e);
            }
        }
    }
    Ok(Some(Opened {
        version: fresh.envelope.version,
        sent,
        errors,
    }))
}

/// A stored tab or source read back into core's input, as if it were sent
/// again: the inverse of `check_tab`'s reading, so a `PUT` checks the whole
/// tab with the sent fields over it. A placed row is fixed at its position
/// (its anchor, if any, is not searched again); a source keeps its anchor.
fn stored_input(s: &Shown<'_>) -> TabInput {
    let p = s.props;
    let numerical = match &p.numerical {
        Some(n) => NumericalInput {
            numerical_value: n.value.map(stored_text),
            min_numerical_value: (n.min != MIN_AMOUNT).then(|| stored_text(n.min)),
            max_numerical_value: (n.max != MAX_AMOUNT).then(|| stored_text(n.max)),
            validation_type: Some(n.validation_type.as_str().to_owned()),
            locale_policy: n.policy.clone(),
        },
        None => NumericalInput::default(),
    };
    let anchor = match (s.position, s.anchor) {
        (None, Some(a)) => anchor_input_of(a),
        _ => AnchorInput::default(),
    };
    let text = |v: &dyn fmt::Display| Some(v.to_string());
    TabInput {
        tab_id: None,
        document_id: s.document_id.and_then(|d| text(&d)),
        page_number: s.position.and_then(|(page, _, _)| text(&page)),
        x_position: s.position.and_then(|(_, x, _)| text(&x)),
        y_position: s.position.and_then(|(_, _, y)| text(&y)),
        anchor,
        tab_label: Some(s.label.to_owned()),
        name: Some(p.name.clone()),
        tooltip: Some(p.tooltip.clone()),
        locked: s.locked.map(bool_text),
        required: s.required.map(bool_text),
        tab_order: s.tab_order.and_then(|o| text(&o)),
        recipient_id: None,
        width: s.size.and_then(|(w, _)| text(&w)),
        height: s.size.and_then(|(_, h)| text(&h)),
        scale_value: p.scale_value.and_then(|v| text(&v)),
        value: Some(s.value.to_owned()),
        font: p.font.clone(),
        font_size: p.font_size.map(|f| f.as_str().to_owned()),
        bold: p.bold.map(bool_text),
        max_length: p.max_length.and_then(|m| text(&m)),
        optional: p.optional.map(bool_text),
        selected: p.selected.map(bool_text),
        group_name: None,
        radios: Vec::new(),
        list_items: p
            .list_items
            .iter()
            .map(|i| ListItemInput {
                text: Some(i.text.clone()),
                value: Some(i.value.clone()),
                selected: Some(bool_text(i.selected)),
            })
            .collect(),
        numerical,
    }
}

/// A stored anchor as core's input, every field spelled out.
fn anchor_input_of(a: &AnchorSpec) -> AnchorInput {
    AnchorInput {
        text: Some(a.text.clone()),
        x_offset: Some(a.x_offset.to_string()),
        y_offset: Some(a.y_offset.to_string()),
        units: Some(units_name(a.units).to_owned()),
        ignore_if_not_present: Some(bool_text(a.ignore_if_not_present)),
        case_sensitive: Some(bool_text(a.case_sensitive)),
        match_whole_word: Some(bool_text(a.whole_word)),
        allow_white_space: Some(bool_text(a.allow_white_space)),
        horizontal_alignment: Some(alignment_name(a.alignment).to_owned()),
    }
}

/// The sent fields of a `PUT` item laid over the stored ones (`stored`):
/// a field sent wins. The anchor fields, `tabId` and `recipientId` are
/// ignored (plan reading 9).
// READING: `listItems` replace the stored items only when the request sends
// some (an empty list keeps them), and `localePolicy` replaces the stored
// policy only when one of its fields is sent, as a request cannot tell an
// absent list or policy from an empty one here.
fn overlay(stored: TabInput, sent: &TabInput) -> TabInput {
    let or = |sent: &Option<String>, stored: Option<String>| sent.clone().or(stored);
    let n = &sent.numerical;
    let sp = &n.locale_policy;
    let policy_sent = sp.culture.is_some()
        || sp.currency_code.is_some()
        || sp.positive.is_some()
        || sp.negative.is_some()
        || sp.long_currency;
    let kept = stored.numerical;
    TabInput {
        tab_id: None,
        document_id: or(&sent.document_id, stored.document_id),
        page_number: or(&sent.page_number, stored.page_number),
        x_position: or(&sent.x_position, stored.x_position),
        y_position: or(&sent.y_position, stored.y_position),
        anchor: stored.anchor,
        tab_label: or(&sent.tab_label, stored.tab_label),
        name: or(&sent.name, stored.name),
        tooltip: or(&sent.tooltip, stored.tooltip),
        locked: or(&sent.locked, stored.locked),
        required: or(&sent.required, stored.required),
        tab_order: or(&sent.tab_order, stored.tab_order),
        recipient_id: None,
        width: or(&sent.width, stored.width),
        height: or(&sent.height, stored.height),
        scale_value: or(&sent.scale_value, stored.scale_value),
        value: or(&sent.value, stored.value),
        font: or(&sent.font, stored.font),
        font_size: or(&sent.font_size, stored.font_size),
        bold: or(&sent.bold, stored.bold),
        max_length: or(&sent.max_length, stored.max_length),
        optional: or(&sent.optional, stored.optional),
        selected: or(&sent.selected, stored.selected),
        group_name: stored.group_name,
        radios: Vec::new(),
        list_items: if sent.list_items.is_empty() {
            stored.list_items
        } else {
            sent.list_items.clone()
        },
        numerical: NumericalInput {
            numerical_value: or(&n.numerical_value, kept.numerical_value),
            min_numerical_value: or(&n.min_numerical_value, kept.min_numerical_value),
            max_numerical_value: or(&n.max_numerical_value, kept.max_numerical_value),
            validation_type: or(&n.validation_type, kept.validation_type),
            locale_policy: if policy_sent {
                sp.clone()
            } else {
                kept.locale_policy
            },
        },
    }
}

/// Whether a changed tab of type `t` takes the value its check computed:
/// the types that keep a sent value, `list` (its selected item) and
/// `numerical` (its display). Any other keeps its stored value, a value
/// sent for it ignored.
fn takes_new_value(t: TabType) -> bool {
    matches!(
        t,
        TabType::Text
            | TabType::Email
            | TabType::Number
            | TabType::Date
            | TabType::Note
            | TabType::List
            | TabType::Numerical
    )
}

/// A changed tab's size (D-0003): a type that takes `width` and `height`
/// has the sent ones, else the stored ones; `signHere` is sized again only
/// when `scaleValue` is sent, `initialHere` only when one of `width`,
/// `height` and `scaleValue` is.
// READING: otherwise the stored size stays, so a transformed tab keeps its
// field's size and a change of `fontSize` alone keeps the height.
fn new_size(
    t: TabType,
    tab: &Tab,
    sent: &TabInput,
    stored: Option<(u32, u32)>,
) -> Result<(u32, u32), ApiError> {
    let checked = tab.width.zip(tab.height);
    let again = match t.size_rule() {
        SizeRule::Size => true,
        SizeRule::ScaleOnly => present_text(&sent.scale_value),
        SizeRule::SizeAndScale => [&sent.width, &sent.height, &sent.scale_value]
            .into_iter()
            .any(present_text),
        SizeRule::NoSize => false,
    };
    let size = if again { checked } else { stored.or(checked) };
    size.ok_or_else(|| ApiError::internal("tabs", &"a changed tab has no size"))
}

/// A core refusal of a radio checked alone (as `radios[0]` of a group) on
/// the path of the radio `j` of `item`.
fn radio_error(e: TabError, item: &TabItem, j: usize) -> ApiError {
    match e {
        TabError::Invalid { path } => {
            let alone = format!("{}.radios[0]", item.path());
            let path = match path.strip_prefix(&alone) {
                Some(rest) => format!("{}.radios[{j}]{rest}", item.path()),
                None => path,
            };
            ApiError::InvalidParameterAt { path }
        }
        other => tab_error(other),
    }
}

/// What one item of a `PUT` changes, applied only when the item succeeds.
#[derive(Default)]
struct Staged {
    /// The tabs and sources the item named and changed: a later item
    /// naming one of them again is `TAB_DOES_NOT_EXIST`. A radio only
    /// deselected by the item's choice is not named.
    named: Vec<TabId>,
    updated: Vec<(TabRow, Detach)>,
    sources: Vec<AnchorSourceRow>,
    clears: bool,
    /// The corners of the moves onto documents this call opened.
    corners: Vec<(u32, (u32, i64, i64))>,
}

/// The answer of one radio of a group item of a `PUT`.
enum RadioOutcome {
    Row(usize),
    Source(usize),
    Failed(Value),
}

/// One `PUT …/tabs` as its write decides it.
struct Put<'a> {
    holder: u32,
    guid: String,
    documents: Vec<u32>,
    /// The stored pages, and those this call opened.
    pages: &'a BTreeMap<u32, Vec<PageBox>>,
    /// The documents this call opened.
    opened: BTreeSet<u32>,
    /// The documents this call could not open, with why.
    open_errors: Option<&'a BTreeMap<u32, ApiError>>,
    draft: bool,
    held: &'a Held,
    by_id: ById<'a>,
    /// The tabs and sources the items before named and changed (not those
    /// only deselected by another radio's choice): named again, they are
    /// `TAB_DOES_NOT_EXIST`.
    seen: BTreeSet<TabId>,
    edits: TabEdits,
    written: Vec<(TabId, TabKind)>,
    corners: BTreeMap<u32, Vec<(u32, i64, i64)>>,
}

impl Put<'_> {
    fn check_raw(&self, t: TabType, input: &TabInput, index: usize) -> Result<Tab, TabError> {
        let pages_of = |document: u32| self.pages.get(&document).cloned();
        let pages: &dyn Fn(u32) -> Option<Vec<PageBox>> = &pages_of;
        let ctx = TabContext {
            holder: self.holder,
            documents: &self.documents,
            pages: Some(pages),
            index,
        };
        check_tab(t, input, &ctx)
    }

    /// A stored row moved onto `document`. On a draft, a document without
    /// stored pages leaves the check to preparation. After the send its
    /// pages must be known: one this call opened has them written with the
    /// change, with the corner; one it could not open fails the item with
    /// why.
    // READING: a move after the send onto a document whose pages are not
    // known to the write, although the call's first read did not open it,
    // is a race the call lost: the item fails with `ENVELOPE_INVALID_STATUS`.
    fn landing(
        &self,
        document: u32,
        corner: (u32, i64, i64),
        staged: &mut Staged,
    ) -> Result<(), ApiError> {
        if self.opened.contains(&document) {
            staged.corners.push((document, corner));
            return Ok(());
        }
        if self.draft || self.pages.contains_key(&document) {
            return Ok(());
        }
        match self.open_errors.and_then(|errors| errors.get(&document)) {
            Some(e) => Err(e.clone()),
            None => Err(ApiError::EnvelopeInvalidStatus),
        }
    }

    /// Applies what a successful item changes.
    fn apply(&mut self, staged: Staged) {
        self.seen.extend(staged.named);
        for (row, detach) in staged.updated {
            if !self.written.contains(&(row.tab_id, row.tab_type)) {
                self.written.push((row.tab_id, row.tab_type));
            }
            if detach == Detach::No {
                self.edits.sources_updated.extend(self.first_match(&row));
            }
            self.edits.updated.push((row, detach));
        }
        for source in staged.sources {
            if !self.written.contains(&(source.source_id, source.tab_type)) {
                self.written.push((source.source_id, source.tab_type));
            }
            self.edits.sources_updated.push(source);
        }
        self.edits.clears_marks |= staged.clears;
        for (document, corner) in staged.corners {
            self.corners.entry(document).or_default().push(corner);
        }
    }

    /// The source of `row`, when the row is its first match (it has the
    /// source's ID), with the row's fields: a document change places the
    /// tab again from them (D-0146).
    fn first_match(&self, row: &TabRow) -> Option<AnchorSourceRow> {
        let TabOrigin::Anchor { source_id } = row.origin else {
            return None;
        };
        if source_id != row.tab_id {
            return None;
        }
        let source = self
            .held
            .sources
            .iter()
            .find(|s| s.source_id == source_id)?;
        Some(AnchorSourceRow {
            fields: SourceFields {
                width: row.position.map(|p| p.width),
                height: row.position.map(|p| p.height),
                label: row.label.clone(),
                value: row.value.clone(),
                locked: row.locked,
                required: row.required,
                tab_order: row.tab_order,
                props: row.props.clone(),
                meets_field: source.fields.meets_field,
            },
            ..source.clone()
        })
    }

    /// A non-group item: the tab it names, changed and checked again.
    fn tab(&self, item: &TabItem) -> Result<(Staged, Value), ApiError> {
        let found = self
            .by_id
            .tab(self.holder, item)
            .filter(|f| !self.seen.contains(&f.id()))
            .ok_or_else(|| ApiError::TabDoesNotExist { path: item.path() })?;
        if item.bad_long_currency {
            return Err(ApiError::InvalidParameterAt {
                path: format!("{}.localePolicy.useLongCurrencyFormat", item.path()),
            });
        }
        let t = item.tab_type;
        let shown = found.shown(&self.held.sources);
        let mut input = overlay(stored_input(&shown), &item.input);
        if matches!(found, Found::Source(_)) {
            // READING: a source not placed yet keeps its anchor, which
            // cannot change (plan reading 9): the position fields a `PUT`
            // sends for it are ignored.
            input.document_id = None;
            input.page_number = None;
            input.x_position = None;
            input.y_position = None;
        }
        if t == TabType::InitialHere {
            // Its stored size is scaled already: sized again from the one
            // before the scale.
            // READING: a dimension sent as it is answered is unchanged, so
            // that an echo of a read keeps the size.
            let unscaled = shown.props.unscaled;
            let side = |sent: &Option<String>, shown: Option<u32>, unscaled: Option<u32>| {
                let echo = sent.as_deref().and_then(|s| s.parse().ok()) == shown;
                match sent {
                    Some(s) if !s.is_empty() && !(echo && unscaled.is_some()) => sent.clone(),
                    _ => unscaled.map(|n| n.to_string()),
                }
            };
            let (width, height) = shown.size.unzip();
            let (old_width, old_height) = unscaled.unzip();
            input.width = side(&item.input.width, width, old_width);
            input.height = side(&item.input.height, height, old_height);
        }
        let tab = self.check_raw(t, &input, item.index).map_err(tab_error)?;
        let (width, height) = new_size(t, &tab, &item.input, shown.size)?;
        let label = if item.input.tab_label.is_some() {
            tab.label.clone()
        } else {
            shown.label.to_owned()
        };
        let value = if takes_new_value(t) {
            tab.value.clone()
        } else {
            shown.value.to_owned()
        };
        // READING: a value sent as it is stored changes nothing (an echo of
        // a read), so one that a form field gave stays the field's, with the
        // documents it came from. For a list the whole list of items (text,
        // value and selection of each, in order) must be unchanged too: items
        // may share a value, so a swap of two of them, or an earlier item
        // given the selected value, is a sender's choice that a later
        // replacement of the PDF must not undo. A `PUT` without `listItems`
        // keeps the stored list (`overlay`), so it compares equal.
        let mut props = tab.props;
        props.from_field = shown.props.from_field
            && value == shown.value
            && props.list_items == shown.props.list_items;
        if props.from_field {
            props
                .field_documents
                .clone_from(&shown.props.field_documents);
        }
        // A dimension that isn't sent keeps how it came about: a text placed
        // without one is drawn on one line, also after a move.
        if !present_text(&item.input.width) {
            props.auto_width = shown.props.auto_width;
        }
        if !present_text(&item.input.height) {
            props.one_line = shown.props.one_line;
        }
        let mut staged = Staged::default();
        match found {
            Found::Row(row) => {
                let Placement::Fixed {
                    document_id,
                    page,
                    x,
                    y,
                } = tab.placement
                else {
                    return Err(ApiError::internal(
                        "tabs",
                        &"a stored tab checked as anchored",
                    ));
                };
                let corner = (page, x, y);
                let moved = row.document_id != Some(document_id)
                    || row.position.map(|p| (p.page, p.x, p.y)) != Some(corner);
                if moved {
                    self.landing(document_id, corner, &mut staged)?;
                }
                let anchored = matches!(row.origin, TabOrigin::Anchor { .. });
                let (origin, detach) = if moved && anchored {
                    let new_source_id = TabId::new();
                    (TabOrigin::Fixed, Detach::Yes { new_source_id })
                } else {
                    (row.origin, Detach::No)
                };
                let new = TabRow {
                    origin,
                    document_id: Some(document_id),
                    position: Some(TabPosition {
                        page,
                        x,
                        y,
                        width,
                        height,
                    }),
                    label,
                    value,
                    locked: tab.locked,
                    required: tab.required,
                    tab_order: tab.tab_order,
                    props,
                    ..row.clone()
                };
                let transformed = matches!(row.origin, TabOrigin::Transform { .. });
                staged.clears = !transformed && (new.label != row.label || new.value != row.value);
                let answer = tab_json(t, &Shown::row(&new, &self.held.sources), &self.guid);
                staged.named.push(new.tab_id);
                staged.updated.push((new, detach));
                Ok((staged, answer))
            }
            Found::Source(source) => {
                let new = AnchorSourceRow {
                    fields: SourceFields {
                        width: Some(width),
                        height: Some(height),
                        label,
                        value,
                        locked: tab.locked,
                        required: tab.required,
                        tab_order: tab.tab_order,
                        props,
                        meets_field: source.fields.meets_field,
                    },
                    ..source.clone()
                };
                staged.clears = new.fields.label != source.fields.label
                    || new.fields.value != source.fields.value;
                let answer = tab_json(t, &Shown::source(&new), &self.guid);
                staged.named.push(new.source_id);
                staged.sources.push(new);
                Ok((staged, answer))
            }
        }
    }

    /// One radio `j` of a group item, changed and checked again as a radio
    /// of its group, on its group's document (a radio carries none).
    fn radio(
        &self,
        item: &TabItem,
        j: usize,
        group: &TabRow,
        found: Found<'_>,
        sent: &RadioInput,
        staged: &mut Staged,
    ) -> Result<RadioOutcome, ApiError> {
        let fault = |what: &'static str| ApiError::internal("tabs", &what);
        let document = group
            .document_id
            .ok_or_else(|| fault("a group has no document"))?;
        let shown = found.shown(&self.held.sources);
        let text = |v: &dyn fmt::Display| Some(v.to_string());
        let anchor = match (shown.position, shown.anchor) {
            (None, Some(a)) => anchor_input_of(a),
            _ => AnchorInput::default(),
        };
        let p = shown.props;
        // A `pending` anchored radio keeps its anchor: a sent position is
        // ignored, as for a source of another type.
        let placed = matches!(found, Found::Row(_));
        let position = |sent: &Option<String>, stored: Option<String>| {
            if placed {
                sent.clone().or(stored)
            } else {
                None
            }
        };
        let merged = RadioInput {
            tab_id: None,
            page_number: position(
                &sent.page_number,
                shown.position.and_then(|(page, _, _)| text(&page)),
            ),
            x_position: position(
                &sent.x_position,
                shown.position.and_then(|(_, x, _)| text(&x)),
            ),
            y_position: position(
                &sent.y_position,
                shown.position.and_then(|(_, _, y)| text(&y)),
            ),
            anchor,
            value: sent.value.clone().or_else(|| Some(shown.value.to_owned())),
            selected: sent.selected.clone().or_else(|| p.selected.map(bool_text)),
            locked: sent.locked.clone().or_else(|| shown.locked.map(bool_text)),
            required: sent
                .required
                .clone()
                .or_else(|| shown.required.map(bool_text)),
        };
        let input = TabInput {
            document_id: text(&document),
            group_name: Some(group.props.group_name.clone()),
            radios: vec![merged],
            ..TabInput::default()
        };
        let tab = self
            .check_raw(TabType::RadioGroup, &input, item.index)
            .map_err(|e| radio_error(e, item, j))?;
        let checked = tab
            .props
            .radios
            .into_iter()
            .next()
            .ok_or_else(|| fault("a checked group has no radio"))?;
        let props = TabProps {
            selected: Some(checked.selected),
            ..p.clone()
        };
        match found {
            Found::Row(row) => {
                let Placement::Fixed { page, x, y, .. } = checked.placement else {
                    return Err(fault("a stored radio checked as anchored"));
                };
                let corner = (page, x, y);
                let moved = row.position.map(|q| (q.page, q.x, q.y)) != Some(corner);
                if moved {
                    self.landing(document, corner, staged)?;
                }
                let anchored = matches!(row.origin, TabOrigin::Anchor { .. });
                let (origin, detach) = if moved && anchored {
                    let new_source_id = TabId::new();
                    (TabOrigin::Fixed, Detach::Yes { new_source_id })
                } else {
                    (row.origin, Detach::No)
                };
                let new = TabRow {
                    origin,
                    position: row.position.map(|q| TabPosition { page, x, y, ..q }),
                    value: checked.value,
                    locked: checked.locked,
                    required: checked.required,
                    props,
                    ..row.clone()
                };
                let transformed = matches!(row.origin, TabOrigin::Transform { .. });
                staged.clears |= !transformed && new.value != row.value;
                staged.updated.push((new, detach));
                Ok(RadioOutcome::Row(staged.updated.len() - 1))
            }
            Found::Source(source) => {
                let new = AnchorSourceRow {
                    fields: SourceFields {
                        value: checked.value,
                        locked: checked.locked,
                        required: checked.required,
                        props,
                        ..source.fields.clone()
                    },
                    ..source.clone()
                };
                staged.clears |= new.fields.value != source.fields.value;
                staged.sources.push(new);
                Ok(RadioOutcome::Source(staged.sources.len() - 1))
            }
        }
    }

    /// A group item: the group its `groupName` and `documentId` name, and
    /// the radios it lists by `tabId`, each changed or failed on its own. A
    /// radio the group does not hold is `TAB_DOES_NOT_EXIST` on that radio.
    // READING: a radio sent with `selected` true is the group's selection:
    // every other radio of the group is deselected in the same write; two
    // radios sent selected fail the item with `INVALID_REQUEST_PARAMETER`
    // on its `radios`. The group's own `value` and `tooltip` are ignored in
    // a `PUT`, and its `groupName` and `documentId` cannot change, as they
    // name it.
    fn group(&self, item: &TabItem) -> Result<(Staged, Value), ApiError> {
        check_radio_count(item)?;
        let group = find_group(&self.held.tabs, self.holder, item)
            .ok_or_else(|| ApiError::TabDoesNotExist { path: item.path() })?;
        let mut staged = Staged::default();
        let mut outcomes = Vec::with_capacity(item.input.radios.len());
        let mut listed: BTreeSet<TabId> = BTreeSet::new();
        let mut chosen: Vec<TabId> = Vec::new();
        for (j, sent) in item.input.radios.iter().enumerate() {
            let found = self
                .by_id
                .radio(group, sent.tab_id.as_deref())
                .filter(|f| !self.seen.contains(&f.id()) && !listed.contains(&f.id()))
                .map(|f| self.latest(f));
            let Some(found) = found else {
                let path = format!("{}.radios[{j}]", item.path());
                let error = ApiError::TabDoesNotExist { path };
                outcomes.push(RadioOutcome::Failed(radio_error_json(&error)?));
                continue;
            };
            listed.insert(found.id());
            match self.radio(item, j, group, found, sent, &mut staged) {
                Ok(outcome) => {
                    let selected = match &outcome {
                        RadioOutcome::Row(i) => staged.updated[*i].0.props.selected,
                        RadioOutcome::Source(i) => staged.sources[*i].fields.props.selected,
                        RadioOutcome::Failed(_) => None,
                    };
                    if present_text(&sent.selected) && selected == Some(true) {
                        chosen.push(found.id());
                    }
                    staged.named.push(found.id());
                    outcomes.push(outcome);
                }
                Err(ApiError::Internal) => return Err(ApiError::Internal),
                Err(e) => outcomes.push(RadioOutcome::Failed(radio_error_json(&e)?)),
            }
        }
        if chosen.len() > 1 {
            return Err(ApiError::InvalidParameterAt {
                path: format!("{}.radios", item.path()),
            });
        }
        if let [chosen] = chosen.as_slice() {
            self.deselect_others(group, *chosen, &mut staged);
        }
        let radios = outcomes
            .into_iter()
            .map(|outcome| match outcome {
                RadioOutcome::Row(i) => {
                    radio_json(&Shown::row(&staged.updated[i].0, &self.held.sources))
                }
                RadioOutcome::Source(i) => radio_json(&Shown::source(&staged.sources[i])),
                RadioOutcome::Failed(answer) => answer,
            })
            .collect();
        let answer = group_json(group, &self.guid, radios);
        Ok((staged, answer))
    }

    /// The tab or source `found` as the items before this one left it:
    /// its last change in this call, else as stored.
    fn latest<'s>(&'s self, found: Found<'s>) -> Found<'s> {
        let id = found.id();
        match found {
            Found::Row(_) => self
                .edits
                .updated
                .iter()
                .rev()
                .find(|(row, _)| row.tab_id == id)
                .map_or(found, |(row, _)| Found::Row(row)),
            Found::Source(_) => self
                .edits
                .sources_updated
                .iter()
                .rev()
                .find(|source| source.source_id == id)
                .map_or(found, Found::Source),
        }
    }

    /// Deselects every radio of `group` but `chosen`, so that the group
    /// keeps one selection (core refuses two): those the item changed, and
    /// every other one as the items before left it, a radio the item
    /// listed but failed on included.
    // READING: a radio whose own change failed is still deselected when
    // another radio of its group is chosen: the choice is the group's.
    fn deselect_others(&self, group: &TabRow, chosen: TabId, staged: &mut Staged) {
        for (row, _) in &mut staged.updated {
            if row.tab_id != chosen {
                row.props.selected = Some(false);
            }
        }
        for source in &mut staged.sources {
            if source.source_id != chosen {
                source.fields.props.selected = Some(false);
            }
        }
        let rows: BTreeSet<TabId> = staged.updated.iter().map(|(r, _)| r.tab_id).collect();
        for row in &self.held.tabs {
            let of_group =
                row.tab_type == TabKind::Radio && row.parent_tab_id == Some(group.tab_id);
            if !of_group || row.tab_id == chosen || rows.contains(&row.tab_id) {
                continue;
            }
            let Found::Row(latest) = self.latest(Found::Row(row)) else {
                continue;
            };
            if latest.props.selected == Some(true) {
                let mut new = latest.clone();
                new.props.selected = Some(false);
                staged.updated.push((new, Detach::No));
            }
        }
        let sources: BTreeSet<TabId> = staged.sources.iter().map(|s| s.source_id).collect();
        for source in &self.held.sources {
            let of_group =
                source.state == SourceState::Pending && source.group_tab_id == Some(group.tab_id);
            if !of_group || source.source_id == chosen || sources.contains(&source.source_id) {
                continue;
            }
            let Found::Source(latest) = self.latest(Found::Source(source)) else {
                continue;
            };
            if latest.fields.props.selected == Some(true) {
                let mut new = latest.clone();
                new.fields.props.selected = Some(false);
                staged.sources.push(new);
            }
        }
    }
}

/// The write of a `PUT` (module documentation of [`put_recipient_tabs`]):
/// each item on the envelope as the write reads it and as the items before
/// it left it; with `opened`, the pages of the documents its first read
/// opened, for the documents still without stored pages.
// READING: each item answers its tabs as that item left them; a later item
// of the same call may change one of them again (a radio deselected by a
// later choice), and the stored state is the last.
fn put_change(
    fresh: &Fresh,
    held: &Held,
    call: &TabCall,
    opened: Option<&Opened>,
) -> Result<Change<Vec<Value>>, ApiError> {
    fresh.check_open()?;
    let row = signer_of(fresh, &call.recipient)?;
    let holder = row.recipient_id;
    let takes = takes_tabs(&fresh.state(), holder);
    let mut pages = held.pages.clone();
    let mut opened_pages: BTreeMap<u32, PagesWrite> = BTreeMap::new();
    if let Some(opened) = opened {
        for write in opened.sent.opened() {
            if let Entry::Vacant(slot) = pages.entry(write.document_id) {
                slot.insert(page_boxes(&write.pages));
                opened_pages.insert(write.document_id, write);
            }
        }
    }
    let mut put = Put {
        holder,
        guid: row.recipient_id_guid.to_string(),
        documents: document_ids(fresh),
        pages: &pages,
        opened: opened_pages.keys().copied().collect(),
        open_errors: opened.map(|o| &o.errors),
        draft: fresh.envelope.status == EnvelopeStatus::Created,
        held,
        by_id: ById::of(held),
        seen: BTreeSet::new(),
        edits: TabEdits::default(),
        written: Vec::new(),
        corners: BTreeMap::new(),
    };
    let mut answers = Vec::with_capacity(call.parsed.items.len());
    for item in &call.parsed.items {
        let outcome = if !takes {
            // After the send only a signer still `created` takes changes.
            Err(ApiError::EnvelopeInvalidStatus)
        } else if item.tab_type == TabType::RadioGroup {
            put.group(item)
        } else {
            put.tab(item)
        };
        match outcome {
            Ok((staged, answer)) => {
                put.apply(staged);
                answers.push(answer);
            }
            Err(ApiError::Internal) => return Err(ApiError::Internal),
            Err(e) => answers.push(item_error(item, &e)?),
        }
    }
    let Put {
        edits,
        written,
        corners,
        ..
    } = put;
    let mut change = fresh.unchanged().with(answers);
    if !edits.is_empty() {
        for (document_id, checks) in corners {
            if let Some(mut write) = opened_pages.remove(&document_id) {
                write.checks = checks;
                change.pages.push(write);
            }
        }
        change.edit_tabs(UPDATE_TABS_ACTION, edit_details(holder, &written), edits);
    }
    Ok(change)
}

/// A stored tab as a request would give it, to make another one like it. A
/// size that nobody gave stays one that nobody gave.
pub(crate) fn copied(row: &TabRow) -> TabInput {
    let mut input = stored_input(&Shown::row(row, &[]));
    if let Some((width, height)) = row.props.unscaled {
        input.width = Some(width.to_string());
        input.height = Some(height.to_string());
    }
    if row.props.auto_width {
        input.width = None;
    }
    if row.props.one_line {
        input.height = None;
    }
    input
}

/// One change of a draft's field as `PUT …/tabs` makes it, but refused as a
/// whole: the rows it leaves, and whether it clears the marks of forms. A
/// radio is named in an item of its group.
pub(crate) fn edit_one(
    fresh: &Fresh,
    held: &Held,
    holder: u32,
    item: &TabItem,
) -> Result<(Vec<TabRow>, bool), ApiError> {
    let row = signer_of(fresh, &holder.to_string())?;
    let put = Put {
        holder,
        guid: row.recipient_id_guid.to_string(),
        documents: document_ids(fresh),
        pages: &held.pages,
        opened: BTreeSet::new(),
        open_errors: None,
        draft: true,
        held,
        by_id: ById::named(held, item),
        seen: BTreeSet::new(),
        edits: TabEdits::default(),
        written: Vec::new(),
        corners: BTreeMap::new(),
    };
    let staged = if item.tab_type == TabType::RadioGroup {
        let missing = || ApiError::TabDoesNotExist { path: item.path() };
        let group = find_group(&held.tabs, holder, item).ok_or_else(missing)?;
        let mut staged = Staged::default();
        for (j, sent) in item.input.radios.iter().enumerate() {
            let found = put.by_id.radio(group, sent.tab_id.as_deref());
            put.radio(
                item,
                j,
                group,
                found.ok_or_else(missing)?,
                sent,
                &mut staged,
            )?;
        }
        staged
    } else {
        put.tab(item)?.0
    };
    let rows = staged.updated.into_iter().map(|(row, _)| row).collect();
    Ok((rows, staged.clears))
}

// ---------------------------------------------------------------- DELETE

/// `Recipients_DeleteRecipientTabs`: deletes the signer's tabs the request
/// names, each by `tabId` in its own list, a radio by `tabId` in its group
/// item (named by `groupName` and `documentId`); a group goes with its last
/// radio, a source with its last placed tab (`delete_tab`), and a `pending`
/// source by its own ID (`delete_anchor_source`). An item or radio naming
/// nothing the signer holds, or named twice, is `TAB_DOES_NOT_EXIST`. One
/// `delete_tabs` event for the call, one write with [`Retry::Fresh`].
/// Answers `200` with each tab as it was.
pub async fn delete_recipient_tabs(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let call = TabCall::read(&params, req).await?;
    delete_recipient_tabs_of(&state, &caller, call).await
}

/// [`delete_recipient_tabs`] once its call is read, on an envelope or a
/// template.
pub(crate) async fn delete_recipient_tabs_of(
    state: &ApiState,
    caller: &Caller,
    call: TabCall,
) -> Result<Json<Value>, ApiError> {
    let writer = caller.writer();
    let client_ip = call.client_ip.clone();
    let target = Target::of(call.kind, state, &writer, call.envelope_id, client_ip);
    let write = |fresh: &Fresh, held: &Held| delete_change(fresh, held, &call);
    let answers = write_envelope_with(&target, Retry::Fresh, true, write).await?;
    call.note_tooltip(state, caller);
    Ok(Json(listed_answers(&call.parsed.items, answers)))
}

/// What a `DELETE` has decided so far.
#[derive(Default)]
struct Deletes {
    seen: BTreeSet<TabId>,
    edits: TabEdits,
    written: Vec<(TabId, TabKind)>,
}

impl Deletes {
    fn take(&mut self, found: Found<'_>) {
        self.seen.insert(found.id());
        self.written.push((found.id(), found.kind()));
        match found {
            Found::Row(row) => {
                self.edits.deleted.push(row.tab_id);
                let transformed = matches!(row.origin, TabOrigin::Transform { .. });
                self.edits.clears_marks |= !transformed;
            }
            Found::Source(source) => {
                self.edits.sources_deleted.push(source.source_id);
                self.edits.clears_marks = true;
            }
        }
    }
}

fn delete_change(
    fresh: &Fresh,
    held: &Held,
    call: &TabCall,
) -> Result<Change<Vec<Value>>, ApiError> {
    fresh.check_open()?;
    let row = signer_of(fresh, &call.recipient)?;
    let holder = row.recipient_id;
    let guid = row.recipient_id_guid.to_string();
    let takes = takes_tabs(&fresh.state(), holder);
    let by_id = ById::of(held);
    let mut deletes = Deletes::default();
    let mut answers = Vec::with_capacity(call.parsed.items.len());
    for item in &call.parsed.items {
        if !takes {
            // After the send only a signer still `created` takes changes.
            answers.push(item_error(item, &ApiError::EnvelopeInvalidStatus)?);
            continue;
        }
        let missing = ApiError::TabDoesNotExist { path: item.path() };
        if item.tab_type != TabType::RadioGroup {
            let found = by_id
                .tab(holder, item)
                .filter(|f| !deletes.seen.contains(&f.id()));
            match found {
                Some(found) => {
                    answers.push(tab_json(item.tab_type, &found.shown(&held.sources), &guid));
                    deletes.take(found);
                }
                None => answers.push(item_error(item, &missing)?),
            }
            continue;
        }
        if let Err(e) = check_radio_count(item) {
            answers.push(item_error(item, &e)?);
            continue;
        }
        let Some(group) = find_group(&held.tabs, holder, item) else {
            answers.push(item_error(item, &missing)?);
            continue;
        };
        let mut radios = Vec::with_capacity(item.input.radios.len());
        for (j, sent) in item.input.radios.iter().enumerate() {
            let found = by_id
                .radio(group, sent.tab_id.as_deref())
                .filter(|f| !deletes.seen.contains(&f.id()));
            match found {
                Some(found) => {
                    radios.push(radio_json(&found.shown(&held.sources)));
                    deletes.take(found);
                }
                None => {
                    let path = format!("{}.radios[{j}]", item.path());
                    radios.push(radio_error_json(&ApiError::TabDoesNotExist { path })?);
                }
            }
        }
        answers.push(group_json(group, &guid, radios));
    }
    let mut change = fresh.unchanged().with(answers);
    let details = edit_details(holder, &deletes.written);
    change.edit_tabs(DELETE_TABS_ACTION, details, deletes.edits);
    Ok(change)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use signxline_core::tabs::{Alignment, Units};

    use super::*;
    use crate::names::Shape;

    const MARKER: &str = "MARKER-7ab5-9b";

    fn parse(value: Value) -> Result<ParsedTabs, ApiError> {
        parse_tabs(Some(&value))
    }

    fn envelope<'a>(
        id: EnvelopeId,
        pages: &'a BTreeMap<u32, Vec<PageBox>>,
        tabs: &'a [TabRow],
        sources: &'a [AnchorSourceRow],
    ) -> EnvelopeTabs<'a> {
        EnvelopeTabs {
            envelope_id: id,
            draft: true,
            documents: vec![1, 2],
            pages,
            tabs,
            sources,
            switches: TabSwitches::ON,
        }
    }

    fn planned(value: Value) -> Result<TabWrites, ApiError> {
        let pages = BTreeMap::new();
        let env = envelope(EnvelopeId::new(), &pages, &[], &[]);
        plan(&env, &TabWrites::default(), 1, &parse(value)?, false)
    }

    fn fixed(x: u32) -> Value {
        json!({"documentId": "1", "pageNumber": "1", "xPosition": x.to_string(), "yPosition": "10"})
    }

    /// Every name of `value` in capitals.
    fn in_capitals(value: &Value) -> Value {
        match value {
            Value::Object(fields) => fields
                .iter()
                .map(|(name, value)| (name.to_uppercase(), in_capitals(value)))
                .collect(),
            Value::Array(items) => items.iter().map(in_capitals).collect(),
            other => other.clone(),
        }
    }

    /// The body of a tab write, spelled in capitals.
    fn parse_capitals(value: &Value) -> Result<ParsedTabs, ApiError> {
        let TabsBody(value) = parse_json(in_capitals(value).to_string().as_bytes())?;
        parse_tabs(Some(&value))
    }

    /// The type of the contract that the items of this list have.
    fn items_of(object: ContractType, list: &str) -> ContractType {
        match object.fields().iter().find(|(name, _)| *name == list) {
            Some((_, Shape::List(items))) => *items,
            other => panic!("{list} is {other:?} in the contract"),
        }
    }

    /// An object with every plain field of the contract that is not refused,
    /// each with a value of another length, which is what `Debug` shows.
    fn all_plain(of: ContractType) -> Map<String, Value> {
        let plain = of.fields().iter().enumerate();
        plain
            .filter(|(_, (name, shape))| {
                *shape == Shape::Value && !REFUSED_TAB_FIELDS.contains(name)
            })
            .map(|(i, (name, _))| ((*name).to_owned(), json!("x".repeat(i + 1))))
            .collect()
    }

    /// D-0180: each name that is read is the contract's, on one type of tab at
    /// least, and it is found however it is spelled.
    #[test]
    fn names_are_read_in_any_case() {
        let tabs = ContractType::EnvelopeRecipientTabs;
        let mut never_read: Option<BTreeSet<String>> = None;
        for tab_type in TabType::ALL {
            let list = tab_type.list_name();
            let of = items_of(tabs, list);
            let mut item = all_plain(of);
            for inner in ["radios", "listItems"] {
                if of.fields().iter().any(|(name, _)| *name == inner) {
                    let fields = all_plain(items_of(of, inner));
                    item.insert(inner.to_owned(), json!([fields]));
                }
            }
            if tab_type == TabType::Numerical {
                let policy = all_plain(ContractType::LocalePolicyTab);
                item.insert("localePolicy".to_owned(), json!(policy));
            }
            let body = json!({ list: [item] });
            let usual = format!("{:#?}", parse(body.clone()).unwrap());
            let capitals = format!("{:#?}", parse_capitals(&body).unwrap());
            assert_eq!(usual, capitals, "{list}");
            // What this type doesn't have. The names of the lines are enough:
            // a radio's fields are a tab's too.
            let none = usual.lines().filter(|line| line.contains("None"));
            let none: BTreeSet<String> = none.map(|line| line.trim().to_owned()).collect();
            never_read = Some(match never_read {
                None => none,
                Some(before) => &before & &none,
            });
        }
        assert_eq!(never_read, Some(BTreeSet::new()));
    }

    /// D-0180: spelled in capitals, a refused list or field is refused too.
    #[test]
    fn refused_names_in_any_case() {
        let tabs = ContractType::EnvelopeRecipientTabs;
        for field in REFUSED_TAB_LISTS {
            assert_eq!(
                parse_capitals(&json!({ field: [{}] })).unwrap_err(),
                ApiError::NotImplementedInThisRelease { field }
            );
        }
        let mut tried = BTreeSet::new();
        for tab_type in TabType::ALL {
            let list = tab_type.list_name();
            for (name, _) in items_of(tabs, list).fields() {
                let Some(field) = REFUSED_TAB_FIELDS.into_iter().find(|f| f == name) else {
                    continue;
                };
                tried.insert(field);
                let value = if field == "senderRequired" {
                    "true"
                } else {
                    "x"
                };
                assert_eq!(
                    parse_capitals(&json!({ list: [{ field: value }] })).unwrap_err(),
                    ApiError::NotImplementedInThisRelease { field },
                    "{list}"
                );
            }
        }
        assert_eq!(tried, BTreeSet::from(REFUSED_TAB_FIELDS));
    }

    #[test]
    fn numbers_reach_core_as_their_text() {
        let parsed = parse(json!({"textTabs": [{
            "documentId": 1, "pageNumber": 1, "xPosition": 10.0, "yPosition": "5",
            "locked": true, "tabLabel": null,
        }]}))
        .unwrap();
        let input = &parsed.items[0].input;
        assert_eq!(input.document_id.as_deref(), Some("1"));
        assert_eq!(input.x_position.as_deref(), Some("10.0"));
        assert_eq!(input.locked.as_deref(), Some("true"));
        assert!(input.tab_label.is_none());
        // Core decides: a whole number is wanted, so `10.0` is refused.
        assert_eq!(
            planned(json!({"textTabs": [{
                "documentId": 1, "pageNumber": 1, "xPosition": 10.0, "yPosition": 5,
            }]}))
            .unwrap_err(),
            ApiError::InvalidParameterAt {
                path: "textTabs[0].xPosition".to_owned()
            }
        );
        assert!(
            planned(json!({"textTabs": [{
                "documentId": 1, "pageNumber": 1, "xPosition": 10, "yPosition": 5,
            }]}))
            .is_ok()
        );
    }

    #[test]
    fn items_keep_their_type_and_index() {
        let parsed = parse(json!({
            "signHereTabs": [fixed(1), fixed(2)],
            "textTabs": [fixed(3)],
            "unknownTabs": [{"x": 1}],
        }))
        .unwrap();
        let got: Vec<_> = parsed.items.iter().map(|i| (i.tab_type, i.index)).collect();
        assert_eq!(
            got,
            vec![
                (TabType::SignHere, 0),
                (TabType::SignHere, 1),
                (TabType::Text, 0)
            ]
        );
        assert_eq!(parsed.items[2].path(), "textTabs[0]");
        // The path of a core error comes from the item's index.
        let err = planned(json!({"textTabs": [fixed(1), {"documentId": "1"}]})).unwrap_err();
        assert_eq!(
            err,
            ApiError::InvalidParameterAt {
                path: "textTabs[1].pageNumber".to_owned()
            }
        );
    }

    #[test]
    fn wrong_shapes_name_their_path() {
        for (value, path) in [
            (json!("x"), "tabs"),
            (json!([]), "tabs"),
            (json!({"textTabs": {}}), "textTabs"),
            (json!({"textTabs": [1]}), "textTabs[0]"),
            (
                json!({"textTabs": [{"xPosition": [1]}]}),
                "textTabs[0].xPosition",
            ),
            (
                json!({"radioGroupTabs": [{"radios": {}}]}),
                "radioGroupTabs[0].radios",
            ),
            (
                json!({"radioGroupTabs": [{"radios": ["x"]}]}),
                "radioGroupTabs[0].radios[0]",
            ),
            (
                json!({"listTabs": [{"listItems": [[]]}]}),
                "listTabs[0].listItems[0]",
            ),
            (
                json!({"numericalTabs": [{"localePolicy": "x"}]}),
                "numericalTabs[0].localePolicy",
            ),
        ] {
            assert_eq!(
                parse(value.clone()).unwrap_err(),
                ApiError::InvalidRequestBody {
                    path: Some(path.to_owned())
                },
                "{value}"
            );
        }
        assert!(parse_tabs(None).unwrap().is_empty());
        assert!(parse(Value::Null).unwrap().is_empty());
    }

    #[test]
    fn refused_lists_and_fields_name_themselves() {
        for name in REFUSED_TAB_LISTS {
            for value in [json!([{}]), json!("x"), json!({})] {
                assert_eq!(
                    parse(json!({ name: value })).unwrap_err(),
                    ApiError::NotImplementedInThisRelease { field: name }
                );
            }
            assert!(parse(json!({ name: [] })).unwrap().is_empty());
            assert!(parse(json!({ name: null })).unwrap().is_empty());
        }
        for field in REFUSED_TAB_FIELDS {
            let mut tab = fixed(1);
            tab[field] = json!("x");
            assert_eq!(
                parse(json!({"textTabs": [tab.clone()]})).unwrap_err(),
                ApiError::NotImplementedInThisRelease { field }
            );
            // On a radio too.
            let group = json!({"documentId": "1", "radios": [tab]});
            assert_eq!(
                parse(json!({"radioGroupTabs": [group]})).unwrap_err(),
                ApiError::NotImplementedInThisRelease { field }
            );
            // `stampType` asks for nothing only when absent, `null`, `""` or
            // `signature` (below); every other field as `asks` reads it.
            let nothing: Vec<Value> = if field == "stampType" {
                vec![json!(""), Value::Null]
            } else {
                vec![
                    json!(false),
                    json!(""),
                    json!("false"),
                    Value::Null,
                    json!([]),
                ]
            };
            for nothing in nothing {
                let mut tab = fixed(1);
                tab[field] = nothing;
                assert!(parse(json!({"textTabs": [tab]})).is_ok(), "{field}");
            }
        }
        for (value, refused) in [
            (json!("stamp"), true),
            (json!("x"), true),
            (json!(true), true),
            (json!(false), true),
            (json!("signature"), false),
            (json!("Signature"), false),
        ] {
            let mut tab = fixed(1);
            tab["stampType"] = value;
            assert_eq!(parse(json!({"signHereTabs": [tab]})).is_err(), refused);
        }
        for (value, refused) in [
            (json!(true), true),
            (json!("true"), true),
            (json!("TRUE"), true),
            (json!(false), false),
            (json!("false"), false),
        ] {
            let mut tab = fixed(1);
            tab["senderRequired"] = value;
            assert_eq!(parse(json!({"textTabs": [tab]})).is_err(), refused);
        }
    }

    #[test]
    fn a_group_without_radios_refuses_the_call() {
        for group in [
            json!({"documentId": "1", "groupName": "g"}),
            json!({"documentId": "1", "groupName": "g", "radios": []}),
            json!({"documentId": "1", "groupName": "g", "radios": null}),
        ] {
            // Before any tab is checked: the text tab before it has no
            // position at all.
            let value = json!({"textTabs": [{}], "radioGroupTabs": [group]});
            assert_eq!(
                parse(value).unwrap_err(),
                ApiError::InvalidParameterAt {
                    path: "radioGroupTabs[0].radios".to_owned()
                }
            );
        }
    }

    #[test]
    fn long_currency_format_is_read_from_strings() {
        let tab = |v: Value| {
            json!({"numericalTabs": [{
                "documentId": "1", "pageNumber": "1", "xPosition": "1", "yPosition": "1",
                "numericalValue": "5", "validationType": "currency",
                "localePolicy": {"useLongCurrencyFormat": v},
            }]})
        };
        for (sent, long) in [
            (json!("true"), true),
            (json!("TRUE"), true),
            (json!(true), true),
            (json!("false"), false),
            (json!(false), false),
            (Value::Null, false),
        ] {
            let parsed = parse(tab(sent.clone())).unwrap();
            assert_eq!(
                parsed.items[0].input.numerical.locale_policy.long_currency, long,
                "{sent}"
            );
            assert!(planned(tab(sent)).is_ok());
        }
        for sent in [json!("yes"), json!(1), json!(MARKER)] {
            assert_eq!(
                planned(tab(sent)).unwrap_err(),
                ApiError::InvalidParameterAt {
                    path: "numericalTabs[0].localePolicy.useLongCurrencyFormat".to_owned()
                }
            );
        }
    }

    #[test]
    fn tooltip_of_a_group_is_noted() {
        let group = |tooltip: Value| {
            json!({"radioGroupTabs": [{
                "documentId": "1", "groupName": "g", "tooltip": tooltip,
                "radios": [{"pageNumber": "1", "xPosition": "1", "yPosition": "1"}],
            }]})
        };
        assert!(parse(group(json!(MARKER))).unwrap().tooltip);
        assert!(!parse(group(json!(""))).unwrap().tooltip);
        assert!(!parse(group(Value::Null)).unwrap().tooltip);
        let mut tab = fixed(1);
        tab["tooltip"] = json!(MARKER);
        assert!(!parse(json!({"textTabs": [tab]})).unwrap().tooltip);
    }

    #[test]
    fn carbon_copies_and_certified_deliveries() {
        let some = json!({"textTabs": [fixed(1)]});
        let refused = ApiError::InvalidParameterAt {
            path: "tabs".to_owned(),
        };
        assert_eq!(
            recipient_tabs(RecipientKind::CarbonCopy, Some(&some))
                .unwrap()
                .unwrap_err(),
            refused
        );
        for empty in [json!({}), json!({"textTabs": []}), Value::Null] {
            let got = recipient_tabs(RecipientKind::CarbonCopy, Some(&empty)).unwrap();
            assert!(got.unwrap().is_empty());
        }
        assert_eq!(
            recipient_tabs(RecipientKind::CarbonCopy, Some(&json!("x")))
                .unwrap()
                .unwrap_err(),
            refused
        );
        // Ignored on a certified delivery, whatever it holds.
        for anything in [some.clone(), json!({"zipTabs": [{}]}), json!(5)] {
            let got = recipient_tabs(RecipientKind::CertifiedDelivery, Some(&anything)).unwrap();
            assert!(got.unwrap().is_empty());
        }
        assert_eq!(
            recipient_tabs(RecipientKind::Signer, Some(&some))
                .unwrap()
                .unwrap()
                .items
                .len(),
            1
        );
    }

    #[test]
    fn rows_of_fixed_anchor_and_group_tabs() {
        let writes = planned(json!({
            "textTabs": [fixed(5)],
            "signHereTabs": [{"anchorString": "/sn1/"}],
            "radioGroupTabs": [{
                "documentId": "2", "groupName": "g",
                "radios": [
                    {"pageNumber": "1", "xPosition": "1", "yPosition": "1", "selected": "true"},
                    {"anchorString": "/r/"},
                ],
            }],
        }))
        .unwrap();
        // Rows for the text tab, the group and its fixed radio; one source
        // each for the anchor tab and the anchored radio.
        assert_eq!(writes.tabs.len(), 3);
        assert_eq!(writes.sources.len(), 2);
        let group = &writes.tabs[1];
        assert_eq!(group.tab_type, TabKind::Tab(TabType::RadioGroup));
        assert_eq!(group.document_id, Some(2));
        assert!(group.position.is_none() && group.props.radios.is_empty());
        let radio = &writes.tabs[2];
        assert_eq!(radio.tab_type, TabKind::Radio);
        assert_eq!(radio.parent_tab_id, Some(group.tab_id));
        assert_eq!(radio.document_id, Some(2));
        assert_eq!(radio.props.selected, Some(true));
        let anchored = &writes.sources[1];
        assert_eq!(anchored.group_tab_id, Some(group.tab_id));
        assert_eq!(anchored.anchor.only_document, Some(2));
        assert_eq!(anchored.state, SourceState::Pending);
        assert!(writes.sources[0].group_tab_id.is_none());
        // The group's own placement is not counted: three tabs, two sources.
        assert_eq!(writes.count(), 4);
    }

    /// Brief point 6: what the store does not check.
    #[test]
    fn rows_of_another_recipient_or_document_are_a_fault() {
        let id = EnvelopeId::new();
        let pages = BTreeMap::new();
        let env = envelope(id, &pages, &[], &[]);
        let parsed = parse(json!({"radioGroupTabs": [{
            "documentId": "1", "groupName": "g",
            "radios": [
                {"pageNumber": "1", "xPosition": "1", "yPosition": "1"},
                {"anchorString": "/r/"},
            ],
        }]}))
        .unwrap();
        let good = plan(&env, &TabWrites::default(), 1, &parsed, false).unwrap();
        assert_eq!(check_rows(&good, id, 1), Ok(()));
        assert_eq!(check_rows(&good, id, 2), Err(ApiError::Internal));
        assert_eq!(
            check_rows(&good, EnvelopeId::new(), 1),
            Err(ApiError::Internal)
        );

        // A fixed radio on another document than its group's.
        let mut bad = good.clone();
        bad.tabs[1].document_id = Some(2);
        assert_eq!(check_rows(&bad, id, 1), Err(ApiError::Internal));
        // An anchored radio whose search is not its group's document.
        let mut bad = good.clone();
        bad.sources[0].anchor.only_document = Some(2);
        assert_eq!(check_rows(&bad, id, 1), Err(ApiError::Internal));
        let mut bad = good.clone();
        bad.sources[0].anchor.only_document = None;
        assert_eq!(check_rows(&bad, id, 1), Err(ApiError::Internal));
        // An anchored radio of a group of another recipient.
        let mut bad = good.clone();
        bad.sources[0].recipient_id = 2;
        assert_eq!(check_rows(&bad, id, 2), Err(ApiError::Internal));
        assert_eq!(check_rows(&bad, id, 1), Err(ApiError::Internal));
        // An anchored radio whose group is not among the rows.
        let mut bad = good.clone();
        bad.sources[0].group_tab_id = Some(TabId::new());
        assert_eq!(check_rows(&bad, id, 1), Err(ApiError::Internal));
        // A radio whose group is not before it.
        let mut bad = good.clone();
        bad.tabs.swap(0, 1);
        assert_eq!(check_rows(&bad, id, 1), Err(ApiError::Internal));
        // A plain source that searches one document only.
        let mut bad = planned(json!({"signHereTabs": [{"anchorString": "/x/"}]})).unwrap();
        let envelope_id = bad.sources[0].envelope_id;
        assert_eq!(check_rows(&bad, envelope_id, 1), Ok(()));
        bad.sources[0].anchor.only_document = Some(1);
        assert_eq!(check_rows(&bad, envelope_id, 1), Err(ApiError::Internal));
    }

    #[test]
    fn groups_are_unique_per_recipient_and_document() {
        let group = |doc: &str, name: &str| {
            json!({"documentId": doc, "groupName": name,
                   "radios": [{"pageNumber": "1", "xPosition": "1", "yPosition": "1"}]})
        };
        assert_eq!(
            planned(json!({"radioGroupTabs": [group("1", "g"), group("1", "g")]})).unwrap_err(),
            ApiError::InvalidParameterAt {
                path: "radioGroupTabs[1]".to_owned()
            }
        );
        // Byte for byte: another case is another group.
        assert!(planned(json!({"radioGroupTabs": [group("1", "g"), group("1", "G")]})).is_ok());
        assert!(planned(json!({"radioGroupTabs": [group("1", "g"), group("2", "g")]})).is_ok());

        // Beside a stored group of the recipient, not of another one.
        let id = EnvelopeId::new();
        let pages = BTreeMap::new();
        let stored = plan(
            &envelope(id, &pages, &[], &[]),
            &TabWrites::default(),
            1,
            &parse(json!({"radioGroupTabs": [group("1", "g")]})).unwrap(),
            false,
        )
        .unwrap();
        let env = envelope(id, &pages, &stored.tabs, &stored.sources);
        let again = parse(json!({"radioGroupTabs": [group("1", "g")]})).unwrap();
        assert_eq!(
            plan(&env, &TabWrites::default(), 1, &again, true).unwrap_err(),
            ApiError::InvalidParameterAt {
                path: "radioGroupTabs[0]".to_owned()
            }
        );
        assert!(plan(&env, &TabWrites::default(), 2, &again, true).is_ok());
    }

    #[test]
    fn held_items_are_left_out() {
        let id = EnvelopeId::new();
        let pages = BTreeMap::new();
        let first = parse(json!({
            "textTabs": [fixed(1)],
            "signHereTabs": [{"anchorString": "/a/"}],
            "radioGroupTabs": [{"documentId": "1", "groupName": "g", "radios": [
                {"pageNumber": "1", "xPosition": "1", "yPosition": "1"},
                {"anchorString": "/r/"},
            ]}],
        }))
        .unwrap();
        let stored = plan(
            &envelope(id, &pages, &[], &[]),
            &TabWrites::default(),
            1,
            &first,
            false,
        )
        .unwrap();
        let text_id = stored
            .tabs
            .iter()
            .find(|t| t.tab_type == TabKind::Tab(TabType::Text));
        let text_id = text_id.unwrap().tab_id.to_string();
        let source_id = stored.sources[0].source_id.to_string();
        let radio_id = stored.tabs[2].tab_id.to_string();
        let radio_source = stored.sources[1].source_id.to_string();
        let env = envelope(id, &pages, &stored.tabs, &stored.sources);

        let mut text = fixed(1);
        text["tabId"] = json!(text_id);
        let echo = parse(json!({
            "textTabs": [text.clone()],
            "signHereTabs": [{"tabId": source_id, "anchorString": "/a/"}],
            "radioGroupTabs": [{"documentId": "1", "groupName": "g", "radios": [
                {"tabId": radio_id, "pageNumber": "1", "xPosition": "1", "yPosition": "1"},
                {"tabId": radio_source, "anchorString": "/r/"},
            ]}],
        }))
        .unwrap();
        let writes = plan(&env, &TabWrites::default(), 1, &echo, true).unwrap();
        assert!(writes.is_empty(), "{writes:?}");
        // Not held by another recipient: added, the group's pair is free.
        // The text tab, the anchor tab and the two radios count.
        let writes = plan(&env, &TabWrites::default(), 2, &echo, true).unwrap();
        assert_eq!(writes.count(), 4);
        // One more tab without a `tabId`: exactly that one is added.
        let more = parse(json!({"textTabs": [text, fixed(7)]})).unwrap();
        let writes = plan(&env, &TabWrites::default(), 1, &more, true).unwrap();
        assert_eq!(writes.tabs.len(), 1);
        assert_eq!(writes.tabs[0].position.unwrap().x, 7);
        // A group whose radios carry no `tabId`s is no echo: a second group.
        let fresh = parse(
            json!({"radioGroupTabs": [{"documentId": "1", "groupName": "g",
            "radios": [{"pageNumber": "1", "xPosition": "1", "yPosition": "1"}]}]}),
        )
        .unwrap();
        assert!(plan(&env, &TabWrites::default(), 1, &fresh, true).is_err());
        // Without `leave_held` nothing is left out.
        let writes = plan(&env, &TabWrites::default(), 1, &more, false).unwrap();
        assert_eq!(writes.tabs.len(), 2);

        // A holder that takes no tabs (after the send, no longer `created`):
        // an echo of what is held passes, a tab left to add is
        // `ENVELOPE_INVALID_STATUS`, before it is checked.
        let sent = EnvelopeTabs {
            draft: false,
            ..envelope(id, &pages, &stored.tabs, &stored.sources)
        };
        assert!(
            plan(&sent, &TabWrites::default(), 1, &echo, true)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            plan(&sent, &TabWrites::default(), 1, &more, true).unwrap_err(),
            ApiError::EnvelopeInvalidStatus
        );
        let unchecked = parse(json!({"textTabs": [{}]})).unwrap();
        assert_eq!(
            plan(&sent, &TabWrites::default(), 1, &unchecked, true).unwrap_err(),
            ApiError::EnvelopeInvalidStatus
        );
        assert!(
            plan(
                &sent,
                &TabWrites::default(),
                1,
                &ParsedTabs::default(),
                true
            )
            .is_ok()
        );
    }

    #[test]
    fn envelope_limits() {
        let id = EnvelopeId::new();
        let pages = BTreeMap::new();
        let env = envelope(id, &pages, &[], &[]);
        // 100 distinct queries pass, the 101st is refused.
        let anchors: Vec<Value> = (0..101)
            .map(|i| json!({"anchorString": format!("/q{i}/")}))
            .collect();
        let ok = parse(json!({"signHereTabs": anchors[..100]})).unwrap();
        assert!(plan(&env, &TabWrites::default(), 1, &ok, false).is_ok());
        let over = parse(json!({"signHereTabs": anchors})).unwrap();
        assert_eq!(
            plan(&env, &TabWrites::default(), 1, &over, false).unwrap_err(),
            ApiError::InvalidRequestParameter
        );
        // Counted with what the call added before.
        let before = plan(&env, &TabWrites::default(), 1, &ok, false).unwrap();
        let one = parse(json!({"signHereTabs": [{"anchorString": "/other/"}]})).unwrap();
        assert_eq!(
            plan(&env, &before, 2, &one, false).unwrap_err(),
            ApiError::InvalidRequestParameter
        );
        assert_eq!(check_request_count(MAX_TABS_PER_REQUEST), Ok(()));
        assert_eq!(
            check_request_count(MAX_TABS_PER_REQUEST + 1),
            Err(ApiError::InvalidRequestParameter)
        );
    }

    #[test]
    fn stored_pages_are_checked() {
        let id = EnvelopeId::new();
        let letter = PageBox {
            number: 1,
            width: 612.0,
            height: 792.0,
            rotation: 0,
        };
        let pages = BTreeMap::from([(1, vec![letter])]);
        let env = envelope(id, &pages, &[], &[]);
        let at = |x: u32| parse(json!({"textTabs": [fixed(x)]})).unwrap();
        assert!(plan(&env, &TabWrites::default(), 1, &at(611), false).is_ok());
        assert_eq!(
            plan(&env, &TabWrites::default(), 1, &at(612), false).unwrap_err(),
            ApiError::InvalidParameterAt {
                path: "textTabs[0].xPosition".to_owned()
            }
        );
        let unknown = parse(json!({"textTabs": [{
            "documentId": "9", "pageNumber": "1", "xPosition": "1", "yPosition": "1",
        }]}))
        .unwrap();
        assert_eq!(
            plan(&env, &TabWrites::default(), 1, &unknown, false).unwrap_err(),
            ApiError::DocumentDoesNotExist { document_id: 9 }
        );
    }

    #[test]
    fn holds_tabs_ignores_deleted_sources() {
        let writes = planned(json!({"signHereTabs": [{"anchorString": "/a/"}]})).unwrap();
        assert!(holds_tabs(&[], &writes.sources));
        let mut deleted = writes.sources.clone();
        deleted[0].state = SourceState::Deleted;
        assert!(!holds_tabs(&[], &deleted));
        assert!(!holds_tabs(&[], &[]));
    }

    #[test]
    fn audit_details_name_ids_and_types_only() {
        let writes = planned(json!({
            "textTabs": [{"documentId": "1", "pageNumber": "1", "xPosition": "1",
                          "yPosition": "1", "value": MARKER, "tabLabel": MARKER}],
            "signHereTabs": [{"anchorString": MARKER}],
        }))
        .unwrap();
        let details = writes.audit_details(3);
        assert_eq!(details["recipient_id"], "3");
        let tabs = &details["tabs"];
        assert!(!tabs.contains("MARKER"), "{tabs}");
        let expected = format!(
            "{}:text,{}:signHere",
            writes.tabs[0].tab_id, writes.sources[0].source_id
        );
        assert_eq!(tabs, &expected);
        assert_eq!(details.len(), 2);
    }

    /// Brief point 7: no value, label, anchor, tooltip, group name or tab
    /// ID the caller sent shows in `Debug` or in an error.
    #[test]
    fn debug_hides_values() {
        let value = json!({
            "textTabs": [{"tabId": MARKER, "documentId": "1", "pageNumber": "1",
                          "xPosition": "1", "yPosition": "1", "value": MARKER,
                          "tabLabel": MARKER, "tooltip": MARKER, "name": MARKER}],
            "signHereTabs": [{"anchorString": MARKER, "tabLabel": MARKER}],
            "radioGroupTabs": [{"documentId": "1", "groupName": MARKER, "tooltip": MARKER,
                "radios": [{"value": MARKER, "pageNumber": "1", "xPosition": "1",
                            "yPosition": "1"}]}],
            "listTabs": [{"documentId": "1", "pageNumber": "1", "xPosition": "1",
                          "yPosition": "1",
                          "listItems": [{"text": MARKER, "value": MARKER}]}],
        });
        let parsed = parse(value.clone()).unwrap();
        let shown = format!("{parsed:?}");
        assert!(!shown.contains("MARKER"), "{shown}");
        let writes = planned(value).unwrap();
        let shown = format!("{writes:?}");
        assert!(!shown.contains("MARKER"), "{shown}");
        assert!(
            shown.contains(&writes.tabs[0].tab_id.to_string()),
            "{shown}"
        );

        // Errors name paths, never what was sent.
        for bad in [
            json!({"textTabs": [{"documentId": MARKER}]}),
            json!({"textTabs": [{"documentId": "1", "pageNumber": MARKER}]}),
            json!({"signHereTabs": [{"anchorString": MARKER, "anchorUnits": MARKER}]}),
            json!({"radioGroupTabs": [{"documentId": "1", "groupName": MARKER, "value": MARKER,
                "radios": [{"value": "a", "pageNumber": "1", "xPosition": "1",
                            "yPosition": "1"}]}]}),
            json!({"textTabs": [{"customTabId": MARKER}]}),
            json!({"textTabs": [{"xPosition": {"MARKER": 1}}]}),
        ] {
            let err = match parse(bad.clone()) {
                Ok(parsed) => {
                    let pages = BTreeMap::new();
                    let env = envelope(EnvelopeId::new(), &pages, &[], &[]);
                    plan(&env, &TabWrites::default(), 1, &parsed, false).unwrap_err()
                }
                Err(e) => e,
            };
            let text = format!("{err:?} {}", err.message());
            assert!(!text.contains("MARKER"), "{text}");
        }
    }

    #[test]
    fn anchor_fields_reach_core() {
        let writes = planned(json!({"signHereTabs": [{
            "anchorString": "/sn1/", "anchorXOffset": "10", "anchorYOffset": -2.5,
            "anchorUnits": "inches", "anchorIgnoreIfNotPresent": true,
            "anchorCaseSensitive": "true", "anchorMatchWholeWord": "TRUE",
            "anchorAllowWhiteSpaceInCharacters": false,
            "anchorHorizontalAlignment": "right",
        }]}))
        .unwrap();
        let a = &writes.sources[0].anchor;
        assert_eq!((a.x_offset, a.y_offset), (10.0, -2.5));
        assert_eq!(a.units, Units::Inches);
        assert!(a.ignore_if_not_present && a.case_sensitive && a.whole_word);
        assert!(!a.allow_white_space);
        assert_eq!(a.alignment, Alignment::Right);
        assert_eq!(a.only_document, None);
    }

    /// A placed tab of `source`, on page 1 of document 1 at `x`.
    fn placed_of(source: &AnchorSourceRow, tab_id: TabId, x: i64) -> TabRow {
        TabRow {
            envelope_id: source.envelope_id,
            tab_id,
            recipient_id: source.recipient_id,
            tab_type: source.tab_type,
            parent_tab_id: None,
            origin: TabOrigin::Anchor {
                source_id: source.source_id,
            },
            document_id: Some(1),
            position: Some(TabPosition {
                page: 1,
                x,
                y: 10,
                width: 140,
                height: 40,
            }),
            label: source.fields.label.clone(),
            value: source.fields.value.clone(),
            original_value: None,
            locked: source.fields.locked,
            required: source.fields.required,
            tab_order: source.fields.tab_order,
            props: source.fields.props.clone(),
            seq: 0,
        }
    }

    /// Task 9d, brief point 8: what is placed after the send shows IDs and
    /// counts only, and its audit details name `tabId:type` only.
    #[test]
    fn placed_tabs_debug_hides_values() {
        let writes = planned(json!({
            "textTabs": [{"documentId": "1", "pageNumber": "1", "xPosition": "1",
                          "yPosition": "1", "value": MARKER, "tabLabel": MARKER}],
            "signHereTabs": [{"anchorString": MARKER, "tabLabel": MARKER}],
        }))
        .unwrap();
        let source = writes.sources[0].clone();
        let second = TabId::new();
        let placed = PlacedTabs {
            placed: vec![
                placed_of(&source, source.source_id, 5),
                placed_of(&source, second, 50),
            ],
            placed_sources: vec![source.source_id],
            pages: vec![PagesWrite {
                document_id: 1,
                opened_blob: signxline_core::BlobId::new(),
                pages: Vec::new(),
                checks: vec![(1, 5, 10)],
            }],
            ..PlacedTabs::of(writes.clone())
        };
        let shown = format!("{placed:?}");
        assert!(!shown.contains("MARKER"), "{shown}");
        assert!(shown.contains(&second.to_string()), "{shown}");

        let details = placed.audit_details(1);
        let tabs = &details["tabs"];
        assert!(!tabs.contains("MARKER"), "{tabs}");
        // The source's own ID once, the second placed tab after it.
        let expected = format!(
            "{}:text,{}:signHere,{second}:signHere",
            writes.tabs[0].tab_id, source.source_id
        );
        assert_eq!(tabs, &expected);
        // Text tab and two placed tabs; the source counts no more.
        assert_eq!(placed.count(), 3);
        assert_eq!(PlacedTabs::of(writes).count(), 2);
    }

    /// Task 9d: a list stored by a read since the call's first read is
    /// not written again, and the tabs on it must fit it.
    #[test]
    fn placed_tabs_checked_against_stored_pages() {
        let letter = PageBox {
            number: 1,
            width: 612.0,
            height: 792.0,
            rotation: 0,
        };
        let opened = |checks: Vec<(u32, i64, i64)>| PlacedTabs {
            pages: vec![PagesWrite {
                document_id: 1,
                opened_blob: signxline_core::BlobId::new(),
                pages: Vec::new(),
                checks,
            }],
            ..PlacedTabs::default()
        };
        let none = BTreeMap::new();
        let kept = opened(vec![(1, 700, 10)]).checked_against(&none).unwrap();
        assert_eq!(kept.pages.len(), 1);
        let stored = BTreeMap::from([(1, vec![letter])]);
        let fits = opened(vec![(1, 611, 10)]).checked_against(&stored).unwrap();
        assert!(fits.pages.is_empty());
        for off in [(1, 612, 10), (2, 1, 1)] {
            assert_eq!(
                opened(vec![off]).checked_against(&stored).unwrap_err(),
                invalid_on(1)
            );
        }
    }

    #[test]
    fn sent_document_debug_hides_bytes() {
        let doc = SentDocument {
            document_id: 3,
            file_extension: "pdf".to_owned(),
            blob: BlobMeta {
                id: signxline_core::BlobId::new(),
                account_id: AccountId::new(),
                sha256: [0; 32],
                size: 21,
                content_type: "application/pdf".to_owned(),
                wrapped_dek: signxline_core::WrappedKey {
                    kek_id: "k".to_owned(),
                    nonce: [0; 12],
                    ciphertext: Vec::new(),
                },
                storage_key: "key".to_owned(),
                created_at: time::OffsetDateTime::UNIX_EPOCH,
            },
            stored: None,
            opened: None,
            bytes: Some(Bytes::from_static(b"%PDF-1.7 MARKER-9d-1")),
        };
        let shown = format!("{doc:?}");
        assert!(!shown.contains("MARKER"), "{shown}");
        assert!(!shown.contains("PDF"), "{shown}");
        assert!(shown.contains("bytes_len: Some(20)"), "{shown}");
    }

    #[test]
    fn form_data_item_debug_hides_values() {
        let item = FormDataItem {
            name: "MARKER-11".to_owned(),
            value: "MARKER-11".to_owned(),
            list_selected_value: Some("MARKER-11".to_owned()),
            numerical_value: Some("MARKER-11".to_owned()),
            original: Some(Original {
                value: "MARKER-11".to_owned(),
                amount: Some("MARKER-11".to_owned()),
            }),
        };
        let shown = format!("{item:?}");
        assert!(!shown.contains("MARKER-11"), "{shown}");
        assert!(shown.contains("name_len: 9"), "{shown}");
        assert!(shown.contains("value_len: 9"), "{shown}");
        // The answer itself does carry them.
        let json = item.json();
        assert_eq!(json["name"], "MARKER-11");
        assert_eq!(json["originalValue"], "MARKER-11");
        assert_eq!(json["listSelectedValue"], "MARKER-11");
        assert_eq!(json["originalNumericalValue"], "MARKER-11");
        assert!(json.get("errorDetails").is_none(), "{json}");
    }

    #[test]
    fn form_data_items_follow_the_answer() {
        let tabs = json!({
            "signHereTabs": [{"tabLabel": "signHere", "value": "ignored"}],
            "companyTabs": [{"tabLabel": "co", "value": ""}],
            "textTabs": [{"tabLabel": "t", "value": "v"}],
            "numericalTabs": [
                {"tabLabel": "n", "value": "($1.00)", "numericalValue": "-1.00"},
                {"tabLabel": "none", "value": ""},
            ],
            "checkboxTabs": [{"tabLabel": "c", "selected": "true"}],
            "radioGroupTabs": [
                {"groupName": "g", "radios": [
                    {"value": "a", "selected": "false"},
                    {"value": "b", "selected": "true"},
                ]},
                {"groupName": "h", "radios": [{"value": "a", "selected": "false"}]},
            ],
            "listTabs": [{"tabLabel": "l", "listItems": [
                {"value": "r", "selected": "false"},
                {"value": "g", "selected": "true"},
            ]}],
        });
        let Value::Object(tabs) = tabs else {
            panic!("an object");
        };
        let got: Vec<Value> = form_data_items(&tabs, &Originals::default())
            .iter()
            .map(FormDataItem::json)
            .collect();
        assert_eq!(
            got,
            vec![
                json!({"name": "signHere", "value": "", "originalValue": ""}),
                json!({"name": "co", "value": "", "originalValue": ""}),
                json!({"name": "t", "value": "v", "originalValue": "v"}),
                json!({"name": "n", "value": "($1.00)", "originalValue": "($1.00)",
                       "numericalValue": "-1.00", "originalNumericalValue": "-1.00"}),
                json!({"name": "none", "value": "", "originalValue": "",
                       "numericalValue": "", "originalNumericalValue": ""}),
                json!({"name": "c", "value": "true", "originalValue": "true"}),
                json!({"name": "g", "value": "b", "originalValue": "b"}),
                json!({"name": "h", "value": "", "originalValue": ""}),
                json!({"name": "l", "value": "g", "originalValue": "g",
                       "listSelectedValue": "g"}),
            ]
        );
    }
}
