use std::fmt;

/// Why a recorded migration doesn't match the binary's (spec §4.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MismatchReason {
    /// The database ran it; the binary has no migration with its version.
    Missing,
    /// The binary has its version under another name.
    Renamed,
    /// The binary's file differs from the one the database ran.
    Changed,
    /// The binary has it below the database's highest version, and the
    /// database never ran it.
    Skipped,
}

impl fmt::Display for MismatchReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            MismatchReason::Missing => "is missing",
            MismatchReason::Renamed => "was renamed",
            MismatchReason::Changed => "was changed",
            MismatchReason::Skipped => "was skipped",
        })
    }
}

/// Errors from the store. None of them carries query parameters, so they are
/// safe to log.
#[derive(thiserror::Error, Debug)]
pub enum StoreError {
    #[error("not found")]
    NotFound,
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("the lease on this job was lost to another worker")]
    LeaseLost,
    #[error("the database schema is at version {db}, newer than this binary's {binary}")]
    SchemaTooNew { db: i64, binary: i64 },
    #[error("migration {version} {reason} since it was applied")]
    MigrationMismatch {
        version: i64,
        reason: MismatchReason,
    },
    #[error("database error: {0}")]
    Db(String),
    /// The database stayed locked by another writer for the whole wait
    /// (SQLite's `busy_timeout`). Trying again later can succeed.
    #[error("the database is busy: {0}")]
    Busy(String),
}

impl From<sqlx::Error> for StoreError {
    fn from(e: sqlx::Error) -> Self {
        match e.as_database_error() {
            Some(db) if db.is_unique_violation() => {
                StoreError::Conflict(db.constraint().unwrap_or("unique constraint").to_owned())
            }
            Some(db) if sqlite_busy(db) => StoreError::Busy(e.to_string()),
            _ => StoreError::Db(e.to_string()),
        }
    }
}

/// `SQLITE_BUSY` or `SQLITE_LOCKED`, with any extended code.
fn sqlite_busy(db: &dyn sqlx::error::DatabaseError) -> bool {
    db.try_downcast_ref::<sqlx::sqlite::SqliteError>().is_some()
        && db
            .code()
            .and_then(|c| c.parse::<i32>().ok())
            .is_some_and(|c| matches!(c & 0xff, 5 | 6))
}
