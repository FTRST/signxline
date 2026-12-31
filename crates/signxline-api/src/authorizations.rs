//! Direct grants between active members of one account.
use crate::{
    ApiError, ApiState, Caller, Operation,
    account_settings::body_of,
    envelopes::{PathParams, client_ip, now_millis, path_param, store_error},
    json::parse_json,
    names, users,
};
use ApiError::{
    InvalidRequestParameter as Invalid, ResourceNotFound as Missing, UserLacksPermissions as Denied,
};
use axum::response::{IntoResponse, Response};
use axum::{
    Json,
    extract::{Query, Request, State, rejection::QueryRejection},
    http::{Method, StatusCode},
};
use serde_json::{Value, json};
use signxline_core::UserId;
use signxline_store::{AccountChange, Authorization, AuthorizationQuery, NewJob, Tx};
use std::sync::Arc;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

fn date(v: &Value) -> Result<Option<OffsetDateTime>, ApiError> {
    if v.is_null() {
        return Ok(None);
    }
    let at = OffsetDateTime::parse(v.as_str().ok_or(Invalid)?, &Rfc3339).map_err(|_| Invalid)?;
    // SQLite compares dates by the millisecond, so nothing finer is kept.
    Ok(Some(
        at.replace_millisecond(at.millisecond())
            .map_err(|_| Invalid)?,
    ))
}

pub(crate) fn recorded(row: &Authorization) -> Result<Value, ApiError> {
    Ok(json!({
    "principalId":row.principal,"agentId":row.agent,"permission":row.permission,
    "startAt":crate::model::opt_date_time(row.start)?,"endAt":crate::model::opt_date_time(row.end)?,
    "taskSource":row.task_source,"taskType":row.task_type
    }))
}

async fn show(tx: &mut dyn Tx, caller: &Caller, row: &Authorization) -> Result<Value, ApiError> {
    let permission = match row.permission.as_str() {
        "edit" => "Edit",
        "send" => "Send",
        "manage" => "Manage",
        _ => return Err(ApiError::Internal),
    };
    let mut v = json!({"authorizationId":row.id,"permission":permission});
    for (key, id) in [("principalUser", &row.principal), ("agentUser", &row.agent)] {
        let u = tx
            .get_user(id.parse().map_err(|_| ApiError::Internal)?)
            .await
            .map_err(store_error)?
            .ok_or(Missing)?;
        v[key] = json!({"userId":id,"accountId":caller.account.id,"name":u.name,"email":u.email});
    }
    for (key, value) in [
        ("taskSource", &row.task_source),
        ("taskType", &row.task_type),
    ] {
        if let Some(value) = value {
            v[key] = json!(value);
        }
    }
    for (key, at) in [("startDate", row.start), ("endDate", row.end)] {
        if let Some(t) = at {
            v[key] = json!(crate::model::date_time(t)?);
        }
    }
    Ok(v)
}

