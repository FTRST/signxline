//! The delivery job against a store, blobs and receivers on loopback
//! (Plan 1.7 spec §7.4 to §7.6). The app's own tests run it in the pool.

mod receiver;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::http::StatusCode;
use receiver::Receiver;
use serde_json::{Value, json};
use signxline_connect::sign::signature;
use signxline_connect::{Client, ConnectConfig, DeliverError, Deliverer, Lease, Settings};
use signxline_core::connect::{ConnectEvent, UserFilter};
use signxline_core::envelope::{
    Action, Effect, EnvelopeState, EnvelopeStatus, Folder, RecipientKind, RecipientState, apply,
};
use signxline_core::{
    AccountId, EnvelopeId, JobId, KeyRing, MasterKey, Secret, SecretPurpose, UserId,
};
use signxline_store::{
    Account, BlobConfig, Blobs, CONNECT_DELIVER_KIND, ConnectConfigRow, ConnectTarget, DeliveryRow,
    DeliveryStatus, DocumentRow, Driver, EnvelopeRow, HmacKeyRow, InstanceInfo, Job, Migration,
    NewDelivery, NewJob, SchemaState, Store, StoreError, Tx, User, UserStatus, Viewer,
    store_from_url,
};
use time::OffsetDateTime;
use uuid::Uuid;

const PDF: &[u8] = b"%PDF-1.7 content";

struct Env {
    dir: tempfile::TempDir,
    store: Arc<dyn Store>,
    blobs: Blobs,
    keys: KeyRing,
    account: Account,
    sender: UserId,
    deliverer: Deliverer,
}

fn at() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

fn settings(url: &str) -> Settings {
    Settings {
        url: url.to_owned(),
        events: vec![],
        include_data: vec![],
        include_documents: false,
        include_certificate: false,
        include_void_reason: false,
        include_hmac: false,
        requires_acknowledgement: true,
    }
}

async fn env_with(config: ConnectConfig) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}?mode=rwc", dir.path().join("db").display());
    let store = store_from_url(&url).await.unwrap();
    store.migrate().await.unwrap();
    let keys = KeyRing::new(MasterKey::generate());
    let path = dir.path().join("blobs");
    let blobs = Blobs::new(&BlobConfig::Disk { path }, keys.clone()).unwrap();
    let account = Account {
        id: AccountId::new(),
        name: "A".to_owned(),
        wrapped_key: keys.new_account_key().1,
        settings: json!({}),
        created_at: at(),
    };
    let sender = User {
        id: UserId::new(),
        email: "sender@example.test".to_owned(),
        name: "Sender".to_owned(),
        password_hash: None,
        status: UserStatus::Active,
        created_at: at(),
    };
    let mut tx = store.begin().await.unwrap();
    tx.upsert_account(&account).await.unwrap();
    tx.upsert_user(&sender).await.unwrap();
    tx.commit().await.unwrap();
    Env {
        dir,
        store,
        blobs,
        keys,
        account,
        sender: sender.id,
        deliverer: Deliverer::new(Client::new(&config).unwrap(), &config),
    }
}

async fn env() -> Env {
    env_with(ConnectConfig {
        allow_private_targets: true,
        timeout_secs: 2,
        ..ConnectConfig::default()
    })
    .await
}

impl Env {
    async fn configure(&self, settings: &Settings) -> ConnectTarget {
        let row = self.config(0, settings);
        let mut tx = self.store.begin().await.unwrap();
        let id = tx.insert_connect_config(&row, 20).await.unwrap().unwrap();
        tx.commit().await.unwrap();
        ConnectTarget::Config(id)
    }

    fn config(&self, connect_id: u32, settings: &Settings) -> ConnectConfigRow {
        ConnectConfigRow {
            account_id: self.account.id,
            connect_id,
            name: "x".to_owned(),
            enabled: true,
            users: UserFilter {
                all: true,
                ..UserFilter::default()
            },
            generation: 0,
            settings: serde_json::to_value(settings).unwrap(),
            created_at: at(),
            updated_at: at(),
        }
    }

    async fn update(&self, target: ConnectTarget, change: impl FnOnce(&mut ConnectConfigRow)) {
        let ConnectTarget::Config(id) = target else {
            unreachable!()
        };
        let mut tx = self.store.begin().await.unwrap();
        let old = tx.get_connect_config(self.account.id, id).await.unwrap();
        let mut row = old.unwrap();
        change(&mut row);
        assert!(tx.update_connect_config(&row).await.unwrap());
        tx.commit().await.unwrap();
    }

