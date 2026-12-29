//! Recipient rights never come from the sender used to load a signing session.
use crate::write::Fresh;
pub use signxline_core::visibility::{AccessPair, Audience};
use signxline_store::DocumentRow;
use std::collections::HashSet;

impl Fresh {
    /// Projection can hide fields. Completion needs every original obligation.
    pub fn signing_access_complete(&self) -> bool {
        if !self.workflow.as_ref().is_some_and(|w| w.visibility_enabled) {
            return true;
        }
        let Some(s) = &self.session else { return false };
        let pairs: std::collections::HashMap<_, _> = self
            .access
            .iter()
            .map(|p| ((p.recipient_guid, p.document_id), p.allowed))
            .collect();
        self.recipients.iter().all(|r| {
            self.documents
                .iter()
                .all(|d| pairs.contains_key(&(r.recipient_id_guid, d.document_id)))
        }) && self
            .tabs
            .iter()
            .filter_map(|t| t.document_id)
            .all(|d| pairs.get(&(s.guid, d)) == Some(&true))
    }

    pub fn visible_documents(&self, audience: Audience) -> Vec<&DocumentRow> {
        let allowed = match audience {
            Audience::None => return vec![],
            Audience::Manager if self.session.is_none() => None,
            Audience::Manager => return vec![],
            Audience::Recipient(g, v) => {
                if self
                    .session
                    .as_ref()
                    .is_some_and(|s| s.guid != g || s.auth_version != v)
                    || !self.recipients.iter().any(|r| {
                        r.envelope_id == self.envelope.id
                            && r.recipient_id_guid == g
                            && r.auth_version == v
                    })
                {
                    return vec![];
                }
                self.workflow
                    .as_ref()
                    .filter(|w| w.visibility_enabled)
                    .map(|_| {
                        self.access
                            .iter()
                            .filter(|a| a.recipient_guid == g && a.allowed)
                            .map(|a| a.document_id)
                            .collect::<HashSet<_>>()
                    })
            }
        };
        self.documents
            .iter()
            .filter(|d| {
                d.envelope_id == self.envelope.id
                    && allowed
                        .as_ref()
                        .is_none_or(|ids| ids.contains(&d.document_id))
            })
            .collect()
    }
}

use crate::{
    ApiError,
    envelopes::store_error,
    write::{PreparationWrite, Target, WriteError},
};
use signxline_store::{RecipientRow, TabOrigin, TabRow, Tx, WorkflowRow};

/// Keep explicit choices by identity. Automatic rights come from the new placements.
pub fn rebuild_access(draft: &Fresh, placements: &[TabRow]) -> Result<Vec<AccessPair>, ApiError> {
    if draft.session.is_some()
        || !draft
            .workflow
            .as_ref()
            .is_some_and(|w| w.visibility_enabled && w.phase == "draft")
    {
        return Err(ApiError::EnvelopeInvalidStatus);
    }
    compute(
        &draft.documents,
        &draft.recipients,
        &draft.access,
        placements,
        false,
    )
}

fn compute(
    documents: &[DocumentRow],
    people: &[RecipientRow],
    prior: &[AccessPair],
    tabs: &[TabRow],
    draft: bool,
) -> Result<Vec<AccessPair>, ApiError> {
    let ids = people
        .iter()
        .map(|r| (r.recipient_id_guid, r.recipient_id))
        .collect::<std::collections::HashMap<_, _>>();
    let mut exclusions = vec![];
    let mut overrides = vec![];
    for p in prior {
        let r = *ids
            .get(&p.recipient_guid)
            .ok_or(ApiError::InvalidRequestParameter)?;
        if p.excluded {
            exclusions.push((r, p.document_id));
        }
        if let Some(v) = p.explicit_visible {
            overrides.push((r, p.document_id, v));
        }
    }
    let docs = documents.iter().map(|d| d.document_id).collect::<Vec<_>>();
    crate::prepare::placement_access(&docs, people, tabs, &exclusions, &overrides, draft)
}

/// Freeze the final placement set while the policy is still a draft. The
/// envelope version check and preparation writes share this transaction.
pub(crate) async fn freeze(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    fresh: &Fresh,
    prep: Option<&PreparationWrite>,
) -> Result<WorkflowRow, WriteError> {
    let mut policy = fresh.policy()?.ok_or(ApiError::EnvelopeInvalidStatus)?;
    let mut tabs = tx
        .tabs(
            policy.account_id,
            &target.viewer(),
            policy.envelope_id,
            target.kind,
            &Default::default(),
        )
        .await
        .map_err(store_error)?;
    if let Some(prep) = prep {
        apply_placements(&mut tabs, prep);
    }
    let pairs = rebuild_access(fresh, &tabs)?;
    tx.replace_access(
        policy.account_id,
        policy.envelope_id,
        policy.generation,
        &pairs,
    )
    .await
    .map_err(|e| match e {
        signxline_store::StoreError::Conflict(_) => WriteError::Lost,
        _ => store_error(e).into(),
    })?;
    policy.generation += 1;
    Ok(policy)
}

