//! How a signer comes in (Plan 1.5 spec §5): opening a link or a view
//! ([`open`]), the access code ([`enter_code`]) and leaving ([`leave`]).
//!
//! These are the only ways to write for a signer before their turn and before
//! the access code. None takes the caller's word for what happened: each does
//! it itself and records it in the same transaction. They tell nothing of the
//! envelope and change none of its rows, so the envelope keeps its version. The
//! audit chain can't fork, since the store locks the envelope's row before the
//! session's.

pub mod phone;
use std::collections::BTreeMap;
use std::sync::Arc;

use signxline_core::access_code::check_code;
use signxline_core::audit::Actor;
use signxline_core::envelope::{Action, Effect, RecipientStatus, apply};
use signxline_core::{Secret, UserId};
use signxline_oauth::random;
use signxline_store::{
    BlobMeta, Checked, CodeAttempt, CodeLock, LinkUse, LostCode, LostCodes, RecipientAt,
    RecipientRow, RecipientViewRow, SessionGrant, Settled, SigningSessionRow, Tx, ViewUse, Viewer,
};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tracing::Instrument;
use uuid::Uuid;

use crate::connect;
use crate::envelopes::{now_millis, store_error};
use crate::error::{ApiError, unfinished};
use crate::state::ApiState;
use crate::views::return_to;
use crate::write::{
    self, Barred, Fresh, Target, WriteError, Writer, append_audit, audit_effect, check_host,
    check_session,
};

/// What a token is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Door {
    /// An invitation's link.
    Link,
    /// A recipient view.
    View,
}

/// A session as [`open`] has just made it.
pub struct Opened {
    pub session: SigningSessionRow,
    /// The session's secret, for its cookie. Only its hash is stored.
    pub secret: Secret,
    pub writer: Writer,
    /// The view it was opened by.
    pub view: Option<RecipientViewRow>,
}

/// What became of a token.
pub enum Opening {
    Opened(Box<Opened>),
    /// A link that worked once. There is nothing left to sign, and no more is
    /// told.
    Ended,
    /// A view that was opened before or has expired: its page goes back to the
    /// sender's app.
    Spent(Box<RecipientViewRow>),
    Unknown,
}

/// What became of a code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeEntry {
    Right,
    Wrong,
    /// Not looked at: the signer isn't asked for one now, or can't try any for
    /// a while. [`Fresh::load_for_signer`](crate::write::Fresh::load_for_signer)
    /// says which.
    NotTried,
}

/// Opens a session with `token`, and records it.
pub async fn open(
    state: &ApiState,
    door: Door,
    token: &str,
    client_ip: Option<String>,
) -> Result<Opening, WriteError> {
    let (id, secret) = (Uuid::new_v4(), random::token());
    let (token, hash) = (random::hash(token), random::hash(secret.expose()));
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let Some(place) = tx
        .signing_place(token, door == Door::View)
        .await
        .map_err(store_error)?
    else {
        return Ok(Opening::Unknown);
    };
    tx = crate::timers::enter(tx, state, &place).await?;
    let now = now_millis(&*state.oauth.clock);
    let (action, mut session, at, view) = match door {
        Door::Link => {
            let used = tx.open_signing_link(token, id, hash, now).await;
            match used.map_err(store_error)? {
                LinkUse::Opened(session, at) => ("link_opened", *session, at, None),
                LinkUse::Ended => return Ok(Opening::Ended),
                LinkUse::Unknown => return Ok(Opening::Unknown),
            }
        }
        Door::View => {
            let used = tx.open_recipient_view(token, id, hash, now).await;
            match used.map_err(store_error)? {
                ViewUse::Opened(view, session, at) => ("view_opened", *session, at, Some(*view)),
                ViewUse::Spent(view) => return Ok(Opening::Spent(Box::new(view))),
                ViewUse::Unknown => return Ok(Opening::Unknown),
            }
        }
    };
    let mut grant = SessionGrant {
        member: session.member,
        hold: session.hold,
        session: id,
        secret_hash: hash,
        at,
    };
    let discard = admit(&mut *tx, state, &mut session, &mut grant, now).await?;
    let writer = signer(&mut *tx, grant, session.host).await?;
    let target = Target {
        kind: signxline_store::EnvelopeKind::Envelope,
        state,
        writer: &writer,
        envelope_id: at.envelope,
        now,
        client_ip,
    };
    record(&mut *tx, &target, &at, action, []).await?;
    if grant.member.is_some() {
        crate::signing_groups::holds(&mut *tx, &target, false).await?;
    }
    commit(tx).await?;
    crate::intake::discard(&state.blobs, &discard).await;
    Ok(Opening::Opened(Box::new(Opened {
        session,
        secret,
        writer,
        view,
    })))
}