    /// A sent envelope with one document.
    async fn envelope(&self) -> EnvelopeId {
        let id = EnvelopeId::new();
        let row = EnvelopeRow {
            kind: signxline_store::EnvelopeKind::Envelope,
            id,
            account_id: self.account.id,
            sender_user_id: self.sender,
            status: EnvelopeStatus::Sent,
            version: 1,
            folder: Folder::SentItems,
            deleted_at: None,
            created_at: at(),
            sent_at: Some(at()),
            delivered_at: None,
            completed_at: None,
            declined_at: None,
            voided_at: None,
            last_status_at: at(),
            email_subject: String::new(),
            email_blurb: String::new(),
            current_routing_order: Some(1),
            voided_reason: None,
            brand: None,
            brand_locked: false,
            purge_state: "unpurged".to_owned(),
            transform_pdf_fields: false,
        };
        let account = self.account.id;
        let viewer = Viewer::new(self.sender, false);
        let put = self.blobs.put(&self.account, "application/pdf", PDF).await;
        let meta = put.unwrap();
        let document = DocumentRow {
            envelope_id: id,
            document_id: 1,
            order: 1,
            name: "a.pdf".to_owned(),
            file_extension: "pdf".to_owned(),
            blob_id: meta.id,
            size: meta.size,
            sha256: meta.sha256,
            source: None,
            reflow: None,
        };
        let mut tx = self.store.begin().await.unwrap();
        tx.insert_envelope(account, &row).await.unwrap();
        tx.insert_blob_meta(&meta).await.unwrap();
        let written = tx
            .insert_document(
                account,
                &viewer,
                id,
                &document,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await;
        assert!(written.unwrap());
        tx.commit().await.unwrap();
        id
    }

    async fn append(
        &self,
        envelope: EnvelopeId,
        target: ConnectTarget,
        (event, recipient_id): (ConnectEvent, Option<u32>),
        snapshot: Option<&Value>,
    ) -> Uuid {
        let event = (event, recipient_id);
        self.append_at(envelope, target, event, snapshot, at())
            .await
    }

    async fn append_at(
        &self,
        envelope: EnvelopeId,
        target: ConnectTarget,
        (event, recipient_id): (ConnectEvent, Option<u32>),
        snapshot: Option<&Value>,
        occurred_at: OffsetDateTime,
    ) -> Uuid {
        let account = self.account.id;
        let mut tx = self.store.begin().await.unwrap();
        let snapshot_id = match snapshot {
            Some(v) => tx
                .insert_connect_snapshot(account, envelope, v)
                .await
                .unwrap(),
            None => None,
        };
        let generation = match target {
            ConnectTarget::Config(id) => {
                let config = tx.get_connect_config(account, id).await.unwrap();
                config.unwrap().generation
            }
            ConnectTarget::Envelope => 0,
        };
        let new = NewDelivery {
            generation,
            account_id: account,
            envelope_id: envelope,
            target,
            event,
            recipient_id,
            occurred_at,
            restricted: false,
            snapshot_id,
        };
        let (id, _) = tx.append_delivery(&new).await.unwrap().unwrap();
        tx.commit().await.unwrap();
        id
    }

    /// One `envelope-sent` of a new envelope.
    async fn one(&self, target: ConnectTarget) -> Uuid {
        let envelope = self.envelope().await;
        let event = (ConnectEvent::EnvelopeSent, None);
        self.append(envelope, target, event, None).await
    }

    /// Runs the delivery's job once, as the worker would.
    async fn run(&self, id: Uuid) -> Result<Option<DeliveryStatus>, DeliverError> {
        let account = self.account.id.to_string();
        let payload = json!({ "accountId": account, "deliveryId": id.to_string() });
        let job = self.job().await;
        self.deliverer
            .deliver(&*self.store, &self.blobs, &self.keys, &payload, held(&job))
            .await
    }

    /// A running job, to deliver under its lease.
    async fn job(&self) -> Job {
        let new = NewJob {
            kind: "test".to_owned(),
            max_attempts: 1,
            ..NewJob::default()
        };
        let mut tx = self.store.begin().await.unwrap();
        tx.enqueue_job(new).await.unwrap();
        tx.commit().await.unwrap();
        let minute = Duration::from_secs(60);
        let mut jobs = self
            .store
            .claim_jobs("w", &["test"], 1, minute)
            .await
            .unwrap();
        jobs.remove(0)
    }

    async fn get(&self, id: Uuid) -> DeliveryRow {
        let mut tx = self.store.begin().await.unwrap();
        tx.get_delivery(self.account.id, id).await.unwrap().unwrap()
    }

    /// Runs the jobs that are due, and those they lead to.
    async fn drain(&self) {
        let lease = Duration::from_secs(3600);
        loop {
            let kinds = [CONNECT_DELIVER_KIND];
            let jobs = self.store.claim_jobs("w", &kinds, 10, lease).await.unwrap();
            if jobs.is_empty() {
                return;
            }
            for job in jobs {
                let id = job.payload["deliveryId"].as_str().unwrap().parse().unwrap();
                assert_eq!(self.run(id).await, Ok(Some(DeliveryStatus::Delivered)));
            }
        }
    }

    async fn add_key(&self, secret: &str, keys: &KeyRing) {
        let id = Uuid::new_v4();
        let purpose = SecretPurpose::ConnectHmac;
        let key = HmacKeyRow {
            id,
            account_id: self.account.id,
            secret: keys.seal_secret(purpose, &id.to_string(), secret.as_bytes()),
            prefix: secret[..1].to_owned(),
            created_at: at(),
        };
        let mut tx = self.store.begin().await.unwrap();
        assert!(tx.insert_hmac_key(&key, 2).await.unwrap());
        tx.commit().await.unwrap();
    }
}

fn held(job: &Job) -> Lease<'_> {
    Lease {
        job: job.id,
        token: job.lease.as_deref().unwrap(),
    }
}

