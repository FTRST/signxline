//! Completion storage. Keep the two drivers in step.
use super::{SqliteTx, from_millis, millis};
use crate::StoreError;
use crate::completion::*;
use crate::envelopes::{u32_from_db, u64_from_db, u64_to_db};
use crate::time_text::{id, json, to_json};
use async_trait::async_trait;
use signxline_core::{AccountId, EnvelopeId};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

struct TargetColumns<'a> {
    guid: Option<String>,
    version: Option<i64>,
    sender: Option<String>,
    address: Option<&'a str>,
}

fn columns(target: &DownloadTarget) -> TargetColumns<'_> {
    match target {
        DownloadTarget::Recipient { guid, version }
        | DownloadTarget::Member { guid, version, .. } => TargetColumns {
            guid: Some(guid.to_string()),
            version: Some(i64::from(*version)),
            sender: None,
            address: None,
        },
        DownloadTarget::Sender { user, address } => TargetColumns {
            guid: None,
            version: None,
            sender: Some(user.to_string()),
            address: Some(address),
        },
    }
}

fn target(row: &SqliteRow, version: &str) -> Result<DownloadTarget, StoreError> {
    Ok(
        match row.try_get::<Option<String>, _>("recipient_id_guid")? {
            Some(guid) => DownloadTarget::recipient(
                id(&guid)?,
                u32_from_db(row.try_get(version)?)?,
                row.try_get::<Option<String>, _>("member_id")?
                    .as_deref()
                    .map(id)
                    .transpose()?
                    .map(crate::MemberId),
            ),
            None => DownloadTarget::Sender {
                user: id(row.try_get("sender_user_id")?)?,
                address: row.try_get("address")?,
            },
        },
    )
}

#[async_trait]
impl CompletionTx for SqliteTx {
    async fn envelope_account(
        &mut self,
        envelope: EnvelopeId,
    ) -> Result<Option<AccountId>, StoreError> {
        sqlx::query("SELECT account_id FROM envelope WHERE id = ?1 AND kind = 'envelope'")
            .bind(envelope.to_string())
            .fetch_optional(&mut *self.tx)
            .await?
            .map(|row| id(row.try_get("account_id")?))
            .transpose()
    }

    async fn keyed_job(&mut self, key: &str) -> Result<Option<(String, i64)>, StoreError> {
        Ok(sqlx::query_as("SELECT status, CAST(attempts AS BIGINT) FROM job WHERE dedupe_key=$1 AND status IN ('queued','running','failed') ORDER BY CASE WHEN status='failed' THEN 1 ELSE 0 END, created_at DESC LIMIT 1")
    .bind(key).fetch_optional(&mut *self.tx).await?)
    }
    async fn completion_candidates(
        &mut self,
        limit: u32,
    ) -> Result<Vec<(EnvelopeId, u64)>, StoreError> {
        // Match EnvelopeState::all_acted. The last routing order stays set until Finalize.
        sqlx::query(
            "SELECT e.id, e.version FROM envelope e
             WHERE e.kind = 'envelope' AND e.status IN ('sent','delivered')
             AND NOT EXISTS (SELECT 1 FROM recipient r WHERE r.envelope_id=e.id
                 AND r.kind IN ('signer','certified_delivery') AND r.status NOT IN ('completed','declined')
                 AND NOT EXISTS (SELECT 1 FROM workflow_step s WHERE s.envelope_id=e.id
                     AND s.routing_order=r.routing_order AND (s.status='skipped'
                         OR CAST(json_extract(s.rule,'$.skippedRecipientId') AS TEXT)=CAST(r.recipient_id AS TEXT))))
             AND NOT EXISTS (SELECT 1 FROM workflow_step s WHERE s.envelope_id=e.id
                 AND s.status IN ('pending','waiting'))
             AND (e.policy_version=0 OR EXISTS (SELECT 1 FROM workflow w WHERE w.envelope_id=e.id
                 AND w.failure_code IS NULL AND w.generation=e.policy_version AND w.phase IN ('routing','delivered','sealing')))
             AND NOT EXISTS (SELECT 1 FROM job j WHERE j.status IN ('queued','running')
                 AND j.dedupe_key='complete:' || e.id || ':' || CAST(e.version AS TEXT))
             ORDER BY e.last_status_at,e.id LIMIT ?1",
        )
        .bind(i64::from(limit))
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(|r| Ok((id(r.try_get("id")?)?, u64_from_db(r.try_get("version")?)?)))
        .collect()
    }

