//! Exercise the real queue and both parts of the delivered message.
mod common;
#[path = "../../../crates/signxline-mail/tests/common/mod.rs"]
mod eml;

use axum::http::Method;
use common::rest::rest;
use serde_json::json;
use signxline::worker::mail_handlers;
use signxline_store::INVITATION_KIND;
use std::{fs, time::Duration};

#[tokio::test]
async fn sqlite_invitation_mail() {
    check_mail(None).await;
}
#[tokio::test]
async fn postgres_invitation_mail() {
    let Some(pg) = common::PgSchema::new().await else {
        return;
    };
    check_mail(Some(pg.url())).await;
    pg.drop().await;
}

async fn check_mail(pg: Option<String>) {
    let e = rest(|config| {
        config.oauth_url = Some("https://localhost:9443".parse().unwrap());
        if let Some(url) = &pg {
            config.store.url.clone_from(url)
        }
    })
    .await;
    let handler = mail_handlers(&e.app).unwrap()[INVITATION_KIND].clone();
    let dir = &e.app.config.email.as_ref().unwrap().dir;
    let mut seen = vec![];
    let email = "join@example.test";
    for known in [false, true] {
        if known {
            // Restore the same directory, then introduce a user outside this account.
            let sql = "DELETE FROM invitation";
            if let Some(url) = &pg {
                let pool = sqlx::PgPool::connect(url).await.unwrap();
                sqlx::query(sql).execute(&pool).await.unwrap();
                pool.close().await;
            } else {
                let pool = sqlx::SqlitePool::connect(&e.app.config.store.url)
                    .await
                    .unwrap();
                sqlx::query(sql).execute(&pool).await.unwrap();
                pool.close().await;
            }
            let mut tx = e.app.store.begin().await.unwrap();
            let mut u = tx.get_user(e.admin).await.unwrap().unwrap();
            u.id = signxline_core::UserId::new();
            u.email = email.into();
            u.name = "Unknown to this account".into();
            u.status = signxline_store::UserStatus::Disabled;
            tx.upsert_user(&u).await.unwrap();
            tx.commit().await.unwrap();
        }
        let data = json!({"newUsers":[{"email":email,"userName":"Guest","activationAccessCode":"KeepOutOfMail"}]});
        let answer = e.call(Method::POST, "/users", data.clone()).await;
        let id = answer["newUsers"][0]["userId"].as_str().unwrap();
        let list = e
            .call(Method::GET, "/users?status=ActivationSent", json!(null))
            .await;
        let duplicate = e.call(Method::POST, "/users", data).await;
        let jobs = e
            .app
            .store
            .claim_jobs("invite", &[INVITATION_KIND], 10, Duration::from_secs(60))
            .await
            .unwrap();
        assert_eq!(jobs.len(), 1);
        handler.run(&e.app, &jobs[0]).await.unwrap();
        let files: Vec<_> = fs::read_dir(dir).unwrap().collect();
        assert_eq!(files.len(), 1);
        let path = files.into_iter().next().unwrap().unwrap().path();
        let message = eml::Eml::parse(&fs::read_to_string(&path).unwrap());
        fs::remove_file(path).unwrap();
        let plain = message.part("text/plain");
        let html = message.part("text/html");
        assert!(plain.contains("https://localhost:9443/oauth/activate#"));
        assert!(html.contains("https://localhost:9443/oauth/activate#"));
        e.app
            .store
            .complete_job(jobs[0].id, jobs[0].lease.as_deref().unwrap())
            .await
            .unwrap();
        assert!(
            e.app
                .store
                .get_job(jobs[0].id)
                .await
                .unwrap()
                .unwrap()
                .payload
                .get("nonce")
                .is_none()
        );
        let token = plain
            .split_once("/oauth/activate#")
            .unwrap()
            .1
            .split_whitespace()
            .next()
            .unwrap();
        assert_eq!(token.len(), 43);
        assert!(html.contains(token));
        assert!(!jobs[0].payload.to_string().contains(token));
        let body = format!(
            "{}\n{}\n{plain}\n{html}",
            message.header("to"),
            message.header("subject")
        )
        .replace(token, "TOKEN");
        assert!(!body.contains("KeepOutOfMail"));
        seen.push((
            answer.to_string().replace(id, "ID"),
            list.to_string().replace(id, "ID"),
            duplicate.to_string(),
            body,
        ));
    }
    assert_eq!(seen[0], seen[1]);
}

#[tokio::test]
async fn sqlite_signup_mail() {
    signup_mail(None).await;
}
#[tokio::test]
async fn postgres_signup_mail() {
    let Some(pg) = common::PgSchema::new().await else {
        return;
    };
    signup_mail(Some(pg.url())).await;
    pg.drop().await;
}
async fn signup_mail(pg: Option<String>) {
    use signxline_oauth::{Clock, SystemClock, random, signup};
    let e = rest(|config| {
        config.oauth_url = Some("https://localhost:9443".parse().unwrap());
        config.signup.enabled = true;
        config.signup.quotas = Some(Default::default());
        if let Some(url) = pg {
            config.store.url = url
        }
    })
    .await;
    let app = &e.app;
    let handlers = mail_handlers(app).unwrap();
    let dir = &app.config.email.as_ref().unwrap().dir;
    for (email, known) in [("new@example.test", false), ("admin@example.test", true)] {
        signup::prepare(
            &*app.store,
            &app.keys,
            &app.config.signup,
            email,
            SystemClock.now(),
        )
        .await
        .unwrap();
        let jobs = app
            .store
            .claim_jobs("test", &[signup::MAIL], 10, Duration::from_secs(60))
            .await
            .unwrap();
        assert_eq!(jobs.len(), 1);
        handlers[signup::MAIL].run(app, &jobs[0]).await.unwrap();
        let path = fs::read_dir(dir).unwrap().next().unwrap().unwrap().path();
        let message = eml::Eml::parse(&fs::read_to_string(&path).unwrap());
        fs::remove_file(path).unwrap();
        assert!(message.header("to").contains(email));
        for part in ["text/plain", "text/html"] {
            let body = message.part(part);
            if known {
                assert!(body.contains("already have"));
                assert!(body.contains("https://localhost:9443/console/login"));
                assert!(!body.contains("signup/finish"));
            } else {
                assert!(body.contains("https://localhost:9443/oauth/signup/finish#"));
            }
        }
        if !known {
            let plain = message.part("text/plain");
            let token = plain
                .split_once("/finish#")
                .unwrap()
                .1
                .split_whitespace()
                .next()
                .unwrap();
            assert_eq!(token.len(), 43);
            assert!(message.part("text/html").contains(token));
            assert!(
                app.store
                    .begin()
                    .await
                    .unwrap()
                    .signup(random::hash(token))
                    .await
                    .unwrap()
                    .is_some()
            );
        }
        app.store
            .complete_job(jobs[0].id, jobs[0].lease.as_deref().unwrap())
            .await
            .unwrap();
    }
}