fn bodies(r: &Receiver) -> Vec<Value> {
    let parse = |got: receiver::Got| serde_json::from_slice(&got.body).unwrap();
    r.requests().into_iter().map(parse).collect()
}

/// Done-when 3: what no operation reaches before Plans 1.5 and 1.6, driven
/// through the core's state machine.
#[tokio::test]
async fn every_event_of_the_state_machine_arrives() {
    let e = env().await;
    let r = Receiver::start(StatusCode::OK).await;
    let target = e.configure(&settings(&r.url("/"))).await;
    let recipient_id = 1;
    let courses = [
        vec![
            Action::Send,
            Action::Delivered { recipient_id },
            Action::Completed { recipient_id },
            Action::Finalize,
        ],
        vec![
            Action::Send,
            Action::AuthenticationFailed { recipient_id },
            Action::Delivered { recipient_id },
            Action::Declined { recipient_id },
        ],
    ];
    let mut seen = Vec::new();
    for course in courses {
        let envelope = e.envelope().await;
        let signer = RecipientState::new(1, RecipientKind::Signer, Some(1));
        let mut state = EnvelopeState::draft(true, vec![signer]);
        let mut expected = Vec::new();
        for action in course {
            let next = apply(&state, &action, at()).unwrap();
            state = next.state;
            for effect in next.effects {
                if let Effect::Connect {
                    event,
                    recipient_id,
                } = effect
                {
                    e.append(envelope, target, (event, recipient_id), None)
                        .await;
                    expected.push(event.as_str());
                }
            }
        }
        let before = r.requests().len();
        e.drain().await;
        let got = bodies(&r).split_off(before);
        let events: Vec<_> = got.iter().map(|b| b["event"].as_str().unwrap()).collect();
        assert_eq!(events, expected);
        for body in &got {
            let recipient = body["event"].as_str().unwrap().starts_with("recipient-");
            assert_eq!(body["data"]["recipientId"] == "1", recipient, "{body}");
            assert_eq!(body["data"]["envelopeId"], envelope.to_string());
            assert_eq!(body["data"]["userId"], e.sender.to_string());
        }
        seen.extend(expected);
    }
    for event in ConnectEvent::ALL {
        let reached = seen.contains(&event.as_str());
        // A void is reached over HTTP.
        assert_eq!(reached, event != ConnectEvent::EnvelopeVoided, "{event:?}");
    }
}

#[tokio::test]
#[tracing_test::traced_test]
async fn a_dead_receiver_gets_33_attempts_then_the_next_event_its_turn() {
    let e = env().await;
    let r = Receiver::start(StatusCode::INTERNAL_SERVER_ERROR).await;
    let target = e.configure(&settings(&r.url("/in?token=marker"))).await;
    let envelope = e.envelope().await;
    let event = (ConnectEvent::EnvelopeSent, None);
    let first = e.append(envelope, target, event, None).await;
    let event = (ConnectEvent::RecipientSent, Some(1));
    let second = e.append(envelope, target, event, None).await;
    for _ in 1..33 {
        let again = Err(DeliverError::Retry("answered 500".to_owned()));
        assert_eq!(e.run(first).await, again);
    }
    let d = e.get(first).await;
    assert_eq!((d.status, d.attempts), (DeliveryStatus::Pending, 32));
    assert_eq!(
        (d.last_status, e.get(second).await.job_id),
        (Some(500), None)
    );
    assert_eq!(e.run(first).await, Ok(Some(DeliveryStatus::Failed)));
    assert_eq!(
        e.get(first).await.last_error.as_deref(),
        Some("answered 500")
    );
    let counts: Vec<_> = bodies(&r).iter().map(|b| b["retryCount"].clone()).collect();
    assert_eq!(counts, (0..33).map(Value::from).collect::<Vec<_>>());
    // A run too many does nothing.
    assert_eq!(e.run(first).await, Ok(None));
    assert_eq!(r.requests().len(), 33);

    r.answer(StatusCode::NO_CONTENT);
    assert!(e.get(second).await.job_id.is_some());
    assert_eq!(e.run(second).await, Ok(Some(DeliveryStatus::Delivered)));
    assert_eq!(e.get(second).await.last_status, Some(204));

    logs_assert(|lines: &[&str]| {
        let gave_up = lines.iter().filter(|l| l.contains("giving up"));
        match (gave_up.count(), lines.iter().any(|l| l.contains("marker"))) {
            (1, false) => Ok(()),
            other => Err(format!("{other:?}")),
        }
    });
}

