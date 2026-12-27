//! Another application opens the console for the person who runs it: a ticket
//! in a link, used up once, becomes a visit with a cookie of its own.
use super::{
    policy::Entry,
    review::Action,
    settings::{Settings, Step, VisitKind},
    *,
};
use crate::views::{callback, is_return_url};
use aws_lc_rs::constant_time::verify_slices_are_equal;
use axum::{
    extract::Path,
    http::{HeaderValue, Method, header},
};
use serde::Deserialize;
use serde_json::Value;
use signxline_core::{IntegrationKeyId, envelope::EnvelopeStatus};
use signxline_oauth::random;
use signxline_store::{
    ConsoleAccess, ConsoleTicket, ConsoleVisit, VISIT_EXIT, VISIT_IDLE, VISIT_LIMIT,
};
use time::Duration;
use uuid::Uuid;

const TICKET_LIFETIME: Duration = Duration::minutes(10);

/// What the caller of the API asks for.
pub struct TicketInput<'a> {
    pub client: IntegrationKeyId,
    pub account: AccountId,
    pub kind: VisitKind,
    pub target: Option<EnvelopeId>,
    /// A JSON object.
    pub settings: &'a Value,
    pub return_url: Option<&'a str>,
}

/// A link that opens the console for `issuer`, once and within ten minutes.
pub async fn issue_visit(
    state: &ApiState,
    issuer: UserId,
    input: TicketInput<'_>,
) -> Result<String, ApiError> {
    let settings = settings::parse_settings(input.settings, input.kind)?;
    let whole = input.kind == VisitKind::Console;
    let returns = |url| is_return_url(url, state.oauth.dev_http);
    if !input.return_url.map_or(whole, returns) || (input.target.is_none() && !whole) {
        return Err(ApiError::InvalidRequestParameter);
    }
    let origin = state.oauth.issuer().ok_or(ApiError::Internal)?;
    let secret = random::token();
    let now = state.oauth.clock.now();
    let ticket = ConsoleTicket {
        issuer,
        client: input.client,
        account: input.account,
        kind: input.kind.name().into(),
        target: input.target,
        settings: text(&settings)?,
        return_url: input.return_url.map(str::to_owned),
        expires_at: now + TICKET_LIFETIME,
    };
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let client = tx.get_integration_key(input.client).await;
    if client.map_err(store_error)?.is_none_or(|k| k.disabled) {
        return Err(ApiError::UserAuthenticationFailed);
    }
    admit(&mut *tx, &ticket, input.kind).await?;
    tx.insert_console_ticket(random::hash(secret.expose()), &ticket)
        .await
        .map_err(store_error)?;
    let event = event(&ticket, input.kind, "issue", "success", now);
    tx.append_console_access(&event)
        .await
        .map_err(store_error)?;
    tx.commit().await.map_err(store_error)?;
    Ok(format!("{origin}/console/open/{}", secret.expose()))
}

/// Whether the issuer may do now what the ticket is for.
async fn admit(tx: &mut dyn Tx, ticket: &ConsoleTicket, kind: VisitKind) -> Result<(), ApiError> {
    let (account, user) = (ticket.account, ticket.issuer);
    if !tx.hold_member(account, user).await.map_err(store_error)? {
        return Err(ApiError::UserAuthenticationFailed);
    }
    let Some(target) = ticket.target else {
        return Ok(());
    };
    let memberships = tx.memberships_for_user(user).await.map_err(store_error)?;
    let viewer = crate::guard::viewer(user, account, &memberships);
    let row = tx.get_envelope(account, target, &viewer).await;
    let row = row
        .map_err(store_error)?
        .ok_or(ApiError::EnvelopeDoesNotExist)?;
    let fits = match kind {
        VisitKind::Console => true,
        VisitKind::Sender | VisitKind::Edit => {
            row.status == EnvelopeStatus::Created && row.folder != Folder::RecycleBin
        }
        VisitKind::Correct => row.status.is_open(),
    };
    fits.then_some(()).ok_or(ApiError::EnvelopeInvalidStatus)
}

