//! An adoption belongs to one recipient. Replacing it creates another ID.
use crate::{Signer, SigningError as Error, SigningState, session::fault, state::Step};
use axum::{
    Json,
    body::{Body, to_bytes},
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;
use signxline_api::{
    ApiError,
    render::{Call, RenderKind, RenderRequest, Reply, Slot},
};
use signxline_store::{AdoptedSignatureRow, Checked};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Deserialize)]
pub(crate) struct Image {
    image: String,
}
#[derive(Deserialize)]
pub(crate) struct Method {
    method: String,
    font: Option<String>,
}

const PNG: &str = "image/png";

// PNG chunk CRC-32, over the type and payload (PNG specification §5.5).
// This lets the parent reject damaged frames without running a decoder.
fn crc(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut v = i as u32;
            let mut bits = 8;
            while bits > 0 {
                v = if v & 1 == 0 {
                    v >> 1
                } else {
                    (v >> 1) ^ 0xedb88320
                };
                bits -= 1;
            }
            t[i] = v;
            i += 1;
        }
        t
    };
    !bytes
        .iter()
        .fold(!0u32, |v, b| (v >> 8) ^ TABLE[usize::from(v as u8 ^ b)])
}

// Check the framing and dimensions without inflating any pixels. The worker
// emits only the header, image data and end, never animation or metadata.
fn size(mut bytes: &[u8], output: bool) -> Option<(u32, u32)> {
    bytes = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let mut dimensions = None;
    let mut data = false;
    loop {
        let number = |s: &[u8]| Some(u32::from_be_bytes(s.get(..4)?.try_into().ok()?));
        let n = number(bytes)? as usize;
        let kind = bytes.get(4..8)?;
        let payload = bytes.get(8..8usize.checked_add(n)?)?;
        if crc(&bytes[4..8 + n]) != number(&bytes[8 + n..])? {
            return None;
        }
        bytes = bytes.get(12usize.checked_add(n)?..)?;
        match kind {
            b"IHDR" if dimensions.is_none() && n == 13 => {
                if output
                    && (!matches!(payload[8], 8 | 16)
                        || !matches!(payload[9], 0 | 2 | 4 | 6)
                        || payload[10..] != [0, 0, 0])
                {
                    return None;
                }
                let w = number(payload)?;
                let h = number(&payload[4..])?;
                if !(1..=1600).contains(&w) || !(1..=600).contains(&h) {
                    return None;
                }
                dimensions = Some((w, h));
            }
            b"IHDR" | b"acTL" | b"fcTL" | b"fdAT" => return None,
            _ if dimensions.is_none() => return None,
            b"IDAT" => data |= n > 0,
            b"IEND" => {
                return (n == 0 && data && bytes.is_empty())
                    .then_some(dimensions)
                    .flatten();
            }
            _ if output => return None,
            _ => {}
        }
    }
}

