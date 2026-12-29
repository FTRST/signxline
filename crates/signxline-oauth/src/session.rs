//! The login cookies (spec §7.3): the session cookie, which names a login
//! session for 8 hours, and the pre-login cookie, which carries the pending
//! request and the CSRF binding for 10 minutes before the password is
//! checked. Their values are random tokens ([`crate::random::token`]); the
//! store keeps only their SHA-256 hashes.
//!
//! A third, the device cookie, marks a browser that has signed in at one
//! email address before (OWASP's "device cookies"), for 30 days. Its value
//! is not stored: it is a random device ID and an HMAC that binds the ID to
//! the address ([`device_cookie`], [`device_id_for`]). Sign-in attempts
//! that carry a valid one are limited per device instead of per address, so
//! that nobody without the cookie can lock the device out.
//!
//! All are `Secure; HttpOnly; SameSite=Lax; Path=/` with the `__Host-`
//! prefix. In `dev` mode over plain HTTP they drop the prefix and `Secure`,
//! which a browser would refuse over HTTP.

use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::hmac;
use axum::http::header::{self, InvalidHeaderValue};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::Response;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use signxline_core::{KeyRing, Secret};
use time::Duration;

use crate::random;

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

/// How long a device cookie lasts.
pub const DEVICE_LIFETIME: Duration = Duration::days(30);

/// The longest cookie value read; the server's own are 43 characters, and
/// a device cookie's 64.
const MAX_VALUE_LEN: usize = 128;

/// The label of the key derived from the master key for device cookies.
const DEVICE_KEY_LABEL: &str = "device-cookie";

/// What the device cookie's HMAC covers before the device ID.
const DEVICE_DOMAIN: &[u8] = b"signxline-device-cookie-v1\0";

/// The length of a device ID, in bytes.
const DEVICE_ID_LEN: usize = 16;

/// The length of a device cookie's HMAC-SHA256 tag, in bytes.
const DEVICE_TAG_LEN: usize = 32;

/// One of the login cookies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookieKind {
    Activation,
    /// `__Host-signxline_session`: a login session.
    Session,
    /// `__Host-signxline_pre`: before the password is checked.
    PreLogin,
    /// `__Host-signxline_device`: a browser that signed in at an address
    /// before. Logout leaves it.
    Device,
}

pub(crate) fn read_cookie(headers: &HeaderMap, name: &str) -> Option<Secret> {
    let name = name.as_bytes();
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

impl CookieKind {
    /// The cookie's name; without `__Host-` when `dev_http`.
    pub fn name(self, dev_http: bool) -> &'static str {
        match (self, dev_http) {
            (CookieKind::Activation, false) => "__Host-signxline_activation",
            (CookieKind::Activation, true) => "signxline_activation",
            (CookieKind::Session, false) => "__Host-signxline_session",
            (CookieKind::Session, true) => "signxline_session",
            (CookieKind::PreLogin, false) => "__Host-signxline_pre",
            (CookieKind::PreLogin, true) => "signxline_pre",
            (CookieKind::Device, false) => "__Host-signxline_device",
            (CookieKind::Device, true) => "signxline_device",
        }
    }

    /// How long the cookie lasts.
    pub fn lifetime(self) -> Duration {
        match self {
            CookieKind::Session => SESSION_LIFETIME,
            CookieKind::Activation | CookieKind::PreLogin => PRE_LOGIN_LIFETIME,
            CookieKind::Device => DEVICE_LIFETIME,
        }
    }

    /// The cookie's value in the request's `Cookie` headers (RFC 6265
    /// §5.4: `name=value` pairs split by `;`), all headers together. `None`
    /// when it is not there, when its name appears more than once (which of
    /// two values is ours cannot be told), or when the value is empty, longer
    /// than 128 characters or not base64url (no value this server sets).
    pub fn read(self, headers: &HeaderMap, dev_http: bool) -> Option<Secret> {
        read_cookie(headers, self.name(dev_http))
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
            (CookieKind::Activation, false) => {
                "__Host-signxline_activation=; Max-Age=0; Path=/; Secure; HttpOnly; SameSite=Lax"
            }
            (CookieKind::Activation, true) => {
                "signxline_activation=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax"
            }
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
            (CookieKind::Device, false) => {
                "__Host-signxline_device=; Max-Age=0; Path=/; Secure; HttpOnly; SameSite=Lax"
            }
            (CookieKind::Device, true) => {
                "signxline_device=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax"
            }
        })
    }
}

