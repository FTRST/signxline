//! Completion takes one snapshot, builds and seals outside the database,
//! then publishes the entire set under the envelope lock. A changed version
//! or audit head invalidates the certificate and every document.

use crate::state::ApiState;
use crate::{
    render::{Drawn, FileJob, Meta, Part},
    write::{Change, Fresh, Target, Writer, audit_effect, audit_rows, routed},
};
use anyhow::{Context, Result, ensure};
use aws_lc_rs::hmac;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use signxline_certificate as cert;
use signxline_core::{
    EnvelopeId,
    connect::net_events,
    crypto::KeyRing,
    envelope::{Action, EnvelopeState, EnvelopeStatus, apply},
    layout::{self, TabBox},
    mail::MailKind,
    tabs::{DEFAULT_FONT_POINTS, TabType},
};
use signxline_fonts::Fonts;
use signxline_oauth::random;
use signxline_seal::{Keys, SealError, SealIdentity};
use signxline_store::{
    Account, AuditEventRow, BlobMeta, Blobs, DELIVER_MAIL_KIND, DELIVER_MAIL_MAX_ATTEMPTS,
    DownloadLink, DownloadTarget, MailRow, MailStatus, MailTarget, NewJob, PageRow, RecipientAt,
    RecipientRow, SealedFile, SealedKind, Store, TabKind, TabRow, Tx, User,
};
use std::collections::BTreeMap;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

/// The server signs with its configured timestamp authority, if any.
#[async_trait::async_trait]
pub trait Sign: Sync {
    async fn sign(
        &self,
        key: &SealIdentity,
        bytes: &mut [u8],
        space: &signxline_seal::Space,
    ) -> Result<(), SealError>;
}

/// Each committed batch leaves the candidate set until its jobs end.
pub async fn rescue(store: &dyn Store) -> Result<()> {
    loop {
        let mut tx = store.begin().await?;
        let batch = tx.completion_candidates(100).await?;
        for &(id, version) in &batch {
            crate::jobs::schedule_completion(&mut *tx, id, version).await?
        }
        tx.commit().await?;
        if batch.len() < 100 {
            return Ok(());
        }
    }
}

type Source = (BlobMeta, Vec<PageRow>, [u8; 32], Option<u32>);
#[derive(Clone)]
pub(crate) struct Input {
    laid: Vec<signxline_store::LaidValue>,
    kept: Vec<Vec<u8>>,
    fresh: Fresh,
    head: AuditEventRow,
    delegated: Vec<String>,
    sender: User,
    documents: Vec<Source>,
    adoptions: Vec<(Uuid, u32, bool, BlobMeta)>,
    views: BTreeMap<String, String>,
}

async fn owner(tx: &mut dyn Tx, id: EnvelopeId) -> Result<Account> {
    let account = tx.envelope_account(id).await?.context("unknown envelope")?;
    tx.get_account(account).await?.context("unknown account")
}

pub(crate) async fn progress(
    tx: &mut dyn Tx,
    fresh: &Fresh,
) -> Result<&'static str, crate::ApiError> {
    let row = &fresh.envelope;
    if row.status == EnvelopeStatus::Completed {
        return Ok("completed");
    }
    if fresh.failed() {
        return Ok("operator");
    }
    if !fresh.state().all_acted() {
        return Ok("none");
    }
    Ok(
        match tx
            .keyed_job(&format!("complete:{}:{}", row.id, row.version))
            .await
            .map_err(crate::envelopes::store_error)?
        {
            Some((status, _)) if status == "failed" => "operator",
            Some((status, attempts)) if attempts > 1 || (status == "queued" && attempts > 0) => {
                "retrying"
            }
            _ => "pending",
        },
    )
}

async fn snapshot(tx: &mut dyn Tx, t: &Target<'_>, trial: bool) -> Result<Option<Input>> {
    let (a, v, id) = (t.account().id, t.viewer(), t.envelope_id);
    ensure!(
        tx.lock_envelope(a, &v, id, signxline_store::EnvelopeKind::Envelope)
            .await?,
        "missing envelope"
    );
    let fresh = Fresh::read(tx, t).await?;
    if fresh.failed() || (!trial && !fresh.state().all_acted()) {
        return Ok(None);
    }
    Ok(Some(inputs(tx, t, fresh, trial).await?))
}

