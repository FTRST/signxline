use assert_cmd::Command;
use serde_json::json;

mod common;
#[tokio::test]
async fn sqlite_commands() {
    commands(None).await;
}
#[tokio::test]
async fn postgres_commands() {
    let Some(pg) = common::PgSchema::new().await else {
        return;
    };
    commands(Some(pg.url())).await;
    pg.drop().await;
}
async fn commands(pg: Option<String>) {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.yaml");
    let url = pg
        .clone()
        .unwrap_or_else(|| format!("sqlite://{}/db?mode=rwc", dir.path().display()));
    let yaml = format!(
        "store:\n  url: {url}\nblobs:\n  kind: disk\n  path: {}/files\ncrypto:\n  master_key: AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=\n",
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
    for (level, reason) in [("sending", "first"), ("all", "second")] {
        run(&[
            "account",
            "suspend",
            "--account",
            id,
            "--level",
            level,
            "--reason",
            reason,
        ])
        .success();
    }
    run(&["account", "resume", "--account", id]).success();
    let unknown = "aaaaaaaa-aaaa-4aaa-aaaa-aaaaaaaaaaaa";
    run(&["account", "resume", "--account", unknown]).failure();
    run(&[
        "account",
        "suspend",
        "--account",
        unknown,
        "--level",
        "all",
        "--reason",
        "test",
    ])
    .failure();
    let sql = "SELECT action,CAST(details AS TEXT) FROM account_change
             WHERE action IN ('account.suspend','account.resume') ORDER BY seq";
    let log: Vec<(String, String)> = if pg.is_some() {
        let db = sqlx::PgPool::connect(&url).await.unwrap();
        let rows = sqlx::query_as(sql).fetch_all(&db).await.unwrap();
        db.close().await;
        rows
    } else {
        let db = sqlx::SqlitePool::connect(&url).await.unwrap();
        sqlx::query_as(sql).fetch_all(&db).await.unwrap()
    };
    assert_eq!(log.len(), 3);
    for ((action, details), (name, level, reason)) in log.iter().zip([
        ("account.suspend", "sending", "first"),
        ("account.suspend", "all", "second"),
        ("account.resume", "all", "second"),
    ]) {
        assert_eq!(action, name);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(details).unwrap(),
            json!({"level":level,"reason":reason})
        );
    }
}
use axum::http::Method;
use common::rest::rest;
use signxline::worker::{JobError, connect_handlers, mail_handlers};
use signxline_store::{
    AUTHORIZATION_KIND, CONNECT_DELIVER_KIND, DeliveryStatus, INVITATION_KIND, Suspension,
    SuspensionLevel,
};
use std::time::Duration;
#[tokio::test]
async fn sqlite_workers() {
    workers(None).await;
}
#[tokio::test]
async fn postgres_workers() {
    let Some(pg) = common::PgSchema::new().await else {
        return;
    };
    workers(Some(pg.url())).await;
    pg.drop().await;
}
async fn workers(pg: Option<String>) {
    let e = rest(|config| {
        config.oauth_url = Some("https://localhost:9443".parse().unwrap());
        if let Some(url) = pg {
            config.store.url = url;
        }
    })
    .await;
    e.call(
        Method::POST,
        "/users",
        json!({"newUsers":[{"userName":"Guest","email":"guest@example.test"}]}),
    )
    .await;
    let mut tx = e.app.store.begin().await.unwrap();
    let mut agent = tx.get_user(e.admin).await.unwrap().unwrap();
    agent.id = signxline_core::UserId::new();
    agent.name = "Agent".into();
    agent.email = "agent@example.test".into();
    tx.upsert_user(&agent).await.unwrap();
    let mut m = tx.memberships_for_user(e.admin).await.unwrap().remove(0);
    m.user_id = agent.id;
    tx.upsert_membership(&m).await.unwrap();
    tx.commit().await.unwrap();
    let grant = json!({"agentUser":{"userId":agent.id},"permission":"Manage"});
    let path = format!("/users/{}/authorization", e.admin);
    e.call(Method::POST, &path, grant).await;
    use base64::{Engine, engine::general_purpose::STANDARD};
    e.call(Method::POST,"/envelopes",json!({
"status":"sent","documents":[{"documentId":"1","name":"a.pdf","documentBase64":STANDARD.encode(common::pdf_noting("test"))}],
"recipients":{"signers":[{"recipientId":"1","name":"Ann","email":"ann@example.test"}]},
"eventNotification":{"url":"https://example.org/hook","events":["envelope-sent"],"eventData":{"version":"restv2.1"}}
})).await;
    let mut tx = e.app.store.begin().await.unwrap();
    let lock = tx.change_rights(e.account).await.unwrap();
    tx.set_suspension(
        &lock,
        Some(&Suspension {
            level: SuspensionLevel::All,
            reason: "private".into(),
            since: time::OffsetDateTime::now_utc(),
        }),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let handlers = mail_handlers(&e.app).unwrap();
    for kind in [INVITATION_KIND, AUTHORIZATION_KIND, CONNECT_DELIVER_KIND] {
        let jobs = e
            .app
            .store
            .claim_jobs("test", &[kind], 10, Duration::from_secs(60))
            .await
            .unwrap();
        assert_eq!(jobs.len(), 1, "{kind}");
        let job = &jobs[0];
        if kind == CONNECT_DELIVER_KIND {
            connect_handlers(&e.app.config.connect).unwrap()[kind]
                .run(&e.app, job)
                .await
                .unwrap();
            let id = job.payload["deliveryId"].as_str().unwrap().parse().unwrap();
            let row = e
                .app
                .store
                .begin()
                .await
                .unwrap()
                .get_delivery(e.account, id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.status, DeliveryStatus::Failed);
            assert_eq!(row.last_error.as_deref(), Some("account suspended"));
        } else {
            assert!(
                matches!(handlers[kind].run(&e.app,job).await,Err(JobError::Permanent(reason)) if reason=="account suspended")
            );
        }
    }
    for path in ["/settings", "/groups", "/users", "/permission_profiles/1"] {
        let (status, body) = e.send(Method::PUT, path, json!({})).await;
        assert_eq!(status, 403, "{path} {body}");
        assert_eq!(body["errorCode"], "ACCOUNT_SUSPENDED");
    }
}

#[test]
fn report_address() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path());
    for (url, valid) in [
        ("https://example.org/report", true),
        ("mailto:help@example.org", true),
        ("http://example.org", false),
        ("javascript:alert(1)", false),
        ("mailto:", false),
    ] {
        config.abuse_url = Some(url.parse().unwrap());
        assert_eq!(
            signxline::config::check_mail_config(&config).is_ok(),
            valid,
            "{url}"
        );
    }
}

