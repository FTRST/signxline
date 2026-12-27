use super::*;
use crate::write::Writer;

#[derive(Serialize)]
pub(super) struct Lock {
    pub kind: &'static str,
    pub id: EnvelopeId,
    pub reason: &'static str,
}

pub(super) async fn current(
    ctx: &mut Context<'_>,
    writer: &Writer,
    id: EnvelopeId,
) -> Result<String, ApiError> {
    ctx.tx
        .edit_revision(writer.account.id, id, &writer.viewer)
        .await
        .map_err(store_error)?
        .map(|n| n.to_string())
        .ok_or(ApiError::EnvelopeDoesNotExist)
}

#[allow(dead_code)]
pub(super) struct Precondition {
    pub id: EnvelopeId,
    pub revision: Option<String>,
}

#[allow(dead_code)]
pub(super) async fn check_revision(
    ctx: &mut Context<'_>,
    input: Precondition,
) -> Result<(), ApiError> {
    let id = input.id;
    let writer = read::open(ctx, Operation::Snapshot(read::Id { id }), id).await?;
    compare(input.revision.as_deref(), &current(ctx, &writer, id).await?)
}

pub(super) fn compare(expected: Option<&str>, revision: &str) -> Result<(), ApiError> {
    if expected.ok_or(ApiError::RevisionRequired)? != format!("\"{revision}\"") {
        return Err(ApiError::RevisionChanged);
    }
    Ok(())
}

#[test]
fn quoted_revision() {
    assert_eq!(compare(None, "2").unwrap_err().status(), 428);
    for stale in ["2", "*", "\"1\"", "W/\"2\""] {
        assert_eq!(compare(Some(stale), "2").unwrap_err().status(), 412);
    }
    assert!(compare(Some("\"2\""), "2").is_ok());
}
