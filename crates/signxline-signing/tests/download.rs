mod common;
use axum::http::{Method, StatusCode, header};
use common::rest::{on_both_databases, on_postgres};
use common::signing;
on_both_databases! { scanner, protected_download, embedded, voided, declined, }
async fn scanner() {
    let s = signing().await;
    let page = s.page(Method::GET, "/signing/d/expired", None, None).await;
    assert!([StatusCode::OK, StatusCode::SERVICE_UNAVAILABLE].contains(&page.status));
    assert!(!page.headers.contains_key(header::SET_COOKIE));
    assert_eq!(page.headers[header::CACHE_CONTROL], "no-store");
}

use common::signer;
use serde_json::json;
use signxline_oauth::{Clock as _, random};
use signxline_store::{DownloadLink, DownloadTarget};
use time::Duration;
async fn protected_download() {
    let s = signing().await;
    let mut one = signer(1, 1);
    one["accessCode"] = "right".into();
    one["tabs"] = json!({"textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10","required":"false"}]});
    let envelope = s.sent(vec![one]).await;
    let b = s.enter("link", &s.invitation().await).await;
    s.code(&b, "right").await;
    let path = |p: &str| format!("/signing/api/sessions/{}/{p}", b.id);
    s.page(
        Method::POST,
        &path("continue"),
        Some(&b.cookie),
        Some(&json!({})),
    )
    .await;
    let c = s
        .page(Method::GET, &path("content"), Some(&b.cookie), None)
        .await;
    let done = s
        .page(
            Method::POST,
            &path("finish"),
            Some(&b.cookie),
            Some(&json!({"revision":c.body["revision"],"values":{}})),
        )
        .await;
    assert_eq!(done.body["step"], "done", "{done:?}");
    assert_eq!(done.body["ownCopy"], true);
    let own = done.cookie();
    assert!(
        done.headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("HttpOnly; SameSite=Lax")
    );
    assert_ne!(
        own.split_once('=').unwrap().0,
        b.cookie.split_once('=').unwrap().0
    );
    assert_eq!(s.look(&b).await.status, 401);
    let file = async |cookie: &str, n: &str| {
        s.page(
            Method::GET,
            &format!("/signing/api/download/files/{n}"),
            Some(cookie),
            None,
        )
        .await
    };
    assert_eq!(file(&own, "combined").await.status, 409);
    assert_eq!(file(&own, "1").await.status, 409);
    let r = &s.recipients(envelope).await[0];
    let now = s.env.clock.now();
    let mut tx = s.state.api.store.begin().await.unwrap();
    // Stand in for the completion job. Use the fixture PDF for each sealed blob.
    let a = s.env.a.id;
    let v = s.env.admin_viewer();
    let mut e = tx
        .get_envelope(a, envelope, &v, signxline_store::EnvelopeKind::Envelope)
        .await
        .unwrap()
        .unwrap();
    e.status = signxline_core::envelope::EnvelopeStatus::Completed;
    e.completed_at = Some(now);
    assert!(
        tx.update_envelope_if_version(a, &v, &e, e.version)
            .await
            .unwrap()
    );
    let d = tx
        .documents(a, &v, envelope, signxline_store::EnvelopeKind::Envelope)
        .await
        .unwrap()
        .remove(0);
    let m = tx.get_blob_meta(a, d.blob_id).await.unwrap().unwrap();
    use signxline_store::{SealedFile, SealedKind::*};
    let files = [(Document, 1), (CombinedCertificate, 0)].map(|(kind, document)| SealedFile {
        kind,
        document,
        envelope,
        blob: m.id,
        sha256: m.sha256,
        size: m.size,
    });
    tx.insert_sealed_files(&files).await.unwrap();
    let mut sender = tx.get_user(e.sender_user_id).await.unwrap().unwrap();
    tx.insert_download_link(&DownloadLink {
        hash: random::hash("sender"),
        envelope,
        target: DownloadTarget::Sender {
            user: sender.id,
            address: sender.email.clone(),
        },
        created_at: now,
        expires_at: now + Duration::days(90),
    })
    .await
    .unwrap();
    tx.insert_download_link(&DownloadLink {
        hash: random::hash("token"),
        envelope,
        target: DownloadTarget::Recipient {
            guid: r.recipient_id_guid,
            version: r.link_version,
        },
        created_at: now,
        expires_at: now + Duration::days(90),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let open = async || {
        s.page(
            Method::POST,
            "/signing/api/download/open",
            None,
            Some(&json!({"token":"token"})),
        )
        .await
    };
    let copy = file(&own, "own-copy").await;
    assert_eq!(copy.status, 200);
    assert_eq!(
        copy.headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"my-copy.pdf\""
    );
    let from_sender = async || {
        s.page(
            Method::POST,
            "/signing/api/download/open",
            None,
            Some(&json!({"token":"sender"})),
        )
        .await
    };
    s.env.faults.order.lock().unwrap().clear();
    let sent = from_sender().await;
    assert_eq!(
        *s.env.faults.order.lock().unwrap(),
        [
            "share_rights",
            "rights_of",
            "lock_envelope",
            "insert_download_session"
        ]
    );
    assert_eq!(sent.body["step"], "ready");
    let member = async |profile: signxline_store::Builtin, status| {
        let mut tx = s.state.api.store.begin().await.unwrap();
        let mut m = tx
            .memberships_any_status(sender.id)
            .await
            .unwrap()
            .remove(0);
        (m.profile, m.status) = (profile.into(), status);
        tx.upsert_membership(&m).await.unwrap();
        tx.commit().await.unwrap();
    };
    use signxline_store::{Builtin, MemberStatus};
    // Whoever may only read still gets the files. Someone closed gets none.
    member(Builtin::Viewer, MemberStatus::Active).await;
    assert_eq!(from_sender().await.body["step"], "ready");
    assert_eq!(file(&sent.cookie(), "1").await.status, 200);
    let store = s.env.store.clone();
    let user = sender.id;
    s.env.faults.set_after_rollback(0, async move {
        let mut tx = store.begin().await.unwrap();
        tx.change_rights(a).await.unwrap();
        let mut m = tx.memberships_for_user(user).await.unwrap().remove(0);
        m.status = MemberStatus::Closed;
        tx.upsert_membership(&m).await.unwrap();
        tx.commit().await.unwrap();
    });
    assert!(file(&sent.cookie(), "1").await.status.is_client_error());
    assert_eq!(from_sender().await.error(), "unknown_link");
    assert_eq!(file(&sent.cookie(), "1").await.status, 401);
    member(Builtin::Sender, MemberStatus::Active).await;
    sender.email = "changed@example.test".into();
    let mut tx = s.state.api.store.begin().await.unwrap();
    tx.upsert_user(&sender).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(from_sender().await.error(), "unknown_link");
    assert_eq!(file(&sent.cookie(), "1").await.status, 401);
    let a = open().await;
    assert_eq!(a.body, json!({"step":"access_code"}));
    let cookie = a.cookie();
    assert_eq!(file(&cookie, "combined").await.status, 409);
    assert_eq!(file(&cookie, "1").await.status, 409);
    let code = async |v: &str| {
        s.page(
            Method::POST,
            "/signing/api/download/code",
            Some(&cookie),
            Some(&json!({"code":v})),
        )
        .await
    };
    // Another signing visit shares the recipient's counter.
    let other = s.enter("view", &s.view(envelope, &[]).await).await;
    assert_eq!(s.code(&other, "bad").await.error(), "wrong_code");
    for _ in 0..3 {
        assert_eq!(code("bad").await.error(), "wrong_code");
    }
    assert_eq!(code("bad").await.body["step"], "locked");
    s.advance(Duration::minutes(16));
    assert!(code("right").await.body["subject"].is_string());
    assert_eq!(file(&cookie, "own-copy").await.status, 409);
    assert!(!file(&cookie, "2").await.status.is_success());
    for n in ["combined", "1"] {
        let result = file(&cookie, n).await;
        assert_eq!(result.status, 200);
        assert_eq!(result.headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(result.headers[header::CONTENT_TYPE], "application/pdf");
        assert_eq!(
            result.headers[header::CONTENT_DISPOSITION]
                == "attachment; filename=\"combined-with-certificate.pdf\"",
            n == "combined"
        );
    }
    assert_eq!(s.count(envelope, "downloaded").await, 4);
    let mut by_sender = 0;
    for record in s
        .trail(envelope)
        .await
        .into_iter()
        .filter(|e| e.action == "downloaded")
    {
        use signxline_core::audit::Actor;
        match record.actor {
            Actor::User { id, .. } if id == sender.id => by_sender += 1,
            Actor::Recipient { guid, .. } => assert_eq!(guid, r.recipient_id_guid),
            _ => panic!("a download by someone else"),
        }
    }
    assert_eq!(by_sender, 1);
    s.advance(Duration::minutes(5));
    for file in ["combined", "own-copy", "1"] {
        assert_eq!(
            s.page(
                Method::GET,
                &format!("/signing/api/download/files/{file}"),
                Some(&cookie),
                None
            )
            .await
            .status,
            401
        );
    }
    let renewed = open().await.cookie();
    s.set_first(envelope, |r| r.access_code_hash = None).await;
    assert_eq!(file(&renewed, "1").await.status, 401);
    assert_eq!(open().await.body["step"], "ready");
    s.advance(Duration::days(91));
    assert_eq!(open().await.error(), "unknown_link");
    s.advance(Duration::days(-91));
    s.set_first(envelope, |r| r.email = "new@example.test".into())
        .await;
    assert_eq!(open().await.error(), "unknown_link");
}

async fn embedded() {
    finish_first(true, false).await;
}
async fn voided() {
    finish_first(false, false).await;
}
async fn declined() {
    finish_first(false, true).await;
}
async fn finish_first(view: bool, decline: bool) {
    let s = signing().await;
    let mut one = signer(1, 1);
    if view {
        one["clientUserId"] = "embedded".into();
    }
    one["tabs"] = json!({"textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10","required":"false"}]});
    let id = s.sent(vec![one, signer(2, 2)]).await;
    let b = if view {
        s.enter("view", &s.view(id, &[]).await).await
    } else {
        s.enter("link", &s.invitation().await).await
    };
    let path = |p: &str| format!("/signing/api/sessions/{}/{p}", b.id);
    s.page(
        Method::POST,
        &path("continue"),
        Some(&b.cookie),
        Some(&json!({})),
    )
    .await;
    let c = s
        .page(Method::GET, &path("content"), Some(&b.cookie), None)
        .await;
    let done = s
        .page(
            Method::POST,
            &path("finish"),
            Some(&b.cookie),
            Some(&json!({"revision":c.body["revision"],"values":{}})),
        )
        .await;
    assert_eq!(done.body["step"], "done");
    if view {
        assert!(!done.headers.contains_key(header::SET_COOKIE));
        assert!(done.body["redirect"].is_string());
        return;
    }
    let cookie = done.cookie();
    assert_eq!(
        s.page(Method::GET, "/signing/api/download", Some(&cookie), None)
            .await
            .body["step"],
        "own_copy"
    );
    if decline {
        let other = s.enter("link", &s.invitation().await).await;
        let result = s
            .page(
                Method::POST,
                &format!("/signing/api/sessions/{}/decline", other.id),
                Some(&other.cookie),
                Some(&json!({"reason":"No"})),
            )
            .await;
        assert_eq!(result.body["step"], "declined", "{result:?}");
    } else {
        s.void(id).await;
    }
    assert_eq!(
        s.page(
            Method::GET,
            "/signing/api/download/files/own-copy",
            Some(&cookie),
            None
        )
        .await
        .status,
        401
    );
}
