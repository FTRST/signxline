//! A document's reflow (Plan 2.4): its settings on the row, its resolved
//! document read on its own, and the source HTML's blob going with the row.

use super::*;
use crate::{DocumentReflow, ReflowKind, ReflowSettings, SourceDocument, StoredReflow};

fn settings() -> ReflowSettings {
    ReflowSettings {
        kind: ReflowKind::Html,
        max_screen_width: Some(640),
        toggle: Some(false),
        header_label: Some("Order form".to_owned()),
        remove_empty_tags: Some("p,table".to_owned()),
    }
}

/// An HTML-source document: `pdf` the laid-out file, `html` the source.
fn html_document(
    envelope: EnvelopeId,
    document_id: u32,
    pdf: &BlobMeta,
    html: &BlobMeta,
    reflow: &ReflowSettings,
    resolved: &[u8],
) -> DocumentRow {
    DocumentRow {
        source: Some(SourceDocument {
            blob_id: html.id,
            file_extension: "html".to_owned(),
        }),
        reflow: Some(DocumentReflow {
            settings: reflow.clone(),
            document: Some(resolved.to_vec()),
        }),
        ..document(envelope, document_id, 1, pdf)
    }
}

/// As [`Tx::documents`] gives it back: the settings without the document.
fn as_listed(d: &DocumentRow) -> DocumentRow {
    let mut d = d.clone();
    if let Some(r) = &mut d.reflow {
        r.document = None;
    }
    d
}

