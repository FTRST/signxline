//! Encrypted blob storage on disk, and on S3 when `SIGNXLINE_TEST_S3_ENDPOINT`
//! is set (`make test-s3` sets it).

use std::path::{Path, PathBuf};

use serde_json::json;
use signxline_core::crypto::CryptoError;
use signxline_core::{AccountId, KeyRing, MasterKey, Secret};
use signxline_store::{Account, BlobConfig, BlobError, Blobs};
use time::OffsetDateTime;

fn account(keys: &KeyRing, name: &str) -> Account {
    Account {
        id: AccountId::new(),
        name: name.to_owned(),
        wrapped_key: keys.new_account_key().1,
        settings: json!({}),
        created_at: OffsetDateTime::now_utc(),
    }
}

fn disk(dir: &Path) -> (Blobs, KeyRing) {
    let keys = KeyRing::new(MasterKey::generate());
    let cfg = BlobConfig::Disk {
        path: dir.to_path_buf(),
    };
    (Blobs::new(&cfg, keys.clone()).unwrap(), keys)
}

fn stored(dir: &Path, storage_key: &str) -> PathBuf {
    dir.join(storage_key)
}

#[tokio::test]
async fn roundtrip_disk() {
    let dir = tempfile::tempdir().unwrap();
    let (blobs, keys) = disk(dir.path());
    let a = account(&keys, "a");
    let meta = blobs
        .put(&a, "application/pdf", b"%PDF-1.7 hello")
        .await
        .unwrap();
    assert_eq!(meta.account_id, a.id);
    assert_eq!(meta.storage_key, format!("{}/{}", a.id, meta.id));
    assert_eq!(meta.size, 14);
    assert_eq!(meta.content_type, "application/pdf");
    let on_disk = std::fs::read(stored(dir.path(), &meta.storage_key)).unwrap();
    assert!(
        !on_disk.windows(5).any(|w| w == b"hello"),
        "stored in the clear"
    );
    assert_eq!(blobs.get(&a, &meta).await.unwrap(), b"%PDF-1.7 hello");
    blobs.delete(&meta).await.unwrap();
    assert!(matches!(
        blobs.get(&a, &meta).await,
        Err(BlobError::NotFound)
    ));
    blobs.delete(&meta).await.unwrap();
    blobs.ping().await.unwrap();
}

#[tokio::test]
async fn tampered_blob_fails() {
    let dir = tempfile::tempdir().unwrap();
    let (blobs, keys) = disk(dir.path());
    let a = account(&keys, "a");
    let meta = blobs.put(&a, "text/plain", b"pay 100").await.unwrap();
    let path = stored(dir.path(), &meta.storage_key);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[14] ^= 1;
    std::fs::write(&path, bytes).unwrap();
    assert!(matches!(
        blobs.get(&a, &meta).await,
        Err(BlobError::Crypto(CryptoError::AuthFailed))
    ));
}

#[tokio::test]
async fn swapped_blob_fails() {
    let dir = tempfile::tempdir().unwrap();
    let (blobs, keys) = disk(dir.path());
    let a = account(&keys, "a");
    let one = blobs.put(&a, "text/plain", b"one").await.unwrap();
    let mut two = blobs.put(&a, "text/plain", b"two").await.unwrap();
    // Everything of blob one moves under blob two's name: its bytes, its
    // data key and its checksum. Only the binding to the blob's ID is left.
    two.wrapped_dek = one.wrapped_dek.clone();
    two.sha256 = one.sha256;
    std::fs::copy(
        stored(dir.path(), &one.storage_key),
        stored(dir.path(), &two.storage_key),
    )
    .unwrap();
    assert!(matches!(
        blobs.get(&a, &two).await,
        Err(BlobError::Crypto(CryptoError::AuthFailed))
    ));
}

#[tokio::test]
async fn other_account_cannot_read() {
    let dir = tempfile::tempdir().unwrap();
    let (blobs, keys) = disk(dir.path());
    let a = account(&keys, "a");
    let b = account(&keys, "b");
    let meta = blobs.put(&a, "text/plain", b"secret").await.unwrap();
    assert!(matches!(
        blobs.get(&b, &meta).await,
        Err(BlobError::Crypto(
            CryptoError::WrongKey { .. } | CryptoError::AuthFailed
        ))
    ));
}

#[tokio::test]
async fn integrity_mismatch_detected() {
    let dir = tempfile::tempdir().unwrap();
    let (blobs, keys) = disk(dir.path());
    let a = account(&keys, "a");
    let mut meta = blobs.put(&a, "text/plain", b"data").await.unwrap();
    meta.sha256[0] ^= 1;
    assert!(matches!(
        blobs.get(&a, &meta).await,
        Err(BlobError::Integrity)
    ));
}

#[tokio::test]
async fn missing_blob_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let (blobs, keys) = disk(dir.path());
    let a = account(&keys, "a");
    let meta = blobs.put(&a, "text/plain", b"gone").await.unwrap();
    std::fs::remove_file(stored(dir.path(), &meta.storage_key)).unwrap();
    assert!(matches!(
        blobs.get(&a, &meta).await,
        Err(BlobError::NotFound)
    ));
}

#[tokio::test]
async fn disk_path_that_is_a_file_fails_ping() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("not-a-dir");
    std::fs::write(&file, b"x").unwrap();
    let keys = KeyRing::new(MasterKey::generate());
    let cfg = BlobConfig::Disk { path: file };
    match Blobs::new(&cfg, keys) {
        Err(_) => {}
        Ok(blobs) => assert!(blobs.ping().await.is_err()),
    }
}

#[test]
fn config_debug_hides_the_secret_key() {
    let cfg: BlobConfig = serde_json::from_value(json!({
        "kind": "s3", "bucket": "b", "endpoint": null, "region": "us-east-1",
        "access_key_id": "AKID", "secret_access_key": "hunter2", "path_style": false
    }))
    .unwrap();
    assert!(!format!("{cfg:?}").contains("hunter2"));
}

#[tokio::test]
async fn roundtrip_s3() {
    let Ok(endpoint) = std::env::var("SIGNXLINE_TEST_S3_ENDPOINT") else {
        println!("skipped: SIGNXLINE_TEST_S3_ENDPOINT unset");
        return;
    };
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} unset"));
    let cfg = BlobConfig::S3 {
        bucket: var("SIGNXLINE_TEST_S3_BUCKET"),
        endpoint: Some(endpoint),
        region: "us-east-1".to_owned(),
        access_key_id: var("SIGNXLINE_TEST_S3_ACCESS_KEY_ID"),
        secret_access_key: Secret(var("SIGNXLINE_TEST_S3_SECRET_ACCESS_KEY")),
        path_style: true,
    };
    let keys = KeyRing::new(MasterKey::generate());
    let blobs = Blobs::new(&cfg, keys.clone()).unwrap();
    let a = account(&keys, "a");
    let meta = blobs.put(&a, "application/pdf", b"%PDF s3").await.unwrap();
    assert_eq!(blobs.get(&a, &meta).await.unwrap(), b"%PDF s3");
    blobs.ping().await.unwrap();
    blobs.delete(&meta).await.unwrap();
    assert!(matches!(
        blobs.get(&a, &meta).await,
        Err(BlobError::NotFound)
    ));
}
