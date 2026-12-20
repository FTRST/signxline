//! Recipients (spec §8.3, the rules of plan Task 9). This task holds what
//! `POST /envelopes` needs: the recipients of an envelope definition, parsed
//! and checked, and the `EnvelopeRecipients` shape `GET ?include=recipients`
//! answers with. Task 9 adds the recipient routes.
//!
//! The types are `signers`, `carbonCopies` and `certifiedDeliveries`;
//! `recipientId` is the caller's, a positive integer checked by
//! [`caller_id`] and unique in the envelope; `recipientIdGuid` is ours;
//! `name` and a well-shaped `email` are required; an `accessCode` is hashed
//! before it is stored and is only ever answered as `"[omitted]"` (D-0134);
//! `requireIdLookup=true` is refused. Tabs are accepted and ignored until
//! 1.4b (matrix).

use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use signxline_core::Secret;
use signxline_core::envelope::{RecipientKind, caller_id};
use signxline_store::RecipientRow;

use crate::error::ApiError;
use crate::model::{opt_date_time, opt_str_or_bool, opt_str_or_num, shown_id};

/// The longest email address accepted, in bytes (RFC 5321 §4.5.3.1.3 less
/// the angle brackets).
pub const MAX_EMAIL_LEN: usize = 254;

/// What a response says in place of an access code (D-0134).
pub const OMITTED: &str = "[omitted]";

// ------------------------------------------------------------- requests

/// The `recipients` of an envelope definition: the three types of this plan.
/// The others are refused before this is parsed ([`crate::fields`]).
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipientsInput {
    #[serde(default)]
    pub signers: Option<Vec<RecipientInput>>,
    #[serde(default)]
    pub carbon_copies: Option<Vec<RecipientInput>>,
    #[serde(default)]
    pub certified_deliveries: Option<Vec<RecipientInput>>,
}

/// One recipient of a request. `Debug` shows whether an access code was
/// sent, never the code.
#[derive(Default, Deserialize)]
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
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailNotificationInput {
    #[serde(default)]
    pub email_subject: Option<String>,
    #[serde(default)]
    pub email_body: Option<String>,
}

/// A recipient that passed the checks, not stored yet. The access code is
/// still the caller's text, held as a [`Secret`] (its `Debug` is
/// `Secret(***)`) until the create flow hashes it.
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
/// `ENVELOPE_HAS_DUPLICATE_RECIPIENTS`.
pub fn check_new(input: Option<RecipientsInput>) -> Result<Vec<NewRecipient>, ApiError> {
    let Some(input) = input else {
        return Ok(Vec::new());
    };
    let mut seen = HashSet::new();
    let mut checked = Vec::new();
    for (kind, list) in [
        (RecipientKind::Signer, input.signers),
        (RecipientKind::CarbonCopy, input.carbon_copies),
        (RecipientKind::CertifiedDelivery, input.certified_deliveries),
    ] {
        for recipient in list.into_iter().flatten() {
            let recipient = check_one(kind, recipient)?;
            if !seen.insert(recipient.recipient_id) {
                return Err(ApiError::EnvelopeHasDuplicateRecipients);
            }
            checked.push(recipient);
        }
    }
    Ok(checked)
}

/// One recipient of type `kind`, checked: its `recipientId`
/// (`INVALID_RECIPIENT_ID`, repeating the ID only as [`shown_id`] allows),
/// `requireIdLookup`, `name` (`INVALID_REQUEST_PARAMETER`), `email`
/// (`INVALID_EMAIL_ADDRESS_FOR_RECIPIENT`, never repeating the address) and
/// `routingOrder` (a positive integer, 1 when absent;
/// `INVALID_REQUEST_PARAMETER`). An empty `accessCode` or `clientUserId` is
/// none.
pub fn check_one(kind: RecipientKind, input: RecipientInput) -> Result<NewRecipient, ApiError> {
    let raw_id = input.recipient_id.unwrap_or_default();
    let recipient_id = caller_id(&raw_id).map_err(|_| ApiError::InvalidRecipientId {
        recipient_id: shown_id(&raw_id),
    })?;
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
/// the count, and the current routing order once the envelope has one.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipientsResponse {
    pub signers: Vec<RecipientResponse>,
    pub carbon_copies: Vec<RecipientResponse>,
    pub certified_deliveries: Vec<RecipientResponse>,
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
    let mut out = RecipientsResponse {
        signers: Vec::new(),
        carbon_copies: Vec::new(),
        certified_deliveries: Vec::new(),
        recipient_count: rows.len().to_string(),
        current_routing_order: current_routing_order.map(|o| o.to_string()),
    };
    for row in rows {
        let recipient = recipient_response(row)?;
        match row.kind {
            RecipientKind::Signer => out.signers.push(recipient),
            RecipientKind::CarbonCopy => out.carbon_copies.push(recipient),
            RecipientKind::CertifiedDelivery => out.certified_deliveries.push(recipient),
        }
    }
    Ok(out)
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
