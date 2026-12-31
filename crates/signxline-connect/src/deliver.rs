//! The delivery job (spec §7.5, §7.6): sends one message, the head of its
//! stream, and hands the stream on.
//!
//! **Attempts.** One is counted, and committed, before the request, so that a
//! message whose attempts end in a crash still runs out of them. The receiver
//! can therefore get a message again after a crash between its answer and the
//! commit: at least once, never silently not at all.
//!
//! **Errors.** While its delivery is pending the job always asks to be run
//! again. It ends for good only with its delivery.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Mutex, PoisonError};

use serde::Deserialize;
use serde_json::Value;
use signxline_core::{AccountId, JobId, KeyRing, SecretPurpose, UserId};
use signxline_store::{
    Account, BlobMeta, Blobs, CONNECT_DELIVER_MAX_ATTEMPTS, ConnectTarget, DeliveryRow,
    DeliveryStatus, Store, StoreError, Tx, Viewer,
};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::client::{Attempt, Client, NOT_ALLOWED};
use crate::config::ConnectConfig;
use crate::payload::{Message, documents_fit};
use crate::settings::Settings;

/// The attempts of a delivery whose receiver wants failures tried again: on
/// the store's backoff the last is about 23.4 hours after the first (D-0176).
pub const MAX_ATTEMPTS: u32 = 33;

/// Once an event is this old, its next failure is its last (D-0176). Events
/// wait for the one before them, so without an end to it a receiver that is
/// gone would get a day of attempts for each event of an envelope in turn.
pub const MAX_AGE: Duration = Duration::days(3);

/// The most receivers remembered as warned about.
const MAX_WARNED: usize = 10_000;

#[derive(Debug, PartialEq, Eq)]
pub enum DeliverError {
    /// The delivery is still pending: run the job again.
    Retry(String),
    /// The job names no delivery at all.
    BadPayload,
    /// Another run has the job by now, and will see to the delivery.
    LeaseLost,
}

impl From<StoreError> for DeliverError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::LeaseLost => DeliverError::LeaseLost,
            e => DeliverError::Retry(format!("store: {e}")),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Payload {
    account_id: AccountId,
    delivery_id: Uuid,
}

/// The job that has the delivery to send, and the token of its lease. A run
/// that lost the lease writes nothing: another one may be sending the same
/// message, and the next event must wait for that.
#[derive(Clone, Copy)]
pub struct Lease<'a> {
    pub job: JobId,
    pub token: &'a str,
}

/// Sends deliveries. One serves the whole process.
pub struct Deliverer {
    client: Client,
    /// For reading the documents; the client has the same for the request.
    timeout: std::time::Duration,
    max_payload_bytes: u64,
    /// Receivers that asked for signatures while the account had no key.
    warned: Mutex<HashSet<(AccountId, ConnectTarget)>>,
}

/// What a message is made of, read in one transaction.
struct Parts {
    scope: crate::payload::DeliveryScope,
    account: Account,
    snapshot: Option<Value>,
    /// The account's HMAC secrets, when signatures are asked for.
    secrets: Vec<Vec<u8>>,
    /// The documents to read; none if they cannot fit or nobody asked.
    documents: Option<Vec<(u32, BlobMeta)>>,
}

enum Begun {
    /// Sent or given up already, or purged with its envelope.
    Nothing,
    Suspended(DeliveryRow),
    /// Its receiver is gone, turned off or not the one it was for.
    Drop(DeliveryRow),
    /// It has no attempts left: the last ended without a result.
    Spent(DeliveryRow),
    /// An attempt was counted, of at most this many: what the message is made
    /// of, or why that can't be read, which fails the attempt.
    Attempt(DeliveryRow, u32, Result<Box<(Settings, Parts)>, String>),
    /// The store can't read it, and it is too old to go on trying.
    Unreadable(DeliveryRow, StoreError),
}

/// Why a message could not be put together.
enum Unmade {
    Store(StoreError),
    /// A failed attempt like any other: it may be mended by the next.
    Failed(String),
}

impl From<StoreError> for Unmade {
    fn from(e: StoreError) -> Self {
        Unmade::Store(e)
    }
}

impl From<String> for Unmade {
    fn from(error: String) -> Self {
        Unmade::Failed(error)
    }
}

fn unreadable(what: &str) -> String {
    format!("{what} cannot be read")
}

