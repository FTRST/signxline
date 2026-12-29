//! Signing decisions and saved answers.
mod common;
use common::rest::{on_both_databases, on_postgres};

on_both_databases! {
    a_field_of_a_type_that_is_off_is_filled,
    locked_fields_keep_their_value,
    date_format_changes_page_and_pdf,
    adoption_order,
    expired_image,
    lost_save,
    working_revision,
    escaped_value,
    duplicate_choices,
    adoption_limit,
    foreign_cookie,
    tab_race,
    invalid_fields,
    unprintable_fields,
    text_reserve,
    retained_font,
    wire_budget,
    equal_line_breaks,
    tokyo_date,
    signed_view,
    omitted_default,
    omitted_save,
    required_radio,
    radio_flags,
    currency_defaults,
    ambiguous_answers,
    unfinished_values_stay_private,
    finish_twice_is_one_signature,
    finish_names_what_is_missing,
    decline_before_and_after_continue,
    later_and_back,
    only_a_small_png,
    the_adoption_shown_is_the_one_signed,
    cleared_values_are_signed,
    finish_writes_everything_or_nothing,
    another_revision_is_not_signed,
    a_session_that_ended_meanwhile,
    two_devices,
    either_order,
    bad_worker_replies,
    another_signer_declines,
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
async fn setup(tabs: Value) -> (Signing, signxline_core::EnvelopeId, Browser, Value) {
    let s = signing().await;
    let mut one = signer(1, 1);
    one["tabs"] = tabs;
    let id = s.sent(vec![one]).await;
    let b = s.enter("link", &s.invitation().await).await;
    assert_eq!(
        call(&s, &b, "/continue", Some(json!({}))).await.body["step"],
        "fields"
    );
    let c = call(&s, &b, "/content", None).await.body;
    (s, id, b, c)
}
fn text() -> Value {
    json!({"textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10","value":"old","required":"false"}]})
}
async fn finish_twice_is_one_signature() {
    let (s, id, b, c) = setup(text()).await;
    let field = c["fields"][0]["id"].as_str().unwrap();
    let finish = |v: Value| {
        call(
            &s,
            &b,
            "/finish",
            Some(json!({"revision":c["revision"],"values":{(field):v}})),
        )
    };
    let d = s
        .after_commit(2, finish(json!("two")), async {
            assert_eq!(finish(json!("one")).await.body["step"], "done");
        })
        .await;
    let (a, retry) = tokio::join!(finish(json!("one")), finish(json!("two")));
    let tabs = s
        .rest(
            Method::GET,
            &format!("/envelopes/{id}/recipients/1/tabs"),
            &json!({}),
        )
        .await;
    assert_eq!(tabs["textTabs"][0]["value"], "one");
    for r in [a, d, retry, finish(Value::Null).await] {
        assert_eq!(r.body["error"], "session_over", "{r:?}");
    }
    assert!(s.recipients(id).await[0].signed_hash.is_some());
    assert_eq!(s.count(id, "completed").await, 1);
}
async fn finish_names_what_is_missing() {
    let(s,id,b,c)=setup(json!({"signHereTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10"}]})).await;
    for (rev, status) in [(json!("old"), 409), (c["revision"].clone(), 422)] {
        let r = call(&s, &b, "/finish", Some(json!({"revision":rev,"values":{}}))).await;
        assert_eq!(r.status, status);
        if status == 422 {
            assert_eq!(
                r.body,
                json!({"error":"missing_values","fields":[c["fields"][0]["id"]]})
            );
        }
    }
    assert!(s.recipients(id).await[0].signed_hash.is_none());
}
async fn decline_before_and_after_continue() {
    for go in [false, true] {
        common::rest::apart(async {
            let s = signing().await;
            let id = s.sent(vec![signer(1, 1)]).await;
            let b = s.enter("link", &s.invitation().await).await;
            if go {
                call(&s, &b, "/continue", Some(json!({}))).await;
            }
            let r = call(&s, &b, "/decline", Some(json!({"reason":"private reason"}))).await;
            assert_eq!(r.body["step"], "declined", "{r:?}");
            assert_eq!(
                s.recipients(id).await[0].decline_reason.as_deref(),
                Some("private reason")
            );
            assert!(!format!("{:?}", s.trail(id).await).contains("private reason"));
        })
        .await;
    }
}
async fn later_and_back() {
    let (s, id, b, c) = setup(text()).await;
    let f = c["fields"][0]["id"].as_str().unwrap();
    for (seq, status) in [(2, 204), (1, 409)] {
        let r = s
            .page(
                Method::PUT,
                &format!("/signing/api/sessions/{}/values/{f}", b.id),
                Some(&b.cookie),
                Some(&json!({"seq":seq,"value":null})),
            )
            .await;
        assert_eq!(r.status, status, "{r:?}");
        if status == 409 {
            assert_eq!(r.body, json!({"error":"behind","seq":2}));
        }
    }
    let adopted = upload(&s, &b, "signature", png(87)).await.body["id"].clone();
    assert!(adopted.is_string());
    assert_eq!(
        call(&s, &b, "/later", Some(json!({}))).await.status,
        StatusCode::OK
    );
    let next = s.enter("view", &s.view(id, &[]).await).await;
    let restored = call(&s, &next, "/content", None).await.body;
    assert_eq!(restored["values"][f], json!({"seq":2,"value":null}));
    assert_eq!(restored["adopted"]["signature"], adopted);
    let path = format!(
        "/signing/api/sessions/{}/signatures/{}",
        next.id,
        adopted.as_str().unwrap()
    );
    let r = s
        .request_raw(
            axum::http::Request::get(path)
                .header("host", common::HOST)
                .header("cookie", next.cookie)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r.status(), 200);
    assert_eq!(
        axum::body::to_bytes(r.into_body(), 1024).await.unwrap(),
        png(87)
    );
    assert_eq!(s.look(&b).await.status, 401);
}
async fn only_a_small_png() {
    let (s, _, b, _) = setup(text()).await;
    let mut truncated = png(7);
    truncated.pop();
    let mut animation = Vec::new();
    {
        let mut e = png::Encoder::new(&mut animation, 1, 1);
        e.set_animated(1, 0).unwrap();
        e.write_header().unwrap().write_image_data(&[1]).unwrap();
    }
    for bytes in [
        vec![0; 1024 * 1024 + 1],
        vec![0xff, 0xd8, 0xff],
        truncated,
        animation,
        png(0),
    ] {
        assert_eq!(
            upload(&s, &b, "signature", bytes).await.error(),
            "bad_image"
        );
    }
    for (w, h) in [(1601, 1), (1, 601), (60000, 60000)] {
        let mut bytes = Vec::new();
        {
            let e = png::Encoder::new(&mut bytes, w, h);
            drop(e.write_header().unwrap());
        }
        assert_eq!(
            upload(&s, &b, "signature", bytes).await.error(),
            "bad_image"
        );
    }
}
async fn cleared_values_are_signed() {
    let (s, id, b, c) = setup(text()).await;
    let field = c["fields"][0]["id"].as_str().unwrap();
    let r = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{(field):null}})),
    )
    .await;
    assert_eq!(r.body["step"], "done");
    let tabs = s
        .rest(
            Method::GET,
            &format!("/envelopes/{id}/recipients/1/tabs"),
            &json!({}),
        )
        .await;
    assert_eq!(tabs["textTabs"][0]["status"], "signed", "{tabs}");
    assert_ne!(tabs["textTabs"][0]["value"], "old");
}
fn png(alpha: u8) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut e = png::Encoder::new(&mut bytes, 1, 1);
        e.set_color(png::ColorType::Rgba);
        e.write_header()
            .unwrap()
            .write_image_data(&[10, 20, 30, alpha])
            .unwrap();
    }
    bytes
}
async fn upload(s: &Signing, b: &Browser, which: &str, bytes: Vec<u8>) -> Answer {
    s.request(
        axum::http::Request::post(format!(
            "/signing/api/sessions/{}/signatures/{which}?method=drawn",
            b.id
        ))
        .header("host", common::HOST)
        .header("origin", common::URL)
        .header("cookie", &b.cookie)
        .header("x-signxline-signing", "1")
        .header("content-type", "image/png")
        .body(axum::body::Body::from(bytes))
        .unwrap(),
    )
    .await
}
async fn the_adoption_shown_is_the_one_signed() {
    let(s,id,b,c)=setup(json!({"signHereTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10"}]})).await;
    let f = c["fields"][0]["id"].as_str().unwrap();
    let finish = |image: Value| {
        call(
            &s,
            &b,
            "/finish",
            Some(json!({"revision":c["revision"],"values":{(f):{"adopted":image}}})),
        )
    };
    s.sent(vec![signer(2, 1)]).await;
    let stranger = s.enter("link", &s.invitation().await).await;
    call(&s, &stranger, "/continue", Some(json!({}))).await;
    let foreign = upload(&s, &stranger, "signature", png(99)).await;
    assert_eq!(foreign.status, 201);
    assert_eq!(
        finish(foreign.body["id"].clone()).await.error(),
        "invalid_value"
    );
    let a = upload(&s, &b, "signature", png(100)).await;
    assert_eq!(a.status, 201, "{a:?}");
    let wrong = upload(&s, &b, "initials", png(200)).await;
    assert_eq!(wrong.status, 201);
    assert_eq!(
        finish(wrong.body["id"].clone()).await.error(),
        "invalid_value"
    );
    let grant = s.grant(&b).await;
    let mut tx = s.env.store.begin().await.unwrap();
    let original = tx
        .adopted_signatures(&grant.at)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.id.to_string() == a.body["id"])
        .unwrap();
    tx.rollback().await.unwrap();
    let device = s.enter("view", &s.view(id, &[]).await).await;
    let newer = upload(&s, &device, "signature", png(255)).await;
    assert_eq!(newer.status, 201);
    assert_eq!(finish(a.body["id"].clone()).await.body["step"], "done");
    assert_eq!(s.count(id, "signature_adopted").await, 1);
    let mut tx = s.env.store.begin().await.unwrap();
    let rows = tx
        .tabs(
            s.env.a.id,
            &s.env.admin_viewer(),
            id,
            signxline_store::EnvelopeKind::Envelope,
            &Default::default(),
        )
        .await
        .unwrap();
    assert_eq!(rows[0].value, a.body["id"]);
    let rev = c["revision"].as_str().unwrap();
    let revision = std::array::from_fn(|i| u8::from_str_radix(&rev[i * 2..i * 2 + 2], 16).unwrap());
    let expected = signxline_core::fields::signed_hash(
        &revision,
        &[(
            f.parse().unwrap(),
            signxline_core::fields::Value::Adopted(original.id),
        )]
        .into(),
        &[(original.id, original.sha256)].into(),
    );
    tx.rollback().await.unwrap();
    assert_eq!(s.recipients(id).await[0].signed_hash, Some(expected));
}

