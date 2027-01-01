//! A login owns its requests, even when the person changes accounts while
//! an answer is on the way.
use super::{
    client::{Answer, Delivery, Failure, Http},
    login::{Login, Settings, Tokens},
    vault::Store,
    *,
};
use serde::Deserialize;
use std::{fs::File, path::PathBuf, time::Duration};
use tokio::sync::{Mutex, MutexGuard, oneshot};

#[derive(Clone, Serialize, Deserialize)]
pub struct Record {
    pub id: IntegrationKeyId,
    pub server: Address,
    pub key: IntegrationKeyId,
    pub account: AccountId,
    /// Who logged in. None in a file from before this was kept, until the server says it.
    #[serde(default)]
    pub user: Option<UserId>,
    pub account_name: String,
    pub name: String,
    pub email: String,
    #[serde(default)]
    needs_login_on_restart: bool,
}

#[derive(Clone, Serialize)]
pub struct Choice {
    pub id: AccountId,
    pub name: String,
}
#[derive(Serialize)]
pub struct State {
    pub current: Option<Record>,
    pub logged_in: bool,
    pub kept: bool,
    pub choices: Vec<Choice>,
    pub waiting: bool,
    pub removal_failed: Vec<IntegrationKeyId>,
}
impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("connected", &self.current.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct Inner {
    lock: Option<File>,
    record: Option<Record>,
    kept: bool,
    /// The password store may have an entry for the record, also one that it doesn't give.
    stored: bool,
    tokens: Option<Tokens>,
    rest: Option<Address>,
    pending: Option<Login>,
    waiting: Option<oneshot::Sender<()>>,
    attempt: u64,
    generation: u64,
    sending: std::sync::Arc<std::sync::atomic::AtomicBool>,
    warnings: Vec<IntegrationKeyId>,
}
impl Inner {
    fn view(&self) -> State {
        State {
            current: self.record.clone(),
            logged_in: self.tokens.is_some() || self.kept,
            kept: self.kept,
            choices: self
                .pending
                .iter()
                .flat_map(|p| p.info.accounts.iter())
                .map(|a| Choice {
                    id: a.account_id,
                    name: a.account_name.clone(),
                })
                .collect(),
            waiting: self.waiting.is_some(),
            removal_failed: self.warnings.clone(),
        }
    }
    fn cancel(&mut self) {
        self.attempt = self.attempt.wrapping_add(1);
        self.pending = None;
        self.waiting = None;
    }
    fn idle(&self) -> Result<(), Error> {
        if self.sending.load(std::sync::atomic::Ordering::Acquire) {
            Err(Error::Busy { seconds: None })
        } else {
            Ok(())
        }
    }
    fn check(&self, id: IntegrationKeyId) -> Result<(), Error> {
        if self.record.as_ref().is_some_and(|r| r.id == id) {
            Ok(())
        } else {
            Err(Error::Cancelled)
        }
    }
}

pub struct Sending(
    pub IntegrationKeyId,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
);
impl Drop for Sending {
    fn drop(&mut self) {
        self.1.store(false, std::sync::atomic::Ordering::Release)
    }
}
pub struct Connection {
    pub(super) dir: PathBuf,
    store: Store,
    pub(super) settings: Settings,
    http: std::sync::Arc<Http>,
    inner: Mutex<Inner>,
    browser: Mutex<()>,
    refresh: Mutex<()>,
    writes: Mutex<()>,
}

pub struct Target {
    pub rest: Address,
    pub account: AccountId,
}

impl Connection {
    pub(super) fn new(dir: PathBuf, store: Store, settings: Settings, http: Http) -> Self {
        Self {
            dir,
            store,
            settings,
            http: std::sync::Arc::new(http),
            inner: Mutex::default(),
            browser: Mutex::default(),
            refresh: Mutex::default(),
            writes: Mutex::default(),
        }
    }
    pub fn system(
        dir: PathBuf,
        open: login::Browser,
        test_port: Option<u16>,
    ) -> Result<Self, Error> {
        let mut settings = Settings::new(open);
        let store: Store = if let Some(port) = test_port {
            settings.ports = vec![port];
            std::sync::Arc::new(vault::Temporary::default())
        } else {
            std::sync::Arc::new(vault::System)
        };
        Ok(Self::new(
            dir,
            store,
            settings,
            Http::new(Duration::from_secs(10), Duration::from_secs(60))?,
        ))
    }
    fn path(&self) -> PathBuf {
        self.dir.join("connection.json")
    }
    async fn inner(&self) -> Result<MutexGuard<'_, Inner>, Error> {
        let mut i = self.inner.lock().await;
        if i.lock.is_none() {
            let lock = lock::take(&self.dir)?;
            if let Some(bytes) = files::bytes(&self.path())? {
                i.record = serde_json::from_slice(&bytes).ok();
                if i.record.is_none() {
                    // Nobody could log in again if it stayed. It only costs a login.
                    let bad = self.dir.join("connection.json.bad");
                    std::fs::rename(self.path(), bad).map_err(|_| Error::File)?;
                }
            }
            i.kept = i.record.as_ref().is_some_and(|r| !r.needs_login_on_restart);
            i.stored = i.kept;
            i.lock = Some(lock);
        }
        Ok(i)
    }
    pub async fn state(&self) -> Result<State, Error> {
        Ok(self.inner().await?.view())
    }
    pub async fn cancel_connect(&self) -> Result<(), Error> {
        self.inner().await?.cancel();
        Ok(())
    }

    pub async fn connect(&self, address: &str, key: IntegrationKeyId) -> Result<State, Error> {
        let server = Address::parse(address)?;
        let (tx, rx) = oneshot::channel();
        let attempt = {
            let mut i = self.inner().await?;
            i.idle()?;
            i.cancel();
            i.waiting = Some(tx);
            i.attempt
        };
        let result = login::first(
            async {
                let _ = rx.await;
                Err(Error::Cancelled)
            },
            async {
                // Wait for the cancelled listener to release its port.
                let _browser = self.browser.lock().await;
                login::run(&self.settings, &self.http, server, key).await
            },
        )
        .await;
        let mut i = self.inner().await?;
        if i.attempt != attempt {
            return Err(Error::Cancelled);
        }
        i.waiting = None;
        let login = result?;
        if login.info.accounts.len() != 1 {
            i.pending = Some(login);
            return Ok(i.view());
        }
        let account = login.info.accounts[0].account_id;
        drop(i);
        self.install(login, account, attempt).await
    }

    pub async fn choose_account(&self, account: AccountId) -> Result<State, Error> {
        let mut i = self.inner().await?;
        i.idle()?;
        if !i
            .pending
            .as_ref()
            .is_some_and(|l| l.info.accounts.iter().any(|a| a.account_id == account))
        {
            return Err(Error::NoAccount);
        }
        let attempt = i.attempt;
        let login = i.pending.take().ok_or(Error::Cancelled)?;
        drop(i);
        self.install(login, account, attempt).await
    }

    async fn remove(&self, id: IntegrationKeyId) {
        if !vault::remove(&self.store, id).await {
            self.inner.lock().await.warnings.push(id);
        }
    }

    async fn install(
        &self,
        login: Login,
        account: AccountId,
        attempt: u64,
    ) -> Result<State, Error> {
        let a = login
            .info
            .accounts
            .iter()
            .find(|a| a.account_id == account)
            .ok_or(Error::NoAccount)?;
        let rest = login.server.rest(&a.base_uri)?;
        let id = IntegrationKeyId::new();
        let mut record = Record {
            id,
            server: login.server,
            key: login.key,
            account,
            user: Some(login.info.sub),
            account_name: a.account_name.clone(),
            name: login.info.name,
            email: login.info.email,
            needs_login_on_restart: false,
        };
        let _writes = self.writes.lock().await;
        if self.inner.lock().await.attempt != attempt {
            return Err(Error::Cancelled);
        }
        let kept = vault::put(
            &self.store,
            id,
            &record.server,
            record.key,
            &login.tokens.refresh,
        )
        .await;
        let mut i = self.inner.lock().await;
        record.needs_login_on_restart = !kept;
        let result = if i.attempt != attempt {
            Err(Error::Cancelled)
        } else {
            i.idle().and_then(|_| files::write(&self.path(), &record))
        };
        if let Err(e) = result {
            drop(i);
            if kept {
                self.remove(id).await
            }
            return Err(e);
        }
        let old = i.record.replace(record);
        let remove = std::mem::replace(&mut i.stored, kept);
        i.tokens = Some(login.tokens);
        i.kept = kept;
        i.rest = Some(rest);
        i.generation += 1;
        drop(i);
        if remove && let Some(old) = old {
            self.remove(old.id).await
        }
        self.state().await
    }

    pub async fn disconnect(&self) -> Result<State, Error> {
        let _writes = self.writes.lock().await;
        let mut i = self.inner().await?;
        i.idle()?;
        i.cancel();
        if let Err(e) = std::fs::remove_file(self.path())
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(Error::File);
        }
        let old = i.record.take();
        let refresh = i.tokens.take().map(|t| t.refresh);
        i.rest = None;
        i.kept = false;
        let remove = std::mem::take(&mut i.stored);
        drop(i);
        if let Some(old) = old {
            let refresh = match refresh {
                Some(t) => Some(t),
                None if remove => vault::get(&self.store, old.id, &old.server, old.key).await,
                None => None,
            };
            // First, since the password store can keep the person waiting.
            if let Some(refresh) = refresh {
                self.revoke(old.server, old.key, refresh);
            }
            if remove {
                self.remove(old.id).await
            }
        }
        self.state().await
    }

    /// Tells the server that the refresh token is no longer wanted, so that a
    /// copy of it stops working too. Nothing waits for the answer: the app
    /// has already forgotten the login, and a server that is away or older
    /// than the revocation address (404) changes nothing here.
    fn revoke(&self, server: Address, key: IntegrationKeyId, refresh: Secret) {
        if !self.settings.revoke {
            return;
        }
        let http = self.http.clone();
        tokio::spawn(async move {
            let key = key.to_string();
            let fields = [
                ("token", refresh.as_str()),
                ("token_type_hint", "refresh_token"),
                ("client_id", key.as_str()),
            ];
            let _ = http.revoke(&server, &fields).await;
        });
    }

    pub async fn begin_send(&self) -> Result<Sending, Error> {
        let mut i = self.inner().await?;
        i.idle()?;
        let id = i.record.as_ref().ok_or(Error::LoggedOut)?.id;
        i.cancel();
        i.sending.store(true, std::sync::atomic::Ordering::Release);
        Ok(Sending(id, i.sending.clone()))
    }

    async fn renew(&self, r: &Record, refresh: Option<Secret>) -> Result<(), Error> {
        let token = match refresh {
            Some(t) => Some(t),
            None => vault::get(&self.store, r.id, &r.server, r.key).await,
        };
        let now = (self.settings.now)();
        let known = token.is_some();
        let answer = if let Some(token) = token {
            self.inner.lock().await.check(r.id)?;
            self.http
                .token(
                    &r.server,
                    &[
                        ("grant_type", "refresh_token"),
                        ("refresh_token", &token),
                        ("client_id", &r.key.to_string()),
                    ],
                )
                .await
                .map_err(|e| e.0)
                .and_then(|a| login::tokens(a, now))
        } else {
            Err(Error::LoggedOut)
        };
        let _writes = self.writes.lock().await;
        let mut i = self.inner.lock().await;
        i.check(r.id)?;
        if matches!(answer, Err(Error::LoggedOut)) {
            i.tokens = None;
            i.rest = None;
            i.kept = false;
            // An entry that can't be read now may still be good after a restart.
            let remove = known && std::mem::take(&mut i.stored);
            let record = i.record.as_mut().ok_or(Error::Cancelled)?;
            let saved = if known {
                record.needs_login_on_restart = true;
                files::write(&self.path(), record)
            } else {
                Ok(())
            };
            drop(i);
            if remove {
                self.remove(r.id).await
            }
            saved?;
            return Err(Error::LoggedOut);
        }
        let tokens = answer?;
        let (kept, stored) = (i.kept, i.stored);
        drop(i);
        // The old token has been spent. Save its replacement before using access.
        let saved = vault::put(&self.store, r.id, &r.server, r.key, &tokens.refresh).await;
        if stored && !saved {
            self.remove(r.id).await
        }
        let mut i = self.inner.lock().await;
        i.kept = saved;
        i.stored = saved;
        i.tokens = Some(tokens);
        i.generation += 1;
        if kept != saved {
            let record = i.record.as_mut().ok_or(Error::Cancelled)?;
            record.needs_login_on_restart = !saved;
            // The login is good until the app ends, whatever the file says. But without the
            // file, nobody would know of the entry after a restart.
            if files::write(&self.path(), record).is_err() && saved {
                record.needs_login_on_restart = true;
                i.kept = false;
                i.stored = false;
                drop(i);
                self.remove(r.id).await
            }
        }
        Ok(())
    }

    async fn access(
        &self,
        id: IntegrationKeyId,
        rejected: Option<u64>,
    ) -> Result<(Target, Secret, u64), Error> {
        let _refresh = self.refresh.lock().await;
        let i = self.inner().await?;
        i.check(id)?;
        let r = i
            .record
            .clone()
            .filter(|_| i.tokens.is_some() || i.kept)
            .ok_or(Error::LoggedOut)?;
        let now = (self.settings.now)();
        let expired = i
            .tokens
            .as_ref()
            .is_none_or(|t| t.expires.saturating_duration_since(now) < Duration::from_secs(300));
        // A concurrent 401 for the previous generation needs no second rotation.
        let renew = rejected.map_or(expired, |n| n == i.generation);
        let refresh = i
            .tokens
            .as_ref()
            .filter(|_| renew)
            .map(|t| t.refresh.clone());
        drop(i);
        if renew {
            self.renew(&r, refresh).await?
        }
        let mut i = self.inner.lock().await;
        i.check(id)?;
        let mut access = i.tokens.as_ref().ok_or(Error::LoggedOut)?.access.clone();
        if i.rest.is_none() {
            drop(i);
            let mut result = login::info(&self.http, &r.server, &access).await;
            if matches!(result, Err(Error::LoggedOut)) {
                let i = self.inner.lock().await;
                i.check(id)?;
                let refresh = i.tokens.as_ref().ok_or(Error::LoggedOut)?.refresh.clone();
                drop(i);
                self.renew(&r, Some(refresh)).await?;
                let i = self.inner.lock().await;
                i.check(id)?;
                access = i.tokens.as_ref().ok_or(Error::LoggedOut)?.access.clone();
                drop(i);
                result = login::info(&self.http, &r.server, &access).await;
            }
            i = self.inner.lock().await;
            i.check(id)?;
            let info = result?;
            if let Some(record) = i.record.as_mut().filter(|r| r.user.is_none()) {
                record.user = Some(info.sub);
                // If this fails, the next start asks again.
                let _ = files::write(&self.path(), record);
            }
            let a = info
                .accounts
                .iter()
                .find(|a| a.account_id == r.account)
                .ok_or(Error::NoAccount)?;
            i.rest = Some(r.server.rest(&a.base_uri)?);
        }
        Ok((
            Target {
                rest: i.rest.clone().ok_or(Error::NoAccount)?,
                account: r.account,
            },
            access,
            i.generation,
        ))
    }

    #[cfg(test)]
    pub async fn target(&self) -> Result<Target, Error> {
        let id = self
            .inner()
            .await?
            .record
            .as_ref()
            .ok_or(Error::LoggedOut)?
            .id;
        Ok(self.access(id, None).await?.0)
    }

    /// Use the login returned by target or begin_send for the whole operation.
    /// The suffix is relative to this account, including any query.
    pub async fn request(
        &self,
        id: IntegrationKeyId,
        method: reqwest::Method,
        suffix: &str,
        body: Option<bytes::Bytes>,
        limit: usize,
    ) -> Result<Answer, Failure> {
        self.transfer(id, method, suffix, body, limit, None).await
    }
    pub async fn transfer(
        &self,
        id: IntegrationKeyId,
        method: reqwest::Method,
        suffix: &str,
        body: Option<bytes::Bytes>,
        limit: usize,
        cancel: Option<&tokio::sync::Notify>,
    ) -> Result<Answer, Failure> {
        let mut rejected = None;
        loop {
            let (target, token, generation) = self.access(id, rejected).await?;
            let path = format!("/restapi/v2.1/accounts/{}/{}", target.account, suffix);
            let sending = self.http.bearer(
                &target.rest,
                &token,
                method.clone(),
                &path,
                body.clone(),
                limit,
            );
            // Refresh may rotate the token. Only the HTTP transfer can be interrupted.
            let answer = if let Some(stop) = cancel {
                login::first(
                    async {
                        stop.notified().await;
                        Err(Error::Cancelled.into())
                    },
                    sending,
                )
                .await
            } else {
                sending.await
            };
            self.inner
                .lock()
                .await
                .check(id)
                .map_err(|e| Failure(e, Delivery::Lost))?;
            // An unrecognised 401 might be from an intermediary after delivery.
            // A GET can be retried, but never erase that doubt about a PUT.
            if rejected.is_some()
                || !matches!(answer, Err(Failure(Error::LoggedOut, _)))
                || (method == reqwest::Method::PUT
                    && !matches!(answer, Err(Failure(_, Delivery::ConfirmedRefusal))))
            {
                return answer;
            }
            rejected = Some(generation);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::tests::{Memory, app};
    use std::{
        sync::{Arc, atomic::Ordering},
        time::Instant,
    };

    fn login(account: AccountId) -> Login {
        Login {
            server: Address::parse("https://example.org").unwrap(),
            key: IntegrationKeyId::new(),
            tokens: Tokens {
                access: Secret::new("private-access".into()),
                refresh: Secret::new("private-refresh".into()),
                expires: Instant::now() + Duration::from_secs(86400),
            },
            info: login::Info {
                sub: UserId::new(),
                name: "private-name".into(),
                email: "private-email".into(),
                accounts: vec![login::Account {
                    account_id: account,
                    account_name: "private-account".into(),
                    base_uri: "https://rest.example.org".into(),
                }],
            },
        }
    }

    #[tokio::test]
    async fn cancellation_and_failed_file_leave_no_new_credential() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Memory::default());
        let c = app(&dir, store.clone());
        let id = AccountId::new();
        c.cancel_connect().await.unwrap();
        assert_eq!(
            c.install(login(id), id, 0).await.unwrap_err(),
            Error::Cancelled
        );
        assert!(!c.path().exists());
        std::fs::create_dir(c.path()).unwrap();
        assert_eq!(c.install(login(id), id, 1).await.unwrap_err(), Error::File);
        assert!(store.entries.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_damaged_file_does_not_block_a_login() {
        let dir = tempfile::tempdir().unwrap();
        let c = app(&dir, Arc::new(Memory::default()));
        std::fs::write(c.path(), "{").unwrap();
        assert!(c.state().await.unwrap().current.is_none());
        assert!(dir.path().join("connection.json.bad").exists());
        let id = AccountId::new();
        assert!(c.install(login(id), id, 0).await.unwrap().logged_in);
    }

    /// A folder in its place can't be read, and says nothing about what a file would have.
    #[tokio::test]
    async fn a_file_that_cannot_be_read_now_stays() {
        let dir = tempfile::tempdir().unwrap();
        let c = app(&dir, Arc::new(Memory::default()));
        std::fs::create_dir(c.path()).unwrap();
        assert_eq!(c.state().await.unwrap_err(), Error::File);
        assert!(c.path().exists() && !dir.path().join("connection.json.bad").exists());
    }

    #[tokio::test]
    async fn a_locked_store_does_not_leave_its_entry_behind() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Memory::default());
        let account = AccountId::new();
        let c = app(&dir, store.clone());
        c.state().await.unwrap();
        c.install(login(account), account, 0).await.unwrap();
        drop(c);
        store.no_read.store(true, Ordering::SeqCst);
        let c = app(&dir, store.clone());
        assert!(matches!(c.target().await, Err(Error::LoggedOut)));
        assert!(!c.state().await.unwrap().logged_in);
        assert_eq!(store.entries.lock().unwrap().len(), 1);
        drop(c);
        // It is still good once the store can be read again.
        assert!(app(&dir, store.clone()).state().await.unwrap().kept);
        let c = app(&dir, store.clone());
        assert!(matches!(c.target().await, Err(Error::LoggedOut)));
        c.disconnect().await.unwrap();
        assert!(store.entries.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn memory_only_login_ends_at_restart() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Memory::default());
        store.no_write.store(true, Ordering::SeqCst);
        let c = app(&dir, store.clone());
        c.state().await.unwrap();
        let id = AccountId::new();
        let state = c.install(login(id), id, 0).await.unwrap();
        assert!(state.logged_in && !state.kept);
        assert_eq!(c.target().await.unwrap().account, id);
        assert!(!format!("{state:?}").contains("private"));
        for s in [
            serde_json::to_string(&state).unwrap(),
            std::fs::read_to_string(c.path()).unwrap(),
        ] {
            assert!(
                !s.contains("private-access")
                    && !s.contains("private-refresh")
                    && !s.contains("rest.example.org")
            );
        }
        drop(c);
        let state = app(&dir, store).state().await.unwrap();
        assert!(!state.logged_in && !state.kept);
        assert_eq!(state.current.unwrap().account, id);
    }

    #[tokio::test]
    async fn send_holds_the_account_and_old_entry_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Memory::default());
        let c = app(&dir, store.clone());
        c.state().await.unwrap();
        let account = AccountId::new();
        c.install(login(account), account, 0).await.unwrap();
        let guard = c.begin_send().await.unwrap();
        let id = guard.0;
        assert!(matches!(c.begin_send().await, Err(Error::Busy { .. })));
        assert!(matches!(c.disconnect().await, Err(Error::Busy { .. })));
        assert!(matches!(
            c.connect("https://example.org", IntegrationKeyId::new())
                .await,
            Err(Error::Busy { .. })
        ));
        assert!(
            std::panic::catch_unwind(move || {
                let _guard = guard;
                panic!("send stopped")
            })
            .is_err()
        );
        drop(c.begin_send().await.unwrap());
        store.no_delete.store(true, Ordering::SeqCst);
        assert_eq!(c.disconnect().await.unwrap().removal_failed, [id]);
    }
}
