//! Ignored and refused request fields (spec §8.8, D-0005).
//!
//! - A documented field whose omission would change what is signed or who
//!   signs ([`REFUSED_FIELDS`]) is refused with
//!   `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it, rather than silently
//!   sending a different envelope. A key counts as present when it is in the
//!   object, whatever its value, `null` included. [`check_fields`] reads the
//!   raw JSON for them before the definition is parsed into its typed form,
//!   and names the first one found in the order of [`REFUSED_FIELDS`]: the
//!   top level, then the recipient types, then the fields of a recipient of
//!   `signers`, `carbonCopies` or `certifiedDeliveries` (the last
//!   [`SIGNER_ONLY`] of [`REFUSED_ON_RECIPIENT`] on a signer only: the
//!   contract documents them there alone). Besides the list
//!   of spec §8.8, the rule refuses the contract's other recipient types and
//!   a recipient's authentication and signature-provider fields: leaving
//!   them out would change who signs, or how the signer is checked. It
//!   also refuses a top-level `documentBase64`: leaving it out would change
//!   what is signed.
//! - A documented field outside sub-project 1 that changes only presentation
//!   or notification ([`IGNORED_FIELDS`]; `eventNotification` and
//!   `envelopeIdStamping` until 1.7 and 1.4b, matrix) is accepted, ignored
//!   and logged at `info`, by its name only, once per account and field name
//!   in each process. [`IgnoredFieldLog`] remembers which pairs were logged.
//!   Its memory cannot be flooded: at most [`MAX_PAIRS`] pairs are
//!   remembered, and once it is full nothing more is remembered or logged.
//! - Every other unknown field is ignored without a log.
//!
//! An update (`PUT /envelopes/{envelopeId}`) has its own check,
//! [`check_update_fields`]: it refuses [`REFUSED_ON_UPDATE`], because it does
//! not change recipients or documents and a send that left them out would
//! send a different envelope, and ignores [`IGNORED_FIELDS`] as above.
//!
//! So do the operations on an envelope's recipients and documents:
//! [`check_recipients_fields`] refuses in a body that is itself the
//! recipients object what [`check_fields`] refuses in `recipients`, and
//! [`check_documents_fields`] refuses [`REFUSED_TOP`] and `recipients`, which
//! `PUT …/documents` does not change, and ignores [`IGNORED_FIELDS`].

use std::collections::HashSet;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use serde::de::IgnoredAny;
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

/// Every refused field, in the order they are looked for.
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

/// The ignored fields that are logged, all at the top level of the
/// definition.
pub const IGNORED_FIELDS: [&str; 5] = [
    "brandId",
    "notification",
    "emailSettings",
    "eventNotification",
    "envelopeIdStamping",
];

/// The refused fields of an update, in the order they are looked for.
pub const REFUSED_ON_UPDATE: [&str; 3] = ["recipients", "envelopeDocuments", "documentBase64"];

/// Reads the raw definition for the fields of spec §8.8 and the further
/// refused fields of its rule (module documentation). A refused field is
/// `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it; otherwise the ignored fields
/// that are present, in the order of [`IGNORED_FIELDS`]. A body that is not
/// JSON, or whose `recipients` or recipient lists have the wrong shape, is
/// `INVALID_REQUEST_BODY` as [`parse_json`] answers it.
pub fn check_fields(body: &[u8]) -> Result<Vec<&'static str>, ApiError> {
    let probe: DefinitionProbe = parse_json(body)?;
    if let Some(field) = probe.refused() {
        return Err(ApiError::NotImplementedInThisRelease { field });
    }
    Ok(probe.ignored())
}

