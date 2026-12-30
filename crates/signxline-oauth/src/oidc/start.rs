use super::*;
use crate::authorize::{Param, param};
use axum::extract::ConnectInfo;

pub(super) async fn start(
    State(state): State<Arc<OAuthState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Result<Response, PageError> {
    let b = Browser::read(&state, peer, &req, Kind::OidcStart)?;
    if !matches!(param(&b.params,"request_id"),Param::One(id) if id==b.id.expose()) {
        return Err(PageError::Expired);
    }
    let value = random::token();
    let mut tx = state.store.begin().await.map_err(db)?;
    let (until, force) = b.pending(&mut *tx, state.clock.now()).await?;
    tx.put_oidc_attempt(random::hash(value.expose()), b.hash, b.binding, until)
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)?;
    let (nonce, verifier) = b.secrets(&state, value.expose());
    let url = match b
        .client
        .authorize_url(&Ask {
            state: value.expose(),
            nonce: &nonce,
            challenge: &B64.encode(random::hash(&verifier)),
            prompt_login: force.is_some(),
        })
        .await
    {
        Ok(url) => url,
        Err(error) => return provider(&state, &b, error).await,
    };
    Ok(Redirect::to(url.as_str()).into_response())
}
