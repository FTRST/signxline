//! Recipients (spec §8.3, plan Task 9): the recipients of an envelope
//! definition, parsed and checked, the `EnvelopeRecipients` shape, and the
//! operations on `…/recipients`.
//!
//! The types are `signers`, `carbonCopies` and `certifiedDeliveries`;
//! `recipientId` is the caller's, a positive integer checked by
//! [`caller_id`] and unique in the envelope; `recipientIdGuid` is ours;
//! `name` and a well-shaped `email` are required; an `accessCode` is hashed
//! before it is stored and is only ever answered as `"[omitted]"` (D-0134);
//! `requireIdLookup=true` is refused. Tabs are accepted and ignored until
//! 1.4b (matrix). An envelope has at most [`MAX_ITEMS`] recipients; one more
//! is `INVALID_REQUEST_PARAMETER`.
//!
//! **Add, update, remove.** The whole call fails when the envelope is not
//! visible, is completed, declined, voided or a draft in the recycle bin, or
//! when the last recipient who can act would go, or the request names more
//! than [`MAX_ITEMS`] recipients. Any other error is one item's: the answer
//! names it on that item, and the others are committed.
//! An update of a draft adds a recipient the envelope does not have, with the
//! checks and the errors of an add; once the envelope is sent, such a
//! recipient is `UNKNOWN_ENVELOPE_RECIPIENT`, whatever its fields are.
//! Each item is decided by the core state machine on the state the items
//! before it left, inside the write's transaction (`write.rs`), so a write
//! that runs again decides again. An ID a request names twice is refused the
//! second time, whatever became of the first. Access codes are hashed before
//! that transaction, and only once a first read showed that the caller may
//! change the envelope: nobody makes the server hash for another's envelope.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::RawPathParamsRejection;
use axum::extract::{RawPathParams, Request, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use signxline_core::envelope::{
    Action, EnvelopeState, EnvelopeStatus, RecipientKind, RecipientState, RecipientStatus,
    Transition, TransitionError, apply, caller_id,
};
use signxline_core::{EnvelopeId, RecipientIdGuid, Secret};
use signxline_store::RecipientRow;
use time::OffsetDateTime;

use crate::envelopes::{
    client_ip, hash_access_code, optional_json_body, path_envelope_id, path_param, transition_error,
};
use crate::error::{ApiError, ErrorDetails};
use crate::fields::check_recipients_fields;
use crate::guard::Caller;
use crate::json::parse_json;
use crate::model::{
    Item, MAX_ITEMS, check_count, failed_id, opt_date_time, opt_str_or_bool, opt_str_or_num,
    shown_id,
};
use crate::state::ApiState;
use crate::write::{Change, Fresh, Retry, Target, routed, write_envelope};

/// The path parameter that names a recipient.
const RECIPIENT_ID_PARAM: &str = "recipientId";

/// The longest email address accepted, in bytes (RFC 5321 §4.5.3.1.3 less
/// the angle brackets).
pub const MAX_EMAIL_LEN: usize = 254;

/// What a response says in place of an access code (D-0134).
pub const OMITTED: &str = "[omitted]";

// ------------------------------------------------------------- requests

/// The recipients of a request: the three types of this plan. The others are
/// refused before this is parsed ([`crate::fields`]). `R` is what is read of
/// each: all of a [`RecipientInput`], or the [`RecipientRef`] of one to
/// remove.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipientsInput<R = RecipientInput> {
    #[serde(default)]
    pub signers: Option<Vec<R>>,
    #[serde(default)]
    pub carbon_copies: Option<Vec<R>>,
    #[serde(default)]
    pub certified_deliveries: Option<Vec<R>>,
}

impl<R> RecipientsInput<R> {
    /// Every recipient with the type of the list it came in: signers, then
    /// carbon copies, then certified deliveries, each in the order sent.
    fn by_kind(self) -> Vec<(RecipientKind, R)> {
        let mut all = Vec::new();
        for (kind, list) in [
            (RecipientKind::Signer, self.signers),
            (RecipientKind::CarbonCopy, self.carbon_copies),
            (RecipientKind::CertifiedDelivery, self.certified_deliveries),
        ] {
            all.extend(list.into_iter().flatten().map(|r| (kind, r)));
        }
        all
    }
}

/// One recipient to remove: only its ID is read.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipientRef {
    #[serde(default, deserialize_with = "opt_str_or_num")]
    pub recipient_id: Option<String>,
}

/// One recipient of a request. `Debug` shows whether an access code was
/// sent, never the code.
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipientInput {
    #[serde(default, deserialize_with = "opt_str_or_num")]
    pub recipient_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    pub routing_order: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    pub client_user_id: Option<String>,
    #[serde(default)]
    pub access_code: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub email_notification: Option<EmailNotificationInput>,
    /// Only `false` is allowed (design §2.3).
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub require_id_lookup: Option<bool>,
}

impl fmt::Debug for RecipientInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecipientInput")
            .field("recipient_id", &self.recipient_id)
            .field("name", &self.name)
            .field("email", &self.email)
            .field("routing_order", &self.routing_order)
            .field("client_user_id", &self.client_user_id)
            .field("access_code", &self.access_code.as_ref().map(|_| OMITTED))
            .field("note", &self.note)
            .field("email_notification", &self.email_notification)
            .field("require_id_lookup", &self.require_id_lookup)
            .finish()
    }
}

