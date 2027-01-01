//! The signing routes and the mail job on the REST tests' environment
//! (`signxline-api/tests/common`), with a mailer that keeps what it is given.

#![allow(dead_code)]

#[path = "../../../signxline-api/tests/common/mod.rs"]
pub mod rest;

use std::collections::{BTreeMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::Response;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rest::{CommitMode, Env, account_path, env_pdf_with, t0};
use serde_json::{Value, json};
use signxline_api::jobs::JobFailure;
use signxline_core::EnvelopeId;
use signxline_core::audit::AuditRecord;
use signxline_mail::{MailError, Mailer, Message};
use signxline_oauth::{Clock, random};
use signxline_signing::{SigningConfig, SigningState, deliver, router};
use signxline_store::{
    CONNECT_DELIVER_KIND, DELIVER_MAIL_KIND, Job, RecipientRow, RecipientViewRow, SessionGrant,
    StoreError,
};
use time::{Duration, OffsetDateTime};
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;

pub const URL: &str = "https://sign.example";
pub const HOST: &str = "sign.example";
pub const RETURN_URL: &str = "https://app.example/back?s=1";

pub struct Signing {
    pub env: Env,
    pub state: Arc<SigningState>,
    pub http: Router,
    pub mailer: Outbox,
    pub token: String,
}

/// A mailer that keeps the mails, and first answers with `answers`.
#[derive(Default)]
pub struct Outbox {
    pub sent: Mutex<Vec<Message>>,
    pub answers: Mutex<VecDeque<Result<(), MailError>>>,
}

#[async_trait]
impl Mailer for Outbox {
    fn message_id(&self, mail: Uuid) -> String {
        format!("{mail}@example.test")
    }

    async fn send(&self, message: &Message) -> Result<(), MailError> {
        self.sent.lock().unwrap().push(message.clone());
        self.answers.lock().unwrap().pop_front().unwrap_or(Ok(()))
    }
}

impl Outbox {
    pub fn answer(&self, answer: Result<(), MailError>) {
        self.answers.lock().unwrap().push_back(answer);
    }

    /// Takes the mails out.
    pub fn take(&self) -> Vec<Message> {
        std::mem::take(&mut self.sent.lock().unwrap())
    }
}

/// The token of the link in a mail.
pub fn token_in(mail: &Message) -> String {
    let start = format!("{URL}/s/");
    let (_, rest) = mail.text.split_once(&start).expect("it has a link");
    rest.split_whitespace().next().unwrap().to_owned()
}

pub async fn signing() -> Signing {
    signing_at(URL).await
}

pub async fn signing_at(url: &str) -> Signing {
    signing_with(url, |_| {}).await
}
pub async fn signing_with(url: &str, change: impl FnOnce(&mut signxline_api::ApiState)) -> Signing {
    let signing = with_default_disclosure(url, change).await;
    signing.disclosure(json!({"enableEsign":"false"})).await;
    signing
}
pub async fn with_default_disclosure(
    url: &str,
    change: impl FnOnce(&mut signxline_api::ApiState),
) -> Signing {
    let config = SigningConfig::new(Url::parse(url).unwrap());
    let idle = config.session_idle();
    let env = env_pdf_with(|api| {
        api.session_idle = idle;
        change(api);
    })
    .await;
    let state = Arc::new(SigningState {
        api: env.api.clone(),
        config,
    });
    let peer: SocketAddr = ([192, 0, 2, 7], 4711).into();
    // A schema from before today's has no place for today's keys.
    let token = match rest::BEFORE_SMS.try_with(|_| ()) {
        Ok(()) => String::new(),
        Err(_) => env.token_a(&env.admin_a).await,
    };
    Signing {
        http: router(state.clone()).layer(MockConnectInfo(peer)),
        env,
        state,
        mailer: Outbox::default(),
        token,
    }
}

pub fn signer(id: u32, order: u32) -> Value {
    json!({
        "recipientId": id.to_string(),
        "routingOrder": order.to_string(),
        "name": format!("Signer {id}"),
        "email": format!("signer{id}@example.test"),
    })
}

/// An answer of the signing API.
#[derive(Debug)]
pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
}

impl Answer {
    /// The cookie of an opened session, as a browser sends it back.
    pub fn cookie(&self) -> String {
        let set = self.headers[header::SET_COOKIE].to_str().unwrap();
        set.split(';').next().unwrap().to_owned()
    }

    pub fn id(&self) -> &str {
        self.body["id"].as_str().expect("it opened")
    }

