//! Recipient views (Plan 1.5 spec §5.2; D-0151): the operation that makes one,
//! `POST …/views/recipient`, and where the browser goes at the end. Also the
//! views of the sending console (Plan 2.3 spec §5; D-0236), whose tickets and
//! visits are in [`crate::console`].
//!
//! A recipient view's URL opens an envelope for whoever has it, once and for five
//! minutes. Only the hash of its token is stored, and nothing here logs a value
//! of the request.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::RawPathParamsRejection;
use axum::extract::{RawPathParams, Request, State};
use axum::http::{HeaderName, StatusCode, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use signxline_core::envelope::{EnvelopeStatus, RecipientStatus};
use signxline_oauth::random;
use signxline_store::{RecipientRow, RecipientViewRow};
use time::Duration;
use url::{Host, Url, form_urlencoded};
use uuid::Uuid;

use crate::console::{TicketInput, VisitKind, issue_visit};
use crate::envelopes::{client_ip, optional_json_body, path_envelope_id, store_error};
use crate::error::ApiError;
use crate::fields::check_view_fields;
use crate::guard::Caller;
use crate::json::Body;
use crate::model::opt_str_or_num;
use crate::names::{ContractType, RequestBody};
use crate::recipients::checked_id;
use crate::state::ApiState;
use crate::write::{Fresh, Target, append_audit, audit_effect};

/// How long the URL can be opened.
const LIFETIME: Duration = Duration::minutes(5);

/// The longest `returnUrl`, in characters.
const MAX_RETURN_URL: usize = 470;

/// The longest of the texts about the caller's authentication, in characters.
/// Each stays in the audit trail for good.
const MAX_AUTHENTICATION: usize = 255;

/// The most origins in a list, and the longest of them in bytes: they become
/// one header.
const MAX_ORIGINS: usize = 20;
const MAX_ORIGIN: usize = 300;

/// The contract's `recipientViewRequest`, as far as it has an effect. No
/// `Debug`: it is about a person.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ViewRequest {
    #[serde(default, deserialize_with = "opt_str_or_num")]
    client_user_id: Option<String>,
    user_name: Option<String>,
    email: Option<String>,
    user_id: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    recipient_id: Option<String>,
    return_url: Option<String>,
    frame_ancestors: Option<Vec<String>>,
    assertion_id: Option<String>,
    authentication_instant: Option<String>,
    authentication_method: Option<String>,
    security_domain: Option<String>,
}

impl RequestBody for ViewRequest {
    const CONTRACT: ContractType = ContractType::RecipientViewRequest;
}

/// The contract's `EnvelopeViews`. No `Debug`: the URL is a secret.
#[derive(Serialize)]
pub(crate) struct EnvelopeViews {
    url: String,
}