pub(super) async fn reflow_round_trip(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let o = team(&store, "B").await;
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    let (pdf, html, pdf2, html2) = (
        blob_meta(&c.team.account),
        blob_meta(&c.team.account),
        blob_meta(&c.team.account),
        blob_meta(&c.team.account),
    );
    let full = html_document(e, 2, &pdf, &html, &settings(), br#"{"version":1}"#);
    let least = ReflowSettings {
        kind: ReflowKind::Template,
        max_screen_width: None,
        toggle: None,
        header_label: None,
        remove_empty_tags: None,
    };
    let bare = html_document(e, 3, &pdf2, &html2, &least, b"{}");
    let mut tx = store.begin().await.unwrap();
    for b in [&pdf, &html, &pdf2, &html2] {
        tx.insert_blob_meta(b).await.unwrap();
    }
    // A reflow is never written without its resolved document.
    let mut missing = full.clone();
    missing.reflow.as_mut().unwrap().document = None;
    let result = tx
        .insert_document(a, &v, e, &missing, crate::EnvelopeKind::Envelope)
        .await;
    assert!(matches!(result, Err(StoreError::Db(_))), "{result:?}");
    assert!(
        tx.insert_document(a, &v, e, &full, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        tx.insert_document(a, &v, e, &bare, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    // The list carries the settings, never the resolved document.
    assert_eq!(
        tx.documents(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [c.document.clone(), as_listed(&full), as_listed(&bare)]
    );
    assert_eq!(
        tx.document_reflow(a, &v, e, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(StoredReflow {
            settings: settings(),
            document: br#"{"version":1}"#.to_vec(),
        })
    );
    assert_eq!(
        tx.document_reflow(a, &v, e, 3, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(StoredReflow {
            settings: least,
            document: b"{}".to_vec(),
        })
    );
    // A document without a reflow, a missing one, another viewer and
    // another account read nothing.
    assert_eq!(
        tx.document_reflow(a, &v, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.document_reflow(a, &v, e, 9, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.document_reflow(a, &c.team.other(), e, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.document_reflow(
            o.account.id,
            &o.admin(),
            e,
            2,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        None
    );
    assert_eq!(
        tx.document_reflow(o.account.id, &v, e, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );
    // Laid out already: a converted PDF is never stored over it.
    assert!(
        !tx.store_converted_document(
            a,
            &v,
            e,
            &document(e, 2, 1, &c.spare),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    assert_eq!(
        tx.documents(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()[1],
        as_listed(&full)
    );
    tx.commit().await.unwrap();
}

pub(super) async fn reflow_replaced_and_deleted(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    let metas: Vec<BlobMeta> = (0..6).map(|_| blob_meta(&c.team.account)).collect();
    let [pdf, html, pdf2, html2, plain, pdf3] = <[BlobMeta; 6]>::try_from(metas).unwrap();
    let first = html_document(e, 2, &pdf, &html, &settings(), b"[1]");
    let o = super::team(&store, "B").await;
    let (foreign, pdf4) = (blob_meta(&o.account), blob_meta(&c.team.account));
    let mut tx = store.begin().await.unwrap();
    for b in [&pdf, &html, &pdf2, &html2, &plain, &pdf3, &foreign, &pdf4] {
        tx.insert_blob_meta(b).await.unwrap();
    }
    assert!(
        tx.insert_document(a, &v, e, &first, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );

    // Another HTML source: the old file and the old source go.
    let other = ReflowSettings {
        header_label: None,
        ..settings()
    };
    let second = html_document(e, 2, &pdf2, &html2, &other, b"[2]");
    assert_eq!(
        tx.replace_document(a, &v, e, &second, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(vec![pdf.clone(), html.clone()])
    );
    assert_eq!(tx.get_blob_meta(a, html.id).await.unwrap(), None);
    assert_eq!(
        tx.document_reflow(a, &v, e, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .unwrap()
            .document,
        b"[2]"
    );
    // The same source kept with a new layout: only the old file goes.
    let relaid = html_document(e, 2, &pdf3, &html2, &other, b"[3]");
    assert_eq!(
        tx.replace_document(a, &v, e, &relaid, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(vec![pdf2.clone()])
    );
    assert_eq!(
        tx.get_blob_meta(a, html2.id).await.unwrap(),
        Some(html2.clone())
    );
    // A source blob of another account: nothing changes.
    let stolen = html_document(e, 2, &pdf4, &foreign, &other, b"[4]");
    assert_eq!(
        tx.replace_document(a, &v, e, &stolen, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.document_reflow(a, &v, e, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .unwrap()
            .document,
        b"[3]"
    );
    // A replace without a reflow is refused.
    let mut missing = relaid.clone();
    missing.blob_id = plain.id;
    missing.reflow.as_mut().unwrap().document = None;
    let result = tx
        .replace_document(a, &v, e, &missing, crate::EnvelopeKind::Envelope)
        .await;
    assert!(matches!(result, Err(StoreError::Db(_))), "{result:?}");
    // Replaced by bytes: an ordinary document, its source and reflow gone.
    let bytes = document(e, 2, 1, &plain);
    assert_eq!(
        tx.replace_document(a, &v, e, &bytes, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(vec![pdf3.clone(), html2.clone()])
    );
    assert_eq!(tx.get_blob_meta(a, html2.id).await.unwrap(), None);
    assert_eq!(
        tx.documents(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()[1],
        bytes
    );
    assert_eq!(
        tx.document_reflow(a, &v, e, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );
    tx.commit().await.unwrap();

    // A delete takes the source's blob row with the document's.
    let (pdf4, html4) = (blob_meta(&c.team.account), blob_meta(&c.team.account));
    let third = html_document(e, 3, &pdf4, &html4, &settings(), b"[4]");
    let mut tx = store.begin().await.unwrap();
    tx.insert_blob_meta(&pdf4).await.unwrap();
    tx.insert_blob_meta(&html4).await.unwrap();
    assert!(
        tx.insert_document(a, &v, e, &third, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.delete_document(a, &c.team.other(), e, 3, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.delete_document(a, &v, e, 3, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(vec![pdf4.clone(), html4.clone()])
    );
    assert_eq!(tx.get_blob_meta(a, pdf4.id).await.unwrap(), None);
    assert_eq!(tx.get_blob_meta(a, html4.id).await.unwrap(), None);
    tx.commit().await.unwrap();
}

pub(super) async fn purge_takes_source_blobs(store: Arc<dyn Store>) {
    migrated(&store).await;
    let d = now() + ms(250);
    let c = binned(&store, "A", d).await;
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    let (pdf, html) = (blob_meta(&c.team.account), blob_meta(&c.team.account));
    let mut tx = store.begin().await.unwrap();
    tx.insert_blob_meta(&pdf).await.unwrap();
    tx.insert_blob_meta(&html).await.unwrap();
    assert!(
        tx.insert_document(
            a,
            &v,
            e,
            &html_document(e, 2, &pdf, &html, &settings(), b"[]"),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    // The documents' blobs by document ID, then the sources'.
    assert_eq!(
        purge(&store, a, e, d, due(d)).await,
        Purge::Purged(vec![c.blob.clone(), pdf.clone(), html.clone()])
    );
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_blob_meta(a, html.id).await.unwrap(), None);
    tx.rollback().await.unwrap();
}
