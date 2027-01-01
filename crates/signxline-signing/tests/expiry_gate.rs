mod common;
#[path = "common/visible.rs"]
mod visible;
use axum::http::Method;
use common::rest::{apart, on_both_databases, on_postgres};
use common::{Answer, Browser, Signing};
use serde_json::{Value, json};
use visible::setup;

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
async fn save(s: &Signing, b: &Browser, f: &str, seq: u64, v: &str) -> Answer {
    s.page(
        Method::PUT,
        &format!("/signing/api/sessions/{}/values/{f}", b.id),
        Some(&b.cookie),
        Some(&json!({"seq":seq,"value":v})),
    )
    .await
}
async fn fields(s: &Signing, b: &Browser) -> Value {
    let res = call(s, b, "/continue", Some(json!({}))).await;
    assert_eq!(res.body["step"], "fields", "{res:?}");
    call(s, b, "/content", None).await.body
}
on_both_databases! {waiting_session,waiting_link,waiting_requests,waiting_view,shorten,staged_write, expired_view, download_revoked, failed_links, failed_seal, expired_read, failed_access, deadline_wins, sealing_wins, stale_grants, voided_page,}
async fn policy(s: &Signing, id: signxline_core::EnvelopeId, failed: bool) {
    set_policy(s, id, failed, 1_800_000_000_000).await;
}
async fn set_policy(s: &Signing, id: signxline_core::EnvelopeId, failed: bool, at: i64) {
    let mut tx = s.env.store.begin().await.unwrap();
    let mut w = tx.workflow(s.env.a.id, id).await.unwrap().unwrap();
    w.generation += 1;
    if failed {
        w.failure_code = Some("failed".into());
    } else {
        w.expires_at = Some(at);
    }
    tx.put_workflow(&w).await.unwrap();
    tx.commit().await.unwrap();
}
async fn failed_access() {
    let (s, b, id) = setup().await;
    policy(&s, id, true).await;
    for suffix in [
        "",
        "/recipients",
        "/documents",
        "/documents/1",
        "/audit_events",
    ] {
        s.rest(Method::GET, &format!("/envelopes/{id}{suffix}"), &json!({}))
            .await;
    }
    assert!(!s.look(&b).await.status.is_success());
    s.rest(
        Method::PUT,
        &format!("/envelopes/{id}"),
        &json!({"status":"voided","voidedReason":"Cancelled"}),
    )
    .await;
    assert_eq!(
        s.env.read_envelope(id).await.voided_reason.as_deref(),
        Some("Cancelled")
    );
    assert_eq!(s.mails().await.len(), 1);
}
async fn deadline_wins() {
    let (s, b, id) = setup().await;
    let c = fields(&s, &b).await;
    policy(&s, id, false).await;
    let done = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{}})),
    )
    .await;
    // As after a void by the sender.
    assert_eq!(done.body["step"], "voided", "{done:?}");
    assert_eq!(
        s.env.read_envelope(id).await.voided_reason.as_deref(),
        Some("Expired")
    );
}
async fn stale_grants() {
    let (s, b, id) = setup().await;
    let c = fields(&s, &b).await;
    policy(&s, id, false).await;
    assert!(
        !save(&s, &b, c["fields"][0]["id"].as_str().unwrap(), 1, "yes")
            .await
            .status
            .is_success()
    );
    assert_eq!(
        s.env.read_envelope(id).await.voided_reason.as_deref(),
        Some("Expired")
    );
    assert_eq!(s.look(&b).await.body["step"], "voided");
    assert!(!call(&s, &b, "/content", None).await.status.is_success());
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
async fn sealing_wins() {
    seal(false).await;
}
async fn failed_seal() {
    seal(true).await;
}
async fn seal(failed: bool) {
    let (s, b, id) = setup().await;
    let c = fields(&s, &b).await;
    let e = &s.env;
    let key = signxline_store::DueKey {
        account: e.a.id,
        envelope: id,
        kind: "expiry".into(),
        subject: "envelope".into(),
    };
    if !failed {
        let deadline = 1_800_000_000_001;
        set_policy(&s, id, false, deadline).await;
        let mut tx = e.store.begin().await.unwrap();
        signxline_api::timers::replace_due(&mut *tx, &key, Some((deadline, 1)))
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let res = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{}})),
    )
    .await;
    assert_eq!(res.body["step"], "done", "{res:?}");
    if failed {
        policy(&s, id, true).await;
    }
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.share_rights(key.account).await.unwrap();
    assert!(tx.lock_due(&lock, &key).await.unwrap().is_none());
    tx.rollback().await.unwrap();
    e.clock.set(common::rest::t0() + time::Duration::SECOND);
    let keys =
        signxline_seal::Keys::new(e.store.clone(), e.ring.clone(), e.clock.clone(), None, None);
    signxline_api::complete::complete(&e.api, id, &keys, &e.api.fonts, &LocalSeal)
        .await
        .unwrap();
    assert_eq!(
        e.read_envelope(id).await.status.as_str() == "completed",
        !failed
    );
    if failed {
        s.void(id).await;
    }
}
async fn failed_links() {
    let (s, id) = visible::prepared().await;
    let token = s.invitation().await;
    let view = s.view(id, &[]).await;
    policy(&s, id, true).await;
    for (door, key) in [("link", token), ("view", view)] {
        assert!(!s.open(door, &key).await.status.is_success());
    }
    apart(async {
        let (s, id) = visible::prepared().await;
        policy(&s, id, true).await;
        assert!(s.mails().await.is_empty());
    })
    .await;
}
async fn expired_read() {
    for method in [Method::GET, Method::PUT] {
        apart(async {
            let (s, id) = visible::prepared().await;
            policy(&s, id, false).await;
            let op = if method == Method::GET {
                "Envelopes_GetEnvelope"
            } else {
                "Envelopes_PutEnvelope"
            };
            let body = json!({"status":"voided","voidedReason":"Manual"});
            let got = s
                .env
                .on_envelope(
                    (op, method.clone()),
                    id,
                    "",
                    &s.token,
                    (method == Method::PUT).then_some(&body),
                )
                .await;
            if method == Method::GET {
                assert_eq!(got.1["status"], "voided", "{got:?}");
            } else {
                assert_eq!(got.1["errorCode"], "ENVELOPE_INVALID_STATUS", "{got:?}");
            }
            assert_eq!(
                s.env.read_envelope(id).await.voided_reason.as_deref(),
                Some("Expired")
            );
        })
        .await;
    }
}
async fn download_revoked() {
    for failed in [true, false] {
        apart(async {
        let s = common::signing().await;
        let mut one = common::signer(1, 1);
        one["tabs"] = json!({"textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10","required":"false"}]});
        let id = s.sent(vec![one, common::signer(2, 2)]).await;
        let b = s.enter("link", &s.invitation().await).await;
        let c = fields(&s, &b).await;
        let done = call(
            &s,
            &b,
            "/finish",
            Some(json!({"revision":c["revision"],"values":{}})),
        )
        .await;
        assert_eq!(done.body["step"], "done", "{done:?}");
        let cookie = done.cookie();
        assert_eq!(
            s.page(Method::GET, "/signing/api/download", Some(&cookie), None)
                .await
                .body["step"],
            "own_copy"
        );
        policy(&s, id, failed).await;
        for path in [
            "/signing/api/download/files/own-copy",
            "/signing/api/download",
        ] {
            assert_eq!(
                s.page(Method::GET, path, Some(&cookie), None).await.status,
                401
            );
        }
        })
        .await;
    }
}

