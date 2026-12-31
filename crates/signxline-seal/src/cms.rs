//! The signature of a seal: detached CMS (RFC 5652) as PAdES wants it (ETSI EN 319 142-1).

use std::fmt;

use cms::cert::IssuerAndSerialNumber;
use cms::content_info::{CmsVersion, ContentInfo};
use cms::signed_data::{EncapsulatedContentInfo, SignerIdentifier, SignerInfo};
use const_oid::ObjectIdentifier;
use const_oid::db::{rfc5911, rfc5912};
use der::asn1::{OctetString, SetOfVec};
use der::{Any, Decode, Encode, Sequence};
use p256::ecdsa::signature::hazmat::PrehashSigner;
use p256::pkcs8::DecodePrivateKey;
use sha2::{Digest, Sha256};
use spki::{AlgorithmIdentifierOwned, DecodePublicKey};
use x509_cert::Certificate;
use x509_cert::attr::Attribute;
use x509_cert::ext::pkix::name::{GeneralName, GeneralNames};
use x509_cert::serial_number::SerialNumber;

use crate::SealError;

/// `id-aa-signingCertificate` (RFC 2634 section 5.4).
#[cfg(feature = "server")]
pub(crate) const SIGNING_CERTIFICATE: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.2.12");
/// `id-aa-signingCertificateV2` (RFC 5035 section 3).
pub(crate) const SIGNING_CERTIFICATE_V2: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.2.47");
/// `id-aa-timeStampToken` (RFC 3161 appendix A).
const TIME_STAMP_TOKEN: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.2.14");

/// A seal key: ECDSA P-256 or P-384. It is wiped from memory when dropped, and its `Debug`
/// output shows only the curve.
#[derive(Clone)]
pub enum PrivateKey {
    P256(p256::ecdsa::SigningKey),
    P384(p384::ecdsa::SigningKey),
}

impl fmt::Debug for PrivateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PrivateKey::P256(_) => "PrivateKey(P-256)",
            PrivateKey::P384(_) => "PrivateKey(P-384)",
        })
    }
}

impl PrivateKey {
    /// Reads an unencrypted PKCS#8 key (DER). Another kind of key than ECDSA P-256 or P-384
    /// gives [`SealError::Key`].
    pub fn from_pkcs8_der(der: &[u8]) -> Result<PrivateKey, SealError> {
        p256::ecdsa::SigningKey::from_pkcs8_der(der)
            .map(PrivateKey::P256)
            .or_else(|_| p384::ecdsa::SigningKey::from_pkcs8_der(der).map(PrivateKey::P384))
            .map_err(|_| SealError::Key)
    }

    /// Whether `certificate` is for this key.
    pub fn matches(&self, certificate: &Certificate) -> bool {
        let spki = certificate.tbs_certificate().subject_public_key_info();
        let Ok(spki) = spki.to_der() else {
            return false;
        };
        match self {
            PrivateKey::P256(key) => p256::ecdsa::VerifyingKey::from_public_key_der(&spki)
                .is_ok_and(|public| public == *key.verifying_key()),
            PrivateKey::P384(key) => p384::ecdsa::VerifyingKey::from_public_key_der(&spki)
                .is_ok_and(|public| public == *key.verifying_key()),
        }
    }

    /// `ecdsa-with-SHA256` over what has the SHA-256 `digest`, for both curves.
    fn sign(&self, digest: &[u8]) -> Result<Vec<u8>, SealError> {
        match self {
            PrivateKey::P256(key) => {
                let signature: Result<p256::ecdsa::DerSignature, _> = key.sign_prehash(digest);
                signature.map(|s| s.as_bytes().to_vec())
            }
            PrivateKey::P384(key) => {
                let signature: Result<p384::ecdsa::DerSignature, _> = key.sign_prehash(digest);
                signature.map(|s| s.as_bytes().to_vec())
            }
        }
        .map_err(|_| SealError::Key)
    }
}

/// `SignedData` (RFC 5652 section 5.1). The type of the crate `cms` decodes each certificate
/// and encodes it anew, which could change its bytes, and with them its hash and signature.
#[derive(Clone, Debug, Sequence)]
pub(crate) struct SignedData {
    pub version: CmsVersion,
    pub digest_algorithms: SetOfVec<AlgorithmIdentifierOwned>,
    pub encap_content_info: EncapsulatedContentInfo,
    #[asn1(
        context_specific = "0",
        tag_mode = "IMPLICIT",
        constructed = "true",
        optional = "true"
    )]
    pub certificates: Option<SetOfVec<Any>>,
    #[asn1(
        context_specific = "1",
        tag_mode = "IMPLICIT",
        constructed = "true",
        optional = "true"
    )]
    pub crls: Option<SetOfVec<Any>>,
    pub signer_infos: SetOfVec<SignerInfo>,
}

/// `IssuerSerial` (RFC 5035 section 5).
#[derive(Clone, Debug, Sequence)]
pub(crate) struct IssuerSerial {
    pub issuer: GeneralNames,
    pub serial_number: SerialNumber,
}

