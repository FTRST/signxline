//! The login cookies (spec §7.3): the session cookie, which names a login
//! session for 8 hours, and the pre-login cookie, which carries the pending
//! request and the CSRF binding for 10 minutes before the password is
//! checked. Their values are random tokens ([`crate::random::token`]); the
//! store keeps only their SHA-256 hashes.
//!
//! Both are `Secure; HttpOnly; SameSite=Lax; Path=/` with the `__Host-`
//! prefix. In `dev` mode over plain HTTP they drop the prefix and `Secure`,
//! which a browser would refuse over HTTP.

use axum::http::header::{self, InvalidHeaderValue};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::Response;
use signxline_core::Secret;
use time::Duration;

/// `res` with `cookies` as `Set-Cookie` values placed BEFORE the
/// response's own `Set-Cookie` values, in the order given. A browser
/// applies `Set-Cookie` headers in order, so a cookie that `res` itself
/// sets or deletes (a session cookie deleted because its session ended)
/// comes last and wins over one set here (a new session cookie).
pub fn set_cookies_first<I>(cookies: I, mut res: Response) -> Response
where
    I: IntoIterator<Item = HeaderValue>,
{
    let headers = res.headers_mut();
    let own: Vec<HeaderValue> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .cloned()
        .collect();
    headers.remove(header::SET_COOKIE);
    for cookie in cookies.into_iter().chain(own) {
        headers.append(header::SET_COOKIE, cookie);
    }
    res
}

/// How long a login session lasts (spec §6).
pub const SESSION_LIFETIME: Duration = Duration::hours(8);

/// How long a pre-login cookie lasts: as long as the pending request.
pub const PRE_LOGIN_LIFETIME: Duration = Duration::minutes(10);

/// The longest cookie value read; the server's own are 43 characters.
const MAX_VALUE_LEN: usize = 128;

/// One of the two login cookies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookieKind {
    /// `__Host-signxline_session`: a login session.
    Session,
    /// `__Host-signxline_pre`: before the password is checked.
    PreLogin,
}

impl CookieKind {
    /// The cookie's name; without `__Host-` when `dev_http`.
    pub fn name(self, dev_http: bool) -> &'static str {
        match (self, dev_http) {
            (CookieKind::Session, false) => "__Host-signxline_session",
            (CookieKind::Session, true) => "signxline_session",
            (CookieKind::PreLogin, false) => "__Host-signxline_pre",
            (CookieKind::PreLogin, true) => "signxline_pre",
        }
    }

    /// How long the cookie lasts.
    pub fn lifetime(self) -> Duration {
        match self {
            CookieKind::Session => SESSION_LIFETIME,
            CookieKind::PreLogin => PRE_LOGIN_LIFETIME,
        }
    }

    /// The cookie's value in the request's `Cookie` headers (RFC 6265
    /// §5.4: `name=value` pairs split by `;`), all headers together. `None`
    /// when it is not there, when its name appears more than once (which of
    /// two values is ours cannot be told), or when the value is empty, longer
    /// than 128 characters or not base64url (no value this server sets).
    pub fn read(self, headers: &HeaderMap, dev_http: bool) -> Option<Secret> {
        let name = self.name(dev_http).as_bytes();
        let mut found: Option<&[u8]> = None;
        for value in headers.get_all(header::COOKIE) {
            for pair in value.as_bytes().split(|&b| b == b';') {
                let Some(eq) = pair.iter().position(|&b| b == b'=') else {
                    continue;
                };
                if pair[..eq].trim_ascii() != name {
                    continue;
                }
                if found.is_some() {
                    return None;
                }
                found = Some(pair[eq + 1..].trim_ascii());
            }
        }
        let value = found?;
        let ok = !value.is_empty()
            && value.len() <= MAX_VALUE_LEN
            && value
                .iter()
                .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
        if !ok {
            return None;
        }
        // Only ASCII is left, so this cannot fail.
        String::from_utf8(value.to_vec()).ok().map(Secret)
    }

    /// A `Set-Cookie` value that sets the cookie to `value` for its
    /// lifetime. Marked sensitive, so that HTTP/2 never indexes it.
    pub fn set(self, dev_http: bool, value: &Secret) -> Result<HeaderValue, InvalidHeaderValue> {
        let text = format!(
            "{}={}; Max-Age={}{}",
            self.name(dev_http),
            value.expose(),
            self.lifetime().whole_seconds(),
            attributes(dev_http)
        );
        let mut header = HeaderValue::from_str(&text)?;
        header.set_sensitive(true);
        Ok(header)
    }

    /// A `Set-Cookie` value that deletes the cookie: the same name and
    /// attributes, an empty value and `Max-Age=0`.
    pub fn delete(self, dev_http: bool) -> HeaderValue {
        HeaderValue::from_static(match (self, dev_http) {
            (CookieKind::Session, false) => {
                "__Host-signxline_session=; Max-Age=0; Path=/; Secure; HttpOnly; SameSite=Lax"
            }
            (CookieKind::Session, true) => {
                "signxline_session=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax"
            }
            (CookieKind::PreLogin, false) => {
                "__Host-signxline_pre=; Max-Age=0; Path=/; Secure; HttpOnly; SameSite=Lax"
            }
            (CookieKind::PreLogin, true) => {
                "signxline_pre=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax"
            }
        })
    }
}