/// The signer whose session `id` holds, for whoever has its secret; else
/// [`WriteError::SessionOver`]. This says nothing about how far they are.
pub async fn resume(
    state: &ApiState,
    id: Uuid,
    secret_hash: [u8; 32],
) -> Result<Writer, WriteError> {
    resume_session(state, id, secret_hash, false).await
}

/// Lets a member in who has given the code, if there is one and nobody of the
/// group is at work. Returns the signature images of the former holder that
/// are no longer needed, to be deleted after the commit.
async fn admit(
    tx: &mut dyn Tx,
    state: &ApiState,
    session: &mut SigningSessionRow,
    grant: &mut SessionGrant,
    now: OffsetDateTime,
) -> Result<Vec<BlobMeta>, WriteError> {
    if session.member.is_some() && session.hold.is_none() && session.access_ok {
        let writer = signer(tx, *grant, false).await?;
        let mut t = Target::new(state, &writer, grant.at.envelope, None);
        t.now = now;
        crate::signing_groups::holds(tx, &t, false).await?;
        let images = write::adopted_images(tx, &grant.at).await?;
        match tx
            .enter_hold(grant, state.session_idle, now)
            .await
            .map_err(store_error)?
        {
            signxline_store::Hold::Mine { number, .. } => {
                grant.hold = Some(number);
                session.hold = grant.hold;
                return Ok(write::without_row(tx, grant.at.account, images).await?);
            }
            signxline_store::Hold::Busy => {}
            signxline_store::Hold::Over => return Err(WriteError::SessionOver),
        }
    }
    Ok(vec![])
}

/// Only a check of the waiting screen retries admission.
pub async fn retry_hold(state: &ApiState, grant: SessionGrant) -> Result<Writer, WriteError> {
    resume_session(state, grant.session, grant.secret_hash, true).await
}

async fn resume_session(
    state: &ApiState,
    id: Uuid,
    secret_hash: [u8; 32],
    retry: bool,
) -> Result<Writer, WriteError> {
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let (_, place) = tx
        .session_for_redirect(id, secret_hash)
        .await
        .map_err(store_error)?
        .ok_or(WriteError::SessionOver)?;
    tx = crate::timers::enter(tx, state, &place).await?;
    let now = now_millis(&*state.oauth.clock);
    let held = tx.signing_session(id, secret_hash, state.session_idle, now);
    let (mut session, at) = held
        .await
        .map_err(store_error)?
        .ok_or(WriteError::SessionOver)?;
    let mut grant = SessionGrant {
        member: session.member,
        hold: session.hold,
        session: id,
        secret_hash,
        at,
    };
    let discard = if retry {
        admit(&mut *tx, state, &mut session, &mut grant, now).await?
    } else {
        vec![]
    };
    let writer = signer(&mut *tx, grant, session.host).await?;
    if grant.member.is_some() {
        let mut t = Target::new(state, &writer, at.envelope, None);
        t.now = now;
        crate::signing_groups::holds(&mut *tx, &t, false).await?;
    }
    commit(tx).await?;
    crate::intake::discard(&state.blobs, &discard).await;
    Ok(writer)
}

/// Where the page of the session `id` goes with `event`, or at a session that
/// doesn't hold, without one, with the event that fits. None without a view,
/// and for whoever hasn't the session's secret.
pub async fn way_back(
    state: &ApiState,
    id: Uuid,
    secret_hash: [u8; 32],
    event: Option<&str>,
) -> Result<Option<String>, ApiError> {
    // It only reads: no write lock (#118).
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let found = tx.session_for_redirect(id, secret_hash).await;
    let Some((session, at)) = found.map_err(store_error)? else {
        return Ok(None);
    };
    let view = match session.view {
        Some(hash) => tx.recipient_view(hash).await.map_err(store_error)?,
        None => None,
    };
    let Some(view) = view else {
        return Ok(None);
    };
    let event = match event {
        Some(event) => event,
        // The sender has changed the recipient.
        None if session.auth_version != at.auth_version => "exception",
        None if session.ended_at.is_none() => "session_timeout",
        None if session.read_only => "viewing_complete",
        None => match recipient(&mut *tx, &at).await?.status {
            RecipientStatus::Completed => "signing_complete",
            RecipientStatus::Declined => "decline",
            _ => "cancel",
        },
    };
    Ok(Some(return_to(&view, event)))
}

