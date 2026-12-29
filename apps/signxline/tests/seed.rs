//! The seed file, and the account and user commands.

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use assert_cmd::Command;
use signxline::admin::{create_user_with_password, hash_password, verify_password};
use signxline::seed::{SeedReport, apply_seed, parse_seed};
use signxline::{App, Boot, bootstrap};
use signxline_core::{AccountId, IntegrationKeyId, Secret, UserId};
use signxline_store::Builtin;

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
            .map(|m| (m.account_id.to_string(), m.is_default, m.profile))
            .collect::<Vec<_>>(),
        vec![
            (A1.to_owned(), true, Builtin::Admin.into()),
            (A2.to_owned(), false, Builtin::Sender.into())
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
    apply_seed(
        &app,
        &parse_seed(&seed_yaml("Example Co", "pw-one")).unwrap(),
    )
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
    apply_seed(
        &app,
        &parse_seed(&seed_yaml("Renamed Co", "pw-one")).unwrap(),
    )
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

    let mut tx = app.store.begin().await.unwrap();
    let mut competing = before;
    competing.wrapped_key = app.keys.new_account_key().1;
    assert!(!tx.insert_account(&competing).await.unwrap());
    assert_eq!(tx.get_account(id).await.unwrap().unwrap(), after);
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

// ------------------------------------------- integration keys and consents

const K1: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const KID: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";

/// Standard base64 with padding, written here so that the test needs no
/// further crate.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 0x3f) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A DER element with `tag` and `contents`.
fn der(tag: u8, contents: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = contents.len();
    if len < 0x80 {
        out.push(len as u8);
    } else if len < 0x100 {
        out.extend_from_slice(&[0x81, len as u8]);
    } else {
        out.extend_from_slice(&[0x82, (len >> 8) as u8, len as u8]);
    }
    out.extend_from_slice(contents);
    out
}

/// The SubjectPublicKeyInfo DER of an RSA public key with an arbitrary odd
/// 2048-bit modulus made from `fill`, and exponent 65537; and its PEM. It is
/// the public half of no key pair anyone holds.
fn public_key(fill: u8) -> (Vec<u8>, String) {
    let mut n = vec![fill; 256];
    n[0] = 0xc5;
    n[255] |= 1;
    let mut integer = vec![0u8];
    integer.extend_from_slice(&n);
    let mut rsa = der(0x02, &integer);
    rsa.extend_from_slice(&der(0x02, &[0x01, 0x00, 0x01]));
    let pkcs1 = der(0x30, &rsa);
    let algorithm = der(
        0x30,
        &[
            0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
        ],
    );
    let mut bits = vec![0u8];
    bits.extend_from_slice(&pkcs1);
    let mut body = algorithm;
    body.extend_from_slice(&der(0x03, &bits));
    let spki = der(0x30, &body);
    let b64 = base64(&spki);
    let mut pem = String::from("-----BEGIN PUBLIC KEY-----\n");
    for line in b64.as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(line).unwrap());
        pem.push('\n');
    }
    pem.push_str("-----END PUBLIC KEY-----\n");
    (spki, pem)
}

/// The seed of `seed_yaml` with one integration key of A1, named `name`,
/// with one RSA key in `pem`, and U1's consent to it for `consent_scopes`.
fn oauth_yaml(name: &str, pem: &str, consent_scopes: &str) -> String {
    let pem: String = pem.lines().map(|l| format!("          {l}\n")).collect();
    format!(
        "{}integration_keys:
  - id: {K1}
    account: {A1}
    name: {name}
    redirect_uris:
      - https://app.example.test/cb
      - http://localhost:8080/cb
    rsa_keys:
      - kid: {KID}
        pem: |
{pem}consents:
  - user: {U1}
    key: {K1}
    scopes: [{consent_scopes}]
",
        seed_yaml("Example Co", "change-me-now")
    )
}

