//! Which key a file is sealed with (spec §6.2): the operator's, or one per account that an
//! authority of this server certifies, stored under the master key. Each authority has a
//! revocation list, which [`Keys::make_list`] alone makes.

use std::fmt;
use std::sync::Arc;

use der::Decode;
use signxline_core::{AccountId, KeyRing, SealAuthorityId, SealKeyId, SecretPurpose};
use signxline_oauth::Clock;
use signxline_store::{SealAuthority, SealKey, Store, StoreError, Tx};
use time::{Duration, OffsetDateTime};
use x509_cert::Certificate;
use zeroize::Zeroizing;

use crate::authority::{self, Issuer, MakeError, YEAR};
use crate::identity::shown;
use crate::operator::OperatorError;
use crate::{PrivateKey, SealError, SealIdentity, Sealer, Tsa, crl};

/// Lists start this long before now, so that clocks may differ by as much.
const LIST_AGE: Duration = Duration::minutes(5);

/// When a list is renewed.
const LIST_RENEWAL: Duration = Duration::days(7);

/// A seal certificate with less than this left is replaced.
const SEAL_RENEWAL: Duration = YEAR;

/// An authority with less than this left is replaced.
const AUTHORITY_RENEWAL: Duration = Duration::days(5 * 365);

/// How long before its end an operator's certificate is warned about.
const OPERATOR_WARNING: Duration = Duration::days(60);

/// The gauge that is 1 while a list can't be made or a stored time is ahead of the clock.
pub const CRL_RENEWAL_FAILED: &str = "signxline_crl_renewal_failed";

/// A stored time is ahead of this server's clock, so one of the clocks is or was wrong.
#[derive(thiserror::Error, Clone, Copy, Debug, PartialEq, Eq)]
#[error(
    "this server's clock says {}, but the seal authority has a certificate or revocation list \
     dated {}; if the clock is right now, run \"signxline keys reset-crl\"",
    shown(*.ours),
    shown(*.stored)
)]
pub struct WrongClock {
    pub ours: OffsetDateTime,
    pub stored: OffsetDateTime,
}

/// Why there is no key to seal with, or no list. None of these shows anything of a key.
#[derive(thiserror::Error, Debug)]
pub enum KeysError {
    #[error(transparent)]
    WrongClock(#[from] WrongClock),
    #[error("the operator's seal certificate: {0}")]
    Operator(#[from] OperatorError),
    #[error("there is no account {0}")]
    NoAccount(AccountId),
    #[error("no such seal key for this account")]
    NoKey,
    #[error("the stored seal key or authority {0} can't be opened, or doesn't fit its row")]
    Damaged(uuid::Uuid),
    #[error(transparent)]
    Make(#[from] MakeError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl SealIdentity {
    /// A throwaway identity for a send trial. Neither key leaves memory.
    pub fn trial(now: OffsetDateTime) -> Result<Self, KeysError> {
        let id = SealAuthorityId::new();
        let ca = authority::new_authority(id, now)?;
        let issuer = Issuer::new(&ca.certificate, ca.key.as_bytes(), ca.not_after)
            .ok_or(KeysError::Damaged(id.0))?;
        let made = authority::new_seal(&issuer, AccountId::new(), None, now)?;
        Ok(Self {
            id: None,
            key: PrivateKey::from_pkcs8_der(made.key.as_bytes())
                .map_err(|_| KeysError::Damaged(id.0))?,
            chain: vec![made.certificate, ca.certificate],
            not_before: made.not_before,
            not_after: made.not_after,
        })
    }

    pub fn sealer(&self, tsa: Option<Tsa>) -> Result<Sealer, SealError> {
        Sealer::new(self.key.clone(), self.chain.clone(), tsa)
    }
}

/// What [`Keys::rotate`] did.
#[derive(Debug)]
pub struct Rotation {
    /// The key that was in use, or that was named to be revoked. If a revocation was asked for
    /// and `revoked` is `None`, it was revoked before.
    pub old: Option<SealKeyId>,
    /// The serial number of the certificate that was revoked.
    pub revoked: Option<Vec<u8>>,
    /// Set if the list with the revocation is dated ahead of the clock.
    pub clock: Option<WrongClock>,
    /// The replacement, if requested. A failed replacement leaves the revocation in force.
    pub new: Result<Option<SealKeyId>, KeysError>,
}

/// What [`Keys::reset_lists`] did with an authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reset {
    /// It has a new list with this number.
    List(u64),
    /// It starts in the future, so it is out of use and has no list.
    NotStarted,
}

/// Why a list is made.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reason {
    Certificate,
    Renewal,
    Revocation,
    Reset,
}

/// The seal keys of one server.
pub struct Keys {
    store: Arc<dyn Store>,
    ring: KeyRing,
    clock: Arc<dyn Clock>,
    public_url: Option<String>,
    operator: Option<SealIdentity>,
}

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keys")
            .field("public_url", &self.public_url)
            .field("operator", &self.operator)
            .finish_non_exhaustive()
    }
}

