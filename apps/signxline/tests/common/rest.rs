//! The app's router, called as an admin of its one account.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode};
use serde_json::{Value, json};
use signxline::config::Config;
use signxline::server::router;
use signxline::{App, Boot, bootstrap};
use signxline_core::{IntegrationKeyId, UserId};
use signxline_oauth::{AccessClaims, SystemClock, TokenKeys, random, token};
use signxline_store::{Account, Membership, Role, User, UserStatus};
use time::OffsetDateTime;
use tower::ServiceExt;

pub struct Rest {
    _dir: tempfile::TempDir,
    pub app: Arc<App>,
    http: Router,
    pub owner: Account,
    pub account: signxline_core::AccountId,
    pub admin: UserId,
    token: String,
}

/// A migrated app with an account and its admin, on [`super::config`] with
/// `change` made to it.
pub async fn rest(change: impl FnOnce(&mut Config)) -> Rest {
    let dir = tempfile::tempdir().unwrap();
    let mut config = super::config(dir.path());
    change(&mut config);
    let app = Arc::new(bootstrap(config, Boot::Migrate).await.unwrap());
    TokenKeys::ensure_first(&*app.store, &app.keys, &SystemClock)
        .await
        .unwrap();
    let now = OffsetDateTime::now_utc();
    let owner = Account {
        id: signxline_core::AccountId::new(),
        name: "Primary".to_owned(),
        wrapped_key: app.keys.new_account_key().1,
        settings: json!({}),
        created_at: now,
    };
    let account = owner.id;
    let user = User {
        id: UserId::new(),
        email: "admin@example.test".to_owned(),
        name: "Admin".to_owned(),
        password_hash: None,
        status: UserStatus::Active,
        created_at: now,
    };
    let mut tx = app.store.begin().await.unwrap();
    tx.upsert_account(&owner).await.unwrap();
    tx.upsert_user(&user).await.unwrap();
    tx.upsert_membership(&Membership {
        user_id: user.id,
        account_id: account,
        is_default: true,
        role: Role::Admin,
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let keys = TokenKeys::new(app.store.clone(), app.keys.clone(), Arc::new(SystemClock));
    let claims = AccessClaims {
        iss: "https://localhost".to_owned(),
        sub: user.id,
        scope: "signature".to_owned(),
        iat: now,
        exp: now + time::Duration::hours(1),
        client_id: IntegrationKeyId::new(),
        jti: random::token().expose().to_owned(),
        accounts: vec![account],
    };
    let token = token::issue(&keys.signer().await.unwrap(), &claims).unwrap();
    Rest {
        _dir: dir,
        http: router(app.clone()),
        app,
        owner,
        account,
        admin: user.id,
        token: token.expose().to_owned(),
    }
}

impl Rest {
    /// Calls `rest` of the account, which must succeed: its answer.
    pub async fn call(&self, method: Method, rest: &str, body: Value) -> Value {
        let (status, answer) = self.send(method, rest, body).await;
        assert!(status.is_success(), "{rest}: {status} {answer}");
        answer
    }

    pub async fn send(&self, method: Method, rest: &str, body: Value) -> (StatusCode, Value) {
        let uri = format!("/restapi/v2.1/accounts/{}{rest}", self.account);
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "localhost")
            .header("authorization", format!("Bearer {}", self.token))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = self.http.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
        let answer = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, answer)
    }
}
