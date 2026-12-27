//! Same-origin operations with browser credentials.
mod assets;
mod policy;
mod session;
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
use signxline_store::{ConsoleGrant, EnvelopeFilter, Tx, Viewer};
use std::sync::Arc;
use time::OffsetDateTime;

pub fn console_router(state: Arc<ApiState>) -> Router {
    Router::new()
        .route("/console/", get(assets::page))
        .route("/console/assets/{name}", get(assets::file))
        .route(
            "/console/{*path}",
            axum::routing::any(|| async { StatusCode::NOT_FOUND }),
        )
        .route(
            "/console/api/session",
            get(|s, h, u| run(s, h, u, Operation::Session)),
        )
        .route(
            "/console/api/envelopes",
            get(|s, h, u| run(s, h, u, Operation::List)),
        )
        .route(
            "/console/api/account",
            post(|s, h, u, Json(choice)| run(s, h, u, Operation::Switch(choice))),
        )
        .route(
            "/console/api/logout",
            post(|s, h, u, Json(Empty {}): Json<Empty>| run(s, h, u, Operation::Logout)),
        )
        .with_state(state.clone())
        .merge(console::login_router(state.oauth.clone()))
        .layer(middleware::from_fn_with_state(
            state.oauth.clone(),
            require_oauth_host,
        ))
        .layer(middleware::from_fn(private))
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
    const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
        img-src 'self' blob:; connect-src 'self'; base-uri 'none'; \
        form-action 'none'; frame-ancestors 'none'";
    h.entry("content-security-policy")
        .or_insert(axum::http::HeaderValue::from_static(CSP));
    r
}

struct Context<'a> {
    state: &'a ApiState,
    tx: &'a mut dyn Tx,
    now: OffsetDateTime,
    grant: ConsoleGrant,
    headers: &'a HeaderMap,
    uri: &'a Uri,
    secret: signxline_core::Secret,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

async fn run(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    uri: Uri,
    op: Operation,
) -> Result<Response, ApiError> {
    if uri.query().is_some() {
        return Err(ApiError::InvalidRequestParameter);
    }
    let mut tx = state.store.begin().await.map_err(store_error)?;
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
        account: None,
    };
    let result = async {
        let (secret, grant) = policy::authenticate(&mut *tx, &headers, now).await?;
        event.actor = Some(grant.user_id);
        event.account = grant.account_id;
        let mut ctx = Context {
            state: &state,
            tx: &mut *tx,
            now,
            grant,
            headers: &headers,
            uri: &uri,
            secret,
        };
        let response = match op {
            Operation::Session => Json(session::session(&mut ctx, ()).await?).into_response(),
            Operation::List => Json(browse(&mut ctx, ()).await?).into_response(),
            Operation::Switch(choice) => {
                let mut response =
                    Json(session::switch_account(&mut ctx, choice).await?).into_response();
                event.account = ctx.grant.account_id;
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
        if op.writes() {
            event.at = state.oauth.clock.now();
            event.outcome = "success";
            ctx.tx
                .append_console_access(&event)
                .await
                .map_err(store_error)?;
        }
        if ctx.grant.expires_at <= state.oauth.clock.now() {
            return Err(ApiError::UserAuthenticationFailed);
        }
        Ok(response)
    }
    .await;
    match result {
        Ok(_) if op.writes() => {
            tx.commit().await.map_err(store_error)?;
        }
        Err(ApiError::UserAuthenticationFailed | ApiError::UserLacksPermissions)
            if event.actor.is_some() =>
        {
            tx.rollback().await.map_err(store_error)?;
            event.at = state.oauth.clock.now();
            event.outcome = "denied";
            let mut log = state.store.begin().await.map_err(store_error)?;
            log.append_console_access(&event)
                .await
                .map_err(store_error)?;
            log.commit().await.map_err(store_error)?;
        }
        _ => tx.rollback().await.map_err(store_error)?,
    }
    result
}

#[derive(Serialize)]
struct Summary {
    id: EnvelopeId,
    subject: String,
    owner: UserId,
    status: &'static str,
}

#[derive(Serialize)]
struct Listing {
    rows: Vec<Summary>,
}

async fn browse(ctx: &mut Context<'_>, (): ()) -> Result<Listing, ApiError> {
    let auth = policy::authorize_console(
        ctx,
        Resource {
            operation: Operation::List,
            envelope_id: None,
        },
    )
    .await?;
    let account = auth.account.ok_or(ApiError::UserLacksPermissions)?.id;
    let filter = EnvelopeFilter {
        count: 50,
        folders: Some(vec![Folder::Draft, Folder::Inbox, Folder::SentItems]),
        ..Default::default()
    };
    let (rows, _) = ctx
        .tx
        .list_envelopes(account, &auth.viewer, &filter)
        .await
        .map_err(store_error)?;
    Ok(Listing {
        rows: rows
            .into_iter()
            .map(|r| Summary {
                id: r.id,
                subject: r.email_subject,
                owner: r.sender_user_id,
                status: r.status.as_str(),
            })
            .collect(),
    })
}
