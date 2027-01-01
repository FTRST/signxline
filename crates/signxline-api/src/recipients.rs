//! Recipients (spec §8.3, plan Task 9): the recipients of an envelope
//! definition, parsed and checked, the `EnvelopeRecipients` shape, and the
//! operations on `…/recipients`.
//!
//! The types are `signers`, `carbonCopies` and `certifiedDeliveries`;
//! `recipientId` is the caller's, a positive integer checked by
//! [`caller_id`] and unique in the envelope; `recipientIdGuid` is ours;
//! A draft role can stand in for a name or address. An `accessCode` is hashed
//! before it is stored and is only ever answered as `"[omitted]"` (D-0134);
//! `requireIdLookup=true` is refused. An envelope has at most [`MAX_ITEMS`]
//! recipients; one more is `INVALID_REQUEST_PARAMETER`.
//!
//! **Tabs** (Plan 1.4b Task 9b, [`crate::tabs`]). A signer's `tabs` are read
//! and refused as `crate::tabs` says: what it refuses for the whole call
//! fails the call; an error of a tab item fails its recipient, which is then
//! neither added nor changed. A carbon copy's non-empty tabs fail it; a
//! certified delivery's are ignored. Tabs are checked inside the write's
//! transaction, on the envelope's tabs and pages read there, and written
//! with an audit event `add_tabs` naming them by `tabId` and type. An
//! update leaves out the tabs the recipient holds already (plan reading 6).
//!
//! **Tabs after the send** (Plan 1.4b Task 9d, spec §5.7, §9.4). Only a
//! recipient still `created`, as it is after its own add or change, takes
//! tabs; for any other an item with tabs left to add is
//! `ENVELOPE_INVALID_STATUS`, and one whose tabs are all held passes. When
//! the envelope is no longer a draft and the request has tabs, the call
//! first reads the envelope (rolled back), decides its items on it one by
//! one, and places each holder's tabs inline with no transaction open
//! ([`crate::tabs::place_after_send`]); an item whose placement fails
//! fails, and the items after it are decided without it. Then one write at
//! the version of that read ([`Retry::Never`]) decides the items again and
//! takes each item's tab rows, or its error, from that placement, never
//! planning them anew (tab IDs are made by each plan); an item decided
//! otherwise than on the first read is a server fault. A concurrent change
//! fails the whole call with `ENVELOPE_INVALID_STATUS`, nothing of it stored.
//!
//! **Add, update, remove.** The whole call fails when the envelope is not
//! visible, is completed, declined, voided or a draft in the recycle bin, or
//! when the last recipient who can act would go, or the request names more
//! than [`MAX_ITEMS`] recipients. Any other error is one item's: the answer
//! names it on that item, and the others are committed.
//! An update of a draft adds a recipient the envelope does not have, with the
//! checks and the errors of an add; once the envelope is sent, such a
//! recipient is `UNKNOWN_ENVELOPE_RECIPIENT`, whatever its fields are. A change
//! of one who has opened, signed or declined is `RECIPIENT_UPDATE_FAILED`.
//! Each item is decided by the core state machine on the state the items
//! before it left, inside the write's transaction (`write.rs`), so a write
//! that runs again decides again. An ID a request names twice is refused the
//! second time, whatever became of the first. Access codes are hashed before
//! that transaction, and only once a first read showed that the caller may
//! change the envelope: nobody makes the server hash for another's envelope.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::rejection::{QueryRejection, RawPathParamsRejection};
use axum::extract::{Query, RawPathParams, Request, State};
use axum::http::StatusCode;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use signxline_core::envelope::{
    Action, EnvelopeState, EnvelopeStatus, RecipientKind, RecipientState, RecipientStatus,
    Transition, TransitionError, apply, caller_id,
};
use signxline_core::{AccountId, EnvelopeId, RecipientIdGuid, Secret};
use signxline_store::{EnvelopeKind, Host, RecipientRow, Tx};
use time::OffsetDateTime;

use crate::account_settings::{Rules, rules};
use crate::envelopes::{
    client_ip, hash_access_code, optional_json_body, path_envelope_id, path_param, store_error,
    transition_error,
};
use crate::error::{ApiError, ErrorDetails};
use crate::fields::check_recipients_fields_of;
use crate::guard::Caller;
use crate::hosted::{MAX_TEXT, match_host};
use crate::json::Body;
use crate::model::{
    Item, MAX_ITEMS, check_count, failed_id, opt_date_time, opt_str_or_bool, opt_str_or_num,
    opt_strs_or_nums, shown_id,
};
use crate::names::{ContractType, RequestBody};
use crate::state::ApiState;
use crate::tabs::{
    EnvelopeTabs, ParsedTabs, PlacedTabs, SentEnvelope, TOOLTIP_FIELD, check_request_count,
    count_of, place_after_send, recipient_tabs,
};
use crate::write::{
    Change, Fresh, Held, Retry, Target, routed, write_envelope, write_envelope_with,
};

/// The path parameter that names a recipient.
pub(crate) const RECIPIENT_ID_PARAM: &str = "recipientId";

pub use signxline_core::email::{MAX_EMAIL_LEN, email_is_valid};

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
    pub in_person_signers: Option<Vec<R>>,
    #[serde(default)]
    pub carbon_copies: Option<Vec<R>>,
    #[serde(default)]
    pub certified_deliveries: Option<Vec<R>>,
}

impl<R: DeserializeOwned + Default> RequestBody for RecipientsInput<R> {
    const CONTRACT: ContractType = ContractType::EnvelopeRecipients;
}

/// The lists of the contract that are built. A guest who signs in person has a
/// list of their own, but signs like any signer (D-0256).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum List {
    Signers,
    InPerson,
    CarbonCopies,
    CertifiedDeliveries,
}

impl List {
    fn kind(self) -> RecipientKind {
        match self {
            List::Signers | List::InPerson => RecipientKind::Signer,
            List::CarbonCopies => RecipientKind::CarbonCopy,
            List::CertifiedDeliveries => RecipientKind::CertifiedDelivery,
        }
    }

    fn of(row: &RecipientRow) -> List {
        match row.kind {
            RecipientKind::Signer if row.host.is_some() => List::InPerson,
            RecipientKind::Signer => List::Signers,
            RecipientKind::CarbonCopy => List::CarbonCopies,
            RecipientKind::CertifiedDelivery => List::CertifiedDeliveries,
        }
    }
}

/// What is read of a recipient, told that it came in `inPersonSigners`.
pub trait Listed {
    fn in_person(self) -> Self;
}

impl Listed for RecipientRef {
    fn in_person(self) -> Self {
        self
    }
}

impl Listed for RecipientInput {
    /// The guest is who signs: `name` and `email` say nothing here.
    fn in_person(mut self) -> Self {
        self.hosted = true;
        self.phone_number = self
            .phone_number
            .filter(|v| crate::fields::asks(v).unwrap_or(true));
        self.name = self.signer_name.take();
        self.email = self.signer_email.take();
        self
    }
}

