//! The template operations (Plan 2.1 Task 4; spec §3, §4; D-0210, D-0216,
//! D-0218): a template is created like a draft, read back with its
//! recipients' roles, never prepared, and seen only by its owner and the
//! admins.

mod common;

use axum::http::{Method, StatusCode};
use common::{Env, account_path, env, error_code, inline_doc, on_both_databases, on_postgres, pdf};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use signxline_store::EnvelopeKind;

const BAD: &str = "INVALID_REQUEST_PARAMETER";
const REFUSED: &str = "NOT_IMPLEMENTED_IN_THIS_RELEASE";

on_both_databases! {
    created_and_read,
    roles_are_required_and_unique,
    refused_by_name,
    template_is_not_an_envelope,
    others_do_not_see_it,
    changed_by_put,
    put_refuses_by_name,
    put_needs_a_template,
    listed,
    list_refuses_bad_values,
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
    // In the recycle bin it can't be changed, as a draft can't (D-0212).
    // Moved there through the store until the folder move takes templates.
    let viewer = e.admin_viewer();
    let mut tx = e.store.begin().await.unwrap();
    let mut row = tx
        .get_envelope(e.a.id, template_id, &viewer, EnvelopeKind::Template)
        .await
        .unwrap()
        .unwrap();
    row.folder = signxline_core::envelope::Folder::RecycleBin;
    let version = row.version;
    assert!(
        tx.update_with_policy(e.a.id, &viewer, &row, version, None)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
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

/// Puts the template in the recycle bin through the store, until the folder
/// move takes templates (D-0212).
async fn to_bin(e: &Env, id: EnvelopeId) {
    let viewer = e.admin_viewer();
    let mut tx = e.store.begin().await.unwrap();
    let mut row = tx
        .get_envelope(e.a.id, id, &viewer, EnvelopeKind::Template)
        .await
        .unwrap()
        .unwrap();
    row.folder = signxline_core::envelope::Folder::RecycleBin;
    row.deleted_at = Some(row.last_status_at);
    let version = row.version;
    assert!(
        tx.update_with_policy(e.a.id, &viewer, &row, version, None)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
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