pub(crate) async fn handle(
    axum::Extension(op): axum::Extension<Operation>,
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    q: Result<Query<users::Options>, QueryRejection>,
    req: Request,
) -> Result<Response, ApiError> {
    use Operation::*;
    let Query(q) = q.map_err(|_| Invalid)?;
    let method = req.method().clone();
    let ip = client_ip(&req);
    let account = caller.account.id;
    let actor = &caller.guard.principal.user;
    let id = path_param(&params, "userId")?
        .parse()
        .map_err(|_| ApiError::UserNotFound)?;
    let single = matches!(
        op,
        UserAuthorizationGetUserAuthorization
            | UserAuthorizationUpdateUserAuthorization
            | UserAuthorizationDeleteUserAuthorization
    );
    let key = if single {
        Some(path_param(&params, "authorizationId")?.to_owned())
    } else {
        None
    };
    if q.values().any(|s| s.contains('\0')) || key.as_ref().is_some_and(|s| s.contains('\0')) {
        return Err(Invalid);
    }
    let read = method == Method::GET || method == Method::HEAD;
    let bytes = if read || (single && method == Method::DELETE) {
        None
    } else {
        Some(body_of(req).await?)
    };
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let lock = if read {
        tx.share_rights(account).await
    } else {
        tx.change_rights(account).await
    }
    .map_err(store_error)?;
    let held = tx
        .rights_of(&lock, actor.id, actor.id)
        .await
        .map_err(store_error)?
        .ok_or(Denied)?;
    caller.check.member(held.rights, held.suspension)?;
    let user = tx
        .resolve_user(account, id)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::UserNotFound)?;
    let admin = held.rights.has(signxline_core::rights::Right::Admin);
    let agent_list = op == UserAgentAuthorizationsGetAgentUserAuthorizations;
    if !agent_list && user != actor.id && !admin {
        return Err(Denied);
    }
    let at = now_millis(&*state.oauth.clock);
    let mut filter = AuthorizationQuery {
        user: user.to_string(),
        count: 100,
        ..Default::default()
    };
    if read {
        (filter.offset, filter.count) = users::bounds(&q, 100)?;
        filter.agent = agent_list;
        // A member may look up grants they issued to this agent.
        if agent_list && !admin {
            filter.principal = Some(actor.id.to_string());
        }
        filter.id = key;
        filter.task_type = q.get("task_type").cloned();
        filter.task_source = q.get("task_source").cloned();
        // Closing either membership removes its grants, even for include_closed_users.
        for key in ["active_only", "include_closed_users"] {
            if let Some(value) = q.get(key)
                && !matches!(value.to_ascii_lowercase().as_str(), "true" | "false")
            {
                return Err(Invalid);
            }
        }
        filter.email = q.get("email_substring").cloned();
        filter.name = q.get("user_name_substring").cloned();
        if let Some(s) = q.get("permissions") {
            filter.permissions = s
                .split(',')
                .map(|p| p.trim().to_ascii_lowercase())
                .collect()
        }
        if !single
            && q.get("active_only")
                .is_none_or(|s| s.eq_ignore_ascii_case("true"))
        {
            filter.active = Some(at);
        }
        let (mut total, rows) = tx
            .authorizations(account, &filter)
            .await
            .map_err(store_error)?;
        if rows.is_empty() && filter.offset > 0 {
            filter.offset = 0;
            filter.count = 1;
            total = tx
                .authorizations(account, &filter)
                .await
                .map_err(store_error)?
                .0;
        }
        let mut values = vec![];
        for row in rows {
            values.push(show(&mut *tx, &caller, &row).await?);
        }
        tx.rollback().await.map_err(store_error)?;
        return Ok((
            StatusCode::OK,
            Json(if single {
                values.pop().ok_or(Missing)?
            } else {
                users::page(&q, "authorizations", 100, total, values.into_iter().map(Ok))?
            }),
        )
            .into_response());
    }
    let bytes = bytes.as_deref().unwrap_or_default();
    let body = match op {
        UserAuthorizationCreateUserAuthorization => {
            parse_json::<names::UserAuthorizationCreateRequest>(bytes)?.0
        }
        UserAuthorizationUpdateUserAuthorization => {
            parse_json::<names::UserAuthorizationUpdateRequest>(bytes)?.0
        }
        UserAuthorizationsPostUserAuthorizations => crate::json::directory_batch(
            bytes,
            |v: names::UserAuthorizationsRequest| v.0,
            "authorizations",
        )?,
        UserAuthorizationsDeleteUserAuthorizations => crate::json::directory_batch(
            bytes,
            |v: names::UserAuthorizationsDeleteRequest| v.0,
            "authorizations",
        )?,
        _ => Value::Null,
    };
    let batch = matches!(
        op,
        UserAuthorizationsPostUserAuthorizations | UserAuthorizationsDeleteUserAuthorizations
    );
    let entries = if batch {
        users::entries(&body, "authorizations")?
    } else {
        std::slice::from_ref(&body)
    };
    let (_, mut rows) = tx
        .authorizations(account, &filter)
        .await
        .map_err(store_error)?;
    let mut results = vec![];
    let delete = method == Method::DELETE;
    let access = users::Access {
        state: &state,
        lock: &lock,
        held: &held,
        user: actor,
        ip,
        console: false,
    };
    for entry in entries {
        let validation = async {
            if entry["permission"]
                .as_str()
                .is_some_and(|p| p.eq_ignore_ascii_case("sign"))
            {
                return Err(ApiError::NotImplementedInThisRelease {
                    field: "permission",
                });
            }
            let existing = if batch && delete {
                Some(entry.as_str().ok_or(Invalid)?)
            } else if batch {
                entry["authorizationId"].as_str()
            } else {
                key.as_deref()
            };
            let old = existing
                .map(|id| rows.iter().find(|r| r.id == id).cloned().ok_or(Missing))
                .transpose()?;
            let mut row = if let Some(r) = old.clone() {
                r
            } else {
                if delete || rows.len() >= 100 {
                    return Err(Invalid);
                }
                let a = &entry["agentUser"];
                if a.get("accountId")
                    .is_some_and(|v| v != &account.to_string())
                {
                    return Err(Invalid);
                }
                let given = a["userId"]
                    .as_str()
                    .ok_or(Invalid)?
                    .parse()
                    .map_err(|_| Invalid)?;
                let agent = tx
                    .resolve_user(account, given)
                    .await
                    .map_err(store_error)?
                    .ok_or(ApiError::UserNotFound)?;
                if agent == user || rows.iter().any(|r| r.agent == agent.to_string()) {
                    return Err(Invalid);
                }
                Authorization {
                    task_type: None,
                    task_source: None,
                    id: UserId::new().to_string(),
                    agent: agent.to_string(),
                    principal: user.to_string(),
                    permission: String::new(),
                    start: Some(at),
                    end: None,
                }
            };
            if !delete {
                if old.is_none() || entry.get("permission").is_some() {
                    row.permission = entry["permission"]
                        .as_str()
                        .ok_or(Invalid)?
                        .to_ascii_lowercase();
                    match row.permission.as_str() {
                        "manage" | "edit" | "send" => {}
                        _ => return Err(Invalid),
                    }
                }
                for (key, field) in [
                    ("taskSource", &mut row.task_source),
                    ("taskType", &mut row.task_type),
                ] {
                    if let Some(value) = entry.get(key) {
                        *field = Some(
                            value
                                .as_str()
                                .filter(|s| s.len() <= 128 && !s.contains('\0'))
                                .ok_or(Invalid)?
                                .to_owned(),
                        );
                    }
                }
                if entry.get("startDate").is_some() {
                    row.start = date(&entry["startDate"])?
                }
                if entry.get("endDate").is_some() {
                    row.end = date(&entry["endDate"])?
                }
                if row.start.zip(row.end).is_some_and(|(s, e)| s >= e) {
                    return Err(Invalid);
                }
            }
            Ok((row, old))
        }
        .await;
        let (row, old) = match validation {
            Ok(pair) => pair,
            Err(err)
                if batch
                    && matches!(
                        err,
                        Invalid
                            | Missing
                            | ApiError::UserNotFound
                            | ApiError::NotImplementedInThisRelease { .. }
                    ) =>
            {
                let mut result = json!({"success":"false","errorMessage":format!("{}: {}",err.code(),err.message())});
                if delete && entry.is_string() {
                    result["authorizationId"] = entry.clone();
                }
                results.push(result);
                continue;
            }
            Err(err) => return Err(err),
        };
        save(&mut *tx, &access, at, &row, old.as_ref(), delete).await?;
        rows.retain(|r| r.id != row.id);
        let v = if delete {
            json!({"authorizationId":row.id,"success":"true","errorMessage":""})
        } else {
            let v = show(&mut *tx, &caller, &row).await?;
            rows.push(row);
            if batch {
                json!({"authorization":v,"success":"true","errorMessage":""})
            } else {
                v
            }
        };
        results.push(v);
    }
    tx.commit_for(held).await.map_err(store_error)?;
    if single && delete {
        return Ok(StatusCode::OK.into_response());
    }
    Ok((
        if method == Method::POST {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(if batch {
            json!({"results":results})
        } else {
            results.pop().ok_or(Invalid)?
        }),
    )
        .into_response())
}

