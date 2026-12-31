//! Check both the address the person gave and the one the server gave.
use super::Error;
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(crate) struct Address(Url);

fn local(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

impl Address {
    pub fn parse(input: &str) -> Result<Self, Error> {
        // Check before parsing too. URL parsing loses empty credentials, dot
        // segments and unusual spellings of IPv4 addresses.
        let (_, tail) = input.split_once("://").ok_or(Error::Address)?;
        let authority = tail.strip_suffix('/').unwrap_or(tail);
        if authority.is_empty()
            || authority.contains(['@', '/', '\\', '?', '#'])
            || input.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(Error::Address);
        }
        let url = Url::parse(input).map_err(|_| Error::Address)?;
        let host = url.host_str().ok_or(Error::Address)?;
        let raw = if url.port().is_some() || authority.ends_with(":80") {
            authority.rsplit_once(':').map_or(authority, |(h, _)| h)
        } else {
            authority
        };
        if url.scheme() == "https"
            || (url.scheme() == "http" && local(host) && raw.eq_ignore_ascii_case(host))
        {
            Ok(Self(url))
        } else {
            Err(Error::Address)
        }
    }

    pub fn rest(&self, base: &str) -> Result<Self, Error> {
        let Self(mut url) = Self::parse(base)?;
        if self.0.scheme() == "http" && url.host_str().is_some_and(local) {
            url.set_scheme("http").map_err(|_| Error::Address)?;
            url.set_port(self.0.port()).map_err(|_| Error::Address)?;
        }
        Ok(Self(url))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
    pub fn path(&self, path: &str) -> Url {
        let mut url = self.0.clone();
        url.set_path(path);
        url
    }
}

impl TryFrom<String> for Address {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value).map_err(|_| "invalid server address")
    }
}
impl From<Address> for String {
    fn from(value: Address) -> Self {
        value.0.into()
    }
}
