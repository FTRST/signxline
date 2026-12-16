//! RSA public keys of integration keys (Plan 1.2 spec §7.7): a PEM file in,
//! SubjectPublicKeyInfo DER out, with the checks the JWT grant relies on.
//! Only the public half is ever handled here; a private key is refused.

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::PublicKey;
use aws_lc_rs::signature::RsaParameters;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

/// The smallest modulus accepted, in bits.
pub const MIN_MODULUS_BITS: u32 = 2048;

/// The largest modulus accepted, in bits.
pub const MAX_MODULUS_BITS: u32 = 8192;

/// The largest PEM text accepted, in bytes. An 8192-bit public key takes
/// under 1.5 KiB.
pub const MAX_PEM_LEN: usize = 16 * 1024;

/// The DER of the OID rsaEncryption, 1.2.840.113549.1.1.1 (RFC 8017 A.1).
const OID_RSA_ENCRYPTION: &[u8] = &[
    0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01,
];

/// The DER of the OID id-RSASSA-PSS, 1.2.840.113549.1.1.10 (RFC 8017 A.2.3).
const OID_RSASSA_PSS: &[u8] = &[
    0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a,
];

/// The DER of NULL, the parameters of rsaEncryption (RFC 3279 §2.3.1).
const DER_NULL: &[u8] = &[0x05, 0x00];

const TAG_SEQUENCE: u8 = 0x30;
const TAG_BIT_STRING: u8 = 0x03;

/// Why a PEM file was refused. No message repeats the file's bytes.
#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum RsaKeyError {
    #[error("the PEM file is larger than {MAX_PEM_LEN} bytes; give one RSA public key")]
    TooLarge,
    #[error(
        "this is a private key; give the public key only \
         (for example \"openssl pkey -in key.pem -pubout\"), never the private key"
    )]
    PrivateKey,
    #[error(
        "no PEM block found; give an RSA public key in PEM form \
         (\"-----BEGIN PUBLIC KEY-----\" or \"-----BEGIN RSA PUBLIC KEY-----\")"
    )]
    NoBlock,
    #[error("the PEM file holds more than one block; give exactly one RSA public key")]
    MultipleBlocks,
    #[error(
        "the PEM block is not a public key; give \"-----BEGIN PUBLIC KEY-----\" \
         or \"-----BEGIN RSA PUBLIC KEY-----\""
    )]
    UnsupportedBlock,
    #[error("the PEM block is malformed: {0}")]
    Malformed(&'static str),
    #[error("the PEM block's body is not valid base64")]
    Base64,
    #[error("the key is an RSASSA-PSS key; give an RSA key with the rsaEncryption algorithm")]
    Pss,
    #[error("the key is not an RSA key (its algorithm is not rsaEncryption)")]
    NotRsa,
    #[error("the key is not a valid RSA public key")]
    Invalid,
    #[error(
        "the RSA modulus has {bits} bits; signxline accepts {MIN_MODULUS_BITS} to \
         {MAX_MODULUS_BITS} bits"
    )]
    Size { bits: u32 },
}

/// The two PEM blocks accepted.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    /// `PUBLIC KEY`: a SubjectPublicKeyInfo (RFC 7468 §13).
    Spki,
    /// `RSA PUBLIC KEY`: a PKCS#1 RSAPublicKey (RFC 8017 A.1.1).
    Pkcs1,
}

const BEGIN: &str = "-----BEGIN ";
const END: &str = "-----END ";
const DASHES: &str = "-----";

/// Parses a PEM file that holds exactly one RSA public key, as
/// `-----BEGIN PUBLIC KEY-----` (SubjectPublicKeyInfo) or
/// `-----BEGIN RSA PUBLIC KEY-----` (PKCS#1, wrapped into a
/// SubjectPublicKeyInfo here), and returns its SubjectPublicKeyInfo DER.
///
/// Refused: any private key block (checked first, over every block of the
/// file); any other block; no block, or more than one; text outside the
/// block; bad base64; a SubjectPublicKeyInfo whose algorithm is not
/// rsaEncryption with NULL parameters (an id-RSASSA-PSS key included); a key
/// aws-lc-rs does not parse; a modulus outside [`MIN_MODULUS_BITS`] to
/// [`MAX_MODULUS_BITS`]. The size is measured here: parsing alone does not
/// check it.
pub fn parse_public_pem(pem: &str) -> Result<Vec<u8>, RsaKeyError> {
    if pem.len() > MAX_PEM_LEN {
        return Err(RsaKeyError::TooLarge);
    }
    let lines: Vec<&str> = pem.lines().map(str::trim).collect();

    // A private key anywhere in the file is named as such, before any other
    // check, so that the message tells the user what went wrong.
    if lines
        .iter()
        .any(|l| l.starts_with(BEGIN) && l.contains("PRIVATE KEY"))
    {
        return Err(RsaKeyError::PrivateKey);
    }
    let labels: Vec<&str> = lines.iter().filter_map(|l| begin_label(l)).collect();
    let label = match labels.as_slice() {
        [] => return Err(RsaKeyError::NoBlock),
        [one] => *one,
        _ => return Err(RsaKeyError::MultipleBlocks),
    };
    let block = match label {
        "PUBLIC KEY" => Block::Spki,
        "RSA PUBLIC KEY" => Block::Pkcs1,
        _ => return Err(RsaKeyError::UnsupportedBlock),
    };

    let der = block_body(&lines, label)?;
    let spki = match block {
        Block::Spki => der,
        Block::Pkcs1 => wrap_pkcs1(&der),
    };
    check_algorithm(&spki)?;

    let key = PublicKey::from_der(&spki).map_err(|_| RsaKeyError::Invalid)?;
    // `PublicKey::as_ref` is the PKCS#1 RSAPublicKey, which is what
    // `public_modulus_len` reads; it returns bits.
    let modulus = RsaParameters::public_modulus_len(key.as_ref());
    let bits = modulus.map_err(|_| RsaKeyError::Invalid)?;
    if !(MIN_MODULUS_BITS..=MAX_MODULUS_BITS).contains(&bits) {
        return Err(RsaKeyError::Size { bits });
    }
    let out = key.as_der().map_err(|_| RsaKeyError::Invalid)?;
    Ok(out.as_ref().to_vec())
}

