//! Ignored and refused request fields (spec §8.8, D-0005).
//!
//! - A documented field whose omission would change what is signed, who
//!   signs or how a signer is checked is refused with
//!   `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it, rather than silently
//!   sending a different envelope. [`check_fields`] reads the raw JSON for
//!   them before the definition is parsed into its typed form. There are two
//!   groups, looked for one after the other.
//! - The first group ([`REFUSED_FIELDS`]) is refused whatever the value: a
//!   key counts as present when it is in the object, `null` included. The
//!   first one found is named, in the order of [`REFUSED_FIELDS`]: the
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
//! - A documented field outside sub-project 1 that changes only presentation
//!   or notification ([`IGNORED_ON_CREATE`]; `envelopeIdStamping` until
//!   1.4b, matrix) is accepted, ignored
//!   and logged at `info`, by its name only, once per account and field name
//!   in each process. [`IgnoredFieldLog`] remembers which pairs were logged.
//!   Its memory cannot be flooded: at most [`MAX_PAIRS`] pairs are
//!   remembered, and once it is full nothing more is remembered or logged.
//! - Every other unknown field is ignored without a log.
//!
//! An update (`PUT /envelopes/{envelopeId}`) has its own check,
//! [`check_update_fields`]: it refuses [`REFUSED_ON_UPDATE`], because it does
//! not change recipients or documents and a send that left them out would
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
//! [`ASKED_ON_DOCUMENT`], and ignores `envelopeId` and [`IGNORED_FIELDS`].

use std::collections::HashSet;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use serde::de::value::MapAccessDeserializer;
use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use signxline_core::AccountId;

use crate::error::ApiError;
use crate::json::parse_json;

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
pub const REFUSED_RECIPIENT_TYPES: [&str; 10] = [
    "inPersonSigners",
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

/// The refused fields of one recipient: `signingGroupId` (spec §8.8), then
/// how the recipient is authenticated and how the signature is made. The
/// last [`SIGNER_ONLY`] of them are documented on a signer only: on a
/// carbon copy or a certified delivery they are unknown fields, ignored.
pub const REFUSED_ON_RECIPIENT: [&str; 8] = [
    "signingGroupId",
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
pub const ASKED_ON_RECIPIENT: [&str; 11] = [
    "deliveryMethod",
    "documentVisibility",
    "excludedDocuments",
    "signingGroupName",
    "signingGroupUsers",
    "socialAuthentications",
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
pub const REFUSED_FIELDS: [&str; 22] = [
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
    REFUSED_RECIPIENT_TYPES[9],
    REFUSED_ON_RECIPIENT[0],
    REFUSED_ON_RECIPIENT[1],
    REFUSED_ON_RECIPIENT[2],
    REFUSED_ON_RECIPIENT[3],
    REFUSED_ON_RECIPIENT[4],
    REFUSED_ON_RECIPIENT[5],
    REFUSED_ON_RECIPIENT[6],
    REFUSED_ON_RECIPIENT[7],
];

/// The ignored fields of an update and of `PUT …/documents` that are logged,
/// all at the top level. `eventNotification` is read by the create only.
pub const IGNORED_FIELDS: [&str; 5] = [
    "brandId",
    "notification",
    "emailSettings",
    "eventNotification",
    "envelopeIdStamping",
];

/// The ignored fields of a create, which does read `eventNotification`.
pub const IGNORED_ON_CREATE: [&str; 4] = [
    "brandId",
    "notification",
    "emailSettings",
    "envelopeIdStamping",
];

/// The fields an update refuses whatever their value, in the order they are
/// looked for.
pub const REFUSED_ON_UPDATE: [&str; 3] = ["recipients", "envelopeDocuments", "documentBase64"];

/// Reads the raw definition for the fields of spec §8.8 and the further
/// refused fields of its rule (module documentation). A refused field is
/// `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it; otherwise the ignored fields
/// that are present, in the order of [`IGNORED_ON_CREATE`]. A body that is not
/// JSON, or whose `documents`, `recipients` or recipient lists have the wrong
/// shape, is `INVALID_REQUEST_BODY` as [`parse_json`] answers it.
pub fn check_fields(body: &[u8]) -> Result<Vec<&'static str>, ApiError> {
    let probe: DefinitionProbe = parse_json(body)?;
    if let Some(field) = probe.refused() {
        return Err(ApiError::NotImplementedInThisRelease { field });
    }
    Ok(probe.ignored())
}

/// Reads the raw body of an update: a field of [`REFUSED_ON_UPDATE`], then
/// one of [`ASKED_TOP`] whose value asks for something, is
/// `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it; otherwise the ignored fields
/// that are present, in the order of [`IGNORED_FIELDS`]. A body that is not a
/// JSON object is `INVALID_REQUEST_BODY` as [`parse_json`] answers it.
/// `documents` is not a field of this body and is not read.
pub fn check_update_fields(body: &[u8]) -> Result<Vec<&'static str>, ApiError> {
    let probe: UpdateProbe = parse_json(body)?;
    let refused = [
        probe.recipients,
        probe.envelope_documents,
        probe.document_base64,
    ];
    let asked = [
        probe.any_signer,
        probe.enforce_signer_visibility,
        probe.signing_location,
        probe.workflow,
    ];
    if let Some(field) = first(refused, REFUSED_ON_UPDATE).or_else(|| first(asked, ASKED_TOP)) {
        return Err(ApiError::NotImplementedInThisRelease { field });
    }
    Ok(all(
        [
            probe.brand_id,
            probe.notification,
            probe.email_settings,
            probe.event_notification,
            probe.envelope_id_stamping,
        ],
        IGNORED_FIELDS,
    ))
}

/// Reads a raw body that is itself the recipients object: a refused
/// recipient type, a refused field of a recipient, or a field of
/// [`ASKED_ON_RECIPIENT`] whose value asks for something, is
/// `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it, in the order
/// [`check_fields`] looks for them. Wrong shapes are `INVALID_REQUEST_BODY`.
pub fn check_recipients_fields(body: &[u8]) -> Result<(), ApiError> {
    let probe: RecipientsProbe = parse_json(body)?;
    match probe.refused().or_else(|| probe.asked()) {
        Some(field) => Err(ApiError::NotImplementedInThisRelease { field }),
        None => Ok(()),
    }
}

/// Reads the raw definition of `PUT …/documents`: a field of [`REFUSED_TOP`],
/// then `recipients`, then `envelopeDocuments` or a field of [`ASKED_TOP`] or
/// of [`ASKED_ON_DOCUMENT`] whose value asks for something, is
/// `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it; otherwise the ignored fields
/// that are present, in the order of [`IGNORED_FIELDS`]. A body that is not a
/// JSON object, or whose `documents` has the wrong shape, is
/// `INVALID_REQUEST_BODY` as [`parse_json`] answers it.
pub fn check_documents_fields(body: &[u8]) -> Result<Vec<&'static str>, ApiError> {
    let probe: DocumentsProbe = parse_json(body)?;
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
        .or_else(|| asked_on_documents(probe.documents.as_deref()))
    {
        return Err(ApiError::NotImplementedInThisRelease { field });
    }
    Ok(all(
        [
            probe.brand_id,
            probe.notification,
            probe.email_settings,
            probe.event_notification,
            probe.envelope_id_stamping,
        ],
        IGNORED_FIELDS,
    ))
}

