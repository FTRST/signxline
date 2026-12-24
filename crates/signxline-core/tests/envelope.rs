use signxline_core::envelope::{
    Action, CallerIdError, Document, Effect, EnvelopeState, EnvelopeStatus, Folder, RecipientKind,
    RecipientState, RecipientStatus, TransitionError, apply, caller_id,
};
use time::OffsetDateTime;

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

/// Applies an action that must succeed and returns the new state.
fn step(state: &EnvelopeState, action: Action, at: i64) -> EnvelopeState {
    apply(state, &action, t(at)).unwrap().state
}

fn sent(recipients: Vec<RecipientState>) -> EnvelopeState {
    step(&EnvelopeState::draft(true, recipients), Action::Send, 0)
}

fn rec(state: &EnvelopeState, id: u32) -> &RecipientState {
    state
        .recipients
        .iter()
        .find(|r| r.recipient_id == id)
        .unwrap()
}

fn audit_actions(effects: &[Effect]) -> Vec<&'static str> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Audit { action, .. } => Some(*action),
            _ => None,
        })
        .collect()
}

fn err(state: &EnvelopeState, action: Action) -> TransitionError {
    apply(state, &action, t(9)).unwrap_err()
}

#[test]
fn caller_id_accepts() {
    assert_eq!(caller_id("1"), Ok(1));
    assert_eq!(caller_id("42"), Ok(42));
    assert_eq!(caller_id("2147483647"), Ok(2_147_483_647));
}

#[test]
fn caller_id_refuses() {
    let cases = [
        ("", CallerIdError::Empty),
        ("0", CallerIdError::Zero),
        ("01", CallerIdError::LeadingZero),
        ("-1", CallerIdError::NotDigits),
        ("+1", CallerIdError::NotDigits),
        (" 1", CallerIdError::NotDigits),
        ("1 ", CallerIdError::NotDigits),
        ("1.0", CallerIdError::NotDigits),
        ("\u{ff11}", CallerIdError::NotDigits),
        ("2147483648", CallerIdError::OutOfRange),
        ("4294967296", CallerIdError::OutOfRange),
        ("99999999999999999999999", CallerIdError::OutOfRange),
    ];
    for (input, expected) in cases {
        assert_eq!(caller_id(input), Err(expected), "input {input:?}");
    }
}

#[test]
fn status_words_round_trip() {
    for s in [
        EnvelopeStatus::Created,
        EnvelopeStatus::Sent,
        EnvelopeStatus::Delivered,
        EnvelopeStatus::Completed,
        EnvelopeStatus::Declined,
        EnvelopeStatus::Voided,
    ] {
        assert_eq!(EnvelopeStatus::parse(s.as_str()), Some(s));
    }
    for s in [
        RecipientStatus::Created,
        RecipientStatus::Sent,
        RecipientStatus::Delivered,
        RecipientStatus::Completed,
        RecipientStatus::Declined,
    ] {
        assert_eq!(RecipientStatus::parse(s.as_str()), Some(s));
    }
    assert_eq!(RecipientKind::CarbonCopy.as_str(), "carbon_copy");
    assert_eq!(
        RecipientKind::parse("certified_delivery"),
        Some(RecipientKind::CertifiedDelivery)
    );
    assert_eq!(RecipientKind::parse("signer"), Some(RecipientKind::Signer));
    assert_eq!(Folder::SentItems.as_str(), "sentitems");
    assert_eq!(Folder::RecycleBin.as_str(), "recyclebin");
    assert_eq!(Folder::parse("inbox"), Some(Folder::Inbox));
    assert_eq!(Folder::parse("draft"), Some(Folder::Draft));
    assert_eq!(EnvelopeStatus::parse("Sent"), None);
    assert_eq!(EnvelopeStatus::parse("any"), None);
}

#[test]
fn send_activates_lowest_order_together() {
    let draft = EnvelopeState::draft(true, vec![signer(3, 2), signer(1, 1), signer(2, 1)]);
    let tr = apply(&draft, &Action::Send, t(5)).unwrap();
    let s = &tr.state;
    assert_eq!(s.status, EnvelopeStatus::Sent);
    assert_eq!(s.folder, Folder::SentItems);
    assert_eq!(s.status_times.sent, Some(t(5)));
    assert_eq!(s.current_routing_order, Some(1));
    for id in [1, 2] {
        assert_eq!(rec(s, id).status, RecipientStatus::Sent);
        assert_eq!(rec(s, id).status_times.sent, Some(t(5)));
    }
    assert_eq!(rec(s, 3).status, RecipientStatus::Created);
    assert_eq!(rec(s, 3).status_times.sent, None);
    assert_eq!(audit_actions(&tr.effects), vec!["send"]);
}

