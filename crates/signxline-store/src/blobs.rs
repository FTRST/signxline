//! Encrypted blob storage on disk or S3.
//!
//! Each blob has a data key of its own. The blob is sealed with it, bound to
//! `"<account_id>/<blob_id>"` as associated data, and the data key is wrapped
//! with the account key. Stored bytes therefore can't be read without the
//! account's key, moved to another blob, or changed without detection.

use std::path::PathBuf;
use std::sync::Arc;

use object_store::aws::AmazonS3Builder;
use object_store::local::LocalFileSystem;
use object_store::path::Path;
use object_store::{ObjectMeta, ObjectStore, ObjectStoreExt, PutPayload};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use signxline_core::crypto::{self, CryptoError};
use signxline_core::{AccountId, BlobId, KeyRing, Secret};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{Account, BlobMeta};

/// Where blobs live. Its `Debug` output never shows the secret key.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum BlobConfig {
    Disk {
        path: PathBuf,
    },
    S3 {
        bucket: String,
        endpoint: Option<String>,
        region: String,
        access_key_id: String,
        secret_access_key: Secret,
        path_style: bool,
    },
}

#[derive(thiserror::Error, Debug)]
pub enum BlobError {
    #[error("blob not found")]
    NotFound,
    #[error("blob content does not match its recorded SHA-256")]
    Integrity,
    #[error("blob decryption failed: {0}")]
    Crypto(#[from] CryptoError),
    #[error("blob storage error: {0}")]
    Backend(String),
}

impl From<object_store::Error> for BlobError {
    fn from(e: object_store::Error) -> Self {
        match e {
            object_store::Error::NotFound { .. } => BlobError::NotFound,
            other => BlobError::Backend(other.to_string()),
        }
    }
}

#[cfg(feature = "storetest")]
type PutHook = std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;

#[derive(Clone)]
pub struct Blobs {
    store: Arc<dyn ObjectStore>,
    keys: KeyRing,
    #[cfg(feature = "storetest")]
    before_put: Arc<std::sync::Mutex<Option<PutHook>>>,
}

impl std::fmt::Debug for Blobs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Blobs({})", self.store)
    }
}

/// An object whose key has the form of a blob's, `<accountId>/<blobId>`,
/// last modified before a sweep's cut-off (spec §8.3). It names the blob
/// only, never a free key: [`Blobs::delete_stale`] deletes `<accountId>/<blobId>`
/// and nothing else. It holds no secret and no content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaleObject {
    account: AccountId,
    blob: BlobId,
    last_modified: OffsetDateTime,
}

impl StaleObject {
    pub fn account(&self) -> AccountId {
        self.account
    }

    pub fn blob(&self) -> BlobId {
        self.blob
    }

    pub fn last_modified(&self) -> OffsetDateTime {
        self.last_modified
    }

    /// The object's key, `<accountId>/<blobId>`.
    pub fn key(&self) -> String {
        format!("{}/{}", self.account, self.blob)
    }
}

/// The key a data key is wrapped under: one name per account, so a data key
/// presented with another account's key is refused as the wrong key.
fn kek_id(account: AccountId) -> String {
    format!("account:{account}")
}

fn aad(account: AccountId, blob: BlobId) -> String {
    format!("{account}/{blob}")
}

/// A GUID in the one form blob keys use: lower-case and hyphenated, without
/// braces or a prefix.
fn strict_guid(s: &str) -> Option<Uuid> {
    let u = Uuid::parse_str(s).ok()?;
    (u.hyphenated().to_string() == s).then_some(u)
}

/// The account and blob of a key of exactly two segments, each a strict
/// GUID; `None` for every other key.
fn blob_key(key: &str) -> Option<(AccountId, BlobId)> {
    let (account, blob) = key.split_once('/')?;
    Some((AccountId(strict_guid(account)?), BlobId(strict_guid(blob)?)))
}

fn last_modified(meta: &ObjectMeta) -> Result<OffsetDateTime, BlobError> {
    let t = meta.last_modified;
    let nanos = i128::from(t.timestamp()) * 1_000_000_000 + i128::from(t.timestamp_subsec_nanos());
    OffsetDateTime::from_unix_timestamp_nanos(nanos)
        .map_err(|_| BlobError::Backend("an object's modification time is out of range".into()))
}

impl Blobs {
    pub fn new(cfg: &BlobConfig, keys: KeyRing) -> Result<Blobs, BlobError> {
        let store: Arc<dyn ObjectStore> = match cfg {
            BlobConfig::Disk { path } => {
                std::fs::create_dir_all(path).map_err(|e| {
                    BlobError::Backend(format!("cannot create {}: {e}", path.display()))
                })?;
                Arc::new(LocalFileSystem::new_with_prefix(path)?)
            }
            BlobConfig::S3 {
                bucket,
                endpoint,
                region,
                access_key_id,
                secret_access_key,
                path_style,
            } => {
                let mut b = AmazonS3Builder::new()
                    .with_bucket_name(bucket)
                    .with_region(region)
                    .with_access_key_id(access_key_id)
                    .with_secret_access_key(secret_access_key.expose())
                    .with_virtual_hosted_style_request(!path_style);
                if let Some(endpoint) = endpoint {
                    b = b
                        .with_allow_http(endpoint.starts_with("http://"))
                        .with_endpoint(endpoint);
                }
                Arc::new(b.build()?)
            }
        };
        Ok(Blobs {
            store,
            keys,
            #[cfg(feature = "storetest")]
            before_put: Default::default(),
        })
    }

    #[cfg(feature = "storetest")]
    pub fn before_next_put(&self, work: impl Future<Output = ()> + Send + 'static) {
        *self.before_put.lock().unwrap() = Some(Box::pin(work));
    }

