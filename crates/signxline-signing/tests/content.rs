//! The signing session's reading routes.
mod common;
use common::rest::{on_both_databases, on_postgres};

on_both_databases! {
    blank_brand_company, use_brand_names_the_company,
    the_old_hash_stays_without_a_brand,
    a_changed_disclosure_is_shown_again,
    deletion_clears_sent_and_voided,
    simultaneous_continue,
    one_word_name,
    blank_disclosure,
    default_disclosure,
    late_disclosure,
    busy_text,
    disclosure_is_recorded,
    continue_delivers,
    steps_cannot_be_skipped,
    certified_delivery_waits_for_finalize,
    certified_read_only_survives_void,
    another_person_accepts_again,
    wire_examples_and_only_own_fields,
    language_follows_the_browser,
    denied_pairs_at_each_step,
    declined_cannot_read,
    code_required_before_reading,
}

use axum::http::{Method, StatusCode};
use common::{Answer, Browser, Signing, signer, signing};
use serde_json::{Value, json};

async fn call(s: &Signing, b: &Browser, path: &str, body: Option<Value>) -> Answer {
    s.page(
        if body.is_some() {
            Method::POST
        } else {
            Method::GET
        },
        &format!("/signing/api/sessions/{}{path}", b.id),
        Some(&b.cookie),
        body.as_ref(),
    )
    .await
}
async fn start(s: &Signing) -> (signxline_core::EnvelopeId, Browser) {
    let id = s.sent(vec![signer(1, 1)]).await;
    (id, s.enter("link", &s.invitation().await).await)
}
async fn disclosure_is_recorded() {
    let s = signing().await;
    s.disclosure(json!({"esignText":"Read me"})).await;
    let (id, b) = start(&s).await;
    let d = call(&s, &b, "/disclosure", None).await.body;
    assert_eq!(d["text"], "Read me");
    assert_eq!(d["language"], "en");
    assert_eq!(
        call(&s, &b, "/disclosure", Some(json!({"hash":"old"})))
            .await
            .error(),
        "conflict"
    );
    let accepted = call(&s, &b, "/disclosure", Some(json!({"hash":d["hash"]}))).await;
    assert_eq!(accepted.body["step"], "overview", "{accepted:?}");
    let row = s.recipients(id).await.remove(0).disclosure.unwrap();
    assert_eq!(row["hash"], d["hash"]);
    assert_eq!(row["language"], "en");
    assert_eq!(row["ip"], "192.0.2.7");
    assert!(row["time"].is_string());
    assert_eq!(s.count(id, "disclosure_accepted").await, 1);
}
async fn continue_delivers() {
    let s = signing().await;
    let (id, b) = start(&s).await;
    for _ in 0..2 {
        let answer = call(&s, &b, "/continue", Some(json!({}))).await;
        assert_eq!(answer.body["step"], "fields", "{answer:?}");
    }
    assert_eq!(s.count(id, "delivered").await, 1);
    assert_eq!(
        s.recipients(id).await[0].user_agent.as_deref(),
        Some("Test browser")
    );
    assert_eq!(
        b.opened.body["state"]["envelope"]["documents"][0]["withoutText"],
        Value::Null
    );
    for path in [
        "/documents/2/pages/1/text",
        "/documents/2/pages/1/image?width=480",
    ] {
        assert_eq!(call(&s, &b, path, None).await.status, StatusCode::NOT_FOUND);
    }
    assert_eq!(
        s.recipients(id).await[0].delivery_ip.as_deref(),
        Some("192.0.2.7")
    );
    let content = call(&s, &b, "/content", None).await;
    assert_eq!(
        content.body["documents"][0]["pages"][0]["hasText"], false,
        "{content:?}"
    );
    assert_eq!(
        call(&s, &b, "/documents/1/pages/1/text", None).await.body,
        json!({"text":""})
    );
    for width in [480, 960, 1600] {
        let response = call(
            &s,
            &b,
            &format!("/documents/1/pages/1/image?width={width}"),
            None,
        )
        .await;
        assert_eq!(response.status, StatusCode::OK);
        assert!(
            response.headers["cache-control"]
                .to_str()
                .unwrap()
                .split(',')
                .any(|directive| directive.trim() == "no-store")
        );
    }
}
async fn steps_cannot_be_skipped() {
    let s = signing().await;
    s.disclosure(json!({"esignAgreement":"Read me"})).await;
    s.sent(vec![signer(1, 1)]).await;
    let token = s.invitation().await;
    let b = s.enter("link", &token).await;
    s.sent(vec![signer(2, 1)]).await;
    let other = s.enter("link", &s.invitation().await).await;
    for (path, body) in [
        ("/continue", Some(json!({}))),
        ("/content", None),
        ("/documents/1/pages/1/text", None),
        ("/documents/1/pages/1/image?width=480", None),
        ("/disclosure", None),
        ("/disclosure", Some(json!({"hash":"x"}))),
    ] {
        if path != "/disclosure" {
            assert_eq!(
                call(&s, &b, path, body.clone()).await.error(),
                "wrong_step",
                "{path}"
            );
        }
        let wrong = Browser {
            id: b.id.clone(),
            cookie: other.cookie.clone(),
            opened: s.look(&b).await,
        };
        assert_eq!(
            call(&s, &wrong, path, body).await.error(),
            "session_over",
            "{path}"
        );
    }
}

