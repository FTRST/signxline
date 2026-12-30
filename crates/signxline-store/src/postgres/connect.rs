//! [`ConnectTx`] on PostgreSQL. The other driver's file is the same but for
//! column types and the row locks; change both together.

use async_trait::async_trait;
use serde_json::Value;
use signxline_core::connect::UserFilter;
use signxline_core::{AccountId, EnvelopeId, JobId};
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{PgConnection, Row};
use time::OffsetDateTime;
use uuid::Uuid;

use super::{PgTx, enqueue};
use crate::connect::{deliver_job, event_from_db, lane, status_from_db};
use crate::envelopes::{u32_from_db, u64_from_db, u64_to_db};
use crate::time_text::id;
use crate::{
    ConnectConfigRow, ConnectTarget, ConnectTx, DeliveryRow, DeliveryStatus, HmacKeyRow,
    NewDelivery, StoreError, jobs,
};

const CONFIG_COLUMNS: &str = "account_id, connect_id, name, enabled, all_users, users_excluded,
     user_ids, settings, generation, created_at, updated_at";

const DELIVERY_COLUMNS: &str =
    "id, account_id, envelope_id, target, generation, seq, event, recipient_id,
     occurred_at, snapshot_id, restricted, status, attempts, last_status, last_error, job_id, finished_at,
     (SELECT e.sender_user_id FROM envelope e WHERE e.id = envelope_id AND e.kind = 'envelope') AS sender_user_id";

