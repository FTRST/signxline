//! [`AccountSettingsTx`] on PostgreSQL. Change both drivers together.
use super::PgTx;
use crate::envelopes::{u32_from_db, u32_to_i32, u64_from_db, u64_to_db};
use crate::time_text::id;
use crate::{
    AccountChange, AccountFieldRow, AccountFields, AccountSettingsTx, AccountSetup, DateSettings,
    FIRST_ACCOUNT_FIELD_ID, StoreError,
};
use async_trait::async_trait;
use serde_json::Value;
use signxline_core::AccountId;
use sqlx::Row;
use sqlx::postgres::PgRow;
use sqlx::types::Json;

fn change_row(r: &PgRow) -> Result<(u64, AccountChange), StoreError> {
    let user: Option<String> = r.try_get("actor_user_id")?;
    let name: Option<String> = r.try_get("actor_name")?;
    let change = AccountChange {
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        at: r.try_get("at")?,
        actor: user
            .zip(name)
            .map(|(user, name)| Ok::<_, StoreError>((id(&user)?, name)))
            .transpose()?,
        client_ip: r.try_get("client_ip")?,
        action: r.try_get("action")?,
        details: r.try_get::<Json<Value>, _>("details")?.0,
    };
    Ok((u64_from_db(r.try_get("seq")?)?, change))
}

fn field_row(r: &PgRow) -> Result<AccountFieldRow, StoreError> {
    Ok(AccountFieldRow {
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        field_id: u32_from_db(i64::from(r.try_get::<i32, _>("field_id")?))?,
        kind: r.try_get("kind")?,
        name: r.try_get("name")?,
        value: r.try_get("value")?,
        show: r.try_get("show")?,
        required: r.try_get("required")?,
        list_items: r.try_get::<Json<Vec<String>>, _>("list_items")?.0,
    })
}

#[async_trait]
impl AccountSettingsTx for PgTx {
    /// Not `FOR UPDATE`: that would hold up new rows that refer to the account.
    async fn lock_account_settings(&mut self, account: AccountId) -> Result<Value, StoreError> {
        let row = sqlx::query("SELECT settings FROM account WHERE id = $1 FOR NO KEY UPDATE")
            .bind(account.to_string())
            .fetch_optional(&mut *self.tx)
            .await?
            .ok_or(StoreError::NotFound)?;
        Ok(row.try_get::<Json<Value>, _>("settings")?.0)
    }

    async fn set_account_settings(
        &mut self,
        account: AccountId,
        settings: &Value,
    ) -> Result<(), StoreError> {
        let done = sqlx::query("UPDATE account SET settings = $1 WHERE id = $2")
            .bind(Json(settings))
            .bind(account.to_string())
            .execute(&mut *self.tx)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    async fn append_account_change(&mut self, c: &AccountChange) -> Result<u64, StoreError> {
        self.lock_account_settings(c.account_id).await?;
        let last: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(seq), 0) FROM account_change WHERE account_id = $1",
        )
        .bind(c.account_id.to_string())
        .fetch_one(&mut *self.tx)
        .await?;
        let seq = u64_from_db(last)? + 1;
        sqlx::query(
            "INSERT INTO account_change (account_id, seq, at, actor_user_id, actor_name,
                                         client_ip, action, details)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(c.account_id.to_string())
        .bind(u64_to_db(seq)?)
        .bind(c.at)
        .bind(c.actor.as_ref().map(|(user, _)| user.to_string()))
        .bind(c.actor.as_ref().map(|(_, name)| name))
        .bind(&c.client_ip)
        .bind(&c.action)
        .bind(Json(&c.details))
        .execute(&mut *self.tx)
        .await?;
        Ok(seq)
    }

    async fn account_changes(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<(u64, AccountChange)>, StoreError> {
        sqlx::query(
            "SELECT account_id, seq, at, actor_user_id, actor_name, client_ip, action, details
             FROM account_change WHERE account_id = $1 ORDER BY seq",
        )
        .bind(account.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(change_row)
        .collect()
    }

    async fn account_setup(&mut self, account: AccountId) -> Result<AccountSetup, StoreError> {
        // One row at least: the account's.
        let found = sqlx::query(
            "SELECT a.name AS account_name, a.settings, a.date_format, a.time_zone,
                    a.next_custom_field_id, f.account_id, f.field_id, f.kind, f.name, f.value,
                    f.show, f.required, f.list_items
             FROM account a LEFT JOIN account_custom_field f ON f.account_id = a.id
             WHERE a.id = $1 ORDER BY f.field_id",
        )
        .bind(account.to_string())
        .fetch_all(&mut *self.tx)
        .await?;
        let first = found.first().ok_or(StoreError::NotFound)?;
        let next: i64 = first.try_get("next_custom_field_id")?;
        let mut rows = Vec::new();
        for row in &found {
            if row.try_get::<Option<i32>, _>("field_id")?.is_some() {
                rows.push(field_row(row)?);
            }
        }
        Ok(AccountSetup {
            name: first.try_get("account_name")?,
            settings: first.try_get::<Json<Value>, _>("settings")?.0,
            dates: DateSettings {
                date_format: first.try_get("date_format")?,
                time_zone: first.try_get("time_zone")?,
            },
            fields: AccountFields {
                rows,
                ids: FIRST_ACCOUNT_FIELD_ID..u32_from_db(next)?,
            },
        })
    }

    async fn insert_account_field(&mut self, f: &AccountFieldRow) -> Result<u32, StoreError> {
        let next: Option<i64> = sqlx::query_scalar(
            "UPDATE account SET next_custom_field_id = next_custom_field_id + 1
             WHERE id = $1 RETURNING next_custom_field_id",
        )
        .bind(f.account_id.to_string())
        .fetch_optional(&mut *self.tx)
        .await?;
        let field_id = u32_from_db(next.ok_or(StoreError::NotFound)? - 1)?;
        sqlx::query(
            "INSERT INTO account_custom_field (account_id, field_id, kind, name, value, show,
                                               required, list_items)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(f.account_id.to_string())
        .bind(u32_to_i32(field_id)?)
        .bind(&f.kind)
        .bind(&f.name)
        .bind(&f.value)
        .bind(f.show)
        .bind(f.required)
        .bind(Json(&f.list_items))
        .execute(&mut *self.tx)
        .await?;
        Ok(field_id)
    }

    async fn update_account_field(&mut self, f: &AccountFieldRow) -> Result<bool, StoreError> {
        let done = sqlx::query(
            "UPDATE account_custom_field SET
                kind = $1, name = $2, value = $3, show = $4, required = $5, list_items = $6
             WHERE account_id = $7 AND field_id = $8",
        )
        .bind(&f.kind)
        .bind(&f.name)
        .bind(&f.value)
        .bind(f.show)
        .bind(f.required)
        .bind(Json(&f.list_items))
        .bind(f.account_id.to_string())
        .bind(u32_to_i32(f.field_id)?)
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn delete_account_field(
        &mut self,
        account: AccountId,
        field_id: u32,
    ) -> Result<bool, StoreError> {
        let done =
            sqlx::query("DELETE FROM account_custom_field WHERE account_id = $1 AND field_id = $2")
                .bind(account.to_string())
                .bind(u32_to_i32(field_id)?)
                .execute(&mut *self.tx)
                .await?;
        Ok(done.rows_affected() == 1)
    }
}
