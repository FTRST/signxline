//! Message bodies against `messages.json` (Plan 1.7 spec §7.3).

use std::collections::BTreeMap;

use serde_json::{Value, json};
use signxline_connect::payload::documents_fit;
use signxline_connect::{Message, Settings};
use signxline_core::connect::ConnectEvent;
use time::OffsetDateTime;

const MAX: u64 = 1 << 20;

fn settings(include_data: &[&str]) -> Settings {
    Settings {
        url: "https://hooks.example.test/".to_owned(),
        events: vec![],
        include_data: include_data.iter().map(|s| (*s).to_owned()).collect(),
        include_documents: false,
        include_certificate: false,
        include_void_reason: false,
        include_hmac: false,
        requires_acknowledgement: true,
    }
}

fn snapshot() -> Value {
    json!({
        "envelopeId": "00000000-0000-4000-8000-00000000000e",
        "status": "voided",
        "voidedReason": "why",
        "recipients": {"signers": [{"recipientId": "1"}]},
        "customFields": {"textCustomFields": []},
        "envelopeDocuments": [
            {"documentId": "1", "name": "a.pdf"},
            {"documentId": "2", "name": "b.pdf"},
        ],
    })
}

fn message<'a>(
    event: ConnectEvent,
    settings: &'a Settings,
    snapshot: Option<&'a Value>,
) -> Message<'a> {
    Message {
        event,
        account: "00000000-0000-4000-8000-00000000000a".parse().unwrap(),
        sender: "00000000-0000-4000-8000-00000000000b".parse().unwrap(),
        envelope: "00000000-0000-4000-8000-00000000000e".parse().unwrap(),
        recipient_id: event.as_str().starts_with("recipient-").then_some(1),
        configuration_id: Some(3),
        occurred_at: OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap(),
        retry_count: 0,
        settings,
        snapshot,
    }
}

fn parse(body: Vec<u8>) -> Value {
    serde_json::from_slice(&body).unwrap()
}

/// `UPDATE_MESSAGES=1` writes the file anew.
#[test]
fn every_event_has_its_documented_form() {
    let settings = settings(&[]);
    let mut all = serde_json::Map::new();
    for event in ConnectEvent::ALL {
        let body = message(event, &settings, None).body(None, MAX).unwrap();
        all.insert(event.as_str().to_owned(), parse(body));
    }
    let all = Value::Object(all);
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/messages.json");
    if std::env::var_os("UPDATE_MESSAGES").is_some() {
        let text = serde_json::to_string_pretty(&all).unwrap();
        std::fs::write(path, text + "\n").unwrap();
    }
    let expected: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(all, expected);
}

#[test]
fn an_envelopes_own_receiver_has_no_configuration_id() {
    let settings = settings(&[]);
    let mut m = message(ConnectEvent::EnvelopeSent, &settings, None);
    m.configuration_id = None;
    m.retry_count = 4;
    let body = parse(m.body(None, MAX).unwrap());
    assert!(body.get("configurationId").is_none());
    assert_eq!(body["retryCount"], 4);
}

