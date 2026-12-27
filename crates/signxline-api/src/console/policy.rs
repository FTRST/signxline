use super::{ApiError, Context, EnvelopeId, HeaderMap, Viewer, console, store_error};
use signxline_core::Secret;
use signxline_store::{Account, ConsoleGrant, Tx};
use time::OffsetDateTime;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Operation {
    Session,
    List,
    Logout,
    Switch(super::session::AccountChoice),
}

impl Operation {
    pub fn writes(self) -> bool {
        matches!(self, Self::Logout | Self::Switch(_))
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::List => "list",
            Self::Switch(_) => "switch",
            Self::Logout => "logout",
        }
    }
}

pub(super) struct Resource {
    pub envelope_id: Option<EnvelopeId>,
    pub operation: Operation,
}

pub(super) struct Authority {
    pub viewer: Viewer,
    pub account: Option<Account>,
    pub scope: String,
}

pub(super) async fn authenticate(
    tx: &mut dyn Tx,
    headers: &HeaderMap,
    now: OffsetDateTime,
) -> Result<(Secret, ConsoleGrant), ApiError> {
    use ApiError::UserAuthenticationFailed as Denied;
    let secret = console::credential(headers).ok_or(Denied)?;
    let grant = console::checked_grant(tx, &secret, now)
        .await
        .map_err(store_error)?
        .ok_or(Denied)?;
    Ok((secret, grant))
}

fn single<'a>(headers: &'a HeaderMap, key: &str) -> Option<&'a str> {
    let mut values = headers.get_all(key).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn check_binding(ctx: &Context<'_>, op: Operation) -> Result<(), ApiError> {
    let h = ctx.headers;
    let denied = ApiError::UserLacksPermissions;
    if single(h, "x-console-scope") != Some(&ctx.grant.scope) {
        return Err(denied);
    }
    match ctx.grant.account_id {
        Some(a) if single(h, "x-console-account") == Some(&a.to_string()) => {}
        None if op == Operation::Logout && !h.contains_key("x-console-account") => {}
        _ => return Err(denied),
    }
    if op.writes() {
        let oauth = &ctx.state.oauth;
        let scheme = if oauth.dev_http { "http" } else { "https" };
        let host = ctx
            .uri
            .authority()
            .map(|a| a.as_str())
            .or_else(|| single(h, "host"))
            .ok_or(ApiError::UserLacksPermissions)?;
        if single(h, "origin") != Some(&format!("{scheme}://{host}"))
            || !single(h, "x-console-csrf")
                .is_some_and(|t| console::verify_csrf(oauth, &ctx.secret, t))
        {
            return Err(denied);
        }
    }
    Ok(())
}

pub(super) async fn authorize_console(
    ctx: &mut Context<'_>,
    input: Resource,
) -> Result<Authority, ApiError> {
    if input.operation != Operation::Session {
        check_binding(ctx, input.operation)?;
    }
    // None of these operations accepts an individual envelope.
    if input.envelope_id.is_some() {
        return Err(ApiError::UserLacksPermissions);
    }
    let user = ctx.grant.user_id;
    let mut viewer = Viewer { user, admin: false };
    let mut account = None;
    if let Some(id) = ctx.grant.account_id {
        if !ctx.tx.hold_member(id, user).await.map_err(store_error)? {
            return Err(ApiError::UserAuthenticationFailed);
        }
        let memberships = ctx
            .tx
            .memberships_for_user(user)
            .await
            .map_err(store_error)?;
        viewer = crate::guard::viewer(user, id, &memberships);
        account = Some(
            ctx.tx
                .get_account(id)
                .await
                .map_err(store_error)?
                .ok_or(ApiError::UserAuthenticationFailed)?,
        );
    }
    ctx.now = ctx.state.oauth.clock.now();
    if ctx.now >= ctx.grant.expires_at {
        return Err(ApiError::UserAuthenticationFailed);
    }
    Ok(Authority {
        viewer,
        account,
        scope: ctx.grant.scope.clone(),
    })
}