/// A recipient's `emailNotification`: its subject and body only (design
/// §2.3).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailNotificationInput {
    #[serde(default)]
    pub email_subject: Option<String>,
    #[serde(default)]
    pub email_body: Option<String>,
}

/// A recipient that passed the checks, not stored yet. The access code is
/// still the caller's text, held as a [`Secret`] (its `Debug` is
/// `Secret(***)`) until the request hashes it.
#[derive(Debug)]
pub struct NewRecipient {
    pub recipient_id: u32,
    pub kind: RecipientKind,
    pub routing_order: u32,
    pub name: String,
    pub email: String,
    pub client_user_id: Option<String>,
    pub access_code: Option<Secret>,
    pub note: Option<String>,
    pub email_subject: Option<String>,
    pub email_body: Option<String>,
}

/// The recipients of a definition, checked, signers first, then carbon
/// copies, then certified deliveries, each in the order sent. A
/// `recipientId` used twice, also across types, is
/// `ENVELOPE_HAS_DUPLICATE_RECIPIENTS`; more than [`MAX_ITEMS`] recipients
/// are `INVALID_REQUEST_PARAMETER`.
pub fn check_new(input: Option<RecipientsInput>) -> Result<Vec<NewRecipient>, ApiError> {
    let Some(input) = input else {
        return Ok(Vec::new());
    };
    let all = input.by_kind();
    check_count(&all)?;
    let mut seen = HashSet::new();
    let mut checked = Vec::with_capacity(all.len());
    for (kind, recipient) in all {
        let recipient = check_one(kind, recipient)?;
        if !seen.insert(recipient.recipient_id) {
            return Err(ApiError::EnvelopeHasDuplicateRecipients);
        }
        checked.push(recipient);
    }
    Ok(checked)
}

/// A request's `recipientId`, or `INVALID_RECIPIENT_ID`, which repeats the
/// ID only as [`shown_id`] allows.
fn checked_id(raw: &str) -> Result<u32, ApiError> {
    caller_id(raw).map_err(|_| ApiError::InvalidRecipientId {
        recipient_id: shown_id(raw),
    })
}

/// One recipient of type `kind`, checked: its `recipientId`
/// (`INVALID_RECIPIENT_ID`, repeating the ID only as [`shown_id`] allows),
/// `requireIdLookup`, `name` (`INVALID_REQUEST_PARAMETER`), `email`
/// (`INVALID_EMAIL_ADDRESS_FOR_RECIPIENT`, never repeating the address) and
/// `routingOrder` (a positive integer, 1 when absent;
/// `INVALID_REQUEST_PARAMETER`). An empty `accessCode` or `clientUserId` is
/// none. An `accessCode` of [`OMITTED`] is `INVALID_REQUEST_PARAMETER`: it is
/// what an answer says in place of a code, and a new recipient has none to
/// keep.
pub fn check_one(kind: RecipientKind, input: RecipientInput) -> Result<NewRecipient, ApiError> {
    let recipient_id = checked_id(input.recipient_id.as_deref().unwrap_or_default())?;
    if input.require_id_lookup == Some(true) {
        return Err(ApiError::InvalidRequestParameter);
    }
    let name = input.name.unwrap_or_default();
    if name.trim().is_empty() {
        return Err(ApiError::InvalidRequestParameter);
    }
    let email = input.email.unwrap_or_default();
    if !email_is_valid(&email) {
        return Err(ApiError::InvalidEmailAddressForRecipient {
            recipient_id: recipient_id.to_string(),
        });
    }
    let routing_order = match input.routing_order.as_deref() {
        None | Some("") => 1,
        Some(raw) => caller_id(raw).map_err(|_| ApiError::InvalidRequestParameter)?,
    };
    if input.access_code.as_deref() == Some(OMITTED) {
        return Err(ApiError::InvalidRequestParameter);
    }
    let (email_subject, email_body) = match input.email_notification {
        Some(n) => (n.email_subject, n.email_body),
        None => (None, None),
    };
    Ok(NewRecipient {
        recipient_id,
        kind,
        routing_order,
        name,
        email,
        client_user_id: input.client_user_id.filter(|s| !s.is_empty()),
        access_code: input.access_code.filter(|s| !s.is_empty()).map(Secret),
        note: input.note,
        email_subject,
        email_body,
    })
}

/// The shape rule of plan Task 9: at most [`MAX_EMAIL_LEN`] bytes, no
/// white space or control character, exactly one `@`, a local part that is
/// not empty, and a domain with a dot whose labels are not empty.
pub fn email_is_valid(email: &str) -> bool {
    if email.is_empty() || email.len() > MAX_EMAIL_LEN {
        return false;
    }
    if email.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let mut parts = email.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !local.is_empty() && domain.contains('.') && domain.split('.').all(|label| !label.is_empty())
}

// ------------------------------------------------------------ responses

