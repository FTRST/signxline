//! Encrypted blob storage on disk, and on S3 when `SIGNXLINE_TEST_S3_ENDPOINT`
//! is set (`make test-s3` sets it).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::json;
use signxline_core::crypto::CryptoError;
use signxline_core::{AccountId, KeyRing, MasterKey, Secret};
use signxline_store::{Account, BlobConfig, BlobError, Blobs};
use time::OffsetDateTime;
use uuid::Uuid;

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

/// Writes `key` straight into the disk store, last modified at `at`.
fn write_raw(dir: &Path, key: &str, at: SystemTime) {
    let path = stored(dir, key);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"x").unwrap();
    set_modified(dir, key, at);
}

fn set_modified(dir: &Path, key: &str, at: SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(stored(dir, key))
        .unwrap()
        .set_modified(at)
        .unwrap();
}

#[tokio::test]
async fn list_stale_keeps_only_blob_keys() {
    let dir = tempfile::tempdir().unwrap();
    let (blobs, keys) = disk(dir.path());
    let a = account(&keys, "a");
    let old = blobs.put(&a, "application/pdf", b"%PDF old").await.unwrap();
    let fresh = blobs
        .put(&a, "application/pdf", b"%PDF fresh")
        .await
        .unwrap();
    let two_hours_ago = SystemTime::now() - Duration::from_secs(2 * 3600);
    set_modified(dir.path(), &old.storage_key, two_hours_ago);
    // Keys that are not a blob's, each as old as `old`.
    let guid = || Uuid::new_v4().to_string();
    let others = [
        format!("_health/{}", guid()),
        guid(),
        format!("{}/{}", guid().to_uppercase(), guid()),
        format!("{}/{}", a.id, guid().to_uppercase()),
        format!("{}/{}", a.id, Uuid::new_v4().simple()),
        format!("{}/{}/{}", a.id, guid(), guid()),
    ];
    for key in &others {
        write_raw(dir.path(), key, two_hours_ago);
    }

    let cutoff = OffsetDateTime::now_utc() - time::Duration::hours(1);
    let stale = blobs.list_stale(cutoff).await.unwrap();
    let found: Vec<_> = stale
        .iter()
        .map(|s| (s.account(), s.blob(), s.key()))
        .collect();
    assert_eq!(found, [(a.id, old.id, old.storage_key.clone())]);
    assert!(stale[0].last_modified() < cutoff);

    blobs.delete_stale(&stale[0]).await.unwrap();
    assert!(matches!(
        blobs.get(&a, &old).await,
        Err(BlobError::NotFound)
    ));
    blobs.delete_stale(&stale[0]).await.unwrap();
    // Nothing else was touched.
    assert_eq!(blobs.get(&a, &fresh).await.unwrap(), b"%PDF fresh");
    for key in &others {
        assert!(stored(dir.path(), key).is_file(), "{key}");
    }
    assert!(blobs.list_stale(cutoff).await.unwrap().is_empty());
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

/// `list_stale` on S3, whose listing returns prefixes and pages unlike the
/// disk store: only this account's blob key is listed, not the keys beside
/// it that are not a blob's. The bucket is shared with the other S3 test, so
/// only this account's objects are compared. S3 sets the modification time
/// itself, so the cut-off is in the future.
#[tokio::test]
async fn list_stale_on_s3_keeps_only_blob_keys() {
    use object_store::aws::AmazonS3Builder;
    use object_store::path::Path as Key;
    use object_store::{ObjectStoreExt, PutPayload};

    let Ok(endpoint) = std::env::var("SIGNXLINE_TEST_S3_ENDPOINT") else {
        println!("skipped: SIGNXLINE_TEST_S3_ENDPOINT unset");
        return;
    };
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} unset"));
    let cfg = BlobConfig::S3 {
        bucket: var("SIGNXLINE_TEST_S3_BUCKET"),
        endpoint: Some(endpoint.clone()),
        region: "us-east-1".to_owned(),
        access_key_id: var("SIGNXLINE_TEST_S3_ACCESS_KEY_ID"),
        secret_access_key: Secret(var("SIGNXLINE_TEST_S3_SECRET_ACCESS_KEY")),
        path_style: true,
    };
    let raw = AmazonS3Builder::new()
        .with_bucket_name(var("SIGNXLINE_TEST_S3_BUCKET"))
        .with_region("us-east-1")
        .with_access_key_id(var("SIGNXLINE_TEST_S3_ACCESS_KEY_ID"))
        .with_secret_access_key(var("SIGNXLINE_TEST_S3_SECRET_ACCESS_KEY"))
        .with_virtual_hosted_style_request(false)
        .with_allow_http(endpoint.starts_with("http://"))
        .with_endpoint(endpoint)
        .build()
        .unwrap();
    let keys = KeyRing::new(MasterKey::generate());
    let blobs = Blobs::new(&cfg, keys.clone()).unwrap();
    let a = account(&keys, "a");
    let meta = blobs
        .put(&a, "application/pdf", b"%PDF s3 stale")
        .await
        .unwrap();
    let guid = || Uuid::new_v4().to_string();
    let others = [
        format!("_health/{}", guid()),
        guid(),
        format!("{}/{}", a.id, guid().to_uppercase()),
        format!("{}/{}", a.id, Uuid::new_v4().simple()),
        format!("{}/{}/{}", a.id, guid(), guid()),
    ];
    for key in &others {
        raw.put(&Key::from(key.as_str()), PutPayload::from_static(b"x"))
            .await
            .unwrap();
    }

    let cutoff = OffsetDateTime::now_utc() + time::Duration::hours(1);
    let stale = blobs.list_stale(cutoff).await.unwrap();
    let mine: Vec<_> = stale
        .iter()
        .filter(|s| s.account() == a.id)
        .map(|s| (s.blob(), s.key()))
        .collect();
    assert_eq!(mine, [(meta.id, meta.storage_key.clone())]);

    blobs
        .delete_stale(&stale[stale.iter().position(|s| s.account() == a.id).unwrap()])
        .await
        .unwrap();
    assert!(matches!(
        blobs.get(&a, &meta).await,
        Err(BlobError::NotFound)
    ));
    for key in &others {
        raw.delete(&Key::from(key.as_str())).await.unwrap();
    }
}
