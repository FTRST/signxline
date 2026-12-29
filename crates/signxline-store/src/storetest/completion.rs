use super::*;
use crate::completion::*;
use signxline_core::layout::{Area, Direction, FontId, Laid, Line, Run};

pub async fn completion_rows(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let envelope = c.envelope.id;
    let account = c.team.account.id;
    let file = SealedFile {
        envelope,
        kind: SealedKind::Combined,
        document: 0,
        blob: c.spare.id,
        size: c.spare.size,
        sha256: c.spare.sha256,
    };
    let mut tx = store.begin().await.unwrap();
    tx.insert_sealed_files(std::slice::from_ref(&file))
        .await
        .unwrap();
    let dates = DateSettings {
        date_format: "yyyy-MM-dd".into(),
        time_zone: "Europe/Paris".into(),
    };
    let default = tx.account_dates(account).await.unwrap();
    assert_eq!(default.date_format, "MM/dd/yyyy");
    assert_eq!(default.time_zone, "UTC");
    tx.set_account_dates(account, &dates).await.unwrap();
    let font = FontId {
        sha256: [4; 32],
        index: 1,
    };
    assert_eq!(tx.font(&font.sha256).await.unwrap(), None);
    for bytes in [b"abc", b"xyz"] {
        tx.keep_font(&font.sha256, bytes).await.unwrap();
    }
    let value = LaidValue {
        envelope,
        tab: TabId::new(),
        area: Area {
            x: 1.,
            y: 2.,
            width: 100.,
            height: 30.,
            one_line: true,
        },
        laid: Laid {
            fonts: vec![font],
            size: 10.5,
            lines: vec![Line {
                x: 1.,
                baseline: 14.,
                runs: vec![Run {
                    font,
                    direction: Direction::LeftToRight,
                    text: "test".into(),
                    at: 0,
                }],
            }],
        },
    };
    tx.insert_laid_values(std::slice::from_ref(&value))
        .await
        .unwrap();
    let link = DownloadLink {
        hash: [1; 32],
        envelope,
        target: DownloadTarget::Sender {
            user: c.team.sender.id,
            address: c.team.sender.email.clone(),
        },
        created_at: now(),
        expires_at: now() + ms(5000),
    };
    let session = DownloadSession {
        hash: [2; 32],
        envelope,
        kind: DownloadKind::OwnCopy,
        target: DownloadTarget::Recipient {
            guid: c.recipient.recipient_id_guid,
            version: 7,
        },
        created_at: link.created_at,
        expires_at: link.expires_at,
    };
    tx.insert_download_link(&link).await.unwrap();
    tx.insert_download_session(&session).await.unwrap();
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.download_link(&session.hash).await.unwrap(), None);
    assert_eq!(tx.download_link(&link.hash).await.unwrap(), Some(link));
    assert_eq!(
        tx.download_session(&session.hash).await.unwrap(),
        Some(session)
    );
    assert_eq!(tx.account_dates(account).await.unwrap(), dates);
    assert_eq!(tx.font(&font.sha256).await.unwrap().unwrap(), b"abc");
    assert_eq!(tx.laid_values(envelope).await.unwrap(), [value]);
    assert_eq!(
        tx.sealed_files(envelope).await.unwrap(),
        std::slice::from_ref(&file)
    );
    assert!(matches!(
        tx.insert_sealed_files(&[file]).await,
        Err(StoreError::Conflict(_))
    ));
}

pub async fn completion_candidates(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    for (status, kind) in [
        (EnvelopeStatus::Voided, RecipientKind::CarbonCopy),
        (EnvelopeStatus::Sent, RecipientKind::Signer),
        (EnvelopeStatus::Delivered, RecipientKind::CertifiedDelivery),
        (EnvelopeStatus::Delivered, RecipientKind::CarbonCopy),
    ] {
        let mut e = envelope(&t, now());
        e.status = status;
        e.current_routing_order = Some(1);
        put_envelope(&store, &e).await;
        let mut tx = store.begin().await.unwrap();
        let mut r = recipient(e.id, 1, 1);
        r.kind = kind;
        assert!(
            tx.insert_recipient(
                t.account.id,
                &t.sender(),
                e.id,
                &r,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        let mut done = recipient(e.id, 2, 1);
        done.status = RecipientStatus::Completed;
        assert!(
            tx.insert_recipient(
                t.account.id,
                &t.sender(),
                e.id,
                &done,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        tx.commit().await.unwrap();
        if status != EnvelopeStatus::Delivered || kind != RecipientKind::CarbonCopy {
            assert!(store.completable(10).await.unwrap().is_empty());
            continue;
        }
        assert!(store.completable(0).await.unwrap().is_empty());
        assert_eq!(store.completable(10).await.unwrap(), [(e.id, 1)]);
        let mut j = job("complete_envelope");
        j.dedupe_key = Some(format!("complete:{}:1", e.id));
        enqueue(&store, j).await;
        assert!(store.completable(10).await.unwrap().is_empty());
        let jobs = store
            .claim_jobs("worker", &["complete_envelope"], 1, Duration::from_secs(60))
            .await
            .unwrap();
        assert_eq!(jobs.len(), 1);
        assert!(store.completable(10).await.unwrap().is_empty());
    }
}
