//! Ignored and refused request fields (spec §8.8, D-0005).
//!
//! - A documented field whose omission would change what is signed, who
//!   signs or how a signer is checked is refused with
//!   `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it, rather than silently
//!   sending a different envelope. [`check_fields`] reads the raw JSON for
//!   them before the definition is parsed into its typed form. There are two
//!   groups, looked for one after the other.
//! - The first group ([`REFUSED_FIELDS`]) is refused whatever the value, an
//!   empty one too: a key counts as present when it is in the object, `null`
//!   included. Only a field of a recipient ([`REFUSED_ON_RECIPIENT`]) that is
//!   `null` counts as not sent: it asks for no check, so nothing is left out.
//!   The first one found is named, in the order of [`REFUSED_FIELDS`]: the
//!   top level, then the recipient types, then the fields of a recipient of
//!   `signers`, `carbonCopies` or `certifiedDeliveries` (the last
//!   [`SIGNER_ONLY`] of [`REFUSED_ON_RECIPIENT`] on a signer only: the
//!   contract documents them there alone). Besides the list
//!   of spec §8.8, the rule refuses the contract's other recipient types and
//!   a recipient's authentication and signature-provider fields: leaving
//!   them out would change who signs, or how the signer is checked. It
//!   also refuses a top-level `documentBase64`: leaving it out would change
//!   what is signed.
//! - The second group is refused only when the value asks for something:
//!   ignoring an empty or switched-off field changes nothing. `null`,
//!   `false`, an empty list, an empty object and a string that is blank or
//!   says `false` ask for nothing and are accepted. So is one word in each
//!   of three fields, the one that names what this server does anyway:
//!   `email` in `deliveryMethod`, `online` in `signingLocation` and
//!   `no_interaction` in `signerMustAcknowledge`. Every other value asks. The
//!   order is: `envelopeId`, `envelopeDocuments`, [`ASKED_TOP`], [`ASKED_ON_DOCUMENT`] on the items
//!   of `documents`, then [`ASKED_ON_RECIPIENT`] on the same recipients as
//!   above (its last [`ASKED_SIGNER_ONLY`] on a signer only).
//! - After all of those (Plan 1.4b spec §4), on the items of
//!   `documents` of a create and of `PUT …/documents`: `tabs` that hold a
//!   tab, naming `tabs`, then an `applyAnchorTabs` other than absent, `null`,
//!   `true` or `"true"` in any case, naming `applyAnchorTabs`. A signer's own
//!   `tabs` are read by [`crate::tabs`].
//! - A documented field outside sub-project 1 that changes only presentation
//!   ([`IGNORED_ON_CREATE`] on a create, [`IGNORED_FIELDS`]
//!   on an update: a create reads `eventNotification` (Plan 1.7), and 1.4b
//!   stores `envelopeIdStamping` on create and update; `PUT …/documents`
//!   ignores both ([`DOCUMENTS_IGNORED_FIELDS`]); matrix) is accepted,
//!   ignored and logged at `info`, by its name only, once per account and
//!   field name in each process. [`IgnoredFieldLog`] remembers which pairs
//!   were logged.
//!   Its memory cannot be flooded: at most [`MAX_PAIRS`] pairs are
//!   remembered, and once it is full nothing more is remembered or logged.
//! - Every other unknown field is ignored without a log.
//! - Each of these names counts in any case, and the same name twice with
//!   different values is `INVALID_REQUEST_BODY` ([`crate::names`], D-0180).
//!
//! An update (`PUT /envelopes/{envelopeId}`) has its own check,
//! [`check_update_fields`]: it refuses [`REFUSED_ON_UPDATE`], because it does
//! not apply templates or change recipients or documents. A send that left them out would
//! send a different envelope. It then refuses [`ASKED_TOP`] by value, and
//! ignores [`IGNORED_FIELDS`] as above. `envelopeId` there names no envelope
//! to copy: it is ignored, and not compared with the ID of the path.
//!
//! So do the operations on an envelope's recipients and documents:
//! [`check_recipients_fields`] refuses in a body that is itself the
//! recipients object what [`check_fields`] refuses in `recipients`, and
//! [`check_documents_fields`] refuses [`REFUSED_TOP`] and `recipients`, which
//! `PUT …/documents` does not change, then by value `envelopeDocuments`,
//! [`ASKED_TOP`] and
//! [`ASKED_ON_DOCUMENT`], and ignores `envelopeId` and
//! [`DOCUMENTS_IGNORED_FIELDS`].
//!
//! A recipient view refuses nothing, and ignores [`IGNORED_ON_VIEW`]
//! ([`check_view_fields`]; D-0151).

use std::collections::HashSet;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use serde::de::value::MapAccessDeserializer;
use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use signxline_core::AccountId;

use crate::error::ApiError;
use crate::json::Body;
use crate::names::{ContractType, RequestBody};

/// The most `(account, field name)` pairs remembered.
pub const MAX_PAIRS: usize = 10_000;

/// The refused fields at the top level of the definition: those of spec
/// §8.8, then `documentBase64`, content beside `documents` that would
/// otherwise be left out. A document's own `documentBase64`, inside
/// `documents`, is not this field.
pub const REFUSED_TOP: [&str; 4] = [
    "templateId",
    "templateRoles",
    "compositeTemplates",
    "documentBase64",
];

/// The refused recipient types in `recipients`: those of spec §8.8, then
/// the contract's other types that sub-project 1 does not build.
pub const REFUSED_RECIPIENT_TYPES: [&str; 9] = [
    "editors",
    "agents",
    "intermediaries",
    "witnesses",
    "notaries",
    "seals",
    "authorizedSignatories",
    "participants",
    "notaryWitnesses",
];

/// The refused fields of one recipient:
/// how the recipient is authenticated and how the signature is made. The
/// last [`SIGNER_ONLY`] of them are documented on a signer only: on a
/// carbon copy or a certified delivery they are unknown fields, ignored.
/// `null` in any of them counts as not sent.
pub const REFUSED_ON_RECIPIENT: [&str; 7] = [
    "identityVerification",
    "phoneAuthentication",
    "smsAuthentication",
    "idCheckConfigurationName",
    "idCheckInformationInput",
    "recipientSignatureProviders",
    "requireSignerCertificate",
];

/// How many fields at the end of [`REFUSED_ON_RECIPIENT`] the contract
/// documents on a signer only (`recipientSignatureProviders`,
/// `requireSignerCertificate`).
pub const SIGNER_ONLY: usize = 2;

/// The top-level fields refused only when their value asks for something:
/// who may sign, what signers see of each other, where the signing happens,
/// and steps that change the course of the envelope. A create also refuses
/// such an `envelopeId`, before these: it names an envelope to copy.
/// Elsewhere it is ignored, and not compared with the ID of the path. A
/// create and `PUT …/documents` also refuse such an `envelopeDocuments`,
/// documents beside `documents` that would be left out; an update refuses it
/// whatever its value ([`REFUSED_ON_UPDATE`]).
pub const ASKED_TOP: [&str; 4] = [
    "anySigner",
    "enforceSignerVisibility",
    "signingLocation",
    "workflow",
];

/// The fields of one item of `documents` refused only when their value asks
/// for something: where the content comes from, how it is filled in or
/// encrypted, and what a signer must do with the document.
pub const ASKED_ON_DOCUMENT: [&str; 5] = [
    "docGenFormFields",
    "encryptedWithKeyManager",
    "isDocGenDocument",
    "remoteUrl",
    "signerMustAcknowledge",
];

/// The fields of one recipient refused only when their value asks for
/// something. The last [`ASKED_SIGNER_ONLY`] of them are documented on a
/// signer only: on a carbon copy or a certified delivery they are unknown
/// fields, ignored.
pub const ASKED_ON_RECIPIENT: [&str; 10] = [
    "deliveryMethod",
    "documentVisibility",
    "excludedDocuments",
    "socialAuthentications",
    "bulkSendV2Recipient",
    "isBulkRecipient",
    "notaryId",
    "requireSignOnPaper",
    "requireUploadSignature",
    "signInEachLocation",
];

/// How many fields at the end of [`ASKED_ON_RECIPIENT`] the contract
/// documents on a signer only (from `isBulkRecipient` on).
pub const ASKED_SIGNER_ONLY: usize = 5;

