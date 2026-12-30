//! The personal seal key (Plan 4.2 spec §6.1 and §6.2): one ECDSA key with its
//! certificate, made here or imported.
//!
//! It is kept as a PKCS#12 file with a passphrase that the person chooses, which
//! the app asks for each time and never stores. The certificates are beside it as
//! PEM, so that the settings can show them without the passphrase. No error here
//! names a file or shows anything of a key, a name or a passphrase.

use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use der::asn1::{GeneralizedTime, Ia5String, OctetString, UtcTime};
use der::oid::{AssociatedOid, ObjectIdentifier};
use der::pem::{LineEnding, encode_string};
use der::{Any, Decode, Encode, Tag};
use p12_keystore::{
    EncryptionAlgorithm, KeyStore, KeyStoreEntry, MacAlgorithm, Pkcs12Archive, PrivateKeyChain,
};
use p256::ecdsa::{DerSignature, SigningKey};
use p256::elliptic_curve::Generate;
use p256::pkcs8::EncodePrivateKey;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use same_file::Handle;
use serde::{Deserialize, Serialize};
use signxline_seal::{OperatorError, PrivateKey, SealIdentity};
use time::{Duration, OffsetDateTime};
use x509_cert::attr::AttributeTypeAndValue;
use x509_cert::builder::profile::BuilderProfile;
use x509_cert::builder::{self, Builder, CertificateBuilder};
use x509_cert::certificate::TbsCertificate;
use x509_cert::ext::Extension;
use x509_cert::ext::pkix::name::GeneralName;
use x509_cert::ext::pkix::{BasicConstraints, KeyUsage, KeyUsages, SubjectAltName};
use x509_cert::name::{Name, RdnSequence, RelativeDistinguishedName};
use x509_cert::serial_number::SerialNumber;
use x509_cert::spki::SubjectPublicKeyInfoRef;
use x509_cert::time::{Time, Validity};
use x509_cert::{Certificate, SubjectPublicKeyInfo};
use zeroize::Zeroizing;

use crate::commands::one_line;
use crate::document::open_regular;
use crate::save::{Mode, look_at, write_atomically};

/// The key and its certificates, encrypted.
const P12: &str = "seal-key.p12";
/// The certificates alone, which aren't secret.
const PEM: &str = "seal-key.pem";

/// The fewest characters of the passphrase for a new file.
pub(crate) const MIN_PASSPHRASE: usize = 10;
/// How often the passphrase is hashed, each of the three times that a file needs
/// it: for the MAC, the certificates and the key. `p12-keystore` reads at most
/// 1,000,000.
const ITERATIONS: u32 = 600_000;
/// The most bytes of a file with a key or with certificates.
const MAX_FILE: u64 = 1024 * 1024;
/// The most certificates of a file to import. Finding the authorities compares
/// each with the others.
const MAX_CERTIFICATES: usize = 32;
/// The most bytes of the key's certificates together. They go into each seal, and
/// the space for one has at most 128 KiB, of which 16 are for the rest.
const MAX_CHAIN: usize = 112 * 1024;
/// The name of the key inside the PKCS#12 file.
const ALIAS: &str = "signxline seal key";

/// The most characters of a name in a new certificate (RFC 5280 appendix A.1).
const MAX_NAME: usize = 64;
/// The most bytes of an email address in a new certificate (the same).
const MAX_EMAIL: usize = 255;
/// The most characters of a name that the page gets.
const MAX_SHOWN: usize = 200;

/// A certificate starts this long before now, so that a clock that is a little
/// behind doesn't take it for too new.
const CERTIFICATE_AGE: Duration = Duration::HOUR;
/// Three years.
const LIFETIME: Duration = Duration::days(3 * 365);

const COMMON_NAME: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.4.3");
const EMAIL_ADDRESS: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.1");

// ---------------------------------------------------------- what the page gets

/// A passphrase that the person typed. It is wiped when it is dropped.
#[derive(Deserialize)]
#[serde(from = "String")]
pub(crate) struct Passphrase(Zeroizing<String>);

impl From<String> for Passphrase {
    fn from(text: String) -> Self {
        Self(Zeroizing::new(text))
    }
}

/// Not even how long it is.
impl fmt::Debug for Passphrase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Passphrase")
    }
}

impl Passphrase {
    fn text(&self) -> &str {
        &self.0
    }

    /// Whether a new file can have it.
    pub(crate) fn check_new(&self) -> Result<(), KeyError> {
        if self.text().chars().count() < MIN_PASSPHRASE {
            return Err(KeyError::TooShort);
        }
        // PKCS#12 takes it in UTF-16 without surrogates for the MAC, so a file can't
        // be written with a character above that range.
        let is_bad = |c: char| c.is_control() || u32::from(c) > 0xFFFF;
        if self.text().chars().any(is_bad) {
            return Err(KeyError::BadPassphrase);
        }
        Ok(())
    }
}

/// What became of a request that the person can cancel, or that needs a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum KeyOutcome {
    Done,
    /// The person chose no file.
    Cancelled,
    NoKey,
}

/// What the page shows of the key. `src/api.ts` has the same names.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SealKeyInfo {
    subject: String,
    issuer: String,
    #[serde(with = "time::serde::rfc3339")]
    not_after: OffsetDateTime,
    self_signed: bool,
}

impl SealKeyInfo {
    fn of(certificate: &[u8]) -> der::Result<Self> {
        let certificate = Certificate::from_der(certificate)?;
        let content = certificate.tbs_certificate();
        let not_after = content.validity().not_after.to_unix_duration();
        Ok(Self {
            subject: shown(content.subject()),
            issuer: shown(content.issuer()),
            not_after: OffsetDateTime::UNIX_EPOCH + not_after,
            self_signed: content.subject() == content.issuer(),
        })
    }
}

/// The common name, or all of the name if it has none.
fn shown(name: &Name) -> String {
    let common = name.common_name().ok().flatten();
    let text = common.map_or_else(|| name.to_string(), |common| common.value().into_owned());
    one_line(&text, MAX_SHOWN)
}

/// One variant for each message that the person can get. The display form is the
/// name only, so it can be logged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum KeyError {
    #[error("NoKey")]
    NoKey,
    /// Or the file is damaged, or protected in a way that the app can't read: it
    /// can't tell these apart.
    #[error("WrongPassphrase")]
    WrongPassphrase,
    #[error("TooShort")]
    TooShort,
    /// It has a control character, or one that a PKCS#12 file can't take.
    #[error("BadPassphrase")]
    BadPassphrase,
    #[error("BadName")]
    BadName,
    #[error("BadEmail")]
    BadEmail,
    #[error("Expired")]
    Expired,
    #[error("NotYetValid")]
    NotYetValid,
    #[error("RsaNotSupported")]
    RsaNotSupported,
    /// There is no key with its certificate in the file that can seal.
    #[error("Unusable")]
    Unusable,
    /// The file with the certificates was missing, or they weren't those of the key, or
    /// the key is another one than `info` answered last. So the person hasn't seen whose
    /// key it is. The file is right now.
    #[error("OtherCertificate")]
    OtherCertificate,
    /// The person chose the file in which the app itself keeps the key.
    #[error("IsOwnFile")]
    IsOwnFile,
    /// The person chose the file of the document that is open or being opened.
    #[error("IsOriginal")]
    IsOriginal,
    /// A file can't be read or written.
    #[error("Io")]
    Io,
}

/// The error itself isn't kept, because it could name an authority.
impl From<OperatorError> for KeyError {
    fn from(error: OperatorError) -> Self {
        match error {
            OperatorError::Pkcs12 => Self::WrongPassphrase,
            OperatorError::Rsa => Self::RsaNotSupported,
            OperatorError::Expired(_) => Self::Expired,
            OperatorError::NotYetValid(_) => Self::NotYetValid,
            OperatorError::NoCertificate
            | OperatorError::NoKey
            | OperatorError::KeyCount(_)
            | OperatorError::WrongKind
            | OperatorError::Mismatch
            | OperatorError::NotForSigning
            | OperatorError::WrongIssuer(_) => Self::Unusable,
        }
    }
}

// ----------------------------------------------------------------- the key

/// The seal key in the app's data folder. There is one at a time.
pub(crate) struct SealKeys {
    /// `None` if the system names no such folder.
    dir: Option<PathBuf>,
    /// Held for as long as one call works with the two files, so that they stay a
    /// pair.
    lock: Mutex<Shown>,
}

/// What `info` answered last, which is what the page shows. Another instance of the app
/// can have replaced the key since.
enum Shown {
    /// Nobody has asked yet. The page does at its start.
    NotAsked,
    /// No certificate: there was no key, or its certificate couldn't be read.
    Nothing,
    /// The certificates as they were in the file.
    Certificates(Vec<u8>),
}