impl<R: Listed> RecipientsInput<R> {
    /// Every recipient with the list it came in: signers, in-person signers,
    /// carbon copies, then certified deliveries, each in the order sent.
    fn by_kind(self) -> Vec<(List, R)> {
        let signers = self.signers.into_iter().flatten();
        let guests = self.in_person_signers.into_iter().flatten();
        let mut all: Vec<_> = signers.map(|r| (List::Signers, r)).collect();
        all.extend(guests.map(|r| (List::InPerson, r.in_person())));
        for (list, given) in [
            (List::CarbonCopies, self.carbon_copies),
            (List::CertifiedDeliveries, self.certified_deliveries),
        ] {
            all.extend(given.into_iter().flatten().map(|r| (list, r)));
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
    #[serde(skip)]
    pub(crate) console_person: bool,
    pub delivery_method: Option<String>,
    pub phone_number: Option<Value>,
    pub additional_notifications: Option<Vec<Value>>,
    pub identity_verification: Option<Value>,
    pub id_check_configuration_name: Option<String>,
    pub sms_authentication: Option<Value>,
    pub phone_authentication: Option<Value>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    pub signing_group_id: Option<String>,
    pub role_name: Option<String>,
    #[serde(default, deserialize_with = "opt_strs_or_nums")]
    pub excluded_documents: Option<Vec<String>>,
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
    /// Kept on a template's recipient only (Plan 2.1 spec §4, §5.1).
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub template_required: Option<bool>,
    /// The recipient's tabs as the request sent them, read by
    /// [`crate::tabs`] (Plan 1.4b spec §5). `null` reads as absent.
    #[serde(default)]
    pub tabs: Option<Value>,
    /// These are read of an in-person signer only.
    #[serde(default)]
    pub host_name: Option<String>,
    #[serde(default)]
    pub host_email: Option<String>,
    #[serde(default)]
    pub signer_name: Option<String>,
    #[serde(default)]
    pub signer_email: Option<String>,
    #[serde(default)]
    pub in_person_signing_type: Option<String>,
    /// It came in `inPersonSigners`.
    #[serde(skip)]
    hosted: bool,
}

impl RecipientInput {
    fn group(
        &self,
        conditional: bool,
    ) -> Result<Option<signxline_store::SigningGroupId>, ApiError> {
        let Some(raw) = self.signing_group_id.as_ref().filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let bad = crate::signing_groups::bad_group;
        if self.hosted || conditional {
            return Err(bad(
                "A group cannot sign in person or be a conditional recipient.",
            ));
        }
        if self.email.as_ref().is_some_and(|s| !s.is_empty())
            || self.client_user_id.as_ref().is_some_and(|s| !s.is_empty())
        {
            return Err(bad("Leave email and clientUserId empty for a group."));
        }
        let id = raw
            .parse::<i64>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| bad("Expected a group ID."))?;
        Ok(Some(signxline_store::SigningGroupId(id)))
    }
    /// What the console says of a person.
    pub(crate) fn person(name: String, email: String, order: u32, code: Option<String>) -> Self {
        RecipientInput {
            console_person: true,
            name: Some(name),
            email: Some(email),
            routing_order: Some(order.to_string()),
            access_code: code,
            ..RecipientInput::default()
        }
    }

    /// What only a guest who signs in person has, checked.
    fn check_hosted(&self) -> Result<(), ApiError> {
        if !self.hosted {
            return Ok(());
        }
        if self
            .additional_notifications
            .as_ref()
            .is_some_and(|v| !v.is_empty())
        {
            return Err(ApiError::NotImplementedInThisRelease {
                field: "additionalNotifications",
            });
        }
        if self.phone_number.is_some() {
            return Err(ApiError::NotImplementedInThisRelease {
                field: "phoneNumber",
            });
        }
        match self.in_person_signing_type.as_deref() {
            None | Some("") => {}
            Some(way) if way.eq_ignore_ascii_case("inPersonSigner") => {}
            Some(way) if way.eq_ignore_ascii_case("notary") => {
                return Err(ApiError::NotImplementedInThisRelease {
                    field: "inPersonSigningType",
                });
            }
            Some(_) => return Err(ApiError::InvalidRequestParameter),
        }
        let long = |text: &Option<String>| {
            text.as_ref()
                .is_some_and(|text| text.chars().count() > MAX_TEXT)
        };
        // An application that signs its own people in needs no host.
        if self
            .client_user_id
            .as_ref()
            .is_some_and(|id| !id.is_empty())
            || long(&self.name)
            || long(&self.email)
        {
            return Err(ApiError::InvalidRequestParameter);
        }
        Ok(())
    }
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
            // The tabs hold values of the document: only whether any came.
            .field("tabs", &self.tabs.as_ref().map(|_| "(sent)"))
            .field("hosted", &self.hosted)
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
    pub(crate) contact: crate::phone::Contact,
    pub group: Option<signxline_store::SigningGroupId>,
    group_name: String,
    group_users: Vec<signxline_store::Member>,
    pub role_name: Option<String>,
    /// `templateRequired`, kept on a template's recipient only.
    pub template_required: Option<bool>,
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
    pub(crate) host: HostOf,
}

/// The host of a new recipient.
pub(crate) enum HostOf {
    None,
    /// As the request names them, still to be found ([`find_hosts`]).
    Asked {
        name: String,
        email: String,
    },
    Member(Host),
}

impl fmt::Debug for HostOf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            HostOf::None => "None",
            HostOf::Asked { .. } => "Asked",
            HostOf::Member(_) => "Member",
        })
    }
}

impl NewRecipient {
    /// The host for the row. One that nobody looked up is a fault, or the
    /// guest would become an ordinary signer.
    pub(crate) fn host(&self) -> Result<Option<Host>, ApiError> {
        match &self.host {
            HostOf::None => Ok(None),
            HostOf::Asked { .. } => Err(ApiError::internal("recipients", &"a host not looked up")),
            HostOf::Member(host) => Ok(Some(host.clone())),
        }
    }

    async fn find_host(&mut self, tx: &mut dyn Tx, account: AccountId) -> Result<(), ApiError> {
        if let HostOf::Asked { name, email } = &self.host {
            self.host = HostOf::Member(match_host(tx, account, name, email).await?);
        }
        Ok(())
    }
}

/// Finds the hosts of a definition's recipients.
pub(crate) async fn find_hosts(
    state: &ApiState,
    account: AccountId,
    recipients: &mut [NewRecipient],
) -> Result<(), ApiError> {
    if !recipients
        .iter()
        .any(|r| matches!(r.host, HostOf::Asked { .. }))
    {
        return Ok(());
    }
    let mut tx = state.store.begin().await.map_err(store_error)?;
    for r in recipients {
        r.find_host(&mut *tx, account).await?;
    }
    tx.rollback().await.map_err(store_error)
}

/// The recipients of a definition, checked, signers first, then in-person
/// signers, carbon
/// copies, then certified deliveries, each in the order sent. A
/// `recipientId` used twice, also across types, is
/// `ENVELOPE_HAS_DUPLICATE_RECIPIENTS`; more than [`MAX_ITEMS`] recipients
/// are `INVALID_REQUEST_PARAMETER`.
/// `slot` is a conditional signer, who may have no address.
pub fn check_new(
    input: Option<RecipientsInput>,
    slot: Option<u32>,
) -> Result<Vec<NewRecipient>, ApiError> {
    let Some(input) = input else {
        return Ok(Vec::new());
    };
    let all = input.by_kind();
    check_count(&all)?;
    let mut seen = HashSet::new();
    let mut checked = Vec::with_capacity(all.len());
    for (list, recipient) in all {
        let recipient = check_any(list.kind(), recipient, slot)?;
        if !seen.insert(recipient.recipient_id) {
            return Err(ApiError::EnvelopeHasDuplicateRecipients);
        }
        checked.push(recipient);
    }
    Ok(checked)
}

/// A request's `recipientId`, or `INVALID_RECIPIENT_ID`, which repeats the
/// ID only as [`shown_id`] allows.
pub(crate) fn checked_id(raw: &str) -> Result<u32, ApiError> {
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
    check_any(kind, input, None)
}

fn check_any(
    kind: RecipientKind,
    input: RecipientInput,
    slot: Option<u32>,
) -> Result<NewRecipient, ApiError> {
    let recipient_id = checked_id(input.recipient_id.as_deref().unwrap_or_default())?;
    let group = input.group(slot == Some(recipient_id))?;
    input.check_hosted()?;
    // A guest is somebody the host will meet, so no answer can choose them.
    if input.hosted && slot == Some(recipient_id) {
        return Err(ApiError::InvalidRequestParameter);
    }
    let contact = crate::phone::Contact::read(&input)?;
    if slot == Some(recipient_id)
        && (contact.phone.is_some() || contact.also.is_some() || contact.check.is_some())
    {
        return Err(ApiError::InvalidParameterAt {
            path: "conditionalRecipients".into(),
        });
    }
    let name = input.name.unwrap_or_default();
    let role_name = input.role_name.filter(|s| !s.trim().is_empty());
    if name.trim().is_empty() && role_name.is_none() && group.is_none() {
        return Err(ApiError::InvalidRequestParameter);
    }
    let email = input.email.unwrap_or_default();
    let unknown = (contact.phone.is_some()
        || group.is_some()
        || role_name.is_some()
        || input.hosted
        || slot == Some(recipient_id))
        && email.is_empty();
    if !unknown && !email_is_valid(&email) {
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
    let host = if input.hosted {
        HostOf::Asked {
            name: input.host_name.unwrap_or_default(),
            email: input.host_email.unwrap_or_default(),
        }
    } else {
        HostOf::None
    };
    Ok(NewRecipient {
        contact,
        group,
        group_name: String::new(),
        group_users: Vec::new(),
        role_name,
        template_required: input.template_required,
        host,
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
    pub in_person_signers: Vec<R>,
    pub carbon_copies: Vec<R>,
    pub certified_deliveries: Vec<R>,
    pub recipient_count: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_routing_order: Option<String>,
}

/// One recipient as the contract's `signer`, `carbonCopy` and
/// `certifiedDelivery` share it. `accessCode` is `"[omitted]"` when a code
/// is set, and absent otherwise. `Debug` shows of `tabs`, which hold labels
/// and values, only whether they are there.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipientResponse {
    #[serde(flatten)]
    contact: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signing_group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signing_group_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signing_group_users: Option<Vec<serde_json::Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role_name: Option<String>,
    pub recipient_id: String,
    pub recipient_id_guid: String,
    pub recipient_type: String,
    /// Absent of an in-person signer, who has the five fields after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signer_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signer_email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_person_signing_type: Option<&'static str>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declined_reason: Option<String>,
    /// A signer's tabs (`EnvelopeRecipientTabs`), embedded by
    /// `include_tabs=true` or `include=recipients,tabs` (Plan 1.4b Task 11);
    /// absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tabs: Option<Value>,
}

impl fmt::Debug for RecipientResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecipientResponse")
            .field("recipient_id", &self.recipient_id)
            .field("recipient_id_guid", &self.recipient_id_guid)
            .field("recipient_type", &self.recipient_type)
            .field("host_name", &self.host_name)
            .field("host_email", &self.host_email)
            .field("signer_name", &self.signer_name)
            .field("signer_email", &self.signer_email)
            .field("routing_order", &self.routing_order)
            .field("status", &self.status)
            .field("client_user_id", &self.client_user_id)
            .field("access_code", &self.access_code)
            .field("note", &self.note)
            .field("email_notification", &self.email_notification)
            .field("sent_date_time", &self.sent_date_time)
            .field("delivered_date_time", &self.delivered_date_time)
            .field("signed_date_time", &self.signed_date_time)
            .field("declined_date_time", &self.declined_date_time)
            // The recipient's own words.
            .field(
                "declined_reason",
                &self.declined_reason.as_ref().map(|_| ".."),
            )
            .field("tabs", &self.tabs.as_ref().map(|_| ".."))
            .finish()
    }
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
        all.push((List::of(row), recipient_response(row)?));
    }
    Ok(listed(all, rows.len(), current_routing_order))
}

