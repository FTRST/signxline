//! Same-origin operations with browser credentials.
mod actions;
mod assets;
mod brands;
#[cfg(test)]
mod denied_cells;
mod dependencies;
mod desktop;
mod edit;
mod fields;
mod keys;
mod members;
mod operator;
mod pages;
mod people;
mod permissions;
mod policy;
mod preparation;
mod read;
mod receipt;
mod review;
mod settings;
pub(crate) use review::Seal;
mod revision;
mod session;
mod upload;
mod visit;
pub use settings::VisitKind;
pub use visit::{TicketInput, issue_visit};
mod workflow;
use policy::{Operation, Resource};

use crate::{ApiError, ApiState, envelopes::store_error};
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, Uri},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Serialize;
use signxline_core::{AccountId, EnvelopeId, UserId, envelope::Folder};
use signxline_oauth::{console, host::require_oauth_host};
use signxline_store::{ConsoleGrant, Tx, Viewer};
use std::sync::Arc;
use time::OffsetDateTime;

pub fn console_router(state: Arc<ApiState>) -> Router {
    Router::new()
        .merge(brands::routes())
        .merge(keys::routes())
        .merge(members::routes())
        .merge(operator::routes())
        .route(
            "/console/api/desktop",
            get(|s, h, u| run(s, h, u, Operation::Desktop)),
        )
        .route("/console/", get(assets::page))
        .route("/console/assets/{name}", get(assets::file))
        .route(
            "/console/{*path}",
            axum::routing::any(|| async { StatusCode::NOT_FOUND }),
        )
        .route("/console/open/{ticket}", get(visit::open))
        .route("/console/visit/{visit}/", get(visit::page))
        .merge(operations("/console/api", &state))
        .merge(operations("/console/visit/{visit}/api", &state))
        .route(
            "/console/visit/{visit}/api/step",
            post(|s, h, u, Json(change)| run(s, h, u, Operation::Step(change))),
        )
        .route(
            "/console/visit/{visit}/api/finish",
            post(|s, h, u, Json(finish)| run(s, h, u, Operation::Finish(finish))),
        )
        .route("/console/visit/{visit}/api/exit", get(visit::exit))
        .with_state(state.clone())
        .merge(console::login_router(state.oauth.clone()))
        .layer(middleware::from_fn(crate::guard::refuse_delegation))
        .layer(middleware::from_fn_with_state(
            state.oauth.clone(),
            require_oauth_host,
        ))
        .layer(middleware::from_fn(private))
}

