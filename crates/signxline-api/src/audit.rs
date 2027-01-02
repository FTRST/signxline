//! An envelope's audit events (Plan 1.3 Task 11; spec §8.6; D-0137):
//! `GET …/envelopes/{envelopeId}/audit_events`.
//!
//! The envelope is read first, as the caller may see it (spec §7.3, D-0130):
//! one that is not visible is `ENVELOPE_DOES_NOT_EXIST`, as one that does not
//! exist. Then its events are read in the same transaction, by `seq`, and
//! answered as `auditEvents`, each a list of `eventFields` name and value
//! pairs: `logTime`, `Source` (`API` for a user, `Signing` for a
//! recipient, `System`), `UserName`,
//! `UserId`, `Action`, `Message`, `EnvelopeStatus`, `ClientIPAddress`.
//!
//! **Message.** signxline's own wording, built only from the action and
//! its details (`message`). The details name recipients, documents and
//! custom fields by ID. Sending to a group also records its name.
//! The details of `view_created`
//! say, in the caller's own words, how the caller authenticated the recipient.
//!
//! **The chain is checked on every read.** A chain that
//! `signxline_core::audit::verify_chain` refuses, or one with no event at all
//! (every envelope has its `create` event), is a fault: `500`, logged with
//! the envelope's ID and the index of the record, never the record's
//! contents. A chain whose last events were cut off still verifies: the
//! envelope's row stores no last `seq` or hash to hold it against. The
//! append-only triggers of the `audit_event` table are what refuse a
//! `DELETE`.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::RawPathParamsRejection;
use axum::extract::{RawPathParams, State};
use serde::Serialize;
use signxline_core::EnvelopeId;
use signxline_core::audit::{Actor, AuditRecord, verify_chain};
use signxline_store::AuditEventRow;

use crate::envelopes::{path_envelope_id, store_error};
use crate::error::ApiError;
use crate::guard::Caller;
use crate::model::date_time;
use crate::state::ApiState;

// ------------------------------------------------------------ responses

/// The contract's `envelopeAuditEventResponse`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEventsResponse {
    pub audit_events: Vec<AuditEventResponse>,
}

/// The contract's `envelopeAuditEvent`: one event's fields, in the order of
/// the module documentation.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEventResponse {
    pub event_fields: Vec<NameValue>,
}

/// The contract's `nameValue`, with only `name` and `value`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NameValue {
    pub name: String,
    pub value: String,
}

pub(crate) fn phone_event(
    action: &str,
    details: &BTreeMap<String, String>,
) -> Option<&'static str> {
    let channel = details.get("channel").map(String::as_str);
    let text = channel == Some("sms");
    let whatsapp = channel == Some("whatsapp");
    Some(match action {
        "mail_sent" if whatsapp => "WhatsApp message sent",
        "mail_failed" if whatsapp => "WhatsApp delivery failed",
        "mail_unconfirmed" if whatsapp => "WhatsApp delivery uncertain",
        "mail_dropped" if whatsapp => "WhatsApp message cancelled",
        "text_undelivered" if whatsapp => "WhatsApp message not delivered",
        "mail_sent" if text => "Text sent",
        "mail_failed" if text => "Text delivery failed",
        "mail_unconfirmed" if text => "Text delivery uncertain",
        "mail_dropped" if text => "Text cancelled",
        "text_undelivered" => "Text not delivered",
        "texts_stopped" => "Message limit reached",
        "access_code_accepted" => "Access code accepted",
        "access_code_failed" => "Access code incorrect",
        "phone_code_sent" => "Phone code sent",
        "phone_code_failed" => "Phone code incorrect",
        "phone_code_accepted" => "Phone code accepted",
        "phone_locked" => "Phone check locked",
        "phone_code_refused" => "Provider refused phone code",
        _ => return None,
    })
}

