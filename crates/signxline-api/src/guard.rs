//! Who calls an operation (spec §7.3): the [`Caller`] extractor runs Plan
//! 1.2's [`AccountGuard`], requires the `signature` scope (D-0131), reads
//! the account and works out the [`Viewer`] every envelope read and write
//! is filtered by (D-0130).

use std::fmt;
use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use signxline_core::AccountId;
use signxline_core::oauth::Scope;
use signxline_oauth::{AccountGuard, AuthError};
use signxline_store::{Account, Store, StoreError, Viewer};

use crate::error::ApiError;
use crate::state::ApiState;
use crate::write::Writer;

/// The caller of an operation: a user with a valid access token that holds
/// `signature`, a member now of the account the path names, and that
/// account. `Debug` shows the user ID, the account ID and whether the user
/// is an admin, never the user's email or the account's wrapped key.
#[derive(Clone)]
pub struct Caller {
    delegated: Option<Delegation>,
    pub guard: AccountGuard,
    pub(crate) check: crate::access::Check,
    pub(crate) rights: signxline_core::rights::Rights,
    /// The user, and whether the user is an admin of the account.
    pub viewer: Viewer,
    pub account: Account,
}

#[derive(Clone)]
struct Delegation {
    name: String,
    clock: Arc<dyn signxline_oauth::Clock>,
    rights: signxline_core::rights::Rights,
    permission: signxline_store::Permission,
}

const ACT: &str = "x-docusign-act-on-behalf";

pub async fn refuse_delegation(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if req.headers().contains_key(ACT) {
        return ApiError::UserLacksPermissions.into_response();
    }
    next.run(req).await
}

impl Caller {
    pub(crate) fn permission(&self) -> Option<signxline_store::Permission> {
        self.delegated.as_ref().map(|d| d.permission)
    }
    pub(crate) fn check_body(&mut self, upload: bool) -> Result<(), ApiError> {
        self.check = self.check.body(upload);
        self.check.require(self.rights)?;
        if let Some(d) = &self.delegated {
            self.check.require(d.rights)?;
        }
        Ok(())
    }

    pub(crate) async fn hold(
        &self,
        tx: &mut dyn signxline_store::Tx,
    ) -> Result<signxline_store::Held, ApiError> {
        self.check
            .hold(
                tx,
                self.account.id,
                self.viewer,
                self.delegated.as_ref().map(|d| &*d.clock),
            )
            .await
    }
    /// The user as the writer of an envelope.
    pub(crate) fn writer(&self) -> Writer {
        let mut writer = Writer::user(
            self.account.clone(),
            self.viewer,
            self.delegated.as_ref().map_or_else(
                || self.guard.principal.user.name.clone(),
                |d| format!("{} on behalf of {}", self.guard.principal.user.name, d.name),
            ),
        );
        writer.check = Some(self.check);
        writer
    }
}

impl fmt::Debug for Caller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Caller")
            .field("user", &self.viewer.actor.to_string())
            .field("account", &self.account.id.to_string())
            .field("admin", &self.viewer.is_admin())
            .finish_non_exhaustive()
    }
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
                AuthError::Busy => CallerRejection::Api(ApiError::Busy),
            })?;
        crate::limits::call(parts, state, guard.account_id).await?;
        if !guard.principal.scopes.contains(Scope::Signature.as_str()) {
            return Err(ApiError::UserAuthenticationFailed.into());
        }
        let (account, rights) =
            read_account(&*state.store, guard.account_id, guard.principal.user.id)
                .await
                .map_err(crate::envelopes::store_error)?;
        let account = account.ok_or(ApiError::UserAuthenticationFailed)?;
        let (rights, suspension) = rights.ok_or(ApiError::UserLacksPermissions)?;
        let check = crate::access::Check::rest(
            parts
                .extensions
                .get::<crate::Operation>()
                .copied()
                .ok_or(ApiError::Internal)?,
        );
        check.member(rights, suspension)?;
        let mut viewer = Viewer::new(
            guard.principal.user.id,
            rights.has(signxline_core::rights::Right::Admin),
        );
        let mut delegated = None;
        if parts.headers.contains_key(ACT) {
            let op = *parts
                .extensions
                .get::<crate::Operation>()
                .ok_or(ApiError::Internal)?;
            if !crate::access::for_others(op) || parts.headers.get_all(ACT).iter().count() != 1 {
                return Err(ApiError::UserLacksPermissions.into());
            }
            let given = parts.headers[ACT]
                .to_str()
                .ok()
                .filter(|s| s.len() == 36)
                .and_then(|s| s.parse().ok())
                .ok_or(ApiError::UserLacksPermissions)?;
            let mut tx = state
                .store
                .begin()
                .await
                .map_err(crate::envelopes::store_error)?;
            viewer.owner = tx
                .resolve_user(account.id, given)
                .await
                .map_err(crate::envelopes::store_error)?
                .filter(|id| *id != viewer.actor)
                .ok_or(ApiError::UserLacksPermissions)?;
            viewer.scope = signxline_store::Scope::Own;
            let held = check
                .hold_current(&mut *tx, account.id, viewer, Some(&*state.oauth.clock))
                .await?;
            let owner = tx
                .get_user(viewer.owner)
                .await
                .map_err(crate::envelopes::store_error)?
                .ok_or(ApiError::UserLacksPermissions)?;
            delegated = Some(Delegation {
                name: owner.name,
                clock: state.oauth.clock.clone(),
                permission: held.permission.ok_or(ApiError::UserLacksPermissions)?,
                rights: held
                    .current_rights(state.oauth.clock.now())
                    .ok_or(ApiError::UserLacksPermissions)?,
            });
            tx.rollback().await.map_err(crate::envelopes::store_error)?;
        }
        Ok(Caller {
            delegated,
            check,
            rights,
            guard,
            viewer,
            account,
        })
    }
}

