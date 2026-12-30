#![cfg(feature = "server")]
//! Timestamps, from an authority on this machine that answers as each test wants.

mod support;

use std::sync::{Arc, Mutex};

use const_oid::db::rfc5280;
use der::asn1::{Int, OctetString};
use der::{Decode, Encode};
use sha2::{Digest, Sha256};
use signxline_seal::{SealError, Sealer, Tsa, TsaError};
use support::{
    Authority, Info, Issued, Request, TIME_STAMP_TOKEN, answer, attribute, info, pdf, signature,
    signed_data, token, tsa,
};
use time::Duration;

const SIZE: usize = 8192;

fn stamps(authority: &Authority) -> Issued {
    authority.issue_tsa(vec![rfc5280::ID_KP_TIME_STAMPING], true)
}

/// Seals a file with `tsa`. After an error the file must be unchanged.
async fn seal(tsa: Tsa) -> Result<Vec<u8>, SealError> {
    let issued = Authority::new("authority").issue_seal("seal");
    let sealer = Sealer::new(issued.key(), issued.chain(), Some(tsa)).expect("a sealer");
    let (mut file, space) = pdf(SIZE, true);
    let before = file.clone();
    match sealer.seal(&mut file, &space).await {
        Ok(()) => Ok(signature(&file, &space)),
        Err(e) => {
            assert!(file == before, "the file changed");
            Err(e)
        }
    }
}

async fn refusal(tsa: Tsa) -> TsaError {
    match seal(tsa).await {
        Err(SealError::Timestamp(e)) => e,
        other => panic!("expected no timestamp, got {other:?}"),
    }
}

#[tokio::test]
async fn timestamp_is_over_the_signature() {
    let root = Authority::new("root");
    let issued = stamps(&root);
    let asked: Arc<Mutex<Vec<Request>>> = Arc::default();
    let seen = asked.clone();
    let tsa = tsa(&root, move |request| {
        seen.lock().unwrap().push(request.clone());
        answer(0, Some(&token(&info(&request), &issued)))
    })
    .await;
    let data = signed_data(&seal(tsa).await.expect("a seal"));
    let signer = data.signer_infos.0.get(0).expect("a signer");
    let imprint = Sha256::digest(signer.signature.as_bytes());

    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].version, 1);
    assert_eq!(asked[0].imprint.hash_algorithm, support::sha256());
    assert_eq!(asked[0].imprint.hashed_message.as_bytes(), &imprint[..]);
    assert!(asked[0].cert_req);

    let unsigned = signer.unsigned_attrs.as_ref().expect("a timestamp");
    assert_eq!(unsigned.len(), 1);
    let token = attribute(unsigned, TIME_STAMP_TOKEN).expect("a timestamp");
    let token = signed_data(&token.to_der().unwrap());
    let content = token.encap_content_info.econtent.expect("TSTInfo");
    let content: OctetString = content.decode_as().unwrap();
    let info = Info::from_der(content.as_bytes()).unwrap();
    assert_eq!(info.imprint.hashed_message.as_bytes(), &imprint[..]);
}

/// The refusal of a token whose content `change` changed before it was signed.
async fn refusal_of(change: impl Fn(&mut Info) + Clone + Send + Sync + 'static) -> TsaError {
    let root = Authority::new("root");
    let issued = stamps(&root);
    let tsa = tsa(&root, move |request| {
        let mut info = info(&request);
        change(&mut info);
        answer(0, Some(&token(&info, &issued)))
    });
    refusal(tsa.await).await
}

