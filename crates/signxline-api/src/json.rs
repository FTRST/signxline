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

use std::borrow::Cow;
use std::fmt;

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, FailedToBufferBody};
use axum::extract::{FromRequest, Request};
use axum::http::{HeaderMap, header};
use serde::de::{self, DeserializeOwned, Deserializer, Visitor};

use crate::error::ApiError;
use crate::names::{ContractType, Refused, RequestBody, canonical};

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
    T: RequestBody,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = json_body(req, state).await?;
        parse_json(&bytes).map(ApiJson)
    }
}

/// The unparsed body of a JSON request, with [`ApiJson`]'s rejections:
/// `415` without a JSON `Content-Type`, `413` over the router's body limit,
/// `400` for any other read error. For a handler that reads the raw JSON
/// before its typed form (`POST /envelopes`, spec §8.8).
pub(crate) async fn json_body<S: Send + Sync>(req: Request, state: &S) -> Result<Bytes, ApiError> {
    if !is_json(req.headers()) {
        return Err(ApiError::UnsupportedMediaType);
    }
    raw_body(req, state).await
}

pub(crate) async fn raw_body<S: Send + Sync>(req: Request, state: &S) -> Result<Bytes, ApiError> {
    Bytes::from_request(req, state)
        .await
        .map_err(|rejection| match rejection {
            BytesRejection::FailedToBufferBody(FailedToBufferBody::LengthLimitError(_)) => {
                ApiError::RequestTooLarge
            }
            _ => ApiError::InvalidRequestBody { path: None },
        })
}

/// Whether the one `Content-Type` header names `application/json` (in any
/// case, parameters allowed). None, two, or another type: no.
fn is_json(headers: &HeaderMap) -> bool {
    content_type_is(headers, "application/json")
}

/// Whether the one `Content-Type` header's type and subtype are `essence`
/// (in any case, parameters allowed). None, two, or another type: no.
pub(crate) fn content_type_is(headers: &HeaderMap, essence: &str) -> bool {
    let mut values = headers.get_all(header::CONTENT_TYPE).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return false;
    };
    let Ok(value) = value.to_str() else {
        return false;
    };
    let found = value.split(';').next().unwrap_or_default().trim();
    found.eq_ignore_ascii_case(essence)
}

/// Parses `bytes` as one JSON value of type `T`, with nothing after it but
/// whitespace. An error is `INVALID_REQUEST_BODY` with the path of the
/// field it is about, when there is one; serde's error text is dropped.
/// `T` holds structs and lists only, never a map keyed by the caller's
/// text, a `#[serde(flatten)]` or `#[serde(deny_unknown_fields)]`: each
/// would put a name the caller chose in the path. Unknown fields are
/// accepted and ignored anyway (spec §8.8).
///
/// The body must be a JSON object, as every request body of the contract
/// is: serde builds a struct from an array too, field by field in order,
/// so `[]` would otherwise pass as an empty request.
///
/// A body with the escape `\u0000` anywhere, also in a field nobody reads,
/// is `INVALID_REQUEST_BODY` without a path: PostgreSQL's `TEXT` cannot hold
/// U+0000, so one that reached the store would be a server fault there and
/// pass on SQLite.
///
/// A field name of the contract matches in any case. The same name twice in
/// one object counts once if both values are the same, and is
/// `INVALID_REQUEST_BODY` if not ([`crate::names`], D-0180). A path has the
/// contract's spelling.
///
/// So are a body nested too deep and one with too many names and values
/// (`MAX_LEVELS` and `MAX_VALUES` in [`crate::names`]).
pub fn parse_json<T: RequestBody>(bytes: &[u8]) -> Result<T, ApiError> {
    Body::new(bytes, T::CONTRACT)?.parse()
}

/// Keep the normal name and shape checks, but refuse NUL per directory entry.
pub(crate) fn directory_batch<T: RequestBody>(
    bytes: &[u8],
    unwrap: impl FnOnce(T) -> serde_json::Value,
    key: &str,
) -> Result<serde_json::Value, ApiError> {
    use serde_json::Value;
    fn invalid(v: &Value) -> bool {
        match v {
            Value::String(s) => s.contains('\0'),
            Value::Array(a) => a.iter().any(invalid),
            Value::Object(o) => o.iter().any(|(k, v)| k.contains('\0') || invalid(v)),
            _ => false,
        }
    }
    if !has_nul_escape(bytes) {
        return parse_json(bytes).map(unwrap);
    }
    let body = Body {
        text: canonical(bytes, T::CONTRACT),
        contract: T::CONTRACT,
    };
    let mut v = unwrap(body.parse()?);
    let rows = v
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .ok_or_else(|| refused(None))?;
    for row in rows {
        if invalid(row) {
            *row = Value::Null;
        }
    }
    if invalid(&v) {
        return Err(refused(None));
    }
    Ok(v)
}