/// `GET /console/open/{ticket}`. Whatever is wrong with the ticket, the
/// answer is the same.
pub(super) async fn open(
    State(state): State<Arc<ApiState>>,
    method: Method,
    Path(ticket): Path<String>,
) -> Result<Response, ApiError> {
    // A HEAD would use it up without anybody there.
    if method != Method::GET {
        return Ok(StatusCode::METHOD_NOT_ALLOWED.into_response());
    }
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let ticket = tx.take_console_ticket(random::hash(&ticket)).await;
    let Some(ticket) = ticket.map_err(store_error)? else {
        tx.rollback().await.map_err(store_error)?;
        return Ok(gone());
    };
    let kind: VisitKind = read(&ticket.kind)?;
    let settings: Settings =
        serde_json::from_str(&ticket.settings).map_err(|e| ApiError::internal("visit", &e))?;
    let secret = random::token();
    let hash = random::hash(secret.expose());
    let now = state.oauth.clock.now();
    let visit = ConsoleVisit {
        id: Uuid::new_v4(),
        secret_hash: hash,
        issuer: ticket.issuer,
        client: ticket.client,
        account: ticket.account,
        kind: ticket.kind.clone(),
        target: ticket.target,
        settings: ticket.settings.clone(),
        return_url: ticket.return_url.clone(),
        start_step: name(settings.start)?,
        current_step: name(settings.start)?,
        started_at: now,
        last_active_at: now,
    };
    tx.insert_console_visit(&visit).await.map_err(store_error)?;
    let held = tx.hold_console_visit(visit.id).await.map_err(store_error)?;
    let mut fits = held.is_some();
    if fits {
        fits = match admit(&mut *tx, &ticket, kind).await {
            Ok(()) => true,
            Err(
                ApiError::UserAuthenticationFailed
                | ApiError::EnvelopeDoesNotExist
                | ApiError::EnvelopeInvalidStatus,
            ) => false,
            Err(error) => return Err(error),
        };
    }
    // Waiting for the locks counts too.
    fits &= state.oauth.clock.now() < ticket.expires_at;
    if !fits {
        tx.end_console_visit(visit.id, hash)
            .await
            .map_err(store_error)?;
    }
    let outcome = if fits { "success" } else { "denied" };
    tx.append_console_access(&event(&ticket, kind, "open", outcome, now))
        .await
        .map_err(store_error)?;
    tx.commit().await.map_err(store_error)?;
    if !fits {
        return Ok(gone());
    }
    let to = HeaderValue::from_str(&format!("/console/visit/{}/", visit.id));
    let cookie = console::visit_cookie(visit.id, &secret).ok_or(ApiError::Internal)?;
    let mut answer = StatusCode::SEE_OTHER.into_response();
    let headers = answer.headers_mut();
    headers.insert(header::LOCATION, to.map_err(|_| ApiError::Internal)?);
    headers.insert(header::SET_COOKIE, cookie);
    Ok(answer)
}

fn gone() -> Response {
    const PAGE: &str = "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
        <meta name=\"viewport\" content=\"width=device-width\"><title>Link expired</title>\
        <h1>This link no longer works</h1>\
        <p>It opens once, within ten minutes. Go back to the application and open it again.</p>";
    (StatusCode::GONE, axum::response::Html(PAGE)).into_response()
}

pub(super) fn entry(visit: &ConsoleVisit) -> Result<Entry, ApiError> {
    Ok(Entry::Visit {
        client: visit.client,
        kind: read(&visit.kind)?,
        settings: serde_json::from_str(&visit.settings)
            .map_err(|e| ApiError::internal("visit", &e))?,
        step: read(&visit.current_step)?,
        target: visit.target,
    })
}

pub(super) fn ends_at(visit: &ConsoleVisit) -> OffsetDateTime {
    (visit.last_active_at + VISIT_IDLE).min(visit.started_at + VISIT_LIMIT)
}