#[test]
fn send_without_document_or_actor_is_incomplete() {
    let no_document = EnvelopeState::draft(false, vec![signer(1, 1)]);
    assert_eq!(err(&no_document, Action::Send), TransitionError::Incomplete);
    let only_copies = EnvelopeState::draft(true, vec![cc(1, 1), cc(2, 2)]);
    assert_eq!(err(&only_copies, Action::Send), TransitionError::Incomplete);
    let nobody = EnvelopeState::draft(true, vec![]);
    assert_eq!(err(&nobody, Action::Send), TransitionError::Incomplete);
    // A certified delivery can act.
    let certified_only = EnvelopeState::draft(true, vec![certified(1, 1)]);
    assert!(apply(&certified_only, &Action::Send, t(1)).is_ok());
    // Sending twice is refused.
    let once = sent(vec![signer(1, 1)]);
    assert_eq!(err(&once, Action::Send), TransitionError::InvalidStatus);
}

#[test]
fn missing_routing_order_is_one() {
    let r = RecipientState::new(1, RecipientKind::Signer, None);
    assert_eq!(r.routing_order, 1);
    assert_eq!(r.status, RecipientStatus::Created);
    let s = sent(vec![r, signer(2, 2)]);
    assert_eq!(s.current_routing_order, Some(1));
    assert_eq!(rec(&s, 1).status, RecipientStatus::Sent);
    assert_eq!(rec(&s, 2).status, RecipientStatus::Created);
}

#[test]
fn carbon_copy_does_not_hold_routing() {
    let s = sent(vec![cc(1, 1), signer(2, 2)]);
    assert_eq!(s.current_routing_order, Some(2));
    assert_eq!(rec(&s, 1).status, RecipientStatus::Sent);
    assert_eq!(rec(&s, 1).status_times.sent, Some(t(0)));
    assert_eq!(rec(&s, 2).status, RecipientStatus::Sent);
}

#[test]
fn completing_an_order_activates_the_next() {
    let s = sent(vec![signer(1, 1), signer(2, 2), cc(3, 3)]);
    // Signing needs the recipient to have opened the envelope first.
    assert_eq!(
        err(&s, Action::Completed { recipient_id: 1 }),
        TransitionError::InvalidStatus
    );
    let s = step(&s, Action::Delivered { recipient_id: 1 }, 1);
    assert_eq!(s.status, EnvelopeStatus::Delivered);
    assert_eq!(s.status_times.delivered, Some(t(1)));
    assert_eq!(rec(&s, 1).status_times.delivered, Some(t(1)));
    let s = step(&s, Action::Completed { recipient_id: 1 }, 2);
    assert_eq!(rec(&s, 1).status, RecipientStatus::Completed);
    assert_eq!(rec(&s, 1).status_times.completed, Some(t(2)));
    assert_eq!(s.current_routing_order, Some(2));
    assert_eq!(rec(&s, 2).status, RecipientStatus::Sent);
    assert_eq!(rec(&s, 2).status_times.sent, Some(t(2)));
    assert_eq!(rec(&s, 3).status, RecipientStatus::Created);
    assert_eq!(s.status, EnvelopeStatus::Delivered);
    // A recipient not yet reached cannot open it.
    let fresh = sent(vec![signer(1, 1), signer(2, 2)]);
    assert_eq!(
        err(&fresh, Action::Delivered { recipient_id: 2 }),
        TransitionError::InvalidStatus
    );
}

#[test]
fn certified_delivery_completes_on_view() {
    let s = sent(vec![certified(1, 1), signer(2, 2)]);
    let s = step(&s, Action::Delivered { recipient_id: 1 }, 3);
    let r = rec(&s, 1);
    assert_eq!(r.status, RecipientStatus::Completed);
    assert_eq!(r.status_times.delivered, Some(t(3)));
    assert_eq!(r.status_times.completed, Some(t(3)));
    assert_eq!(s.status, EnvelopeStatus::Delivered);
    assert_eq!(s.current_routing_order, Some(2));
    assert_eq!(rec(&s, 2).status, RecipientStatus::Sent);
    // A carbon copy cannot open and act.
    let with_copy = sent(vec![cc(1, 1), signer(2, 1)]);
    assert_eq!(
        err(&with_copy, Action::Delivered { recipient_id: 1 }),
        TransitionError::InvalidStatus
    );
}

#[test]
fn envelope_completes_and_carbon_copies_complete() {
    let s = sent(vec![signer(1, 1), cc(2, 1), cc(3, 2)]);
    assert_eq!(rec(&s, 2).status, RecipientStatus::Sent);
    assert_eq!(rec(&s, 3).status, RecipientStatus::Created);
    let s = step(&s, Action::Delivered { recipient_id: 1 }, 1);
    let tr = apply(&s, &Action::Completed { recipient_id: 1 }, t(4)).unwrap();
    let s = &tr.state;
    assert_eq!(s.status, EnvelopeStatus::Completed);
    assert_eq!(s.status_times.completed, Some(t(4)));
    for id in [2, 3] {
        assert_eq!(rec(s, id).status, RecipientStatus::Completed);
        assert_eq!(rec(s, id).status_times.completed, Some(t(4)));
    }
    assert_eq!(rec(s, 2).status_times.sent, Some(t(0)));
    assert_eq!(rec(s, 3).status_times.sent, Some(t(4)));
    assert_eq!(audit_actions(&tr.effects), vec!["completed"]);
    // Certified delivery alone completes the envelope on view.
    let c = sent(vec![certified(1, 1)]);
    let c = step(&c, Action::Delivered { recipient_id: 1 }, 2);
    assert_eq!(c.status, EnvelopeStatus::Completed);
}

