//! Host routing (spec §7.1, D-0120): the OAuth addresses answer only on a
//! configured OAuth host; any other host gets `404` with an empty body.

use std::net::Ipv6Addr;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{self, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::state::OAuthState;

/// Passes the request on only when [`request_host`] is one of
/// `hosts.oauth`; otherwise answers `404` with an empty body.
pub async fn require_oauth_host(
    State(state): State<Arc<OAuthState>>,
    req: Request,
    next: Next,
) -> Response {
    let allowed = request_host(&req).is_some_and(|host| {
        state
            .hosts
            .oauth
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&host))
    });
    if allowed {
        next.run(req).await
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

/// The request's host, lower-case and without its port: the URI's
/// authority when it has one (HTTP/2 `:authority`, or an HTTP/1.1
/// absolute-form target, RFC 9112 §3.2.2), else the one `Host` header.
/// `None` when there is none, when `Host` is sent twice, is not visible
/// ASCII, or is not a host with an optional port (user information
/// included). Plan 1.3's REST host check uses it too.
pub fn request_host<B>(req: &http::Request<B>) -> Option<String> {
    if let Some(authority) = req.uri().authority() {
        return normalise_host(authority.as_str());
    }
    let mut values = req.headers().get_all(header::HOST).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    normalise_host(value.to_str().ok()?)
}

/// `host[:port]` or `[v6][:port]`, lower-case and without the port; an
/// IPv6 address in its short form (`[0:0:0:0:0:0:0:1]` is `[::1]`). A
/// name may hold ASCII letters, digits, `-`, `.`, `_` and `~` only; a
/// bracketed address must be IPv6; a port is digits only. The start check
/// of `hosts` uses it too, so that a configured name is one a request can
/// match.
pub fn normalise_host(s: &str) -> Option<String> {
    let (host, rest) = match s.strip_prefix('[') {
        Some(inner) => {
            let end = inner.find(']')?;
            let addr: Ipv6Addr = inner[..end].parse().ok()?;
            (format!("[{addr}]"), &inner[end + 1..])
        }
        None => {
            let (host, rest) = s.split_at(s.find(':').unwrap_or(s.len()));
            let name_ok = !host.is_empty()
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b));
            if !name_ok {
                return None;
            }
            (host.to_ascii_lowercase(), rest)
        }
    };
    let port_ok = match rest.strip_prefix(':') {
        Some(port) => port.bytes().all(|b| b.is_ascii_digit()),
        None => rest.is_empty(),
    };
    port_ok.then_some(host)
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{HeaderValue, Request, Version, header};

    use super::request_host;

    fn with_host(value: &[u8]) -> Request<Body> {
        Request::builder()
            .uri("/oauth/token")
            .header(header::HOST, HeaderValue::from_bytes(value).unwrap())
            .body(Body::empty())
            .unwrap()
    }

    fn host(value: &str) -> Option<String> {
        request_host(&with_host(value.as_bytes()))
    }

    #[test]
    fn request_host_from_host_header() {
        assert_eq!(host("auth.example").as_deref(), Some("auth.example"));
        assert_eq!(host("Auth.Example:8443").as_deref(), Some("auth.example"));
        assert_eq!(host("auth.example:").as_deref(), Some("auth.example"));
        assert_eq!(host("127.0.0.1:8080").as_deref(), Some("127.0.0.1"));
        assert_eq!(host("[::1]").as_deref(), Some("[::1]"));
        assert_eq!(host("[::1]:8080").as_deref(), Some("[::1]"));
        assert_eq!(host("[2001:DB8::1]:443").as_deref(), Some("[2001:db8::1]"));
        assert_eq!(host("[0:0:0:0:0:0:0:1]:80").as_deref(), Some("[::1]"));
    }

    #[test]
    fn request_host_refuses_malformed() {
        for bad in [
            "",
            ":8080",
            "::1",
            "[::1",
            "[::1]x",
            "[]",
            "[auth.example]",
            "auth.example:80:80",
            "auth.example:http",
            "user@auth.example",
            "auth example",
            "auth.example/x",
            "auth.example?x",
            "auth.example#x",
            "http://auth.example",
        ] {
            assert_eq!(host(bad), None, "{bad:?}");
        }
        // Not visible ASCII.
        assert_eq!(request_host(&with_host(b"auth.\xffexample")), None);
    }

    #[test]
    fn request_host_needs_exactly_one_host_header() {
        let none = Request::builder()
            .uri("/oauth/token")
            .body(Body::empty())
            .unwrap();
        assert_eq!(request_host(&none), None);
        let twice = Request::builder()
            .uri("/oauth/token")
            .header(header::HOST, "auth.example")
            .header(header::HOST, "auth.example")
            .body(Body::empty())
            .unwrap();
        assert_eq!(request_host(&twice), None);
    }

    #[test]
    fn request_host_prefers_uri_authority() {
        let req = Request::builder()
            .version(Version::HTTP_2)
            .uri("https://Auth.Example:8443/oauth/token")
            .header(header::HOST, "other.example")
            .body(Body::empty())
            .unwrap();
        assert_eq!(request_host(&req).as_deref(), Some("auth.example"));
        let with_user = Request::builder()
            .uri("https://user@auth.example/oauth/token")
            .header(header::HOST, "auth.example")
            .body(Body::empty())
            .unwrap();
        assert_eq!(request_host(&with_user), None);
    }
}
