//! Webhooks end to end (Plan 1.7, done-when 2 and 4): the API's router, the
//! workers as `serve` runs them, and receivers on loopback.

mod common;
#[path = "../../../crates/signxline-connect/tests/receiver/mod.rs"]
mod receiver;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use receiver::{Got, Receiver};
use serde_json::{Value, json};
use signxline::server::{router, serve};
use signxline::worker::{
    CONNECT_CLEANUP_KIND, ConnectCleanupHandler, JobHandler, REPAIR_KIND, RepairHandler,
    connect_handlers, enqueue_periodic, handlers, next_period,
};
use signxline::{App, Boot, ServeRole, bootstrap, telemetry};
use signxline_api::ApiConfig;
use signxline_connect::sign::signature;
use signxline_core::{AccountId, IntegrationKeyId, UserId};
use signxline_oauth::{AccessClaims, SystemClock, TokenKeys, random, token};
use signxline_store::{
    Account, CONNECT_DELIVER_KIND, DeliveryStatus, Job, Membership, Role, User, UserStatus,
};
use time::OffsetDateTime;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

struct Env {
    _dir: tempfile::TempDir,
    app: Arc<App>,
    http: Router,
    account: AccountId,
    token: String,
    stop: CancellationToken,
    workers: Option<JoinHandle<anyhow::Result<()>>>,
}

/// A migrated app with an account and its admin. The workers are not running.
async fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config(dir.path());
    config.connect.allow_private_targets = true;
    config.connect.timeout_secs = 3;
    let app = Arc::new(bootstrap(config, Boot::Migrate).await.unwrap());
    TokenKeys::ensure_first(&*app.store, &app.keys, &SystemClock)
        .await
        .unwrap();
    let now = OffsetDateTime::now_utc();
    let account = AccountId::new();
    let user = User {
        id: UserId::new(),
        email: "admin@example.test".to_owned(),
        name: "Admin".to_owned(),
        password_hash: None,
        status: UserStatus::Active,
        created_at: now,
    };
    let mut tx = app.store.begin().await.unwrap();
    tx.upsert_account(&Account {
        id: account,
        name: "Primary".to_owned(),
        wrapped_key: app.keys.new_account_key().1,
        settings: json!({}),
        created_at: now,
    })
    .await
    .unwrap();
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
    Env {
        _dir: dir,
        http: router(app.clone()),
        app,
        account,
        token: token.expose().to_owned(),
        stop: CancellationToken::new(),
        workers: None,
    }
}

impl Env {
    /// Starts the workers as `signxline serve --role worker` does.
    fn work(&mut self) {
        let jobs = handlers(&self.app.config.api);
        let run = serve(self.app.clone(), ServeRole::Worker, jobs, self.stop.clone());
        self.workers = Some(tokio::spawn(run));
    }

    async fn finish(self) {
        self.stop.cancel();
        self.workers.unwrap().await.unwrap().unwrap();
    }

    async fn call(&self, method: Method, rest: &str, body: Value) -> Value {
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
        let text = String::from_utf8_lossy(&bytes);
        assert!(status.is_success(), "{rest}: {status} {text}");
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    }

    async fn configure(&self, url: &str) {
        let body = json!({
            "configurationType": "custom",
            "name": "x",
            "urlToPublishTo": url,
            "allowEnvelopePublish": "true",
            "allUsers": "true",
            "includeHMAC": "true",
            "events": ["envelope-sent", "recipient-sent", "envelope-voided"],
            "eventData": {"version": "restv2.1", "includeData": ["recipients"]},
        });
        self.call(Method::POST, "/connect", body).await;
    }

    /// Creates and sends an envelope to one signer.
    async fn send(&self, notification: Value) -> String {
        let body = json!({
            "status": "sent",
            "documents": [{
                "documentId": "1",
                "name": "a.pdf",
                "documentBase64": STANDARD.encode(b"%PDF-1.7 content"),
            }],
            "recipients": {"signers": [{
                "recipientId": "1", "routingOrder": "1",
                "name": "Ann", "email": "ann@example.test",
            }]},
            "eventNotification": notification,
        });
        let answer = self.call(Method::POST, "/envelopes", body).await;
        answer["envelopeId"].as_str().unwrap().to_owned()
    }

