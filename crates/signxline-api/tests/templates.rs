//! The template operations (Plan 2.1 Task 4; spec §3, §4; D-0210, D-0216,
//! D-0218): a template is created like a draft, read back with its
//! recipients' roles, never prepared, and seen only by its owner and the
//! admins.

mod common;

use axum::http::{Method, StatusCode};
use common::{
    Env, REST_HOST, account_path, env, env_pdf, error_code, inline_doc, on_both_databases,
    on_postgres, pdf,
};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use signxline_store::EnvelopeKind;

const BAD: &str = "INVALID_REQUEST_PARAMETER";
const REFUSED: &str = "NOT_IMPLEMENTED_IN_THIS_RELEASE";

on_both_databases! {
    template_reads_use_a_snapshot,
    missing_template_blob_restarts_resolution,
    template_updates_follow_id_order,
    template_document_preparation_kept,
    template_names_ignore_case,
    conflicting_role_emails_refused,
    roles_alone_refused,
    draft_ignores_template_required,
    stored_field_ids_do_not_collide,
    inline_signer_can_exclude_documents,
    created_and_read,
    roles_are_required_and_unique,
    refused_by_name,
    template_is_not_an_envelope,
    others_do_not_see_it,
    changed_by_put,
    rename_before_retry,
upload_and_template_rights, revoked_template_retry,
    put_refuses_by_name,
    put_needs_a_template,
    listed,
    list_refuses_bad_values,
    recipients_changed,
    recipients_need_a_template,
    tabs_changed,
    tabs_need_a_template,
    custom_fields_changed,
    custom_fields_need_a_template,
    documents_changed,
    documents_need_a_template,
    pages_rendered,
    pages_need_a_template,
    moved_to_bin_and_back,
    bin_move_needs_a_visible_template,
    made_from_one_template,
    made_from_templates_refused,
    template_access_code_kept,
    made_from_composite_templates,
    composite_documents_sent_as_parts,
    template_of_another_account_not_used,
    template_envelope_sent_and_signed,
    template_documents_kept_to_the_limits,
    account_fields_not_in_template,
    tab_switches_hold_for_template_envelopes,
    template_used_while_it_changes,
    template_and_role_fields_refused,
    template_document_order_kept,
}

// ----------------------------------------------------------------- helpers

/// A template with one document, a signer role with a tab and a carbon-copy
/// role without name or email.
fn definition() -> Value {
    json!({
        "name": "NDA",
        "description": "Our NDA",
        "shared": "false",
        "status": "created",
        "emailSubject": "Please sign",
        "documents": [inline_doc(1, &pdf(100))],
        "recipients": {
            "signers": [{
                "recipientId": "1",
                "roleName": "signer",
                "routingOrder": "1",
                "templateRequired": "true",
                "tabs": {"signHereTabs": [{
                    "documentId": "1", "pageNumber": "1",
                    "xPosition": "100", "yPosition": "100",
                }]},
            }],
            "carbonCopies": [{"recipientId": "2", "roleName": "cc", "routingOrder": "2"}],
        },
        "customFields": {
            "textCustomFields": [{"fieldId": "5", "name": "A", "value": "a"}],
        },
    })
}

async fn post(e: &Env, token: &str, body: &Value) -> (StatusCode, Value) {
    let path = account_path(e.a.id, "/templates");
    let (status, _, body) = e
        .call(
            "Templates_PostTemplates",
            Method::POST,
            &path,
            Some(token),
            Some(body),
        )
        .await;
    (status, body)
}

async fn create(e: &Env, token: &str, body: &Value) -> EnvelopeId {
    let (status, answer) = post(e, token, body).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    answer["templateId"].as_str().unwrap().parse().unwrap()
}

async fn get(e: &Env, token: &str, id: &str, query: &str) -> (StatusCode, Value) {
    let path = account_path(e.a.id, &format!("/templates/{id}{query}"));
    let (status, _, body) = e
        .call(
            "Templates_GetTemplate",
            Method::GET,
            &path,
            Some(token),
            None,
        )
        .await;
    (status, body)
}

async fn put(e: &Env, token: &str, id: &str, body: &Value) -> (StatusCode, Value) {
    let path = account_path(e.a.id, &format!("/templates/{id}"));
    let (status, _, body) = e
        .call(
            "Templates_PutTemplate",
            Method::PUT,
            &path,
            Some(token),
            Some(body),
        )
        .await;
    (status, body)
}

/// The template's audit actions with their `fields` detail.
async fn audited(e: &Env, id: EnvelopeId) -> Vec<(String, Option<String>)> {
    let mut tx = e.store.begin().await.unwrap();
    let events = tx
        .audit_events(e.a.id, &e.admin_viewer(), id, EnvelopeKind::Template)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    events
        .into_iter()
        .map(|r| (r.record.action, r.record.details.get("fields").cloned()))
        .collect()
}

fn assert_missing(got: &(StatusCode, Value)) {
    assert_eq!(got.0, StatusCode::NOT_FOUND, "{}", got.1);
    assert_eq!(error_code(&got.1), "TEMPLATE_DOES_NOT_EXIST", "{}", got.1);
}

// ------------------------------------------------------------------- cases

async fn created_and_read() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let (status, summary) = post(&e, &token, &definition()).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    assert_eq!(summary["name"], "NDA");
    let id = summary["templateId"].as_str().unwrap().to_owned();
    assert_eq!(summary["uri"], format!("/templates/{id}"));

    // Stored as a template: kind, its own row, roles, templateRequired.
    let template_id: EnvelopeId = id.parse().unwrap();
    let mut tx = e.store.begin().await.unwrap();
    let viewer = e.admin_viewer();
    let row = tx
        .get_envelope(e.a.id, template_id, &viewer, EnvelopeKind::Template)
        .await
        .unwrap()
        .expect("a template row");
    assert_eq!(row.kind, EnvelopeKind::Template);
    let own = tx
        .template_row(e.a.id, &viewer, template_id, EnvelopeKind::Template)
        .await
        .unwrap()
        .expect("the template's own row");
    assert_eq!(
        (own.name.as_str(), own.description.as_str()),
        ("NDA", "Our NDA")
    );
    assert_eq!(own.last_used_at, None);
    let people = tx
        .recipients(e.a.id, &viewer, template_id, EnvelopeKind::Template)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let signer = people.iter().find(|r| r.recipient_id == 1).unwrap();
    assert_eq!(signer.role_name.as_deref(), Some("signer"));
    assert_eq!(signer.template_required, Some(true));
    let cc = people.iter().find(|r| r.recipient_id == 2).unwrap();
    assert_eq!((cc.name.as_str(), cc.email.as_str()), ("", ""));
    assert_eq!(cc.template_required, None);
    // Never prepared (D-0218), though it has a document.
    assert_eq!(e.due_prepare_jobs().await, 0);

    let (status, got) = get(&e, &token, &id, "?include=documents,tabs").await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["templateId"], id.as_str());
    assert_eq!(got["name"], "NDA");
    assert_eq!(got["description"], "Our NDA");
    assert_eq!(got["shared"], "false");
    assert_eq!(got["emailSubject"], "Please sign");
    assert_eq!(got["owner"]["userId"], e.sender_a.id.to_string());
    assert!(got.get("lastUsed").is_none(), "{got}");
    let signers = got["recipients"]["signers"].as_array().unwrap();
    assert_eq!(signers[0]["roleName"], "signer");
    assert_eq!(
        signers[0]["tabs"]["signHereTabs"].as_array().unwrap().len(),
        1
    );
    assert_eq!(got["recipients"]["carbonCopies"][0]["roleName"], "cc");
    assert_eq!(got["documents"][0]["documentId"], "1");
    assert_eq!(got["customFields"]["textCustomFields"][0]["name"], "A");

    // Without include: no documents, still the roles.
    let (_, plain) = get(&e, &token, &id, "").await;
    assert!(plain.get("documents").is_none(), "{plain}");
    assert_eq!(plain["recipients"]["signers"][0]["roleName"], "signer");
    assert!(
        plain["recipients"]["signers"][0].get("tabs").is_none(),
        "{plain}"
    );
}

async fn roles_are_required_and_unique() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut no_role = definition();
    no_role["recipients"]["carbonCopies"][0]
        .as_object_mut()
        .unwrap()
        .remove("roleName");
    no_role["recipients"]["carbonCopies"][0]["name"] = json!("Copy");
    no_role["recipients"]["carbonCopies"][0]["email"] = json!("copy@example.test");
    let got = post(&e, &token, &no_role).await;
    assert_eq!(got.0, StatusCode::BAD_REQUEST, "{}", got.1);
    assert_eq!(error_code(&got.1), BAD, "{}", got.1);

    let mut blank = definition();
    blank["recipients"]["carbonCopies"][0]["roleName"] = json!("  ");
    blank["recipients"]["carbonCopies"][0]["name"] = json!("Copy");
    blank["recipients"]["carbonCopies"][0]["email"] = json!("copy@example.test");
    assert_eq!(error_code(&post(&e, &token, &blank).await.1), BAD);

    let mut same = definition();
    same["recipients"]["carbonCopies"][0]["roleName"] = json!("signer");
    assert_eq!(error_code(&post(&e, &token, &same).await.1), BAD);

    // Byte for byte: another case is another role.
    let mut case = definition();
    case["recipients"]["carbonCopies"][0]["roleName"] = json!("Signer");
    create(&e, &token, &case).await;
}

async fn refused_by_name() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for (field, value) in [
        ("shared", json!("true")),
        (
            "workflow",
            json!({"workflowSteps": [{
                "action": "pause_before", "triggerOnItem": "routing_order", "itemId": "2",
            }]}),
        ),
        ("notification", json!({"useAccountDefaults": "true"})),
        ("enforceSignerVisibility", json!("true")),
    ] {
        let mut body = definition();
        body[field] = value;
        let got = post(&e, &token, &body).await;
        assert_eq!(got.0, StatusCode::BAD_REQUEST, "{field}: {}", got.1);
        assert_eq!(error_code(&got.1), REFUSED, "{field}: {}", got.1);
        assert!(
            got.1["message"].as_str().unwrap().contains(field),
            "{}",
            got.1
        );
    }
    // A template is never sent.
    let mut sent = definition();
    sent["status"] = json!("sent");
    assert_eq!(error_code(&post(&e, &token, &sent).await.1), BAD);
}

async fn template_is_not_an_envelope() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, &definition()).await;
    // A template's ID names no envelope.
    let path = account_path(e.a.id, &format!("/envelopes/{id}"));
    let (status, _, body) = e
        .call(
            "Envelopes_GetEnvelope",
            Method::GET,
            &path,
            Some(&token),
            None,
        )
        .await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert_eq!(error_code(&body), "ENVELOPE_DOES_NOT_EXIST", "{body}");
    // An envelope's ID names no template.
    let envelope = e
        .create_envelope(&token, &json!({"emailSubject": "x"}))
        .await;
    assert_missing(&get(&e, &token, &envelope.to_string(), "").await);
    // Nor does a value that is no GUID, or one nobody created.
    assert_missing(&get(&e, &token, "not-a-guid", "").await);
    assert_missing(&get(&e, &token, &EnvelopeId::new().to_string(), "").await);
}

async fn others_do_not_see_it() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, &definition()).await.to_string();
    let other = e.other_sender().await;
    assert_missing(&get(&e, &other, &id, "").await);
    let admin = e.token_a(&e.admin_a).await;
    let (status, got) = get(&e, &admin, &id, "").await;
    assert_eq!(status, StatusCode::OK, "{got}");
    // Another account sees nothing either, by its own path.
    let path = account_path(e.b.id, &format!("/templates/{id}"));
    let (status, _, _) = e
        .call(
            "Templates_GetTemplate",
            Method::GET,
            &path,
            Some(&admin),
            None,
        )
        .await;
    assert_ne!(status, StatusCode::OK);
}

async fn rename_before_retry() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template = create(&e, &token, &definition()).await;
    let id = template.to_string();
    use std::sync::atomic::Ordering;
    // The description forces a write even though the name initially matches.
    let change = json!({"name":"NDA","description":"Updated"});
    e.faults.lose_updates.store(1, Ordering::SeqCst);
    e.faults.pause_retry.store(true, Ordering::SeqCst);
    let ((status, answer), ()) = tokio::join!(put(&e, &token, &id, &change), async {
        e.faults.reached.notified().await;
        let (status, answer) = put(&e, &token, &id, &json!({"name":"Concurrent"})).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        e.faults.release.notify_one();
    });
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(get(&e, &token, &id, "").await.1["name"], "NDA");
    assert_eq!(
        audited(&e, template).await.last().unwrap(),
        &("update".into(), Some("name,description".into()))
    );
}

