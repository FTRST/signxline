//! The login provider of an account (#148).
use crate::{RightsLock, StoreError};
use signxline_core::{AccountId, SealedSecret, UserId};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountProvider {
    pub account: AccountId,
    pub name: String,
    pub issuer: String,
    pub client_id: String,
    pub client_secret: SealedSecret,
    /// The secret goes in the body, not in the header.
    pub secret_in_body: bool,
    /// People of its domains can't sign in any other way.
    pub required: bool,
    /// In lower case. Nobody else's address counts at this provider.
    pub domains: Vec<String>,
    /// New with every change, so that a sign-in belongs to what it began with.
    pub revision: Uuid,
}

/// The domain of an address as the domains of a provider are stored.
pub fn email_domain(email: &str) -> String {
    let domain = email.rsplit_once('@').map_or("", |(_, domain)| domain);
    domain.to_lowercase()
}

#[async_trait::async_trait]
pub trait ProviderTx: Send {
    async fn account_provider(
        &mut self,
        account: AccountId,
    ) -> Result<Option<AccountProvider>, StoreError>;
    /// The provider that vouches for the address.
    async fn provider_of(&mut self, email: &str) -> Result<Option<AccountProvider>, StoreError>;
    async fn has_providers(&mut self) -> Result<bool, StoreError>;
    /// Replaces the account's provider with all its domains. False, with the
    /// transaction to be dropped, if a domain has another account's provider.
    async fn set_account_provider(
        &mut self,
        lock: &RightsLock,
        provider: &AccountProvider,
    ) -> Result<bool, StoreError>;
    async fn delete_account_provider(&mut self, lock: &RightsLock) -> Result<bool, StoreError>;
    /// Active users with an address in one of the provider's domains.
    async fn provider_users(&mut self, account: AccountId) -> Result<Vec<UserId>, StoreError>;
}

macro_rules! provider_tx {
    ($tx:ty) => {
        impl $tx {
            /// The account that `$1` of `account` names. One statement, so that
            /// all parts are of one revision. A provider has a domain at least.
            async fn read_provider(
                &mut self,
                account: &str,
                value: String,
            ) -> Result<Option<crate::AccountProvider>, StoreError> {
                let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                    "SELECT d.domain, p.* FROM account_provider p
                     JOIN provider_domain d ON d.account_id=p.account_id
                     WHERE p.account_id={account} ORDER BY d.domain"
                )))
                .bind(value)
                .fetch_all(&mut *self.tx)
                .await?;
                let Some(r) = rows.first() else {
                    return Ok(None);
                };
                Ok(Some(crate::AccountProvider {
                    account: id(r.try_get("account_id")?)?,
                    name: r.try_get("name")?,
                    issuer: r.try_get("issuer")?,
                    client_id: r.try_get("client_id")?,
                    client_secret: signxline_core::SealedSecret {
                        kek_id: r.try_get("client_secret_kek")?,
                        sealed: r.try_get("client_secret")?,
                    },
                    secret_in_body: r.try_get::<&str, _>("client_auth")? == "post",
                    required: r.try_get("required")?,
                    domains: rows
                        .iter()
                        .map(|r| r.try_get("domain"))
                        .collect::<Result<_, _>>()?,
                    revision: id(r.try_get("revision")?)?,
                }))
            }
        }
        #[async_trait::async_trait]
        impl crate::ProviderTx for $tx {
            async fn account_provider(
                &mut self,
                account: AccountId,
            ) -> Result<Option<crate::AccountProvider>, StoreError> {
                self.read_provider("$1", account.to_string()).await
            }
            async fn provider_of(
                &mut self,
                email: &str,
            ) -> Result<Option<crate::AccountProvider>, StoreError> {
                self.read_provider(
                    "(SELECT account_id FROM provider_domain WHERE domain=$1)",
                    crate::email_domain(email),
                )
                .await
            }
            async fn has_providers(&mut self) -> Result<bool, StoreError> {
                Ok(sqlx::query("SELECT 1 FROM account_provider LIMIT 1")
                    .fetch_optional(&mut *self.tx)
                    .await?
                    .is_some())
            }
            async fn set_account_provider(
                &mut self,
                lock: &crate::RightsLock,
                p: &crate::AccountProvider,
            ) -> Result<bool, StoreError> {
                let account = lock.account().to_string();
                sqlx::query(
                    "INSERT INTO account_provider(account_id,name,issuer,client_id,client_secret,
                     client_secret_kek,client_auth,required,revision)
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT(account_id) DO UPDATE SET
                     name=excluded.name, issuer=excluded.issuer, client_id=excluded.client_id,
                     client_secret=excluded.client_secret,
                     client_secret_kek=excluded.client_secret_kek,
                     client_auth=excluded.client_auth, required=excluded.required,
                     revision=excluded.revision",
                )
                .bind(&account)
                .bind(&p.name)
                .bind(&p.issuer)
                .bind(&p.client_id)
                .bind(&p.client_secret.sealed)
                .bind(&p.client_secret.kek_id)
                .bind(if p.secret_in_body { "post" } else { "basic" })
                .bind(p.required)
                .bind(p.revision.to_string())
                .execute(&mut *self.tx)
                .await?;
                sqlx::query("DELETE FROM provider_domain WHERE account_id=$1")
                    .bind(&account)
                    .execute(&mut *self.tx)
                    .await?;
                // In one order, so that two accounts that want the same can't block each other.
                let domains: std::collections::BTreeSet<_> = p.domains.iter().collect();
                for domain in domains {
                    let new = sqlx::query(
                        "INSERT INTO provider_domain(domain,account_id) VALUES ($1,$2)
                         ON CONFLICT DO NOTHING",
                    )
                    .bind(domain)
                    .bind(&account)
                    .execute(&mut *self.tx)
                    .await?;
                    if new.rows_affected() == 0 {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            async fn delete_account_provider(
                &mut self,
                lock: &crate::RightsLock,
            ) -> Result<bool, StoreError> {
                Ok(
                    sqlx::query("DELETE FROM account_provider WHERE account_id=$1")
                        .bind(lock.account().to_string())
                        .execute(&mut *self.tx)
                        .await?
                        .rows_affected()
                        == 1,
                )
            }
            async fn provider_users(
                &mut self,
                account: AccountId,
            ) -> Result<Vec<UserId>, StoreError> {
                let domains = self.read_provider("$1", account.to_string()).await?.map(|p| p.domains);
                let domains = domains.unwrap_or_default();
                // Compared here: a database's lower() may know ASCII only.
                sqlx::query("SELECT id,email FROM app_user WHERE status='active' ORDER BY id")
                    .fetch_all(&mut *self.tx)
                    .await?
                    .into_iter()
                    .filter(|r| {
                        r.try_get::<&str, _>("email")
                            .is_ok_and(|email| domains.contains(&crate::email_domain(email)))
                    })
                    .map(|r| id(r.try_get::<&str, _>("id")?))
                    .collect()
            }
        }
    };
}
pub(crate) use provider_tx;