    async fn void(&self, id: &str) {
        let body = json!({"status": "voided", "voidedReason": "why"});
        self.call(Method::PUT, &format!("/envelopes/{id}"), body)
            .await;
    }
}

/// Waits up to 20 s for `r` to have `n` requests.
async fn wait_for(r: &Receiver, n: usize) -> Vec<Got> {
    for _ in 0..400 {
        let got = r.requests();
        if got.len() >= n {
            return got;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{} requests, not {n}", r.requests().len());
}

fn parse(got: &Got) -> Value {
    serde_json::from_slice(&got.body).unwrap()
}

fn events(got: &[Got]) -> Vec<String> {
    let name = |g: &Got| parse(g)["event"].as_str().unwrap().to_owned();
    got.iter().map(name).collect()
}

const COURSE: [&str; 3] = ["envelope-sent", "recipient-sent", "envelope-voided"];

/// Done-when 2.
#[tokio::test]
async fn both_kinds_of_receiver_get_signed_events() {
    let mut e = env().await;
    let account = Receiver::start(StatusCode::OK).await;
    let own = Receiver::start(StatusCode::OK).await;
    let mut secrets = Vec::new();
    for _ in 0..2 {
        let key = e.call(Method::POST, "/connect/secret", json!({})).await;
        secrets.push(key["secret"].as_str().unwrap().to_owned());
    }
    e.configure(&account.url("/hook")).await;
    e.work();
    let id = e
        .send(json!({
            "url": own.url("/own"),
            "includeHMAC": "true",
            "events": COURSE,
            "eventData": {"version": "restv2.1"},
            "includeEnvelopeVoidReason": "true",
        }))
        .await;
    e.void(&id).await;
    for (r, configured) in [(&account, true), (&own, false)] {
        let got = wait_for(r, 3).await;
        assert_eq!(events(&got), COURSE);
        for g in &got {
            for (n, secret) in secrets.iter().enumerate() {
                let name = format!("x-docusign-signature-{}", n + 1);
                let expected = signature(secret.as_bytes(), &g.body);
                assert_eq!(g.headers[name.as_str()], expected);
            }
            let body = parse(g);
            assert_eq!(body["data"]["envelopeId"], id.as_str());
            assert_eq!(body.get("configurationId").is_some(), configured);
        }
        // Each gets its own part of the one snapshot.
        let summary = &parse(&got[2])["data"]["envelopeSummary"];
        assert_eq!(summary["status"], "voided");
        assert_eq!(summary.get("recipients").is_some(), configured);
        assert_eq!(summary.get("voidedReason").is_some(), !configured);
        // What was sent first says how the envelope was then.
        let summary = &parse(&got[0])["data"]["envelopeSummary"];
        assert_eq!(summary["status"], "sent");
    }
    let metrics = telemetry::metrics_handle().render();
    let line = "signxline_connect_deliveries_total{result=\"delivered\"}";
    assert!(metrics.contains(line), "{metrics}");
    e.finish().await;
}

/// Done-when 4: the first event is tried again and the later ones wait for
/// it. Meanwhile receivers that never answer hold up nobody else.
#[tokio::test]
async fn a_failing_receiver_keeps_its_order_and_delays_no_other() {
    let mut e = env().await;
    let failing = Receiver::start(StatusCode::INTERNAL_SERVER_ERROR).await;
    let good = Receiver::start(StatusCode::OK).await;
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    e.configure(&failing.url("/")).await;
    e.configure(&good.url("/")).await;
    for _ in 0..4 {
        let url = format!("http://{}/", silent.local_addr().unwrap());
        e.configure(&url).await;
    }
    e.work();
    let id = e.send(Value::Null).await;
    wait_for(&failing, 1).await;
    // Written while the one before it is still being tried.
    e.void(&id).await;
    assert_eq!(events(&wait_for(&good, 3).await), COURSE);
    assert_eq!(failing.requests().len(), 1);
    failing.answer(StatusCode::OK);
    let got = wait_for(&failing, 4).await;
    let expected = [&["envelope-sent"], &COURSE[..]].concat();
    assert_eq!(events(&got), expected);
    assert_eq!(parse(&got[1])["retryCount"], 1);
    // The same event, not one made anew.
    let when = |g: &Got| parse(g)["generatedDateTime"].clone();
    assert_eq!(when(&got[0]), when(&got[1]));
    e.finish().await;
}

/// A stream whose job died is started again; what is finished goes after the
/// retention.
#[tokio::test]
async fn repair_and_cleanup_run() {
    let e = env().await;
    let r = Receiver::start(StatusCode::OK).await;
    e.configure(&r.url("/")).await;
    e.send(Value::Null).await;
    let kinds = [CONNECT_DELIVER_KIND];
    let lease = Duration::from_secs(60);
    let store = &e.app.store;
    let claim = || async { store.claim_jobs("w", &kinds, 10, lease).await.unwrap() };
    let job = claim().await.remove(0);
    let held = job.lease.clone().unwrap();
    store.fail_job(job.id, &held, "died", true).await.unwrap();
    assert!(claim().await.is_empty());

    let any = Job {
        kind: REPAIR_KIND.to_owned(),
        ..job.clone()
    };
    RepairHandler.run(&e.app, &any).await.unwrap();
    let again = claim().await;
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].payload, job.payload);

    // Finished an hour short of the retention ago: kept. An hour more: gone.
    let id = job.payload["deliveryId"].as_str().unwrap().parse().unwrap();
    let days = time::Duration::days(e.app.config.connect.retention_days.into());
    let hour = time::Duration::hours(1);
    let next = again[0].payload["deliveryId"].clone();
    assert_eq!(next, job.payload["deliveryId"]);
    let finish = |id, ago| async move {
        let at = OffsetDateTime::now_utc() - ago;
        let ok = DeliveryStatus::Delivered;
        let mut tx = store.begin().await.unwrap();
        let done = tx
            .finish_delivery(e.account, id, ok, Some(200), None, at)
            .await;
        assert!(done.unwrap());
        tx.commit().await.unwrap();
    };
    finish(id, days + hour).await;
    let second = claim().await.remove(0);
    let kept = second.payload["deliveryId"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    finish(kept, days - hour).await;
    ConnectCleanupHandler.run(&e.app, &any).await.unwrap();
    let mut tx = store.begin().await.unwrap();
    assert!(tx.get_delivery(e.account, id).await.unwrap().is_none());
    assert!(tx.get_delivery(e.account, kept).await.unwrap().is_some());
}

/// No pool has the other's kinds, and the first has Connect's chores.
#[test]
fn the_two_pools_share_no_kind() {
    let first = handlers(&ApiConfig::default());
    assert!(first.contains_key(REPAIR_KIND) && first.contains_key(CONNECT_CLEANUP_KIND));
    let second: HashMap<_, _> = connect_handlers(&Default::default()).unwrap();
    assert_eq!(second.keys().collect::<Vec<_>>(), [&CONNECT_DELIVER_KIND]);
    assert!(!first.contains_key(CONNECT_DELIVER_KIND));
}

#[tokio::test]
async fn periodic_jobs_are_enqueued_once_per_period() {
    let dir = tempfile::tempdir().unwrap();
    let app = common::app(dir.path()).await;
    let five = Duration::from_secs(300);
    let at = |s| OffsetDateTime::from_unix_timestamp(s).unwrap();
    assert_eq!(
        next_period(five, at(1_800_000_000)),
        Some(at(1_800_000_300))
    );
    assert_eq!(
        next_period(five, at(1_800_000_299)),
        Some(at(1_800_000_300))
    );
    let mut ids = Vec::new();
    for s in [1_800_000_000, 1_800_000_299, 1_800_000_300] {
        let id = enqueue_periodic(&*app.store, REPAIR_KIND, five, at(s)).await;
        ids.push(id.unwrap());
    }
    assert!(ids[0] == ids[1] && ids[1] != ids[2]);
    let job = app.store.get_job(ids[0]).await.unwrap().unwrap();
    assert_eq!(
        (job.kind.as_str(), job.run_at),
        (REPAIR_KIND, at(1_800_000_300))
    );
}
