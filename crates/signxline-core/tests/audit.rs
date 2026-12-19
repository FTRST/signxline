use std::collections::BTreeMap;

use sha2::{Digest, Sha256};
use signxline_core::audit::{
    Actor, AuditError, AuditEvent, AuditRecord, audit_hash, next_record, verify_chain,
};
use signxline_core::envelope::EnvelopeStatus;
use signxline_core::{EnvelopeId, UserId};
use time::{Date, Duration, Month, OffsetDateTime, UtcOffset};

/// One named change to a record, for `chain_detects_any_change`.
type Change = fn(&mut AuditRecord);

/// The SHA-256 of the fixed record of `audit_hash_pinned`, in lower-case
/// hex. Computed once by running the test and written here, so that any
/// change of the encoding is a visible change.
const PINNED: &str = "b811c17aee79aaf997b7ad24d3af75d8f97a08353db893dcfc99b2ebcbb2df06";

/// The same for the record of `audit_hash_pins_escaping`.
const PINNED_ESCAPED: &str = "78f416ad0cb0190f90e3f674fccc65f3a07adc0c398323c6c4904741f1f574c4";

const ENVELOPE: &str = "0b8f4c1e-2d3a-4f5b-8c6d-7e8f9a0b1c2d";
const USER: &str = "5a6b7c8d-9e0f-4a1b-8c2d-3e4f5a6b7c8d";

/// A name and a details value that need JSON escaping.
const AWKWARD: &str = "Zo\u{eb} \"Q\" \\ \u{1}</";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_after_zero(json: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update([0u8; 32]);
    hasher.update(json.as_bytes());
    hasher.finalize().into()
}

/// 2026-12-19T06:00:00.123Z.
fn fixed_at() -> OffsetDateTime {
    Date::from_calendar_date(2026, Month::December, 19)
        .unwrap()
        .with_hms_milli(6, 0, 0, 123)
        .unwrap()
        .assume_utc()
}

