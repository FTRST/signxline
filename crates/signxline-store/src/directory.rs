//! Membership changes share the account rights lock with profile changes.
use crate::{AccountChange, RightsLock, StoreError};
use signxline_core::AccountId;
use std::collections::BTreeSet;
use time::OffsetDateTime;

#[derive(Clone)]
pub struct Authorization {
    pub task_source: Option<String>,
    pub task_type: Option<String>,
    pub id: String,
    pub principal: String,
    pub agent: String,
    pub permission: String,
    pub start: Option<OffsetDateTime>,
    pub end: Option<OffsetDateTime>,
}
#[derive(Default)]
pub struct AuthorizationQuery {
    pub task_source: Option<String>,
    pub task_type: Option<String>,
    pub user: String,
    pub account_wide: bool,
    pub agent: bool,
    pub principal: Option<String>,
    pub id: Option<String>,
    pub active: Option<OffsetDateTime>,
    pub email: Option<String>,
    pub name: Option<String>,
    pub permissions: Vec<String>,
    pub offset: i64,
    pub count: i64,
}
#[derive(Clone, PartialEq)]
pub struct DirectoryUser {
    pub id: String,
    pub name: String,
    pub email: String,
    pub status: String,
    pub profile: i64,
    pub added: Option<OffsetDateTime>,
    /// When the link of an invitation ends. Each new link has another time.
    pub expires: Option<OffsetDateTime>,
    pub invited: bool,
    pub elsewhere: bool,
    pub groups: BTreeSet<i64>,
}
#[derive(Clone, PartialEq)]
pub struct DirectoryGroup {
    pub id: i64,
    pub name: String,
    pub builtin: Option<String>,
    pub profile: Option<i64>,
}
#[derive(Default)]
pub struct DirectoryQuery {
    pub ids: Vec<String>,
    pub groups: BTreeSet<i64>,
    pub names: BTreeSet<String>,
    pub profiles: BTreeSet<i64>,
    pub viewer: bool,
    pub sender: bool,
    pub system: bool,
    pub page: Option<(i64, i64)>,
    pub include: Vec<i64>,
    pub exclude: Vec<i64>,
    pub statuses: Vec<String>,
    pub email: Option<String>,
    pub email_part: Option<String>,
    pub search: Option<String>,
    pub kinds: Vec<String>,
    pub counts: bool,
    pub by_name: bool,
    pub all_profiles: bool,
}

pub const AUTHORIZATION_KIND: &str = "authorization_mail";
pub const INVITATION_KIND: &str = "invite_user";
pub struct InvitationMail {
    pub user: DirectoryUser,
    pub nonce: String,
    pub hash: [u8; 32],
    pub access: Option<signxline_core::Secret>,
}
pub struct Invitation {
    pub id: String,
    pub account: AccountId,
    pub name: String,
    pub email: String,
    pub expires: OffsetDateTime,
    pub access: Option<signxline_core::Secret>,
}
pub struct DirectoryProfile {
    pub sender: bool,
    pub send: bool,
    pub id: i64,
    pub name: String,
    pub admin: bool,
    pub viewer: bool,
}

pub struct DirectoryPage<T> {
    pub rows: Vec<T>,
    pub total: i64,
}
#[async_trait::async_trait]
pub trait DirectoryTx: Send {
    async fn invited_emails_any_status(
        &mut self,
        account: AccountId,
        emails: &[String],
    ) -> Result<Vec<(String, String, bool)>, StoreError>;
    async fn invitation_budget(
        &mut self,
        lock: &RightsLock,
        at: OffsetDateTime,
    ) -> Result<i64, StoreError>;
    async fn insert_invitation(
        &mut self,
        lock: &RightsLock,
        rows: &[crate::InvitationMail],
        at: OffsetDateTime,
        create: bool,
    ) -> Result<(), StoreError>;
    async fn invitation(&mut self, hash: [u8; 32])
    -> Result<Option<crate::Invitation>, StoreError>;
    async fn use_invitation(
        &mut self,
        lock: &RightsLock,
        hash: [u8; 32],
        now: OffsetDateTime,
    ) -> Result<Option<crate::Invitation>, StoreError>;
    /// Lock members in seed order. Read their memberships in a later statement.
    async fn lock_members(
        &mut self,
        lock: &RightsLock,
        ids: &[String],
    ) -> Result<Vec<String>, StoreError>;
    async fn insert_invited_user(
        &mut self,
        lock: &RightsLock,
        user: &crate::User,
    ) -> Result<bool, StoreError>;
    async fn wrong_code(&mut self, lock: &RightsLock, id: &str) -> Result<(), StoreError>;
    async fn activate_member(
        &mut self,
        lock: &RightsLock,
        id: &str,
        user: signxline_core::UserId,
        at: OffsetDateTime,
    ) -> Result<(), StoreError>;
    /// Ends the open invitation of a member's address, whose ID then names the
    /// member. For members whom the operator adds. Gives the invitation's ID
    /// and whether it was closed.
    async fn settle_invitation(
        &mut self,
        lock: &RightsLock,
        user: signxline_core::UserId,
    ) -> Result<Option<(String, bool)>, StoreError>;
    async fn replace_link(
        &mut self,
        lock: &RightsLock,
        id: signxline_core::UserId,
        hash: [u8; 32],
        at: OffsetDateTime,
    ) -> Result<bool, StoreError>;

