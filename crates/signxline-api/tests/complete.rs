//! Completion races are arranged at the last verification, without sleeps.
#[path = "../../signxline-pdf/tests/common/mod.rs"]
mod common;
#[path = "../../signxline-pdf/tests/corpus_support/mod.rs"]
mod corpus_support;
#[path = "common/mod.rs"]
mod rest;
#[path = "../../signxline-seal/tests/support/mod.rs"]
mod support;
use rest::*;
use serde_json::json;
use sha2::{Digest, Sha256};
use signxline_api::{complete::*, render::*};
use signxline_core::{
    EnvelopeId,
    audit::audit_hash,
    envelope::{EnvelopeStatus as Status, RecipientStatus},
};
use signxline_fonts::Fonts;
use signxline_pdf::{Document, merge};
use signxline_seal::{Keys, SealError, SealIdentity, TsaError};
use signxline_store::{SealedFile, SealedKind};
use std::{
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
};
use time::Duration;

on_both_databases! {
    download_table,
    download_after_demotion,
    preview_after_demotion,
    download_during_completion,
    certificate_names_the_final_files,
    completes_once,
    embedded_completion_mail,
    working_bytes,
    built_corpus_completes,
    #[ignore = "needs the fetched files, run make test-corpus"]
    fetched_corpus_completes,
    certificate_holds_the_final_hash,
    starts_again_when_a_name_changed,
    starts_again_when_an_event_was_added,
    a_later_view_changes_no_evidence,
    an_added_signer_is_waited_for,
    a_void_wins,
    stops_before_the_commit,
    unclear_commit,
    clock_ahead,
    revoked_with_a_wrong_clock,
    tsa_down,
    rescue_finds_old_ones,
    space_too_small,
    verify_command,
    last_signature_queues_completion,
    last_certified_delivery_queues_completion,
    html_values_land_on_their_spots,
    html_choices_land_on_their_spots,
}

type Hook = Pin<Box<dyn Future<Output = ()> + Send>>;
#[derive(Default)]
struct Worker {
    sources: Mutex<Vec<Vec<u8>>>,
    hook: Mutex<Option<Hook>>,
    sizes: Mutex<Vec<usize>>,
    wrong: AtomicBool,
    drew_signature: AtomicBool,
    before_make: Mutex<Option<Hook>>,
    needed: AtomicUsize,
    down: AtomicBool,
    timestamp: AtomicBool,
}

#[async_trait::async_trait]
impl Renderer for Worker {
    async fn run(&self, r: RenderRequest) -> Result<RenderOutput, RenderError> {
        self.sources.lock().unwrap().push(r.document.to_vec());
        Ok(renderer::run_local(&r))
    }
    async fn flatten(&self, source: &[u8]) -> Result<signxline_pdf::Flattened, RenderError> {
        Ok(Document::open(source.to_vec()).unwrap().flatten().unwrap())
    }
    async fn make_file(&self, j: &FileJob) -> Result<(Vec<u8>, Space), RenderError> {
        let hook = self.before_make.lock().unwrap().take();
        if let Some(hook) = hook {
            hook.await
        }
        for part in &j.parts {
            if let Part::Document { source, .. } = part {
                self.sources.lock().unwrap().push(source.clone());
            }
            if let Part::Document { items, .. } = part
                && items.iter().any(|item| matches!(item, Drawn::Image { .. }))
            {
                self.drew_signature.store(true, SeqCst);
            }
        }
        self.sizes.lock().unwrap().push(j.space);
        let f = Fonts::load(None).unwrap();
        let parts: Vec<_> = j
            .parts
            .iter()
            .map(|p| {
                Document::open(match p {
                    Part::Certificate(b) => b.clone(),
                    Part::Document { source, items } => Document::open(source.clone())
                        .unwrap()
                        .draw(items, &f, &j.meta)
                        .unwrap(),
                })
                .unwrap()
            })
            .collect();
        let doc = if parts.len() == 1 {
            parts.into_iter().next().unwrap()
        } else {
            Document::open(
                Document::open(merge(&parts).unwrap())
                    .unwrap()
                    .draw(
                        &[],
                        &f,
                        &Meta {
                            stamp: false,
                            ..j.meta.clone()
                        },
                    )
                    .unwrap(),
            )
            .unwrap()
        };
        if j.space == 0 {
            return Ok((
                doc.draw(
                    &[],
                    &f,
                    &Meta {
                        stamp: false,
                        ..j.meta.clone()
                    },
                )
                .unwrap(),
                Space {
                    contents: 0..0,
                    byte_range: 0..0,
                },
            ));
        }
        Ok(doc.with_space(j.space, j.at).unwrap())
    }
    async fn verify_file(&self, j: &FileJob, b: &[u8]) -> Result<Space, RenderError> {
        let mut s = Document::open(b.to_vec()).unwrap().find_space().unwrap();
        if self.wrong.load(SeqCst) {
            s.contents.start += 1
        }
        if j.parts.len() > 1 && matches!(j.parts.last(), Some(Part::Certificate(_))) {
            let hook = self.hook.lock().unwrap().take();
            if let Some(h) = hook {
                h.await
            }
        }
        Ok(s)
    }
}

#[async_trait::async_trait]
impl Sign for Worker {
    async fn sign(
        &self,
        key: &SealIdentity,
        b: &mut [u8],
        s: &signxline_seal::Space,
    ) -> Result<(), SealError> {
        if self.down.load(SeqCst) {
            return Err(TsaError::Unreachable.into());
        }
        let needed = self.needed.load(SeqCst);
        if s.contents.len() < 2 * needed + 2 {
            return Err(SealError::TooSmall { needed });
        }
        key.sealer(None)?.seal(b, s).await?;
        if self.timestamp.load(SeqCst) {
            timestamp(b, s)
        }
        Ok(())
    }
}

