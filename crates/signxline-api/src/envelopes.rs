//! `POST /envelopes`, `GET /envelopes/{envelopeId}` and
//! `PUT /envelopes/{envelopeId}` (spec §8.2, plan Tasks 7 and 8). The lists
//! are in [`crate::list`], the operations on an envelope's recipients,
//! documents and custom fields in [`crate::recipients`],
//! [`crate::documents`] and [`crate::custom_fields`].
//!
//! **Create.** The body is JSON, or `multipart/form-data` whose first part
//! (any content type) is the definition and whose other parts are documents
//! ([`crate::intake`]). In order: the refused and ignored fields are read on
//! the raw JSON ([`crate::fields`], D-0005); the definition is parsed and
//! checked (`status` `created` or `sent`, documents, recipients, custom
//! fields); a send is checked against the core state machine; the documents
//! are received within the limits; a send converts those that are not PDFs
//! and prepares them all within a budget ([`send_budget`]); the documents are
//! put as blobs, the new PDFs beside their originals; access codes are hashed
//! with argon2id in `spawn_blocking`; then one transaction writes the envelope, its blob metas, documents, recipients and custom fields and
//! the audit events of the core transitions (`create`, then `send`), and
//! commits. Decoding, hashing, blob writes and preparation never run while a
//! transaction is open.
//!
//! Every failure before `commit` is called deletes the blobs the request
//! put, converted PDFs included, and nothing is committed. From the call to
//! `commit` on nothing is deleted: the commit may have been applied. Nor is
//! anything when the request's future is dropped (the client went away),
//! which is why the conversion, the one step that takes long, comes before
//! the first blob. The sweep (Task 10) removes objects whose `blob` rows
//! never landed. A new envelope
//! has a new ID, so there is no compare-and-set to retry; a store error,
//! `Conflict` included, is a server fault (`500`).
//!
//! **Get.** The envelope, if the caller may see it (spec §7.3, D-0130): an
//! envelope that does not exist and one the caller may not see get the same
//! `ENVELOPE_DOES_NOT_EXIST`. `include` embeds recipients, documents and
//! custom fields.
//!
//! **Update.** `status=sent` sends a draft, `status=voided` voids,
//! `resend_envelope=true` re-activates the current recipients (an audit event
//! only, until there is mail), and `emailSubject` and `emailBlurb` change on a
//! draft that is not in the recycle bin. Every write goes through
//! `write.rs` (D-0137); a request that changes nothing writes nothing.
//! A send converts and prepares the documents between two transactions: the first reads
//! them at version `v`, the second commits only if the envelope still has
//! version `v`. If it does not, the documents may have changed, so the whole
//! send runs once more, and then answers `ENVELOPE_INVALID_STATUS`.
//!
//! A send, here and on create, is dated after the preparation, so that the
//! envelope's times and its audit events say when it was sent.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::connect_info::MockConnectInfo;
use axum::extract::rejection::{QueryRejection, RawPathParamsRejection};
use axum::extract::{ConnectInfo, FromRequest, Multipart, Query, RawPathParams, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use signxline_connect::Settings;
use signxline_convert::{ConvertError, ConvertInput, Converter};
use signxline_core::envelope::{
    Action, Effect, EnvelopeState, EnvelopeStatus, Folder, RecipientState, Transition,
    TransitionError, apply,
};
use signxline_core::{EnvelopeId, RecipientIdGuid, Secret};
use signxline_oauth::Clock;
use signxline_oauth::password::hash_password;
use signxline_store::{
    Account, AuditEventRow, BlobMeta, CustomFieldRow, DocumentRow, EnvelopeRow, RecipientRow,
    SourceDocument, StoreError, Tx,
};
use time::{OffsetDateTime, UtcOffset};
use tokio::time::{Instant, timeout_at};

use crate::config::ApiConfig;
use crate::connect;
use crate::custom_fields::NewCustomField;
use crate::error::ApiError;
use crate::guard::Caller;
use crate::intake::{self, DocumentSpec, PDF, PDF_CONTENT_TYPE, Received};
use crate::json::{content_type_is, json_body, parse_json};
use crate::model::{
    EnvelopeDefinition, EnvelopeResponse, EnvelopeSummary, EnvelopeUpdate, EnvelopeUpdateSummary,
    IncludeQuery, Includes, UpdateQuery, date_time, envelope_uri, opt_date_time,
};
use crate::prepare::PreparedInput;
use crate::recipients::NewRecipient;
use crate::state::ApiState;
use crate::write::{
    Change, DocumentWrite, Fresh, Retry, Target, WriteError, audit_effect, audit_rows,
    write_envelope,
};

/// The path parameter that names the envelope.
const ENVELOPE_ID_PARAM: &str = "envelopeId";

/// A new envelope's `purgeState`.
const UNPURGED: &str = "unpurged";

/// The audit action of a new envelope; a send adds the core's `send`.
const CREATE_ACTION: &str = "create";

/// The audit action of a changed subject or blurb.
const UPDATE_ACTION: &str = "update";

/// How often a send prepares the documents before it gives up.
const SEND_ATTEMPTS: u32 = 2;

// ------------------------------------------------------------------ create

/// `Envelopes_PostEnvelopes`: creates a draft, or creates and sends.
/// Answers `201` with `envelopeSummary`.
pub async fn create_envelope(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    req: Request,
) -> Result<(StatusCode, Json<EnvelopeSummary>), ApiError> {
    let client_ip = client_ip(&req);
    let (raw, mut parts) = read_definition(req).await?;
    let ignored = crate::fields::check_fields(&raw)?;
    state.ignored.note_all(caller.account.id, &ignored);
    let mut definition: EnvelopeDefinition = parse_json(&raw)?;
    drop(raw);
    let notification = match definition.event_notification.take() {
        Some(input) => input.into_settings(state.connect.allow_private_targets)?,
        None => None,
    };
    let checked = check_definition(definition, &*state.converter)?;
    let now = now_millis(&*state.oauth.clock);

    // The core first: a send that cannot happen writes no blob.
    let states = checked
        .recipients
        .iter()
        .map(|r| RecipientState::new(r.recipient_id, r.kind, Some(r.routing_order)))
        .collect();
    let draft = EnvelopeState::draft(!checked.documents.is_empty(), states);
    let sent = if checked.send {
        Some(apply(&draft, &Action::Send, now).map_err(transition_error)?)
    } else {
        None
    };

    let CheckedDefinition {
        send: _,
        email_subject,
        email_blurb,
        documents,
        recipients,
        custom_fields,
        transform_pdf_fields,
    } = checked;
    let received = intake::receive(&state.config, documents, parts.as_mut()).await?;
    drop(parts);
    let pdfs = if sent.is_some() {
        let inputs = received.iter().map(|doc| PreparedInput {
            document_id: doc.document_id,
            file_extension: doc.file_extension.clone(),
            bytes: doc.bytes.clone(),
        });
        prepare(&state, inputs.collect(), Instant::now()).await?
    } else {
        vec![None; received.len()]
    };
    let metas = intake::put_all(&state.blobs, &caller.account, &received).await?;

    let new = NewEnvelope {
        now,
        client_ip,
        email_subject,
        email_blurb,
        transform_pdf_fields,
        recipients,
        custom_fields,
        notification,
        draft,
        sent,
    };
    match finish(&state, &caller, new, &received, &metas, pdfs).await {
        Ok(summary) => Ok((StatusCode::CREATED, Json(summary))),
        Err(Failure::BeforeCommit(err)) => {
            intake::discard(&state.blobs, &metas).await;
            Err(err)
        }
        Err(Failure::AtCommit(err)) => Err(err),
    }
}

/// The client's IP address, from the server's `ConnectInfo` (or the test
/// layer's `MockConnectInfo`); none without either.
pub(crate) fn client_ip(req: &Request) -> Option<String> {
    let extensions = req.extensions();
    extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(peer)| peer.ip().to_string())
        .or_else(|| {
            extensions
                .get::<MockConnectInfo<SocketAddr>>()
                .map(|MockConnectInfo(peer)| peer.ip().to_string())
        })
}

