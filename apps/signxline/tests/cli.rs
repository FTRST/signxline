//! The binary's commands and its start-up refusals.

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use signxline_core::{IntegrationKeyId, KeyRing, MasterKey, SecretPurpose, UserId};
use signxline_store::{LoginSession, Store};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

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

/// What cannot be opened or made is named.
#[test]
fn start_up_names_the_unusable_path() {
    let dir = tempfile::tempdir().unwrap();
    // A file where a folder is needed: no user can make anything below it.
    let blocked = dir.path().join("blocked");
    std::fs::write(&blocked, "").unwrap();
    let run = |url: String, blobs: &Path| {
        let cfg = dir.path().join("c.yaml");
        let blobs = blobs.display();
        let yaml = format!(
            "store:\n  url: {url}\nblobs:\n  kind: disk\n  path: {blobs}\n\
             crypto:\n  master_key: {KEY_A}\n"
        );
        std::fs::write(&cfg, yaml).unwrap();
        let out = signxline(&cfg).arg("migrate").output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        let err = stderr(&out);
        assert_eq!(err.lines().count(), 1, "{err}");
        err
    };
    let db = blocked.join("x.db");
    let err = run(
        format!("sqlite://{}?mode=rwc", db.display()),
        &dir.path().join("b"),
    );
    assert!(
        err.contains(&format!("cannot open {}", db.display())),
        "{err}"
    );
    let blobs = blocked.join("blobs");
    let good = dir.path().join("x.db");
    let err = run(format!("sqlite://{}?mode=rwc", good.display()), &blobs);
    assert!(
        err.contains(&format!("cannot create {}", blobs.display())),
        "{err}"
    );
}

#[test]
fn healthcheck_without_a_server() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("c.yaml");
    // Port 9 is `discard`; nothing listens there.
    std::fs::write(&cfg, "server:\n  listen: 0.0.0.0:9\n").unwrap();
    let out = signxline(&cfg).arg("healthcheck").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(
        err.contains("no answer from http://127.0.0.1:9/readyz"),
        "{err}"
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

// ------------------------------------------- integration keys, consent, TOTP

/// Runs a command that must succeed; its standard output.
fn ok(cfg: &Path, args: &[&str]) -> String {
    let out = signxline(cfg).args(args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", stderr(&out));
    String::from_utf8(out.stdout).unwrap()
}

/// Runs a command that must fail with exit code 1; its standard error.
fn fails(cfg: &Path, args: &[&str]) -> String {
    let out = signxline(cfg).args(args).output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{args:?}: {}", stderr(&out));
    stderr(&out)
}

/// A migrated database with one account and one user, made by the binary.
struct Setup {
    dir: tempfile::TempDir,
    cfg: PathBuf,
    account: String,
    user: String,
}

const EMAIL: &str = "dev+admin@example.test";

fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), Some(KEY_A));
    ok(&cfg, &["migrate"]);
    let account = ok(&cfg, &["account", "create", "--name", "Acme"])
        .trim()
        .to_owned();
    let user = ok(
        &cfg,
        &["user", "create", "--email", EMAIL, "--name", "Dev Admin"],
    )
    .trim()
    .to_owned();
    Setup {
        dir,
        cfg,
        account,
        user,
    }
}

impl Setup {
    /// A new integration key of the account, with `extra` arguments.
    fn key(&self, extra: &[&str]) -> String {
        let mut args = vec![
            "integration-key",
            "create",
            "--account",
            self.account.as_str(),
            "--name",
            "App",
        ];
        args.extend_from_slice(extra);
        let id = ok(&self.cfg, &args).trim().to_owned();
        id.parse::<IntegrationKeyId>().expect("prints the key id");
        id
    }

    /// Runs `f` on the test's store.
    fn store<T>(&self, f: impl AsyncFnOnce(&dyn Store) -> T) -> T {
        let url = format!(
            "sqlite://{}?mode=rwc",
            self.dir.path().join("db.sqlite").display()
        );
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let store = signxline_store::store_from_url(&url).await.unwrap();
            f(&*store).await
        })
    }
}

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

#[test]
fn default_scopes_when_none_given() {
    let s = setup();
    let plain: IntegrationKeyId = s.key(&[]).parse().unwrap();
    let chosen: IntegrationKeyId = s
        .key(&[
            "--scope",
            "extended",
            "--scope",
            "signature",
            "--scope",
            "extended",
        ])
        .parse()
        .unwrap();
    let (plain, chosen) = s.store(async |store: &dyn Store| {
        let mut tx = store.begin().await.unwrap();
        let plain = tx.get_integration_key(plain).await.unwrap().unwrap();
        let chosen = tx.get_integration_key(chosen).await.unwrap().unwrap();
        tx.rollback().await.unwrap();
        (plain, chosen)
    });
    assert_eq!(plain.allowed_scopes, ["signature", "impersonation"]);
    assert!(plain.redirect_uris.is_empty());
    assert_eq!(plain.account_id.to_string(), s.account);
    assert_eq!(chosen.allowed_scopes, ["signature", "extended"]);

    let err = fails(
        &s.cfg,
        &[
            "integration-key",
            "create",
            "--account",
            &s.account,
            "--name",
            "Bad",
            "--scope",
            "admin",
        ],
    );
    assert!(err.contains("unknown scope \"admin\""), "{err}");
}

