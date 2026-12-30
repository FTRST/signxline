//! Document downloads. Limit file preparation independently of client read speed.
use crate::{
    complete,
    envelopes::{client_ip, path_envelope_id, path_param, store_error},
    error::ApiError,
    guard::Caller,
    intake,
    model::DocumentQuery,
    state::ApiState,
    write::{Fresh, Target, append_audit, audit_effect},
};
use axum::{
    body::Bytes,
    extract::{
        Query, RawPathParams, Request, State,
        rejection::{QueryRejection, RawPathParamsRejection},
    },
    http::header,
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use signxline_core::{
    AccountId, EnvelopeId,
    envelope::{EnvelopeStatus, caller_id},
};
use signxline_store::{
    DocumentRow, DownloadKind, DownloadSession, DownloadTarget, EnvelopeKind, SealedKind as Kind,
    Tx,
};
use std::{collections::HashSet, sync::Arc};
use tokio::sync::{Semaphore, SemaphorePermit};

static DOWNLOADS: Downloads = Downloads::new(8, 3);
static REVIEWS: Downloads = Downloads::new(8, 1);
// Eight jobs bound scratch memory (whole files, ZIP and base64 copies).
// Finished bodies count against the server's open connections and file size
// limits, not this budget. Slow readers never retain a preparation slot.
struct Downloads {
    process: Semaphore,
    /// How many of them one account can have.
    share: usize,
    accounts: std::sync::Mutex<std::collections::BTreeMap<AccountId, std::sync::Weak<Semaphore>>>,
}
type Permit<'a> = (SemaphorePermit<'a>, tokio::sync::OwnedSemaphorePermit);
impl Downloads {
    const fn new(process: usize, share: usize) -> Self {
        Self {
            process: Semaphore::const_new(process),
            share,
            accounts: std::sync::Mutex::new(std::collections::BTreeMap::new()),
        }
    }
    async fn acquire(&self, account: AccountId) -> Result<Permit<'_>, ApiError> {
        let local = {
            let mut accounts = self.accounts.lock().map_err(|_| ApiError::Internal)?;
            accounts.retain(|_, s| s.strong_count() > 0);
            let entry = accounts.entry(account).or_default();
            entry.upgrade().unwrap_or_else(|| {
                let slots = Arc::new(Semaphore::new(self.share));
                *entry = Arc::downgrade(&slots);
                slots
            })
        };
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            // Queue locally first so one busy account cannot reserve global slots.
            let account = local.acquire_owned().await.map_err(|_| ApiError::Busy)?;
            let process = self.process.acquire().await.map_err(|_| ApiError::Busy)?;
            Ok((process, account))
        })
        .await
        .map_err(|_| ApiError::Busy)?
    }
}
fn response_bytes(bytes: Vec<u8>, _permit: Permit<'_>) -> Bytes {
    Bytes::from(bytes)
}

#[derive(Clone, Copy)]
enum Asked {
    Single(u32),
    Combined(bool),
    Certificate,
    Archive,
}
impl Asked {
    fn parse(raw: &str, q: &DocumentQuery) -> Result<Self, ApiError> {
        if q.encrypt
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("true"))
        {
            return Err(ApiError::NotImplementedInThisRelease { field: "encrypt" });
        }
        Ok(match raw.to_ascii_lowercase().as_str() {
            "combined" => Self::Combined(
                q.certificate
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("true")),
            ),
            "archive" => Self::Archive,
            "certificate" => Self::Certificate,
            "portfolio" => {
                return Err(ApiError::NotImplementedInThisRelease { field: "portfolio" });
            }
            _ => Self::Single(caller_id(raw).map_err(|_| ApiError::InvalidRequestParameter)?),
        })
    }
    fn kind(self) -> Option<Kind> {
        match self {
            Self::Single(_) => Some(Kind::Document),
            Self::Combined(false) => Some(Kind::Combined),
            Self::Combined(true) => Some(Kind::CombinedCertificate),
            Self::Certificate => Some(Kind::Certificate),
            Self::Archive => None,
        }
    }
}

pub async fn get_document(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    query: Result<Query<DocumentQuery>, QueryRejection>,
    req: Request,
) -> Result<Response, ApiError> {
    crate::fields::check_query(
        req.uri().query(),
        crate::routes::Operation::DocumentsGetDocument,
    )?;
    let id = path_envelope_id(&params)?;
    get_document_of(
        &state,
        &caller,
        (id, EnvelopeKind::Envelope),
        &params,
        query,
        req,
    )
    .await
}