#[tokio::test]
async fn timestamp_answers_refused() {
    let root = Authority::new("root");
    for status in 2..=5 {
        let tsa = tsa(&root, move |_| answer(status, None)).await;
        assert_eq!(refusal(tsa).await, TsaError::NotGranted(status));
    }
    // Refused, although there is a good token.
    let issued = stamps(&root);
    let refused = tsa(&root, move |r| answer(2, Some(&token(&info(&r), &issued)))).await;
    assert_eq!(refusal(refused).await, TsaError::NotGranted(2));
    let empty = tsa(&root, |_| answer(0, None)).await;
    assert_eq!(refusal(empty).await, TsaError::Malformed);
    let junk = tsa(&root, |_| b"junk".to_vec()).await;
    assert_eq!(refusal(junk).await, TsaError::Malformed);

    let other_hash = refusal_of(|info| {
        info.imprint.hashed_message = OctetString::new([7; 32]).unwrap();
    });
    assert_eq!(other_hash.await, TsaError::WrongImprint);
    let other_nonce = refusal_of(|info| info.nonce = Some(Int::new(&[7]).unwrap()));
    assert_eq!(other_nonce.await, TsaError::WrongNonce);
    let no_nonce = refusal_of(|info| info.nonce = None);
    assert_eq!(no_nonce.await, TsaError::WrongNonce);
}

#[tokio::test]
async fn timestamp_time() {
    let shift = |info: &mut Info, minutes| {
        info.time = support::generalized(support::now() + Duration::minutes(minutes));
    };
    let late = refusal_of(move |info| shift(info, -6)).await;
    let early = refusal_of(move |info| shift(info, 6)).await;
    for (error, late) in [(late, true), (early, false)] {
        let TsaError::WrongTime { theirs, ours } = error else {
            panic!("6 minutes off gave {error:?}");
        };
        assert_eq!(theirs < ours, late);
    }
    let root = Authority::new("root");
    let issued = stamps(&root);
    let tsa = tsa(&root, move |request| {
        let mut info = info(&request);
        shift(&mut info, -4);
        answer(0, Some(&token(&info, &issued)))
    });
    seal(tsa.await).await.expect("4 minutes are allowed");
}

#[tokio::test]
async fn timestamp_certificates_refused() {
    let root = Authority::new("root");
    let foreign = stamps(&Authority::new("foreign"));
    let foreign = tsa(&root, move |r| answer(0, Some(&token(&info(&r), &foreign))));
    assert_eq!(refusal(foreign.await).await, TsaError::Untrusted);

    // The name of the trusted root, but another key.
    let namesake = stamps(&Authority::new("root"));
    let namesake = tsa(&root, move |r| {
        answer(0, Some(&token(&info(&r), &namesake)))
    });
    assert_eq!(refusal(namesake.await).await, TsaError::Untrusted);

    let stamping = rfc5280::ID_KP_TIME_STAMPING;
    let mail = rfc5280::ID_KP_EMAIL_PROTECTION;
    for (usages, critical) in [
        (vec![stamping], false),
        (vec![mail], true),
        (vec![stamping, mail], true),
    ] {
        let issued = root.issue_tsa(usages.clone(), critical);
        let tsa = tsa(&root, move |r| answer(0, Some(&token(&info(&r), &issued))));
        let error = refusal(tsa.await).await;
        assert_eq!(error, TsaError::WrongUsage, "{usages:?}, {critical}");
    }
    let issued = root.issue_seal("no extended use");
    let none = tsa(&root, move |r| answer(0, Some(&token(&info(&r), &issued))));
    assert_eq!(refusal(none.await).await, TsaError::WrongUsage);
}

#[tokio::test]
async fn timestamp_signatures_refused() {
    let root = Authority::new("root");
    // Signed with another key than the one of the certificate in the token.
    let mut issued = stamps(&root);
    issued.pkcs8 = stamps(&root).pkcs8;
    let other_key = tsa(&root, move |r| answer(0, Some(&token(&info(&r), &issued))));
    assert_eq!(refusal(other_key.await).await, TsaError::BadSignature);

    // Changed after it was signed: the serial number, which nothing else checks.
    let issued = stamps(&root);
    let changed = tsa(&root, move |request| {
        let mut info = info(&request);
        info.serial_number = 0x1234_5678;
        let mut token = token(&info, &issued);
        let at = support::find(&token, &[0x12, 0x34, 0x56, 0x78]).expect("the number");
        token[at] = 0x13;
        answer(0, Some(&token))
    });
    assert_eq!(refusal(changed.await).await, TsaError::BadSignature);
}