    pub fn error(&self) -> &str {
        self.body["error"].as_str().unwrap_or("")
    }
}

/// A browser in a session.
pub struct Browser {
    pub id: String,
    pub cookie: String,
    pub opened: Answer,
}

impl Signing {
    pub async fn rest(&self, method: Method, path: &str, body: &Value) -> Value {
        let path = account_path(self.env.a.id, path);
        let token = Some(self.token.as_str());
        let sent = self
            .env
            .send(rest::REST_HOST, method, &path, token, Some(body));
        let (status, _, bytes) = sent.await;
        let text = String::from_utf8_lossy(&bytes);
        assert!(status.is_success(), "{path}: {status} {text}");
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    }

    /// Sets the account's disclosure.
    pub async fn disclosure(&self, body: Value) {
        self.rest(Method::PUT, "/consumer_disclosure/en", &body)
            .await;
    }

    pub async fn renew(&mut self) {
        self.token = self.env.token_a(&self.env.admin_a).await;
    }

    /// Sends an envelope to `signers`.
    pub async fn sent(&self, signers: Vec<Value>) -> EnvelopeId {
        let body = json!({
            "status": "sent",
            "emailSubject": "The lease",
            "emailBlurb": "Please read it.",
            "documents": [{
                "documentId": "1",
                "name": "lease.pdf",
                "documentBase64": STANDARD.encode(rest::pdf::pdf(&[rest::pdf::Page::empty([0.,0.,612.,792.])])),
            }],
            "recipients": {"signers": signers},
        });
        let made = self.rest(Method::POST, "/envelopes", &body).await;
        made["envelopeId"].as_str().unwrap().parse().unwrap()
    }

    pub async fn change(&self, envelope: EnvelopeId, signer: Value) {
        let path = format!("/envelopes/{envelope}/recipients");
        let body = json!({ "signers": [signer] });
        self.rest(Method::PUT, &path, &body).await;
    }

    pub async fn void(&self, envelope: EnvelopeId) {
        let body = json!({"status": "voided", "voidedReason": "Never mind"});
        let path = format!("/envelopes/{envelope}");
        self.rest(Method::PUT, &path, &body).await;
    }

