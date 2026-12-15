//! Timestamps as RFC 3339 UTC text, and other column conversions.

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::StoreError;

pub(crate) fn format(t: OffsetDateTime) -> String {
    t.to_offset(time::UtcOffset::UTC)
        .format(&Rfc3339)
        .expect("a UTC timestamp always formats as RFC 3339")
}

pub(crate) fn parse(s: &str) -> Result<OffsetDateTime, StoreError> {
    OffsetDateTime::parse(s, &Rfc3339)
        .map_err(|_| StoreError::Db("bad timestamp in the database".into()))
}

pub(crate) fn id<T: std::str::FromStr>(s: &str) -> Result<T, StoreError> {
    s.parse()
        .map_err(|_| StoreError::Db("bad id in the database".into()))
}

pub(crate) fn json<T: serde::de::DeserializeOwned>(s: &str) -> Result<T, StoreError> {
    serde_json::from_str(s).map_err(|_| StoreError::Db("bad JSON in the database".into()))
}

pub(crate) fn to_json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).expect("store values always serialise")
}