/// The label of a `-----BEGIN <label>-----` line.
fn begin_label(line: &str) -> Option<&str> {
    line.strip_prefix(BEGIN)?.strip_suffix(DASHES)
}

/// The decoded body of the one block labelled `label`. Only empty lines may
/// stand outside it.
fn block_body(lines: &[&str], label: &str) -> Result<Vec<u8>, RsaKeyError> {
    let begin = lines
        .iter()
        .position(|l| begin_label(l) == Some(label))
        .ok_or(RsaKeyError::NoBlock)?;
    let end_line = format!("{END}{label}{DASHES}");
    let end = lines[begin + 1..]
        .iter()
        .position(|l| *l == end_line)
        .map(|i| begin + 1 + i)
        .ok_or(RsaKeyError::Malformed("no matching END line"))?;
    let mut outside = lines[..begin].iter().chain(&lines[end + 1..]);
    if outside.any(|l| !l.is_empty()) {
        return Err(RsaKeyError::Malformed("text outside the PEM block"));
    }
    let body: String = lines[begin + 1..end].concat();
    if body.is_empty() {
        return Err(RsaKeyError::Malformed("the block is empty"));
    }
    STANDARD.decode(body).map_err(|_| RsaKeyError::Base64)
}

/// Checks that `spki` is one DER SEQUENCE holding an AlgorithmIdentifier
/// of rsaEncryption with NULL parameters and a BIT STRING with no unused
/// bits, and nothing after it.
fn check_algorithm(spki: &[u8]) -> Result<(), RsaKeyError> {
    let (outer, rest) = der_element(spki, TAG_SEQUENCE)?;
    if !rest.is_empty() {
        return Err(RsaKeyError::Invalid);
    }
    let (algorithm, rest) = der_element(outer, TAG_SEQUENCE)?;
    let (bits, rest) = der_element(rest, TAG_BIT_STRING)?;
    if !rest.is_empty() || bits.first() != Some(&0) {
        return Err(RsaKeyError::Invalid);
    }
    if algorithm.starts_with(OID_RSASSA_PSS) {
        return Err(RsaKeyError::Pss);
    }
    match algorithm.strip_prefix(OID_RSA_ENCRYPTION) {
        Some(params) if params == DER_NULL => Ok(()),
        Some(_) => Err(RsaKeyError::Invalid),
        None => Err(RsaKeyError::NotRsa),
    }
}

/// Reads one DER element with tag `tag` from the start of `input`: its
/// contents and what follows it. Lengths of up to three bytes are read
/// (enough for [`MAX_PEM_LEN`]).
fn der_element(input: &[u8], tag: u8) -> Result<(&[u8], &[u8]), RsaKeyError> {
    let (&found, rest) = input.split_first().ok_or(RsaKeyError::Invalid)?;
    if found != tag {
        return Err(RsaKeyError::Invalid);
    }
    let (&first, rest) = rest.split_first().ok_or(RsaKeyError::Invalid)?;
    let (len, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let n = usize::from(first & 0x7f);
        if n == 0 || n > 3 || rest.len() < n {
            return Err(RsaKeyError::Invalid);
        }
        let (len_bytes, rest) = rest.split_at(n);
        let len = len_bytes
            .iter()
            .fold(0usize, |acc, &b| (acc << 8) | usize::from(b));
        (len, rest)
    };
    if rest.len() < len {
        return Err(RsaKeyError::Invalid);
    }
    Ok(rest.split_at(len))
}

/// A DER length.
fn der_len(len: usize, out: &mut Vec<u8>) {
    if len < 0x80 {
        // Below 0x80, so it fits a byte.
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let skip = bytes.iter().take_while(|&&b| b == 0).count();
        let significant = &bytes[skip..];
        // At most size_of::<usize>() bytes, so it fits the low seven bits.
        out.push(0x80 | significant.len() as u8);
        out.extend_from_slice(significant);
    }
}

/// A DER element with `tag` and `contents`.
fn der_wrap(tag: u8, contents: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(contents.len() + 6);
    out.push(tag);
    der_len(contents.len(), &mut out);
    out.extend_from_slice(contents);
    out
}

/// The SubjectPublicKeyInfo of a PKCS#1 RSAPublicKey: algorithm
/// rsaEncryption with NULL parameters (RFC 3279 §2.3.1), the key in a BIT
/// STRING with no unused bits. Whether `pkcs1` is a valid key is checked
/// when the result is parsed.
fn wrap_pkcs1(pkcs1: &[u8]) -> Vec<u8> {
    let mut algorithm = Vec::with_capacity(OID_RSA_ENCRYPTION.len() + DER_NULL.len());
    algorithm.extend_from_slice(OID_RSA_ENCRYPTION);
    algorithm.extend_from_slice(DER_NULL);
    let mut bits = Vec::with_capacity(pkcs1.len() + 1);
    bits.push(0);
    bits.extend_from_slice(pkcs1);
    let mut body = der_wrap(TAG_SEQUENCE, &algorithm);
    body.extend_from_slice(&der_wrap(TAG_BIT_STRING, &bits));
    der_wrap(TAG_SEQUENCE, &body)
}
