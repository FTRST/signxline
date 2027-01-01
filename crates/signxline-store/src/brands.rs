//! Account brands. A logo has its own blob and is never shared.
use crate::{RightsLock, StoreError};
use serde::{Deserialize, Serialize};
use signxline_core::{AccountId, BlobId, UserId};
use std::collections::BTreeMap;
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrandId(pub Uuid);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LandingPage {
    Completed,
    ViewedExit,
    FinishLater,
    Decline,
    Timeout,
    AuthenticationFailure,
}
impl LandingPage {
    pub fn name(self) -> &'static str {
        match self {
            Self::Completed => "Signing Completed",
            Self::ViewedExit => "Viewed Exit",
            Self::FinishLater => "Finish Later",
            Self::Decline => "Decline",
            Self::Timeout => "Session Timeout",
            Self::AuthenticationFailure => "Authentication Failure",
        }
    }
    pub fn from_name(s: &str) -> Option<Self> {
        let s = s.replace(' ', "");
        [
            Self::Completed,
            Self::ViewedExit,
            Self::FinishLater,
            Self::Decline,
            Self::Timeout,
            Self::AuthenticationFailure,
        ]
        .into_iter()
        .find(|p| p.name().replace(' ', "").eq_ignore_ascii_case(&s))
    }
}
pub type Colors = BTreeMap<String, String>;
pub type Links = BTreeMap<String, Link>;
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Link {
    pub text: String,
    pub show: bool,
    pub address: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Logo {
    pub blob: BlobId,
    pub content_type: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Brand {
    pub id: BrandId,
    pub name: String,
    pub company: String,
    pub overrides_company: bool,
    pub colors: Colors,
    pub landing_pages: BTreeMap<LandingPage, String>,
    pub links: Links,
    pub default_language: String,
    pub languages: Vec<String>,
    pub logos: [Option<Logo>; 3],
    pub created_at: OffsetDateTime,
    pub modified_at: OffsetDateTime,
}
impl Brand {
    pub fn new(at: OffsetDateTime) -> Self {
        Self {
            id: BrandId(Uuid::new_v4()),
            name: String::new(),
            company: String::new(),
            overrides_company: false,
            colors: Colors::new(),
            landing_pages: BTreeMap::new(),
            links: Links::new(),
            default_language: String::new(),
            languages: vec![],
            logos: Default::default(),
            created_at: at,
            modified_at: at,
        }
    }
    pub(crate) fn keys(&self) -> [Option<String>; 3] {
        self.logos
            .each_ref()
            .map(|l| l.as_ref().map(|l| l.blob.to_string()))
    }
}
#[derive(Default, Debug)]
pub struct BrandDefaults {
    pub signing: Option<BrandId>,
    pub sending: Option<BrandId>,
}
pub enum BrandKind {
    Signing,
    Sending,
}
pub(crate) fn parse(id: Option<String>) -> Result<Option<BrandId>, StoreError> {
    id.map(|s| read(&s)).transpose()
}
pub(crate) fn read(id: &str) -> Result<BrandId, StoreError> {
    id.parse()
        .map(BrandId)
        .map_err(|_| StoreError::Db("invalid brand id".into()))
}
#[async_trait::async_trait]
pub trait BrandTx: Send {
    async fn brands(&mut self, account: AccountId) -> Result<Vec<Brand>, StoreError>;
    async fn brand(&mut self, account: AccountId, id: BrandId)
    -> Result<Option<Brand>, StoreError>;
    async fn save_brand(&mut self, lock: &RightsLock, b: &Brand) -> Result<(), StoreError>;
    async fn delete_brand(&mut self, lock: &RightsLock, id: BrandId) -> Result<(), StoreError>;
    async fn brand_defaults(&mut self, account: AccountId) -> Result<BrandDefaults, StoreError>;
    /// The brands of each group that has some, by group and then by name.
    async fn group_brands(&mut self, account: AccountId)
    -> Result<Vec<(i64, BrandId)>, StoreError>;
    /// Gives `group` the brands of `add` and takes those of `remove` away. One that it has,
    /// or doesn't have, is no error. `NotFound` if the account has no such group or brand.
    async fn change_group_brands(
        &mut self,
        lock: &RightsLock,
        group: i64,
        add: &[BrandId],
        remove: &[BrandId],
    ) -> Result<(), StoreError>;
    /// The brands that `user` may not choose: those of groups, none of which they are in.
    /// `admin` tells whether they belong to the built-in group of administrators. The
    /// account's defaults are open to everybody.
    async fn closed_brands(
        &mut self,
        account: AccountId,
        user: UserId,
        admin: bool,
    ) -> Result<Vec<BrandId>, StoreError>;
    async fn set_brand_default(
        &mut self,
        lock: &RightsLock,
        kind: BrandKind,
        id: Option<BrandId>,
    ) -> Result<(), StoreError>;
}
macro_rules! brand_tx {
    ($tx:ty) => {
        #[async_trait::async_trait]
        impl crate::BrandTx for $tx {
            async fn brands(&mut self, account: AccountId) -> Result<Vec<crate::Brand>, StoreError> {
                let rows: Vec<sqlx::types::Json<crate::Brand>> =
                    sqlx::query_scalar("SELECT details FROM brand WHERE account_id=$1 ORDER BY name_key")
                        .bind(account.to_string())
                        .fetch_all(&mut *self.tx)
                        .await?;
                Ok(rows.into_iter().map(|b| b.0).collect())
            }
            async fn brand(
                &mut self,
                account: AccountId,
                id: crate::BrandId,
            ) -> Result<Option<crate::Brand>, StoreError> {
                let row: Option<sqlx::types::Json<crate::Brand>> =
                    sqlx::query_scalar("SELECT details FROM brand WHERE account_id=$1 AND id=$2")
                        .bind(account.to_string())
                        .bind(id.0.to_string())
                        .fetch_optional(&mut *self.tx)
                        .await?;
                Ok(row.map(|b| b.0))
            }
            async fn save_brand(
                &mut self,
                lock: &crate::RightsLock,
                b: &crate::Brand,
            ) -> Result<(), StoreError> {
                self.locks.check_change(lock)?;
                let account = lock.account();
                let old = self.brand(account, b.id).await?;
                let [primary, secondary, email] = b.keys();
                let result = sqlx::query(
                    "INSERT INTO brand(id, account_id, name_key, details, primary_logo, secondary_logo, email_logo)
                     VALUES ($1,$2,$3,$4,$5,$6,$7)
                     ON CONFLICT(id) DO UPDATE SET
                         name_key=excluded.name_key, details=excluded.details,
                         primary_logo=excluded.primary_logo, secondary_logo=excluded.secondary_logo,
                         email_logo=excluded.email_logo
                     WHERE brand.account_id=excluded.account_id",
                )
                .bind(b.id.0.to_string())
                .bind(account.to_string())
                .bind(b.name.to_lowercase())
                .bind(sqlx::types::Json(b))
                .bind(primary)
                .bind(secondary)
                .bind(email)
                .execute(&mut *self.tx)
                .await?;
                if result.rows_affected() == 0 {
                    return Err(StoreError::NotFound);
                }
                if let Some(old) = old {
                    signing::delete_unused_blobs(
                        &mut self.tx,
                        account,
                        &old.keys().into_iter().flatten().collect::<Vec<_>>(),
                    )
                    .await?;
                }
                Ok(())
            }
            async fn delete_brand(
                &mut self,
                lock: &crate::RightsLock,
                id: crate::BrandId,
            ) -> Result<(), StoreError> {
                self.locks.check_change(lock)?;
                let account = lock.account();
                let old = self.brand(account, id).await?.ok_or(StoreError::NotFound)?;
                // Clearing a draft's brand also invalidates open editors.
                sqlx::query("UPDATE envelope SET edit_revision=edit_revision+1 WHERE account_id=$1 AND brand_id=$2")
                    .bind(account.to_string())
                    .bind(id.0.to_string())
                    .execute(&mut *self.tx)
                    .await?;
                sqlx::query("DELETE FROM brand WHERE account_id=$1 AND id=$2")
                    .bind(account.to_string())
                    .bind(id.0.to_string())
                    .execute(&mut *self.tx)
                    .await?;
                signing::delete_unused_blobs(
                    &mut self.tx,
                    account,
                    &old.keys().into_iter().flatten().collect::<Vec<_>>(),
                )
                .await
            }
            async fn brand_defaults(
                &mut self,
                account: AccountId,
            ) -> Result<crate::BrandDefaults, StoreError> {
                let (a, b): (Option<String>, Option<String>) =
                    sqlx::query_as("SELECT signing_brand,sending_brand FROM account WHERE id=$1")
                        .bind(account.to_string())
                        .fetch_one(&mut *self.tx)
                        .await?;
                Ok(crate::BrandDefaults {
                    signing: crate::brands::parse(a)?,
                    sending: crate::brands::parse(b)?,
                })
            }
            async fn group_brands(
                &mut self,
                account: AccountId,
            ) -> Result<Vec<(i64, crate::BrandId)>, StoreError> {
                let rows: Vec<(i64, String)> = sqlx::query_as(
                    "SELECT g.group_id, g.brand_id FROM group_brand g JOIN brand b ON b.id=g.brand_id
                     WHERE g.account_id=$1 ORDER BY g.group_id, b.name_key",
                )
                .bind(account.to_string())
                .fetch_all(&mut *self.tx)
                .await?;
                rows.into_iter()
                    .map(|(group, id)| Ok((group, crate::brands::read(&id)?)))
                    .collect()
            }
            async fn change_group_brands(
                &mut self,
                lock: &crate::RightsLock,
                group: i64,
                add: &[crate::BrandId],
                remove: &[crate::BrandId],
            ) -> Result<(), StoreError> {
                self.locks.check_change(lock)?;
                let account = lock.account();
                let found: Option<i64> =
                    sqlx::query_scalar("SELECT id FROM user_group WHERE account_id=$1 AND id=$2")
                        .bind(account.to_string())
                        .bind(group)
                        .fetch_optional(&mut *self.tx)
                        .await?;
                found.ok_or(StoreError::NotFound)?;
                for (ids, sql) in [
                    (
                        add,
                        "INSERT INTO group_brand(account_id,group_id,brand_id) VALUES ($1,$2,$3)
                         ON CONFLICT DO NOTHING",
                    ),
                    (
                        remove,
                        "DELETE FROM group_brand WHERE account_id=$1 AND group_id=$2 AND brand_id=$3",
                    ),
                ] {
                    for id in ids {
                        if self.brand(account, *id).await?.is_none() {
                            return Err(StoreError::NotFound);
                        }
                        sqlx::query(sql)
                            .bind(account.to_string())
                            .bind(group)
                            .bind(id.0.to_string())
                            .execute(&mut *self.tx)
                            .await?;
                    }
                }
                Ok(())
            }
            async fn closed_brands(
                &mut self,
                account: AccountId,
                user: signxline_core::UserId,
                admin: bool,
            ) -> Result<Vec<crate::BrandId>, StoreError> {
                let rows: Vec<String> = sqlx::query_scalar(
                    "SELECT b.id FROM brand b JOIN account a ON a.id=b.account_id
                     WHERE b.account_id=$1
                       AND (a.signing_brand IS NULL OR a.signing_brand<>b.id)
                       AND (a.sending_brand IS NULL OR a.sending_brand<>b.id)
                       AND EXISTS (SELECT 1 FROM group_brand x WHERE x.brand_id=b.id)
                       AND NOT EXISTS (
                           SELECT 1 FROM group_brand x
                           JOIN user_group g ON g.account_id=x.account_id AND g.id=x.group_id
                           WHERE x.brand_id=b.id
                             AND (g.builtin='everyone' OR (g.builtin='administrators' AND $3)
                                  OR EXISTS (SELECT 1 FROM group_member m
                                             WHERE m.account_id=x.account_id AND m.group_id=x.group_id
                                               AND m.user_id=$2)))",
                )
                .bind(account.to_string())
                .bind(user.to_string())
                .bind(admin)
                .fetch_all(&mut *self.tx)
                .await?;
                rows.iter().map(|id| crate::brands::read(id)).collect()
            }
            async fn set_brand_default(
                &mut self,
                lock: &crate::RightsLock,
                kind: crate::BrandKind,
                id: Option<crate::BrandId>,
            ) -> Result<(), StoreError> {
                self.locks.check_change(lock)?;
                if let Some(id) = id
                    && self.brand(lock.account(), id).await?.is_none()
                {
                    return Err(StoreError::NotFound);
                }
                let sql = match kind {
                    crate::BrandKind::Signing => "UPDATE account SET signing_brand=$1 WHERE id=$2",
                    crate::BrandKind::Sending => "UPDATE account SET sending_brand=$1 WHERE id=$2",
                };
                sqlx::query(sql)
                    .bind(id.map(|i| i.0.to_string()))
                    .bind(lock.account().to_string())
                    .execute(&mut *self.tx)
                    .await?;
                Ok(())
            }
        }
    };
}
pub(crate) use brand_tx;
