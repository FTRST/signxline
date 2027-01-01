//! Which redirect URIs an integration key may have.

/// RFC 3986 `unreserved`.
fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

/// RFC 3986 `sub-delims`.
fn is_sub_delim(b: u8) -> bool {
    matches!(
        b,
        b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'='
    )
}

/// Whether every `%` in `s` starts a two-hex-digit escape.
fn escapes_valid(s: &[u8]) -> bool {
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%' {
            let ok = s.get(i + 1).is_some_and(u8::is_ascii_hexdigit)
                && s.get(i + 2).is_some_and(u8::is_ascii_hexdigit);
            if !ok {
                return false;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    true
}

/// A redirect URI an integration key may register (RFC 6749 §3.1.2): an
/// absolute `https` URI, or an `http` one whose host is `localhost`,
/// `127.0.0.1` or `[::1]`; no fragment, no user information, nothing
/// RFC 3986 does not allow in a URI. Scheme and host are taken in lower
/// case only, as redirect URIs are compared byte for byte (spec §7.3).
pub fn check(uri: &str) -> Result<(), &'static str> {
    let refuse = Err;
    if uri.contains('#') {
        return refuse("a redirect URI must not have a fragment");
    }
    let (https, rest) = if let Some(rest) = uri.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = uri.strip_prefix("http://") {
        (false, rest)
    } else {
        return refuse("a redirect URI must be absolute and start with https:// or http://");
    };
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    if authority.contains('@') {
        return refuse("a redirect URI must not hold user information");
    }
    let (host, port) = if let Some(after) = authority.strip_prefix('[') {
        let Some(close) = after.find(']') else {
            return refuse("an IPv6 host has no closing bracket");
        };
        let host = &authority[..close + 2];
        let inner = &after[..close];
        let ipv6_byte = |b: u8| b.is_ascii_digit() || matches!(b, b'a'..=b'f' | b':' | b'.');
        if !inner.bytes().all(ipv6_byte) || inner.parse::<std::net::Ipv6Addr>().is_err() {
            return refuse("the IPv6 host is not valid");
        }
        (host, &after[close + 1..])
    } else {
        match authority.find(':') {
            Some(i) => (&authority[..i], &authority[i..]),
            None => (authority, ""),
        }
    };
    if host.is_empty() {
        return refuse("a redirect URI must name a host");
    }
    if !host.starts_with('[')
        && !host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.'))
    {
        return refuse("the host may hold only lower-case letters, digits, '-' and '.'");
    }
    if !host.starts_with('[')
        && host
            .split('.')
            .any(|l| l.is_empty() || l.starts_with('-') || l.ends_with('-'))
    {
        return refuse("each label of the host must be non-empty and not start or end with '-'");
    }
    if !port.is_empty() {
        let valid = port.strip_prefix(':').is_some_and(|digits| {
            !digits.is_empty()
                && digits.len() <= 5
                && digits.bytes().all(|b| b.is_ascii_digit())
                && digits
                    .parse::<u32>()
                    .is_ok_and(|p| (1..=65535).contains(&p))
        });
        if !valid {
            return refuse("the port is not valid");
        }
    }
    if !https && !matches!(host, "localhost" | "127.0.0.1" | "[::1]") {
        return refuse("http is allowed only on localhost, 127.0.0.1 or [::1]; use https");
    }
    let tail = tail.as_bytes();
    let tail_ok = tail.iter().all(|&b| {
        is_unreserved(b) || is_sub_delim(b) || matches!(b, b':' | b'@' | b'/' | b'?' | b'%')
    }) && escapes_valid(tail);
    if !tail_ok {
        return refuse("the path or query holds a character a URI does not allow");
    }
    Ok(())
}