type Created = (
    StatusCode,
    [(HeaderName, &'static str); 1],
    Json<EnvelopeViews>,
);

/// `POST …/envelopes/{envelopeId}/views/recipient`.
pub(crate) async fn create_recipient_view(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Created, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let client_ip = client_ip(&req);
    let raw = optional_json_body(req).await?;
    let body = Body::new(&raw, ViewRequest::CONTRACT)?;
    let ignored = check_view_fields(&body)?;
    state.ignored.note_all(caller.account.id, &ignored);
    let asked = Asked::check(body.parse()?, state.dev)?;
    let signing_url = state
        .signing_url
        .as_ref()
        .ok_or_else(|| ApiError::internal("recipient view", &"signing.url is not set"))?;

    let writer = caller.writer();
    let target = Target::new(&state, &writer, envelope_id, client_ip);
    let token = random::token();
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let held = caller.hold(&mut *tx).await?;
    // Until the commit nobody changes the recipient, and the trail can't fork.
    let visible = tx
        .lock_envelope(
            writer.account.id,
            &writer.viewer,
            envelope_id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?;
    if !visible {
        return Err(ApiError::EnvelopeDoesNotExist);
    }
    let fresh = Fresh::read(&mut *tx, &target).await?;
    match crate::timers::expire_if_due(&mut *tx, &state, writer.account.id, envelope_id).await? {
        crate::timers::Gate::Live => {}
        crate::timers::Gate::Blocked => return Err(ApiError::EnvelopeInvalidStatus),
        crate::timers::Gate::Expired => {
            tx.commit_for(held).await.map_err(store_error)?;
            return Err(ApiError::EnvelopeInvalidStatus);
        }
    }
    let recipient = asked.person.find(&fresh)?;
    let view = RecipientViewRow {
        token_hash: random::hash(token.expose()),
        guid: recipient.recipient_id_guid,
        auth_version: recipient.auth_version,
        return_url: asked.return_url,
        frame_ancestors: asked.frame_ancestors,
        authentication: asked
            .authentication
            .iter()
            .map(|said| (said.field.to_owned(), Value::from(said.value.as_str())))
            .collect(),
        created_at: target.now,
        expires_at: target.now + LIFETIME,
        used_at: None,
    };
    tx.insert_recipient_view(&view).await.map_err(store_error)?;
    if recipient.host.is_some() {
        tx.drop_invitations(recipient.recipient_id_guid)
            .await
            .map_err(store_error)?;
    }
    let mut details = BTreeMap::from([(
        "recipient_id".to_owned(),
        recipient.recipient_id.to_string(),
    )]);
    let said = asked.authentication.into_iter();
    details.extend(said.map(|said| (said.detail.to_owned(), said.value)));
    let event = audit_effect("view_created", details);
    append_audit(&mut *tx, &target, vec![(event, fresh.envelope.status)]).await?;
    tx.commit_for(held)
        .await
        .map_err(|e| ApiError::internal("store commit", &e))?;

    let origin = signing_url.origin().ascii_serialization();
    let url = format!("{origin}/signing/view/{}", token.expose());
    let no_store = [(header::CACHE_CONTROL, "no-store")];
    Ok((StatusCode::CREATED, no_store, Json(EnvelopeViews { url })))
}

/// The contract's `envelopeViewRequest`. No `Debug`: the URL is the caller's.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EnvelopeView {
    return_url: Option<String>,
    view_access: Option<String>,
    settings: Option<Value>,
}

impl RequestBody for EnvelopeView {
    const CONTRACT: ContractType = ContractType::EnvelopeViewRequest;
}

/// The contract's `consoleViewRequest`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConsoleView {
    envelope_id: Option<String>,
    return_url: Option<String>,
}

impl RequestBody for ConsoleView {
    const CONTRACT: ContractType = ContractType::ConsoleViewRequest;
}

/// `POST …/envelopes/{envelopeId}/views/sender`.
pub(crate) async fn create_sender_view(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Created, ApiError> {
    envelope_view(&state, &caller, &params, req, VisitKind::Sender).await
}

/// `POST …/envelopes/{envelopeId}/views/edit`: the same under its old name.
pub(crate) async fn create_edit_view(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Created, ApiError> {
    envelope_view(&state, &caller, &params, req, VisitKind::Edit).await
}

/// `POST …/envelopes/{envelopeId}/views/correct`.
pub(crate) async fn create_correct_view(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Created, ApiError> {
    envelope_view(&state, &caller, &params, req, VisitKind::Correct).await
}

async fn envelope_view(
    state: &ApiState,
    caller: &Caller,
    params: &Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
    kind: VisitKind,
) -> Result<Created, ApiError> {
    let target = path_envelope_id(params)?;
    let raw = optional_json_body(req).await?;
    let given: EnvelopeView = Body::new(&raw, EnvelopeView::CONTRACT)?.parse()?;
    // The older request has no `viewAccess`. DocuSign replaced it for being
    // unsafe, so there is no reason to begin with it.
    if given.view_access.as_deref() != Some("envelope") {
        return Err(ApiError::InvalidRequestParameter);
    }
    let settings = given.settings.unwrap_or_else(|| json!({}));
    let asked = TicketInput {
        client: caller.guard.principal.client_id,
        account: caller.account.id,
        kind,
        target: Some(target),
        settings: &settings,
        return_url: given.return_url.as_deref(),
    };
    issued(state, caller, asked).await
}

/// `POST …/views/console`: all that the caller may do in the account.
pub(crate) async fn create_console_view(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    req: Request,
) -> Result<Created, ApiError> {
    let raw = optional_json_body(req).await?;
    let given: ConsoleView = Body::new(&raw, ConsoleView::CONTRACT)?.parse()?;
    let given_text = |text: Option<String>| text.filter(|text| !text.is_empty());
    let target = given_text(given.envelope_id)
        .map(|id| id.parse().map_err(|_| ApiError::EnvelopeDoesNotExist))
        .transpose()?;
    let return_url = given_text(given.return_url);
    let asked = TicketInput {
        client: caller.guard.principal.client_id,
        account: caller.account.id,
        kind: VisitKind::Console,
        target,
        settings: &json!({}),
        return_url: return_url.as_deref(),
    };
    issued(&state, &caller, asked).await
}

async fn issued(
    state: &ApiState,
    caller: &Caller,
    asked: TicketInput<'_>,
) -> Result<Created, ApiError> {
    let url = issue_visit(state, caller.viewer.actor, asked).await?;
    let no_store = [(header::CACHE_CONTROL, "no-store")];
    Ok((StatusCode::CREATED, no_store, Json(EnvelopeViews { url })))
}

/// A request that passed the checks that don't need the envelope.
struct Asked {
    person: Person,
    return_url: String,
    frame_ancestors: Vec<String>,
    authentication: Vec<Said>,
}

/// One text about how the caller has authenticated the recipient.
struct Said {
    /// Its name in the request, and in the row of the view.
    field: &'static str,
    /// Its name in the audit event.
    detail: &'static str,
    value: String,
}

impl Asked {
    fn check(input: ViewRequest, dev: bool) -> Result<Asked, ApiError> {
        let given = |text: Option<String>| text.filter(|text| !text.is_empty());
        let person = Person {
            client_user_id: given(input.client_user_id),
            name: given(input.user_name),
            email: given(input.email),
            guid: given(input.user_id),
            recipient_id: given(input.recipient_id)
                .map(|raw| checked_id(&raw))
                .transpose()?,
        };
        if person.guid.is_none() && person.name.is_none() {
            return Err(ApiError::InvalidRequestParameter);
        }
        // Without a word there is nothing to keep about how they signed in.
        let method = input.authentication_method.as_deref().unwrap_or_default();
        if method.trim().is_empty() {
            return Err(ApiError::InvalidRequestParameter);
        }
        let authentication: Vec<Said> = [
            ("assertionId", "assertion_id", input.assertion_id),
            (
                "authenticationInstant",
                "authentication_instant",
                input.authentication_instant,
            ),
            (
                "authenticationMethod",
                "authentication_method",
                input.authentication_method,
            ),
            ("securityDomain", "security_domain", input.security_domain),
        ]
        .into_iter()
        .filter_map(|(field, detail, value)| {
            given(value).map(|value| Said {
                field,
                detail,
                value,
            })
        })
        .collect();
        let usable = |said: &Said| {
            said.value.chars().count() <= MAX_AUTHENTICATION
                && !said.value.chars().any(char::is_control)
        };
        if !authentication.iter().all(usable) {
            return Err(ApiError::InvalidRequestParameter);
        }
        let return_url = input
            .return_url
            .filter(|url| is_return_url(url, dev))
            .ok_or(ApiError::InvalidRequestParameter)?;
        Ok(Asked {
            person,
            return_url,
            frame_ancestors: origins(input.frame_ancestors, dev)?,
            authentication,
        })
    }
}

/// Whom the caller asks for a view of: what is given, empty texts left out.
struct Person {
    client_user_id: Option<String>,
    name: Option<String>,
    email: Option<String>,
    guid: Option<String>,
    recipient_id: Option<u32>,
}

impl Person {
    /// The recipient a view can be made for now.
    ///
    /// One person can be in an envelope more than once. Then it is the one who
    /// can act, else one who can read.
    fn find<'a>(&self, fresh: &'a Fresh) -> Result<&'a RecipientRow, ApiError> {
        let status = fresh.envelope.status;
        if status == EnvelopeStatus::Created {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        if let Some(guest) = self.hosted(fresh)? {
            return Ok(guest);
        }
        let named: Vec<_> = fresh
            .recipients
            .iter()
            .filter(|r| r.group.is_none() && self.names(r))
            .collect();
        if named.is_empty() && self.guid.is_none() && self.email.is_none() {
            return Err(ApiError::InvalidRequestParameter);
        }
        if named.is_empty() {
            return Err(ApiError::NoSuchPerson);
        }
        // They sign by email.
        if named.iter().all(|r| r.client_user_id.is_none()) {
            return Err(ApiError::AccountNotAuthorizedForEnvelope);
        }
        let (use_now, recipient) = named
            .into_iter()
            .filter(|r| r.client_user_id.is_some() && r.client_user_id == self.client_user_id)
            .map(|r| (Use::now(status, r), r))
            .min_by_key(|(use_now, _)| *use_now)
            .ok_or(ApiError::NoSuchPerson)?;
        if use_now == Use::None {
            return Err(ApiError::RecipientNotInSequence);
        }
        Ok(recipient)
    }

    /// The guest whom the person hosts, if they do: their view opens the host's
    /// session (D-0256). Two guests at once need a `recipientId`.
    fn hosted<'a>(&self, fresh: &'a Fresh) -> Result<Option<&'a RecipientRow>, ApiError> {
        if self.client_user_id.is_some() {
            return Ok(None);
        }
        let mut guests: Vec<_> = fresh
            .recipients
            .iter()
            .filter(|r| self.hosts(r))
            .map(|r| (Use::now(fresh.envelope.status, r), r))
            .collect();
        guests.sort_by_key(|(use_now, _)| *use_now);
        match guests[..] {
            [] => Ok(None),
            [(Use::None, _), ..] => Err(ApiError::RecipientNotInSequence),
            [(Use::Act, _), (Use::Act, _), ..] => Err(ApiError::InvalidRequestParameter),
            [(_, guest), ..] => Ok(Some(guest)),
        }
    }

    /// Whether all that is given is the host's of the recipient, their name
    /// and address among it.
    fn hosts(&self, r: &RecipientRow) -> bool {
        let Some(host) = &r.host else { return false };
        let user = |given: &String| Uuid::parse_str(given).is_ok_and(|id| id == host.user.0);
        self.guid.as_ref().is_none_or(user)
            && self.name.as_ref() == Some(&host.name)
            && self.email.as_ref() == Some(&host.email)
            && self.recipient_id.is_none_or(|id| id == r.recipient_id)
    }

    /// Whether all that is given but the `clientUserId` is the recipient's.
    fn names(&self, r: &RecipientRow) -> bool {
        let guid =
            |given: &String| Uuid::parse_str(given).is_ok_and(|id| id == r.recipient_id_guid.0);
        r.host.is_none()
            && self.guid.as_ref().is_none_or(guid)
            && self.name.as_ref().is_none_or(|name| *name == r.name)
            && (self.guid.is_some() || self.email.is_some() || r.email.is_empty())
            && self.email.as_ref().is_none_or(|email| *email == r.email)
            && self.recipient_id.is_none_or(|id| id == r.recipient_id)
    }
}

/// What a recipient could do with a view, the best first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Use {
    Act,
    Read,
    None,
}

