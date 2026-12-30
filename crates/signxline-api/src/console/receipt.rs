use super::*;
use aws_lc_rs::hmac;
use signxline_store::{ConsoleReceipt, ReceiptKey};

#[derive(Serialize)]
pub(super) struct Receipt {
    pub kind: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}
impl From<ConsoleReceipt> for Receipt {
    fn from(row: ConsoleReceipt) -> Self {
        Self {
            kind: row.kind,
            id: row.id,
            revision: row.revision,
        }
    }
}

pub(super) fn key(ctx: &Context<'_>, request: &str) -> Result<ReceiptKey, ApiError> {
    if request.is_empty()
        || request.len() > 128
        || !request
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Err(ApiError::InvalidRequestParameter);
    }
    Ok(ReceiptKey {
        actor: ctx.grant.user_id,
        account: ctx.grant.account_id.ok_or(ApiError::UserLacksPermissions)?,
        scope: ctx.grant.scope.clone(),
        request: request.into(),
    })
}

pub(super) async fn lookup(
    ctx: &mut Context<'_>,
    key: &ReceiptKey,
    method: axum::http::Method,
    bytes: &[u8],
    expected: Option<&str>,
) -> Result<(Vec<u8>, Option<ConsoleReceipt>), ApiError> {
    // A body may hold an access code, which a plain digest would let a reader
    // of the database guess. Only the caller has this key, for as long as the
    // receipt's scope.
    let secret = hmac::Key::new(hmac::HMAC_SHA256, ctx.secret.expose().as_bytes());
    let mut hash = hmac::Context::with_key(&secret);
    for part in [
        method.as_str().as_bytes(),
        ctx.uri.path().as_bytes(),
        bytes,
        expected.unwrap_or_default().as_bytes(),
    ] {
        hash.update(&(part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    let digest = hash.sign().as_ref().to_vec();
    // Authentication holds the login lock through commit, including across different targets.
    let existing = ctx
        .tx
        .console_receipt(key, ctx.now)
        .await
        .map_err(store_error)?;
    if existing.as_ref().is_some_and(|row| row.digest != digest) {
        return Err(ApiError::ReceiptConflict);
    }
    Ok((digest, existing))
}

pub(super) async fn receipt(ctx: &mut Context<'_>) -> Result<Receipt, ApiError> {
    let auth = policy::authorize_console(
        ctx,
        Resource {
            operation: Operation::Receipt,
            envelope_id: None,
        },
    )
    .await?;
    let request = ctx
        .uri
        .path()
        .rsplit('/')
        .next()
        .ok_or(ApiError::InvalidRequestParameter)?;
    let key = key(ctx, request)?;
    let row = ctx
        .tx
        .console_receipt(&key, ctx.now)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::ResourceNotFound)?;
    let (result, envelope) = match row.kind.as_str() {
        "upload" => {
            let (stage, bound) = upload::recover(ctx, &key, &row).await?;
            let mut result = Receipt::from(row);
            result.id = stage.handle;
            (result, bound)
        }
        "envelope" => {
            let id = row.id.parse().map_err(|_| ApiError::Internal)?;
            (row.into(), Some(id))
        }
        _ => return Err(ApiError::ResourceNotFound),
    };
    ctx.entry.target(envelope)?;
    let Some(id) = envelope else {
        return Ok(result);
    };
    ctx.access.envelope = Some(id);
    if !ctx
        .tx
        .lock_envelope(
            key.account,
            &auth.viewer,
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?
    {
        return Err(ApiError::EnvelopeDoesNotExist);
    }
    Ok(result)
}
