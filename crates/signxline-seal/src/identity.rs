//! The key that seals one job's files, with its certificates.

use std::fmt;

use signxline_core::SealKeyId;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::{PrivateKey, SealError, Sealer};

/// `time` for a message.
pub(crate) fn shown(time: OffsetDateTime) -> String {
    time.format(&Rfc3339).unwrap_or_else(|_| time.to_string())
}

/// The key that seals one job's files. `Debug` shows nothing of the key but its curve.
#[derive(Clone)]
pub struct SealIdentity {
    /// `None` for the operator's.
    pub(crate) id: Option<SealKeyId>,
    pub(crate) key: PrivateKey,
    pub(crate) chain: Vec<Vec<u8>>,
    pub(crate) not_before: OffsetDateTime,
    pub(crate) not_after: OffsetDateTime,
}

impl fmt::Debug for SealIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealIdentity")
            .field("id", &self.id)
            .field("key", &self.key)
            .field("not_after", &self.not_after)
            .finish_non_exhaustive()
    }
}

impl SealIdentity {
    /// The certificates that go into each signature (DER), the key's own first.
    pub fn chain(&self) -> &[Vec<u8>] {
        &self.chain
    }

    /// A sealer with this key that asks for no timestamp, as
    /// [`Sealer::without_timestamp`] makes it.
    pub fn sealer_without_timestamp(&self) -> Result<Sealer, SealError> {
        Sealer::without_timestamp(self.key.clone(), self.chain.clone())
    }
}
