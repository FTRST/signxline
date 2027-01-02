//! What the mails say. The wording is signxline's own.

use signxline_core::mail::MailKind;

use crate::Message;
use crate::message::breaks_line;
use signxline_core::look::Look;

/// What a mail tells. All of it is text: markup in it is shown, not used.
/// It has no `Debug`, because of the link and the reason.
#[derive(Clone, Copy)]
pub struct Vars<'a> {
    /// The name of the account the envelope was sent from.
    pub account: &'a str,
    /// The name of the user who sent it.
    pub sender: &'a str,
    /// The recipient the mail is about: the one who is invited, the one who
    /// declined, or the one who no longer has to act.
    pub recipient: &'a str,
    /// The envelope's subject, or the recipient's own.
    pub subject: &'a str,
    /// The sender's message; an invitation shows it, if it isn't blank.
    pub body: &'a str,
    /// Where to sign or download the documents. It becomes the target of a
    /// link as it is: **the caller guarantees its scheme**, `https`, or `http`
    /// on a loopback address.
    pub link: Option<&'a str>,
    /// Why someone declined; only `Declined` shows it. **For the sender's mail
    /// only:** pass `None` for everyone else.
    pub reason: Option<&'a str>,
    /// In a mail to the host of a guest who signs in person: the guest.
    pub guest: Option<&'a str>,
}

/// The mail of this kind to `to`, an address and a name.
pub fn render(kind: MailKind, to: (&str, &str), vars: &Vars<'_>, message_id: String) -> Message {
    render_with_expiry(kind, to, vars, message_id, None)
}

/// The UTC expiry date is shown in warnings and late invitations.
pub fn render_with_expiry(
    kind: MailKind,
    to: (&str, &str),
    vars: &Vars<'_>,
    message_id: String,
    expires: Option<&str>,
) -> Message {
    render_branded(kind, to, vars, message_id, expires, None, None)
}
pub fn render_branded(
    kind: MailKind,
    to: (&str, &str),
    vars: &Vars<'_>,
    message_id: String,
    expires: Option<&str>,
    look: Option<&Look>,
    logo: Option<crate::InlineImage>,
) -> Message {
    let (to, to_name) = (one_line(to.0), one_line(to.1));
    let [account, sender, recipient, subject] = [
        look.map_or(vars.account, |l| &l.company),
        vars.sender,
        vars.recipient,
        vars.subject,
    ]
    .map(one_line);
    let guest = vars.guest.map(one_line);
    let vars = Vars {
        guest: guest.as_deref(),
        account: &account,
        sender: &sender,
        recipient: &recipient,
        subject: &subject,
        ..*vars
    };
    let blocks = blocks(kind, &to_name, &vars, expires);
    Message {
        subject: subject_line(kind, &vars),
        text: if look.is_some() && kind == MailKind::Completed {
            format!("{account}\n\n{}", text(&blocks))
        } else {
            text(&blocks)
        },
        html: html(&blocks, look),
        logo,
        to,
        to_name,
        message_id,
    }
}

/// A part of a mail, the same in both forms.
enum Block<'a> {
    Paragraph(String),
    /// Someone's own words, below a line that says whose.
    Quote(String, &'a str),
    /// A link, with the words of its button.
    Link(&'static str, &'a str),
}

fn subject_line(kind: MailKind, vars: &Vars<'_>) -> String {
    let Vars {
        sender,
        recipient,
        subject,
        ..
    } = vars;
    let blank = subject.trim().is_empty();
    match kind {
        MailKind::TextFailed if blank => "A phone message could not be delivered".into(),
        MailKind::TextFailed => format!("Phone message not delivered: {subject}"),
        MailKind::NoMatch if blank => "A conditional signer was skipped".into(),
        MailKind::NoMatch => format!("Signer skipped: {subject}"),
        MailKind::NotSent if blank => "Your documents were not sent".into(),
        MailKind::NotSent => format!("Not sent: {subject}"),
        MailKind::Completed if blank => "Documents completed".into(),
        MailKind::Completed => format!("Completed: {subject}"),
        MailKind::Reminder if blank => format!("Reminder from {sender}"),
        MailKind::Reminder => format!("Reminder: {subject}"),
        MailKind::Warning if blank => format!("Documents from {sender} expire soon"),
        MailKind::Warning => format!("Expiring soon: {subject}"),
        MailKind::Invitation if blank => format!("Documents from {sender}"),
        MailKind::Invitation => (*subject).to_owned(),
        MailKind::Declined if blank => format!("{recipient} declined to sign"),
        MailKind::Voided if blank => format!("Cancelled by {sender}"),
        MailKind::Declined => format!("{recipient} declined to sign: {subject}"),
        MailKind::Voided => format!("Cancelled by {sender}: {subject}"),
    }
}

