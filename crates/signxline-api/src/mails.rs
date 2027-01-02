//! What the envelope's trail says about its mails. The mail job is in the
//! signing crate, which can write these events and no others.

use std::collections::BTreeMap;

use signxline_core::mail::{Channel, MailKind};
use signxline_store::{Account, EnvelopeRow, MailTarget, Member, RecipientRow, StoreError, Tx};
use time::OffsetDateTime;

use crate::envelopes::store_error;
use crate::error::ApiError;
use crate::state::ApiState;
use crate::write::{Target, Writer, append_audit, audit_effect};

/// How a mail ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailEnd {
    /// The mail server has taken it.
    Sent,
    /// No longer applicable before handoff.
    Dropped,
    /// It is given up, and each attempt was refused.
    Failed,
    /// It is given up or no longer applies, and the result of an attempt isn't
    /// known: it may have arrived.
    Unconfirmed,
    /// A text was taken, but the provider says that it did not arrive.
    Undelivered,
}

/// A mail of an envelope that ended.
#[derive(Clone, Copy, Debug)]
pub struct EndedMail<'a> {
    pub account: &'a Account,
    /// As it is now.
    pub envelope: &'a EnvelopeRow,
    pub kind: MailKind,
    /// The `recipientId` it was for; none for the sender.
    pub to: Option<u32>,
    pub notice: Option<signxline_store::NoticeStamp>,
    pub end: MailEnd,
    pub channel: Channel,
    /// By WhatsApp and not as a text.
    pub whatsapp: bool,
    pub refusal: Option<&'a str>,
}

/// Record pending notices and uncertain deliveries before removing their rows.
pub(crate) async fn settle_removed(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    envelope: &EnvelopeRow,
    recipient: &RecipientRow,
) -> Result<(), ApiError> {
    let mails = tx.drop_doubtful_mails(recipient.recipient_id_guid).await;
    for mail in mails.map_err(store_error)? {
        let ended = EndedMail {
            account: &target.writer.account,
            envelope,
            notice: mail.notice,
            channel: mail.channel,
            whatsapp: mail.whatsapp,
            refusal: None,
            kind: mail.kind,
            to: Some(recipient.recipient_id),
            end: if mail.notice.is_some()
                && tx
                    .mail_place(mail.id)
                    .await
                    .map_err(store_error)?
                    .is_some_and(|m| !m.in_doubt)
            {
                MailEnd::Dropped
            } else {
                MailEnd::Unconfirmed
            },
        };
        record_mail(&mut *tx, target.state, &ended, target.now).await?;
    }
    Ok(())
}

