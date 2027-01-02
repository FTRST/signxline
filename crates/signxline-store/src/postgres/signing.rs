//! [`SigningTx`] on PostgreSQL. The other driver's file is the same but for
//! column types and the row locks; change both together.

use std::collections::HashSet;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use signxline_core::access_code::CodeCheck;
use signxline_core::audit::Actor;
use signxline_core::mail::MailKind;
use signxline_core::{AccountId, EnvelopeId, RecipientIdGuid, Secret};
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{PgConnection, Row};
use time::OffsetDateTime;
use uuid::Uuid;

use super::{PgTx, VISIBLE, visible_query};
use crate::EnvelopeKind;
use crate::envelopes::{u32_from_db, u32_to_i32, u64_from_db, u64_to_db};
use crate::oauth::hash32;
use crate::signing::{
    CODE_LOCK, CODES_BEFORE_LOCK, ENDED_SESSION_KEPT, EXPIRED_VIEW_KEPT, LOCK_IS_KNOWN, Person,
    SaveStep, address_hash, idle_cutoff, mail_from_db, mail_kind, missing, new_session, save_over,
    session_holds,
};
use crate::tabs::props_to_json;
use crate::time_text::{id, json, to_json};
use crate::{
    AdoptedSignatureRow, CODE_CHECK_MAX, Checked, CodeAttempt, CodeLock, DELIVER_MAIL_KIND,
    LinkUse, LostCode, LostCodes, MailPlace, MailRow, MailStatus, MailTarget, RecipientAt,
    RecipientViewRow, SIGNING_SESSION_MAX, Save, SessionGrant, Settled, SigningLinkRow,
    SigningSessionRow, SigningTx, StoreError, TabRow, ViewUse, Viewer,
};

const VIEW_COLUMNS: &str = "token_hash, recipient_guid, auth_version, return_url,
     frame_ancestors, authentication, created_at, expires_at, used_at";

const SESSION_COLUMNS: &str = "s.id, s.secret_hash, s.recipient_guid, s.auth_version,
     s.view_hash, s.phone_proved_at, s.access_ok, s.read_only, s.ended_at, s.created_at, s.last_seen_at,
     s.host, s.member_id, s.hold";

/// Where the recipient `r` in the envelope `e` is.
const AT_COLUMNS: &str = "e.account_id AS at_account, e.id AS at_envelope,
     r.recipient_id AS at_recipient, r.recipient_id_guid AS at_guid,
     r.auth_version AS at_auth_version";

const MAIL_COLUMNS: &str = "m.id, m.channel, m.recipient_guid, m.member_id, m.envelope_id, m.kind, m.status, m.generation, m.occurrence, m.address_version, m.carries_warning, m.whatsapp";

fn lock_row(r: &PgRow, guid: RecipientIdGuid) -> Result<CodeLock, StoreError> {
    Ok(CodeLock {
        by: Actor::Recipient {
            guid,
            name: r.try_get("name")?,
        },
        auth_version: u32_from_db(i64::from(r.try_get::<i32, _>("auth_version")?))?,
        began_at: r.try_get("began_at")?,
    })
}

fn at_row(r: &PgRow) -> Result<RecipientAt, StoreError> {
    Ok(RecipientAt {
        account: id(&r.try_get::<String, _>("at_account")?)?,
        envelope: id(&r.try_get::<String, _>("at_envelope")?)?,
        recipient: u32_from_db(i64::from(r.try_get::<i32, _>("at_recipient")?))?,
        guid: id(&r.try_get::<String, _>("at_guid")?)?,
        auth_version: u32_from_db(i64::from(r.try_get::<i32, _>("at_auth_version")?))?,
    })
}

fn view_row(r: &PgRow) -> Result<RecipientViewRow, StoreError> {
    Ok(RecipientViewRow {
        token_hash: hash32(r.try_get("token_hash")?)?,
        guid: id(&r.try_get::<String, _>("recipient_guid")?)?,
        auth_version: u32_from_db(i64::from(r.try_get::<i32, _>("auth_version")?))?,
        return_url: r.try_get("return_url")?,
        frame_ancestors: json(&r.try_get::<String, _>("frame_ancestors")?)?,
        authentication: json(&r.try_get::<String, _>("authentication")?)?,
        created_at: r.try_get("created_at")?,
        expires_at: r.try_get("expires_at")?,
        used_at: r.try_get("used_at")?,
    })
}

fn session_row(r: &PgRow) -> Result<SigningSessionRow, StoreError> {
    Ok(SigningSessionRow {
        member: r
            .try_get::<Option<String>, _>("member_id")?
            .as_deref()
            .map(id)
            .transpose()?
            .map(crate::MemberId),
        hold: r
            .try_get::<Option<i64>, _>("hold")?
            .map(u32_from_db)
            .transpose()?,
        id: id(&r.try_get::<String, _>("id")?)?,
        secret_hash: hash32(r.try_get("secret_hash")?)?,
        guid: id(&r.try_get::<String, _>("recipient_guid")?)?,
        auth_version: u32_from_db(i64::from(r.try_get::<i32, _>("auth_version")?))?,
        view: r
            .try_get::<Option<Vec<u8>>, _>("view_hash")?
            .map(hash32)
            .transpose()?,
        access_ok: r.try_get("access_ok")?,
        phone_proved_at: r.try_get("phone_proved_at")?,
        read_only: r.try_get("read_only")?,
        host: r.try_get("host")?,
        ended_at: r.try_get("ended_at")?,
        created_at: r.try_get("created_at")?,
        last_seen_at: r.try_get("last_seen_at")?,
    })
}

fn adopted_row(r: &PgRow) -> Result<AdoptedSignatureRow, StoreError> {
    Ok(AdoptedSignatureRow {
        id: id(&r.try_get::<String, _>("id")?)?,
        guid: id(&r.try_get::<String, _>("recipient_guid")?)?,
        initials: r.try_get("initials")?,
        method: r.try_get("method")?,
        font: r.try_get("font")?,
        blob: id(&r.try_get::<String, _>("blob_id")?)?,
        sha256: hash32(r.try_get("sha256")?)?,
        created_at: r.try_get("created_at")?,
    })
}

fn mail_row(r: &PgRow) -> Result<MailRow, StoreError> {
    let mut mail = mail_from_db(
        &r.try_get::<String, _>("id")?,
        r.try_get("recipient_guid")?,
        r.try_get("envelope_id")?,
        &r.try_get::<String, _>("kind")?,
        &r.try_get::<String, _>("status")?,
    )?;
    if let Some(member) = r.try_get::<Option<String>, _>("member_id")? {
        let MailTarget::Recipient(guid) = mail.to else {
            return Err(missing("the recipient"));
        };
        mail.to = MailTarget::Member(guid, crate::MemberId(id(&member)?));
    }
    mail.channel = match r.try_get::<String, _>("channel")?.as_str() {
        "email" => crate::Channel::Email,
        "sms" if matches!(mail.to, MailTarget::Recipient(_)) => crate::Channel::Sms,
        _ => return Err(StoreError::Db("invalid mail channel".into())),
    };
    mail.carries_warning = r.try_get("carries_warning")?;
    mail.whatsapp = r.try_get("whatsapp")?;
    if let Some(generation) = r.try_get("generation")? {
        mail.notice = Some(crate::NoticeStamp {
            generation,
            occurrence: r.try_get("occurrence")?,
            address_version: r.try_get("address_version")?,
        });
    }
    Ok(mail)
}

/// Locks the envelope's row until the end of the transaction, whoever may see
/// it. Goes before [`lock_recipient`].
async fn lock_envelope_row(conn: &mut PgConnection, envelope: &str) -> Result<(), StoreError> {
    sqlx::query("SELECT 1 FROM envelope WHERE id = $1 AND kind = 'envelope' FOR NO KEY UPDATE")
        .bind(envelope)
        .execute(conn)
        .await?;
    Ok(())
}

/// Locks the recipient's row until the end of the transaction. The next
/// statement then sees what whoever held it before has committed. The lock is
/// the one an `UPDATE` takes, which lets rows that refer to the recipient be
/// added meanwhile.
async fn lock_recipient(conn: &mut PgConnection, guid: &str) -> Result<(), StoreError> {
    sqlx::query("SELECT 1 FROM recipient WHERE recipient_id_guid = $1 FOR NO KEY UPDATE")
        .bind(guid)
        .execute(conn)
        .await?;
    Ok(())
}

/// The recipient as stored, whoever may see the envelope. Locks the
/// recipient's row, so that nobody adds an adoption meanwhile.
pub(super) async fn person(
    conn: &mut PgConnection,
    envelope: EnvelopeId,
    recipient_id: u32,
) -> Result<Option<Person>, StoreError> {
    sqlx::query(
        "SELECT recipient_id_guid, name, email, primary_number, additional_phone::jsonb ->> 'e164' AS additional, signing_group_id, client_user_id FROM recipient
         WHERE envelope_id = $1 AND recipient_id = $2
         FOR NO KEY UPDATE",
    )
    .bind(envelope.to_string())
    .bind(u32_to_i32(recipient_id)?)
    .fetch_optional(conn)
    .await?
    .map(|r| {
        Ok(Person {
            additional:r.try_get("additional")?,number:r.try_get("primary_number")?,group_id: r.try_get("signing_group_id")?,
            guid: r.try_get("recipient_id_guid")?,
            name: r.try_get("name")?,
            email: r.try_get("email")?,
            client_user_id: r.try_get("client_user_id")?,
        })
    })
    .transpose()
}

