//! Provider identities and one-use sign-in state.
use crate::StoreError;
use signxline_core::{AccountId, UserId};
use time::OffsetDateTime;

#[derive(Clone, PartialEq, Eq)]
pub struct Identity {
    pub issuer: String,
    pub subject: String,
    pub user_id: UserId,
    pub linked_at: OffsetDateTime,
}
impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("user_id", &self.user_id)
            .finish_non_exhaustive()
    }
}

#[async_trait::async_trait]
pub trait IdentityTx: Send {
    async fn identity(
        &mut self,
        issuer: &str,
        subject: &str,
    ) -> Result<Option<Identity>, StoreError>;
    async fn identities_of(&mut self, user: UserId) -> Result<Vec<Identity>, StoreError>;
    async fn insert_identity(&mut self, link: &Identity) -> Result<bool, StoreError>;
    async fn delete_identity(&mut self, issuer: &str, user: UserId) -> Result<bool, StoreError>;
    /// Account and code hash for use_invitation under the account rights lock.
    async fn invitation_for(
        &mut self,
        email: &str,
        now: OffsetDateTime,
    ) -> Result<Option<(AccountId, [u8; 32])>, StoreError>;
    async fn active_identity_users(&mut self) -> Result<Vec<UserId>, StoreError>;
    async fn permit_identity(
        &mut self,
        user: UserId,
        until: OffsetDateTime,
    ) -> Result<(), StoreError>;
    async fn take_identity_permit(
        &mut self,
        user: UserId,
        now: OffsetDateTime,
    ) -> Result<bool, StoreError>;
    async fn revoke_identity_permit(&mut self, user: UserId) -> Result<(), StoreError>;
    async fn oidc_attempt_matches(
        &mut self,
        state: [u8; 32],
        request: [u8; 32],
        pre: [u8; 32],
        provider: Option<uuid::Uuid>,
    ) -> Result<bool, StoreError>;
    async fn console_expiry(
        &mut self,
        request: [u8; 32],
        pre: [u8; 32],
    ) -> Result<Option<OffsetDateTime>, StoreError>;
    /// `provider` is the revision of the account's provider that is asked.
    async fn put_oidc_attempt(
        &mut self,
        state: [u8; 32],
        request: [u8; 32],
        pre: [u8; 32],
        provider: Option<uuid::Uuid>,
        until: OffsetDateTime,
    ) -> Result<(), StoreError>;
    async fn take_oidc_attempt(
        &mut self,
        state: [u8; 32],
        pre: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<Option<[u8; 32]>, StoreError>;
}

macro_rules! identity_tx {
    ($tx:ty, $row:ty, $time:expr, $read:expr) => {
        impl $tx {
            fn identity_row(r: $row) -> Result<crate::Identity, StoreError> {
                Ok(crate::Identity {
                    issuer: r.try_get("issuer")?,
                    subject: r.try_get("subject")?,
                    user_id: id(&r.try_get::<String, _>("user_id")?)?,
                    linked_at: ($read)(r.try_get("linked_at")?)?,
                })
            }
        }
        #[async_trait::async_trait]
        impl crate::IdentityTx for $tx {
            async fn identity(
                &mut self,
                issuer: &str,
                subject: &str,
            ) -> Result<Option<crate::Identity>, StoreError> {
                sqlx::query(
                    "SELECT issuer, subject, user_id, linked_at
                     FROM user_identity WHERE issuer=$1 AND subject=$2",
                )
                .bind(issuer)
                .bind(subject)
                .fetch_optional(&mut *self
                .tx)
                .await?
                .map(Self::identity_row)
                .transpose()
            }
            async fn identities_of(&mut self, user: UserId) -> Result<Vec<crate::Identity>, StoreError> {
                sqlx::query(
                    "SELECT issuer, subject, user_id, linked_at
                     FROM user_identity WHERE user_id=$1 ORDER BY issuer",
                )
                .bind(user.to_string())
                .fetch_all(&mut *self
                .tx)
                .await?
                .into_iter()
                .map(Self::identity_row)
                .collect()
            }
            async fn insert_identity(&mut self, link: &crate::Identity) -> Result<bool, StoreError> {
                Ok(sqlx::query(
                    "INSERT INTO user_identity (issuer,subject,user_id,linked_at)
                            VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
                )
                .bind(&link.issuer)
                .bind(&link.subject)
                .bind(link.user_id.to_string())
                .bind(($time)(link.linked_at))
                .execute(&mut *self.tx)
                .await?
                .rows_affected()
                    == 1)
            }
            async fn delete_identity(&mut self, issuer: &str, user: UserId) -> Result<bool, StoreError> {
                Ok(
                    sqlx::query("DELETE FROM user_identity WHERE issuer=$1 AND user_id=$2")
                        .bind(issuer)
                        .bind(user.to_string())
                        .execute(&mut *self.tx)
                        .await?
                        .rows_affected()
                        == 1,
                )
            }
            async fn invitation_for(
                &mut self,
                email: &str,
                now: OffsetDateTime,
            ) -> Result<Option<(AccountId, [u8; 32])>, StoreError> {
                sqlx::query(
                    "SELECT account_id, code_hash FROM invitation
                            WHERE lower(email)=lower($1) AND user_id IS NULL AND closed_at IS NULL
                              AND code_hash IS NOT NULL AND expires_at > $2
                            ORDER BY added_at, id LIMIT 1",
                )
                .bind(email)
                .bind(now)
                .fetch_optional(&mut *self.tx)
                .await?
                .map(|r| {
                    Ok((
                        id(&r.try_get::<String, _>("account_id")?)?,
                        hash32(r.try_get("code_hash")?)?,
                    ))
                })
                .transpose()
            }
            async fn active_identity_users(&mut self) -> Result<Vec<UserId>, StoreError> {
                sqlx::query("SELECT id FROM app_user WHERE status='active' ORDER BY id")
                    .fetch_all(&mut *self.tx)
                    .await?
                    .into_iter()
                    .map(|r| id(&r.try_get::<String, _>("id")?))
                    .collect()
            }
            async fn permit_identity(
                &mut self,
                user: UserId,
                until: OffsetDateTime,
            ) -> Result<(), StoreError> {
                sqlx::query(
                    "INSERT INTO identity_permit(user_id,expires_at) VALUES ($1,$2)
                            ON CONFLICT(user_id) DO UPDATE SET expires_at=excluded.expires_at",
                )
                .bind(user.to_string())
                .bind(($time)(until))
                .execute(&mut *self.tx)
                .await?;
                Ok(())
            }
            async fn take_identity_permit(
                &mut self,
                user: UserId,
                now: OffsetDateTime,
            ) -> Result<bool, StoreError> {
                Ok(
                    sqlx::query("DELETE FROM identity_permit WHERE user_id=$1 AND expires_at > $2")
                        .bind(user.to_string())
                        .bind(($time)(now))
                        .execute(&mut *self.tx)
                        .await?
                        .rows_affected()
                        == 1,
                )
            }
            async fn revoke_identity_permit(&mut self, user: UserId) -> Result<(), StoreError> {
                sqlx::query("DELETE FROM identity_permit WHERE user_id=$1")
                    .bind(user.to_string())
                    .execute(&mut *self.tx)
                    .await?;
                Ok(())
            }
            async fn oidc_attempt_matches(
                &mut self,
                state: [u8; 32],
                request: [u8; 32],
                pre: [u8; 32],
                provider: Option<uuid::Uuid>,
            ) -> Result<bool, StoreError> {
                Ok(sqlx::query(
                    "SELECT 1 FROM oidc_attempt
                     WHERE state_hash=$1 AND request_hash=$2 AND pre_hash=$3
                       AND provider_revision IS NOT DISTINCT FROM $4",
                )
                .bind(state.to_vec())
                .bind(request.to_vec())
                .bind(pre.to_vec())
                .bind(provider.map(|r| r.to_string()))
                .fetch_optional(&mut *self.tx)
                .await?
                .is_some())
            }
            async fn console_expiry(
                &mut self,
                request: [u8; 32],
                pre: [u8; 32],
            ) -> Result<Option<OffsetDateTime>, StoreError> {
                sqlx::query(
                    "SELECT expires_at FROM console_pending
                     WHERE id_hash=$1 AND session_hash=$2 AND destination='console'",
                )
                .bind(request.to_vec())
                .bind(pre.to_vec())
                .fetch_optional(&mut *self.tx)
                .await?
                .map(|r| ($read)(r.try_get("expires_at")?))
                .transpose()
            }
            async fn put_oidc_attempt(
                &mut self,
                state: [u8; 32],
                request: [u8; 32],
                pre: [u8; 32],
                provider: Option<uuid::Uuid>,
                until: OffsetDateTime,
            ) -> Result<(), StoreError> {
                sqlx::query(
                    "INSERT INTO oidc_attempt(state_hash,request_hash,pre_hash,expires_at,provider_revision)
                     VALUES ($1,$2,$3,$4,$5) ON CONFLICT(request_hash) DO UPDATE SET
                     state_hash=excluded.state_hash, pre_hash=excluded.pre_hash,
                     expires_at=excluded.expires_at, provider_revision=excluded.provider_revision",
                )
                .bind(state.to_vec())
                .bind(request.to_vec())
                .bind(pre.to_vec())
                .bind(($time)(until))
                .bind(provider.map(|r| r.to_string()))
                .execute(&mut *self.tx)
                .await?;
                Ok(())
            }
            async fn take_oidc_attempt(
                &mut self,
                state: [u8; 32],
                pre: [u8; 32],
                now: OffsetDateTime,
            ) -> Result<Option<[u8; 32]>, StoreError> {
                sqlx::query(
                    "DELETE FROM oidc_attempt WHERE state_hash=$1 AND pre_hash=$2
                            AND expires_at > $3 RETURNING request_hash",
                )
                .bind(state.to_vec())
                .bind(pre.to_vec())
                .bind(($time)(now))
                .fetch_optional(&mut *self.tx)
                .await?
                .map(|r| hash32(r.try_get("request_hash")?))
                .transpose()
            }
        }
    };
}
pub(crate) use identity_tx;
