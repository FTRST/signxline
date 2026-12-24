//! The `connect` configuration section (spec §9). As with `api`, the app's
//! `Config` holds it and checks its ranges.

use serde::{Deserialize, Serialize};

/// `connect`: how webhook messages are delivered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConnectConfig {
    /// Turns the address guard off (spec §7.7): receivers may then be on
    /// private addresses and use `http`. For tests and closed networks only,
    /// since any account admin can then make the server call its neighbours.
    pub allow_private_targets: bool,
    /// The largest message, in bytes (25 MiB); a larger one is sent without
    /// its documents, then without its summary.
    pub max_payload_bytes: u64,
    /// Seconds one attempt may take, from connecting to the answer.
    pub timeout_secs: u64,
    /// How many messages are sent at once.
    pub workers: u32,
    /// Days a finished delivery is kept.
    pub retention_days: u32,
}

impl Default for ConnectConfig {
    fn default() -> Self {
        ConnectConfig {
            allow_private_targets: false,
            max_payload_bytes: 26_214_400,
            timeout_secs: 30,
            workers: 8,
            retention_days: 30,
        }
    }
}
