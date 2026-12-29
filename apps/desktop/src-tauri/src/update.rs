//! Looks for updates and installs them.
//!
//! One state says what is going on, and the page asks for it. Everything that
//! protects an update is here or in the updater plugin, never in the page.

use std::error::Error;
use std::future::poll_fn;
use std::mem;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Poll;
use std::time::Duration;

use semver::Version;
use serde::{Serialize, Serializer};
use serde_json::Value;
use tauri::{AppHandle, Config, Manager, Runtime};
use tauri_plugin_updater::{Error as PluginError, Update, UpdaterExt};
use time::OffsetDateTime;
use url::Url;

use crate::commands::{Limit, Platform, UpdateMode, one_line};
use crate::settings::SettingsStore;

/// When the app first looks whether a check is due, and how often after that.
const FIRST_LOOK: Duration = Duration::from_secs(5);
const LOOK_EVERY: Duration = Duration::from_secs(60 * 60);
/// The time between two automatic checks.
const CHECK_EVERY: time::Duration = time::Duration::hours(24);

const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// The most bytes of an update. An app in use refuses one that is larger than its
/// own number, whatever the new version says. So a release may only be larger
/// than the old number after the apps in use have the higher one. Until then they
/// couldn't install it.
const MAX_BYTES: u64 = 300_000_000;
/// The most lines that the page's requests can add to the log per start.
const MAX_PAGE_LINES: u64 = 20;
/// The most characters of a version from the server that are logged.
const MAX_VERSION_CHARS: usize = 64;
/// Shows in the log and in the executable that this build is only for
/// `release/update-test.mjs`. A release must not have it.
#[cfg(feature = "update-test")]
const MARKER: &str = "signxline-update-test-mode";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdateInfo {
    version: String,
    /// From the server and not signed. The page shows it as plain text.
    notes: Option<String>,
}

impl UpdateInfo {
    fn new(update: &Update) -> Self {
        Self {
            version: update.version.clone(),
            notes: update.body.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub(crate) enum UpdateState {
    Idle,
    Checking,
    Available(UpdateInfo),
    Downloading {
        /// None if the server doesn't say how large the file is.
        percent: Option<u8>,
    },
    /// Until the app ends.
    Installing,
    Failed {
        error: UpdateError,
        /// Whether this was an installation and not a check. Set by `begin`,
        /// because the error doesn't tell: both can be offline, for example.
        #[serde(skip)]
        installing: bool,
    },
    /// The last start of the app began an installation, and this is still the
    /// old version.
    Unfinished,
}

impl UpdateState {
    fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Installing
        )
    }

    /// Whether this tells the user about an installation that went wrong. An
    /// automatic check doesn't replace that, or it could be gone before anyone
    /// has read it. It does replace a failed check, because it is a better one.
    fn is_failed_installation(&self) -> bool {
        matches!(
            self,
            Self::Failed {
                installing: true,
                ..
            } | Self::Unfinished
        )
    }
}

/// One variant for each text that the user can see. The display form is the
/// name only, so it can be logged: a path is never in it.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize)]
#[serde(tag = "kind", content = "path", rename_all = "camelCase")]
pub(crate) enum UpdateError {
    #[error("Offline")]
    Offline,
    #[error("BadSignature")]
    BadSignature,
    #[error("TooLarge")]
    TooLarge,
    /// An address that isn't HTTPS.
    #[error("Insecure")]
    Insecure,
    /// A check or an installation is already running.
    #[error("Busy")]
    Busy,
    #[error("InstallFailed")]
    InstallFailed,
    /// macOS: neither the new app nor the old one could be put in place, and
    /// the old one is here now.
    #[error("AppMoved")]
    AppMoved(#[serde(serialize_with = "lossy")] PathBuf),
    #[error("Other")]
    Other,
}

/// Serde refuses a path that isn't Unicode, and then the user would see none.
fn lossy<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&path.to_string_lossy())
}

/// An error for the user, and what the log says about the reason.
#[derive(Debug)]
struct Failure {
    error: UpdateError,
    cause: String,
}

impl Failure {
    fn new(error: UpdateError, cause: impl Into<String>) -> Self {
        Self {
            error,
            cause: cause.into(),
        }
    }

    /// Like `from`, for an error while the app is being replaced.
    fn while_installing(error: PluginError) -> Self {
        let mut failure = Self::from(error);
        if failure.error == UpdateError::Other {
            failure.error = UpdateError::InstallFailed;
        }
        failure
    }
}

/// Every error of the plugin goes through here. So this is the one place where
/// the `update-test` feature adds its debug form, which must never be in the log
/// of a normal build: it can have addresses and paths in it.
impl From<PluginError> for Failure {
    fn from(error: PluginError) -> Self {
        let kind = match &error {
            PluginError::InsecureTransportProtocol => UpdateError::Insecure,
            error if has_bad_scheme(error) => UpdateError::Insecure,
            PluginError::Minisign(_)
            | PluginError::Base64(_)
            | PluginError::SignatureUtf8(_)
            | PluginError::MissingSignedVersion
            | PluginError::SignedVersionMismatch { .. } => UpdateError::BadSignature,
            // An answer that isn't JSON came from a server, so this isn't offline.
            PluginError::Reqwest(_) if !has_bad_json(&error) => UpdateError::Offline,
            PluginError::PreviousAppNotRestored(path) => UpdateError::AppMoved(path.clone()),
            _ => UpdateError::Other,
        };
        let cause = cause(&error);
        // Only this form has the names that the update test looks for.
        #[cfg(feature = "update-test")]
        let cause = format!("{cause}; {error:?}");
        Self::new(kind, cause)
    }
}

fn sources(error: &PluginError) -> impl Iterator<Item = &(dyn Error + 'static)> {
    std::iter::successors(error.source(), |error| (*error).source())
}

/// Whether the HTTP client refused an address because it isn't HTTPS, also
/// after a redirect. Its type for that is private, so only the text is left.
/// The test `http_manifest_is_refused` fails if the text changes.
fn has_bad_scheme(error: &PluginError) -> bool {
    sources(error).any(|source| source.to_string() == "URL scheme is not allowed")
}

fn has_bad_json(error: &PluginError) -> bool {
    sources(error).any(|source| source.is::<serde_json::Error>())
}

/// The reason in fixed words.
fn cause(error: &PluginError) -> String {
    let words = match error {
        PluginError::Io(error) => return format!("Io, {}", error.kind()),
        PluginError::Reqwest(_) if has_bad_scheme(error) => "Reqwest, not HTTPS",
        PluginError::Reqwest(_) if has_bad_json(error) => "Reqwest, not JSON",
        PluginError::Reqwest(error) if error.is_timeout() => "Reqwest, timed out",
        PluginError::Reqwest(error) if error.is_dns() => "Reqwest, name not found",
        PluginError::Reqwest(error) if error.is_connect() => "Reqwest, not connected",
        PluginError::Reqwest(error) if error.is_redirect() => "Reqwest, redirect",
        PluginError::Reqwest(error) if error.is_builder() => "Reqwest, client",
        PluginError::Reqwest(_) => "Reqwest",
        PluginError::EmptyEndpoints => "EmptyEndpoints",
        PluginError::Serialization(_) => "Serialization",
        PluginError::ReleaseNotFound => "ReleaseNotFound",
        PluginError::TargetNotFound(_) | PluginError::TargetsNotFound(_) => "TargetNotFound",
        PluginError::Network(_) => "Network",
        PluginError::Minisign(_) => "Minisign",
        PluginError::Base64(_) => "Base64",
        PluginError::SignatureUtf8(_) => "SignatureUtf8",
        PluginError::MissingSignedVersion => "MissingSignedVersion",
        PluginError::SignedVersionMismatch { .. } => "SignedVersionMismatch",
        PluginError::TempDirNotOnSameMountPoint => "TempDirNotOnSameMountPoint",
        PluginError::PreviousAppNotRestored(_) => "PreviousAppNotRestored",
        PluginError::InvalidUpdaterFormat => "InvalidUpdaterFormat",
        PluginError::InsecureTransportProtocol => "InsecureTransportProtocol",
        _ => "another error of the updater",
    };
    words.to_owned()
}

type Install = dyn Fn(&Update, &[u8]) -> Result<(), PluginError> + Send + Sync;
type Restart<R> = dyn Fn(&AppHandle<R>) + Send + Sync;

/// `None` while there is unsaved work, because the app may not end then. What it
/// returns otherwise keeps new work away until it is dropped.
pub(crate) type MayClose = dyn Fn() -> Option<Box<dyn Send>> + Send + Sync;

/// What the tests change. The app always uses `new`.
struct Options<R: Runtime> {
    mode: UpdateMode,
    https_only: bool,
    check_timeout: Duration,
    download_timeout: Duration,
    max_bytes: u64,
    can_be_replaced: fn() -> bool,
    may_close: Arc<MayClose>,
    install: Box<Install>,
    restart: Box<Restart<R>>,
}

impl<R: Runtime> Options<R> {
    fn new(mode: UpdateMode, may_close: Arc<MayClose>) -> Self {
        Self {
            mode,
            // The update test has its server on the same computer, without TLS.
            https_only: !cfg!(feature = "update-test"),
            check_timeout: CHECK_TIMEOUT,
            download_timeout: DOWNLOAD_TIMEOUT,
            max_bytes: MAX_BYTES,
            can_be_replaced,
            may_close,
            install: Box::new(|update, bytes| update.install(bytes)),
            restart: Box::new(AppHandle::request_restart),
        }
    }
}

/// The state, and everything that changes it. A clone is the same one.
pub(crate) struct Updates<R: Runtime>(Arc<Shared<R>>);

struct Shared<R: Runtime> {
    app: AppHandle<R>,
    options: Options<R>,
    page_lines: Limit,
    inner: Mutex<Inner>,
}

