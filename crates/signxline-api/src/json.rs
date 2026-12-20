//! JSON request bodies (spec §7.1, "Global Constraints" of the plan).
//!
//! DocuSign's spec types most numbers and booleans as strings; a request
//! may send either, so [`de_str_or_num`] and [`de_str_or_bool`] take both.
//! [`ApiJson`] parses a body: a `Content-Type` other than JSON is `415`, a
//! body over the limit is `413` `REQUEST_TOO_LARGE`, and a syntax or type
//! error is `400` `INVALID_REQUEST_BODY`. serde's error text quotes the
//! offending value, so it is never used: the message holds at most the
//! field's path (`recipients.signers[0].routingOrder`), from
//! `serde_path_to_error`, and the log line holds nothing of the request.

use std::fmt;

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, FailedToBufferBody};
use axum::extract::{FromRequest, Request};
use axum::http::{HeaderMap, header};
use serde::de::{self, DeserializeOwned, Deserializer, Visitor};

use crate::error::ApiError;

/// A string as it is, or an integer as its decimal digits. Anything else,
/// a float included, is a type error.
pub fn de_str_or_num<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    struct StrOrNum;

    impl Visitor<'_> for StrOrNum {
        type Value = String;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a string or an integer")
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<String, E> {
            Ok(v.to_owned())
        }

        fn visit_string<E: de::Error>(self, v: String) -> Result<String, E> {
            Ok(v)
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<String, E> {
            Ok(v.to_string())
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<String, E> {
            Ok(v.to_string())
        }
    }

    deserializer.deserialize_any(StrOrNum)
}

/// A boolean, or the string `"true"` or `"false"` in any case. Anything
/// else is a type error.
pub fn de_str_or_bool<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    struct StrOrBool;

    impl Visitor<'_> for StrOrBool {
        type Value = bool;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a boolean, or \"true\" or \"false\"")
        }

        fn visit_bool<E: de::Error>(self, v: bool) -> Result<bool, E> {
            Ok(v)
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<bool, E> {
            if v.eq_ignore_ascii_case("true") {
                Ok(true)
            } else if v.eq_ignore_ascii_case("false") {
                Ok(false)
            } else {
                // A fixed text: the value is not repeated.
                Err(E::custom("expected \"true\" or \"false\""))
            }
        }
    }

    deserializer.deserialize_any(StrOrBool)
}

/// A JSON request body parsed into `T`. Rejections are [`ApiError`]s:
/// `415` `INVALID_REQUEST_BODY` without a JSON `Content-Type`, `413`
/// `REQUEST_TOO_LARGE` over the router's body limit, `400`
/// `INVALID_REQUEST_BODY` for any other read error, a syntax error,
/// trailing data or a field of the wrong type.
#[derive(Debug)]
pub struct ApiJson<T>(pub T);

impl<T, S> FromRequest<S> for ApiJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        if !is_json(req.headers()) {
            return Err(ApiError::UnsupportedMediaType);
        }
        let bytes = Bytes::from_request(req, state)
            .await
            .map_err(|rejection| match rejection {
                BytesRejection::FailedToBufferBody(FailedToBufferBody::LengthLimitError(_)) => {
                    ApiError::RequestTooLarge
                }
                _ => ApiError::InvalidRequestBody { path: None },
            })?;
        parse_json(&bytes).map(ApiJson)
    }
}

/// Whether the one `Content-Type` header names `application/json` (in any
/// case, parameters allowed). None, two, or another type: no.
fn is_json(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(header::CONTENT_TYPE).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return false;
    };
    let Ok(value) = value.to_str() else {
        return false;
    };
    let essence = value.split(';').next().unwrap_or_default().trim();
    essence.eq_ignore_ascii_case("application/json")
}

/// Parses `bytes` as one JSON value of type `T`, with nothing after it but
/// whitespace. An error is `INVALID_REQUEST_BODY` with the path of the
/// field it is about, when there is one; serde's error text is dropped.
/// `T` holds structs and lists only, never a map keyed by the caller's
/// text, a `#[serde(flatten)]` or `#[serde(deny_unknown_fields)]`: each
/// would put a name the caller chose in the path. Unknown fields are
/// accepted and ignored anyway (spec §8.8).
pub fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let value: T = serde_path_to_error::deserialize(&mut deserializer).map_err(|err| {
        // A path only for a value of the wrong type: that is a field `T`
        // declares, so the path holds our field names and indices. A syntax
        // error or an early end can sit inside a field the caller made up,
        // whose name is the caller's text, so it gets no path; nor does the
        // root (`.`), a place serde could not name (`?`), or a long path.
        let path = err.path().to_string();
        let typed = err.inner().classify() == serde_json::error::Category::Data;
        refused((typed && path != "." && path != "?" && path.len() <= MAX_PATH_LEN).then_some(path))
    })?;
    deserializer.end().map_err(|_| refused(None))?;
    Ok(value)
}

/// The longest field path an error message names.
const MAX_PATH_LEN: usize = 200;

fn refused(path: Option<String>) -> ApiError {
    tracing::debug!("request body refused: not valid JSON, or a field of the wrong type");
    ApiError::InvalidRequestBody { path }
}
