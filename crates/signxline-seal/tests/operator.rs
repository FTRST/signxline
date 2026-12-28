#![cfg(feature = "server")]
//! An operator's own certificate and key (Plan 1.6 spec §6.2).

mod support;

use p12_keystore::{Certificate, KeyStore, KeyStoreEntry, PrivateKey, PrivateKeyChain};
use p256::elliptic_curve::pkcs8::DecodePrivateKey;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, KeyUsagePurpose,
    PKCS_ECDSA_P256_SHA256,
};
use signxline_core::{AccountId, KeyRing, MasterKey};
use signxline_oauth::FixedClock;
use signxline_seal::{Keys, KeysError, OperatorError, SealIdentity};
use signxline_store::store_from_url;
use std::sync::Arc;
use support::{Authority, Issued, now};
use time::{Duration, OffsetDateTime};
use tracing_test::traced_test;

fn pem(label: &str, der: &[u8]) -> String {
    use der::pem::{LineEnding, encode_string};
    encode_string(label, LineEnding::LF, der).unwrap()
}

fn certificate(der: &[u8]) -> String {
    pem("CERTIFICATE", der)
}

fn key(issued: &Issued) -> String {
    pem("PRIVATE KEY", &issued.pkcs8)
}

fn read(certificates: &str, key: &str) -> Result<SealIdentity, OperatorError> {
    SealIdentity::from_pem(certificates.as_bytes(), key.as_bytes())
}

/// A certificate for itself with `usages` and `validity`.
fn own(usages: Vec<KeyUsagePurpose>, from: OffsetDateTime, to: OffsetDateTime) -> (String, String) {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let mut p = CertificateParams::default();
    p.key_usages = usages;
    (p.not_before, p.not_after) = (from, to);
    let certificate = p.self_signed(&key).unwrap();
    (certificate.pem(), key.serialize_pem())
}

#[test]
fn both_curves_are_read_from_pem() {
    let authority = Authority::new("signxline test operator authority");
    for issued in [
        authority.issue_seal("signxline test operator"),
        authority.issue_seal_p384("signxline test operator"),
    ] {
        // The order in the file doesn't matter, and the root isn't kept.
        let other = authority.issue_seal("signxline test other");
        let file = format!(
            "{}{}{}",
            certificate(&other.der),
            certificate(&issued.issuer),
            certificate(&issued.der)
        );
        let identity = read(&file, &key(&issued)).unwrap();
        assert_eq!(identity.chain(), std::slice::from_ref(&issued.der));
        identity.sealer(None).unwrap();
        assert_eq!(identity.check_validity(now()), Ok(()));
    }
}

#[test]
fn the_older_key_format_is_read() {
    let authority = Authority::new("signxline test operator authority");
    let issued = authority.issue_seal("signxline test operator");
    let secret = p256::SecretKey::from_pkcs8_der(&issued.pkcs8).unwrap();
    let sec1 = pem("EC PRIVATE KEY", &secret.to_sec1_der().unwrap());
    let identity = read(&certificate(&issued.der), &sec1).unwrap();
    assert_eq!(identity.chain(), [issued.der]);
}

/// `fixtures/operator.p12` is from OpenSSL; the other one also has an authority.
#[test]
fn pkcs12_is_read() {
    let file = include_bytes!("fixtures/operator.p12");
    let identity = SealIdentity::from_pkcs12(file, "signxline").unwrap();
    assert_eq!(identity.chain().len(), 1);
    identity.sealer(None).unwrap();
    for (file, password) in [
        (&file[..], "wrong"),
        (&file[..], ""),
        (b"junk", "signxline"),
    ] {
        let error = SealIdentity::from_pkcs12(file, password).unwrap_err();
        assert_eq!(error, OperatorError::Pkcs12);
        assert!(!error.to_string().contains("signxline"));
    }

    let issued = Authority::new("signxline test operator authority").issue_seal("operator");
    let mut store = KeyStore::new();
    let certificates = [&issued.der, &issued.issuer].map(|c| Certificate::from_der(c).unwrap());
    let private = PrivateKey::from_der(&issued.pkcs8).unwrap();
    let chain = PrivateKeyChain::new(vec![1], private, certificates);
    store.add_entry("seal", KeyStoreEntry::PrivateKeyChain(chain));
    let file = store.writer("p").write().unwrap();
    let identity = SealIdentity::from_pkcs12(&file, "p").unwrap();
    assert_eq!(identity.chain(), [issued.der]);
    let none = KeyStore::new().writer("p").write().unwrap();
    let error = SealIdentity::from_pkcs12(&none, "p").unwrap_err();
    assert_eq!(error, OperatorError::KeyCount(0));
}

