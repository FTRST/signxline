//! Reading the HTML sources of new documents (Plan 2.4 spec §3, §4, §13.4
//! item 6): each `documents[].htmlDefinition` source is read and laid out in
//! the render worker when the envelope is created; the document is then
//! stored as a converted one (the source as sent, the bytes the PDF) with its
//! resolved document, and its tabs are placed where the layout put them.
//!
//! - The request's tabs whose `documentId` names an HTML-source document are
//!   taken out before the other tabs are checked ([`take_marker_tabs`]): each
//!   is placed by its `{{"tabLabel": …}}` marker, so its position fields don't
//!   apply. A tab of such a document whose type is outside the spot kinds
//!   is `INVALID_REQUEST_PARAMETER` naming it; so is one without `tabLabel`.
//! - The sender's problems with a source are `INVALID_REQUEST_PARAMETER`
//!   naming the place in the source (or the tab) and what is wrong
//!   ([`ApiError::SourceRefused`]); a layout the worker could not finish is
//!   `UNABLE_TO_LOAD_DOCUMENT` with the document's ID (§4.2).
//! - Each tab the layout placed goes through the tab rules as the same tab
//!   sent as JSON would, with its page and place from the layout.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use time::OffsetDateTime;

use signxline_core::AccountId;
use signxline_core::envelope::RecipientKind;
use signxline_core::envelope::caller_id;
use signxline_core::tabs::{RadioInput, TabInput, TabType};
use signxline_store::{DocumentReflow, ReflowKind, ReflowSettings};
use signxline_templates::{
    Font, HtmlRecipient, HtmlSettings, HtmlTab, MarkerTab, Page, PageSize, PlacedSpot, Problems,
    SpotKind,
};

use crate::error::ApiError;
use crate::html_definition::HtmlSpec;
use crate::intake::Received;
use crate::recipients::NewRecipient;
use crate::render::{
    HtmlJob, HtmlLaid, HtmlRead, OutOfTime, RenderFailure, for_account, html_too_large, run_until,
};
use crate::state::ApiState;
use crate::tabs::{EnvelopeTabs, ParsedTabs, TabItem, TabWrites};

/// The newest version of the stored resolved document (`reflow_document`)
/// this server reads. Version 2 has merged cells, list, note and radio fields and pictures (#116); a document without
/// them is still written as version 1, so a server older than them reads it.
pub const REFLOW_VERSION: u8 = 2;

/// The version a resolved document is stored with: the oldest that holds it.
fn stored_version(filled: &signxline_templates::Filled) -> u8 {
    if filled.has_merged_cells() || filled.has_new_field_kinds() || filled.has_pictures() {
        2
    } else {
        1
    }
}

/// The page of an HTML source. The public pages say nothing of it: our
/// choice, US Letter with one-inch margins, a serif face at 11 points.
pub fn html_page() -> Page {
    Page {
        size: PageSize::Letter,
        margin: 72.,
        font: Font::Serif,
        font_size: 11.,
    }
}

/// The title of the resolved document of `document_id`: its name, when it
/// can be a title (`signxline_templates::document_title`), else
/// `Document <id>`. A document's `name` is optional and free text: our
/// choice, as the public pages are silent.
pub fn html_title(name: &str, document_id: u32) -> String {
    signxline_templates::document_title(name).unwrap_or_else(|| format!("Document {document_id}"))
}

/// The language of a source without `<html lang>`.
pub const DEFAULT_LANGUAGE: &str = "en";

/// The spot kind of a tab type, for the kinds an HTML source has.
pub fn spot_kind(tab_type: TabType) -> Option<SpotKind> {
    Some(match tab_type {
        TabType::SignHere => SpotKind::Sign,
        TabType::InitialHere => SpotKind::Initial,
        TabType::DateSigned => SpotKind::Date,
        TabType::FullName => SpotKind::Name,
        TabType::Title => SpotKind::Title,
        TabType::Company => SpotKind::Company,
        TabType::EmailAddress => SpotKind::Email,
        TabType::Text => SpotKind::Text,
        TabType::Number => SpotKind::Number,
        TabType::Checkbox => SpotKind::Checkbox,
        TabType::List => SpotKind::List,
        TabType::Note => SpotKind::Note,
        TabType::RadioGroup => SpotKind::Radio,
        _ => return None,
    })
}