impl Keys {
    /// `public_url` is the address, without a final `/`, below which `/seal/…` is served; it
    /// goes into new certificates. With `operator` all accounts use that certificate.
    pub fn new(
        store: Arc<dyn Store>,
        ring: KeyRing,
        clock: Arc<dyn Clock>,
        public_url: Option<String>,
        operator: Option<SealIdentity>,
    ) -> Keys {
        Keys {
            store,
            ring,
            clock,
            public_url,
            operator,
        }
    }

    /// The clock's time in whole seconds, as certificates and lists hold it.
    fn now(&self) -> OffsetDateTime {
        let now = self.clock.now().to_offset(time::UtcOffset::UTC);
        now.replace_nanosecond(0).unwrap_or(now)
    }

    /// The key that the account's files are sealed with now. Makes the authority and the key
    /// when they are missing or due.
    pub async fn current(&self, account: AccountId) -> Result<SealIdentity, KeysError> {
        if let Some(operator) = &self.operator {
            operator.check_validity(self.now())?;
            return Ok(operator.clone());
        }
        let result = self.current_stored(account).await;
        if let Err(KeysError::WrongClock(_)) = &result {
            metrics::gauge!(CRL_RENEWAL_FAILED).set(1.0);
        }
        result
    }

    async fn current_stored(&self, account: AccountId) -> Result<SealIdentity, KeysError> {
        loop {
            let now = self.now();
            let mut tx = self.store.begin().await?;
            let key = tx.seal_key_current(account).await?;
            if let Some(key) = &key {
                if key.not_before > now {
                    return Err(ahead(now, key.not_before).into());
                }
                if key.not_after - now >= SEAL_RENEWAL {
                    let authorities = tx.seal_authorities().await?;
                    tx.rollback().await?;
                    let authority = authorities.iter().find(|a| a.id == key.authority);
                    return self.open(key, authority.ok_or(KeysError::Damaged(key.id.0))?);
                }
            }
            // If another server was faster, its key is there on the next round.
            if self
                .issue(&mut *tx, account, key.as_ref(), now)
                .await?
                .is_some()
            {
                tx.commit().await?;
            }
        }
    }

    /// Whether files sealed with `identity` may be handed out: it is not revoked, and valid
    /// now. A key that was only replaced may finish its job.
    pub async fn still_good(
        &self,
        tx: &mut dyn Tx,
        identity: &SealIdentity,
    ) -> Result<bool, KeysError> {
        if identity.check_validity(self.now()).is_err() {
            return Ok(false);
        }
        let Some(id) = identity.id else {
            return Ok(true);
        };
        let key = tx.lock_seal_key(id).await?;
        Ok(key.is_some_and(|key| key.revoked_at.is_none()))
    }

    /// Makes a new key for the account. With `revoke` the present one is revoked first, in a
    /// transaction of its own, which no wrong clock stops.
    pub async fn rotate(&self, account: AccountId, revoke: bool) -> Result<Rotation, KeysError> {
        self.rotate_key(account, revoke, None, true).await
    }

    /// Revoke a specific internal key. Operator installations need no replacement.
    pub async fn revoke_key(
        &self,
        account: AccountId,
        id: SealKeyId,
        replace: bool,
    ) -> Result<Rotation, KeysError> {
        self.rotate_key(account, true, Some(id), replace).await
    }