/// Every field refused whatever its value, in the order they are looked for.
/// `null` in a field of [`REFUSED_ON_RECIPIENT`] counts as not sent.
pub const REFUSED_FIELDS: [&str; 20] = [
    REFUSED_TOP[0],
    REFUSED_TOP[1],
    REFUSED_TOP[2],
    REFUSED_TOP[3],
    REFUSED_RECIPIENT_TYPES[0],
    REFUSED_RECIPIENT_TYPES[1],
    REFUSED_RECIPIENT_TYPES[2],
    REFUSED_RECIPIENT_TYPES[3],
    REFUSED_RECIPIENT_TYPES[4],
    REFUSED_RECIPIENT_TYPES[5],
    REFUSED_RECIPIENT_TYPES[6],
    REFUSED_RECIPIENT_TYPES[7],
    REFUSED_RECIPIENT_TYPES[8],
    REFUSED_ON_RECIPIENT[0],
    REFUSED_ON_RECIPIENT[1],
    REFUSED_ON_RECIPIENT[2],
    REFUSED_ON_RECIPIENT[3],
    REFUSED_ON_RECIPIENT[4],
    REFUSED_ON_RECIPIENT[5],
    REFUSED_ON_RECIPIENT[6],
];

/// The ignored fields of an update ([`check_update_fields`]) that are
/// logged, all at the top level. `eventNotification` is read by the create
/// only (Plan 1.7). `envelopeIdStamping` is not in it: create and update
/// store it (spec §4, D-0149).
pub const IGNORED_FIELDS: [&str; 2] = ["emailSettings", "eventNotification"];

/// The ignored fields of a create ([`check_fields`]), which reads
/// `eventNotification` and stores `envelopeIdStamping`.
pub const IGNORED_ON_CREATE: [&str; 1] = ["emailSettings"];

/// The ignored fields that `PUT …/documents` ([`check_documents_fields`])
/// logs at the top level: `brandId`, [`IGNORED_FIELDS`] and
/// `envelopeIdStamping`, which that operation does not store.
pub const DOCUMENTS_IGNORED_FIELDS: [&str; 4] = [
    "brandId",
    "emailSettings",
    "eventNotification",
    "envelopeIdStamping",
];

/// The fields an update refuses whatever their value, in the order they are
/// looked for.
pub const REFUSED_ON_UPDATE: [&str; 6] = [
    "recipients",
    "envelopeDocuments",
    "documentBase64",
    "templateId",
    "templateRoles",
    "compositeTemplates",
];

/// Reads the raw definition for the fields of spec §8.8 and the further
/// refused fields of its rule (module documentation). A refused field is
/// `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it; otherwise the ignored fields
/// that are present, in the order of [`IGNORED_ON_CREATE`]. A body that is not
/// JSON, or whose `documents`, `recipients` or recipient lists have the wrong
/// shape, is `INVALID_REQUEST_BODY` as `parse_json` answers it.
pub fn check_fields(body: &[u8]) -> Result<Vec<&'static str>, ApiError> {
    check_fields_of(&Body::new(body, DefinitionProbe::CONTRACT)?, false)
}

/// [`check_fields`] of a body that is parsed too.
pub(crate) fn check_fields_of(body: &Body<'_>, sms: bool) -> Result<Vec<&'static str>, ApiError> {
    let mut probe: DefinitionProbe = body.parse()?;
    probe.enforce_signer_visibility = false;
    if let Some(r) = &mut probe.recipients {
        for item in [
            &mut r.signers,
            &mut r.in_person_signers,
            &mut r.carbon_copies,
            &mut r.certified_deliveries,
        ]
        .into_iter()
        .flatten()
        .flatten()
        {
            item.excluded_documents = false;
            if sms {
                item.allow_phone();
            }
        }
    }
    let refused = probe
        .refused()
        .or_else(|| later_on_documents(probe.documents.as_deref()));
    if let Some(field) = refused {
        return Err(ApiError::NotImplementedInThisRelease { field });
    }
    Ok(probe.ignored())
}

/// Reads the raw body of an update: a field of [`REFUSED_ON_UPDATE`], then
/// one of [`ASKED_TOP`] whose value asks for something, is
/// `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it; otherwise the ignored fields
/// that are present, in the order of [`IGNORED_FIELDS`]. A body that is not a
/// JSON object is `INVALID_REQUEST_BODY` as `parse_json` answers it.
/// `documents` is not a field of this body and is not read.
pub fn check_update_fields(body: &[u8]) -> Result<Vec<&'static str>, ApiError> {
    check_update_fields_of(&Body::new(body, UpdateProbe::CONTRACT)?)
}

/// [`check_update_fields`] of a body that is parsed too.
pub(crate) fn check_update_fields_of(body: &Body<'_>) -> Result<Vec<&'static str>, ApiError> {
    let probe: UpdateProbe = body.parse()?;
    check_mailing(probe.custom_fields.as_ref())?;
    let refused = [
        probe.recipients,
        probe.envelope_documents,
        probe.document_base64,
        probe.template_id,
        probe.template_roles,
        probe.composite_templates,
    ];
    let asked = [
        probe.any_signer,
        probe.enforce_signer_visibility,
        probe.signing_location,
        false,
    ];
    if let Some(field) = first(refused, REFUSED_ON_UPDATE)
        .or_else(|| first(asked, ASKED_TOP))
        .or(probe.workflow.0)
    {
        return Err(ApiError::NotImplementedInThisRelease { field });
    }
    Ok(all(
        [probe.email_settings, probe.event_notification],
        IGNORED_FIELDS,
    ))
}

/// Reads a raw body that is itself the recipients object: a refused
/// recipient type, a refused field of a recipient, or a field of
/// [`ASKED_ON_RECIPIENT`] whose value asks for something, is
/// `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it, in the order
/// [`check_fields`] looks for them. Wrong shapes are `INVALID_REQUEST_BODY`.
pub fn check_recipients_fields(body: &[u8]) -> Result<(), ApiError> {
    check_recipients_fields_of(&Body::new(body, RecipientsProbe::CONTRACT)?, false)
}

/// [`check_recipients_fields`] of a body that is parsed too.
pub(crate) fn check_recipients_fields_of(body: &Body<'_>, sms: bool) -> Result<(), ApiError> {
    let mut probe: RecipientsProbe = body.parse()?;
    for item in [
        &mut probe.signers,
        &mut probe.in_person_signers,
        &mut probe.carbon_copies,
        &mut probe.certified_deliveries,
    ]
    .into_iter()
    .flatten()
    .flatten()
    {
        if sms {
            item.allow_phone()
        }
    }
    match probe.refused().or_else(|| probe.asked()) {
        Some(field) => Err(ApiError::NotImplementedInThisRelease { field }),
        None => Ok(()),
    }
}

/// Reads the raw definition of `PUT …/documents`: a field of [`REFUSED_TOP`],
/// then `recipients`, then `envelopeDocuments` or a field of [`ASKED_TOP`] or
/// of [`ASKED_ON_DOCUMENT`] whose value asks for something, is
/// `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it; otherwise the ignored fields
/// that are present, in the order of [`DOCUMENTS_IGNORED_FIELDS`]
/// (`envelopeIdStamping` included: this operation does not store it, unlike
/// a create or an update). A body that is not a JSON object, or whose
/// `documents` has the wrong shape, is `INVALID_REQUEST_BODY` as
/// `parse_json` answers it.
pub fn check_documents_fields(body: &[u8]) -> Result<Vec<&'static str>, ApiError> {
    check_documents_fields_of(&Body::new(body, DocumentsProbe::CONTRACT)?)
}

/// [`check_documents_fields`] of a body that is parsed too.
pub(crate) fn check_documents_fields_of(body: &Body<'_>) -> Result<Vec<&'static str>, ApiError> {
    let probe: DocumentsProbe = body.parse()?;
    check_mailing(probe.custom_fields.as_ref())?;
    let top = [
        probe.template_id,
        probe.template_roles,
        probe.composite_templates,
        probe.document_base64,
    ];
    let asked = [
        probe.any_signer,
        probe.enforce_signer_visibility,
        probe.signing_location,
        probe.workflow,
    ];
    if let Some(field) = first(top, REFUSED_TOP)
        .or_else(|| first([probe.recipients], ["recipients"]))
        .or_else(|| first([probe.envelope_documents], ["envelopeDocuments"]))
        .or_else(|| first(asked, ASKED_TOP))
        .or_else(|| probe.notification.then_some("notification"))
        .or_else(|| asked_on_documents(probe.documents.as_deref()))
        .or_else(|| later_on_documents(probe.documents.as_deref()))
    {
        return Err(ApiError::NotImplementedInThisRelease { field });
    }
    Ok(all(
        [
            probe.brand_id,
            probe.email_settings,
            probe.event_notification,
            probe.envelope_id_stamping,
        ],
        DOCUMENTS_IGNORED_FIELDS,
    ))
}

/// The keys [`check_documents_fields`] looks for; every other key is skipped
/// unread.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentsProbe {
    #[serde(default, deserialize_with = "asks")]
    notification: bool,
    #[serde(default, deserialize_with = "asks")]
    envelope_documents: bool,
    #[serde(default, deserialize_with = "asks")]
    any_signer: bool,
    #[serde(default, deserialize_with = "asks")]
    enforce_signer_visibility: bool,
    #[serde(default, deserialize_with = "asks_unless_online")]
    signing_location: bool,
    #[serde(default, deserialize_with = "asks")]
    workflow: bool,
    #[serde(default)]
    documents: Option<Vec<DocumentItem>>,
    #[serde(default, deserialize_with = "present")]
    template_id: bool,
    #[serde(default, deserialize_with = "present")]
    template_roles: bool,
    #[serde(default, deserialize_with = "present")]
    composite_templates: bool,
    #[serde(default, deserialize_with = "present")]
    document_base64: bool,
    #[serde(default, deserialize_with = "present")]
    recipients: bool,
    #[serde(default, deserialize_with = "present")]
    brand_id: bool,
    #[serde(default)]
    custom_fields: Option<MailingFields>,
    #[serde(default, deserialize_with = "present")]
    email_settings: bool,
    #[serde(default, deserialize_with = "present")]
    event_notification: bool,
    #[serde(default, deserialize_with = "present")]
    envelope_id_stamping: bool,
}