/// Reads the raw body of an update: a field of [`REFUSED_ON_UPDATE`] is
/// `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it; otherwise the ignored fields
/// that are present, in the order of [`IGNORED_FIELDS`]. A body that is not a
/// JSON object is `INVALID_REQUEST_BODY` as [`parse_json`] answers it.
pub fn check_update_fields(body: &[u8]) -> Result<Vec<&'static str>, ApiError> {
    let probe: UpdateProbe = parse_json(body)?;
    let refused = [
        probe.recipients,
        probe.envelope_documents,
        probe.document_base64,
    ];
    if let Some(field) = first(refused, REFUSED_ON_UPDATE) {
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
/// recipient type, or a refused field of a recipient, is
/// `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it, in the order
/// [`check_fields`] looks for them. Wrong shapes are `INVALID_REQUEST_BODY`.
pub fn check_recipients_fields(body: &[u8]) -> Result<(), ApiError> {
    let probe: RecipientsProbe = parse_json(body)?;
    match probe.refused() {
        Some(field) => Err(ApiError::NotImplementedInThisRelease { field }),
        None => Ok(()),
    }
}

/// Reads the raw definition of `PUT …/documents`: a field of [`REFUSED_TOP`],
/// then `recipients`, is `NOT_IMPLEMENTED_IN_THIS_RELEASE` naming it;
/// otherwise the ignored fields that are present, in the order of
/// [`IGNORED_FIELDS`]. A body that is not a JSON object is
/// `INVALID_REQUEST_BODY` as [`parse_json`] answers it.
pub fn check_documents_fields(body: &[u8]) -> Result<Vec<&'static str>, ApiError> {
    let probe: DocumentsProbe = parse_json(body)?;
    let top = [
        probe.template_id,
        probe.template_roles,
        probe.composite_templates,
        probe.document_base64,
    ];
    if let Some(field) =
        first(top, REFUSED_TOP).or_else(|| first([probe.recipients], ["recipients"]))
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

/// The keys of the definition [`check_fields`] looks for, and nothing else:
/// every other key is skipped unread.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DefinitionProbe {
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
    event_notification: bool,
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
}

impl DefinitionProbe {
    /// The first refused field present, in the order of [`REFUSED_FIELDS`]:
    /// a field of an earlier list wins over one of a later list, also on an
    /// earlier recipient.
    fn refused(&self) -> Option<&'static str> {
        let top = [
            self.template_id,
            self.template_roles,
            self.composite_templates,
            self.document_base64,
        ];
        if let Some(field) = first(top, REFUSED_TOP) {
            return Some(field);
        }
        self.recipients.as_ref()?.refused()
    }

    /// The ignored fields present, in the order of [`IGNORED_FIELDS`].
    fn ignored(&self) -> Vec<&'static str> {
        all(
            [
                self.brand_id,
                self.notification,
                self.email_settings,
                self.event_notification,
                self.envelope_id_stamping,
            ],
            IGNORED_FIELDS,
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
        if let Some(field) = first(types, REFUSED_RECIPIENT_TYPES) {
            return Some(field);
        }
        let mut on_any = [false; 8];
        for (list, signer) in [
            (&self.signers, true),
            (&self.carbon_copies, false),
            (&self.certified_deliveries, false),
        ] {
            for recipient in list.iter().flatten() {
                for (any, found) in on_any.iter_mut().zip(recipient.found(signer)) {
                    *any |= found;
                }
            }
        }
        first(on_any, REFUSED_ON_RECIPIENT)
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
        IGNORED_FIELDS, IgnoredFieldLog, MAX_PAIRS, REFUSED_FIELDS, REFUSED_ON_UPDATE, REFUSED_TOP,
        RecipientProbe, check_documents_fields, check_fields, check_recipients_fields,
        check_update_fields,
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
        for field in IGNORED_FIELDS.iter().rev() {
            body.insert((*field).to_owned(), json!({"a": 1}));
        }
        body.insert("somethingNew".into(), json!([1, {"templateId": "nested"}]));
        assert_eq!(check(Value::Object(body)).unwrap(), IGNORED_FIELDS.to_vec());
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

    /// Lead 2 of the Task 6 review, for the probe's own types.
    #[test]
    fn probes_accept_unknown_fields() {
        let p: RecipientProbe = serde_json::from_value(json!({"name": "A", "x": [1]})).unwrap();
        assert!(!p.signing_group_id);
        assert!(check(json!({"x": {"y": 1}, "recipients": {"z": 1}})).is_ok());
    }
}