async fn finish_writes_everything_or_nothing() {
    use std::sync::atomic::Ordering;
    let s = signing().await;
    let mut one = signer(1, 1);
    one["tabs"] = json!({"signHereTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10"}]});
    let id = s.sent(vec![one, signer(2, 2)]).await;
    let b = s.enter("link", &s.invitation().await).await;
    call(&s, &b, "/continue", Some(json!({}))).await;
    let c = call(&s, &b, "/content", None).await.body;
    let f = c["fields"][0]["id"].as_str().unwrap();
    let image = upload(&s, &b, "signature", png(123)).await.body["id"].clone();
    let body = json!({"revision":c["revision"],"values":{(f):{"adopted":image}}});
    let before = s.trail(id).await;
    let rows = s.recipients(id).await;
    for n in 1..=20 {
        s.env.faults.fail_write.store(n, Ordering::SeqCst);
        let r = call(&s, &b, "/finish", Some(body.clone())).await;
        s.env.faults.fail_write.store(0, Ordering::SeqCst);
        if r.status == 200 {
            assert!(n >= 9);
            assert_eq!(s.count(id, "completed").await, 1);
            assert_eq!(s.count(id, "signature_adopted").await, 1);
            assert!(s.recipients(id).await[0].signed_hash.is_some());
            assert_eq!(s.mails().await[0].to, "signer2@example.test");
            return;
        }
        assert!(r.status.is_server_error(), "{n}: {r:?}");
        assert_eq!(s.trail(id).await, before);
        assert_eq!(s.recipients(id).await, rows);
        assert!(s.jobs().await.is_empty());
        let mut tx = s.env.store.begin().await.unwrap();
        let tabs = tx
            .tabs(
                s.env.a.id,
                &s.env.admin_viewer(),
                id,
                signxline_store::EnvelopeKind::Envelope,
                &Default::default(),
            )
            .await
            .unwrap();
        assert_eq!(tabs[0].original_value, None);
        tx.rollback().await.unwrap();
    }
    panic!("never finished")
}