struct Inner {
    state: UpdateState,
    /// What `install` installs. It is never from the page, so the page can't
    /// choose. It only changes together with what the state shows. An automatic
    /// check can replace it while the page shows the one before, so `install`
    /// also compares it with the version the page names.
    found: Option<Update>,
}

impl<R: Runtime> Clone for Updates<R> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// A check or an installation that is running. When it ends in any way, also by
/// a panic or because nobody waits for it any more, the state becomes `then`,
/// which is what it was before unless something else was set.
struct Running<R: Runtime> {
    updates: Updates<R>,
    then: UpdateState,
    installing: bool,
}

impl<R: Runtime> Running<R> {
    /// The only place that makes the state `Failed`.
    fn fail(&mut self, failure: Failure) -> Failure {
        self.then = UpdateState::Failed {
            error: failure.error.clone(),
            installing: self.installing,
        };
        failure
    }
}

impl<R: Runtime> Drop for Running<R> {
    fn drop(&mut self) {
        let then = mem::replace(&mut self.then, UpdateState::Idle);
        self.updates.set(then);
    }
}

impl<R: Runtime> Updates<R> {
    fn new(app: &AppHandle<R>, options: Options<R>, state: UpdateState) -> Self {
        Self(Arc::new(Shared {
            app: app.clone(),
            options,
            page_lines: Limit::new("update messages", MAX_PAGE_LINES),
            inner: Mutex::new(Inner { state, found: None }),
        }))
    }

    pub(crate) fn mode(&self) -> UpdateMode {
        self.0.options.mode
    }

    pub(crate) fn state(&self) -> UpdateState {
        self.lock().state.clone()
    }

    /// Looks for a newer version. A failure is only shown if the user asked.
    pub(crate) async fn check(&self, by_user: bool) -> Result<Option<UpdateInfo>, UpdateError> {
        let result = self.try_check(by_user).await;
        if let Ok(Some(info)) = &result
            && self.may_log(by_user)
        {
            tracing::info!("version {} is available", for_log(&info.version));
        }
        result.map_err(|failure| self.log_failure("the check for updates", failure, by_user))
    }

    /// Installs the update that was shown last and restarts the app, if it is
    /// `version`, the one the user agreed to. Otherwise nothing is downloaded.
    /// On Windows, the plugin ends the app and this doesn't return.
    pub(crate) async fn install(&self, version: &str) -> Result<(), UpdateError> {
        let result = self.try_install(version).await;
        result.map_err(|failure| self.log_failure("the update", failure, true))
    }

    async fn try_check(&self, by_user: bool) -> Result<Option<UpdateInfo>, Failure> {
        if self.mode() == UpdateMode::Off {
            // The plugin isn't there, and asking it would panic.
            let cause = "this build doesn't update itself";
            return Err(Failure::new(UpdateError::Other, cause));
        }
        let mut running = self.begin(UpdateState::Checking)?;
        match self.find().await {
            Ok(found) => {
                let info = found.as_ref().map(UpdateInfo::new);
                if by_user || !running.then.is_failed_installation() {
                    // Both or neither, see `Inner::found`.
                    self.lock().found = found;
                    running.then = match &info {
                        Some(info) => UpdateState::Available(info.clone()),
                        None => UpdateState::Idle,
                    };
                }
                Ok(info)
            }
            Err(error) if by_user => Err(running.fail(error.into())),
            Err(error) => Err(error.into()),
        }
    }

    async fn find(&self) -> Result<Option<Update>, PluginError> {
        let options = &self.0.options;
        let https_only = options.https_only;
        self.0
            .app
            .updater_builder()
            .timeout(options.check_timeout)
            // For the download too. The plugin looks at the first address only,
            // and this is for every redirect.
            .configure_client(move |client| {
                if https_only {
                    client.https_only(true)
                } else {
                    // Only in tests, whose server is on this computer.
                    client.no_proxy()
                }
            })
            // Windows: the plugin's own hook hides the window before it starts
            // the installer. If that can't be started, the app goes on, and
            // would do so without a window. The hook does nothing else that this
            // app needs, and the process ends right after it anyway.
            .on_before_exit(|| {})
            .build()?
            .check()
            .await
    }

    async fn try_install(&self, version: &str) -> Result<(), Failure> {
        if self.mode() != UpdateMode::InPlace {
            // On Linux the plugin would ask for the user's password.
            let cause = "this build doesn't install updates";
            return Err(Failure::new(UpdateError::Other, cause));
        }
        let mut running = self.begin(UpdateState::Downloading { percent: None })?;
        let found = self.lock().found.clone();
        let Some(update) = found else {
            return Err(Failure::new(UpdateError::Other, "no update was found"));
        };
        if update.version != version {
            // An automatic check found a newer one after the page had read the
            // state. The user didn't agree to that one. The state goes back to
            // it, so the page shows it and the user can decide again.
            let cause = "the update changed after it was shown";
            return Err(Failure::new(UpdateError::Other, cause));
        }
        if !(self.0.options.can_be_replaced)() {
            let cause = "the app isn't in an app bundle";
            return Err(running.fail(Failure::new(UpdateError::Other, cause)));
        }
        let bytes = match self.download(&update).await {
            Ok(bytes) => bytes,
            Err(failure) => return Err(running.fail(failure)),
        };

        // On a thread of its own, because it waits for the disk and on macOS
        // perhaps for the administrator's password. `running` goes with it: the
        // installation goes on even if nobody waits for it any more.
        let updates = self.clone();
        tauri::async_runtime::spawn_blocking(move || -> Result<(), Failure> {
            updates.replace_app(&mut running, &update, &bytes)?;
            // Before the restart, and `then` is still `Installing`.
            drop(running);
            (updates.0.options.restart)(&updates.0.app);
            Ok(())
        })
        .await
        .unwrap_or_else(|_| Err(Failure::new(UpdateError::InstallFailed, "panic")))
    }

    /// Returns the file after the plugin has checked its signature and version.
    async fn download(&self, update: &Update) -> Result<Vec<u8>, Failure> {
        let options = &self.0.options;
        if options.https_only && !file_address_allowed(&update.download_url) {
            let cause = "the address of the file";
            return Err(Failure::new(UpdateError::Insecure, cause));
        }
        let mut update = update.clone();
        // The plugin doesn't keep the one of the check.
        update.timeout = Some(options.download_timeout);

        let too_large = AtomicBool::new(false);
        let mut received: u64 = 0;
        let mut download = pin!(update.download(
            |chunk, total| {
                received += chunk as u64;
                if received.max(total.unwrap_or(0)) > options.max_bytes {
                    too_large.store(true, Ordering::Relaxed);
                }
                self.set(UpdateState::Downloading {
                    percent: percent(received, total),
                });
            },
            || {},
        ));
        // The plugin can't be told to stop. So this looks after each step and
        // then drops the download, which closes the connection.
        poll_fn(|context| {
            let result = download.as_mut().poll(context);
            if too_large.load(Ordering::Relaxed) {
                return Poll::Ready(Err(Failure::new(UpdateError::TooLarge, "stopped")));
            }
            result.map_err(Failure::from)
        })
        .await
    }

    /// The last steps, after the download, in the order of the design.
    fn replace_app(
        &self,
        running: &mut Running<R>,
        update: &Update,
        bytes: &[u8],
    ) -> Result<(), Failure> {
        let options = &self.0.options;
        let Some(no_work) = (options.may_close)() else {
            // Nothing is wrong, so the update stays available.
            return Err(Failure::new(UpdateError::Other, "the app can't close now"));
        };

        // Without this, nobody would notice an installer that fails on Windows,
        // because the app has ended by then. So if it can't be saved, stop.
        let settings = self.0.app.state::<SettingsStore>();
        settings
            .update(|settings| settings.update_started = Some(update.version.clone()))
            .map_err(|error| {
                let cause = format!("the settings can't be saved, {}", error.kind());
                running.fail(Failure::new(UpdateError::InstallFailed, cause))
            })?;

        self.set(UpdateState::Installing);
        if self.may_log(true) {
            tracing::info!("installing version {}", for_log(&update.version));
        }
        // For a panic in the plugin.
        running.fail(Failure::new(UpdateError::InstallFailed, "panic"));
        if let Err(error) = (options.install)(update, bytes) {
            // The user is told now and not at the next start. If this fails,
            // they are told twice.
            let _ = settings.update(|settings| settings.update_started = None);
            return Err(running.fail(Failure::while_installing(error)));
        }
        // Nothing else may begin before the app has ended.
        running.then = UpdateState::Installing;
        // Never dropped: the restart would lose work that began now.
        mem::forget(no_work);
        Ok(())
    }

    fn begin(&self, state: UpdateState) -> Result<Running<R>, Failure> {
        let mut inner = self.lock();
        if inner.state.is_busy() {
            return Err(Failure::new(UpdateError::Busy, "something is running"));
        }
        let installing = state != UpdateState::Checking;
        let then = mem::replace(&mut inner.state, state);
        Ok(Running {
            updates: self.clone(),
            then,
            installing,
        })
    }

    fn set(&self, state: UpdateState) {
        self.lock().state = state;
    }

    /// No code that can panic runs while the lock is held, so what is in it is
    /// always whole.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The page can ask without end, and must not fill the log with that.
    fn may_log(&self, by_user: bool) -> bool {
        !by_user || self.0.page_lines.allows()
    }

    fn log_failure(&self, what: &str, failure: Failure, by_user: bool) -> UpdateError {
        let Failure { error, cause } = failure;
        // Busy is no failure of an update, and what is running logs its own.
        if error != UpdateError::Busy && self.may_log(by_user) {
            tracing::warn!("{what} failed: {error} ({cause})");
        }
        error
    }
}