/// Ends the visit of somebody who isn't let in any more, if it is theirs, and
/// returns it. Only one that ran out of time leaves a way back.
pub(super) async fn settle(
    state: &ApiState,
    id: Uuid,
    headers: &HeaderMap,
) -> Result<Option<ConsoleVisit>, ApiError> {
    let Some(hash) = credential(headers) else {
        return Ok(None);
    };
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let held = tx.hold_console_visit(id).await.map_err(store_error)?;
    let ended = match held {
        // Its issuer or client is refused, or it is gone.
        None => tx.end_console_visit(id, hash).await.map_err(store_error)?,
        Some(visit) if verify_slices_are_equal(&visit.secret_hash, &hash).is_err() => None,
        Some(visit) => {
            let member = tx.hold_member(visit.account, visit.issuer).await;
            let end = ends_at(&visit);
            if !member.map_err(store_error)? {
                tx.end_console_visit(id, hash).await.map_err(store_error)?
            } else if state.oauth.clock.now() < end {
                None
            } else {
                close(&mut *tx, id, headers, "sessionEnd", end).await?;
                tx.append_console_access(&ConsoleAccess {
                    owner: None,
                    client: Some(visit.client),
                    visit_kind: Some(entry(&visit)?.kind()),
                    envelope: visit.target,
                    affected_ids: vec![],
                    version: None,
                    request_id: None,
                    at: end,
                    kind: "sessionEnd",
                    outcome: "success",
                    actor: Some(visit.issuer),
                    account: Some(visit.account),
                })
                .await
                .map_err(store_error)?;
                Some(visit)
            }
        }
    };
    tx.commit().await.map_err(store_error)?;
    Ok(ended)
}

/// Ends the visit. All that is left of it is the way back, for five minutes
/// from `at`, for whoever has its cookie.
pub(super) async fn close(
    tx: &mut dyn Tx,
    id: Uuid,
    headers: &HeaderMap,
    event: &str,
    at: OffsetDateTime,
) -> Result<Exit, ApiError> {
    use ApiError::UserAuthenticationFailed as Denied;
    let hash = credential(headers).ok_or(Denied)?;
    let ended = tx.end_console_visit(id, hash).await.map_err(store_error)?;
    let visit = ended.ok_or(Denied)?;
    let redirect = match (visit.return_url, read(&visit.kind)?) {
        (None, _) => None,
        // An account's own link isn't told of what happened, and nobody is sent
        // there without asking.
        (Some(url), VisitKind::Console) => (event != "sessionEnd").then_some(url),
        (Some(url), _) => {
            let target = visit.target.filter(|_| ["send", "save"].contains(&event));
            Some(callback(
                &url,
                event,
                target.map(|id| id.to_string()).as_deref(),
            ))
        }
    };
    if let Some(to) = &redirect {
        tx.insert_console_exit(id, hash, at + VISIT_EXIT, to)
            .await
            .map_err(store_error)?;
    }
    Ok(Exit { redirect })
}

fn credential(headers: &HeaderMap) -> Option<[u8; 32]> {
    console::visit_credential(headers).map(|secret| random::hash(secret.expose()))
}

#[derive(Serialize)]
pub(super) struct Exit {
    #[serde(skip_serializing_if = "Option::is_none")]
    redirect: Option<String>,
}