#[tokio::test]
async fn timestamp_transport() {
    use axum::http::StatusCode;
    use axum::response::Redirect;
    let root = Authority::new("root");
    let client = |url| Tsa::new(url, vec![root.certificate()]).unwrap();

    let large = tsa(&root, |_| vec![0; 65 << 10]).await;
    assert_eq!(refusal(large).await, TsaError::TooLarge);
    let error = support::serve(|_| StatusCode::SERVICE_UNAVAILABLE).await;
    assert_eq!(refusal(client(error)).await, TsaError::Status(503));

    // The place it points to would give a good answer.
    let issued = stamps(&root);
    let good = support::serve(move |r| answer(0, Some(&token(&info(&r), &issued)))).await;
    seal(client(good.clone())).await.expect("the good one");
    let away = support::serve(move |_| Redirect::temporary(good.as_str())).await;
    assert_eq!(refusal(client(away)).await, TsaError::Status(307));

    // Bound without listening: it refuses connections, and no other test gets its port.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let closed = socket.local_addr().unwrap();
    let error = refusal(client(
        format!("http://user:hunter2@{closed}/").parse().unwrap(),
    ))
    .await;
    assert_eq!(error, TsaError::Unreachable);
    drop(socket);
}

#[tokio::test(start_paused = true)]
async fn timestamp_that_never_comes() {
    // It takes connections and never answers.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let root = Authority::new("root");
    let tsa = Tsa::new(url.parse().unwrap(), vec![root.certificate()]).unwrap();
    let started = tokio::time::Instant::now();
    assert_eq!(refusal(tsa).await, TsaError::TimedOut);
    assert_eq!(started.elapsed().as_secs(), 15);
}

#[test]
fn debug_shows_no_password() {
    let url = "https://user:hunter2@tsa.example.test/?token=hunter2";
    let tsa = Tsa::new(url.parse().unwrap(), vec![]).unwrap();
    let shown = format!("{tsa:?}");
    assert!(shown.contains("tsa.example.test"), "{shown}");
    assert!(!shown.contains("hunter2"), "{shown}");
}

/// A root that no timestamp could chain to is an error at the start, not at each timestamp.
#[test]
fn a_root_that_cannot_be_used_is_refused() {
    use rcgen::{BasicConstraints, CertificateParams, CustomExtension, DnType, IsCa, KeyPair};
    use x509_cert::Certificate;
    let url: url::Url = "http://tsa.example.test".parse().unwrap();
    let make = |name: &str, ca: bool, unknown: bool| {
        let mut p = CertificateParams::default();
        p.distinguished_name.push(DnType::CommonName, name);
        if ca {
            p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        }
        if unknown {
            let mut e =
                CustomExtension::from_oid_content(&[1, 3, 6, 1, 4, 1, 32473, 1], vec![5, 0]);
            e.set_criticality(true);
            p.custom_extensions = vec![e];
        }
        let made = p.self_signed(&KeyPair::generate().unwrap()).unwrap();
        Certificate::from_der(made.der()).unwrap()
    };
    let good = make("good", true, false);
    let mut params = CertificateParams::default();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let unsupported = KeyPair::generate_for(&rcgen::PKCS_ED25519).unwrap();
    let cert = params.self_signed(&unsupported).unwrap();
    let root = Certificate::from_der(cert.der()).unwrap();
    assert!(matches!(
        Tsa::new(url.clone(), vec![root]),
        Err(TsaError::BadRoot(_))
    ));
    Tsa::new(url.clone(), vec![good.clone()]).unwrap();
    for (name, ca, unknown) in [("leaf", false, false), ("unknown", true, true)] {
        let roots = vec![good.clone(), make(name, ca, unknown)];
        let error = Tsa::new(url.clone(), roots).unwrap_err();
        assert_eq!(error, TsaError::BadRoot(format!("CN={name}")));
    }
}
