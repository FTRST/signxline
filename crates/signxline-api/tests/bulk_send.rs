mod common;
use axum::http::Method;
use common::*;
use serde_json::json;

on_both_databases! {prepared_workflow,lost_ack,mixed_results,frozen_source,independent_children,two_full_batches,}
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
                    "tabs":{"textTabs":[tab]}}]},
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
    let (_, _, v) = e
        .call(
            "BulkSendV2Send_PostBulkSendRequest",
            Method::POST,
            &path,
            Some(token),
            Some(&json!({"envelopeOrTemplateId":source.to_string()})),
        )
        .await;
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
                &signxline_store::Viewer {
                    user: e.sender_a.id,
                    admin: false,
                },
                id,
                &Default::default(),
            )
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(tabs[0].value, i.to_string());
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
    let payload = &jobs[0].1.payload;
    let id = payload["childId"].as_str().unwrap().parse().unwrap();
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
    for status in ["created", "sent", "sent"] {
        e.faults.set_commit(CommitMode::Unclear);
        let result = signxline_api::jobs::bulk_job(&e.api, payload, false).await;
        e.faults.set_commit(CommitMode::Pass);
        assert!(
            matches!(result, Err(signxline_api::jobs::JobFailure::Retry(_))),
            "{result:?}"
        );
        assert_eq!(e.read_envelope(id).await.status.as_str(), status);
    }
    signxline_api::jobs::bulk_job(&e.api, payload, false)
        .await
        .unwrap();
    assert_eq!(e.envelope_count().await, 2);
    let mut tx = e.store.begin().await.unwrap();
    let mut user = tx.get_user(e.sender_a.id).await.unwrap().unwrap();
    user.status = signxline_store::UserStatus::Disabled;
    tx.upsert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
    signxline_api::jobs::bulk_job(&e.api, &jobs[1].1.payload, false)
        .await
        .unwrap();
    let mut tx = e.store.begin().await.unwrap();
    user.status = signxline_store::UserStatus::Active;
    tx.upsert_user(&user).await.unwrap();
    tx.commit().await.unwrap();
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
    assert_eq!(v["sent"], "1", "{v}");
    assert_eq!(v["failed"], "1");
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
    assert_eq!(status, 201, "{v}");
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
    assert_eq!(v["bulkErrors"][0]["envelopeId"], child.to_string());
}

async fn prepared_workflow() {
    let e = env_pdf().await;
    let t = e.token_a(&e.sender_a).await;
    let source=e.create_envelope(&t,&json!({
    "status":"created","emailSubject":"Review","enforceSignerVisibility":true,
    "workflow":{"workflowSteps":[{"action":"pause_before","triggerOnItem":"routing_order","itemId":1}]},
    "documents":[inline_doc(1,&pdf::letter_hello())],
    "eventNotification":{"url":"https://own.example.test/","events":["recipient-sent"],"eventData":{"version":"restv2.1"}},
    "recipients":{"signers":[{"recipientId":1,"roleName":"Review"}]}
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
            Some(&json!({"expirations":{"expireEnabled":true,"expireAfter":6}})),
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
    for _ in 0..2 {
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
        signxline_api::jobs::bulk_job(&e.api, &job.payload, false)
            .await
            .unwrap();
        let child = job.payload["childId"].as_str().unwrap().parse().unwrap();
        let mut tx = e.store.begin().await.unwrap();
        let w = tx.workflow(e.a.id, child).await.unwrap().unwrap();
        assert!(w.visibility_enabled);
        assert!(w.notification.is_some());
        assert_eq!(tx.load_steps(e.a.id, child).await.unwrap().len(), 1);
        assert!(
            tx.get_event_notification(e.a.id, child)
                .await
                .unwrap()
                .is_some()
        );
        let viewer = signxline_store::Viewer {
            user: e.sender_a.id,
            admin: false,
        };
        let pages = tx.pages(e.a.id, &viewer, source, 1).await.unwrap();
        let copied = tx.pages(e.a.id, &viewer, child, 1).await.unwrap();
        assert_ne!(pages[0].page_id, copied[0].page_id);
        tx.rollback().await.unwrap();
        assert_eq!(e.read_envelope(child).await.status.as_str(), "sent");
    }
}