/// Who may open the operator's page is the command line's to say.
#[test]
fn operators() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.yaml");
    let path = dir.path().display();
    let yaml = format!(
        "store:\n  url: sqlite://{path}/db?mode=rwc\nblobs:\n  kind: disk\n  path: {path}/files\ncrypto:\n  master_key: AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=\n"
    );
    std::fs::write(&cfg, yaml).unwrap();
    let run = |args: &[&str], input: &str| {
        let mut command = Command::cargo_bin("signxline").unwrap();
        command.arg("--config").arg(&cfg).args(args);
        command.write_stdin(input).assert()
    };
    let text =
        |a: &assert_cmd::assert::Assert| String::from_utf8(a.get_output().stdout.clone()).unwrap();
    run(&["migrate"], "").success();
    let new = ["user", "create", "--name", "Olga", "--email"];
    let create = |email: &str, more: &[&str], input: &str| {
        let args = [&new[..], &[email], more].concat();
        text(&run(&args, input).success()).trim().to_owned()
    };
    let password = create(
        "olga@example.test",
        &["--password-stdin"],
        "a long passphrase\n",
    );
    let provider = create("sam@example.test", &[], "");
    let add = |user: &str| run(&["operator", "add", "--user", user], "");
    let refused = add(&password).failure();
    let why = String::from_utf8_lossy(&refused.get_output().stderr).into_owned();
    assert!(why.contains("second factor"), "{why}");
    run(&["user", "totp", "enable", "--user", &password], "").success();
    for user in [&password, &provider, &password] {
        add(user).success();
    }
    let listed = text(&run(&["operator", "list"], "").success());
    assert_eq!(listed.lines().count(), 2);
    assert!(listed.contains("olga@example.test") && listed.contains(&provider));
    let remove = |user: &str| run(&["operator", "remove", "--user", user], "");
    remove(&provider).success();
    remove(&provider).failure();
    assert!(!text(&run(&["operator", "list"], "").success()).contains(&provider));
}

