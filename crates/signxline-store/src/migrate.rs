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

impl Migration {
    /// The oldest schema version whose servers still work once this has run, from
    /// the first line: `-- oldest-server: 0012`. Without it, or with `this`, only
    /// servers that know this migration do (CONTRIBUTING.md, "Migrations and
    /// running servers").
    pub fn oldest_server(&self) -> i64 {
        let line = self.sql.lines().next().unwrap_or_default();
        let number = line.strip_prefix("-- oldest-server: ").unwrap_or_default();
        // As scripts/check-migrations.sh reads it.
        let is_number = number.len() == 4 && number.bytes().all(|b| b.is_ascii_digit());
        let number = number.parse().ok().filter(|_| is_number);
        number
            .filter(|n| (1..self.version).contains(n))
            .unwrap_or(self.version)
    }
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
    /// A newer version has migrated the database, and this one still works with
    /// it.
    Ahead { db: i64, binary: i64 },
}

/// Lower-case hex SHA-256 of `sql`, with every `\r\n` read as `\n`, so a
/// Windows checkout gives the same value.
pub fn migration_checksum(sql: &str) -> String {
    let digest = Sha256::digest(sql.replace("\r\n", "\n").as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// A row of `schema_migration`, with that of `schema_support`. The latter is a
/// table of its own, because the first releases made the former without it.
#[derive(Clone, Debug)]
pub(crate) struct Applied {
    pub version: i64,
    pub name: String,
    pub checksum: String,
    /// [`Migration::oldest_server`] of a migration that ran since it is recorded.
    pub oldest_server: Option<i64>,
}

/// Compares the recorded rows with the binary's list. Fails on a newer
/// schema that doesn't say that this binary still works with it, or on a recorded migration that is missing, renamed or changed,
/// or on one of the binary's that was skipped.
pub(crate) fn check(applied: &[Applied], list: &[Migration]) -> Result<SchemaState, StoreError> {
    let db = applied.iter().map(|a| a.version).max().unwrap_or(0);
    let binary = latest(list);
    let newer = applied.iter().filter(|a| a.version > binary);
    let works = |a: &Applied| a.oldest_server.is_some_and(|oldest| oldest <= binary);
    if !newer.into_iter().all(works) {
        return Err(StoreError::SchemaTooNew { db, binary });
    }
    let mismatch = |version, reason| Err(StoreError::MigrationMismatch { version, reason });
    let mut sorted: Vec<&Applied> = applied.iter().filter(|a| a.version <= binary).collect();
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
    } else if db > binary {
        SchemaState::Ahead { db, binary }
    } else if db < binary {
        SchemaState::Pending { db, binary }
    } else {
        SchemaState::Current { version: db }
    })
}

/// The version of the last migration that `list` knows.
pub(crate) fn latest(list: &[Migration]) -> i64 {
    list.iter().map(|m| m.version).max().unwrap_or(0)
}

/// Adds what `schema_support` says to the rows of `schema_migration`. Read it
/// after them: then a migration that commits in between is in neither or in both.
pub(crate) fn with_support(applied: &mut [Applied], support: &[(i64, i64)]) {
    for (version, oldest) in support {
        if let Some(a) = applied.iter_mut().find(|a| a.version == *version) {
            a.oldest_server = Some(*oldest);
        }
    }
}

/// The migrations of `list` above `db`, in order.
pub(crate) fn pending(list: &[Migration], db: i64) -> Vec<&Migration> {
    let mut out: Vec<&Migration> = list.iter().filter(|m| m.version > db).collect();
    out.sort_by_key(|m| m.version);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oldest_server_of_the_first_line() {
        let oldest = |sql| {
            let m = Migration {
                version: 12,
                name: "a",
                sql,
            };
            m.oldest_server()
        };
        assert_eq!(oldest("-- oldest-server: 0009\nSELECT 1;"), 9);
        assert_eq!(oldest("-- oldest-server: 0009\r\nSELECT 1;"), 9);
        // Everything else means that no older one works.
        for sql in [
            "",
            "SELECT 1;",
            "SELECT 1;\n-- oldest-server: 0009",
            "-- oldest-server: this",
            "-- oldest-server: 9",
            "-- oldest-server: 0009 ",
            "-- oldest-server: 00\r09",
            "-- oldest-server: -009",
            "-- oldest-server: 0000",
            "-- oldest-server: 0012",
            "-- oldest-server: 0013",
        ] {
            assert_eq!(oldest(sql), 12, "{sql:?}");
        }
    }
}
