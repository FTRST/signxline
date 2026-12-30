use signxline_core::RecipientIdGuid;
use signxline_core::envelope::{
    Action, EnvelopeState, EnvelopeStatus, Folder, RecipientKind, RecipientState, RecipientStatus,
    apply,
};
use signxline_core::mail::{Mail, MailKind, MailRecipient, MailSide, MailTo, mails};
use time::OffsetDateTime;
use uuid::Uuid;

fn t(s: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_800_000_000 + s).unwrap()
}

fn signer(id: u32, order: u32) -> RecipientState {
    RecipientState::new(id, RecipientKind::Signer, Some(order))
}

fn cc(id: u32, order: u32) -> RecipientState {
    RecipientState::new(id, RecipientKind::CarbonCopy, Some(order))
}

/// An envelope and its recipients, as one side of a change.
#[derive(Clone)]
struct Env {
    state: EnvelopeState,
    recipients: Vec<MailRecipient>,
}

impl Env {
    /// A draft whose recipients all sign by email.
    fn draft(recipients: Vec<RecipientState>) -> Self {
        let state = EnvelopeState::draft(true, recipients);
        let ids = state.recipients.iter().map(|r| r.recipient_id);
        Self {
            recipients: ids.map(remote).collect(),
            state,
        }
    }

    fn sent(recipients: Vec<RecipientState>) -> Self {
        Self::draft(recipients).then(Action::Send)
    }

    /// After an action that must succeed.
    fn then(&self, action: Action) -> Self {
        Self {
            state: apply(&self.state, &action, t(1)).unwrap().state,
            recipients: self.recipients.clone(),
        }
    }

    /// With one recipient's row changed.
    fn with(&self, id: u32, change: impl FnOnce(&mut MailRecipient)) -> Self {
        let mut out = self.clone();
        let row = out.recipients.iter_mut().find(|r| r.recipient_id == id);
        change(row.unwrap());
        out
    }

    fn embedded(&self, id: u32, embedded: bool) -> Self {
        self.with(id, |r| r.embedded = embedded)
    }

    fn without(&self, id: u32) -> Self {
        let mut out = self.then(Action::RemoveRecipient { recipient_id: id });
        out.recipients.retain(|r| r.recipient_id != id);
        out
    }

    fn adding(&self, state: RecipientState, row: MailRecipient) -> Self {
        let mut out = self.then(Action::AddRecipient(state));
        out.recipients.push(row);
        out
    }

    fn reordered(&self, id: u32, order: u32) -> Self {
        self.then(Action::ChangeRecipient {
            recipient_id: id,
            routing_order: Some(order),
        })
    }

    /// Opened and signed by this signer.
    fn signed(&self, id: u32) -> Self {
        self.then(Action::Delivered { recipient_id: id })
            .then(Action::Completed { recipient_id: id })
    }

    fn side(&self) -> MailSide<'_> {
        MailSide {
            state: &self.state,
            recipients: &self.recipients,
        }
    }

    fn status(&self, id: u32) -> RecipientStatus {
        let found = self.state.recipients.iter().find(|r| r.recipient_id == id);
        found.unwrap().status
    }
}

fn remote(id: u32) -> MailRecipient {
    MailRecipient {
        phone: None,
        also: None,
        recipient_id: id,
        guid: RecipientIdGuid(Uuid::from_u128(id.into())),
        email: format!("r{id}@example.test"),
        embedded: false,
        invited_before: false,
    }
}

/// The mails of the change from one to the other.
fn change(before: &Env, after: &Env) -> Vec<Mail> {
    mails(Some(before.side()), after.side(), false)
}

fn resend(env: &Env) -> Vec<Mail> {
    mails(Some(env.side()), env.then(Action::Resend).side(), true)
}

fn to(kind: MailKind, ids: &[u32]) -> Vec<Mail> {
    ids.iter()
        .map(|id| Mail {
            kind,
            to: MailTo::Recipient(*id),
        })
        .collect()
}

fn invitations(ids: &[u32]) -> Vec<Mail> {
    to(MailKind::Invitation, ids)
}

/// To the sender, then to these recipients.
fn declined(ids: &[u32]) -> Vec<Mail> {
    let mut out = vec![Mail {
        kind: MailKind::Declined,
        to: MailTo::Sender,
    }];
    out.extend(to(MailKind::Declined, ids));
    out
}

fn void() -> Action {
    Action::Void {
        reason: "wrong lease".to_owned(),
    }
}

