//! The sign-in pages (spec §7.3): hand-written HTML and CSS of our own, no
//! script and no third-party asset. Every value put into a page goes
//! through [`escape`].
//!
//! Every HTML page carries `Content-Type: text/html; charset=utf-8`, a
//! strict `Content-Security-Policy`, `Referrer-Policy: no-referrer` and
//! `X-Content-Type-Options: nosniff`; the router's layer adds
//! `Cache-Control: no-store`. The policy's `form-action` names the client's
//! origin besides `'self'` only on a page whose POST can end in a redirect
//! to the client (Chromium applies `form-action` to that redirect): the
//! login page here; Task 11 adds the TOTP and consent pages.

use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

/// Where the stylesheet is served.
pub const STYLESHEET_PATH: &str = "/oauth/assets/pages.css";

/// The stylesheet, embedded in the binary.
const STYLESHEET: &str = include_str!("pages.css");

/// The policy of a page whose forms post to this server only.
const CSP_SELF: &str = "default-src 'none'; style-src 'self'; form-action 'self'; \
                        frame-ancestors 'none'; base-uri 'none'";

/// The one message of every failed sign-in, whatever failed.
const LOGIN_FAILED: &str = "The email address or password is not correct.";

/// `s` with `&`, `<`, `>`, `"` and `'` replaced by character references, so
/// that it is text in an element and in a quoted attribute value alike.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// `GET /oauth/assets/pages.css`.
pub(crate) async fn stylesheet() -> Response {
    (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/css; charset=utf-8"),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        STYLESHEET,
    )
        .into_response()
}

/// Why a sign-in step answers with an error page instead of going on. Each
/// page has a fixed text; none repeats a submitted value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PageError {
    /// The authorization request names no known integration key or no
    /// registered redirect URI, or cannot be read: `400`, never a redirect.
    BadRequest,
    /// The form's CSRF token or its pre-login cookie is missing or wrong:
    /// `403`.
    Forbidden,
    /// The pending request is unknown, bound to another cookie, or expired:
    /// `400`.
    Expired,
    /// The server could not complete the step: `500`.
    ServerError,
}

impl PageError {
    fn status(self) -> StatusCode {
        match self {
            PageError::BadRequest | PageError::Expired => StatusCode::BAD_REQUEST,
            PageError::Forbidden => StatusCode::FORBIDDEN,
            PageError::ServerError => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn title(self) -> &'static str {
        match self {
            PageError::BadRequest => "Request not valid",
            PageError::Forbidden => "Form not accepted",
            PageError::Expired => "Sign-in expired",
            PageError::ServerError => "Something went wrong",
        }
    }

    fn message(self) -> &'static str {
        match self {
            PageError::BadRequest => {
                "This sign-in request cannot be used. Go back to the application and try again."
            }
            PageError::Forbidden => {
                "This form could not be checked. Go back to the application and start again."
            }
            PageError::Expired => {
                "This sign-in request has run out or is no longer known. \
                 Start again from the application."
            }
            PageError::ServerError => "The server could not finish this step. Try again later.",
        }
    }
}

impl IntoResponse for PageError {
    fn into_response(self) -> Response {
        let main = format!(
            "<h1>{}</h1>\n<p>{}</p>\n",
            escape(self.title()),
            escape(self.message())
        );
        html(self.status(), document(self.title(), &main), None)
    }
}

/// Logs why a step could not be completed, by its kind and the error's
/// text, then answers the `500` page. The error texts of the store and of a
/// blocking task name database errors and panics, never a cookie, a token,
/// a password, an email or a request ID.
pub(crate) fn server_error(what: &str, error: &dyn std::error::Error) -> PageError {
    tracing::error!(source = what, error = %error, "sign-in step failed");
    PageError::ServerError
}

/// The login form of one pending request. Holds the request ID and the CSRF
/// token, so it has no `Debug`.
pub(crate) struct LoginPage<'a> {
    /// The integration key's name, shown to the user.
    pub key_name: &'a str,
    pub request_id: &'a str,
    pub csrf: &'a str,
    /// The email to show in the field again; empty on the first showing.
    pub email: &'a str,
    /// Whether a sign-in just failed: shows the one fixed message.
    pub failed: bool,
    /// The stored request's redirect URI, whose origin the policy names.
    pub redirect_uri: &'a str,
}

impl LoginPage<'_> {
    /// `200` with the form, posting to `/oauth/login`.
    pub fn render(&self) -> Response {
        let alert = if self.failed {
            format!(
                "<p class=\"alert\" role=\"alert\">{}</p>\n",
                escape(LOGIN_FAILED)
            )
        } else {
            String::new()
        };
        let main = format!(
            "<h1>Sign in</h1>\n\
             <p class=\"lead\">to continue to <strong>{key}</strong></p>\n\
             {alert}\
             <form method=\"post\" action=\"/oauth/login\">\n\
             <input type=\"hidden\" name=\"request_id\" value=\"{request_id}\">\n\
             <input type=\"hidden\" name=\"csrf\" value=\"{csrf}\">\n\
             <label for=\"email\">Email address</label>\n\
             <input id=\"email\" name=\"email\" type=\"email\" autocomplete=\"username\" \
             maxlength=\"320\" required autofocus value=\"{email}\">\n\
             <label for=\"password\">Password</label>\n\
             <input id=\"password\" name=\"password\" type=\"password\" \
             autocomplete=\"current-password\" maxlength=\"1024\" required>\n\
             <button type=\"submit\">Sign in</button>\n\
             </form>\n",
            key = escape(self.key_name),
            request_id = escape(self.request_id),
            csrf = escape(self.csrf),
            email = escape(self.email),
        );
        let origin = form_origin(self.redirect_uri);
        if origin.is_none() {
            tracing::warn!(
                "the redirect URI has no origin a policy can name; \
                 the login page allows form-action 'self' only"
            );
        }
        html(
            StatusCode::OK,
            document("Sign in", &main),
            origin.as_deref(),
        )
    }
}

