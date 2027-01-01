//! `GET /folders`, `GET /folders/{folderId}` and `PUT /folders/{folderId}`
//! (spec §8.5, plan Task 10; D-0004, D-0136): the four system folders, the
//! envelopes of one of them, and moves between them.
//!
//! **Folders.** Every account has the folders `draft`, `inbox`, `sentitems`
//! and `recyclebin`, and no others. That word is a folder's `folderId` and
//! `type`; its `name` is only shown and names no folder in a request (D-0183).
//! The list reads nothing of the store: the account guard has checked the
//! account (spec §7.3).
//!
//! **Items.** The envelopes of one folder that the caller may see, as the
//! store lists them: the account, the caller and the folder are in its SQL,
//! so nothing is filtered after the query (spec §7.3, D-0130). By last
//! status change, then ID; `start_position` and `count` as for the envelope
//! list ([`crate::list`]). The contract's `folderItemsResponse` holds them as
//! the `folderItems` (`folderItem_v2`) of its one `folder`. The other query
//! parameters the contract lists are ignored. A `folderId` is read in any
//! case; any other is `FOLDER_DOES_NOT_EXIST`.
//!
//! **Move.** The body's `envelopeIds`, each once: none, or more than
//! [`MAX_IDS`], is `INVALID_REQUEST_PARAMETER`; one that is no GUID names no
//! envelope. First one read, in one transaction, of every envelope named, as
//! the caller may see it: if one is missing (unknown, purged or not the
//! caller's to see) the call is `ENVELOPE_DOES_NOT_EXIST` and nothing moves.
//! Then each move is checked against the core's folder rules on the row read;
//! a refusal (a move to `draft`, or one spec §8.5 does not name) answers its
//! code, and nothing moves. Then each envelope moves through `write.rs`
//! ([`Retry::Fresh`]), in the order of the request, each in a transaction of
//! its own. One purged between the check and its move is skipped and the
//! others still move; a move refused for another reason (the envelope
//! changed meanwhile) answers its code, and those before it stay moved: the
//! check cannot close that race without one transaction for all (D-0004).
//! The answer is the contract's `foldersResponse`, whose `envelopes` hold the
//! `envelopeSummary` of each envelope moved.
//!
//! **Templates.** An ID of `envelopeIds` may name a template (Plan 2.1,
//! D-0212): it is read with the envelopes, moves to the recycle bin and back
//! by the same folder rules as a draft, and its summary's `uri` is under
//! `/templates/`. A missing template is a missing envelope. The items of a
//! folder are envelopes only.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::{QueryRejection, RawPathParamsRejection};
use axum::extract::{Query, RawPathParams, Request, State};
use serde::{Deserialize, Serialize};
use signxline_core::EnvelopeId;
use signxline_core::envelope::{Action, EnvelopeStatus, Folder};
use signxline_store::{EnvelopeFilter, EnvelopeKind, EnvelopePrepRow, EnvelopeRow};
use time::OffsetDateTime;

use crate::envelopes::{
    PathParams, client_ip, now_millis, optional_json_body, store_error, transition_error,
};
use crate::error::ApiError;
use crate::guard::Caller;
use crate::json::parse_json;
use crate::list::{DEFAULT_COUNT, MAX_COUNT, MAX_IDS, end_position, parse_number};
use crate::model::{EnvelopeSummary, date_time, envelope_uri, opt_date_time};
use crate::names::{ContractType, RequestBody};
use crate::state::ApiState;
use crate::write::{Change, Fresh, Retry, Target, WriteError, write_envelope};

/// The path parameter that names the folder.
const FOLDER_ID_PARAM: &str = "folderId";

/// The system folders, in the order `GET /folders` lists them (D-0136).
pub const FOLDERS: [Folder; 4] = [
    Folder::Draft,
    Folder::Inbox,
    Folder::SentItems,
    Folder::RecycleBin,
];

// ------------------------------------------------------------- requests

/// The query of `GET /folders/{folderId}`: the paging parameters only; the
/// others the contract lists are ignored, and one of these given twice does
/// not parse.
#[derive(Debug, Default, Deserialize)]
pub struct FolderItemsQuery {
    #[serde(default)]
    pub start_position: Option<String>,
    #[serde(default)]
    pub count: Option<String>,
}

/// The body of `PUT /folders/{folderId}` (the contract's `foldersRequest`):
/// the envelopes to move. Its other fields are ignored.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoldersRequest {
    #[serde(default)]
    pub envelope_ids: Option<Vec<String>>,
}

impl RequestBody for FoldersRequest {
    const CONTRACT: ContractType = ContractType::FoldersRequest;
}

// ------------------------------------------------------------ responses

/// The contract's `folder`: one system folder, with its items when listed.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderResponse {
    pub folder_id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub uri: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_items: Option<Vec<FolderItem>>,
}