/// The tab type of a spot kind.
pub fn tab_type(kind: SpotKind) -> TabType {
    match kind {
        SpotKind::Sign => TabType::SignHere,
        SpotKind::Initial => TabType::InitialHere,
        SpotKind::Date => TabType::DateSigned,
        SpotKind::Name => TabType::FullName,
        SpotKind::Title => TabType::Title,
        SpotKind::Company => TabType::Company,
        SpotKind::Email => TabType::EmailAddress,
        SpotKind::Text => TabType::Text,
        SpotKind::Number => TabType::Number,
        SpotKind::Checkbox => TabType::Checkbox,
        SpotKind::List => TabType::List,
        SpotKind::Note => TabType::Note,
        SpotKind::Radio => TabType::RadioGroup,
    }
}

/// A request tab placed by a marker: the signer that holds it (index in the
/// create's signers) and the item as sent.
#[derive(Debug, Clone)]
pub struct MarkerItem {
    pub signer: usize,
    pub item: TabItem,
}

/// The document a tab item names, when `documentId` is a caller ID.
fn named_document(input: &TabInput) -> Option<u32> {
    input
        .document_id
        .as_deref()
        .and_then(|id| caller_id(id.trim()).ok())
}

/// Takes the items of each signer whose `documentId` names one of `html`
/// out of `signer_tabs`, by document, in the order sent.
pub fn take_marker_tabs(
    signer_tabs: &mut [ParsedTabs],
    html: &BTreeSet<u32>,
) -> BTreeMap<u32, Vec<MarkerItem>> {
    let mut taken: BTreeMap<u32, Vec<MarkerItem>> = BTreeMap::new();
    if html.is_empty() {
        return taken;
    }
    for (signer, parsed) in signer_tabs.iter_mut().enumerate() {
        let (on_html, rest): (Vec<TabItem>, Vec<TabItem>) = std::mem::take(&mut parsed.items)
            .into_iter()
            .partition(|item| named_document(&item.input).is_some_and(|d| html.contains(&d)));
        parsed.items = rest;
        for item in on_html {
            if let Some(document) = named_document(&item.input) {
                taken
                    .entry(document)
                    .or_default()
                    .push(MarkerItem { signer, item });
            }
        }
    }
    taken
}

/// What reading one source gave: the PDF, and the row's reflow.
pub struct Made {
    pub pdf: axum::body::Bytes,
    pub reflow: DocumentReflow,
}

impl std::fmt::Debug for Made {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Made")
            .field("pdf", &self.pdf.len())
            .field("reflow", &self.reflow)
            .finish()
    }
}

/// A spot in the stored resolved document.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StoredSpot<'a> {
    id: &'a str,
    tab_label: &'a str,
    recipient_id: &'a str,
    page: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[derive(Serialize)]
struct StoredDocument<'a> {
    version: u8,
    filled: &'a signxline_templates::Filled,
    spots: Vec<StoredSpot<'a>>,
}

/// The stored resolved document, as read back.
#[derive(serde::Deserialize)]
struct ReadDocument {
    version: u8,
    filled: signxline_templates::Filled,
    #[serde(default)]
    spots: Vec<LaidSpot>,
}

