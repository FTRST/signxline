use super::{
    AccountId, ApiError, Context, Serialize, console,
    policy::{Operation, Resource, authorize_console},
    store_error,
};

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
    #[serde(skip_serializing_if = "Option::is_none")]
    step: Option<super::settings::Step>,
    #[serde(skip_serializing_if = "Option::is_none")]
    visit: Option<super::visit::VisitInfo>,
    rights: Vec<&'static str>,
    max_bytes: u64,
    max_files: usize,
    mail: bool,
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
    for (m, name) in ctx
        .tx
        .named_memberships(auth.viewer.actor)
        .await
        .map_err(store_error)?
    {
        // A visit is told of no other account.
        if ctx.entry != super::policy::Entry::Normal && Some(m.account_id) != ctx.grant.account_id {
            continue;
        }
        accounts.push(MembershipInfo {
            id: m.account_id,
            name,
            role: match m.profile {
                signxline_store::Profile::Builtin(profile) => profile.as_str(),
                profile if profile.is_admin() => "admin",
                signxline_store::Profile::Own { rights, .. }
                    if rights.has(signxline_core::rights::Right::Send) =>
                {
                    "sender"
                }
                signxline_store::Profile::Own { .. } => "viewer",
            },
        });
    }
    let mut rights = vec![Operation::Logout.name()];
    let selected = accounts.iter().find(|a| Some(a.id) == ctx.grant.account_id);
    if selected.is_some() {
        rights.push(Operation::List.name());
        rights.push(Operation::Create.name());
        rights.extend_from_slice(super::permissions::OTHER);
        rights.extend_from_slice(super::permissions::EDIT);
    }
    if accounts.len() > usize::from(selected.is_some()) {
        rights.push("switch");
    }
    let step = match ctx.entry {
        super::policy::Entry::Normal => None,
        super::policy::Entry::Visit { step, .. } => {
            if selected.is_none() {
                return Err(ApiError::UserAuthenticationFailed);
            }
            rights.retain(|r| ctx.entry.allows(r));
            Some(step)
        }
    };
    rights.retain(|r| super::permissions::offered(ctx.rights, r));
    if step.is_none()
        && selected.is_some()
        && Operation::Members(super::members::Action::List)
            .check()
            .allows(ctx.rights)
    {
        rights.push("members");
    }
    if step.is_none()
        && selected.is_some()
        && Operation::Keys(super::keys::Action::List)
            .check()
            .allows(ctx.rights)
    {
        rights.push("keys");
    }
    if step.is_none()
        && let Some(a) = selected
        && Operation::Brands(super::brands::Action::List)
            .check()
            .allows(ctx.rights)
        && crate::account_settings::can_brand(ctx.tx, ctx.state, a.id).await?
    {
        rights.push("brands");
    }
    if step.is_none() && selected.is_some() {
        rights.push(Operation::Desktop.name());
    }
    if step.is_none()
        && ctx
            .tx
            .is_operator(ctx.grant.user_id)
            .await
            .map_err(store_error)?
    {
        rights.push("operator");
    }
    let visit = match (step, selected) {
        (Some(_), Some(account)) => super::visit::info(ctx, &account.name).await?,
        _ => None,
    };
    Ok(Session {
        step,
        visit,
        scope: auth.scope,
        account: selected.map(|a| a.id),
        name: selected.map(|a| a.name.clone()),
        csrf: console::csrf_token(&ctx.state.oauth, &ctx.secret)
            .expose()
            .to_owned(),
        expires_at: crate::model::date_time(ctx.grant.expires_at)?,
        accounts,
        rights,
        max_bytes: ctx.state.config.envelope_max_bytes,
        mail: ctx.state.mail,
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

#[derive(Clone, Copy, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct AccountChoice {
    pub(super) account_id: AccountId,
}

pub(super) async fn switch_account(
    ctx: &mut Context<'_>,
    choice: AccountChoice,
    destination: Option<signxline_store::RightsLock>,
) -> Result<Session, ApiError> {
    use signxline_oauth::random;
    authorize_console(
        ctx,
        Resource {
            operation: Operation::Switch(choice),
            envelope_id: None,
        },
    )
    .await?;
    if ctx.grant.account_id == Some(choice.account_id) {
        return Err(ApiError::UserLacksPermissions);
    }
    let lock = destination.ok_or(ApiError::UserLacksPermissions)?;
    let user = ctx.grant.user_id;
    *ctx.held = Some(
        ctx.tx
            .rights_of(&lock, user, user)
            .await
            .map_err(store_error)?
            .filter(|h| h.account() == choice.account_id)
            .ok_or(ApiError::UserLacksPermissions)?,
    );
    if !ctx
        .tx
        .delete_console_grant(random::hash(ctx.secret.expose()))
        .await
        .map_err(store_error)?
    {
        return Err(ApiError::UserAuthenticationFailed);
    }
    ctx.secret = random::token();
    ctx.grant.scope = random::token().expose().to_owned();
    ctx.grant.account_id = Some(choice.account_id);
    ctx.tx
        .insert_console_grant(random::hash(ctx.secret.expose()), &ctx.grant)
        .await
        .map_err(store_error)?;
    session(ctx, ()).await
}