struct Case {
    e: Arc<Env>,
    id: EnvelopeId,
    w: Arc<Worker>,
    keys: Arc<Keys>,
    fonts: Fonts,
}
impl Case {
    async fn new(n: u32) -> Self {
        let w = Arc::new(Worker::default());
        let fonts = Fonts::load(None).unwrap();
        let e = Arc::new(
            env_pdf_with(|s| {
                s.renderer = w.clone();
                s.fonts = fonts.clone();
            })
            .await,
        );
        let token = e.token_a(&e.sender_a).await;
        let docs: Vec<_> = (1..=n)
            .map(|i| inline_doc(i, &pdf::letter_hello()))
            .collect();
        let definition = json!({
            "emailSubject":"Test","status":"sent","documents":docs,
            "recipients":{"signers":[person(1,1)],"carbonCopies":[person(2,1)]}
        });
        let id = e.create_envelope(&token, &definition).await;
        // The trial already built the complete set. Count only the job below.
        assert_eq!(
            w.sizes.lock().unwrap().len(),
            n as usize + if n > 1 { 3 } else { 2 }
        );
        w.sizes.lock().unwrap().clear();
        let keys = Arc::new(Keys::new(
            e.store.clone(),
            e.ring.clone(),
            e.clock.clone(),
            None,
            None,
        ));
        let c = Self {
            e,
            id,
            w,
            keys,
            fonts,
        };
        c.finish().await;
        c
    }
    async fn finish(&self) {
        let e = &self.e;
        let mut r = e.read_recipients(self.id).await.remove(0);
        r.status = RecipientStatus::Completed;
        r.completed_at = Some(t0());
        let mut tx = e.store.begin().await.unwrap();
        assert!(
            tx.update_recipient(
                e.a.id,
                &e.admin_viewer(),
                self.id,
                &r,
                signxline_store::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        tx.commit().await.unwrap();
        e.set_row(self.id, |r| {
            r.status = Status::Delivered;
            r.delivered_at = Some(t0())
        })
        .await;
    }
    fn hook(&self, f: impl Future<Output = ()> + Send + 'static) {
        *self.w.hook.lock().unwrap() = Some(Box::pin(f))
    }
    async fn run(&self) -> anyhow::Result<()> {
        complete(&self.e.api, self.id, &self.keys, &self.fonts, &*self.w).await
    }
    async fn files(&self) -> Vec<SealedFile> {
        self.e
            .store
            .begin()
            .await
            .unwrap()
            .sealed_files(self.id)
            .await
            .unwrap()
    }
    async fn bytes(&self, f: &SealedFile) -> Vec<u8> {
        self.e
            .api
            .blobs
            .get(&self.e.a, &self.e.read_blob_meta(f.blob).await.unwrap())
            .await
            .unwrap()
    }
    async fn certificate(&self) -> String {
        let f = self
            .files()
            .await
            .into_iter()
            .find(|f| f.kind == SealedKind::Certificate)
            .unwrap();
        Document::open(self.bytes(&f).await)
            .unwrap()
            .text()
            .unwrap()
            .into_iter()
            .flat_map(|p| p.glyphs)
            .map(|g| g.text)
            .collect::<String>()
            .split_whitespace()
            .collect()
    }
    async fn pending(&self, status: Status) {
        assert_eq!(self.e.read_envelope(self.id).await.status, status);
        assert!(self.files().await.is_empty());
        assert!(
            !self
                .e
                .audit_records(self.id)
                .await
                .iter()
                .any(|r| r.action == "completed")
        );
    }
    async fn done(&self) {
        assert_eq!(
            self.e.read_envelope(self.id).await.status,
            Status::Completed
        );
        assert_eq!(
            self.e
                .audit_records(self.id)
                .await
                .iter()
                .filter(|r| r.action == "completed")
                .count(),
            1
        );
        verify(&*self.e.store, &self.e.api.blobs, self.id)
            .await
            .unwrap();
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|n| format!("{n:02x}")).collect()
}

async fn certificate_names_the_final_files() {
    let c = Case::new(2).await;
    let mut rows = c.e.read_recipients(c.id).await;
    rows[0].disclosure = Some(json!({"language":"fr","ip":null}));
    rows[0].signing_ip = Some("192.0.2.3".into());
    let mut tx = c.e.store.begin().await.unwrap();
    assert!(
        tx.update_recipient(
            c.e.a.id,
            &c.e.admin_viewer(),
            c.id,
            &rows[0],
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    c.w.timestamp.store(true, SeqCst);
    c.run().await.unwrap();
    let cert = c.certificate().await;
    let files = c.files().await;
    assert_eq!(files.len(), 5);
    let file = files
        .iter()
        .find(|f| f.kind == SealedKind::Certificate)
        .unwrap();
    let doc = Document::open(c.bytes(file).await).unwrap();
    for page in doc.pages() {
        assert_eq!((page.width, page.height), (612., 792.));
    }
    assert!(cert.contains("Disclosurelanguagefr"), "{cert}");
    assert!(cert.contains("SignedfromIP192.0.2.3"));
    assert!(!cert.contains("Disclosureaccepted") && !cert.contains("DisclosureIP"));
    for f in files.iter().filter(|f| f.kind == SealedKind::Document) {
        let bytes = c.bytes(f).await;
        // RFC 3161 signature timestamp attribute in the final Contents.
        assert!(
            bytes
                .windows(26)
                .any(|w| w == b"060B2A864886F70D010910020E")
        );
        assert!(cert.contains(&hex(&Sha256::digest(bytes))));
    }
}

async fn embedded_completion_mail() {
    let c = Case::new(1).await;
    let mut rows = c.e.read_recipients(c.id).await;
    rows[0].client_user_id = Some("embedded".into());
    let mut tx = c.e.store.begin().await.unwrap();
    assert!(
        tx.update_recipient(
            c.e.a.id,
            &c.e.admin_viewer(),
            c.id,
            &rows[0],
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    c.run().await.unwrap();
    let targets: Vec<_> =
        c.e.faults
            .mails()
            .into_iter()
            .filter(|m| m.kind == signxline_core::mail::MailKind::Completed)
            .map(|m| m.to)
            .collect();
    use signxline_store::MailTarget;
    assert_eq!(targets.len(), 2);
    assert!(targets.contains(&MailTarget::Sender(c.id)));
    assert!(targets.contains(&MailTarget::Recipient(rows[1].recipient_id_guid)));
}

async fn completes_once() {
    let c = Case::new(1).await;
    let n = c.e.blob_count();
    let (a, b) = tokio::join!(c.run(), c.run());
    a.unwrap();
    b.unwrap();
    c.done().await;
    assert_eq!(c.e.blob_count(), n + 3);
    let mut targets = Vec::new();
    let mut tx = c.e.store.begin().await.unwrap();
    for mail in
        c.e.faults
            .mails()
            .into_iter()
            .filter(|m| m.kind == signxline_core::mail::MailKind::Completed)
    {
        assert!(!targets.contains(&mail.to));
        targets.push(mail.to);
        let token = download_token(&c.e.ring, &c.e.a, mail.id).unwrap();
        let link = tx
            .download_link(&signxline_oauth::random::hash(&token))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(link.envelope, c.id);
        assert_eq!(link.expires_at - link.created_at, Duration::days(90));
        assert_eq!(tx.mail(mail.id).await.unwrap(), Some(mail));
    }
    tx.rollback().await.unwrap();
    assert_eq!(targets.len(), 3);
}

async fn certificate_holds_the_final_hash() {
    let c = Case::new(1).await;
    c.run().await.unwrap();
    let trail = c.e.audit_records(c.id).await;
    let last = trail.last().unwrap();
    assert_eq!(last.action, "files_sealed");
    let hash = hex(&audit_hash(&trail[trail.len() - 2]).unwrap());
    assert!(c.certificate().await.contains(&hash));
    for f in c.files().await {
        assert!(last.details.values().any(|v| *v == hex(&f.sha256)));
        let bytes = c.bytes(&f).await;
        assert!(
            String::from_utf8_lossy(&bytes)
                .to_lowercase()
                .contains(&hash),
            "{:?}",
            f.kind
        );
    }
}

// Each test has one server: on PostgreSQL a test has one schema.
async fn starts_again_when_a_name_changed() {
    starts_again(false).await
}
async fn starts_again_when_an_event_was_added() {
    starts_again(true).await
}
async fn starts_again(audit: bool) {
    let c = Case::new(1).await;
    let n = c.e.blob_count();
    let (e, id) = (c.e.clone(), c.id);
    c.hook(async move {
        if audit {
            use signxline_core::audit::*;
            let mut tx = e.store.begin().await.unwrap();
            let head = tx
                .last_audit_event(
                    e.a.id,
                    &e.admin_viewer(),
                    id,
                    signxline_store::EnvelopeKind::Envelope,
                )
                .await
                .unwrap()
                .unwrap();
            let record = next_record(
                Some((&head.record, head.hash)),
                AuditEvent {
                    at: t0(),
                    actor: Actor::System,
                    envelope_id: id,
                    envelope_status: Status::Delivered,
                    action: "read".into(),
                    client_ip: None,
                    details: Default::default(),
                },
            );
            assert!(
                tx.append_audit_event(
                    e.a.id,
                    &e.admin_viewer(),
                    &signxline_store::AuditEventRow {
                        account_id: e.a.id,
                        hash: audit_hash(&record).unwrap(),
                        record
                    },
                    signxline_store::EnvelopeKind::Envelope
                )
                .await
                .unwrap()
            );
            tx.commit().await.unwrap();
        } else {
            let mut recipient = e.read_recipients(id).await.remove(1);
            recipient.name = "Changed".into();
            let mut tx = e.store.begin().await.unwrap();
            assert!(
                tx.update_recipient(
                    e.a.id,
                    &e.admin_viewer(),
                    id,
                    &recipient,
                    signxline_store::EnvelopeKind::Envelope
                )
                .await
                .unwrap()
            );
            tx.commit().await.unwrap();
            e.set_row(id, |_| {}).await
        }
    });
    c.run().await.unwrap();
    c.done().await;
    assert_eq!(c.w.sizes.lock().unwrap().len(), 6);
    assert_eq!(c.e.blob_count(), n + 3);
    if !audit {
        assert!(c.certificate().await.contains("Changed"))
    }
}

async fn an_added_signer_is_waited_for() {
    let c = Case::new(1).await;
    let (e, id) = (c.e.clone(), c.id);
    c.hook(async move {
        let mut r = e.read_recipients(id).await.remove(0);
        r.recipient_id = 3;
        r.recipient_id_guid = signxline_core::RecipientIdGuid::new();
        r.status = RecipientStatus::Delivered;
        r.delivered_at = Some(t0());
        r.completed_at = None;
        r.name = "Third".into();
        let mut tx = e.store.begin().await.unwrap();
        tx.insert_recipient(
            e.a.id,
            &e.admin_viewer(),
            id,
            &r,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        e.set_row(id, |_| {}).await;
    });
    c.run().await.unwrap();
    c.pending(Status::Delivered).await;
    let mut r =
        c.e.read_recipients(id)
            .await
            .into_iter()
            .find(|r| r.recipient_id == 3)
            .unwrap();
    use signxline_store::{AdoptedSignatureRow, Checked, TabKind, TabOrigin, TabPosition, TabRow};
    let grant = signer_writer(&c.e, id, 3).await.signer().unwrap();
    let mut pixels = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut pixels, 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[0, 0, 0, 255, 0, 0, 0, 0])
            .unwrap();
    }
    let meta =
        c.e.api
            .blobs
            .put(&c.e.a, "image/png", &pixels)
            .await
            .unwrap();
    let adoption = AdoptedSignatureRow {
        id: uuid::Uuid::new_v4(),
        guid: r.recipient_id_guid,
        initials: false,
        method: "drawn".into(),
        font: None,
        blob: meta.id,
        sha256: meta.sha256,
        created_at: t0(),
    };
    let tab = TabRow {
        envelope_id: id,
        tab_id: signxline_core::TabId::new(),
        recipient_id: 3,
        tab_type: TabKind::Tab(signxline_core::tabs::TabType::SignHere),
        parent_tab_id: None,
        origin: TabOrigin::Fixed,
        document_id: Some(1),
        position: Some(TabPosition {
            page: 1,
            x: 50,
            y: 100,
            width: 140,
            height: 40,
        }),
        label: String::new(),
        value: adoption.id.to_string(),
        original_value: None,
        locked: None,
        required: None,
        tab_order: None,
        props: Default::default(),
        seq: 1,
    };
    let mut tx = c.e.store.begin().await.unwrap();
    tx.insert_blob_meta(&meta).await.unwrap();
    assert_eq!(
        tx.insert_adopted_signature(
            &grant,
            std::time::Duration::from_secs(1200),
            t0(),
            &adoption
        )
        .await
        .unwrap(),
        Checked::Done
    );
    assert!(
        tx.insert_tab(
            c.e.a.id,
            &c.e.admin_viewer(),
            id,
            &tab,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    r.status = RecipientStatus::Completed;
    r.completed_at = Some(t0());
    let mut tx = c.e.store.begin().await.unwrap();
    tx.update_recipient(
        c.e.a.id,
        &c.e.admin_viewer(),
        id,
        &r,
        signxline_store::EnvelopeKind::Envelope,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    c.run().await.unwrap();
    c.done().await;
    assert!(c.certificate().await.contains("Third"));
    assert!(c.w.drew_signature.load(SeqCst));
}

async fn a_void_wins() {
    let c = Case::new(1).await;
    let (e, id) = (c.e.clone(), c.id);
    let n = e.blob_count();
    c.hook(async move { e.set_row(id, |r| r.status = Status::Voided).await });
    c.run().await.unwrap();
    c.pending(Status::Voided).await;
    assert_eq!(c.e.blob_count(), n);
    assert!(
        !c.e.faults
            .mails()
            .iter()
            .any(|m| m.kind == signxline_core::mail::MailKind::Completed)
    );
}

async fn stops_before_the_commit() {
    let c = Case::new(1).await;
    let n = c.e.blob_count();
    // Make the blob store unwritable after reading the source.
    let dir = c.e.blob_dir.clone();
    let saved = dir.with_extension("saved");
    let original = dir.clone();
    let backup = saved.clone();
    *c.w.before_make.lock().unwrap() = Some(Box::pin(async move {
        std::fs::rename(&original, backup).unwrap();
        std::fs::write(original, []).unwrap();
    }));
    assert!(c.run().await.is_err());
    std::fs::remove_file(&dir).unwrap();
    std::fs::rename(saved, dir).unwrap();
    c.pending(Status::Delivered).await;
    c.w.wrong.store(true, SeqCst);
    assert!(c.run().await.is_err());
    c.w.wrong.store(false, SeqCst);
    // The envelope, two recipients, three blobs, file rows, two events,
    // and three sets of link, mail and delivery job.
    for i in 1..=18 {
        c.e.faults.fail_write.store(i, SeqCst);
        assert!(c.run().await.is_err());
        c.pending(Status::Delivered).await;
        assert_eq!(c.e.blob_count(), n);
    }
    c.run().await.unwrap();
    c.done().await;
}

async fn unclear_commit() {
    let c = Case::new(1).await;
    c.e.faults.set_commit(CommitMode::Unclear);
    assert!(c.run().await.is_err());
    c.e.faults.set_commit(CommitMode::Pass);
    c.done().await;
    c.run().await.unwrap();
    c.done().await;
    assert_eq!(
        c.e.faults
            .mails()
            .iter()
            .filter(|m| m.kind == signxline_core::mail::MailKind::Completed)
            .count(),
        3
    );
}

async fn clock_ahead() {
    let c = Case::new(1).await;
    c.keys.current(c.e.b.id).await.unwrap();
    c.e.clock.advance(Duration::days(3));
    c.keys.rotate(c.e.b.id, false).await.unwrap().new.unwrap();
    c.e.clock.set(t0());
    assert!(c.run().await.is_err());
    c.pending(Status::Delivered).await;
    c.keys.reset_lists().await.unwrap();
    c.run().await.unwrap();
    c.done().await;
}

async fn revoked_with_a_wrong_clock() {
    let c = Case::new(1).await;
    let (keys, e) = (c.keys.clone(), c.e.clone());
    c.hook(async move {
        e.clock.advance(Duration::days(1));
        keys.current(e.b.id).await.unwrap();
        e.clock.set(t0());
        assert!(keys.rotate(e.a.id, true).await.unwrap().new.is_err());
    });
    assert!(c.run().await.is_err());
    c.pending(Status::Delivered).await;
    c.keys.reset_lists().await.unwrap();
    c.run().await.unwrap();
    c.done().await;
}

async fn tsa_down() {
    let c = Case::new(1).await;
    let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
    let _guard = metrics::set_default_local_recorder(&recorder);
    c.w.down.store(true, SeqCst);
    for _ in 0..10 {
        assert!(c.run().await.is_err())
    }
    c.pending(Status::Delivered).await;
    signxline_api::jobs::completion_stuck(c.id);
    assert!(
        recorder
            .handle()
            .render()
            .contains("signxline_completions_stuck 1")
    );
    c.w.down.store(false, SeqCst);
    rescue(&*c.e.api.store).await.unwrap();
    assert_eq!(c.e.faults.enqueued("complete_envelope").len(), 1);
    c.run().await.unwrap();
    c.done().await;
}

async fn rescue_finds_old_ones() {
    let c = Case::new(1).await;
    for _ in 0..2 {
        rescue(&*c.e.api.store).await.unwrap()
    }
    let jobs = c.e.faults.enqueued("complete_envelope");
    assert_eq!(jobs.len(), 1);
    assert_eq!(
        jobs[0].1.dedupe_key,
        Some(format!(
            "complete:{}:{}",
            c.id,
            c.e.read_envelope(c.id).await.version
        ))
    );
    c.run().await.unwrap();
    c.done().await;
}

async fn space_too_small() {
    let c = Case::new(1).await;
    c.w.needed.store(129 * 1024, SeqCst);
    assert!(c.run().await.is_err());
    let sizes = c.w.sizes.lock().unwrap().clone();
    assert_eq!(sizes[1], 2 * sizes[0]);
    assert_eq!(sizes.last(), Some(&(128 * 1024)));
    c.pending(Status::Delivered).await;
    c.w.needed.store(30 * 1024, SeqCst);
    c.run().await.unwrap();
    c.done().await;
}

async fn verify_command() {
    let c = Case::new(1).await;
    c.run().await.unwrap();
    c.done().await;
    c.e.faults.change_event.store(true, SeqCst);
    assert!(verify(&*c.e.api.store, &c.e.api.blobs, c.id).await.is_err());
    c.e.faults.change_event.store(false, SeqCst);
    let f = c.files().await.remove(0);
    let path =
        c.e.blob_dir
            .join(c.e.read_blob_meta(f.blob).await.unwrap().storage_key);
    let mut b = std::fs::read(&path).unwrap();
    b[0] ^= 1;
    std::fs::write(path, b).unwrap();
    assert!(verify(&*c.e.store, &c.e.api.blobs, c.id).await.is_err());
}

// Supply the unsigned timestamp attribute in memory so these tests use no
// sockets. The authority issues a real token over each fresh signature.
fn timestamp(bytes: &mut [u8], space: &signxline_seal::Space) {
    use der::{
        Any, Decode, Encode,
        asn1::{Int, OctetString},
    };
    use support::{Authority, Imprint, Request, info, sha256, token};
    let issued =
        Authority::new("test").issue_tsa(vec![const_oid::db::rfc5280::ID_KP_TIME_STAMPING], true);
    let signature = support::signature(bytes, space);
    let mut data = support::signed_data(&signature);
    let mut signer = data.signer_infos.0.get(0).unwrap().clone();
    let digest = Sha256::digest(signer.signature.as_bytes());
    let request = Request {
        version: 1,
        imprint: Imprint {
            hash_algorithm: sha256(),
            hashed_message: OctetString::new(digest.to_vec()).unwrap(),
        },
        nonce: Int::new(&[1]).unwrap(),
        cert_req: true,
    };
    let value = Any::from_der(&token(&info(&request), &issued)).unwrap();
    let attribute = x509_cert::attr::Attribute {
        oid: support::TIME_STAMP_TOKEN,
        values: vec![value].try_into().unwrap(),
    };
    signer.unsigned_attrs = Some(vec![attribute].try_into().unwrap());
    data.signer_infos = vec![signer].try_into().unwrap();
    let mut cms = cms::content_info::ContentInfo::from_der(&signature).unwrap();
    cms.content = Any::encode_from(&data).unwrap();
    let encoded = hex(&cms.to_der().unwrap()).to_uppercase();
    bytes[space.contents.start + 1..][..encoded.len()].copy_from_slice(encoded.as_bytes());
}

async fn last_signature_queues_completion() {
    last_actor(false).await
}
async fn last_certified_delivery_queues_completion() {
    last_actor(true).await
}
async fn last_actor(certified: bool) {
    use signxline_api::write::{Change, Retry, Target, write_envelope};
    use signxline_core::envelope::{Action, apply};
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let recipients = if certified {
        json!({"certifiedDeliveries":[person(1,1)]})
    } else {
        json!({"signers":[person(1,1)]})
    };
    let definition = json!({
        "emailSubject":"Test","status":"sent",
        "documents":[inline_doc(1,&pdf::letter_hello())],"recipients":recipients
    });
    let id = e.create_envelope(&token, &definition).await;
    let writer = signer_writer(&e, id, 1).await;
    let target = Target::new(&e.api, &writer, id, None);
    let mut actions = vec![Action::Delivered { recipient_id: 1 }];
    if !certified {
        actions.push(Action::Completed { recipient_id: 1 })
    }
    for action in actions {
        assert!(e.faults.enqueued("complete_envelope").is_empty());
        write_envelope(&target, Retry::Fresh, |fresh| {
            Ok(Change::new(
                apply(&fresh.state(), &action, target.now).unwrap(),
                (),
            ))
        })
        .await
        .unwrap();
    }
    let row = e.read_envelope(id).await;
    assert_eq!(row.status, Status::Delivered);
    let jobs = e.faults.enqueued("complete_envelope");
    assert_eq!(jobs.len(), 1);
    assert_eq!(
        jobs[0].1.dedupe_key,
        Some(format!("complete:{id}:{}", row.version))
    );
    assert_eq!(jobs[0].1.max_attempts, 10);
}

/// Someone who has signed can open the page again to read. The certificate
/// must name the view they signed with, not that one.
async fn a_later_view_changes_no_evidence() {
    use signxline_core::audit::*;
    let c = Case::new(1).await;
    let e = &c.e;
    let mut signer = e.read_recipients(c.id).await.remove(0);
    signer.client_user_id = Some("1".into());
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.update_recipient(
            e.a.id,
            &e.admin_viewer(),
            c.id,
            &signer,
            signxline_store::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    for (method, at) in [("Passport", t0()), ("Nothing", t0() + Duration::hours(1))] {
        let head = tx
            .last_audit_event(
                e.a.id,
                &e.admin_viewer(),
                c.id,
                signxline_store::EnvelopeKind::Envelope,
            )
            .await
            .unwrap()
            .unwrap();
        let record = next_record(
            Some((&head.record, head.hash)),
            AuditEvent {
                at,
                actor: Actor::System,
                envelope_id: c.id,
                envelope_status: Status::Delivered,
                action: "view_created".into(),
                client_ip: None,
                details: [("recipient_id", "1"), ("method", method)]
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .into(),
            },
        );
        let row = signxline_store::AuditEventRow {
            account_id: e.a.id,
            hash: audit_hash(&record).unwrap(),
            record,
        };
        assert!(
            tx.append_audit_event(
                e.a.id,
                &e.admin_viewer(),
                &row,
                signxline_store::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
    }
    tx.commit().await.unwrap();
    c.run().await.unwrap();
    let text = c.certificate().await;
    assert!(text.contains("method=Passport"), "{text}");
    assert!(!text.contains("method=Nothing"), "{text}");
}

async fn download_after_demotion() {
    demote_during_download(true).await;
}

async fn preview_after_demotion() {
    demote_during_download(false).await;
}

async fn demote_during_download(sealed: bool) {
    let c = Case::new(1).await;
    if sealed {
        c.run().await.unwrap();
    } else {
        c.e.set_row(c.id, |r| r.status = Status::Delivered).await;
    }
    let e = &c.e;
    let token = e.token_a(&e.admin_a).await;
    let before = e.audit_records(c.id).await;
    let store = e.store.clone();
    let (a, u) = (e.a.id, e.admin_a.id);
    // The guard rolls back once, then preparation releases its snapshot.
    e.faults.set_after_rollback(1, async move {
        let mut tx = store.begin().await.unwrap();
        tx.change_rights(a).await.unwrap();
        let mut m = tx.memberships_for_user(u).await.unwrap().remove(0);
        m.profile = signxline_store::Builtin::Sender.into();
        tx.upsert_membership(&m).await.unwrap();
        tx.commit().await.unwrap();
    });
    let path = account_path(a, &format!("/envelopes/{}/documents/1", c.id));
    let (status, _, bytes) = e
        .send(
            REST_HOST,
            axum::http::Method::GET,
            &path,
            Some(&token),
            None,
        )
        .await;
    assert_eq!(status, 400);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["errorCode"],
        "ENVELOPE_DOES_NOT_EXIST"
    );
    assert_eq!(before, e.audit_records(c.id).await);
}

async fn download_table() {
    use axum::http::Method;
    let c = Case::new(1).await;
    let e = &c.e;
    let token = e.token_a(&e.sender_a).await;
    for (status, sealed) in [
        (Status::Delivered, false),
        (Status::Declined, false),
        (Status::Voided, false),
        (Status::Completed, false),
        (Status::Completed, true),
    ] {
        if sealed {
            c.finish().await;
            c.run().await.unwrap()
        } else {
            e.set_row(c.id, move |r| r.status = status).await;
        }
        let path = account_path(e.a.id, &format!("/envelopes/{}/documents", c.id));
        let (code, _, list) = e
            .send(REST_HOST, Method::GET, &path, Some(&token), None)
            .await;
        assert_eq!(code, 200, "list {status:?}, sealed={sealed}");
        let list: serde_json::Value = serde_json::from_slice(&list).unwrap();
        assert_eq!(
            list["envelopeDocuments"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["documentId"] == "certificate"),
            sealed
        );
        for (name, kind) in [
            ("1", SealedKind::Document),
            ("combined", SealedKind::Document),
            ("combined?certificate=FaLsE", SealedKind::Document),
            ("combined?certificate=TrUe", SealedKind::CombinedCertificate),
            ("certificate", SealedKind::Certificate),
            ("archive", SealedKind::Certificate),
            ("portfolio", SealedKind::Document),
        ] {
            let (code, _, bytes) = e
                .send(
                    REST_HOST,
                    Method::GET,
                    &format!("{path}/{name}"),
                    Some(&token),
                    None,
                )
                .await;
            if name == "portfolio" {
                assert!(
                    String::from_utf8_lossy(&bytes).contains("NOT_IMPLEMENTED_IN_THIS_RELEASE")
                );
                continue;
            }
            assert_eq!(code, 200, "{name} {status:?}");
            if name == "archive" {
                assert!(bytes.starts_with(b"PK"));
                assert!(memchr::memmem::find(&bytes, b"certificate.pdf").is_some());
            } else if sealed {
                let file = c
                    .files()
                    .await
                    .into_iter()
                    .find(|f| f.kind == kind)
                    .unwrap();
                assert!(bytes == c.bytes(&file).await);
            } else if name == "1" {
                assert_eq!(bytes, pdf::letter_hello());
            } else {
                let d = Document::open(bytes).unwrap();
                assert!(d.find_space().is_err());
                if name.starts_with("combined") {
                    assert_eq!(d.pages().len() > 1, name.ends_with("TrUe"));
                } else {
                    let text: String = d
                        .text()
                        .unwrap()
                        .into_iter()
                        .flat_map(|p| p.glyphs)
                        .map(|g| g.text)
                        .collect();
                    assert!(
                        text.split_whitespace()
                            .collect::<String>()
                            .contains("Notcompleted")
                    );
                }
            }
        }
        let events = e.audit_records(c.id).await;
        let downloads: Vec<_> = events.iter().filter(|r| r.action == "downloaded").collect();
        assert_eq!(downloads.len(), if sealed { 6 } else { 0 });
        assert!(downloads.iter().all(
            |r| matches!(r.actor,signxline_core::audit::Actor::User{id,..} if id==e.sender_a.id)
        ));
    }
}

async fn download_during_completion() {
    use axum::http::Method;
    let c = Case::new(2).await;
    let e = c.e.clone();
    let id = c.id;
    let token = e.token_a(&e.sender_a).await;
    let path = account_path(e.a.id, &format!("/envelopes/{id}/documents"));
    let preview = format!("{path}/combined");
    c.hook(async move {
        let before = e.audit_records(id).await;
        let (status, _, bytes) = e
            .send(REST_HOST, Method::GET, &preview, Some(&token), None)
            .await;
        assert_eq!(status, 200);
        assert_eq!(Document::open(bytes).unwrap().pages().len(), 2);
        assert_eq!(before, e.audit_records(id).await);
    });
    c.run().await.unwrap();
    c.done().await;
    let e = &c.e;
    let token = e.token_a(&e.sender_a).await;
    let files = c.files().await;
    let (_, _, bytes) = e
        .send(
            REST_HOST,
            Method::GET,
            &format!("{path}/combined"),
            Some(&token),
            None,
        )
        .await;
    let combined = files
        .iter()
        .find(|f| f.kind == SealedKind::Combined)
        .unwrap();
    assert!(bytes == c.bytes(combined).await);
    let (_, _, archive) = e
        .send(
            REST_HOST,
            Method::GET,
            &format!("{path}/archive"),
            Some(&token),
            None,
        )
        .await;
    let mut rest = &archive[..];
    for (name, id) in [("doc1.pdf", 1), ("doc2.pdf", 2), ("certificate.pdf", 0)] {
        assert!(rest.starts_with(b"PK\x03\x04"));
        let len = u32::from_le_bytes(rest[18..22].try_into().unwrap()) as usize;
        let start = 30 + name.len();
        assert_eq!(&rest[30..start], name.as_bytes());
        let file = files
            .iter()
            .find(|f| {
                f.document == id && matches!(f.kind, SealedKind::Document | SealedKind::Certificate)
            })
            .unwrap();
        assert!(rest[start..start + len] == c.bytes(file).await);
        rest = &rest[start + len..];
    }
    assert!(rest.starts_with(b"PK\x01\x02"));
    assert_eq!(&archive[archive.len() - 22..][..4], b"PK\x05\x06");
}

async fn working_bytes() {
    let c = Case::new(1).await;
    let e = &c.e;
    let prep = e
        .store
        .begin()
        .await
        .unwrap()
        .document_preps(
            e.a.id,
            &e.admin_viewer(),
            c.id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap()
        .remove(0);
    let meta = e
        .read_blob_meta(prep.working_blob_id.unwrap())
        .await
        .unwrap();
    let working = e.api.blobs.get(&e.a, &meta).await.unwrap();
    let original = pdf::letter_hello();
    assert_ne!(working, original);
    assert_eq!(
        working,
        Document::open(original).unwrap().flatten().unwrap().bytes
    );
    c.w.sources.lock().unwrap().clear();
    let token = e.token_a(&e.sender_a).await;
    let path = account_path(
        e.a.id,
        &format!("/envelopes/{}/documents/1/pages/1/page_image", c.id),
    );
    let (status, _, _) = e
        .send_bytes(
            REST_HOST,
            axum::http::Method::GET,
            &path,
            Some(&token),
            None,
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(
        c.w.sources.lock().unwrap().as_slice(),
        std::slice::from_ref(&working)
    );
    c.w.sources.lock().unwrap().clear();
    c.run().await.unwrap();
    c.done().await;
    let sources = c.w.sources.lock().unwrap();
    assert!(!sources.is_empty());
    assert!(sources.iter().all(|s| s == &working));
}

async fn built_corpus_completes() {
    use corpus_support::built::{built_files, mutated_files};
    corpus_completes(built_files().into_iter().chain(mutated_files())).await;
}
async fn fetched_corpus_completes() {
    let lines = corpus_support::read_manifest().unwrap();
    corpus_completes(
        lines
            .into_iter()
            .filter(corpus_support::Line::is_fetched)
            .map(|line| {
                let bytes = corpus_support::load_fetched(&line).unwrap();
                (line.path, bytes)
            }),
    )
    .await;
}
async fn corpus_completes(files: impl Iterator<Item = (String, Vec<u8>)>) {
    let e = Arc::new(env_pdf().await);
    let token = e.token_a(&e.sender_a).await;
    let keys = Arc::new(Keys::new(
        e.store.clone(),
        e.ring.clone(),
        e.clock.clone(),
        None,
        None,
    ));
    let mut accepted = 0;
    for (path, bytes) in files {
        let definition = json!({"status":"sent","documents":[inline_doc(1,&bytes)],"recipients":{"signers":[person(1,1)]}});
        let (status, _, body) = e
            .call(
                "Envelopes_PostEnvelopes",
                axum::http::Method::POST,
                &account_path(e.a.id, "/envelopes"),
                Some(&token),
                Some(&definition),
            )
            .await;
        e.renderer.clear();
        if status.is_client_error() {
            continue;
        }
        assert_eq!(status, 201, "{path}: {body}");
        let id = body["envelopeId"].as_str().unwrap().parse().unwrap();
        let c = Case {
            e: e.clone(),
            id,
            w: Arc::new(Worker::default()),
            keys: keys.clone(),
            fonts: Fonts::load(None).unwrap(),
        };
        c.finish().await;
        c.run()
            .await
            .unwrap_or_else(|err| panic!("{path}: {err:#}"));
        c.done().await;
        accepted += 1;
    }
    assert!(accepted > 0);
}

/// Plan 2.4 (spec §13.4 item 6): an envelope made from an HTML source
/// completes like any other, and each field's value is drawn inside the
/// spot the layout gave it on the finished PDF.
async fn html_values_land_on_their_spots() {
    let e = Arc::new(env_pdf().await);
    let token = e.token_a(&e.sender_a).await;
    let source = "<h1>Terms</h1><p>City: <input data-ds-type=\"text\" name=\"city\" \
        value=\"Springfield\" readonly></p><p>Zip: <input data-ds-type=\"text\" \
        name=\"zip\" value=\"90210\" readonly></p>";
    let definition = json!({"status":"sent","emailSubject":"Terms","documents":[{
        "documentId":"1","name":"Terms","htmlDefinition":{"source":source}}],
        "recipients":{"signers":[person(1,1)]}});
    let id = e.create_envelope(&token, &definition).await;
    let mut tx = e.store.begin().await.unwrap();
    let stored = tx
        .document_reflow(
            e.a.id,
            &e.admin_viewer(),
            id,
            1,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap()
        .expect("the resolved document");
    tx.rollback().await.unwrap();
    let stored: serde_json::Value = serde_json::from_slice(&stored.document).unwrap();
    // The laid-out PDF leaves the spots empty: completion draws the values.
    let doc = e.read_documents(id).await.remove(0);
    let laid: String = Document::open(e.read_content(&doc).await)
        .unwrap()
        .text()
        .unwrap()
        .into_iter()
        .flat_map(|p| p.glyphs)
        .map(|g| g.text)
        .collect();
    assert!(laid.contains("City"), "{laid}");
    assert!(
        !laid.contains("Springfield") && !laid.contains("90210"),
        "{laid}"
    );
    let c = Case {
        e: e.clone(),
        id,
        w: Arc::new(Worker::default()),
        keys: Arc::new(Keys::new(
            e.store.clone(),
            e.ring.clone(),
            e.clock.clone(),
            None,
            None,
        )),
        fonts: Fonts::load(None).unwrap(),
    };
    c.finish().await;
    c.run().await.unwrap();
    c.done().await;
    let file = c
        .files()
        .await
        .into_iter()
        .find(|f| f.kind != SealedKind::Certificate)
        .unwrap();
    let pages = Document::open(c.bytes(&file).await)
        .unwrap()
        .text()
        .unwrap();
    let spots = stored["spots"].as_array().unwrap();
    assert_eq!(spots.len(), 2, "{stored}");
    for (label, value) in [("city", "Springfield"), ("zip", "90210")] {
        let spot = spots.iter().find(|s| s["tabLabel"] == label).unwrap();
        let n = |k: &str| spot[k].as_f64().unwrap();
        let (x, y, w, h) = (n("x"), n("y"), n("width"), n("height"));
        let page = &pages[spot["page"].as_u64().unwrap() as usize - 1];
        let inside: String = page
            .glyphs
            .iter()
            .filter(|g| {
                let b = &g.bounds;
                b.x >= x - 1.0
                    && b.x + b.width <= x + w + 1.0
                    && b.y >= y - 1.0
                    && b.y + b.height <= y + h + 1.0
            })
            .map(|g| g.text.as_str())
            .collect();
        assert_eq!(inside, value, "{label} at {spot}");
    }
}

/// #116 (spec §8): a drop-down and a radio group of an HTML source end in
/// the finished PDF like those placed on pages: the chosen item's text
/// inside the list's spot, and the dot only in the chosen radio. The
/// reflowed view and the pages send the same field and option (the signing
/// crate's `reflow::radios_are_one_field_of_their_group`), so the values
/// here stand for either.
async fn html_choices_land_on_their_spots() {
    let e = Arc::new(env_pdf().await);
    let token = e.token_a(&e.sender_a).await;
    let radio = |value: &str, more: &str| {
        format!(
            "<p><input type=\"radio\" data-ds-type=\"radioGroup\" name=\"pay\" \
             value=\"{value}\" {more}> by {value}</p>"
        )
    };
    let source = format!(
        "<h1>Order</h1><p>Colour: <select data-ds-type=\"list\" name=\"colour\">\
         <option value=\"r\">Red</option><option value=\"g\" selected>Green</option>\
         </select></p>{}{}",
        radio("Card", ""),
        radio("Bank", "checked"),
    );
    let definition = json!({"status":"sent","emailSubject":"Order","documents":[{
        "documentId":"1","name":"Order","htmlDefinition":{"source":source}}],
        "recipients":{"signers":[person(1,1)]}});
    let id = e.create_envelope(&token, &definition).await;
    let mut tx = e.store.begin().await.unwrap();
    let stored = tx
        .document_reflow(
            e.a.id,
            &e.admin_viewer(),
            id,
            1,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap()
        .expect("the resolved document");
    tx.rollback().await.unwrap();
    let stored: serde_json::Value = serde_json::from_slice(&stored.document).unwrap();
    let c = Case {
        e: e.clone(),
        id,
        w: Arc::new(Worker::default()),
        keys: Arc::new(Keys::new(
            e.store.clone(),
            e.ring.clone(),
            e.clock.clone(),
            None,
            None,
        )),
        fonts: Fonts::load(None).unwrap(),
    };
    c.finish().await;
    c.run().await.unwrap();
    c.done().await;
    let file = c
        .files()
        .await
        .into_iter()
        .find(|f| f.kind != SealedKind::Certificate)
        .unwrap();
    let done = Document::open(c.bytes(&file).await).unwrap();
    let pages = done.text().unwrap();
    let spots = stored["spots"].as_array().unwrap();
    assert_eq!(spots.len(), 3, "{stored}");
    let n = |spot: &serde_json::Value, k: &str| spot[k].as_f64().unwrap();
    let list = spots.iter().find(|s| s["tabLabel"] == "colour").unwrap();
    let (x, y, w, h) = (
        n(list, "x"),
        n(list, "y"),
        n(list, "width"),
        n(list, "height"),
    );
    let inside: String = pages[list["page"].as_u64().unwrap() as usize - 1]
        .glyphs
        .iter()
        .filter(|g| {
            let b = &g.bounds;
            b.x >= x - 1.0
                && b.x + b.width <= x + w + 1.0
                && b.y >= y - 1.0
                && b.y + b.height <= y + h + 1.0
        })
        .map(|g| g.text.as_str())
        .collect();
    assert_eq!(inside, "Green", "{list}");
    // The radios in the order of the source: Card, then Bank. The middle of
    // each is dark only where the dot is drawn.
    let radios: Vec<&serde_json::Value> = spots.iter().filter(|s| s["tabLabel"] == "pay").collect();
    assert_eq!(radios.len(), 2, "{stored}");
    const SCALE: f64 = 4.0;
    let dark: Vec<bool> = radios
        .iter()
        .map(|r| {
            let page = r["page"].as_u64().unwrap() as u32;
            let image = done
                .render(page, signxline_pdf::RenderSize::Scale(SCALE))
                .unwrap();
            let px = ((n(r, "x") + n(r, "width") / 2.0) * SCALE) as usize;
            let py = ((n(r, "y") + n(r, "height") / 2.0) * SCALE) as usize;
            let at = (py * image.width as usize + px) * 4;
            image.rgba[at] < 128
        })
        .collect();
    assert_eq!(dark, [false, true], "{stored}");
}