/// The `Message` of an event: the sentence for its action, then, when it
/// has details, ` (` and the pairs as `key: value`, in key order, joined by
/// `; `, and `)`. An action without a sentence is named as it is stored.
pub(crate) fn message(action: &str, details: &BTreeMap<String, String>) -> String {
    let sentence = match action {
        "create" => "Envelope created",
        "update" => "Envelope changed",
        "send" => "Envelope sent",
        "resend" => "Envelope resent",
        "void" => "Envelope voided",
        "move" => "Envelope moved",
        "add_recipient" => "Recipient added",
        "change_recipient" => "Recipient changed",
        "remove_recipient" => "Recipient removed",
        "sent_to_group" => "Sent to signing group",
        "hold_taken" => "Member took the envelope",
        "hold_released" => "Member gave back the envelope",
        "hold_lapsed" => "Signing group hold lapsed",
        "delivered" => "Recipient delivered",
        // The core's `Finalize` completes the envelope, and names nobody.
        "files_sealed" => "Files sealed",
        "downloaded" => "Files downloaded",
        "completed" if !details.contains_key("recipient_id") => "Envelope completed",
        "completed" => "Recipient completed",
        "declined" => "Recipient declined",
        "authentication_failed" => "Recipient failed authentication",
        "view_created" => "Signing view created",
        "add_document" => "Document added",
        "replace_document" => "Document replaced",
        "delete_document" => "Document deleted",
        "order_document" => "Document moved",
        "add_custom_field" => "Custom field added",
        "update_custom_field" => "Custom field changed",
        "delete_custom_field" => "Custom field deleted",
        other => phone_event(other, details).unwrap_or(other),
    };
    if details.is_empty() {
        return sentence.to_owned();
    }
    let pairs: Vec<String> = details
        .iter()
        .map(|(key, value)| format!("{key}: {value}"))
        .collect();
    format!("{sentence} ({})", pairs.join("; "))
}

/// The `eventFields` of one record, every value a string.
fn event_fields(record: &AuditRecord) -> Result<Vec<NameValue>, ApiError> {
    let (source, user_name, user_id) = match &record.actor {
        Actor::User { id, name } => ("API", name.clone(), id.to_string()),
        Actor::Recipient { guid, name } => ("Signing", name.clone(), guid.to_string()),
        Actor::System => ("System", String::new(), String::new()),
    };
    let pairs = [
        ("logTime", date_time(record.at)?),
        ("Source", source.to_owned()),
        ("UserName", user_name),
        ("UserId", user_id),
        ("Action", record.action.clone()),
        ("Message", message(&record.action, &record.details)),
        ("EnvelopeStatus", record.envelope_status.as_str().to_owned()),
        (
            "ClientIPAddress",
            record.client_ip.clone().unwrap_or_default(),
        ),
    ];
    Ok(pairs
        .into_iter()
        .map(|(name, value)| NameValue {
            name: name.to_owned(),
            value,
        })
        .collect())
}

/// Whether `rows` are a whole, unbroken chain of the envelope `envelope_id`,
/// in order. None at all is a fault too: every envelope has its `create`
/// event. A fault is logged with the envelope's ID and the record's index
/// only.
pub(crate) fn check_chain(envelope_id: EnvelopeId, rows: &[AuditEventRow]) -> Result<(), ApiError> {
    let broken = |at: usize| {
        ApiError::internal(
            "audit chain",
            &format!("envelope {envelope_id}: the audit chain breaks at record {at}"),
        )
    };
    let Some(first) = rows.first() else {
        return Err(ApiError::internal(
            "audit chain",
            &format!("envelope {envelope_id}: no audit event"),
        ));
    };
    // `verify_chain` holds every record to the first one's envelope.
    if first.record.envelope_id != envelope_id {
        return Err(broken(0));
    }
    let chain: Vec<_> = rows
        .iter()
        .map(|row| (row.record.clone(), row.hash))
        .collect();
    verify_chain(&chain).map_err(broken)
}

// ----------------------------------------------------------- operations