/// A trial needs the fields of everyone. Any other file shows only those of
/// the recipients who have acted.
pub(crate) async fn inputs(
    tx: &mut dyn Tx,
    t: &Target<'_>,
    mut fresh: Fresh,
    trial: bool,
) -> Result<Input> {
    let (a, v, id) = (t.account().id, t.viewer(), t.envelope_id);
    if !trial && let Some(slot) = crate::workflow::open_slot(&fresh.steps)? {
        fresh.recipients.retain(|r| r.recipient_id != slot);
    }
    let sender = tx
        .get_user(fresh.envelope.sender_user_id)
        .await?
        .context("missing sender")?;
    let events = tx
        .audit_events(a, &v, id, signxline_store::EnvelopeKind::Envelope)
        .await?;
    crate::audit::check_chain(id, &events)?;
    let mut delegated = vec![];
    let mut views = BTreeMap::new();
    for event in &events {
        let record = &event.record;
        if record.details.contains_key("principal_id")
            && let signxline_core::audit::Actor::User { name, .. } = &record.actor
        {
            delegated.push(cert::delegated_event(record.at, &record.action, name));
        }
        if record.action == "view_created"
            && let Some(r) = record.details.get("recipient_id")
            // Whoever has acted can still open a view to read. It says nothing
            // about how they were identified when they acted.
            && !fresh.recipients.iter().any(|row| {
                row.recipient_id.to_string() == *r
                    && row.completed_at.is_some_and(|done| record.at > done)
            })
        {
            let said = record
                .details
                .iter()
                .filter(|(k, _)| *k != "recipient_id")
                .map(|(k, v)| format!("{k} = {v}"))
                .collect::<Vec<_>>()
                .join(", ");
            views.insert(r.clone(), said);
        }
    }
    let head = events
        .into_iter()
        .next_back()
        .context("empty audit chain")?;
    fresh.tabs = tx
        .tabs(
            a,
            &v,
            id,
            signxline_store::EnvelopeKind::Envelope,
            &Default::default(),
        )
        .await?;
    fresh.tabs.retain(|tab| {
        trial
            || fresh
                .recipients
                .iter()
                .any(|r| r.recipient_id == tab.recipient_id && r.completed_at.is_some())
    });
    ensure!(
        fresh.tabs.iter().all(|tab| {
            tab.tab_type == TabKind::Tab(TabType::RadioGroup)
                || fresh
                    .documents
                    .iter()
                    .any(|d| Some(d.document_id) == tab.document_id)
        }),
        "tab without a document"
    );
    let prep = tx
        .document_preps(a, &v, id, signxline_store::EnvelopeKind::Envelope)
        .await?;
    ensure!(!fresh.documents.is_empty(), "no documents");
    let mut documents = Vec::new();
    for d in &fresh.documents {
        let blob = prep
            .iter()
            .find(|p| p.document_id == d.document_id)
            .and_then(|p| p.working_blob_id)
            .unwrap_or(d.blob_id);
        let meta = tx
            .get_blob_meta(a, blob)
            .await?
            .context("missing working copy")?;
        let pages = tx
            .pages(
                a,
                &v,
                id,
                d.document_id,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await?;
        ensure!(
            fresh.envelope.status == EnvelopeStatus::Created || !pages.is_empty(),
            "document {} has no pages",
            d.document_id
        );
        let original = if let Some(s) = &d.source {
            tx.get_blob_meta(a, s.blob_id)
                .await?
                .context("missing original")?
                .sha256
        } else {
            d.sha256
        };
        documents.push((
            meta,
            pages,
            original,
            prep.iter()
                .find(|p| p.document_id == d.document_id && p.working_blob_id.is_some())
                .and_then(|p| p.omitted_files),
        ));
    }
    let mut adoptions = Vec::new();
    for r in &fresh.recipients {
        let at = RecipientAt {
            account: a,
            envelope: id,
            recipient: r.recipient_id,
            guid: r.recipient_id_guid,
            auth_version: r.auth_version,
        };
        for image in tx.adopted_signatures(&at).await? {
            if fresh.tabs.iter().any(|tab| {
                tab.recipient_id == r.recipient_id
                    && matches!(
                        tab.tab_type,
                        TabKind::Tab(TabType::SignHere | TabType::InitialHere)
                    )
                    && tab.value == image.id.to_string()
            }) {
                let meta = tx
                    .get_blob_meta(a, image.blob)
                    .await?
                    .context("missing signature")?;
                ensure!(meta.sha256 == image.sha256, "signature changed");
                adoptions.push((image.id, r.recipient_id, image.initials, meta));
            }
        }
    }
    let laid = tx.laid_values(id).await?;
    let mut kept = vec![];
    for hash in laid
        .iter()
        .flat_map(|l| l.laid.fonts.iter().map(|f| f.sha256))
        .collect::<std::collections::BTreeSet<_>>()
    {
        kept.push(tx.font(&hash).await?.context("missing saved font")?);
    }
    Ok(Input {
        delegated,
        laid,
        kept,
        fresh,
        head,
        sender,
        documents,
        adoptions,
        views,
    })
}

/// A fresh snapshot on a race. Keep the objects once commit has been attempted:
/// a lost reply is indistinguishable from a rollback.
pub async fn complete(
    state: &ApiState,
    id: EnvelopeId,
    keys: &Keys,
    fonts: &Fonts,
    sign: &dyn Sign,
) -> Result<()> {
    loop {
        let mut tx = state.store.begin().await?;
        let writer = Writer::system(owner(&mut *tx, id).await?);
        let mut t = Target::new(state, &writer, id, None);
        let input = snapshot(&mut *tx, &t, false).await?;
        tx.rollback().await?;
        let Some(mut input) = input else {
            return Ok(());
        };
        let available = fonts.with(std::mem::take(&mut input.kept))?;
        t.stamp();
        t.now = t.now.max(input.head.record.at);
        let key = keys.current(t.account().id).await?;
        let mut blobs = Vec::new();
        let result = async {
            let projected = signxline_core::completion::project(&input.fresh.state(), t.now)
                .context("cannot project completion")?;
            let completed = event(&t, &input.head, "completed", BTreeMap::new())?;
            let build = Build {
                stamp: input.fresh.prep.envelope_id_stamping,
                t: &t,
                key: &key,
                sign,
                fonts: &available,
                trial: None,
                hash: completed.hash,
            };
            let files = build.files(&input, &projected, &mut blobs).await?;
            let mut tx = state.store.begin().await?;
            let (a, v) = (t.account().id, t.viewer());
            ensure!(
                tx.lock_envelope(a, &v, id, signxline_store::EnvelopeKind::Envelope)
                    .await?,
                "missing envelope"
            );
            let row = tx
                .get_envelope(a, id, &v, signxline_store::EnvelopeKind::Envelope)
                .await?
                .context("missing envelope")?;
            if row.version != input.fresh.envelope.version
                || tx.workflow(a, id).await? != input.fresh.workflow
                || tx.load_steps(a, id).await? != input.fresh.steps
                || tx
                    .last_audit_event(a, &v, id, signxline_store::EnvelopeKind::Envelope)
                    .await?
                    .as_ref()
                    != Some(&input.head)
            {
                tx.rollback().await?;
                return Ok(None);
            }
            ensure!(
                keys.still_good(&mut *tx, &key).await?,
                "seal key expired or revoked"
            );
            let change = Change::new(
                apply(&input.fresh.state(), &Action::Finalize, t.now)
                    .map_err(|_| anyhow::anyhow!("cannot finalize"))?,
                (),
            );
            ensure!(
                change.state == projected,
                "completion differs from projection"
            );
            let after = change.envelope(&row, t.now);
            let mut policy = input.fresh.policy()?;
            if let Some(p) = &mut policy {
                p.generation += 1;
                crate::write::set_phase(p, &input.fresh.steps, &change.state)?;
            }
            ensure!(
                tx.update_versioned(a, &v, &after, row.version, policy.as_ref(), Some(t.now))
                    .await?,
                "lost envelope"
            );
            for r in recipients(&input.fresh, &change.state)? {
                ensure!(
                    tx.update_recipient(a, &v, id, &r, signxline_store::EnvelopeKind::Envelope)
                        .await?,
                    "lost recipient"
                );
            }
            for meta in &blobs {
                tx.insert_blob_meta(meta).await?
            }
            tx.insert_sealed_files(&files).await?;
            let sealed = event(&t, &completed, "files_sealed", hashes(&files))?;
            for e in [&completed, &sealed] {
                ensure!(
                    tx.append_audit_event(a, &v, e, signxline_store::EnvelopeKind::Envelope)
                        .await?,
                    "audit write failed"
                )
            }
            crate::signing_groups::freeze(&mut *tx, &t)
                .await
                .map_err(|_| anyhow::anyhow!("group snapshot"))?;
            queue(&mut *tx, &t, &input).await?;
            crate::connect::enqueue(
                &mut *tx,
                &t,
                row.sender_user_id,
                &net_events(&input.fresh.state(), &change.state),
            )
            .await?;
            Ok::<_, anyhow::Error>(Some(tx))
        }
        .await;
        if let Ok(Some(tx)) = result {
            return Ok(tx.commit().await?);
        }
        crate::intake::discard(&state.blobs, &blobs).await;
        result?;
    }
}

fn recipients(f: &Fresh, state: &EnvelopeState) -> Result<Vec<RecipientRow>> {
    f.recipients
        .iter()
        .map(|r| {
            Ok(routed(
                r,
                state
                    .recipients
                    .iter()
                    .find(|s| s.recipient_id == r.recipient_id)
                    .context("lost recipient")?,
            ))
        })
        .collect()
}

fn event(
    t: &Target<'_>,
    prev: &AuditEventRow,
    action: &'static str,
    details: BTreeMap<String, String>,
) -> Result<AuditEventRow> {
    audit_rows(
        t,
        Some((prev.record.clone(), prev.hash)),
        vec![(audit_effect(action, details), EnvelopeStatus::Completed)],
    )?
    .pop()
    .context("missing event")
}

fn hex(hash: &[u8; 32]) -> String {
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

fn hashes(files: &[SealedFile]) -> BTreeMap<String, String> {
    files
        .iter()
        .map(|f| {
            let name = match f.kind {
                SealedKind::Document => format!("document_{}", f.document),
                SealedKind::Combined => "combined".into(),
                SealedKind::CombinedCertificate => "combined_certificate".into(),
                SealedKind::Certificate => "certificate".into(),
            };
            (name, hex(&f.sha256))
        })
        .collect()
}

/// Check the full chain, its link to the completion hash in the PDFs,
/// and every file against the event that immediately follows completion.
pub async fn verify(store: &dyn Store, blobs: &Blobs, id: EnvelopeId) -> Result<()> {
    let mut tx = store.begin().await?;
    let account = owner(&mut *tx, id).await?;
    let viewer = Writer::system(account.clone()).viewer();
    let events = tx
        .audit_events(
            account.id,
            &viewer,
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await?;
    crate::audit::check_chain(id, &events)?;
    let files = tx.sealed_files(id).await?;
    let docs = tx
        .documents(
            account.id,
            &viewer,
            id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await?;
    let sealed = events
        .windows(2)
        .find(|pair| {
            pair[0].record.action == "completed"
                && pair[0].record.envelope_status == EnvelopeStatus::Completed
                && pair[1].record.action == "files_sealed"
        })
        .context("missing completion events")?;
    let expected = hashes(&files);
    ensure!(
        !docs.is_empty()
            && docs
                .iter()
                .all(|d| expected.contains_key(&format!("document_{}", d.document_id)))
            && expected.contains_key("certificate")
            && expected.contains_key("combined_certificate")
            && (docs.len() == 1 || expected.contains_key("combined"))
            && expected.len() == docs.len() + if docs.len() == 1 { 2 } else { 3 }
            && expected.len() == files.len()
            && sealed[1].record.details == expected,
        "sealed file list differs"
    );
    let mut metas = Vec::new();
    for f in &files {
        metas.push(
            tx.get_blob_meta(account.id, f.blob)
                .await?
                .context("missing file")?,
        )
    }
    tx.rollback().await?;
    let audit_hash = hex(&sealed[0].hash);
    for (f, m) in files.iter().zip(metas) {
        let bytes = blobs.get(&account, &m).await?;
        let (size, sha256, audit_hash) = (f.size, f.sha256, audit_hash.clone());
        ensure!(
            cpu(move || bytes.len() as u64 == size
                && Sha256::digest(&bytes)[..] == sha256
                && memchr::memmem::find(&bytes, audit_hash.as_bytes()).is_some())
            .await?,
            "sealed file changed"
        );
    }
    Ok(())
}

/// Recreate a mail's token on retry without storing a bearer secret in the
/// job, mail or link table. The mail UUID is freshly generated for each target.
pub fn download_token(ring: &KeyRing, account: &Account, id: Uuid) -> Result<String> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &ring.account_key(&account.wrapped_key)?);
    Ok(URL_SAFE_NO_PAD
        .encode(hmac::sign(&key, format!("signxline/download/{id}").as_bytes()).as_ref()))
}

/// Whether they get the completed files by mail. A guest who signed in person
/// may have given no address.
pub(crate) fn gets_copy(r: &RecipientRow) -> bool {
    r.client_user_id.is_none() && (r.phone.is_some() || r.group.is_some() || !r.email.is_empty())
}

async fn queue(tx: &mut dyn Tx, t: &Target<'_>, input: &Input) -> Result<()> {
    let sender = (
        signxline_store::Channel::Email,
        MailTarget::Sender(t.envelope_id),
        DownloadTarget::Sender {
            user: input.sender.id,
            address: input.sender.email.clone(),
        },
    );
    let mut deliveries = vec![sender];
    for r in input.fresh.recipients.iter().filter(|r| gets_copy(r)) {
        for (channel, to) in crate::mails::targets(tx, r, MailKind::Completed).await? {
            deliveries.push((
                channel,
                to,
                DownloadTarget::recipient(r.recipient_id_guid, r.link_version, to.member()),
            ));
        }
    }
    for (channel, to, target) in deliveries {
        let id = Uuid::new_v4();
        let token = download_token(&t.state.oauth.keyring, t.account(), id)?;
        tx.insert_download_link(&DownloadLink {
            hash: random::hash(&token),
            envelope: t.envelope_id,
            target,
            created_at: t.now,
            expires_at: t.now + Duration::days(90),
        })
        .await?;
        if channel == signxline_store::Channel::Sms {
            tx.mark_text_link(&random::hash(&token), true).await?;
        }
        tx.insert_mail(&MailRow {
            whatsapp: false,
            channel,
            notice: None,
            carries_warning: false,
            id,
            to,
            kind: MailKind::Completed,
            status: MailStatus::Queued,
        })
        .await?;
        tx.enqueue_job(NewJob {
            kind: DELIVER_MAIL_KIND.into(),
            payload: serde_json::json!({"mail":id}),
            max_attempts: DELIVER_MAIL_MAX_ATTEMPTS,
            ..Default::default()
        })
        .await?;
    }
    Ok(())
}

struct Build<'a> {
    trial: Option<&'a [u8]>,
    stamp: bool,
    t: &'a Target<'a>,
    key: &'a SealIdentity,
    sign: &'a dyn Sign,
    fonts: &'a Fonts,
    hash: [u8; 32],
}

fn times(entries: &[(&str, Option<OffsetDateTime>)]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|(name, at)| at.map(|at| format!("{name} {}", cert::timestamp(at))))
        .collect()
}

