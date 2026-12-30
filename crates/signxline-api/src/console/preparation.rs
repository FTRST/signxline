use super::*;
use crate::envelopes::Gathered;
use base64::Engine;
use sha2::{Digest, Sha256};

#[derive(Serialize)]
pub(super) struct DocumentInfo {
    pub id: String,
    name: String,
    pub revision: String,
    source: String,
    #[serde(skip)]
    pub importing: bool,
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// What helps, as a key for the page's own words.
    #[serde(skip_serializing_if = "Option::is_none")]
    remedy: Option<&'static str>,
    pages: usize,
}

/// `job` is the status of the envelope's preparation job at its version.
pub(super) fn preparation(
    state: &ApiState,
    gathered: &Gathered,
    job: Option<&str>,
) -> Vec<DocumentInfo> {
    let fresh = &gathered.fresh;
    fresh
        .documents
        .iter()
        .zip(gathered.documents(state))
        .map(|(doc, plan)| {
            let id = doc.document_id;
            let error = fresh
                .prep
                .preparation_error
                .as_ref()
                .filter(|(_, n)| *n == id || *n == 0)
                .map(|(code, _)| code.clone());
            let pages = gathered.pages.get(&id);
            let refused = error.is_some() || fresh.prep.preparation_blocked;
            let ready = plan.prepared && !refused;
            let (status, remedy) = match job {
                _ if refused => ("failed", Some("replace")),
                _ if ready => ("ready", None),
                Some("failed") => ("failed", Some("retry")),
                Some(_) => ("waiting", None),
                None => ("waiting", Some("retry")),
            };
            // Review depends on the working bytes and every displayed page.
            let mut revision = Sha256::new();
            revision.update(doc.sha256);
            if ready {
                if let Some(copy) = plan.source {
                    revision.update(copy.sha256);
                }
                for page in pages.into_iter().flatten() {
                    revision.update(page.page_id.to_string());
                    revision.update(page.width.to_be_bytes());
                    revision.update(page.height.to_be_bytes());
                    revision.update(page.rotation.to_be_bytes());
                }
            }
            DocumentInfo {
                id: id.to_string(),
                name: doc.name.clone(),
                source: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(doc.sha256),
                importing: plan.transform && status == "waiting",
                revision: base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .encode(revision.finalize()),
                state: status,
                remedy,
                error,
                pages: if ready { pages.map_or(0, Vec::len) } else { 0 },
            }
        })
        .collect()
}

pub(super) async fn job(
    tx: &mut dyn signxline_store::Tx,
    envelope: &signxline_store::EnvelopeRow,
) -> Result<Option<String>, ApiError> {
    let key = crate::jobs::prepare_key(envelope.id, envelope.version);
    let found = tx.keyed_job(&key).await.map_err(store_error)?;
    Ok(found.map(|(status, _)| status))
}

/// Prepares a draft again whose job failed for good or never ran.
pub(super) async fn again(
    ctx: &mut Context<'_>,
    input: read::Id,
) -> Result<read::Snapshot, ApiError> {
    let writer = read::open(ctx, Operation::Prepare(input), input.id).await?;
    let target = crate::write::Target::new(ctx.state, &writer, input.id, None);
    let gathered = Gathered::read_in(ctx.tx, &target)
        .await?
        .ok_or(ApiError::Busy)?;
    let fresh = &gathered.fresh;
    fresh.check_open()?;
    if gathered.frozen || fresh.envelope.status != signxline_core::envelope::EnvelopeStatus::Created
    {
        return Err(ApiError::EnvelopeInvalidStatus);
    }
    let refused = fresh.prep.preparation_error.is_some() || fresh.prep.preparation_blocked;
    let ready = gathered.documents(ctx.state).iter().all(|d| d.prepared);
    if !refused && !ready {
        let row = &fresh.envelope;
        crate::jobs::schedule_prepare(
            ctx.tx,
            row.account_id,
            row.id,
            row.sender_user_id,
            row.version,
            true,
        )
        .await
        .map_err(store_error)?;
    }
    ctx.access.owner = Some(fresh.envelope.sender_user_id);
    ctx.access.version = Some(fresh.envelope.version);
    ctx.access.affected_ids.push(input.id.to_string());
    read::snapshot(ctx, input).await
}
