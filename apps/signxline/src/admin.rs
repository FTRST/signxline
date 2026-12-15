//! Accounts, users and passwords, for the `account` and `user` commands and
//! the seed.

use argon2::{Algorithm, Argon2, Params, PasswordHasher, PasswordVerifier, Version};
use signxline_core::{AccountId, Secret, UserId};
use signxline_store::{Account, Membership, Role, StoreError, User, UserStatus};
use time::OffsetDateTime;

use crate::App;

#[derive(thiserror::Error, Debug)]
pub enum AdminError {
    #[error("an account with id {0} already exists")]
    AccountExists(AccountId),
    #[error("a user with email {0} already exists")]
    UserExists(String),
    #[error("there is no account with id {0}")]
    NoAccount(AccountId),
    #[error("could not hash the password: {0}")]
    Hash(String),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Hashes a password with argon2id (m = 19456 KiB, t = 2, p = 1) into a PHC
/// string.
pub fn hash_password(password: &Secret) -> Result<Secret, AdminError> {
    let params = Params::new(19456, 2, 1, None).map_err(|e| AdminError::Hash(e.to_string()))?;
    let hash = Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password(password.expose().as_bytes())
        .map_err(|e| AdminError::Hash(e.to_string()))?;
    Ok(Secret(hash.to_string()))
}

/// Whether `password` matches the PHC string `hash`. A malformed hash
/// matches nothing.
pub fn verify_password(hash: &Secret, password: &str) -> bool {
    Argon2::default()
        .verify_password(password.as_bytes(), hash.expose())
        .is_ok()
}

/// A new account with a fresh account key. Returns its ID.
pub async fn create_account(
    app: &App,
    name: &str,
    id: Option<AccountId>,
) -> Result<AccountId, AdminError> {
    let id = id.unwrap_or_else(AccountId::new);
    let mut tx = app.store.begin().await?;
    if tx.get_account(id).await?.is_some() {
        return Err(AdminError::AccountExists(id));
    }
    tx.upsert_account(&Account {
        id,
        name: name.to_owned(),
        wrapped_key: app.keys.new_account_key().1,
        settings: serde_json::json!({}),
        created_at: OffsetDateTime::now_utc(),
    })
    .await?;
    tx.commit().await?;
    Ok(id)
}

/// A new active user, with an optional password and an optional membership,
/// which becomes the user's default. Returns the user's ID.
pub async fn create_user_with_password(
    app: &App,
    email: &str,
    name: &str,
    password: Option<Secret>,
    membership: Option<(AccountId, Role)>,
) -> Result<UserId, AdminError> {
    let password_hash = password.as_ref().map(hash_password).transpose()?;
    let mut tx = app.store.begin().await?;
    if tx.find_user_by_email(email).await?.is_some() {
        return Err(AdminError::UserExists(email.to_owned()));
    }
    let id = UserId::new();
    tx.upsert_user(&User {
        id,
        email: email.to_owned(),
        name: name.to_owned(),
        password_hash,
        status: UserStatus::Active,
        created_at: OffsetDateTime::now_utc(),
    })
    .await?;
    if let Some((account, role)) = membership {
        if tx.get_account(account).await?.is_none() {
            return Err(AdminError::NoAccount(account));
        }
        tx.upsert_membership(&Membership {
            user_id: id,
            account_id: account,
            is_default: true,
            role,
        })
        .await?;
    }
    tx.commit().await?;
    Ok(id)
}
