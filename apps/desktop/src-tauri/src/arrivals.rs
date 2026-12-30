//! Files that come from outside the app: from the file manager, from a second start,
//! or dropped on the window (Plan 4.2 spec §7.3).
//!
//! The page gets a token for each and never the path. With it, the command
//! `open_dropped` opens the file. If there is unsaved work, it only says so, and the
//! token still works after that, so that the page can ask the person.
//! Nothing here logs a path, a name or a token.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::{env, fs};

use tauri::async_runtime::{JoinHandle, spawn_blocking};
use tauri::{AppHandle, Manager, Runtime, Url};

use crate::document::{DocumentError, open_regular};
use crate::notice::{Notice, Notices};

/// The most files that wait to be opened.
const MAX_KEPT: usize = 8;

/// The files that the page can open, each with its token, the oldest first. No
/// `Debug`, which would show the paths.
#[derive(Default)]
pub(crate) struct Arrivals {
    kept: Mutex<VecDeque<(String, PathBuf)>>,
}

impl Arrivals {
    /// Keeps the path as the newest and returns its token. One that still waits isn't
    /// kept twice, and its token stays: macOS can hand on the same path in two ways, and
    /// the page then opens it once. Paths are compared as they are, so a file with two
    /// spellings, as through a link, counts as two. It then opens twice, which loses
    /// nothing: over unsaved work, no file opens by itself.
    fn keep(&self, path: PathBuf) -> String {
        let mut kept = self.lock();
        let index = kept.iter().position(|(_, waiting)| *waiting == path);
        let token = match index.and_then(|index| kept.remove(index)) {
            Some((token, _)) => token,
            None => format!("{:032x}", rand::random::<u128>()),
        };
        add(&mut kept, token.clone(), path);
        token
    }

    /// Keeps a path that was taken under the token that it had. It counts as the
    /// newest, because the person is dealing with it now. If the same path has come
    /// again meanwhile, it has two tokens then: the page was told of both.
    pub(crate) fn put_back(&self, token: String, path: PathBuf) {
        add(&mut self.lock(), token, path);
    }

    pub(crate) fn knows(&self, token: &str) -> bool {
        self.lock().iter().any(|(kept, _)| kept == token)
    }

    /// The path, which isn't kept any more: a token works once.
    pub(crate) fn take(&self, token: &str) -> Option<PathBuf> {
        let mut kept = self.lock();
        let index = kept.iter().position(|(kept, _)| kept == token)?;
        kept.remove(index).map(|(_, path)| path)
    }

    /// Each change is one step, so what is in the lock is always whole.
    fn lock(&self) -> MutexGuard<'_, VecDeque<(String, PathBuf)>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Adds a path as the newest. If there are too many, the oldest one goes.
fn add(kept: &mut VecDeque<(String, PathBuf)>, token: String, path: PathBuf) {
    if kept.len() >= MAX_KEPT {
        kept.pop_front();
    }
    kept.push_back((token, path));
}

/// Keeps the path and tells the page that a file is there, also if it knows that
/// already.
fn hand_on<R: Runtime>(app: &AppHandle<R>, path: PathBuf) {
    let token = app.state::<Arrivals>().keep(path);
    app.state::<Notices>().send(Notice::Arrived { token });
}

/// Hands on the file that this start of the app names, if it names one.
pub(crate) fn first_start<R: Runtime>(app: &AppHandle<R>) {
    // Without a folder, a relative path is ignored.
    let folder = env::current_dir().unwrap_or_default();
    hand_on_file(app, move || named_path(env::args_os(), &folder));
}

/// The app was started again. The single instance plugin calls this in the first one,
/// and the second one ends. The plugin replaces what isn't Unicode, so a file with
/// such a name isn't found.
#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn second_start<R: Runtime>(app: &AppHandle<R>, args: Vec<String>, folder: String) {
    // Whatever the arguments are: the person wants to see the app.
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    let args = args.into_iter().map(OsString::from);
    hand_on_file(app, move || named_path(args, Path::new(&folder)));
}