#[test]
fn void_needs_reason() {
    let s = sent(vec![signer(1, 1)]);
    for reason in ["", "   ", "\t\n"] {
        assert_eq!(
            err(
                &s,
                Action::Void {
                    reason: reason.to_owned()
                }
            ),
            TransitionError::VoidedReasonRequired
        );
    }
    let tr = apply(
        &s,
        &Action::Void {
            reason: "Terms changed".to_owned(),
        },
        t(6),
    )
    .unwrap();
    assert_eq!(tr.state.status, EnvelopeStatus::Voided);
    assert_eq!(tr.state.status_times.voided, Some(t(6)));
    assert_eq!(tr.state.voided_reason.as_deref(), Some("Terms changed"));
    assert_eq!(audit_actions(&tr.effects), vec!["void"]);
}

#[test]
fn void_only_sent_or_delivered() {
    let void = || Action::Void {
        reason: "No longer needed".to_owned(),
    };
    let draft = EnvelopeState::draft(true, vec![signer(1, 1)]);
    let s = sent(vec![signer(1, 1), signer(2, 2)]);
    let delivered = step(&s, Action::Delivered { recipient_id: 1 }, 1);
    assert_eq!(delivered.status, EnvelopeStatus::Delivered);
    assert!(apply(&s, &void(), t(2)).is_ok());
    assert!(apply(&delivered, &void(), t(2)).is_ok());

    let single = sent(vec![signer(1, 1)]);
    let single = step(&single, Action::Delivered { recipient_id: 1 }, 1);
    let completed = step(&single, Action::Completed { recipient_id: 1 }, 2);
    assert_eq!(completed.status, EnvelopeStatus::Completed);
    let declined = step(&single, Action::Declined { recipient_id: 1 }, 2);
    assert_eq!(declined.status, EnvelopeStatus::Declined);
    let voided = step(&s, void(), 2);
    assert_eq!(voided.status, EnvelopeStatus::Voided);

    for state in [&draft, &completed, &declined, &voided] {
        assert_eq!(
            err(state, void()),
            TransitionError::CannotVoidInvalidState,
            "status {:?}",
            state.status
        );
    }
}

#[test]
fn resend_keeps_state_and_audits() {
    let s = sent(vec![signer(1, 1), signer(2, 2)]);
    let tr = apply(&s, &Action::Resend, t(7)).unwrap();
    assert_eq!(tr.state, s);
    assert_eq!(audit_actions(&tr.effects), vec!["resend"]);
    assert_eq!(tr.effects.len(), 1);
    let draft = EnvelopeState::draft(true, vec![signer(1, 1)]);
    assert_eq!(err(&draft, Action::Resend), TransitionError::InvalidStatus);
}

#[test]
fn change_after_send_only_unacted() {
    let s = sent(vec![signer(1, 1), signer(2, 2)]);
    let s = step(&s, Action::Delivered { recipient_id: 1 }, 1);
    // Recipient 1 has opened: no longer unacted.
    assert_eq!(
        err(
            &s,
            Action::ChangeRecipient {
                recipient_id: 1,
                routing_order: Some(3)
            }
        ),
        TransitionError::InvalidStatus
    );
    // Recipient 2 is still `created`.
    let changed = step(
        &s,
        Action::ChangeRecipient {
            recipient_id: 2,
            routing_order: Some(3),
        },
        2,
    );
    assert_eq!(rec(&changed, 2).routing_order, 3);
    assert_eq!(rec(&changed, 2).status, RecipientStatus::Created);
    assert_eq!(
        err(
            &s,
            Action::ChangeRecipient {
                recipient_id: 9,
                routing_order: None
            }
        ),
        TransitionError::RecipientNotFound
    );
    // A `sent` recipient moved past the current order waits for it again.
    let both = sent(vec![signer(1, 1), signer(2, 1)]);
    let moved = step(
        &both,
        Action::ChangeRecipient {
            recipient_id: 2,
            routing_order: Some(2),
        },
        3,
    );
    assert_eq!(moved.current_routing_order, Some(1));
    assert_eq!(rec(&moved, 2).status, RecipientStatus::Created);
    assert_eq!(rec(&moved, 2).status_times.sent, None);
    // A final envelope refuses every change.
    let one = sent(vec![signer(1, 1)]);
    let one = step(&one, Action::Delivered { recipient_id: 1 }, 1);
    let done = step(&one, Action::Completed { recipient_id: 1 }, 2);
    assert_eq!(
        err(
            &done,
            Action::ChangeRecipient {
                recipient_id: 1,
                routing_order: None
            }
        ),
        TransitionError::InvalidStatus
    );
    // A draft changes freely.
    let draft = EnvelopeState::draft(true, vec![signer(1, 1)]);
    let draft = step(
        &draft,
        Action::ChangeRecipient {
            recipient_id: 1,
            routing_order: Some(4),
        },
        1,
    );
    assert_eq!(rec(&draft, 1).routing_order, 4);
    assert_eq!(rec(&draft, 1).status, RecipientStatus::Created);
}

