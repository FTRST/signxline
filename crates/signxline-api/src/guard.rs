//! Who calls an operation (spec §7.3): the [`Caller`] extractor runs Plan
//! 1.2's [`AccountGuard`], requires the `signature` scope (D-0131), reads
//! the account and works out the [`Viewer`] every envelope read and write
//! is filtered by (D-0130).

use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use signxline_core::AccountId;
use signxline_core::oauth::Scope;
use signxline_oauth::{AccountGuard, AuthError};
use signxline_store::{Account, Role, Store, StoreError, Viewer};

use crate::error::ApiError;
use crate::state::ApiState;

/// The caller of an operation: a user with a valid access token that holds
/// `signature`, a member now of the account the path names, and that
/// account.
#[derive(Clone, Debug)]
pub struct Caller {
    pub guard: AccountGuard,
    /// The user, and whether the user is an admin of the account.
    pub viewer: Viewer,
    pub account: Account,
}

/// Why [`Caller`] refused a request. A missing or invalid token keeps Plan
/// 1.2's answer (`401`, empty body, its `WWW-Authenticate` challenge);
/// everything else is an [`ApiError`].
#[derive(Debug)]
pub enum CallerRejection {
    Auth(AuthError),
    Api(ApiError),
}

impl From<ApiError> for CallerRejection {
    fn from(e: ApiError) -> Self {
        CallerRejection::Api(e)
    }
}

impl IntoResponse for CallerRejection {
    fn into_response(self) -> Response {
        match self {
            CallerRejection::Auth(e) => e.into_response(),
            CallerRejection::Api(e) => e.into_response(),
        }
    }
}

impl FromRequestParts<Arc<ApiState>> for Caller {
    type Rejection = CallerRejection;

    /// The account guard first, on the OAuth state, so that a request
    /// without valid credentials is refused as Plan 1.2 refuses it. The
    /// guard's account refusal becomes `USER_AUTHENTICATION_FAILED` with a
    /// body (design §5.4), as does a token without `signature` (D-0131) and
    /// an account that is gone (fail closed). A fault is `500`.
    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<ApiState>,
    ) -> Result<Self, Self::Rejection> {
        let guard = AccountGuard::from_request_parts(parts, &state.oauth)
            .await
            .map_err(|e| match e {
                AuthError::MissingToken | AuthError::InvalidToken => CallerRejection::Auth(e),
                AuthError::UserAuthenticationFailed => {
                    CallerRejection::Api(ApiError::UserAuthenticationFailed)
                }
                // The guard logged the cause.
                AuthError::ServerError => CallerRejection::Api(ApiError::Internal),
            })?;
        if !guard.principal.scopes.contains(Scope::Signature.as_str()) {
            return Err(ApiError::UserAuthenticationFailed.into());
        }
        let account = read_account(&*state.store, guard.account_id)
            .await
            .map_err(|e| ApiError::internal("store", &e))?
            .ok_or(ApiError::UserAuthenticationFailed)?;
        let admin = guard
            .principal
            .accounts
            .iter()
            .any(|m| m.account_id == guard.account_id && m.role == Role::Admin);
        let viewer = Viewer {
            user: guard.principal.user.id,
            admin,
        };
        Ok(Caller {
            guard,
            viewer,
            account,
        })
    }
}

/// The account `id`, in one transaction that ends before this returns.
async fn read_account(store: &dyn Store, id: AccountId) -> Result<Option<Account>, StoreError> {
    let mut tx = store.begin().await?;
    let account = tx.get_account(id).await?;
    tx.rollback().await?;
    Ok(account)
}