/// The raw JSON definition, and for a multipart body the rest of its parts.
/// A multipart body without a first part is `INVALID_REQUEST_BODY`; a body
/// of another type is read as JSON (`415` without a JSON `Content-Type`).
async fn read_definition(req: Request) -> Result<(Bytes, Option<Multipart>), ApiError> {
    if !content_type_is(req.headers(), "multipart/form-data") {
        return Ok((json_body(req, &()).await?, None));
    }
    let mut parts = Multipart::from_request(req, &()).await.map_err(|_| {
        tracing::debug!("request body refused: not a valid multipart body");
        ApiError::InvalidRequestBody { path: None }
    })?;
    let first = parts
        .next_field()
        .await
        .map_err(intake::multipart_error)?
        .ok_or(ApiError::InvalidRequestBody { path: None })?;
    let raw = first.bytes().await.map_err(intake::multipart_error)?;
    Ok((raw, Some(parts)))
}

/// A definition that passed the checks.
struct CheckedDefinition {
    send: bool,
    email_subject: String,
    email_blurb: String,
    documents: Vec<DocumentSpec>,
    recipients: Vec<NewRecipient>,
    custom_fields: Vec<NewCustomField>,
    transform_pdf_fields: bool,
}

/// `status` (`created` when absent, or `sent`; anything else is
/// `INVALID_REQUEST_PARAMETER`), `allowReassign` (only `false`), the
/// documents, recipients and custom fields.
fn check_definition(
    d: EnvelopeDefinition,
    converter: &dyn Converter,
) -> Result<CheckedDefinition, ApiError> {
    let send = match d.status.as_deref() {
        None | Some("created") => false,
        Some("sent") => true,
        Some(_) => return Err(ApiError::InvalidRequestParameter),
    };
    if d.allow_reassign == Some(true) {
        return Err(ApiError::InvalidRequestParameter);
    }
    check_blurb(d.email_blurb.as_deref())?;
    let documents = intake::check_documents(d.documents.unwrap_or_default(), converter)?;
    let recipients = crate::recipients::check_new(d.recipients)?;
    let custom_fields = crate::custom_fields::check_new(d.custom_fields)?;
    let transform_pdf_fields = documents.iter().any(|doc| doc.transform_pdf_fields);
    Ok(CheckedDefinition {
        send,
        email_subject: d.email_subject.unwrap_or_default(),
        email_blurb: d.email_blurb.unwrap_or_default(),
        documents,
        recipients,
        custom_fields,
        transform_pdf_fields,
    })
}

/// The most characters of an `emailBlurb`, as the public reference has it.
const MAX_BLURB: usize = 10_000;

/// A longer blurb is `INVALID_REQUEST_PARAMETER`.
fn check_blurb(blurb: Option<&str>) -> Result<(), ApiError> {
    if blurb.is_some_and(|b| b.chars().nth(MAX_BLURB).is_some()) {
        return Err(ApiError::InvalidRequestParameter);
    }
    Ok(())
}