async fn changed_by_put() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template_id = create(&e, &token, &definition()).await;
    let id = template_id.to_string();
    let (_, before) = get(&e, &token, &id, "").await;
    e.clock.advance(time::Duration::minutes(5));
    let change = json!({
        "name": "NDA v2",
        "description": "Our new NDA",
        "emailSubject": "Please sign this",
        "emailBlurb": "Thanks",
        "envelopeIdStamping": "true",
        "status": "created",
    });
    let (status, answer) = put(&e, &token, &id, &change).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["envelopeId"], id.as_str());
    let (status, after) = get(&e, &token, &id, "").await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after["name"], "NDA v2");
    assert_eq!(after["description"], "Our new NDA");
    assert_eq!(after["emailSubject"], "Please sign this");
    assert_eq!(after["emailBlurb"], "Thanks");
    assert_eq!(after["envelopeIdStamping"], "true");
    assert_ne!(after["lastModified"], before["lastModified"], "{after}");
    assert_eq!(after["created"], before["created"]);
    let updates: Vec<_> = audited(&e, template_id)
        .await
        .into_iter()
        .filter(|(action, _)| action == "update")
        .collect();
    assert_eq!(
        updates,
        [(
            "update".to_owned(),
            Some("name,description,emailSubject,emailBlurb,envelopeIdStamping".to_owned())
        )]
    );
    // The same values again change nothing, and audit nothing.
    let events = audited(&e, template_id).await.len();
    e.clock.advance(time::Duration::minutes(5));
    let (status, answer) = put(&e, &token, &id, &change).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(audited(&e, template_id).await.len(), events);
    let (_, again) = get(&e, &token, &id, "").await;
    assert_eq!(again["lastModified"], after["lastModified"]);
    // An admin of the account changes it too, and nothing is prepared.
    let admin = e.token_a(&e.admin_a).await;
    let (status, answer) = put(&e, &admin, &id, &json!({"name": "NDA v3"})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(get(&e, &token, &id, "").await.1["name"], "NDA v3");
    assert_eq!(e.due_prepare_jobs().await, 0);
    let mut tx = e.store.begin().await.unwrap();
    let own = tx
        .template_row(
            e.a.id,
            &e.admin_viewer(),
            template_id,
            EnvelopeKind::Template,
        )
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(own.changed_by, e.admin_a.id);
    // In the recycle bin it can't be changed, as a draft can't (D-0212).
    to_bin(&e, template_id).await;
    let got = put(&e, &token, &id, &json!({"name": "NDA v4"})).await;
    assert_eq!(error_code(&got.1), "ENVELOPE_INVALID_STATUS", "{}", got.1);
    assert_eq!(get(&e, &token, &id, "").await.1["name"], "NDA v3");
}

async fn put_refuses_by_name() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, &definition()).await.to_string();
    for (field, value) in [
        ("purgeState", json!("documents_queued")),
        ("shared", json!("true")),
        ("recipients", json!({"signers": []})),
        ("documents", json!([])),
        ("customFields", json!({})),
        ("notification", json!({"useAccountDefaults": "true"})),
        ("enforceSignerVisibility", json!("true")),
    ] {
        let got = put(&e, &token, &id, &json!({"name": "changed", field: value})).await;
        assert_eq!(got.0, StatusCode::BAD_REQUEST, "{field}: {}", got.1);
        assert_eq!(error_code(&got.1), REFUSED, "{field}: {}", got.1);
        assert!(
            got.1["message"].as_str().unwrap().contains(field),
            "{}",
            got.1
        );
    }
    let sent = put(&e, &token, &id, &json!({"status": "sent"})).await;
    assert_eq!(error_code(&sent.1), BAD, "{}", sent.1);
    let long = put(&e, &token, &id, &json!({"emailBlurb": "x".repeat(10_001)})).await;
    assert_eq!(error_code(&long.1), BAD, "{}", long.1);
    // Nothing of it was written.
    assert_eq!(get(&e, &token, &id, "").await.1["name"], "NDA");
}

async fn put_needs_a_template() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, &definition()).await.to_string();
    let body = json!({"name": "x"});
    let other = e.other_sender().await;
    assert_missing(&put(&e, &other, &id, &body).await);
    let envelope = e
        .create_envelope(&token, &json!({"emailSubject": "x"}))
        .await;
    assert_missing(&put(&e, &token, &envelope.to_string(), &body).await);
    assert_missing(&put(&e, &token, "not-a-guid", &body).await);
    assert_missing(&put(&e, &token, &EnvelopeId::new().to_string(), &body).await);
    // Nor is a template changed by the envelope operation.
    let path = account_path(e.a.id, &format!("/envelopes/{id}"));
    let (_, _, answer) = e
        .call(
            "Envelopes_PutEnvelope",
            Method::PUT,
            &path,
            Some(&token),
            Some(&json!({"emailSubject": "x"})),
        )
        .await;
    assert_eq!(error_code(&answer), "ENVELOPE_DOES_NOT_EXIST", "{answer}");
    assert_eq!(get(&e, &token, &id, "").await.1["name"], "NDA");
}

async fn list(e: &Env, token: &str, query: &str) -> (StatusCode, Value) {
    let path = account_path(e.a.id, &format!("/templates{query}"));
    let (status, _, body) = e
        .call(
            "Templates_GetTemplates",
            Method::GET,
            &path,
            Some(token),
            None,
        )
        .await;
    (status, body)
}

