//! Account quotas and sign-up. Calendar days and months are UTC.
use crate::{RightsLock, StoreError};
use signxline_core::{AccountId, EnvelopeId, UserId};
use std::collections::BTreeMap;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SendLimits {
    pub envelopes_per_month: Option<u32>,
    pub recipients_per_day: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendReservation {
    Counted,
    AlreadyCounted,
    EnvelopesPerMonth,
    RecipientsPerDay,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountUsage {
    pub month_envelopes: i64,
    pub day_recipients: i64,
    pub month_recipients: i64,
    pub total_envelopes: i64,
    pub total_recipients: i64,
    pub users: i64,
    pub stored_bytes: i64,
}

#[derive(Default)]
pub struct AccountMetrics {
    pub envelopes: i64,
    pub recipients: i64,
    pub users: i64,
    pub storage: i64,
    pub level: Option<String>,
    pub limits: BTreeMap<String, Option<u32>>,
}

/// What the operator's list shows of an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostedAccount {
    pub id: AccountId,
    pub name: String,
    pub suspended: Option<SuspensionLevel>,
    /// In the month of the query.
    pub envelopes: i64,
    /// Active and invited.
    pub users: i64,
}

#[derive(Clone, Debug)]
pub struct AccountSearch {
    /// Part of the name, or a whole ID.
    pub text: Option<String>,
    pub suspended: bool,
    /// The month that holds it.
    pub day: Date,
    pub offset: i64,
    pub limit: i64,
}

/// A window of API calls that a process takes calls from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallWindow {
    pub seconds: u32,
    /// Unix seconds at which this process's clock ends the window.
    pub end: i64,
    pub limit: u32,
    /// Calls taken earlier in this same window that the process gives back.
    pub returned: u32,
}

/// The window as the database counts it, after the take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallCount {
    pub end: i64,
    pub taken: i64,
    /// The window had no room for the take.
    pub full: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuspensionLevel {
    Sending,
    All,
}

