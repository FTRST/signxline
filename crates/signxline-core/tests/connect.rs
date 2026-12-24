//! The Connect effects of every action (Plan 1.7 spec §7.1, D-0170).

use signxline_core::UserId;
use signxline_core::connect::ConnectEvent::{self, *};
use signxline_core::connect::{Subscription, UserFilter};
use signxline_core::envelope::{
    Action, Effect, EnvelopeState, Folder, RecipientKind, RecipientState, TransitionError, apply,
};
use time::OffsetDateTime;

type Events = Vec<(ConnectEvent, Option<u32>)>;

fn t(s: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_800_000_000 + s).unwrap()
}

fn signer(id: u32, order: u32) -> RecipientState {
    RecipientState::new(id, RecipientKind::Signer, Some(order))
}

fn cc(id: u32, order: u32) -> RecipientState {
    RecipientState::new(id, RecipientKind::CarbonCopy, Some(order))
}

fn certified(id: u32, order: u32) -> RecipientState {
    RecipientState::new(id, RecipientKind::CertifiedDelivery, Some(order))
}

/// A draft with `recipients`, after `actions`.
fn after(recipients: Vec<RecipientState>, actions: &[Action]) -> EnvelopeState {
    actions
        .iter()
        .fold(EnvelopeState::draft(true, recipients), |state, action| {
            apply(&state, action, t(0)).unwrap().state
        })
}

fn events(state: &EnvelopeState, action: &Action) -> Events {
    apply(state, action, t(1))
        .unwrap()
        .effects
        .into_iter()
        .filter_map(|e| match e {
            Effect::Connect {
                event,
                recipient_id,
            } => Some((event, recipient_id)),
            _ => None,
        })
        .collect()
}

fn delivered(recipient_id: u32) -> Action {
    Action::Delivered { recipient_id }
}

fn completed(recipient_id: u32) -> Action {
    Action::Completed { recipient_id }
}

fn void() -> Action {
    Action::Void {
        reason: "changed terms".to_owned(),
    }
}

fn reorder(recipient_id: u32, order: u32) -> Action {
    Action::ChangeRecipient {
        recipient_id,
        routing_order: Some(order),
    }
}

#[test]
fn event_names_round_trip() {
    let names = [
        "envelope-sent",
        "envelope-delivered",
        "envelope-completed",
        "envelope-declined",
        "envelope-voided",
        "recipient-sent",
        "recipient-delivered",
        "recipient-completed",
        "recipient-declined",
        "recipient-authenticationfailed",
    ];
    assert_eq!(ConnectEvent::ALL.map(ConnectEvent::as_str), names);
    for event in ConnectEvent::ALL {
        assert_eq!(ConnectEvent::parse(event.as_str()), Some(event));
    }
    assert_eq!(ConnectEvent::parse("envelope-created"), None);
    assert_eq!(ConnectEvent::parse("Envelope-Sent"), None);
}

#[test]
fn connect_effects_of_each_action() {
    use Action::*;
    let cases: Vec<(&str, EnvelopeState, Action, Events)> = vec![
        (
            // Listed out of order, to show the order of the events.
            "send",
            after(vec![signer(3, 2), signer(2, 1), signer(1, 1)], &[]),
            Send,
            vec![
                (RecipientSent, Some(1)),
                (RecipientSent, Some(2)),
                (EnvelopeSent, None),
            ],
        ),
        (
            "first open",
            after(vec![signer(1, 1), signer(2, 1)], &[Send]),
            delivered(1),
            vec![(RecipientDelivered, Some(1)), (EnvelopeDelivered, None)],
        ),
        (
            "second open",
            after(vec![signer(1, 1), signer(2, 1)], &[Send, delivered(1)]),
            delivered(2),
            vec![(RecipientDelivered, Some(2))],
        ),
        (
            "an order completes and the next starts",
            after(vec![signer(1, 1), signer(2, 2)], &[Send, delivered(1)]),
            completed(1),
            vec![(RecipientCompleted, Some(1)), (RecipientSent, Some(2))],
        ),
        (
            "the last signer, with a reached and an unreached carbon copy",
            after(
                vec![signer(1, 1), cc(3, 2), cc(2, 1)],
                &[Send, delivered(1)],
            ),
            completed(1),
            vec![
                (RecipientCompleted, Some(1)),
                (RecipientSent, Some(3)),
                (RecipientCompleted, Some(2)),
                (RecipientCompleted, Some(3)),
                (EnvelopeCompleted, None),
            ],
        ),
        (
            "certified delivery completes the envelope on view",
            after(vec![certified(1, 1)], &[Send]),
            delivered(1),
            vec![
                (RecipientDelivered, Some(1)),
                (RecipientCompleted, Some(1)),
                (EnvelopeDelivered, None),
                (EnvelopeCompleted, None),
            ],
        ),
        (
            "certified delivery that activates the next order",
            after(vec![certified(1, 1), signer(2, 2)], &[Send]),
            delivered(1),
            vec![
                (RecipientDelivered, Some(1)),
                (RecipientCompleted, Some(1)),
                (RecipientSent, Some(2)),
                (EnvelopeDelivered, None),
            ],
        ),
        (
            "decline",
            after(vec![signer(1, 1), signer(2, 1)], &[Send, delivered(1)]),
            Declined { recipient_id: 1 },
            vec![(RecipientDeclined, Some(1)), (EnvelopeDeclined, None)],
        ),
        (
            "void",
            after(vec![signer(1, 1)], &[Send]),
            void(),
            vec![(EnvelopeVoided, None)],
        ),
        (
            "a sent envelope moved to the bin is voided",
            after(vec![signer(1, 1)], &[Send]),
            Move(Folder::RecycleBin),
            vec![(EnvelopeVoided, None)],
        ),
        (
            "add at the current order",
            after(vec![signer(1, 1)], &[Send]),
            AddRecipient(signer(2, 1)),
            vec![(RecipientSent, Some(2))],
        ),
        (
            "add at a later order",
            after(vec![signer(1, 1)], &[Send]),
            AddRecipient(signer(2, 2)),
            vec![],
        ),
        (
            "remove the only recipient of the current order",
            after(vec![signer(1, 1), signer(2, 2)], &[Send]),
            RemoveRecipient { recipient_id: 1 },
            vec![(RecipientSent, Some(2))],
        ),
        (
            "a recipient lowered below the current order",
            after(vec![signer(1, 2), signer(2, 3)], &[Send]),
            reorder(2, 1),
            vec![(RecipientSent, Some(2))],
        ),
        (
            "a recipient sent back to waiting is sent again",
            after(vec![signer(1, 2), signer(2, 3)], &[Send, reorder(2, 1)]),
            RemoveRecipient { recipient_id: 2 },
            vec![(RecipientSent, Some(1))],
        ),
        (
            "access-code lockout",
            after(vec![signer(1, 1)], &[Send]),
            AuthenticationFailed { recipient_id: 1 },
            vec![(RecipientAuthenticationFailed, Some(1))],
        ),
        ("resend", after(vec![signer(1, 1)], &[Send]), Resend, vec![]),
        (
            "add to a draft",
            after(vec![signer(1, 1)], &[]),
            AddRecipient(signer(2, 1)),
            vec![],
        ),
        (
            "a draft moved to the bin",
            after(vec![signer(1, 1)], &[]),
            Move(Folder::RecycleBin),
            vec![],
        ),
        (
            "a voided envelope restored",
            after(vec![signer(1, 1)], &[Send, Move(Folder::RecycleBin)]),
            Move(Folder::SentItems),
            vec![],
        ),
    ];
    for (name, state, action, expected) in cases {
        assert_eq!(events(&state, &action), expected, "{name}");
    }
}