/// Hands on the path that this finds, if a regular file is there. Else the person could
/// give up unsaved work for something that can't be opened. On a thread of its own: this
/// can be the window's thread, and the file can be on a slow disk.
fn hand_on_file<R: Runtime>(
    app: &AppHandle<R>,
    find: impl FnOnce() -> Option<PathBuf> + Send + 'static,
) -> JoinHandle<()> {
    let app = app.clone();
    spawn_blocking(move || {
        if let Some(path) = find().filter(|path| is_regular(path)) {
            hand_on(&app, path);
        }
    })
}

/// Whether there is a regular file. Also if it can't be read, which `open_dropped` then
/// says.
fn is_regular(path: &Path) -> bool {
    // On Windows, only a look at the open file tells a pipe from a file.
    fs::metadata(path).is_ok_and(|found| found.is_file())
        && !matches!(open_regular(path), Err(DocumentError::Damaged))
}

/// The path that the arguments of a start name. The first of them is the program.
/// `folder` is where the app was started. Anything but a single path or `file://` URL is
/// ignored.
fn named_path(args: impl IntoIterator<Item = OsString>, folder: &Path) -> Option<PathBuf> {
    let mut args = args.into_iter().skip(1);
    let (Some(arg), None) = (args.next(), args.next()) else {
        return None;
    };
    // The name of a file doesn't have to be Unicode.
    let bytes = arg.as_encoded_bytes();
    if bytes.starts_with(b"-") {
        return None;
    }
    let scheme = b"file://";
    let start = bytes.get(..scheme.len());
    let path = if start.is_some_and(|start| start.eq_ignore_ascii_case(scheme)) {
        Url::parse(arg.to_str()?).ok()?.to_file_path().ok()?
    } else {
        folder.join(arg)
    };
    path.is_absolute().then_some(path)
}

/// Something was dropped on the window.
pub(crate) fn dropped<R: Runtime>(app: &AppHandle<R>, paths: &[PathBuf]) {
    let path = single(paths);
    hand_on_file(app, || path);
}

/// Only a single file is handed on.
fn single(paths: &[PathBuf]) -> Option<PathBuf> {
    match paths {
        [path] => Some(path.clone()),
        _ => None,
    }
}

/// macOS asks the app to open these, also at its first start.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn opened<R: Runtime>(app: &AppHandle<R>, urls: &[Url]) {
    let path = first_file(urls);
    hand_on_file(app, || path);
}

/// Only the first file is handed on.
#[cfg(any(target_os = "macos", test))]
fn first_file(urls: &[Url]) -> Option<PathBuf> {
    let mut files = urls.iter().filter(|url| url.scheme() == "file");
    files.find_map(|url| url.to_file_path().ok())
}

#[cfg(test)]
mod tests {
    use std::iter;
    use std::sync::mpsc::{self, Receiver};
    use std::time::Duration;

    use serde_json::{Value, json};
    use tauri::App;
    use tauri::ipc::Channel;
    use tauri::test::{MockRuntime, mock_builder, mock_context, noop_assets};

    use super::*;
    use crate::commands::{PageLog, open_dropped};
    use crate::document::tests::{change, form, is_unsaved, one_page, saved, text, unsaved};
    use crate::document::{CloseOutcome, DocumentError, Documents, OpenOutcome};
    use crate::log;
    use crate::test_pdfs::save_classic;
    use crate::worker::tests::workers;
    use crate::workers::Workers;

    // --------------------------------------------------------- the arguments

    /// The file that a start with these arguments names.
    fn named(args: &[&str], folder: &Path) -> Option<PathBuf> {
        let args = iter::once("signxline").chain(args.iter().copied());
        named_path(args.map(OsString::from), folder).filter(|path| is_regular(path))
    }