/// Takes `code` as the signer `writer` typed it. The attempt is counted and
/// committed before the code is looked at, so that codes tried at once all
/// count (spec §5.4).
///
/// It goes on when the caller doesn't wait for it: whoever hangs up can't keep
/// a wrong code out of the trail.
pub async fn enter_code(
    state: Arc<ApiState>,
    writer: Writer,
    client_ip: Option<String>,
    code: Secret,
) -> Result<CodeEntry, WriteError> {
    let entry = async move { try_code(&state, &writer, client_ip, code).await };
    tokio::spawn(entry.in_current_span())
        .await
        .map_err(unfinished("access code task"))?
}

async fn try_code(
    state: &ApiState,
    writer: &Writer,
    client_ip: Option<String>,
    code: Secret,
) -> Result<CodeEntry, WriteError> {
    let grant = grant(writer)?;
    let mut target = Target::new(state, writer, grant.at.envelope, client_ip);
    let idle = state.session_idle;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    tx = crate::timers::require_live(tx, state, &grant.at).await?;
    target.stamp();
    // A code challenge precedes admission. begin_code_attempt checks it again.
    if grant.member.is_some() {
        tx.challenge_session(&grant, idle, target.now)
            .await
            .map_err(store_error)?
            .ok_or(WriteError::SessionOver)?;
    } else {
        check_session(&mut *tx, &target, &grant).await?;
    }
    settle_lost(&mut *tx, state, &grant.at, target.now).await?;
    let attempt = tx.begin_code_attempt(&grant, idle, target.now).await;
    let attempt = attempt.map_err(store_error)?;
    commit(tx).await?;
    let CodeAttempt::Allowed { number, hash, .. } = attempt else {
        return Ok(CodeEntry::NotTried);
    };

    let check = tokio::task::spawn_blocking(move || check_code(&hash, &code))
        .await
        .map_err(unfinished("access code check"))?;

    let mut tx = state.store.begin().await.map_err(store_error)?;
    tx = crate::timers::require_live(tx, state, &grant.at).await?;
    target.stamp();
    let images = if grant.member.is_some() {
        crate::signing_groups::holds(&mut *tx, &target, false).await?;
        write::adopted_images(&mut *tx, &grant.at).await?
    } else {
        vec![]
    };
    let settled = tx.settle_code_attempt(&grant, idle, target.now, number, &check);
    let settled = settled.await.map_err(store_error)?;
    // The right code can take the place over from another member.
    let discard = write::without_row(&mut *tx, grant.at.account, images).await?;
    let at = &grant.at;
    if !matches!(settled, Settled::Refused) {
        phone::result(
            &mut *tx,
            at,
            false,
            matches!(settled, Settled::Right | Settled::Over),
            target.now,
        )
        .await?;
    }
    match settled {
        Settled::Right => record(&mut *tx, &target, at, "access_code_accepted", []).await?,
        // It let nobody in, but it was given.
        Settled::Over => {
            let ended = [("session_ended", "true".to_owned())];
            record(&mut *tx, &target, at, "access_code_accepted", ended).await?;
        }
        Settled::Wrong { .. } => record(&mut *tx, &target, at, "access_code_failed", []).await?,
        // Recorded by whoever settled it: `settle_lost`, or `settle_removed`.
        Settled::Refused => {}
    }
    if grant.member.is_some() {
        crate::signing_groups::holds(&mut *tx, &target, false).await?;
    }
    if let Settled::Wrong { locks: Some(lock) } = &settled {
        tell_lock(&mut *tx, &target, &grant.at, lock.clone()).await?;
    }
    commit(tx).await?;
    crate::intake::discard(&state.blobs, &discard).await;
    match settled {
        Settled::Right => Ok(CodeEntry::Right),
        // Refused: the check took so long that the attempt has counted as
        // wrong already, or the recipient went meanwhile, as the caller sees
        // when it goes on.
        Settled::Wrong { .. } | Settled::Refused => Ok(CodeEntry::Wrong),
        Settled::Over => Err(WriteError::SessionOver),
    }
}