/// Registers the updater if this build has one, and starts the automatic checks.
/// Nothing is installed while `may_close` says no.
pub(crate) fn start<R: Runtime>(app: &AppHandle<R>, may_close: Arc<MayClose>) -> tauri::Result<()> {
    let mode = mode(app.config(), Platform::current());
    if mode != UpdateMode::Off {
        app.plugin(tauri_plugin_updater::Builder::new().build())?;
    }
    let state = first_state(&app.state::<SettingsStore>(), &app.package_info().version);
    let updates = Updates::new(app, Options::new(mode, may_close), state);
    app.manage(updates.clone());
    #[cfg(feature = "update-test")]
    tracing::info!("{MARKER} {}", app.package_info().version);
    if mode != UpdateMode::Off {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let settings = app.state::<SettingsStore>();
            let check = || async {
                // The log and the state have the result.
                #[cfg(not(feature = "update-test"))]
                let _ = updates.check(false).await;
                #[cfg(feature = "update-test")]
                check_and_install(&updates).await;
            };
            let clock = OffsetDateTime::now_utc;
            let first = if cfg!(feature = "update-test") {
                Duration::ZERO
            } else {
                FIRST_LOOK
            };
            auto_check_loop(clock, first, LOOK_EVERY, &settings, check).await;
        });
    }
    Ok(())
}

/// The automatic check, and then what the button does. Nobody is there to press
/// it in the update test.
#[cfg(feature = "update-test")]
async fn check_and_install<R: Runtime>(updates: &Updates<R>) {
    let found = updates.check(false).await;
    if let Ok(Some(info)) = found
        && updates.mode() == UpdateMode::InPlace
    {
        // The log has the result.
        let _ = updates.install(&info.version).await;
    }
}

/// How this build updates itself. Only the release configuration has a key, so
/// a contributor's build never replaces itself with an official one.
pub(crate) fn mode(config: &Config, os: Platform) -> UpdateMode {
    let updater = config.plugins.0.get("updater");
    let key = updater
        .and_then(|updater| updater.get("pubkey"))
        .and_then(Value::as_str);
    if key.is_none_or(|key| key.trim().is_empty()) {
        return UpdateMode::Off;
    }
    match os {
        Platform::Linux => UpdateMode::Notice,
        Platform::Macos | Platform::Windows => UpdateMode::InPlace,
    }
}

/// Forgets the installation that an earlier start began, and returns whether it
/// didn't finish.
fn first_state(settings: &SettingsStore, running: &Version) -> UpdateState {
    let Some(started) = settings.get().update_started else {
        return UpdateState::Idle;
    };
    if let Err(error) = settings.update(|settings| settings.update_started = None) {
        tracing::warn!("the settings can't be saved: {}", error.kind());
    }
    if unfinished(Some(&started), running) {
        tracing::warn!("the last update didn't finish");
        UpdateState::Unfinished
    } else {
        UpdateState::Idle
    }
}

/// Whether an installation was started for a higher version than the running
/// one.
pub(crate) fn unfinished(started: Option<&str>, running: &Version) -> bool {
    started
        .and_then(|started| Version::parse(started).ok())
        .is_some_and(|started| started > *running)
}

/// Looks after `first` and then every `every` whether a check is due. Never
/// ends.
pub(crate) async fn auto_check_loop<F: Future<Output = ()>>(
    clock: impl Fn() -> OffsetDateTime,
    first: Duration,
    every: Duration,
    settings: &SettingsStore,
    check: impl Fn() -> F,
) {
    // Kept here too, because saving can fail, and then there would be a check
    // every hour.
    let mut last = None;
    tokio::time::sleep(first).await;
    loop {
        let now = clock();
        let saved = settings.get();
        if due(now, last.or(saved.last_auto_check), saved.auto_check) {
            last = Some(now);
            // Before the check, so that one that fails or crashes counts.
            if let Err(error) = settings.update(|settings| settings.last_auto_check = last) {
                tracing::warn!("the settings can't be saved: {}", error.kind());
            }
            check().await;
        }
        tokio::time::sleep(every).await;
    }
}

/// Whether it is time for an automatic check. A last one in the future means
/// that the clock was wrong, and waiting for that day could take years.
pub(crate) fn due(now: OffsetDateTime, last: Option<OffsetDateTime>, auto: bool) -> bool {
    auto && last.is_none_or(|last| last > now || now - last >= CHECK_EVERY)
}

/// Whether the plugin would replace the app and nothing else. Only macOS needs
/// the question.
fn can_be_replaced() -> bool {
    // The plugin asks the same function for the path.
    !cfg!(target_os = "macos")
        || tauri::utils::platform::current_exe().is_ok_and(|path| is_in_bundle(&path))
}

/// Whether the executable is in `<name>.app/Contents/MacOS/`. From any other
/// place, the plugin takes a folder around it for the app, and deletes what is
/// in there: for example all downloads.
fn is_in_bundle(executable: &Path) -> bool {
    let mut folders = executable.ancestors().skip(1);
    let mut is_next = |name: &str| {
        let folder = folders.next().and_then(Path::file_name);
        folder.is_some_and(|folder| folder == name)
    };
    is_next("MacOS")
        && is_next("Contents")
        && folders
            .next()
            .and_then(Path::extension)
            .is_some_and(|extension| extension == "app")
}

/// A version from the server for the log. It isn't signed and can be any length.
fn for_log(version: &str) -> String {
    one_line(version, MAX_VERSION_CHARS)
}

/// Looked at before the download, so that the user gets the right message. The
/// HTTP client would refuse the address too.
pub(crate) fn file_address_allowed(url: &Url) -> bool {
    url.scheme() == "https"
}