/// `all` in the list of each one's type, in order; `count` and
/// `current_routing_order` are the envelope's.
fn listed<R>(
    all: Vec<(List, R)>,
    count: usize,
    current_routing_order: Option<u32>,
) -> RecipientsResponse<R> {
    let mut out = RecipientsResponse {
        signers: Vec::new(),
        in_person_signers: Vec::new(),
        carbon_copies: Vec::new(),
        certified_deliveries: Vec::new(),
        recipient_count: count.to_string(),
        current_routing_order: current_routing_order.map(|o| o.to_string()),
    };
    for (list, recipient) in all {
        match list {
            List::Signers => out.signers.push(recipient),
            List::InPerson => out.in_person_signers.push(recipient),
            List::CarbonCopies => out.carbon_copies.push(recipient),
            List::CertifiedDeliveries => out.certified_deliveries.push(recipient),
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
    let (name, email) = (
        Some(row.person().name.to_owned()),
        Some(row.person().email.to_owned()),
    );
    let host = row.host.as_ref();
    let (own, guest) = match host {
        None => ((name, email), (None, None)),
        Some(_) => ((None, None), (name, email)),
    };
    Ok(RecipientResponse {
        contact: crate::phone::show(row),
        signing_group_id: row.group_id().map(|id| id.0.to_string()),
        signing_group_users: row.group.as_ref().map(|g| {
            g.members
                .iter()
                .flatten()
                .map(crate::signing_groups::show_user)
                .collect()
        }),
        signing_group_name: row.group.as_ref().map(|g| g.name.clone()),
        recipient_id: row.recipient_id.to_string(),
        role_name: row.role_name.clone(),
        recipient_id_guid: row.recipient_id_guid.to_string(),
        recipient_type: match host {
            None => recipient_type(row.kind).to_owned(),
            Some(_) => "inpersonsigner".to_owned(),
        },
        name: own.0,
        email: own.1,
        host_name: host.map(|h| h.name.clone()),
        host_email: host.map(|h| h.email.clone()),
        signer_name: guest.0,
        signer_email: guest.1.filter(|email| !email.is_empty()),
        in_person_signing_type: host.map(|_| "inPersonSigner"),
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
        declined_reason: row.decline_reason.clone(),
        tabs: None,
    })
}

// ----------------------------------------------------------- operations

/// The query of `GET …/recipients`: `include_tabs` only; the other
/// parameters the contract lists are ignored.
#[derive(Debug, Default, Deserialize)]
pub struct RecipientsQuery {
    #[serde(default)]
    pub include_tabs: Option<String>,
}

/// `Recipients_GetRecipients`: the envelope's recipients, and with
/// `include_tabs=true` (in any ASCII case) each signer's tabs, read in the
/// same transaction (Plan 1.4b Task 11). The other query parameters the
/// contract lists are ignored.
// READING: any other value of `include_tabs` embeds nothing, and a query
// that cannot be read is read as none, as before Task 11.
pub async fn get_recipients(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    query: Result<Query<RecipientsQuery>, QueryRejection>,
) -> Result<Json<RecipientsResponse>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    get_recipients_of(&state, &caller, envelope_id, EnvelopeKind::Envelope, query).await
}

/// [`get_recipients`] of the envelope or template `envelope_id`, as `kind`
/// says.
pub(crate) async fn get_recipients_of(
    state: &ApiState,
    caller: &Caller,
    envelope_id: EnvelopeId,
    kind: EnvelopeKind,
    query: Result<Query<RecipientsQuery>, QueryRejection>,
) -> Result<Json<RecipientsResponse>, ApiError> {
    let writer = caller.writer();
    let include_tabs = query.ok().is_some_and(|Query(q)| {
        q.include_tabs
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
    });
    let target = Target::of(kind, state, &writer, envelope_id, None);
    let mut tx =
        crate::signing_groups::begin_observed(state, std::slice::from_ref(&target)).await?;
    let fresh = Fresh::read(&mut *tx, &target).await?;
    let held = if include_tabs {
        Some(crate::tabs::read_all(&mut *tx, caller, envelope_id, target.kind).await?)
    } else {
        None
    };
    tx.commit().await.map_err(store_error)?;
    let mut answer = response(&fresh.recipients, fresh.envelope.current_routing_order)?;
    if let Some((tabs, sources)) = held {
        crate::tabs::embed(&mut answer, &fresh.recipients, &tabs, &sources)?;
    }
    Ok(Json(answer))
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
    let input: RecipientsInput = read_recipients(req, state.sms.is_some()).await?;
    let subject = (envelope_id, EnvelopeKind::Envelope);
    add_recipients_to(&state, &caller, subject, client_ip, input).await
}

/// [`add_recipients`] to the envelope or template `subject` names.
pub(crate) async fn add_recipients_to(
    state: &ApiState,
    caller: &Caller,
    (envelope_id, of): (EnvelopeId, EnvelopeKind),
    client_ip: Option<String>,
    input: RecipientsInput,
) -> Result<(StatusCode, Json<RecipientsResponse<RecipientItem>>), ApiError> {
    let mut seen = HashSet::new();
    let mut checked = Vec::new();
    for (list, mut recipient) in input.by_kind() {
        let kind = list.kind();
        let tabs = recipient_tabs(kind, recipient.tabs.take().as_ref())?;
        let named = Named::new(list, recipient.recipient_id.as_deref(), &mut seen);
        let new = named.id().and_then(|_| check_one(kind, recipient));
        checked.push((named, new, tabs));
    }
    check_count(&checked)?;
    let tabs = RequestTabs::of(checked.iter().map(|(_, _, tabs)| tabs))?;

    let writer = caller.writer();
    let mut target = Target::of(of, state, &writer, envelope_id, client_ip);
    let first = Fresh::load(&target).await?;
    first.check_open()?;
    let after_send = tabs.any && first.envelope.status != EnvelopeStatus::Created;
    let account = writer.account.id;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let rules = rules(&mut *tx, state, account).await?;
    for (_, new, _) in &mut checked {
        // The POST answer is built before the write. The write checks the group again.
        if let Ok(found) = new
            && let Some(id) = found.group
        {
            match crate::signing_groups::lookup(
                &mut *tx,
                state,
                account,
                id,
                first.envelope.status.is_open(),
            )
            .await?
            {
                Ok(g) => {
                    found.group_name = g.name;
                    found.group_users = g.members;
                    if found.name.trim().is_empty() {
                        found.name.clone_from(&found.group_name);
                    }
                }
                Err(reason) => *new = Err(crate::signing_groups::bad_group(reason)),
            }
        }
        if let Ok(found) = new
            && let Err(e) = found.find_host(&mut *tx, account).await
        {
            *new = Err(own_error(e)?);
        }
        check_code_of(new, |new| new.access_code.as_ref(), &rules);
    }
    tx.rollback().await.map_err(store_error)?;
    let mut items = Vec::with_capacity(checked.len());
    for (named, new, tabs) in checked {
        let row = match new {
            Ok(mut new) => {
                let hash = hash_given(new.access_code.take()).await?;
                Ok(new_row(envelope_id, new, hash, of)?)
            }
            Err(e) => Err(e),
        };
        items.push(AddItem { named, row, tabs });
    }
    target.stamp();
    let answer = if after_send {
        let placed = place_items(&target, &items).await?;
        // The worker work may take long: the write has the time after it.
        target.stamp();
        let version = placed.version;
        let write = |fresh: &Fresh, held: &Held| -> Result<_, ApiError> {
            fresh.check_rules(&placed.rules)?;
            let mut used = 0;
            let change = add(&items, fresh, target.now, &mut |i, _, holder, takes| {
                used += 1;
                placed.tabs_of(i, holder, takes, held)
            })?;
            placed.check_used(used)?;
            Ok(change)
        };
        write_envelope_with(&target, Retry::Never { version }, true, write).await?
    } else {
        let write = |fresh: &Fresh, held: &Held| {
            add(
                &items,
                fresh,
                target.now,
                &mut |i, change, holder, takes| {
                    let tabs = &items[i].tabs;
                    Ok(planned_tabs(
                        fresh, held, change, holder, tabs, false, takes,
                    ))
                },
            )
        };
        write_envelope_with(&target, Retry::Fresh, tabs.any, write).await?
    };
    tabs.note_tooltip(state, caller);
    Ok((StatusCode::CREATED, Json(answer)))
}

/// What the items of a request hold of tabs.
struct RequestTabs {
    /// An item has tabs: the write reads the envelope's ([`Held`]).
    any: bool,
    /// A radio group of an item carries a `tooltip`.
    tooltip: bool,
}

impl RequestTabs {
    /// More than [`crate::tabs::check_request_count`] allows is the whole
    /// call's `INVALID_REQUEST_PARAMETER`.
    fn of<'a>(
        tabs: impl Iterator<Item = &'a Result<ParsedTabs, ApiError>>,
    ) -> Result<RequestTabs, ApiError> {
        let mut items = 0;
        let mut tooltip = false;
        for parsed in tabs.flatten() {
            items += parsed.items.len();
            tooltip |= parsed.tooltip;
        }
        check_request_count(items)?;
        Ok(RequestTabs {
            any: items > 0,
            tooltip,
        })
    }

    /// Logs the ignored `tooltip` of a radio group, once per account and
    /// process, after the write committed.
    // READING: logged once the call's write succeeded, whether or not the
    // item that carried it was applied; a refused call logs nothing.
    fn note_tooltip(&self, state: &ApiState, caller: &Caller) {
        if self.tooltip {
            state.ignored.note_all(caller.account.id, &[TOOLTIP_FIELD]);
        }
    }
}

