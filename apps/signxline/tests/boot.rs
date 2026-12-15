//! Start-up order: `migrate` refuses before it changes anything, and two
//! `migrate` runs at once both succeed.

mod common;

use std::sync::Arc;

use assert_cmd::Command;
use signxline::{Boot, BootError, bootstrap};
use signxline_core::{MasterKey, Secret};
use signxline_store::{SchemaState, store_from_url};

#[tokio::test]
async fn migrate_refuses_mismatched_master_key_without_migrating() {
    let dir = tempfile::tempdir().unwrap();
    let config = common::config(dir.path());
    let store = store_from_url(&config.store.url).await.unwrap();
    // The database is at version 1 and belongs to another key.
    let first = &store.migrations()[..1];
    store.migrate_with(first).await.unwrap();
    store
        .init_instance(&MasterKey::generate().id())
        .await
        .unwrap();
    let err = bootstrap(config, Boot::Migrate)
        .await
        .err()
        .expect("refused");
    assert!(matches!(err, BootError::MasterKeyMismatch { .. }), "{err}");
    let binary = store.migrations().last().unwrap().version;
    assert_eq!(
        store.check_schema(store.migrations()).await.unwrap(),
        SchemaState::Pending { db: 1, binary },
        "nothing was migrated"
    );
}

#[tokio::test]
async fn racing_bootstraps_share_one_instance() {
    let dir = tempfile::tempdir().unwrap();
    let config = common::config(dir.path());
    // Create the schema, but not the instance row, so both race on it.
    let store = store_from_url(&config.store.url).await.unwrap();
    store.migrate().await.unwrap();
    let (a, b) = tokio::join!(
        bootstrap(config.clone(), Boot::Migrate),
        bootstrap(config.clone(), Boot::Migrate)
    );
    a.unwrap();
    b.unwrap();
    // And another key is still refused.
    let mut other = config;
    other.crypto.master_key = Some(Secret(MasterKey::generate().to_base64()));
    assert!(matches!(
        bootstrap(other, Boot::Migrate).await.err(),
        Some(BootError::MasterKeyMismatch { .. })
    ));
}

/// Two `signxline migrate` processes on a fresh SQLite file, as when two
/// containers start together. Repeated, since the race is timing-dependent.
#[test]
fn concurrent_migrate_processes_both_succeed() {
    for round in 0..15 {
        let dir = tempfile::tempdir().unwrap();
        let config = common::config(dir.path());
        let yaml = dir.path().join("c.yaml");
        std::fs::write(
            &yaml,
            format!(
                "store:\n  url: {}\nblobs:\n  kind: disk\n  path: {}\ncrypto:\n  master_key: {}\n",
                config.store.url,
                dir.path().join("blobs").display(),
                config.crypto.master_key.as_ref().unwrap().expose()
            ),
        )
        .unwrap();
        let yaml = Arc::new(yaml);
        let runs: Vec<_> = (0..2)
            .map(|_| {
                let yaml = yaml.clone();
                std::thread::spawn(move || {
                    Command::cargo_bin("signxline")
                        .unwrap()
                        .arg("--config")
                        .arg(&*yaml)
                        .arg("migrate")
                        .output()
                        .unwrap()
                })
            })
            .collect();
        for run in runs {
            let out = run.join().unwrap();
            assert!(
                out.status.success(),
                "round {round}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}