async fn certified_delivery_waits_for_finalize() {
    certified(false).await;
}
async fn certified_read_only_survives_void() {
    certified(true).await;
}
async fn certified(pending: bool) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let s = signing().await;
    let pdf = common::rest::pdf::pdf(&[common::rest::pdf::Page::default()]);
    let mut body = json!({
        "status":"sent","emailSubject":"Read",
        "documents":[{"documentId":"1","name":"read.pdf","documentBase64":STANDARD.encode(pdf)}],
        "recipients":{"certifiedDeliveries":[signer(1,1)]}
    });
    if pending {
        body["recipients"]["signers"] = json!([signer(2, 2)]);
    }
    let made = s.rest(Method::POST, "/envelopes", &body).await;
    let id = made["envelopeId"].as_str().unwrap().parse().unwrap();
    let link = s.invitation().await;
    let b = s.enter("link", &link).await;
    assert_eq!(
        b.opened.body["state"]["envelope"]["documents"][0]["withoutText"],
        Value::Null
    );
    let result = call(&s, &b, "/continue", Some(json!({}))).await;
    assert_eq!(result.body["step"], "read_only", "{result:?}");
    assert_eq!(s.count(id, "completed").await, 0);
    assert_eq!(
        call(&s, &b, "/documents/1/pages/1/text", None).await.body["text"],
        "Hello"
    );
    assert_eq!(s.open("link", &link).await.body["state"]["step"], "done");
    if pending {
        s.void(id).await;
        assert_eq!(s.look(&b).await.body["step"], "read_only");
        assert_eq!(call(&s, &b, "/content", None).await.status, 200);
    }
}

async fn another_person_accepts_again() {
    let s = signing().await;
    s.disclosure(json!({"esignAgreement":"Read"})).await;
    let (id, b) = start(&s).await;
    let d = call(&s, &b, "/disclosure", None).await.body;
    assert_eq!(
        call(&s, &b, "/disclosure", Some(json!({"hash":d["hash"]})))
            .await
            .body["step"],
        "overview"
    );
    let mut person = signer(1, 1);
    person["email"] = json!("other@example.test");
    s.change(id, person).await;
    let view = s.view(id, &[]).await;
    assert_eq!(
        s.enter("view", &view).await.opened.body["state"]["step"],
        "disclosure"
    );
}