fn listed_names(answer: &Value) -> Vec<String> {
    answer["envelopeTemplates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

/// `PUT /folders/{folder}` with these `envelopeIds`, by account A's path.
async fn move_to(e: &Env, token: &str, folder: &str, ids: &[EnvelopeId]) -> (StatusCode, Value) {
    let path = account_path(e.a.id, &format!("/folders/{folder}"));
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    let body = json!({ "envelopeIds": ids });
    let (status, _, body) = e
        .call(
            "Folders_PutFolderById",
            Method::PUT,
            &path,
            Some(token),
            Some(&body),
        )
        .await;
    (status, body)
}

/// Puts the template in the recycle bin by the folder move (D-0212), as an
/// admin of account A.
async fn to_bin(e: &Env, id: EnvelopeId) {
    let admin = e.token_a(&e.admin_a).await;
    let (status, body) = move_to(e, &admin, "recyclebin", &[id]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// The template's stored row, as an admin of account A sees it.
async fn template_row(e: &Env, id: EnvelopeId) -> signxline_store::EnvelopeRow {
    let viewer = e.admin_viewer();
    let mut tx = e.store.begin().await.unwrap();
    let row = tx
        .get_envelope(e.a.id, id, &viewer, EnvelopeKind::Template)
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    row
}

async fn listed() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut ids = Vec::new();
    for name in ["Beta NDA", "alpha nda", "Gamma", "Old NDA"] {
        let mut body = definition();
        body["name"] = json!(name);
        ids.push(create(&e, &token, &body).await);
        e.clock.advance(time::Duration::minutes(1));
    }
    to_bin(&e, ids[3]).await;
    // An envelope is not a template, and another member's template is not
    // listed for the sender.
    let draft = json!({"status": "created", "emailSubject": "x"});
    let path = account_path(e.a.id, "/envelopes");
    let (status, _, _) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &path,
            Some(&token),
            Some(&draft),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let other = e.other_sender().await;
    let mut body = definition();
    body["name"] = json!("Theirs");
    create(&e, &other, &body).await;

    let (status, answer) = list(&e, &token, "").await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(listed_names(&answer), ["Beta NDA", "Gamma", "alpha nda"]);
    assert_eq!(answer["resultSetSize"], "3");
    assert_eq!(answer["totalSetSize"], "3");
    assert_eq!(answer["startPosition"], "0");
    assert_eq!(answer["endPosition"], "2");
    let first = &answer["envelopeTemplates"][0];
    assert_eq!(first["templateId"], ids[0].to_string());
    assert_eq!(first["uri"], format!("/templates/{}", ids[0]));
    assert_eq!(first["shared"], "false");
    assert!(first.get("recipients").is_none(), "{first}");
    assert!(first.get("documents").is_none(), "{first}");
    assert!(first.get("customFields").is_none(), "{first}");

    // include, order, search, paging and the bin.
    let (_, answer) = list(&e, &token, "?include=recipients,documents,custom_fields").await;
    let first = &answer["envelopeTemplates"][0];
    assert_eq!(
        first["recipients"]["signers"][0]["roleName"], "signer",
        "{first}"
    );
    assert_eq!(first["documents"][0]["documentId"], "1", "{first}");
    assert_eq!(
        first["customFields"]["textCustomFields"][0]["name"], "A",
        "{first}"
    );
    let (_, answer) = list(&e, &token, "?order_by=modified&order=desc").await;
    assert_eq!(listed_names(&answer), ["Gamma", "alpha nda", "Beta NDA"]);
    let (_, answer) = list(&e, &token, "?order_by=NAME&order=DESC").await;
    assert_eq!(listed_names(&answer), ["alpha nda", "Gamma", "Beta NDA"]);
    let (_, answer) = list(&e, &token, "?search_text=nDa").await;
    assert_eq!(listed_names(&answer), ["Beta NDA", "alpha nda"]);
    assert_eq!(answer["totalSetSize"], "2");
    let (_, answer) = list(&e, &token, "?search_text=").await;
    assert_eq!(answer["totalSetSize"], "3");
    let (_, answer) = list(&e, &token, "?start_position=1&count=1").await;
    assert_eq!(listed_names(&answer), ["Gamma"]);
    assert_eq!(answer["startPosition"], "1");
    assert_eq!(answer["endPosition"], "1");
    assert_eq!(answer["totalSetSize"], "3");
    let (_, answer) = list(&e, &token, "?start_position=9").await;
    assert_eq!(answer["envelopeTemplates"], json!([]));
    assert_eq!(answer["resultSetSize"], "0");
    for bin in ["recylebin", "recyclebin", "templates,RecycleBin"] {
        let (_, answer) = list(&e, &token, &format!("?folder_types={bin}")).await;
        assert_eq!(listed_names(&answer), ["Old NDA"], "{bin}");
        assert!(answer["envelopeTemplates"][0]["deletedDateTime"].is_string());
    }
    let (_, answer) = list(&e, &token, "?folder_types=templates&shared_by_me=true").await;
    assert_eq!(answer["totalSetSize"], "3");
    // An admin sees the account's; the other member only theirs.
    let admin = e.token_a(&e.admin_a).await;
    let (_, answer) = list(&e, &admin, "").await;
    assert_eq!(answer["totalSetSize"], "4");
    let (_, answer) = list(&e, &other, "").await;
    assert_eq!(listed_names(&answer), ["Theirs"]);
    // Using a template moves it up the `used` order; never used come last.
    let mut tx = e.store.begin().await.unwrap();
    let at = time::OffsetDateTime::now_utc();
    for (id, at) in [(ids[2], at), (ids[1], at + time::Duration::seconds(1))] {
        assert!(
            tx.use_template(e.a.id, &e.admin_viewer(), id, EnvelopeKind::Template, at)
                .await
                .unwrap()
        );
    }
    tx.commit().await.unwrap();
    let (_, answer) = list(&e, &token, "?order_by=used&order=desc").await;
    assert_eq!(listed_names(&answer), ["alpha nda", "Gamma", "Beta NDA"]);
    assert!(answer["envelopeTemplates"][0]["lastUsed"].is_string());
    let (_, answer) = list(&e, &token, "?order_by=used").await;
    assert_eq!(listed_names(&answer), ["Gamma", "alpha nda", "Beta NDA"]);
}

async fn list_refuses_bad_values() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let long = "a".repeat(49);
    let fine = "é".repeat(48);
    for query in [
        format!("?search_text={long}"),
        "?order=up".to_owned(),
        "?order_by=sender".to_owned(),
        "?count=-1".to_owned(),
        "?count=%2B1".to_owned(),
        "?start_position=x".to_owned(),
        "?count=1&count=2".to_owned(),
    ] {
        let (status, answer) = list(&e, &token, &query).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {answer}");
        assert_eq!(error_code(&answer), BAD, "{query}");
    }
    let (status, answer) = list(&e, &token, &format!("?search_text={fine}")).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    // A count above the largest is read as the largest.
    let (status, _) = list(&e, &token, "?count=999999").await;
    assert_eq!(status, StatusCode::OK);
}

// ------------------------------------------------------------ recipients

/// Calls a template recipient operation on `/templates/{id}{rest}`.
async fn recipients_call(
    e: &Env,
    token: &str,
    (op, method): (&str, Method),
    id: &str,
    rest: &str,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let path = account_path(e.a.id, &format!("/templates/{id}{rest}"));
    let (status, _, body) = e.call(op, method, &path, Some(token), body).await;
    (status, body)
}

const GET_RECIPIENTS: (&str, Method) = ("Recipients_GetTemplateRecipients", Method::GET);
const POST_RECIPIENTS: (&str, Method) = ("Recipients_PostTemplateRecipients", Method::POST);
const PUT_RECIPIENTS: (&str, Method) = ("Recipients_PutTemplateRecipients", Method::PUT);
const DELETE_RECIPIENTS: (&str, Method) = ("Recipients_DeleteTemplateRecipients", Method::DELETE);
const DELETE_RECIPIENT: (&str, Method) = ("Recipients_DeleteTemplateRecipient", Method::DELETE);

/// The stored recipients of the template: ID, role and `templateRequired`.
async fn stored_roles(e: &Env, id: EnvelopeId) -> Vec<(u32, Option<String>, Option<bool>)> {
    let mut tx = e.store.begin().await.unwrap();
    let rows = tx
        .recipients(e.a.id, &e.admin_viewer(), id, EnvelopeKind::Template)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let mut out: Vec<_> = rows
        .into_iter()
        .map(|r| (r.recipient_id, r.role_name, r.template_required))
        .collect();
    out.sort();
    out
}

fn role(id: u32, name: &str, required: Option<bool>) -> (u32, Option<String>, Option<bool>) {
    (id, Some(name.to_owned()), required)
}

async fn recipients_changed() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template_id = create(&e, &token, &definition()).await;
    let id = template_id.to_string();

    let (status, got) = recipients_call(&e, &token, GET_RECIPIENTS, &id, "/recipients", None).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["recipientCount"], "2", "{got}");
    assert_eq!(got["signers"][0]["roleName"], "signer", "{got}");
    assert_eq!(got["carbonCopies"][0]["roleName"], "cc", "{got}");
    let (_, with_tabs) = recipients_call(
        &e,
        &token,
        GET_RECIPIENTS,
        &id,
        "/recipients?include_tabs=true",
        None,
    )
    .await;
    assert!(
        with_tabs["signers"][0]["tabs"]["signHereTabs"].is_array(),
        "{with_tabs}"
    );

    // A new role needs no name nor email; a role taken byte for byte, or
    // none, fails its item only. "Signer" differs from "signer".
    let add = json!({"signers": [
        {"recipientId": "3", "roleName": "witness", "templateRequired": "false"},
        {"recipientId": "4", "roleName": "signer"},
        {"recipientId": "5", "name": "No Role", "email": "n@example.com"},
        {"recipientId": "6", "roleName": "Signer"},
    ]});
    let before = get(&e, &token, &id, "").await.1["lastModified"].clone();
    e.clock.advance(time::Duration::minutes(5));
    let (status, added) =
        recipients_call(&e, &token, POST_RECIPIENTS, &id, "/recipients", Some(&add)).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    // Any change of a template is a change of its own (spec §4).
    let after = get(&e, &token, &id, "").await.1["lastModified"].clone();
    assert_ne!(after, before, "{after}");
    let signers = added["signers"].as_array().unwrap();
    assert_eq!(signers[0]["roleName"], "witness", "{added}");
    assert_eq!(signers[1]["errorDetails"]["errorCode"], BAD, "{added}");
    assert_eq!(signers[2]["errorDetails"]["errorCode"], BAD, "{added}");
    assert_eq!(signers[3]["roleName"], "Signer", "{added}");
    assert_eq!(
        stored_roles(&e, template_id).await,
        vec![
            role(1, "signer", Some(true)),
            role(2, "cc", None),
            role(3, "witness", Some(false)),
            role(6, "Signer", None),
        ]
    );

    // A change may not take another's role nor clear its own; a free role
    // and templateRequired change.
    let change = json!({
        "signers": [
            {"recipientId": "3", "roleName": "signer"},
            {"recipientId": "6", "roleName": " "},
            {"recipientId": "1", "templateRequired": "false"},
        ],
        "carbonCopies": [{"recipientId": "2", "roleName": "copy"}],
    });
    let (status, summary) = recipients_call(
        &e,
        &token,
        PUT_RECIPIENTS,
        &id,
        "/recipients",
        Some(&change),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    let results = summary["recipientUpdateResults"].as_array().unwrap();
    assert_eq!(results[0]["errorDetails"]["errorCode"], BAD, "{summary}");
    assert_eq!(results[1]["errorDetails"]["errorCode"], BAD, "{summary}");
    assert!(results[2]["errorDetails"].is_null(), "{summary}");
    assert!(results[3]["errorDetails"].is_null(), "{summary}");
    // Two roles may swap through a free name within one request.
    let swap = json!({"signers": [
        {"recipientId": "3", "roleName": "spare"},
        {"recipientId": "6", "roleName": "witness"},
    ]});
    let (status, summary) =
        recipients_call(&e, &token, PUT_RECIPIENTS, &id, "/recipients", Some(&swap)).await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert!(
        summary["recipientUpdateResults"][1]["errorDetails"].is_null(),
        "{summary}"
    );
    assert_eq!(
        stored_roles(&e, template_id).await,
        vec![
            role(1, "signer", Some(false)),
            role(2, "copy", None),
            role(3, "spare", Some(false)),
            role(6, "witness", None),
        ]
    );

    // Removed by the path, then by the body.
    let (status, got) =
        recipients_call(&e, &token, DELETE_RECIPIENT, &id, "/recipients/6", None).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let gone = json!({"signers": [{"recipientId": "3"}], "carbonCopies": [{"recipientId": "2"}]});
    let (status, got) = recipients_call(
        &e,
        &token,
        DELETE_RECIPIENTS,
        &id,
        "/recipients",
        Some(&gone),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(
        stored_roles(&e, template_id).await,
        vec![role(1, "signer", Some(false))]
    );
    // Each write was audited on the template.
    let actions: Vec<String> = audited(&e, template_id)
        .await
        .into_iter()
        .map(|a| a.0)
        .collect();
    assert!(actions.len() > 1, "{actions:?}");
}

async fn recipients_need_a_template() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template_id = create(&e, &token, &definition()).await;
    let id = template_id.to_string();
    let add = json!({"signers": [{"recipientId": "3", "roleName": "witness"}]});

    // An envelope's ID, a value that is no GUID, and another member's template.
    let envelope = e
        .create_envelope(&token, &json!({"emailSubject": "x"}))
        .await;
    let other = e.other_sender().await;
    for (who, target) in [
        (&token, envelope.to_string()),
        (&token, "not-a-guid".to_owned()),
        (&other, id.clone()),
    ] {
        assert_missing(
            &recipients_call(&e, who, GET_RECIPIENTS, &target, "/recipients", None).await,
        );
        assert_missing(
            &recipients_call(&e, who, POST_RECIPIENTS, &target, "/recipients", Some(&add)).await,
        );
        assert_missing(
            &recipients_call(&e, who, DELETE_RECIPIENT, &target, "/recipients/1", None).await,
        );
    }
    // A template's ID names no envelope.
    let path = account_path(e.a.id, &format!("/envelopes/{id}/recipients"));
    let (_, _, body) = e
        .call(
            "Recipients_GetRecipients",
            Method::GET,
            &path,
            Some(&token),
            None,
        )
        .await;
    assert_eq!(error_code(&body), "ENVELOPE_DOES_NOT_EXIST", "{body}");

    // A template in the recycle bin keeps its recipients.
    to_bin(&e, template_id).await;
    let (status, got) =
        recipients_call(&e, &token, POST_RECIPIENTS, &id, "/recipients", Some(&add)).await;
    assert_ne!(status.as_u16() / 100, 2, "{got}");
    assert_eq!(error_code(&got), "ENVELOPE_INVALID_STATUS", "{got}");
    assert_eq!(stored_roles(&e, template_id).await.len(), 2);
}

const GET_TABS: (&str, Method) = ("Recipients_GetTemplateRecipientTabs", Method::GET);
const POST_TABS: (&str, Method) = ("Recipients_PostTemplateRecipientTabs", Method::POST);
const PUT_TABS: (&str, Method) = ("Recipients_PutTemplateRecipientTabs", Method::PUT);
const DELETE_TABS: (&str, Method) = ("Recipients_DeleteTemplateRecipientTabs", Method::DELETE);
const DOCUMENT_TABS: (&str, Method) = ("Tabs_GetTemplateDocumentTabs", Method::GET);

async fn tabs_changed() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template_id = create(&e, &token, &definition()).await;
    let id = template_id.to_string();

    let (status, got) =
        recipients_call(&e, &token, GET_TABS, &id, "/recipients/1/tabs", None).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(
        got["signHereTabs"].as_array().map(Vec::len),
        Some(1),
        "{got}"
    );

    // Added as on a draft, each item on its own.
    let add = json!({"textTabs": [
        {"documentId": "1", "pageNumber": "1", "xPosition": "200", "yPosition": "200",
         "tabLabel": "company"},
        {"documentId": "9", "pageNumber": "1", "xPosition": "200", "yPosition": "300"},
    ]});
    let (status, added) =
        recipients_call(&e, &token, POST_TABS, &id, "/recipients/1/tabs", Some(&add)).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    let text_id = added["textTabs"][0]["tabId"]
        .as_str()
        .expect("a tabId")
        .to_owned();
    assert!(added["textTabs"][0]["errorDetails"].is_null(), "{added}");
    assert!(added["textTabs"][1]["errorDetails"].is_object(), "{added}");

    // Changed.
    let change = json!({"textTabs": [{"tabId": text_id, "tabLabel": "employer"}]});
    let (status, changed) = recipients_call(
        &e,
        &token,
        PUT_TABS,
        &id,
        "/recipients/1/tabs",
        Some(&change),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    let (_, got) = recipients_call(&e, &token, GET_TABS, &id, "/recipients/1/tabs", None).await;
    assert_eq!(got["textTabs"][0]["tabLabel"], "employer", "{got}");

    // Read by document, with page_numbers; an unknown document is refused.
    let (status, got) =
        recipients_call(&e, &token, DOCUMENT_TABS, &id, "/documents/1/tabs", None).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(
        got["signHereTabs"].as_array().map(Vec::len),
        Some(1),
        "{got}"
    );
    assert_eq!(got["textTabs"].as_array().map(Vec::len), Some(1), "{got}");
    let (_, got) = recipients_call(
        &e,
        &token,
        DOCUMENT_TABS,
        &id,
        "/documents/1/tabs?page_numbers=2",
        None,
    )
    .await;
    assert!(
        got.get("textTabs")
            .is_none_or(|t| t.as_array().is_some_and(Vec::is_empty)),
        "{got}"
    );
    let (status, got) =
        recipients_call(&e, &token, DOCUMENT_TABS, &id, "/documents/9/tabs", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{got}");
    assert_eq!(error_code(&got), "DOCUMENT_DOES_NOT_EXIST", "{got}");

    // A carbon copy holds no tabs.
    let (status, got) =
        recipients_call(&e, &token, POST_TABS, &id, "/recipients/2/tabs", Some(&add)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{got}");
    assert_eq!(error_code(&got), BAD, "{got}");

    // Removed.
    let gone = json!({"textTabs": [{"tabId": text_id}]});
    let (status, got) = recipients_call(
        &e,
        &token,
        DELETE_TABS,
        &id,
        "/recipients/1/tabs",
        Some(&gone),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let (_, got) = recipients_call(&e, &token, GET_TABS, &id, "/recipients/1/tabs", None).await;
    assert!(
        got.get("textTabs")
            .is_none_or(|t| t.as_array().is_some_and(Vec::is_empty)),
        "{got}"
    );

    let actions: Vec<String> = audited(&e, template_id)
        .await
        .into_iter()
        .map(|a| a.0)
        .collect();
    for action in ["add_tabs", "update_tabs", "delete_tabs"] {
        assert!(actions.iter().any(|a| a == action), "{action}: {actions:?}");
    }
}

async fn tabs_need_a_template() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template_id = create(&e, &token, &definition()).await;
    let id = template_id.to_string();
    let add = json!({"textTabs": [
        {"documentId": "1", "pageNumber": "1", "xPosition": "200", "yPosition": "200"},
    ]});

    // An envelope's ID, a value that is no GUID, and another member's template.
    let envelope = e
        .create_envelope(&token, &json!({"emailSubject": "x"}))
        .await;
    let other = e.other_sender().await;
    for (who, target) in [
        (&token, envelope.to_string()),
        (&token, "not-a-guid".to_owned()),
        (&other, id.clone()),
    ] {
        let tabs = "/recipients/1/tabs";
        assert_missing(&recipients_call(&e, who, GET_TABS, &target, tabs, None).await);
        assert_missing(&recipients_call(&e, who, POST_TABS, &target, tabs, Some(&add)).await);
        assert_missing(&recipients_call(&e, who, PUT_TABS, &target, tabs, Some(&add)).await);
        assert_missing(&recipients_call(&e, who, DELETE_TABS, &target, tabs, Some(&add)).await);
        let docs = "/documents/1/tabs";
        assert_missing(&recipients_call(&e, who, DOCUMENT_TABS, &target, docs, None).await);
    }
    // A template's ID names no envelope.
    let path = account_path(e.a.id, &format!("/envelopes/{id}/recipients/1/tabs"));
    let (_, _, body) = e
        .call(
            "Recipients_PostRecipientTabs",
            Method::POST,
            &path,
            Some(&token),
            Some(&add),
        )
        .await;
    assert_eq!(error_code(&body), "ENVELOPE_DOES_NOT_EXIST", "{body}");

    // A template in the recycle bin keeps its tabs.
    to_bin(&e, template_id).await;
    let (status, got) =
        recipients_call(&e, &token, POST_TABS, &id, "/recipients/1/tabs", Some(&add)).await;
    assert_ne!(status.as_u16() / 100, 2, "{got}");
    assert_eq!(error_code(&got), "ENVELOPE_INVALID_STATUS", "{got}");
    let (_, got) = recipients_call(&e, &token, GET_TABS, &id, "/recipients/1/tabs", None).await;
    assert!(
        got.get("textTabs")
            .is_none_or(|t| t.as_array().is_some_and(Vec::is_empty)),
        "{got}"
    );
}

// --------------------------------------------------------- custom fields

const GET_FIELDS: (&str, Method) = ("CustomFields_GetTemplateCustomFields", Method::GET);
const POST_FIELDS: (&str, Method) = ("CustomFields_PostTemplateCustomFields", Method::POST);
const PUT_FIELDS: (&str, Method) = ("CustomFields_PutTemplateCustomFields", Method::PUT);
const DELETE_FIELDS: (&str, Method) = ("CustomFields_DeleteTemplateCustomFields", Method::DELETE);

/// The names and values of the template's text custom fields, as read back.
async fn text_fields(e: &Env, token: &str, id: &str) -> Vec<(String, String)> {
    let (status, got) = recipients_call(e, token, GET_FIELDS, id, "/custom_fields", None).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    got["textCustomFields"]
        .as_array()
        .expect("textCustomFields")
        .iter()
        .map(|f| {
            let name = f["name"].as_str().expect("a name").to_owned();
            (name, f["value"].as_str().expect("a value").to_owned())
        })
        .collect()
}

fn field(name: &str, value: &str) -> (String, String) {
    (name.to_owned(), value.to_owned())
}

async fn custom_fields_changed() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template_id = create(&e, &token, &definition()).await;
    let id = template_id.to_string();
    let fields = "/custom_fields";
    assert_eq!(text_fields(&e, &token, &id).await, vec![field("A", "a")]);

    // Added as on a draft, each item on its own: a name taken is refused.
    let add = json!({"textCustomFields": [{"name": "B", "value": "b"}, {"name": "A"}]});
    let (status, added) = recipients_call(&e, &token, POST_FIELDS, &id, fields, Some(&add)).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    assert!(
        added["textCustomFields"][0]["errorDetails"].is_null(),
        "{added}"
    );
    assert!(
        added["textCustomFields"][1]["errorDetails"].is_object(),
        "{added}"
    );
    let b_id = added["textCustomFields"][0]["fieldId"]
        .as_str()
        .expect("a fieldId")
        .to_owned();

    // Changed.
    let change = json!({"textCustomFields": [{"fieldId": "5", "value": "new"}]});
    let (status, got) = recipients_call(&e, &token, PUT_FIELDS, &id, fields, Some(&change)).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(
        text_fields(&e, &token, &id).await,
        vec![field("A", "new"), field("B", "b")]
    );

    // Removed.
    let gone = json!({"textCustomFields": [{"fieldId": b_id}]});
    let (status, got) = recipients_call(&e, &token, DELETE_FIELDS, &id, fields, Some(&gone)).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(text_fields(&e, &token, &id).await, vec![field("A", "new")]);

    // Read with the template too.
    let (_, got) = get(&e, &token, &id, "").await;
    assert_eq!(
        got["customFields"]["textCustomFields"][0]["value"], "new",
        "{got}"
    );

    let actions: Vec<String> = audited(&e, template_id)
        .await
        .into_iter()
        .map(|a| a.0)
        .collect();
    for action in [
        "add_custom_field",
        "update_custom_field",
        "delete_custom_field",
    ] {
        assert!(actions.iter().any(|a| a == action), "{action}: {actions:?}");
    }
}

async fn custom_fields_need_a_template() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template_id = create(&e, &token, &definition()).await;
    let id = template_id.to_string();
    let add = json!({"textCustomFields": [{"name": "B"}]});
    let fields = "/custom_fields";

    // An envelope's ID, a value that is no GUID, and another member's template.
    let envelope = e
        .create_envelope(&token, &json!({"emailSubject": "x"}))
        .await;
    let other = e.other_sender().await;
    for (who, target) in [
        (&token, envelope.to_string()),
        (&token, "not-a-guid".to_owned()),
        (&other, id.clone()),
    ] {
        assert_missing(&recipients_call(&e, who, GET_FIELDS, &target, fields, None).await);
        assert_missing(&recipients_call(&e, who, POST_FIELDS, &target, fields, Some(&add)).await);
        assert_missing(&recipients_call(&e, who, PUT_FIELDS, &target, fields, Some(&add)).await);
        assert_missing(&recipients_call(&e, who, DELETE_FIELDS, &target, fields, Some(&add)).await);
    }
    // A template's ID names no envelope.
    let path = account_path(e.a.id, &format!("/envelopes/{id}/custom_fields"));
    let (_, _, body) = e
        .call(
            "CustomFields_PostCustomFields",
            Method::POST,
            &path,
            Some(&token),
            Some(&add),
        )
        .await;
    assert_eq!(error_code(&body), "ENVELOPE_DOES_NOT_EXIST", "{body}");

    // A template in the recycle bin keeps its fields.
    to_bin(&e, template_id).await;
    let (status, got) = recipients_call(&e, &token, POST_FIELDS, &id, fields, Some(&add)).await;
    assert_ne!(status.as_u16() / 100, 2, "{got}");
    assert_eq!(error_code(&got), "ENVELOPE_INVALID_STATUS", "{got}");
    assert_eq!(text_fields(&e, &token, &id).await, vec![field("A", "a")]);
}

// -------------------------------------------------------------- documents

const GET_DOCUMENTS: (&str, Method) = ("Documents_GetTemplateDocuments", Method::GET);
const PUT_DOCUMENTS: (&str, Method) = ("Documents_PutTemplateDocuments", Method::PUT);
const DELETE_DOCUMENTS: (&str, Method) = ("Documents_DeleteTemplateDocuments", Method::DELETE);
const GET_DOCUMENT: (&str, Method) = ("Documents_GetTemplateDocument", Method::GET);
const PUT_DOCUMENT: (&str, Method) = ("Documents_PutTemplateDocument", Method::PUT);

/// The IDs of the template's documents, as `Documents_GetTemplateDocuments`
/// lists them, after checking their `uri`s and that no pages are given.
async fn document_ids(e: &Env, token: &str, id: &str) -> Vec<String> {
    let (status, got) = recipients_call(e, token, GET_DOCUMENTS, id, "/documents", None).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["templateId"], id, "{got}");
    let docs = got["templateDocuments"].as_array().expect("a list");
    docs.iter()
        .map(|doc| {
            let n = doc["documentId"].as_str().expect("an ID").to_owned();
            assert_eq!(
                doc["uri"],
                format!("/templates/{id}/documents/{n}"),
                "{got}"
            );
            assert!(doc["pages"].is_null(), "a template has no pages: {got}");
            n
        })
        .collect()
}