#[tokio::test]
async fn without_acknowledgement_there_is_one_attempt() {
    let e = env().await;
    let r = Receiver::start(StatusCode::INTERNAL_SERVER_ERROR).await;
    let once = Settings {
        requires_acknowledgement: false,
        ..settings(&r.url("/"))
    };
    let target = e.configure(&once).await;
    let id = e.one(target).await;
    assert_eq!(e.run(id).await, Ok(Some(DeliveryStatus::Failed)));
    assert_eq!(r.requests().len(), 1);
}

/// The events that waited behind one that was given up are not each tried for
/// another day. Every event is tried once, however old.
#[tokio::test]
async fn an_old_event_is_given_up_at_its_next_failure() {
    let e = env().await;
    let r = Receiver::start(StatusCode::INTERNAL_SERVER_ERROR).await;
    let target = e.configure(&settings(&r.url("/"))).await;
    let day = time::Duration::days(1);
    let mut ids = Vec::new();
    for age in [day * 4, day * 4, day * 2] {
        let envelope = e.envelope().await;
        let event = (ConnectEvent::EnvelopeSent, None);
        ids.push(e.append_at(envelope, target, event, None, at() - age).await);
    }
    assert_eq!(e.run(ids[0]).await, Ok(Some(DeliveryStatus::Failed)));
    assert!(e.run(ids[2]).await.is_err());
    assert_eq!(e.get(ids[2]).await.status, DeliveryStatus::Pending);
    r.answer(StatusCode::OK);
    assert_eq!(e.run(ids[1]).await, Ok(Some(DeliveryStatus::Delivered)));
}

#[tokio::test]
async fn a_target_that_is_not_allowed_fails_at_once() {
    let e = env_with(ConnectConfig::default()).await;
    let target = e.configure(&settings("https://10.0.0.1/")).await;
    let id = e.one(target).await;
    assert_eq!(e.run(id).await, Ok(Some(DeliveryStatus::Failed)));
    let d = e.get(id).await;
    assert_eq!(d.last_error.as_deref(), Some("target not allowed"));
}

/// Runs that die after the attempt was counted use the attempts up.
#[tokio::test]
async fn crashes_count_as_attempts() {
    let e = env().await;
    let r = Receiver::start(StatusCode::OK).await;
    let target = e.configure(&settings(&r.url("/"))).await;
    let id = e.one(target).await;
    let mut tx = e.store.begin().await.unwrap();
    for _ in 0..33 {
        tx.start_attempt(e.account.id, id).await.unwrap().unwrap();
    }
    tx.commit().await.unwrap();
    assert_eq!(e.run(id).await, Ok(Some(DeliveryStatus::Failed)));
    assert_eq!(r.connections(), 0);
}

#[tokio::test]
#[tracing_test::traced_test]
async fn events_of_a_receiver_that_is_gone_are_dropped() {
    let e = env().await;
    let r = Receiver::start(StatusCode::OK).await;
    let deleted = e.configure(&settings(&r.url("/old"))).await;
    let off = e.configure(&settings(&r.url("/off"))).await;
    let waiting = [e.one(deleted).await, e.one(off).await];
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.delete_connect_config(e.account.id, 1).await.unwrap());
    tx.commit().await.unwrap();
    e.update(off, |row| row.enabled = false).await;
    let new = e.configure(&settings(&r.url("/new"))).await;
    assert_ne!(new, deleted);
    // An envelope's own receiver without its settings.
    let own = e.one(ConnectTarget::Envelope).await;
    for (id, target) in [
        (waiting[0], "Config(1)"),
        (waiting[1], "Config(2)"),
        (own, "Envelope"),
    ] {
        assert_eq!(e.run(id).await, Ok(Some(DeliveryStatus::Dropped)));
        // Once, although a second run finds nothing to do.
        assert_eq!(e.run(id).await, Ok(None));
        logs_assert(|lines: &[&str]| {
            let id = id.to_string();
            let about: Vec<_> = lines.iter().filter(|l| l.contains(&id)).collect();
            match about[..] {
                [line] if line.contains("dropped") && line.contains(target) => Ok(()),
                _ => Err(format!("{target}: {about:?}")),
            }
        });
    }
    assert_eq!(r.connections(), 0);
    // It may hold a token.
    assert!(!logs_contain(&r.url("/")));
}

