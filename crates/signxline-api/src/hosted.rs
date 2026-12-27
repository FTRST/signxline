//! Hosts of guests who sign in person (D-0256).
use crate::{envelopes::store_error, error::ApiError};
use signxline_core::AccountId;
use signxline_store::{Host, Tx, UserStatus};

/// The longest name or address of a host, and name of a guest, in characters.
pub const MAX_TEXT: usize = 100;

/// The active member of the account with exactly this name and address. The one
/// answer to everything else tells nobody who the members are.
pub async fn match_host(
    tx: &mut dyn Tx,
    account: AccountId,
    name: &str,
    email: &str,
) -> Result<Host, ApiError> {
    let short = |text: &str| !text.trim().is_empty() && text.chars().count() <= MAX_TEXT;
    if !short(name) || !short(email) {
        return Err(ApiError::InvalidRequestParameter);
    }
    let user = tx.find_user_by_email(email).await.map_err(store_error)?;
    let user = user
        .filter(|u| u.status == UserStatus::Active && u.name == name && u.email == email)
        .ok_or(ApiError::InvalidRequestParameter)?;
    let of = tx
        .memberships_for_user(user.id)
        .await
        .map_err(store_error)?;
    if !of.iter().any(|m| m.account_id == account) {
        return Err(ApiError::InvalidRequestParameter);
    }
    Ok(Host {
        user: user.id,
        name: user.name,
        email: user.email,
        handed_at: None,
        confirmed_at: None,
    })
}