/// The content of the template's document `n`.
async fn content(e: &Env, token: &str, id: &str, n: u32) -> (StatusCode, Vec<u8>) {
    let path = account_path(e.a.id, &format!("/templates/{id}/documents/{n}"));
    let (status, _, bytes) = e
        .send_bytes(REST_HOST, Method::GET, &path, Some(token), None)
        .await;
    (status, bytes)
}

async fn documents_changed() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template_id = create(&e, &token, &definition()).await;
    let id = template_id.to_string();
    assert_eq!(document_ids(&e, &token, &id).await, vec!["1"]);
    assert_eq!(
        content(&e, &token, &id, 1).await,
        (StatusCode::OK, pdf(100))
    );

    // Only a document by itself: the others need a prepared envelope.
    for name in ["combined", "archive", "certificate"] {
        let rest = format!("/documents/{name}");
        let (_, got) = recipients_call(&e, &token, GET_DOCUMENT, &id, &rest, None).await;
        assert_eq!(error_code(&got), REFUSED, "{name}: {got}");
    }

    // Added as on a draft, each item on its own.
    let add = json!({"documents": [inline_doc(2, &pdf(200)), {"name": "x.pdf"}]});
    let (status, got) =
        recipients_call(&e, &token, PUT_DOCUMENTS, &id, "/documents", Some(&add)).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["templateId"], id.as_str(), "{got}");
    assert_eq!(got["templateDocuments"][0]["documentId"], "2", "{got}");
    assert_eq!(
        got["templateDocuments"][0]["uri"],
        format!("/templates/{id}/documents/2"),
        "{got}"
    );
    assert!(
        got["templateDocuments"][1]["errorDetails"].is_object(),
        "{got}"
    );

    // One document of the path, as a definition: it must be that one alone.
    let one = json!({"documents": [inline_doc(3, &pdf(150))]});
    let (status, got) =
        recipients_call(&e, &token, PUT_DOCUMENT, &id, "/documents/3", Some(&one)).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["documentId"], "3", "{got}");
    assert_eq!(got["uri"], format!("/templates/{id}/documents/3"), "{got}");
    for wrong in [
        json!({"documents": [inline_doc(4, &pdf(150))]}),
        json!({"documents": [inline_doc(3, &pdf(150)), inline_doc(4, &pdf(150))]}),
        json!({"documents": []}),
    ] {
        let (status, got) =
            recipients_call(&e, &token, PUT_DOCUMENT, &id, "/documents/3", Some(&wrong)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong}: {got}");
        assert_eq!(error_code(&got), BAD, "{wrong}: {got}");
    }
    assert_eq!(
        content(&e, &token, &id, 3).await,
        (StatusCode::OK, pdf(150))
    );

    // Or as the content itself.
    let path = account_path(e.a.id, &format!("/templates/{id}/documents/4"));
    let (status, _, got) = e
        .call_bytes(
            PUT_DOCUMENT.0,
            Method::PUT,
            &path,
            Some(&token),
            Some(("application/pdf".to_owned(), pdf(120))),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(
        content(&e, &token, &id, 4).await,
        (StatusCode::OK, pdf(120))
    );

    // Deleted by ID.
    let gone = json!({"documents": [{"documentId": "2"}]});
    let (status, got) =
        recipients_call(&e, &token, DELETE_DOCUMENTS, &id, "/documents", Some(&gone)).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["templateDocuments"][0]["documentId"], "2", "{got}");
    assert_eq!(document_ids(&e, &token, &id).await, vec!["1", "3", "4"]);
    assert_eq!(content(&e, &token, &id, 2).await.0, StatusCode::BAD_REQUEST);

    let actions: Vec<String> = audited(&e, template_id)
        .await
        .into_iter()
        .map(|a| a.0)
        .collect();
    for action in ["add_document", "delete_document"] {
        assert!(actions.iter().any(|a| a == action), "{action}: {actions:?}");
    }
}

async fn documents_need_a_template() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template_id = create(&e, &token, &definition()).await;
    let id = template_id.to_string();
    let add = json!({"documents": [inline_doc(2, &pdf(200))]});
    let one = json!({"documents": [inline_doc(1, &pdf(200))]});
    let gone = json!({"documents": [{"documentId": "1"}]});

    // An envelope's ID, a value that is no GUID, and another member's template.
    let envelope = e
        .create_envelope(&token, &json!({"emailSubject": "x"}))
        .await;
    let other = e.other_sender().await;
    for (who, target) in [
        (&token, envelope.to_string()),
        (&token, "not-a-guid".to_owned()),
        (&other, id.clone()),
    ] {
        let docs = "/documents";
        let doc = "/documents/1";
        assert_missing(&recipients_call(&e, who, GET_DOCUMENTS, &target, docs, None).await);
        assert_missing(&recipients_call(&e, who, PUT_DOCUMENTS, &target, docs, Some(&add)).await);
        assert_missing(
            &recipients_call(&e, who, DELETE_DOCUMENTS, &target, docs, Some(&gone)).await,
        );
        assert_missing(&recipients_call(&e, who, GET_DOCUMENT, &target, doc, None).await);
        assert_missing(&recipients_call(&e, who, PUT_DOCUMENT, &target, doc, Some(&one)).await);
    }
    // A template's ID names no envelope.
    for (op, method, rest) in [
        ("Documents_GetDocuments", Method::GET, "/documents"),
        ("Documents_GetDocument", Method::GET, "/documents/1"),
    ] {
        let path = account_path(e.a.id, &format!("/envelopes/{id}{rest}"));
        let (_, _, body) = e.call(op, method, &path, Some(&token), None).await;
        assert_eq!(error_code(&body), "ENVELOPE_DOES_NOT_EXIST", "{op}: {body}");
    }
    let path = account_path(e.a.id, &format!("/envelopes/{id}/documents"));
    let (_, _, body) = e
        .call(
            "Documents_PutDocuments",
            Method::PUT,
            &path,
            Some(&token),
            Some(&add),
        )
        .await;
    assert_eq!(error_code(&body), "ENVELOPE_DOES_NOT_EXIST", "{body}");

    // A template in the recycle bin keeps its documents.
    to_bin(&e, template_id).await;
    let (status, got) =
        recipients_call(&e, &token, PUT_DOCUMENTS, &id, "/documents", Some(&add)).await;
    assert_ne!(status.as_u16() / 100, 2, "{got}");
    assert_eq!(error_code(&got), "ENVELOPE_INVALID_STATUS", "{got}");
    let (status, got) =
        recipients_call(&e, &token, DELETE_DOCUMENTS, &id, "/documents", Some(&gone)).await;
    assert_ne!(status.as_u16() / 100, 2, "{got}");
    assert_eq!(error_code(&got), "ENVELOPE_INVALID_STATUS", "{got}");
    assert_eq!(document_ids(&e, &token, &id).await, vec!["1"]);
}

