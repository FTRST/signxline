//! Replace the whole file, so a failed write leaves the last copy.
use super::Error;
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::Path,
};

pub(super) fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, Error> {
    bytes(path)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| Error::File))
        .transpose()
}

/// None if there is no file. A caller that treats a damaged file in another way than one
/// that can't be read now reads it with this.
pub(super) fn bytes(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Error::File),
    }
}

pub(super) fn write(path: &Path, value: &impl Serialize) -> Result<(), Error> {
    let dir = path.parent().ok_or(Error::File)?;
    // NamedTempFile creates the file with mode 0600 on Unix.
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|_| Error::File)?;
    serde_json::to_writer(&mut file, value).map_err(|_| Error::File)?;
    file.flush()
        .and_then(|_| file.as_file().sync_all())
        .map_err(|_| Error::File)?;
    file.persist(path).map_err(|_| Error::File)?;
    Ok(())
}