    async fn rotate_key(
        &self,
        account: AccountId,
        revoke: bool,
        target: Option<SealKeyId>,
        replace: bool,
    ) -> Result<Rotation, KeysError> {
        let (mut old, mut revoked, mut clock) = (None, None, None);
        let mut tx = self.store.begin().await?;
        if tx.get_account(account).await?.is_none() {
            return Err(KeysError::NoAccount(account));
        }
        let selected = match target {
            Some(id) => Some(
                tx.seal_key(id)
                    .await?
                    .filter(|k| k.account == account)
                    .ok_or(KeysError::NoKey)?,
            ),
            None if revoke => tx.seal_key_current(account).await?,
            None => None,
        };
        let needs_key = replace && selected.as_ref().is_none_or(|k| k.replaced_at.is_none());
        if let Some(key) = selected {
            old = Some(key.id);
            let now = self.now();
            let authority = self.lock(&mut *tx, key.authority).await?;
            // Also right if the key was replaced while this waited for the lock.
            if !tx.revoke_seal_key(key.id, now).await? {
                return Ok(Rotation {
                    old,
                    revoked: None,
                    clock: None,
                    new: Ok(None),
                });
            }
            clock = self
                .make_list(&mut *tx, &authority, now, Reason::Revocation)
                .await?;
            revoked = Some(key.serial);
        }
        tx.commit().await?;
        let new = if needs_key {
            let new = self.new_key(account, revoke).await;
            new.map(|(id, replaced)| {
                old = old.or(replaced);
                Some(id)
            })
        } else {
            Ok(None)
        };
        Ok(Rotation {
            old,
            revoked,
            clock,
            new,
        })
    }

    /// The account's new key, and the one that it replaced.
    async fn new_key(
        &self,
        account: AccountId,
        reuse: bool,
    ) -> Result<(SealKeyId, Option<SealKeyId>), KeysError> {
        loop {
            let mut tx = self.store.begin().await?;
            let key = tx.seal_key_current(account).await?;
            // A worker may already have replaced the revoked key after commit.
            if reuse && let Some(key) = &key {
                return Ok((key.id, None));
            }
            let new = self
                .issue(&mut *tx, account, key.as_ref(), self.now())
                .await?;
            if let Some(id) = new {
                tx.commit().await?;
                return Ok((id, key.map(|key| key.id)));
            }
        }
    }

    /// Replaces `old`, the account's key in use, by a new one and makes a new list. `None`,
    /// for the caller to start again, if the key in use changed meanwhile.
    async fn issue(
        &self,
        tx: &mut dyn Tx,
        account: AccountId,
        old: Option<&SealKey>,
        now: OffsetDateTime,
    ) -> Result<Option<SealKeyId>, KeysError> {
        // The older authority is locked first, here and wherever two are locked.
        if let Some(old) = old {
            let authority = self.lock(tx, old.authority).await?;
            check_clock(tx, &authority, now).await?;
        }
        let authority = self.authority(tx, now).await?;
        let key = tx.seal_key_current(account).await?;
        if key.map(|key| key.id) != old.map(|old| old.id) {
            return Ok(None);
        }
        let issuer = self.issuer(&authority)?;
        let address = self.public_url.as_ref();
        let address = address.map(|url| format!("{url}/seal/{}", authority.id));
        let made = authority::new_seal(&issuer, account, address.as_deref(), now)?;
        let id = SealKeyId::new();
        let private_key = self.ring.seal_secret(
            SecretPurpose::SealKey,
            &format!("{account}:{id}"),
            made.key.as_bytes(),
        );
        if let Some(old) = old {
            tx.replace_seal_key(old.id, now).await?;
        }
        let key = SealKey {
            id,
            authority: authority.id,
            account,
            serial: made.serial,
            certificate: made.certificate,
            private_key,
            not_before: made.not_before,
            not_after: made.not_after,
            replaced_at: None,
            revoked_at: None,
        };
        if !tx.insert_seal_key(&key).await? {
            // We rechecked the pointer under the authority lock. An active
            // key hidden by a damaged pointer would conflict on every retry.
            return Err(StoreError::Conflict("account.seal_key_id".into()).into());
        }
        self.make_list(tx, &authority, now, Reason::Certificate)
            .await?;
        Ok(Some(id))
    }

