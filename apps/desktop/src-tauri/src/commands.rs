//! What the page can call. A new command also goes into `configure`, `build.rs`,
//! `capabilities/main.json` and `src/api.ts`.
//!
//! The errors are for developers. The page has its own text for each command
//! that fails, and for each `UpdateError`.
//!
//! The page can call a command without end. So whatever a command logs needs a
//! limit, or it could push everything else out of the log.

use std::fmt::Display;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use same_file::Handle;
use serde::Serialize;
use serde_json::Value;
use tauri::ipc::{Channel, Response};
use tauri::{AppHandle, Manager, Runtime, State};
use time::OffsetDateTime;

use crate::arrivals::Arrivals;
use crate::dialogs::Dialogs;
use crate::document::{CloseOutcome, DocumentError, Documents, OpenOutcome, Values, View, Which};
use crate::notice::{Notice, Notices};
use crate::save::{self, SaveError, SaveOutcome, Unlock};
use crate::seal_key::{KeyError, KeyOutcome, Passphrase, SealKeyInfo, SealKeys};
use crate::settings::SettingsStore;
use crate::update::{UpdateError, UpdateInfo, UpdateState, Updates};
use crate::workers::Workers;

/// The release that always links to the current version.
pub(crate) const DOWNLOAD_PAGE: &str =
    "https://github.com/occupysaas/signxline/releases/tag/desktop-stable";

/// The licence texts of everything in the app. `tauri.package.conf.json` puts the
/// file into every package, in Tauri's resource folder.
const LICENCES: &str = "THIRD-PARTY.txt";

/// The name that the dialog for the exported seal key begins with.
const KEY_FILE: &str = "signxline-seal-key.p12";

/// The most characters of a page error that are logged.
const MAX_ERROR_CHARS: usize = 500;
/// The most page errors that are logged per start.
const MAX_ERRORS: u64 = 20;
/// The most warnings about the page's commands that are logged per start.
const MAX_WARNINGS: u64 = 20;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AppInfo {
    version: String,
    platform: Platform,
    updates: UpdateMode,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Platform {
    Linux,
    Macos,
    Windows,
}

impl Platform {
    pub(crate) fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Macos
        } else {
            Self::Linux
        }
    }
}

/// How this build gets a new version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum UpdateMode {
    /// The app installs it.
    InPlace,
    /// The app says that there is one and links to the download page.
    Notice,
    /// The app doesn't look for one.
    Off,
}

/// The settings that the page shows. Not the type of the file, so that a change
/// of one doesn't change the other.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PageSettings {
    auto_check: bool,
}

type OpenUrl<R> = dyn Fn(&AppHandle<R>, &str) -> bool + Send + Sync;

/// Opens an address in the browser and returns whether that worked. The tests
/// replace it.
pub(crate) struct UrlOpener<R: Runtime>(pub(crate) Box<OpenUrl<R>>);

/// Lets a number of log lines through per start, and then says once that there
/// are more.
pub(crate) struct Limit {
    what: &'static str,
    most: u64,
    count: AtomicU64,
}

impl Limit {
    pub(crate) fn new(what: &'static str, most: u64) -> Self {
        Self {
            what,
            most,
            count: AtomicU64::new(0),
        }
    }

    pub(crate) fn allows(&self) -> bool {
        let before = self.count.fetch_add(1, Ordering::Relaxed);
        if before == self.most {
            tracing::warn!("more {} are not logged", self.what);
        }
        before < self.most
    }
}

/// Everything that the commands in this file log for the page.
pub(crate) struct PageLog {
    ready: AtomicBool,
    document_ready: AtomicBool,
    errors: Limit,
    warnings: Limit,
}

impl Default for PageLog {
    fn default() -> Self {
        Self {
            ready: AtomicBool::new(false),
            document_ready: AtomicBool::new(false),
            errors: Limit::new("page errors", MAX_ERRORS),
            warnings: Limit::new("warnings about commands", MAX_WARNINGS),
        }
    }
}