#[test]
fn what_does_not_fit_is_refused() {
    let authority = Authority::new("signxline test operator authority");
    let issued = authority.issue_seal("signxline test operator");
    let other = authority.issue_seal("signxline test other");
    let good = certificate(&issued.der);
    let check = |certificates: &str, key: &str, want: OperatorError| {
        assert_eq!(read(certificates, key).unwrap_err(), want);
    };
    check(&good, &key(&other), OperatorError::Mismatch);
    check("", &key(&issued), OperatorError::NoCertificate);
    check(
        &certificate(b"junk"),
        &key(&issued),
        OperatorError::NoCertificate,
    );
    check(&good, "", OperatorError::NoKey);
    check(
        &good,
        &pem("PRIVATE KEY", b"junk"),
        OperatorError::WrongKind,
    );
    let ed25519 = KeyPair::generate_for(&rcgen::PKCS_ED25519).unwrap();
    check(&good, &ed25519.serialize_pem(), OperatorError::WrongKind);
    use aws_lc_rs::encoding::AsDer;
    let rsa = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).unwrap();
    let rsa: aws_lc_rs::encoding::Pkcs8V1Der<'_> = rsa.as_der().unwrap();
    check(&good, &pem("PRIVATE KEY", rsa.as_ref()), OperatorError::Rsa);
    check(&good, &pem("RSA PRIVATE KEY", b"junk"), OperatorError::Rsa);

    let (from, to) = (now() - Duration::HOUR, now() + Duration::HOUR);
    let (tls, tls_key) = own(vec![KeyUsagePurpose::KeyAgreement], from, to);
    check(&tls, &tls_key, OperatorError::NotForSigning);
    for usages in [vec![], vec![KeyUsagePurpose::ContentCommitment]] {
        let (file, key) = own(usages, from, to);
        let identity = read(&file, &key).unwrap();
        // One that is its own issuer stays.
        assert_eq!(identity.chain().len(), 1);
        assert_eq!(identity.check_validity(from), Ok(()));
        assert_eq!(identity.check_validity(to), Ok(()));
        let early = identity.check_validity(from - Duration::SECOND);
        assert_eq!(early, Err(OperatorError::NotYetValid(from)));
        let late = identity.check_validity(to + Duration::SECOND);
        assert_eq!(late, Err(OperatorError::Expired(to)));
    }
}

