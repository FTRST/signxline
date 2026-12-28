use super::*;
use crate::{
    envelopes::Gathered,
    tabs::{
        DELETE_TABS_ACTION, EnvelopeTabs, ParsedTabs, PlacedTabs, TabItem, TabWrites,
        UPDATE_TABS_ACTION, copied, edit_details, edit_one, plan,
    },
    write::{Change, Held, TabEdits, page_boxes},
};
use serde::Deserialize;
use signxline_core::{
    TabId,
    envelope::RecipientKind,
    fields::is_date,
    geometry::PageBox,
    tabs::{
        ListItemInput, RADIO_SIZE, RadioInput, SizeRule, TabInput, TabSwitches, TabType,
        default_size,
        numerical::{MAX_AMOUNT, MIN_AMOUNT, NumericalInput, stored_text},
    },
};
use signxline_store::{Detach, SourceState, TabKind, TabOrigin, TabRow};
use std::collections::BTreeMap;

/// The size of a signature that isn't scaled.
const FULL: (u32, u32) = (140, 40);

/// A new group has two options, one at the top of this box and one at its
/// bottom.
const GROUP: (u32, u32) = (RADIO_SIZE.0, 3 * RADIO_SIZE.1);

/// In 1/72 inch from the top left corner of the displayed page.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Box {
    x: i64,
    y: i64,
    width: u32,
    height: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FieldInfo {
    id: String,
    r#type: &'static str,
    owner_id: String,
    label: String,
    document_id: String,
    page: u32,
    r#box: Box,
    #[serde(skip_serializing_if = "Option::is_none")]
    shown: Option<Shown>,
    /// `ordinary`, `anchor` or `imported`. Only the first can change here.
    source: &'static str,
    /// The text that an `anchor` one was placed at.
    #[serde(skip_serializing_if = "Option::is_none")]
    query: Option<String>,
    /// The options with the same one belong together. Their label is the
    /// name of their group.
    #[serde(skip_serializing_if = "Option::is_none")]
    group_id: Option<String>,
    props: Properties,
}

#[derive(Clone, Copy, Serialize, PartialEq)]
struct Shown {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl From<Box> for Shown {
    fn from(b: Box) -> Self {
        Self {
            x: b.x as f32,
            y: b.y as f32,
            width: b.width as f32,
            height: b.height as f32,
        }
    }
}

impl FieldInfo {
    fn displayed(&self) -> Shown {
        self.shown.unwrap_or_else(|| self.r#box.into())
    }
}

/// What else can be set, as far as the type has it. An edit gives all of it:
/// what is left out goes back to the default.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(super) struct Properties {
    #[serde(skip_serializing_if = "Option::is_none")]
    required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    font: Option<String>,
    /// In points.
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scale: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decimal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lower: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    upper: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checked: Option<bool>,
    /// Those of a list in their order. A field that is one option of a group
    /// has only its own here, an edit of it gives those of the whole group.
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<Vec<Choice>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Choice {
    /// Only in an edit of a group: the option that stays.
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    /// Only in a list.
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    value: String,
    selected: bool,
    /// Only in an edit of a group: where a new option comes, on the page of
    /// the edited one.
    #[serde(skip_serializing_if = "Option::is_none")]
    r#box: Option<Box>,
}

fn filled(t: TabType) -> bool {
    use TabType::*;
    matches!(
        t,
        DateSigned | FullName | FirstName | LastName | EmailAddress | Note
    )
}

fn drawn(t: TabType) -> bool {
    use TabType::*;
    !matches!(t, SignHere | InitialHere | Checkbox | RadioGroup)
}

fn signs(t: TabType) -> bool {
    matches!(t, TabType::SignHere | TabType::InitialHere)
}

fn entered(t: TabType) -> bool {
    use TabType::*;
    matches!(t, Text | Email | Number | Date | Note)
}

impl Properties {
    fn of(tab: &TabRow) -> Self {
        let p = &tab.props;
        let t = match tab.tab_type {
            TabKind::Tab(t) => t,
            TabKind::Radio => TabType::RadioGroup,
        };
        let default = signs(t);
        let required = tab.required.or(p.optional.map(|o| !o)).unwrap_or(default);
        let amount = |a| stored_text(a).replace(',', "");
        let n = p.numerical.as_ref();
        let list = p.list_items.iter().map(|i| Choice {
            id: None,
            name: Some(i.text.clone()),
            value: i.value.clone(),
            selected: i.selected,
            r#box: None,
        });
        let own = || Choice {
            id: None,
            name: None,
            value: tab.value.clone(),
            selected: p.selected == Some(true),
            r#box: None,
        };
        Self {
            required: (!filled(t)).then_some(required),
            font: p.font.clone().filter(|_| drawn(t)),
            size: p.font_size.filter(|_| drawn(t)).map(|s| s.points()),
            scale: signs(t).then(|| p.scale_value.unwrap_or(1.0)),
            text: entered(t).then(|| tab.value.clone()),
            decimal: n.and_then(|n| n.value).map(amount),
            lower: n.map(|n| n.min).filter(|a| *a != MIN_AMOUNT).map(amount),
            upper: n.map(|n| n.max).filter(|a| *a != MAX_AMOUNT).map(amount),
            checked: (t == TabType::Checkbox).then_some(p.selected == Some(true)),
            options: match t {
                TabType::RadioGroup => Some(vec![own()]),
                TabType::List => Some(list.collect()),
                _ => None,
            },
        }
    }

