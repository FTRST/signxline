//! The account directory. Validate a batch against the changes already accepted.
use crate::{
    account_settings::body_of,
    envelopes::{PathParams, client_ip, now_millis, path_param, store_error},
    error::ApiError,
    groups,
    guard::Caller,
    json::parse_json,
    names,
    state::ApiState,
};
use ApiError::{
    InvalidRequestParameter as Invalid, ResourceNotFound as Missing, UserLacksPermissions as Denied,
};
use axum::{
    Json,
    extract::{Query, Request, State, rejection::QueryRejection},
    http::{Method, StatusCode},
};
use serde_json::{Value, json};
use signxline_core::rights::Right;
use signxline_store::{
    AccountChange, DirectoryGroup as Group, DirectoryUser as User, PermissionProfile,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(crate) const BAD: &str = "INVALID_REQUEST_PARAMETER";
pub(crate) type Options = BTreeMap<String, String>;
pub(crate) struct Directory {
    pub users: BTreeMap<String, User>,
    pub groups: BTreeMap<i64, Group>,
    pub profiles: BTreeMap<i64, PermissionProfile>,
}
impl Directory {
    fn admin(&self, u: &User) -> bool {
        u.status == "Active" && self.profiles[&u.profile].settings.allow_account_management
    }

    pub fn belongs(&self, u: &User, g: &Group) -> bool {
        match g.builtin.as_deref() {
            Some("everyone") => u.status == "Active",
            Some("administrators") => self.admin(u),
            _ => u.groups.contains(&g.id),
        }
    }

    fn show(&self, u: &User, full: bool) -> Result<Value, ApiError> {
        let mut v = json!({"userId":u.id,"userName":u.name,"email":u.email,"userStatus":u.status});
        if full && !u.invited {
            let p = &self.profiles[&u.profile];
            v["permissionProfileId"] = json!(p.id.to_string());
            v["permissionProfileName"] = json!(p.name);
            v["isAdmin"] = json!(self.admin(u).to_string());
            v["groupList"] = Value::Array(
                self.groups
                    .values()
                    .filter(|g| self.belongs(u, g))
                    .map(groups::show)
                    .collect(),
            );
            if let Some(at) = u.added {
                v["userAddedToAccountDateTime"] = json!(crate::model::date_time(at)?);
            }
        }
        Ok(v)
    }

    fn list(&self, q: &Options, group: Option<i64>, admin: bool) -> Result<Value, ApiError> {
        let filter = |key: &str| {
            q.get(key)
                .map(|s| {
                    s.split(',')
                        .map(|id| id.trim().parse::<i64>().map_err(|_| Invalid))
                        .collect::<Result<Vec<_>, _>>()
                })
                .transpose()
        };
        let include = match group {
            Some(id) => Some(vec![id]),
            None => filter("group_id")?,
        };
        let exclude = filter("not_group_id")?;
        for id in include.iter().chain(&exclude).flatten() {
            if !self.groups.contains_key(id) {
                return Err(Missing);
            }
        }
        // These accounts have neither alternate admins nor a managed domain.
        let empty = ["alternate_admins_only", "domain_users_only"]
            .iter()
            .any(|key| q.get(*key).is_some_and(|s| s.eq_ignore_ascii_case("true")));
        let rows = self.users.values().filter(|u| {
            let member = |ids: &Vec<i64>| ids.iter().any(|id| self.belongs(u, &self.groups[id]));
            include.as_ref().is_none_or(member)
                && !exclude.as_ref().is_some_and(member)
                && q.get("email")
                    .is_none_or(|s| s.eq_ignore_ascii_case(&u.email))
                && contains(q, "email_substring", &u.email)
                && contains(q, "user_name_substring", &u.name)
                && q.get("status").is_none_or(|s| {
                    s.split(',')
                        .any(|v| v.trim().eq_ignore_ascii_case(&u.status))
                })
                && !empty
        });
        let default = if group.is_some() { 50 } else { 100 };
        page(q, "users", default, rows, |u| {
            self.show(u, admin && group.is_none())
        })
    }

    fn edit(
        &self,
        u: &mut User,
        v: &Value,
        delete: Option<&str>,
        own: bool,
    ) -> Result<(), &'static str> {
        if u.status == "Disabled" {
            return Err(BAD);
        }
        if let Some(mode) = delete {
            u.status = "Closed".into();
            for option in mode.split(',') {
                match option.trim() {
                    "" => {}
                    s if s.eq_ignore_ascii_case("Groups") => u.groups.clear(),
                    s if s.eq_ignore_ascii_case("PermissionSet") => {
                        u.profile = self
                            .profiles
                            .values()
                            .find(|p| p.builtin && p.name == "DS Viewer")
                            .ok_or(BAD)?
                            .id
                    }
                    // There are no signing groups to leave.
                    s if s.eq_ignore_ascii_case("SigningGroupsEmail") => {}
                    _ => return Err(BAD),
                }
            }
            return Ok(());
        }
        // What GET answered may come back unchanged.
        let shown = self.show(u, true).map_err(|_| BAD)?;
        if v.as_object().ok_or(BAD)?.iter().any(|(k, value)| {
            !matches!(
                k.as_str(),
                "userId" | "userName" | "permissionProfileId" | "groupList" | "userStatus"
            ) && shown.get(k) != Some(value)
        }) {
            return Err(BAD);
        }
        if let Some(name) = v.get("userName") {
            let name = name.as_str().ok_or(BAD)?.trim();
            if name.is_empty()
                || name.contains('\0')
                || (!own && u.elsewhere && name != u.name)
                || u.invited && u.status == "Closed"
            {
                return Err(BAD);
            }
            u.name = name.into();
        }
        if let Some(p) = v.get("permissionProfileId") {
            let id = number(p).ok_or(BAD)?;
            if !self.profiles.contains_key(&id) {
                return Err(BAD);
            }
            u.profile = id;
        }
        if let Some(groups) = v.get("groupList") {
            if u.invited {
                return Err(BAD);
            }
            let before = u.clone();
            u.groups.clear();
            for g in groups.as_array().ok_or(BAD)? {
                let id = number(&g["groupId"]).ok_or(BAD)?;
                let group = self.groups.get(&id).ok_or(BAD)?;
                if group.builtin.is_some() {
                    if self.belongs(&before, group) {
                        continue;
                    }
                    return Err(BAD);
                }
                u.groups.insert(id);
            }
        }
        if let Some(s) = v.get("userStatus") {
            let s = s.as_str().ok_or(BAD)?;
            if !s.eq_ignore_ascii_case(&u.status) {
                if !s.eq_ignore_ascii_case("Active") || u.invited {
                    return Err(BAD);
                }
                u.status = "Active".into();
            }
        }
        Ok(())
    }
}

