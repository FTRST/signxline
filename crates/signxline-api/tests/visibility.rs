mod common;
use axum::{
    body::{Body, to_bytes},
    http::{Method, Request},
};
use common::{
    REST_HOST, account_path, env_pdf, inline_doc, on_both_databases, on_postgres,
    pdf::{Page, pdf},
    person,
};
use serde_json::{Value, json};

use tower::ServiceExt;
on_both_databases! {named_source,deleted_source,draft_source,mixed_versions,trashed,pdf_source,prepared_source,incomplete_draft,draft_patch,viewer_scope,eg040,}

async fn draft() -> (common::Env, String, signxline_core::EnvelopeId) {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut who = person(1, 1);
    who["tabs"] = json!({"textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10","tabLabel":"Lease","value":"Private"}]});
    let id=e.create_envelope(&token,&json!({"EnforceSignerVisibility":"true","status":"created","emailSubject":"Private","documents":[inline_doc(1,&pdf(&[Page::with_text("First")])),inline_doc(2,&pdf(&[Page::with_text("Second")]))],"recipients":{"signers":[who,person(2,1)]}})).await;
    (e, token, id)
}
async fn draft_patch() {
    let (e, token, id) = draft().await;
    let people = e.read_recipients(id).await;
    let one = "/recipients/1/document_visibility";
    for extra in [
        json!({"rights":"read"}),
        json!({"errorDetails":null}),
        json!({"VISIBLE":true}),
    ] {
        let mut pair = json!({"documentId":"2","visible":false});
        pair.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let (code, result) = e
            .on_envelope(
                ("Recipients_PutRecipientDocumentVisibility", Method::PUT),
                id,
                one,
                &token,
                Some(&json!({"documentVisibility":[pair]})),
            )
            .await;
        assert_eq!(code, 400, "{result}");
    }
    let patch = json!({"documentVisibility":[{"documentId":"2","visible":"false"}]});
    let (code, result) = e
        .on_envelope(
            ("Recipients_PutRecipientDocumentVisibility", Method::PUT),
            id,
            one,
            &token,
            Some(&patch),
        )
        .await;
    assert_eq!(code, 200, "{result}");
    let invalid = json!({"documentVisibility":[{"recipientId":"1","documentId":"2","visible":"true"},{"recipientId":"1","documentId":"1","visible":"false"}]});
    let (code, result) = e
        .on_envelope(
            ("Recipients_PutRecipientsDocumentVisibility", Method::PUT),
            id,
            "/recipients/document_visibility",
            &token,
            Some(&invalid),
        )
        .await;
    assert_eq!(code, 400, "{result}");
    let (_, result) = e
        .on_envelope(
            ("Recipients_GetRecipientDocumentVisibility", Method::GET),
            id,
            one,
            &token,
            None,
        )
        .await;
    assert_eq!(
        result["documentVisibility"][1]["visible"], "false",
        "{result}"
    );
    let tabs = json!({"signHereTabs":[{"anchorString":"Second"}]});
    let (code, result) = e
        .on_envelope(
            ("Recipients_PostRecipientTabs", Method::POST),
            id,
            "/recipients/2/tabs",
            &token,
            Some(&tabs),
        )
        .await;
    assert!(code.is_success(), "{result}");
    let show = json!({"documentVisibility":[{"recipientId":"1","documentId":"2","visible":true}]});
    let (code, result) = e
        .on_envelope(
            ("Recipients_PutRecipientsDocumentVisibility", Method::PUT),
            id,
            "/recipients/document_visibility",
            &token,
            Some(&show),
        )
        .await;
    assert_eq!(code, 200, "{result}");
    assert_eq!(
        result["documentVisibility"][1]["visible"], "false",
        "{result}"
    );
    for (status, phase) in [("created", "draft"), ("sent", "routing")] {
        let body = if status == "created" {
            json!({"emailSubject":"Changed"})
        } else {
            json!({"status":"sent"})
        };
        let (code, response) = e
            .on_envelope(
                ("Envelopes_PutEnvelope", Method::PUT),
                id,
                "",
                &token,
                Some(&body),
            )
            .await;
        assert_eq!(code, 200, "{response}");
        let mut tx = e.store.begin().await.unwrap();
        let pairs = tx.read_access(e.a.id, id).await.unwrap();
        assert_eq!(pairs.len(), 4);
        assert!(pairs.iter().all(|p| p.allowed
            == (p.document_id
                == if p.recipient_guid == people[0].recipient_id_guid {
                    1
                } else {
                    2
                })));
        let policy = tx.workflow(e.a.id, id).await.unwrap().unwrap();
        assert_eq!(policy.phase, phase);
        if phase == "routing" {
            assert!(
                tx.replace_access(e.a.id, id, policy.generation, &[])
                    .await
                    .is_err()
            );
        }
        tx.rollback().await.unwrap();
    }
    let (_, result) = e
        .on_envelope(
            ("Recipients_PutRecipientDocumentVisibility", Method::PUT),
            id,
            one,
            &token,
            Some(&patch),
        )
        .await;
    assert_eq!(result["errorCode"], "ENVELOPE_INVALID_STATUS");
}
async fn viewer_scope() {
    let (e, owner, id) = draft().await;
    let admin = e.token_a(&e.admin_a).await;
    let other = e.other_sender().await;
    for token in [&owner, &admin, &other] {
        let allowed = token != &other;
        let path = account_path(
            e.a.id,
            &format!(
                "/envelopes?envelope_ids={id}&count=1&start_position=0&include=documents,recipients"
            ),
        );
        let (code, _, bytes) = e
            .send(REST_HOST, Method::GET, &path, Some(token), None)
            .await;
        let list: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(code, 200, "{list}");
        assert_eq!(list["totalSetSize"], if allowed { "1" } else { "0" });
        assert_eq!(
            list["envelopes"].as_array().unwrap().len(),
            usize::from(allowed)
        );
        for tail in [
            "?include=documents,recipients",
            "/form_data",
            "/documents/1",
        ] {
            let path = account_path(e.a.id, &format!("/envelopes/{id}{tail}"));
            let req = Request::builder()
                .uri(path)
                .header("host", REST_HOST)
                .header("authorization", format!("Bearer {token}"))
                .header("content-transfer-encoding", "base64")
                .body(Body::empty())
                .unwrap();
            let response = e.app.clone().oneshot(req).await.unwrap();
            let code = response.status();
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            if !allowed {
                assert_eq!(
                    serde_json::from_slice::<Value>(&bytes).unwrap()["errorCode"],
                    "ENVELOPE_DOES_NOT_EXIST"
                );
            } else {
                assert_eq!(code, 200, "{bytes:?}");
                if tail == "/documents/1" {
                    use base64::{Engine, engine::general_purpose::STANDARD};
                    assert_eq!(bytes, STANDARD.encode(pdf(&[Page::with_text("First")])));
                } else {
                    assert!(
                        String::from_utf8_lossy(&bytes).contains("Private"),
                        "{bytes:?}"
                    );
                }
            }
        }
    }
}

