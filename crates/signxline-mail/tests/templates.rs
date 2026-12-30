//! The texts of the mails, and what the `log` driver writes of them.

mod common;

use std::path::Path;

use common::Eml;
use signxline_core::email::email_is_valid;
use signxline_core::mail::MailKind;
use signxline_mail::{Driver, EmailConfig, LogMailer, MailError, Mailer, Message, Vars, render};

const KINDS: [MailKind; 6] = [
    MailKind::Invitation,
    MailKind::Declined,
    MailKind::Voided,
    MailKind::NotSent,
    MailKind::NoMatch,
    MailKind::TextFailed,
];
const LINK: &str = "https://sign.example.test/s/dG9rZW4";

fn vars() -> Vars<'static> {
    Vars {
        account: "Hill Farm",
        sender: "Ana Reyes",
        recipient: "Ben Okoro",
        subject: "Lease 2027",
        body: "Please sign by Friday.",
        link: Some(LINK),
        reason: Some("The rent is wrong."),
        guest: None,
    }
}

fn message(kind: MailKind, vars: &Vars<'_>) -> Message {
    let id = "4f9c@example.test".to_owned();
    render(kind, ("ben@example.test", vars.recipient), vars, id)
}

fn log(dir: &Path) -> EmailConfig {
    EmailConfig {
        dir: dir.to_owned(),
        ..EmailConfig::dev()
    }
}

fn files(dir: &Path) -> Vec<std::path::PathBuf> {
    let entries = std::fs::read_dir(dir).unwrap();
    entries.map(|e| e.unwrap().path()).collect()
}

/// The mail as the `log` driver writes it.
async fn written(message: &Message) -> Eml {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().join("mail");
    let mailer = LogMailer::new(&log(&dir)).unwrap();
    mailer.send(message).await.unwrap();
    let files = files(&dir);
    assert_eq!(files.len(), 1, "{files:?}");
    Eml::parse(&std::fs::read_to_string(&files[0]).unwrap())
}

#[test]
fn html_is_escaped() {
    const RAW: &str = "<b>\"&'";
    const ESCAPED: &str = "&lt;b&gt;&quot;&amp;&#39;";
    // A value of its own for each variable, so that none can hide another.
    let raw = |name: &str| format!("{name}{RAW}");
    let [account, sender, recipient, subject, body, link, reason] = [
        "account",
        "sender",
        "recipient",
        "subject",
        "body",
        "link",
        "reason",
    ]
    .map(raw);
    let vars = Vars {
        account: &account,
        sender: &sender,
        recipient: &recipient,
        subject: &subject,
        body: &body,
        link: Some(&link),
        reason: Some(&reason),
        guest: None,
    };
    let common = ["account", "sender", "recipient", "subject"];
    for (kind, own) in [
        (MailKind::Invitation, &["body", "link"][..]),
        (MailKind::Declined, &["reason"]),
        (MailKind::Voided, &[]),
    ] {
        let m = message(kind, &vars);
        assert!(!m.html.contains(RAW), "{kind:?}: {}", m.html);
        assert!(!m.html.contains("<b>"), "{kind:?}: {}", m.html);
        assert!(!m.text.contains("&lt;"), "{kind:?}: {}", m.text);
        for name in common.iter().chain(own) {
            let (raw, escaped) = (format!("{name}{RAW}"), format!("{name}{ESCAPED}"));
            assert!(m.html.contains(&escaped), "{kind:?} {name}: {}", m.html);
            assert!(m.text.contains(&raw), "{kind:?} {name}: {}", m.text);
        }
    }
}

#[tokio::test]
async fn no_header_injection() {
    let bad = "A\r\nBcc: x@example.test";
    let vars = Vars {
        subject: bad,
        recipient: bad,
        sender: bad,
        ..vars()
    };
    for kind in KINDS {
        let eml = written(&message(kind, &vars)).await;
        assert!(!eml.has("bcc"), "{kind:?}: {:?}", eml.headers);
        assert!(eml.header("subject").contains("A  Bcc: x@example.test"));
        assert!(eml.header("to").ends_with("<ben@example.test>"));
        eml.header("from");
        eml.header("message-id");
    }

    // A message made without `render` is refused.
    let good = message(MailKind::Invitation, &self::vars());
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().join("mail");
    let mailer = LogMailer::new(&log(&dir)).unwrap();
    for field in ["to", "to_name", "subject", "message_id"] {
        for line_end in ["\r\n", "\n", "\r"] {
            let mut m = good.clone();
            let value = match field {
                "to" => &mut m.to,
                "to_name" => &mut m.to_name,
                "subject" => &mut m.subject,
                _ => &mut m.message_id,
            };
            value.push_str(&format!("{line_end}Bcc: x@example.test"));
            let refused = mailer.send(&m).await;
            assert!(
                matches!(refused, Err(MailError::Permanent(_))),
                "{field}: {refused:?}"
            );
        }
    }
    assert!(files(&dir).is_empty());
}