/// `AuditEvents_GetAuditEvents`: the envelope's audit events (module
/// documentation).
pub async fn get_audit_events(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
) -> Result<Json<AuditEventsResponse>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let rows = read_events(&state, &caller, envelope_id).await?;
    check_chain(envelope_id, &rows)?;
    let audit_events = rows
        .into_iter()
        .map(|mut row| {
            // Templates stay the owner's (D-0329). The chain is checked above
            // with the record as it is stored.
            if caller.permission().is_some() {
                row.record
                    .details
                    .retain(|key, _| key != "template_ids" && key != "roles_left_out");
            }
            Ok(AuditEventResponse {
                event_fields: event_fields(&row.record)?,
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    Ok(Json(AuditEventsResponse { audit_events }))
}

/// The envelope's events by `seq`, read in a transaction of its own that
/// ends before this returns. An envelope the caller may not see is
/// `ENVELOPE_DOES_NOT_EXIST`, as one that does not exist (D-0130).
async fn read_events(
    state: &ApiState,
    caller: &Caller,
    envelope_id: EnvelopeId,
) -> Result<Vec<AuditEventRow>, ApiError> {
    let account = caller.account.id;
    let viewer = caller.viewer;
    let writer = caller.writer();
    let mut tx = crate::signing_groups::begin_observed(
        state,
        &[crate::write::Target::new(state, &writer, envelope_id, None)],
    )
    .await?;
    tx.get_envelope(
        account,
        envelope_id,
        &viewer,
        signxline_store::EnvelopeKind::Envelope,
    )
    .await
    .map_err(store_error)?
    .ok_or(ApiError::EnvelopeDoesNotExist)?;
    let rows = tx
        .audit_events(
            account,
            &viewer,
            envelope_id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?;
    tx.commit().await.map_err(store_error)?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use signxline_core::audit::{AuditEvent, audit_hash, next_record};
    use signxline_core::envelope::EnvelopeStatus;
    use signxline_core::{AccountId, RecipientIdGuid, UserId};
    use time::OffsetDateTime;

    use super::*;

    const NAMES: [&str; 8] = [
        "logTime",
        "Source",
        "UserName",
        "UserId",
        "Action",
        "Message",
        "EnvelopeStatus",
        "ClientIPAddress",
    ];

    fn at() -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
    }

    fn details(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn event(envelope_id: EnvelopeId, actor: Actor, action: &str) -> AuditEvent {
        AuditEvent {
            envelope_id,
            at: at(),
            actor,
            action: action.to_owned(),
            details: BTreeMap::new(),
            client_ip: None,
            envelope_status: EnvelopeStatus::Created,
        }
    }

    /// A good chain of the envelope `envelope_id` with these actions.
    fn chain(envelope_id: EnvelopeId, actions: &[&str]) -> Vec<AuditEventRow> {
        let account_id = AccountId::new();
        let mut rows: Vec<AuditEventRow> = Vec::new();
        for action in actions {
            let prev = rows.last().map(|row| (&row.record, row.hash));
            let record = next_record(prev, event(envelope_id, Actor::System, action));
            let hash = audit_hash(&record).unwrap();
            rows.push(AuditEventRow {
                account_id,
                record,
                hash,
            });
        }
        rows
    }

    fn names(fields: &[NameValue]) -> Vec<&str> {
        fields.iter().map(|f| f.name.as_str()).collect()
    }

    fn value<'a>(fields: &'a [NameValue], name: &str) -> &'a str {
        let field = fields.iter().find(|f| f.name == name).unwrap();
        field.value.as_str()
    }

    #[test]
    fn message_without_details() {
        assert_eq!(message("void", &BTreeMap::new()), "Envelope voided");
        assert_eq!(message("create", &BTreeMap::new()), "Envelope created");
    }

    #[test]
    fn message_with_details_in_key_order() {
        let d = details(&[("recipient_ids", "1,2"), ("document_ids", "3")]);
        assert_eq!(
            message("create", &d),
            "Envelope created (document_ids: 3; recipient_ids: 1,2)"
        );
        let d = details(&[("field_id", "8")]);
        assert_eq!(
            message("delete_custom_field", &d),
            "Custom field deleted (field_id: 8)"
        );
    }

    /// The core has one action for a recipient's and the envelope's.
    #[test]
    fn message_of_completed_names_who_completed() {
        assert_eq!(
            message("completed", &details(&[("recipient_id", "1")])),
            "Recipient completed (recipient_id: 1)"
        );
        assert_eq!(message("completed", &BTreeMap::new()), "Envelope completed");
    }

    #[test]
    fn message_of_an_unknown_action_is_its_name() {
        assert_eq!(message("something_new", &BTreeMap::new()), "something_new");
        let d = details(&[("k", "v")]);
        assert_eq!(message("something_new", &d), "something_new (k: v)");
    }

    #[test]
    fn fields_of_a_user_event() {
        let user = UserId::new();
        let mut record = next_record(
            None,
            event(
                EnvelopeId::new(),
                Actor::User {
                    id: user,
                    name: "Sender".to_owned(),
                },
                "send",
            ),
        );
        record.envelope_status = EnvelopeStatus::Sent;
        record.client_ip = Some("192.0.2.1".to_owned());
        let fields = event_fields(&record).unwrap();
        assert_eq!(names(&fields), NAMES);
        assert_eq!(value(&fields, "logTime"), date_time(at()).unwrap());
        assert_eq!(value(&fields, "Source"), "API");
        assert_eq!(value(&fields, "UserName"), "Sender");
        assert_eq!(value(&fields, "UserId"), user.to_string());
        assert_eq!(value(&fields, "Action"), "send");
        assert_eq!(value(&fields, "Message"), "Envelope sent");
        assert_eq!(value(&fields, "EnvelopeStatus"), "sent");
        assert_eq!(value(&fields, "ClientIPAddress"), "192.0.2.1");
    }

    #[test]
    fn fields_of_a_recipient_event() {
        let guid = RecipientIdGuid::new();
        let name = "Signer".to_owned();
        let actor = Actor::Recipient { guid, name };
        let record = next_record(None, event(EnvelopeId::new(), actor, "delivered"));
        let fields = event_fields(&record).unwrap();
        assert_eq!(names(&fields), NAMES);
        assert_eq!(value(&fields, "Source"), "Signing");
        assert_eq!(value(&fields, "UserName"), "Signer");
        assert_eq!(value(&fields, "UserId"), guid.to_string());
        assert_eq!(value(&fields, "Message"), "Recipient delivered");
    }

    #[test]
    fn fields_of_a_system_event() {
        let record = next_record(None, event(EnvelopeId::new(), Actor::System, "move"));
        let fields = event_fields(&record).unwrap();
        assert_eq!(names(&fields), NAMES);
        assert_eq!(value(&fields, "Source"), "System");
        assert_eq!(value(&fields, "UserName"), "");
        assert_eq!(value(&fields, "UserId"), "");
        assert_eq!(value(&fields, "Message"), "Envelope moved");
        assert_eq!(value(&fields, "EnvelopeStatus"), "created");
        assert_eq!(value(&fields, "ClientIPAddress"), "");
    }

    #[test]
    fn a_good_chain_passes() {
        let id = EnvelopeId::new();
        let rows = chain(id, &["create", "send", "void"]);
        assert_eq!(check_chain(id, &rows), Ok(()));
    }

    #[test]
    fn no_event_is_a_fault() {
        assert_eq!(check_chain(EnvelopeId::new(), &[]), Err(ApiError::Internal));
    }

    #[test]
    fn a_changed_record_is_a_fault() {
        let id = EnvelopeId::new();
        let mut rows = chain(id, &["create", "send", "void"]);
        rows[1].record.action = "resend".to_owned();
        assert_eq!(check_chain(id, &rows), Err(ApiError::Internal));
    }

    #[test]
    fn a_removed_record_is_a_fault() {
        let id = EnvelopeId::new();
        let mut rows = chain(id, &["create", "send", "void"]);
        rows.remove(1);
        assert_eq!(check_chain(id, &rows), Err(ApiError::Internal));
    }

    #[test]
    fn another_envelopes_chain_is_a_fault() {
        let rows = chain(EnvelopeId::new(), &["create", "send"]);
        assert_eq!(
            check_chain(EnvelopeId::new(), &rows),
            Err(ApiError::Internal)
        );
    }
}

#[test]
fn download_message() {
    assert_eq!(message("downloaded", &BTreeMap::new()), "Files downloaded");
}
