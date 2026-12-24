//! What a receiver asked for (spec §5): the stored form of an account
//! configuration's settings and of an envelope's `eventNotification`.

use std::fmt;

use serde::{Deserialize, Serialize};

/// The settings of one receiver, stored as JSON. `Debug` leaves out the URL,
/// which may hold a token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub url: String,
    /// The events asked for, by their documented names, as they came.
    pub events: Vec<String>,
    /// `eventData.includeData`, without empty entries.
    pub include_data: Vec<String>,
    pub include_documents: bool,
    pub include_certificate: bool,
    pub include_void_reason: bool,
    pub include_hmac: bool,
    /// Whether a failed delivery is tried again (D-0178).
    pub requires_acknowledgement: bool,
}

impl Settings {
    /// Whether `eventData.includeData` names `part`, in any case.
    pub fn wants(&self, part: &str) -> bool {
        let mut parts = self.include_data.iter();
        parts.any(|p| p.trim().eq_ignore_ascii_case(part))
    }

    /// Whether the envelope's documents go along.
    pub fn wants_documents(&self) -> bool {
        self.include_documents || self.wants("documents")
    }

    /// Whether messages carry an `envelopeSummary`: when any part of it is
    /// asked for, the void reason included.
    pub fn wants_summary(&self) -> bool {
        !self.include_data.is_empty() || self.include_documents || self.include_void_reason
    }
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("events", &self.events)
            .field("include_data", &self.include_data)
            .finish_non_exhaustive()
    }
}