async fn another_revision_is_not_signed() {
    let (s, id, b, c) = setup(text()).await;
    let request = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{}})),
    );
    let r = s
        .after_commit(2, request, async {
            let mut tx = s.env.store.begin().await.unwrap();
            let viewer = s.env.admin_viewer();
            let mut tab = tx
                .tabs(
                    s.env.a.id,
                    &viewer,
                    id,
                    signxline_store::EnvelopeKind::Envelope,
                    &Default::default(),
                )
                .await
                .unwrap()
                .remove(0);
            tab.position.as_mut().unwrap().x += 1;
            assert!(
                tx.update_tab(
                    s.env.a.id,
                    &viewer,
                    id,
                    &tab,
                    signxline_store::Detach::No,
                    signxline_store::EnvelopeKind::Envelope
                )
                .await
                .unwrap()
            );
            tx.commit().await.unwrap();
        })
        .await;
    assert_eq!(r.error(), "conflict", "{r:?}");
    assert!(s.recipients(id).await[0].signed_hash.is_none());
}

async fn save(s: &Signing, b: &Browser, f: &str, seq: u64, v: &str) -> Answer {
    s.page(
        Method::PUT,
        &format!("/signing/api/sessions/{}/values/{f}", b.id),
        Some(&b.cookie),
        Some(&json!({"seq":seq,"value":v})),
    )
    .await
}

async fn a_session_that_ended_meanwhile() {
    for op in 0..3 {
        common::rest::apart(async {
            let (s, id, b, c) = setup(text()).await;
            let grant = s.grant(&b).await;
            let req = async {
                match op {
                    0 => {
                        call(
                            &s,
                            &b,
                            "/finish",
                            Some(json!({"revision":c["revision"],"values":{}})),
                        )
                        .await
                    }
                    1 => save(&s, &b, c["fields"][0]["id"].as_str().unwrap(), 1, "bad").await,
                    _ => upload(&s, &b, "signature", png(200)).await,
                }
            };
            let r = s
                .after_commit(2, req, async {
                    assert_eq!(call(&s, &b, "/later", Some(json!({}))).await.status, 200)
                })
                .await;
            assert_eq!(r.status, 401, "{r:?}");
            assert!(s.recipients(id).await[0].signed_hash.is_none());
            let mut tx = s.env.store.begin().await.unwrap();
            assert!(tx.saved_answers(&grant.at).await.unwrap().is_empty());
            assert!(tx.adopted_signatures(&grant.at).await.unwrap().is_empty());
            tx.rollback().await.unwrap();
        })
        .await;
    }
}

async fn two_devices() {
    let (s, id, b, c) = setup(text()).await;
    let other = s.enter("view", &s.view(id, &[]).await).await;
    let f = c["fields"][0]["id"].as_str().unwrap();
    for (device, seq, v) in [(&b, 1, "first"), (&other, 2, "private")] {
        assert_eq!(save(&s, device, f, seq, v).await.status, 204);
    }
    for path in ["form_data", "recipients/1/tabs"] {
        let rest = s
            .rest(Method::GET, &format!("/envelopes/{id}/{path}"), &json!({}))
            .await
            .to_string();
        assert!(!rest.contains("private") && rest.contains("old"), "{rest}");
    }
    assert_eq!(
        call(&s, &b, "/content", None).await.body["values"][f]["value"],
        "private"
    );
    assert_eq!(
        call(
            &s,
            &b,
            "/finish",
            Some(json!({"revision":c["revision"],"values":{(f):"first"}}))
        )
        .await
        .body["step"],
        "done"
    );
    assert_eq!(s.look(&other).await.body["step"], "done");
    let tabs = s
        .rest(
            Method::GET,
            &format!("/envelopes/{id}/recipients/1/tabs"),
            &json!({}),
        )
        .await;
    assert_eq!(tabs["textTabs"][0]["value"], "first");
}

async fn either_order() {
    for first in [true, false] {
        common::rest::apart(async {
            let s = signing().await;
            let id = s.sent(vec![signer(1, 1), signer(2, 2)]).await;
            let b = s.enter("link", &s.invitation().await).await;
            call(&s, &b, "/continue", Some(json!({}))).await;
            let c = call(&s, &b, "/content", None).await.body;
            let req = call(
                &s,
                &b,
                "/finish",
                Some(json!({"revision":c["revision"],"values":{}})),
            );
            if first {
                assert_eq!(req.await.body["step"], "done");
                s.void(id).await;
            } else {
                let r = s.after_commit(2, req, s.void(id)).await;
                assert_eq!(r.body["step"], "voided", "{r:?}");
            }
            assert_eq!(s.recipients(id).await[0].signed_hash.is_some(), first);
            assert_eq!(s.count(id, "completed").await, usize::from(first));
        })
        .await;
    }
}
async fn bad_worker_replies() {
    use common::rest::renderer::{ScriptedRenderer, empty_output, run_local};
    use signxline_api::render::{Call, RenderError, RenderFailure, Reply};
    let worker = ScriptedRenderer::new(|request| {
        if request.calls != [Call::Signature] {
            return Ok(run_local(request));
        }
        let mut out = empty_output();
        let mut damaged = png(5);
        damaged[32] ^= 1;
        if request.document == png(7) || request.document == png(8) {
            return Err(RenderError {
                at: 0,
                failure: if request.document == png(7) {
                    RenderFailure::Busy
                } else {
                    RenderFailure::Unavailable
                },
            });
        }
        let bad = if request.document == png(1) {
            RenderFailure::Aborted
        } else if request.document == png(2) {
            RenderFailure::Wall
        } else if request.document == png(3) {
            RenderFailure::Crashed {
                detail: "test".into(),
            }
        } else {
            let bytes = if request.document == png(4) {
                b"not a PNG".to_vec()
            } else if request.document == png(5) {
                damaged
            } else {
                let mut other = Vec::new();
                png::Encoder::new(&mut other, 2, 1)
                    .write_header()
                    .unwrap()
                    .write_image_data(&[42, 42])
                    .unwrap();
                other
            };
            out.replies.push(Reply::Rewritten(bytes.into()));
            return Ok(out);
        };
        Err(RenderError {
            at: 0,
            failure: bad,
        })
    });
    let s = common::signing_with(common::URL, |api| api.renderer = worker).await;
    s.sent(vec![signer(1, 1)]).await;
    let b = s.enter("link", &s.invitation().await).await;
    call(&s, &b, "/continue", Some(json!({}))).await;
    for (n, status) in [(7, 503), (8, 500)] {
        let r = upload(&s, &b, "signature", png(n)).await;
        assert_eq!(r.status, status);
        if status == 503 {
            assert!(r.headers.contains_key("retry-after"));
        }
    }
    for n in 1..=6 {
        let answer = upload(&s, &b, "signature", png(n)).await;
        assert_eq!(answer.error(), "bad_image", "case {n}: {answer:?}");
    }
}

