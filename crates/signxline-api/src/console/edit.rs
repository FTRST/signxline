use super::*;
use crate::notices::Notice;
use crate::recipients::PersonEdit;
use crate::{documents::FileEdit, envelopes::Gathered, write::Target};
use dependencies::Destroyed;
use serde::Deserialize;
use signxline_core::Secret;
use signxline_store::ConsoleReceipt;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    edits: Vec<Edit>,
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Edit {
    SetBrand {
        value: String,
    },
    SetSubject {
        value: String,
    },
    SetMessage {
        value: String,
    },
    AddFile {
        handle: String,
    },
    OrderFiles {
        ids: Vec<String>,
    },
    #[serde(rename_all = "camelCase")]
    ReplaceFile {
        id: String,
        handle: String,
        delete_ids: Vec<String>,
    },
    Notices {
        value: Notice,
    },
    Person(people::PersonInput),
    Place(fields::PlaceInput),
    Properties(fields::PropertiesInput),
    Duplicate(fields::CopyInput),
    Delete {
        id: String,
    },
    #[serde(rename_all = "camelCase")]
    RemovePerson {
        id: String,
        delete_ids: Vec<String>,
        assign: Vec<people::Assignment>,
    },
    #[serde(rename_all = "camelCase")]
    RemoveFile {
        id: String,
        delete_ids: Vec<String>,
    },
}

fn document(id: &str) -> Result<u32, ApiError> {
    signxline_core::envelope::caller_id(id).map_err(|_| ApiError::InvalidRequestParameter)
}

#[derive(Serialize)]
pub(super) struct Saved {
    #[serde(skip)]
    pub replayed: bool,
    /// Blobs no document needs any more, to delete after the commit.
    #[serde(skip)]
    pub removed: Vec<signxline_store::BlobMeta>,
    pub(super) r#ref: receipt::Receipt,
    pub(super) snapshot: read::Snapshot,
}

pub(super) enum Applied {
    Saved(Box<Saved>),
    /// Nothing is written yet: these access codes are hashed first, without
    /// a transaction open.
    Hash(Vec<Secret>),
}