/// `Documents_GetDocument` on the envelope or template `subject`. A template
/// isn't prepared (D-0218): only its documents one by one can be read, as
/// they were stored; `combined`, `archive` and `certificate` are refused by
/// name.
pub(crate) async fn get_document_of(
    state: &ApiState,
    caller: &Caller,
    (id, kind): (EnvelopeId, EnvelopeKind),
    params: &Result<RawPathParams, RawPathParamsRejection>,
    query: Result<Query<DocumentQuery>, QueryRejection>,
    req: Request,
) -> Result<Response, ApiError> {
    let writer = caller.writer();
    let t = Target::of(kind, state, &writer, id, client_ip(&req));
    let base64 = req
        .headers()
        .get("content-transfer-encoding")
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"base64"));
    serve(t, base64, None, || {
        let asked = Asked::parse(
            path_param(params, "documentId")?,
            query
                .as_ref()
                .map_err(|_| ApiError::InvalidRequestParameter)?,
        )?;
        if kind == EnvelopeKind::Template {
            let field = match asked {
                Asked::Single(_) => return Ok(asked),
                Asked::Combined(_) => "combined",
                Asked::Archive => "archive",
                Asked::Certificate => "certificate",
            };
            return Err(ApiError::NotImplementedInThisRelease { field });
        }
        Ok(asked)
    })
    .await
}

/// A download grant never inherits the viewer used to lock its envelope.
pub struct FileRights {
    pub individual: HashSet<u32>,
    pub combined: bool,
    pub own_copy: bool,
}

impl FileRights {
    pub fn allows(&self, file: &str) -> bool {
        match file {
            "combined" => self.combined,
            "own-copy" => self.own_copy,
            n => caller_id(n).is_ok_and(|id| self.individual.contains(&id)),
        }
    }
}

pub fn file_rights(fresh: &Fresh, target: &DownloadTarget) -> FileRights {
    use crate::visibility::Audience;
    let audience = match target {
        DownloadTarget::Recipient { guid, version }
        | DownloadTarget::Member { guid, version, .. }
            if fresh.recipients.iter().any(|r| {
                r.group.is_some() == target.member().is_some()
                    && r.recipient_id_guid == *guid
                    && r.auth_version == *version
                    && r.client_user_id.is_none()
            }) =>
        {
            Audience::Recipient(*guid, *version)
        }
        DownloadTarget::Sender { user, .. } if *user == fresh.envelope.sender_user_id => {
            Audience::Manager
        }
        _ => Audience::None,
    };
    let individual: HashSet<_> = fresh
        .visible_documents(audience)
        .iter()
        .map(|d| d.document_id)
        .collect();
    let combined = !individual.is_empty() && individual.len() == fresh.documents.len();
    FileRights {
        individual,
        combined,
        own_copy: combined && !matches!(target, DownloadTarget::Sender { .. }),
    }
}

/// Called after checking the link or session and locking its envelope.
pub async fn download_listing(
    tx: &mut dyn signxline_store::Tx,
    t: &Target<'_>,
    session: &DownloadSession,
) -> Result<(FileRights, Vec<DocumentRow>), ApiError> {
    let fresh = Fresh::read_held(tx, t).await?;
    let rights = file_rights(&fresh, &session.target);
    let docs = fresh
        .documents
        .into_iter()
        .filter(|d| rights.individual.contains(&d.document_id))
        .collect();
    Ok((rights, docs))
}

/// Serve only the file collection authorized by the download session.
pub async fn session_file(
    t: Target<'_>,
    session: &DownloadSession,
    file: &str,
) -> Result<Response, ApiError> {
    serve(t, false, Some((session, file)), || {
        match (session.kind, file) {
            (DownloadKind::OwnCopy, "own-copy") => Ok(Asked::Combined(false)),
            (DownloadKind::Sealed, "combined") => Ok(Asked::Combined(true)),
            (DownloadKind::Sealed, n) => Ok(Asked::Single(
                caller_id(n).map_err(|_| ApiError::InvalidRequestParameter)?,
            )),
            _ => Err(ApiError::InvalidRequestParameter),
        }
    })
    .await
}