pub(crate) async fn save(
    tx: &mut dyn Tx,
    access: &users::Access<'_>,
    at: OffsetDateTime,
    row: &Authorization,
    old: Option<&Authorization>,
    delete: bool,
) -> Result<(), ApiError> {
    let lock = access.lock;
    let account = lock.account();
    tx.save_authorization(lock, row, delete)
        .await
        .map_err(store_error)?;
    let action = if delete {
        "authorization.delete"
    } else if old.is_some() {
        "authorization.update"
    } else {
        "authorization.create"
    };
    let before = old.map(recorded).transpose()?;
    let after = (!delete).then(|| recorded(row)).transpose()?;
    tx.append_account_change(&AccountChange {
        account_id: account,
        actor: Some((access.held.actor, access.user.name.clone())),
        at,
        client_ip: access.ip.clone(),
        action: action.into(),
        details: json!({"authorizationId":row.id,"old":before,"new":after}),
    })
    .await
    .map_err(store_error)?;
    if old.is_none() {
        tx.enqueue_job(NewJob {
            kind: signxline_store::AUTHORIZATION_KIND.into(),
            payload: json!({"account":account,"principal":row.principal,"id":row.id}),
            run_at: Some(at),
            ..Default::default()
        })
        .await
        .map_err(store_error)?;
    }
    Ok(())
}
