//! The `convert` configuration section (spec §9). As with `api`, the app's
//! `Config` holds it and checks its ranges.

use std::fmt;

use serde::{Deserialize, Serialize};
use url::Url;

/// `convert`: the Gotenberg sidecar.
/// `Debug` shows the URL only once it is known to hold no password.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConvertConfig {
    /// The sidecar's base URL, as `http://gotenberg:3000`. Without one only
    /// PDFs are accepted.
    pub gotenberg_url: Option<String>,
    /// The sidecar's version, in any form. Change it with every upgrade, so
    /// that drafts are converted again.
    pub gotenberg_version: Option<String>,
    /// Seconds one document may take.
    pub timeout_secs: u64,
    /// The largest PDF taken from the sidecar, in bytes (50 MiB).
    pub max_output_bytes: u64,
}

impl Default for ConvertConfig {
    fn default() -> Self {
        ConvertConfig {
            gotenberg_url: None,
            gotenberg_version: None,
            timeout_secs: 30,
            max_output_bytes: 52_428_800,
        }
    }
}

impl fmt::Debug for ConvertConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConvertConfig")
            .field("gotenberg_url", &self.base_url())
            .field("gotenberg_version", &self.gotenberg_version)
            .field("timeout_secs", &self.timeout_secs)
            .field("max_output_bytes", &self.max_output_bytes)
            .finish()
    }
}

/// `convert.gotenberg_url` is no base URL. It doesn't repeat the value.
#[derive(thiserror::Error, Clone, Copy, Debug, PartialEq, Eq)]
#[error(
    "convert.gotenberg_url must be an http or https URL without a user name, password, \
     query or fragment"
)]
pub struct UrlError;

impl ConvertConfig {
    /// The checked base URL without a trailing slash, if one is set.
    pub fn base_url(&self) -> Result<Option<String>, UrlError> {
        let Some(text) = &self.gotenberg_url else {
            return Ok(None);
        };
        let url = Url::parse(text).map_err(|_| UrlError)?;
        let plain = matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none();
        if !plain {
            return Err(UrlError);
        }
        Ok(Some(url.as_str().trim_end_matches('/').to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(url: &str) -> Result<Option<String>, UrlError> {
        ConvertConfig {
            gotenberg_url: Some(url.to_owned()),
            ..ConvertConfig::default()
        }
        .base_url()
    }

    #[test]
    fn debug_shows_no_password() {
        let shown = |url: &str| {
            let gotenberg_url = Some(url.to_owned());
            format!(
                "{:?}",
                ConvertConfig {
                    gotenberg_url,
                    ..ConvertConfig::default()
                }
            )
        };
        assert!(shown("http://gotenberg:3000").contains("http://gotenberg:3000"));
        for url in ["http://ann:marker@gotenberg/", "marker"] {
            assert!(!shown(url).contains("marker"), "{}", shown(url));
        }
    }

    #[test]
    fn base_urls() {
        assert_eq!(ConvertConfig::default().base_url(), Ok(None));
        for (url, expected) in [
            ("http://gotenberg:3000", "http://gotenberg:3000"),
            ("http://gotenberg:3000/", "http://gotenberg:3000"),
            ("https://10.0.0.1/pdf/", "https://10.0.0.1/pdf"),
        ] {
            assert_eq!(base(url), Ok(Some(expected.to_owned())), "{url}");
        }
        for url in [
            "",
            "gotenberg:3000",
            "ftp://gotenberg/",
            "http://ann@gotenberg/",
            "http://ann:pw@gotenberg/",
            "http://gotenberg/?a=b",
            "http://gotenberg/#a",
        ] {
            assert_eq!(base(url), Err(UrlError), "{url:?}");
        }
    }
}
