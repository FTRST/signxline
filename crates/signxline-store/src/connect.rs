//! Connect rows (Plan 1.7 spec §6) and [`ConnectTx`], the part of a
//! transaction that reads and writes them.
//!
//! **Streams.** The deliveries of one envelope to one receiver form a stream
//! and go out in order. Only a stream's *head*, its first pending delivery,
//! has a job. Whoever adds or finishes a delivery first locks the stream's
//! row, then makes sure that the head has a job that is queued or running.
//! Holding the lock, each of the two sees what the other did, so no event is
//! left without a job. [`ConnectTx::repair_streams`] does the same for a
//! stream whose job ended without finishing its delivery.

use std::fmt;

use async_trait::async_trait;
use serde_json::{Value, json};
use signxline_core::connect::{ConnectEvent, UserFilter};
use signxline_core::{AccountId, EnvelopeId, JobId, SealedSecret, UserId};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{NewJob, StoreError};

/// The job kind that sends a stream's head. Its payload is
/// `{accountId, deliveryId}`.
pub const CONNECT_DELIVER_KIND: &str = "connect.deliver";

/// How often a delivery's job may run. A delivery counts its own attempts, and
/// far fewer; this leaves room for runs lost to a crash or a store outage.
pub const CONNECT_DELIVER_MAX_ATTEMPTS: u32 = 168;

/// An account's Connect configuration. `settings` is opaque to the store, but
/// for its `url`, the receiver's. That may hold a token, so `Debug` leaves
/// them out.
#[derive(Clone, PartialEq)]
pub struct ConnectConfigRow {
    pub account_id: AccountId,
    pub connect_id: u32,
    pub name: String,
    pub enabled: bool,
    pub users: UserFilter,
    pub settings: Value,
    /// Goes up when it is turned off or its users change. The store counts
    /// it; what a caller gives is ignored.
    pub generation: u64,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

impl fmt::Debug for ConnectConfigRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectConfigRow")
            .field("account_id", &self.account_id)
            .field("connect_id", &self.connect_id)
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

impl ConnectConfigRow {
    /// The generation once this replaces `old`.
    pub(crate) fn generation_after(&self, old: &ConnectConfigRow) -> u64 {
        let ends = (old.enabled && !self.enabled) || !old.users.same(&self.users);
        old.generation + u64::from(ends)
    }

    /// Whether what waits for its next try should not wait once this replaces
    /// `old`: it may no longer go, or it goes to another URL, perhaps the
    /// right one at last.
    pub(crate) fn ends_waits(&self, old: &ConnectConfigRow) -> bool {
        self.generation_after(old) != old.generation
            || self.settings.get("url") != old.settings.get("url")
    }
}

/// An account's HMAC key. `prefix` is the start of the secret, which the API
/// shows to tell keys apart; `Debug` leaves it out.
#[derive(Clone, PartialEq, Eq)]
pub struct HmacKeyRow {
    pub id: Uuid,
    pub account_id: AccountId,
    pub secret: SealedSecret,
    pub prefix: String,
    pub created_at: OffsetDateTime,
}

impl fmt::Debug for HmacKeyRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HmacKeyRow")
            .field("id", &self.id)
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

/// Where a delivery goes: to an account's configuration, or to the envelope's
/// own `eventNotification`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectTarget {
    Config(u32),
    Envelope,
}

impl ConnectTarget {
    pub(crate) fn to_db(self) -> String {
        match self {
            ConnectTarget::Config(id) => format!("config:{id}"),
            ConnectTarget::Envelope => "envelope".to_owned(),
        }
    }

    pub(crate) fn from_db(s: &str) -> Result<Self, StoreError> {
        match s.strip_prefix("config:") {
            None if s == "envelope" => Ok(ConnectTarget::Envelope),
            Some(id) => id.parse().map(ConnectTarget::Config).map_err(|_| bad(s)),
            None => Err(bad(s)),
        }
    }
}

fn bad(target: &str) -> StoreError {
    StoreError::Db(format!("unknown Connect target {target:?}"))
}

/// A delivery to add to its stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewDelivery {
    pub account_id: AccountId,
    pub envelope_id: EnvelopeId,
    pub target: ConnectTarget,
    /// That of the configuration as the event was matched with it; 0 for the
    /// envelope's own receiver, which never changes.
    pub generation: u64,
    pub event: ConnectEvent,
    pub recipient_id: Option<u32>,
    pub occurred_at: OffsetDateTime,
    pub snapshot_id: Option<Uuid>,
    pub restricted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeliveryStatus {
    Pending,
    Delivered,
    /// Given up.
    Failed,
    /// Its configuration was deleted or turned off, or its users changed.
    Dropped,
}

