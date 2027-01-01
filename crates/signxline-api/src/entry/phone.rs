//! Phone proof for signing and downloads. Only a session ID goes to the queue.
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use signxline_core::SecretPurpose;
use signxline_sms::{Number, Outcome};
use signxline_store::{Job, NewJob, PhoneCheck, PhoneCode, PhoneLimits};
use time::Duration;

pub const SEND: &str = "send_phone_code";
pub const EXPIRE: &str = "expire_phone_code";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    index: usize,
    way: Way,
}
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Way {
    Text,
    Call,
}

pub enum Request {
    Send(Choice),
    Check(Secret),
}

#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Challenge {
    numbers: Vec<String>,
    calls: bool,
    pub unavailable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    way: Option<String>,
    refused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_seconds: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lock_seconds: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked_until: Option<String>,
}

fn number(s: &str) -> Result<Number, ApiError> {
    Number::international(s).map_err(|_| ApiError::Internal)
}
fn calls(state: &ApiState, check: &PhoneCheck) -> bool {
    check.key().0 != "sms" && state.texter.as_ref().is_some_and(|p| p.calls())
}

pub fn seconds_left(end: OffsetDateTime, now: OffsetDateTime) -> i64 {
    (end - now).as_seconds_f64().ceil().max(0.0) as i64
}

// Rolling windows. Times are milliseconds, including on PostgreSQL.
fn retry(l: &PhoneLimits, now: OffsetDateTime) -> Result<Option<OffsetDateTime>, ApiError> {
    [(1, 30000), (5, 900000), (20, 86400000)]
        .into_iter()
        .filter_map(|(count, period)| l.requests.iter().rev().nth(count - 1).map(|t| *t + period))
        .max()
        .map(|ms| {
            OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
                .map_err(|_| ApiError::Internal)
        })
        .transpose()
        .map(|t| t.filter(|t| *t > now))
}

async fn live(
    tx: &mut dyn Tx,
    g: &SessionGrant,
    now: OffsetDateTime,
) -> Result<Option<PhoneCode>, ApiError> {
    let Some(c) = tx.phone_code(g.session).await.map_err(store_error)? else {
        return Ok(None);
    };
    if c.guid != g.at.guid || c.version != g.at.auth_version || c.expires <= now {
        tx.forget_phone_code(g.session).await.map_err(store_error)?;
        return Ok(None);
    }
    Ok(Some(c))
}

pub async fn challenge(
    tx: &mut dyn Tx,
    state: &ApiState,
    g: &SessionGrant,
    check: &PhoneCheck,
) -> Result<Challenge, ApiError> {
    let now = now_millis(&*state.oauth.clock);
    let l = tx.phone_limits(&g.at).await.map_err(store_error)?;
    let c = live(tx, g, now).await?;
    let unavailable = state.texter.is_none();
    let retry_at = retry(&l, now)?;
    Ok(Challenge {
        numbers: check
            .numbers
            .iter()
            .map(|s| number(s).map(|n| n.masked()))
            .collect::<Result<_, _>>()?,
        calls: calls(state, check),
        unavailable,
        sender_name: None,
        index: c
            .as_ref()
            .and_then(|c| check.numbers.iter().position(|n| n == &c.number)),
        way: c.as_ref().map(|c| c.way.clone()),
        refused: c.as_ref().is_some_and(|c| c.status == "refused"),
        expires_at: c
            .filter(|c| c.encrypted.is_some() && !unavailable)
            .map(|c| rfc3339(c.expires))
            .transpose()?,
        locked_until: l
            .locked_until
            .filter(|t| *t > now)
            .map(rfc3339)
            .transpose()?,
        retry_seconds: retry_at.map(|end| seconds_left(end, now)),
        lock_seconds: l
            .locked_until
            .filter(|end| *end > now)
            .map(|end| seconds_left(end, now)),
        retry_at: retry_at.map(rfc3339).transpose()?,
    })
}

fn digits() -> String {
    // Reject the short last interval so every six-digit string is equally likely.
    loop {
        let n = u32::from_le_bytes(random::bytes());
        if n < 4_294_000_000 {
            return format!("{:06}", n % 1_000_000);
        }
    }
}

