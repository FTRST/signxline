use crate::common::Answer;
use crate::{common::Signing, visible::setup};
use axum::http::Method;
use serde_json::json;
use signxline_core::EnvelopeId;
pub async fn finish() -> (Signing, EnvelopeId, Answer) {
    let (s, b, id) = setup().await;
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
    (s, id, done)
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
pub async fn sealed() -> (Signing, EnvelopeId) {
    let (s, id, _) = finish().await;
    let e = &s.env;
    let keys =
        signxline_seal::Keys::new(e.store.clone(), e.ring.clone(), e.clock.clone(), None, None);
    signxline_api::complete::complete(&e.api, id, &keys, &e.api.fonts, &LocalSeal)
        .await
        .unwrap();
    (s, id)
}
