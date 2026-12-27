//! Connect (webhook) events and which of them a transition causes (Plan 1.7
//! spec §7.1, D-0170).

use std::collections::{BTreeMap, BTreeSet};

use crate::UserId;
use crate::envelope::{Action, EnvelopeState, RecipientState};

/// An event a receiver can be told of (design §11).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectEvent {
    EnvelopeSent,
    EnvelopeDelivered,
    EnvelopeCompleted,
    EnvelopeDeclined,
    EnvelopeVoided,
    RecipientSent,
    RecipientDelivered,
    RecipientCompleted,
    RecipientDeclined,
    RecipientAuthenticationFailed,
}

impl ConnectEvent {
    pub const ALL: [ConnectEvent; 10] = [
        Self::EnvelopeSent,
        Self::EnvelopeDelivered,
        Self::EnvelopeCompleted,
        Self::EnvelopeDeclined,
        Self::EnvelopeVoided,
        Self::RecipientSent,
        Self::RecipientDelivered,
        Self::RecipientCompleted,
        Self::RecipientDeclined,
        Self::RecipientAuthenticationFailed,
    ];

    /// The event's documented name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EnvelopeSent => "envelope-sent",
            Self::EnvelopeDelivered => "envelope-delivered",
            Self::EnvelopeCompleted => "envelope-completed",
            Self::EnvelopeDeclined => "envelope-declined",
            Self::EnvelopeVoided => "envelope-voided",
            Self::RecipientSent => "recipient-sent",
            Self::RecipientDelivered => "recipient-delivered",
            Self::RecipientCompleted => "recipient-completed",
            Self::RecipientDeclined => "recipient-declined",
            Self::RecipientAuthenticationFailed => "recipient-authenticationfailed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|event| event.as_str() == s)
    }
}

/// The events a receiver asked for, by their documented names in any case, as
/// the other words of a configuration may be. Names of
/// events signxline never sends are kept as they came and match nothing
/// (Plan 1.7 spec §2).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Subscription {
    pub events: Vec<String>,
}

impl Subscription {
    pub fn wants(&self, event: ConnectEvent) -> bool {
        let named = |name: &String| name.trim().eq_ignore_ascii_case(event.as_str());
        self.events.iter().any(named)
    }
}

/// Whose envelopes an account's configuration is about (Plan 1.7 spec §5).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserFilter {
    /// `allUsers`.
    pub all: bool,
    /// `allUsersExcept`: `users` are left out rather than chosen. It counts
    /// with `all` too, so that a listed user is never sent by mistake.
    pub except: bool,
    /// `userIds`.
    pub users: Vec<UserId>,
}

impl UserFilter {
    pub fn matches(&self, sender: UserId) -> bool {
        let listed = self.users.contains(&sender);
        if self.except {
            !listed
        } else {
            self.all || listed
        }
    }

    /// Whether both match the same senders, whatever the order of the lists.
    pub fn same(&self, other: &UserFilter) -> bool {
        self.normal() == other.normal()
    }

    /// The listed users, and whether they are the ones left out.
    fn normal(&self) -> (bool, BTreeSet<UserId>) {
        let listed = || self.users.iter().copied().collect();
        match (self.except, self.all) {
            (true, _) => (true, listed()),
            (false, true) => (true, BTreeSet::new()),
            (false, false) => (false, listed()),
        }
    }
}

/// The events of the transition that `action` makes from `before` to
/// `after`, each with its recipient, in the order receivers get them.
///
/// Recipients come first: what the acting one did, those activated, the
/// others completed. Then what became of the envelope. The public page on
/// event triggers has `recipient-sent` before `envelope-sent`, and other
/// related events likewise.
///
/// They are read off the status times that became set, not reported by each
/// branch of the state machine, so no path through it can leave one out.
pub(crate) fn events(
    before: &EnvelopeState,
    after: &EnvelopeState,
    action: &Action,
) -> Vec<(ConnectEvent, Option<u32>)> {
    let actor = match action {
        // Changes no status, so there is nothing to read it off.
        Action::AuthenticationFailed { recipient_id } => {
            if after.route_plan.skipped.contains(recipient_id) {
                return vec![];
            }
            let event = ConnectEvent::RecipientAuthenticationFailed;
            return vec![(event, Some(*recipient_id))];
        }
        Action::Delivered { recipient_id }
        | Action::Completed { recipient_id }
        | Action::Declined { recipient_id } => Some(*recipient_id),
        _ => None,
    };
    between(before, after, actor)
}

/// The events of several transitions that receivers see as one change, from
/// the state `before` the first to the one `after` the last. The events of
/// each would not do: a later one can undo what an earlier one did, as when a
/// recipient is activated and then removed.
///
/// For transitions no recipient makes: adding, changing and removing
/// recipients.
pub fn net_events(
    before: &EnvelopeState,
    after: &EnvelopeState,
) -> Vec<(ConnectEvent, Option<u32>)> {
    between(before, after, None)
}

fn between(
    before: &EnvelopeState,
    after: &EnvelopeState,
    actor: Option<u32>,
) -> Vec<(ConnectEvent, Option<u32>)> {
    use ConnectEvent::*;

    let old: BTreeMap<u32, &RecipientState> = before
        .recipients
        .iter()
        .map(|r| (r.recipient_id, r))
        .collect();
    let was = |r: &RecipientState| {
        let old = old.get(&r.recipient_id).map(|r| r.status_times);
        old.unwrap_or_default()
    };
    let mut recipients: Vec<&RecipientState> = after
        .recipients
        .iter()
        .filter(|r| !after.route_plan.skipped.contains(&r.recipient_id))
        .collect();
    recipients.sort_by_key(|r| (r.routing_order, r.recipient_id));
    let (acting, others): (Vec<_>, Vec<_>) = recipients
        .into_iter()
        .partition(|r| Some(r.recipient_id) == actor);

    let mut out = Vec::new();
    for r in acting {
        let (was, is, id) = (was(r), &r.status_times, Some(r.recipient_id));
        if was.delivered.is_none() && is.delivered.is_some() {
            out.push((RecipientDelivered, id));
        }
        if was.completed.is_none() && is.completed.is_some() {
            out.push((RecipientCompleted, id));
        }
        if was.declined.is_none() && is.declined.is_some() {
            out.push((RecipientDeclined, id));
        }
    }
    for r in &others {
        if was(r).sent.is_none() && r.status_times.sent.is_some() {
            out.push((RecipientSent, Some(r.recipient_id)));
        }
    }
    for r in &others {
        if was(r).completed.is_none() && r.status_times.completed.is_some() {
            out.push((RecipientCompleted, Some(r.recipient_id)));
        }
    }

    let (was, is) = (&before.status_times, &after.status_times);
    for (event, was, is) in [
        (EnvelopeSent, was.sent, is.sent),
        (EnvelopeDelivered, was.delivered, is.delivered),
        (EnvelopeCompleted, was.completed, is.completed),
        (EnvelopeDeclined, was.declined, is.declined),
        (EnvelopeVoided, was.voided, is.voided),
    ] {
        if was.is_none() && is.is_some() {
            out.push((event, None));
        }
    }
    out
}