async fn wire_examples_and_only_own_fields() {
    use signxline_core::fields::FieldKind;
    let s = signing().await;
    let mut one = signer(1, 1);
    let mut other = signer(2, 2);
    let mut tabs = json!({});
    for (i, kind) in FieldKind::ALL.into_iter().enumerate() {
        let mut t = json!({"documentId":"1","pageNumber":"1","xPosition":"100","yPosition":(50+25*i).to_string(),"tabLabel":kind.type_name()});
        match kind {
            FieldKind::RadioGroup => {
                t = json!({"documentId":"1","groupName":"group","radios":[{"pageNumber":"1","xPosition":"100","yPosition":"450","value":"a"},{"pageNumber":"1","xPosition":"150","yPosition":"450","value":"b"}]})
            }
            FieldKind::List => {
                t["listItems"] = json!([{"text":"First","value":"1"},{"text":"Second","value":"2"}])
            }
            FieldKind::Text => t["value"] = json!("Before"),
            FieldKind::Note => t["value"] = json!("A note"),
            FieldKind::Company => {
                t["value"] = json!("Company");
                t["locked"] = json!("true");
            }
            FieldKind::Checkbox => t["selected"] = json!("true"),
            FieldKind::Numerical => t["validationType"] = json!("currency"),
            _ => {}
        }
        tabs[kind.list_name()] = json!([t]);
    }
    one["tabs"] = tabs;
    other["tabs"] = json!({"textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10","tabLabel":"private","value":"private"}]});
    s.sent(vec![one, other]).await;
    let b = s.enter("link", &s.invitation().await).await;
    assert_eq!(
        call(&s, &b, "/continue", Some(json!({}))).await.body["step"],
        "fields"
    );
    let c = call(&s, &b, "/content", None).await.body;
    assert!(!c.to_string().contains("private"));
    let fields = c["fields"].as_array().unwrap();
    assert_eq!(fields.len(), 18);
    let mut clear = None;
    for (i, f) in fields.iter().enumerate() {
        let kind = f["kind"].as_str().unwrap();
        let id = f["id"].as_str().unwrap();
        let value = &c["values"][id];
        assert_eq!(value["seq"], 0);
        match kind {
            "text" => {
                assert_eq!(value["value"], "Before");
                clear = Some(id);
            }
            "checkbox" => assert_eq!(value["value"], true),
            "company" => assert_eq!(f["locked"], true),
            "radioGroup" | "list" => assert!(value["value"].is_null()),
            _ => {}
        }
        let mut example = f.clone();
        example["id"] = json!(uuid::Uuid::from_u128(i as u128 + 1));
        if kind == "radioGroup" {
            for j in 0..2 {
                assert_eq!(example["options"][j], example["places"][j]["option"]);
                uuid::Uuid::parse_str(example["options"][j].as_str().unwrap()).unwrap();
                let id = json!(uuid::Uuid::from_u128(100 + j as u128));
                example["options"][j] = id.clone();
                example["places"][j]["option"] = id;
            }
        }
        let bytes = std::fs::read(format!("tests/fields/{kind}.json")).unwrap();
        assert_eq!(example, serde_json::from_slice::<Value>(&bytes).unwrap());
    }
    let grant = s.grant(&b).await;
    let mut tx = s.env.store.begin().await.unwrap();
    let id = clear.unwrap();
    let saved = tx
        .put_signing_value(
            &grant,
            s.state.api.session_idle,
            common::start(),
            id.parse().unwrap(),
            3,
            None,
        )
        .await
        .unwrap();
    assert_eq!(saved, signxline_store::Save::Saved);
    tx.commit().await.unwrap();
    let next = call(&s, &b, "/content", None).await.body;
    assert_eq!(next["values"][id], json!({"seq":3,"value":null}));
    assert_eq!(next["revision"], c["revision"]);
}

async fn language_follows_the_browser() {
    use axum::{
        body::Body,
        http::{Request, header},
    };
    let s = signing().await;
    s.disclosure(json!({"esignAgreement":"Original"})).await;
    s.rest(
        Method::PUT,
        "/consumer_disclosure/de",
        &json!({"esignText":"Deutsch"}),
    )
    .await;
    let (_, b) = start(&s).await;
    let req = Request::builder()
        .uri(format!("/signing/api/sessions/{}/disclosure", b.id))
        .header(header::HOST, common::HOST)
        .header(header::COOKIE, &b.cookie)
        .header(header::ACCEPT_LANGUAGE, "es, de-AT;q=0.8, en;q=0.5")
        .body(Body::empty())
        .unwrap();
    let shown = s.request(req).await.body;
    assert_eq!(shown["language"], "de");
    s.disclosure(json!({"esignAgreement":"Changed"})).await;
    assert_eq!(
        call(&s, &b, "/disclosure", Some(json!({"hash":shown["hash"]})))
            .await
            .error(),
        "conflict"
    );
}

async fn leave(s: &Signing, b: &Browser, step: &str) {
    assert_eq!(s.look(b).await.body["step"], step);
    assert_eq!(
        call(s, b, "/later", Some(json!({}))).await.body["step"],
        "later",
        "{step}"
    );
    assert_eq!(s.look(b).await.status, 401);
}