fn percent(received: u64, total: Option<u64>) -> Option<u8> {
    let total = total.filter(|total| *total > 0)?;
    let percent = received.min(total).saturating_mul(100) / total;
    u8::try_from(percent).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log;
    use crate::settings::Settings;
    use serde_json::json;
    use std::fs;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::process::{Command, Stdio};
    use std::sync::LazyLock;
    use std::sync::atomic::AtomicU64;
    use std::thread;
    use tauri::async_runtime::block_on;
    use tauri::test::{MockRuntime, mock_builder};
    use tauri::{App, Context};
    use tempfile::TempDir;
    use tokio::sync::Notify;
    use tokio::time::Instant;

    const RUNNING: &str = "1.2.3";
    const NEW: &str = "1.3.0";
    const OLD: &str = "1.0.0";
    const FILE: &[u8] = b"the new version of the app";
    const HOUR: Duration = Duration::from_secs(60 * 60);

    // Keys and signatures

    /// `FILE`, signed by Tauri's own command line with a new key.
    struct Signed {
        public_key: String,
        new: String,
        old: String,
        without_version: String,
        /// Like `new`, but with another key.
        other_key: String,
    }

    /// Made once per process. The private keys are gone after that.
    static SIGNED: LazyLock<Signed> = LazyLock::new(|| {
        let dir = tempfile::tempdir().unwrap();
        let generate = |name: &str| {
            let key = dir.path().join(name).to_str().unwrap().to_owned();
            signer(&dir, &["generate", "--ci", "--write-keys", &key]);
            key
        };
        let (key, other) = (generate("test.key"), generate("other.key"));

        let sign = |key: &str, name: &str, version: &[&str]| {
            let file = dir.path().join(name);
            fs::write(&file, FILE).unwrap();
            let mut args = vec!["sign", "--private-key-path", key, "--password", ""];
            args.extend(version);
            args.push(file.to_str().unwrap());
            signer(&dir, &args);
            fs::read_to_string(dir.path().join(format!("{name}.sig"))).unwrap()
        };
        let public_key = fs::read_to_string(dir.path().join("test.key.pub")).unwrap();
        Signed {
            public_key: public_key.trim().to_owned(),
            new: sign(&key, "new.bin", &["--app-version", NEW]),
            old: sign(&key, "old.bin", &["--app-version", OLD]),
            without_version: sign(&key, "without.bin", &[]),
            other_key: sign(&other, "other.bin", &["--app-version", NEW]),
        }
    });

    /// Runs `tauri signer`. Its output is never shown, because it can have a key
    /// in it.
    fn signer(dir: &TempDir, args: &[&str]) {
        let name = if cfg!(windows) { "tauri.cmd" } else { "tauri" };
        let command = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../node_modules/.bin")
            .join(name);
        assert!(
            command.exists(),
            "Tauri's command line is missing. Run `make desktop-test`, which installs it."
        );
        let mut process = Command::new(command);
        // A developer's own key must not be used.
        for (variable, _) in std::env::vars_os() {
            if variable.to_string_lossy().starts_with("TAURI_") {
                process.env_remove(variable);
            }
        }
        let output = process
            .arg("signer")
            .args(args)
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .output()
            .expect("Tauri's command line needs Node");
        assert!(
            output.status.success(),
            "`tauri signer {}` failed. Run `make desktop-test`, which installs the right version.",
            args[0]
        );
    }

    // The server

    enum Answer {
        File(Vec<u8>),
        /// Says that it sends this many bytes, sends 1000, and then nothing.
        Stalled(u64),
        /// Doesn't say how many, and never stops.
        Endless,
    }

    /// An HTTP server on this computer. It runs until the process ends.
    struct Server {
        address: String,
        requests: Arc<Mutex<Vec<String>>>,
    }

    impl Server {
        /// `answers` gets the server's address. If a path is there more than
        /// once, its answers are given in turn, and the last one from then on.
        /// What isn't in the list is 404.
        fn start(answers: impl FnOnce(&str) -> Vec<(&'static str, Answer)>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = format!("http://{}", listener.local_addr().unwrap());
            let answers = Arc::new(answers(&address));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let log = requests.clone();
            thread::spawn(move || {
                for stream in listener.incoming().map_while(Result::ok) {
                    let (answers, log) = (answers.clone(), log.clone());
                    thread::spawn(move || answer(stream, &answers, &log));
                }
            });
            Self { address, requests }
        }

        /// A server that offers this file.
        fn offer(version: &str, signature: &str, file: Answer) -> Self {
            Self::start(|address| {
                let manifest = manifest(address, version, signature);
                vec![("/latest.json", manifest), ("/file", file)]
            })
        }

        fn good() -> Self {
            Self::offer(NEW, &SIGNED.new, Answer::File(FILE.to_vec()))
        }

        fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    /// A `latest.json` that offers `/file` on the same server.
    fn manifest(address: &str, version: &str, signature: &str) -> Answer {
        let target = tauri_plugin_updater::target().unwrap();
        let manifest = json!({
            "version": version,
            "notes": "What is new",
            "platforms": {
                (target): { "url": format!("{address}/file"), "signature": signature },
            },
        });
        Answer::File(manifest.to_string().into_bytes())
    }

    fn answer(mut stream: TcpStream, answers: &[(&str, Answer)], log: &Mutex<Vec<String>>) {
        let reader = BufReader::new(stream.try_clone().unwrap());
        let mut lines = reader.lines().map_while(Result::ok);
        let Some(request) = lines.next() else { return };
        let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
        let earlier = {
            let mut log = log.lock().unwrap();
            let earlier = log.iter().filter(|other| **other == path).count();
            log.push(path.clone());
            earlier
        };
        // The rest of the request, up to the empty line.
        let _ = lines.find(|line| line.is_empty());

        // Errors are ignored: the client may go away at any time.
        let mut head = |status: &str, length: Option<u64>| {
            let length = length.map_or(String::new(), |n| format!("Content-Length: {n}\r\n"));
            let head = format!("HTTP/1.1 {status}\r\n{length}Connection: close\r\n\r\n");
            let _ = stream.write_all(head.as_bytes());
        };
        let of_path = answers.iter().filter(|(name, _)| *name == path);
        match of_path.take(earlier + 1).last() {
            None => head("404 Not Found", Some(0)),
            Some((_, Answer::File(content))) => {
                head("200 OK", Some(content.len() as u64));
                let _ = stream.write_all(content);
            }
            Some((_, Answer::Stalled(length))) => {
                head("200 OK", Some(*length));
                let _ = stream.write_all(&[b'x'; 1000]);
                // Until the client closes the connection.
                let _ = stream.read(&mut [0]);
            }
            Some((_, Answer::Endless)) => {
                head("200 OK", None);
                while stream.write_all(&[b'x'; 10_000]).is_ok() {}
            }
        }
    }

    /// An address where nothing answers. The system gives this port to nobody who
    /// asks for a free one. One that was free a moment ago could be that of another
    /// test's server by now.
    fn closed_address() -> String {
        "http://127.0.0.1:1".to_owned()
    }

    // The app

    /// The app's real configuration, which has no updater.
    fn mock_context() -> Context<MockRuntime> {
        let mut context: Context<MockRuntime> = tauri::generate_context!(test = true);
        context.package_info_mut().version = version(RUNNING);
        context
    }

    /// Whether the log ends with this line, which gives a reason in parentheses.
    /// With the `update-test` feature, the plugin's own error can follow the reason.
    fn ends_with_reason(text: &str, end: &str) -> bool {
        let start = end.strip_suffix(")\n").unwrap();
        let last = text.lines().next_back().unwrap_or_default();
        text.ends_with(end)
            || (cfg!(feature = "update-test") && last.contains(&format!("{start}; ")))
    }

    #[derive(Debug, PartialEq)]
    struct Installed {
        bytes: Vec<u8>,
        /// What the settings file said at that moment.
        started: Option<String>,
    }

    struct Test {
        app: App<MockRuntime>,
        updates: Updates<MockRuntime>,
        installed: Arc<Mutex<Vec<Installed>>>,
        restarts: Arc<AtomicU64>,
        config_dir: PathBuf,
        _dir: TempDir,
    }

    impl Test {
        /// The app's real configuration with an updater, and with an
        /// installation that is only recorded.
        fn new(address: &str, change: impl FnOnce(&mut Options<MockRuntime>)) -> Self {
            log::testing::install();
            let dir = tempfile::tempdir().unwrap();
            let config_dir = dir.path().join("config");

            let mut context = mock_context();
            let updater = json!({
                "pubkey": SIGNED.public_key,
                "endpoints": [format!("{address}/latest.json")],
                "requireSignedVersion": true,
                // The plugin's own rule for the first address. Ours is
                // `https_only`.
                "dangerousInsecureTransportProtocol": true,
            });
            let plugins = &mut context.config_mut().plugins.0;
            plugins.insert("updater".to_owned(), updater);
            let app = mock_builder().build(context).unwrap();
            let plugin = tauri_plugin_updater::Builder::new().build();
            app.handle().plugin(plugin).unwrap();
            app.manage(SettingsStore::open(&config_dir));

            let installed = Arc::new(Mutex::new(Vec::new()));
            let restarts = Arc::new(AtomicU64::new(0));
            let mut options = Options::new(UpdateMode::InPlace, no_work());
            options.https_only = false;
            // The test program isn't in an app bundle.
            options.can_be_replaced = || true;
            options.install = Box::new({
                let (installed, config_dir) = (installed.clone(), config_dir.clone());
                move |_, bytes| {
                    installed.lock().unwrap().push(Installed {
                        bytes: bytes.to_vec(),
                        started: SettingsStore::open(&config_dir).get().update_started,
                    });
                    Ok(())
                }
            });
            options.restart = Box::new({
                let restarts = restarts.clone();
                move |_| {
                    restarts.fetch_add(1, Ordering::Relaxed);
                }
            });
            change(&mut options);
            let updates = Updates::new(app.handle(), options, UpdateState::Idle);
            log::testing::take();
            Self {
                app,
                updates,
                installed,
                restarts,
                config_dir,
                _dir: dir,
            }
        }

        fn check(&self) -> Result<Option<UpdateInfo>, UpdateError> {
            block_on(self.updates.check(true))
        }

        /// Installs what was found, as the page does after it showed it.
        fn install(&self) -> Result<(), UpdateError> {
            let found = self
                .updates
                .lock()
                .found
                .as_ref()
                .map(|update| update.version.clone());
            // Without one, the version doesn't matter: nothing can be installed.
            self.install_version(&found.unwrap_or_else(|| NEW.to_owned()))
        }

        fn install_version(&self, version: &str) -> Result<(), UpdateError> {
            block_on(self.updates.install(version))
        }

        /// The settings in the file.
        fn saved(&self) -> Settings {
            SettingsStore::open(&self.config_dir).get()
        }

        /// Finds the update, and then installing it must fail with `error`, with
        /// `cause` in the log and nothing changed.
        fn assert_refused(&self, error: UpdateError, cause: &str) {
            assert_eq!(self.check(), Ok(Some(info())));
            log::testing::take();
            assert_eq!(self.install(), Err(error.clone()));
            let text = log::testing::take();
            let end = format!("the update failed: {error} ({cause})\n");
            assert!(ends_with_reason(&text, &end), "{text}");
            assert_eq!(self.updates.state(), failed_installation(error));
            self.assert_not_installed();
        }

        fn assert_not_installed(&self) {
            assert!(self.installed.lock().unwrap().is_empty());
            assert_eq!(self.restarts.load(Ordering::Relaxed), 0);
            assert_eq!(self.saved().update_started, None);
        }

        /// Installing works. The positive control of the refusals.
        fn assert_installs(&self) {
            assert_eq!(self.check(), Ok(Some(info())));
            assert_eq!(self.install(), Ok(()));
            let expected = Installed {
                bytes: FILE.to_vec(),
                // Saved before the installation began.
                started: Some(NEW.to_owned()),
            };
            assert_eq!(*self.installed.lock().unwrap(), [expected]);
            assert_eq!(self.restarts.load(Ordering::Relaxed), 1);
            assert_eq!(self.saved().update_started.as_deref(), Some(NEW));
        }
    }

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    fn failed_check(error: UpdateError) -> UpdateState {
        UpdateState::Failed {
            error,
            installing: false,
        }
    }

    fn failed_installation(error: UpdateError) -> UpdateState {
        UpdateState::Failed {
            error,
            installing: true,
        }
    }

    fn info() -> UpdateInfo {
        UpdateInfo {
            version: NEW.to_owned(),
            notes: Some("What is new".to_owned()),
        }
    }

    fn noon() -> OffsetDateTime {
        // 2026-12-03T12:00:00Z
        OffsetDateTime::from_unix_timestamp(1_796_299_200).unwrap()
    }

    // The rules

    #[test]
    fn due_after_a_day() {
        let ago = |minutes| Some(noon() - time::Duration::minutes(minutes));
        assert!(due(noon(), None, true));
        assert!(!due(noon(), ago(0), true));
        assert!(!due(noon(), ago(24 * 60 - 1), true));
        assert!(due(noon(), ago(24 * 60), true));
        // The clock was wrong at the last check.
        assert!(due(noon(), ago(-1), true));
        for last in [None, ago(24 * 60), ago(-1)] {
            assert!(!due(noon(), last, false));
        }
    }

    #[test]
    fn unfinished_only_when_lower() {
        let unfinished = |running| unfinished(Some("0.2.0"), &version(running));
        assert!(unfinished("0.1.0"));
        assert!(!unfinished("0.2.0"));
        assert!(!unfinished("0.3.0"));
        for unreadable in [None, Some(""), Some("new"), Some("0.2")] {
            assert!(!super::unfinished(unreadable, &version("0.1.0")));
        }
    }

    #[test]
    fn started_is_cleared_at_start() {
        log::testing::install();
        for (running, expected) in [
            ("0.1.0", UpdateState::Unfinished),
            ("0.2.0", UpdateState::Idle),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let settings = SettingsStore::open(dir.path());
            let started = Some("0.2.0".to_owned());
            settings.update(|s| s.update_started = started).unwrap();

            assert_eq!(first_state(&settings, &version(running)), expected);
            assert_eq!(SettingsStore::open(dir.path()).get().update_started, None);
            // It is said once.
            let again = first_state(&settings, &version(running));
            assert_eq!(again, UpdateState::Idle);
        }
    }

    #[test]
    fn file_address_must_be_https() {
        let allowed = |address: &str| file_address_allowed(&address.parse().unwrap());
        assert!(allowed("https://example.com/file"));
        assert!(allowed("HTTPS://example.com/file"));
        for address in [
            "http://example.com/file",
            "http://127.0.0.1/file",
            "ftp://example.com/file",
            "file:///file",
            "data:,file",
        ] {
            assert!(!allowed(address), "{address}");
        }
    }

    #[test]
    fn only_an_app_bundle_is_replaced() {
        let in_bundle = |path: &str| is_in_bundle(Path::new(path));
        assert!(in_bundle(
            "/Applications/signxline.app/Contents/MacOS/signxline-desktop"
        ));
        assert!(in_bundle("/Users/a/My apps/new name.app/Contents/MacOS/x"));
        for path in [
            "",
            "/",
            "x",
            "/Users/a/Downloads/x",
            "/MacOS/x",
            "/Contents/MacOS/x",
            "/Users/a/Contents/MacOS/x",
            "/Users/a/.app/Contents/MacOS/x",
            "/Users/a/signxline.app/x",
            "/Users/a/signxline.app/MacOS/x",
            "/Users/a/signxline.app/Contents/x",
            "/Users/a/signxline.app/Contents/Resources/x",
            // The plugin would take `Contents` for the app.
            "/Users/a/signxline.app/Contents/MacOS/folder/x",
            "/Users/a/signxline.app/Contents/MacOS/../x",
            "/Users/a/signxline.app/Contents/MacOS",
        ] {
            assert!(!in_bundle(path), "{path}");
        }
    }

    #[test]
    fn percent_is_never_above_100() {
        assert_eq!(percent(0, Some(300)), Some(0));
        assert_eq!(percent(299, Some(300)), Some(99));
        assert_eq!(percent(300, Some(300)), Some(100));
        assert_eq!(percent(400, Some(300)), Some(100));
        assert_eq!(percent(1, Some(0)), None);
        assert_eq!(percent(1, None), None);
    }

    /// `src/api.ts` has the same names.
    #[test]
    fn states_have_fixed_names() {
        for (state, expected) in [
            (UpdateState::Idle, json!({ "state": "idle" })),
            (UpdateState::Checking, json!({ "state": "checking" })),
            (
                UpdateState::Available(info()),
                json!({ "state": "available", "version": NEW, "notes": "What is new" }),
            ),
            (
                UpdateState::Downloading { percent: Some(5) },
                json!({ "state": "downloading", "percent": 5 }),
            ),
            (UpdateState::Installing, json!({ "state": "installing" })),
            (UpdateState::Unfinished, json!({ "state": "unfinished" })),
            (
                failed_check(UpdateError::Offline),
                json!({ "state": "failed", "error": { "kind": "offline" } }),
            ),
            (
                failed_installation(UpdateError::BadSignature),
                json!({ "state": "failed", "error": { "kind": "badSignature" } }),
            ),
            (
                failed_installation(UpdateError::AppMoved("/a/b".into())),
                json!({ "state": "failed", "error": { "kind": "appMoved", "path": "/a/b" } }),
            ),
        ] {
            assert_eq!(serde_json::to_value(state).unwrap(), expected);
        }
    }

    // The configuration

    fn base_config() -> Value {
        serde_json::from_str(include_str!("../tauri.conf.json")).unwrap()
    }

    fn release_config() -> Value {
        serde_json::from_str(include_str!("../tauri.release.conf.json")).unwrap()
    }

    /// Merges as Tauri does (RFC 7396).
    fn merge(target: &mut Value, patch: &Value) {
        let Value::Object(patch) = patch else {
            *target = patch.clone();
            return;
        };
        if !target.is_object() {
            *target = json!({});
        }
        let target = target.as_object_mut().unwrap();
        for (name, value) in patch {
            if value.is_null() {
                target.remove(name);
            } else {
                merge(target.entry(name).or_insert(Value::Null), value);
            }
        }
    }

    /// The configuration of a release with this key.
    fn release_with_key(key: &str) -> Config {
        let mut config = base_config();
        merge(&mut config, &release_config());
        config["plugins"]["updater"]["pubkey"] = json!(key);
        serde_json::from_value(config).unwrap()
    }

    #[test]
    fn no_updater_without_release_config() {
        let base: Config = serde_json::from_value(base_config()).unwrap();
        for os in [Platform::Linux, Platform::Macos, Platform::Windows] {
            assert_eq!(mode(&base, os), UpdateMode::Off);
            assert_eq!(mode(&release_with_key(""), os), UpdateMode::Off);
            assert_eq!(mode(&release_with_key(" \n"), os), UpdateMode::Off);
        }
        let release = release_with_key("a key");
        assert_eq!(mode(&release, Platform::Macos), UpdateMode::InPlace);
        assert_eq!(mode(&release, Platform::Windows), UpdateMode::InPlace);
        assert_eq!(mode(&release, Platform::Linux), UpdateMode::Notice);
    }

    #[test]
    fn release_config_is_strict() {
        let mut config = release_config();
        let updater = &mut config["plugins"]["updater"];
        // The maintainer fills it in.
        assert!(updater["pubkey"].is_string());
        updater["pubkey"] = json!("");
        // Everything is compared, so there is no `dangerous…` option and no
        // `allowDowngrades`, in any spelling.
        let expected = json!({
            "$schema": "../node_modules/@tauri-apps/cli/config.schema.json",
            "plugins": {
                "updater": {
                    "pubkey": "",
                    "endpoints": [
                        "https://github.com/occupysaas/signxline/releases/download/desktop-stable/latest.json",
                    ],
                    "requireSignedVersion": true,
                    "windows": { "installMode": "passive" },
                },
            },
            "bundle": {
                "windows": {
                    "signCommand": {
                        "cmd": "powershell",
                        "args": [
                            "-NoProfile",
                            "-NonInteractive",
                            "-ExecutionPolicy",
                            "Bypass",
                            "-File",
                            "../release/sign-windows.ps1",
                            "%1",
                        ],
                    },
                },
            },
        });
        assert_eq!(config, expected);

        // The plugin understands it that way too.
        let updater = config["plugins"]["updater"].clone();
        let updater: tauri_plugin_updater::Config = serde_json::from_value(updater).unwrap();
        assert!(updater.require_signed_version);
        assert!(!updater.allow_downgrades);
        assert!(!updater.dangerous_insecure_transport_protocol);
        assert!(!updater.dangerous_accept_invalid_certs);
        assert!(!updater.dangerous_accept_invalid_hostnames);
    }

    #[test]
    fn app_uses_the_strict_options() {
        let options: Options<MockRuntime> = Options::new(UpdateMode::InPlace, no_work());
        // Off in the build for the update test, and in no other.
        assert_eq!(options.https_only, !cfg!(feature = "update-test"));
        assert_eq!(options.check_timeout.as_secs(), 30);
        assert_eq!(options.download_timeout.as_secs(), 1800);
        assert_eq!(options.max_bytes, 300_000_000);
    }

    // The automatic check

    /// Runs the loop for a time, beside `meanwhile`. Returns the seconds from
    /// the start at which it checked.
    async fn checks(
        settings: &SettingsStore,
        time: Duration,
        meanwhile: impl Future<Output = ()>,
    ) -> Vec<u64> {
        let start = Instant::now();
        let times = Mutex::new(Vec::new());
        let running = auto_check_loop(
            || noon() + start.elapsed(),
            FIRST_LOOK,
            LOOK_EVERY,
            settings,
            || async { times.lock().unwrap().push(start.elapsed().as_secs()) },
        );
        let both = async { tokio::join!(running, meanwhile) };
        assert!(tokio::time::timeout(time, both).await.is_err());
        times.into_inner().unwrap()
    }

    fn settings() -> (TempDir, SettingsStore) {
        log::testing::install();
        let dir = tempfile::tempdir().unwrap();
        let settings = SettingsStore::open(dir.path());
        (dir, settings)
    }

    #[tokio::test(start_paused = true)]
    async fn first_look_is_after_the_start() {
        let (_dir, store) = settings();
        let none: [u64; 0] = [];
        let before = FIRST_LOOK - Duration::from_millis(100);
        assert_eq!(checks(&store, before, async {}).await, none);
        let after = FIRST_LOOK + Duration::from_millis(100);
        assert_eq!(checks(&store, after, async {}).await, [5]);
    }

    #[tokio::test(start_paused = true)]
    async fn looks_again_after_an_hour() {
        let (_dir, store) = settings();
        store.update(|s| s.auto_check = false).unwrap();
        let switch_on = async {
            tokio::time::sleep(HOUR / 2).await;
            store.update(|s| s.auto_check = true).unwrap();
        };
        let times = checks(&store, 3 * HOUR, switch_on).await;
        assert_eq!(times, [5 + 3600]);
    }

    #[tokio::test(start_paused = true)]
    async fn checks_again_after_a_day() {
        let (_dir, store) = settings();
        let times = checks(&store, 50 * HOUR, async {}).await;
        assert_eq!(times, [5, 5 + 24 * 3600, 5 + 48 * 3600]);
    }

    #[tokio::test(start_paused = true)]
    async fn switching_off_stops_it_while_it_runs() {
        let (_dir, store) = settings();
        let switch_off = async {
            tokio::time::sleep(30 * HOUR).await;
            store.update(|s| s.auto_check = false).unwrap();
        };
        let times = checks(&store, 100 * HOUR, switch_off).await;
        assert_eq!(times, [5, 5 + 24 * 3600]);
    }

    #[tokio::test(start_paused = true)]
    async fn settings_that_cannot_be_saved_do_not_cause_more_checks() {
        log::testing::install();
        let store = SettingsStore::without_folder();
        let times = checks(&store, 30 * HOUR, async {}).await;
        assert_eq!(times, [5, 5 + 24 * 3600]);
    }

    #[test]
    fn failed_check_counts() {
        let test = Test::new(&closed_address(), |_| {});
        let settings = test.app.state::<SettingsStore>();
        block_on(async {
            let done = Notify::new();
            let running = auto_check_loop(noon, Duration::ZERO, HOUR, &settings, || async {
                // Already saved, so a crash counts too.
                assert_eq!(test.saved().last_auto_check, Some(noon()));
                let result = test.updates.check(false).await;
                assert_eq!(result, Err(UpdateError::Offline));
                done.notify_one();
            });
            tokio::select! {
                () = running => unreachable!(),
                () = done.notified() => {}
            }
        });
        assert_eq!(test.saved().last_auto_check, Some(noon()));
    }

    #[test]
    fn manual_check_does_not_move_the_automatic_one() {
        let server = Server::good();
        let test = Test::new(&server.address, |_| {});
        let settings = test.app.state::<SettingsStore>();
        settings
            .update(|s| s.last_auto_check = Some(noon()))
            .unwrap();
        assert_eq!(test.check(), Ok(Some(info())));
        assert_eq!(test.saved().last_auto_check, Some(noon()));
    }

    #[test]
    fn automatic_failure_is_only_logged() {
        let test = Test::new(&closed_address(), |_| {});
        let result = block_on(test.updates.check(false));
        assert_eq!(result, Err(UpdateError::Offline));
        assert_eq!(test.updates.state(), UpdateState::Idle);
        let text = log::testing::take();
        let end = "the check for updates failed: Offline (Reqwest, not connected)\n";
        assert!(text.contains(" WARN "), "{text}");
        assert!(ends_with_reason(&text, end), "{text}");
        // The plugin's own error has the address in it. So only a build for the
        // update test may log that one.
        #[cfg(not(feature = "update-test"))]
        assert!(!text.contains("127.0.0.1"), "{text}");
    }

    #[test]
    fn manual_failure_is_shown() {
        let test = Test::new(&closed_address(), |_| {});
        let error = UpdateError::Offline;
        assert_eq!(test.check(), Err(error.clone()));
        assert_eq!(test.updates.state(), failed_check(error));
    }

    #[test]
    fn automatic_check_does_not_hide_a_failed_installation() {
        let server = Server::good();
        for problem in [
            UpdateState::Unfinished,
            failed_installation(UpdateError::AppMoved("/a/b".into())),
            failed_installation(UpdateError::Offline),
        ] {
            let test = Test::new(&server.address, |_| {});
            test.updates.set(problem.clone());
            assert_eq!(block_on(test.updates.check(false)), Ok(Some(info())));
            assert_eq!(test.updates.state(), problem);
            // What isn't shown can't be installed.
            assert!(test.updates.lock().found.is_none());
            // The user's own check replaces it.
            assert_eq!(test.check(), Ok(Some(info())));
            assert_eq!(test.updates.state(), UpdateState::Available(info()));
            assert!(test.updates.lock().found.is_some());
        }
    }

    #[test]
    fn automatic_check_replaces_everything_else() {
        let server = Server::good();
        for state in [UpdateState::Idle, failed_check(UpdateError::Offline)] {
            let test = Test::new(&server.address, |_| {});
            test.updates.set(state);
            assert_eq!(block_on(test.updates.check(false)), Ok(Some(info())));
            assert_eq!(test.updates.state(), UpdateState::Available(info()));
            assert!(test.updates.lock().found.is_some());
        }

        // The same with a check that really failed.
        let server = Server::start(|address| {
            vec![
                ("/latest.json", Answer::File(b"not JSON".to_vec())),
                ("/latest.json", manifest(address, NEW, &SIGNED.new)),
            ]
        });
        let test = Test::new(&server.address, |_| {});
        assert_eq!(test.check(), Err(UpdateError::Other));
        assert_eq!(test.updates.state(), failed_check(UpdateError::Other));
        assert_eq!(block_on(test.updates.check(false)), Ok(Some(info())));
        assert_eq!(test.updates.state(), UpdateState::Available(info()));
    }

    #[test]
    fn retry_installs_the_version_that_was_shown() {
        let server = Server::start(|address| {
            vec![
                ("/latest.json", manifest(address, NEW, &SIGNED.new)),
                ("/latest.json", manifest(address, "1.4.0", &SIGNED.new)),
                ("/file", Answer::File(b"broken".to_vec())),
                ("/file", Answer::File(FILE.to_vec())),
            ]
        });
        let test = Test::new(&server.address, |_| {});
        test.assert_refused(UpdateError::BadSignature, "Minisign");

        let newer = block_on(test.updates.check(false)).unwrap().unwrap();
        assert_eq!(newer.version, "1.4.0");
        let failed = failed_installation(UpdateError::BadSignature);
        assert_eq!(test.updates.state(), failed);

        assert_eq!(test.install(), Ok(()));
        let expected = Installed {
            bytes: FILE.to_vec(),
            started: Some(NEW.to_owned()),
        };
        assert_eq!(*test.installed.lock().unwrap(), [expected]);
    }

    // Checking

    #[test]
    fn newer_version_is_found() {
        let server = Server::good();
        let test = Test::new(&server.address, |_| {});
        assert_eq!(test.check(), Ok(Some(info())));
        assert_eq!(test.updates.state(), UpdateState::Available(info()));
        // Nothing is downloaded before the user says so.
        assert_eq!(server.requests(), ["/latest.json"]);
        let text = log::testing::take();
        assert!(text.ends_with("version 1.3.0 is available\n"), "{text}");
    }

    #[test]
    fn long_version_is_cut_in_the_log() {
        let long = format!("1.3.0-{}", "a".repeat(1000));
        let short = format!("1.3.0-{}", "a".repeat(58));
        let file = Answer::File(FILE.to_vec());
        let server = Server::offer(&long, &SIGNED.new, file);
        let test = Test::new(&server.address, |_| {});
        assert_eq!(test.check().unwrap().unwrap().version, long);
        let text = log::testing::take();
        let end = format!(" version {short} is available\n");
        assert!(text.ends_with(&end), "{text}");

        // Called here and not by `install`, whose thread has its own lines.
        let updates = &test.updates;
        let update = updates.lock().found.clone().unwrap();
        let state = UpdateState::Downloading { percent: None };
        let mut running = updates.begin(state).unwrap();
        updates.replace_app(&mut running, &update, FILE).unwrap();
        let text = log::testing::take();
        let end = format!(" installing version {short}\n");
        assert!(text.ends_with(&end), "{text}");
    }

    #[test]
    fn same_and_older_are_not() {
        for version in [RUNNING, "1.2.2", OLD] {
            let file = Answer::File(FILE.to_vec());
            let server = Server::offer(version, &SIGNED.old, file);
            let test = Test::new(&server.address, |_| {});
            assert_eq!(test.check(), Ok(None), "{version}");
            assert_eq!(test.updates.state(), UpdateState::Idle);
            assert_eq!(server.requests(), ["/latest.json"]);
            // So there is nothing to install.
            assert_eq!(test.install(), Err(UpdateError::Other));
            assert_eq!(test.updates.state(), UpdateState::Idle);
            test.assert_not_installed();
        }
    }

    #[test]
    fn http_manifest_is_refused() {
        let server = Server::good();
        let test = Test::new(&server.address, |options| options.https_only = true);
        assert_eq!(test.check(), Err(UpdateError::Insecure));
        let text = log::testing::take();
        let end = "Insecure (Reqwest, not HTTPS)\n";
        assert!(ends_with_reason(&text, end), "{text}");
        assert!(server.requests().is_empty());

        // Without the rule, the same server is asked.
        let test = Test::new(&server.address, |_| {});
        assert_eq!(test.check(), Ok(Some(info())));
        assert_eq!(server.requests(), ["/latest.json"]);
    }

    #[test]
    fn bad_answers_are_not_offline() {
        let missing = Server::start(|_| vec![]);
        let page = Answer::File(b"<html>Please log in</html>".to_vec());
        let page = Server::start(|_| vec![("/latest.json", page)]);
        for (server, cause) in [(missing, "ReleaseNotFound"), (page, "Reqwest, not JSON")] {
            let test = Test::new(&server.address, |_| {});
            assert_eq!(test.check(), Err(UpdateError::Other));
            let text = log::testing::take();
            let end = format!("Other ({cause})\n");
            assert!(ends_with_reason(&text, &end), "{text}");
        }
    }

    #[test]
    fn slow_server_times_out() {
        // Long enough for the request to arrive on a slow computer.
        let short = Duration::from_secs(1);
        let server = Server::start(|_| vec![("/latest.json", Answer::Stalled(5000))]);
        let test = Test::new(&server.address, |options| options.check_timeout = short);
        assert_eq!(test.check(), Err(UpdateError::Offline));
        let text = log::testing::take();
        let end = "Offline (Reqwest, timed out)\n";
        assert!(ends_with_reason(&text, end), "{text}");
        assert_eq!(server.requests(), ["/latest.json"]);

        // The download has its own limit.
        let server = Server::offer(NEW, &SIGNED.new, Answer::Stalled(5000));
        let test = Test::new(&server.address, |options| options.download_timeout = short);
        test.assert_refused(UpdateError::Offline, "Reqwest, timed out");
        assert_eq!(server.requests(), ["/latest.json", "/file"]);
    }

    // Installing

    #[test]
    fn update_is_installed() {
        let server = Server::good();
        let test = Test::new(&server.address, |_| {});
        test.assert_installs();
        assert_eq!(server.requests(), ["/latest.json", "/file"]);
        // Nothing else begins until the app has ended.
        assert_eq!(test.updates.state(), UpdateState::Installing);
        assert_eq!(test.check(), Err(UpdateError::Busy));
        assert_eq!(test.install(), Err(UpdateError::Busy));
        assert_eq!(test.updates.state(), UpdateState::Installing);
    }

    /// An automatic check can find a newer version between the page's last look
    /// and the click.
    #[test]
    fn only_the_version_that_was_shown_is_installed() {
        let server = Server::good();
        let test = Test::new(&server.address, |_| {});
        assert_eq!(test.check(), Ok(Some(info())));
        log::testing::take();
        assert_eq!(test.install_version("1.4.0"), Err(UpdateError::Other));
        let text = log::testing::take();
        let end = "the update failed: Other (the update changed after it was shown)\n";
        assert!(ends_with_reason(&text, end), "{text}");
        // The page shows the update again. Nothing was downloaded.
        assert_eq!(test.updates.state(), UpdateState::Available(info()));
        assert_eq!(server.requests(), ["/latest.json"]);
        test.assert_not_installed();
        let found = test
            .updates
            .lock()
            .found
            .as_ref()
            .map(|update| update.version.clone());
        assert_eq!(found.as_deref(), Some(NEW));

        // The version that was shown is installed.
        assert_eq!(test.install_version(NEW), Ok(()));
        let expected = Installed {
            bytes: FILE.to_vec(),
            started: Some(NEW.to_owned()),
        };
        assert_eq!(*test.installed.lock().unwrap(), [expected]);
        assert_eq!(server.requests(), ["/latest.json", "/file"]);
    }

    #[test]
    fn install_is_refused_on_linux() {
        let server = Server::good();
        let on = |os| {
            Test::new(&server.address, |options| {
                options.mode = mode(&release_with_key("a key"), os);
            })
        };
        let test = on(Platform::Linux);
        assert_eq!(test.check(), Ok(Some(info())));
        log::testing::take();
        assert_eq!(test.install(), Err(UpdateError::Other));
        let text = log::testing::take();
        let end = "Other (this build doesn't install updates)\n";
        assert!(text.ends_with(end), "{text}");
        assert_eq!(test.updates.state(), UpdateState::Available(info()));
        assert_eq!(server.requests(), ["/latest.json"]);
        test.assert_not_installed();

        on(Platform::Macos).assert_installs();
        on(Platform::Windows).assert_installs();
    }

    #[test]
    fn nothing_works_without_an_updater() {
        let server = Server::good();
        let test = Test::new(&server.address, |options| options.mode = UpdateMode::Off);
        assert_eq!(test.check(), Err(UpdateError::Other));
        assert_eq!(test.install(), Err(UpdateError::Other));
        assert_eq!(test.updates.state(), UpdateState::Idle);
        assert!(server.requests().is_empty());
        test.assert_not_installed();
    }

    #[test]
    fn http_file_is_refused() {
        let server = Server::good();
        let lenient = Test::new(&server.address, |_| {});
        assert_eq!(lenient.check(), Ok(Some(info())));

        // The client of this update allows HTTP. So only our own look at the
        // address is left to refuse it.
        let strict = Test::new(&server.address, |options| options.https_only = true);
        strict.updates.lock().found = lenient.updates.lock().found.clone();
        assert_eq!(strict.install(), Err(UpdateError::Insecure));
        let text = log::testing::take();
        let end = "Insecure (the address of the file)\n";
        assert!(text.ends_with(end), "{text}");
        assert_eq!(server.requests(), ["/latest.json"]);
        strict.assert_not_installed();

        assert_eq!(lenient.install(), Ok(()));
        assert_eq!(server.requests(), ["/latest.json", "/file"]);
    }

    #[test]
    fn too_large_is_stopped() {
        let limit = |most: u64| move |options: &mut Options<MockRuntime>| options.max_bytes = most;

        let server = Server::offer(NEW, &SIGNED.new, Answer::Endless);
        let test = Test::new(&server.address, limit(1_000_000));
        test.assert_refused(UpdateError::TooLarge, "stopped");

        // If the server says so, nobody waits for the rest.
        let server = Server::offer(NEW, &SIGNED.new, Answer::Stalled(1_000_001));
        let test = Test::new(&server.address, limit(1_000_000));
        test.assert_refused(UpdateError::TooLarge, "stopped");

        let server = Server::good();
        let size = FILE.len() as u64;
        let test = Test::new(&server.address, limit(size - 1));
        test.assert_refused(UpdateError::TooLarge, "stopped");
        Test::new(&server.address, limit(size)).assert_installs();
    }

    #[test]
    fn changed_file_is_bad_signature() {
        let mut changed = FILE.to_vec();
        changed[0] ^= 1;
        let server = Server::offer(NEW, &SIGNED.new, Answer::File(changed));
        let test = Test::new(&server.address, |_| {});
        test.assert_refused(UpdateError::BadSignature, "Minisign");
        // `update_is_installed` has the same file unchanged.
    }

    #[test]
    fn signature_of_another_key_is_refused() {
        let file = Answer::File(FILE.to_vec());
        let server = Server::offer(NEW, &SIGNED.other_key, file);
        let test = Test::new(&server.address, |_| {});
        test.assert_refused(UpdateError::BadSignature, "Minisign");
    }

    #[test]
    fn signature_without_version_is_refused() {
        let file = Answer::File(FILE.to_vec());
        let server = Server::offer(NEW, &SIGNED.without_version, file);
        let test = Test::new(&server.address, |_| {});
        test.assert_refused(UpdateError::BadSignature, "MissingSignedVersion");
    }

    #[test]
    fn old_file_under_a_new_number_is_refused() {
        let file = Answer::File(FILE.to_vec());
        let server = Server::offer(NEW, &SIGNED.old, file);
        let test = Test::new(&server.address, |_| {});
        test.assert_refused(UpdateError::BadSignature, "SignedVersionMismatch");
    }

    /// What `verify.mjs`, which checks a release, says about this file and
    /// signature.
    fn release_script(file: &[u8], signature: &str) -> Result<(), String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        fs::write(&path, file).unwrap();
        fs::write(dir.path().join("file.sig"), signature).unwrap();
        let path = path.to_str().unwrap();
        let output = Command::new("node")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../release/verify.mjs"))
            .args(["--pubkey", &SIGNED.public_key, "--version", NEW, path])
            .stdin(Stdio::null())
            .output()
            .expect("the release scripts need Node");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        if output.status.success() {
            // Shows that the check ran.
            assert_eq!(stdout, format!("ok: {path}\n"));
            return Ok(());
        }
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        let message = stderr.strip_prefix(&format!("{path}: "));
        Err(message.expect(&stderr).trim_end().to_owned())
    }

    /// The release is checked by a script and not by the plugin, so both must
    /// accept and refuse the same files.
    #[test]
    fn release_script_and_app_agree() {
        let app = |file: &[u8], signature: &str| {
            let server = Server::offer(NEW, signature, Answer::File(file.to_vec()));
            Test::new(&server.address, |_| {})
        };
        app(FILE, &SIGNED.new).assert_installs();
        assert_eq!(release_script(FILE, &SIGNED.new), Ok(()));

        let mut changed = FILE.to_vec();
        changed[0] ^= 1;
        for (file, signature, cause, message) in [
            (
                changed.as_slice(),
                &SIGNED.new,
                "Minisign",
                "the file is not what was signed",
            ),
            (
                FILE,
                &SIGNED.old,
                "SignedVersionMismatch",
                "signed for version 1.0.0, not 1.3.0",
            ),
            (
                FILE,
                &SIGNED.without_version,
                "MissingSignedVersion",
                "signed without a version",
            ),
            (
                FILE,
                &SIGNED.other_key,
                "Minisign",
                "signed with another key",
            ),
        ] {
            app(file, signature).assert_refused(UpdateError::BadSignature, cause);
            assert_eq!(release_script(file, signature), Err(message.to_owned()));
        }
    }

    #[test]
    fn nothing_is_downloaded_if_the_app_cannot_be_replaced() {
        let server = Server::good();
        let test = Test::new(&server.address, |options| {
            options.can_be_replaced = || false;
        });
        test.assert_refused(UpdateError::Other, "the app isn't in an app bundle");
        assert_eq!(server.requests(), ["/latest.json"]);
    }

    /// As if there were never any unsaved work.
    fn no_work() -> Arc<MayClose> {
        Arc::new(|| Some(Box::new(())))
    }

    /// The test program isn't in an app bundle, and only macOS cares.
    #[test]
    fn only_macos_needs_an_app_bundle() {
        let options: Options<MockRuntime> = Options::new(UpdateMode::InPlace, no_work());
        assert_eq!((options.can_be_replaced)(), !cfg!(target_os = "macos"));
    }

    #[test]
    fn nothing_is_installed_while_the_app_may_not_close() {
        let server = Server::good();
        let test = Test::new(&server.address, |options| {
            options.may_close = Arc::new(|| None)
        });
        assert_eq!(test.check(), Ok(Some(info())));
        assert_eq!(test.install(), Err(UpdateError::Other));
        // The question comes after the download.
        assert_eq!(server.requests(), ["/latest.json", "/file"]);
        // It can be tried again.
        assert_eq!(test.updates.state(), UpdateState::Available(info()));
        test.assert_not_installed();
    }

    /// New work may begin again only if the app isn't replaced.
    #[test]
    fn work_is_kept_away_until_the_restart() {
        for fails in [true, false] {
            let server = Server::good();
            let guard = Arc::new(());
            let given = guard.clone();
            let test = Test::new(&server.address, |options| {
                options.may_close = Arc::new(move || Some(Box::new(given.clone())));
                if fails {
                    options.install = Box::new(|_, _| Err(PluginError::InvalidUpdaterFormat));
                }
            });
            assert_eq!(test.check(), Ok(Some(info())));
            assert_eq!(test.install().is_err(), fails);
            // The one here, the one in the closure, and the one that is still held.
            let expected = if fails { 2 } else { 3 };
            assert_eq!(Arc::strong_count(&guard), expected);
        }
    }

    #[test]
    fn nothing_is_installed_if_the_start_cannot_be_saved() {
        let server = Server::good();
        let test = Test::new(&server.address, |_| {});
        // A file where the folder should be.
        fs::write(&test.config_dir, "").unwrap();
        assert_eq!(test.check(), Ok(Some(info())));
        let error = UpdateError::InstallFailed;
        assert_eq!(test.install(), Err(error.clone()));
        assert_eq!(test.updates.state(), failed_installation(error));
        assert!(test.installed.lock().unwrap().is_empty());

        fs::remove_file(&test.config_dir).unwrap();
        test.assert_installs();
    }

    #[test]
    fn failed_installation_is_told_at_once() {
        let server = Server::good();
        let test = Test::new(&server.address, |options| {
            options.install = Box::new(|_, _| Err(PluginError::InvalidUpdaterFormat));
        });
        test.assert_refused(UpdateError::InstallFailed, "InvalidUpdaterFormat");

        let test = Test::new(&server.address, |options| {
            let path = "/private/signxline.app";
            options.install =
                Box::new(move |_, _| Err(PluginError::PreviousAppNotRestored(path.into())));
        });
        // In a normal build, this compares the whole end of the line, so the path
        // isn't in the log.
        let error = UpdateError::AppMoved("/private/signxline.app".into());
        test.assert_refused(error, "PreviousAppNotRestored");
    }

    // The state

    /// The servers never finish their answer. With one that does, the first call
    /// can be over before the second begins, and then both are right to work.
    #[test]
    fn one_at_a_time() {
        async fn assert_busy(test: &Test, state: UpdateState, running: impl Future) {
            let mut running = pin!(running);
            let short = Duration::from_millis(50);
            while test.updates.state() != state {
                assert!(tokio::time::timeout(short, &mut running).await.is_err());
            }
            let busy = UpdateError::Busy;
            assert_eq!(test.updates.check(true).await, Err(busy.clone()));
            assert_eq!(test.updates.check(false).await, Err(busy.clone()));
            assert_eq!(test.updates.install(NEW).await, Err(busy));
            // They changed nothing, and the first one still runs.
            assert_eq!(test.updates.state(), state);
            assert!(tokio::time::timeout(short, &mut running).await.is_err());
        }

        let server = Server::start(|_| vec![("/latest.json", Answer::Stalled(5000))]);
        let test = Test::new(&server.address, |_| {});
        let check = test.updates.check(true);
        block_on(assert_busy(&test, UpdateState::Checking, check));
        // The first one was dropped, and left nothing of the refused ones.
        assert_eq!(test.updates.state(), UpdateState::Idle);
        assert!(server.requests().len() <= 1);

        let server = Server::offer(NEW, &SIGNED.new, Answer::Stalled(2000));
        let test = Test::new(&server.address, |_| {});
        assert_eq!(test.check(), Ok(Some(info())));
        let downloading = UpdateState::Downloading { percent: Some(50) };
        block_on(assert_busy(&test, downloading, test.updates.install(NEW)));
        assert_eq!(test.updates.state(), UpdateState::Available(info()));
        assert_eq!(server.requests(), ["/latest.json", "/file"]);
        test.assert_not_installed();
    }

    #[test]
    fn dropped_work_puts_the_state_back() {
        let short = Duration::from_millis(300);
        let server = Server::start(|_| vec![("/latest.json", Answer::Stalled(5000))]);
        let test = Test::new(&server.address, |_| {});
        block_on(async {
            let mut check = pin!(test.updates.check(true));
            assert!(tokio::time::timeout(short, &mut check).await.is_err());
            assert_eq!(test.updates.state(), UpdateState::Checking);
        });
        assert_eq!(test.updates.state(), UpdateState::Idle);

        let server = Server::offer(NEW, &SIGNED.new, Answer::Stalled(2000));
        let test = Test::new(&server.address, |_| {});
        assert_eq!(test.check(), Ok(Some(info())));
        block_on(async {
            let mut install = pin!(test.updates.install(NEW));
            let downloading = UpdateState::Downloading { percent: Some(50) };
            // Waits for the first bytes, however slow the computer is.
            while test.updates.state() != downloading {
                assert!(tokio::time::timeout(short, &mut install).await.is_err());
            }
        });
        assert_eq!(test.updates.state(), UpdateState::Available(info()));
        test.assert_not_installed();
    }

    #[test]
    fn panic_while_installing_is_a_failure() {
        let server = Server::good();
        let test = Test::new(&server.address, |options| {
            options.install = Box::new(|_, _| panic!("on purpose"));
        });
        assert_eq!(test.check(), Ok(Some(info())));
        let error = UpdateError::InstallFailed;
        assert_eq!(test.install(), Err(error.clone()));
        assert_eq!(test.updates.state(), failed_installation(error));
        assert_eq!(test.restarts.load(Ordering::Relaxed), 0);
        // It isn't stuck.
        assert_eq!(test.check(), Ok(Some(info())));
    }

    #[test]
    fn page_cannot_fill_the_log() {
        let test = Test::new(&closed_address(), |_| {});
        for _ in 0..30 {
            assert_eq!(test.install(), Err(UpdateError::Other));
        }
        let text = log::testing::take();
        assert_eq!(text.lines().count(), 21, "{text}");
        assert!(text.ends_with("more update messages are not logged\n"));

        // The automatic check is still logged.
        let result = block_on(test.updates.check(false));
        assert_eq!(result, Err(UpdateError::Offline));
        assert_eq!(log::testing::take().lines().count(), 1);
    }

    // The build for the update test

    /// The release workflow searches the app for the marker in the same way.
    #[test]
    fn marker_only_with_the_feature() {
        // Put together while the test runs. Otherwise this would be the place where
        // the executable has it.
        let marker = "signxline_update_test_mode".replace('_', "-");

        // Runs the real start, so that its code is in this executable.
        log::testing::install();
        let dir = tempfile::tempdir().unwrap();
        let app = mock_builder().build(mock_context()).unwrap();
        app.manage(SettingsStore::open(dir.path()));
        log::testing::take();
        start(app.handle(), no_work()).unwrap();
        let text = log::testing::take();

        let executable = fs::read(std::env::current_exe().unwrap()).unwrap();
        let in_executable = executable
            .windows(marker.len())
            .any(|bytes| bytes == marker.as_bytes());
        if cfg!(feature = "update-test") {
            let end = format!(" INFO signxline_desktop_lib::update: {marker} {RUNNING}\n");
            assert!(text.ends_with(&end), "{text}");
            assert_eq!(text.lines().count(), 1, "{text}");
            assert!(in_executable);
        } else {
            assert_eq!(text, "");
            assert!(!in_executable);
        }
    }

    #[cfg(feature = "update-test")]
    #[test]
    fn found_update_is_installed_without_a_click() {
        let server = Server::good();
        let test = Test::new(&server.address, |_| {});
        block_on(check_and_install(&test.updates));
        assert_eq!(server.requests(), ["/latest.json", "/file"]);
        assert_eq!(test.installed.lock().unwrap().len(), 1);
        assert_eq!(test.restarts.load(Ordering::Relaxed), 1);

        // As on Linux.
        let server = Server::good();
        let test = Test::new(&server.address, |options| options.mode = UpdateMode::Notice);
        block_on(check_and_install(&test.updates));
        assert_eq!(test.updates.state(), UpdateState::Available(info()));
        assert_eq!(server.requests(), ["/latest.json"]);
        test.assert_not_installed();
    }

    /// `release/update-test.mjs` looks for exactly these lines.
    #[cfg(feature = "update-test")]
    #[test]
    fn refusals_are_logged_with_the_names_of_the_plugin() {
        let mut changed = FILE.to_vec();
        changed[0] ^= 1;
        let versions = format!("{{ signed: {OLD:?}, announced: {NEW:?} }}");
        let mismatch = format!("SignedVersionMismatch; SignedVersionMismatch {versions}");
        for (file, signature, reason) in [
            (
                changed.as_slice(),
                &SIGNED.new,
                "Minisign; Minisign(InvalidSignature)",
            ),
            (FILE, &SIGNED.old, mismatch.as_str()),
            (
                FILE,
                &SIGNED.without_version,
                "MissingSignedVersion; MissingSignedVersion",
            ),
            (
                FILE,
                &SIGNED.other_key,
                "Minisign; Minisign(UnexpectedKeyId)",
            ),
        ] {
            let server = Server::offer(NEW, signature, Answer::File(file.to_vec()));
            let test = Test::new(&server.address, |_| {});
            block_on(check_and_install(&test.updates));
            let text = log::testing::take();
            let start = " WARN signxline_desktop_lib::update: the update failed: ";
            let end = format!("{start}BadSignature ({reason})\n");
            assert!(text.ends_with(&end), "{text}");
            test.assert_not_installed();
        }
    }
}
