//! Mails that end while a worker still has them: its lease is lost, or the
//! recipient is removed. On both databases, with the pool and the driver that
//! `serve` has.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::Method;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::rest::{Rest, rest};
use serde_json::{Value, json};
use signxline::worker::{WorkerPool, mail_handlers};
use signxline_core::{EnvelopeId, JobId, UserId};
use signxline_mail::{Driver as MailDriver, EmailConfig, Tls};
use signxline_store::{
    DELIVER_MAIL_KIND, Driver, InstanceInfo, Job, MailStatus, Migration, SchemaState, Store,
    StoreError, Tx, Viewer,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const TAKEN: &str = "250 stored";
const REFUSED: &str = "550 5.1.1 nobody here";
/// More than anything here takes.
const LONG: Duration = Duration::from_secs(20);
const LEASE: Duration = Duration::from_secs(600);
/// How often the pool renews a lease, and how long the answer of the mail
/// server may take to be recorded.
const HEARTBEAT: Duration = Duration::from_secs(20);
const RECORD_MAX: Duration = Duration::from_secs(300);

/// A mail server that says when it has a mail, and answers when it is told to.
struct Slow {
    port: u16,
    reached: Arc<Notify>,
    answers: mpsc::UnboundedSender<&'static str>,
}

impl Slow {
    async fn start() -> Slow {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let reached = Arc::new(Notify::new());
        let (answers, told) = mpsc::unbounded_channel();
        let (has_it, told) = (reached.clone(), Arc::new(Mutex::new(told)));
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                tokio::spawn(talk(tcp, has_it.clone(), told.clone()));
            }
        });
        Slow {
            port,
            reached,
            answers,
        }
    }

    async fn has_a_mail(&self) {
        let reached = tokio::time::timeout(LONG, self.reached.notified());
        reached.await.expect("it gets a mail");
    }

    fn answer(&self, answer: &'static str) {
        self.answers.send(answer).unwrap();
    }
}

async fn talk(
    tcp: TcpStream,
    reached: Arc<Notify>,
    told: Arc<Mutex<mpsc::UnboundedReceiver<&'static str>>>,
) -> Option<()> {
    let mut tcp = BufReader::new(tcp);
    tcp.write_all(b"220 test ESMTP\r\n").await.ok()?;
    let mut in_mail = false;
    loop {
        let mut line = String::new();
        if tcp.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        let reply = match line.trim_end() {
            "." => {
                in_mail = false;
                reached.notify_one();
                told.lock().await.recv().await?
            }
            _ if in_mail => continue,
            "DATA" => {
                in_mail = true;
                "354 go"
            }
            "QUIT" => "221 bye",
            _ => "250 ok",
        };
        tcp.write_all(format!("{reply}\r\n").as_bytes())
            .await
            .ok()?;
    }
}

/// A store that starts no transaction while it is shut, as one whose
/// connections are all in use.
struct Gate {
    inner: Arc<dyn Store>,
    open: watch::Sender<bool>,
    waiting: AtomicUsize,
    /// The last job that was claimed through it.
    claimed: std::sync::Mutex<Option<Job>>,
}

/// One that waits, until it goes on or is dropped.
struct Waits<'a>(&'a AtomicUsize);

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Gate {
    /// Returns once `n` transactions wait to start.
    async fn waited_for_by(&self, n: usize) {
        for _ in 0..200 {
            if self.waiting.load(Ordering::SeqCst) == n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never {n} waiting");
    }
}

macro_rules! gate {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        #[async_trait]
        impl Store for Gate {
            fn driver(&self) -> Driver {
                self.inner.driver()
            }

            fn migrations(&self) -> &'static [Migration] {
                self.inner.migrations()
            }

            async fn begin(&self) -> Result<Box<dyn Tx + '_>, StoreError> {
                self.waiting.fetch_add(1, Ordering::SeqCst);
                let waits = Waits(&self.waiting);
                self.open.subscribe().wait_for(|open| *open).await.unwrap();
                drop(waits);
                self.inner.begin().await
            }

            async fn claim_jobs_shared(
                &self,
                worker: &str,
                kinds: &[&str],
                max: u32,
                per_lane: u32,
                lease: Duration,
            ) -> Result<Vec<Job>, StoreError> {
                let claimed = self.inner.claim_jobs_shared(worker, kinds, max, per_lane, lease);
                let jobs = claimed.await?;
                if let Some(job) = jobs.last() {
                    *self.claimed.lock().unwrap() = Some(job.clone());
                }
                Ok(jobs)
            }

            $(async fn $name(&self, $($arg: $ty),*) -> $ret {
                self.inner.$name($($arg),*).await
            })*
        }
    };
}