/// The account `id`, in one transaction that ends before this returns.
async fn read_account(
    store: &dyn Store,
    id: AccountId,
    user: signxline_core::UserId,
) -> Result<
    (
        Option<Account>,
        Option<(
            signxline_core::rights::Rights,
            Option<signxline_store::SuspensionLevel>,
        )>,
    ),
    StoreError,
> {
    let mut tx = store.begin_read().await?;
    let account = tx.get_account(id).await?;
    let rights = tx.member_rights(id, user).await?;
    tx.rollback().await?;
    Ok((account, rights))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::json;
    use signxline_core::{AccountId, IntegrationKeyId, KeyRing, MasterKey, Secret, UserId};
    use signxline_oauth::{AccountGuard, Principal};
    use signxline_store::{Account, Builtin, Membership, User, UserStatus, Viewer};
    use time::OffsetDateTime;

    use super::Caller;

    /// Lead 5 of the Task 6 review: `Debug` names the user, the account and
    /// the admin flag, and holds neither the email nor the wrapped key.
    #[test]
    fn caller_debug_hides_email_and_key() {
        let at = OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();
        let ring = KeyRing::new(MasterKey::generate());
        let account = Account {
            id: AccountId::new(),
            name: "Account A".to_owned(),
            wrapped_key: ring.new_account_key().1,
            settings: json!({}),
            created_at: at,
        };
        let user = User {
            id: UserId::new(),
            email: "hidden-address@example.test".to_owned(),
            name: "Hidden Name".to_owned(),
            password_hash: Some(Secret("$argon2id$hidden-hash".to_owned())),
            status: UserStatus::Active,
            created_at: at,
        };
        let caller = Caller {
            delegated: None,
            check: crate::access::Check::rest(crate::Operation::AccountsGetAccount),
            rights: Default::default(),
            guard: AccountGuard {
                principal: Principal {
                    user: user.clone(),
                    scopes: BTreeSet::from(["signature".to_owned()]),
                    accounts: vec![Membership {
                        user_id: user.id,
                        account_id: account.id,
                        is_default: true,
                        profile: Builtin::Admin.into(),
                        status: signxline_store::MemberStatus::Active,
                        added_at: None,
                        closed_at: None,
                    }],
                    client_id: IntegrationKeyId::new(),
                },
                account_id: account.id,
            },
            viewer: Viewer::new(user.id, true),
            account: account.clone(),
        };
        let shown = format!("{caller:?}");
        assert!(shown.contains(&user.id.to_string()), "{shown}");
        assert!(shown.contains(&account.id.to_string()), "{shown}");
        assert!(shown.contains("admin: true"), "{shown}");
        for hidden in [
            "hidden-address",
            "example.test",
            "Hidden Name",
            "hidden-hash",
            "kek_id",
            "ciphertext",
            "nonce",
            account.wrapped_key.kek_id.as_str(),
        ] {
            assert!(!shown.contains(hidden), "{hidden} in {shown}");
        }
    }
}