struct ToPdf;

#[async_trait::async_trait]
impl signxline_convert::Converter for ToPdf {
    fn accepts(&self, ext: &str) -> bool {
        matches!(ext, "html" | "docx")
    }
    async fn convert(
        &self,
        input: &signxline_convert::ConvertInput,
        _max_bytes: u64,
    ) -> Result<axum::body::Bytes, signxline_convert::ConvertError> {
        let anchor = match input.file_extension.as_str() {
            "html" => "FirstHere",
            "docx" => "SecondHere",
            _ => unreachable!(),
        };
        Ok(pdf(&[Page::with_text(anchor)]).into())
    }
}

async fn eg040() {
    let e = common::env_pdf_with(|state| state.converter = std::sync::Arc::new(ToPdf)).await;
    let token = e.token_a(&e.sender_a).await;
    let mut html = inline_doc(1, b"<p>FirstHere</p>");
    html["name"] = json!("lease.html");
    let mut word = inline_doc(2, b"PK\x03\x04SecondHere");
    word["name"] = json!("terms.docx");
    let mut first = person(1, 1);
    first["tabs"] = json!({"signHereTabs":[{"anchorString":"FirstHere"}]});
    first["excludedDocuments"] = json!([2, 3]);
    let mut second = person(2, 2);
    second["tabs"] = json!({"signHereTabs":[{"anchorString":"SecondHere"}]});
    second["excludedDocuments"] = json!([1]);
    let id = e
        .create_envelope(
            &token,
            &json!({
                "enforceSignerVisibility":"true","status":"sent","emailSubject":"Lease",
                "documents":[html,word,inline_doc(3,&pdf(&[Page::with_text("Appendix")]))],
                "recipients":{"signers":[first,second],"carbonCopies":[person(3,3)]}
            }),
        )
        .await;
    for (r, want) in [
        (1, ["true", "false", "false"]),
        (2, ["false", "true", "true"]),
        (3, ["true", "true", "true"]),
    ] {
        let (code, v) = e
            .on_envelope(
                ("Recipients_GetRecipientDocumentVisibility", Method::GET),
                id,
                &format!("/recipients/{r}/document_visibility"),
                &token,
                None,
            )
            .await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(
            v["documentVisibility"],
            json!([{"recipientId":r.to_string(),"documentId":"1","visible":want[0]},{"recipientId":r.to_string(),"documentId":"2","visible":want[1]},{"recipientId":r.to_string(),"documentId":"3","visible":want[2]}])
        );
    }
}