#[test]
fn integration_key_commands_roundtrip() {
    let s = setup();
    let key = s.key(&["--redirect-uri", "https://app.example.test/cb"]);
    let key_id: IntegrationKeyId = key.parse().unwrap();

    // A client secret, added and removed; removing it again is an error.
    let out = ok(&s.cfg, &["integration-key", "secret", "add", "--key", &key]);
    let secret_id = out
        .lines()
        .find_map(|l| l.strip_prefix("secret_id: "))
        .expect("the secret id is printed")
        .to_owned();
    let remove_secret = [
        "integration-key",
        "secret",
        "remove",
        "--key",
        key.as_str(),
        "--secret",
        secret_id.as_str(),
    ];
    ok(&s.cfg, &remove_secret);
    let err = fails(&s.cfg, &remove_secret);
    assert!(err.contains("has no secret with id"), "{err}");

    for command in ["disable", "enable"] {
        ok(&s.cfg, &["integration-key", command, "--key", &key]);
    }
    let unknown = IntegrationKeyId::new().to_string();
    fails(&s.cfg, &["integration-key", "disable", "--key", &unknown]);

    // An RSA public key from a PEM file, added and removed.
    let (spki, pem) = public_key(0xa7);
    let pem_path = s.dir.path().join("app.pub");
    std::fs::write(&pem_path, pem).unwrap();
    let pem_arg = pem_path.to_str().unwrap();
    let kid = ok(
        &s.cfg,
        &[
            "integration-key",
            "rsa",
            "add",
            "--key",
            &key,
            "--pem",
            pem_arg,
        ],
    );
    let kid: Uuid = kid.trim().parse().expect("prints the kid");
    let stored = s.store(async |store: &dyn Store| {
        let mut tx = store.begin().await.unwrap();
        let keys = tx.rsa_keys(key_id).await.unwrap();
        let hashes = tx.client_secret_hashes(key_id).await.unwrap();
        tx.rollback().await.unwrap();
        (keys, hashes)
    });
    assert_eq!(stored.0.len(), 1);
    assert_eq!((stored.0[0].kid, &stored.0[0].spki_der), (kid, &spki));
    assert!(stored.1.is_empty(), "the secret was removed");

    let kid = kid.to_string();
    let remove_rsa = [
        "integration-key",
        "rsa",
        "remove",
        "--key",
        key.as_str(),
        "--kid",
        kid.as_str(),
    ];
    ok(&s.cfg, &remove_rsa);
    let err = fails(&s.cfg, &remove_rsa);
    assert!(err.contains("has no RSA key with kid"), "{err}");
    let left = s.store(async |store: &dyn Store| {
        let mut tx = store.begin().await.unwrap();
        let keys = tx.rsa_keys(key_id).await.unwrap();
        tx.rollback().await.unwrap();
        keys
    });
    assert!(left.is_empty());

    // A private key is refused with a message that asks for the public one.
    let private_path = s.dir.path().join("app.key");
    std::fs::write(
        &private_path,
        "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n",
    )
    .unwrap();
    let err = fails(
        &s.cfg,
        &[
            "integration-key",
            "rsa",
            "add",
            "--key",
            &key,
            "--pem",
            private_path.to_str().unwrap(),
        ],
    );
    assert!(err.contains("private key"), "{err}");
    assert!(err.contains("public key"), "{err}");

    // An unknown key, or an unknown account, is an error.
    let other = IntegrationKeyId::new().to_string();
    let err = fails(
        &s.cfg,
        &["integration-key", "secret", "add", "--key", &other],
    );
    assert!(err.contains("there is no integration key"), "{err}");
    let err = fails(
        &s.cfg,
        &[
            "integration-key",
            "rsa",
            "add",
            "--key",
            &other,
            "--pem",
            pem_arg,
        ],
    );
    assert!(err.contains("there is no integration key"), "{err}");
    let account = Uuid::new_v4().to_string();
    let err = fails(
        &s.cfg,
        &[
            "integration-key",
            "create",
            "--account",
            &account,
            "--name",
            "X",
        ],
    );
    assert!(err.contains("there is no account"), "{err}");
}

#[test]
fn secret_printed_once_and_stored_hashed() {
    let s = setup();
    let key = s.key(&[]);
    let key_id: IntegrationKeyId = key.parse().unwrap();
    let add = || {
        let out = ok(&s.cfg, &["integration-key", "secret", "add", "--key", &key]);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2, "{} lines", lines.len());
        let id: Uuid = lines[0]
            .strip_prefix("secret_id: ")
            .expect("the secret id first")
            .parse()
            .unwrap();
        let secret = lines[1]
            .strip_prefix("secret: ")
            .expect("the secret second")
            .to_owned();
        assert_eq!(secret.len(), 43, "256 bits in base64url");
        assert_eq!(out.matches(secret.as_str()).count(), 1, "printed once");
        (id, secret)
    };
    let (first_id, first) = add();
    let (second_id, second) = add();
    assert_ne!(first, second);

    let hashes = s.store(async |store: &dyn Store| {
        let mut tx = store.begin().await.unwrap();
        let hashes = tx.client_secret_hashes(key_id).await.unwrap();
        tx.rollback().await.unwrap();
        hashes
    });
    // The store holds the SHA-256 of each secret, and nothing else of it.
    assert_eq!(
        hashes,
        vec![
            (first_id, signxline_oauth::random::hash(&first)),
            (second_id, signxline_oauth::random::hash(&second)),
        ]
    );
    for (_, hash) in &hashes {
        assert_ne!(hash.as_slice(), first.as_bytes());
    }
}

