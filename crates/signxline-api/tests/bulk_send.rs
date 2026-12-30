mod common;
use axum::http::Method;
use common::*;
use serde_json::json;

on_both_databases! {deleted_brand,bulk_copies_keep_it,an_html_document_is_copied_with_its_reflow,a_bulk_copy_without_the_right_fails_with_its_reason,accepted_copies_go_on_when_the_account_turns_bulk_off,reprepare,guest_role,prepared_workflow,lost_ack,mixed_results,frozen_source,independent_children,two_full_batches,}
async fn seed(e: &common::Env, sql: &'static str) {
    if let Ok(url) = POSTGRES.try_with(Clone::clone) {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::raw_sql(sql).execute(&pool).await.unwrap();
        pool.close().await;
    } else {
        let url = format!(
            "sqlite://{}",
            e.blob_dir.parent().unwrap().join("db.sqlite").display()
        );
        let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
        sqlx::raw_sql(sql).execute(&pool).await.unwrap();
        pool.close().await;
    }
}

async fn frozen_source() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let source = e
        .create_envelope(&token, &json!({"status":"created","emailSubject":"Draft"}))
        .await;
    seed(
        &e,
        "INSERT INTO bulk_batch(id, account_id,owner_id,list_id,source_id,name,submitted_at)
SELECT id,account_id,sender_user_id,id,id,'Batch',1 FROM envelope;
INSERT INTO bulk_copy(batch_id,ordinal,account_id,child_id,state,copy)
SELECT id,1,account_id,id,'queued','{}' FROM envelope;",
    )
    .await;
    let (_, _, moved) = e
        .call(
            "Folders_PutFolderById",
            Method::PUT,
            &account_path(e.a.id, "/folders/recyclebin"),
            Some(&token),
            Some(&json!({"envelopeIds":[source.to_string()]})),
        )
        .await;
    assert_eq!(moved["errorCode"], "ENVELOPE_INVALID_STATUS", "{moved}");
    let edit = json!({"emailSubject":"Edited"});
    for body in [&edit, &json!({"status":"sent"})] {
        let (_, v) = e
            .on_envelope(
                ("Envelopes_PutEnvelope", Method::PUT),
                source,
                "",
                &token,
                Some(body),
            )
            .await;
        assert_eq!(v["errorCode"], "ENVELOPE_INVALID_STATUS", "{v}");
    }
    assert_eq!(e.read_envelope(source).await.email_subject, "Draft");
    seed(
        &e,
        "UPDATE bulk_copy SET state='failed',error_code='INVALID_REQUEST_PARAMETER',settled_at=2",
    )
    .await;
    let (status, v) = e
        .on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            source,
            "",
            &token,
            Some(&edit),
        )
        .await;
    assert_eq!(status, 200, "{v}");
}

async fn submit(e: &Env, token: &str, n: usize) -> serde_json::Value {
    let tab = json!({
        "documentId":1,"pageNumber":1,"xPosition":10,"yPosition":10,
        "tabLabel":"Amount","locked":true
    });
    let source = e
        .create_envelope(
            token,
            &json!({
                "status":"created","emailSubject":"Draft",
                "documents":[inline_doc(1,&pdf::pdf(&[pdf::Page::default()]))],
                "recipients":{"signers":[{"recipientId":1,"roleName":"Signer",
                    "emailNotification":{"emailSubject":"Builtin","emailBody":"Body"},"note":"Note",
                    "tabs":{"textTabs":[tab,tab]}}]},
                "customFields":{"textCustomFields":[{"name":"Ref","value":"source"}]}
            }),
        )
        .await;
    let copies:Vec<_>=(0..n).map(|i|json!({
        "emailSubject":format!("Order {i}"),
        "customFields":[{"name":"Ref","value":i}],
        "recipients":[{"roleName":"signer","name":"Ada","email":format!("ada{i}@example.test"),
            "tabs":[{"tabLabel":"Amount","initialValue":i}]}]
    })).collect();
    let (_, _, list) = e
        .call(
            "BulkSendV2CRUD_PostBulkSendList",
            Method::POST,
            &account_path(e.a.id, "/bulk_send_lists"),
            Some(token),
            Some(&json!({"name":"test","bulkCopies":copies})),
        )
        .await;
    let id = list["listId"].as_str().unwrap_or_else(|| panic!("{list}"));
    let (status, v) = e
        .on_envelope(
            ("CustomFields_PostCustomFields", Method::POST),
            source,
            "/custom_fields",
            token,
            Some(&json!({"textCustomFields":[{"name":"mailingListId","value":id}]})),
        )
        .await;
    assert_eq!(status, 201, "{v}");
    let path = account_path(e.a.id, &format!("/bulk_send_lists/{id}/send"));
    let (_, _, mut v) = e
        .call(
            "BulkSendV2Send_PostBulkSendRequest",
            Method::POST,
            &path,
            Some(token),
            Some(&json!({"envelopeOrTemplateId":source.to_string()})),
        )
        .await;
    v["testListId"] = json!(id);
    v
}