type Images = BTreeMap<(u32, Uuid), Vec<u8>>;

async fn prepare(
    t: &Target<'_>,
    input: &Input,
    projected: &EnvelopeState,
    hash: [u8; 32],
    fonts: &Fonts,
    trial: Option<&[u8]>,
) -> Result<(cert::Facts, Vec<Part>)> {
    let f = &input.fresh;
    let e = &f.envelope;
    let mut facts = cert::Facts {
        envelope_id: e.id.to_string(),
        subject: e.email_subject.clone(),
        sender: format!("{} <{}>", input.sender.name, input.sender.email),
        account: t.account().name.clone(),
        status: projected.status.as_str().into(),
        completed: projected.status == EnvelopeStatus::Completed,
        issued_at: t.now,
        times: times(&[
            ("Created", Some(e.created_at)),
            ("Sent", e.sent_at),
            ("Delivered", e.delivered_at),
            ("Completed", projected.status_times.completed),
        ]),
        audit_hash: hash,
        documents: vec![],
        recipients: vec![],
    };
    facts.times.extend_from_slice(&input.delegated);
    let mut images = Images::new();
    for (id, r, _, meta) in &input.adoptions {
        images.insert((*r, *id), t.state.blobs.get(t.account(), meta).await?);
    }
    if let Some(png) = trial {
        for r in &f.recipients {
            images.insert((r.recipient_id, Uuid::nil()), png.to_vec());
        }
    }
    let images = std::sync::Arc::new(images);
    let tabs = std::sync::Arc::new(f.tabs.clone());
    let laid = std::sync::Arc::new(input.laid.clone());
    for r in recipients(f, projected)? {
        let mut identification = vec![if r.host.is_some() {
            cert::Identification::InPerson
        } else if r.client_user_id.is_some() {
            cert::Identification::Application(
                input
                    .views
                    .get(&r.recipient_id.to_string())
                    .cloned()
                    .unwrap_or_default(),
            )
        } else if let Some(phone) = r.messaged() {
            cert::Identification::TextLink {
                whatsapp: phone.whatsapp(),
                email: r.also.is_some(),
            }
        } else {
            cert::Identification::EmailLink
        }];
        if r.final_proof
            .as_ref()
            .is_some_and(|proof| proof["accessCode"] == true)
        {
            identification.push(cert::Identification::AccessCode)
        }
        if let Some(proof) = &r.final_proof
            && proof.get("way").is_some()
        {
            let field = |key: &str| {
                proof[key]
                    .as_str()
                    .map(str::to_owned)
                    .context("invalid phone proof")
            };
            identification.push(cert::Identification::Phone {
                way: field("way")?,
                number: field("number")?,
                at: field("eventTimestamp")?,
            });
        }
        let mut signature = None;
        if let Some((id, recipient, _, _)) = input
            .adoptions
            .iter()
            .find(|(_, recipient, initials, _)| *recipient == r.recipient_id && !initials)
        {
            let source = images.clone();
            let key = (*recipient, *id);
            let (width, height, rgba) = cpu(move || signxline_pdf::signature_pixels(&source[&key]))
                .await?
                .context("invalid signature")?;
            signature = Some(cert::Signature {
                width,
                height,
                rgba,
            });
        }
        if let Some(png) = trial
            && r.kind == signxline_core::envelope::RecipientKind::Signer
            && signature.is_none()
            && f.recipients
                .iter()
                .any(|row| row.recipient_id == r.recipient_id && row.completed_at.is_none())
        {
            let png = png.to_vec();
            let (width, height, rgba) = cpu(move || signxline_pdf::signature_pixels(&png))
                .await?
                .context("trial image")?;
            signature = Some(cert::Signature {
                width,
                height,
                rgba,
            });
        }
        let person = r.person();
        let (name, email) = (person.name.to_owned(), person.email.to_owned());
        let host = r.host.map(|h| cert::Host {
            name: h.name,
            email: h.email,
            handed_over: h.handed_at.map(cert::timestamp),
            confirmed: h.confirmed_at.map(cert::timestamp),
        });
        facts.recipients.push(cert::Recipient {
            host,
            name,
            email,
            group: r.group.map(|g| g.name),
            role: r.kind.as_str().into(),
            identification,
            delivery_ip: r.delivery_ip,
            signing_ip: r.signing_ip,
            declined: r.declined_at.is_some(),
            browser: r.user_agent.unwrap_or_default(),
            disclosure: r.disclosure.map(disclosure).unwrap_or_default(),
            times: times(&[
                ("Sent", r.sent_at),
                ("Delivered", r.delivered_at),
                ("Completed", r.completed_at),
                ("Declined", r.declined_at),
            ]),
            signature,
        });
    }
    let mut parts = vec![];

    for (d, (meta, pages, original, omitted)) in f.documents.iter().zip(&input.documents) {
        let result = async {
            let source = t.state.blobs.get(t.account(), meta).await?;
            let flat = match omitted {
                Some(n) => signxline_pdf::Flattened {
                    bytes: source,
                    attachments_removed: *n,
                    claim_removed: false,
                },
                None => t
                    .state
                    .renderer
                    .flatten(&source)
                    .await
                    .map_err(|e| file_error(e, d.document_id))?,
            };
            if flat.claim_removed {
                tracing::info!(document = d.document_id, "removed PDF conformance claim")
            }
            let items = {
                let (tabs, images, laid, fonts, pages, id) = (
                    tabs.clone(),
                    images.clone(),
                    laid.clone(),
                    fonts.clone(),
                    pages.clone(),
                    d.document_id,
                );
                cpu(move || {
                    let areas = areas(&tabs, &pages);
                    layout_values(&tabs, id, &areas, &images, &fonts, &laid)
                })
                .await??
            };
            let (count, all_letter) = if pages.is_empty() {
                use crate::render::{Call, RenderKind, RenderRequest, Reply, Slot};
                let output = t
                    .state
                    .renderer
                    .run(RenderRequest {
                        kind: RenderKind::Pages,
                        slot: Slot::Image,
                        document: flat.bytes.clone().into(),
                        page_sizes: None,
                        calls: vec![Call::Open],
                        window_budget: None,
                    })
                    .await
                    .map_err(|e| anyhow::anyhow!("open: {e:?}"))?;
                let [Reply::Pages(rows)] = output.replies.as_slice() else {
                    anyhow::bail!("missing draft pages")
                };
                (rows.len(), rows.iter().all(|p| letter(p.width, p.height)))
            } else {
                (pages.len(), pages.iter().all(|p| letter(p.width, p.height)))
            };
            parts.push(Part::Document {
                source: flat.bytes,
                items,
            });
            facts.documents.push(cert::DocumentFacts {
                name: d.name.clone(),
                all_letter: count > 0 && all_letter,
                pages: count.try_into()?,
                original: *original,
                sealed: None,
                omitted: flat.attachments_removed,
            });

            Ok::<_, anyhow::Error>(())
        }
        .await;
        result.with_context(|| format!("document {}", d.document_id))?;
    }
    Ok((facts, parts))
}

/// The record of an accepted disclosure. What isn't one of the four known texts
/// is kept as it is, so that no evidence gets lost.
fn disclosure(mut record: serde_json::Value) -> cert::Disclosure {
    let mut take = |key: &str| {
        let fields = record.as_object_mut()?;
        if fields.get(key)?.is_string() {
            fields.remove(key)?.as_str().map(str::to_owned)
        } else {
            None
        }
    };
    let (time, language, ip, hash) = (take("time"), take("language"), take("ip"), take("hash"));
    if let Some(fields) = record.as_object_mut() {
        fields.retain(|_, value| !value.is_null());
    }
    let nothing = record.is_null() || record.as_object().is_some_and(serde_json::Map::is_empty);
    cert::Disclosure {
        time,
        language,
        ip,
        hash,
        other: (!nothing).then(|| record.to_string()),
    }
}

// Visible page dimensions in points, allowing for rounding in either orientation.
fn letter(w: f64, h: f64) -> bool {
    let (short, long) = if w < h { (w, h) } else { (h, w) };
    (short - 612.).abs() <= 1. && (long - 792.).abs() <= 1.
}

async fn cpu<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    Ok(tokio::task::spawn_blocking(work).await?)
}

async fn with_fonts(parts: Vec<Part>, source: &Fonts) -> Result<(Vec<Part>, Vec<Vec<u8>>)> {
    let source = source.clone();
    cpu(move || {
        let fonts = file_fonts(&parts, &source);
        (parts, fonts)
    })
    .await
}

fn file_fonts(parts: &[Part], source: &Fonts) -> Vec<Vec<u8>> {
    let mut fonts = BTreeMap::new();
    for part in parts.iter() {
        if let Part::Document { items, .. } = part {
            for item in items {
                if let Drawn::Text { laid, .. } = item {
                    for font in &laid.fonts {
                        fonts
                            .entry(font.sha256)
                            .or_insert_with(|| source.bytes(font).to_vec());
                    }
                }
            }
        }
    }
    fonts.into_values().collect()
}

async fn certificate(facts: cert::Facts, fonts: &Fonts) -> Result<Vec<u8>> {
    let fonts = fonts.clone();
    Ok(cpu(move || cert::render(&facts, &fonts)).await??)
}

