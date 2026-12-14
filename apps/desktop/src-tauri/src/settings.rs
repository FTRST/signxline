//! The settings, one JSON file in the app's configuration folder.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::commands::Limit;

const FILE: &str = "settings.json";
/// Where a file goes that the app couldn't read.
const BAD_FILE: &str = "settings.json.bad";
/// The most warnings about the file that are logged per start. The page can
/// change a setting without end, and each time the file is read again if it
/// couldn't be read before.
const MAX_WARNINGS: u64 = 20;

/// The field names are the file format. Unknown fields are ignored and missing
/// ones get their default, so that versions can read each other's file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    /// Whether the app looks for updates by itself.
    pub(crate) auto_check: bool,
    /// When it last did, whether or not that worked.
    #[serde(with = "time::serde::rfc3339::option")]
    pub(crate) last_auto_check: Option<OffsetDateTime>,
    /// The version that an installation was started for.
    pub(crate) update_started: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_check: true,
            last_auto_check: None,
            update_started: None,
        }
    }
}

/// The settings in memory and their file. Threads can share it.
pub(crate) struct SettingsStore {
    /// None if the system names no configuration folder.
    dir: Option<PathBuf>,
    warnings: Limit,
    state: Mutex<State>,
}

struct State {
    settings: Settings,
    /// There is a file whose content isn't in `settings`, because it couldn't
    /// be read. It must not be overwritten.
    unread_file: bool,
}

impl SettingsStore {
    /// Reads the settings in `dir`. Never fails: what can't be read gives the
    /// defaults and a warning in the log.
    pub(crate) fn open(dir: &Path) -> Self {
        let warnings = Limit::new("settings warnings", MAX_WARNINGS);
        let state = load(dir, &warnings);
        Self {
            dir: Some(dir.to_owned()),
            warnings,
            state: Mutex::new(state),
        }
    }

    /// The defaults, with no place to save a change: every `update` fails.
    pub(crate) fn without_folder() -> Self {
        Self {
            dir: None,
            warnings: Limit::new("settings warnings", MAX_WARNINGS),
            state: Mutex::new(State {
                settings: Settings::default(),
                unread_file: false,
            }),
        }
    }

    /// The settings as the file has them now. Another instance of the app may
    /// have changed it since this one started. If the file can't be read, the
    /// settings in memory.
    pub(crate) fn get(&self) -> Settings {
        let mut state = self.lock();
        if let Some(dir) = &self.dir {
            let fresh = load(dir, &self.warnings);
            if fresh.unread_file {
                state.unread_file = true;
            } else {
                *state = fresh;
            }
        }
        state.settings.clone()
    }

    /// Changes the settings and saves them. If saving fails, the settings in
    /// memory stay as they were.
    ///
    /// The file is read again first, and the change is made to what it says,
    /// so that a change another instance of the app saved isn't undone. If it
    /// can't be read, it is kept as `settings.json.bad`. If that isn't possible
    /// either, this fails.
    pub(crate) fn update(&self, f: impl FnOnce(&mut Settings)) -> io::Result<()> {
        let Some(dir) = &self.dir else {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "there is no configuration folder",
            ));
        };
        // Held until the file is written, so that no change in this instance is
        // lost.
        let mut state = self.lock();
        let mut next = load(dir, &self.warnings);
        f(&mut next.settings);
        save(dir, &next, &self.warnings)?;
        next.unread_file = false;
        *state = next;
        Ok(())
    }

    /// A thread that panicked in `update` left the old state whole, so the lock
    /// can still be used.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Reads the file. One that isn't valid is moved out of the way; one that can't
/// be read at all is left alone, because the reason may pass.
fn load(dir: &Path, warnings: &Limit) -> State {
    let defaults = |unread_file| State {
        settings: Settings::default(),
        unread_file,
    };
    let json = match fs::read(dir.join(FILE)) {
        Ok(json) => json,
        Err(error) if error.kind() == ErrorKind::NotFound => return defaults(false),
        Err(error) => {
            if warnings.allows() {
                tracing::warn!("{FILE} can't be read, using the defaults: {}", error.kind());
            }
            return defaults(true);
        }
    };
    match serde_json::from_slice(&json) {
        Ok(settings) => State {
            settings,
            unread_file: false,
        },
        // The error isn't logged, because it can quote the file.
        Err(_) => {
            if warnings.allows() {
                tracing::warn!("{FILE} is damaged, using the defaults");
            }
            defaults(move_aside(dir, warnings).is_err())
        }
    }
}