#[test]
fn redirect_uri_rules() {
    use signxline::admin::check_redirect_uri;
    for good in [
        "https://app.example.test/cb",
        "https://app.example.test:8443/oauth/callback?x=1&y=a%20b",
        "https://app.example.test",
        "http://localhost/cb",
        "http://localhost:8080/cb",
        "http://127.0.0.1:3000/cb",
        "http://[::1]:3000/cb",
        "https://[2001:db8::1]/cb",
    ] {
        assert!(check_redirect_uri(good).is_ok(), "{good}");
    }
    for bad in [
        "https://app.example.test/cb#frag",
        "https://app.example.test/cb#",
        "http://app.example.test/cb",
        "http://localhost.example.test/cb",
        "http://127.0.0.2/cb",
        "/cb",
        "app.example.test/cb",
        "ftp://app.example.test/cb",
        "HTTPS://app.example.test/cb",
        "https://App.Example.test/cb",
        "https:///cb",
        "https://",
        "https://user@app.example.test/cb",
        "https://app.example.test:/cb",
        "https://app.example.test:70000/cb",
        "https://app.example.test/c b",
        "https://app.example.test/cb?x=%zz",
        "https://app.example.test/<script>",
        "https://[::1/cb",
        "https://[]/cb",
        "https://./cb",
        "https://../cb",
        "https://-/cb",
        "https://a..b/cb",
        "https://app.example.test./cb",
        "https://-app.example.test/cb",
        "https://app-.example.test/cb",
        "https://[2001:DB8::1]/cb",
        "https://[:::::]/cb",
        "https://[1.2.3.4]/cb",
    ] {
        assert!(check_redirect_uri(bad).is_err(), "{bad}");
    }

    // The command refuses the same, and stores nothing.
    let s = setup();
    let err = fails(
        &s.cfg,
        &[
            "integration-key",
            "create",
            "--account",
            &s.account,
            "--name",
            "App",
            "--redirect-uri",
            "https://app.example.test/cb",
            "--redirect-uri",
            "http://app.example.test/cb",
        ],
    );
    assert!(err.contains("http is allowed only on localhost"), "{err}");
    let err = fails(
        &s.cfg,
        &[
            "integration-key",
            "create",
            "--account",
            &s.account,
            "--name",
            "App",
            "--redirect-uri",
            "https://app.example.test/cb#x",
        ],
    );
    assert!(err.contains("fragment"), "{err}");

    // Several redirect URIs are kept in order, duplicates once.
    let key: IntegrationKeyId = s
        .key(&[
            "--redirect-uri",
            "https://b.example.test/cb",
            "--redirect-uri",
            "http://localhost:8080/cb",
            "--redirect-uri",
            "https://b.example.test/cb",
        ])
        .parse()
        .unwrap();
    let stored = s.store(async |store: &dyn Store| {
        let mut tx = store.begin().await.unwrap();
        let k = tx.get_integration_key(key).await.unwrap().unwrap();
        tx.rollback().await.unwrap();
        k
    });
    assert_eq!(
        stored.redirect_uris,
        ["https://b.example.test/cb", "http://localhost:8080/cb"]
    );
}

#[test]
fn consent_grant_widens() {
    let s = setup();
    let key = s.key(&[]);
    let key_id: IntegrationKeyId = key.parse().unwrap();
    let user: UserId = s.user.parse().unwrap();
    // Runs `consent grant` with `scopes`; its output.
    let grant = |scopes: &[&str]| {
        let mut args = vec![
            "consent",
            "grant",
            "--user",
            s.user.as_str(),
            "--key",
            key.as_str(),
            "--scope",
        ];
        args.extend_from_slice(scopes);
        signxline(&s.cfg).args(&args).output().unwrap()
    };
    let granted = |scopes: &[&str]| {
        let out = grant(scopes);
        assert!(out.status.success(), "{scopes:?}: {}", stderr(&out));
    };
    let refused = |scopes: &[&str]| {
        let out = grant(scopes);
        assert_eq!(out.status.code(), Some(1), "{scopes:?}");
        stderr(&out)
    };
    let consent = || {
        s.store(async |store: &dyn Store| {
            let mut tx = store.begin().await.unwrap();
            let c = tx.get_consent(user, key_id).await.unwrap();
            tx.rollback().await.unwrap();
            c.map(|c| c.scopes)
        })
    };
    let set = |names: &[&str]| {
        names
            .iter()
            .map(|n| (*n).to_owned())
            .collect::<BTreeSet<_>>()
    };

    granted(&["signature"]);
    assert_eq!(consent(), Some(set(&["signature"])));
    granted(&["impersonation"]);
    assert_eq!(consent(), Some(set(&["signature", "impersonation"])));
    // A narrower grant leaves the wider consent as it is.
    granted(&["signature"]);
    assert_eq!(consent(), Some(set(&["signature", "impersonation"])));

    // A scope the key does not allow, an unknown scope, an unknown user or
    // key: refused, and the consent is unchanged.
    let err = refused(&["extended"]);
    assert!(err.contains("does not allow the scope extended"), "{err}");
    let err = refused(&["signature", "root"]);
    assert!(err.contains("unknown scope"), "{err}");
    let nobody = UserId::new().to_string();
    let err = fails(
        &s.cfg,
        &[
            "consent",
            "grant",
            "--user",
            &nobody,
            "--key",
            &key,
            "--scope",
            "signature",
        ],
    );
    assert!(err.contains("there is no user"), "{err}");
    let nothing = IntegrationKeyId::new().to_string();
    let err = fails(
        &s.cfg,
        &[
            "consent",
            "grant",
            "--user",
            &s.user,
            "--key",
            &nothing,
            "--scope",
            "signature",
        ],
    );
    assert!(err.contains("there is no integration key"), "{err}");
    assert_eq!(consent(), Some(set(&["signature", "impersonation"])));
}

