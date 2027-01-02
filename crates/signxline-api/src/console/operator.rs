//! The operator's page (#150): all accounts of the server with their use,
//! limits and suspension. Only the command line makes somebody an operator.
//! It shows no envelopes, and gives no rights in an account.
use super::*;
use crate::hosting::{self, By, Limit};
use ApiError::{InvalidRequestParameter as Invalid, ResourceNotFound as Missing};
use axum::extract::{DefaultBodyLimit, FromRequest, Path};
use serde::Deserialize;
use serde_json::{Value, json};
use signxline_core::quotas::Quotas;
use signxline_store::{AccountSearch, SuspensionLevel};
use std::collections::BTreeMap;

const PAGE: i64 = 50;
const MAX_SEARCH_CHARS: usize = 200;
const MAX_REASON_CHARS: usize = 500;

#[derive(Clone, Copy, PartialEq)]
enum Action {
    List,
    Show(AccountId),
    Limits(AccountId),
    Suspend(AccountId),
    Resume(AccountId),
}
impl Action {
    fn writes(self) -> bool {
        !matches!(self, Self::List | Self::Show(_))
    }
    fn account(self) -> Option<AccountId> {
        match self {
            Self::List => None,
            Self::Show(a) | Self::Limits(a) | Self::Suspend(a) | Self::Resume(a) => Some(a),
        }
    }
    /// For the record of what was done.
    fn name(self) -> &'static str {
        match self {
            Self::List => "operator_list",
            Self::Show(_) => "operator_show",
            Self::Limits(_) => "operator_limits",
            Self::Suspend(_) => "operator_suspend",
            Self::Resume(_) => "operator_resume",
        }
    }
}

pub(super) fn routes() -> Router<Arc<ApiState>> {
    use Action::*;
    Router::new()
        .route(
            "/console/api/operator/accounts",
            get(|s, h, u, r: Request| call(s, h, u, List, r)),
        )
        .route(
            "/console/api/operator/accounts/{id}",
            get(|s, h, u, Path(id), r: Request| call(s, h, u, Show(id), r)),
        )
        .route(
            "/console/api/operator/accounts/{id}/limits",
            axum::routing::put(|s, h, u, Path(id), r: Request| call(s, h, u, Limits(id), r)),
        )
        .route(
            "/console/api/operator/accounts/{id}/suspension",
            axum::routing::put(|s, h, u, Path(id), r: Request| call(s, h, u, Suspend(id), r))
                .delete(|s, h, u, Path(id), r: Request| call(s, h, u, Resume(id), r)),
        )
        .layer(DefaultBodyLimit::max(16384))
}