#[tokio::test]
async fn names_outside_ascii() {
    for name in ["Nguyễn Văn A", "李小龙", "Zoë \"Z\" O'Neil, Jr."] {
        let vars = Vars {
            recipient: name,
            subject: name,
            ..vars()
        };
        let eml = written(&message(MailKind::Invitation, &vars)).await;
        assert_eq!(eml.header("subject"), name);
        let to = eml.header("to");
        let shown = to.strip_suffix(" <ben@example.test>").expect("the address");
        let shown = match shown.strip_prefix('"') {
            Some(quoted) => quoted.strip_suffix('"').unwrap().replace('\\', ""),
            None => shown.replace('\\', ""),
        };
        assert_eq!(shown, name);
        for part in ["text/plain", "text/html"] {
            let expected = match part {
                "text/plain" => name.to_owned(),
                _ => name.replace('"', "&quot;").replace('\'', "&#39;"),
            };
            assert!(eml.part(part).contains(&expected), "{part} {name}");
        }
    }
}

#[test]
fn reason_only_for_the_sender() {
    let with = message(MailKind::Declined, &vars());
    let without = message(
        MailKind::Declined,
        &Vars {
            reason: None,
            guest: None,
            ..vars()
        },
    );
    for (with, without) in [(with.text, without.text), (with.html, without.html)] {
        assert!(with.contains("Reason") && with.contains("The rent is wrong."));
        assert!(!without.contains("Reason"), "{without}");
        assert!(without.contains("Ben Okoro"), "{without}");
    }
    // Only a decline has one.
    for kind in [MailKind::Invitation, MailKind::Voided] {
        let m = message(kind, &vars());
        assert!(
            !(m.text + &m.html).contains("The rent is wrong."),
            "{kind:?}"
        );
    }
}

#[test]
fn each_kind_says_what_it_is_about() {
    let m = message(MailKind::Invitation, &vars());
    assert_eq!(m.subject, "Lease 2027");
    for part in [&m.text, &m.html] {
        for expected in ["Hill Farm", "Ana Reyes", "Please sign by Friday.", LINK] {
            assert!(part.contains(expected), "{expected}: {part}");
        }
    }
    assert!(m.html.contains(&format!("href=\"{LINK}\"")), "{}", m.html);

    for kind in [MailKind::Declined, MailKind::Voided] {
        let m = message(kind, &vars());
        assert!(m.subject.contains("Lease 2027") && m.subject != "Lease 2027");
        for part in [&m.text, &m.html] {
            // Nothing is left to open or to sign.
            assert!(
                !part.contains(LINK) && !part.contains("by Friday"),
                "{part}"
            );
        }
    }

    // A mail without a subject looks like junk.
    let blank = Vars {
        subject: " ",
        body: "",
        ..vars()
    };
    let m = message(MailKind::Invitation, &blank);
    assert!(m.subject.contains("Ana Reyes"), "{}", m.subject);
    for kind in KINDS {
        for subject in ["", " ", "\r\n"] {
            let m = message(kind, &Vars { subject, ..blank });
            assert!(!m.subject.trim_end().ends_with(':'), "{:?}", m.subject);
            for part in [&m.text, &m.html] {
                assert!(!part.contains('“') && !part.contains('”'), "{part}");
            }
        }
    }
    assert!(!m.text.contains("Message from"), "{}", m.text);
    let to = ("ben@example.test", "");
    let m = render(MailKind::Declined, to, &vars(), String::new());
    assert!(m.text.starts_with("Hello,\n"), "{}", m.text);
}