async fn expired_view() {
    let (s, id) = visible::prepared().await;
    let token = s.view(id, &[]).await;
    policy(&s, id, false).await;
    let b = s.enter("view", &token).await;
    // A view opened after a void only shows what there was.
    assert_eq!(s.look(&b).await.body["step"], "read_only");
    assert_eq!(
        s.env.read_envelope(id).await.voided_reason.as_deref(),
        Some("Expired")
    );
}

async fn staged_write() {
    for failed in [false, true] {
        apart(async {
            let (s, b, id) = setup().await;
            let c = fields(&s, &b).await;
            let field = c["fields"][0]["id"].as_str().unwrap();
            let grant = s.grant(&b).await;
            set_policy(&s, id, false, 1_800_000_000_001).await;
            let response = s
                .after_commit(2, save(&s, &b, field, 1, "yes"), async {
                    if failed {
                        policy(&s, id, true).await;
                    } else {
                        s.env
                            .clock
                            .set(common::rest::t0() + time::Duration::MILLISECOND);
                    }
                })
                .await;
            if failed {
                assert_eq!(response.status, 401, "{response:?}");
            } else {
                assert_eq!(response.body["step"], "voided", "{response:?}");
            }
            let mut tx = s.env.store.begin().await.unwrap();
            assert!(tx.saved_answers(&grant.at).await.unwrap().is_empty());
            tx.rollback().await.unwrap();
            assert_eq!(
                s.env.read_envelope(id).await.voided_reason.as_deref(),
                (!failed).then_some("Expired")
            );
        })
        .await;
    }
}

