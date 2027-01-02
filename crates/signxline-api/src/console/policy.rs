use super::settings::{Settings, Step, VisitKind};
use super::{ApiError, Context, EnvelopeId, HeaderMap, Viewer, console, store_error};
use aws_lc_rs::constant_time::verify_slices_are_equal;
use signxline_core::{IntegrationKeyId, Secret};
use signxline_oauth::random;
use signxline_store::{Account, ConsoleGrant, Tx};
use time::OffsetDateTime;
use uuid::Uuid;

/// What a request came in by. It limits the rights of the person.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Entry {
    Normal,
    Visit {
        client: IntegrationKeyId,
        kind: VisitKind,
        settings: Settings,
        step: Step,
        target: Option<EnvelopeId>,
    },
}

impl Entry {
    /// For the record of what was done.
    pub fn kind(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Visit { kind, .. } => kind.name(),
        }
    }
    pub fn client(self) -> Option<IntegrationKeyId> {
        match self {
            Self::Normal => None,
            Self::Visit { client, .. } => Some(client),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Operation {
    Members(super::members::Action),
    Brands(super::brands::Action),
    Keys(super::keys::Action),
    Upload(Option<EnvelopeId>),
    Create,
    Save(super::read::Id),
    Prepare(super::read::Id),
    Review(super::read::Id),
    Act(super::actions::ActionKey),
    Receipt,
    Snapshot(super::read::Id),
    History(super::read::Id),
    Download(super::read::FileKey),
    Pages(super::read::Id),
    Image(super::read::Id),
    Session,
    Desktop,
    List,
    Folders,
    Logout,
    Switch(super::session::AccountChoice),
    Step(super::visit::StepChange),
    Finish(super::visit::Finish),
}

impl Operation {
    pub fn least(self) -> crate::access::Need {
        use crate::access::Need;
        use signxline_core::rights::Right;
        match self {
            Self::Members(_) | Self::Brands(_) | Self::Keys(_) => Need::Right(Right::Admin),
            Self::Upload(_) => Need::Right(Right::Upload),
            Self::Create
            | Self::Save(_)
            | Self::Prepare(_)
            | Self::Review(_)
            | Self::Act(_)
            | Self::Step(_)
            | Self::Finish(_) => Need::Right(Right::Send),
            Self::Receipt
            | Self::Snapshot(_)
            | Self::History(_)
            | Self::Download(_)
            | Self::Pages(_)
            | Self::Image(_)
            | Self::Session
            | Self::Desktop
            | Self::List
            | Self::Folders
            | Self::Logout
            | Self::Switch(_) => Need::Member,
        }
    }
    pub fn check(self) -> crate::access::Check {
        // An upload is for a draft, and a draft here starts with an upload.
        let mut check = crate::access::Check::console(self.least());
        // Review needs proof of origin, but only rehearses the change.
        check.writes = self.writes() && !matches!(self, Self::Review(_));
        check.send = matches!(self, Self::Upload(_));
        check.body(matches!(self, Self::Create))
    }
    pub fn writes(self) -> bool {
        match self {
            Self::Members(action) => action.writes(),
            Self::Brands(action) => action.writes(),
            Self::Keys(action) => action.writes(),
            Self::Upload(_)
            | Self::Create
            | Self::Save(_)
            | Self::Prepare(_)
            | Self::Review(_)
            | Self::Act(_)
            | Self::Logout
            | Self::Switch(_)
            | Self::Step(_)
            | Self::Finish(_) => true,
            Self::Receipt
            | Self::Snapshot(_)
            | Self::History(_)
            | Self::Download(_)
            | Self::Pages(_)
            | Self::Image(_)
            | Self::Session
            | Self::Desktop
            | Self::List
            | Self::Folders => false,
        }
    }

    pub fn records_success(self) -> bool {
        // A review needs the same proof of origin as a write, but writes nothing.
        self.writes() && !matches!(self, Self::Review(_))
            || matches!(self, Self::Download(_) | Self::Members(_))
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Members(_) => "members",
            Self::Brands(_) => "brands",
            Self::Keys(_) => "keys",
            Self::Upload(_) => "upload",
            Self::Create => "create",
            Self::Save(_) => "save",
            Self::Prepare(_) => "prepare",
            Self::Review(_) => "review",
            Self::Act(key) => key.action.name(),
            Self::Receipt => "receipt",
            Self::Snapshot(_) => "snapshot",
            Self::History(_) => "history",
            Self::Download(_) => "download",
            Self::Pages(_) => "pages",
            Self::Image(_) => "image",
            Self::Session => "session",
            Self::Desktop => "desktop",
            Self::List => "list",
            Self::Folders => "folders",
            Self::Switch(_) => "switch",
            Self::Logout => "logout",
            Self::Step(_) => "step",
            Self::Finish(_) => "finish",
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

/// Whose credential a request has to bring. Only its path says so.
#[derive(Clone, Copy)]
pub(super) enum Door {
    Login,
    Visit(Uuid),
}

pub(super) fn door(uri: &axum::http::Uri) -> Result<Door, ApiError> {
    let Some(rest) = uri.path().strip_prefix("/console/visit/") else {
        return Ok(Door::Login);
    };
    let id = rest.split('/').next().and_then(|id| id.parse().ok());
    id.map(Door::Visit)
        .ok_or(ApiError::UserAuthenticationFailed)
}

pub(super) struct Entered {
    pub destination: Option<signxline_store::RightsLock>,
    pub secret: Secret,
    pub grant: ConsoleGrant,
    pub entry: Entry,
}

pub(super) async fn authenticate(
    tx: &mut dyn Tx,
    headers: &HeaderMap,
    door: Door,
    now: OffsetDateTime,
    requested: Option<console::AccountLock>,
) -> Result<Entered, ApiError> {
    use ApiError::UserAuthenticationFailed as Denied;
    if let Door::Visit(id) = door {
        let secret = console::visit_credential(headers).ok_or(Denied)?;
        let hash = random::hash(secret.expose());
        let visit = tx.hold_console_visit(id).await.map_err(store_error)?;
        let visit = visit
            .filter(|v| verify_slices_are_equal(&v.secret_hash, &hash).is_ok())
            .ok_or(Denied)?;
        let expires_at = visit.ends_at();
        if now >= expires_at {
            return Err(Denied);
        }
        return Ok(Entered {
            destination: None,
            entry: super::visit::entry(&visit)?,
            grant: ConsoleGrant {
                // A login's scope has no colon.
                scope: format!("visit:{id}"),
                session_hash: hash,
                user_id: visit.issuer,
                account_id: Some(visit.account),
                expires_at,
            },
            secret,
        });
    }
    let secret = console::credential(headers).ok_or(Denied)?;
    let (grant, destination) = console::checked_grant(tx, &secret, now, requested)
        .await
        .map_err(store_error)?
        .ok_or(Denied)?;
    Ok(Entered {
        destination,
        secret,
        grant,
        entry: Entry::Normal,
    })
}

pub(super) fn single<'a>(headers: &'a HeaderMap, key: &str) -> Option<&'a str> {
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
        _ if matches!(op, Operation::Logout | Operation::Switch(_))
            && !h.contains_key("x-console-account") => {}
        _ => return Err(denied),
    }
    if op.writes() && !same_origin(ctx.state, h, ctx.uri, &ctx.secret) {
        return Err(denied);
    }
    Ok(())
}

/// Whether the console's own page sent a change.
pub(super) fn same_origin(
    state: &super::ApiState,
    h: &HeaderMap,
    uri: &axum::http::Uri,
    secret: &Secret,
) -> bool {
    let oauth = &state.oauth;
    let scheme = if oauth.dev_http { "http" } else { "https" };
    let host = uri.authority().map(|a| a.as_str());
    host.or_else(|| single(h, "host"))
        .is_some_and(|host| single(h, "origin") == Some(&format!("{scheme}://{host}")))
        && single(h, "x-console-csrf").is_some_and(|t| console::verify_csrf(oauth, secret, t))
}

pub(super) async fn authorize_console(
    ctx: &mut Context<'_>,
    input: Resource,
) -> Result<Authority, ApiError> {
    if input.operation != Operation::Session {
        check_binding(ctx, input.operation)?;
    }
    if input.envelope_id.is_some()
        != matches!(
            input.operation,
            Operation::Upload(Some(_))
                | Operation::Save(_)
                | Operation::Prepare(_)
                | Operation::Review(_)
                | Operation::Act(_)
                | Operation::Snapshot(_)
                | Operation::History(_)
                | Operation::Download(_)
                | Operation::Pages(_)
                | Operation::Image(_)
        )
    {
        return Err(ApiError::UserLacksPermissions);
    }
    ctx.entry.request(input.operation, input.envelope_id)?;
    let user = ctx.grant.user_id;
    let mut viewer = Viewer::new(user, false);
    if input.operation == Operation::Logout
        && let Some(id) = ctx.grant.account_id
    {
        let lock = ctx.tx.share_rights(id).await.map_err(store_error)?;
        // Logout remains available after the membership ends.
        *ctx.held = ctx
            .tx
            .rights_of(&lock, user, user)
            .await
            .map_err(store_error)?;
    }
    if input.operation == Operation::Session
        && let Some(id) = ctx.grant.account_id
    {
        ctx.rights = ctx
            .tx
            .read_rights(id, user)
            .await
            .map_err(store_error)?
            .unwrap_or_default();
    }
    if let Some(id) = ctx.grant.account_id
        && !matches!(
            input.operation,
            Operation::Session | Operation::Switch(_) | Operation::Logout
        )
    {
        let lock = ctx.tx.share_rights(id).await.map_err(store_error)?;
        let held = ctx
            .tx
            .rights_of(&lock, user, user)
            .await
            .map_err(store_error)?
            .ok_or(ApiError::UserAuthenticationFailed)?;
        input
            .operation
            .check()
            .member(held.rights, held.suspension)?;
        ctx.rights = held.rights;
        viewer.scope = held.scope;
        *ctx.held = Some(held);
    }
    // Discovery omits the account header's value after membership removal.
    if matches!(input.operation, Operation::Logout | Operation::Switch(_))
        && !ctx.headers.contains_key("x-console-account")
        && let Some(id) = ctx.grant.account_id
        && ctx
            .tx
            .read_rights(id, user)
            .await
            .map_err(store_error)?
            .is_some()
    {
        return Err(ApiError::UserLacksPermissions);
    }
    // Requests that name the envelope check that by themselves.
    if input.envelope_id.is_none()
        && ctx.entry != Entry::Normal
        && let Some(id) = ctx.grant.account_id
        && !super::visit::reaches(&mut *ctx.tx, id, user, ctx.entry).await?
    {
        return Err(ApiError::UserAuthenticationFailed);
    }

    let mut account = None;
    if !matches!(
        input.operation,
        Operation::Session | Operation::Logout | Operation::Switch(_)
    ) && let Some(id) = ctx.grant.account_id
    {
        account = Some(
            ctx.tx
                .get_account(id)
                .await
                .map_err(store_error)?
                .ok_or(ApiError::UserAuthenticationFailed)?,
        );
    }
    if let Some(envelope) = input.envelope_id {
        let id = account.as_ref().ok_or(ApiError::UserLacksPermissions)?.id;
        if !ctx
            .tx
            .lock_envelope(
                id,
                &viewer,
                envelope,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .map_err(store_error)?
        {
            return Err(ApiError::EnvelopeDoesNotExist);
        }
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

#[test]
fn operation_effects() {
    for op in [
        Operation::Session,
        Operation::Desktop,
        Operation::List,
        Operation::Folders,
    ] {
        assert!(!op.writes() && !op.records_success());
    }
    let switch = Operation::Switch(
        serde_json::from_value(serde_json::json!({"accountId":signxline_core::AccountId::new()}))
            .unwrap(),
    );
    for op in [Operation::Logout, switch] {
        assert!(op.writes() && op.records_success());
    }
}
