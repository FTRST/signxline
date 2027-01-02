//! Envelope encryption (SP1 design §4): each blob is sealed with AES-256-GCM
//! under its own data key, the data key is wrapped by the account key, and
//! the account key by the instance master key.

use std::fmt;

use aes_gcm::aead::{Aead, Generate, Key, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use aws_lc_rs::hmac;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum CryptoError {
    #[error("malformed key or ciphertext")]
    Malformed,
    #[error("authentication failed")]
    AuthFailed,
    #[error("wrapped with key id {expected}, but the configured key id is {found}")]
    WrongKey { expected: String, found: String },
}

/// A fresh data key: 32 random bytes from the operating system.
pub fn new_data_key() -> [u8; 32] {
    random_key()
}

/// 32 random bytes from the operating system.
fn random_key() -> [u8; 32] {
    Key::<Aes256Gcm>::generate().into()
}

fn cipher(key: &[u8; 32]) -> Aes256Gcm {
    Aes256Gcm::new(&Key::<Aes256Gcm>::from(*key))
}

/// Encrypts `plaintext`. The output is `nonce(12) ‖ ciphertext ‖ tag(16)`.
pub fn seal(key: &[u8; 32], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    let nonce = Nonce::generate();
    let ciphertext = cipher(key)
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .expect("AES-GCM encryption of an in-memory buffer cannot fail");
    let mut out = Vec::with_capacity(NONCE_LEN + ciphertext.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ciphertext);
    out
}

/// Decrypts what `seal` produced with the same key and AAD.
pub fn open(key: &[u8; 32], aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if sealed.len() < NONCE_LEN + TAG_LEN {
        return Err(CryptoError::Malformed);
    }
    let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
    let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| CryptoError::Malformed)?;
    cipher(key)
        .decrypt(
            &Nonce::from(nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| CryptoError::AuthFailed)
}

/// A key encrypted under a key-encryption key, named by `kek_id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrappedKey {
    pub kek_id: String,
    #[serde(with = "b64_array")]
    pub nonce: [u8; NONCE_LEN],
    #[serde(with = "b64_vec")]
    pub ciphertext: Vec<u8>,
}

pub fn wrap_key(kek: &[u8; 32], kek_id: &str, key: &[u8; 32]) -> WrappedKey {
    let sealed = seal(kek, kek_id.as_bytes(), key);
    let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
    WrappedKey {
        kek_id: kek_id.to_owned(),
        nonce: nonce.try_into().expect("seal output starts with the nonce"),
        ciphertext: ciphertext.to_vec(),
    }
}

/// Unwraps `w`. The key IDs are compared first, so a wrong key-encryption
/// key gives `WrongKey`, not `AuthFailed`.
pub fn unwrap_key(kek: &[u8; 32], kek_id: &str, w: &WrappedKey) -> Result<[u8; 32], CryptoError> {
    if w.kek_id != kek_id {
        return Err(CryptoError::WrongKey {
            expected: w.kek_id.clone(),
            found: kek_id.to_owned(),
        });
    }
    let mut sealed = Vec::with_capacity(NONCE_LEN + w.ciphertext.len());
    sealed.extend_from_slice(&w.nonce);
    sealed.extend_from_slice(&w.ciphertext);
    let key = open(kek, kek_id.as_bytes(), &sealed)?;
    key.try_into().map_err(|_| CryptoError::Malformed)
}

/// The instance master key. Its `Debug` shows only its ID.
#[derive(Clone)]
pub struct MasterKey([u8; 32]);

impl MasterKey {
    /// Decodes standard base64 that must hold exactly 32 bytes.
    pub fn from_base64(s: &str) -> Result<MasterKey, CryptoError> {
        let bytes = STANDARD
            .decode(s.trim())
            .map_err(|_| CryptoError::Malformed)?;
        let key: [u8; 32] = bytes.try_into().map_err(|_| CryptoError::Malformed)?;
        Ok(MasterKey(key))
    }

    pub fn generate() -> MasterKey {
        MasterKey(random_key())
    }

    pub fn to_base64(&self) -> String {
        STANDARD.encode(self.0)
    }

    /// The first 16 hex characters of the key's SHA-256.
    pub fn id(&self) -> String {
        let digest = Sha256::digest(self.0);
        digest[..8].iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MasterKey({})", self.id())
    }
}

/// Wraps and unwraps account keys with the master key.
#[derive(Clone, Debug)]
pub struct KeyRing {
    master: MasterKey,
}

impl KeyRing {
    pub fn new(master: MasterKey) -> KeyRing {
        KeyRing { master }
    }

    /// A fresh account key, and the same key wrapped by the master key.
    pub fn new_account_key(&self) -> ([u8; 32], WrappedKey) {
        let key = random_key();
        let wrapped = wrap_key(&self.master.0, &self.master_id(), &key);
        (key, wrapped)
    }