impl SealKeys {
    pub(crate) fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            lock: Mutex::new(Shown::NotAsked),
        }
    }

    fn locked(&self) -> Result<(&Path, MutexGuard<'_, Shown>), KeyError> {
        let dir = self.dir.as_deref().ok_or(KeyError::Io)?;
        let guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        Ok((dir, guard))
    }

    /// `None` if there is no key. If there is one but not its certificate, that is
    /// an error, so that the page can still offer to replace or delete it.
    pub(crate) fn info(&self) -> Result<Option<SealKeyInfo>, KeyError> {
        let Ok((dir, mut shown)) = self.locked() else {
            return Ok(None);
        };
        *shown = Shown::Nothing;
        if !dir.join(P12).is_file() {
            return Ok(None);
        }
        let pem = read_small(&dir.join(PEM)).map_err(|_| KeyError::Unusable)?;
        let own = CertificateDer::from_pem_slice(&pem).map_err(|_| KeyError::Unusable)?;
        let info = SealKeyInfo::of(&own).map_err(|_| KeyError::Unusable)?;
        *shown = Shown::Certificates(pem.to_vec());
        Ok(Some(info))
    }

    pub(crate) fn has_key(&self) -> bool {
        self.locked()
            .is_ok_and(|(dir, _guard)| dir.join(P12).is_file())
    }

    /// Makes a key and a certificate that it signs itself. They replace what was
    /// there.
    pub(crate) fn make(
        &self,
        name: &str,
        email: Option<&str>,
        passphrase: &Passphrase,
        now: OffsetDateTime,
    ) -> Result<(), KeyError> {
        passphrase.check_new()?;
        check_name(name)?;
        email.map_or(Ok(()), check_email)?;
        let (dir, _guard) = self.locked()?;

        let key = SigningKey::generate();
        let certificate = self_signed(name, email, &key, now).map_err(|_| KeyError::Unusable)?;
        // Wiped when it is dropped.
        let key = key.to_pkcs8_der().map_err(|_| KeyError::Unusable)?;
        store(dir, key.as_bytes(), &[certificate], passphrase)
    }

    /// Takes the key and its certificates from a PKCS#12 or PEM file. They replace
    /// what was there. `file_password` is that of the file, which a PEM file
    /// doesn't have, and `passphrase` the one that the key gets here.
    pub(crate) fn import(
        &self,
        file: &Path,
        file_password: &Passphrase,
        passphrase: &Passphrase,
        now: OffsetDateTime,
    ) -> Result<(), KeyError> {
        passphrase.check_new()?;
        let (dir, _guard) = self.locked()?;

        let bytes = read_small(file)?;
        // What PKCS#12 begins with, a `SEQUENCE`.
        let (identity, key) = if bytes.first() == Some(&0x30) {
            from_pkcs12(&bytes, file_password)?
        } else {
            from_pem(&bytes)?
        };
        identity.check_validity(now)?;
        // The identity doesn't give its key away, so the one that is stored was read
        // beside it, and must be the same.
        if !belongs(&key, &identity) {
            return Err(KeyError::Unusable);
        }
        if identity.chain().iter().map(Vec::len).sum::<usize>() > MAX_CHAIN {
            return Err(KeyError::Unusable);
        }
        store(dir, &key, identity.chain(), passphrase)
    }

    /// Copies the PKCS#12 file as it is, so the copy has the same passphrase.
    /// `is_open` tells whether a file is that of a document. It is asked last, right
    /// before the target is written: waiting for the lock can take a while, and the
    /// person can open a document meanwhile.
    pub(crate) fn export_unless(
        &self,
        target: &Path,
        is_open: impl FnOnce(&Handle) -> bool,
    ) -> Result<(), KeyError> {
        let (dir, _guard) = self.locked()?;
        let bytes = read_key(dir)?;
        let look = |path: &Path| look_at(path).map_err(|_| KeyError::Io);
        // This also closes the files, which Windows may not replace while they are
        // open.
        if let Some(found) = look(target)? {
            for own in [P12, PEM] {
                if look(&dir.join(own))?.is_some_and(|own| own == found) {
                    return Err(KeyError::IsOwnFile);
                }
            }
            if is_open(&found) {
                return Err(KeyError::IsOriginal);
            }
        } else if is_own_place(dir, target) {
            return Err(KeyError::IsOwnFile);
        }
        write(target, &bytes)
    }

    /// Deletes both files, the key first: without it, the certificates mean
    /// nothing.
    pub(crate) fn delete(&self) -> Result<KeyOutcome, KeyError> {
        let (dir, _guard) = self.locked()?;
        let was_there = remove(&dir.join(P12))?;
        remove(&dir.join(PEM))?;
        Ok(if was_there {
            KeyOutcome::Done
        } else {
            KeyOutcome::NoKey
        })
    }

    /// Whether a target is one of the key's own two files, or the place of one that isn't
    /// there. `found` is the file at the target.
    pub(crate) fn is_own_file(&self, target: &Path, found: Option<&Handle>) -> bool {
        let Ok((dir, _guard)) = self.locked() else {
            return false;
        };
        // An own file that can't be opened stops no copy: it can only be reached by its
        // own path then, because the target could be opened.
        let is_same = |found: &Handle| {
            [P12, PEM].iter().any(|own| {
                let own = look_at(&dir.join(own));
                own.is_ok_and(|own| own.is_some_and(|own| own == *found))
            })
        };
        is_own_place(dir, target) || found.is_some_and(is_same)
    }

    /// The key, ready to seal. It must be valid now, and the certificates in the file
    /// and those that `info` answered last must be its own.
    pub(crate) fn unlock(
        &self,
        passphrase: &Passphrase,
        now: OffsetDateTime,
    ) -> Result<SealIdentity, KeyError> {
        let (dir, shown) = self.locked()?;
        let identity = SealIdentity::from_pkcs12(&read_key(dir)?, passphrase.text())?;
        // Anyone could change the certificates, which have no passphrase, and two
        // instances of the app can replace the key at once. The settings must show the
        // key that really seals, also if it has expired.
        let pem = to_pem(identity.chain())?;
        let path = dir.join(PEM);
        let is_right = read_small(&path).is_ok_and(|found| found.as_slice() == pem.as_bytes());
        if !is_right {
            write(&path, pem.as_bytes())?;
        }
        identity.check_validity(now)?;
        // The person agreed to a seal with what was shown, so they are asked again.
        let was_shown = match &*shown {
            Shown::NotAsked => true,
            Shown::Nothing => false,
            Shown::Certificates(found) => found.as_slice() == pem.as_bytes(),
        };
        if !(is_right && was_shown) {
            return Err(KeyError::OtherCertificate);
        }
        Ok(identity)
    }
}

// ----------------------------------------------------------- the certificate

fn check_name(name: &str) -> Result<(), KeyError> {
    let is_good = name.chars().count() <= MAX_NAME
        && !name.trim().is_empty()
        && !name.chars().any(char::is_control);
    is_good.then_some(()).ok_or(KeyError::BadName)
}

/// Only what a certificate can hold. Whether there is such an address is for the
/// person to know.
fn check_email(email: &str) -> Result<(), KeyError> {
    let has_two_parts = email
        .split_once('@')
        .is_some_and(|(user, host)| !user.is_empty() && !host.is_empty() && !host.contains('@'));
    let is_good =
        has_two_parts && email.len() <= MAX_EMAIL && email.bytes().all(|b| b.is_ascii_graphic());
    is_good.then_some(()).ok_or(KeyError::BadEmail)
}

/// Made from the values and not from a text that has to be parsed: in that, a
/// comma or a plus sign would begin another part of the name.
fn subject(name: &str, email: Option<&str>) -> der::Result<Name> {
    let mut parts = vec![(COMMON_NAME, Any::new(Tag::Utf8String, name.as_bytes())?)];
    if let Some(email) = email {
        parts.push((EMAIL_ADDRESS, Any::new(Tag::Ia5String, email.as_bytes())?));
    }
    let mut names = RdnSequence::default();
    for (oid, value) in parts {
        let part = vec![AttributeTypeAndValue { oid, value }];
        names.push(RelativeDistinguishedName::try_from(part)?);
    }
    // The crate has no other way from one to the other.
    Name::from_der(&names.to_der()?)
}

/// Exactly this name, as subject and issuer, and these extensions.
struct SelfSigned {
    name: Name,
    extensions: Vec<Extension>,
}

impl BuilderProfile for SelfSigned {
    fn get_issuer(&self, _subject: &Name) -> Name {
        self.name.clone()
    }

    fn get_subject(&self) -> Name {
        self.name.clone()
    }