    /// Refuses what a field of type `t` doesn't have.
    fn check(&self, t: TabType) -> Result<(), ApiError> {
        let has = |ok: bool, given: bool| ok || !given;
        let amounts = [&self.decimal, &self.lower, &self.upper];
        let ok = has(!filled(t), self.required.is_some())
            && has(drawn(t), self.font.is_some() || self.size.is_some())
            && has(signs(t), self.scale.is_some())
            && has(entered(t), self.text.is_some())
            && has(t == TabType::Numerical, amounts.iter().any(|a| a.is_some()))
            && has(t == TabType::Checkbox, self.checked.is_some())
            && matches!(t, TabType::RadioGroup | TabType::List) == self.options.is_some();
        ok.then_some(()).ok_or_else(invalid)
    }

    /// As a request changes a field of type `t`, which isn't a group.
    fn input(self, t: TabType) -> Result<TabInput, ApiError> {
        self.check(t)?;
        // Empty is the default, not what is stored.
        let or_empty = |v: Option<String>| Some(v.unwrap_or_default());
        let flag = |v: Option<bool>| or_empty(v.and_then(text));
        let mut input = TabInput {
            required: flag(self.required.filter(|_| !signs(t))),
            optional: flag(self.required.map(|r| !r)),
            font: or_empty(self.font),
            font_size: or_empty(self.size.map(|s| format!("Size{s}"))),
            selected: flag(self.checked),
            value: or_empty(self.text),
            ..TabInput::default()
        };
        if signs(t) {
            input.scale_value = text(self.scale.unwrap_or(1.0));
        }
        if t == TabType::Date && !input.value.iter().all(|v| v.is_empty() || is_date(v)) {
            return Err(invalid());
        }
        if t == TabType::Numerical {
            input.numerical = NumericalInput {
                numerical_value: or_empty(self.decimal),
                min_numerical_value: or_empty(self.lower),
                max_numerical_value: or_empty(self.upper),
                ..NumericalInput::default()
            };
        }
        if let Some(options) = self.options {
            let named = |c: &Choice| c.name.as_ref().is_some_and(|n| !n.trim().is_empty());
            let plain = |c: &Choice| c.id.is_none() && c.r#box.is_none();
            if options.is_empty() || !options.iter().all(|c| named(c) && plain(c)) {
                return Err(invalid());
            }
            let item = |c: Choice| ListItemInput {
                text: c.name,
                value: Some(c.value),
                selected: text(c.selected),
            };
            input.list_items = options.into_iter().map(item).collect();
        }
        Ok(input)
    }
}

/// A type that can be added, with the size it gets.
#[derive(Serialize)]
pub(super) struct FieldType {
    r#type: &'static str,
    width: u32,
    height: u32,
    /// Its height follows its width.
    scaled: bool,
}

pub(super) fn kind(of: TabKind) -> &'static str {
    match of {
        TabKind::Tab(t) => t.type_name(),
        TabKind::Radio => "radio",
    }
}

pub(super) fn field_types(switches: TabSwitches) -> Vec<FieldType> {
    let one = |t: TabType| {
        let (width, height) = default_size(t, None, None, (None, None)).unwrap_or(GROUP);
        FieldType {
            r#type: t.type_name(),
            width,
            height,
            scaled: t.size_rule() == SizeRule::ScaleOnly,
        }
    };
    TabType::ALL
        .into_iter()
        .filter(|t| switches.allows(*t))
        .map(one)
        .collect()
}

/// The IDs of those that cover a part of another one, or are covered. As
/// `overlaps` on the page.
pub(super) fn overlapping(all: &[FieldInfo]) -> impl Iterator<Item = &str> {
    let bottom = |f: &FieldInfo| f.displayed().y + f.displayed().height;
    let right = |f: &FieldInfo| f.displayed().x + f.displayed().width;
    let mut found = vec![false; all.len()];
    let mut order: Vec<usize> = (0..all.len()).collect();
    order.sort_by(|&i, &j| all[i].displayed().y.total_cmp(&all[j].displayed().y));
    for (n, &i) in order.iter().enumerate() {
        let a = &all[i];
        for &j in &order[n + 1..] {
            let b = &all[j];
            if b.displayed().y >= bottom(a) {
                break;
            }
            if (&a.document_id, a.page) == (&b.document_id, b.page)
                && a.displayed().x < right(b)
                && b.displayed().x < right(a)
            {
                (found[i], found[j]) = (true, true);
            }
        }
    }
    let marked = all.iter().zip(found).filter(|(_, found)| *found);
    marked.map(|(f, _)| f.id.as_str())
}

/// The placed fields in reading order.
pub(super) fn fields(gathered: &Gathered) -> Vec<FieldInfo> {
    let areas: crate::complete::Areas = gathered
        .pages
        .values()
        .flat_map(|pages| crate::complete::areas(&gathered.tabs, pages))
        .collect();
    let order = |document: u32| {
        let mut all = gathered.fresh.documents.iter();
        all.position(|d| d.document_id == document)
    };
    let mut all = Vec::new();
    for tab in &gathered.tabs {
        let (Some(document), Some(at)) = (tab.document_id, tab.position) else {
            continue;
        };
        let (source, query) = match tab.origin {
            TabOrigin::Fixed => ("ordinary", None),
            TabOrigin::Anchor { source_id } => {
                let mut sources = gathered.sources.iter();
                let row = sources.find(|s| s.source_id == source_id);
                ("anchor", row.map(|s| s.anchor.text.clone()))
            }
            TabOrigin::Transform { .. } => ("imported", None),
        };
        // A radio is named as its group.
        let group = gathered
            .tabs
            .iter()
            .find(|t| Some(t.tab_id) == tab.parent_tab_id);
        let stored = Box {
            x: at.x,
            y: at.y,
            width: at.width,
            height: at.height,
        };
        let shown = areas
            .get(&tab.tab_id.0)
            .map(|area| Shown {
                x: area.x,
                y: area.y,
                width: area.width,
                height: if area.one_line {
                    at.height as f32
                } else {
                    area.height
                },
            })
            .filter(|b| *b != stored.into());
        let info = FieldInfo {
            id: tab.tab_id.to_string(),
            r#type: kind(tab.tab_type),
            owner_id: tab.recipient_id.to_string(),
            label: group.map_or(&tab.label, |g| &g.props.group_name).clone(),
            document_id: document.to_string(),
            page: at.page,
            r#box: stored,
            shown,
            source,
            query,
            group_id: tab.parent_tab_id.and_then(text),
            props: Properties::of(tab),
        };
        all.push(((order(document), at.page, at.y, at.x, tab.seq), info));
    }
    all.sort_by_key(|(key, _)| *key);
    all.into_iter().map(|(_, info)| info).collect()
}

/// Without an `id` the field is a new one.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct PlaceInput {
    id: Option<String>,
    r#type: String,
    owner_id: String,
    document_id: String,
    page: u32,
    r#box: Box,
}