async fn another_signer_declines() {
    for first in [true, false] {
        common::rest::apart(async {
            let s = signing().await;
            let id = s.sent(vec![signer(1, 1), signer(2, 1)]).await;
            let mut mails = s.mails().await;
            mails.sort_by_key(|m| m.to.clone());
            let b = s.enter("link", &common::token_in(&mails[0])).await;
            let other = s.enter("link", &common::token_in(&mails[1])).await;
            call(&s, &b, "/continue", Some(json!({}))).await;
            let c = call(&s, &b, "/content", None).await.body;
            let req = call(
                &s,
                &b,
                "/finish",
                Some(json!({"revision":c["revision"],"values":{}})),
            );
            let decline = async {
                let r = call(
                    &s,
                    &other,
                    "/decline",
                    Some(json!({"reason":"secret reason"})),
                )
                .await;
                assert_eq!(r.body["step"], "declined");
            };
            if first {
                assert_eq!(req.await.body["step"], "done");
                decline.await;
            } else {
                let r = s.after_commit(2, req, decline).await;
                assert_eq!(r.body["step"], "declined", "{r:?}");
            }
            assert_eq!(s.recipients(id).await[0].signed_hash.is_some(), first);
            let notices = s.mails().await;
            assert!(notices.iter().any(|m| m.to.starts_with("admin")));
            for m in notices {
                assert_eq!(m.text.contains("secret reason"), m.to.starts_with("admin"));
            }
        })
        .await;
    }
}

async fn ambiguous_answers() {
    let (s, id, b, c) = setup(text()).await;
    let f = c["fields"][0]["id"].as_str().unwrap();
    let other = f.replace('-', "");
    let r = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{(f):"first",(other):"second"}})),
    )
    .await;
    assert_eq!(r.error(), "invalid_value");
    assert!(s.recipients(id).await[0].signed_hash.is_none());
}

