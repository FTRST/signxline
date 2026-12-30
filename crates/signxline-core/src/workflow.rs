//! Routing gates are keyed by acting order. Skips name individual recipient IDs.

use crate::envelope::{
    EnvelopeState, RecipientState, RecipientStatus, TransitionError, settle_delivered,
};
use time::OffsetDateTime;

use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum GateState {
    Pending,
    Waiting,
    Released,
    Skipped,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum RoutePhase {
    #[default]
    Routing,
    Waiting(u32),
    /// Held before the dispatch: nobody is reached, copies included. A draft
    /// has it when its send will be held.
    Held,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct RoutePlan {
    pub gates: BTreeMap<u32, GateState>,
    pub skipped: BTreeSet<u32>,
    pub phase: RoutePhase,
}

pub(crate) fn actors(state: &EnvelopeState) -> impl Iterator<Item = &RecipientState> {
    state
        .recipients
        .iter()
        .filter(|r| r.kind.can_act() && !state.route_plan.skipped.contains(&r.recipient_id))
}

pub fn next_order(state: &EnvelopeState) -> Option<u32> {
    actors(state)
        .filter(|r| !r.status.is_done())
        .map(|r| r.routing_order)
        .min()
}

pub fn can_finalize(state: &EnvelopeState) -> bool {
    state.status.is_open()
        && next_order(state).is_none()
        && state.route_plan.phase == RoutePhase::Routing
        && state
            .route_plan
            .gates
            .values()
            .all(|g| matches!(g, GateState::Released | GateState::Skipped))
}

/// A hold has no current acting order. Copies below it can still go out.
pub fn enter_order(state: &mut EnvelopeState, now: OffsetDateTime) {
    if !state.status.is_open() || state.route_plan.phase == RoutePhase::Held {
        return;
    }
    let pending = next_order(state);
    let mut waiting = None;
    for (&order, gate) in state
        .route_plan
        .gates
        .range_mut(..=pending.unwrap_or(u32::MAX))
    {
        if matches!(gate, GateState::Released | GateState::Skipped) {
            continue;
        }
        if !state.recipients.iter().any(|r| {
            r.routing_order == order
                && r.kind.can_act()
                && !state.route_plan.skipped.contains(&r.recipient_id)
        }) {
            *gate = GateState::Skipped;
            continue;
        }
        *gate = GateState::Waiting;
        waiting = Some(order);
        break;
    }
    state.route_plan.phase = waiting.map_or(RoutePhase::Routing, RoutePhase::Waiting);
    state.current_routing_order = if waiting.is_some() {
        None
    } else {
        pending.or(state.current_routing_order)
    };
    // Once the last slot is skipped, leave already released copies alone.
    if state.current_routing_order.is_none() && waiting.is_none() {
        settle_delivered(state, now);
        return;
    }
    for r in &mut state.recipients {
        let reached = match waiting {
            Some(n) => r.routing_order < n,
            None => state
                .current_routing_order
                .is_some_and(|n| r.routing_order <= n),
        } && !state.route_plan.skipped.contains(&r.recipient_id);
        if reached && r.status == RecipientStatus::Created {
            r.status = RecipientStatus::Sent;
            r.status_times.sent = Some(now);
        } else if !reached && r.status == RecipientStatus::Sent {
            // A correction may have moved the current order down.
            r.status = RecipientStatus::Created;
            r.status_times.sent = None;
        }
    }
    settle_delivered(state, now);
}

/// Release only the gate reached by the last transition.
pub fn release_order(
    state: &mut EnvelopeState,
    order: u32,
    now: OffsetDateTime,
) -> Result<(), TransitionError> {
    if !state.status.is_open()
        || state.route_plan.phase != RoutePhase::Waiting(order)
        || state.route_plan.gates.get(&order) != Some(&GateState::Waiting)
    {
        return Err(TransitionError::InvalidStatus);
    }
    state.route_plan.gates.insert(order, GateState::Released);
    enter_order(state, now);
    Ok(())
}

/// Ends the hold the envelope is in: its dispatch, or the gate it waits at. The
/// next gate may hold it at once.
pub fn resume(
    old: &EnvelopeState,
    now: OffsetDateTime,
) -> Result<crate::envelope::Transition, TransitionError> {
    let mut state = old.clone();
    match state.route_plan.phase {
        RoutePhase::Held if state.status.is_open() => {
            state.route_plan.phase = RoutePhase::Routing;
            enter_order(&mut state, now);
        }
        RoutePhase::Waiting(order) => release_order(&mut state, order, now)?,
        _ => return Err(TransitionError::InvalidStatus),
    }
    let effects = crate::connect::net_events(old, &state)
        .into_iter()
        .map(|(event, recipient_id)| crate::envelope::Effect::Connect {
            event,
            recipient_id,
        })
        .collect();
    Ok(crate::envelope::Transition { state, effects })
}

/// Whether a sent envelope waits and nobody was reached yet.
pub fn undispatched(state: &EnvelopeState) -> bool {
    state.status.is_open()
        && matches!(
            state.route_plan.phase,
            RoutePhase::Held | RoutePhase::Waiting(_)
        )
        && state
            .recipients
            .iter()
            .all(|r| r.status == RecipientStatus::Created)
}

/// Takes back a send that was not dispatched. No other way leads back to a draft.
pub fn reset_intent(state: &mut EnvelopeState) -> Result<(), TransitionError> {
    if !undispatched(state) {
        return Err(TransitionError::InvalidStatus);
    }
    if matches!(state.route_plan.phase, RoutePhase::Waiting(_)) {
        state.route_plan.phase = RoutePhase::Routing;
        state.route_plan.skipped.clear();
        for gate in state.route_plan.gates.values_mut() {
            *gate = GateState::Pending;
        }
    }
    state.status = crate::envelope::EnvelopeStatus::Created;
    state.folder = crate::envelope::Folder::Draft;
    state.status_times.sent = None;
    state.current_routing_order = None;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::{RecipientKind::*, RecipientStatus::*, *};
    use time::OffsetDateTime;
    const NOW: OffsetDateTime = OffsetDateTime::UNIX_EPOCH;
    fn draft(rows: &[(RecipientKind, u32)], gates: &[u32]) -> EnvelopeState {
        let mut s = EnvelopeState::draft(
            true,
            rows.iter()
                .enumerate()
                .map(|(i, &(kind, n))| RecipientState::new(i as u32 + 1, kind, Some(n)))
                .collect(),
        );
        s.route_plan.gates = gates.iter().map(|&n| (n, GateState::Pending)).collect();
        s
    }
    fn step(s: &mut EnvelopeState, a: Action) {
        *s = apply(s, &a, NOW).unwrap().state;
    }
    #[test]
    fn held_before_dispatch() {
        let mut s = draft(&[(CarbonCopy, 1), (Signer, 1), (Signer, 2)], &[1]);
        assert!(resume(&s, NOW).is_err());
        assert!(reset_intent(&mut s).is_err());
        s.route_plan.phase = RoutePhase::Held;
        assert!(resume(&s, NOW).is_err());
        let before = s.clone();
        step(&mut s, Action::Send);
        assert_eq!(s.status, EnvelopeStatus::Sent);
        assert_eq!(s.route_plan.phase, RoutePhase::Held);
        assert!(s.recipients.iter().all(|r| r.status == Created));
        assert!(apply(&s, &Action::Delivered { recipient_id: 2 }, NOW).is_err());
        assert!(apply(&s, &Action::Finalize, NOW).is_err());
        assert!(apply(&s, &Action::RemoveRecipient { recipient_id: 3 }, NOW).is_err());
        let mut back = s.clone();
        reset_intent(&mut back).unwrap();
        assert_eq!(back, before);
        // The first gate holds it again, and that is another hold.
        s = resume(&s, NOW).unwrap().state;
        assert_eq!(s.route_plan.phase, RoutePhase::Waiting(1));
        let mut first = s.clone();
        reset_intent(&mut first).unwrap();
        assert_eq!(
            first,
            draft(&[(CarbonCopy, 1), (Signer, 1), (Signer, 2)], &[1])
        );
        let next = resume(&s, NOW).unwrap();
        assert_eq!(next.effects.len(), 2);
        s = next.state;
        assert_eq!(s.current_routing_order, Some(1));
        assert_eq!(s.recipients[2].status, Created);
        assert!(resume(&s, NOW).is_err());
    }
    #[test]
    fn reached_copy_prevents_reset() {
        let mut s = draft(&[(CarbonCopy, 1), (Signer, 2)], &[2]);
        step(&mut s, Action::Send);
        assert_eq!(s.route_plan.phase, RoutePhase::Waiting(2));
        assert!(reset_intent(&mut s).is_err());
    }
    #[test]
    fn first_and_last_gate() {
        let mut s = draft(&[(CertifiedDelivery, 1), (Signer, 3)], &[1, 3]);
        step(&mut s, Action::Send);
        assert_eq!(s.current_routing_order, None);
        assert_eq!(s.route_plan.phase, RoutePhase::Waiting(1));
        assert!(s.recipients.iter().all(|r| r.status == Created));
        assert!(apply(&s, &Action::Finalize, NOW).is_err());
        release_order(&mut s, 1, NOW).unwrap();
        step(&mut s, Action::Delivered { recipient_id: 1 });
        assert_eq!(s.current_routing_order, None);
        assert_eq!(s.recipients[1].status, Created);
        assert!(!s.all_acted());
        assert!(reset_intent(&mut s).is_err());
        assert!(release_order(&mut s, 1, NOW).is_err());
        release_order(&mut s, 3, NOW).unwrap();
        assert_eq!(s.current_routing_order, Some(3));
    }
    #[test]
    fn parallel_certified() {
        let mut s = draft(&[(CertifiedDelivery, 1), (Signer, 1), (Signer, 2)], &[2]);
        step(&mut s, Action::Send);
        step(&mut s, Action::Delivered { recipient_id: 1 });
        assert_eq!(s.recipients[0].status, Completed);
        assert_eq!(s.route_plan.gates[&2], GateState::Pending);
        step(&mut s, Action::Delivered { recipient_id: 2 });
        step(&mut s, Action::Completed { recipient_id: 2 });
        assert_eq!(s.route_plan.phase, RoutePhase::Waiting(2));
    }
    #[test]
    fn intervening_copies() {
        let mut s = draft(
            &[
                (CertifiedDelivery, 1),
                (CarbonCopy, 2),
                (CarbonCopy, 3),
                (CertifiedDelivery, 3),
                (CarbonCopy, 4),
            ],
            &[3],
        );
        step(&mut s, Action::Send);
        step(&mut s, Action::Delivered { recipient_id: 1 });
        assert_eq!(s.recipients[1].status, Sent);
        assert_eq!(s.recipients[2].status, Created);
        release_order(&mut s, 3, NOW).unwrap();
        step(&mut s, Action::Delivered { recipient_id: 4 });
        assert_eq!(s.recipients[4].status, Created);
        step(&mut s, Action::Finalize);
        assert!(s.recipients.iter().all(|r| r.status == Completed));
    }
    #[test]
    fn skipped_last() {
        let mut s = draft(&[(CertifiedDelivery, 1), (Signer, 2)], &[2]);
        step(&mut s, Action::Send);
        s.route_plan.skipped.insert(2);
        step(&mut s, Action::Delivered { recipient_id: 1 });
        assert_eq!(s.route_plan.gates[&2], GateState::Skipped);
        assert_eq!(s.status, EnvelopeStatus::Delivered);
        step(&mut s, Action::Finalize);
        assert_eq!(s.recipients[1].status, Created);
    }
    #[test]
    fn skipped_parallel_peer() {
        use crate::mail::{MailRecipient, MailSide, mails};
        let mut s = draft(&[(Signer, 1), (Signer, 1)], &[1]);
        step(&mut s, Action::Send);
        let before = s.clone();
        s.route_plan.skipped.insert(1);
        release_order(&mut s, 1, NOW).unwrap();
        assert_eq!(s.recipients[0].status, Created);
        assert_eq!(s.recipients[1].status, Sent);
        let rows = [1, 2].map(|recipient_id| MailRecipient {
            phone: None,
            also: None,
            recipient_id,
            guid: crate::RecipientIdGuid::new(),
            email: format!("{recipient_id}@example.test"),
            embedded: false,
            invited_before: false,
        });
        // Even a stale projection must not notify a skipped identity.
        s.recipients[0].status = Sent;
        s.recipients[0].status_times.sent = Some(NOW);
        let side = MailSide {
            state: &s,
            recipients: &rows,
        };
        let invitations = mails(None, side, true);
        assert_eq!(invitations.len(), 1);
        assert_eq!(invitations[0].to, crate::mail::MailTo::Recipient(2));
        assert_eq!(
            crate::connect::net_events(&before, &s),
            vec![(crate::connect::ConnectEvent::RecipientSent, Some(2))]
        );
    }

    #[test]
    fn copy_gate() {
        let s = draft(&[(CarbonCopy, 1), (Signer, 2)], &[1]);
        assert!(apply(&s, &Action::Send, NOW).is_err());
    }
    #[test]
    fn plain_correction() {
        let mut s = draft(&[(Signer, 3), (Signer, 4)], &[]);
        step(&mut s, Action::Send);
        step(
            &mut s,
            Action::ChangeRecipient {
                recipient_id: 2,
                routing_order: Some(1),
            },
        );
        assert_eq!(s.recipients[0].status, Created);
        assert_eq!(s.recipients[0].status_times.sent, None);
        assert_eq!(s.recipients[1].status, Sent);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expiry {
    Absent,
    Live,
    Due,
    Sealing,
}

pub fn expiry_at(expires_at: Option<i64>, state: &EnvelopeState, now: i64) -> Expiry {
    match expires_at {
        None => Expiry::Absent,
        Some(_) if !state.status.is_open() => Expiry::Absent,
        Some(_) if state.all_acted() => Expiry::Sealing,
        Some(at) if now >= at => Expiry::Due,
        Some(_) => Expiry::Live,
    }
}

/// Relative to entry, or fixed independently of the preceding actors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelayRule {
    Duration(time::Duration),
    Instant(OffsetDateTime),
}