impl PageLog {
    /// Once per start, however often the page is loaded.
    fn ready(&self) {
        if !self.ready.swap(true, Ordering::Relaxed) {
            tracing::info!("page ready");
        }
    }

    /// The first image of a page was made. Once per start, and without a word about
    /// the document. `release/open-test.mjs` waits for this line.
    fn document_ready(&self) {
        if !self.document_ready.swap(true, Ordering::Relaxed) {
            tracing::info!("document ready");
        }
    }

    fn error(&self, text: &str) {
        if self.errors.allows() {
            tracing::error!("page error: {}", one_line(text, MAX_ERROR_CHARS));
        }
    }

    fn warning(&self, text: &str) {
        if self.warnings.allows() {
            tracing::warn!("{text}");
        }
    }
}

/// The first `most` characters of the text, without those that could look like
/// another log line or change a terminal.
pub(crate) fn one_line(text: &str, most: usize) -> String {
    text.chars()
        .take(most)
        .map(|c| match c {
            '\u{2028}' | '\u{2029}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

/// The start test waits for this line.
#[tauri::command]
pub(crate) fn page_ready(log: State<'_, PageLog>) {
    log.ready();
}

#[tauri::command]
pub(crate) fn page_error(log: State<'_, PageLog>, text: String) {
    log.error(&text);
}

#[tauri::command]
pub(crate) fn app_info<R: Runtime>(app: AppHandle<R>) -> AppInfo {
    AppInfo {
        // Not CARGO_PKG_VERSION, because the configuration can set another one.
        version: app.package_info().version.to_string(),
        platform: Platform::current(),
        updates: app.state::<Updates<R>>().mode(),
    }
}

/// `async` here means: not on the window's thread, because it can wait for
/// another command that is writing to the disk.
#[tauri::command(async)]
pub(crate) fn get_settings(settings: State<'_, SettingsStore>) -> PageSettings {
    PageSettings {
        auto_check: settings.get().auto_check,
    }
}

/// Not on the window's thread, because it waits for the disk.
#[tauri::command(async)]
pub(crate) fn set_auto_check(
    settings: State<'_, SettingsStore>,
    log: State<'_, PageLog>,
    enabled: bool,
) -> Result<(), &'static str> {
    settings
        .update(|settings| settings.auto_check = enabled)
        .map_err(|error| {
            log.warning(&format!("the settings can't be saved: {}", error.kind()));
            "the settings can't be saved"
        })
}

#[tauri::command]
pub(crate) async fn check_for_update<R: Runtime>(
    app: AppHandle<R>,
) -> Result<Option<UpdateInfo>, UpdateError> {
    let updates = app.state::<Updates<R>>().inner().clone();
    updates.check(true).await
}

/// The page asks for this once a second. It can't be an event, because the page
/// may not listen to events. The page must keep asking while it shows an update:
/// an automatic check can replace that with a newer one, and `install_update`
/// then refuses the version the page still shows.
#[tauri::command]
pub(crate) fn get_update_state<R: Runtime>(app: AppHandle<R>) -> UpdateState {
    app.state::<Updates<R>>().state()
}

/// The page names the version the user agreed to. It still can't choose what
/// is installed: it can only refuse one it wasn't shown.
#[tauri::command]
pub(crate) async fn install_update<R: Runtime>(
    app: AppHandle<R>,
    version: String,
) -> Result<(), UpdateError> {
    let updates = app.state::<Updates<R>>().inner().clone();
    updates.install(&version).await
}

/// Takes no address, so the page can't choose what is opened.
#[tauri::command(async)]
pub(crate) fn open_download_page<R: Runtime>(
    app: AppHandle<R>,
    opener: State<'_, UrlOpener<R>>,
    log: State<'_, PageLog>,
) -> Result<(), &'static str> {
    if (opener.0)(&app, DOWNLOAD_PAGE) {
        Ok(())
    } else {
        log.warning("the download page can't be opened");
        Err("the download page can't be opened")
    }
}

/// None in a build that isn't a package. That is normal, so it isn't logged.
///
/// Not on the window's thread, because it waits for the disk.
#[tauri::command(async)]
pub(crate) fn licences<R: Runtime>(
    app: AppHandle<R>,
    log: State<'_, PageLog>,
) -> Result<Option<String>, &'static str> {
    let Ok(dir) = app.path().resource_dir() else {
        return Ok(None);
    };
    read_licences(&dir).map_err(|error| {
        let kind = error.kind();
        log.warning(&format!("the licence texts can't be read: {kind}"));
        "the licence texts can't be read"
    })
}