    /// Encrypts and stores `bytes`. The caller records the returned meta in
    /// its transaction.
    pub async fn put(
        &self,
        account: &Account,
        content_type: &str,
        bytes: &[u8],
    ) -> Result<BlobMeta, BlobError> {
        self.put_as(account, BlobId::new(), content_type, bytes)
            .await
    }

    /// [`Self::put`] under an ID that was recorded before, so that the object
    /// can be found if its caller stops.
    pub async fn put_as(
        &self,
        account: &Account,
        id: BlobId,
        content_type: &str,
        bytes: &[u8],
    ) -> Result<BlobMeta, BlobError> {
        let account_key = self.keys.account_key(&account.wrapped_key)?;
        let data_key = crypto::new_data_key();
        let sealed = crypto::seal(&data_key, aad(account.id, id).as_bytes(), bytes);
        let wrapped_dek = crypto::wrap_key(&account_key, &kek_id(account.id), &data_key);
        let storage_key = format!("{}/{}", account.id, id);
        #[cfg(feature = "storetest")]
        {
            let hook = self.before_put.lock().unwrap().take();
            if let Some(work) = hook {
                work.await;
            }
        }
        self.store
            .put(&Path::from(storage_key.as_str()), PutPayload::from(sealed))
            .await?;
        Ok(BlobMeta {
            id,
            account_id: account.id,
            sha256: Sha256::digest(bytes).into(),
            size: bytes.len() as u64,
            content_type: content_type.to_owned(),
            wrapped_dek,
            storage_key,
            created_at: OffsetDateTime::now_utc(),
        })
    }

    /// Reads and decrypts a blob of `account`.
    pub async fn get(&self, account: &Account, meta: &BlobMeta) -> Result<Vec<u8>, BlobError> {
        let account_key = self.keys.account_key(&account.wrapped_key)?;
        let data_key = crypto::unwrap_key(&account_key, &kek_id(account.id), &meta.wrapped_dek)?;
        let sealed = self
            .store
            .get(&Path::from(meta.storage_key.as_str()))
            .await?
            .bytes()
            .await?;
        let plain = crypto::open(&data_key, aad(account.id, meta.id).as_bytes(), &sealed)?;
        let sha: [u8; 32] = Sha256::digest(&plain).into();
        if sha != meta.sha256 {
            return Err(BlobError::Integrity);
        }
        Ok(plain)
    }

    /// Deletes a blob. Deleting one that is already gone succeeds, so a
    /// retried job can delete again.
    pub async fn delete(&self, meta: &BlobMeta) -> Result<(), BlobError> {
        self.delete_key(&meta.storage_key).await
    }

    /// The objects whose key is exactly `<accountId>/<blobId>`, both
    /// lower-case hyphenated GUIDs, last modified strictly before
    /// `older_than`, ordered by key. Every other key (`_health/`, one
    /// segment, three or more, upper case, braces) is skipped. It walks the
    /// store one level at a time (`list_with_delimiter`), so it never
    /// descends below an account folder.
    pub async fn list_stale(
        &self,
        older_than: OffsetDateTime,
    ) -> Result<Vec<StaleObject>, BlobError> {
        let mut stale = Vec::new();
        let top = self.store.list_with_delimiter(None).await?;
        for prefix in top.common_prefixes {
            if strict_guid(prefix.as_ref()).is_none() {
                continue;
            }
            let inner = self.store.list_with_delimiter(Some(&prefix)).await?;
            for object in &inner.objects {
                let Some((account, blob)) = blob_key(object.location.as_ref()) else {
                    continue;
                };
                let modified = last_modified(object)?;
                if modified < older_than {
                    stale.push(StaleObject {
                        account,
                        blob,
                        last_modified: modified,
                    });
                }
            }
        }
        stale.sort_by_key(StaleObject::key);
        Ok(stale)
    }

    /// Deletes the object of `object`, `<accountId>/<blobId>`. Deleting one
    /// that is already gone succeeds.
    pub async fn delete_stale(&self, object: &StaleObject) -> Result<(), BlobError> {
        self.delete_key(&object.key()).await
    }

    /// Deletes the object of a blob that has no rows.
    pub async fn delete_unrecorded(
        &self,
        account: AccountId,
        blob: BlobId,
    ) -> Result<(), BlobError> {
        self.delete_key(&format!("{account}/{blob}")).await
    }

    async fn delete_key(&self, key: &str) -> Result<(), BlobError> {
        match self.store.delete(&Path::from(key)).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes, reads and deletes `_health/<uuid>`.
    pub async fn ping(&self) -> Result<(), BlobError> {
        let path = Path::from(format!("_health/{}", uuid::Uuid::new_v4()));
        self.store
            .put(&path, PutPayload::from_static(b"ok"))
            .await?;
        let back = self.store.get(&path).await?.bytes().await?;
        self.store.delete(&path).await?;
        if back.as_ref() == b"ok" {
            Ok(())
        } else {
            Err(BlobError::Backend("health object read back wrong".into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_key_takes_only_two_strict_guids() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(
            blob_key(&format!("{a}/{b}")),
            Some((AccountId(a), BlobId(b)))
        );
        let upper = |u: Uuid| u.to_string().to_uppercase();
        for key in [
            format!("{a}"),
            format!("{a}/"),
            format!("/{b}"),
            format!("{a}/{b}/{b}"),
            format!("_health/{b}"),
            format!("{}/{b}", upper(a)),
            format!("{a}/{}", upper(b)),
            format!("{{{a}}}/{b}"),
            format!("{a}/{{{b}}}"),
            format!("{}/{b}", a.simple()),
            format!("{a}/{}", b.urn()),
            format!(" {a}/{b}"),
        ] {
            assert_eq!(blob_key(&key), None, "{key}");
        }
    }
}
