//! `signxline seed FILE`: creates or updates accounts, users, memberships,
//! integration keys with their RSA public keys, consents, and Connect
//! configurations, all in one transaction. Running the same file again
//! changes nothing. A seed holds no client secret (`integration-key secret
//! add` makes those) and no HMAC key (`POST /connect/secret` does).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;

use serde::Deserialize;
use signxline_api::connect::{MAX_CONFIGS, new_config};
use signxline_core::{AccountId, IntegrationKeyId, Secret, UserId};
use signxline_store::{
    Account, Builtin, ConnectConfigRow, DateSettings, IntegrationKey, Membership, RsaPublicKey,
    StoreError, Tx, User, UserStatus,
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::App;
use crate::admin::{
    AdminError, check_email, check_password, check_redirect_uris, hash_password, key_scopes,
    seed_consent, verify_password,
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
    #[serde(default)]
    pub connect_configs: Vec<SeedConnectConfig>,
}

/// A Connect configuration. The server gives configurations their IDs, so a
/// seed knows one by its account and name. The entry is the whole
/// configuration: a field it leaves out has its default, also on an update.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedConnectConfig {
    pub account: AccountId,
    pub name: String,
    /// It may hold a token, so `Debug` doesn't show it.
    pub url: Secret,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The senders whose envelopes count; all when absent. `users:` with
    /// nothing after it is refused: whoever removed the last ID did not mean
    /// everybody.
    #[serde(default, deserialize_with = "some_users")]
    pub users: Option<Vec<UserId>>,
    pub events: Vec<String>,
    #[serde(default)]
    pub include_data: Vec<String>,
    #[serde(default)]
    pub include_documents: bool,
    #[serde(default)]
    pub include_void_reason: bool,
    #[serde(default)]
    pub include_hmac: bool,
    #[serde(default = "yes")]
    pub requires_acknowledgement: bool,
}

fn yes() -> bool {
    true
}

