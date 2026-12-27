use super::{AccountId, ApiError, Context, Serialize, console, store_error};

#[derive(Serialize)]
pub(super) struct Session {
    scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    account: Option<AccountId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    csrf: String,
}

pub(super) async fn session(ctx: &mut Context<'_>, (): ()) -> Result<Session, ApiError> {
    let account = ctx.grant.account_id;
    let name = match account {
        Some(id) => Some(
            ctx.tx
                .get_account(id)
                .await
                .map_err(store_error)?
                .ok_or(ApiError::UserAuthenticationFailed)?
                .name,
        ),
        None => None,
    };
    Ok(Session {
        scope: ctx.grant.scope.clone(),
        account,
        name,
        csrf: console::csrf_token(&ctx.state.oauth, &ctx.secret)
            .expose()
            .to_owned(),
    })
}
