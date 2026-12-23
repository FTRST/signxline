//! Connect configurations, keys and delivery streams (Plan 1.7 spec §6,
//! §7.5, §7.6).

use signxline_core::connect::{ConnectEvent, UserFilter};

use super::*;
use crate::{
    CONNECT_DELIVER_KIND, ConnectConfigRow, ConnectTarget, DeliveryRow, DeliveryStatus, HmacKeyRow,
    NewDelivery, SourceDocument,
};

/// `n` seconds from a fixed time (`secs` counts from now, so two calls can
/// differ).
fn at(n: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_800_000_000 + n).unwrap()
}

fn config(account: AccountId, name: &str) -> ConnectConfigRow {
    ConnectConfigRow {
        account_id: account,
        connect_id: 0,
        name: name.to_owned(),
        enabled: true,
        users: UserFilter {
            all: false,
            except: true,
            users: vec![UserId::new(), UserId::new()],
        },
        settings: json!({ "url": "https://hooks.example/", "events": ["envelope-sent"] }),
        created_at: at(0),
        updated_at: at(0),
    }
}

async fn put_config(store: &Arc<dyn Store>, c: &ConnectConfigRow, max: u32) -> Option<u32> {
    let mut tx = store.begin().await.unwrap();
    let id = tx.insert_connect_config(c, max).await.unwrap();
    tx.commit().await.unwrap();
    id
}

pub(super) async fn connect_config_roundtrip_and_scope(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (a, b) = (account("A"), account("B"));
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    let first = config(a.id, "First");
    assert_eq!(put_config(&store, &first, 20).await, Some(1));
    assert_eq!(
        put_config(&store, &config(a.id, "Second"), 20).await,
        Some(2)
    );
    // Each account counts for itself.
    assert_eq!(
        put_config(&store, &config(b.id, "Other"), 20).await,
        Some(1)
    );
    assert_eq!(
        put_config(&store, &config(AccountId::new(), "None"), 20).await,
        None
    );

    let mut tx = store.begin().await.unwrap();
    let stored = ConnectConfigRow {
        connect_id: 1,
        ..first
    };
    assert_eq!(
        tx.get_connect_config(a.id, 1).await.unwrap(),
        Some(stored.clone())
    );
    let names = |rows: Vec<ConnectConfigRow>| rows.into_iter().map(|c| c.name).collect::<Vec<_>>();
    assert_eq!(
        names(tx.connect_configs(a.id).await.unwrap()),
        ["First", "Second"]
    );
    assert_eq!(tx.get_connect_config(b.id, 2).await.unwrap(), None);

    let changed = ConnectConfigRow {
        name: "Changed".to_owned(),
        enabled: false,
        users: UserFilter {
            all: true,
            except: false,
            users: vec![],
        },
        settings: json!({ "url": "https://other.example/" }),
        updated_at: at(60),
        ..stored
    };
    assert!(tx.update_connect_config(&changed).await.unwrap());
    assert_eq!(
        tx.get_connect_config(a.id, 1).await.unwrap(),
        Some(changed.clone())
    );
    let foreign = ConnectConfigRow {
        account_id: b.id,
        connect_id: 2,
        ..changed
    };
    assert!(!tx.update_connect_config(&foreign).await.unwrap());
    assert!(!tx.delete_connect_config(b.id, 2).await.unwrap());
    assert!(tx.delete_connect_config(a.id, 2).await.unwrap());
    assert!(!tx.delete_connect_config(a.id, 2).await.unwrap());
    assert_eq!(names(tx.connect_configs(a.id).await.unwrap()), ["Changed"]);
    assert_eq!(names(tx.connect_configs(b.id).await.unwrap()), ["Other"]);
}