async fn independent_children() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let batch = submit(&e, &token, 2).await;
    assert_eq!(batch["batchSize"], "2", "{batch}");
    assert_eq!(batch["totalQueued"], "2");
    assert_eq!(batch["batchName"], "test");
    let jobs = e.faults.enqueued("bulk.copy");
    assert_eq!(jobs.len(), 2);
    let batch_id = batch["batchId"].as_str().unwrap();
    let path = account_path(e.a.id, &format!("/bulk_send_batch/{batch_id}"));
    let op = "BulkSendV2Batch_GetBulkSendBatchStatus";
    let (_, _, v) = e.call(op, Method::GET, &path, Some(&token), None).await;
    assert_eq!(v["queued"], "2", "{v}");
    assert_eq!(v["mailingListId"], batch["testListId"]);
    let admin = e.token_a(&e.admin_a).await;
    let (status, _, _) = e.call(op, Method::GET, &path, Some(&admin), None).await;
    assert_eq!(status, 404);
    let source = batch["envelopeOrTemplateId"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let before = e.read_envelope(source).await.version;
    assert!(e.run_jobs().await.into_iter().all(|r| r.is_ok()));
    assert_eq!(e.read_envelope(source).await.version, before);
    let (_, _, v) = e
        .call(
            "BulkSendV2Envelopes_GetBulkSendBatchEnvelopes",
            Method::GET,
            &format!("{path}/envelopes?order_by=name"),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(v["errorCode"], "NOT_IMPLEMENTED_IN_THIS_RELEASE");
    assert!(v["message"].as_str().unwrap().contains("order_by"));
    let run = |i: usize| signxline_api::jobs::bulk_job(&e.api, &jobs[i].1.payload, false);
    let (a, b) = tokio::join!(run(0), run(0));
    a.unwrap();
    b.unwrap();
    run(1).await.unwrap();
    run(1).await.unwrap();
    let (_, _, v) = e.call(op, Method::GET, &path, Some(&token), None).await;
    assert_eq!(v["sent"], "2", "{v}");
    let mut children = Vec::new();
    for i in 0..2 {
        let (_, _, v) = e
            .call(
                "BulkSendV2Envelopes_GetBulkSendBatchEnvelopes",
                Method::GET,
                &format!("{path}/envelopes?start_position={i}&count=1"),
                Some(&token),
                None,
            )
            .await;
        assert_eq!(v["totalSetSize"], "2", "{v}");
        let id = v["envelopes"][0]["envelopeId"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let fields = e.read_custom_fields(id).await;
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].value, i.to_string());
        assert_eq!(
            e.read_envelope(id).await.email_subject,
            format!("Order {i}")
        );
        let person = e.read_recipients(id).await.remove(0);
        assert_eq!(person.role_name.as_deref(), Some("Signer"));
        assert_eq!(person.email, format!("ada{i}@example.test"));
        let doc = e.read_documents(id).await.remove(0);
        let mut tx = e.store.begin().await.unwrap();
        let tabs = tx
            .tabs(
                e.a.id,
                &signxline_store::Viewer::new(e.sender_a.id, false),
                id,
                signxline_store::EnvelopeKind::Envelope,
                &Default::default(),
            )
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(tabs.len(), 2);
        assert!(
            tabs.iter()
                .all(|t| t.locked == Some(true) && t.value == i.to_string())
        );
        assert_eq!(person.email_subject, None);
        assert_eq!(person.email_body.as_deref(), Some("Body"));
        assert_eq!(person.note.as_deref(), Some("Note"));
        children.push((person.recipient_id_guid, doc.blob_id, tabs[0].tab_id));
    }
    assert_ne!(children[0].0, children[1].0);
    assert_ne!(children[0].1, children[1].1);
    assert_ne!(children[0].2, children[1].2);
}
async fn two_full_batches() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    assert_eq!(submit(&e, &token, 1).await["batchSize"], "1");
    let (a, b) = tokio::join!(submit(&e, &token, 1000), submit(&e, &token, 1000));
    let (ok, err) = if a["batchId"].is_string() {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(ok["totalQueued"], "1001", "{ok}");
    assert_eq!(
        err["errorCode"], "BULK_SEND_ACCOUNT_HAS_TOO_MANY_QUEUED_ENVELOPES",
        "{err}"
    );
}