#[tokio::test]
async fn a_mail_has_its_id_and_both_texts() {
    let dir = tempfile::tempdir().unwrap();
    let mailer = LogMailer::new(&log(&dir.path().join("mail"))).unwrap();
    let mail = uuid::Uuid::new_v4();
    let id = mailer.message_id(mail);
    assert_eq!(id, format!("{mail}@localhost"));

    let body = "First line\nSecond line, which is so long that it can't stay on one line of a mail as it is sent.";
    let v = Vars { body, ..vars() };
    let m = render(
        MailKind::Invitation,
        ("ben@example.test", ""),
        &v,
        id.clone(),
    );
    let eml = written(&m).await;
    assert_eq!(eml.header("message-id"), format!("<{id}>"));
    assert_eq!(eml.header("to"), "ben@example.test");
    assert!(eml.has("date"));
    assert_eq!(eml.part("text/plain").trim_end(), m.text.trim_end());
    assert_eq!(eml.part("text/html").trim_end(), m.html.trim_end());
    assert!(m.text.contains(body));
}

#[test]
fn debug_shows_nothing_of_a_mail() {
    let m = message(MailKind::Invitation, &vars());
    let shown = format!("{m:?}");
    assert!(shown.contains("4f9c@example.test"), "{shown}");
    for secret in ["ben@", "Ben", "Lease", "Friday", "dG9rZW4"] {
        assert!(!shown.contains(secret), "{shown}");
    }
}

#[tokio::test]
async fn an_unusable_address_is_permanent() {
    let dir = tempfile::tempdir().unwrap();
    let mailer = LogMailer::new(&log(&dir.path().join("mail"))).unwrap();
    let mut m = message(MailKind::Invitation, &vars());
    m.to = "marker".to_owned();
    let error = mailer.send(&m).await.unwrap_err();
    assert!(matches!(error, MailError::Permanent(_)), "{error:?}");
    assert!(!error.to_string().contains("marker"), "{error}");
}

#[cfg(unix)]
#[tokio::test]
async fn only_the_owner_can_read_the_files() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;

    let base = tempfile::tempdir().unwrap();
    let dir = base.path().join("made/mail");
    let mailer = LogMailer::new(&log(&dir)).unwrap();
    // A name in the mail that would leave the folder, and the same mail twice.
    let mut m = message(MailKind::Invitation, &vars());
    m.message_id = "../../escaped@example.test".to_owned();
    m.subject = "../../escaped".to_owned();
    mailer.send(&m).await.unwrap();
    mailer.send(&m).await.unwrap();
    assert_eq!(mode(&dir), 0o700);
    let found = files(&dir);
    assert_eq!(found.len(), 2, "{found:?}");
    for file in &found {
        assert_eq!(mode(file), 0o600);
        assert_eq!(file.extension().unwrap(), "eml");
        assert!(!file.to_str().unwrap().contains("escaped"), "{file:?}");
    }

    // A folder others can open is refused, at the start and later, and stays
    // as it is.
    for open in [0o755, 0o710, 0o701] {
        std::fs::set_permissions(&dir, PermissionsExt::from_mode(open)).unwrap();
        assert!(LogMailer::new(&log(&dir)).is_err(), "{open:o}");
        assert!(mailer.send(&m).await.is_err(), "{open:o}");
        assert_eq!(mode(&dir), open);
    }
    assert_eq!(files(&dir).len(), 2);

    // The folder comes back if someone clears it away.
    std::fs::remove_dir_all(&dir).unwrap();
    mailer.send(&m).await.unwrap();
    assert_eq!((mode(&dir), files(&dir).len()), (0o700, 1));
}