/// The time now: the OAuth state's clock, in UTC, in whole
/// milliseconds (what both drivers store).
pub(crate) fn now_millis(clock: &dyn Clock) -> OffsetDateTime {
    let now = clock.now().to_offset(UtcOffset::UTC);
    now.replace_nanosecond(u32::from(now.millisecond()) * 1_000_000)
        .unwrap_or(now)
}

/// A refusal of the core state machine as its error code (spec §8.2).
pub(crate) fn transition_error(e: TransitionError) -> ApiError {
    match e {
        TransitionError::InvalidStatus => ApiError::EnvelopeInvalidStatus,
        TransitionError::CannotVoidInvalidState => ApiError::EnvelopeCannotVoidInvalidState,
        TransitionError::VoidedReasonRequired => ApiError::VoidedReasonRequired,
        TransitionError::Incomplete => ApiError::EnvelopeIsIncomplete,
        TransitionError::DuplicateRecipientId => ApiError::EnvelopeHasDuplicateRecipients,
        TransitionError::DraftOnly => ApiError::DocumentUploadNotAllowed,
        TransitionError::Purged => ApiError::EnvelopeDoesNotExist,
        TransitionError::RecipientNotFound | TransitionError::BadMove => {
            ApiError::InvalidRequestParameter
        }
    }
}

/// A store error: a server fault. Store errors carry no request value.
pub(crate) fn store_error(e: StoreError) -> ApiError {
    ApiError::internal("store", &e)
}

/// Why a create failed, and so whether its blobs are deleted.
enum Failure {
    /// Before `commit` was called: nothing is committed, the blobs go.
    BeforeCommit(ApiError),
    /// `commit` was called and failed: it may have been applied, so the
    /// blobs stay.
    AtCommit(ApiError),
}

impl From<ApiError> for Failure {
    fn from(e: ApiError) -> Self {
        Failure::BeforeCommit(e)
    }
}

/// What the transaction of a create writes, besides the documents.
struct NewEnvelope {
    /// When it is created: the time of the request, and for a send the time
    /// after the preparation.
    now: OffsetDateTime,
    client_ip: Option<String>,
    email_subject: String,
    email_blurb: String,
    transform_pdf_fields: bool,
    recipients: Vec<NewRecipient>,
    custom_fields: Vec<NewCustomField>,
    /// The envelope's `eventNotification`.
    notification: Option<Settings>,
    draft: EnvelopeState,
    sent: Option<Transition>,
}

/// The rest of a create, after the blobs of the documents are put: hashing,
/// the blobs of the PDFs converted, and the one transaction.
async fn finish(
    state: &ApiState,
    caller: &Caller,
    mut new: NewEnvelope,
    received: &[Received],
    metas: &[BlobMeta],
    pdfs: Vec<Option<Bytes>>,
) -> Result<EnvelopeSummary, Failure> {
    let mut hashes = Vec::with_capacity(new.recipients.len());
    for recipient in &mut new.recipients {
        hashes.push(match recipient.access_code.take() {
            Some(code) => Some(hash_access_code(code).await?),
            None => None,
        });
    }
    let pdfs = put_pdfs(state, &caller.account, pdfs).await?;
    if new.sent.is_some() {
        // Preparation may have taken long: the envelope is created and sent
        // now, so the transition is made again with this time.
        new.now = now_millis(&*state.oauth.clock);
    }
    let written = write_new(state, caller, new, received, metas, &pdfs, hashes).await;
    if let Err(Failure::BeforeCommit(_)) = &written {
        discard_pdfs(state, pdfs).await;
    }
    written
}

/// The transaction of a create. `pdfs` has the blob of each document that
/// was converted.
async fn write_new(
    state: &ApiState,
    caller: &Caller,
    mut new: NewEnvelope,
    received: &[Received],
    metas: &[BlobMeta],
    pdfs: &[Option<BlobMeta>],
    hashes: Vec<Option<Secret>>,
) -> Result<EnvelopeSummary, Failure> {
    if new.sent.is_some() {
        new.sent = Some(apply(&new.draft, &Action::Send, new.now).map_err(transition_error)?);
    }
    let envelope_id = EnvelopeId::new();
    let rows = Rows::build(caller, envelope_id, &new, received, metas, pdfs, hashes)?;
    let summary = EnvelopeSummary {
        envelope_id: envelope_id.to_string(),
        status: rows.envelope.status.as_str().to_owned(),
        status_date_time: date_time(rows.envelope.last_status_at)?,
        uri: envelope_uri(envelope_id),
    };
    let target = Target {
        state,
        caller,
        envelope_id,
        now: new.now,
        client_ip: new.client_ip.take(),
    };
    let audit = audit_events(&target, &new, received)?;

    let mut tx = state.store.begin().await.map_err(store_error)?;
    let blobs: Vec<&BlobMeta> = metas.iter().chain(pdfs.iter().flatten()).collect();
    write_rows(&mut *tx, caller, &rows, &blobs, &audit).await?;
    if let Some(settings) = &new.notification {
        connect::store_notification(&mut *tx, &target, settings).await?;
    }
    let events: Vec<_> = new
        .sent
        .iter()
        .flat_map(|sent| &sent.effects)
        .filter_map(|effect| match effect {
            Effect::Connect {
                event,
                recipient_id,
            } => Some((*event, *recipient_id)),
            _ => None,
        })
        .collect();
    connect::enqueue(&mut *tx, &target, rows.envelope.sender_user_id, &events).await?;
    tx.commit()
        .await
        .map_err(|e| Failure::AtCommit(ApiError::internal("store commit", &e)))?;
    Ok(summary)
}