/// The keys [`check_documents_fields`] looks for; every other key is skipped
/// unread.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentsProbe {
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
    #[serde(default, deserialize_with = "present")]
    notification: bool,
    #[serde(default, deserialize_with = "present")]
    email_settings: bool,
    #[serde(default, deserialize_with = "present")]
    event_notification: bool,
    #[serde(default, deserialize_with = "present")]
    envelope_id_stamping: bool,
}

/// The keys of an update [`check_update_fields`] looks for; every other key
/// is skipped unread.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateProbe {
    #[serde(default, deserialize_with = "asks")]
    any_signer: bool,
    #[serde(default, deserialize_with = "asks")]
    enforce_signer_visibility: bool,
    #[serde(default, deserialize_with = "asks_unless_online")]
    signing_location: bool,
    #[serde(default, deserialize_with = "asks")]
    workflow: bool,
    #[serde(default, deserialize_with = "present")]
    recipients: bool,
    #[serde(default, deserialize_with = "present")]
    envelope_documents: bool,
    #[serde(default, deserialize_with = "present")]
    document_base64: bool,
    #[serde(default, deserialize_with = "present")]
    brand_id: bool,
    #[serde(default, deserialize_with = "present")]
    notification: bool,
    #[serde(default, deserialize_with = "present")]
    email_settings: bool,
    #[serde(default, deserialize_with = "present")]
    event_notification: bool,
    #[serde(default, deserialize_with = "present")]
    envelope_id_stamping: bool,
}

/// True whenever the key is there, whatever its value (`null` included).
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    IgnoredAny::deserialize(deserializer).map(|_| true)
}

/// Whether the value asks for something ([`Asks`]).
pub(crate) fn asks<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    deserializer.deserialize_any(Asks { neutral: None })
}

