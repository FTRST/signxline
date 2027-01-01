//! Signing groups have their own members, outside the account directory.
use crate::{
    account_settings::{allow_signing_groups, body_of},
    brands::{label, string},
    envelopes::{PathParams, client_ip, now_millis, path_param, store_error},
    error::ApiError,
    guard::Caller,
    json::parse_json,
    model::date_time,
    names,
    state::ApiState,
    users::{BAD, Options, entries, failure, number},
    write::{Target, append_audit, audit_effect},
};
use ApiError::{
    InvalidRequestParameter as Invalid, ResourceNotFound as Missing, UserLacksPermissions as Denied,
};
use axum::{
    Json,
    extract::{Query, Request, State, rejection::QueryRejection},
    http::StatusCode,
};
use serde_json::{Value, json};
use signxline_core::{email::email_is_valid, envelope::EnvelopeStatus};
use signxline_store::{
    AccountChange, Member, MemberId, RightsLock, SigningGroup as Group, SigningGroupId as Id, Tx,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

const SHARED: &str = "sharedSigningGroup";
const LIMIT: usize = 50;

pub(crate) fn show_user(m: &Member) -> Value {
    json!({"email":m.email,"userName":m.name})
}
fn show(g: &Group, users: bool) -> Result<Value, ApiError> {
    let mut v = json!({
        "signingGroupId":g.id.0.to_string(), "groupName":g.name, "groupEmail":g.email,
        "groupType":SHARED, "created":date_time(g.created_at)?, "createdBy":g.created_by,
        "modified":date_time(g.modified_at)?, "modifiedBy":g.modified_by
    });
    if users {
        v["users"] = Value::Array(g.members.iter().map(show_user).collect())
    }
    Ok(v)
}
fn name(v: &Value) -> Result<String, ApiError> {
    let s = label(v)?;
    if s.trim().is_empty() {
        return Err(Invalid);
    }
    Ok(s.trim().into())
}
fn edit(g: &mut Group, v: &Value) -> Result<(), ApiError> {
    if !v.is_object() || v.get("groupType").is_some_and(|t| t != SHARED) {
        return Err(Invalid);
    }
    if let Some(n) = v.get("groupName") {
        g.name = name(n)?
    }
    if g.name.is_empty() {
        return Err(Invalid);
    }
    if let Some(email) = v.get("groupEmail") {
        let s = string(email)?;
        if !s.is_empty() && !email_is_valid(s) {
            return Err(Invalid);
        }
        g.email = s.into();
    }
    Ok(())
}
fn change_user(g: &mut Group, v: &Value, remove: bool) -> Option<Value> {
    let email = string(&v["email"]).ok().filter(|s| email_is_valid(s))?;
    let index = g
        .members
        .iter()
        .position(|m| m.email.eq_ignore_ascii_case(email));
    if remove {
        return Some(show_user(&g.members.remove(index?)));
    }
    let name = name(&v["userName"]).ok()?;
    if let Some(i) = index {
        g.members[i].name = name;
        return Some(show_user(&g.members[i]));
    }
    if g.members.len() >= LIMIT {
        return None;
    }
    let m = Member {
        id: MemberId(Uuid::new_v4()),
        name,
        email: email.into(),
    };
    let result = show_user(&m);
    g.members.push(m);
    Some(result)
}
/// A refusal of the last removal leaves earlier removals in effect.
async fn save(
    tx: &mut dyn Tx,
    lock: &RightsLock,
    g: &mut Group,
    old: Option<&Group>,
    list: &[Value],
    remove: bool,
) -> Result<Vec<Value>, ApiError> {
    let mut results = Vec::new();
    let mut last = None;
    for v in list {
        if remove && g.members.len() == 1 {
            last = Some((results.len(), g.members[0].clone()));
        }
        results
            .push(change_user(g, v, remove).unwrap_or_else(|| failure(BAD, "email", &Value::Null)));
    }
    if let Some(before) = old
        && before.name == g.name
        && before.email == g.email
        && before.members == g.members
    {
        *g = before.clone();
        return Ok(results);
    }
    if let Some(id) = tx.save_signing_group(lock, g).await.map_err(store_error)? {
        g.id = id;
    } else {
        let (index, member) = last.ok_or(ApiError::Internal)?;
        results[index] = failure(BAD, "email", &Value::Null);
        g.members.push(member);
        let before = old.ok_or(ApiError::Internal)?;
        if before.members == g.members {
            *g = before.clone();
        } else {
            tx.save_signing_group(lock, g)
                .await
                .map_err(store_error)?
                .ok_or(ApiError::Internal)?;
        }
    }
    Ok(results)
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
    let account = caller.account.id;
    let user = &caller.guard.principal.user;
    let ip = client_ip(&req);
    let input = match op {
        SigningGroupsPostSigningGroups
        | SigningGroupsPutSigningGroups
        | SigningGroupsDeleteSigningGroups => {
            Some(parse_json::<names::SigningGroupInformation>(&body_of(req).await?)?.0)
        }
        SigningGroupsPutSigningGroup => {
            Some(parse_json::<names::SigningGroup>(&body_of(req).await?)?.0)
        }
        SigningGroupsPutSigningGroupUsers | SigningGroupsDeleteSigningGroupUsers => {
            Some(parse_json::<names::SigningGroupUsers>(&body_of(req).await?)?.0)
        }
        _ => None,
    };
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
    let path_id = || {
        path_param(&params, "signingGroupId")?
            .parse()
            .map(Id)
            .map_err(|_| Missing)
    };
    let Some(input) = input else {
        let answer = if op == SigningGroupsGetSigningGroups {
            let include = q
                .get("include_users")
                .is_some_and(|x| x.eq_ignore_ascii_case("true"));
            let groups = match q.get("group_type").map(String::as_str) {
                None | Some(SHARED) => tx
                    .signing_groups(account, include)
                    .await
                    .map_err(store_error)?
                    .iter()
                    .map(|g| show(g, include))
                    .collect::<Result<Vec<_>, _>>()?,
                Some("privateSigningGroup" | "systemSigningGroup") => vec![],
                _ => return Err(Invalid),
            };
            json!({"groups":groups})
        } else {
            let g = tx
                .signing_group(account, path_id()?)
                .await
                .map_err(store_error)?
                .ok_or(Missing)?;
            if op == SigningGroupsGetSigningGroupUsers {
                json!({"users":g.members.iter().map(show_user).collect::<Vec<_>>()})
            } else {
                show(&g, true)?
            }
        };
        tx.commit().await.map_err(store_error)?;
        return Ok((StatusCode::OK, Json(answer)));
    };
    if !allow_signing_groups(&mut *tx, &state, account).await? {
        return Err(Denied);
    }
    let at = now_millis(&*state.oauth.clock);
    let create = op == SigningGroupsPostSigningGroups;
    let delete = op == SigningGroupsDeleteSigningGroups;
    let users = matches!(
        op,
        SigningGroupsPutSigningGroupUsers | SigningGroupsDeleteSigningGroupUsers
    );
    let single = users || op == SigningGroupsPutSigningGroup;
    let mut groups = tx
        .signing_groups(account, false)
        .await
        .map_err(store_error)?;
    let mut seen = BTreeSet::new();
    let mut results = vec![];
    let mut audit = vec![];
    let rows = if single {
        std::slice::from_ref(&input)
    } else {
        entries(&input, "groups")?
    };
    for v in rows {
        let mut result = failure(
            BAD,
            if create {
                "groupName"
            } else {
                "signingGroupId"
            },
            v,
        );
        let old = if create {
            None
        } else {
            let id = if single {
                path_id()?
            } else {
                Id(number(&v["signingGroupId"]).unwrap_or_default())
            };
            if !seen.contains(&id) && groups.iter().any(|g| g.id == id) {
                tx.signing_group(account, id).await.map_err(store_error)?
            } else {
                None
            }
        };
        if !create && old.is_none() {
            if single {
                return Err(Missing);
            }
            results.push(result);
            continue;
        }
        let mut g = old.clone().unwrap_or_else(|| Group {
            id: Id(0),
            name: String::new(),
            email: String::new(),
            created_at: at,
            created_by: user.name.clone(),
            modified_at: at,
            modified_by: user.id,
            members: vec![],
        });
        if delete {
            if !tx
                .delete_signing_group(&lock, g.id)
                .await
                .map_err(store_error)?
            {
                results.push(result);
                continue;
            }
            result = show(&g, false)?;
        } else {
            if (create && groups.len() >= LIMIT)
                || (!users && edit(&mut g, v).is_err())
                || groups.iter().any(|other| {
                    other.id != g.id && other.name.to_lowercase() == g.name.to_lowercase()
                })
            {
                if single {
                    return Err(Invalid);
                }
                results.push(result);
                continue;
            }
            let list = match v.get("users") {
                None if !users => &[][..],
                Some(Value::Array(list)) if list.len() <= 500 && (!users || !list.is_empty()) => {
                    list.as_slice()
                }
                _ if single => return Err(Invalid),
                _ => {
                    results.push(result);
                    continue;
                }
            };
            g.modified_at = at;
            g.modified_by = user.id;
            let changes = save(
                &mut *tx,
                &lock,
                &mut g,
                old.as_ref(),
                list,
                op == SigningGroupsDeleteSigningGroupUsers,
            )
            .await?;
            result = if users {
                json!({"users":changes})
            } else {
                let mut out = show(&g, true)?;
                // Keep the request order when an entry needs an error.
                if changes.iter().any(|v| v.get("errorDetails").is_some()) {
                    out["users"] = Value::Array(changes);
                }
                out
            };
        }
        results.push(result);
        seen.insert(g.id);
        if !delete && old.as_ref() == Some(&g) {
            continue;
        }
        groups.retain(|other| other.id != g.id);
        let action = if create {
            "signing_group.create"
        } else if delete {
            "signing_group.delete"
        } else {
            "signing_group.update"
        };
        audit.push(AccountChange {
            account_id: account,
            at,
            actor: Some((user.id, user.name.clone())),
            client_ip: ip.clone(),
            action: action.into(),
            details: json!({"signingGroupId":g.id.0.to_string()}),
        });
        if !delete {
            groups.push(g)
        }
    }
    tx.audit_directory(&lock, &audit)
        .await
        .map_err(store_error)?;
    tx.commit().await.map_err(store_error)?;
    let status = if create {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(if single {
            results.pop().ok_or(ApiError::Internal)?
        } else {
            json!({"groups":results})
        }),
    ))
}