fn open(state: &ApiState, c: &PhoneCode) -> Result<Vec<u8>, ApiError> {
    state
        .oauth
        .keyring
        .open_secret(
            SecretPurpose::PhoneCode,
            &c.job.to_string(),
            c.encrypted.as_ref().ok_or(ApiError::Internal)?,
        )
        .map_err(|_| ApiError::Internal)
}

pub(super) async fn result(
    tx: &mut dyn Tx,
    at: &RecipientAt,
    phone: bool,
    pass: bool,
    now: OffsetDateTime,
) -> Result<(), ApiError> {
    let result = json!({"status":if pass{"Pass"}else{"Fail"},"eventTimestamp":rfc3339(now)?});
    tx.authentication_result(at, phone, &result.to_string())
        .await
        .map_err(store_error)
}

pub async fn enter(
    state: &ApiState,
    writer: &Writer,
    download: Option<[u8; 32]>,
    request: Request,
    ip: Option<String>,
) -> Result<CodeEntry, WriteError> {
    let g = grant(writer)?;
    let at = &g.at;
    let tx = state.store.begin().await.map_err(store_error)?;
    let mut tx = crate::timers::require_live(tx, state, at).await?;
    let t = Target::new(state, writer, at.envelope, ip);
    let now = t.now;
    let idle = if let Some(hash) = download {
        let d = tx
            .download_session(&hash)
            .await
            .map_err(store_error)?
            .ok_or(WriteError::SessionOver)?;
        if d.expires_at <= now
            || d.envelope != at.envelope
            || d.kind != signxline_store::DownloadKind::Sealed
            || d.target
                != signxline_store::DownloadTarget::recipient(at.guid, at.auth_version, None)
            || hash[..16] != g.session.as_bytes()[..]
        {
            return Err(WriteError::SessionOver);
        }
        std::time::Duration::from_secs(1200)
    } else {
        state.session_idle
    };
    let session = tx
        .challenge_session(&g, idle, now)
        .await
        .map_err(store_error)?
        .ok_or(WriteError::SessionOver)?;
    let r = recipient(&mut *tx, at).await?;
    let barred = WriteError::Barred(Barred::Phone);
    if r.host.is_some()
        || g.member.is_some()
        || r.status == RecipientStatus::Created
        || session.phone_proved_at.is_some()
        || (r.access_code_hash.is_some() && !session.access_ok)
    {
        return Err(barred);
    }
    let check = r.check.ok_or(barred)?;
    let mut l = tx.phone_limits(at).await.map_err(store_error)?;
    if l.locked_until.is_some_and(|end| end > now) || state.texter.is_none() {
        return Ok(CodeEntry::NotTried);
    }
    if l.locked_until.take().is_some() {
        l.failures = 0
    }
    let entry = match request {
        Request::Send(choice) => {
            if retry(&l, now)?.is_some() {
                return Ok(CodeEntry::NotTried);
            }
            let invalid = || WriteError::Refused(ApiError::InvalidRequestParameter);
            let way = match choice.way {
                Way::Text => "text",
                Way::Call if calls(state, &check) => "call",
                _ => return Err(invalid()),
            };
            let number = check.numbers.get(choice.index).ok_or_else(invalid)?.clone();
            let ms = (now.unix_timestamp_nanos() / 1_000_000) as i64;
            l.requests.retain(|v| *v > ms - 86400000);
            l.requests.push(ms);
            let expires = now + Duration::minutes(10);
            let job = tx
                .enqueue_job(NewJob {
                    kind: SEND.into(),
                    payload: json!(g.session),
                    ..Default::default()
                })
                .await
                .map_err(store_error)?;
            tx.enqueue_job(NewJob {
                kind: EXPIRE.into(),
                payload: json!(g.session),
                run_at: Some(expires),
                ..Default::default()
            })
            .await
            .map_err(store_error)?;
            let encrypted = state.oauth.keyring.seal_secret(
                SecretPurpose::PhoneCode,
                &job.to_string(),
                digits().as_bytes(),
            );
            tx.save_phone_code(
                g.session,
                &PhoneCode {
                    guid: at.guid,
                    version: at.auth_version,
                    number,
                    way: way.into(),
                    encrypted: Some(encrypted),
                    expires,
                    job,
                    status: "queued".into(),
                    download,
                },
            )
            .await
            .map_err(store_error)?;
            CodeEntry::NotTried
        }
        Request::Check(input) => {
            let Some(c) = live(&mut *tx, &g, now)
                .await?
                .filter(|c| c.encrypted.is_some() && c.download == download)
            else {
                commit(tx).await?;
                return Ok(CodeEntry::NotTried);
            };
            let right = aws_lc_rs::constant_time::verify_slices_are_equal(
                &open(state, &c)?,
                input.expose().as_bytes(),
            )
            .is_ok();
            let masked = number(&c.number)?.masked();
            let details = [("way", c.way.clone()), ("number", masked.clone())];
            result(&mut *tx, at, true, right, now).await?;
            if right {
                l.failures = 0;
                tx.forget_phone_code(g.session).await.map_err(store_error)?;
                let proof = json!({"way":c.way,"number":masked,"eventTimestamp":rfc3339(now)?});
                tx.prove_phone(g.session, now, &proof.to_string())
                    .await
                    .map_err(store_error)?;
                if download.is_some() {
                    tx.keep_phone_proof(g.session, at, download, false)
                        .await
                        .map_err(store_error)?;
                }
                record(&mut *tx, &t, at, "phone_code_accepted", details).await?;
                CodeEntry::Right
            } else {
                l.failures += 1;
                record(&mut *tx, &t, at, "phone_code_failed", details.clone()).await?;
                if l.failures >= 5 {
                    l.locked_until = Some(now + Duration::minutes(15));
                    tx.forget_phone_codes(at).await.map_err(store_error)?;
                    record(&mut *tx, &t, at, "phone_locked", details).await?;
                    announce_lock(&mut *tx, &t, at, at.auth_version).await?;
                }
                CodeEntry::Wrong
            }
        }
    };
    tx.save_phone_limits(at, &l).await.map_err(store_error)?;
    commit(tx).await?;
    Ok(entry)
}

