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
    let held = crate::access::Check::rest(crate::Operation::ViewsPostAccountConsoleView)
        .hold(&mut *tx, input.account, Viewer::new(issuer, false), None)
        .await?;
    let client = tx.hold_integration_key(input.client).await;
    if client.map_err(store_error)?.is_none_or(|k| k.disabled) {
        return Err(ApiError::UserAuthenticationFailed);
    }
    admit(&mut *tx, &ticket, input.kind, &held).await?;
    tx.insert_console_ticket(random::hash(secret.expose()), &ticket)
        .await
        .map_err(store_error)?;
    let event = event(&ticket, input.kind, "issue", "success", now);
    tx.append_console_access(&event)
        .await
        .map_err(store_error)?;
    tx.commit_for(held).await.map_err(store_error)?;
    Ok(format!("{origin}/console/open/{}", secret.expose()))
}

/// Whether the issuer may do now what the ticket is for.
///
/// Returns where an account's visit begins. An envelope's begins at the step
/// that its settings name.
async fn admit(
    tx: &mut dyn Tx,
    ticket: &ConsoleTicket,
    kind: VisitKind,
    held: &signxline_store::Held,
) -> Result<&'static str, ApiError> {
    let account = ticket.account;
    if !held.rights.has(signxline_core::rights::Right::Send) {
        return Err(ApiError::UserAuthenticationFailed);
    }
    let Some(target) = ticket.target else {
        return Ok("list");
    };
    let viewer = Viewer {
        actor: held.actor,
        owner: held.owner,
        scope: held.scope,
    };
    let row = tx
        .get_envelope(
            account,
            target,
            &viewer,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await;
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
    let draft = row.status == EnvelopeStatus::Created;
    fits.then_some(if draft { "draft" } else { "documents" })
        .ok_or(ApiError::EnvelopeInvalidStatus)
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
    // Whom to let frame what isn't an account's page, also if it is over.
    let frames: &[String] = match kind {
        VisitKind::Console => &[],
        _ => &state.console_frames,
    };
    let mut visit = ConsoleVisit {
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
    let lock = tx.share_rights(ticket.account).await.map_err(store_error)?;
    let authority = tx
        .rights_of(&lock, ticket.issuer, ticket.issuer)
        .await
        .map_err(store_error)?;
    let allowed = match &authority {
        Some(held) => admit(&mut *tx, &ticket, kind, held).await,
        None => Err(ApiError::UserAuthenticationFailed),
    };
    let mut fits = match allowed {
        Ok(start) => {
            if kind == VisitKind::Console {
                visit.start_step = start.into();
            }
            true
        }
        Err(
            ApiError::UserAuthenticationFailed
            | ApiError::EnvelopeDoesNotExist
            | ApiError::EnvelopeInvalidStatus,
        ) => false,
        Err(error) => return Err(error),
    };
    if fits {
        tx.insert_console_visit(&visit).await.map_err(store_error)?;
        let held = tx.hold_console_visit(visit.id).await.map_err(store_error)?;
        // Waiting for the locks counts too.
        fits = held.is_some() && state.oauth.clock.now() < ticket.expires_at;
        if !fits {
            tx.end_console_visit(visit.id, hash)
                .await
                .map_err(store_error)?;
        }
    }
    let outcome = if fits { "success" } else { "denied" };
    tx.append_console_access(&event(&ticket, kind, "open", outcome, now))
        .await
        .map_err(store_error)?;
    match authority {
        Some(held) => tx.commit_for(held).await,
        None => tx.commit().await,
    }
    .map_err(store_error)?;
    if !fits {
        return Ok(framed(gone(), frames));
    }
    let to = HeaderValue::from_str(&format!("/console/visit/{}/", visit.id));
    let cookie =
        console::visit_cookie(visit.id, &secret, !frames.is_empty()).ok_or(ApiError::Internal)?;
    let mut answer = StatusCode::SEE_OTHER.into_response();
    let headers = answer.headers_mut();
    headers.insert(header::LOCATION, to.map_err(|_| ApiError::Internal)?);
    headers.insert(header::SET_COOKIE, cookie);
    Ok(answer)
}

fn framed(mut page: Response, frames: &[String]) -> Response {
    if let Some(value) = content_policy(frames) {
        let headers = page.headers_mut();
        headers.insert(header::CONTENT_SECURITY_POLICY, value);
    }
    page
}

/// `GET /console/visit/{visit}/`: the page alone. What it shows it has to ask
/// for with the visit's cookie.
pub(super) async fn page(
    State(state): State<Arc<ApiState>>,
    Path(visit): Path<Uuid>,
) -> Result<Response, ApiError> {
    let mut frames: &[String] = &[];
    if !state.console_frames.is_empty() {
        let mut tx = state.store.begin().await.map_err(store_error)?;
        let held = tx.hold_console_visit(visit).await.map_err(store_error)?;
        tx.rollback().await.map_err(store_error)?;
        // One that is over can't be told from one that never was.
        if held.is_none_or(|v| v.kind != VisitKind::Console.name()) {
            frames = &state.console_frames;
        }
    }
    Ok(framed(assets::page().await, frames))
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

/// Whether the one in whose name it is still belongs to the account and, if
/// it is for one envelope, still sees that.
pub(super) async fn reaches(
    tx: &mut dyn Tx,
    account: AccountId,
    user: UserId,
    entry: Entry,
) -> Result<bool, ApiError> {
    let Some(rights) = tx.read_rights(account, user).await.map_err(store_error)? else {
        return Ok(false);
    };
    let Entry::Visit {
        kind,
        target: Some(target),
        ..
    } = entry
    else {
        return Ok(true);
    };
    if kind == VisitKind::Console {
        return Ok(true);
    }
    let viewer = Viewer::new(user, rights.has(signxline_core::rights::Right::Admin));
    let row = tx
        .get_envelope(
            account,
            target,
            &viewer,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await;
    Ok(row.map_err(store_error)?.is_some())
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
            let end = visit.ends_at();
            if !reaches(&mut *tx, visit.account, visit.issuer, entry(&visit)?).await? {
                tx.end_console_visit(id, hash).await.map_err(store_error)?
            } else if state.oauth.clock.now() < end {
                None
            } else {
                close(&mut *tx, id, headers, "sessionEnd", end).await?;
                tx.append_console_access(&visit.timed_out())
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

/// Where the step leads, if it is allowed. Another tab may have gone there
/// already.
fn next(kind: VisitKind, settings: &Settings, now: Step, to: Direction) -> Option<Step> {
    match (to, now) {
        (Direction::Activity, _) => Some(now),
        _ if kind == VisitKind::Console => None,
        (Direction::Forward, _) => Some(Step::Tagger),
        (Direction::Back, Step::Prepare) => Some(now),
        (Direction::Back, Step::Tagger) => {
            let before = settings.start == Step::Prepare;
            (before && settings.back && !settings.redirect_back).then_some(Step::Prepare)
        }
    }
}

/// A correction is applied or not: there is nothing to save.
fn may_finish(kind: VisitKind, settings: &Settings, outcome: Outcome) -> bool {
    match outcome {
        Outcome::Error => true,
        Outcome::Cancel => kind == VisitKind::Console || settings.back,
        Outcome::Save => kind != VisitKind::Correct,
    }
}

/// What the page tells of the visit, all of it from the server's records.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct VisitInfo {
    kind: &'static str,
    /// The one in whose name everything here happens.
    issuer: String,
    /// The one that opened it.
    application: String,
    account_id: AccountId,
    account_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_id: Option<EnvelopeId>,
    /// `list`, `draft` or `documents` for an account, else the first step.
    start: String,
    can_return: bool,
    /// What it can be left with, and the ways that lead on or back.
    exits: Vec<&'static str>,
    steps: Vec<&'static str>,
    /// Saving hands the draft on instead of sending it.
    continues: bool,
    idle_at: String,
    ends_at: String,
}

pub(super) async fn info(
    ctx: &mut Context<'_>,
    account_name: &str,
) -> Result<Option<VisitInfo>, ApiError> {
    use ApiError::UserAuthenticationFailed as Denied;
    let policy::Door::Visit(id) = policy::door(ctx.uri)? else {
        return Ok(None);
    };
    let held = ctx.tx.hold_console_visit(id).await.map_err(store_error)?;
    let visit = held.ok_or(Denied)?;
    let issuer = ctx.tx.get_user(visit.issuer).await.map_err(store_error)?;
    let client = ctx.tx.get_integration_key(visit.client).await;
    let Entry::Visit {
        kind,
        settings,
        step,
        ..
    } = entry(&visit)?
    else {
        return Err(ApiError::Internal);
    };
    let exits = [("save", Outcome::Save), ("cancel", Outcome::Cancel)];
    let exits = exits.into_iter();
    let exits = exits.filter(|(_, how)| may_finish(kind, &settings, *how));
    let steps = [("forward", Direction::Forward), ("back", Direction::Back)];
    let steps = steps.into_iter();
    let steps = steps.filter(|(_, to)| next(kind, &settings, step, *to).is_some_and(|s| s != step));
    Ok(Some(VisitInfo {
        kind: kind.name(),
        issuer: issuer.ok_or(Denied)?.name,
        application: client.map_err(store_error)?.ok_or(Denied)?.name,
        account_id: visit.account,
        account_name: account_name.to_owned(),
        target_id: visit.target,
        can_return: visit.return_url.is_some(),
        exits: exits.map(|(name, _)| name).collect(),
        steps: steps.map(|(name, _)| name).collect(),
        continues: settings.redirect_send,
        idle_at: crate::model::date_time(visit.last_active_at + VISIT_IDLE)?,
        ends_at: crate::model::date_time(visit.started_at + VISIT_LIMIT)?,
        start: visit.start_step,
    }))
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
    let step = next(kind, &settings, step, change.direction).ok_or(denied)?;
    let stored = ctx.tx.set_visit_step(id, &name(step)?).await;
    stored.map_err(store_error)?;
    ctx.entry = Entry::Visit {
        client,
        kind,
        settings,
        step,
        target,
    };
    let touched = ctx.tx.touch_console_visit(id, ctx.now).await;
    touched.map_err(store_error)?;
    let held = ctx.tx.hold_console_visit(id).await.map_err(store_error)?;
    let visit = held.ok_or(ApiError::UserAuthenticationFailed)?;
    ctx.grant.expires_at = visit.ends_at();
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
    if !may_finish(kind, &settings, given.outcome) {
        return Err(denied);
    }
    let event = match given.outcome {
        Outcome::Error => "error",
        Outcome::Cancel => "cancel",
        Outcome::Save => "save",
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
