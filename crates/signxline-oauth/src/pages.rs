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
//! login page, the TOTP page and the consent page.

use std::collections::BTreeSet;

use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::limits::RetryAfter;

/// Where the stylesheet is served.
pub const STYLESHEET_PATH: &str = "/oauth/assets/pages.css";

/// The stylesheet, embedded in the binary.
const STYLESHEET: &str = include_str!("pages.css");

/// The policy of a page whose forms post to this server only.
const CSP_SELF: &str = "default-src 'none'; style-src 'self'; form-action 'self'; \
                        frame-ancestors 'none'; base-uri 'none'";

/// The one message of every failed sign-in, whatever failed.
const LOGIN_FAILED: &str = "The email address or password is not correct.";

/// The one message of every wrong TOTP code, whatever was wrong with it.
const TOTP_FAILED: &str = "That code is not correct. Enter the code your app shows now.";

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
    /// The integration key is for members of its account only: `403`, never a
    /// redirect.
    MembersOnly,
    /// The form's CSRF token or its cookie is missing or wrong, or the
    /// session may not post this form yet: `403`.
    Forbidden,
    AccountUnavailable,
    NoIdentity,
    /// The pending request or the login session is unknown, bound to
    /// another cookie, or expired: `400`.
    Expired,
    /// Too many wrong TOTP codes: the login session has been deleted and
    /// the sign-in must start again. `400`, no form.
    TooManyCodes,
    /// Over a rate limit (spec §8.3): `429` with `Retry-After`, no form.
    TooManyAttempts(RetryAfter),
    /// The store stayed locked for the whole wait (issue #118): `503` with
    /// `Retry-After`.
    Busy,
    /// The server could not complete the step: `500`.
    ServerError,
}

impl PageError {
    fn status(self) -> StatusCode {
        match self {
            PageError::BadRequest | PageError::Expired | PageError::TooManyCodes => {
                StatusCode::BAD_REQUEST
            }
            PageError::AccountUnavailable
            | PageError::NoIdentity
            | PageError::MembersOnly
            | PageError::Forbidden => StatusCode::FORBIDDEN,
            PageError::TooManyAttempts(_) => StatusCode::TOO_MANY_REQUESTS,
            PageError::Busy => StatusCode::SERVICE_UNAVAILABLE,
            PageError::ServerError => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn title(self) -> &'static str {
        match self {
            PageError::BadRequest => "Request not valid",
            PageError::AccountUnavailable | PageError::NoIdentity | PageError::MembersOnly => {
                "Sign-in refused"
            }
            PageError::Forbidden => "Form not accepted",
            PageError::Expired => "Sign-in expired",
            PageError::TooManyCodes => "Too many wrong codes",
            PageError::TooManyAttempts(_) => "Too many attempts",
            PageError::Busy => "Server busy",
            PageError::ServerError => "Something went wrong",
        }
    }

    fn message(self) -> &'static str {
        match self {
            PageError::BadRequest => {
                "This sign-in request cannot be used. Go back to the application and try again."
            }
            PageError::AccountUnavailable => {
                "This account cannot be used. Contact the server operator."
            }
            PageError::MembersOnly => {
                "This application is only for members of the account it belongs to."
            }
            PageError::NoIdentity => "This login has no user here. Ask an administrator for help.",
            PageError::Forbidden => {
                "This form could not be checked. Go back to the application and start again."
            }
            PageError::Expired => {
                "This sign-in request has run out or is no longer known. \
                 Start again from the application."
            }
            PageError::TooManyCodes => {
                "This sign-in has ended after too many wrong codes. \
                 Start again from the application."
            }
            PageError::TooManyAttempts(_) => {
                "There have been too many attempts to sign in. \
                 Wait a minute, then try again."
            }
            PageError::Busy => "The server is busy. Wait a few seconds, then try again.",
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
        let mut res = html(self.status(), document(self.title(), &main), None);
        let wait = match self {
            PageError::TooManyAttempts(wait) => Some(wait),
            PageError::Busy => Some(crate::limits::BUSY_RETRY),
            _ => None,
        };
        if let Some(RetryAfter(secs)) = wait {
            res.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(secs));
        }
        res
    }
}

