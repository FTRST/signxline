//! Keep the file open for the life of the app. Never unlink it, as a
//! second instance could then lock a different file under the same name.
use super::Error;
use std::{
    fs::TryLockError,
    fs::{self, File},
    path::Path,
};

pub(super) fn take(dir: &Path) -> Result<File, Error> {
    fs::create_dir_all(dir).map_err(|_| Error::File)?;
    let mut options = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("server.lock"))
        .map_err(|_| Error::File)?;
    file.try_lock().map_err(|e| match e {
        TryLockError::WouldBlock => Error::SecondInstance,
        TryLockError::Error(_) => Error::File,
    })?;
    Ok(file)
}