fn details(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn event(action: &str, at: OffsetDateTime) -> AuditEvent {
    AuditEvent {
        envelope_id: ENVELOPE.parse().unwrap(),
        at,
        actor: Actor::User {
            id: USER.parse().unwrap(),
            name: "Test Sender".to_owned(),
        },
        action: action.to_owned(),
        details: details(&[("current_routing_order", "1")]),
        client_ip: Some("192.0.2.1".to_owned()),
        envelope_status: EnvelopeStatus::Sent,
    }
}

fn fixed_record() -> AuditRecord {
    next_record(None, event("send", fixed_at()))
}

/// Three linked records with their hashes.
fn chain() -> Vec<(AuditRecord, [u8; 32])> {
    let mut out: Vec<(AuditRecord, [u8; 32])> = Vec::new();
    for (i, action) in ["send", "resend", "void"].into_iter().enumerate() {
        let at = fixed_at() + Duration::seconds(i64::try_from(i).unwrap());
        let r = next_record(out.last().map(|(r, h)| (r, *h)), event(action, at));
        let h = audit_hash(&r).unwrap();
        out.push((r, h));
    }
    out
}

#[test]
fn audit_hash_pinned() {
    let r = fixed_record();
    let h = audit_hash(&r).unwrap();
    // The canonical JSON, written out by hand.
    let json = concat!(
        r#"{"envelope_id":"0b8f4c1e-2d3a-4f5b-8c6d-7e8f9a0b1c2d","seq":1,"#,
        r#""at":"2026-12-19T06:00:00.123Z","#,
        r#""actor":{"type":"user","id":"5a6b7c8d-9e0f-4a1b-8c2d-3e4f5a6b7c8d","name":"Test Sender"},"#,
        r#""action":"send","details":{"current_routing_order":"1"},"#,
        r#""client_ip":"192.0.2.1","envelope_status":"sent"}"#
    );
    assert_eq!(
        hex(&h),
        hex(&sha256_after_zero(json)),
        "canonical JSON changed"
    );
    assert_eq!(hex(&h), PINNED);

    // The system actor and an absent client address.
    let system = AuditRecord {
        actor: Actor::System,
        client_ip: None,
        ..r
    };
    let json = concat!(
        r#"{"envelope_id":"0b8f4c1e-2d3a-4f5b-8c6d-7e8f9a0b1c2d","seq":1,"#,
        r#""at":"2026-12-19T06:00:00.123Z","actor":{"type":"system"},"#,
        r#""action":"send","details":{"current_routing_order":"1"},"#,
        r#""client_ip":null,"envelope_status":"sent"}"#
    );
    assert_eq!(
        hex(&audit_hash(&system).unwrap()),
        hex(&sha256_after_zero(json))
    );
}

#[test]
fn audit_hash_pins_escaping() {
    let mut e = event("send", fixed_at());
    e.actor = Actor::User {
        id: USER.parse().unwrap(),
        name: AWKWARD.to_owned(),
    };
    e.details = details(&[("note", AWKWARD)]);
    let r = next_record(None, e);
    let h = audit_hash(&r).unwrap();
    // serde_json: `"` and `\` escaped, U+0001 as `\u0001` (lower-case hex),
    // `ë` as raw UTF-8, `<` and `/` as they are.
    let json = concat!(
        r#"{"envelope_id":"0b8f4c1e-2d3a-4f5b-8c6d-7e8f9a0b1c2d","seq":1,"#,
        r#""at":"2026-12-19T06:00:00.123Z","#,
        r#""actor":{"type":"user","id":"5a6b7c8d-9e0f-4a1b-8c2d-3e4f5a6b7c8d","#,
        "\"name\":\"Zo\u{eb} \\\"Q\\\" \\\\ \\u0001</\"},",
        "\"action\":\"send\",\"details\":{\"note\":\"Zo\u{eb} \\\"Q\\\" \\\\ \\u0001</\"},",
        r#""client_ip":"192.0.2.1","envelope_status":"sent"}"#
    );
    assert!(json.contains(r#""name":"Zoë \"Q\" \\ \u0001</""#), "{json}");
    assert_eq!(
        hex(&h),
        hex(&sha256_after_zero(json)),
        "canonical JSON changed"
    );
    assert_eq!(hex(&h), PINNED_ESCAPED);
}

#[test]
fn chain_detects_any_change() {
    let good = chain();
    assert_eq!(verify_chain(&good), Ok(()));
    assert_eq!(verify_chain(&[]), Ok(()));

    let changes: [(&str, Change); 12] = [
        ("envelope_id", |r| r.envelope_id = EnvelopeId::new()),
        ("seq", |r| r.seq += 1),
        ("at", |r| r.at += Duration::milliseconds(1)),
        ("actor", |r| r.actor = Actor::System),
        ("actor name", |r| {
            r.actor = Actor::User {
                id: USER.parse().unwrap(),
                name: "Other Sender".to_owned(),
            }
        }),
        ("actor id", |r| {
            r.actor = Actor::User {
                id: UserId::new(),
                name: "Test Sender".to_owned(),
            }
        }),
        ("action", |r| r.action = "void".to_owned()),
        ("details value", |r| {
            r.details
                .insert("current_routing_order".to_owned(), "2".to_owned());
        }),
        ("details key", |r| {
            r.details.insert("recipient_id".to_owned(), "1".to_owned());
        }),
        ("client_ip", |r| r.client_ip = None),
        ("envelope_status", |r| {
            r.envelope_status = EnvelopeStatus::Delivered
        }),
        ("prev_hash", |r| r.prev_hash[0] ^= 1),
    ];
    // The list changes every field of `AuditRecord`; the stored hash
    // itself is changed below ("stored hash").
    for (field, change) in changes {
        let mut c = good.clone();
        change(&mut c[1].0);
        assert_eq!(verify_chain(&c), Err(1), "{field}");
        // Rehashing the changed record breaks the link to the next one
        // (or, for a changed link itself, still fails at that record).
        c[1].1 = audit_hash(&c[1].0).unwrap();
        let at = verify_chain(&c);
        assert!(at == Err(1) || at == Err(2), "{field}: {at:?}");
    }

    // A time that is not canonical has no hash and fails closed, also
    // where it is the same instant to the millisecond.
    let mut micro = good.clone();
    micro[1].0.at += Duration::microseconds(1);
    assert_eq!(audit_hash(&micro[1].0), Err(AuditError::NonCanonicalTime));
    assert_eq!(verify_chain(&micro), Err(1), "sub-millisecond time");
    let plus_two = UtcOffset::from_hms(2, 0, 0).unwrap();
    for i in [0usize, 1, 2] {
        let mut offset = good.clone();
        offset[i].0.at = offset[i].0.at.to_offset(plus_two);
        assert_eq!(audit_hash(&offset[i].0), Err(AuditError::NonCanonicalTime));
        assert_eq!(verify_chain(&offset), Err(i), "non-UTC time");
    }

    let mut stored = good.clone();
    stored[1].1[31] ^= 1;
    assert_eq!(verify_chain(&stored), Err(1), "stored hash");

    let mut swapped = good.clone();
    swapped.swap(1, 2);
    assert_eq!(verify_chain(&swapped), Err(1), "swapped");

    let mut dropped = good.clone();
    dropped.remove(1);
    assert_eq!(verify_chain(&dropped), Err(1), "dropped");

    let mut first = good;
    first[0].0.action = "void".to_owned();
    assert_eq!(verify_chain(&first), Err(0), "first");
}

#[test]
fn first_record_links_to_zero() {
    let first = fixed_record();
    assert_eq!(first.seq, 1);
    assert_eq!(first.prev_hash, [0u8; 32]);
    let h = audit_hash(&first).unwrap();
    let second = next_record(Some((&first, h)), event("resend", fixed_at()));
    assert_eq!(second.seq, 2);
    assert_eq!(second.prev_hash, h);

    // A first record that links elsewhere, or does not start at 1, fails.
    let mut linked = first.clone();
    linked.prev_hash = h;
    let lh = audit_hash(&linked).unwrap();
    assert_eq!(verify_chain(&[(linked, lh)]), Err(0));
    let mut later = first;
    later.seq = 2;
    let lh = audit_hash(&later).unwrap();
    assert_eq!(verify_chain(&[(later, lh)]), Err(0));
}

#[test]
fn details_order_does_not_change_hash() {
    let pairs = [("recipient_id", "3"), ("routing_order", "2"), ("from", "x")];
    let mut forward = BTreeMap::new();
    for (k, v) in pairs {
        forward.insert(k.to_owned(), v.to_owned());
    }
    let mut backward = BTreeMap::new();
    for (k, v) in pairs.into_iter().rev() {
        backward.insert(k.to_owned(), v.to_owned());
    }
    let a = AuditRecord {
        details: forward,
        ..fixed_record()
    };
    let b = AuditRecord {
        details: backward,
        ..fixed_record()
    };
    assert_eq!(audit_hash(&a).unwrap(), audit_hash(&b).unwrap());
}

#[test]
fn audit_time_truncated_to_millis() {
    let at = fixed_at().replace_nanosecond(123_456_789).unwrap();
    let r = next_record(None, event("send", at));
    assert_eq!(r.at.nanosecond(), 123_000_000);
    assert_eq!(r.at, fixed_at());
    assert_eq!(audit_hash(&r), audit_hash(&fixed_record()));

    // Another offset is stored, and hashed, as the same instant in UTC.
    let plus_two = UtcOffset::from_hms(2, 0, 0).unwrap();
    let r = next_record(None, event("send", at.to_offset(plus_two)));
    assert_eq!(r.at.offset(), UtcOffset::UTC);
    assert_eq!(r.at, fixed_at());
    assert_eq!(audit_hash(&r), audit_hash(&fixed_record()));
}

#[test]
fn client_ip_canonical() {
    let mut e = event("send", fixed_at());
    e.client_ip = Some("2001:DB8:0:0:0:0:0:1".to_owned());
    assert_eq!(
        next_record(None, e.clone()).client_ip.as_deref(),
        Some("2001:db8::1")
    );
    e.client_ip = Some("not-an-ip".to_owned());
    assert_eq!(next_record(None, e.clone()).client_ip, None);
    e.client_ip = Some("192.0.2.1".to_owned());
    assert_eq!(
        next_record(None, e.clone()).client_ip.as_deref(),
        Some("192.0.2.1")
    );
    e.client_ip = None;
    assert_eq!(next_record(None, e).client_ip, None);
}