impl RequestBody for DocumentsProbe {
    const CONTRACT: ContractType = ContractType::EnvelopeDefinition;
}

/// The keys of an update [`check_update_fields`] looks for; every other key
/// is skipped unread.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateProbe {
    #[serde(default, deserialize_with = "present")]
    template_id: bool,
    #[serde(default, deserialize_with = "present")]
    template_roles: bool,
    #[serde(default, deserialize_with = "present")]
    composite_templates: bool,
    #[serde(default, deserialize_with = "asks")]
    any_signer: bool,
    #[serde(default, deserialize_with = "asks")]
    enforce_signer_visibility: bool,
    #[serde(default, deserialize_with = "asks_unless_online")]
    signing_location: bool,
    #[serde(default)]
    workflow: LaterWorkflow,
    #[serde(default, deserialize_with = "present")]
    recipients: bool,
    #[serde(default, deserialize_with = "present")]
    envelope_documents: bool,
    #[serde(default, deserialize_with = "present")]
    document_base64: bool,
    #[serde(default)]
    custom_fields: Option<MailingFields>,
    #[serde(default, deserialize_with = "present")]
    email_settings: bool,
    #[serde(default, deserialize_with = "present")]
    event_notification: bool,
}

impl RequestBody for UpdateProbe {
    const CONTRACT: ContractType = ContractType::Envelope;
}

/// The fields of a recipient view without effect, as [`IGNORED_FIELDS`]:
/// keeping the caller's own session alive, messages to the page around, another
/// layout, the forerunner of `frameAncestors`, and addresses for the events
/// that signxline adds to `returnUrl`.
pub const IGNORED_ON_VIEW: [&str; 7] = [
    "pingUrl",
    "pingFrequency",
    "messageOrigins",
    "displayFormat",
    "xFrameOptions",
    "xFrameOptionsAllowFromUrl",
    "clientURLs",
];

/// Reads the raw body of a recipient view: the fields of [`IGNORED_ON_VIEW`]
/// that are present.
pub(crate) fn check_view_fields(body: &Body<'_>) -> Result<Vec<&'static str>, ApiError> {
    let probe: ViewProbe = body.parse()?;
    let found = [
        probe.ping_url,
        probe.ping_frequency,
        probe.message_origins,
        probe.display_format,
        probe.x_frame_options,
        probe.x_frame_options_allow_from_url,
        probe.client_urls,
    ];
    Ok(all(found, IGNORED_ON_VIEW))
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ViewProbe {
    #[serde(deserialize_with = "present")]
    ping_url: bool,
    #[serde(deserialize_with = "present")]
    ping_frequency: bool,
    #[serde(deserialize_with = "present")]
    message_origins: bool,
    #[serde(deserialize_with = "present")]
    display_format: bool,
    #[serde(deserialize_with = "present")]
    x_frame_options: bool,
    #[serde(deserialize_with = "present")]
    x_frame_options_allow_from_url: bool,
    #[serde(rename = "clientURLs", deserialize_with = "present")]
    client_urls: bool,
}

impl RequestBody for ViewProbe {
    const CONTRACT: ContractType = ContractType::RecipientViewRequest;
}

/// True whenever the key is there, whatever its value (`null` included).
pub(crate) fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    IgnoredAny::deserialize(deserializer).map(|_| true)
}

/// True when the key is there with any value but `null`.
fn present_unless_null<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Option::<IgnoredAny>::deserialize(deserializer).map(|value| value.is_some())
}

/// Whether the value asks for something ([`Asks`]).
pub(crate) fn asks<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    deserializer.deserialize_any(Asks { neutral: None })
}

/// The first part of a workflow that asks for something not built yet. A wrong
/// shape is for the reader of the body.
#[derive(Default)]
struct LaterWorkflow(Option<&'static str>);

impl<'de> Deserialize<'de> for LaterWorkflow {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        let has = |v: &serde_json::Value, key| v.get(key).is_some_and(|v| asks(v).unwrap_or(true));
        if value
            .get("scheduledSending")
            .is_some_and(|v| has(v, "bulkListId"))
        {
            return Ok(Self(Some("bulkListId")));
        }
        Ok(Self(None))
    }
}

/// As [`asks`], for `deliveryMethod`: `email` asks for nothing.
pub(crate) fn asks_unless_email<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<bool, D::Error> {
    deserializer.deserialize_any(Asks {
        neutral: Some("email"),
    })
}

/// As [`asks`], for `signingLocation`: `online` asks for nothing.
fn asks_unless_online<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    deserializer.deserialize_any(Asks {
        neutral: Some("online"),
    })
}

/// As [`asks`], for `signerMustAcknowledge`: `no_interaction` asks for
/// nothing.
fn asks_unless_no_interaction<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<bool, D::Error> {
    deserializer.deserialize_any(Asks {
        neutral: Some("no_interaction"),
    })
}

/// Reads any JSON value and keeps only whether it asks for something. These
/// ask for nothing: `null`, `false`, an empty list, an empty object, and a
/// string that, trimmed and in any ASCII case, is empty, `false` or the
/// neutral word. Every other value asks, the number 0 included. What a list
/// or an object holds is skipped, never built.
struct Asks {
    neutral: Option<&'static str>,
}