pub(crate) fn contains(q: &Options, key: &str, value: &str) -> bool {
    q.get(key)
        .is_none_or(|s| value.to_lowercase().contains(&s.to_lowercase()))
}

pub(crate) fn number(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.parse().ok())
}

/// The answer to an entry that failed, with the ID it came with.
pub(crate) fn failure(code: &str, key: &str, entry: &Value) -> Value {
    let mut v =
        json!({"errorDetails":{"errorCode":code,"message":"This entry could not be applied."}});
    if let Some(id) = entry.get(key).filter(|id| id.is_string()) {
        v[key] = id.clone();
    }
    v
}

pub(crate) fn page<T>(
    q: &Options,
    key: &str,
    default: usize,
    items: impl Iterator<Item = T>,
    show: impl Fn(T) -> Result<Value, ApiError>,
) -> Result<Value, ApiError> {
    let index = |key: &str, default: usize| {
        q.get(key)
            .map_or(Ok(default), |s| s.parse().map_err(|_| Invalid))
    };
    let start = index("start_position", 0)?;
    let count = index("count", default)?.min(100);
    if count == 0 {
        return Err(Invalid);
    }
    let mut rows = vec![];
    let mut total = 0;
    for item in items {
        if total >= start && rows.len() < count {
            rows.push(show(item)?);
        }
        total += 1;
    }
    let mut result = json!({
        (key):rows,
        "totalSetSize":total.to_string(),
        "resultSetSize":rows.len().to_string(),
        "startPosition":start.to_string(),
        "endPosition":start.saturating_add(rows.len()).saturating_sub(1).to_string()
    });
    // Relative links retain the account and the group in the request path.
    let link = |position: usize| {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in q {
            if matches!(
                name.as_str(),
                "email"
                    | "email_substring"
                    | "user_name_substring"
                    | "status"
                    | "group_id"
                    | "not_group_id"
                    | "alternate_admins_only"
                    | "domain_users_only"
                    | "group_type"
                    | "search_text"
                    | "include_usercount"
            ) {
                query.append_pair(name, value);
            }
        }
        query
            .append_pair("count", &count.to_string())
            .append_pair("start_position", &position.to_string());
        json!(format!("?{}", query.finish()))
    };
    if start > 0 {
        result["previousUri"] = link(start.saturating_sub(count));
    }
    if start.saturating_add(count) < total {
        result["nextUri"] = link(start + count);
    }
    Ok(result)
}