/// The contract's `EnvelopeRecipients`: the three lists, always present,
/// the count, and the current routing order once the envelope has one. The
/// lists hold the envelope's recipients, or with [`RecipientItem`] one entry
/// per recipient of the request; the count and the order are the envelope's
/// either way.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipientsResponse<R = RecipientResponse> {
    pub signers: Vec<R>,
    pub carbon_copies: Vec<R>,
    pub certified_deliveries: Vec<R>,
    pub recipient_count: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_routing_order: Option<String>,
}

/// One recipient as the contract's `signer`, `carbonCopy` and
/// `certifiedDelivery` share it. `accessCode` is `"[omitted]"` when a code
/// is set, and absent otherwise.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipientResponse {
    pub recipient_id: String,
    pub recipient_id_guid: String,
    pub recipient_type: String,
    pub name: String,
    pub email: String,
    pub routing_order: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email_notification: Option<EmailNotificationResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_date_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivered_date_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_date_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declined_date_time: Option<String>,
}

/// A recipient of a request: as stored, or why it was not applied.
pub type RecipientItem = Item<RecipientResponse, FailedRecipient>;

/// A recipient of a request that was not added or removed.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailedRecipient {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipient_id: Option<String>,
    pub error_details: ErrorDetails,
}

/// The contract's `recipientsUpdateSummary`: one result per recipient of the
/// request.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipientsUpdateSummary {
    pub recipient_update_results: Vec<RecipientUpdateResponse>,
}

/// The contract's `recipientUpdateResponse`: the GUID when the envelope has
/// the recipient, the error when the update failed.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipientUpdateResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipient_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipient_id_guid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_details: Option<ErrorDetails>,
}

/// The contract's `recipientEmailNotification`: subject and body.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailNotificationResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email_subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email_body: Option<String>,
}

/// The contract's `recipientType` of each kind.
pub fn recipient_type(kind: RecipientKind) -> &'static str {
    match kind {
        RecipientKind::Signer => "signer",
        RecipientKind::CarbonCopy => "carboncopy",
        RecipientKind::CertifiedDelivery => "certifieddelivery",
    }
}

/// The stored recipients as `EnvelopeRecipients`, each list in the store's
/// order (routing order, then recipient ID).
pub fn response(
    rows: &[RecipientRow],
    current_routing_order: Option<u32>,
) -> Result<RecipientsResponse, ApiError> {
    let mut all = Vec::with_capacity(rows.len());
    for row in rows {
        all.push((row.kind, recipient_response(row)?));
    }
    Ok(listed(all, rows.len(), current_routing_order))
}

/// `all` in the list of each one's type, in order; `count` and
/// `current_routing_order` are the envelope's.
fn listed<R>(
    all: Vec<(RecipientKind, R)>,
    count: usize,
    current_routing_order: Option<u32>,
) -> RecipientsResponse<R> {
    let mut out = RecipientsResponse {
        signers: Vec::new(),
        carbon_copies: Vec::new(),
        certified_deliveries: Vec::new(),
        recipient_count: count.to_string(),
        current_routing_order: current_routing_order.map(|o| o.to_string()),
    };
    for (kind, recipient) in all {
        match kind {
            RecipientKind::Signer => out.signers.push(recipient),
            RecipientKind::CarbonCopy => out.carbon_copies.push(recipient),
            RecipientKind::CertifiedDelivery => out.certified_deliveries.push(recipient),
        }
    }
    out
}

/// One stored recipient. The access code's hash never leaves the row.
pub fn recipient_response(row: &RecipientRow) -> Result<RecipientResponse, ApiError> {
    let email_notification = (row.email_subject.is_some() || row.email_body.is_some()).then(|| {
        EmailNotificationResponse {
            email_subject: row.email_subject.clone(),
            email_body: row.email_body.clone(),
        }
    });
    Ok(RecipientResponse {
        recipient_id: row.recipient_id.to_string(),
        recipient_id_guid: row.recipient_id_guid.to_string(),
        recipient_type: recipient_type(row.kind).to_owned(),
        name: row.name.clone(),
        email: row.email.clone(),
        routing_order: row.routing_order.to_string(),
        status: row.status.as_str().to_owned(),
        client_user_id: row.client_user_id.clone(),
        access_code: row.access_code_hash.as_ref().map(|_| OMITTED.to_owned()),
        note: row.note.clone(),
        email_notification,
        sent_date_time: opt_date_time(row.sent_at)?,
        delivered_date_time: opt_date_time(row.delivered_at)?,
        signed_date_time: opt_date_time(row.completed_at)?,
        declined_date_time: opt_date_time(row.declined_at)?,
    })
}

// ----------------------------------------------------------- operations

/// `Recipients_GetRecipients`: the envelope's recipients. The query
/// parameters the contract lists are ignored.
pub async fn get_recipients(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
) -> Result<Json<RecipientsResponse>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let target = Target::new(&state, &caller, envelope_id, None);
    let fresh = Fresh::load(&target).await?;
    response(&fresh.recipients, fresh.envelope.current_routing_order).map(Json)
}

