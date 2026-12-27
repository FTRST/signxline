mod common;
#[allow(dead_code)]
#[path = "common/visible.rs"]
mod visible;
#[path = "common/visible_seal.rs"]
mod visible_seal;
use common::rest::{apart, on_both_databases, on_postgres};
on_both_databases! {mail_parts,}
async fn mail_parts() {
    let (s, _) = visible::prepared().await;
    let mails = s.mails().await;
    assert_eq!(mails.len(), 1);
    let m = &mails[0];
    let token = common::token_in(m);
    for part in [&m.text, &m.html] {
        assert!(part.contains(&token));
        assert!(!part.contains("doc1.pdf") && !part.contains("doc2.pdf"));
    }
    check(m, &token);
    apart(async {
        let (s, _) = visible_seal::sealed().await;
        let mails = s.mails().await;
        let m = mails
            .iter()
            .find(|m| m.to.starts_with("signer1@") && m.text.contains("/signing/d/"))
            .unwrap();
        let link = m
            .text
            .split_once("/signing/d/")
            .unwrap()
            .1
            .split_whitespace()
            .next()
            .unwrap();
        check(m, link);
    })
    .await;
}

fn check(m: &signxline_mail::Message, token: &str) {
    use base64::Engine;
    let wire = String::from_utf8(
        m.to_email(&"sender@example.test".parse().unwrap())
            .unwrap()
            .formatted(),
    )
    .unwrap();
    let lower = wire.to_ascii_lowercase();
    assert!(
        !lower.contains("content-disposition:")
            && !lower.contains("filename")
            && !lower.contains("attachment")
    );
    let boundary = wire
        .split_once("boundary=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let parts: Vec<_> = wire.split(&format!("--{boundary}")).collect();
    assert_eq!(parts.len(), 4);
    for (part, mime) in parts[1..3].iter().zip(["text/plain", "text/html"]) {
        let (headers, body) = part.split_once("\r\n\r\n").unwrap();
        assert!(headers.contains(mime));
        let decoded = if headers.contains("quoted-printable") {
            quoted_printable::decode(body, quoted_printable::ParseMode::Robust).unwrap()
        } else if headers.contains("base64") {
            base64::engine::general_purpose::STANDARD
                .decode(body.lines().collect::<String>())
                .unwrap()
        } else {
            body.as_bytes().to_vec()
        };
        let text = String::from_utf8(decoded).unwrap();
        assert!(text.contains(token));
        assert!(!text.contains("doc1.pdf") && !text.contains("doc2.pdf"));
    }
}
