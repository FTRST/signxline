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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DeliveryScope {
    Metadata,
    Full,
}

/// A retry can narrow the original audience, never widen it.
pub fn delivery_scope(
    restricted: bool,
    policy: Option<&signxline_store::WorkflowRow>,
) -> DeliveryScope {
    if restricted || policy.is_some_and(|p| p.visibility_enabled) {
        DeliveryScope::Metadata
    } else {
        DeliveryScope::Full
    }
}

pub fn strip_workflow(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.retain(|name, _| {
                !matches!(
                    name.to_ascii_lowercase().as_str(),
                    "workflow"
                        | "workflowstatus"
                        | "workflowsteps"
                        | "currentworkflowstepid"
                        | "workflowstepid"
                        | "resumedate"
                        | "triggereddate"
                        | "completeddate"
                        | "workflowstep"
                        | "envelopedelayrule"
                        | "recipientrouting"
                        | "conditionalrecipients"
                        | "scheduledsending"
                        | "delayedrouting"
                        | "routingrules"
                        | "recipientgroups"
                        | "excludeddocuments"
                        | "enforcesignervisibility"
                        | "documentvisibility"
                )
            });
            fields.values_mut().for_each(strip_workflow);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_workflow),
        _ => {}
    }
}

/// Everything a body is made of.
pub struct Message<'a> {
    pub scope: DeliveryScope,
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
    /// for them. When it would be larger than `max` bytes, or `documents` is
    /// `None`, their bytes are left out and `data.documentsOmitted` says so.
    /// If it is still larger, the summary goes too, and
    /// `data.summaryOmitted` says so (D-0175). The flags are set too when a
    /// receiver began to ask for either after the event, whose snapshot then
    /// lacks it. A receiver that asked for `tabs` and gets a summary without
    /// them (stored without, because they did not fit, D-0145) gets
    /// `data.tabsOmitted`; never beside `summaryOmitted`.
    pub fn body(
        &self,
        documents: Option<&BTreeMap<u32, Vec<u8>>>,
        max: u64,
    ) -> Result<Vec<u8>, PayloadError> {
        let summary = match self.scope {
            DeliveryScope::Metadata => None,
            DeliveryScope::Full => self.snapshot.filter(|_| self.settings.wants_summary()),
        };
        let certificate = self.settings.include_certificate
            && summary.is_some_and(|v| v["status"] == "completed");
        let wanted = self.settings.wants_documents()
            || certificate
            || (summary.is_none()
                && self.settings.include_certificate
                && self.event == ConnectEvent::EnvelopeCompleted);
        let listed = (certificate && !self.settings.wants_documents())
            || summary.is_some_and(|s| s.get("envelopeDocuments").is_some());
        let fits = |body: &Vec<u8>| body.len() as u64 <= max;
        let tabs_omitted: &[&str] =
            if self.settings.wants("tabs") && summary.is_some_and(lacks_tabs) {
                &["tabsOmitted"]
            } else {
                &[]
            };
        if wanted && listed && documents.is_some() {
            let body = self.build(summary, documents, tabs_omitted)?;
            if fits(&body) {
                return Ok(body);
            }
        }
        let documents_omitted: &[&str] = if wanted { &["documentsOmitted"] } else { &[] };
        if summary.is_some() {
            let omitted = [documents_omitted, tabs_omitted].concat();
            let body = self.build(summary, None, &omitted)?;
            if fits(&body) {
                return Ok(body);
            }
        } else if !self.settings.wants_summary() {
            return self.build(None, None, documents_omitted);
        }
        let omitted = [documents_omitted, &["summaryOmitted"]].concat();
        self.build(None, None, &omitted)
    }

    fn build(
        &self,
        summary: Option<&Value>,
        documents: Option<&BTreeMap<u32, Vec<u8>>>,
        omitted: &[&str],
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
        for what in omitted {
            data.insert((*what).into(), json!(true));
        }
        if let Some(summary) = summary {
            let summary = summary.as_object().ok_or(PayloadError::Snapshot)?;
            let summary = self.summary(summary.clone(), documents);
            let mut summary = Value::Object(summary);
            strip_workflow(&mut summary);
            data.insert("envelopeSummary".into(), summary);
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
        });
        // Moved, where `json!` would copy the documents once more.
        body["data"] = Value::Object(data);
        if let Some(id) = self.configuration_id {
            body["configurationId"] = json!(id);
        }
        serde_json::to_vec(&body).map_err(|_| PayloadError::Snapshot)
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
        if !settings.wants("tabs") {
            remove_tabs(&mut summary);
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
        if settings.include_certificate
            && summary.get("status").and_then(Value::as_str) == Some("completed")
            && let Some(bytes) = documents.and_then(|m| m.get(&0))
            && let Some(items) = summary
                .entry("envelopeDocuments")
                .or_insert_with(|| json!([]))
                .as_array_mut()
        {
            items.push(json!({
                "documentId":"certificate",
                "name":"certificate.pdf",
                "type":"summary",
                "sizeBytes":bytes.len().to_string(),
                "PDFBytes":STANDARD.encode(bytes)
            }));
        }
        summary
    }
}

/// Removes `tabs` from every recipient of every list in the summary's
/// `recipients`, for a receiver that did not ask for them, or a snapshot that
/// would not fit with them (D-0145).
pub fn remove_tabs(summary: &mut Map<String, Value>) {
    if let Some(Value::Object(recipients)) = summary.get_mut("recipients") {
        for list in recipients.values_mut() {
            if let Value::Array(items) = list {
                for item in items {
                    if let Value::Object(item) = item {
                        item.remove("tabs");
                    }
                }
            }
        }
    }
}

/// Whether a receiver that asked for `tabs` misses them in this snapshot: it
/// has no `recipients`, or a signer without `tabs`. A snapshot stored with
/// tabs gives every signer a `tabs` object, so no marker is needed.
fn lacks_tabs(summary: &Value) -> bool {
    match summary.get("recipients") {
        None => true,
        Some(recipients) => recipients
            .get("signers")
            .and_then(Value::as_array)
            .is_some_and(|signers| signers.iter().any(|s| s.get("tabs").is_none())),
    }
}