/// `Recipients_PostRecipients`: adds recipients (module documentation).
/// Answers `201` with each recipient of the request.
pub async fn add_recipients(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<(StatusCode, Json<RecipientsResponse<RecipientItem>>), ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let client_ip = client_ip(&req);
    let input = read_recipients(req).await?;
    let mut seen = HashSet::new();
    let mut checked = Vec::new();
    for (kind, recipient) in input.by_kind() {
        let named = Named::new(kind, recipient.recipient_id.as_deref(), &mut seen);
        let new = named.id().and_then(|_| check_one(kind, recipient));
        checked.push((named, new));
    }
    check_count(&checked)?;

    let mut target = Target::new(&state, &caller, envelope_id, client_ip);
    Fresh::load(&target).await?.check_open()?;
    let mut items = Vec::with_capacity(checked.len());
    for (named, new) in checked {
        let row = match new {
            Ok(mut new) => {
                let hash = hash_given(new.access_code.take()).await?;
                Ok(new_row(envelope_id, new, hash))
            }
            Err(e) => Err(e),
        };
        items.push((named, row));
    }
    target.stamp();
    let answer = write_envelope(&target, Retry::Fresh, |fresh: &Fresh| {
        add(&items, fresh, target.now)
    })
    .await?;
    Ok((StatusCode::CREATED, Json(answer)))
}

/// `Recipients_PutRecipients`: changes recipients the envelope has, and adds
/// to a draft those it does not have (module documentation). A field absent
/// from a change keeps its value.
pub async fn update_recipients(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<RecipientsUpdateSummary>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let client_ip = client_ip(&req);
    let input = read_recipients(req).await?;
    let mut seen = HashSet::new();
    let mut checked = Vec::new();
    for (kind, recipient) in input.by_kind() {
        let named = Named::new(kind, recipient.recipient_id.as_deref(), &mut seen);
        let own = named
            .id()
            .and_then(|id| check_change(id, recipient.clone()));
        let new = named.id().and_then(|_| check_one(kind, recipient));
        checked.push((named, own, new));
    }
    check_count(&checked)?;

    let mut target = Target::new(&state, &caller, envelope_id, client_ip);
    Fresh::load(&target).await?.check_open()?;
    let mut items = Vec::with_capacity(checked.len());
    for (named, own, mut new) in checked {
        let (mut own, code) = match own {
            Ok((own, code)) => (Ok(own), code),
            Err(e) => (Err(e), None),
        };
        // Both hold the one code of the item: it is hashed once.
        let new_code = new.as_mut().ok().and_then(|new| new.access_code.take());
        let hash = hash_given(code.or(new_code)).await?;
        if let (Ok(own), Some(hash)) = (&mut own, &hash) {
            own.access_code = CodeChange::Set(hash.clone());
        }
        let new = new.map(|new| new_row(envelope_id, new, hash));
        items.push(UpdateItem { named, own, new });
    }
    target.stamp();
    let summary = write_envelope(&target, Retry::Fresh, |fresh: &Fresh| {
        update(&items, fresh, target.now)
    })
    .await?;
    Ok(Json(summary))
}

/// `Recipients_DeleteRecipients`: removes the recipients the body lists, by
/// ID alone, whatever list each is in. Answers with each as it was.
pub async fn remove_recipients(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<RecipientsResponse<RecipientItem>>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let client_ip = client_ip(&req);
    let input: RecipientsInput<RecipientRef> = parse_json(&optional_json_body(req).await?)?;
    let mut seen = HashSet::new();
    let items: Vec<Named> = input
        .by_kind()
        .into_iter()
        .map(|(kind, r)| Named::new(kind, r.recipient_id.as_deref(), &mut seen))
        .collect();
    check_count(&items)?;

    let target = Target::new(&state, &caller, envelope_id, client_ip);
    let answer = write_envelope(&target, Retry::Fresh, |fresh: &Fresh| {
        remove(&items, fresh, target.now)
    })
    .await?;
    Ok(Json(answer))
}

/// `Recipients_DeleteRecipient`: removes the recipient of the path. An ID
/// that is not valid or not in the envelope is `INVALID_RECIPIENT_ID`; a body
/// is not read.
pub async fn remove_recipient(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<RecipientsResponse>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let recipient_id = path_param(&params, RECIPIENT_ID_PARAM)?;
    let target = Target::new(&state, &caller, envelope_id, client_ip(&req));
    drop(req);
    let answer = write_envelope(&target, Retry::Fresh, |fresh: &Fresh| {
        remove_one(recipient_id, fresh, target.now)
    })
    .await?;
    Ok(Json(answer))
}

/// The recipients of a `POST` or `PUT`. A field of spec §8.8 that is not
/// built is refused by name first.
async fn read_recipients(req: Request) -> Result<RecipientsInput, ApiError> {
    let raw = optional_json_body(req).await?;
    check_recipients_fields(&raw)?;
    parse_json(&raw)
}

/// A recipient of a request: the type of the list it came in, and its ID.
struct Named {
    kind: RecipientKind,
    /// The ID as the answer shows it on a failed item.
    shown: Option<String>,
    id: Result<u32, ApiError>,
    /// An earlier recipient of the request has the same ID.
    repeated: bool,
}

