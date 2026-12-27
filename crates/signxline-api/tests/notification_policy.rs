mod common;
use axum::http::Method;
use common::*;
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use time::Duration;
on_both_databases! {inline_replaces,neutral_input,default_snapshot,notice_bounds,replace_policy,disabled,inline,due_wins,legacy,}

fn send() -> Value {
    json!({"status":"sent","documents":[inline_doc(1,&pdf::letter_hello())],"recipients":{"signers":[person(1,1)]}})
}
async fn settings(e: &Env, id: EnvelopeId, t: &str, b: Option<Value>) -> Value {
    let op = if b.is_some() {
        (
            "Notification_PutEnvelopesEnvelopeIdNotification",
            Method::PUT,
        )
    } else {
        (
            "Notification_GetEnvelopesEnvelopeIdNotification",
            Method::GET,
        )
    };
    e.on_envelope(op, id, "/notification", t, b.as_ref())
        .await
        .1
}
async fn default_snapshot() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&t, &send()).await;
    assert_eq!(
        settings(&e, id, &t, None).await["expirations"]["expireAfter"],
        "120"
    );
    let mut tx = e.store.begin().await.unwrap();
    let w = tx.workflow(e.a.id, id).await.unwrap().unwrap();
    let deadline = w.released_at.unwrap() + 120 * 86_400_000;
    assert_eq!(w.expires_at, Some(deadline));
    let due = tx.scan_due(deadline, None, 10).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].due_at, deadline);
    tx.rollback().await.unwrap();
    e.clock.set(t0() + Duration::days(120));
    signxline_api::timers::run_due(&e.api, &due[0])
        .await
        .unwrap();
    assert_eq!(
        e.read_envelope(id).await.voided_reason.as_deref(),
        Some("Expired")
    );
}
async fn notice_bounds() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&t, &send()).await;
    let before = e.read_envelope(id).await;
    for b in [
        json!({"reminders":{"reminderFrequency":"-1"}}),
        json!({"expirations":{"expireEnabled":true}}),
        json!({"expirations":{"expireEnabled":true,"expireAfter":3651}}),
        json!({"reminders":{"reminderDelay":3651}}),
        json!({"expirations":{"expireEnabled":true,"expireAfter":"2","expireWarn":2}}),
    ] {
        assert_eq!(
            settings(&e, id, &t, Some(b)).await["errorCode"],
            "INVALID_REQUEST_PARAMETER"
        );
    }
    for k in ["maximumReminderCount", "SMARTREMINDERENABLED"] {
        assert_eq!(
            settings(&e, id, &t, Some(json!({"reminders":{k:true}}))).await["errorCode"],
            "NOT_IMPLEMENTED_IN_THIS_RELEASE"
        );
    }
    assert_eq!(e.read_envelope(id).await, before);
    let mut body = send();
    body["notification"] = json!({"reminders":{"smartReminderEnabled":true}});
    let (status, _, v) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &account_path(e.a.id, "/envelopes"),
            Some(&t),
            Some(&body),
        )
        .await;
    assert_eq!(status, 400);
    assert_eq!(v["errorCode"], "NOT_IMPLEMENTED_IN_THIS_RELEASE");
    assert_eq!(e.envelope_count().await, 1);
}
async fn replace_policy() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&t, &send()).await;
    let t = token_at(&e, 3).await;
    let reminders =
        json!({"reminders":{"reminderEnabled":true,"reminderDelay":"1","reminderFrequency":1}});
    let result = settings(&e, id, &t, Some(reminders)).await;
    assert_eq!(result["reminders"]["reminderDelay"], "1", "{result}");
    let guid = e.read_recipients(id).await[0].recipient_id_guid;
    let mut tx = e.store.begin().await.unwrap();
    let c = tx.notice_cursor(e.a.id, id, guid).await.unwrap().unwrap();
    assert_eq!(c.next_index, 3);
    assert_eq!(c.generation, 2);
    tx.rollback().await.unwrap();
    let b = json!({"EXPIRATIONS":{"expireEnabled":"true","expireAfter":3}});
    let v = settings(&e, id, &t, Some(b)).await;
    assert!(v["errorCode"].is_null(), "{v}");
    assert_eq!(
        e.read_envelope(id).await.voided_reason.as_deref(),
        Some("Expired")
    );
    assert_eq!(
        settings(&e, id, &t, Some(json!({}))).await["errorCode"],
        "ENVELOPE_INVALID_STATUS"
    );
}

