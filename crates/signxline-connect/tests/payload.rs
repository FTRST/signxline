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
        scope: signxline_connect::payload::DeliveryScope::Full,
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

/// A snapshot as one stored with tabs (Plan 1.4b Task 13a): its signer holds
/// a `tabs` object, its carbon copy none.
fn snapshot_with_tabs() -> Value {
    let mut snapshot = snapshot();
    snapshot["recipients"] = json!({
        "signers": [{
            "recipientId": "1",
            "name": "Ann",
            "email": "ann@example.test",
            "tabs": {
                "signHereTabs": [{
                    "documentId": "1", "pageNumber": "1",
                    "xPosition": "100", "yPosition": "100",
                }],
                "textTabs": [{"tabLabel": "Note", "value": "fixed text"}],
            },
        }],
        "carbonCopies": [{"recipientId": "2", "name": "Bo", "email": "bo@example.test"}],
    });
    snapshot
}

/// `includeData` `tabs` keeps each signer's tabs; `recipients` alone takes
/// them out; a summary that lacks them says so with `tabsOmitted`, but
/// never beside `summaryOmitted` (spec §9.6, D-0145).
#[test]
fn tabs_only_for_receivers_that_ask() {
    let data_of = |parts: &[&str], snapshot: &Value, max: u64| -> Value {
        let settings = settings(parts);
        let m = message(ConnectEvent::EnvelopeSent, &settings, Some(snapshot));
        let body = m.body(None, max).unwrap();
        assert!(body.len() as u64 <= max);
        parse(body)["data"].clone()
    };
    let with = snapshot_with_tabs();
    let signer = &with["recipients"]["signers"][0];

    // Asked for, in any case, alone or beside `recipients`: the same tabs.
    for parts in [&["tabs"][..], &[" Tabs"], &["recipients", "tabs"]] {
        let data = data_of(parts, &with, MAX);
        let got = &data["envelopeSummary"]["recipients"]["signers"][0];
        assert_eq!(got["tabs"], signer["tabs"], "{parts:?}");
        assert_eq!(got, signer, "{parts:?}");
        assert!(data.get("tabsOmitted").is_none(), "{parts:?}");
    }

    // `recipients` alone: no tabs, and every other field kept.
    let data = data_of(&["recipients"], &with, MAX);
    let recipients = &data["envelopeSummary"]["recipients"];
    let mut bare = signer.clone();
    bare.as_object_mut().unwrap().remove("tabs");
    assert_eq!(recipients["signers"][0], bare);
    assert!(recipients["signers"][0].get("tabs").is_none());
    assert_eq!(
        recipients["carbonCopies"],
        with["recipients"]["carbonCopies"]
    );
    assert!(data.get("tabsOmitted").is_none());

    // Nothing asked for: no summary at all.
    let none = data_of(&[], &with, MAX);
    assert!(none.get("envelopeSummary").is_none());
    assert!(none.get("tabsOmitted").is_none());

    // A signer without `tabs`, or no `recipients`: the summary lacks them.
    let mut no_recipients = snapshot();
    no_recipients.as_object_mut().unwrap().remove("recipients");
    for lacking in [snapshot(), no_recipients] {
        let asked = data_of(&["tabs"], &lacking, MAX);
        assert!(asked.get("envelopeSummary").is_some(), "{lacking}");
        assert_eq!(asked["tabsOmitted"], true, "{lacking}");
        assert!(asked.get("summaryOmitted").is_none(), "{lacking}");
        let plain = data_of(&["recipients"], &lacking, MAX);
        assert!(plain.get("tabsOmitted").is_none(), "{lacking}");
    }

    // Recipients without signers: no tabs to miss, and none flagged.
    for recipients in [
        json!({"carbonCopies": [{"recipientId": "2"}]}),
        json!({"signers": []}),
    ] {
        let mut snapshot = snapshot();
        snapshot["recipients"] = recipients;
        let asked = data_of(&["tabs"], &snapshot, MAX);
        let summary = &asked["envelopeSummary"];
        assert_eq!(summary["recipients"], snapshot["recipients"]);
        assert!(asked.get("tabsOmitted").is_none(), "{snapshot}");
        assert!(asked.get("summaryOmitted").is_none(), "{snapshot}");
    }

    // A summary too large to go: `summaryOmitted`, and no `tabsOmitted`.
    let mut large = snapshot();
    large["emailBlurb"] = json!("x".repeat(5000));
    let asked = data_of(&["tabs"], &large, 1000);
    assert_eq!(asked["summaryOmitted"], true);
    assert!(asked.get("envelopeSummary").is_none());
    assert!(asked.get("tabsOmitted").is_none());
}

