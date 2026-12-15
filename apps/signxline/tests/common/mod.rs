//! A migrated app on SQLite and disk blobs in a temporary directory.

#![allow(dead_code)]

use std::path::Path;
use std::sync::Arc;

use signxline::config::Config;
use signxline::{App, Boot, bootstrap};
use signxline_core::{MasterKey, Secret};
use signxline_store::BlobConfig;

pub fn config(dir: &Path) -> Config {
    let mut c = Config::default();
    c.store.url = format!("sqlite://{}?mode=rwc", dir.join("db.sqlite").display());
    c.blobs = BlobConfig::Disk {
        path: dir.join("blobs"),
    };
    c.crypto.master_key = Some(Secret(MasterKey::generate().to_base64()));
    c
}

pub async fn app(dir: &Path) -> Arc<App> {
    Arc::new(bootstrap(config(dir), Boot::Migrate).await.unwrap())
}