/// An account's own login provider on the command line.
#[test]
fn login_provider() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.yaml");
    let path = dir.path().display();
    let yaml = format!(
        "oauth_url: https://auth.example.test\nhosts:\n  oauth: [auth.example.test]\n  rest: [rest.example.test]\nstore:\n  url: sqlite://{path}/db?mode=rwc\nblobs:\n  kind: disk\n  path: {path}/files\ncrypto:\n  master_key: AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=\n"
    );
    std::fs::write(&cfg, yaml).unwrap();
    let run = |args: &[&str], input: &str| {
        let mut command = Command::cargo_bin("signxline").unwrap();
        command.arg("--config").arg(&cfg).args(args);
        command.write_stdin(input).assert()
    };
    let text =
        |a: &assert_cmd::assert::Assert| String::from_utf8(a.get_output().stdout.clone()).unwrap();
    let why = |a: assert_cmd::assert::Assert| {
        String::from_utf8_lossy(&a.failure().get_output().stderr).into_owned()
    };
    run(&["migrate"], "").success();
    let id = |args: &[&str]| text(&run(args, "").success()).trim().to_owned();
    let a = id(&["account", "create", "--name", "Acme"]);
    let b = id(&["account", "create", "--name", "Other"]);
    let user = ["user", "create", "--name", "U", "--email"];
    let inside = id(&[&user[..], &["olga@acme.test"]].concat());
    let outside = id(&[&user[..], &["sam@other.test"]].concat());
    let set = |account: &str, issuer: &str, more: &[&str], input: &str| {
        let args = [
            "account",
            "login-provider",
            "set",
            "--account",
            account,
            "--name",
            "Acme Login",
            "--issuer",
            issuer,
            "--client-id",
            "signxline",
        ];
        run(&[&args[..], more].concat(), input)
    };
    let issuer = "https://login.acme.test/";
    let domain = ["--domain", "ACME.test"];
    let all = [&domain[..], &["--client-secret-stdin", "--required"]].concat();
    assert!(why(set(&a, issuer, &domain, "")).contains("--client-secret-stdin"));
    assert!(why(set(&a, "http://login.acme.test", &all, "s3cret\n")).contains("https"));
    let bad = ["--domain", "@acme", "--client-secret-stdin"];
    assert!(why(set(&a, issuer, &bad, "s3cret\n")).contains("no domain"));
    let done = text(&set(&a, issuer, &all, "s3cret\n").success());
    let callback = format!("https://auth.example.test/oauth/oidc/callback/{a}");
    assert!(done.contains(&callback));
    assert!(why(set(&b, issuer, &all, "s3cret\n")).contains("one of these domains"));
    let show = |account: &str| {
        run(
            &["account", "login-provider", "show", "--account", account],
            "",
        )
    };
    let shown = text(&show(&a).success());
    assert!(shown.contains("acme.test") && shown.contains("required: yes"));
    assert!(shown.contains(&callback) && !shown.contains("s3cret"));
    why(show(&b));
    // The stored secret stays for the same provider only.
    assert!(why(set(&a, "https://new.acme.test", &domain, "")).contains("secret"));
    set(&a, issuer, &domain, "").success();
    assert!(text(&show(&a).success()).contains("required: no"));

    let identity = |args: &[&str]| run(&[&["user", "identity"], args].concat(), "");
    let allow = ["allow", "--account", &a];
    let allowed = text(&identity(&[&allow[..], &["--all"]].concat()).success());
    assert!(allowed.contains("Users allowed: 1"), "{allowed}");
    assert!(why(identity(&[&allow[..], &["--user", &outside]].concat())).contains("domains"));
    let link = |user: &str| identity(&["link", "--account", &a, "--user", user, "--subject", user]);
    link(&inside).success();
    assert!(why(link(&outside)).contains("domains"));
    assert!(text(&identity(&["list", "--user", &inside]).success()).contains(issuer));
    identity(&["unlink", "--account", &a, "--user", &inside]).success();
    assert!(!text(&identity(&["list", "--user", &inside]).success()).contains(issuer));

    // Whoever runs that provider could open the operator's page.
    let add = |user: &str| run(&["operator", "add", "--user", user], "");
    assert!(why(add(&inside)).contains("login provider"));
    add(&outside).success();
    let remove = ["account", "login-provider", "remove", "--account", &a];
    run(&remove, "").success();
    why(run(&remove, ""));
    add(&inside).success();
}