/// The argon2id hash of an access code, made on the blocking pool (D-0134).
pub(crate) async fn hash_access_code(code: Secret) -> Result<Secret, ApiError> {
    tokio::task::spawn_blocking(move || hash_password(&code))
        .await
        .map_err(|e| ApiError::internal("access code hash task", &e))?
        .map_err(|e| ApiError::internal("access code hash", &e))
}

/// The most seconds a send may take, however many documents it converts.
const MAX_SEND_BUDGET: u64 = 120;

/// What each document to convert adds to the budget, in seconds.
const CONVERT_BUDGET: u64 = 20;

/// How long a send may convert and prepare: `api.send_budget_secs`, more for
/// each document to convert, up to [`MAX_SEND_BUDGET`] (design §6.2).
fn send_budget(config: &ApiConfig, to_convert: usize) -> Duration {
    let more = CONVERT_BUDGET.saturating_mul(to_convert as u64);
    Duration::from_secs(
        config
            .send_budget_secs
            .saturating_add(more)
            .min(MAX_SEND_BUDGET),
    )
}

/// Converts the documents that are not PDFs, one after the other, then runs
/// the preparer on all, both within [`send_budget`] of `start`. Gives the new PDF of
/// each document, `None` for one that was a PDF.
///
/// A document the converter doesn't accept (its sidecar is gone since the
/// draft was made) is `UNSUPPORTED_FILE_TYPE`, before any is converted. One
/// that fails or runs out of time is `UNABLE_TO_LOAD_DOCUMENT` with its ID;
/// when the preparer runs out of time it is the first document's (D-0006).
///
/// The PDFs of an envelope keep to `api.envelope_max_bytes` together, the
/// converted ones included: a few bytes of HTML can make a PDF of many
/// megabytes. The document that goes over fails like one that can't be
/// converted.
async fn prepare(
    state: &ApiState,
    mut inputs: Vec<PreparedInput>,
    start: Instant,
) -> Result<Vec<Option<Bytes>>, ApiError> {
    let is_pdf = |doc: &PreparedInput| doc.file_extension == PDF;
    for doc in &inputs {
        intake::check_extension(&*state.converter, &doc.file_extension)?;
    }
    let to_convert = inputs.iter().filter(|doc| !is_pdf(doc)).count();
    let deadline = start + send_budget(&state.config, to_convert);

    let given = inputs.iter().filter(|doc| is_pdf(doc));
    let given = given.map(|doc| doc.bytes.len() as u64).sum();
    let mut left = state.config.envelope_max_bytes.saturating_sub(given);
    let mut pdfs = Vec::with_capacity(inputs.len());
    for doc in &mut inputs {
        if is_pdf(doc) {
            pdfs.push(None);
            continue;
        }
        let document_id = doc.document_id;
        let input = ConvertInput {
            file_extension: std::mem::replace(&mut doc.file_extension, PDF.to_owned()),
            bytes: std::mem::take(&mut doc.bytes),
        };
        let converted = timeout_at(deadline, state.converter.convert(&input, left))
            .await
            .unwrap_or(Err(ConvertError::TimedOut))
            .and_then(|pdf| match left.checked_sub(pdf.len() as u64) {
                Some(rest) => Ok((pdf, rest)),
                None => Err(ConvertError::TooLarge),
            });
        match converted {
            Ok((pdf, rest)) => {
                left = rest;
                doc.bytes = pdf.clone();
                pdfs.push(Some(pdf));
            }
            Err(e) => {
                let file_extension = input.file_extension;
                tracing::warn!(document_id, file_extension, error = %e, "a document was not converted");
                return Err(ApiError::UnableToLoadDocument { document_id });
            }
        }
    }
    match timeout_at(deadline, state.preparer.prepare(&inputs)).await {
        Ok(Ok(_prepared)) => Ok(pdfs),
        Ok(Err((err, _document_id))) => Err(err),
        Err(_elapsed) => {
            let document_id = inputs.first().map_or(0, |doc| doc.document_id);
            Err(ApiError::UnableToLoadDocument { document_id })
        }
    }
}

/// Puts the blobs of the PDFs [`prepare`] made, each beside its document's
/// place. If one fails, those before it are deleted.
async fn put_pdfs(
    state: &ApiState,
    account: &Account,
    pdfs: Vec<Option<Bytes>>,
) -> Result<Vec<Option<BlobMeta>>, ApiError> {
    let mut metas = Vec::with_capacity(pdfs.len());
    for pdf in pdfs {
        let Some(pdf) = pdf else {
            metas.push(None);
            continue;
        };
        match state.blobs.put(account, PDF_CONTENT_TYPE, &pdf).await {
            Ok(meta) => metas.push(Some(meta)),
            Err(e) => {
                let err = ApiError::internal("blob put", &e);
                discard_pdfs(state, metas).await;
                return Err(err);
            }
        }
    }
    Ok(metas)
}

async fn discard_pdfs(state: &ApiState, metas: Vec<Option<BlobMeta>>) {
    let metas: Vec<BlobMeta> = metas.into_iter().flatten().collect();
    intake::discard(&state.blobs, &metas).await;
}

/// The row of a document that was converted to `pdf`: about the PDF, with
/// what it was before as its source. The name stays.
fn converted_row(row: DocumentRow, pdf: &BlobMeta) -> DocumentRow {
    DocumentRow {
        file_extension: PDF.to_owned(),
        blob_id: pdf.id,
        size: pdf.size,
        sha256: pdf.sha256,
        source: Some(SourceDocument {
            blob_id: row.blob_id,
            file_extension: row.file_extension,
        }),
        ..row
    }
}