/// The same for a login and for a visit. `policy::door` tells them apart by
/// the path.
fn operations(base: &str, state: &ApiState) -> Router<Arc<ApiState>> {
    let at = |path: &str| format!("{base}{path}");
    Router::new()
        .route(
            &at("/session"),
            get(|s, h, u| run(s, h, u, Operation::Session)),
        )
        .route(
            &at("/folders"),
            get(|s, h, u| run(s, h, u, Operation::Folders)),
        )
        .route(
            &at("/envelopes"),
            get(|s, h, u| run(s, h, u, Operation::List)).post(|s, h, u, request: Request| {
                dispatch(s, h, u, Operation::Create, Some(request), None)
            }),
        )
        .route(
            &at("/uploads"),
            post(upload::receive).layer(axum::extract::DefaultBodyLimit::max(
                usize::try_from(state.config.document_max_bytes)
                    .unwrap_or(usize::MAX)
                    .saturating_add(16384),
            )),
        )
        .route(
            &at("/envelopes/{id}"),
            get(|s, h, u, axum::extract::Path(key)| run(s, h, u, Operation::Snapshot(key))).patch(
                |s, h, u, axum::extract::Path(key), request: Request| {
                    dispatch(s, h, u, Operation::Save(key), Some(request), None)
                },
            ),
        )
        .route(
            &at("/envelopes/{id}/preparation"),
            post(|s, h, u, axum::extract::Path(key)| run(s, h, u, Operation::Prepare(key))),
        )
        .route(
            &at("/envelopes/{id}/review"),
            post(|s, h, u, axum::extract::Path(key), request: Request| {
                dispatch(s, h, u, Operation::Review(key), Some(request), None)
            }),
        )
        .route(
            &at("/envelopes/{id}/actions/{action}"),
            post(|s, h, u, axum::extract::Path(key), request: Request| {
                dispatch(s, h, u, Operation::Act(key), Some(request), None)
            }),
        )
        .route(
            &at("/receipts/{requestId}"),
            get(|s, h, u| run(s, h, u, Operation::Receipt)),
        )
        .route(
            &at("/envelopes/{id}/pages"),
            get(|s, h, u, axum::extract::Path(key)| run(s, h, u, Operation::Pages(key))),
        )
        .route(
            &at("/envelopes/{id}/image"),
            get(|s, h, u, axum::extract::Path(key)| run(s, h, u, Operation::Image(key))),
        )
        .route(
            &at("/envelopes/{id}/history"),
            get(|s, h, u, axum::extract::Path(key)| run(s, h, u, Operation::History(key))),
        )
        .route(
            &at("/envelopes/{id}/files/{file}"),
            get(|s, h, u, axum::extract::Path(key)| run(s, h, u, Operation::Download(key))),
        )
        .route(
            &at("/account"),
            post(|s, h, u, Json(choice)| run(s, h, u, Operation::Switch(choice))),
        )
        .route(
            &at("/logout"),
            post(|s, h, u, Json(Empty {}): Json<Empty>| run(s, h, u, Operation::Logout)),
        )
}

async fn private(req: Request, next: Next) -> Response {
    let mut r = next.run(req).await;
    let is_private = r.extensions().get::<assets::Public>().is_none();
    let h = r.headers_mut();
    if is_private {
        h.insert("cache-control", "no-store".parse().unwrap());
    }
    h.insert("referrer-policy", "no-referrer".parse().unwrap());
    h.insert("x-content-type-options", "nosniff".parse().unwrap());
    if !h.contains_key("content-security-policy")
        && let Some(value) = content_policy(&[])
    {
        h.insert("content-security-policy", value);
    }
    r
}

/// The policy of a page that only `frames` may show in a frame.
fn content_policy(frames: &[String]) -> Option<axum::http::HeaderValue> {
    let frames = crate::views::framed_by(frames, false);
    let text = format!(
        "default-src 'none'; script-src 'self'; style-src 'self'; \
         img-src 'self' blob:; connect-src 'self'; base-uri 'none'; \
         form-action 'none'; frame-ancestors {frames}"
    );
    axum::http::HeaderValue::from_str(&text).ok()
}

struct Context<'a> {
    held: &'a mut Option<signxline_store::Held>,
    rights: signxline_core::rights::Rights,
    state: &'a ApiState,
    tx: &'a mut dyn Tx,
    now: OffsetDateTime,
    grant: ConsoleGrant,
    entry: policy::Entry,
    headers: &'a HeaderMap,
    uri: &'a Uri,
    secret: signxline_core::Secret,
    access: &'a mut signxline_store::ConsoleAccess,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

