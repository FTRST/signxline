//! Lists for bulk sends. Each belongs to one member of an account, and nobody
//! else gets it, an admin neither. Times are UTC Unix milliseconds.
use crate::StoreError;
use async_trait::async_trait;
use signxline_core::{AccountId, EnvelopeId, UserId};
use std::fmt;
use uuid::Uuid;

/// Whose lists and batches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner {
    pub account: AccountId,
    pub user: UserId,
}

#[derive(Clone, PartialEq, Eq)]
pub struct BulkList {
    pub id: Uuid,
    /// Goes up with each change.
    pub revision: u64,
    pub name: String,
    /// JSON, opaque to the store.
    pub copies: String,
    pub created_at: i64,
}

impl fmt::Debug for BulkList {
    /// Without the name and the copies, which hold people.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BulkList")
            .field("id", &self.id)
            .field("revision", &self.revision)
            .field("created_at", &self.created_at)
            .finish_non_exhaustive()
    }
}

/// A list without its copies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BulkListSummary {
    pub id: Uuid,
    pub name: String,
    pub created_at: i64,
}

pub struct BulkBatch {
    pub id: Uuid,
    pub owner: Owner,
    pub list: Uuid,
    pub source: EnvelopeId,
    pub name: String,
    pub submitted_at: i64,
}
pub struct BulkCopy {
    pub child: EnvelopeId,
    pub state: String,
    pub copy: String,
    pub error: Option<String>,
    pub settled_at: Option<i64>,
}
#[async_trait]
pub trait BulkTx: Send {
    async fn lock_bulk_account(&mut self, account: AccountId) -> Result<(), StoreError>;
    async fn insert_batch(&mut self, batch: &BulkBatch) -> Result<(), StoreError>;
    async fn insert_copy(
        &mut self,
        batch: &BulkBatch,
        ordinal: i32,
        child: EnvelopeId,
        copy: &str,
    ) -> Result<(), StoreError>;
    async fn copy_account(&mut self, child: EnvelopeId) -> Result<Option<AccountId>, StoreError>;
    async fn hold_copy(
        &mut self,
        lock: &crate::RightsLock,
        child: EnvelopeId,
    ) -> Result<Option<(BulkBatch, BulkCopy)>, StoreError>;
    async fn settle_copy(
        &mut self,
        child: EnvelopeId,
        error: Option<&str>,
        at: i64,
    ) -> Result<(), StoreError>;
    async fn bulk_report(
        &mut self,
        owner: Owner,
        batch: Uuid,
    ) -> Result<Option<(BulkBatch, Vec<BulkCopy>)>, StoreError>;
    async fn missing_copies(
        &mut self,
        limit: i64,
    ) -> Result<Vec<(AccountId, EnvelopeId)>, StoreError>;

    async fn bulk_frozen(
        &mut self,
        account: AccountId,
        source: EnvelopeId,
    ) -> Result<bool, StoreError>;
    /// `copy` for one that a bulk send made, `source` for one it was made from.
    async fn bulk_origin(
        &mut self,
        account: AccountId,
        envelope: EnvelopeId,
    ) -> Result<Option<String>, StoreError>;
    async fn bulk_queued(&mut self, account: AccountId) -> Result<i64, StoreError>;
    /// The oldest first.
    async fn bulk_lists(&mut self, owner: Owner) -> Result<Vec<BulkListSummary>, StoreError>;
    async fn bulk_list(&mut self, owner: Owner, id: Uuid) -> Result<Option<BulkList>, StoreError>;
    async fn insert_bulk_list(&mut self, owner: Owner, list: &BulkList) -> Result<(), StoreError>;
    /// Writes the name and the copies. False if the owner has no such list.
    async fn replace_bulk_list(
        &mut self,
        owner: Owner,
        id: Uuid,
        name: &str,
        copies: &str,
    ) -> Result<bool, StoreError>;
    /// False if the owner has no such list.
    async fn delete_bulk_list(&mut self, owner: Owner, id: Uuid) -> Result<bool, StoreError>;
    /// Records what the owner did to the list or batch.
    async fn audit_bulk(
        &mut self,
        owner: Owner,
        object: Uuid,
        action: &str,
        at: i64,
    ) -> Result<(), StoreError>;
}