/// A login session of `user` whose ID hashes to `hash`, valid for an hour.
fn session(user: UserId, hash: u8) -> LoginSession {
    let now = OffsetDateTime::now_utc();
    LoginSession {
        session_hash: [hash; 32],
        user_id: user,
        created_at: now,
        expires_at: now + Duration::hours(1),
        totp_passed: false,
        totp_failures: 0,
    }
}

#[test]
fn totp_enable_ends_sessions() {
    let s = setup();
    let user: UserId = s.user.parse().unwrap();
    let other: UserId = ok(
        &s.cfg,
        &[
            "user",
            "create",
            "--email",
            "other@example.test",
            "--name",
            "Other",
        ],
    )
    .trim()
    .parse()
    .unwrap();
    let insert = || {
        s.store(async |store: &dyn Store| {
            let mut tx = store.begin().await.unwrap();
            tx.insert_login_session(&session(user, 1)).await.unwrap();
            tx.insert_login_session(&session(user, 2)).await.unwrap();
            tx.insert_login_session(&session(other, 3)).await.unwrap();
            tx.commit().await.unwrap();
        })
    };
    // Which of the three sessions are left.
    let left = || {
        s.store(async |store: &dyn Store| {
            let now = OffsetDateTime::now_utc();
            let mut tx = store.begin().await.unwrap();
            let mut found = Vec::new();
            for hash in [1u8, 2, 3] {
                if tx
                    .get_login_session([hash; 32], now)
                    .await
                    .unwrap()
                    .is_some()
                {
                    found.push(hash);
                }
            }
            tx.rollback().await.unwrap();
            found
        })
    };

    insert();
    assert_eq!(left(), [1, 2, 3]);
    ok(&s.cfg, &["user", "totp", "enable", "--user", &s.user]);
    assert_eq!(
        left(),
        [3],
        "the user's sessions ended, the other user's stay"
    );

    s.store(async |store: &dyn Store| {
        let mut tx = store.begin().await.unwrap();
        tx.delete_login_session([3; 32]).await.unwrap();
        tx.commit().await.unwrap();
    });
    insert();
    ok(&s.cfg, &["user", "totp", "disable", "--user", &s.user]);
    assert_eq!(left(), [3], "disabling ends the user's sessions too");
    let totp = s.store(async |store: &dyn Store| {
        let mut tx = store.begin().await.unwrap();
        let t = tx.get_totp(user).await.unwrap();
        tx.rollback().await.unwrap();
        t
    });
    assert!(totp.is_none(), "TOTP is off");

    // Disabling it again, or for an unknown user, is an error.
    let err = fails(&s.cfg, &["user", "totp", "disable", "--user", &s.user]);
    assert!(err.contains("has no TOTP"), "{err}");
    let nobody = UserId::new().to_string();
    let err = fails(&s.cfg, &["user", "totp", "enable", "--user", &nobody]);
    assert!(err.contains("there is no user"), "{err}");
}

