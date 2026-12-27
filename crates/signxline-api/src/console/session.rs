use super::{
    AccountId, ApiError, Context, Serialize, console,
    policy::{Operation, Resource, authorize_console},
    store_error,
};
use signxline_store::Role;

#[derive(Serialize)]
struct MembershipInfo {
    id: AccountId,
    name: String,
    role: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Session {
    scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    account: Option<AccountId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    csrf: String,
    expires_at: String,
    accounts: Vec<MembershipInfo>,
    rights: Vec<&'static str>,
    max_bytes: u64,
    max_files: usize,
}

pub(super) async fn session(ctx: &mut Context<'_>, (): ()) -> Result<Session, ApiError> {
    let auth = authorize_console(
        ctx,
        Resource {
            operation: Operation::Session,
            envelope_id: None,
        },
    )
    .await?;
    let mut accounts = Vec::new();
    for m in ctx
        .tx
        .memberships_for_user(auth.viewer.user)
        .await
        .map_err(store_error)?
    {
        let a = ctx
            .tx
            .get_account(m.account_id)
            .await
            .map_err(store_error)?
            .ok_or(ApiError::UserAuthenticationFailed)?;
        accounts.push(MembershipInfo {
            id: a.id,
            name: a.name,
            role: match m.role {
                Role::Sender => "sender",
                Role::Admin => "admin",
            },
        });
    }
    let mut rights = vec![Operation::Logout.name()];
    if auth.account.is_some() {
        rights.push(Operation::List.name());
    }
    Ok(Session {
        scope: auth.scope,
        account: ctx.grant.account_id,
        name: auth.account.map(|a| a.name),
        csrf: console::csrf_token(&ctx.state.oauth, &ctx.secret)
            .expose()
            .to_owned(),
        expires_at: crate::model::date_time(ctx.grant.expires_at)?,
        accounts,
        rights,
        max_bytes: ctx.state.config.envelope_max_bytes,
        max_files: crate::model::MAX_ITEMS,
    })
}

pub(super) async fn logout(ctx: &mut Context<'_>, (): ()) -> Result<(), ApiError> {
    authorize_console(
        ctx,
        Resource {
            operation: Operation::Logout,
            envelope_id: None,
        },
    )
    .await?;
    if !ctx
        .tx
        .delete_login_session(ctx.grant.session_hash)
        .await
        .map_err(store_error)?
    {
        return Err(ApiError::UserAuthenticationFailed);
    }
    Ok(())
}
