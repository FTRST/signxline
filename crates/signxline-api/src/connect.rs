//! Connect configurations and HMAC keys (Plan 1.7 spec §5): the `/connect`
//! operations, [`NotificationInput`] for an envelope's own
//! `eventNotification`, and `enqueue`, which queues the events of a change
//! for the receivers that asked for them.
//!
//! **Who.** Every operation, the reads too, needs an admin of the account:
//! a configuration names a receiver, and the keys sign what it gets. Anyone
//! else gets `USER_LACKS_PERMISSIONS` before the path or the body is read.
//!
//! **Fields.** A field that asks for a message format, a protection or a
//! choice of senders signxline doesn't have is refused by name
//! (`NOT_IMPLEMENTED_IN_THIS_RELEASE`, D-0171), so that nobody relies on
//! what isn't there. The fields read are those of [`Settings`], the name,
//! the switch and the users; every other field is ignored.
//!
//! **Update.** `PUT` changes the fields it is given and keeps the others.
//! The reference page doesn't say; replacing everything would turn a
//! configuration off whenever `allowEnvelopePublish` is left out.
//!
//! **Keys.** The contract declares no body for the `/connect/secret`
//! operations, so theirs are signxline's own (D-0173). The key is the
//! secret's text, not the bytes it encodes.

use std::fmt;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::RawPathParamsRejection;
use axum::extract::{RawPathParams, Request, State};
use axum::http::{HeaderName, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use signxline_connect::Settings;
use signxline_connect::guard::check_url;
use signxline_core::connect::{ConnectEvent, Subscription, UserFilter};
use signxline_core::{SecretPurpose, UserId};
use signxline_oauth::random;
use signxline_store::{ConnectConfigRow, ConnectTarget, HmacKeyRow, NewDelivery, Tx};
use uuid::Uuid;

use crate::envelopes::{
    PathParams, envelope_response, now_millis, optional_json_body, store_error,
};
use crate::error::ApiError;
use crate::fields::asks;
use crate::guard::Caller;
use crate::json::parse_json;
use crate::model::{bool_text, check_count, opt_str_or_bool, opt_str_or_num};
use crate::names::{ContractType, RequestBody};
use crate::state::ApiState;
use crate::write::{Fresh, Target};

/// The most configurations of an account (the JSON SIM page's limit).
pub const MAX_CONFIGS: u32 = 20;

/// The most HMAC keys of an account (design §11, D-0173).
pub const MAX_HMAC_KEYS: u32 = 2;

/// The longest name of a configuration, and the longest entry of `events` and
/// `includeData`, in bytes. The settings are read at every change of an
/// envelope and at every attempt. A URL has the limit of [`check_url`].
const MAX_NAME: usize = 500;
const MAX_ENTRY: usize = 100;

fn check_len(text: &str, max: usize) -> Result<(), ApiError> {
    if text.len() > max {
        return Err(ApiError::InvalidRequestParameter);
    }
    Ok(())
}

/// The largest summary stored for an event, in bytes of JSON (D-0175). Each
/// attempt at a message reads it whole, whatever the receiver takes. A
/// summary of a thousand recipients fits.
const MAX_SUMMARY: usize = 2 << 20;

/// How much of a secret a list shows.
const PREFIX_LEN: usize = 4;

/// The one `eventData.version` there is.
const VERSION: &str = "restv2.1";

type Params = Result<RawPathParams, RawPathParamsRejection>;

// ------------------------------------------------------------- requests

/// The contract's `connectEventData`.
#[derive(Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventData {
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    include_data: Option<Vec<String>>,
}

/// What a `connectCustomConfiguration` and an `eventNotification` share
/// under different names.
#[derive(Default)]
struct Common {
    /// The first refused field that asks for something.
    refused: Option<&'static str>,
    delivery_mode: Option<String>,
    event_data: Option<EventData>,
    url: Option<String>,
    events: Option<Vec<String>>,
    include_documents: Option<bool>,
    include_certificate: Option<bool>,
    include_void_reason: Option<bool>,
    include_hmac: Option<bool>,
    requires_acknowledgement: Option<bool>,
}