// ----------------------------------------------------------------- pages

const GET_PAGES: (&str, Method) = ("Pages_GetTemplatePageImages", Method::GET);
const GET_PAGE: (&str, Method) = ("Pages_GetTemplatePageImage", Method::GET);

/// A template whose document 1 is a real PDF of two pages.
async fn two_page_template(e: &Env, token: &str) -> EnvelopeId {
    let mut body = definition();
    body["documents"] = json!([inline_doc(1, &pdf::two_pages())]);
    create(e, token, &body).await
}

/// The stored page list of the template's document 1, read as `kind`.
async fn stored_pages(e: &Env, id: EnvelopeId, kind: EnvelopeKind) -> usize {
    let mut tx = e.store.begin().await.unwrap();
    let pages = tx
        .pages(e.a.id, &e.admin_viewer(), id, 1, kind)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    pages.len()
}

async fn pages_rendered() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let template_id = two_page_template(&e, &token).await;
    let id = template_id.to_string();
    assert_eq!(
        stored_pages(&e, template_id, EnvelopeKind::Template).await,
        0
    );

    // A page as a PNG: the template is never prepared, so it is opened now.
    for page in ["1", "2"] {
        let rest = format!("/templates/{id}/documents/1/pages/{page}/page_image");
        let (status, headers, png) = e
            .send_bytes(
                REST_HOST,
                Method::GET,
                &account_path(e.a.id, &rest),
                Some(&token),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "page {page}");
        assert_eq!(headers["content-type"], "image/png", "page {page}");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "page {page}");
    }
    // Its page list is kept, as a template's, not an envelope's.
    assert_eq!(
        stored_pages(&e, template_id, EnvelopeKind::Template).await,
        2
    );
    assert_eq!(
        stored_pages(&e, template_id, EnvelopeKind::Envelope).await,
        0
    );
    let (status, got) = recipients_call(
        &e,
        &token,
        GET_PAGE,
        &id,
        "/documents/1/pages/3/page_image",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{got}");
    assert_eq!(error_code(&got), "PAGE_IMAGE_NOT_FOUND", "{got}");
    let (_, got) = recipients_call(
        &e,
        &token,
        GET_PAGE,
        &id,
        "/documents/9/pages/1/page_image",
        None,
    )
    .await;
    assert_eq!(error_code(&got), "DOCUMENT_DOES_NOT_EXIST", "{got}");

    // A window of pages, whose links stay under the template.
    let (status, got) = recipients_call(
        &e,
        &token,
        GET_PAGES,
        &id,
        "/documents/1/pages?count=1",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["pages"].as_array().map(Vec::len), Some(1), "{got}");
    assert_eq!(got["totalSetSize"], "2", "{got}");
    assert_eq!(
        got["nextUri"],
        format!("/templates/{id}/documents/1/pages?start_position=1&count=1"),
        "{got}"
    );
    assert!(got["previousUri"].is_null(), "{got}");
    let rest = "/documents/1/pages?start_position=1&count=1";
    let (status, got) = recipients_call(&e, &token, GET_PAGES, &id, rest, None).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["pages"][0]["sequence"], "2", "{got}");
    assert_eq!(
        got["previousUri"],
        format!("/templates/{id}/documents/1/pages?start_position=0&count=1"),
        "{got}"
    );
    assert!(got["nextUri"].is_null(), "{got}");
}

async fn pages_need_a_template() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let template_id = two_page_template(&e, &token).await;
    let id = template_id.to_string();

    // An envelope's ID, a value that is no GUID, and another member's template.
    let envelope = e
        .create_envelope(&token, &json!({"emailSubject": "x"}))
        .await;
    let other = e.other_sender().await;
    for (who, target) in [
        (&token, envelope.to_string()),
        (&token, "not-a-guid".to_owned()),
        (&other, id.clone()),
    ] {
        let image = "/documents/1/pages/1/page_image";
        assert_missing(
            &recipients_call(&e, who, GET_PAGES, &target, "/documents/1/pages", None).await,
        );
        assert_missing(&recipients_call(&e, who, GET_PAGE, &target, image, None).await);
    }
    // A template's ID names no envelope.
    for (op, rest) in [
        ("Pages_GetPageImages", "/documents/1/pages"),
        ("Pages_GetPageImage", "/documents/1/pages/1/page_image"),
    ] {
        let path = account_path(e.a.id, &format!("/envelopes/{id}{rest}"));
        let (_, _, body) = e.call(op, Method::GET, &path, Some(&token), None).await;
        assert_eq!(error_code(&body), "ENVELOPE_DOES_NOT_EXIST", "{op}: {body}");
    }
    assert_eq!(
        stored_pages(&e, template_id, EnvelopeKind::Template).await,
        0
    );
}

// ------------------------------------------------------- recycle bin (D-0212)

async fn moved_to_bin_and_back() {
    use signxline_core::envelope::{EnvelopeStatus, Folder};
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template_id = create(&e, &token, &definition()).await;
    let draft = e
        .create_envelope(&token, &json!({"status": "created", "emailSubject": "x"}))
        .await;

    // A template and a draft move in one call, each answered with its uri.
    let (status, body) = move_to(&e, &token, "recyclebin", &[template_id, draft]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let moved = body["envelopes"].as_array().unwrap();
    assert_eq!(moved.len(), 2, "{body}");
    assert_eq!(moved[0]["envelopeId"], template_id.to_string());
    assert_eq!(moved[0]["status"], "created");
    assert_eq!(moved[0]["uri"], format!("/templates/{template_id}"));
    assert_eq!(moved[1]["uri"], format!("/envelopes/{draft}"));
    let row = template_row(&e, template_id).await;
    assert_eq!(row.kind, EnvelopeKind::Template);
    assert_eq!(row.status, EnvelopeStatus::Created);
    assert_eq!(row.folder, Folder::RecycleBin);
    assert!(row.deleted_at.is_some());

    // Lists leave it out; the bin lists it.
    assert!(listed_names(&list(&e, &token, "").await.1).is_empty());
    assert_eq!(
        listed_names(&list(&e, &token, "?folder_types=recyclebin").await.1),
        vec!["NDA".to_owned()]
    );
    // It can't be changed there.
    let got = put(&e, &token, &template_id.to_string(), &json!({"name": "x"})).await;
    assert_eq!(error_code(&got.1), "ENVELOPE_INVALID_STATUS", "{}", got.1);
    // A move to `draft` is refused for a template as for a draft.
    let got = move_to(&e, &token, "draft", &[template_id]).await;
    assert_eq!(error_code(&got.1), BAD, "{}", got.1);

    // Moved out of the bin, it is a live template again, in `draft`.
    e.clock.advance(time::Duration::minutes(5));
    let (status, body) = move_to(&e, &token, "sentitems", &[template_id]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["envelopes"][0]["status"], "created");
    let row = template_row(&e, template_id).await;
    assert_eq!(row.folder, Folder::Draft);
    assert_eq!(row.deleted_at, None);
    assert_eq!(
        listed_names(&list(&e, &token, "").await.1),
        vec!["NDA".to_owned()]
    );
    let (status, got) = put(
        &e,
        &token,
        &template_id.to_string(),
        &json!({"name": "NDA 2"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    // Nothing was prepared on the way.
    assert_eq!(e.due_prepare_jobs().await, 0);
}

async fn bin_move_needs_a_visible_template() {
    use signxline_core::envelope::Folder;
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template_id = create(&e, &token, &definition()).await;
    let draft = e
        .create_envelope(&token, &json!({"status": "created", "emailSubject": "x"}))
        .await;
    // Another member doesn't see the template: nothing moves, not even the
    // envelope named with it.
    let other = e.other_sender().await;
    let got = move_to(&e, &other, "recyclebin", &[template_id]).await;
    assert_eq!(error_code(&got.1), "ENVELOPE_DOES_NOT_EXIST", "{}", got.1);
    let got = move_to(&e, &token, "recyclebin", &[draft, EnvelopeId::new()]).await;
    assert_eq!(error_code(&got.1), "ENVELOPE_DOES_NOT_EXIST", "{}", got.1);
    assert_eq!(template_row(&e, template_id).await.folder, Folder::Draft);
    // An admin of both accounts, on B's path, doesn't move A's template:
    // the move reads in the path's account only.
    e.add_member(e.admin_a.id, e.b.id, signxline_store::Builtin::Admin)
        .await;
    let admin_b = e.token(&e.admin_a, e.b.id, &["signature"]).await;
    let path = account_path(e.b.id, "/folders/recyclebin");
    let (status, _, body) = e
        .call(
            "Folders_PutFolderById",
            Method::PUT,
            &path,
            Some(&admin_b),
            Some(&json!({"envelopeIds": [template_id.to_string()]})),
        )
        .await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert_eq!(error_code(&body), "ENVELOPE_DOES_NOT_EXIST", "{body}");
    assert_eq!(template_row(&e, template_id).await.folder, Folder::Draft);
    // The admin of account A moves it.
    to_bin(&e, template_id).await;
    assert_eq!(
        template_row(&e, template_id).await.folder,
        Folder::RecycleBin
    );
}

// ------------------------------------------- envelopes made from templates

/// `POST /envelopes` with `body`.
async fn post_envelope(e: &Env, token: &str, body: &Value) -> (StatusCode, Value) {
    let path = account_path(e.a.id, "/envelopes");
    let (status, _, body) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &path,
            Some(token),
            Some(body),
        )
        .await;
    (status, body)
}

/// The envelope's signers as `GET …/recipients?include_tabs=true` answers.
async fn envelope_signers(e: &Env, token: &str, id: EnvelopeId) -> Vec<Value> {
    let (status, body) = e
        .on_envelope(
            ("Recipients_GetRecipients", Method::GET),
            id,
            "/recipients?include_tabs=true",
            token,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["signers"].as_array().cloned().unwrap_or_default()
}

async fn made_from_one_template() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template = create(&e, &token, &definition()).await;
    let request = json!({
        "templateId": template.to_string(),
        "templateRoles": [{"roleName": "signer", "name": "Bea", "email": "bea@example.test"}],
        "status": "created",
    });
    let (status, summary) = post_envelope(&e, &token, &request).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id: EnvelopeId = summary["envelopeId"].as_str().unwrap().parse().unwrap();

    // The template's subject, document, signer with its tab; the cc role,
    // which had neither a name nor an address, is left out.
    let row = e.read_envelope(id).await;
    assert_eq!(row.kind, EnvelopeKind::Envelope);
    assert_eq!(row.email_subject, "Please sign");
    let people = e.read_recipients(id).await;
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].role_name.as_deref(), Some("signer"));
    assert_eq!(people[0].name, "Bea");
    assert_eq!(people[0].template_required, None);
    let signers = envelope_signers(&e, &token, id).await;
    assert_eq!(
        signers[0]["tabs"]["signHereTabs"].as_array().unwrap().len(),
        1
    );
    let docs = e.read_documents(id).await;
    assert_eq!(docs.len(), 1);
    assert_eq!(e.read_content(&docs[0]).await, pdf(100));
    let fields = e.read_custom_fields(id).await;
    assert_eq!(fields.len(), 1);

    // The create's audit event names the template and the role left out;
    // the template records its use and is otherwise unchanged.
    let create = e
        .audit_records(id)
        .await
        .into_iter()
        .find(|r| r.action == "create")
        .unwrap();
    assert_eq!(
        create.details.get("template_ids"),
        Some(&template.to_string())
    );
    assert_eq!(
        create.details.get("roles_left_out").map(String::as_str),
        Some("[\"cc\"]")
    );
    let mut tx = e.store.begin().await.unwrap();
    let own = tx
        .template_row(e.a.id, &e.admin_viewer(), template, EnvelopeKind::Template)
        .await
        .unwrap()
        .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(own.last_used_at, Some(row.created_at));
    let (_, read) = get(&e, &token, &template.to_string(), "").await;
    assert_eq!(
        read["recipients"]["carbonCopies"].as_array().unwrap().len(),
        1
    );
    assert!(read["lastUsed"].is_string(), "{read}");
}

async fn made_from_templates_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template = create(&e, &token, &definition()).await;
    let with = |roles: Value| json!({"templateId": template.to_string(), "templateRoles": roles});
    // A required role without a name and an address; the error names the
    // template recipient's ID, not the role.
    let got = post_envelope(&e, &token, &with(json!([]))).await;
    assert_eq!(
        error_code(&got.1),
        "INVALID_USERNAME_FOR_RECIPIENT",
        "{}",
        got.1
    );
    let message = got.1["message"].as_str().unwrap();
    assert!(message.starts_with("Recipient 1 "), "{message}");
    assert_eq!(got.0, StatusCode::BAD_REQUEST);
    // An address without a name.
    let got = post_envelope(
        &e,
        &token,
        &with(json!([{"roleName": "signer", "email": "bea@example.test"}])),
    )
    .await;
    assert_eq!(
        error_code(&got.1),
        "INVALID_USERNAME_FOR_RECIPIENT",
        "{}",
        got.1
    );
    // A name without an address.
    let got = post_envelope(
        &e,
        &token,
        &with(json!([{"roleName": "signer", "name": "Bea"}])),
    )
    .await;
    assert_eq!(
        error_code(&got.1),
        "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT",
        "{}",
        got.1
    );
    // A role the template doesn't have.
    let got = post_envelope(
        &e,
        &token,
        &with(json!([
            {"roleName": "signer", "name": "Bea", "email": "bea@example.test"},
            {"roleName": "nobody", "name": "N", "email": "n@example.test"},
        ])),
    )
    .await;
    assert_eq!(error_code(&got.1), BAD, "{}", got.1);
    // No such template, a template ID that isn't one, another sender's.
    let filled = json!([{"roleName": "signer", "name": "Bea", "email": "bea@example.test"}]);
    for id in [EnvelopeId::new().to_string(), "not-an-id".to_owned()] {
        let body = json!({"templateId": id, "templateRoles": filled});
        assert_missing(&post_envelope(&e, &token, &body).await);
    }
    let other = e.other_sender().await;
    assert_missing(&post_envelope(&e, &other, &with(filled.clone())).await);
    // An ordinary envelope is not a template.
    let envelope = e
        .create_envelope(
            &token,
            &json!({"emailSubject": "x", "documents": [inline_doc(1, &pdf(100))]}),
        )
        .await;
    let body = json!({"templateId": envelope.to_string(), "templateRoles": filled});
    assert_missing(&post_envelope(&e, &token, &body).await);
    // A template in the recycle bin.
    to_bin(&e, template).await;
    assert_missing(&post_envelope(&e, &token, &with(filled.clone())).await);
    // Nothing was made of any of them.
    assert_eq!(e.envelope_count().await, 1);
}