/// The contract's `foldersResponse`: the folders of `GET /folders`, or the
/// envelopes `PUT /folders/{folderId}` moved.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoldersResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub envelopes: Option<Vec<EnvelopeSummary>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folders: Option<Vec<FolderResponse>>,
}

/// The contract's `folderItemsResponse`, the answer of
/// `GET /folders/{folderId}`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderItemsResponse {
    /// How many envelopes this answer holds.
    pub result_set_size: String,
    /// How many the folder holds that the caller may see.
    pub total_set_size: String,
    pub start_position: String,
    /// The position of the last envelope in this answer, or `startPosition`
    /// when it holds none.
    pub end_position: String,
    /// The one folder, with its items.
    pub folders: Vec<FolderResponse>,
}

/// The contract's `folderItem_v2`: one envelope of a folder.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderItem {
    pub envelope_id: String,
    pub envelope_uri: String,
    pub folder_id: String,
    pub folder_uri: String,
    pub status: String,
    pub subject: String,
    pub sender_user_id: String,
    pub created_date_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_date_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_date_time: Option<String>,
    pub recipients_uri: String,
}

/// A folder's `uri`, relative to the account (`/folders/{folderId}`).
fn folder_uri(folder: Folder) -> String {
    format!("/folders/{}", folder.as_str())
}

/// A folder's `name`, as the published examples of the API have it (D-0183).
fn folder_name(folder: Folder) -> &'static str {
    match folder {
        Folder::Draft => "Draft",
        Folder::Inbox => "Inbox",
        Folder::SentItems => "Sent Items",
        Folder::RecycleBin => "Deleted Items",
    }
}

/// The contract's `folder` of `folder`, with `items` when given.
fn folder_response(folder: Folder, items: Option<Vec<FolderItem>>) -> FolderResponse {
    let id = folder.as_str();
    FolderResponse {
        folder_id: id.to_owned(),
        name: folder_name(folder).to_owned(),
        kind: id.to_owned(),
        uri: folder_uri(folder),
        folder_items: items,
    }
}

/// The contract's `folderItem_v2` of `row`.
fn folder_item(row: &EnvelopeRow) -> Result<FolderItem, ApiError> {
    let uri = envelope_uri(row.id);
    Ok(FolderItem {
        envelope_id: row.id.to_string(),
        folder_id: row.folder.as_str().to_owned(),
        folder_uri: folder_uri(row.folder),
        status: row.status.as_str().to_owned(),
        subject: row.email_subject.clone(),
        sender_user_id: row.sender_user_id.to_string(),
        created_date_time: date_time(row.created_at)?,
        sent_date_time: opt_date_time(row.sent_at)?,
        completed_date_time: opt_date_time(row.completed_at)?,
        recipients_uri: format!("{uri}/recipients"),
        envelope_uri: uri,
    })
}

// ------------------------------------------------------------- handlers

/// `Folders_GetFolders`: the four system folders. Its query parameters are
/// ignored.
pub async fn get_folders(_caller: Caller) -> Json<FoldersResponse> {
    Json(FoldersResponse {
        envelopes: None,
        folders: Some(FOLDERS.iter().map(|f| folder_response(*f, None)).collect()),
    })
}

/// `Folders_GetFolderItems`: the envelopes of the folder the caller may see
/// (module documentation).
pub async fn get_folder_items(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    query: Result<Query<FolderItemsQuery>, QueryRejection>,
) -> Result<Json<FolderItemsResponse>, ApiError> {
    let folder = path_folder(&params)?;
    let Query(query) = query.map_err(|_| ApiError::InvalidRequestParameter)?;
    let filter = EnvelopeFilter {
        folders: Some(vec![folder]),
        start: query
            .start_position
            .as_deref()
            .map_or(Ok(0), parse_number)?,
        count: query
            .count
            .as_deref()
            .map_or(Ok(DEFAULT_COUNT), parse_number)?
            .min(MAX_COUNT),
        kind: EnvelopeKind::Envelope,
        newest_first: false,
        senders: Vec::new(),
        order: Default::default(),
        descending: false,
        from: None,
        to: None,
        statuses: None,
        ids: None,
    };

    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let (rows, total) = tx
        .list_envelopes(caller.account.id, &caller.viewer, &filter)
        .await
        .map_err(store_error)?;
    tx.rollback().await.map_err(store_error)?;

    let items = rows
        .iter()
        .map(folder_item)
        .collect::<Result<Vec<_>, _>>()?;
    let returned = items.len();
    Ok(Json(FolderItemsResponse {
        result_set_size: returned.to_string(),
        total_set_size: total.to_string(),
        start_position: filter.start.to_string(),
        end_position: end_position(filter.start, returned).to_string(),
        folders: vec![folder_response(folder, Some(items))],
    }))
}