/// A lease lost after reservation leaves an uncertain send. Only a definite
/// busy response can put that job back in the queue.
pub async fn run(state: &ApiState, job: &Job) -> Result<(), crate::jobs::JobFailure> {
    let work = match job.kind.as_str() {
        SEND => Work::Send {
            retry: job.attempts < job.max_attempts,
        },
        EXPIRE => Work::Expire,
        _ => return Ok(()),
    };
    let id = serde_json::from_value(job.payload.clone()).map_err(|_| unfinished())?;
    deliver(state, id, job.id, work).await.map_err(|e| {
        if e.code() == "ACCOUNT_SUSPENDED" {
            crate::jobs::JobFailure::Permanent("account suspended".into())
        } else {
            unfinished()
        }
    })
}

fn unfinished() -> crate::jobs::JobFailure {
    crate::jobs::JobFailure::Retry("phone delivery unfinished".into())
}

/// A failed job may have reached the provider. Never start a send here.
pub async fn settle(
    state: &ApiState,
    job: Uuid,
    session: Uuid,
) -> Result<(), crate::jobs::JobFailure> {
    deliver(state, session, signxline_core::JobId(job), Work::Settle)
        .await
        .map_err(|_| unfinished())
}

enum Work {
    Send { retry: bool },
    Expire,
    Settle,
}