/// How many recipients [`settle_lost_codes`] takes care of in one call.
const LOST_AT_ONCE: u32 = 1000;

/// Settles as wrong the attempts at an access code whose check never came
/// back, because the server stopped or the database failed, and tells of the
/// locks they led to. The workers call it; the recipient's next attempt does
/// the same. Returns for how many recipients there was something to do. One
/// that fails is left for the next call.
pub async fn settle_lost_codes(state: &ApiState) -> Result<u64, ApiError> {
    let now = now_millis(&*state.oauth.clock);
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let found = tx.recipients_with_lost_codes(now, LOST_AT_ONCE).await;
    let found = found.map_err(store_error)?;
    tx.rollback().await.map_err(store_error)?;
    let mut settled = 0;
    for at in found {
        let one = async {
            let mut tx = state.store.begin().await.map_err(store_error)?;
            let any = settle_lost(&mut *tx, state, &at, now).await?;
            tx.commit().await.map_err(store_error)?;
            Ok::<_, ApiError>(any)
        };
        match one.await {
            Ok(any) => settled += u64::from(any),
            // Logged where it was made.
            Err(_) => tracing::warn!(envelope = %at.envelope, "lost access codes stay unsettled"),
        }
    }
    Ok(settled)
}

/// Settles the lost attempts of `at` in `tx`, and records them and the locks
/// that nobody has told of. False if there was nothing. The events are the
/// recipient's, as they were at the time; from where the codes were typed,
/// nobody knows any more.
async fn settle_lost(
    tx: &mut (dyn Tx + '_),
    state: &ApiState,
    at: &RecipientAt,
    now: OffsetDateTime,
) -> Result<bool, ApiError> {
    let lost = tx.settle_lost_codes(at, now).await.map_err(store_error)?;
    if lost == LostCodes::default() {
        return Ok(false);
    }
    let account = tx.get_account(at.account).await.map_err(store_error)?;
    let writer = Writer::system(account.ok_or_else(gone)?);
    let target = Target {
        kind: signxline_store::EnvelopeKind::Envelope,
        state,
        writer: &writer,
        envelope_id: at.envelope,
        now,
        client_ip: None,
    };
    record_lost(&mut *tx, &target, at, lost.attempts).await?;
    for lock in lost.locks {
        tell_lock(&mut *tx, &target, at, lock).await?;
    }
    Ok(true)
}

/// Records in `tx` the attempts of `at` that are still open, and their locks,
/// before the recipient is deleted and these with them. Connect doesn't hear of
/// such a lock: nobody waits for that recipient any more.
pub(crate) async fn settle_removed(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    at: &RecipientAt,
) -> Result<(), ApiError> {
    let open = tx.settle_open_codes(at).await.map_err(store_error)?;
    // The address is of whoever removes them.
    let target = Target {
        kind: signxline_store::EnvelopeKind::Envelope,
        client_ip: None,
        ..*target
    };
    record_lost(&mut *tx, &target, at, open.attempts).await?;
    for lock in open.locks {
        record_lock(&mut *tx, &target, at, &lock).await?;
    }
    Ok(())
}

async fn record_lost(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    at: &RecipientAt,
    attempts: Vec<LostCode>,
) -> Result<(), ApiError> {
    for LostCode { by, started_at } in attempts {
        let details = [
            ("unfinished", "true".to_owned()),
            ("started_at", rfc3339(started_at)?),
        ];
        record_as(&mut *tx, target, at, by, "access_code_failed", details).await?;
    }
    Ok(())
}

fn rfc3339(at: OffsetDateTime) -> Result<String, ApiError> {
    at.format(&Rfc3339)
        .map_err(|e| ApiError::internal("entry", &e))
}

/// Records `lock` in `tx`, by the recipient as they were when it began, and
/// queues its Connect message if it is still theirs. The store gives each lock
/// once.
async fn tell_lock(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    at: &RecipientAt,
    lock: CodeLock,
) -> Result<(), ApiError> {
    record_lock(&mut *tx, target, at, &lock).await?;
    announce_lock(tx, target, at, lock.auth_version).await
}

async fn record_lock(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    at: &RecipientAt,
    lock: &CodeLock,
) -> Result<(), ApiError> {
    let details = [("locked_at", rfc3339(lock.began_at)?)];
    let by = lock.by.clone();
    record_as(tx, target, at, by, "recipient_locked", details).await
}

/// Queues Connect's `recipient-authenticationfailed` in `tx`: once, at the lock,
/// and only if the recipient still has the `auth_version` that was locked. A
/// sender who has changed the person or the code since then would take it for a
/// lock of the new ones. The trail has its own events for the codes, so the
/// core's isn't added.
async fn announce_lock(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    at: &RecipientAt,
    auth_version: u32,
) -> Result<(), ApiError> {
    let fresh = Fresh::read_held(&mut *tx, target).await?;
    let same = |r: &&RecipientRow| r.recipient_id_guid == at.guid;
    let now = fresh.recipients.iter().find(same);
    if now.is_none_or(|r| r.auth_version != auth_version) {
        return Ok(());
    }
    let action = Action::AuthenticationFailed {
        recipient_id: at.recipient,
    };
    // Refused once they or the envelope have finished. The code is still asked
    // for then, but nobody waits for them any more.
    let Ok(next) = apply(&fresh.state(), &action, target.now) else {
        return Ok(());
    };
    let events: Vec<_> = next
        .effects
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::Connect {
                event,
                recipient_id,
            } => Some((event, recipient_id)),
            _ => None,
        })
        .collect();
    connect::enqueue(tx, target, fresh.envelope.sender_user_id, &events).await
}

