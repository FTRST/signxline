mod common;
use axum::{
    body::{Body, to_bytes},
    http::{Method, Request},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use common::*;
use serde_json::json;
use tower::ServiceExt;
on_both_databases! {download_headers,download_visibility,}

async fn download_headers() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e
        .create_envelope(
            &token,
            &json!({"documents":[inline_doc(1,&pdf(100))],"status":"created"}),
        )
        .await;
    let path = account_path(e.a.id, &format!("/envelopes/{id}/documents/1"));
    let req = Request::builder()
        .uri(&path)
        .header("host", REST_HOST)
        .header("authorization", format!("Bearer {token}"))
        .header("content-transfer-encoding", "base64")
        .body(Body::empty())
        .unwrap();
    let res = e.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(
        to_bytes(res.into_body(), usize::MAX).await.unwrap(),
        STANDARD.encode(pdf(100))
    );
    let got = e
        .send(
            REST_HOST,
            Method::GET,
            &format!("{path}?encrypt=true"),
            Some(&token),
            None,
        )
        .await;
    assert!(got.0.is_client_error());
}

async fn download_visibility() {
    let e = env().await;
    e.add_member(e.sender_a.id, e.b.id, signxline_store::Builtin::Sender)
        .await;
    let token = e.token(&e.sender_a, e.b.id, &["signature"]).await;
    let id = e
        .create_envelope(
            &e.token_a(&e.sender_a).await,
            &json!({"status":"created","documents":[inline_doc(1,&pdf(100))]}),
        )
        .await;
    for name in ["1", "archive", "combined", "certificate", "portfolio"] {
        let mut answers = vec![];
        for key in [id, signxline_core::EnvelopeId::new()] {
            let path = account_path(e.b.id, &format!("/envelopes/{key}/documents/{name}"));
            let (status, _, body) = e
                .send(REST_HOST, Method::GET, &path, Some(&token), None)
                .await;
            assert!(status.is_client_error());
            answers.push((status, body));
        }
        assert_eq!(answers[0], answers[1]);
    }
}