impl Common {
    /// The settings: each field as given, else as in `old`, else its
    /// default. `url` and `eventData.version` have none. Only what is given
    /// is checked, so that a stored URL which is no longer allowed doesn't
    /// stop its configuration from being turned off.
    fn settings(self, old: Option<Settings>, allow_private: bool) -> Result<Settings, ApiError> {
        let not_offered = |field| ApiError::NotImplementedInThisRelease { field };
        if let Some(field) = self.refused {
            return Err(not_offered(field));
        }
        let is = |given: &str, word: &str| given.trim().eq_ignore_ascii_case(word);
        // Blank text asks for nothing (D-0005).
        let is_or_blank = |given: &Option<String>, word: &str| {
            let given = given.as_deref().unwrap_or_default();
            given.trim().is_empty() || is(given, word)
        };
        if !is_or_blank(&self.delivery_mode, "SIM") {
            return Err(not_offered("deliveryMode"));
        }
        // Without a version the documented format is XML.
        let include_data = match self.event_data {
            Some(data) => {
                if !data.version.is_some_and(|version| is(&version, VERSION)) {
                    return Err(not_offered("eventData.version"));
                }
                if !is_or_blank(&data.format, "json") {
                    return Err(not_offered("eventData.format"));
                }
                let mut parts = data.include_data.unwrap_or_default();
                // The documentation's own example is `[""]`.
                parts.retain(|part| !part.trim().is_empty());
                Some(parts)
            }
            None if old.is_none() => return Err(not_offered("eventData.version")),
            None => None,
        };
        // As stored is as good as not given: a client may send back all it got.
        let new = |url: &&String| old.as_ref().is_none_or(|old| old.url != **url);
        if let Some(url) = self.url.as_ref().filter(new) {
            check_url(url, allow_private).map_err(|_| ApiError::InvalidRequestParameter)?;
        }
        for list in [&self.events, &include_data].into_iter().flatten() {
            check_count(list)?;
            list.iter()
                .try_for_each(|entry| check_len(entry, MAX_ENTRY))?;
        }
        let old = match old {
            Some(old) => old,
            None => Settings {
                url: self.url.clone().ok_or(ApiError::InvalidRequestParameter)?,
                events: Vec::new(),
                include_data: Vec::new(),
                include_documents: false,
                include_certificate: false,
                include_void_reason: false,
                include_hmac: false,
                requires_acknowledgement: true,
            },
        };
        Ok(Settings {
            url: self.url.unwrap_or(old.url),
            events: self.events.unwrap_or(old.events),
            include_data: include_data.unwrap_or(old.include_data),
            include_documents: self.include_documents.unwrap_or(old.include_documents),
            include_certificate: self.include_certificate.unwrap_or(old.include_certificate),
            include_void_reason: self.include_void_reason.unwrap_or(old.include_void_reason),
            include_hmac: self.include_hmac.unwrap_or(old.include_hmac),
            requires_acknowledgement: self
                .requires_acknowledgement
                .unwrap_or(old.requires_acknowledgement),
        })
    }
}

/// The name of the first field that asks for something.
fn first(fields: &[(bool, &'static str)]) -> Option<&'static str> {
    fields.iter().find(|(asks, _)| *asks).map(|(_, name)| *name)
}

/// The contract's `connectCustomConfiguration`. The `bool`s are refused when
/// they ask for something.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConfigInput {
    #[serde(default, deserialize_with = "opt_str_or_num")]
    connect_id: Option<String>,
    #[serde(default)]
    configuration_type: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    allow_envelope_publish: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    all_users: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    all_users_except: Option<bool>,
    #[serde(default)]
    user_ids: Option<Vec<String>>,
    #[serde(default)]
    url_to_publish_to: Option<String>,
    #[serde(default)]
    delivery_mode: Option<String>,
    #[serde(default)]
    event_data: Option<EventData>,
    #[serde(default)]
    events: Option<Vec<String>>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    include_documents: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    include_certificate_of_completion: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    include_envelope_void_reason: Option<bool>,
    #[serde(default, rename = "includeHMAC", deserialize_with = "opt_str_or_bool")]
    include_hmac: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    requires_acknowledgement: Option<bool>,

    #[serde(default, deserialize_with = "asks")]
    use_soap_interface: bool,
    #[serde(default, deserialize_with = "asks")]
    envelope_events: bool,
    #[serde(default, deserialize_with = "asks")]
    recipient_events: bool,
    #[serde(default, deserialize_with = "asks")]
    require_mutual_tls: bool,
    #[serde(
        default,
        rename = "signMessageWithX509Certificate",
        deserialize_with = "asks"
    )]
    sign_message: bool,
    #[serde(default, deserialize_with = "asks")]
    include_cert_soap_header: bool,
    #[serde(default, rename = "includeOAuth", deserialize_with = "asks")]
    include_oauth: bool,
    #[serde(
        default,
        rename = "enableOAuthPerConfiguration",
        deserialize_with = "asks"
    )]
    enable_oauth: bool,
    #[serde(default, rename = "oAuthConfiguration", deserialize_with = "asks")]
    oauth_configuration: bool,
    #[serde(default, deserialize_with = "asks")]
    password: bool,
    #[serde(default, deserialize_with = "asks")]
    pause_publish: bool,
    #[serde(default, deserialize_with = "asks")]
    group_ids: bool,
    #[serde(default, deserialize_with = "asks")]
    integrator_managed: bool,
}