async fn incomplete_draft() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id=e.create_envelope(&token,&json!({"status":"created","enforceSignerVisibility":true,"recipients":{"signers":[person(1,1)]}})).await;
    let (code, result) = e
        .on_envelope(
            ("Recipients_GetRecipientDocumentVisibility", Method::GET),
            id,
            "/recipients/1/document_visibility",
            &token,
            None,
        )
        .await;
    assert_eq!(code, 200, "{result}");
    assert_eq!(result["documentVisibility"], json!([]));
}

async fn mixed_versions() {
    let (e, token, id) = draft().await;
    use std::sync::atomic::Ordering;
    for counter in [&e.faults.changing_versions, &e.faults.changing_policy] {
        for (changes, expected) in [(100, 503), (1, 200)] {
            counter.store(changes, Ordering::SeqCst);
            let (code, _) = e
                .on_envelope(
                    ("Recipients_GetRecipientDocumentVisibility", Method::GET),
                    id,
                    "/recipients/1/document_visibility",
                    &token,
                    None,
                )
                .await;
            assert_eq!(code, expected);
            assert!(counter.load(Ordering::SeqCst) < changes);
        }
    }
}

async fn trashed() {
    let (e, token, id) = draft().await;
    for folder in ["recyclebin", "sentitems"] {
        let path = account_path(e.a.id, &format!("/folders/{folder}"));
        let (status, _, _) = e
            .send(
                REST_HOST,
                Method::PUT,
                &path,
                Some(&token),
                Some(&json!({"envelopeIds":[id.to_string()]})),
            )
            .await;
        assert!(status.is_success());
        for (op, path) in [
            (
                "Recipients_PutRecipientDocumentVisibility",
                "/recipients/1/document_visibility",
            ),
            (
                "Recipients_PutRecipientsDocumentVisibility",
                "/recipients/document_visibility",
            ),
        ] {
            let patch = json!({"documentVisibility":[
                {"recipientId":"1","documentId":"2","visible":false}
            ]});
            let got = e
                .on_envelope((op, Method::PUT), id, path, &token, Some(&patch))
                .await;
            if folder == "recyclebin" {
                common::assert_code(&got, "ENVELOPE_INVALID_STATUS")
            } else {
                assert_eq!(got.0, 200, "{got:?}");
            }
        }
    }
}

fn matched_form() -> Value {
    use common::pdf::{Doc, text_field};
    let form = Doc::new(vec![Page::with_text("Private")])
        .field(text_field(
            "Total",
            1,
            [300., 600., 400., 620.],
            Some("SECRET-8752"),
        ))
        .build();
    let mut source = inline_doc(1, &form);
    source["transformPdfFields"] = json!("true");
    let mut who = person(1, 1);
    who["tabs"] = json!({"textTabs":[{"documentId":"2","pageNumber":"1","xPosition":"10","yPosition":"10","tabLabel":"Total"}]});
    json!({"status":"created","emailSubject":"Form","enforceSignerVisibility":true,"documents":[source,inline_doc(2,&pdf(&[Page::with_text("Public")]))],"recipients":{"signers":[who]}})
}

async fn pdf_source() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = matched_form();
    body["status"] = json!("sent");
    body["recipients"]["signers"][0]["excludedDocuments"] = json!([1]);
    let (status, _, v) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &account_path(e.a.id, "/envelopes"),
            Some(&token),
            Some(&body),
        )
        .await;
    assert!(!v.to_string().contains("SECRET-8752"));
    common::assert_code(&(status, v), "INVALID_REQUEST_PARAMETER");

    // With separate labels the restricted signer can safely receive document 2.
    body["recipients"]["signers"][0]["tabs"]["textTabs"][0]["tabLabel"] = json!("Public");
    body["recipients"]["signers"]
        .as_array_mut()
        .unwrap()
        .push(person(2, 1));
    body["documents"][0]["assignTabsToRecipientId"] = json!("2");
    let id = e.create_envelope(&token, &body).await;
    let writer = common::signer_writer(&e, id, 1).await;
    let target = signxline_api::write::Target::new(&e.api, &writer, id, None);
    let signxline_api::write::SignerView::Envelope(content) =
        signxline_api::write::Fresh::load_for_signer(&target)
            .await
            .unwrap()
    else {
        panic!("expected signing content")
    };
    assert_eq!(content.tabs.len(), 1);
    assert_eq!(content.tabs[0].document_id, Some(2));
    assert!(!content.tabs[0].value.contains("SECRET-8752"));
}

