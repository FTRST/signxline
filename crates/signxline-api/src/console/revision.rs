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
        .edit_revision(
            writer.account.id,
            id,
            &writer.viewer,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?
        .map(|n| n.to_string())
        .ok_or(ApiError::EnvelopeDoesNotExist)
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
