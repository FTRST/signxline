//! The guarded client against receivers on loopback (Plan 1.7 spec §7.5,
//! §7.7).

mod receiver;

use std::net::IpAddr;
use std::sync::Arc;

use axum::http::StatusCode;
use receiver::Receiver;
use signxline_connect::client::Lookup;
use signxline_connect::sign::signature;
use signxline_connect::{Attempt, Client, ConnectConfig};

fn private() -> ConnectConfig {
    ConnectConfig {
        allow_private_targets: true,
        timeout_secs: 1,
        ..ConnectConfig::default()
    }
}

/// Answers every name with `ips`.
fn answers(ips: &[&str]) -> Lookup {
    let ips: Vec<IpAddr> = ips.iter().map(|ip| ip.parse().unwrap()).collect();
    Arc::new(move |_| {
        let ips = ips.clone();
        Box::pin(async move { Ok(ips) })
    })
}

fn failed(status: Option<u16>, error: &str) -> Attempt {
    Attempt::Failed {
        status,
        error: error.to_owned(),
    }
}

#[tokio::test]
async fn a_message_arrives_signed_as_sent() {
    let r = Receiver::start(StatusCode::ACCEPTED).await;
    let client = Client::new(&private()).unwrap();
    let secrets = [b"first".to_vec(), b"second".to_vec()];
    let body = br#"{"a": 1}"#.to_vec();
    let sent = client
        .post(&r.url("/in?token=x"), body.clone(), &secrets)
        .await;
    assert_eq!(sent, Attempt::Delivered(202));
    let got = r.requests();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].uri, "/in?token=x");
    assert_eq!(got[0].body, body);
    let header = |name: &str| got[0].headers.get(name).map(|v| v.to_str().unwrap());
    assert_eq!(header("content-type"), Some("application/json"));
    for (n, secret) in [(1, "first"), (2, "second")] {
        let expected = signature(secret.as_bytes(), &body);
        let name = format!("x-docusign-signature-{n}");
        assert_eq!(header(&name), Some(expected.as_str()));
    }
    assert_eq!(header("x-docusign-signature-3"), None);
}

#[tokio::test]
async fn private_targets_get_no_request() {
    let r = Receiver::start(StatusCode::OK).await;
    let port = r.port();
    let guarded = ConnectConfig::default();
    let client = Client::with_lookup(&guarded, answers(&["127.0.0.1"])).unwrap();
    for url in [
        format!("https://127.0.0.1:{port}/"),
        format!("https://2130706433:{port}/"),
        format!("https://[::1]:{port}/"),
        format!("https://[::ffff:127.0.0.1]:{port}/"),
        // Saved while private targets were allowed.
        format!("http://hooks.example.test:{port}/"),
        // A name, which only the resolver can refuse.
        format!("https://hooks.example.test:{port}/"),
    ] {
        let sent = client.post(&url, vec![], &[]).await;
        assert_eq!(sent, Attempt::Refused, "{url}");
    }
    // One bad address among good ones is enough.
    for ips in [["93.184.215.14", "10.0.0.1"], ["10.0.0.1", "93.184.215.14"]] {
        let client = Client::with_lookup(&guarded, answers(&ips)).unwrap();
        let sent = client
            .post("https://hooks.example.test/", vec![], &[])
            .await;
        assert_eq!(sent, Attempt::Refused, "{ips:?}");
    }
    assert_eq!(r.connections(), 0);

    // The same name is reached once private targets are allowed.
    let client = Client::with_lookup(&private(), answers(&["127.0.0.1"])).unwrap();
    let url = format!("http://hooks.example.test:{port}/");
    assert_eq!(
        client.post(&url, vec![], &[]).await,
        Attempt::Delivered(200)
    );
}

