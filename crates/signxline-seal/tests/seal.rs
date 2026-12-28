#![cfg(feature = "server")]
//! The signature and its space.

mod support;

use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_ASN1, ECDSA_P384_SHA256_ASN1, UnparsedPublicKey, VerificationAlgorithm,
};
use const_oid::ObjectIdentifier;
use const_oid::db::{rfc5911, rfc5912};
use der::Encode;
use der::asn1::OctetString;
use sha2::{Digest, Sha256};
use signxline_seal::{PrivateKey, SealError, Sealer, Space};
use support::{Authority, Issued, SigningCertificate, attribute, pdf, signature, signed_data};

const SIZE: usize = 4096;

fn sealer(issued: &Issued) -> Sealer {
    Sealer::new(issued.key(), issued.chain(), None).expect("a sealer")
}

#[tokio::test]
async fn attributes() {
    let authority = Authority::new("authority");
    let curves: [(Issued, &dyn VerificationAlgorithm); 2] = [
        (authority.issue_seal("p256"), &ECDSA_P256_SHA256_ASN1),
        (authority.issue_seal_p384("p384"), &ECDSA_P384_SHA256_ASN1),
    ];
    for (issued, algorithm) in curves {
        let (mut file, space) = pdf(SIZE, true);
        let before = file.clone();
        sealer(&issued).seal(&mut file, &space).await.expect("seal");
        assert_eq!(
            file[..=space.contents.start],
            before[..=space.contents.start]
        );
        assert_eq!(
            file[space.contents.end - 1..],
            before[space.contents.end - 1..]
        );

        let data = signed_data(&signature(&file, &space));
        assert_eq!(data.encap_content_info.econtent_type, rfc5911::ID_DATA);
        assert_eq!(data.encap_content_info.econtent, None);
        let certificates = data.certificates.expect("certificates").0;
        let mut certificates: Vec<_> = certificates.iter().map(|c| c.to_der().unwrap()).collect();
        let mut chain = issued.chain();
        certificates.sort();
        chain.sort();
        assert_eq!(certificates, chain);

        assert_eq!(data.signer_infos.0.len(), 1);
        let signer = data.signer_infos.0.get(0).expect("a signer");
        assert_eq!(signer.digest_alg.oid, rfc5912::ID_SHA_256);
        assert_eq!(signer.signature_algorithm.oid, rfc5912::ECDSA_WITH_SHA_256);
        assert_eq!(signer.unsigned_attrs, None);
        let signed = signer.signed_attrs.as_ref().expect("signed attributes");
        assert_eq!(signed.len(), 3);
        assert_eq!(attribute(signed, rfc5911::ID_SIGNING_TIME), None);
        let content_type = attribute(signed, rfc5911::ID_CONTENT_TYPE).expect("content-type");
        assert_eq!(
            content_type.decode_as::<ObjectIdentifier>().unwrap(),
            rfc5911::ID_DATA
        );
        let mut covered = file[..space.contents.start].to_vec();
        covered.extend_from_slice(&file[space.contents.end..]);
        let digest = attribute(signed, rfc5911::ID_MESSAGE_DIGEST).expect("message-digest");
        assert_eq!(
            digest.decode_as::<OctetString>().unwrap().as_bytes(),
            &Sha256::digest(&covered)[..]
        );
        let named = attribute(signed, support::SIGNING_CERTIFICATE_V2).expect("the certificate");
        let named: SigningCertificate = named.decode_as().unwrap();
        assert_eq!(named.certs.len(), 1);
        assert_eq!(
            named.certs[0].hash.as_bytes(),
            &Sha256::digest(&issued.der)[..]
        );

        let certificate = issued.certificate();
        let public = certificate.tbs_certificate().subject_public_key_info();
        UnparsedPublicKey::new(algorithm, public.subject_public_key.raw_bytes())
            .verify(&signed.to_der().unwrap(), signer.signature.as_bytes())
            .expect("a valid signature");
    }
}