async fn delete_values(conn: &mut PgConnection, guid: &str) -> Result<(), StoreError> {
    sqlx::query("DELETE FROM signing_value WHERE recipient_guid = $1")
        .bind(guid)
        .execute(conn)
        .await?;
    Ok(())
}

/// Deletes what the recipient has entered: the saved values, and the adopted
/// signatures with their blobs.
pub(super) async fn delete_entered(
    conn: &mut PgConnection,
    account: AccountId,
    guid: &str,
) -> Result<(), StoreError> {
    delete_values(&mut *conn, guid).await?;
    let blobs = adopted_blobs(&mut *conn, guid).await?;
    sqlx::query("DELETE FROM adopted_signature WHERE recipient_guid = $1")
        .bind(guid)
        .execute(&mut *conn)
        .await?;
    delete_unused_blobs(conn, account, &blobs).await
}

/// The blobs of the recipient's adoptions.
pub(super) async fn adopted_blobs(
    conn: &mut PgConnection,
    guid: &str,
) -> Result<Vec<String>, StoreError> {
    let blobs =
        sqlx::query_scalar("SELECT blob_id FROM adopted_signature WHERE recipient_guid = $1")
            .bind(guid)
            .fetch_all(conn)
            .await?;
    Ok(blobs)
}

/// Deletes the `blob` rows of `blobs` that no other row refers to. The sweep
/// deletes an object once its row is gone. A new column that refers to `blob`
/// belongs in this statement; without it the foreign key refuses the delete.
pub(super) async fn delete_unused_blobs(
    conn: &mut PgConnection,
    account: AccountId,
    blobs: &[String],
) -> Result<(), StoreError> {
    for blob in blobs {
        sqlx::query(
            "DELETE FROM blob WHERE account_id = $1 AND id = $2
               AND NOT EXISTS (SELECT 1 FROM brand WHERE $2 IN (primary_logo,secondary_logo,email_logo))
               AND NOT EXISTS (SELECT 1 FROM document WHERE blob_id = $2)
               AND NOT EXISTS (SELECT 1 FROM document WHERE source_blob_id = $2)
               AND NOT EXISTS (SELECT 1 FROM document WHERE working_blob_id = $2)
               AND NOT EXISTS (SELECT 1 FROM page_image
                               WHERE blob_id = $2 OR rendered_blob_id = $2)
               AND NOT EXISTS (SELECT 1 FROM adopted_signature WHERE blob_id = $2)",
        )
        .bind(account.to_string())
        .bind(blob)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

impl PgTx {
    /// Locks the rows of the session's envelope and recipient, in this order.
    /// False if there is no such session. Whatever was read to find them has to
    /// be read again: the locks may have waited for a change.
    async fn lock_session(
        &mut self,
        session: Uuid,
        secret_hash: [u8; 32],
    ) -> Result<bool, StoreError> {
        let place = sqlx::query_as::<_, (String, String)>(
            "SELECT r.envelope_id, r.recipient_id_guid
             FROM signing_session s
             JOIN recipient r ON r.recipient_id_guid = s.recipient_guid
             WHERE s.id = $1 AND s.secret_hash = $2",
        )
        .bind(session.to_string())
        .bind(secret_hash.to_vec())
        .fetch_optional(&mut *self.tx)
        .await?;
        let Some((envelope, guid)) = place else {
            return Ok(false);
        };
        lock_envelope_row(&mut self.tx, &envelope).await?;
        lock_recipient(&mut self.tx, &guid).await?;
        Ok(true)
    }

    /// [`SigningTx::signing_session`], or with the recipient expected
    /// [`SigningTx::granted_session`].
    async fn hold_session(
        &mut self,
        session: Uuid,
        secret_hash: [u8; 32],
        expected: Option<&SessionGrant>,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Option<(SigningSessionRow, RecipientAt)>, StoreError> {
        if !self.lock_session(session, secret_hash).await? {
            return Ok(None);
        }
        if let Some(expected) = expected {
            // Before the update, which would count as activity.
            let at = sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {AT_COLUMNS}
                 FROM signing_session s
                 JOIN recipient r ON r.recipient_id_guid = s.recipient_guid
                 JOIN envelope e ON e.id = r.envelope_id AND e.kind = 'envelope'
                 WHERE s.id = $1 AND s.secret_hash = $2
                   AND NOT EXISTS (SELECT 1 FROM workflow w WHERE w.envelope_id=e.id
                       AND (w.failure_code IS NOT NULL OR (w.expires_at IS NOT NULL
                           AND w.phase NOT IN ('sealing','completed','voided','declined')
                           AND w.expires_at <= $3)))"
            )))
            .bind(session.to_string())
            .bind(secret_hash.to_vec())
            .bind((now.unix_timestamp_nanos() / 1_000_000) as i64)
            .fetch_optional(&mut *self.tx)
            .await?;
            if at.as_ref().map(at_row).transpose()?.as_ref() != Some(&expected.at) {
                return Ok(None);
            }
        }
        if !self.valid_hold(session, secret_hash, expected).await? {
            return Ok(None);
        }
        let held = sqlx::query(
            "UPDATE signing_session SET last_seen_at = GREATEST(last_seen_at, $3)
             WHERE id = $1 AND secret_hash = $2 AND ended_at IS NULL
               AND last_seen_at > $4 AND created_at > $5
               AND auth_version = (SELECT r.auth_version FROM recipient r
                                   WHERE r.recipient_id_guid = recipient_guid)
               AND (read_only OR NOT EXISTS (
                   SELECT 1 FROM recipient r JOIN envelope e ON e.id = r.envelope_id AND e.kind = 'envelope'
                   WHERE r.recipient_id_guid = recipient_guid AND r.host_user_id IS NOT NULL
                     AND NOT EXISTS (
                         SELECT 1 FROM app_user u
                         JOIN membership m ON m.status = 'active' AND m.user_id = u.id AND m.account_id = e.account_id
                         WHERE u.id = r.host_user_id AND u.status = 'active'
                           AND u.name = r.host_name AND u.email = r.host_email)))",
        )
        .bind(session.to_string())
        .bind(secret_hash.to_vec())
        .bind(now)
        .bind(idle_cutoff(now, idle)?)
        .bind(now - SIGNING_SESSION_MAX)
        .execute(&mut *self.tx)
        .await?;
        if held.rows_affected() == 0 {
            return Ok(None);
        }
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {SESSION_COLUMNS}, {AT_COLUMNS}
             FROM signing_session s
             JOIN recipient r ON r.recipient_id_guid = s.recipient_guid
             JOIN envelope e ON e.id = r.envelope_id AND e.kind = 'envelope'
             WHERE s.id = $1"
        )))
        .bind(session.to_string())
        .fetch_one(&mut *self.tx)
        .await?;
        Ok(Some((session_row(&row)?, at_row(&row)?)))
    }

    async fn insert_session(&mut self, s: &SigningSessionRow) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO signing_session (id, secret_hash, recipient_guid, auth_version,
                                          view_hash, access_ok, read_only, ended_at, created_at,
                                          last_seen_at, host, member_id, hold)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
        )
        .bind(s.id.to_string())
        .bind(s.secret_hash.to_vec())
        .bind(s.guid.to_string())
        .bind(u32_to_i32(s.auth_version)?)
        .bind(s.view.map(|v| v.to_vec()))
        .bind(s.access_ok)
        .bind(s.read_only)
        .bind(s.ended_at)
        .bind(s.created_at)
        .bind(s.last_seen_at)
        .bind(s.host)
        .bind(s.member.map(|m| m.0.to_string()))
        .bind(s.hold.map(i64::from))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    /// Whether the signer may fill in the envelope: their session holds, has
    /// given the access code, if there is one, and is not read-only, and they
    /// have opened the envelope, which is still open.
    async fn may_fill_in(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<bool, StoreError> {
        // This locks the envelope: a void comes before the check or after this
        // transaction.
        if !session_holds(self, grant, idle, now).await? {
            return Ok(false);
        }
        let may = sqlx::query(
            "SELECT 1
             FROM signing_session s
             JOIN recipient r ON r.recipient_id_guid = s.recipient_guid
             JOIN envelope e ON e.id = r.envelope_id AND e.kind = 'envelope'
             WHERE s.id = $1 AND NOT s.read_only
               AND (r.access_code_hash IS NULL OR s.access_ok)
               AND (r.host_user_id IS NULL OR r.guest_confirmed_at IS NOT NULL)
               AND r.status = 'delivered' AND e.status IN ('sent', 'delivered')",
        )
        .bind(grant.session.to_string())
        .fetch_optional(&mut *self.tx)
        .await?;
        Ok(may.is_some())
    }
}

