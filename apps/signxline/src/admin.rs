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

pub(crate) async fn suspension(
    app: &App,
    account: AccountId,
    change: Option<(signxline_store::SuspensionLevel, String)>,
) -> Result<(), AdminError> {
    let mut tx = app.store.begin().await?;
    tx.get_account(account)
        .await?
        .ok_or(AdminError::NoAccount(account))?;
    let lock = tx.change_rights(account).await?;
    let at = OffsetDateTime::now_utc();
    let (action, value) = match change {
        Some((level, reason)) => {
            if reason.trim().is_empty() {
                return Err(AdminError::MissingReason);
            }
            let s = signxline_store::Suspension {
                level,
                reason,
                since: at,
            };
            tx.set_suspension(&lock, Some(&s)).await?;
            ("account.suspend", s)
        }
        None => {
            let s = tx
                .suspension(account)
                .await?
                .ok_or(AdminError::NotSuspended)?;
            tx.set_suspension(&lock, None).await?;
            ("account.resume", s)
        }
    };
    let record = signxline_store::AccountChange {
        account_id: account,
        at,
        actor: None,
        client_ip: None,
        action: action.into(),
        details: serde_json::json!({"level":value.level.as_str(),"reason":value.reason}),
    };
    tx.audit_directory(&lock, &[record]).await?;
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

/// RFC 3986 `unreserved`.
fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

/// RFC 3986 `sub-delims`.
fn is_sub_delim(b: u8) -> bool {
    matches!(
        b,
        b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'='
    )
}

/// Whether every `%` in `s` starts a two-hex-digit escape.
fn escapes_valid(s: &[u8]) -> bool {
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%' {
            let ok = s.get(i + 1).is_some_and(u8::is_ascii_hexdigit)
                && s.get(i + 2).is_some_and(u8::is_ascii_hexdigit);
            if !ok {
                return false;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    true
}

/// A redirect URI an integration key may register (RFC 6749 §3.1.2): an
/// absolute `https` URI, or an `http` one whose host is `localhost`,
/// `127.0.0.1` or `[::1]`; no fragment, no user information, nothing
/// RFC 3986 does not allow in a URI. Scheme and host are taken in lower
/// case only, as redirect URIs are compared byte for byte (spec §7.3).
pub fn check_redirect_uri(uri: &str) -> Result<(), AdminError> {
    let refuse = |reason| {
        Err(AdminError::RedirectUri {
            uri: uri.to_owned(),
            reason,
        })
    };
    if uri.contains('#') {
        return refuse("a redirect URI must not have a fragment");
    }
    let (https, rest) = if let Some(rest) = uri.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = uri.strip_prefix("http://") {
        (false, rest)
    } else {
        return refuse("a redirect URI must be absolute and start with https:// or http://");
    };
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    if authority.contains('@') {
        return refuse("a redirect URI must not hold user information");
    }
    let (host, port) = if let Some(after) = authority.strip_prefix('[') {
        let Some(close) = after.find(']') else {
            return refuse("an IPv6 host has no closing bracket");
        };
        let host = &authority[..close + 2];
        let inner = &after[..close];
        let ipv6_byte = |b: u8| b.is_ascii_digit() || matches!(b, b'a'..=b'f' | b':' | b'.');
        if !inner.bytes().all(ipv6_byte) || inner.parse::<std::net::Ipv6Addr>().is_err() {
            return refuse("the IPv6 host is not valid");
        }
        (host, &after[close + 1..])
    } else {
        match authority.find(':') {
            Some(i) => (&authority[..i], &authority[i..]),
            None => (authority, ""),
        }
    };
    if host.is_empty() {
        return refuse("a redirect URI must name a host");
    }
    if !host.starts_with('[')
        && !host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.'))
    {
        return refuse("the host may hold only lower-case letters, digits, '-' and '.'");
    }
    if !host.starts_with('[')
        && host
            .split('.')
            .any(|l| l.is_empty() || l.starts_with('-') || l.ends_with('-'))
    {
        return refuse("each label of the host must be non-empty and not start or end with '-'");
    }
    if !port.is_empty() {
        let valid = port.strip_prefix(':').is_some_and(|digits| {
            !digits.is_empty()
                && digits.len() <= 5
                && digits.bytes().all(|b| b.is_ascii_digit())
                && digits
                    .parse::<u32>()
                    .is_ok_and(|p| (1..=65535).contains(&p))
        });
        if !valid {
            return refuse("the port is not valid");
        }
    }
    if !https && !matches!(host, "localhost" | "127.0.0.1" | "[::1]") {
        return refuse("http is allowed only on localhost, 127.0.0.1 or [::1]; use https");
    }
    let tail = tail.as_bytes();
    let tail_ok = tail.iter().all(|&b| {
        is_unreserved(b) || is_sub_delim(b) || matches!(b, b':' | b'@' | b'/' | b'?' | b'%')
    }) && escapes_valid(tail);
    if !tail_ok {
        return refuse("the path or query holds a character a URI does not allow");
    }
    Ok(())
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
        if is_unreserved(b) {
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
        Link { user, subject } => {
            if !(1..=255).contains(&subject.chars().count()) || subject.contains('\0') {
                return Err(AdminError::Identity(
                    "subject needs 1 to 255 characters without NUL",
                ));
            }
            let issuer = issuer()?.to_owned();
            tx.lock_seed_user(user).await?;
            require_user(&mut *tx, user).await?;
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
        Unlink { user } => {
            let issuer = issuer()?;
            tx.lock_seed_user(user).await?;
            require_user(&mut *tx, user).await?;
            tx.delete_identity(issuer, user).await?;
            tx.revoke_identity_permit(user).await?;
            tx.delete_user_sessions(user).await?;
        }
        Allow { user, all, days } => {
            let until = SystemClock
                .now()
                .checked_add(time::Duration::days(days.into()))
                .ok_or(AdminError::Identity("days out of range"))?;
            let users = match (user, all) {
                (Some(id), false) => vec![id],
                (None, true) => tx.active_identity_users().await?,
                _ => return Err(AdminError::Identity("choose one of --user or --all")),
            };
            let mut count = 0;
            for id in users {
                tx.lock_seed_user(id).await?;
                let record = require_user(&mut *tx, id).await?;
                if record.status != UserStatus::Active || !tx.identities_of(id).await?.is_empty() {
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
