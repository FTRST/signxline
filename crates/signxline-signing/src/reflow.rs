//! A document's reflowed view (Plan 2.4, spec §6): the tree of its resolved
//! document, fetched when the signer opens the document.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State as Shared};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use signxline_api::html_intake::{LaidSpot, ReadReflow, stored_reflow};
use signxline_api::write::Fresh;
use signxline_core::fields::PlacedField;
use signxline_core::tabs::TabType;
use signxline_store::{RecipientRow, ReflowSettings, TabKind, TabRow};
use signxline_templates::SpotKind;

use crate::content::{readable, visible_content};
use crate::{Signer, SigningError as Error, SigningState};

#[derive(Deserialize)]
pub(crate) struct Doc {
    doc: u32,
}

fn not_found() -> Error {
    Error::Fault(StatusCode::NOT_FOUND)
}

/// The settings of a document's reflow as the signing app reads them.
pub(crate) fn settings(s: &ReflowSettings) -> Value {
    json!({
        "maxScreenWidth": s.max_screen_width,
        "toggle": s.toggle.unwrap_or(true),
        "headerLabel": s.header_label,
    })
}

/// `GET /signing/api/sessions/{id}/documents/{doc}/reflow`. A document the
/// signer can't see, one without a reflow and one whose fields no longer
/// match the layout's spots all answer 404: the app shows the pages.
pub(crate) async fn reflow(
    Shared(state): Shared<Arc<SigningState>>,
    s: Signer,
    Path(p): Path<Doc>,
) -> Result<Json<Value>, Error> {
    readable(&s)?;
    let visible = visible_content(&s.fresh, s.writer.signer().ok_or(Error::SessionOver)?)?;
    visible.require_visible(p.doc)?;
    let row = visible
        .documents
        .iter()
        .find(|d| d.document_id == p.doc)
        .ok_or_else(not_found)?;
    let Some(reflow) = &row.reflow else {
        return Err(not_found());
    };
    let read = stored(&state, &s, p.doc).await?;
    let Some(blocks) = tree(&s.fresh, &s.recipient, &visible.fields, p.doc, &read) else {
        tracing::info!(document = p.doc, "the fields moved from the reflow's spots");
        return Err(not_found());
    };
    let mut answer = settings(&reflow.settings);
    answer["blocks"] = blocks;
    // The text is read out in its own language, which can differ from the page's.
    answer["language"] = json!(read.filled.language);
    Ok(Json(json!({ "reflow": answer })))
}

/// The resolved document stored for document `doc` of the signer's
/// envelope; 404 when there is none.
async fn stored(state: &SigningState, s: &Signer, doc: u32) -> Result<ReadReflow, Error> {
    let fault = |e| {
        tracing::error!(error = %e, "reading a reflowed document");
        Error::Fault(StatusCode::INTERNAL_SERVER_ERROR)
    };
    let envelope = &s.fresh.envelope;
    let mut tx = crate::session::member_tx(state, &s.writer).await?;
    let stored = tx
        .document_reflow(
            envelope.account_id,
            &s.writer.viewer(),
            envelope.id,
            doc,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(fault)?;
    tx.rollback().await.map_err(fault)?;
    let Some(stored) = stored else {
        return Err(not_found());
    };
    Ok(stored_reflow(&stored.document)?)
}

#[derive(Deserialize)]
pub(crate) struct Picture {
    doc: u32,
    n: usize,
}

/// `GET /signing/api/sessions/{id}/documents/{doc}/reflow/images/{n}`
/// (#116, spec §3.3): picture `n` of the reflowed tree (its `ref`), with the
/// same access as the tree. The bytes are the ones the render worker wrote
/// again, never the sender's, under a fixed content type.
pub(crate) async fn picture(
    Shared(state): Shared<Arc<SigningState>>,
    s: Signer,
    Path(p): Path<Picture>,
) -> Result<Response, Error> {
    readable(&s)?;
    let visible = visible_content(&s.fresh, s.writer.signer().ok_or(Error::SessionOver)?)?;
    visible.require_visible(p.doc)?;
    let row = visible
        .documents
        .iter()
        .find(|d| d.document_id == p.doc)
        .ok_or_else(not_found)?;
    if row.reflow.is_none() {
        return Err(not_found());
    }
    let read = stored(&state, &s, p.doc).await?;
    let figure = *read.filled.pictures().get(p.n).ok_or_else(not_found)?;
    let Some(bytes) = figure.bytes() else {
        tracing::error!(document = p.doc, "a stored picture is not base64");
        return Err(Error::Fault(StatusCode::INTERNAL_SERVER_ERROR));
    };
    let headers = [
        (header::CONTENT_TYPE, figure.format.content_type()),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CONTENT_DISPOSITION, "inline"),
        (header::CACHE_CONTROL, "private, no-store"),
    ];
    Ok((headers, bytes).into_response())
}