/// `GET …/exit`: where the holder of a visit that has ended may go. Whoever
/// else asks, or asks too late, is told nothing.
pub(super) async fn exit(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Json<Exit>, ApiError> {
    let Ok(door) = policy::door(&uri) else {
        return Ok(Json(Exit { redirect: None }));
    };
    if let policy::Door::Visit(id) = door {
        settle(&state, id, &headers).await?;
    }
    way_back(&state, door, &headers).await.map(Json)
}

pub(super) async fn way_back(
    state: &ApiState,
    door: policy::Door,
    headers: &HeaderMap,
) -> Result<Exit, ApiError> {
    let (policy::Door::Visit(id), Some(hash)) = (door, credential(headers)) else {
        return Ok(Exit { redirect: None });
    };
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let found = tx.console_exit(id, hash, state.oauth.clock.now()).await;
    let redirect = found.map_err(store_error)?;
    tx.rollback().await.map_err(store_error)?;
    Ok(Exit { redirect })
}

/// What an action ends the visit with. A visit to the account goes on.
pub(super) fn result(entry: Entry, action: Action, resend: bool) -> Option<&'static str> {
    let Entry::Visit { kind, .. } = entry else {
        return None;
    };
    match action {
        _ if kind == VisitKind::Console => None,
        Action::Send => Some("send"),
        Action::Correct if resend => Some("send"),
        Action::Correct => Some("save"),
        Action::Move => Some("cancel"),
        Action::Restore | Action::Void | Action::Resend => None,
    }
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StepChange {
    direction: Direction,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Direction {
    Forward,
    Back,
    /// Stays, and says that somebody is still there.
    Activity,
}

pub(super) async fn step(
    ctx: &mut Context<'_>,
    change: StepChange,
) -> Result<session::Session, ApiError> {
    let denied = ApiError::UserLacksPermissions;
    policy::authorize_console(
        ctx,
        policy::Resource {
            operation: policy::Operation::Step(change),
            envelope_id: None,
        },
    )
    .await?;
    let policy::Door::Visit(id) = policy::door(ctx.uri)? else {
        return Err(denied);
    };
    let Entry::Visit {
        client,
        kind,
        settings,
        step,
        target,
    } = ctx.entry
    else {
        return Err(denied);
    };
    let single = kind != VisitKind::Console;
    // Another tab may have gone there already.
    let step = match (change.direction, step) {
        (Direction::Activity, _) => step,
        (Direction::Forward, _) if single => Step::Tagger,
        (Direction::Back, Step::Prepare) if single => step,
        (Direction::Back, Step::Tagger) if single && settings.back && !settings.redirect_back => {
            Step::Prepare
        }
        _ => return Err(denied),
    };
    let stored = ctx.tx.set_visit_step(id, &name(step)?).await;
    stored.map_err(store_error)?;
    ctx.entry = Entry::Visit {
        client,
        kind,
        settings,
        step,
        target,
    };
    let held = ctx.tx.hold_console_visit(id).await.map_err(store_error)?;
    let mut visit = held.ok_or(ApiError::UserAuthenticationFailed)?;
    visit.last_active_at = ctx.now;
    ctx.grant.expires_at = ends_at(&visit);
    session::session(ctx, ()).await
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Finish {
    outcome: Outcome,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Save,
    Cancel,
    /// The page can't go on.
    Error,
}

/// Leaves without an action. What was saved stays.
pub(super) async fn finish(ctx: &mut Context<'_>, given: Finish) -> Result<Exit, ApiError> {
    let denied = ApiError::UserLacksPermissions;
    policy::authorize_console(
        ctx,
        policy::Resource {
            operation: policy::Operation::Finish(given),
            envelope_id: None,
        },
    )
    .await?;
    let (policy::Door::Visit(id), Entry::Visit { kind, settings, .. }) =
        (policy::door(ctx.uri)?, ctx.entry)
    else {
        return Err(denied);
    };
    let event = match given.outcome {
        Outcome::Error => "error",
        Outcome::Cancel if kind == VisitKind::Console || settings.back => "cancel",
        // A correction is applied or not. There is nothing to save.
        Outcome::Save if kind != VisitKind::Correct => "save",
        _ => return Err(denied),
    };
    close(ctx.tx, id, ctx.headers, event, ctx.now).await
}

fn event(
    ticket: &ConsoleTicket,
    kind: VisitKind,
    what: &'static str,
    outcome: &'static str,
    at: OffsetDateTime,
) -> ConsoleAccess {
    ConsoleAccess {
        owner: None,
        client: Some(ticket.client),
        visit_kind: Some(kind.name()),
        envelope: ticket.target,
        affected_ids: ticket.target.iter().map(EnvelopeId::to_string).collect(),
        version: None,
        request_id: None,
        at,
        kind: what,
        outcome,
        actor: Some(ticket.issuer),
        account: Some(ticket.account),
    }
}

fn text(value: &impl Serialize) -> Result<String, ApiError> {
    serde_json::to_string(value).map_err(|e| ApiError::internal("visit", &e))
}

/// A name as the database keeps it.
fn read<T: serde::de::DeserializeOwned>(name: &str) -> Result<T, ApiError> {
    serde_json::from_value(name.into()).map_err(|e| ApiError::internal("visit", &e))
}

fn name(step: Step) -> Result<String, ApiError> {
    Ok(text(&step)?.trim_matches('"').to_owned())
}