pub(crate) fn bad_group(reason: &str) -> ApiError {
    ApiError::InvalidParameterAt {
        path: format!("signingGroupId ({reason})"),
    }
}

pub(crate) const OFF: &str = "Signing groups are turned off.";
pub(crate) const NO_GROUP: &str = "The signing group does not exist.";
pub(crate) const NO_MEMBERS: &str = "The signing group has no members.";

pub(crate) fn twice() -> ApiError {
    bad_group("The group occurs twice at one routing order.")
}

pub(crate) async fn lookup(
    tx: &mut dyn Tx,
    state: &ApiState,
    account: signxline_core::AccountId,
    id: Id,
    sending: bool,
) -> Result<Result<Group, &'static str>, ApiError> {
    if !allow_signing_groups(tx, state, account).await? {
        return Ok(Err(OFF));
    }
    Ok(
        match tx.signing_group(account, id).await.map_err(store_error)? {
            None => Err(NO_GROUP),
            Some(g) if sending && g.members.is_empty() => Err(NO_MEMBERS),
            Some(g) => Ok(g),
        },
    )
}

pub(crate) async fn resolve(
    tx: &mut dyn Tx,
    state: &ApiState,
    account: signxline_core::AccountId,
    row: &mut signxline_store::RecipientRow,
    sending: bool,
) -> Result<(), ApiError> {
    if let Some(place) = &mut row.group {
        let g = lookup(tx, state, account, place.id, sending)
            .await?
            .map_err(bad_group)?;
        place.name = g.name;
        if row.name.trim().is_empty() {
            row.name.clone_from(&place.name);
        }
    }
    Ok(())
}