/// The new receiver may be somebody else's, so nothing meant for the old one
/// goes there. What happens from then on does.
#[tokio::test]
async fn waiting_events_do_not_go_to_other_users_receiver() {
    let e = env().await;
    let old = Receiver::start(StatusCode::NOT_FOUND).await;
    let new = Receiver::start(StatusCode::OK).await;
    let target = e.configure(&settings(&old.url("/"))).await;
    let id = e.one(target).await;
    assert!(e.run(id).await.is_err());
    let changed = serde_json::to_value(settings(&new.url("/"))).unwrap();
    let other = UserId::new();
    e.update(target, |row| {
        row.settings = changed;
        row.users = UserFilter {
            all: false,
            except: false,
            users: vec![other],
        };
    })
    .await;
    assert_eq!(e.run(id).await, Ok(Some(DeliveryStatus::Dropped)));
    let sender = e.sender;
    e.update(target, |row| row.users.users.push(sender)).await;
    assert_eq!(new.connections(), 0);
    let later = e.one(target).await;
    assert_eq!(e.run(later).await, Ok(Some(DeliveryStatus::Delivered)));
}

#[tokio::test]
async fn turning_a_receiver_on_again_brings_nothing_back() {
    let e = env().await;
    let r = Receiver::start(StatusCode::OK).await;
    let target = e.configure(&settings(&r.url("/"))).await;
    let id = e.one(target).await;
    e.update(target, |row| row.enabled = false).await;
    e.update(target, |row| row.enabled = true).await;
    assert_eq!(e.run(id).await, Ok(Some(DeliveryStatus::Dropped)));
    assert_eq!(r.connections(), 0);
}

/// The sender is looked at for each attempt, not only the generation.
#[tokio::test]
async fn an_attempt_checks_the_sender() {
    let e = env().await;
    let r = Receiver::start(StatusCode::OK).await;
    let target = e.configure(&settings(&r.url("/"))).await;
    let id = e.one(target).await;
    let url = format!("sqlite://{}", e.dir.path().join("db").display());
    let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
    let change = sqlx::query("UPDATE connect_config SET all_users = 0");
    change.execute(&pool).await.unwrap();
    assert_eq!(e.run(id).await, Ok(Some(DeliveryStatus::Dropped)));
    assert_eq!(r.connections(), 0);
}

/// Another run has the job: this one neither sends nor writes.
#[tokio::test]
async fn a_lost_lease_ends_the_run() {
    let e = env().await;
    let r = Receiver::start(StatusCode::OK).await;
    let target = e.configure(&settings(&r.url("/"))).await;
    let id = e.one(target).await;
    let payload = json!({
        "accountId": e.account.id.to_string(), "deliveryId": id.to_string(),
    });
    let job = e.job().await;
    let token = held(&job).token;
    e.store.complete_job(job.id, token).await.unwrap();
    let run = e
        .deliverer
        .deliver(&*e.store, &e.blobs, &e.keys, &payload, held(&job));
    assert_eq!(run.await, Err(DeliverError::LeaseLost));
    assert_eq!(r.connections(), 0);
    let d = e.get(id).await;
    assert_eq!((d.status, d.attempts), (DeliveryStatus::Pending, 0));
}

/// Lost while the message was out, whatever the answer: the other run may be
/// sending it again, and the next event must not overtake that.
#[tokio::test]
async fn a_lease_lost_during_an_attempt_records_nothing() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for answer in ["200 OK", "500 Internal Server Error", "refused"] {
        let e = env().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let once = Settings {
            requires_acknowledgement: answer != "refused",
            ..settings(&url)
        };
        let target = e.configure(&once).await;
        let id = e.one(target).await;
        let payload = json!({
            "accountId": e.account.id.to_string(), "deliveryId": id.to_string(),
        });
        let job = e.job().await;
        let run = e
            .deliverer
            .deliver(&*e.store, &e.blobs, &e.keys, &payload, held(&job));
        let receiver = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            assert!(socket.read(&mut [0; 1024]).await.unwrap() > 0);
            let token = held(&job).token;
            e.store.complete_job(job.id, token).await.unwrap();
            let head = format!("HTTP/1.1 {answer}\r\ncontent-length: 0\r\n\r\n");
            socket.write_all(head.as_bytes()).await.unwrap();
        };
        let (ended, ()) = tokio::join!(run, receiver);
        assert_eq!(ended, Err(DeliverError::LeaseLost), "{answer}");
        let d = e.get(id).await;
        assert_eq!((d.status, d.attempts), (DeliveryStatus::Pending, 1));
        assert_eq!((d.last_status, d.last_error), (None, None), "{answer}");
    }
}

