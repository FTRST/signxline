//! A signing group belongs to one account. Its members need no account.
use crate::{RightsLock, StoreError};
use serde::{Deserialize, Serialize};
use signxline_core::{AccountId, UserId};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct SigningGroupId(pub i64);
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct MemberId(pub Uuid);
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub id: MemberId,
    pub name: String,
    pub email: String,
}

impl std::fmt::Debug for Member {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Member")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SigningGroup {
    #[serde(skip)]
    pub id: SigningGroupId,
    pub name: String,
    pub email: String,
    pub created_at: OffsetDateTime,
    pub created_by: String,
    pub modified_at: OffsetDateTime,
    pub modified_by: UserId,
    #[serde(skip)]
    pub members: Vec<Member>,
}

#[async_trait::async_trait]
pub trait SigningGroupTx: Send {
    /// Changes since the last check, under the envelope lock.
    async fn sync_holds(
        &mut self,
        envelope: signxline_core::EnvelopeId,
        idle: std::time::Duration,
        now: OffsetDateTime,
    ) -> Result<Vec<(u32, bool)>, StoreError>;
    async fn freeze_members(
        &mut self,
        guid: signxline_core::RecipientIdGuid,
        members: &[Member],
    ) -> Result<(), StoreError>;
    async fn signing_groups(
        &mut self,
        account: AccountId,
        with_members: bool,
    ) -> Result<Vec<SigningGroup>, StoreError>;
    async fn signing_group(
        &mut self,
        account: AccountId,
        id: SigningGroupId,
    ) -> Result<Option<SigningGroup>, StoreError>;
    /// Zero asks for a new ID. None means an open envelope needs the last member.
    async fn save_signing_group(
        &mut self,
        lock: &RightsLock,
        g: &SigningGroup,
    ) -> Result<Option<SigningGroupId>, StoreError>;
    async fn delete_signing_group(
        &mut self,
        lock: &RightsLock,
        id: SigningGroupId,
    ) -> Result<bool, StoreError>;
    async fn waiting_for(
        &mut self,
        account: AccountId,
        id: SigningGroupId,
    ) -> Result<bool, StoreError>;
    /// Lock only a single addressee. Lists are checked again at delivery.
    async fn mail_members(
        &mut self,
        group: SigningGroupId,
        member: Option<MemberId>,
    ) -> Result<Vec<Member>, StoreError>;
    async fn member(&mut self, id: MemberId) -> Result<Option<Member>, StoreError>;
}