async fn template_access_code_kept() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = definition();
    body["recipients"]["signers"][0]["accessCode"] = json!("4321");
    let template = create(&e, &token, &body).await;
    let mut tx = e.store.begin().await.unwrap();
    let stored = tx
        .recipients(e.a.id, &e.admin_viewer(), template, EnvelopeKind::Template)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let hash = stored[0].access_code_hash.clone().unwrap();
    let request = json!({
        "templateId": template.to_string(),
        "templateRoles": [{"roleName": "signer", "name": "Bea", "email": "bea@example.test"}],
    });
    let id = e.create_envelope(&token, &request).await;
    let people = e.read_recipients(id).await;
    assert_eq!(
        people[0].access_code_hash.as_ref().map(|s| s.expose()),
        Some(hash.expose())
    );
    // A role's own code replaces it.
    let request = json!({
        "templateId": template.to_string(),
        "templateRoles": [{
            "roleName": "signer", "name": "Bea", "email": "bea@example.test",
            "accessCode": "9999",
        }],
    });
    let id = e.create_envelope(&token, &request).await;
    let people = e.read_recipients(id).await;
    let own = people[0].access_code_hash.clone().unwrap();
    assert_ne!(own.expose(), hash.expose());

    // A format the account asks for later (Plan 3.5) holds for a role's own
    // code, not for the template's, which was checked when it was set.
    let admin = e.token_a(&e.admin_a).await;
    let format = json!({"accessCodeFormat": {"formatRequired": "true", "minimumLength": "50"}});
    let path = account_path(e.a.id, "/settings");
    let (status, _, v) = e
        .call(
            "Settings_PutSettings",
            Method::PUT,
            &path,
            Some(&admin),
            Some(&format),
        )
        .await;
    assert!(status.is_success(), "{status} {v}");
    let request = json!({
        "templateId": template.to_string(),
        "templateRoles": [{"roleName": "signer", "name": "Bea", "email": "bea@example.test"}],
    });
    let id = e.create_envelope(&token, &request).await;
    let people = e.read_recipients(id).await;
    assert_eq!(
        people[0].access_code_hash.as_ref().map(|s| s.expose()),
        Some(hash.expose())
    );
    let request = json!({
        "templateId": template.to_string(),
        "templateRoles": [{
            "roleName": "signer", "name": "Bea", "email": "bea@example.test",
            "accessCode": "9999",
        }],
    });
    let (status, answer) = post_envelope(&e, &token, &request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["errorCode"], BAD);
}

async fn made_from_composite_templates() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template = create(&e, &token, &definition()).await;
    let request = json!({
        "status": "created",
        "compositeTemplates": [
            {
                "compositeTemplateId": "1",
                "serverTemplates": [{"sequence": "1", "templateId": template.to_string()}],
                "inlineTemplates": [{"sequence": "2", "recipients": {"signers": [{
                    "recipientId": "1", "roleName": "signer",
                    "name": "Bea", "email": "bea@example.test",
                }]}}],
            },
            {
                "compositeTemplateId": "2",
                "document": inline_doc(7, &pdf(120)),
                "inlineTemplates": [{"sequence": "1", "recipients": {"signers": [{
                    "recipientId": "1", "roleName": "second",
                    "name": "Cy", "email": "cy@example.test", "routingOrder": "2",
                    "tabs": {"signHereTabs": [{
                        "documentId": "7", "pageNumber": "1",
                        "xPosition": "10", "yPosition": "10",
                    }]},
                }]}}],
            },
        ],
    });
    let (status, summary) = post_envelope(&e, &token, &request).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id: EnvelopeId = summary["envelopeId"].as_str().unwrap().parse().unwrap();
    // The template's document first, then the item's own, numbered again.
    let docs = e.read_documents(id).await;
    let ids: Vec<u32> = docs.iter().map(|d| d.document_id).collect();
    assert_eq!(ids, [1, 2]);
    assert_eq!(e.read_content(&docs[0]).await, pdf(100));
    assert_eq!(e.read_content(&docs[1]).await, pdf(120));
    let people = e.read_recipients(id).await;
    let names: Vec<&str> = people.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["Bea", "Cy"]);
    let signers = envelope_signers(&e, &token, id).await;
    let cy = signers.iter().find(|s| s["name"] == "Cy").unwrap();
    assert_eq!(cy["tabs"]["signHereTabs"][0]["documentId"], "2", "{cy}");
}

/// Two composite items whose documents are both sent as `documentId` 1,
/// each by its item's `compositeTemplateId` (`a`, `b`), as parts.
fn composite_by_parts() -> Value {
    let item = |id: &str, role: &str, order: &str| {
        json!({
            "compositeTemplateId": id,
            "document": {"documentId": "1", "name": format!("{id}.pdf")},
            "inlineTemplates": [{"sequence": "1", "recipients": {"signers": [{
                "recipientId": "1", "roleName": role, "routingOrder": order,
                "name": role, "email": format!("{role}@example.test"),
                "tabs": {"signHereTabs": [{
                    "documentId": "1", "pageNumber": "1",
                    "xPosition": "10", "yPosition": "10",
                }]},
            }]}}],
        })
    };
    json!({
        "status": "created",
        "compositeTemplates": [item("a", "first", "1"), item("b", "second", "2")],
    })
}

async fn composite_documents_sent_as_parts() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let part = |params: &str, len: usize| (format!("form-data; name=\"f\"; {params}"), pdf(len));
    // Each part by its item and the ID it was sent with.
    let parts = [
        part("documentId=1; compositeTemplateId=b", 140),
        part("documentid=\"1\"; CompositeTemplateId=\"a\"", 130),
    ];
    let (status, summary) = post_multipart(&e, &token, &composite_by_parts(), &parts).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id: EnvelopeId = summary["envelopeId"].as_str().unwrap().parse().unwrap();
    let docs = e.read_documents(id).await;
    let ids: Vec<u32> = docs.iter().map(|d| d.document_id).collect();
    assert_eq!(ids, [1, 2]);
    assert_eq!(e.read_content(&docs[0]).await, pdf(130));
    assert_eq!(e.read_content(&docs[1]).await, pdf(140));
    let signers = envelope_signers(&e, &token, id).await;
    let second = signers.iter().find(|s| s["name"] == "second").unwrap();
    assert_eq!(
        second["tabs"]["signHereTabs"][0]["documentId"], "2",
        "{second}"
    );
    // Without the item, an ID that two items share names no document; nor
    // does an item that isn't there, nor an empty or twice-given item.
    for bad in [
        "documentId=1",
        "documentId=1; compositeTemplateId=c",
        "documentId=1; compositeTemplateId=\"\"",
        "documentId=1; compositeTemplateId=a; compositeTemplateId=b",
        "documentId=2; compositeTemplateId=a",
    ] {
        let parts = [
            part(bad, 130),
            part("documentId=1; compositeTemplateId=b", 140),
        ];
        let got = post_multipart(&e, &token, &composite_by_parts(), &parts).await;
        assert_eq!(got.0, StatusCode::BAD_REQUEST, "{bad}: {}", got.1);
        assert_eq!(error_code(&got.1), BAD, "{bad}: {}", got.1);
    }
    // One item's document sent twice.
    let parts = [
        part("documentId=1; compositeTemplateId=a", 130),
        part("documentId=1; compositeTemplateId=a", 140),
    ];
    let got = post_multipart(&e, &token, &composite_by_parts(), &parts).await;
    assert_eq!(error_code(&got.1), BAD, "{}", got.1);
    // A document no part gives, by its new ID.
    let parts = [part("documentId=1; compositeTemplateId=a", 130)];
    let got = post_multipart(&e, &token, &composite_by_parts(), &parts).await;
    assert_eq!(error_code(&got.1), "NO_DOCUMENT_RECEIVED", "{}", got.1);
    // IDs that differ need no item.
    let mut request = composite_by_parts();
    request["compositeTemplates"][1]["document"]["documentId"] = json!("6");
    request["compositeTemplates"][1]["inlineTemplates"][0]["recipients"]["signers"][0]["tabs"]["signHereTabs"]
        [0]["documentId"] = json!("6");
    let parts = [part("documentId=6", 160), part("documentId=1", 150)];
    let (status, summary) = post_multipart(&e, &token, &request, &parts).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id: EnvelopeId = summary["envelopeId"].as_str().unwrap().parse().unwrap();
    let docs = e.read_documents(id).await;
    assert_eq!(e.read_content(&docs[0]).await, pdf(150));
    assert_eq!(e.read_content(&docs[1]).await, pdf(160));
    // A stored template's document has its content: a part can't name it.
    let template = create(&e, &token, &definition()).await;
    let request = json!({
        "templateId": template.to_string(),
        "templateRoles": [{"roleName": "signer", "name": "Bea", "email": "bea@example.test"}],
    });
    let got = post_multipart(&e, &token, &request, &[part("documentId=1", 100)]).await;
    assert_eq!(error_code(&got.1), BAD, "{}", got.1);
    let (status, got) = post_multipart(&e, &token, &request, &[]).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(e.envelope_count().await, 3);
}

async fn template_of_another_account_not_used() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template = create(&e, &token, &definition()).await;
    let user = e.add_user("Bo", "bo@example.test").await;
    e.add_member(user.id, e.b.id, signxline_store::Builtin::Admin)
        .await;
    let other = e.token(&user, e.b.id, &["signature"]).await;
    let filled = json!([{"roleName": "signer", "name": "Bea", "email": "bea@example.test"}]);
    let path = account_path(e.b.id, "/envelopes");
    for body in [
        json!({"templateId": template.to_string(), "templateRoles": filled}),
        json!({"compositeTemplates": [{
            "serverTemplates": [{"sequence": "1", "templateId": template.to_string()}],
        }]}),
    ] {
        let (status, _, got) = e
            .call(
                "Envelopes_PostEnvelopes",
                Method::POST,
                &path,
                Some(&other),
                Some(&body),
            )
            .await;
        assert_missing(&(status, got));
    }
    assert_eq!(e.envelope_count().await, 0);
}