/// A refusal that the page explains by its `reason`.
enum Refusal {
    Plain(ApiError),
    Named(ApiError, &'static str),
}
impl From<ApiError> for Refusal {
    fn from(e: ApiError) -> Self {
        Self::Plain(e)
    }
}

async fn call(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    uri: Uri,
    action: Action,
    request: Request,
) -> Result<Response, ApiError> {
    let ip = crate::envelopes::client_ip(&request);
    let bytes = if action.writes() {
        match axum::body::Bytes::from_request(request, &()).await {
            Ok(bytes) => bytes,
            Err(error) => return Ok(error.into_response()),
        }
    } else {
        Default::default()
    };
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let mut event = signxline_store::ConsoleAccess {
        at: state.oauth.clock.now(),
        kind: action.name(),
        request_id: policy::single(&headers, "x-request-id").map(str::to_owned),
        outcome: "denied",
        actor: None,
        owner: None,
        client: None,
        visit_kind: Some("normal"),
        envelope: None,
        affected_ids: vec![],
        version: None,
        account: action.account(),
    };
    let done = answer(
        &mut *tx, &state, &headers, &uri, action, &bytes, ip, &mut event,
    )
    .await;
    match done {
        Ok(value) => {
            event.outcome = "success";
            tx.append_console_access(&event)
                .await
                .map_err(store_error)?;
            tx.commit().await.map_err(store_error)?;
            Ok(Json(value).into_response())
        }
        Err(refusal) => {
            tx.rollback().await.map_err(store_error)?;
            let (error, reason) = match refusal {
                Refusal::Plain(error) => (error, None),
                Refusal::Named(error, reason) => (error, Some(reason)),
            };
            if event.actor.is_some()
                && matches!(
                    error,
                    ApiError::UserAuthenticationFailed | ApiError::UserLacksPermissions
                )
            {
                let mut log = state.store.begin().await.map_err(store_error)?;
                log.append_console_access(&event)
                    .await
                    .map_err(store_error)?;
                log.commit().await.map_err(store_error)?;
            }
            let Some(reason) = reason else {
                return Err(error);
            };
            let body = json!({"errorCode":error.code(),"message":error.message(),"reason":reason});
            Ok((error.status(), Json(body)).into_response())
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    search: Option<String>,
    #[serde(default)]
    suspended: bool,
    #[serde(default)]
    offset: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewSuspension {
    level: String,
    reason: String,
}

#[allow(clippy::too_many_arguments)]
async fn answer(
    tx: &mut dyn Tx,
    state: &ApiState,
    headers: &HeaderMap,
    uri: &Uri,
    action: Action,
    bytes: &[u8],
    ip: Option<String>,
    event: &mut signxline_store::ConsoleAccess,
) -> Result<Value, Refusal> {
    let lock = action.account().filter(|_| action.writes());
    let entered = policy::authenticate(
        tx,
        headers,
        policy::Door::Login,
        event.at,
        lock.map(console::AccountLock::Operate),
    )
    .await?;
    let user = entered.grant.user_id;
    event.actor = Some(user);
    if policy::single(headers, "x-console-scope") != Some(&entered.grant.scope)
        || !tx.is_operator(user).await.map_err(store_error)?
        || action.writes() && !policy::same_origin(state, headers, uri, &entered.secret)
    {
        return Err(ApiError::UserLacksPermissions.into());
    }
    let user = tx
        .get_user(user)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::UserAuthenticationFailed)?;
    // Whoever runs a customer's provider could sign in as this user.
    if tx
        .provider_of(&user.email)
        .await
        .map_err(store_error)?
        .is_some()
    {
        return Err(Refusal::Named(
            ApiError::UserLacksPermissions,
            "organisation",
        ));
    }
    // The login asks for the code of everybody who has one. Who signs in
    // elsewhere has the provider's second factor.
    if user.password_hash.is_some() && tx.get_totp(user.id).await.map_err(store_error)?.is_none() {
        return Err(Refusal::Named(
            ApiError::UserLacksPermissions,
            "second_factor",
        ));
    }
    let at = crate::envelopes::now_millis(&*state.oauth.clock);
    let Some(account) = action.account() else {
        return Ok(list(tx, uri, at).await?);
    };
    if uri.query().is_some() {
        return Err(Invalid.into());
    }
    if !action.writes() {
        return Ok(show(tx, state, account, at).await?);
    }
    let lock = entered.destination.ok_or(Missing)?;
    let by = By {
        at,
        actor: Some((user.id, user.name)),
        client_ip: ip,
    };
    match action {
        Action::Limits(_) => {
            let changes = limits(bytes)?;
            hosting::set_limits(tx, &lock, &by, &changes)
                .await
                .map_err(store_error)?;
        }
        Action::Suspend(_) => {
            let new: NewSuspension = serde_json::from_slice(bytes).map_err(|_| Invalid)?;
            let level = match new.level.as_str() {
                "sending" => SuspensionLevel::Sending,
                "all" => SuspensionLevel::All,
                _ => return Err(Invalid.into()),
            };
            let reason = new.reason.trim();
            if reason.is_empty()
                || reason.chars().count() > MAX_REASON_CHARS
                || reason.chars().any(char::is_control)
            {
                return Err(Refusal::Named(Invalid, "reason"));
            }
            hosting::suspend(tx, &lock, &by, level, reason.into())
                .await
                .map_err(store_error)?;
        }
        Action::Resume(_) => {
            // Somebody else may have been faster. The answer shows how it is.
            hosting::resume(tx, &lock, &by).await.map_err(store_error)?;
        }
        Action::List | Action::Show(_) => return Err(ApiError::Internal.into()),
    }
    Ok(show(tx, state, account, at).await?)
}

/// `{"users": 5, "storage_mib": "unlimited", "envelopes_per_month": "default"}`
fn limits(bytes: &[u8]) -> Result<BTreeMap<String, Limit>, Refusal> {
    let given: BTreeMap<String, Value> = serde_json::from_slice(bytes).map_err(|_| Invalid)?;
    let known = Quotas::default().fields();
    let mut changes = BTreeMap::new();
    for (field, value) in given {
        if !known.iter().any(|(name, _)| *name == field) {
            return Err(Invalid.into());
        }
        let limit = match &value {
            Value::String(s) if s == "default" => None,
            Value::String(s) if s == "unlimited" => Some(None),
            _ => Some(Some(
                value
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or(Refusal::Named(Invalid, "limit"))?,
            )),
        };
        changes.insert(field, limit);
    }
    Ok(changes)
}

async fn list(tx: &mut dyn Tx, uri: &Uri, at: OffsetDateTime) -> Result<Value, ApiError> {
    let axum::extract::Query(query) =
        axum::extract::Query::<Query>::try_from_uri(uri).map_err(|_| Invalid)?;
    let text = query.search.map(|s| s.trim().to_owned());
    let text = text.filter(|s| !s.is_empty());
    if text
        .as_ref()
        .is_some_and(|s| s.chars().count() > MAX_SEARCH_CHARS || s.contains('\0'))
    {
        return Err(Invalid);
    }
    let search = AccountSearch {
        text,
        suspended: query.suspended,
        day: at.date(),
        offset: query.offset.into(),
        limit: PAGE,
    };
    let (rows, total) = tx.search_accounts(&search).await.map_err(store_error)?;
    let rows: Vec<_> = rows
        .into_iter()
        .map(|a| {
            json!({"id":a.id,"name":a.name,"envelopes":a.envelopes,"users":a.users,
                "suspended":a.suspended.map(SuspensionLevel::as_str)})
        })
        .collect();
    Ok(json!({"accounts":rows,"total":total}))
}

async fn show(
    tx: &mut dyn Tx,
    state: &ApiState,
    id: AccountId,
    at: OffsetDateTime,
) -> Result<Value, ApiError> {
    let account = tx.get_account(id).await.map_err(store_error)?;
    let account = account.ok_or(Missing)?;
    let usage = tx.usage(id, at.date()).await.map_err(store_error)?;
    let own = tx.account_limits(id).await.map_err(store_error)?;
    let limits: Vec<_> = state
        .quotas
        .fields()
        .into_iter()
        .map(|(field, default)| {
            json!({"field":field,"default":default,"own":match own.get(field) {
                Some(Some(n)) => json!(n),
                Some(None) => json!("unlimited"),
                None => Value::Null,
            }})
        })
        .collect();
    let suspension = match tx.suspension(id).await.map_err(store_error)? {
        Some(s) => json!({"level":s.level.as_str(),"reason":s.reason,
            "since":crate::model::date_time(s.since)?}),
        None => Value::Null,
    };
    Ok(
        json!({"id":id,"name":account.name,"created":crate::model::date_time(account.created_at)?,
        "suspension":suspension,"limits":limits,
        "usage":{"envelopesThisMonth":usage.month_envelopes,"recipientsToday":usage.day_recipients,
            "envelopes":usage.total_envelopes,"recipients":usage.total_recipients,
            "users":usage.users,"storedBytes":usage.stored_bytes}}),
    )
}
