//! `signxline seed FILE`: creates or updates accounts, users and
//! memberships, all in one transaction. Running the same file again changes
//! nothing.

use std::fmt;

use serde::Deserialize;
use signxline_core::{AccountId, Secret, UserId};
use signxline_store::{Account, Membership, Role, StoreError, User, UserStatus};
use time::OffsetDateTime;

use crate::App;
use crate::admin::{AdminError, hash_password, verify_password};

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedFile {
    #[serde(default)]
    pub accounts: Vec<SeedAccount>,
    #[serde(default)]
    pub users: Vec<SeedUser>,
    #[serde(default)]
    pub memberships: Vec<SeedMembership>,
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

/// Applies the seed in one transaction: on any error nothing is written. An
/// existing account keeps its key; an existing user whose seed entry has no
/// password keeps its password.
pub async fn apply_seed(app: &App, seed: &SeedFile) -> Result<SeedReport, SeedError> {
    let now = OffsetDateTime::now_utc();
    let mut report = SeedReport::default();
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

    tx.commit().await?;
    Ok(report)
}