impl Named {
    /// `seen` holds the valid IDs of the recipients before it.
    fn new(kind: RecipientKind, raw: Option<&str>, seen: &mut HashSet<u32>) -> Named {
        let id = checked_id(raw.unwrap_or_default());
        let repeated = matches!(&id, Ok(id) if !seen.insert(*id));
        Named {
            kind,
            shown: failed_id(raw),
            id,
            repeated,
        }
    }

    /// The ID, if it is valid and the first of its kind in the request.
    fn id(&self) -> Result<u32, ApiError> {
        if self.repeated {
            return Err(ApiError::EnvelopeHasDuplicateRecipients);
        }
        self.id.clone()
    }

    /// The answer's entry when this recipient failed with `error`.
    fn failed(&self, error: &ApiError) -> Result<RecipientItem, ApiError> {
        Ok(Item::Failed(FailedRecipient {
            recipient_id: self.shown.clone(),
            error_details: ErrorDetails::of_item(error)?,
        }))
    }
}

/// The hash of an access code, if one was given.
async fn hash_given(code: Option<Secret>) -> Result<Option<Secret>, ApiError> {
    match code {
        Some(code) => hash_access_code(code).await.map(Some),
        None => Ok(None),
    }
}

/// The row of a new recipient. Its status and times are the state's when it
/// is written.
fn new_row(
    envelope_id: EnvelopeId,
    new: NewRecipient,
    access_code_hash: Option<Secret>,
) -> RecipientRow {
    RecipientRow {
        envelope_id,
        recipient_id: new.recipient_id,
        recipient_id_guid: RecipientIdGuid::new(),
        kind: new.kind,
        routing_order: new.routing_order,
        name: new.name,
        email: new.email,
        client_user_id: new.client_user_id,
        access_code_hash,
        note: new.note,
        email_subject: new.email_subject,
        email_body: new.email_body,
        status: RecipientStatus::Created,
        sent_at: None,
        delivered_at: None,
        completed_at: None,
        declined_at: None,
    }
}

/// What an update does to a recipient's access code.
enum CodeChange {
    Keep,
    Clear,
    /// The hash of the new code, never the code.
    Set(Secret),
}

/// The fields of a recipient an update gives; `None` keeps the stored one.
struct RecipientChange {
    routing_order: Option<u32>,
    name: Option<String>,
    email: Option<String>,
    /// Empty: cleared.
    client_user_id: Option<String>,
    access_code: CodeChange,
    note: Option<String>,
    email_subject: Option<String>,
    email_body: Option<String>,
}

/// The given fields of recipient `recipient_id`, checked as [`check_one`]
/// checks them, and a new access code that is still to be hashed. A client
/// sends back what a `GET` gave it, so a code of [`OMITTED`] keeps the stored
/// one; an empty one clears it.
fn check_change(
    recipient_id: u32,
    input: RecipientInput,
) -> Result<(RecipientChange, Option<Secret>), ApiError> {
    if input.require_id_lookup == Some(true) {
        return Err(ApiError::InvalidRequestParameter);
    }
    if input.name.as_ref().is_some_and(|n| n.trim().is_empty()) {
        return Err(ApiError::InvalidRequestParameter);
    }
    if input.email.as_ref().is_some_and(|e| !email_is_valid(e)) {
        return Err(ApiError::InvalidEmailAddressForRecipient {
            recipient_id: recipient_id.to_string(),
        });
    }
    let routing_order = match input.routing_order.as_deref() {
        None | Some("") => None,
        Some(raw) => Some(caller_id(raw).map_err(|_| ApiError::InvalidRequestParameter)?),
    };
    let (access_code, new_code) = match input.access_code {
        None => (CodeChange::Keep, None),
        Some(code) if code == OMITTED => (CodeChange::Keep, None),
        Some(code) if code.is_empty() => (CodeChange::Clear, None),
        // Set once it is hashed.
        Some(code) => (CodeChange::Keep, Some(Secret(code))),
    };
    let (email_subject, email_body) = match input.email_notification {
        Some(n) => (n.email_subject, n.email_body),
        None => (None, None),
    };
    let change = RecipientChange {
        routing_order,
        name: input.name,
        email: input.email,
        client_user_id: input.client_user_id,
        access_code,
        note: input.note,
        email_subject,
        email_body,
    };
    Ok((change, new_code))
}

impl RecipientChange {
    /// `row` with the given fields. Its routing order is the state's, so it
    /// is not set here.
    fn applied_to(&self, row: &RecipientRow) -> RecipientRow {
        let mut next = row.clone();
        if let Some(name) = &self.name {
            next.name = name.clone();
        }
        if let Some(email) = &self.email {
            next.email = email.clone();
        }
        if let Some(id) = &self.client_user_id {
            next.client_user_id = Some(id.clone()).filter(|id| !id.is_empty());
        }
        match &self.access_code {
            CodeChange::Keep => {}
            CodeChange::Clear => next.access_code_hash = None,
            CodeChange::Set(hash) => next.access_code_hash = Some(hash.clone()),
        }
        if self.note.is_some() {
            next.note = self.note.clone();
        }
        if self.email_subject.is_some() {
            next.email_subject = self.email_subject.clone();
        }
        if self.email_body.is_some() {
            next.email_body = self.email_body.clone();
        }
        next
    }
}