impl Deliverer {
    pub fn new(client: Client, config: &ConnectConfig) -> Deliverer {
        Deliverer {
            client,
            timeout: std::time::Duration::from_secs(config.timeout_secs),
            max_payload_bytes: config.max_payload_bytes,
            warned: Mutex::new(HashSet::new()),
        }
    }

    /// Runs a `connect.deliver` job. Returns how its delivery ended, or
    /// `None` when there was nothing to do.
    pub async fn deliver(
        &self,
        store: &dyn Store,
        blobs: &Blobs,
        keys: &KeyRing,
        payload: &Value,
        lease: Lease<'_>,
    ) -> Result<Option<DeliveryStatus>, DeliverError> {
        let payload = Payload::deserialize(payload).map_err(|_| DeliverError::BadPayload)?;
        let (delivery, max_attempts, read) = match self.begin(store, keys, &payload, lease).await? {
            Begun::Nothing => return Ok(None),
            Begun::Suspended(delivery) => {
                return self
                    .give_up(store, lease, &delivery, None, "account suspended")
                    .await;
            }
            Begun::Drop(delivery) => {
                let dropped = DeliveryStatus::Dropped;
                let ended = end(store, lease, &delivery, dropped, None, None).await?;
                if ended.is_some() {
                    tracing::info!(
                        account = %delivery.account_id,
                        envelope = %delivery.envelope_id,
                        target = ?delivery.target,
                        delivery = %delivery.id,
                        event = delivery.event.as_str(),
                        "dropped a Connect message: since its event the receiver was deleted or \
                         turned off, or its users changed"
                    );
                }
                return Ok(ended);
            }
            Begun::Spent(delivery) => {
                // What an earlier attempt noted says more, if one did.
                let unknown = "the outcome of the last attempt is unknown";
                let error = delivery.last_error.as_deref().unwrap_or(unknown);
                let status = delivery.last_status;
                return self.give_up(store, lease, &delivery, status, error).await;
            }
            Begun::Unreadable(delivery, e) => {
                let error = format!("store: {e}");
                return self.give_up(store, lease, &delivery, None, &error).await;
            }
            Begun::Attempt(delivery, max_attempts, read) => (delivery, max_attempts, read),
        };
        let attempt = match read {
            Ok(read) => {
                let (settings, parts) = *read;
                match self.body(blobs, &delivery, &settings, &parts).await {
                    // Reading documents can take long enough for a suspension.
                    Ok(_)
                        if parts.documents.is_some()
                            && is_suspended(&mut *store.begin().await?, delivery.account_id)
                                .await? =>
                    {
                        let error = "account suspended";
                        return self.give_up(store, lease, &delivery, None, error).await;
                    }
                    Ok(body) => Ok(self.client.post(&settings.url, body, &parts.secrets).await),
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error),
        };
        let attempt = attempt.unwrap_or_else(|error| Attempt::Failed {
            status: None,
            error,
        });
        match attempt {
            Attempt::Delivered(status) => {
                end(
                    store,
                    lease,
                    &delivery,
                    DeliveryStatus::Delivered,
                    Some(status),
                    None,
                )
                .await
            }
            Attempt::Refused => {
                self.give_up(store, lease, &delivery, None, NOT_ALLOWED)
                    .await
            }
            Attempt::Failed { status, error }
                if delivery.attempts >= max_attempts || is_old(&delivery) =>
            {
                self.give_up(store, lease, &delivery, status, &error).await
            }
            Attempt::Failed { status, error } => {
                let mut tx = begin_held(store, lease).await?;
                tx.record_failure(delivery.account_id, delivery.id, status, &error)
                    .await?;
                tx.commit().await?;
                Err(DeliverError::Retry(error))
            }
        }
    }

    /// Reads what to do, and counts the attempt if there is to be one. Both in
    /// one transaction: if the store fails, no attempt was made and none is
    /// counted, which is what a receiver that gets only one depends on.
    async fn begin(
        &self,
        store: &dyn Store,
        keys: &KeyRing,
        payload: &Payload,
        lease: Lease<'_>,
    ) -> Result<Begun, StoreError> {
        let account_id = payload.account_id;
        let mut tx = begin_held(store, lease).await?;
        let Some(mut delivery) = tx.get_delivery(account_id, payload.delivery_id).await? else {
            return Ok(Begun::Nothing);
        };
        if delivery.status != DeliveryStatus::Pending {
            return Ok(Begun::Nothing);
        }
        let settings = match stored_settings(&mut *tx, &delivery).await {
            Ok(Some(settings)) => Settings::deserialize(&settings).ok(),
            Ok(None) => return Ok(Begun::Drop(delivery)),
            // Not for ever, or a row that can't be read would block its stream.
            Err(e) if is_old(&delivery) => return Ok(Begun::Unreadable(delivery, e)),
            Err(e) => return Err(e),
        };
        let max_attempts = max_attempts(settings.as_ref());
        if delivery.attempts >= max_attempts {
            return Ok(Begun::Spent(delivery));
        }
        let Some(attempts) = tx.start_attempt(account_id, delivery.id).await? else {
            return Ok(Begun::Nothing);
        };
        let read = match settings {
            Some(settings) => {
                let parts = self.parts(&mut *tx, keys, &delivery, &settings).await;
                parts.map(|parts| Box::new((settings, parts)))
            }
            None => Err(Unmade::Failed(unreadable("the stored settings"))),
        };
        let read = match read {
            Ok(read) => Ok(read),
            Err(Unmade::Failed(error)) => Err(error),
            Err(Unmade::Store(e)) if is_old(&delivery) => {
                return Ok(Begun::Unreadable(delivery, e));
            }
            Err(Unmade::Store(e)) => return Err(e),
        };
        if is_suspended(&mut *tx, account_id).await? {
            return Ok(Begun::Suspended(delivery));
        }
        tx.commit().await?;
        delivery.attempts = attempts;
        Ok(Begun::Attempt(delivery, max_attempts, read))
    }

    async fn parts(
        &self,
        tx: &mut (dyn Tx + '_),
        keys: &KeyRing,
        delivery: &DeliveryRow,
        settings: &Settings,
    ) -> Result<Parts, Unmade> {
        let (account_id, envelope_id) = (delivery.account_id, delivery.envelope_id);
        // The worker acts for no user: it sees the account's envelopes as an
        // admin does.
        let viewer = Viewer::new(UserId::new(), true);
        let account = tx.get_account(account_id).await?;
        let account = account.ok_or_else(|| unreadable("the account"))?;
        let policy = tx.workflow(account_id, envelope_id).await?;
        let scope = crate::payload::delivery_scope(delivery.restricted, policy.as_ref());
        let snapshot = match delivery.snapshot_id {
            _ if scope == crate::payload::DeliveryScope::Metadata => None,
            Some(id) => tx.get_connect_snapshot(account_id, id).await?,
            None => None,
        };
        let mut secrets = Vec::new();
        if settings.include_hmac {
            for key in tx.hmac_keys(account_id).await? {
                let purpose = SecretPurpose::ConnectHmac;
                let secret = keys
                    .open_secret(purpose, &key.id.to_string(), &key.secret)
                    .map_err(|_| unreadable("an HMAC key"))?;
                secrets.push(secret);
            }
            if secrets.is_empty() {
                // Never unsigned (D-0173): it waits like any failed attempt, so
                // a key that is added in time still gets it delivered.
                self.warn_no_key(delivery);
                return Err("the account has no HMAC key to sign with".to_owned().into());
            }
        }
        let mut documents = None;
        if let Some(snapshot) = &snapshot {
            // The snapshot belongs to the event. The live envelope may have
            // completed between this attempt and the previous one.
            let completed = snapshot["status"] == "completed";
            let certificate = completed && settings.include_certificate;
            if settings.wants_documents() || certificate {
                let sealed = if completed {
                    tx.sealed_files(envelope_id).await?
                } else {
                    vec![]
                };
                let mut files = vec![];
                if settings.wants_documents() {
                    for row in tx
                        .documents(
                            account_id,
                            &viewer,
                            envelope_id,
                            signxline_store::EnvelopeKind::Envelope,
                        )
                        .await?
                    {
                        let (blob, size) = attachment(
                            snapshot,
                            &sealed,
                            row.document_id,
                            (row.blob_id, row.size),
                        )?;
                        files.push((row.document_id, blob, size));
                    }
                }
                // Before Plan 1.6 an envelope could complete without sealed files.
                if certificate && !sealed.is_empty() {
                    let cert = sealed
                        .iter()
                        .find(|f| f.kind == signxline_store::SealedKind::Certificate)
                        .ok_or_else(|| unreadable("the certificate"))?;
                    // Caller document IDs are positive. Zero is internal only.
                    files.push((0, cert.blob, cert.size));
                }
                if documents_fit(files.iter().map(|f| f.2), self.max_payload_bytes) {
                    let mut metas = Vec::with_capacity(files.len());
                    for (id, blob, _) in files {
                        let meta = tx
                            .get_blob_meta(account_id, blob)
                            .await?
                            .ok_or_else(|| unreadable("a document"))?;
                        metas.push((id, meta));
                    }
                    documents = Some(metas);
                }
            }
        }
        Ok(Parts {
            scope,
            account,
            snapshot,
            secrets,
            documents,
        })
    }

    async fn body(
        &self,
        blobs: &Blobs,
        delivery: &DeliveryRow,
        settings: &Settings,
        parts: &Parts,
    ) -> Result<Vec<u8>, String> {
        let mut documents = None;
        if let Some(metas) = &parts.documents {
            let read = async {
                let mut read = BTreeMap::new();
                for (id, meta) in metas {
                    let bytes = blobs.get(&parts.account, meta).await;
                    read.insert(*id, bytes.map_err(|_| unreadable("a document"))?);
                }
                Ok::<_, String>(read)
            };
            // Storage that hangs must not keep the worker.
            let read = tokio::time::timeout(self.timeout, read).await;
            documents = Some(read.map_err(|_| "reading the documents took too long")??);
        }
        let message = Message {
            scope: parts.scope,
            event: delivery.event,
            account: delivery.account_id,
            sender: delivery.sender,
            envelope: delivery.envelope_id,
            recipient_id: delivery.recipient_id,
            configuration_id: match delivery.target {
                ConnectTarget::Config(id) => Some(id),
                ConnectTarget::Envelope => None,
            },
            occurred_at: delivery.occurred_at,
            retry_count: delivery.attempts.saturating_sub(1),
            settings,
            snapshot: parts.snapshot.as_ref(),
        };
        message
            .body(documents.as_ref(), self.max_payload_bytes)
            .map_err(|e| e.to_string())
    }

    /// Ends the delivery as failed, and says so in the log.
    async fn give_up(
        &self,
        store: &dyn Store,
        lease: Lease<'_>,
        delivery: &DeliveryRow,
        status: Option<u16>,
        error: &str,
    ) -> Result<Option<DeliveryStatus>, DeliverError> {
        let ended = end(
            store,
            lease,
            delivery,
            DeliveryStatus::Failed,
            status,
            Some(error),
        )
        .await?;
        if ended.is_some() {
            tracing::warn!(
                account = %delivery.account_id,
                envelope = %delivery.envelope_id,
                target = ?delivery.target,
                event = delivery.event.as_str(),
                attempts = delivery.attempts,
                last_status = status,
                error,
                "giving up on a Connect message"
            );
        }
        Ok(ended)
    }

    fn warn_no_key(&self, delivery: &DeliveryRow) {
        let mut warned = self.warned.lock().unwrap_or_else(PoisonError::into_inner);
        let receiver = (delivery.account_id, delivery.target);
        if warned.len() < MAX_WARNED && warned.insert(receiver) {
            tracing::warn!(
                account = %delivery.account_id,
                target = ?delivery.target,
                "a Connect receiver asks for HMAC signatures, but the account has no key; \
                 nothing is sent to it until there is one"
            );
        }
    }
}

/// Whether nothing of the account may go out.
async fn is_suspended(tx: &mut dyn Tx, account: AccountId) -> Result<bool, StoreError> {
    let found = tx.suspension(account).await?;
    Ok(found.is_some_and(|s| s.level == signxline_store::SuspensionLevel::All))
}

/// A transaction that ends before anybody else can claim the job of `lease`.
async fn begin_held<'a>(
    store: &'a dyn Store,
    lease: Lease<'_>,
) -> Result<Box<dyn Tx + 'a>, StoreError> {
    let mut tx = store.begin().await?;
    if !tx.holds_job(lease.job, lease.token).await? {
        return Err(StoreError::LeaseLost);
    }
    Ok(tx)
}