    fn build_extensions(
        &self,
        _spk: SubjectPublicKeyInfoRef<'_>,
        _issuer_spk: SubjectPublicKeyInfoRef<'_>,
        _tbs: &TbsCertificate,
    ) -> builder::Result<Vec<Extension>> {
        Ok(self.extensions.clone())
    }
}

fn extension<T: AssociatedOid + Encode>(value: &T, critical: bool) -> der::Result<Extension> {
    Ok(Extension {
        extn_id: T::OID,
        critical,
        extn_value: OctetString::new(value.to_der()?)?,
    })
}

/// In two digits of the year up to 2049 (RFC 5280 section 4.1.2.5).
fn x509_time(time: OffsetDateTime) -> der::Result<Time> {
    let seconds = u64::try_from(time.unix_timestamp())?;
    let since = std::time::Duration::from_secs(seconds);
    Ok(if time.year() < 2050 {
        Time::UtcTime(UtcTime::from_unix_duration(since)?)
    } else {
        Time::GeneralTime(GeneralizedTime::from_unix_duration(since)?)
    })
}

/// A certificate for `key`, signed with it.
fn self_signed(
    name: &str,
    email: Option<&str>,
    key: &SigningKey,
    now: OffsetDateTime,
) -> builder::Result<Vec<u8>> {
    let constraints = BasicConstraints {
        ca: false,
        path_len_constraint: None,
    };
    let usage = KeyUsage(KeyUsages::DigitalSignature | KeyUsages::NonRepudiation);
    let mut extensions = vec![extension(&constraints, true)?, extension(&usage, true)?];
    // A new certificate must have the address here (RFC 5280 section 4.1.2.6). It is
    // in the subject too, because that is what viewers show.
    if let Some(email) = email {
        let address = GeneralName::Rfc822Name(Ia5String::new(email)?);
        extensions.push(extension(&SubjectAltName(vec![address]), false)?);
    }
    // The first two bits are 01, so that every number is positive and has the same
    // length.
    let mut serial: [u8; 16] = rand::random();
    serial[0] = serial[0] & 0x3F | 0x40;
    let serial = SerialNumber::new(&serial)?;
    let not_before = now - CERTIFICATE_AGE;
    let not_after = not_before + LIFETIME;
    let validity = Validity::new(x509_time(not_before)?, x509_time(not_after)?);
    let public = SubjectPublicKeyInfo::from_key(key.verifying_key())?;
    let profile = SelfSigned {
        name: subject(name, email)?,
        extensions,
    };
    let certificate = CertificateBuilder::new(profile, serial, validity, public)?
        .build::<_, DerSignature>(key)?;
    Ok(certificate.to_der()?)
}

// ---------------------------------------------------------- the file to import

/// The key as PKCS#8.
type Key = Zeroizing<Vec<u8>>;

fn from_pkcs12(file: &[u8], password: &Passphrase) -> Result<(SealIdentity, Key), KeyError> {
    let archive =
        Pkcs12Archive::from_pkcs12(file, password.text()).map_err(|_| KeyError::WrongPassphrase)?;
    check_count(archive.certs.len())?;
    let [found] = archive.keys.as_slice() else {
        return Err(KeyError::Unusable);
    };
    let key = Zeroizing::new(found.key.as_der().to_vec());
    // Its own copy of the key isn't wiped, so it goes at once.
    drop(archive);
    let identity = SealIdentity::from_pkcs12(file, password.text())?;
    Ok((identity, key))
}

fn check_count(certificates: usize) -> Result<(), KeyError> {
    let is_good = certificates <= MAX_CERTIFICATES;
    is_good.then_some(()).ok_or(KeyError::Unusable)
}

fn from_pem(file: &[u8]) -> Result<(SealIdentity, Key), KeyError> {
    let certificates = CertificateDer::pem_slice_iter(file);
    check_count(certificates.take(MAX_CERTIFICATES + 1).count())?;
    let identity = SealIdentity::from_pem(file, file)?;
    let found = PrivateKeyDer::from_pem_slice(file).map_err(|_| KeyError::Unusable)?;
    let found = Zeroizing::new(found);
    let key = match &*found {
        PrivateKeyDer::Pkcs8(key) => Zeroizing::new(key.secret_pkcs8_der().to_vec()),
        PrivateKeyDer::Sec1(key) => from_sec1(key.secret_sec1_der())?,
        // The identity takes no other.
        _ => return Err(KeyError::Unusable),
    };
    Ok((identity, key))
}

/// Reads the older format, `EC PRIVATE KEY`.
fn from_sec1(der: &[u8]) -> Result<Key, KeyError> {
    let pkcs8 = p256::SecretKey::from_sec1_der(der)
        .map(|key| key.to_pkcs8_der())
        .or_else(|_| p384::SecretKey::from_sec1_der(der).map(|key| key.to_pkcs8_der()));
    match pkcs8 {
        Ok(Ok(key)) => Ok(key.to_bytes()),
        _ => Err(KeyError::Unusable),
    }
}

/// Whether this is the key of the identity's own certificate.
fn belongs(key: &[u8], identity: &SealIdentity) -> bool {
    let own = identity.chain().first();
    let own = own.and_then(|der| Certificate::from_der(der).ok());
    let key = PrivateKey::from_pkcs8_der(key).ok();
    own.zip(key).is_some_and(|(own, key)| key.matches(&own))
}

// --------------------------------------------------------------- the files

/// Puts a key (PKCS#8) and its certificates in the place of those that are there. If
/// that fails, the key that was there is still the one.
fn store(
    dir: &Path,
    key: &[u8],
    chain: &[Vec<u8>],
    passphrase: &Passphrase,
) -> Result<(), KeyError> {
    let file = to_pkcs12(key, chain, passphrase).map_err(|_| KeyError::Unusable)?;
    // The key that is there may be the only copy, so the new one must be good
    // before it goes.
    let read = SealIdentity::from_pkcs12(&file, passphrase.text());
    if !read.is_ok_and(|identity| identity.chain() == chain) {
        return Err(KeyError::Unusable);
    }
    let pem = to_pem(chain)?;
    fs::create_dir_all(dir).map_err(|_| KeyError::Io)?;
    let path = dir.join(PEM);
    let before = read_small(&path).ok();
    write(&path, pem.as_bytes())?;
    // The key comes last: once it is replaced, nothing can fail any more.
    write(&dir.join(P12), &file).inspect_err(|_| {
        // If this fails as well, `unlock` writes the right certificates again.
        let is_back = before.is_some_and(|before| write(&path, &before).is_ok());
        if !is_back {
            let _ = remove(&path);
        }
    })
}

/// Whether this path is that of one of the two files, which needn't be there.
/// Some file systems take capitals for the same name.
fn is_own_place(dir: &Path, target: &Path) -> bool {
    let is_own_name = |name: &OsStr| [P12, PEM].iter().any(|own| name.eq_ignore_ascii_case(own));
    target.file_name().is_some_and(is_own_name)
        && target
            .parent()
            .is_some_and(|folder| same_file::is_same_file(folder, dir).unwrap_or(false))
}

fn to_pkcs12(
    key: &[u8],
    chain: &[Vec<u8>],
    passphrase: &Passphrase,
) -> p12_keystore::Result<Vec<u8>> {
    let key = p12_keystore::PrivateKey::from_der(key)?;
    let mut certificates = Vec::new();
    for der in chain {
        certificates.push(p12_keystore::Certificate::from_der(der)?);
    }
    let entry = PrivateKeyChain::new(vec![1_u8], key, certificates);
    let mut store = KeyStore::new();
    store.add_entry(ALIAS, KeyStoreEntry::PrivateKeyChain(entry));
    store
        .writer(passphrase.text())
        .encryption_algorithm(EncryptionAlgorithm::PbeWithHmacSha256AndAes256)
        .encryption_iterations(ITERATIONS)
        .mac_algorithm(MacAlgorithm::HmacSha256)
        .mac_iterations(ITERATIONS)
        .write()
}

fn to_pem(chain: &[Vec<u8>]) -> Result<String, KeyError> {
    let blocks = chain
        .iter()
        .map(|der| encode_string("CERTIFICATE", LineEnding::LF, der));
    blocks
        .collect::<Result<_, _>>()
        .map_err(|_| KeyError::Unusable)
}

/// The PKCS#12 file as it is.
fn read_key(dir: &Path) -> Result<Zeroizing<Vec<u8>>, KeyError> {
    let path = dir.join(P12);
    if path.is_file() {
        read_small(&path)
    } else {
        Err(KeyError::NoKey)
    }
}

