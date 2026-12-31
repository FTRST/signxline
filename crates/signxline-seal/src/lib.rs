//! The seal of a finished PDF (Plan 1.6 spec §6): a PAdES signature, B-B or with a
//! timestamp B-T. This crate knows no PDF beyond offsets. Whoever calls it says where the
//! space for the signature is, and it checks the bytes there before it signs.

mod algorithms;
#[cfg(feature = "server")]
mod authority;
mod cms;
#[cfg(feature = "server")]
mod crl;
mod identity;
#[cfg(feature = "server")]
mod keys;
mod operator;
#[cfg(feature = "server")]
mod tsa;

use std::fmt;
use std::ops::Range;

use der::Decode;
use sha2::{Digest, Sha256};
use x509_cert::Certificate;

#[cfg(feature = "server")]
pub use crate::authority::MakeError;
pub use crate::cms::PrivateKey;
use crate::cms::Signature;
pub use crate::identity::SealIdentity;
#[cfg(feature = "server")]
pub use crate::keys::{CRL_RENEWAL_FAILED, Keys, KeysError, Reset, Rotation, WrongClock};
pub use crate::operator::OperatorError;
#[cfg(feature = "server")]
pub use crate::tsa::{Tsa, TsaError};

/// Where the signature goes, as offsets into the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Space {
    /// The value of `/Contents`, from its `<` up to and including its `>`. Between them are
    /// zeros only.
    pub contents: Range<usize>,
    /// The array of `/ByteRange`, from its `[` up to and including its `]`. It is filled in
    /// already and covers all of the file but `contents`.
    pub byte_range: Range<usize>,
}

/// Why a file wasn't sealed. Its bytes are as they were.
#[derive(thiserror::Error, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SealError {
    /// The space isn't what [`Space`] says. Nothing was signed.
    #[error("the space for the signature is not usable")]
    BadSpace,
    #[error("the signature needs {needed} bytes, more than its space has")]
    TooSmall { needed: usize },
    #[cfg(feature = "server")]
    #[error("no timestamp: {0}")]
    Timestamp(#[from] TsaError),
    #[error("the seal key can't be used, or doesn't match its certificate")]
    Key,
}

/// Only certificates and what is made of them are encoded here, so what can't be is one of
/// those.
impl From<der::Error> for SealError {
    fn from(_: der::Error) -> SealError {
        SealError::Key
    }
}

/// Signs files with one key. Its `Debug` output shows nothing of the key but its curve.
pub struct Sealer {
    key: PrivateKey,
    chain: Vec<Vec<u8>>,
    #[cfg(feature = "server")]
    tsa: Option<Tsa>,
}

impl fmt::Debug for Sealer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("Sealer");
        out.field("key", &self.key)
            .field("certificates", &self.chain.len());
        #[cfg(feature = "server")]
        out.field("tsa", &self.tsa);
        out.finish()
    }
}

impl Sealer {
    /// `chain` holds certificates in DER: first the one of `key`, then those that go into
    /// each signature with it. With `tsa` every seal gets a timestamp, or fails.
    #[cfg(feature = "server")]
    pub fn new(
        key: PrivateKey,
        chain: Vec<Vec<u8>>,
        tsa: Option<Tsa>,
    ) -> Result<Sealer, SealError> {
        check_key(&key, &chain)?;
        Ok(Sealer { key, chain, tsa })
    }

    /// A sealer whose seals have no timestamp. `chain` is as for `Sealer::new`, and both are
    /// checked as there.
    pub fn without_timestamp(key: PrivateKey, chain: Vec<Vec<u8>>) -> Result<Sealer, SealError> {
        check_key(&key, &chain)?;
        Ok(Sealer {
            key,
            chain,
            #[cfg(feature = "server")]
            tsa: None,
        })
    }