impl RequestBody for ConfigInput {
    const CONTRACT: ContractType = ContractType::ConnectCustomConfiguration;
}

impl ConfigInput {
    /// The common part, taken out of `self`.
    fn common(&mut self) -> Common {
        Common {
            refused: first(&[
                (self.use_soap_interface, "useSoapInterface"),
                (self.envelope_events, "envelopeEvents"),
                (self.recipient_events, "recipientEvents"),
                (self.require_mutual_tls, "requireMutualTls"),
                (self.sign_message, "signMessageWithX509Certificate"),
                (self.include_cert_soap_header, "includeCertSoapHeader"),
                (self.include_oauth, "includeOAuth"),
                (self.enable_oauth, "enableOAuthPerConfiguration"),
                (self.oauth_configuration, "oAuthConfiguration"),
                (self.password, "password"),
                (self.pause_publish, "pausePublish"),
                (self.group_ids, "groupIds"),
                (self.integrator_managed, "integratorManaged"),
            ]),
            delivery_mode: self.delivery_mode.take(),
            event_data: self.event_data.take(),
            url: self.url_to_publish_to.take(),
            events: self.events.take(),
            include_documents: self.include_documents,
            include_certificate: self.include_certificate_of_completion,
            include_void_reason: self.include_envelope_void_reason,
            include_hmac: self.include_hmac,
            requires_acknowledgement: self.requires_acknowledgement,
        }
    }

    /// The row this input makes of `old`, or a new one. `connect_id` and
    /// the times of a new one are the caller's to set.
    fn into_row(
        mut self,
        account: signxline_core::AccountId,
        old: Option<ConnectConfigRow>,
        at: time::OffsetDateTime,
        allow_private: bool,
    ) -> Result<ConnectConfigRow, ApiError> {
        let settings = old.as_ref().map(|r| from_json(&r.settings)).transpose()?;
        let settings = self.common().settings(settings, allow_private)?;
        match self.configuration_type.as_deref() {
            Some("custom") => {}
            Some("customrecipient" | "salesforce" | "eOriginal") => {
                return Err(ApiError::NotImplementedInThisRelease {
                    field: "configurationType",
                });
            }
            None if old.is_some() => {}
            _ => return Err(ApiError::InvalidRequestParameter),
        }
        let settings = to_json(&settings)?;
        let given_users = self
            .user_ids
            .map(|ids| {
                check_count(&ids)?;
                ids.iter()
                    .map(|id| id.parse::<UserId>())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| ApiError::InvalidRequestParameter)
            })
            .transpose()?;
        let mut row = old.unwrap_or(ConnectConfigRow {
            account_id: account,
            connect_id: 0,
            name: String::new(),
            enabled: false,
            users: UserFilter::default(),
            settings: serde_json::Value::Null,
            generation: 0,
            created_at: at,
            updated_at: at,
        });
        row.settings = settings;
        row.updated_at = at;
        if let Some(name) = self.name {
            check_len(&name, MAX_NAME)?;
            row.name = name;
        }
        row.enabled = self.allow_envelope_publish.unwrap_or(row.enabled);
        row.users.all = self.all_users.unwrap_or(row.users.all);
        row.users.except = self.all_users_except.unwrap_or(row.users.except);
        row.users.users = given_users.unwrap_or(row.users.users);
        if row.name.trim().is_empty() || (!row.users.all && row.users.users.is_empty()) {
            return Err(ApiError::InvalidRequestParameter);
        }
        Ok(row)
    }
}

