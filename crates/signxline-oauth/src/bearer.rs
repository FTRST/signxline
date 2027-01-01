//! The bearer check (spec §9, D-0129): the [`Principal`] extractor reads
//! `Authorization: Bearer` (RFC 6750 §2.1), verifies the access token, and
//! reads the user and the user's memberships from the store on every
//! request; the [`AccountGuard`] extractor adds the `{accountId}` path
//! parameter and refuses an account the user is not a member of now.
//!
//! No answer, error or `Debug` text holds the token, a header value or a
//! path value.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::rejection::RawPathParamsRejection;
use axum::extract::{FromRef, FromRequestParts, RawPathParams};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use signxline_core::{AccountId, IntegrationKeyId, UserId};
use signxline_store::{Membership, Store, StoreError, User, UserStatus};

use crate::state::OAuthState;
use crate::token::{self, TokenError};

/// The authentication scheme, compared ASCII case-insensitively (RFC 9110
/// §11.1, RFC 6750 §2.1).
const BEARER: &str = "Bearer";

/// The path parameter [`AccountGuard`] reads.
const ACCOUNT_ID_PARAM: &str = "accountId";

/// Why a request was refused. No variant carries any part of the request.
#[derive(thiserror::Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthError {
    /// No bearer credentials were sent: no `Authorization` header, or one
    /// with another scheme. `401` with a plain `WWW-Authenticate: Bearer`
    /// (RFC 6750 §3.1: no error code when the request has no
    /// authentication information).
    #[error("no bearer token was sent")]
    MissingToken,
    /// A bearer token that is malformed, expired, signed by an unknown key,
    /// issued by another issuer, or whose user is unknown or no longer
    /// active; also two `Authorization` headers, or one that is not ASCII.
    /// `401` with `WWW-Authenticate: Bearer error="invalid_token"` (RFC 6750
    /// §3.1).
    #[error("the bearer token is invalid")]
    InvalidToken,
    /// The user is not a member of the account the path names, or the path
    /// value is no account ID (a route without `{accountId}` is a
    /// [`AuthError::ServerError`]). `401` with an empty body and no challenge here;
    /// Plan 1.3 maps it to its error body (`USER_AUTHENTICATION_FAILED`,
    /// design §5.4).
    #[error("the user may not use this account")]
    UserAuthenticationFailed,
    /// The check itself failed: the store, the signing keys, or the
    /// configuration. `500` with an empty body.
    #[error("the server could not check the request's credentials")]
    ServerError,
    /// The store stayed locked for the whole wait (issue #118): `503` with
    /// `Retry-After` and an empty body.
    #[error("the store was busy")]
    Busy,
}

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        let (status, challenge) = match self {
            AuthError::MissingToken => (StatusCode::UNAUTHORIZED, Some(BEARER)),
            AuthError::InvalidToken => (
                StatusCode::UNAUTHORIZED,
                Some(r#"Bearer error="invalid_token""#),
            ),
            AuthError::UserAuthenticationFailed => (StatusCode::UNAUTHORIZED, None),
            AuthError::ServerError => (StatusCode::INTERNAL_SERVER_ERROR, None),
            AuthError::Busy => (StatusCode::SERVICE_UNAVAILABLE, None),
        };
        let mut res = status.into_response();
        if self == AuthError::Busy {
            let crate::limits::RetryAfter(secs) = crate::limits::BUSY_RETRY;
            res.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(secs));
        }
        if let Some(challenge) = challenge {
            res.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static(challenge),
            );
        }
        res
    }
}

/// Who a request with a valid access token acts for. `user` and `accounts`
/// are read from the store for this request, not taken from the token
/// (D-0129). `Debug` shows the user's password hash as `Secret(***)`.
#[derive(Clone, Debug)]
pub struct Principal {
    pub user: User,
    /// The token's `scope`, split on spaces.
    pub scopes: BTreeSet<String>,
    /// The user's memberships now: the default first, then by account name.
    /// Only the key's own account if the key is for its members only.
    pub accounts: Vec<Membership>,
    /// The integration key the token was issued to.
    pub client_id: IntegrationKeyId,
}

impl<S> FromRequestParts<S> for Principal
where
    Arc<OAuthState>: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = AuthError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let state = Arc::<OAuthState>::from_ref(state);
        let token = bearer_token(&parts.headers)?;
        authenticate(&state, token).await
    }
}

/// A [`Principal`] that is a member, now, of the account the path parameter
/// `{accountId}` names.
#[derive(Clone, Debug)]
pub struct AccountGuard {
    pub principal: Principal,
    pub account_id: AccountId,
}