pub(crate) async fn unsealed(
    t: &Target<'_>,
    mut input: Input,
    kind: Option<SealedKind>,
    in_progress: bool,
) -> Result<Vec<Vec<u8>>> {
    // Signed values keep the fonts that they were laid out with.
    let fonts = &t.state.fonts.with(std::mem::take(&mut input.kept))?;
    let (mut facts, mut parts) = prepare(
        t,
        &input,
        &input.fresh.state(),
        input.head.hash,
        fonts,
        None,
    )
    .await?;
    // A preview is unsigned even when a legacy envelope has completed.
    facts.completed = false;
    let make = async |parts: Vec<Part>| {
        let (parts, fonts) = with_fonts(parts, fonts).await?;
        let job = FileJob {
            in_progress,
            fonts,
            parts,
            meta: Meta {
                envelope_id: t.envelope_id.to_string(),
                audit_hash: None,
                stamp: input.fresh.prep.envelope_id_stamping,
            },
            at: t.now,
            space: 0,
        };
        t.state
            .renderer
            .make_file(&job)
            .await
            .map(|p| p.0)
            .map_err(|e| anyhow::anyhow!("download: {e:?}"))
    };
    if kind == Some(SealedKind::Combined) {
        return Ok(vec![make(parts).await?]);
    }
    let certificate = certificate(facts, fonts).await?;
    match kind {
        Some(SealedKind::Certificate) => Ok(vec![certificate]),
        Some(SealedKind::CombinedCertificate) => {
            parts.push(Part::Certificate(certificate));
            Ok(vec![make(parts).await?])
        }
        None => {
            let mut files = vec![];
            for part in parts {
                files.push(make(vec![part]).await?)
            }
            files.push(certificate);
            Ok(files)
        }
        _ => anyhow::bail!("unexpected collection"),
    }
}

/// Poll at most one file per send slot. Each make and verify queues separately
/// in the pool. All run in the task of the request and end with it, but for
/// collecting the fonts of a file, which takes no time to speak of. On failure
/// only earlier files can still change the refusal, so drop everything after it
/// immediately.
async fn trial_documents<T, E>(
    mut jobs: impl Iterator<Item = impl Future<Output = Result<T, E>>>,
    width: usize,
) -> Result<Vec<T>, E> {
    use std::task::Poll;
    let mut active = Vec::new();
    let mut files = vec![];
    let mut failure = None;
    loop {
        while failure.is_none() && active.len() < width {
            let Some(job) = jobs.next() else { break };
            active.push((files.len(), Box::pin(job)));
            files.push(None);
        }
        if active.is_empty() {
            break;
        }
        let (index, result) = std::future::poll_fn(|cx| {
            for (index, (_, job)) in active.iter_mut().enumerate() {
                if let Poll::Ready(result) = job.as_mut().poll(cx) {
                    return Poll::Ready((index, result));
                }
            }
            Poll::Pending
        })
        .await;
        let (position, _) = active.remove(index);
        match result {
            Ok(file) => files[position] = Some(file),
            Err(error) => {
                active.truncate(index);
                failure = Some(error);
            }
        }
    }
    if let Some(error) = failure {
        return Err(error);
    }
    Ok(files.into_iter().flatten().collect())
}

impl Build<'_> {
    async fn files(
        &self,
        input: &Input,
        projected: &EnvelopeState,
        blobs: &mut Vec<BlobMeta>,
    ) -> Result<Vec<SealedFile>> {
        let (mut facts, prepared) =
            prepare(self.t, input, projected, self.hash, self.fonts, self.trial).await?;
        let mut files = vec![];
        let mut parts = Vec::with_capacity(prepared.len());
        let documents = input.fresh.documents.iter().zip(prepared);
        if self.trial.is_some() {
            let jobs = documents.map(|(doc, part)| async move {
                self.document(doc.document_id, part, &mut vec![]).await
            });
            let width = crate::render::TRIAL_WIDTH.get();
            for (mut single, file) in trial_documents(jobs, width).await? {
                parts.append(&mut single);
                files.push(file);
            }
        } else {
            for (doc, part) in documents {
                let (mut single, file) = self.document(doc.document_id, part, blobs).await?;
                parts.append(&mut single);
                files.push(file);
            }
        }
        for (fact, file) in facts.documents.iter_mut().zip(&files) {
            fact.sealed = Some(file.sha256);
        }
        let mut certificate = vec![Part::Certificate(certificate(facts, self.fonts).await?)];
        files.push(
            self.store(&mut certificate, SealedKind::Certificate, 0, blobs)
                .await?,
        );
        if parts.len() > 1 {
            files.push(
                self.store(&mut parts, SealedKind::Combined, 0, blobs)
                    .await?,
            )
        }
        parts.append(&mut certificate);
        files.push(
            self.store(&mut parts, SealedKind::CombinedCertificate, 0, blobs)
                .await?,
        );
        Ok(files)
    }

    async fn document(
        &self,
        id: u32,
        part: Part,
        blobs: &mut Vec<BlobMeta>,
    ) -> Result<(Vec<Part>, SealedFile)> {
        let mut single = vec![part];
        let file = self
            .store(&mut single, SealedKind::Document, id, blobs)
            .await
            .with_context(|| format!("document {id}"))?;
        Ok((single, file))
    }

    async fn store(
        &self,
        parts: &mut Vec<Part>,
        kind: SealedKind,
        document: u32,
        blobs: &mut Vec<BlobMeta>,
    ) -> Result<SealedFile> {
        const MAX: usize = 128 * 1024;
        let envelope = self.t.envelope_id;
        // Reuse these same unsealed parts for the combined files.
        let (prepared, fonts) = with_fonts(std::mem::take(parts), self.fonts).await?;
        let mut job = FileJob {
            in_progress: false,
            fonts,
            parts: prepared,
            meta: Meta {
                envelope_id: envelope.to_string(),
                audit_hash: Some(self.hash),
                stamp: self.stamp,
            },
            at: self.t.now,
            space: 16 * 1024 + self.key.chain().iter().map(Vec::len).sum::<usize>(),
        };
        ensure!(job.space <= MAX, "seal chain too long");
        let renderer = &self.t.state.renderer;
        loop {
            let (mut bytes, made) = renderer
                .make_file(&job)
                .await
                .map_err(|e| file_error(e, document))?;
            let verified = renderer
                .verify_file(&job, &bytes)
                .await
                .map_err(|e| file_error(e, document))?;
            ensure!(made == verified, "signature spaces differ");
            let space = signxline_seal::Space {
                contents: verified.contents,
                byte_range: verified.byte_range,
            };
            match self.sign.sign(self.key, &mut bytes, &space).await {
                Err(SealError::TooSmall { .. }) if job.space < MAX => {
                    job.space = (2 * job.space).min(MAX);
                    continue;
                }
                result => result?,
            }
            if self.trial.is_some() {
                // Allow for both the candidate and the input frames. Compressed
                // PDF size alone says little about the JSON layout size.
                let mut request = job.fonts.iter().map(|f| f.len() as u64).sum::<u64>();
                for part in &job.parts {
                    request += match part {
                        Part::Certificate(pdf) => pdf.len() as u64,
                        Part::Document { source, items } => {
                            let images = items
                                .iter()
                                .map(|item| match item {
                                    Drawn::Image { png, .. } => png.len() as u64,
                                    _ => 0,
                                })
                                .sum::<u64>();
                            source.len() as u64 + serde_json::to_vec(items)?.len() as u64 + images
                        }
                    };
                }
                *parts = job.parts;
                return Ok(SealedFile {
                    envelope,
                    kind,
                    document,
                    blob: signxline_core::BlobId::new(),
                    size: request.max(bytes.len() as u64),
                    sha256: Sha256::digest(&bytes).into(),
                });
            }
            let meta = self
                .t
                .state
                .blobs
                .put(self.t.account(), "application/pdf", &bytes)
                .await?;
            let file = SealedFile {
                envelope,
                kind,
                document,
                blob: meta.id,
                size: meta.size,
                sha256: meta.sha256,
            };
            *parts = job.parts;
            blobs.push(meta);
            return Ok(file);
        }
    }
}

pub type Areas = BTreeMap<Uuid, layout::Area>;

pub(crate) fn areas(tabs: &[TabRow], pages: &[PageRow]) -> Areas {
    let mut result = Areas::new();
    for page in pages {
        let boxes: Vec<_> = tabs
            .iter()
            .filter_map(|t| {
                let p = t.position?;
                if t.document_id != Some(page.document_id) || p.page != page.page {
                    return None;
                }
                Some((
                    t.tab_id.0,
                    TabBox {
                        x: p.x as f32,
                        y: p.y as f32,
                        width: (!t.props.auto_width).then_some(p.width as f32),
                        height: (!t.props.one_line).then_some(p.height as f32),
                        font_size: t
                            .props
                            .font_size
                            .map_or(DEFAULT_FONT_POINTS, |s| s.points())
                            as f32,
                    },
                ))
            })
            .collect();
        result.extend(page_areas(boxes, (page.width as f32, page.height as f32)));
    }
    result
}

/// The areas of one page's fields. All move onto the page before any width is
/// worked out, as a width ends where the next field is in the end.
fn page_areas(mut boxes: Vec<(Uuid, TabBox)>, page: (f32, f32)) -> Areas {
    for (_, b) in &mut boxes {
        if let Some(width) = b.width {
            b.x = b.x.min((page.0 - width).max(0.));
        }
        let height = b.height.unwrap_or(1.2 * b.font_size);
        b.y = b.y.min((page.1 - height).max(0.));
    }
    let others = boxes.iter().map(|(_, b)| *b).collect::<Vec<_>>();
    boxes
        .iter()
        .map(|(id, b)| {
            let nearby = if b.width.is_some() { &[][..] } else { &others };
            let area = layout::area(b, nearby, page);
            (*id, on_page(area, b.font_size, page))
        })
        .collect()
}