impl Use {
    fn now(envelope: EnvelopeStatus, r: &RecipientRow) -> Use {
        let open = matches!(envelope, EnvelopeStatus::Sent | EnvelopeStatus::Delivered);
        match r.status {
            // Their turn hasn't come, or never came.
            RecipientStatus::Created => Use::None,
            RecipientStatus::Completed | RecipientStatus::Declined => Use::Read,
            RecipientStatus::Sent | RecipientStatus::Delivered => {
                if !open {
                    Use::Read
                } else if r.kind.can_act() {
                    Use::Act
                } else {
                    // A copy is for the end.
                    Use::None
                }
            }
        }
    }
}

/// Whether the browser may go to `url` at the end. What a URL parser would
/// repair or drop is refused, since the text is used as it was given.
pub(crate) fn is_return_url(url: &str, dev: bool) -> bool {
    let odd = |c: char| c.is_whitespace() || c.is_control() || c == '\\';
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    url.chars().count() <= MAX_RETURN_URL
        && !url.contains(odd)
        && !host.is_empty()
        && !host.contains('@')
        && Url::parse(url).is_ok_and(|url| is_safe(&url, dev))
}

/// `https`, or in dev mode `http` on a loopback address.
pub fn is_safe(url: &Url, dev: bool) -> bool {
    let loopback = match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    match url.scheme() {
        "https" => true,
        "http" => dev && loopback,
        _ => false,
    }
}

