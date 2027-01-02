//! First-party sign-in uses the login session without an OAuth client.
use crate::{
    OAuthState,
    authorize::{REQUEST_LIFETIME, continue_request},
    csrf,
    pages::{LoginPage, PageError, server_error},
    random,
    session::{CookieKind, read_cookie},
};
use axum::{
    Router,
    extract::{ConnectInfo, State},
    http::{HeaderMap, HeaderValue, header},
    response::{AppendHeaders, IntoResponse, Redirect, Response},
    routing::get,
};
use signxline_core::Secret;
use signxline_store::{ConsoleGrant, LoginSession, StoreError, Tx, UserStatus};
use std::net::SocketAddr;
use std::sync::Arc;
use time::OffsetDateTime;
use uuid::Uuid;

pub(crate) const HOME: &str = "/console/";
const COOKIE: &str = "__Host-signxline_console";

pub fn login_router(state: Arc<OAuthState>) -> Router {
    Router::new()
        .route("/console/login", get(login))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::oidc::canonical,
        ))
        .with_state(state)
}

async fn login(
    State(state): State<Arc<OAuthState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    uri: axum::http::Uri,
    headers: HeaderMap,
) -> Result<Response, PageError> {
    let now = state.clock.now();
    crate::limits::check_login_page(&state, peer, now)?;
    // An invitation may belong to someone else. Keep the old session
    // until a successful sign-in replaces it.
    let query = uri.query().unwrap_or_default().as_bytes();
    let query: Vec<_> = url::form_urlencoded::parse(query).collect();
    let given = |name: &str| query.iter().find(|(n, _)| n == name).map(|(_, v)| &**v);
    let switch = state.callback_host().is_some() && given("switch") == Some("1");
    // An invitation names the provider of its address.
    let account = match given("account").and_then(|id| id.parse().ok()) {
        Some(id) => crate::oidc::of_account(&state, id)
            .await
            .map_err(|e| server_error("store", &e))?,
        None => None,
    };
    let session = CookieKind::Session
        .read(&headers, state.dev_http)
        .filter(|_| !switch);
    let pre = random::token();
    let request = crate::oidc::request_id(&state, pre.expose());
    let bind = async {
        let mut tx = state.store.begin().await?;
        let live = match &session {
            Some(s) => tx
                .get_login_session(random::hash(s.expose()), now)
                .await?
                .is_some(),
            None => false,
        };
        let binding = session.as_ref().filter(|_| live).unwrap_or(&pre);
        tx.insert_console_pending(
            random::hash(request.expose()),
            random::hash(binding.expose()),
            now + REQUEST_LIFETIME,
        )
        .await?;
        tx.commit().await?;
        Ok::<_, StoreError>(live)
    }
    .await
    .map_err(|e| server_error("store", &e))?;
    if let Some(session) = session.filter(|_| bind) {
        return Ok(continue_request(&state, request.expose(), &session).await);
    }
    let set = CookieKind::PreLogin
        .set(state.dev_http, &pre)
        .map_err(|e| server_error("cookie", &e))?;
    let organisation = crate::oidc::offered(&state)
        .await
        .map_err(|e| server_error("store", &e))?;
    let offer = match &account {
        Some(p) => Some(crate::oidc::Offer::account(&state, p)),
        None => crate::oidc::Offer::server(&state),
    };
    let page = LoginPage {
        signup: state.signup.enabled,
        oidc: offer.as_ref(),
        organisation: organisation && account.is_none(),
        key_name: "signxline",
        request_id: request.expose(),
        csrf: csrf::token(&state.keyring, pre.expose()).expose(),
        email: "",
        failed: false,
        redirect_uri: HOME,
    }
    .render();
    Ok((AppendHeaders([(header::SET_COOKIE, set)]), page).into_response())
}

pub fn credential(headers: &HeaderMap) -> Option<Secret> {
    read_cookie(headers, COOKIE)
}

const VISIT_COOKIE: &str = "__Secure-signxline_visit";

pub fn visit_credential(headers: &HeaderMap) -> Option<Secret> {
    read_cookie(headers, VISIT_COOKIE)
}

/// Its path is the visit's own, so that two visits and the login don't meet.
/// It outlasts the visit by the time in which the way back can be asked for.
/// In a frame of another site a browser sends no `Lax` cookie.
pub fn visit_cookie(visit: Uuid, secret: &Secret, framed: bool) -> Option<HeaderValue> {
    let site = if framed {
        "SameSite=None; Partitioned"
    } else {
        "SameSite=Lax"
    };
    let mut cookie = HeaderValue::from_str(&format!(
        "{VISIT_COOKIE}={}; Path=/console/visit/{visit}/; Max-Age=7500; Secure; HttpOnly; {site}",
        secret.expose()
    ))
    .ok()?;
    cookie.set_sensitive(true);
    Some(cookie)
}

pub fn csrf_token(state: &OAuthState, secret: &Secret) -> Secret {
    csrf::token(&state.keyring, &format!("console:{}", secret.expose()))
}

pub fn verify_csrf(state: &OAuthState, secret: &Secret, given: &str) -> bool {
    csrf::verify(
        &state.keyring,
        &format!("console:{}", secret.expose()),
        given,
    )
}

pub fn deleted_cookies(dev_http: bool) -> [HeaderValue; 2] {
    [
        CookieKind::Session.delete(dev_http),
        HeaderValue::from_static(
            "__Host-signxline_console=; Max-Age=0; Path=/; Secure; HttpOnly; SameSite=Lax",
        ),
    ]
}

pub enum AccountLock {
    Switch(signxline_core::AccountId),
    Change,
    /// Any account, to change it. Only an operator gets its lock.
    Operate(signxline_core::AccountId),
}

