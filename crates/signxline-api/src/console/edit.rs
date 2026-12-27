use super::*;
use crate::write::{Fresh, Target};
use serde::Deserialize;
use signxline_store::ConsoleReceipt;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    edits: Vec<Edit>,
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Edit {
    SetSubject { value: String },
    SetMessage { value: String },
}

#[derive(Serialize)]
pub(super) struct Saved {
    #[serde(skip)]
    pub replayed: bool,
    pub(super) r#ref: receipt::Receipt,
    pub(super) snapshot: read::Snapshot,
}

pub(super) async fn apply_batch(
    ctx: &mut Context<'_>,
    input: read::Id,
    bytes: &[u8],
) -> Result<Saved, ApiError> {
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
        return Ok(Saved {
            replayed: true,
            r#ref: row.into(),
            snapshot: read::snapshot(ctx, input).await?,
        });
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
    let (mut subject, mut message) = (None, None);
    for edit in batch.edits {
        match edit {
            Edit::SetSubject { value } => {
                crate::envelopes::check_text(Some(&value), None)?;
                subject = Some(value)
            }
            Edit::SetMessage { value } => {
                crate::envelopes::check_blurb(Some(&value))?;
                message = Some(value)
            }
        }
    }
    let target = Target::new(ctx.state, &writer, id, None);
    let fresh = Fresh::read(ctx.tx, &target).await?;
    let change = crate::envelopes::draft_text(&fresh, subject, message, target.now)?;
    crate::workflow::check_edit(&fresh, &change)?;
    crate::write::save_text(ctx.tx, &target, &fresh, change).await?;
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
    Ok(Saved {
        replayed: false,
        r#ref: row.into(),
        snapshot,
    })
}