/// Settles as wrong the recipient's attempts begun by `begun_until`, or all
/// open ones, and gives the locks that are known by then.
async fn settle_codes(
    tx: &mut PgTx,
    at: &RecipientAt,
    begun_until: Option<OffsetDateTime>,
) -> Result<LostCodes, StoreError> {
    lock_envelope_row(&mut tx.tx, &at.envelope.to_string()).await?;
    lock_recipient(&mut tx.tx, &at.guid.to_string()).await?;
    let mut attempts = sqlx::query(
        "DELETE FROM code_attempt
         WHERE recipient_guid = $1 AND ($2::TIMESTAMPTZ IS NULL OR started_at <= $2)
         RETURNING number, name, started_at",
    )
    .bind(at.guid.to_string())
    .bind(begun_until)
    .fetch_all(&mut *tx.tx)
    .await?
    .iter()
    .map(|r| {
        let code = LostCode {
            by: Actor::Recipient {
                guid: at.guid,
                name: r.try_get("name")?,
            },
            started_at: r.try_get("started_at")?,
        };
        Ok((r.try_get::<i64, _>("number")?, code))
    })
    .collect::<Result<Vec<_>, StoreError>>()?;
    attempts.sort_unstable_by_key(|(number, _)| *number);
    let mut locks = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM code_lock WHERE recipient_guid = $1 AND {LOCK_IS_KNOWN}
         RETURNING auth_version, name, began_at"
    )))
    .bind(at.guid.to_string())
    .fetch_all(&mut *tx.tx)
    .await?
    .iter()
    .map(|r| lock_row(r, at.guid))
    .collect::<Result<Vec<_>, _>>()?;
    locks.sort_unstable_by_key(|lock| lock.began_at);
    Ok(LostCodes {
        attempts: attempts.into_iter().map(|(_, code)| code).collect(),
        locks,
    })
}