/// A recipient of an add.
struct AddItem {
    named: Named,
    /// Its row.
    row: Result<RecipientRow, ApiError>,
    /// Its tabs ([`recipient_tabs`]).
    tabs: Result<ParsedTabs, ApiError>,
}

/// The rows of the tabs `tabs` of the recipient `holder`, checked on the
/// envelope as `fresh` and `held` show it, beside those `change` adds
/// already (module documentation), when the write plans them itself: on a
/// draft. `takes` says whether the holder takes tabs ([`takes_tabs`]). The
/// error is the item's.
// READING: only the write of a draft plans here. An envelope sent between
// the call's first read and its write had no worker work done for it, so
// it takes no tab here: an item with tabs left to add is
// `ENVELOPE_INVALID_STATUS`, one whose tabs are all held passes.
fn planned_tabs<T>(
    fresh: &Fresh,
    held: &Held,
    change: &Change<T>,
    holder: u32,
    tabs: &Result<ParsedTabs, ApiError>,
    leave_held: bool,
    takes: bool,
) -> Result<PlacedTabs, ApiError> {
    let parsed = tabs.as_ref().map_err(Clone::clone)?;
    let envelope = EnvelopeTabs {
        envelope_id: fresh.envelope.id,
        draft: takes && fresh.envelope.status == EnvelopeStatus::Created,
        documents: fresh.documents.iter().map(|d| d.document_id).collect(),
        pages: &held.pages,
        tabs: &held.tabs,
        sources: &held.sources,
        switches: fresh.rules()?.tabs,
    };
    crate::tabs::plan(&envelope, &change.tabs, holder, parsed, leave_held).map(PlacedTabs::of)
}

/// Whether `holder` takes tabs in `state` (spec §5.7): always on a draft;
/// after the send only while it is `created`.
pub(crate) fn takes_tabs(state: &EnvelopeState, holder: u32) -> bool {
    state.status == EnvelopeStatus::Created
        || state
            .recipients
            .iter()
            .any(|r| r.recipient_id == holder && r.status == RecipientStatus::Created)
}

/// How a call gets the tabs of its item `index` for `holder`, who takes tabs
/// or not, beside what `change` holds so far: the item's tabs or its error
/// (inner), or the whole call's error (outer).
type TabsOf<'a> = dyn FnMut(usize, &Change<()>, u32, bool) -> ItemTabs + 'a;

/// An item's tabs or its error (inner), or the whole call's error (outer).
type ItemTabs = Result<Result<PlacedTabs, ApiError>, ApiError>;

/// One item of `POST` or `PUT …/recipients`, as [`place_items`] decides it
/// on the first read after the send: the same functions that the write's
/// own decision runs ([`add`], [`update`]).
trait CallItem {
    /// An update leaves out the tabs the recipient holds (plan reading 6).
    const LEAVE_HELD: bool;

    /// Its tabs ([`recipient_tabs`]).
    fn tabs(&self) -> &Result<ParsedTabs, ApiError>;

    /// Who holds its tabs, and whether that holder takes tabs; `None` when
    /// the item fails before its tabs are looked at.
    fn holder(
        &self,
        fresh: &Fresh,
        change: &Change<()>,
        now: OffsetDateTime,
    ) -> Result<Option<(u32, bool)>, ApiError>;

    /// Applies the item to `change` with its tabs (`None` when [`holder`]
    /// gave none). True when it was applied.
    ///
    /// [`holder`]: CallItem::holder
    fn apply(
        &self,
        fresh: &Fresh,
        change: &mut Change<()>,
        tabs: Option<Result<PlacedTabs, ApiError>>,
        now: OffsetDateTime,
    ) -> Result<bool, ApiError>;
}

impl CallItem for AddItem {
    const LEAVE_HELD: bool = false;

    fn tabs(&self) -> &Result<ParsedTabs, ApiError> {
        &self.tabs
    }

    fn holder(
        &self,
        _fresh: &Fresh,
        change: &Change<()>,
        now: OffsetDateTime,
    ) -> Result<Option<(u32, bool)>, ApiError> {
        Ok(self
            .row
            .as_ref()
            .ok()
            .map(|row| (row.recipient_id, added_takes(change, row, now))))
    }

    fn apply(
        &self,
        fresh: &Fresh,
        change: &mut Change<()>,
        tabs: Option<Result<PlacedTabs, ApiError>>,
        now: OffsetDateTime,
    ) -> Result<bool, ApiError> {
        Ok(add_one(change, self, fresh, tabs, now)?.is_ok())
    }
}

impl CallItem for UpdateItem {
    const LEAVE_HELD: bool = true;

    fn tabs(&self) -> &Result<ParsedTabs, ApiError> {
        &self.tabs
    }

    fn holder(
        &self,
        fresh: &Fresh,
        change: &Change<()>,
        now: OffsetDateTime,
    ) -> Result<Option<(u32, bool)>, ApiError> {
        update_holder(self, fresh, change, now)
    }

    fn apply(
        &self,
        fresh: &Fresh,
        change: &mut Change<()>,
        tabs: Option<Result<PlacedTabs, ApiError>>,
        now: OffsetDateTime,
    ) -> Result<bool, ApiError> {
        Ok(update_one(self, fresh, change, tabs, now)?.is_none())
    }
}

/// What the first read after the send gave one item.
struct Recorded {
    holder: u32,
    takes: bool,
    /// Its tabs placed, or its error.
    tabs: Result<PlacedTabs, ApiError>,
}