#[tokio::test]
async fn bad_space_is_never_signed() {
    let sealer = sealer(&Authority::new("authority").issue_seal("seal"));
    let (good, space) = pdf(SIZE, true);
    let contents = space.contents.clone();
    let array = space.byte_range.clone();
    let mut cases: Vec<(&str, Vec<u8>, Space)> = vec![];
    let mut moved = |what, contents, byte_range| {
        let space = Space {
            contents,
            byte_range,
        };
        cases.push((what, good.clone(), space));
    };
    let end = good.len();
    moved(
        "ends outside the file",
        contents.start..end + 1,
        array.clone(),
    );
    moved("starts outside the file", end + 1..end + 9, array.clone());
    moved("array outside the file", contents.clone(), end + 1..end + 9);
    moved("backwards", contents.end..contents.start, array.clone());
    moved("no <", contents.start + 1..contents.end, array.clone());
    moved("no >", contents.start..contents.end - 1, array.clone());
    moved(
        "a byte before <",
        contents.start - 1..contents.end,
        array.clone(),
    );
    moved(
        "a byte after >",
        contents.start..contents.end + 1,
        array.clone(),
    );
    moved("no [", contents.clone(), array.start + 1..array.end);
    moved("no ]", contents.clone(), array.start..array.end - 1);
    moved("the same place twice", contents.clone(), contents.clone());
    moved(
        "array in the contents",
        contents.clone(),
        contents.start..contents.start + 9,
    );
    let mut changed = |what, change: &dyn Fn(&mut Vec<u8>)| {
        let mut file = good.clone();
        change(&mut file);
        cases.push((what, file, space.clone()));
    };
    changed("a digit that isn't zero", &|f| f[contents.start + 9] = b'1');
    changed("a space between the zeros", &|f| {
        f[contents.start + 9] = b' '
    });
    changed("a zero byte", &|f| f[contents.end - 2] = 0);
    changed("another string in it", &|f| f[contents.start + 9] = b'>');
    changed("bytes added at the end", &|f| f.push(b'\n'));
    changed("a byte less at the end", &|f| {
        f.pop();
    });
    let numbers = [0, contents.start, contents.end, good.len() - contents.end];
    let mut ranges = |what, text: String| {
        let mut file = good.clone();
        let width = array.len() - 2;
        let text = format!("[{text:<width$}]");
        assert_eq!(text.len(), array.len(), "{what}");
        file[array.clone()].copy_from_slice(text.as_bytes());
        cases.push((what, file, space.clone()));
    };
    let list = |n: [usize; 4]| format!("{} {} {} {}", n[0], n[1], n[2], n[3]);
    for i in 0..4 {
        let mut other = numbers;
        other[i] += 1;
        ranges("a number too high", list(other));
        if i > 0 {
            other[i] -= 2;
            ranges("a number too low", list(other));
        }
    }
    ranges("three numbers", format!("0 {} {}", numbers[1], numbers[2]));
    ranges("five numbers", format!("{} 0", list(numbers)));
    ranges("a sign", format!("+{}", list(numbers)));
    ranges("a comment", format!("{}%", list(numbers)));
    ranges("nothing", String::new());
    ranges(
        "a huge number",
        format!("0 {} {} {}", numbers[1], numbers[2], "9".repeat(21)),
    );
    for (what, mut file, space) in cases {
        let before = file.clone();
        let result = sealer.seal(&mut file, &space).await;
        assert_eq!(result, Err(SealError::BadSpace), "{what}");
        assert!(file == before, "{what}: the file changed");
    }

    // An odd number of digits, with ranges that fit.
    let mut file = good.clone();
    file.remove(contents.start + 1);
    let odd = Space {
        contents: contents.start..contents.end - 1,
        byte_range: array.clone(),
    };
    support::fill_byte_range(&mut file, &odd);
    let result = sealer.seal(&mut file, &odd).await;
    assert_eq!(result, Err(SealError::BadSpace));

    let mut file = good;
    sealer.seal(&mut file, &space).await.expect("the good one");
    let again = sealer.seal(&mut file, &space).await;
    assert_eq!(again, Err(SealError::BadSpace), "sealed already");
}

#[tokio::test]
async fn too_small() {
    let sealer = sealer(&Authority::new("authority").issue_seal("seal"));
    let (mut file, space) = pdf(100, true);
    let before = file.clone();
    let Err(SealError::TooSmall { needed }) = sealer.seal(&mut file, &space).await else {
        panic!("it has no place");
    };
    assert!(file == before);

    // A signature is a few bytes longer or shorter each time, as its numbers are.
    let (mut file, space) = pdf(needed + 16, true);
    sealer.seal(&mut file, &space).await.expect("the size said");
    let used = signature(&file, &space).len();
    assert!(used.abs_diff(needed) <= 16, "{used} and {needed}");
}

#[test]
fn the_key_must_fit_the_certificate() {
    let authority = Authority::new("authority");
    let (one, other) = (authority.issue_seal("one"), authority.issue_seal("other"));
    let p384 = authority.issue_seal_p384("p384");
    let refused = |key: PrivateKey, chain| {
        assert_eq!(Sealer::new(key, chain, None).err(), Some(SealError::Key));
    };
    refused(one.key(), other.chain());
    refused(one.key(), p384.chain());
    refused(p384.key(), one.chain());
    refused(one.key(), vec![]);
    refused(one.key(), vec![b"junk".to_vec()]);
    assert_eq!(
        PrivateKey::from_pkcs8_der(b"junk").err(),
        Some(SealError::Key)
    );
}

#[test]
fn debug_shows_no_key() {
    let issued = Authority::new("authority").issue_seal("seal");
    assert_eq!(format!("{:?}", issued.key()), "PrivateKey(P-256)");
    let sealer = format!("{:?}", sealer(&issued));
    assert_eq!(
        sealer,
        "Sealer { key: PrivateKey(P-256), certificates: 2, tsa: None }"
    );
}

#[test]
fn every_certificate_must_decode() {
    let issued = Authority::new("issuer").issue_seal("leaf");
    let mut chain = issued.chain();
    chain.push(vec![5, 0]);
    assert!(matches!(
        Sealer::new(issued.key(), chain, None),
        Err(SealError::Key)
    ));
}

#[tokio::test]
async fn decimal_boundaries_and_multiple_hash_chunks() {
    let issued = Authority::new("issuer").issue_seal("leaf");
    for start in [9999, 10000] {
        let (mut file, mut space) = pdf(SIZE, true);
        let extra = start - space.contents.start;
        file.splice(
            space.contents.start..space.contents.start,
            std::iter::repeat_n(b' ', extra),
        );
        space.contents = start..start + space.contents.len();
        file.resize(space.contents.end + 4_194_305, b' ');
        support::fill_byte_range(&mut file, &space);
        sealer(&issued).seal(&mut file, &space).await.unwrap();
        let data = signed_data(&signature(&file, &space));
        let signed = data
            .signer_infos
            .0
            .get(0)
            .unwrap()
            .signed_attrs
            .as_ref()
            .unwrap();
        let digest = attribute(signed, rfc5911::ID_MESSAGE_DIGEST)
            .unwrap()
            .decode_as::<OctetString>()
            .unwrap();
        file.drain(space.contents);
        assert_eq!(digest.as_bytes(), &Sha256::digest(&file)[..]);
        for index in [0, file.len() - 1] {
            file[index] ^= 1;
            assert_ne!(digest.as_bytes(), &Sha256::digest(&file)[..]);
            file[index] ^= 1;
        }
    }
}