/// Check under the envelope lock and keep the member until commit.
pub async fn current_recipient(
    tx: &mut dyn signxline_store::Tx,
    r: &signxline_store::RecipientRow,
    member: Option<signxline_store::MemberId>,
) -> Result<bool, signxline_store::StoreError> {
    match (r.group_id(), member) {
        (None, None) => Ok(true),
        (Some(group), Some(m)) => Ok(!tx.mail_members(group, Some(m)).await?.is_empty()),
        _ => Ok(false),
    }
}

async fn checked_download(
    tx: &mut dyn signxline_store::Tx,
    t: &Target<'_>,
    session: &DownloadSession,
    file: &str,
) -> Result<Fresh, ApiError> {
    let fresh = Fresh::read_held(tx, t).await?;
    let current = match &session.target {
        DownloadTarget::Recipient { guid, version }
        | DownloadTarget::Member { guid, version, .. } => {
            match fresh.recipients.iter().find(|r| {
                r.recipient_id_guid == *guid
                    && r.auth_version == *version
                    && r.client_user_id.is_none()
            }) {
                Some(r) => {
                    if !current_recipient(tx, r, session.target.member())
                        .await
                        .map_err(store_error)?
                    {
                        return Err(ApiError::ResourceNotFound);
                    }
                    if r.check.is_some()
                        && !tx
                            .download_proved(&session.hash)
                            .await
                            .map_err(store_error)?
                    {
                        return Err(ApiError::ResourceNotFound);
                    }
                    if session.kind == DownloadKind::Sealed && r.access_code_hash.is_some() {
                        let g = t.writer.signer().ok_or(ApiError::ResourceNotFound)?;
                        if g.session.as_bytes()[..] != session.hash[..16]
                            || g.at.guid != *guid
                            || !tx
                                .challenge_session(
                                    &g,
                                    std::time::Duration::from_secs(1200),
                                    t.state.oauth.clock.now(),
                                )
                                .await
                                .map_err(store_error)?
                                .is_some_and(|s| s.access_ok)
                        {
                            return Err(ApiError::ResourceNotFound);
                        }
                    }
                    true
                }
                None => false,
            }
        }
        DownloadTarget::Sender { user, address } => {
            fresh.envelope.sender_user_id == *user
                && tx
                    .get_user(*user)
                    .await
                    .map_err(store_error)?
                    .is_some_and(|u| u.email == *address)
        }
    };
    if !current
        || session.envelope != t.envelope_id
        || session.expires_at <= t.state.oauth.clock.now()
    {
        return Err(ApiError::EnvelopeDoesNotExist);
    }
    if tx
        .download_session(&session.hash)
        .await
        .map_err(store_error)?
        .as_ref()
        != Some(session)
        || !file_rights(&fresh, &session.target).allows(file)
    {
        return Err(ApiError::ResourceNotFound);
    }
    Ok(fresh)
}