pub(crate) fn unique<'a>(
    rows: impl Iterator<Item = &'a signxline_store::RecipientRow>,
) -> Result<(), ApiError> {
    let mut seen = BTreeSet::new();
    for r in rows {
        if let Some(id) = r.group_id()
            && !seen.insert((r.routing_order, id))
        {
            return Err(twice());
        }
    }
    Ok(())
}

/// The envelope is locked. A second tab neither takes nor releases a hold.
pub(crate) async fn holds(tx: &mut dyn Tx, t: &Target<'_>, release: bool) -> Result<(), ApiError> {
    let changes = tx
        .sync_holds(t.envelope_id, t.state.session_idle, t.now)
        .await
        .map_err(store_error)?;
    if changes.is_empty() {
        return Ok(());
    }
    let status = tx
        .get_envelope(t.account().id, t.envelope_id, &t.viewer(), t.kind)
        .await
        .map_err(store_error)?
        .ok_or_else(|| t.missing())?
        .status;
    let system = t.writer.for_audit(signxline_core::audit::Actor::System);
    let lapse = Target {
        writer: &system,
        client_ip: None,
        ..*t
    };
    for (id, taken) in changes {
        let released = release && t.writer.signer().is_some_and(|g| g.at.recipient == id);
        let action = if taken {
            "hold_taken"
        } else if released {
            "hold_released"
        } else {
            "hold_lapsed"
        };
        let target = if taken || released { t } else { &lapse };
        let details = BTreeMap::from([("recipient_id".into(), id.to_string())]);
        append_audit(tx, target, vec![(audit_effect(action, details), status)]).await?;
    }
    Ok(())
}