#[tokio::test]
async fn a_redirect_is_a_failure_and_not_followed() {
    let target = Receiver::start(StatusCode::OK).await;
    for status in [StatusCode::FOUND, StatusCode::TEMPORARY_REDIRECT] {
        let r = Receiver::redirecting(status, &target.url("/")).await;
        let sent = Client::new(&private())
            .unwrap()
            .post(&r.url("/"), vec![], &[])
            .await;
        let code = status.as_u16();
        assert_eq!(sent, failed(Some(code), &format!("answered {code}")));
        assert_eq!(r.requests().len(), 1);
    }
    assert_eq!(target.connections(), 0);
}

#[tokio::test]
async fn failures_say_why_without_the_url() {
    let client = Client::new(&private()).unwrap();
    let r = Receiver::start(StatusCode::INTERNAL_SERVER_ERROR).await;
    let sent = client.post(&r.url("/?token=marker"), vec![], &[]).await;
    assert_eq!(sent, failed(Some(500), "answered 500"));

    // Accepts, and never answers.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/?token=marker", silent.local_addr().unwrap());
    assert_eq!(
        client.post(&url, vec![], &[]).await,
        failed(None, "timed out")
    );
    drop(silent);
    let sent = client.post(&url, vec![], &[]).await;
    assert_eq!(sent, failed(None, "could not connect"));

    let none: Lookup = Arc::new(|_| Box::pin(async { Err(std::io::Error::other("no such host")) }));
    let client = Client::with_lookup(&private(), none).unwrap();
    let sent = client
        .post("https://hooks.example.test/", vec![], &[])
        .await;
    assert_eq!(sent, failed(None, "could not connect"));
}

/// Senders can name any number of receivers, so no connection is kept.
#[tokio::test]
async fn no_connection_is_kept() {
    let r = Receiver::start(StatusCode::OK).await;
    let client = Client::new(&private()).unwrap();
    for n in 1..4 {
        let sent = client.post(&r.url("/"), vec![], &[]).await;
        assert_eq!(sent, Attempt::Delivered(200));
        assert_eq!(r.connections(), n);
    }
}

/// A certificate can name a URL where its issuer's is found. Fetching it
/// would be a request to an address the receiver chose, past the guard.
#[tokio::test]
async fn a_certificates_urls_are_not_fetched() {
    let named = Receiver::start(StatusCode::OK).await;
    // authorityInfoAccess: SEQUENCE { SEQUENCE { caIssuers, [6] url } }.
    let der = |tag: u8, content: &[u8]| -> Vec<u8> {
        let len = u8::try_from(content.len()).unwrap();
        assert!(len < 128);
        [&[tag, len], content].concat()
    };
    let ca_issuers = [0x2b, 6, 1, 5, 5, 7, 0x30, 2];
    let url = named.url("/issuer.cer");
    let access = [der(6, &ca_issuers), der(0x86, url.as_bytes())].concat();
    let access = der(0x30, &der(0x30, &access));
    let oid = [1, 3, 6, 1, 5, 5, 7, 1, 1];
    let host = "hooks.example.test";
    let mut params = rcgen::CertificateParams::new(vec![host.to_owned()]).unwrap();
    params.custom_extensions = vec![rcgen::CustomExtension::from_oid_content(&oid, access)];
    // Signed by an issuer the client has to look for.
    let mut issuer = rcgen::CertificateParams::new(vec![]).unwrap();
    issuer.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let issuer = rcgen::Issuer::new(issuer, rcgen::KeyPair::generate().unwrap());
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = params.signed_by(&key, &issuer).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let refused = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        acceptor.accept(stream).await.is_err()
    });

    let config = ConnectConfig {
        timeout_secs: 20,
        ..private()
    };
    let client = Client::with_lookup(&config, answers(&["127.0.0.1"])).unwrap();
    let sent = client
        .post(&format!("https://{host}:{port}/"), vec![], &[])
        .await;
    assert_eq!(sent, failed(None, "could not connect"));
    assert!(refused.await.unwrap(), "the certificate was not refused");
    assert_eq!(named.connections(), 0);
}