#[test]
fn add_at_current_order_activates() {
    let s = sent(vec![signer(1, 1), signer(2, 2)]);
    let s = step(&s, Action::AddRecipient(signer(3, 1)), 1);
    assert_eq!(rec(&s, 3).status, RecipientStatus::Sent);
    assert_eq!(rec(&s, 3).status_times.sent, Some(t(1)));
    let s = step(&s, Action::AddRecipient(cc(4, 1)), 2);
    assert_eq!(rec(&s, 4).status, RecipientStatus::Sent);
    let s = step(&s, Action::AddRecipient(signer(5, 3)), 3);
    assert_eq!(rec(&s, 5).status, RecipientStatus::Created);
    assert_eq!(s.current_routing_order, Some(1));
    // Whatever status the caller passes, a new recipient starts unacted.
    let mut claimed_done = signer(6, 3);
    claimed_done.status = RecipientStatus::Completed;
    let s = step(&s, Action::AddRecipient(claimed_done), 4);
    assert_eq!(rec(&s, 6).status, RecipientStatus::Created);
    assert_eq!(
        err(&s, Action::AddRecipient(signer(1, 1))),
        TransitionError::DuplicateRecipientId
    );
    let voided = step(
        &s,
        Action::Void {
            reason: "x".to_owned(),
        },
        5,
    );
    assert_eq!(
        err(&voided, Action::AddRecipient(signer(7, 1))),
        TransitionError::InvalidStatus
    );
    // On a draft nothing is activated.
    let draft = EnvelopeState::draft(true, vec![]);
    let draft = step(&draft, Action::AddRecipient(signer(1, 1)), 1);
    assert_eq!(rec(&draft, 1).status, RecipientStatus::Created);
    assert_eq!(draft.current_routing_order, None);
}

#[test]
fn remove_last_actor_refused() {
    let s = sent(vec![signer(1, 1), cc(2, 1)]);
    assert_eq!(
        err(&s, Action::RemoveRecipient { recipient_id: 1 }),
        TransitionError::Incomplete
    );
    // An actor who has completed no longer counts.
    let s = sent(vec![signer(1, 1), signer(2, 2)]);
    let s = step(&s, Action::Delivered { recipient_id: 1 }, 1);
    let s = step(&s, Action::Completed { recipient_id: 1 }, 2);
    assert_eq!(
        err(&s, Action::RemoveRecipient { recipient_id: 2 }),
        TransitionError::Incomplete
    );
    // The carbon copy may go.
    let s = sent(vec![signer(1, 1), cc(2, 1)]);
    assert!(apply(&s, &Action::RemoveRecipient { recipient_id: 2 }, t(1)).is_ok());
}

#[test]
fn remove_unacted_after_send_allowed() {
    let s = sent(vec![signer(1, 1), signer(2, 1), signer(3, 2)]);
    let tr = apply(&s, &Action::RemoveRecipient { recipient_id: 2 }, t(1)).unwrap();
    assert!(tr.state.recipients.iter().all(|r| r.recipient_id != 2));
    assert_eq!(audit_actions(&tr.effects), vec!["remove_recipient"]);
    let s = step(&tr.state, Action::RemoveRecipient { recipient_id: 3 }, 2);
    assert_eq!(s.recipients.len(), 1);
    // An opened recipient stays.
    let opened = sent(vec![signer(1, 1), signer(2, 1)]);
    let opened = step(&opened, Action::Delivered { recipient_id: 1 }, 1);
    assert_eq!(
        err(&opened, Action::RemoveRecipient { recipient_id: 1 }),
        TransitionError::InvalidStatus
    );
    assert_eq!(
        err(&opened, Action::RemoveRecipient { recipient_id: 9 }),
        TransitionError::RecipientNotFound
    );
    // Removing the current order's only actor moves routing on.
    let two = sent(vec![signer(1, 1), signer(2, 2)]);
    let two = step(&two, Action::RemoveRecipient { recipient_id: 1 }, 3);
    assert_eq!(two.current_routing_order, Some(2));
    assert_eq!(rec(&two, 2).status, RecipientStatus::Sent);
    assert_eq!(rec(&two, 2).status_times.sent, Some(t(3)));
}

