//! The errors of the signing API: `{"error": code}`. The page holds the words.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;
use signxline_api::ApiError;
use signxline_api::write::WriteError;
use signxline_oauth::RetryAfter;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SigningError {
    Unavailable,
    UnknownLink,
    /// The session has ended, or the cookie isn't its own.
    /// Where a page opened by a view goes is added around the routes of a
    /// session ([`with_way_back`](crate::session::with_way_back)).
    SessionOver,
    NoCookie,
    WrongCode,
    /// The step isn't reached, or is over. The page asks for the state.
    WrongStep,
    Busy,
    InvalidValue,
    InvalidFields(Vec<uuid::Uuid>),
    MissingValues,
    BadImage,
    Conflict,
    TooManyRequests(RetryAfter),
    /// A fault of the server, logged already. No code: there is nothing the
    /// page can do.
    Fault(StatusCode),
}

/// Marks an answer that says `session_over`.
#[derive(Clone, Copy)]
pub(crate) struct Over;

/// The answer `session_over`, with the way back.
pub(crate) fn over_with(redirect: String) -> Response {
    let (status, code) = SigningError::SessionOver.parts();
    let body = json!({ "error": code, "redirect": redirect });
    (status, Json(body)).into_response()
}

impl SigningError {
    fn parts(&self) -> (StatusCode, &'static str) {
        match self {
            SigningError::Unavailable => (StatusCode::FORBIDDEN, "unavailable"),
            SigningError::UnknownLink => (StatusCode::NOT_FOUND, "unknown_link"),
            SigningError::SessionOver => (StatusCode::UNAUTHORIZED, "session_over"),
            SigningError::NoCookie => (StatusCode::UNAUTHORIZED, "no_cookie"),
            SigningError::WrongCode => (StatusCode::FORBIDDEN, "wrong_code"),
            SigningError::Busy => (StatusCode::SERVICE_UNAVAILABLE, ""),
            SigningError::WrongStep => (StatusCode::CONFLICT, "wrong_step"),
            SigningError::InvalidFields(_) => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_value"),
            SigningError::InvalidValue => (StatusCode::BAD_REQUEST, "invalid_value"),
            SigningError::MissingValues => (StatusCode::BAD_REQUEST, "missing_values"),
            SigningError::BadImage => (StatusCode::BAD_REQUEST, "bad_image"),
            SigningError::Conflict => (StatusCode::CONFLICT, "conflict"),
            SigningError::TooManyRequests(_) => {
                (StatusCode::TOO_MANY_REQUESTS, "too_many_requests")
            }
            SigningError::Fault(status) => (*status, ""),
        }
    }
}

impl From<ApiError> for SigningError {
    fn from(e: ApiError) -> SigningError {
        if e.code() == "ACCOUNT_SUSPENDED" {
            return Self::Unavailable;
        }
        if let ApiError::Unprintable(id) = e {
            return Self::InvalidFields(vec![id]);
        }
        // `503` with `Retry-After`, as the API answers (issue #118).
        if matches!(e, ApiError::Busy) {
            return Self::Busy;
        }
        SigningError::Fault(e.into_response().status())
    }
}

impl From<WriteError> for SigningError {
    fn from(e: WriteError) -> SigningError {
        match e {
            WriteError::Lost => SigningError::Conflict,
            WriteError::SessionOver => SigningError::SessionOver,
            WriteError::Barred(_) => SigningError::WrongStep,
            WriteError::Stopped => SigningError::Fault(StatusCode::INTERNAL_SERVER_ERROR),
            WriteError::Refused(e) | WriteError::AtCommit(e) => e.into(),
        }
    }
}

impl IntoResponse for SigningError {
    fn into_response(self) -> Response {
        let (status, code) = self.parts();
        if let SigningError::InvalidFields(fields) = self {
            return (status, Json(json!({"error":code,"fields":fields}))).into_response();
        }
        if matches!(self, SigningError::Busy) {
            return signxline_api::pages::busy();
        }
        if let SigningError::Fault(_) = self {
            return status.into_response();
        }
        let mut answer = (status, Json(json!({ "error": code }))).into_response();
        match self {
            SigningError::SessionOver => drop(answer.extensions_mut().insert(Over)),
            SigningError::TooManyRequests(RetryAfter(secs)) => {
                let headers = answer.headers_mut();
                headers.insert(header::RETRY_AFTER, HeaderValue::from(secs));
            }
            _ => {}
        }
        answer
    }
}

#[cfg(test)]
mod tests {
    use axum::http::{StatusCode, header};
    use axum::response::IntoResponse;
    use signxline_store::StoreError;

    /// A store that stayed locked is `503` with `Retry-After` on the
    /// signing pages too (issue #118); any other store error stays `500`.
    #[test]
    fn a_busy_store_is_503() {
        let busy = crate::session::fault(StoreError::Busy("database is locked".into()));
        let busy = busy.into_response();
        assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(busy.headers()[header::RETRY_AFTER], "5");
        let other = crate::session::fault(StoreError::Db("disk I/O error".into()));
        assert_eq!(
            other.into_response().status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }
}
