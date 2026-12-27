mod common;
use axum::http::Method;
use common::*;
use serde_json::json;
use signxline_api::{
    workflow::*,
    write::{Fresh, Retry, Target, Writer, write_envelope},
};
on_both_databases! {read_back,scheduled_draft,definition_round_trip,dangling_subset,freeze_structure,plain_policy,}
fn step(n: u32) -> StepInput {
    serde_json::from_value(json!({"itemId":n,"action":"pause_before","triggerOnItem":"routing_order","status":"pending"})).unwrap()
}
async fn dangling_subset() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id=e.create_envelope(&token,&json!({"status":"created","recipients":{"signers":[person(1,1),person(2,2)]},"notification":{"useAccountDefaults":true}})).await;
    let w = Writer::user(e.a.clone(), e.admin_viewer(), "Admin".into());
    let t = Target::new(&e.api, &w, id, None);
    let before = Fresh::load(&t)
        .await
        .unwrap()
        .policy()
        .unwrap()
        .unwrap()
        .notification;
    let created = write_envelope(&t, Retry::Fresh, |f| create_step(f, step(2), t0()))
        .await
        .unwrap();
    let key = created["workflowStepId"].as_str().unwrap();
    let got = e
        .on_envelope(
            ("Recipients_PutRecipients", Method::PUT),
            id,
            "/recipients",
            &token,
            Some(&json!({"signers":[person(2,1),json!({"recipientId":"99"})]})),
        )
        .await;
    assert_eq!(got.1["errorCode"], "RECIPIENT_UPDATE_FAILED", "{got:?}");
    let f = Fresh::load(&t).await.unwrap();
    assert_eq!(f.recipients[1].routing_order, 2);
    assert_eq!(get_step(&f, key).unwrap(), created);
    let changed = write_envelope(&t, Retry::Fresh, |f| put_step(f, key, step(1), t0()))
        .await
        .unwrap();
    assert_eq!(changed["workflowStepId"], key);
    write_envelope(&t, Retry::Fresh, |f| delete_step(f, key))
        .await
        .unwrap();
    let f = Fresh::load(&t).await.unwrap();
    assert_eq!(
        read_definition(&f).unwrap_err().code(),
        "RESOURCE_NOT_FOUND"
    );
    assert_eq!(f.policy().unwrap().unwrap().notification, before);
}
async fn freeze_structure() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut second = person(2, 2);
    second["clientUserId"] = json!("c2");
    let id=e.create_envelope(&token,&json!({"status":"created","documents":[inline_doc(1,&pdf::letter_hello())],"recipients":{"signers":[person(1,1),second]}})).await;
    let w = Writer::user(e.a.clone(), e.admin_viewer(), "Admin".into());
    let t = Target::new(&e.api, &w, id, None);
    write_envelope(&t, Retry::Fresh, |f| create_step(f, step(2), t0()))
        .await
        .unwrap();
    let sent = e
        .on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            id,
            "",
            &token,
            Some(&json!({"status":"sent"})),
        )
        .await;
    assert!(sent.0.is_success(), "{sent:?}");
    let got = e
        .on_envelope(
            ("Recipients_PutRecipients", Method::PUT),
            id,
            "/recipients",
            &token,
            Some(&json!({"signers":[person(2,3)]})),
        )
        .await;
    assert_eq!(got.1["errorCode"], "WORKFLOW_UPDATE_NOT_ALLOWED", "{got:?}");
    let mut correction = person(1, 1);
    correction["email"] = json!("fixed@example.test");
    let got = e
        .on_envelope(
            ("Recipients_PutRecipients", Method::PUT),
            id,
            "/recipients",
            &token,
            Some(&json!({"signers":[correction]})),
        )
        .await;
    assert_eq!(
        e.read_recipients(id).await[0].email,
        "fixed@example.test",
        "{got:?}"
    );
    let got=e.on_envelope(("Views_PostEnvelopeRecipientView",Method::POST),id,"/views/recipient",&token,Some(&json!({"authenticationMethod":"Password","clientUserId":"c2","email":"person2@example.test","returnUrl":"https://app.example/back","userName":"Person 2"}))).await;
    assert_eq!(got.1["errorCode"], "RECIPIENT_NOT_IN_SEQUENCE");
}
async fn plain_policy() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id=e.create_envelope(&token,&json!({"status":"sent","documents":[inline_doc(1,&pdf::letter_hello())],"recipients":{"signers":[person(1,1),person(2,2)]}})).await;
    let w = Writer::user(e.a.clone(), e.admin_viewer(), "Admin".into());
    let t = Target::new(&e.api, &w, id, None);
    let f = Fresh::load(&t).await.unwrap();
    assert!(f.policy().unwrap().is_some());
    assert_eq!(
        read_definition(&f).unwrap_err().code(),
        "RESOURCE_NOT_FOUND"
    );
    for (op, path, body) in [
        (
            "Recipients_PutRecipients",
            "/recipients",
            json!({"signers":[person(2,3)]}),
        ),
        ("Envelopes_PutEnvelope", "?resend_envelope=true", json!({})),
        (
            "Envelopes_PutEnvelope",
            "",
            json!({"status":"voided","voidedReason":"cancel"}),
        ),
    ] {
        let got = e
            .on_envelope((op, Method::PUT), id, path, &token, Some(&body))
            .await;
        assert!(got.0.is_success(), "{got:?}");
        if path == "/recipients" {
            assert_eq!(e.read_recipients(id).await[1].routing_order, 3);
        }
    }
}