/// `ESSCertIDv2` (RFC 5035 section 4). Without `hash_algorithm` the hash is a SHA-256.
#[derive(Clone, Debug, Sequence)]
pub(crate) struct EssCertIdV2 {
    #[asn1(optional = "true")]
    pub hash_algorithm: Option<AlgorithmIdentifierOwned>,
    pub cert_hash: OctetString,
    #[asn1(optional = "true")]
    pub issuer_serial: Option<IssuerSerial>,
}

/// `SigningCertificateV2` (RFC 5035 section 3).
#[derive(Clone, Debug, Sequence)]
pub(crate) struct SigningCertificateV2 {
    pub certs: Vec<EssCertIdV2>,
    /// `PolicyInformation`, which nothing here reads.
    #[asn1(optional = "true")]
    pub policies: Option<Vec<Any>>,
}

/// An attribute with one value.
fn attribute(oid: ObjectIdentifier, value: Any) -> der::Result<Attribute> {
    Ok(Attribute {
        oid,
        values: SetOfVec::try_from(vec![value])?,
    })
}

/// `signing-certificate-v2` for `certificate`, whose DER is `der`.
fn signing_certificate(certificate: &Certificate, der: &[u8]) -> der::Result<Any> {
    let certificate = certificate.tbs_certificate();
    Any::encode_from(&SigningCertificateV2 {
        certs: vec![EssCertIdV2 {
            hash_algorithm: None,
            cert_hash: OctetString::new(Sha256::digest(der).to_vec())?,
            issuer_serial: Some(IssuerSerial {
                issuer: vec![GeneralName::DirectoryName(certificate.issuer().clone())],
                serial_number: certificate.serial_number().clone(),
            }),
        }],
        policies: None,
    })
}

/// A signature that can still take a timestamp.
pub(crate) struct Signature {
    data: SignedData,
    signer: SignerInfo,
}

impl Signature {
    /// Signs detached content with the SHA-256 `digest`. `chain` is that of
    /// [`Sealer::new`](crate::Sealer::new).
    pub fn new(digest: &[u8], key: &PrivateKey, chain: &[Vec<u8>]) -> Result<Self, SealError> {
        let der = chain.first().ok_or(SealError::Key)?;
        let leaf = Certificate::from_der(der)?;
        // No `signing-time`: PAdES has the time in the PDF's `/M`.
        let attributes = SetOfVec::try_from(vec![
            attribute(
                rfc5911::ID_CONTENT_TYPE,
                Any::encode_from(&rfc5911::ID_DATA)?,
            )?,
            attribute(
                rfc5911::ID_MESSAGE_DIGEST,
                Any::encode_from(&OctetString::new(digest)?)?,
            )?,
            attribute(SIGNING_CERTIFICATE_V2, signing_certificate(&leaf, der)?)?,
        ])?;
        // What is signed is a plain `SET OF`, without the implicit tag that the attributes
        // have in the signature (RFC 5652 section 5.4).
        let value = key.sign(&Sha256::digest(attributes.to_der()?))?;
        let sha256 = AlgorithmIdentifierOwned {
            oid: rfc5912::ID_SHA_256,
            parameters: None,
        };
        let signer = SignerInfo {
            version: CmsVersion::V1,
            sid: SignerIdentifier::IssuerAndSerialNumber(IssuerAndSerialNumber {
                issuer: leaf.tbs_certificate().issuer().clone(),
                serial_number: leaf.tbs_certificate().serial_number().clone(),
            }),
            digest_alg: sha256.clone(),
            signed_attrs: Some(attributes),
            signature_algorithm: AlgorithmIdentifierOwned {
                oid: rfc5912::ECDSA_WITH_SHA_256,
                parameters: None,
            },
            signature: OctetString::new(value)?,
            unsigned_attrs: None,
        };
        let certificates: der::Result<Vec<Any>> = chain.iter().map(|c| Any::from_der(c)).collect();
        let data = SignedData {
            version: CmsVersion::V1,
            digest_algorithms: SetOfVec::try_from(vec![sha256])?,
            encap_content_info: EncapsulatedContentInfo {
                econtent_type: rfc5911::ID_DATA,
                econtent: None,
            },
            certificates: Some(SetOfVec::try_from(certificates?)?),
            crls: None,
            signer_infos: SetOfVec::default(),
        };
        Ok(Signature { data, signer })
    }

    /// The signature value, which a timestamp is made for.
    #[cfg(feature = "server")]
    pub fn value(&self) -> &[u8] {
        self.signer.signature.as_bytes()
    }

    /// The whole `ContentInfo` in DER, with the timestamp `token`.
    pub fn finish(mut self, token: Option<Any>) -> Result<Vec<u8>, SealError> {
        if let Some(token) = token {
            let stamp = attribute(TIME_STAMP_TOKEN, token)?;
            self.signer.unsigned_attrs = Some(SetOfVec::try_from(vec![stamp])?);
        }
        self.data.signer_infos = SetOfVec::try_from(vec![self.signer])?;
        let info = ContentInfo {
            content_type: rfc5911::ID_SIGNED_DATA,
            content: Any::encode_from(&self.data)?,
        };
        Ok(info.to_der()?)
    }
}