    async fn invitation_aliases(
        &mut self,
        account: AccountId,
        ids: &[String],
    ) -> Result<Vec<(String, String)>, StoreError>;
    async fn save_authorization(
        &mut self,
        lock: &RightsLock,
        row: &crate::Authorization,
        delete: bool,
    ) -> Result<(), StoreError>;
    async fn authorizations(
        &mut self,
        account: AccountId,
        filter: &crate::AuthorizationQuery,
    ) -> Result<(i64, Vec<crate::Authorization>), StoreError>;
    async fn resolve_user(
        &mut self,
        account: AccountId,
        given: signxline_core::UserId,
    ) -> Result<Option<signxline_core::UserId>, StoreError>;
    async fn directory_any_status(
        &mut self,
        account: AccountId,
        query: &crate::DirectoryQuery,
    ) -> Result<crate::DirectoryPage<crate::DirectoryUser>, StoreError>;
    async fn directory_groups(
        &mut self,
        account: AccountId,
        query: &crate::DirectoryQuery,
    ) -> Result<crate::DirectoryPage<(crate::DirectoryGroup, Option<i64>)>, StoreError>;
    async fn directory_profiles(
        &mut self,
        account: AccountId,
        query: &crate::DirectoryQuery,
    ) -> Result<Vec<crate::DirectoryProfile>, StoreError>;
    async fn active_admins(&mut self, lock: &crate::RightsLock) -> Result<i64, StoreError>;
    async fn custom_groups(&mut self, lock: &crate::RightsLock) -> Result<i64, StoreError>;
    async fn remove_authorizations(
        &mut self,
        lock: &crate::RightsLock,
        ids: &[String],
        change: &crate::AccountChange,
    ) -> Result<(), StoreError>;
    async fn save_users(
        &mut self,
        lock: &RightsLock,
        rows: &[DirectoryUser],
        renamed: &[String],
        at: OffsetDateTime,
    ) -> Result<(), StoreError>;
    async fn save_groups(
        &mut self,
        lock: &RightsLock,
        rows: &[DirectoryGroup],
        deleted: &[i64],
    ) -> Result<Vec<(String, i64)>, StoreError>;
    async fn audit_directory(
        &mut self,
        lock: &RightsLock,
        changes: &[AccountChange],
    ) -> Result<(), StoreError>;
}

// Only fixed SQL fragments go through these helpers. Lists are single JSON
// parameters so even a full batch stays below both drivers' bind limits.
pub(crate) struct Dialect(pub bool);
impl Dialect {
    pub fn values(&self, param: &str) -> String {
        if self.0 {
            format!("SELECT value FROM json_each({param})")
        } else {
            format!("SELECT value FROM jsonb_array_elements_text({param})")
        }
    }
    fn ids(&self, param: &str) -> String {
        format!(
            "SELECT CAST(value AS BIGINT) FROM ({}) AS ids",
            self.values(param)
        )
    }
    fn admin(&self) -> &'static str {
        if self.0 {
            "json_extract(p.settings,'$.allowAccountManagement')=1"
        } else {
            "p.settings->>'allowAccountManagement'='true'"
        }
    }
    /// For a `param` in lower case.
    pub fn contains(&self, column: &str, param: &str) -> String {
        if self.0 {
            format!(
                "({param} || char(0) || {column}) COLLATE directory_search = ({param} || char(0) || {param})"
            )
        } else {
            // Root Unicode casing is independent of the database locale.
            format!(r#"strpos(lower({column} COLLATE pg_catalog."und-x-icu"),{param})>0"#)
        }
    }
    pub fn aliases(&self) -> String {
        format!(
            "SELECT id,user_id FROM invitation WHERE account_id=$1 AND user_id IS NOT NULL AND id IN ({})",
            self.values("$2")
        )
    }
    pub fn profiles(&self) -> String {
        let send = if self.0 {
            "json_extract(p.settings,'$.allowEnvelopeSending')=1"
        } else {
            "p.settings->>'allowEnvelopeSending'='true'"
        };
        format!("SELECT id,name,COALESCE(builtin='sender',false) AS sender,COALESCE({send},false) AS send,{} AS admin,COALESCE(builtin='viewer',false) AS viewer
        FROM permission_profile p WHERE account_id=$1 AND ($5 OR id IN ({}) OR ($3 AND builtin='viewer') OR ($4 AND builtin='sender'))",self.admin(), self.ids("$2"))
    }
    pub fn admins(&self) -> String {
        format!(
            "SELECT count(*) FROM membership m JOIN app_user u ON u.id=m.user_id
        JOIN permission_profile p ON p.id=m.profile_id AND p.account_id=m.account_id
        WHERE m.account_id=$1 AND m.status='active' AND u.status='active' AND {}",
            self.admin()
        )
    }
    pub fn memberships(&self) -> String {
        format!(
            "SELECT user_id,group_id FROM group_member WHERE account_id=$1 AND user_id IN ({}) UNION ALL SELECT invitation_id,group_id FROM invitation_group WHERE account_id=$1 AND invitation_id IN ({})",
            self.values("$2"),
            self.values("$2")
        )
    }
    pub fn users(&self, page: bool, by_name: bool) -> String {
        let named = if page {
            String::new()
        } else {
            format!(" AND u.id IN ({})", self.values("$2"))
        };
        let users = format!("SELECT u.id,u.name,u.email,m.profile_id,m.added_at,NULL AS expires_at,
        CASE WHEN u.status!='active' THEN 'Disabled' WHEN m.status='active' THEN 'Active' ELSE 'Closed' END AS status,
        EXISTS(SELECT 1 FROM membership x WHERE x.user_id=u.id AND x.account_id<>m.account_id) AS elsewhere,
        false AS invited FROM membership m JOIN app_user u ON u.id=m.user_id WHERE m.account_id=$1 {named}
        UNION ALL SELECT u.id,u.name,u.email,u.profile_id,u.added_at,u.expires_at,
        CASE WHEN u.closed_at IS NULL THEN 'ActivationSent' ELSE 'Closed' END,false,true
        FROM invitation u WHERE u.account_id=$1 AND u.user_id IS NULL {named}");
        if !page {
            return format!("SELECT d.*,0 AS total FROM ({users}) d");
        }
        let belongs = |param| {
            format!("EXISTS(SELECT 1 FROM user_group g WHERE g.account_id=$1 AND g.id IN ({})
          AND ((g.builtin='everyone' AND d.status='Active')
          OR (g.builtin='administrators' AND d.status='Active' AND EXISTS(
            SELECT 1 FROM permission_profile p WHERE p.id=d.profile_id AND p.account_id=$1 AND {}))
          OR (g.builtin IS NULL AND NOT d.invited AND EXISTS(
            SELECT 1 FROM group_member gm WHERE gm.account_id=$1 AND gm.user_id=d.id AND gm.group_id=g.id))))",self.ids(param),self.admin())
        };
        let search = self.contains("d.name", "$5");
        let (search, order, outer) = if by_name {
            (
                format!("({search} OR {})", self.contains("d.email", "$5")),
                "lower(name),id",
                "lower(r.name),r.id",
            )
        } else {
            (search, "id", "r.id")
        };
        let email = if self.0 {
            "d.email=$3 COLLATE NOCASE"
        } else {
            "translate(d.email,'ABCDEFGHIJKLMNOPQRSTUVWXYZ','abcdefghijklmnopqrstuvwxyz')=$3"
        };
        format!(
            "WITH filtered AS (SELECT d.* FROM ({users}) d
        WHERE lower(d.status) IN ({})
        AND (CAST($3 AS TEXT) IS NULL OR {email})
        AND (CAST($4 AS TEXT) IS NULL OR {})
        AND (CAST($5 AS TEXT) IS NULL OR {})
        AND ($6 OR {}) AND NOT {})
        SELECT t.total,r.* FROM (SELECT count(*) AS total FROM filtered) t
        LEFT JOIN (SELECT * FROM filtered ORDER BY {order} LIMIT $9 OFFSET $10) r ON true ORDER BY {outer}",
            self.values("$2"),
            self.contains("d.email", "$4"),
            search,
            belongs("$7"),
            belongs("$8")
        )
    }
    pub fn groups(&self, page: bool, counts: bool) -> String {
        if !page {
            let lower = if self.0 {
                "g.name COLLATE directory_lower"
            } else {
                r#"lower(g.name COLLATE pg_catalog."und-x-icu")"#
            };
            return format!(
                "SELECT g.*,0 AS total,0 AS members FROM user_group g WHERE account_id=$1
            AND (id IN ({}) OR ($3 AND builtin IS NOT NULL) OR {lower} IN ({}))",
                self.ids("$2"),
                self.values("$4")
            );
        }
        let members = if counts {
            format!(
                "CASE WHEN r.builtin IS NULL THEN
          (SELECT count(*) FROM group_member gm WHERE gm.group_id=r.id AND gm.account_id=$1)
          ELSE (SELECT count(*) FROM membership m JOIN app_user u ON m.user_id=u.id
          JOIN permission_profile p ON p.account_id=m.account_id AND p.id=m.profile_id
          WHERE m.account_id=$1 AND u.status='active' AND m.status='active'
          AND (r.builtin='everyone' OR {})) END",
                self.admin()
            )
        } else {
            "0".into()
        };
        format!(
            "WITH filtered AS (SELECT * FROM user_group WHERE account_id=$1
        AND COALESCE(builtin,'custom') IN ({}) AND (CAST($3 AS TEXT) IS NULL OR {}))
        SELECT t.total,r.*,{members} AS members FROM (SELECT count(*) AS total FROM filtered) t
        LEFT JOIN (SELECT * FROM filtered ORDER BY id LIMIT $4 OFFSET $5) r ON true ORDER BY r.id",
            self.values("$2"),
            self.contains("name", "$3")
        )
    }
}