fn blocks<'a>(
    kind: MailKind,
    to_name: &str,
    vars: &Vars<'a>,
    expires: Option<&str>,
) -> Vec<Block<'a>> {
    use Block::{Link, Paragraph, Quote};
    let Vars {
        account,
        sender,
        recipient,
        subject,
        ..
    } = vars;
    let quote = |title: String, words: Option<&'a str>| {
        let words = words.filter(|words| !words.trim().is_empty());
        words.map(|words| Quote(title, words))
    };
    let greeting = |name: &str| {
        let name = name.trim();
        let space = if name.is_empty() { "" } else { " " };
        Paragraph(format!("Hello{space}{name},"))
    };
    let what = if subject.trim().is_empty() {
        "a set of documents".to_owned()
    } else {
        format!("“{subject}”")
    };
    let mut out = Vec::new();
    match kind {
        MailKind::TextFailed => {
            out.push(greeting(to_name));
            out.push(Paragraph(format!("A text or WhatsApp message about {what} could not be delivered. Check the recipient’s number and the envelope history.")));
        }
        MailKind::NoMatch => {
            out.push(greeting(to_name));
            out.push(Paragraph(format!(
                "None of the conditions you set for a signer of {what} was met, so nobody was \
                 asked to sign in that place. Everyone else goes on as planned. If that isn’t \
                 what you want, void the envelope before it is completed."
            )));
        }
        MailKind::NotSent => {
            out.push(greeting(to_name));
            out.push(Paragraph(format!(
                "You had planned to send {what}. When the time came, your user could no longer \
                 send for {account}, so nobody received it. It is a draft again."
            )));
        }
        MailKind::Completed => {
            out.push(greeting(to_name));
            out.push(Paragraph(format!("Everyone has finished with {what}.")));
            if let Some(link) = vars.link {
                out.push(Link("Download the completed documents", link));
            }
        }
        MailKind::Reminder | MailKind::Warning => {
            out.push(greeting(to_name));
            out.push(Paragraph(match vars.guest {
                Some(guest) => format!(
                    "{sender} ({account}) has asked you to be there when {guest} signs {what}."
                ),
                None => format!("{sender} ({account}) sent you {what}."),
            }));
            if kind == MailKind::Warning
                && let Some(date) = expires
            {
                out.push(Paragraph(format!(
                    "Please finish before the envelope expires on {date} UTC."
                )));
            } else if let Some(guest) = vars.guest {
                out.push(Paragraph(format!("{guest} hasn’t signed yet.")));
            } else {
                out.push(Paragraph("You still have a step to complete.".into()));
            }
            if let Some(link) = vars.link {
                out.push(Link("Open the documents", link));
                out.push(Paragraph(
                    "This link is for you alone. Please don’t share it.".into(),
                ));
            }
        }
        MailKind::Invitation if let Some(guest) = vars.guest => {
            out.push(greeting(to_name));
            out.push(Paragraph(format!(
                "{sender} ({account}) has asked you to be there when {guest} signs {what} on \
                 your device."
            )));
            if let Some(date) = expires {
                out.push(Paragraph(format!(
                    "Please finish before the envelope expires on {date} UTC."
                )));
            }
            out.extend(quote(format!("Message from {sender}:"), Some(vars.body)));
            if let Some(link) = vars.link {
                out.push(Paragraph(format!(
                    "Follow this link when {guest} is with you. It tells you when to hand over \
                     the device:"
                )));
                out.push(Link("Start the signing", link));
                out.push(Paragraph(
                    "The link is meant for you alone. Please don't pass this mail on, not to \
                     your guest either."
                        .to_owned(),
                ));
            }
        }
        MailKind::Invitation => {
            out.push(greeting(recipient));
            out.push(Paragraph(format!(
                "{sender} ({account}) has sent you {what} and is waiting for you to go \
                 through it."
            )));
            if let Some(date) = expires {
                out.push(Paragraph(format!(
                    "Please finish before the envelope expires on {date} UTC."
                )));
            }
            out.extend(quote(format!("Message from {sender}:"), Some(vars.body)));
            if let Some(link) = vars.link {
                out.push(Paragraph(
                    "Follow this link to read the documents and do your part:".to_owned(),
                ));
                out.push(Link("Open the documents", link));
                out.push(Paragraph(
                    "The link is meant for you alone. Whoever has it can act in your name, so \
                     please don't pass this mail on."
                        .to_owned(),
                ));
            }
            out.push(Paragraph(
                "Were you not expecting this? Ask the sender in another way before you open \
                 anything."
                    .to_owned(),
            ));
        }
        MailKind::Declined => {
            out.push(greeting(to_name));
            out.push(Paragraph(format!(
                "{recipient} declined to sign {what}, sent by {sender} ({account})."
            )));
            out.extend(quote(format!("Reason given by {recipient}:"), vars.reason));
            out.push(Paragraph(format!(
                "That ends it for everyone: nobody can sign these documents any more. To try \
                 again, {sender} has to send them anew."
            )));
        }
        MailKind::Voided => {
            out.push(greeting(vars.guest.map_or(recipient, |_| to_name)));
            out.push(Paragraph(format!(
                "{sender} ({account}) has cancelled {what}."
            )));
            out.push(Paragraph(
                "You don't need to do anything. Links from earlier mails about it no longer \
                 work."
                    .to_owned(),
            ));
        }
    }
    out
}

