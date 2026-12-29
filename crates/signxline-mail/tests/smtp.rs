//! The SMTP driver against a server in this process.

mod common;
mod server;

use std::time::Duration;

use common::Eml;
use server::{HANG_UP, Script, Server};
use signxline_core::Secret;
use signxline_core::mail::MailKind;
use signxline_mail::{
    EmailConfig, MailError, Mailer, Message, SmtpMailer, SmtpOptions, Tls, Vars, render,
};
use tokio::net::TcpSocket;

const LINK: &str = "https://sign.example.test/s/dG9rZW4";

fn message() -> Message {
    let vars = Vars {
        account: "Hill Farm",
        sender: "Ana Reyes",
        recipient: "Ben Okoro",
        subject: "Lease 2027",
        body: "Please sign by Friday.\n.\nA line with a dot alone doesn't end the mail.",
        link: Some(LINK),
        reason: None,
        guest: None,
    };
    let id = "4f9c@example.test".to_owned();
    render(MailKind::Invitation, ("ben@example.test", "Ben"), &vars, id)
}

/// Nothing of the mail, whatever the server says.
fn assert_says_nothing(error: &MailError) {
    let shown = format!("{error} {error:?}");
    for secret in ["ben@", "Ben", "Lease", "Friday", "dG9rZW4", "hunter2"] {
        assert!(!shown.contains(secret), "{shown}");
    }
}

#[tokio::test]
async fn sends_over_tls() {
    for tls in [Tls::StartTls, Tls::Implicit] {
        let server = Server::start(Script::new(tls)).await;
        let config = EmailConfig {
            user: Some("app".to_owned()),
            password: Some(Secret("hunter2".to_owned())),
            ..server.config(tls)
        };
        let mailer = SmtpMailer::new(&config, server.options()).unwrap();
        let message = message();
        mailer.send(&message).await.unwrap();

        let seen = server.seen();
        let plain: Vec<_> = seen.lines.iter().filter(|(tls, _)| !tls).collect();
        match tls {
            // Before TLS, only the two commands that lead to it.
            Tls::StartTls => {
                assert_eq!(plain.len(), 2, "{plain:?}");
                assert_eq!(plain[0].1, "EHLO example.test");
                assert_eq!(plain[1].1, "STARTTLS");
            }
            _ => assert!(plain.is_empty(), "{plain:?}"),
        }
        assert!(server.got("AUTH PLAIN "));
        assert!(server.got("MAIL FROM:<sign@example.test>"));
        assert!(server.got("RCPT TO:<ben@example.test>"));
        assert_eq!(seen.mails.len(), 1);
        let eml = Eml::parse(&seen.mails[0]);
        assert_eq!(eml.header("message-id"), "<4f9c@example.test>");
        assert_eq!(eml.part("text/plain").trim_end(), message.text.trim_end());
    }
}

#[tokio::test]
async fn sends_plain_to_loopback() {
    let server = Server::start(Script::new(Tls::None)).await;
    server.mailer(Tls::None).send(&message()).await.unwrap();
    assert_eq!(server.seen().mails.len(), 1);
    // Without a user there is no sign-in.
    assert!(!server.got("AUTH"));
}

#[tokio::test]
async fn a_server_without_starttls_gets_nothing() {
    let script = Script {
        offers_starttls: false,
        ..Script::new(Tls::StartTls)
    };
    for script in [
        script,
        Script::new(Tls::StartTls).reply("STARTTLS", "454 not now"),
        Script::new(Tls::StartTls).reply("STARTTLS", "502 no"),
    ] {
        let server = Server::start(script).await;
        let config = EmailConfig {
            user: Some("app".to_owned()),
            password: Some(Secret("hunter2".to_owned())),
            ..server.config(Tls::StartTls)
        };
        let mailer = SmtpMailer::new(&config, server.options()).unwrap();
        let error = mailer.send(&message()).await.unwrap_err();
        assert!(matches!(error, MailError::Retry(_)), "{error:?}");
        assert!(!server.got("MAIL") && !server.got("AUTH"));
    }
}

#[tokio::test]
async fn the_certificate_is_checked() {
    for tls in [Tls::StartTls, Tls::Implicit] {
        // For another name.
        let script = Script {
            name: "other.example.test",
            ..Script::new(tls)
        };
        let server = Server::start(script).await;
        let error = server.mailer(tls).send(&message()).await.unwrap_err();
        assert!(matches!(error, MailError::Retry(_)), "{error:?}");
        assert!(!server.got("MAIL"));

        // From an authority that isn't trusted.
        let server = Server::start(Script::new(tls)).await;
        let mailer = SmtpMailer::new(&server.config(tls), SmtpOptions::default()).unwrap();
        let error = mailer.send(&message()).await.unwrap_err();
        assert!(matches!(error, MailError::Retry(_)), "{error:?}");
        // Whoever runs the server can see what to do.
        assert!(error.to_string().contains("UnknownIssuer"), "{error}");
        assert!(!server.got("MAIL"));
    }
}