#[test]
fn totp_enable_prints_uri_once() {
    let s = setup();
    let user: UserId = s.user.parse().unwrap();
    let ring = KeyRing::new(MasterKey::from_base64(KEY_A).unwrap());
    let prefix = "otpauth://totp/signxline:dev%2Badmin%40example.test?secret=";
    let suffix = "&issuer=signxline&algorithm=SHA1&digits=6&period=30";

    let enable = || {
        let out = signxline(&s.cfg)
            .args(["user", "totp", "enable", "--user", s.user.as_str()])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        let text = String::from_utf8(out.stdout.clone()).unwrap();
        let line = text.strip_suffix('\n').expect("one line");
        assert!(!line.contains('\n'), "one line");
        let secret = line
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix))
            .expect("the URI has the expected form")
            .to_owned();
        // 20 bytes in base32 without padding.
        assert_eq!(secret.len(), 32);
        assert!(
            secret
                .bytes()
                .all(|b| b.is_ascii_uppercase() || (b'2'..=b'7').contains(&b))
        );
        assert_eq!(text.matches(secret.as_str()).count(), 1, "printed once");
        assert!(!stderr(&out).contains(&secret), "never on standard error");
        secret
    };
    let stored = || {
        s.store(async |store: &dyn Store| {
            let mut tx = store.begin().await.unwrap();
            let t = tx.get_totp(user).await.unwrap();
            tx.rollback().await.unwrap();
            t
        })
    };

    let first = enable();
    let (sealed, last_step) = stored().expect("TOTP is on");
    assert_eq!(last_step, None);
    let plain = ring
        .open_secret(SecretPurpose::Totp, &user.to_string(), &sealed)
        .expect("sealed for this user under the master key");
    assert_eq!(plain.len(), 20);
    assert_eq!(signxline_core::totp::base32_encode(&plain), first);
    assert!(
        ring.open_secret(SecretPurpose::SigningKey, &user.to_string(), &sealed)
            .is_err(),
        "bound to its purpose"
    );

    // Enabling again enrols a new secret in place of the old one.
    let second = enable();
    assert_ne!(first, second);
    let (sealed, _) = stored().expect("TOTP is on");
    let plain = ring
        .open_secret(SecretPurpose::Totp, &user.to_string(), &sealed)
        .unwrap();
    assert_eq!(signxline_core::totp::base32_encode(&plain), second);
}

/// `serve` makes the first token signing key with role `api` or `all`
/// only (spec §7.6): a worker leaves the store without one.
#[tokio::test]
async fn serve_start_makes_first_key_for_api_only() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    for (role, keys) in [
        (signxline::ServeRole::Worker, 0),
        (signxline::ServeRole::All, 1),
    ] {
        let shutdown = tokio_util::sync::CancellationToken::new();
        let stop = shutdown.clone();
        let (served, ()) = tokio::join!(
            signxline::server::serve(
                app.clone(),
                role,
                std::collections::HashMap::new(),
                shutdown
            ),
            async move {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                stop.cancel();
            },
        );
        served.unwrap();

        let mut tx = app.store.begin().await.unwrap();
        let found = tx
            .signing_keys(signxline_store::KeyPurpose::Token)
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(found.len(), keys, "{role:?}: {found:?}");
        assert!(found.iter().all(|k| k.retired_at.is_none()), "{found:?}");
    }
}

/// A configuration `serve` refuses stops it before anything is made or
/// bound: no signing key, and no bind (the test holds the listen port, so
/// a bind before the check would fail with another error).
#[tokio::test]
async fn serve_refuses_config_before_first_key() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path());
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    config.server.listen = port.local_addr().unwrap();
    config.server.mode = signxline::config::Mode::Prod;
    let mut app = signxline::bootstrap(config, signxline::Boot::Migrate)
        .await
        .unwrap();
    common::set_render_for_tests(&mut app);
    let app = std::sync::Arc::new(app);
    for role in [signxline::ServeRole::All, signxline::ServeRole::Api] {
        let err = signxline::server::serve(
            app.clone(),
            role,
            std::collections::HashMap::new(),
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect_err("prod mode without TLS is refused");
        assert!(err.to_string().contains("server.tls"), "{err}");
        assert!(err.to_string().contains("plain HTTP"), "{err}");
    }
    let mut tx = app.store.begin().await.unwrap();
    let found = tx
        .signing_keys(signxline_store::KeyPurpose::Token)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert!(found.is_empty(), "{found:?}");
    drop(port);
}

/// A worker refuses `api` ranges at start-up too (exit 2), naming the
/// setting. The time-out makes a worker that starts fail the test, not hang it.
#[test]
fn worker_refused_api_config_exits_2() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), Some(KEY_A));
    signxline(&cfg).arg("migrate").assert().success();
    let mut yaml = std::fs::read_to_string(&cfg).unwrap();
    yaml.push_str("api:\n  draft_retention_days: 0\n");
    std::fs::write(&cfg, yaml).unwrap();
    let out = signxline(&cfg)
        .args(["serve", "--role", "worker"])
        .timeout(std::time::Duration::from_secs(30))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("api.draft_retention_days"),
        "{}",
        stderr(&out)
    );
}

/// The worker sends the mails, so it needs `signing` and `email` too.
#[test]
fn worker_refused_mail_config_exits_2() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), Some(KEY_A));
    signxline(&cfg).arg("migrate").assert().success();
    let plain = std::fs::read_to_string(&cfg).unwrap();
    for (more, says) in [
        ("", "email is not set"),
        ("email: {driver: log}\n", "signing.url is not set"),
    ] {
        std::fs::write(&cfg, format!("{plain}{more}")).unwrap();
        let out = signxline(&cfg)
            .args(["serve", "--role", "worker"])
            .timeout(std::time::Duration::from_secs(30))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
        assert!(stderr(&out).contains(says), "{}", stderr(&out));
    }
}