async fn run(
    state: State<Arc<ApiState>>,
    headers: HeaderMap,
    uri: Uri,
    op: Operation,
) -> Result<Response, ApiError> {
    dispatch(state, headers, uri, op, None, None).await
}
async fn dispatch(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    uri: Uri,
    op: Operation,
    mut request: Option<Request>,
    file: Option<crate::intake::Received>,
) -> Result<Response, ApiError> {
    let ip = request.as_ref().and_then(crate::envelopes::client_ip);
    let mut bytes = axum::body::Bytes::new();
    let queried = matches!(op,Operation::Members(a) if !a.writes())
        || matches!(
            op,
            Operation::List | Operation::Pages(_) | Operation::Image(_)
        );
    if !queried && uri.query().is_some() {
        return Err(ApiError::InvalidRequestParameter);
    }
    let door = policy::door(&uri)?;
    let mut slot = None;
    let mut prepared = None;
    let mut previous = None;
    let mut refreshed = false;
    let mut retry_list = op == Operation::List;
    let mut staged: Option<(_, signxline_store::BlobMeta)> = None;
    let mut staged_logo: Option<signxline_store::BlobMeta> = None;
    let mut hashes = None;
    let mut image: Option<Response> = None;
    let mut losses = 0;
    let mut leaves = false;
    let mut reviewed: Option<review::Review> = None;
    let mut tried: Option<ApiError> = None;
    loop {
        let mut logo = None;
        let mut store_file = None;
        let mut record = op.records_success();
        let mut pending = None;
        let mut removed = Vec::new();
        let mut codes = None;
        let mut render = None;
        let mut trial = None;
        let mut confirmed = None;
        let mut reserve = None;
        let mut tx = match state.store.begin().await {
            Ok(tx) => tx,
            Err(error) => {
                if let Some(meta) = staged.map(|s| s.1).or(staged_logo) {
                    crate::intake::discard(&state.blobs, &[meta]).await;
                }
                return Err(store_error(error));
            }
        };
        if op == Operation::List {
            tx.consistent_list().await.map_err(store_error)?;
        }
        let now = state.oauth.clock.now();
        let mut event = signxline_store::ConsoleAccess {
            at: now,
            kind: op.name(),
            request_id: headers
                .get("x-request-id")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
            outcome: "denied",
            actor: None,
            owner: None,
            client: None,
            visit_kind: Some("normal"),
            envelope: None,
            affected_ids: Vec::new(),
            version: None,
            account: None,
        };
        let mut held = None;
        let before_body = request.is_some();
        let result = async {
            let policy::Entered {
                destination,
                secret,
                grant,
                entry,
            } = policy::authenticate(
                &mut *tx,
                &headers,
                door,
                now,
                match op {
                    Operation::Switch(c) => Some(console::AccountLock::Switch(c.account_id)),
                    Operation::Members(a) if a.writes() && !before_body => {
                        Some(console::AccountLock::Change)
                    }
                    Operation::Brands(a) if a.writes() && !before_body => {
                        Some(console::AccountLock::Change)
                    }
                    Operation::Keys(a) if a.writes() && !before_body => {
                        Some(console::AccountLock::Change)
                    }
                    _ => None,
                },
            )
            .await?;
            event.visit_kind = Some(entry.kind());
            event.client = entry.client();
            event.actor = Some(grant.user_id);
            event.account = grant.account_id;
            if before_body {
                let account = grant.account_id.ok_or(ApiError::UserLacksPermissions)?;
                let (rights, suspension) = tx
                    .member_rights(account, grant.user_id)
                    .await
                    .map_err(store_error)?
                    .ok_or(ApiError::UserAuthenticationFailed)?;
                op.check().member(rights, suspension)?;
                return Ok(None);
            }
            let mut ctx = Context {
                held: &mut held,
                rights: Default::default(),
                state: &state,
                tx: &mut *tx,
                now,
                grant,
                entry,
                headers: &headers,
                uri: &uri,
                secret,
                access: &mut event,
            };
            let response = match op {
                Operation::Upload(None) if file.is_none() => {
                    policy::authorize_console(
                        &mut ctx,
                        Resource {
                            operation: op,
                            envelope_id: None,
                        },
                    )
                    .await?;
                    record = false;
                    StatusCode::NO_CONTENT.into_response()
                }
                Operation::Upload(id) => {
                    match upload::stage(
                        &mut ctx,
                        id,
                        file.as_ref().ok_or(ApiError::Internal)?,
                        staged.as_ref(),
                    )
                    .await?
                    {
                        upload::Upload::Store(place) => {
                            store_file = Some(place);
                            return Ok(None);
                        }
                        upload::Upload::Answer(answer, replayed) => {
                            record = !replayed;
                            Json(answer).into_response()
                        }
                    }
                }
                Operation::Create => {
                    let answer = upload::create_draft(&mut ctx, &bytes).await?;
                    record = !answer.replayed;
                    Json(answer).into_response()
                }
                Operation::Save(key) => {
                    let applied =
                        edit::apply_batch(&mut ctx, key, &bytes, hashes.as_deref()).await?;
                    let mut saved = match applied {
                        edit::Applied::Saved(saved) => saved,
                        edit::Applied::Hash(new) => {
                            codes = Some(new);
                            return Ok(None);
                        }
                    };
                    record = !saved.replayed;
                    removed = std::mem::take(&mut saved.removed);
                    Json(saved).into_response()
                }
                Operation::Prepare(key) => {
                    Json(preparation::again(&mut ctx, key).await?).into_response()
                }
                Operation::Review(key) => {
                    let checked = review::check(&mut ctx, key).await?;
                    if losses >= 3 {
                        return Err(ApiError::Busy);
                    }
                    if let Some(made) = reviewed.take() {
                        Json(made).into_response()
                    } else {
                        let proposal = serde_json::from_slice(&bytes)
                            .map_err(|_| ApiError::InvalidRequestParameter)?;
                        match review::begin(&mut ctx, key.id, checked, &proposal).await? {
                            review::Begun::Refused(made) => Json(made).into_response(),
                            review::Begun::Trial(begun) => {
                                trial = Some(begun);
                                return Ok(None);
                            }
                        }
                    }
                }
                Operation::Act(key) => {
                    match actions::confirm(&mut ctx, key, &bytes, tried.take(), losses).await? {
                        actions::Confirmed::Saved(saved) => {
                            // The action itself is on record.
                            record = false;
                            Json(saved).into_response()
                        }
                        actions::Confirmed::Trial(guarded) => {
                            leaves = visit::result(ctx.entry, key.action, false).is_some();
                            confirmed = Some(guarded);
                            return Ok(None);
                        }
                    }
                }
                Operation::Receipt => Json(receipt::receipt(&mut ctx).await?).into_response(),
                Operation::Snapshot(key) => {
                    Json(read::snapshot(&mut ctx, key).await?).into_response()
                }
                Operation::History(key) => {
                    Json(read::history(&mut ctx, key).await?).into_response()
                }
                Operation::Download(key) => {
                    if slot.is_none() {
                        let writer = read::open(&mut ctx, op, key.id).await?;
                        reserve = Some(writer.account.id);
                        return Ok(None);
                    }
                    let (writer, fresh) = read::download(&mut ctx, key).await?;
                    let response = match prepared.take() {
                        Some((version, response)) if fresh.envelope.version == version => response,
                        Some(_) if refreshed || previous.is_some() => return Err(ApiError::Busy),
                        stale => {
                            refreshed = stale.is_some();
                            pending = Some((writer, fresh, key));
                            return Ok(None);
                        }
                    };
                    let target = crate::write::Target::new(&state, &writer, key.id, None);
                    crate::download::record_download(ctx.tx, &target, &fresh).await?;
                    response
                }
                Operation::Pages(key) => {
                    Json(pages::page_window(&mut ctx, key).await?).into_response()
                }
                Operation::Image(key) => {
                    let request = pages::image(&mut ctx, key).await?;
                    match image.take() {
                        Some(made) => made,
                        None => {
                            render = Some(request);
                            return Ok(None);
                        }
                    }
                }
                Operation::Step(change) => {
                    Json(visit::step(&mut ctx, change).await?).into_response()
                }
                Operation::Finish(finish) => {
                    Json(visit::finish(&mut ctx, finish).await?).into_response()
                }
                Operation::Members(action) => {
                    members::handle(&mut ctx, action, destination, &bytes, ip.clone()).await?
                }
                Operation::Keys(action) => {
                    keys::handle(&mut ctx, action, destination, &bytes, ip.clone()).await?
                }
                Operation::Brands(action) => {
                    match brands::handle(&mut ctx, action, destination, &bytes, staged_logo.clone())
                        .await?
                    {
                        brands::Reply::Done(r, gone) => {
                            removed = gone;
                            r
                        }
                        task => {
                            logo = Some(task);
                            return Ok(None);
                        }
                    }
                }
                Operation::Session => Json(session::session(&mut ctx, ()).await?).into_response(),
                Operation::Desktop => Json(desktop::desktop(&mut ctx, ()).await?).into_response(),
                Operation::Folders => Json(folders(&mut ctx, ()).await?).into_response(),
                Operation::List => {
                    let axum::extract::Query(query) = axum::extract::Query::try_from_uri(&uri)
                        .map_err(|_| ApiError::InvalidRequestParameter)?;
                    Json(browse(&mut ctx, query).await?).into_response()
                }
                Operation::Switch(choice) => {
                    let mut response =
                        Json(session::switch_account(&mut ctx, choice, destination).await?)
                            .into_response();
                    ctx.access.account = ctx.grant.account_id;
                    response.headers_mut().insert(
                        "set-cookie",
                        console::grant_cookie(&ctx.secret).ok_or(ApiError::Internal)?,
                    );
                    response
                }
                Operation::Logout => {
                    session::logout(&mut ctx, ()).await?;
                    let mut response = StatusCode::NO_CONTENT.into_response();
                    for value in console::deleted_cookies(state.oauth.dev_http) {
                        response.headers_mut().append("set-cookie", value);
                    }
                    response
                }
            };
            if record {
                ctx.access.at = state.oauth.clock.now();
                ctx.access.outcome = "success";
                ctx.tx
                    .append_console_access(ctx.access)
                    .await
                    .map_err(store_error)?;
                // Reads don't count: the page also asks by itself.
                if let policy::Door::Visit(id) = door {
                    let touched = ctx.tx.touch_console_visit(id, ctx.access.at).await;
                    touched.map_err(store_error)?;
                }
            }
            if ctx.grant.expires_at <= state.oauth.clock.now() {
                return Err(ApiError::UserAuthenticationFailed);
            }
            Ok(Some(response))
        }
        .await;
        let result = match result {
            Ok(None) => {
                // Release the login and account before streaming. The next pass checks both again.
                if let Some(body) = request.take() {
                    use axum::extract::FromRequest;
                    tx.rollback().await.map_err(store_error)?;
                    bytes = match axum::body::Bytes::from_request(body, &()).await {
                        Ok(data) => data,
                        Err(error) => return Ok(error.into_response()),
                    };
                    continue;
                }
                // Blob storage can be slow. A second pass checks the grant and revision again.
                if let Some(task) = logo {
                    tx.rollback().await.map_err(store_error)?;
                    match task {
                        brands::Reply::Store(account, mime) => {
                            staged_logo = Some(
                                state
                                    .blobs
                                    .put(&account, mime, &bytes)
                                    .await
                                    .map_err(|e| ApiError::internal("store logo", &e))?,
                            );
                            continue;
                        }
                        brands::Reply::Read(account, meta) => {
                            let data = state
                                .blobs
                                .get(&account, &meta)
                                .await
                                .map_err(|e| ApiError::internal("read logo", &e))?;
                            return Ok(
                                ([("content-type", meta.content_type)], data).into_response()
                            );
                        }
                        brands::Reply::Done(..) => return Err(ApiError::Internal),
                    }
                }
                if let Some(place) = store_file {
                    tx.commit_for(held.ok_or(ApiError::Internal)?)
                        .await
                        .map_err(store_error)?;
                    let doc = file.as_ref().ok_or(ApiError::Internal)?;
                    let kind = crate::intake::content_type(&doc.file_extension);
                    let stored = state
                        .blobs
                        .put_as(&place.account, place.blob, kind, &doc.bytes)
                        .await;
                    let meta = stored.map_err(|e| ApiError::internal("blob put", &e))?;
                    staged = Some((place, meta));
                    continue;
                }
                if let Some(request) = render {
                    tx.rollback().await.map_err(store_error)?;
                    image = Some(request.render(&state).await?);
                    continue;
                }
                if let Some(trial) = trial {
                    tx.rollback().await.map_err(store_error)?;
                    reviewed = trial.run(&state).await?;
                    if reviewed.is_none() {
                        losses += 1;
                    }
                    continue;
                }
                if let Some(guarded) = confirmed {
                    tx.rollback().await.map_err(store_error)?;
                    // Even after an unclear commit the receipt knows.
                    tried = Some(match guarded.run(&state).await {
                        // Nobody is left to read the envelope for.
                        Ok(()) if leaves => {
                            let exit = visit::way_back(&state, door, &headers).await?;
                            return Ok(Json(serde_json::json!({ "exit": exit })).into_response());
                        }
                        Ok(()) => ApiError::Internal,
                        Err(crate::write::WriteError::Lost) => {
                            losses += 1;
                            continue;
                        }
                        Err(error) => error.into(),
                    });
                    continue;
                }
                if let Some(codes) = codes {
                    tx.rollback().await.map_err(store_error)?;
                    let mut made = Vec::new();
                    for code in codes {
                        made.push(crate::envelopes::hash_access_code(code).await?);
                    }
                    hashes = Some(made);
                    continue;
                }
                if let Some(account) = reserve {
                    tx.rollback().await.map_err(store_error)?;
                    slot = Some(crate::download::slot(account).await?);
                    continue;
                }
                let (writer, fresh, key) = pending.ok_or(ApiError::Internal)?;
                let version = fresh.envelope.version;
                let target = crate::write::Target::new(&state, &writer, key.id, None);
                prepared =
                    crate::download::console_file(tx, &mut previous, &target, fresh, key.file)
                        .await?
                        .map(|r| (version, r));
                continue;
            }
            // PostgreSQL can abort a repeatable read when a locked login changes.
            Err(ApiError::Internal) if retry_list => {
                retry_list = false;
                tx.rollback().await.map_err(store_error)?;
                continue;
            }
            Ok(Some(response)) => Ok(response),
            Err(error) => Err(error),
        };
        match result {
            Ok(_) if record => {
                let committed = match held {
                    Some(auth) => tx.commit_for(auth).await,
                    None => tx.commit().await,
                };
                if let Err(error) = committed {
                    // A lost commit reply can also mean success. Wait for the
                    // login lock and check the blob before removing the object.
                    if let Some(meta) = staged.map(|s| s.1).or(staged_logo)
                        && let Ok(mut check) = state.store.begin().await
                        && policy::authenticate(
                            &mut *check,
                            &headers,
                            door,
                            state.oauth.clock.now(),
                            None,
                        )
                        .await
                        .is_ok()
                        && matches!(
                            check.get_blob_meta(meta.account_id, meta.id).await,
                            Ok(None)
                        )
                    {
                        crate::intake::discard(&state.blobs, &[meta]).await;
                    }
                    return Err(store_error(error));
                }
                crate::intake::discard(&state.blobs, &removed).await;
            }
            _ => {
                let rollback = tx.rollback().await;
                if let Some(meta) = staged.map(|s| s.1).or(staged_logo) {
                    crate::intake::discard(&state.blobs, &[meta]).await;
                }
                rollback.map_err(store_error)?;
                if let policy::Door::Visit(id) = door
                    && matches!(result, Err(ApiError::UserAuthenticationFailed))
                    && let Some(visit) = visit::settle(&state, id, &headers).await?
                {
                    event.actor = Some(visit.issuer);
                    event.account = Some(visit.account);
                    event.client = Some(visit.client);
                    event.visit_kind = Some(visit::entry(&visit)?.kind());
                }
                if event.actor.is_some()
                    && matches!(
                        result,
                        Err(ApiError::EnvelopeDoesNotExist
                            | ApiError::UserAuthenticationFailed
                            | ApiError::UserLacksPermissions)
                    )
                {
                    event.at = state.oauth.clock.now();
                    event.outcome = "denied";
                    let mut log = state.store.begin().await.map_err(store_error)?;
                    log.append_console_access(&event)
                        .await
                        .map_err(store_error)?;
                    log.commit().await.map_err(store_error)?;
                }
            }
        }
        return result;
    }
}