    /// Signs `pdf` and writes the signature into `space`. After an error `pdf` is unchanged.
    pub async fn seal(&self, pdf: &mut [u8], space: &Space) -> Result<(), SealError> {
        check(pdf, space)?;
        let mut hash = Sha256::new();
        for part in [&pdf[..space.contents.start], &pdf[space.contents.end..]] {
            for piece in part.chunks(HASH_PIECE) {
                hash.update(piece);
                tokio::task::yield_now().await;
            }
        }
        let signature = Signature::new(&hash.finalize(), &self.key, &self.chain)?;
        #[cfg(feature = "server")]
        let token = match &self.tsa {
            Some(tsa) => Some(tsa.stamp(signature.value()).await?),
            None => None,
        };
        #[cfg(not(feature = "server"))]
        let token = None;
        let signature = signature.finish(token)?;
        let hex = &mut pdf[space.contents.start + 1..space.contents.end - 1];
        if 2 * signature.len() > hex.len() {
            return Err(SealError::TooSmall {
                needed: signature.len(),
            });
        }
        for (byte, digits) in signature.iter().zip(hex.as_chunks_mut().0) {
            *digits = [HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 15)]];
        }
        Ok(())
    }
}

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// How many bytes are hashed before other tasks get their turn.
const HASH_PIECE: usize = 4 << 20;

/// Checks that `chain` holds certificates in DER, the first of them that of `key`.
fn check_key(key: &PrivateKey, chain: &[Vec<u8>]) -> Result<(), SealError> {
    let leaf = chain.first().ok_or(SealError::Key)?;
    let leaf = Certificate::from_der(leaf).map_err(|_| SealError::Key)?;
    for certificate in &chain[1..] {
        Certificate::from_der(certificate).map_err(|_| SealError::Key)?;
    }
    if !key.matches(&leaf) {
        return Err(SealError::Key);
    }
    Ok(())
}

/// Checks that `space` is as [`Space`] says.
fn check(pdf: &[u8], space: &Space) -> Result<(), SealError> {
    let (contents, byte_range) = (&space.contents, &space.byte_range);
    let apart = contents.end <= byte_range.start || byte_range.end <= contents.start;
    let hex = pdf
        .get(contents.clone())
        .and_then(|b| b.strip_prefix(b"<")?.strip_suffix(b">"));
    let array = pdf
        .get(byte_range.clone())
        .and_then(|b| b.strip_prefix(b"[")?.strip_suffix(b"]"));
    let (Some(hex), Some(array), true) = (hex, array, apart) else {
        return Err(SealError::BadSpace);
    };
    let empty = !hex.is_empty() && hex.len() % 2 == 0 && hex.iter().all(|b| *b == b'0');
    let covered = [0, contents.start, contents.end, pdf.len() - contents.end];
    if empty && numbers(array).is_some_and(|n| n == covered) {
        Ok(())
    } else {
        Err(SealError::BadSpace)
    }
}

/// The numbers in an array of plain unsigned integers. Anything else gives `None`.
fn numbers(array: &[u8]) -> Option<[usize; 4]> {
    let mut parts = std::str::from_utf8(array)
        .ok()?
        .split_ascii_whitespace()
        .map(|n| {
            let digits = n.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| n.parse().ok()).flatten()
        });
    let four = [
        parts.next()??,
        parts.next()??,
        parts.next()??,
        parts.next()??,
    ];
    parts.next().is_none().then_some(four)
}

#[test]
fn exactly_four_numbers() {
    assert!(numbers(b"0 10 20 30 40").is_none());
    assert!(numbers(b"0 10 20").is_none());
}

#[cfg(test)]
mod tests {
    use ::cms::content_info::ContentInfo;
    use ::cms::signed_data::SignedData;
    use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
    use const_oid::db::rfc5911;
    use der::Encode;
    use der::asn1::OctetString;
    use rcgen::{CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256};

    use super::*;

    /// A self-signed P-256 certificate and its key, each in DER and in PEM.
    struct Own {
        der: Vec<u8>,
        pkcs8: Vec<u8>,
        pem: String,
        key_pem: String,
    }

    fn own() -> Own {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let certificate = CertificateParams::default().self_signed(&key).unwrap();
        Own {
            der: certificate.der().to_vec(),
            pkcs8: key.serialize_der(),
            pem: certificate.pem(),
            key_pem: key.serialize_pem(),
        }
    }