fn same_place(tab: &TabRow, spot: &LaidSpot) -> bool {
    tab.position.is_some_and(|p| {
        p.page == spot.page
            && p.x == i64::from(spot.x)
            && p.y == i64::from(spot.y)
            && p.width == spot.width
            && p.height == spot.height
    })
}

/// The tree of document `doc` for `me`: each spot of `me` becomes the field
/// `fields` has for its tab, another recipient's spot `{"other": <kind>}`
/// with the template format's kind name. `None`
/// when a spot has no tab in its place, or one of `me`'s fields on the
/// document is not at a spot: the signer would miss it, so the pages show.
pub(crate) fn tree(
    f: &Fresh,
    me: &RecipientRow,
    fields: &[PlacedField],
    doc: u32,
    read: &ReadReflow,
) -> Option<Value> {
    let spots: BTreeMap<&str, &LaidSpot> = read.spots.iter().map(|s| (s.id.as_str(), s)).collect();
    let shown = RefCell::new(BTreeSet::new());
    let blocks = signxline_templates::reflow_tree(&read.filled, |spot| {
        // A spot without a place is one a template's copy dropped: its
        // role was left out, so no one fills it (spec §7).
        let Some(laid) = spots.get(spot.id.as_str()) else {
            return Some(json!({ "text": "" }));
        };
        let holder: u32 = laid.recipient_id.parse().ok()?;
        if holder != me.recipient_id {
            // The session holds only the signer's own tabs, so another
            // recipient's spot says what it is and nothing of theirs.
            return Some(json!({ "other": spot.kind.name() }));
        }
        // A radio is one choice of its group's field (#116): the radio row
        // in its place, whose group's name is the spot's label.
        if spot.kind == SpotKind::Radio {
            let radio = f.tabs.iter().find(|t| {
                t.document_id == Some(doc)
                    && t.recipient_id == holder
                    && t.tab_type == TabKind::Radio
                    && same_place(t, laid)
                    && t.parent_tab_id.is_some_and(|group| {
                        f.tabs.iter().any(|g| {
                            g.tab_id == group
                                && g.recipient_id == holder
                                && g.props.group_name == laid.tab_label
                                && g.tab_type == TabKind::Tab(TabType::RadioGroup)
                        })
                    })
            })?;
            let group = radio.parent_tab_id?;
            let field = fields.iter().find(|p| p.field.id == group.0)?;
            let option = radio.tab_id.to_string();
            field
                .places
                .iter()
                .any(|p| p.option.as_deref() == Some(option.as_str()))
                .then_some(())?;
            shown.borrow_mut().insert(field.field.id);
            return Some(json!({ "field": field.field.id, "option": option }));
        }
        let tab = f.tabs.iter().find(|t| {
            t.document_id == Some(doc)
                && t.recipient_id == holder
                && t.label == laid.tab_label
                && t.parent_tab_id.is_none()
                && matches!(t.tab_type, TabKind::Tab(_))
                && same_place(t, laid)
        })?;
        let field = fields.iter().find(|p| p.field.id == tab.tab_id.0)?;
        shown.borrow_mut().insert(field.field.id);
        Some(json!({ "field": field.field.id }))
    })?;
    let shown = shown.into_inner();
    let missed = fields
        .iter()
        .filter(|p| p.places.iter().any(|x| x.document == doc))
        .any(|p| !shown.contains(&p.field.id));
    (!missed).then_some(blocks)
}