    /// The authority in use, locked. Makes one when it is missing or due.
    async fn authority(
        &self,
        tx: &mut dyn Tx,
        now: OffsetDateTime,
    ) -> Result<SealAuthority, KeysError> {
        loop {
            if let Some(current) = tx.seal_authority_current().await? {
                let authority = self.lock(tx, current.id).await?;
                if authority.replaced_at.is_some() {
                    continue;
                }
                check_clock(tx, &authority, now).await?;
                if authority.not_after - now >= AUTHORITY_RENEWAL {
                    return Ok(authority);
                }
                tx.replace_seal_authority(authority.id, now).await?;
            }
            let id = SealAuthorityId::new();
            let made = authority::new_authority(id, now)?;
            let private_key = self.ring.seal_secret(
                SecretPurpose::SealAuthority,
                &id.to_string(),
                made.key.as_bytes(),
            );
            let authority = SealAuthority {
                id,
                certificate: made.certificate,
                private_key,
                not_before: made.not_before,
                not_after: made.not_after,
                replaced_at: None,
                crl_number: 0,
                crl: None,
            };
            // If another server was faster, its authority is there on the next round.
            if tx.insert_seal_authority(&authority).await? {
                return Ok(authority);
            }
        }
    }

    async fn lock(&self, tx: &mut dyn Tx, id: SealAuthorityId) -> Result<SealAuthority, KeysError> {
        let authority = tx.lock_seal_authority(id).await?;
        authority.ok_or(KeysError::Damaged(id.0))
    }

    /// Makes and stores the next list of `authority`, which `tx` has locked, from the
    /// certificates that are revoked by now. A stored time ahead of the clock is an error for
    /// a new certificate and a renewal; for a revocation the list takes that time, and the
    /// answer names it.
    async fn make_list(
        &self,
        tx: &mut dyn Tx,
        authority: &SealAuthority,
        now: OffsetDateTime,
        reason: Reason,
    ) -> Result<Option<WrongClock>, KeysError> {
        // An authority that was taken out of use before its start has no list until then.
        if not_started(authority, now) {
            return Ok(None);
        }
        let mut newest = newest_start(tx, authority).await?;
        if reason != Reason::Reset
            && let Some(list) = &authority.crl
        {
            newest = newest.max(list.this_update);
        }
        let clock = (newest > now).then(|| ahead(now, newest));
        if let Some(clock) = clock
            && matches!(reason, Reason::Certificate | Reason::Renewal)
        {
            return Err(clock.into());
        }
        let revoked = tx.revoked_seal_certificates(authority.id).await?;
        let issuer = self.issuer(authority)?;
        let number = authority.crl_number + 1;
        let list = crl::new_list(&issuer, number, newest.max(now - LIST_AGE), &revoked)?;
        tx.put_seal_crl(authority.id, number, &list).await?;
        Ok(clock)
    }

    /// Renews the lists that are a week old, and checks every authority's times. What is
    /// wrong is logged and raises the metric; false says that something is.
    pub async fn renew_lists(&self) -> Result<bool, KeysError> {
        let mut tx = self.store.begin().await?;
        let authorities = tx.seal_authorities().await?;
        tx.rollback().await?;
        let mut good = true;
        for authority in authorities {
            if let Err(e) = self.renew_list(authority.id).await {
                good = false;
                tracing::warn!(authority = %authority.id, error = %e,
                    "the seal authority's revocation list can't be kept up to date");
            }
        }
        metrics::gauge!(CRL_RENEWAL_FAILED).set(if good { 0.0 } else { 1.0 });
        Ok(good)
    }

    async fn renew_list(&self, id: SealAuthorityId) -> Result<(), KeysError> {
        let now = self.now();
        let mut tx = self.store.begin().await?;
        let authority = self.lock(&mut *tx, id).await?;
        if not_started(&authority, now) {
            return Ok(());
        }
        check_clock(&mut *tx, &authority, now).await?;
        let list = authority.crl.as_ref();
        if list.is_none_or(|list| now - list.this_update >= LIST_RENEWAL) {
            self.make_list(&mut *tx, &authority, now, Reason::Renewal)
                .await?;
            tx.commit().await?;
        }
        Ok(())
    }

    /// The way out after a clock that was ahead: new lists with the present time, without
    /// regard to that of the old ones. Certificates that start in the future go out of use,
    /// and so do authorities. Returns the clock's time and what became of each authority.
    pub async fn reset_lists(
        &self,
    ) -> Result<(OffsetDateTime, Vec<(SealAuthorityId, Reset)>), KeysError> {
        let now = self.now();
        let mut tx = self.store.begin().await?;
        let authorities = tx.seal_authorities().await?;
        tx.rollback().await?;
        let mut done = Vec::new();
        for SealAuthority { id, .. } in authorities {
            let mut tx = self.store.begin().await?;
            let authority = self.lock(&mut *tx, id).await?;
            let started = authority.not_before <= now;
            for key in tx.seal_keys_in_use(id).await? {
                if !started || key.not_before > now {
                    tx.replace_seal_key(key.id, now).await?;
                }
            }
            let reset = if started {
                self.make_list(&mut *tx, &authority, now, Reason::Reset)
                    .await?;
                Reset::List(authority.crl_number + 1)
            } else {
                tx.replace_seal_authority(id, now).await?;
                tx.remove_seal_crl(id).await?;
                Reset::NotStarted
            };
            tx.commit().await?;
            done.push((id, reset));
        }
        Ok((now, done))
    }