/// The tabs of a call's items placed after the send ([`place_items`]), at
/// the envelope's `version` of that read: one entry per item, `None` for an
/// item that failed before its tabs were looked at.
struct PlacedItems {
    version: u64,
    /// The account's rules that they were decided under.
    rules: Rules,
    items: Vec<Option<Recorded>>,
}

impl PlacedItems {
    /// The tabs of item `index` for the write, which decides it again on
    /// the rows of the same version: they must be decided as on the first
    /// read (else a server fault), and they are checked against the pages
    /// the write's own read finds stored (`PlacedTabs::checked_against`).
    fn tabs_of(
        &self,
        index: usize,
        holder: u32,
        takes: bool,
        held: &Held,
    ) -> Result<Result<PlacedTabs, ApiError>, ApiError> {
        let Some(Some(recorded)) = self.items.get(index) else {
            return Err(decided_otherwise());
        };
        if recorded.holder != holder || recorded.takes != takes {
            return Err(decided_otherwise());
        }
        Ok(recorded
            .tabs
            .clone()
            .and_then(|tabs| tabs.checked_against(&held.pages)))
    }

    /// The write asked for the tabs of `used` items: those of every item
    /// the first read placed, each once (else a server fault).
    fn check_used(&self, used: usize) -> Result<(), ApiError> {
        if used != self.items.iter().flatten().count() {
            return Err(decided_otherwise());
        }
        Ok(())
    }
}

fn decided_otherwise() -> ApiError {
    ApiError::internal(
        "recipients",
        &"the write decided an item otherwise than the first read",
    )
}

/// The first read of a call on a sent envelope (module documentation): the
/// envelope, its tabs and pages and its documents' current blobs, read in
/// one transaction that is rolled back; then each item decided on it in
/// order, and the tabs of each holder planned ([`crate::tabs::plan`]) and
/// placed inline ([`place_after_send`]) with no transaction open, within
/// one `api.send_budget_secs` for the call. An item's error fails that
/// item, and the items after it are decided and counted without it; a
/// server fault fails the call.
async fn place_items<I: CallItem>(
    target: &Target<'_>,
    items: &[I],
) -> Result<PlacedItems, ApiError> {
    let state = target.state;
    let viewer = target.viewer();
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let fresh = Fresh::read(&mut *tx, target).await?;
    let held = Held::read(&mut *tx, target, &fresh).await?;
    let mut sent = SentEnvelope::read(
        &mut *tx,
        target.account().id,
        &viewer,
        target.envelope_id,
        &fresh.documents,
        &held.pages,
    )
    .await?;
    tx.rollback().await.map_err(store_error)?;
    fresh.check_open()?;
    // A sent envelope never becomes a draft again; fail closed.
    if fresh.envelope.status == EnvelopeStatus::Created {
        return Err(ApiError::EnvelopeInvalidStatus);
    }
    let budget = Duration::from_secs(state.config.send_budget_secs);
    let call = AfterSend {
        target,
        fresh: &fresh,
        held: &held,
        stored: count_of(&held.tabs, &held.sources),
        deadline: tokio::time::Instant::now() + budget,
    };
    // The tabs the items applied so far leave on the envelope.
    let mut counted = 0;
    let mut change = fresh.unchanged();
    let mut placed = Vec::with_capacity(items.len());
    for item in items {
        let recorded = match item.holder(&fresh, &change, target.now)? {
            None => None,
            Some((holder, takes)) => {
                let tabs = call
                    .tabs(&mut sent, &change, holder, takes, item, counted)
                    .await;
                // `Busy` (no render slot came free within the budget) is
                // the server's state, not the item's: like `Internal` it
                // ends the call (#73, D-0149). Nothing of the call is stored
                // by then: the read above was rolled back, `change` is held
                // in memory, `place_after_send` only reads blobs and keeps
                // what it opens in `sent`, and the write comes after.
                if let Err(e @ (ApiError::Internal | ApiError::Busy)) = &tabs {
                    return Err(e.clone());
                }
                Some(Recorded {
                    holder,
                    takes,
                    tabs,
                })
            }
        };
        let tabs = recorded.as_ref().map(|r| r.tabs.clone());
        let count = recorded
            .as_ref()
            .and_then(|r| r.tabs.as_ref().ok())
            .map_or(0, PlacedTabs::count);
        if item.apply(&fresh, &mut change, tabs, target.now)? {
            counted += count;
        }
        placed.push(recorded);
    }
    Ok(PlacedItems {
        version: fresh.envelope.version,
        rules: fresh.rules()?.clone(),
        items: placed,
    })
}

/// What every item of a call after the send is placed on: the first read,
/// the count of the tabs stored then, and the end of the call's budget.
struct AfterSend<'a> {
    target: &'a Target<'a>,
    fresh: &'a Fresh,
    held: &'a Held,
    stored: usize,
    deadline: tokio::time::Instant,
}

impl AfterSend<'_> {
    /// The tabs of `item` for `holder`: planned on the envelope as known
    /// now (its pages stored, or opened by an item before this one), beside
    /// what `change` holds, then placed (`counted`: the tabs the items
    /// applied so far leave). The error is the item's, `Internal` a fault
    /// and `Busy` the server's state, each the whole call's.
    async fn tabs<I: CallItem>(
        &self,
        sent: &mut SentEnvelope,
        change: &Change<()>,
        holder: u32,
        takes: bool,
        item: &I,
        counted: usize,
    ) -> Result<PlacedTabs, ApiError> {
        let parsed = item.tabs().as_ref().map_err(Clone::clone)?;
        let pages = sent.pages();
        let envelope = EnvelopeTabs {
            envelope_id: self.fresh.envelope.id,
            draft: takes,
            documents: self.fresh.documents.iter().map(|d| d.document_id).collect(),
            pages: &pages,
            tabs: &self.held.tabs,
            sources: &self.held.sources,
            switches: self.fresh.rules()?.tabs,
        };
        let writes = crate::tabs::plan(&envelope, &change.tabs, holder, parsed, I::LEAVE_HELD)?;
        let state = self.target.state;
        // Only a caller's request places tabs after the send (fail closed).
        if !self.target.is_caller() {
            return Err(ApiError::internal(
                "recipients",
                &"tabs placed after the send without a caller",
            ));
        }
        let account = self.target.account();
        let others = self.stored + counted;
        place_after_send(state, account, sent, holder, writes, others, self.deadline).await
    }
}

/// Whether the recipient of `row` takes tabs once it is added to `change`
/// ([`takes_tabs`] on the state after its add).
// READING: a recipient added after the send takes tabs as it is after its
// own add: one that routing reaches at once is no longer `created`. When
// the add itself would fail, its tabs are still looked at first, so that a
// tab's error wins as on a draft; the add's error then fails the item.
fn added_takes(change: &Change<()>, row: &RecipientRow, now: OffsetDateTime) -> bool {
    let recipient = RecipientState::new(row.recipient_id, row.kind, Some(row.routing_order));
    match apply(&change.state, &Action::AddRecipient(recipient), now) {
        Ok(next) => takes_tabs(&next.state, row.recipient_id),
        Err(_) => true,
    }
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
    let input: RecipientsInput = read_recipients(req, state.sms.is_some()).await?;
    let subject = (envelope_id, EnvelopeKind::Envelope);
    update_recipients_of(&state, &caller, subject, client_ip, input).await
}