#[tokio::test]
async fn seed_integration_keys_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let (spki, pem) = public_key(0xa7);
    let seed = parse_seed(&oauth_yaml("Example App", &pem, "signature")).unwrap();

    // Six from `seed_yaml`, then the key, its RSA key and the consent.
    assert_eq!(apply_seed(&app, &seed).await.unwrap(), report(9, 0, 0));
    assert_eq!(apply_seed(&app, &seed).await.unwrap(), report(0, 0, 9));

    let key_id: IntegrationKeyId = K1.parse().unwrap();
    let user: UserId = U1.parse().unwrap();
    let kid: uuid::Uuid = KID.parse().unwrap();
    {
        let mut tx = app.store.begin().await.unwrap();
        let key = tx.get_integration_key(key_id).await.unwrap().unwrap();
        assert_eq!(key.account_id.to_string(), A1);
        assert_eq!(key.name, "Example App");
        assert_eq!(
            key.redirect_uris,
            ["https://app.example.test/cb", "http://localhost:8080/cb"]
        );
        assert_eq!(key.allowed_scopes, ["signature", "impersonation"]);
        let rsa = tx.rsa_keys(key_id).await.unwrap();
        assert_eq!(rsa.len(), 1);
        assert_eq!((rsa[0].kid, &rsa[0].spki_der), (kid, &spki));
        assert!(tx.client_secret_hashes(key_id).await.unwrap().is_empty());
        let consent = tx.get_consent(user, key_id).await.unwrap().unwrap();
        assert_eq!(consent.scopes, BTreeSet::from(["signature".to_owned()]));
        tx.rollback().await.unwrap();
    }

    // A wider consent and another public key under the same kid: updated.
    let (other_spki, other_pem) = public_key(0x3c);
    let wider = parse_seed(&oauth_yaml(
        "Example App",
        &other_pem,
        "signature, impersonation",
    ))
    .unwrap();
    assert_eq!(apply_seed(&app, &wider).await.unwrap(), report(0, 2, 7));
    assert_eq!(apply_seed(&app, &wider).await.unwrap(), report(0, 0, 9));
    // A narrower consent in the seed keeps the wider one.
    let narrower = parse_seed(&oauth_yaml("Example App", &other_pem, "signature")).unwrap();
    assert_eq!(apply_seed(&app, &narrower).await.unwrap(), report(0, 0, 9));
    {
        let mut tx = app.store.begin().await.unwrap();
        let rsa = tx.rsa_keys(key_id).await.unwrap();
        assert_eq!(rsa.len(), 1);
        assert_eq!((rsa[0].kid, &rsa[0].spki_der), (kid, &other_spki));
        let consent = tx.get_consent(user, key_id).await.unwrap().unwrap();
        assert_eq!(
            consent.scopes,
            BTreeSet::from(["impersonation".to_owned(), "signature".to_owned()])
        );
        tx.rollback().await.unwrap();
    }

    // An existing key is never changed by the seed: a new name is refused,
    // and nothing of that run is written.
    let renamed = oauth_yaml("Renamed App", &other_pem, "signature")
        .replace("    name: Example Co\n", "    name: Changed Co\n");
    let err = apply_seed(&app, &parse_seed(&renamed).unwrap())
        .await
        .unwrap_err();
    assert!(err.to_string().contains(K1), "{err}");
    let account = app
        .store
        .begin()
        .await
        .unwrap()
        .get_account(A1.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(account.name, "Example Co", "the seed rolled back");

    // A kid another integration key holds is refused, and nothing of that
    // run is written: not even the new key.
    const K2: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
    let taken = oauth_yaml("Second App", &other_pem, "signature").replace(K1, K2);
    let err = apply_seed(&app, &parse_seed(&taken).unwrap())
        .await
        .unwrap_err();
    assert!(
        matches!(err, signxline::seed::SeedError::KidTaken { .. }),
        "{err}"
    );
    {
        let mut tx = app.store.begin().await.unwrap();
        let k2: IntegrationKeyId = K2.parse().unwrap();
        assert_eq!(tx.get_integration_key(k2).await.unwrap(), None);
        let rsa = tx.rsa_keys(key_id).await.unwrap();
        assert_eq!((rsa[0].kid, &rsa[0].spki_der), (kid, &other_spki));
        tx.rollback().await.unwrap();
    }

    // The checks of the commands apply: a private key, an http redirect URI
    // off loopback, an unknown scope.
    let private = oauth_yaml("Example App", &pem, "signature")
        .replace("BEGIN PUBLIC KEY", "BEGIN PRIVATE KEY")
        .replace("END PUBLIC KEY", "END PRIVATE KEY");
    let err = apply_seed(&app, &parse_seed(&private).unwrap())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("private key"), "{err}");
    let http = oauth_yaml("Example App", &pem, "signature")
        .replace("https://app.example.test/cb", "http://app.example.test/cb");
    let err = apply_seed(&app, &parse_seed(&http).unwrap())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("http is allowed only"), "{err}");
    let scope = oauth_yaml("Example App", &pem, "signature, admin");
    let err = apply_seed(&app, &parse_seed(&scope).unwrap())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("unknown scope"), "{err}");
}

#[test]
fn seed_refuses_secret_field() {
    let (_, pem) = public_key(0xa7);
    let base = oauth_yaml("Example App", &pem, "signature");
    let with = |field: &str| {
        base.replace(
            "    name: Example App\n",
            &format!("    name: Example App\n    {field}: not-a-real-secret\n"),
        )
    };
    for field in ["secret", "secrets", "client_secret", "client_secrets"] {
        let err = parse_seed(&with(field)).unwrap_err();
        assert!(err.to_string().contains(field), "{field}: {err}");
        assert!(
            !err.to_string().contains("not-a-real-secret"),
            "the value is not repeated: {err}"
        );
    }
    let top = parse_seed(&format!("{base}client_secrets: []\n")).unwrap_err();
    assert!(top.to_string().contains("client_secrets"), "{top}");
    let private = base.replace(
        &format!("      - kid: {KID}\n"),
        &format!("      - kid: {KID}\n        private_key: x\n"),
    );
    let err = parse_seed(&private).unwrap_err();
    assert!(err.to_string().contains("private_key"), "{err}");
    // Without the extra field the same file parses.
    parse_seed(&base).unwrap();
}