/// The HMAC-SHA256 tag of `device_id` for the address `email`, with a key
/// derived from the master key. The address is taken byte for byte, not
/// folded: a store may keep apart addresses that differ only in case (a
/// PostgreSQL Turkish collation lowers `I` to `ı`), so any fold could let a
/// cookie hold for another user's address. A cookie is made from the stored
/// address; a sign-in typed in another case counts by the address's bucket.
fn device_tag(keyring: &KeyRing, device_id: &[u8], email: &str) -> hmac::Tag {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &keyring.derive_key(DEVICE_KEY_LABEL));
    let mut message = Vec::with_capacity(DEVICE_DOMAIN.len() + device_id.len() + email.len());
    message.extend_from_slice(DEVICE_DOMAIN);
    message.extend_from_slice(device_id);
    message.extend_from_slice(email.as_bytes());
    hmac::sign(&key, &message)
}

/// A new device cookie's value for the address `email`: base64url without
/// padding of a new random 16-byte device ID followed by its 32-byte tag
/// (64 characters). The tag covers the address byte for byte,
/// so the cookie holds for that address only.
pub fn device_cookie(keyring: &KeyRing, email: &str) -> Secret {
    let device_id: [u8; DEVICE_ID_LEN] = random::bytes();
    let tag = device_tag(keyring, &device_id, email);
    let mut value = Vec::with_capacity(DEVICE_ID_LEN + DEVICE_TAG_LEN);
    value.extend_from_slice(&device_id);
    value.extend_from_slice(tag.as_ref());
    Secret(URL_SAFE_NO_PAD.encode(value))
}