#[test]
fn decline_ends_envelope() {
    let s = sent(vec![signer(1, 1), signer(2, 2)]);
    let s = step(&s, Action::Delivered { recipient_id: 1 }, 1);
    let tr = apply(&s, &Action::Declined { recipient_id: 1 }, t(2)).unwrap();
    let s = &tr.state;
    assert_eq!(s.status, EnvelopeStatus::Declined);
    assert_eq!(s.status_times.declined, Some(t(2)));
    assert_eq!(rec(s, 1).status, RecipientStatus::Declined);
    assert_eq!(rec(s, 1).status_times.declined, Some(t(2)));
    assert_eq!(rec(s, 2).status, RecipientStatus::Created);
    assert_eq!(audit_actions(&tr.effects), vec!["declined"]);
    assert_eq!(
        err(s, Action::Delivered { recipient_id: 2 }),
        TransitionError::InvalidStatus
    );
    assert_eq!(err(s, Action::Resend), TransitionError::InvalidStatus);
    assert_eq!(
        err(s, Action::AddRecipient(signer(3, 1))),
        TransitionError::InvalidStatus
    );
}

#[test]
fn each_action_audits_once() {
    let draft = EnvelopeState::draft(true, vec![signer(1, 1), signer(2, 2), cc(3, 1)]);
    let s = sent(vec![signer(1, 1), signer(2, 2), cc(3, 1)]);
    let opened = step(&s, Action::Delivered { recipient_id: 1 }, 1);
    let cases: Vec<(&EnvelopeState, Action, &str)> = vec![
        (&draft, Action::Send, "send"),
        (
            &s,
            Action::Void {
                reason: "r".to_owned(),
            },
            "void",
        ),
        (&s, Action::Resend, "resend"),
        (&s, Action::AddRecipient(signer(4, 1)), "add_recipient"),
        (&draft, Action::AddRecipient(cc(4, 1)), "add_recipient"),
        (
            &s,
            Action::ChangeRecipient {
                recipient_id: 2,
                routing_order: Some(3),
            },
            "change_recipient",
        ),
        (
            &s,
            Action::RemoveRecipient { recipient_id: 3 },
            "remove_recipient",
        ),
        (
            &draft,
            Action::RemoveRecipient { recipient_id: 1 },
            "remove_recipient",
        ),
        (&s, Action::Delivered { recipient_id: 1 }, "delivered"),
        (&opened, Action::Completed { recipient_id: 1 }, "completed"),
        (&opened, Action::Declined { recipient_id: 1 }, "declined"),
    ];
    for (state, action, name) in cases {
        let tr = apply(state, &action, t(2)).unwrap();
        assert_eq!(audit_actions(&tr.effects), vec![name], "{action:?}");
        match &tr.effects[0] {
            Effect::Audit { action: a, details } => {
                assert_eq!(*a, name);
                // Details name recipients by numeric ID only.
                if let Some(id) = details.get("recipient_id") {
                    assert!(caller_id(id).is_ok(), "{action:?}: {id}");
                }
            }
            other => panic!("{action:?}: {other:?}"),
        }
    }
}

#[test]
fn bin_draft_refuses_all_but_move() {
    let draft = EnvelopeState::draft(true, vec![signer(1, 1)]);
    let tr = apply(&draft, &Action::Move(Folder::RecycleBin), t(1)).unwrap();
    let binned = tr.state;
    assert_eq!(binned.folder, Folder::RecycleBin);
    assert_eq!(binned.deleted_at, Some(t(1)));
    assert_eq!(binned.status, EnvelopeStatus::Created);
    let refused = [
        Action::Send,
        Action::Void {
            reason: "r".to_owned(),
        },
        Action::Resend,
        Action::AddRecipient(signer(2, 1)),
        Action::ChangeRecipient {
            recipient_id: 1,
            routing_order: Some(2),
        },
        Action::RemoveRecipient { recipient_id: 1 },
        Action::Delivered { recipient_id: 1 },
        Action::Completed { recipient_id: 1 },
        Action::Declined { recipient_id: 1 },
    ];
    for action in refused {
        assert_eq!(
            err(&binned, action.clone()),
            TransitionError::InvalidStatus,
            "{action:?}"
        );
    }
    let restored = step(&binned, Action::Move(Folder::SentItems), 2);
    assert_eq!(restored.folder, Folder::Draft);
    assert_eq!(restored.deleted_at, None);
    assert!(apply(&restored, &Action::Send, t(3)).is_ok());
}

