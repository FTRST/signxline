//! The mail job (Plan 1.5 spec §7.4). An outbox row says whom a mail is for and
//! of which kind; what it says is made here, from the data as it is now.
//!
//! **The token** of an invitation is made at each attempt. Its hash is
//! committed before the mail goes out, so that a link that arrives always
//! opens. An attempt that fails leaves its link valid too: the mail may have
//! arrived all the same.
//!
//! **Email at least once.** A worker that stops after the server took the mail, and
//! before that is recorded, sends it again, with the same `Message-ID`.
//!
//! Texts keep their reservation unless the provider was busy. A worker that
//! finds a previous handoff records uncertainty and never sends it again.
//!
//! **No false claim.** Before a mail is handed over, its row says so. If all
//! attempts are over and the result of one was never recorded, the trail says
//! `mail_unconfirmed`, not that it failed.
//!
//! **Heard is recorded.** What the mail server has answered is written down by a
//! task of its own, which goes on when the worker stops the run because its
//! lease is lost.
//!
//! No address, name, text or link is in an error or a log line.

use std::collections::HashSet;
use std::time::Duration as StdDuration;

use serde_json::Value;
use signxline_api::ApiError;
use signxline_api::envelopes::now_millis;
use signxline_api::jobs::JobFailure;
use signxline_api::mails::{EndedMail, MailEnd, record_mail};
use signxline_core::envelope::{EnvelopeStatus, RecipientStatus};
use signxline_core::mail::{Channel, MailKind};
use signxline_core::{RecipientIdGuid, UserId};
use signxline_mail::{MailError, Mailer, Vars, render_branded};
use signxline_oauth::random;
use signxline_sms::{BadReport, Notice, Number, Outcome, Refusal, Report};
use signxline_store::{
    Account, EnvelopeRow, Job, JobStatus, MailRow, MailStatus, MailTarget, RecipientRow,
    SigningLinkRow, StoreError, Tx, Viewer,
};
use time::{Duration, OffsetDateTime};
use tracing::Instrument;
use uuid::Uuid;

use crate::state::SigningState;
use signxline_core::mail::own_or;

/// How long it may take to record an answer of the mail server.
const RECORD_MAX: StdDuration = StdDuration::from_secs(5 * 60);

/// In place of a panic's own text.
const PANICKED: &str = "the recording task panicked";

/// Sends the mail of `job`. One that is gone or has ended is done; one that no
/// longer applies is dropped. A mail that isn't sent stays queued: the caller
/// may have lost the job to another worker, who sends it. So the caller records
/// the failure first, which only the job's owner can, and once the job has
/// failed for good calls [`settle`].
pub async fn run(
    state: &SigningState,
    mailer: &dyn Mailer,
    job: &Job,
    now: OffsetDateTime,
) -> Result<(), JobFailure> {
    let Some(id) = mail_of(job) else {
        let error = "the mail job's payload is not valid";
        return Err(JobFailure::Permanent(error.to_owned()));
    };
    Err(match send(state, mailer, job, id, now).await {
        Ok(()) => return Ok(()),
        Err(Failure::NotSent(failure)) => failure,
        Err(Failure::Refused(failure)) => {
            // By itself: it is true whatever becomes of the mail. If that fails,
            // it stays in doubt.
            let own = state.clone();
            let _ = record(id, async move { refused(&own, id).await }).await;
            failure
        }
        // It hasn't failed. After the last attempt [`settle`] ends it.
        Err(Failure::NotRecorded(e)) => retry(e),
    })
}

/// Why a mail isn't recorded as sent.
enum Failure {
    /// It wasn't handed over, or nobody knows whether the mail server has it.
    NotSent(JobFailure),
    /// The mail server hasn't taken it from this attempt, for certain.
    Refused(JobFailure),
    /// It has.
    NotRecorded(StoreError),
}

impl From<JobFailure> for Failure {
    fn from(e: JobFailure) -> Failure {
        Failure::NotSent(e)
    }
}

/// Gives up the mail of `job` if that has failed for good, once. The envelope's
/// trail says so, and whether the mail may have arrived, by whichever attempt.
/// False if there was nothing to end.
pub async fn settle(
    state: &SigningState,
    job: &Job,
    now: OffsetDateTime,
) -> Result<bool, JobFailure> {
    let stored = state.api.store.get_job(job.id).await.map_err(retry)?;
    if stored.is_none_or(|job| job.status != JobStatus::Failed) {
        return Ok(false);
    }
    match mail_of(job) {
        Some(id) => give_up(state, id, now).await.map_err(retry),
        None => Ok(false),
    }
}