/// An option stands for its whole group, here and when it is copied or
/// deleted.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct PropertiesInput {
    id: String,
    owner_id: String,
    label: String,
    props: Properties,
}

/// Where the copy comes, on the same page and in the same size.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CopyInput {
    id: String,
    r#box: Box,
}

pub(super) enum FieldEdit {
    Place(PlaceInput),
    Properties(PropertiesInput),
    Copy(CopyInput),
    Delete(String),
}

fn invalid() -> ApiError {
    ApiError::InvalidRequestParameter
}

/// Whether the whole box lies on the page.
fn fits(at: Box, page: &PageBox) -> bool {
    at.x >= 0
        && at.y >= 0
        && at.width > 0
        && at.height > 0
        && at.x as f64 + f64::from(at.width) <= page.width
        && at.y as f64 + f64::from(at.height) <= page.height
}

fn text(value: impl std::fmt::Display) -> Option<String> {
    Some(value.to_string())
}

impl PlaceInput {
    /// The corner as a request gives it, for a field of type `t`.
    fn input(&self, id: Option<TabId>) -> TabInput {
        TabInput {
            tab_id: id.and_then(text),
            document_id: Some(self.document_id.clone()),
            page_number: text(self.page),
            x_position: text(self.r#box.x),
            y_position: text(self.r#box.y),
            ..TabInput::default()
        }
    }
}

/// Writes a size into `input`, as far as it isn't `stored` already.
fn size(t: TabType, at: Box, stored: Option<(u32, u32)>, input: &mut TabInput) {
    let new = |side: u32, of: Option<u32>| (Some(side) != of).then(|| side.to_string());
    let (width, height) = stored.unzip();
    match t.size_rule() {
        SizeRule::Size => {
            input.width = new(at.width, width);
            input.height = new(at.height, height);
        }
        SizeRule::ScaleOnly if width != Some(at.width) => {
            let scale = f64::from(at.width) / f64::from(FULL.0);
            input.scale_value = Some(format!("{scale:.4}"));
        }
        SizeRule::SizeAndScale if stored != Some((at.width, at.height)) => {
            input.width = text(at.width);
            input.height = text(at.height);
            input.scale_value = text(1);
        }
        _ => {}
    }
}

/// The option at `at` as a request gives it.
fn option(row: &TabRow, at: (u32, i64, i64)) -> RadioInput {
    RadioInput {
        page_number: text(at.0),
        x_position: text(at.1),
        y_position: text(at.2),
        value: Some(row.value.clone()),
        selected: text(row.props.selected == Some(true)),
        locked: row.locked.and_then(text),
        required: row.required.and_then(text),
        ..RadioInput::default()
    }
}

/// The fields as they are after some edits of a batch, and what the edits
/// have changed.
struct Fields<'a> {
    gathered: &'a Gathered,
    /// A rule reads the answers of the person it names.
    decided: bool,
    documents: Vec<u32>,
    held: Held,
    added: BTreeMap<u32, TabWrites>,
    updated: BTreeMap<TabId, TabRow>,
    moved: Vec<(TabId, u32)>,
    deleted: BTreeMap<TabId, TabRow>,
    clears: bool,
}

/// The most options that the lists of an envelope get here, all together.
pub(super) const MAX_OPTIONS: usize = 10_000;

pub(super) fn options(tabs: &[TabRow]) -> usize {
    tabs.iter().map(|t| t.props.list_items.len()).sum()
}

/// Makes the edits of fields one after the other, or refuses them all. Only
/// ordinary fields change, and only onto pages that are known.
pub(super) fn edit(
    gathered: &Gathered,
    edits: Vec<FieldEdit>,
    change: &mut Change<()>,
    restricted: bool,
) -> Result<Vec<TabRow>, ApiError> {
    if edits.is_empty() {
        return Ok(vec![]);
    }
    let fresh = &gathered.fresh;
    let pages = gathered.pages.iter();
    let pages = pages.filter(|(_, rows)| !rows.is_empty());
    let mut all = Fields {
        gathered,
        decided: crate::workflow::conditional(&fresh.steps)?.is_some(),
        documents: fresh.documents.iter().map(|d| d.document_id).collect(),
        held: Held {
            tabs: gathered.tabs.clone(),
            sources: gathered.sources.clone(),
            pages: pages.map(|(id, rows)| (*id, page_boxes(rows))).collect(),
        },
        added: BTreeMap::new(),
        updated: BTreeMap::new(),
        moved: Vec::new(),
        deleted: BTreeMap::new(),
        clears: false,
    };
    let mut defaults = Vec::new();
    let before = options(&gathered.tabs);
    for edit in edits {
        match edit {
            FieldEdit::Place(edit) => {
                let start = all.held.tabs.len();
                all.place(edit)?;
                // Only place_new builds fields from server defaults.
                if restricted {
                    defaults.extend_from_slice(&all.held.tabs[start..]);
                }
            }
            FieldEdit::Properties(edit) => all.properties(edit)?,
            FieldEdit::Copy(edit) => all.copy(edit)?,
            FieldEdit::Delete(id) => all.delete(&id)?,
        }
        // Copies of a long list are small to ask for and large to keep.
        let options = options(&all.held.tabs);
        if options > MAX_OPTIONS && options > before {
            return Err(invalid());
        }
    }
    all.write(change);
    Ok(defaults)
}

impl Fields<'_> {
    fn signer(&self, id: &str) -> Result<u32, ApiError> {
        let owner = crate::recipients::checked_id(id)?;
        let mut people = self.gathered.fresh.recipients.iter();
        let signs = people.any(|r| r.recipient_id == owner && r.kind == RecipientKind::Signer);
        signs.then_some(owner).ok_or_else(invalid)
    }