async fn denied(s: &Signing, b: &Browser, step: &str) {
    assert_eq!(s.look(b).await.body["step"], step);
    if step != "fields" {
        let r = s
            .page(
                Method::PUT,
                &format!(
                    "/signing/api/sessions/{}/values/00000000-0000-0000-0000-000000000001",
                    b.id
                ),
                Some(&b.cookie),
                Some(&json!({"seq":1,"value":null})),
            )
            .await;
        assert_eq!(r.error(), "wrong_step", "{step}");
    }
    for (route, body, allowed) in [
        (
            "/signatures/00000000-0000-0000-0000-000000000001",
            None,
            matches!(step, "fields" | "read_only"),
        ),
        (
            "/signatures/signature?method=drawn",
            Some(json!({})),
            step == "fields",
        ),
        (
            "/finish",
            Some(json!({"revision":"old","values":{}})),
            matches!(step, "fields" | "done" | "voided" | "declined"),
        ),
        (
            "/decline",
            Some(json!({"reason":"why"})),
            matches!(step, "overview" | "fields" | "disclosure"),
        ),
        ("/disclosure", None, step == "disclosure"),
        (
            "/disclosure",
            Some(json!({"hash":"stale"})),
            step == "disclosure",
        ),
        (
            "/continue",
            Some(json!({})),
            matches!(step, "overview" | "fields"),
        ),
        ("/content", None, matches!(step, "fields" | "read_only")),
        (
            "/documents/1/pages/1/text",
            None,
            matches!(step, "fields" | "read_only"),
        ),
        (
            "/documents/1/pages/1/image?width=480",
            None,
            matches!(step, "fields" | "read_only"),
        ),
    ] {
        if !allowed {
            let answer = call(s, b, route, body).await;
            assert_eq!(
                (answer.status, answer.error()),
                (StatusCode::CONFLICT, "wrong_step"),
                "{step} {route}"
            );
        }
    }
}
async fn denied_pairs_at_each_step() {
    use signxline_core::envelope::RecipientStatus;
    let s = signing().await;
    let id = s.sent(vec![signer(1, 1)]).await;
    let link = s.invitation().await;
    let b = s.enter("link", &link).await;
    let waiting = s.enter("link", &link).await;
    let other = s.enter("link", &link).await;
    denied(&s, &b, "overview").await;
    leave(&s, &other, "overview").await;
    s.set_first(id, |r| r.status = RecipientStatus::Created)
        .await;
    denied(&s, &b, "waiting").await;
    leave(&s, &waiting, "waiting").await;
    s.set_first(id, |r| r.status = RecipientStatus::Sent).await;
    s.disclosure(json!({"esignAgreement":"Read"})).await;
    denied(&s, &b, "disclosure").await;
    leave(&s, &s.enter("link", &link).await, "disclosure").await;
    s.disclosure(json!({"mustAgreeToEsign":"false"})).await;
    call(&s, &b, "/continue", Some(json!({}))).await;
    denied(&s, &b, "fields").await;
    leave(&s, &s.enter("link", &link).await, "fields").await;
    s.set_first(id, |r| r.status = RecipientStatus::Completed)
        .await;
    denied(&s, &b, "done").await;
    leave(&s, &b, "done").await;
    let (id, b) = start(&s).await;
    s.void(id).await;
    denied(&s, &b, "voided").await;
    leave(&s, &b, "voided").await;
    let view = s.view(id, &[]).await;
    let read = s.enter("view", &view).await;
    denied(&s, &read, "read_only").await;
    leave(&s, &read, "read_only").await;
}