#[test]
fn adding_below_current_order_returns_waiting_recipients() {
    let s = sent(vec![signer(1, 1), signer(2, 2)]);
    let s = step(&s, Action::Delivered { recipient_id: 1 }, 1);
    let s = step(&s, Action::Completed { recipient_id: 1 }, 2);
    assert_eq!(s.current_routing_order, Some(2));
    assert_eq!(rec(&s, 2).status, RecipientStatus::Sent);
    let s = step(&s, Action::AddRecipient(signer(3, 1)), 3);
    assert_eq!(s.current_routing_order, Some(1));
    assert_eq!(rec(&s, 3).status, RecipientStatus::Sent);
    assert_eq!(rec(&s, 3).status_times.sent, Some(t(3)));
    assert_eq!(rec(&s, 2).status, RecipientStatus::Created);
    assert_eq!(rec(&s, 2).status_times.sent, None);
    assert_eq!(
        err(&s, Action::Delivered { recipient_id: 2 }),
        TransitionError::InvalidStatus
    );
    // The same through a change that lowers the order.
    let s = sent(vec![signer(1, 1), signer(2, 2), signer(3, 3)]);
    let s = step(&s, Action::Delivered { recipient_id: 1 }, 1);
    let s = step(&s, Action::Completed { recipient_id: 1 }, 2);
    let s = step(
        &s,
        Action::ChangeRecipient {
            recipient_id: 3,
            routing_order: Some(1),
        },
        3,
    );
    assert_eq!(s.current_routing_order, Some(1));
    assert_eq!(rec(&s, 3).status, RecipientStatus::Sent);
    assert_eq!(rec(&s, 2).status, RecipientStatus::Created);
    assert_eq!(rec(&s, 2).status_times.sent, None);
}

#[test]
fn lowering_below_a_delivered_recipient_refused() {
    let s = sent(vec![signer(1, 1), signer(2, 2)]);
    let s = step(&s, Action::Delivered { recipient_id: 1 }, 1);
    let s = step(&s, Action::Completed { recipient_id: 1 }, 2);
    let s = step(&s, Action::Delivered { recipient_id: 2 }, 3);
    assert_eq!(
        err(&s, Action::AddRecipient(signer(3, 1))),
        TransitionError::InvalidStatus
    );
    assert_eq!(
        err(&s, Action::AddRecipient(cc(3, 1))),
        TransitionError::InvalidStatus
    );
    let added = step(&s, Action::AddRecipient(signer(3, 2)), 4);
    assert_eq!(rec(&added, 3).status, RecipientStatus::Sent);
    assert_eq!(rec(&added, 2).status, RecipientStatus::Delivered);
    assert_eq!(added.current_routing_order, Some(2));

    let s = sent(vec![signer(1, 1), signer(2, 2), signer(3, 3)]);
    let s = step(&s, Action::Delivered { recipient_id: 1 }, 1);
    let s = step(&s, Action::Completed { recipient_id: 1 }, 2);
    let s = step(&s, Action::Delivered { recipient_id: 2 }, 3);
    // Recipient 3 is `created`.
    assert_eq!(
        err(
            &s,
            Action::ChangeRecipient {
                recipient_id: 3,
                routing_order: Some(1)
            }
        ),
        TransitionError::InvalidStatus
    );
    let moved = step(
        &s,
        Action::ChangeRecipient {
            recipient_id: 3,
            routing_order: Some(2),
        },
        4,
    );
    assert_eq!(rec(&moved, 3).status, RecipientStatus::Sent);
    // A `sent` recipient beside the delivered one may not move below it.
    let s = sent(vec![signer(1, 1), signer(2, 2), signer(3, 2)]);
    let s = step(&s, Action::Delivered { recipient_id: 1 }, 1);
    let s = step(&s, Action::Completed { recipient_id: 1 }, 2);
    let s = step(&s, Action::Delivered { recipient_id: 2 }, 3);
    assert_eq!(rec(&s, 3).status, RecipientStatus::Sent);
    assert_eq!(
        err(
            &s,
            Action::ChangeRecipient {
                recipient_id: 3,
                routing_order: Some(1)
            }
        ),
        TransitionError::InvalidStatus
    );
}

#[test]
fn void_audit_omits_reason() {
    let reason = "Ann Example <ann@example.test> asked";
    let s = sent(vec![signer(1, 1)]);
    let tr = apply(
        &s,
        &Action::Void {
            reason: reason.to_owned(),
        },
        t(1),
    )
    .unwrap();
    assert_eq!(tr.state.voided_reason.as_deref(), Some(reason));
    for e in &tr.effects {
        if let Effect::Audit { details, .. } = e {
            for (k, v) in details {
                assert!(
                    !v.contains("Ann") && !v.contains("example.test"),
                    "{k}: {v}"
                );
            }
        }
    }
    // Nor the fixed reason of a move to the bin.
    let tr = apply(&s, &Action::Move(Folder::RecycleBin), t(1)).unwrap();
    for e in &tr.effects {
        if let Effect::Audit { details, .. } = e {
            assert!(details.values().all(|v| !v.contains("Deleted by sender")));
        }
    }
}

