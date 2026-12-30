//! The clean-up of expired OAuth rows: pending console and authorization requests,
//! login sessions, codes and refresh tokens past their time (see
//! `Tx::delete_expired_oauth` for what each table keeps). The job queue
//! runs it once an hour (`apps/signxline`, kind `oauth.cleanup`).

use signxline_store::{Store, StoreError};
use time::OffsetDateTime;

/// Deletes the rows that have expired at `now`, in one transaction, and
/// returns how many it deleted.
pub async fn run(store: &dyn Store, now: OffsetDateTime) -> Result<u64, StoreError> {
    let mut tx = store.begin().await?;
    tx.cleanup_signups(now).await?;
    let deleted = tx.delete_expired_oauth(now).await?;
    tx.commit().await?;
    Ok(deleted)
}
