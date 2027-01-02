//! Delivered messages, including live links and codes.
use crate::{Message, Outcome, Provider, SmsConfigError};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub(crate) struct Log {
    dir: PathBuf,
    calls: bool,
    whatsapp: bool,
}

impl Log {
    pub(crate) fn new(dir: &Path, calls: bool, whatsapp: bool) -> Result<Self, SmsConfigError> {
        prepare(dir).map_err(|_| SmsConfigError("dir must be writable and private (mode 0700)"))?;
        Ok(Self {
            dir: dir.into(),
            calls,
            whatsapp,
        })
    }
}

#[async_trait::async_trait]
impl Provider for Log {
    fn supports_calls(&self) -> bool {
        self.calls
    }
    fn supports_whatsapp(&self) -> bool {
        self.whatsapp
    }
    async fn send(&self, message: Message<'_>) -> Outcome {
        let dir = self.dir.clone();
        let Ok(bytes) = serde_json::to_vec(&message) else {
            return Outcome::refused();
        };
        match tokio::task::spawn_blocking(move || write(&dir, &bytes)).await {
            Ok(Ok(())) => Outcome::Taken,
            Ok(Err(_)) => Outcome::Busy,
            Err(_) => Outcome::InDoubt,
        }
    }
}

/// Makes the folder if it isn't there, and refuses one that others can open.
fn prepare(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::metadata(dir)?.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::other(
                "sms.dir can be opened by others, and messages hold working links; \
                 give it mode 0700 or name another folder",
            ));
        }
    }
    Ok(())
}

/// The name is the time, for the order, and a random ID.
fn write(dir: &Path, message: &[u8]) -> io::Result<()> {
    prepare(dir)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let millis = now.unwrap_or_default().as_millis();
    write_as(dir, &format!("{millis:013}-{}", Uuid::new_v4()), message)
}

/// The file gets its name once it is complete. If that fails, nothing is left.
fn write_as(dir: &Path, name: &str, message: &[u8]) -> io::Result<()> {
    let part = dir.join(format!("{name}.part"));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&part)?;
    let written = file.write_all(message);
    drop(file);
    let done = written.and_then(|()| fs::rename(&part, dir.join(format!("{name}.json"))));
    if done.is_err() {
        // The first error is the one to report.
        let _ = fs::remove_file(&part);
    }
    done
}