#[test]
fn move_sent_to_bin_voids_first() {
    let s = sent(vec![signer(1, 1), signer(2, 2)]);
    let delivered = step(&s, Action::Delivered { recipient_id: 1 }, 1);
    for state in [&s, &delivered] {
        let tr = apply(state, &Action::Move(Folder::RecycleBin), t(4)).unwrap();
        let n = &tr.state;
        assert_eq!(n.status, EnvelopeStatus::Voided);
        assert_eq!(n.voided_reason.as_deref(), Some("Deleted by sender"));
        assert_eq!(n.status_times.voided, Some(t(4)));
        assert_eq!(n.folder, Folder::RecycleBin);
        assert_eq!(n.deleted_at, Some(t(4)));
        assert_eq!(audit_actions(&tr.effects), vec!["void", "move"]);
        assert!(
            !tr.effects
                .iter()
                .any(|e| matches!(e, Effect::SchedulePurge { .. })),
            "no purge for a sent envelope"
        );
    }
}

#[test]
fn restore_voided_stays_voided() {
    let s = sent(vec![signer(1, 1)]);
    let voided = step(
        &s,
        Action::Void {
            reason: "r".to_owned(),
        },
        1,
    );
    let tr = apply(&voided, &Action::Move(Folder::RecycleBin), t(2)).unwrap();
    assert_eq!(audit_actions(&tr.effects), vec!["move"]);
    assert_eq!(tr.effects.len(), 1);
    let binned = tr.state;
    assert_eq!(binned.deleted_at, Some(t(2)));
    let tr = apply(&binned, &Action::Move(Folder::SentItems), t(3)).unwrap();
    assert_eq!(tr.state.status, EnvelopeStatus::Voided);
    assert_eq!(tr.state.folder, Folder::SentItems);
    assert_eq!(tr.state.deleted_at, None);
    assert_eq!(audit_actions(&tr.effects), vec!["move"]);
    // Restored to the inbox instead.
    let inbox = step(&binned, Action::Move(Folder::Inbox), 3);
    assert_eq!(inbox.folder, Folder::Inbox);
    assert_eq!(inbox.status, EnvelopeStatus::Voided);
    assert_eq!(inbox.deleted_at, None);
}

#[test]
fn other_moves_refused() {
    let draft = EnvelopeState::draft(true, vec![signer(1, 1)]);
    let s = sent(vec![signer(1, 1)]);
    assert_eq!(
        err(&s, Action::Move(Folder::Inbox)),
        TransitionError::BadMove
    );
    assert_eq!(
        err(&draft, Action::Move(Folder::SentItems)),
        TransitionError::BadMove
    );
    assert_eq!(
        err(&draft, Action::Move(Folder::Inbox)),
        TransitionError::BadMove
    );
    // An envelope restored to the inbox cannot then go to sentitems.
    let binned = step(&s, Action::Move(Folder::RecycleBin), 1);
    let inbox = step(&binned, Action::Move(Folder::Inbox), 2);
    assert_eq!(
        err(&inbox, Action::Move(Folder::SentItems)),
        TransitionError::BadMove
    );
}

#[test]
fn move_to_draft_refused() {
    let draft = EnvelopeState::draft(true, vec![signer(1, 1)]);
    let s = sent(vec![signer(1, 1)]);
    let binned_draft = step(&draft, Action::Move(Folder::RecycleBin), 1);
    let binned_sent = step(&s, Action::Move(Folder::RecycleBin), 1);
    for state in [&draft, &s, &binned_draft, &binned_sent] {
        assert_eq!(
            err(state, Action::Move(Folder::Draft)),
            TransitionError::BadMove,
            "folder {:?}",
            state.folder
        );
    }
}

#[test]
fn move_to_same_folder_is_no_op() {
    let s = sent(vec![signer(1, 1)]);
    let tr = apply(&s, &Action::Move(Folder::SentItems), t(1)).unwrap();
    assert_eq!(tr.state, s);
    assert!(tr.effects.is_empty());
    let draft = EnvelopeState::draft(true, vec![signer(1, 1)]);
    let binned = step(&draft, Action::Move(Folder::RecycleBin), 1);
    let tr = apply(&binned, &Action::Move(Folder::RecycleBin), t(5)).unwrap();
    assert_eq!(tr.state, binned);
    assert_eq!(tr.state.deleted_at, Some(t(1)));
    assert!(tr.effects.is_empty());
}