    async fn insert_sealed_files(&mut self, files: &[SealedFile]) -> Result<(), StoreError> {
        for f in files {
            sqlx::query(
                "INSERT INTO sealed_file(envelope_id,kind,document_id,blob_id,size,sha256)
             VALUES (?1,?2,?3,?4,?5,?6)",
            )
            .bind(f.envelope.to_string())
            .bind(f.kind.word())
            .bind(i64::from(f.document))
            .bind(f.blob.to_string())
            .bind(u64_to_db(f.size)?)
            .bind(f.sha256.as_slice())
            .execute(&mut *self.tx)
            .await
            .map_err(|err| match err.as_database_error() {
                Some(db) if db.message() == "sealed files are immutable" => {
                    StoreError::Conflict(db.message().into())
                }
                _ => StoreError::from(err),
            })?;
        }
        Ok(())
    }

    async fn sealed_files(&mut self, envelope: EnvelopeId) -> Result<Vec<SealedFile>, StoreError> {
        sqlx::query(
            "SELECT kind,document_id,blob_id,size,sha256 FROM sealed_file
             WHERE envelope_id=?1 ORDER BY kind,document_id",
        )
        .bind(envelope.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(|r| {
            Ok(SealedFile {
                envelope,
                kind: SealedKind::parse(r.try_get("kind")?)?,
                document: u32_from_db(r.try_get("document_id")?)?,
                blob: id(r.try_get("blob_id")?)?,
                size: u64_from_db(r.try_get("size")?)?,
                sha256: r
                    .try_get::<Vec<u8>, _>("sha256")?
                    .try_into()
                    .map_err(|_| StoreError::Db("bad sealed file hash".into()))?,
            })
        })
        .collect()
    }

    async fn insert_download_link(&mut self, link: &DownloadLink) -> Result<(), StoreError> {
        let c = columns(&link.target);
        sqlx::query(
            "INSERT INTO download_link(hash,envelope_id,recipient_id_guid,
                link_version,sender_user_id,address,created_at,expires_at,member_id)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        )
        .bind(link.hash.as_slice())
        .bind(link.envelope.to_string())
        .bind(c.guid)
        .bind(c.version)
        .bind(c.sender)
        .bind(c.address)
        .bind(millis(link.created_at))
        .bind(millis(link.expires_at))
        .bind(link.target.member().map(|m| m.0.to_string()))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn download_link(&mut self, hash: &[u8; 32]) -> Result<Option<DownloadLink>, StoreError> {
        sqlx::query(
            "SELECT envelope_id,recipient_id_guid,link_version,sender_user_id,address,
                    created_at,expires_at,member_id FROM download_link WHERE hash=?1",
        )
        .bind(hash.as_slice())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(|r| {
            Ok(DownloadLink {
                hash: *hash,
                envelope: id(r.try_get("envelope_id")?)?,
                target: target(r, "link_version")?,
                created_at: from_millis(r.try_get("created_at")?)?,
                expires_at: from_millis(r.try_get("expires_at")?)?,
            })
        })
        .transpose()
    }

    async fn insert_download_session(
        &mut self,
        session: &DownloadSession,
    ) -> Result<(), StoreError> {
        let c = columns(&session.target);
        let kind = match session.kind {
            DownloadKind::OwnCopy => "own_copy",
            DownloadKind::Sealed => "sealed",
        };
        sqlx::query(
            "INSERT INTO download_session(hash,envelope_id,recipient_id_guid,
                auth_version,sender_user_id,address,created_at,expires_at,kind,member_id)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        )
        .bind(session.hash.as_slice())
        .bind(session.envelope.to_string())
        .bind(c.guid)
        .bind(c.version)
        .bind(c.sender)
        .bind(c.address)
        .bind(millis(session.created_at))
        .bind(millis(session.expires_at))
        .bind(kind)
        .bind(session.target.member().map(|m| m.0.to_string()))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn download_session(
        &mut self,
        hash: &[u8; 32],
    ) -> Result<Option<DownloadSession>, StoreError> {
        sqlx::query(
            "SELECT envelope_id,kind,recipient_id_guid,auth_version,sender_user_id,address,
                    created_at,expires_at,member_id FROM download_session WHERE hash=?1",
        )
        .bind(hash.as_slice())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(|r| {
            Ok(DownloadSession {
                hash: *hash,
                envelope: id(r.try_get("envelope_id")?)?,
                kind: match r.try_get("kind")? {
                    "sealed" => DownloadKind::Sealed,
                    "own_copy" => DownloadKind::OwnCopy,
                    _ => return Err(StoreError::Db("unknown download kind".into())),
                },
                target: target(r, "auth_version")?,
                created_at: from_millis(r.try_get("created_at")?)?,
                expires_at: from_millis(r.try_get("expires_at")?)?,
            })
        })
        .transpose()
    }

    async fn insert_laid_values(&mut self, values: &[LaidValue]) -> Result<(), StoreError> {
        for v in values {
            sqlx::query(
                "INSERT INTO laid_value(envelope_id,tab_id,area,laid) VALUES (?1,?2,?3,?4)",
            )
            .bind(v.envelope.to_string())
            .bind(v.tab.to_string())
            .bind(to_json(&v.area))
            .bind(to_json(&v.laid))
            .execute(&mut *self.tx)
            .await?;
        }
        Ok(())
    }

    async fn laid_values(&mut self, envelope: EnvelopeId) -> Result<Vec<LaidValue>, StoreError> {
        sqlx::query("SELECT tab_id,area,laid FROM laid_value WHERE envelope_id=?1 ORDER BY tab_id")
            .bind(envelope.to_string())
            .fetch_all(&mut *self.tx)
            .await?
            .iter()
            .map(|r| {
                Ok(LaidValue {
                    envelope,
                    tab: id(r.try_get("tab_id")?)?,
                    area: json(r.try_get("area")?)?,
                    laid: json(r.try_get("laid")?)?,
                })
            })
            .collect()
    }

    async fn keep_font(&mut self, hash: &[u8; 32], bytes: &[u8]) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO font_file(hash,bytes) VALUES (?1,?2) ON CONFLICT(hash) DO NOTHING",
        )
        .bind(hash.as_slice())
        .bind(bytes)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn font(&mut self, hash: &[u8; 32]) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(
            sqlx::query_scalar("SELECT bytes FROM font_file WHERE hash=?1")
                .bind(hash.as_slice())
                .fetch_optional(&mut *self.tx)
                .await?,
        )
    }

    async fn account_dates(&mut self, account: AccountId) -> Result<DateSettings, StoreError> {
        let r = sqlx::query("SELECT date_format,time_zone FROM account WHERE id=?1")
            .bind(account.to_string())
            .fetch_optional(&mut *self.tx)
            .await?
            .ok_or(StoreError::NotFound)?;
        Ok(DateSettings {
            date_format: r.try_get("date_format")?,
            time_zone: r.try_get("time_zone")?,
        })
    }

    async fn set_account_dates(
        &mut self,
        account: AccountId,
        dates: &DateSettings,
    ) -> Result<(), StoreError> {
        let result = sqlx::query("UPDATE account SET date_format=?1,time_zone=?2 WHERE id=?3")
            .bind(&dates.date_format)
            .bind(&dates.time_zone)
            .bind(account.to_string())
            .execute(&mut *self.tx)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }
}