/// The settings of its receiver as they are now; `None` if that is gone or
/// the delivery may no longer go to it.
async fn stored_settings(
    tx: &mut (dyn Tx + '_),
    delivery: &DeliveryRow,
) -> Result<Option<Value>, StoreError> {
    let account_id = delivery.account_id;
    match delivery.target {
        ConnectTarget::Config(id) => {
            let config = tx.get_connect_config(account_id, id).await?;
            let config = config.filter(|c| delivery.may_go_to(c));
            Ok(config.map(|c| c.settings))
        }
        ConnectTarget::Envelope => {
            tx.get_event_notification(account_id, delivery.envelope_id)
                .await
        }
    }
}

/// Whether its next failure is its last ([`MAX_AGE`]).
fn is_old(delivery: &DeliveryRow) -> bool {
    OffsetDateTime::now_utc() - delivery.occurred_at > MAX_AGE
}

// The job must not end first; the store counts its runs too.
const _: () = assert!(CONNECT_DELIVER_MAX_ATTEMPTS > 2 * MAX_ATTEMPTS);

/// `settings` is `None` when they do not parse.
fn max_attempts(settings: Option<&Settings>) -> u32 {
    if settings.is_none_or(|s| s.requires_acknowledgement) {
        MAX_ATTEMPTS
    } else {
        1
    }
}

/// Ends the delivery; `None` if another run did before.
async fn end(
    store: &dyn Store,
    lease: Lease<'_>,
    delivery: &DeliveryRow,
    outcome: DeliveryStatus,
    status: Option<u16>,
    error: Option<&str>,
) -> Result<Option<DeliveryStatus>, DeliverError> {
    let mut waits = END_RETRIES.iter();
    loop {
        let ended = try_end(store, lease, delivery, outcome, status, error).await;
        match (ended, waits.next()) {
            (Ok(ended), _) => return Ok(ended.then_some(outcome)),
            (Err(e @ StoreError::LeaseLost), _) | (Err(e), None) => return Err(e.into()),
            (Err(_), Some(wait)) => tokio::time::sleep(*wait).await,
        }
    }
}

/// The waits before the end of a delivery is written again. It is worth a few
/// tries: the message is out, and if this is lost it goes out again, or
/// counts as failed when that was its last attempt.
const END_RETRIES: [std::time::Duration; 3] = [
    std::time::Duration::from_millis(100),
    std::time::Duration::from_millis(500),
    std::time::Duration::from_secs(2),
];

async fn try_end(
    store: &dyn Store,
    lease: Lease<'_>,
    delivery: &DeliveryRow,
    outcome: DeliveryStatus,
    status: Option<u16>,
    error: Option<&str>,
) -> Result<bool, StoreError> {
    let now = OffsetDateTime::now_utc();
    let (account, id) = (delivery.account_id, delivery.id);
    let mut tx = begin_held(store, lease).await?;
    let ended = tx
        .finish_delivery(account, id, outcome, status, error, now)
        .await?;
    tx.commit().await?;
    Ok(ended)
}

fn attachment(
    snapshot: &Value,
    sealed: &[signxline_store::SealedFile],
    id: u32,
    original: (signxline_core::BlobId, u64),
) -> Result<(signxline_core::BlobId, u64), String> {
    if snapshot["status"] != "completed" || sealed.is_empty() {
        return Ok(original);
    }
    sealed
        .iter()
        .find(|f| f.kind == signxline_store::SealedKind::Document && f.document == id)
        .map(|f| (f.blob, f.size))
        .ok_or_else(|| unreadable("a sealed document"))
}
#[cfg(test)]
mod tests {
    use super::*;
    use signxline_core::{BlobId, EnvelopeId};
    use signxline_store::{SealedFile, SealedKind};
    #[test]
    fn download_late_event_uses_original() {
        let original = (BlobId::new(), 10);
        let file = SealedFile {
            envelope: EnvelopeId::new(),
            kind: SealedKind::Document,
            document: 1,
            blob: BlobId::new(),
            size: 50,
            sha256: [0; 32],
        };
        let get = |status: &str| {
            attachment(
                &serde_json::json!({"status":status}),
                std::slice::from_ref(&file),
                1,
                original,
            )
            .unwrap()
        };
        assert_eq!(get("sent"), original);
        assert_eq!(get("completed"), (file.blob, file.size));
        let completed = serde_json::json!({"status":"completed"});
        // Completed by a version that sealed nothing.
        assert_eq!(attachment(&completed, &[], 1, original), Ok(original));
        // One sealed file of several is missing: an error, not the original.
        assert!(attachment(&completed, &[file], 2, original).is_err());
    }
}