pub(crate) async fn after_edit(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    before: &Fresh,
    draft: bool,
) -> Result<(), ApiError> {
    let a = target.account().id;
    let id = target.envelope_id;
    let v = target.viewer();
    let docs = tx
        .documents(a, &v, id, target.kind)
        .await
        .map_err(store_error)?;
    let people = tx
        .recipients(a, &v, id, target.kind)
        .await
        .map_err(store_error)?;
    let tabs = tx
        .tabs(a, &v, id, target.kind, &Default::default())
        .await
        .map_err(store_error)?;
    let stored = tx.read_access(a, id).await.map_err(store_error)?;
    let pairs = compute(&docs, &people, &stored, &tabs, draft)?;
    let policy = before
        .workflow
        .as_ref()
        .ok_or(ApiError::EnvelopeInvalidStatus)?;
    if draft {
        tx.replace_access(a, id, policy.generation + 1, &pairs)
            .await
            .map_err(store_error)?;
    } else {
        // Compare against the original rows too, before cascaded deletes.
        let expected = if policy.phase == "draft" {
            &stored
        } else {
            &before.access
        };
        if expected.len() != pairs.len() || pairs.iter().any(|p| !expected.contains(p)) {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
    }
    Ok(())
}

fn apply_placements(tabs: &mut Vec<TabRow>, prep: &PreparationWrite) {
    let updates = prep
        .tab_updates
        .iter()
        .map(|t| (t.tab_id, t))
        .collect::<std::collections::HashMap<_, _>>();
    for tab in tabs.iter_mut() {
        if let Some(update) = updates.get(&tab.tab_id) {
            tab.clone_from(update);
        }
    }
    for doc in &prep.documents {
        if doc.transformed {
            tabs.retain(|t| {
                t.origin
                    != TabOrigin::Transform {
                        document_id: doc.prep.document_id,
                    }
            });
        }
        tabs.extend_from_slice(&doc.tabs);
    }
    tabs.extend_from_slice(&prep.placed);
}

use crate::{
    envelopes::{Gathered, PathParams, path_envelope_id, path_param},
    guard::Caller,
    json::ApiJson,
    model::EnvelopeDefinition,
    names::DocumentVisibilityList,
    state::ApiState,
    write::{Retry, write_envelope},
};
use axum::{Json, extract::State};
use serde_json::{Value, json};
use signxline_core::envelope::caller_id;
use std::sync::Arc;

fn number(raw: &str) -> Result<u32, ApiError> {
    caller_id(raw).map_err(|_| ApiError::InvalidRequestParameter)
}
pub(crate) fn definition(d: &EnvelopeDefinition) -> Result<Option<Vec<(u32, u32)>>, ApiError> {
    let mut excluded = vec![];
    if let Some(r) = &d.recipients {
        for person in [
            &r.signers,
            &r.in_person_signers,
            &r.carbon_copies,
            &r.certified_deliveries,
        ]
        .into_iter()
        .flatten()
        .flatten()
        {
            for doc in person.excluded_documents.iter().flatten() {
                excluded.push((
                    number(person.recipient_id.as_deref().unwrap_or_default())?,
                    number(doc)?,
                ));
            }
        }
    }
    if d.enforce_signer_visibility == Some(true) {
        Ok(Some(excluded))
    } else if excluded.is_empty() {
        Ok(None)
    } else {
        Err(ApiError::InvalidRequestParameter)
    }
}

pub(crate) async fn initialize(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    policy: &WorkflowRow,
    documents: &[DocumentRow],
    people: &[RecipientRow],
    excluded: &[(u32, u32)],
) -> Result<(), ApiError> {
    let tabs = tx
        .tabs(
            policy.account_id,
            &target.viewer(),
            policy.envelope_id,
            target.kind,
            &Default::default(),
        )
        .await
        .map_err(store_error)?;
    let docs = documents.iter().map(|d| d.document_id).collect::<Vec<_>>();
    let pairs = crate::prepare::placement_access(
        &docs,
        people,
        &tabs,
        excluded,
        &[],
        policy.phase == "draft",
    )?;
    tx.start_visibility(policy, &pairs)
        .await
        .map_err(store_error)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisibilityPatch {
    #[serde(default, deserialize_with = "crate::model::opt_str_or_num")]
    recipient_id: Option<String>,
    #[serde(deserialize_with = "crate::json::de_str_or_num")]
    document_id: String,
    #[serde(deserialize_with = "crate::json::de_str_or_bool")]
    visible: bool,
    #[serde(default, deserialize_with = "crate::fields::present")]
    rights: bool,
    #[serde(default, deserialize_with = "crate::fields::present")]
    error_details: bool,
}

pub(crate) async fn get_visibility(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
) -> Result<Json<Value>, ApiError> {
    let recipient = number(path_param(&params, "recipientId")?)?;
    respond(&state, caller, params, Some(recipient), None).await
}
pub(crate) async fn put_visibility(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    ApiJson(body): ApiJson<DocumentVisibilityList>,
) -> Result<Json<Value>, ApiError> {
    let recipient = number(path_param(&params, "recipientId")?)?;
    respond(&state, caller, params, Some(recipient), Some(body)).await
}
pub(crate) async fn put_all_visibility(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    ApiJson(body): ApiJson<DocumentVisibilityList>,
) -> Result<Json<Value>, ApiError> {
    respond(&state, caller, params, None, Some(body)).await
}

async fn respond(
    state: &ApiState,
    caller: Caller,
    params: PathParams,
    recipient: Option<u32>,
    body: Option<DocumentVisibilityList>,
) -> Result<Json<Value>, ApiError> {
    let id = path_envelope_id(&params)?;
    let writer = caller.writer();
    let target = Target::new(state, &writer, id, None);
    let gathered = Gathered::read(&target).await?;
    let fresh = &gathered.fresh;
    let draft = fresh.envelope.sent_at.is_none();
    let enabled = fresh
        .workflow
        .as_ref()
        .is_some_and(|w| w.visibility_enabled);
    if body.is_some() && !draft {
        return Err(ApiError::EnvelopeInvalidStatus);
    }
    let person = |r: u32| {
        fresh
            .recipients
            .iter()
            .find(|p| p.recipient_id == r)
            .ok_or_else(|| ApiError::UnknownEnvelopeRecipient {
                recipient_id: r.to_string(),
            })
    };
    if let Some(r) = recipient {
        person(r)?;
    }
    let mut prior = fresh.access.clone();
    if let Some(request) = &body {
        if !enabled || request.pairs.is_empty() {
            return Err(ApiError::InvalidRequestParameter);
        }
        let mut seen = std::collections::HashMap::new();
        for patch in &request.pairs {
            let r = patch
                .recipient_id
                .as_deref()
                .map(number)
                .transpose()?
                .or(recipient)
                .ok_or(ApiError::InvalidRequestParameter)?;
            let d = number(&patch.document_id)?;
            if recipient.is_some_and(|id| id != r)
                || patch.rights
                || patch.error_details
                || seen
                    .insert((r, d), patch.visible)
                    .is_some_and(|v| v != patch.visible)
            {
                return Err(ApiError::InvalidRequestParameter);
            }
            let guid = person(r)?.recipient_id_guid;
            let pair = prior
                .iter_mut()
                .find(|p| p.recipient_guid == guid && p.document_id == d)
                .ok_or(ApiError::DocumentDoesNotExist { document_id: d })?;
            pair.explicit_visible = Some(patch.visible);
        }
    }
    let pairs = if draft && enabled && !fresh.documents.is_empty() {
        let prep = crate::envelopes::preview(&target, &gathered).await?;
        let mut tabs = gathered.tabs.clone();
        apply_placements(&mut tabs, &prep);
        compute(&fresh.documents, &fresh.recipients, &prior, &tabs, true)?
    } else {
        prior
    };
    let mut result = vec![];
    for r in &fresh.recipients {
        if recipient.is_some_and(|id| id != r.recipient_id) {
            continue;
        }
        for doc in &fresh.documents {
            let visible = !enabled
                || pairs.iter().any(|p| {
                    p.recipient_guid == r.recipient_id_guid
                        && p.document_id == doc.document_id
                        && p.allowed
                });
            result.push(json!({"recipientId":r.recipient_id.to_string(),"documentId":doc.document_id.to_string(),"visible":visible.to_string()}));
        }
    }
    if body.is_some() {
        write_envelope(
            &target,
            Retry::Never {
                version: fresh.envelope.version,
            },
            |current| {
                current.check_open()?;
                if current.workflow != fresh.workflow {
                    return Err(ApiError::EnvelopeInvalidStatus);
                }
                let mut change = current.unchanged();
                change.audit_item("document_visibility", "pairs", pairs.len() as u32);
                change.access = Some(pairs.clone());
                Ok(change)
            },
        )
        .await?;
    }
    Ok(Json(json!({"documentVisibility":result})))
}