/// None if the file isn't there.
fn read_licences(dir: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(dir.join(LICENCES)) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// An error whose display form is only its name, perhaps with that of another such
/// error, which says nothing about the document or a file. So it can be logged.
trait NameOnly: Display {}

impl NameOnly for DocumentError {}
impl NameOnly for SaveError {}
impl NameOnly for KeyError {}

/// Logs the error.
fn logged<T, E: NameOnly>(log: &PageLog, command: &str, result: Result<T, E>) -> Result<T, E> {
    if let Err(error) = &result {
        log.warning(&format!("{command} failed: {error}"));
    }
    result
}

/// Asks the person for a file and opens it. The page gets no path, not even of
/// a file that can't be opened.
#[tauri::command]
pub(crate) async fn open_document<R: Runtime>(
    app: AppHandle<R>,
) -> Result<OpenOutcome, DocumentError> {
    let result = pick_and_open(&app).await;
    logged(&app.state::<PageLog>(), "open_document", result)
}

async fn pick_and_open<R: Runtime>(app: &AppHandle<R>) -> Result<OpenOutcome, DocumentError> {
    let documents = app.state::<Documents>();
    let workers = app.state::<Workers>();
    if !documents.may_open()? {
        return Ok(OpenOutcome::Unsaved);
    }
    let dialogs = app.state::<Arc<dyn Dialogs<R>>>().inner().clone();
    let handle = app.clone();
    // On a thread of its own, because it waits for the person.
    let picked = tauri::async_runtime::spawn_blocking(move || dialogs.pick_pdf(&handle)).await;
    match picked {
        Ok(Some(path)) => documents.open_file(&workers, path).await,
        Ok(None) => Ok(OpenOutcome::Cancelled),
        Err(_) => Err(DocumentError::Unreadable),
    }
}

/// Opens a file that came from outside, by the token in the notice `Arrived`. The page
/// never gets its path.
#[tauri::command]
pub(crate) async fn open_dropped<R: Runtime>(
    app: AppHandle<R>,
    token: String,
) -> Result<OpenOutcome, DocumentError> {
    let result = take_and_open(&app, token).await;
    logged(&app.state::<PageLog>(), "open_dropped", result)
}

async fn take_and_open<R: Runtime>(
    app: &AppHandle<R>,
    token: String,
) -> Result<OpenOutcome, DocumentError> {
    let arrivals = app.state::<Arrivals>();
    let documents = app.state::<Documents>();
    let workers = app.state::<Workers>();
    // Before the question about unsaved work: else the person could give it up for a
    // file that can't be opened any more.
    if !arrivals.knows(&token) {
        return Ok(OpenOutcome::Gone);
    }
    if !documents.may_open()? {
        return Ok(OpenOutcome::Unsaved);
    }
    // Out before the file is opened, so that two calls at once don't both open it.
    let Some(path) = arrivals.take(&token) else {
        return Ok(OpenOutcome::Gone);
    };
    let result = documents.open_file(&workers, path.clone()).await;
    // Work or an update began while the file was prepared. As above, the page can try
    // again after that.
    if matches!(
        result,
        Ok(OpenOutcome::Unsaved) | Err(DocumentError::Updating)
    ) {
        arrivals.put_back(token, path);
    }
    result
}

/// None if no document is open. Not on the window's thread, because it copies
/// every field.
#[tauri::command(async)]
pub(crate) fn document(documents: State<'_, Documents>) -> Option<View> {
    documents.view()
}

/// The page as a PNG, in bytes and not as JSON. `document` is the ID in the view.
#[tauri::command]
pub(crate) async fn page_image(
    documents: State<'_, Documents>,
    workers: State<'_, Workers>,
    log: State<'_, PageLog>,
    document: u32,
    page: u32,
    width: u32,
) -> Result<Response, DocumentError> {
    let result = documents.page_image(&workers, document, page, width).await;
    if result.is_ok() {
        log.document_ready();
    }
    logged(&log, "page_image", result).map(Response::new)
}

/// `document` is the ID in the view. `values` is read here and not by Tauri,
/// whose error would quote what the person typed.
#[tauri::command(async)]
pub(crate) fn set_values(
    documents: State<'_, Documents>,
    log: State<'_, PageLog>,
    document: u32,
    values: Value,
) -> Result<(), DocumentError> {
    let values: Option<Values> = serde_json::from_value(values).ok();
    let result = documents.set_values(document, values);
    logged(&log, "set_values", result)
}

#[tauri::command(async)]
pub(crate) fn set_signature(
    documents: State<'_, Documents>,
    log: State<'_, PageLog>,
    which: Which,
    png: Vec<u8>,
) -> Result<(), DocumentError> {
    let result = documents.set_signature(which, png);
    logged(&log, "set_signature", result)
}

/// Builds a copy, asks the person where to save it and writes it. The page gets
/// no path. `document` is the ID in the view. With `seal`, the copy is sealed with
/// the person's key, which `passphrase` opens. A call that doesn't say whether to seal
/// is refused by Tauri, and must be: else a mistake would give a copy without a seal.
#[tauri::command]
pub(crate) async fn save_copy<R: Runtime>(
    app: AppHandle<R>,
    document: u32,
    seal: bool,
    passphrase: Option<Passphrase>,
) -> Result<SaveOutcome, SaveError> {
    let result = pick_and_save(&app, document, seal, passphrase).await;
    logged(&app.state::<PageLog>(), "save_copy", result)
}

/// With `seal`, the copy is sealed. If there is no passphrase then, that is a wrong
/// one, but the other reasons not to begin a copy come first.
async fn pick_and_save<R: Runtime>(
    app: &AppHandle<R>,
    document: u32,
    seal: bool,
    passphrase: Option<Passphrase>,
) -> Result<SaveOutcome, SaveError> {
    let documents = app.state::<Documents>();
    let workers = app.state::<Workers>();
    // Dropped unused if the copy gets no seal.
    let passphrase = passphrase.filter(|_| seal);
    let unlock = seal.then(|| -> Unlock {
        let handle = app.clone();
        Box::new(move || {
            // Never a copy without the seal that the person wanted.
            let passphrase = passphrase.ok_or(KeyError::WrongPassphrase)?;
            let keys = handle.state::<SealKeys>();
            keys.unlock(&passphrase, OffsetDateTime::now_utc())
        })
    });
    let dialogs = app.state::<Arc<dyn Dialogs<R>>>().inner().clone();
    let handle = app.clone();
    let pick = move |name: String| dialogs.save_target(&handle, &name);
    let handle = app.clone();
    let is_key_file = move |target: &Path, found: Option<&Handle>| {
        handle.state::<SealKeys>().is_own_file(target, found)
    };
    save::save_copy_unless(&documents, &workers, document, unlock, pick, is_key_file).await
}

/// Does this with the seal key on a thread of its own, because it takes long or
/// waits for the person.
async fn with_seal_key<R: Runtime, T: Send + 'static>(
    app: &AppHandle<R>,
    command: &str,
    work: impl FnOnce(&AppHandle<R>, &SealKeys) -> Result<T, KeyError> + Send + 'static,
) -> Result<T, KeyError> {
    let handle = app.clone();
    let work = move || work(&handle, &handle.state::<SealKeys>());
    let result = tauri::async_runtime::spawn_blocking(work).await;
    let result = result.unwrap_or(Err(KeyError::Io));
    logged(&app.state::<PageLog>(), command, result)
}