fn some_users<'de, D>(deserializer: D) -> Result<Option<Vec<UserId>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let users = Option::<Vec<UserId>>::deserialize(deserializer)?;
    if users.as_ref().is_none_or(Vec::is_empty) {
        let what = "`users` names nobody; leave it out for the envelopes of all senders";
        return Err(serde::de::Error::custom(what));
    }
    Ok(users)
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
    #[serde(alias = "dateFormat")]
    pub date_format: Option<String>,
    #[serde(alias = "timeZone")]
    pub time_zone: Option<String>,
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
    pub role: Builtin,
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
    #[error("Connect configuration {name:?} of account {account}: {what}")]
    Connect {
        account: AccountId,
        name: String,
        what: String,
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

/// The configuration of an entry, checked as the API checks one.
fn connect_row(
    c: &SeedConnectConfig,
    now: OffsetDateTime,
    allow_private: bool,
) -> Result<ConnectConfigRow, SeedError> {
    let input = serde_json::json!({
        "configurationType": "custom",
        "name": c.name,
        "urlToPublishTo": c.url.expose(),
        "allowEnvelopePublish": c.enabled,
        "allUsers": c.users.is_none(),
        "userIds": c.users,
        "events": c.events,
        "eventData": { "version": "restv2.1", "includeData": c.include_data },
        "includeDocuments": c.include_documents,
        "includeEnvelopeVoidReason": c.include_void_reason,
        "includeHMAC": c.include_hmac,
        "requiresAcknowledgement": c.requires_acknowledgement,
    });
    new_config(c.account, input, now, allow_private).map_err(|_| {
        connect_error(
            c,
            "the name, the URL, the number of users, events or include_data entries, or \
             the length of one is not valid; the URL must be https and public unless \
             connect.allow_private_targets is on",
        )
    })
}

fn connect_error(c: &SeedConnectConfig, what: &str) -> SeedError {
    SeedError::Connect {
        account: c.account,
        name: c.name.clone(),
        what: what.to_owned(),
    }
}

/// Creates the configuration, or makes the one of its name equal to it.
async fn seed_connect(
    tx: &mut (dyn Tx + '_),
    c: &SeedConnectConfig,
    mut row: ConnectConfigRow,
) -> Result<Outcome, SeedError> {
    if tx.get_account(c.account).await?.is_none() {
        let what = "the account is in neither the seed nor the database";
        return Err(connect_error(c, what));
    }
    // Locked: two seeds at once must not both add it.
    let stored = tx.lock_connect_configs(c.account).await?;
    let mut same_name = stored.into_iter().filter(|s| s.name == row.name);
    let Some(old) = same_name.next() else {
        return match tx.insert_connect_config(&row, MAX_CONFIGS).await? {
            Some(_) => Ok(Outcome::Created),
            None => Err(connect_error(c, "the account has the most it may have")),
        };
    };
    if same_name.next().is_some() {
        return Err(connect_error(c, "the account has several of this name"));
    }
    row.connect_id = old.connect_id;
    let same = |a: &ConnectConfigRow, b: &ConnectConfigRow| {
        a.enabled == b.enabled && a.users == b.users && a.settings == b.settings
    };
    if same(&row, &old) {
        return Ok(Outcome::Unchanged);
    }
    tx.update_connect_config(&row).await?;
    Ok(Outcome::Updated)
}

async fn seed_accounts(tx: &mut dyn Tx, seed: &SeedFile) -> Result<BTreeSet<AccountId>, SeedError> {
    let mut accounts: BTreeSet<_> = seed
        .accounts
        .iter()
        .map(|a| a.id)
        .chain(seed.memberships.iter().map(|m| m.account))
        .chain(seed.integration_keys.iter().map(|k| k.account))
        .chain(seed.connect_configs.iter().map(|c| c.account))
        .collect();
    for user in seed_users(seed) {
        accounts.extend(tx.membership_accounts_any_status(user).await?);
    }
    Ok(accounts)
}

fn seed_users(seed: &SeedFile) -> BTreeSet<UserId> {
    seed.users
        .iter()
        .map(|u| u.id)
        .chain(seed.memberships.iter().map(|m| m.user))
        .collect()
}

#[derive(Default)]
struct Passwords {
    previous: HashMap<UserId, Option<Secret>>,
    replacements: Vec<Option<Secret>>,
}

// Argon2 runs between transactions. Check the old hash again before writing.
async fn prepare_passwords(app: &App, seed: &SeedFile) -> Result<Passwords, SeedError> {
    let mut prepared = Passwords::default();
    if seed.users.iter().all(|u| u.password.is_none()) {
        return Ok(prepared);
    }
    let mut tx = app.store.begin().await?;
    tx.lock_seed().await?;
    for id in seed_accounts(&mut *tx, seed).await? {
        if tx.get_account(id).await?.is_some() {
            tx.change_rights(id).await?;
        }
    }
    for u in &seed.users {
        if u.password.is_some() && !prepared.previous.contains_key(&u.id) {
            prepared
                .previous
                .insert(u.id, tx.get_user(u.id).await?.and_then(|u| u.password_hash));
        }
    }
    tx.rollback().await?;
    let mut effective = prepared.previous.clone();
    for u in &seed.users {
        let Some(password) = &u.password else {
            continue;
        };
        let previous = effective.entry(u.id).or_default();
        let same = previous
            .as_ref()
            .is_some_and(|h| verify_password(h, password.expose()));
        let replacement = if same {
            None
        } else {
            Some(hash_password(password)?)
        };
        if replacement.is_some() {
            previous.clone_from(&replacement);
        }
        prepared.replacements.push(replacement);
    }
    Ok(prepared)
}

/// Applies the seed in one transaction: on any error nothing is written. An
/// existing account keeps its key; an existing user whose seed entry has no
/// password keeps its password. An existing integration key must match its
/// entry (account, name, redirect URIs, scopes): the store has no update for
/// it, and deleting it would delete its secrets and consents. Its RSA keys
/// are added, or replaced under the same `kid`; RSA keys and consent scopes
/// the seed does not name are kept.
pub async fn apply_seed(app: &App, seed: &SeedFile) -> Result<SeedReport, SeedError> {
    let now = signxline_oauth::Clock::now(&signxline_oauth::SystemClock);
    let mut report = SeedReport::default();
    // Every check that needs no database runs before the transaction.
    let keys = seed
        .integration_keys
        .iter()
        .map(prepare_key)
        .collect::<Result<Vec<_>, _>>()?;
    let allow_private = app.config.connect.allow_private_targets;
    let mut names = HashSet::new();
    let mut connect = Vec::with_capacity(seed.connect_configs.len());
    for c in &seed.connect_configs {
        if !names.insert((c.account, c.name.as_str())) {
            return Err(connect_error(c, "the seed has it twice"));
        }
        connect.push((c, connect_row(c, now, allow_private)?));
    }
    let mut retries = 0;
    let (mut tx, accounts, mut created, mut passwords) = 'prepare: loop {
        let prepared = prepare_passwords(app, seed).await?;
        let mut tx = app.store.begin().await?;
        tx.lock_seed().await?;
        let mut accounts = BTreeMap::new();
        let mut created = HashSet::new();
        for id in seed_accounts(&mut *tx, seed).await? {
            if tx.get_account(id).await?.is_none() {
                // Its rights row is created with the account.
                let Some(a) = seed.accounts.iter().find(|a| a.id == id) else {
                    // Someone may create it now, but then it isn't locked here.
                    continue;
                };
                if tx
                    .insert_account(&Account {
                        id,
                        name: a.name.clone(),
                        wrapped_key: app.keys.new_account_key().1,
                        settings: serde_json::json!({}),
                        created_at: now,
                    })
                    .await?
                {
                    created.insert(id);
                }
            }
            accounts.insert(id, tx.change_rights(id).await?);
        }

        for id in seed_users(seed) {
            tx.lock_seed_user(id).await?;
        }
        for (id, previous) in prepared.previous {
            if tx.get_user(id).await?.and_then(|u| u.password_hash) != previous {
                tx.rollback().await?;
                if retries == 3 {
                    return Err(SeedError::Parse("password changed during seed".into()));
                }
                retries += 1;
                continue 'prepare;
            }
        }
        break (tx, accounts, created, prepared.replacements.into_iter());
    };

    for a in &seed.accounts {
        let outcome = if created.remove(&a.id) {
            Outcome::Created
        } else {
            let mut existing = tx
                .get_account(a.id)
                .await?
                .ok_or_else(|| SeedError::Parse("account disappeared".into()))?;
            if existing.name == a.name {
                Outcome::Unchanged
            } else {
                existing.name = a.name.clone();
                tx.upsert_account(&existing).await?;
                Outcome::Updated
            }
        };
        let change = |dates: &mut DateSettings| {
            if let Some(value) = &a.date_format {
                dates.date_format.clone_from(value);
            }
            if let Some(value) = &a.time_zone {
                dates.time_zone.clone_from(value);
            }
        };
        let given = a.date_format.is_some() || a.time_zone.is_some();
        let set = signxline_api::account_settings::set_dates;
        // Without either there is no reason to lock the account.
        let changed = given
            && set(&mut *tx, a.id, change, now).await.map_err(|e| {
                match e.downcast::<StoreError>() {
                    Ok(e) => SeedError::Store(e),
                    Err(e) => SeedError::Parse(e.to_string()),
                }
            })?;
        report.add(match outcome {
            Outcome::Unchanged if changed => Outcome::Updated,
            outcome => outcome,
        });
    }

    // Checked once the memberships are there.
    let mut new_passwords = Vec::new();
    for u in &seed.users {
        check_email(&u.email)?;
        let current = tx.get_user(u.id).await?;
        let mut replacement = None;
        if let Some(password) = &u.password {
            replacement = passwords.next().expect("one per password entry");
            if replacement.is_some() {
                new_passwords.push((u, password));
            }
        }
        let outcome = match current {
            None => {
                tx.upsert_user(&User {
                    id: u.id,
                    email: u.email.clone(),
                    name: u.name.clone(),
                    password_hash: replacement,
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
                if replacement.is_some() {
                    existing.password_hash = replacement;
                    changed = true;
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
        let Some(lock) = accounts.get(&m.account) else {
            return Err(unknown("the account"));
        };
        let members = tx.memberships_any_status(m.user).await?;
        if m.default {
            for other in members
                .iter()
                .filter(|x| x.is_default && x.account_id != m.account)
            {
                if !accounts.contains_key(&other.account_id) {
                    return Err(SeedError::Parse(
                        "default account changed during seed".into(),
                    ));
                }
                tx.set_membership_default(m.user, other.account_id, false)
                    .await?;
            }
        }
        let outcome = match members.iter().find(|x| x.account_id == m.account) {
            Some(x) if x.is_default == m.default => Outcome::Unchanged,
            Some(_) => Outcome::Updated,
            None => {
                tx.upsert_membership(&Membership {
                    user_id: m.user,
                    account_id: m.account,
                    is_default: false,
                    profile: m.role.into(),
                    status: signxline_store::MemberStatus::Active,
                    added_at: Some(now),
                    closed_at: None,
                })
                .await?;
                Outcome::Created
            }
        };
        if matches!(outcome, Outcome::Updated) || matches!(outcome, Outcome::Created) && m.default {
            tx.set_membership_default(m.user, m.account, m.default)
                .await?;
        }
        if matches!(outcome, Outcome::Created) {
            crate::admin::settle_member(&mut *tx, lock, m.user, Some(m.role), now).await?;
        }
        report.add(outcome);
    }
    // A new address may have an invitation in any account of its user.
    for user in seed_users(seed) {
        for account in tx.membership_accounts_any_status(user).await? {
            // One joined only just now went through its own invitation.
            if let Some(lock) = accounts.get(&account) {
                crate::admin::settle_member(&mut *tx, lock, user, None, now).await?;
            }
        }
    }
    for (user, password) in new_passwords {
        check_password(&mut *tx, user.id, &user.email, password).await?;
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
                    disabled: false,
                    members_only: false,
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

    for (c, row) in connect {
        report.add(seed_connect(&mut *tx, c, row).await?);
    }

    tx.commit().await?;
    Ok(report)
}