/// `Folders_PutFolderById`: moves the envelopes of `envelopeIds` to the
/// folder (module documentation). Answers `200` with `foldersResponse`.
pub async fn move_envelopes(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<FoldersResponse>, ApiError> {
    let to = path_folder(&params)?;
    let client_ip = client_ip(&req);
    let body: FoldersRequest = parse_json(&optional_json_body(req).await?)?;
    let ids = move_ids(&body.envelope_ids.unwrap_or_default())?;
    let kinds = check_moves(&state, &caller, &ids, to).await?;

    let mut moved = Vec::with_capacity(ids.len());
    let writer = caller.writer();
    for (id, kind) in ids.into_iter().zip(kinds) {
        let target = Target::of(kind, &state, &writer, id, client_ip.clone());
        let now = target.now;
        let written = write_envelope(&target, Retry::Fresh, move |fresh: &Fresh| {
            move_change(fresh, to, now)
        })
        .await;
        match written {
            Ok(summary) => moved.push(summary),
            // Purged since the check: the others still move (D-0004).
            Err(WriteError::Refused(
                ApiError::EnvelopeDoesNotExist | ApiError::TemplateDoesNotExist,
            )) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(Json(FoldersResponse {
        envelopes: Some(moved),
        folders: None,
    }))
}

/// The folder of the path. A path that is not UTF-8 names no folder.
fn path_folder(params: &PathParams) -> Result<Folder, ApiError> {
    let Ok(params) = params else {
        return Err(ApiError::FolderDoesNotExist);
    };
    let raw = params
        .iter()
        .find(|(key, _)| *key == FOLDER_ID_PARAM)
        .map(|(_, value)| value)
        .ok_or_else(|| ApiError::internal("route", &"a path parameter is missing"))?;
    Folder::parse(&raw.to_ascii_lowercase()).ok_or(ApiError::FolderDoesNotExist)
}

/// The envelope IDs of a move, each once, in the order of the request. None,
/// or more than [`MAX_IDS`], is refused before any is parsed; one that is no
/// GUID names no envelope.
fn move_ids(items: &[String]) -> Result<Vec<EnvelopeId>, ApiError> {
    if items.is_empty() || items.len() > MAX_IDS {
        return Err(ApiError::InvalidRequestParameter);
    }
    let mut seen = HashSet::new();
    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        let id: EnvelopeId = item
            .trim()
            .parse()
            .map_err(|_| ApiError::EnvelopeDoesNotExist)?;
        if seen.insert(id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// Reads every envelope and template of `ids` in one transaction, as the
/// caller may see it, and checks that each is there and may move to `to`.
/// Writes nothing. Answers the kind of each, in the order of `ids`: a
/// template moves to the recycle bin and back like a draft (D-0212).
async fn check_moves(
    state: &ApiState,
    caller: &Caller,
    ids: &[EnvelopeId],
    to: Folder,
) -> Result<Vec<EnvelopeKind>, ApiError> {
    let count = u32::try_from(ids.len()).map_err(|_| ApiError::InvalidRequestParameter)?;
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let mut rows = Vec::with_capacity(ids.len());
    // To somebody who acts for the owner, a template looks like no envelope
    // at all (D-0329).
    let kinds: &[EnvelopeKind] = if caller.permission().is_some() {
        &[EnvelopeKind::Envelope]
    } else {
        &[EnvelopeKind::Envelope, EnvelopeKind::Template]
    };
    for &kind in kinds {
        let filter = EnvelopeFilter {
            ids: Some(ids.to_vec()),
            // Every folder, so that the recycle bin is listed too (D-0004).
            folders: Some(FOLDERS.to_vec()),
            count,
            kind,
            newest_first: false,
            senders: Vec::new(),
            order: Default::default(),
            descending: false,
            from: None,
            to: None,
            statuses: None,
            start: 0,
        };
        let (found, _) = tx
            .list_envelopes(caller.account.id, &caller.viewer, &filter)
            .await
            .map_err(store_error)?;
        rows.extend(found);
    }

    let by_id: HashMap<EnvelopeId, &EnvelopeRow> = rows.iter().map(|row| (row.id, row)).collect();
    let mut found = Vec::with_capacity(ids.len());
    for id in ids {
        // The body names envelopes: a missing template is a missing envelope.
        found.push(*by_id.get(id).ok_or(ApiError::EnvelopeDoesNotExist)?);
    }
    let kinds = found.iter().map(|row| row.kind).collect();
    let now = now_millis(&*state.oauth.clock);
    for row in found {
        if caller
            .permission()
            .is_some_and(|p| p < move_permission(row, to))
        {
            return Err(ApiError::UserLacksPermissions);
        }
        let template = row.kind == EnvelopeKind::Template;
        if !template
            && row.status == EnvelopeStatus::Created
            && tx
                .bulk_frozen(caller.account.id, row.id)
                .await
                .map_err(store_error)?
        {
            return Err(ApiError::EnvelopeInvalidStatus);
        }

        // The core decides a move on the envelope's status and folder, and an
        // open one goes to the bin only while someone can still act.
        let recipients = if to == Folder::RecycleBin && row.status.is_open() {
            tx.recipients(caller.account.id, &caller.viewer, row.id, row.kind)
                .await
                .map_err(store_error)?
        } else {
            Vec::new()
        };
        let fresh = Fresh {
            template: None,
            steps: tx
                .load_steps(caller.account.id, row.id)
                .await
                .map_err(store_error)?,
            access: Vec::new(),
            // A template has no workflow, and the store reads envelopes' only.
            workflow: if template {
                None
            } else {
                tx.workflow(caller.account.id, row.id)
                    .await
                    .map_err(store_error)?
            },
            signing_date: String::new(),
            areas: Default::default(),
            laid: vec![],
            working_hashes: Default::default(),
            envelope: row.clone(),
            recipients,
            documents: Vec::new(),
            custom_fields: Vec::new(),
            prep: EnvelopePrepRow::default(),
            rules: None,
            account_fields: None,
            session: None,
            tabs: Vec::new(),
            signing_values: Vec::new(),
            adopted: Vec::new(),
        };
        move_transition(&fresh, to, now)?;
    }
    tx.rollback().await.map_err(store_error)?;
    Ok(kinds)
}

/// Check once for the whole batch and again on the locked row.
pub(crate) fn move_permission(row: &EnvelopeRow, to: Folder) -> signxline_store::Permission {
    use signxline_store::Permission::*;
    if to != Folder::RecycleBin || row.folder == to {
        Manage
    } else if row.status == EnvelopeStatus::Created {
        Send
    } else if row.status.is_open() {
        Edit
    } else {
        Manage
    }
}

pub(crate) fn move_transition(
    fresh: &Fresh,
    to: Folder,
    now: OffsetDateTime,
) -> Result<signxline_core::envelope::Transition, ApiError> {
    fresh
        .sender_action(&Action::Move(to), now)
        .map_err(transition_error)
}

/// The change of a move to `to` at `now`, with the moved envelope's
/// `envelopeSummary`. A move to the folder the envelope is in changes
/// nothing.
fn move_change(
    fresh: &Fresh,
    to: Folder,
    now: OffsetDateTime,
) -> Result<Change<EnvelopeSummary>, ApiError> {
    let transition = move_transition(fresh, to, now)?;
    let row = &fresh.envelope;
    let status = transition.state.status;
    // As the written row will have it: the time moves only with the status.
    let status_at = if status == row.status {
        row.last_status_at
    } else {
        now
    };
    let summary = EnvelopeSummary {
        envelope_id: row.id.to_string(),
        status: status.as_str().to_owned(),
        status_date_time: date_time(status_at)?,
        uri: match row.kind {
            EnvelopeKind::Envelope => envelope_uri(row.id),
            EnvelopeKind::Template => crate::templates::template_uri(row.id),
        },
    };
    Ok(Change::new(transition, summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_ids_parse() {
        let (a, b) = (EnvelopeId::new(), EnvelopeId::new());
        let items = [
            a.to_string(),
            format!(" {b} "),
            a.to_string().to_uppercase(),
        ];
        assert_eq!(move_ids(&items).unwrap(), vec![a, b]);
        // One that is no GUID names no envelope.
        assert_eq!(
            move_ids(&[a.to_string(), "not-a-guid".to_owned()]).unwrap_err(),
            ApiError::EnvelopeDoesNotExist
        );
        // None, or too many, whatever they are.
        assert_eq!(
            move_ids(&[]).unwrap_err(),
            ApiError::InvalidRequestParameter
        );
        let many: Vec<String> = (0..=MAX_IDS).map(|_| "x".to_owned()).collect();
        assert_eq!(
            move_ids(&many).unwrap_err(),
            ApiError::InvalidRequestParameter
        );
        let most: Vec<String> = (0..MAX_IDS).map(|_| a.to_string()).collect();
        assert_eq!(move_ids(&most).unwrap(), vec![a]);
    }

    #[test]
    fn folders_have_their_published_names() {
        for (folder, id, name) in [
            (Folder::Draft, "draft", "Draft"),
            (Folder::Inbox, "inbox", "Inbox"),
            (Folder::SentItems, "sentitems", "Sent Items"),
            (Folder::RecycleBin, "recyclebin", "Deleted Items"),
        ] {
            let f = folder_response(folder, None);
            assert_eq!(
                (f.folder_id.as_str(), f.name.as_str(), f.kind.as_str()),
                (id, name, id)
            );
            assert_eq!(f.uri, format!("/folders/{id}"));
            assert_eq!(Folder::parse(id), Some(folder));
        }
    }
}