/// The attributes after `Max-Age`; `Secure` only off `dev_http`.
fn attributes(dev_http: bool) -> &'static str {
    if dev_http {
        "; Path=/; HttpOnly; SameSite=Lax"
    } else {
        "; Path=/; Secure; HttpOnly; SameSite=Lax"
    }
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue, header};
    use axum::response::IntoResponse;
    use signxline_core::Secret;

    use super::{CookieKind, set_cookies_first};

    /// The response's `Set-Cookie` values, in order.
    fn set_cookie_values(res: &axum::response::Response) -> Vec<HeaderValue> {
        let values = res.headers().get_all(header::SET_COOKIE);
        values.iter().cloned().collect()
    }

    #[test]
    fn given_cookies_come_before_the_response_own() {
        let delete = CookieKind::Session.delete(true);
        let res = ([(header::SET_COOKIE, delete.clone())], "page").into_response();
        let value = Secret("abc".to_owned());
        let set = CookieKind::Session.set(true, &value).unwrap();
        let pre = CookieKind::PreLogin.delete(true);
        let res = set_cookies_first([set.clone(), pre.clone()], res);
        let all = set_cookie_values(&res);
        // The session cookie's deletion comes last, so it wins.
        assert_eq!(all, [set.clone(), pre.clone(), delete]);
        // The new session cookie stays marked sensitive.
        assert!(all[0].is_sensitive());
        // A response without cookies of its own: the given ones, in order.
        let res = set_cookies_first([set.clone(), pre.clone()], "page".into_response());
        assert_eq!(set_cookie_values(&res), [set.clone(), pre]);
        // Other headers stay.
        let res = ([(header::LOCATION, "/x")], "page").into_response();
        let res = set_cookies_first([set], res);
        assert_eq!(res.headers().get(header::LOCATION).unwrap(), "/x");
    }

    /// One `Cookie` header per value, in order.
    fn cookies(values: &[&str]) -> HeaderMap {
        values
            .iter()
            .map(|v| (header::COOKIE, HeaderValue::from_str(v).unwrap()))
            .collect()
    }

    fn read(kind: CookieKind, values: &[&str], dev_http: bool) -> Option<String> {
        kind.read(&cookies(values), dev_http)
            .map(|s| s.expose().to_owned())
    }

    #[test]
    fn read_finds_the_one_value() {
        let pre = CookieKind::PreLogin;
        assert_eq!(
            read(pre, &["signxline_pre=abc"], true).as_deref(),
            Some("abc")
        );
        assert_eq!(
            read(pre, &["a=1; signxline_pre=a-b_c ;b=2"], true).as_deref(),
            Some("a-b_c")
        );
        // Over two headers (HTTP/2 may split them).
        assert_eq!(
            read(pre, &["a=1", "signxline_pre=abc"], true).as_deref(),
            Some("abc")
        );
        assert_eq!(
            read(pre, &["__Host-signxline_pre=abc"], false).as_deref(),
            Some("abc")
        );
    }

    #[test]
    fn read_refuses_duplicates_and_foreign_values() {
        let pre = CookieKind::PreLogin;
        for values in [
            &["signxline_pre=abc; signxline_pre=abc"][..],
            &["signxline_pre=abc", "signxline_pre=def"],
            &["signxline_pre="],
            &["signxline_pre=a.b"],
            &["signxline_pre=\"abc\""],
            &["signxline_pre"],
            &["other=abc"],
            &[],
        ] {
            assert_eq!(read(pre, values, true), None, "{values:?}");
        }
        let long = format!("signxline_pre={}", "a".repeat(129));
        assert_eq!(read(pre, &[long.as_str()], true), None);
        // The names do not mix: a prefixed name is another cookie in dev
        // mode, an unprefixed one another cookie off it.
        assert_eq!(read(pre, &["__Host-signxline_pre=abc"], true), None);
        assert_eq!(read(pre, &["signxline_pre=abc"], false), None);
        assert_eq!(
            read(CookieKind::Session, &["signxline_pre=abc"], true),
            None
        );
    }

    #[test]
    fn set_and_delete_attributes() {
        let value = Secret("abc".to_owned());
        let set = CookieKind::Session.set(false, &value).unwrap();
        assert_eq!(
            set,
            "__Host-signxline_session=abc; Max-Age=28800; Path=/; Secure; HttpOnly; SameSite=Lax"
        );
        assert!(set.is_sensitive());
        assert_eq!(
            CookieKind::PreLogin.set(true, &value).unwrap(),
            "signxline_pre=abc; Max-Age=600; Path=/; HttpOnly; SameSite=Lax"
        );
        assert_eq!(
            CookieKind::PreLogin.delete(false),
            "__Host-signxline_pre=; Max-Age=0; Path=/; Secure; HttpOnly; SameSite=Lax"
        );
        assert_eq!(
            CookieKind::Session.delete(true),
            "signxline_session=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax"
        );
        assert!(
            CookieKind::Session
                .set(true, &Secret("a\nb".to_owned()))
                .is_err()
        );
    }
}
