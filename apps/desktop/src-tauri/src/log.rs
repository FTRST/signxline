//! The log file, limited in size, with one previous file.
//!
//! No log line may contain a path or anything from a document. Name a file by
//! its fixed name only, and an I/O error by its kind.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use tracing::{Level, Subscriber};
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt::{self, MakeWriter};
use tracing_subscriber::layer::SubscriberExt;

const FILE: &str = "signxline.log";
const PREVIOUS: &str = "signxline.log.1";
/// The most bytes in one file. Only a single longer line can pass it.
const LIMIT: u64 = 1_000_000;

/// Sends the app's log to a file in `dir`. Does nothing if a log is already
/// set. The app works without a log, so errors are ignored.
pub(crate) fn init(dir: &Path) {
    let _ = fs::create_dir_all(dir);
    let _ = tracing::subscriber::set_global_default(subscriber(LogFile::new(dir)));
}

/// Writes lines with a UTC time, the level and the module, without colours.
fn subscriber<W>(writer: W) -> impl Subscriber + Send + Sync
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    let levels = Targets::new()
        .with_default(Level::WARN)
        .with_target(env!("CARGO_CRATE_NAME"), Level::INFO);
    tracing_subscriber::registry()
        .with(levels)
        .with(fmt::layer().with_ansi(false).with_writer(writer))
}

/// The log file. It is opened again for each line: there are few lines, and so
/// a second instance of the app can write and rotate too.
///
/// Nothing stops two instances from rotating at the same moment. Then the
/// second one can replace the previous file with the one just begun, and the
/// older lines are lost. The files still can't grow without limit, so that is
/// accepted.
struct LogFile {
    dir: PathBuf,
    /// Held for a whole line, so that threads don't rotate at the same time.
    lock: Mutex<()>,
}

impl LogFile {
    fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
            lock: Mutex::new(()),
        }
    }

    fn append(&self, line: &[u8]) -> io::Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let path = self.dir.join(FILE);
        let size = match fs::metadata(&path) {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == ErrorKind::NotFound => 0,
            Err(error) => return Err(error),
        };
        if size > 0
            && size + line.len() as u64 > LIMIT
            && fs::rename(&path, self.dir.join(PREVIOUS)).is_err()
        {
            // Empty the file instead, so that it can't grow without limit. If
            // that fails too, the line is dropped.
            File::create(&path)?;
        }
        OpenOptions::new()
            .append(true)
            .create(true)
            .open(&path)?
            .write_all(line)
    }
}

/// `tracing-subscriber` passes each line in one call.
impl Write for &LogFile {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        // There is nowhere to report an error of the log itself.
        let _ = self.append(line);
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogFile {
    type Writer = &'a LogFile;

    fn make_writer(&'a self) -> Self::Writer {
        self
    }
}

/// Lets a unit test read what it logged.
///
/// `tracing` remembers for each log statement whether anyone wants it, and can
/// take the answer from a thread without a subscriber. With one subscriber per
/// test, lines were then missing at random. So there is one for the whole
/// process, and it keeps the lines of each thread apart.
#[cfg(test)]
pub(crate) mod testing {
    use std::cell::RefCell;
    use std::io::{self, Write};
    use std::sync::Once;

    thread_local! {
        static LINES: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }

    struct ThreadLines;