/// An out-of-range `render` value refuses `serve` with each of the three
/// roles, exit 2, naming the setting, before anything starts: with roles
/// `api` and `all` before the empty host lists are refused too. The
/// time-out makes a role that starts fail the test, not hang it.
#[test]
fn render_checked_for_every_role() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), Some(KEY_A));
    signxline(&cfg).arg("migrate").assert().success();
    let mut yaml = std::fs::read_to_string(&cfg).unwrap();
    yaml.push_str("render:\n  memory_mib: 255\n");
    std::fs::write(&cfg, yaml).unwrap();
    for role in ["api", "worker", "all"] {
        let out = signxline(&cfg)
            .args(["serve", "--role", role])
            .timeout(std::time::Duration::from_secs(30))
            .output()
            .unwrap();
        let err = stderr(&out);
        assert_eq!(out.status.code(), Some(2), "{role}: {err}");
        assert!(err.contains("render.memory_mib"), "{role}: {err}");
        assert!(!err.contains("hosts.oauth"), "{role}: {err}");
    }
}

/// A font file that can't be used stops `serve` in every role (exit 2), with
/// the setting and the file's name.
#[test]
fn serve_refuses_a_broken_font() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), Some(KEY_A));
    signxline(&cfg).arg("migrate").assert().success();
    let fonts = dir.path().join("fonts");
    std::fs::create_dir(&fonts).unwrap();
    std::fs::write(fonts.join("half.otf"), "OTTO").unwrap();
    let mut yaml = std::fs::read_to_string(&cfg).unwrap();
    yaml.push_str(&format!("completion:\n  font_dir: {}\n", fonts.display()));
    std::fs::write(&cfg, yaml).unwrap();
    for role in ["worker", "api", "all"] {
        let out = signxline(&cfg)
            .args(["serve", "--role", role])
            .timeout(std::time::Duration::from_secs(30))
            .output()
            .unwrap();
        let err = stderr(&out);
        assert_eq!(out.status.code(), Some(2), "{err}");
        assert!(err.contains("completion.font_dir"), "{err}");
        assert!(err.contains("half.otf"), "{err}");
    }
}

/// The binary exits 2 on a refused `serve` configuration, like its other
/// start-up refusals, and names the setting.
#[test]
fn serve_refused_config_exits_2() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), Some(KEY_A));
    signxline(&cfg).arg("migrate").assert().success();
    let out = signxline(&cfg).arg("serve").output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("hosts.oauth is empty"),
        "{}",
        stderr(&out)
    );

    let mut yaml = std::fs::read_to_string(&cfg).unwrap();
    yaml.push_str("hosts:\n  oauth: [auth.example]\n  rest: [api.example]\n");
    std::fs::write(&cfg, yaml).unwrap();
    let out = signxline(&cfg).arg("serve").output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("server.mode is prod"), "{err}");
    assert!(err.contains("server.tls"), "{err}");
    assert!(err.contains("plain HTTP"), "{err}");
}

// ------------------------------------------------------------- dev certs

/// Runs `dev certs` with `args` (no configuration file).
fn dev_certs(args: &[&str]) -> std::process::Output {
    Command::cargo_bin("signxline")
        .unwrap()
        .args(["dev", "certs"])
        .args(args)
        .output()
        .unwrap()
}

const DEV_FILES: [&str; 4] = ["ca.crt", "ca.key", "tls.crt", "tls.key"];

/// The four files' contents in `dir`.
fn dev_files(dir: &Path) -> Vec<Vec<u8>> {
    DEV_FILES
        .iter()
        .map(|f| std::fs::read(dir.join(f)).unwrap())
        .collect()
}

