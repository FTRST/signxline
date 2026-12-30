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
// Everyone is implicit. Join the active member before looking up any group.
pub(crate) const PROFILE_SETTINGS: &str =
    "SELECT p.settings, s.level AS suspension FROM membership m
     LEFT JOIN account_suspension s ON s.account_id = m.account_id
     JOIN app_user u ON u.id = m.user_id AND u.status = 'active'
     JOIN permission_profile p ON p.account_id = m.account_id
     WHERE m.account_id = $1 AND m.user_id = $2 AND m.status = 'active'
       AND (p.id = m.profile_id OR p.id IN (
           SELECT g.profile_id FROM user_group g
           WHERE g.account_id = m.account_id
             AND (g.builtin = 'everyone' OR EXISTS (
                 SELECT 1 FROM group_member gm
                 WHERE gm.account_id = g.account_id AND gm.group_id = g.id
                   AND gm.user_id = m.user_id))))";

#[async_trait::async_trait]
pub trait RightsTx: crate::DirectoryTx + crate::HostedTx {
    fn check_lock(&self, lock: &RightsLock) -> Result<(), StoreError>;
    async fn share_rights(&mut self, account: AccountId) -> Result<RightsLock, StoreError>;
    async fn change_rights(&mut self, account: AccountId) -> Result<RightsLock, StoreError>;
    async fn read_rights(
        &mut self,
        account: AccountId,
        actor: UserId,
    ) -> Result<Option<Rights>, StoreError>;
    async fn member_rights(
        &mut self,
        account: AccountId,
        actor: UserId,
    ) -> Result<Option<(Rights, Option<crate::SuspensionLevel>)>, StoreError> {
        let rights = self.read_rights(account, actor).await?;
        let level = self.suspension(account).await?.map(|s| s.level);
        Ok(rights.map(|r| (r, level)))
    }
    async fn rights_of(
        &mut self,
        lock: &RightsLock,
        actor: UserId,
        owner: UserId,
    ) -> Result<Option<Held>, StoreError> {
        self.check_lock(lock)?;
        let Some((rights, suspension)) = self.member_rights(lock.0, actor).await? else {
            return Ok(None);
        };
        let mut held = Held {
            suspension,
            actor,
            owner,
            rights,
            scope: Scope::for_admin(rights.has(Right::Admin)),
            permission: None,
            grant: None,
            lock: lock.clone(),
        };
        if actor != owner {
            let Some(owner_rights) = self.read_rights(lock.0, owner).await? else {
                return Ok(None);
            };
            let query = crate::AuthorizationQuery {
                user: actor.to_string(),
                agent: true,
                principal: Some(owner.to_string()),
                count: 1,
                ..Default::default()
            };
            let Some(grant) = self.authorizations(lock.0, &query).await?.1.pop() else {
                return Ok(None);
            };
            held.permission = Some(match grant.permission.as_str() {
                "manage" => Permission::Manage,
                "edit" => Permission::Edit,
                "send" => Permission::Send,
                _ => return Ok(None),
            });
            held.scope = Scope::Own;
            held.grant = Some((owner_rights, grant));
        }
        Ok(Some(held))
    }
    async fn create_account_rights(&mut self, account: AccountId) -> Result<(), StoreError>;
    async fn memberships_any_status(&mut self, user: UserId)
    -> Result<Vec<Membership>, StoreError>;
    async fn account_memberships_any_status(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<Membership>, StoreError>;
}

// The allocation identifies the transaction even after its connection is reused.
#[derive(Clone)]
pub struct RightsLock(AccountId, std::sync::Arc<()>, bool);

#[derive(Default)]
pub(crate) struct Locks {
    transaction: std::sync::Arc<()>,
    shared: Vec<AccountId>,
}
impl RightsLock {
    pub fn account(&self) -> AccountId {
        self.0
    }
}
impl Locks {
    pub fn check_change(&self, lock: &RightsLock) -> Result<(), StoreError> {
        self.check(lock)?;
        if !lock.2 {
            return Err(StoreError::Db("exclusive rights lock required".into()));
        }
        Ok(())
    }
    pub fn check(&self, lock: &RightsLock) -> Result<(), StoreError> {
        if std::sync::Arc::ptr_eq(&self.transaction, &lock.1) {
            Ok(())
        } else {
            Err(StoreError::Db("rights held in another transaction".into()))
        }
    }
    pub fn take(&mut self, account: AccountId, exclusive: bool) -> Result<RightsLock, StoreError> {
        if exclusive && self.shared.contains(&account) {
            return Err(StoreError::Db("cannot upgrade a shared rights lock".into()));
        }
        if !exclusive && !self.shared.contains(&account) {
            self.shared.push(account);
        }
        Ok(RightsLock(account, self.transaction.clone(), exclusive))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Own,
    Account,
}
impl Scope {
    pub fn for_admin(admin: bool) -> Self {
        if admin { Self::Account } else { Self::Own }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Permission {
    Manage,
    Edit,
    Send,
}
pub struct Held {
    pub suspension: Option<crate::SuspensionLevel>,
    grant: Option<(Rights, crate::Authorization)>,
    pub permission: Option<Permission>,
    pub actor: UserId,
    pub owner: UserId,
    pub rights: Rights,
    pub scope: Scope,
    pub(crate) lock: RightsLock,
}
impl Held {
    /// The lock keeps the row stable, but time still advances during a write.
    pub fn current_rights(&self, at: time::OffsetDateTime) -> Option<Rights> {
        match &self.grant {
            None => Some(self.rights),
            Some((rights, row))
                if row.start.is_none_or(|s| s <= at) && row.end.is_none_or(|e| at < e) =>
            {
                Some(*rights)
            }
            _ => None,
        }
    }

    pub fn lock(&self) -> &RightsLock {
        &self.lock
    }
    pub fn account(&self) -> AccountId {
        self.lock.0
    }
}