/// Where the layout put a spot, and the tab it became (spec §13.1).
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaidSpot {
    pub id: String,
    pub tab_label: String,
    pub recipient_id: String,
    pub page: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// A stored `reflow_document`: the resolved document and its laid spots.
pub struct ReadReflow {
    pub filled: signxline_templates::Filled,
    pub spots: Vec<LaidSpot>,
}

/// The resolved document and spots of a stored `reflow_document`. A row the
/// server can't read is an internal error: it wrote every one.
pub fn stored_reflow(bytes: &[u8]) -> Result<ReadReflow, ApiError> {
    let read: ReadDocument =
        serde_json::from_slice(bytes).map_err(|e| ApiError::internal("reflow document", &e))?;
    if !(1..=REFLOW_VERSION).contains(&read.version) {
        return Err(ApiError::internal(
            "reflow document",
            &"an unknown version of the resolved document",
        ));
    }
    Ok(ReadReflow {
        filled: read.filled,
        spots: read.spots,
    })
}

/// The resolved document of a stored `reflow_document`. A row the server
/// can't read is an internal error: it wrote every one.
pub fn stored_filled(bytes: &[u8]) -> Result<signxline_templates::Filled, ApiError> {
    stored_reflow(bytes).map(|r| r.filled)
}

/// The settings of a row from a checked `htmlDefinition`.
pub fn settings(spec: &HtmlSpec) -> ReflowSettings {
    ReflowSettings {
        kind: ReflowKind::Html,
        max_screen_width: spec.max_screen_width,
        toggle: spec.toggle,
        header_label: spec.header_label.clone(),
        remove_empty_tags: spec.stored_tags(),
    }
}

/// `INVALID_REQUEST_PARAMETER` for the sender's first problem with the
/// source of the `index`th document. A problem with a marker tab
/// (`tabs/<n>`) names the tab's path in the request.
fn refused(index: usize, problems: &Problems, markers: &[MarkerItem]) -> ApiError {
    let base = format!("documents[{index}].htmlDefinition");
    let Some(first) = problems.first.first() else {
        return ApiError::InvalidParameterAt {
            path: format!("{base}.source"),
        };
    };
    let tab = first
        .place
        .strip_prefix("tabs/")
        .and_then(|n| n.parse::<usize>().ok())
        .and_then(|n| markers.get(n));
    let path = match tab {
        Some(m) => m.item.path(),
        None if first.place == "source" || first.place.is_empty() => format!("{base}.source"),
        None if first.place.starts_with("removeEmptyTags") => format!("{base}.removeEmptyTags"),
        None => format!("{base}.source {}", first.place),
    };
    ApiError::SourceRefused {
        path,
        text: first.text.clone(),
    }
}

/// A worker failure while reading the source of document `document_id`.
fn worker_error(document_id: u32, failure: RenderFailure) -> ApiError {
    match failure {
        RenderFailure::Busy => ApiError::Busy,
        // A worker that can't start is the server's fault, as in a send.
        RenderFailure::Unavailable => {
            ApiError::internal("html source", &"no render worker could start")
        }
        RenderFailure::Pdf(_)
        | RenderFailure::Cpu
        | RenderFailure::Wall
        | RenderFailure::Aborted
        | RenderFailure::TooLarge => ApiError::UnableToLoadDocument { document_id },
        RenderFailure::Crashed { .. } | RenderFailure::Protocol | RenderFailure::NoAccount => {
            ApiError::internal("html source", &"the render worker failed")
        }
    }
}

/// The marker tab the reader sees for a request item.
fn marker_tab(m: &MarkerItem, recipient_id: u32) -> Result<MarkerTab, ApiError> {
    let input = &m.item.input;
    let at = |field: &str| ApiError::InvalidParameterAt {
        path: format!("{}.{field}", m.item.path()),
    };
    let kind = spot_kind(m.item.tab_type).ok_or_else(|| at("documentId"))?;
    if kind == SpotKind::Radio {
        return radio_marker_tab(m, recipient_id);
    }
    let tab_label = match input.tab_label.as_deref().map(str::trim) {
        Some(label) if !label.is_empty() => label.to_owned(),
        _ => return Err(at("tabLabel")),
    };
    // The tooltip becomes the field's label in the layout, which takes 200
    // characters without control or direction characters. Checked before a
    // worker is asked, so a long one is the sender's 400, never the
    // worker's limit on its request.
    if input
        .tooltip
        .as_deref()
        .is_some_and(|t| !signxline_templates::spot_label_ok(t))
    {
        return Err(at("tooltip"));
    }
    let required = match input.required.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(r) if r.eq_ignore_ascii_case("true") => Some(true),
        Some(r) if r.eq_ignore_ascii_case("false") => Some(false),
        Some(_) => return Err(at("required")),
    };
    // A signature's and a checkbox's size is their own: their `width` is
    // left to the tab, which the layout's size then replaces.
    let width = match input.width.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(_) if matches!(kind, SpotKind::Sign | SpotKind::Checkbox) => None,
        Some(w) => match w.parse::<u16>() {
            Ok(w) if (24..=400).contains(&w) => Some(w),
            _ => return Err(at("width")),
        },
    };
    Ok(MarkerTab {
        kind,
        recipient_id: recipient_id.to_string(),
        tab_label,
        anchor: input.anchor.text.is_some(),
        label: input.tooltip.clone(),
        required,
        width,
        group_name: None,
        values: Vec::new(),
    })
}