impl<'de> Visitor<'de> for Asks {
    type Value = bool;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_none<E: de::Error>(self) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<bool, D::Error> {
        deserializer.deserialize_any(self)
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<bool, E> {
        Ok(v)
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<bool, E> {
        Ok(true)
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<bool, E> {
        Ok(true)
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<bool, E> {
        Ok(true)
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<bool, E> {
        let v = v.trim();
        let is = |word: &str| v.eq_ignore_ascii_case(word);
        Ok(!(v.is_empty() || is("false") || self.neutral.is_some_and(is)))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
        let mut asks = false;
        while seq.next_element::<IgnoredAny>()?.is_some() {
            asks = true;
        }
        Ok(asks)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
        let mut asks = false;
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {
            asks = true;
        }
        Ok(asks)
    }
}

/// The keys of the definition [`check_fields`] looks for, and nothing else:
/// every other key is skipped unread.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DefinitionProbe {
    #[serde(default, deserialize_with = "asks")]
    envelope_id: bool,
    #[serde(default, deserialize_with = "asks")]
    envelope_documents: bool,
    #[serde(default, deserialize_with = "asks")]
    any_signer: bool,
    #[serde(default, deserialize_with = "asks")]
    enforce_signer_visibility: bool,
    #[serde(default, deserialize_with = "asks_unless_online")]
    signing_location: bool,
    #[serde(default)]
    workflow: LaterWorkflow,
    #[serde(default)]
    documents: Option<Vec<DocumentItem>>,
    #[serde(default, deserialize_with = "present")]
    template_id: bool,
    #[serde(default, deserialize_with = "present")]
    template_roles: bool,
    #[serde(default, deserialize_with = "present")]
    composite_templates: bool,
    #[serde(default, deserialize_with = "present")]
    document_base64: bool,
    #[serde(default)]
    recipients: Option<RecipientsProbe>,
    #[serde(default, deserialize_with = "present")]
    email_settings: bool,
}

impl RequestBody for DefinitionProbe {
    const CONTRACT: ContractType = ContractType::EnvelopeDefinition;
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecipientsProbe {
    #[serde(default, deserialize_with = "present")]
    editors: bool,
    #[serde(default, deserialize_with = "present")]
    agents: bool,
    #[serde(default, deserialize_with = "present")]
    intermediaries: bool,
    #[serde(default, deserialize_with = "present")]
    witnesses: bool,
    #[serde(default, deserialize_with = "present")]
    notaries: bool,
    #[serde(default, deserialize_with = "present")]
    seals: bool,
    #[serde(default, deserialize_with = "present")]
    authorized_signatories: bool,
    #[serde(default, deserialize_with = "present")]
    participants: bool,
    #[serde(default, deserialize_with = "present")]
    notary_witnesses: bool,
    #[serde(default)]
    signers: Option<Vec<RecipientProbe>>,
    #[serde(default)]
    in_person_signers: Option<Vec<RecipientProbe>>,
    #[serde(default)]
    carbon_copies: Option<Vec<RecipientProbe>>,
    #[serde(default)]
    certified_deliveries: Option<Vec<RecipientProbe>>,
}

impl RequestBody for RecipientsProbe {
    const CONTRACT: ContractType = ContractType::EnvelopeRecipients;
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecipientProbe {
    #[serde(default, deserialize_with = "present_unless_null")]
    identity_verification: bool,
    #[serde(default, deserialize_with = "present_unless_null")]
    phone_authentication: bool,
    #[serde(default, deserialize_with = "present_unless_null")]
    sms_authentication: bool,
    #[serde(default, deserialize_with = "present_unless_null")]
    id_check_configuration_name: bool,
    #[serde(default, deserialize_with = "present_unless_null")]
    id_check_information_input: bool,
    #[serde(default, deserialize_with = "present_unless_null")]
    recipient_signature_providers: bool,
    #[serde(default, deserialize_with = "present_unless_null")]
    require_signer_certificate: bool,
    #[serde(default, deserialize_with = "asks_unless_email")]
    delivery_method: bool,
    #[serde(default, deserialize_with = "asks")]
    document_visibility: bool,
    #[serde(default, deserialize_with = "asks")]
    excluded_documents: bool,
    #[serde(default, deserialize_with = "asks")]
    social_authentications: bool,
    #[serde(default, deserialize_with = "asks")]
    bulk_send_v2_recipient: bool,
    #[serde(default, deserialize_with = "asks")]
    is_bulk_recipient: bool,
    #[serde(default, deserialize_with = "asks")]
    notary_id: bool,
    #[serde(default, deserialize_with = "asks")]
    require_sign_on_paper: bool,
    #[serde(default, deserialize_with = "asks")]
    require_upload_signature: bool,
    #[serde(default, deserialize_with = "asks")]
    sign_in_each_location: bool,
}

impl RecipientProbe {
    fn allow_phone(&mut self) {
        self.delivery_method = false;
        self.identity_verification = false;
        self.phone_authentication = false;
        self.sms_authentication = false;
        self.id_check_configuration_name = false;
    }
    /// Which of [`REFUSED_ON_RECIPIENT`] this recipient has, in that order.
    /// For a recipient other than a signer, the fields documented on a
    /// signer only are not looked at.
    fn found(&self, signer: bool) -> [bool; 7] {
        let mut found = [
            self.identity_verification,
            self.phone_authentication,
            self.sms_authentication,
            self.id_check_configuration_name,
            self.id_check_information_input,
            self.recipient_signature_providers,
            self.require_signer_certificate,
        ];
        if !signer {
            found[REFUSED_ON_RECIPIENT.len() - SIGNER_ONLY..].fill(false);
        }
        found
    }

    /// Which of [`ASKED_ON_RECIPIENT`] this recipient has with a value that
    /// asks for something, in that order. The fields documented on a signer
    /// only count on a signer only, as in [`RecipientProbe::found`].
    fn asked(&self, signer: bool) -> [bool; ASKED_ON_RECIPIENT.len()] {
        let mut asked = [
            self.delivery_method,
            self.document_visibility,
            self.excluded_documents,
            self.social_authentications,
            self.bulk_send_v2_recipient,
            self.is_bulk_recipient,
            self.notary_id,
            self.require_sign_on_paper,
            self.require_upload_signature,
            self.sign_in_each_location,
        ];
        if !signer {
            asked[ASKED_ON_RECIPIENT.len() - ASKED_SIGNER_ONLY..].fill(false);
        }
        asked
    }
}

/// The keys of one item of `documents` that are looked for; every other
/// key, its content included, is skipped unread.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentProbe {
    /// `tabs` that hold a tab ([`tabs_asks`]).
    #[serde(default, deserialize_with = "tabs_asks")]
    tabs: bool,
    /// `applyAnchorTabs` other than absent, `null`, `true` or `"true"`.
    #[serde(default, deserialize_with = "refused_unless_true")]
    apply_anchor_tabs: bool,
    #[serde(default, deserialize_with = "asks")]
    doc_gen_form_fields: bool,
    #[serde(default, deserialize_with = "asks")]
    encrypted_with_key_manager: bool,
    #[serde(default, deserialize_with = "asks")]
    is_doc_gen_document: bool,
    #[serde(default, deserialize_with = "asks")]
    remote_url: bool,
    #[serde(default, deserialize_with = "asks_unless_no_interaction")]
    signer_must_acknowledge: bool,
}

/// An item of `documents`, which must be a JSON object: serde alone would
/// build a [`DocumentProbe`] from a list too.
struct DocumentItem(DocumentProbe);

impl<'de> Deserialize<'de> for DocumentItem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object;

        impl<'de> Visitor<'de> for Object {
            type Value = DocumentItem;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<DocumentItem, A::Error> {
                DocumentProbe::deserialize(MapAccessDeserializer::new(map)).map(DocumentItem)
            }
        }

        deserializer.deserialize_map(Object)
    }
}

impl DefinitionProbe {
    /// The first refused field: those of [`REFUSED_FIELDS`] in that order,
    /// then those whose value asks for something, at the top level, on a
    /// document and on a recipient. A field of an earlier list wins over one
    /// of a later list, and within a list the earlier field wins, whichever
    /// item holds it.
    fn refused(&self) -> Option<&'static str> {
        let recipients = self.recipients.as_ref();
        self.refused_top()
            .or_else(|| recipients?.refused())
            .or_else(|| {
                let found = [self.envelope_id, self.envelope_documents];
                first(found, ["envelopeId", "envelopeDocuments"])
            })
            .or_else(|| {
                let top = [
                    self.any_signer,
                    self.enforce_signer_visibility,
                    self.signing_location,
                    false,
                ];
                first(top, ASKED_TOP)
            })
            .or(self.workflow.0)
            .or_else(|| asked_on_documents(self.documents.as_deref()))
            .or_else(|| recipients?.asked())
    }

    /// The first field of [`REFUSED_TOP`] present.
    fn refused_top(&self) -> Option<&'static str> {
        let top = [
            self.template_id,
            self.template_roles,
            self.composite_templates,
            self.document_base64,
        ];
        first(top, REFUSED_TOP)
    }

    /// The ignored fields present, in the order of [`IGNORED_ON_CREATE`].
    fn ignored(&self) -> Vec<&'static str> {
        all([self.email_settings], IGNORED_ON_CREATE)
    }
}

pub(crate) fn check_recipient_delete(body: &Body<'_>) -> Result<(), ApiError> {
    let probe: RecipientsProbe = body.parse()?;
    let field = first(
        probe.on_any(|r, _| {
            [
                r.document_visibility,
                r.excluded_documents,
                r.bulk_send_v2_recipient,
                r.is_bulk_recipient,
            ]
        }),
        [
            "documentVisibility",
            "excludedDocuments",
            "bulkSendV2Recipient",
            "isBulkRecipient",
        ],
    );
    match field {
        Some(field) => Err(ApiError::NotImplementedInThisRelease { field }),
        None => Ok(()),
    }
}

impl RecipientsProbe {
    /// The first refused recipient type, else the first refused field on a
    /// recipient, in the order of [`REFUSED_FIELDS`].
    fn refused(&self) -> Option<&'static str> {
        let types = [
            self.editors,
            self.agents,
            self.intermediaries,
            self.witnesses,
            self.notaries,
            self.seals,
            self.authorized_signatories,
            self.participants,
            self.notary_witnesses,
        ];
        first(types, REFUSED_RECIPIENT_TYPES)
            .or_else(|| first(self.on_any(RecipientProbe::found), REFUSED_ON_RECIPIENT))
    }

    /// The first field of [`ASKED_ON_RECIPIENT`] with a value that asks for
    /// something, on any recipient.
    fn asked(&self) -> Option<&'static str> {
        first(self.on_any(RecipientProbe::asked), ASKED_ON_RECIPIENT)
    }

    /// Which flags `flags` sets on at least one recipient. It is told
    /// whether the recipient is a signer.
    fn on_any<const N: usize>(&self, flags: fn(&RecipientProbe, bool) -> [bool; N]) -> [bool; N] {
        let mut on_any = [false; N];
        for (list, signer) in [
            (&self.signers, true),
            (&self.in_person_signers, true),
            (&self.carbon_copies, false),
            (&self.certified_deliveries, false),
        ] {
            for recipient in list.iter().flatten() {
                add(&mut on_any, flags(recipient, signer));
            }
        }
        on_any
    }
}

/// The first field of [`ASKED_ON_DOCUMENT`] with a value that asks for
/// something, on any document.
fn asked_on_documents(documents: Option<&[DocumentItem]>) -> Option<&'static str> {
    let mut on_any = [false; ASKED_ON_DOCUMENT.len()];
    for DocumentItem(document) in documents.unwrap_or_default() {
        let asked = [
            document.doc_gen_form_fields,
            document.encrypted_with_key_manager,
            document.is_doc_gen_document,
            document.remote_url,
            document.signer_must_acknowledge,
        ];
        add(&mut on_any, asked);
    }
    first(on_any, ASKED_ON_DOCUMENT)
}

