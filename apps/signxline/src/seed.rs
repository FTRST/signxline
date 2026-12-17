//! `signxline seed FILE`: creates or updates accounts, users, memberships,
//! integration keys with their RSA public keys, and consents, all in one
//! transaction. Running the same file again changes nothing. A seed holds
//! no client secret: `integration-key secret add` makes those.

use std::fmt;

use serde::Deserialize;
use signxline_core::{AccountId, IntegrationKeyId, Secret, UserId};
use signxline_store::{
    Account, IntegrationKey, Membership, Role, RsaPublicKey, StoreError, Tx, User, UserStatus,
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::App;
use crate::admin::{
    AdminError, check_email, check_redirect_uris, hash_password, key_scopes, seed_consent,
    verify_password,
};

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedFile {
    #[serde(default)]
    pub accounts: Vec<SeedAccount>,
    #[serde(default)]
    pub users: Vec<SeedUser>,
    #[serde(default)]
    pub memberships: Vec<SeedMembership>,
    #[serde(default)]
    pub integration_keys: Vec<SeedIntegrationKey>,
    #[serde(default)]
    pub consents: Vec<SeedConsent>,
}

/// An integration key. It has no secret field: an unknown field such as
/// `secret` is refused.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedIntegrationKey {
    pub id: IntegrationKeyId,
    pub account: AccountId,
    pub name: String,
    #[serde(default)]
    pub redirect_uris: Vec<String>,
    /// When absent or empty: `signature` and `impersonation` (D-0008).
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub rsa_keys: Vec<SeedRsaKey>,
}

/// An RSA public key of an integration key, in PEM form.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedRsaKey {
    pub kid: Uuid,
    pub pem: String,
}

/// Scopes a user consents to for an integration key. A seed only widens a
/// consent, as `consent grant` does.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedConsent {
    pub user: UserId,
    pub key: IntegrationKeyId,
    pub scopes: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedAccount {
    pub id: AccountId,
    pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedUser {
    pub id: UserId,
    pub email: String,
    pub name: String,
    /// When absent, an existing user keeps its password.
    pub password: Option<Secret>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedMembership {
    pub user: UserId,
    pub account: AccountId,
    pub default: bool,
    pub role: Role,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SeedReport {
    pub created: u32,
    pub updated: u32,
    pub unchanged: u32,
}

impl fmt::Display for SeedReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "seed: {} created, {} updated, {} unchanged",
            self.created, self.updated, self.unchanged
        )
    }
}

#[derive(thiserror::Error, Debug)]
pub enum SeedError {
    #[error("invalid seed file: {0}")]
    Parse(String),
    #[error(
        "membership of user {user} in account {account}: {what} is in neither the seed nor the database"
    )]
    Unknown {
        user: UserId,
        account: AccountId,
        what: &'static str,
    },
    #[error("integration key {key}: {source}")]
    Key {
        key: IntegrationKeyId,
        #[source]
        source: AdminError,
    },
    #[error("integration key {key}: account {account} is in neither the seed nor the database")]
    KeyAccountUnknown {
        key: IntegrationKeyId,
        account: AccountId,
    },
    #[error(
        "integration key {0} exists with another account, name, redirect URIs or scopes; \
         the seed does not change an existing integration key"
    )]
    KeyDiffers(IntegrationKeyId),
    #[error("integration key {key}: the RSA key {kid} belongs to another integration key")]
    KidTaken { key: IntegrationKeyId, kid: Uuid },
    #[error("consent of user {user} to integration key {key}: {source}")]
    Consent {
        user: UserId,
        key: IntegrationKeyId,
        #[source]
        source: AdminError,
    },
    #[error(transparent)]
    Admin(#[from] AdminError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

pub fn parse_seed(text: &str) -> Result<SeedFile, SeedError> {
    serde_norway::from_str(text).map_err(|e| SeedError::Parse(e.to_string()))
}

enum Outcome {
    Created,
    Updated,
    Unchanged,
}

impl SeedReport {
    fn add(&mut self, o: Outcome) {
        match o {
            Outcome::Created => self.created += 1,
            Outcome::Updated => self.updated += 1,
            Outcome::Unchanged => self.unchanged += 1,
        }
    }
}

/// An integration key of the seed with its redirect URIs, scopes and RSA
/// keys checked, as the commands check them.
struct PreparedKey<'a> {
    seed: &'a SeedIntegrationKey,
    redirect_uris: Vec<String>,
    allowed_scopes: Vec<String>,
    /// `kid` and SubjectPublicKeyInfo DER.
    rsa_keys: Vec<(Uuid, Vec<u8>)>,
}