/// The marker tab of a request's `radioGroupTabs` item (#116, spec §5.2):
/// its `groupName` and each radio's `value`, which its marker names. So
/// that a marker names one radio, the values of a group are its own and not
/// blank; a value is the radio's name on the phone, so it keeps to a
/// field label's characters.
fn radio_marker_tab(m: &MarkerItem, recipient_id: u32) -> Result<MarkerTab, ApiError> {
    let input = &m.item.input;
    let at = |field: &str| ApiError::InvalidParameterAt {
        path: format!("{}.{field}", m.item.path()),
    };
    let group = match input.group_name.as_deref() {
        // The group's name labels each radio's spot in the layout.
        Some(g) if !g.trim().is_empty() && signxline_templates::spot_label_ok(g) => g.to_owned(),
        _ => return Err(at("groupName")),
    };
    let mut values = Vec::with_capacity(input.radios.len());
    for (i, r) in input.radios.iter().enumerate() {
        match r.value.as_deref() {
            Some(v)
                if !v.trim().is_empty()
                    && signxline_templates::spot_label_ok(v)
                    && !values.iter().any(|seen| seen == v) =>
            {
                values.push(v.to_owned())
            }
            _ => return Err(at(&format!("radios[{i}].value"))),
        }
    }
    if values.is_empty() {
        return Err(at("radios"));
    }
    Ok(MarkerTab {
        kind: SpotKind::Radio,
        recipient_id: recipient_id.to_string(),
        tab_label: String::new(),
        anchor: input.radios.iter().any(|r| r.anchor.text.is_some()),
        label: None,
        required: None,
        width: None,
        group_name: Some(group),
        values,
    })
}

/// The request's `radioGroupTabs` item `item` with each radio at the spot
/// its marker got (`members`, matched by value) and its anchor fields
/// cleared: the markers place it.
fn placed_radio_group(
    mut item: TabItem,
    document_id: u32,
    members: &[(&HtmlTab, &PlacedSpot)],
) -> Result<TabItem, ApiError> {
    item.input.document_id = Some(document_id.to_string());
    item.input.anchor = Default::default();
    for radio in &mut item.input.radios {
        let (_, spot) = members
            .iter()
            .find(|(t, _)| t.input.value.is_some() && t.input.value == radio.value)
            .ok_or_else(|| ApiError::internal("html source", &"a radio without its spot"))?;
        radio.page_number = Some(spot.page.to_string());
        radio.x_position = Some(spot.x.to_string());
        radio.y_position = Some(spot.y.to_string());
        radio.anchor = Default::default();
    }
    Ok(item)
}

/// The input of a placed tab: its own fields, the document, and the place
/// the layout gave it. Its anchor fields are cleared: a marker places it.
/// A size the tab names gives way to the layout's (D-0246), so the tab sits
/// exactly on its spot: `width` and `height` become the spot's, and
/// `scaleValue` goes, since the spot was laid out unscaled. A tab that names
/// no size keeps the defaults, which are the spot's, except a width the
/// layout narrowed to fit (a table's cell, #116).
fn placed_input(mut input: TabInput, document_id: u32, spot: &PlacedSpot) -> TabInput {
    input.document_id = Some(document_id.to_string());
    input.page_number = Some(spot.page.to_string());
    input.x_position = Some(spot.x.to_string());
    input.y_position = Some(spot.y.to_string());
    input.anchor = Default::default();
    let named = |v: &Option<String>| v.as_deref().is_some_and(|v| !v.trim().is_empty());
    let usual = signxline_core::tabs::default_size(tab_type(spot.kind), None, None, (None, None))
        .map(|(w, _)| w);
    if named(&input.width) || usual.is_some_and(|w| spot.width < w) {
        input.width = Some(spot.width.to_string());
    }
    if named(&input.height) || named(&input.font_size) {
        input.height = Some(spot.height.to_string());
    }
    if named(&input.scale_value) {
        // The spot's ID can be the sender's tabLabel: not logged.
        tracing::info!(
            document = document_id,
            field = "scaleValue",
            "a placed tab's scaleValue gives way to the layout"
        );
        input.scale_value = None;
    }
    input
}