gate! {
    check_schema(migrations: &[Migration]) -> Result<SchemaState, StoreError>;
    migrate_with(migrations: &[Migration]) -> Result<u32, StoreError>;
    ping() -> Result<(), StoreError>;
    instance() -> Result<Option<InstanceInfo>, StoreError>;
    init_instance(id: &str) -> Result<(), StoreError>;
    heartbeat(id: JobId, token: &str, lease: Duration) -> Result<(), StoreError>;
    complete_job(id: JobId, token: &str) -> Result<(), StoreError>;
    fail_job(id: JobId, token: &str, error: &str, permanent: bool) -> Result<(), StoreError>;
    get_job(id: JobId) -> Result<Option<Job>, StoreError>;
    view_frame_ancestors(token_hash: [u8; 32]) -> Result<Vec<String>, StoreError>;
    session_frame_ancestors(session: Uuid) -> Result<Vec<String>, StoreError>;
}

/// `test` on SQLite, and on PostgreSQL if there is one.
async fn on_both(test: impl AsyncFn(&Rest, &Slow)) {
    let run = async |url: Option<String>| {
        let slow = Slow::start().await;
        let e = rest(|config| {
            if let Some(url) = url {
                config.store.url = url;
            }
            config.email = Some(EmailConfig {
                driver: MailDriver::Smtp,
                from: Some("sign@example.test".to_owned()),
                host: Some("127.0.0.1".to_owned()),
                port: Some(slow.port),
                tls: Tls::None,
                ..EmailConfig::dev()
            });
        })
        .await;
        test(&e, &slow).await;
    };
    run(None).await;
    if let Some(schema) = common::PgSchema::new().await {
        run(Some(schema.url())).await;
        schema.drop().await;
    }
}

/// Sends an envelope to two signers, the second after the first.
async fn sent(e: &Rest) -> EnvelopeId {
    let signer = |id: &str| {
        json!({
            "recipientId": id, "routingOrder": id,
            "name": "Ben", "email": format!("ben{id}@example.test"),
        })
    };
    let envelope = json!({
        "status": "sent",
        "emailSubject": "Lease",
        "documents": [{
            "documentId": "1",
            "name": "a.pdf",
            "documentBase64": STANDARD.encode(common::pdf_noting("x")),
        }],
        "recipients": {"signers": [signer("1"), signer("2")]},
    });
    let made = e.call(Method::POST, "/envelopes", envelope).await;
    made["envelopeId"].as_str().unwrap().parse().unwrap()
}

/// Claims the mail job that is due, if there is one.
async fn claim(e: &Rest) -> Option<Job> {
    let claimed = e.app.store.claim_jobs("w", &[DELIVER_MAIL_KIND], 1, LEASE);
    claimed.await.unwrap().pop()
}

fn mail_id(job: &Job) -> Uuid {
    job.payload["mail"].as_str().unwrap().parse().unwrap()
}