/// The rows of a new envelope.
struct Rows {
    envelope: EnvelopeRow,
    documents: Vec<DocumentRow>,
    recipients: Vec<RecipientRow>,
    custom_fields: Vec<CustomFieldRow>,
}

impl Rows {
    fn build(
        caller: &Caller,
        envelope_id: EnvelopeId,
        new: &NewEnvelope,
        received: &[Received],
        metas: &[BlobMeta],
        pdfs: &[Option<BlobMeta>],
        hashes: Vec<Option<Secret>>,
    ) -> Result<Rows, ApiError> {
        let fin = new.sent.as_ref().map_or(&new.draft, |t| &t.state);
        let now = new.now;
        let envelope = EnvelopeRow {
            id: envelope_id,
            account_id: caller.account.id,
            sender_user_id: caller.viewer.user,
            status: fin.status,
            version: 1,
            folder: fin.folder,
            deleted_at: fin.deleted_at,
            created_at: now,
            sent_at: fin.status_times.sent,
            delivered_at: fin.status_times.delivered,
            completed_at: fin.status_times.completed,
            declined_at: fin.status_times.declined,
            voided_at: fin.status_times.voided,
            last_status_at: now,
            email_subject: new.email_subject.clone(),
            email_blurb: new.email_blurb.clone(),
            current_routing_order: fin.current_routing_order,
            voided_reason: fin.voided_reason.clone(),
            purge_state: UNPURGED.to_owned(),
            transform_pdf_fields: new.transform_pdf_fields,
        };
        if received.len() != metas.len()
            || received.len() != pdfs.len()
            || new.recipients.len() != hashes.len()
        {
            return Err(ApiError::internal("create", &"rows and their parts differ"));
        }
        let documents = received
            .iter()
            .zip(metas)
            .zip(pdfs)
            .map(|((doc, meta), pdf)| {
                let row = DocumentRow {
                    envelope_id,
                    document_id: doc.document_id,
                    order: doc.order,
                    name: doc.name.clone(),
                    file_extension: doc.file_extension.clone(),
                    blob_id: meta.id,
                    size: meta.size,
                    sha256: meta.sha256,
                    source: None,
                };
                match pdf {
                    Some(pdf) => converted_row(row, pdf),
                    None => row,
                }
            })
            .collect();
        let mut recipients = Vec::with_capacity(new.recipients.len());
        for (r, access_code_hash) in new.recipients.iter().zip(hashes) {
            let routed = fin
                .recipients
                .iter()
                .find(|s| s.recipient_id == r.recipient_id)
                .ok_or_else(|| ApiError::internal("create", &"a recipient has no state"))?;
            recipients.push(RecipientRow {
                envelope_id,
                recipient_id: r.recipient_id,
                recipient_id_guid: RecipientIdGuid::new(),
                kind: r.kind,
                routing_order: routed.routing_order,
                name: r.name.clone(),
                email: r.email.clone(),
                client_user_id: r.client_user_id.clone(),
                access_code_hash,
                note: r.note.clone(),
                email_subject: r.email_subject.clone(),
                email_body: r.email_body.clone(),
                status: routed.status,
                sent_at: routed.status_times.sent,
                delivered_at: routed.status_times.delivered,
                completed_at: routed.status_times.completed,
                declined_at: routed.status_times.declined,
            });
        }
        let custom_fields = new
            .custom_fields
            .iter()
            .map(|f| CustomFieldRow {
                envelope_id,
                field_id: f.field_id,
                kind: f.kind.to_owned(),
                name: f.name.clone(),
                value: f.value.clone(),
                show: f.show,
                required: f.required,
                list_items: f.list_items.clone(),
            })
            .collect();
        Ok(Rows {
            envelope,
            documents,
            recipients,
            custom_fields,
        })
    }
}

/// The audit chain of a new envelope: `create` (with the document and
/// recipient IDs, never names or emails), then each audit effect of the
/// send, with the status after it.
fn audit_events(
    target: &Target<'_>,
    new: &NewEnvelope,
    received: &[Received],
) -> Result<Vec<AuditEventRow>, ApiError> {
    let ids = |list: Vec<String>| list.join(",");
    let mut create = BTreeMap::new();
    create.insert(
        "document_ids".to_owned(),
        ids(received.iter().map(|d| d.document_id.to_string()).collect()),
    );
    create.insert(
        "recipient_ids".to_owned(),
        ids(new
            .recipients
            .iter()
            .map(|r| r.recipient_id.to_string())
            .collect()),
    );
    let mut events = vec![(audit_effect(CREATE_ACTION, create), new.draft.status)];
    if let Some(sent) = &new.sent {
        // `finish` enqueues the Connect effects.
        events.extend(
            sent.effects
                .iter()
                .filter(|e| !matches!(e, Effect::Connect { .. }))
                .map(|e| (e.clone(), sent.state.status)),
        );
    }
    audit_rows(target, None, events)
}