/// The origins of a list, each once.
fn origins(given: Option<Vec<String>>, dev: bool) -> Result<Vec<String>, ApiError> {
    let given = given.unwrap_or_default();
    if given.len() > MAX_ORIGINS {
        return Err(ApiError::InvalidRequestParameter);
    }
    let mut origins = Vec::new();
    for text in given {
        let origin = origin(&text, dev).ok_or(ApiError::InvalidRequestParameter)?;
        if !origins.contains(&origin) {
            origins.push(origin);
        }
    }
    Ok(origins)
}

/// The origin `text` is, written as a browser writes it; None if it is
/// anything more or less. A URL may have a `;` or `,` in its host, which in a
/// header would begin something else, so only letters, digits and `-` pass, in
/// names between single dots: the characters a host has in `frame-ancestors`. An
/// IPv6 address has others. CSP Level 3 allows a dot at the end, but it is
/// refused: to a browser that is another origin than the name without it.
pub(crate) fn origin(text: &str, dev: bool) -> Option<String> {
    if text.len() > MAX_ORIGIN {
        return None;
    }
    let (scheme, rest) = text.split_once("://")?;
    let (host, port) = match rest.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (rest, None),
    };
    let label = |label: &str| {
        let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
        label.bytes().all(plain) && label.bytes().any(|b| b != b'-')
    };
    let digits = |port: &str| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
    if !host.split('.').all(label) || !port.is_none_or(digits) {
        return None;
    }
    let url = Url::parse(text).ok()?;
    // The parser drops a space before the scheme and reads `0x7f.1` as another
    // address: not what was written.
    let same = scheme.eq_ignore_ascii_case(url.scheme())
        && url.host_str() == Some(&host.to_ascii_lowercase());
    (same && is_safe(&url, dev)).then(|| url.origin().ascii_serialization())
}