pub(crate) async fn adopt(
    State(state): State<Arc<SigningState>>,
    headers: axum::http::HeaderMap,
    s: Signer,
    Path(path): Path<Image>,
    Query(method): Query<Method>,
    body: Body,
) -> Result<Response, Error> {
    if s.step != Step::Fields {
        return Err(Error::WrongStep);
    }
    let initials = match path.image.as_str() {
        "signature" => false,
        "initials" => true,
        _ => return Err(Error::InvalidValue),
    };
    if !matches!(method.method.as_str(), "typed" | "drawn" | "uploaded")
        || method
            .font
            .as_ref()
            .is_some_and(|f| f.is_empty() || f.len() > 128 || f.contains(char::is_control))
    {
        return Err(Error::InvalidValue);
    }
    let document = to_bytes(body, 1024 * 1024)
        .await
        .map_err(|_| Error::BadImage)?;
    let dimensions = size(&document, false).ok_or(Error::BadImage)?;
    let result = state
        .api
        .renderer
        .run(RenderRequest {
            kind: RenderKind::Image,
            slot: Slot::Image,
            document,
            page_sizes: None,
            calls: vec![Call::Signature],
            window_budget: None,
        })
        .await
        .map_err(|e| match e.failure {
            signxline_api::render::RenderFailure::Busy => Error::Busy,
            signxline_api::render::RenderFailure::Unavailable => {
                Error::Fault(StatusCode::INTERNAL_SERVER_ERROR)
            }
            _ => Error::BadImage,
        })?;
    let [Reply::Rewritten(bytes)] = result.replies.as_slice() else {
        return Err(Error::BadImage);
    };
    if result.error.is_some() || result.window_ended || size(bytes, true) != Some(dimensions) {
        return Err(Error::BadImage);
    }
    let grant = s.writer.signer().ok_or(Error::SessionOver)?;
    let meta = state
        .api
        .blobs
        .put(s.writer.account(), PNG, bytes)
        .await
        .map_err(|e| ApiError::internal("signature", &e))?;
    let id = Uuid::new_v4();
    let prepared = async {
        let mut tx = state.api.store.begin().await.map_err(fault)?;
        tx = signxline_api::timers::require_live(tx, &state.api, &grant.at).await?;
        if grant.member.is_some() {
            tx.granted_session(&grant, state.api.session_idle, state.api.oauth.clock.now())
                .await
                .map_err(fault)?
                .ok_or(Error::SessionOver)?;
        }
        tx.insert_blob_meta(&meta).await.map_err(fault)?;
        let now = state.api.oauth.clock.now();
        let row = AdoptedSignatureRow {
            id,
            guid: grant.at.guid,
            initials,
            method: method.method,
            font: method.font,
            blob: meta.id,
            sha256: meta.sha256,
            created_at: now,
        };
        if tx
            .insert_adopted_signature(&grant, state.api.session_idle, now, &row)
            .await
            .map_err(fault)?
            != Checked::Done
        {
            return Err(Error::SessionOver);
        }
        // Insertion holds the envelope lock. Re-read drafts here so a concurrent
        // save cannot lose the picture it just referenced.
        let rows = tx.adopted_signatures(&grant.at).await.map_err(fault)?;
        let mut older = rows
            .iter()
            .filter(|a| a.initials == initials && a.id != id)
            .collect::<Vec<_>>();
        let mut removed = Vec::new();
        if older.len() >= 20 {
            let saved = tx.saved_answers(&grant.at).await.map_err(fault)?;
            older.retain(|a| {
                !saved
                    .iter()
                    .any(|(_, _, v)| v.as_ref().is_some_and(|v| v["adopted"] == json!(a.id)))
            });
            let count = rows.iter().filter(|a| a.initials == initials).count() - 20;
            if older.len() < count {
                return Err(Error::Conflict);
            }
            for old in older.into_iter().rev().take(count) {
                let old_meta = tx
                    .get_blob_meta(grant.at.account, old.blob)
                    .await
                    .map_err(fault)?
                    .ok_or(Error::Fault(StatusCode::INTERNAL_SERVER_ERROR))?;
                if tx
                    .remove_adoption(&grant, state.api.session_idle, now, old)
                    .await
                    .map_err(fault)?
                    != Checked::Done
                {
                    return Err(Error::SessionOver);
                }
                if tx
                    .get_blob_meta(grant.at.account, old.blob)
                    .await
                    .map_err(fault)?
                    .is_none()
                {
                    removed.push(old_meta);
                }
            }
        }
        Ok((tx, removed))
    }
    .await;
    match prepared {
        Err(e) => {
            let _ = state.api.blobs.delete(&meta).await;
            if e == Error::SessionOver {
                return crate::session::after_refusal(&state, s.writer, &headers).await;
            }
            Err(e)
        }
        Ok((tx, removed)) => {
            // An error at commit may still mean that the image is referenced.
            tx.commit().await.map_err(fault)?;
            for old in removed {
                if state.api.blobs.delete(&old).await.is_err() {
                    tracing::warn!("could not delete expired adoption blob");
                }
            }
            Ok((StatusCode::CREATED, Json(json!({"id":id}))).into_response())
        }
    }
}

pub(crate) async fn read(
    State(state): State<Arc<SigningState>>,
    s: Signer,
    Path(path): Path<Image>,
) -> Result<Response, Error> {
    if !matches!(s.step, Step::Fields | Step::ReadOnly) {
        return Err(Error::WrongStep);
    }
    let visible =
        crate::content::visible_content(&s.fresh, s.writer.signer().ok_or(Error::SessionOver)?)?;
    let missing = || Error::Fault(StatusCode::NOT_FOUND);
    let a = s
        .fresh
        .adopted
        .iter()
        .find(|a| a.id.to_string() == path.image)
        .ok_or_else(missing)?;
    let used = visible.fields.iter().any(|p| {
        matches!(p.field.initial, Some(signxline_core::fields::Value::Adopted(id)) if id == a.id)
    });
    if visible.documents.is_empty() || (s.recipient.signed_hash.is_some() && !used) {
        return Err(missing());
    }
    let account = s.writer.account();
    let mut tx = state.api.store.begin().await.map_err(fault)?;
    let grant = s.writer.signer().ok_or(Error::SessionOver)?;
    tx = signxline_api::timers::require_live(tx, &state.api, &grant.at).await?;
    tx.granted_session(&grant, state.api.session_idle, state.api.oauth.clock.now())
        .await
        .map_err(fault)?
        .ok_or(Error::SessionOver)?;
    // Visibility and the signed fields came from this version. Somebody else's
    // change isn't the end of this session: the page can ask again.
    if tx
        .get_envelope(
            account.id,
            grant.at.envelope,
            &s.writer.viewer(),
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(fault)?
        .is_none_or(|row| row.version != s.fresh.envelope.version)
    {
        return Err(Error::Busy);
    }
    if !tx
        .adopted_signatures(&grant.at)
        .await
        .map_err(fault)?
        .iter()
        .any(|row| row.id == a.id && row.blob == a.blob && row.sha256 == a.sha256)
    {
        return Err(missing());
    }
    let meta = tx
        .get_blob_meta(account.id, a.blob)
        .await
        .map_err(fault)?
        .filter(|m| m.sha256 == a.sha256)
        .ok_or(Error::BadImage)?;
    tx.rollback().await.map_err(fault)?;
    let bytes = state
        .api
        .blobs
        .get(account, &meta)
        .await
        .map_err(|e| ApiError::internal("signature", &e))?;
    Ok(([(header::CONTENT_TYPE, PNG)], bytes).into_response())
}
