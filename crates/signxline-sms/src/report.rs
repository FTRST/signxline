//! What a provider says later about a text that it has taken (#137).
use crate::Refusal;

/// What a genuine report says.
#[derive(Clone, PartialEq, Eq)]
pub enum Report {
    Undelivered {
        why: Refusal,
        code: Option<String>,
    },
    /// On its way, or delivered. There is nothing to do.
    Other,
}

// Like `Outcome`: a provider's code can echo the number.
impl std::fmt::Debug for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Other => f.write_str("Other"),
            Self::Undelivered { why, .. } => f
                .debug_struct("Undelivered")
                .field("why", why)
                .finish_non_exhaustive(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BadReport {
    #[error("the report is not from the provider")]
    Denied,
    #[error("the report cannot be read")]
    Malformed,
}
