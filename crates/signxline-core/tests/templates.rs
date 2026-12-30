//! Plan 2.1: a template on the envelope model. It is never sent or signed,
//! its recipients are roles unique byte for byte, and it may only move to and
//! from the recycle bin (spec §2.1, §4).

use signxline_core::envelope::{
    Action, EnvelopeKind, EnvelopeState, Folder, RecipientKind, RecipientState, TransitionError,
    apply, apply_after_failure, check_role,
};
use time::OffsetDateTime;

fn now() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap()
}

fn role(id: u32, role_name: &str) -> RecipientState {
    let mut r = RecipientState::new(id, RecipientKind::Signer, Some(1));
    r.role_name = Some(role_name.to_owned());
    r
}

fn template() -> EnvelopeState {
    EnvelopeState::template(true, vec![role(1, "Signer 1"), role(2, "Signer 2")])
}

#[test]
fn a_draft_is_an_envelope_and_a_template_is_not() {
    let draft = EnvelopeState::draft(true, vec![]);
    assert_eq!(draft.kind, EnvelopeKind::Envelope);
    let tpl = template();
    assert_eq!(tpl.kind, EnvelopeKind::Template);
    assert_eq!(tpl.status.as_str(), "created");
}

#[test]
fn a_template_is_never_sent() {
    let tpl = template();
    assert_eq!(
        apply(&tpl, &Action::Send, now()).unwrap_err(),
        TransitionError::InvalidStatus
    );
}

#[test]
fn a_template_is_never_voided_or_resent() {
    let tpl = template();
    for action in [
        Action::Void {
            reason: "no".to_owned(),
        },
        Action::Resend,
    ] {
        assert_eq!(
            apply(&tpl, &action, now()).unwrap_err(),
            TransitionError::InvalidStatus
        );
    }
}

#[test]
fn a_template_is_never_signed_or_completed() {
    let tpl = template();
    for action in [
        Action::Delivered { recipient_id: 1 },
        Action::Completed { recipient_id: 1 },
        Action::Declined { recipient_id: 1 },
        Action::Finalize,
        Action::AuthenticationFailed { recipient_id: 1 },
    ] {
        assert_eq!(
            apply(&tpl, &action, now()).unwrap_err(),
            TransitionError::InvalidStatus
        );
    }
}

#[test]
fn a_failed_workflow_cannot_void_or_move_a_template() {
    let tpl = template();
    assert_eq!(
        apply_after_failure(
            &tpl,
            &Action::Void {
                reason: "no".to_owned()
            },
            now()
        )
        .unwrap_err(),
        TransitionError::InvalidStatus
    );
    // A template has no workflow to fail; a move it allows still works.
    assert!(apply_after_failure(&tpl, &Action::Move(Folder::RecycleBin), now()).is_ok());
}

#[test]
fn a_template_takes_roles_and_gives_them_up() {
    let tpl = template();
    let next = apply(&tpl, &Action::AddRecipient(role(3, "Witness")), now()).unwrap();
    assert_eq!(next.state.recipients.len(), 3);
    let next = apply(
        &next.state,
        &Action::ChangeRecipient {
            recipient_id: 3,
            routing_order: Some(2),
        },
        now(),
    )
    .unwrap();
    assert_eq!(next.state.recipients[2].routing_order, 2);
    let next = apply(
        &next.state,
        &Action::RemoveRecipient { recipient_id: 3 },
        now(),
    )
    .unwrap();
    assert_eq!(next.state.recipients.len(), 2);
}

#[test]
fn a_template_role_needs_a_name() {
    let tpl = template();
    let mut unnamed = RecipientState::new(3, RecipientKind::Signer, Some(1));
    unnamed.role_name = None;
    assert_eq!(
        apply(&tpl, &Action::AddRecipient(unnamed), now()).unwrap_err(),
        TransitionError::RoleNameRequired
    );
    let mut blank = RecipientState::new(3, RecipientKind::Signer, Some(1));
    blank.role_name = Some("  ".to_owned());
    assert_eq!(
        apply(&tpl, &Action::AddRecipient(blank), now()).unwrap_err(),
        TransitionError::RoleNameRequired
    );
}

#[test]
fn a_template_role_is_unique_byte_for_byte() {
    let tpl = template();
    assert_eq!(
        apply(&tpl, &Action::AddRecipient(role(3, "Signer 1")), now()).unwrap_err(),
        TransitionError::DuplicateRoleName
    );
    // The case of a role name is its own: byte for byte.
    let next = apply(&tpl, &Action::AddRecipient(role(3, "signer 1")), now()).unwrap();
    assert_eq!(next.state.recipients.len(), 3);
}

#[test]
fn a_role_may_keep_its_own_name() {
    let tpl = template();
    assert_eq!(
        check_role(&tpl.recipients, Some(1), Some("Signer 1")),
        Ok(())
    );
    assert_eq!(
        check_role(&tpl.recipients, Some(1), Some("Signer 2")),
        Err(TransitionError::DuplicateRoleName)
    );
    assert_eq!(
        check_role(&tpl.recipients, Some(3), Some("Signer 1")),
        Err(TransitionError::DuplicateRoleName)
    );
    assert_eq!(
        check_role(&tpl.recipients, Some(1), None),
        Err(TransitionError::RoleNameRequired)
    );
}

#[test]
fn a_draft_keeps_its_roles_unchecked() {
    // The role rules are a template's: a draft recipient has none.
    let draft = EnvelopeState::draft(
        true,
        vec![
            RecipientState::new(1, RecipientKind::Signer, Some(1)),
            RecipientState::new(2, RecipientKind::Signer, Some(1)),
        ],
    );
    let next = apply(
        &draft,
        &Action::AddRecipient(RecipientState::new(3, RecipientKind::Signer, Some(1))),
        now(),
    )
    .unwrap();
    assert_eq!(next.state.recipients.len(), 3);
}

#[test]
fn a_template_moves_to_and_from_the_recycle_bin() {
    let tpl = template();
    let binned = apply(&tpl, &Action::Move(Folder::RecycleBin), now()).unwrap();
    assert_eq!(binned.state.folder, Folder::RecycleBin);
    // In the bin a template is read-only, as a draft is (spec §8.5).
    assert_eq!(
        apply(
            &binned.state,
            &Action::AddRecipient(role(3, "Witness")),
            now()
        )
        .unwrap_err(),
        TransitionError::InvalidStatus
    );
    let restored = apply(&binned.state, &Action::Move(Folder::Inbox), now()).unwrap();
    assert_eq!(restored.state.folder, Folder::Draft);
    assert_eq!(restored.state.status.as_str(), "created");
}

#[test]
fn a_template_moves_nowhere_else() {
    let tpl = template();
    for folder in [Folder::SentItems, Folder::Inbox] {
        assert_eq!(
            apply(&tpl, &Action::Move(folder), now()).unwrap_err(),
            TransitionError::InvalidStatus
        );
    }
}

#[test]
fn template_required_round_trips_on_the_state() {
    let mut r = role(1, "Signer 1");
    r.template_required = Some(true);
    let tpl = EnvelopeState::template(true, vec![r]);
    assert_eq!(tpl.recipients[0].template_required, Some(true));
    assert_eq!(tpl.recipients[0].role_name.as_deref(), Some("Signer 1"));
    // A draft's recipient has neither field set.
    let d = RecipientState::new(1, RecipientKind::Signer, None);
    assert_eq!(d.role_name, None);
    assert_eq!(d.template_required, None);
}