#[traced_test]
#[tokio::test]
async fn it_seals_for_all_accounts_until_it_expires() {
    let end = now() + Duration::days(100);
    let usages = vec![KeyUsagePurpose::DigitalSignature];
    let (file, key) = own(usages, now() - Duration::HOUR, end);
    let identity = read(&file, &key).unwrap();
    let clock = Arc::new(FixedClock::new(now()));
    let store = store_from_url("sqlite::memory:").await.unwrap();
    store.migrate().await.unwrap();
    let ring = KeyRing::new(MasterKey::generate());
    let keys = Keys::new(
        store.clone(),
        ring,
        clock.clone(),
        None,
        Some(identity.clone()),
    );
    assert!(keys.has_operator());
    keys.log_operator();
    assert!(logs_contain(
        "chain=CN=rcgen self signed cert ends_at=CN=rcgen self signed cert"
    ));
    let good = async || {
        let mut tx = store.begin().await.unwrap();
        keys.still_good(&mut *tx, &identity).await.unwrap()
    };
    // No account and no authority is needed.
    let current = keys.current(AccountId::new()).await.unwrap();
    assert_eq!(current.chain(), identity.chain());
    assert!(good().await);
    assert_eq!(keys.find_authority(None).await.unwrap(), None);

    clock.set(end - Duration::days(61));
    keys.warn_of_expiry();
    assert!(!logs_contain("expires soon"));
    clock.set(end - Duration::days(60));
    keys.warn_of_expiry();
    assert!(logs_contain("expires soon"));
    keys.current(AccountId::new()).await.unwrap();

    clock.set(end + Duration::SECOND);
    let error = keys.current(AccountId::new()).await.unwrap_err();
    assert!(
        matches!(error, KeysError::Operator(OperatorError::Expired(at)) if at == end),
        "{error}"
    );
    assert!(!good().await);
    let shown = format!("{keys:?} {identity:?}");
    assert!(shown.contains("P-256") && shown.len() < 400, "{shown}");
}

/// An authority called `name`, by `above` or by itself, that ends in `years`: certificate and
/// issuer.
fn authority(
    name: &str,
    key: &KeyPair,
    above: Option<&Issuer<'_, KeyPair>>,
    years: i64,
) -> (Vec<u8>, Issuer<'static, KeyPair>) {
    let mut p = CertificateParams::default();
    p.distinguished_name.push(DnType::CommonName, name);
    p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    p.not_after = now() + Duration::days(365 * years);
    let made = match above {
        Some(above) => p.signed_by(key, above),
        None => p.self_signed(key),
    };
    let der = made.unwrap().der().to_vec();
    let key = KeyPair::try_from(key.serialize_der()).unwrap();
    (der, Issuer::new(p, key))
}

/// The authority above a certificate is the one that signed it, not any of that name.
#[test]
fn an_issuer_has_signed_what_is_below() {
    let new_key = || KeyPair::generate().unwrap();
    let (root_der, root) = authority("root", &new_key(), None, 9);
    let key_of_right = new_key();
    let (right_der, right) = authority("intermediate", &key_of_right, Some(&root), 2);
    let (wrong_der, _) = authority("intermediate", &new_key(), Some(&root), 3);
    let (renewed_der, _) = authority("intermediate", &key_of_right, Some(&root), 4);
    let leaf_key = new_key();
    let mut p = CertificateParams::default();
    p.distinguished_name.push(DnType::CommonName, "leaf");
    let leaf = p.signed_by(&leaf_key, &right).unwrap().der().to_vec();
    let read = |others: &[&Vec<u8>]| {
        let file: String = others.iter().map(|der| certificate(der)).collect();
        read(&(certificate(&leaf) + &file), &leaf_key.serialize_pem())
    };

    for order in [[&wrong_der, &right_der], [&right_der, &wrong_der]] {
        let identity = read(&order).unwrap();
        assert_eq!(identity.chain(), [leaf.clone(), right_der.clone()]);
        assert_eq!(identity.path(), ["CN=leaf", "CN=intermediate"]);
        assert_eq!(identity.ends_at(), "CN=root");
    }
    // Of two for the same key the one that is valid for longer.
    let identity = read(&[&right_der, &renewed_der, &root_der]).unwrap();
    assert_eq!(identity.chain(), [leaf.clone(), renewed_der]);
    assert_eq!(identity.ends_at(), "CN=root");
    // Only the wrong one: the file can't be meant that way.
    let error = read(&[&wrong_der]).unwrap_err();
    assert_eq!(error, OperatorError::WrongIssuer("CN=intermediate".into()));
    // None at all may be right, if the issuer is a root.
    let identity = read(&[]).unwrap();
    assert_eq!(identity.chain(), std::slice::from_ref(&leaf));
    assert_eq!(identity.ends_at(), "CN=intermediate");
}
