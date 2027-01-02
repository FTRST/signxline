//! The token endpoint's errors (RFC 6749 §5.2). Each description is a
//! fixed text: none is ever built from a submitted value.

use std::fmt;

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::limits::RetryAfter;

/// An RFC 6749 §5.2 error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OAuthError {
    InvalidRequest,
    InvalidClient,
    InvalidGrant,
    UnauthorizedClient,
    UnsupportedGrantType,
    /// A revocation of a token of a type this server can't revoke, an
    /// access token (RFC 7009 §2.2.1, D-0461).
    UnsupportedTokenType,
    InvalidScope,
    /// The user's consent for the integration key does not cover what the
    /// grant needs (spec §7.2, D-0008): `400 consent_required`.
    ConsentRequired,
    /// Over a rate limit (spec §8.3, D-0128): `429` with `Retry-After`, and
    /// `temporarily_unavailable`, the nearest registered code (RFC 6749
    /// §4.1.2.1).
    TooManyRequests(RetryAfter),
    /// The store stayed locked for the whole wait (issue #118): `503` with
    /// `Retry-After`, and `temporarily_unavailable` as for a rate limit.
    Busy,
    ServerError,
}

impl From<RetryAfter> for OAuthError {
    fn from(wait: RetryAfter) -> Self {
        OAuthError::TooManyRequests(wait)
    }
}

impl OAuthError {
    /// The `error` code.
    pub fn code(self) -> &'static str {
        match self {
            OAuthError::InvalidRequest => "invalid_request",
            OAuthError::InvalidClient => "invalid_client",
            OAuthError::InvalidGrant => "invalid_grant",
            OAuthError::UnauthorizedClient => "unauthorized_client",
            OAuthError::UnsupportedGrantType => "unsupported_grant_type",
            OAuthError::UnsupportedTokenType => "unsupported_token_type",
            OAuthError::InvalidScope => "invalid_scope",
            OAuthError::ConsentRequired => "consent_required",
            OAuthError::TooManyRequests(_) => "temporarily_unavailable",
            OAuthError::Busy => "temporarily_unavailable",
            OAuthError::ServerError => "server_error",
        }
    }

    /// The `error_description`: a fixed text per error.
    pub fn description(self) -> &'static str {
        match self {
            OAuthError::InvalidRequest => {
                "The request is missing a required parameter, repeats one, or is malformed."
            }
            OAuthError::InvalidClient => "Client authentication failed.",
            OAuthError::InvalidGrant => "The grant is invalid, expired or revoked.",
            OAuthError::UnauthorizedClient => {
                "The client is not authorized to use this grant type."
            }
            OAuthError::UnsupportedGrantType => "The grant type is not supported.",
            OAuthError::UnsupportedTokenType => {
                "Only refresh tokens can be revoked; access tokens end when they expire."
            }
            OAuthError::InvalidScope => "The requested scope is invalid or not allowed.",
            OAuthError::ConsentRequired => {
                "The user has not consented to the scopes this grant needs."
            }
            OAuthError::TooManyRequests(_) => "Too many requests. Try again later.",
            OAuthError::Busy => "The server is busy. Try again in a few seconds.",
            OAuthError::ServerError => "The server could not complete the request.",
        }
    }

    /// `401` for `invalid_client`, `429` over a rate limit, `500` for
    /// `server_error`, else `400` (`consent_required` included, design
    /// §5.2).
    pub fn status(self) -> StatusCode {
        match self {
            OAuthError::InvalidClient => StatusCode::UNAUTHORIZED,
            OAuthError::TooManyRequests(_) => StatusCode::TOO_MANY_REQUESTS,
            OAuthError::Busy => StatusCode::SERVICE_UNAVAILABLE,
            OAuthError::ServerError => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::BAD_REQUEST,
        }
    }
}

impl fmt::Display for OAuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for OAuthError {}

impl IntoResponse for OAuthError {
    fn into_response(self) -> Response {
        let body = serde_json::json!({
            "error": self.code(),
            "error_description": self.description(),
        });
        let mut res = (self.status(), Json(body)).into_response();
        if self == OAuthError::InvalidClient {
            res.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static(r#"Basic realm="signxline""#),
            );
        }
        let wait = match self {
            OAuthError::TooManyRequests(wait) => Some(wait),
            OAuthError::Busy => Some(crate::limits::BUSY_RETRY),
            _ => None,
        };
        if let Some(RetryAfter(secs)) = wait {
            res.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(secs));
        }
        res
    }
}