/// The trail's words on mails, each with the recipient.
async fn told(e: &Rest, envelope: EnvelopeId) -> Vec<(String, Option<String>)> {
    let anyone = Viewer {
        user: UserId::new(),
        admin: true,
    };
    let mut tx = e.app.store.begin().await.unwrap();
    let trail = tx
        .audit_events(
            e.account,
            &anyone,
            envelope,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    let mails = trail.into_iter().map(|row| row.record);
    mails
        .filter(|r| r.action.starts_with("mail_"))
        .map(|r| (r.action, r.details.get("recipient_id").cloned()))
        .collect()
}

fn first(action: &str) -> (String, Option<String>) {
    (action.to_owned(), Some("1".to_owned()))
}

/// Lets a pool send the mail of `envelope`, whose lease is lost while the
/// `answer` waits to be recorded. Returns the job as another worker has it, once
/// the pool has stopped.
async fn lose_the_lease(e: &Rest, slow: &Slow, gate: &Arc<Gate>, answer: &'static str) -> Job {
    let app = Arc::new(e.app.on_store(gate.clone()));
    let stop = CancellationToken::new();
    let pool = WorkerPool::new(app.clone(), mail_handlers(&app).unwrap(), 1);
    let run = tokio::spawn(pool.run(stop.clone()));
    slow.has_a_mail().await;
    gate.open.send_replace(false);
    slow.answer(answer);
    gate.waited_for_by(1).await;

    // Another worker gets the job.
    let store = &e.app.store;
    let job = gate.claimed.lock().unwrap().take().unwrap();
    let short = Duration::from_millis(100);
    let lease = job.lease.as_deref().unwrap();
    store.heartbeat(job.id, lease, short).await.unwrap();
    tokio::time::sleep(short * 2).await;
    let other = claim(e).await.unwrap();
    assert_eq!(other.id, job.id);

    // The pool waits for what it runs, and that ends with the next heartbeat.
    stop.cancel();
    pass(HEARTBEAT).await;
    let stopped = tokio::time::timeout(Duration::from_secs(9), run).await;
    stopped.expect("the run is stopped").unwrap();
    other
}

/// Lets `time` pass at once.
async fn pass(time: Duration) {
    tokio::time::pause();
    tokio::time::advance(time).await;
    tokio::time::resume();
}

fn gate(e: &Rest) -> Arc<Gate> {
    Arc::new(Gate {
        inner: e.app.store.clone(),
        open: watch::Sender::new(true),
        waiting: AtomicUsize::new(0),
        claimed: std::sync::Mutex::new(None),
    })
}

/// What the mail server has said is recorded although the run was stopped before
/// that was possible.
#[tokio::test]
async fn an_answer_outlives_the_lease() {
    on_both(async |e, slow| {
        for (answer, status, words) in [
            (TAKEN, MailStatus::Sent, vec![first("mail_sent")]),
            // Its attempt is taken back, and the mail is the other worker's.
            (REFUSED, MailStatus::Queued, vec![]),
        ] {
            while claim(e).await.is_some() {}
            let envelope = sent(e).await;
            let gate = gate(e);
            let other = lose_the_lease(e, slow, &gate, answer).await;
            assert!(told(e, envelope).await.is_empty(), "{answer}");
            gate.open.send_replace(true);

            let mut place = None;
            for _ in 0..100 {
                let mut tx = e.app.store.begin().await.unwrap();
                place = tx.mail_place(mail_id(&other)).await.unwrap();
                tx.rollback().await.unwrap();
                let place = place.as_ref().unwrap();
                if place.mail.status == MailStatus::Sent || !place.in_doubt {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let place = place.unwrap();
            assert_eq!(place.mail.status, status, "{answer}");
            assert_eq!(place.in_doubt, answer == TAKEN, "{answer}");
            assert_eq!(told(e, envelope).await, words, "{answer}");

            // The other worker finds it sent, or gives it up without a doubt.
            let handler = mail_handlers(&e.app).unwrap()[DELIVER_MAIL_KIND].clone();
            let words = if answer == TAKEN {
                handler.run(&e.app, &other).await.unwrap();
                words
            } else {
                let lease = other.lease.as_deref().unwrap();
                let failed = e.app.store.fail_job(other.id, lease, "x", true);
                failed.await.unwrap();
                handler.failed(&e.app, &other).await;
                vec![first("mail_failed")]
            };
            assert_eq!(told(e, envelope).await, words, "{answer}");
        }
    })
    .await;
}

/// A database that never lets it doesn't keep it for ever.
#[tokio::test]
async fn recording_an_answer_has_an_end() {
    on_both(async |e, slow| {
        let envelope = sent(e).await;
        let gate = gate(e);
        lose_the_lease(e, slow, &gate, TAKEN).await;
        gate.waited_for_by(1).await;
        pass(RECORD_MAX).await;
        gate.waited_for_by(0).await;
        assert!(told(e, envelope).await.is_empty());
    })
    .await;
}

/// How the sender removes the first recipient: by the path, or in a list.
async fn remove(e: &Rest, envelope: EnvelopeId, in_a_list: bool) {
    let path = format!("/envelopes/{envelope}/recipients");
    if in_a_list {
        let list = json!({"signers": [{"recipientId": "1"}]});
        e.call(Method::DELETE, &path, list).await;
    } else {
        let path = format!("{path}/1");
        e.call(Method::DELETE, &path, Value::Null).await;
    }
}

/// The sender removes the recipient while the mail server has their mail. Its
/// row goes, so the removal says that it may have arrived, whatever the server
/// answers then.
#[tokio::test]
async fn a_removal_tells_of_a_mail_on_its_way() {
    on_both(async |e, slow| {
        for (answer, in_a_list) in [(TAKEN, false), (TAKEN, true), (REFUSED, false)] {
            let what = format!("{answer}, in a list: {in_a_list}");
            while claim(e).await.is_some() {}
            let envelope = sent(e).await;
            let job = claim(e).await.unwrap();
            let handler = mail_handlers(&e.app).unwrap()[DELIVER_MAIL_KIND].clone();
            let (app, its) = (e.app.clone(), job.clone());
            let run = tokio::spawn(async move { handler.run(&app, &its).await });
            slow.has_a_mail().await;
            assert!(told(e, envelope).await.is_empty(), "{what}");
            remove(e, envelope, in_a_list).await;
            let words = [first("mail_unconfirmed")];
            assert_eq!(told(e, envelope).await, words, "{what}");
            slow.answer(answer);
            let ended = run.await.unwrap();
            assert_eq!(ended.is_ok(), answer == TAKEN, "{what}");
            assert_eq!(told(e, envelope).await, words, "{what}");
        }
    })
    .await;
}

/// A mail that has ended has had its word, and one that nobody got needs none.
#[tokio::test]
async fn a_removal_says_nothing_else_of_mails() {
    on_both(async |e, slow| {
        for (how, words) in [
            ("waiting", vec![]),
            ("refused", vec![]),
            ("sent", vec![first("mail_sent")]),
            ("given up", vec![first("mail_unconfirmed")]),
        ] {
            while claim(e).await.is_some() {}
            let envelope = sent(e).await;
            let job = claim(e).await.unwrap();
            let handler = mail_handlers(&e.app).unwrap()[DELIVER_MAIL_KIND].clone();
            match how {
                "refused" | "sent" => {
                    slow.answer(if how == "sent" { TAKEN } else { REFUSED });
                    let ended = handler.run(&e.app, &job).await;
                    assert_eq!(ended.is_ok(), how == "sent");
                    slow.has_a_mail().await;
                }
                "given up" => {
                    // The worker dies, and so does the job.
                    tokio::select! {
                        ended = handler.run(&e.app, &job) => panic!("it waits: {ended:?}"),
                        () = slow.has_a_mail() => {}
                    }
                    slow.answer(TAKEN);
                    let lease = job.lease.as_deref().unwrap();
                    let failed = e.app.store.fail_job(job.id, lease, "x", true);
                    failed.await.unwrap();
                    handler.failed(&e.app, &job).await;
                }
                _ => {}
            }
            assert_eq!(told(e, envelope).await, words, "{how}");
            remove(e, envelope, false).await;
            assert_eq!(told(e, envelope).await, words, "{how}");
        }
    })
    .await;
}