/// A new configuration from the JSON of a `connectCustomConfiguration`, by
/// the rules of the create. For `signxline seed`; the caller stores it.
pub fn new_config(
    account: signxline_core::AccountId,
    input: serde_json::Value,
    at: time::OffsetDateTime,
    allow_private: bool,
) -> Result<ConnectConfigRow, ApiError> {
    ConfigInput::deserialize(input)
        .map_err(|_| ApiError::InvalidRequestParameter)?
        .into_row(account, None, at, allow_private)
}

/// The contract's `eventNotification`. The `bool`s are refused when they ask
/// for something. `Debug` shows nothing of it: the URL may hold a token.
#[derive(Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationInput {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    delivery_mode: Option<String>,
    #[serde(default)]
    event_data: Option<EventData>,
    #[serde(default)]
    events: Option<Vec<String>>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    include_documents: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    include_certificate_of_completion: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    include_envelope_void_reason: Option<bool>,
    #[serde(default, rename = "includeHMAC", deserialize_with = "opt_str_or_bool")]
    include_hmac: Option<bool>,
    /// The contract's spelling here, unlike a configuration's.
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    require_acknowledgment: Option<bool>,

    #[serde(default, deserialize_with = "asks")]
    use_soap_interface: bool,
    #[serde(default, deserialize_with = "asks")]
    envelope_events: bool,
    #[serde(default, deserialize_with = "asks")]
    recipient_events: bool,
    #[serde(default, rename = "signMessageWithX509Cert", deserialize_with = "asks")]
    sign_message: bool,
    #[serde(default, deserialize_with = "asks")]
    include_certificate_with_soap: bool,
    #[serde(default, rename = "includeOAuth", deserialize_with = "asks")]
    include_oauth: bool,
    #[serde(default, deserialize_with = "asks")]
    integrator_managed: bool,
}

impl fmt::Debug for NotificationInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NotificationInput").finish_non_exhaustive()
    }
}

impl NotificationInput {
    /// The settings, by the rules of a configuration. An empty object asks
    /// for nothing: `None`.
    pub fn into_settings(self, allow_private: bool) -> Result<Option<Settings>, ApiError> {
        if self == NotificationInput::default() {
            return Ok(None);
        }
        Common {
            refused: first(&[
                (self.use_soap_interface, "useSoapInterface"),
                (self.envelope_events, "envelopeEvents"),
                (self.recipient_events, "recipientEvents"),
                (self.sign_message, "signMessageWithX509Cert"),
                (
                    self.include_certificate_with_soap,
                    "includeCertificateWithSoap",
                ),
                (self.include_oauth, "includeOAuth"),
                (self.integrator_managed, "integratorManaged"),
            ]),
            delivery_mode: self.delivery_mode,
            event_data: self.event_data,
            url: self.url,
            events: self.events,
            include_documents: self.include_documents,
            include_certificate: self.include_certificate_of_completion,
            include_void_reason: self.include_envelope_void_reason,
            include_hmac: self.include_hmac,
            requires_acknowledgement: self.require_acknowledgment,
        }
        .settings(None, allow_private)
        .map(Some)
    }
}

// ------------------------------------------------------------ deliveries

/// Stores a new envelope's own notification settings in `tx`.
pub(crate) async fn store_notification(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    settings: &Settings,
) -> Result<(), ApiError> {
    let account = target.account().id;
    let stored = tx
        .insert_event_notification(account, target.envelope_id, &to_json(settings)?)
        .await
        .map_err(store_error)?;
    if stored {
        Ok(())
    } else {
        Err(ApiError::internal("connect", &"the envelope is not there"))
    }
}

