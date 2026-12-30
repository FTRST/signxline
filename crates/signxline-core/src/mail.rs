//! Which mails a change of an envelope causes (Plan 1.5 spec §7.4, D-0153).

use std::collections::HashMap;
use std::fmt;

use crate::envelope::{EnvelopeState, EnvelopeStatus, RecipientState, RecipientStatus};
use crate::ids::RecipientIdGuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channel {
    Email,
    Sms,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Sms => "sms",
        }
    }
}

/// What a mail says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MailKind {
    Reminder,
    Warning,
    Invitation,
    Declined,
    Voided,
    Completed,
    /// To the sender: a planned send went back to a draft.
    NotSent,
    /// To the sender: no condition held, and a signer was skipped.
    NoMatch,
    /// To the sender when a text cannot be delivered.
    TextFailed,
}

/// Whom a mail goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MailTo {
    /// By `recipientId`, as it is after the change.
    Recipient(u32),
    /// By text to the primary or additional number.
    Text(u32),
    Sender,
}

impl MailTo {
    pub fn channel(self) -> Channel {
        match self {
            Self::Recipient(_) | Self::Sender => Channel::Email,
            Self::Text(_) => Channel::Sms,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Mail {
    pub kind: MailKind,
    pub to: MailTo,
}

/// What the mails depend on that the state machine doesn't know.
#[derive(Clone, PartialEq, Eq)]
pub struct MailRecipient {
    pub recipient_id: u32,
    pub guid: RecipientIdGuid,
    pub email: String,
    pub phone: Option<String>,
    pub also: Option<String>,
    /// Has a `clientUserId`: signs in the sender's app and gets no mail.
    pub embedded: bool,
    /// An invitation may have gone to this GUID at this address, so it is
    /// false while the first one is still queued, and once the address has
    /// changed. The store fills it from the mail
    /// rows: the state forgets it when the recipient goes back to waiting.
    pub invited_before: bool,
}

impl fmt::Debug for MailRecipient {
    /// Prints that there is an address, never the address.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MailRecipient")
            .field("recipient_id", &self.recipient_id)
            .field("guid", &self.guid)
            .field("email", &"***")
            .field("embedded", &self.embedded)
            .field("invited_before", &self.invited_before)
            .finish()
    }
}

/// An envelope before or after a change.
#[derive(Clone, Copy, Debug)]
pub struct MailSide<'a> {
    pub state: &'a EnvelopeState,
    pub recipients: &'a [MailRecipient],
}

impl<'a> MailSide<'a> {
    /// The recipients who get mail at all, by routing order, then ID.
    fn mailed(self) -> Vec<(&'a MailRecipient, &'a RecipientState)> {
        let states = self
            .state
            .recipients
            .iter()
            .filter(|r| !self.state.route_plan.skipped.contains(&r.recipient_id));
        let states: HashMap<u32, &RecipientState> = states.map(|r| (r.recipient_id, r)).collect();
        let mut out: Vec<_> = self
            .recipients
            .iter()
            .filter(|row| !row.embedded && (row.phone.is_some() || !row.email.is_empty()))
            .filter_map(|row| Some((row, *states.get(&row.recipient_id)?)))
            .filter(|(_, state)| state.kind.can_act())
            .collect();
        out.sort_by_key(|(_, state)| (state.routing_order, state.recipient_id));
        out
    }

    /// The addresses of those whose turn has come and who were told by mail.
    /// The GUID says who it is: a `recipientId` can be used again.
    fn invited(self) -> HashMap<RecipientIdGuid, &'a MailRecipient> {
        self.mailed()
            .into_iter()
            .filter(|(_, state)| state.status != RecipientStatus::Created)
            .map(|(row, _)| (row.guid, row))
            .collect()
    }
}

/// The recipient's own text, if they have one, in place of the envelope's.
pub fn own_or(own: &Option<String>, common: &str) -> String {
    let own = own.as_deref().filter(|own| !own.trim().is_empty());
    own.unwrap_or(common).to_owned()
}

/// The net of one committed change, whatever number of actions it took.
/// `before` is `None` for a create. `resend` is the one thing a state can't
/// show.
///
/// The end of the signing, `Finalize`, causes none here: the completion mails
/// are Plan 1.6's.
pub fn mails(before: Option<MailSide<'_>>, after: MailSide<'_>, resend: bool) -> Vec<Mail> {
    let status = after.state.status;
    let changed = before.is_none_or(|before| before.state.status != status);
    let invited = before.map(MailSide::invited).unwrap_or_default();
    // Those told how it ended. An invitation from before they were put back
    // to waiting counts here, but doesn't replace the one for their new turn.
    let holds_invitation =
        |row: &MailRecipient| row.invited_before || invited.contains_key(&row.guid);
    let deliveries = |kind, row: &MailRecipient| {
        let old = invited.get(&row.guid);
        let primary = kind != MailKind::Invitation
            || resend
            || old.is_none_or(|old| {
                old.phone != row.phone || (row.phone.is_none() && old.email != row.email)
            });
        let additional =
            row.also.is_some() && (primary || old.is_none_or(|old| old.also != row.also));
        [
            (primary && row.phone.is_none()).then_some(MailTo::Recipient(row.recipient_id)),
            ((primary && row.phone.is_some()) || additional)
                .then_some(MailTo::Text(row.recipient_id)),
        ]
        .into_iter()
        .flatten()
        .map(move |to| Mail { kind, to })
    };
    match status {
        EnvelopeStatus::Sent | EnvelopeStatus::Delivered => after
            .mailed()
            .into_iter()
            .filter(|(_, state)| {
                matches!(
                    state.status,
                    RecipientStatus::Sent | RecipientStatus::Delivered
                )
            })
            .flat_map(|(row, _)| deliveries(MailKind::Invitation, row))
            .collect(),
        EnvelopeStatus::Declined if changed => {
            let sender = Mail {
                kind: MailKind::Declined,
                to: MailTo::Sender,
            };
            let others = after
                .mailed()
                .into_iter()
                .filter(|(row, state)| {
                    state.status != RecipientStatus::Declined && holds_invitation(row)
                })
                .flat_map(|(row, _)| deliveries(MailKind::Declined, row));
            std::iter::once(sender).chain(others).collect()
        }
        EnvelopeStatus::Voided if changed => after
            .mailed()
            .into_iter()
            .filter(|(row, _)| holds_invitation(row))
            .flat_map(|(row, _)| deliveries(MailKind::Voided, row))
            .collect(),
        _ => Vec::new(),
    }
}