/// `POST /envelopes` as a multipart body: `definition` first, then each of
/// `parts` with its `Content-Disposition` and content.
async fn post_multipart(
    e: &Env,
    token: &str,
    definition: &Value,
    parts: &[(String, Vec<u8>)],
) -> (StatusCode, Value) {
    let boundary = "templates-boundary";
    let mut body = format!(
        "--{boundary}\r\nContent-Type: application/json\r\nContent-Disposition: form-data; \
         name=\"definition\"\r\n\r\n{definition}\r\n"
    )
    .into_bytes();
    for (disposition, content) in parts {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Type: application/pdf\r\nContent-Disposition: \
                 {disposition}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(content);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    let path = account_path(e.a.id, "/envelopes");
    let (status, _, answer) = e
        .call_bytes(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &path,
            Some(token),
            Some((format!("multipart/form-data; boundary={boundary}"), body)),
        )
        .await;
    (status, answer)
}

async fn template_envelope_sent_and_signed() {
    use signxline_api::write::{Change, Retry, Target, write_envelope};
    use signxline_core::envelope::{Action, apply};
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = definition();
    body["documents"] = json!([inline_doc(1, &pdf::letter_hello())]);
    let template = create(&e, &token, &body).await;
    let request = json!({
        "templateId": template.to_string(),
        "templateRoles": [
            {"roleName": "signer", "name": "Bea", "email": "bea@example.test"},
            {"roleName": "cc", "name": "Cy", "email": "cy@example.test"},
        ],
        "status": "sent",
    });
    let (status, summary) = post_envelope(&e, &token, &request).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    assert_eq!(summary["status"], "sent");
    let id: EnvelopeId = summary["envelopeId"].as_str().unwrap().parse().unwrap();
    let writer = common::signer_writer(&e, id, 1).await;
    let target = Target::new(&e.api, &writer, id, None);
    for action in [
        Action::Delivered { recipient_id: 1 },
        Action::Completed { recipient_id: 1 },
    ] {
        write_envelope(&target, Retry::Fresh, |fresh| {
            Ok(Change::new(
                apply(&fresh.state(), &action, target.now).unwrap(),
                (),
            ))
        })
        .await
        .unwrap();
    }
    // The last signature asks for the completion, as for any envelope.
    assert_eq!(e.faults.enqueued("complete_envelope").len(), 1);
}

/// The templates' documents count against `api.envelope_max_bytes` before
/// any is read: one template named three times passes the limit, and the
/// answer is `413` even though its content can no longer be read (were it
/// read first, the missing object would be a `500`).
async fn template_documents_kept_to_the_limits() {
    let config = signxline_api::ApiConfig {
        document_max_bytes: 1000,
        envelope_max_bytes: 250,
        ..signxline_api::ApiConfig::default()
    };
    let e = common::env_with(config).await;
    let token = e.token_a(&e.sender_a).await;
    let template = create(&e, &token, &definition()).await;
    let item = |n: u32| {
        json!({
            "compositeTemplateId": n.to_string(),
            "serverTemplates": [{"sequence": "1", "templateId": template.to_string()}],
            "inlineTemplates": [{"sequence": "2", "recipients": {"signers": [{
                "recipientId": "1", "roleName": "signer",
                "name": "Bea", "email": "bea@example.test",
            }]}}],
        })
    };
    // Twice fits (200 of 250 bytes).
    let two = json!({"status": "created", "compositeTemplates": [item(1), item(2)]});
    let (status, answer) = post_envelope(&e, &token, &two).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    // Three times doesn't, and nothing is read to find that out.
    std::fs::remove_dir_all(&e.blob_dir).unwrap();
    std::fs::create_dir_all(&e.blob_dir).unwrap();
    let three = json!({"status": "created", "compositeTemplates": [item(1), item(2), item(3)]});
    let (status, answer) = post_envelope(&e, &token, &three).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{answer}");
    assert_eq!(answer["errorCode"], "REQUEST_TOO_LARGE");
}

/// The account's custom fields (Plan 3.5) are not copied into a template,
/// since `apply_to_templates` can only be false, but an envelope made from
/// the template gets them, with the value of a template field of the same
/// name (spec §5.3).
async fn account_fields_not_in_template() {
    let e = env().await;
    let admin = e.token_a(&e.admin_a).await;
    let path = account_path(e.a.id, "/custom_fields");
    let dept = json!({"name": "Dept", "value": "Sales", "required": "true"});
    let (status, _, v) = e
        .call(
            "AccountCustomFields_PostAccountCustomFields",
            Method::POST,
            &path,
            Some(&admin),
            Some(&dept),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{v}");

    let token = e.token_a(&e.sender_a).await;
    let template = create(&e, &token, &definition()).await;
    assert_eq!(
        text_fields(&e, &token, &template.to_string()).await,
        vec![field("A", "a")]
    );
    let names = |rows: Vec<signxline_store::CustomFieldRow>| {
        let mut got: Vec<_> = rows.into_iter().map(|r| (r.name, r.value)).collect();
        got.sort();
        got
    };
    let request = |id: EnvelopeId| {
        json!({
            "templateId": id.to_string(),
            "templateRoles": [{"roleName": "signer", "name": "Bea", "email": "bea@example.test"}],
            "status": "created",
        })
    };
    let (status, summary) = post_envelope(&e, &token, &request(template)).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id: EnvelopeId = summary["envelopeId"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        names(e.read_custom_fields(id).await),
        vec![field("A", "a"), field("Dept", "Sales")]
    );

    // A template field named like the account's gives the envelope its value.
    let mut own = definition();
    own["customFields"]["textCustomFields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "Dept", "value": "Ops"}));
    let template = create(&e, &token, &own).await;
    let (status, summary) = post_envelope(&e, &token, &request(template)).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id: EnvelopeId = summary["envelopeId"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        names(e.read_custom_fields(id).await),
        vec![field("A", "a"), field("Dept", "Ops")]
    );
}

/// A type of field the account turned off (Plan 3.5) after the template got
/// one: the template keeps it, but an envelope made from it would add it, so
/// the create is refused like any other that adds one (spec §5.3).
async fn tab_switches_hold_for_template_envelopes() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = definition();
    body["recipients"]["signers"][0]["tabs"]["textTabs"] = json!([{
        "documentId": "1", "pageNumber": "1", "xPosition": "200", "yPosition": "200",
    }]);
    let template = create(&e, &token, &body).await;
    let (status, read) = get(&e, &token, &template.to_string(), "?include=tabs").await;
    assert_eq!(status, StatusCode::OK, "before: {read}");
    let admin = e.token_a(&e.admin_a).await;
    let path = account_path(e.a.id, "/settings/tabs");
    let off = json!({"textTabsEnabled": "false"});
    let (status, _, v) = e
        .call(
            "TabSettings_PutSettings",
            Method::PUT,
            &path,
            Some(&admin),
            Some(&off),
        )
        .await;
    assert!(status.is_success(), "{status} {v}");
    let (status, read) = get(&e, &token, &template.to_string(), "?include=tabs").await;
    assert_eq!(status, StatusCode::OK, "{read}");
    let request = json!({
        "templateId": template.to_string(),
        "templateRoles": [{"roleName": "signer", "name": "Bea", "email": "bea@example.test"}],
        "status": "created",
    });
    let (status, answer) = post_envelope(&e, &token, &request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["errorCode"], "ACCOUNT_LACKS_PERMISSIONS");
    assert_eq!(e.envelope_count().await, 0);
}

/// Spec §6.2 and §7: two creates from one template at once both succeed,
/// writing only its `lastUsed`; a change of the template and a change of its
/// recipients at once both land; a create racing a change of the roles sees
/// the template before or after the change, never a mix; and one racing a
/// move to the recycle bin either succeeds or misses the template.
async fn template_used_while_it_changes() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let template = create(&e, &token, &definition()).await;
    let id = template.to_string();
    let request = json!({
        "templateId": id,
        "templateRoles": [{"roleName": "signer", "name": "Bea", "email": "bea@example.test"}],
        "status": "created",
    });

    let (one, two) = tokio::join!(
        post_envelope(&e, &token, &request),
        post_envelope(&e, &token, &request)
    );
    assert_eq!(one.0, StatusCode::CREATED, "{}", one.1);
    assert_eq!(two.0, StatusCode::CREATED, "{}", two.1);
    assert_ne!(one.1["envelopeId"], two.1["envelopeId"]);
    assert!(template_row(&e, template).await.kind == EnvelopeKind::Template);
    let (_, read) = get(&e, &token, &id, "").await;
    assert!(read["lastUsed"].is_string(), "{read}");
    assert_eq!(read["name"], "NDA", "{read}");

    // The template's name and a recipient's role change at once: both land.
    let rename = json!({"name": "NDA v2"});
    let roles = json!({"carbonCopies": [{"recipientId": "2", "roleName": "copy"}]});
    let (named, changed) = tokio::join!(
        put(&e, &token, &id, &rename),
        recipients_call(&e, &token, PUT_RECIPIENTS, &id, "/recipients", Some(&roles))
    );
    assert_eq!(named.0, StatusCode::OK, "{}", named.1);
    assert_eq!(changed.0, StatusCode::OK, "{}", changed.1);
    let (_, read) = get(&e, &token, &id, "").await;
    assert_eq!(read["name"], "NDA v2", "{read}");
    assert_eq!(
        stored_roles(&e, template).await,
        vec![role(1, "signer", Some(true)), role(2, "copy", None)]
    );

    // A create races the signer role's rename, back and forth.
    for (from, to) in [("signer", "lead"), ("lead", "signer")] {
        let mut asked = request.clone();
        asked["templateRoles"][0]["roleName"] = json!(from);
        let rename = json!({"signers": [{"recipientId": "1", "roleName": to}]});
        let (made, renamed) = tokio::join!(
            post_envelope(&e, &token, &asked),
            recipients_call(
                &e,
                &token,
                PUT_RECIPIENTS,
                &id,
                "/recipients",
                Some(&rename)
            )
        );
        assert_eq!(renamed.0, StatusCode::OK, "{}", renamed.1);
        assert!(
            renamed.1["recipientUpdateResults"][0]["errorDetails"].is_null(),
            "{}",
            renamed.1
        );
        match made.0 {
            StatusCode::CREATED => {
                let envelope: EnvelopeId = made.1["envelopeId"].as_str().unwrap().parse().unwrap();
                let people = e.read_recipients(envelope).await;
                assert_eq!(people.len(), 1, "{people:?}");
                assert_eq!(people[0].role_name.as_deref(), Some(from));
                assert_eq!(people[0].name, "Bea");
                let signers = envelope_signers(&e, &token, envelope).await;
                assert_eq!(
                    signers[0]["tabs"]["signHereTabs"].as_array().map(Vec::len),
                    Some(1),
                    "{signers:?}"
                );
            }
            StatusCode::BAD_REQUEST => assert_eq!(error_code(&made.1), BAD, "{}", made.1),
            other => panic!("{other}: {}", made.1),
        }
    }

    // A create races a move of the template to the recycle bin.
    let admin = e.token_a(&e.admin_a).await;
    let binned = [template];
    let (made, moved) = tokio::join!(
        post_envelope(&e, &token, &request),
        move_to(&e, &admin, "recyclebin", &binned)
    );
    assert_eq!(moved.0, StatusCode::OK, "{}", moved.1);
    match made.0 {
        StatusCode::CREATED => {
            let envelope: EnvelopeId = made.1["envelopeId"].as_str().unwrap().parse().unwrap();
            assert_eq!(e.read_recipients(envelope).await.len(), 1);
        }
        StatusCode::NOT_FOUND => assert_missing(&made),
        other => panic!("{other}: {}", made.1),
    }
    // Afterwards the template in the bin can't be used.
    assert_missing(&post_envelope(&e, &token, &request).await);
}

/// D-0216 and D-0005: what a template, its recipients and the roles that fill
/// them refuse by name, where ignoring the field would change who signs or
/// lift a lock; and what stays ignored.
/// An envelope made from a template keeps the order of the template's
/// documents, which isn't the order of their IDs.
async fn template_document_order_kept() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = definition();
    let mut first = inline_doc(1, &pdf(100));
    first["order"] = json!("2");
    let mut second = inline_doc(2, &pdf(120));
    second["order"] = json!("1");
    body["documents"] = json!([first, second]);
    let template = create(&e, &token, &body).await;
    let request = json!({
        "templateId": template.to_string(),
        "templateRoles": [{"roleName": "signer", "name": "Bea", "email": "bea@example.test"}],
        "status": "created",
    });
    let (status, summary) = post_envelope(&e, &token, &request).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id: EnvelopeId = summary["envelopeId"].as_str().unwrap().parse().unwrap();
    let mut docs: Vec<_> = e
        .read_documents(id)
        .await
        .into_iter()
        .map(|d| (d.document_id, d.order))
        .collect();
    docs.sort_unstable();
    assert_eq!(docs, [(1, 2), (2, 1)]);
}