async fn lost_ack() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let batch = submit(&e, &token, 2).await;
    let jobs = e.faults.enqueued("bulk.copy");
    seed(
        &e,
        "DELETE FROM bulk_list; DELETE FROM job WHERE kind='bulk.copy'",
    )
    .await;
    assert_eq!(
        signxline_api::timers::repair_due(&e.api, 100)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        signxline_api::timers::repair_due(&e.api, 100)
            .await
            .unwrap(),
        0
    );
    let path = account_path(
        e.a.id,
        &format!("/bulk_send_batch/{}", batch["batchId"].as_str().unwrap()),
    );
    for (i, (_, job)) in jobs.iter().enumerate() {
        let payload = &job.payload;
        let id = payload["childId"].as_str().unwrap().parse().unwrap();
        for status in ["created", "sent"] {
            e.faults.set_commit(CommitMode::Unclear);
            let result = signxline_api::jobs::bulk_job(&e.api, payload, false).await;
            e.faults.set_commit(CommitMode::Pass);
            assert!(
                matches!(result, Err(signxline_api::jobs::JobFailure::Retry(_))),
                "{result:?}"
            );
            assert_eq!(e.read_envelope(id).await.status.as_str(), status);
            assert!(
                e.read_content(&e.read_documents(id).await[0])
                    .await
                    .starts_with(b"%PDF")
            );
        }
        // The count belongs to the send itself, not to the retry after it.
        let op = "BulkSendV2Batch_GetBulkSendBatchStatus";
        let (_, _, v) = e.call(op, Method::GET, &path, Some(&token), None).await;
        assert_eq!(v["sent"], (i + 1).to_string(), "{v}");
        assert_eq!(v["queued"], (1 - i).to_string());
        assert_eq!(v["failed"], "0");
        signxline_api::jobs::bulk_job(&e.api, payload, false)
            .await
            .unwrap();

        assert_eq!(
            e.audit_records(id)
                .await
                .iter()
                .filter(|a| a.action == "send")
                .count(),
            1
        );
        let guid = e.read_recipients(id).await[0].recipient_id_guid;
        assert_eq!(
            e.faults
                .mails()
                .iter()
                .filter(|m| m.to == signxline_store::MailTarget::Recipient(guid)
                    && m.kind == signxline_core::mail::MailKind::Invitation)
                .count(),
            1
        );
    }
    assert_eq!(e.envelope_count().await, 3);
}

async fn a_bulk_copy_without_the_right_fails_with_its_reason() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let batch = submit(&e, &token, 1).await;
    let store = e.store.clone();
    let (user, account) = (e.sender_a.id, e.a.id);
    // Revoke between the first claim and committing the staged files.
    e.api.blobs.before_next_put(async move {
        let mut tx = store.begin().await.unwrap();
        tx.change_rights(account).await.unwrap();
        let mut member = tx.memberships_for_user(user).await.unwrap().remove(0);
        member.profile = signxline_store::Builtin::Viewer.into();
        tx.upsert_membership(&member).await.unwrap();
        tx.commit().await.unwrap();
    });
    let jobs = e.faults.enqueued("bulk.copy");
    signxline_api::jobs::bulk_job(&e.api, &jobs[0].1.payload, false)
        .await
        .unwrap();
    let path = account_path(
        e.a.id,
        &format!("/bulk_send_batch/{}", batch["batchId"].as_str().unwrap()),
    );
    let (_, _, v) = e
        .call(
            "BulkSendV2Batch_GetBulkSendBatchStatus",
            Method::GET,
            &path,
            Some(&token),
            None,
        )
        .await;
    assert_eq!(e.envelope_count().await, 1);
    assert_eq!(v["failed"], "1", "{v}");
    assert!(
        v["bulkErrors"][0]["errorMessage"]
            .as_str()
            .unwrap()
            .starts_with("USER_LACKS_PERMISSIONS")
    );
}