    impl Write for ThreadLines {
        fn write(&mut self, line: &[u8]) -> io::Result<usize> {
            LINES.with_borrow_mut(|lines| lines.extend_from_slice(line));
            Ok(line.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Must be called before the code under test logs for the first time, also
    /// by tests that don't read the lines.
    pub(crate) fn install() {
        static INSTALLED: Once = Once::new();
        INSTALLED.call_once(|| {
            tracing::subscriber::set_global_default(super::subscriber(|| ThreadLines)).unwrap();
        });
    }

    /// What this thread logged since the last call.
    pub(crate) fn take() -> String {
        String::from_utf8(LINES.take()).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use time::format_description::well_known::Rfc3339;
    use time::{OffsetDateTime, UtcOffset};

    /// Doesn't divide the limit, so a split line would show.
    const LINE: usize = 301;

    fn write_line(log: &LogFile, number: usize) {
        let line = format!("{number:0width$}\n", width = LINE - 1);
        log.make_writer().write_all(line.as_bytes()).unwrap();
    }

    /// The numbers in a file. Fails if a line isn't whole.
    fn numbers(path: &Path) -> Vec<usize> {
        let text = fs::read_to_string(path).unwrap();
        assert!(text.ends_with('\n'));
        text.lines()
            .map(|line| {
                assert_eq!(line.len(), LINE - 1);
                line.parse().unwrap()
            })
            .collect()
    }

    fn size(path: &Path) -> u64 {
        fs::metadata(path).unwrap().len()
    }

    #[test]
    fn log_is_limited() {
        let dir = tempfile::tempdir().unwrap();
        let log = LogFile::new(dir.path());
        let count = 3_000_000 / LINE + 1;
        for number in 0..count {
            write_line(&log, number);
        }

        let (current, previous) = (dir.path().join(FILE), dir.path().join(PREVIOUS));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        assert!(size(&current) <= LIMIT);
        assert!(size(&previous) <= LIMIT);
        // The file is only rotated when the next line doesn't fit.
        assert!(size(&previous) + LINE as u64 > LIMIT);

        // The newest lines are there, with no gap between the files.
        let mut kept = numbers(&previous);
        kept.extend(numbers(&current));
        let expected: Vec<usize> = (count - kept.len()..count).collect();
        assert_eq!(kept, expected);
    }

    #[test]
    fn log_continues_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let (current, previous) = (dir.path().join(FILE), dir.path().join(PREVIOUS));
        write_line(&LogFile::new(dir.path()), 1);
        write_line(&LogFile::new(dir.path()), 2);
        assert_eq!(numbers(&current), [1, 2]);

        // What is already there counts: one line fits exactly, the next doesn't.
        fs::write(&current, vec![b'x'; LIMIT as usize - LINE]).unwrap();
        let log = LogFile::new(dir.path());
        write_line(&log, 3);
        assert_eq!(size(&current), LIMIT);
        assert!(!previous.exists());
        write_line(&log, 4);
        assert_eq!(size(&previous), LIMIT);
        assert_eq!(numbers(&current), [4]);
    }

    #[test]
    fn failed_rotation_keeps_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        // A file can't replace a folder that isn't empty.
        let previous = dir.path().join(PREVIOUS);
        fs::create_dir(&previous).unwrap();
        fs::write(previous.join("file"), "").unwrap();

        let log = LogFile::new(dir.path());
        let count = 2_500_000 / LINE;
        for number in 0..count {
            write_line(&log, number);
        }
        let current = dir.path().join(FILE);
        assert!(size(&current) <= LIMIT);
        assert_eq!(numbers(&current).last(), Some(&(count - 1)));
        assert!(previous.is_dir());
    }

    #[test]
    fn failed_write_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        write_line(&LogFile::new(&missing), 1);
        assert!(!missing.exists());
    }

    #[test]
    fn two_instances_share_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let logs = [LogFile::new(dir.path()), LogFile::new(dir.path())];
        let count = 1_500_000 / LINE;
        for number in 0..count {
            write_line(&logs[number % 2], number);
        }
        let mut kept = numbers(&dir.path().join(PREVIOUS));
        kept.extend(numbers(&dir.path().join(FILE)));
        assert_eq!(kept, (0..count).collect::<Vec<_>>());
    }

    #[test]
    fn lines_have_time_and_level_and_are_filtered() {
        let dir = tempfile::tempdir().unwrap();
        tracing::subscriber::with_default(subscriber(LogFile::new(dir.path())), || {
            tracing::debug!("own debug");
            tracing::info!("own info");
            tracing::info!(target: "other_crate", "other info");
            tracing::warn!(target: "other_crate", "other warning");
        });

        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(lines[0].contains(" INFO ") && lines[0].ends_with("own info"));
        assert!(lines[1].contains(" WARN ") && lines[1].ends_with("other warning"));
        assert!(!text.contains('\u{1b}'), "colour codes");
        for line in lines {
            let time = line.split(' ').next().unwrap();
            let time = OffsetDateTime::parse(time, &Rfc3339).unwrap();
            assert_eq!(time.offset(), UtcOffset::UTC);
        }
    }

    /// `init` works once per process, and the other tests need their own
    /// subscriber. So this test starts itself again in a process of its own.
    #[test]
    fn second_init_changes_nothing() {
        const CHILD: &str = "SIGNXLINE_TEST_LOG_INIT";
        if std::env::var_os(CHILD).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "log::tests::second_init_changes_nothing"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            // With a wrong name, no test would run, and that is a success too.
            assert!(
                output.status.success() && text.contains("1 passed"),
                "{text}{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("missing").join("first");
        let second = dir.path().join("second");
        init(&first);
        tracing::warn!("after the first init");
        init(&second);
        tracing::warn!("after the second init");

        let text = fs::read_to_string(first.join(FILE)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(lines[0].ends_with("after the first init"), "{text}");
        assert!(lines[1].ends_with("after the second init"), "{text}");
        assert!(!second.join(FILE).exists());
    }
}
