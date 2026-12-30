//! The rows this plan stores (SP1 design §4).

use signxline_core::{AccountId, BlobId, Secret, UserId, WrappedKey};
use time::OffsetDateTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driver {
    Sqlite,
    Postgres,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub id: AccountId,
    pub name: String,
    pub wrapped_key: WrappedKey,
    pub settings: serde_json::Value,
    pub created_at: OffsetDateTime,
}

impl Account {
    pub fn new(
        id: AccountId,
        name: &str,
        keys: &signxline_core::KeyRing,
        created_at: OffsetDateTime,
    ) -> Self {
        Self {
            id,
            name: name.into(),
            wrapped_key: keys.new_account_key().1,
            settings: serde_json::json!({}),
            created_at,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserStatus {
    Active,
    Disabled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    pub id: UserId,
    pub email: String,
    pub name: String,
    pub password_hash: Option<Secret>,
    pub status: UserStatus,
    pub created_at: OffsetDateTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Membership {
    pub user_id: UserId,
    pub account_id: AccountId,
    pub is_default: bool,
    pub profile: crate::Profile,
    pub status: crate::MemberStatus,
    pub added_at: Option<OffsetDateTime>,
    pub closed_at: Option<OffsetDateTime>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlobMeta {
    pub id: BlobId,
    pub account_id: AccountId,
    pub sha256: [u8; 32],
    pub size: u64,
    pub content_type: String,
    pub wrapped_dek: WrappedKey,
    pub storage_key: String,
    pub created_at: OffsetDateTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceInfo {
    pub master_key_id: String,
}

impl UserStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            UserStatus::Active => "active",
            UserStatus::Disabled => "disabled",
        }
    }

    pub(crate) fn parse(s: &str) -> Result<Self, crate::StoreError> {
        match s {
            "active" => Ok(UserStatus::Active),
            "disabled" => Ok(UserStatus::Disabled),
            _ => Err(crate::StoreError::Db(format!("unknown user status {s:?}"))),
        }
    }
}