/// Whether [`observe`] may write for `t`: only an envelope with an
/// outstanding hold may.
async fn observe_due(tx: &mut dyn Tx, t: &Target<'_>) -> Result<bool, ApiError> {
    Ok(t.kind == signxline_store::EnvelopeKind::Envelope
        && tx
            .recipients(t.account().id, &t.viewer(), t.envelope_id, t.kind)
            .await
            .map_err(store_error)?
            .iter()
            .any(|r| {
                r.group.as_ref().is_some_and(|g| g.active)
                    && matches!(
                        r.status,
                        signxline_core::envelope::RecipientStatus::Sent
                            | signxline_core::envelope::RecipientStatus::Delivered
                    )
            }))
}

/// Any of `targets` [`observe`] may write for, read in `tx`.
pub(crate) async fn any_observe_due(
    tx: &mut dyn Tx,
    targets: &[Target<'_>],
) -> Result<bool, ApiError> {
    for t in targets {
        if observe_due(&mut *tx, t).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A transaction to read `targets` in, each observed: one that only reads
/// (#118) unless a hold of one of them may change, else a write transaction
/// in which each was [`observe`]d.
pub(crate) async fn begin_observed<'s>(
    state: &'s ApiState,
    targets: &[Target<'_>],
) -> Result<Box<dyn Tx + 's>, ApiError> {
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    if !any_observe_due(&mut *tx, targets).await? {
        return Ok(tx);
    }
    tx.rollback().await.map_err(store_error)?;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    for t in targets {
        observe(&mut *tx, t).await?;
    }
    Ok(tx)
}

/// Only an envelope with an outstanding hold needs a lock on a read.
pub(crate) async fn observe(tx: &mut dyn Tx, t: &Target<'_>) -> Result<(), ApiError> {
    if observe_due(&mut *tx, t).await?
        && tx
            .lock_envelope(t.account().id, &t.viewer(), t.envelope_id, t.kind)
            .await
            .map_err(store_error)?
    {
        holds(tx, t, false).await?;
    }
    Ok(())
}

pub(crate) async fn freeze(tx: &mut dyn Tx, t: &Target<'_>) -> Result<(), ApiError> {
    for row in tx
        .recipients(t.account().id, &t.viewer(), t.envelope_id, t.kind)
        .await
        .map_err(store_error)?
    {
        if let Some(id) = row.group_id() {
            let mut members = tx.mail_members(id, None).await.map_err(store_error)?;
            members.sort_by_cached_key(|m| m.email.to_ascii_lowercase());
            tx.freeze_members(row.recipient_id_guid, &members)
                .await
                .map_err(store_error)?;
        }
    }
    Ok(())
}

pub(crate) async fn sent(
    tx: &mut dyn Tx,
    t: &Target<'_>,
    status: EnvelopeStatus,
) -> Result<(), ApiError> {
    let mut events = vec![];
    for row in tx
        .recipients(t.account().id, &t.viewer(), t.envelope_id, t.kind)
        .await
        .map_err(store_error)?
    {
        if let Some(g) = row.group {
            let details = BTreeMap::from([
                ("recipient_id".into(), row.recipient_id.to_string()),
                ("signing_group_id".into(), g.id.0.to_string()),
                ("signing_group_name".into(), g.name),
            ]);
            events.push((audit_effect("sent_to_group", details), status));
        }
    }
    if !events.is_empty() {
        append_audit(tx, t, events).await?
    }
    Ok(())
}