/// Writes every row of a new envelope in `tx`. A row the store did not
/// write (`false`) is a server fault.
async fn write_rows(
    tx: &mut (dyn Tx + '_),
    caller: &Caller,
    rows: &Rows,
    metas: &[&BlobMeta],
    audit: &[AuditEventRow],
) -> Result<(), ApiError> {
    let account = caller.account.id;
    let viewer = caller.viewer;
    let envelope_id = rows.envelope.id;
    let written = |done: bool| {
        if done {
            Ok(())
        } else {
            Err(ApiError::internal(
                "create",
                &"the store did not write a row of the new envelope",
            ))
        }
    };
    tx.insert_envelope(account, &rows.envelope)
        .await
        .map_err(store_error)?;
    for meta in metas {
        tx.insert_blob_meta(meta).await.map_err(store_error)?;
    }
    for doc in &rows.documents {
        written(
            tx.insert_document(account, &viewer, envelope_id, doc)
                .await
                .map_err(store_error)?,
        )?;
    }
    for recipient in &rows.recipients {
        written(
            tx.insert_recipient(account, &viewer, envelope_id, recipient)
                .await
                .map_err(store_error)?,
        )?;
    }
    for field in &rows.custom_fields {
        written(
            tx.insert_custom_field(account, &viewer, envelope_id, field)
                .await
                .map_err(store_error)?,
        )?;
    }
    for event in audit {
        written(
            tx.append_audit_event(account, &viewer, event)
                .await
                .map_err(store_error)?,
        )?;
    }
    Ok(())
}

// --------------------------------------------------------------------- get

/// `Envelopes_GetEnvelope`: the envelope (spec §8.2), with what `include`
/// embeds. Its other query parameters are ignored.
pub async fn get_envelope(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    query: Result<Query<IncludeQuery>, QueryRejection>,
) -> Result<Json<EnvelopeResponse>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let Query(query) = query.map_err(|_| ApiError::InvalidRequestParameter)?;
    let includes = Includes::parse(query.include.as_deref());

    let mut tx = state.store.begin().await.map_err(store_error)?;
    let row = tx
        .get_envelope(caller.account.id, envelope_id, &caller.viewer)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::EnvelopeDoesNotExist)?;
    let response = embedded_response(&mut *tx, &caller, &row, includes).await?;
    tx.rollback().await.map_err(store_error)?;
    Ok(Json(response))
}

/// The contract's `envelope` of `row`, with what `includes` embeds read in
/// `tx`.
pub(crate) async fn embedded_response(
    tx: &mut (dyn Tx + '_),
    caller: &Caller,
    row: &EnvelopeRow,
    includes: Includes,
) -> Result<EnvelopeResponse, ApiError> {
    let account = caller.account.id;
    let viewer = caller.viewer;
    let envelope_id = row.id;
    let recipients = if includes.recipients {
        Some(
            tx.recipients(account, &viewer, envelope_id)
                .await
                .map_err(store_error)?,
        )
    } else {
        None
    };
    let documents = if includes.documents {
        Some(
            tx.documents(account, &viewer, envelope_id)
                .await
                .map_err(store_error)?,
        )
    } else {
        None
    };
    let custom_fields = if includes.custom_fields {
        Some(
            tx.custom_fields(account, &viewer, envelope_id)
                .await
                .map_err(store_error)?,
        )
    } else {
        None
    };
    envelope_response(
        row,
        recipients.as_deref(),
        documents.as_deref(),
        custom_fields.as_deref(),
    )
}

/// The path parameters of a route below `/envelopes/{envelopeId}`, as axum
/// read them.
pub(crate) type PathParams = Result<RawPathParams, RawPathParamsRejection>;

/// The path parameter `name`, read by name (the outer `/restapi/{*rest}`
/// parameter is there too). A path that is not UTF-8 names no envelope:
/// `ENVELOPE_DOES_NOT_EXIST`, never axum's plain-text rejection.
pub(crate) fn path_param<'p>(
    params: &'p PathParams,
    name: &'static str,
) -> Result<&'p str, ApiError> {
    let Ok(params) = params else {
        return Err(ApiError::EnvelopeDoesNotExist);
    };
    params
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
        .ok_or_else(|| ApiError::internal("route", &"a path parameter is missing"))
}

/// The envelope ID of the path. A value that is no GUID names no envelope.
pub(crate) fn path_envelope_id(params: &PathParams) -> Result<EnvelopeId, ApiError> {
    path_param(params, ENVELOPE_ID_PARAM)?
        .parse()
        .map_err(|_| ApiError::EnvelopeDoesNotExist)
}

/// The contract's `envelope` of `row`, embedding what is given.
pub(crate) fn envelope_response(
    row: &EnvelopeRow,
    recipients: Option<&[RecipientRow]>,
    documents: Option<&[DocumentRow]>,
    custom_fields: Option<&[CustomFieldRow]>,
) -> Result<EnvelopeResponse, ApiError> {
    let uri = envelope_uri(row.id);
    Ok(EnvelopeResponse {
        envelope_id: row.id.to_string(),
        status: row.status.as_str().to_owned(),
        status_changed_date_time: date_time(row.last_status_at)?,
        created_date_time: date_time(row.created_at)?,
        sent_date_time: opt_date_time(row.sent_at)?,
        delivered_date_time: opt_date_time(row.delivered_at)?,
        completed_date_time: opt_date_time(row.completed_at)?,
        declined_date_time: opt_date_time(row.declined_at)?,
        voided_date_time: opt_date_time(row.voided_at)?,
        deleted_date_time: opt_date_time(row.deleted_at)?,
        email_subject: row.email_subject.clone(),
        email_blurb: row.email_blurb.clone(),
        purge_state: row.purge_state.clone(),
        voided_reason: row.voided_reason.clone(),
        recipients_uri: format!("{uri}/recipients"),
        documents_uri: format!("{uri}/documents"),
        custom_fields_uri: format!("{uri}/custom_fields"),
        recipients: recipients
            .map(|rows| crate::recipients::response(rows, row.current_routing_order))
            .transpose()?,
        envelope_documents: documents.map(crate::documents::response),
        custom_fields: custom_fields.map(crate::custom_fields::response),
        envelope_uri: uri,
    })
}