/// All of a file. One that is too large can't be what the app looks for. It is
/// wiped when it is dropped, because a PEM file has the key as it is.
fn read_small(path: &Path) -> Result<Zeroizing<Vec<u8>>, KeyError> {
    let file = open_regular(path).map_err(|_| KeyError::Io)?;
    let length = file.metadata().map_err(|_| KeyError::Io)?.len();
    if length > MAX_FILE {
        return Err(KeyError::Unusable);
    }
    // With room for all of it, because a buffer that grows leaves its old bytes
    // behind.
    let mut bytes = Zeroizing::new(Vec::<u8>::with_capacity(length as usize + 1));
    // It can grow while it is read.
    let mut file = file.take(MAX_FILE + 1);
    file.read_to_end(&mut bytes).map_err(|_| KeyError::Io)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(KeyError::Unusable);
    }
    Ok(bytes)
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), KeyError> {
    write_atomically(path, bytes, Mode::Private).map_err(|_| KeyError::Io)
}

/// Returns whether the file was there.
fn remove(path: &Path) -> Result<bool, KeyError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(KeyError::Io),
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::sync::LazyLock;

    use der::{Reader, SliceReader, Tagged};
    use p256::pkcs8::DecodePrivateKey;
    use rcgen::{
        CertificateParams, CustomExtension, DistinguishedName, DnType, IsCa, Issuer, KeyPair,
        PKCS_ECDSA_P256_SHA256, PKCS_ECDSA_P384_SHA384, PKCS_RSA_SHA256, SignatureAlgorithm,
    };
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;
    use crate::log;

    const NAME: &str = "Zoë Test";
    const EMAIL: &str = "zoe@example.com";
    const PASSPHRASE: &str = "a phrase for tests";
    /// For a key that takes the place of another.
    const OTHER: &str = "another phrase for tests";
    /// Of the files to import.
    const FILE_PASSWORD: &str = "of the file";

    /// 2027-01-15T08:00:00Z.
    const NOW: i64 = 1_800_000_000;

    fn now() -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(NOW).unwrap()
    }

    fn phrase(text: &str) -> Passphrase {
        text.to_owned().into()
    }

    // ----------------------------------------------------------- the folder

    /// What is in the two files, `None` for one that isn't there.
    type Files = [Option<Vec<u8>>; 2];

    /// A data folder, which isn't there before the first key.
    struct Folder {
        dir: TempDir,
        data: PathBuf,
        keys: SealKeys,
    }

    /// The files of one key, made once, because that takes time.
    static OWN: LazyLock<Files> = LazyLock::new(|| {
        let folder = Folder::empty();
        let passphrase = phrase(PASSPHRASE);
        let made = folder.keys.make(NAME, Some(EMAIL), &passphrase, now());
        made.unwrap();
        folder.files()
    });

    impl SealKeys {
        /// While no document is open.
        fn export(&self, target: &Path) -> Result<(), KeyError> {
            self.export_unless(target, |_| false)
        }
    }

    impl Folder {
        fn empty() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path().join("data");
            let keys = SealKeys::new(Some(data.clone()));
            Self { dir, data, keys }
        }

        /// One with these files.
        fn with(p12: &[u8], pem: &[u8]) -> Self {
            let folder = Self::empty();
            fs::create_dir(&folder.data).unwrap();
            fs::write(folder.p12(), p12).unwrap();
            fs::write(folder.pem(), pem).unwrap();
            folder
        }

        /// One with the key that `OWN` has.
        fn with_key() -> Self {
            let [p12, pem] = &*OWN;
            Self::with(p12.as_ref().unwrap(), pem.as_ref().unwrap())
        }

        /// One with a certificate that `info` reads. The key isn't looked at.
        fn with_certificate(change: impl FnOnce(&mut CertificateParams)) -> Self {
            let (certificate, _) = issued(&PKCS_ECDSA_P256_SHA256, change);
            Self::with(b"a key", certificate.pem().as_bytes())
        }

        fn p12(&self) -> PathBuf {
            self.data.join("seal-key.p12")
        }

        fn pem(&self) -> PathBuf {
            self.data.join("seal-key.pem")
        }

        /// Outside of the data folder.
        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn files(&self) -> Files {
            [self.p12(), self.pem()].map(|path| fs::read(path).ok())
        }

        fn import(&self, file: &[u8]) -> Result<(), KeyError> {
            let path = self.path("file to import");
            fs::write(&path, file).unwrap();
            let (password, passphrase) = (phrase(FILE_PASSWORD), phrase(OTHER));
            self.keys.import(&path, &password, &passphrase, now())
        }

        fn unlock(&self, passphrase: &str) -> Result<SealIdentity, KeyError> {
            self.keys.unlock(&phrase(passphrase), now())
        }

        fn found(&self) -> SealKeyInfo {
            self.keys.info().unwrap().unwrap()
        }
    }

    // ------------------------------------------------------ keys of others

    /// A certificate that its own key signed, and the key.
    fn issued(
        kind: &'static SignatureAlgorithm,
        change: impl FnOnce(&mut CertificateParams),
    ) -> (rcgen::Certificate, KeyPair) {
        let key = KeyPair::generate_for(kind).unwrap();
        let mut params = CertificateParams::default();
        change(&mut params);
        (params.self_signed(&key).unwrap(), key)
    }

    /// An authority, by the one above it or by itself.
    fn authority(
        name: &str,
        above: Option<&Issuer<'_, KeyPair>>,
    ) -> (rcgen::Certificate, Issuer<'static, KeyPair>) {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let made = match above {
            Some(above) => params.signed_by(&key, above),
            None => params.self_signed(&key),
        };
        (made.unwrap(), Issuer::new(params, key))
    }

    fn block(label: &str, der: &[u8]) -> String {
        encode_string(label, LineEnding::LF, der).unwrap()
    }

    /// With fewer iterations than the app's own. The same crate writes it, so this
    /// doesn't show that the app reads the files of other programs.
    fn pkcs12(certificate: &rcgen::Certificate, key: &KeyPair, password: &str) -> Vec<u8> {
        let key = p12_keystore::PrivateKey::from_der(&key.serialize_der()).unwrap();
        let certificate = p12_keystore::Certificate::from_der(certificate.der()).unwrap();
        let entry = PrivateKeyChain::new(vec![7_u8], key, [certificate]);
        let mut store = KeyStore::new();
        store.add_entry("theirs", KeyStoreEntry::PrivateKeyChain(entry));
        store.writer(password).write().unwrap()
    }

    // ------------------------------------------------------------- making one

    #[test]
    fn made_key_unlocks() {
        let folder = Folder::with_key();
        let identity = folder.unlock(PASSPHRASE).unwrap();
        identity.sealer_without_timestamp().unwrap();
        assert_eq!(identity.chain().len(), 1);

        let certificate = Certificate::from_der(&identity.chain()[0]).unwrap();
        let content = certificate.tbs_certificate();
        assert_eq!(content.subject(), content.issuer());
        let parts = content.subject().iter_rdn().map(|part| {
            assert_eq!(part.len(), 1);
            let part = part.iter().next().unwrap();
            let text = String::from_utf8(part.value.value().to_vec()).unwrap();
            (part.oid.to_string(), part.value.tag(), text)
        });
        let expected = [
            ("2.5.4.3", Tag::Utf8String, NAME),
            ("1.2.840.113549.1.9.1", Tag::Ia5String, EMAIL),
        ];
        let expected = expected.map(|(oid, tag, text)| (oid.to_owned(), tag, text.to_owned()));
        assert_eq!(parts.collect::<Vec<_>>(), expected);

        let serial = content.serial_number().as_bytes();
        assert_eq!((serial.len(), serial[0] >> 6), (16, 1));

        let extensions = content.extensions().unwrap();
        let critical = extensions.iter().map(|extension| extension.critical);
        assert_eq!(critical.collect::<Vec<_>>(), [true, true, false]);
        let (_, constraints) = content
            .get_extension::<BasicConstraints>()
            .unwrap()
            .unwrap();
        assert!(!constraints.ca && constraints.path_len_constraint.is_none());
        let (_, usage) = content.get_extension::<KeyUsage>().unwrap().unwrap();
        let expected = KeyUsages::DigitalSignature | KeyUsages::NonRepudiation;
        assert_eq!(usage.0, expected);
        let (_, names) = content.get_extension::<SubjectAltName>().unwrap().unwrap();
        let [GeneralName::Rfc822Name(address)] = names.0.as_slice() else {
            panic!("not one address");
        };
        assert_eq!(address.as_str(), EMAIL);

        let validity = content.validity();
        let seconds = |time: Time| time.to_unix_duration().as_secs();
        let start = 1_800_000_000 - 60 * 60;
        assert_eq!(seconds(validity.not_before), start);
        assert_eq!(seconds(validity.not_after), start + 1095 * 24 * 60 * 60);
    }

    #[test]
    fn made_key_loads_with_from_pkcs12() {
        let folder = Folder::with_key();
        let file = fs::read(folder.p12()).unwrap();
        let identity = SealIdentity::from_pkcs12(&file, PASSPHRASE).unwrap();
        // The other file has the same certificate, and nothing else.
        let pem = fs::read_to_string(folder.pem()).unwrap();
        assert_eq!(pem, block("CERTIFICATE", &identity.chain()[0]));
    }

    #[test]
    fn times_have_the_form_of_their_year() {
        let time = |seconds| OffsetDateTime::from_unix_timestamp(seconds).unwrap();
        // The first second of 2050.
        let limit = 2_524_608_000;
        assert!(matches!(x509_time(time(limit - 1)), Ok(Time::UtcTime(_))));
        assert!(matches!(x509_time(time(limit)), Ok(Time::GeneralTime(_))));
        assert!(x509_time(time(-1)).is_err());
    }

    #[test]
    fn name_with_comma_is_one_rdn() {
        for text in ["Doe, Jane+x=y", "CN=a;b/c", " #\"<\\>"] {
            let name = subject(text, None).unwrap();
            assert_eq!((name.len(), name.iter().count()), (1, 1));
            let found = name.common_name().unwrap().unwrap();
            assert_eq!(found.value(), text);
            assert_eq!(shown(&name), text);
        }
    }

    #[test]
    fn long_names_are_made() {
        let name = "ä".repeat(64);
        let folder = Folder::empty();
        let made = folder.keys.make(&name, None, &phrase(PASSPHRASE), now());
        assert_eq!(made, Ok(()));
        assert_eq!(folder.found().subject, name);
        // Without an address there is no field for one.
        let identity = folder.unlock(PASSPHRASE).unwrap();
        let certificate = Certificate::from_der(&identity.chain()[0]).unwrap();
        assert_eq!(certificate.tbs_certificate().subject().len(), 1);
        assert_eq!(certificate.tbs_certificate().extensions().unwrap().len(), 2);

        let longest = format!("{}@example.com", "a".repeat(255 - 12));
        for email in ["a@b", &longest] {
            assert_eq!(check_email(email), Ok(()));
        }
    }

    /// Also with a key that was there, which stays as it is.
    #[test]
    fn refused_input_changes_nothing() {
        for folder in [Folder::empty(), Folder::with_key()] {
            let before = folder.files();
            let make = |name: &str, email: Option<&str>, passphrase: &str| {
                let passphrase = phrase(passphrase);
                folder.keys.make(name, email, &passphrase, now())
            };
            for name in ["", "   ", &"n".repeat(65), "a\nb"] {
                let result = make(name, None, PASSPHRASE);
                assert_eq!(result, Err(KeyError::BadName), "{name:?}");
            }
            let long = format!("{}@example.com", "a".repeat(256 - 12));
            for email in ["", "a b@c", "@c", "a@", "a@b@c", "ä@c", "a\n@c", &long] {
                let result = make(NAME, Some(email), PASSPHRASE);
                assert_eq!(result, Err(KeyError::BadEmail), "{email:?}");
            }
            for (passphrase, expected) in [
                ("", KeyError::TooShort),
                ("123456789", KeyError::TooShort),
                // Characters count, not bytes.
                ("äääääääää", KeyError::TooShort),
                ("😀😀😀😀😀😀😀😀😀😀", KeyError::BadPassphrase),
                ("with a\ttab", KeyError::BadPassphrase),
            ] {
                assert_eq!(make(NAME, None, passphrase), Err(expected));
                // Before the file is looked for.
                let missing = folder.path("missing.p12");
                let password = phrase(FILE_PASSWORD);
                let passphrase = phrase(passphrase);
                let result = folder.keys.import(&missing, &password, &passphrase, now());
                assert_eq!(result, Err(expected));
            }
            assert!(folder.files() == before);
            if folder.keys.has_key() {
                folder.unlock(PASSPHRASE).unwrap();
            } else {
                assert!(!folder.data.exists());
            }
        }
        for passphrase in ["1234567890", "ääääääääää"] {
            assert_eq!(phrase(passphrase).check_new(), Ok(()));
        }
    }

    // ------------------------------------------------------- how it is kept

    /// The values that are inside this one.
    fn parts(value: &Any) -> Vec<Any> {
        let mut reader = SliceReader::new(value.value()).unwrap();
        let mut parts = Vec::new();
        while !reader.is_finished() {
            parts.push(Any::decode(&mut reader).unwrap());
        }
        parts
    }

    /// The value that these steps lead to, each an index into the parts.
    fn at(value: &Any, path: &[usize]) -> Any {
        path.iter().fold(value.clone(), |value, index| {
            parts(&value).swap_remove(*index)
        })
    }

    fn oid_at(value: &Any, path: &[usize]) -> String {
        let oid: ObjectIdentifier = at(value, path).decode_as().unwrap();
        oid.to_string()
    }

    fn number_at(value: &Any, path: &[usize]) -> u32 {
        at(value, path).decode_as().unwrap()
    }

    /// Reads the algorithms without the crate that wrote them (RFC 7292 section 4
    /// and RFC 8018 appendix A).
    fn assert_protected(file: &[u8]) {
        let pfx = Any::from_der(file).unwrap();
        assert_eq!(parts(&pfx).len(), 3, "version, content, MAC");
        let sha256 = "2.16.840.1.101.3.4.2.1";
        assert_eq!(oid_at(&pfx, &[2, 0, 0, 0]), sha256);
        assert_eq!(number_at(&pfx, &[2, 2]), 600_000, "the MAC");

        let safes = at(&pfx, &[1, 1, 0, 0]);
        assert_eq!(parts(&safes).len(), 2, "certificates and key");
        assert_eq!(oid_at(&safes, &[0, 0]), "1.2.840.113549.1.7.6", "encrypted");
        let bags = at(&safes, &[1, 1, 0, 0]);
        assert_eq!(parts(&bags).len(), 1);
        let shrouded = "1.2.840.113549.1.12.10.1.2";
        assert_eq!(oid_at(&bags, &[0, 0]), shrouded);

        for (what, algorithm) in [
            ("certificates", at(&safes, &[0, 1, 0, 1, 1])),
            ("key", at(&bags, &[0, 1, 0, 0])),
        ] {
            let pbes2 = "1.2.840.113549.1.5.13";
            assert_eq!(oid_at(&algorithm, &[0]), pbes2, "{what}");
            let pbkdf2 = "1.2.840.113549.1.5.12";
            assert_eq!(oid_at(&algorithm, &[1, 0, 0]), pbkdf2, "{what}");
            let derivation = at(&algorithm, &[1, 0, 1]);
            assert_eq!(number_at(&derivation, &[1]), 600_000, "{what}");
            // The length of the key can come before it.
            let last = parts(&derivation).len() - 1;
            let hmac_sha256 = "1.2.840.113549.2.9";
            assert_eq!(oid_at(&derivation, &[last, 0]), hmac_sha256, "{what}");
            let aes_256_cbc = "2.16.840.1.101.3.4.1.42";
            assert_eq!(oid_at(&algorithm, &[1, 1, 0]), aes_256_cbc, "{what}");
        }
    }

    #[test]
    fn iteration_counts_are_600000() {
        let folder = Folder::with_key();
        assert_protected(&fs::read(folder.p12()).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn files_are_0600() {
        use std::os::unix::fs::PermissionsExt;

        let folder = Folder::empty();
        let exported = folder.path("exported.p12");
        let all = [folder.p12(), folder.pem(), exported.clone()];
        for before in ["new", "0644"] {
            let made = folder.keys.make(NAME, None, &phrase(PASSPHRASE), now());
            made.unwrap();
            folder.keys.export(&exported).unwrap();
            for path in &all {
                let mode = fs::metadata(path).unwrap().permissions().mode();
                assert_eq!(mode & 0o7777, 0o600, "{before}: {}", path.display());
                fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
            }
        }
    }

    #[test]
    fn failed_write_is_io() {
        let folder = Folder::empty();
        // A file where the folder should be.
        fs::write(&folder.data, "a file").unwrap();
        let made = folder.keys.make(NAME, None, &phrase(PASSPHRASE), now());
        assert_eq!(made, Err(KeyError::Io));
        assert_eq!(fs::read(&folder.data).unwrap(), b"a file");
    }

    #[test]
    fn a_failed_write_leaves_the_key_that_was_there() {
        // A folder can't be replaced by a file.
        let folder = Folder::with_key();
        fs::remove_file(folder.pem()).unwrap();
        fs::create_dir(folder.pem()).unwrap();
        let make = |folder: &Folder| {
            let passphrase = phrase(OTHER);
            folder.keys.make("another", None, &passphrase, now())
        };
        assert_eq!(make(&folder), Err(KeyError::Io));
        fs::remove_dir(folder.pem()).unwrap();
        let error = folder.unlock(PASSPHRASE).err();
        assert_eq!(error, Some(KeyError::OtherCertificate));
        assert!(folder.files() == *OWN);
        folder.unlock(PASSPHRASE).unwrap();

        // The certificates are written first, and go back if the key can't be.
        fs::remove_file(folder.p12()).unwrap();
        fs::create_dir(folder.p12()).unwrap();
        assert_eq!(make(&folder), Err(KeyError::Io));
        assert!(folder.files() == [None, OWN[1].clone()]);
        fs::remove_file(folder.pem()).unwrap();
        assert_eq!(make(&folder), Err(KeyError::Io));
        assert!(!folder.pem().exists());
        assert_eq!(fs::read_dir(&folder.data).unwrap().count(), 1);
    }

    #[test]
    fn without_a_folder_there_is_no_key() {
        let keys = SealKeys::new(None);
        assert!(matches!(keys.info(), Ok(None)));
        assert!(!keys.has_key());
        let passphrase = phrase(PASSPHRASE);
        let made = keys.make(NAME, None, &passphrase, now());
        assert_eq!(made, Err(KeyError::Io));
        let file = Path::new("missing.p12");
        let imported = keys.import(file, &passphrase, &passphrase, now());
        assert_eq!(imported, Err(KeyError::Io));
        assert_eq!(keys.export(file), Err(KeyError::Io));
        assert_eq!(keys.delete(), Err(KeyError::Io));
        assert_eq!(keys.unlock(&passphrase, now()).err(), Some(KeyError::Io));
    }

    // ---------------------------------------------------------- importing one

    #[test]
    fn import_p12_p256() {
        let (certificate, key) = issued(&PKCS_ECDSA_P256_SHA256, |_| {});
        // It replaces the key that was there.
        let folder = Folder::with_key();
        let file = pkcs12(&certificate, &key, FILE_PASSWORD);
        folder.import(&file).unwrap();
        let identity = folder.unlock(OTHER).unwrap();
        assert_eq!(identity.chain(), [certificate.der().to_vec()]);
        identity.sealer_without_timestamp().unwrap();
        // The new passphrase counts, and the new iterations.
        let error = folder.unlock(FILE_PASSWORD).unwrap_err();
        assert_eq!(error, KeyError::WrongPassphrase);
        assert_protected(&fs::read(folder.p12()).unwrap());
    }

    /// With the authorities above it, of which the root isn't kept.
    #[test]
    fn import_pem_p384() {
        let (root, root_issuer) = authority("the root", None);
        let (middle, issuer) = authority("the middle", Some(&root_issuer));
        let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, "own");
        let own = params.signed_by(&key, &issuer).unwrap();

        let folder = Folder::empty();
        let file = [key.serialize_pem(), root.pem(), own.pem(), middle.pem()];
        folder.import(file.concat().as_bytes()).unwrap();
        let identity = folder.unlock(OTHER).unwrap();
        let chain = [own.der().to_vec(), middle.der().to_vec()];
        assert_eq!(identity.chain(), chain);
        identity.sealer_without_timestamp().unwrap();
        let pem = fs::read_to_string(folder.pem()).unwrap();
        assert_eq!(pem, chain.map(|der| block("CERTIFICATE", &der)).concat());

        let info = folder.found();
        assert_eq!((&*info.subject, &*info.issuer), ("own", "the middle"));
        assert!(!info.self_signed);
    }

    #[test]
    fn import_pem_with_a_sec1_key() {
        for kind in [&PKCS_ECDSA_P256_SHA256, &PKCS_ECDSA_P384_SHA384] {
            let (certificate, key) = issued(kind, |_| {});
            let key = key.serialize_der();
            let sec1 = match p256::SecretKey::from_pkcs8_der(&key) {
                Ok(key) => key.to_sec1_der().unwrap(),
                Err(_) => {
                    let key = p384::SecretKey::from_pkcs8_der(&key).unwrap();
                    key.to_sec1_der().unwrap()
                }
            };
            let folder = Folder::empty();
            let file = certificate.pem() + &block("EC PRIVATE KEY", &sec1);
            folder.import(file.as_bytes()).unwrap();
            let identity = folder.unlock(OTHER).unwrap();
            assert_eq!(identity.chain(), [certificate.der().to_vec()]);
            identity.sealer_without_timestamp().unwrap();
        }
    }

    #[test]
    fn import_refuses() {
        let p256 = &PKCS_ECDSA_P256_SHA256;
        let (good, key) = issued(p256, |_| {});
        let (_, other_key) = issued(p256, |_| {});
        let hour = Duration::HOUR;
        let (expired, expired_key) = issued(p256, |params| params.not_after = now() - hour);
        let (early, early_key) = issued(p256, |params| params.not_before = now() + hour);
        let rsa = good.pem() + &block("RSA PRIVATE KEY", b"not looked at");
        let (rsa_own, rsa_key) = issued(&PKCS_RSA_SHA256, |_| {});
        let encrypted = good.pem() + &block("ENCRYPTED PRIVATE KEY", b"not looked at");
        let too_large = vec![b'\n'; 1024 * 1024 + 1];

        let folder = Folder::with_key();
        let before = folder.files();
        for (what, file, expected) in [
            (
                "another password",
                pkcs12(&good, &key, "another"),
                KeyError::WrongPassphrase,
            ),
            ("damaged", b"0 junk".to_vec(), KeyError::WrongPassphrase),
            ("RSA", rsa.into_bytes(), KeyError::RsaNotSupported),
            (
                "a real RSA key in PKCS#8",
                (rsa_own.pem() + &rsa_key.serialize_pem()).into_bytes(),
                KeyError::RsaNotSupported,
            ),
            (
                "a real RSA key in PKCS#12",
                pkcs12(&rsa_own, &rsa_key, FILE_PASSWORD),
                KeyError::RsaNotSupported,
            ),
            (
                "expired",
                pkcs12(&expired, &expired_key, FILE_PASSWORD),
                KeyError::Expired,
            ),
            (
                "not yet valid",
                (early.pem() + &early_key.serialize_pem()).into_bytes(),
                KeyError::NotYetValid,
            ),
            (
                "another key in PEM",
                (good.pem() + &other_key.serialize_pem()).into_bytes(),
                KeyError::Unusable,
            ),
            (
                "another key in PKCS#12",
                pkcs12(&good, &other_key, FILE_PASSWORD),
                KeyError::Unusable,
            ),
            (
                "an encrypted key",
                encrypted.into_bytes(),
                KeyError::Unusable,
            ),
            ("no key", good.pem().into_bytes(), KeyError::Unusable),
            (
                "no certificate",
                key.serialize_pem().into_bytes(),
                KeyError::Unusable,
            ),
            ("empty", Vec::new(), KeyError::Unusable),
            ("too large", too_large, KeyError::Unusable),
        ] {
            assert_eq!(folder.import(&file), Err(expected), "{what}");
            assert!(folder.files() == before, "{what}");
        }

        // The second one is a folder.
        for file in [folder.path("missing.p12"), folder.data.clone()] {
            let (password, passphrase) = (phrase(FILE_PASSWORD), phrase(OTHER));
            let result = folder.keys.import(&file, &password, &passphrase, now());
            assert_eq!(result, Err(KeyError::Io));
        }
        assert!(folder.files() == before);
        folder.unlock(PASSPHRASE).unwrap();
    }

    #[test]
    fn import_takes_32_certificates() {
        let (own, key) = issued(&PKCS_ECDSA_P256_SHA256, |_| {});
        let folder = Folder::empty();
        for (count, expected) in [(33, Err(KeyError::Unusable)), (32, Ok(()))] {
            let pem = own.pem().repeat(count) + &key.serialize_pem();
            assert_eq!(folder.import(pem.as_bytes()), expected, "{count}");
            assert_eq!(folder.keys.has_key(), expected.is_ok());

            let key = p12_keystore::PrivateKey::from_der(&key.serialize_der()).unwrap();
            // Different ones, because the same one could be left out.
            let certificates = (1..count).map(|_| issued(&PKCS_ECDSA_P256_SHA256, |_| {}).0);
            let certificates = std::iter::once(own.clone()).chain(certificates);
            let certificates = certificates
                .map(|own| p12_keystore::Certificate::from_der(own.der()).unwrap())
                .collect::<Vec<_>>();
            let entry = PrivateKeyChain::new(vec![7_u8], key, certificates);
            let mut store = KeyStore::new();
            store.add_entry("theirs", KeyStoreEntry::PrivateKeyChain(entry));
            let file = store.writer(FILE_PASSWORD).write().unwrap();
            let folder = Folder::empty();
            assert_eq!(folder.import(&file), expected, "{count}");
        }
    }

    /// The certificates must fit into the space for a seal.
    #[test]
    fn import_refuses_certificates_that_no_seal_can_hold() {
        // One of them has less than 1 KiB beside this.
        for (length, expected) in [(111 * 1024, Ok(())), (112 * 1024, Err(KeyError::Unusable))] {
            let (certificate, key) = issued(&PKCS_ECDSA_P256_SHA256, |params| {
                let content = [&[0x04, 0x83][..], &u32::to_be_bytes(length)[1..]].concat();
                let content = [content, vec![0; length as usize]].concat();
                let extension = CustomExtension::from_oid_content(&[1, 3, 6, 1, 4, 1, 1], content);
                params.custom_extensions.push(extension);
            });
            let file = certificate.pem() + &key.serialize_pem();
            let folder = Folder::empty();
            assert_eq!(folder.import(file.as_bytes()), expected, "{length}");
        }
    }

    #[test]
    fn a_key_belongs_to_its_certificate() {
        let (certificate, key) = issued(&PKCS_ECDSA_P256_SHA256, |_| {});
        let (_, other) = issued(&PKCS_ECDSA_P256_SHA256, |_| {});
        let file = certificate.pem() + &key.serialize_pem();
        let (identity, read) = from_pem(file.as_bytes()).unwrap();
        assert!(belongs(&read, &identity));
        assert!(!belongs(&other.serialize_der(), &identity));
        assert!(!belongs(b"junk", &identity));
    }

    #[test]
    fn a_file_of_1_mib_is_read() {
        let folder = Folder::empty();
        let path = folder.path("file");
        let limit = 1024 * 1024;
        for (length, expected) in [
            (0, Ok(0)),
            (limit, Ok(limit)),
            (limit + 1, Err(KeyError::Unusable)),
        ] {
            File::create(&path).unwrap().set_len(length).unwrap();
            let read = read_small(&path).map(|bytes| bytes.len() as u64);
            assert_eq!(read, expected);
        }
    }

    // ---------------------------------------------------------- what is shown

    #[test]
    fn info_is_that_of_the_certificate() {
        let info = Folder::with_key().found();
        assert_eq!((&*info.subject, &*info.issuer), (NAME, NAME));
        let start = now() - Duration::HOUR;
        assert_eq!(info.not_after, start + Duration::days(1095));
        assert!(info.self_signed);
    }

    #[test]
    fn no_files_are_no_key() {
        let folder = Folder::empty();
        assert!(matches!(folder.keys.info(), Ok(None)));
        assert!(!folder.keys.has_key());
        assert_eq!(folder.unlock(PASSPHRASE).err(), Some(KeyError::NoKey));
    }

    #[test]
    fn pem_without_p12_is_no_key() {
        let folder = Folder::with_key();
        fs::remove_file(folder.p12()).unwrap();
        assert!(matches!(folder.keys.info(), Ok(None)));
        assert!(!folder.keys.has_key());
        assert_eq!(folder.unlock(PASSPHRASE).err(), Some(KeyError::NoKey));
        // Neither is a folder of that name.
        fs::create_dir(folder.p12()).unwrap();
        assert!(matches!(folder.keys.info(), Ok(None)));
        assert!(!folder.keys.has_key());
    }

    /// The key can still be deleted then.
    #[test]
    fn damaged_pem_is_unusable() {
        for pem in [
            Vec::new(),
            b"junk".to_vec(),
            block("CERTIFICATE", b"junk").into_bytes(),
            vec![b'\n'; 1024 * 1024 + 1],
        ] {
            let folder = Folder::with(b"a key", &pem);
            assert_eq!(folder.keys.info().err(), Some(KeyError::Unusable));
            assert!(folder.keys.has_key());
            assert_eq!(folder.keys.delete(), Ok(KeyOutcome::Done));
            assert!(matches!(folder.keys.info(), Ok(None)));
        }
        let folder = Folder::with(b"a key", b"");
        fs::remove_file(folder.pem()).unwrap();
        assert_eq!(folder.keys.info().err(), Some(KeyError::Unusable));
    }

    #[test]
    fn names_are_short_and_plain() {
        let folder = Folder::with_certificate(|params| {
            let mut name = DistinguishedName::new();
            name.push(DnType::OrganizationName, "An Office");
            params.distinguished_name = name;
        });
        assert_eq!(folder.found().subject, "O=An Office");

        for (name, expected) in [
            ("a\nb\u{1b}[31mc\0".to_owned(), "a b [31mc ".to_owned()),
            ("ä".repeat(201), "ä".repeat(200)),
        ] {
            let folder = Folder::with_certificate(|params| {
                params.distinguished_name.push(DnType::CommonName, name);
            });
            let info = folder.found();
            assert_eq!((info.subject, info.issuer), (expected.clone(), expected));
        }
    }

    // ------------------------------------------- unlocking, export, deletion

    #[test]
    fn wrong_passphrase_is_refused() {
        let folder = Folder::with_key();
        fs::write(folder.pem(), "changed").unwrap();
        let error = folder.unlock("a phrase for test").unwrap_err();
        assert_eq!(error, KeyError::WrongPassphrase);
        // Nobody knows yet what should be there.
        assert_eq!(fs::read(folder.pem()).unwrap(), b"changed");
    }

    #[test]
    fn pem_is_rewritten_from_the_identity() {
        let folder = Folder::with_key();
        let (other, _) = issued(&PKCS_ECDSA_P256_SHA256, |_| {});
        fs::write(folder.pem(), other.pem()).unwrap();
        // The person was shown the other one.
        let error = folder.unlock(PASSPHRASE).err();
        assert_eq!(error, Some(KeyError::OtherCertificate));
        assert!(folder.files() == *OWN);
        folder.unlock(PASSPHRASE).unwrap();
        assert!(folder.files() == *OWN);

        // Also if the key can't be used any more, or not yet.
        let passphrase = phrase(PASSPHRASE);
        for (time, expected) in [
            (now() + LIFETIME, KeyError::Expired),
            (now() - Duration::HOUR * 2, KeyError::NotYetValid),
        ] {
            fs::remove_file(folder.pem()).unwrap();
            let error = folder.keys.unlock(&passphrase, time).unwrap_err();
            assert_eq!(error, expected);
            assert!(folder.files() == *OWN);
        }

        // It can't be written where a folder is.
        fs::remove_file(folder.pem()).unwrap();
        fs::create_dir(folder.pem()).unwrap();
        assert_eq!(folder.unlock(PASSPHRASE).err(), Some(KeyError::Io));
    }

    /// Another instance of the app can replace both files, which fit each other then.
    #[test]
    fn only_a_key_that_was_shown_seals() {
        let folder = Folder::with_key();
        let subject = || folder.keys.info().unwrap().unwrap().subject;
        let refused = || {
            let files = folder.files();
            assert_eq!(
                folder.unlock(PASSPHRASE).err(),
                Some(KeyError::OtherCertificate)
            );
            assert!(folder.files() == files);
        };
        let before = subject();
        folder.unlock(PASSPHRASE).unwrap();

        let other = SealKeys::new(Some(folder.data.clone()));
        let made = other.make("Somebody else", None, &phrase(PASSPHRASE), now());
        assert_eq!(made, Ok(()));
        refused();
        // Trying again isn't enough. It has to be shown.
        refused();
        assert_ne!(subject(), before);
        folder.unlock(PASSPHRASE).unwrap();

        // The certificate couldn't be read, and the other instance has written it again.
        let pem = fs::read(folder.pem()).unwrap();
        fs::write(folder.pem(), "changed").unwrap();
        assert_eq!(folder.keys.info().err(), Some(KeyError::Unusable));
        fs::write(folder.pem(), pem).unwrap();
        refused();
        assert_eq!(subject(), "Somebody else");
        folder.unlock(PASSPHRASE).unwrap();
    }

    #[test]
    fn export_reads_back() {
        let folder = Folder::with_key();
        let target = folder.path("exported.p12");
        for before in [None, Some("old")] {
            if let Some(before) = before {
                fs::write(&target, before).unwrap();
            }
            folder.keys.export(&target).unwrap();
            assert!(fs::read(&target).ok() == OWN[0]);
        }
        let file = fs::read(&target).unwrap();
        SealIdentity::from_pkcs12(&file, PASSPHRASE).unwrap();
        assert!(folder.files() == *OWN);
    }

    #[test]
    fn export_refuses_the_own_files() {
        let folder = Folder::with_key();
        let mut targets = vec![
            folder.p12(),
            folder.pem(),
            folder.data.join(".").join("seal-key.p12"),
        ];
        #[cfg(unix)]
        for (own, link) in [(folder.p12(), "key"), (folder.pem(), "certificate")] {
            let link = folder.path(link);
            std::os::unix::fs::symlink(own, &link).unwrap();
            targets.push(link);
        }
        for target in &targets {
            let result = folder.keys.export(target);
            assert_eq!(result, Err(KeyError::IsOwnFile), "{}", target.display());
        }
        // Without the certificates, there is one file less to compare with, but its
        // place is still the app's.
        fs::remove_file(folder.pem()).unwrap();
        for target in [
            folder.p12(),
            folder.pem(),
            folder.data.join(".").join("Seal-Key.PEM"),
        ] {
            let result = folder.keys.export(&target);
            assert_eq!(result, Err(KeyError::IsOwnFile), "{}", target.display());
        }
        assert!(folder.files() == [OWN[0].clone(), None]);
        // Elsewhere, the name is free.
        assert_eq!(folder.keys.export(&folder.path("seal-key.pem")), Ok(()));
    }

    #[test]
    fn own_files_are_known() {
        let folder = Folder::with_key();
        let is_own = |target: &Path| {
            let found = look_at(target).unwrap();
            folder.keys.is_own_file(target, found.as_ref())
        };
        let elsewhere = folder.path("seal-key.p12");
        assert!(!is_own(&elsewhere));
        fs::write(&elsewhere, "another file").unwrap();
        assert!(!is_own(&elsewhere));
        let beside = folder.data.join("copy.pdf");
        assert!(!is_own(&beside));

        let dotted = folder.data.join(".").join("seal-key.p12");
        for own in [folder.p12(), folder.pem(), dotted] {
            assert!(is_own(&own), "{}", own.display());
        }
        for (own, link) in [(folder.p12(), "key"), (folder.pem(), "certificate")] {
            let link = folder.path(link);
            fs::hard_link(own, &link).unwrap();
            assert!(is_own(&link), "{}", link.display());
        }
        // Their places are the app's also without a file.
        for own in [folder.p12(), folder.pem()] {
            fs::remove_file(&own).unwrap();
            assert!(is_own(&own), "{}", own.display());
        }
        assert!(!SealKeys::new(None).is_own_file(&folder.p12(), None));
    }

    /// The question comes under the key's lock and right before the file is written, so
    /// a document that was opened while the export waited is seen.
    #[test]
    fn export_refuses_an_open_document() {
        let folder = Folder::with_key();
        let target = folder.path("form.pdf");
        fs::write(&target, "a document").unwrap();
        let result = folder.keys.export_unless(&target, |file| {
            assert!(folder.keys.lock.try_lock().is_err());
            *file == Handle::from_path(&target).unwrap()
        });
        assert_eq!(result, Err(KeyError::IsOriginal));
        assert_eq!(fs::read(&target).unwrap(), b"a document");

        // Nothing can be open where there is no file, and the own files are refused
        // whatever is open.
        let none = |_: &Handle| -> bool { panic!("nothing to ask") };
        let free = folder.path("free.p12");
        assert_eq!(folder.keys.export_unless(&free, none), Ok(()));
        let result = folder.keys.export_unless(&folder.p12(), none);
        assert_eq!(result, Err(KeyError::IsOwnFile));
        assert!(folder.files() == *OWN);
    }

    #[test]
    fn failed_export() {
        let folder = Folder::with_key();
        let missing = folder.path("missing").join("exported.p12");
        for target in [folder.data.clone(), missing] {
            assert_eq!(folder.keys.export(&target), Err(KeyError::Io));
        }
        assert!(folder.files() == *OWN);

        let target = folder.path("exported.p12");
        fs::remove_file(folder.p12()).unwrap();
        assert_eq!(folder.keys.export(&target), Err(KeyError::NoKey));
        assert!(!target.exists());
    }

    #[test]
    fn delete_removes_both() {
        let folder = Folder::with_key();
        assert_eq!(folder.keys.delete(), Ok(KeyOutcome::Done));
        assert!(folder.files() == [None, None]);
        assert_eq!(folder.keys.delete(), Ok(KeyOutcome::NoKey));

        // One that was left over goes too.
        fs::write(folder.pem(), "left over").unwrap();
        assert_eq!(folder.keys.delete(), Ok(KeyOutcome::NoKey));
        assert!(folder.files() == [None, None]);
        assert_eq!(Folder::empty().keys.delete(), Ok(KeyOutcome::NoKey));
    }

    // ---------------------------------------------------- names and errors

    #[test]
    fn errors_show_no_passphrase() {
        log::testing::install();
        log::testing::take();

        let folder = Folder::with_key();
        let wrong = "wrong-secret-1";
        let mut errors = vec![folder.unlock(wrong).unwrap_err()];
        let make = |name: &str, passphrase: &str| {
            let passphrase = phrase(passphrase);
            folder.keys.make(name, None, &passphrase, now())
        };
        errors.push(make("bad-name-1\n", wrong).unwrap_err());
        errors.push(make(NAME, "secret-1").unwrap_err());
        errors.push(folder.import(b"0 junk").unwrap_err());
        errors.push(folder.keys.export(&folder.p12()).unwrap_err());

        let mut text = log::testing::take();
        for error in errors {
            text += &format!("{error} {error:?}\n");
        }
        let folder = folder.dir.path().to_string_lossy().into_owned();
        for content in ["secret-1", "bad-name-1", FILE_PASSWORD, "seal-key", &folder] {
            assert!(!text.contains(content), "{content} is in {text}");
        }
    }

    #[test]
    fn a_passphrase_is_not_shown() {
        for text in ["", "a", PASSPHRASE] {
            let read: Passphrase = serde_json::from_value(json!(text)).unwrap();
            assert_eq!(read.text(), text);
            assert_eq!(format!("{read:?}"), "Passphrase");
        }
    }

    #[test]
    fn each_failure_has_its_error() {
        let time = now();
        for (error, expected) in [
            (OperatorError::NoCertificate, KeyError::Unusable),
            (OperatorError::NoKey, KeyError::Unusable),
            (OperatorError::Pkcs12, KeyError::WrongPassphrase),
            (OperatorError::KeyCount(2), KeyError::Unusable),
            (OperatorError::Rsa, KeyError::RsaNotSupported),
            (OperatorError::WrongKind, KeyError::Unusable),
            (OperatorError::Mismatch, KeyError::Unusable),
            (OperatorError::NotForSigning, KeyError::Unusable),
            (OperatorError::WrongIssuer("a".into()), KeyError::Unusable),
            (OperatorError::NotYetValid(time), KeyError::NotYetValid),
            (OperatorError::Expired(time), KeyError::Expired),
        ] {
            assert_eq!(KeyError::from(error), expected);
        }
    }

    /// The log gets nothing but the name. `src/api.ts` has the same names.
    #[test]
    fn key_errors_have_fixed_names() {
        for (error, name, kind) in [
            (KeyError::NoKey, "NoKey", "noKey"),
            (
                KeyError::WrongPassphrase,
                "WrongPassphrase",
                "wrongPassphrase",
            ),
            (KeyError::TooShort, "TooShort", "tooShort"),
            (KeyError::BadPassphrase, "BadPassphrase", "badPassphrase"),
            (KeyError::BadName, "BadName", "badName"),
            (KeyError::BadEmail, "BadEmail", "badEmail"),
            (KeyError::Expired, "Expired", "expired"),
            (KeyError::NotYetValid, "NotYetValid", "notYetValid"),
            (
                KeyError::RsaNotSupported,
                "RsaNotSupported",
                "rsaNotSupported",
            ),
            (KeyError::Unusable, "Unusable", "unusable"),
            (
                KeyError::OtherCertificate,
                "OtherCertificate",
                "otherCertificate",
            ),
            (KeyError::IsOwnFile, "IsOwnFile", "isOwnFile"),
            (KeyError::IsOriginal, "IsOriginal", "isOriginal"),
            (KeyError::Io, "Io", "io"),
        ] {
            assert_eq!(error.to_string(), name);
            assert_eq!(format!("{error:?}"), name);
            let found = serde_json::to_value(error).unwrap();
            assert_eq!(found, json!({ "kind": kind }));
        }

        for (outcome, expected) in [
            (KeyOutcome::Done, "done"),
            (KeyOutcome::Cancelled, "cancelled"),
            (KeyOutcome::NoKey, "noKey"),
        ] {
            assert_eq!(serde_json::to_value(outcome).unwrap(), json!(expected));
        }

        let info = SealKeyInfo {
            subject: "a".into(),
            issuer: "b".into(),
            not_after: now(),
            self_signed: false,
        };
        let expected = json!({
            "subject": "a",
            "issuer": "b",
            "notAfter": "2027-01-15T08:00:00Z",
            "selfSigned": false,
        });
        assert_eq!(serde_json::to_value(info).unwrap(), expected);
    }
}