#[test]
fn dev_certs_refuses_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let out_dir = dir.path().join("certs");
    let out_arg = out_dir.to_str().unwrap();

    let first = dev_certs(&["--out", out_arg]);
    assert!(first.status.success(), "{}", stderr(&first));
    let before = dev_files(&out_dir);
    let text = String::from_utf8(first.stdout).unwrap();
    assert!(text.contains("NODE_EXTRA_CA_CERTS="), "{text}");
    assert!(text.contains("certifi"), "{text}");
    assert!(text.contains("PKCS12"), "{text}");
    assert!(text.contains("update-ca-certificates"), "{text}");
    assert!(
        text.contains("cert_file:") && text.contains("key_file:"),
        "{text}"
    );
    assert!(!text.to_ascii_lowercase().contains("docusign"), "{text}");
    assert!(!text.contains("PRIVATE KEY"), "no key is printed: {text}");
    for key in [&before[1], &before[3]] {
        let pem = String::from_utf8(key.clone()).unwrap();
        let body: Vec<&str> = pem.lines().filter(|l| !l.starts_with("-----")).collect();
        assert!(!body.is_empty());
        for line in body {
            assert!(!text.contains(line), "no key is printed");
        }
    }

    // Again without --force: refused, nothing changed.
    let second = dev_certs(&["--out", out_arg]);
    assert!(!second.status.success());
    let err = stderr(&second);
    assert!(err.contains("--force"), "{err}");
    assert!(err.contains("exists"), "{err}");
    assert_eq!(dev_files(&out_dir), before, "unchanged byte for byte");

    // One file is enough to refuse.
    let other = dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("tls.key"), b"mine").unwrap();
    let refused = dev_certs(&["--out", other.to_str().unwrap()]);
    assert!(!refused.status.success());
    assert!(stderr(&refused).contains("tls.key"), "{}", stderr(&refused));
    assert_eq!(std::fs::read(other.join("tls.key")).unwrap(), b"mine");
    for f in ["ca.crt", "ca.key", "tls.crt"] {
        assert!(!other.join(f).exists(), "{f} was written");
    }

    // With --force: replaced, with new keys and certificates.
    let forced = dev_certs(&["--out", out_arg, "--force"]);
    assert!(forced.status.success(), "{}", stderr(&forced));
    let after = dev_files(&out_dir);
    for (i, name) in DEV_FILES.iter().enumerate() {
        assert_ne!(after[i], before[i], "{name} was not replaced");
    }

    // Names are used as given; an empty one is refused.
    let named = dir.path().join("named");
    let out = dev_certs(&[
        "--out",
        named.to_str().unwrap(),
        "--name",
        "app.test",
        "--name",
        "10.0.0.5",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("app.test, 10.0.0.5"), "{text}");
    let empty = dir.path().join("empty");
    let out = dev_certs(&["--out", empty.to_str().unwrap(), "--name", ""]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--name is empty"), "{}", stderr(&out));
    assert!(!empty.join("ca.crt").exists());
}

#[cfg(unix)]
#[test]
fn dev_certs_key_mode_0600() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let out_arg = dir.path().to_str().unwrap();
    let mode = |f: &str| {
        std::fs::metadata(dir.path().join(f))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    for args in [vec!["--out", out_arg], vec!["--out", out_arg, "--force"]] {
        let out = dev_certs(&args);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        assert_eq!(mode("ca.key"), 0o600, "{args:?}");
        assert_eq!(mode("tls.key"), 0o600, "{args:?}");
    }
    // A key file that was wider before --force is 0600 afterwards.
    std::fs::set_permissions(
        dir.path().join("tls.key"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let out = dev_certs(&["--out", out_arg, "--force"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(mode("tls.key"), 0o600);
    assert_eq!(mode("ca.key"), 0o600);
}

#[test]
fn dev_certs_help_names_no_docusign_host() {
    let out = Command::cargo_bin("signxline")
        .unwrap()
        .args(["dev", "certs", "--help"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("localhost"), "{text}");
    assert!(!text.to_ascii_lowercase().contains("docusign"), "{text}");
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

fn invitation_setup(origin: &str) -> (Setup, String) {
    let s = setup();
    let mut cfg = std::fs::read_to_string(&s.cfg).unwrap();
    cfg.push_str("hosts:\n  oauth: [auth.example.org]\n");
    cfg.push_str(origin);
    std::fs::write(&s.cfg, cfg).unwrap();
    let id = UserId::new().to_string();
    let url = format!("sqlite://{}", s.dir.path().join("db.sqlite").display());
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
        sqlx::query("INSERT INTO invitation(id,account_id,name,email,profile_id,added_at)
            SELECT $1,account_id,'Guest','guest@example.org',id,$2 FROM permission_profile WHERE account_id=$3 AND builtin='sender'")
            .bind(&id).bind(OffsetDateTime::UNIX_EPOCH).bind(&s.account).execute(&pool).await.unwrap();
        pool.close().await;
    });
    (s, id)
}

#[test]
fn works_without_mail() {
    let (s, id) = invitation_setup("");
    let args = ["user", "activate", "--account", &s.account, "--user", &id];
    let first = ok(&s.cfg, &args);
    let second = ok(&s.cfg, &args);
    assert_ne!(first, second);
    assert!(second.contains("://auth.example.org/oauth/activate#"));
    s.store(async |store| {
        let mut tx = store.begin().await.unwrap();
        for (link, live) in [(first, false), (second, true)] {
            let token = link.trim().split_once('#').unwrap().1;
            assert_eq!(token.len(), 43);
            assert_eq!(
                tx.invitation(signxline_oauth::random::hash(token))
                    .await
                    .unwrap()
                    .is_some(),
                live
            );
        }
    });
}

#[test]
fn invitation_port_from_config() {
    let (s, id) = invitation_setup("oauth_url: https://auth.example.org:9443\n");
    let link = ok(
        &s.cfg,
        &["user", "activate", "--account", &s.account, "--user", &id],
    );
    assert!(link.starts_with("https://auth.example.org:9443/oauth/activate#"));
}

#[test]
fn unlink_ends_sessions() {
    let s = setup();
    let user: UserId = s.user.parse().unwrap();
    let run = |verb: &str, id: &str, success: bool| {
        let mut args = vec!["user", "identity", verb, "--user", id];
        if verb == "link" {
            args.extend(["--subject", "caseSensitive"]);
        }
        let out = signxline(&s.cfg).args(args).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(if success { 0 } else { 1 }),
            "{}",
            stderr(&out)
        );
        assert!(!stderr(&out).contains("caseSensitive"));
        String::from_utf8(out.stdout).unwrap()
    };
    run("list", &s.user, true);
    let lasts = |after: time::Duration| {
        let at = time::OffsetDateTime::now_utc() + after;
        s.store(async |store| {
            let mut tx = store.begin().await.unwrap();
            let live = tx.take_identity_permit(user, at).await.unwrap();
            tx.rollback().await.unwrap();
            live
        })
    };
    let hour = time::Duration::HOUR;
    run("allow", &s.user, true);
    assert!(lasts(hour * 24 * 14 - hour) && !lasts(hour * 24 * 14 + hour));
    let days = [
        "user", "identity", "allow", "--user", &s.user, "--days", "3",
    ];
    ok(&s.cfg, &days);
    assert!(lasts(hour * 24 * 3 - hour) && !lasts(hour * 24 * 3 + hour));
    run("link", &s.user, false);
    run("unlink", &s.user, false);
    assert!(ok(&s.cfg, &["user", "identity", "allow", "--all"]).contains('1'));
    std::fs::write(
        &s.cfg,
        format!(
            "{}oidc:\n  issuer: https://issuer.test/\n  client_secret_file: /missing\n",
            std::fs::read_to_string(&s.cfg).unwrap()
        ),
    )
    .unwrap();
    for verb in ["list", "allow", "link", "unlink"] {
        run(verb, &UserId::new().to_string(), false);
    }
    run("link", &s.user, true);
    assert!(run("list", &s.user, true).contains("caseSensitive"));
    let other = ok(
        &s.cfg,
        &[
            "user",
            "create",
            "--email",
            "other@example.test",
            "--name",
            "Other",
        ],
    );
    run("link", other.trim(), false);
    s.store(async |store: &dyn Store| {
        let mut tx = store.begin().await.unwrap();
        tx.insert_login_session(&session(user, 1)).await.unwrap();
        tx.permit_identity(user, OffsetDateTime::now_utc() + Duration::days(1))
            .await
            .unwrap();
        tx.commit().await.unwrap();
    });
    run("unlink", &s.user, true);
    assert!(!run("list", &s.user, true).contains("caseSensitive"));
    s.store(async |store: &dyn Store| {
        let mut tx = store.begin().await.unwrap();
        assert!(
            !tx.take_identity_permit(user, OffsetDateTime::now_utc())
                .await
                .unwrap()
        );
        assert_eq!(tx.delete_user_sessions(user).await.unwrap(), 0);
    });
}

#[test]
fn kms_commands_fail_before_opening_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), Some(KEY_A));
    let file = dir.path().join("master");
    for args in [
        vec![
            "keys",
            "generate-master",
            "--wrapped",
            file.to_str().unwrap(),
        ],
        vec!["keys", "wrap-master", "--out", file.to_str().unwrap()],
        vec!["keys", "rewrap-master"],
    ] {
        let out = signxline(&cfg).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(stderr(&out).contains("crypto.") && !stderr(&out).contains(KEY_A));
        assert!(!file.exists());
    }
    let cfg = config(dir.path(), None);
    let yaml = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg,format!("{yaml}crypto:\n  wrapped_master_key_file: {}\n  kms:\n    vault: {{url: https://vault.example, key: example, token_file: missing}}\n",file.display())).unwrap();
    let out = signxline(&cfg).arg("serve").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("crypto.wrapped_master_key_file"));
    assert!(!dir.path().join("db.sqlite").exists());
    let out = signxline(&cfg).arg("healthcheck").output().unwrap();
    assert!(!stderr(&out).contains("master_key"));
    signxline(&cfg).arg("version").assert().success();
}

