//! Account-scoped profile reads and changes.
use crate::{RightsLock, StoreError};
use signxline_core::{AccountId, UserId, rights::ProfileSettings};
use time::OffsetDateTime;

pub struct PermissionProfile {
    pub id: i64,
    pub name: String,
    pub settings: ProfileSettings,
    pub builtin: bool,
    pub modified_at: Option<OffsetDateTime>,
    pub modified_by: Option<String>,
    pub users: i64,
    pub closed: i64,
    pub active: i64,
    pub grouped: bool,
}

#[async_trait::async_trait]
pub trait ProfileTx: Send {
    async fn profiles(&mut self, account: AccountId) -> Result<Vec<PermissionProfile>, StoreError>;
    async fn save_profile(
        &mut self,
        lock: &RightsLock,
        id: Option<i64>,
        name: &str,
        settings: &ProfileSettings,
        at: OffsetDateTime,
        user: UserId,
    ) -> Result<i64, StoreError>;
    async fn delete_profile(
        &mut self,
        lock: &RightsLock,
        id: i64,
        target: Option<i64>,
    ) -> Result<bool, StoreError>;
    async fn everyone_group(&mut self, account: AccountId) -> Result<i64, StoreError>;
    async fn set_group_profile(
        &mut self,
        lock: &RightsLock,
        group: i64,
        id: Option<i64>,
    ) -> Result<bool, StoreError>;
}

pub(crate) const PROFILES:&str="
 SELECT p.*,
 (SELECT count(*) FROM membership m WHERE m.account_id=p.account_id AND m.profile_id=p.id)
 + (SELECT count(*) FROM invitation i WHERE i.account_id=p.account_id AND i.profile_id=p.id
    AND i.user_id IS NULL) AS users,
 (SELECT count(*) FROM membership m WHERE m.account_id=p.account_id AND m.profile_id=p.id AND m.status='closed')
 + (SELECT count(*) FROM invitation i WHERE i.account_id=p.account_id AND i.profile_id=p.id
    AND i.user_id IS NULL AND i.closed_at IS NOT NULL) AS closed,
 (SELECT count(*) FROM membership m JOIN app_user a ON a.id=m.user_id
  WHERE m.account_id=p.account_id AND m.profile_id=p.id AND m.status='active' AND a.status='active') AS active,
 EXISTS(SELECT 1 FROM user_group g WHERE g.account_id=p.account_id AND g.profile_id=p.id) AS grouped
 FROM permission_profile p
 WHERE p.account_id=$1 ORDER BY p.id";

