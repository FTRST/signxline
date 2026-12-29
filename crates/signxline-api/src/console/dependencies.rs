use super::*;
use crate::{
    envelopes::Gathered,
    tabs::{DELETE_TABS_ACTION, edit_details},
    write::{Change, TabEdits},
};
use signxline_core::TabId;
use signxline_store::{SourceState, TabKind, TabOrigin};
use std::collections::{BTreeMap, BTreeSet};

/// A field or rule that goes with a document. `protected` ones can't be deleted here,
/// so they keep their document.
#[derive(Serialize)]
pub(super) struct Dependency {
    pub parent: String,
    pub id: String,
    pub source: &'static str,
    pub protected: bool,
}

pub(super) fn dependencies(
    gathered: &Gathered,
    documents: &[preparation::DocumentInfo],
) -> Result<Vec<Dependency>, ApiError> {
    let fresh = &gathered.fresh;
    // A rule names the fields whose answers it reads.
    let decided = crate::workflow::conditional(&fresh.steps)?.is_some();
    let mut all = Vec::new();
    for tab in &gathered.tabs {
        let group = tab.parent_tab_id;
        let document = tab.document_id.or_else(|| {
            let parent = gathered.tabs.iter().find(|t| Some(t.tab_id) == group);
            parent.and_then(|t| t.document_id)
        });
        let (parent, source) = match tab.origin {
            TabOrigin::Fixed => (document, "ordinary"),
            TabOrigin::Anchor { .. } => (document, "anchor"),
            TabOrigin::Transform { document_id } => (Some(document_id), "imported"),
        };
        let Some(parent) = parent else {
            continue;
        };
        all.push(Dependency {
            parent: parent.to_string(),
            id: tab.tab_id.to_string(),
            source,
            protected: source != "ordinary" || decided,
        });
    }
    for doc in documents.iter().filter(|d| d.importing) {
        all.push(Dependency {
            parent: doc.id.clone(),
            id: "form".into(),
            source: "imported",
            protected: true,
        });
    }
    // Which documents have the text isn't known before the preparation.
    for row in &gathered.sources {
        if row.state == SourceState::Pending {
            all.extend(fresh.documents.iter().map(|d| Dependency {
                parent: d.document_id.to_string(),
                id: row.source_id.to_string(),
                source: "anchor",
                protected: true,
            }));
        }
    }
    // Who may see which document names them too.
    let workflow = fresh.workflow.as_ref();
    if workflow.is_some_and(|w| w.visibility_enabled) {
        all.extend(fresh.documents.iter().map(|d| Dependency {
            parent: d.document_id.to_string(),
            id: "visibility".into(),
            source: "visibility",
            protected: true,
        }));
    }
    Ok(all)
}

/// A document that goes or gets another content, and the fields that the
/// person agreed to delete with it.
pub(super) struct Destroyed {
    pub document: u32,
    pub delete: Vec<String>,
    pub replaced: bool,
}

/// Refuses the whole batch unless each destroyed document's fields are named
/// exactly, and none of them is protected. Deletes those of a replaced one;
/// a removed document takes its own along.
pub(super) async fn validate_dependencies<T>(
    ctx: &mut Context<'_>,
    gathered: &Gathered,
    destroyed: &[Destroyed],
    change: &mut Change<T>,
) -> Result<(), ApiError> {
    if destroyed.is_empty() {
        return Ok(());
    }
    let job = preparation::job(ctx.tx, &gathered.fresh.envelope).await?;
    let documents = preparation::preparation(ctx.state, gathered, job.as_deref());
    let all = dependencies(gathered, &documents)?;
    let mut seen = BTreeSet::new();
    for one in destroyed {
        if !seen.insert(one.document) {
            return Err(ApiError::InvalidRequestParameter);
        }
        let parent = one.document.to_string();
        let mut needed = BTreeSet::new();
        for d in all.iter().filter(|d| d.parent == parent) {
            if d.protected {
                return Err(ApiError::EnvelopeInvalidStatus);
            }
            needed.insert(d.id.as_str());
        }
        let named: BTreeSet<&str> = one.delete.iter().map(String::as_str).collect();
        if named != needed {
            return Err(ApiError::InvalidRequestParameter);
        }
        if !one.replaced || needed.is_empty() {
            continue;
        }
        // Radios go with their group.
        let whole = gathered.tabs.iter().filter(|t| {
            t.parent_tab_id.is_none() && needed.contains(t.tab_id.to_string().as_str())
        });
        let mut holders = BTreeMap::<u32, Vec<(TabId, TabKind)>>::new();
        for tab in whole {
            holders
                .entry(tab.recipient_id)
                .or_default()
                .push((tab.tab_id, tab.tab_type));
        }
        for (holder, tabs) in holders {
            let edits = TabEdits {
                deleted: tabs.iter().map(|(id, _)| *id).collect(),
                clears_marks: true,
                ..TabEdits::default()
            };
            change.edit_tabs(DELETE_TABS_ACTION, edit_details(holder, &tabs), edits);
        }
    }
    Ok(())
}