/// A body after [`parse_json`]'s checks of its text and with its names in the
/// contract's spelling, to be parsed into one type or more. So an operation that
/// looks for refused fields before it reads the body does this work once.
pub(crate) struct Body<'a> {
    text: Result<Cow<'a, [u8]>, Refused<'a>>,
    contract: ContractType,
}

impl<'a> Body<'a> {
    pub(crate) fn new(bytes: &'a [u8], contract: ContractType) -> Result<Self, ApiError> {
        if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return Err(refused(None));
        }
        if has_nul_escape(bytes) {
            return Err(refused(None));
        }
        let text = canonical(bytes, contract);
        Ok(Body { text, contract })
    }

    pub(crate) fn value(&self) -> Result<serde_json::Value, ApiError> {
        typed(self.text.as_ref().map_err(|_| refused(None))?)
    }

    /// Ordinary envelopes ignore templateRequired, including values that
    /// would be invalid on a template. Keep the typed read for all other fields.
    pub(crate) fn parse_ordinary<T: RequestBody>(&self) -> Result<T, ApiError> {
        match self.parse() {
            Err(ApiError::InvalidRequestBody { path: Some(path) })
                if path.ends_with(".templateRequired") => {}
            result => return result,
        }
        let mut value = self.value()?;
        let recipients = if self.contract == ContractType::EnvelopeDefinition {
            value.get_mut("recipients")
        } else {
            Some(&mut value)
        };
        if let Some(recipients) = recipients {
            for list in signxline_core::from_template::RECIPIENT_LISTS {
                for r in recipients
                    .get_mut(list)
                    .and_then(serde_json::Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    if let Some(r) = r.as_object_mut() {
                        r.remove("templateRequired");
                    }
                }
            }
        }
        typed(&serde_json::to_vec(&value).map_err(|e| ApiError::internal("definition", &e))?)
    }

    pub(crate) fn parse<T: RequestBody>(&self) -> Result<T, ApiError> {
        // A template's definition and its envelope twin have the same fields
        // (`templateRecipients` and `envelopeRecipients`), so one is read as
        // the other.
        assert!(
            T::CONTRACT == self.contract || T::CONTRACT.fields() == self.contract.fields(),
            "the body of one operation"
        );
        match &self.text {
            Ok(text) => typed(text),
            // An error of type before the place where reading ended comes
            // first, as it would in the whole text, and has its path.
            Err(Refused { read }) => Err(typed::<T>(read).err().unwrap_or_else(|| refused(None))),
        }
    }
}

/// [`parse_json`] after its checks of the text as a whole.
fn typed<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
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

/// Whether the JSON text holds the escape `\u0000`. Each backslash is read
/// together with the byte after it, so in `\\u0000` (an escaped backslash
/// and the text `u0000`) there is none. One pass, nothing allocated. The raw
/// byte 0 needs no look: JSON allows it nowhere, and serde refuses it.
fn has_nul_escape(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while let Some(at) = memchr::memchr(b'\\', rest) {
        rest = &rest[at + 1..];
        if rest.starts_with(b"u0000") {
            return true;
        }
        rest = rest.get(1..).unwrap_or_default();
    }
    false
}

