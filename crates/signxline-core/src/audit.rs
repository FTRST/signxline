//! The audit hash chain of an envelope (Plan 1.3 spec §8.6, D-0137).
//!
//! Each record's hash is SHA-256 over the previous record's hash followed
//! by the canonical JSON of the record's other fields. The canonical JSON
//! is `serde_json`'s compact output of a private struct whose fields are in
//! the declaration order of `AuditRecord`, with `at` as RFC 3339 UTC with
//! exactly three fractional digits and `details` as a `BTreeMap` (sorted
//! keys). A change of this encoding changes every hash: the test
//! `audit_hash_pinned` makes it visible.

use std::collections::BTreeMap;
use std::net::IpAddr;

use serde::Serialize;
use sha2::{Digest, Sha256};
use time::{OffsetDateTime, UtcOffset};

use crate::envelope::EnvelopeStatus;
use crate::ids::{EnvelopeId, UserId};

/// Who caused an event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Actor {
    User { id: UserId, name: String },
    System,
}

/// One stored audit event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditRecord {
    pub envelope_id: EnvelopeId,
    pub seq: u64,
    pub at: OffsetDateTime,
    pub actor: Actor,
    pub action: String,
    pub details: BTreeMap<String, String>,
    pub client_ip: Option<String>,
    pub envelope_status: EnvelopeStatus,
    pub prev_hash: [u8; 32],
}

/// The fields of a new event; `next_record` adds `seq` and `prev_hash`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEvent {
    pub envelope_id: EnvelopeId,
    pub at: OffsetDateTime,
    pub actor: Actor,
    pub action: String,
    pub details: BTreeMap<String, String>,
    /// The client's IP address alone (the API passes the peer address's
    /// IP, never `ip:port`). `next_record` stores its canonical text; a value
    /// that is not an IP address is not recorded.
    pub client_ip: Option<String>,
    pub envelope_status: EnvelopeStatus,
}

/// The hashed body: every field of `AuditRecord` but `prev_hash`, in
/// declaration order.
#[derive(Serialize)]
struct Body<'a> {
    envelope_id: &'a EnvelopeId,
    seq: u64,
    at: String,
    actor: ActorBody<'a>,
    action: &'a str,
    details: &'a BTreeMap<String, String>,
    client_ip: Option<&'a str>,
    envelope_status: &'static str,
}

/// `{"type":"user","id":"…","name":"…"}` or `{"type":"system"}`.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ActorBody<'a> {
    User { id: &'a UserId, name: &'a str },
    System,
}

/// Why a record has no hash.
#[derive(thiserror::Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditError {
    /// `at` is not in UTC or not a whole number of milliseconds, so the
    /// text that is hashed would not hold all of it.
    #[error("the audit time is not UTC in whole milliseconds")]
    NonCanonicalTime,
    /// The body could not be encoded as JSON.
    #[error("the audit record could not be encoded")]
    Encode,
}

/// The same instant in UTC, or `None` where UTC falls outside the range of
/// `time` (only within hours of its limits).
fn in_utc(at: OffsetDateTime) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp_nanos(at.unix_timestamp_nanos()).ok()
}

/// Whether `at` is in UTC and a whole number of milliseconds: the only
/// times `next_record` produces and the only ones that hash.
fn is_canonical_time(at: OffsetDateTime) -> bool {
    at.offset() == UtcOffset::UTC && at.nanosecond().is_multiple_of(1_000_000)
}

/// RFC 3339 with exactly three fractional digits and `Z`, for a canonical
/// time.
fn format_at(at: OffsetDateTime) -> Result<String, AuditError> {
    if !is_canonical_time(at) {
        return Err(AuditError::NonCanonicalTime);
    }
    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second(),
        at.millisecond()
    ))
}

/// The record's hash: SHA-256 over `prev_hash` ‖ the canonical JSON of
/// the other fields. A record whose `at` is not canonical has none.
pub fn audit_hash(r: &AuditRecord) -> Result<[u8; 32], AuditError> {
    let body = Body {
        envelope_id: &r.envelope_id,
        seq: r.seq,
        at: format_at(r.at)?,
        actor: match &r.actor {
            Actor::User { id, name } => ActorBody::User { id, name },
            Actor::System => ActorBody::System,
        },
        action: &r.action,
        details: &r.details,
        client_ip: r.client_ip.as_deref(),
        envelope_status: r.envelope_status.as_str(),
    };
    let json = serde_json::to_vec(&body).map_err(|_| AuditError::Encode)?;
    let mut hasher = Sha256::new();
    hasher.update(r.prev_hash);
    hasher.update(json);
    Ok(hasher.finalize().into())
}

/// `at` in UTC, truncated to whole milliseconds, so that the stored value
/// reads back to the same text on either driver.
fn truncate_to_millis(at: OffsetDateTime) -> OffsetDateTime {
    let utc = in_utc(at).unwrap_or(at);
    // Cannot fail: a millisecond value is below 1000.
    utc.replace_millisecond(utc.millisecond()).unwrap_or(utc)
}

/// The next record of a chain: `seq` 1 and 32 zero bytes as `prev_hash`
/// for the first; else the previous `seq` plus one and the previous hash.
/// `seq` saturates at `u64::MAX` rather than wrapping: the repeated `seq`
/// then fails `verify_chain` and the store's unique `(envelope, seq)`.
/// `client_ip` is kept in the canonical text of `IpAddr` (IPv6 lower-case
/// and compressed); a value that is not an IP address is dropped.
pub fn next_record(prev: Option<(&AuditRecord, [u8; 32])>, event: AuditEvent) -> AuditRecord {
    let (seq, prev_hash) = match prev {
        None => (1, [0u8; 32]),
        Some((p, hash)) => (p.seq.saturating_add(1), hash),
    };
    AuditRecord {
        envelope_id: event.envelope_id,
        seq,
        at: truncate_to_millis(event.at),
        actor: event.actor,
        action: event.action,
        details: event.details,
        client_ip: event
            .client_ip
            .and_then(|s| s.parse::<IpAddr>().ok())
            .map(|ip| ip.to_string()),
        envelope_status: event.envelope_status,
        prev_hash,
    }
}

/// Checks a whole chain, given in order with each record's stored hash.
/// `Err` holds the index of the first record whose `seq` (1, 2, 3, … in
/// order), `prev_hash` (zero bytes for the first, else the previous
/// record's hash), own hash, envelope (the first record's) or time (UTC in
/// whole milliseconds) is wrong, or that has no hash.
pub fn verify_chain(records: &[(AuditRecord, [u8; 32])]) -> Result<(), usize> {
    let mut prev_hash = [0u8; 32];
    let mut expected_seq: u64 = 1;
    let envelope = records.first().map(|(r, _)| r.envelope_id);
    for (i, (r, hash)) in records.iter().enumerate() {
        if r.seq != expected_seq
            || r.prev_hash != prev_hash
            || Some(r.envelope_id) != envelope
            || !is_canonical_time(r.at)
            || audit_hash(r).map_err(|_| i)? != *hash
        {
            return Err(i);
        }
        prev_hash = *hash;
        expected_seq = match expected_seq.checked_add(1) {
            Some(n) => n,
            // No record can follow seq u64::MAX.
            None => {
                return if i + 1 < records.len() {
                    Err(i + 1)
                } else {
                    Ok(())
                };
            }
        };
    }
    Ok(())
}
