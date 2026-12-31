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
    AccountChange, DirectoryGroup as Group, DirectoryProfile, DirectoryQuery, DirectoryUser as User,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(crate) const BAD: &str = "INVALID_REQUEST_PARAMETER";
pub(crate) type Options = BTreeMap<String, String>;
#[derive(Default)]
pub(crate) struct Directory {
    total: i64,
    admins: i64,
    pub users: BTreeMap<String, User>,
    pub groups: BTreeMap<i64, Group>,
    pub profiles: BTreeMap<i64, DirectoryProfile>,
}
impl Directory {
    fn admin(&self, u: &User) -> bool {
        u.status == "Active" && self.profiles[&u.profile].admin
    }

    pub fn belongs(&self, u: &User, g: &Group) -> bool {
        match g.builtin.as_deref() {
            Some("everyone") => u.status == "Active",
            Some("administrators") => self.admin(u),
            _ => u.groups.contains(&g.id),
        }
    }

    pub(crate) fn show(&self, u: &User, full: bool) -> Result<Value, ApiError> {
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

    fn edit(
        &self,
        u: &mut User,
        v: &Value,
        delete: Option<&str>,
        own: bool,
    ) -> Result<(), &'static str> {
        if u.status == "Disabled" {
            return Err("disabled");
        }
        if let Some(mode) = delete {
            u.status = "Closed".into();
            for option in mode.split(',') {
                match option.trim() {
                    "" => {}
                    s if s.eq_ignore_ascii_case("Groups") => u.groups.clear(),
                    s if s.eq_ignore_ascii_case("PermissionSet") => {
                        u.profile = self.profiles.values().find(|p| p.viewer).ok_or(BAD)?.id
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
        if let Some(name) = v.get("userName")
            && name.as_str() != Some(&u.name)
        {
            let name = name.as_str().ok_or(BAD)?.trim();
            if name != u.name && name.chars().count() > 100 {
                return Err("USER_NAME_TOO_LONG");
            }
            if name.is_empty()
                || name.contains('\0')
                || (!own && u.elsewhere && name != u.name)
                || u.invited && u.status == "Closed"
            {
                return Err(BAD);
            }
            u.name = name.into();
        }
        // A round trip echoes system groups from before the profile change.
        if let Some(groups) = v.get("groupList") {
            if u.invited && u.status == "Closed" {
                return Err(BAD);
            }

            u.groups.clear();
            for g in groups.as_array().ok_or(BAD)? {
                let id = number(&g["groupId"]).ok_or(BAD)?;
                let group = self.groups.get(&id).ok_or(BAD)?;
                if group.builtin.is_some() {
                    if self.belongs(u, group) {
                        continue;
                    }
                    return Err(BAD);
                }
                u.groups.insert(id);
            }
        }
        if let Some(p) = v.get("permissionProfileId") {
            let id = number(p).ok_or(BAD)?;
            if !self.profiles.contains_key(&id) {
                return Err(BAD);
            }
            u.profile = id;
        }
        if let Some(s) = v.get("userStatus") {
            let s = s.as_str().ok_or(BAD)?;
            if u.invited && u.status == "Closed" && s.eq_ignore_ascii_case("Active") {
                u.status = "ActivationSent".into();
            } else if !s.eq_ignore_ascii_case(&u.status) {
                if !s.eq_ignore_ascii_case("Active") || u.invited {
                    return Err(BAD);
                }
                u.status = "Active".into();
            }
        }
        Ok(())
    }
}

fn filters(query: &mut DirectoryQuery, q: &Options, group: Option<i64>) -> Result<(), ApiError> {
    let ids = |key: &str| {
        q.get(key)
            .into_iter()
            .flat_map(|s| s.split(','))
            .map(|s| s.trim().parse().map_err(|_| Invalid))
            .collect::<Result<Vec<i64>, _>>()
    };
    query.include = match group {
        Some(id) => vec![id],
        None => ids("group_id")?,
    };
    query.exclude = ids("not_group_id")?;
    query
        .groups
        .extend(query.include.iter().chain(&query.exclude));
    query.email = q.get("email").map(|s| s.to_ascii_lowercase());
    query.email_part = q.get("email_substring").map(|s| s.to_lowercase());
    query.search = q.get("user_name_substring").map(|s| s.to_lowercase());
    let empty = ["alternate_admins_only", "domain_users_only"]
        .iter()
        .any(|k| q.get(*k).is_some_and(|v| v.eq_ignore_ascii_case("true")));
    if !empty {
        query.statuses = ["active", "closed", "disabled", "activationsent"]
            .into_iter()
            .filter(|status| {
                q.get("status")
                    .is_none_or(|s| s.split(',').any(|v| v.trim().eq_ignore_ascii_case(status)))
            })
            .map(String::from)
            .collect();
    }
    Ok(())
}
pub(crate) fn number(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.parse().ok())
}

/// The answer to an entry that failed, with the ID it came with.
pub(crate) fn failure(code: &str, key: &str, entry: &Value) -> Value {
    let mut v =
        json!({"errorDetails":{"errorCode":code,"message":"This entry could not be applied."}});
    if code == "USER_NAME_TOO_LONG" {
        v["errorDetails"] =
            json!({"errorCode":BAD,"message":"userName must be at most 100 characters."});
    }
    if let Some(id) = entry.get(key).filter(|id| id.is_string()) {
        v[key] = id.clone();
    }
    v
}

// Leave space for the envelope, links and per-entry errors.
const ANSWER_BYTES: usize = 1 << 20;
fn charge(left: &mut usize, v: &Value) -> Result<(), ApiError> {
    let size = serde_json::to_vec(v).map_err(|_| ApiError::Internal)?.len() + 1;
    *left = left.checked_sub(size).ok_or(ApiError::RequestTooLarge)?;
    Ok(())
}
pub(crate) fn bounds(q: &Options, default: usize) -> Result<(i64, i64), ApiError> {
    let index = |key: &str, default: usize| {
        q.get(key)
            .map_or(Ok(default), |s| s.parse().map_err(|_| Invalid))
    };
    let start = index("start_position", 0)?;
    let count = index("count", default)?.min(100);
    if count == 0 {
        return Err(Invalid);
    }
    Ok((start.try_into().map_err(|_| Invalid)?, count as i64))
}
pub(crate) fn page(
    q: &Options,
    key: &str,
    default: usize,
    total: i64,
    items: impl Iterator<Item = Result<Value, ApiError>>,
) -> Result<Value, ApiError> {
    let (start, count) = bounds(q, default)?;
    let (start, count, total) = (start as usize, count as usize, total as usize);
    let mut left = ANSWER_BYTES - 1024;
    let mut rows = vec![];
    for item in items {
        let v = item?;
        if charge(&mut left, &v).is_err() {
            if rows.is_empty() {
                return Err(ApiError::RequestTooLarge);
            }
            break;
        }
        rows.push(v);
    }
    let mut result = json!({
        "totalSetSize":total.to_string(),
        "resultSetSize":rows.len().to_string(),
        "startPosition":start.to_string(),
        "endPosition":start.saturating_add(rows.len().saturating_sub(1)).to_string()
    });
    // Relative links retain the account and the group in the request path.
    let link = |position: usize| {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in q {
            if matches!(
                name.as_str(),
                "email"
                    | "email_substring"
                    | "active_only"
                    | "permissions"
                    | "task_source"
                    | "task_type"
                    | "include_closed_users"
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
    if start.saturating_add(rows.len()) < total {
        result["nextUri"] = link(start + rows.len());
    }
    result[key] = Value::Array(rows);
    bounded(result)
}
fn bounded(value: Value) -> Result<Value, ApiError> {
    let mut left = ANSWER_BYTES + 1;
    charge(&mut left, &value)?;
    Ok(value)
}

pub(crate) fn recorded(u: &User) -> Value {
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
    resend: Vec<User>,
    rows: Vec<User>,
    renamed: Vec<String>,
    audit: Vec<Value>,
    answer: Value,
}
struct UserBudget {
    console: bool,
    invitations: i64,
    suspended: bool,
    seats: i64,
}

impl Directory {
    fn update(
        &self,
        input: &Value,
        one: Option<&str>,
        group: Option<i64>,
        delete: Option<&str>,
        actor: &str,
        mut budget_left: UserBudget,
    ) -> Result<Edits, ApiError> {
        let rows = if one.is_some() {
            std::slice::from_ref(input)
        } else {
            entries(input, "users")?
        };
        let mut admins = self.admins;
        let mut seen = BTreeSet::new();
        let mut budget = ANSWER_BYTES - 16 - rows.len() * 256;
        let mut results = vec![];
        let mut changed = vec![];
        let mut resend = vec![];
        let mut renamed = vec![];
        let mut audit = vec![];
        for v in rows {
            let id = one.or_else(|| v["userId"].as_str()).unwrap_or_default();
            if !seen.insert(id) {
                results.push(failure(BAD, "userId", v));
                continue;
            }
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
            let left = admins - i64::from(self.admin(old)) + i64::from(self.admin(&new));
            if change.is_err() || left == 0 && admins != 0 {
                if one.is_some() {
                    if budget_left.console {
                        return Err(refused(match change {
                            Ok(()) => "last-admin",
                            Err("disabled") => "disabled",
                            _ => "invalid",
                        }));
                    }
                    if change == Err("USER_NAME_TOO_LONG") {
                        return Err(ApiError::InvalidSetting(
                            "userName (maximum 100 characters)".into(),
                        ));
                    }
                    return Err(Invalid);
                }
                results.push(failure(
                    change.err().filter(|s| *s != "disabled").unwrap_or(BAD),
                    "userId",
                    v,
                ));
                continue;
            }
            let opening = old.status == "Closed" && new.status != "Closed";
            if opening && budget_left.suspended {
                let refused = ApiError::AccountLacksPermissions {
                    setting: "suspended",
                };
                if one.is_some() {
                    return Err(refused);
                }
                results.push(failure(refused.code(), "userId", v));
                continue;
            }
            if opening && budget_left.seats <= 0 {
                if one.is_some() {
                    return Err(ApiError::AccountLacksPermissions {
                        setting: "quotas.users",
                    });
                }
                results.push(failure("USER_LIMIT_EXCEEDED", "userId", v));
                continue;
            }
            let sending =
                new.invited && new.status == "ActivationSent" && v.get("userStatus").is_some();
            if sending && budget_left.invitations <= 0 {
                if budget_left.console {
                    return Err(refused("mails"));
                }
                if one.is_some() {
                    return Err(Invalid);
                }
                results.push(failure("RATE_LIMIT_EXCEEDED", "userId", v));
                continue;
            }
            let result = self.show(&new, group.is_none() && delete.is_none())?;
            if charge(&mut budget, &result).is_err() {
                if one.is_some() {
                    return Err(ApiError::RequestTooLarge);
                }
                results.push(failure("REQUEST_TOO_LARGE", "userId", v));
                continue;
            }
            budget_left.seats +=
                i64::from(old.status != "Closed" && new.status == "Closed") - i64::from(opening);
            admins = left;
            results.push(result);
            if sending {
                budget_left.invitations -= 1;
                resend.push(new.clone());
            }
            if sending || new != *old {
                if new.name != old.name && !new.invited {
                    renamed.push(new.id.clone());
                }
                audit.push(json!({"userId":id,"old":recorded(old),"new":recorded(&new)}));
                changed.push(new);
            }
        }
        Ok(Edits {
            resend,
            rows: changed,
            renamed,
            audit,
            answer: if one.is_some() {
                results.remove(0)
            } else {
                Value::Object(serde_json::Map::from_iter([(
                    "users".into(),
                    Value::Array(results),
                )]))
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
                crate::json::directory_batch(&bytes, |v: names::GroupInformation| v.0, "groups")?
            }
            UserPutUser => parse_json::<names::UserInformation>(&bytes)?.0,
            UsersPostUsers => crate::json::directory_batch(
                &bytes,
                |v: names::NewUsersDefinition| v.0,
                "newUsers",
            )?,
            UsersPutUsers => {
                crate::json::directory_batch(&bytes, |v: names::UserInformationList| v.0, "users")?
            }
            _ => crate::json::directory_batch(&bytes, |v: names::UserInfoList| v.0, "users")?,
        })
    };
    let creating = matches!(op, UsersPostUsers);
    let codes = if creating {
        // Hash outside the transaction, but report invalid batches only after
        // the writer has rechecked the caller's rights.
        crate::invitations::codes(input.as_ref().ok_or(Invalid)?).await
    } else {
        Ok(vec![])
    };
    let account = caller.account.id;
    let user = &caller.guard.principal.user;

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
    caller.check.member(held.rights, held.suspension)?;
    let read = input.is_none();
    let result = apply(
        &mut *tx,
        Access {
            state: &state,
            lock: &lock,
            held: &held,
            user,
            ip,
            console: false,
        },
        RequestData {
            op,
            method,
            q,
            input,
            one,
            group,
            codes: codes?,
        },
    )
    .await;
    if read {
        tx.rollback().await.map_err(store_error)?;
        return result;
    }
    let result = result?;
    tx.commit_for(held).await.map_err(store_error)?;
    Ok(result)
}

pub(crate) struct Access<'a> {
    pub state: &'a ApiState,
    pub lock: &'a signxline_store::RightsLock,
    pub held: &'a signxline_store::Held,
    pub user: &'a signxline_store::User,
    pub ip: Option<String>,
    pub console: bool,
}
pub(crate) struct RequestData<'a> {
    pub op: crate::Operation,
    pub method: Method,
    pub q: Options,
    pub input: Option<Value>,
    pub one: Option<&'a str>,
    pub group: Option<i64>,
    pub codes: Vec<Option<signxline_core::Secret>>,
}
pub(crate) async fn apply(
    tx: &mut dyn signxline_store::Tx,
    access: Access<'_>,
    request: RequestData<'_>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    use crate::Operation::*;
    let Access {
        state,
        lock,
        held,
        user,
        ip,
        console,
    } = access;
    let RequestData {
        op,
        method,
        q,
        mut input,
        one,
        group,
        codes,
    } = request;
    let creating = matches!(op, UsersPostUsers);
    let account = lock.account();
    let actor = user.id.to_string();
    let groups = matches!(
        op,
        GroupsGetGroups | GroupsPutGroups | GroupsPostGroups | GroupsDeleteGroups
    );
    let admin = held.rights.has(Right::Admin);
    let rows = match input.as_ref() {
        None => &[][..],
        Some(v) if one.is_some() => std::slice::from_ref(v),
        Some(v) => entries(
            v,
            if groups {
                "groups"
            } else if creating {
                "newUsers"
            } else {
                "users"
            },
        )?,
    };
    let renaming = matches!(op, UsersPutUsers | UserPutUser)
        && rows.iter().any(|v| v.get("userName").is_some());
    let mut query = DirectoryQuery::default();
    if q.values().any(|s| s.contains('\0')) {
        return Err(Invalid);
    }
    query.sender = creating;
    if !groups && !creating {
        query.ids = one
            .into_iter()
            .chain(rows.iter().filter_map(|v| v["userId"].as_str()))
            .filter(|id| !id.contains('\0'))
            .map(str::to_owned)
            .collect();
    }
    // Resolve aliases before both self-service checks and duplicate detection.
    let aliases: BTreeMap<_, _> = if query.ids.is_empty() {
        BTreeMap::new()
    } else {
        tx.invitation_aliases(account, &query.ids)
            .await
            .map_err(store_error)?
            .into_iter()
            .collect()
    };
    for id in &mut query.ids {
        if let Some(actual) = aliases.get(id) {
            id.clone_from(actual);
        }
    }
    for v in rows {
        if let Some(id) = number(&v["permissionProfileId"]) {
            query.profiles.insert(id);
        }
        if groups {
            if let Some(id) = number(&v["groupId"]) {
                query.groups.insert(id);
            }
            if let Some(name) = v["groupName"]
                .as_str()
                .map(str::trim)
                .filter(|s| s.chars().count() <= 100 && !s.contains('\0'))
            {
                query.names.insert(name.to_lowercase());
            }
        } else if let Some(list) = v["groupList"].as_array() {
            query
                .groups
                .extend(list.iter().filter_map(|g| number(&g["groupId"])));
        }
    }
    let one = one.map(|id| aliases.get(id).map_or(id, String::as_str));
    let normalize = |row: &mut Value| {
        if let Some(id) = row["userId"].as_str().and_then(|id| aliases.get(id)) {
            row["userId"] = json!(id);
        }
    };
    if let Some(body) = input.as_mut() {
        if one.is_some() {
            normalize(body);
        } else if let Some(rows) = body.get_mut("users").and_then(Value::as_array_mut) {
            rows.iter_mut().for_each(normalize);
        }
    }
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
    let listing = input.is_none() && one.is_none();
    if listing {
        query.page = Some(bounds(&q, if group.is_some() { 50 } else { 100 })?);
        if groups {
            groups::filters(&mut query, &q);
            let page = tx
                .directory_groups(account, &query)
                .await
                .map_err(store_error)?;
            return Ok((StatusCode::OK, Json(groups::list(page, &q)?)));
        }
        filters(&mut query, &q, group)?;
    }
    let mut d = Directory::default();
    if !groups && !creating {
        query.system = one.is_some() || input.is_some() || (admin && group.is_none());
        query.viewer = method == Method::DELETE
            && q.get("delete").is_some_and(|s| {
                s.split(',')
                    .any(|v| v.trim().eq_ignore_ascii_case("PermissionSet"))
            });
        query.groups.extend(group);
        // Memberships in other accounts can change under their own rights locks.
        if renaming {
            tx.lock_members(lock, &query.ids)
                .await
                .map_err(store_error)?;
        }
        let page = tx
            .directory_any_status(account, &query)
            .await
            .map_err(store_error)?;
        d.total = page.total;
        for u in page.rows {
            if query.system {
                query.profiles.insert(u.profile);
                query.groups.extend(&u.groups);
            }
            d.users.insert(u.id.clone(), u);
        }
        query.page = None;
    }
    if query.system || !query.groups.is_empty() || !query.names.is_empty() {
        for (g, _) in tx
            .directory_groups(account, &query)
            .await
            .map_err(store_error)?
            .rows
        {
            d.groups.insert(g.id, g);
        }
    }
    if creating || !query.profiles.is_empty() || query.viewer {
        for p in tx
            .directory_profiles(account, &query)
            .await
            .map_err(store_error)?
        {
            d.profiles.insert(p.id, p);
        }
    }
    let Some(input) = input else {
        let v = if let Some(id) = one {
            let v = d.show(d.users.get(id).ok_or(Missing)?, true)?;
            bounded(v)?
        } else {
            if query
                .include
                .iter()
                .chain(&query.exclude)
                .any(|id| !d.groups.contains_key(id))
            {
                return Err(Missing);
            }
            page(
                &q,
                "users",
                if group.is_some() { 50 } else { 100 },
                d.total,
                d.users
                    .values()
                    .map(|u| d.show(u, admin && group.is_none())),
            )?
        };
        return Ok((StatusCode::OK, Json(v)));
    };
    let at = now_millis(&*state.oauth.clock);
    let mut closed = vec![];
    let batch = crate::invitations::Batch {
        account,
        lock,
        keys: &state.oauth.keyring,
        at,
    };
    let (answer, action, audit) = if creating {
        let seats = crate::limits::seats(tx, state, account).await?;
        batch.create(tx, &d, &input, codes, seats).await?
    } else if groups {
        groups::write(tx, lock, &d, &method, &input, console).await?
    } else {
        if let Some(id) = group
            && d.groups.get(&id).ok_or(Missing)?.builtin.is_some()
        {
            return Err(Invalid);
        }
        let delete = (method == Method::DELETE).then(|| q.get("delete").map_or("", String::as_str));
        d.admins = tx.active_admins(lock).await.map_err(store_error)?;
        let quota = if d.users.values().any(|u| u.invited) {
            tx.invitation_budget(lock, at).await.map_err(store_error)?
        } else {
            0
        };
        let edits = d.update(
            &input,
            one,
            group,
            delete,
            &actor,
            UserBudget {
                console,
                invitations: quota,
                suspended: held.suspension.is_some(),
                seats: crate::limits::seats(tx, state, account).await?,
            },
        )?;
        batch.resend(tx, edits.resend).await?;
        closed.extend(
            edits
                .rows
                .iter()
                .filter(|u| !u.invited && u.status == "Closed")
                .map(|u| u.id.clone()),
        );
        tx.save_users(lock, &edits.rows, &edits.renamed, at)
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
    let answer = bounded(answer)?;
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
    if !closed.is_empty() {
        tx.remove_authorizations(lock, &closed, changes.first().ok_or(ApiError::Internal)?)
            .await
            .map_err(store_error)?;
    }
    tx.audit_directory(lock, &changes)
        .await
        .map_err(store_error)?;
    Ok((
        if method == Method::POST {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(answer),
    ))
}

pub(crate) fn refused(reason: &str) -> ApiError {
    ApiError::InvalidParameterAt {
        path: format!("members.{reason}"),
    }
}
