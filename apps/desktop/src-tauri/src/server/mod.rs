//! One connection to a signxline server.
mod address;
mod client;
pub(crate) mod commands;
pub(crate) mod connection;
mod envelopes;
mod files;
mod lock;
mod login;
pub(crate) mod send;
mod sent;
mod vault;

#[cfg(test)]
mod tests;

use address::Address;
use serde::Serialize;
use signxline_core::{AccountId, IntegrationKeyId, UserId};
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
    Updating,
    NoDocument,
    Stale,
    AlreadySent,
    StillThere,
    Unsettled,
    SentListUnreadable,
    SentListFull,
    NoSealedFile,
    IsOriginal,
    IsKeyFile,
    Unwritable,
    Crashed,
    TooComplex,
    Unusable { place: Location },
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
            Self::Updating => "Updating",
            Self::NoDocument => "NoDocument",
            Self::Stale => "Stale",
            Self::AlreadySent => "AlreadySent",
            Self::StillThere => "StillThere",
            Self::Unsettled => "Unsettled",
            Self::SentListUnreadable => "SentListUnreadable",
            Self::SentListFull => "SentListFull",
            Self::NoSealedFile => "NoSealedFile",
            Self::IsOriginal => "IsOriginal",
            Self::IsKeyFile => "IsKeyFile",
            Self::Unwritable => "Unwritable",
            Self::Crashed => "Crashed",
            Self::TooComplex => "TooComplex",
            Self::Unusable { .. } => "Unusable",
            Self::Unexpected => "Unexpected",
        })
    }
}

#[cfg(test)]
mod http_tests;

#[derive(Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Location {
    Group(String),
    Placed(usize),
}
impl From<crate::save::SaveError> for Error {
    fn from(e: crate::save::SaveError) -> Self {
        use crate::save::{Place, SaveError::*};
        match e {
            NoDocument => Self::NoDocument,
            Updating => Self::Updating,
            Saving => Self::Busy { seconds: None },
            Refused | NoImage { .. } => Self::Stale,
            Unusable(p) => Self::Unusable {
                place: match p {
                    Place::Field(g) => Location::Group(g),
                    Place::Placed(i) => Location::Placed(i),
                },
            },
            TooLarge => Self::TooLarge,
            TooComplex => Self::TooComplex,
            Crashed => Self::Crashed,
            IsOriginal => Self::IsOriginal,
            IsKeyFile => Self::IsKeyFile,
            Unwritable => Self::Unwritable,
            _ => Self::Unexpected,
        }
    }
}
