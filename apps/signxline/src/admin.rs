//! Accounts, users, passwords, integration keys, consents and TOTP
//! enrolment, for the `account`, `user`, `integration-key` and `consent`
//! commands and the seed.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use signxline_core::oauth::Scope;
use signxline_core::password_rules::BrokenRule;
use signxline_core::{AccountId, IntegrationKeyId, Secret, SecretPurpose, UserId};
use signxline_oauth::{PasswordError, RsaKeyError};
use signxline_store::{
    Account, Builtin, IntegrationKey, Membership, RsaPublicKey, StoreError, Tx, User, UserStatus,
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::App;

pub use signxline_oauth::password::verify_password;

#[derive(thiserror::Error, Debug)]
pub enum AdminError {
    #[error("{0}")]
    Identity(&'static str),
    #[error("{0}")]
    Provider(String),
    #[error("account {0} has no login provider of its own")]
    NoProvider(AccountId),
    #[error("an account with id {0} already exists")]
    AccountExists(AccountId),
    #[error("a user with email {0} already exists")]
    UserExists(String),
    #[error("there is no account with id {0}")]
    NoAccount(AccountId),
    #[error("give a reason")]
    MissingReason,
    #[error("account is not suspended")]
    NotSuspended,
    #[error("there is no user with id {0}")]
    NoUser(UserId),
    #[error("there is no integration key with id {0}")]
    NoIntegrationKey(IntegrationKeyId),
    #[error("integration key {key} has no secret with id {secret}")]
    NoSecret { key: IntegrationKeyId, secret: Uuid },
    #[error("integration key {key} has no RSA key with kid {kid}")]
    NoRsaKey { key: IntegrationKeyId, kid: Uuid },
    #[error(
        "user {0} signs in with a password only. An operator needs a second factor: \
         run `signxline user totp enable` for them first"
    )]
    OperatorWithoutTotp(UserId),
    #[error("user {0} is no operator")]
    NoOperator(UserId),
    #[error("user {0} has no TOTP")]
    NoTotp(UserId),
    #[error("unknown scope {0:?}; the scopes are signature, impersonation and extended")]
    UnknownScope(String),
    #[error("give at least one scope")]
    NoScope,
    #[error("the email address is over {max} bytes, so it could never sign in", max = signxline_oauth::MAX_EMAIL_LEN)]
    EmailTooLong,
    #[error("the password is over {max} bytes, so it could never sign in", max = signxline_oauth::MAX_PASSWORD_LEN)]
    PasswordTooLong,
    /// Names the user, never the password.
    #[error("the password of {user} is refused: {rule}")]
    WeakPassword { user: String, rule: BrokenRule },
    #[error("{0}")]
    PasswordRules(anyhow::Error),
    #[error("integration key {key} does not allow the scope {scope}")]
    ScopeNotAllowed {
        key: IntegrationKeyId,
        scope: &'static str,
    },
    #[error("redirect URI {uri:?} refused: {reason}")]
    RedirectUri { uri: String, reason: &'static str },
    #[error("RSA key: {0}")]
    Rsa(#[from] RsaKeyError),
    #[error(transparent)]
    Hash(#[from] PasswordError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// The rights lock of an account that exists, for the command line's changes.
async fn change_account(
    tx: &mut dyn Tx,
    account: AccountId,
) -> Result<(signxline_store::RightsLock, signxline_api::hosting::By), AdminError> {
    tx.get_account(account)
        .await?
        .ok_or(AdminError::NoAccount(account))?;
    let lock = tx.change_rights(account).await?;
    // The wait for the lock can be long.
    let by = signxline_api::hosting::By {
        at: OffsetDateTime::now_utc(),
        actor: None,
        client_ip: None,
    };
    Ok((lock, by))
}

pub(crate) async fn suspension(
    app: &App,
    account: AccountId,
    change: Option<(signxline_store::SuspensionLevel, String)>,
) -> Result<(), AdminError> {
    use signxline_api::hosting::{resume, suspend};
    let mut tx = app.store.begin().await?;
    let (lock, by) = change_account(&mut *tx, account).await?;
    match change {
        Some((_, reason)) if reason.trim().is_empty() => return Err(AdminError::MissingReason),
        Some((level, reason)) => suspend(&mut *tx, &lock, &by, level, reason).await?,
        None if !resume(&mut *tx, &lock, &by).await? => return Err(AdminError::NotSuspended),
        None => {}
    }
    Ok(tx.commit().await?)
}

pub(crate) async fn set_limits(
    app: &App,
    account: AccountId,
    changes: &std::collections::BTreeMap<String, signxline_api::hosting::Limit>,
) -> Result<(), AdminError> {
    let mut tx = app.store.begin().await?;
    let (lock, by) = change_account(&mut *tx, account).await?;
    signxline_api::hosting::set_limits(&mut *tx, &lock, &by, changes).await?;
    Ok(tx.commit().await?)
}

/// Sets, shows or removes an account's own login provider (#148).
pub(crate) async fn account_provider(
    app: &App,
    command: crate::cli::ProviderCommand,
) -> Result<String, AdminError> {
    use crate::cli::ProviderCommand::*;
    use signxline_api::hosting::{remove_provider, set_provider};
    use signxline_oauth::oidc::{callback_url, check_account_provider};
    let mut tx = app.store.begin().await?;
    match command {
        Show { account } => {
            let p = tx
                .account_provider(account)
                .await?
                .ok_or(AdminError::NoProvider(account))?;
            let mut out = String::new();
            let sent = if p.secret_in_body { "post" } else { "basic" };
            for (name, value) in [
                ("name", p.name.as_str()),
                ("issuer", &p.issuer),
                ("client ID", &p.client_id),
                ("client auth", sent),
                ("domains", &p.domains.join(" ")),
                ("required", if p.required { "yes" } else { "no" }),
            ] {
                writeln!(out, "{name}: {value}").unwrap();
            }
            if let Some(url) = &app.config.oauth_url {
                writeln!(out, "callback address: {}", callback_url(url, account)).unwrap();
            }
            Ok(out)
        }
        Remove { account } => {
            let (lock, by) = change_account(&mut *tx, account).await?;
            if !remove_provider(&mut *tx, &lock, &by).await? {
                return Err(AdminError::NoProvider(account));
            }
            tx.commit().await?;
            Ok(String::new())
        }
        Set {
            account,
            name,
            issuer,
            client_id,
            client_secret_stdin: _,
            client_auth,
            domain,
            required,
            secret,
        } => {
            if crate::config::account_providers(&app.config).is_none() {
                return Err(AdminError::Identity(
                    "set oauth_url, with a host of hosts.oauth, first",
                ));
            }
            let dev = app.config.server.mode == crate::config::Mode::Dev;
            let domains = check_account_provider(&name, &issuer, &client_id, &domain, dev)
                .map_err(AdminError::Provider)?;
            let (lock, by) = change_account(&mut *tx, account).await?;
            let client_secret = match secret {
                Some(secret) => app.keys.seal_secret(
                    SecretPurpose::LoginProvider,
                    &account.to_string(),
                    secret.expose().as_bytes(),
                ),
                // Never to another provider than it was given for.
                None => tx
                    .account_provider(account)
                    .await?
                    .filter(|old| old.issuer == issuer && old.client_id == client_id)
                    .map(|old| old.client_secret)
                    .ok_or(AdminError::Identity(
                        "give the client secret with --client-secret-stdin",
                    ))?,
            };
            let provider = signxline_store::AccountProvider {
                account,
                name: name.trim().into(),
                issuer,
                client_id,
                client_secret,
                secret_in_body: client_auth == "post",
                required,
                domains,
                revision: Uuid::new_v4(),
            };
            if set_provider(&mut *tx, &lock, &by, &provider)
                .await?
                .is_err()
            {
                return Err(AdminError::Identity(
                    "another account's login provider has one of these domains",
                ));
            }
            tx.commit().await?;
            let url = app.config.oauth_url.as_ref().expect("checked above");
            Ok(format!(
                "Callback address at the provider: {}\n",
                callback_url(url, account)
            ))
        }
    }
}

/// Lets a user open the operator's page (#150), or ends that.
pub(crate) async fn set_operator(app: &App, user: UserId, on: bool) -> Result<(), AdminError> {
    let mut tx = app.store.begin().await?;
    let found = tx.get_user(user).await?.ok_or(AdminError::NoUser(user))?;
    if on && found.password_hash.is_some() && tx.get_totp(user).await?.is_none() {
        return Err(AdminError::OperatorWithoutTotp(user));
    }
    if on && tx.provider_of(&found.email).await?.is_some() {
        return Err(AdminError::Identity(
            "the user's address belongs to an account's login provider; an operator needs another address",
        ));
    }
    let since = on.then(OffsetDateTime::now_utc);
    if !tx.set_operator(user, since).await? && !on {
        return Err(AdminError::NoOperator(user));
    }
    Ok(tx.commit().await?)
}

/// Refuses an email address `POST /oauth/login` would treat as a wrong one.
pub fn check_email(email: &str) -> Result<(), AdminError> {
    if email.len() > signxline_oauth::MAX_EMAIL_LEN {
        return Err(AdminError::EmailTooLong);
    }
    Ok(())
}

/// Hashes a password with argon2id into a PHC string, as
/// [`signxline_oauth::password::hash_password`] does. A password
/// `POST /oauth/login` would treat as a wrong one is refused.
pub fn hash_password(password: &Secret) -> Result<Secret, AdminError> {
    // `POST /oauth/login` treats a longer password as a wrong one.
    if password.expose().len() > signxline_oauth::MAX_PASSWORD_LEN {
        return Err(AdminError::PasswordTooLong);
    }
    Ok(signxline_oauth::password::hash_password(password)?)
}

/// Checks a new password of `user` against the rules of every account that they
/// belong to in `tx`. For after the command's memberships.
pub(crate) async fn check_password(
    tx: &mut dyn Tx,
    user: UserId,
    email: &str,
    password: &Secret,
) -> Result<(), AdminError> {
    let rules = signxline_api::password_rules::password_rules(tx, user).await;
    for rules in rules.map_err(AdminError::PasswordRules)? {
        rules
            .check(password)
            .map_err(|rule| AdminError::WeakPassword {
                user: email.to_owned(),
                rule,
            })?;
    }
    Ok(())
}

/// A new account with a fresh account key. Returns its ID.
pub async fn create_account(
    app: &App,
    name: &str,
    id: Option<AccountId>,
) -> Result<AccountId, AdminError> {
    let id = id.unwrap_or_else(AccountId::new);
    let mut tx = app.store.begin().await?;
    if !tx
        .insert_account(&Account::new(
            id,
            name,
            &app.keys,
            OffsetDateTime::now_utc(),
        ))
        .await?
    {
        return Err(AdminError::AccountExists(id));
    }
    tx.commit().await?;
    Ok(id)
}

/// Finishes a membership that the operator made or named again: an open
/// invitation to it ends, and the account's audit log tells what changed.
/// `added` is the profile of a new membership.
pub(crate) async fn settle_member(
    tx: &mut dyn signxline_store::Tx,
    lock: &signxline_store::RightsLock,
    user: UserId,
    added: Option<Builtin>,
    at: OffsetDateTime,
) -> Result<(), StoreError> {
    let (invitation, old) = match tx.settle_invitation(lock, user).await? {
        Some((id, closed)) => (
            Some(id),
            Some(if closed { "Closed" } else { "ActivationSent" }),
        ),
        None if added.is_none() => return Ok(()),
        None => (None, None),
    };
    let (action, new) = match added {
        Some(p) => (
            "user.add",
            serde_json::json!({"status": "Active", "profile": p.as_str()}),
        ),
        None => ("user.invitation_end", serde_json::json!({"userId": user})),
    };
    let change = signxline_store::AccountChange {
        account_id: lock.account(),
        at,
        actor: None,
        client_ip: None,
        action: action.into(),
        details: serde_json::json!({
            "userId": user, "invitationId": invitation, "old": old, "new": new,
        }),
    };
    tx.audit_directory(lock, &[change]).await
}

/// A new active user, with an optional password and an optional membership,
/// which becomes the user's default. Returns the user's ID.
pub async fn create_user_with_password(
    app: &App,
    email: &str,
    name: &str,
    password: Option<Secret>,
    membership: Option<(AccountId, Builtin)>,
) -> Result<UserId, AdminError> {
    check_email(email)?;
    let password_hash = password.as_ref().map(hash_password).transpose()?;
    let mut tx = app.store.begin().await?;
    let mut added = None;
    if let Some((account, role)) = membership {
        if tx.get_account(account).await?.is_none() {
            return Err(AdminError::NoAccount(account));
        }
        added = Some((tx.change_rights(account).await?, role));
    }
    if tx.find_user_by_email(email).await?.is_some() {
        return Err(AdminError::UserExists(email.to_owned()));
    }
    let now = signxline_oauth::Clock::now(&signxline_oauth::SystemClock);
    let id = UserId::new();
    tx.upsert_user(&User {
        id,
        email: email.to_owned(),
        name: name.to_owned(),
        password_hash,
        status: UserStatus::Active,
        created_at: now,
    })
    .await?;
    if let Some((account, role)) = membership {
        tx.upsert_membership(&Membership {
            user_id: id,
            account_id: account,
            is_default: true,
            profile: role.into(),
            status: signxline_store::MemberStatus::Active,
            added_at: Some(now),
            closed_at: None,
        })
        .await?;
    }
    if let Some(password) = &password {
        check_password(&mut *tx, id, email, password).await?;
    }
    if let Some((lock, role)) = added {
        settle_member(&mut *tx, &lock, id, Some(role), now).await?;
    }
    tx.commit().await?;
    Ok(id)
}

// ------------------------------------------------------------ scopes

/// The scopes signxline recognises, in their stored order.
const SCOPES: [Scope; 3] = [Scope::Signature, Scope::Impersonation, Scope::Extended];

/// What a key allows when no scope is given: the scopes the SDKs request
/// (D-0008).
pub const DEFAULT_KEY_SCOPES: [Scope; 2] = [Scope::Signature, Scope::Impersonation];

/// The recognised scope named exactly `name`.
fn parse_scope(name: &str) -> Result<Scope, AdminError> {
    SCOPES
        .into_iter()
        .find(|s| s.as_str() == name)
        .ok_or_else(|| AdminError::UnknownScope(name.to_owned()))
}

/// Parses scope names; duplicates collapse. Any name that is not one of the
/// three recognised scopes is refused.
pub fn parse_scope_names(names: &[String]) -> Result<BTreeSet<Scope>, AdminError> {
    names.iter().map(|n| parse_scope(n)).collect()
}

/// The scopes an integration key allows, as stored: `names` parsed, or
/// [`DEFAULT_KEY_SCOPES`] when `names` is empty, in a fixed order.
pub fn key_scopes(names: &[String]) -> Result<Vec<String>, AdminError> {
    let scopes = if names.is_empty() {
        DEFAULT_KEY_SCOPES.into_iter().collect()
    } else {
        parse_scope_names(names)?
    };
    Ok(scopes.into_iter().map(|s| s.as_str().to_owned()).collect())
}

/// The scopes of a consent: at least one, each one the key allows.
fn consent_scopes(key: &IntegrationKey, names: &[String]) -> Result<BTreeSet<String>, AdminError> {
    let scopes = parse_scope_names(names)?;
    if scopes.is_empty() {
        return Err(AdminError::NoScope);
    }
    let mut out = BTreeSet::new();
    for scope in scopes {
        if !key.allowed_scopes.iter().any(|a| a == scope.as_str()) {
            return Err(AdminError::ScopeNotAllowed {
                key: key.id,
                scope: scope.as_str(),
            });
        }
        out.insert(scope.as_str().to_owned());
    }
    Ok(out)
}

// ----------------------------------------------------- redirect URIs

/// The checked redirect URIs of a key, duplicates removed, order kept.
pub fn check_redirect_uris(uris: &[String]) -> Result<Vec<String>, AdminError> {
    let mut out: Vec<String> = Vec::with_capacity(uris.len());
    for uri in uris {
        check_redirect_uri(uri)?;
        if !out.contains(uri) {
            out.push(uri.clone());
        }
    }
    Ok(out)
}

/// [`signxline_oauth::redirect::check`], with the URI in the error.
pub fn check_redirect_uri(uri: &str) -> Result<(), AdminError> {
    signxline_oauth::redirect::check(uri).map_err(|reason| AdminError::RedirectUri {
        uri: uri.to_owned(),
        reason,
    })
}

// --------------------------------------------------- integration keys

/// Fails with `NoIntegrationKey` unless the key exists.
async fn require_key(
    tx: &mut (dyn Tx + '_),
    id: IntegrationKeyId,
) -> Result<IntegrationKey, AdminError> {
    tx.get_integration_key(id)
        .await?
        .ok_or(AdminError::NoIntegrationKey(id))
}

/// Fails with `NoUser` unless the user exists.
async fn require_user(tx: &mut (dyn Tx + '_), id: UserId) -> Result<User, AdminError> {
    tx.get_user(id).await?.ok_or(AdminError::NoUser(id))
}

/// A new integration key of `account`. Without scopes it allows
/// [`DEFAULT_KEY_SCOPES`]. Returns its ID, the OAuth `client_id`.
pub async fn create_integration_key(
    app: &App,
    account: AccountId,
    name: &str,
    redirect_uris: &[String],
    scopes: &[String],
) -> Result<IntegrationKeyId, AdminError> {
    let redirect_uris = check_redirect_uris(redirect_uris)?;
    let allowed_scopes = key_scopes(scopes)?;
    let id = IntegrationKeyId::new();
    let mut tx = app.store.begin().await?;
    if tx.get_account(account).await?.is_none() {
        return Err(AdminError::NoAccount(account));
    }
    tx.insert_integration_key(&IntegrationKey {
        id,
        account_id: account,
        name: name.to_owned(),
        redirect_uris,
        allowed_scopes,
        created_at: OffsetDateTime::now_utc(),
        disabled: false,
        members_only: false,
    })
    .await?;
    tx.commit().await?;
    Ok(id)
}

/// A new client secret of `key`: its ID, and the secret itself, which is
/// shown once and stored only as its SHA-256.
pub async fn add_client_secret(
    app: &App,
    key: IntegrationKeyId,
) -> Result<(Uuid, Secret), AdminError> {
    let secret = signxline_oauth::random::token();
    let id = Uuid::new_v4();
    let mut tx = app.store.begin().await?;
    require_key(&mut *tx, key).await?;
    tx.add_client_secret(
        key,
        id,
        signxline_oauth::random::hash(secret.expose()),
        OffsetDateTime::now_utc(),
    )
    .await?;
    tx.commit().await?;
    Ok((id, secret))
}

/// Refuses the key everywhere and ends what was opened through it, or lets it
/// in again.
pub async fn set_key_disabled(
    app: &App,
    key: IntegrationKeyId,
    disabled: bool,
) -> Result<(), AdminError> {
    let mut tx = app.store.begin().await?;
    if !tx.set_integration_key_disabled(key, disabled).await? {
        return Err(AdminError::NoIntegrationKey(key));
    }
    tx.commit().await?;
    Ok(())
}

/// Removes the client secret `secret` of `key`.
pub async fn remove_client_secret(
    app: &App,
    key: IntegrationKeyId,
    secret: Uuid,
) -> Result<(), AdminError> {
    let mut tx = app.store.begin().await?;
    require_key(&mut *tx, key).await?;
    if !tx.remove_client_secret(key, secret).await? {
        return Err(AdminError::NoSecret { key, secret });
    }
    tx.commit().await?;
    Ok(())
}

/// Adds the RSA public key in `pem` to `key` under a new `kid`, which it
/// returns.
pub async fn add_rsa_key(app: &App, key: IntegrationKeyId, pem: &str) -> Result<Uuid, AdminError> {
    let spki_der = signxline_oauth::rsa::parse_public_pem(pem)?;
    let kid = Uuid::new_v4();
    let mut tx = app.store.begin().await?;
    require_key(&mut *tx, key).await?;
    tx.add_rsa_key(&RsaPublicKey {
        kid,
        integration_key_id: key,
        spki_der,
        created_at: OffsetDateTime::now_utc(),
    })
    .await?;
    tx.commit().await?;
    Ok(kid)
}

/// Removes the RSA key `kid` of `key`.
pub async fn remove_rsa_key(app: &App, key: IntegrationKeyId, kid: Uuid) -> Result<(), AdminError> {
    let mut tx = app.store.begin().await?;
    require_key(&mut *tx, key).await?;
    if !tx.remove_rsa_key(key, kid).await? {
        return Err(AdminError::NoRsaKey { key, kid });
    }
    tx.commit().await?;
    Ok(())
}

// ------------------------------------------------------------- consent

/// Widens `user`'s consent for `key` by `scopes`; it never narrows it. Each
/// scope must be one the key allows.
pub async fn grant_consent(
    app: &App,
    user: UserId,
    key: IntegrationKeyId,
    scopes: &[String],
) -> Result<(), AdminError> {
    let mut tx = app.store.begin().await?;
    require_user(&mut *tx, user).await?;
    let found = require_key(&mut *tx, key).await?;
    let scopes = consent_scopes(&found, scopes)?;
    tx.widen_consent(user, key, &scopes, OffsetDateTime::now_utc())
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Widens a consent inside the seed's transaction. Returns whether it
/// changed anything, and whether a consent existed before.
pub(crate) async fn seed_consent(
    tx: &mut (dyn Tx + '_),
    user: UserId,
    key: IntegrationKeyId,
    scopes: &[String],
    now: OffsetDateTime,
) -> Result<(bool, bool), AdminError> {
    require_user(tx, user).await?;
    let found = require_key(tx, key).await?;
    let wanted = consent_scopes(&found, scopes)?;
    let existing = tx.get_consent(user, key).await?;
    let existed = existing.is_some();
    if existing.is_some_and(|c| wanted.is_subset(&c.scopes)) {
        return Ok((false, existed));
    }
    tx.widen_consent(user, key, &wanted, now).await?;
    Ok((true, existed))
}

// ---------------------------------------------------------------- TOTP

/// The length of a new TOTP secret: 160 bits, the HMAC-SHA1 output size
/// (RFC 4226 §4, R6 recommends it).
const TOTP_SECRET_LEN: usize = 20;

/// The issuer named in the `otpauth://` URI.
const TOTP_ISSUER: &str = "signxline";

/// Percent-encodes everything but RFC 3986 `unreserved`.
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            // Writing to a String cannot fail.
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Turns TOTP on for `user` with a newly generated secret, sealed under the
/// master key for that user, and ends all of the user's login sessions, in
/// one transaction. Returns the `otpauth://` URI to show once; it holds the
/// secret, so the caller prints it and keeps it nowhere else.
pub async fn enable_totp(app: &App, user: UserId) -> Result<Secret, AdminError> {
    // A newly generated secret only, from the operating system's generator.
    let random: [u8; TOTP_SECRET_LEN] = signxline_oauth::random::bytes();
    let secret = &random[..];
    let owner = user.to_string();
    let sealed = app.keys.seal_secret(SecretPurpose::Totp, &owner, secret);

    let mut tx = app.store.begin().await?;
    let found = require_user(&mut *tx, user).await?;
    if !tx.set_totp_secret(user, Some(&sealed)).await? {
        return Err(AdminError::NoUser(user));
    }
    tx.delete_user_sessions(user).await?;
    tx.commit().await?;

    Ok(Secret(format!(
        "otpauth://totp/{TOTP_ISSUER}:{}?secret={}&issuer={TOTP_ISSUER}&algorithm=SHA1&digits=6&period=30",
        percent_encode(&found.email),
        signxline_core::totp::base32_encode(secret),
    )))
}

/// Turns TOTP off for `user` and ends all of the user's login sessions, in
/// one transaction. Fails with `NoTotp` if TOTP was off.
pub async fn disable_totp(app: &App, user: UserId) -> Result<(), AdminError> {
    let mut tx = app.store.begin().await?;
    require_user(&mut *tx, user).await?;
    if tx.get_totp(user).await?.is_none() {
        return Err(AdminError::NoTotp(user));
    }
    if !tx.set_totp_secret(user, None).await? {
        return Err(AdminError::NoUser(user));
    }
    tx.delete_user_sessions(user).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn identity(
    app: &App,
    command: crate::cli::IdentityCommand,
) -> Result<String, AdminError> {
    use crate::cli::IdentityCommand::*;
    use signxline_oauth::{Clock, SystemClock};
    let issuer = || {
        let config = app
            .config
            .oidc
            .as_ref()
            .ok_or(AdminError::Identity("oidc.issuer is required"))?;
        config
            .check_issuer(app.config.server.mode == crate::config::Mode::Dev)
            .map_err(|_| AdminError::Identity("invalid oidc.issuer"))?;
        Ok::<_, AdminError>(config.issuer.as_str())
    };
    let mut tx = app.store.begin().await?;
    let mut output = String::new();
    // With --account it is about that account's provider.
    let own = match &command {
        List { .. } => None,
        Link { account, .. } | Unlink { account, .. } | Allow { account, .. } => *account,
    };
    let own = match own {
        Some(account) => Some(
            tx.account_provider(account)
                .await?
                .ok_or(AdminError::NoProvider(account))?,
        ),
        None => None,
    };
    let issuer = || match &own {
        Some(p) => Ok(p.issuer.as_str()),
        None => issuer(),
    };
    let ours = |email: &str| {
        own.as_ref()
            .is_none_or(|p| p.domains.contains(&signxline_store::email_domain(email)))
    };
    const OUTSIDE: AdminError =
        AdminError::Identity("the user's address is in none of the provider's domains");
    match command {
        List { user } => {
            require_user(&mut *tx, user).await?;
            for link in tx.identities_of(user).await? {
                writeln!(
                    output,
                    "{:?} {:?} {}",
                    link.issuer, link.subject, link.linked_at
                )
                .unwrap();
            }
        }
        Link { user, subject, .. } => {
            if !(1..=255).contains(&subject.chars().count()) || subject.contains('\0') {
                return Err(AdminError::Identity(
                    "subject needs 1 to 255 characters without NUL",
                ));
            }
            let issuer = issuer()?.to_owned();
            tx.lock_seed_user(user).await?;
            if !ours(&require_user(&mut *tx, user).await?.email) {
                return Err(OUTSIDE);
            }
            if !tx
                .insert_identity(&signxline_store::Identity {
                    issuer,
                    subject,
                    user_id: user,
                    linked_at: SystemClock.now(),
                })
                .await?
            {
                return Err(AdminError::Identity(
                    "subject or user already linked at this issuer",
                ));
            }
            tx.revoke_identity_permit(user).await?;
        }
        Unlink { user, .. } => {
            let issuer = issuer()?;
            tx.lock_seed_user(user).await?;
            require_user(&mut *tx, user).await?;
            tx.delete_identity(issuer, user).await?;
            tx.revoke_identity_permit(user).await?;
            tx.delete_user_sessions(user).await?;
        }
        Allow {
            user, all, days, ..
        } => {
            let until = SystemClock
                .now()
                .checked_add(time::Duration::days(days.into()))
                .ok_or(AdminError::Identity("days out of range"))?;
            let users = match (user, all) {
                (Some(id), false) => vec![id],
                (None, true) => match &own {
                    Some(p) => tx.provider_users(p.account).await?,
                    None => tx.active_identity_users().await?,
                },
                _ => return Err(AdminError::Identity("choose one of --user or --all")),
            };
            let mut count = 0;
            for id in users {
                tx.lock_seed_user(id).await?;
                let record = require_user(&mut *tx, id).await?;
                if !ours(&record.email) {
                    return Err(OUTSIDE);
                }
                let links = tx.identities_of(id).await?;
                let linked = match &own {
                    Some(p) => links.iter().any(|link| link.issuer == p.issuer),
                    None => !links.is_empty(),
                };
                if record.status != UserStatus::Active || linked {
                    if all {
                        continue;
                    }
                    return Err(AdminError::Identity(
                        "requires an active user without an identity",
                    ));
                }
                tx.permit_identity(id, until).await?;
                count += 1;
            }
            writeln!(output, "Users allowed: {count}").unwrap();
        }
    }
    tx.commit().await?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encode_keeps_unreserved_only() {
        assert_eq!(percent_encode("a.b-c_d~e"), "a.b-c_d~e");
        assert_eq!(
            percent_encode("x+y@ex ample.test"),
            "x%2By%40ex%20ample.test"
        );
        assert_eq!(percent_encode("é"), "%C3%A9");
    }
}