/// A recipient of an update, checked both ways: only the write knows whether
/// the envelope has it.
struct UpdateItem {
    named: Named,
    /// What it changes of a recipient the envelope has.
    own: Result<RecipientChange, ApiError>,
    /// Its row, if it is added.
    new: Result<RecipientRow, ApiError>,
}

/// What an update does with one of its recipients.
enum Decided<'a> {
    /// Changes the stored row.
    Change(&'a RecipientRow, &'a RecipientChange),
    /// Adds the row.
    Add(&'a RecipientRow),
}

/// `action` on `state`. The inner error is the one item's; the outer one,
/// `ENVELOPE_IS_INCOMPLETE`, the whole call's.
fn step(
    state: &EnvelopeState,
    action: &Action,
    now: OffsetDateTime,
) -> Result<Result<Transition, ApiError>, ApiError> {
    match apply(state, action, now) {
        Ok(next) => Ok(Ok(next)),
        Err(e @ TransitionError::Incomplete) => Err(transition_error(e)),
        Err(e) => Ok(Err(transition_error(e))),
    }
}

/// The envelope's recipient `recipient_id`, or `UNKNOWN_ENVELOPE_RECIPIENT`.
fn known(fresh: &Fresh, recipient_id: u32) -> Result<&RecipientRow, ApiError> {
    fresh
        .recipients
        .iter()
        .find(|row| row.recipient_id == recipient_id)
        .ok_or_else(|| ApiError::UnknownEnvelopeRecipient {
            recipient_id: recipient_id.to_string(),
        })
}

/// Adds the recipient `row` to `change`. One that would be beyond the
/// [`MAX_ITEMS`] of the envelope is `INVALID_REQUEST_PARAMETER`. The errors
/// are those of [`step`].
fn add_row(
    change: &mut Change<()>,
    row: &RecipientRow,
    now: OffsetDateTime,
) -> Result<Result<(), ApiError>, ApiError> {
    let order = Some(row.routing_order);
    let recipient = RecipientState::new(row.recipient_id, row.kind, order);
    let next = match step(&change.state, &Action::AddRecipient(recipient), now)? {
        Ok(next) => next,
        Err(e) => return Ok(Err(e)),
    };
    if next.state.recipients.len() > MAX_ITEMS {
        return Ok(Err(ApiError::InvalidRequestParameter));
    }
    change.take(next);
    change.recipients_added.push(row.clone());
    Ok(Ok(()))
}

/// Adds the recipients of `items` that can be added.
fn add(
    items: &[(Named, Result<RecipientRow, ApiError>)],
    fresh: &Fresh,
    now: OffsetDateTime,
) -> Result<Change<RecipientsResponse<RecipientItem>>, ApiError> {
    fresh.check_open()?;
    let mut change = fresh.unchanged();
    let mut outcomes = Vec::with_capacity(items.len());
    for (_, new) in items {
        outcomes.push(match new {
            Ok(row) => add_row(&mut change, row, now)?.map(|()| row),
            Err(e) => Err(e.clone()),
        });
    }

    // As stored: a later recipient of the request may have moved the order.
    let mut all = Vec::with_capacity(items.len());
    for ((named, _), outcome) in items.iter().zip(outcomes) {
        let item = match outcome {
            Ok(row) => {
                let state = change
                    .state
                    .recipients
                    .iter()
                    .find(|s| s.recipient_id == row.recipient_id)
                    .ok_or_else(|| ApiError::internal("recipients", &"a recipient has no state"))?;
                Item::Applied(recipient_response(&routed(row, state))?)
            }
            Err(e) => named.failed(&e)?,
        };
        all.push((named.kind, item));
    }
    let answer = listed_after(all, &change.state);
    Ok(change.with(answer))
}

/// [`listed`], with the count and the order the envelope has in `state`.
fn listed_after<R>(all: Vec<(RecipientKind, R)>, state: &EnvelopeState) -> RecipientsResponse<R> {
    listed(all, state.recipients.len(), state.current_routing_order)
}

/// Changes the recipients of `items` that can be changed, and adds to a draft
/// those it does not have. One that stays as it is, in its fields and in the
/// envelope's state, is neither written nor audited, but is refused like any
/// other when it may not change.
fn update(
    items: &[UpdateItem],
    fresh: &Fresh,
    now: OffsetDateTime,
) -> Result<Change<RecipientsUpdateSummary>, ApiError> {
    fresh.check_open()?;
    let mut change = fresh.unchanged();
    let mut results = Vec::with_capacity(items.len());
    for item in items {
        let error = match decide(item, fresh) {
            Ok(Decided::Add(row)) => add_row(&mut change, row, now)?.err(),
            Ok(Decided::Change(row, own)) => {
                let action = Action::ChangeRecipient {
                    recipient_id: row.recipient_id,
                    routing_order: own.routing_order,
                };
                match step(&change.state, &action, now)? {
                    Ok(next) => {
                        let after = own.applied_to(row);
                        let differs = after != *row;
                        if differs || next.state != change.state {
                            change.take(next);
                        }
                        if differs {
                            change.recipients_changed.push(after);
                        }
                        None
                    }
                    Err(e) => Some(e),
                }
            }
            Err(e) => Some(e),
        };
        // Of a stored recipient, or of one this request has added.
        let row = item.named.id.as_ref().ok().and_then(|id| {
            let mut rows = fresh.recipients.iter().chain(&change.recipients_added);
            rows.find(|row| row.recipient_id == *id)
        });
        results.push(RecipientUpdateResponse {
            recipient_id: item.named.shown.clone(),
            recipient_id_guid: row.map(|row| row.recipient_id_guid.to_string()),
            error_details: error.as_ref().map(ErrorDetails::of_item).transpose()?,
        });
    }
    Ok(change.with(RecipientsUpdateSummary {
        recipient_update_results: results,
    }))
}