fn refused(path: Option<String>) -> ApiError {
    tracing::debug!(
        "request body refused: not valid JSON, a NUL character, a name with two values, too \
         many values or levels, or a field of the wrong type"
    );
    ApiError::InvalidRequestBody { path }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use serde::Deserialize;

    use super::{parse_json, typed};
    use crate::error::ApiError;
    use crate::model::EnvelopeDefinition;
    use crate::names::{ContractType, MAX_LEVELS, RequestBody};

    /// Every field has a default, as in the request types: serde would build
    /// it from `[]` as well as from `{}`.
    #[derive(Debug, Default, Deserialize)]
    struct AllDefault {
        #[serde(default)]
        #[allow(dead_code)]
        status: Option<String>,
    }

    impl RequestBody for AllDefault {
        const CONTRACT: ContractType = ContractType::Envelope;
    }

    #[test]
    fn only_an_object_is_a_body() {
        for body in [&b"{}"[..], b" \r\n\t{\"status\": \"sent\"}"] {
            assert!(parse_json::<AllDefault>(body).is_ok());
        }
        for body in [
            &b"[]"[..],
            b" [\"sent\"]",
            b"null",
            b"\"x\"",
            b"1",
            b"true",
            b"",
        ] {
            assert_eq!(
                parse_json::<AllDefault>(body).unwrap_err(),
                ApiError::InvalidRequestBody { path: None },
                "{}",
                String::from_utf8_lossy(body)
            );
        }
    }

    #[test]
    fn nul_is_refused() {
        for body in [
            r#"{"status": "\u0000"}"#,
            r#"{"status": "a\u0000b"}"#,
            // An escaped backslash, then the escape.
            r#"{"status": "\\\u0000"}"#,
            r#"{"status": "\n\u0000"}"#,
            // In a field that is not read, in a name, and nested.
            r#"{"x": "\u0000"}"#,
            r#"{"\u0000": 1}"#,
            r#"{"x": [{"y": "\u0000"}]}"#,
            // No path, also when a field has the wrong type.
            r#"{"status": 1, "x": "\u0000"}"#,
            // The raw byte.
            "{\"status\": \"\0\"}",
        ] {
            assert_eq!(
                parse_json::<AllDefault>(body.as_bytes()).unwrap_err(),
                ApiError::InvalidRequestBody { path: None },
                "{body}"
            );
        }
    }

    #[test]
    fn other_escapes_pass() {
        for (body, expected) in [
            (r#"{"status": "\\u0000"}"#, r"\u0000"),
            (r#"{"status": "\\\\u0000"}"#, r"\\u0000"),
            (r#"{"status": "u0000"}"#, "u0000"),
            (r#"{"status": "\u0001"}"#, "\u{1}"),
            (r#"{"status": "\u000a0000"}"#, "\n0000"),
        ] {
            let parsed = parse_json::<AllDefault>(body.as_bytes()).unwrap();
            assert_eq!(parsed.status.as_deref(), Some(expected), "{body}");
        }
        // A body cut off in an escape is a syntax error, not a panic.
        for body in [
            r#"{"status": "\"#,
            r#"{"status": "\u"#,
            r#"{"status": "\u000"#,
        ] {
            assert_eq!(
                parse_json::<AllDefault>(body.as_bytes()).unwrap_err(),
                ApiError::InvalidRequestBody { path: None },
                "{body}"
            );
        }
    }

    /// A field that nobody reads may be nested up to the limit, spelled in any
    /// way, and one that is read has no more levels than its type.
    #[test]
    fn depth_has_a_limit() {
        for (open, close, levels) in [
            ("[", "]", 1),
            (r#"{"a":"#, "}", 1),
            (r#"[{"Status":"#, "}]", 2),
        ] {
            for name in ["x", "Notification"] {
                let most = (MAX_LEVELS - 1) / levels;
                for (depth, passes) in [(most, true), (most + 1, false), (100_000, false)] {
                    let value = format!("{}1{}", open.repeat(depth), close.repeat(depth));
                    let body = format!(r#"{{"{name}": {value}, "Status": "sent"}}"#);
                    let status = parse_json::<AllDefault>(body.as_bytes()).map(|p| p.status);
                    let expected = if passes {
                        Ok(Some("sent".to_owned()))
                    } else {
                        Err(ApiError::InvalidRequestBody { path: None })
                    };
                    assert_eq!(status, expected);
                    let body = format!(r#"{{"Status": {value}}}"#);
                    assert_eq!(
                        parse_json::<AllDefault>(body.as_bytes()).unwrap_err(),
                        ApiError::InvalidRequestBody {
                            path: Some("status".to_owned())
                        }
                    );
                }
            }
        }
    }

    /// How long a body of 25 MB with a document takes, with its names spelled
    /// right and in capitals, and before D-0180: a look at each byte for a NUL,
    /// then serde. The aim is under 1.5 times (Plan 1.8). To measure, run this
    /// alone with `--release`, `--ignored` and `--nocapture`.
    #[test]
    #[ignore = "speed: run by hand"]
    fn large_body_speed() {
        fn time(read: impl FnOnce()) -> Duration {
            let start = Instant::now();
            read();
            start.elapsed()
        }
        let body = |documents: &str, content: &str| {
            let text = "QUJD".repeat(25_000_000 / 4);
            format!(r#"{{"{documents}": [{{"{content}": "{text}"}}]}}"#)
        };
        let usual = body("documents", "documentBase64");
        let capitals = body("Documents", "DOCUMENTBASE64");
        let new = |body: &str| {
            let read: EnvelopeDefinition = parse_json(body.as_bytes()).unwrap();
            let documents = read.documents.unwrap();
            let content = documents[0].document_base64.as_ref().unwrap();
            assert_eq!(content.len(), 25_000_000);
        };
        let mut best = [Duration::MAX; 3];
        for _ in 0..7 {
            let times = [
                time(|| {
                    assert!(!usual.bytes().any(|b| b == b'\\'));
                    typed::<EnvelopeDefinition>(usual.as_bytes()).unwrap();
                }),
                time(|| new(&usual)),
                time(|| new(&capitals)),
            ];
            for (best, time) in best.iter_mut().zip(times) {
                *best = time.min(*best);
            }
        }
        let [before, same, changed] = best;
        println!("before {before:?}, same names {same:?}, changed names {changed:?}");
    }
}
