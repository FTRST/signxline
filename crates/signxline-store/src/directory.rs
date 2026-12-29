//! Membership changes share the account rights lock with profile changes.
use crate::{AccountChange, RightsLock, StoreError};
use signxline_core::AccountId;
use std::collections::BTreeSet;
use time::OffsetDateTime;

#[derive(Clone, PartialEq)]
pub struct DirectoryUser {
    pub id: String,
    pub name: String,
    pub email: String,
    pub status: String,
    pub profile: i64,
    pub added: Option<OffsetDateTime>,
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
}

pub struct DirectoryProfile {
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
    async fn invitation_aliases(
        &mut self,
        account: AccountId,
        ids: &[String],
    ) -> Result<Vec<(String, String)>, StoreError>;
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
    fn contains(&self, column: &str, param: &str) -> String {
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
        format!("SELECT id,name,{} AS admin,COALESCE(builtin='viewer',false) AS viewer
        FROM permission_profile p WHERE account_id=$1 AND (id IN ({}) OR ($3 AND builtin='viewer'))",self.admin(), self.ids("$2"))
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
            "SELECT user_id,group_id FROM group_member WHERE account_id=$1 AND user_id IN ({})",
            self.values("$2")
        )
    }
    pub fn users(&self, page: bool) -> String {
        let named = if page {
            String::new()
        } else {
            format!(" AND u.id IN ({})", self.values("$2"))
        };
        let users = format!("SELECT u.id,u.name,u.email,m.profile_id,m.added_at,
        CASE WHEN u.status!='active' THEN 'Disabled' WHEN m.status='active' THEN 'Active' ELSE 'Closed' END AS status,
        EXISTS(SELECT 1 FROM membership x WHERE x.user_id=u.id AND x.account_id<>m.account_id) AS elsewhere,
        false AS invited FROM membership m JOIN app_user u ON u.id=m.user_id WHERE m.account_id=$1 {named}
        UNION ALL SELECT u.id,u.name,u.email,u.profile_id,u.added_at,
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
        LEFT JOIN (SELECT * FROM filtered ORDER BY id LIMIT $9 OFFSET $10) r ON true ORDER BY r.id",
            self.values("$2"),
            self.contains("d.email", "$4"),
            self.contains("d.name", "$5"),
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
                let mut q = sqlx::query(sqlx::AssertSqlSafe(dialect.users(query.page.is_some()))).bind(&a);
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
                for r in q.fetch_all(&mut *self.tx).await? {
                    if query.page.is_some() {
                        total = r.try_get("total")?;
                    }
                    let Some(id) = r.try_get::<Option<String>, _>("id")? else {
                        continue;
                    };
                    users.insert(
                        id.clone(),
                        crate::DirectoryUser {
                            id,
                            name: r.try_get("name")?,
                            email: r.try_get("email")?,
                            profile: r.try_get("profile_id")?,
                            status: r.try_get("status")?,
                            added: r.try_get("added_at")?,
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
                    rows: users.into_values().collect(),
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
                .bind(query.viewer)
                .fetch_all(&mut *self.tx)
                .await?
                .into_iter()
                .map(|r| {
                    Ok(crate::DirectoryProfile {
                        id: r.try_get("id")?,
                        name: r.try_get("name")?,
                        admin: r.try_get("admin")?,
                        viewer: r.try_get("viewer")?,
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
        'permission',permission,'startAt',start_at,'endAt',end_at),'new',NULL)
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
                    q.push_values(invites, |mut b, u| {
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
