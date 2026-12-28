mod common;
use axum::http::Method;
use common::*;
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use time::Duration;
on_both_databases! {inline_replaces,neutral_input,default_snapshot,notice_bounds,replace_policy,disabled,inline,due_wins,legacy,account_defaults_apply,the_envelopes_own_values_win,own_reminders_with_the_accounts_expiry,drafts_follow_the_account,sent_envelopes_keep_theirs,reminders_alone_keep_the_deadline,nothing_given,an_unset_account_follows_the_operator,}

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

/// Expiry after 30 days with a warning 5 days before; reminders after 2 days,
/// then every 3.
fn account_defaults() -> Value {
    json!({"accountNotification": {
        "expirations": {"expireEnabled": true, "expireAfter": 30, "expireWarn": 5},
        "reminders": {"reminderEnabled": true, "reminderDelay": 2, "reminderFrequency": 3},
    }})
}

fn shown(expiry: [&str; 3], reminders: [&str; 3]) -> (Value, Value) {
    let [enabled, after, warn] = expiry;
    let expiry = json!({"expireEnabled": enabled, "expireAfter": after, "expireWarn": warn});
    let [enabled, delay, every] = reminders;
    let reminders =
        json!({"reminderEnabled": enabled, "reminderDelay": delay, "reminderFrequency": every});
    (expiry, reminders)
}

/// What the envelope's notification shows.
async fn read(e: &Env, id: EnvelopeId, t: &str) -> (Value, Value) {
    let v = settings(e, id, t, None).await;
    (v["expirations"].clone(), v["reminders"].clone())
}

const REMINDED: [&str; 3] = ["true", "2", "3"];
const SILENT: [&str; 3] = ["false", "0", "0"];

/// The kinds of the timers of the envelope, with their days from `t0`.
async fn timers(e: &Env, id: EnvelopeId) -> Vec<(String, i64)> {
    let mut tx = e.store.begin().await.unwrap();
    let far = (t0() + Duration::days(4000)).unix_timestamp() * 1000;
    let due = tx.scan_due(far, None, 100).await.unwrap();
    let start = t0().unix_timestamp() * 1000;
    let mut found: Vec<_> = due
        .into_iter()
        .filter(|d| d.key.envelope == id)
        .map(|d| (d.key.kind, (d.due_at - start) / 86_400_000))
        .collect();
    found.sort();
    found
}

async fn account_defaults_apply() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    e.set_settings(&account_defaults()).await;
    // It says that reminders are there, and they are.
    assert_eq!(e.settings().await["allowReminders"], "true");
    for notification in [
        json!(null),
        json!({}),
        // Its other fields don't count then.
        json!({"useAccountDefaults": true, "expirations": {"expireEnabled": true, "expireAfter": 2}}),
    ] {
        let mut body = send();
        body["notification"] = notification;
        let id = e.create_envelope(&t, &body).await;
        assert_eq!(read(&e, id, &t).await, shown(["true", "30", "5"], REMINDED));
        let due = [("expiry".to_owned(), 30), ("reminder".to_owned(), 2)];
        assert_eq!(timers(&e, id).await, due);
    }
    // Only a warning, and then no expiry at all.
    let off = json!({"accountNotification": {"reminders": {"reminderEnabled": false}}});
    e.set_settings(&off).await;
    let id = e.create_envelope(&t, &send()).await;
    let due = [("expiry".to_owned(), 30), ("warning".to_owned(), 25)];
    assert_eq!(timers(&e, id).await, due);
    let off = json!({"accountNotification": {"expirations": {"expireEnabled": false}}});
    e.set_settings(&off).await;
    let id = e.create_envelope(&t, &send()).await;
    assert_eq!(read(&e, id, &t).await, shown(SILENT, SILENT));
    assert_eq!(timers(&e, id).await, []);
}

async fn the_envelopes_own_values_win() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    e.set_settings(&account_defaults()).await;
    let mut body = send();
    body["notification"] = json!({
        "useAccountDefaults": false,
        "expirations": {"expireEnabled": true, "expireAfter": 7},
        "reminders": {"reminderEnabled": true, "reminderDelay": 1},
    });
    let id = e.create_envelope(&t, &body).await;
    let own = shown(["true", "7", "0"], ["true", "1", "0"]);
    assert_eq!(read(&e, id, &t).await, own);
    let due = [("expiry".to_owned(), 7), ("reminder".to_owned(), 1)];
    assert_eq!(timers(&e, id).await, due);
}