#[tokio::test]
async fn replies_decide_about_a_retry() {
    const ECHO_4: &str = "451 ben@example.test Lease https://sign.example.test/s/dG9rZW4";
    const ECHO_5: &str = "550 5.1.1 <ben@example.test>: Ben unknown, Lease, hunter2";
    for (command, reply, permanent) in [
        ("greeting", ECHO_4, false),
        // About the server or the settings, not about this mail.
        ("greeting", ECHO_5, false),
        ("EHLO", ECHO_5, false),
        ("AUTH", ECHO_5, false),
        ("MAIL", ECHO_4, false),
        ("MAIL", ECHO_5, false),
        ("RCPT", ECHO_4, false),
        ("RCPT", ECHO_5, true),
        ("DATA", ECHO_4, false),
        ("DATA", ECHO_5, true),
        (".", ECHO_4, false),
        (".", ECHO_5, true),
        // About the settings after all: many servers hold a refusal of the
        // client or the sender back until here.
        (
            "RCPT",
            "554 5.7.1 <ben@example.test>: Relay access denied",
            false,
        ),
        (
            "RCPT",
            "553 5.7.1 <ben@example.test>: not owned by user",
            false,
        ),
        ("RCPT", "530 Ben, sign in first", false),
        ("RCPT", "535 Ben, sign in first", false),
        ("DATA", "530 5.7.0 Ben, sign in first", false),
        (
            ".",
            "550-5.7.26 Lease isn't\r\n550 5.7.26 authenticated",
            false,
        ),
        (".", "554 5.7.1", false),
        // Without a code that says so, and with others, it is this mail.
        ("RCPT", "553 ben@example.test", true),
        ("RCPT", "553 5.1.3 ben@example.test", true),
        ("RCPT", "550 ben@example.test 5.7.1", true),
        ("RCPT", "550 5.7.1.8 ben@example.test", true),
        ("RCPT", "550 5.70.1 ben@example.test", true),
        (".", "552 5.3.4 Lease is too big", true),
        // Answers that don't fit the command.
        ("RCPT", "354 ben@example.test", false),
        ("DATA", "250 ben@example.test", false),
        (".", "354 ben@example.test", false),
        ("RCPT", "ben@example.test", false),
    ] {
        let server = Server::start(Script::new(Tls::None).reply(command, reply)).await;
        let config = EmailConfig {
            user: Some("app".to_owned()),
            password: Some(Secret("hunter2".to_owned())),
            ..server.config(Tls::None)
        };
        let mailer = SmtpMailer::new(&config, server.options()).unwrap();
        let error = mailer.send(&message()).await.unwrap_err();
        assert_eq!(
            matches!(error, MailError::Permanent(_)),
            permanent,
            "{command} {reply}: {error:?}"
        );
        // A refusal is a definite no, and so is anything before the content.
        let unknown = (command, reply) == (".", "354 ben@example.test");
        assert_eq!(
            matches!(error, MailError::Unknown(_)),
            unknown,
            "{command} {reply}: {error:?}"
        );
        if [ECHO_4, ECHO_5].contains(&reply) {
            assert!(
                error.to_string().contains(&reply[..3]),
                "{command}: {error}"
            );
        }
        assert_says_nothing(&error);
    }

    // The digits of the enhanced code help whoever has to put it right.
    let script = Script::new(Tls::None).reply("RCPT", "554 5.7.1 Relay access denied");
    let server = Server::start(script).await;
    let error = server.mailer(Tls::None).send(&message()).await.unwrap_err();
    assert!(error.to_string().ends_with("554 5.7.1"), "{error}");
}

#[tokio::test]
async fn a_failed_sign_in_says_why() {
    let ehlo = "250-test\r\n250 AUTH";
    for (ehlo, auth, no_mechanism) in [
        ("250 test", "235 ok", true),
        ("250-test\r\n250 AUTH CRAM-MD5", "235 ok", true),
        // PLAIN and LOGIN are there, but the server asks something else.
        (&format!("{ehlo} PLAIN"), "334 aGVsbG8=", false),
        (&format!("{ehlo} LOGIN"), "334 aGVsbG8=", false),
    ] {
        let ehlo: &'static str = ehlo.to_owned().leak();
        let script = Script::new(Tls::None).reply("EHLO", ehlo);
        let server = Server::start(script.reply("AUTH", auth)).await;
        let config = EmailConfig {
            user: Some("app".to_owned()),
            password: Some(Secret("hunter2".to_owned())),
            ..server.config(Tls::None)
        };
        let mailer = SmtpMailer::new(&config, server.options()).unwrap();
        let error = mailer.send(&message()).await.unwrap_err();
        assert!(matches!(error, MailError::Retry(_)), "{error:?}");
        let says_so = error.to_string().contains("neither PLAIN nor LOGIN");
        assert_eq!(says_so, no_mechanism, "{ehlo}: {error}");
        assert!(!server.got("MAIL"));
    }
}