/// A field that reaches past the end of its page moves back onto it, so that
/// nothing of it is cut off. Only one larger than the page gets smaller.
fn on_page(mut area: layout::Area, font_size: f32, page: (f32, f32)) -> layout::Area {
    area.width = area.width.min(page.0);
    area.x = area.x.min(page.0 - area.width);
    if area.one_line {
        // Its height is the rest of the page, which must hold the line.
        area.y = area.y.min((page.1 - 1.2 * font_size).max(0.));
        area.height = page.1 - area.y;
    } else {
        area.height = area.height.min(page.1);
        area.y = area.y.min(page.1 - area.height);
    }
    area
}

fn layout_values(
    tabs: &[TabRow],
    document: u32,
    areas: &Areas,
    images: &Images,
    fonts: &Fonts,
    saved: &[signxline_store::LaidValue],
) -> Result<Vec<Drawn>> {
    let mut items = vec![];
    for tab in tabs.iter().filter(|t| t.document_id == Some(document)) {
        if tab.tab_type == TabKind::Tab(TabType::RadioGroup) {
            continue;
        }
        let p = tab.position.as_ref().context("unplaced tab")?;
        let page = p.page;
        if let Some(value) = saved.iter().find(|v| v.tab == tab.tab_id) {
            items.push(Drawn::Text {
                page,
                area: value.area,
                laid: value.laid.clone(),
            });
            continue;
        }
        let font_size = tab
            .props
            .font_size
            .map_or(DEFAULT_FONT_POINTS, |s| s.points()) as f32;
        let area = *areas.get(&tab.tab_id.0).context("unknown page")?;
        let on = tab.props.selected.unwrap_or(false);
        items.push(match tab.tab_type {
            TabKind::Radio => Drawn::Radio { page, area, on },
            TabKind::Tab(TabType::Checkbox) => Drawn::Check { page, area, on },
            TabKind::Tab(TabType::SignHere | TabType::InitialHere) => {
                if tab.value.is_empty()
                    && (tab.props.optional == Some(true) || tab.required == Some(false))
                {
                    continue;
                }
                let png = images
                    .get(&(tab.recipient_id, tab.value.parse()?))
                    .context("missing adopted signature")?
                    .clone();
                Drawn::Image { page, area, png }
            }
            _ => {
                let text = if tab.tab_type == TabKind::Tab(TabType::List) {
                    tab.props
                        .list_items
                        .iter()
                        .find(|i| i.selected)
                        .or_else(|| {
                            tab.props
                                .list_items
                                .iter()
                                .find(|i| !tab.value.is_empty() && i.value == tab.value)
                        })
                        .map(|i| i.text.as_str())
                        .or_else(|| tab.value.is_empty().then_some(""))
                        .context("unknown list item")?
                } else {
                    &tab.value
                };
                if text.is_empty() {
                    continue;
                }
                let chain = fonts.chain(
                    tab.props.font.as_deref().unwrap_or("Arial"),
                    tab.props.bold.unwrap_or(false),
                );
                let laid = layout::lay_out(text, &chain, font_size, area, fonts)
                    .map_err(|_| anyhow::anyhow!("value does not fit"))?;
                Drawn::Text { page, area, laid }
            }
        });
    }
    Ok(items)
}

#[tokio::test]
async fn download_cpu_runs_off_runtime() {
    assert_ne!(
        std::thread::current().id(),
        cpu(|| std::thread::current().id()).await.unwrap()
    );
}

pub(crate) async fn keep_values(
    tx: &mut dyn Tx,
    t: &Target<'_>,
    filled: &[TabRow],
) -> Result<(), crate::ApiError> {
    use crate::envelopes::store_error;
    if !t.state.preparer.trial() {
        return Ok(());
    }
    let mut values = vec![];
    let mut hashes = std::collections::BTreeSet::new();
    let fonts = &t.state.fonts;
    let all = tx
        .tabs(
            t.account().id,
            &t.viewer(),
            t.envelope_id,
            signxline_store::EnvelopeKind::Envelope,
            &Default::default(),
        )
        .await
        .map_err(store_error)?;
    let mut pages = BTreeMap::new();
    for tab in filled {
        if matches!(
            tab.tab_type,
            TabKind::Radio
                | TabKind::Tab(
                    TabType::SignHere
                        | TabType::InitialHere
                        | TabType::Checkbox
                        | TabType::RadioGroup
                )
        ) {
            continue;
        }
        let Some(doc) = tab.document_id else { continue };
        if let std::collections::btree_map::Entry::Vacant(entry) = pages.entry(doc) {
            entry.insert(areas(
                &all,
                &tx.pages(
                    t.account().id,
                    &t.viewer(),
                    t.envelope_id,
                    doc,
                    signxline_store::EnvelopeKind::Envelope,
                )
                .await
                .map_err(store_error)?,
            ));
        }
        let items = layout_values(
            std::slice::from_ref(tab),
            doc,
            &pages[&doc],
            &Images::new(),
            fonts,
            &[],
        )
        .map_err(|_| crate::ApiError::Unprintable(tab.tab_id.0))?;
        for item in items {
            if let Drawn::Text { area, laid, .. } = item {
                for font in &laid.fonts {
                    if hashes.insert(font.sha256) {
                        tx.keep_font(&font.sha256, fonts.bytes(font))
                            .await
                            .map_err(store_error)?;
                    }
                }
                values.push(signxline_store::LaidValue {
                    envelope: t.envelope_id,
                    tab: tab.tab_id,
                    area,
                    laid,
                });
            }
        }
    }
    charge(tx, t, filled, &values).await?;
    tx.insert_laid_values(&values).await.map_err(store_error)
}

use crate::{
    ApiError,
    envelopes::store_error,
    render::{PdfFailure, RenderError, RenderFailure},
};

fn file_error(e: RenderError, document: u32) -> anyhow::Error {
    match e.failure {
        RenderFailure::Pdf(PdfFailure::Signed) => ApiError::UnableToLoadDocument {
            document_id: document,
        },
        RenderFailure::Pdf(_)
        | RenderFailure::Cpu
        | RenderFailure::TooLarge
        | RenderFailure::Aborted => ApiError::PdfValidationFailed {
            document_id: document,
        },
        // A send slot asked for with no account is a fault of the server: a
        // `503` would invite a retry that can never succeed.
        RenderFailure::NoAccount => ApiError::Internal,
        _ => ApiError::Busy,
    }
    .into()
}

struct Trial;
#[async_trait::async_trait]
impl Sign for Trial {
    async fn sign(
        &self,
        key: &SealIdentity,
        bytes: &mut [u8],
        space: &signxline_seal::Space,
    ) -> Result<(), SealError> {
        key.sealer(None)?.seal(bytes, space).await
    }
}

fn trial_png() -> Result<Vec<u8>> {
    let mut bytes = vec![];
    {
        let mut enc = png::Encoder::new(&mut bytes, 1600, 600);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header()?;
        let mut pixels = vec![255; 1600 * 600 * 4];
        for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            p[0] = (i % 251) as u8;
        }
        writer.write_image_data(&pixels)?;
    }
    Ok(bytes)
}

pub struct Budget {
    pub left: u64,
}

pub fn cost(laid: &[layout::Laid], images: &[u64], fonts: &Fonts) -> u64 {
    let mut used = std::collections::BTreeSet::new();
    let mut bytes = images.iter().copied().fold(0u64, u64::saturating_add);
    for l in laid {
        bytes = bytes.saturating_add(serde_json::to_vec(l).map_or(u64::MAX, |b| b.len() as u64));
        for f in &l.fonts {
            if used.insert(f.sha256) {
                bytes = bytes.saturating_add(fonts.bytes(f).len() as u64);
            }
        }
    }
    bytes
}

async fn charge(
    tx: &mut dyn Tx,
    t: &Target<'_>,
    tabs: &[TabRow],
    values: &[signxline_store::LaidValue],
) -> Result<(), ApiError> {
    let (a, v, id) = (t.account().id, t.viewer(), t.envelope_id);
    let mut prep = tx
        .envelope_prep(a, &v, id, signxline_store::EnvelopeKind::Envelope)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::EnvelopeDoesNotExist)?;
    let Some(left) = prep.completion_budget else {
        return Ok(());
    };
    let mut budget = Budget { left: left as u64 };
    let all = tx
        .tabs(
            a,
            &v,
            id,
            signxline_store::EnvelopeKind::Envelope,
            &Default::default(),
        )
        .await
        .map_err(store_error)?;
    let mut used = std::collections::BTreeSet::new();
    for old in tx.laid_values(id).await.map_err(store_error)? {
        if let Some(tab) = all.iter().find(|t| t.tab_id == old.tab) {
            for f in old.laid.fonts {
                used.insert((tab.document_id, f.sha256));
            }
        }
    }
    for value in values {
        let tab = tabs
            .iter()
            .find(|t| t.tab_id == value.tab)
            .ok_or(ApiError::Internal)?;
        // Each additional item contributes its full JSON (including font
        // identifiers) and a comma. Only the binary font frames are shared.
        let item = Drawn::Text {
            page: tab.position.as_ref().ok_or(ApiError::Internal)?.page,
            area: value.area,
            laid: value.laid.clone(),
        };
        let mut bytes = serde_json::to_vec(&item)
            .map_err(|_| ApiError::Internal)?
            .len() as u64
            + 1;
        for font in &value.laid.fonts {
            if used.insert((tab.document_id, font.sha256)) {
                bytes += t.state.fonts.bytes(font).len() as u64;
            }
        }
        budget.left = budget
            .left
            .checked_sub(bytes)
            .ok_or(ApiError::Unprintable(value.tab.0))?;
    }
    prep.completion_budget = Some(budget.left as i64);
    save_budget(tx, t, &prep).await
}

