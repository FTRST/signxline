use crate::common::{Env, signer_writer};
use signxline_api::write::{Change, Retry, Target, write_envelope};
use signxline_core::{
    EnvelopeId,
    envelope::{Action, EnvelopeStatus, apply},
    mail::MailKind,
    workflow::GateState,
};
use signxline_store::{Builtin, UserStatus};

pub async fn finish_first(e: &Env, id: EnvelopeId) {
    let writer = signer_writer(e, id, 1).await;
    let target = Target::new(&e.api, &writer, id, None);
    for action in [
        Action::Delivered { recipient_id: 1 },
        Action::Completed { recipient_id: 1 },
    ] {
        write_envelope(&target, Retry::Fresh, |fresh| {
            Ok(Change::new(
                apply(&fresh.state(), &action, target.now).unwrap(),
                (),
            ))
        })
        .await
        .unwrap();
    }
}

pub async fn sender(e: &Env, disabled: bool, restore: bool) {
    let mut tx = e.store.begin().await.unwrap();
    tx.change_rights(e.a.id).await.unwrap();
    if disabled {
        let mut user = tx.get_user(e.sender_a.id).await.unwrap().unwrap();
        user.status = if restore {
            UserStatus::Active
        } else {
            UserStatus::Disabled
        };
        tx.upsert_user(&user).await.unwrap();
    } else {
        let mut m = tx
            .memberships_for_user(e.sender_a.id)
            .await
            .unwrap()
            .into_iter()
            .find(|m| m.account_id == e.a.id)
            .unwrap();
        m.profile = if restore {
            Builtin::Sender
        } else {
            Builtin::Viewer
        }
        .into();
        tx.upsert_membership(&m).await.unwrap();
    }
    tx.commit().await.unwrap();
}

pub async fn cancelled(e: &Env, id: EnvelopeId, disabled: bool) {
    let row = e.read_envelope(id).await;
    assert_eq!((row.status, row.sent_at), (EnvelopeStatus::Created, None));
    let audit = e.audit_records(id).await;
    let cancel = audit
        .iter()
        .find(|r| r.action == "workflow_cancel")
        .unwrap();
    assert_eq!(
        cancel.details["reason"],
        if disabled {
            "sender_inactive"
        } else {
            "sender_lacks_send"
        }
    );
    assert_eq!(e.faults.mails()[0].kind, MailKind::NotSent);
    let mut tx = e.store.begin().await.unwrap();
    let p = tx.workflow(e.a.id, id).await.unwrap().unwrap();
    assert_eq!(p.phase, "draft");
    assert!(p.current_step_id.is_none());
    assert!(tx.scan_due(i64::MAX, None, 100).await.unwrap().is_empty());
    let steps = tx.load_steps(e.a.id, id).await.unwrap();
    assert!(!steps.is_empty());
    for s in steps {
        assert_eq!(s.status, GateState::Pending);
        assert_eq!(
            (s.triggered_at, s.completed_at, s.resume_at),
            (None, None, None)
        );
    }
}