fn prepare_key(k: &SeedIntegrationKey) -> Result<PreparedKey<'_>, SeedError> {
    let wrap = |source| SeedError::Key { key: k.id, source };
    let redirect_uris = check_redirect_uris(&k.redirect_uris).map_err(wrap)?;
    let allowed_scopes = key_scopes(&k.scopes).map_err(wrap)?;
    let mut rsa_keys = Vec::with_capacity(k.rsa_keys.len());
    for r in &k.rsa_keys {
        let spki_der =
            signxline_oauth::rsa::parse_public_pem(&r.pem).map_err(|e| wrap(AdminError::Rsa(e)))?;
        rsa_keys.push((r.kid, spki_der));
    }
    Ok(PreparedKey {
        seed: k,
        redirect_uris,
        allowed_scopes,
        rsa_keys,
    })
}

/// Adds an RSA key; a `kid` another key holds is `KidTaken`.
async fn add_seed_rsa_key(
    tx: &mut (dyn Tx + '_),
    key: IntegrationKeyId,
    kid: Uuid,
    spki_der: &[u8],
    now: OffsetDateTime,
) -> Result<(), SeedError> {
    let row = RsaPublicKey {
        kid,
        integration_key_id: key,
        spki_der: spki_der.to_vec(),
        created_at: now,
    };
    match tx.add_rsa_key(&row).await {
        Ok(()) => Ok(()),
        Err(StoreError::Conflict(_)) => Err(SeedError::KidTaken { key, kid }),
        Err(e) => Err(e.into()),
    }
}

/// Applies the seed in one transaction: on any error nothing is written. An
/// existing account keeps its key; an existing user whose seed entry has no
/// password keeps its password. An existing integration key must match its
/// entry (account, name, redirect URIs, scopes): the store has no update for
/// it, and deleting it would delete its secrets and consents. Its RSA keys
/// are added, or replaced under the same `kid`; RSA keys and consent scopes
/// the seed does not name are kept.
pub async fn apply_seed(app: &App, seed: &SeedFile) -> Result<SeedReport, SeedError> {
    let now = OffsetDateTime::now_utc();
    let mut report = SeedReport::default();
    // Every check that needs no database runs before the transaction.
    let keys = seed
        .integration_keys
        .iter()
        .map(prepare_key)
        .collect::<Result<Vec<_>, _>>()?;
    let mut tx = app.store.begin().await?;

    for a in &seed.accounts {
        let outcome = match tx.get_account(a.id).await? {
            None => {
                tx.upsert_account(&Account {
                    id: a.id,
                    name: a.name.clone(),
                    wrapped_key: app.keys.new_account_key().1,
                    settings: serde_json::json!({}),
                    created_at: now,
                })
                .await?;
                Outcome::Created
            }
            Some(existing) if existing.name == a.name => Outcome::Unchanged,
            Some(mut existing) => {
                existing.name = a.name.clone();
                tx.upsert_account(&existing).await?;
                Outcome::Updated
            }
        };
        report.add(outcome);
    }

    for u in &seed.users {
        check_email(&u.email)?;
        let outcome = match tx.get_user(u.id).await? {
            None => {
                tx.upsert_user(&User {
                    id: u.id,
                    email: u.email.clone(),
                    name: u.name.clone(),
                    password_hash: u.password.as_ref().map(hash_password).transpose()?,
                    status: UserStatus::Active,
                    created_at: now,
                })
                .await?;
                Outcome::Created
            }
            Some(mut existing) => {
                let mut changed = false;
                if existing.email != u.email || existing.name != u.name {
                    existing.email = u.email.clone();
                    existing.name = u.name.clone();
                    changed = true;
                }
                if let Some(password) = &u.password {
                    let same = existing
                        .password_hash
                        .as_ref()
                        .is_some_and(|h| verify_password(h, password.expose()));
                    if !same {
                        existing.password_hash = Some(hash_password(password)?);
                        changed = true;
                    }
                }
                if changed {
                    tx.upsert_user(&existing).await?;
                    Outcome::Updated
                } else {
                    Outcome::Unchanged
                }
            }
        };
        report.add(outcome);
    }

    for m in &seed.memberships {
        let unknown = |what| SeedError::Unknown {
            user: m.user,
            account: m.account,
            what,
        };
        if tx.get_user(m.user).await?.is_none() {
            return Err(unknown("the user"));
        }
        if tx.get_account(m.account).await?.is_none() {
            return Err(unknown("the account"));
        }
        let existing = tx
            .memberships_for_user(m.user)
            .await?
            .into_iter()
            .find(|x| x.account_id == m.account);
        let wanted = Membership {
            user_id: m.user,
            account_id: m.account,
            is_default: m.default,
            role: m.role,
        };
        let outcome = match existing {
            Some(x) if x == wanted => Outcome::Unchanged,
            Some(_) => Outcome::Updated,
            None => Outcome::Created,
        };
        if !matches!(outcome, Outcome::Unchanged) {
            tx.upsert_membership(&wanted).await?;
        }
        report.add(outcome);
    }

    for k in &keys {
        let (id, account) = (k.seed.id, k.seed.account);
        if tx.get_account(account).await?.is_none() {
            return Err(SeedError::KeyAccountUnknown { key: id, account });
        }
        let outcome = match tx.get_integration_key(id).await? {
            None => {
                tx.insert_integration_key(&IntegrationKey {
                    id,
                    account_id: account,
                    name: k.seed.name.clone(),
                    redirect_uris: k.redirect_uris.clone(),
                    allowed_scopes: k.allowed_scopes.clone(),
                    created_at: now,
                })
                .await?;
                Outcome::Created
            }
            Some(existing)
                if existing.account_id == account
                    && existing.name == k.seed.name
                    && existing.redirect_uris == k.redirect_uris
                    && existing.allowed_scopes == k.allowed_scopes =>
            {
                Outcome::Unchanged
            }
            Some(_) => return Err(SeedError::KeyDiffers(id)),
        };
        report.add(outcome);

        for (kid, spki_der) in &k.rsa_keys {
            let stored = tx.rsa_keys(id).await?;
            let outcome = match stored.iter().find(|r| r.kid == *kid) {
                Some(r) if r.spki_der == *spki_der => Outcome::Unchanged,
                Some(_) => {
                    tx.remove_rsa_key(id, *kid).await?;
                    add_seed_rsa_key(&mut *tx, id, *kid, spki_der, now).await?;
                    Outcome::Updated
                }
                None => {
                    add_seed_rsa_key(&mut *tx, id, *kid, spki_der, now).await?;
                    Outcome::Created
                }
            };
            report.add(outcome);
        }
    }

    for c in &seed.consents {
        let (changed, existed) = seed_consent(&mut *tx, c.user, c.key, &c.scopes, now)
            .await
            .map_err(|source| SeedError::Consent {
                user: c.user,
                key: c.key,
                source,
            })?;
        report.add(match (changed, existed) {
            (false, _) => Outcome::Unchanged,
            (true, true) => Outcome::Updated,
            (true, false) => Outcome::Created,
        });
    }

    tx.commit().await?;
    Ok(report)
}
