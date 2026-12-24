//! The address guard (spec §7.7): which receivers a message may go to.
//!
//! An account admin chooses the receiver's URL and the server calls it, so
//! without a guard the server could be made to reach what only it can: itself,
//! its neighbours, or a cloud's metadata service.
//!
//! [`check_url`] judges the URL and a host that is an IP address. The HTTP
//! client doesn't look such a host up, so a guard in its resolver alone would
//! never see it. A host that is a name passes here, and [`allowed`] judges
//! every address it resolves to, on every attempt.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use url::{Host, Url};

/// The longest receiver URL, in bytes (the documented length).
pub const MAX_URL_BYTES: usize = 4096;

/// Why a receiver's URL is refused. It never repeats the URL, which may hold
/// a token.
#[derive(thiserror::Error, Clone, Copy, Debug, PartialEq, Eq)]
pub enum UrlError {
    #[error("the URL is longer than 4096 bytes")]
    TooLong,
    #[error("the URL is not valid")]
    Malformed,
    #[error("the URL does not start with https")]
    Scheme,
    #[error("the URL holds a user name or password")]
    UserInfo,
    #[error("the URL's address is not a public one")]
    PrivateAddress,
}

/// The URL, if a message may be sent to it. With `allow_private`, `http` and
/// every address will do. Call it before each attempt, not only when the URL
/// is saved: the setting may have changed since.
pub fn check_url(url: &str, allow_private: bool) -> Result<Url, UrlError> {
    if url.len() > MAX_URL_BYTES {
        return Err(UrlError::TooLong);
    }
    let url = Url::parse(url).map_err(|_| UrlError::Malformed)?;
    match url.scheme() {
        "https" => {}
        "http" if allow_private => {}
        _ => return Err(UrlError::Scheme),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(UrlError::UserInfo);
    }
    // The parser has turned `127.1`, `2130706433` and the like into the
    // address they mean, as the client would.
    let address: Option<IpAddr> = match url.host().ok_or(UrlError::Malformed)? {
        Host::Ipv4(ip) => Some(ip.into()),
        Host::Ipv6(ip) => Some(ip.into()),
        Host::Domain(_) => None,
    };
    if !allow_private && address.is_some_and(|ip| !allowed(ip)) {
        return Err(UrlError::PrivateAddress);
    }
    Ok(url)
}

/// Whether `ip` is on the public internet, by IANA's IPv4 and IPv6
/// special-purpose address registries (read 2026-12-22).
pub fn allowed(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !REFUSED_V4.iter().any(|(net, len)| in_v4(ip, *net, *len)),
        IpAddr::V6(ip) => {
            in_v6(ip, GLOBAL_V6.0, GLOBAL_V6.1)
                && !REFUSED_V6.iter().any(|(net, len)| in_v6(ip, *net, *len))
        }
    }
}

/// Every IPv4 range that is not globally reachable, and multicast.
const REFUSED_V4: &[(Ipv4Addr, u32)] = &[
    (Ipv4Addr::new(0, 0, 0, 0), 8),       // this network
    (Ipv4Addr::new(10, 0, 0, 0), 8),      // private
    (Ipv4Addr::new(100, 64, 0, 0), 10),   // shared (carrier NAT)
    (Ipv4Addr::new(127, 0, 0, 0), 8),     // loopback
    (Ipv4Addr::new(169, 254, 0, 0), 16),  // link-local, cloud metadata
    (Ipv4Addr::new(172, 16, 0, 0), 12),   // private
    (Ipv4Addr::new(192, 0, 0, 0), 24),    // protocol assignments
    (Ipv4Addr::new(192, 0, 2, 0), 24),    // documentation
    (Ipv4Addr::new(192, 88, 99, 0), 24),  // 6to4 relays, deprecated
    (Ipv4Addr::new(192, 168, 0, 0), 16),  // private
    (Ipv4Addr::new(198, 18, 0, 0), 15),   // benchmarking
    (Ipv4Addr::new(198, 51, 100, 0), 24), // documentation
    (Ipv4Addr::new(203, 0, 113, 0), 24),  // documentation
    (Ipv4Addr::new(224, 0, 0, 0), 4),     // multicast
    (Ipv4Addr::new(240, 0, 0, 0), 4),     // reserved, broadcast
];

/// The IPv6 range global unicast addresses come from. Loopback, unique-local,
/// link-local, multicast, IPv4-mapped and NAT64 addresses are all outside it.
const GLOBAL_V6: (Ipv6Addr, u32) = (Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 0), 3);

/// What is refused inside [`GLOBAL_V6`].
const REFUSED_V6: &[(Ipv6Addr, u32)] = &[
    (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 23), // protocol assignments, Teredo
    (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0), 32), // documentation
    (Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16), // 6to4, which holds an IPv4 address
    (Ipv6Addr::new(0x3fff, 0, 0, 0, 0, 0, 0, 0), 20), // documentation
];

/// `len` is 1 to 32.
fn in_v4(ip: Ipv4Addr, net: Ipv4Addr, len: u32) -> bool {
    (ip.to_bits() ^ net.to_bits()) >> (32 - len) == 0
}

/// `len` is 1 to 128.
fn in_v6(ip: Ipv6Addr, net: Ipv6Addr, len: u32) -> bool {
    (ip.to_bits() ^ net.to_bits()) >> (128 - len) == 0
}