/// The account is suspended while the documents are read, that is after the first look.
#[tokio::test]
async fn a_suspension_while_documents_are_read() {
    let e = env().await;
    let r = Receiver::start(StatusCode::OK).await;
    let with_documents = Settings {
        include_documents: true,
        ..settings(&r.url("/"))
    };
    let target = e.configure(&with_documents).await;
    let envelope = e.envelope().await;
    let event = (ConnectEvent::EnvelopeSent, None);
    let id = e.append(envelope, target, event, Some(&json!({}))).await;

    // Storage that has the same files, and suspends the account before it answers.
    let (files, store, account) = (e.dir.path().join("blobs"), e.store.clone(), e.account.id);
    let storage = axum::Router::new().fallback(move |req: axum::extract::Request| async move {
        let mut tx = store.begin().await.unwrap();
        let lock = tx.change_rights(account).await.unwrap();
        let all = signxline_store::Suspension {
            level: signxline_store::SuspensionLevel::All,
            reason: "x".to_owned(),
            since: at(),
        };
        tx.set_suspension(&lock, Some(&all)).await.unwrap();
        tx.commit().await.unwrap();
        let file = files.join(req.uri().path().trim_start_matches("/b/"));
        let headers = [
            ("etag", "\"1\""),
            ("last-modified", "Wed, 30 Dec 2026 10:00:00 GMT"),
        ];
        (headers, std::fs::read(file).unwrap())
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = s3(listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, storage).await });
    let blobs = Blobs::new(&config, e.keys.clone()).unwrap();

    let payload = json!({
        "accountId": e.account.id.to_string(), "deliveryId": id.to_string(),
    });
    let job = e.job().await;
    let run = e
        .deliverer
        .deliver(&*e.store, &blobs, &e.keys, &payload, held(&job));
    assert_eq!(run.await, Ok(Some(DeliveryStatus::Failed)));
    let row = e.get(id).await;
    assert_eq!(row.last_error.as_deref(), Some("account suspended"));
    assert_eq!(r.connections(), 0);
}

fn s3(addr: std::net::SocketAddr) -> BlobConfig {
    BlobConfig::S3 {
        bucket: "b".to_owned(),
        endpoint: Some(format!("http://{addr}")),
        region: "r".to_owned(),
        access_key_id: "a".to_owned(),
        secret_access_key: Secret("s".to_owned()),
        path_style: true,
    }
}

/// Documents come from storage, which can hang like a receiver.
#[tokio::test]
async fn slow_storage_ends_an_attempt() {
    let e = env().await;
    let r = Receiver::start(StatusCode::OK).await;
    let with_documents = Settings {
        include_documents: true,
        ..settings(&r.url("/"))
    };
    let target = e.configure(&with_documents).await;
    let envelope = e.envelope().await;
    let event = (ConnectEvent::EnvelopeSent, None);
    let id = e.append(envelope, target, event, Some(&json!({}))).await;
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let config = s3(silent.local_addr().unwrap());
    let blobs = Blobs::new(&config, e.keys.clone()).unwrap();
    let payload = json!({
        "accountId": e.account.id.to_string(), "deliveryId": id.to_string(),
    });
    let job = e.job().await;
    let start = std::time::Instant::now();
    let run = e
        .deliverer
        .deliver(&*e.store, &blobs, &e.keys, &payload, held(&job));
    let error = "reading the documents took too long".to_owned();
    assert_eq!(run.await, Err(DeliverError::Retry(error)));
    // The limit is 2 s here.
    assert!(start.elapsed() < Duration::from_secs(15));
    assert_eq!((e.get(id).await.attempts, r.connections()), (1, 0));
}

/// Each attempt uses the configuration as it is then.
#[tokio::test]
async fn a_changed_url_is_used_by_the_next_attempt() {
    let e = env().await;
    let old = Receiver::start(StatusCode::NOT_FOUND).await;
    let new = Receiver::start(StatusCode::OK).await;
    let target = e.configure(&settings(&old.url("/"))).await;
    let id = e.one(target).await;
    assert!(e.run(id).await.is_err());
    let changed = serde_json::to_value(settings(&new.url("/"))).unwrap();
    e.update(target, |row| row.settings = changed).await;
    assert_eq!(e.run(id).await, Ok(Some(DeliveryStatus::Delivered)));
    assert_eq!(bodies(&new)[0]["retryCount"], 1);
}

#[tokio::test]
#[tracing_test::traced_test]
async fn messages_are_signed_with_every_key() {
    let e = env().await;
    let r = Receiver::start(StatusCode::OK).await;
    let signed = Settings {
        include_hmac: true,
        ..settings(&r.url("/"))
    };
    let target = e.configure(&signed).await;
    // Without a key nothing is sent, and there is one warning for the receiver.
    let id = e.one(target).await;
    for _ in 0..2 {
        let error = "the account has no HMAC key to sign with".to_owned();
        assert_eq!(e.run(id).await, Err(DeliverError::Retry(error)));
    }
    assert_eq!(r.connections(), 0);
    logs_assert(|lines: &[&str]| {
        match lines
            .iter()
            .filter(|l| l.contains("nothing is sent to it until"))
            .count()
        {
            1 => Ok(()),
            n => Err(format!("{n} warnings")),
        }
    });
    e.add_key("one", &e.keys).await;
    e.add_key("two", &e.keys).await;
    // The message that waited, now signed.
    assert_eq!(e.run(id).await, Ok(Some(DeliveryStatus::Delivered)));
    let got = r.requests();
    let header = |n: usize, name| got[n].headers.get(name).map(|v| v.to_str().unwrap());
    for (name, key) in [
        ("x-docusign-signature-1", "one"),
        ("x-docusign-signature-2", "two"),
    ] {
        let expected = signature(key.as_bytes(), &got[0].body);
        assert_eq!(header(0, name), Some(expected.as_str()));
    }
}