/// Logs why a step could not be completed, by its kind and the error's
/// text, then answers the `500` page. The callers pass errors of the store
/// and invalid header values (a cookie, a redirect `Location`): their texts
/// name database errors or say that a header value was not valid, never a
/// cookie, a token, a code, a password, an email or a request ID.
pub(crate) fn server_error(what: &str, error: &(dyn std::error::Error + 'static)) -> PageError {
    if crate::limits::is_busy(error) {
        tracing::warn!(source = what, "the store stayed locked");
        return PageError::Busy;
    }
    tracing::error!(source = what, error = %error, "sign-in step failed");
    PageError::ServerError
}

/// `200` with the plain "signed out" page of logout (spec §7.5): no form,
/// so the policy allows `form-action 'self'` only.
pub(crate) fn signed_out() -> Response {
    let main = "<h1>Signed out</h1>\n\
                <p>You have signed out of signxline. You can close this window.</p>\n";
    html(StatusCode::OK, document("Signed out", main), None)
}

/// The login form of one pending request. Holds the request ID and the CSRF
/// token, so it has no `Debug`.
pub(crate) struct LoginPage<'a> {
    pub signup: bool,
    pub oidc: Option<&'a crate::oidc::Offer>,
    /// Some accounts have a login provider of their own.
    pub organisation: bool,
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
        self.render_message(LOGIN_FAILED)
    }
    pub(crate) fn render_message(&self, message: &str) -> Response {
        let alert = if self.failed {
            format!(
                "<p class=\"alert\" role=\"alert\">{}</p>\n",
                escape(message)
            )
        } else {
            String::new()
        };
        let mut main = format!(
            "<h1>Sign in</h1>\n\
             <p class=\"lead\">to continue to <strong>{key}</strong></p>\n\
             {alert}",
            key = escape(self.key_name)
        );
        if self.signup {
            main.push_str(r#"<p><a href="/oauth/signup">Create an account</a></p>"#);
        }
        if let Some(provider) = self.oidc {
            main.push_str(&provider.link(self.request_id));
        }
        if self.organisation {
            main.push_str(&format!(
                r#"<p><a href="{}?request_id={}">Sign in with your organisation</a></p>"#,
                crate::oidc::ORGANISATION,
                escape(self.request_id)
            ));
        }
        if self.oidc.is_some_and(|p| !p.passwords) {
            return client_page("Sign in", &main, self.redirect_uri);
        }
        main.push_str(&format!(
            "<form method=\"post\" action=\"/oauth/login\">\n\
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
            request_id = escape(self.request_id),
            csrf = escape(self.csrf),
            email = escape(self.email),
        ));
        client_page("Sign in", &main, self.redirect_uri)
    }
}

/// The TOTP form of one pending request, for a session that has passed the
/// password but not the TOTP step. Holds the request ID and the CSRF token,
/// so it has no `Debug`.
pub(crate) struct TotpPage<'a> {
    pub request_id: &'a str,
    pub csrf: &'a str,
    /// Whether a code was just refused: shows the one fixed message.
    pub failed: bool,
    /// The stored request's redirect URI, whose origin the policy names.
    pub redirect_uri: &'a str,
}