/// Records in `tx`, which holds the lock of the envelope's row, how a mail
/// ended.
pub async fn record_mail(
    tx: &mut (dyn Tx + '_),
    state: &ApiState,
    mail: &EndedMail<'_>,
    now: OffsetDateTime,
) -> Result<(), ApiError> {
    let action = match mail.end {
        MailEnd::Dropped => "mail_dropped",
        MailEnd::Sent => "mail_sent",
        MailEnd::Failed => "mail_failed",
        MailEnd::Unconfirmed => "mail_unconfirmed",
        MailEnd::Undelivered => "text_undelivered",
    };
    let kind = match mail.kind {
        MailKind::Reminder => "reminder",
        MailKind::Warning => "warning",
        MailKind::Invitation => "invitation",
        MailKind::Declined => "declined",
        MailKind::Voided => "voided",
        MailKind::Completed => "completed",
        MailKind::NotSent => "not_sent",
        MailKind::NoMatch => "no_match",
        MailKind::TextFailed => "text_failed",
    };
    let mut details = BTreeMap::from([("mail".to_owned(), kind.to_owned())]);
    if mail.channel == Channel::Sms {
        let channel = if mail.whatsapp { "whatsapp" } else { "sms" };
        details.insert("channel".into(), channel.into());
    }
    if let Some(code) = mail.refusal {
        // A provider can echo the destination in its error.
        let clean: String = code
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(40)
            .collect();
        if clean.bytes().filter(u8::is_ascii_digit).count() < 7 {
            details.insert("provider_code".into(), clean);
        }
    }
    if let Some(n) = mail.notice {
        details.insert("generation".into(), n.generation.to_string());
        details.insert("occurrence".into(), n.occurrence.to_string());
        details.insert("address_version".into(), n.address_version.to_string());
    }
    if let Some(to) = mail.to {
        details.insert("recipient_id".to_owned(), to.to_string());
    }
    let target = Target {
        kind: signxline_store::EnvelopeKind::Envelope,
        state,
        writer: &Writer::system(mail.account.clone()),
        envelope_id: mail.envelope.id,
        now,
        client_ip: None,
    };
    if mail.envelope.status.is_open() {
        crate::signing_groups::holds(tx, &target, false).await?;
    }
    if mail.channel == Channel::Sms && matches!(mail.end, MailEnd::Failed | MailEnd::Undelivered) {
        crate::write::tell_sender(tx, &target, MailKind::TextFailed).await?;
    }
    let event = (audit_effect(action, details), mail.envelope.status);
    append_audit(tx, &target, vec![event]).await
}

pub async fn texts_stopped(
    tx: &mut dyn Tx,
    state: &ApiState,
    account: &Account,
    envelope: &EnvelopeRow,
    now: OffsetDateTime,
) -> Result<(), ApiError> {
    let writer = Writer::system(account.clone());
    let mut target = Target::new(state, &writer, envelope.id, None);
    target.now = now;
    append_audit(
        tx,
        &target,
        vec![(
            audit_effect("texts_stopped", BTreeMap::new()),
            envelope.status,
        )],
    )
    .await
}

pub(crate) fn channels(r: &RecipientRow) -> impl Iterator<Item = Channel> {
    [
        (r.phone.is_none()).then_some(Channel::Email),
        (r.phone.is_some() || r.also.is_some()).then_some(Channel::Sms),
    ]
    .into_iter()
    .flatten()
}

/// Expand a recipient. Void and decline also need the invitation history.
pub fn mail_targets(
    r: &RecipientRow,
    members: &[Member],
    kind: MailKind,
) -> Vec<(Channel, MailTarget)> {
    use signxline_core::envelope::RecipientStatus;
    if r.client_user_id.is_some()
        || matches!(
            kind,
            MailKind::NotSent | MailKind::NoMatch | MailKind::TextFailed
        )
    {
        return vec![];
    }
    let guid = r.recipient_id_guid;
    let Some(group) = &r.group else {
        return channels(r)
            .map(|c| (c, MailTarget::Recipient(guid)))
            .collect();
    };
    let except = match kind {
        MailKind::Completed => None,
        _ if !r.kind.can_act() => return vec![],
        MailKind::Declined if r.status == RecipientStatus::Declined => {
            group.holder.as_ref().map(|m| m.id)
        }
        MailKind::Invitation | MailKind::Reminder | MailKind::Warning
            if !matches!(r.status, RecipientStatus::Sent | RecipientStatus::Delivered) =>
        {
            return vec![];
        }
        _ => None,
    };
    members
        .iter()
        .filter(|m| Some(m.id) != except)
        .map(|m| (Channel::Email, MailTarget::Member(guid, m.id)))
        .collect()
}

pub(crate) async fn targets(
    tx: &mut dyn Tx,
    r: &RecipientRow,
    kind: MailKind,
) -> Result<Vec<(Channel, MailTarget)>, StoreError> {
    let members = match r.group_id() {
        Some(id) => tx.mail_members(id, None).await?,
        None => Vec::new(),
    };
    let mut targets = mail_targets(r, &members, kind);
    if kind == MailKind::Reminder
        && let Some(phone) = r.messaged()
        && tx.text_reminded(r.recipient_id_guid, &phone.e164).await?
    {
        targets.retain(|(c, _)| *c != Channel::Sms);
        if r.phone.is_some() && !r.email.is_empty() && r.client_user_id.is_none() {
            targets.push((Channel::Email, MailTarget::Recipient(r.recipient_id_guid)));
        }
    }
    Ok(targets)
}