/// The host of `writer`'s session hands the device over: their session becomes
/// the guest's, with a secret of its own, and every other session and view of
/// the recipient ends (D-0256).
pub async fn hand_over(
    state: &ApiState,
    writer: &Writer,
    client_ip: Option<String>,
) -> Result<Opened, WriteError> {
    let grant = grant(writer)?;
    let mut target = Target::new(state, writer, grant.at.envelope, client_ip);
    let (id, secret) = (Uuid::new_v4(), random::token());
    let hash = random::hash(secret.expose());
    let mut tx = state.store.begin().await.map_err(store_error)?;
    tx = crate::timers::require_live(tx, state, &grant.at).await?;
    target.stamp();
    if !check_host(&mut *tx, &target, &grant).await? {
        return Err(WriteError::SessionOver);
    }
    let mut pictures = Vec::new();
    for adopted in tx
        .adopted_signatures(&grant.at)
        .await
        .map_err(store_error)?
    {
        let meta = tx.get_blob_meta(grant.at.account, adopted.blob).await;
        pictures.extend(meta.map_err(store_error)?);
    }
    let given = tx.hand_over(&grant, id, hash, state.session_idle, target.now);
    let Some((session, at)) = given.await.map_err(store_error)? else {
        // It isn't the guest's turn any more.
        return Err(WriteError::Barred(Barred::Waiting));
    };
    record(&mut *tx, &target, &at, "guest_handed_over", []).await?;
    let view = match session.view {
        Some(hash) => tx.recipient_view(hash).await.map_err(store_error)?,
        None => None,
    };
    let grant = SessionGrant {
        member: session.member,
        hold: session.hold,
        session: id,
        secret_hash: hash,
        at,
    };
    let writer = signer(&mut *tx, grant, false).await?;
    commit(tx).await?;
    crate::intake::discard(&state.blobs, &pictures).await;
    Ok(Opened {
        session,
        secret,
        writer,
        view,
    })
}

/// The guest of `writer`'s session says that they are the one named.
pub async fn confirm_guest(
    state: &ApiState,
    writer: &Writer,
    client_ip: Option<String>,
) -> Result<(), WriteError> {
    let grant = grant(writer)?;
    let mut target = Target::new(state, writer, grant.at.envelope, client_ip);
    let mut tx = state.store.begin().await.map_err(store_error)?;
    tx = crate::timers::require_live(tx, state, &grant.at).await?;
    target.stamp();
    check_session(&mut *tx, &target, &grant).await?;
    let done = tx.confirm_guest(&grant, state.session_idle, target.now);
    if done.await.map_err(store_error)? == Checked::Refused {
        return Err(WriteError::Barred(Barred::Guest));
    }
    record(&mut *tx, &target, &grant.at, "guest_confirmed", []).await?;
    commit(tx).await
}

