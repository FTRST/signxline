//! Validate against the same projection the browser sees.
use crate::{
    Signer, SigningError as Error, SigningState, content::visible_content, session::fault,
    state::Step,
};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;
use signxline_api::write::Fresh;
use signxline_core::fields::{self, Field, FieldKind, Value};
use signxline_store::{Save, SessionGrant};
use std::sync::Arc;
use uuid::Uuid;

pub(crate) fn fields_of(f: &Fresh, grant: SessionGrant) -> Result<([u8; 32], Vec<Field>), Error> {
    let visible = visible_content(f, grant)?;
    Ok((
        fields::content_revision(&visible.hashes, &visible.fields),
        visible.fields.into_iter().map(|p| p.field).collect(),
    ))
}

pub(crate) fn validate(f: &Fresh, field: &Field, value: &Value) -> Result<(), Error> {
    fields::check(field, value).map_err(|_| Error::InvalidValue)?;
    if let Value::Adopted(id) = value
        && !f
            .adopted
            .iter()
            .any(|a| a.id == *id && a.initials == (field.kind == FieldKind::InitialHere))
    {
        return Err(Error::InvalidValue);
    }
    Ok(())
}
#[derive(Deserialize)]
pub(crate) struct FieldPath {
    field: Uuid,
}
#[derive(Deserialize)]
pub(crate) struct SaveBody {
    seq: u64,
    value: serde_json::Value,
}

pub(crate) async fn save(
    State(state): State<Arc<SigningState>>,
    headers: axum::http::HeaderMap,
    s: Signer,
    Path(path): Path<FieldPath>,
    body: Result<Json<SaveBody>, JsonRejection>,
) -> Result<Response, Error> {
    if s.step != Step::Fields {
        return Err(Error::WrongStep);
    }
    let Json(body) = body.map_err(|_| Error::InvalidValue)?;
    let (_, fields) = fields_of(&s.fresh, s.writer.signer().ok_or(Error::SessionOver)?)?;
    let invalid = || Error::InvalidFields(vec![path.field]);
    let field = fields
        .iter()
        .find(|f| f.id == path.field && !f.locked)
        .ok_or_else(invalid)?;
    if !(1..=9_007_199_254_740_991).contains(&body.seq) {
        return Err(Error::InvalidValue);
    }
    let value = (!body.value.is_null()).then_some(body.value);
    if let Some(v) = &value {
        validate(
            &s.fresh,
            field,
            &serde_json::from_value(v.clone()).map_err(|_| invalid())?,
        )
        .map_err(|_| invalid())?;
    }
    let grant = s.writer.signer().ok_or(Error::SessionOver)?;
    let mut tx = state.api.store.begin().await.map_err(fault)?;
    tx = match signxline_api::timers::require_live(tx, &state.api, &grant.at).await {
        Ok(tx) => tx,
        Err(signxline_api::write::WriteError::SessionOver) => {
            return crate::session::after_refusal(&state, s.writer, &headers).await;
        }
        Err(e) => return Err(e.into()),
    };
    let now = state.api.oauth.clock.now();
    let result = tx
        .put_signing_value(
            &grant,
            state.api.session_idle,
            now,
            path.field,
            body.seq,
            value.as_ref(),
        )
        .await
        .map_err(fault)?;
    // A concurrent adoption may have evicted the picture between the
    // initial read and put_signing_value taking the envelope lock.
    if matches!(result, Save::Saved)
        && let Some(image) = value.as_ref().and_then(|v| v.get("adopted"))
        && !tx
            .adopted_signatures(&grant.at)
            .await
            .map_err(fault)?
            .iter()
            .any(|a| json!(a.id) == *image)
    {
        tx.rollback().await.map_err(fault)?;
        return Err(invalid());
    }
    tx.commit().await.map_err(fault)?;
    match result {
        Save::Saved => Ok(StatusCode::NO_CONTENT.into_response()),
        Save::Behind { seq } => Ok((
            StatusCode::CONFLICT,
            Json(json!({"error":"behind","seq":seq})),
        )
            .into_response()),
        Save::Refused => crate::session::after_refusal(&state, s.writer, &headers).await,
    }
}