/// None if there is no seal key.
#[tauri::command]
pub(crate) async fn seal_key<R: Runtime>(
    app: AppHandle<R>,
) -> Result<Option<SealKeyInfo>, KeyError> {
    with_seal_key(&app, "seal_key", |_, keys| keys.info()).await
}

/// Makes a seal key, which replaces the one that was there.
#[tauri::command]
pub(crate) async fn make_seal_key<R: Runtime>(
    app: AppHandle<R>,
    name: String,
    email: Option<String>,
    passphrase: Passphrase,
) -> Result<(), KeyError> {
    with_seal_key(&app, "make_seal_key", move |_, keys| {
        let now = OffsetDateTime::now_utc();
        keys.make(&name, email.as_deref(), &passphrase, now)
    })
    .await
}

/// Asks the person for a file with a key, which replaces the one that was there.
/// The page gets no path.
#[tauri::command]
pub(crate) async fn import_seal_key<R: Runtime>(
    app: AppHandle<R>,
    file_password: Passphrase,
    passphrase: Passphrase,
) -> Result<KeyOutcome, KeyError> {
    with_seal_key(&app, "import_seal_key", move |app, keys| {
        // Before the person looks for a file in vain.
        passphrase.check_new()?;
        let dialogs = app.state::<Arc<dyn Dialogs<R>>>();
        let Some(file) = dialogs.pick_key(app) else {
            return Ok(KeyOutcome::Cancelled);
        };
        let now = OffsetDateTime::now_utc();
        keys.import(&file, &file_password, &passphrase, now)?;
        Ok(KeyOutcome::Done)
    })
    .await
}