impl DeliveryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            DeliveryStatus::Pending => "pending",
            DeliveryStatus::Delivered => "delivered",
            DeliveryStatus::Failed => "failed",
            DeliveryStatus::Dropped => "dropped",
        }
    }

    pub(crate) fn from_db(s: &str) -> Result<Self, StoreError> {
        match s {
            "pending" => Ok(DeliveryStatus::Pending),
            "delivered" => Ok(DeliveryStatus::Delivered),
            "failed" => Ok(DeliveryStatus::Failed),
            "dropped" => Ok(DeliveryStatus::Dropped),
            _ => Err(StoreError::Db(format!("unknown delivery status {s:?}"))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveryRow {
    pub id: Uuid,
    pub account_id: AccountId,
    pub envelope_id: EnvelopeId,
    pub target: ConnectTarget,
    /// The envelope's sender.
    pub sender: UserId,
    pub generation: u64,
    /// Its place in the stream, from 1.
    pub seq: u64,
    pub event: ConnectEvent,
    pub recipient_id: Option<u32>,
    pub occurred_at: OffsetDateTime,
    pub snapshot_id: Option<Uuid>,
    pub restricted: bool,
    pub status: DeliveryStatus,
    /// Attempts begun so far.
    pub attempts: u32,
    /// The HTTP status of the last answer.
    pub last_status: Option<u16>,
    pub last_error: Option<String>,
    /// The job that last had it to send.
    pub job_id: Option<JobId>,
    pub finished_at: Option<OffsetDateTime>,
}

impl DeliveryRow {
    /// Whether it may still go to `config`, its target, as that is now. Not
    /// if that was turned off or got other users since the event, even if it
    /// is on again: its receiver may be another one.
    pub fn may_go_to(&self, config: &ConnectConfigRow) -> bool {
        config.enabled && config.generation == self.generation && config.users.matches(self.sender)
    }
}

pub(crate) fn event_from_db(s: &str) -> Result<ConnectEvent, StoreError> {
    ConnectEvent::parse(s).ok_or_else(|| StoreError::Db(format!("unknown Connect event {s:?}")))
}

pub(crate) fn status_from_db(n: i64) -> Result<u16, StoreError> {
    u16::try_from(n).map_err(|_| StoreError::Db("bad HTTP status in the database".into()))
}

/// The job of a delivery, in the lane of its receiver: the account's
/// configuration, or all its envelopes' own receivers together.
pub(crate) fn deliver_job(account: &str, target: &str, delivery: &str) -> NewJob {
    NewJob {
        lane: Some(lane(account, target)),
        kind: CONNECT_DELIVER_KIND.to_owned(),
        payload: json!({ "accountId": account, "deliveryId": delivery }),
        max_attempts: CONNECT_DELIVER_MAX_ATTEMPTS,
        ..NewJob::default()
    }
}

pub(crate) fn lane(account: &str, target: &str) -> String {
    format!("connect:{account}:{target}")
}

/// The Connect part of a [`Tx`](crate::Tx). Every method filters by the
/// account in SQL, but for the two that tend all streams: `repair_streams`
/// and `delete_finished_deliveries`.
#[async_trait]
pub trait ConnectTx: Send {
    /// Adds a configuration under the account's next connect ID, which it
    /// returns; the row's own is ignored. `None`, and nothing is added, if
    /// the account has `max` already or does not exist.
    async fn insert_connect_config(
        &mut self,
        config: &ConnectConfigRow,
        max: u32,
    ) -> Result<Option<u32>, StoreError>;
    /// Replaces all but `created_at`. False if there is no such one. Its
    /// waiting deliveries are due at once if they may no longer go
    /// (`DeliveryRow::may_go_to`), so that they end and hold up no new ones,
    /// and if the URL is another one.
    async fn update_connect_config(
        &mut self,
        config: &ConnectConfigRow,
    ) -> Result<bool, StoreError>;
    /// False if there is no such one. Its waiting deliveries are due at once,
    /// to be dropped.
    async fn delete_connect_config(
        &mut self,
        account: AccountId,
        connect_id: u32,
    ) -> Result<bool, StoreError>;
    async fn get_connect_config(
        &mut self,
        account: AccountId,
        connect_id: u32,
    ) -> Result<Option<ConnectConfigRow>, StoreError>;
    /// [`get_connect_config`](Self::get_connect_config) for a caller that
    /// goes on to update it: nobody else can change it until the end of the
    /// transaction, so no change made in between is lost.
    async fn lock_connect_config(
        &mut self,
        account: AccountId,
        connect_id: u32,
    ) -> Result<Option<ConnectConfigRow>, StoreError>;
    /// [`connect_configs`](Self::connect_configs) for a caller that goes on
    /// to add one if none has its name: nobody else can add one until the end
    /// of the transaction.
    async fn lock_connect_configs(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<ConnectConfigRow>, StoreError>;
    /// The account's configurations by connect ID.
    async fn connect_configs(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<ConnectConfigRow>, StoreError>;

    /// False, and nothing is added, if the account has `max` keys already or
    /// does not exist.
    async fn insert_hmac_key(&mut self, key: &HmacKeyRow, max: u32) -> Result<bool, StoreError>;
    /// The account's keys, in the order they were added.
    async fn hmac_keys(&mut self, account: AccountId) -> Result<Vec<HmacKeyRow>, StoreError>;
    /// Deletes the key at `index` of `hmac_keys`, counted from 1. False if
    /// there is none.
    async fn delete_hmac_key(&mut self, account: AccountId, index: u32)
    -> Result<bool, StoreError>;

    /// Stores the envelope's own notification settings, opaque to the store.
    /// False if the account has no such envelope; `Conflict` if it has some.
    async fn insert_event_notification(
        &mut self,
        account: AccountId,
        envelope: EnvelopeId,
        settings: &Value,
    ) -> Result<bool, StoreError>;
    async fn get_event_notification(
        &mut self,
        account: AccountId,
        envelope: EnvelopeId,
    ) -> Result<Option<Value>, StoreError>;
    /// Stores what an envelope looked like at a transition, for its
    /// deliveries to share. `None` if the account has no such envelope.
    async fn insert_connect_snapshot(
        &mut self,
        account: AccountId,
        envelope: EnvelopeId,
        summary: &Value,
    ) -> Result<Option<Uuid>, StoreError>;
    async fn get_connect_snapshot(
        &mut self,
        account: AccountId,
        id: Uuid,
    ) -> Result<Option<Value>, StoreError>;

    /// Adds a delivery at the end of its stream and returns its ID and `seq`.
    /// `None` if the account has no such envelope.
    async fn append_delivery(
        &mut self,
        delivery: &NewDelivery,
    ) -> Result<Option<(Uuid, u64)>, StoreError>;
    async fn get_delivery(
        &mut self,
        account: AccountId,
        id: Uuid,
    ) -> Result<Option<DeliveryRow>, StoreError>;
    /// Whether the running job `id` is still held with this lease token. If
    /// so, nobody else can claim it until the end of the transaction.
    async fn holds_job(&mut self, id: JobId, token: &str) -> Result<bool, StoreError>;
    /// Counts an attempt, before it is made, and returns how many there are
    /// now. `None` if the delivery is not pending.
    async fn start_attempt(
        &mut self,
        account: AccountId,
        id: Uuid,
    ) -> Result<Option<u32>, StoreError>;
    /// Notes why an attempt failed; the delivery stays pending. False if it
    /// is not pending.
    async fn record_failure(
        &mut self,
        account: AccountId,
        id: Uuid,
        status: Option<u16>,
        error: &str,
    ) -> Result<bool, StoreError>;
    /// Ends a pending delivery as `outcome` and hands its stream to the next.
    /// False, and nothing changes, if it is not pending, so that a repeated
    /// call is harmless.
    async fn finish_delivery(
        &mut self,
        account: AccountId,
        id: Uuid,
        outcome: DeliveryStatus,
        status: Option<u16>,
        error: Option<&str>,
        at: OffsetDateTime,
    ) -> Result<bool, StoreError>;

    /// Gives a job to each stream whose head has none that is queued or
    /// running, at most `max` of them, and returns how many it was. A stream
    /// another transaction holds is left for the next call.
    async fn repair_streams(&mut self, max: u32) -> Result<u32, StoreError>;
    /// Deletes the deliveries finished before `before`, the snapshots no
    /// delivery is left for, and the ended jobs of every `connect.` kind last
    /// due before then. Returns how many deliveries.
    async fn delete_finished_deliveries(
        &mut self,
        before: OffsetDateTime,
    ) -> Result<u64, StoreError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_round_trip() {
        for target in [ConnectTarget::Config(17), ConnectTarget::Envelope] {
            assert_eq!(ConnectTarget::from_db(&target.to_db()).unwrap(), target);
        }
        for text in ["", "config:", "config:x", "config:-1", "envelope:1"] {
            assert!(ConnectTarget::from_db(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn debug_hides_settings_and_key_prefix() {
        let at = OffsetDateTime::UNIX_EPOCH;
        let config = ConnectConfigRow {
            account_id: AccountId::new(),
            connect_id: 1,
            name: "marker".to_owned(),
            enabled: true,
            users: UserFilter::default(),
            settings: json!({ "url": "https://hooks.example/?token=marker" }),
            generation: 1,
            created_at: at,
            updated_at: at,
        };
        let key = HmacKeyRow {
            id: Uuid::new_v4(),
            account_id: AccountId::new(),
            secret: SealedSecret {
                kek_id: "k".to_owned(),
                sealed: vec![1],
            },
            prefix: "marker".to_owned(),
            created_at: at,
        };
        assert!(!format!("{config:?} {key:?}").contains("marker"));
    }
}