// ------------------------------------------------------------------ update

/// `Envelopes_PutEnvelope`: sends, voids or resends the envelope, or changes
/// a draft's subject and blurb (module documentation). Answers `200` with
/// `envelopeUpdateSummary`.
pub async fn put_envelope(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    query: Result<Query<UpdateQuery>, QueryRejection>,
    req: Request,
) -> Result<Json<EnvelopeUpdateSummary>, ApiError> {
    let envelope_id = path_envelope_id(&params)?;
    let Query(query) = query.map_err(|_| ApiError::InvalidRequestParameter)?;
    let client_ip = client_ip(&req);
    let raw = optional_json_body(req).await?;
    let ignored = crate::fields::check_update_fields(&raw)?;
    state.ignored.note_all(caller.account.id, &ignored);
    let update = check_update(&query, parse_json(&raw)?)?;

    let target = Target::new(&state, &caller, envelope_id, client_ip);
    let summary = if update.action == Some(Action::Send) {
        send_draft(&target, &update).await?
    } else {
        write_envelope(&target, Retry::Fresh, |fresh: &Fresh| {
            update.change(fresh, target.now)
        })
        .await?
    };
    Ok(Json(summary))
}

/// The unparsed body of a request whose body is optional in the contract:
/// an empty one without a `Content-Type` reads as `{}`. Any other follows
/// [`json_body`]: without a JSON `Content-Type` it is `415`.
pub(crate) async fn optional_json_body(mut req: Request) -> Result<Bytes, ApiError> {
    if req.headers().contains_key(header::CONTENT_TYPE) {
        return json_body(req, &()).await;
    }
    // Only to read it with the limit and errors of `json_body`.
    req.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if json_body(req, &()).await?.is_empty() {
        Ok(Bytes::from_static(b"{}"))
    } else {
        Err(ApiError::UnsupportedMediaType)
    }
}

/// What an update asks for, checked as far as it can be without the
/// envelope.
struct Update {
    /// `status` `sent` or `voided`, or a resend.
    action: Option<Action>,
    /// `status` `created`: nothing changes, but the envelope must be a draft.
    expects_draft: bool,
    email_subject: Option<String>,
    email_blurb: Option<String>,
}

/// `status` is `created`, `sent` or `voided`, and goes with no resend, and
/// `allowReassign` is only `false`, as on create; anything else is
/// `INVALID_REQUEST_PARAMETER`. A missing `voidedReason` is the empty one, so
/// that the core decides, in its order, which error a void gets.
fn check_update(query: &UpdateQuery, body: EnvelopeUpdate) -> Result<Update, ApiError> {
    if body.allow_reassign == Some(true) {
        return Err(ApiError::InvalidRequestParameter);
    }
    check_blurb(body.email_blurb.as_deref())?;
    let resend = match query.resend_envelope.as_deref() {
        None => false,
        Some(raw) if raw.eq_ignore_ascii_case("true") => true,
        Some(raw) if raw.eq_ignore_ascii_case("false") => false,
        Some(_) => return Err(ApiError::InvalidRequestParameter),
    };
    let action = match (body.status.as_deref(), resend) {
        (None, false) | (Some("created"), false) => None,
        (None, true) => Some(Action::Resend),
        (Some("sent"), false) => Some(Action::Send),
        (Some("voided"), false) => Some(Action::Void {
            reason: body.voided_reason.unwrap_or_default(),
        }),
        (Some(_), _) => return Err(ApiError::InvalidRequestParameter),
    };
    Ok(Update {
        action,
        expects_draft: body.status.is_some_and(|s| s == "created"),
        email_subject: body.email_subject,
        email_blurb: body.email_blurb,
    })
}