/// Asks the person where to put a copy of the key file. The page gets no path.
#[tauri::command]
pub(crate) async fn export_seal_key<R: Runtime>(app: AppHandle<R>) -> Result<KeyOutcome, KeyError> {
    with_seal_key(&app, "export_seal_key", |app, keys| {
        if !keys.has_key() {
            return Ok(KeyOutcome::NoKey);
        }
        let dialogs = app.state::<Arc<dyn Dialogs<R>>>();
        let Some(target) = dialogs.key_target(app, KEY_FILE) else {
            return Ok(KeyOutcome::Cancelled);
        };
        // As for a copy, and in any spelling of the path.
        let documents = app.state::<Documents>();
        // Save and download also take the document lock before the key lock.
        documents.with_open_files(|is_open| keys.export_unless(&target, is_open))?;
        Ok(KeyOutcome::Done)
    })
    .await
}

/// The page asks the person before it calls this.
#[tauri::command]
pub(crate) async fn delete_seal_key<R: Runtime>(app: AppHandle<R>) -> Result<KeyOutcome, KeyError> {
    with_seal_key(&app, "delete_seal_key", |_, keys| keys.delete()).await
}

/// Also ends the app if that is what the person wanted when the page asked
/// about unsaved work.
#[tauri::command(async)]
pub(crate) fn close_document<R: Runtime>(
    app: AppHandle<R>,
    documents: State<'_, Documents>,
    force: bool,
) -> CloseOutcome {
    let (outcome, end) = documents.close(force);
    if end {
        app.exit(0);
    }
    outcome
}

/// The page calls this once, after it is ready for notices. A second call
/// replaces the first, as after the page is loaded again.
#[tauri::command(async)]
pub(crate) fn watch(
    documents: State<'_, Documents>,
    notices: State<'_, Notices>,
    channel: Channel<Notice>,
) {
    notices.watch(channel, documents.is_close_asked());
}

#[cfg(test)]
mod tests {
    use tauri::test::{mock_builder, mock_context, noop_assets};

    use super::*;
    use crate::document::tests::{id, one_page, saved};
    use crate::log;
    use crate::test_pdfs::save_classic;
    use crate::worker::tests::workers;