/// [`update_recipients`] of the envelope or template `subject` names.
pub(crate) async fn update_recipients_of(
    state: &ApiState,
    caller: &Caller,
    (envelope_id, of): (EnvelopeId, EnvelopeKind),
    client_ip: Option<String>,
    input: RecipientsInput,
) -> Result<Json<RecipientsUpdateSummary>, ApiError> {
    let mut seen = HashSet::new();
    let mut checked = Vec::new();
    for (list, mut recipient) in input.by_kind() {
        let kind = list.kind();
        let tabs = recipient_tabs(kind, recipient.tabs.take().as_ref())?;
        let named = Named::new(list, recipient.recipient_id.as_deref(), &mut seen);
        let own = named
            .id()
            .and_then(|id| check_change(id, recipient.clone()));
        let new = named.id().and_then(|_| check_one(kind, recipient));
        checked.push((named, own, new, tabs));
    }
    check_count(&checked)?;
    let tabs = RequestTabs::of(checked.iter().map(|(_, _, _, tabs)| tabs))?;

    let writer = caller.writer();
    let mut target = Target::of(of, state, &writer, envelope_id, client_ip);
    let first = Fresh::load(&target).await?;
    first.check_open()?;
    let after_send = tabs.any && first.envelope.status != EnvelopeStatus::Created;
    let account = writer.account.id;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let rules = rules(&mut *tx, state, account).await?;
    for (named, own, new, _) in &mut checked {
        check_code_of(own, |(_, code)| code.as_ref(), &rules);
        check_code_of(new, |new| new.access_code.as_ref(), &rules);
        let stored = named.id().ok().and_then(|id| known(&first, id).ok());
        if stored.is_some() {
            if let Ok((change, _)) = own
                && let Err(e) = change.find_host(&mut *tx, account, stored).await
            {
                *own = Err(own_error(e)?);
            }
        } else if let Ok(found) = new
            && let Err(e) = found.find_host(&mut *tx, account).await
        {
            *new = Err(own_error(e)?);
        }
    }
    tx.rollback().await.map_err(store_error)?;
    let mut items = Vec::with_capacity(checked.len());
    for (named, own, mut new, item_tabs) in checked {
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
        let new = match new {
            // The envelope has the recipient, so the row is never added.
            Ok(new) if matches!(new.host, HostOf::Asked { .. }) => {
                Err(ApiError::InvalidRequestParameter)
            }
            Ok(new) => Ok(new_row(envelope_id, new, hash, of)?),
            Err(e) => Err(e),
        };
        items.push(UpdateItem {
            named,
            own,
            new,
            tabs: item_tabs,
        });
    }
    target.stamp();
    let summary = if after_send {
        let placed = place_items(&target, &items).await?;
        // The worker work may take long: the write has the time after it.
        target.stamp();
        let version = placed.version;
        let write = |fresh: &Fresh, held: &Held| -> Result<_, ApiError> {
            fresh.check_rules(&placed.rules)?;
            let mut used = 0;
            let change = update(&items, fresh, target.now, &mut |i, _, holder, takes| {
                used += 1;
                placed.tabs_of(i, holder, takes, held)
            })?;
            placed.check_used(used)?;
            Ok(change)
        };
        write_envelope_with(&target, Retry::Never { version }, true, write).await?
    } else {
        let write = |fresh: &Fresh, held: &Held| {
            update(
                &items,
                fresh,
                target.now,
                &mut |i, change, holder, takes| {
                    let tabs = &items[i].tabs;
                    Ok(planned_tabs(fresh, held, change, holder, tabs, true, takes))
                },
            )
        };
        write_envelope_with(&target, Retry::Fresh, tabs.any, write).await?
    };
    tabs.note_tooltip(state, caller);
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
    let raw = optional_json_body(req).await?;
    let subject = (envelope_id, EnvelopeKind::Envelope);
    remove_recipients_of(&state, &caller, subject, client_ip, &raw).await
}

/// [`remove_recipients`] of the envelope or template `subject` names; `raw`
/// is the body, read as `envelopeRecipients` or its twin
/// `templateRecipients`.
pub(crate) async fn remove_recipients_of(
    state: &ApiState,
    caller: &Caller,
    (envelope_id, of): (EnvelopeId, EnvelopeKind),
    client_ip: Option<String>,
    raw: &[u8],
) -> Result<Json<RecipientsResponse<RecipientItem>>, ApiError> {
    let contract = match of {
        EnvelopeKind::Envelope => <RecipientsInput>::CONTRACT,
        EnvelopeKind::Template => ContractType::TemplateRecipients,
    };
    let body = Body::new(raw, contract)?;
    crate::fields::check_recipient_delete(&body)?;
    let input: RecipientsInput<RecipientRef> = body.parse()?;
    let mut seen = HashSet::new();
    let items: Vec<Named> = input
        .by_kind()
        .into_iter()
        .map(|(list, r)| Named::new(list, r.recipient_id.as_deref(), &mut seen))
        .collect();
    check_count(&items)?;

    let writer = caller.writer();
    let target = Target::of(of, state, &writer, envelope_id, client_ip);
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
    let client_ip = client_ip(&req);
    drop(req);
    let subject = (envelope_id, EnvelopeKind::Envelope);
    remove_recipient_of(&state, &caller, subject, client_ip, recipient_id).await
}

/// [`remove_recipient`] of the envelope or template `subject` names.
pub(crate) async fn remove_recipient_of(
    state: &ApiState,
    caller: &Caller,
    (envelope_id, of): (EnvelopeId, EnvelopeKind),
    client_ip: Option<String>,
    recipient_id: &str,
) -> Result<Json<RecipientsResponse>, ApiError> {
    let writer = caller.writer();
    let target = Target::of(of, state, &writer, envelope_id, client_ip);
    let answer = write_envelope(&target, Retry::Fresh, |fresh: &Fresh| {
        remove_one(recipient_id, fresh, target.now)
    })
    .await?;
    Ok(Json(answer))
}

/// The recipients of a `POST` or `PUT`. A field of spec §8.8 that is not
/// built is refused by name first.
pub(crate) async fn read_recipients<T: RequestBody>(
    req: Request,
    sms: bool,
) -> Result<T, ApiError> {
    let raw = optional_json_body(req).await?;
    let body = Body::new(&raw, T::CONTRACT)?;
    check_recipients_fields_of(&body, sms)?;
    body.parse_ordinary()
}

/// An error of one item, or a fault, which is the whole call's.
fn own_error(e: ApiError) -> Result<ApiError, ApiError> {
    match e {
        ApiError::Internal => Err(e),
        e => Ok(e),
    }
}

/// A recipient of a request: the list it came in, and its ID.
struct Named {
    list: List,
    /// The ID as the answer shows it on a failed item.
    shown: Option<String>,
    id: Result<u32, ApiError>,
    /// An earlier recipient of the request has the same ID.
    repeated: bool,
}