pub async fn checked_grant(
    tx: &mut dyn Tx,
    secret: &Secret,
    now: OffsetDateTime,
    requested: Option<AccountLock>,
) -> Result<Option<(ConsoleGrant, Option<signxline_store::RightsLock>)>, StoreError> {
    let hash = random::hash(secret.expose());
    // Discover both accounts before locking the login, then verify the grant.
    let Some(candidate) = tx.console_grant(hash, now, false).await? else {
        return Ok(None);
    };
    let switch = match requested {
        Some(AccountLock::Switch(id)) => Some(id),
        _ => None,
    };
    let binding = candidate.session_hash;
    let mut accounts: Vec<_> = candidate.account_id.into_iter().collect();
    if let Some(id) = switch
        && tx
            .memberships_for_user(candidate.user_id)
            .await?
            .iter()
            .any(|m| m.account_id == id)
    {
        accounts.push(id);
    }
    let operated = match requested {
        Some(AccountLock::Operate(id))
            if tx.is_operator(candidate.user_id).await? && tx.get_account(id).await?.is_some() =>
        {
            accounts.push(id);
            Some(id)
        }
        _ => None,
    };
    accounts.sort_unstable();
    accounts.dedup();
    let mut destination = None;
    for id in accounts {
        let change = matches!(requested, Some(AccountLock::Change)) || Some(id) == operated;
        let lock = if change {
            tx.change_rights(id).await?
        } else {
            tx.share_rights(id).await?
        };
        if change || Some(id) == switch {
            destination = Some(lock);
        }
    }
    let Some(login) = checked_login(tx, binding, now).await? else {
        return Ok(None);
    };
    Ok(tx
        .console_grant(hash, now, true)
        .await?
        .filter(|grant| {
            grant.account_id == candidate.account_id
                && grant.user_id == candidate.user_id
                && grant.session_hash == binding
                && grant.user_id == login.user_id
                && grant.expires_at == login.expires_at
        })
        .map(|grant| (grant, destination)))
}

async fn checked_login(
    tx: &mut dyn Tx,
    binding: [u8; 32],
    now: OffsetDateTime,
) -> Result<Option<LoginSession>, StoreError> {
    let Some(login) = tx.hold_console_login(binding, now).await? else {
        return Ok(None);
    };
    let user = login.user_id;
    if !tx
        .get_user(user)
        .await?
        .is_some_and(|u| u.status == UserStatus::Active)
        || (!login.totp_passed && tx.get_totp(user).await?.is_some())
    {
        return Ok(None);
    }
    Ok(Some(login))
}

pub fn grant_cookie(secret: &Secret) -> Option<HeaderValue> {
    let mut cookie = HeaderValue::from_str(&format!(
        "{COOKIE}={}; Secure; HttpOnly; SameSite=Lax; Path=/",
        secret.expose()
    ))
    .ok()?;
    cookie.set_sensitive(true);
    Some(cookie)
}

pub(crate) async fn issue(
    state: &OAuthState,
    request: [u8; 32],
    session: &LoginSession,
) -> Response {
    let secret = random::token();
    let Some(cookie) = grant_cookie(&secret) else {
        return PageError::ServerError.into_response();
    };
    match grant(state, request, session, &secret).await {
        Ok(true) => (
            AppendHeaders([(header::SET_COOKIE, cookie)]),
            Redirect::to(HOME),
        )
            .into_response(),
        Ok(false) => PageError::Expired.into_response(),
        Err(e) => server_error("store", &e).into_response(),
    }
}

async fn default_account(
    tx: &mut dyn Tx,
    user: signxline_core::UserId,
) -> Result<Option<signxline_core::AccountId>, StoreError> {
    let account_id = tx
        .memberships_for_user(user)
        .await?
        .into_iter()
        .min_by_key(|m| (!m.is_default, m.account_id))
        .map(|m| m.account_id);
    Ok(account_id)
}

async fn grant(
    state: &OAuthState,
    request: [u8; 32],
    session: &LoginSession,
    secret: &Secret,
) -> Result<bool, StoreError> {
    let mut tx = state.store.begin().await?;
    let now = state.clock.now();
    let user = session.user_id;
    let binding = session.session_hash;
    let account_id = default_account(&mut *tx, user).await?;
    let lock = match account_id {
        Some(id) => Some(tx.share_rights(id).await?),
        None => None,
    };
    let Some(login) = checked_login(&mut *tx, binding, now).await? else {
        return Ok(false);
    };
    if login.user_id != user {
        return Ok(false);
    }
    let Some(deadline) = tx.take_console_pending(request, binding, now).await? else {
        return Ok(false);
    };
    if default_account(&mut *tx, user).await? != account_id {
        return Ok(false);
    }
    let held = if let Some(lock) = lock {
        let Some(h) = tx.rights_of(&lock, user, user).await? else {
            return Ok(false);
        };
        Some(h)
    } else {
        None
    };
    tx.insert_console_grant(
        random::hash(secret.expose()),
        &ConsoleGrant {
            scope: random::token().expose().to_owned(),
            session_hash: binding,
            user_id: user,
            account_id,
            expires_at: login.expires_at,
        },
    )
    .await?;
    // Lock waits count against both deadlines.
    let now = state.clock.now();
    if deadline <= now || login.expires_at <= now {
        tx.rollback().await?;
        return Ok(false);
    }
    match held {
        Some(h) => tx.commit_for(h).await?,
        None => tx.commit().await?,
    }
    Ok(true)
}

/// Regenerate a staged file reference without storing a bearer handle.
pub fn upload_handle(state: &OAuthState, scope: &str, request: &str) -> Secret {
    csrf::token(&state.keyring, &format!("upload:{scope}:{request}"))
}