/// Also not by an update of the account.
pub(super) async fn connect_id_never_reused(store: Arc<dyn Store>) {
    migrated(&store).await;
    let a = account("A");
    put_account(&store, &a).await;
    assert_eq!(put_config(&store, &config(a.id, "x"), 20).await, Some(1));
    let mut tx = store.begin().await.unwrap();
    assert!(tx.delete_connect_config(a.id, 1).await.unwrap());
    tx.upsert_account(&a).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(put_config(&store, &config(a.id, "y"), 20).await, Some(2));
}

/// Two at once on an account with room for one.
pub(super) async fn connect_limits_hold_concurrently(store: Arc<dyn Store>) {
    migrated(&store).await;
    let a = account("A");
    put_account(&store, &a).await;
    put_config(&store, &config(a.id, "x"), 2).await.unwrap();
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.insert_hmac_key(&hmac_key(a.id, "one."), 2)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();

    let gate = overlap_gate(&store);
    let add = |store: Arc<dyn Store>, gate: Option<Arc<Barrier>>| async move {
        let mut tx = store.begin().await.unwrap();
        if let Some(gate) = gate {
            gate.wait().await;
        }
        let key = tx
            .insert_hmac_key(&hmac_key(a.id, "more"), 2)
            .await
            .unwrap();
        let config = tx
            .insert_connect_config(&config(a.id, "y"), 2)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        (key, config.is_some())
    };
    let (x, y) = tokio::join!(
        tokio::spawn(add(store.clone(), gate.clone())),
        tokio::spawn(add(store.clone(), gate))
    );
    let (x, y) = (x.unwrap(), y.unwrap());
    assert!(x.0 != y.0 && x.1 != y.1, "{x:?} {y:?}");
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.hmac_keys(a.id).await.unwrap().len(), 2);
    assert_eq!(tx.connect_configs(a.id).await.unwrap().len(), 2);
}

fn hmac_key(account: AccountId, prefix: &str) -> HmacKeyRow {
    HmacKeyRow {
        id: Uuid::new_v4(),
        account_id: account,
        secret: sealed(7),
        prefix: prefix.to_owned(),
        // One time for all: the order must not rest on it.
        created_at: at(0),
    }
}

pub(super) async fn hmac_keys_go_by_index(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (a, b) = (account("A"), account("B"));
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    let keys = ["1st.", "2nd.", "3rd."].map(|p| hmac_key(a.id, p));
    let mut tx = store.begin().await.unwrap();
    for key in &keys {
        assert!(tx.insert_hmac_key(key, 3).await.unwrap());
    }
    assert!(
        !tx.insert_hmac_key(&hmac_key(a.id, "4th."), 3)
            .await
            .unwrap()
    );
    assert!(
        !tx.insert_hmac_key(&hmac_key(AccountId::new(), "none"), 3)
            .await
            .unwrap()
    );
    assert_eq!(tx.hmac_keys(a.id).await.unwrap(), keys);
    assert_eq!(tx.hmac_keys(b.id).await.unwrap(), []);

    assert!(!tx.delete_hmac_key(b.id, 1).await.unwrap());
    for index in [0, 4] {
        assert!(!tx.delete_hmac_key(a.id, index).await.unwrap(), "{index}");
    }
    // The first goes, and the second is the first from then on.
    assert!(tx.delete_hmac_key(a.id, 1).await.unwrap());
    assert_eq!(tx.hmac_keys(a.id).await.unwrap(), keys[1..]);
    let new = hmac_key(a.id, "new.");
    assert!(tx.insert_hmac_key(&new, 3).await.unwrap());
    assert!(tx.delete_hmac_key(a.id, 1).await.unwrap());
    assert_eq!(tx.hmac_keys(a.id).await.unwrap(), [keys[2].clone(), new]);
}

