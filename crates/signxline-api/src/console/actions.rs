//! Does what was reviewed, once.
use super::*;
use crate::write::{Before, Guard, Target, WriteError, Writer};
use review::{Action, Guarded, Proposal, Seal};
use serde::Deserialize;
use signxline_store::{ConsoleReceipt, ReceiptKey};

#[derive(Clone, Copy, PartialEq, Deserialize)]
pub(super) struct ActionKey {
    pub id: EnvelopeId,
    pub action: Action,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    proposal: Proposal,
    token: String,
    /// Warnings of the review, by their whole text.
    acknowledged: Vec<String>,
}

pub(super) enum Confirmed {
    Saved(Box<edit::Saved>),
    Trial(Box<Guarded>),
}

/// Answers from the receipt of this request if there is one. Otherwise `tried`
/// says why the action failed, or it still has to be tried.
pub(super) async fn confirm(
    ctx: &mut Context<'_>,
    input: ActionKey,
    bytes: &[u8],
    tried: Option<ApiError>,
    losses: usize,
) -> Result<Confirmed, ApiError> {
    let writer = read::open(ctx, Operation::Act(input), input.id).await?;
    let invalid = || ApiError::InvalidRequestParameter;
    let request = policy::single(ctx.headers, "x-request-id").ok_or_else(invalid)?;
    let key = receipt::key(ctx, request)?;
    let expected = policy::single(ctx.headers, "if-match");
    if expected.is_none() && ctx.headers.contains_key("if-match") {
        return Err(invalid());
    }
    let method = axum::http::Method::POST;
    let (digest, existing) = receipt::lookup(ctx, &key, method, bytes, expected).await?;
    if let Some(row) = existing {
        return Ok(Confirmed::Saved(Box::new(edit::Saved {
            replayed: true,
            removed: vec![],
            r#ref: row.into(),
            snapshot: read::snapshot(ctx, read::Id { id: input.id }).await?,
        })));
    }
    if let Some(error) = tried {
        return Err(error);
    }
    let revision = revision::current(ctx, &writer, input.id).await?;
    revision::compare(expected, &revision)?;
    if losses >= 3 {
        return Err(ApiError::Busy);
    }
    let given: Confirmation = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if given.proposal.action != input.action {
        return Err(invalid());
    }
    let begun = review::begin(ctx, input.id, (writer, revision), &given.proposal).await?;
    let review::Begun::Trial(trial) = begun else {
        return Err(ApiError::ReviewChanged);
    };
    let door = policy::door(ctx.uri)?;
    let resend = given.proposal.resend == Some(true);
    let headers = ctx.headers.clone();
    let expires = ctx.grant.expires_at;
    let guard = |seal| Confirm {
        seal,
        token: given.token,
        acknowledged: given.acknowledged,
        door,
        resend,
        headers,
        expires: std::sync::Mutex::new(expires),
        key,
        digest,
    };
    Ok(Confirmed::Trial(Box::new(trial.guarded(guard))))
}

/// Lets the action through only if it does what was confirmed, by somebody who
/// still may, and notes that it did.
struct Confirm {
    seal: Seal,
    token: String,
    acknowledged: Vec<String>,
    door: policy::Door,
    resend: bool,
    headers: HeaderMap,
    /// Another tab can have extended a visit since this request came in.
    expires: std::sync::Mutex<OffsetDateTime>,
    key: ReceiptKey,
    digest: Vec<u8>,
}