#[test]
fn sizes_count_as_base64() {
    assert!(documents_fit([3, 4], 12));
    assert!(!documents_fit([3, 4], 11));
    assert!(!documents_fit([u64::MAX, u64::MAX], u64::MAX - 1));
}

#[test]
fn completed_certificate_counts_toward_the_limit() {
    let mut s = settings(&[]);
    s.include_certificate = true;
    let mut snap = snapshot();
    snap["status"] = json!("completed");
    let m = message(ConnectEvent::EnvelopeCompleted, &s, Some(&snap));
    let files = BTreeMap::from([(0, b"cert".to_vec())]);
    let body = m.body(Some(&files), MAX).unwrap();
    let max = body.len() as u64 - 1;
    let data = &parse(body)["data"];
    let docs = &data["envelopeSummary"]["envelopeDocuments"];
    assert_eq!(docs[0]["documentId"], "certificate");
    assert_eq!(docs[0]["PDFBytes"], "Y2VydA==");
    assert_eq!(docs.as_array().unwrap().len(), 1);
    assert_eq!(
        parse(m.body(Some(&files), max).unwrap())["data"]["documentsOmitted"],
        true
    );
}

#[test]
fn nested_workflow_is_private() {
    let settings = settings(&["recipients", "tabs"]);
    let mut snap = snapshot();
    snap["workflow"] = json!({"workflowStatus":"PRIVATE"});
    snap["recipients"]["signers"][0]["recipientRouting"] =
        json!({"conditionalRecipients":["PRIVATE"]});
    snap["recipients"]["signers"][0]["scheduledSending"] = json!("PRIVATE");
    let bytes = message(ConnectEvent::EnvelopeVoided, &settings, Some(&snap))
        .body(None, MAX)
        .unwrap();
    assert!(!String::from_utf8(bytes).unwrap().contains("PRIVATE"));
}

#[test]
fn withheld_certificate_is_reported() {
    let mut s = settings(&[]);
    s.include_certificate = true;
    let m = message(ConnectEvent::EnvelopeCompleted, &s, None);
    let data = &parse(m.body(None, MAX).unwrap())["data"];
    assert_eq!(data["documentsOmitted"], true);
    assert_eq!(data["summaryOmitted"], true);
}

#[test]
fn restricted_retry() {
    let mut s = settings(&["recipients", "documents", "tabs"]);
    s.include_documents = true;
    let snap = snapshot();
    let mut m = message(ConnectEvent::EnvelopeCompleted, &s, Some(&snap));
    m.retry_count = 1;
    m.scope = signxline_connect::payload::DeliveryScope::Metadata;
    let data = &parse(
        m.body(
            Some(&BTreeMap::from([(1, b"private".to_vec()), (2, vec![2])])),
            MAX,
        )
        .unwrap(),
    )["data"];
    assert_eq!(data["summaryOmitted"], true);
    assert_eq!(data["documentsOmitted"], true);
    assert!(data.get("envelopeSummary").is_none());
}
#[test]
fn workflow_retry() {
    let s = settings(&["recipients"]);
    let mut snap = snapshot();
    snap["currentWorkflowStepId"] = json!("private");
    snap["recipients"]["signers"][0]["nested"] =
        json!([{"WorkflowStepId":"private","resumeDate":"private","keep":true}]);
    let mut m = message(ConnectEvent::EnvelopeCompleted, &s, Some(&snap));
    m.retry_count = 2;
    let body = parse(m.body(None, MAX).unwrap()).to_string();
    assert!(body.contains("keep") && !body.contains("private"), "{body}");
}
