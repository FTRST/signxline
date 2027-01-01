use super::*;
use crate::{authorizations, users};
use ApiError::{InvalidRequestParameter as Invalid, RevisionChanged as Gone};
use axum::{extract::Path, http::Method};
use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use signxline_core::UserId;
use signxline_store::{
    AuthorizationQuery, BrandId, DirectoryGroup, DirectoryQuery, DirectoryUser, RightsLock,
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Action {
    List,
    Groups,
    Grants,
    Invite,
    Update(UserId),
    Resend(UserId),
    Close(UserId),
    Reopen(UserId),
    CreateGroup,
    EditGroup(i64),
    DeleteGroup(i64),
    End(UserId),
}
impl Action {
    pub fn writes(self) -> bool {
        !matches!(self, Self::List | Self::Groups | Self::Grants)
    }
}

#[derive(Deserialize)]
struct Id<T> {
    id: T,
}

pub(super) fn routes() -> Router<Arc<ApiState>> {
    use Action::*;
    let api = Router::new()
        .route(
            "/members",
            get(|s, h, u| call(s, h, u, List, None))
                .post(|s, h, u, r: Request| call(s, h, u, Invite, Some(r))),
        )
        .route(
            "/members/{id}",
            axum::routing::patch(|s, h, u, Path(Id { id }), r: Request| {
                call(s, h, u, Update(id), Some(r))
            }),
        )
        .route(
            "/members/{id}/resend",
            post(|s, h, u, Path(Id { id }), r: Request| call(s, h, u, Resend(id), Some(r))),
        )
        .route(
            "/members/{id}/close",
            post(|s, h, u, Path(Id { id }), r: Request| call(s, h, u, Close(id), Some(r))),
        )
        .route(
            "/members/{id}/reopen",
            post(|s, h, u, Path(Id { id }), r: Request| call(s, h, u, Reopen(id), Some(r))),
        )
        .route(
            "/groups",
            get(|s, h, u| call(s, h, u, Groups, None))
                .post(|s, h, u, r: Request| call(s, h, u, CreateGroup, Some(r))),
        )
        .route(
            "/groups/{id}",
            axum::routing::patch(|s, h, u, Path(Id { id }), r: Request| {
                call(s, h, u, EditGroup(id), Some(r))
            })
            .delete(|s, h, u, Path(Id { id }), r: Request| call(s, h, u, DeleteGroup(id), Some(r))),
        )
        .route("/grants", get(|s, h, u| call(s, h, u, Grants, None)))
        .route(
            "/grants/{id}",
            axum::routing::delete(|s, h, u, Path(Id { id }), r: Request| {
                call(s, h, u, End(id), Some(r))
            }),
        );
    Router::new()
        .nest("/console/api", api.clone())
        .nest("/console/visit/{visit}/api", api)
}
async fn call(
    s: State<Arc<ApiState>>,
    h: HeaderMap,
    axum::extract::OriginalUri(u): axum::extract::OriginalUri,
    a: Action,
    r: Option<Request>,
) -> Result<Response, ApiError> {
    let e = match dispatch(s, h, u, Operation::Members(a), r, None).await {
        Ok(response) => return Ok(response),
        Err(e) => e,
    };
    let reason = match &e {
        Invalid => "invalid",
        ApiError::InvalidParameterAt { path } => path.strip_prefix("members.").unwrap_or("invalid"),
        ApiError::AccountLacksPermissions {
            setting: "suspended",
        } => "suspended",
        ApiError::AccountLacksPermissions {
            setting: "quotas.users",
        } => "seats",
        _ => return Err(e),
    };
    Ok((
        e.status(),
        Json(json!({"errorCode":e.code(),"message":e.message(),"reason":reason})),
    )
        .into_response())
}

fn revision(v: Value) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(v.to_string()))
}
fn member_revision(u: &DirectoryUser) -> String {
    revision(json!([
        u.id,
        u.status,
        u.profile,
        u.groups,
        u.expires.map(|t| t.unix_timestamp_nanos().to_string())
    ]))
}
fn group_revision(g: &DirectoryGroup, brands: &[BrandId]) -> String {
    revision(json!([g.id, g.name, g.profile, brands]))
}
fn brands_of(all: &[(i64, BrandId)], group: i64) -> Vec<BrandId> {
    let own = all.iter().filter(|(g, _)| *g == group);
    own.map(|(_, b)| *b).collect()
}
fn grant_revision(g: &signxline_store::Authorization) -> Result<String, ApiError> {
    Ok(revision(json!([g.id, authorizations::recorded(g)?])))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct Filters {
    offset: i64,
    search: String,
    status: String,
}
async fn list(
    ctx: &mut Context<'_>,
    a: signxline_core::AccountId,
    action: Action,
) -> Result<Value, ApiError> {
    let axum::extract::Query(Filters {
        offset,
        search,
        status,
    }) = axum::extract::Query::try_from_uri(ctx.uri).map_err(|_| Invalid)?;
    if offset < 0 || search.contains('\0') || status.contains('\0') {
        return Err(Invalid);
    }
    if action == Action::Grants {
        let mut q = AuthorizationQuery {
            account_wide: true,
            count: 50,
            offset,
            ..Default::default()
        };
        let (mut total, rows) = ctx.tx.authorizations(a, &q).await.map_err(store_error)?;
        if rows.is_empty() && offset > 0 {
            q.offset = 0;
            q.count = 1;
            total = ctx.tx.authorizations(a, &q).await.map_err(store_error)?.0;
        }
        let people = DirectoryQuery {
            ids: rows
                .iter()
                .flat_map(|g| [&g.principal, &g.agent])
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .cloned()
                .collect(),
            system: true,
            ..Default::default()
        };
        let people = ctx
            .tx
            .directory_any_status(a, &people)
            .await
            .map_err(store_error)?
            .rows;
        let person = |id: &String| {
            let u = people.iter().find(|u| u.id == *id);
            json!({"id":id,"name":u.map(|u| &u.name),"email":u.map(|u| &u.email)})
        };
        let mut grants = vec![];
        for g in rows {
            grants.push(
                json!({"id":g.id,"principal":person(&g.principal),"agent":person(&g.agent),
                "permission":g.permission,"start":crate::model::opt_date_time(g.start)?,
                "end":crate::model::opt_date_time(g.end)?,"revision":grant_revision(&g)?}),
            );
        }
        return Ok(json!({"total":total,"grants":grants}));
    }
    let mut q = DirectoryQuery {
        all_profiles: true,
        ..Default::default()
    };
    let profiles = ctx
        .tx
        .directory_profiles(a, &q)
        .await
        .map_err(store_error)?;
    if action == Action::Groups {
        q.page = Some((0, i64::MAX));
        q.counts = true;
        q.kinds = ["custom", "everyone", "administrators"]
            .map(String::from)
            .into();
        let page = ctx.tx.directory_groups(a, &q).await.map_err(store_error)?;
        let own = ctx.tx.group_brands(a).await.map_err(store_error)?;
        // Without the setting nobody can change brands, so the page doesn't show them.
        let brands = if crate::account_settings::can_brand(ctx.tx, ctx.state, a).await? {
            ctx.tx.brands(a).await.map_err(store_error)?
        } else {
            vec![]
        };
        let brands: Vec<_> = brands
            .iter()
            .map(|b| json!({"id":b.id,"name":b.name}))
            .collect();
        let groups = page
            .rows
            .iter()
            .map(|(g, n)| {
                let own = brands_of(&own, g.id);
                json!({"brands":own, "id":g.id, "name":g.name, "profile":g.profile, "members":n,
                "kind":g.builtin.as_deref().unwrap_or("custom"), "revision":group_revision(g, &own)})
            })
            .collect::<Vec<_>>();
        let profiles = profiles
            .iter()
            .map(|p| json!({"id":p.id,"name":p.name,"admin":p.admin}))
            .collect::<Vec<_>>();
        return Ok(json!({"groups":groups,"profiles":profiles,"brands":brands}));
    }
    q.page = Some((offset, 50));
    q.by_name = true;
    q.system = true;
    q.search = (!search.is_empty()).then(|| search.to_lowercase());
    q.statuses = ["active", "activationsent", "disabled", "closed"]
        .into_iter()
        .filter(|s| status.is_empty() || status.eq_ignore_ascii_case(s))
        .map(String::from)
        .collect();
    if q.statuses.is_empty() {
        return Err(Invalid);
    }
    let page = ctx
        .tx
        .directory_any_status(a, &q)
        .await
        .map_err(store_error)?;
    let actor = ctx.grant.user_id.to_string();
    let members = page
        .rows
        .iter()
        .map(|u| {
            let admin = profiles.iter().any(|p| p.id == u.profile && p.admin);
            json!({"id":u.id,"name":u.name,"email":u.email,"status":u.status,
            "profile":u.profile,"groups":u.groups,"admin":admin,
            "self":actor==u.id,"invited":u.invited,"revision":member_revision(u)})
        })
        .collect::<Vec<_>>();
    Ok(json!({"members":members,"total":page.total}))
}

fn body(bytes: &[u8], keys: &[&str]) -> Result<Value, ApiError> {
    let v: Value = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(bytes).map_err(|_| Invalid)?
    };
    if !v
        .as_object()
        .is_some_and(|o| o.keys().all(|k| keys.contains(&k.as_str())))
    {
        return Err(Invalid);
    }
    Ok(v)
}
fn member(bytes: &[u8], invite: bool) -> Result<Value, ApiError> {
    let v = body(
        bytes,
        if invite {
            &["name", "email", "profile", "groups"]
        } else {
            &["profile", "groups"]
        },
    )?;
    let groups = v["groups"]
        .as_array()
        .ok_or(Invalid)?
        .iter()
        .map(|id| json!({"groupId":id}))
        .collect::<Vec<_>>();
    let mut row = json!({"permissionProfileId":v["profile"],"groupList":groups});
    if invite {
        row["userName"] = v["name"].clone();
        row["email"] = v["email"].clone();
    }
    Ok(row)
}