pub(super) async fn notification_and_snapshot_scoped(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (t, u) = (team(&store, "A").await, team(&store, "B").await);
    let e = envelope(&t, now());
    put_envelope(&store, &e).await;
    let (a, b) = (t.account.id, u.account.id);
    let settings = json!({ "url": "https://hooks.example/" });
    let mut tx = store.begin().await.unwrap();
    assert!(
        !tx.insert_event_notification(b, e.id, &settings)
            .await
            .unwrap()
    );
    assert_eq!(tx.get_event_notification(a, e.id).await.unwrap(), None);
    assert!(
        tx.insert_event_notification(a, e.id, &settings)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.get_event_notification(a, e.id).await.unwrap(),
        Some(settings)
    );
    assert_eq!(tx.get_event_notification(b, e.id).await.unwrap(), None);

    let summary = json!({ "status": "sent", "recipients": { "signers": [] } });
    assert_eq!(
        tx.insert_connect_snapshot(b, e.id, &summary).await.unwrap(),
        None
    );
    let id = tx
        .insert_connect_snapshot(a, e.id, &summary)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tx.get_connect_snapshot(a, id).await.unwrap(), Some(summary));
    assert_eq!(tx.get_connect_snapshot(b, id).await.unwrap(), None);
}

// ---------------------------------------------------------------- streams

/// A sent envelope's stream to one receiver.
#[derive(Clone)]
struct Stream {
    store: Arc<dyn Store>,
    account: AccountId,
    envelope: EnvelopeId,
    target: ConnectTarget,
}

impl Stream {
    async fn new(store: &Arc<dyn Store>, target: ConnectTarget) -> Stream {
        let t = team(store, "A").await;
        let e = envelope(&t, now());
        put_envelope(store, &e).await;
        Stream {
            store: store.clone(),
            account: t.account.id,
            envelope: e.id,
            target,
        }
    }

    fn delivery(&self) -> NewDelivery {
        NewDelivery {
            account_id: self.account,
            envelope_id: self.envelope,
            target: self.target,
            event: ConnectEvent::RecipientSent,
            recipient_id: Some(3),
            occurred_at: at(0) + ms(250),
            snapshot_id: None,
        }
    }