/// Also if there is no second attempt: rather not at all than unsigned.
#[tokio::test]
async fn one_attempt_without_a_key_sends_nothing() {
    let e = env().await;
    let r = Receiver::start(StatusCode::OK).await;
    let once = Settings {
        include_hmac: true,
        requires_acknowledgement: false,
        ..settings(&r.url("/"))
    };
    let target = e.configure(&once).await;
    let id = e.one(target).await;
    assert_eq!(e.run(id).await, Ok(Some(DeliveryStatus::Failed)));
    assert_eq!(r.connections(), 0);
}

/// A store whose `n`th `begin` from now fails, once.
struct Failing {
    inner: Arc<dyn Store>,
    fails_in: AtomicUsize,
}

macro_rules! failing {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        #[async_trait::async_trait]
        impl Store for Failing {
            fn driver(&self) -> Driver {
                self.inner.driver()
            }

            fn migrations(&self) -> &'static [Migration] {
                self.inner.migrations()
            }

            async fn begin(&self) -> Result<Box<dyn Tx + '_>, StoreError> {
                if self.fails_in.fetch_sub(1, Ordering::SeqCst) == 1 {
                    return Err(StoreError::Db("no connection".to_owned()));
                }
                self.inner.begin().await
            }

            $(async fn $name(&self, $($arg: $ty),*) -> $ret {
                self.inner.$name($($arg),*).await
            })*
        }
    };
}

failing! {
    check_schema(migrations: &[Migration]) -> Result<SchemaState, StoreError>;
    migrate_with(migrations: &[Migration]) -> Result<u32, StoreError>;
    ping() -> Result<(), StoreError>;
    instance() -> Result<Option<InstanceInfo>, StoreError>;
    init_instance(id: &str) -> Result<(), StoreError>;
    claim_jobs_shared(w: &str, kinds: &[&str], max: u32, per_lane: u32, lease: Duration) -> Result<Vec<Job>, StoreError>;
    heartbeat(id: JobId, token: &str, lease: Duration) -> Result<(), StoreError>;
    complete_job(id: JobId, token: &str) -> Result<(), StoreError>;
    fail_job(id: JobId, token: &str, error: &str, permanent: bool) -> Result<(), StoreError>;
    get_job(id: JobId) -> Result<Option<Job>, StoreError>;
    view_frame_ancestors(token_hash: [u8; 32]) -> Result<Vec<String>, StoreError>;
    session_frame_ancestors(session: Uuid) -> Result<Vec<String>, StoreError>;
}

/// Wherever the store fails once, a receiver that gets a single attempt gets
/// it, once, and it counts as what it was.
#[tokio::test]
async fn a_store_error_costs_no_attempt() {
    for fails_in in 1..=4 {
        let e = env().await;
        let r = Receiver::start(StatusCode::OK).await;
        let once = Settings {
            requires_acknowledgement: false,
            include_hmac: true,
            ..settings(&r.url("/"))
        };
        e.add_key("one", &e.keys).await;
        let target = e.configure(&once).await;
        let id = e.one(target).await;
        let store = Failing {
            inner: e.store.clone(),
            fails_in: AtomicUsize::new(fails_in),
        };
        let account = e.account.id.to_string();
        let payload = json!({ "accountId": account, "deliveryId": id.to_string() });
        let job = e.job().await;
        for _ in 0..2 {
            let (deliverer, lease) = (&e.deliverer, held(&job));
            let _ = deliverer
                .deliver(&store, &e.blobs, &e.keys, &payload, lease)
                .await;
        }
        let d = e.get(id).await;
        assert_eq!(
            (d.status, d.attempts),
            (DeliveryStatus::Delivered, 1),
            "{fails_in}"
        );
        assert_eq!(r.requests().len(), 1, "{fails_in}");
    }
}

/// A row that can't be read is tried again, but does not block its stream for
/// ever.
#[tokio::test]
async fn a_damaged_row_is_given_up_after_a_while() {
    for damage in [
        "UPDATE connect_snapshot SET summary = '{'",
        "UPDATE connect_config SET settings = '{'",
    ] {
        damaged(damage).await;
    }
}