/// Nobody knows then whether the server kept the mail, so it goes again.
#[tokio::test]
async fn a_connection_lost_after_the_content_leaves_it_open() {
    for (command, taken) in [("DATA", 0), (".", 1)] {
        let server = Server::start(Script::new(Tls::None).reply(command, HANG_UP)).await;
        let error = server.mailer(Tls::None).send(&message()).await.unwrap_err();
        let unknown = matches!(error, MailError::Unknown(_));
        assert_eq!(unknown, taken == 1, "{command}: {error:?}");
        assert!(!matches!(error, MailError::Permanent(_)));
        assert_eq!(server.seen().mails.len(), taken);
    }
}

#[tokio::test]
async fn a_silent_server_is_given_up() {
    for command in ["greeting", "EHLO", "AUTH", "MAIL", "RCPT", "DATA", "."] {
        let server = Server::start(Script::new(Tls::None).reply(command, "")).await;
        let config = EmailConfig {
            user: Some("app".to_owned()),
            password: Some(Secret("hunter2".to_owned())),
            ..server.config(Tls::None)
        };
        // Long enough for the steps before, on a busy machine.
        let limit = Duration::from_millis(500);
        let options = SmtpOptions {
            connect_timeout: limit,
            command_timeout: limit,
            content_timeout: limit,
            ..server.options()
        };
        let mailer = SmtpMailer::new(&config, options).unwrap();
        let sent = tokio::time::timeout(Duration::from_secs(20), mailer.send(&message())).await;
        let error = sent.expect("the mailer's own limit").unwrap_err();
        let as_wanted = match command {
            "." => matches!(error, MailError::Unknown(_)),
            _ => matches!(error, MailError::Retry(_)),
        };
        assert!(as_wanted, "{command}: {error:?}");
        assert!(
            error.to_string().contains("no answer"),
            "{command}: {error}"
        );
    }
}

/// The mail is with the server by then: an error would send it again.
#[tokio::test]
async fn the_goodbye_does_not_matter() {
    // The last one never answers.
    for reply in ["500 no", "421 gone", ""] {
        let server = Server::start(Script::new(Tls::None).reply("QUIT", reply)).await;
        let mailer = server.mailer(Tls::None);
        let message = message();
        let sent = tokio::time::timeout(Duration::from_secs(3), mailer.send(&message)).await;
        sent.expect("nobody waits for the answer").unwrap();
        // It is said all the same.
        for _ in 0..100 {
            if server.got("QUIT") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(server.got("QUIT"));
    }
}

/// A server that never answers `QUIT` can't make the goodbyes pile up.
#[tokio::test]
async fn goodbyes_have_a_limit() {
    let server = Server::start(Script::new(Tls::None).reply("QUIT", "")).await;
    let mailer = server.mailer(Tls::None);
    for _ in 0..12 {
        mailer.send(&message()).await.unwrap();
    }
    let goodbyes = || {
        let lines = server.seen().lines;
        lines.iter().filter(|(_, line)| line == "QUIT").count()
    };
    for _ in 0..100 {
        if goodbyes() >= 8 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Time for one too many to arrive.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(goodbyes(), 8);
    assert_eq!(server.seen().mails.len(), 12);
}

#[tokio::test]
async fn no_server_is_a_retry() {
    // Bound without listening: it refuses connections, and no other test gets its port.
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = socket.local_addr().unwrap().port();
    let server = Server::start(Script::new(Tls::None)).await;
    let config = EmailConfig {
        port: Some(port),
        ..server.config(Tls::None)
    };
    let mailer = SmtpMailer::new(&config, SmtpOptions::default()).unwrap();
    let error = mailer.send(&message()).await.unwrap_err();
    assert!(matches!(error, MailError::Retry(_)), "{error:?}");
    drop(socket);
}

#[tokio::test]
async fn an_address_the_server_cannot_take_is_permanent() {
    let server = Server::start(Script::new(Tls::None)).await;
    let mut message = message();
    message.to = "bén@example.test".to_owned();
    let error = server.mailer(Tls::None).send(&message).await.unwrap_err();
    assert!(matches!(error, MailError::Permanent(_)), "{error:?}");
    assert!(!server.got("MAIL"));
}

/// Every server takes a domain in its ASCII form.
#[tokio::test]
async fn a_domain_outside_ascii_is_converted() {
    let server = Server::start(Script::new(Tls::None)).await;
    let mut message = message();
    message.to = "ben@münchen.example".to_owned();
    server.mailer(Tls::None).send(&message).await.unwrap();
    assert!(server.got("RCPT TO:<ben@xn--mnchen-3ya.example>"));
    assert!(!server.got("MAIL FROM:<sign@example.test> SMTPUTF8"));
    let eml = Eml::parse(&server.seen().mails[0]);
    assert!(eml.header("to").contains("<ben@xn--mnchen-3ya.example>"));
}