async fn unfinished_values_stay_private() {
    let (s, id, b, c) = setup(text()).await;
    let read = || async {
        let mut result = Vec::new();
        for path in ["recipients/1/tabs", "form_data"] {
            result.push(
                s.rest(Method::GET, &format!("/envelopes/{id}/{path}"), &json!({}))
                    .await,
            );
        }
        result
    };
    let before = read().await;
    assert_eq!(
        save(&s, &b, c["fields"][0]["id"].as_str().unwrap(), 1, "private")
            .await
            .status,
        204
    );
    assert_eq!(read().await, before);
}
async fn radio_flags() {
    let(s,id,b,c)=setup(json!({"radioGroupTabs":[{"documentId":"1","groupName":"choice","radios":[{"pageNumber":"1","xPosition":"10","yPosition":"10","value":"a","selected":"true","locked":"true"},{"pageNumber":"1","xPosition":"40","yPosition":"10","value":"b","required":"true"}]}]})).await;
    let f = &c["fields"][0];
    assert_eq!(f["locked"], true);
    assert_eq!(f["required"], true);
    assert_eq!(call(&s,&b,"/finish",Some(json!({"revision":c["revision"],"values":{(f["id"].as_str().unwrap()):f["options"][1]}}))).await.body["step"],"done");
    let view = s.enter("view", &s.view(id, &[]).await).await;
    assert_eq!(
        call(&s, &view, "/content", None).await.body["values"][f["id"].as_str().unwrap()]["value"],
        f["options"][0]
    );
}
async fn currency_defaults() {
    for locked in ["true", "false"] {
        common::rest::apart(async {
            let tabs = json!({"numericalTabs":[{
                "documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10",
                "numericalValue":"1234.5","validationType":"currency","locked":locked
            }]});
            let (s, _, b, c) = setup(tabs).await;
            let id = c["fields"][0]["id"].as_str().unwrap();
            let v = &c["values"][id]["value"];
            assert_eq!(v, "1234.50");
            let body = json!({"revision":c["revision"],"values":{(id):v}});
            assert_eq!(
                call(&s, &b, "/finish", Some(body)).await.body["step"],
                "done"
            );
        })
        .await;
    }
}
async fn signed_view() {
    let(s,id,b,c)=setup(json!({"signHereTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10"}],"dateSignedTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"80"}]})).await;
    let f = c["fields"][0]["id"].as_str().unwrap();
    let date = c["fields"][1]["id"].as_str().unwrap();
    let a = upload(&s, &b, "signature", png(90)).await;
    let v = json!({"adopted":a.body["id"]});
    s.advance(time::Duration::seconds(1));
    assert_eq!(upload(&s, &b, "signature", png(91)).await.status, 201);
    assert_eq!(
        call(
            &s,
            &b,
            "/finish",
            Some(json!({"revision":c["revision"],"values":{(f):v}}))
        )
        .await
        .body["step"],
        "done"
    );
    s.advance(time::Duration::days(3));
    let view = s.enter("view", &s.view(id, &[]).await).await;
    let after = call(&s, &view, "/content", None).await.body;
    assert_eq!(after["values"][date], c["values"][date]);
    assert_eq!(after["values"][f]["value"], v);
    assert_eq!(after["adopted"]["signature"], a.body["id"]);
}
async fn omitted_default() {
    let (s, _, b, c) = setup(text()).await;
    assert_eq!(
        call(
            &s,
            &b,
            "/finish",
            Some(json!({"revision":c["revision"],"values":{}}))
        )
        .await
        .body,
        json!({"error":"missing_values","fields":[c["fields"][0]["id"]]})
    );
}
async fn adoption_order() {
    let(s,id,b,c)=setup(json!({"signHereTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10"}],"initialHereTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"80"}]})).await;
    let mut values = json!({});
    for (i, k) in ["signature", "initials"].into_iter().enumerate() {
        let a = upload(&s, &b, k, png(90)).await;
        values[c["fields"][i]["id"].as_str().unwrap()] = json!({"adopted":a.body["id"]});
        s.advance(time::Duration::seconds(1));
    }
    assert_eq!(
        call(
            &s,
            &b,
            "/finish",
            Some(json!({"revision":c["revision"],"values":values}))
        )
        .await
        .body["step"],
        "done"
    );
    let events = s.trail(id).await;
    let kinds: Vec<_> = events
        .iter()
        .filter(|a| a.action == "signature_adopted")
        .map(|a| a.details.get("kind").map(String::as_str))
        .collect();
    assert_eq!(kinds, [Some("signature"), Some("initials")]);
}
async fn lost_save() {
    for (adopt, finish) in [(false, false), (true, false), (false, true), (true, true)] {
        common::rest::apart(async {
            let (s, id, b, c) = setup(text()).await;
            let request = async {
                if adopt {
                    upload(&s, &b, "signature", png(1)).await
                } else {
                    save(&s, &b, c["fields"][0]["id"].as_str().unwrap(), 1, "value").await
                }
            };
            let device = s.enter("view", &s.view(id, &[]).await).await;
            let r = s
                .after_commit(2, request, async {
                    if finish {
                        let field = c["fields"][0]["id"].as_str().unwrap();
                        let body = json!({"revision":c["revision"],"values":{(field):"final"}});
                        assert_eq!(
                            call(&s, &device, "/finish", Some(body)).await.body["step"],
                            "done"
                        );
                    } else {
                        s.void(id).await;
                    }
                })
                .await;
            assert_eq!(
                r.body["step"],
                if finish { "done" } else { "voided" },
                "{r:?}"
            );
        })
        .await;
    }
}
async fn working_revision() {
    let (s, id, b, c) = setup(text()).await;
    let pdf = common::rest::pdf::pdf(&[common::rest::pdf::Page::default()]);
    let meta = s
        .state
        .api
        .blobs
        .put(&s.env.a, "application/pdf", &pdf)
        .await
        .unwrap();
    let mut tx = s.env.store.begin().await.unwrap();
    let v = s.env.admin_viewer();
    let mut prep = tx
        .document_preps(s.env.a.id, &v, id, signxline_store::EnvelopeKind::Envelope)
        .await
        .unwrap()
        .remove(0);
    tx.insert_blob_meta(&meta).await.unwrap();
    prep.working_blob_id = Some(meta.id);
    assert!(
        tx.set_document_prep(
            s.env.a.id,
            &v,
            id,
            &prep,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    assert_ne!(
        call(&s, &b, "/content", None).await.body["revision"],
        c["revision"]
    );
    assert_eq!(
        call(
            &s,
            &b,
            "/finish",
            Some(json!({"revision":c["revision"],"values":{}}))
        )
        .await
        .status,
        409
    );
}
async fn escaped_value() {
    let (s, _, b, c) = setup(text()).await;
    assert_eq!(
        save(
            &s,
            &b,
            c["fields"][0]["id"].as_str().unwrap(),
            1,
            &"\u{1}".repeat(4000)
        )
        .await
        .status,
        204
    );
}
async fn duplicate_choices() {
    let(s,id,b,c)=setup(json!({"radioGroupTabs":[{"documentId":"1","groupName":"g","radios":[{"pageNumber":"1","xPosition":"10","yPosition":"10","value":"same"},{"pageNumber":"1","xPosition":"40","yPosition":"10","value":"same"}]}],"listTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"80","listItems":[{"text":"A","value":"same"},{"text":"B","value":"same"}]}]})).await;
    let mut v = json!({});
    for f in c["fields"].as_array().unwrap() {
        let option = |i: usize| {
            if f["kind"] == "list" {
                &f["options"][i]["value"]
            } else {
                &f["options"][i]
            }
        };
        assert_ne!(option(0), option(1));
        if f["kind"] != "list" {
            assert_eq!(f["places"][0]["text"], "same");
        }
        v[f["id"].as_str().unwrap()] = option(1).clone();
    }
    assert_eq!(
        call(
            &s,
            &b,
            "/finish",
            Some(json!({"revision":c["revision"],"values":v}))
        )
        .await
        .body["step"],
        "done"
    );
    let tabs = s
        .rest(
            Method::GET,
            &format!("/envelopes/{id}/recipients/1/tabs"),
            &json!({}),
        )
        .await;
    for opts in [
        &tabs["radioGroupTabs"][0]["radios"],
        &tabs["listTabs"][0]["listItems"],
    ] {
        assert_eq!(opts[1]["selected"], "true", "{tabs}");
    }
}
async fn adoption_limit() {
    let(s,_,b,c)=setup(json!({"signHereTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10"}]})).await;
    let mut ids = vec![];
    for n in 1..=21 {
        let a = upload(&s, &b, "signature", png(n)).await;
        assert_eq!(a.status, 201);
        if n == 1 {
            let path = format!(
                "/signing/api/sessions/{}/values/{}",
                b.id,
                c["fields"][0]["id"].as_str().unwrap()
            );
            assert_eq!(
                s.page(
                    Method::PUT,
                    &path,
                    Some(&b.cookie),
                    Some(&json!({"seq":1,"value":{"adopted":a.body["id"]}}))
                )
                .await
                .status,
                204
            );
        }
        ids.push(a.body["id"].as_str().unwrap().to_owned());
        s.advance(time::Duration::seconds(1));
    }
    let grant = s.grant(&b).await;
    let mut tx = s.env.store.begin().await.unwrap();
    let rows = tx.adopted_signatures(&grant.at).await.unwrap();
    assert_eq!(rows.len(), 20);
    assert!(rows.iter().any(|a| a.id.to_string() == ids[0]));
    assert!(!rows.iter().any(|a| a.id.to_string() == ids[1]));
    let old = rows.iter().find(|a| a.id.to_string() == ids[2]).unwrap();
    tx.rollback().await.unwrap();
    let path = format!(
        "/signing/api/sessions/{}/values/{}",
        b.id,
        c["fields"][0]["id"].as_str().unwrap()
    );
    let value = json!({"seq":2,"value":{"adopted":old.id}});
    let request = s.page(Method::PUT, &path, Some(&b.cookie), Some(&value));
    let r = s
        .after_commit(2, request, async {
            assert_eq!(upload(&s, &b, "signature", png(22)).await.status, 201);
        })
        .await;
    assert_eq!(r.status, 422);
    let mut tx = s.env.store.begin().await.unwrap();
    assert!(
        tx.get_blob_meta(s.env.a.id, old.blob)
            .await
            .unwrap()
            .is_none()
    );
}
async fn invalid_fields() {
    let (s, _, b, c) = setup(text()).await;
    let id = c["fields"][0]["id"].as_str().unwrap();
    for r in [
        save(&s, &b, id, 1, "\0").await,
        call(
            &s,
            &b,
            "/finish",
            Some(json!({"revision":c["revision"],"values":{(id):false}})),
        )
        .await,
    ] {
        assert_eq!(r.status, 422);
        assert_eq!(r.body, json!({"error":"invalid_value","fields":[id]}));
    }
}
async fn foreign_cookie() {
    let (s, _, b, c) = setup(text()).await;
    s.sent(vec![signer(2, 1)]).await;
    let mut other = s.enter("link", &s.invitation().await).await;
    other.id = b.id.clone();
    let field = c["fields"][0]["id"].as_str().unwrap();
    let image = upload(&s, &b, "signature", png(10)).await;
    for r in [
        save(&s, &other, field, 1, "value").await,
        upload(&s, &other, "signature", png(12)).await,
        call(
            &s,
            &other,
            &format!("/signatures/{}", image.body["id"].as_str().unwrap()),
            None,
        )
        .await,
        call(
            &s,
            &other,
            "/finish",
            Some(json!({"revision":c["revision"],"values":{(field):"bad"}})),
        )
        .await,
        call(&s, &other, "/decline", Some(json!({"reason":"bad"}))).await,
        call(&s, &other, "/later", Some(json!({}))).await,
    ] {
        assert_eq!(r.status, 401, "{r:?}");
    }
    assert_eq!(s.look(&b).await.body["step"], "fields");
}
async fn tab_race() {
    for first in [true, false] {
        common::rest::apart(async {
            let (s, id, b, c) = setup(text()).await;
            let f = c["fields"][0]["id"].as_str().unwrap();
            let req = call(
                &s,
                &b,
                "/finish",
                Some(json!({"revision":c["revision"],"values":{(f):"signed"}})),
            );
            let change = || async {
                s.rest(
                    Method::PUT,
                    &format!("/envelopes/{id}/recipients/1/tabs"),
                    &json!({"textTabs":[{"tabId":f,"value":"changed"}]}),
                )
                .await
            };
            if first {
                assert_eq!(req.await.body["step"], "done");
                let r = change().await;
                assert!(r.to_string().contains("ENVELOPE_INVALID_STATUS"), "{r}");
            } else {
                let r = s
                    .after_commit(2, req, async {
                        let changed = change().await;
                        assert!(
                            changed.to_string().contains("ENVELOPE_INVALID_STATUS"),
                            "{changed}"
                        );
                    })
                    .await;
                assert_eq!(r.body["step"], "done", "{r:?}");
            }
            assert!(s.recipients(id).await[0].signed_hash.is_some());
        })
        .await;
    }
}
async fn omitted_save() {
    let mut tabs = text();
    tabs["textTabs"][0]["value"] = json!("");
    let (s, _, b, c) = setup(tabs).await;
    let id = c["fields"][0]["id"].as_str().unwrap();
    assert_eq!(save(&s, &b, id, 1, "draft").await.status, 204);
    let body = json!({"revision":c["revision"],"values":{}});
    assert_eq!(
        call(&s, &b, "/finish", Some(body)).await.body,
        json!({"error":"missing_values","fields":[id]})
    );
}
async fn required_radio() {
    let tabs = json!({"radioGroupTabs":[{"documentId":"1","groupName":"required","radios":[
        {"pageNumber":"1","xPosition":"10","yPosition":"10","value":"a"},
        {"pageNumber":"1","xPosition":"40","yPosition":"10","value":"b","required":"true"}
    ]}]});
    let (s, _, b, c) = setup(tabs).await;
    let body = json!({"revision":c["revision"],"values":{}});
    assert_eq!(
        call(&s, &b, "/finish", Some(body)).await.body,
        json!({"error":"missing_values","fields":[c["fields"][0]["id"]]})
    );
}

async fn unprintable_fields() {
    let (s, envelope, b, c) = setup(text()).await;
    assert_eq!(c["fields"][0]["places"][0]["width"].as_f64(), Some(602.0));
    let id = c["fields"][0]["id"].as_str().unwrap();
    for value in ["\u{10ffff}".to_owned(), "W".repeat(240)] {
        let r = call(
            &s,
            &b,
            "/finish",
            Some(json!({"revision":c["revision"],"values":{(id):value}})),
        )
        .await;
        assert_eq!(r.status, 422, "{r:?}");
        assert_eq!(r.body, json!({"error":"invalid_value","fields":[id]}));
        assert!(s.recipients(envelope).await[0].signed_hash.is_none());
    }
}

async fn tokyo_date() {
    let s = signing().await;
    let mut tx = s.env.store.begin().await.unwrap();
    tx.set_account_dates(
        s.env.a.id,
        &signxline_store::DateSettings {
            date_format: "yyyy-MM-dd".into(),
            time_zone: "Asia/Tokyo".into(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut one = signer(1, 1);
    one["tabs"] = json!({"dateSignedTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10"}]});
    let id = s.sent(vec![one]).await;
    s.advance(time::Duration::minutes(930));
    let b = s.enter("link", &s.invitation().await).await;
    call(&s, &b, "/continue", Some(json!({}))).await;
    let c = call(&s, &b, "/content", None).await.body;
    let field = c["fields"][0]["id"].as_str().unwrap();
    assert_eq!(c["values"][field]["value"], "2027-01-16");
    assert_eq!(
        call(
            &s,
            &b,
            "/finish",
            Some(json!({"revision":c["revision"],"values":{}}))
        )
        .await
        .body["step"],
        "done"
    );
    let mut tx = s.env.store.begin().await.unwrap();
    tx.set_account_dates(
        s.env.a.id,
        &signxline_store::DateSettings {
            date_format: "MM/dd/yyyy".into(),
            time_zone: "UTC".into(),
        },
    )
    .await
    .unwrap();
    let rows = tx.laid_values(id).await.unwrap();
    assert_eq!(rows[0].laid.lines[0].text(), "2027-01-16");
    tx.commit().await.unwrap();
    let view = s.enter("view", &s.view(id, &[]).await).await;
    assert_eq!(
        call(&s, &view, "/content", None).await.body["values"][field]["value"],
        "2027-01-16"
    );
}

async fn text_reserve() {
    let s = signing().await;
    let mut one = signer(1, 1);
    one["tabs"] = text();
    let later = |i| {
        let mut person = signer(i, i);
        person["tabs"] = json!({"signHereTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"100"}],"initialHereTabs":[{"documentId":"1","pageNumber":"1","xPosition":"200","yPosition":"100"}]});
        person
    };
    let id = s.sent(vec![one, later(2), later(3)]).await;
    let b = s.enter("link", &s.invitation().await).await;
    call(&s, &b, "/continue", Some(json!({}))).await;
    let c = call(&s, &b, "/content", None).await.body;
    let key = c["fields"][0]["id"].as_str().unwrap();
    let mut tx = s.env.store.begin().await.unwrap();
    let a = s.env.a.id;
    let v = s.env.admin_viewer();
    let mut prep = tx
        .envelope_prep(a, &v, id, signxline_store::EnvelopeKind::Envelope)
        .await
        .unwrap()
        .unwrap();
    assert!(prep.completion_budget.unwrap() > 0);
    prep.completion_budget = Some(1);
    assert!(
        tx.set_envelope_prep(a, &v, id, &prep, signxline_store::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    let reply = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{(key):"a"}})),
    )
    .await;
    assert_eq!(reply.status, 422);
    assert_eq!(reply.body, json!({"error":"invalid_value","fields":[key]}));
    assert!(s.recipients(id).await[0].signed_hash.is_none());
    let mut tx = s.env.store.begin().await.unwrap();
    assert!(tx.laid_values(id).await.unwrap().is_empty());
    assert_eq!(
        tx.envelope_prep(a, &v, id, signxline_store::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(prep)
    );
    tx.rollback().await.unwrap();
    let result = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{(key):null}})),
    )
    .await;
    assert_eq!(result.body["step"], "done", "{result:?}");
    for _ in 0..2 {
        let b = s.enter("link", &s.invitation().await).await;
        call(&s, &b, "/continue", Some(json!({}))).await;
        let c = call(&s, &b, "/content", None).await.body;
        let mut values = json!({});
        for field in c["fields"].as_array().unwrap() {
            let kind = if field["kind"] == "signHere" {
                "signature"
            } else {
                "initials"
            };
            let mut bytes = vec![];
            let mut encoder = png::Encoder::new(&mut bytes, 1600, 600);
            encoder.set_color(png::ColorType::Rgba);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&vec![42; 1600 * 600 * 4])
                .unwrap();
            let reply = upload(&s, &b, kind, bytes).await;
            assert_eq!(reply.status, 201, "{reply:?}");
            values[field["id"].as_str().unwrap()] = json!({"adopted":reply.body["id"]});
        }
        let result = call(
            &s,
            &b,
            "/finish",
            Some(json!({"revision":c["revision"],"values":values})),
        )
        .await;
        assert_eq!(result.body["step"], "done", "{result:?} {c}");
    }
    let e = &s.env;
    let keys =
        signxline_seal::Keys::new(e.store.clone(), e.ring.clone(), e.clock.clone(), None, None);
    signxline_api::complete::complete(&e.api, id, &keys, &e.api.fonts, &LocalSeal)
        .await
        .unwrap();
    assert_eq!(
        e.store
            .begin()
            .await
            .unwrap()
            .sealed_files(id)
            .await
            .unwrap()
            .len(),
        3
    );
}

struct LocalSeal;
#[async_trait::async_trait]
impl signxline_api::complete::Sign for LocalSeal {
    async fn sign(
        &self,
        key: &signxline_seal::SealIdentity,
        b: &mut [u8],
        space: &signxline_seal::Space,
    ) -> Result<(), signxline_seal::SealError> {
        key.sealer(None)?.seal(b, space).await?;
        Ok(())
    }
}
async fn retained_font() {
    use signxline_api::render::Fonts;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("extra.otf");
    let han = include_bytes!("../../signxline-fonts/tests/fixtures/han.otf");
    std::fs::write(&path, han).unwrap();
    let s = common::signing_with(common::URL, |api| {
        api.fonts = Fonts::load(Some(dir.path())).unwrap()
    })
    .await;
    let mut one = signer(1, 1);
    one["tabs"] = text();
    let id = s.sent(vec![one]).await;
    let b = s.enter("link", &s.invitation().await).await;
    call(&s, &b, "/continue", Some(json!({}))).await;
    let c = call(&s, &b, "/content", None).await.body;
    let key = c["fields"][0]["id"].as_str().unwrap();
    let result = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{(key):"李"}})),
    )
    .await;
    assert_eq!(result.body["step"], "done", "{result:?}");
    std::fs::remove_file(&path).unwrap();
    let fonts = Fonts::load(Some(dir.path())).unwrap();
    let e = &s.env;
    let keys =
        signxline_seal::Keys::new(e.store.clone(), e.ring.clone(), e.clock.clone(), None, None);
    signxline_api::complete::complete(&e.api, id, &keys, &fonts, &LocalSeal)
        .await
        .unwrap();
    let mut tx = e.store.begin().await.unwrap();
    assert_eq!(tx.sealed_files(id).await.unwrap().len(), 3);
}