// Both drivers bind JSON and time in their native representation.
macro_rules! profile_tx {
    ($tx:ty) => {

        #[async_trait::async_trait]
        impl crate::ProfileTx for $tx {
            async fn profiles(
                &mut self,
                account: AccountId,
            ) -> Result<Vec<crate::PermissionProfile>, StoreError> {
                sqlx::query(crate::profiles::PROFILES)
                    .bind(account.to_string())
                    .fetch_all(&mut *self.tx)
                    .await?
                    .into_iter()
                    .map(|r| {
                        Ok(crate::PermissionProfile {
                            id: r.try_get("id")?,
                            name: r.try_get("name")?,
                            settings: r.try_get::<sqlx::types::Json<_>, _>("settings")?.0,
                            builtin: r.try_get::<Option<String>, _>("builtin")?.is_some(),
                            modified_at: r.try_get("modified_at")?,
                            modified_by: r.try_get("modified_by_name")?,
                            users: r.try_get("users")?,
                            closed: r.try_get("closed")?,
                            active: r.try_get("active")?,
                            grouped: r.try_get("grouped")?,
                        })
                    })
                    .collect()
            }
            async fn save_profile(
                &mut self,
                lock: &crate::RightsLock,
                id: Option<i64>,
                name: &str,
                settings: &signxline_core::rights::ProfileSettings,
                at: time::OffsetDateTime,
                user: UserId,
            ) -> Result<i64, StoreError> {
                self.locks.check_change(lock)?;
                let account = lock.account().to_string();
                let settings = sqlx::types::Json(settings);
                let row = if let Some(id) = id {
                    sqlx::query(
                        "UPDATE permission_profile SET name=$1,settings=$2,modified_at=$3,modified_by=$4,
         modified_by_name=(SELECT name FROM app_user WHERE id=$4)
         WHERE account_id=$5 AND id=$6 AND builtin IS NULL RETURNING id",
                    )
                    .bind(name)
                    .bind(settings)
                    .bind(at)
                    .bind(user.to_string())
                    .bind(account)
                    .bind(id)
                    .fetch_one(&mut *self.tx)
                    .await?
                } else {
                    sqlx::query(
                        "INSERT INTO permission_profile(name,settings,modified_at,modified_by,account_id,modified_by_name)
         VALUES($1,$2,$3,$4,$5,(SELECT name FROM app_user WHERE id=$4)) RETURNING id",
                    )
                    .bind(name)
                    .bind(settings)
                    .bind(at)
                    .bind(user.to_string())
                    .bind(account)
                    .fetch_one(&mut *self.tx)
                    .await?
                };
                Ok(row.try_get("id")?)
            }
            async fn delete_profile(
                &mut self,
                lock: &crate::RightsLock,
                id: i64,
                target: Option<i64>,
            ) -> Result<bool, StoreError> {
                self.locks.check_change(lock)?;
                let account = lock.account().to_string();
                let rows = self.profiles(lock.account()).await?;
                let Some(old) = rows.iter().find(|p| p.id == id && !p.builtin) else {
                    return Ok(false);
                };
                if let Some(to) = target {
                    if !rows.iter().any(|p| {
                        p.id == to && to != id && !(old.grouped && p.settings.allow_account_management)
                    }) {
                        return Ok(false);
                    }
                    for sql in [
                        "UPDATE invitation SET profile_id=$1 WHERE account_id=$2 AND profile_id=$3",
                        "UPDATE membership SET profile_id=$1 WHERE account_id=$2 AND profile_id=$3",
                        "UPDATE user_group SET profile_id=$1 WHERE account_id=$2 AND profile_id=$3",
                    ] {
                        sqlx::query(sql)
                            .bind(to)
                            .bind(&account)
                            .bind(id)
                            .execute(&mut *self.tx)
                            .await?;
                    }
                } else if old.users > 0 || old.grouped {
                    return Ok(false);
                }
                // Accepted aliases follow the member when the old profile goes away.
                sqlx::query(
                    "UPDATE invitation SET profile_id=(SELECT profile_id FROM membership m
                     WHERE m.account_id=invitation.account_id AND m.user_id=invitation.user_id)
                     WHERE account_id=$1 AND profile_id=$2 AND user_id IS NOT NULL",
                )
                .bind(&account)
                .bind(id)
                .execute(&mut *self.tx)
                .await?;
                sqlx::query(
                    "DELETE FROM permission_profile WHERE account_id=$1 AND id=$2 AND builtin IS NULL",
                )
                .bind(account)
                .bind(id)
                .execute(&mut *self.tx)
                .await?;
                Ok(true)
            }
            async fn everyone_group(&mut self, account: AccountId) -> Result<i64, StoreError> {
                Ok(sqlx::query_scalar(
                    "SELECT id FROM user_group WHERE account_id=$1 AND builtin='everyone'",
                )
                .bind(account.to_string())
                .fetch_one(&mut *self.tx)
                .await?)
            }
            async fn set_group_profile(
                &mut self,
                lock: &crate::RightsLock,
                group: i64,
                id: Option<i64>,
            ) -> Result<bool, StoreError> {
                self.locks.check_change(lock)?;
                if let Some(id) = id
                    && !self
                        .profiles(lock.account())
                        .await?
                        .iter()
                        .any(|p| p.id == id && !p.settings.allow_account_management)
                {
                    return Ok(false);
                }
                Ok(sqlx::query("UPDATE user_group SET profile_id=$1 WHERE account_id=$2 AND id=$3 AND (builtin IS NULL OR builtin='everyone')")
         .bind(id).bind(lock.account().to_string()).bind(group).execute(&mut *self.tx).await?.rows_affected()==1)
            }
        }
    };
}
pub(crate) use profile_tx;