/// Keeps a file that the app can't use under another name, in place of an older
/// one.
fn move_aside(dir: &Path, warnings: &Limit) -> io::Result<()> {
    let result = fs::rename(dir.join(FILE), dir.join(BAD_FILE));
    match &result {
        // Without the limit, because this is how a user finds the old file. It
        // can't repeat without end: the file that the app can't use is gone.
        Ok(()) => tracing::warn!("the old {FILE} is now {BAD_FILE}"),
        Err(error) => {
            if warnings.allows() {
                tracing::warn!("{FILE} can't be renamed: {}", error.kind());
            }
        }
    }
    result
}

/// Writes a new file and then puts it in place of the old one, so that there is
/// a whole file at any time.
fn save(dir: &Path, state: &State, warnings: &Limit) -> io::Result<()> {
    let mut json = serde_json::to_vec_pretty(&state.settings)?;
    json.push(b'\n');
    fs::create_dir_all(dir)?;
    // A second instance of the app must not write to the same temporary file.
    let temporary = dir.join(format!("{FILE}.{}.tmp", std::process::id()));
    let result = write_synced(&temporary, &json).and_then(|()| {
        if state.unread_file {
            move_aside(dir, warnings)?;
        }
        fs::rename(&temporary, dir.join(FILE))
    });
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn write_synced(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(content)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log;
    use tempfile::TempDir;

    /// Every test that can log starts with this, so that the subscriber is there
    /// before the first line. See `log::testing`.
    fn tempdir() -> io::Result<TempDir> {
        log::testing::install();
        tempfile::tempdir()
    }

    fn dir_with(json: &str) -> TempDir {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join(FILE), json).unwrap();
        dir
    }

    fn read(dir: &TempDir, name: &str) -> String {
        fs::read_to_string(dir.path().join(name)).unwrap()
    }

    /// The names in the folder, sorted. Shows that no temporary file is left.
    fn names(dir: &TempDir) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn example() -> Settings {
        Settings {
            auto_check: false,
            // 2026-12-03T10:20:30Z
            last_auto_check: Some(OffsetDateTime::from_unix_timestamp(1_796_293_230).unwrap()),
            update_started: Some("0.2.0".to_owned()),
        }
    }

    /// Puts a folder where the settings file should be. Reading that fails on
    /// every system, also for root.
    fn make_unreadable(dir: &TempDir) {
        fs::create_dir(dir.path().join(FILE)).unwrap();
        fs::write(dir.path().join(FILE).join("content"), "old").unwrap();
    }

    #[test]
    fn missing_file_is_defaults() {
        let dir = tempdir().unwrap();
        let settings = SettingsStore::open(dir.path()).get();
        assert_eq!(settings, Settings::default());
        assert!(settings.auto_check);
        assert_eq!(settings.last_auto_check, None);
        assert_eq!(settings.update_started, None);
        assert!(names(&dir).is_empty());
    }

    #[test]
    fn saved_settings_are_read_back() {
        let dir = tempdir().unwrap();
        let store = SettingsStore::open(dir.path());
        store.update(|settings| *settings = example()).unwrap();
        assert_eq!(store.get(), example());
        assert_eq!(SettingsStore::open(dir.path()).get(), example());

        // Again, now that there is a file to replace.
        store.update(|settings| settings.auto_check = true).unwrap();
        let expected = Settings {
            auto_check: true,
            ..example()
        };
        assert_eq!(SettingsStore::open(dir.path()).get(), expected);
        assert_eq!(names(&dir), [FILE]);
    }

    /// Other versions of the app read this file. A renamed field would lose its
    /// value without an error.
    #[test]
    fn file_content_is_fixed() {
        let dir = tempdir().unwrap();
        let store = SettingsStore::open(dir.path());
        store.update(|settings| *settings = example()).unwrap();
        let expected = r#"{
  "auto_check": false,
  "last_auto_check": "2026-12-03T10:20:30Z",
  "update_started": "0.2.0"
}
"#;
        assert_eq!(read(&dir, FILE), expected);
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let dir = dir_with(r#"{"auto_check": false, "from_a_newer_version": {"a": [1]}}"#);
        assert!(!SettingsStore::open(dir.path()).get().auto_check);
        assert_eq!(names(&dir), [FILE]);
    }

    #[test]
    fn missing_fields_are_defaults() {
        let dir = dir_with(r#"{"update_started": "0.2.0"}"#);
        let expected = Settings {
            update_started: Some("0.2.0".to_owned()),
            ..Settings::default()
        };
        assert_eq!(SettingsStore::open(dir.path()).get(), expected);

        let dir = dir_with("{}");
        assert_eq!(SettingsStore::open(dir.path()).get(), Settings::default());
        assert_eq!(names(&dir), [FILE]);
    }

    #[test]
    fn damaged_file_is_kept_and_defaults_are_used() {
        for damaged in [
            "",
            r#"{"auto_check": fal"#,
            r#"{"auto_check": "no"}"#,
            r#"{"auto_check": false, "last_auto_check": "yesterday"}"#,
        ] {
            let dir = dir_with(damaged);
            fs::write(dir.path().join(BAD_FILE), "an older one").unwrap();
            let store = SettingsStore::open(dir.path());
            assert_eq!(store.get(), Settings::default(), "{damaged}");
            assert_eq!(names(&dir), [BAD_FILE], "{damaged}");
            assert_eq!(read(&dir, BAD_FILE), damaged);

            store.update(|settings| *settings = example()).unwrap();
            assert_eq!(SettingsStore::open(dir.path()).get(), example());
            assert_eq!(read(&dir, BAD_FILE), damaged);
        }
    }

    #[cfg(unix)]
    #[test]
    fn failed_write_leaves_the_old_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir().unwrap();
        let store = SettingsStore::open(dir.path());
        store.update(|settings| *settings = example()).unwrap();
        let before = read(&dir, FILE);

        let set_mode = |mode| {
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(mode)).unwrap();
        };
        set_mode(0o500);
        let probe = File::create(dir.path().join("probe"));
        let result = store.update(|settings| settings.auto_check = true);
        // Before anything can fail, so that the folder can be removed.
        set_mode(0o700);

        assert!(
            probe.is_err(),
            "a read-only folder doesn't stop root: run the tests as a normal user"
        );
        assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(store.get(), example());
        assert_eq!(read(&dir, FILE), before);
        assert_eq!(names(&dir), [FILE]);
    }

    #[test]
    fn folder_is_made_on_the_first_write() {
        let parent = tempdir().unwrap();
        let dir = parent.path().join("a").join("b");
        let store = SettingsStore::open(&dir);
        assert!(names(&parent).is_empty());
        store.update(|settings| *settings = example()).unwrap();
        assert_eq!(SettingsStore::open(&dir).get(), example());
    }

    #[test]
    fn unreadable_file_is_moved_aside_by_the_next_update() {
        let dir = tempdir().unwrap();
        make_unreadable(&dir);
        let store = SettingsStore::open(dir.path());
        assert_eq!(store.get(), Settings::default());
        assert_eq!(names(&dir), [FILE]);

        store.update(|settings| *settings = example()).unwrap();
        assert_eq!(SettingsStore::open(dir.path()).get(), example());
        assert_eq!(names(&dir), [FILE, BAD_FILE]);
        let kept = dir.path().join(BAD_FILE).join("content");
        assert_eq!(fs::read_to_string(kept).unwrap(), "old");
    }

    #[test]
    fn file_that_is_readable_again_is_used_by_the_next_update() {
        let dir = tempdir().unwrap();
        make_unreadable(&dir);
        let store = SettingsStore::open(dir.path());
        fs::remove_dir_all(dir.path().join(FILE)).unwrap();
        fs::write(dir.path().join(FILE), r#"{"auto_check": false}"#).unwrap();

        store
            .update(|settings| settings.update_started = Some("0.2.0".to_owned()))
            .unwrap();
        let expected = Settings {
            auto_check: false,
            last_auto_check: None,
            update_started: Some("0.2.0".to_owned()),
        };
        assert_eq!(store.get(), expected);
        assert_eq!(SettingsStore::open(dir.path()).get(), expected);
        assert_eq!(names(&dir), [FILE]);
    }

    #[test]
    fn change_saved_by_another_instance_is_kept() {
        let dir = tempdir().unwrap();
        let first = SettingsStore::open(dir.path());
        let second = SettingsStore::open(dir.path());

        second
            .update(|settings| settings.auto_check = false)
            .unwrap();
        assert!(!first.get().auto_check);

        let now = example().last_auto_check;
        first
            .update(|settings| settings.last_auto_check = now)
            .unwrap();
        let saved = SettingsStore::open(dir.path()).get();
        assert!(!saved.auto_check);
        assert_eq!(saved.last_auto_check, now);
        assert_eq!(second.get(), saved);
    }

    #[test]
    fn file_that_cannot_be_kept_is_not_overwritten() {
        let dir = dir_with("damaged");
        // A file can't replace a folder that isn't empty.
        fs::create_dir(dir.path().join(BAD_FILE)).unwrap();
        fs::write(dir.path().join(BAD_FILE).join("content"), "").unwrap();

        let store = SettingsStore::open(dir.path());
        for _ in 0..2 {
            assert!(store.update(|settings| *settings = example()).is_err());
            assert_eq!(store.get(), Settings::default());
            assert_eq!(read(&dir, FILE), "damaged");
            assert_eq!(names(&dir), [FILE, BAD_FILE]);
        }
    }

    #[test]
    fn repeated_changes_cannot_fill_the_log() {
        let dir = dir_with("damaged");
        // As above, the file can't be kept, so each change reads it again.
        fs::create_dir(dir.path().join(BAD_FILE)).unwrap();
        fs::write(dir.path().join(BAD_FILE).join("content"), "").unwrap();

        log::testing::take();
        let store = SettingsStore::open(dir.path());
        for _ in 0..50 {
            assert!(store.update(|s| s.auto_check = false).is_err());
        }
        let text = log::testing::take();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 21, "{text}");
        assert!(lines[0].contains("settings.json is damaged"), "{text}");
        assert!(lines[1].contains("settings.json can't be renamed"));
        assert!(lines[20].ends_with("more settings warnings are not logged"));

        // Only the log is limited: the file is still looked at.
        fs::remove_dir_all(dir.path().join(BAD_FILE)).unwrap();
        store.update(|settings| *settings = example()).unwrap();
        assert_eq!(SettingsStore::open(dir.path()).get(), example());
        assert_eq!(read(&dir, BAD_FILE), "damaged");
    }

    #[test]
    fn kept_file_is_logged_once_also_after_the_limit() {
        let damaged = dir_with("damaged");
        let unreadable = tempdir().unwrap();
        make_unreadable(&unreadable);
        // The first is renamed when it is read, the second before the new file
        // takes its place.
        for dir in [&damaged, &unreadable] {
            let in_the_way = dir.path().join(BAD_FILE);
            fs::create_dir(&in_the_way).unwrap();
            fs::write(in_the_way.join("content"), "").unwrap();
            let store = SettingsStore::open(dir.path());
            for _ in 0..50 {
                assert!(store.update(|s| s.auto_check = false).is_err());
            }
            fs::remove_dir_all(&in_the_way).unwrap();

            log::testing::take();
            for _ in 0..3 {
                store.update(|s| s.auto_check = false).unwrap();
            }
            let text = log::testing::take();
            assert_eq!(text.lines().count(), 1, "{text}");
            let end = "the old settings.json is now settings.json.bad\n";
            assert!(text.contains(" WARN ") && text.ends_with(end), "{text}");
        }
    }

    #[test]
    fn without_a_folder_nothing_is_saved() {
        let store = SettingsStore::without_folder();
        assert!(store.update(|settings| *settings = example()).is_err());
        assert_eq!(store.get(), Settings::default());
    }

    #[test]
    fn threads_do_not_lose_changes() {
        let dir = tempdir().unwrap();
        let store = SettingsStore::open(dir.path());
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..10 {
                        store
                            .update(|settings| {
                                settings.update_started.get_or_insert_default().push('x');
                            })
                            .unwrap();
                    }
                });
            }
        });
        let expected = Some("x".repeat(40));
        assert_eq!(store.get().update_started, expected);
        assert_eq!(
            SettingsStore::open(dir.path()).get().update_started,
            expected
        );
    }

    #[test]
    fn panic_in_an_update_does_not_break_the_store() {
        let dir = tempdir().unwrap();
        let store = SettingsStore::open(dir.path());
        let result = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    store.update(|settings| {
                        settings.auto_check = false;
                        panic!("on purpose");
                    })
                })
                .join()
        });
        assert!(result.is_err());
        assert_eq!(store.get(), Settings::default());
        store.update(|settings| *settings = example()).unwrap();
        assert_eq!(store.get(), example());
    }

    #[test]
    fn warnings_have_no_path_and_no_content() {
        let damaged = dir_with(r#"{"auto_check": "private"}"#);
        let unreadable = tempdir().unwrap();
        make_unreadable(&unreadable);

        log::testing::take();
        SettingsStore::open(damaged.path());
        SettingsStore::open(unreadable.path())
            .update(|_| {})
            .unwrap();

        let text = log::testing::take();
        assert!(text.contains("settings.json is damaged"), "{text}");
        assert!(text.contains("settings.json can't be read"), "{text}");
        assert!(text.contains("is now settings.json.bad"), "{text}");
        assert!(!text.contains("private"), "{text}");
        for dir in [&damaged, &unreadable] {
            let name = dir.path().file_name().unwrap().to_str().unwrap();
            assert!(!text.contains(name), "{text}");
        }
    }
}