/// One snapshot, and each receiver gets only what it asked for.
#[test]
fn a_summary_is_cut_to_its_receivers_settings() {
    let snapshot = snapshot();
    let parts = |settings: Settings| -> Vec<String> {
        let m = message(ConnectEvent::EnvelopeVoided, &settings, Some(&snapshot));
        let body = parse(m.body(None, MAX).unwrap());
        let Some(summary) = body["data"].get("envelopeSummary") else {
            return vec![];
        };
        assert_eq!(summary["status"], "voided");
        let optional = [
            "recipients",
            "customFields",
            "envelopeDocuments",
            "voidedReason",
        ];
        let has = |part: &&str| summary.get(*part).is_some();
        optional
            .into_iter()
            .filter(has)
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(parts(settings(&[])), [""; 0]);
    assert_eq!(parts(settings(&["recipients"])), ["recipients"]);
    // In any case, as the other words of a configuration.
    assert_eq!(parts(settings(&[" Recipients"])), ["recipients"]);
    assert_eq!(parts(settings(&["tabs"])), ["recipients"]);
    assert_eq!(parts(settings(&["custom_fields"])), ["customFields"]);
    assert_eq!(parts(settings(&["documents"])), ["envelopeDocuments"]);
    assert_eq!(parts(settings(&["folders"])), [""; 0]);
    let with = |change: fn(&mut Settings)| {
        let mut s = settings(&[]);
        change(&mut s);
        parts(s)
    };
    assert_eq!(with(|s| s.include_void_reason = true), ["voidedReason"]);
    assert_eq!(with(|s| s.include_documents = true), ["envelopeDocuments"]);
}

#[test]
fn documents_go_along_unless_too_large() {
    let snapshot = snapshot();
    let settings = settings(&["documents", "recipients"]);
    let m = message(ConnectEvent::EnvelopeSent, &settings, Some(&snapshot));
    let documents = BTreeMap::from([(1, b"one".to_vec()), (2, b"two".to_vec())]);
    let whole = m.body(Some(&documents), MAX).unwrap();
    let size = whole.len() as u64;
    let body = parse(whole);
    let items = &body["data"]["envelopeSummary"]["envelopeDocuments"];
    assert_eq!(items[0]["PDFBytes"], "b25l");
    assert_eq!(items[1]["PDFBytes"], "dHdv");
    assert!(body["data"].get("documentsOmitted").is_none());

    assert_eq!(m.body(Some(&documents), size).unwrap().len() as u64, size);
    for (documents, max) in [(Some(&documents), size - 1), (None, MAX)] {
        let body = parse(m.body(documents, max).unwrap());
        assert_eq!(body["data"]["documentsOmitted"], true);
        // Only the bytes go.
        let summary = &body["data"]["envelopeSummary"];
        assert_eq!(summary["envelopeDocuments"][1]["name"], "b.pdf");
        assert!(summary["envelopeDocuments"][1].get("PDFBytes").is_none());
        assert!(summary.get("recipients").is_some());
    }

    // Documents nobody asked for are neither sent nor missed.
    let settings = self::settings(&["recipients"]);
    let m = message(ConnectEvent::EnvelopeSent, &settings, Some(&snapshot));
    let text = String::from_utf8(m.body(Some(&documents), MAX).unwrap()).unwrap();
    assert!(!text.contains("b25l") && !text.contains("documentsOmitted"));
}

/// The settings are those of the attempt, the snapshot of the event. What
/// was asked for in between isn't there, and the body says so.
#[test]
fn what_was_asked_for_later_is_flagged() {
    let flags = |parts: &[&str], snapshot: Option<&Value>| {
        let settings = settings(parts);
        let m = message(ConnectEvent::EnvelopeSent, &settings, snapshot);
        let documents = BTreeMap::from([(1, b"one".to_vec())]);
        let data = &parse(m.body(Some(&documents), MAX).unwrap())["data"];
        let has = |name| data.get(name).is_some();
        (
            has("envelopeSummary"),
            has("documentsOmitted"),
            has("summaryOmitted"),
        )
    };
    let mut without = snapshot();
    without.as_object_mut().unwrap().remove("envelopeDocuments");
    assert_eq!(
        flags(&["Documents"], Some(&snapshot())),
        (true, false, false)
    );
    assert_eq!(flags(&["documents"], Some(&without)), (true, true, false));
    assert_eq!(flags(&["documents"], None), (false, true, true));
    assert_eq!(flags(&["recipients"], None), (false, false, true));
    assert_eq!(flags(&[], None), (false, false, false));
}

/// The rest of a summary can be too large as well: a long message to the
/// recipients is in it.
#[test]
fn a_summary_goes_when_it_is_too_large() {
    let mut snapshot = snapshot();
    snapshot["emailBlurb"] = json!("x".repeat(5000));
    let documents = BTreeMap::from([(1, b"one".to_vec())]);
    for (parts, documents_too) in [(&["documents"][..], true), (&["recipients"], false)] {
        let settings = settings(parts);
        let m = message(ConnectEvent::RecipientSent, &settings, Some(&snapshot));
        let body = m.body(Some(&documents), 1000).unwrap();
        assert!(body.len() <= 1000);
        let data = &parse(body)["data"];
        assert_eq!(data["summaryOmitted"], true);
        assert_eq!(data.get("documentsOmitted").is_some(), documents_too);
        assert!(data.get("envelopeSummary").is_none());
        assert_eq!(data["recipientId"], "1");
        let whole = parse(m.body(Some(&documents), MAX).unwrap());
        assert!(whole["data"].get("summaryOmitted").is_none());
    }
    // Nothing is said to be missing that wasn't asked for.
    let settings = settings(&[]);
    let m = message(ConnectEvent::EnvelopeSent, &settings, Some(&snapshot));
    let text = String::from_utf8(m.body(None, 1).unwrap()).unwrap();
    assert!(!text.contains("Omitted"));
}

#[test]
fn sizes_count_as_base64() {
    assert!(documents_fit([3, 4], 12));
    assert!(!documents_fit([3, 4], 11));
    assert!(!documents_fit([u64::MAX, u64::MAX], u64::MAX - 1));
}