    /// A file with an array of `/ByteRange` and an empty `/Contents` for `size` bytes, and
    /// where they are, as the file itself has them.
    fn blank(size: usize) -> (Vec<u8>, Space) {
        const WIDTH: usize = 40;
        let mut file = b"%signxline test /ByteRange ".to_vec();
        let array_start = file.len();
        file.extend_from_slice(&[b' '; WIDTH]);
        file.extend_from_slice(b" /Contents ");
        let contents_start = file.len();
        file.push(b'<');
        file.extend(std::iter::repeat_n(b'0', 2 * size));
        file.push(b'>');
        let contents_end = file.len();
        file.extend_from_slice(b" %end\n");
        let after = file.len() - contents_end;
        let mut array = format!("[0 {contents_start} {contents_end} {after}");
        assert!(array.len() < WIDTH);
        array.push_str(&" ".repeat(WIDTH - 1 - array.len()));
        array.push(']');
        file[array_start..array_start + WIDTH].copy_from_slice(array.as_bytes());
        let space = Space {
            contents: contents_start..contents_end,
            byte_range: array_start..array_start + WIDTH,
        };
        (file, space)
    }

    /// The `SignedData` written into `space`, without the zeros after it.
    fn signed_data(file: &[u8], space: &Space) -> SignedData {
        let hex = &file[space.contents.start + 1..space.contents.end - 1];
        let digit = |b: u8| char::from(b).to_digit(16).expect("a hex digit") as u8;
        let bytes: Vec<u8> = hex
            .chunks(2)
            .map(|d| (digit(d[0]) << 4) | digit(d[1]))
            .collect();
        // `SEQUENCE` with a length of two bytes.
        assert_eq!(bytes[..2], [0x30, 0x82]);
        let length = 4 + usize::from(bytes[2]) * 256 + usize::from(bytes[3]);
        assert!(bytes[length..].iter().all(|b| *b == 0));
        let info = ContentInfo::from_der(&bytes[..length]).expect("ContentInfo");
        assert_eq!(info.content_type, rfc5911::ID_SIGNED_DATA);
        info.content.decode_as().expect("SignedData")
    }

    #[tokio::test]
    async fn sealer_without_timestamp_seals() {
        let own = own();
        let key = PrivateKey::from_pkcs8_der(&own.pkcs8).expect("a key");
        let identity = SealIdentity::from_pem(own.pem.as_bytes(), own.key_pem.as_bytes())
            .expect("an identity");
        let sealers = [
            Sealer::without_timestamp(key, vec![own.der.clone()]).expect("a sealer"),
            identity.sealer_without_timestamp().expect("a sealer"),
        ];
        let certificate = Certificate::from_der(&own.der).unwrap();
        let public = certificate.tbs_certificate().subject_public_key_info();
        for sealer in sealers {
            let (mut file, space) = blank(4096);
            sealer.seal(&mut file, &space).await.expect("a seal");

            let data = signed_data(&file, &space);
            assert_eq!(data.signer_infos.0.len(), 1);
            let signer = data.signer_infos.0.get(0).expect("a signer");
            assert_eq!(signer.unsigned_attrs, None);
            let signed = signer.signed_attrs.as_ref().expect("signed attributes");
            let mut covered = file[..space.contents.start].to_vec();
            covered.extend_from_slice(&file[space.contents.end..]);
            let digest = signed
                .iter()
                .find(|a| a.oid == rfc5911::ID_MESSAGE_DIGEST)
                .and_then(|a| a.values.get(0))
                .expect("message-digest");
            assert_eq!(
                digest.decode_as::<OctetString>().unwrap().as_bytes(),
                &Sha256::digest(&covered)[..]
            );
            UnparsedPublicKey::new(
                &ECDSA_P256_SHA256_ASN1,
                public.subject_public_key.raw_bytes(),
            )
            .verify(&signed.to_der().unwrap(), signer.signature.as_bytes())
            .expect("a valid signature");
        }
    }

    #[test]
    fn sealer_without_timestamp_refuses_a_mismatched_key() {
        let (one, other) = (own(), own());
        let key = PrivateKey::from_pkcs8_der(&one.pkcs8).expect("a key");
        assert_eq!(
            Sealer::without_timestamp(key, vec![other.der]).err(),
            Some(SealError::Key)
        );
    }
}