macro_rules! directory_tx {
    ($tx:ty, $db:ty, $time:expr, $sqlite:expr) => {
        #[async_trait::async_trait]
        impl crate::DirectoryTx for $tx {
            async fn invited_emails_any_status(
                &mut self,
                account: AccountId,
                emails: &[String],
            ) -> Result<Vec<(String, String, bool)>, StoreError> {
                let values = crate::directory::Dialect($sqlite).values("$2");
                // Match the database's unique index, including its Unicode casing.
                let sql=format!("WITH wanted AS (SELECT value,lower(value) AS email FROM ({values}) x),
                    taken AS (
                        SELECT lower(u.email) AS email FROM membership m JOIN app_user u ON u.id=m.user_id
                        WHERE m.account_id=$1 AND lower(u.email) IN (SELECT email FROM wanted)
                        UNION SELECT lower(email) FROM invitation
                        WHERE account_id=$1 AND lower(email) IN (SELECT email FROM wanted)
                    )
                    SELECT w.value,w.email,t.email IS NOT NULL FROM wanted w LEFT JOIN taken t USING(email)");
                Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
                    .bind(account.to_string())
                    .bind(sqlx::types::Json(emails))
                    .fetch_all(&mut *self.tx)
                    .await?)
            }
            async fn invitation_budget(
                &mut self,
                lock: &crate::RightsLock,
                at: OffsetDateTime,
            ) -> Result<i64, StoreError> {
                self.locks.check_change(lock)?;
                let a = lock.account().to_string();
                sqlx::query("DELETE FROM invitation_mail WHERE account_id=$1 AND sent_at<=$2")
                    .bind(&a)
                    .bind(at - time::Duration::hours(1))
                    .execute(&mut *self.tx)
                    .await?;
                Ok(
                    sqlx::query_scalar("SELECT 1000-count(*) FROM invitation_mail WHERE account_id=$1")
                        .bind(a)
                        .fetch_one(&mut *self.tx)
                        .await?,
                )
            }
            async fn insert_invitation(
                &mut self,
                lock: &crate::RightsLock,
                rows: &[crate::InvitationMail],
                at: OffsetDateTime,
                create: bool,
            ) -> Result<(), StoreError> {
                self.locks.check_change(lock)?;
                if rows.is_empty() {
                    return Ok(());
                }
                let a = lock.account().to_string();
                let end = at + time::Duration::days(7);
                if create {
                    let mut q = QueryBuilder::<$db>::new(
                        "INSERT INTO invitation(id,account_id,name,email,profile_id,added_at,code_hash,expires_at,access_hash) ",
                    );
                    q.push_values(rows, |mut b, r| {
                        let u = &r.user;
                        b.push_bind(&u.id)
                            .push_bind(&a)
                            .push_bind(&u.name)
                            .push_bind(&u.email)
                            .push_bind(u.profile)
                            .push_bind(at)
                            .push_bind(r.hash.to_vec())
                            .push_bind(end)
                            .push_bind(r.access.as_ref().map(|s| s.expose().to_owned()));
                    });
                    q.build().execute(&mut *self.tx).await?;
                } else {
                    let mut q = QueryBuilder::<$db>::new("WITH v(id,token) AS (");
                    q.push_values(rows, |mut b, r| {
                        b.push_bind(&r.user.id).push_bind(r.hash.to_vec());
                    });
                    q.push(") UPDATE invitation SET code_hash=v.token,attempts=0,closed_at=NULL,expires_at=")
                        .push_bind(end)
                        .push(" FROM v WHERE invitation.id=v.id AND user_id IS NULL AND account_id=")
                        .push_bind(&a)
                        .build()
                        .execute(&mut *self.tx)
                        .await?;
                }
                let mut q = QueryBuilder::<$db>::new("INSERT INTO invitation_mail(account_id,sent_at) ");
                q.push_values(rows, |mut b, _| {
                    b.push_bind(&a).push_bind(at);
                });
                q.build().execute(&mut *self.tx).await?;
                // The worker reconstructs the link from a nonce and the server key.
                let mut q = QueryBuilder::<$db>::new(
                    "INSERT INTO job(id,kind,payload,status,attempts,max_attempts,run_at,created_at) ",
                );
                q.push_values(rows, |mut b, r| {
                    b.push_bind(JobId::new().to_string())
                        .push_bind(crate::INVITATION_KIND)
                        .push_bind(sqlx::types::Json(serde_json::json!({"nonce":r.nonce})))
                        .push("'queued'")
                        .push("0")
                        .push("5")
                        .push_bind(($time)(at))
                        .push_bind(($time)(at));
                });
                q.build().execute(&mut *self.tx).await?;
                Ok(())
            }
            async fn invitation(&mut self, hash: [u8; 32]) -> Result<Option<crate::Invitation>, StoreError> {
                let row=sqlx::query("SELECT id,account_id,name,email,expires_at,access_hash FROM invitation WHERE code_hash=$1 AND user_id IS NULL AND closed_at IS NULL").bind(hash.to_vec()).fetch_optional(&mut *self.tx).await?;
                row.map(|r| {
                    Ok(crate::Invitation {
                        id: r.try_get("id")?,
                        account: r
                            .try_get::<String, _>("account_id")?
                            .parse()
                            .map_err(|_| StoreError::Db("invalid account".into()))?,
                        name: r.try_get("name")?,
                        email: r.try_get("email")?,
                        expires: r.try_get("expires_at")?,
                        access: r.try_get::<Option<String>, _>("access_hash")?.map(Secret),
                    })
                })
                .transpose()
            }
            async fn use_invitation(
                &mut self,
                lock: &crate::RightsLock,
                hash: [u8; 32],
                now: OffsetDateTime,
            ) -> Result<Option<crate::Invitation>, StoreError> {
                self.locks.check_change(lock)?;
                if !$sqlite {
                    sqlx::query("SELECT id FROM invitation WHERE account_id=$1 AND code_hash=$2 FOR UPDATE")
                        .bind(lock.account().to_string())
                        .bind(hash.to_vec())
                        .fetch_optional(&mut *self.tx)
                        .await?;
                }
                Ok(crate::DirectoryTx::invitation(self, hash)
                    .await?
                    .filter(|r| r.account == lock.account() && r.expires > now))
            }
            async fn lock_members(
                &mut self,
                lock: &crate::RightsLock,
                ids: &[String],
            ) -> Result<Vec<String>, StoreError> {
                self.locks.check_change(lock)?;
                let order = if $sqlite { "ORDER BY u.id" } else { r#"ORDER BY u.id COLLATE "C" FOR UPDATE OF u"# };
                let values = crate::directory::Dialect($sqlite).values("$2");
                let sql = format!("SELECT u.id FROM app_user u JOIN membership m ON m.user_id=u.id
                    WHERE m.account_id=$1 AND u.id IN ({values}) {order}");
                Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                    .bind(lock.account().to_string())
                    .bind(sqlx::types::Json(ids))
                    .fetch_all(&mut *self.tx).await?)
            }
            async fn insert_invited_user(&mut self, lock:&crate::RightsLock, u:&crate::User)->Result<bool,StoreError>{
                self.locks.check_change(lock)?;
                let result=sqlx::query("INSERT INTO app_user(id,email,name,password_hash,status,created_at)
                    VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING")
                    .bind(u.id.to_string()).bind(&u.email).bind(&u.name)
                    .bind(u.password_hash.as_ref().map(|s|s.expose().to_owned()))
                    .bind(u.status.as_str()).bind(u.created_at).execute(&mut *self.tx).await?;
                Ok(result.rows_affected()==1)
            }
            async fn wrong_code(&mut self, lock: &crate::RightsLock, id: &str) -> Result<(), StoreError> {
                self.locks.check_change(lock)?;
                sqlx::query("UPDATE invitation SET attempts=attempts+1,code_hash=CASE WHEN attempts>=4 THEN NULL ELSE code_hash END WHERE account_id=$1 AND id=$2").bind(lock.account().to_string()).bind(id).execute(&mut *self.tx).await?;
                Ok(())
            }
            async fn activate_member(
                &mut self,
                lock: &crate::RightsLock,
                id: &str,
                user: UserId,
                at: OffsetDateTime,
            ) -> Result<(), StoreError> {
                self.locks.check_change(lock)?;
                let a = lock.account().to_string();
                let u = user.to_string();
                sqlx::query("INSERT INTO membership(account_id,user_id,profile_id,status,added_at,is_default)
             SELECT account_id,$3,profile_id,'active',$4,NOT EXISTS(SELECT 1 FROM membership WHERE user_id=$3 AND is_default)
             FROM invitation WHERE account_id=$1 AND id=$2 AND user_id IS NULL").bind(&a).bind(id).bind(&u).bind(at).execute(&mut *self.tx).await?;
                sqlx::query("INSERT INTO group_member(account_id,user_id,group_id) SELECT account_id,$3,group_id FROM invitation_group WHERE account_id=$1 AND invitation_id=$2").bind(&a).bind(id).bind(&u).execute(&mut *self.tx).await?;
                sqlx::query("DELETE FROM invitation_group WHERE invitation_id=$1")
                    .bind(id)
                    .execute(&mut *self.tx)
                    .await?;
                sqlx::query("UPDATE invitation SET code_hash=NULL,access_hash=NULL,user_id=$3 WHERE account_id=$1 AND id=$2").bind(a).bind(id).bind(u).execute(&mut *self.tx).await?;
                Ok(())
            }
            async fn settle_invitation(
                &mut self,
                lock: &crate::RightsLock,
                user: UserId,
            ) -> Result<Option<(String, bool)>, StoreError> {
                self.locks.check_change(lock)?;
                let ended: Option<(String, bool)> = sqlx::query_as(
                    "UPDATE invitation SET code_hash=NULL,access_hash=NULL,user_id=$2
                     WHERE account_id=$1 AND user_id IS NULL
                     AND lower(email)=(SELECT lower(email) FROM app_user WHERE id=$2)
                     RETURNING id,closed_at IS NOT NULL",
                )
                .bind(lock.account().to_string())
                .bind(user.to_string())
                .fetch_optional(&mut *self.tx)
                .await?;
                sqlx::query("DELETE FROM invitation_group WHERE invitation_id=$1")
                    .bind(ended.as_ref().map(|(id, _)| id))
                    .execute(&mut *self.tx)
                    .await?;
                Ok(ended)
            }
            async fn replace_link(
                &mut self,
                lock: &crate::RightsLock,
                id: UserId,
                hash: [u8; 32],
                at: OffsetDateTime,
            ) -> Result<bool, StoreError> {
                self.locks.check_change(lock)?;
                Ok(sqlx::query("UPDATE invitation SET code_hash=$3,attempts=0,expires_at=$4 WHERE account_id=$1 AND id=$2 AND user_id IS NULL AND closed_at IS NULL").bind(lock.account().to_string()).bind(id.to_string()).bind(hash.to_vec()).bind(at+time::Duration::days(7)).execute(&mut *self.tx).await?.rows_affected()==1)
            }
            async fn invitation_aliases(
                &mut self,
                account: AccountId,
                ids: &[String],
            ) -> Result<Vec<(String, String)>, StoreError> {
                Ok(sqlx::query_as(sqlx::AssertSqlSafe(
                    crate::directory::Dialect($sqlite).aliases(),
                ))
                .bind(account.to_string())
                .bind(sqlx::types::Json(ids))
                .fetch_all(&mut *self.tx)
                .await?)
            }
            async fn save_authorization(
                &mut self,
                lock: &crate::RightsLock,
                row: &crate::Authorization,
                delete: bool,
            ) -> Result<(), StoreError> {
                self.locks.check_change(lock)?;
                if delete {
                    sqlx::query(
                        "DELETE FROM user_authorization WHERE account_id=$1 AND principal_id=$2 AND id=$3",
                    )
                    .bind(lock.account().to_string())
                    .bind(&row.principal)
                    .bind(&row.id)
                    .execute(&mut *self.tx)
                    .await?;
                } else {
                    sqlx::query(
                        "INSERT INTO user_authorization
                         (id,account_id,principal_id,agent_id,permission,start_at,end_at,task_source,task_type)
                         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)
                         ON CONFLICT(account_id,principal_id,agent_id) DO UPDATE SET
                         permission=excluded.permission,start_at=excluded.start_at,end_at=excluded.end_at,
                         task_source=excluded.task_source,task_type=excluded.task_type
                         WHERE user_authorization.id=excluded.id",
                    )
                    .bind(&row.id)
                    .bind(lock.account().to_string())
                    .bind(&row.principal)
                    .bind(&row.agent)
                    .bind(&row.permission)
                    .bind(row.start)
                    .bind(row.end)
                    .bind(&row.task_source)
                    .bind(&row.task_type)
                    .execute(&mut *self.tx)
                    .await?;
                }
                Ok(())
            }
            async fn authorizations(
                &mut self,
                account: AccountId,
                filter: &crate::AuthorizationQuery,
            ) -> Result<(i64, Vec<crate::Authorization>), StoreError> {
                use sqlx::{QueryBuilder, Row};
                let (who, other) = if filter.agent {
                    ("agent_id", "principal_id")
                } else {
                    ("principal_id", "agent_id")
                };
                let mut q = QueryBuilder::<$db>::new(
                    "SELECT count(*) OVER () AS total,a.id,a.principal_id,a.agent_id,
                     a.permission,a.start_at,a.end_at,a.task_source,a.task_type",
                );
                q.push(" FROM user_authorization a JOIN app_user u ON u.id=a.")
                    .push(other)
                    .push(" WHERE a.account_id=")
                    .push_bind(account.to_string());
                if !filter.account_wide {
                    q.push(" AND a.").push(who).push("=").push_bind(&filter.user);
                }
                if let Some(source) = &filter.task_source {
                    q.push(" AND a.task_source=").push_bind(source);
                }
                if let Some(kind) = &filter.task_type {
                    q.push(" AND a.task_type=").push_bind(kind);
                }
                if let Some(principal) = &filter.principal {
                    q.push(" AND a.principal_id=").push_bind(principal);
                }
                if let Some(id) = &filter.id {
                    q.push(" AND a.id=").push_bind(id);
                }
                for (field, value) in [("email", &filter.email), ("name", &filter.name)] {
                    if let Some(s) = value {
                        q.push(if $sqlite {
                            " AND instr(lower(u."
                        } else {
                            " AND strpos(lower(u."
                        })
                        .push(field)
                        .push("),lower(")
                        .push_bind(s)
                        .push("))>0");
                    }
                }
                if !filter.permissions.is_empty() {
                    q.push(" AND permission IN (");
                    let mut list = q.separated(",");
                    for p in &filter.permissions {
                        list.push_bind(p);
                    }
                    q.push(")");
                }
                if let Some(at) = filter.active {
                    for (col, op) in [("start_at", "<="), ("end_at", ">")] {
                        q.push(" AND (").push(col).push(" IS NULL OR ");
                        if $sqlite {
                            q.push("julianday(").push(col).push(")").push(op)
                                .push("julianday(").push_bind(at).push("))");
                        } else {
                            q.push(col).push(op).push_bind(at).push(")");
                        }
                    }
                }
                q.push(" ORDER BY a.id LIMIT ")
                    .push_bind(filter.count)
                    .push(" OFFSET ")
                    .push_bind(filter.offset);
                let rows = q.build().fetch_all(&mut *self.tx).await?;
                let mut total = 0;
                let mut out = vec![];
                for r in rows {
                    total = r.try_get("total")?;
                    out.push(crate::Authorization {
                        id: r.try_get("id")?,
                        principal: r.try_get("principal_id")?,
                        agent: r.try_get("agent_id")?,
                        permission: r.try_get("permission")?,
                        start: r.try_get("start_at")?,
                        end: r.try_get("end_at")?,
                        task_source: r.try_get("task_source")?,
                        task_type: r.try_get("task_type")?,
                    });
                }
                Ok((total, out))
            }
            async fn resolve_user(
                &mut self,
                account: AccountId,
                given: signxline_core::UserId,
            ) -> Result<Option<signxline_core::UserId>, StoreError> {
                let id: Option<String> = sqlx::query_scalar(
                    "SELECT m.user_id FROM membership m JOIN app_user u ON u.id=m.user_id
                             WHERE m.account_id=$1 AND m.status='active' AND u.status='active'
                             AND m.user_id=COALESCE(
                               (SELECT user_id FROM invitation WHERE account_id=$1 AND id=$2),$2)",
                )
                .bind(account.to_string())
                .bind(given.to_string())
                .fetch_optional(&mut *self.tx)
                .await?;
                id.map(|v| {
                    v.parse()
                        .map_err(|_| StoreError::Db("invalid member ID".into()))
                })
                .transpose()
            }
            async fn directory_any_status(
                &mut self,
                account: AccountId,
                query: &crate::DirectoryQuery,
            ) -> Result<crate::DirectoryPage<crate::DirectoryUser>, StoreError> {
                use sqlx::types::Json;
                let a = account.to_string();
                let dialect = crate::directory::Dialect($sqlite);
                let mut q = sqlx::query(sqlx::AssertSqlSafe(dialect.users(query.page.is_some(),query.by_name))).bind(&a);
                if let Some((offset, limit)) = query.page {
                    q = q
                        .bind(Json(&query.statuses))
                        .bind(&query.email)
                        .bind(&query.email_part)
                        .bind(&query.search)
                        .bind(query.include.is_empty())
                        .bind(Json(&query.include))
                        .bind(Json(&query.exclude))
                        .bind(limit)
                        .bind(offset);
                } else {
                    q = q.bind(Json(&query.ids));
                }
                let mut total = 0;
                let mut users = std::collections::BTreeMap::new();
                let mut order = Vec::new();
                for r in q.fetch_all(&mut *self.tx).await? {
                    if query.page.is_some() {
                        total = r.try_get("total")?;
                    }
                    let Some(id) = r.try_get::<Option<String>, _>("id")? else {
                        continue;
                    };
                    order.push(id.clone());
                    users.insert(
                        id.clone(),
                        crate::DirectoryUser {
                            id,
                            name: r.try_get("name")?,
                            email: r.try_get("email")?,
                            profile: r.try_get("profile_id")?,
                            status: r.try_get("status")?,
                            added: r.try_get("added_at")?,
                            expires: r.try_get("expires_at")?,
                            invited: r.try_get("invited")?,
                            elsewhere: r.try_get("elsewhere")?,
                            groups: Default::default(),
                        },
                    );
                }
                if query.system && !users.is_empty() {
                    let ids: Vec<_> = users.keys().cloned().collect();
                    for (user, id) in
                        sqlx::query_as::<_, (String, i64)>(sqlx::AssertSqlSafe(dialect.memberships()))
                            .bind(&a)
                            .bind(Json(ids))
                            .fetch_all(&mut *self.tx)
                            .await?
                    {
                        if let Some(u) = users.get_mut(&user) {
                            u.groups.insert(id);
                        }
                    }
                }
                Ok(crate::DirectoryPage {
                    rows: order.into_iter().filter_map(|id|users.remove(&id)).collect(),
                    total,
                })
            }
            async fn directory_groups(
                &mut self,
                account: AccountId,
                query: &crate::DirectoryQuery,
            ) -> Result<crate::DirectoryPage<(crate::DirectoryGroup, Option<i64>)>, StoreError> {
                use sqlx::types::Json;
                let sql = crate::directory::Dialect($sqlite).groups(query.page.is_some(), query.counts);
                let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(account.to_string());
                if let Some((offset, limit)) = query.page {
                    q = q
                        .bind(Json(&query.kinds))
                        .bind(&query.search)
                        .bind(limit)
                        .bind(offset);
                } else {
                    q = q
                        .bind(Json(&query.groups))
                        .bind(query.system)
                        .bind(Json(&query.names));
                }
                let mut total = 0;
                let mut rows = vec![];
                for r in q.fetch_all(&mut *self.tx).await? {
                    if query.page.is_some() {
                        total = r.try_get("total")?;
                    }
                    let Some(id) = r.try_get::<Option<i64>, _>("id")? else {
                        continue;
                    };
                    rows.push((
                        crate::DirectoryGroup {
                            id,
                            name: r.try_get("name")?,
                            builtin: r.try_get("builtin")?,
                            profile: r.try_get("profile_id")?,
                        },
                        if query.counts {
                            Some(r.try_get("members")?)
                        } else {
                            None
                        },
                    ));
                }
                Ok(crate::DirectoryPage { rows, total })
            }
            async fn directory_profiles(
                &mut self,
                account: AccountId,
                query: &crate::DirectoryQuery,
            ) -> Result<Vec<crate::DirectoryProfile>, StoreError> {
                sqlx::query(sqlx::AssertSqlSafe(
                    crate::directory::Dialect($sqlite).profiles(),
                ))
                .bind(account.to_string())
                .bind(sqlx::types::Json(&query.profiles))
                .bind(query.viewer).bind(query.sender).bind(query.all_profiles)
                .fetch_all(&mut *self.tx)
                .await?
                .into_iter()
                .map(|r| {
                    Ok(crate::DirectoryProfile {
                        id: r.try_get("id")?,
                        name: r.try_get("name")?,
                        admin: r.try_get("admin")?,
                        sender:r.try_get("sender")?,send:r.try_get("send")?,viewer: r.try_get("viewer")?,
                    })
                })
                .collect()
            }
            async fn active_admins(&mut self, lock: &crate::RightsLock) -> Result<i64, StoreError> {
                self.locks.check_change(lock)?;
                Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(
                    crate::directory::Dialect($sqlite).admins(),
                ))
                .bind(lock.account().to_string())
                .fetch_one(&mut *self.tx)
                .await?)
            }
            async fn custom_groups(&mut self, lock: &crate::RightsLock) -> Result<i64, StoreError> {
                self.locks.check_change(lock)?;
                Ok(sqlx::query_scalar(
                    "SELECT count(*) FROM user_group WHERE account_id=$1 AND builtin IS NULL",
                )
                .bind(lock.account().to_string())
                .fetch_one(&mut *self.tx)
                .await?)
            }
            async fn remove_authorizations(
                &mut self,
                lock: &crate::RightsLock,
                ids: &[String],
                change: &crate::AccountChange,
            ) -> Result<(), StoreError> {
                self.locks.check_change(lock)?;
                let account = lock.account();
                crate::AccountSettingsTx::lock_account_settings(self, account).await?;
                let dialect = crate::directory::Dialect($sqlite);
                let ids_sql = dialect.values("$2");
                let affected =
                    format!("account_id=$1 AND (principal_id IN ({ids_sql}) OR agent_id IN ({ids_sql}))");
                let object = if $sqlite {
                    "json_object"
                } else {
                    "jsonb_build_object"
                };
                // Number the removals under the same audit lock as the membership changes.
                let sql = format!("INSERT INTO account_change(account_id,seq,at,actor_user_id,actor_name,client_ip,action,details)
        SELECT account_id,(SELECT COALESCE(MAX(seq),0) FROM account_change WHERE account_id=$1)
        + row_number() OVER (ORDER BY id),$3,$4,$5,$6,'authorization.delete',
        {object}('authorizationId',id,'old',{object}('principalId',principal_id,'agentId',agent_id,
        'permission',permission,'startAt',start_at,'endAt',end_at,'taskSource',task_source,'taskType',task_type),'new',NULL)
        FROM user_authorization WHERE {affected}");
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(account.to_string())
                    .bind(sqlx::types::Json(ids))
                    .bind(($time)(change.at))
                    .bind(change.actor.as_ref().map(|(id, _)| id.to_string()))
                    .bind(change.actor.as_ref().map(|(_, name)| name))
                    .bind(&change.client_ip)
                    .execute(&mut *self.tx)
                    .await?;
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DELETE FROM user_authorization WHERE {affected}"
                )))
                .bind(account.to_string())
                .bind(sqlx::types::Json(ids))
                .execute(&mut *self.tx)
                .await?;
                Ok(())
            }
            async fn save_users(
                &mut self,
                lock: &crate::RightsLock,
                rows: &[crate::DirectoryUser],
                renamed: &[String],
                at: time::OffsetDateTime,
            ) -> Result<(), StoreError> {
                self.locks.check_change(lock)?;
                let a = lock.account().to_string();
                let members: Vec<_> = rows.iter().filter(|u| !u.invited).collect();
                let invites: Vec<_> = rows.iter().filter(|u| u.invited).collect();
                if !invites.is_empty() {
                    let mut q = QueryBuilder::<$db>::new("WITH v(id,name,profile,closed) AS (");
                    q.push_values(&invites, |mut b, u| {
                        b.push_bind(&u.id)
                            .push_bind(&u.name)
                            .push_bind(u.profile)
                            .push_bind(u.status == "Closed");
                    });
                    q.push(") UPDATE invitation SET name=v.name,profile_id=v.profile,closed_at=CASE WHEN v.closed THEN COALESCE(closed_at,")
                                .push_bind(at)
                                .push(") ELSE closed_at END,code_hash=CASE WHEN v.closed THEN NULL ELSE code_hash END
                                 FROM v WHERE invitation.id=v.id AND user_id IS NULL AND account_id=")
                                .push_bind(&a)
                                .build().execute(&mut *self.tx).await?;
                }
                if !invites.is_empty(){
let ids:Vec<_>=invites.iter().map(|u|&u.id).collect();
let sql=format!("DELETE FROM invitation_group WHERE account_id=$1 AND invitation_id IN ({})",crate::directory::Dialect($sqlite).values("$2"));
sqlx::query(sqlx::AssertSqlSafe(sql)).bind(&a).bind(sqlx::types::Json(ids)).execute(&mut *self.tx).await?;
let pairs:Vec<_>=invites.iter().flat_map(|u|u.groups.iter().map(move|g|(&u.id,g))).collect();
let sql=if $sqlite{"INSERT INTO invitation_group(account_id,invitation_id,group_id) SELECT $1,value->>0,value->>1 FROM json_each($2)"}else{"INSERT INTO invitation_group(account_id,invitation_id,group_id) SELECT $1,value->>0,(value->>1)::bigint FROM jsonb_array_elements($2)"};
sqlx::query(sql).bind(&a).bind(sqlx::types::Json(pairs)).execute(&mut *self.tx).await?;
}
if members.is_empty() {
                    return Ok(());
                }
                let mut q = QueryBuilder::<$db>::new("WITH v(id,profile,status) AS (");
                q.push_values(&members, |mut b, u| {
                    b.push_bind(&u.id)
                        .push_bind(u.profile)
                        .push_bind(u.status.to_ascii_lowercase());
                });
                q.push(") UPDATE membership SET profile_id=v.profile,status=v.status,closed_at=CASE WHEN v.status='closed' THEN COALESCE(closed_at,")
                            .push_bind(at).push(") ELSE NULL END
                             FROM v WHERE membership.user_id=v.id AND account_id=")
                            .push_bind(&a)
                            .build().execute(&mut *self.tx).await?;
                if !renamed.is_empty() {
                    let mut q = QueryBuilder::<$db>::new("WITH v(id,name) AS (");
                    q.push_values(
                        members.iter().filter(|u| renamed.contains(&u.id)),
                        |mut b, u| {
                            b.push_bind(&u.id).push_bind(&u.name);
                        },
                    );
                    q.push(
                        ") UPDATE app_user SET name=v.name
                                 FROM v WHERE app_user.id=v.id
                                 AND EXISTS(SELECT 1 FROM membership WHERE user_id=v.id AND account_id=",
                    )
                    .push_bind(&a)
                    .push(")")
                    .build()
                    .execute(&mut *self.tx)
                    .await?;
                }
                for (table, column, all) in [
                    ("group_member", "user_id", true),
                    ("console_grant", "user_id", false),
                    ("console_visit", "issuer_id", false),
                    ("console_ticket", "issuer_id", false),
                ] {
                    let ids: Vec<_> = members
                        .iter()
                        .filter(|u| all || u.status == "Closed")
                        .collect();
                    if ids.is_empty() {
                        continue;
                    }
                    let mut q = QueryBuilder::<$db>::new(format!("DELETE FROM {table} WHERE account_id="));
                    q.push_bind(&a).push(format!(" AND {column} IN ("));
                    let mut s = q.separated(",");
                    for u in ids {
                        s.push_bind(&u.id);
                    }
                    q.push(")").build().execute(&mut *self.tx).await?;
                }
                let pairs: Vec<_> = members
                    .iter()
                    .flat_map(|u| u.groups.iter().map(move |g| (&u.id, g)))
                    .collect();
                if !pairs.is_empty() {
                    let sql = if $sqlite {
                        "INSERT INTO group_member(account_id,user_id,group_id)
        SELECT $1,value->>0,value->>1 FROM json_each($2)"
                    } else {
                        "INSERT INTO group_member(account_id,user_id,group_id)
        SELECT $1,value->>0,(value->>1)::bigint FROM jsonb_array_elements($2)"
                    };
                    sqlx::query(sql)
                        .bind(&a)
                        .bind(sqlx::types::Json(pairs))
                        .execute(&mut *self.tx)
                        .await?;
                }
                Ok(())
            }
            async fn save_groups(
                &mut self,
                lock: &crate::RightsLock,
                rows: &[crate::DirectoryGroup],
                deleted: &[i64],
            ) -> Result<Vec<(String, i64)>, StoreError> {
                self.locks.check_change(lock)?;
                let a = lock.account().to_string();
                if !deleted.is_empty() {
                    let mut q = QueryBuilder::<$db>::new(
                        "DELETE FROM user_group WHERE builtin IS NULL AND account_id=",
                    );
                    q.push_bind(&a).push(" AND id IN (");
                    let mut s = q.separated(",");
                    for id in deleted {
                        s.push_bind(*id);
                    }
                    q.push(")").build().execute(&mut *self.tx).await?;
                }
                if rows.is_empty() {
                    return Ok(vec![]);
                }
                if rows[0].id == 0 {
                    let mut q =
                        QueryBuilder::<$db>::new("INSERT INTO user_group(account_id,name,profile_id) ");
                    q.push_values(rows, |mut b, g| {
                        b.push_bind(&a).push_bind(&g.name).push_bind(g.profile);
                    });
                    return Ok(q
                        .push(" RETURNING name,id")
                        .build_query_as()
                        .fetch_all(&mut *self.tx)
                        .await?);
                }
                let mut q = QueryBuilder::<$db>::new("WITH v(id,name,profile) AS (");
                q.push_values(rows, |mut b, g| {
                    b.push_bind(g.id).push_bind(&g.name).push_bind(g.profile);
                });
                q.push(
                    ") UPDATE user_group SET name=v.name,profile_id=v.profile
                             FROM v WHERE user_group.id=v.id AND account_id=",
                )
                .push_bind(&a)
                .build()
                .execute(&mut *self.tx)
                .await?;
                Ok(vec![])
            }
            async fn audit_directory(
                &mut self,
                lock: &crate::RightsLock,
                changes: &[crate::AccountChange],
            ) -> Result<(), StoreError> {
                self.locks.check_change(lock)?;
                if changes.is_empty() {
                    return Ok(());
                }
                crate::AccountSettingsTx::lock_account_settings(self, lock.account()).await?;
                let a = lock.account().to_string();
                let mut seq: i64 = sqlx::query_scalar(
                    "SELECT COALESCE(MAX(seq),0) FROM account_change WHERE account_id=$1",
                )
                .bind(&a)
                .fetch_one(&mut *self.tx)
                .await?;
                let mut q = QueryBuilder::<$db>::new(
                    "INSERT INTO account_change(account_id,seq,at,actor_user_id,actor_name,client_ip,action,details) ",
                );
                q.push_values(changes, |mut b, c| {
                    seq += 1;
                    b.push_bind(&a)
                        .push_bind(seq)
                        .push_bind(($time)(c.at))
                        .push_bind(c.actor.as_ref().map(|(id, _)| id.to_string()))
                        .push_bind(c.actor.as_ref().map(|(_, name)| name))
                        .push_bind(&c.client_ip)
                        .push_bind(&c.action)
                        .push_bind(sqlx::types::Json(&c.details));
                });
                q.build().execute(&mut *self.tx).await?;
                Ok(())
            }
        }
    };
}
pub(crate) use directory_tx;