async fn declined_cannot_read() {
    use signxline_core::envelope::EnvelopeStatus;
    let s = signing().await;
    let (id, b) = start(&s).await;
    let mut tx = s.env.store.begin().await.unwrap();
    let viewer = s.env.admin_viewer();
    let mut row = tx
        .get_envelope(
            s.env.a.id,
            id,
            &viewer,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap()
        .unwrap();
    row.status = EnvelopeStatus::Declined;
    assert!(
        tx.update_envelope_if_version(s.env.a.id, &viewer, &row, row.version)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    denied(&s, &b, "declined").await;
    leave(&s, &b, "declined").await;
}

async fn code_required_before_reading() {
    let s = signing().await;
    let mut person = signer(1, 1);
    person["accessCode"] = json!("right");
    s.sent(vec![person]).await;
    let link = s.invitation().await;
    let b = s.enter("link", &link).await;
    denied(&s, &b, "access_code").await;
    leave(&s, &s.enter("link", &link).await, "access_code").await;
    for _ in 0..5 {
        s.code(&b, "wrong").await;
    }
    denied(&s, &b, "locked").await;
    leave(&s, &b, "locked").await;
}
async fn late_disclosure() {
    let s = signing().await;
    let (_, b) = start(&s).await;
    call(&s, &b, "/continue", Some(json!({}))).await;
    s.disclosure(json!({"esignText":"Read"})).await;
    let d = call(&s, &b, "/disclosure", None).await.body;
    assert_eq!(
        call(&s, &b, "/disclosure", Some(json!({"hash":d["hash"]})))
            .await
            .body["step"],
        "fields"
    );
}
async fn busy_text() {
    use common::rest::renderer::{ScriptedRenderer, run_local};
    use signxline_api::render::{Call, RenderError, RenderFailure};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let count = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let worker = ScriptedRenderer::new(move |r| {
        if r.calls != [Call::Text] {
            return Ok(run_local(r));
        }
        let request = seen.fetch_add(1, Ordering::Relaxed);
        if request == 0 {
            return Err(RenderError {
                at: 0,
                failure: RenderFailure::Busy,
            });
        }
        let mut out = common::rest::renderer::empty_output();
        out.replies.push(signxline_api::render::Reply::Text(vec![
            if request == 1 { " � " } else { "Readable" }.into(),
        ]));
        Ok(out)
    });
    let s = common::signing_with(common::URL, |a| a.renderer = worker).await;
    let id = s.sent(vec![signer(1, 1)]).await;
    let b = s.enter("view", &s.view(id, &[]).await).await;
    call(&s, &b, "/continue", Some(json!({}))).await;
    assert_eq!(count.load(Ordering::Relaxed), 0);
    for expected in [false, false, true] {
        assert_eq!(
            call(&s, &b, "/content", None).await.body["documents"][0]["pages"][0]["hasText"],
            expected
        );
    }
}
async fn simultaneous_continue() {
    let s = signing().await;
    let (id, b) = start(&s).await;
    let go = || call(&s, &b, "/continue", Some(json!({})));
    let r = s
        .after_commit(2, go(), async {
            assert_eq!(go().await.body["step"], "fields");
        })
        .await;
    assert_eq!(r.body["step"], "fields", "{r:?}");
    assert_eq!(s.count(id, "delivered").await, 1);
}
async fn one_word_name() {
    let s = signing().await;
    let mut one = signer(1, 1);
    one["name"] = json!("Signer");
    one["tabs"] = json!({"lastNameTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10"}]});
    s.sent(vec![one]).await;
    let b = s.enter("link", &s.invitation().await).await;
    call(&s, &b, "/continue", Some(json!({}))).await;
    let c = call(&s, &b, "/content", None).await.body;
    assert_eq!(
        c["values"][c["fields"][0]["id"].as_str().unwrap()]["value"],
        ""
    );
}
async fn default_disclosure() {
    let s = common::with_default_disclosure(common::URL, |_| {}).await;
    let (_, b) = start(&s).await;
    let d = call(&s, &b, "/disclosure", None).await;
    assert_eq!(
        d.body["text"],
        signxline_api::disclosure::placeholder().esign_text.unwrap()
    );
    for flag in ["enableEsign", "mustAgreeToEsign"] {
        s.disclosure(json!({(flag):"false","esignText":"Read"}))
            .await;
        assert_eq!(s.look(&b).await.body["step"], "overview");
    }
}
async fn blank_disclosure() {
    let s = signing().await;
    s.disclosure(json!({"esignText":"  "})).await;
    let (id, b) = start(&s).await;
    for body in [None, Some(json!({"hash":""}))] {
        assert_eq!(call(&s, &b, "/disclosure", body).await.status, 500);
    }
    assert_eq!(s.count(id, "disclosure_accepted").await, 0);
}

