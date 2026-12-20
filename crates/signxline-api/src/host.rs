//! REST host routing (spec §7.3, D-0132): `/restapi/*` answers only on a
//! configured REST host; any other host gets `404` with an empty body, for
//! every path and method, as D-0120 does for OAuth.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use signxline_oauth::host::request_host;

use crate::state::ApiState;

/// Passes the request on only when its host (Plan 1.2's
/// [`request_host`]) is one of `hosts.rest`; otherwise answers `404` with
/// an empty body.
pub async fn require_rest_host(
    State(state): State<Arc<ApiState>>,
    req: Request,
    next: Next,
) -> Response {
    let allowed = request_host(&req).is_some_and(|host| {
        state
            .oauth
            .hosts
            .rest
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&host))
    });
    if allowed {
        next.run(req).await
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}
