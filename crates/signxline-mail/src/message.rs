//! A mail, and its form on the wire.

use std::fmt;

use lettre::Address;
use lettre::address::Envelope;
use lettre::message::{Mailbox, MultiPart};
use uuid::Uuid;

use crate::MailError;

#[derive(Clone, PartialEq, Eq)]
pub struct InlineImage {
    pub content_type: String,
    pub bytes: Vec<u8>,
}

/// A mail to one person. The sender comes from the configuration.
#[derive(Clone, PartialEq, Eq)]
pub struct Message {
    pub to: String,
    pub to_name: String,
    pub subject: String,
    pub text: String,
    pub html: String,
    pub logo: Option<InlineImage>,
    /// Without angle brackets
    /// ([`Mailer::message_id`](crate::Mailer::message_id)).
    pub message_id: String,
}

impl fmt::Debug for Message {
    /// Shows which mail it is, and nothing it says or whom it goes to.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Message")
            .field("message_id", &self.message_id)
            .finish_non_exhaustive()
    }
}

impl Message {
    /// Documents stay behind links. Only the logo travels with the mail.
    fn metadata_body(&self) -> Result<MultiPart, MailError> {
        use lettre::message::{Attachment, SinglePart};
        if let Some(image) = &self.logo {
            let part = Attachment::new_inline("logo".into()).body(
                image.bytes.clone(),
                image
                    .content_type
                    .parse()
                    .map_err(|_| MailError::Permanent("invalid logo type".into()))?,
            );
            return Ok(MultiPart::alternative()
                .singlepart(SinglePart::plain(self.text.clone()))
                .multipart(
                    MultiPart::related()
                        .singlepart(SinglePart::html(self.html.clone()))
                        .singlepart(part),
                ));
        }
        Ok(MultiPart::alternative_plain_html(
            self.text.clone(),
            self.html.clone(),
        ))
    }
    /// Refuses a line break or other control character in anything that goes
    /// into a header. [`render`](crate::render) leaves none.
    pub fn to_email(&self, from: &Mailbox) -> Result<lettre::Message, MailError> {
        let permanent = |problem: &str| MailError::Permanent(problem.to_owned());
        let headers = [&self.to, &self.to_name, &self.subject, &self.message_id];
        if headers.iter().any(|value| value.contains(breaks_line)) {
            return Err(permanent("a header of the mail has a control character"));
        }
        let to = address(&self.to)
            .ok_or_else(|| permanent("the recipient's address can't be used for a mail"))?;
        let envelope = Envelope::new(Some(from.email.clone()), vec![to.clone()])
            .map_err(|_| permanent("the mail has no recipient"))?;
        let name = Some(self.to_name.trim()).filter(|name| !name.is_empty());
        lettre::Message::builder()
            .envelope(envelope)
            .from(from.clone())
            .to(Mailbox::new(name.map(str::to_owned), to))
            .subject(&self.subject)
            .message_id(Some(format!("<{}>", self.message_id)))
            .multipart(self.metadata_body()?)
            .map_err(|_| permanent("the mail can't be put together"))
    }
}

/// [`Mailer::message_id`](crate::Mailer::message_id) of a mail from `from`.
pub(crate) fn message_id(from: &Mailbox, mail: Uuid) -> String {
    format!("{mail}@{}", from.email.domain())
}

/// The address with its domain in ASCII (punycode), which every server takes.
/// The part before the `@` has no such form.
fn address(text: &str) -> Option<Address> {
    let given: Address = text.parse().ok()?;
    if given.domain().is_ascii() {
        return Some(given);
    }
    let domain = idna::domain_to_ascii(given.domain()).ok()?;
    Address::new(given.user(), domain).ok()
}

/// Characters that end a line somewhere, or have no place in one.
pub(crate) fn breaks_line(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}
