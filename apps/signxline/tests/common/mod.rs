//! A migrated app on SQLite and disk blobs in a temporary directory.

#![allow(dead_code)]

pub mod rest;

use std::path::Path;
use std::sync::Arc;

use signxline::config::{Config, HostsConfig, Mode};
use signxline::{App, Boot, bootstrap};
use signxline_core::{MasterKey, Secret};
use signxline_store::BlobConfig;

/// A configuration that `serve` accepts: `dev` mode, both listeners on
/// loopback with a port the system picks, and the dev hosts.
pub fn config(dir: &Path) -> Config {
    let mut c = Config::default();
    c.server.mode = Mode::Dev;
    c.server.listen = ([127, 0, 0, 1], 0).into();
    c.server.metrics_listen = ([127, 0, 0, 1], 0).into();
    let dev_hosts = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
    c.hosts = HostsConfig {
        oauth: dev_hosts.clone(),
        rest: dev_hosts,
    };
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

/// A schema of its own in the database of `SIGNXLINE_TEST_PG_URL`.
pub struct PgSchema {
    base: String,
    name: String,
}

impl PgSchema {
    /// `None` without the variable, which skips the PostgreSQL part of a test.
    pub async fn new() -> Option<PgSchema> {
        let Ok(base) = std::env::var("SIGNXLINE_TEST_PG_URL") else {
            println!("skipped: SIGNXLINE_TEST_PG_URL unset");
            return None;
        };
        let name = format!("t_{}", uuid::Uuid::new_v4().simple());
        let schema = PgSchema { base, name };
        schema.run("CREATE SCHEMA", "").await;
        Some(schema)
    }

    pub fn url(&self) -> String {
        let sep = if self.base.contains('?') { '&' } else { '?' };
        format!("{}{sep}options=-c%20search_path%3D{}", self.base, self.name)
    }

    pub async fn drop(self) {
        self.run("DROP SCHEMA", "CASCADE").await;
    }

    async fn run(&self, before: &str, after: &str) {
        use sqlx::Connection;
        let mut c = sqlx::PgConnection::connect(&self.base).await.unwrap();
        let sql = format!("{before} {} {after}", self.name);
        let done = sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&mut c);
        done.await.unwrap();
    }
}
