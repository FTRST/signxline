mod common;
use axum::http::Method;
use common::{Env, account_path, env_built, on_both_databases, on_postgres};
use serde_json::{Value, json};
on_both_databases! {
    name_change, primary_change, additional_change, additional_removed, check_change, format_change,
    disabled, absent, restored, forms, planned, limit, refusals, two_writers, roles, other_kinds,
    provider_returns, embedded, phone_gate, draft_loses_provider, workflow_filter, older_refusals,
}

async fn enabled() -> Env {
    env_built(Default::default(), |s| s.sms = Some(true)).await
}
fn number() -> Value {
    json!({"countryCode":"+1","number":"415-555-0100"})
}
fn sms() -> Value {
    json!({"recipientId":"1","name":"Jo","deliveryMethod":"SMS","phoneNumber":number()})
}
fn email() -> Value {
    json!({"recipientId":"1","name":"Jo","email":"jo@example.org"})
}
fn both() -> Value {
    let mut r = email();
    r["additionalNotifications"] =
        json!([{"secondaryDeliveryMethod":"SMS","phoneNumber":number()}]);
    r
}
fn definition(r: Value) -> Value {
    json!({"status":"sent","emailSubject":"Review","documents":[common::inline_doc(1,&common::pdf::letter_hello())],"recipients":{"signers":[r]}})
}
async fn change(r: Value, mut patch: Value, auth: u32, link: u32) {
    let e = enabled().await;
    let t = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&t, &definition(r)).await;
    patch["recipientId"] = json!("1");
    let (s, v) = e
        .on_envelope(
            ("Recipients_PutRecipients", Method::PUT),
            id,
            "/recipients",
            &t,
            Some(&json!({"signers":[patch]})),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let r = &e.read_recipients(id).await[0];
    assert_eq!((r.auth_version, r.link_version), (auth, link), "{v}");
    if patch.get("additionalNotifications").is_some() {
        assert_eq!(
            r.also.is_some(),
            patch["additionalNotifications"].as_array().unwrap().len() == 1
        )
    }
}
async fn name_change() {
    change(sms(), json!({"name":"Sam"}), 2, 1).await
}
async fn primary_change() {
    let mut p = sms();
    p["phoneNumber"]["number"] = json!("4155550101");
    change(sms(), p, 2, 2).await
}
async fn additional_change() {
    change(email(), both(), 1, 1).await
}
async fn additional_removed() {
    change(both(), json!({"additionalNotifications":[]}), 1, 1).await
}
fn old() -> Value {
    json!({"requireIdLookup":"true","idCheckConfigurationName":"SMS Auth $","smsAuthentication":{"senderProvidedNumbers":["4155550100"]}})
}
async fn check_change() {
    change(email(), old(), 2, 1).await
}
async fn format_change() {
    let mut p = sms();
    p["phoneNumber"]["number"] = json!("(415) 555 0100");
    change(sms(), p, 1, 1).await
}
async fn create(e: &Env, b: Value) -> (u16, Value) {
    let t = e.token_a(&e.sender_a).await;
    let (s, _, v) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &account_path(e.a.id, "/envelopes"),
            Some(&t),
            Some(&b),
        )
        .await;
    (s.as_u16(), v)
}
async fn disabled() {
    let e = enabled().await;
    e.set_settings(&json!({"allowSMSDelivery":"false"})).await;
    assert_eq!(create(&e, definition(sms())).await.0, 400)
}
async fn absent() {
    let e = common::env().await;
    assert_eq!(e.settings().await["allowSMSDelivery"], "false");
    assert_eq!(create(&e, definition(sms())).await.0, 400)
}
async fn restored() {
    let e = enabled().await;
    e.set_settings(&json!({"allowSMSDelivery":"false"})).await;
    e.set_settings(&json!({"allowSMSDelivery":"true"})).await;
    assert_eq!(create(&e, definition(sms())).await.0, 201);
    let queued = e.faults.mails();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].kind, signxline_core::mail::MailKind::Invitation);
    assert_eq!(queued[0].channel, signxline_store::Channel::Sms);
}
async fn planned() {
    let e = enabled().await;
    let mut d = definition(sms());
    d["workflow"] = json!({"scheduledSending":{"rules":[{"delay":"1:00:00"}]}});
    let id = e.create_envelope(&e.token_a(&e.sender_a).await, &d).await;
    e.set_settings(&json!({"allowSMSDelivery":"false"})).await;
    e.clock.advance(time::Duration::HOUR);
    let mut tx = e.store.begin().await.unwrap();
    let all = tx.scan_due(i64::MAX, None, 9).await.unwrap();
    drop(tx);
    Box::pin(signxline_api::timers::run_due(
        &e.api,
        all.iter().find(|d| d.key.kind == "dispatch").unwrap(),
    ))
    .await
    .unwrap();
    assert_eq!(
        e.read_envelope(id).await.status,
        signxline_core::envelope::EnvelopeStatus::Created
    );
    assert_eq!(
        e.faults.mails()[0].kind,
        signxline_core::mail::MailKind::NotSent
    );
}
async fn limit() {
    let e = enabled().await;
    for n in [10, 11] {
        let mut d = definition(sms());
        d["recipients"]["signers"] = Value::Array(
            (1..=n)
                .map(|i| {
                    let mut r = sms();
                    r["recipientId"] = json!(i.to_string());
                    r
                })
                .collect(),
        );
        let (s, v) = create(&e, d).await;
        assert_eq!(s, if n == 10 { 201 } else { 400 }, "{v}")
    }
}
async fn forms() {
    let e = enabled().await;
    let t = e.token_a(&e.sender_a).await;
    let (s, _, v) = e
        .call(
            "AccountIdentityVerification_GetAccountIdentityVerification",
            Method::GET,
            &account_path(e.a.id, "/identity_verification"),
            Some(&t),
            None,
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let workflow = &v["identityVerification"][0]["workflowId"];
    for check in [
        old(),
        json!({"requireIdLookup":"true","idCheckConfigurationName":"Phone Auth $","phoneAuthentication":{"senderProvidedNumbers":["+14155550100"]}}),
        json!({"identityVerification":{"workflowId":workflow,"inputOptions":[{"name":"phone_number_list","valueType":"PhoneNumberList","phoneNumberList":[number()]}]}}),
    ] {
        let mut r = sms();
        r.as_object_mut()
            .unwrap()
            .extend(check.as_object().unwrap().clone());
        let id = e.create_envelope(&t, &definition(r)).await;
        let (s, v) = e
            .on_envelope(
                ("Recipients_GetRecipients", Method::GET),
                id,
                "/recipients",
                &t,
                None,
            )
            .await;
        assert_eq!(s, 200, "{v}");
        let got = &v["signers"][0];
        assert_eq!(got["phoneNumber"], number());
        for (k, want) in check.as_object().unwrap() {
            assert_eq!(&got[k], want)
        }
    }
}
async fn refusals() {
    let e = enabled().await;
    for (field, v) in [
        ("deliveryMethod", json!("fax")),
        ("phoneNumber", json!({"number":"0"})),
        ("identityVerification", json!({"workflowId":"unknown"})),
        ("additionalNotifications", json!([{}, {}])),
    ] {
        let mut r = sms();
        r[field] = v;
        let (s, b) = create(&e, definition(r)).await;
        assert_eq!(s, 400, "{b}");
        assert!(b.to_string().contains(field), "{b}")
    }
}

async fn two_writers() {
    let e = enabled().await;
    let t = e.token_a(&e.sender_a).await;
    let mut d = definition(sms());
    d["status"] = json!("created");
    let person = |i: u32| {
        let mut r = sms();
        r["recipientId"] = json!(i.to_string());
        r
    };
    d["recipients"]["signers"] = Value::Array((1..=9).map(person).collect());
    let id = e.create_envelope(&t, &d).await;
    let barrier = tokio::sync::Barrier::new(2);
    let add = async |i| {
        let body = json!({"signers":[person(i)]});
        barrier.wait().await;
        e.on_envelope(
            ("Recipients_PostRecipients", Method::POST),
            id,
            "/recipients",
            &t,
            Some(&body),
        )
        .await
        .0
        .as_u16()
    };
    let (a, b) = tokio::join!(add(10), add(11));
    assert_eq!((a.min(b), a.max(b)), (201, 400));
    assert_eq!(e.read_recipients(id).await.len(), 10);
}
async fn roles() {
    let e = enabled().await;
    let t = e.token_a(&e.sender_a).await;
    let mut r = sms();
    r["roleName"] = json!("reader");
    r.as_object_mut()
        .unwrap()
        .extend(old().as_object().unwrap().clone());
    let mut d = definition(r);
    d["status"] = json!("created");
    d["name"] = json!("Read");
    let (s, _, v) = e
        .call(
            "Templates_PostTemplates",
            Method::POST,
            &account_path(e.a.id, "/templates"),
            Some(&t),
            Some(&d),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    for replace in [false, true] {
        let mut role = json!({"roleName":"reader"});
        if replace {
            role["deliveryMethod"] = json!("email");
            role["email"] = json!("jo@example.org");
            role["requireIdLookup"] = json!("false");
        }
        let id = e
            .create_envelope(
                &t,
                &json!({"status":"sent","templateId":v["templateId"],"templateRoles":[role]}),
            )
            .await;
        let row = &e.read_recipients(id).await[0];
        assert_eq!(row.phone.is_some(), !replace);
        assert_eq!(row.check.is_some(), !replace);
    }
}
async fn other_kinds() {
    let e = enabled().await;
    let t = e.token_a(&e.sender_a).await;
    for list in ["carbonCopies", "certifiedDeliveries"] {
        let mut d = definition(email());
        let mut r = sms();
        r["recipientId"] = json!("2");
        d["recipients"][list] = json!([r]);
        let id = e.create_envelope(&t, &d).await;
        assert_eq!(
            e.read_recipients(id)
                .await
                .iter()
                .filter(|r| r.phone.is_some())
                .count(),
            1
        );
    }
}
fn provider(e: &mut Env, sms: Option<bool>) {
    e.app = axum::Router::new();
    std::sync::Arc::get_mut(&mut e.api).unwrap().sms = sms;
    e.app = signxline_api::router(e.api.clone());
}
async fn provider_returns() {
    let mut e = enabled().await;
    e.set_settings(&json!({"allowPhoneAuthentication":"false"}))
        .await;
    provider(&mut e, None);
    e.set_settings(&e.settings().await).await;
    assert_eq!(e.settings().await["allowSMSDelivery"], "false");
    assert_eq!(create(&e, definition(sms())).await.0, 400);
    provider(&mut e, Some(false));
    let settings = e.settings().await;
    assert_eq!(settings["allowSMSDelivery"], "true");
    assert_eq!(settings["allowPhoneAuthentication"], "false");
    assert_eq!(create(&e, definition(sms())).await.0, 201);
}

async fn embedded() {
    let e = enabled().await;
    let t = e.token_a(&e.sender_a).await;
    let mut r = sms();
    r["clientUserId"] = json!("here");
    let id = e.create_envelope(&t, &definition(r)).await;
    let guid = e.read_recipients(id).await[0].recipient_id_guid;
    for (key, v) in [("userId", json!(guid)), ("userName", json!("Jo"))] {
        let body = json!({"authenticationMethod":"Password","clientUserId":"here","returnUrl":"https://app.example/back",(key):v});
        let (s, v) = e
            .on_envelope(
                ("Views_PostEnvelopeRecipientView", Method::POST),
                id,
                "/views/recipient",
                &t,
                Some(&body),
            )
            .await;
        assert_eq!(s, 201, "{v}");
    }
    assert!(e.faults.mails().is_empty());
}

async fn phone_gate() {
    use signxline_api::{
        ApiError,
        write::{Fresh, Target, WriteError},
    };
    let mut e = enabled().await;
    let t = e.token_a(&e.sender_a).await;
    let mut r = email();
    r.as_object_mut()
        .unwrap()
        .extend(old().as_object().unwrap().clone());
    let id = e.create_envelope(&t, &definition(r)).await;
    let writer = common::signer_writer(&e, id, 1).await;
    for sms in [Some(true), None] {
        provider(&mut e, sms);
        let target = Target::new(&e.api, &writer, id, None);
        assert!(matches!(
            Fresh::load_for_signer(&target).await,
            Err(WriteError::Refused(ApiError::UserLacksPermissions))
        ));
    }
}

async fn draft_loses_provider() {
    let mut e = enabled().await;
    let t = e.token_a(&e.sender_a).await;
    let mut d = definition(sms());
    d["status"] = json!("created");
    let id = e.create_envelope(&t, &d).await;
    for (sms, expected) in [(None, 400), (Some(false), 200)] {
        provider(&mut e, sms);
        let (s, v) = e
            .on_envelope(
                ("Envelopes_PutEnvelope", Method::PUT),
                id,
                "",
                &t,
                Some(&json!({"status":"sent"})),
            )
            .await;
        assert_eq!(s, expected, "{v}");
        if expected == 400 {
            assert!(v.to_string().contains("deliveryMethod"), "{v}")
        }
    }
}
async fn workflow_filter() {
    let mut e = enabled().await;
    let t = e.token_a(&e.admin_a).await;
    for (sms, status, count) in [
        (Some(false), "active", 1),
        (Some(true), "deactivated", 0),
        (None, "all", 0),
    ] {
        provider(&mut e, sms);
        let path = account_path(
            e.a.id,
            &format!("/identity_verification?identity_verification_workflow_status={status}"),
        );
        let (s, _, v) = e
            .call(
                "AccountIdentityVerification_GetAccountIdentityVerification",
                Method::GET,
                &path,
                Some(&t),
                None,
            )
            .await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["identityVerification"].as_array().unwrap().len(), count);
    }
}
async fn older_refusals() {
    let e = enabled().await;
    for field in ["recordVoicePrint", "recipMayProvideNumber"] {
        let mut r = email();
        r["requireIdLookup"] = json!("true");
        r["idCheckConfigurationName"] = json!("Phone Auth $");
        r["phoneAuthentication"] = json!({"senderProvidedNumbers":["4155550100"],(field):"true"});
        let (s, v) = create(&e, definition(r)).await;
        assert_eq!(s, 400, "{v}");
        assert!(v.to_string().contains(field), "{v}");
    }
}