fn mail_of(job: &Job) -> Option<Uuid> {
    let id = job.payload.get("mail").and_then(Value::as_str);
    id.and_then(|id| Uuid::parse_str(id).ok())
}

/// [`settle`] for every job that has failed and still has its mail: the worker
/// died, or the result could not be recorded. Returns how many it ended. One
/// that can't be ended is left for the next call. Also settle failed phone
/// sends, which do not count towards the number of mails.
pub async fn settle_failed(state: &SigningState, now: OffsetDateTime) -> Result<u64, JobFailure> {
    let mut tx = state.api.store.begin().await.map_err(retry)?;
    let sends = tx.failed_phone_sends().await.map_err(retry)?;
    let mails = tx.mails_of_failed_jobs().await.map_err(retry)?;
    tx.rollback().await.map_err(retry)?;
    for (job, session) in sends {
        if signxline_api::entry::phone::settle(&state.api, job, session)
            .await
            .is_err()
        {
            tracing::warn!("a phone send stays unsettled");
        }
    }
    let mut settled = 0;
    for mail in mails {
        match give_up(state, mail.id, now).await {
            Ok(ended) => settled += u64::from(ended),
            Err(e) => tracing::warn!(mail = %mail.id, error = %e, "a mail stays unsettled"),
        }
    }
    Ok(settled)
}

/// An envelope as its mails need it, whose row the transaction holds.
struct Held {
    mail: MailRow,
    account: Account,
    envelope: EnvelopeRow,
    recipients: Vec<RecipientRow>,
    /// The mail is to the sender, or to an address that is still the
    /// recipient's.
    same_address: bool,
    /// An earlier attempt may have been taken.
    in_doubt: bool,
    /// Whoever may have got an invitation at the address they have now.
    invited: HashSet<(RecipientIdGuid, Option<signxline_store::MemberId>)>,
    member: Option<signxline_store::Member>,
    refusal: Option<String>,
}