    #[test]
    fn page_errors_are_limited() {
        log::testing::install();
        log::testing::take();

        let page = PageLog::default();
        for number in 0..50 {
            page.error(&format!("number {number}\nsecond line"));
        }

        let text = log::testing::take();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 21, "{text}");
        for (number, line) in lines[..20].iter().enumerate() {
            let end = format!("page error: number {number} second line");
            assert!(line.contains(" ERROR ") && line.ends_with(&end), "{line}");
        }
        assert!(lines[20].ends_with("more page errors are not logged"));
    }

    #[test]
    fn other_page_lines_are_limited() {
        log::testing::install();
        log::testing::take();

        let page = PageLog::default();
        for _ in 0..50 {
            page.ready();
        }
        let text = log::testing::take();
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.contains(" INFO ") && text.ends_with("page ready\n"));

        for _ in 0..50 {
            page.warning("a warning");
        }
        let text = log::testing::take();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 21, "{text}");
        assert!(lines[19].contains(" WARN ") && lines[19].ends_with("a warning"));
        assert!(lines[20].ends_with("more warnings about commands are not logged"));

        // Each has its own limit, so the warnings don't hide an error.
        page.error("an error");
        assert!(log::testing::take().ends_with("page error: an error\n"));
    }

    #[test]
    fn document_ready_is_logged_once() {
        log::testing::install();
        log::testing::take();

        let page = PageLog::default();
        for _ in 0..50 {
            page.document_ready();
        }
        let text = log::testing::take();
        assert_eq!(text.lines().count(), 1, "{text}");
        let end = " INFO signxline_desktop_lib::commands: document ready\n";
        assert!(text.ends_with(end), "{text}");

        // The other line is still to come.
        page.ready();
        assert!(log::testing::take().ends_with(": page ready\n"));
    }

    /// Here and not in `tests/security.rs`, whose log is that of all its apps.
    #[tokio::test]
    async fn only_an_image_makes_the_document_ready() {
        log::testing::install();
        let app = mock_builder().build(mock_context(noop_assets())).unwrap();
        app.manage(PageLog::default());
        app.manage(Documents::default());
        app.manage(workers());
        let documents = app.state::<Documents>();
        let (_dir, path) = saved(&save_classic(one_page()));
        let result = documents.open_file(&app.state::<Workers>(), path).await;
        assert_eq!(result, Ok(OpenOutcome::Opened));
        let id = id(&documents);
        log::testing::take();

        let image = |document: u32, page: u32| {
            page_image(app.state(), app.state(), app.state(), document, page, 100)
        };
        // A page that isn't there, and another document.
        assert_eq!(image(id, 2).await.err(), Some(DocumentError::Refused));
        let other = image(id + 1, 1).await.err();
        assert_eq!(other, Some(DocumentError::NoDocument));
        let text = log::testing::take();
        assert_eq!(text.lines().count(), 2, "{text}");
        let is_failure = |line: &str| line.contains(": page_image failed: ");
        assert!(text.lines().all(is_failure), "{text}");

        for _ in 0..2 {
            assert!(image(id, 1).await.is_ok());
        }
        let text = log::testing::take();
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.ends_with(": document ready\n"), "{text}");
    }

    #[test]
    fn page_error_is_one_short_line() {
        let one_line = |text: &str| one_line(text, MAX_ERROR_CHARS);
        assert_eq!(
            one_line("a\nb\r\tc\u{1b}[31m\u{85}\u{2028}\u{2029}d\0"),
            "a b  c [31m   d "
        );
        // Characters of more than one byte aren't split.
        assert_eq!(one_line(&"é".repeat(499)), "é".repeat(499));
        assert_eq!(one_line(&"é".repeat(501)), "é".repeat(500));
        assert_eq!(one_line(""), "");
    }

    #[test]
    fn licences_without_the_file() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_licences(dir.path()).unwrap(), None);
        assert_eq!(read_licences(&dir.path().join("missing")).unwrap(), None);
    }

    #[test]
    fn licences_are_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let text = "Copyright © Zoë\nAll of it.\n";
        fs::write(dir.path().join("THIRD-PARTY.txt"), text).unwrap();
        assert_eq!(read_licences(dir.path()).unwrap().as_deref(), Some(text));
    }

    #[test]
    fn unreadable_licences_are_an_error() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("THIRD-PARTY.txt")).unwrap();
        assert!(read_licences(dir.path()).is_err());

        // Not UTF-8.
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("THIRD-PARTY.txt"), [0xff, 0xfe]).unwrap();
        let error = read_licences(dir.path()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }
}