#[async_trait]
impl SigningTx for PgTx {
    async fn enter_hold(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<crate::Hold, StoreError> {
        self.admit(grant, idle, now).await
    }
    async fn download_challenge(
        &mut self,
        grant: &SessionGrant,
        now: OffsetDateTime,
    ) -> Result<(), StoreError> {
        self.insert_session(&SigningSessionRow {
            read_only: true,
            member: grant.member,
            ..new_session(grant.session, grant.secret_hash, &grant.at, now)
        })
        .await
    }
    async fn lock_envelope(
        &mut self,
        account: AccountId,
        viewer: &Viewer,
        envelope: EnvelopeId,
        kind: EnvelopeKind,
    ) -> Result<bool, StoreError> {
        let found = visible_query(
            format!("SELECT 1 FROM envelope e WHERE {VISIBLE} FOR NO KEY UPDATE"),
            account,
            envelope,
            viewer,
            kind,
        )
        .fetch_optional(&mut *self.tx)
        .await?;
        Ok(found.is_some())
    }

    async fn signing_place(
        &mut self,
        token_hash: [u8; 32],
        view: bool,
    ) -> Result<Option<RecipientAt>, StoreError> {
        let source = if view {
            "recipient_view"
        } else {
            "signing_link"
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {AT_COLUMNS} FROM {source} t
             JOIN recipient r ON r.recipient_id_guid=t.recipient_guid
             JOIN envelope e ON e.id=r.envelope_id AND e.kind = 'envelope'
             WHERE t.token_hash=$1"
        )))
        .bind(token_hash.to_vec())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(at_row)
        .transpose()
    }

    async fn insert_signing_link(&mut self, l: &SigningLinkRow) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO signing_link (token_hash, recipient_guid, link_version, created_at,
                                       expires_at, member_id)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(l.token_hash.to_vec())
        .bind(l.guid.to_string())
        .bind(u32_to_i32(l.link_version)?)
        .bind(l.created_at)
        .bind(l.expires_at)
        .bind(l.member.map(|m| m.0.to_string()))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn open_signing_link(
        &mut self,
        token_hash: [u8; 32],
        session: Uuid,
        secret_hash: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<LinkUse, StoreError> {
        let place = sqlx::query_as::<_, (String, String)>(
            "SELECT r.envelope_id, r.recipient_id_guid
             FROM signing_link l
             JOIN recipient r ON r.recipient_id_guid = l.recipient_guid
             WHERE l.token_hash = $1",
        )
        .bind(token_hash.to_vec())
        .fetch_optional(&mut *self.tx)
        .await?;
        let Some((envelope, guid)) = place else {
            return Ok(LinkUse::Unknown);
        };
        lock_envelope_row(&mut self.tx, &envelope).await?;
        lock_recipient(&mut self.tx, &guid).await?;
        // A new statement: it sees what the locks have waited for.
        let found = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT e.status IN ('sent', 'delivered') AND r.status <> 'completed' AS open,
                    r.host_user_id IS NOT NULL AS hosted, l.member_id,r.signing_group_id,r.access_code_hash IS NULL AS free,
                    {AT_COLUMNS}
             FROM signing_link l
             JOIN recipient r ON r.recipient_id_guid = l.recipient_guid
             JOIN envelope e ON e.id = r.envelope_id AND e.kind = 'envelope'
             WHERE l.token_hash = $1 AND l.expires_at > $2
               AND l.link_version = r.link_version AND r.client_user_id IS NULL"
        )))
        .bind(token_hash.to_vec())
        .bind(now)
        .fetch_optional(&mut *self.tx)
        .await?;
        let Some(found) = found else {
            return Ok(LinkUse::Unknown);
        };
        let member = found
            .try_get::<Option<String>, _>("member_id")?
            .as_deref()
            .map(id)
            .transpose()?
            .map(crate::MemberId);
        if !self
            .current_member(member, found.try_get("signing_group_id")?)
            .await?
        {
            return Ok(LinkUse::Unknown);
        }
        if !found.try_get::<bool, _>("open")? {
            return Ok(LinkUse::Ended);
        }
        let at = at_row(&found)?;
        let row = SigningSessionRow {
            member,
            access_ok: member.is_some() && found.try_get::<bool, _>("free")?,
            host: found.try_get("hosted")?,
            ..new_session(session, secret_hash, &at, now)
        };
        self.insert_session(&row).await?;
        sqlx::query("UPDATE signing_session SET by_text=(SELECT by_text FROM signing_link WHERE token_hash=$1) WHERE id=$2")
            .bind(token_hash.to_vec()).bind(session.to_string()).execute(&mut *self.tx).await?;
        Ok(LinkUse::Opened(Box::new(row), at))
    }

    async fn insert_recipient_view(&mut self, v: &RecipientViewRow) -> Result<(), StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO recipient_view ({VIEW_COLUMNS})
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)"
        )))
        .bind(v.token_hash.to_vec())
        .bind(v.guid.to_string())
        .bind(u32_to_i32(v.auth_version)?)
        .bind(&v.return_url)
        .bind(to_json(&v.frame_ancestors))
        .bind(to_json(&v.authentication))
        .bind(v.created_at)
        .bind(v.expires_at)
        .bind(v.used_at)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn recipient_view(
        &mut self,
        token_hash: [u8; 32],
    ) -> Result<Option<RecipientViewRow>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {VIEW_COLUMNS} FROM recipient_view WHERE token_hash = $1"
        )))
        .bind(token_hash.to_vec())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(view_row)
        .transpose()
    }

    async fn open_recipient_view(
        &mut self,
        token_hash: [u8; 32],
        session: Uuid,
        secret_hash: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<ViewUse, StoreError> {
        let place = sqlx::query_as::<_, (String, String)>(
            "SELECT r.envelope_id, r.recipient_id_guid
             FROM recipient_view v
             JOIN recipient r ON r.recipient_id_guid = v.recipient_guid
             WHERE v.token_hash = $1",
        )
        .bind(token_hash.to_vec())
        .fetch_optional(&mut *self.tx)
        .await?;
        let Some((envelope, guid)) = place else {
            return Ok(ViewUse::Unknown);
        };
        lock_envelope_row(&mut self.tx, &envelope).await?;
        lock_recipient(&mut self.tx, &guid).await?;
        let used = sqlx::query(
            "UPDATE recipient_view SET used_at = $2
             WHERE token_hash = $1 AND used_at IS NULL AND expires_at > $2
               AND auth_version = (SELECT r.auth_version FROM recipient r
                                   WHERE r.recipient_id_guid = recipient_guid)",
        )
        .bind(token_hash.to_vec())
        .bind(now)
        .execute(&mut *self.tx)
        .await?;
        let Some(view) = self.recipient_view(token_hash).await? else {
            return Ok(ViewUse::Unknown);
        };
        if used.rows_affected() == 0 {
            return Ok(ViewUse::Spent(view));
        }
        let place = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT e.status NOT IN ('sent', 'delivered') OR r.status = 'completed' AS over,
                    r.host_user_id IS NOT NULL AS hosted,
                    {AT_COLUMNS}
             FROM recipient r JOIN envelope e ON e.id = r.envelope_id AND e.kind = 'envelope'
             WHERE r.recipient_id_guid = $1"
        )))
        .bind(view.guid.to_string())
        .fetch_one(&mut *self.tx)
        .await?;
        let at = at_row(&place)?;
        let row = SigningSessionRow {
            view: Some(token_hash),
            read_only: place.try_get("over")?,
            host: place.try_get("hosted")?,
            ..new_session(session, secret_hash, &at, now)
        };
        self.insert_session(&row).await?;
        Ok(ViewUse::Opened(Box::new(view), Box::new(row), at))
    }

    async fn challenge_session(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Option<SigningSessionRow>, StoreError> {
        let held = self
            .hold_session(grant.session, grant.secret_hash, Some(grant), idle, now)
            .await?;
        Ok(held.map(|(session, _)| session).filter(|s| !s.host))
    }

    async fn granted_session(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Option<SigningSessionRow>, StoreError> {
        if grant.member.is_some() && grant.hold.is_none() {
            return Ok(None);
        }
        let session = self.challenge_session(grant, idle, now).await?;
        if session.is_some() {
            self.refresh_holder(grant).await?;
        }
        Ok(session)
    }

    async fn host_session(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Option<SigningSessionRow>, StoreError> {
        let held = self
            .hold_session(grant.session, grant.secret_hash, Some(grant), idle, now)
            .await?;
        Ok(held.map(|(session, _)| session).filter(|s| s.host))
    }

    async fn hand_over(
        &mut self,
        grant: &SessionGrant,
        session: Uuid,
        secret_hash: [u8; 32],
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Option<(SigningSessionRow, RecipientAt)>, StoreError> {
        let Some(host) = self.host_session(grant, idle, now).await? else {
            return Ok(None);
        };
        let place = sqlx::query(
            "UPDATE recipient SET auth_version = auth_version + 1, handed_at = $2,
                guest_confirmed_at = NULL, disclosure = NULL,
                status = 'sent', delivered_at = NULL
             WHERE recipient_id_guid = $1 AND status IN ('sent', 'delivered')
               AND EXISTS (SELECT 1 FROM envelope e WHERE e.id = envelope_id AND e.kind = 'envelope'
                             AND e.status IN ('sent', 'delivered'))
             RETURNING auth_version",
        )
        .bind(grant.at.guid.to_string())
        .bind(now)
        .fetch_optional(&mut *self.tx)
        .await?;
        let Some(place) = place else {
            return Ok(None);
        };
        // What an earlier visitor entered is not this guest's.
        let guid = grant.at.guid.to_string();
        delete_entered(&mut self.tx, grant.at.account, &guid).await?;
        let at = RecipientAt {
            auth_version: u32_from_db(i64::from(place.try_get::<i32, _>("auth_version")?))?,
            ..grant.at
        };
        let row = SigningSessionRow {
            view: host.view,
            ..new_session(session, secret_hash, &at, now)
        };
        self.insert_session(&row).await?;
        Ok(Some((row, at)))
    }

    async fn confirm_guest(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Checked, StoreError> {
        if !session_holds(self, grant, idle, now).await? {
            return Ok(Checked::Refused);
        }
        let done = sqlx::query(
            "UPDATE recipient SET guest_confirmed_at = $2
             WHERE recipient_id_guid = $1 AND handed_at IS NOT NULL
               AND guest_confirmed_at IS NULL
               AND (access_code_hash IS NULL
                    OR EXISTS (SELECT 1 FROM signing_session s WHERE s.id = $3 AND s.access_ok))",
        )
        .bind(grant.at.guid.to_string())
        .bind(now)
        .bind(grant.session.to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(if done.rows_affected() == 1 {
            Checked::Done
        } else {
            Checked::Refused
        })
    }

    async fn signing_session(
        &mut self,
        session: Uuid,
        secret_hash: [u8; 32],
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Option<(SigningSessionRow, RecipientAt)>, StoreError> {
        self.hold_session(session, secret_hash, None, idle, now)
            .await
    }

    async fn session_for_redirect(
        &mut self,
        session: Uuid,
        secret_hash: [u8; 32],
    ) -> Result<Option<(SigningSessionRow, RecipientAt)>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {SESSION_COLUMNS}, {AT_COLUMNS}
             FROM signing_session s
             JOIN recipient r ON r.recipient_id_guid = s.recipient_guid
             JOIN envelope e ON e.id = r.envelope_id AND e.kind = 'envelope'
             WHERE s.id = $1 AND s.secret_hash = $2"
        )))
        .bind(session.to_string())
        .bind(secret_hash.to_vec())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(|r| Ok((session_row(r)?, at_row(r)?)))
        .transpose()
    }

    async fn grant_read_only(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Checked, StoreError> {
        if !session_holds(self, grant, idle, now).await? {
            return Ok(Checked::Refused);
        }
        sqlx::query("UPDATE signing_session SET read_only = TRUE WHERE id = $1")
            .bind(grant.session.to_string())
            .execute(&mut *self.tx)
            .await?;
        self.close_other_tabs(grant).await?;
        Ok(Checked::Done)
    }

    async fn end_signing_session(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Checked, StoreError> {
        // The host's too.
        let held = self
            .hold_session(grant.session, grant.secret_hash, Some(grant), idle, now)
            .await?;
        if held.is_none() {
            return Ok(Checked::Refused);
        }
        sqlx::query(
            "UPDATE signing_session SET ended_at = last_seen_at
             WHERE id = $1 AND ended_at IS NULL",
        )
        .bind(grant.session.to_string())
        .execute(&mut *self.tx)
        .await?;
        self.close_other_tabs(grant).await?;
        Ok(Checked::Done)
    }

    async fn begin_code_attempt(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<CodeAttempt, StoreError> {
        // This takes the recipient's lock.
        if self.challenge_session(grant, idle, now).await?.is_none() {
            return Ok(CodeAttempt::Refused);
        }
        let asked: Option<String> = sqlx::query_scalar(
            "SELECT r.access_code_hash
             FROM signing_session s
             JOIN recipient r ON r.recipient_id_guid = s.recipient_guid
             WHERE s.id = $1 AND NOT s.access_ok
               AND r.access_code_hash IS NOT NULL AND r.status <> 'created'",
        )
        .bind(grant.session.to_string())
        .fetch_optional(&mut *self.tx)
        .await?;
        let Some(hash) = asked else {
            return Ok(CodeAttempt::Refused);
        };
        if let Some(until) = self.code_locked_until(&grant.at, now).await? {
            return Ok(CodeAttempt::Locked { until });
        }
        // A lock that is still there has run out.
        let (number, count): (i64, i64) = sqlx::query_as(
            "UPDATE recipient SET
                code_attempts = code_attempts + 1,
                code_settled = CASE WHEN locked_until IS NULL THEN code_settled
                                    ELSE code_attempts END,
                locked_until = CASE WHEN locked_until IS NULL
                                     AND code_attempts + 1 - code_settled >= $2
                                    THEN $3 END
             WHERE recipient_id_guid = $1
             RETURNING code_attempts, code_attempts - code_settled",
        )
        .bind(grant.at.guid.to_string())
        .bind(CODES_BEFORE_LOCK)
        .bind(now + CODE_LOCK)
        .fetch_one(&mut *self.tx)
        .await?;
        let actor = match grant.member {
            Some(id) => Some(
                crate::SigningGroupTx::member(self, id)
                    .await?
                    .ok_or_else(|| StoreError::Db("missing code actor".into()))?
                    .name,
            ),
            None => None,
        };
        sqlx::query(
            "INSERT INTO code_attempt
                (recipient_guid, number, session_id, code_hash, name, started_at)
             SELECT recipient_id_guid, $2, $3, access_code_hash, COALESCE($5, name), $4
             FROM recipient WHERE recipient_id_guid = $1",
        )
        .bind(grant.at.guid.to_string())
        .bind(number)
        .bind(grant.session.to_string())
        .bind(now)
        .bind(actor.as_deref())
        .execute(&mut *self.tx)
        .await?;
        if count >= CODES_BEFORE_LOCK.into() {
            sqlx::query(
                "INSERT INTO code_lock
                    (recipient_guid, first_number, last_number, auth_version, name, began_at)
                 SELECT recipient_id_guid, $2, $3, auth_version, COALESCE($5, name), $4
                 FROM recipient WHERE recipient_id_guid = $1",
            )
            .bind(grant.at.guid.to_string())
            .bind(number - count + 1)
            .bind(number)
            .bind(now)
            .bind(actor.as_deref())
            .execute(&mut *self.tx)
            .await?;
        }
        Ok(CodeAttempt::Allowed {
            attempt: u32_from_db(count)?,
            number: u64_from_db(number)?,
            hash: Secret(hash),
        })
    }

    async fn code_locked_until(
        &mut self,
        at: &RecipientAt,
        now: OffsetDateTime,
    ) -> Result<Option<OffsetDateTime>, StoreError> {
        let until: Option<OffsetDateTime> = sqlx::query_scalar(
            "SELECT locked_until FROM recipient
             WHERE recipient_id_guid = $1 AND locked_until > $2",
        )
        .bind(at.guid.to_string())
        .bind(now)
        .fetch_optional(&mut *self.tx)
        .await?;
        Ok(until)
    }

    async fn settle_code_attempt(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
        number: u64,
        check: &CodeCheck,
    ) -> Result<Settled, StoreError> {
        // Before anything else, for the locks. A wrong code counts whether the
        // session still holds or not.
        let challenge = self.challenge_session(grant, idle, now).await?;
        let attempt = sqlx::query(
            "DELETE FROM code_attempt
             WHERE recipient_guid = $1 AND number = $2 AND session_id = $3
               AND EXISTS (SELECT 1 FROM signing_session s
                           WHERE s.id = $3 AND s.secret_hash = $4)
             RETURNING started_at, code_hash",
        )
        .bind(grant.at.guid.to_string())
        .bind(u64_to_db(number)?)
        .bind(grant.session.to_string())
        .bind(grant.secret_hash.to_vec())
        .fetch_optional(&mut *self.tx)
        .await?;
        let Some(attempt) = attempt else {
            return Ok(Settled::Refused);
        };
        let began: OffsetDateTime = attempt.try_get("started_at")?;
        let own = check.is_against(&attempt.try_get::<String, _>("code_hash")?);
        let in_time = began > now - CODE_CHECK_MAX;
        if check.is_right() && own && in_time {
            // Nobody hears of a lock that it lifts.
            sqlx::query(
                "DELETE FROM code_lock
                 WHERE recipient_guid = $1 AND $2 BETWEEN first_number AND last_number",
            )
            .bind(grant.at.guid.to_string())
            .bind(u64_to_db(number)?)
            .execute(&mut *self.tx)
            .await?;
            // A lock that has run out settles every attempt before it. The
            // count is another one once the recipient is asked anew.
            sqlx::query(
                "UPDATE recipient SET
                    code_settled = CASE WHEN locked_until <= $2 THEN code_attempts
                                        ELSE GREATEST(code_settled, LEAST($3, code_attempts)) END,
                    locked_until = CASE WHEN locked_until > $2
                                         AND code_attempts
                                             - GREATEST(code_settled, LEAST($3, code_attempts)) >= $4
                                        THEN locked_until END
                 WHERE recipient_id_guid = $1
                   AND auth_version = (SELECT auth_version FROM signing_session
                                       WHERE id = $5)",
            )
            .bind(grant.at.guid.to_string())
            .bind(now)
            .bind(u64_to_db(number)?)
            .bind(CODES_BEFORE_LOCK)
            .bind(grant.session.to_string())
            .execute(&mut *self.tx)
            .await?;
            let Some(session) = challenge else {
                return Ok(Settled::Over);
            };
            sqlx::query("UPDATE signing_session SET access_ok = TRUE WHERE id = $1")
                .bind(grant.session.to_string())
                .execute(&mut *self.tx)
                .await?;
            if grant.member.is_some()
                && !session.read_only
                && self.enter_hold(grant, idle, now).await? == crate::Hold::Over
            {
                return Ok(Settled::Over);
            }
            return Ok(Settled::Right);
        }
        // Nothing can be begun while the lock stands, so the attempts that led
        // to it only get fewer, and one of them is the last.
        let lock = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM code_lock
             WHERE recipient_guid = $1 AND $2 BETWEEN first_number AND last_number
               AND {LOCK_IS_KNOWN}
             RETURNING auth_version, name, began_at"
        )))
        .bind(grant.at.guid.to_string())
        .bind(u64_to_db(number)?)
        .fetch_optional(&mut *self.tx)
        .await?;
        Ok(Settled::Wrong {
            locks: lock.map(|r| lock_row(&r, grant.at.guid)).transpose()?,
        })
    }

    async fn settle_lost_codes(
        &mut self,
        at: &RecipientAt,
        now: OffsetDateTime,
    ) -> Result<LostCodes, StoreError> {
        settle_codes(self, at, Some(now - CODE_CHECK_MAX)).await
    }

    async fn settle_open_codes(&mut self, at: &RecipientAt) -> Result<LostCodes, StoreError> {
        settle_codes(self, at, None).await
    }

    async fn recipients_with_lost_codes(
        &mut self,
        now: OffsetDateTime,
        max: u32,
    ) -> Result<Vec<RecipientAt>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {AT_COLUMNS}
             FROM recipient r JOIN envelope e ON e.id = r.envelope_id AND e.kind = 'envelope'
             WHERE r.recipient_id_guid IN (
                 SELECT recipient_guid FROM code_attempt WHERE started_at <= $1
                 UNION SELECT recipient_guid FROM code_lock WHERE {LOCK_IS_KNOWN})
             LIMIT $2"
        )))
        .bind(now - CODE_CHECK_MAX)
        .bind(i64::from(max))
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(at_row)
        .collect()
    }

    async fn put_signing_value(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
        field: Uuid,
        seq: u64,
        value: Option<&Value>,
    ) -> Result<Save, StoreError> {
        if !self.may_fill_in(grant, idle, now).await? {
            return Ok(Save::Refused);
        }
        let guid = grant.at.guid.to_string();
        let stored = sqlx::query(
            "SELECT seq, value FROM signing_value WHERE recipient_guid = $1 AND field_id = $2",
        )
        .bind(&guid)
        .bind(field.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        .map(|r| {
            let value: Option<String> = r.try_get("value")?;
            Ok::<_, StoreError>((
                u64_from_db(r.try_get("seq")?)?,
                value.map(|v| json(&v)).transpose()?,
            ))
        })
        .transpose()?;
        if let SaveStep::Answer(answer) = save_over(stored, seq, value) {
            return Ok(answer);
        }
        let done = sqlx::query(
            "INSERT INTO signing_value (recipient_guid, field_id, seq, value)
             SELECT r.recipient_id_guid, t.tab_id, $3::BIGINT, $4::TEXT
             FROM recipient r
             JOIN tab t ON t.envelope_id = r.envelope_id AND t.recipient_id = r.recipient_id
             WHERE r.recipient_id_guid = $1 AND t.tab_id = $2
             ON CONFLICT (recipient_guid, field_id) DO UPDATE SET
                seq = excluded.seq, value = excluded.value",
        )
        .bind(&guid)
        .bind(field.to_string())
        .bind(u64_to_db(seq)?)
        .bind(value.map(to_json))
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() != 1 {
            return Err(missing("the field"));
        }
        Ok(Save::Saved)
    }

    async fn saved_answers(
        &mut self,
        at: &RecipientAt,
    ) -> Result<Vec<(Uuid, u64, Option<Value>)>, StoreError> {
        sqlx::query(
            "SELECT field_id, seq, value FROM signing_value
             WHERE recipient_guid = $1
             ORDER BY field_id",
        )
        .bind(at.guid.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(|r| {
            Ok((
                id(&r.try_get::<String, _>("field_id")?)?,
                u64_from_db(r.try_get("seq")?)?,
                r.try_get::<Option<String>, _>("value")?
                    .map(|v| json(&v))
                    .transpose()?,
            ))
        })
        .collect()
    }

    async fn delete_signing_values(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
    ) -> Result<Checked, StoreError> {
        if !session_holds(self, grant, idle, now).await? {
            return Ok(Checked::Refused);
        }
        delete_values(&mut self.tx, &grant.at.guid.to_string()).await?;
        Ok(Checked::Done)
    }

    async fn fill_tabs(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
        tabs: &[TabRow],
    ) -> Result<Checked, StoreError> {
        if !session_holds(self, grant, idle, now).await? {
            return Ok(Checked::Refused);
        }
        for t in tabs {
            if t.original_value.is_none() {
                return Err(missing("original value"));
            }
            let done = sqlx::query(
                "UPDATE tab SET value = $1, props = $2,
                                original_value = $3
                 WHERE envelope_id = $4 AND recipient_id = $5 AND tab_id = $6 AND tab_type = $7 AND original_value IS NULL",
            )
            .bind(&t.value)
            .bind(Json(props_to_json(&t.props)?))
            .bind(&t.original_value)
            .bind(grant.at.envelope.to_string())
            .bind(u32_to_i32(grant.at.recipient)?)
            .bind(t.tab_id.to_string())
            .bind(t.tab_type.as_str())
            .execute(&mut *self.tx)
            .await?;
            if done.rows_affected() != 1 {
                return Err(missing("the tab"));
            }
        }
        Ok(Checked::Done)
    }

    async fn insert_adopted_signature(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
        a: &AdoptedSignatureRow,
    ) -> Result<Checked, StoreError> {
        if !self.may_fill_in(grant, idle, now).await? {
            return Ok(Checked::Refused);
        }
        let done = sqlx::query(
            "INSERT INTO adopted_signature (id, recipient_guid, initials, method, font, blob_id,
                                            sha256, created_at)
             SELECT $1, r.recipient_id_guid, $3, $4, $5, b.id, $7, $8
             FROM recipient r
             JOIN envelope e ON e.id = r.envelope_id AND e.kind = 'envelope'
             JOIN blob b ON b.account_id = e.account_id
             WHERE r.recipient_id_guid = $2 AND r.recipient_id_guid = $9 AND b.id = $6",
        )
        .bind(a.id.to_string())
        .bind(a.guid.to_string())
        .bind(a.initials)
        .bind(&a.method)
        .bind(&a.font)
        .bind(a.blob.to_string())
        .bind(a.sha256.to_vec())
        .bind(a.created_at)
        .bind(grant.at.guid.to_string())
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() == 1 {
            Ok(Checked::Done)
        } else {
            Err(missing("the recipient or the blob"))
        }
    }

    async fn remove_adoption(
        &mut self,
        grant: &SessionGrant,
        idle: Duration,
        now: OffsetDateTime,
        row: &AdoptedSignatureRow,
    ) -> Result<Checked, StoreError> {
        if !self.may_fill_in(grant, idle, now).await? {
            return Ok(Checked::Refused);
        }
        let deleted = sqlx::query(
            "DELETE FROM adopted_signature WHERE id = $1 AND recipient_guid = $2 AND blob_id = $3",
        )
        .bind(row.id.to_string())
        .bind(grant.at.guid.to_string())
        .bind(row.blob.to_string())
        .execute(&mut *self.tx)
        .await?;
        if deleted.rows_affected() != 1 {
            return Ok(Checked::Refused);
        }
        delete_unused_blobs(&mut self.tx, grant.at.account, &[row.blob.to_string()]).await?;
        Ok(Checked::Done)
    }

    async fn adopted_signatures(
        &mut self,
        at: &RecipientAt,
    ) -> Result<Vec<AdoptedSignatureRow>, StoreError> {
        sqlx::query(
            "SELECT id, recipient_guid, initials, method, font, blob_id, sha256, created_at
             FROM adopted_signature WHERE recipient_guid = $1
             ORDER BY created_at DESC, id",
        )
        .bind(at.guid.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(adopted_row)
        .collect()
    }

    async fn invalidate_texts(&mut self, guid: RecipientIdGuid) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE email_outbox SET contact_version=0
             WHERE recipient_guid=$1 AND channel='sms' AND status='queued'",
        )
        .bind(guid.to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn text_reminded(
        &mut self,
        guid: RecipientIdGuid,
        number: &str,
    ) -> Result<bool, StoreError> {
        let guid = guid.to_string();
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM email_outbox
             WHERE recipient_guid=$1 AND channel='sms' AND kind='reminder'
               AND text_reserved=1 AND address_hash=$2)",
        )
        .bind(&guid)
        .bind(address_hash(&guid, "sms", number).to_vec())
        .fetch_one(&mut *self.tx)
        .await?)
    }

    async fn reserve_text(&mut self, envelope: EnvelopeId, mail: Uuid) -> Result<bool, StoreError> {
        let changed = sqlx::query(
            "UPDATE envelope SET text_count=text_count+1 WHERE id=$1 AND text_count<50",
        )
        .bind(envelope.to_string())
        .execute(&mut *self.tx)
        .await?;
        if changed.rows_affected() == 0 {
            return Ok(false);
        }
        sqlx::query("UPDATE email_outbox SET text_reserved=1 WHERE id=$1")
            .bind(mail.to_string())
            .execute(&mut *self.tx)
            .await?;
        Ok(true)
    }

    async fn return_text(&mut self, envelope: EnvelopeId, mail: Uuid) -> Result<(), StoreError> {
        sqlx::query("UPDATE envelope SET text_count=text_count-1 WHERE id=$1 AND text_count>0")
            .bind(envelope.to_string())
            .execute(&mut *self.tx)
            .await?;
        sqlx::query("UPDATE email_outbox SET text_reserved=0 WHERE id=$1")
            .bind(mail.to_string())
            .execute(&mut *self.tx)
            .await?;
        self.refuse_mail(mail).await?;
        Ok(())
    }

    async fn stop_texts(&mut self, envelope: EnvelopeId) -> Result<bool, StoreError> {
        let changed = sqlx::query(
            "UPDATE envelope SET texts_stopped=1 WHERE id=$1 AND text_count=50 AND texts_stopped=0
             AND NOT EXISTS (SELECT 1 FROM email_outbox m JOIN recipient r
                 ON r.recipient_id_guid=m.recipient_guid WHERE r.envelope_id=$1
                 AND m.text_reserved=1 AND m.status='queued')",
        )
        .bind(envelope.to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(changed.rows_affected() == 1)
    }

    async fn mark_text_link(&mut self, hash: &[u8; 32], download: bool) -> Result<(), StoreError> {
        let statement = if download {
            "UPDATE download_link SET by_text=1 WHERE hash=$1"
        } else {
            "UPDATE signing_link SET by_text=1 WHERE token_hash=$1"
        };
        sqlx::query(statement)
            .bind(hash.as_slice())
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }

    async fn copy_download_origin(
        &mut self,
        hash: &[u8; 32],
        link: &[u8; 32],
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE download_session SET by_text=(SELECT by_text FROM download_link WHERE hash=$1) WHERE hash=$2")
            .bind(link.as_slice()).bind(hash.as_slice()).execute(&mut *self.tx).await?;
        Ok(())
    }

    async fn wait_for_text(
        &mut self,
        envelope: EnvelopeId,
        job: signxline_core::JobId,
        lease: &str,
    ) -> Result<bool, StoreError> {
        // The worker will put the job back with its usual backoff.
        let pending: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM email_outbox m JOIN recipient r
              ON r.recipient_id_guid=m.recipient_guid WHERE r.envelope_id=$1
              AND m.text_reserved=1 AND m.status='queued')",
        )
        .bind(envelope.to_string())
        .fetch_one(&mut *self.tx)
        .await?;
        if !pending {
            return Ok(false);
        }
        sqlx::query(
            "UPDATE job SET attempts=attempts-1
            WHERE id=$1 AND locked_by=$2 AND attempts>0 AND status='running'",
        )
        .bind(job.to_string())
        .bind(lease)
        .execute(&mut *self.tx)
        .await?;
        Ok(true)
    }

    async fn reserve_phone_send(
        &mut self,
        job: Uuid,
        session: Uuid,
        way: &str,
        masked: &str,
    ) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO phone_send(job_id,session_id,way,masked) VALUES ($1,$2,$3,$4)")
            .bind(job.to_string())
            .bind(session.to_string())
            .bind(way)
            .bind(masked)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }

    async fn failed_phone_sends(&mut self) -> Result<Vec<(Uuid, Uuid)>, StoreError> {
        sqlx::query_as::<_, (String, String)>(
            "SELECT p.job_id, p.session_id FROM phone_send p
             JOIN job j ON j.id = p.job_id WHERE j.status = 'failed'",
        )
        .fetch_all(&mut *self.tx)
        .await?
        .into_iter()
        .map(|(job, session)| Ok((id(&job)?, id(&session)?)))
        .collect()
    }

    async fn take_phone_send(
        &mut self,
        job: Uuid,
        session: Uuid,
    ) -> Result<Option<(String, String)>, StoreError> {
        Ok(sqlx::query_as(
            "DELETE FROM phone_send WHERE job_id=$1 AND session_id=$2 RETURNING way,masked",
        )
        .bind(job.to_string())
        .bind(session.to_string())
        .fetch_optional(&mut *self.tx)
        .await?)
    }

    async fn report_opt_out(
        &mut self,
        envelope: EnvelopeId,
        number: &str,
        refused: bool,
    ) -> Result<(), StoreError> {
        let statement = if refused {
            "INSERT INTO text_opt_out (envelope_id,number) VALUES ($1,$2) ON CONFLICT DO NOTHING"
        } else {
            "DELETE FROM text_opt_out WHERE envelope_id=$1 AND number=$2"
        };
        sqlx::query(statement)
            .bind(envelope.to_string())
            .bind(number)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }

    async fn insert_mail(&mut self, m: &MailRow) -> Result<(), StoreError> {
        if m.channel == crate::Channel::Sms && !matches!(m.to, MailTarget::Recipient(_)) {
            return Err(StoreError::Db("invalid text target".into()));
        }
        let mut whatsapp = false;
        let (recipient, envelope, address) = match m.to {
            MailTarget::Sender(envelope) => (None, Some(envelope.to_string()), None),
            MailTarget::Member(guid, member) => {
                let Some(sqlx::types::Json(person)) =
                    sqlx::query_scalar::<_, sqlx::types::Json<crate::Member>>(
                        "SELECT details FROM signing_group_member WHERE id=$1",
                    )
                    .bind(member.0.to_string())
                    .fetch_optional(&mut *self.tx)
                    .await?
                else {
                    // Removed since the list was read. The job can finish without a mail.
                    return Ok(());
                };
                let guid = guid.to_string();
                let address = address_hash(&guid, "email", &person.email);
                (Some(guid), None, Some(address.to_vec()))
            }
            MailTarget::Recipient(guid) => {
                let guid = guid.to_string();
                let email: Option<String> = sqlx::query_scalar(
                    "SELECT CASE WHEN $3 = 'sms' THEN COALESCE(primary_number, additional_phone::jsonb ->> 'e164')
                                 WHEN $2 = 'completed' THEN email
                                     ELSE COALESCE(host_email, email) END
                         FROM recipient WHERE recipient_id_guid = $1",
                )
                .bind(&guid)
                .bind(mail_kind(m.kind))
                .bind(m.channel.as_str())
                .fetch_optional(&mut *self.tx)
                .await?;
                let email = email.ok_or_else(|| missing("the recipient"))?;
                whatsapp = m.channel == crate::Channel::Sms && email.starts_with(crate::WHATSAPP);
                let address = address_hash(&guid, m.channel.as_str(), &email);
                (Some(guid), None, Some(address.to_vec()))
            }
        };
        sqlx::query(
            "INSERT INTO email_outbox (id, recipient_guid, envelope_id, kind, status,
                                       address_hash, generation, occurrence, address_version,
                                       carries_warning,member_id,channel,whatsapp,contact_version)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, (SELECT link_version FROM recipient WHERE recipient_id_guid=$2))",
        )
        .bind(m.id.to_string())
        .bind(recipient)
        .bind(envelope)
        .bind(mail_kind(m.kind))
        .bind(m.status.as_str())
        .bind(address)
        .bind(m.notice.map(|n| n.generation))
        .bind(m.notice.map(|n| n.occurrence))
        .bind(m.notice.map(|n| n.address_version))
        .bind(m.carries_warning)
        .bind(m.to.member().map(|m| m.0.to_string()))
        .bind(m.channel.as_str())
        .bind(whatsapp)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn mail(&mut self, mail: Uuid) -> Result<Option<MailRow>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {MAIL_COLUMNS} FROM email_outbox m WHERE m.id = $1"
        )))
        .bind(mail.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        .as_ref()
        .map(mail_row)
        .transpose()
    }

    async fn mail_place(&mut self, mail: Uuid) -> Result<Option<MailPlace>, StoreError> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {MAIL_COLUMNS}, m.address_hash, m.in_doubt, m.undelivered,
                    CASE WHEN m.channel='sms' AND m.contact_version<>r.link_version THEN NULL
                         WHEN m.channel='sms' THEN COALESCE(r.primary_number, r.additional_phone::jsonb ->> 'e164')
                         WHEN r.primary_number IS NOT NULL AND m.kind<>'reminder' THEN NULL
                         WHEN m.member_id IS NOT NULL THEN gm.details ->> 'email'
                         WHEN m.kind = 'completed' THEN r.email
                         ELSE COALESCE(r.host_email, r.email) END AS email,
                    e.account_id AS at_account,
                    e.id AS at_envelope
             FROM email_outbox m
             LEFT JOIN recipient r ON r.recipient_id_guid = m.recipient_guid
             LEFT JOIN signing_group_member gm ON gm.id=m.member_id AND gm.group_id=r.signing_group_id
             JOIN envelope e ON e.id = COALESCE(m.envelope_id, r.envelope_id) AND e.kind = 'envelope'
             WHERE m.id = $1"
        )))
        .bind(mail.to_string())
        .fetch_optional(&mut *self.tx)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let mail = mail_row(&row)?;
        let same_address = match mail.to {
            MailTarget::Sender(_) => true,
            MailTarget::Recipient(guid) | MailTarget::Member(guid, _) => {
                let email: Option<String> = row.try_get("email")?;
                let stored: Option<Vec<u8>> = row.try_get("address_hash")?;
                email.is_some_and(|email| {
                    stored.as_deref()
                        == Some(&address_hash(&guid.to_string(), mail.channel.as_str(), &email)[..])
                })
            }
        };
        Ok(Some(MailPlace {
            mail,
            account: id(&row.try_get::<String, _>("at_account")?)?,
            envelope: id(&row.try_get::<String, _>("at_envelope")?)?,
            same_address,
            in_doubt: row.try_get::<i32, _>("in_doubt")? > 0,
            undelivered: row.try_get("undelivered")?,
        }))
    }

    async fn begin_mail(&mut self, mail: Uuid) -> Result<bool, StoreError> {
        let done = sqlx::query(
            "UPDATE email_outbox SET in_doubt = in_doubt + 1 WHERE id = $1 AND status = $2",
        )
        .bind(mail.to_string())
        .bind(MailStatus::Queued.as_str())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn text_undelivered(&mut self, mail: Uuid) -> Result<bool, StoreError> {
        let done = sqlx::query(
            "UPDATE email_outbox SET undelivered = TRUE
             WHERE id = $1 AND channel = 'sms' AND undelivered = FALSE
               AND (status = 'sent' OR in_doubt > 0)",
        )
        .bind(mail.to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn refuse_mail(&mut self, mail: Uuid) -> Result<bool, StoreError> {
        let done = sqlx::query(
            "UPDATE email_outbox SET in_doubt = in_doubt - 1 WHERE id = $1 AND in_doubt > 0",
        )
        .bind(mail.to_string())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn finish_mail(&mut self, mail: Uuid, status: MailStatus) -> Result<bool, StoreError> {
        let done = sqlx::query(
            "UPDATE email_outbox SET status = $2
             WHERE id = $1 AND (status = $3 OR ($2 = $4 AND status <> $4 AND generation IS NULL))",
        )
        .bind(mail.to_string())
        .bind(status.as_str())
        .bind(MailStatus::Queued.as_str())
        .bind(MailStatus::Sent.as_str())
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    async fn drop_doubtful_mails(
        &mut self,
        guid: RecipientIdGuid,
    ) -> Result<Vec<MailRow>, StoreError> {
        sqlx::query(
            "UPDATE email_outbox SET status = $3
             WHERE recipient_guid = $1 AND status = $2 AND (in_doubt > 0 OR generation IS NOT NULL)
             RETURNING id, channel, recipient_guid, member_id, envelope_id, kind, status, generation, occurrence, address_version, carries_warning, whatsapp",
        )
        .bind(guid.to_string())
        .bind(MailStatus::Queued.as_str())
        .bind(MailStatus::Dropped.as_str())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(mail_row)
        .collect()
    }

    async fn drop_invitations(&mut self, guid: RecipientIdGuid) -> Result<u64, StoreError> {
        let done = sqlx::query(
            "UPDATE email_outbox SET status = $3
             WHERE recipient_guid = $1 AND status = $2 AND kind = $4 AND in_doubt = 0",
        )
        .bind(guid.to_string())
        .bind(MailStatus::Queued.as_str())
        .bind(MailStatus::Dropped.as_str())
        .bind(mail_kind(MailKind::Invitation))
        .execute(&mut *self.tx)
        .await?;
        Ok(done.rows_affected())
    }

    async fn mails_of_failed_jobs(&mut self) -> Result<Vec<MailRow>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {MAIL_COLUMNS}
             FROM job j JOIN email_outbox m ON m.id = j.payload ->> 'mail'
             WHERE j.kind = $1 AND j.status = 'failed' AND m.status = $2
             ORDER BY m.id"
        )))
        .bind(DELIVER_MAIL_KIND)
        .bind(MailStatus::Queued.as_str())
        .fetch_all(&mut *self.tx)
        .await?
        .iter()
        .map(mail_row)
        .collect()
    }

    async fn invited_recipients(
        &mut self,
        account: AccountId,
        envelope: EnvelopeId,
    ) -> Result<HashSet<(RecipientIdGuid, Option<crate::MemberId>)>, StoreError> {
        let rows = sqlx::query(
            "SELECT r.recipient_id_guid, m.member_id, m.channel, CASE
                         WHEN m.channel='sms' THEN COALESCE(r.primary_number, r.additional_phone::jsonb ->> 'e164')
                         WHEN r.primary_number IS NOT NULL AND m.kind<>'reminder' THEN NULL
                         WHEN m.member_id IS NOT NULL THEN gm.details ->> 'email'
                         ELSE COALESCE(r.host_email, r.email) END AS email, m.address_hash
             FROM email_outbox m
             JOIN recipient r ON r.recipient_id_guid = m.recipient_guid
             LEFT JOIN signing_group_member gm ON gm.id=m.member_id AND gm.group_id=r.signing_group_id
             JOIN envelope e ON e.id = r.envelope_id AND e.kind = 'envelope'
             WHERE e.account_id = $1 AND e.id = $2 AND m.kind IN ($3,'reminder','warning')
               AND (m.status = $4 OR m.in_doubt > 0)",
        )
        .bind(account.to_string())
        .bind(envelope.to_string())
        .bind(mail_kind(MailKind::Invitation))
        .bind(MailStatus::Sent.as_str())
        .fetch_all(&mut *self.tx)
        .await?;
        let mut invited = HashSet::new();
        for row in rows {
            let guid: String = row.try_get("recipient_id_guid")?;
            let Some(email) = row.try_get::<Option<String>, _>("email")? else {
                continue;
            };
            let channel: String = row.try_get("channel")?;
            if hash32(row.try_get("address_hash")?)? == address_hash(&guid, &channel, &email) {
                let member = row
                    .try_get::<Option<String>, _>("member_id")?
                    .as_deref()
                    .map(id)
                    .transpose()?
                    .map(crate::MemberId);
                invited.insert((id(&guid)?, member));
            }
        }
        Ok(invited)
    }

    async fn delete_expired_signing(&mut self, now: OffsetDateTime) -> Result<u64, StoreError> {
        let mut deleted = 0;
        deleted += sqlx::query(
            "DELETE FROM signing_link WHERE token_hash IN (
                SELECT token_hash FROM signing_link WHERE expires_at <= $1
                FOR UPDATE SKIP LOCKED)",
        )
        .bind(now)
        .execute(&mut *self.tx)
        .await?
        .rows_affected();
        let ended = now - ENDED_SESSION_KEPT;
        deleted += sqlx::query(
            "DELETE FROM signing_session WHERE id IN (
                SELECT id FROM signing_session s
                WHERE (ended_at <= $1 OR created_at <= $2)
                  AND NOT EXISTS (SELECT 1 FROM phone_send p WHERE p.session_id = s.id)
                  AND NOT EXISTS (SELECT 1 FROM code_attempt a WHERE a.session_id = s.id)
                FOR UPDATE SKIP LOCKED)",
        )
        .bind(ended)
        .bind(ended - SIGNING_SESSION_MAX)
        .execute(&mut *self.tx)
        .await?
        .rows_affected();
        deleted += sqlx::query(
            "DELETE FROM recipient_view WHERE token_hash IN (
                SELECT token_hash FROM recipient_view v
                WHERE expires_at <= $1
                  AND NOT EXISTS (SELECT 1 FROM signing_session s
                                  JOIN (SELECT session_id FROM code_attempt UNION ALL SELECT session_id FROM phone_send) a ON a.session_id = s.id
                                  WHERE s.view_hash = v.token_hash)
                FOR UPDATE SKIP LOCKED)",
        )
        .bind(now - EXPIRED_VIEW_KEPT)
        .execute(&mut *self.tx)
        .await?
        .rows_affected();
        Ok(deleted)
    }
}