impl SuspensionLevel {
    pub(crate) fn read(level: &str) -> Result<Self, StoreError> {
        match level {
            "sending" => Ok(Self::Sending),
            "all" => Ok(Self::All),
            _ => Err(StoreError::Db("invalid suspension level".into())),
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sending => "sending",
            Self::All => "all",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suspension {
    pub level: SuspensionLevel,
    pub reason: String,
    pub since: OffsetDateTime,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SignupProvider {
    pub issuer: String,
    pub subject: String,
    pub binding: [u8; 32],
    pub expires_at: OffsetDateTime,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Signup {
    pub id: Uuid,
    pub email: String,
    pub token_hash: [u8; 32],
    pub created_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
    pub used_at: Option<OffsetDateTime>,
    pub provider: Option<SignupProvider>,
}

pub(crate) fn month(day: Date) -> String {
    format!("{:04}-{:02}", day.year(), u8::from(day.month()))
}

#[async_trait::async_trait]
pub trait HostedTx: Send {
    async fn account_metrics(&mut self) -> Result<BTreeMap<AccountId, AccountMetrics>, StoreError>;
    async fn hosted_accounts(&mut self) -> Result<Vec<AccountId>, StoreError> {
        Err(StoreError::Db("Account listing unavailable".into()))
    }
    /// The accounts by name, and how many match.
    async fn search_accounts(
        &mut self,
        query: &AccountSearch,
    ) -> Result<(Vec<HostedAccount>, i64), StoreError>;
    /// Who may open the operator's page, and since when.
    async fn operators(&mut self) -> Result<Vec<(UserId, OffsetDateTime)>, StoreError>;
    async fn is_operator(&mut self, user: UserId) -> Result<bool, StoreError>;
    /// `None` removes the user. False if nothing changed.
    async fn set_operator(
        &mut self,
        user: UserId,
        since: Option<OffsetDateTime>,
    ) -> Result<bool, StoreError>;
    /// Missing fields inherit the default. A null value means unlimited.
    async fn account_limits(
        &mut self,
        account: AccountId,
    ) -> Result<BTreeMap<String, Option<u32>>, StoreError>;
    /// No first dispatch is allowed at either suspension level.
    async fn dispatch_limits(
        &mut self,
        account: AccountId,
    ) -> Result<Option<BTreeMap<String, Option<u32>>>, StoreError> {
        if self.suspension(account).await?.is_some() {
            return Ok(None);
        }
        self.account_limits(account).await.map(Some)
    }
    /// None restores the default. Some(None) removes the limit.
    async fn set_quota(
        &mut self,
        lock: &RightsLock,
        field: &str,
        value: Option<Option<u32>>,
    ) -> Result<(), StoreError>;
    /// Bulk preflight needs only this month's envelopes and today's recipients.
    async fn send_usage(
        &mut self,
        account: AccountId,
        day: Date,
    ) -> Result<(i64, i64), StoreError> {
        let usage = self.usage(account, day).await?;
        Ok((usage.month_envelopes, usage.day_recipients))
    }
    /// Call under the rights and envelope locks with defaults already applied.
    async fn reserve_send(
        &mut self,
        account: AccountId,
        envelope: EnvelopeId,
        recipients: u32,
        limits: SendLimits,
        now: OffsetDateTime,
    ) -> Result<SendReservation, StoreError>;
    /// Recipients added by a correction count even over the limit.
    async fn add_recipients(
        &mut self,
        account: AccountId,
        recipients: u32,
        now: OffsetDateTime,
    ) -> Result<(), StoreError>;
    async fn stored_bytes(&mut self, account: AccountId) -> Result<i64, StoreError>;
    /// An invitation takes a seat until closed or accepted, even after expiry.
    async fn users_in_use(&mut self, account: AccountId) -> Result<i64, StoreError>;
    async fn usage(&mut self, account: AccountId, day: Date) -> Result<AccountUsage, StoreError>;
    async fn suspension(&mut self, account: AccountId) -> Result<Option<Suspension>, StoreError>;
    async fn set_suspension(
        &mut self,
        lock: &RightsLock,
        value: Option<&Suspension>,
    ) -> Result<(), StoreError>;
    /// Replace the pending link and discard any identity bound to it.
    async fn insert_signup(&mut self, row: &Signup) -> Result<(), StoreError>;
    /// Used and expired links are visible until cleanup.
    async fn signup(&mut self, token_hash: [u8; 32]) -> Result<Option<Signup>, StoreError>;
    /// Locks the row until the transaction ends.
    async fn signup_by_id(&mut self, id: Uuid) -> Result<Option<Signup>, StoreError>;
    async fn set_signup_provider(
        &mut self,
        id: Uuid,
        provider: &SignupProvider,
        now: OffsetDateTime,
    ) -> Result<bool, StoreError>;
    async fn use_signup(&mut self, id: Uuid, now: OffsetDateTime) -> Result<bool, StoreError>;
    /// Use a keyed address hash or an empty key for a server count.
    async fn raise_day(
        &mut self,
        day: Date,
        kind: &str,
        key: &[u8],
        limit: u32,
    ) -> Result<bool, StoreError>;
    async fn cleanup_signups(&mut self, now: OffsetDateTime) -> Result<(), StoreError>;
    /// Takes up to `want` calls that fit in every window and returns how many,
    /// with each window's count in the order given. A take that gets nothing
    /// still counts one call in each window with room: a refused call is a call. Pass the windows in the
    /// same order everywhere: each row is locked in turn.
    async fn take_calls(
        &mut self,
        account: AccountId,
        windows: &[CallWindow],
        want: u32,
    ) -> Result<(u32, Vec<CallCount>), StoreError>;
}

macro_rules! hosted_tx {
    ($tx:ty, $row:ty, $stamp:path, $read:expr, $lock:literal) => {
        const _: () = {
            use crate::RightsLock;
            use crate::hosted::*;
            use std::collections::BTreeMap;
            use time::{Date, UtcOffset};
            fn signup_row(r: $row) -> Result<Signup, StoreError> {
                let provider = if let Some(issuer) = r.try_get("issuer")? {
                    Some(SignupProvider {
                        issuer,
                        subject: r.try_get("subject")?,
                        binding: hash32(r.try_get("binding")?)?,
                        expires_at: ($read)(r.try_get("provider_expires_at")?)?,
                    })
                } else {
                    None
                };
                Ok(Signup {
                    id: crate::time_text::id(r.try_get("id")?)?,
                    email: r.try_get("email")?,
                    token_hash: hash32(r.try_get("token_hash")?)?,
                    created_at: ($read)(r.try_get("created_at")?)?,
                    expires_at: ($read)(r.try_get("expires_at")?)?,
                    used_at: r
                        .try_get::<Option<_>, _>("used_at")?
                        .map($read)
                        .transpose()?,
                    provider,
                })
            }

            impl $tx {
                async fn lock_month(&mut self, a: &str, m: &str) -> Result<i64, StoreError> {
                    sqlx::query(
                        "INSERT INTO account_month(account_id,month) VALUES ($1,$2)
                                 ON CONFLICT(account_id,month) DO NOTHING",
                    )
                    .bind(a)
                    .bind(m)
                    .execute(&mut *self.tx)
                    .await?;
                    Ok(sqlx::query_scalar(concat!(
                        "SELECT envelopes FROM account_month WHERE account_id=$1 AND month=$2",
                        $lock
                    ))
                    .bind(a)
                    .bind(m)
                    .fetch_one(&mut *self.tx)
                    .await?)
                }

                async fn add_day(&mut self, a: &str, day: Date, n: u32) -> Result<(), StoreError> {
                    sqlx::query("INSERT INTO account_day(account_id,day,recipients) VALUES ($1,$2,$3)
                           ON CONFLICT(account_id,day) DO UPDATE SET recipients=account_day.recipients+excluded.recipients")
                        .bind(a).bind(day.to_string()).bind(i64::from(n)).execute(&mut *self.tx).await?;
                    Ok(())
                }
            }

            #[async_trait::async_trait]
            impl HostedTx for $tx {
                async fn account_metrics(&mut self) -> Result<BTreeMap<AccountId, AccountMetrics>, StoreError> {
                    let rows = sqlx::query("SELECT a.id, s.level,
                        CAST(coalesce(m.n,0) AS BIGINT) AS envelopes,
                        CAST(coalesce(d.n,0) AS BIGINT) AS recipients,
                        coalesce(u.n,0)+coalesce(i.n,0) AS users,
                        CAST(coalesce(b.n,0) AS BIGINT) AS storage
                        FROM account a
                        LEFT JOIN account_suspension s ON s.account_id=a.id
                        LEFT JOIN (SELECT account_id,sum(envelopes) n FROM account_month GROUP BY account_id) m ON m.account_id=a.id
                        LEFT JOIN (SELECT account_id,sum(recipients) n FROM account_day GROUP BY account_id) d ON d.account_id=a.id
                        LEFT JOIN (SELECT account_id,count(*) n FROM membership WHERE status='active' GROUP BY account_id) u ON u.account_id=a.id
                        LEFT JOIN (SELECT account_id,count(*) n FROM invitation WHERE user_id IS NULL AND closed_at IS NULL GROUP BY account_id) i ON i.account_id=a.id
                        LEFT JOIN (SELECT account_id,sum(size) n FROM blob GROUP BY account_id) b ON b.account_id=a.id")
                        .fetch_all(&mut *self.tx).await?;
                    let mut accounts = BTreeMap::new();
                    for r in rows {
                        accounts.insert(crate::time_text::id(r.try_get("id")?)?, AccountMetrics {
                            envelopes:r.try_get("envelopes")?, recipients:r.try_get("recipients")?,
                            users:r.try_get("users")?, storage:r.try_get("storage")?,
                            level:r.try_get("level")?, limits:BTreeMap::new(),
                        });
                    }
                    let limits: Vec<(String,String,Option<i64>)> = sqlx::query_as(
                        "SELECT account_id,field,value FROM account_quota").fetch_all(&mut *self.tx).await?;
                    for (id,field,value) in limits {
                        let id: AccountId = crate::time_text::id(&id)?;
                        if let Some(account) = accounts.get_mut(&id) {
                            account.limits.insert(field,value.map(u32_from_db).transpose()?);
                        }
                    }
                    Ok(accounts)
                }

                async fn hosted_accounts(&mut self) -> Result<Vec<AccountId>, StoreError> {
                    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM account ORDER BY id")
                        .fetch_all(&mut *self.tx)
                        .await?;
                    ids.iter().map(|s| crate::time_text::id(s)).collect()
                }

                async fn search_accounts(
                    &mut self,
                    query: &AccountSearch,
                ) -> Result<(Vec<HostedAccount>, i64), StoreError> {
                    let text = query.text.as_ref().map(|t| t.to_lowercase());
                    let contains = crate::directory::Dialect($lock.is_empty()).contains("a.name", "$1");
                    let matches = format!(
                        "FROM account a LEFT JOIN account_suspension s ON s.account_id=a.id
                         WHERE (CAST($1 AS TEXT) IS NULL OR a.id=$1 OR {contains})
                         AND (NOT $2 OR s.level IS NOT NULL)"
                    );
                    // One statement, so that the total fits the page. The counts
                    // are made for the rows of the page only.
                    let sql = format!(
                        "SELECT t.total,p.*,
                         coalesce((SELECT envelopes FROM account_month m
                            WHERE m.account_id=p.id AND m.month=$3),0) AS envelopes,
                         (SELECT count(*) FROM membership u WHERE u.account_id=p.id AND u.status='active') +
                         (SELECT count(*) FROM invitation i
                            WHERE i.account_id=p.id AND i.user_id IS NULL AND i.closed_at IS NULL) AS users
                         FROM (SELECT count(*) AS total {matches}) t
                         LEFT JOIN (SELECT a.id,a.name,s.level {matches}
                            ORDER BY lower(a.name),a.id LIMIT $4 OFFSET $5) p ON true
                         ORDER BY lower(p.name),p.id"
                    );
                    let found = sqlx::query(sqlx::AssertSqlSafe(sql))
                        .bind(&text)
                        .bind(query.suspended)
                        .bind(month(query.day))
                        .bind(query.limit)
                        .bind(query.offset)
                        .fetch_all(&mut *self.tx)
                        .await?;
                    let mut total = 0;
                    let mut rows = vec![];
                    for r in found {
                        total = r.try_get("total")?;
                        // A page past the end has the total alone.
                        let Some(id) = r.try_get::<Option<&str>, _>("id")? else {
                            continue;
                        };
                        let level: Option<&str> = r.try_get("level")?;
                        rows.push(HostedAccount {
                            id: crate::time_text::id(id)?,
                            name: r.try_get("name")?,
                            suspended: level.map(SuspensionLevel::read).transpose()?,
                            envelopes: r.try_get("envelopes")?,
                            users: r.try_get("users")?,
                        });
                    }
                    Ok((rows, total))
                }

                async fn operators(&mut self) -> Result<Vec<(UserId, OffsetDateTime)>, StoreError> {
                    sqlx::query("SELECT user_id,added_at FROM operator ORDER BY added_at,user_id")
                        .fetch_all(&mut *self.tx)
                        .await?
                        .into_iter()
                        .map(|r| {
                            let id = crate::time_text::id(r.try_get("user_id")?)?;
                            Ok((id, ($read)(r.try_get("added_at")?)?))
                        })
                        .collect()
                }

                async fn is_operator(&mut self, user: UserId) -> Result<bool, StoreError> {
                    Ok(
                        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM operator WHERE user_id=$1)")
                            .bind(user.to_string())
                            .fetch_one(&mut *self.tx)
                            .await?,
                    )
                }

                async fn set_operator(
                    &mut self,
                    user: UserId,
                    since: Option<OffsetDateTime>,
                ) -> Result<bool, StoreError> {
                    let done = match since {
                        Some(at) => {
                            sqlx::query("INSERT INTO operator(user_id,added_at) VALUES ($1,$2)
                                ON CONFLICT(user_id) DO NOTHING")
                                .bind(user.to_string())
                                .bind($stamp(at))
                                .execute(&mut *self.tx)
                                .await?
                        }
                        None => {
                            sqlx::query("DELETE FROM operator WHERE user_id=$1")
                                .bind(user.to_string())
                                .execute(&mut *self.tx)
                                .await?
                        }
                    };
                    Ok(done.rows_affected() == 1)
                }

                async fn send_usage(&mut self, account: AccountId, day: Date) -> Result<(i64, i64), StoreError> {
                    Ok(sqlx::query_as(
                        "SELECT coalesce((SELECT envelopes FROM account_month
                            WHERE account_id=$1 AND month=$2),0),
                            coalesce((SELECT recipients FROM account_day
                            WHERE account_id=$1 AND day=$3),0)",
                    )
                    .bind(account.to_string())
                    .bind(month(day))
                    .bind(day.to_string())
                    .fetch_one(&mut *self.tx)
                    .await?)
                }

                async fn account_limits(
                    &mut self,
                    account: AccountId,
                ) -> Result<BTreeMap<String, Option<u32>>, StoreError> {
                    let rows: Vec<(String, Option<i64>)> =
                        sqlx::query_as("SELECT field,value FROM account_quota WHERE account_id=$1")
                            .bind(account.to_string())
                            .fetch_all(&mut *self.tx)
                            .await?;
                    rows.into_iter()
                        .map(|(k, v)| Ok((k, v.map(u32_from_db).transpose()?)))
                        .collect()
                }

                async fn dispatch_limits(
                    &mut self,
                    account: AccountId,
                ) -> Result<Option<BTreeMap<String, Option<u32>>>, StoreError> {
                    // Only a suspension has no field name.
                    let rows: Vec<(Option<String>, Option<i64>)> = sqlx::query_as(
                        "SELECT field,value FROM account_quota WHERE account_id=$1
                         UNION ALL SELECT NULL,NULL FROM account_suspension WHERE account_id=$1",
                    )
                    .bind(account.to_string())
                    .fetch_all(&mut *self.tx)
                    .await?;
                    let mut limits = BTreeMap::new();
                    for (field, value) in rows {
                        let Some(field) = field else { return Ok(None) };
                        limits.insert(field, value.map(u32_from_db).transpose()?);
                    }
                    Ok(Some(limits))
                }

                async fn set_quota(
                    &mut self,
                    lock: &RightsLock,
                    field: &str,
                    value: Option<Option<u32>>,
                ) -> Result<(), StoreError> {
                    self.locks.check_change(lock)?;
                    let a = lock.account().to_string();
                    if let Some(v) = value {
                        sqlx::query(
                            "INSERT INTO account_quota(account_id,field,value) VALUES ($1,$2,$3)
                              ON CONFLICT(account_id,field) DO UPDATE SET value=excluded.value",
                        )
                        .bind(a)
                        .bind(field)
                        .bind(v.map(i64::from))
                        .execute(&mut *self.tx)
                        .await?;
                    } else {
                        sqlx::query("DELETE FROM account_quota WHERE account_id=$1 AND field=$2")
                            .bind(a)
                            .bind(field)
                            .execute(&mut *self.tx)
                            .await?;
                    }
                    Ok(())
                }

                async fn reserve_send(
                    &mut self,
                    account: AccountId,
                    envelope: EnvelopeId,
                    recipients: u32,
                    limits: SendLimits,
                    now: OffsetDateTime,
                ) -> Result<SendReservation, StoreError> {
                    let a = account.to_string();
                    let id = envelope.to_string();
                    let counted: bool = sqlx::query_scalar(concat!(
                        "SELECT counted_at IS NOT NULL FROM envelope
                        WHERE account_id=$1 AND id=$2 AND kind='envelope'",
                        $lock
                    ))
                    .bind(&a)
                    .bind(&id)
                    .fetch_optional(&mut *self.tx)
                    .await?
                    .ok_or(StoreError::NotFound)?;
                    if counted {
                        return Ok(SendReservation::AlreadyCounted);
                    }
                    let day = now.to_offset(UtcOffset::UTC).date();
                    let m = month(day);
                    let sent = self.lock_month(&a, &m).await?;
                    let today: i64 = sqlx::query_scalar(
                        "SELECT recipients FROM account_day WHERE account_id=$1 AND day=$2",
                    )
                    .bind(&a)
                    .bind(day.to_string())
                    .fetch_optional(&mut *self.tx)
                    .await?
                    .unwrap_or(0);
                    if limits
                        .envelopes_per_month
                        .is_some_and(|n| sent >= i64::from(n))
                    {
                        return Ok(SendReservation::EnvelopesPerMonth);
                    }
                    if limits
                        .recipients_per_day
                        .is_some_and(|n| today > i64::from(n) - i64::from(recipients))
                    {
                        return Ok(SendReservation::RecipientsPerDay);
                    }
                    sqlx::query(
                        "UPDATE account_month SET envelopes=envelopes+1 WHERE account_id=$1 AND month=$2",
                    )
                    .bind(&a)
                    .bind(m)
                    .execute(&mut *self.tx)
                    .await?;
                    self.add_day(&a, day, recipients).await?;
                    sqlx::query("UPDATE envelope SET counted_at=$3 WHERE account_id=$1 AND id=$2")
                        .bind(a)
                        .bind(id)
                        .bind($stamp(now))
                        .execute(&mut *self.tx)
                        .await?;
                    Ok(SendReservation::Counted)
                }

                async fn add_recipients(
                    &mut self,
                    account: AccountId,
                    recipients: u32,
                    now: OffsetDateTime,
                ) -> Result<(), StoreError> {
                    let a = account.to_string();
                    let day = now.to_offset(UtcOffset::UTC).date();
                    self.lock_month(&a, &month(day)).await?;
                    self.add_day(&a, day, recipients).await
                }

                async fn stored_bytes(&mut self, account: AccountId) -> Result<i64, StoreError> {
                    Ok(sqlx::query_scalar(
                        "SELECT CAST(coalesce(sum(size),0) AS BIGINT) FROM blob WHERE account_id=$1",
                    )
                    .bind(account.to_string())
                    .fetch_one(&mut *self.tx)
                    .await?)
                }

                async fn users_in_use(&mut self, account: AccountId) -> Result<i64, StoreError> {
                    Ok(sqlx::query_scalar("SELECT
                        (SELECT count(*) FROM membership WHERE account_id=$1 AND status='active') +
                        (SELECT count(*) FROM invitation WHERE account_id=$1 AND user_id IS NULL AND closed_at IS NULL)")
                        .bind(account.to_string()).fetch_one(&mut *self.tx).await?)
                }

                async fn usage(
                    &mut self,
                    account: AccountId,
                    day: Date,
                ) -> Result<AccountUsage, StoreError> {
                    let a = account.to_string();
                    let m = month(day);
                    let (total_envelopes,month_envelopes)=sqlx::query_as("SELECT CAST(coalesce(sum(envelopes),0) AS BIGINT),
                        coalesce(max(CASE WHEN month=$2 THEN envelopes END),0) FROM account_month WHERE account_id=$1")
                        .bind(&a).bind(&m).fetch_one(&mut *self.tx).await?;
                    let (total_recipients,month_recipients,day_recipients)=sqlx::query_as("SELECT CAST(coalesce(sum(recipients),0) AS BIGINT),
                        CAST(coalesce(sum(CASE WHEN substr(day,1,7)=$2 THEN recipients END),0) AS BIGINT),
                        coalesce(max(CASE WHEN day=$3 THEN recipients END),0) FROM account_day WHERE account_id=$1")
                        .bind(a).bind(m).bind(day.to_string()).fetch_one(&mut *self.tx).await?;
                    Ok(AccountUsage {
                        month_envelopes,
                        day_recipients,
                        month_recipients,
                        total_envelopes,
                        total_recipients,
                        users: self.users_in_use(account).await?,
                        stored_bytes: self.stored_bytes(account).await?,
                    })
                }

                async fn suspension(
                    &mut self,
                    account: AccountId,
                ) -> Result<Option<Suspension>, StoreError> {
                    sqlx::query("SELECT level,reason,since FROM account_suspension WHERE account_id=$1")
                        .bind(account.to_string())
                        .fetch_optional(&mut *self.tx)
                        .await?
                        .map(|r| {
                            let level = SuspensionLevel::read(r.try_get("level")?)?;
                            Ok(Suspension {
                                level,
                                reason: r.try_get("reason")?,
                                since: ($read)(r.try_get("since")?)?,
                            })
                        })
                        .transpose()
                }

                async fn set_suspension(
                    &mut self,
                    lock: &RightsLock,
                    value: Option<&Suspension>,
                ) -> Result<(), StoreError> {
                    self.locks.check_change(lock)?;
                    let a = lock.account().to_string();
                    if let Some(s) = value {
                        let level = s.level.as_str();
                        sqlx::query("INSERT INTO account_suspension(account_id,level,reason,since) VALUES ($1,$2,$3,$4)
                            ON CONFLICT(account_id) DO UPDATE SET level=excluded.level,reason=excluded.reason,since=excluded.since")
                            .bind(a).bind(level).bind(&s.reason).bind($stamp(s.since)).execute(&mut *self.tx).await?;
                    } else {
                        sqlx::query("DELETE FROM account_suspension WHERE account_id=$1")
                            .bind(a)
                            .execute(&mut *self.tx)
                            .await?;
                    }
                    Ok(())
                }

                async fn insert_signup(&mut self, row: &Signup) -> Result<(), StoreError> {
                    sqlx::query("INSERT INTO signup(id,email,token_hash,created_at,expires_at) VALUES ($1,$2,$3,$4,$5)
                        ON CONFLICT(lower(email)) WHERE used_at IS NULL DO UPDATE SET
                        id=excluded.id,email=excluded.email,token_hash=excluded.token_hash,
                        created_at=excluded.created_at,expires_at=excluded.expires_at,
                        issuer=NULL,subject=NULL,binding=NULL,provider_expires_at=NULL")
                        .bind(row.id.to_string()).bind(&row.email).bind(row.token_hash.to_vec())
                        .bind($stamp(row.created_at)).bind($stamp(row.expires_at)).execute(&mut *self.tx).await?;
                    Ok(())
                }

                async fn signup(&mut self, token_hash: [u8; 32]) -> Result<Option<Signup>, StoreError> {
                    sqlx::query("SELECT * FROM signup WHERE token_hash=$1")
                        .bind(token_hash.to_vec())
                        .fetch_optional(&mut *self.tx)
                        .await?
                        .map(signup_row)
                        .transpose()
                }

                async fn signup_by_id(&mut self, id: Uuid) -> Result<Option<Signup>, StoreError> {
                    sqlx::query(concat!("SELECT * FROM signup WHERE id=$1",$lock))
                        .bind(id.to_string())
                        .fetch_optional(&mut *self.tx)
                        .await?
                        .map(signup_row)
                        .transpose()
                }

                async fn set_signup_provider(
                    &mut self,
                    id: Uuid,
                    provider: &SignupProvider,
                    now: OffsetDateTime,
                ) -> Result<bool, StoreError> {
                    Ok(sqlx::query(
                        "UPDATE signup SET issuer=$2,subject=$3,binding=$4,provider_expires_at=$5
                        WHERE id=$1 AND used_at IS NULL AND expires_at>$6",
                    )
                    .bind(id.to_string())
                    .bind(&provider.issuer)
                    .bind(&provider.subject)
                    .bind(provider.binding.to_vec())
                    .bind($stamp(provider.expires_at))
                    .bind($stamp(now))
                    .execute(&mut *self.tx)
                    .await?
                    .rows_affected()
                        == 1)
                }

                async fn use_signup(&mut self, id: Uuid, now: OffsetDateTime) -> Result<bool, StoreError> {
                    Ok(sqlx::query("UPDATE signup SET used_at=$2,issuer=NULL,subject=NULL,binding=NULL,provider_expires_at=NULL
                        WHERE id=$1 AND used_at IS NULL AND expires_at>$2")
                        .bind(id.to_string()).bind($stamp(now)).execute(&mut *self.tx).await?.rows_affected()==1)
                }

                async fn raise_day(
                    &mut self,
                    day: Date,
                    kind: &str,
                    key: &[u8],
                    limit: u32,
                ) -> Result<bool, StoreError> {
                    Ok(sqlx::query("INSERT INTO signup_day(day,kind,key,count)
                        SELECT $1,$2,$3,1 WHERE CAST($4 AS BIGINT)>0
                        ON CONFLICT(day,kind,key) DO UPDATE SET count=signup_day.count+1 WHERE signup_day.count<$4")
                        .bind(day.to_string()).bind(kind).bind(key).bind(i64::from(limit))
                        .execute(&mut *self.tx).await?.rows_affected()==1)
                }

                async fn take_calls(
                    &mut self,
                    account: AccountId,
                    windows: &[CallWindow],
                    want: u32,
                ) -> Result<(u32, Vec<CallCount>), StoreError> {
                    let a = account.to_string();
                    let mut counts = Vec::with_capacity(windows.len());
                    let mut before = Vec::with_capacity(windows.len());
                    let mut granted = i64::from(want);
                    for w in windows {
                        sqlx::query(
                            "INSERT INTO account_calls(account_id,seconds,window_end,taken)
                            VALUES($1,$2,$3,0) ON CONFLICT(account_id,seconds) DO NOTHING",
                        )
                        .bind(&a)
                        .bind(i64::from(w.seconds))
                        .bind(w.end)
                        .execute(&mut *self.tx)
                        .await?;
                        let r = sqlx::query(concat!(
                            "SELECT window_end,taken FROM account_calls WHERE account_id=$1 AND seconds=$2",
                            $lock
                        ))
                        .bind(&a)
                        .bind(i64::from(w.seconds))
                        .fetch_one(&mut *self.tx)
                        .await?;
                        let (end, taken): (i64, i64) = (r.try_get(0)?, r.try_get(1)?);
                        // A process whose clock is behind counts in the window already open.
                        let count = match w.end.cmp(&end) {
                            std::cmp::Ordering::Greater => (w.end, 0),
                            std::cmp::Ordering::Equal => (end, (taken - i64::from(w.returned)).max(0)),
                            std::cmp::Ordering::Less => (end, taken),
                        };
                        let count = CallCount {
                            end: count.0,
                            taken: count.1,
                            full: count.1 >= i64::from(w.limit),
                        };
                        before.push((end, taken));
                        granted = granted.min((i64::from(w.limit) - count.taken).max(0));
                        counts.push(count);
                    }
                    for ((w, c), before) in windows.iter().zip(&mut counts).zip(before) {
                        // A refused call still counts where it fits (D-0362).
                        c.taken += if granted == 0 && want > 0 && c.taken < i64::from(w.limit) {
                            1
                        } else {
                            granted
                        };
                        // A refused take that changes nothing writes nothing.
                        if (c.end, c.taken) == before {
                            continue;
                        }
                        sqlx::query(
                            "UPDATE account_calls SET window_end=$3,taken=$4 WHERE account_id=$1 AND seconds=$2",
                        )
                        .bind(&a)
                        .bind(i64::from(w.seconds))
                        .bind(c.end)
                        .bind(c.taken)
                        .execute(&mut *self.tx)
                        .await?;
                    }
                    Ok((granted as u32, counts))
                }

                async fn cleanup_signups(&mut self, now: OffsetDateTime) -> Result<(), StoreError> {
                    let now = now.to_offset(UtcOffset::UTC);
                    sqlx::query("UPDATE signup SET issuer=NULL,subject=NULL,binding=NULL,provider_expires_at=NULL WHERE provider_expires_at<=$1")
                        .bind($stamp(now))
                        .execute(&mut *self.tx)
                        .await?;
                    sqlx::query("DELETE FROM signup WHERE created_at<=$1")
                        .bind($stamp(now - time::Duration::days(7)))
                        .execute(&mut *self.tx)
                        .await?;
                    sqlx::query("DELETE FROM signup_day WHERE day<=$1")
                        .bind((now.date() - time::Duration::days(2)).to_string())
                        .execute(&mut *self.tx)
                        .await?;
                    Ok(())
                }
            }
        };
    };
}
pub(crate) use hosted_tx;