/// The sources of the page's `frame-ancestors`: the view's origins, checked
/// again and written anew, or `'none'` if there are none or one is no origin.
pub fn framed_by(ancestors: &[String], dev: bool) -> String {
    let origins: Option<Vec<_>> = ancestors.iter().map(|text| origin(text, dev)).collect();
    match origins {
        Some(origins) if !origins.is_empty() => origins.join(" "),
        _ => "'none'".to_owned(),
    }
}

/// The view's `returnUrl` with `event` set. The rest of the query, its empty
/// parts too, and the fragment stay as they were given; an `event` that was
/// there is replaced.
pub fn return_to(row: &RecipientViewRow, event: &str) -> String {
    callback(&row.return_url, event, None)
}

/// `url` with `event` and, if given, `envelopeId` set. What had these names
/// is replaced; all else stays as it was given.
pub(crate) fn callback(url: &str, event: &str, envelope: Option<&str>) -> String {
    let (url, fragment) = match url.split_once('#') {
        Some((url, fragment)) => (url, Some(fragment)),
        None => (url, None),
    };
    let (base, query) = match url.split_once('?') {
        Some((base, query)) => (base, Some(query)),
        None => (url, None),
    };
    // An empty query has no parts, though splitting it gives one.
    let parts = query.filter(|query| !query.is_empty());
    let parts = parts.into_iter().flat_map(|query| query.split('&'));
    let replaced =
        |part: &str| names(part, "event") || (envelope.is_some() && names(part, "envelopeId"));
    let mut to = format!("{base}?");
    for part in parts.filter(|part| !replaced(part)) {
        to.push_str(part);
        to.push('&');
    }
    to.push_str("event=");
    to.push_str(event);
    if let Some(id) = envelope {
        to.push_str("&envelopeId=");
        to.push_str(id);
    }
    if let Some(fragment) = fragment {
        to.push('#');
        to.push_str(fragment);
    }
    to
}

