//! The OAuth routes. Every one sits behind [`require_oauth_host`], and
//! every answer of theirs carries `Cache-Control: no-store` and
//! `Pragma: no-cache` (RFC 6749 §5.1).

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::rejection::FormRejection;
use axum::extract::{Form, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};

use crate::authorize::{Param, param};
use crate::error::OAuthError;
use crate::host::require_oauth_host;
use crate::state::OAuthState;
use crate::{
    authorize, code_grant, consent, jwt_grant, login, pages, refresh_grant, totp_step, userinfo,
};

/// The OAuth addresses: `/oauth/token`, `/oauth/auth`, `/oauth/login`,
/// `/oauth/login/totp`, `/oauth/consent`, the login pages' stylesheet
/// `/oauth/assets/pages.css`, `/oauth/userinfo`, `/logout` and
/// `/oauth/logout`. Plan 1.2's later tasks add their handlers to [`inner`]
/// and their paths here.
pub const PATHS: [&str; 9] = [
    "/oauth/token",
    "/oauth/auth",
    "/oauth/login",
    "/oauth/login/totp",
    "/oauth/consent",
    pages::STYLESHEET_PATH,
    "/oauth/userinfo",
    "/logout",
    "/oauth/logout",
];

/// The OAuth addresses, answering only on the OAuth hosts (D-0120). The
/// host check wraps the whole inner router, so it runs before routing by
/// method: another host gets `404` with an empty body, never a `405` with
/// an `Allow` header (axum adds that header outside a route's layers).
pub fn router(state: Arc<OAuthState>) -> Router {
    let guarded = Router::new()
        .fallback_service(inner(state.clone()))
        .layer(middleware::from_fn_with_state(state, require_oauth_host))
        // `route_service` takes a service, not a `Router`.
        .into_service::<Body>();
    PATHS.iter().fold(Router::new(), |router, path| {
        router.route_service(path, guarded.clone())
    })
}

/// The OAuth routes by method, without the host check.
fn inner(state: Arc<OAuthState>) -> Router {
    Router::new()
        .route("/oauth/token", post(token))
        // The authorization request, the password and TOTP steps and
        // consent (spec §7.3).
        .route("/oauth/auth", get(authorize::authorize))
        .route("/oauth/login", post(login::login))
        .route("/oauth/login/totp", post(totp_step::totp_step))
        .route("/oauth/consent", post(consent::consent))
        .route(pages::STYLESHEET_PATH, get(pages::stylesheet))
        // With a bearer token (spec §7.4, §9).
        .route("/oauth/userinfo", get(userinfo::userinfo))
        // Task 13 replaces these with logout (spec §7.5).
        .route("/logout", get(not_yet))
        .route("/oauth/logout", get(not_yet))
        // `layer`, not `route_layer`: a `405` on an OAuth host is no-store too.
        .layer(middleware::from_fn(no_store))
        .with_state(state)
}

/// Not built yet: `501` with an empty body, so that nothing half works.
async fn not_yet() -> StatusCode {
    StatusCode::NOT_IMPLEMENTED
}

async fn no_store(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    res
}

/// `POST /oauth/token`. The body must be `application/x-www-form-urlencoded`
/// and name `grant_type` exactly once. Offered: the JWT bearer grant
/// (RFC 7523), which needs `assertion` exactly once and reads no client
/// authentication; the authorization code grant and the refresh grant
/// (RFC 6749 §4.1.3, §6), which authenticate the client first from the
/// `Authorization` header and the body (spec §7.2).
async fn token(
    State(state): State<Arc<OAuthState>>,
    headers: HeaderMap,
    form: Result<Form<Vec<(String, String)>>, FormRejection>,
) -> Result<Response, OAuthError> {
    let Form(params) = form.map_err(|_| OAuthError::InvalidRequest)?;
    let grant_type = single(&params, "grant_type").ok_or(OAuthError::InvalidRequest)?;
    match grant_type {
        jwt_grant::GRANT_TYPE => {
            let assertion = single(&params, "assertion").ok_or(OAuthError::InvalidRequest)?;
            jwt_grant::grant(&state, assertion).await
        }
        code_grant::GRANT_TYPE => code_grant::grant(&state, &headers, &params).await,
        refresh_grant::GRANT_TYPE => refresh_grant::grant(&state, &headers, &params).await,
        // client_credentials, password and every other value (D-0121).
        _ => Err(OAuthError::UnsupportedGrantType),
    }
}

/// The value of an optional parameter: `None` when it is not sent or sent
/// once empty (RFC 6749 §3.1 treats an empty value as omitted), and
/// `invalid_request` when it is sent more than once.
pub(crate) fn optional<'a>(
    params: &'a [(String, String)],
    name: &str,
) -> Result<Option<&'a str>, OAuthError> {
    match param(params, name) {
        Param::Absent => Ok(None),
        Param::One(value) => Ok(Some(value)),
        Param::Repeated => Err(OAuthError::InvalidRequest),
    }
}

/// The value of `name` when the parameters hold it exactly once and not
/// empty: RFC 6749 §3.1 treats an empty value as omitted and refuses a
/// parameter sent twice.
pub(crate) fn single<'a>(params: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let mut found = params.iter().filter(|(key, _)| key == name);
    let (_, value) = found.next()?;
    if found.next().is_some() || value.is_empty() {
        return None;
    }
    Some(value.as_str())
}