impl Update {
    /// What the update does to the envelope as it is now. A subject or blurb
    /// equal to the stored one is no edit; an edit needs a draft outside the
    /// recycle bin (D-0004) and is audited by the names of the fields, never
    /// their text (spec §8.6).
    fn change(
        &self,
        fresh: &Fresh,
        now: OffsetDateTime,
    ) -> Result<Change<EnvelopeUpdateSummary>, ApiError> {
        let row = &fresh.envelope;
        let differs = |new: &Option<String>, old: &String| new.clone().filter(|n| n != old);
        let email_subject = differs(&self.email_subject, &row.email_subject);
        let email_blurb = differs(&self.email_blurb, &row.email_blurb);
        let mut fields = Vec::new();
        if email_subject.is_some() {
            fields.push("emailSubject");
        }
        if email_blurb.is_some() {
            fields.push("emailBlurb");
        }

        let draft = row.status == EnvelopeStatus::Created;
        if self.expects_draft && !draft {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        if !fields.is_empty() && (!draft || row.folder == Folder::RecycleBin) {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        let state = fresh.state();
        let transition = match &self.action {
            Some(action) => apply(&state, action, now).map_err(transition_error)?,
            None => Transition {
                state,
                effects: Vec::new(),
            },
        };
        let summary = EnvelopeUpdateSummary {
            envelope_id: row.id.to_string(),
        };
        let mut change = Change::new(transition, summary);
        if !fields.is_empty() {
            let details = BTreeMap::from([("fields".to_owned(), fields.join(","))]);
            // Before the action, so with the status before it.
            change
                .events
                .insert(0, (audit_effect(UPDATE_ACTION, details), row.status));
            change.email_subject = email_subject;
            change.email_blurb = email_blurb;
        }
        Ok(change)
    }
}

/// Sends a draft: at most [`SEND_ATTEMPTS`] runs of [`send_once`], each on
/// fresh rows and all within one budget, then `ENVELOPE_INVALID_STATUS`
/// (D-0137).
async fn send_draft(
    target: &Target<'_>,
    update: &Update,
) -> Result<EnvelopeUpdateSummary, ApiError> {
    let start = Instant::now();
    for _ in 0..SEND_ATTEMPTS {
        match send_once(target, update, start).await {
            Err(WriteError::Lost) => {}
            done => return done.map_err(ApiError::from),
        }
    }
    Err(ApiError::EnvelopeInvalidStatus)
}

/// One run of a send: reads the envelope and its documents, refuses what
/// cannot be sent before anything is prepared, prepares the documents with no
/// transaction open, then writes if the envelope has not changed since. The
/// write has the time after the preparation.
async fn send_once(
    target: &Target<'_>,
    update: &Update,
    start: Instant,
) -> Result<EnvelopeUpdateSummary, WriteError> {
    let state = target.state;
    let account = &target.caller.account;

    let mut tx = state.store.begin().await.map_err(store_error)?;
    let fresh = Fresh::read(&mut *tx, target).await?;
    let mut metas = Vec::with_capacity(fresh.documents.len());
    for doc in &fresh.documents {
        metas.push(
            tx.get_blob_meta(account.id, doc.blob_id)
                .await
                .map_err(store_error)?,
        );
    }
    tx.rollback().await.map_err(store_error)?;
    let version = fresh.envelope.version;
    update.change(&fresh, target.now)?;

    let mut inputs = Vec::with_capacity(metas.len());
    for (doc, meta) in fresh.documents.iter().zip(metas) {
        let Some(meta) = meta else {
            return Err(unreadable(target, version, &"a document has no blob row").await);
        };
        let bytes = match state.blobs.get(account, &meta).await {
            Ok(bytes) => bytes,
            Err(e) => return Err(unreadable(target, version, &e).await),
        };
        inputs.push(PreparedInput {
            document_id: doc.document_id,
            file_extension: doc.file_extension.clone(),
            bytes: Bytes::from(bytes),
        });
    }
    let pdfs = put_pdfs(state, account, prepare(state, inputs, start).await?).await?;

    // Preparation may take long: the envelope is sent now, not when the
    // request came in.
    let write = Target {
        state,
        caller: target.caller,
        envelope_id: target.envelope_id,
        now: now_millis(&*state.oauth.clock),
        client_ip: target.client_ip.clone(),
    };
    // The version is that of `fresh`, so its documents are the ones converted.
    let written = write_envelope(&write, Retry::Never { version }, |fresh: &Fresh| {
        let mut change = update.change(fresh, write.now)?;
        for (doc, pdf) in fresh.documents.iter().zip(&pdfs) {
            if let Some(pdf) = pdf {
                change.documents.push(DocumentWrite::Convert {
                    row: converted_row(doc.clone(), pdf),
                    meta: Box::new(pdf.clone()),
                });
            }
        }
        Ok(change)
    })
    .await;
    if let Err(WriteError::Lost | WriteError::Refused(_)) = &written {
        discard_pdfs(state, pdfs).await;
    }
    written
}

/// Why a document of the envelope at `version` could not be read. A replaced
/// document's blob is deleted, so if the envelope has another version by now
/// the send has lost; otherwise it is a server fault.
async fn unreadable(
    target: &Target<'_>,
    version: u64,
    cause: &(dyn std::fmt::Display + Sync),
) -> WriteError {
    match Fresh::load(target).await {
        Ok(now) if now.envelope.version != version => WriteError::Lost,
        Ok(_) => ApiError::internal("blob get", &cause).into(),
        Err(e) => e.into(),
    }
}

#[cfg(test)]
mod tests {
    use signxline_core::envelope::TransitionError;

    use super::{send_budget, transition_error};
    use crate::config::ApiConfig;
    use crate::error::ApiError;

    #[test]
    fn transition_errors_map_to_codes() {
        for (e, code) in [
            (TransitionError::InvalidStatus, "ENVELOPE_INVALID_STATUS"),
            (
                TransitionError::CannotVoidInvalidState,
                "ENVELOPE_CANNOT_VOID_INVALID_STATE",
            ),
            (
                TransitionError::VoidedReasonRequired,
                "VOIDED_REASON_REQUIRED",
            ),
            (TransitionError::Incomplete, "ENVELOPE_IS_INCOMPLETE"),
            (
                TransitionError::DuplicateRecipientId,
                "ENVELOPE_HAS_DUPLICATE_RECIPIENTS",
            ),
            (TransitionError::DraftOnly, "DOCUMENT_UPLOAD_NOT_ALLOWED"),
            (TransitionError::Purged, "ENVELOPE_DOES_NOT_EXIST"),
            (TransitionError::BadMove, "INVALID_REQUEST_PARAMETER"),
        ] {
            let err: ApiError = transition_error(e);
            assert_eq!(err.code(), code, "{e:?}");
        }
    }

    #[test]
    fn each_conversion_adds_to_the_budget() {
        let budget = |send_budget_secs, to_convert| {
            let config = ApiConfig {
                send_budget_secs,
                ..ApiConfig::default()
            };
            send_budget(&config, to_convert).as_secs()
        };
        assert_eq!([budget(30, 0), budget(30, 1), budget(30, 4)], [30, 50, 110]);
        assert_eq!([budget(30, 5), budget(120, 0), budget(1, 1000)], [120; 3]);
    }
}