#[tokio::test]
async fn questions_for_editable_fields() {
    let s = signing().await;
    let mut one = signer(1, 1);
    let mut tabs = json!({});
    for (i, (list, label, tip)) in [
        ("textTabs", "code", "Your code"),
        ("checkboxTabs", "terms", "  "),
        ("companyTabs", "company", "Employer"),
        ("dateSignedTabs", "day", "Ignore"),
        ("emailAddressTabs", "address", "Ignore"),
        ("noteTabs", "note", "Ignore"),
        ("titleTabs", "", ""),
    ]
    .into_iter()
    .enumerate()
    {
        let mut tab = json!({"documentId":"1","pageNumber":"1","xPosition":"50","yPosition":(50+i*40).to_string(),"tabLabel":label,"tooltip":tip});
        if list == "companyTabs" {
            tab["locked"] = json!("true");
            tab["value"] = json!("Fixed");
        }
        if list == "noteTabs" {
            tab["value"] = json!("Read");
        }
        tabs[list] = json!([tab]);
    }
    one["tabs"] = tabs;
    s.sent(vec![one]).await;
    let b = s.enter("link", &s.invitation().await).await;
    call(&s, &b, "/continue", Some(json!({}))).await;
    let c = call(&s, &b, "/content", None).await.body;
    let questions: Vec<_> = c["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["label"].as_str().unwrap())
        .collect();
    assert_eq!(
        questions,
        [
            "Your code",
            "terms",
            "company",
            "day",
            "address",
            "note",
            "title"
        ]
    );
}
async fn branded(s: &Signing) -> String {
    let v = s
        .rest(
            Method::POST,
            "/brands",
            &json!({"brandName":"Signing","brandCompany":"Example","isSigningDefault":"true"}),
        )
        .await;
    s.disclosure(json!({"useBrand":"true","esignText":"Read","companyName":"Other"}))
        .await;
    format!("/brands/{}", v["brands"][0]["brandId"].as_str().unwrap())
}
async fn blank_brand_company() {
    let s = signing().await;
    let path = branded(&s).await;
    s.rest(Method::PUT, &path, &json!({"brandCompany":"   "}))
        .await;
    let (_, b) = start(&s).await;
    assert_eq!(
        call(&s, &b, "/disclosure", None).await.body["company"],
        "Other"
    );
}
async fn use_brand_names_the_company() {
    let s = signing().await;
    branded(&s).await;
    let (id, b) = start(&s).await;
    let d = call(&s, &b, "/disclosure", None).await.body;
    assert_eq!(d["company"], "Example");
    call(&s, &b, "/disclosure", Some(json!({"hash":d["hash"]}))).await;
    assert_eq!(
        s.recipients(id).await[0].disclosure.as_ref().unwrap()["company"],
        "Example"
    );
}
async fn the_old_hash_stays_without_a_brand() {
    let s = signing().await;
    s.disclosure(json!({"useBrand":true,"esignText":"Read"}))
        .await;
    let (_, b) = start(&s).await;
    assert_eq!(
        call(&s, &b, "/disclosure", None).await.body["hash"],
        "9b9a8d05a7ec353bda84f9c1bb3178c299de3001b5e970508ddc889c487f92ca"
    );
}
async fn a_changed_disclosure_is_shown_again() {
    let s = signing().await;
    let path = branded(&s).await;
    let (_, b) = start(&s).await;
    let d = call(&s, &b, "/disclosure", None).await.body;
    s.rest(Method::PUT, &path, &json!({"brandCompany":"Changed"}))
        .await;
    assert_eq!(
        call(&s, &b, "/disclosure", Some(json!({"hash":d["hash"]})))
            .await
            .error(),
        "conflict"
    );
    assert_eq!(
        call(&s, &b, "/disclosure", None).await.body["company"],
        "Changed"
    );
}

async fn deletion_clears_sent_and_voided() {
    let s = signing().await;
    let path = branded(&s).await;
    let open = s.sent(vec![signer(1, 1)]).await;
    let finished = s.sent(vec![signer(1, 1)]).await;
    s.void(finished).await;
    for id in [open, finished] {
        assert!(s.env.read_envelope(id).await.brand.is_some());
    }
    s.rest(Method::DELETE, &path, &json!({})).await;
    for id in [open, finished] {
        assert!(s.env.read_envelope(id).await.brand.is_none());
    }
}