fn config_row(r: &PgRow) -> Result<ConnectConfigRow, StoreError> {
    Ok(ConnectConfigRow {
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        connect_id: u32_from_db(r.try_get("connect_id")?)?,
        name: r.try_get("name")?,
        enabled: r.try_get("enabled")?,
        users: UserFilter {
            all: r.try_get("all_users")?,
            except: r.try_get("users_excluded")?,
            users: r.try_get::<Json<_>, _>("user_ids")?.0,
        },
        settings: r.try_get::<Json<_>, _>("settings")?.0,
        generation: u64_from_db(r.try_get("generation")?)?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn hmac_key_row(r: &PgRow) -> Result<HmacKeyRow, StoreError> {
    Ok(HmacKeyRow {
        id: id(&r.try_get::<String, _>("id")?)?,
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        secret: r.try_get::<Json<_>, _>("secret")?.0,
        prefix: r.try_get("prefix")?,
        created_at: r.try_get("created_at")?,
    })
}

fn delivery_row(r: &PgRow) -> Result<DeliveryRow, StoreError> {
    let opt_id = |column: &str| -> Result<Option<Uuid>, StoreError> {
        r.try_get::<Option<String>, _>(column)?
            .map(|s| id(&s))
            .transpose()
    };
    Ok(DeliveryRow {
        id: id(&r.try_get::<String, _>("id")?)?,
        account_id: id(&r.try_get::<String, _>("account_id")?)?,
        envelope_id: id(&r.try_get::<String, _>("envelope_id")?)?,
        target: ConnectTarget::from_db(&r.try_get::<String, _>("target")?)?,
        sender: id(&r.try_get::<String, _>("sender_user_id")?)?,
        generation: u64_from_db(r.try_get("generation")?)?,
        seq: u64_from_db(r.try_get("seq")?)?,
        event: event_from_db(&r.try_get::<String, _>("event")?)?,
        recipient_id: r
            .try_get::<Option<i64>, _>("recipient_id")?
            .map(u32_from_db)
            .transpose()?,
        occurred_at: r.try_get("occurred_at")?,
        restricted: r.try_get("restricted")?,
        snapshot_id: opt_id("snapshot_id")?,
        status: DeliveryStatus::from_db(&r.try_get::<String, _>("status")?)?,
        attempts: u32_from_db(r.try_get("attempts")?)?,
        last_status: r
            .try_get::<Option<i64>, _>("last_status")?
            .map(status_from_db)
            .transpose()?,
        last_error: r.try_get("last_error")?,
        job_id: opt_id("job_id")?.map(JobId),
        finished_at: r.try_get("finished_at")?,
    })
}

/// Makes sure that the head of the stream has a job that is queued or
/// running. True if it needed a new one. The caller holds the stream's lock.
async fn ensure_head_job(
    conn: &mut PgConnection,
    envelope: &str,
    target: &str,
) -> Result<bool, StoreError> {
    let head = sqlx::query(
        "SELECT d.id, d.account_id, j.status AS job_status
         FROM connect_delivery d LEFT JOIN job j ON j.id = d.job_id
         WHERE d.envelope_id = $1 AND d.target = $2 AND d.status = 'pending'
         ORDER BY d.seq LIMIT 1",
    )
    .bind(envelope)
    .bind(target)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(head) = head else {
        return Ok(false);
    };
    let job_status: Option<String> = head.try_get("job_status")?;
    if matches!(job_status.as_deref(), Some("queued" | "running")) {
        return Ok(false);
    }
    let delivery: String = head.try_get("id")?;
    let account: String = head.try_get("account_id")?;
    let job = enqueue(&mut *conn, deliver_job(&account, target, &delivery)).await?;
    sqlx::query("UPDATE connect_delivery SET job_id = $1 WHERE id = $2")
        .bind(job.to_string())
        .bind(&delivery)
        .execute(&mut *conn)
        .await?;
    Ok(true)
}

/// Makes the configuration's jobs that wait for their next try due now.
async fn end_waits(
    tx: &mut PgConnection,
    account: AccountId,
    connect_id: u32,
) -> Result<(), StoreError> {
    let target = ConnectTarget::Config(connect_id).to_db();
    sqlx::query(
        "UPDATE job SET run_at = $2
         WHERE lane = $1 AND status = 'queued' AND run_at > $2",
    )
    .bind(lane(&account.to_string(), &target))
    .bind(OffsetDateTime::now_utc())
    .execute(tx)
    .await?;
    Ok(())
}

#[async_trait]
impl ConnectTx for PgTx {
    async fn insert_connect_config(
        &mut self,
        c: &ConnectConfigRow,
        max: u32,
    ) -> Result<Option<u32>, StoreError> {
        // The update locks the account's row, so the count below holds until
        // the end of the transaction.
        let connect_id: Option<i64> = sqlx::query_scalar(
            "UPDATE account SET next_connect_id = next_connect_id + 1 WHERE id = $1
             RETURNING next_connect_id - 1",
        )
        .bind(c.account_id.to_string())
        .fetch_optional(&mut *self.tx)
        .await?;
        let Some(connect_id) = connect_id else {
            return Ok(None);
        };
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM connect_config WHERE account_id = $1")
                .bind(c.account_id.to_string())
                .fetch_one(&mut *self.tx)
                .await?;
        if count >= i64::from(max) {
            return Ok(None);
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO connect_config ({CONFIG_COLUMNS})
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, $9, $10)"
        )))
        .bind(c.account_id.to_string())
        .bind(connect_id)
        .bind(&c.name)
        .bind(c.enabled)
        .bind(c.users.all)
        .bind(c.users.except)
        .bind(Json(&c.users.users))
        .bind(Json(&c.settings))
        .bind(c.created_at)
        .bind(c.updated_at)
        .execute(&mut *self.tx)
        .await?;
        Ok(Some(u32_from_db(connect_id)?))
    }

    async fn update_connect_config(&mut self, c: &ConnectConfigRow) -> Result<bool, StoreError> {
        let Some(old) = self.lock_connect_config(c.account_id, c.connect_id).await? else {
            return Ok(false);
        };
        let generation = c.generation_after(&old);
        sqlx::query(
            "UPDATE connect_config SET
                name = $3, enabled = $4, all_users = $5, users_excluded = $6, user_ids = $7,
                settings = $8, updated_at = $9, generation = $10
             WHERE account_id = $1 AND connect_id = $2",
        )
        .bind(c.account_id.to_string())
        .bind(i64::from(c.connect_id))
        .bind(&c.name)
        .bind(c.enabled)
        .bind(c.users.all)
        .bind(c.users.except)
        .bind(Json(&c.users.users))
        .bind(Json(&c.settings))
        .bind(c.updated_at)
        .bind(u64_to_db(generation)?)
        .execute(&mut *self.tx)
        .await?;
        if c.ends_waits(&old) {
            end_waits(&mut self.tx, c.account_id, c.connect_id).await?;
        }
        Ok(true)
    }

    async fn delete_connect_config(
        &mut self,
        account: AccountId,
        connect_id: u32,
    ) -> Result<bool, StoreError> {
        let done =
            sqlx::query("DELETE FROM connect_config WHERE account_id = $1 AND connect_id = $2")
                .bind(account.to_string())
                .bind(i64::from(connect_id))
                .execute(&mut *self.tx)
                .await?;
        end_waits(&mut self.tx, account, connect_id).await?;
        Ok(done.rows_affected() == 1)
    }

    async fn get_connect_config(
        &mut self,
        account: AccountId,
        connect_id: u32,
    ) -> Result<Option<ConnectConfigRow>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {CONFIG_COLUMNS} FROM connect_config
             WHERE account_id = $1 AND connect_id = $2"
        )))
        .bind(account.to_string())
        .bind(i64::from(connect_id))
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(config_row)
        .transpose()
    }

    async fn lock_connect_config(
        &mut self,
        account: AccountId,
        connect_id: u32,
    ) -> Result<Option<ConnectConfigRow>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {CONFIG_COLUMNS} FROM connect_config
             WHERE account_id = $1 AND connect_id = $2 FOR UPDATE"
        )))
        .bind(account.to_string())
        .bind(i64::from(connect_id))
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(config_row)
        .transpose()
    }

    async fn lock_connect_configs(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<ConnectConfigRow>, StoreError> {
        // As an insert does.
        sqlx::query("SELECT id FROM account WHERE id = $1 FOR NO KEY UPDATE")
            .bind(account.to_string())
            .fetch_optional(&mut *self.tx)
            .await?;
        self.connect_configs(account).await
    }

    async fn connect_configs(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<ConnectConfigRow>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {CONFIG_COLUMNS} FROM connect_config WHERE account_id = $1
             ORDER BY connect_id"
        )))
        .bind(account.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(config_row)
        .collect()
    }

    async fn insert_hmac_key(&mut self, k: &HmacKeyRow, max: u32) -> Result<bool, StoreError> {
        let account: Option<String> =
            sqlx::query_scalar("SELECT id FROM account WHERE id = $1 FOR NO KEY UPDATE")
                .bind(k.account_id.to_string())
                .fetch_optional(&mut *self.tx)
                .await?;
        if account.is_none() {
            return Ok(false);
        }
        let done = sqlx::query(
            "INSERT INTO hmac_key (id, account_id, seq, secret, prefix, created_at)
             SELECT $1, $2, COALESCE(MAX(seq), 0) + 1, $3, $4, $5
             FROM hmac_key WHERE account_id = $2
             HAVING COUNT(*) < $6",
        )
        .bind(k.id.to_string())
        .bind(k.account_id.to_string())
        .bind(Json(&k.secret))
        .bind(&k.prefix)
        .bind(k.created_at)
        .bind(i64::from(max))
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn hmac_keys(&mut self, account: AccountId) -> Result<Vec<HmacKeyRow>, StoreError> {
        sqlx::query(
            "SELECT id, account_id, secret, prefix, created_at FROM hmac_key
             WHERE account_id = $1 ORDER BY seq",
        )
        .bind(account.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(hmac_key_row)
        .collect()
    }

    async fn delete_hmac_key(
        &mut self,
        account: AccountId,
        index: u32,
    ) -> Result<bool, StoreError> {
        let Some(offset) = index.checked_sub(1) else {
            return Ok(false);
        };
        let done = sqlx::query(
            "DELETE FROM hmac_key WHERE id =
                (SELECT id FROM hmac_key WHERE account_id = $1 ORDER BY seq LIMIT 1 OFFSET $2)",
        )
        .bind(account.to_string())
        .bind(i64::from(offset))
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn insert_event_notification(
        &mut self,
        account: AccountId,
        envelope: EnvelopeId,
        settings: &Value,
    ) -> Result<bool, StoreError> {
        let done = sqlx::query(
            "INSERT INTO envelope_event_notification (envelope_id, settings)
             SELECT id, $3 FROM envelope WHERE account_id = $1 AND id = $2 AND kind = 'envelope'",
        )
        .bind(account.to_string())
        .bind(envelope.to_string())
        .bind(Json(settings))
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn get_event_notification(
        &mut self,
        account: AccountId,
        envelope: EnvelopeId,
    ) -> Result<Option<Value>, StoreError> {
        let row = sqlx::query(
            "SELECT n.settings
             FROM envelope_event_notification n JOIN envelope e ON e.id = n.envelope_id AND e.kind = 'envelope'
             WHERE e.account_id = $1 AND e.id = $2",
        )
        .bind(account.to_string())
        .bind(envelope.to_string())
        .fetch_optional(&mut *self.tx)
        .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        Ok(Some(r.try_get::<Json<_>, _>("settings")?.0))
    }

    async fn insert_connect_snapshot(
        &mut self,
        account: AccountId,
        envelope: EnvelopeId,
        summary: &Value,
    ) -> Result<Option<Uuid>, StoreError> {
        let id = Uuid::new_v4();
        let done = sqlx::query(
            "INSERT INTO connect_snapshot (id, envelope_id, summary)
             SELECT $3, id, $4 FROM envelope WHERE account_id = $1 AND id = $2 AND kind = 'envelope'",
        )
        .bind(account.to_string())
        .bind(envelope.to_string())
        .bind(id.to_string())
        .bind(Json(summary))
        .execute(&mut *self.tx)
        .await?;
        Ok((done.rows_affected() == 1).then_some(id))
    }

    async fn get_connect_snapshot(
        &mut self,
        account: AccountId,
        id: Uuid,
    ) -> Result<Option<Value>, StoreError> {
        let row = sqlx::query(
            "SELECT s.summary FROM connect_snapshot s JOIN envelope e ON e.id = s.envelope_id AND e.kind = 'envelope'
             WHERE e.account_id = $1 AND s.id = $2",
        )
        .bind(account.to_string())
        .bind(id.to_string())
        .fetch_optional(&mut *self.tx)
        .await?;
        let Some(r) = row else {
            return Ok(None);
        };
        Ok(Some(r.try_get::<Json<_>, _>("summary")?.0))
    }

    async fn append_delivery(
        &mut self,
        d: &NewDelivery,
    ) -> Result<Option<(Uuid, u64)>, StoreError> {
        let envelope = d.envelope_id.to_string();
        let target = d.target.to_db();
        // Takes the stream's lock, making the stream if this is its first.
        let seq: Option<i64> = sqlx::query_scalar(
            "INSERT INTO connect_stream (envelope_id, target, next_seq)
             SELECT id, $3, 2 FROM envelope WHERE account_id = $1 AND id = $2 AND kind = 'envelope'
             ON CONFLICT (envelope_id, target)
                DO UPDATE SET next_seq = connect_stream.next_seq + 1
             RETURNING next_seq - 1",
        )
        .bind(d.account_id.to_string())
        .bind(&envelope)
        .bind(&target)
        .fetch_optional(&mut *self.tx)
        .await?;
        let Some(seq) = seq else {
            return Ok(None);
        };
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO connect_delivery (id, account_id, envelope_id, target, seq, event,
                                           recipient_id, occurred_at, snapshot_id, generation, restricted,
                                           status, attempts)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'pending', 0)",
        )
        .bind(id.to_string())
        .bind(d.account_id.to_string())
        .bind(&envelope)
        .bind(&target)
        .bind(seq)
        .bind(d.event.as_str())
        .bind(d.recipient_id.map(i64::from))
        .bind(d.occurred_at)
        .bind(d.snapshot_id.map(|s| s.to_string()))
        .bind(u64_to_db(d.generation)?)
        .bind(d.restricted)
        .execute(&mut *self.tx)
        .await?;
        ensure_head_job(&mut self.tx, &envelope, &target).await?;
        Ok(Some((id, u64_from_db(seq)?)))
    }

    async fn get_delivery(
        &mut self,
        account: AccountId,
        id: Uuid,
    ) -> Result<Option<DeliveryRow>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {DELIVERY_COLUMNS} FROM connect_delivery WHERE account_id = $1 AND id = $2"
        )))
        .bind(account.to_string())
        .bind(id.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(delivery_row)
        .transpose()
    }

    async fn holds_job(&mut self, id: JobId, token: &str) -> Result<bool, StoreError> {
        let held: Option<String> = sqlx::query_scalar(
            "SELECT id FROM job WHERE id = $1 AND locked_by = $2 AND status = 'running' FOR UPDATE",
        )
        .bind(id.to_string())
        .bind(token)
        .fetch_optional(&mut *self.tx)
        .await?;
        Ok(held.is_some())
    }

    async fn start_attempt(
        &mut self,
        account: AccountId,
        id: Uuid,
    ) -> Result<Option<u32>, StoreError> {
        let attempts: Option<i64> = sqlx::query_scalar(
            "UPDATE connect_delivery SET attempts = attempts + 1
             WHERE account_id = $1 AND id = $2 AND status = 'pending'
             RETURNING attempts",
        )
        .bind(account.to_string())
        .bind(id.to_string())
        .fetch_optional(&mut *self.tx)
        .await?;
        attempts.map(u32_from_db).transpose()
    }

    async fn record_failure(
        &mut self,
        account: AccountId,
        id: Uuid,
        status: Option<u16>,
        error: &str,
    ) -> Result<bool, StoreError> {
        let done = sqlx::query(
            "UPDATE connect_delivery SET last_status = $3, last_error = $4
             WHERE account_id = $1 AND id = $2 AND status = 'pending'",
        )
        .bind(account.to_string())
        .bind(id.to_string())
        .bind(status.map(i64::from))
        .bind(jobs::clip(error))
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn finish_delivery(
        &mut self,
        account: AccountId,
        id: Uuid,
        outcome: DeliveryStatus,
        status: Option<u16>,
        error: Option<&str>,
        at: OffsetDateTime,
    ) -> Result<bool, StoreError> {
        if outcome == DeliveryStatus::Pending {
            return Err(StoreError::Db("a delivery cannot end as pending".into()));
        }
        let stream = sqlx::query(
            "SELECT s.envelope_id, s.target
             FROM connect_stream s JOIN connect_delivery d
                ON d.envelope_id = s.envelope_id AND d.target = s.target
             WHERE d.account_id = $1 AND d.id = $2
             FOR UPDATE OF s",
        )
        .bind(account.to_string())
        .bind(id.to_string())
        .fetch_optional(&mut *self.tx)
        .await?;
        let Some(stream) = stream else {
            return Ok(false);
        };
        let done = sqlx::query(
            "UPDATE connect_delivery SET
                status = $2, last_status = $3, last_error = $4, finished_at = $5
             WHERE id = $1 AND status = 'pending'",
        )
        .bind(id.to_string())
        .bind(outcome.as_str())
        .bind(status.map(i64::from))
        .bind(error.map(jobs::clip))
        .bind(at)
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() == 0 {
            return Ok(false);
        }
        let envelope: String = stream.try_get("envelope_id")?;
        let target: String = stream.try_get("target")?;
        ensure_head_job(&mut self.tx, &envelope, &target).await?;
        Ok(true)
    }

    async fn repair_streams(&mut self, max: u32) -> Result<u32, StoreError> {
        // Heads without a live job; `ensure_head_job` looks again under the
        // lock.
        let streams = sqlx::query(
            "SELECT s.envelope_id, s.target
             FROM connect_stream s JOIN connect_delivery d
                ON d.envelope_id = s.envelope_id AND d.target = s.target
             LEFT JOIN job j ON j.id = d.job_id
             WHERE d.status = 'pending'
               AND (j.id IS NULL OR j.status NOT IN ('queued', 'running'))
               AND NOT EXISTS (SELECT 1 FROM connect_delivery p
                               WHERE p.envelope_id = d.envelope_id AND p.target = d.target
                                 AND p.status = 'pending' AND p.seq < d.seq)
             LIMIT $1
             FOR UPDATE OF s SKIP LOCKED",
        )
        .bind(i64::from(max))
        .fetch_all(&mut *self.tx)
        .await?;
        let mut repaired = 0;
        for stream in &streams {
            let envelope: String = stream.try_get("envelope_id")?;
            let target: String = stream.try_get("target")?;
            if ensure_head_job(&mut self.tx, &envelope, &target).await? {
                repaired += 1;
            }
        }
        Ok(repaired)
    }

    async fn delete_finished_deliveries(
        &mut self,
        before: OffsetDateTime,
    ) -> Result<u64, StoreError> {
        let done = sqlx::query(
            "DELETE FROM connect_delivery WHERE status <> 'pending' AND finished_at < $1",
        )
        .bind(before)
        .execute(&mut *self.tx)
        .await?;
        sqlx::query(
            "DELETE FROM connect_snapshot
             WHERE NOT EXISTS (SELECT 1 FROM connect_delivery d
                               WHERE d.snapshot_id = connect_snapshot.id)",
        )
        .execute(&mut *self.tx)
        .await?;
        sqlx::query(
            "DELETE FROM job WHERE (kind LIKE 'connect.%' OR kind IN ('invite_user','authorization_mail','signup_request','signup_mail')) AND status IN ('done', 'failed')
                AND run_at < $1",
        )
        .bind(before)
        .execute(&mut *self.tx)
        .await?;
        sqlx::query("DELETE FROM invitation_mail WHERE sent_at < $1")
            .bind(before)
            .execute(&mut *self.tx)
            .await?;
        Ok(done.rows_affected())
    }
}
