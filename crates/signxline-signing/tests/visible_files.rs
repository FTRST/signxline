mod common;
#[path = "common/visible.rs"]
mod visible;
#[path = "common/visible_seal.rs"]
mod visible_seal;
use axum::{
    body::{Body, to_bytes},
    http::{Method, Request, header},
};
use common::{
    Answer, Signing,
    rest::{on_both_databases, on_postgres},
};
use serde_json::json;
use signxline_core::EnvelopeId;
on_both_databases! {no_partial_cookie,sealed_subset,full_sender,}

async fn no_partial_cookie() {
    let (_, _, done) = visible_seal::finish().await;
    assert!(done.body.get("ownCopy").is_none());
    assert!(!done.headers.contains_key(header::SET_COOKIE));
}
async fn open(sender: bool) -> (Signing, EnvelopeId, Answer) {
    let (s, id) = visible_seal::sealed().await;
    let mails = s.mails().await;
    let mail = mails
        .iter()
        .find(|m| m.to.starts_with("signer1@") != sender)
        .unwrap();
    let token = mail
        .text
        .split_once("/signing/d/")
        .unwrap()
        .1
        .split_whitespace()
        .next()
        .unwrap();
    let page = s
        .page(
            Method::POST,
            "/signing/api/download/open",
            None,
            Some(&json!({"token":token})),
        )
        .await;
    assert_eq!(page.body["step"], "ready", "{page:?}");
    (s, id, page)
}
async fn file(s: &Signing, page: &Answer, n: &str) -> (u16, Vec<u8>) {
    let req = Request::builder()
        .uri(format!("/signing/api/download/files/{n}"))
        .header(header::HOST, common::HOST)
        .header(header::COOKIE, page.cookie())
        .body(Body::empty())
        .unwrap();
    let res = s.request_raw(req).await;
    (
        res.status().as_u16(),
        to_bytes(res.into_body(), 10 << 20).await.unwrap().to_vec(),
    )
}
async fn sealed_subset() {
    let (s, id, page) = open(false).await;
    assert_eq!(page.body["documents"].as_array().unwrap().len(), 1);
    assert_eq!(page.body["canCombine"], false);
    assert!(!page.body.to_string().contains("doc2.pdf"));
    let e = &s.env;
    let mut tx = e.store.begin().await.unwrap();
    let first = tx
        .sealed_files(id)
        .await
        .unwrap()
        .into_iter()
        .find(|f| f.document == 1)
        .unwrap();
    let meta = tx.get_blob_meta(e.a.id, first.blob).await.unwrap().unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(
        file(&s, &page, "1").await,
        (200, e.api.blobs.get(&e.a, &meta).await.unwrap().to_vec())
    );
    let bytes = file(&s, &page, "1").await.1;
    let pages = signxline_pdf::Document::open(bytes)
        .unwrap()
        .text()
        .unwrap();
    let text: String = pages
        .iter()
        .flat_map(|p| &p.glyphs)
        .map(|g| g.text.as_str())
        .collect();
    assert!(text.contains("PublicMark"));
    assert!(!text.contains("SecretMark"));
    for n in [
        "2",
        "3",
        "combined",
        "combined?certificate=true",
        "combined-with-certificate",
        "archive",
        "certificate",
        "own-copy",
    ] {
        assert_eq!(file(&s, &page, n).await, (404, vec![]), "{n}");
    }
    // The visit reads the session twice and succeeds, but it is gone by the locked read.
    e.faults
        .revoke_download_on_read
        .store(3, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(file(&s, &page, "1").await, (404, vec![]));
    let mut r = s.recipients(id).await.remove(0);
    r.email = "changed@example.test".into();
    let mut tx = e.store.begin().await.unwrap();
    tx.update_recipient(
        e.a.id,
        &e.admin_viewer(),
        id,
        &r,
        signxline_store::EnvelopeKind::Envelope,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(file(&s, &page, "1").await.0, 401);
}
async fn full_sender() {
    let (s, id, page) = open(true).await;
    assert_eq!(page.body["documents"].as_array().unwrap().len(), 2);
    assert_eq!(page.body["canCombine"], true);
    for n in ["1", "2", "combined"] {
        assert_eq!(file(&s, &page, n).await.0, 200);
    }
    signxline_api::complete::verify(&*s.env.store, &s.env.api.blobs, id)
        .await
        .unwrap();
}
