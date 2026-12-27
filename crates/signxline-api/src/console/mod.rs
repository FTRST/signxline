//! Same-origin reads with browser credentials.
mod session;

use crate::{ApiError, ApiState, envelopes::store_error};
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, Uri},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Serialize;
use signxline_core::{AccountId, EnvelopeId, UserId, envelope::Folder};
use signxline_oauth::{console, host::require_oauth_host, random};
use signxline_store::{ConsoleGrant, EnvelopeFilter, Tx, Viewer};
use std::sync::Arc;
use time::OffsetDateTime;

pub fn console_router(state: Arc<ApiState>) -> Router {
    fixture()
        .route(
            "/console/api/session",
            get(|s, h, u| read(s, h, u, Read::Session)),
        )
        .route(
            "/console/api/envelopes",
            get(|s, h, u| read(s, h, u, Read::List)),
        )
        .with_state(state.clone())
        .merge(console::login_router(state.oauth.clone()))
        .layer(middleware::from_fn_with_state(
            state.oauth.clone(),
            require_oauth_host,
        ))
        .layer(middleware::from_fn(private))
}

// Only the integration harness mounts this router.
fn fixture() -> Router<Arc<ApiState>> {
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/console/dist");
    let Ok(index) = std::fs::read_to_string(dist.join("index.html")) else {
        return Router::new().route(
            "/console/",
            get(|| async {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Run npm run build in apps/console.",
                )
            }),
        );
    };
    let mut routes = Router::new();
    for path in index
        .split('"')
        .filter(|s| s.starts_with("/console/assets/"))
    {
        let name = &path["/console/assets/".len()..];
        if !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            continue;
        }
        let mime = if name.ends_with(".js") {
            "text/javascript"
        } else if name.ends_with(".css") {
            "text/css"
        } else {
            continue;
        };
        if let Ok(data) = std::fs::read(dist.join("assets").join(name)) {
            let bytes = axum::body::Bytes::from(data);
            routes = routes.route(
                path,
                get(move || async move { ([("content-type", mime)], bytes) }),
            );
        }
    }
    routes.route(
        "/console/",
        get(move || async move { axum::response::Html(index) }),
    )
}

async fn private(req: Request, next: Next) -> Response {
    let mut r = next.run(req).await;
    let h = r.headers_mut();
    h.insert("cache-control", "no-store".parse().unwrap());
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
    viewer: Viewer,
    secret: signxline_core::Secret,
}

enum Read {
    Session,
    List,
}

async fn read(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    uri: Uri,
    op: Read,
) -> Result<Response, Response> {
    if uri.query().is_some() {
        return Err(StatusCode::BAD_REQUEST.into_response());
    }
    let denied = || StatusCode::UNAUTHORIZED.into_response();
    let fault = |e| store_error(e).into_response();
    let secret = console::credential(&headers).ok_or_else(denied)?;
    let mut tx = state.store.begin().await.map_err(fault)?;
    let now = state.oauth.clock.now();
    let grant = tx
        .console_grant(random::hash(secret.expose()), now)
        .await
        .map_err(fault)?
        .ok_or_else(denied)?;
    let user = grant.user_id;
    console::checked_login(&mut *tx, grant.session_hash, user, now)
        .await
        .map_err(fault)?
        .ok_or_else(denied)?;
    let mut viewer = Viewer { user, admin: false };
    if let Some(id) = grant.account_id {
        if !tx.hold_member(id, user).await.map_err(fault)? {
            return Err(denied());
        }
        let memberships = tx.memberships_for_user(user).await.map_err(fault)?;
        viewer = crate::guard::viewer(user, id, &memberships);
    }
    let mut ctx = Context {
        state: &state,
        tx: &mut *tx,
        now,
        grant,
        viewer,
        secret,
    };
    let response = match op {
        Read::Session => session::session(&mut ctx, ())
            .await
            .map(Json)
            .into_response(),
        Read::List => {
            let matches = |name: &str, value: &str| {
                headers
                    .get_all(name)
                    .iter()
                    .map(|v| v.as_bytes())
                    .eq([value.as_bytes()])
            };
            if !ctx
                .grant
                .account_id
                .is_some_and(|a| matches("x-console-account", &a.to_string()))
                || !matches("x-console-scope", &ctx.grant.scope)
            {
                return Err(StatusCode::FORBIDDEN.into_response());
            }
            browse(&mut ctx, ()).await.map(Json).into_response()
        }
    };
    if ctx.grant.expires_at <= ctx.state.oauth.clock.now().max(ctx.now) {
        return Err(denied());
    }
    tx.rollback().await.map_err(fault)?;
    Ok(response)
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
    let account = ctx
        .grant
        .account_id
        .ok_or(ApiError::UserAuthenticationFailed)?;
    let filter = EnvelopeFilter {
        count: 50,
        folders: Some(vec![Folder::Draft, Folder::Inbox, Folder::SentItems]),
        ..Default::default()
    };
    let (rows, _) = ctx
        .tx
        .list_envelopes(account, &ctx.viewer, &filter)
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
