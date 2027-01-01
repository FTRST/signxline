//! The signing routes. They answer only on the host of `signing.url`, and what
//! changes something only to that page itself.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRequestParts, Request, State as Shared};
use axum::http::request::Parts;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use signxline_oauth::host::request_host;

use crate::access::access_code;
use crate::assets;
use crate::error::SigningError;
use crate::open::{link_page, open, session_page, view_page};
use crate::session::{Visit, with_way_back};
use crate::state::{SigningState, State};

/// It is `1`. A page of another site can't send a header of its own without
/// asking first, and nothing here says yes to that.
const HEADER: &str = "x-signxline-signing";

/// The largest body of a request here: a token or a code.
const MAX_BODY: usize = 16 * 1024;

/// The routes, for the app to merge.
pub fn router(state: Arc<SigningState>) -> Router {
    // Every route of one session belongs here.
    let session = Router::new()
        .route("/signing/api/sessions/{id}/logo", get(crate::session::logo))
        .route(
            "/signing/api/sessions/{id}/signatures/{image}",
            get(crate::adoption::read).post(crate::adoption::adopt),
        )
        .route(
            "/signing/api/sessions/{id}/values/{field}",
            axum::routing::put(crate::values::save).layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .route(
            "/signing/api/sessions/{id}/finish",
            post(crate::finish::finish).layer(DefaultBodyLimit::max(8 * 1024 * 1024)),
        )
        .route(
            "/signing/api/sessions/{id}/later",
            post(crate::finish::later),
        )
        .route(
            "/signing/api/sessions/{id}/decline",
            post(crate::finish::decline),
        )
        .route(
            "/signing/api/sessions/{id}/disclosure",
            get(crate::content::disclosure).post(crate::content::accept),
        )
        .route(
            "/signing/api/sessions/{id}/continue",
            post(crate::content::go),
        )
        .route(
            "/signing/api/sessions/{id}/content",
            get(crate::content::content),
        )
        .route(
            "/signing/api/sessions/{id}/documents/{doc}/reflow",
            get(crate::reflow::reflow),
        )
        .route(
            "/signing/api/sessions/{id}/documents/{doc}/reflow/images/{n}",
            get(crate::reflow::picture),
        )
        .route(
            "/signing/api/sessions/{id}/documents/{doc}/pages/{page}/text",
            get(crate::content::text),
        )
        .route(
            "/signing/api/sessions/{id}/documents/{doc}/pages/{page}/image",
            get(crate::content::image),
        )
        .route(
            "/signing/api/sessions/{id}/handoff",
            post(crate::hosted::handoff),
        )
        .route(
            "/signing/api/sessions/{id}/confirm",
            post(crate::hosted::confirm),
        )
        .route(
            "/signing/api/sessions/{id}/phone",
            post(crate::access::phone),
        )
        .route(
            "/signing/api/sessions/{id}/phone-code",
            post(crate::access::phone_code),
        )
        .route("/signing/api/sessions/{id}", get(look))
        .route("/signing/api/sessions/{id}/access-code", post(access_code))
        .route_layer(middleware::from_fn_with_state(state.clone(), with_way_back));
    let api = Router::new()
        .route("/signing/api/download/open", post(crate::download::open))
        .route("/signing/api/download/logo", get(crate::download::logo))
        .route("/signing/api/download/code", post(crate::download::code))
        .route("/signing/api/download/phone", post(crate::download::phone))
        .route(
            "/signing/api/download/phone-code",
            post(crate::download::phone_code),
        )
        .route("/signing/api/download", get(crate::download::look))
        .route(
            "/signing/api/download/files/{file}",
            get(crate::download::file),
        )
        .route("/signing/api/sessions", post(open))
        .merge(session)
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(middleware::from_fn_with_state(state.clone(), own_page));
    let inner = Router::new()
        .merge(api)
        .route("/s/{token}", get(link_page))
        .route("/signing/d/{token}", get(link_page))
        .route("/signing/view/{token}", get(view_page))
        .route("/signing/s/{id}", get(session_page))
        // The provider calls it, not the page.
        .route(
            "/signing/texts/{id}",
            post(crate::deliver::report).layer(DefaultBodyLimit::max(MAX_BODY)),
        )
        .with_state(state.clone())
        .merge(assets::router())
        .layer(middleware::from_fn(signxline_api::guard::refuse_delegation))
        .layer(middleware::from_fn(headers))
        .layer(middleware::from_fn_with_state(state, own_host))
        .into_service::<Body>();
    // The host is checked before the method: another host gets a 404 always.
    Router::new()
        .route_service("/s/{token}", inner.clone())
        .route_service("/signing/{*rest}", inner)
}

/// `GET /signing/api/sessions/{id}`: the state. It counts as activity.
async fn look(
    headers: axum::http::HeaderMap,
    Shared(state): Shared<Arc<SigningState>>,
    visit: Visit,
) -> Result<Json<State>, SigningError> {
    Ok(Json(
        visit.retry(&state, &headers).await?.state(&state).await?,
    ))
}

async fn own_host(Shared(state): Shared<Arc<SigningState>>, req: Request, next: Next) -> Response {
    let host = request_host(&req);
    if host.is_some() && host.as_deref() == state.config.url.host_str() {
        next.run(req).await
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

/// Every request but a `GET` needs the header and the origin of `signing.url`,
/// whatever its cookie's `SameSite` is. Around the whole API, so that no route
/// can be forgotten.
async fn own_page(Shared(state): Shared<Arc<SigningState>>, req: Request, next: Next) -> Response {
    if req.method() == Method::GET {
        return next.run(req).await;
    }
    let mut origins = req.headers().get_all(header::ORIGIN).iter();
    let own = state.config.origin();
    let same = origins
        .next()
        .is_some_and(|o| o.as_bytes() == own.as_bytes());
    let marked = req.headers().get(HEADER).is_some_and(|v| v == "1");
    if same && origins.next().is_none() && marked {
        next.run(req).await
    } else {
        StatusCode::FORBIDDEN.into_response()
    }
}

async fn headers(req: Request, next: Next) -> Response {
    let session = req.uri().path().starts_with("/signing/api/sessions");
    let mut answer = next.run(req).await;
    if session {
        answer.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
    }
    // Only the app's own files say that they may be kept.
    answer
        .headers_mut()
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    for (name, value) in [
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ] {
        answer
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    answer
}

/// The client's address, from the server's `ConnectInfo` or a test layer.
pub(crate) struct Peer(pub(crate) Option<SocketAddr>);

impl<S: Sync> FromRequestParts<S> for Peer {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Peer, Infallible> {
        let real = parts.extensions.get::<ConnectInfo<SocketAddr>>();
        let mock = parts.extensions.get::<MockConnectInfo<SocketAddr>>();
        Ok(Peer(
            real.map(|info| info.0).or_else(|| mock.map(|info| info.0)),
        ))
    }
}
