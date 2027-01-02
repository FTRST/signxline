use crate::common::{
    Browser, Signing,
    rest::{
        inline_doc,
        pdf::{Page, pdf},
    },
    signer, signing,
};
use axum::http::Method;
use serde_json::json;
use signxline_core::visibility::AccessPair;
use signxline_store::WorkflowRow;
pub async fn setup() -> (Signing, Browser, signxline_core::EnvelopeId) {
    let (s, id) = prepared().await;
    let b = s.enter("link", &s.invitation().await).await;
    (s, b, id)
}
pub async fn prepared() -> (Signing, signxline_core::EnvelopeId) {
    let s = signing().await;
    let mut who = signer(1, 1);
    who["tabs"] = json!({"textTabs":[{"documentId":"1","pageNumber":"1","required":"false","xPosition":"10","yPosition":"10"}]});
    let bytes = pdf(&[Page::with_text("PublicMark")]);
    let hidden = pdf(&[Page::with_text("SecretMark")]);
    let made=s.rest(Method::POST,"/envelopes",&json!({"status":"created","enforceSignerVisibility":true,"emailSubject":"Lease","documents":[inline_doc(1,&bytes),inline_doc(2,&hidden)],"recipients":{"signers":[who]}})).await;
    let path = format!("/envelopes/{}", made["envelopeId"].as_str().unwrap());
    s.rest(
        Method::PUT,
        &format!("{path}/recipients/1/document_visibility"),
        &json!({"DocumentVisibility":[{"DocumentId":2,"VISIBLE":false}]}),
    )
    .await;
    s.rest(Method::PUT, &path, &json!({"status":"sent"})).await;
    (s, made["envelopeId"].as_str().unwrap().parse().unwrap())
}
#[allow(dead_code)]
pub async fn fixture(two: bool, missing: bool) -> (Signing, signxline_core::EnvelopeId) {
    let s = signing().await;
    let mut who = signer(1, 1);
    who["tabs"] = json!({"textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10","required":"false"}]});
    let mut people = vec![who];
    if two || missing {
        let mut second = signer(2, 1);
        second["tabs"] = json!({"signHereTabs":[{"documentId":"2","pageNumber":"1","xPosition":"10","yPosition":"10"}]});
        if two {
            people[0]["tabs"]["signHereTabs"] = second["tabs"]["signHereTabs"].clone();
            people[0]["tabs"]["signHereTabs"][0]["documentId"] = json!("1");
            people.push(second);
        } else {
            people[0]["tabs"]["signHereTabs"] = second["tabs"]["signHereTabs"].clone();
        }
    }
    let bytes = pdf(&[Page::empty([0., 0., 612., 792.])]);
    let body = json!({
        "status":"sent","emailSubject":"Lease",
        "documents":[inline_doc(1,&bytes),inline_doc(2,&bytes)],
        "recipients":{"signers":people}
    });
    let made = s.rest(Method::POST, "/envelopes", &body).await;
    let id = made["envelopeId"].as_str().unwrap().parse().unwrap();
    let recipients = s.recipients(id).await;
    let e = &s.env;
    let row = WorkflowRow {
        account_id: e.a.id,
        envelope_id: id,
        generation: 2,
        definition: json!({"version":1}),
        phase: "draft".into(),
        current_step_id: None,
        manual_hold: false,
        schedule_ready: false,
        armed_at: None,
        send_due: None,
        released_at: None,
        expires_at: None,
        notification: Some(json!({"version":1,"generation":1})),
        visibility_enabled: true,
        failure_code: None,
        trial_since: None,
        trial_runs: 0,
        trial_timeouts: 0,
    };
    // Seed the frozen matrix in one transaction, before restoring send intent.
    let sent = e.read_envelope(id).await;
    let mut draft = sent.clone();
    draft.sent_at = None;
    draft.status = signxline_core::envelope::EnvelopeStatus::Created;
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.update_with_policy(e.a.id, &e.admin_viewer(), &draft, sent.version, Some(&row))
            .await
            .unwrap()
    );
    tx.replace_access(
        e.a.id,
        id,
        2,
        &recipients
            .iter()
            .flat_map(|r| {
                (1..=if missing { 1 } else { 2 }).map(move |document_id| AccessPair {
                    recipient_guid: r.recipient_id_guid,
                    document_id,
                    allowed: document_id == r.recipient_id,
                    excluded: !two && document_id == 2,
                    explicit_visible: None,
                })
            })
            .collect::<Vec<_>>(),
    )
    .await
    .unwrap();
    assert!(
        tx.update_with_policy(
            e.a.id,
            &e.admin_viewer(),
            &sent,
            sent.version + 1,
            Some(&WorkflowRow {
                generation: 3,
                phase: "routing".into(),
                released_at: Some(1),
                ..row
            })
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    (s, id)
}