/// A deadline doesn't change what a signer sees after a void.
async fn voided_page() {
    let (s, b, id) = setup().await;
    set_policy(&s, id, false, 1_800_000_000_001).await;
    s.void(id).await;
    assert_eq!(s.look(&b).await.body["step"], "voided");
    s.env.clock.set(common::rest::t0() + time::Duration::SECOND);
    assert_eq!(s.look(&b).await.body["step"], "voided");
}
async fn waiting_requests() {
    for op in ["finish", "void", "get"] {
        apart(async {
            let (s, b, id) = setup().await;
            let c = fields(&s, &b).await;
            set_policy(&s, id, false, 1_800_000_000_001).await;
            if op == "get" {
                // A read before the deadline takes no lock (#118): this one
                // starts once it has passed, so it locks to expire.
                s.advance(time::Duration::MILLISECOND);
            }
            let request = async {
                if op == "finish" {
                    let r = call(
                        &s,
                        &b,
                        "/finish",
                        Some(json!({"revision":c["revision"],"values":{}})),
                    )
                    .await;
                    assert!(
                        r.body["step"] == "voided" || !r.status.is_success(),
                        "{r:?}"
                    );
                } else {
                    let put = op == "void";
                    let body = json!({"status":"voided","voidedReason":"Manual"});
                    let r = s
                        .env
                        .on_envelope(
                            if put {
                                ("Envelopes_PutEnvelope", Method::PUT)
                            } else {
                                ("Envelopes_GetEnvelope", Method::GET)
                            },
                            id,
                            "",
                            &s.token,
                            put.then_some(&body),
                        )
                        .await;
                    if put {
                        assert_eq!(r.1["errorCode"], "ENVELOPE_INVALID_STATUS")
                    } else {
                        assert_eq!(r.1["status"], "voided")
                    }
                }
            };
            let faults = &s.env.faults;
            tokio::pin!(request);
            if op == "finish" {
                // Pass resume and the initial read. Stop at the write.
                use common::rest::CommitMode;
                faults.set_commit(CommitMode::CommitThenHold);
                for _ in 0..2 {
                    tokio::select! {
                        _=&mut request=>panic!("finish skipped initial read"),
                        ()=faults.committed.notified()=>{}
                    }
                    faults.release.notify_one();
                }
                faults.set_commit(CommitMode::Pass);
            }
            // SQLite takes the write lock at BEGIN IMMEDIATE.
            let pg = common::rest::POSTGRES.try_with(|_| ()).is_ok();
            *faults.pause_at.lock().unwrap() = if pg {
                vec!["lock_envelope", "granted_session"]
            } else {
                vec!["begin"]
            };
            tokio::select! {
                _=&mut request=>panic!("request missed lock"),
                ()=faults.reached.notified()=>{}
            }
            let mut holder = s.env.store.begin().await.unwrap();
            assert!(
                holder
                    .lock_envelope(
                        s.env.a.id,
                        &s.env.admin_viewer(),
                        id,
                        signxline_store::EnvelopeKind::Envelope
                    )
                    .await
                    .unwrap()
            );
            faults.release.notify_one();
            // Poll the request into the locked database before advancing time.
            tokio::select! {
                biased;
                _=&mut request=>panic!("request passed held lock"),
                ()=std::future::ready(())=>{}
            }
            s.advance(time::Duration::MILLISECOND);
            if op == "get" {
                signxline_api::timers::expire_if_due(&mut *holder, &s.state.api, s.env.a.id, id)
                    .await
                    .unwrap();
            }
            holder.commit().await.unwrap();
            request.await;
            assert_eq!(
                s.env.read_envelope(id).await.voided_reason.as_deref(),
                Some("Expired")
            );
            assert_eq!(s.count(id, "void").await, 1);
            assert_eq!(s.mails().await.len(), 1);
        })
        .await;
    }
}
async fn waiting_view() {
    let (s, id) = visible::prepared().await;
    let v = s.view(id, &[]).await;
    use signxline_api::entry::{self, Door, Opening};
    let r = s
        .waiting(
            vec!["lock_envelope", "open_recipient_view"],
            entry::open(&s.state.api, Door::View, &v, None),
            async { s.advance(time::Duration::hours(1)) },
        )
        .await;
    assert!(matches!(r, Ok(Opening::Spent(_))));
}
async fn shorten() {
    let (s, id) = visible::prepared().await;
    let path = format!("/envelopes/{id}/notification");
    let body = json!({"expirations":{"expireEnabled":true,"expireAfter":1}});
    s.waiting(
        vec!["lock_envelope"],
        s.rest(Method::PUT, &path, &body),
        async { s.advance(time::Duration::DAY) },
    )
    .await;
    assert_eq!(
        s.env.read_envelope(id).await.voided_reason.as_deref(),
        Some("Expired")
    );
}

async fn waiting_link() {
    use signxline_api::entry::{self, Door, Opening};
    let (s, id) = visible::prepared().await;
    let token = s.invitation().await;
    set_policy(&s, id, false, 1_800_000_000_000 + 200 * 86_400_000).await;
    let r = s
        .waiting(
            vec!["lock_envelope", "open_signing_link"],
            entry::open(&s.state.api, Door::Link, &token, None),
            async { s.advance(time::Duration::days(120)) },
        )
        .await;
    assert!(matches!(r, Ok(Opening::Unknown)));
}
async fn waiting_session() {
    let (s, b, _) = setup().await;
    let g = s.grant(&b).await;
    let r = s
        .waiting(
            vec!["lock_envelope", "signing_session"],
            signxline_api::entry::resume(&s.state.api, g.session, g.secret_hash),
            async { s.advance(time::Duration::hours(1)) },
        )
        .await;
    assert!(matches!(
        r,
        Err(signxline_api::write::WriteError::SessionOver)
    ));
}