pub(crate) async fn save_budget(
    tx: &mut dyn Tx,
    t: &Target<'_>,
    prep: &signxline_store::EnvelopePrepRow,
) -> Result<(), ApiError> {
    if !tx
        .set_envelope_prep(
            t.account().id,
            &t.viewer(),
            t.envelope_id,
            prep,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?
    {
        return Err(ApiError::EnvelopeDoesNotExist);
    }
    Ok(())
}

// The audit head covers the evidence. Compare the actual staged rows too:
// replay can run a closure again with different proposed edits.
#[derive(PartialEq)]
pub(crate) struct TrialKey {
    version: u64,
    policy_version: u64,
    plan_digest: [u8; 32],
    access: Vec<signxline_core::visibility::AccessPair>,
    envelope: signxline_store::EnvelopeRow,
    recipients: Vec<RecipientRow>,
    custom_fields: Vec<signxline_store::CustomFieldRow>,
    files: Vec<signxline_store::DocumentRow>,
    prep: signxline_store::EnvelopePrepRow,
    tabs: Vec<TabRow>,
    documents: Vec<Source>,
    adoptions: Vec<(Uuid, u32, bool, BlobMeta)>,
    laid: Vec<signxline_store::LaidValue>,
    head: [u8; 32],
    sender: (signxline_core::UserId, String, String),
    dates: signxline_store::DateSettings,
}

pub(crate) struct TrialBudget {
    key: TrialKey,
    prep: signxline_store::EnvelopePrepRow,
}

async fn trial_input(tx: &mut dyn Tx, t: &Target<'_>) -> Result<(Input, TrialKey), ApiError> {
    let input = snapshot(tx, t, true)
        .await
        .map_err(|e| ApiError::internal("trial snapshot", &e))?
        .ok_or(ApiError::Internal)?;
    let f = &input.fresh;
    let dates = tx
        .account_dates(t.account().id)
        .await
        .map_err(store_error)?;
    let plan = serde_json::to_vec(&(&f.workflow, &f.steps)).map_err(|_| ApiError::Internal)?;
    let key = TrialKey {
        version: f.envelope.version,
        policy_version: f.workflow.as_ref().map_or(0, |p| p.generation),
        plan_digest: Sha256::digest(plan).into(),
        access: f.access.clone(),
        envelope: f.envelope.clone(),
        recipients: f.recipients.clone(),
        custom_fields: f.custom_fields.clone(),
        files: f.documents.clone(),
        prep: f.prep.clone(),
        tabs: f.tabs.clone(),
        documents: input.documents.clone(),
        adoptions: input.adoptions.clone(),
        laid: input.laid.clone(),
        head: input.head.hash,
        sender: (
            input.sender.id,
            input.sender.name.clone(),
            input.sender.email.clone(),
        ),
        dates,
    };
    Ok((input, key))
}

impl TrialBudget {
    /// The preparation state the trial computed, with its budget.
    pub(crate) fn row(&self) -> &signxline_store::EnvelopePrepRow {
        &self.prep
    }
}

/// Whether `tx` holds the state the trial ran on, with the trial's budget
/// already written in the preparation state: the caller writes that state
/// once, with the budget (spec §4 of #73). `before` is the budget the caller
/// read, which it replaced with the trial's. The stored budget must be the
/// trial's, and the key with `before` as its budget must equal the trial's
/// key in full, the budget the trial read included (its correction for laid
/// values depends on it). A `false` writes nothing: the caller puts `before`
/// back before it runs the trial again, or gives up.
pub(crate) async fn accept_trial(
    tx: &mut dyn Tx,
    t: &Target<'_>,
    budget: &TrialBudget,
    before: Option<i64>,
) -> Result<bool, ApiError> {
    let (_, mut key) = trial_input(tx, t).await?;
    if key.prep.completion_budget != budget.prep.completion_budget {
        return Ok(false);
    }
    key.prep.completion_budget = before;
    Ok(key == budget.key)
}

/// The job that runs the completion trial of a send that ran out of time
/// (#83, spec §5.1).
pub const TRIAL_KIND: &str = "completion_trial";

/// The audit event of a send that waits for its trial in a job.
pub(crate) const TRIAL_DEFERRED_ACTION: &str = "completion_trial_deferred";

/// Enqueues the trial job of the envelope's send in `tx`, the send's
/// transaction, so that a commit always leaves one. `batch` is the bulk batch
/// of a copy, which the job settles (spec §6). One job per generation of the
/// workflow.
pub(crate) async fn enqueue_trial(
    tx: &mut (dyn Tx + '_),
    t: &Target<'_>,
    generation: u64,
    batch: Option<String>,
) -> Result<(), signxline_store::StoreError> {
    let account = t.account().id;
    let envelope = t.envelope_id;
    tx.enqueue_job(NewJob {
        kind: TRIAL_KIND.to_owned(),
        payload: serde_json::json!({
            "accountId": account.to_string(),
            "envelopeId": envelope.to_string(),
            "generation": generation,
            "batch": batch,
        }),
        dedupe_key: Some(format!("trial:{envelope}:{generation}")),
        lane: Some(format!("trial:{account}")),
        ..NewJob::default()
    })
    .await?;
    Ok(())
}

/// How a trial ended.
pub(crate) enum TrialEnd {
    /// It ran, and this is its budget.
    Done(Box<TrialBudget>),
    /// The deadline passed while it waited for room or ran (#83). Only a
    /// send has a deadline (`send_once`, the create), and it gets no more
    /// time than its conversion and preparation had: the send can wait for
    /// its trial in a job instead. An edit after dispatch has no deadline.
    Out,
}

pub(crate) async fn trial(
    mut tx: Box<dyn Tx + '_>,
    t: &Target<'_>,
    deadline: Option<tokio::time::Instant>,
) -> Result<TrialEnd, ApiError> {
    let (input, key) = trial_input(&mut *tx, t).await?;
    let dates = key.dates.clone();
    tx.rollback().await.map_err(store_error)?;
    let outcomes = outcomes(&input.fresh)?;
    let pages: usize = input.documents.iter().map(|d| d.1.len()).sum();
    let bytes = input.fresh.documents.iter().map(|d| d.size).sum();
    let base = trial_weight(bytes, input.fresh.tabs.len());
    let workers = trial_workers(t.state.renderer.send_workers(), input.documents.len());
    let (width, weight) = trial_reservation(base, workers);
    let account = t.account().id;
    // The transaction is over, so that waiting here holds nothing up.
    let work = async {
        let _room = TRIALS
            .acquire_many(weight)
            .await
            .map_err(|_| ApiError::Internal)?;
        let each = async {
            let mut least: Option<signxline_store::EnvelopePrepRow> = None;
            for outcome in &outcomes {
                let prep = run_trial(outcome.of(&input), t, dates.clone()).await?;
                if least
                    .as_ref()
                    .is_none_or(|l| prep.completion_budget < l.completion_budget)
                {
                    least = Some(prep);
                }
            }
            least.ok_or(ApiError::Internal)
        };
        // The trial's children are polled in this task (`trial_documents`),
        // so each takes its send slot within the account's share.
        crate::render::TRIAL_WIDTH
            .scope(width, crate::render::for_account(account, each))
            .await
    };
    let mut prep = if let Some(end) = deadline {
        let end = t.state.preparer.trial_deadline(end);
        let Ok(result) = tokio::time::timeout_at(end, work).await else {
            tracing::info!(pages, "no time left to try the completion of a send");
            return Ok(TrialEnd::Out);
        };
        if tokio::time::Instant::now() >= end {
            return Ok(TrialEnd::Out);
        }
        result
    } else {
        work.await
    }?;
    // A correction cannot refund space already charged to signed values.
    if !key.laid.is_empty()
        && let (Some(old), Some(new)) = (key.prep.completion_budget, prep.completion_budget)
    {
        prep.completion_budget = Some(old.min(new));
    }
    Ok(TrialEnd::Done(Box::new(TrialBudget { key, prep })))
}

/// Who signs in the end, as far as the answers can change it.
enum Outcome {
    Settled,
    Chosen {
        slot: u32,
        name: String,
        email: String,
    },
    Skipped(u32),
}

/// Every one of them has to work out: the signers can't be asked again.
fn outcomes(f: &Fresh) -> Result<Vec<Outcome>, ApiError> {
    use signxline_core::workflow::GateState;
    let Some((step, routing)) = crate::workflow::conditional(&f.steps)? else {
        return Ok(vec![Outcome::Settled]);
    };
    let slot = routing.slot;
    if step.status != GateState::Pending {
        let skipped = step.skipped_recipient() == Some(slot);
        return Ok(vec![if skipped {
            Outcome::Skipped(slot)
        } else {
            Outcome::Settled
        }]);
    }
    let chosen = routing.choices().map(|(_, who)| Outcome::Chosen {
        slot,
        name: who.name.clone(),
        email: who.email.clone(),
    });
    Ok(chosen.chain([Outcome::Skipped(slot)]).collect())
}

impl Outcome {
    fn of(&self, input: &Input) -> Input {
        let mut input = input.clone();
        let f = &mut input.fresh;
        match self {
            Outcome::Settled => {}
            Outcome::Chosen { slot, name, email } => {
                for r in f.recipients.iter_mut().filter(|r| r.recipient_id == *slot) {
                    (r.name, r.email) = (name.clone(), email.clone());
                }
            }
            Outcome::Skipped(slot) => {
                f.recipients.retain(|r| r.recipient_id != *slot);
                f.tabs.retain(|t| t.recipient_id != *slot);
            }
        }
        input
    }
}

/// How many documents a trial runs at once: no more than one account's share
/// of the send slots (`send_workers.div_ceil(2)`, #73 §1), the send slots
/// themselves and the documents, so that [`trial_time`] holds.
fn trial_workers(send_workers: usize, documents: usize) -> usize {
    send_workers.div_ceil(2).min(send_workers).min(documents)
}

/// A trial keeps its files in memory from one worker to the next, so all the
/// trials of this process share about this many MiB.
const TRIAL_MIB: u32 = 1024;
static TRIALS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(TRIAL_MIB as usize);

/// About how many MiB a trial keeps: each document as it came, flattened,
/// finished and in the combined file, and the text of its fields. The largest
/// envelopes run alone.
fn trial_weight(bytes: u64, tabs: usize) -> u32 {
    let mib = 1 + bytes.saturating_mul(4) / (1 << 20) + tabs as u64 / 8;
    mib.min(TRIAL_MIB.into()) as u32
}

/// Sources and layouts are counted across all documents. Reserve a full
/// candidate frame for each additional concurrent verification. Take the
/// whole reservation before starting a worker, never in instalments.
fn trial_reservation(base: u32, workers: usize) -> (usize, u32) {
    const FRAME_MIB: u32 = 256;
    let extra = workers
        .saturating_sub(1)
        .min(((TRIAL_MIB - base) / FRAME_MIB) as usize);
    (1 + extra, base + FRAME_MIB * extra as u32)
}

/// What a field of this type gets from the person or the day.
fn own_value(kind: TabType, r: &RecipientRow, printed: &str) -> String {
    let r = r.person();
    let mut words = r.name.split_whitespace();
    let first = words.next().unwrap_or_default();
    match kind {
        TabType::FullName => r.name.to_owned(),
        TabType::FirstName => first.into(),
        TabType::LastName => words.next_back().unwrap_or_default().into(),
        TabType::EmailAddress => r.email.to_owned(),
        _ => printed.to_owned(),
    }
}

/// Layout reads only the selected item. Copy the other properties once.
fn choices(tab: &TabRow) -> impl Iterator<Item = TabRow> + '_ {
    let mut base = tab.clone();
    base.props.list_items.clear();
    tab.props.list_items.iter().map(move |item| {
        let mut sample = base.clone();
        sample.value = item.value.clone();
        let mut selected = item.clone();
        selected.selected = true;
        sample.props.list_items.push(selected);
        sample
    })
}

/// The fields whose text, as far as it is known before the signing, doesn't
/// fit even in the smallest size.
pub(crate) fn unfit(
    fonts: &Fonts,
    tabs: &[TabRow],
    pages: &BTreeMap<u32, Vec<PageRow>>,
    people: &[RecipientRow],
    dates: &signxline_store::DateSettings,
    now: OffsetDateTime,
) -> Result<Vec<signxline_core::TabId>, ApiError> {
    let printed = date(dates, now).map_err(|_| ApiError::Internal)?;
    let places: Areas = pages.values().flat_map(|p| areas(tabs, p)).collect();
    let mut found = Vec::new();
    for tab in tabs {
        let Some(doc) = tab.document_id else { continue };
        // One off its pages is for the preparation to refuse.
        if !places.contains_key(&tab.tab_id.0) {
            continue;
        }
        let samples: Vec<TabRow> = match tab.tab_type {
            TabKind::Radio
            | TabKind::Tab(
                TabType::SignHere | TabType::InitialHere | TabType::Checkbox | TabType::RadioGroup,
            ) => continue,
            TabKind::Tab(TabType::List) => choices(tab).collect(),
            TabKind::Tab(
                kind @ (TabType::FullName
                | TabType::FirstName
                | TabType::LastName
                | TabType::EmailAddress
                | TabType::DateSigned),
            ) => {
                let person = people.iter().find(|r| r.recipient_id == tab.recipient_id);
                let mut sample = tab.clone();
                sample.value = own_value(kind, person.ok_or(ApiError::Internal)?, &printed);
                vec![sample]
            }
            TabKind::Tab(_) => vec![tab.clone()],
        };
        let fits = |sample: &TabRow| {
            let rows = std::slice::from_ref(sample);
            layout_values(rows, doc, &places, &Images::new(), fonts, &[]).is_ok()
        };
        if !samples.iter().all(fits) {
            found.push(tab.tab_id);
        }
    }
    Ok(found)
}

async fn run_trial(
    mut input: Input,
    t: &Target<'_>,
    dates: signxline_store::DateSettings,
) -> Result<signxline_store::EnvelopePrepRow, ApiError> {
    let first = input.fresh.documents[0].document_id;
    let invalid = |document_id| ApiError::PdfValidationFailed { document_id };
    if input.documents.iter().map(|d| d.1.len()).sum::<usize>() > 2000
        || input
            .fresh
            .tabs
            .iter()
            .filter(|t| t.tab_type != TabKind::Tab(TabType::RadioGroup))
            .count()
            > signxline_core::tabs::MAX_TABS_PER_ENVELOPE
    {
        return Err(invalid(first));
    }
    let fonts = t
        .state
        .fonts
        .with(std::mem::take(&mut input.kept))
        .map_err(|_| ApiError::Internal)?;
    let f = &mut input.fresh;
    use layout::{Direction, Metrics};
    let chain = fonts.chain("", false);
    let printable = |s: &str| {
        s.chars().all(|c| {
            layout::needs_no_glyph(c)
                || chain.iter().any(|font| {
                    fonts
                        .missing(font, &c.to_string(), Direction::LeftToRight)
                        .is_empty()
                })
        })
    };
    if !printable(&f.envelope.email_subject)
        || !printable(&input.sender.name)
        || !printable(&t.account().name)
        || f.custom_fields
            .iter()
            .any(|c| !printable(&c.name) || !printable(&c.value))
    {
        return Err(invalid(first));
    }
    for d in &f.documents {
        if !printable(&d.name) {
            return Err(invalid(d.document_id));
        }
    }
    for r in &mut f.recipients {
        let host = r.host.as_ref();
        if !printable(r.person().name)
            || !printable(r.person().email)
            || r.group.as_ref().is_some_and(|g| !printable(&g.name))
            || host.is_some_and(|h| !printable(&h.name) || !printable(&h.email))
        {
            return Err(invalid(first));
        }
        if r.completed_at.is_none() {
            if let Some(h) = &mut r.host {
                h.handed_at.get_or_insert(t.now);
                h.confirmed_at.get_or_insert(t.now);
            }
            r.user_agent = Some("W".repeat(256));
            r.delivery_ip = Some("ffff:ffff:ffff:ffff:ffff:ffff:255.255.255.255".into());
            r.signing_ip.clone_from(&r.delivery_ip);
            // Reserve every disclosure row, including fractional seconds and an offset.
            r.disclosure = Some(serde_json::json!({
                "time": "2026-12-31T23:59:59.123456789+12:00",
                "language": "ww-WW",
                "ip": r.delivery_ip,
                "hash": hex(&Sha256::digest(r.recipient_id.to_string()).into()),
            }));
            input
                .views
                .insert(r.recipient_id.to_string(), "W".repeat(256));
        }
    }
    let positions: Areas = input
        .documents
        .iter()
        .flat_map(|d| areas(&f.tabs, &d.1))
        .collect();
    let printed = date(&dates, t.now).map_err(|_| ApiError::Internal)?;
    let mut widest = BTreeMap::new();
    let mut lengths = BTreeMap::new();
    let mut reserve = 0u64;
    for tab in &mut f.tabs {
        let Some(doc) = tab.document_id else { continue };
        let r = f
            .recipients
            .iter()
            .find(|r| r.recipient_id == tab.recipient_id)
            .ok_or(invalid(doc))?;
        if r.completed_at.is_some() {
            continue;
        }
        let check = |tab: &TabRow| {
            layout_values(
                std::slice::from_ref(tab),
                doc,
                &positions,
                &Images::new(),
                &fonts,
                &[],
            )
        };
        match tab.tab_type {
            TabKind::Tab(TabType::SignHere | TabType::InitialHere) => {
                tab.value = Uuid::nil().to_string();
                reserve += 1600 * 600 * 4;
            }
            TabKind::Tab(TabType::RadioGroup | TabType::Checkbox) | TabKind::Radio => {}
            TabKind::Tab(
                kind @ (TabType::FullName
                | TabType::FirstName
                | TabType::LastName
                | TabType::EmailAddress
                | TabType::DateSigned),
            ) => {
                tab.value = own_value(kind, r, &printed);
                check(tab).map_err(|_| {
                    // Only echo identifiers. Free-form labels may contain
                    // private text, and the value itself is never returned.
                    let id = tab.label.as_bytes();
                    if id.len() <= 64
                        && id.first().is_some_and(u8::is_ascii_lowercase)
                        && id
                            .iter()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
                    {
                        ApiError::FieldDoesNotFit {
                            document_id: doc,
                            label: signxline_core::Secret(tab.label.clone()),
                        }
                    } else {
                        invalid(doc)
                    }
                })?;
            }
            TabKind::Tab(TabType::List) => {
                for sample in choices(tab) {
                    check(&sample).map_err(|_| invalid(doc))?;
                }
                for item in &mut tab.props.list_items {
                    item.selected = false;
                }
                if let Some(i) = tab.props.list_items.iter_mut().max_by_key(|i| i.text.len()) {
                    i.selected = true;
                }
            }
            _ => {
                check(tab).map_err(|_| invalid(doc))?;
                if tab.locked != Some(true) && tab.tab_type != TabKind::Tab(TabType::Note) {
                    let primary = fonts.chain(
                        tab.props.font.as_deref().unwrap_or("Arial"),
                        tab.props.bold.unwrap_or(false),
                    )[0];
                    let glyph = *widest
                        .entry(primary)
                        .or_insert_with(|| fonts.widest(&primary).unwrap_or('W'));
                    let area = positions.get(&tab.tab_id.0).ok_or(invalid(doc))?;
                    let limit = signxline_core::tabs::MAX_VALUE_BYTES / glyph.len_utf8();
                    let max = limit.min(tab.props.max_length.map_or(limit, |n| n as usize));
                    let key = (
                        primary,
                        area.width.to_bits(),
                        area.height.to_bits(),
                        area.one_line,
                        tab.props.font_size.map(|s| s.points()),
                        max,
                    );
                    if let Some(n) = lengths.get(&key) {
                        tab.value = glyph.to_string().repeat(*n);
                        continue;
                    }
                    // Only values fitting at six points can pass the finish.
                    let mut low = 0;
                    let mut high = max + 1;
                    while high > low + 1 {
                        let n = (high + low) / 2;
                        tab.value = glyph.to_string().repeat(n);
                        if check(tab).is_ok() {
                            low = n
                        } else {
                            high = n
                        }
                    }
                    if low == 0 && max > 0 {
                        return Err(invalid(doc));
                    }
                    lengths.insert(key, low);
                    tab.value = glyph.to_string().repeat(low);
                }
            }
        }
    }
    let mut projected = f.state();
    projected.status = EnvelopeStatus::Completed;
    projected.status_times.completed = Some(t.now);
    projected.status_times.delivered.get_or_insert(t.now);
    for r in &mut projected.recipients {
        r.status_times.sent.get_or_insert(t.now);
        r.status_times.delivered.get_or_insert(t.now);
        r.status_times.completed.get_or_insert(t.now);
    }
    let key = SealIdentity::trial(t.now).map_err(|_| ApiError::Internal)?;
    let png = trial_png().map_err(|_| ApiError::Internal)?;
    let build = Build {
        stamp: f.prep.envelope_id_stamping,
        t,
        key: &key,
        sign: &Trial,
        fonts: &fonts,
        hash: [0; 32],
        trial: Some(&png),
    };
    let files = build
        .files(&input, &projected, &mut vec![])
        .await
        .map_err(|e| {
            if let Some(api) = e.downcast_ref::<ApiError>() {
                match api {
                    ApiError::PdfValidationFailed { document_id: 0 } => invalid(first),
                    other => other.clone(),
                }
            } else if e.is::<cert::CertificateError>() {
                invalid(first)
            } else {
                ApiError::internal("completion trial", &e)
            }
        })?;
    let largest = files.iter().map(|f| f.size).max().unwrap_or_default();
    let left = (256u64 << 20)
        .checked_sub(largest + reserve)
        .ok_or(invalid(first))?;
    input.fresh.prep.completion_budget = Some(left as i64);
    Ok(input.fresh.prep)
}

/// The same account settings are used by the signing page and the finish.
pub fn date(settings: &signxline_store::DateSettings, at: OffsetDateTime) -> Result<String> {
    let zone = jiff::tz::TimeZone::get(&settings.time_zone).context("unknown time zone")?;
    let local = jiff::Timestamp::from_second(at.unix_timestamp())?.to_zoned(zone);
    let format = &settings.date_format;
    let parts: Vec<_> = format.split(['/', '-', '.']).collect();
    ensure!(
        parts.len() == 3 && ["yyyy", "MM", "dd"].iter().all(|part| parts.contains(part)),
        "invalid date format"
    );
    Ok(format
        .replace("yyyy", &format!("{:04}", local.year()))
        .replace("MM", &format!("{:02}", local.month()))
        .replace("dd", &format!("{:02}", local.day())))
}

#[test]
fn trials_share_the_memory() {
    assert_eq!(trial_reservation(111, 1), (1, 111));
    assert_eq!(trial_reservation(111, 2), (2, 367));
    assert_eq!(trial_reservation(111, 64), (4, 879));
    assert_eq!(trial_reservation(TRIAL_MIB, 2), (1, TRIAL_MIB));
    assert_eq!(trial_weight(200_000, 10), 2);
    assert_eq!(trial_weight(25 << 20, 80), 111);
    assert_eq!(trial_weight(u64::MAX, usize::MAX), TRIAL_MIB);
}

#[test]
fn file_error_no_account_is_internal() {
    let error = |failure| {
        file_error(RenderError { at: 0, failure }, 3)
            .downcast::<ApiError>()
            .expect("an API error")
    };
    assert!(matches!(
        error(RenderFailure::NoAccount),
        ApiError::Internal
    ));
    // The other mappings stay as they were.
    assert!(matches!(error(RenderFailure::Busy), ApiError::Busy));
    assert!(matches!(error(RenderFailure::Unavailable), ApiError::Busy));
    assert!(matches!(
        error(RenderFailure::Cpu),
        ApiError::PdfValidationFailed { document_id: 3 }
    ));
}

#[test]
fn trial_width_is_at_most_the_share() {
    // One account's share of the send slots, rounded up (#73, §1).
    assert_eq!(trial_workers(2, 3), 1);
    assert_eq!(trial_workers(1, 3), 1);
    assert_eq!(trial_workers(4, 3), 2);
    assert_eq!(trial_workers(5, 10), 3);
    assert_eq!(trial_workers(4, 1), 1);
    assert_eq!(trial_workers(0, 3), 0);
}

#[test]
fn widths_end_at_moved_fields() {
    let (text, sign) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let field = |x, y, width, height| TabBox {
        x,
        y,
        width,
        height,
        font_size: 10.,
    };
    let page = (612., 792.);
    let areas = page_areas(
        vec![
            (text, field(400., 100., None, None)),
            (sign, field(600., 100., Some(140.), Some(40.))),
        ],
        page,
    );
    assert_eq!((areas[&text].x, areas[&text].width), (400., 72.));
    assert_eq!((areas[&sign].x, areas[&sign].width), (472., 140.));
    // One that moves up into the row counts too.
    let areas = page_areas(
        vec![
            (text, field(100., 755., None, None)),
            (sign, field(300., 780., Some(140.), Some(40.))),
        ],
        page,
    );
    assert_eq!(areas[&sign].y, 752.);
    assert_eq!(areas[&text].width, 200.);
}

#[test]
fn fields_stay_on_the_page() {
    let area = |x, y, width, height, one_line| layout::Area {
        x,
        y,
        width,
        height,
        one_line,
    };
    let page = (612., 792.);
    for (given, wanted) in [
        (
            area(10., 20., 30., 40., false),
            area(10., 20., 30., 40., false),
        ),
        (
            area(600., 780., 140., 40., false),
            area(472., 752., 140., 40., false),
        ),
        (
            area(5., 5., 700., 900., false),
            area(0., 0., 612., 792., false),
        ),
        (
            area(300., 788., 312., 4., true),
            area(300., 780., 312., 12., true),
        ),
    ] {
        assert_eq!(on_page(given, 10., page), wanted);
    }
}

#[test]
fn no_evidence_of_a_disclosure_is_lost() {
    use serde_json::json;
    let d = disclosure(json!({"time": "t", "language": null, "ip": 7, "hash": "h", "version": 2}));
    assert_eq!(
        (d.time.as_deref(), d.hash.as_deref()),
        (Some("t"), Some("h"))
    );
    assert_eq!((d.language, d.ip), (None, None));
    assert_eq!(d.other.as_deref(), Some(r#"{"ip":7,"version":2}"#));
    assert_eq!(disclosure(json!("yes")).other.as_deref(), Some("\"yes\""));
    assert!(disclosure(json!({"time": "t"})).other.is_none());
    assert!(disclosure(json!(null)).other.is_none());
}

#[test]
fn letter_in_either_orientation() {
    assert!(letter(612., 792.));
    assert!(letter(791.6, 612.3));
    assert!(!letter(612., 794.));
    assert!(!letter(595., 842.));
}

#[tokio::test]
async fn trial_shares_workers_and_drops_pending_files() {
    use tokio::sync::Semaphore;
    let pool = Semaphore::new(2);
    let gate = Semaphore::new(0);
    let started = std::cell::Cell::new(0);
    let mut large = Box::pin(trial_documents(
        (0..10).map(|_| async {
            let _slot = pool.acquire().await.unwrap();
            started.set(started.get() + 1);
            gate.acquire().await.unwrap().forget();
            Ok::<_, ()>(())
        }),
        2,
    ));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(large.as_mut().poll(&mut cx).is_pending());
    assert_eq!(started.get(), 2);
    let mut other = Box::pin(pool.acquire());
    assert!(other.as_mut().poll(&mut cx).is_pending());
    gate.add_permits(1);
    assert!(large.as_mut().poll(&mut cx).is_pending());
    assert!(other.as_mut().poll(&mut cx).is_ready());
    drop(large);
    assert_eq!(pool.available_permits(), 2);
}

#[tokio::test]
async fn trial_refuses_in_order_and_cancels_later_files() {
    let first = tokio::sync::Semaphore::new(0);
    let seen = std::cell::Cell::new(0);
    let mut trial = Box::pin(trial_documents(
        (0..5).map(|i| {
            let (first, seen) = (&first, &seen);
            async move {
                seen.set(seen.get() + 1);
                if i == 0 {
                    first.acquire().await.unwrap().forget();
                }
                Err::<(), _>(i)
            }
        }),
        3,
    ));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(trial.as_mut().poll(&mut cx).is_pending());
    assert_eq!(seen.get(), 2);
    first.add_permits(1);
    assert_eq!(trial.await, Err(0));
}

#[tokio::test]
async fn trial_bounds_files_and_returns_them_in_order() {
    let gates = [0, 1, 0, 0].map(tokio::sync::Semaphore::new);
    let started = std::cell::Cell::new(0);
    let mut jobs = Box::pin(trial_documents(
        gates.iter().enumerate().map(|(i, gate)| {
            let started = &started;
            async move {
                started.set(started.get() + 1);
                gate.acquire().await.unwrap().forget();
                Ok::<_, ()>(i)
            }
        }),
        2,
    ));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(jobs.as_mut().poll(&mut cx).is_pending());
    assert_eq!(started.get(), 3);
    for gate in &gates {
        gate.add_permits(1);
    }
    assert_eq!(jobs.await.unwrap(), [0, 1, 2, 3]);
}
