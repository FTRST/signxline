//! A refusal leaves neither the envelope nor its working copy.
mod common;
use axum::http::Method;
use common::*;
use serde_json::json;

on_both_databases! {draft_race, concurrent_write, failures, missing_glyph, refuses_recipient_change, field_past_the_edge, page_limit, tab_limit, documents_together, replay_writes_preparation_state_once, a_send_is_replayed_on_the_present_settings, a_field_becomes_required_during_the_trial, a_trial_out_of_time,}

/// The send of a draft that also changes its `envelopeIdStamping` is
/// replayed after its completion trial: the transaction that commits writes
/// the preparation state once, with the new stamping and the trial's budget
/// (#73, spec §4). The trial's own pass is rolled back, so not counted.
async fn replay_writes_preparation_state_once() {
    use std::sync::atomic::Ordering;
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let definition = json!({"status":"created","documents":[inline_doc(1,&pdf::letter_hello())],"recipients":{"signers":[person(1,1)]}});
    let id = e.create_envelope(&token, &definition).await;
    let mut tx = e.store.begin().await.unwrap();
    let draft = tx
        .envelope_prep(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert!(!draft.envelope_id_stamping);
    assert_eq!(draft.completion_budget, None);
    let before = e.faults.committed_prep_writes.load(Ordering::SeqCst);
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    let send = json!({"status":"sent","envelopeIdStamping":true});
    let got = e.on_envelope(op, id, "", &token, Some(&send)).await;
    assert!(got.0.is_success(), "{got:?}");
    assert_eq!(
        e.faults.committed_prep_writes.load(Ordering::SeqCst),
        before + 1
    );
    assert_eq!(e.read_envelope(id).await.status.as_str(), "sent");
    let mut tx = e.store.begin().await.unwrap();
    let stored = tx
        .envelope_prep(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert!(stored.envelope_id_stamping);
    assert_eq!(stored.preparation_error, None);
    assert!(!stored.preparation_blocked);
    assert!(stored.completion_budget.is_some_and(|left| left > 0));
}

/// The account's settings change during the trial of a create or of a draft's
/// send. The write that commits follows them, after another trial if they matter
/// to it, and writes the preparation state once, with the trial's budget.
async fn a_send_is_replayed_on_the_present_settings() {
    use std::sync::atomic::Ordering::SeqCst;
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let definition = |status| json!({"status":status,"documents":[inline_doc(1,&pdf::letter_hello())],"recipients":{"signers":[person(1,1)]}});
    let sent = json!({"status":"sent"});
    for as_draft in [false, true] {
        let mut files = Vec::new();
        for change in [false, true] {
            let stamping = json!({"envelopeStampingDefaultValue": change});
            e.set_settings(&json!({"envelopeStampingDefaultValue": false}))
                .await;
            let draft = e.create_envelope(&token, &definition("created")).await;
            let before = e.renderer.files.load(SeqCst);
            let writes = e.faults.committed_prep_writes.load(SeqCst);
            e.renderer.gate.store(true, SeqCst);
            let send = async {
                if !as_draft {
                    return e.create_envelope(&token, &definition("sent")).await;
                }
                let op = ("Envelopes_PutEnvelope", Method::PUT);
                let got = e.on_envelope(op, draft, "", &token, Some(&sent)).await;
                assert!(got.0.is_success(), "{got:?}");
                draft
            };
            let (id, ()) = tokio::join!(send, async {
                e.renderer.entered.notified().await;
                e.set_settings(&stamping).await;
                e.renderer.resume.notify_one();
            });
            assert_eq!(e.faults.committed_prep_writes.load(SeqCst), writes + 1);
            files.push(e.renderer.files.load(SeqCst) - before);
            let mut tx = e.store.begin().await.unwrap();
            let prep = tx
                .envelope_prep(
                    e.a.id,
                    &e.admin_viewer(),
                    id,
                    signxline_store::EnvelopeKind::Envelope,
                )
                .await;
            let prep = prep.unwrap().unwrap();
            tx.rollback().await.unwrap();
            // A draft has kept its own since it was made.
            assert_eq!(prep.envelope_id_stamping, change && !as_draft);
            assert!(prep.completion_budget.is_some_and(|left| left > 0));
        }
        // Its trial stands, then: nothing that it has drawn is different.
        let trials = if as_draft { 1 } else { 2 };
        assert_eq!(files[1], trials * files[0], "draft: {as_draft}");
    }
}

/// A field that becomes required during the trial stops the send.
async fn a_field_becomes_required_during_the_trial() {
    use std::sync::atomic::Ordering::SeqCst;
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let definition = |status| json!({"status":status,"documents":[inline_doc(1,&pdf::letter_hello())],"recipients":{"signers":[person(1,1)]}});
    let fields = account_path(e.a.id, "/custom_fields");
    let admin = e.token_a(&e.admin_a).await;
    let post = "AccountCustomFields_PostAccountCustomFields";
    let field = json!({"customFieldType": "text", "name": "Dept"});
    let (status, _, made) = e
        .call(post, Method::POST, &fields, Some(&admin), Some(&field))
        .await;
    assert!(status.is_success(), "{made}");
    let field = format!(
        "/custom_fields/{}",
        made["textCustomFields"][0]["fieldId"].as_str().unwrap()
    );
    let draft = e.create_envelope(&token, &definition("created")).await;
    let count = e.envelope_count().await;
    let envelopes = account_path(e.a.id, "/envelopes");
    let one = account_path(e.a.id, &format!("/envelopes/{draft}"));
    let new = definition("sent");
    let sent = json!({"status":"sent"});
    for (op, method, path, body) in [
        ("Envelopes_PostEnvelopes", Method::POST, &envelopes, &new),
        ("Envelopes_PutEnvelope", Method::PUT, &one, &sent),
    ] {
        e.later_put(&field, &json!({"required": false})).await.await;
        let required = e.later_put(&field, &json!({"required": true})).await;
        e.renderer.gate.store(true, SeqCst);
        let send = e.call(op, method, path, Some(&token), Some(body));
        let ((status, _, answer), ()) = tokio::join!(send, async {
            e.renderer.entered.notified().await;
            required.await;
            e.renderer.resume.notify_one();
        });
        assert_code(&(status, answer), "ENVELOPE_IS_INCOMPLETE");
        assert_eq!(e.envelope_count().await, count);
        assert_eq!(e.read_envelope(draft).await.status.as_str(), "created");
    }
}

async fn missing_glyph() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    for key in ["subject", "name", "value"] {
        let mut one = person(1, 1);
        let bad = "\u{10ffff}";
        if key == "name" {
            one["name"] = json!(bad);
        }
        if key == "value" {
            one["tabs"] = json!({"textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10","value":bad}]});
        }
        let definition = json!({"emailSubject":if key=="subject"{bad}else{"lease"},"status":"sent","documents":[inline_doc(1,&pdf::two_pages())],"recipients":{"signers":[one]}});
        let (status, _, body) = e
            .call(
                "Envelopes_PostEnvelopes",
                Method::POST,
                &account_path(e.a.id, "/envelopes"),
                Some(&token),
                Some(&definition),
            )
            .await;
        assert_code(&(status, body), "PDF_VALIDATION_FAILED");
        assert_eq!(e.envelope_count().await, 0);
        assert_eq!(e.blob_count(), 0);
    }
}