/// A whole page around `main`.
fn document(title: &str, main: &str) -> String {
    format!(
        "<!doctype html>\n\
         <html lang=\"en\">\n\
         <head>\n\
         <meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"referrer\" content=\"no-referrer\">\n\
         <title>{title} - signxline</title>\n\
         <link rel=\"stylesheet\" href=\"{STYLESHEET_PATH}\">\n\
         </head>\n\
         <body>\n\
         <main class=\"card\">\n\
         {main}\
         </main>\n\
         </body>\n\
         </html>\n",
        title = escape(title),
    )
}

/// An HTML answer with the headers of every page. `origin`, when given, is
/// added to `form-action`.
fn html(status: StatusCode, body: String, origin: Option<&str>) -> Response {
    let headers: [(HeaderName, HeaderValue); 4] = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        ),
        (header::CONTENT_SECURITY_POLICY, policy(origin)),
        (
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
    ];
    (status, headers, body).into_response()
}

/// The `Content-Security-Policy` value; `form-action` adds `origin` when
/// given. A value that is not a valid header falls back to `'self'` only.
fn policy(origin: Option<&str>) -> HeaderValue {
    let Some(origin) = origin else {
        return HeaderValue::from_static(CSP_SELF);
    };
    let text = format!(
        "default-src 'none'; style-src 'self'; form-action 'self' {origin}; \
         frame-ancestors 'none'; base-uri 'none'"
    );
    HeaderValue::from_str(&text).unwrap_or_else(|_| {
        tracing::warn!("the client's origin is no valid header value; form-action 'self' only");
        HeaderValue::from_static(CSP_SELF)
    })
}

/// The origin of `uri` (scheme, host and port if any, RFC 6454) as a
/// policy source: `scheme://host[:port]`. `None`, so that nothing else can
/// reach the header, unless the scheme is RFC 3986 `ALPHA *( ALPHA / DIGIT
/// / "+" / "-" / "." )`, the host is ASCII letters, digits, `-` and `.` or
/// a bracketed IPv6 address of hex digits, `:` and `.`, and the port is 1
/// to 5 digits. User information is refused with the rest.
pub(crate) fn form_origin(uri: &str) -> Option<String> {
    let (scheme, rest) = uri.split_once("://")?;
    let mut scheme_bytes = scheme.bytes();
    let scheme_ok = scheme_bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && scheme_bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
    if !scheme_ok {
        return None;
    }
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let (host, port) = match authority.strip_prefix('[') {
        Some(after) => {
            let close = after.find(']')?;
            let inner = &after[..close];
            let ok = !inner.is_empty()
                && inner
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.'));
            if !ok {
                return None;
            }
            (&authority[..close + 2], &after[close + 1..])
        }
        None => {
            let (host, port) = authority.split_at(authority.find(':').unwrap_or(authority.len()));
            let ok = !host.is_empty()
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'));
            if !ok {
                return None;
            }
            (host, port)
        }
    };
    let port_ok = match port.strip_prefix(':') {
        Some(digits) => {
            (1..=5).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
        }
        None => port.is_empty(),
    };
    port_ok.then(|| format!("{}://{host}{port}", scheme.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::{escape, form_origin};

    #[test]
    fn escape_replaces_the_five() {
        assert_eq!(
            escape(r#"<script>"'&</script>"#),
            "&lt;script&gt;&quot;&#39;&amp;&lt;/script&gt;"
        );
        assert_eq!(escape("plain é text"), "plain é text");
        assert_eq!(escape("&amp;"), "&amp;amp;");
    }

    #[test]
    fn origin_of_registered_uris() {
        for (uri, origin) in [
            ("https://app.example.test/cb", "https://app.example.test"),
            ("https://app.example.test", "https://app.example.test"),
            (
                "https://app.example.test:8443/oauth/cb?x=1&y=a%20b",
                "https://app.example.test:8443",
            ),
            ("https://app.example.test?x=1", "https://app.example.test"),
            ("http://localhost:8080/cb", "http://localhost:8080"),
            ("http://127.0.0.1/cb", "http://127.0.0.1"),
            ("http://[::1]:8080/cb", "http://[::1]:8080"),
            ("HTTPS://app.example.test/cb", "https://app.example.test"),
        ] {
            assert_eq!(form_origin(uri).as_deref(), Some(origin), "{uri}");
        }
    }

    #[test]
    fn origin_refuses_what_could_reach_the_header() {
        for uri in [
            "app.example.test/cb",
            "://app.example.test",
            "1https://app.example.test",
            "https://",
            "https:///cb",
            "https://user@app.example.test/cb",
            "https://app.example.test;script-src *",
            "https://app.example.test, *",
            "https://app example.test",
            "https://app.example.test:",
            "https://app.example.test:123456",
            "https://app.example.test:80a",
            "https://app_example.test",
            "https://app.example.test'",
            "https://[::1",
            "https://[]",
            "https://[::1;]",
            "https://[::1]x",
            "https://app.example.test\r\nX: y",
            "ht tps://app.example.test",
        ] {
            assert_eq!(form_origin(uri), None, "{uri:?}");
        }
    }
}