fn text(blocks: &[Block<'_>]) -> String {
    let blocks = blocks.iter().map(|block| match block {
        Block::Paragraph(words) => words.clone(),
        Block::Quote(title, words) => format!("{title}\n{words}"),
        Block::Link(_, link) => (*link).to_owned(),
    });
    blocks.collect::<Vec<_>>().join("\n\n") + "\n"
}

fn html(blocks: &[Block<'_>], look: Option<&Look>) -> String {
    let mut out = String::from(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"></head>\n\
         <body style=\"font-family: sans-serif; font-size: 16px; line-height: 1.5; \
         color: #1a1a1a; max-width: 36em\">\n",
    );
    let (bg, fg) = if let Some(l) = look {
        let logo = if l.logo {
            r#"<img src="cid:logo" alt="" style="max-width:100%; max-height:4em"> "#
        } else {
            ""
        };
        out += &format!(
            "<div style=\"padding: 1em; background: {}; color: {}\">{logo}{}</div>\n",
            l.header.background,
            l.header.text,
            escape(&l.company)
        );
        (l.button.background.as_str(), l.button.text.as_str())
    } else {
        ("#1a4f8b", "#ffffff")
    };
    for block in blocks {
        out += &match block {
            Block::Paragraph(words) => format!("<p>{}</p>\n", escape(words)),
            Block::Quote(title, words) => format!(
                "<p>{}</p>\n<blockquote style=\"white-space: pre-wrap; margin: 0 0 1em; \
                 padding-left: 1em; border-left: 3px solid #767676\">{}</blockquote>\n",
                escape(title),
                escape(words)
            ),
            // The address too, for those who want to see it or copy it.
            Block::Link(words, link) => {
                let link = escape(link);
                format!(
                    "<p><a href=\"{link}\" style=\"display: inline-block; padding: 0.6em 1.2em; \
                     background: {bg}; color: {fg}\">{words}</a></p>\n\
                     <p style=\"word-break: break-all\">{link}</p>\n"
                )
            }
        };
    }
    out + "</body>\n</html>\n"
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            '\'' => out += "&#39;",
            c => out.push(c),
        }
    }
    out
}

/// A space for each character that would end a line.
fn one_line(text: &str) -> String {
    text.replace(breaks_line, " ")
}

pub fn activation(to: &str, name: &str, account: &str, link: &str, message_id: String) -> Message {
    let blocks=[
Block::Paragraph(format!("You have been invited to join {} on signxline.",one_line(account))),
Block::Paragraph("Open this link within seven days. If you were given an access code, have it ready. If you did not expect this invitation, ignore this email.".into()),
Block::Link("Review invitation",link),
];
    Message {
        to: one_line(to),
        to_name: one_line(name),
        subject: "Your invitation to signxline".into(),
        text: text(&blocks),
        html: html(&blocks, None),
        logo: None,
        message_id,
    }
}

pub fn authorization(to: &str, name: &str, principal: &str, message_id: String) -> Message {
    let blocks = [Block::Paragraph(format!(
        "{} has granted you access to act on their behalf in signxline.",
        one_line(principal)
    ))];
    Message {
        to: one_line(to),
        to_name: one_line(name),
        subject: "New shared access in signxline".into(),
        text: text(&blocks),
        html: html(&blocks, None),
        logo: None,
        message_id,
    }
}

pub fn signup(to: &str, link: &str, known: bool, message_id: String) -> Message {
    let (subject, body, label) = if known {
        (
            "Sign in to signxline",
            "You already have a user with this email address.",
            "Sign in",
        )
    } else {
        (
            "Create your signxline account",
            "Open this link within one day to finish creating your account.",
            "Create account",
        )
    };
    let blocks = [
        Block::Paragraph(body.into()),
        Block::Link(label, link),
        Block::Paragraph("If you did not ask for this email, ignore it.".into()),
    ];
    Message {
        to: one_line(to),
        to_name: String::new(),
        subject: subject.into(),
        text: text(&blocks),
        html: html(&blocks, None),
        logo: None,
        message_id,
    }
}