async fn refused(bytes: Vec<u8>, tabs: serde_json::Value) {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut one = person(1, 1);
    one["tabs"] = tabs;
    let body =
        json!({"status":"sent","documents":[inline_doc(1,&bytes)],"recipients":{"signers":[one]}});
    let (status, _, reply) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &account_path(e.a.id, "/envelopes"),
            Some(&token),
            Some(&body),
        )
        .await;
    assert_code(&(status, reply), "PDF_VALIDATION_FAILED");
    assert_eq!(e.envelope_count().await, 0);
    assert_eq!(e.blob_count(), 0);
}
/// A field that reaches past the end of its page is moved back, not refused.
async fn field_past_the_edge() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut one = person(1, 1);
    one["tabs"] = json!({
        "signHereTabs":[
            {"anchorString":"/sn1/"},
            {"documentId":"1","pageNumber":"1","xPosition":"600","yPosition":"780"}
        ],
        "checkboxTabs":[{"documentId":"1","pageNumber":"1","xPosition":"608","yPosition":"100"}],
        "textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"300","yPosition":"788","value":"last line"}]
    });
    let body = json!({"status":"sent","documents":[inline_doc(1,&pdf::two_pages())],"recipients":{"signers":[one]}});
    let id = e.create_envelope(&token, &body).await;
    let mut tx = e.store.begin().await.unwrap();
    let prep = tx
        .envelope_prep(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await;
    assert!(prep.unwrap().unwrap().completion_budget.unwrap() > 0);
}
async fn page_limit() {
    refused(
        pdf::pdf(&(0..2001).map(|_| pdf::Page::default()).collect::<Vec<_>>()),
        json!({}),
    )
    .await;
}