#[derive(Serialize)]
struct Folders {
    names: Vec<&'static str>,
}

async fn folders(ctx: &mut Context<'_>, (): ()) -> Result<Folders, ApiError> {
    policy::authorize_console(
        ctx,
        Resource {
            operation: Operation::Folders,
            envelope_id: None,
        },
    )
    .await?
    .account
    .ok_or(ApiError::UserLacksPermissions)?;
    Ok(Folders {
        names: crate::folders::FOLDERS
            .into_iter()
            .map(Folder::as_str)
            .collect(),
    })
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ListQuery {
    folder: Option<String>,
    status: Option<String>,
    from: Option<String>,
    to: Option<String>,
    #[serde(default)]
    offset: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    id: EnvelopeId,
    subject: String,
    owner: UserId,
    status: &'static str,
    next_people: Vec<String>,
    changed_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    purge_at: Option<String>,
}

#[derive(Serialize)]
struct Listing {
    rows: Vec<Summary>,
    total: u64,
}

async fn browse(ctx: &mut Context<'_>, input: ListQuery) -> Result<Listing, ApiError> {
    let auth = policy::authorize_console(
        ctx,
        Resource {
            operation: Operation::List,
            envelope_id: None,
        },
    )
    .await?;
    let own = auth.account.ok_or(ApiError::UserLacksPermissions)?;
    let account = own.id;
    let mut filter =
        crate::list::common_filter(input.from.as_deref(), input.to.as_deref(), None, None, None)?;
    if let Some(status) = input.status {
        filter.statuses = Some(vec![
            signxline_core::envelope::EnvelopeStatus::parse(&status)
                .ok_or(ApiError::InvalidRequestParameter)?,
        ]);
    }
    if let Some(folder) = input.folder {
        filter.folders = Some(vec![
            Folder::parse(&folder).ok_or(ApiError::InvalidRequestParameter)?,
        ]);
    }
    filter.start = input.offset;
    filter.count = 50;
    filter.newest_first = true;
    let (rows, total) = ctx
        .tx
        .list_envelopes(account, &auth.viewer, &filter)
        .await
        .map_err(store_error)?;
    let ids: Vec<_> = rows.iter().map(|r| r.id).collect();
    let mut people = std::collections::HashMap::<_, Vec<String>>::new();
    if !ids.is_empty() {
        let writer = crate::write::Writer::user(own, auth.viewer, String::new());
        let mut ordered = ids.clone();
        ordered.sort_unstable();
        for id in ordered {
            crate::signing_groups::observe(
                ctx.tx,
                &crate::write::Target::new(ctx.state, &writer, id, None),
            )
            .await?;
        }
        for (id, name) in ctx
            .tx
            .next_people(account, &auth.viewer, &ids)
            .await
            .map_err(store_error)?
        {
            people.entry(id).or_default().push(name);
        }
    }
    let rows = rows
        .into_iter()
        .map(|r| {
            Ok(Summary {
                id: r.id,
                purge_at: read::purge_at(ctx.state, &r)?,
                subject: r.email_subject,
                owner: r.sender_user_id,
                status: r.status.as_str(),
                next_people: people.remove(&r.id).unwrap_or_default(),
                changed_at: crate::model::date_time(r.last_status_at)?,
            })
        })
        .collect::<Result<_, ApiError>>()?;
    Ok(Listing { rows, total })
}