pub(super) async fn handle(
    ctx: &mut Context<'_>,
    action: Action,
    lock: Option<RightsLock>,
    bytes: &[u8],
    ip: Option<String>,
) -> Result<Response, ApiError> {
    use crate::Operation::*;
    use Action::*;
    let auth = policy::authorize_console(
        ctx,
        Resource {
            operation: Operation::Members(action),
            envelope_id: None,
        },
    )
    .await?;
    let a = auth.account.ok_or(ApiError::UserLacksPermissions)?.id;
    if !action.writes() {
        return Ok(Json(list(ctx, a, action).await?).into_response());
    }
    let lock = lock.ok_or(ApiError::Internal)?;
    let held = ctx.held.as_ref().ok_or(ApiError::Internal)?;
    let user = ctx
        .tx
        .get_user(held.actor)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::UserAuthenticationFailed)?;
    let access = users::Access {
        state: ctx.state,
        held,
        lock: &lock,
        user: &user,
        ip,
        console: true,
    };
    let expected = policy::single(ctx.headers, "if-match");
    let mut one = None;
    // What the group has, and what it is to have.
    let mut brands = (vec![], None);
    let (op, method, input) = match action {
        Invite => {
            crate::limits::check(held.suspension, true)?;
            (
                UsersPostUsers,
                Method::POST,
                json!({"newUsers":[member(bytes,true)?]}),
            )
        }
        Update(id) | Close(id) | Reopen(id) | Resend(id) => {
            let id = id.to_string();
            let q = DirectoryQuery {
                ids: vec![id.clone()],
                system: true,
                ..Default::default()
            };
            let u = ctx
                .tx
                .directory_any_status(a, &q)
                .await
                .map_err(store_error)?
                .rows
                .pop()
                .ok_or(Gone)?;
            revision::compare(expected, &member_revision(&u))?;
            ctx.access.affected_ids.push(id.clone());
            one = Some(id);
            if !matches!(action, Update(_)) {
                body(bytes, &[])?;
            }
            match action {
                Close(_) => (UsersDeleteUsers, Method::DELETE, json!({})),
                Resend(_) => (
                    UserPutUser,
                    Method::PUT,
                    json!({"userStatus":"ActivationSent"}),
                ),
                Reopen(_) => (UserPutUser, Method::PUT, json!({"userStatus":"Active"})),
                _ => (UserPutUser, Method::PUT, member(bytes, false)?),
            }
        }
        CreateGroup | EditGroup(_) | DeleteGroup(_) => {
            let mut row = json!({});
            if let EditGroup(id) | DeleteGroup(id) = action {
                let q = DirectoryQuery {
                    groups: [id].into(),
                    ..Default::default()
                };
                let (g, _) = ctx
                    .tx
                    .directory_groups(a, &q)
                    .await
                    .map_err(store_error)?
                    .rows
                    .pop()
                    .ok_or(Gone)?;
                let own = ctx.tx.group_brands(a).await.map_err(store_error)?;
                brands.0 = brands_of(&own, id);
                revision::compare(expected, &group_revision(&g, &brands.0))?;
                ctx.access.affected_ids.push(id.to_string());
                row["groupId"] = json!(id.to_string());
            }
            let (op, m) = if matches!(action, DeleteGroup(_)) {
                body(bytes, &[])?;
                (GroupsDeleteGroups, Method::DELETE)
            } else {
                let v = body(bytes, &["name", "profile", "brands"])?;
                if let Some(ids) = v.get("brands") {
                    if !crate::account_settings::can_brand(ctx.tx, ctx.state, a).await? {
                        return Err(ApiError::UserLacksPermissions);
                    }
                    let ids = serde_json::from_value::<Vec<BrandId>>(ids.clone());
                    brands.1 = Some(ids.map_err(|_| users::refused("invalid"))?);
                }
                if let Some(name) = v.get("name") {
                    row["groupName"] = name.clone();
                }
                if let Some(p) = v.get("profile") {
                    row["permissionProfileId"] = p.clone();
                }
                if action == CreateGroup {
                    (GroupsPostGroups, Method::POST)
                } else {
                    (GroupsPutGroups, Method::PUT)
                }
            };
            (op, m, json!({"groups":[row]}))
        }
        End(id) => {
            let q = AuthorizationQuery {
                account_wide: true,
                id: Some(id.to_string()),
                count: 1,
                ..Default::default()
            };
            let g = ctx
                .tx
                .authorizations(a, &q)
                .await
                .map_err(store_error)?
                .1
                .pop()
                .ok_or(Gone)?;
            revision::compare(expected, &grant_revision(&g)?)?;
            body(bytes, &[])?;
            ctx.access.affected_ids.push(g.id.clone());
            authorizations::save(
                ctx.tx,
                &access,
                crate::envelopes::now_millis(&*ctx.state.oauth.clock),
                &g,
                Some(&g),
                true,
            )
            .await?;
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        _ => return Err(ApiError::Internal),
    };
    let req = users::RequestData {
        op,
        method,
        input: Some(input),
        q: Default::default(),
        one: one.as_deref(),
        group: None,
        codes: vec![None],
    };
    let (_, Json(answer)) = users::apply(ctx.tx, access, req).await?;
    for key in ["newUsers", "groups"] {
        if let Some(code) = answer[key][0]["errorDetails"]["errorCode"].as_str() {
            return Err(users::refused(match code {
                "USER_ALREADY_EXISTS_IN_ACCOUNT" => "known",
                "USER_LIMIT_EXCEEDED" => "seats",
                "RATE_LIMIT_EXCEEDED" => "mails",
                _ => "invalid",
            }));
        }
    }
    if let (own, Some(wanted)) = brands {
        let id = answer["groups"][0]["groupId"].as_str();
        let id = id.and_then(|s| s.parse().ok()).ok_or(ApiError::Internal)?;
        let missing = |of: &[BrandId], from: &[BrandId]| -> Vec<BrandId> {
            from.iter().filter(|b| !of.contains(b)).copied().collect()
        };
        ctx.tx
            .change_group_brands(&lock, id, &missing(&own, &wanted), &missing(&wanted, &own))
            .await
            .map_err(|e| match e {
                signxline_store::StoreError::NotFound => users::refused("invalid"),
                e => store_error(e),
            })?;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}