#[test]
fn settings_are_checked() {
    let smtp = EmailConfig {
        driver: Driver::Smtp,
        from: Some("signxline <sign@example.test>".to_owned()),
        host: Some("mail.example.test".to_owned()),
        ..EmailConfig::dev()
    };
    smtp.check().unwrap();
    EmailConfig::dev().check().unwrap();
    let id = signxline_mail::mailer(&smtp)
        .unwrap()
        .message_id(uuid::Uuid::nil());
    assert_eq!(id, format!("{}@example.test", uuid::Uuid::nil()));

    let with = |change: fn(&mut EmailConfig)| {
        let mut c = smtp.clone();
        change(&mut c);
        c
    };
    use signxline_mail::Tls;
    let secret = || Some(signxline_core::Secret("marker".to_owned()));
    for host in ["127.0.0.1", "127.8.0.1", "::1", "[::1]"] {
        let mut c = with(|c| c.tls = Tls::None);
        c.host = Some(host.to_owned());
        c.check().unwrap();
    }
    for host in [
        "mail.example.test",
        "10.0.0.1",
        "0.0.0.0",
        "::",
        "localhost",
    ] {
        let mut c = with(|c| c.tls = Tls::None);
        c.host = Some(host.to_owned());
        let error = c.check().unwrap_err().to_string();
        assert!(error.contains("email.tls"), "{host}: {error}");
    }
    for host in [
        "",
        "marker x",
        "smtp://marker",
        "marker:25",
        "marker/",
        "a@marker",
    ] {
        let mut c = smtp.clone();
        c.host = Some(host.to_owned());
        let error = c.check().unwrap_err().to_string();
        assert!(error.contains("email.host"), "{host}: {error}");
        assert!(!error.contains("marker"), "{error}");
    }
    let mut lone_password = smtp.clone();
    lone_password.password = secret();
    for (key, bad) in [
        ("email.from", with(|c| c.from = None)),
        ("email.from", with(|c| c.from = Some("marker".to_owned()))),
        (
            "email.from",
            with(|c| c.from = Some("a@b.test\r\nmarker: x".to_owned())),
        ),
        (
            "email.from",
            with(|c| c.from = Some("märker@b.test".to_owned())),
        ),
        ("email.host", with(|c| c.host = None)),
        ("email.port", with(|c| c.port = Some(0))),
        ("email.user", with(|c| c.user = Some("marker".to_owned()))),
        ("email.user", lone_password),
    ] {
        let error = bad.check().unwrap_err().to_string();
        assert!(error.contains(key), "{key}: {error}");
        assert!(!error.contains("marker"), "{error}");
        assert!(signxline_mail::mailer(&bad).is_err());
    }
}

/// serde's own error for a number shows the number.
#[test]
fn a_password_of_digits_needs_quotes() {
    let read = |password: &str| {
        serde_json::from_str::<EmailConfig>(&format!(
            "{{\"driver\": \"log\", \"password\": {password}}}"
        ))
    };
    assert_eq!(read("\"0123\"").unwrap().password.unwrap().expose(), "0123");
    assert_eq!(read("null").unwrap().password, None);
    let error = read("8675309").unwrap_err().to_string();
    assert!(
        error.contains("quotes") && !error.contains("8675309"),
        "{error}"
    );
}

/// What an envelope takes as an address, a mail can go to: else it would fail
/// only once it is sent, for good.
#[tokio::test]
async fn every_valid_address_can_be_mailed() {
    let dir = tempfile::tempdir().unwrap();
    let mailer = LogMailer::new(&log(&dir.path().join("mail"))).unwrap();
    let long = |local: usize, label: usize| {
        let (local, label) = ("a".repeat(local), "b".repeat(label));
        format!("{local}@{label}.example.com")
    };
    // Each `ü` is `xn--tda` in the form that is sent.
    let wide = |labels: usize, end: &str| format!("a@{}{end}", "ü.".repeat(labels));
    // Whether core takes it, and whether the mailer does.
    for (address, valid, mailed) in [
        ("a@example.com", true, true),
        ("a.b+c@sub.example.com", true, true),
        ("o'neil_!#$%&*/=?^`{|}~-@example.com", true, true),
        ("zoë@example.com", true, true),
        ("a@bücher.example", true, true),
        ("a@xn--bcher-kva.example", true, true),
        ("a@my_host.example.com", true, true),
        (&long(64, 63), true, true),
        (&long(65, 63), false, false),
        (&long(64, 64), false, false),
        // 253 bytes in that form, 254 (which the mailer lets pass), and far more.
        (&wide(31, "comab"), true, true),
        (&wide(31, "comabc"), false, true),
        (&wide(60, "com"), false, false),
        (&wide(80, "com"), false, false),
        ("a..b@example.com", false, false),
        (".a@example.com", false, false),
        ("a.@example.com", false, false),
        ("a(b)@example.com", false, false),
        ("a,b@example.com", false, false),
        ("<a>@example.com", false, false),
        ("\"a b\"@example.com", false, true),
        ("a@-example.com", false, false),
        ("a@example-.com", false, false),
        ("a@exam(ple.com", false, false),
        ("a@bücher..example", false, false),
        ("a@bü<cher.example", false, false),
        ("a@\u{ff11}.2.3.4", false, false),
        ("a@\u{200d}.example", false, false),
        // The mailer is less strict here.
        ("\"a\"@example.com", false, true),
        ("a@localhost", false, true),
        ("a@[127.0.0.1]", false, true),
    ] {
        assert_eq!(email_is_valid(address), valid, "{address}");
        let m = render(MailKind::Voided, (address, ""), &vars(), "1@x".to_owned());
        assert_eq!(mailer.send(&m).await.is_ok(), mailed, "{address}: mailer");
        assert!(mailed || !valid, "{address}");
    }
}