async fn refuses_recipient_change() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let definition = json!({"status":"sent","documents":[inline_doc(1,&pdf::letter_hello())],"recipients":{"signers":[person(1,1)]}});
    let id = e.create_envelope(&token, &definition).await;
    let before = e.read_envelope(id).await;
    let got = e
        .on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            id,
            "",
            &token,
            Some(&json!({"emailSubject":"\u{10ffff}"})),
        )
        .await;
    // D-0004 restricts direct subject edits to drafts.
    assert_code(&got, "ENVELOPE_INVALID_STATUS");
    let mut two = person(2, 2);
    two["name"] = json!("\u{10ffff}");
    let got = e
        .on_envelope(
            ("Recipients_PostRecipients", Method::POST),
            id,
            "/recipients",
            &token,
            Some(&json!({"signers":[two]})),
        )
        .await;
    assert_code(&got, "PDF_VALIDATION_FAILED");
    assert_eq!(e.read_envelope(id).await.version, before.version);
    assert_eq!(e.read_recipients(id).await.len(), 1);
    // A legacy subject must still be checked on a permitted correction.
    e.set_row(id, |r| r.email_subject = "\u{10ffff}".into())
        .await;
    let before = e.read_envelope(id).await;
    let got = e
        .on_envelope(
            ("Recipients_PostRecipients", Method::POST),
            id,
            "/recipients",
            &token,
            Some(&json!({"signers":[person(2,2)]})),
        )
        .await;
    assert_code(&got, "PDF_VALIDATION_FAILED");
    assert_eq!(e.read_envelope(id).await.version, before.version);
    assert_eq!(e.read_recipients(id).await.len(), 1);
}

#[test]
fn date_components_need_separators() {
    for format in ["yyyyMMdd//", "/MM/ddyyyy", "dd..MMyyyy"] {
        let dates = signxline_store::DateSettings {
            date_format: format.into(),
            time_zone: "UTC".into(),
        };
        assert!(
            signxline_api::complete::date(&dates, time::OffsetDateTime::UNIX_EPOCH).is_err(),
            "{format}"
        );
    }
}

async fn tab_limit() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    // Ten anchor sources each expand to 1,000 tabs, plus one fixed tab.
    let mut tabs = vec![json!({"anchorString":"x"}); 10];
    tabs.push(json!({"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10"}));
    let mut one = person(1, 1);
    one["tabs"] = json!({"textTabs":tabs});
    let body = json!({"status":"sent","documents":[inline_doc(1,&pdf::many_x(1000))],"recipients":{"signers":[one]}});
    let (status, _, reply) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &account_path(e.a.id, "/envelopes"),
            Some(&token),
            Some(&body),
        )
        .await;
    assert_code(&(status, reply), "INVALID_REQUEST_PARAMETER");
    assert_eq!(e.envelope_count().await, 0);
    assert_eq!(e.blob_count(), 0);
}

async fn concurrent_write() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let definition = json!({"status":"sent","documents":[inline_doc(1,&pdf::letter_hello())],"recipients":{"signers":[person(1,1)]}});
    e.renderer
        .gate
        .store(true, std::sync::atomic::Ordering::SeqCst);
    tokio::join!(e.create_envelope(&token, &definition), async {
        e.renderer.entered.notified().await;
        e.add_user("other", "other@example.test").await;
        e.renderer.resume.notify_one();
    });
}

/// No file is made before a second one is asked for too, on both ways to a send.
/// One after the other they would wait until the send runs out of time.
async fn documents_together() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let documents: Vec<_> = (1..=4)
        .map(|n| inline_doc(n, &pdf::letter_hello()))
        .collect();
    let definition = |status| json!({"status":status,"documents":documents,"recipients":{"signers":[person(1,1)]}});
    let draft = e.create_envelope(&token, &definition("created")).await;
    // One account's trial takes at most its share of the send slots, half
    // of them (#73): four slots let two of its files run together.
    *e.renderer.send_slots.lock().unwrap() = Some(4);
    *e.renderer.together.lock().unwrap() = Some(std::sync::Arc::new(tokio::sync::Barrier::new(2)));
    e.create_envelope(&token, &definition("sent")).await;
    let send = json!({"status":"sent"});
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    let got = e.on_envelope(op, draft, "", &token, Some(&send)).await;
    assert!(got.0.is_success(), "{got:?}");
}

