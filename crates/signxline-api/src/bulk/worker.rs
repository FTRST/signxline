//! Each retry resumes at the first unfinished step for the same child ID.
use super::*;
use crate::jobs::JobFailure;
use crate::write::{Target, WriteError, Writer, audit_effect, audit_rows, write_audit_rows};
use signxline_core::{BlobId, PageId, RecipientIdGuid, TabId};
use signxline_store::{BlobMeta, BulkCopy, GroupPlace, Held, RightsLock, TabOrigin, Viewer};
use std::collections::{BTreeMap, HashMap};

pub async fn bulk_job(state: &ApiState, payload: &Value, last: bool) -> Result<(), JobFailure> {
    let child = payload["childId"]
        .as_str()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| JobFailure::Permanent("Invalid bulk copy".into()))?;
    // On the heap: a send's future is too big for the stack of a thread, in a
    // debug build.
    let error = match Box::pin(dispatch(state, child)).await {
        Ok(()) => return Ok(()),
        Err(ApiError::Busy | ApiError::Internal) if !last => {
            return Err(JobFailure::Retry("Bulk copy unavailable".into()));
        }
        Err(e) => Some(e.code()),
    };
    settle(state, child, error)
        .await
        .map_err(|_| JobFailure::Retry("Cannot settle bulk copy".into()))
}

pub(crate) async fn claim_copy(
    tx: &mut dyn Tx,
    child: EnvelopeId,
) -> Result<Option<(BulkBatch, BulkCopy, RightsLock)>, ApiError> {
    let Some(account) = tx.copy_account(child).await.map_err(store_error)? else {
        return Ok(None);
    };
    let lock = tx.share_rights(account).await.map_err(store_error)?;
    Ok(tx
        .hold_copy(&lock, child)
        .await
        .map_err(store_error)?
        .map(|(batch, row)| (batch, row, lock)))
}

pub(crate) async fn copy_authority(
    tx: &mut dyn Tx,
    lock: &RightsLock,
    owner: Owner,
) -> Result<Held, ApiError> {
    use signxline_core::rights::Right;
    let held = tx
        .rights_of(lock, owner.user, owner.user)
        .await
        .map_err(store_error)?
        .filter(|h| {
            h.account() == owner.account && h.rights.has(Right::Send) && h.rights.has(Right::Bulk)
        })
        .ok_or(ApiError::UserLacksPermissions)?;
    crate::limits::check(held.suspension, true)?;
    Ok(held)
}

async fn settle(state: &ApiState, child: EnvelopeId, error: Option<&str>) -> Result<(), ApiError> {
    let mut tx = begin(state).await?;
    let Some((batch, _, _)) = claim_copy(&mut *tx, child).await? else {
        return Ok(());
    };
    finish_copy(&mut *tx, state, &batch, child, error).await?;
    tx.commit().await.map_err(store_error)
}