/// As [`asks`], for `deliveryMethod`: `email` asks for nothing.
fn asks_unless_email<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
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
    #[serde(default)]
    recipients: Option<RecipientsProbe>,
    #[serde(default, deserialize_with = "present")]
    brand_id: bool,
    #[serde(default, deserialize_with = "present")]
    notification: bool,
    #[serde(default, deserialize_with = "present")]
    email_settings: bool,
    #[serde(default, deserialize_with = "present")]
    envelope_id_stamping: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecipientsProbe {
    #[serde(default, deserialize_with = "present")]
    in_person_signers: bool,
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
    carbon_copies: Option<Vec<RecipientProbe>>,
    #[serde(default)]
    certified_deliveries: Option<Vec<RecipientProbe>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecipientProbe {
    #[serde(default, deserialize_with = "present")]
    signing_group_id: bool,
    #[serde(default, deserialize_with = "present")]
    identity_verification: bool,
    #[serde(default, deserialize_with = "present")]
    phone_authentication: bool,
    #[serde(default, deserialize_with = "present")]
    sms_authentication: bool,
    #[serde(default, deserialize_with = "present")]
    id_check_configuration_name: bool,
    #[serde(default, deserialize_with = "present")]
    id_check_information_input: bool,
    #[serde(default, deserialize_with = "present")]
    recipient_signature_providers: bool,
    #[serde(default, deserialize_with = "present")]
    require_signer_certificate: bool,
    #[serde(default, deserialize_with = "asks_unless_email")]
    delivery_method: bool,
    #[serde(default, deserialize_with = "asks")]
    document_visibility: bool,
    #[serde(default, deserialize_with = "asks")]
    excluded_documents: bool,
    #[serde(default, deserialize_with = "asks")]
    signing_group_name: bool,
    #[serde(default, deserialize_with = "asks")]
    signing_group_users: bool,
    #[serde(default, deserialize_with = "asks")]
    social_authentications: bool,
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
    /// Which of [`REFUSED_ON_RECIPIENT`] this recipient has, in that order.
    /// For a recipient other than a signer, the fields documented on a
    /// signer only are not looked at.
    fn found(&self, signer: bool) -> [bool; 8] {
        let mut found = [
            self.signing_group_id,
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
            self.signing_group_name,
            self.signing_group_users,
            self.social_authentications,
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
                    self.workflow,
                ];
                first(top, ASKED_TOP)
            })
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
        all(
            [
                self.brand_id,
                self.notification,
                self.email_settings,
                self.envelope_id_stamping,
            ],
            IGNORED_ON_CREATE,
        )
    }
}

impl RecipientsProbe {
    /// The first refused recipient type, else the first refused field on a
    /// recipient, in the order of [`REFUSED_FIELDS`].
    fn refused(&self) -> Option<&'static str> {
        let types = [
            self.in_person_signers,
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

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use signxline_core::AccountId;

    use super::{
        IGNORED_FIELDS, IGNORED_ON_CREATE, IgnoredFieldLog, MAX_PAIRS, REFUSED_FIELDS,
        REFUSED_ON_UPDATE, REFUSED_TOP, RecipientProbe, check_documents_fields, check_fields,
        check_recipients_fields, check_update_fields,
    };
    use crate::error::ApiError;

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

    /// Each refused field, where it is documented, with a value and with
    /// `null`.
    #[test]
    fn each_refused_field_is_named() {
        for (i, field) in REFUSED_FIELDS.into_iter().enumerate() {
            for value in [json!("x"), Value::Null] {
                let body = match i {
                    0..=3 => json!({ field: value }),
                    4..=13 => json!({"recipients": { field: value }}),
                    14..=19 => {
                        json!({"recipients": {"certifiedDeliveries": [{}, { field: value }]}})
                    }
                    _ => json!({"recipients": {"signers": [{}, { field: value }]}}),
                };
                assert_eq!(
                    check(body.clone()).unwrap_err(),
                    ApiError::NotImplementedInThisRelease { field },
                    "{body}"
                );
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
            "carbonCopies": [{"signingGroupId": "1"}],
        }});
        assert_eq!(
            check(body).unwrap_err(),
            ApiError::NotImplementedInThisRelease {
                field: "signingGroupId"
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
        let body = json!({"recipients": {"notaries": [], "inPersonSigners": []}});
        assert_eq!(
            check(body).unwrap_err(),
            ApiError::NotImplementedInThisRelease {
                field: "inPersonSigners"
            }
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
                4..=13 => json!({ field: null }),
                _ => json!({"signers": [{}, { field: null }]}),
            };
            let refused = ApiError::NotImplementedInThisRelease { field };
            assert_eq!(check(body), Some(refused));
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
    const ON_ANY_RECIPIENT: [&str; 6] = [
        "deliveryMethod",
        "documentVisibility",
        "excludedDocuments",
        "signingGroupName",
        "signingGroupUsers",
        "socialAuthentications",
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
            out.push((field, check(body.clone()).err()));
            out.push((field, check_update(body.clone()).err()));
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
            out.push((field, check(body).err()));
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
            .collect();
        assert_eq!(order.len(), 22);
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

    /// The fields refused whatever their value are looked for first.
    #[test]
    fn asked_fields_come_after_the_others() {
        let body = json!({
            "envelopeId": "x",
            "workflow": {"a": 1},
            "documents": [{"remoteUrl": "x"}],
            "recipients": {
                "signers": [{"deliveryMethod": "SMS"}],
                "certifiedDeliveries": [{"idCheckInformationInput": null}],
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

    /// Lead 2 of the Task 6 review, for the probe's own types.
    #[test]
    fn probes_accept_unknown_fields() {
        let p: RecipientProbe = serde_json::from_value(json!({"name": "A", "x": [1]})).unwrap();
        assert!(!p.signing_group_id);
        assert!(check(json!({"x": {"y": 1}, "recipients": {"z": 1}})).is_ok());
    }
}