async fn failures() {
    use signxline_api::render::{PdfFailure::*, RenderFailure::*};
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let definition = json!({"status":"sent","documents":[inline_doc(7,&pdf::letter_hello())],"recipients":{"signers":[person(1,1)]}});
    for failure in [
        Pdf(Signed),
        Pdf(FieldWithoutAppearance),
        Pdf(AnnotationWithoutAppearance),
        Pdf(LayersNotSupported),
        Pdf(UnusableValue),
        Cpu,
        TooLarge,
        Aborted,
        Wall,
        Crashed {
            detail: "test".into(),
        },
        Protocol,
        Unavailable,
        Busy,
    ] {
        let code = match failure {
            Pdf(Signed) => Some("UNABLE_TO_LOAD_DOCUMENT"),
            Pdf(_) | Cpu | TooLarge | Aborted => Some("PDF_VALIDATION_FAILED"),
            _ => None,
        };
        *e.renderer.failure.lock().unwrap() = Some(failure);
        let (status, _, body) = e
            .call(
                "Envelopes_PostEnvelopes",
                Method::POST,
                &account_path(e.a.id, "/envelopes"),
                Some(&token),
                Some(&definition),
            )
            .await;
        if let Some(code) = code {
            assert!(
                body["message"]
                    .as_str()
                    .is_some_and(|m| m.starts_with("Document 7 ")),
                "{body}"
            );
            assert_code(&(status, body), code)
        } else {
            assert_eq!(status, 503)
        }
        assert_eq!(e.envelope_count().await, 0);
        assert_eq!(e.blob_count(), 0);
    }
}

#[test]
fn portable_dates() {
    let zones = jiff::tz::TimeZoneDatabase::bundled();
    assert!(zones.get("Asia/Tokyo").is_ok());
    assert!(zones.get("Unknown/Nowhere").is_err());
}

async fn draft_race() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let definition = json!({"status":"created","documents":[inline_doc(1,&pdf::letter_hello())],"recipients":{"signers":[person(1,1)]}});
    let id = e.create_envelope(&token, &definition).await;
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    let send = json!({"status":"sent"});
    e.renderer
        .gate
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (got, ()) = tokio::join!(
        e.on_envelope(op.clone(), id, "", &token, Some(&send)),
        async {
            e.renderer.entered.notified().await;
            let changed = e
                .on_envelope(
                    op,
                    id,
                    "",
                    &token,
                    Some(&json!({"emailSubject":"\u{10ffff}"})),
                )
                .await;
            assert!(changed.0.is_success(), "{changed:?}");
            e.renderer.resume.notify_one();
        }
    );
    assert_code(&got, "PDF_VALIDATION_FAILED");
    let row = e.read_envelope(id).await;
    assert_eq!(row.email_subject, "\u{10ffff}");
    assert_eq!(row.status.as_str(), "created");
    assert_eq!(e.blob_count(), 1);
}

/// The preparer of the test environment, whose completion trial runs out of
/// time at once while `out` is set (#83).
struct OutOfTime {
    inner: std::sync::Arc<dyn signxline_api::Preparer>,
    out: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl signxline_api::Preparer for OutOfTime {
    fn trial(&self) -> bool {
        self.inner.trial()
    }
    fn trial_deadline(&self, deadline: tokio::time::Instant) -> tokio::time::Instant {
        if self.out.load(std::sync::atomic::Ordering::SeqCst) {
            tokio::time::Instant::now()
        } else {
            deadline
        }
    }
    async fn prepare(
        &self,
        work: &signxline_api::prepare::PrepareWork,
    ) -> Result<signxline_api::prepare::Preparation, (signxline_api::ApiError, u32)> {
        self.inner.prepare(work).await
    }
}

/// A completion trial whose deadline has passed (#83). An edit of an
/// envelope that is already out has no deadline, so its trial still runs and
/// the edit is stored. A send answers `503` and stores nothing, until it
/// falls back to a job.
async fn a_trial_out_of_time() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    let out = std::sync::Arc::new(AtomicBool::new(false));
    let switch = out.clone();
    let e = env_pdf_with(move |state| {
        state.preparer = std::sync::Arc::new(OutOfTime {
            inner: state.preparer.clone(),
            out: switch,
        });
    })
    .await;
    let token = e.token_a(&e.sender_a).await;
    let doc = inline_doc(1, &pdf::letter_hello());
    let tab = json!({"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10"});
    let mut signer = person(1, 1);
    signer["tabs"] = json!({"signHereTabs":[tab]});
    // The second signer's turn comes later, so tabs can still be added for them.
    let later = person(2, 2);
    let sent = json!({"status":"sent","documents":[doc],"recipients":{"signers":[signer, later]}});
    let id = e.create_envelope(&token, &sent).await;
    assert_eq!(e.read_envelope(id).await.status.as_str(), "sent");
    let mut draft = sent.clone();
    draft["status"] = json!("created");
    let waiting = e.create_envelope(&token, &draft).await;
    let count = e.envelope_count().await;