async fn serve(
    mut t: Target<'_>,
    base64: bool,
    download: Option<(&DownloadSession, &str)>,
    ask: impl Fn() -> Result<Asked, ApiError>,
) -> Result<Response, ApiError> {
    let (state, a, v, id) = (t.state, t.account().id, &t.viewer(), t.envelope_id);
    let permit = DOWNLOADS.acquire(a).await?;
    let mut previous = None;
    loop {
        let mut tx = state.store.begin().await.map_err(store_error)?;
        if !tx
            .lock_envelope(a, v, id, t.kind)
            .await
            .map_err(store_error)?
        {
            return Err(t.missing());
        }
        match crate::timers::expire_if_due(&mut *tx, state, a, id).await? {
            crate::timers::Gate::Expired => {
                tx.commit().await.map_err(store_error)?;
                continue;
            }
            crate::timers::Gate::Blocked if download.is_some() => {
                return Err(ApiError::ResourceNotFound);
            }
            _ => {}
        }
        let fresh = if let Some((session, file)) = download {
            // A permit may have taken time. Recheck the grant against the
            // same locked snapshot that supplies the file.
            checked_download(&mut *tx, &t, session, file).await?
        } else {
            Fresh::read(&mut *tx, &t).await?
        };
        let asked = ask()?;
        let sealed_files = evidence(&mut *tx, &fresh).await?;
        let sealed = !sealed_files.is_empty();
        let own = download.is_some_and(|(s, _)| s.kind == DownloadKind::OwnCopy);
        if download.is_some()
            && !(sealed
                || own
                    && matches!(
                        fresh.envelope.status,
                        EnvelopeStatus::Sent | EnvelopeStatus::Delivered
                    ))
        {
            return Err(ApiError::EnvelopeDoesNotExist);
        }
        let Some(part) = prepare(tx, &t, fresh, asked, &sealed_files, own, &mut previous).await?
        else {
            continue;
        };
        let Part {
            files,
            archive,
            name,
            mime,
        } = part;
        // The signing pages offer both, so a person must tell them apart once
        // they are saved. The API's `combined` keeps its name.
        let name = match download {
            Some((_, "own-copy")) => "filename=\"my-copy.pdf\"".into(),
            Some((_, "combined")) => "filename=\"combined-with-certificate.pdf\"".into(),
            _ => name,
        };
        let bytes = tokio::task::spawn_blocking(move || -> Result<_, ApiError> {
            let mut bytes = if let Some(names) = archive {
                zip(names, files)?
            } else {
                files.into_iter().next().ok_or(ApiError::Internal)?
            };
            if base64 {
                bytes = STANDARD.encode(bytes).into_bytes()
            }
            Ok(response_bytes(bytes, permit))
        })
        .await
        .map_err(|_| ApiError::Internal)??;

        // Preparation can outlive a grant, even for a preview.
        let member_download = download.filter(|(session, _)| session.target.member().is_some());
        if sealed || t.writer.check.is_some() || member_download.is_some() {
            let mut tx = state.store.begin().await.map_err(store_error)?;
            let mut current = *v;
            let held = if let Some(check) = t.writer.check {
                let h = check
                    .hold_current(&mut *tx, a, *v, Some(&*state.oauth.clock))
                    .await?;
                if download.is_none() {
                    current.scope = h.scope;
                }
                Some(h)
            } else {
                None
            };
            if !tx
                .lock_envelope(a, &current, id, t.kind)
                .await
                .map_err(store_error)?
            {
                return Err(t.missing());
            }
            if let Some((session, file)) = member_download {
                checked_download(&mut *tx, &t, session, file).await?;
            }
            // A preview must leave the head being signed alone.
            if sealed {
                t.stamp();
                append_audit(
                    &mut *tx,
                    &t,
                    vec![(
                        audit_effect("downloaded", Default::default()),
                        EnvelopeStatus::Completed,
                    )],
                )
                .await?;
            }
            if held.as_ref().is_some_and(|h| {
                h.permission.is_some() && h.current_rights(state.oauth.clock.now()).is_none()
            }) {
                return Err(ApiError::UserLacksPermissions);
            }
            match held {
                Some(h) => tx.commit_for(h).await,
                None => tx.commit().await,
            }
            .map_err(store_error)?;
        }
        return Ok(attachment(name, mime, bytes));
    }
}

fn attachment(name: String, mime: &str, bytes: Bytes) -> Response {
    let disposition = format!("attachment; {name}");
    let headers = [
        (header::CONTENT_TYPE, mime),
        (header::CONTENT_DISPOSITION, &disposition),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        ),
    ];
    (headers, bytes).into_response()
}

struct Part {
    files: Vec<Vec<u8>>,
    archive: Option<Vec<String>>,
    name: String,
    mime: &'static str,
}