    /// The authority `id`, or without one the one in use, for its certificate and list.
    pub async fn find_authority(
        &self,
        id: Option<SealAuthorityId>,
    ) -> Result<Option<SealAuthority>, KeysError> {
        if let Some(id) = id {
            return Ok(self.store.seal_authority(id).await?);
        }
        let mut tx = self.store.begin().await?;
        let found = tx.seal_authority_current().await?;
        tx.rollback().await?;
        Ok(found)
    }

    /// All keys that the account ever had, the oldest first.
    pub async fn list(&self, account: AccountId) -> Result<Vec<SealKey>, KeysError> {
        let mut tx = self.store.begin().await?;
        if tx.get_account(account).await?.is_none() {
            return Err(KeysError::NoAccount(account));
        }
        let keys = tx.seal_keys(account).await?;
        tx.rollback().await?;
        Ok(keys)
    }

    /// Logs the operator's certificate with the authorities above it, and where they end, so
    /// that a missing one is noticed.
    pub fn log_operator(&self) {
        let Some(operator) = &self.operator else {
            return;
        };
        tracing::info!(
            chain = %operator.path().join(" < "),
            ends_at = %operator.ends_at(),
            "files are sealed with the operator's certificate; if the issuer that its chain \
             ends at is not a root, its certificate is missing in the file"
        );
    }

    /// Whether all accounts use the operator's certificate.
    pub fn has_operator(&self) -> bool {
        self.operator.is_some()
    }

    /// Logs a warning if the operator's certificate has ended or ends within 60 days.
    pub fn warn_of_expiry(&self) {
        let Some(operator) = &self.operator else {
            return;
        };
        if operator.not_after - self.now() <= OPERATOR_WARNING {
            tracing::warn!(
                expires = %shown(operator.not_after),
                "the operator's seal certificate expires soon or has expired; \
                 no envelope can be completed after that"
            );
        }
    }

    /// Opens an authority's key, and checks that it belongs to the stored certificate.
    fn issuer(&self, authority: &SealAuthority) -> Result<Issuer, KeysError> {
        let damaged = || KeysError::Damaged(authority.id.0);
        let owner = authority.id.to_string();
        let pkcs8 = self
            .ring
            .open_secret(SecretPurpose::SealAuthority, &owner, &authority.private_key)
            .map_err(|_| damaged())?;
        let pkcs8 = Zeroizing::new(pkcs8);
        Issuer::new(&authority.certificate, &pkcs8, authority.not_after).ok_or_else(damaged)
    }

    /// Opens an account's key, and checks the row against the certificate in it.
    fn open(&self, key: &SealKey, authority: &SealAuthority) -> Result<SealIdentity, KeysError> {
        let damaged = || KeysError::Damaged(key.id.0);
        let owner = format!("{}:{}", key.account, key.id);
        let pkcs8 = self
            .ring
            .open_secret(SecretPurpose::SealKey, &owner, &key.private_key)
            .map_err(|_| damaged())?;
        let pkcs8 = Zeroizing::new(pkcs8);
        let private = PrivateKey::from_pkcs8_der(&pkcs8).map_err(|_| damaged())?;
        let certificate = Certificate::from_der(&key.certificate).map_err(|_| damaged())?;
        let tbs = certificate.tbs_certificate();
        let seconds = |t: &x509_cert::time::Time| t.to_unix_duration().as_secs() as i64;
        let subject = authority::seal_subject(key.account).map_err(|_| damaged())?;
        let fits = tbs.subject() == &subject
            && private.matches(&certificate)
            && tbs.serial_number().as_bytes() == key.serial
            && seconds(&tbs.validity().not_before) == key.not_before.unix_timestamp()
            && seconds(&tbs.validity().not_after) == key.not_after.unix_timestamp();
        if !fits {
            return Err(damaged());
        }
        Ok(SealIdentity {
            id: Some(key.id),
            key: private,
            chain: vec![key.certificate.clone(), authority.certificate.clone()],
            not_before: key.not_before,
            not_after: key.not_after,
        })
    }
}