async fn damaged(damage: &'static str) {
    let e = env().await;
    let r = Receiver::start(StatusCode::OK).await;
    let with_summary = Settings {
        include_data: vec!["recipients".to_owned()],
        ..settings(&r.url("/"))
    };
    let target = e.configure(&with_summary).await;
    let mut ids = Vec::new();
    for days in [0, 4] {
        let envelope = e.envelope().await;
        let event = (ConnectEvent::EnvelopeSent, None);
        let then = at() - time::Duration::days(days);
        let empty = json!({});
        let id = e
            .append_at(envelope, target, event, Some(&empty), then)
            .await;
        ids.push(id);
    }
    let url = format!("sqlite://{}", e.dir.path().join("db").display());
    let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
    sqlx::query(damage).execute(&pool).await.unwrap();
    assert!(matches!(e.run(ids[0]).await, Err(DeliverError::Retry(_))));
    let d = e.get(ids[0]).await;
    assert_eq!((d.status, d.attempts), (DeliveryStatus::Pending, 0));
    assert_eq!(e.run(ids[1]).await, Ok(Some(DeliveryStatus::Failed)));
    assert_eq!(r.connections(), 0);
}

/// Acknowledgement turned off after a failure: no further attempt, and the
/// failure stays on record.
#[tokio::test]
async fn giving_up_keeps_the_last_failure() {
    let e = env().await;
    let r = Receiver::start(StatusCode::BAD_GATEWAY).await;
    let target = e.configure(&settings(&r.url("/"))).await;
    let id = e.one(target).await;
    assert!(e.run(id).await.is_err());
    let once = Settings {
        requires_acknowledgement: false,
        ..settings(&r.url("/"))
    };
    let once = serde_json::to_value(once).unwrap();
    e.update(target, |row| row.settings = once).await;
    assert_eq!(e.run(id).await, Ok(Some(DeliveryStatus::Failed)));
    let d = e.get(id).await;
    assert_eq!(d.last_status, Some(502));
    assert_eq!(d.last_error.as_deref(), Some("answered 502"));
    assert_eq!(r.requests().len(), 1);
}

/// Never unsigned where a signature was asked for, and not for ever: what
/// cannot be read fails the attempt, and the attempts run out.
#[tokio::test]
async fn what_cannot_be_read_fails_the_attempt() {
    let e = env().await;
    let r = Receiver::start(StatusCode::OK).await;
    let signed = Settings {
        include_hmac: true,
        ..settings(&r.url("/"))
    };
    e.add_key("lost", &KeyRing::new(MasterKey::generate()))
        .await;
    let bad_key = e.configure(&signed).await;
    let bad_settings = e.configure(&settings("x")).await;
    e.update(bad_settings, |row| row.settings = json!({})).await;
    let mut ids = vec![e.one(bad_key).await, e.one(bad_settings).await];

    let with_documents = Settings {
        include_documents: true,
        ..settings(&r.url("/"))
    };
    let target = e.configure(&with_documents).await;
    let envelope = e.envelope().await;
    let event = (ConnectEvent::EnvelopeSent, None);
    ids.push(e.append(envelope, target, event, Some(&json!({}))).await);
    std::fs::remove_dir_all(e.dir.path().join("blobs")).unwrap();

    let whats = ["an HMAC key", "the stored settings", "a document"];
    for (id, what) in ids.into_iter().zip(whats) {
        let error = format!("{what} cannot be read");
        for _ in 1..33 {
            assert_eq!(e.run(id).await, Err(DeliverError::Retry(error.clone())));
        }
        assert_eq!(e.run(id).await, Ok(Some(DeliveryStatus::Failed)), "{what}");
    }
    assert_eq!(r.connections(), 0);
}

#[tokio::test]
async fn documents_go_along_if_they_fit() {
    let snapshot = json!({"envelopeDocuments": [{"documentId": "1", "name": "a.pdf"}]});
    let mut max_payload_bytes = 10_000;
    for whole in [true, false] {
        let e = env_with(ConnectConfig {
            allow_private_targets: true,
            max_payload_bytes,
            ..ConnectConfig::default()
        })
        .await;
        let r = Receiver::start(StatusCode::OK).await;
        let with_documents = Settings {
            include_documents: true,
            ..settings(&r.url("/"))
        };
        let target = e.configure(&with_documents).await;
        let envelope = e.envelope().await;
        let event = (ConnectEvent::EnvelopeSent, None);
        let id = e.append(envelope, target, event, Some(&snapshot)).await;
        assert_eq!(e.run(id).await, Ok(Some(DeliveryStatus::Delivered)));
        let data = &bodies(&r)[0]["data"];
        let document = &data["envelopeSummary"]["envelopeDocuments"][0];
        assert_eq!(document["name"], "a.pdf");
        assert_eq!(document.get("PDFBytes").is_some(), whole);
        assert_eq!(data.get("documentsOmitted").is_none(), whole);
        // Next, a little less than this one was: enough without the bytes.
        max_payload_bytes = r.requests()[0].body.len() as u64 - 10;
    }
}

#[tokio::test]
async fn a_job_that_names_nothing_ends() {
    let e = env().await;
    assert_eq!(e.run(Uuid::new_v4()).await, Ok(None));
    let bad = json!({"deliveryId": "x"});
    let job = e.job().await;
    let done = e
        .deliverer
        .deliver(&*e.store, &e.blobs, &e.keys, &bad, held(&job))
        .await;
    assert_eq!(done, Err(DeliverError::BadPayload));
}