async fn definition_round_trip() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(
            &token,
            &json!({"status":"created","recipients":{"signers":[person(1,1)]}}),
        )
        .await;
    let w = Writer::user(e.a.clone(), e.admin_viewer(), "Admin".into());
    let t = Target::new(&e.api, &w, id, None);
    let body = json!({"workflowStatus":"paused","workflowSteps":[{"itemId":"1","action":"pause_before","triggerOnItem":"routing_order"}]});
    let replace =
        |f: &Fresh| replace_definition(f, serde_json::from_value(body.clone()).unwrap(), t0());
    let first = write_envelope(&t, Retry::Fresh, replace).await.unwrap();
    assert_eq!(first["workflowStatus"], "paused");
    let got = e
        .on_envelope(
            (
                "Notification_PutEnvelopesEnvelopeIdNotification",
                Method::PUT,
            ),
            id,
            "/notification",
            &token,
            Some(&json!({"expirations":{"expireEnabled":true,"expireAfter":3}})),
        )
        .await;
    assert!(got.0.is_success(), "{got:?}");
    let f = Fresh::load(&t).await.unwrap();
    let settings = f.policy().unwrap().unwrap().notification.unwrap();
    assert_eq!(read_definition(&f).unwrap(), first);
    assert_eq!(
        create_step(&f, step(1), t0()).err().unwrap().code(),
        "INVALID_REQUEST_PARAMETER"
    );
    assert_eq!(
        create_step(&f, step(2), t0()).err().unwrap().code(),
        "INVALID_REQUEST_PARAMETER"
    );
    assert_eq!(
        write_envelope(&t, Retry::Fresh, replace).await.unwrap(),
        first
    );
    write_envelope(&t, Retry::Fresh, delete_definition)
        .await
        .unwrap();
    let f = Fresh::load(&t).await.unwrap();
    assert_eq!(
        read_definition(&f).unwrap_err().code(),
        "RESOURCE_NOT_FOUND"
    );
    assert_eq!(f.policy().unwrap().unwrap().notification.unwrap(), settings);
}

/// Clients send back what they read, read-only fields and nulls included.
async fn read_back() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let body = json!({"status":"created","recipients":{"signers":[person(1,1),person(2,2)]}});
    let id = e.create_envelope(&token, &body).await;
    let w = Writer::user(e.a.clone(), e.admin_viewer(), "Admin".into());
    let t = Target::new(&e.api, &w, id, None);
    write_envelope(&t, Retry::Fresh, |f| create_step(f, step(2), t0()))
        .await
        .unwrap();
    let before = Fresh::load(&t).await.unwrap();
    let read = read_definition(&before).unwrap();
    let mut sent = read.clone();
    sent["scheduledSending"] = json!(null);
    sent["resumeDate"] = json!("");
    sent["currentWorkflowStepId"] = json!("x");
    sent["workflowSteps"][0]["triggeredDate"] = json!("");
    sent["workflowSteps"][0]["delayedRouting"] = json!({});
    write_envelope(&t, Retry::Fresh, |f| {
        replace_definition(f, serde_json::from_value(sent.clone()).unwrap(), t0())
    })
    .await
    .unwrap();
    let after = Fresh::load(&t).await.unwrap();
    assert_eq!(read_definition(&after).unwrap(), read);
    sent["workflowSteps"][0]["delayedRouting"] = json!({"rules":[{"delay":"1:00:00"}]});
    let input = serde_json::from_value(sent).unwrap();
    let c = replace_definition(&after, input, t0()).unwrap();
    let step = &c.value["workflowSteps"][0];
    assert_eq!(
        step["delayedRouting"],
        json!({"rules":[{"delay":"1:00:00"}],"status":"pending"})
    );
}

/// A planned date alone locks nothing. Being sent does.
async fn scheduled_draft() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let body = json!({"status":"created","recipients":{"signers":[person(1,1)]},"notification":{"useAccountDefaults":true}});
    let id = e.create_envelope(&token, &body).await;
    let mut row = {
        let mut tx = e.store.begin().await.unwrap();
        tx.workflow(e.a.id, id).await.unwrap().unwrap()
    };
    for (phase, code) in [("draft", ""), ("armed", "WORKFLOW_UPDATE_NOT_ALLOWED")] {
        row.generation += 1;
        row.phase = phase.into();
        row.definition = json!({"version":1,"scheduledSending":{}});
        if phase == "armed" {
            row.armed_at = Some(1);
            row.manual_hold = true;
        }
        let old = e.read_envelope(id).await;
        let mut new = old.clone();
        if phase == "armed" {
            new.status = signxline_core::envelope::EnvelopeStatus::Sent;
            new.sent_at = Some(t0());
        }
        let mut tx = e.store.begin().await.unwrap();
        let viewer = e.admin_viewer();
        assert!(
            tx.update_with_policy(e.a.id, &viewer, &new, old.version, Some(&row))
                .await
                .unwrap()
        );
        tx.commit().await.unwrap();
        let got = e
            .on_envelope(
                ("Recipients_PostRecipients", Method::POST),
                id,
                "/recipients",
                &token,
                Some(&json!({"signers":[person(5,1)]})),
            )
            .await;
        if code.is_empty() {
            assert!(got.0.is_success(), "{got:?}");
            let mut tx = e.store.begin().await.unwrap();
            row = tx.workflow(e.a.id, id).await.unwrap().unwrap();
        } else {
            assert_eq!(got.1["errorCode"], code, "{got:?}");
        }
    }
}