    /// An ordinary field.
    fn ordinary(&self, id: &str) -> Result<TabRow, ApiError> {
        let mut tabs = self.held.tabs.iter();
        let row = tabs.find(|t| t.tab_id.to_string() == id && t.position.is_some());
        let row = row.ok_or_else(invalid)?;
        if row.origin != TabOrigin::Fixed {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        Ok(row.clone())
    }

    /// The group with this ID and its options, all of them ordinary ones.
    fn group(&self, id: TabId) -> Result<(TabRow, Vec<TabRow>), ApiError> {
        let tabs = &self.held.tabs;
        let group = tabs.iter().find(|t| t.tab_id == id);
        let group = group.ok_or(ApiError::Internal)?.clone();
        let mine = tabs.iter().filter(|t| t.parent_tab_id == Some(id));
        let options: Vec<TabRow> = mine.cloned().collect();
        let mut sources = self.held.sources.iter();
        let derived =
            sources.any(|s| s.group_tab_id == Some(id) && s.state != SourceState::Deleted);
        if derived || options.iter().any(|t| t.origin != TabOrigin::Fixed) {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        Ok((group, options))
    }

    /// Checks a new field as `POST …/tabs` does. `without` is a group whose
    /// name it may take.
    fn check(
        &mut self,
        owner: u32,
        t: TabType,
        input: TabInput,
        without: Option<TabId>,
    ) -> Result<TabWrites, ApiError> {
        // Rebuilding a group checks its existing options too. Only new options
        // need permission, checked when their positions are supplied.
        let switches = if without.is_some() {
            TabSwitches::ON
        } else {
            self.gathered.fresh.rules()?.tabs
        };
        // Set aside, not left out of a copy: there can be thousands, and a
        // request can bring as many edits.
        let mut aside = Vec::new();
        if let Some(group) = without {
            let all = std::mem::take(&mut self.held.tabs);
            for (i, tab) in all.into_iter().enumerate() {
                if tab.tab_id == group || tab.parent_tab_id == Some(group) {
                    aside.push((i, tab));
                } else {
                    self.held.tabs.push(tab);
                }
            }
        }
        let env = EnvelopeTabs {
            switches,
            envelope_id: self.gathered.fresh.envelope.id,
            draft: true,
            documents: self.documents.clone(),
            pages: &self.held.pages,
            tabs: &self.held.tabs,
            sources: &self.held.sources,
        };
        let parsed = ParsedTabs {
            items: vec![TabItem::one(t, input)],
            tooltip: false,
        };
        let planned = plan(&env, &TabWrites::default(), owner, &parsed, false);
        for (i, tab) in aside {
            self.held.tabs.insert(i, tab);
        }
        planned
    }

    /// Whether the row lies wholly on its page.
    fn fits(&self, row: &TabRow) -> bool {
        // A group has no place of its own.
        let Some(at) = row.position else {
            return row.tab_type == TabKind::Tab(TabType::RadioGroup);
        };
        let pages = row.document_id.and_then(|d| self.held.pages.get(&d));
        let page = pages.and_then(|all| all.iter().find(|p| p.number == at.page));
        let made = Box {
            x: at.x,
            y: at.y,
            width: at.width,
            height: at.height,
        };
        page.is_some_and(|p| fits(made, p))
    }

    fn add(&mut self, owner: u32, writes: TabWrites) -> Result<(), ApiError> {
        // The size may follow a rule of its type, so the result counts.
        if !writes.tabs.iter().all(|row| self.fits(row)) {
            return Err(invalid());
        }
        self.held.tabs.extend(writes.tabs.iter().cloned());
        self.added.entry(owner).or_default().extend(writes);
        Ok(())
    }

    fn update(&mut self, row: TabRow) -> Result<(), ApiError> {
        let mut tabs = self.held.tabs.iter_mut();
        let old = tabs.find(|t| t.tab_id == row.tab_id);
        let old = old.ok_or(ApiError::Internal)?;
        let moved = old.position != row.position || old.document_id != row.document_id;
        *old = row.clone();
        // One that lay over the edge stays there until it is moved.
        if moved && !self.fits(&row) {
            return Err(invalid());
        }
        self.updated.insert(row.tab_id, row);
        Ok(())
    }

    fn give(&mut self, id: TabId, owner: u32) -> Result<(), ApiError> {
        let mut tabs = self.held.tabs.iter_mut();
        let row = tabs.find(|t| t.tab_id == id);
        let row = row.ok_or(ApiError::Internal)?;
        if row.recipient_id == owner {
            return Ok(());
        }
        if self.decided {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        row.recipient_id = owner;
        self.moved.push((id, owner));
        self.clears = true;
        Ok(())
    }

    fn remove(&mut self, row: &TabRow) {
        self.updated.remove(&row.tab_id);
        self.held.tabs.retain(|t| t.tab_id != row.tab_id);
        self.deleted.insert(row.tab_id, row.clone());
        self.clears = true;
    }

    /// A name that no group of `owner` has in this document.
    fn free_name(&self, owner: u32, document: u32, wanted: &str) -> String {
        let taken = |name: &str| {
            self.held.tabs.iter().any(|t| {
                t.tab_type == TabKind::Tab(TabType::RadioGroup)
                    && (t.recipient_id, t.document_id) == (owner, Some(document))
                    && t.props.group_name == name
            })
        };
        let numbered = (2..).map(|n| format!("{wanted} {n}"));
        let mut names = std::iter::once(wanted.to_owned()).chain(numbered);
        names.find(|name| !taken(name)).unwrap_or_default()
    }

    fn place(&mut self, edit: PlaceInput) -> Result<(), ApiError> {
        let owner = self.signer(&edit.owner_id)?;
        let document = crate::recipients::checked_id(&edit.document_id)?;
        let pages = self.held.pages.get(&document).ok_or_else(invalid)?;
        let page = pages.iter().find(|p| p.number == edit.page);
        if !fits(edit.r#box, page.ok_or_else(invalid)?) {
            return Err(invalid());
        }
        let Some(id) = &edit.id else {
            return self.place_new(owner, document, &edit);
        };
        let old = self.ordinary(id)?;
        if kind(old.tab_type) != edit.r#type {
            return Err(invalid());
        }
        let stored = old.position.map(|p| (p.width, p.height));
        let item = match old.tab_type {
            TabKind::Tab(t) => {
                self.give(old.tab_id, owner)?;
                let mut input = edit.input(Some(old.tab_id));
                size(t, edit.r#box, stored, &mut input);
                TabItem::one(t, input)
            }
            TabKind::Radio => {
                // It stays with its group and in its document, and keeps its
                // size.
                let same = old.recipient_id == owner && old.document_id == Some(document);
                if !same || stored != Some((edit.r#box.width, edit.r#box.height)) {
                    return Err(invalid());
                }
                let mut groups = self.held.tabs.iter();
                let group = groups.find(|t| Some(t.tab_id) == old.parent_tab_id);
                let group = group.ok_or(ApiError::Internal)?;
                let radio = edit.input(Some(old.tab_id));
                let input = TabInput {
                    document_id: radio.document_id,
                    group_name: Some(group.props.group_name.clone()),
                    radios: vec![RadioInput {
                        tab_id: radio.tab_id,
                        page_number: radio.page_number,
                        x_position: radio.x_position,
                        y_position: radio.y_position,
                        ..RadioInput::default()
                    }],
                    ..TabInput::default()
                };
                TabItem::one(TabType::RadioGroup, input)
            }
        };
        self.change(owner, &item)
    }

    fn change(&mut self, owner: u32, item: &TabItem) -> Result<(), ApiError> {
        let (rows, cleared) = edit_one(&self.gathered.fresh, &self.held, owner, item)?;
        self.clears |= cleared;
        rows.into_iter().try_for_each(|row| self.update(row))
    }

    fn place_new(&mut self, owner: u32, document: u32, edit: &PlaceInput) -> Result<(), ApiError> {
        let mut types = TabType::ALL.into_iter();
        let t = types.find(|t| t.type_name() == edit.r#type);
        let t = t.ok_or_else(invalid)?;
        let mut input = edit.input(None);
        let at = edit.r#box;
        if t == TabType::RadioGroup {
            if (at.width, at.height) != GROUP {
                return Err(invalid());
            }
            let below = i64::from(GROUP.1 - RADIO_SIZE.1);
            let option = |value: u32, y: i64| RadioInput {
                page_number: input.page_number.clone(),
                x_position: input.x_position.clone(),
                y_position: text(y),
                value: text(value),
                ..RadioInput::default()
            };
            input.radios = vec![option(1, at.y), option(2, at.y + below)];
            input.group_name = Some(self.free_name(owner, document, "Options"));
        } else {
            // The default height stays one: such a text is on one line.
            let usual = default_size(t, None, None, (None, None));
            let usual = usual.ok_or(ApiError::Internal)?;
            // A note is a box with several lines.
            let line = if t == TabType::Note { 0 } else { usual.1 };
            size(t, at, Some((0, line)), &mut input);
        }
        if t == TabType::List {
            // One without anything to choose could never be answered.
            let item = |n: u32| ListItemInput {
                text: text(n),
                value: text(n),
                selected: None,
            };
            input.list_items = vec![item(1), item(2)];
        }
        let writes = self.check(owner, t, input, None)?;
        self.add(owner, writes)
    }

    fn properties(&mut self, edit: PropertiesInput) -> Result<(), ApiError> {
        let owner = self.signer(&edit.owner_id)?;
        let old = self.ordinary(&edit.id)?;
        let t = match old.tab_type {
            TabKind::Radio => return self.group_properties(owner, &old, edit),
            TabKind::Tab(t) => t,
        };
        let id = old.tab_id;
        self.give(id, owner)?;
        let input = TabInput {
            tab_id: text(id),
            tab_label: Some(edit.label),
            ..edit.props.input(t)?
        };
        self.change(owner, &TabItem::one(t, input))?;
        let mut new = self.updated.get(&id).ok_or(ApiError::Internal)?.clone();
        let values = |row: &TabRow| {
            let all = row.props.list_items.iter();
            all.map(|i| i.value.clone()).collect::<Vec<_>>()
        };
        if self.decided && (new.label != old.label || values(&new) != values(&old)) {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        // A line that nobody gave a height is as high as its font needs.
        let font = new.props.font_size;
        if new.props.one_line && font != old.props.font_size {
            let usual = default_size(t, font, None, (None, None));
            if let (Some(at), Some((_, height))) = (&mut new.position, usual) {
                at.height = height;
            }
            self.update(new)?;
        }
        Ok(())
    }

    fn group_properties(
        &mut self,
        owner: u32,
        one: &TabRow,
        edit: PropertiesInput,
    ) -> Result<(), ApiError> {
        edit.props.check(TabType::RadioGroup)?;
        let (mut group, old) = self.group(one.parent_tab_id.ok_or(ApiError::Internal)?)?;
        let page = one.position.ok_or(ApiError::Internal)?.page;
        let choices = edit.props.options.unwrap_or_default();
        let mut values: Vec<&str> = choices.iter().map(|c| c.value.as_str()).collect();
        if self.decided
            && (choices.len() != old.len()
                || edit.label != group.props.group_name
                || old.iter().any(|t| {
                    let id = t.tab_id.to_string();
                    !choices
                        .iter()
                        .any(|c| c.id.as_ref() == Some(&id) && c.value == t.value)
                }))
        {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        values.sort_unstable();
        let distinct = values.windows(2).all(|two| two[0] != two[1]);
        let blank = values.iter().any(|v| v.trim().is_empty());
        if !distinct || blank || edit.label.trim().is_empty() {
            return Err(invalid());
        }
        let mut kept: Vec<Option<TabRow>> = Vec::new();
        let mut radios = Vec::new();
        for choice in choices {
            let row = match (&choice.id, choice.r#box, &choice.name) {
                (Some(id), None, None) => {
                    let row = old.iter().find(|t| t.tab_id.to_string() == *id);
                    let row = row.ok_or_else(invalid)?;
                    if kept.iter().flatten().any(|t| t.tab_id == row.tab_id) {
                        return Err(invalid());
                    }
                    Some(row.clone())
                }
                (None, Some(at), None) if (at.width, at.height) == RADIO_SIZE => {
                    crate::account_settings::require_tab(
                        &self.gathered.fresh.rules()?.tabs,
                        TabType::RadioGroup,
                    )?;
                    None
                }
                _ => return Err(invalid()),
            };
            let at = row.as_ref().and_then(|r| r.position);
            let at = at.map(|p| (p.page, p.x, p.y));
            let new = choice.r#box.map(|b| (page, b.x, b.y));
            radios.push(RadioInput {
                value: Some(choice.value),
                selected: text(choice.selected),
                required: edit.props.required.and_then(text),
                ..option(
                    row.as_ref().unwrap_or(one),
                    at.or(new).ok_or(ApiError::Internal)?,
                )
            });
            kept.push(row);
        }
        for tab in old.iter().chain([&group]) {
            self.give(tab.tab_id, owner)?;
        }
        let input = TabInput {
            document_id: group.document_id.and_then(text),
            group_name: Some(edit.label.clone()),
            radios,
            ..TabInput::default()
        };
        let writes = self.check(owner, TabType::RadioGroup, input, Some(group.tab_id))?;
        self.clears = true;
        group.recipient_id = owner;
        group.props.group_name = edit.label;
        self.update(group.clone())?;
        for gone in &old {
            if !kept.iter().flatten().any(|t| t.tab_id == gone.tab_id) {
                self.remove(gone);
            }
        }
        // Its first row is the group.
        for (row, checked) in kept.into_iter().zip(writes.tabs.into_iter().skip(1)) {
            match row {
                Some(row) => self.update(TabRow {
                    recipient_id: owner,
                    value: checked.value,
                    required: checked.required,
                    props: checked.props,
                    ..row
                })?,
                None => {
                    let row = TabRow {
                        parent_tab_id: Some(group.tab_id),
                        ..checked
                    };
                    let writes = TabWrites {
                        tabs: vec![row],
                        ..TabWrites::default()
                    };
                    self.add(owner, writes)?;
                }
            }
        }
        Ok(())
    }

    fn copy(&mut self, edit: CopyInput) -> Result<(), ApiError> {
        let old = self.ordinary(&edit.id)?;
        let at = old.position.ok_or(ApiError::Internal)?;
        if (at.width, at.height) != (edit.r#box.width, edit.r#box.height) {
            return Err(invalid());
        }
        if self.decided {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        let owner = old.recipient_id;
        let far = || {
            Some((
                edit.r#box.x.checked_sub(at.x)?,
                edit.r#box.y.checked_sub(at.y)?,
            ))
        };
        let (dx, dy) = far().ok_or_else(invalid)?;
        let (t, input) = match old.tab_type {
            TabKind::Tab(t) => {
                let input = TabInput {
                    x_position: text(edit.r#box.x),
                    y_position: text(edit.r#box.y),
                    ..copied(&old)
                };
                (t, input)
            }
            TabKind::Radio => {
                let (group, options) = self.group(old.parent_tab_id.ok_or(ApiError::Internal)?)?;
                let document = group.document_id.ok_or(ApiError::Internal)?;
                let shifted = |row: &TabRow| {
                    let p = row.position?;
                    let to = (p.page, p.x.checked_add(dx)?, p.y.checked_add(dy)?);
                    Some(option(row, to))
                };
                let radios = options.iter().map(shifted).collect::<Option<_>>();
                let input = TabInput {
                    document_id: text(document),
                    group_name: Some(self.free_name(owner, document, &group.props.group_name)),
                    radios: radios.ok_or_else(invalid)?,
                    ..TabInput::default()
                };
                (TabType::RadioGroup, input)
            }
        };
        let writes = self.check(owner, t, input, None)?;
        self.add(owner, writes)
    }

    fn delete(&mut self, id: &str) -> Result<(), ApiError> {
        let row = self.ordinary(id)?;
        if self.decided {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        let Some(group) = row.parent_tab_id else {
            self.remove(&row);
            return Ok(());
        };
        let (group, options) = self.group(group)?;
        for option in &options {
            self.remove(option);
        }
        self.remove(&group);
        Ok(())
    }

    fn write(self, change: &mut Change<()>) {
        for (holder, writes) in self.added {
            change.add_placed(holder, PlacedTabs::of(writes));
        }
        let mut moved = self.moved;
        let mut updated = BTreeMap::<u32, Vec<TabRow>>::new();
        for row in self.updated.into_values() {
            updated.entry(row.recipient_id).or_default().push(row);
        }
        let kinds =
            |rows: &[TabRow]| -> Vec<_> { rows.iter().map(|r| (r.tab_id, r.tab_type)).collect() };
        for (holder, rows) in updated {
            let details = edit_details(holder, &kinds(&rows));
            let edits = TabEdits {
                moved: std::mem::take(&mut moved),
                updated: rows.into_iter().map(|r| (r, Detach::No)).collect(),
                clears_marks: self.clears,
                ..TabEdits::default()
            };
            change.edit_tabs(UPDATE_TABS_ACTION, details, edits);
        }
        let mut deleted = BTreeMap::<u32, Vec<TabRow>>::new();
        let groups: Vec<TabId> = self.deleted.keys().copied().collect();
        for row in self.deleted.into_values() {
            // An option goes with its group.
            if !row.parent_tab_id.is_some_and(|id| groups.contains(&id)) {
                deleted.entry(row.recipient_id).or_default().push(row);
            }
        }
        for (holder, rows) in deleted {
            let details = edit_details(holder, &kinds(&rows));
            let edits = TabEdits {
                deleted: rows.iter().map(|r| r.tab_id).collect(),
                clears_marks: true,
                ..TabEdits::default()
            };
            change.edit_tabs(DELETE_TABS_ACTION, details, edits);
        }
    }
}
