//! Another application opens the console for the person who runs it: a ticket
//! in a link, used up once, becomes a visit with a cookie of its own.
use super::{
    policy::Entry,
    settings::{Settings, Step, VisitKind},
    *,
};
use crate::views::is_return_url;
use axum::{
    extract::Path,
    http::{HeaderValue, Method, header},
};
use serde_json::Value;
use signxline_core::{IntegrationKeyId, envelope::EnvelopeStatus};
use signxline_oauth::random;
use signxline_store::{ConsoleAccess, ConsoleTicket, ConsoleVisit};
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

/// Ends the visit whose holder has lost the right to it, and says in `event`
/// who that was. Nobody else can end it.
pub(super) async fn end(
    state: &ApiState,
    id: Uuid,
    headers: &HeaderMap,
    event: &mut ConsoleAccess,
) -> Result<(), ApiError> {
    let Some(secret) = console::visit_credential(headers) else {
        return Ok(());
    };
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let ended = tx.end_console_visit(id, random::hash(secret.expose()));
    if let Some(visit) = ended.await.map_err(store_error)? {
        event.actor = Some(visit.issuer);
        event.account = Some(visit.account);
        event.client = Some(visit.client);
        event.visit_kind = Some(read::<VisitKind>(&visit.kind)?.name());
    }
    tx.commit().await.map_err(store_error)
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
