use super::*;
use crate::{
    envelopes::Gathered,
    tabs::{
        EnvelopeTabs, ParsedTabs, PlacedTabs, TabItem, TabWrites, UPDATE_TABS_ACTION, edit_details,
        edit_one, plan,
    },
    write::{Change, Held, TabEdits, page_boxes},
};
use serde::Deserialize;
use signxline_core::{
    TabId,
    envelope::RecipientKind,
    geometry::PageBox,
    tabs::{RadioInput, SizeRule, TabInput, TabType, default_size},
};
use signxline_store::{Detach, TabKind, TabOrigin, TabRow};
use std::collections::BTreeMap;

/// The size of a signature that isn't scaled.
const FULL: (u32, u32) = (140, 40);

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
    /// `ordinary`, `anchor` or `imported`. Only the first can change here.
    source: &'static str,
    /// The text that an `anchor` one was placed at.
    #[serde(skip_serializing_if = "Option::is_none")]
    query: Option<String>,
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

fn addable() -> impl Iterator<Item = TabType> {
    // Those need their options first.
    let later = |t: &TabType| !matches!(t, TabType::RadioGroup | TabType::List);
    TabType::ALL.into_iter().filter(later)
}

pub(super) fn field_types() -> Vec<FieldType> {
    let one = |t: TabType| {
        let (width, height) = default_size(t, None, None, (None, None))?;
        Some(FieldType {
            r#type: t.type_name(),
            width,
            height,
            scaled: t.size_rule() == SizeRule::ScaleOnly,
        })
    };
    addable().filter_map(one).collect()
}

