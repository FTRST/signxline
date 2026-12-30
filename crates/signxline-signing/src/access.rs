//! `POST /signing/api/sessions/{id}/access-code`.

use std::sync::Arc;

use axum::Json;
use axum::extract::State as Shared;
use axum::extract::rejection::JsonRejection;
use serde::Deserialize;
use signxline_api::entry::{CodeEntry, enter_code};
use signxline_core::Secret;
use signxline_oauth::limits::{Kind, peer_key};

use crate::error::SigningError;
use crate::routes::Peer;
use crate::session::Visit;
use crate::state::{SigningState, State, Step};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Code {
    pub(crate) code: Secret,
}

/// The limit per address comes on top of the lock, which counts per recipient:
/// it is in one process only and stops nobody who has many addresses.
pub(crate) async fn access_code(
    Shared(state): Shared<Arc<SigningState>>,
    Peer(peer): Peer,
    headers: axum::http::HeaderMap,
    visit: Visit,
    body: Result<Json<Code>, JsonRejection>,
) -> Result<Json<State>, SigningError> {
    let Ok(Json(body)) = body else {
        return Err(SigningError::InvalidValue);
    };
    if visit.needs_phone() || visit.is_host() {
        return Err(SigningError::WrongStep);
    }
    let writer = visit.writer;
    let entry = check(&state, peer, writer.clone(), body).await?;
    let writer = if entry == CodeEntry::Right
        && let Some(g) = writer.signer()
        && g.member.is_some()
    {
        signxline_api::entry::resume(&state.api, g.session, g.secret_hash).await?
    } else {
        writer
    };
    let now = Visit::of(&state, writer, &headers)
        .await?
        .state(&state)
        .await?;
    // The one that locks is told of the lock, not of the wrong code.
    if entry == CodeEntry::Wrong && now.step == Step::AccessCode {
        return Err(SigningError::WrongCode);
    }
    Ok(Json(now))
}

/// Signing and downloads consume the same IP allowance and recipient attempts.
pub(crate) async fn check(
    state: &SigningState,
    peer: Option<std::net::SocketAddr>,
    writer: signxline_api::write::Writer,
    Code { code }: Code,
) -> Result<CodeEntry, SigningError> {
    let oauth = &state.api.oauth;
    // Without an address, everyone shares a bucket.
    let key = peer.map(peer_key).unwrap_or_default();
    let limit = oauth.limits.access_code_per_minute;
    oauth
        .limiter
        .check(Kind::AccessCodeIp, &key, limit, oauth.clock.now())
        .map_err(SigningError::TooManyRequests)?;
    let client_ip = peer.map(|peer| peer.ip().to_string());
    Ok(enter_code(state.api.clone(), writer, client_ip, code).await?)
}

use signxline_api::entry::phone::{self, Choice, Request};
pub(crate) async fn phone(
    Shared(s): Shared<Arc<SigningState>>,
    Peer(peer): Peer,
    h: axum::http::HeaderMap,
    v: Visit,
    body: Result<Json<Choice>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<State>, SigningError> {
    let Ok(Json(body)) = body else {
        return Err(SigningError::InvalidValue);
    };
    challenge(
        &s,
        h,
        peer.map(|p| p.ip().to_string()),
        v,
        Request::Send(body),
    )
    .await
}
pub(crate) async fn phone_code(
    Shared(s): Shared<Arc<SigningState>>,
    Peer(peer): Peer,
    h: axum::http::HeaderMap,
    v: Visit,
    body: Result<Json<Code>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<State>, SigningError> {
    let Ok(Json(body)) = body else {
        return Err(SigningError::InvalidValue);
    };
    challenge(
        &s,
        h,
        peer.map(|p| p.ip().to_string()),
        v,
        Request::Check(body.code),
    )
    .await
}
async fn challenge(
    s: &SigningState,
    h: axum::http::HeaderMap,
    ip: Option<String>,
    v: Visit,
    request: Request,
) -> Result<Json<State>, SigningError> {
    if !v.needs_phone() {
        return Err(SigningError::WrongStep);
    }
    let result = phone::enter(&s.api, &v.writer, None, request, ip).await?;
    let page = Visit::of(s, v.writer, &h).await?.state(s).await?;
    if result == CodeEntry::Wrong && page.step == Step::PhoneCode {
        return Err(SigningError::WrongCode);
    }
    Ok(Json(page))
}