#[tokio::test]
async fn example_oauth_seed_applies() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let plain = parse_seed(include_str!("../../../examples/seed.yaml")).unwrap();
    let oauth = parse_seed(include_str!("../../../examples/seed-oauth.yaml")).unwrap();
    assert_eq!(apply_seed(&app, &plain).await.unwrap(), report(3, 0, 0));
    // The account, user and membership again, then the key and the consent.
    assert_eq!(apply_seed(&app, &oauth).await.unwrap(), report(2, 0, 3));
    assert_eq!(apply_seed(&app, &oauth).await.unwrap(), report(0, 0, 5));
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
    let viewer = run(
        &[
            "user",
            "create",
            "--email",
            "reader@example.test",
            "--name",
            "Reader",
            "--account",
            account,
            "--role",
            "viewer",
        ],
        "",
    );
    let user: UserId = user.trim().parse().expect("prints the user id");
    let app = bootstrap(cfg, Boot::Use).await.unwrap();
    let mut tx = app.store.begin().await.unwrap();
    let reader = tx
        .memberships_for_user(viewer.trim().parse().unwrap())
        .await
        .unwrap();
    assert_eq!(reader[0].profile, Builtin::Viewer.into());
    let stored = tx.get_user(user).await.unwrap().unwrap();
    assert!(verify_password(
        stored.password_hash.as_ref().unwrap(),
        "s3cret-from-stdin"
    ));
    let ms = tx.memberships_for_user(user).await.unwrap();
    assert_eq!(
        (ms.len(), ms[0].is_default, ms[0].profile),
        (1, true, Builtin::Admin.into())
    );
}

#[test]
fn credentials_longer_than_login_accepts_are_refused() {
    use signxline::admin::{AdminError, check_email};

    let longest = "a".repeat(signxline_oauth::MAX_PASSWORD_LEN);
    assert!(hash_password(&Secret(longest.clone())).is_ok());
    // 'é' is two bytes: 513 of them are 1026 bytes in 513 characters.
    let too_long = "é".repeat(signxline_oauth::MAX_PASSWORD_LEN / 2 + 1);
    assert!(matches!(
        hash_password(&Secret(too_long)),
        Err(AdminError::PasswordTooLong)
    ));

    let email = format!("{}@example.com", "a".repeat(signxline_oauth::MAX_EMAIL_LEN));
    assert!(matches!(check_email(&email), Err(AdminError::EmailTooLong)));
    assert!(check_email("user@example.com").is_ok());
}

fn connect_yaml(name: &str, url: &str, more: &str) -> String {
    format!(
        "accounts:
  - id: {A1}
    name: Example Co
connect_configs:
  - account: {A1}
    name: {name}
    url: {url}
    events: [envelope-sent]
{more}"
    )
}

