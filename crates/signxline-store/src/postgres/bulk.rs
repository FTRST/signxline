//! [`BulkTx`] on PostgreSQL. Change both drivers together.
use super::PgTx;
use crate::envelopes::u64_from_db;
use crate::time_text::id;
use crate::{BulkBatch, BulkCopy, BulkList, BulkListSummary, BulkTx, Owner, StoreError};
use async_trait::async_trait;
use signxline_core::{AccountId, EnvelopeId};
use sqlx::Row;
use uuid::Uuid;

fn batch_row(r: &sqlx::postgres::PgRow) -> Result<BulkBatch, StoreError> {
    Ok(BulkBatch {
        id: id(&r.try_get::<String, _>("id")?)?,
        owner: Owner {
            account: id(&r.try_get::<String, _>("account_id")?)?,
            user: id(&r.try_get::<String, _>("owner_id")?)?,
        },
        list: id(&r.try_get::<String, _>("list_id")?)?,
        source: id(&r.try_get::<String, _>("source_id")?)?,
        name: r.try_get("name")?,
        submitted_at: r.try_get("submitted_at")?,
    })
}
fn copy_row(r: &sqlx::postgres::PgRow) -> Result<BulkCopy, StoreError> {
    Ok(BulkCopy {
        child: id(&r.try_get::<String, _>("child_id")?)?,
        state: r.try_get("state")?,
        copy: r.try_get("copy")?,
        error: r.try_get("error_code")?,
        settled_at: r.try_get("settled_at")?,
    })
}