#[test]
fn a_send_invites_the_first_order() {
    let draft = Env::draft(vec![signer(3, 2), signer(2, 1), signer(1, 1)]);
    let sent = draft.then(Action::Send);
    assert_eq!(change(&draft, &sent), invitations(&[1, 2]));
}

#[test]
fn a_create_invites_only_when_it_sends() {
    let draft = Env::draft(vec![signer(1, 1), signer(2, 2)]);
    assert_eq!(mails(None, draft.side(), false), []);
    let sent = draft.then(Action::Send);
    assert_eq!(mails(None, sent.side(), false), invitations(&[1]));
}

#[test]
fn a_certified_delivery_is_invited() {
    let certified = RecipientState::new(1, RecipientKind::CertifiedDelivery, None);
    let draft = Env::draft(vec![certified]);
    let sent = draft.then(Action::Send);
    assert_eq!(change(&draft, &sent), invitations(&[1]));
}

#[test]
fn the_next_order_is_invited_when_the_last_of_this_one_signs() {
    let sent = Env::sent(vec![signer(1, 1), signer(2, 1), signer(3, 2)]);
    let one = sent.signed(1);
    assert_eq!(change(&sent, &one), []);
    let opened = one.then(Action::Delivered { recipient_id: 2 });
    assert_eq!(change(&one, &opened), []);
    let both = opened.then(Action::Completed { recipient_id: 2 });
    assert_eq!(change(&opened, &both), invitations(&[3]));
}

#[test]
fn a_resend_invites_those_whose_turn_it_is() {
    let env = Env::sent(vec![signer(1, 1), signer(2, 1), signer(3, 1), signer(4, 2)])
        .signed(1)
        .then(Action::Delivered { recipient_id: 2 });
    assert_eq!(env.status(3), RecipientStatus::Sent);
    assert_eq!(resend(&env), invitations(&[2, 3]));
}

#[test]
fn a_decline_tells_the_sender_and_the_invited() {
    let env = Env::sent(vec![signer(1, 1), signer(2, 1), signer(3, 2)]);
    let after = env.then(Action::Declined { recipient_id: 1 });
    assert_eq!(change(&env, &after), declined(&[2]));

    // One who has signed was invited too.
    let env = env.signed(2);
    let after = env.then(Action::Declined { recipient_id: 1 });
    assert_eq!(change(&env, &after), declined(&[2]));
}

#[test]
fn a_void_tells_all_the_invited() {
    let env = Env::sent(vec![signer(1, 1), signer(2, 2), signer(3, 3)]).signed(1);
    for action in [void(), Action::Move(Folder::RecycleBin)] {
        let after = env.then(action);
        assert_eq!(after.state.status, EnvelopeStatus::Voided);
        assert_eq!(change(&env, &after), to(MailKind::Voided, &[1, 2]));
        // Later changes of a voided envelope tell nobody again.
        let moved = after.then(match after.state.folder {
            Folder::RecycleBin => Action::Move(Folder::SentItems),
            _ => Action::Move(Folder::RecycleBin),
        });
        assert_eq!(change(&after, &moved), []);
    }
}

#[test]
fn moving_a_draft_or_a_finished_envelope_sends_nothing() {
    let draft = Env::draft(vec![signer(1, 1)]);
    let signed = Env::sent(vec![signer(1, 1)]).signed(1);
    for env in [draft, signed.then(Action::Finalize)] {
        let binned = env.then(Action::Move(Folder::RecycleBin));
        assert_eq!(change(&env, &binned), []);
    }
}

#[test]
fn embedded_recipients_and_carbon_copies_get_none() {
    let draft = Env::draft(vec![signer(1, 1), cc(2, 1), signer(3, 1)]).embedded(1, true);
    let sent = draft.then(Action::Send);
    assert_eq!(sent.status(2), RecipientStatus::Sent);
    assert_eq!(change(&draft, &sent), invitations(&[3]));
    assert_eq!(resend(&sent), invitations(&[3]));
    let after = sent.then(void());
    assert_eq!(change(&sent, &after), to(MailKind::Voided, &[3]));
    let after = sent.then(Action::Declined { recipient_id: 3 });
    assert_eq!(change(&sent, &after), declined(&[]));
}

#[test]
fn the_last_signature_and_finalize_send_nothing() {
    let env = Env::sent(vec![signer(1, 1), cc(2, 2)]).then(Action::Delivered { recipient_id: 1 });
    let signed = env.then(Action::Completed { recipient_id: 1 });
    assert_eq!(change(&env, &signed), []);
    assert_eq!(resend(&signed), []);
    let done = signed.then(Action::Finalize);
    assert_eq!(done.state.status, EnvelopeStatus::Completed);
    assert_eq!(change(&signed, &done), []);
}

