//! Placeholder wording for maintainer review before 1.0.
use crate::{Facts, Identification, Signature, recorded};
use signxline_fonts::Fonts;
pub const TITLE: &str = "Certificate of completion";
pub const WARNING: &str = "Not completed";
pub fn running(page: usize) -> String {
    format!("signxline    /    Page {page}")
}
pub enum Block<'a> {
    Heading(String),
    Row(&'static str, String),
    Image(&'a Signature, String),
    Note(&'static str),
}
pub(crate) fn hash(bytes: &[u8; 32]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(64);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}
pub fn content<'a>(a: &'a Facts, fonts: &Fonts) -> Vec<Block<'a>> {
    use Block::*;
    let mut v = vec![
        Heading("Envelope".into()),
        Row("Reference", a.envelope_id.clone()),
        Row("Subject", a.subject.clone()),
        Row("Sender", a.sender.clone()),
        Row("Account", a.account.clone()),
        Row("Status", a.status.clone()),
    ];
    for t in &a.times {
        v.push(Row("Event", t.clone()));
    }
    v.push(Row("Audit SHA-256", hash(&a.audit_hash)));
    if a.completed {
        v.push(Note("The seal confirms that this server made the file for the account shown above and that the file has stayed intact. It is not a personal signature by anyone listed here."));
    }
    for (i, d) in a.documents.iter().enumerate() {
        v.extend([
            Heading(format!("Document {}", i + 1)),
            Row("File", d.name.clone()),
            Row("Pages", d.pages.to_string()),
            Row("Original SHA-256", hash(&d.original)),
            Row(
                "Sealed SHA-256",
                d.sealed
                    .as_ref()
                    .map(hash)
                    .unwrap_or_else(|| "Unsealed".into()),
            ),
            Row("Embedded files omitted", d.omitted.to_string()),
        ]);
    }
    for (i, r) in a.recipients.iter().enumerate() {
        v.extend([
            Heading(format!("Recipient {}", i + 1)),
            Row(
                "Name",
                match &r.group {
                    Some(g) => format!("{} for {g}", r.name),
                    None => r.name.clone(),
                },
            ),
            Row(
                "Email",
                if r.email.is_empty() {
                    "Not given".into()
                } else {
                    r.email.clone()
                },
            ),
            Row("Role", r.role.clone()),
        ]);
        if let Some(h) = &r.host {
            v.push(Row("Host", format!("{} <{}>", h.name, h.email)));
            for (label, at) in [
                ("Device handed over", &h.handed_over),
                ("Guest confirmed name", &h.confirmed),
            ] {
                if let Some(at) = at {
                    v.push(Row(label, at.clone()));
                }
            }
        }
        for id in &r.identification {
            v.push(Row(
                "Identification",
                match id {
                    Identification::TextLink { email, whatsapp } => {
                        v.push(Row(
                            "Invitation",
                            match (email, whatsapp) {
                                (true, true) => "Email and WhatsApp",
                                (true, false) => "Email and text",
                                (false, true) => "WhatsApp",
                                (false, false) => "Text",
                            }
                            .into(),
                        ));
                        continue;
                    }
                    Identification::Phone { way, number, at } => {
                        format!("Code by {way} to {number} verified at {at}")
                    }
                    Identification::EmailLink => "Email link".into(),
                    Identification::InPerson => "In person, named by the host".into(),
                    Identification::AccessCode => "Access code".into(),
                    Identification::Application(s) => {
                        format!("Sender application reported {}", recorded(s, fonts))
                    }
                },
            ));
        }
        let browser = Some(recorded(&r.browser, fonts));
        // As the other times look, and nothing of it lost: 2026-09-02 12:01:02.123 UTC.
        let accepted = r.disclosure.time.as_ref().map(|t| {
            t.strip_suffix('Z')
                .map_or_else(|| t.clone(), |t| t.replacen('T', " ", 1) + " UTC")
        });
        for (label, value) in [
            ("Opened from IP", &r.delivery_ip),
            (
                if r.declined {
                    "Declined from IP"
                } else {
                    "Signed from IP"
                },
                &r.signing_ip,
            ),
            ("Browser", &browser),
            ("Disclosure accepted", &accepted),
            ("Disclosure language", &r.disclosure.language),
            ("Disclosure IP", &r.disclosure.ip),
            ("Disclosure SHA-256", &r.disclosure.hash),
            ("Disclosure, other", &r.disclosure.other),
        ] {
            if let Some(value) = value.as_ref().filter(|s| !s.is_empty()) {
                v.push(Row(label, value.clone()));
            }
        }
        for t in &r.times {
            v.push(Row("Event", t.clone()));
        }
        if let Some(s) = &r.signature {
            v.push(Image(s, format!("Signature of {}", r.name)));
        }
    }
    v
}
pub const SIGNATURE: &str = "Signature";
