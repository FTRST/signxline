//! The mails of the signing (Plan 1.5 spec §7.4): their texts ([`render`]) and
//! the two ways to send them, SMTP ([`SmtpMailer`]) and files ([`LogMailer`]).
//!
//! An invitation holds a link that opens the envelope, so nothing here logs a
//! mail, and no error or `Debug` output shows an address, a name, a subject, a
//! text or a link.

mod config;
mod log;
mod message;
mod smtp;
mod templates;

use std::sync::Arc;

use async_trait::async_trait;
use uuid::Uuid;

pub use config::{Driver, EmailConfig, EmailConfigError, Tls};
pub use log::LogMailer;
pub use message::{InlineImage, Message};
pub use smtp::{SmtpMailer, SmtpOptions};
pub use templates::{
    Vars, activation, authorization, render, render_branded, render_with_expiry, signup,
};

/// Why a mail wasn't sent. The text says at which step, with the server's reply
/// code if there is one, and holds nothing of the mail.
#[derive(thiserror::Error, Clone, Debug, PartialEq, Eq)]
pub enum MailError {
    /// The receiver doesn't have it. A later attempt can work.
    #[error("{0}")]
    Retry(String),
    /// Nor will they get it: this mail will never be accepted.
    #[error("{0}")]
    Permanent(String),
    /// The receiver may have it: the content was on its way, and no answer to
    /// it came back. A later attempt can work.
    #[error("{0}")]
    Unknown(String),
}

#[async_trait]
pub trait Mailer: Send + Sync {
    /// The `Message-ID` of the mail with this ID in the outbox, without angle
    /// brackets: the same at each attempt, so that a receiver can drop a mail
    /// that comes twice.
    fn message_id(&self, mail: Uuid) -> String;

    /// `Ok` once the mail is handed over. Of the errors only
    /// [`MailError::Unknown`] leaves open whether it is.
    async fn send(&self, message: &Message) -> Result<(), MailError>;
}

/// The mailer of `email.driver`. A wrong setting is `Permanent`.
pub fn mailer(config: &EmailConfig) -> Result<Arc<dyn Mailer>, MailError> {
    Ok(match config.driver {
        Driver::Smtp => Arc::new(SmtpMailer::new(config, SmtpOptions::default())?),
        Driver::Log => Arc::new(LogMailer::new(config)?),
    })
}