pub(crate) async fn finish_copy(
    tx: &mut dyn Tx,
    state: &ApiState,
    batch: &BulkBatch,
    child: EnvelopeId,
    error: Option<&str>,
) -> Result<(), ApiError> {
    let owner = batch.owner;
    let viewer = Viewer::new(owner.user, false);
    let account = owner.account;
    let source = batch.source;
    // Serialize the last-copy check with other settlements and new batches.
    if !tx
        .lock_envelope(
            account,
            &viewer,
            source,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?
    {
        return Err(ApiError::EnvelopeDoesNotExist);
    }
    tx.settle_copy(child, error, millis(now_millis(&*state.oauth.clock)))
        .await
        .map_err(store_error)?;
    if !tx.bulk_frozen(account, source).await.map_err(store_error)? {
        let row = tx
            .get_envelope(
                account,
                source,
                &viewer,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .map_err(store_error)?
            .ok_or(ApiError::EnvelopeDoesNotExist)?;
        let prep = tx
            .envelope_prep(
                account,
                &viewer,
                source,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .map_err(store_error)?
            .ok_or(ApiError::EnvelopeDoesNotExist)?;
        crate::write::enqueue_if_unprepared(tx, state, viewer, &row, &prep, false).await?;
    }
    Ok(())
}

async fn dispatch(state: &ApiState, child: EnvelopeId) -> Result<(), ApiError> {
    let mut tx = begin(state).await?;
    let Some((batch, row, lock)) = claim_copy(&mut *tx, child).await? else {
        return Ok(());
    };
    let owner = batch.owner;
    let viewer = Viewer::new(owner.user, false);
    let existing = tx
        .get_envelope(
            owner.account,
            child,
            &viewer,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?;
    if existing
        .as_ref()
        .is_some_and(|r| r.status != EnvelopeStatus::Created)
    {
        finish_copy(&mut *tx, state, &batch, child, None).await?;
        return tx.commit().await.map_err(store_error);
    }
    let account = tx
        .get_account(owner.account)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::UserLacksPermissions)?;
    let user = tx
        .get_user(owner.user)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::UserLacksPermissions)?;
    let mut writer = Writer::user(account, viewer, user.name);
    writer.bulk = true;
    copy_authority(&mut *tx, &lock, owner).await?;
    if existing.is_none() {
        let source = Target::new(state, &writer, batch.source, None);
        let mut rows = Gathered::read_in(&mut *tx, &source)
            .await?
            .ok_or(ApiError::Busy)?;
        // A document with a reflowed view takes its resolved document along:
        // the listing leaves it out (Plan 2.4 spec §13.2).
        for d in &mut rows.fresh.documents {
            if let Some(reflow) = d.reflow.as_mut().filter(|r| r.document.is_none()) {
                let stored = tx
                    .document_reflow(
                        owner.account,
                        &source.viewer(),
                        batch.source,
                        d.document_id,
                        signxline_store::EnvelopeKind::Envelope,
                    )
                    .await
                    .map_err(store_error)?
                    .ok_or(ApiError::Busy)?;
                reflow.document = Some(stored.document);
            }
        }
        let copy: ListCopy =
            serde_json::from_str(&row.copy).map_err(|e| ApiError::internal("bulk copy", &e))?;
        overlay(&mut rows, child, &copy)?;
        for person in &mut rows.fresh.recipients {
            crate::signing_groups::resolve(&mut *tx, state, owner.account, person, true).await?;
        }
        let q = crate::limits::limits(&mut *tx, state, owner.account).await?;
        if q.envelopes_per_month.is_some() || q.recipients_per_day.is_some() {
            let (sent, recipients) = tx
                .send_usage(
                    owner.account,
                    state
                        .oauth
                        .clock
                        .now()
                        .to_offset(time::UtcOffset::UTC)
                        .date(),
                )
                .await
                .map_err(store_error)?;
            if q.envelopes_per_month.is_some_and(|n| sent >= i64::from(n)) {
                return Err(ApiError::AccountLacksPermissions {
                    setting: "quotas.envelopes_per_month",
                });
            }
            if q.recipients_per_day
                .is_some_and(|n| recipients + rows.fresh.recipients.len() as i64 > i64::from(n))
            {
                return Err(ApiError::AccountLacksPermissions {
                    setting: "quotas.recipients_per_day",
                });
            }
        }
        let mut originals = Vec::new();
        let ids: Vec<_> = rows
            .fresh
            .documents
            .iter()
            .flat_map(|d| std::iter::once(d.blob_id).chain(d.source.iter().map(|s| s.blob_id)))
            .chain(rows.preps.iter().filter_map(|p| p.working_blob_id))
            .collect();
        for id in ids.into_iter().collect::<std::collections::HashSet<_>>() {
            originals.push(
                tx.get_blob_meta(owner.account, id)
                    .await
                    .map_err(store_error)?
                    .ok_or(ApiError::Internal)?,
            );
        }
        crate::limits::check_storage(
            &mut *tx,
            q,
            owner.account,
            originals.iter().map(|m| m.size).sum(),
        )
        .await?;
        tx.rollback().await.map_err(store_error)?;
        let target = Target::new(state, &writer, child, None);
        let mut staged = HashMap::new();
        let result = stage_and_insert(&target, &batch, rows, originals, &mut staged).await;
        if !matches!(result, Ok(true) | Err(WriteError::AtCommit(_))) {
            for meta in staged.values() {
                let _ = state.blobs.delete(meta).await;
            }
        }
        result?;
    } else {
        tx.rollback().await.map_err(store_error)?;
    }
    Box::pin(crate::envelopes::dispatch_child(&Target::new(
        state, &writer, child, None,
    )))
    .await
}

fn overlay(rows: &mut Gathered, child: EnvelopeId, copy: &ListCopy) -> Result<(), ApiError> {
    crate::phone::reject_bulk(&rows.fresh.recipients)?;
    let ids = map_copy(rows, copy)?;
    let f = &mut rows.fresh;
    if let Some(s) = &copy.email_subject {
        f.envelope.email_subject = s.clone();
    }
    if let Some(s) = &copy.email_blurb {
        f.envelope.email_blurb = s.clone();
    }
    f.custom_fields
        .retain(|r| !r.name.eq_ignore_ascii_case("mailingListId"));
    for field in &mut f.custom_fields {
        field.envelope_id = child;
    }
    super::set_values(&mut f.custom_fields, copy);
    for (id, person) in ids.into_iter().zip(&copy.recipients) {
        let row = f
            .recipients
            .iter_mut()
            .find(|r| r.recipient_id == id)
            .ok_or(ApiError::Internal)?;
        row.envelope_id = child;
        let guid = RecipientIdGuid::new();
        for pair in &mut f.access {
            if pair.recipient_guid == row.recipient_id_guid {
                pair.recipient_guid = guid;
            }
        }
        row.recipient_id_guid = guid;
        if copy.email_subject.is_some() {
            row.email_subject = None;
        }
        if copy.email_blurb.is_some() {
            row.email_body = None;
        }
        row.name = person.name.clone();
        row.email = person.email.clone();
        row.check = person.check.read()?;
        row.group = person.group().map(|id| GroupPlace {
            id,
            ..Default::default()
        });
        for value in &person.tabs {
            let text = TabKind::Tab(TabType::Text);
            for t in &mut rows.tabs {
                if t.recipient_id == id && t.tab_type == text && t.label == value.tab_label {
                    t.value = value.initial_value.clone();
                }
            }
            for s in &mut rows.sources {
                if s.recipient_id == id && s.tab_type == text && s.fields.label == value.tab_label {
                    s.fields.value = value.initial_value.clone();
                }
            }
        }
    }
    let mut ids = HashMap::new();
    let mut remap = |id| *ids.entry(id).or_insert_with(TabId::new);
    for tab in &mut rows.tabs {
        tab.envelope_id = child;
        tab.tab_id = remap(tab.tab_id);
        tab.parent_tab_id = tab.parent_tab_id.map(&mut remap);
        if let TabOrigin::Anchor { source_id } = &mut tab.origin {
            *source_id = remap(*source_id);
        }
    }
    for s in &mut rows.sources {
        s.envelope_id = child;
        s.source_id = remap(s.source_id);
        s.group_tab_id = s.group_tab_id.map(&mut remap);
    }
    Ok(())
}

async fn stage_and_insert(
    target: &Target<'_>,
    batch: &BulkBatch,
    mut rows: Gathered,
    originals: Vec<BlobMeta>,
    staged: &mut HashMap<BlobId, BlobMeta>,
) -> Result<bool, WriteError> {
    let state = target.state;
    let a = target.account().id;
    let v = target.viewer();
    let id = target.envelope_id;
    for meta in originals {
        if staged.contains_key(&meta.id) {
            continue;
        }
        let bytes = state
            .blobs
            .get(target.account(), &meta)
            .await
            .map_err(|e| ApiError::internal("bulk read", &e))?;
        let new = state
            .blobs
            .put(target.account(), &meta.content_type, &bytes)
            .await
            .map_err(|e| ApiError::internal("bulk write", &e))?;
        staged.insert(meta.id, new);
    }
    let mut tx = begin(state).await?;
    let Some((current, _, lock)) = claim_copy(&mut *tx, id).await? else {
        return Ok(false);
    };
    if current.id != batch.id
        || current.owner != batch.owner
        || tx
            .get_envelope(a, id, &v, signxline_store::EnvelopeKind::Envelope)
            .await
            .map_err(store_error)?
            .is_some()
    {
        return Ok(false);
    }
    let held = copy_authority(&mut *tx, &lock, batch.owner).await?;
    let f = &mut rows.fresh;
    // A deletion since the first read cleared the brand on the source.
    if let Some(brand) = f.envelope.brand
        && tx.brand(a, brand).await.map_err(store_error)?.is_none()
    {
        f.envelope.brand = None;
    }
    f.envelope.id = id;
    f.envelope.created_at = target.now;
    f.envelope.last_status_at = target.now;
    f.envelope.version = 1;
    tx.insert_envelope(a, &f.envelope)
        .await
        .map_err(store_error)?;
    let written = |ok: bool| if ok { Ok(()) } else { Err(ApiError::Internal) };
    written(
        tx.set_envelope_prep(a, &v, id, &f.prep, signxline_store::EnvelopeKind::Envelope)
            .await
            .map_err(store_error)?,
    )?;
    for meta in staged.values() {
        tx.insert_blob_meta(meta).await.map_err(store_error)?;
    }
    for d in &mut f.documents {
        d.envelope_id = id;
        d.blob_id = staged[&d.blob_id].id;
        if let Some(s) = &mut d.source {
            s.blob_id = staged[&s.blob_id].id;
        }
        written(
            tx.insert_document(a, &v, id, d, signxline_store::EnvelopeKind::Envelope)
                .await
                .map_err(store_error)?,
        )?;
    }
    for p in &mut rows.preps {
        p.working_blob_id = p.working_blob_id.map(|b| staged[&b].id);
        written(
            tx.set_document_prep(a, &v, id, p, signxline_store::EnvelopeKind::Envelope)
                .await
                .map_err(store_error)?,
        )?;
    }
    for (doc, pages) in &mut rows.pages {
        if pages.is_empty() {
            continue;
        }
        for page in &mut *pages {
            page.page_id = PageId::new();
        }
        written(
            tx.keep_or_replace_pages(
                a,
                &v,
                id,
                *doc,
                pages,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .map_err(store_error)?,
        )?;
    }
    for r in &f.recipients {
        written(
            tx.insert_recipient(a, &v, id, r, signxline_store::EnvelopeKind::Envelope)
                .await
                .map_err(store_error)?,
        )?;
    }
    for t in &rows.tabs {
        written(
            tx.insert_tab(a, &v, id, t, signxline_store::EnvelopeKind::Envelope)
                .await
                .map_err(store_error)?,
        )?;
    }
    for s in &rows.sources {
        written(
            tx.insert_anchor_source(a, &v, id, s, signxline_store::EnvelopeKind::Envelope)
                .await
                .map_err(store_error)?,
        )?;
    }
    for field in &f.custom_fields {
        written(
            tx.insert_custom_field(a, &v, id, field, signxline_store::EnvelopeKind::Envelope)
                .await
                .map_err(store_error)?,
        )?;
    }
    if let Some(w) = &mut f.workflow {
        w.envelope_id = id;
        // The settings start with the child's first policy revision.
        w.generation = 1;
        if let Some(notice) = &mut w.notification {
            notice["generation"] = json!(1);
        }
        if w.visibility_enabled {
            tx.start_visibility(w, &f.access)
                .await
                .map_err(store_error)?;
        } else {
            tx.put_workflow(w).await.map_err(store_error)?;
        }
        if !f.steps.is_empty() {
            tx.save_steps(a, id, w.generation, &f.steps)
                .await
                .map_err(store_error)?;
        }
    }
    if let Some(settings) = tx
        .get_event_notification(a, batch.source)
        .await
        .map_err(store_error)?
    {
        written(
            tx.insert_event_notification(a, id, &settings)
                .await
                .map_err(store_error)?,
        )?;
    }
    let event = audit_effect(
        "create",
        BTreeMap::from([("batch_id".into(), batch.id.to_string())]),
    );
    let audit = audit_rows(target, None, vec![(event, EnvelopeStatus::Created)])?;
    write_audit_rows(&mut *tx, target, &audit).await?;
    tx.commit_for(held)
        .await
        .map_err(|e| WriteError::AtCommit(store_error(e)))?;
    Ok(true)
}
