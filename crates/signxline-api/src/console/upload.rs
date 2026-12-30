use super::*;
use crate::{
    intake::{self, Received},
    model::date_time,
    write::{Target, Writer},
};
use axum::{extract::Multipart, http::Method};
use sha2::{Digest, Sha256};
use signxline_oauth::random::hash;
use signxline_store::{ConsoleReceipt, ConsoleUpload, NewJob, ReceiptKey};
use time::Duration;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Stage {
    pub(super) handle: String,
    name: String,
    expires_at: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateDraft {
    handle: String,
}

pub(super) async fn receive(
    state: State<Arc<ApiState>>,
    headers: HeaderMap,
    uri: Uri,
    mut parts: Multipart,
) -> Result<Response, ApiError> {
    // Check the grant before buffering a file. Release the login lock while
    // streaming and check again with the target in the write transaction.
    run(
        state.clone(),
        headers.clone(),
        uri.clone(),
        Operation::Upload(None),
    )
    .await?;
    let invalid = || ApiError::InvalidRequestParameter;
    let mut envelope = None;
    let mut file = None;
    let budget = intake::Budget::new(&state.config);
    while let Some(mut part) = parts.next_field().await.map_err(intake::multipart_error)? {
        match part.name() {
            Some("envelopeId") if envelope.is_none() => {
                let value = part.text().await.map_err(intake::multipart_error)?;
                envelope = Some(value.parse().map_err(|_| invalid())?);
            }
            Some("file") if file.is_none() => {
                let name = part
                    .file_name()
                    .filter(|n| !n.trim().is_empty() && !n.contains(['\0', '/', '\\']))
                    .ok_or_else(invalid)?
                    .to_owned();
                let file_extension = intake::file_extension(None, &name);
                intake::check_extension(&*state.converter, &file_extension)?;
                let mut bytes = Vec::new();
                while let Some(chunk) = part.chunk().await.map_err(intake::multipart_error)? {
                    budget.fits((bytes.len() + chunk.len()) as u64)?;
                    bytes.extend_from_slice(&chunk);
                }
                intake::check_content(1, &file_extension, &bytes)?;
                file = Some(Received {
                    document_id: 1,
                    order: 1,
                    name,
                    file_extension,
                    transform_pdf_fields: false,
                    bytes: bytes.into(),
                    html: None,
                    reflow: None,
                });
            }
            _ => return Err(invalid()),
        }
    }
    let file = file.ok_or_else(invalid)?;
    dispatch(
        state,
        headers,
        uri,
        Operation::Upload(envelope),
        None,
        Some(file),
    )
    .await
}

fn request(ctx: &Context<'_>) -> Result<ReceiptKey, ApiError> {
    receipt::key(
        ctx,
        policy::single(ctx.headers, "x-request-id").ok_or(ApiError::InvalidRequestParameter)?,
    )
}
pub(super) async fn recover(
    ctx: &mut Context<'_>,
    key: &ReceiptKey,
    row: &ConsoleReceipt,
) -> Result<(Stage, Option<EnvelopeId>), ApiError> {
    let handle = console::upload_handle(&ctx.state.oauth, &key.scope, &key.request)
        .expose()
        .to_owned();
    let file = ctx
        .tx
        .console_upload(key, hash(&handle), ctx.now, false)
        .await
        .map_err(store_error)?
        .filter(|f| f.meta.id.to_string() == row.id)
        .ok_or(ApiError::ResourceNotFound)?;
    Ok((
        Stage {
            handle,
            name: file.name,
            expires_at: date_time(file.expires)?,
        },
        file.envelope,
    ))
}

/// Where an upload is stored, and until when it can be used.
#[derive(Clone)]
pub(super) struct Place {
    pub account: signxline_store::Account,
    pub blob: signxline_core::BlobId,
    expires: OffsetDateTime,
}

pub(super) enum Upload {
    Store(Place),
    Answer(Stage, bool),
}

pub(super) async fn stage(
    ctx: &mut Context<'_>,
    id: Option<EnvelopeId>,
    doc: &Received,
    staged: Option<&(Place, signxline_store::BlobMeta)>,
) -> Result<Upload, ApiError> {
    let auth = policy::authorize_console(
        ctx,
        Resource {
            operation: Operation::Upload(id),
            envelope_id: id,
        },
    )
    .await?;
    ctx.entry.target(id)?;
    let account = auth.account.ok_or(ApiError::UserLacksPermissions)?;
    let key = request(ctx)?;
    let expected = policy::single(ctx.headers, "if-match");
    if ctx.headers.contains_key("if-match") && (expected.is_none() || id.is_none()) {
        return Err(ApiError::InvalidRequestParameter);
    }
    // Multipart boundaries can change between attempts.
    let input = serde_json::to_vec(&(id, &doc.name, Sha256::digest(&doc.bytes).to_vec()))
        .map_err(|_| ApiError::Internal)?;
    let (digest, existing) = receipt::lookup(ctx, &key, Method::POST, &input, expected).await?;
    if let Some(row) = existing {
        let (result, bound) = recover(ctx, &key, &row).await?;
        if bound != id {
            return Err(ApiError::ResourceNotFound);
        }
        return Ok(Upload::Answer(result, true));
    }
    // Room for a few envelopes that were begun and left. What becomes part of an
    // envelope or expires doesn't count.
    let (files, bytes) = ctx
        .tx
        .staged_uploads(&key, ctx.now)
        .await
        .map_err(store_error)?;
    let most = ctx.state.config.envelope_max_bytes.saturating_mul(4);
    if files >= crate::model::MAX_ITEMS as u64
        || bytes.saturating_add(doc.bytes.len() as u64) > most
    {
        return Err(ApiError::RequestTooLarge);
    }
    if let Some(id) = id {
        let snap = read::snapshot(ctx, read::Id { id }).await?;
        revision::compare(expected, &snap.revision)?;
        if !snap.rights.contains(&"save") {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        ctx.access.version = Some(snap.version);
    }
    let handle = console::upload_handle(&ctx.state.oauth, &key.scope, &key.request)
        .expose()
        .to_owned();
    let Some((place, meta)) = staged.cloned() else {
        let q = crate::limits::limits(ctx.tx, ctx.state, account.id).await?;
        crate::limits::check_storage(ctx.tx, q, account.id, doc.bytes.len() as u64).await?;
        let place = Place {
            blob: signxline_core::BlobId::new(),
            expires: ctx.now + Duration::hours(1),
            account,
        };
        // It is recorded before the object is stored, and runs when no
        // request can still be storing it.
        ctx.tx
            .enqueue_job(NewJob {
                kind: crate::jobs::UPLOAD_EXPIRY.into(),
                payload: serde_json::json!({"accountId":place.account.id,"blobId":place.blob}),
                run_at: Some(place.expires + Duration::hours(1)),
                max_attempts: 168,
                ..Default::default()
            })
            .await
            .map_err(store_error)?;
        return Ok(Upload::Store(place));
    };
    let expires = place.expires;
    if meta.account_id != account.id {
        return Err(ApiError::UserLacksPermissions);
    }
    let blob = meta.id;
    let file = ConsoleUpload {
        envelope: id,
        meta,
        name: doc.name.clone(),
        extension: doc.file_extension.clone(),
        expires,
    };
    ctx.tx
        .insert_upload(&key, hash(&handle), &file)
        .await
        .map_err(store_error)?;
    let row = ConsoleReceipt {
        digest,
        kind: "upload".into(),
        id: blob.to_string(),
        revision: None,
    };
    ctx.tx
        .save_receipt(&key, &row, ctx.now + Duration::hours(24))
        .await
        .map_err(store_error)?;
    ctx.access.affected_ids.push(blob.to_string());
    Ok(Upload::Answer(
        Stage {
            handle,
            name: file.name,
            expires_at: date_time(expires)?,
        },
        false,
    ))
}

/// Takes the staged file of `handle` for the envelope `id`, or for a new one.
/// It can be taken once.
pub(super) async fn consume(
    ctx: &mut Context<'_>,
    key: &ReceiptKey,
    handle: &str,
    id: Option<EnvelopeId>,
) -> Result<ConsoleUpload, ApiError> {
    ctx.tx
        .console_upload(key, hash(handle), ctx.now, true)
        .await
        .map_err(store_error)?
        .filter(|f| f.envelope == id)
        .ok_or(ApiError::ResourceNotFound)
}

pub(super) async fn create_draft(
    ctx: &mut Context<'_>,
    bytes: &[u8],
) -> Result<edit::Saved, ApiError> {
    let auth = policy::authorize_console(
        ctx,
        Resource {
            operation: Operation::Create,
            envelope_id: None,
        },
    )
    .await?;
    let key = request(ctx)?;
    if ctx.headers.contains_key("if-match")
        || !policy::single(ctx.headers, "content-type")
            .is_some_and(|v| v.split(';').next() == Some("application/json"))
    {
        return Err(ApiError::InvalidRequestParameter);
    }
    let (digest, existing) = receipt::lookup(ctx, &key, Method::POST, bytes, None).await?;
    if let Some(row) = existing {
        let id = row.id.parse().map_err(|_| ApiError::Internal)?;
        return Ok(edit::Saved {
            replayed: true,
            removed: vec![],
            r#ref: row.into(),
            snapshot: read::snapshot(ctx, read::Id { id }).await?,
        });
    }
    let input: CreateDraft =
        serde_json::from_slice(bytes).map_err(|_| ApiError::InvalidRequestParameter)?;
    let file = consume(ctx, &key, &input.handle, None).await?;
    let user = ctx
        .tx
        .get_user(key.actor)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::UserAuthenticationFailed)?;
    let writer = Writer::user(
        auth.account.ok_or(ApiError::UserLacksPermissions)?,
        auth.viewer,
        user.name,
    );
    let id = EnvelopeId::new();
    let target = Target::new(ctx.state, &writer, id, None);
    crate::envelopes::create_staged(ctx.tx, &target, file).await?;
    let snapshot = read::snapshot(ctx, read::Id { id }).await?;
    ctx.access.owner = Some(key.actor);
    ctx.access.version = Some(snapshot.version);
    ctx.access.affected_ids.push(id.to_string());
    let row = ConsoleReceipt {
        digest,
        kind: "envelope".into(),
        id: id.to_string(),
        revision: Some(snapshot.revision.clone()),
    };
    ctx.tx
        .save_receipt(&key, &row, ctx.now + Duration::hours(24))
        .await
        .map_err(store_error)?;
    Ok(edit::Saved {
        replayed: false,
        removed: vec![],
        r#ref: row.into(),
        snapshot,
    })
}
