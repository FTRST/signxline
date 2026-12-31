//! System groups derive their members from the directory.
use crate::{
    envelopes::store_error,
    error::ApiError,
    users::{BAD, Directory, Options, entries, failure, number, page},
};
use axum::http::Method;
use serde_json::{Value, json};
use signxline_store::{DirectoryGroup as Group, DirectoryPage, DirectoryQuery, RightsLock, Tx};
use std::collections::{BTreeMap, BTreeSet};

fn kind(g: &Group) -> &str {
    match g.builtin.as_deref() {
        Some("everyone") => "everyoneGroup",
        Some("administrators") => "adminGroup",
        _ => "customGroup",
    }
}
pub(crate) fn show(g: &Group) -> Value {
    let mut v = json!({"groupName":g.name,"groupType":kind(g),"groupId":g.id.to_string()});
    if let Some(p) = g.profile {
        v["permissionProfileId"] = json!(p.to_string());
    }
    v
}
pub(crate) fn filters(query: &mut DirectoryQuery, q: &Options) {
    query.search = q.get("search_text").map(|s| s.to_lowercase());
    query.counts = q
        .get("include_usercount")
        .is_none_or(|v| !v.eq_ignore_ascii_case("false"));
    for (kind, key) in [
        ("everyoneGroup", "everyone"),
        ("adminGroup", "administrators"),
        ("customGroup", "custom"),
    ] {
        if q.get("group_type")
            .is_none_or(|s| s.split(',').any(|v| v.eq_ignore_ascii_case(kind)))
        {
            query.kinds.push(key.into());
        }
    }
}
pub(crate) fn list(
    groups: DirectoryPage<(Group, Option<i64>)>,
    q: &Options,
) -> Result<Value, ApiError> {
    page(
        q,
        "groups",
        100,
        groups.total,
        groups.rows.iter().map(|(g, members)| {
            let mut v = show(g);
            if let Some(n) = members {
                v["usersCount"] = json!(n.to_string());
            }
            Ok(v)
        }),
    )
}
fn edit(d: &Directory, v: &Value, old: Option<&Group>) -> Result<Group, &'static str> {
    let mut g = old.cloned().unwrap_or(Group {
        id: 0,
        name: String::new(),
        builtin: None,
        profile: None,
    });
    if g.builtin.as_deref() == Some("administrators") {
        return Err("invalid");
    }
    if let Some(name) = v.get("groupName") {
        let name = name.as_str().ok_or("invalid")?.trim();
        if name.is_empty()
            || name.contains('\0')
            || name.chars().count() > 100
            || g.builtin.is_some() && name != g.name
        {
            return Err("invalid");
        }
        g.name = name.into();
    }
    if g.name.is_empty() {
        return Err("invalid");
    }
    if let Some(p) = v.get("permissionProfileId") {
        g.profile = if p.is_null() || p == "" {
            None
        } else {
            let id = number(p).ok_or("invalid")?;
            if d.profiles.get(&id).ok_or("invalid")?.admin {
                return Err("admin-group");
            }
            Some(id)
        };
    }
    Ok(g)
}
pub(crate) async fn write(
    tx: &mut dyn Tx,
    lock: &RightsLock,
    d: &Directory,
    m: &Method,
    input: &Value,
    console: bool,
) -> Result<(Value, &'static str, Vec<Value>), ApiError> {
    let mut names: BTreeMap<_, _> = d
        .groups
        .values()
        .map(|g| (g.name.to_lowercase(), g.id))
        .collect();
    let mut own = if m == Method::POST {
        tx.custom_groups(lock).await.map_err(store_error)?
    } else {
        0
    };
    let mut seen = BTreeSet::new();
    let mut deleted = vec![];
    let mut saved = vec![];
    let mut results = vec![];
    let mut changed = vec![];
    for v in entries(input, "groups")? {
        let index = results.len();
        let key = if m == Method::POST {
            "groupName"
        } else {
            "groupId"
        };
        results.push(failure(BAD, key, v));
        let old = if m == Method::POST {
            if own >= 1000 {
                continue;
            }
            None
        } else {
            let Some(g) = number(&v["groupId"]).and_then(|id| d.groups.get(&id)) else {
                continue;
            };
            if seen.contains(&g.id) {
                continue;
            }
            Some(g)
        };
        if m == Method::DELETE {
            let Some(g) = old.filter(|g| g.builtin.is_none()) else {
                continue;
            };
            deleted.push(g.id);
            seen.insert(g.id);
            results[index] = show(g);
        } else {
            let g = match edit(d, v, old) {
                Ok(g) => g,
                Err(reason) if console => return Err(crate::users::refused(reason)),
                Err(_) => continue,
            };
            let name = g.name.to_lowercase();
            if names.get(&name).is_some_and(|id| *id != g.id || g.id == 0) {
                if console {
                    return Err(crate::users::refused("name-taken"));
                }
                continue;
            }
            names.insert(name, g.id);
            if g.id == 0 {
                own += 1;
            } else {
                seen.insert(g.id);
            }
            results[index] = show(&g);
            if old == Some(&g) {
                continue;
            }
            saved.push(g);
        }
        changed.push((index, old.map(show)));
    }
    let ids: BTreeMap<_, _> = tx
        .save_groups(lock, &saved, &deleted)
        .await
        .map_err(store_error)?
        .into_iter()
        .collect();
    let mut audit = vec![];
    for (i, old) in changed {
        let v = &mut results[i];
        if m == Method::POST {
            let id = ids
                .get(v["groupName"].as_str().ok_or(ApiError::Internal)?)
                .ok_or(ApiError::Internal)?;
            v["groupId"] = json!(id.to_string());
        }
        audit
            .push(json!({"groupId":v["groupId"],"old":old,"new":(m!=Method::DELETE).then_some(v)}));
    }
    let action = match *m {
        Method::POST => "group.create",
        Method::DELETE => "group.delete",
        _ => "group.update",
    };
    Ok((json!({"groups":results}), action, audit))
}