async fn deliver(
    state: &ApiState,
    id: Uuid,
    job: signxline_core::JobId,
    work: Work,
) -> Result<(), ApiError> {
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let Some((at, hash)) = tx.phone_place(id).await.map_err(store_error)? else {
        return Ok(());
    };
    if !tx
        .lock_envelope(
            at.account,
            &anyone(),
            at.envelope,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?
    {
        return Ok(());
    }
    let now = now_millis(&*state.oauth.clock);
    if matches!(work, Work::Expire) {
        if tx
            .phone_code(id)
            .await
            .map_err(store_error)?
            .is_some_and(|c| c.expires <= now)
        {
            tx.forget_phone_code(id).await.map_err(store_error)?;
        }
        return tx.commit().await.map_err(store_error);
    }
    // The code may already have been used or replaced. Only the worker
    // that takes the reservation records the result.
    if let Some((way, masked)) = tx.take_phone_send(job.0, id).await.map_err(store_error)? {
        audit_send(&mut *tx, state, &at, way, masked, Outcome::InDoubt).await?;
        return tx.commit().await.map_err(store_error);
    }
    let Work::Send { retry } = work else {
        return Ok(());
    };
    let Some(mut c) = tx.phone_code(id).await.map_err(store_error)? else {
        return Ok(());
    };
    if c.job != job || c.status != "queued" {
        return Ok(());
    }
    let to = number(&c.number)?;
    if c.expires <= now {
        tx.forget_phone_code(id).await.map_err(store_error)?;
        return tx.commit().await.map_err(store_error);
    }

    let Some((s, current)) = tx
        .session_for_redirect(id, hash)
        .await
        .map_err(store_error)?
    else {
        return Ok(());
    };
    let valid = if let Some(h) = c.download {
        tx.download_session(&h)
            .await
            .map_err(store_error)?
            .is_some_and(|d| d.expires_at > now)
    } else {
        s.last_seen_at + state.session_idle > now
            && s.created_at + signxline_store::SIGNING_SESSION_MAX > now
    };
    if !valid
        || s.ended_at.is_some()
        || current.guid != c.guid
        || current.auth_version != c.version
        || s.auth_version != c.version
        || !matches!(
            crate::timers::expire_if_due(&mut *tx, state, at.account, at.envelope).await?,
            crate::timers::Gate::Live
        )
    {
        tx.forget_phone_code(id).await.map_err(store_error)?;
        return tx.commit().await.map_err(store_error);
    }

    if let Err(e) = crate::limits::available(&mut *tx, at.account, false).await {
        if e.code() == "ACCOUNT_SUSPENDED" {
            c.status = "refused".into();
            c.encrypted = None;
            tx.save_phone_code(id, &c).await.map_err(store_error)?;
            tx.commit().await.map_err(store_error)?;
        }
        return Err(e);
    }
    let code = String::from_utf8(open(state, &c)?).map_err(|_| ApiError::Internal)?;
    c.status = "reserved".into();
    tx.reserve_phone_send(job.0, id, &c.way, &to.masked())
        .await
        .map_err(store_error)?;
    tx.save_phone_code(id, &c).await.map_err(store_error)?;
    tx.commit().await.map_err(store_error)?;
    let outcome = match &state.texter {
        Some(p) if c.way == "text" => {
            // Who waits for a code sees that none comes, and can ask again.
            p.text(job.0, &to, &signxline_sms::words::code(&code), None)
                .await
        }
        Some(p) if p.calls() => p.call(job.0, &to, &code).await,
        _ => Outcome::Refused {
            why: signxline_sms::Refusal::Other,
            code: None,
        },
    };
    tx = state.store.begin().await.map_err(store_error)?;
    if !tx
        .lock_envelope(
            at.account,
            &anyone(),
            at.envelope,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?
    {
        return Ok(());
    }
    let Some((way, masked)) = tx.take_phone_send(job.0, id).await.map_err(store_error)? else {
        return Ok(());
    };
    let latest = tx.phone_code(id).await.map_err(store_error)?;
    let current = latest.is_some_and(|v| v.job == job && v.status == "reserved");
    let busy = outcome == Outcome::Busy && retry && current;
    let refused = matches!(outcome, Outcome::Refused { .. } | Outcome::Busy);
    if current {
        if busy {
            c.status = "queued".into()
        } else if refused {
            c.status = "refused".into();
            c.encrypted = None;
        } else {
            c.status = "sent".into();
        }
        tx.save_phone_code(id, &c).await.map_err(store_error)?;
    }
    if !busy && (current || outcome != Outcome::Busy) {
        audit_send(&mut *tx, state, &at, way, masked, outcome).await?;
    }
    tx.commit().await.map_err(store_error)?;
    if busy {
        return Err(ApiError::Busy);
    }
    Ok(())
}

async fn audit_send(
    tx: &mut dyn Tx,
    state: &ApiState,
    at: &RecipientAt,
    way: String,
    masked: String,
    outcome: Outcome,
) -> Result<(), ApiError> {
    let refused = matches!(outcome, Outcome::Refused { .. } | Outcome::Busy);
    let writer = Writer::system(
        tx.get_account(at.account)
            .await
            .map_err(store_error)?
            .ok_or_else(gone)?,
    );
    let t = Target::new(state, &writer, at.envelope, None);
    let action = if refused {
        "phone_code_refused"
    } else {
        "phone_code_sent"
    };
    record(
        tx,
        &t,
        at,
        action,
        [
            ("way", way),
            ("number", masked),
            ("uncertain", (outcome == Outcome::InDoubt).to_string()),
        ],
    )
    .await?;
    Ok(())
}