#[tokio::test]
async fn seed_connect_configs() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let apply = |yaml: String| {
        let app = &app;
        async move { apply_seed(app, &parse_seed(&yaml).unwrap()).await }
    };
    let configs = || async {
        let mut tx = app.store.begin().await.unwrap();
        tx.connect_configs(A1.parse().unwrap()).await.unwrap()
    };
    let url = "https://hooks.example.com/in?token=marker";
    let signed = connect_yaml("Orders", url, "    include_hmac: true\n");
    assert_eq!(apply(signed.clone()).await.unwrap(), report(2, 0, 0));
    assert_eq!(apply(signed.clone()).await.unwrap(), report(0, 0, 2));
    let first = configs().await.remove(0);
    assert!(first.enabled && first.users.all);
    assert_eq!(first.settings["url"], url);
    assert_eq!(first.settings["include_hmac"], true);

    // The entry is the whole configuration; the ID stays.
    let plain = connect_yaml("Orders", url, "    enabled: false\n");
    assert_eq!(apply(plain).await.unwrap(), report(0, 1, 1));
    let changed = configs().await.remove(0);
    assert_eq!(changed.connect_id, first.connect_id);
    // Events that wait for it are dropped, as with a `PUT`.
    assert_eq!(changed.generation, first.generation + 1);
    assert!(!changed.enabled);
    assert_eq!(changed.settings["include_hmac"], false);

    // Refused whole, without the URL in the message.
    let account = format!("  - account: {A1}\n");
    let twice = signed.replace(
        "connect_configs:\n",
        &format!("connect_configs:\n{account}    name: Orders\n    url: {url}\n    events: []\n"),
    );
    for bad in [
        connect_yaml("Other", "http://hooks.example.com/?token=marker", ""),
        connect_yaml("Other", "https://10.0.0.1/?token=marker", ""),
        connect_yaml(
            "Other",
            url,
            &format!("    include_data: [{}]\n", "x".repeat(101)),
        ),
        connect_yaml("Other", url, "").replace(&account, &format!("  - account: {A2}\n")),
        twice,
    ] {
        let error = apply(bad).await.unwrap_err().to_string();
        assert!(error.contains("Connect configuration"), "{error}");
        assert!(!error.contains("marker"), "{error}");
    }
    assert_eq!(configs().await.len(), 1);
    for nobody in ["users:", "users: []", "users: null"] {
        let nobody = connect_yaml("Other", url, &format!("    {nobody}\n"));
        let error = parse_seed(&nobody).unwrap_err().to_string();
        assert!(error.contains("names nobody"), "{error}");
        assert!(!error.contains("marker"), "{error}");
    }
    // The API allows two of one name; the seed can't tell which is meant.
    let twin = configs().await.remove(0);
    let mut tx = app.store.begin().await.unwrap();
    tx.insert_connect_config(&twin, 20).await.unwrap().unwrap();
    tx.commit().await.unwrap();
    let error = apply(signed.clone()).await.unwrap_err().to_string();
    assert!(error.contains("several of this name"), "{error}");
    let typo = parse_seed(&connect_yaml("Other", url, "    include_hmca: true\n"));
    assert!(typo.unwrap_err().to_string().contains("include_hmca"));
    let shown = format!("{:?}", parse_seed(&signed).unwrap());
    assert!(!shown.contains("marker"), "{shown}");
}

/// Two at once must not both find that a configuration is missing. SQLite has
/// one writer at a time anyway.
#[tokio::test]
async fn two_seeds_at_once_make_one_configuration() {
    let Some(schema) = common::PgSchema::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path());
    config.store.url = schema.url();
    let app = Arc::new(bootstrap(config, Boot::Migrate).await.unwrap());
    let url = "https://hooks.example.com/";
    let start = parse_seed(&connect_yaml("First", url, "")).unwrap();
    apply_seed(&app, &start).await.unwrap();
    for n in 0..10 {
        let seed = || {
            let app = app.clone();
            let seed = parse_seed(&connect_yaml(&format!("n{n}"), url, "")).unwrap();
            tokio::spawn(async move { apply_seed(&app, &seed).await })
        };
        let (one, two) = (seed(), seed());
        one.await.unwrap().unwrap();
        two.await.unwrap().unwrap();
    }
    let mut tx = app.store.begin().await.unwrap();
    let made = tx.connect_configs(A1.parse().unwrap()).await.unwrap();
    drop(tx);
    assert_eq!(made.len(), 11);
    drop(app);
    schema.drop().await;
}

#[tokio::test]
async fn account_dates() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    dates_of_the_operator(&app, dir.path()).await;
}

#[tokio::test]
async fn account_dates_on_postgres() {
    let Some(schema) = common::PgSchema::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path());
    config.store.url = schema.url();
    let app = bootstrap(config, Boot::Migrate).await.unwrap();
    dates_of_the_operator(&app, dir.path()).await;
    drop(app);
    schema.drop().await;
}

