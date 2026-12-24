use aws_lc_rs::hmac;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use signxline_core::crypto::{
    CryptoError, KeyRing, MasterKey, SealedSecret, SecretPurpose, open, seal, unwrap_key, wrap_key,
};
use signxline_core::ids::{AccountId, BlobId, JobId, UserId};
use signxline_core::secret::Secret;

#[test]
fn seal_open_roundtrip() {
    let k = [7u8; 32];
    assert_eq!(open(&k, b"a", &seal(&k, b"a", b"hi")).unwrap(), b"hi");
}

#[test]
fn seal_uses_a_fresh_nonce() {
    let k = [7u8; 32];
    assert_ne!(seal(&k, b"a", b"hi"), seal(&k, b"a", b"hi"));
}

#[test]
fn wrong_aad_fails() {
    let k = [7u8; 32];
    assert!(matches!(
        open(&k, b"b", &seal(&k, b"a", b"hi")),
        Err(CryptoError::AuthFailed)
    ));
}

#[test]
fn flipped_byte_fails() {
    let k = [7u8; 32];
    let mut sealed = seal(&k, b"a", b"hello, world");
    sealed[20] ^= 1;
    assert!(matches!(
        open(&k, b"a", &sealed),
        Err(CryptoError::AuthFailed)
    ));
}

#[test]
fn short_input_is_malformed() {
    assert!(matches!(
        open(&[0; 32], b"", &[0; 10]),
        Err(CryptoError::Malformed)
    ));
}

#[test]
fn wrap_unwrap_roundtrip() {
    let kek = [1u8; 32];
    let key = [2u8; 32];
    let w = wrap_key(&kek, "kek-1", &key);
    assert_eq!(w.kek_id, "kek-1");
    assert_eq!(unwrap_key(&kek, "kek-1", &w).unwrap(), key);
}

#[test]
fn unwrap_with_other_master_reports_ids() {
    let a = KeyRing::new(MasterKey::generate());
    let b = KeyRing::new(MasterKey::generate());
    let (key, wrapped) = a.new_account_key();
    assert_eq!(a.account_key(&wrapped).unwrap(), key);
    match b.account_key(&wrapped) {
        Err(CryptoError::WrongKey { expected, found }) => {
            assert_eq!(expected, a.master_id());
            assert_eq!(found, b.master_id());
        }
        other => panic!("expected WrongKey, got {other:?}"),
    }
}

#[test]
fn wrapped_key_serde_roundtrip() {
    let w = wrap_key(&[1u8; 32], "kek-1", &[2u8; 32]);
    let json = serde_json::to_string(&w).unwrap();
    let back: signxline_core::crypto::WrappedKey = serde_json::from_str(&json).unwrap();
    assert_eq!(back, w);
}

#[test]
fn master_key_base64_must_be_32_bytes() {
    assert!(MasterKey::from_base64("AAAA").is_err());
    let m = MasterKey::generate();
    let again = MasterKey::from_base64(&m.to_base64()).unwrap();
    assert_eq!(again.id(), m.id());
    assert_eq!(m.to_base64().len(), 44);
}