/// The host is greeted, and the guest is only spoken of.
#[test]
fn mails_to_the_host_of_a_guest() {
    let v = Vars {
        guest: Some("Gus Guest"),
        recipient: "Gus Guest",
        ..vars()
    };
    for kind in [
        MailKind::Invitation,
        MailKind::Reminder,
        MailKind::Warning,
        MailKind::Voided,
    ] {
        let m = render(kind, ("hedda@example.test", "Hedda Host"), &v, "1@x".into());
        assert!(m.text.starts_with("Hello Hedda Host,"), "{}", m.text);
        assert!(!m.text.contains("sent you"), "{}", m.text);
        if kind != MailKind::Voided {
            assert!(m.text.contains("Gus Guest signs"), "{}", m.text);
            assert!(m.text.contains(LINK));
        }
    }
}

#[test]
fn the_logo_travels_in_the_mail() {
    let look = signxline_core::look::Look::new("<Farm>", &Default::default(), true);
    let m = signxline_mail::render_branded(
        MailKind::Invitation,
        ("ben@example.test", "Ben"),
        &vars(),
        "id@example.test".into(),
        None,
        Some(&look),
        Some(signxline_mail::InlineImage {
            bytes: vec![255, 0, 255],
            content_type: "image/png".into(),
        }),
    );
    assert!(m.html.contains("&lt;Farm&gt;"));
    assert!(!m.html.contains("<Farm>"));
    assert!(m.html.contains("cid:logo"));
    assert!(m.text.contains("<Farm>"));
    let wire = String::from_utf8(
        m.to_email(&"from@example.test".parse().unwrap())
            .unwrap()
            .formatted(),
    )
    .unwrap();
    for part in [
        "multipart/related",
        "Content-ID: <logo>",
        "image/png",
        "/wD/",
    ] {
        assert!(wire.contains(part), "{part}");
    }
}

#[test]
fn a_mail_without_a_brand_is_unchanged() {
    let m = message(MailKind::Invitation, &vars());
    assert!(m.logo.is_none());
    assert_eq!(m.subject, "Lease 2027");
    assert_eq!(
        m.text,
        r#"Hello Ben Okoro,

Ana Reyes (Hill Farm) has sent you “Lease 2027” and is waiting for you to go through it.

Message from Ana Reyes:
Please sign by Friday.

Follow this link to read the documents and do your part:

https://sign.example.test/s/dG9rZW4

The link is meant for you alone. Whoever has it can act in your name, so please don't pass this mail on.

Were you not expecting this? Ask the sender in another way before you open anything.
"#
    );
    assert_eq!(
        m.html,
        r#"<!DOCTYPE html>
<html lang="en">
<head><meta charset="utf-8"></head>
<body style="font-family: sans-serif; font-size: 16px; line-height: 1.5; color: #1a1a1a; max-width: 36em">
<p>Hello Ben Okoro,</p>
<p>Ana Reyes (Hill Farm) has sent you “Lease 2027” and is waiting for you to go through it.</p>
<p>Message from Ana Reyes:</p>
<blockquote style="white-space: pre-wrap; margin: 0 0 1em; padding-left: 1em; border-left: 3px solid #767676">Please sign by Friday.</blockquote>
<p>Follow this link to read the documents and do your part:</p>
<p><a href="https://sign.example.test/s/dG9rZW4" style="display: inline-block; padding: 0.6em 1.2em; background: #1a4f8b; color: #ffffff">Open the documents</a></p>
<p style="word-break: break-all">https://sign.example.test/s/dG9rZW4</p>
<p>The link is meant for you alone. Whoever has it can act in your name, so please don&#39;t pass this mail on.</p>
<p>Were you not expecting this? Ask the sender in another way before you open anything.</p>
</body>
</html>
"#
    );
}