pub(super) async fn apply_batch(
    ctx: &mut Context<'_>,
    input: read::Id,
    bytes: &[u8],
    hashes: Option<&[Secret]>,
) -> Result<Applied, ApiError> {
    let id = input.id;
    let writer = read::open(ctx, Operation::Save(input), id).await?;
    let invalid = || ApiError::InvalidRequestParameter;
    let key = receipt::key(
        ctx,
        policy::single(ctx.headers, "x-request-id").ok_or_else(invalid)?,
    )?;
    let expected = policy::single(ctx.headers, "if-match");
    if expected.is_none() && ctx.headers.contains_key("if-match") {
        return Err(invalid());
    }
    let (digest, existing) =
        receipt::lookup(ctx, &key, axum::http::Method::PATCH, bytes, expected).await?;
    if let Some(row) = existing {
        return Ok(Applied::Saved(Box::new(Saved {
            replayed: true,
            removed: vec![],
            r#ref: row.into(),
            snapshot: read::snapshot(ctx, input).await?,
        })));
    }
    revision::compare(expected, &revision::current(ctx, &writer, id).await?)?;
    if !policy::single(ctx.headers, "content-type")
        .is_some_and(|s| s.split(';').next() == Some("application/json"))
    {
        return Err(invalid());
    }
    let batch: Batch = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if batch.edits.is_empty() {
        return Err(invalid());
    }
    for edit in &batch.edits {
        if !super::permissions::offered(ctx.rights, edit.right()) {
            return Err(ApiError::UserLacksPermissions);
        }
        ctx.entry.require(edit.right())?
    }
    let codes: Vec<Secret> = batch
        .edits
        .iter()
        .filter_map(|edit| match edit {
            Edit::Person(person) => person.new_code(),
            _ => None,
        })
        .collect();
    if batch.edits.len() > crate::model::MAX_ITEMS {
        return Err(invalid());
    }
    let target = Target::new(ctx.state, &writer, id, None);
    let gathered = Gathered::read_in(ctx.tx, &target)
        .await?
        .ok_or(ApiError::Busy)?;
    let fresh = &gathered.fresh;
    for code in &codes {
        fresh.rules()?.check_access_code(code)?;
    }
    let Some(hashes) = hashes.or(codes.is_empty().then_some(&[])) else {
        return Ok(Applied::Hash(codes));
    };
    let mut hashes = hashes.iter().cloned();
    let (mut persons, mut leaving) = (vec![], vec![]);
    let (mut subject, mut message, mut notice) = (None, None, None);
    let mut brand = None;
    let mut placed = vec![];
    let (mut files, mut destroyed) = (vec![], vec![]);
    for edit in batch.edits {
        match edit {
            Edit::SetBrand { value } => {
                if brand.replace(value).is_some() {
                    return Err(invalid());
                }
            }
            Edit::SetSubject { value } => {
                crate::envelopes::check_text(Some(&value), None)?;
                subject = Some(value)
            }
            Edit::SetMessage { value } => {
                crate::envelopes::check_blurb(Some(&value))?;
                message = Some(value)
            }
            Edit::Notices { value } => notice = Some(value),
            Edit::Place(field) => placed.push(fields::FieldEdit::Place(field)),
            Edit::Properties(field) => placed.push(fields::FieldEdit::Properties(field)),
            Edit::Duplicate(field) => placed.push(fields::FieldEdit::Copy(field)),
            Edit::Delete { id } => placed.push(fields::FieldEdit::Delete(id)),
            Edit::Person(person) => {
                let hash = match person.new_code() {
                    Some(_) => Some(hashes.next().ok_or(ApiError::Internal)?),
                    None => None,
                };
                persons.push(person.edit(hash)?);
            }
            Edit::RemovePerson {
                id: old,
                delete_ids,
                assign,
            } => {
                let person = crate::recipients::checked_id(&old)?;
                persons.push(PersonEdit::Remove(person));
                leaving.push(people::Leaving {
                    person,
                    delete: delete_ids,
                    assign,
                });
            }
            Edit::AddFile { handle } => {
                let file = upload::consume(ctx, &key, &handle, Some(id)).await?;
                files.push(FileEdit::Add(file));
            }
            Edit::OrderFiles { ids } => {
                let ids = ids
                    .iter()
                    .map(|id| document(id))
                    .collect::<Result<_, _>>()?;
                files.push(FileEdit::Order(ids));
            }
            Edit::ReplaceFile {
                id: old,
                handle,
                delete_ids,
            } => {
                let old = document(&old)?;
                let file = upload::consume(ctx, &key, &handle, Some(id)).await?;
                files.push(FileEdit::Replace(old, file));
                destroyed.push(Destroyed {
                    document: old,
                    delete: delete_ids,
                    replaced: true,
                });
            }
            Edit::RemoveFile {
                id: old,
                delete_ids,
            } => {
                let old = document(&old)?;
                files.push(FileEdit::Remove(old));
                destroyed.push(Destroyed {
                    document: old,
                    delete: delete_ids,
                    replaced: false,
                });
            }
        }
    }
    // Those delete or reassign fields, so they come one at a time.
    if [placed.len(), destroyed.len(), leaving.len()]
        .into_iter()
        .filter(|&n| n > 0)
        .count()
        > 1
    {
        return Err(invalid());
    }
    if crate::workflow::unknown(fresh) {
        return Err(ApiError::EnvelopeInvalidStatus);
    }
    let mut change = crate::envelopes::draft_text(fresh, brand, subject, message, target.now)?;
    if let Some((id, _)) = change.brand {
        // The page offered a brand that is gone, or no longer for this person: its copy of the draft is old.
        crate::brands::may_choose(ctx.tx, fresh.envelope.account_id, writer.viewer.owner, id)
            .await
            .map_err(|e| match e {
                ApiError::InvalidParameterAt { .. } => ApiError::RevisionChanged,
                e => e,
            })?;
    }
    crate::documents::edit_files(ctx.state, fresh, files, &mut change)?;
    dependencies::validate_dependencies(ctx, &gathered, &destroyed, &mut change).await?;
    if let Some(notice) = notice {
        crate::notices::edit_notices(fresh, notice, &mut change)?;
    }
    people::check_unlocked(fresh, &persons)?;
    crate::recipients::edit_people(fresh, persons, &mut change, target.now)?;
    people::reassign(&gathered, &leaving, &mut change)?;
    let defaults = fields::edit(
        &gathered,
        placed,
        &mut change,
        !ctx.entry.allows("properties"),
    )?;
    ctx.entry
        .check_changes(fresh, &gathered.tabs, &defaults, &change, None)?;
    crate::workflow::check_edit(fresh, &change)?;
    let removed = crate::write::save_draft(ctx.tx, &target, fresh, change).await?;
    let snapshot = read::snapshot(ctx, input).await?;
    ctx.access.owner = Some(fresh.envelope.sender_user_id);
    ctx.access.version = Some(snapshot.version);
    ctx.access.affected_ids.push(id.to_string());
    let row = ConsoleReceipt {
        digest,
        kind: "envelope".into(),
        id: id.to_string(),
        revision: Some(snapshot.revision.clone()),
    };
    ctx.tx
        .save_receipt(&key, &row, ctx.now + time::Duration::hours(24))
        .await
        .map_err(store_error)?;
    Ok(Applied::Saved(Box::new(Saved {
        replayed: false,
        removed,
        r#ref: row.into(),
        snapshot,
    })))
}
impl Edit {
    pub(super) fn right(&self) -> &'static str {
        match self {
            Self::SetBrand { .. } | Self::SetSubject { .. } | Self::SetMessage { .. } => "messages",
            Self::Notices { .. } => "notices",
            Self::AddFile { .. } | Self::ReplaceFile { .. } => "files",
            Self::RemoveFile { .. } | Self::OrderFiles { .. } => "organize",
            Self::Person(_) | Self::RemovePerson { .. } => "people",
            Self::Place(_) => "place",
            Self::Duplicate(_) => "duplicate",
            Self::Delete { .. } => "delete",
            Self::Properties(_) => "properties",
        }
    }
}
