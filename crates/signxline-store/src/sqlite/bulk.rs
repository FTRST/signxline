//! [`BulkTx`] on SQLite. Change both drivers together.
use super::SqliteTx;
use crate::envelopes::u64_from_db;
use crate::time_text::id;
use crate::{BulkList, BulkListSummary, BulkTx, Owner, StoreError};
use async_trait::async_trait;
use sqlx::Row;
use uuid::Uuid;

#[async_trait]
impl BulkTx for SqliteTx {
    async fn bulk_lists(&mut self, owner: Owner) -> Result<Vec<BulkListSummary>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, name, created_at FROM bulk_list WHERE account_id=?1 AND owner_id=?2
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
            sqlx::query("SELECT * FROM bulk_list WHERE account_id=?1 AND owner_id=?2 AND id=?3")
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
             VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6)",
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
            "UPDATE bulk_list SET revision=revision+1, name=?4, copies=?5
             WHERE account_id=?1 AND owner_id=?2 AND id=?3",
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
            sqlx::query("DELETE FROM bulk_list WHERE account_id=?1 AND owner_id=?2 AND id=?3")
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
             VALUES (?1, ?2, ?3, ?4, ?5)",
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