/// Queues `events`, in order, for every receiver that asked for them, in the
/// transaction of the change that caused them: they go out if and only if it
/// commits. `sender` is the envelope's, not the caller. Call it after the
/// envelope's rows are written, since it reads them.
///
/// Receivers that want a summary share one snapshot of the envelope with all
/// that any of them asked for; each message is cut to its receiver's own
/// settings when it is built (spec §7.3).
pub(crate) async fn enqueue(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    sender: UserId,
    events: &[(ConnectEvent, Option<u32>)],
) -> Result<(), ApiError> {
    if events.is_empty() {
        return Ok(());
    }
    let account = target.account().id;
    let envelope_id = target.envelope_id;
    let mut receivers = Vec::new();
    for row in tx.connect_configs(account).await.map_err(store_error)? {
        if row.enabled && row.users.matches(sender) {
            let to = (ConnectTarget::Config(row.connect_id), row.generation);
            receivers.push((to, from_json(&row.settings)?));
        }
    }
    let own = tx.get_event_notification(account, envelope_id).await;
    if let Some(settings) = own.map_err(store_error)? {
        receivers.push(((ConnectTarget::Envelope, 0), from_json(&settings)?));
    }
    let mut wanted = Vec::new();
    for (to, mut settings) in receivers {
        let asked = Subscription {
            events: std::mem::take(&mut settings.events),
        };
        let events: Vec<_> = events.iter().filter(|(e, _)| asked.wants(*e)).collect();
        if !events.is_empty() {
            wanted.push((to, settings, events));
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }

    let any = |f: fn(&Settings) -> bool| wanted.iter().any(|(_, s, _)| f(s));
    let policy = tx
        .workflow(account, envelope_id)
        .await
        .map_err(store_error)?;
    let restricted = signxline_connect::payload::delivery_scope(false, policy.as_ref())
        == signxline_connect::payload::DeliveryScope::Metadata;
    let snapshot = if !restricted && any(Settings::wants_summary) {
        let mut now = Fresh::read_held(&mut *tx, target).await?;
        if let Some(slot) = crate::workflow::open_slot(&now.steps)? {
            now.recipients.retain(|r| r.recipient_id != slot);
        }
        // The documents as `GET` embeds them, with their page lists read in
        // this transaction (Plan 1.4b Task 9c).
        let documents = if any(Settings::wants_documents) {
            let pages = crate::documents::read_pages(
                &mut *tx,
                account,
                &target.viewer(),
                envelope_id,
                &now.documents,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await?;
            Some(crate::documents::response_with_pages(
                &now.documents,
                &pages,
            ))
        } else {
            None
        };
        let mut summary = envelope_response(
            &now.envelope,
            &now.prep,
            any(|s| s.wants("recipients") || s.wants("tabs")).then_some(&*now.recipients),
            documents,
            any(|s| s.wants("custom_fields")).then_some(&*now.custom_fields),
        )?;
        // Each signer's tabs as `GET …?include=recipients,tabs` embeds them,
        // read in this transaction as the target sees them, so that the
        // system's job, which has no caller, reads them too (Task 13a).
        if any(|s| s.wants("tabs"))
            && let Some(recipients) = summary.recipients.as_mut()
        {
            let viewer = target.viewer();
            let (tabs, sources) = crate::tabs::read_all_as(
                &mut *tx,
                account,
                &viewer,
                envelope_id,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await?;
            crate::tabs::embed(recipients, &now.recipients, &tabs, &sources)?;
        }
        let mut summary = to_json(&summary)?;
        signxline_connect::payload::strip_workflow(&mut summary);
        if fit_summary(&mut summary, MAX_SUMMARY) {
            tx.insert_connect_snapshot(account, envelope_id, &summary)
                .await
                .map_err(store_error)?
        } else {
            // The messages say so: `data.summaryOmitted`.
            tracing::warn!(
                %account,
                envelope = %envelope_id,
                "the envelope is too large for its Connect messages; they go without a summary"
            );
            None
        }
    } else {
        None
    };
    for ((receiver, generation), settings, events) in wanted {
        for &(event, recipient_id) in events {
            let delivery = NewDelivery {
                account_id: account,
                envelope_id,
                target: receiver,
                generation,
                event,
                recipient_id,
                occurred_at: target.now,
                restricted,
                snapshot_id: snapshot.filter(|_| settings.wants_summary()),
            };
            tx.append_delivery(&delivery)
                .await
                .map_err(store_error)?
                .ok_or_else(|| ApiError::internal("connect", &"the envelope is not there"))?;
        }
    }
    Ok(())
}

/// Whether `value` has at most `max` bytes as JSON. Writes none of it, and
/// stops at the first byte too many.
fn json_fits<T: Serialize>(value: &T, max: usize) -> bool {
    struct Room(usize);
    impl std::io::Write for Room {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let left = self.0.checked_sub(bytes.len());
            self.0 = left.ok_or(std::io::ErrorKind::FileTooLarge)?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Room(max), value).is_ok()
}

/// Fits a snapshot `summary` into `max` bytes of JSON: kept whole when it
/// fits; else stored without the recipients' `tabs`, whose receivers then get
/// `data.tabsOmitted`, when that fits; else `false`, and no snapshot is
/// stored (`data.summaryOmitted`, D-0175). D-0145 records the rule.
fn fit_summary(summary: &mut serde_json::Value, max: usize) -> bool {
    if json_fits(summary, max) {
        return true;
    }
    let Some(object) = summary.as_object_mut() else {
        return false;
    };
    let had_tabs = object
        .get("recipients")
        .and_then(serde_json::Value::as_object)
        .is_some_and(|lists| {
            lists.values().any(|list| {
                list.as_array()
                    .is_some_and(|items| items.iter().any(|item| item.get("tabs").is_some()))
            })
        });
    if !had_tabs {
        return false;
    }
    signxline_connect::payload::remove_tabs(object);
    let fits = json_fits(summary, max);
    if fits {
        tracing::warn!(
            "an envelope's tabs are too large for its Connect messages; they go without them"
        );
    }
    fits
}

fn to_json<T: Serialize>(value: &T) -> Result<serde_json::Value, ApiError> {
    serde_json::to_value(value)
        .map_err(|_| ApiError::internal("connect", &"a value does not serialize"))
}

/// Stored settings. Ones that do not parse are a fault, logged without their
/// contents.
fn from_json(value: &serde_json::Value) -> Result<Settings, ApiError> {
    Settings::deserialize(value)
        .map_err(|_| ApiError::internal("connect", &"stored settings do not parse"))
}

// ------------------------------------------------------------ responses

/// The contract's `connectConfigResults`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigResults {
    configurations: Vec<ConfigResponse>,
    total_records: String,
}

/// The contract's `connectCustomConfiguration`: the fields signxline reads.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigResponse {
    connect_id: String,
    configuration_type: &'static str,
    name: String,
    url_to_publish_to: String,
    allow_envelope_publish: String,
    all_users: String,
    all_users_except: String,
    user_ids: Vec<String>,
    delivery_mode: &'static str,
    event_data: EventDataResponse,
    events: Vec<String>,
    include_documents: String,
    include_certificate_of_completion: String,
    include_envelope_void_reason: String,
    #[serde(rename = "includeHMAC")]
    include_hmac: String,
    requires_acknowledgement: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EventDataResponse {
    version: &'static str,
    format: &'static str,
    include_data: Vec<String>,
}

fn response(row: &ConnectConfigRow) -> Result<ConfigResponse, ApiError> {
    let settings = from_json(&row.settings)?;
    Ok(ConfigResponse {
        connect_id: row.connect_id.to_string(),
        configuration_type: "custom",
        name: row.name.clone(),
        url_to_publish_to: settings.url,
        allow_envelope_publish: bool_text(row.enabled),
        all_users: bool_text(row.users.all),
        all_users_except: bool_text(row.users.except),
        user_ids: row.users.users.iter().map(UserId::to_string).collect(),
        delivery_mode: "SIM",
        event_data: EventDataResponse {
            version: VERSION,
            format: "json",
            include_data: settings.include_data,
        },
        events: settings.events,
        include_documents: bool_text(settings.include_documents),
        include_certificate_of_completion: bool_text(settings.include_certificate),
        include_envelope_void_reason: bool_text(settings.include_void_reason),
        include_hmac: bool_text(settings.include_hmac),
        requires_acknowledgement: bool_text(settings.requires_acknowledgement),
    })
}

fn results(rows: &[ConnectConfigRow]) -> Result<Json<ConfigResults>, ApiError> {
    Ok(Json(ConfigResults {
        configurations: rows.iter().map(response).collect::<Result<_, _>>()?,
        total_records: rows.len().to_string(),
    }))
}

/// The published `OrganizationConnectHmacSecretsResponse`, taken over for an
/// account's keys (D-0173). No `Debug`: it may hold a whole secret.
#[derive(Serialize)]
pub struct Secrets {
    secrets: Vec<String>,
}

// ----------------------------------------------------------- operations

fn admin_only(caller: &Caller) -> Result<(), ApiError> {
    if caller.viewer.is_admin() {
        Ok(())
    } else {
        Err(ApiError::UserLacksPermissions)
    }
}

/// A positive number in digits: a `connectId` or a `keyId`. Anything else
/// names nothing, and what names nothing is `INVALID_REQUEST_PARAMETER`.
fn number(raw: &str) -> Result<u32, ApiError> {
    if !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError::InvalidRequestParameter);
    }
    match raw.parse() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(ApiError::InvalidRequestParameter),
    }
}