impl Named {
    /// `seen` holds the valid IDs of the recipients before it.
    fn new(list: List, raw: Option<&str>, seen: &mut HashSet<u32>) -> Named {
        let id = checked_id(raw.unwrap_or_default());
        let repeated = matches!(&id, Ok(id) if !seen.insert(*id));
        Named {
            list,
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

/// Fails an item whose access code the account's format refuses.
fn check_code_of<T>(
    item: &mut Result<T, ApiError>,
    code: impl Fn(&T) -> Option<&Secret>,
    rules: &Rules,
) {
    if let Ok(given) = item
        && let Some(code) = code(given)
        && let Err(e) = rules.check_access_code(code)
    {
        *item = Err(e);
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
    of: EnvelopeKind,
) -> Result<RecipientRow, ApiError> {
    let host = new.host()?;
    Ok(RecipientRow {
        delivery: new.contact.delivery(),
        access_result: None,
        phone_result: None,
        final_proof: None,
        phone: new.contact.phone,
        also: new.contact.also,
        check: new.contact.check,
        group: new.group.map(|id| signxline_store::GroupPlace {
            id,
            name: new.group_name,
            members: Some(new.group_users),
            ..Default::default()
        }),
        // Kept on a template's recipient only (Plan 2.1 spec §4).
        template_required: new
            .template_required
            .filter(|_| of == EnvelopeKind::Template),
        envelope_id,
        recipient_id: new.recipient_id,
        recipient_id_guid: RecipientIdGuid::new(),
        kind: new.kind,
        routing_order: new.routing_order,
        role_name: new.role_name,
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
        auth_version: 1,
        link_version: 1,
        delivery_ip: None,
        signing_ip: None,
        user_agent: None,
        disclosure: None,
        decline_reason: None,
        signed_hash: None,
        host,
    })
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
    contact: crate::phone::Contact,
    group: Option<signxline_store::SigningGroupId>,
    role_name: Option<String>,
    /// Applied to a template's recipient only ([`changed_row`]).
    template_required: Option<bool>,
    routing_order: Option<u32>,
    name: Option<String>,
    email: Option<String>,
    /// Empty: cleared.
    client_user_id: Option<String>,
    access_code: CodeChange,
    note: Option<String>,
    email_subject: Option<String>,
    email_body: Option<String>,
    host_name: Option<String>,
    host_email: Option<String>,
    /// The new host, once [`RecipientChange::find_host`] has found them.
    host: Option<Host>,
}

/// The given fields of recipient `recipient_id`, checked as [`check_one`]
/// checks them, and a new access code that is still to be hashed. A client
/// sends back what a `GET` gave it, so a code of [`OMITTED`] keeps the stored
/// one; an empty one clears it.
fn check_change(
    recipient_id: u32,
    input: RecipientInput,
) -> Result<(RecipientChange, Option<Secret>), ApiError> {
    let group = input.group(false)?;
    input.check_hosted()?;
    let hosted = input.hosted;
    let contact = crate::phone::Contact::read(&input)?;
    if input.name.as_ref().is_some_and(|n| n.trim().is_empty()) {
        return Err(ApiError::InvalidRequestParameter);
    }
    // A guest needs no address, so an empty one takes it away.
    let usable = |e: &String| {
        (hosted || group.is_some() || contact.phone.is_some()) && e.is_empty() || email_is_valid(e)
    };
    if input.email.as_ref().is_some_and(|e| !usable(e)) {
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
        contact,
        group,
        role_name: input.role_name,
        template_required: input.template_required,
        routing_order,
        name: input.name,
        email: input.email,
        client_user_id: input.client_user_id,
        access_code,
        note: input.note,
        email_subject,
        email_body,
        host_name: input.host_name.filter(|_| hosted),
        host_email: input.host_email.filter(|_| hosted),
        host: None,
    };
    Ok((change, new_code))
}

impl RecipientChange {
    /// Finds the host that the change names, if it is another than the one of
    /// `row`: a client sends back what a `GET` gave it, also when that member
    /// has left. Half a host is completed from the row.
    async fn find_host(
        &mut self,
        tx: &mut dyn Tx,
        account: AccountId,
        row: Option<&RecipientRow>,
    ) -> Result<(), ApiError> {
        let Some(old) = row.and_then(|row| row.host.as_ref()) else {
            return Ok(());
        };
        let name = self.host_name.as_ref().unwrap_or(&old.name);
        let email = self.host_email.as_ref().unwrap_or(&old.email);
        if (name, email) != (&old.name, &old.email) {
            self.host = Some(match_host(tx, account, name, email).await?);
        }
        Ok(())
    }

    /// Whether it changes who the guest or the host of `row` is.
    fn changes_the_visit(&self, row: &RecipientRow) -> bool {
        let next = self.applied_to(row);
        next.name != row.name || next.email != row.email || next.host != row.host
    }

    /// `row` with the given fields. Its routing order is the state's, so it
    /// is not set here.
    fn applied_to(&self, row: &RecipientRow) -> RecipientRow {
        let mut next = row.clone();
        self.contact.apply(&mut next);
        if let Some(id) = self.group
            && row.group_id() != Some(id)
        {
            next.group = Some(signxline_store::GroupPlace {
                id,
                ..Default::default()
            });
            next.email.clear();
            next.name.clear();
        }
        if let Some(role) = &self.role_name {
            next.role_name = Some(role.clone());
        }
        if self.template_required.is_some() {
            next.template_required = self.template_required;
        }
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
        if self.host.is_some() {
            next.host = self.host.clone();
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
    /// Its tabs ([`recipient_tabs`]).
    tabs: Result<ParsedTabs, ApiError>,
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
    let mut recipient = RecipientState::new(row.recipient_id, row.kind, order);
    // A template checks the role (Plan 2.1 spec §4).
    recipient.role_name = row.role_name.clone();
    recipient.template_required = row.template_required;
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

/// The error of an item whose tabs were not looked at, although it needs
/// them: a fault of this code.
fn tabs_missing() -> ApiError {
    ApiError::internal("recipients", &"an item's tabs were not looked at")
}

/// Adds the recipient of `item`, with its tabs `tabs` ([`AddItem`]'s
/// [`CallItem::holder`] gave them), or neither: the item's outcome.
fn add_one<'a>(
    change: &mut Change<()>,
    item: &'a AddItem,
    fresh: &Fresh,
    tabs: Option<Result<PlacedTabs, ApiError>>,
    now: OffsetDateTime,
) -> Result<Result<&'a RecipientRow, ApiError>, ApiError> {
    let row = match &item.row {
        Ok(row) => row,
        Err(e) => return Ok(Err(e.clone())),
    };
    if let Err(e) = check_embedded(fresh, None, row) {
        return Ok(Err(own_error(e)?));
    }
    let placed = match tabs.ok_or_else(tabs_missing)? {
        Ok(placed) => placed,
        Err(e) => return Ok(Err(e)),
    };
    Ok(add_row(change, row, now)?.map(|()| {
        change.add_placed(row.recipient_id, placed);
        row
    }))
}

/// Adds the recipients of `items` that can be added, each with its tabs, or
/// neither. `tabs_of` gives each item's tabs (module documentation).
fn add(
    items: &[AddItem],
    fresh: &Fresh,
    now: OffsetDateTime,
    tabs_of: &mut TabsOf<'_>,
) -> Result<Change<RecipientsResponse<RecipientItem>>, ApiError> {
    if crate::workflow::structure_frozen(fresh) {
        return Err(ApiError::WorkflowUpdateNotAllowed);
    }
    fresh.check_open()?;
    let mut change = fresh.unchanged();
    let mut outcomes = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let tabs = match item.holder(fresh, &change, now)? {
            Some((holder, takes)) => Some(tabs_of(i, &change, holder, takes)?),
            None => None,
        };
        outcomes.push(add_one(&mut change, item, fresh, tabs, now)?);
    }

    // As stored: a later recipient of the request may have moved the order.
    let mut all = Vec::with_capacity(items.len());
    for (AddItem { named, .. }, outcome) in items.iter().zip(outcomes) {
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
        all.push((named.list, item));
    }
    let answer = listed_after(all, &change.state);
    Ok(change.with(answer))
}

/// [`listed`], with the count and the order the envelope has in `state`.
fn listed_after<R>(all: Vec<(List, R)>, state: &EnvelopeState) -> RecipientsResponse<R> {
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
    tabs_of: &mut TabsOf<'_>,
) -> Result<Change<RecipientsUpdateSummary>, ApiError> {
    fresh.check_open()?;
    let mut change = fresh.unchanged();
    let mut results = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        // The tabs of the item that it does not hold already (plan reading
        // 6); an error fails the item, which then changes nothing.
        let tabs = match update_holder(item, fresh, &change, now)? {
            Some((holder, takes)) => Some(tabs_of(i, &change, holder, takes)?),
            None => None,
        };
        let error = update_one(item, fresh, &mut change, tabs, now)?;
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

/// Who holds the tabs of an update's `item` on `change`, and whether it
/// takes tabs as it is after its own change; `None` when the item fails
/// before its tabs are looked at.
fn update_holder(
    item: &UpdateItem,
    fresh: &Fresh,
    change: &Change<()>,
    now: OffsetDateTime,
) -> Result<Option<(u32, bool)>, ApiError> {
    Ok(match decide(item, fresh) {
        Ok(Decided::Add(row)) => Some((row.recipient_id, added_takes(change, row, now))),
        Ok(Decided::Change(row, own)) => {
            if crate::workflow::structure_frozen(fresh)
                && (own.routing_order.is_some_and(|n| n != row.routing_order)
                    || row.status == RecipientStatus::Delivered)
            {
                return Err(ApiError::WorkflowUpdateNotAllowed);
            }
            let action = Action::ChangeRecipient {
                recipient_id: row.recipient_id,
                routing_order: own
                    .routing_order
                    .filter(|order| *order != row.routing_order),
            };
            match step(&change.state, &action, now)? {
                Ok(next) => Some((row.recipient_id, takes_tabs(&next.state, row.recipient_id))),
                Err(_) => None,
            }
        }
        Err(_) => None,
    })
}

/// Applies an update's `item` to `change` with its tabs `tabs`
/// ([`update_holder`] gave them): the item's error, if it failed.
fn update_one(
    item: &UpdateItem,
    fresh: &Fresh,
    change: &mut Change<()>,
    tabs: Option<Result<PlacedTabs, ApiError>>,
    now: OffsetDateTime,
) -> Result<Option<ApiError>, ApiError> {
    let decided = decide(item, fresh);
    let embedded = match &decided {
        Ok(Decided::Add(row)) => check_embedded(fresh, None, row),
        Ok(Decided::Change(row, own)) => check_embedded(fresh, Some(row), &own.applied_to(row)),
        Err(_) => Ok(()),
    };
    if let Err(e) = embedded {
        return Ok(Some(own_error(e)?));
    }
    Ok(match decided {
        Ok(Decided::Add(row)) => match tabs.ok_or_else(tabs_missing)? {
            Ok(placed) => match add_row(change, row, now)? {
                Ok(()) => {
                    change.add_placed(row.recipient_id, placed);
                    None
                }
                Err(e) => Some(e),
            },
            Err(e) => Some(e),
        },
        Ok(Decided::Change(row, own)) => {
            let action = Action::ChangeRecipient {
                recipient_id: row.recipient_id,
                routing_order: own
                    .routing_order
                    .filter(|order| *order != row.routing_order),
            };
            match step(&change.state, &action, now)? {
                Ok(mut next) => match tabs.ok_or_else(tabs_missing)? {
                    Ok(placed) => {
                        let after = match changed_row(own, row, &mut next) {
                            Ok(after) => after,
                            Err(e) => return Ok(Some(e)),
                        };
                        let differs = after != *row;
                        if differs || next.state != change.state {
                            change.take(next);
                        }
                        if differs {
                            change.recipients_changed.push(after);
                        }
                        change.add_placed(row.recipient_id, placed);
                        None
                    }
                    Err(e) => Some(e),
                },
                // One who has acted (Plan 1.5 spec §4.3); any other refusal keeps
                // its code.
                Err(ApiError::EnvelopeInvalidStatus) if !row.status.is_unacted() => {
                    Some(ApiError::RecipientUpdateFailed)
                }
                Err(e) => Some(e),
            }
        }
        Err(e) => Some(e),
    })
}

/// `row` with the fields `own` gives, and `next` with the role it then has.
/// Of a template, the role must stay unique (Plan 2.1 spec §4) and
/// `templateRequired` changes; another envelope keeps the latter as it is
/// (none).
fn changed_row(
    own: &RecipientChange,
    row: &RecipientRow,
    next: &mut Transition,
) -> Result<RecipientRow, ApiError> {
    let mut after = own.applied_to(row);
    if next.state.kind != EnvelopeKind::Template {
        after.template_required = row.template_required;
        return Ok(after);
    }
    let id = row.recipient_id;
    let role = after.role_name.as_deref();
    signxline_core::envelope::check_role(&next.state.recipients, Some(id), role)
        .map_err(transition_error)?;
    let state = next
        .state
        .recipients
        .iter_mut()
        .find(|r| r.recipient_id == id);
    if let Some(state) = state {
        state.role_name = after.role_name.clone();
        state.template_required = after.template_required;
    }
    Ok(after)
}

/// Whether the account lets a recipient, `old` until now, be `new`: a
/// `clientUserId` it didn't have needs embedded signing.
fn check_embedded(
    fresh: &Fresh,
    old: Option<&RecipientRow>,
    new: &RecipientRow,
) -> Result<(), ApiError> {
    let had = old.and_then(|row| row.client_user_id.as_ref());
    if new.client_user_id.is_none() || new.client_user_id.as_ref() == had {
        return Ok(());
    }
    fresh.rules()?.require_embedded()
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
    if List::of(row) != item.named.list {
        return Err(ApiError::InvalidRequestParameter);
    }
    let handed = row.host.as_ref().is_some_and(|h| h.handed_at.is_some());
    match &item.own {
        // The guest has the device: who they are is settled.
        Ok(own) if handed && own.changes_the_visit(row) => Err(ApiError::RecipientUpdateFailed),
        Ok(own) => Ok(Decided::Change(row, own)),
        Err(e) => Err(e.clone()),
    }
}

/// One change of a draft's people from the console.
pub(crate) enum PersonEdit {
    /// `None`: a new person. The code is hashed already.
    Put(
        Option<u32>,
        RecipientKind,
        Box<RecipientInput>,
        Option<Secret>,
    ),
    Remove(u32),
}

/// Adds `edits` to `change`, in order. `change` is of `fresh`, a draft. Each
/// person is named once at most.
pub(crate) fn edit_people(
    fresh: &Fresh,
    edits: Vec<PersonEdit>,
    change: &mut Change<()>,
    now: OffsetDateTime,
) -> Result<(), ApiError> {
    // A removed person's ID isn't given to somebody else.
    let ids = fresh.recipients.iter().map(|row| row.recipient_id);
    let mut last = ids.max().unwrap_or(0);
    let mut seen = HashSet::new();
    for edit in edits {
        let (id, kind, mut input, hash) = match edit {
            PersonEdit::Remove(recipient_id) => {
                known(fresh, recipient_id)?;
                if !seen.insert(recipient_id) {
                    return Err(ApiError::InvalidRequestParameter);
                }
                let action = Action::RemoveRecipient { recipient_id };
                change.take(step(&change.state, &action, now)??);
                change.recipients_removed.push(recipient_id);
                continue;
            }
            PersonEdit::Put(id, kind, input, hash) => (id, kind, input, hash),
        };
        // An answer says this in place of a code.
        if input.access_code.as_deref() == Some(OMITTED) {
            return Err(ApiError::InvalidRequestParameter);
        }
        let Some(recipient_id) = id else {
            last += 1;
            input.recipient_id = Some(last.to_string());
            let row = new_row(
                fresh.envelope.id,
                check_one(kind, *input)?,
                hash,
                fresh.envelope.kind,
            )?;
            add_row(change, &row, now)??;
            continue;
        };
        let row = known(fresh, recipient_id)?;
        if row.kind != kind || !seen.insert(recipient_id) {
            return Err(ApiError::InvalidRequestParameter);
        }
        // An omitted delivery keeps the text address, even when clearing email.
        let clear_email = row.phone.is_some()
            && input.delivery_method.is_none()
            && input.email.as_deref() == Some("");
        if clear_email {
            input.email = None;
        }
        let (mut own, _) = check_change(recipient_id, *input)?;
        if clear_email {
            own.email = Some(String::new());
        }
        if let Some(hash) = hash {
            own.access_code = CodeChange::Set(hash);
        }
        let action = Action::ChangeRecipient {
            recipient_id,
            routing_order: own.routing_order.filter(|n| *n != row.routing_order),
        };
        let next = step(&change.state, &action, now)??;
        let after = own.applied_to(row);
        if after != *row {
            change.recipients_changed.push(after.clone());
        }
        if after != *row || next.state != change.state {
            change.take(next);
        }
    }
    Ok(())
}

/// Removes the recipients of `items` that can be removed.
fn remove(
    items: &[Named],
    fresh: &Fresh,
    now: OffsetDateTime,
) -> Result<Change<RecipientsResponse<RecipientItem>>, ApiError> {
    if crate::workflow::structure_frozen(fresh) {
        return Err(ApiError::WorkflowUpdateNotAllowed);
    }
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
        all.push((named.list, item));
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
    if crate::workflow::structure_frozen(fresh) {
        return Err(ApiError::WorkflowUpdateNotAllowed);
    }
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
    let answer = listed_after(
        vec![(List::of(row), recipient_response(row)?)],
        &change.state,
    );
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
    fn recipient_response_debug_hides_tabs() {
        let recipient = RecipientResponse {
            contact: serde_json::json!({}),
            signing_group_id: None,
            signing_group_name: None,
            signing_group_users: None,
            recipient_id: "1".to_owned(),
            role_name: None,
            recipient_id_guid: String::new(),
            recipient_type: "signer".to_owned(),
            name: Some("A".to_owned()),
            email: Some("a@example.test".to_owned()),
            host_name: None,
            host_email: None,
            signer_name: None,
            signer_email: None,
            in_person_signing_type: None,
            routing_order: "1".to_owned(),
            status: "created".to_owned(),
            client_user_id: None,
            access_code: None,
            note: None,
            email_notification: None,
            sent_date_time: None,
            delivered_date_time: None,
            signed_date_time: None,
            declined_date_time: None,
            declined_reason: Some("MARKER".to_owned()),
            tabs: Some(json!({"textTabs": [{"tabLabel": "MARKER", "value": "MARKER"}]})),
        };
        let shown = format!("{recipient:?}");
        assert!(!shown.contains("MARKER"), "{shown}");
        assert!(shown.contains("tabs: Some("), "{shown}");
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
                (List::Signers, None),
                (List::CarbonCopies, Some("2".to_owned())),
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
                ApiError::InvalidParameterAt {
                    path: "requireIdLookup".into(),
                },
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
            "autoNavigation": "true",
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

    /// Plan 1.4b Task 9b, review point 7: the tabs a recipient sent are
    /// shown only as sent or not.
    #[test]
    fn recipient_input_debug_hides_tabs() {
        let r = input(json!({
            "recipientId": "1",
            "tabs": {"textTabs": [{"value": "TAB-MARKER-9b", "tabLabel": "TAB-MARKER-9b"}]},
        }));
        let shown = format!("{r:?}");
        assert!(!shown.contains("TAB-MARKER"), "{shown}");
        assert!(shown.contains("(sent)"), "{shown}");
        let shown = format!("{:?}", input(json!({"recipientId": "1"})));
        assert!(shown.contains("tabs: None"), "{shown}");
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
            ApiError::InvalidParameterAt {
                path: "requireIdLookup".into()
            }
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
            check_new(Some(all), None).unwrap_err(),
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
            "a..b@example.test",
            ".a@example.test",
            "a.@example.test",
            long.as_str(),
        ] {
            assert!(!email_is_valid(bad), "{bad:?}");
        }
    }
}
