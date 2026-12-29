//! Tagged PDF/A-2b evidence for an envelope, before the server adds its seal.
mod model;
mod page;
mod wording;
pub use model::*;
pub use page::render;
/// Use the names captured at the time of the action.
pub fn delegated_event(at: time::OffsetDateTime, action: &str, by: &str) -> String {
    format!("{} {} — {}", timestamp(at), action, by)
}
use signxline_core::layout::{Direction, Metrics};
use signxline_fonts::Fonts;
use std::fmt::Write;

#[derive(Debug, thiserror::Error)]
pub enum CertificateError {
    #[error("certificate text could not be laid out")]
    Text,
    #[error("invalid signature dimensions")]
    Image,
    #[error("invalid certificate metadata or PDF configuration")]
    Configuration,
    #[error("certificate serialization failed")]
    Pdf(#[from] krilla::error::KrillaError),
}

/// Limit an observation before expanding missing characters. Escape controls
/// too so a browser string cannot introduce new lines or change direction.
pub fn recorded(text: &str, fonts: &Fonts) -> String {
    let end = text.char_indices().nth(256).map_or(text.len(), |(i, _)| i);
    shown(&text[..end], fonts)
}

/// `text` as it can be drawn, whatever it is: a certificate that fails would keep an
/// envelope from being completed.
fn shown(text: &str, fonts: &Fonts) -> String {
    let chain = fonts.chain("", false);
    let mut out = String::new();
    for c in text.chars() {
        let s = c.to_string();
        if !c.is_control()
            && !matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200e}'|'\u{200f}')
            && chain
                .iter()
                .any(|id| fonts.missing(id, &s, Direction::LeftToRight).is_empty())
        {
            out.push(c);
        } else {
            let _ = write!(out, "U+{:04X}", c as u32);
        }
    }
    out
}

/// Whole UTC seconds for the human-readable evidence.
pub fn timestamp(at: time::OffsetDateTime) -> String {
    let t = at.to_offset(time::UtcOffset::UTC);
    format!(
        "{} {:02}:{:02}:{:02} UTC",
        t.date(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

#[test]
fn utc_seconds() {
    let at = time::OffsetDateTime::from_unix_timestamp(1800000000).unwrap();
    assert_eq!(timestamp(at), "2027-01-15 08:00:00 UTC");
}
