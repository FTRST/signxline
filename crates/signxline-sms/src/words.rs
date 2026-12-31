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
