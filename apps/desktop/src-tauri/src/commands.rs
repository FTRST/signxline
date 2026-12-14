//! What the page can call. A new command also goes into `configure`, `build.rs`,
//! `capabilities/main.json` and `src/api.ts`.
//!
//! The errors are for developers. The page has its own text for each command
//! that fails, and for each `UpdateError`.
//!
//! The page can call a command without end. So whatever a command logs needs a
//! limit, or it could push everything else out of the log.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde::Serialize;
use tauri::{AppHandle, Manager, Runtime, State};

use crate::settings::SettingsStore;
use crate::update::{UpdateError, UpdateInfo, UpdateState, Updates};

/// The release that always links to the current version.
pub(crate) const DOWNLOAD_PAGE: &str =
    "https://github.com/occupysaas/signxline/releases/tag/desktop-stable";

/// The licence texts of everything in the app. `tauri.package.conf.json` puts the
/// file into every package, in Tauri's resource folder.
const LICENCES: &str = "THIRD-PARTY.txt";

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
    errors: Limit,
    warnings: Limit,
}

impl Default for PageLog {
    fn default() -> Self {
        Self {
            ready: AtomicBool::new(false),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log;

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