    async fn append(&self) -> Uuid {
        let mut tx = self.store.begin().await.unwrap();
        let (id, _) = tx.append_delivery(&self.delivery()).await.unwrap().unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn finish(&self, id: Uuid) -> bool {
        let mut tx = self.store.begin().await.unwrap();
        let done = tx
            .finish_delivery(
                self.account,
                id,
                DeliveryStatus::Delivered,
                Some(200),
                None,
                now(),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        done
    }

    async fn get(&self, id: Uuid) -> DeliveryRow {
        let mut tx = self.store.begin().await.unwrap();
        tx.get_delivery(self.account, id).await.unwrap().unwrap()
    }

    /// Whether the delivery's job is queued or running.
    async fn has_live_job(&self, id: Uuid) -> bool {
        match self.get(id).await.job_id {
            Some(job) => matches!(
                get(&self.store, job).await.status,
                JobStatus::Queued | JobStatus::Running
            ),
            None => false,
        }
    }
}

/// The deliveries the jobs waiting now would send. Leaves them running.
async fn claimed(store: &Arc<dyn Store>, lease: Duration) -> Vec<(Uuid, Job)> {
    store
        .claim_jobs("w", &[CONNECT_DELIVER_KIND], 100, lease)
        .await
        .unwrap()
        .into_iter()
        .map(|job| {
            (
                job.payload["deliveryId"].as_str().unwrap().parse().unwrap(),
                job,
            )
        })
        .collect()
}

pub(super) async fn deliveries_go_out_one_by_one(store: Arc<dyn Store>) {
    migrated(&store).await;
    let s = Stream::new(&store, ConnectTarget::Config(4)).await;
    let other = Stream {
        target: ConnectTarget::Envelope,
        ..s.clone()
    };
    let ids = [s.append().await, s.append().await, s.append().await];
    let apart = other.append().await;

    let first = s.get(ids[0]).await;
    assert_eq!(
        first,
        DeliveryRow {
            id: ids[0],
            account_id: s.account,
            envelope_id: s.envelope,
            target: ConnectTarget::Config(4),
            seq: 1,
            event: ConnectEvent::RecipientSent,
            recipient_id: Some(3),
            occurred_at: at(0) + ms(250),
            snapshot_id: None,
            status: DeliveryStatus::Pending,
            attempts: 0,
            last_status: None,
            last_error: None,
            job_id: first.job_id,
            finished_at: None,
        }
    );
    // The head of each stream has a job, and nothing else has.
    let minute = Duration::from_secs(60);
    let jobs = claimed(&store, minute).await;
    let heads: HashSet<Uuid> = jobs.iter().map(|(id, _)| *id).collect();
    assert_eq!(heads, HashSet::from([ids[0], apart]));
    assert_eq!(jobs[0].1.payload["accountId"], json!(s.account.to_string()));

    for (n, id) in ids.iter().enumerate() {
        assert_eq!(s.get(*id).await.seq, n as u64 + 1);
        assert!(s.finish(*id).await);
        let next: Vec<Uuid> = claimed(&store, minute)
            .await
            .iter()
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(
            next,
            ids.get(n + 1).copied().into_iter().collect::<Vec<_>>()
        );
    }
    // A stream that ran dry starts again.
    let again = s.append().await;
    assert_eq!(s.get(again).await.seq, 4);
    assert_eq!(claimed(&store, minute).await[0].0, again);
}

/// The first configuration of each account has the same ID, but not the same
/// lane, or one account's dead receiver would hold up the others.
pub(super) async fn accounts_have_lanes_of_their_own(store: Arc<dyn Store>) {
    migrated(&store).await;
    for _ in 0..2 {
        let stream = Stream::new(&store, ConnectTarget::Config(1)).await;
        stream.append().await;
    }
    let kinds = [CONNECT_DELIVER_KIND];
    let claimed = store.claim_jobs_shared("w", &kinds, 10, 1, LEASE).await;
    assert_eq!(claimed.unwrap().len(), 2);
}

pub(super) async fn delivery_attempts_and_end(store: Arc<dyn Store>) {
    migrated(&store).await;
    let s = Stream::new(&store, ConnectTarget::Config(1)).await;
    let (id, next) = (s.append().await, s.append().await);
    let stranger = AccountId::new();
    let mut tx = store.begin().await.unwrap();
    let failed = DeliveryStatus::Failed;
    let mut foreign = s.delivery();
    foreign.account_id = stranger;
    assert_eq!(tx.append_delivery(&foreign).await.unwrap(), None);
    assert_eq!(tx.get_delivery(stranger, id).await.unwrap(), None);
    assert_eq!(tx.start_attempt(stranger, id).await.unwrap(), None);
    assert!(!tx.record_failure(stranger, id, None, "x").await.unwrap());
    assert!(
        !tx.finish_delivery(stranger, id, failed, None, None, now())
            .await
            .unwrap()
    );

    assert_eq!(tx.start_attempt(s.account, id).await.unwrap(), Some(1));
    assert!(
        tx.record_failure(s.account, id, Some(500), "answered 500")
            .await
            .unwrap()
    );
    assert_eq!(tx.start_attempt(s.account, id).await.unwrap(), Some(2));
    let d = tx.get_delivery(s.account, id).await.unwrap().unwrap();
    assert_eq!(
        (d.status, d.attempts, d.last_status),
        (DeliveryStatus::Pending, 2, Some(500))
    );
    assert_eq!(d.last_error.as_deref(), Some("answered 500"));

    let pending = tx.finish_delivery(s.account, id, DeliveryStatus::Pending, None, None, now());
    assert!(pending.await.is_err());
    let end = at(100);
    assert!(
        tx.finish_delivery(s.account, id, failed, None, Some("timed out"), end)
            .await
            .unwrap()
    );
    let d = tx.get_delivery(s.account, id).await.unwrap().unwrap();
    assert_eq!(
        (d.status, d.last_status, d.finished_at),
        (failed, None, Some(end))
    );
    assert_eq!(d.last_error.as_deref(), Some("timed out"));
    let job = tx
        .get_delivery(s.account, next)
        .await
        .unwrap()
        .unwrap()
        .job_id;
    assert!(job.is_some());

    // All of it again changes nothing, and starts no second job.
    assert_eq!(tx.start_attempt(s.account, id).await.unwrap(), None);
    assert!(!tx.record_failure(s.account, id, None, "x").await.unwrap());
    let twice = tx.finish_delivery(s.account, id, DeliveryStatus::Delivered, None, None, now());
    assert!(!twice.await.unwrap());
    assert_eq!(tx.get_delivery(s.account, id).await.unwrap(), Some(d));
    assert_eq!(
        tx.get_delivery(s.account, next)
            .await
            .unwrap()
            .unwrap()
            .job_id,
        job
    );
}

/// An event is added while the one before it is being finished, over and
/// over: whichever commits first, the new one must get a job.
pub(super) async fn delivery_chain_never_strands(store: Arc<dyn Store>) {
    migrated(&store).await;
    let s = Stream::new(&store, ConnectTarget::Config(1)).await;
    let mut head = s.append().await;
    for round in 0..200 {
        let gate = overlap_gate(&store);
        let (finisher, appender) = (s.clone(), s.clone());
        let (gate_f, gate_a) = (gate.clone(), gate);
        let finished = tokio::spawn(async move {
            let mut tx = finisher.store.begin().await.unwrap();
            if let Some(gate) = gate_f {
                gate.wait().await;
            }
            let ok = DeliveryStatus::Delivered;
            let done = tx.finish_delivery(finisher.account, head, ok, Some(200), None, now());
            assert!(done.await.unwrap());
            tx.commit().await.unwrap();
        });
        let added = tokio::spawn(async move {
            let mut tx = appender.store.begin().await.unwrap();
            if let Some(gate) = gate_a {
                gate.wait().await;
            }
            let (id, _) = tx
                .append_delivery(&appender.delivery())
                .await
                .unwrap()
                .unwrap();
            tx.commit().await.unwrap();
            id
        });
        let (finished, added) = tokio::join!(finished, added);
        finished.unwrap();
        head = added.unwrap();
        assert!(
            s.has_live_job(head).await,
            "round {round}: the event has no job"
        );
    }
}

/// Every run of the head's job dies until the store gives the job up.
pub(super) async fn repair_restarts_a_stream(store: Arc<dyn Store>) {
    migrated(&store).await;
    let s = Stream::new(&store, ConnectTarget::Config(1)).await;
    let (id, next) = (s.append().await, s.append().await);
    let repair = |max| {
        let store = store.clone();
        async move {
            let mut tx = store.begin().await.unwrap();
            let n = tx.repair_streams(max).await.unwrap();
            tx.commit().await.unwrap();
            n
        }
    };
    assert_eq!(repair(10).await, 0, "a queued job is left alone");
    let (_, job) = claimed(&store, Duration::from_secs(60)).await.remove(0);
    assert_eq!(repair(10).await, 0, "so is a running one");
    store
        .fail_job(job.id, &lease(job), "gone", true)
        .await
        .unwrap();
    assert!(!s.has_live_job(id).await);

    assert_eq!(repair(0).await, 0);
    assert_eq!(repair(10).await, 1);
    assert!(s.has_live_job(id).await);
    assert!(!s.has_live_job(next).await, "only the head gets one");
    assert_eq!(repair(10).await, 0);

    // A new event does the same for its own stream.
    let (_, job) = claimed(&store, Duration::from_secs(60)).await.remove(0);
    store
        .fail_job(job.id, &lease(job), "gone", true)
        .await
        .unwrap();
    s.append().await;
    assert!(s.has_live_job(id).await);
}

pub(super) async fn rolled_back_delivery_leaves_nothing(store: Arc<dyn Store>) {
    migrated(&store).await;
    let s = Stream::new(&store, ConnectTarget::Config(1)).await;
    let mut tx = store.begin().await.unwrap();
    tx.append_delivery(&s.delivery()).await.unwrap().unwrap();
    tx.rollback().await.unwrap();
    assert!(claimed(&store, Duration::from_secs(60)).await.is_empty());
    let id = s.append().await;
    assert_eq!(s.get(id).await.seq, 1);
}

pub(super) async fn finished_deliveries_deleted(store: Arc<dyn Store>) {
    migrated(&store).await;
    let s = Stream::new(&store, ConnectTarget::Config(1)).await;
    let t = at(0);
    let mut tx = store.begin().await.unwrap();
    let summary = json!({});
    let old = tx
        .insert_connect_snapshot(s.account, s.envelope, &summary)
        .await
        .unwrap();
    let shared = tx
        .insert_connect_snapshot(s.account, s.envelope, &summary)
        .await
        .unwrap();
    let mut ids = Vec::new();
    for (snapshot_id, finished) in [
        (old, Some(t)),
        (shared, Some(t)),
        (shared, Some(plus(t, 1))),
        (None, None),
    ] {
        let d = NewDelivery {
            snapshot_id,
            ..s.delivery()
        };
        let (id, _) = tx.append_delivery(&d).await.unwrap().unwrap();
        if let Some(end) = finished {
            let ok = DeliveryStatus::Delivered;
            assert!(
                tx.finish_delivery(s.account, id, ok, Some(200), None, end)
                    .await
                    .unwrap()
            );
        }
        ids.push(id);
    }
    assert_eq!(tx.delete_finished_deliveries(plus(t, 1)).await.unwrap(), 2);
    let mut left = Vec::new();
    for id in &ids {
        left.push(tx.get_delivery(s.account, *id).await.unwrap().is_some());
    }
    assert_eq!(left, [false, false, true, true]);
    assert_eq!(
        tx.get_connect_snapshot(s.account, old.unwrap())
            .await
            .unwrap(),
        None
    );
    assert!(
        tx.get_connect_snapshot(s.account, shared.unwrap())
            .await
            .unwrap()
            .is_some()
    );
    // Places are not given out again.
    let (_, seq) = tx.append_delivery(&s.delivery()).await.unwrap().unwrap();
    assert_eq!(seq, 5);
}

// -------------------------------------------------------- converted documents

pub(super) async fn converted_document_keeps_its_source(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    let pdf = DocumentRow {
        file_extension: "pdf".to_owned(),
        ..document(e, 1, 1, &c.spare)
    };
    let mut tx = store.begin().await.unwrap();
    assert!(
        !tx.store_converted_document(a, &c.team.other(), e, &pdf)
            .await
            .unwrap()
    );
    assert!(
        !tx.store_converted_document(AccountId::new(), &v, e, &pdf)
            .await
            .unwrap()
    );
    assert!(tx.store_converted_document(a, &v, e, &pdf).await.unwrap());
    let converted = DocumentRow {
        source: Some(SourceDocument {
            blob_id: c.blob.id,
            file_extension: c.document.file_extension.clone(),
        }),
        ..pdf.clone()
    };
    assert_eq!(
        tx.documents(a, &v, e).await.unwrap(),
        std::slice::from_ref(&converted)
    );
    let both = [(a, c.blob.id), (a, c.spare.id)];
    assert_eq!(tx.blob_ids_present(&both).await.unwrap().len(), 2);
    // Not twice: the second would take the PDF for the original.
    let again = blob_meta(&c.team.account);
    tx.insert_blob_meta(&again).await.unwrap();
    assert!(
        !tx.store_converted_document(a, &v, e, &document(e, 1, 1, &again))
            .await
            .unwrap()
    );

    // An envelope sent as it is created stores both at once.
    let (pdf, original) = (blob_meta(&c.team.account), blob_meta(&c.team.account));
    tx.insert_blob_meta(&pdf).await.unwrap();
    let with_source = |blob: &BlobMeta| DocumentRow {
        source: Some(SourceDocument {
            blob_id: blob.id,
            file_extension: "docx".to_owned(),
        }),
        ..document(e, 2, 2, &pdf)
    };
    assert!(
        !tx.insert_document(a, &v, e, &with_source(&original))
            .await
            .unwrap(),
        "the source has no blob row"
    );
    tx.insert_blob_meta(&original).await.unwrap();
    let new = with_source(&original);
    assert!(tx.insert_document(a, &v, e, &new).await.unwrap());
    assert_eq!(tx.documents(a, &v, e).await.unwrap(), [converted, new]);
}

/// The clean-up takes the ended Connect jobs along, and no other.
pub(super) async fn ended_connect_jobs_deleted(store: Arc<dyn Store>) {
    migrated(&store).await;
    let old = now() - time::Duration::days(2);
    let mut tx = store.begin().await.unwrap();
    let mut ids = Vec::new();
    for kind in ["connect.repair", "connect.repair", "other"] {
        let job = NewJob {
            kind: kind.to_owned(),
            run_at: Some(old),
            ..NewJob::default()
        };
        ids.push(tx.enqueue_job(job).await.unwrap());
    }
    tx.commit().await.unwrap();
    let minute = Duration::from_secs(60);
    for kinds in [["connect.repair"], ["other"]] {
        let job = store
            .claim_jobs("w", &kinds, 1, minute)
            .await
            .unwrap()
            .remove(0);
        let token = lease(job.clone());
        store.complete_job(job.id, &token).await.unwrap();
    }
    let mut tx = store.begin().await.unwrap();
    tx.delete_finished_deliveries(old).await.unwrap();
    tx.commit().await.unwrap();
    for id in &ids {
        assert!(
            store.get_job(*id).await.unwrap().is_some(),
            "not old enough"
        );
    }
    let mut tx = store.begin().await.unwrap();
    tx.delete_finished_deliveries(now()).await.unwrap();
    tx.commit().await.unwrap();
    let mut left = Vec::new();
    for id in ids {
        if let Some(job) = store.get_job(id).await.unwrap() {
            left.push((job.kind, job.status));
        }
    }
    left.sort_by(|a, b| a.0.cmp(&b.0));
    let expected = [
        ("connect.repair".to_owned(), JobStatus::Queued),
        ("other".to_owned(), JobStatus::Done),
    ];
    assert_eq!(left, expected);
}

/// Two updates at once, each of one field, as `PUT /connect` makes them: both
/// must be there afterwards.
pub(super) async fn concurrent_config_updates_keep_both(store: Arc<dyn Store>) {
    migrated(&store).await;
    let a = account("A");
    let mut tx = store.begin().await.unwrap();
    tx.upsert_account(&a).await.unwrap();
    tx.commit().await.unwrap();
    let mut row = config(a.id, "0");
    row.enabled = true;
    let id = put_config(&store, &row, 2).await.unwrap();
    let change = |change: Box<dyn Fn(&mut ConnectConfigRow) + Send>| {
        let store = store.clone();
        async move {
            let mut tx = store.begin().await.unwrap();
            let mut row = tx.lock_connect_config(a.id, id).await.unwrap().unwrap();
            change(&mut row);
            assert!(tx.update_connect_config(&row).await.unwrap());
            tx.commit().await.unwrap();
        }
    };
    for round in 1..=50 {
        let enabled = round % 2 == 0;
        let name = round.to_string();
        let expected = (enabled, name.clone());
        let switch = tokio::spawn(change(Box::new(move |c| c.enabled = enabled)));
        let rename = tokio::spawn(change(Box::new(move |c| c.name = name.clone())));
        switch.await.unwrap();
        rename.await.unwrap();
        let mut tx = store.begin().await.unwrap();
        let now = tx.get_connect_config(a.id, id).await.unwrap().unwrap();
        assert_eq!((now.enabled, now.name), expected);
    }
    let mut tx = store.begin().await.unwrap();
    let other = tx.lock_connect_config(AccountId::new(), id).await;
    assert_eq!(other.unwrap(), None);
}