async fn prepared_source() {
    use signxline_api::jobs::{PREPARE_KIND, prepare_job};
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &matched_form()).await;
    prepare_job(&e.api, &e.faults.enqueued(PREPARE_KIND)[0].1.payload)
        .await
        .unwrap();
    let got = e
        .on_envelope(
            ("Recipients_PutRecipientDocumentVisibility", Method::PUT),
            id,
            "/recipients/1/document_visibility",
            &token,
            Some(&json!({"documentVisibility":[{"documentId":"1","visible":false}]})),
        )
        .await;
    common::assert_code(&got, "INVALID_REQUEST_PARAMETER");

    // Simulate a draft saved before access changes checked field sources.
    let mut tx = e.store.begin().await.unwrap();
    let generation = tx.workflow(e.a.id, id).await.unwrap().unwrap().generation;
    let mut pairs = tx.read_access(e.a.id, id).await.unwrap();
    let source = pairs.iter_mut().find(|p| p.document_id == 1).unwrap();
    source.excluded = true;
    source.allowed = false;
    tx.replace_access(e.a.id, id, generation, &pairs)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let got = e
        .on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            id,
            "",
            &token,
            Some(&json!({"status":"sent"})),
        )
        .await;
    common::assert_code(&got, "INVALID_REQUEST_PARAMETER");
}

async fn draft_source() {
    use signxline_api::jobs::{PREPARE_KIND, prepare_job};
    for prepared in [false, true] {
        common::apart(async {
            let e = env_pdf().await;
            let token = e.token_a(&e.sender_a).await;
            let mut body = matched_form();
            body["recipients"]["signers"][0]["excludedDocuments"] = json!([1]);
            let id = e.create_envelope(&token, &body).await;
            if prepared {
                prepare_job(&e.api, &e.faults.enqueued(PREPARE_KIND)[0].1.payload)
                    .await
                    .unwrap();
            }
            let got = e
                .on_envelope(
                    ("Envelopes_PutEnvelope", Method::PUT),
                    id,
                    "",
                    &token,
                    Some(&json!({"status":"sent"})),
                )
                .await;
            common::assert_code(&got, "INVALID_REQUEST_PARAMETER");
            assert!(e.read_envelope(id).await.sent_at.is_none());
        })
        .await;
    }
}

/// The error that a failed preparation stores names the document whose value is
/// in the way, not the first one that gave a value.
async fn named_source() {
    use common::pdf::{Doc, text_field};
    use signxline_api::jobs::{PREPARE_KIND, prepare_job};
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let form = |id, label| {
        let bytes = Doc::new(vec![Page::with_text("Form")])
            .field(text_field(label, 1, [300., 600., 400., 620.], Some("x")))
            .build();
        let mut doc = inline_doc(id, &bytes);
        doc["transformPdfFields"] = json!("true");
        doc
    };
    let tab = |label| json!({"documentId":"3","pageNumber":"1","xPosition":"10","yPosition":"10","tabLabel":label});
    let mut who = person(1, 1);
    who["tabs"] = json!({"textTabs":[tab("A"),tab("B")]});
    who["excludedDocuments"] = json!([2]);
    let body = json!({"status":"created","emailSubject":"Forms","enforceSignerVisibility":true,
        "documents":[form(1,"A"),form(2,"B"),inline_doc(3,&pdf(&[Page::with_text("Public")]))],
        "recipients":{"signers":[who]}});
    let id = e.create_envelope(&token, &body).await;
    prepare_job(&e.api, &e.faults.enqueued(PREPARE_KIND)[0].1.payload)
        .await
        .unwrap();
    let mut tx = e.store.begin().await.unwrap();
    let prep = tx
        .envelope_prep(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        prep.preparation_error,
        Some(("INVALID_REQUEST_PARAMETER".to_owned(), 2))
    );
}

/// A prepared draft can lose the document that gave a value: the value goes too.
async fn deleted_source() {
    use signxline_api::jobs::{PREPARE_KIND, prepare_job};
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &matched_form()).await;
    prepare_job(&e.api, &e.faults.enqueued(PREPARE_KIND)[0].1.payload)
        .await
        .unwrap();
    let got = e
        .on_envelope(
            ("Documents_DeleteDocuments", Method::DELETE),
            id,
            "/documents",
            &token,
            Some(&json!({"documents":[{"documentId":"1"}]})),
        )
        .await;
    assert_eq!(got.0, 200, "{got:?}");
    let mut tx = e.store.begin().await.unwrap();
    let tabs = tx
        .tabs(
            e.a.id,
            &e.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
            &Default::default(),
        )
        .await
        .unwrap();
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].value, "");
}