async fn token_at(e: &Env, days: i64) -> String {
    let now = t0() + Duration::days(days);
    e.clock.set(now);
    let claims = signxline_oauth::AccessClaims {
        iss: ISS.into(),
        sub: e.sender_a.id,
        scope: "signature".into(),
        iat: now,
        exp: now + Duration::hours(1),
        client_id: signxline_core::IntegrationKeyId::new(),
        jti: signxline_oauth::random::token().expose().into(),
        accounts: vec![e.a.id],
    };
    let key = e.oauth.token_keys.signer().await.unwrap();
    signxline_oauth::token::issue(&key, &claims)
        .unwrap()
        .expose()
        .into()
}
async fn due_wins() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&t, &send()).await;
    let t = token_at(&e, 120).await;
    let v = settings(
        &e,
        id,
        &t,
        Some(json!({"expirations":{"expireEnabled":true,"expireAfter":"365"}})),
    )
    .await;
    assert_eq!(v["errorCode"], "ENVELOPE_INVALID_STATUS");
    assert_eq!(
        e.read_envelope(id).await.voided_reason.as_deref(),
        Some("Expired")
    );
}
async fn disabled() {
    let e = env_with(signxline_api::ApiConfig {
        default_expiry_days: 0,
        ..Default::default()
    })
    .await;
    let t = e.token_a(&e.sender_a).await;
    let mut body = send();
    body["NOTIFICATION"] = json!({"useAccountDefaults":true,"expirations":{"expireEnabled":"true","expireAfter":"2"},"reminders":{"reminderEnabled":true}});
    let id = e.create_envelope(&t, &body).await;
    let v = settings(&e, id, &t, None).await;
    assert_eq!(v["useAccountDefaults"], "true");
    assert_eq!(v["expirations"]["expireEnabled"], "false");
    assert_eq!(v["reminders"]["reminderEnabled"], "false");
    let mut tx = e.store.begin().await.unwrap();
    assert_eq!(
        tx.workflow(e.a.id, id).await.unwrap().unwrap().expires_at,
        None
    );
}
async fn inline() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let mut body = send();
    body["status"] = json!("created");
    let id = e.create_envelope(&t, &body).await;
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    let b = json!({"NoTiFiCaTiOn":{"expirations":{"expireEnabled":true,"EXPIREAFTER":7,"expireWarn":"1"}}});
    let (status, v) = e.on_envelope(op.clone(), id, "", &t, Some(&b)).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(
        settings(&e, id, &t, None).await["expirations"]["expireAfter"],
        "7"
    );
    let t = token_at(&e, 5).await;
    let (status, v) = e
        .on_envelope(op.clone(), id, "", &t, Some(&json!({"status":"sent"})))
        .await;
    assert_eq!(status, 200, "{v}");
    let (_, v) = e.on_envelope(op, id, "", &t, Some(&b)).await;
    assert_eq!(v["errorCode"], "ENVELOPE_INVALID_STATUS");
    let mut tx = e.store.begin().await.unwrap();
    let w = tx.workflow(e.a.id, id).await.unwrap().unwrap();
    assert_eq!(
        w.expires_at,
        Some((t0() + Duration::days(12)).unix_timestamp() * 1000)
    );
}
async fn legacy() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&t, &send()).await;
    // Simulate the absence of notification state before upgrade.
    let sql = "DELETE FROM workflow_due; DELETE FROM notice_cursor; DELETE FROM workflow; UPDATE envelope SET policy_version=0;";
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
    for input in [
        None,
        Some(json!({})),
        Some(json!({"useAccountDefaults":true})),
    ] {
        let v = settings(&e, id, &t, input).await;
        assert_eq!(v["expirations"]["expireEnabled"], "false", "{v}");
    }
}

async fn neutral_input() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    for v in [
        json!(null),
        json!(false),
        json!("false"),
        json!(""),
        json!([]),
        json!({}),
        json!({"expirations":{"expireEnabled":false}}),
    ] {
        let mut body = send();
        body["notification"] = v;
        let id = e.create_envelope(&t, &body).await;
        assert_eq!(
            settings(&e, id, &t, None).await["expirations"]["expireAfter"],
            "120"
        );
    }
    let id = e.create_envelope(&t, &send()).await;
    settings(
        &e,
        id,
        &t,
        Some(json!({"expirations":{"expireEnabled":true,"expireAfter":2}})),
    )
    .await;
    assert_eq!(
        settings(&e, id, &t, Some(json!({}))).await["expirations"]["expireAfter"],
        "120"
    );
}

/// An object that sets something replaces a draft's settings, even if only with
/// what is off. A placeholder changes nothing.
async fn inline_replaces() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let mut body = send();
    body["status"] = json!("created");
    body["notification"] = json!({"reminders":{"reminderEnabled":true,"reminderDelay":2},"expirations":{"expireEnabled":true,"expireAfter":3}});
    let id = e.create_envelope(&t, &body).await;
    let put = async |b: Value| {
        let op = ("Envelopes_PutEnvelope", Method::PUT);
        let (status, v) = e.on_envelope(op, id, "", &t, Some(&b)).await;
        assert_eq!(status, 200, "{v}");
        let v = settings(&e, id, &t, None).await;
        (
            v["reminders"]["reminderEnabled"].clone(),
            v["expirations"]["expireAfter"].clone(),
        )
    };
    for nothing in [
        json!(null),
        json!({}),
        json!("false"),
        json!({"reminders":null}),
        json!({"reminders":{"reminderDelay":""}}),
    ] {
        let kept = put(json!({"notification":nothing})).await;
        assert_eq!(kept, (json!("true"), json!("3")));
    }
    let own = json!({"reminders":{"reminderEnabled":"false"},"expirations":{"expireEnabled":true,"expireAfter":3}});
    let read = put(json!({"notification":own})).await;
    assert_eq!(read, (json!("false"), json!("3")));
    let off = json!({"reminders":{"reminderEnabled":"false","smartReminderEnabled":"false"}});
    let read = put(json!({"notification":off})).await;
    assert_eq!(read, (json!("false"), json!("120")));
    put(json!({"status":"sent"})).await;
    let mut tx = e.store.begin().await.unwrap();
    let far = (t0() + Duration::days(200)).unix_timestamp() * 1000;
    let due = tx.scan_due(far, None, 10).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].key.kind, "expiry");
    assert_eq!(due[0].due_at, far - 80 * 86_400_000);
}