fn ahead(ours: OffsetDateTime, stored: OffsetDateTime) -> WrongClock {
    WrongClock { ours, stored }
}

/// Whether the authority was taken out of use and hasn't started.
fn not_started(authority: &SealAuthority, now: OffsetDateTime) -> bool {
    authority.replaced_at.is_some() && authority.not_before > now
}

/// The latest start of the authority and its certificates in use.
async fn newest_start(
    tx: &mut dyn Tx,
    authority: &SealAuthority,
) -> Result<OffsetDateTime, KeysError> {
    let keys = tx.seal_keys_in_use(authority.id).await?;
    let starts = keys.iter().map(|key| key.not_before);
    Ok(starts.fold(authority.not_before, OffsetDateTime::max))
}

/// Refuses if the authority, a certificate in use or the list is dated ahead of the clock.
async fn check_clock(
    tx: &mut dyn Tx,
    authority: &SealAuthority,
    now: OffsetDateTime,
) -> Result<(), KeysError> {
    let mut newest = newest_start(tx, authority).await?;
    if let Some(list) = &authority.crl {
        newest = newest.max(list.this_update);
    }
    if newest > now {
        return Err(ahead(now, newest).into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use signxline_core::MasterKey;
    use signxline_oauth::FixedClock;
    use signxline_store::{Account, store_from_url};

    async fn setup(url: &str) -> (Keys, AccountId) {
        let store = store_from_url(url).await.unwrap();
        store.migrate().await.unwrap();
        let ring = KeyRing::new(MasterKey::generate());
        let now = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
        let account = Account {
            id: AccountId::new(),
            name: "A".into(),
            wrapped_key: ring.new_account_key().1,
            settings: serde_json::json!({}),
            created_at: now,
        };
        let mut tx = store.begin().await.unwrap();
        tx.upsert_account(&account).await.unwrap();
        tx.commit().await.unwrap();
        (
            Keys::new(store, ring, Arc::new(FixedClock::new(now)), None, None),
            account.id,
        )
    }

    #[tokio::test]
    async fn replacement_reuses_the_workers_key() {
        let (keys, account) = setup("sqlite::memory:").await;
        let first = keys.current(account).await.unwrap().id.unwrap();
        keys.revoke_key(account, first, false).await.unwrap();
        // Run a worker precisely between revocation commit and replacement.
        let worker = keys.current(account).await.unwrap().id.unwrap();
        let replacement = keys.new_key(account, true).await.unwrap().0;
        assert_eq!(replacement, worker);
    }

    #[tokio::test]
    async fn certificate_must_name_the_account_even_after_rewrapping() {
        let (keys, account) = setup("sqlite::memory:").await;
        keys.current(account).await.unwrap();
        let mut tx = keys.store.begin().await.unwrap();
        let mut key = tx.seal_key_current(account).await.unwrap().unwrap();
        let authority = tx.seal_authority_current().await.unwrap().unwrap();
        let owner = format!("{account}:{}", key.id);
        let bytes = Zeroizing::new(
            keys.ring
                .open_secret(SecretPurpose::SealKey, &owner, &key.private_key)
                .unwrap(),
        );
        key.account = AccountId::new();
        key.private_key = keys.ring.seal_secret(
            SecretPurpose::SealKey,
            &format!("{}:{}", key.account, key.id),
            &bytes,
        );
        assert!(matches!(
            keys.open(&key, &authority),
            Err(KeysError::Damaged(_))
        ));
    }

    #[tokio::test]
    async fn a_missing_pointer_cannot_cause_endless_issuance() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}?mode=rwc", dir.path().join("db").display());
        let (keys, account) = setup(&url).await;
        keys.current(account).await.unwrap();
        let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
        sqlx::query("UPDATE account SET seal_key_id=NULL")
            .execute(&pool)
            .await
            .unwrap();
        // Check one iteration, so a regression fails without a timeout.
        let mut tx = keys.store.begin().await.unwrap();
        let attempt = keys.issue(&mut *tx, account, None, keys.now()).await;
        assert!(attempt.is_err(), "{attempt:?}");
    }
}