async fn own_reminders_with_the_accounts_expiry() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    e.set_settings(&account_defaults()).await;
    let expiry = ["true", "30", "5"];
    for (reminders, expected) in [
        (json!({"reminderEnabled": false}), SILENT),
        (
            json!({"reminderEnabled": true, "reminderDelay": 4}),
            ["true", "4", "0"],
        ),
    ] {
        let mut body = send();
        body["notification"] = json!({"reminders": reminders});
        let id = e.create_envelope(&t, &body).await;
        assert_eq!(read(&e, id, &t).await, shown(expiry, expected));
        // The same through the operation, on an envelope that is out.
        let other = e.create_envelope(&t, &send()).await;
        let answer = settings(&e, other, &t, Some(json!({"reminders": reminders}))).await;
        let answer = (answer["expirations"].clone(), answer["reminders"].clone());
        assert_eq!(answer, shown(expiry, expected));
        assert_eq!(read(&e, other, &t).await, answer);
    }
}

async fn drafts_follow_the_account() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let mut plain = send();
    plain["status"] = json!("created");
    let mut asked = plain.clone();
    asked["notification"] = json!({"useAccountDefaults": true});
    let mut own = plain.clone();
    own["notification"] = json!({"reminders": {"reminderEnabled": false}});
    let mut drafts = Vec::new();
    for (body, reminders) in [(plain, REMINDED), (asked, REMINDED), (own, SILENT)] {
        let id = e.create_envelope(&t, &body).await;
        assert_eq!(read(&e, id, &t).await, shown(["true", "120", "0"], SILENT));
        drafts.push((id, reminders));
    }
    e.set_settings(&account_defaults()).await;
    let op = ("Envelopes_PutEnvelope", Method::PUT);
    for (id, reminders) in drafts {
        let expected = shown(["true", "30", "5"], reminders);
        assert_eq!(read(&e, id, &t).await, expected);
        let sent = json!({"status": "sent"});
        let (status, v) = e.on_envelope(op.clone(), id, "", &t, Some(&sent)).await;
        assert_eq!(status, 200, "{v}");
        assert_eq!(read(&e, id, &t).await, expected);
        assert_eq!(timers(&e, id).await[0], ("expiry".to_owned(), 30));
    }
}

async fn sent_envelopes_keep_theirs() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&t, &send()).await;
    let (row, due) = (e.read_envelope(id).await, timers(&e, id).await);
    e.set_settings(&account_defaults()).await;
    assert_eq!(e.read_envelope(id).await, row);
    assert_eq!(timers(&e, id).await, due);
    assert_eq!(read(&e, id, &t).await, shown(["true", "120", "0"], SILENT));
    // Another change of it doesn't bring them either.
    let change = json!({"signers": [{"recipientId": "1", "note": "Hello"}]});
    let op = ("Recipients_PutRecipients", Method::PUT);
    let (status, v) = e
        .on_envelope(op, id, "/recipients", &t, Some(&change))
        .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(timers(&e, id).await, due);
}

async fn an_unset_account_follows_the_operator() {
    let e = env_with(signxline_api::ApiConfig {
        default_expiry_days: 45,
        ..Default::default()
    })
    .await;
    let t = e.token_a(&e.sender_a).await;
    // The echo of the expiry sets nothing.
    let body = json!({"accountNotification": {
        "expirations": {"expireEnabled": "true", "expireAfter": "45", "expireWarn": "0"},
        "reminders": {"reminderEnabled": true, "reminderDelay": 2},
    }});
    e.set_settings(&body).await;
    let id = e.create_envelope(&t, &send()).await;
    let expected = shown(["true", "45", "0"], ["true", "2", "0"]);
    assert_eq!(read(&e, id, &t).await, expected);
    let mut tx = e.store.begin().await.unwrap();
    assert_eq!(
        tx.lock_account_settings(e.a.id).await.unwrap(),
        json!({"version": 1, "notification": {"reminderEnabled": true, "reminderDelay": 2}})
    );
}

/// The account's expiry, or none, with a warning a day before.
async fn set_expiry(e: &Env, days: u16) {
    let expirations = if days == 0 {
        json!({"expireEnabled": false})
    } else {
        json!({"expireEnabled": true, "expireAfter": days, "expireWarn": 1})
    };
    e.set_settings(&json!({"accountNotification": {"expirations": expirations}}))
        .await;
}