async fn template_and_role_fields_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let refused = |got: &(StatusCode, Value), field: &str| {
        assert_eq!(got.0, StatusCode::BAD_REQUEST, "{field}: {}", got.1);
        assert_eq!(error_code(&got.1), REFUSED, "{field}: {}", got.1);
        assert!(
            got.1["message"].as_str().unwrap().ends_with(field),
            "{field}: {}",
            got.1
        );
    };
    let on_signer = |field: &str, value: Value| {
        let mut body = definition();
        body["recipients"]["signers"][0][field] = value;
        body
    };
    for (field, body) in [
        ("templateLocked", on_signer("TemplateLocked", json!("TRUE"))),
        (
            "defaultRecipient",
            on_signer("defaultRecipient", json!(true)),
        ),
        ("allowRecipientRecursion", {
            let mut b = definition();
            b["allowRecipientRecursion"] = json!("true");
            b
        }),
        ("passwordProtected", {
            let mut b = definition();
            b["passwordProtected"] = json!("true");
            b
        }),
        ("newPassword", {
            let mut b = definition();
            b["newPassword"] = json!("secret");
            b
        }),
    ] {
        refused(&post(&e, &token, &body).await, field);
    }
    // False, blank and output fields ask for nothing and are ignored.
    let mut quiet = on_signer("templateLocked", json!("false"));
    quiet["passwordProtected"] = json!(false);
    quiet["newPassword"] = json!(" ");
    quiet["autoMatch"] = json!("true");
    quiet["folderId"] = json!("somewhere");
    quiet["pageCount"] = json!("9");
    let template = create(&e, &token, &quiet).await;
    let id = template.to_string();

    // A change of the template, and of its recipients.
    refused(
        &put(&e, &token, &id, &json!({"passwordProtected": "true"})).await,
        "passwordProtected",
    );
    refused(
        &put(&e, &token, &id, &json!({"allowRecipientRecursion": true})).await,
        "allowRecipientRecursion",
    );
    let locked = json!({"signers": [{"recipientId": "1", "templateLocked": "true"}]});
    for op in [POST_RECIPIENTS, PUT_RECIPIENTS] {
        let got = recipients_call(&e, &token, op, &id, "/recipients", Some(&locked)).await;
        refused(&got, "templateLocked");
    }
    let default =
        json!({"signers": [{"recipientId": "7", "roleName": "x", "defaultRecipient": "true"}]});
    let got = recipients_call(
        &e,
        &token,
        POST_RECIPIENTS,
        &id,
        "/recipients",
        Some(&default),
    )
    .await;
    refused(&got, "defaultRecipient");
    assert_eq!(stored_roles(&e, template).await.len(), 2);

    // A role gets the checks of a create's recipient, before it fills the
    // template, so a refused field isn't dropped with an unfilled role.
    let with_role = |extra: Value| {
        let mut role = json!({"roleName": "cc"});
        for (k, v) in extra.as_object().unwrap() {
            role[k] = v.clone();
        }
        json!({"templateId": id, "status": "created", "templateRoles": [
            {"roleName": "signer", "name": "Bea", "email": "bea@example.test"}, role,
        ]})
    };
    for (field, extra) in [
        ("signingGroupId", json!({"signingGroupId": "12"})),
        (
            "signingGroupUsers",
            json!({"signingGroupUsers": [{"email": "g@example.test"}]}),
        ),
        ("deliveryMethod", json!({"deliveryMethod": "SMS"})),
        (
            "recipientSignatureProviders",
            json!({"recipientSignatureProviders": [{"signatureProviderName": "x"}]}),
        ),
        ("defaultRecipient", json!({"defaultRecipient": "true"})),
    ] {
        refused(&post_envelope(&e, &token, &with_role(extra)).await, field);
    }
    // So do the recipients of an inline template.
    let composite = json!({"status": "created", "compositeTemplates": [{
        "serverTemplates": [{"sequence": "1", "templateId": id}],
        "inlineTemplates": [{"sequence": "2", "recipients": {"carbonCopies": [
            {"recipientId": "2", "roleName": "cc", "signingGroupId": "12"},
        ]}}],
    }]});
    refused(
        &post_envelope(&e, &token, &composite).await,
        "signingGroupId",
    );
    // An inline template's `envelope` gives only its subject and message:
    // what the create would read there, or refuse, is refused by name.
    let inline_envelope = |envelope: Value| {
        json!({"status": "created", "compositeTemplates": [{
            "serverTemplates": [{"sequence": "1", "templateId": id}],
            "inlineTemplates": [{"sequence": "2", "envelope": envelope}],
        }]})
    };
    for (field, envelope) in [
        ("anySigner", json!({"anySigner": "true"})),
        ("status", json!({"emailSubject": "Hi", "Status": "sent"})),
        (
            "notification",
            json!({"notification": {"useAccountDefaults": "false"}}),
        ),
        (
            "eventNotification",
            json!({"eventNotification": {"url": "https://example.test"}}),
        ),
        ("envelopeIdStamping", json!({"envelopeIdStamping": "false"})),
        ("allowReassign", json!({"allowReassign": false})),
        (
            "customFields",
            json!({"customFields": {"textCustomFields": []}}),
        ),
    ] {
        let got = post_envelope(&e, &token, &inline_envelope(envelope)).await;
        refused(&got, field);
    }
    let mut quiet = inline_envelope(json!({"emailSubject": "Inline", "status": null}));
    quiet["compositeTemplates"][0]["inlineTemplates"][0]["recipients"] = json!({"signers": [
        {"recipientId": "1", "roleName": "signer", "name": "Bea", "email": "bea@example.test"},
    ]});
    let got = post_envelope(&e, &token, &quiet).await;
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
    // `email` delivery is what the server does anyway.
    let got = post_envelope(&e, &token, &with_role(json!({"deliveryMethod": "email"}))).await;
    assert_eq!(got.0, StatusCode::CREATED, "{}", got.1);
}

async fn template_document_preparation_kept() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut t = definition();
    t["documents"][0]["transformPdfFields"] = json!("true");
    t["documents"][0]["assignTabsToRecipientId"] = json!("1");
    let id = create(&e, &token, &t).await;
    let request = json!({"templateId":id.to_string(),"templateRoles":[{"roleName":"signer","name":"A","email":"a@example.test"}]});
    let (_, body) = post_envelope(&e, &token, &request).await;
    let mut tx = e.store.begin().await.unwrap();
    let preps = tx
        .document_preps(
            e.a.id,
            &e.admin_viewer(),
            body["envelopeId"].as_str().unwrap().parse().unwrap(),
            EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    assert!(preps[0].transform_pdf_fields);
    assert_eq!(preps[0].assign_tabs_to_recipient_id, Some(1));
    tx.rollback().await.unwrap();
}

async fn template_names_ignore_case() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, &definition()).await;
    let request = json!({"TemplateID":id.to_string(),"TemplateRoles":[{"RoleName":"signer","name":"A","email":"a@example.test"}]});
    let (s, b) = post_envelope(&e, &token, &request).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
}

async fn conflicting_role_emails_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, &definition()).await;
    let raw=r#"{"templateId":"ID","templateRoles":[{"roleName":"signer","name":"A","email":"b@example.test","email":"a@example.test"}]}"#.replace("ID",&id.to_string());
    let (_, _, bytes) = e
        .send_bytes(
            REST_HOST,
            Method::POST,
            &account_path(e.a.id, "/envelopes"),
            Some(&token),
            Some(("application/json".into(), raw.into_bytes())),
        )
        .await;
    assert_eq!(
        error_code(&serde_json::from_slice(&bytes).unwrap()),
        "INVALID_REQUEST_BODY"
    );
}

async fn roles_alone_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    assert_eq!(
        error_code(
            &post_envelope(&e, &token, &json!({"templateRoles":[{"roleName":"x"}]}))
                .await
                .1
        ),
        BAD
    );
}

async fn draft_ignores_template_required() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let request = json!({"status":"created","recipients":{"signers":[{"recipientId":"1","name":"A","email":"a@example.test","templateRequired":""}]}});
    let (s, b) = post_envelope(&e, &token, &request).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
}

async fn stored_field_ids_do_not_collide() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let item =
        |id: EnvelopeId| json!({"serverTemplates":[{"sequence":1,"templateId":id.to_string()}]});
    let mut t = json!({"name":"Fields","customFields":{"textCustomFields":[{"fieldId":"5","name":"A","value":"a"}]}});
    let a = create(&e, &token, &t).await;
    t["customFields"]["textCustomFields"][0]["name"] = json!("B");
    let b = create(&e, &token, &t).await;
    let (s, r) = post_envelope(&e, &token, &json!({"compositeTemplates":[item(a),item(b)]})).await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
}

async fn inline_signer_can_exclude_documents() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let request = json!({
        "status":"created", "enforceSignerVisibility":"true",
        "compositeTemplates":[{
            "document":inline_doc(7,&pdf(120)),
            "inlineTemplates":[{"sequence":1,"recipients":{"signers":[{
                "recipientId":"1","name":"A","email":"a@example.test","excludedDocuments":["7"]
            }]}}]
        }]
    });
    let (s, b) = post_envelope(&e, &token, &request).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
}

async fn template_reads_use_a_snapshot() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, &json!({"name":"Snapshot"})).await;
    let before = e.faults.snapshots.load(std::sync::atomic::Ordering::SeqCst);
    let (s, b) = post_envelope(&e, &token, &json!({"templateId":id.to_string()})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert!(e.faults.snapshots.load(std::sync::atomic::Ordering::SeqCst) > before);
}

async fn missing_template_blob_restarts_resolution() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(
        &e,
        &token,
        &json!({"name":"Retry","documents":[inline_doc(1,&pdf(100))]}),
    )
    .await;
    e.faults
        .missing_metas
        .store(2, std::sync::atomic::Ordering::SeqCst);
    let (s, b) = post_envelope(&e, &token, &json!({"templateId":id.to_string()})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    // A missing object also restarts resolution, with a bounded retry count.
    let mut tx = e.store.begin().await.unwrap();
    let docs = tx
        .documents(e.a.id, &e.admin_viewer(), id, EnvelopeKind::Template)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let meta = e.read_blob_meta(docs[0].blob_id).await.unwrap();
    e.api.blobs.delete(&meta).await.unwrap();
    let before = e.faults.snapshots.load(std::sync::atomic::Ordering::SeqCst);
    let request = json!({"templateId":id.to_string()});
    let (_, body) = post_envelope(&e, &token, &request).await;
    assert_eq!(error_code(&body), "TEMPLATE_DOES_NOT_EXIST");
    assert_eq!(
        e.faults.snapshots.load(std::sync::atomic::Ordering::SeqCst) - before,
        3
    );
}

async fn template_updates_follow_id_order() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut ids = [
        create(&e, &token, &json!({"name":"A"})).await,
        create(&e, &token, &json!({"name":"B"})).await,
    ];
    ids.sort();
    let item =
        |id: EnvelopeId| json!({"serverTemplates":[{"sequence":1,"templateId":id.to_string()}]});
    let (s, b) = post_envelope(
        &e,
        &token,
        &json!({"compositeTemplates":[item(ids[1]),item(ids[0]),item(ids[1])]}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(*e.faults.used_templates.lock().unwrap(), ids);
}
async fn execute(e: &common::Env, sql: &'static str) {
    if let Ok(url) = common::POSTGRES.try_with(Clone::clone) {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::query(sql).execute(&pool).await.unwrap();
        pool.close().await;
    } else {
        let pool = sqlx::SqlitePool::connect(&format!(
            "sqlite://{}",
            e.blob_dir.parent().unwrap().join("db.sqlite").display()
        ))
        .await
        .unwrap();
        sqlx::query(sql).execute(&pool).await.unwrap();
        pool.close().await;
    }
}
async fn upload_and_template_rights() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, &definition()).await;
    let query = if common::POSTGRES.try_with(Clone::clone).is_ok() {
        "UPDATE permission_profile SET settings=jsonb_set(settings,'{disableDocumentUpload}','true') WHERE builtin='sender'"
    } else {
        "UPDATE permission_profile SET settings=json_set(settings,'$.disableDocumentUpload',json('true')) WHERE builtin='sender'"
    };
    execute(&e, query).await;
    assert_eq!(
        post(&e, &token, &definition()).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(&e, &token, &json!({"name":"Empty"})).await.0,
        StatusCode::CREATED
    );
    let body = json!({"templateId":id,"status":"created","templateRoles":[{"roleName":"signer","name":"Bea","email":"bea@example.test"}]});
    assert_eq!(
        post_envelope(&e, &token, &body).await.0,
        StatusCode::CREATED
    );
    let composite = json!({"status":"created","compositeTemplates":[{"compositeTemplateId":"1","serverTemplates":[{"sequence":"1","templateId":id}],"inlineTemplates":[{"sequence":"2","recipients":{"signers":[{"recipientId":"1","roleName":"signer","name":"Bea","email":"bea@example.test"}]}}]}]});
    assert_eq!(
        post_envelope(&e, &token, &composite).await.0,
        StatusCode::CREATED
    );
    let parts = [(
        "form-data; name=\"f\"; documentId=1; compositeTemplateId=b".to_owned(),
        pdf(140),
    )];
    assert_eq!(
        post_multipart(&e, &token, &composite_by_parts(), &parts)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    for named in [id, EnvelopeId::new()] {
        let with_doc = json!({"compositeTemplates":[{"serverTemplates":[{"sequence":"1","templateId":named}],"document":inline_doc(1,&pdf(100))}]});
        assert_eq!(
            post_envelope(&e, &token, &with_doc).await.0,
            StatusCode::FORBIDDEN
        );
    }
    e.add_member(e.sender_a.id, e.a.id, signxline_store::Builtin::Viewer)
        .await;
    assert_eq!(get(&e, &token, &id.to_string(), "").await.0, StatusCode::OK);
    for v in [body, composite, json!({"templateId":EnvelopeId::new()})] {
        assert_eq!(post_envelope(&e, &token, &v).await.0, StatusCode::FORBIDDEN);
    }
}

async fn revoked_template_retry() {
    use std::sync::atomic::Ordering;
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = create(&e, &token, &definition()).await.to_string();
    let change = json!({"name":"Blocked"});
    e.faults.lose_updates.store(1, Ordering::SeqCst);
    e.faults.pause_retry.store(true, Ordering::SeqCst);
    let ((status, _), ()) = tokio::join!(put(&e, &token, &id, &change), async {
        e.faults.reached.notified().await;
        e.add_member(e.sender_a.id, e.a.id, signxline_store::Builtin::Viewer)
            .await;
        e.faults.release.notify_one();
    });
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(get(&e, &token, &id, "").await.1["name"], "NDA");
}