/// The signing page shows a signed text with the line breaks of the PDF.
async fn equal_line_breaks() {
    let (s, id, b, c) = setup(json!({"textTabs":[{
        "documentId":"1","pageNumber":"1","xPosition":"40","yPosition":"300",
        "width":"90","height":"120","required":"false"
    }]}))
    .await;
    let key = c["fields"][0]["id"].as_str().unwrap();
    let text = "seven worn canvas sacks on our own narrow veranda";
    let result = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{(key):text}})),
    )
    .await;
    assert_eq!(result.body["step"], "done", "{result:?}");
    let view = s.enter("view", &s.view(id, &[]).await).await;
    let shown = call(&s, &view, "/content", None).await.body;
    let shown: Vec<String> = shown["fields"][0]["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line.as_str().unwrap().replace(' ', ""))
        .collect();
    assert!(shown.len() > 2, "{shown:?}");
    assert_eq!(shown.concat(), text.replace(' ', ""));

    let e = &s.env;
    let keys =
        signxline_seal::Keys::new(e.store.clone(), e.ring.clone(), e.clock.clone(), None, None);
    signxline_api::complete::complete(&e.api, id, &keys, &e.api.fonts, &LocalSeal)
        .await
        .unwrap();
    let mut tx = e.store.begin().await.unwrap();
    let file = tx
        .sealed_files(id)
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.kind == signxline_store::SealedKind::Document)
        .unwrap();
    let meta = tx.get_blob_meta(e.a.id, file.blob).await.unwrap().unwrap();
    tx.rollback().await.unwrap();
    let pdf = e.api.blobs.get(&e.a, &meta).await.unwrap();
    let pages = signxline_pdf::Document::open(pdf).unwrap().text().unwrap();
    // The glyphs of the field, a new line wherever they go back to the left.
    let mut printed: Vec<String> = vec![];
    let mut last = f64::MAX;
    for glyph in &pages[0].glyphs {
        let at = glyph.bounds;
        if at.y < 280. || at.y > 425. || at.x < 35. || at.x > 135. {
            continue;
        }
        if at.x < last {
            printed.push(String::new());
        }
        last = at.x;
        printed.last_mut().unwrap().push_str(glyph.text.trim());
    }
    assert_eq!(printed, shown);
}

