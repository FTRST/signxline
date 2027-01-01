//! Whom an integration key works for. A key that the operator made works for
//! every user and in all their accounts. One that an account's admin made
//! (`members_only`) works only for members of that account, and only there:
//! on a server with open sign-up anybody can be an admin, and must not get at
//! other accounts with a key of their own.

use signxline_core::UserId;
use signxline_store::{IntegrationKey, Membership, StoreError, Tx};

/// Why a grant is refused, for the log.
pub(crate) const NOT_A_MEMBER: &str = "user not a member of the integration key's account";

/// Those of a user's `memberships` that `key` may be used in.
pub(crate) fn within(key: &IntegrationKey, mut memberships: Vec<Membership>) -> Vec<Membership> {
    if key.members_only {
        memberships.retain(|m| m.account_id == key.account_id);
        // An app takes the default account, and there is only this one.
        for m in &mut memberships {
            m.is_default = true;
        }
    }
    memberships
}

/// Whether `user` may use `key` at all.
pub(crate) async fn admits(
    tx: &mut dyn Tx,
    key: &IntegrationKey,
    user: UserId,
) -> Result<bool, StoreError> {
    Ok(!key.members_only || !within(key, tx.memberships_for_user(user).await?).is_empty())
}
