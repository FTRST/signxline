//! A guest signs in person on the device of a host (D-0256).
use crate::{
    error::SigningError,
    open::entered,
    routes::Peer,
    session::Visit,
    state::{SigningState, State},
};
use axum::{Json, extract::State as Shared, http::HeaderMap, response::Response};
use signxline_api::entry;
use std::sync::Arc;

/// `POST /signing/api/sessions/{id}/handoff`: the host has the guest before
/// them. The answer is that of a new session, which is the guest's.
pub(crate) async fn handoff(
    Shared(state): Shared<Arc<SigningState>>,
    Peer(peer): Peer,
    headers: HeaderMap,
    visit: Visit,
) -> Result<Response, SigningError> {
    if !visit.is_host_present() {
        return Err(SigningError::WrongStep);
    }
    let ip = peer.map(|p| p.ip().to_string());
    let opened = entry::hand_over(&state.api, &visit.writer, ip).await?;
    entered(&state, opened, &headers).await
}

/// `POST /signing/api/sessions/{id}/confirm`: the guest is the one named.
pub(crate) async fn confirm(
    Shared(state): Shared<Arc<SigningState>>,
    Peer(peer): Peer,
    headers: HeaderMap,
    visit: Visit,
) -> Result<Json<State>, SigningError> {
    if !visit.is_unnamed_guest() {
        return Err(SigningError::WrongStep);
    }
    let ip = peer.map(|p| p.ip().to_string());
    entry::confirm_guest(&state.api, &visit.writer, ip).await?;
    let now = Visit::of(&state, visit.writer, &headers).await?;
    Ok(Json(now.state(&state).await?))
}
