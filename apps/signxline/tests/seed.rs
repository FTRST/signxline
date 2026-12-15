//! The seed file, and the account and user commands.

mod common;

use assert_cmd::Command;
use signxline::admin::{hash_password, verify_password};
use signxline::seed::{SeedReport, apply_seed, parse_seed};
use signxline::{Boot, bootstrap};
use signxline_core::{AccountId, Secret, UserId};
use signxline_store::Role;

const A1: &str = "11111111-1111-4111-8111-111111111111";
const A2: &str = "22222222-2222-4222-8222-222222222222";
const U1: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const U2: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

fn seed_yaml(account_name: &str, password: &str) -> String {
    format!(
        "accounts:
  - id: {A1}
    name: {account_name}
  - id: {A2}
    name: Second Co
users:
  - id: {U1}
    email: Admin@Example.test
    name: Admin
    password: {password}
  - id: {U2}
    email: sender@example.test
    name: Sender
memberships:
  - user: {U1}
    account: {A1}
    default: true
    role: admin
  - user: {U1}
    account: {A2}
    default: false
    role: sender
"
    )
}

fn report(created: u32, updated: u32, unchanged: u32) -> SeedReport {
    SeedReport {
        created,
        updated,
        unchanged,
    }
}

#[tokio::test]
async fn seed_creates_everything() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let seed = parse_seed(&seed_yaml("Example Co", "change-me-now")).unwrap();
    let r = apply_seed(&app, &seed).await.unwrap();
    assert_eq!(r, report(6, 0, 0));
    assert_eq!(r.to_string(), "seed: 6 created, 0 updated, 0 unchanged");
    let mut tx = app.store.begin().await.unwrap();
    let user = tx
        .find_user_by_email("admin@example.test")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(user.id, U1.parse::<UserId>().unwrap());
    assert!(verify_password(
        user.password_hash.as_ref().unwrap(),
        "change-me-now"
    ));
    let sender = tx.get_user(U2.parse().unwrap()).await.unwrap().unwrap();
    assert!(sender.password_hash.is_none());
    let ms = tx.memberships_for_user(user.id).await.unwrap();
    assert_eq!(
        ms.iter()
            .map(|m| (m.account_id.to_string(), m.is_default, m.role))
            .collect::<Vec<_>>(),
        vec![
            (A1.to_owned(), true, Role::Admin),
            (A2.to_owned(), false, Role::Sender)
        ]
    );
    let account = tx.get_account(A1.parse().unwrap()).await.unwrap().unwrap();
    app.keys
        .account_key(&account.wrapped_key)
        .expect("the account key unwraps");
}

#[tokio::test]
async fn seed_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let seed = parse_seed(&seed_yaml("Example Co", "change-me-now")).unwrap();
    apply_seed(&app, &seed).await.unwrap();
    assert_eq!(apply_seed(&app, &seed).await.unwrap(), report(0, 0, 6));
}

#[tokio::test]
async fn seed_updates_changed_name() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    apply_seed(
        &app,
        &parse_seed(&seed_yaml("Example Co", "pw-one")).unwrap(),
    )
    .await
    .unwrap();
    let changed = parse_seed(&seed_yaml("Renamed Co", "pw-one")).unwrap();
    assert_eq!(apply_seed(&app, &changed).await.unwrap(), report(0, 1, 5));
    let new_password = parse_seed(&seed_yaml("Renamed Co", "pw-two")).unwrap();
    assert_eq!(
        apply_seed(&app, &new_password).await.unwrap(),
        report(0, 1, 5)
    );
    let mut tx = app.store.begin().await.unwrap();
    let user = tx.get_user(U1.parse().unwrap()).await.unwrap().unwrap();
    assert!(verify_password(
        user.password_hash.as_ref().unwrap(),
        "pw-two"
    ));
}

#[tokio::test]
async fn seed_keeps_account_key() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    apply_seed(&app, &parse_seed(&seed_yaml("Example Co", "pw")).unwrap())
        .await
        .unwrap();
    let id: AccountId = A1.parse().unwrap();
    let before = app
        .store
        .begin()
        .await
        .unwrap()
        .get_account(id)
        .await
        .unwrap()
        .unwrap();
    apply_seed(&app, &parse_seed(&seed_yaml("Renamed Co", "pw")).unwrap())
        .await
        .unwrap();
    let after = app
        .store
        .begin()
        .await
        .unwrap()
        .get_account(id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.name, "Renamed Co");
    assert_eq!(after.wrapped_key, before.wrapped_key);
}