async fn wire_budget() {
    let (s, id, b, c) = setup(text()).await;
    let key = c["fields"][0]["id"].as_str().unwrap();
    let e = &s.env;
    let left = || async {
        e.store
            .begin()
            .await
            .unwrap()
            .envelope_prep(
                e.a.id,
                &e.admin_viewer(),
                id,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap()
            .unwrap()
            .completion_budget
            .unwrap()
    };
    let before = left().await;
    let result = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{(key):"new"}})),
    )
    .await;
    assert_eq!(result.body["step"], "done");
    let charged = before - left().await;
    let value = e
        .store
        .begin()
        .await
        .unwrap()
        .laid_values(id)
        .await
        .unwrap()
        .remove(0);
    let fonts = value
        .laid
        .fonts
        .iter()
        .map(|f| e.api.fonts.bytes(f).len())
        .sum::<usize>();
    let items = [signxline_pdf::Drawn::Text {
        page: 1,
        area: value.area,
        laid: value.laid,
    }];
    assert_eq!(
        charged as usize,
        fonts + serde_json::to_vec(&items).unwrap().len() - 1
    );
}
async fn expired_image() {
    let (s, id, b, _) = setup(text()).await;
    let image = upload(&s, &b, "signature", png(10)).await;
    let path = format!("/signatures/{}", image.body["id"].as_str().unwrap());
    let mut tx = s.env.store.begin().await.unwrap();
    let mut w = tx.workflow(s.env.a.id, id).await.unwrap().unwrap();
    w.generation += 1;
    w.expires_at = Some(1_800_000_000_001);
    tx.put_workflow(&w).await.unwrap();
    tx.commit().await.unwrap();
    let r = s
        .after_commit(2, call(&s, &b, &path, None), async {
            s.advance(time::Duration::MILLISECOND)
        })
        .await;
    assert!(!r.status.is_success(), "{r:?}");
}