impl<S> FromRequestParts<S> for AccountGuard
where
    Arc<OAuthState>: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = AuthError;

    /// The principal first, so that a request without valid credentials is
    /// refused as [`Principal`] refuses it, whatever its path. A route
    /// without `{accountId}` is a bug of the route: `500`.
    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let principal = Principal::from_request_parts(parts, state).await?;
        let params = match RawPathParams::from_request_parts(parts, state).await {
            Ok(params) => params,
            // A percent-encoded segment that is not UTF-8 is no GUID either.
            Err(RawPathParamsRejection::InvalidUtf8InPathParam(_)) => {
                return Err(AuthError::UserAuthenticationFailed);
            }
            Err(_) => return Err(AuthError::ServerError),
        };
        let raw = params
            .iter()
            .find(|(name, _)| *name == ACCOUNT_ID_PARAM)
            .map(|(_, value)| value)
            .ok_or(AuthError::ServerError)?;
        // Every form `Uuid::parse_str` reads, as `AccountId` parses elsewhere.
        let account_id: AccountId = raw
            .parse()
            .map_err(|_| AuthError::UserAuthenticationFailed)?;
        if !principal
            .accounts
            .iter()
            .any(|m| m.account_id == account_id)
        {
            return Err(AuthError::UserAuthenticationFailed);
        }
        Ok(AccountGuard {
            principal,
            account_id,
        })
    }
}

/// The token of the one `Authorization` header: the scheme `Bearer` in any
/// case, one or more spaces, then the token, passed on as it is (RFC 6750
/// §2.1). No header, or another scheme: no bearer credentials were sent.
/// Two headers, a value that is not printable ASCII, or `Bearer` with
/// nothing after it: an invalid token.
fn bearer_token(headers: &HeaderMap) -> Result<&str, AuthError> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let value = values.next().ok_or(AuthError::MissingToken)?;
    if values.next().is_some() {
        return Err(AuthError::InvalidToken);
    }
    if !value.as_bytes().iter().all(|b| (0x20..=0x7e).contains(b)) {
        return Err(AuthError::InvalidToken);
    }
    let value = value.to_str().map_err(|_| AuthError::InvalidToken)?;
    let (scheme, rest) = value.split_once(' ').unwrap_or((value, ""));
    if !scheme.eq_ignore_ascii_case(BEARER) {
        return Err(AuthError::MissingToken);
    }
    let token = rest.trim_start_matches(' ');
    if token.is_empty() {
        return Err(AuthError::InvalidToken);
    }
    Ok(token)
}

/// Verifies `token` (signature, key, `iss`, `exp`: spec §7.6), then reads
/// the user and the memberships now (D-0129). The token's `accounts` are
/// not used.
async fn authenticate(state: &OAuthState, token: &str) -> Result<Principal, AuthError> {
    let iss = state.issuer().ok_or(AuthError::ServerError)?;
    let claims = token::verify(&state.token_keys, &iss, token, state.clock.now())
        .await
        .map_err(|e| match e {
            TokenError::Keys(e) => server_error("signing keys", &e),
            _ => AuthError::InvalidToken,
        })?;
    let (user, accounts) = read_user(&*state.store, claims.sub, claims.client_id)
        .await
        .map_err(|e| server_error("store", &e))?
        .ok_or(AuthError::InvalidToken)?;
    let user = user
        .filter(|u| u.status == UserStatus::Active)
        .ok_or(AuthError::InvalidToken)?;
    let scopes = claims
        .scope
        .split(' ')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    Ok(Principal {
        user,
        scopes,
        accounts,
        client_id: claims.client_id,
    })
}

/// The user `id` and the user's memberships that the token's `key` may be used
/// in, in one transaction that ends before this returns. `None` when the key has
/// been deleted or is no longer for this user: its tokens end with that. Those of a disabled key run out.
async fn read_user(
    store: &dyn Store,
    id: UserId,
    key: IntegrationKeyId,
) -> Result<Option<(Option<User>, Vec<Membership>)>, StoreError> {
    let mut tx = store.begin_read().await?;
    let Some(key) = tx.get_integration_key(key).await? else {
        tx.rollback().await?;
        return Ok(None);
    };
    let user = tx.get_user(id).await?;
    let accounts = if user.is_some() {
        crate::reach::within(&key, tx.memberships_for_user(id).await?)
    } else {
        Vec::new()
    };
    tx.rollback().await?;
    if key.members_only && accounts.is_empty() {
        return Ok(None);
    }
    Ok(Some((user, accounts)))
}

/// Logs why a check could not be made, then refuses with `500`. The
/// error texts of the store and the signing keys name key IDs and database
/// errors, never a token, a header or a path value.
pub(crate) fn server_error(what: &str, error: &(dyn std::error::Error + 'static)) -> AuthError {
    if crate::limits::is_busy(error) {
        tracing::warn!(source = what, "the store stayed locked");
        return AuthError::Busy;
    }
    tracing::error!(source = what, error = %error, "credential check failed");
    AuthError::ServerError
}
