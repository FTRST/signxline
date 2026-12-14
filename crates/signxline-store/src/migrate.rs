//! The migration checks of the Plan 1.1 design refresh, §4.2. The drivers
//! read the recorded rows and apply migrations; the decisions are here.

use sha2::{Digest, Sha256};

use crate::{MismatchReason, StoreError};

/// One migration file, embedded in the binary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

/// Where a database stands against a list of migrations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemaState {
    /// Every migration has run.
    Current { version: i64 },
    /// Some migrations above `db` haven't run yet.
    Pending { db: i64, binary: i64 },
    /// No migration has run.
    Empty { binary: i64 },
}

/// Lower-case hex SHA-256 of `sql`, with every `\r\n` read as `\n`, so a
/// Windows checkout gives the same value.
pub fn migration_checksum(sql: &str) -> String {
    let digest = Sha256::digest(sql.replace("\r\n", "\n").as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// A row of `schema_migration`.
#[derive(Clone, Debug)]
pub(crate) struct Applied {
    pub version: i64,
    pub name: String,
    pub checksum: String,
}

/// Compares the recorded rows with the binary's list. Fails on a newer
/// schema, or on a recorded migration that is missing, renamed or changed,
/// or on one of the binary's that was skipped.
pub(crate) fn check(applied: &[Applied], list: &[Migration]) -> Result<SchemaState, StoreError> {
    let db = applied.iter().map(|a| a.version).max().unwrap_or(0);
    let binary = list.iter().map(|m| m.version).max().unwrap_or(0);
    if db > binary {
        return Err(StoreError::SchemaTooNew { db, binary });
    }
    let mismatch = |version, reason| Err(StoreError::MigrationMismatch { version, reason });
    let mut sorted: Vec<&Applied> = applied.iter().collect();
    sorted.sort_by_key(|a| a.version);
    for a in sorted {
        match list.iter().find(|m| m.version == a.version) {
            None => return mismatch(a.version, MismatchReason::Missing),
            Some(m) if m.name != a.name => return mismatch(a.version, MismatchReason::Renamed),
            Some(m) if migration_checksum(m.sql) != a.checksum => {
                return mismatch(a.version, MismatchReason::Changed);
            }
            Some(_) => {}
        }
    }
    let mut skipped: Vec<i64> = list
        .iter()
        .filter(|m| m.version < db && !applied.iter().any(|a| a.version == m.version))
        .map(|m| m.version)
        .collect();
    skipped.sort_unstable();
    if let Some(&version) = skipped.first() {
        return mismatch(version, MismatchReason::Skipped);
    }
    Ok(if applied.is_empty() && binary > 0 {
        SchemaState::Empty { binary }
    } else if db < binary {
        SchemaState::Pending { db, binary }
    } else {
        SchemaState::Current { version: db }
    })
}

/// The migrations of `list` above `db`, in order.
pub(crate) fn pending(list: &[Migration], db: i64) -> Vec<&Migration> {
    let mut out: Vec<&Migration> = list.iter().filter(|m| m.version > db).collect();
    out.sort_by_key(|m| m.version);
    out
}