impl TotpPage<'_> {
    /// `200` with the form, posting to `/oauth/login/totp`.
    pub fn render(&self) -> Response {
        let alert = if self.failed {
            format!(
                "<p class=\"alert\" role=\"alert\">{}</p>\n",
                escape(TOTP_FAILED)
            )
        } else {
            String::new()
        };
        let main = format!(
            "<h1>Enter your code</h1>\n\
             <p class=\"lead\">Open your authenticator app and enter the \
             6-digit code it shows for signxline.</p>\n\
             {alert}\
             <form method=\"post\" action=\"/oauth/login/totp\">\n\
             <input type=\"hidden\" name=\"request_id\" value=\"{request_id}\">\n\
             <input type=\"hidden\" name=\"csrf\" value=\"{csrf}\">\n\
             <label for=\"code\">Code</label>\n\
             <input id=\"code\" name=\"code\" type=\"text\" inputmode=\"numeric\" \
             pattern=\"[0-9]{{6}}\" minlength=\"6\" maxlength=\"6\" \
             autocomplete=\"one-time-code\" required autofocus>\n\
             <button type=\"submit\">Continue</button>\n\
             </form>\n",
            request_id = escape(self.request_id),
            csrf = escape(self.csrf),
        );
        client_page("Enter your code", &main, self.redirect_uri)
    }
}

/// The consent form of one pending request: names the integration key and
/// lists the scopes it asks for. Holds the request ID and the CSRF token, so
/// it has no `Debug`.
pub(crate) struct ConsentPage<'a> {
    /// The integration key's name, shown to the user.
    pub key_name: &'a str,
    /// The request's recognised scopes.
    pub scopes: &'a BTreeSet<String>,
    pub request_id: &'a str,
    pub csrf: &'a str,
    /// The stored request's redirect URI, whose origin the policy names.
    pub redirect_uri: &'a str,
}

impl ConsentPage<'_> {
    /// `200` with the form, posting `decision=allow` or `decision=deny` to
    /// `/oauth/consent`.
    pub fn render(&self) -> Response {
        let scopes: String = self
            .scopes
            .iter()
            .map(|scope| format!("<li>{}</li>\n", escape(scope)))
            .collect();
        let main = format!(
            "<h1>Allow access</h1>\n\
             <p class=\"lead\"><strong>{key}</strong> asks to use your signxline \
             account with these permissions:</p>\n\
             <ul>\n\
             {scopes}\
             </ul>\n\
             <form method=\"post\" action=\"/oauth/consent\">\n\
             <input type=\"hidden\" name=\"request_id\" value=\"{request_id}\">\n\
             <input type=\"hidden\" name=\"csrf\" value=\"{csrf}\">\n\
             <button type=\"submit\" name=\"decision\" value=\"allow\">Allow</button>\n\
             <button type=\"submit\" name=\"decision\" value=\"deny\">Deny</button>\n\
             </form>\n",
            key = escape(self.key_name),
            request_id = escape(self.request_id),
            csrf = escape(self.csrf),
        );
        client_page("Allow access", &main, self.redirect_uri)
    }
}

/// `200` with a page whose POST can end in a redirect to the client at
/// `redirect_uri`: its policy's `form-action` names the client's origin
/// besides `'self'`, or `'self'` only when the origin cannot be named
/// safely.
pub(crate) fn invitation(main: &str, script: Option<&str>) -> Response {
    form_page("Account invitation", main, script)
}
pub(crate) fn form_page(title: &str, main: &str, script: Option<&str>) -> Response {
    let mut page = html(StatusCode::OK, document(title, main), None);
    if let Some(script) = script {
        use base64::Engine;
        use sha2::Digest;
        let digest = base64::engine::general_purpose::STANDARD.encode(sha2::Sha256::digest(script));
        if let Ok(value) =
            HeaderValue::from_str(&format!("{CSP_SELF}; script-src 'sha256-{digest}'"))
        {
            page.headers_mut()
                .insert(header::CONTENT_SECURITY_POLICY, value);
        }
    }
    page
}
pub(crate) fn client_page(title: &str, main: &str, redirect_uri: &str) -> Response {
    let origin = form_origin(redirect_uri);
    if origin.is_none() && redirect_uri != crate::console::HOME {
        tracing::warn!(
            "the redirect URI has no origin a policy can name; \
             the page allows form-action 'self' only"
        );
    }
    html(StatusCode::OK, document(title, main), origin.as_deref())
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
pub(crate) fn policy(origin: Option<&str>) -> HeaderValue {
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