fn path_number(params: &PathParams, name: &'static str) -> Result<u32, ApiError> {
    let params = params
        .as_ref()
        .map_err(|_| ApiError::InvalidRequestParameter)?;
    let raw = params
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
        .ok_or_else(|| ApiError::internal("route", &"a path parameter is missing"))?;
    number(raw)
}

/// `Connect_GetConnectConfigs`.
pub async fn list_configs(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
) -> Result<Json<ConfigResults>, ApiError> {
    admin_only(&caller)?;
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let rows = tx.connect_configs(caller.account.id).await;
    results(&rows.map_err(store_error)?)
}

/// `Connect_GetConnectConfig`: a list of the one.
pub async fn get_config(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Params,
) -> Result<Json<ConfigResults>, ApiError> {
    admin_only(&caller)?;
    let id = path_number(&params, "connectId")?;
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let row = tx.get_connect_config(caller.account.id, id).await;
    let row = row
        .map_err(store_error)?
        .ok_or(ApiError::InvalidRequestParameter)?;
    results(&[row])
}

/// `Connect_PostConnectConfiguration`. A `connectId` in the body is ignored;
/// the server gives it.
pub async fn create_config(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    req: Request,
) -> Result<(StatusCode, Json<ConfigResponse>), ApiError> {
    admin_only(&caller)?;
    let input: ConfigInput = parse_json(&optional_json_body(req).await?)?;
    let at = now_millis(&*state.oauth.clock);
    let allow_private = state.connect.allow_private_targets;
    let mut row = input.into_row(caller.account.id, None, at, allow_private)?;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let held = caller.hold(&mut *tx).await?;
    row.connect_id = tx
        .insert_connect_config(&row, MAX_CONFIGS)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::InvalidRequestParameter)?;
    tx.commit_for(held).await.map_err(store_error)?;
    Ok((StatusCode::CREATED, Json(response(&row)?)))
}