/// The refusals on `documents` that come after every other one (Plan 1.4b
/// spec §4): a document's `tabs` that hold a tab, naming `tabs`,
/// then an `applyAnchorTabs` that is not true, naming it.
// READING: the spec names these two for `POST /envelopes` (and
// `applyAnchorTabs` for `PUT …/documents` too); `documents[].tabs` is
// refused on `PUT …/documents` as well, as leaving it out would change what
// is signed there just the same (fail closed).
fn later_on_documents(documents: Option<&[DocumentItem]>) -> Option<&'static str> {
    let documents = documents.unwrap_or_default();
    if documents.iter().any(|DocumentItem(d)| d.tabs) {
        return Some("tabs");
    }
    if documents.iter().any(|DocumentItem(d)| d.apply_anchor_tabs) {
        return Some("applyAnchorTabs");
    }
    None
}

/// Whether a document's `tabs` hold a tab: an object one of whose lists
/// asks for something as [`Asks`] reads it (a list with an item, `true`, a
/// string that is not blank or `false` …). `null`, and an object whose
/// every value asks for nothing (`{}`, `{"signHereTabs": []}`), hold none.
/// Any other value asks, as [`Asks`] reads it.
fn tabs_asks<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    deserializer.deserialize_any(TabsAsks)
}

struct TabsAsks;

/// One value of a `tabs` object, read as [`Asks`] reads it.
struct AsksValue(bool);

impl<'de> Deserialize<'de> for AsksValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        asks(deserializer).map(AsksValue)
    }
}