async fn mixed_results() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let batch = submit(&e, &token, 3).await;
    let jobs = e.faults.enqueued("bulk.copy");
    let payload = &jobs[1].1.payload;
    let child = payload["childId"].as_str().unwrap().parse().unwrap();
    e.faults.set_commit(CommitMode::Unclear);
    assert!(
        signxline_api::jobs::bulk_job(&e.api, payload, false)
            .await
            .is_err()
    );
    e.faults.set_commit(CommitMode::Pass);
    let (status, v) = e
        .on_envelope(
            ("CustomFields_PostCustomFields", Method::POST),
            child,
            "/custom_fields",
            &token,
            Some(&json!({"textCustomFields":[{"name":"mailingListId","value":"x"}]})),
        )
        .await;
    assert!(status.is_client_error());
    assert_eq!(v["errorCode"], "ENVELOPE_INVALID_STATUS");
    let admin = e.token_a(&e.admin_a).await;
    let (_, _, v) = e
        .call(
            "Folders_PutFolderById",
            Method::PUT,
            &account_path(e.a.id, "/folders/recyclebin"),
            Some(&admin),
            Some(&json!({"envelopeIds":[child.to_string()]})),
        )
        .await;
    assert_eq!(v["errorCode"], "ENVELOPE_INVALID_STATUS", "{v}");
    let (_, v) = e
        .on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            child,
            "",
            &token,
            Some(&json!({"status":"sent"})),
        )
        .await;
    assert_eq!(v["errorCode"], "ENVELOPE_INVALID_STATUS", "{v}");
    let row = e.read_envelope(child).await;
    let prepare = json!({
        "accountId":e.a.id,"senderUserId":e.sender_a.id,
        "envelopeId":child,"version":row.version
    });
    signxline_api::jobs::prepare_job(&e.api, &prepare)
        .await
        .unwrap();
    assert_eq!(e.read_envelope(child).await.version, row.version);
    for i in [0, 2] {
        signxline_api::jobs::bulk_job(&e.api, &jobs[i].1.payload, false)
            .await
            .unwrap();
    }
    let before = e.faults.enqueued("prepare_envelope").len();
    let mut tx = e.store.begin().await.unwrap();
    let mut user = tx.get_user(e.sender_a.id).await.unwrap().unwrap();
    user.status = signxline_store::UserStatus::Disabled;
    tx.upsert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
    signxline_api::jobs::bulk_job(&e.api, payload, true)
        .await
        .unwrap();
    let jobs_after = e.faults.enqueued("prepare_envelope");
    assert_eq!(jobs_after.len(), before + 1);
    assert_eq!(
        jobs_after.last().unwrap().1.payload["envelopeId"],
        batch["envelopeOrTemplateId"]
    );
    let mut tx = e.store.begin().await.unwrap();
    user.status = signxline_store::UserStatus::Active;
    tx.upsert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
    let got = e
        .on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            child,
            "",
            &token,
            Some(&json!({"emailSubject":"Released"})),
        )
        .await;
    assert_eq!(got.0, 200, "{got:?}");
    for (_, job) in &jobs {
        signxline_api::jobs::bulk_job(&e.api, &job.payload, false)
            .await
            .unwrap();
    }
    assert_eq!(e.read_envelope(child).await.status.as_str(), "created");
    let path = account_path(
        e.a.id,
        &format!("/bulk_send_batch/{}", batch["batchId"].as_str().unwrap()),
    );
    let (_, _, v) = e
        .call(
            "BulkSendV2Batch_GetBulkSendBatchStatus",
            Method::GET,
            &path,
            Some(&token),
            None,
        )
        .await;
    assert_eq!(v["failed"], "1", "{v}");
    assert_eq!(v["sent"], "2");
    assert!(
        v["bulkErrors"][0]["errorMessage"]
            .as_str()
            .unwrap()
            .starts_with("USER_LACKS_PERMISSIONS")
    );
    assert_eq!(
        v["bulkErrors"][0]["recipientEmails"],
        json!(["ada1@example.test"])
    );
    assert_eq!(v["bulkErrors"][0]["envelopeId"], child.to_string());
}

