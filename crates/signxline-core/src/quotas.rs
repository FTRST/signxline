//! Limits set on an account.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quotas {
    pub envelopes_per_month: Option<u32>,
    pub recipients_per_day: Option<u32>,
    pub users: Option<u32>,
    pub storage_mib: Option<u32>,
    pub api_calls_per_hour: Option<u32>,
    pub api_calls_per_30_seconds: Option<u32>,
}
impl Quotas {
    pub fn fields(&self) -> [(&'static str, Option<u32>); 6] {
        [
            ("envelopes_per_month", self.envelopes_per_month),
            ("recipients_per_day", self.recipients_per_day),
            ("users", self.users),
            ("storage_mib", self.storage_mib),
            ("api_calls_per_hour", self.api_calls_per_hour),
            ("api_calls_per_30_seconds", self.api_calls_per_30_seconds),
        ]
    }
}