/// `Connect_PutConnectConfiguration`: changes the configuration the body's
/// `connectId` names (module documentation).
pub async fn update_config(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    req: Request,
) -> Result<Json<ConfigResponse>, ApiError> {
    admin_only(&caller)?;
    let input: ConfigInput = parse_json(&optional_json_body(req).await?)?;
    let id = number(input.connect_id.as_deref().unwrap_or_default())?;
    let account = caller.account.id;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let held = caller.hold(&mut *tx).await?;
    // Locked: two updates at once must not undo each other.
    let old = tx.lock_connect_config(account, id).await;
    let old = old
        .map_err(store_error)?
        .ok_or(ApiError::InvalidRequestParameter)?;
    let at = now_millis(&*state.oauth.clock);
    let allow_private = state.connect.allow_private_targets;
    let row = input.into_row(account, Some(old), at, allow_private)?;
    // False can't happen while the row is locked.
    if !tx.update_connect_config(&row).await.map_err(store_error)? {
        return Err(ApiError::InvalidRequestParameter);
    }
    tx.commit_for(held).await.map_err(store_error)?;
    Ok(Json(response(&row)?))
}

/// `Connect_DeleteConnectConfig`. Its waiting events are dropped, not sent.
pub async fn delete_config(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Params,
) -> Result<StatusCode, ApiError> {
    admin_only(&caller)?;
    let id = path_number(&params, "connectId")?;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let held = caller.hold(&mut *tx).await?;
    let deleted = tx.delete_connect_config(caller.account.id, id).await;
    if !deleted.map_err(store_error)? {
        return Err(ApiError::InvalidRequestParameter);
    }
    tx.commit_for(held).await.map_err(store_error)?;
    Ok(StatusCode::OK)
}

/// `ConnectHMAC_GetConnectSecret`: the start of each key's secret, oldest
/// first. Its place in the list, from 1, is its `keyId`.
pub async fn list_secrets(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
) -> Result<Json<Secrets>, ApiError> {
    admin_only(&caller)?;
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let keys = tx.hmac_keys(caller.account.id).await.map_err(store_error)?;
    let secrets = keys.into_iter().map(|key| key.prefix).collect();
    Ok(Json(Secrets { secrets }))
}