macro_rules! signing_group_tx {
    ($tx:ty, $share:literal, $update:literal, $stamp:path) => {
        impl $tx {
            async fn locked_group_members(
                &mut self,
                account: AccountId,
                id: crate::SigningGroupId,
            ) -> Result<Option<Vec<crate::Member>>, StoreError> {
                let owned: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM signing_group WHERE account_id=$1 AND id=$2)",
                )
                .bind(account.to_string())
                .bind(id.0)
                .fetch_one(&mut *self.tx)
                .await?;
                if !owned {
                    return Ok(None);
                }
                self.group_members(id, true).await.map(Some)
            }
            async fn group_members(
                &mut self,
                id: crate::SigningGroupId,
                lock: bool,
            ) -> Result<Vec<crate::Member>, StoreError> {
                let sql = if lock {
                    concat!(
                        "SELECT details FROM signing_group_member WHERE group_id=$1 ORDER BY id",
                        $update
                    )
                } else {
                    "SELECT details FROM signing_group_member WHERE group_id=$1 ORDER BY id"
                };
                let rows: Vec<sqlx::types::Json<crate::Member>> = sqlx::query_scalar(sql)
                    .bind(id.0)
                    .fetch_all(&mut *self.tx)
                    .await?;
                let mut members: Vec<_> = rows.into_iter().map(|m| m.0).collect();
                members.sort_by_cached_key(|m| m.email.to_ascii_lowercase());
                Ok(members)
            }
        }
        #[async_trait::async_trait]
        impl crate::SigningGroupTx for $tx {
            async fn sync_holds(
                &mut self,
                envelope: signxline_core::EnvelopeId,
                idle: std::time::Duration,
                now: OffsetDateTime,
            ) -> Result<Vec<(u32, bool)>, StoreError> {
                // Use the same cutoffs as admission. Keep the last holder for a return visit.
                let rows = sqlx::query_as::<_, (i64, bool, bool)>(
                    "SELECT CAST(r.recipient_id AS BIGINT), r.hold_active,
                            EXISTS (SELECT 1 FROM signing_session s
                                    JOIN signing_group_member m ON m.id = s.member_id
                                    WHERE s.recipient_guid = r.recipient_id_guid
                                      AND s.member_id = r.holder_id AND m.group_id = r.signing_group_id
                                      AND s.hold = r.hold AND s.auth_version = r.auth_version
                                      AND NOT s.read_only AND s.ended_at IS NULL
                                      AND s.last_seen_at > $2 AND s.created_at > $3
                                      AND e.status IN ('sent','delivered'))
                     FROM recipient r JOIN envelope e ON e.id = r.envelope_id
                     WHERE r.envelope_id = $1 AND r.holder_id IS NOT NULL
                       AND r.status IN ('sent','delivered') ORDER BY r.recipient_id",
                )
                .bind(envelope.to_string())
                .bind($stamp(crate::signing::idle_cutoff(now, idle)?))
                .bind($stamp(now - crate::signing::SIGNING_SESSION_MAX))
                .fetch_all(&mut *self.tx)
                .await?;
                let mut changes = vec![];
                for (id, old, active) in rows {
                    if old != active {
                        sqlx::query(
                            "UPDATE recipient SET hold_active = $1
                             WHERE envelope_id = $2 AND recipient_id = $3",
                        )
                        .bind(active)
                        .bind(envelope.to_string())
                        .bind(id)
                        .execute(&mut *self.tx)
                        .await?;
                        changes.push((u32_from_db(id)?, active));
                    }
                }
                Ok(changes)
            }
            async fn freeze_members(
                &mut self,
                guid: signxline_core::RecipientIdGuid,
                members: &[crate::Member],
            ) -> Result<(), StoreError> {
                sqlx::query(
                    "UPDATE recipient SET signing_group_users = $1
                     WHERE recipient_id_guid = $2 AND signing_group_users IS NULL",
                )
                .bind(sqlx::types::Json(members))
                .bind(guid.to_string())
                .execute(&mut *self.tx)
                .await?;
                Ok(())
            }
            async fn signing_groups(
                &mut self,
                account: AccountId,
                with_members: bool,
            ) -> Result<Vec<crate::SigningGroup>, StoreError> {
                let rows = sqlx::query_as::<_, (i64, sqlx::types::Json<crate::SigningGroup>)>(
                    "SELECT id, details FROM signing_group WHERE account_id=$1 ORDER BY name_key",
                )
                .bind(account.to_string())
                .fetch_all(&mut *self.tx)
                .await?;
                let mut groups = Vec::new();
                for (id, sqlx::types::Json(mut g)) in rows {
                    g.id = crate::SigningGroupId(id);
                    if with_members {
                        g.members = self.group_members(g.id, false).await?;
                    }
                    groups.push(g);
                }
                Ok(groups)
            }
            async fn signing_group(
                &mut self,
                account: AccountId,
                id: crate::SigningGroupId,
            ) -> Result<Option<crate::SigningGroup>, StoreError> {
                let row: Option<sqlx::types::Json<crate::SigningGroup>> =
                    sqlx::query_scalar("SELECT details FROM signing_group WHERE account_id=$1 AND id=$2")
                        .bind(account.to_string())
                        .bind(id.0)
                        .fetch_optional(&mut *self.tx)
                        .await?;
                let Some(sqlx::types::Json(mut g)) = row else {
                    return Ok(None);
                };
                g.id = id;
                g.members = self.group_members(id, false).await?;
                Ok(Some(g))
            }
            async fn waiting_for(
                &mut self,
                account: AccountId,
                id: crate::SigningGroupId,
            ) -> Result<bool, StoreError> {
                sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM recipient r JOIN envelope e ON e.id=r.envelope_id
                     WHERE e.account_id=$1 AND r.signing_group_id=$2 AND e.status IN ('sent','delivered')
                       AND r.status NOT IN ('completed','declined')
                       AND NOT EXISTS (SELECT 1 FROM workflow w WHERE w.envelope_id=e.id
                         AND w.phase IN ('armed','waiting') AND NOT EXISTS (
                           SELECT 1 FROM recipient p WHERE p.envelope_id=e.id AND p.status <> 'created')))",
                )
                .bind(account.to_string())
                .bind(id.0)
                .fetch_one(&mut *self.tx)
                .await
                .map_err(Into::into)
            }
            async fn mail_members(
                &mut self,
                group: crate::SigningGroupId,
                member: Option<crate::MemberId>,
            ) -> Result<Vec<crate::Member>, StoreError> {
                let Some(member)=member else {
                    return self.group_members(group,false).await;
                };
                let rows: Vec<sqlx::types::Json<crate::Member>> = sqlx::query_scalar(concat!(
                    "SELECT details FROM signing_group_member WHERE group_id=$1 AND id=$2", $share
                ))
                .bind(group.0)
                .bind(member.0.to_string())
                .fetch_all(&mut *self.tx)
                .await?;
                Ok(rows.into_iter().map(|m| m.0).collect())
            }
            async fn member(&mut self, id: crate::MemberId) -> Result<Option<crate::Member>, StoreError> {
                let row: Option<sqlx::types::Json<crate::Member>> = sqlx::query_scalar(concat!(
                    "SELECT details FROM signing_group_member WHERE id=$1",
                    $share
                ))
                .bind(id.0.to_string())
                .fetch_optional(&mut *self.tx)
                .await?;
                Ok(row.map(|m| m.0))
            }
            async fn delete_signing_group(
                &mut self,
                lock: &crate::RightsLock,
                id: crate::SigningGroupId,
            ) -> Result<bool, StoreError> {
                self.locks.check_change(lock)?;
                let account = lock.account();
                if self.locked_group_members(account, id).await?.is_none() {
                    return Ok(false);
                }
                if self.waiting_for(account, id).await? {
                    return Ok(false);
                }
                sqlx::query("DELETE FROM signing_group WHERE account_id=$1 AND id=$2")
                    .bind(account.to_string())
                    .bind(id.0)
                    .execute(&mut *self.tx)
                    .await?;
                Ok(true)
            }
            async fn save_signing_group(
                &mut self,
                lock: &crate::RightsLock,
                g: &crate::SigningGroup,
            ) -> Result<Option<crate::SigningGroupId>, StoreError> {
                self.locks.check_change(lock)?;
                let account = lock.account();
                let name = g.name.to_lowercase();
                let (id, old) = if g.id.0 == 0 {
                    let id = sqlx::query_scalar(
                        "INSERT INTO signing_group(account_id,name_key,details)
                         VALUES($1,$2,$3) RETURNING id",
                    )
                    .bind(account.to_string())
                    .bind(name)
                    .bind(sqlx::types::Json(g))
                    .fetch_one(&mut *self.tx)
                    .await?;
                    (crate::SigningGroupId(id), vec![])
                } else {
                    let old = self
                        .locked_group_members(account, g.id)
                        .await?
                        .ok_or(StoreError::NotFound)?;
                    if g.members.is_empty() && self.waiting_for(account, g.id).await? {
                        return Ok(None);
                    }
                    sqlx::query(
                        "UPDATE signing_group SET name_key=$1, details=$2 WHERE account_id=$3 AND id=$4",
                    )
                    .bind(name)
                    .bind(sqlx::types::Json(g))
                    .bind(account.to_string())
                    .bind(g.id.0)
                    .execute(&mut *self.tx)
                    .await?;
                    (g.id, old)
                };
                for m in &old {
                    if !g.members.iter().any(|n| n.id == m.id) {
                        sqlx::query("DELETE FROM signing_group_member WHERE id=$1 AND group_id=$2")
                            .bind(m.id.0.to_string())
                            .bind(id.0)
                            .execute(&mut *self.tx)
                            .await?;
                    }
                }
                for m in &g.members {
                    if old.contains(m) {
                        continue;
                    }
                    if let Some(before) = old.iter().find(|n| n.id == m.id) {
                        if !before.email.eq_ignore_ascii_case(&m.email) {
                            return Err(StoreError::Conflict("member address changed".into()));
                        }
                        sqlx::query(
                            "UPDATE signing_group_member SET details=$1 WHERE group_id=$2 AND id=$3",
                        )
                        .bind(sqlx::types::Json(m))
                        .bind(id.0)
                        .bind(m.id.0.to_string())
                        .execute(&mut *self.tx)
                        .await?;
                    } else {
                        sqlx::query(
                            "INSERT INTO signing_group_member(id,group_id,email_key,details)
                             VALUES($1,$2,$3,$4)",
                        )
                        .bind(m.id.0.to_string())
                        .bind(id.0)
                        .bind(m.email.to_ascii_lowercase())
                        .bind(sqlx::types::Json(m))
                        .execute(&mut *self.tx)
                        .await?;
                    }
                }
                Ok(Some(id))
            }
        }
    };
}
pub(crate) use signing_group_tx;