    #[test]
    fn forwarded_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        let path = folder.join("a b.pdf");
        for name in ["a b.pdf", "-a"] {
            fs::write(folder.join(name), "").unwrap();
        }
        let absolute = path.to_str().unwrap();
        let url = Url::from_file_path(&path).unwrap();
        let url = url.as_str();
        assert!(url.ends_with("/a%20b.pdf"), "{url}");
        let other_case = url.replacen("file", "FILE", 1);

        for arg in [absolute, url, &other_case, "a b.pdf"] {
            assert_eq!(named(&[arg], folder), Some(path.clone()), "{arg}");
        }
        // Only a relative path needs the folder.
        let nowhere = Path::new("");
        for arg in [absolute, url] {
            assert_eq!(named(&[arg], nowhere), Some(path.clone()), "{arg}");
        }
        // The tests run in the folder of this file.
        assert_eq!(named(&["Cargo.toml"], nowhere), None);

        let ignored: [&[&str]; 9] = [
            &[],
            &["a b.pdf", "a b.pdf"],
            &["-a"],
            &[folder.to_str().unwrap()],
            &["."],
            &["missing.pdf"],
            &[""],
            &["http://example.com/a.pdf"],
            &["file:///missing.pdf"],
        ];
        for args in ignored {
            assert_eq!(named(args, folder), None, "{args:?}");
        }
    }

    /// macOS refuses such names.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_can_be_other_than_unicode() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let dir = tempfile::tempdir().unwrap();
        let name = OsStr::from_bytes(b"a\xFF.pdf");
        let path = dir.path().join(name);
        fs::write(&path, "").unwrap();
        for arg in [name, path.as_os_str()] {
            let args = [OsString::from("signxline"), arg.to_owned()];
            assert_eq!(named_path(args, dir.path()), Some(path.clone()));
        }
    }

    #[test]
    fn only_a_regular_file_is_one() {
        let (dir, path) = saved(b"");
        assert!(is_regular(&path));
        assert!(!is_regular(dir.path()));
        assert!(!is_regular(&dir.path().join("missing.pdf")));
    }

    /// Looking at it must not wait for somebody who writes into it.
    #[cfg(unix)]
    #[test]
    fn a_pipe_is_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pipe.pdf");
        let made = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(made.unwrap().success());
        assert!(!is_regular(&path));
    }

    // ------------------------------------------------------------ the tokens

    #[test]
    fn token_works_once() {
        let arrivals = Arrivals::default();
        let one = arrivals.keep("one.pdf".into());
        let other = arrivals.keep("other.pdf".into());
        assert_ne!(one, other);
        assert!(arrivals.knows(&one));
        assert_eq!(arrivals.take(&one), Some("one.pdf".into()));
        assert!(!arrivals.knows(&one));
        assert_eq!(arrivals.take(&one), None);
        assert_eq!(arrivals.take(&other), Some("other.pdf".into()));
    }

    #[test]
    fn unknown_token_is_gone() {
        let arrivals = Arrivals::default();
        let token = arrivals.keep("one.pdf".into());
        for unknown in ["", &token[1..], &"0".repeat(32)] {
            assert!(!arrivals.knows(unknown), "{unknown}");
            assert_eq!(arrivals.take(unknown), None, "{unknown}");
        }
        assert!(arrivals.knows(&token));
    }

    #[test]
    fn tokens_are_bounded() {
        let arrivals = Arrivals::default();
        let path = |number: usize| PathBuf::from(format!("{number}.pdf"));
        let tokens: Vec<String> = (0..9).map(|number| arrivals.keep(path(number))).collect();
        assert_eq!(arrivals.take(&tokens[0]), None);
        for (number, token) in tokens.iter().enumerate().skip(1) {
            assert_eq!(arrivals.take(token), Some(path(number)));
        }
    }

    #[test]
    fn a_token_that_is_put_back_works_again() {
        let arrivals = Arrivals::default();
        let first = arrivals.keep("first.pdf".into());
        let path = arrivals.take(&first).unwrap();
        // As many as there can be come meanwhile.
        let other = |number: usize| arrivals.keep(format!("other-{number}.pdf").into());
        let others: Vec<String> = (0..8).map(other).collect();
        arrivals.put_back(first.clone(), path);

        // It isn't one more than there can be, nor the next one to go.
        assert!(!arrivals.knows(&others[0]));
        assert!(others[1..].iter().all(|token| arrivals.knows(token)));
        arrivals.keep("last.pdf".into());
        assert!(!arrivals.knows(&others[1]));
        assert_eq!(arrivals.take(&first), Some("first.pdf".into()));
        assert_eq!(arrivals.take(&first), None);
    }

    #[test]
    fn a_path_that_comes_again_is_the_newest() {
        let arrivals = Arrivals::default();
        let first = arrivals.keep("first.pdf".into());
        let other = |number: usize| arrivals.keep(format!("other-{number}.pdf").into());
        let others: Vec<String> = (0..7).map(other).collect();
        // There are as many as there can be, and this isn't one more.
        assert_eq!(arrivals.keep("first.pdf".into()), first);
        assert!(others.iter().all(|token| arrivals.knows(token)));
        arrivals.keep("last.pdf".into());
        assert!(!arrivals.knows(&others[0]));
        assert!(arrivals.knows(&first));
    }

    // ----------------------------------------------------------- the notices

    /// An app without its window, and what its page is told.
    fn app() -> (App<MockRuntime>, Receiver<Value>) {
        let app = mock_builder().build(mock_context(noop_assets())).unwrap();
        app.manage(Arrivals::default());
        app.manage(Notices::default());
        let (sender, told) = mpsc::channel();
        let channel = Channel::new(move |body| {
            let notice: Value = body.deserialize().unwrap();
            sender.send(notice).unwrap();
            Ok(())
        });
        app.state::<Notices>().watch(channel, false);
        (app, told)
    }

    /// The token in the next notice. Waits for it, long enough for any machine.
    fn token(told: &Receiver<Value>) -> String {
        let notice = told.recv_timeout(Duration::from_secs(600)).unwrap();
        assert_eq!(notice["kind"], json!("arrived"));
        notice["token"].as_str().unwrap().to_owned()
    }

    #[test]
    fn notice_carries_no_path() {
        let (app, told) = app();
        hand_on(app.handle(), "/secret-folder/secret-name.pdf".into());
        let notice = told.try_recv().unwrap();
        let keys: Vec<&String> = notice.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["kind", "token"]);
        assert_eq!(notice["kind"], json!("arrived"));
        let token = notice["token"].as_str().unwrap();
        assert_eq!(token.len(), 32);
        let is_digit = |c: char| matches!(c, '0'..='9' | 'a'..='f');
        assert!(token.chars().all(is_digit), "{token}");
        assert!(!notice.to_string().contains("secret"), "{notice}");
    }

    #[test]
    fn a_path_that_waits_keeps_its_token() {
        let (app, told) = app();
        let arrivals = app.state::<Arrivals>();
        let path = Path::new("one.pdf");
        let first = arrive(&app, &told, path);
        assert_eq!(arrive(&app, &told, path), first);
        assert_eq!(arrivals.take(&first).as_deref(), Some(path));
        assert_eq!(arrivals.take(&first), None);

        let next = arrive(&app, &told, path);
        assert_ne!(next, first);
        assert_eq!(arrivals.take(&next).as_deref(), Some(path));
        assert!(told.try_recv().is_err());
    }

    #[test]
    fn a_second_start_hands_its_file_on() {
        let (dir, path) = saved(b"");
        let folder = dir.path().to_str().unwrap();
        let (app, told) = app();
        let start = || {
            let args = ["signxline", "form.pdf"].map(str::to_owned).to_vec();
            second_start(app.handle(), args, folder.to_owned());
            app.state::<Arrivals>().take(&token(&told))
        };
        // It can come before there is a window.
        assert_eq!(start(), Some(path.clone()));
        crate::open_window(app.handle()).unwrap();
        assert_eq!(start(), Some(path));
    }

    /// With unsaved work, the page would ask to give it up for nothing.
    #[tokio::test]
    async fn only_a_regular_file_is_handed_on() {
        let (app, told) = app();
        let (dir, path) = saved(b"");
        for other in [dir.path().to_owned(), dir.path().join("missing.pdf")] {
            hand_on_file(app.handle(), || Some(other)).await.unwrap();
        }
        assert!(told.try_recv().is_err());
        let file = path.clone();
        hand_on_file(app.handle(), || Some(file)).await.unwrap();
        assert_eq!(app.state::<Arrivals>().take(&token(&told)), Some(path));
    }

    #[test]
    fn only_a_single_file_can_be_dropped() {
        let (app, told) = app();
        let (_dir, path) = saved(b"");
        let paths = [path.clone(), "other.pdf".into()];
        assert_eq!(single(&[]), None);
        assert_eq!(single(&paths), None);
        assert_eq!(single(&paths[..1]).as_ref(), Some(&path));
        dropped(app.handle(), &paths[..1]);
        assert_eq!(app.state::<Arrivals>().take(&token(&told)), Some(path));
    }

    #[test]
    fn the_first_file_that_macos_names_is_opened() {
        let (app, told) = app();
        let (dir, path) = saved(b"");
        let paths = [path, dir.path().join("other.pdf")];
        // It would convert to a path as well.
        let web: Url = "https://localhost/C:/a.pdf".parse().unwrap();
        assert_eq!(first_file(&[]), None);
        assert_eq!(first_file(std::slice::from_ref(&web)), None);

        let url = |path: &PathBuf| Url::from_file_path(path).unwrap();
        let [one, other] = paths.each_ref().map(url);
        let urls = [web, one, other];
        assert_eq!(first_file(&urls).as_ref(), Some(&paths[0]));
        opened(app.handle(), &urls);
        let taken = app.state::<Arrivals>().take(&token(&told));
        assert_eq!(taken.as_ref(), Some(&paths[0]));
    }

    // --------------------------------------------------- the command for them

    /// The same with these documents, and with a worker. The log is empty.
    fn app_with(documents: Documents) -> (App<MockRuntime>, Receiver<Value>) {
        log::testing::install();
        log::testing::take();
        let (app, told) = app();
        app.manage(PageLog::default());
        app.manage(documents);
        app.manage(workers());
        (app, told)
    }

    /// A file arrives. Returns the token that the page gets.
    fn arrive(app: &App<MockRuntime>, told: &Receiver<Value>, path: &Path) -> String {
        hand_on(app.handle(), path.to_owned());
        token(told)
    }

    /// As the page calls it.
    async fn open(app: &App<MockRuntime>, token: &str) -> Result<OpenOutcome, DocumentError> {
        open_dropped(app.handle().clone(), token.to_owned()).await
    }

    /// The log since the start of the test has only these lines, without their
    /// beginnings, and nothing of the file or its token.
    fn assert_logged(ends: &[&str], path: &Path, token: &str) {
        let log = log::testing::take();
        assert_eq!(log.lines().count(), ends.len(), "{log}");
        for (line, end) in log.lines().zip(ends) {
            assert!(line.ends_with(end), "{log}");
        }
        let folder = path.parent().unwrap().file_name().unwrap();
        for part in [folder.to_str().unwrap(), "form", token] {
            assert!(!log.contains(part), "{part} is in the log");
        }
    }

    #[tokio::test]
    async fn a_token_opens_its_file() {
        let (app, told) = app_with(Documents::default());
        let (_dir, path) = saved(&save_classic(one_page()));
        let token = arrive(&app, &told, &path);
        assert_eq!(open(&app, &token).await, Ok(OpenOutcome::Opened));
        let view = json!(app.state::<Documents>().view().unwrap());
        assert_eq!(view["name"], json!("form.pdf"));
        assert_eq!(open(&app, &token).await, Ok(OpenOutcome::Gone));
        assert_eq!(app.state::<Workers>().started(), 1);
        assert_logged(&[], &path, &token);
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_opened_uses_its_token_up() {
        let (app, told) = app_with(Documents::default());
        let (_dir, path) = saved(b"not a PDF");
        let token = arrive(&app, &told, &path);
        assert_eq!(open(&app, &token).await, Err(DocumentError::Damaged));
        assert_eq!(open(&app, &token).await, Ok(OpenOutcome::Gone));
        assert_logged(&["open_dropped failed: Damaged"], &path, &token);
    }

    #[tokio::test]
    async fn a_token_outlasts_the_question_about_unsaved_work() {
        let (app, told) = app_with(unsaved());
        let documents = app.state::<Documents>();
        let (_dir, path) = saved(&save_classic(one_page()));
        let token = arrive(&app, &told, &path);
        // Else the person could give up the work for nothing.
        let unknown = "0".repeat(32);
        assert_eq!(open(&app, &unknown).await, Ok(OpenOutcome::Gone));
        for _ in 0..2 {
            assert_eq!(open(&app, &token).await, Ok(OpenOutcome::Unsaved));
        }
        assert!(is_unsaved(&documents));
        assert_eq!(app.state::<Workers>().started(), 0);

        assert_eq!(documents.close(true), (CloseOutcome::Closed, false));
        assert_eq!(open(&app, &token).await, Ok(OpenOutcome::Opened));
        assert_eq!(open(&app, &token).await, Ok(OpenOutcome::Gone));
        assert_logged(&[], &path, &token);
    }

    #[tokio::test]
    async fn a_token_outlasts_an_update() {
        let (app, told) = app_with(Documents::default());
        let documents = app.state::<Documents>();
        let (_dir, path) = saved(&save_classic(one_page()));
        let token = arrive(&app, &told, &path);
        assert!(documents.hold());
        // Else the page would wait for the end of the update for nothing.
        let unknown = "0".repeat(32);
        assert_eq!(open(&app, &unknown).await, Ok(OpenOutcome::Gone));
        assert_eq!(open(&app, &token).await, Err(DocumentError::Updating));
        assert_eq!(app.state::<Workers>().started(), 0);

        // The update failed.
        documents.release();
        assert_eq!(open(&app, &token).await, Ok(OpenOutcome::Opened));
        assert_eq!(open(&app, &token).await, Ok(OpenOutcome::Gone));
        assert_logged(&["open_dropped failed: Updating"], &path, &token);
    }

    /// While the worker prepares the file, the person works on in the document before,
    /// or an update begins. `join!` first lets `open_dropped` run until it waits, then does
    /// that. The worker's answer can only arrive after both, because all of it is on
    /// one thread.
    #[tokio::test]
    async fn a_token_outlasts_what_comes_while_its_file_is_prepared() {
        for is_update in [false, true] {
            let (app, told) = app_with(form());
            let documents = app.state::<Documents>();
            let (_dir, path) = saved(&save_classic(one_page()));
            let token = arrive(&app, &told, &path);
            let meanwhile = async {
                if is_update {
                    assert!(documents.hold());
                } else {
                    change(&documents, "name", text("Ada")).unwrap();
                }
            };
            let (result, ()) = tokio::join!(open(&app, &token), meanwhile);
            // So the first look at the documents allowed it.
            assert_eq!(app.state::<Workers>().started(), 1);

            let mut logged = Vec::new();
            if is_update {
                assert_eq!(result, Err(DocumentError::Updating));
                logged.push("open_dropped failed: Updating");
                documents.release();
            } else {
                assert_eq!(result, Ok(OpenOutcome::Unsaved));
                assert_eq!(documents.close(true), (CloseOutcome::Closed, false));
            }
            assert_eq!(open(&app, &token).await, Ok(OpenOutcome::Opened));
            assert_eq!(open(&app, &token).await, Ok(OpenOutcome::Gone));
            assert_logged(&logged, &path, &token);
        }
    }
}