/// The device ID of the device cookie `value`, if it is one this server
/// made for the address `email`. `None` for a value that is not base64url,
/// not exactly 48 bytes, made for another address, or whose tag does not
/// match (compared in constant time).
pub fn device_id_for(keyring: &KeyRing, value: &str, email: &str) -> Option<[u8; DEVICE_ID_LEN]> {
    let bytes = URL_SAFE_NO_PAD.decode(value).ok()?;
    if bytes.len() != DEVICE_ID_LEN + DEVICE_TAG_LEN {
        return None;
    }
    let (device_id, given) = bytes.split_at(DEVICE_ID_LEN);
    let expected = device_tag(keyring, device_id, email);
    verify_slices_are_equal(expected.as_ref(), given).ok()?;
    device_id.try_into().ok()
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

    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use signxline_core::{KeyRing, MasterKey};

    use super::{CookieKind, device_cookie, device_id_for, set_cookies_first};

    #[test]
    fn device_cookie_round_trip() {
        let ring = KeyRing::new(MasterKey::generate());
        let value = device_cookie(&ring, "ada@example.test");
        let text = value.expose();
        // 16 + 32 bytes in base64url without padding.
        assert_eq!(text.len(), 64);
        let id = device_id_for(&ring, text, "ada@example.test").expect("its own address");
        assert_eq!(URL_SAFE_NO_PAD.decode(text).unwrap()[..16], id);
        // The address is matched byte for byte: another case is not it.
        assert_eq!(device_id_for(&ring, text, "ADA@Example.TEST"), None);
        // Each cookie has a new device ID.
        let other = device_cookie(&ring, "ada@example.test");
        assert_ne!(
            device_id_for(&ring, other.expose(), "ada@example.test"),
            Some(id)
        );
        // Another master key: not ours.
        let ring2 = KeyRing::new(MasterKey::generate());
        assert_eq!(device_id_for(&ring2, text, "ada@example.test"), None);
    }

    #[test]
    fn device_cookie_refuses_another_address() {
        let ring = KeyRing::new(MasterKey::generate());
        let value = device_cookie(&ring, "ada@example.test");
        assert_eq!(
            device_id_for(&ring, value.expose(), "grace@example.test"),
            None
        );
    }

    #[test]
    fn device_cookie_matches_its_address_exactly() {
        let ring = KeyRing::new(MasterKey::generate());
        // No case is folded: a store may keep these apart.
        for (made_for, sent) in [
            ("BILL@example.test", "bill@example.test"),
            ("bill@example.test", "BILL@example.test"),
            ("Ä@example.test", "ä@example.test"),
            ("ä@example.test", "Ä@example.test"),
            ("alıce@example.test", "alice@example.test"),
            ("alice@example.test", "alıce@example.test"),
            ("adİ@example.test", "adi@example.test"),
        ] {
            let value = device_cookie(&ring, made_for);
            assert_eq!(
                device_id_for(&ring, value.expose(), sent),
                None,
                "{made_for} sent as {sent}"
            );
            assert!(device_id_for(&ring, value.expose(), made_for).is_some());
        }
    }

    #[test]
    fn device_cookie_refuses_wrong_length_and_tampering() {
        let ring = KeyRing::new(MasterKey::generate());
        let email = "ada@example.test";
        let good = device_cookie(&ring, email).expose().to_owned();
        let bytes = URL_SAFE_NO_PAD.decode(&good).unwrap();
        // Truncated, lengthened, empty, not base64url.
        let short = URL_SAFE_NO_PAD.encode(&bytes[..47]);
        let mut long_bytes = bytes.clone();
        long_bytes.push(0);
        let long = URL_SAFE_NO_PAD.encode(&long_bytes);
        for bad in [
            short.as_str(),
            long.as_str(),
            &good[..63],
            "",
            "not base64!",
        ] {
            assert_eq!(device_id_for(&ring, bad, email), None, "{bad}");
        }
        // One bit of the tag or of the device ID flipped.
        for at in [0, 16, 47] {
            let mut flipped = bytes.clone();
            flipped[at] ^= 1;
            let bad = URL_SAFE_NO_PAD.encode(&flipped);
            assert_eq!(device_id_for(&ring, &bad, email), None, "byte {at}");
        }
        // One character changed.
        let mut chars: Vec<char> = good.chars().collect();
        chars[30] = if chars[30] == 'A' { 'B' } else { 'A' };
        let bad: String = chars.into_iter().collect();
        assert_eq!(device_id_for(&ring, &bad, email), None);
        assert!(device_id_for(&ring, &good, email).is_some());
    }

    #[test]
    fn device_cookie_attributes() {
        let value = Secret("abc".to_owned());
        let set = CookieKind::Device.set(false, &value).unwrap();
        assert_eq!(
            set,
            "__Host-signxline_device=abc; Max-Age=2592000; Path=/; Secure; HttpOnly; SameSite=Lax"
        );
        assert!(set.is_sensitive());
        assert_eq!(
            CookieKind::Device.set(true, &value).unwrap(),
            "signxline_device=abc; Max-Age=2592000; Path=/; HttpOnly; SameSite=Lax"
        );
        assert_eq!(
            CookieKind::Device.delete(false),
            "__Host-signxline_device=; Max-Age=0; Path=/; Secure; HttpOnly; SameSite=Lax"
        );
        assert_eq!(
            CookieKind::Device.delete(true),
            "signxline_device=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax"
        );
        // A real value fits the reader's limits.
        let ring = KeyRing::new(MasterKey::generate());
        let real = device_cookie(&ring, "ada@example.test");
        let header = format!("signxline_device={}", real.expose());
        assert_eq!(
            read(CookieKind::Device, &[header.as_str()], true).as_deref(),
            Some(real.expose())
        );
    }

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