/// The placed fields in reading order.
pub(super) fn fields(gathered: &Gathered) -> Vec<FieldInfo> {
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
        let info = FieldInfo {
            id: tab.tab_id.to_string(),
            r#type: kind(tab.tab_type),
            owner_id: tab.recipient_id.to_string(),
            label: group.unwrap_or(tab).label.clone(),
            document_id: document.to_string(),
            page: at.page,
            r#box: Box {
                x: at.x,
                y: at.y,
                width: at.width,
                height: at.height,
            },
            source,
            query,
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

/// Adds and moves fields, one after the other, or refuses them all. Only
/// ordinary ones move, and only onto pages that are known.
pub(super) fn place(
    gathered: &Gathered,
    edits: Vec<PlaceInput>,
    change: &mut Change<()>,
) -> Result<(), ApiError> {
    if edits.is_empty() {
        return Ok(());
    }
    let fresh = &gathered.fresh;
    let decided = crate::workflow::conditional(&fresh.steps)?.is_some();
    let documents: Vec<u32> = fresh.documents.iter().map(|d| d.document_id).collect();
    let pages = gathered.pages.iter();
    let pages = pages.filter(|(_, rows)| !rows.is_empty());
    let mut held = Held {
        tabs: gathered.tabs.clone(),
        sources: gathered.sources.clone(),
        pages: pages.map(|(id, rows)| (*id, page_boxes(rows))).collect(),
    };
    let mut added = BTreeMap::<u32, TabWrites>::new();
    let mut updated = BTreeMap::<TabId, TabRow>::new();
    let mut moved = Vec::new();
    let mut clears = false;
    for edit in edits {
        let owner = crate::recipients::checked_id(&edit.owner_id)?;
        let signer = fresh
            .recipients
            .iter()
            .any(|r| r.recipient_id == owner && r.kind == RecipientKind::Signer);
        let document = crate::recipients::checked_id(&edit.document_id)?;
        let page = held.pages.get(&document).ok_or_else(invalid)?;
        let page = *page
            .iter()
            .find(|p| p.number == edit.page)
            .ok_or_else(invalid)?;
        if !signer {
            return Err(invalid());
        }
        let rows = match &edit.id {
            None => {
                let t = addable().find(|t| t.type_name() == edit.r#type);
                let t = t.ok_or_else(invalid)?;
                let mut input = edit.input(None);
                // The default height stays one: such a text is on one line.
                let usual = default_size(t, None, None, (None, None));
                let usual = usual.ok_or(ApiError::Internal)?;
                size(t, edit.r#box, Some((0, usual.1)), &mut input);
                let env = EnvelopeTabs {
                    envelope_id: fresh.envelope.id,
                    draft: true,
                    documents: documents.clone(),
                    pages: &held.pages,
                    tabs: &held.tabs,
                    sources: &held.sources,
                };
                let parsed = ParsedTabs {
                    items: vec![TabItem::one(t, input)],
                    tooltip: false,
                };
                let writes = plan(&env, &TabWrites::default(), owner, &parsed, false)?;
                let rows = writes.tabs.clone();
                added.entry(owner).or_default().extend(writes);
                rows
            }
            Some(id) => {
                let old = held.tabs.iter_mut();
                let mut old = old.filter(|t| t.tab_id.to_string() == *id);
                let old = old.next().ok_or_else(invalid)?;
                let id = old.tab_id;
                if kind(old.tab_type) != edit.r#type || old.position.is_none() {
                    return Err(invalid());
                }
                if old.origin != TabOrigin::Fixed {
                    return Err(ApiError::EnvelopeInvalidStatus);
                }
                if old.recipient_id != owner {
                    // A radio stays with its group, and a rule reads the
                    // answer of the person it names.
                    if old.tab_type == TabKind::Radio {
                        return Err(invalid());
                    }
                    if decided {
                        return Err(ApiError::EnvelopeInvalidStatus);
                    }
                    old.recipient_id = owner;
                    moved.push((id, owner));
                    clears = true;
                }
                let old = old.clone();
                let stored = old.position.map(|p| (p.width, p.height));
                let item = match old.tab_type {
                    TabKind::Tab(t) => {
                        let mut input = edit.input(Some(id));
                        size(t, edit.r#box, stored, &mut input);
                        TabItem::one(t, input)
                    }
                    TabKind::Radio => {
                        // Its group keeps to one document, and it to its size.
                        let same = old.document_id == Some(document);
                        if !same || stored != Some((edit.r#box.width, edit.r#box.height)) {
                            return Err(invalid());
                        }
                        let mut groups = held.tabs.iter();
                        let group = groups.find(|t| Some(t.tab_id) == old.parent_tab_id);
                        let group = group.ok_or(ApiError::Internal)?;
                        let radio = edit.input(Some(id));
                        TabItem::one(
                            TabType::RadioGroup,
                            TabInput {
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
                            },
                        )
                    }
                };
                let (rows, cleared) = edit_one(fresh, &held, owner, &item)?;
                clears |= cleared;
                updated.extend(rows.iter().map(|row| (row.tab_id, row.clone())));
                rows
            }
        };
        for row in rows {
            let at = row.position.ok_or(ApiError::Internal)?;
            let made = Box {
                x: at.x,
                y: at.y,
                width: at.width,
                height: at.height,
            };
            // The size may follow a rule of its type, so the result counts.
            if !fits(edit.r#box, &page) || !fits(made, &page) {
                return Err(invalid());
            }
            match held.tabs.iter_mut().find(|t| t.tab_id == row.tab_id) {
                Some(old) => *old = row,
                None => held.tabs.push(row),
            }
        }
    }
    for (holder, writes) in added {
        change.add_placed(holder, PlacedTabs::of(writes));
    }
    let mut holders = BTreeMap::<u32, Vec<TabRow>>::new();
    for row in updated.into_values() {
        holders.entry(row.recipient_id).or_default().push(row);
    }
    for (holder, rows) in holders {
        let kinds: Vec<_> = rows.iter().map(|r| (r.tab_id, r.tab_type)).collect();
        let edits = TabEdits {
            moved: std::mem::take(&mut moved),
            updated: rows.into_iter().map(|r| (r, Detach::No)).collect(),
            clears_marks: clears,
            ..TabEdits::default()
        };
        change.edit_tabs(UPDATE_TABS_ACTION, edit_details(holder, &kinds), edits);
    }
    Ok(())
}