/// The seed and `account set` change the dates of an account, and record it.
async fn dates_of_the_operator(app: &signxline::App, dir: &std::path::Path) {
    let account = A1.parse().unwrap();
    let seed=parse_seed(&format!("accounts:\n  - id: {A1}\n    name: First\n    dateFormat: yyyy-MM-dd\n    timeZone: Asia/Tokyo\n  - id: {A2}\n    name: Second\n")).unwrap();
    apply_seed(app, &seed).await.unwrap();
    let mut tx = app.store.begin().await.unwrap();
    let first = tx.account_dates(account).await.unwrap();
    assert_eq!(first.date_format, "yyyy-MM-dd");
    assert_eq!(first.time_zone, "Asia/Tokyo");
    let second = tx.account_dates(A2.parse().unwrap()).await.unwrap();
    assert_eq!(second.date_format, "MM/dd/yyyy");
    assert_eq!(second.time_zone, "UTC");
    tx.rollback().await.unwrap();
    let cfg = &app.config;
    let key = cfg.crypto.master_key.as_ref().unwrap().expose();
    let yaml = dir.join("c.yaml");
    std::fs::write(
        &yaml,
        format!(
            "store:\n  url: {}\nblobs:\n  kind: disk\n  path: {}\ncrypto:\n  master_key: {key}\n",
            cfg.store.url,
            dir.join("blobs").display()
        ),
    )
    .unwrap();
    let set = |zone: &str| {
        Command::cargo_bin("signxline")
            .unwrap()
            .arg("--config")
            .arg(&yaml)
            .args(["account", "set", "--account", A1, "--time-zone", zone])
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(!set("No/SuchZone"));
    assert!(set("UTC"));
    let mut tx = app.store.begin().await.unwrap();
    let after = tx.account_dates(account).await.unwrap();
    assert_eq!(after.time_zone, "UTC");
    assert_eq!(after.date_format, "yyyy-MM-dd");
    tx.rollback().await.unwrap();

    // The formats of the seed and of the command are recorded without a user. The
    // time zone isn't, nor is what changes nothing.
    apply_seed(app, &seed).await.unwrap();
    for format in ["dd.MM.yyyy", "dd.MM.yyyy", "dd-MM"] {
        let set = Command::cargo_bin("signxline")
            .unwrap()
            .arg("--config")
            .arg(&yaml)
            .args(["account", "set", "--account", A1, "--date-format", format])
            .output()
            .unwrap();
        assert_eq!(set.status.success(), format == "dd.MM.yyyy");
    }
    let mut tx = app.store.begin().await.unwrap();
    let changes = tx.account_changes(account).await.unwrap();
    let formats = changes.iter().map(|(seq, change)| {
        assert_eq!((&change.actor, &change.client_ip), (&None, &None));
        assert_eq!(change.action, "settings");
        let format = &change.details["signDateFormat"];
        (
            *seq,
            format["old"].as_str().unwrap(),
            format["new"].as_str().unwrap(),
        )
    });
    assert_eq!(
        formats.collect::<Vec<_>>(),
        [
            (1, "MM/dd/yyyy", "yyyy-MM-dd"),
            (2, "yyyy-MM-dd", "dd.MM.yyyy")
        ]
    );
    assert_eq!(tx.account_changes(A2.parse().unwrap()).await.unwrap(), []);
}

/// Sets the password rules of an account.
async fn set_rules(app: &App, account: &str, rules: serde_json::Value) {
    let mut tx = app.store.begin().await.unwrap();
    let settings = serde_json::json!({"version": 1, "password": rules});
    let account = account.parse().unwrap();
    tx.set_account_settings(account, &settings).await.unwrap();
    tx.commit().await.unwrap();
}

/// The rules of every account count that the user is in when the command ends.
#[tokio::test]
async fn new_passwords_pass_the_rules_of_every_account() {
    use signxline::admin::{AdminError, create_account, create_user_with_password};
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let create = async |email: &str, password: &str, account: Option<AccountId>| {
        let password = Some(Secret(password.into()));
        let role = account.map(|account| (account, Builtin::Sender));
        create_user_with_password(&app, email, "U", password, role).await
    };
    let strict = create_account(&app, "Strict", None).await.unwrap();
    let strong = serde_json::json!({"passwordStrengthType": "strong"});
    set_rules(&app, &strict.to_string(), strong).await;

    let short = create("a@example.test", "12345", None).await.unwrap_err();
    assert!(matches!(short, AdminError::WeakPassword { .. }), "{short}");
    create("a@example.test", "123456", None).await.unwrap();
    let weak = create("b@example.test", "marker-123456", Some(strict)).await;
    let weak = weak.unwrap_err().to_string();
    assert!(weak.contains("b@example.test"), "{weak}");
    assert!(weak.contains("upper case"), "{weak}");
    assert!(!weak.contains("marker"), "{weak}");
    // Nothing of it was written.
    let mut tx = app.store.begin().await.unwrap();
    assert!(
        tx.find_user_by_email("b@example.test")
            .await
            .unwrap()
            .is_none()
    );
    drop(tx);
    create("b@example.test", "Marker-123456", Some(strict))
        .await
        .unwrap();

    // A seed that adds the user to both accounts.
    let two = |password: &str| {
        let seed = seed_yaml("Example Co", password);
        let member = format!(
            "memberships:\n  - {{user: {U1}, account: {strict}, default: false, role: sender}}\n"
        );
        parse_seed(&seed.replacen("memberships:\n", &member, 1)).unwrap()
    };
    let refused = apply_seed(&app, &two("marker-123456")).await.unwrap_err();
    let refused = refused.to_string();
    assert!(refused.contains("upper case"), "{refused}");
    assert!(!refused.contains("marker"), "{refused}");
    let mut tx = app.store.begin().await.unwrap();
    assert!(tx.get_account(A1.parse().unwrap()).await.unwrap().is_none());
    drop(tx);
    apply_seed(&app, &two("Marker-123456")).await.unwrap();
}

/// Rules are about the next password. The same seed goes on working.
#[tokio::test]
async fn an_old_password_stays() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    apply_seed(
        &app,
        &parse_seed(&seed_yaml("Example Co", "pw-one")).unwrap(),
    )
    .await
    .unwrap();
    // As the versions before let the operator set it.
    let user: UserId = U1.parse().unwrap();
    let mut tx = app.store.begin().await.unwrap();
    let mut row = tx.get_user(user).await.unwrap().unwrap();
    row.password_hash = Some(hash_password(&Secret("old".into())).unwrap());
    tx.upsert_user(&row).await.unwrap();
    tx.commit().await.unwrap();
    let strong = serde_json::json!({"passwordStrengthType": "strong"});
    set_rules(&app, A1, strong).await;

    let same = parse_seed(&seed_yaml("Renamed Co", "old")).unwrap();
    assert_eq!(apply_seed(&app, &same).await.unwrap(), report(0, 1, 5));
    let mut tx = app.store.begin().await.unwrap();
    let hash = tx.get_user(user).await.unwrap().unwrap().password_hash;
    assert!(verify_password(&hash.unwrap(), "old"));
    drop(tx);
    let new = parse_seed(&seed_yaml("Renamed Co", "new")).unwrap();
    assert!(apply_seed(&app, &new).await.is_err());
}