async fn prepared_workflow() {
    let e = env_pdf().await;
    let t = e.token_a(&e.sender_a).await;
    let source=e.create_envelope(&t,&json!({
    "status":"created","emailSubject":"Review","enforceSignerVisibility":true,
    "workflow":{"workflowStatus":"paused","workflowSteps":[{"action":"pause_before","triggerOnItem":"routing_order","itemId":1}]},
    "documents":[inline_doc(1,&pdf::letter_hello()),inline_doc(2,&pdf::letter_hello())],
    "eventNotification":{"url":"https://own.example.test/","events":["recipient-sent"],"eventData":{"version":"restv2.1"}},
    "recipients":{"signers":[{"recipientId":1,"roleName":"Review","excludedDocuments":[2]}]}
})).await;
    let (status, v) = e
        .on_envelope(
            (
                "Notification_PutEnvelopesEnvelopeIdNotification",
                Method::PUT,
            ),
            source,
            "/notification",
            &t,
            Some(&json!({
                "reminders":{"reminderEnabled":"true","reminderDelay":1},
                "expirations":{"expireEnabled":true,"expireAfter":6}
            })),
        )
        .await;
    assert!(status.is_success(), "{v}");
    for result in e.run_jobs().await {
        result.unwrap();
    }
    let (_,_,list)=e.call("BulkSendV2CRUD_PostBulkSendList",Method::POST,&account_path(e.a.id,"/bulk_send_lists"),Some(&t),Some(&json!({"name":"test","bulkCopies":[{"recipients":[{"recipientId":"1","email":"ada@example.test","name":"Ada"}]}]}))).await;
    let id = list["listId"].as_str().unwrap();
    let path = account_path(e.a.id, &format!("/bulk_send_lists/{id}/send"));
    let mut previous = None;
    for minute in 1..=3 {
        e.clock.advance(time::Duration::minutes(1));
        let (_, _, batch) = e
            .call(
                "BulkSendV2Send_PostBulkSendRequest",
                Method::POST,
                &path,
                Some(&t),
                Some(&json!({"envelopeOrTemplateId":source.to_string(),"batchName":"Twice"})),
            )
            .await;
        assert_eq!(batch["batchName"], "Twice", "{batch}");
        assert_ne!(previous.as_ref(), Some(&batch["batchId"]));
        previous = Some(batch["batchId"].clone());
        let job = e.faults.enqueued("bulk.copy").pop().unwrap().1;
        let child = job.payload["childId"].as_str().unwrap().parse().unwrap();
        let run = || signxline_api::jobs::bulk_job(&e.api, &job.payload, false);
        if minute == 3 {
            e.faults.set_commit(CommitMode::Unclear);
            assert!(run().await.is_err());
            assert!(run().await.is_err());
            e.faults.set_commit(CommitMode::Pass);
            let got = e
                .on_envelope(
                    (
                        "EnvelopeWorkflowDefinitionV2_DeleteEnvelopeWorkflowDefinition",
                        Method::DELETE,
                    ),
                    child,
                    "/workflow",
                    &t,
                    None,
                )
                .await;
            assert_eq!(got.0, 200, "{got:?}");
            run().await.unwrap();
            assert_eq!(e.read_envelope(child).await.status.as_str(), "created");
            let (_, _, v) = e
                .call(
                    "BulkSendV2Batch_GetBulkSendBatchStatus",
                    Method::GET,
                    &account_path(
                        e.a.id,
                        &format!("/bulk_send_batch/{}", batch["batchId"].as_str().unwrap()),
                    ),
                    Some(&t),
                    None,
                )
                .await;
            assert_eq!(v["sent"], "1", "{v}");
            continue;
        }
        run().await.unwrap();
        let got = e
            .on_envelope(
                ("Envelopes_PutEnvelope", Method::PUT),
                child,
                "",
                &t,
                Some(&json!({"workflow":{"workflowStatus":"in_progress"}})),
            )
            .await;
        assert_eq!(got.0, 200, "{got:?}");
        let mut tx = e.store.begin().await.unwrap();
        let w = tx.workflow(e.a.id, child).await.unwrap().unwrap();
        assert!(w.visibility_enabled);
        let sent = (t0() + time::Duration::minutes(minute)).unix_timestamp() * 1000;
        assert_eq!(w.released_at, Some(sent));
        assert_eq!(w.expires_at, Some(sent + 6 * 86_400_000));
        assert_eq!(tx.load_steps(e.a.id, child).await.unwrap().len(), 1);
        assert!(
            tx.get_event_notification(e.a.id, child)
                .await
                .unwrap()
                .is_some()
        );
        let viewer = signxline_store::Viewer::new(e.sender_a.id, false);
        let pages = tx
            .pages(
                e.a.id,
                &viewer,
                source,
                1,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap();
        let copied = tx
            .pages(
                e.a.id,
                &viewer,
                child,
                1,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap();
        assert_ne!(pages[0].page_id, copied[0].page_id);
        tx.rollback().await.unwrap();
        assert_eq!(e.read_envelope(child).await.status.as_str(), "sent");
        let got = e
            .on_envelope(
                ("Envelopes_PutEnvelope", Method::PUT),
                child,
                "",
                &t,
                Some(&json!({"workflow":{"workflowStatus":"in_progress"}})),
            )
            .await;
        assert_eq!(got.0, 200, "{got:?}");
        let mut tx = e.store.begin().await.unwrap();
        let due = tx.scan_due(sent + 86_400_000, None, 10).await.unwrap();
        let reminder = due
            .iter()
            .find(|d| d.key.envelope == child && d.key.kind == "reminder")
            .unwrap();
        assert_eq!(reminder.due_at, sent + 86_400_000);
        tx.rollback().await.unwrap();
        let grant = signer_writer(&e, child, 1).await.signer().unwrap();
        let read = |doc| signxline_api::pages::document_text(&e.api, &e.a, grant, doc, 1);
        assert!(read(1).await.is_ok());
        assert!(read(2).await.is_err());
    }
}

async fn guest_role() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let host = e.add_user("Host", "host@example.test").await;
    e.add_member(host.id, e.a.id, signxline_store::Builtin::Sender)
        .await;
    for status in ["sent", "created"] {
        let body = json!({
            "status":status,"emailSubject":"Review","documents":[inline_doc(1,&pdf::letter_hello())],
            "recipients":{"inPersonSigners":[{
                "hostName":"Host","hostEmail":"host@example.test","signerName":"Guest",
                "recipientId":1,"roleName":"Guest"
            }]}
        });
        let id = e.create_envelope(&token, &body).await;
        if status == "created" {
            let got = e
                .on_envelope(
                    ("Envelopes_PutEnvelope", Method::PUT),
                    id,
                    "",
                    &token,
                    Some(&json!({"status":"sent"})),
                )
                .await;
            assert_eq!(got.0, 200, "{got:?}");
        }
        let got = e
            .on_envelope(
                ("Recipients_PutRecipients", Method::PUT),
                id,
                "/recipients",
                &token,
                Some(&json!({"inPersonSigners":[{"recipientId":1,"signerName":"New Guest"}]})),
            )
            .await;
        assert_eq!(got.0, 200, "{got:?}");
        assert_eq!(e.read_recipients(id).await[0].name, "New Guest", "{got:?}");
    }
}

async fn reprepare() {
    let e = env_pdf().await;
    let t = e.token_a(&e.sender_a).await;
    let b = submit(&e, &t, 2).await;
    let source = &b["envelopeOrTemplateId"];
    seed(
        &e,
        "UPDATE document SET prepared_build=NULL; DELETE FROM job WHERE kind='prepare_envelope'",
    )
    .await;
    let count = || {
        e.faults
            .enqueued("prepare_envelope")
            .iter()
            .filter(|(_, j)| j.payload["envelopeId"] == *source)
            .count()
    };
    let before = count();
    let jobs = e.faults.enqueued("bulk.copy");
    for (i, (_, job)) in jobs.iter().enumerate() {
        signxline_api::jobs::bulk_job(&e.api, &job.payload, false)
            .await
            .unwrap();
        assert_eq!(count(), before + i);
    }
    // The first job may still be running on what it read while the draft was
    // frozen, so the new one must not be taken for the same.
    let (_, again) = e.faults.enqueued("prepare_envelope").pop().unwrap();
    assert_eq!(again.payload["envelopeId"], *source);
    assert_eq!(again.dedupe_key, None);
}

/// Off: no list is tested or sent. The lists stay, and what was accepted goes
/// out.
async fn accepted_copies_go_on_when_the_account_turns_bulk_off() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let batch = submit(&e, &token, 2).await;
    assert_eq!(batch["totalQueued"], "2", "{batch}");
    let jobs = e.faults.enqueued("bulk.copy");
    e.set_settings(&json!({"allowBulkSend": false})).await;

    let list = batch["testListId"].as_str().unwrap();
    let path = account_path(e.a.id, &format!("/bulk_send_lists/{list}"));
    let body = json!({"envelopeOrTemplateId": batch["envelopeOrTemplateId"]});
    for (operation, last) in [
        ("BulkSendV2Send_PostBulkSendRequest", "send"),
        ("BulkSendV2Test_PostBulkSendTestRequest", "test"),
    ] {
        let path = format!("{path}/{last}");
        let (status, _, v) = e
            .call(operation, Method::POST, &path, Some(&token), Some(&body))
            .await;
        assert_code(&(status, v.clone()), "ACCOUNT_LACKS_PERMISSIONS");
        assert!(v["message"].as_str().unwrap().contains("allowBulkSend"));
    }
    assert_eq!(e.faults.enqueued("bulk.copy").len(), 2);

    for job in &jobs {
        during_rights_change(&e, async {
            signxline_api::jobs::bulk_job(&e.api, &job.1.payload, false)
                .await
                .unwrap();
        })
        .await;
        let calls = e.faults.order.lock().unwrap();
        let claims = calls.iter().filter(|&&m| m == "hold_copy").count();
        assert!(claims >= 3, "{calls:?}");
        assert_eq!(
            calls
                .windows(4)
                .filter(|w| *w == ["copy_account", "share_rights", "hold_copy", "rights_of"])
                .count(),
            claims,
            "{calls:?}"
        );
    }
    let status = format!("/bulk_send_batch/{}", batch["batchId"].as_str().unwrap());
    let status = account_path(e.a.id, &status);
    let op = "BulkSendV2Batch_GetBulkSendBatchStatus";
    let (_, _, v) = e.call(op, Method::GET, &status, Some(&token), None).await;
    assert_eq!(v["sent"], "2", "{v}");

    let change = json!({"name": "changed", "bulkCopies": []});
    let op = "BulkSendV2CRUD_PutBulkSendList";
    let (status, _, v) = e
        .call(op, Method::PUT, &path, Some(&token), Some(&change))
        .await;
    assert_eq!(status, 200, "{v}");
    let op = "BulkSendV2CRUD_DeleteBulkSendList";
    let (status, _, v) = e.call(op, Method::DELETE, &path, Some(&token), None).await;
    assert_eq!(status, 200, "{v}");
}
async fn deleted_brand() {
    branded_copy(true).await
}
async fn bulk_copies_keep_it() {
    branded_copy(false).await
}
async fn branded_copy(delete: bool) {
    let e = env_pdf().await;
    let admin = e.token_a(&e.admin_a).await;
    let (_, _, v) = e
        .call(
            "Brands_PostBrands",
            Method::POST,
            &account_path(e.a.id, "/brands"),
            Some(&admin),
            Some(&json!({"brandName":"Bulk","isSigningDefault":true})),
        )
        .await;
    let token = e.token_a(&e.sender_a).await;
    submit(&e, &token, 1).await;
    if delete {
        let store = e.store.clone();
        let account = e.a.id;
        let id = serde_json::from_value(v["brands"][0]["brandId"].clone()).unwrap();
        e.faults.set_after_rollback(0, async move {
            let mut tx = store.begin().await.unwrap();
            let lock = tx.change_rights(account).await.unwrap();
            tx.delete_brand(&lock, id).await.unwrap();
            tx.commit().await.unwrap();
        });
    }
    let payload = &e.faults.enqueued("bulk.copy")[0].1.payload;
    signxline_api::jobs::bulk_job(&e.api, payload, false)
        .await
        .unwrap();
    let child = e
        .read_envelope(payload["childId"].as_str().unwrap().parse().unwrap())
        .await;
    if delete {
        assert!(child.brand.is_none());
    } else {
        assert_eq!(json!(child.brand.unwrap()), v["brands"][0]["brandId"]);
    }
}