#[async_trait]
impl BulkTx for PgTx {
    async fn lock_bulk_account(&mut self, account: AccountId) -> Result<(), StoreError> {
        sqlx::query("SELECT id FROM account WHERE id=$1 FOR NO KEY UPDATE")
            .bind(account.to_string())
            .fetch_one(&mut *self.tx)
            .await?;
        Ok(())
    }
    async fn insert_batch(&mut self, batch: &BulkBatch) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO bulk_batch (id, account_id, owner_id, list_id, source_id, name, submitted_at)
             VALUES($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(batch.id.to_string())
        .bind(batch.owner.account.to_string())
        .bind(batch.owner.user.to_string())
        .bind(batch.list.to_string())
        .bind(batch.source.to_string())
        .bind(&batch.name)
        .bind(batch.submitted_at)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }
    async fn insert_copy(
        &mut self,
        batch: &BulkBatch,
        ordinal: i32,
        child: EnvelopeId,
        copy: &str,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO bulk_copy (batch_id, account_id, ordinal, child_id, state, copy)
             VALUES($1, $2, $3, $4, 'queued', $5)",
        )
        .bind(batch.id.to_string())
        .bind(batch.owner.account.to_string())
        .bind(ordinal)
        .bind(child.to_string())
        .bind(copy)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }
    async fn copy_account(&mut self, child: EnvelopeId) -> Result<Option<AccountId>, StoreError> {
        let account: Option<String> = sqlx::query_scalar(
            "SELECT account_id FROM bulk_copy WHERE child_id=$1 AND state='queued'",
        )
        .bind(child.to_string())
        .fetch_optional(&mut *self.tx)
        .await?;
        account.as_deref().map(id).transpose()
    }
    async fn hold_copy(
        &mut self,
        lock: &crate::RightsLock,
        child: EnvelopeId,
    ) -> Result<Option<(BulkBatch, BulkCopy)>, StoreError> {
        self.locks.check(lock)?;
        let row = sqlx::query(
            "SELECT b.*, c.child_id, c.state, c.copy, c.error_code, c.settled_at
             FROM bulk_copy c
             JOIN bulk_batch b ON b.id=c.batch_id
             WHERE c.child_id=$1 AND c.account_id=$2 AND b.account_id=c.account_id AND c.state='queued' FOR UPDATE OF c",
        )
        .bind(child.to_string()).bind(lock.account().to_string())
        .fetch_optional(&mut *self.tx)
        .await?;
        row.as_ref()
            .map(|r| Ok((batch_row(r)?, copy_row(r)?)))
            .transpose()
    }
    async fn settle_copy(
        &mut self,
        child: EnvelopeId,
        error: Option<&str>,
        at: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE bulk_copy
             SET state=$1, error_code=$2, settled_at=$3
             WHERE child_id=$4 AND state='queued'",
        )
        .bind(if error.is_some() { "failed" } else { "sent" })
        .bind(error)
        .bind(at)
        .bind(child.to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }
    async fn bulk_report(
        &mut self,
        owner: Owner,
        batch: Uuid,
    ) -> Result<Option<(BulkBatch, Vec<BulkCopy>)>, StoreError> {
        let rows = sqlx::query(
            "SELECT b.*, c.child_id, c.state, c.copy, c.error_code, c.settled_at
             FROM bulk_copy c
             JOIN bulk_batch b ON b.id=c.batch_id
             WHERE b.account_id=$1 AND b.owner_id=$2 AND b.id=$3
             ORDER BY c.ordinal",
        )
        .bind(owner.account.to_string())
        .bind(owner.user.to_string())
        .bind(batch.to_string())
        .fetch_all(&mut *self.tx)
        .await?;
        let Some(first) = rows.first() else {
            return Ok(None);
        };
        Ok(Some((
            batch_row(first)?,
            rows.iter().map(copy_row).collect::<Result<_, _>>()?,
        )))
    }
    async fn missing_copies(
        &mut self,
        limit: i64,
    ) -> Result<Vec<(AccountId, EnvelopeId)>, StoreError> {
        let rows = sqlx::query(
            "SELECT account_id, child_id
             FROM bulk_copy c
             WHERE c.state='queued'
             AND NOT EXISTS (SELECT 1 FROM job j
             WHERE j.dedupe_key='bulk:' || c.child_id AND j.status IN ('queued', 'running'))
             ORDER BY batch_id, ordinal LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&mut *self.tx)
        .await?;
        rows.iter()
            .map(|r| {
                Ok((
                    id(&r.try_get::<String, _>("account_id")?)?,
                    id(&r.try_get::<String, _>("child_id")?)?,
                ))
            })
            .collect()
    }
    async fn bulk_frozen(
        &mut self,
        account: AccountId,
        source: EnvelopeId,
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query(
            "SELECT 1 WHERE EXISTS (SELECT 1 FROM bulk_copy
             WHERE account_id=$1 AND child_id=$2 AND state='queued')
             OR EXISTS (SELECT 1 FROM bulk_batch b JOIN bulk_copy c ON b.id=c.batch_id
             WHERE b.account_id=$1 AND b.source_id=$2 AND c.state='queued')",
        )
        .bind(account.to_string())
        .bind(source.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        .is_some())
    }
    async fn bulk_origin(
        &mut self,
        account: AccountId,
        envelope: EnvelopeId,
    ) -> Result<Option<String>, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT CASE
               WHEN EXISTS (SELECT 1 FROM bulk_copy WHERE account_id=$1 AND child_id=$2) THEN 'copy'
               WHEN EXISTS (SELECT 1 FROM bulk_batch WHERE account_id=$1 AND source_id=$2) THEN 'source'
             END",
        )
        .bind(account.to_string())
        .bind(envelope.to_string())
        .fetch_one(&mut *self.tx)
        .await?)
    }
    async fn bulk_queued(&mut self, account: AccountId) -> Result<i64, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT COUNT(*) FROM bulk_copy WHERE account_id=$1 AND state='queued'",
        )
        .bind(account.to_string())
        .fetch_one(&mut *self.tx)
        .await?)
    }
    async fn bulk_lists(&mut self, owner: Owner) -> Result<Vec<BulkListSummary>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, name, created_at FROM bulk_list WHERE account_id=$1 AND owner_id=$2
             ORDER BY created_at, id",
        )
        .bind(owner.account.to_string())
        .bind(owner.user.to_string())
        .fetch_all(&mut *self.tx)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(BulkListSummary {
                    id: id(&r.try_get::<String, _>("id")?)?,
                    name: r.try_get("name")?,
                    created_at: r.try_get("created_at")?,
                })
            })
            .collect()
    }

    async fn bulk_list(
        &mut self,
        owner: Owner,
        list: Uuid,
    ) -> Result<Option<BulkList>, StoreError> {
        let row =
            sqlx::query("SELECT * FROM bulk_list WHERE account_id=$1 AND owner_id=$2 AND id=$3")
                .bind(owner.account.to_string())
                .bind(owner.user.to_string())
                .bind(list.to_string())
                .fetch_optional(&mut *self.tx)
                .await?;
        row.map(|r| {
            Ok(BulkList {
                id: list,
                revision: u64_from_db(r.try_get("revision")?)?,
                name: r.try_get("name")?,
                copies: r.try_get("copies")?,
                created_at: r.try_get("created_at")?,
            })
        })
        .transpose()
    }

    async fn insert_bulk_list(&mut self, owner: Owner, list: &BulkList) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO bulk_list (id, account_id, owner_id, revision, name, copies, created_at)
             VALUES ($1, $2, $3, 1, $4, $5, $6)",
        )
        .bind(list.id.to_string())
        .bind(owner.account.to_string())
        .bind(owner.user.to_string())
        .bind(&list.name)
        .bind(&list.copies)
        .bind(list.created_at)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn replace_bulk_list(
        &mut self,
        owner: Owner,
        list: Uuid,
        name: &str,
        copies: &str,
    ) -> Result<bool, StoreError> {
        let done = sqlx::query(
            "UPDATE bulk_list SET revision=revision+1, name=$4, copies=$5
             WHERE account_id=$1 AND owner_id=$2 AND id=$3",
        )
        .bind(owner.account.to_string())
        .bind(owner.user.to_string())
        .bind(list.to_string())
        .bind(name)
        .bind(copies)
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn delete_bulk_list(&mut self, owner: Owner, list: Uuid) -> Result<bool, StoreError> {
        let done =
            sqlx::query("DELETE FROM bulk_list WHERE account_id=$1 AND owner_id=$2 AND id=$3")
                .bind(owner.account.to_string())
                .bind(owner.user.to_string())
                .bind(list.to_string())
                .execute(&mut *self.tx)
                .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn audit_bulk(
        &mut self,
        owner: Owner,
        object: Uuid,
        action: &str,
        at: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO bulk_audit (account_id, owner_id, object_id, action, at)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(owner.account.to_string())
        .bind(owner.user.to_string())
        .bind(object.to_string())
        .bind(action)
        .bind(at)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }
}