async fn prepare(
    mut snapshot: Box<dyn Tx + '_>,
    t: &Target<'_>,
    fresh: Fresh,
    asked: Asked,
    sealed_files: &[signxline_store::SealedFile],
    own: bool,
    previous: &mut Option<signxline_core::BlobId>,
) -> Result<Option<Part>, ApiError> {
    let state = t.state;
    let a = t.account().id;
    let tx = &mut *snapshot;
    let sealed = !sealed_files.is_empty();
    let docs = &fresh.documents;
    let single = if let Asked::Single(document_id) = asked {
        Some(
            docs.iter()
                .find(|d| d.document_id == document_id)
                .ok_or(ApiError::DocumentDoesNotExist { document_id })?,
        )
    } else {
        None
    };
    let mut mime = "application/pdf";
    let name = match asked {
        Asked::Single(n) => {
            let d = single.ok_or(ApiError::Internal)?;
            if !sealed {
                mime = intake::content_type(&d.file_extension);
            }
            format!(
                "filename=\"{}\"; documentid={n}",
                safe(&d.name, n, mime == "application/pdf")
            )
        }
        Asked::Archive => {
            mime = "application/zip";
            "filename=\"archive.zip\"".into()
        }
        Asked::Certificate => "filename=\"certificate.pdf\"".into(),
        Asked::Combined(_) => "filename=\"combined.pdf\"".into(),
    };
    let archive = matches!(asked, Asked::Archive).then(|| names(docs));
    let files = if sealed {
        let wanted = match asked {
            Asked::Archive => docs
                .iter()
                .map(|d| (Kind::Document, d.document_id))
                .chain([(Kind::Certificate, 0)])
                .collect(),
            Asked::Single(n) => vec![(Kind::Document, n)],
            Asked::Combined(false) if docs.len() == 1 => {
                vec![(Kind::Document, docs[0].document_id)]
            }
            _ => vec![(asked.kind().ok_or(ApiError::Internal)?, 0)],
        };
        let mut metas = vec![];
        for (kind, n) in wanted {
            let file = sealed_files
                .iter()
                .find(|f| f.kind == kind && f.document == n)
                .ok_or(ApiError::Internal)?;
            metas.push(
                tx.get_blob_meta(a, file.blob)
                    .await
                    .map_err(store_error)?
                    .filter(|m| m.sha256 == file.sha256 && m.size == file.size)
                    .ok_or(ApiError::Internal)?,
            );
        }
        snapshot.rollback().await.map_err(store_error)?;
        let mut out = vec![];
        for m in metas {
            out.push(
                state
                    .blobs
                    .get(t.account(), &m)
                    .await
                    .map_err(|e| ApiError::internal("sealed file", &e))?,
            );
        }
        out
    } else if let Some(d) = single {
        let meta = tx
            .get_blob_meta(a, d.blob_id)
            .await
            .map_err(store_error)?
            .ok_or(ApiError::Internal)?;
        snapshot.rollback().await.map_err(store_error)?;
        if *previous == Some(meta.id) {
            return Err(ApiError::Internal);
        }
        match state.blobs.get(t.account(), &meta).await {
            Ok(bytes) => vec![bytes],
            Err(_) if previous.is_none() => {
                *previous = Some(meta.id);
                return Ok(None);
            }
            Err(e) => return Err(ApiError::internal("blob get", &e)),
        }
    } else {
        if docs.is_empty()
            || docs
                .iter()
                .any(|d| !d.file_extension.eq_ignore_ascii_case("pdf"))
        {
            return Err(ApiError::EnvelopeIsIncomplete);
        }
        let input = complete::inputs(tx, t, fresh, false)
            .await
            .map_err(|e| ApiError::internal("download snapshot", &e))?;
        snapshot.rollback().await.map_err(store_error)?;
        crate::render::DOWNLOADING
            .scope((), complete::unsealed(t, input, asked.kind(), own))
            .await
            .map_err(|e| ApiError::internal("unsealed download", &e))?
    };

    Ok(Some(Part {
        files,
        archive,
        name,
        mime,
    }))
}

#[derive(Clone, Copy, PartialEq, serde::Deserialize)]
#[serde(try_from = "String")]
pub(crate) enum ConsoleFile {
    Document(u32),
    Combined,
    Certificate,
}

impl TryFrom<String> for ConsoleFile {
    type Error = &'static str;
    fn try_from(raw: String) -> Result<Self, Self::Error> {
        match raw.as_str() {
            "certificate" => Ok(Self::Certificate),
            "combined" => Ok(Self::Combined),
            _ => signxline_core::envelope::caller_id(&raw)
                .map(Self::Document)
                .map_err(|_| "Invalid document ID"),
        }
    }
}

#[doc(hidden)]
pub async fn slot(account: AccountId) -> Result<Permit<'static>, ApiError> {
    DOWNLOADS.acquire(account).await
}

#[doc(hidden)]
pub async fn review_slot(account: AccountId) -> Result<Permit<'static>, ApiError> {
    REVIEWS.acquire(account).await
}