#[test]
fn authentication_failure_audits_and_keeps_the_state() {
    let state = after(vec![signer(1, 1)], &[Action::Send]);
    let tr = apply(
        &state,
        &Action::AuthenticationFailed { recipient_id: 1 },
        t(1),
    )
    .unwrap();
    assert_eq!(tr.state, state);
    assert_eq!(tr.effects.len(), 2);
    match &tr.effects[0] {
        Effect::Audit { action, details } => {
            assert_eq!(*action, "authentication_failed");
            assert_eq!(details.get("recipient_id").unwrap(), "1");
            assert_eq!(details.len(), 1);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn authentication_failure_needs_an_active_recipient() {
    use TransitionError::{InvalidStatus, RecipientNotFound};
    let people = || vec![signer(1, 1), signer(2, 2), cc(3, 1)];
    let sent = after(people(), &[Action::Send]);
    let done = after(people(), &[Action::Send, delivered(1), completed(1)]);
    let voided = after(people(), &[Action::Send, void()]);
    for (name, state, recipient_id, expected) in [
        ("a draft", &after(people(), &[]), 1, InvalidStatus),
        ("a carbon copy", &sent, 3, InvalidStatus),
        ("still waiting", &sent, 2, InvalidStatus),
        ("already signed", &done, 1, InvalidStatus),
        ("voided", &voided, 1, InvalidStatus),
        ("unknown", &sent, 9, RecipientNotFound),
    ] {
        let action = Action::AuthenticationFailed { recipient_id };
        assert_eq!(apply(state, &action, t(1)).unwrap_err(), expected, "{name}");
    }
}

#[test]
fn a_subscription_wants_the_events_it_lists() {
    let listed = |names: &[&str]| Subscription {
        events: names.iter().map(|n| (*n).to_owned()).collect(),
    };
    // Names signxline never sends are kept and match nothing.
    let some = listed(&["envelope-sent", "envelope-corrected", "recipient-sent"]);
    let wanted: Vec<_> = ConnectEvent::ALL
        .into_iter()
        .filter(|e| some.wants(*e))
        .collect();
    assert_eq!(wanted, [EnvelopeSent, RecipientSent]);
    assert!(!listed(&[]).wants(EnvelopeSent));
    assert!(listed(&[" Envelope-SENT"]).wants(EnvelopeSent));
}

#[test]
fn a_user_filter_matches_the_sender() {
    let (listed, other) = (UserId::new(), UserId::new());
    // (all users, except the listed ones): matches the listed, another.
    for (all, except, matches) in [
        (false, false, [true, false]),
        (false, true, [false, true]),
        (true, false, [true, true]),
        (true, true, [false, true]),
    ] {
        let filter = UserFilter {
            all,
            except,
            users: vec![listed],
        };
        assert_eq!(
            [filter.matches(listed), filter.matches(other)],
            matches,
            "all {all}, except {except}"
        );
    }
}

#[test]
fn a_user_filter_is_the_same_if_it_matches_the_same() {
    let (a, b) = (UserId::new(), UserId::new());
    let filter = |all, except, users: &[UserId]| UserFilter {
        all,
        except,
        users: users.to_vec(),
    };
    let some = filter(false, false, &[a, b]);
    assert!(some.same(&filter(false, false, &[b, a, b])));
    assert!(!some.same(&filter(false, false, &[a])));
    assert!(!some.same(&filter(false, true, &[a, b])));
    let everyone = filter(true, false, &[]);
    assert!(everyone.same(&filter(true, false, &[a])));
    assert!(everyone.same(&filter(false, true, &[])));
    assert!(!everyone.same(&filter(true, true, &[a])));
    assert!(!everyone.same(&some));
}
