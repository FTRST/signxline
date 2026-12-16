//! The binary's commands and its start-up refusals.

use std::path::Path;

use assert_cmd::Command;

const KEY_A: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const KEY_B: &str = "HxwdHh8AAQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRo=";

/// A config in `dir` with a SQLite store and disk blobs there, and the given
/// master key (or none).
fn config(dir: &Path, key: Option<&str>) -> std::path::PathBuf {
    let mut yaml = format!(
        "store:\n  url: sqlite://{}?mode=rwc\nblobs:\n  kind: disk\n  path: {}\n",
        dir.join("db.sqlite").display(),
        dir.join("blobs").display()
    );
    if let Some(key) = key {
        yaml.push_str(&format!("crypto:\n  master_key: {key}\n"));
    }
    let path = dir.join(format!("c-{}.yaml", key.map_or("none", |k| &k[..4])));
    std::fs::write(&path, yaml).unwrap();
    path
}

fn signxline(cfg: &Path) -> Command {
    let mut cmd = Command::cargo_bin("signxline").unwrap();
    cmd.arg("--config").arg(cfg);
    cmd
}

fn stderr(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn serve_refuses_missing_master_key() {
    let dir = tempfile::tempdir().unwrap();
    let out = signxline(&config(dir.path(), None))
        .arg("serve")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains(
            "crypto.master_key or crypto.master_key_file is required; \
         generate one with \"signxline keys generate-master\""
        ),
        "{}",
        stderr(&out)
    );
}

#[test]
fn serve_refuses_pending_migrations() {
    let dir = tempfile::tempdir().unwrap();
    let out = signxline(&config(dir.path(), Some(KEY_A)))
        .arg("serve")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = stderr(&out);
    assert!(
        err.contains("the database schema is at version 0 and this binary needs"),
        "{err}"
    );
    assert!(err.contains("; run \"signxline migrate\" first"), "{err}");
}

#[test]
fn serve_refuses_mismatched_master_key() {
    let dir = tempfile::tempdir().unwrap();
    signxline(&config(dir.path(), Some(KEY_A)))
        .arg("migrate")
        .assert()
        .success();
    let out = signxline(&config(dir.path(), Some(KEY_B)))
        .arg("serve")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = stderr(&out);
    assert!(
        err.contains("master key does not match this database (database expects key id "),
        "{err}"
    );
    assert!(err.contains(", configured key id is "), "{err}");
    assert!(!err.contains(KEY_A) && !err.contains(KEY_B), "{err}");
}

#[test]
fn seed_refuses_pending_migrations() {
    let dir = tempfile::tempdir().unwrap();
    let seed = dir.path().join("seed.yaml");
    std::fs::write(&seed, "accounts: []\nusers: []\nmemberships: []\n").unwrap();
    let out = signxline(&config(dir.path(), Some(KEY_A)))
        .arg("seed")
        .arg(&seed)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("run \"signxline migrate\" first"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn migrate_is_repeatable() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), Some(KEY_A));
    signxline(&cfg).arg("migrate").assert().success();
    signxline(&cfg).arg("migrate").assert().success();
}

#[test]
fn keys_generate_master_prints_44_char_base64() {
    let out = Command::cargo_bin("signxline")
        .unwrap()
        .args(["keys", "generate-master"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let key = String::from_utf8(out.stdout).unwrap();
    assert_eq!(key.trim_end().len(), 44, "{key:?}");
    signxline_core::MasterKey::from_base64(key.trim_end()).unwrap();
}

#[test]
fn keys_rotate_prints_kid() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), Some(KEY_A));
    signxline(&cfg).arg("migrate").assert().success();
    let rotate = || {
        let out = signxline(&cfg)
            .args(["keys", "rotate", "token"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        let text = String::from_utf8(out.stdout).unwrap();
        // One line that holds the kid in its hyphenated form, and nothing else.
        let line = text
            .strip_suffix('\n')
            .unwrap_or_else(|| panic!("{text:?}"));
        let kid = uuid::Uuid::parse_str(line).unwrap_or_else(|_| panic!("{text:?}"));
        assert_eq!(kid.hyphenated().to_string(), line);
        kid
    };
    // The first rotation, on a store without a key, makes the first one.
    let first = rotate();
    let second = rotate();
    assert_ne!(first, second);

    let url = format!(
        "sqlite://{}?mode=rwc",
        dir.path().join("db.sqlite").display()
    );
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let store = signxline_store::store_from_url(&url).await.unwrap();
        let mut tx = store.begin().await.unwrap();
        let live = tx
            .live_signing_key(signxline_store::KeyPurpose::Token)
            .await
            .unwrap()
            .expect("a live key");
        assert_eq!(live.kid, second);
        let all = tx
            .signing_keys(signxline_store::KeyPurpose::Token)
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(all.len(), 2, "{all:?}");
        assert!(
            all.iter().any(|k| k.kid == first && k.retired_at.is_some()),
            "{all:?}"
        );
    });
}

#[test]
fn version_prints_crate_version() {
    let out = Command::cargo_bin("signxline")
        .unwrap()
        .arg("version")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim_end(),
        format!("signxline {}", env!("CARGO_PKG_VERSION"))
    );
}