/// A change of the format by an admin holds for an envelope that was out.
async fn date_format_changes_page_and_pdf() {
    let tabs = json!({"dateSignedTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10"}]});
    let (s, id, b, before) = setup(tabs).await;
    let field = before["fields"][0]["id"].as_str().unwrap();
    let shown = before["values"][field]["value"].as_str().unwrap();
    let [month, day, year] = shown.split('/').collect::<Vec<_>>()[..] else {
        panic!("{shown}");
    };
    s.env
        .set_settings(&json!({"signDateFormat": "dd.MM.yyyy"}))
        .await;
    let expected = format!("{day}.{month}.{year}");
    let c = call(&s, &b, "/content", None).await.body;
    assert_eq!(c["values"][field]["value"], expected);
    let body = json!({"revision": c["revision"], "values": {}});
    let done = call(&s, &b, "/finish", Some(body)).await;
    assert_eq!(done.body["step"], "done");
    // What the PDF gets drawn.
    let mut tx = s.env.store.begin().await.unwrap();
    let rows = tx.laid_values(id).await.unwrap();
    assert_eq!(rows[0].laid.lines[0].text(), expected);
}

/// `tabLockingEnabled` says that the signer can't change a locked field.
async fn locked_fields_keep_their_value() {
    let mut tabs = text();
    tabs["textTabs"][0]["locked"] = json!("true");
    let (s, id, b, c) = setup(tabs).await;
    let field = c["fields"][0]["id"].as_str().unwrap();
    assert_eq!(c["fields"][0]["locked"], true);
    let r = save(&s, &b, field, 1, "new").await;
    assert_eq!(r.status, 422);
    assert_eq!(r.body, json!({"error":"invalid_value","fields":[field]}));
    let body = json!({"revision": c["revision"], "values": {(field): "new"}});
    let done = call(&s, &b, "/finish", Some(body)).await;
    assert_eq!(done.body["step"], "done");
    let mut tx = s.env.store.begin().await.unwrap();
    let rows = tx.laid_values(id).await.unwrap();
    assert_eq!(rows[0].laid.lines[0].text(), "old");
}

/// Turning a type off is about new fields: the signer still fills this one.
async fn a_field_of_a_type_that_is_off_is_filled() {
    let (s, id, b, c) = setup(text()).await;
    s.env
        .set_settings(&json!({"tabAccountSettings": {"textTabsEnabled": false}}))
        .await;
    let field = c["fields"][0]["id"].as_str().unwrap();
    assert_eq!(save(&s, &b, field, 1, "new").await.status, 204);
    let body = json!({"revision": c["revision"], "values": {(field): "new"}});
    let done = call(&s, &b, "/finish", Some(body)).await;
    assert_eq!(done.body["step"], "done");
    let mut tx = s.env.store.begin().await.unwrap();
    let rows = tx.laid_values(id).await.unwrap();
    assert_eq!(rows[0].laid.lines[0].text(), "new");
}