    pub async fn recipients(&self, envelope: EnvelopeId) -> Vec<RecipientRow> {
        let viewer = self.env.admin_viewer();
        let mut tx = self.env.store.begin().await.unwrap();
        let rows = tx
            .recipients(
                self.env.a.id,
                &viewer,
                envelope,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await;
        tx.rollback().await.unwrap();
        rows.unwrap()
    }

    /// Changes recipient 1 behind the API's back.
    pub async fn set_first(&self, envelope: EnvelopeId, change: impl FnOnce(&mut RecipientRow)) {
        let mut row = self.recipients(envelope).await.remove(0);
        change(&mut row);
        let viewer = self.env.admin_viewer();
        let mut tx = self.env.store.begin().await.unwrap();
        let done = tx.update_recipient(
            self.env.a.id,
            &viewer,
            envelope,
            &row,
            signxline_store::EnvelopeKind::Envelope,
        );
        assert!(done.await.unwrap());
        tx.commit().await.unwrap();
    }

    pub async fn trail(&self, envelope: EnvelopeId) -> Vec<AuditRecord> {
        let viewer = self.env.admin_viewer();
        let mut tx = self.env.store.begin().await.unwrap();
        let rows = tx
            .audit_events(
                self.env.a.id,
                &viewer,
                envelope,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await;
        tx.rollback().await.unwrap();
        rows.unwrap().into_iter().map(|row| row.record).collect()
    }

    /// How often each action is in the envelope's trail.
    pub async fn count(&self, envelope: EnvelopeId, action: &str) -> usize {
        let trail = self.trail(envelope).await;
        trail.iter().filter(|r| r.action == action).count()
    }

    /// Claims the mail jobs that are due.
    pub async fn jobs(&self) -> Vec<Job> {
        let lease = StdDuration::from_secs(3600);
        let claimed = self
            .env
            .store
            .claim_jobs("w", &[DELIVER_MAIL_KIND], 20, lease);
        claimed.await.unwrap()
    }

    pub async fn deliver(&self, job: &Job) -> Result<(), JobFailure> {
        deliver::run(&self.state, &self.mailer, job, self.env.clock.now()).await
    }

    /// Runs the job as the worker pool does: a job that has failed for good is
    /// recorded so, unless its lease is lost, and then its mail is ended.
    pub async fn work(&self, job: &Job) -> Result<(), JobFailure> {
        let done = self.deliver(job).await;
        let last = job.attempts >= job.max_attempts;
        if matches!(done, Err(JobFailure::Permanent(_))) || (done.is_err() && last) {
            let lease = job.lease.as_deref().unwrap();
            match self.env.store.fail_job(job.id, lease, "x", true).await {
                Ok(()) => assert!(
                    deliver::settle(&self.state, job, self.env.clock.now())
                        .await
                        .is_ok()
                ),
                Err(StoreError::LeaseLost) => {}
                Err(e) => panic!("{e}"),
            }
        }
        done
    }

    /// Runs the mail jobs that are due, and takes the mails.
    pub async fn mails(&self) -> Vec<Message> {
        for job in self.jobs().await {
            self.deliver(&job).await.unwrap();
        }
        self.mailer.take()
    }

    /// The token of the only mail there is.
    pub async fn invitation(&self) -> String {
        let mails = self.mails().await;
        assert_eq!(mails.len(), 1);
        token_in(&mails[0])
    }

    /// A view of recipient 1, as `createRecipientView` makes it.
    pub async fn view(&self, envelope: EnvelopeId, frame_ancestors: &[&str]) -> String {
        let row = self.recipients(envelope).await.remove(0);
        let token = random::token().expose().to_owned();
        let now = self.env.clock.now();
        let view = RecipientViewRow {
            token_hash: random::hash(&token),
            guid: row.recipient_id_guid,
            auth_version: row.auth_version,
            return_url: RETURN_URL.to_owned(),
            frame_ancestors: frame_ancestors.iter().map(|&s| s.to_owned()).collect(),
            authentication: json!({}),
            created_at: now,
            expires_at: now + Duration::minutes(5),
            used_at: None,
        };
        let mut tx = self.env.store.begin().await.unwrap();
        tx.insert_recipient_view(&view).await.unwrap();
        tx.commit().await.unwrap();
        token
    }

    /// A request as given, on the signing host.
    pub async fn request_raw(&self, req: Request<Body>) -> Response {
        self.http.clone().oneshot(req).await.unwrap()
    }

    pub async fn request(&self, req: Request<Body>) -> Answer {
        let answer = self.request_raw(req).await;
        let (status, headers) = (answer.status(), answer.headers().clone());
        let bytes = to_bytes(answer.into_body(), 1 << 20).await.unwrap();
        Answer {
            status,
            headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    /// A request as the page sends it.
    pub async fn page(
        &self,
        method: Method,
        path: &str,
        cookie: Option<&str>,
        body: Option<&Value>,
    ) -> Answer {
        let mut req = Request::builder()
            .method(&method)
            .uri(path)
            .header(header::USER_AGENT, "Test browser")
            .header(header::HOST, HOST);
        if method != Method::GET {
            req = req
                .header(
                    header::ORIGIN,
                    self.state.config.url.origin().ascii_serialization(),
                )
                .header("x-signxline-signing", "1");
        }
        if let Some(cookie) = cookie {
            req = req.header(header::COOKIE, cookie);
        }
        let req = match body {
            Some(body) => req
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string())),
            None => req.body(Body::empty()),
        };
        self.request(req.unwrap()).await
    }

    pub async fn open(&self, kind: &str, token: &str) -> Answer {
        let body = json!({"kind": kind, "token": token});
        self.page(Method::POST, "/signing/api/sessions", None, Some(&body))
            .await
    }

    /// Opens a session, which must work.
    pub async fn enter(&self, kind: &str, token: &str) -> Browser {
        let opened = self.open(kind, token).await;
        assert_eq!(opened.status, StatusCode::CREATED, "{opened:?}");
        Browser {
            id: opened.id().to_owned(),
            cookie: opened.cookie(),
            opened,
        }
    }

    pub async fn look(&self, browser: &Browser) -> Answer {
        let path = format!("/signing/api/sessions/{}", browser.id);
        self.page(Method::GET, &path, Some(&browser.cookie), None)
            .await
    }

    pub async fn code(&self, browser: &Browser, code: &str) -> Answer {
        let path = format!("/signing/api/sessions/{}/access-code", browser.id);
        let body = json!({ "code": code });
        self.page(Method::POST, &path, Some(&browser.cookie), Some(&body))
            .await
    }

    /// Runs `request`, and `meanwhile` right after its `nth` commit.
    pub async fn after_commit(
        &self,
        nth: usize,
        request: impl Future<Output = Answer>,
        meanwhile: impl Future<Output = ()>,
    ) -> Answer {
        let faults = &self.env.faults;
        tokio::pin!(request);
        faults.set_commit(CommitMode::CommitThenHold);
        for n in 1..=nth {
            tokio::select! {
                answer = &mut request => panic!("only {n} commits: {answer:?}"),
                () = faults.committed.notified() => {}
            }
            if n < nth {
                faults.release.notify_one();
            }
        }
        faults.set_commit(CommitMode::Pass);
        meanwhile.await;
        faults.release.notify_one();
        request.await
    }

    /// The grant of the browser's session, for the store.
    pub async fn grant(&self, browser: &Browser) -> SessionGrant {
        let (_, secret) = browser.cookie.split_once('=').unwrap();
        let (session, secret_hash) = (browser.id.parse().unwrap(), random::hash(secret));
        let mut tx = self.env.store.begin().await.unwrap();
        let found = tx.session_for_redirect(session, secret_hash).await;
        tx.rollback().await.unwrap();
        let (row, at) = found.unwrap().unwrap();
        SessionGrant {
            member: row.member,
            hold: row.hold,
            session,
            secret_hash,
            at,
        }
    }

    /// Adds a webhook that takes `event`.
    pub async fn hook(&self, event: &str) {
        let hook = json!({
            "configurationType": "custom",
            "name": "x",
            "urlToPublishTo": "https://hook.example/in",
            "allowEnvelopePublish": "true",
            "allUsers": "true",
            "events": [event],
            "eventData": {"version": "restv2.1"},
        });
        self.rest(Method::POST, "/connect", &hook).await;
    }

    /// Takes the webhook messages that are due, and says how many.
    pub async fn messages(&self) -> usize {
        let lease = StdDuration::from_secs(3600);
        let store = &self.env.store;
        let claimed = store.claim_jobs("w", &[CONNECT_DELIVER_KIND], 20, lease);
        claimed.await.unwrap().len()
    }

    pub fn advance(&self, by: Duration) {
        let now: OffsetDateTime = self.env.clock.now();
        self.env.clock.set(now + by);
    }
}

/// `t0()`, for tests that need the start.
pub fn start() -> OffsetDateTime {
    t0()
}

/// A browser's cookies, as RFC 6265 §5.3 and §5.4 keep and send them, for one
/// host.
#[derive(Default)]
pub struct Jar(Vec<(String, String, String)>);

impl Jar {
    /// Takes the answer's cookie. One of the same name and path is replaced.
    pub fn take(&mut self, answer: &Answer) {
        let pair = answer.cookie();
        let (name, value) = pair.split_once('=').unwrap();
        let path = attributes(answer)["Path"].clone();
        self.0.retain(|(n, _, p)| (n.as_str(), p) != (name, &path));
        self.0.push((name.to_owned(), value.to_owned(), path));
    }

    /// The `Cookie` header of a request to `path`.
    pub fn header(&self, path: &str) -> String {
        let matches = |own: &str| {
            path.strip_prefix(own)
                .is_some_and(|rest| rest.is_empty() || own.ends_with('/') || rest.starts_with('/'))
        };
        let mut sent: Vec<_> = self.0.iter().filter(|c| matches(&c.2)).collect();
        sent.sort_by_key(|c| std::cmp::Reverse(c.2.len()));
        let pairs: Vec<_> = sent.iter().map(|c| format!("{}={}", c.0, c.1)).collect();
        pairs.join("; ")
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
}

/// The parts of a `Set-Cookie` after its value.
pub fn attributes(answer: &Answer) -> BTreeMap<String, String> {
    let set = answer.headers[header::SET_COOKIE].to_str().unwrap();
    set.split(';')
        .skip(1)
        .map(|part| {
            let (name, value) = part.trim().split_once('=').unwrap_or((part.trim(), ""));
            (name.to_owned(), value.to_owned())
        })
        .collect()
}

impl Signing {
    pub async fn waiting<T>(
        &self,
        names: Vec<&'static str>,
        request: impl Future<Output = T>,
        during: impl Future<Output = ()>,
    ) -> T {
        let f = &self.env.faults;
        *f.pause_at.lock().unwrap() = names;
        tokio::pin!(request);
        tokio::select! {
            _=&mut request=>panic!("request missed lock"),
            ()=f.reached.notified()=>{}
        }
        during.await;
        f.release.notify_one();
        request.await
    }
}