#[test]
fn schedule_purge_only_for_drafts() {
    let draft = EnvelopeState::draft(true, vec![signer(1, 1)]);
    let tr = apply(&draft, &Action::Move(Folder::RecycleBin), t(1)).unwrap();
    assert_eq!(audit_actions(&tr.effects), vec!["move"]);
    let purges: Vec<&Effect> = tr
        .effects
        .iter()
        .filter(|e| matches!(e, Effect::SchedulePurge { .. }))
        .collect();
    assert_eq!(purges, vec![&Effect::SchedulePurge { deleted_at: t(1) }]);

    let one = sent(vec![signer(1, 1)]);
    let one = step(&one, Action::Delivered { recipient_id: 1 }, 1);
    let completed = step(&one, Action::Completed { recipient_id: 1 }, 2);
    let declined = step(&one, Action::Declined { recipient_id: 1 }, 2);
    let s = sent(vec![signer(1, 1)]);
    for state in [&completed, &declined, &s] {
        let tr = apply(state, &Action::Move(Folder::RecycleBin), t(3)).unwrap();
        assert!(
            !tr.effects
                .iter()
                .any(|e| matches!(e, Effect::SchedulePurge { .. })),
            "status {:?}",
            state.status
        );
        assert_eq!(tr.state.deleted_at, Some(t(3)));
    }
    let hidden = step(&completed, Action::Move(Folder::RecycleBin), 3);
    assert_eq!(hidden.status, EnvelopeStatus::Completed);
}

#[test]
fn move_draft_to_bin_schedules_purge() {
    let draft = EnvelopeState::draft(true, vec![signer(1, 1)]);
    let tr = apply(&draft, &Action::Move(Folder::RecycleBin), t(7)).unwrap();
    assert_eq!(tr.state.status, EnvelopeStatus::Created);
    assert_eq!(tr.state.folder, Folder::RecycleBin);
    assert_eq!(tr.state.deleted_at, Some(t(7)));
    assert_eq!(tr.effects.len(), 2);
    match &tr.effects[0] {
        Effect::Audit { action, details } => {
            assert_eq!(*action, "move");
            assert_eq!(details.get("from").map(String::as_str), Some("draft"));
            assert_eq!(details.get("to").map(String::as_str), Some("recyclebin"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(tr.effects[1], Effect::SchedulePurge { deleted_at: t(7) });
}

#[test]
fn move_completed_to_bin_only_hides() {
    let one = sent(vec![signer(1, 1), cc(2, 1)]);
    let one = step(&one, Action::Delivered { recipient_id: 1 }, 1);
    let completed = step(&one, Action::Completed { recipient_id: 1 }, 2);
    let tr = apply(&completed, &Action::Move(Folder::RecycleBin), t(3)).unwrap();
    let hidden = &tr.state;
    assert_eq!(hidden.folder, Folder::RecycleBin);
    assert_eq!(hidden.deleted_at, Some(t(3)));
    // Nothing else changes.
    assert_eq!(
        EnvelopeState {
            folder: completed.folder,
            deleted_at: completed.deleted_at,
            ..hidden.clone()
        },
        completed
    );
    assert_eq!(audit_actions(&tr.effects), vec!["move"]);
    assert_eq!(tr.effects.len(), 1);
    // A completed envelope restored from the bin goes where it is sent.
    let back = step(hidden, Action::Move(Folder::SentItems), 4);
    assert_eq!(back, completed);
}

#[test]
fn restore_draft_returns_to_draft() {
    let draft = EnvelopeState::draft(true, vec![signer(1, 1)]);
    let binned = step(&draft, Action::Move(Folder::RecycleBin), 1);
    for target in [Folder::SentItems, Folder::Inbox] {
        let tr = apply(&binned, &Action::Move(target), t(2)).unwrap();
        assert_eq!(tr.state.folder, Folder::Draft);
        assert_eq!(tr.state.deleted_at, None);
        assert_eq!(tr.state.status, EnvelopeStatus::Created);
        assert_eq!(tr.state, draft);
        assert_eq!(audit_actions(&tr.effects), vec!["move"]);
        assert_eq!(tr.effects.len(), 1, "no purge on a restore");
        match &tr.effects[0] {
            Effect::Audit { details, .. } => {
                assert_eq!(details.get("to").map(String::as_str), Some("draft"));
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn draft_resets_given_recipient_status() {
    let mut done = signer(1, 1);
    done.status = RecipientStatus::Completed;
    done.status_times.completed = Some(t(0));
    let draft = EnvelopeState::draft(true, vec![done]);
    assert_eq!(rec(&draft, 1).status, RecipientStatus::Created);
    assert_eq!(rec(&draft, 1).status_times.completed, None);
    let s = step(&draft, Action::Send, 1);
    assert_eq!(s.status, EnvelopeStatus::Sent);
    assert_eq!(rec(&s, 1).status, RecipientStatus::Sent);
    assert_eq!(s.current_routing_order, Some(1));
}

#[test]
fn document_debug_hides_bytes() {
    let doc = Document {
        document_id: 1,
        name: "contract.pdf".to_owned(),
        file_extension: "pdf".to_owned(),
        order: 1,
        bytes: b"%PDF-1.7 hidden-content".to_vec(),
    };
    let text = format!("{doc:?}");
    assert!(!text.contains("hidden-content"), "{text}");
    assert!(!text.contains("37, 80, 68, 70"), "{text}");
    assert!(text.contains("23"), "{text}");
}