/// `ConnectHMAC_CreateConnectSecret`: a new key. The answer lists its secret
/// only, and is the only one to show it whole.
pub async fn create_secret(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
) -> Result<(StatusCode, [(HeaderName, &'static str); 1], Json<Secrets>), ApiError> {
    admin_only(&caller)?;
    let secret = STANDARD.encode(random::bytes::<32>());
    let id = Uuid::new_v4();
    let sealed = state.oauth.keyring.seal_secret(
        SecretPurpose::ConnectHmac,
        &id.to_string(),
        secret.as_bytes(),
    );
    let account = caller.account.id;
    let row = HmacKeyRow {
        id,
        account_id: account,
        secret: sealed,
        // Base64 is ASCII, so any byte index is a character boundary.
        prefix: secret[..PREFIX_LEN].to_owned(),
        created_at: now_millis(&*state.oauth.clock),
    };
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let held = caller.hold(&mut *tx).await?;
    let added = tx.insert_hmac_key(&row, MAX_HMAC_KEYS).await;
    if !added.map_err(store_error)? {
        return Err(ApiError::InvalidRequestParameter);
    }
    tx.commit_for(held).await.map_err(store_error)?;
    let secrets = vec![secret];
    let no_store = [(header::CACHE_CONTROL, "no-store")];
    Ok((StatusCode::CREATED, no_store, Json(Secrets { secrets })))
}

/// `ConnectHMAC_DeleteConnectSecret`: deletes the key at the one-based index
/// `keyId`. The next key then has that index, so a repeat deletes it too.
pub async fn delete_secret(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Params,
) -> Result<StatusCode, ApiError> {
    admin_only(&caller)?;
    let index = path_number(&params, "keyId")?;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let held = caller.hold(&mut *tx).await?;
    let deleted = tx.delete_hmac_key(caller.account.id, index).await;
    if !deleted.map_err(store_error)? {
        return Err(ApiError::InvalidRequestParameter);
    }
    tx.commit_for(held).await.map_err(store_error)?;
    Ok(StatusCode::OK)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{fit_summary, json_fits};

    /// A summary with one signer holding `tabs` and one carbon copy.
    fn summary(text: &str) -> Value {
        json!({
            "envelopeId": "e",
            "status": "sent",
            "recipients": {
                "signers": [{
                    "recipientId": "1",
                    "name": "Signer",
                    "tabs": {"textTabs": [{"tabId": "t", "value": text}]},
                }],
                "carbonCopies": [{"recipientId": "2", "name": "Copy"}],
                "certifiedDeliveries": [],
                "recipientCount": "2",
            },
        })
    }

    fn size(value: &Value) -> usize {
        serde_json::to_vec(value).unwrap().len()
    }

    #[test]
    fn a_summary_that_fits_keeps_its_tabs() {
        let mut fitted = summary("short");
        let max = size(&fitted);
        assert!(fit_summary(&mut fitted, max));
        assert_eq!(fitted, summary("short"));
    }

    #[test]
    fn a_summary_that_fits_only_without_tabs_loses_only_them() {
        let long = "x".repeat(4096);
        let mut fitted = summary(&long);
        let mut without = summary(&long);
        without["recipients"]["signers"][0]
            .as_object_mut()
            .unwrap()
            .remove("tabs");
        let max = size(&without);
        assert!(!json_fits(&summary(&long), max));
        assert!(fit_summary(&mut fitted, max));
        assert_eq!(fitted, without);
        let signers = fitted["recipients"]["signers"].as_array().unwrap();
        assert!(signers.iter().all(|s| s.get("tabs").is_none()));
        assert_eq!(fitted["recipients"]["carbonCopies"][0]["name"], "Copy");
        assert_eq!(fitted["status"], "sent");
    }

    #[test]
    fn a_summary_that_fits_neither_way_gives_none() {
        let mut fitted = summary("short");
        let mut without = summary("short");
        without["recipients"]["signers"][0]
            .as_object_mut()
            .unwrap()
            .remove("tabs");
        assert!(!fit_summary(&mut fitted, size(&without) - 1));
        // Without tabs to drop, a summary too large is not fitted either.
        let mut bare = without.clone();
        assert!(!fit_summary(&mut bare, size(&without) - 1));
    }
}