#[tokio::test]
async fn seed_again_changes_no_member() {
    let dir = tempfile::tempdir().unwrap();
    seed_again(common::config(dir.path())).await;
}

#[tokio::test]
async fn postgres_seed_keeps_existing_membership() {
    let Some(schema) = common::PgSchema::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path());
    config.store.url = schema.url();
    seed_again(config).await;
    schema.drop().await;
}

async fn seed_again(config: signxline::config::Config) {
    use sqlx::Connection;
    let url = config.store.url.clone();
    let app = bootstrap(config, Boot::Migrate).await.unwrap();
    let mut seed = parse_seed(&seed_yaml("Example Co", "change-me-now")).unwrap();
    apply_seed(&app, &seed).await.unwrap();
    const OWN: &str = "INSERT INTO permission_profile (account_id, name, settings)
                    SELECT account_id, 'Local', settings FROM permission_profile
                    WHERE account_id = $1 AND builtin = 'admin' RETURNING id";
    let id: i64 = if url.starts_with("sqlite:") {
        let mut c = sqlx::SqliteConnection::connect(&url).await.unwrap();
        sqlx::query_scalar(OWN)
            .bind(A1)
            .fetch_one(&mut c)
            .await
            .unwrap()
    } else {
        let mut c = sqlx::PgConnection::connect(&url).await.unwrap();
        sqlx::query_scalar(OWN)
            .bind(A1)
            .fetch_one(&mut c)
            .await
            .unwrap()
    };
    let user = U1.parse().unwrap();
    let mut tx = app.store.begin().await.unwrap();
    let mut member = tx.memberships_for_user(user).await.unwrap().remove(0);
    member.status = signxline_store::MemberStatus::Closed;
    use signxline_core::rights::{ProfileSettings, Rights};
    member.profile = signxline_store::Profile::Own {
        id,
        rights: Rights::of(&ProfileSettings::builtin(Builtin::Admin)),
    };
    tx.upsert_membership(&member).await.unwrap();
    tx.commit().await.unwrap();
    // Only the destination is listed. The old default must be locked too.
    seed.accounts.clear();
    seed.memberships.remove(0);
    seed.memberships[0].default = true;
    seed.users[0].name = "Renamed".into();
    seed.users[0].password = None;
    if url.starts_with("sqlite:") {
        let mut c = sqlx::SqliteConnection::connect(&url).await.unwrap();
        sqlx::raw_sql(
            "CREATE TRIGGER preserve_member BEFORE UPDATE OF profile_id,status,added_at,closed_at
             ON membership BEGIN SELECT RAISE(ABORT,'rewrote membership'); END",
        )
        .execute(&mut c)
        .await
        .unwrap();
        apply_seed(&app, &seed).await.unwrap();
    } else {
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        let mut blocker = pool.begin().await.unwrap();
        let pid: i32 = sqlx::query_scalar(
            "SELECT pg_backend_pid() FROM account_rights WHERE account_id=$1 FOR UPDATE",
        )
        .bind(A2)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
        let mut run = std::pin::pin!(apply_seed(&app, &seed));
        let blocked = async {
            let waiting = "SELECT EXISTS(SELECT FROM pg_stat_activity
                           WHERE $1 = ANY(pg_blocking_pids(pid)))";
            while !sqlx::query_scalar::<_, bool>(waiting)
                .bind(pid)
                .fetch_one(&pool)
                .await
                .unwrap()
            {}
        };
        tokio::select! {
            result = &mut run => panic!("seed did not wait for rights: {result:?}"),
            () = blocked => {}
        }
        // A1 precedes A2, and both must precede the user's name change.
        let first: Option<String> = sqlx::query_scalar(
            "SELECT account_id FROM account_rights WHERE account_id=$1 FOR UPDATE SKIP LOCKED",
        )
        .bind(A1)
        .fetch_optional(&mut *blocker)
        .await
        .unwrap();
        assert!(first.is_none());
        sqlx::query("SELECT id FROM app_user WHERE id=$1 FOR SHARE NOWAIT")
            .bind(U1)
            .fetch_one(&mut *blocker)
            .await
            .unwrap();
        blocker.commit().await.unwrap();
        run.await.unwrap();
        pool.close().await;
    }
    let mut tx = app.store.begin().await.unwrap();
    member.is_default = false;
    assert!(
        tx.memberships_any_status(user)
            .await
            .unwrap()
            .contains(&member)
    );
    let active = tx.memberships_for_user(user).await.unwrap();
    assert_eq!(active.len(), 1);
    assert!(active[0].is_default);
}

