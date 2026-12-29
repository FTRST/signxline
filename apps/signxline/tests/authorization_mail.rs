mod common;
#[path = "../../../crates/signxline-mail/tests/common/mod.rs"]
mod eml;

use axum::http::Method;
use common::rest::rest;
use serde_json::json;
use signxline::worker::mail_handlers;
use signxline_store::AUTHORIZATION_KIND;
use std::{fs, time::Duration};

#[tokio::test]
async fn sqlite_authorization_mail() {
    check(None).await;
}
#[tokio::test]
async fn postgres_authorization_mail() {
    let Some(pg) = common::PgSchema::new().await else {
        return;
    };
    check(Some(pg.url())).await;
    pg.drop().await;
}
async fn check(pg: Option<String>) {
    let e = rest(|config| {
        if let Some(url) = pg {
            config.store.url = url;
        }
    })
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
    // An entry that fails sends no mail.
    let v = e
        .call(
            Method::POST,
            &format!("{path}s"),
            json!({"authorizations":[grant,grant]}),
        )
        .await;
    assert_eq!(v["results"][0]["success"], "true", "{v}");
    assert_eq!(v["results"][1]["success"], "false", "{v}");
    let jobs = e
        .app
        .store
        .claim_jobs("grant", &[AUTHORIZATION_KIND], 10, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(jobs.len(), 1);
    mail_handlers(&e.app).unwrap()[AUTHORIZATION_KIND]
        .run(&e.app, &jobs[0])
        .await
        .unwrap();
    let dir = &e.app.config.email.as_ref().unwrap().dir;
    let path = fs::read_dir(dir).unwrap().next().unwrap().unwrap().path();
    let mail = eml::Eml::parse(&fs::read_to_string(path).unwrap());
    assert!(mail.header("to").contains(&agent.email));
    for part in ["text/plain", "text/html"] {
        assert!(mail.part(part).contains("Admin"));
    }
}