/// Locks the mail's envelope and reads both. None if the mail is gone.
async fn hold(tx: &mut (dyn Tx + '_), id: Uuid) -> Result<Option<Held>, StoreError> {
    let Some(place) = tx.mail_place(id).await? else {
        return Ok(None);
    };
    let Some(account) = tx.get_account(place.account).await? else {
        return Ok(None);
    };
    // The server itself sees every envelope.
    let viewer = Viewer::new(UserId::new(), true);
    if !tx
        .lock_envelope(
            account.id,
            &viewer,
            place.envelope,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await?
    {
        return Ok(None);
    }
    // Read again: the lock may have waited for a change.
    let Some(place) = tx.mail_place(id).await? else {
        return Ok(None);
    };
    let Some(envelope) = tx
        .get_envelope(
            account.id,
            place.envelope,
            &viewer,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await?
    else {
        return Ok(None);
    };
    let recipients = tx
        .recipients(
            account.id,
            &viewer,
            place.envelope,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await?;
    let member = match place.mail.to {
        MailTarget::Member(guid, id) => match recipients
            .iter()
            .find(|r| r.recipient_id_guid == guid)
            .and_then(RecipientRow::group_id)
        {
            Some(group) => tx.mail_members(group, Some(id)).await?.pop(),
            None => None,
        },
        _ => None,
    };
    Ok(Some(Held {
        recipients,
        member,
        mail: place.mail,
        refusal: None,
        same_address: place.same_address,
        invited: tx.invited_recipients(account.id, place.envelope).await?,
        in_doubt: place.in_doubt,
        account,
        envelope,
    }))
}

impl Held {
    fn queued(&self) -> bool {
        self.mail.status == MailStatus::Queued
    }

    fn recipient(&self, guid: RecipientIdGuid) -> Option<&RecipientRow> {
        self.recipients.iter().find(|r| r.recipient_id_guid == guid)
    }

    /// Whether the mail still says something true, to someone it is for.
    fn applies(&self) -> bool {
        use EnvelopeStatus::{Declined, Delivered, Sent, Voided};
        let to = match self.mail.to {
            MailTarget::Sender(_) => None,
            MailTarget::Recipient(guid) | MailTarget::Member(guid, _) => match self.recipient(guid)
            {
                // Someone who signs in the sender's app gets no mail.
                Some(to)
                    if to.client_user_id.is_none()
                        && to.group.is_some() == self.member.is_some()
                        && self.mail.to.member().is_some() == self.member.is_some() =>
                {
                    Some(to)
                }
                _ => return false,
            },
        };
        let status = self.envelope.status;
        let told = to.is_none_or(|to| {
            self.invited
                .contains(&(to.recipient_id_guid, self.mail.to.member()))
        });
        match self.mail.kind {
            // At a new address another one is queued.
            MailKind::Invitation | MailKind::Reminder | MailKind::Warning => {
                matches!(status, Sent | Delivered)
                    && self.same_address
                    && to.is_some_and(|to| {
                        matches!(
                            to.status,
                            RecipientStatus::Sent | RecipientStatus::Delivered
                        )
                    })
            }
            // To someone who was never told of the envelope this says nothing.
            MailKind::Declined => status == Declined && told,
            MailKind::Voided => status == Voided && told,
            MailKind::Completed => status == EnvelopeStatus::Completed && self.same_address,
            MailKind::NotSent => status == EnvelopeStatus::Created,
            MailKind::TextFailed => to.is_none(),
            MailKind::NoMatch => matches!(status, Sent | Delivered | EnvelopeStatus::Completed),
        }
    }

    /// False for a mail to a host who is no member any more, or has another
    /// name or address by now.
    async fn host_holds(&self, tx: &mut (dyn Tx + '_)) -> Result<bool, JobFailure> {
        let host = match self.mail.to {
            MailTarget::Recipient(guid) if self.mail.kind != MailKind::Completed => {
                self.recipient(guid).and_then(|r| r.host.as_ref())
            }
            _ => None,
        };
        let Some(host) = host else { return Ok(true) };
        let account = self.account.id;
        match signxline_api::hosted::match_host(tx, account, &host.name, &host.email).await {
            Ok(now) => Ok(now.user == host.user),
            Err(ApiError::InvalidRequestParameter) => Ok(false),
            Err(_) => Err(JobFailure::Retry("cannot read the host".into())),
        }
    }

    /// How the mail ends if it isn't sent any more.
    fn given_up(&self) -> MailEnd {
        match self.in_doubt {
            true => MailEnd::Unconfirmed,
            false => MailEnd::Failed,
        }
    }

    /// Ends the mail as `status` and records how. False if it had ended, or was
    /// sent already.
    async fn finish(
        &self,
        tx: &mut (dyn Tx + '_),
        state: &SigningState,
        status: MailStatus,
        end: MailEnd,
        now: OffsetDateTime,
    ) -> Result<bool, StoreError> {
        if !tx.finish_mail(self.mail.id, status).await? {
            return Ok(false);
        }
        self.audit(tx, state, end, now).await?;
        Ok(true)
    }

    async fn audit(
        &self,
        tx: &mut dyn Tx,
        state: &SigningState,
        end: MailEnd,
        now: OffsetDateTime,
    ) -> Result<(), StoreError> {
        let to = match self.mail.to {
            MailTarget::Recipient(guid) | MailTarget::Member(guid, _) => {
                self.recipient(guid).map(|to| to.recipient_id)
            }
            MailTarget::Sender(_) => None,
        };
        let ended = EndedMail {
            account: &self.account,
            envelope: &self.envelope,
            notice: self.mail.notice,
            channel: self.mail.channel,
            whatsapp: self.mail.whatsapp,
            refusal: self.refusal.as_deref(),
            kind: self.mail.kind,
            to,
            end,
        };
        record_mail(tx, &state.api, &ended, now)
            .await
            .map_err(|_: ApiError| StoreError::Db("the audit event was not written".into()))
    }
}

async fn check_delivery(
    tx: &mut dyn Tx,
    account: signxline_core::AccountId,
) -> Result<(), Failure> {
    if tx
        .suspension(account)
        .await
        .map_err(retry)?
        .is_some_and(|s| s.level == signxline_store::SuspensionLevel::All)
    {
        return Err(JobFailure::Permanent("account suspended".into()).into());
    }
    Ok(())
}
async fn send(
    state: &SigningState,
    mailer: &dyn Mailer,
    job: &Job,
    id: Uuid,
    now: OffsetDateTime,
) -> Result<(), Failure> {
    let mut tx = state.api.store.begin().await.map_err(retry)?;
    let Some(held) = hold(&mut *tx, id).await.map_err(retry)? else {
        return Ok(());
    };
    if !held.queued() {
        return Ok(());
    }
    let text = held.mail.channel == Channel::Sms;
    // A lost answer must never cost a second text.
    if text && held.in_doubt {
        held.finish(&mut *tx, state, MailStatus::Sent, MailEnd::Unconfirmed, now)
            .await
            .map_err(retry)?;
        stopped(&mut *tx, state, &held, now).await.map_err(retry)?;
        return Ok(tx.commit().await.map_err(retry)?);
    }
    let blocked = held.envelope.status.is_open()
        && signxline_api::timers::expire_if_due(
            &mut *tx,
            &state.api,
            held.account.id,
            held.envelope.id,
        )
        .await
        .map_err(|_| retry(StoreError::Db("workflow check".into())))?
            != signxline_api::timers::Gate::Live;
    let mut expires = None;
    let notice = matches!(held.mail.kind, MailKind::Reminder | MailKind::Warning);
    let mut applies = !blocked && held.applies() && held.host_holds(&mut *tx).await?;
    if applies
        && held.mail.carries_warning
        && let Some(w) = tx
            .workflow(held.account.id, held.envelope.id)
            .await
            .map_err(retry)?
    {
        expires = w
            .expires_at
            .and_then(|at| {
                OffsetDateTime::from_unix_timestamp_nanos(i128::from(at) * 1_000_000).ok()
            })
            .map(|time| time.date().to_string());
    }
    if notice && applies {
        applies = false;
        if let MailTarget::Recipient(guid) | MailTarget::Member(guid, _) = held.mail.to
            && let Some(r) = held.recipient(guid)
            && let Some(w) = tx
                .workflow(held.account.id, held.envelope.id)
                .await
                .map_err(retry)?
        {
            applies = signxline_api::notices::notice_applies(
                &mut *tx,
                &w,
                r,
                &held.mail,
                now_millis(&*state.api.oauth.clock),
            )
            .await
            .map_err(retry)?;
            if held.mail.kind == MailKind::Warning {
                expires = w
                    .expires_at
                    .and_then(|at| {
                        OffsetDateTime::from_unix_timestamp_nanos(i128::from(at) * 1_000_000).ok()
                    })
                    .map(|time| time.date().to_string());
                applies &= expires.is_some();
            }
        }
    }
    let phone = match held.mail.to {
        MailTarget::Recipient(guid) if text => held
            .recipient(guid)
            .and_then(signxline_store::RecipientRow::messaged),
        _ => None,
    };
    if text {
        applies &= held.same_address && phone.is_some();
        if applies
            && held.mail.kind == MailKind::Reminder
            && let (Some(p), MailTarget::Recipient(guid)) = (phone, held.mail.to)
        {
            applies = !tx.text_reminded(guid, &p.e164).await.map_err(retry)?;
        }
    }
    if !applies {
        // Notices have a disposition even if never handed to SMTP.
        let dropped = match held.in_doubt {
            true => {
                let end = MailEnd::Unconfirmed;
                held.finish(&mut *tx, state, MailStatus::Dropped, end, now)
                    .await
            }
            false if notice || text => {
                held.finish(&mut *tx, state, MailStatus::Dropped, MailEnd::Dropped, now)
                    .await
            }
            false => tx.finish_mail(id, MailStatus::Dropped).await,
        };
        dropped.map_err(retry)?;
        return Ok(tx.commit().await.map_err(retry)?);
    }
    let sender = tx.get_user(held.envelope.sender_user_id).await;
    let sender = sender
        .map_err(retry)?
        .ok_or_else(|| JobFailure::Permanent("the envelope has no sender".to_owned()))?;
    let (to, link) = match held.mail.to {
        MailTarget::Sender(_) => (None, None),
        MailTarget::Recipient(guid) | MailTarget::Member(guid, _) => {
            let to = held.recipient(guid);
            let link = match (held.mail.kind, to) {
                (MailKind::Invitation | MailKind::Reminder | MailKind::Warning, Some(to))
                    if !text =>
                {
                    Some(make_link(&mut *tx, state, to, held.mail.to.member(), false, now).await?)
                }
                _ => None,
            };
            (to, link)
        }
    };
    let link = if held.mail.kind == MailKind::Completed {
        use signxline_store::DownloadTarget;
        let token =
            signxline_api::complete::download_token(&state.api.oauth.keyring, &held.account, id)
                .map_err(|_| JobFailure::Retry("cannot open download key".into()))?;
        let expected = match to {
            Some(r) => DownloadTarget::recipient(
                r.recipient_id_guid,
                r.link_version,
                held.mail.to.member(),
            ),
            None => DownloadTarget::Sender {
                user: sender.id,
                address: sender.email.clone(),
            },
        };
        let row = tx
            .download_link(&random::hash(&token))
            .await
            .map_err(retry)?;
        if !row.is_some_and(|l| {
            l.envelope == held.envelope.id && l.target == expected && l.expires_at > now
        }) {
            tx.finish_mail(id, MailStatus::Dropped)
                .await
                .map_err(retry)?;
            return Ok(tx.commit().await.map_err(retry)?);
        }
        Some(format!("{}/signing/d/{token}", state.config.origin()))
    } else {
        link
    };
    if let Some(phone) = phone {
        let Some(provider) = &state.api.texter else {
            held.finish(&mut *tx, state, MailStatus::Failed, MailEnd::Failed, now)
                .await
                .map_err(retry)?;
            return Ok(tx.commit().await.map_err(retry)?);
        };
        if !tx.reserve_text(held.envelope.id, id).await.map_err(retry)? {
            if tx
                .wait_for_text(
                    held.envelope.id,
                    job.id,
                    job.lease.as_deref().unwrap_or_default(),
                )
                .await
                .map_err(retry)?
            {
                tx.commit().await.map_err(retry)?;
                return Err(JobFailure::Retry("waiting for a text reservation".into()).into());
            }
            stopped(&mut *tx, state, &held, now).await.map_err(retry)?;
            held.finish(&mut *tx, state, MailStatus::Dropped, MailEnd::Dropped, now)
                .await
                .map_err(retry)?;
            return Ok(tx.commit().await.map_err(retry)?);
        }
        let link = match (held.mail.kind, to) {
            (MailKind::Invitation | MailKind::Reminder | MailKind::Warning, Some(to)) => {
                Some(make_link(&mut *tx, state, to, None, true, now).await?)
            }
            _ => link,
        };
        let address = Number::parse(
            phone.given["countryCode"].as_str().unwrap_or_default(),
            phone.given["number"].as_str().unwrap_or_default(),
        )
        .map_err(|_| JobFailure::Permanent("invalid text address".into()))?;
        let brand = match held.envelope.brand {
            Some(key) => tx.brand(held.account.id, key).await.map_err(retry)?,
            None => None,
        };
        let name = brand.as_ref().map_or(held.account.name.as_str(), |b| {
            crate::brand::company(b, &held.account.name)
        });
        let notice = match (held.mail.kind, link.as_deref()) {
            (MailKind::Invitation, Some(url)) if !held.mail.carries_warning => {
                Notice::Invitation(url)
            }
            (MailKind::Reminder, Some(url)) => Notice::Reminder(url),
            (MailKind::Warning | MailKind::Invitation, Some(url)) => Notice::Warning(url),
            (MailKind::Completed, Some(url)) => Notice::Completed(url),
            (MailKind::Voided, _) => Notice::Voided,
            (MailKind::Declined, _) => Notice::Declined,
            _ => return Err(JobFailure::Permanent("invalid text kind".into()).into()),
        };
        check_delivery(&mut *tx, held.account.id).await?;
        tx.begin_mail(id).await.map_err(retry)?;
        tx.commit().await.map_err(retry)?;
        let report = state.config.text_report(id);
        let outcome = if phone.whatsapp() {
            provider
                .whatsapp(id, &address, name, &notice, Some(&report))
                .await
        } else {
            let body = notice.text(name);
            provider.text(id, &address, &body, Some(&report)).await
        };
        let busy = outcome == Outcome::Busy;
        let own = state.clone();
        let contact = phone.e164.clone();
        record(id, async move {
            text_result(&own, held, contact, outcome).await
        })
        .await
        .map_err(Failure::NotRecorded)?;
        if busy {
            return Err(JobFailure::Retry("text provider busy".into()).into());
        }
        return Ok(());
    }
    let mut look = None;
    let mut logo = None;
    if to.is_some()
        && let Some(key) = held.envelope.brand
        && let Some(b) = tx.brand(held.account.id, key).await.map_err(retry)?
    {
        let image = b.logos[2].as_ref().or(b.logos[0].as_ref());
        if let Some(image) = image {
            let meta = tx.get_blob_meta(held.account.id, image.blob).await;
            // The mail matters more than its logo.
            match meta.map_err(retry)? {
                Some(meta) => match state.api.blobs.get(&held.account, &meta).await {
                    Ok(bytes) => {
                        logo = Some(signxline_mail::InlineImage {
                            bytes,
                            content_type: image.content_type.clone(),
                        });
                    }
                    Err(e) => {
                        tracing::warn!(mail = %id, error = %e, "a mail goes without its logo")
                    }
                },
                None => tracing::warn!(mail = %id, "a mail goes without its logo"),
            }
        }
        let shown = image.filter(|_| logo.is_some());
        look = Some(crate::brand::look(&b, &held.account.name, shown));
    }
    // Before the mail goes out: a link that arrives must open, and if nobody
    // learns the result, the mail may have arrived.
    check_delivery(&mut *tx, held.account.id).await?;
    tx.begin_mail(id).await.map_err(retry)?;
    tx.commit().await.map_err(retry)?;

    let decliner = held
        .recipients
        .iter()
        .find(|r| r.status == RecipientStatus::Declined);
    let about = match held.mail.kind {
        MailKind::Declined => decliner,
        MailKind::Invitation
        | MailKind::Reminder
        | MailKind::Warning
        | MailKind::Voided
        | MailKind::Completed
        | MailKind::NotSent
        | MailKind::NoMatch
        | MailKind::TextFailed => to,
    };
    let subject = to.map_or_else(
        || held.envelope.email_subject.clone(),
        |to| own_or(&to.email_subject, &held.envelope.email_subject),
    );
    let body = to.map_or_else(String::new, |to| {
        own_or(&to.email_body, &held.envelope.email_blurb)
    });
    let vars = Vars {
        account: &held.account.name,
        sender: &sender.name,
        recipient: match (&held.member, held.mail.kind) {
            (_, MailKind::Declined) => about.map_or("", |r| r.person().name),
            (Some(m), _) => &m.name,
            _ => about.map_or("", |r| r.person().name),
        },
        subject: &subject,
        body: &body,
        link: link.as_deref(),
        // For the sender only.
        guest: to
            .filter(|r| r.host.is_some() && held.mail.kind != MailKind::Completed)
            .map(|r| &*r.name),
        reason: match to {
            None => decliner.and_then(|r| r.decline_reason.as_deref()),
            Some(_) => None,
        },
    };
    let address = to.map_or((&*sender.email, &*sender.name), |to| {
        if let Some(m) = &held.member {
            return (&*m.email, &*m.name);
        }
        match &to.host {
            // The guest gets the completed documents, the host all the rest.
            Some(host) if held.mail.kind != MailKind::Completed => (&*host.email, &*host.name),
            _ => (&*to.email, &*to.name),
        }
    });
    let mut mail = render_branded(
        held.mail.kind,
        address,
        &vars,
        mailer.message_id(id),
        expires.as_deref(),
        look.as_ref(),
        logo,
    );
    if to.is_some()
        && let Some(url) = &state.api.abuse_url
    {
        mail.text.push_str(&format!("\n\nReport abuse: {url}"));
        let href = url
            .as_str()
            .replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let pos = mail.html.rfind("</body>").unwrap_or(mail.html.len());
        mail.html
            .insert_str(pos, &format!(r#"<p><a href="{href}">Report abuse</a></p>"#));
    }
    mailer.send(&mail).await.map_err(|e| match e {
        MailError::Retry(e) => Failure::Refused(JobFailure::Retry(e)),
        MailError::Permanent(e) => Failure::Refused(JobFailure::Permanent(e)),
        MailError::Unknown(e) => Failure::NotSent(JobFailure::Retry(e)),
    })?;

    // Sending may have taken minutes.
    let now = now_millis(&*state.api.oauth.clock);
    let own = state.clone();
    record(id, async move { end(&own, id, true, now).await })
        .await
        .map_err(Failure::NotRecorded)?;
    Ok(())
}

/// Runs `work`, which records what the mail server has answered about the mail
/// `id`, and goes on with it if the caller is dropped meanwhile. So there must be
/// no wait between the answer and the call.
///
/// It ends after [`RECORD_MAX`] at the latest, and with the program: a pool that
/// shuts down waits for its runs, but not for what a stopped one has left. What
/// isn't recorded by then stays in doubt.
async fn record<T: Send + 'static>(
    id: Uuid,
    work: impl Future<Output = Result<T, StoreError>> + Send + 'static,
) -> Result<T, StoreError> {
    let work = async move {
        let done = tokio::time::timeout(RECORD_MAX, work).await;
        let done = done.unwrap_or_else(|_| Err(StoreError::Db("it took too long".to_owned())));
        if let Err(e) = &done {
            tracing::warn!(mail = %id, error = %e, "the mail server's answer could not be recorded");
        }
        done
    };
    let done = tokio::spawn(work.in_current_span()).await;
    done.unwrap_or_else(|_| Err(StoreError::Db(PANICKED.to_owned())))
}

/// Makes a link of the recipient `to` and stores its hash.
async fn make_link(
    tx: &mut (dyn Tx + '_),
    state: &SigningState,
    to: &RecipientRow,
    member: Option<signxline_store::MemberId>,
    text: bool,
    now: OffsetDateTime,
) -> Result<String, JobFailure> {
    let token = random::token();
    let row = SigningLinkRow {
        member,
        token_hash: random::hash(token.expose()),
        guid: to.recipient_id_guid,
        link_version: to.link_version,
        created_at: now,
        expires_at: now + Duration::days(state.config.link_days.into()),
    };
    tx.insert_signing_link(&row).await.map_err(retry)?;
    if text {
        tx.mark_text_link(&row.token_hash, false)
            .await
            .map_err(retry)?;
    }
    Ok(state.config.link(token.expose()))
}

async fn stopped(
    tx: &mut dyn Tx,
    state: &SigningState,
    held: &Held,
    now: OffsetDateTime,
) -> Result<(), StoreError> {
    if tx.stop_texts(held.envelope.id).await? {
        signxline_api::mails::texts_stopped(tx, &state.api, &held.account, &held.envelope, now)
            .await
            .map_err(|_| StoreError::Db("cannot record text limit".into()))?;
    }
    Ok(())
}

async fn text_result(
    state: &SigningState,
    mut held: Held,
    contact: String,
    outcome: Outcome,
) -> Result<(), StoreError> {
    let mut tx = state.api.store.begin().await?;
    let envelope = held.envelope.id;
    let id = held.mail.id;
    // Removal can take the outbox row with it. The count still belongs to the envelope.
    let viewer = Viewer::new(UserId::new(), true);
    let kind = signxline_store::EnvelopeKind::Envelope;
    if !tx
        .lock_envelope(held.account.id, &viewer, envelope, kind)
        .await?
    {
        return Ok(());
    }
    let (status, end) = match outcome {
        Outcome::Busy => {
            tx.return_text(envelope, id).await?;
            return tx.commit().await;
        }
        Outcome::Taken => {
            // A report that they opted out can come before this answer.
            let told = tx.mail_place(id).await?.is_some_and(|m| m.undelivered);
            if !told {
                tx.report_opt_out(envelope, &contact, false).await?;
            }
            (MailStatus::Sent, MailEnd::Sent)
        }
        Outcome::InDoubt => (MailStatus::Sent, MailEnd::Unconfirmed),
        Outcome::Refused { why, code } => {
            if why == Refusal::OptedOut {
                tx.report_opt_out(envelope, &contact, true).await?;
            }
            tx.refuse_mail(id).await?;
            held.refusal = code;
            (MailStatus::Failed, MailEnd::Failed)
        }
    };
    let Some(current) = tx
        .get_envelope(held.account.id, envelope, &viewer, kind)
        .await?
    else {
        return Ok(());
    };
    held.envelope = current;
    let now = now_millis(&*state.api.oauth.clock);
    if !held.finish(&mut *tx, state, status, end, now).await? && end == MailEnd::Failed {
        // Removal recorded uncertainty. We now know it was refused.
        held.audit(&mut *tx, state, end, now).await?;
    }
    stopped(&mut *tx, state, &held, now).await?;
    tx.commit().await
}

#[derive(serde::Deserialize)]
pub(crate) struct TextPath {
    id: String,
}

/// `POST /signing/texts/{id}`: the provider says what became of the text `id`.
/// It can come before the answer to our request is recorded.
pub(crate) async fn report(
    axum::extract::State(state): axum::extract::State<std::sync::Arc<SigningState>>,
    // `rest` of the outer route is a parameter too, so this one is named.
    axum::extract::Path(path): axum::extract::Path<TextPath>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::http::StatusCode {
    use axum::http::StatusCode;
    let (Some(provider), Ok(id)) = (&state.api.texter, Uuid::parse_str(&path.id)) else {
        return StatusCode::NOT_FOUND;
    };
    let (why, code) = match provider.report(&state.config.text_report(id), &headers, &body) {
        Ok(Report::Undelivered { why, code }) => (why, code),
        Ok(Report::Other) => return StatusCode::NO_CONTENT,
        Err(BadReport::Denied) => return StatusCode::FORBIDDEN,
        Err(BadReport::Malformed) => return StatusCode::BAD_REQUEST,
    };
    match undelivered(&state, id, why, code).await {
        Ok(()) => StatusCode::NO_CONTENT,
        Err(e) => {
            tracing::warn!(mail = %id, error = %e, "a delivery report could not be recorded");
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}

/// Records once that a text did not arrive, and tells the sender. Nothing is
/// left to record if the recipient was removed.
async fn undelivered(
    state: &SigningState,
    id: Uuid,
    why: Refusal,
    code: Option<String>,
) -> Result<(), StoreError> {
    let mut tx = state.api.store.begin().await?;
    let Some(mut held) = hold(&mut *tx, id).await? else {
        return tx.rollback().await;
    };
    if !tx.text_undelivered(id).await? {
        return tx.rollback().await;
    }
    if why == Refusal::OptedOut
        && held.same_address
        && let MailTarget::Recipient(guid) = held.mail.to
        && let Some(phone) = held
            .recipient(guid)
            .and_then(signxline_store::RecipientRow::messaged)
    {
        tx.report_opt_out(held.envelope.id, &phone.e164, true)
            .await?;
    }
    held.refusal = code;
    let now = now_millis(&*state.api.oauth.clock);
    held.audit(&mut *tx, state, MailEnd::Undelivered, now)
        .await?;
    tx.commit().await
}

/// Takes back the attempt that the mail server has just refused.
async fn refused(state: &SigningState, id: Uuid) -> Result<(), StoreError> {
    let mut tx = state.api.store.begin().await?;
    tx.refuse_mail(id).await?;
    tx.commit().await
}

/// Gives the mail up if it is still queued.
async fn give_up(state: &SigningState, id: Uuid, now: OffsetDateTime) -> Result<bool, StoreError> {
    end(state, id, false, now).await
}

/// Ends the mail: as sent, or given up if it is still queued. One that was
/// dropped or given up meanwhile was sent all the same, if a mail server took
/// it from a worker that had lost the job. False if there was nothing to end.
async fn end(
    state: &SigningState,
    id: Uuid,
    sent: bool,
    now: OffsetDateTime,
) -> Result<bool, StoreError> {
    let mut tx = state.api.store.begin().await?;
    let Some(held) = hold(&mut *tx, id).await? else {
        return Ok(false);
    };
    let (status, end) = match sent {
        true => (MailStatus::Sent, MailEnd::Sent),
        false if held.queued() && held.in_doubt && held.mail.channel == Channel::Sms => {
            (MailStatus::Sent, MailEnd::Unconfirmed)
        }
        false if held.queued() => (MailStatus::Failed, held.given_up()),
        false => return Ok(false),
    };
    let ended = held.finish(&mut *tx, state, status, end, now).await?;
    if held.mail.channel == Channel::Sms && held.in_doubt {
        stopped(&mut *tx, state, &held, now).await?;
    }
    tx.commit().await?;
    if ended && !sent {
        tracing::warn!(mail = %id, result = ?end, "a mail is given up");
    }
    Ok(ended)
}

fn retry(e: StoreError) -> JobFailure {
    JobFailure::Retry(format!("store: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text of a panic can quote what the task worked on.
    #[tokio::test]
    async fn a_panic_is_not_quoted() {
        let name = "Marigold Fenwick".to_owned();
        let work = async move {
            assert!(name.is_empty(), "no mail for {name}");
            Ok::<_, StoreError>(())
        };
        let error = record(Uuid::new_v4(), work).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            StoreError::Db(PANICKED.to_owned()).to_string()
        );
        assert!(!error.to_string().contains("Marigold"));
    }
}