    pub fn account_key(&self, w: &WrappedKey) -> Result<[u8; 32], CryptoError> {
        unwrap_key(&self.master.0, &self.master_id(), w)
    }

    pub fn master_id(&self) -> String {
        self.master.id()
    }

    /// Seals `plaintext` under the master key, bound to `purpose` and `owner` (D-0122).
    pub fn seal_secret(
        &self,
        purpose: SecretPurpose,
        owner: &str,
        plaintext: &[u8],
    ) -> SealedSecret {
        SealedSecret {
            kek_id: self.master_id(),
            sealed: seal(&self.master.0, &secret_aad(purpose, owner), plaintext),
        }
    }

    /// Opens what `seal_secret` sealed; another master key gives `WrongKey` (D-0122).
    pub fn open_secret(
        &self,
        purpose: SecretPurpose,
        owner: &str,
        s: &SealedSecret,
    ) -> Result<Vec<u8>, CryptoError> {
        let found = self.master_id();
        if s.kek_id != found {
            return Err(CryptoError::WrongKey {
                expected: s.kek_id.clone(),
                found,
            });
        }
        open(&self.master.0, &secret_aad(purpose, owner), &s.sealed)
    }

    /// A key derived from the master key for `label` (HMAC-SHA256), never stored.
    pub fn derive_key(&self, label: &str) -> [u8; 32] {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.master.0);
        let mut message = Vec::with_capacity(DERIVE_PREFIX.len() + label.len());
        message.extend_from_slice(DERIVE_PREFIX);
        message.extend_from_slice(label.as_bytes());
        let tag = hmac::sign(&key, &message);
        // An HMAC-SHA256 tag is always 32 bytes, so the copy cannot panic.
        let mut out = [0u8; 32];
        out.copy_from_slice(tag.as_ref());
        out
    }
}

/// What a sealed secret is for. It is part of the associated data, so a
/// secret sealed for one purpose never opens for another (D-0122).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretPurpose {
    /// A user's TOTP secret; the owner is the user ID.
    Totp,
    PhoneCode,
    /// A token signing key's PKCS#8; the owner is its `kid`.
    SigningKey,
    /// An account's Connect HMAC key; the owner is the key's ID.
    ConnectHmac,
    /// The PKCS#8 of an authority of seal certificates; the owner is its ID.
    SealAuthority,
    /// The PKCS#8 of an account's seal key; the owner is the key's ID.
    SealKey,
    /// The client secret at an account's login provider; the owner is the account's ID.
    LoginProvider,
}

impl SecretPurpose {
    /// The purpose's name in the associated data. The names are fixed and
    /// hold no NUL, so the first NUL after the prefix ends the purpose and
    /// no other purpose and owner give the same associated data.
    pub fn as_str(self) -> &'static str {
        match self {
            SecretPurpose::PhoneCode => "phone-code",
            SecretPurpose::Totp => "totp",
            SecretPurpose::SigningKey => "signing-key",
            SecretPurpose::ConnectHmac => "connect-hmac",
            SecretPurpose::SealAuthority => "seal-authority",
            SecretPurpose::SealKey => "seal-key",
            SecretPurpose::LoginProvider => "login-provider",
        }
    }
}

const SECRET_AAD_PREFIX: &[u8] = b"signxline-secret\0";
const DERIVE_PREFIX: &[u8] = b"signxline-derive\0";

/// The associated data of a sealed secret: `"signxline-secret\0" ‖ purpose ‖ "\0" ‖ owner`.
fn secret_aad(purpose: SecretPurpose, owner: &str) -> Vec<u8> {
    let purpose = purpose.as_str();
    let mut aad = Vec::with_capacity(SECRET_AAD_PREFIX.len() + purpose.len() + 1 + owner.len());
    aad.extend_from_slice(SECRET_AAD_PREFIX);
    aad.extend_from_slice(purpose.as_bytes());
    aad.push(0);
    aad.extend_from_slice(owner.as_bytes());
    aad
}

/// A secret sealed under the master key named by `kek_id`. Its `Debug`
/// shows only `kek_id`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedSecret {
    pub kek_id: String,
    #[serde(with = "b64_vec")]
    pub sealed: Vec<u8>,
}

impl fmt::Debug for SealedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedSecret")
            .field("kek_id", &self.kek_id)
            .finish_non_exhaustive()
    }
}

mod b64_vec {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        STANDARD.decode(text).map_err(serde::de::Error::custom)
    }
}

mod b64_array {
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8; 12], s: S) -> Result<S::Ok, S::Error> {
        super::b64_vec::serialize(bytes, s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 12], D::Error> {
        let bytes = super::b64_vec::deserialize(d)?;
        bytes
            .try_into()
            .map_err(|_| serde::de::Error::custom("a nonce must be 12 bytes"))
    }
}