impl Confirm {
    /// The login may have ended or changed since the request was checked.
    async fn allowed(
        &self,
        tx: &mut dyn Tx,
        state: &ApiState,
        writer: &Writer,
    ) -> Result<(), ApiError> {
        let now = state.oauth.clock.now();
        let policy::Entered { grant, entry, .. } =
            policy::authenticate(tx, &self.headers, self.door, now, None).await?;
        if entry != self.seal.entry {
            return Err(ApiError::UserLacksPermissions);
        }
        entry.action(self.seal.action, None)?;
        let (user, account) = (self.key.actor, self.key.account);
        if (grant.user_id, grant.account_id, &grant.scope) != (user, Some(account), &self.key.scope)
        {
            return Err(ApiError::UserAuthenticationFailed);
        }
        // write_once already holds the account lock.
        let rights = tx
            .read_rights(account, user)
            .await
            .map_err(store_error)?
            .ok_or(ApiError::UserAuthenticationFailed)?;
        if !rights.has(signxline_core::rights::Right::Send)
            || rights.has(signxline_core::rights::Right::Admin) != writer.viewer.is_admin()
        {
            return Err(ApiError::UserLacksPermissions);
        }
        *self.expires.lock().map_err(|_| ApiError::Internal)? = grant.expires_at;
        Ok(())
    }
}

#[async_trait::async_trait]
impl Guard for Confirm {
    fn seal(&self) -> &Seal {
        &self.seal
    }
    /// The login before the envelope, as every request of the console.
    async fn first(&self, tx: &mut dyn Tx, target: &Target<'_>) -> Result<(), WriteError> {
        self.allowed(tx, target.state, target.writer).await?;
        let now = target.state.oauth.clock.now();
        let done = tx.console_receipt(&self.key, now).await;
        if done.map_err(store_error)?.is_some() {
            // The same request got here first.
            return Err(WriteError::Lost);
        }
        if let policy::Door::Visit(id) = self.door {
            tx.touch_console_visit(id, now).await.map_err(store_error)?;
        }
        Ok(())
    }

    async fn last(
        &self,
        tx: &mut dyn Tx,
        target: &Target<'_>,
        before: Before<'_>,
    ) -> Result<(), WriteError> {
        // The envelope's lock may have taken its time.
        let now = target.state.oauth.clock.now();
        let expires = *self.expires.lock().map_err(|_| ApiError::Internal)?;
        if now >= expires {
            return Err(ApiError::UserAuthenticationFailed.into());
        }
        let plan = before.fresh.workflow.as_ref();
        let plan = plan.and_then(crate::workflow::schedule);
        if self.seal.action == Action::Send
            && plan.is_some_and(|rule| crate::workflow::deadline(rule, now).is_err())
        {
            return Err(ApiError::ReviewChanged.into());
        }
        let owner = before.fresh.envelope.sender_user_id;
        let version = before.fresh.envelope.version + 1;
        let review = review::effects(tx, target, before, &self.seal).await?;
        if review.token.as_deref() != Some(self.token.as_str()) {
            return Err(ApiError::ReviewChanged.into());
        }
        if !review
            .warnings
            .iter()
            .all(|w| self.acknowledged.contains(w))
        {
            return Err(ApiError::InvalidRequestParameter.into());
        }
        let revision = tx
            .edit_revision(
                target.writer.account.id,
                target.envelope_id,
                &target.writer.viewer,
                target.kind,
            )
            .await
            .map_err(store_error)?;
        let row = ConsoleReceipt {
            digest: self.digest.clone(),
            kind: "envelope".into(),
            id: target.envelope_id.to_string(),
            revision: revision.map(|r| r.to_string()),
        };
        tx.save_receipt(&self.key, &row, now + time::Duration::hours(24))
            .await
            .map_err(store_error)?;
        tx.append_console_access(&signxline_store::ConsoleAccess {
            at: now,
            kind: self.seal.action.name(),
            request_id: Some(self.key.request.clone()),
            outcome: "success",
            actor: Some(self.key.actor),
            owner: Some(owner),
            client: self.seal.entry.client(),
            visit_kind: Some(self.seal.entry.kind()),
            envelope: Some(target.envelope_id),
            affected_ids: vec![target.envelope_id.to_string()],
            version: Some(version),
            account: Some(self.key.account),
        })
        .await
        .map_err(store_error)?;
        // The visit was locked before the envelope.
        if let policy::Door::Visit(id) = self.door
            && let Some(event) = visit::result(self.seal.entry, self.seal.action, self.resend)
        {
            visit::close(tx, id, &self.headers, event, now).await?;
        }
        Ok(())
    }
}
