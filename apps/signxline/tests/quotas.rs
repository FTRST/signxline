use assert_cmd::Command;
use serde_json::{Value, json};

#[test]
fn account_quotas() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.yaml");
    let yaml = format!(
        "store:\n  url: sqlite://{}/db?mode=rwc\nblobs:\n  kind: disk\n  path: {}/files\ncrypto:\n  master_key: AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=\nquotas:\n  users: 3\n  storage_mib: 2\n",
        dir.path().display(),
        dir.path().display()
    );
    std::fs::write(&cfg, &yaml).unwrap();
    let run = |args: &[&str]| {
        Command::cargo_bin("signxline")
            .unwrap()
            .arg("--config")
            .arg(&cfg)
            .args(args)
            .assert()
    };
    run(&["migrate"]).success();
    let created = run(&["account", "create", "--name", "Acme"]).success();
    let id = std::str::from_utf8(&created.get_output().stdout)
        .unwrap()
        .trim();
    let usage = || {
        let output = run(&[
            "account",
            "usage",
            "--json",
            "--month",
            "2026-12",
            "--account",
            id,
        ])
        .success();
        let rows: Value = serde_json::from_slice(&output.get_output().stdout).unwrap();
        assert_eq!(rows[0]["name"], "Acme");
        assert_eq!(rows[0]["month"], "2026-12");
        rows[0]["limits"].clone()
    };
    let defaults = usage();
    assert_eq!(defaults["users"], 3);
    run(&[
        "account",
        "quota",
        "set",
        "--account",
        id,
        "--unlimited",
        "users",
        "--envelopes-per-month",
        "0",
        "--recipients-per-day",
        "1",
        "--api-calls-per-hour",
        "9",
        "--api-calls-per-30-seconds",
        "4",
    ])
    .success();
    assert_eq!(
        usage(),
        json!({"users":null,"storage_mib":2,"envelopes_per_month":0,"recipients_per_day":1,"api_calls_per_hour":9,"api_calls_per_30_seconds":4})
    );
    run(&[
        "account",
        "quota",
        "set",
        "--account",
        id,
        "--default",
        "users",
    ])
    .success();
    assert_eq!(usage()["users"], 3);
    run(&["account", "usage", "--month", "2026-13"]).failure();
    run(&[
        "account",
        "quota",
        "set",
        "--account",
        id,
        "--users",
        "1",
        "--default",
        "users",
    ])
    .failure();
    std::fs::write(&cfg, format!("{yaml}  unknown: 4\n")).unwrap();
    run(&["account", "usage"]).failure();
}