#[tokio::test]
async fn passwords_follow_file_order() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let mut yaml = String::from("users:\n");
    for password in [
        "first-password",
        "first-password",
        "second-password",
        "first-password",
    ] {
        yaml.push_str(&format!(
            "  - id: {U1}\n    name: One\n    email: one@example.test\n    password: {password}\n"
        ));
    }
    let seed = parse_seed(&yaml).unwrap();
    assert_eq!(apply_seed(&app, &seed).await.unwrap(), report(1, 2, 1));
    let mut tx = app.store.begin().await.unwrap();
    let user = tx.get_user(U1.parse().unwrap()).await.unwrap().unwrap();
    assert!(verify_password(
        &user.password_hash.unwrap(),
        "first-password"
    ));
}

async fn waiter(pool: &sqlx::PgPool, pid: i32) -> (i32, String) {
    loop {
        if let Some(row) = sqlx::query_as(
            "SELECT pid, locktype FROM pg_locks
             WHERE NOT granted AND $1 = ANY(pg_blocking_pids(pid))",
        )
        .bind(pid)
        .fetch_optional(pool)
        .await
        .unwrap()
        {
            return row;
        }
    }
}

#[tokio::test]
async fn postgres_seed_keeps_concurrent_creators_key() {
    let Some(schema) = common::PgSchema::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path());
    config.store.url = schema.url();
    let app = bootstrap(config, Boot::Migrate).await.unwrap();
    let pool = sqlx::PgPool::connect(&schema.url()).await.unwrap();
    let mut creator = app.store.begin().await.unwrap();
    let id = A1.parse().unwrap();
    let key = app.keys.new_account_key().1;
    creator
        .insert_account(&signxline_store::Account {
            id,
            name: "Original".into(),
            wrapped_key: key.clone(),
            settings: serde_json::json!({}),
            created_at: time::OffsetDateTime::now_utc(),
        })
        .await
        .unwrap();
    let pid=sqlx::query_scalar("SELECT pid FROM pg_locks WHERE relation='account_rights'::regclass AND mode='RowExclusiveLock'").fetch_one(&pool).await.unwrap();
    let seed = parse_seed(&format!("accounts:\n  - id: {A1}\n    name: Renamed")).unwrap();
    let mut run = std::pin::pin!(apply_seed(&app, &seed));
    tokio::select! {
        result = &mut run => panic!("seed missed creator: {result:?}"),
        _ = waiter(&pool, pid) => {}
    }
    creator.commit().await.unwrap();
    assert_eq!(run.await.unwrap(), report(0, 1, 0));
    let account = app
        .store
        .begin()
        .await
        .unwrap()
        .get_account(id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(account.wrapped_key, key);
    assert_eq!(account.name, "Renamed");
    pool.close().await;
    schema.drop().await;
}

#[tokio::test]
async fn postgres_seeds_wait_in_order_and_recheck_passwords() {
    let Some(schema) = common::PgSchema::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path());
    config.store.url = schema.url();
    let app = bootstrap(config, Boot::Migrate).await.unwrap();
    let pool = sqlx::PgPool::connect(&schema.url()).await.unwrap();
    let mut seed = parse_seed(&seed_yaml("Example", "first-password")).unwrap();
    seed.accounts.clear();
    seed.memberships.clear();
    seed.users[0].password = None;
    apply_seed(&app, &seed).await.unwrap();
    let mut other = parse_seed(&seed_yaml("Example", "first-password")).unwrap();
    other.accounts.clear();
    other.memberships.clear();
    other.users[0].password = None;
    other.users[0].name = "Second seed".into();
    seed.users.reverse();
    seed.users[0].name = "New name".into();
    let password = Secret("second-password".into());
    let hash = hash_password(&password).unwrap();
    seed.users[0].password = Some(password);
    let mut blocker = pool.begin().await.unwrap();
    let pid = sqlx::query_scalar(
        "UPDATE app_user SET password_hash=$1 WHERE id=$2 RETURNING pg_backend_pid()",
    )
    .bind(hash.expose())
    .bind(U2)
    .fetch_one(&mut *blocker)
    .await
    .unwrap();
    let mut first = std::pin::pin!(apply_seed(&app, &seed));
    let (waiting, _) = tokio::select! {
        result = &mut first => panic!("seed missed password writer: {result:?}"),
        row = waiter(&pool, pid) => row
    };
    // U1 comes last in the file, but must already be locked.
    let free: Option<String> =
        sqlx::query_scalar("SELECT id FROM app_user WHERE id=$1 FOR UPDATE SKIP LOCKED")
            .bind(U1)
            .fetch_optional(&mut *blocker)
            .await
            .unwrap();
    assert!(free.is_none());
    let mut second = std::pin::pin!(apply_seed(&app, &other));
    tokio::select! {
        result = &mut second => panic!("second seed did not wait: {result:?}"),
        (_, kind) = waiter(&pool, waiting) => assert_eq!(kind, "advisory")
    }
    blocker.commit().await.unwrap();
    let (a, b) = tokio::join!(first, second);
    a.unwrap();
    b.unwrap();
    let user = app
        .store
        .begin()
        .await
        .unwrap()
        .get_user(U2.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(user.password_hash, Some(hash));
    pool.close().await;
    schema.drop().await;
}