#[test]
fn master_key_id_is_16_hex_chars() {
    let id = MasterKey::generate().id();
    assert_eq!(id.len(), 16);
    assert!(
        id.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
}

#[test]
fn master_key_debug_hides_bytes() {
    let m = MasterKey::generate();
    assert_eq!(format!("{m:?}"), format!("MasterKey({})", m.id()));
}

#[test]
fn ids_roundtrip_lowercase() {
    let id: AccountId = "9F3C2A10-0000-4000-8000-00000000000A".parse().unwrap();
    assert_eq!(id.to_string(), "9f3c2a10-0000-4000-8000-00000000000a");
    let json = serde_json::to_string(&id).unwrap();
    assert_eq!(json, "\"9f3c2a10-0000-4000-8000-00000000000a\"");
    assert_eq!(serde_json::from_str::<AccountId>(&json).unwrap(), id);
}

#[test]
fn new_ids_are_v4_and_distinct() {
    assert_ne!(UserId::new(), UserId::new());
    assert_eq!(BlobId::new().0.get_version_num(), 4);
    assert_eq!(JobId::new().0.get_version_num(), 4);
}

#[test]
fn sealed_secret_roundtrip() {
    let ring = KeyRing::new(MasterKey::generate());
    let sealed = ring.seal_secret(SecretPurpose::Totp, "user-1", b"a throwaway secret");
    assert_eq!(sealed.kek_id, ring.master_id());
    assert_ne!(sealed.sealed, b"a throwaway secret");
    let opened = ring
        .open_secret(SecretPurpose::Totp, "user-1", &sealed)
        .unwrap();
    assert_eq!(opened, b"a throwaway secret");

    let json = serde_json::to_string(&sealed).unwrap();
    let back: SealedSecret = serde_json::from_str(&json).unwrap();
    assert_eq!(back, sealed);
    let opened = ring
        .open_secret(SecretPurpose::Totp, "user-1", &back)
        .unwrap();
    assert_eq!(opened, b"a throwaway secret");
}

#[test]
fn sealed_secret_wrong_owner_fails() {
    let ring = KeyRing::new(MasterKey::generate());
    let sealed = ring.seal_secret(SecretPurpose::Totp, "user-1", b"a throwaway secret");
    assert_eq!(
        ring.open_secret(SecretPurpose::Totp, "user-2", &sealed),
        Err(CryptoError::AuthFailed)
    );
    assert_eq!(
        ring.open_secret(SecretPurpose::SigningKey, "user-1", &sealed),
        Err(CryptoError::AuthFailed)
    );
    assert_eq!(
        ring.open_secret(SecretPurpose::SigningKey, "totp\0user-1", &sealed),
        Err(CryptoError::AuthFailed)
    );
}

#[test]
fn sealed_secret_other_master_reports_ids() {
    let a = KeyRing::new(MasterKey::generate());
    let b = KeyRing::new(MasterKey::generate());
    let sealed = a.seal_secret(SecretPurpose::Totp, "user-1", b"a throwaway secret");
    match b.open_secret(SecretPurpose::Totp, "user-1", &sealed) {
        Err(CryptoError::WrongKey { expected, found }) => {
            assert_eq!(expected, a.master_id());
            assert_eq!(found, b.master_id());
        }
        other => panic!("expected WrongKey, got {other:?}"),
    }
}

#[test]
fn sealed_secret_debug_hides_bytes() {
    let ring = KeyRing::new(MasterKey::generate());
    let sealed = ring.seal_secret(SecretPurpose::Totp, "user-1", b"a throwaway secret");
    assert_eq!(
        format!("{sealed:?}"),
        format!("SealedSecret {{ kek_id: {:?}, .. }}", sealed.kek_id)
    );
}

#[test]
fn derived_keys_differ_by_label_and_master() {
    let master = MasterKey::generate();
    let master_bytes = STANDARD.decode(master.to_base64()).unwrap();
    let ring = KeyRing::new(master.clone());
    let same = KeyRing::new(MasterKey::from_base64(&master.to_base64()).unwrap());
    let other = KeyRing::new(MasterKey::generate());

    let csrf = ring.derive_key("csrf");
    assert_eq!(csrf, ring.derive_key("csrf"));
    assert_eq!(csrf, same.derive_key("csrf"));
    assert_ne!(csrf, ring.derive_key("csrf2"));
    assert_ne!(csrf, ring.derive_key(""));
    assert_ne!(csrf, other.derive_key("csrf"));
    assert_ne!(csrf.as_slice(), master_bytes.as_slice());
}

#[test]
fn secret_debug_redacts() {
    assert_eq!(format!("{:?}", Secret("pw".into())), "Secret(***)");
    assert_eq!(Secret("pw".into()).expose(), "pw");
}

#[test]
fn sealed_secret_and_derived_key_formats_are_fixed() {
    // Stored secrets must keep opening after an upgrade: pin the associated
    // data and the derive message (D-0122) against values built here.
    let master = MasterKey::generate();
    let bytes: [u8; 32] = STANDARD
        .decode(master.to_base64())
        .unwrap()
        .try_into()
        .unwrap();
    let ring = KeyRing::new(master);

    let sealed = ring.seal_secret(SecretPurpose::Totp, "user-1", b"a throwaway secret");
    assert_eq!(
        open(&bytes, b"signxline-secret\0totp\0user-1", &sealed.sealed).unwrap(),
        b"a throwaway secret"
    );
    let sealed = ring.seal_secret(SecretPurpose::SigningKey, "kid-1", b"a throwaway key");
    assert_eq!(
        open(
            &bytes,
            b"signxline-secret\0signing-key\0kid-1",
            &sealed.sealed
        )
        .unwrap(),
        b"a throwaway key"
    );

    let expected = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, &bytes),
        b"signxline-derive\0csrf",
    );
    assert_eq!(ring.derive_key("csrf").as_slice(), expected.as_ref());
}

#[test]
fn a_connect_secret_opens_only_as_one() {
    let ring = KeyRing::new(MasterKey::generate());
    let purposes = [
        SecretPurpose::Totp,
        SecretPurpose::SigningKey,
        SecretPurpose::ConnectHmac,
    ];
    let sealed = ring.seal_secret(SecretPurpose::ConnectHmac, "key-1", b"hmac");
    for purpose in purposes {
        let opened = ring.open_secret(purpose, "key-1", &sealed);
        assert_eq!(
            opened.is_ok(),
            purpose == SecretPurpose::ConnectHmac,
            "{purpose:?}"
        );
    }
    assert!(
        ring.open_secret(SecretPurpose::ConnectHmac, "key-2", &sealed)
            .is_err()
    );
}