crate::signing::group_hold!(PgTx, " FOR SHARE", std::convert::identity);

use crate::{PhoneCode, PhoneLimits, PhoneTx};

#[async_trait]
impl PhoneTx for PgTx {
    async fn phone_place(
        &mut self,
        session: Uuid,
    ) -> Result<Option<(RecipientAt, [u8; 32])>, StoreError> {
        sqlx::query(sqlx::AssertSqlSafe(format!("SELECT {AT_COLUMNS}, s.secret_hash FROM signing_session s
 JOIN recipient r ON r.recipient_id_guid=s.recipient_guid JOIN envelope e ON e.id=r.envelope_id WHERE s.id=$1")))
 .bind(session.to_string()).fetch_optional(&mut *self.tx).await?.as_ref().map(|r|Ok((at_row(r)?,hash32(r.try_get("secret_hash")?)?))).transpose()
    }
    async fn phone_limits(&mut self, at: &RecipientAt) -> Result<PhoneLimits, StoreError> {
        let r=sqlx::query("SELECT phone_failures,phone_locked_until,phone_requests FROM recipient WHERE recipient_id_guid=$1 AND auth_version=$2")
 .bind(at.guid.to_string()).bind(i64::from(at.auth_version)).fetch_one(&mut *self.tx).await?;
        Ok(PhoneLimits {
            failures: r.try_get("phone_failures")?,
            locked_until: r.try_get("phone_locked_until")?,
            requests: crate::time_text::json(r.try_get("phone_requests")?)?,
        })
    }
    async fn save_phone_limits(
        &mut self,
        at: &RecipientAt,
        limits: &PhoneLimits,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE recipient SET phone_failures=$2,phone_locked_until=$3,phone_requests=$4 WHERE recipient_id_guid=$1")
 .bind(at.guid.to_string()).bind(limits.failures).bind(limits.locked_until).bind(crate::time_text::to_json(&limits.requests)).execute(&mut *self.tx).await?;
        Ok(())
    }
    async fn phone_code(&mut self, session: Uuid) -> Result<Option<PhoneCode>, StoreError> {
        sqlx::query("SELECT * FROM phone_code WHERE session_id=$1")
            .bind(session.to_string())
            .fetch_optional(&mut *self.tx)
            .await?
            .map(|r| {
                Ok(PhoneCode {
                    guid: crate::time_text::id(r.try_get("recipient_guid")?)?,
                    version: u32_from_db(r.try_get("auth_version")?)?,
                    number: r.try_get("number")?,
                    way: r.try_get("channel")?,
                    status: r.try_get("status")?,
                    encrypted: r
                        .try_get::<Option<&str>, _>("encrypted_code")?
                        .map(crate::time_text::json)
                        .transpose()?,
                    expires: r.try_get("expires_at")?,
                    job: crate::time_text::id(r.try_get("job_id")?)?,
                    download: r
                        .try_get::<Option<Vec<u8>>, _>("download_hash")?
                        .map(hash32)
                        .transpose()?,
                })
            })
            .transpose()
    }
    async fn save_phone_code(&mut self, session: Uuid, code: &PhoneCode) -> Result<(), StoreError> {
        self.forget_phone_code(session).await?;
        sqlx::query("INSERT INTO phone_code(session_id,recipient_guid,auth_version,number,channel,encrypted_code,expires_at,job_id,status,download_hash)
 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)").bind(session.to_string()).bind(code.guid.to_string()).bind(i64::from(code.version)).bind(&code.number).bind(&code.way)
 .bind(code.encrypted.as_ref().map(crate::time_text::to_json)).bind(code.expires).bind(code.job.to_string()).bind(&code.status).bind(code.download.map(|h|h.to_vec())).execute(&mut *self.tx).await?;
        Ok(())
    }
    async fn forget_phone_code(&mut self, session: Uuid) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM phone_code WHERE session_id=$1")
            .bind(session.to_string())
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }
    async fn forget_phone_codes(&mut self, at: &RecipientAt) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM phone_code WHERE recipient_guid=$1")
            .bind(at.guid.to_string())
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }
    async fn prove_phone(
        &mut self,
        session: Uuid,
        now: OffsetDateTime,
        proof: &str,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE signing_session SET phone_proved_at=$2,phone_proof=$3 WHERE id=$1")
            .bind(session.to_string())
            .bind(now)
            .bind(proof)
            .execute(&mut *self.tx)
            .await?;
        Ok(())
    }
    async fn keep_phone_proof(
        &mut self,
        session: Uuid,
        at: &RecipientAt,
        download: Option<[u8; 32]>,
        finish: bool,
    ) -> Result<(), StoreError> {
        if let Some(hash) = download {
            sqlx::query("UPDATE download_session SET phone_proved_at=(SELECT phone_proved_at FROM signing_session WHERE id=$2) WHERE hash=$1 AND recipient_id_guid=$3").bind(hash.as_slice()).bind(session.to_string()).bind(at.guid.to_string()).execute(&mut *self.tx).await?;
        }
        if finish {
            sqlx::query(
                r#"UPDATE recipient SET final_proof = (
                    SELECT CASE WHEN s.access_ok AND recipient.access_code_hash IS NOT NULL
                            THEN (COALESCE(s.phone_proof, '{}')::jsonb || '{"accessCode":true}'::jsonb)::text
                            ELSE s.phone_proof END
                    FROM signing_session s WHERE s.id=$2 AND s.recipient_guid=$1)
                   WHERE recipient_id_guid=$1 AND final_proof IS NULL"#,
            )
            .bind(at.guid.to_string())
            .bind(session.to_string())
            .execute(&mut *self.tx)
            .await?;
        }
        Ok(())
    }
    async fn download_proved(&mut self, hash: &[u8; 32]) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT phone_proved_at IS NOT NULL FROM download_session WHERE hash=$1",
        )
        .bind(hash.as_slice())
        .fetch_optional(&mut *self.tx)
        .await?
        .unwrap_or(false))
    }
    async fn authentication_result(
        &mut self,
        at: &RecipientAt,
        phone: bool,
        result: &str,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE recipient SET phone_result=CASE WHEN $3 THEN $2 ELSE phone_result END,
 access_result=CASE WHEN $3 THEN access_result ELSE $2 END WHERE recipient_id_guid=$1 AND auth_version=$4")
 .bind(at.guid.to_string()).bind(result).bind(phone).bind(i64::from(at.auth_version)).execute(&mut *self.tx).await?;
        Ok(())
    }
}
