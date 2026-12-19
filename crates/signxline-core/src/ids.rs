//! Identifiers: lower-case hyphenated v4 GUIDs, serialised as strings
//! (SP1 design §4).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

macro_rules! guid_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
        pub struct $name(pub Uuid);

        impl $name {
            /// A new random (v4) ID.
            #[allow(clippy::new_without_default)]
            pub fn new() -> Self {
                Self(Uuid::new_v4())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0.hyphenated(), f)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let s = String::deserialize(deserializer)?;
                s.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

guid_id!(
    /// An account.
    AccountId
);
guid_id!(
    /// A user.
    UserId
);
guid_id!(
    /// A stored blob.
    BlobId
);
guid_id!(
    /// A job in the queue.
    JobId
);
guid_id!(
    /// An integration key (the OAuth `client_id`).
    IntegrationKeyId
);
guid_id!(
    /// An envelope.
    EnvelopeId
);
guid_id!(
    /// A recipient's `recipientIdGuid` (ours; the caller's `recipientId`
    /// is a number, see `envelope::caller_id`).
    RecipientIdGuid
);
