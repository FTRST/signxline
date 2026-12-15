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
use object_store::{ObjectStore, ObjectStoreExt, PutPayload};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use signxline_core::crypto::{self, CryptoError};
use signxline_core::{AccountId, BlobId, KeyRing, Secret};
use time::OffsetDateTime;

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

#[derive(Clone)]
pub struct Blobs {
    store: Arc<dyn ObjectStore>,
    keys: KeyRing,
}

impl std::fmt::Debug for Blobs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Blobs({})", self.store)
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

impl Blobs {
    pub fn new(cfg: &BlobConfig, keys: KeyRing) -> Result<Blobs, BlobError> {
        let store: Arc<dyn ObjectStore> = match cfg {
            BlobConfig::Disk { path } => {
                std::fs::create_dir_all(path).map_err(|e| {
                    BlobError::Backend(format!("cannot create the blob directory: {e}"))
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
        Ok(Blobs { store, keys })
    }

    /// Encrypts and stores `bytes`. The caller records the returned meta in
    /// its transaction.
    pub async fn put(
        &self,
        account: &Account,
        content_type: &str,
        bytes: &[u8],
    ) -> Result<BlobMeta, BlobError> {
        let account_key = self.keys.account_key(&account.wrapped_key)?;
        let id = BlobId::new();
        let data_key = crypto::new_data_key();
        let sealed = crypto::seal(&data_key, aad(account.id, id).as_bytes(), bytes);
        let wrapped_dek = crypto::wrap_key(&account_key, &kek_id(account.id), &data_key);
        let storage_key = format!("{}/{}", account.id, id);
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
        match self
            .store
            .delete(&Path::from(meta.storage_key.as_str()))
            .await
        {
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