#[tokio::test]
async fn kms_openbao() {
    let Ok(token) = std::env::var("SIGNXLINE_TEST_BAO_TOKEN_FILE") else {
        println!("skipped: SIGNXLINE_TEST_BAO_TOKEN_FILE unset");
        return;
    };
    let pg = common::PgSchema::new()
        .await
        .expect("OpenBao test needs PostgreSQL");
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("server.yaml");
    let file = dir.path().join("master.wrapped");
    let write = |source: &str| {
        let yaml = format!(
            "store:\n  url: {}\nblobs:\n  kind: disk\n  path: {}\ncrypto:\n  {source}\n  kms:\n    vault:\n      url: http://127.0.0.1:8200\n      key: signxline\n      token_file: {token}\n",
            pg.url(),
            dir.path().join("blobs").display()
        );
        std::fs::write(&cfg, yaml).unwrap();
    };
    let run = |args: &[&str]| {
        let out = signxline(&cfg).args(args).output().unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        if args[0] == "keys" {
            assert!(out.stdout.is_empty());
        }
    };
    write(&format!("master_key: {KEY_A}"));
    run(&["migrate"]);
    run(&["keys", "wrap-master", "--out", file.to_str().unwrap()]);
    write(&format!("wrapped_master_key_file: {}", file.display()));
    run(&["migrate"]);
    run(&["keys", "rewrap-master"]);
    run(&["migrate"]);
    let new = dir.path().join("new.wrapped");
    run(&[
        "keys",
        "generate-master",
        "--wrapped",
        new.to_str().unwrap(),
    ]);
    write(&format!("wrapped_master_key_file: {}", new.display()));
    run(&["keys", "rewrap-master"]);
    pg.drop().await;
}