#[tokio::test]
async fn seed_keeps_password_when_seed_has_none() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    apply_seed(
        &app,
        &parse_seed(&seed_yaml("Example Co", "keep-me")).unwrap(),
    )
    .await
    .unwrap();
    let without = seed_yaml("Example Co", "x").replace("    password: x\n", "");
    assert_eq!(
        apply_seed(&app, &parse_seed(&without).unwrap())
            .await
            .unwrap(),
        report(0, 0, 6)
    );
    let mut tx = app.store.begin().await.unwrap();
    let user = tx.get_user(U1.parse().unwrap()).await.unwrap().unwrap();
    assert!(verify_password(
        user.password_hash.as_ref().unwrap(),
        "keep-me"
    ));
}

#[test]
fn seed_rejects_unknown_field() {
    let top = parse_seed("accounts: []\nusers: []\nmemberships: []\nextra: 1\n").unwrap_err();
    assert!(top.to_string().contains("extra"), "{top}");
    let nested = parse_seed(&format!(
        "accounts:\n  - id: {A1}\n    name: X\n    colour: red\n"
    ))
    .unwrap_err();
    assert!(nested.to_string().contains("colour"), "{nested}");
}

#[tokio::test]
async fn seed_membership_unknown_user_errors() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let yaml = format!(
        "accounts:\n  - id: {A1}\n    name: X\nmemberships:\n  - user: {U2}\n    account: {A1}\n    default: true\n    role: admin\n"
    );
    let err = apply_seed(&app, &parse_seed(&yaml).unwrap())
        .await
        .unwrap_err();
    assert!(err.to_string().contains(U2), "{err}");
    let account = app
        .store
        .begin()
        .await
        .unwrap()
        .get_account(A1.parse().unwrap())
        .await
        .unwrap();
    assert!(account.is_none(), "the seed rolled back");
}

#[test]
fn password_hash_is_argon2id() {
    let hash = hash_password(&Secret("correct horse".into())).unwrap();
    assert!(
        hash.expose().starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
        "{}",
        hash.expose()
    );
    assert!(verify_password(&hash, "correct horse"));
    assert!(!verify_password(&hash, "wrong"));
    assert!(!verify_password(&Secret("not a hash".into()), "x"));
}

#[tokio::test]
async fn user_create_reads_password_from_stdin() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = common::config(dir.path());
    let key = cfg.crypto.master_key.as_ref().unwrap().expose().to_owned();
    let yaml = dir.path().join("c.yaml");
    std::fs::write(
        &yaml,
        format!(
            "store:\n  url: {}\nblobs:\n  kind: disk\n  path: {}\ncrypto:\n  master_key: {key}\n",
            cfg.store.url,
            dir.path().join("blobs").display()
        ),
    )
    .unwrap();
    let run = |args: &[&str], stdin: &str| {
        let out = Command::cargo_bin("signxline")
            .unwrap()
            .arg("--config")
            .arg(&yaml)
            .args(args)
            .write_stdin(stdin)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    run(&["migrate"], "");
    let account = run(&["account", "create", "--name", "Acme"], "");
    let account = account.trim();
    account.parse::<AccountId>().expect("prints the account id");
    let user = run(
        &[
            "user",
            "create",
            "--email",
            "new@example.test",
            "--name",
            "New",
            "--password-stdin",
            "--account",
            account,
            "--role",
            "admin",
        ],
        "s3cret-from-stdin\n",
    );
    let user: UserId = user.trim().parse().expect("prints the user id");
    let app = bootstrap(cfg, Boot::Use).await.unwrap();
    let mut tx = app.store.begin().await.unwrap();
    let stored = tx.get_user(user).await.unwrap().unwrap();
    assert!(verify_password(
        stored.password_hash.as_ref().unwrap(),
        "s3cret-from-stdin"
    ));
    let ms = tx.memberships_for_user(user).await.unwrap();
    assert_eq!(
        (ms.len(), ms[0].is_default, ms[0].role),
        (1, true, Role::Admin)
    );
}