/// What becomes of an item of an update, or why nothing does: its ID, then of
/// a recipient the envelope has its type and its fields. One it does not have
/// is new to a draft, with the errors of a new one, and unknown to any other
/// envelope.
fn decide<'a>(item: &'a UpdateItem, fresh: &'a Fresh) -> Result<Decided<'a>, ApiError> {
    let row = match known(fresh, item.named.id()?) {
        Ok(row) => row,
        Err(_) if fresh.envelope.status == EnvelopeStatus::Created => {
            return item.new.as_ref().map(Decided::Add).map_err(Clone::clone);
        }
        Err(unknown) => return Err(unknown),
    };
    if row.kind != item.named.kind {
        return Err(ApiError::InvalidRequestParameter);
    }
    match &item.own {
        Ok(own) => Ok(Decided::Change(row, own)),
        Err(e) => Err(e.clone()),
    }
}

/// Removes the recipients of `items` that can be removed.
fn remove(
    items: &[Named],
    fresh: &Fresh,
    now: OffsetDateTime,
) -> Result<Change<RecipientsResponse<RecipientItem>>, ApiError> {
    fresh.check_open()?;
    let mut change = fresh.unchanged();
    let mut all = Vec::with_capacity(items.len());
    for named in items {
        let item = match named.id().and_then(|id| known(fresh, id)) {
            Ok(row) => {
                let recipient_id = row.recipient_id;
                let action = Action::RemoveRecipient { recipient_id };
                match step(&change.state, &action, now)? {
                    Ok(next) => {
                        change.take(next);
                        change.recipients_removed.push(recipient_id);
                        Item::Applied(recipient_response(row)?)
                    }
                    Err(e) => named.failed(&e)?,
                }
            }
            Err(e) => named.failed(&e)?,
        };
        all.push((named.kind, item));
    }
    let answer = listed_after(all, &change.state);
    Ok(change.with(answer))
}

