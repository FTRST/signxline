mod common;
#[allow(dead_code)]
#[path = "common/gates.rs"]
mod gates;
use axum::http::Method;
use common::*;
use serde_json::{Value, json};
use signxline_core::{envelope::EnvelopeStatus, quotas::Quotas};
use time::Duration;

on_both_databases! {headers,race,envelope_limit,recipient_limit,held,scheduled,delayed,signing,storage,users,hourly_calls,burst_calls,shared_calls,calls_at_once,bulk,}

async fn set(e: &Env, field: &str, n: Option<u32>) {
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.a.id).await.unwrap();
    tx.set_quota(&lock, field, Some(n)).await.unwrap();
    tx.commit().await.unwrap();
}
fn body(status: &str) -> Value {
    json!({"status":status,"emailSubject":"Quota","documents":[inline_doc(1,&pdf::letter_hello())],"recipients":{"signers":[person(1,1)]}})
}
async fn post(e: &Env, b: &Value) -> Value {
    let t = e.token_a(&e.sender_a).await;
    e.call(
        "Envelopes_PostEnvelopes",
        Method::POST,
        &account_path(e.a.id, "/envelopes"),
        Some(&t),
        Some(b),
    )
    .await
    .2
}
async fn envelope_limit() {
    Box::pin(send_limit("envelopes_per_month")).await;
}
async fn recipient_limit() {
    Box::pin(send_limit("recipients_per_day")).await;
}
async fn send_limit(field: &str) {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    set(&e, field, Some(0)).await;
    let id = e.create_envelope(&t, &body("created")).await;
    let put = async || {
        e.on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            id,
            "",
            &t,
            Some(&json!({"status":"sent"})),
        )
        .await
    };
    assert_eq!(put().await.1["errorCode"], "ENVELOPE_ALLOWANCE_EXCEEDED");
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Created);
    set(&e, field, Some(1)).await;
    assert_eq!(put().await.0, 200);
    assert_eq!(
        post(&e, &body("sent")).await["errorCode"],
        "ENVELOPE_ALLOWANCE_EXCEEDED"
    );
    assert_eq!(e.envelope_count().await, 1);
    set(&e, field, None).await;
    e.create_envelope(&t, &body("sent")).await;
}
async fn held() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    set(&e, "envelopes_per_month", Some(0)).await;
    let mut b = body("sent");
    b["workflow"] = json!({"workflowStatus":"paused"});
    let id = e.create_envelope(&t, &b).await;
    let resume = async || {
        e.on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            id,
            "",
            &t,
            Some(&json!({"workflow":{"workflowStatus":"in_progress"}})),
        )
        .await
    };
    assert_eq!(resume().await.1["errorCode"], "ENVELOPE_ALLOWANCE_EXCEEDED");
    set(&e, "envelopes_per_month", Some(1)).await;
    assert_eq!(resume().await.0, 200);
}
async fn scheduled() {
    let w = json!({"scheduledSending":{"rules":[{"delay":"1:00:00"}]}});
    Box::pin(timer("dispatch", w)).await;
}
async fn delayed() {
    let w = json!({"workflowSteps":[{"action":"pause_before","triggerOnItem":"routing_order","itemId":1,"delayedRouting":{"rules":[{"delay":"1:00:00"}]}}]});
    Box::pin(timer("delay", w)).await;
}
async fn timer(kind: &str, w: Value) {
    let e = env().await;
    set(&e, "recipients_per_day", Some(0)).await;
    let mut b = body("sent");
    b["workflow"] = w;
    let id = e.create_envelope(&e.token_a(&e.sender_a).await, &b).await;
    e.clock.advance(Duration::HOUR);
    let row = e
        .store
        .begin()
        .await
        .unwrap()
        .scan_due(i64::MAX, None, 100)
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.key.kind == kind)
        .unwrap();
    Box::pin(signxline_api::timers::run_due(&e.api, &row))
        .await
        .unwrap();
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Created);
}
async fn signing() {
    let e = env().await;
    let id = e
        .create_envelope(&e.token_a(&e.sender_a).await, &body("sent"))
        .await;
    for (field, _) in Quotas::default().fields() {
        set(&e, field, Some(0)).await;
    }
    Box::pin(gates::finish_first(&e, id)).await;
    assert_eq!(e.read_recipients(id).await[0].status.as_str(), "completed");
}
async fn storage() {
    let e = env().await;
    let mut b = body("created");
    b["documents"] = json!([inline_doc(1, &pdf(1048576))]);
    set(&e, "storage_mib", Some(0)).await;
    assert_eq!(post(&e, &b).await["errorCode"], "STORAGE_LIMIT_EXCEEDED");
    set(&e, "storage_mib", Some(1)).await;
    let t = e.token_a(&e.sender_a).await;
    e.create_envelope(&t, &b).await;
    assert_eq!(
        post(&e, &body("created")).await["errorCode"],
        "STORAGE_LIMIT_EXCEEDED"
    );
    set(&e, "storage_mib", None).await;
    e.create_envelope(&t, &body("created")).await;
}
async fn users() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let used = e
        .store
        .begin()
        .await
        .unwrap()
        .users_in_use(e.a.id)
        .await
        .unwrap();
    let invite = async |i: u32| {
        let (status, _, v) = e.call("Users_PostUsers",Method::POST,&account_path(e.a.id,"/users"),Some(&t),Some(&json!({"newUsers":[{"userName":"One","email":format!("a{i}@example.org")},{"userName":"Two","email":format!("b{i}@example.org")}]}))).await;
        assert_eq!(status, 201);
        v
    };
    set(&e, "users", Some(0)).await;
    assert_eq!(
        invite(1).await["newUsers"][0]["errorDetails"]["errorCode"],
        "USER_LIMIT_EXCEEDED"
    );
    set(&e, "users", Some(used as u32 + 1)).await;
    let v = invite(2).await;
    assert!(v["newUsers"][0]["userId"].is_string(), "{v}");
    assert_eq!(
        v["newUsers"][1]["errorDetails"]["errorCode"],
        "USER_LIMIT_EXCEEDED"
    );
    set(&e, "users", None).await;
    assert!(invite(3).await["newUsers"][1]["userId"].is_string());
}
async fn hourly_calls() {
    Box::pin(calls(
        "api_calls_per_hour",
        "x-ratelimit-remaining",
        "HOURLY_APIINVOCATION_LIMIT_EXCEEDED",
    ))
    .await;
}
async fn burst_calls() {
    Box::pin(calls(
        "api_calls_per_30_seconds",
        "x-burstlimit-remaining",
        "BURST_APIINVOCATION_LIMIT_EXCEEDED",
    ))
    .await;
}
async fn calls(field: &str, header: &str, code: &str) {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let get = async || {
        e.send(
            REST_HOST,
            Method::GET,
            &account_path(e.a.id, ""),
            Some(&t),
            None,
        )
        .await
    };
    assert!(!get().await.1.contains_key(header));
    assert_eq!(e.api.api_calls()[&e.a.id], 1);
    set(&e, field, Some(1)).await;
    let (s, h, b) = get().await;
    assert_eq!(s, 200);
    assert_eq!(h[header], "0");
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["billingPeriodEnvelopesSent"], "0");
    assert!(v.get("seatsAllowed").is_none());
    let (s, h, b) = get().await;
    assert_eq!(s, 429);
    assert_eq!(e.api.api_calls()[&e.a.id], 3);
    assert_eq!(
        serde_json::from_slice::<Value>(&b).unwrap()["errorCode"],
        code
    );
    e.clock.advance(Duration::seconds(
        h["retry-after"].to_str().unwrap().parse().unwrap(),
    ));
    let t = e.token_a(&e.sender_a).await;
    let get = async || {
        e.send(
            REST_HOST,
            Method::GET,
            &account_path(e.a.id, ""),
            Some(&t),
            None,
        )
        .await
    };
    assert_eq!(get().await.0, 200);
    set(&e, field, Some(0)).await;
    assert_eq!(get().await.0, 429);
    assert_eq!(e.api.api_calls()[&e.a.id], 5);
}
/// Two processes on one database share the account's calls: together they
/// are let through exactly as often as the limit says (D-0367).
async fn shared_calls() {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    set(&e, "api_calls_per_hour", Some(25)).await;
    let apps = [e.app.clone(), e.other_process()];
    let mut passed = 0;
    let mut refused = 0;
    for i in 0..60 {
        let req = Request::builder()
            .uri(account_path(e.a.id, ""))
            .header("host", REST_HOST)
            .header("authorization", format!("Bearer {t}"))
            .body(Body::empty())
            .unwrap();
        let res = apps[i % 2].clone().oneshot(req).await.unwrap();
        match res.status().as_u16() {
            200 => passed += 1,
            429 => refused += 1,
            s => panic!("{s}"),
        }
    }
    // Calls left in one process's block are the only ones lost.
    assert!(passed <= 25, "{passed}");
    assert!(passed >= 25 - 8, "{passed}");
    assert_eq!(passed + refused, 60);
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
async fn bulk() {
    let e = env_pdf().await;
    let t = e.token_a(&e.sender_a).await;
    let batch = submit(&e, &t, 2).await;
    set(&e, "envelopes_per_month", Some(1)).await;
    for (_, job) in e.faults.enqueued("bulk.copy") {
        Box::pin(signxline_api::jobs::bulk_job(&e.api, &job.payload, false))
            .await
            .unwrap();
    }
    let path = account_path(
        e.a.id,
        &format!("/bulk_send_batch/{}", batch["batchId"].as_str().unwrap()),
    );
    let v = e
        .call(
            "BulkSendV2Batch_GetBulkSendBatchStatus",
            Method::GET,
            &path,
            Some(&t),
            None,
        )
        .await
        .2;
    assert_eq!(v["failed"], "1", "{v}");
    assert_eq!(e.envelope_count().await, 2);
}

async fn race() {
    let e = env_pdf_with(|state| state.quotas.envelopes_per_month = Some(1)).await;
    let b = body("sent");
    let (a, b) = tokio::join!(Box::pin(post(&e, &b)), Box::pin(post(&e, &b)));
    let results = [a, b];
    assert_eq!(
        results
            .iter()
            .filter(|v| v["envelopeId"].is_string())
            .count(),
        1,
        "{results:?}"
    );
    assert_eq!(
        results
            .iter()
            .filter(|v| v["errorCode"] == "ENVELOPE_ALLOWANCE_EXCEEDED")
            .count(),
        1,
        "{results:?}"
    );
    assert_eq!(e.envelope_count().await, 1);
    assert_eq!(
        e.store
            .begin()
            .await
            .unwrap()
            .send_usage(e.a.id, t0().date())
            .await
            .unwrap(),
        (1, 1)
    );
    e.clock.advance(Duration::days(31));
    e.create_envelope(&e.token_a(&e.sender_a).await, &body("sent"))
        .await;
}

async fn headers() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    set(&e, "api_calls_per_hour", Some(2)).await;
    set(&e, "api_calls_per_30_seconds", Some(1)).await;
    let get = async |id| {
        e.send(
            REST_HOST,
            Method::GET,
            &account_path(id, ""),
            Some(&t),
            None,
        )
        .await
    };
    let (status, h, _) = get(e.b.id).await;
    assert_eq!(status, 401);
    assert!(!h.contains_key("x-ratelimit-limit"));
    let (status, h, _) = e
        .send(
            REST_HOST,
            Method::GET,
            &account_path(e.a.id, "/envelopes/bad"),
            Some(&t),
            None,
        )
        .await;
    assert!(status.is_client_error());
    assert_eq!(h["x-ratelimit-limit"], "2");
    assert_eq!(h["x-ratelimit-remaining"], "1");
    assert_eq!(h["x-ratelimit-reset"], "1800003600");
    assert_eq!(h["x-burstlimit-limit"], "1");
    let (status, h, _) = get(e.a.id).await;
    assert_eq!(status, 429);
    assert_eq!(h["retry-after"], "30");
    e.clock.advance(Duration::seconds(30));
    let (status, h, _) = get(e.a.id).await;
    assert_eq!(status, 429);
    assert_eq!(h["retry-after"], "3570");
    for field in ["api_calls_per_hour", "api_calls_per_30_seconds"] {
        set(&e, field, None).await;
    }
    let (status, h, _) = get(e.a.id).await;
    assert_eq!(status, 200);
    assert!(!h.contains_key("x-ratelimit-limit"));
    assert!(!h.contains_key("x-burstlimit-limit"));
}
/// Requests that arrive together in one process share one block: a second
/// process can still call (#153 review).
async fn calls_at_once() {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    set(&e, "api_calls_per_hour", Some(800)).await;
    let req = || {
        Request::builder()
            .uri(account_path(e.a.id, ""))
            .header("host", REST_HOST)
            .header("authorization", format!("Bearer {t}"))
            .body(Body::empty())
            .unwrap()
    };
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..16 {
        tasks.spawn(e.app.clone().oneshot(req()));
    }
    while let Some(res) = tasks.join_next().await {
        assert_eq!(res.unwrap().unwrap().status(), 200);
    }
    let res = e.other_process().oneshot(req()).await.unwrap();
    assert_eq!(res.status(), 200);
    let left: i64 = res.headers()["x-ratelimit-remaining"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    // One block for each process, at most 50 calls each.
    assert!(left >= 800 - 100, "{left}");
}
