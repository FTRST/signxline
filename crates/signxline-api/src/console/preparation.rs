use super::*;
use crate::envelopes::Gathered;
use base64::Engine;
use sha2::{Digest, Sha256};

#[derive(Serialize)]
pub(super) struct DocumentInfo {
    id: String,
    name: String,
    revision: String,
    state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remedy: Option<&'static str>,
    pages: usize,
}

pub(super) fn preparation(state: &ApiState, gathered: &Gathered) -> Vec<DocumentInfo> {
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
            let ready = plan.prepared && error.is_none();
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
                revision: base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .encode(revision.finalize()),
                state: if error.is_some() {
                    "failed"
                } else if ready {
                    "ready"
                } else {
                    "waiting"
                },
                remedy: error
                    .as_ref()
                    .map(|_| "Check the file and replace it with a valid PDF."),
                error,
                pages: if ready { pages.map_or(0, Vec::len) } else { 0 },
            }
        })
        .collect()
}
