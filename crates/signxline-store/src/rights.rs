//! Account membership and permission profiles.
use crate::{Membership, StoreError};
pub use signxline_core::rights::Builtin;
use signxline_core::{
    AccountId, UserId,
    rights::{ProfileSettings, Right, Rights},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberStatus {
    Invited,
    Active,
    Closed,
}
impl MemberStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Invited => "invited",
            Self::Active => "active",
            Self::Closed => "closed",
        }
    }
    pub(crate) fn parse(s: &str) -> Result<Self, StoreError> {
        match s {
            "invited" => Ok(Self::Invited),
            "active" => Ok(Self::Active),
            "closed" => Ok(Self::Closed),
            _ => Err(StoreError::Db("unknown membership status".into())),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Builtin(Builtin),
    Own { id: i64, rights: Rights },
}
impl From<Builtin> for Profile {
    fn from(b: Builtin) -> Self {
        Self::Builtin(b)
    }
}
impl Profile {
    pub fn is_admin(self) -> bool {
        match self {
            Self::Builtin(b) => b == Builtin::Admin,
            Self::Own { rights, .. } => rights.has(Right::Admin),
        }
    }
    pub(crate) fn read(
        id: i64,
        builtin: Option<String>,
        settings: ProfileSettings,
    ) -> Result<Self, StoreError> {
        match builtin.as_deref() {
            Some("admin") => Ok(Builtin::Admin.into()),
            Some("sender") => Ok(Builtin::Sender.into()),
            Some("viewer") => Ok(Builtin::Viewer.into()),
            None => Ok(Self::Own {
                id,
                rights: Rights::of(&settings),
            }),
            _ => Err(StoreError::Db("unknown built-in profile".into())),
        }
    }
    pub(crate) fn key(self) -> (Option<&'static str>, Option<i64>) {
        match self {
            Self::Builtin(b) => (Some(b.as_str()), None),
            Self::Own { id, .. } => (None, Some(id)),
        }
    }
}
#[async_trait::async_trait]
pub trait RightsTx: Send {
    async fn create_account_rights(&mut self, account: AccountId) -> Result<(), StoreError>;
    async fn memberships_any_status(&mut self, user: UserId)
    -> Result<Vec<Membership>, StoreError>;
    async fn account_memberships_any_status(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<Membership>, StoreError>;
}
