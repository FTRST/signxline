//! Only the sender's name and our own link go into a notice.
pub fn sender(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " '-&".contains(c) {
                c
            } else {
                ' '
            }
        })
        .collect();
    let short: String = name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(40)
        .collect();
    if short.is_empty() {
        "signxline".into()
    } else {
        short.trim_end().into()
    }
}

pub fn invitation(name: &str, link: &str) -> String {
    format!(
        "{} sent you documents to review. Open them here: {link}",
        sender(name)
    )
}

pub fn reminder(name: &str, link: &str) -> String {
    format!(
        "Reminder from {}: please review your documents. {link}",
        sender(name)
    )
}

pub fn warning(name: &str, link: &str) -> String {
    format!(
        "The deadline is near. Review your documents from {} now: {link}",
        sender(name)
    )
}

pub fn completed(name: &str, link: &str) -> String {
    format!(
        "Your documents from {} are complete. Download them here: {link}",
        sender(name)
    )
}

pub fn void(name: &str) -> String {
    format!(
        "{} cancelled the request. No further action is needed.",
        sender(name)
    )
}

pub fn decline(name: &str) -> String {
    format!(
        "Someone declined the request from {}. No further action is needed.",
        sender(name)
    )
}

/// What a message to a recipient is about, with its link if it has one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Notice<'a> {
    Invitation(&'a str),
    Reminder(&'a str),
    Warning(&'a str),
    Completed(&'a str),
    Voided,
    Declined,
}

impl<'a> Notice<'a> {
    /// The words of a text.
    pub fn text(&self, name: &str) -> String {
        match self {
            Self::Invitation(link) => invitation(name, link),
            Self::Reminder(link) => reminder(name, link),
            Self::Warning(link) => warning(name, link),
            Self::Completed(link) => completed(name, link),
            Self::Voided => void(name),
            Self::Declined => decline(name),
        }
    }
    pub fn link(&self) -> Option<&'a str> {
        match self {
            Self::Invitation(link)
            | Self::Reminder(link)
            | Self::Warning(link)
            | Self::Completed(link) => Some(link),
            Self::Voided | Self::Declined => None,
        }
    }
    /// The name of its approved WhatsApp template in the configuration.
    pub fn template(&self) -> &'static str {
        match self {
            Self::Invitation(_) => "invitation",
            Self::Reminder(_) => "reminder",
            Self::Warning(_) => "warning",
            Self::Completed(_) => "completed",
            Self::Voided => "voided",
            Self::Declined => "declined",
        }
    }
}

pub fn code(code: &str) -> String {
    format!("Your signxline code is {code}. It expires in 10 minutes. Keep it private.")
}

pub fn twiml(code: &str) -> String {
    let digits = code
        .chars()
        .map(|c| match c {
            '&' => "&amp;".into(),
            '<' => "&lt;".into(),
            '>' => "&gt;".into(),
            '"' => "&quot;".into(),
            '\'' => "&apos;".into(),
            _ => c.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        r#"<Response><Say>Your signxline code is {digits}.</Say><Pause length="2"/><Say>Again, {digits}.</Say></Response>"#
    )
}