// Intake validates the PDF header only for this extension. A doc or xls can contain HTML.
pub(crate) fn needs_pdf(d: &signxline_store::DocumentRow) -> bool {
    d.file_extension != intake::PDF
}
pub(crate) async fn console_copies(
    tx: &mut dyn Tx,
    t: &Target<'_>,
    fresh: &mut Fresh,
) -> Result<(), ApiError> {
    if !fresh.documents.iter().any(needs_pdf) {
        return Ok(());
    }
    let preps = tx
        .document_preps(t.account().id, &t.viewer(), t.envelope_id, t.kind)
        .await
        .map_err(store_error)?;
    let envelope = &fresh.envelope;
    for d in &mut fresh.documents {
        if needs_pdf(d)
            && let Some(prep) = preps.iter().find(|p| p.document_id == d.document_id)
            && let Some(blob) = prep.working_blob_id
            && crate::envelopes::read_prepared(tx, t.state, &t.viewer(), envelope, d, prep).await?
        {
            d.blob_id = blob;
            d.file_extension = intake::PDF.into();
        }
    }
    Ok(())
}
pub(crate) async fn console_file(
    mut tx: Box<dyn Tx + '_>,
    previous: &mut Option<signxline_core::BlobId>,
    t: &Target<'_>,
    fresh: Fresh,
    file: ConsoleFile,
) -> Result<Option<Response>, ApiError> {
    let mut fresh = fresh;
    let files = evidence(&mut *tx, &fresh).await?;
    if files.is_empty() {
        console_copies(&mut *tx, t, &mut fresh).await?;
        if fresh.documents.iter().any(|d| {
            needs_pdf(d)
                && match file {
                    ConsoleFile::Document(n) => n == d.document_id,
                    _ => true,
                }
        }) {
            return Err(ApiError::ResourceNotFound);
        }
    }
    let asked = match file {
        ConsoleFile::Combined => Asked::Combined(false),
        ConsoleFile::Certificate if !files.is_empty() => Asked::Certificate,
        ConsoleFile::Certificate => return Err(ApiError::ResourceNotFound),
        ConsoleFile::Document(n) => Asked::Single(n),
    };
    let Some(part) = prepare(tx, t, fresh, asked, &files, false, previous).await? else {
        return Ok(None);
    };
    let bytes = part.files.into_iter().next().ok_or(ApiError::Internal)?;
    intake::check_content(1, intake::PDF, &bytes).map_err(|_| ApiError::ResourceNotFound)?;
    Ok(Some(attachment(
        part.name,
        intake::PDF_CONTENT_TYPE,
        bytes.into(),
    )))
}

pub(crate) async fn record_download(
    tx: &mut dyn Tx,
    t: &Target<'_>,
    fresh: &Fresh,
) -> Result<(), ApiError> {
    if !evidence(tx, fresh).await?.is_empty() {
        append_audit(
            tx,
            t,
            vec![(
                audit_effect("downloaded", Default::default()),
                EnvelopeStatus::Completed,
            )],
        )
        .await?;
    }
    Ok(())
}

pub(crate) async fn evidence(
    tx: &mut dyn Tx,
    fresh: &Fresh,
) -> Result<Vec<signxline_store::SealedFile>, ApiError> {
    if fresh.envelope.status == EnvelopeStatus::Completed {
        tx.sealed_files(fresh.envelope.id)
            .await
            .map_err(store_error)
    } else {
        Ok(Vec::new())
    }
}