/// Whether a pair of a query is one that the receiver reads as `wanted`, also
/// with a letter that is percent-encoded.
fn names(pair: &str, wanted: &str) -> bool {
    let mut pairs = form_urlencoded::parse(pair.as_bytes());
    pairs.next().is_some_and(|(name, _)| name == wanted)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use signxline_core::RecipientIdGuid;
    use time::OffsetDateTime;

    use super::*;

    #[test]
    fn callback_names_the_envelope() {
        let url = "https://a.test/x?%65vent=x&a=1&envelope%49d=9&eventful=2#f";
        assert_eq!(
            callback(url, "save", Some("7")),
            "https://a.test/x?a=1&eventful=2&event=save&envelopeId=7#f"
        );
        assert_eq!(
            callback(url, "cancel", None),
            "https://a.test/x?a=1&envelope%49d=9&eventful=2&event=cancel#f"
        );
    }

    #[test]
    fn event_keeps_the_query() {
        for (url, wanted) in [
            (
                "https://a.test/x?s=1#f",
                "https://a.test/x?s=1&event=signing_complete#f",
            ),
            ("https://a.test", "https://a.test?event=signing_complete"),
            ("https://a.test/?", "https://a.test/?event=signing_complete"),
            (
                "https://a.test/#/route?s=1",
                "https://a.test/?event=signing_complete#/route?s=1",
            ),
            (
                "https://a.test/x?event=x&s=1&event=y",
                "https://a.test/x?s=1&event=signing_complete",
            ),
            (
                "https://a.test/x?%65vent=x&events=1&a=event",
                "https://a.test/x?events=1&a=event&event=signing_complete",
            ),
            // As it was given: the sender's app may compare it.
            (
                "https://a.test/x?q=a+b%20c%2f&k",
                "https://a.test/x?q=a+b%20c%2f&k&event=signing_complete",
            ),
            (
                "https://a.test/x?a=1&&b=2&",
                "https://a.test/x?a=1&&b=2&&event=signing_complete",
            ),
            (
                "https://a.test/x?&a=1&event=x&&b=2",
                "https://a.test/x?&a=1&&b=2&event=signing_complete",
            ),
            // Nothing is left of it.
            (
                "https://a.test/x?event=x",
                "https://a.test/x?event=signing_complete",
            ),
            (
                "https://a.test/x?&",
                "https://a.test/x?&&event=signing_complete",
            ),
        ] {
            let now = OffsetDateTime::UNIX_EPOCH;
            let row = RecipientViewRow {
                token_hash: [0; 32],
                guid: RecipientIdGuid::new(),
                auth_version: 1,
                return_url: url.to_owned(),
                frame_ancestors: Vec::new(),
                authentication: json!({}),
                created_at: now,
                expires_at: now,
                used_at: None,
            };
            assert_eq!(return_to(&row, "signing_complete"), wanted);
        }
    }
}