#[tokio::test]
async fn members_of_the_operator_end_invitations() {
    let dir = tempfile::tempdir().unwrap();
    operator_members(common::config(dir.path())).await;
}

#[tokio::test]
async fn postgres_members_of_the_operator_end_invitations() {
    let Some(schema) = common::PgSchema::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path());
    config.store.url = schema.url();
    operator_members(config).await;
    schema.drop().await;
}

async fn operator_members(config: signxline::config::Config) {
    let url = config.store.url.clone();
    let app = bootstrap(config, Boot::Migrate).await.unwrap();
    let mut seed = parse_seed(&seed_yaml("Example Co", "change-me-now")).unwrap();
    let account: AccountId = A1.parse().unwrap();
    let count = async |app: &App| {
        let mut tx = app.store.begin().await.unwrap();
        tx.account_changes(account).await.unwrap()
    };
    apply_seed(&app, &seed).await.unwrap();
    let before = count(&app).await;
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].1.action, "user.add");
    assert_eq!(before[0].1.details["new"]["profile"], "admin");
    assert!(before[0].1.actor.is_none());
    apply_seed(&app, &seed).await.unwrap();
    assert_eq!(count(&app).await.len(), 1);

    let (first, second) = (UserId::new(), UserId::new());
    const INVITE: &str = "INSERT INTO invitation(id,account_id,name,email,profile_id,added_at)
        SELECT $1,account_id,'Guest',$2,id,$3 FROM permission_profile
        WHERE account_id=$4 AND builtin='sender'";
    let now = time::OffsetDateTime::UNIX_EPOCH;
    for (id, email) in [(first, "Guest@example.test"), (second, "two@example.test")] {
        let id = id.to_string();
        if url.starts_with("sqlite:") {
            let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
            let q = sqlx::query(INVITE).bind(id).bind(email).bind(now);
            q.bind(A1).execute(&pool).await.unwrap();
        } else {
            let pool = sqlx::PgPool::connect(&url).await.unwrap();
            let q = sqlx::query(INVITE).bind(id).bind(email).bind(now);
            q.bind(A1).execute(&pool).await.unwrap();
        }
    }
    let role = Some((account, Builtin::Viewer));
    let made = create_user_with_password(&app, "guest@example.test", "Guest", None, role)
        .await
        .unwrap();
    // A member whom the seed gives the address of an invitation.
    // This account isn't in the file.
    seed.users[0].email = "two@example.test".into();
    seed.memberships.remove(0);
    seed.accounts.remove(0);
    apply_seed(&app, &seed).await.unwrap();
    let seeded: UserId = U1.parse().unwrap();
    let mut tx = app.store.begin().await.unwrap();
    for (id, user) in [(first, made), (second, seeded)] {
        assert_eq!(tx.resolve_user(account, id).await.unwrap(), Some(user));
        let old = id.to_string();
        let changes = tx.account_changes(account).await.unwrap();
        let (_, change) = changes
            .iter()
            .find(|(_, c)| c.details["invitationId"] == old)
            .unwrap();
        assert_eq!(change.details["old"], "ActivationSent");
        let expected = if user == made {
            "user.add"
        } else {
            "user.invitation_end"
        };
        assert_eq!(change.action, expected);
    }
    let query = signxline_store::DirectoryQuery {
        page: Some((0, 100)),
        statuses: vec!["active".into(), "activationsent".into(), "closed".into()],
        ..Default::default()
    };
    let page = tx.directory_any_status(account, &query).await.unwrap();
    assert_eq!(page.total, 2);
    assert!(page.rows.iter().all(|u| !u.invited));
}