pub(crate) fn safe(name: &str, n: u32, pdf: bool) -> String {
    let mut s: String = name
        .chars()
        .take(180)
        .map(|c| {
            if c.is_ascii_alphanumeric() || " ._-()".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    while s.contains("..") {
        s = s.replace("..", "_")
    }
    s = s.trim_matches([' ', '.']).into();
    if s.is_empty() {
        s = format!("document-{n}")
    }
    let root = s
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    if matches!(root.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (["COM", "LPT"].iter().any(|p| root.starts_with(p))
            && root.len() == 4
            && root.as_bytes()[3].is_ascii_digit())
    {
        s.insert(0, '_')
    }
    if pdf && !s.to_ascii_lowercase().ends_with(".pdf") {
        s.push_str(".pdf")
    }
    s
}
fn names(docs: &[DocumentRow]) -> Vec<String> {
    unique(docs.iter().map(|d| safe(&d.name, d.document_id, true)))
}
fn unique(input: impl Iterator<Item = String>) -> Vec<String> {
    let mut used = HashSet::from(["certificate.pdf".to_owned()]);
    let mut names = vec![];
    for name in input {
        let mut next = name.clone();
        let mut n = 1;
        while !used.insert(next.to_ascii_lowercase()) {
            n += 1;
            next = format!("{} ({n}).pdf", &name[..name.len() - 4]);
        }
        names.push(next)
    }
    names.push("certificate.pdf".into());
    names
}

// ZIP with stored entries only. Sizes and offsets must fit classic ZIP.
fn zip(names: Vec<String>, files: Vec<Vec<u8>>) -> Result<Vec<u8>, ApiError> {
    fn size(n: usize) -> Result<u32, ApiError> {
        n.try_into().map_err(|_| ApiError::RequestTooLarge)
    }
    fn words(out: &mut Vec<u8>, values: &[u16]) {
        for v in values {
            out.extend(v.to_le_bytes())
        }
    }
    if names.len() != files.len() {
        return Err(ApiError::Internal);
    }
    let count = u16::try_from(names.len()).map_err(|_| ApiError::RequestTooLarge)?;
    let mut out = vec![];
    let mut directory = vec![];
    for (name, file) in names.into_iter().zip(files) {
        let offset = size(out.len())?;
        let len = size(file.len())?;
        out.extend(b"PK\x03\x04");
        let start = out.len();
        // Version 2.0, no flags, stored, midnight on 1980-01-01.
        words(&mut out, &[20, 0, 0, 0, 33]);
        out.extend(crc32(&file).to_le_bytes());
        out.extend(len.to_le_bytes());
        out.extend(len.to_le_bytes());
        words(&mut out, &[name.len() as u16, 0]);
        directory.extend(b"PK\x01\x02");
        words(&mut directory, &[20]);
        directory.extend(&out[start..]);
        words(&mut directory, &[0; 5]);
        directory.extend(offset.to_le_bytes());
        directory.extend(name.as_bytes());
        out.extend(name.as_bytes());
        out.extend(file);
    }
    let offset = size(out.len())?;
    let len = size(directory.len())?;
    out.extend(directory);
    out.extend(b"PK\x05\x06");
    words(&mut out, &[0, 0, count, count]);
    out.extend(len.to_le_bytes());
    out.extend(offset.to_le_bytes());
    words(&mut out, &[0]);
    Ok(out)
}

fn crc32(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut bit = 0;
            while bit < 8 {
                c = if c & 1 == 0 {
                    c >> 1
                } else {
                    (c >> 1) ^ 0xedb88320
                };
                bit += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    !bytes
        .iter()
        .fold(u32::MAX, |c, b| (c >> 8) ^ TABLE[((c as u8) ^ b) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn download_limits() {
        let pool = Downloads::new(8, 3);
        let a = AccountId::new();
        let mut held = vec![];
        for i in 0..8 {
            let account = if i < 3 { a } else { AccountId::new() };
            held.push(
                tokio::time::timeout(std::time::Duration::from_secs(11), pool.acquire(account))
                    .await
                    .unwrap()
                    .unwrap(),
            );
            if i == 2 {
                busy(&pool, a).await;
            }
        }
        busy(&pool, AccountId::new()).await;
        held.pop();
        assert!(pool.acquire(AccountId::new()).await.is_ok());
    }
    async fn busy(pool: &Downloads, a: AccountId) {
        let start = tokio::time::Instant::now();
        assert!(matches!(
            tokio::time::timeout(std::time::Duration::from_secs(11), pool.acquire(a)).await,
            Ok(Err(ApiError::Busy))
        ));
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(10));
    }
    #[tokio::test(start_paused = true)]
    async fn download_unread_bodies() {
        static POOL: Downloads = Downloads::new(8, 3);
        let mut bodies = vec![];
        for _ in 0..9 {
            let permit = tokio::time::timeout(
                std::time::Duration::from_secs(11),
                POOL.acquire(AccountId::new()),
            )
            .await
            .unwrap()
            .unwrap();
            bodies.push(response_bytes(vec![1], permit));
        }
        assert_eq!(bodies[0][0], 1);
    }
    #[test]
    fn download_names() {
        let names = unique(
            [
                "a/b.pdf",
                "a/b.pdf",
                "",
                "..\\x\n",
                "con.txt",
                "Lpt1.pdf",
                "certificate.pdf",
            ]
            .into_iter()
            .map(|s| safe(s, 3, true)),
        );
        assert_eq!(
            names,
            [
                "a_b.pdf",
                "a_b (2).pdf",
                "document-3.pdf",
                "__x_.pdf",
                "_con.txt.pdf",
                "_Lpt1.pdf",
                "certificate (2).pdf",
                "certificate.pdf"
            ]
        );
        assert_eq!(crc32(b"123456789"), 0xcbf43926);
    }
}
