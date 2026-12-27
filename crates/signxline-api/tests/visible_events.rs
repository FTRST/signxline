mod common;

use axum::http::Method;
use common::POSTGRES;
use common::{env, inline_doc, on_both_databases, on_postgres, pdf, person, t0};
use serde_json::json;
use signxline_connect::Attempt;
use signxline_connect::{Client, ConnectConfig, Deliverer, Lease, sign::signature};
use signxline_core::{SecretPurpose, connect::UserFilter};
use signxline_store::{CONNECT_DELIVER_KIND, ConnectConfigRow, HmacKeyRow};
use std::time::Duration;
use uuid::Uuid;
on_both_databases! {restricted_retry,older_event,}
async fn restricted_retry() {
    exercise(true).await
}
async fn older_event() {
    exercise(false).await
}

async fn exercise(initially: bool) {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id=e.create_envelope(&token,&json!({"status":"sent","emailSubject":"PRIVATE","documents":[inline_doc(1,&pdf(100))],"recipients":{"signers":[person(1,1)]}})).await;
    let mut tx = e.store.begin().await.unwrap();
    if initially {
        let mut row = tx.workflow(e.a.id, id).await.unwrap().unwrap();
        row.generation += 1;
        row.visibility_enabled = true;
        tx.put_workflow(&row).await.unwrap();
    }
    let url = |path: &str| format!("https://receiver.example.test{path}");
    let mut settings = json!({"url":url("/first"),"events":["envelope-voided"],"include_data":["tabs","documents"],"include_documents":true,"include_certificate":true,"include_void_reason":true,"include_hmac":true,"requires_acknowledgement":true});
    let cfg = ConnectConfigRow {
        account_id: e.a.id,
        connect_id: 0,
        name: "events".into(),
        enabled: true,
        users: UserFilter {
            all: true,
            ..Default::default()
        },
        settings: settings.clone(),
        generation: 1,
        created_at: t0(),
        updated_at: t0(),
    };
    tx.insert_connect_config(&cfg, 5).await.unwrap().unwrap();
    assert!(
        tx.insert_event_notification(e.a.id, id, &settings)
            .await
            .unwrap()
    );
    let key = Uuid::new_v4();
    let secret = e
        .ring
        .seal_secret(SecretPurpose::ConnectHmac, &key.to_string(), b"key");
    assert!(
        tx.insert_hmac_key(
            &HmacKeyRow {
                id: key,
                account_id: e.a.id,
                secret,
                prefix: "k".into(),
                created_at: t0()
            },
            2
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    let (status, v) = e
        .on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            id,
            "",
            &token,
            Some(&json!({"status":"voided","voidedReason":"PRIVATE"})),
        )
        .await;
    assert_eq!(status, 200, "{v}");
    let jobs = e
        .store
        .claim_jobs(
            "worker",
            &[CONNECT_DELIVER_KIND],
            10,
            Duration::from_secs(3600),
        )
        .await
        .unwrap();
    assert_eq!(jobs.len(), 2);
    let mut tx = e.store.begin().await.unwrap();
    for job in &jobs {
        let did = job.payload["deliveryId"].as_str().unwrap().parse().unwrap();
        let d = tx.get_delivery(e.a.id, did).await.unwrap().unwrap();
        assert_eq!(d.restricted, initially);
        assert_eq!(d.snapshot_id.is_none(), initially);
    }
    let mut policy = tx.workflow(e.a.id, id).await.unwrap().unwrap();
    policy.generation += 1;
    policy.visibility_enabled = !initially;
    tx.put_workflow(&policy).await.unwrap();
    tx.commit().await.unwrap();

    let cfg = ConnectConfig::default();
    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = requests.clone();
    let client = Client::new(&cfg).unwrap().with_receiver(move |request| {
        let mut got = captured.lock().unwrap();
        got.push(request);
        if got.len() <= 2 {
            Attempt::Failed {
                status: Some(502),
                error: "retry".into(),
            }
        } else {
            Attempt::Delivered(200)
        }
    });
    let worker = Deliverer::new(client, &cfg);
    e.faults
        .forbid_delivery_reads
        .store(true, std::sync::atomic::Ordering::SeqCst);
    // Keep the event inside the worker's age limit independently of the fixture clock.
    for attempt in 0..2 {
        settings["url"] = json!(url(if attempt == 0 { "/first" } else { "/retry" }));
        settings["include_data"] = if attempt == 0 {
            json!(["tabs", "documents"])
        } else {
            json!(["recipients", "tabs"])
        };
        if let Ok(url) = POSTGRES.try_with(Clone::clone) {
            let pool = sqlx::PgPool::connect(&url).await.unwrap();
            sqlx::query("UPDATE connect_delivery SET occurred_at=CURRENT_TIMESTAMP")
                .execute(&pool)
                .await
                .unwrap();
            for sql in [
                "UPDATE connect_config SET settings=$1",
                "UPDATE envelope_event_notification SET settings=$1",
            ] {
                sqlx::query(sql)
                    .bind(&settings)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            pool.close().await;
        } else {
            let url = format!(
                "sqlite://{}",
                e.blob_dir.parent().unwrap().join("db.sqlite").display()
            );
            let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
            sqlx::query("UPDATE connect_delivery SET occurred_at=unixepoch()*1000")
                .execute(&pool)
                .await
                .unwrap();
            for sql in [
                "UPDATE connect_config SET settings=?",
                "UPDATE envelope_event_notification SET settings=?",
            ] {
                sqlx::query(sql)
                    .bind(settings.to_string())
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            pool.close().await;
        }
        for job in &jobs {
            let lease = Lease {
                job: job.id,
                token: job.lease.as_deref().unwrap(),
            };
            let result = worker
                .deliver(&*e.api.store, &e.api.blobs, &e.ring, &job.payload, lease)
                .await;
            if attempt == 0 {
                assert!(
                    matches!(result, Err(signxline_connect::DeliverError::Retry(_))),
                    "{result:?}"
                );
            } else {
                assert_eq!(result, Ok(Some(signxline_store::DeliveryStatus::Delivered)));
            }
        }
    }
    let got = requests.lock().unwrap();
    assert_eq!(got.len(), 4);
    for (i, request) in got.iter().enumerate() {
        assert_eq!(
            request.url().path(),
            if i < 2 { "/first" } else { "/retry" }
        );
        assert_eq!(
            request.headers()["x-docusign-signature-1"],
            signature(b"key", request.body().unwrap().as_bytes().unwrap())
        );
        let body: serde_json::Value =
            serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(body["retryCount"], i / 2);
        assert_eq!(body["data"]["summaryOmitted"], true);
        assert_eq!(body["data"]["documentsOmitted"], true);
        assert!(body["data"].get("envelopeSummary").is_none());
        assert!(!body.to_string().contains("PRIVATE"));
    }
}