fn recorded(u: &User) -> Value {
    json!({"userName":u.name,"userStatus":u.status,"permissionProfileId":u.profile,"groups":u.groups})
}

pub(crate) fn entries<'a>(v: &'a Value, key: &str) -> Result<&'a [Value], ApiError> {
    let rows = v[key].as_array().ok_or(Invalid)?;
    if !(1..=500).contains(&rows.len()) {
        return Err(Invalid);
    }
    Ok(rows)
}
struct Edits {
    rows: Vec<User>,
    renamed: Vec<String>,
    audit: Vec<Value>,
    answer: Value,
}
impl Directory {
    fn update(
        &mut self,
        input: &Value,
        one: Option<&str>,
        group: Option<i64>,
        delete: Option<&str>,
        actor: &str,
    ) -> Result<Edits, ApiError> {
        let rows = if one.is_some() {
            std::slice::from_ref(input)
        } else {
            entries(input, "users")?
        };
        let mut admins = self.users.values().filter(|u| self.admin(u)).count();
        let mut results = vec![];
        let mut changed = BTreeSet::new();
        let mut renamed = BTreeSet::new();
        let mut audit = vec![];
        for v in rows {
            let id = one.or_else(|| v["userId"].as_str()).unwrap_or_default();
            let Some(old) = self.users.get(id) else {
                if one.is_some() {
                    return Err(Missing);
                }
                results.push(failure("USER_NOT_FOUND", "userId", v));
                continue;
            };
            // A bad field must leave the entire entry unchanged.
            let mut new = old.clone();
            let change = if let Some(g) = group {
                if old.status != "Active" {
                    Err("USER_LACKS_MEMBERSHIP")
                } else {
                    if delete.is_some() {
                        new.groups.remove(&g);
                    } else {
                        new.groups.insert(g);
                    }
                    Ok(())
                }
            } else {
                self.edit(&mut new, v, delete, actor == id)
            };
            let left = admins - usize::from(self.admin(old)) + usize::from(self.admin(&new));
            if change.is_err() || left == 0 && admins != 0 {
                if one.is_some() {
                    return Err(Invalid);
                }
                results.push(failure(change.err().unwrap_or(BAD), "userId", v));
                continue;
            }
            admins = left;
            results.push(self.show(&new, group.is_none() && delete.is_none())?);
            if new != *old {
                if new.name != old.name && !new.invited {
                    renamed.insert(new.id.clone());
                }
                audit.push(json!({"userId":id,"old":recorded(old),"new":recorded(&new)}));
                changed.insert(new.id.clone());
                self.users.insert(new.id.clone(), new);
            }
        }
        Ok(Edits {
            rows: changed
                .into_iter()
                .filter_map(|id| self.users.remove(&id))
                .collect(),
            renamed: renamed.into_iter().collect(),
            audit,
            answer: if one.is_some() {
                results.remove(0)
            } else {
                json!({"users":results})
            },
        })
    }
}