impl<'de> Visitor<'de> for TabsAsks {
    type Value = bool;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_none<E: de::Error>(self) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<bool, D::Error> {
        deserializer.deserialize_any(self)
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<bool, E> {
        Asks { neutral: None }.visit_bool(v)
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<bool, E> {
        Ok(true)
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<bool, E> {
        Ok(true)
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<bool, E> {
        Ok(true)
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<bool, E> {
        Asks { neutral: None }.visit_str(v)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<bool, A::Error> {
        Asks { neutral: None }.visit_seq(seq)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
        let mut asks = false;
        while let Some((_, AsksValue(value))) = map.next_entry::<IgnoredAny, AsksValue>()? {
            asks |= value;
        }
        Ok(asks)
    }
}

/// `applyAnchorTabs` (Plan 1.4b spec §4): absent, `null`, `true` and
/// `"true"` in any ASCII case ask for nothing; every other value is refused.
// READING: `null` is read as absent, as everywhere in a request body; a
// string with white space around `true` is refused (fail closed).
fn refused_unless_true<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    deserializer.deserialize_any(UnlessTrue)
}

struct UnlessTrue;

impl<'de> Visitor<'de> for UnlessTrue {
    type Value = bool;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_none<E: de::Error>(self) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<bool, D::Error> {
        deserializer.deserialize_any(self)
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<bool, E> {
        Ok(!v)
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<bool, E> {
        Ok(true)
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<bool, E> {
        Ok(true)
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<bool, E> {
        Ok(true)
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<bool, E> {
        Ok(!v.eq_ignore_ascii_case("true"))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(true)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(true)
    }
}

/// Sets each flag of `any` that is set in `found`.
fn add<const N: usize>(any: &mut [bool; N], found: [bool; N]) {
    for (any, found) in any.iter_mut().zip(found) {
        *any |= found;
    }
}

/// Every name in `names` whose flag in `found` is set, in order.
fn all<const N: usize>(found: [bool; N], names: [&'static str; N]) -> Vec<&'static str> {
    found
        .into_iter()
        .zip(names)
        .filter_map(|(found, name)| found.then_some(name))
        .collect()
}

/// The first name in `names` whose flag in `found` is set.
fn first<const N: usize>(found: [bool; N], names: [&'static str; N]) -> Option<&'static str> {
    found
        .into_iter()
        .zip(names)
        .find_map(|(found, name)| found.then_some(name))
}

/// The ignored fields already logged, per account, for this process
/// (D-0005). `Debug` shows nothing of the pairs.
#[derive(Default)]
pub struct IgnoredFieldLog {
    seen: Mutex<HashSet<(AccountId, String)>>,
}

impl fmt::Debug for IgnoredFieldLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IgnoredFieldLog").finish_non_exhaustive()
    }
}

impl IgnoredFieldLog {
    /// Records that `account` sent the ignored field `field`. True the first
    /// time the pair is seen (log it); false when it was seen before, or when
    /// [`MAX_PAIRS`] pairs are remembered already (then nothing is stored).
    pub fn note(&self, account: AccountId, field: &str) -> bool {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let pair = (account, field.to_owned());
        if seen.contains(&pair) || seen.len() >= MAX_PAIRS {
            return false;
        }
        seen.insert(pair)
    }

    /// Logs each of `fields` at `info`, by its name only, the first time
    /// [`IgnoredFieldLog::note`] sees it for `account`.
    pub fn note_all(&self, account: AccountId, fields: &[&'static str]) {
        for &field in fields {
            if self.note(account, field) {
                tracing::info!(field, "ignored request field");
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MailingFields {
    text_custom_fields: Option<Vec<FieldName>>,
    list_custom_fields: Option<Vec<FieldName>>,
}
#[derive(Deserialize)]
struct FieldName {
    name: Option<serde_json::Value>,
}
impl RequestBody for MailingFields {
    const CONTRACT: ContractType = ContractType::EnvelopeCustomFields;
}

pub(crate) fn check_mailing(fields: Option<&MailingFields>) -> Result<(), ApiError> {
    if let Some(fields) = fields
        && fields
            .text_custom_fields
            .iter()
            .chain(&fields.list_custom_fields)
            .flatten()
            .any(|f| {
                f.name
                    .as_ref()
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|n| n.eq_ignore_ascii_case("mailingListId"))
            })
    {
        return Err(ApiError::NotImplementedInThisRelease {
            field: "mailingListId",
        });
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    Notice,
    Workflow,
    Visibility,
    Bulk,
}

/// Look at every occurrence so a neutral repeat cannot hide an active option.
pub(crate) fn check_query(
    raw: Option<&str>,
    operation: crate::routes::Operation,
) -> Result<(), ApiError> {
    use crate::routes::Operation::*;
    let Some(raw) = raw else { return Ok(()) };
    for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        let contains = |word: &str| {
            value
                .split(',')
                .any(|v| v.trim().eq_ignore_ascii_case(word))
        };
        let field = match operation {
            EnvelopesGetEnvelopes
                if key.eq_ignore_ascii_case("folder_ids") && contains("expiring_soon") =>
            {
                "expiring_soon"
            }
            EnvelopesGetEnvelopes if key.eq_ignore_ascii_case("order_by") => {
                match ["expire", "action_required", "envelope_name", "signer_list"]
                    .into_iter()
                    .find(|word| value.trim().eq_ignore_ascii_case(word))
                {
                    Some(word) => word,
                    None => continue,
                }
            }
            // An envelope shows itself to its sender, not to its recipients
            // (D-0130).
            EnvelopesGetEnvelopes if key.eq_ignore_ascii_case("user_filter") => {
                match ["recipient", "recipient_only"]
                    .into_iter()
                    .find(|word| value.trim().eq_ignore_ascii_case(word))
                {
                    Some(word) => word,
                    None => continue,
                }
            }
            DocumentsGetDocument | DocumentsGetDocuments
                if key.eq_ignore_ascii_case("documents_by_userid")
                    && !value.trim().is_empty()
                    && !value.trim().eq_ignore_ascii_case("false") =>
            {
                "documents_by_userid"
            }
            _ => continue,
        };
        return Err(ApiError::NotImplementedInThisRelease { field });
    }
    Ok(())
}

/// Classify the first refusal. The request readers report malformed bodies separately.
pub fn refused_feature(body: &[u8], operation: crate::routes::Operation) -> Option<Feature> {
    use crate::routes::Operation::*;
    let error = match operation {
        EnvelopesPostEnvelopes => check_fields(body).err(),
        EnvelopesPutEnvelope => check_update_fields(body).err(),
        DocumentsPutDocuments => check_documents_fields(body).err(),
        RecipientsDeleteRecipients => {
            check_recipient_delete(&Body::new(body, RecipientsProbe::CONTRACT).ok()?).err()
        }
        RecipientsPostRecipients | RecipientsPutRecipients => check_recipients_fields(body).err(),
        CustomFieldsDeleteCustomFields => {
            check_mailing(Some(&crate::json::parse_json(body).ok()?)).err()
        }
        _ => {
            return match operation.operation_id() {
                id if id.starts_with("BulkSendV2CRUD")
                    || matches!(
                        operation,
                        BulkSendV2TestPostBulkSendTestRequest
                            | BulkSendV2SendPostBulkSendRequest
                            | BulkSendV2BatchGetBulkSendBatchStatus
                            | BulkSendV2EnvelopesGetBulkSendBatchEnvelopes
                    ) =>
                {
                    None
                }
                id if id.starts_with("BulkSendV2") => Some(Feature::Bulk),
                id if id.starts_with("NotificationDefaults") => Some(Feature::Notice),
                id if id.starts_with("EnvelopeWorkflow") => Some(Feature::Workflow),
                _ => None,
            };
        }
    };
    let ApiError::NotImplementedInThisRelease { field } = error? else {
        return None;
    };
    match field {
        "notification" => Some(Feature::Notice),
        "workflow" => Some(Feature::Workflow),
        "enforceSignerVisibility" | "excludedDocuments" | "documentVisibility" => {
            Some(Feature::Visibility)
        }
        "isBulkRecipient" | "bulkSendV2Recipient" | "mailingListId" | "bulkListId" => {
            Some(Feature::Bulk)
        }
        _ => None,
    }
}
#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use signxline_core::AccountId;

    use super::{
        ASKED_ON_RECIPIENT, ASKED_SIGNER_ONLY, DOCUMENTS_IGNORED_FIELDS, DefinitionProbe,
        DocumentsProbe, IGNORED_FIELDS, IGNORED_ON_CREATE, IgnoredFieldLog, MAX_PAIRS,
        REFUSED_FIELDS, REFUSED_ON_RECIPIENT, REFUSED_ON_UPDATE, REFUSED_TOP, RecipientProbe,
        RecipientsProbe, SIGNER_ONLY, UpdateProbe, check_documents_fields, check_fields,
        check_recipients_fields, check_update_fields,
    };
    use crate::error::ApiError;
    use crate::model::{DocumentsDefinition, EnvelopeDefinition, EnvelopeUpdate};
    use crate::names::{RequestBody, walk};
    use crate::recipients::RecipientsInput;

    fn check(value: Value) -> Result<Vec<&'static str>, ApiError> {
        check_fields(&serde_json::to_vec(&value).unwrap())
    }

    #[test]
    fn a_pair_is_new_once() {
        let log = IgnoredFieldLog::default();
        let (a, b) = (AccountId::new(), AccountId::new());
        assert!(log.note(a, "brandId"));
        assert!(!log.note(a, "brandId"));
        // Per account and per field name.
        assert!(log.note(b, "brandId"));
        assert!(log.note(a, "notification"));
        assert!(!log.note(b, "brandId"));
        assert_eq!(format!("{log:?}"), "IgnoredFieldLog { .. }");
    }

    #[test]
    fn the_cap_holds() {
        let log = IgnoredFieldLog::default();
        let account = AccountId::new();
        for i in 0..MAX_PAIRS {
            assert!(log.note(account, &format!("f{i}")), "{i}");
        }
        // Full: a new pair is neither new nor stored.
        let other = AccountId::new();
        assert!(!log.note(other, "brandId"));
        assert!(!log.note(other, "brandId"));
        assert!(!log.note(account, "one-more"));
        // An old pair is still not new.
        assert!(!log.note(account, "f0"));
        let len = log.seen.lock().unwrap().len();
        assert_eq!(len, MAX_PAIRS);
    }

    /// Each refused field, where it is documented, with a value, empty ones,
    /// and `null`, which only the fields of a recipient may have.
    #[test]
    fn each_refused_field_is_named() {
        for (i, field) in REFUSED_FIELDS.into_iter().enumerate() {
            for value in [
                json!("x"),
                json!(""),
                json!([]),
                json!({}),
                json!(false),
                Value::Null,
            ] {
                let passes = i >= 13 && value.is_null();
                let body = match i {
                    0..=3 => json!({ field: value }),
                    4..=12 => json!({"recipients": { field: value }}),
                    13..=17 => {
                        json!({"recipients": {"certifiedDeliveries": [{}, { field: value }]}})
                    }
                    _ => json!({"recipients": {"signers": [{}, { field: value }]}}),
                };
                let expected = if passes {
                    Ok(vec![])
                } else {
                    Err(ApiError::NotImplementedInThisRelease { field })
                };
                assert_eq!(check(body.clone()), expected, "{body}");
            }
        }
    }

    /// `documentBase64` is refused beside `documents`, never inside it.
    #[test]
    fn a_documents_own_content_is_accepted() {
        let documents = json!([{"documentId": "1", "documentBase64": "eA=="}]);
        let body = json!({ "documents": documents });
        assert!(check(body.clone()).unwrap().is_empty());
        assert!(check_update(body).unwrap().is_empty());
        let body = json!({"documents": documents, "documentBase64": "eA=="});
        let refused = ApiError::NotImplementedInThisRelease {
            field: "documentBase64",
        };
        assert_eq!(check(body.clone()).unwrap_err(), refused);
        assert_eq!(check_update(body).unwrap_err(), refused);
    }

    #[test]
    fn the_first_refused_field_is_named() {
        let body = json!({
            "recipients": {"editors": [], "signers": [{"signingGroupId": "1"}]},
            "compositeTemplates": [],
        });
        assert_eq!(
            check(body).unwrap_err(),
            ApiError::NotImplementedInThisRelease {
                field: "compositeTemplates"
            }
        );
        // On recipients: the earlier field of the list wins, whichever
        // recipient holds it.
        let body = json!({"recipients": {
            "signers": [{"requireSignerCertificate": "x"}],
            "certifiedDeliveries": [{"phoneAuthentication": {}}],
            "carbonCopies": [{"identityVerification": "1"}],
        }});
        assert_eq!(
            check(body).unwrap_err(),
            ApiError::NotImplementedInThisRelease {
                field: "identityVerification"
            }
        );
        let body = json!({"recipients": {"seals": [], "signers": [{"signingGroupId": "1"}]}});
        assert_eq!(
            check(body).unwrap_err(),
            ApiError::NotImplementedInThisRelease { field: "seals" }
        );
        // The signer-only fields are unknown, so ignored, on the other types.
        let body = json!({"recipients": {
            "carbonCopies": [{"recipientSignatureProviders": [], "requireSignerCertificate": "x"}],
            "certifiedDeliveries": [{"requireSignerCertificate": "x"}],
        }});
        assert_eq!(check(body).unwrap(), Vec::<&str>::new());
        let body = json!({"recipients": {"seals": [], "notaries": []}});
        assert_eq!(
            check(body).unwrap_err(),
            ApiError::NotImplementedInThisRelease { field: "notaries" }
        );
    }

    #[test]
    fn ignored_fields_found_and_others_skipped() {
        let mut body = serde_json::Map::new();
        for field in IGNORED_ON_CREATE.iter().rev() {
            body.insert((*field).to_owned(), json!({"a": 1}));
        }
        body.insert("somethingNew".into(), json!([1, {"templateId": "nested"}]));
        assert_eq!(
            check(Value::Object(body)).unwrap(),
            IGNORED_ON_CREATE.to_vec()
        );
        // Only at the top level; inside a recipient they are other fields.
        let body = json!({"recipients": {"signers": [{"brandId": "x", "templateId": "y"}]}});
        assert!(check(body).unwrap().is_empty());
        assert!(check(json!({"recipients": null})).unwrap().is_empty());
    }

    #[test]
    fn wrong_shapes_are_invalid_request_body() {
        for body in [
            json!([]),
            json!({"recipients": "x"}),
            json!({"recipients": {"signers": {}}}),
            json!({"recipients": {"signers": [1]}}),
        ] {
            assert!(
                matches!(
                    check(body.clone()),
                    Err(ApiError::InvalidRequestBody { .. })
                ),
                "{body}"
            );
        }
    }

    fn check_update(value: Value) -> Result<Vec<&'static str>, ApiError> {
        check_update_fields(&serde_json::to_vec(&value).unwrap())
    }

    #[test]
    fn update_refuses_recipients_and_documents() {
        for field in REFUSED_ON_UPDATE {
            for value in [json!({}), json!([]), Value::Null] {
                assert_eq!(
                    check_update(json!({"status": "sent", field: value})).unwrap_err(),
                    ApiError::NotImplementedInThisRelease { field }
                );
            }
        }
        assert_eq!(
            check_update(json!({"envelopeDocuments": [], "recipients": {}})).unwrap_err(),
            ApiError::NotImplementedInThisRelease {
                field: "recipients"
            }
        );
    }

    #[test]
    fn update_notes_the_ignored_fields() {
        let mut body = serde_json::Map::new();
        for field in IGNORED_FIELDS.iter().rev() {
            body.insert((*field).to_owned(), json!({"recipients": 1}));
        }
        body.insert("somethingNew".into(), json!({"envelopeDocuments": []}));
        assert_eq!(
            check_update(Value::Object(body)).unwrap(),
            IGNORED_FIELDS.to_vec()
        );
        assert!(check_update(json!({})).unwrap().is_empty());
        assert_eq!(
            check_update(json!([])).unwrap_err(),
            ApiError::InvalidRequestBody { path: None }
        );
    }

    /// The refusals of `recipients` hold for a body that is that object.
    #[test]
    fn a_recipients_body_is_checked_as_in_a_definition() {
        let check =
            |value: Value| check_recipients_fields(&serde_json::to_vec(&value).unwrap()).err();
        for (i, field) in REFUSED_FIELDS.into_iter().enumerate().skip(4) {
            let body = match i {
                4..=12 => json!({ field: null }),
                _ => json!({"signers": [{}, { field: {} }]}),
            };
            let refused = ApiError::NotImplementedInThisRelease { field };
            assert_eq!(check(body), Some(refused));
            if i > 12 {
                assert_eq!(check(json!({"signers": [{}, { field: null }]})), None);
            }
        }
        // The top-level fields of a definition are unknown here.
        assert_eq!(check(json!({"templateId": "x", "signers": null})), None);
        assert!(matches!(
            check(json!({"signers": {}})),
            Some(ApiError::InvalidRequestBody { .. })
        ));
    }

    #[test]
    fn a_documents_body_refuses_templates_and_recipients() {
        let check = |value: Value| check_documents_fields(&serde_json::to_vec(&value).unwrap());
        for field in REFUSED_TOP.into_iter().chain(["recipients"]) {
            assert_eq!(
                check(json!({"documents": [], field: null})).unwrap_err(),
                ApiError::NotImplementedInThisRelease { field }
            );
        }
        let body = json!({"brandId": "x", "documents": [{"documentBase64": "eA=="}], "y": 1});
        assert_eq!(check(body).unwrap(), vec!["brandId"]);
    }

    /// `PUT …/documents` does not store `envelopeIdStamping`: it still
    /// ignores and notes it, last of its list (spec §4).
    #[test]
    fn documents_still_note_envelope_id_stamping() {
        let mut body = serde_json::Map::new();
        for field in DOCUMENTS_IGNORED_FIELDS.iter().rev() {
            body.insert((*field).to_owned(), json!("true"));
        }
        body.insert("documents".into(), json!([{"documentId": "1"}]));
        let noted = check_documents(Value::Object(body)).unwrap();
        assert_eq!(noted, DOCUMENTS_IGNORED_FIELDS.to_vec());
        assert_eq!(noted.last(), Some(&"envelopeIdStamping"));
        // A create and an update store it instead: neither notes it.
        let body = json!({"envelopeIdStamping": "true"});
        assert!(check(body.clone()).unwrap().is_empty());
        assert!(check_update(body).unwrap().is_empty());
    }

    // The fields refused only when their value asks for something, written
    // out here so that a slip in the lists of the module shows.
    const TOP: [&str; 4] = [
        "anySigner",
        "enforceSignerVisibility",
        "signingLocation",
        "workflow",
    ];
    const ON_DOCUMENT: [&str; 5] = [
        "docGenFormFields",
        "encryptedWithKeyManager",
        "isDocGenDocument",
        "remoteUrl",
        "signerMustAcknowledge",
    ];
    const ON_ANY_RECIPIENT: [&str; 5] = [
        "deliveryMethod",
        "documentVisibility",
        "excludedDocuments",
        "socialAuthentications",
        "bulkSendV2Recipient",
    ];
    const ON_SIGNER: [&str; 5] = [
        "isBulkRecipient",
        "notaryId",
        "requireSignOnPaper",
        "requireUploadSignature",
        "signInEachLocation",
    ];

    fn check_recipients(value: Value) -> Result<(), ApiError> {
        check_recipients_fields(&serde_json::to_vec(&value).unwrap())
    }

    fn check_documents(value: Value) -> Result<Vec<&'static str>, ApiError> {
        check_documents_fields(&serde_json::to_vec(&value).unwrap())
    }

    fn refused(field: &'static str) -> ApiError {
        ApiError::NotImplementedInThisRelease { field }
    }

    /// Sends `value` in each of those fields, one at a time, in each place
    /// and body where the field is looked for: the field and the error.
    fn answers(value: &Value) -> Vec<(&'static str, Option<ApiError>)> {
        let clone = json!({ "envelopeId": value });
        let beside = json!({ "envelopeDocuments": value });
        let mut out = vec![
            ("envelopeId", check(clone).err()),
            ("envelopeDocuments", check(beside.clone()).err()),
            ("envelopeDocuments", check_documents(beside).err()),
        ];
        for field in TOP {
            let body = json!({ field: value });
            // A create and an update read a workflow.
            if !matches!(field, "enforceSignerVisibility" | "workflow") {
                out.push((field, check(body.clone()).err()));
            }
            if field != "workflow" {
                out.push((field, check_update(body.clone()).err()));
            }
            out.push((field, check_documents(body).err()));
        }
        for field in ON_DOCUMENT {
            let body = json!({"documents": [{"documentId": "1"}, { field: value }]});
            out.push((field, check(body.clone()).err()));
            out.push((field, check_documents(body).err()));
        }
        let on_signer = ON_ANY_RECIPIENT.into_iter().chain(ON_SIGNER);
        let mut on_recipient: Vec<_> = on_signer.map(|field| ("signers", field)).collect();
        for list in ["carbonCopies", "certifiedDeliveries"] {
            on_recipient.extend(ON_ANY_RECIPIENT.map(|field| (list, field)));
        }
        for (list, field) in on_recipient {
            let recipients = json!({ list: [{}, { field: value }] });
            let body = json!({ "recipients": recipients });
            if field != "excludedDocuments" {
                out.push((field, check(body).err()));
            }
            out.push((field, check_recipients(recipients).err()));
        }
        out
    }

    #[test]
    fn a_value_that_asks_is_refused_by_name() {
        for value in [
            json!(true),
            json!("true"),
            json!("x"),
            json!("0"),
            json!("null"),
            json!("SMS"),
            json!("inPerson"),
            json!("view"),
            json!(0),
            json!(-1),
            json!(1.5),
            json!([null]),
            json!([[], {}]),
            json!({"a": null}),
            json!({"a": {"b": []}, "c": 1}),
        ] {
            for (field, got) in answers(&value) {
                assert_eq!(got, Some(refused(field)), "{field}: {value}");
            }
        }
    }

    #[test]
    fn a_value_that_asks_for_nothing_passes() {
        for value in [
            Value::Null,
            json!(false),
            json!(""),
            json!(" \t"),
            json!("false"),
            json!(" FALSE "),
            json!("False"),
            json!([]),
            json!({}),
        ] {
            for (field, got) in answers(&value) {
                assert_eq!(got, None, "{field}: {value}");
            }
        }
    }

    #[test]
    fn later_parts_of_a_workflow_are_named() {
        let body = json!({"workflow": {"scheduledSending": {"bulkListId": "x"}}});
        assert_eq!(check(body.clone()).unwrap_err(), refused("bulkListId"));
        assert_eq!(check_update(body).unwrap_err(), refused("bulkListId"));
        for workflow in [
            json!(null),
            json!("x"),
            json!({"scheduledSending": null, "workflowSteps": [{"recipientRouting": {"rules": {}}}]}),
        ] {
            let body = json!({ "workflow": workflow });
            assert!(check(body.clone()).is_ok());
            assert!(check_update(body).is_ok());
        }
    }

    /// A neutral word passes in its own field and in no other.
    #[test]
    fn neutral_words_hold_for_their_own_field() {
        for (owner, words) in [
            ("deliveryMethod", ["email", "Email", " EMAIL "]),
            ("signingLocation", ["online", "Online", " ONLINE "]),
            (
                "signerMustAcknowledge",
                ["no_interaction", "No_Interaction", " NO_INTERACTION "],
            ),
        ] {
            for word in words {
                for (field, got) in answers(&json!(word)) {
                    let expected = (field != owner).then(|| refused(field));
                    assert_eq!(got, expected, "{field}: {word:?}");
                }
            }
        }
    }

    /// All fields at once, then without the first, and so on: the first one
    /// left is named, although later ones are on earlier items.
    #[test]
    fn asked_fields_are_looked_for_in_order() {
        let first = ["envelopeId", "envelopeDocuments"].into_iter();
        let top = first.chain(TOP).map(|f| ("top", f));
        let on_document = ON_DOCUMENT.map(|f| ("documents", f));
        let on_recipient = ON_ANY_RECIPIENT.into_iter().chain(ON_SIGNER);
        let order: Vec<_> = top
            .chain(on_document)
            .chain(on_recipient.map(|f| ("signers", f)))
            .filter(|(_, f)| {
                !matches!(
                    *f,
                    "enforceSignerVisibility" | "excludedDocuments" | "workflow"
                )
            })
            .collect();
        assert_eq!(order.len(), 18);
        for (i, &(_, expected)) in order.iter().enumerate() {
            let mut body = json!({});
            let (mut documents, mut signers) = (Vec::new(), Vec::new());
            for &(place, field) in order[i..].iter().rev() {
                match place {
                    "top" => body[field] = json!("x"),
                    "documents" => documents.push(json!({ field: "x" })),
                    _ => signers.push(json!({ field: "x" })),
                }
            }
            body["documents"] = json!(documents);
            body["recipients"] = json!({ "signers": signers });
            assert_eq!(check(body).unwrap_err(), refused(expected));
        }
    }

    /// The fields refused with an empty value too are looked for first.
    #[test]
    fn asked_fields_come_after_the_others() {
        let body = json!({
            "envelopeId": "x",
            "workflow": {"a": 1},
            "documents": [{"remoteUrl": "x"}],
            "recipients": {
                "signers": [{"deliveryMethod": "SMS"}],
                "certifiedDeliveries": [{"idCheckInformationInput": {}}],
            },
        });
        assert_eq!(
            check(body.clone()).unwrap_err(),
            refused("idCheckInformationInput")
        );
        assert_eq!(
            check_recipients(body["recipients"].clone()).unwrap_err(),
            refused("idCheckInformationInput")
        );
        assert_eq!(check_documents(body).unwrap_err(), refused("recipients"));
        let body = json!({"anySigner": true, "documentBase64": null});
        assert_eq!(check_update(body).unwrap_err(), refused("documentBase64"));
    }

    #[test]
    fn asked_fields_are_ignored_where_they_are_unknown() {
        // The signer-only ones on another recipient.
        for list in ["carbonCopies", "certifiedDeliveries"] {
            for field in ON_SIGNER {
                let recipients = json!({ list: [{ field: "x" }] });
                assert_eq!(check_recipients(recipients.clone()), Ok(()), "{field}");
                let body = json!({ "recipients": recipients });
                assert_eq!(check(body), Ok(vec![]), "{field}");
            }
        }
        // Outside a create, `envelopeId` names no envelope to copy.
        let body = json!({"envelopeId": "x", "documents": [{}]});
        assert_eq!(check_update(body.clone()), Ok(vec![]));
        assert_eq!(check_documents(body), Ok(vec![]));
        // An update does not read `documents`, whatever its shape.
        for documents in [json!([{"remoteUrl": "x"}]), json!("x"), json!([1])] {
            assert_eq!(check_update(json!({ "documents": documents })), Ok(vec![]));
        }
    }

    #[test]
    fn wrong_shapes_of_documents_are_invalid_request_body() {
        for (documents, path) in [
            (json!("x"), "documents"),
            (json!(false), "documents"),
            (json!({}), "documents"),
            (json!([1]), "documents[0]"),
            (json!([null]), "documents[0]"),
            (json!([{}, "x"]), "documents[1]"),
            // serde alone would build an item from a list.
            (json!([[]]), "documents[0]"),
            (json!([["x"]]), "documents[0]"),
        ] {
            let body = json!({ "documents": documents });
            let invalid = ApiError::InvalidRequestBody {
                path: Some(path.to_owned()),
            };
            assert_eq!(check(body.clone()).unwrap_err(), invalid, "{body}");
            assert_eq!(check_documents(body).unwrap_err(), invalid);
        }
        for body in [json!({}), json!({"documents": null})] {
            assert_eq!(check(body.clone()), Ok(vec![]));
            assert_eq!(check_documents(body), Ok(vec![]));
        }
    }

    /// The name of a key inside such a value is the caller's text: an error
    /// there has no path.
    #[test]
    fn a_broken_value_is_an_error_without_a_path() {
        for body in [
            r#"{"workflow": {"MARKER": tru}}"#,
            r#"{"workflow": {"MARKER": 1"#,
            r#"{"workflow": [1, }"#,
        ] {
            assert_eq!(
                check_fields(body.as_bytes()).unwrap_err(),
                ApiError::InvalidRequestBody { path: None },
                "{body}"
            );
        }
    }

    /// The body of each probe is that of the request type it runs before. The
    /// names a probe looks for are the contract's, but for those that it looks
    /// for in more types than have them.
    #[test]
    fn probes_read_names_of_the_contract() {
        fn pair<P: RequestBody, T: RequestBody>() -> Vec<String> {
            assert_eq!(P::CONTRACT, T::CONTRACT);
            walk::unknown::<P>()
        }
        // The fields documented on a signer only don't count on the others.
        let mut signer_only = vec!["InPersonSigner.isBulkRecipient".to_owned()];
        for other in ["CarbonCopy", "CertifiedDelivery"] {
            let refused = REFUSED_ON_RECIPIENT[REFUSED_ON_RECIPIENT.len() - SIGNER_ONLY..].iter();
            let asked = &ASKED_ON_RECIPIENT[ASKED_ON_RECIPIENT.len() - ASKED_SIGNER_ONLY..];
            signer_only.extend(refused.chain(asked).map(|field| format!("{other}.{field}")));
        }
        assert_eq!(pair::<DefinitionProbe, EnvelopeDefinition>(), signer_only);
        assert_eq!(pair::<RecipientsProbe, RecipientsInput>(), signer_only);
        // Templates are create-only names refused on update. Connect is only logged.
        let on_update = pair::<UpdateProbe, EnvelopeUpdate>();
        assert_eq!(
            on_update,
            [
                "Envelope.templateId",
                "Envelope.templateRoles",
                "Envelope.compositeTemplates",
                "Envelope.eventNotification"
            ]
        );
        assert!(pair::<DocumentsProbe, DocumentsDefinition>().is_empty());
    }

    /// Plan 1.4b spec §4: a document's `tabs` that hold a tab, then
    /// an `applyAnchorTabs` that is not true, after every other refusal, on
    /// a create and on `PUT …/documents`.
    #[test]
    fn document_tabs_and_apply_anchor_tabs_come_last() {
        let docs = |doc: Value| json!({"documents": [{"documentId": "1"}, doc]});
        for value in [
            json!({"textTabs": [{}]}),
            json!({"signHereTabs": [], "zipTabs": [{"x": 1}]}),
            json!({"x": true}),
            json!("x"),
            json!([1]),
        ] {
            let body = docs(json!({ "tabs": value }));
            assert_eq!(check(body.clone()).unwrap_err(), refused("tabs"), "{body}");
            assert_eq!(check_documents(body).unwrap_err(), refused("tabs"));
        }
        for value in [
            Value::Null,
            json!({}),
            json!({"signHereTabs": [], "textTabs": null}),
            json!([]),
        ] {
            let body = docs(json!({ "tabs": value }));
            assert_eq!(check(body.clone()), Ok(vec![]), "{body}");
            assert_eq!(check_documents(body), Ok(vec![]));
        }
        for value in [
            json!(false),
            json!("false"),
            json!("FALSE"),
            json!("x"),
            json!(" true "),
            json!(1),
            json!([]),
            json!({}),
        ] {
            let body = docs(json!({ "applyAnchorTabs": value }));
            let refused = refused("applyAnchorTabs");
            assert_eq!(check(body.clone()).unwrap_err(), refused, "{body}");
            assert_eq!(check_documents(body).unwrap_err(), refused);
        }
        for value in [json!(true), json!("true"), json!("True"), Value::Null] {
            let body = docs(json!({ "applyAnchorTabs": value }));
            assert_eq!(check(body.clone()), Ok(vec![]), "{body}");
            assert_eq!(check_documents(body), Ok(vec![]));
        }
        // Every refusal of today comes first.
        let body = json!({
            "documents": [{"tabs": {"textTabs": [{}]}, "applyAnchorTabs": false}],
            "recipients": {"signers": [{"deliveryMethod": "SMS"}]},
        });
        assert_eq!(check(body).unwrap_err(), refused("deliveryMethod"));
        let body = json!({"documents": [{"remoteUrl": "x", "tabs": {"textTabs": [{}]}}]});
        assert_eq!(check(body.clone()).unwrap_err(), refused("remoteUrl"));
        assert_eq!(check_documents(body).unwrap_err(), refused("remoteUrl"));
        // `tabs` before `applyAnchorTabs`, on whichever document.
        let body = json!({"documents": [{"applyAnchorTabs": false}, {"tabs": {"textTabs": [{}]}}]});
        assert_eq!(check(body.clone()).unwrap_err(), refused("tabs"));
        assert_eq!(check_documents(body).unwrap_err(), refused("tabs"));
    }

    /// Lead 2 of the Task 6 review, for the probe's own types.
    #[test]
    fn probes_accept_unknown_fields() {
        let p: RecipientProbe = serde_json::from_value(json!({"name": "A", "x": [1]})).unwrap();
        assert!(!p.identity_verification);
        assert!(check(json!({"x": {"y": 1}, "recipients": {"z": 1}})).is_ok());
    }
}
