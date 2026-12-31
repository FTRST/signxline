//! Limits set on an account. A missing value means no limit.
use std::collections::BTreeMap;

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
    pub fn fields(self) -> [(&'static str, Option<u32>); 6] {
        [
            ("envelopes_per_month", self.envelopes_per_month),
            ("recipients_per_day", self.recipients_per_day),
            ("users", self.users),
            ("storage_mib", self.storage_mib),
            ("api_calls_per_hour", self.api_calls_per_hour),
            ("api_calls_per_30_seconds", self.api_calls_per_30_seconds),
        ]
    }
    pub fn resolve(mut self, overrides: &BTreeMap<String, Option<u32>>) -> Self {
        if let Some(value) = overrides.get("envelopes_per_month") {
            self.envelopes_per_month = *value;
        }
        if let Some(value) = overrides.get("recipients_per_day") {
            self.recipients_per_day = *value;
        }
        if let Some(value) = overrides.get("users") {
            self.users = *value;
        }
        if let Some(value) = overrides.get("storage_mib") {
            self.storage_mib = *value;
        }
        if let Some(value) = overrides.get("api_calls_per_hour") {
            self.api_calls_per_hour = *value;
        }
        if let Some(value) = overrides.get("api_calls_per_30_seconds") {
            self.api_calls_per_30_seconds = *value;
        }
        self
    }
}

#[test]
fn quota_overrides() {
    let defaults = Quotas {
        envelopes_per_month: Some(1),
        recipients_per_day: Some(2),
        users: Some(3),
        storage_mib: Some(4),
        api_calls_per_hour: Some(5),
        api_calls_per_30_seconds: Some(6),
    };
    for (i, (field, _)) in defaults.fields().into_iter().enumerate() {
        for value in [None, Some(0), Some(10)] {
            let mut expected = defaults.fields();
            expected[i].1 = value;
            assert_eq!(
                defaults
                    .resolve(&BTreeMap::from([(field.into(), value)]))
                    .fields(),
                expected
            );
        }
    }
}