pub(crate) async fn handle(
    axum::Extension(op): axum::Extension<crate::Operation>,
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    q: Result<Query<Options>, QueryRejection>,
    req: Request,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    use crate::Operation::*;
    let groups = matches!(
        op,
        GroupsGetGroups | GroupsPutGroups | GroupsPostGroups | GroupsDeleteGroups
    );
    let Query(q) = q.map_err(|_| Invalid)?;
    let one = if matches!(op, UserGetUser | UserPutUser) {
        Some(path_param(&params, "userId")?)
    } else {
        None
    };
    let group = if matches!(
        op,
        GroupsGetGroupUsers | GroupsPutGroupUsers | GroupsDeleteGroupUsers
    ) {
        Some(
            path_param(&params, "groupId")?
                .parse::<i64>()
                .map_err(|_| Invalid)?,
        )
    } else {
        None
    };
    let method = req.method().clone();
    let ip = client_ip(&req);
    let input = if method == Method::GET || method == Method::HEAD {
        None
    } else {
        let bytes = body_of(req).await?;
        Some(match op {
            GroupsPostGroups | GroupsPutGroups | GroupsDeleteGroups => {
                parse_json::<names::GroupInformation>(&bytes)?.0
            }
            UserPutUser => parse_json::<names::UserInformation>(&bytes)?.0,
            UsersPutUsers => parse_json::<names::UserInformationList>(&bytes)?.0,
            _ => parse_json::<names::UserInfoList>(&bytes)?.0,
        })
    };
    let account = caller.account.id;
    let user = &caller.guard.principal.user;
    let actor = user.id.to_string();
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let lock = if input.is_some() {
        tx.change_rights(account).await
    } else {
        tx.share_rights(account).await
    }
    .map_err(store_error)?;
    let held = tx
        .rights_of(&lock, user.id, user.id)
        .await
        .map_err(store_error)?
        .ok_or(Denied)?;
    caller.check.require(held.rights)?;
    let admin = held.rights.has(Right::Admin);
    if let Some(id) = one {
        if !admin
            && (id != actor
                || input.as_ref().is_some_and(|v| {
                    v.as_object()
                        .is_none_or(|o| o.keys().any(|k| k != "userName" && k != "userId"))
                }))
        {
            return Err(Denied);
        }
        if input
            .as_ref()
            .and_then(|v| v.get("userId"))
            .is_some_and(|v| v != id)
        {
            return Err(Invalid);
        }
    }
    let mut d = Directory {
        users: tx
            .directory_any_status(account)
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|u| (u.id.clone(), u))
            .collect(),
        groups: tx
            .directory_groups(account)
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|g| (g.id, g))
            .collect(),
        profiles: tx
            .profiles(account)
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|p| (p.id, p))
            .collect(),
    };
    let Some(input) = input else {
        tx.rollback().await.map_err(store_error)?;
        let v = if let Some(id) = one {
            d.show(d.users.get(id).ok_or(Missing)?, true)?
        } else if groups {
            groups::list(&d, &q)?
        } else {
            d.list(&q, group, admin)?
        };
        return Ok((StatusCode::OK, Json(v)));
    };
    let at = now_millis(&*state.oauth.clock);
    let (answer, action, audit) = if groups {
        groups::write(&mut *tx, &lock, &d, &method, &input).await?
    } else {
        if let Some(id) = group
            && d.groups.get(&id).ok_or(Missing)?.builtin.is_some()
        {
            return Err(Invalid);
        }
        let delete = (method == Method::DELETE).then(|| q.get("delete").map_or("", String::as_str));
        let edits = d.update(&input, one, group, delete, &actor)?;
        tx.save_users(&lock, &edits.rows, &edits.renamed, at)
            .await
            .map_err(store_error)?;
        let action = match (group, delete) {
            (Some(_), Some(_)) => "group.remove_member",
            (Some(_), None) => "group.add_member",
            (None, Some(_)) => "user.close",
            _ => "user.update",
        };
        (edits.answer, action, edits.audit)
    };
    let changes: Vec<_> = audit
        .into_iter()
        .map(|details| AccountChange {
            account_id: account,
            at,
            actor: Some((user.id, user.name.clone())),
            client_ip: ip.clone(),
            action: action.into(),
            details,
        })
        .collect();
    tx.audit_directory(&lock, &changes)
        .await
        .map_err(store_error)?;
    tx.commit_for(held).await.map_err(store_error)?;
    Ok((
        if method == Method::POST {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(answer),
    ))
}