/// The deadline that is stored, in days from `t0`.
async fn deadline(e: &Env, id: EnvelopeId) -> Option<i64> {
    let mut tx = e.store.begin().await.unwrap();
    let w = tx.workflow(e.a.id, id).await.unwrap().unwrap();
    let start = t0().unix_timestamp() * 1000;
    w.expires_at.map(|at| (at - start) / 86_400_000)
}

/// Whatever the account's expiry has become since the send.
async fn reminders_alone_keep_the_deadline() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    let own = json!({"expirations": {"expireEnabled": true, "expireAfter": 7, "expireWarn": 2}});
    let reminders = json!({"reminders": {"reminderEnabled": true, "reminderDelay": 3}});
    let asked = ["true", "3", "0"];
    // Shorter, longer, none, and one where there was none.
    for (sent, later) in [(30, 10), (30, 60), (30, 0), (0, 30)] {
        set_expiry(&e, sent).await;
        let plain = e.create_envelope(&t, &send()).await;
        let mut body = send();
        body["notification"] = own.clone();
        let with_own = e.create_envelope(&t, &body).await;
        set_expiry(&e, later).await;

        let days = sent.to_string();
        let account = if sent == 0 {
            ["false", "0", "0"]
        } else {
            ["true", &days, "1"]
        };
        for (id, expiry, days) in [
            (plain, account, (sent != 0).then_some(i64::from(sent))),
            (with_own, ["true", "7", "2"], Some(7)),
        ] {
            let mut due = vec![("reminder".to_owned(), 3)];
            due.extend(days.map(|days| ("expiry".to_owned(), days)));
            due.sort();
            // Again: the first one must not become what was sent.
            for _ in 0..2 {
                let v = settings(&e, id, &t, Some(reminders.clone())).await;
                let answer = (v["expirations"].clone(), v["reminders"].clone());
                assert_eq!(answer, shown(expiry, asked), "{sent} {later}");
                assert_eq!(read(&e, id, &t).await, answer);
                assert_eq!(deadline(&e, id).await, days);
                assert_eq!(timers(&e, id).await, due);
            }
        }
    }
    // Who asks for the account's defaults gets those of today.
    let id = e.create_envelope(&t, &send()).await;
    set_expiry(&e, 20).await;
    settings(&e, id, &t, Some(json!({"useAccountDefaults": true}))).await;
    assert_eq!(deadline(&e, id).await, Some(20));
}

/// The operation reads `{}` as a create does: nothing is asked for.
async fn nothing_given() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    e.set_settings(&account_defaults()).await;
    let own = json!({
        "expirations": {"expireEnabled": true, "expireAfter": 7},
        "reminders": {"reminderEnabled": true, "reminderDelay": 1},
    });
    let empty = [
        json!({}),
        json!({"reminders": {}, "expirations": {"expireAfter": ""}}),
    ];
    let mut draft = send();
    draft["status"] = json!("created");
    let account = shown(["true", "30", "5"], REMINDED);

    let mut drafts = Vec::new();
    for nothing in &empty {
        // As on a create.
        let mut body = draft.clone();
        body["notification"] = nothing.clone();
        let made = e.create_envelope(&t, &body).await;
        let expected = settings(&e, made, &t, None).await;
        let id = e.create_envelope(&t, &draft).await;
        settings(&e, id, &t, Some(own.clone())).await;
        let answer = settings(&e, id, &t, Some(nothing.clone())).await;
        assert_eq!(answer, expected);
        assert_eq!(read(&e, id, &t).await, account);
        drafts.push(id);
    }
    let sent = e.create_envelope(&t, &send()).await;
    let due = timers(&e, sent).await;

    let off = json!({"accountNotification": {"reminders": {"reminderEnabled": false}}});
    e.set_settings(&off).await;
    set_expiry(&e, 10).await;
    // The drafts follow the account still.
    for id in drafts {
        let today = shown(["true", "10", "1"], SILENT);
        assert_eq!(read(&e, id, &t).await, today);
    }
    // What is out goes back to what it was sent with.
    for nothing in empty {
        settings(&e, sent, &t, Some(own.clone())).await;
        assert_eq!(deadline(&e, sent).await, Some(7));
        settings(&e, sent, &t, Some(nothing)).await;
        assert_eq!(read(&e, sent, &t).await, account);
        assert_eq!(timers(&e, sent).await, due);
    }
}