#[test]
fn one_put_back_and_activated_again_is_invited_again() {
    let first = Env::sent(vec![signer(1, 2)]);
    let waiting = first.adding(signer(2, 1), remote(2));
    assert_eq!(waiting.status(1), RecipientStatus::Created);
    assert_eq!(change(&first, &waiting), invitations(&[2]));
    let again = waiting.signed(2);
    assert_eq!(change(&waiting, &again), invitations(&[1]));

    // Within one change nothing has happened to them.
    assert_eq!(change(&first, &waiting.without(2)), []);
}

/// Signer 1 was invited, then waits again behind signer 2, whose turn it is.
fn put_back() -> Env {
    let env = Env::sent(vec![signer(1, 2), signer(3, 3)])
        .adding(signer(2, 1), remote(2))
        .with(1, |r| r.invited_before = true);
    assert_eq!(env.status(1), RecipientStatus::Created);
    env
}

#[test]
fn one_put_back_is_told_how_it_ended() {
    let env = put_back();
    for action in [void(), Action::Move(Folder::RecycleBin)] {
        let after = env.then(action);
        assert_eq!(change(&env, &after), to(MailKind::Voided, &[2, 1]));
    }
    let after = env.then(Action::Declined { recipient_id: 2 });
    assert_eq!(change(&env, &after), declined(&[1]));

    // Not one who signs in the sender's app since, nor a carbon copy.
    let env = env.embedded(1, true);
    let after = env.then(void());
    assert_eq!(change(&env, &after), to(MailKind::Voided, &[2]));
    let env = Env::sent(vec![signer(1, 1), cc(2, 1)]).with(2, |r| r.invited_before = true);
    let after = env.then(void());
    assert_eq!(change(&env, &after), to(MailKind::Voided, &[1]));
}

#[test]
fn an_earlier_invitation_does_not_change_when_they_are_sent() {
    let env = put_back();
    assert_eq!(resend(&env), invitations(&[2]));
    let again = env.signed(2);
    assert_eq!(change(&env, &again), invitations(&[1]));
}

#[test]
fn debug_hides_addresses() {
    let env = put_back();
    let shown = format!("{:?}", env.side());
    assert!(shown.contains("MailRecipient"));
    assert!(!shown.contains("example.test"), "{shown}");
}

#[test]
fn a_change_of_client_user_id_while_it_is_their_turn() {
    let remote = Env::sent(vec![signer(1, 1), signer(2, 2)]);
    let embedded = remote.embedded(1, true);
    assert_eq!(change(&embedded, &remote), invitations(&[1]));
    assert_eq!(change(&remote, &embedded), []);

    // Before their turn, neither.
    let later = remote.embedded(2, true);
    assert_eq!(change(&later, &remote), []);
}

#[test]
fn another_address_or_another_person_is_invited() {
    let env = Env::sent(vec![signer(1, 1), signer(2, 1), signer(3, 2)]);
    let moved = env.with(1, |r| r.email = "new@example.test".to_owned());
    assert_eq!(change(&env, &moved), invitations(&[1]));
    let replaced = env
        .without(1)
        .adding(signer(1, 1), remote(1))
        .with(1, |r| r.guid = RecipientIdGuid(Uuid::from_u128(99)));
    assert_eq!(change(&env, &replaced), invitations(&[1]));

    // Not one whose turn hasn't come.
    let later = env.with(3, |r| r.email = "new@example.test".to_owned());
    assert_eq!(change(&env, &later), []);
}

#[test]
fn activated_and_removed_in_one_change_is_not_invited() {
    let env = Env::sent(vec![signer(1, 1), signer(2, 2)]);
    let activated = env.reordered(2, 1);
    assert_eq!(change(&env, &activated), invitations(&[2]));
    assert_eq!(change(&env, &activated.without(2)), []);
}

#[test]
fn primary_and_additional_addresses() {
    let sent = Env::sent(vec![signer(1, 1)]);
    let both = sent.with(1, |r| r.also = Some("+123".into()));
    let text = Mail {
        kind: MailKind::Invitation,
        to: MailTo::Text(1),
    };
    assert_eq!(change(&sent, &both), [text]);
    assert!(change(&both, &sent).is_empty());
    let new = both.with(1, |r| r.email = "new@example.test".into());
    assert_eq!(change(&both, &new), [invitations(&[1])[0], text]);
    let only = both.with(1, |r| r.phone = r.also.take());
    assert_eq!(change(&both, &only), [text]);
    assert!(change(&only, &only.with(1, |r| r.email.clear())).is_empty());
}
