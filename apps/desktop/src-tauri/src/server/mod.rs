//! One connection to a signxline server.
mod address;
mod client;
pub(crate) mod connection;
mod files;
mod lock;
mod login;
mod vault;

#[cfg(test)]
mod tests;

use address::Address;
use serde::Serialize;
use signxline_core::{AccountId, IntegrationKeyId};
use zeroize::Zeroizing;
type Secret = Zeroizing<String>;

#[derive(PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum Error {
    Address,
    File,
    SecondInstance,
    Ports,
    Browser,
    Cancelled,
    Timeout,
    Denied,
    NoAccount,
    Offline,
    Untrusted,
    LoggedOut,
    NotAllowed,
    TooLarge,
    Busy { seconds: Option<u64> },
    Refused { code: String },
    Unexpected,
}

// Even a valid error code can contain something the server shouldn't have echoed.
impl std::fmt::Debug for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Address => "Address",
            Self::File => "File",
            Self::SecondInstance => "SecondInstance",
            Self::Ports => "Ports",
            Self::Browser => "Browser",
            Self::Cancelled => "Cancelled",
            Self::Timeout => "Timeout",
            Self::Denied => "Denied",
            Self::NoAccount => "NoAccount",
            Self::Offline => "Offline",
            Self::Untrusted => "Untrusted",
            Self::LoggedOut => "LoggedOut",
            Self::NotAllowed => "NotAllowed",
            Self::TooLarge => "TooLarge",
            Self::Busy { .. } => "Busy",
            Self::Refused { .. } => "Refused",
            Self::Unexpected => "Unexpected",
        })
    }
}

#[cfg(test)]
mod http_tests;