/// Ends the session of the target's signer or host, who leaves.
pub async fn leave(target: &Target<'_>) -> Result<(), WriteError> {
    let grant = grant(target.writer)?;
    let mut tx = target.state.store.begin().await.map_err(store_error)?;
    tx = crate::timers::require_live(tx, target.state, &grant.at).await?;
    if !check_host(&mut *tx, target, &grant).await? {
        check_session(&mut *tx, target, &grant).await?;
    }
    let ended = tx.end_signing_session(
        &grant,
        target.state.session_idle,
        now_millis(&*target.state.oauth.clock),
    );
    if ended.await.map_err(store_error)? == Checked::Refused {
        return Err(WriteError::SessionOver);
    }
    if grant.member.is_some() {
        crate::signing_groups::holds(&mut *tx, target, true).await?;
    }
    commit(tx).await
}

fn grant(writer: &Writer) -> Result<SessionGrant, ApiError> {
    writer
        .signer()
        .ok_or_else(|| ApiError::internal("entry", &"a signer without a session"))
}

fn gone() -> ApiError {
    ApiError::internal("entry", &"a session without its envelope")
}

/// Who may see every envelope: only for the server's own reads, whose answers
/// the signer doesn't get.
fn anyone() -> Viewer {
    Viewer::new(UserId::new(), true)
}

pub(crate) async fn recipient(
    tx: &mut (dyn Tx + '_),
    at: &RecipientAt,
) -> Result<RecipientRow, ApiError> {
    let rows = tx
        .recipients(
            at.account,
            &anyone(),
            at.envelope,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await;
    let mut rows = rows.map_err(store_error)?.into_iter();
    rows.find(|r| r.recipient_id_guid == at.guid)
        .ok_or_else(gone)
}

/// The writer that the signer of `grant` is. What a host does is recorded as
/// theirs, not the guest's.
async fn signer(
    tx: &mut (dyn Tx + '_),
    grant: SessionGrant,
    host: bool,
) -> Result<Writer, ApiError> {
    let at = grant.at;
    let anyone = anyone();
    let account = tx.get_account(at.account).await.map_err(store_error)?;
    let envelope = tx
        .get_envelope(
            at.account,
            at.envelope,
            &anyone,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await;
    let row = recipient(&mut *tx, &at).await?;
    let member = match grant.member {
        Some(id) => Some(tx.member(id).await.map_err(store_error)?.ok_or_else(gone)?),
        None => None,
    };
    let writer = Writer::recipient(
        account.ok_or_else(gone)?,
        envelope
            .map_err(store_error)?
            .ok_or_else(gone)?
            .sender_user_id,
        grant,
        member.as_ref().map_or_else(|| row.person(), Into::into),
    );
    Ok(match row.host {
        Some(h) if host => writer.for_audit(Actor::User {
            id: h.user,
            name: h.name,
        }),
        _ if host => return Err(ApiError::internal("entry", &"a host without a guest")),
        _ => writer,
    })
}

/// Adds `action` about the recipient `at` to the envelope's trail in `tx`,
/// which holds the lock of the envelope's row.
async fn record<const N: usize>(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    at: &RecipientAt,
    action: &'static str,
    more: [(&str, String); N],
) -> Result<(), ApiError> {
    let status = tx
        .get_envelope(
            at.account,
            at.envelope,
            &target.writer.viewer,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?
        .ok_or(ApiError::EnvelopeDoesNotExist)?
        .status;
    let mut details = BTreeMap::from([("recipient_id".to_owned(), at.recipient.to_string())]);
    details.extend(more.map(|(name, value)| (name.to_owned(), value)));
    let event = (audit_effect(action, details), status);
    append_audit(tx, target, vec![event]).await
}

/// [`record`], with an event by `by` instead of the target's writer.
async fn record_as<const N: usize>(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    at: &RecipientAt,
    by: Actor,
    action: &'static str,
    more: [(&str, String); N],
) -> Result<(), ApiError> {
    let writer = target.writer.for_audit(by);
    let target = Target {
        kind: signxline_store::EnvelopeKind::Envelope,
        state: target.state,
        writer: &writer,
        envelope_id: target.envelope_id,
        now: target.now,
        client_ip: target.client_ip.clone(),
    };
    record(tx, &target, at, action, more).await
}

async fn commit(tx: Box<dyn Tx + '_>) -> Result<(), WriteError> {
    tx.commit()
        .await
        .map_err(|e| WriteError::AtCommit(ApiError::internal("store commit", &e)))
}
