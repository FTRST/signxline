//! Configuration loading: defaults, then the YAML file, then the environment.

// `figment::Jail` closures return its large error type; that is its API.
#![allow(clippy::result_large_err)]

use figment::Jail;
use signxline::config::load_config;

const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

#[test]
fn env_overrides_nested() {
    Jail::expect_with(|jail| {
        jail.create_file(
            "c.yaml",
            "store:\n  url: sqlite://from-file.db\nserver:\n  listen: 127.0.0.1:1234\n",
        )?;
        jail.set_env("SIGNXLINE_STORE__URL", "sqlite://from-env.db");
        // Not a config key: ignored, like the test suites' own variables.
        jail.set_env("SIGNXLINE_TEST_PG_URL", "postgres://x");
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        assert_eq!(cfg.store.url, "sqlite://from-env.db");
        assert_eq!(cfg.server.listen.port(), 1234);
        assert_eq!(cfg.server.metrics_listen.to_string(), "127.0.0.1:9090");
        Ok(())
    });
}

#[test]
fn defaults_without_a_file() {
    Jail::expect_with(|_| {
        let cfg = load_config(None).unwrap();
        assert_eq!(cfg.server.listen.to_string(), "127.0.0.1:8080");
        assert_eq!(cfg.store.url, "sqlite://signxline.db?mode=rwc");
        assert_eq!(cfg.log.level, "info");
        assert!(matches!(cfg.server.mode, signxline::config::Mode::Prod));
        Ok(())
    });
}

#[test]
fn unknown_top_level_key_errors() {
    Jail::expect_with(|jail| {
        jail.create_file("c.yaml", "stor:\n  url: sqlite://x.db\n")?;
        let err = load_config(Some("c.yaml".as_ref())).unwrap_err();
        assert!(err.to_string().contains("stor"), "{err}");
        Ok(())
    });
}

#[test]
fn both_master_key_sources_error() {
    Jail::expect_with(|jail| {
        jail.create_file(
            "c.yaml",
            &format!("crypto:\n  master_key: {KEY}\n  master_key_file: k.txt\n"),
        )?;
        let err = load_config(Some("c.yaml".as_ref())).unwrap_err();
        assert!(err.to_string().contains("master_key"), "{err}");
        Ok(())
    });
}

#[test]
fn debug_redacts_secrets() {
    Jail::expect_with(|jail| {
        jail.create_file(
            "c.yaml",
            &format!(
                "crypto:\n  master_key: {KEY}\nblobs:\n  kind: s3\n  bucket: b\n  region: r\n  \
                 access_key_id: AKID\n  secret_access_key: s3-hunter2\n  path_style: true\n"
            ),
        )?;
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        let shown = format!("{cfg:?}");
        assert!(
            !shown.contains(KEY) && !shown.contains("s3-hunter2"),
            "{shown}"
        );
        Ok(())
    });
}

#[test]
fn debug_hides_store_url_password() {
    Jail::expect_with(|jail| {
        jail.create_file(
            "c.yaml",
            "store:\n  url: postgres://app:pg-hunter2@db.internal:5432/signxline?sslmode=require\n",
        )?;
        let cfg = load_config(Some("c.yaml".as_ref())).unwrap();
        let shown = format!("{cfg:?}");
        assert!(!shown.contains("pg-hunter2"), "{shown}");
        assert!(shown.contains("db.internal:5432/signxline"), "{shown}");
        // The URL itself is unchanged.
        assert!(cfg.store.url.contains("pg-hunter2"));
        Ok(())
    });
}
