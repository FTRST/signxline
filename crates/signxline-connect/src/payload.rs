//! The body of a message (spec §7.3): the documented JSON SIM format.

use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};
use signxline_core::connect::ConnectEvent;
use signxline_core::{AccountId, EnvelopeId, UserId};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

use crate::settings::Settings;

/// Everything a body is made of.
pub struct Message<'a> {
    pub event: ConnectEvent,
    pub account: AccountId,
    /// The envelope's sender.
    pub sender: UserId,
    pub envelope: EnvelopeId,
    /// The caller's `recipientId`, on a recipient's event.
    pub recipient_id: Option<u32>,
    /// The `connectId`; none for an envelope's own receiver (D-0174).
    pub configuration_id: Option<u32>,
    pub occurred_at: OffsetDateTime,
    /// Attempts made before this one.
    pub retry_count: u32,
    pub settings: &'a Settings,
    /// The envelope at the time of the event, with all that any receiver
    /// asked for. The body gets what this one did.
    pub snapshot: Option<&'a Value>,
}

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum PayloadError {
    #[error("the event's time cannot be written")]
    Time,
    #[error("the snapshot is not an object")]
    Snapshot,
}

/// Whether documents of these sizes can fit in a body of `max` bytes, so that
/// ones which can't need not be read. Base64 makes four bytes of three.
pub fn documents_fit(sizes: impl IntoIterator<Item = u64>, max: u64) -> bool {
    let mut total = 0u64;
    for size in sizes {
        total = total.saturating_add(size.div_ceil(3).saturating_mul(4));
    }
    total <= max
}

impl Message<'_> {
    /// The body, with `documents` (PDFs by document ID) if its receiver asked
    /// for them. A body that would be larger than `max` bytes, or `documents`
    /// being `None`, leaves out their bytes and says so in
    /// `data.documentsOmitted` (D-0175).
    pub fn body(
        &self,
        documents: Option<&BTreeMap<u32, Vec<u8>>>,
        max: u64,
    ) -> Result<Vec<u8>, PayloadError> {
        let wanted = self.settings.wants_documents() && self.snapshot.is_some();
        if wanted && let Some(documents) = documents {
            let body = self.build(Some(documents), false)?;
            if body.len() as u64 <= max {
                return Ok(body);
            }
        }
        self.build(None, wanted)
    }

    fn build(
        &self,
        documents: Option<&BTreeMap<u32, Vec<u8>>>,
        omitted: bool,
    ) -> Result<Vec<u8>, PayloadError> {
        let at = self
            .occurred_at
            .to_offset(UtcOffset::UTC)
            .format(&Rfc3339)
            .map_err(|_| PayloadError::Time)?;
        let mut data = Map::new();
        data.insert("accountId".into(), json!(self.account.to_string()));
        data.insert("userId".into(), json!(self.sender.to_string()));
        data.insert("envelopeId".into(), json!(self.envelope.to_string()));
        if let Some(id) = self.recipient_id {
            data.insert("recipientId".into(), json!(id.to_string()));
        }
        if omitted {
            data.insert("documentsOmitted".into(), json!(true));
        }
        if let Some(snapshot) = self.snapshot
            && self.settings.wants_summary()
        {
            let summary = snapshot.as_object().ok_or(PayloadError::Snapshot)?;
            let summary = self.summary(summary.clone(), documents);
            data.insert("envelopeSummary".into(), Value::Object(summary));
        }
        let mut body = json!({
            "event": self.event.as_str(),
            "apiVersion": "v2.1",
            "uri": format!(
                "/restapi/v2.1/accounts/{}/envelopes/{}",
                self.account, self.envelope
            ),
            "retryCount": self.retry_count,
            "generatedDateTime": at,
            "data": data,
        });
        if let Some(id) = self.configuration_id {
            body["configurationId"] = json!(id);
        }
        Ok(body.to_string().into_bytes())
    }

    /// The snapshot cut down to what this receiver asked for.
    fn summary(
        &self,
        mut summary: Map<String, Value>,
        documents: Option<&BTreeMap<u32, Vec<u8>>>,
    ) -> Map<String, Value> {
        let settings = self.settings;
        for (part, wanted) in [
            (
                "recipients",
                settings.wants("recipients") || settings.wants("tabs"),
            ),
            ("customFields", settings.wants("custom_fields")),
            ("envelopeDocuments", settings.wants_documents()),
            ("voidedReason", settings.include_void_reason),
        ] {
            if !wanted {
                summary.remove(part);
            }
        }
        if let Some(documents) = documents
            && let Some(Value::Array(items)) = summary.get_mut("envelopeDocuments")
        {
            for item in items {
                let id = item["documentId"].as_str().and_then(|id| id.parse().ok());
                if let Some(bytes) = id.and_then(|id: u32| documents.get(&id)) {
                    item["PDFBytes"] = json!(STANDARD.encode(bytes));
                }
            }
        }
        summary
    }
}