/// The `radioGroupTabs` item of a source's radio group: each radio at its
/// spot, with the value, `checked` (`selected`), `readonly` (`locked`) and
/// `required` its tag gave, for the tab rules to judge as a JSON group's.
/// A radio's size is a radio's (D-0003), which its spot already has.
fn radio_group(document_id: u32, members: &[(&HtmlTab, &PlacedSpot)]) -> TabItem {
    let first = &members[0].0.input;
    let input = TabInput {
        group_name: first.group_name.clone(),
        recipient_id: first.recipient_id.clone(),
        document_id: Some(document_id.to_string()),
        radios: members
            .iter()
            .map(|(t, s)| RadioInput {
                page_number: Some(s.page.to_string()),
                x_position: Some(s.x.to_string()),
                y_position: Some(s.y.to_string()),
                value: t.input.value.clone(),
                selected: t.input.selected.clone(),
                locked: t.input.locked.clone(),
                required: t.input.required.clone(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    TabItem::one(TabType::RadioGroup, input)
}

/// The recipients a source's tags may name: each recipient's ID, role and
/// whether it signs.
pub fn html_recipients<'a>(
    recipients: impl IntoIterator<Item = (u32, Option<&'a str>, RecipientKind)>,
) -> Vec<HtmlRecipient> {
    recipients
        .into_iter()
        .map(|(id, role_name, kind)| HtmlRecipient {
            id: id.to_string(),
            role_name: role_name.map(str::to_owned),
            signer: kind == RecipientKind::Signer,
            names: None,
            roles: None,
        })
        .collect()
}

/// Reads the HTML `source` of the `index`th document of the request in the
/// render worker and lays it out, with `items` (its marker tabs; `signers`
/// are the IDs their `signer` indexes name). The PDF is taken out of the
/// layout and returned beside it.
///
/// Every read of one call ends by `deadline`, the call's one
/// `api.send_budget_secs` (as for the worker work of `POST …/recipients`):
/// a read still running then is dropped, which ends its child, and the
/// document fails with `UNABLE_TO_LOAD_DOCUMENT`; a read due after it is
/// never started.
#[allow(clippy::too_many_arguments)]
pub async fn read_source(
    state: &ApiState,
    account: AccountId,
    deadline: tokio::time::Instant,
    index: usize,
    document_id: u32,
    name: &str,
    source: &[u8],
    spec: &HtmlSpec,
    recipients: &[HtmlRecipient],
    items: &[MarkerItem],
    signers: &[u32],
    made_at: OffsetDateTime,
) -> Result<(axum::body::Bytes, HtmlLaid), ApiError> {
    let mut tabs = Vec::with_capacity(items.len());
    for m in items {
        let holder = *signers
            .get(m.signer)
            .ok_or_else(|| ApiError::internal("html source", &"a tab of no signer"))?;
        tabs.push(marker_tab(m, holder)?);
    }
    let job = HtmlJob {
        source: source.to_vec(),
        settings: HtmlSettings {
            title: html_title(name, document_id),
            language: DEFAULT_LANGUAGE.to_owned(),
            page: html_page(),
            remove_empty_tags: spec.remove_empty_tags.clone(),
        },
        recipients: recipients.to_vec(),
        tabs,
        made_at,
    };
    if let Some(problems) = html_too_large(&job) {
        return Err(refused(index, &problems, items));
    }
    let late = ApiError::UnableToLoadDocument { document_id };
    if tokio::time::Instant::now() >= deadline {
        return Err(late);
    }
    // A wait for a slot that outlasts the budget is the server's being
    // busy (503), as for a send; a read that does is the document's.
    let read = match run_until(
        deadline,
        for_account(account, state.renderer.read_html(&job)),
    )
    .await
    {
        Ok(read) => read.map_err(|e| worker_error(document_id, e.failure))?,
        Err(OutOfTime::NoSlot) => {
            tracing::warn!("no render slot came free within the budget of an HTML read");
            return Err(ApiError::Busy);
        }
        Err(OutOfTime::Working) => return Err(late),
    };
    let mut laid = match read {
        HtmlRead::Laid(laid) => laid,
        HtmlRead::Refused(problems) => return Err(refused(index, &problems, items)),
    };
    if !laid.document.ignored.is_empty() {
        tracing::info!(
            document = document_id,
            ignored = ?laid.document.ignored,
            "an HTML source's tags and attributes were passed over"
        );
    }
    let pdf = axum::body::Bytes::from(std::mem::take(&mut laid.rendered.pdf));
    Ok((pdf, laid))
}

/// The IDs as a set, `None` when one comes twice.
fn once(ids: Vec<&str>) -> Option<BTreeSet<&str>> {
    let set: BTreeSet<&str> = ids.iter().copied().collect();
    (set.len() == ids.len()).then_some(set)
}

/// The worker's reply is untrusted (`render.rs`): each field of the read
/// document must have been placed once and have exactly one tab, or the
/// document would be stored without it. Otherwise an internal error.
fn check_reply(laid: &HtmlLaid) -> Result<(), ApiError> {
    let wrong = |what: &str| Err(ApiError::internal("html source", &what));
    let in_document = std::cell::RefCell::new(Vec::new());
    if signxline_templates::reflow_tree(&laid.document.filled, |spot| {
        in_document.borrow_mut().push(spot.id.clone());
        Some(serde_json::Value::Null)
    })
    .is_none()
    {
        return wrong("a malformed document");
    }
    let in_document = in_document.into_inner();
    let Some(fields) = once(in_document.iter().map(String::as_str).collect()) else {
        return wrong("a field twice in the document");
    };
    let Some(placed) = once(laid.rendered.spots.iter().map(|s| s.id.as_str()).collect()) else {
        return wrong("a field placed twice");
    };
    let Some(tabs) = once(laid.document.tabs.iter().map(|t| t.spot.as_str()).collect()) else {
        return wrong("two tabs for one field");
    };
    if placed != fields {
        return wrong("fields placed that differ from the document's");
    }
    if tabs != fields {
        return wrong("tabs that differ from the document's fields");
    }
    Ok(())
}

/// The tab rows of the tabs `laid` placed in the `index`th document
/// (`document_id`), planned on `envelope` after `planned`, and the row's
/// reflow. Each tab goes through the tab rules as the same tab sent as JSON
/// would; `items` are the document's marker tabs as [`read_source`] got them.
pub fn place_source(
    index: usize,
    document_id: u32,
    spec: &HtmlSpec,
    laid: &HtmlLaid,
    items: &[MarkerItem],
    envelope: &EnvelopeTabs<'_>,
    planned: &TabWrites,
) -> Result<(TabWrites, DocumentReflow), ApiError> {
    check_reply(laid)?;
    let mut added = TabWrites::default();
    // The rows planned so far, `planned` and then `added`: kept beside
    // `added` rather than built again for each tab, so placing n tabs copies
    // n rows rather than n² (this runs inside a document change's
    // transaction).
    let mut all = planned.clone();
    let by_id: BTreeMap<&str, &PlacedSpot> = laid
        .rendered
        .spots
        .iter()
        .map(|s| (s.id.as_str(), s))
        .collect();
    let mut stored = Vec::with_capacity(laid.document.tabs.len());
    // The radios of a source's group become one `radioGroupTabs` item
    // (#116, spec §5.2), planned where its first radio stands.
    let mut groups: BTreeMap<(&str, &str), Vec<(&HtmlTab, &PlacedSpot)>> = BTreeMap::new();
    // The radios of a request's group, by its marker tab: planned as that
    // item where its first radio stands.
    let mut marked: BTreeMap<usize, Vec<(&HtmlTab, &PlacedSpot)>> = BTreeMap::new();
    for tab in &laid.document.tabs {
        if tab.kind == SpotKind::Radio {
            let spot = by_id
                .get(tab.spot.as_str())
                .ok_or_else(|| ApiError::internal("html source", &"a tab without its spot"))?;
            match tab.marker {
                Some(n) => marked.entry(n).or_default().push((tab, spot)),
                None => {
                    let group = tab.input.group_name.as_deref().unwrap_or_default();
                    groups
                        .entry((tab.recipient_id.as_str(), group))
                        .or_default()
                        .push((tab, spot));
                }
            }
        }
    }
    for tab in &laid.document.tabs {
        let spot = by_id
            .get(tab.spot.as_str())
            .ok_or_else(|| ApiError::internal("html source", &"a tab without its spot"))?;
        let holder: u32 = tab
            .recipient_id
            .parse()
            .map_err(|_| ApiError::internal("html source", &"a tab of no recipient"))?;
        let mut radios = None;
        if tab.kind == SpotKind::Radio {
            let members = match tab.marker {
                Some(n) => marked.remove(&n),
                None => {
                    let group = tab.input.group_name.as_deref().unwrap_or_default();
                    groups.remove(&(tab.recipient_id.as_str(), group))
                }
            };
            match members {
                Some(members) => radios = Some(members),
                // Planned with its first radio.
                None => continue,
            }
        }
        let item = match (tab.marker, &radios) {
            (None, Some(members)) => radio_group(document_id, members),
            (Some(n), Some(members)) => {
                let m = items
                    .get(n)
                    .ok_or_else(|| ApiError::internal("html source", &"an unknown marker"))?;
                placed_radio_group(m.item.clone(), document_id, members)?
            }
            _ => match tab.marker {
                Some(n) => {
                    let m = items
                        .get(n)
                        .ok_or_else(|| ApiError::internal("html source", &"an unknown marker"))?;
                    let mut item = m.item.clone();
                    item.input = placed_input(item.input, document_id, spot);
                    item
                }
                None => TabItem::one(
                    tab_type(tab.kind),
                    placed_input(tab.input.clone(), document_id, spot),
                ),
            },
        };
        let label = match &radios {
            Some(_) => item.input.group_name.clone().unwrap_or_default(),
            None => item.input.tab_label.clone().unwrap_or_default(),
        };
        let parsed = ParsedTabs {
            items: vec![item],
            tooltip: false,
        };
        let writes = crate::tabs::plan(envelope, &all, holder, &parsed, false).map_err(|e| {
            match tab.marker {
                Some(_) => e,
                None => tag_error(index, &tab.spot, e),
            }
        })?;
        all.extend(writes.clone());
        added.extend(writes);
        match radios {
            Some(members) => stored.extend(
                members
                    .iter()
                    .map(|(t, s)| (*s, label.clone(), t.recipient_id.clone())),
            ),
            None => stored.push((spot, label, tab.recipient_id.clone())),
        }
    }
    let document = StoredDocument {
        version: stored_version(&laid.document.filled),
        filled: &laid.document.filled,
        spots: stored
            .iter()
            .map(|(s, label, recipient)| StoredSpot {
                id: &s.id,
                tab_label: label,
                recipient_id: recipient,
                page: s.page,
                x: s.x,
                y: s.y,
                width: s.width,
                height: s.height,
            })
            .collect(),
    };
    let document =
        serde_json::to_vec(&document).map_err(|e| ApiError::internal("html source", &e))?;
    let reflow = DocumentReflow {
        settings: settings(spec),
        document: Some(document),
    };
    Ok((added, reflow))
}

/// Reads each HTML source of `received` in the render worker, sets each
/// such document's reflow and returns its PDF by index, and the tab rows of
/// the tabs placed in them, planned after `planned` (the other tabs).
/// `signers` are the create's signers' IDs, in the order of `signer_tabs`.
///
/// Each PDF keeps to `api.document_max_bytes`, and the PDFs together with
/// the other documents' bytes to `api.envelope_max_bytes`: a few bytes of
/// HTML can lay out as a large PDF. Over a limit is `REQUEST_TOO_LARGE`, as
/// for bytes sent.
#[allow(clippy::too_many_arguments)]
pub async fn read_sources(
    state: &ApiState,
    account: AccountId,
    received: &mut [Received],
    recipients: &[NewRecipient],
    markers: &BTreeMap<u32, Vec<MarkerItem>>,
    signers: &[u32],
    envelope: &EnvelopeTabs<'_>,
    planned: &TabWrites,
    made_at: OffsetDateTime,
    scopes: &BTreeMap<u32, BTreeMap<u32, signxline_core::from_template::ItemRecipient>>,
) -> Result<(Vec<Option<axum::body::Bytes>>, TabWrites), ApiError> {
    let deadline = call_deadline(state);
    let mut pdfs = vec![None; received.len()];
    let mut added = TabWrites::default();
    let html_recipients = html_recipients(
        recipients
            .iter()
            .map(|r| (r.recipient_id, r.role_name.as_deref(), r.kind)),
    );
    let no_markers = Vec::new();
    let given = received
        .iter()
        .filter(|doc| doc.html.is_none())
        .map(|doc| doc.bytes.len() as u64)
        .fold(0, u64::saturating_add);
    let mut left = state.config.envelope_max_bytes.saturating_sub(given);
    // `planned` and then `added`, kept as `added` grows (see place_source).
    let mut all = planned.clone();
    for (index, doc) in received.iter_mut().enumerate() {
        let Some(spec) = doc.html.take() else {
            continue;
        };
        let document_id = doc.document_id;
        let items = markers.get(&document_id).unwrap_or(&no_markers);
        let scoped = scopes
            .get(&document_id)
            .map(|scope| scoped(&html_recipients, scope));
        let (pdf, laid) = read_source(
            state,
            account,
            deadline,
            index,
            document_id,
            &doc.name,
            &doc.bytes,
            &spec,
            scoped.as_deref().unwrap_or(&html_recipients),
            items,
            signers,
            made_at,
        )
        .await?;
        let len = pdf.len() as u64;
        if len > state.config.document_max_bytes {
            return Err(ApiError::RequestTooLarge);
        }
        left = left.checked_sub(len).ok_or(ApiError::RequestTooLarge)?;
        let (placed, reflow) =
            place_source(index, document_id, &spec, &laid, items, envelope, &all)?;
        all.extend(placed.clone());
        added.extend(placed);
        doc.reflow = Some(reflow);
        pdfs[index] = Some(pdf);
    }
    Ok((pdfs, added))
}

/// The recipients of a composite item's document: those of `scope` only
/// (each new `recipientId` with the IDs and roles the item named it by),
/// named by the item's IDs and roles (PR #124 review 1 and 2.3). The role
/// the document shows is the item's when it gave one.
fn scoped(
    all: &[HtmlRecipient],
    scope: &BTreeMap<u32, signxline_core::from_template::ItemRecipient>,
) -> Vec<HtmlRecipient> {
    all.iter()
        .filter_map(|r| {
            let named = scope.get(&r.id.parse().ok()?)?;
            let role_name = match &named.roles.iter().collect::<Vec<_>>()[..] {
                [role] => Some((*role).clone()),
                _ => r.role_name.clone(),
            };
            Some(HtmlRecipient {
                role_name,
                names: Some(named.ids.iter().cloned().collect()),
                roles: Some(named.roles.iter().cloned().collect()),
                ..r.clone()
            })
        })
        .collect()
}

/// The end of a call's one `api.send_budget_secs` for its HTML reads.
pub fn call_deadline(state: &ApiState) -> tokio::time::Instant {
    tokio::time::Instant::now() + std::time::Duration::from_secs(state.config.send_budget_secs)
}

/// A tab rule's refusal of a tab made from an HTML tag: the item's path
/// (`textTabs[0].maxLength`) means nothing to the sender, so the path names
/// the spot in the source instead, keeping the error's code.
fn tag_error(index: usize, spot: &str, e: ApiError) -> ApiError {
    let at = |path: &str| {
        let field = path.split_once('.').map(|(_, f)| f);
        let mut named = format!("documents[{index}].htmlDefinition.source field {spot:?}");
        if let Some(field) = field {
            named.push('.');
            named.push_str(field);
        }
        named
    };
    match e {
        ApiError::InvalidParameterAt { path } => ApiError::InvalidParameterAt { path: at(&path) },
        ApiError::InvalidRequestBody { path: Some(path) } => ApiError::InvalidRequestBody {
            path: Some(at(&path)),
        },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(source: &str) -> signxline_templates::Filled {
        let settings = signxline_templates::HtmlSettings {
            title: "Doc".into(),
            language: "en".into(),
            page: html_page(),
            remove_empty_tags: Vec::new(),
        };
        let signer = signxline_templates::HtmlRecipient {
            id: "1".into(),
            role_name: None,
            signer: true,
            names: None,
            roles: None,
        };
        signxline_templates::read_html(source, &settings, &[signer], &[])
            .unwrap()
            .filled
    }

    #[test]
    fn merged_cells_are_stored_as_version_two() {
        let plain = read("<table><tr><td>a</td><td>b</td></tr></table>");
        let merged =
            read("<table><tr><td>a</td><td>b</td></tr><tr><td colspan=\"2\">c</td></tr></table>");
        assert_eq!((stored_version(&plain), stored_version(&merged)), (1, 2));
        let list =
            read("<p><select data-ds-type=\"list\"><option value=\"a\">A</option></select></p>");
        assert_eq!(stored_version(&list), 2);
        let note = read("<p><span data-ds-type=\"note\">Hi</span></p>");
        assert_eq!(stored_version(&note), 2);
        let radio = read(
            "<p><input type=\"radio\" data-ds-type=\"radioGroup\" name=\"g\" value=\"a\"></p>",
        );
        assert_eq!(stored_version(&radio), 2);
        let picture = read(
            "<p><img src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==\"></p>",
        );
        assert_eq!(stored_version(&picture), 2);
        for (version, filled, ok) in [
            (1, &plain, true),
            (2, &merged, true),
            (3, &plain, false),
            (0, &plain, false),
        ] {
            let bytes = serde_json::to_vec(&StoredDocument {
                version,
                filled,
                spots: Vec::new(),
            })
            .unwrap();
            assert_eq!(stored_reflow(&bytes).is_ok(), ok, "{version}");
        }
    }
}