/// Removes the recipient the path names with `raw`; every error is the
/// call's.
fn remove_one(
    raw: &str,
    fresh: &Fresh,
    now: OffsetDateTime,
) -> Result<Change<RecipientsResponse>, ApiError> {
    fresh.check_open()?;
    let recipient_id = checked_id(raw)?;
    let Ok(row) = known(fresh, recipient_id) else {
        return Err(ApiError::InvalidRecipientId {
            recipient_id: shown_id(raw),
        });
    };
    let mut change = fresh.unchanged();
    let action = Action::RemoveRecipient { recipient_id };
    let next = step(&change.state, &action, now)??;
    change.take(next);
    change.recipients_removed.push(recipient_id);
    let answer = listed_after(vec![(row.kind, recipient_response(row)?)], &change.state);
    Ok(change.with(answer))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn input(value: serde_json::Value) -> RecipientInput {
        serde_json::from_value(value).unwrap()
    }

    fn signer(id: serde_json::Value) -> RecipientInput {
        input(json!({"recipientId": id, "name": "A", "email": "a@example.test"}))
    }

    #[test]
    fn recipients_input_accepts_unknown_fields() {
        let r: RecipientsInput = serde_json::from_value(json!({
            "signers": [],
            "recipientCount": "0",
            "seals": [],
        }))
        .unwrap();
        assert!(r.signers.unwrap().is_empty());
    }

    #[test]
    fn recipient_ref_accepts_unknown_fields() {
        // Any type in a field that is not read.
        let all: RecipientsInput<RecipientRef> = serde_json::from_value(json!({
            "carbonCopies": [{"recipientId": 2, "name": 7, "routingOrder": {}}],
            "signers": [{"email": []}],
        }))
        .unwrap();
        let got: Vec<_> = all
            .by_kind()
            .into_iter()
            .map(|(kind, r)| (kind, r.recipient_id))
            .collect();
        assert_eq!(
            got,
            vec![
                (RecipientKind::Signer, None),
                (RecipientKind::CarbonCopy, Some("2".to_owned())),
            ]
        );
    }

    #[test]
    fn a_change_holds_what_was_given() {
        let check = |v| check_change(3, input(v));
        let (own, code) = check(json!({"recipientId": "3", "routingOrder": ""})).unwrap();
        assert!(own.name.is_none() && own.email.is_none() && own.routing_order.is_none());
        assert!(matches!(own.access_code, CodeChange::Keep) && code.is_none());
        for (sent, clears, hashed) in [
            (OMITTED, false, None),
            ("", true, None),
            ("new", false, Some(Secret("new".to_owned()))),
        ] {
            let (own, code) = check(json!({ "accessCode": sent })).unwrap();
            assert_eq!(matches!(own.access_code, CodeChange::Clear), clears);
            assert!(!matches!(own.access_code, CodeChange::Set(_)));
            assert_eq!(code, hashed);
        }
        for (body, error) in [
            (json!({"name": " "}), ApiError::InvalidRequestParameter),
            (
                json!({"routingOrder": "0"}),
                ApiError::InvalidRequestParameter,
            ),
            (
                json!({"requireIdLookup": true}),
                ApiError::InvalidRequestParameter,
            ),
            (
                json!({"email": ""}),
                ApiError::InvalidEmailAddressForRecipient {
                    recipient_id: "3".to_owned(),
                },
            ),
        ] {
            assert_eq!(check(body).err(), Some(error));
        }
    }

    #[test]
    fn recipient_input_accepts_unknown_fields() {
        let r = input(json!({
            "recipientId": 1,
            "routingOrder": "2",
            "tabs": {"signHereTabs": [{"xPosition": "1"}]},
            "requireIdLookup": "false",
            "clientUserId": 1000,
        }));
        assert_eq!(r.recipient_id.as_deref(), Some("1"));
        assert_eq!(r.routing_order.as_deref(), Some("2"));
        assert_eq!(r.client_user_id.as_deref(), Some("1000"));
        assert_eq!(r.require_id_lookup, Some(false));
    }

    #[test]
    fn email_notification_input_accepts_unknown_fields() {
        let n: EmailNotificationInput = serde_json::from_value(json!({
            "emailSubject": "S",
            "supportedLanguage": "en",
        }))
        .unwrap();
        assert_eq!(n.email_subject.as_deref(), Some("S"));
    }

    #[test]
    fn recipient_input_debug_hides_access_code() {
        let r = input(json!({"recipientId": "1", "accessCode": "CODE-MARKER-31337"}));
        let shown = format!("{r:?}");
        assert!(!shown.contains("CODE-MARKER"), "{shown}");
        assert!(shown.contains(OMITTED), "{shown}");
        let checked = check_one(
            RecipientKind::Signer,
            input(json!({
                "recipientId": "1", "name": "A", "email": "a@example.test",
                "accessCode": "CODE-MARKER-31337",
            })),
        )
        .unwrap();
        let shown = format!("{checked:?}");
        assert!(!shown.contains("CODE-MARKER"), "{shown}");
    }

    #[test]
    fn recipient_checks() {
        let ok = check_one(RecipientKind::Signer, signer(json!(7))).unwrap();
        assert_eq!((ok.recipient_id, ok.routing_order), (7, 1));
        // A bad ID: digits are repeated, other text is not.
        for (raw, shown) in [
            (json!("0"), "0".to_owned()),
            (json!("x<y>"), crate::model::ID_NOT_SHOWN.to_owned()),
            (json!(""), crate::model::ID_NOT_SHOWN.to_owned()),
            (
                json!("9".repeat(80)),
                "9".repeat(crate::model::MAX_SHOWN_ID),
            ),
        ] {
            assert_eq!(
                check_one(RecipientKind::Signer, signer(raw)).unwrap_err(),
                ApiError::InvalidRecipientId {
                    recipient_id: shown
                }
            );
        }
        let refused = |v| check_one(RecipientKind::CarbonCopy, input(v)).unwrap_err();
        assert_eq!(
            refused(json!({"recipientId": "1", "email": "a@example.test"})),
            ApiError::InvalidRequestParameter
        );
        assert_eq!(
            refused(json!({"recipientId": "1", "name": "A", "email": "a@x"})),
            ApiError::InvalidEmailAddressForRecipient {
                recipient_id: "1".into()
            }
        );
        assert_eq!(
            refused(
                json!({"recipientId": "1", "name": "A", "email": "a@example.test",
                           "routingOrder": "0"})
            ),
            ApiError::InvalidRequestParameter
        );
        assert_eq!(
            refused(
                json!({"recipientId": "1", "name": "A", "email": "a@example.test",
                           "requireIdLookup": "true"})
            ),
            ApiError::InvalidRequestParameter
        );
    }

    #[test]
    fn duplicate_ids_across_types_refused() {
        let all: RecipientsInput = serde_json::from_value(json!({
            "signers": [{"recipientId": "1", "name": "A", "email": "a@example.test"}],
            "carbonCopies": [{"recipientId": 1, "name": "B", "email": "b@example.test"}],
        }))
        .unwrap();
        assert_eq!(
            check_new(Some(all)).unwrap_err(),
            ApiError::EnvelopeHasDuplicateRecipients
        );
    }

    #[test]
    fn email_shapes() {
        for good in ["a@example.test", "a.b+c@sub.example.test"] {
            assert!(email_is_valid(good), "{good}");
        }
        let long = format!("{}@example.test", "a".repeat(MAX_EMAIL_LEN));
        for bad in [
            "",
            "a",
            "@example.test",
            "a@example",
            "a@@example.test",
            "a@b@example.test",
            "a b@example.test",
            "a@example.test\n",
            "a@.test",
            "a@example.",
            "a@example..test",
            long.as_str(),
        ] {
            assert!(!email_is_valid(bad), "{bad:?}");
        }
    }
}
