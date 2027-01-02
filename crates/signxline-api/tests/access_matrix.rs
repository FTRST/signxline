mod common;
use common::{env, inline_doc, on_both_databases, on_postgres};
use serde_json::json;
use signxline_api::write::{Fresh, Target, Writer};
use signxline_core::{RecipientIdGuid as Guid, envelope::RecipientKind::*, visibility::*};
use signxline_store::WorkflowRow;
on_both_databases! {pair_integrity,placed_rows,}

#[test]
fn placed_rights() {
    let [a, b, c, d] = std::array::from_fn(|_| Guid::new());
    let mut p = Placed {
        documents: &[1, 2, 3],
        recipients: &[
            (a, Signer),
            (b, Signer),
            (c, CarbonCopy),
            (d, CertifiedDelivery),
        ],
        tabs: &[(a, 1), (a, 1), (b, 2)],
        dependencies: &[],
    };
    let rows = matrix(&p, &[(c, 1), (d, 2)], &[(a, 2, true)]).unwrap();
    for (g, want) in [
        (a, vec![1, 3]),
        (b, vec![2, 3]),
        (c, vec![2, 3]),
        (d, vec![1, 3]),
    ] {
        assert_eq!(
            rows.iter()
                .filter(|r| r.recipient_guid == g && r.allowed)
                .map(|r| r.document_id)
                .collect::<Vec<_>>(),
            want
        );
    }
    for changes in [
        vec![(a, 3, true), (a, 3, false)],
        vec![(a, 1, false)],
        vec![(d, 1, false)],
    ] {
        assert!(matrix(&p, &[], &changes).is_err());
    }
    assert!(matrix(&p, &[(a, 1)], &[]).is_err());
    assert!(matrix(&p, &[(c, 1), (c, 2), (c, 3)], &[]).is_err());
    assert_eq!(matrix(&p, &[(a, 4)], &[]), Err(AccessError::Document));
    assert_eq!(
        matrix(&p, &[(Guid::new(), 1)], &[]),
        Err(AccessError::Recipient)
    );
    p.dependencies = &[(1, 3)];
    assert!(matrix(&p, &[], &[]).is_err());
}

