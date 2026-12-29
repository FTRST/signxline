//! Membership changes share the account rights lock with profile changes.
use crate::{AccountChange, RightsLock, StoreError};
use signxline_core::AccountId;
use std::collections::BTreeSet;
use time::OffsetDateTime;

#[derive(Clone, PartialEq)]
pub struct DirectoryUser {
    pub id: String,
    pub name: String,
    pub email: String,
    pub status: String,
    pub profile: i64,
    pub added: Option<OffsetDateTime>,
    pub invited: bool,
    pub elsewhere: bool,
    pub groups: BTreeSet<i64>,
}
#[derive(Clone, PartialEq)]
pub struct DirectoryGroup {
    pub id: i64,
    pub name: String,
    pub builtin: Option<String>,
    pub profile: Option<i64>,
}
#[async_trait::async_trait]
pub trait DirectoryTx: Send {
    async fn directory_any_status(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<DirectoryUser>, StoreError>;
    async fn directory_groups(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<DirectoryGroup>, StoreError>;
    async fn save_users(
        &mut self,
        lock: &RightsLock,
        rows: &[DirectoryUser],
        renamed: &[String],
        at: OffsetDateTime,
    ) -> Result<(), StoreError>;
    async fn save_groups(
        &mut self,
        lock: &RightsLock,
        rows: &[DirectoryGroup],
        deleted: &[i64],
    ) -> Result<Vec<(String, i64)>, StoreError>;
    async fn audit_directory(
        &mut self,
        lock: &RightsLock,
        changes: &[AccountChange],
    ) -> Result<(), StoreError>;
}

pub(crate) const USERS:&str="SELECT u.id,u.name,u.email,m.profile_id,m.added_at,
 CASE WHEN u.status!='active' THEN 'Disabled' WHEN m.status='active' THEN 'Active' ELSE 'Closed' END AS status,
 EXISTS(SELECT 1 FROM membership x WHERE x.user_id=u.id AND x.account_id<>m.account_id) AS elsewhere,
 false AS invited FROM membership m JOIN app_user u ON u.id=m.user_id WHERE m.account_id=$1
 UNION ALL SELECT id,name,email,profile_id,added_at,
 CASE WHEN closed_at IS NULL THEN 'ActivationSent' ELSE 'Closed' END,false,true
 FROM invitation WHERE account_id=$1 AND user_id IS NULL ORDER BY id";

macro_rules! directory_tx {
    ($tx:ty, $db:ty, $time:expr) => {
        #[async_trait::async_trait]
        impl crate::DirectoryTx for $tx {
            async fn directory_any_status(
                &mut self,
                account: AccountId,
            ) -> Result<Vec<crate::DirectoryUser>, StoreError> {
                let a = account.to_string();
                let mut groups =
                    std::collections::HashMap::<String, std::collections::BTreeSet<i64>>::new();
                for (user, id) in sqlx::query_as::<_, (String, i64)>(
                    "SELECT user_id,group_id FROM group_member WHERE account_id=$1",
                )
                .bind(&a)
                .fetch_all(&mut *self.tx)
                .await?
                {
                    groups.entry(user).or_default().insert(id);
                }
                sqlx::query(crate::directory::USERS)
                    .bind(a)
                    .fetch_all(&mut *self.tx)
                    .await?
                    .into_iter()
                    .map(|r| {
                        let id: String = r.try_get("id")?;
                        Ok(crate::DirectoryUser {
                            groups: groups.remove(&id).unwrap_or_default(),
                            id,
                            name: r.try_get("name")?,
                            email: r.try_get("email")?,
                            status: r.try_get("status")?,
                            profile: r.try_get("profile_id")?,
                            added: r.try_get("added_at")?,
                            invited: r.try_get("invited")?,
                            elsewhere: r.try_get("elsewhere")?,
                        })
                    })
                    .collect()
            }
            async fn directory_groups(
                &mut self,
                account: AccountId,
            ) -> Result<Vec<crate::DirectoryGroup>, StoreError> {
                sqlx::query("SELECT * FROM user_group WHERE account_id=$1 ORDER BY id")
                    .bind(account.to_string())
                    .fetch_all(&mut *self.tx)
                    .await?
                    .into_iter()
                    .map(|r| {
                        Ok(crate::DirectoryGroup {
                            id: r.try_get("id")?,
                            name: r.try_get("name")?,
                            builtin: r.try_get("builtin")?,
                            profile: r.try_get("profile_id")?,
                        })
                    })
                    .collect()
            }
            async fn save_users(
                &mut self,
                lock: &crate::RightsLock,
                rows: &[crate::DirectoryUser],
                renamed: &[String],
                at: time::OffsetDateTime,
            ) -> Result<(), StoreError> {
                self.locks.check_change(lock)?;
                let a = lock.account().to_string();
                let members: Vec<_> = rows.iter().filter(|u| !u.invited).collect();
                let invites: Vec<_> = rows.iter().filter(|u| u.invited).collect();
                if !invites.is_empty() {
                    let mut q = QueryBuilder::<$db>::new("WITH v(id,name,profile,closed) AS (");
                    q.push_values(invites, |mut b, u| {
                        b.push_bind(&u.id)
                            .push_bind(&u.name)
                            .push_bind(u.profile)
                            .push_bind(u.status == "Closed");
                    });
                    q.push(") UPDATE invitation SET name=v.name,profile_id=v.profile,closed_at=CASE WHEN v.closed THEN ")
                        .push_bind(at)
                        .push(" ELSE closed_at END,code_hash=CASE WHEN v.closed THEN NULL ELSE code_hash END
                         FROM v WHERE invitation.id=v.id AND user_id IS NULL AND account_id=")
                        .push_bind(&a)
                        .build().execute(&mut *self.tx).await?;
                }
                if members.is_empty() {
                    return Ok(());
                }
                let mut q = QueryBuilder::<$db>::new("WITH v(id,profile,status) AS (");
                q.push_values(&members, |mut b, u| {
                    b.push_bind(&u.id)
                        .push_bind(u.profile)
                        .push_bind(u.status.to_ascii_lowercase());
                });
                q.push(") UPDATE membership SET profile_id=v.profile,status=v.status,closed_at=CASE WHEN v.status='closed' THEN COALESCE(closed_at,")
                    .push_bind(at).push(") ELSE NULL END
                     FROM v WHERE membership.user_id=v.id AND account_id=")
                    .push_bind(&a)
                    .build().execute(&mut *self.tx).await?;
                if !renamed.is_empty() {
                    let mut q = QueryBuilder::<$db>::new("WITH v(id,name) AS (");
                    q.push_values(
                        members.iter().filter(|u| renamed.contains(&u.id)),
                        |mut b, u| {
                            b.push_bind(&u.id).push_bind(&u.name);
                        },
                    );
                    q.push(") UPDATE app_user SET name=v.name
                         FROM v WHERE app_user.id=v.id
                         AND EXISTS(SELECT 1 FROM membership WHERE user_id=v.id AND account_id=")
                        .push_bind(&a).push(")")
                        .build().execute(&mut *self.tx).await?;
                }
                for (table, column, all) in [
                    ("group_member", "user_id", true),
                    ("console_grant", "user_id", false),
                    ("console_visit", "issuer_id", false),
                    ("console_ticket", "issuer_id", false),
                    ("user_authorization", "principal_id", false),
                    ("user_authorization", "agent_id", false),
                ] {
                    let ids: Vec<_> = members
                        .iter()
                        .filter(|u| all || u.status == "Closed")
                        .collect();
                    if ids.is_empty() {
                        continue;
                    }
                    let mut q = QueryBuilder::<$db>::new(format!("DELETE FROM {table} WHERE account_id="));
                    q.push_bind(&a).push(format!(" AND {column} IN ("));
                    let mut s = q.separated(",");
                    for u in ids {
                        s.push_bind(&u.id);
                    }
                    q.push(")").build().execute(&mut *self.tx).await?;
                }
                let pairs: Vec<_> = members
                    .iter()
                    .flat_map(|u| u.groups.iter().map(move |g| (&u.id, g)))
                    .collect();
                for chunk in pairs.chunks(5000) {
                    let mut q =
                        QueryBuilder::<$db>::new("INSERT INTO group_member(account_id,user_id,group_id) ");
                    q.push_values(chunk, |mut b, (u, g)| {
                        b.push_bind(&a).push_bind(*u).push_bind(*g);
                    });
                    q.build().execute(&mut *self.tx).await?;
                }
                Ok(())
            }
            async fn save_groups(
                &mut self,
                lock: &crate::RightsLock,
                rows: &[crate::DirectoryGroup],
                deleted: &[i64],
            ) -> Result<Vec<(String, i64)>, StoreError> {
                self.locks.check_change(lock)?;
                let a = lock.account().to_string();
                if !deleted.is_empty() {
                    let mut q = QueryBuilder::<$db>::new(
                        "DELETE FROM user_group WHERE builtin IS NULL AND account_id=",
                    );
                    q.push_bind(&a).push(" AND id IN (");
                    let mut s = q.separated(",");
                    for id in deleted {
                        s.push_bind(*id);
                    }
                    q.push(")").build().execute(&mut *self.tx).await?;
                }
                if rows.is_empty() {
                    return Ok(vec![]);
                }
                if rows[0].id == 0 {
                    let mut q =
                        QueryBuilder::<$db>::new("INSERT INTO user_group(account_id,name,profile_id) ");
                    q.push_values(rows, |mut b, g| {
                        b.push_bind(&a).push_bind(&g.name).push_bind(g.profile);
                    });
                    return Ok(q
                        .push(" RETURNING name,id")
                        .build_query_as()
                        .fetch_all(&mut *self.tx)
                        .await?);
                }
                let mut q = QueryBuilder::<$db>::new("WITH v(id,name,profile) AS (");
                q.push_values(rows, |mut b, g| {
                    b.push_bind(g.id).push_bind(&g.name).push_bind(g.profile);
                });
                q.push(") UPDATE user_group SET name=v.name,profile_id=v.profile
                     FROM v WHERE user_group.id=v.id AND account_id=")
                    .push_bind(&a)
                    .build().execute(&mut *self.tx).await?;
                Ok(vec![])
            }
            async fn audit_directory(
                &mut self,
                lock: &crate::RightsLock,
                changes: &[crate::AccountChange],
            ) -> Result<(), StoreError> {
                self.locks.check_change(lock)?;
                if changes.is_empty() {
                    return Ok(());
                }
                crate::AccountSettingsTx::lock_account_settings(self, lock.account()).await?;
                let a = lock.account().to_string();
                let mut seq: i64 = sqlx::query_scalar(
                    "SELECT COALESCE(MAX(seq),0) FROM account_change WHERE account_id=$1",
                )
                .bind(&a)
                .fetch_one(&mut *self.tx)
                .await?;
                let mut q = QueryBuilder::<$db>::new(
                    "INSERT INTO account_change(account_id,seq,at,actor_user_id,actor_name,client_ip,action,details) ",
                );
                q.push_values(changes, |mut b, c| {
                    seq += 1;
                    b.push_bind(&a)
                        .push_bind(seq)
                        .push_bind(($time)(c.at))
                        .push_bind(c.actor.as_ref().map(|(id, _)| id.to_string()))
                        .push_bind(c.actor.as_ref().map(|(_, name)| name))
                        .push_bind(&c.client_ip)
                        .push_bind(&c.action)
                        .push_bind(sqlx::types::Json(&c.details));
                });
                q.build().execute(&mut *self.tx).await?;
                Ok(())
            }
        }
    };
}
pub(crate) use directory_tx;