    out.store(true, SeqCst);
    let version = e.read_envelope(id).await.version;
    let post = ("Recipients_PostRecipientTabs", Method::POST);
    let more = json!({"signHereTabs":[tab]});
    let got = e
        .on_envelope(post, id, "/recipients/2/tabs", &token, Some(&more))
        .await;
    assert_eq!(got.0.as_u16(), 201, "{got:?}");
    assert!(e.read_envelope(id).await.version > version);

    let path = account_path(e.a.id, "/envelopes");
    let create = e.call(
        "Envelopes_PostEnvelopes",
        Method::POST,
        &path,
        Some(&token),
        Some(&sent),
    );
    let mails = e.faults.mails().len();
    let (status, _, body) = create.await;
    // The send waits for its trial in a job, held like a scheduled one.
    assert_eq!(status.as_u16(), 201, "{body}");
    assert_eq!(body["status"], "sent", "{body}");
    assert_eq!(e.envelope_count().await, count + 1);
    let held: signxline_core::EnvelopeId = body["envelopeId"].as_str().unwrap().parse().unwrap();
    let read = e.read_envelope(held).await;
    assert_eq!(read.status.as_str(), "sent");
    assert!(read.sent_at.is_some());
    let mut tx = e.store.begin().await.unwrap();
    let policy = tx.workflow(e.a.id, held).await.unwrap().unwrap();
    let recipients = tx
        .recipients(
            e.a.id,
            &e.admin_viewer(),
            held,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let audit = e.audit_records(held).await;
    assert_eq!(policy.phase, "armed");
    assert!(policy.trial_since.is_some());
    assert!(policy.armed_at.is_some());
    assert!(policy.released_at.is_none());
    assert!(
        recipients
            .iter()
            .all(|r| r.status == signxline_core::envelope::RecipientStatus::Created),
        "{recipients:?}"
    );
    assert_eq!(e.faults.mails().len(), mails, "nobody is invited");
    let deferred = audit
        .iter()
        .filter(|r| r.action == "completion_trial_deferred");
    assert_eq!(deferred.count(), 1);
    let jobs = e
        .store
        .claim_jobs(
            "test",
            &["completion_trial"],
            20,
            std::time::Duration::from_secs(120),
        )
        .await
        .unwrap();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0].payload["envelopeId"], held.to_string());
    assert_eq!(jobs[0].payload["generation"], policy.generation);
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    let send = json!({"status":"sent"});
    let mails = e.faults.mails().len();
    let got = e.on_envelope(op, waiting, "", &token, Some(&send)).await;
    assert_eq!(got.0.as_u16(), 200, "{got:?}");
    assert_eq!(e.read_envelope(waiting).await.status.as_str(), "sent");
    let mut tx = e.store.begin().await.unwrap();
    let policy = tx.workflow(e.a.id, waiting).await.unwrap().unwrap();
    let recipients = tx
        .recipients(
            e.a.id,
            &e.admin_viewer(),
            waiting,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(policy.phase, "armed");
    assert!(policy.trial_since.is_some() && policy.armed_at.is_some());
    assert!(!policy.manual_hold);
    assert!(
        recipients
            .iter()
            .all(|r| r.status == signxline_core::envelope::RecipientStatus::Created),
        "{recipients:?}"
    );
    assert_eq!(e.faults.mails().len(), mails, "nobody is invited");
    let audit = e.audit_records(waiting).await;
    let deferred = audit
        .iter()
        .filter(|r| r.action == "completion_trial_deferred");
    assert_eq!(deferred.count(), 1);
    let jobs = e
        .store
        .claim_jobs(
            "test",
            &["completion_trial"],
            20,
            std::time::Duration::from_secs(120),
        )
        .await
        .unwrap();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0].payload["envelopeId"], waiting.to_string());
    assert_eq!(jobs[0].payload["generation"], policy.generation);
    assert_eq!(jobs[0].payload["batch"], serde_json::Value::Null);
}