async fn pair_integrity() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let draft = json!({
        "status":"created","emailSubject":"Draft",
        "documents":[inline_doc(1,b"%PDF-a"),inline_doc(2,b"%PDF-b")],
        "recipients":{"signers":[common::person(1,1)]}
    });
    let id = e.create_envelope(&token, &draft).await;
    let recipients = e.read_recipients(id).await;
    let g = recipients[0].recipient_id_guid;
    let prepare =
        |r, d| signxline_api::prepare::document_access(&[1, 2], &recipients, &[], &[(r, d)], &[]);
    assert!(matches!(
        prepare(2, 1),
        Err(signxline_api::ApiError::UnknownEnvelopeRecipient { .. })
    ));
    assert!(matches!(
        prepare(1, 3),
        Err(signxline_api::ApiError::DocumentDoesNotExist { .. })
    ));
    let writer = Writer::user(e.a.clone(), e.admin_viewer(), "Admin".into());
    let target = Target::new(&e.api, &writer, id, None);
    let row = WorkflowRow {
        account_id: e.a.id,
        envelope_id: id,
        generation: 1,
        definition: json!({"version":1}),
        phase: "draft".into(),
        current_step_id: None,
        manual_hold: false,
        schedule_ready: false,
        armed_at: None,
        send_due: None,
        released_at: None,
        expires_at: None,
        notification: Some(json!({"version":1})),
        visibility_enabled: true,
        failure_code: None,
        trial_since: None,
        trial_runs: 0,
        trial_timeouts: 0,
    };
    let mut tx = e.store.begin().await.unwrap();
    tx.put_workflow(&row).await.unwrap();
    tx.commit().await.unwrap();
    let mut tx = e.store.begin().await.unwrap();
    let pair = AccessPair {
        recipient_guid: g,
        document_id: 1,
        explicit_visible: None,
        excluded: false,
        allowed: true,
    };
    assert!(tx.replace_access(e.a.id, id, 2, &[]).await.is_err());
    tx.rollback().await.unwrap();
    let mut tx = e.store.begin().await.unwrap();
    tx.replace_access(e.a.id, id, 1, &[pair]).await.unwrap();
    assert_eq!(tx.read_access(e.a.id, id).await.unwrap(), vec![pair]);
    assert!(tx.read_access(e.b.id, id).await.unwrap().is_empty());
    if let Ok(url) = common::POSTGRES.try_with(String::clone) {
        // A concurrent send must wait for the replacement to commit.
        use sqlx::Connection;
        let mut send = sqlx::PgConnection::connect(&url).await.unwrap();
        let err = sqlx::query(
            "WITH draft AS (
                SELECT id FROM envelope WHERE id=$1 FOR UPDATE NOWAIT
            ) UPDATE envelope SET sent_at=created_at, status='sent', version=version+1
              WHERE id IN (SELECT id FROM draft)",
        )
        .bind(id.to_string())
        .execute(&mut send)
        .await
        .unwrap_err();
        assert_eq!(
            err.as_database_error().unwrap().code().as_deref(),
            Some("55P03")
        );
    }
    tx.commit().await.unwrap();
    for (account, guid) in [(e.b.id, g), (e.a.id, Guid::new())] {
        let mut tx = e.store.begin().await.unwrap();
        assert!(
            tx.replace_access(
                account,
                id,
                1,
                &[AccessPair {
                    recipient_guid: guid,
                    ..pair
                }]
            )
            .await
            .is_err()
        );
        tx.rollback().await.unwrap();
    }
    let f = Fresh::load(&target).await.unwrap();
    assert_eq!(f.visible_documents(Audience::Manager).len(), 2);
    assert_eq!(f.visible_documents(Audience::Recipient(g, 1)).len(), 1);
    for a in [
        Audience::None,
        Audience::Recipient(g, 2),
        Audience::Recipient(Guid::new(), 1),
    ] {
        assert!(f.visible_documents(a).is_empty());
    }
}

async fn placed_rows() {
    use signxline_core::{TabId, tabs::TabType};
    use signxline_store::{TabKind, TabOrigin, TabPosition, TabRow};
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id=e.create_envelope(&token,&json!({"status":"created","recipients":{"signers":[common::person(1,1),common::person(2,1)]}})).await;
    let people = e.read_recipients(id).await;
    let anchor = TabOrigin::Anchor {
        source_id: TabId::new(),
    };
    let row = |recipient_id, d, origin| TabRow {
        envelope_id: id,
        tab_id: TabId::new(),
        recipient_id,
        tab_type: TabKind::Tab(TabType::Text),
        parent_tab_id: None,
        origin,
        document_id: Some(d),
        position: Some(TabPosition {
            page: 1,
            x: 10,
            y: 10,
            width: 20,
            height: 20,
        }),
        label: String::new(),
        value: String::new(),
        original_value: None,
        locked: None,
        required: None,
        tab_order: None,
        props: Default::default(),
        seq: 0,
    };
    let mut tabs = vec![
        row(1, 1, anchor),
        row(1, 2, anchor),
        row(2, 3, TabOrigin::Transform { document_id: 3 }),
    ];
    let compute = |tabs: &[TabRow]| {
        signxline_api::prepare::document_access(&[1, 2, 3], &people, tabs, &[], &[])
    };
    let pairs = compute(&tabs).unwrap();
    for r in &people {
        let docs = pairs
            .iter()
            .filter(|p| p.allowed && p.recipient_guid == r.recipient_id_guid)
            .map(|p| p.document_id)
            .collect::<Vec<_>>();
        assert_eq!(
            docs,
            if r.recipient_id == 1 {
                vec![1, 2]
            } else {
                vec![3]
            }
        );
    }
    let group = TabId::new();
    for d in [1, 3] {
        tabs.push(TabRow {
            tab_type: TabKind::Radio,
            parent_tab_id: Some(group),
            ..row(1, d, TabOrigin::Fixed)
        });
    }
    assert!(compute(&tabs).is_err());
}