/// A source whose document came from HTML: each copy keeps the document's
/// settings and resolved document (Plan 2.4).
async fn an_html_document_is_copied_with_its_reflow() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let html = "<h1>Terms</h1><p>Sign: <ds-signature data-ds-role=\"Signer\"></ds-signature></p>";
    let source = e
        .create_envelope(
            &token,
            &json!({
                "status": "created", "emailSubject": "Draft",
                "documents": [{"documentId": "1", "name": "Terms",
                    "htmlDefinition": {"source": html, "headerLabel": "Read me"}}],
                "recipients": {"signers": [{"recipientId": 1, "roleName": "Signer"}]},
            }),
        )
        .await;
    let (_, _, list) = e
        .call(
            "BulkSendV2CRUD_PostBulkSendList",
            Method::POST,
            &account_path(e.a.id, "/bulk_send_lists"),
            Some(&token),
            Some(&json!({"name": "html", "bulkCopies": [{"recipients": [
                {"roleName": "Signer", "name": "Ada", "email": "ada@example.test"}]}]})),
        )
        .await;
    let id = list["listId"].as_str().unwrap_or_else(|| panic!("{list}"));
    let (status, v) = e
        .on_envelope(
            ("CustomFields_PostCustomFields", Method::POST),
            source,
            "/custom_fields",
            &token,
            Some(&json!({"textCustomFields": [{"name": "mailingListId", "value": id}]})),
        )
        .await;
    assert_eq!(status, 201, "{v}");
    let path = account_path(e.a.id, &format!("/bulk_send_lists/{id}/send"));
    let (_, _, batch) = e
        .call(
            "BulkSendV2Send_PostBulkSendRequest",
            Method::POST,
            &path,
            Some(&token),
            Some(&json!({"envelopeOrTemplateId": source.to_string()})),
        )
        .await;
    assert_eq!(batch["batchSize"], "1", "{batch}");
    let jobs = e.faults.enqueued("bulk.copy");
    assert_eq!(jobs.len(), 1);
    signxline_api::jobs::bulk_job(&e.api, &jobs[0].1.payload, false)
        .await
        .unwrap();
    let batch_id = batch["batchId"].as_str().unwrap();
    let (_, _, status) = e
        .call(
            "BulkSendV2Batch_GetBulkSendBatchStatus",
            Method::GET,
            &account_path(e.a.id, &format!("/bulk_send_batch/{batch_id}")),
            Some(&token),
            None,
        )
        .await;
    assert_eq!(status["sent"], "1", "{status}");
    let (_, _, v) = e
        .call(
            "BulkSendV2Envelopes_GetBulkSendBatchEnvelopes",
            Method::GET,
            &account_path(e.a.id, &format!("/bulk_send_batch/{batch_id}/envelopes")),
            Some(&token),
            None,
        )
        .await;
    let child: signxline_core::EnvelopeId = v["envelopes"][0]["envelopeId"]
        .as_str()
        .unwrap_or_else(|| panic!("{v}"))
        .parse()
        .unwrap();
    let doc = e.read_documents(child).await.remove(0);
    let settings = &doc.reflow.as_ref().expect("the copy's reflow").settings;
    assert_eq!(settings.header_label.as_deref(), Some("Read me"));
    let viewer = signxline_store::Viewer::new(e.sender_a.id, false);
    let mut tx = e.store.begin().await.unwrap();
    let mut stored = vec![];
    for id in [source, child] {
        stored.push(
            tx.document_reflow(
                e.a.id,
                &viewer,
                id,
                1,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap()
            .expect("a resolved document")
            .document,
        );
    }
    tx.rollback().await.unwrap();
    assert_eq!(stored[0], stored[1]);
}
