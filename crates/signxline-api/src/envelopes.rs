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
//! with argon2id in `spawn_blocking`; then one transaction writes the
//! envelope, its `envelopeIdStamping` (its preparation state), its blob
//! metas, documents, recipients and custom fields and
//! the audit events of the core transitions (`create`, then `send`), and
//! commits. Decoding, hashing, blob writes and preparation never run while a
//! transaction is open.
//!
//! Tabs (Plan 1.4b Task 9b, [`crate::tabs`]): the recipients' `tabs` are
//! taken out of the definition when it is parsed (their refusals are the
//! create's), and checked once the definition passed its checks; an error
//! of a tab item is the create's `400`, nothing stored. The same
//! transaction writes each document's preparation state
//! (`transformPdfFields`, `assignTabsToRecipientId`), then the fixed tabs
//! and `pending` anchor sources.
//!
//! Preparation (Plan 1.4b Task 9c, [`crate::prepare`]): a send, here and by
//! `PUT`, builds the work of the envelope (its documents, the pending
//! anchor sources, the fixed tabs), runs the preparer on it, checks that
//! the result answers the whole work, puts the working copies as blobs and
//! writes the preparation's rows in the send's one transaction (for a
//! create, version 1; for a `PUT`, its compare-and-set write). A working
//! copy put for a write that does not commit is deleted again. A draft's
//! create with documents or pending sources enqueues the `prepare_envelope`
//! job in its transaction. A send and that job (Task 10, `jobs.rs`) read
//! the envelope's preparation the same way ([`Gathered`]).
//!
//! Every failure before `commit` is called deletes the blobs the request
//! put, converted PDFs included, and nothing is committed. From the call to
//! `commit` on nothing is deleted: the commit may have been applied. Nor is
//! anything when the request's future is dropped (the client went away),
//! which is why the conversion and the preparation, the steps that take
//! long, come before the first blob of a create. The sweep (Task 10) removes objects whose `blob` rows
//! never landed. A new envelope
//! has a new ID, so there is no compare-and-set to retry; a store error,
//! `Conflict` included, is a server fault (`500`).
//!
//! **Get.** The envelope, if the caller may see it (spec §7.3, D-0130): an
//! envelope that does not exist and one the caller may not see get the same
//! `ENVELOPE_DOES_NOT_EXIST`. `include` embeds recipients, documents and
//! custom fields; a draft's stored preparation error is answered on the
//! document it names (`errorDetails`), never on the envelope.
//!
//! **Update.** `status=sent` sends a draft, `status=voided` voids,
//! `resend_envelope=true` re-activates the current recipients (an audit event
//! only, until there is mail), and `emailSubject`, `emailBlurb` and
//! `envelopeIdStamping` change on a draft that is not in the recycle bin.
//! Every write goes through `write.rs` (D-0137); a request that changes nothing writes nothing.
//! A send converts and prepares the documents between two transactions: the first reads
//! them at version `v`, the second commits only if the envelope still has
//! version `v`. If it does not, the documents may have changed, so the whole
//! send runs once more, and then answers `ENVELOPE_INVALID_STATUS`.
//!
//! A send, here and on create, is dated after the preparation, so that the
//! envelope's times and its audit events say when it was sent.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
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
    Action, Effect, EnvelopeState, EnvelopeStatus, Folder, RecipientKind, RecipientState,
    Transition, TransitionError, apply, caller_id,
};
use signxline_core::geometry::PageBox;
use signxline_core::tabs::TabSwitches;
use signxline_core::tabs::transform::RecipientRef;
use signxline_core::{AccountId, EnvelopeId, RecipientIdGuid, Secret};
use signxline_oauth::Clock;
use signxline_oauth::password::hash_password;
use signxline_store::{
    Account, AccountFields, AnchorSourceRow, AuditEventRow, BlobMeta, CustomFieldRow,
    DocumentPrepRow, DocumentRow, EnvelopePrepRow, EnvelopeRow, PageRow, RecipientRow,
    SourceDocument, SourceState, StoreError, TabFilter, TabRow, Tx,
};
use time::{OffsetDateTime, UtcOffset};
use tokio::time::{Instant, timeout_at};

use crate::account_fields::{copy_fields, require_filled};
use crate::account_settings::{Rules, rules_and_fields};
use crate::config::ApiConfig;
use crate::connect;
use crate::custom_fields::NewCustomField;
use crate::error::{ApiError, unfinished};
use crate::guard::Caller;
use crate::intake::{self, DocumentSpec, PDF, PDF_CONTENT_TYPE, Received};
use crate::json::{Body, content_type_is, json_body};
use crate::model::{
    DocumentInput, EnvelopeDefinition, EnvelopeDocumentResponse, EnvelopeResponse, EnvelopeSummary,
    EnvelopeUpdate, EnvelopeUpdateSummary, IncludeQuery, Includes, UpdateQuery, bool_text,
    date_time, envelope_uri, includes_tabs, opt_date_time,
};
use crate::names::RequestBody;
use crate::prepare::{
    DocumentWork, PREPARE_ACTION, Preparation, PrepareMode, PrepareWork, PreparedInput, WriteInput,
    build_work, check_complete, invalid_on, plan_write,
};
use crate::recipients::NewRecipient;
use crate::render::{OutOfTime, for_account, run_until};
use crate::state::ApiState;
use crate::tabs::{EnvelopeTabs, ParsedTabs, TOOLTIP_FIELD, TabWrites, take_definition_tabs};
use crate::write::{
    Change, DocumentWrite, Fresh, PreparationWrite, Retry, Target, WriteError, audit_effect,
    audit_rows, commit_route, write_envelope, write_preparation,
};

/// The path parameter that names the envelope.
const ENVELOPE_ID_PARAM: &str = "envelopeId";

/// A new envelope's `purgeState`.
const UNPURGED: &str = "unpurged";

/// The audit action of a new envelope; a send adds the core's `send`.
const CREATE_ACTION: &str = "create";

/// The audit action of a changed subject or blurb.
pub(crate) const UPDATE_ACTION: &str = "update";

/// How often a send prepares the documents before it gives up.
const SEND_ATTEMPTS: u32 = 2;

// ------------------------------------------------------------------ create

/// `Envelopes_PostEnvelopes`: creates a draft, or creates and sends.
/// Answers `201` with `envelopeSummary`.
pub async fn create_envelope(
    State(state): State<Arc<ApiState>>,
    mut caller: Caller,
    req: Request,
) -> Result<(StatusCode, Json<EnvelopeSummary>), ApiError> {
    let client_ip = client_ip(&req);
    let (raw, parts) = read_definition(req).await?;
    // With `templateId` or `compositeTemplates`, the templates and the
    // request make one plain definition first (Plan 2.1 spec §2.2).
    let (raw, used) =
        match crate::from_templates::resolve_request(&state, &mut caller, &raw).await? {
            Some((plain, used)) => (Bytes::from(plain), Some(used)),
            None => (raw, None),
        };
    let definition = checked_definition(&state, &caller, &raw)?.parse_ordinary()?;
    drop(raw);
    let summary = create_from(&state, &caller, client_ip, definition, parts, None, used).await?;
    Ok((StatusCode::CREATED, Json(summary)))
}

/// The `envelopeDefinition` of a create's raw body: its refused fields
/// first, then its ignored ones logged, then the typed read.
pub(crate) fn parse_definition(
    state: &ApiState,
    caller: &Caller,
    raw: &[u8],
) -> Result<EnvelopeDefinition, ApiError> {
    checked_definition(state, caller, raw)?.parse()
}

fn checked_definition<'a>(
    state: &ApiState,
    caller: &Caller,
    raw: &'a [u8],
) -> Result<Body<'a>, ApiError> {
    let body = Body::new(raw, EnvelopeDefinition::CONTRACT)?;
    let ignored = crate::fields::check_fields_of(&body, state.sms.is_some())?;
    state.ignored.note_all(caller.account.id, &ignored);
    Ok(body)
}

/// What a template has beside a draft's fields (Plan 2.1 spec §4).
pub(crate) struct TemplateMeta {
    pub(crate) name: String,
    pub(crate) description: String,
}

/// Creates a draft, sends one, or with `template` creates a template: a
/// draft of kind `template` that is never sent nor prepared (Plan 2.1 spec
/// §4, D-0218), whose recipients each need a role name of their own.
pub(crate) async fn create_from(
    state: &ApiState,
    caller: &Caller,
    client_ip: Option<String>,
    mut definition: EnvelopeDefinition,
    mut parts: Option<Multipart>,
    template: Option<TemplateMeta>,
    used: Option<crate::from_templates::Used>,
) -> Result<EnvelopeSummary, ApiError> {
    let kind = if template.is_some() {
        signxline_store::EnvelopeKind::Template
    } else {
        signxline_store::EnvelopeKind::Envelope
    };
    let brands = used.as_ref().map_or(&[][..], |u| u.brands.as_slice());
    let brand = crate::brands::choose_brand(
        crate::brands::asked(definition.brand_id.as_deref())?,
        brands,
        None,
    )?;
    let brand_locked = brand.is_some()
        && (definition.brand_lock.unwrap_or(false)
            || brands.iter().any(|(id, lock)| *lock && id.is_some()));
    let mut signer_tabs = take_definition_tabs(definition.recipients.as_mut())?;
    let assigned = assigned_recipients(definition.documents.as_deref())?;
    let notification = match definition.event_notification.take() {
        Some(input) => input.into_settings(state.connect.allow_private_targets)?,
        None => None,
    };
    let notice = definition
        .notification
        .take()
        .map(crate::notices::resolve_notification)
        .transpose()?;
    let visibility = crate::visibility::definition(&definition)?;
    let slot = definition.workflow.as_ref().and_then(|w| w.slot());
    let workflow = match definition.workflow.take() {
        Some(input) => Some(input.edit(now_millis(&*state.oauth.clock))?),
        None => None,
    };
    let mut checked = check_definition(definition, slot, &*state.converter)?;
    if template.is_some() && checked.send {
        // A template is never sent (spec §2.1).
        return Err(ApiError::InvalidRequestParameter);
    }
    crate::recipients::find_hosts(state, caller.account.id, &mut checked.recipients).await?;
    let (rules, account_fields) = account_rules(state, caller.account.id).await?;
    let account_fields = fields_for(account_fields, kind);
    // A token for a template's stored code isn't the code; the template's
    // code was checked when it was set (spec §5.3).
    let from_template = |code: &&Secret| used.as_ref().is_some_and(|u| u.hash_of(code).is_some());
    let codes = checked.recipients.iter();
    let codes = codes.filter_map(|r| r.access_code.as_ref());
    codes
        .filter(|code| !from_template(code))
        .try_for_each(|code| rules.check_access_code(code))?;
    let envelope_id = EnvelopeId::new();
    let fields = copy_fields(envelope_id, &account_fields, &checked.custom_fields)?;
    if checked.send {
        require_filled(&account_fields, &fields)?;
    }
    // The tabs on HTML sources are placed by the layout, after the read.
    let html_documents = checked.documents.iter().filter(|d| d.has_html_source());
    let html_documents = html_documents.map(|d| d.document_id).collect();
    let markers = crate::html_intake::take_marker_tabs(&mut signer_tabs, &html_documents);
    let mut tabs = definition_tabs(envelope_id, &checked, &signer_tabs, rules.tabs)?;
    let document_preps = document_preps(&checked.documents, &assigned)?;
    let now = now_millis(&*state.oauth.clock);

    // The core first: a send that cannot happen writes no blob.
    let states = checked
        .recipients
        .iter()
        .map(|r| {
            let mut s = RecipientState::new(r.recipient_id, r.kind, Some(r.routing_order));
            if template.is_some() {
                s.role_name = r.role_name.clone();
                s.template_required = r.template_required;
            }
            s
        })
        .collect();
    let has_documents = !checked.documents.is_empty();
    let mut draft = match template {
        Some(_) => EnvelopeState::template(has_documents, states),
        None => EnvelopeState::draft(has_documents, states),
    };
    if template.is_some() {
        // Each role present and its own, byte for byte (spec §4).
        for r in &draft.recipients {
            signxline_core::envelope::check_role(
                &draft.recipients,
                Some(r.recipient_id),
                r.role_name.as_deref(),
            )
            .map_err(transition_error)?;
        }
    }
    if let Some(edit) = &workflow {
        crate::workflow::validate_graph(&edit.steps, &draft.recipients)?;
        draft.route_plan = edit.plan(&[]);
    }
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
        envelope_id_stamping,
    } = checked;
    let document_ids: Vec<u32> = documents.iter().map(|d| d.document_id).collect();
    let names = used.as_ref().map(|u| &u.parts);
    let mut received = intake::receive(&state.config, documents, parts.as_mut(), names).await?;
    drop(parts);
    // A copied template document keeps its reflow (Plan 2.4 spec §7).
    if let Some(used) = &used {
        for doc in &mut received {
            if let Some(reflow) = used.reflows.get(&doc.document_id) {
                doc.reflow = Some(reflow.clone());
            }
        }
    }
    let html_pdfs = if html_documents.is_empty() {
        vec![None; received.len()]
    } else {
        let pages = BTreeMap::new();
        let envelope = EnvelopeTabs {
            envelope_id,
            draft: true,
            documents: document_ids,
            pages: &pages,
            tabs: &[],
            sources: &[],
            switches: rules.tabs,
        };
        let (pdfs, placed) = crate::html_intake::read_sources(
            state,
            caller.account.id,
            &mut received,
            &recipients,
            &markers,
            &signer_ids(&recipients),
            &envelope,
            &tabs,
            now,
            used.as_ref().map_or(&BTreeMap::new(), |u| &u.html_scopes),
        )
        .await?;
        tabs.extend(placed);
        pdfs
    };
    let tooltip = signer_tabs.iter().any(|t| t.tooltip);
    let mut new = NewEnvelope {
        brand,
        brand_locked,
        kind,
        template,
        used,
        workflow,
        notice,
        visibility,
        deadline: None,
        envelope_id,
        now,
        client_ip,
        email_subject,
        email_blurb,
        transform_pdf_fields,
        envelope_id_stamping,
        recipients,
        custom_fields,
        document_preps,
        tabs,
        switches: rules.tabs,
        notification,
        preparation: None,
        draft,
        sent,
        trial_hold: false,
    };
    // Converting and preparing may take long: both come before the first
    // blob is put (module documentation), within one budget.
    let (pdfs, prepared) = if new.sent.is_some() {
        // An HTML source is prepared as the PDF its layout gave.
        let mut inputs: Vec<PreparedInput> = received
            .iter()
            .zip(&html_pdfs)
            .map(|(doc, html_pdf)| match html_pdf {
                Some(pdf) => PreparedInput {
                    document_id: doc.document_id,
                    file_extension: PDF.to_owned(),
                    bytes: pdf.clone(),
                },
                None => PreparedInput {
                    document_id: doc.document_id,
                    file_extension: doc.file_extension.clone(),
                    bytes: doc.bytes.clone(),
                },
            })
            .collect();
        let (mut pdfs, deadline) =
            convert(state, inputs.iter_mut().collect(), Instant::now()).await?;
        for (pdf, html_pdf) in pdfs.iter_mut().zip(&html_pdfs) {
            if html_pdf.is_some() {
                pdf.clone_from(html_pdf);
            }
        }
        new.deadline = Some(deadline);
        let mut work = create_work(&new, inputs);
        let preparation = prepare(state, caller.account.id, &work, deadline).await?;
        // plan_write only needs the document metadata.
        for doc in &mut work.documents {
            doc.input.bytes = Bytes::new();
        }
        (pdfs, Some((work, preparation)))
    } else {
        (html_pdfs, None)
    };
    crate::limits::storage(
        state,
        caller.account.id,
        received.iter().map(|d| d.bytes.len() as u64).sum(),
    )
    .await?;
    let metas = intake::put_all(&state.blobs, &caller.account, &received).await?;
    release_uploads(&mut received);

    match finish(state, caller, new, &received, &metas, pdfs, prepared).await {
        Ok(summary) => {
            // READING: the ignored `tooltip` of a radio group is logged once
            // the create is committed, so a refused create logs nothing of it.
            if tooltip {
                state.ignored.note_all(caller.account.id, &[TOOLTIP_FIELD]);
            }
            Ok(summary)
        }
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
pub(crate) async fn read_definition(req: Request) -> Result<(Bytes, Option<Multipart>), ApiError> {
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
    /// None: as the account says.
    envelope_id_stamping: Option<bool>,
}

/// `status` (`created` when absent, or `sent`, in any case, D-0181; anything
/// else is `INVALID_REQUEST_PARAMETER`), `allowReassign` (only `false`), the
/// documents, recipients and custom fields.
fn check_definition(
    d: EnvelopeDefinition,
    slot: Option<u32>,
    converter: &dyn Converter,
) -> Result<CheckedDefinition, ApiError> {
    let status = d.status.map(|s| s.to_ascii_lowercase());
    let send = match status.as_deref() {
        None | Some("created") => false,
        Some("sent") => true,
        Some(_) => return Err(ApiError::InvalidRequestParameter),
    };
    if d.allow_reassign == Some(true) {
        return Err(ApiError::InvalidRequestParameter);
    }
    check_text(d.email_subject.as_deref(), d.email_blurb.as_deref())?;
    let documents = intake::check_documents(d.documents.unwrap_or_default(), converter)?;
    let recipients = crate::recipients::check_new(d.recipients, slot)?;
    let custom_fields = crate::custom_fields::check_new(d.custom_fields)?;
    if send {
        require_ordinary_send(
            custom_fields.iter().filter_map(|f| f.name.as_deref()),
            recipients.iter().any(|r| {
                r.group.is_none()
                    && incomplete_role(
                        &r.role_name,
                        &r.name,
                        &r.email,
                        r.contact.phone.is_some()
                            || !matches!(r.host, crate::recipients::HostOf::None)
                            || slot == Some(r.recipient_id),
                    )
            }),
        )?;
    }
    let transform_pdf_fields = documents.iter().any(|doc| doc.transform_pdf_fields);
    Ok(CheckedDefinition {
        send,
        email_subject: d.email_subject.unwrap_or_default(),
        email_blurb: d.email_blurb.unwrap_or_default(),
        documents,
        recipients,
        custom_fields,
        transform_pdf_fields,
        envelope_id_stamping: d.envelope_id_stamping,
    })
}

/// The `assignTabsToRecipientId` of each document of a definition, in the
/// order sent (the order [`intake::check_documents`] keeps): absent or empty
/// is none; anything that is not a caller ID is `INVALID_REQUEST_PARAMETER`
/// naming its path (Plan 1.4b spec §7.3).
// READING: the ID is not required to name a signer here; Task 9c's
// preparation decides what a transform does with it. Only its form is
// checked, and the stricter reading refuses a malformed one at once.
pub(crate) fn assigned_recipients(
    documents: Option<&[DocumentInput]>,
) -> Result<Vec<Option<u32>>, ApiError> {
    documents
        .unwrap_or_default()
        .iter()
        .enumerate()
        .map(
            |(i, doc)| match doc.assign_tabs_to_recipient_id.as_deref() {
                None | Some("") => Ok(None),
                Some(raw) => caller_id(raw)
                    .map(Some)
                    .map_err(|_| ApiError::InvalidParameterAt {
                        path: format!("documents[{i}].assignTabsToRecipientId"),
                    }),
            },
        )
        .collect()
}

/// The preparation state of each new document: its `transformPdfFields`
/// and `assignTabsToRecipientId`, nothing prepared yet.
fn document_preps(
    documents: &[DocumentSpec],
    assigned: &[Option<u32>],
) -> Result<Vec<DocumentPrepRow>, ApiError> {
    if documents.len() != assigned.len() {
        return Err(ApiError::internal(
            "create",
            &"documents and their states differ",
        ));
    }
    Ok(documents
        .iter()
        .zip(assigned)
        .map(|(doc, assigned)| document_prep(doc.document_id, doc.transform_pdf_fields, *assigned))
        .collect())
}

fn document_prep(
    document_id: u32,
    transform_pdf_fields: bool,
    assign_tabs_to_recipient_id: Option<u32>,
) -> DocumentPrepRow {
    DocumentPrepRow {
        document_id,
        transform_pdf_fields,
        assign_tabs_to_recipient_id,
        working_blob_id: None,
        omitted_files: None,
        prepared_build: None,
        page_count: None,
    }
}

/// The IDs of the signers, in the order sent: the order of the signers'
/// tabs.
fn signer_ids(recipients: &[NewRecipient]) -> Vec<u32> {
    recipients
        .iter()
        .filter(|r| r.kind == RecipientKind::Signer)
        .map(|r| r.recipient_id)
        .collect()
}

/// The rows of the signers' tabs of a checked definition: the signers are
/// the first recipients, in the order sent, as `signer_tabs` are. A tab item's
/// error is the create's.
fn definition_tabs(
    envelope_id: EnvelopeId,
    checked: &CheckedDefinition,
    signer_tabs: &[ParsedTabs],
    switches: TabSwitches,
) -> Result<TabWrites, ApiError> {
    let signers: Vec<u32> = checked
        .recipients
        .iter()
        .filter(|r| r.kind == RecipientKind::Signer)
        .map(|r| r.recipient_id)
        .collect();
    if signers.len() != signer_tabs.len() {
        return Err(ApiError::internal(
            "create",
            &"signers and their tabs differ",
        ));
    }
    // A new envelope: no pages are stored, no tab is held.
    let pages = BTreeMap::new();
    // No page is known before the preparation: the tabs are checked as a
    // draft's, and the preparation of a send checks each fixed tab against
    // its page (Task 9c, `prepare::check_complete`).
    let envelope = EnvelopeTabs {
        envelope_id,
        draft: true,
        documents: checked.documents.iter().map(|d| d.document_id).collect(),
        pages: &pages,
        tabs: &[],
        sources: &[],
        switches,
    };
    let mut all = TabWrites::default();
    for (holder, parsed) in signers.into_iter().zip(signer_tabs) {
        let writes = crate::tabs::plan(&envelope, &all, holder, parsed, false)?;
        all.extend(writes);
    }
    Ok(all)
}

/// The most characters of an `emailBlurb`, as the public reference has it.
const MAX_BLURB: usize = 10_000;

pub(crate) fn check_text(subject: Option<&str>, blurb: Option<&str>) -> Result<(), ApiError> {
    if subject.is_some_and(|s| s.contains('\0')) {
        return Err(ApiError::InvalidRequestParameter);
    }
    check_blurb(blurb)
}

/// A longer blurb is `INVALID_REQUEST_PARAMETER`.
pub(crate) fn check_blurb(blurb: Option<&str>) -> Result<(), ApiError> {
    if blurb.is_some_and(|b| b.contains('\0') || b.chars().nth(MAX_BLURB).is_some()) {
        return Err(ApiError::InvalidRequestParameter);
    }
    Ok(())
}

/// The time now: the OAuth state's clock, in UTC, in whole
/// milliseconds (what both drivers store).
pub fn now_millis(clock: &dyn Clock) -> OffsetDateTime {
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
        TransitionError::RecipientNotFound
        | TransitionError::BadMove
        | TransitionError::RoleNameRequired
        | TransitionError::DuplicateRoleName => ApiError::InvalidRequestParameter,
    }
}

/// A store error: a server fault. Store errors carry no request value.
pub fn store_error(e: StoreError) -> ApiError {
    match e {
        // Another writer held the database for the whole wait: `503` with
        // `Retry-After`, as when no render slot is free (#118).
        StoreError::Busy(_) => {
            tracing::warn!(error = %e, "the database stayed busy");
            ApiError::Busy
        }
        e => ApiError::internal("store", &e),
    }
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
    brand: Option<signxline_store::BrandId>,
    brand_locked: bool,
    /// `template` for a template (Plan 2.1).
    kind: signxline_store::EnvelopeKind,
    /// A template's own row; none for an envelope.
    template: Option<TemplateMeta>,
    /// The stored templates an envelope is made from (Plan 2.1 spec §5).
    used: Option<crate::from_templates::Used>,
    workflow: Option<crate::workflow::Edit>,
    notice: Option<crate::notices::EffectiveNotification>,
    visibility: Option<Vec<(u32, u32)>>,
    deadline: Option<Instant>,
    /// Its new ID, which its tab rows name already.
    envelope_id: EnvelopeId,
    /// When it is created: the time of the request, and for a send the time
    /// after the preparation.
    now: OffsetDateTime,
    client_ip: Option<String>,
    email_subject: String,
    email_blurb: String,
    transform_pdf_fields: bool,
    /// None: as the account says.
    envelope_id_stamping: Option<bool>,
    recipients: Vec<NewRecipient>,
    custom_fields: Vec<NewCustomField>,
    /// The preparation state of each document.
    document_preps: Vec<DocumentPrepRow>,
    /// The signers' fixed tabs and `pending` anchor sources.
    tabs: TabWrites,
    /// The types that a form\'s fields can become.
    switches: TabSwitches,
    /// The envelope's `eventNotification`.
    notification: Option<Settings>,
    /// The rows of a send's preparation, written after the tabs.
    preparation: Option<PreparationWrite>,
    draft: EnvelopeState,
    sent: Option<Transition>,
    /// The send ran out of time for its completion trial, so it waits for
    /// the trial in a job (#83, spec §3.1).
    trial_hold: bool,
}

/// The rest of a create, after the blobs of the documents are put: hashing,
/// the blobs of the PDFs converted and of a send's working copies, the
/// preparation's rows (`prepared`: the work and what the preparer gave), and
/// the one transaction. Every blob it put goes again on a failure before
/// `commit`.
async fn finish(
    state: &ApiState,
    caller: &Caller,
    mut new: NewEnvelope,
    received: &[Received],
    metas: &[BlobMeta],
    pdfs: Vec<Option<Bytes>>,
    prepared: Option<(PrepareWork, Preparation)>,
) -> Result<EnvelopeSummary, Failure> {
    let mut hashes = Vec::with_capacity(new.recipients.len());
    for recipient in &mut new.recipients {
        let template_hash = |code: &Secret| new.used.as_ref().and_then(|u| u.hash_of(code));
        hashes.push(match recipient.access_code.take() {
            // A template's code, kept as its hash (`from_templates`).
            Some(code) if template_hash(&code).is_some() => template_hash(&code),
            Some(code) => Some(hash_access_code(code).await?),
            None => None,
        });
    }
    let pdfs = put_pdfs(state, &caller.account, pdfs).await?;
    let mut working = Vec::new();
    if new.sent.is_some() {
        let Some((work, prepared)) = &prepared else {
            discard_pdfs(state, pdfs).await;
            return Err(ApiError::internal("create", &"a send was not prepared").into());
        };
        let account = &caller.account;
        working = match crate::prepare::put_working_copies(state, account, prepared).await {
            Ok(working) => working,
            Err(err) => {
                discard_pdfs(state, pdfs).await;
                return Err(err.into());
            }
        };
        let input = WriteInput {
            envelope_id: new.envelope_id,
            build: &state.build,
            preps: &new.document_preps,
            tabs: &new.tabs.tabs,
            sources: &new.tabs.sources,
            working: &working,
        };
        match plan_write(&input, work, prepared) {
            Ok(write) => new.preparation = Some(write),
            Err((err, _document_id)) => {
                discard_working(state, &working).await;
                discard_pdfs(state, pdfs).await;
                return Err(err.into());
            }
        }
        // Preparation may have taken long: the envelope is created and sent
        // now, so the transition is made again with this time.
        new.now = now_millis(&*state.oauth.clock);
        match apply(&new.draft, &Action::Send, new.now) {
            Ok(sent) => new.sent = Some(sent),
            Err(e) => {
                discard_working(state, &working).await;
                discard_pdfs(state, pdfs).await;
                return Err(transition_error(e).into());
            }
        }
    }
    drop(prepared);
    let written = commit_new(state, caller, new, received, metas, &pdfs, hashes).await;
    if let Err(Failure::BeforeCommit(_)) = &written {
        discard_working(state, &working).await;
        discard_pdfs(state, pdfs).await;
    }
    written
}

/// Deletes the working copies put for a write that did not commit, as a
/// best effort (brief point 8).
async fn discard_working(state: &ApiState, working: &[(u32, BlobMeta)]) {
    let metas: Vec<BlobMeta> = working.iter().map(|(_, m)| m.clone()).collect();
    intake::discard(&state.blobs, &metas).await;
}

fn release_uploads(docs: &mut [Received]) {
    for doc in docs {
        doc.bytes = Bytes::new();
    }
}

/// The preparation work of a create with `status=sent`: every document as
/// [`convert`] left it (a PDF), none prepared, each with its own
/// `transformPdfFields` and `assignTabsToRecipientId`, and the rows about to
/// be written.
fn create_work(new: &NewEnvelope, inputs: Vec<PreparedInput>) -> PrepareWork {
    let documents = inputs
        .into_iter()
        .map(|input| {
            let prep = new
                .document_preps
                .iter()
                .find(|p| p.document_id == input.document_id);
            DocumentWork {
                input,
                // READING: a document without its row takes the envelope's
                // flag (fail closed, brief point 1).
                transform: prep.map_or(new.transform_pdf_fields, |p| p.transform_pdf_fields),
                assign_to: prep.and_then(|p| p.assign_tabs_to_recipient_id),
                prepared: false,
                pages: None,
            }
        })
        .collect();
    let recipients = new
        .recipients
        .iter()
        .map(|r| RecipientRef {
            recipient_id: r.recipient_id,
            signer: r.kind == RecipientKind::Signer,
            routing_order: r.routing_order,
        })
        .collect();
    build_work(
        PrepareMode::Send,
        documents,
        &new.tabs.tabs,
        &new.tabs.sources,
        recipients,
        new.switches,
        None,
    )
}

/// The rows of a new envelope and its one transaction. `pdfs` has the blob
/// of each document that was converted.
async fn commit_new(
    state: &ApiState,
    caller: &Caller,
    mut new: NewEnvelope,
    received: &[Received],
    metas: &[BlobMeta],
    pdfs: &[Option<BlobMeta>],
    hashes: Vec<Option<Secret>>,
) -> Result<EnvelopeSummary, Failure> {
    let envelope_id = new.envelope_id;
    let writer = caller.writer();
    // What the send is written from again if its trial falls back to a job.
    let again = new.sent.is_some().then(|| {
        (
            hashes.clone(),
            new.workflow.as_ref().map(|e| e.steps.clone()),
        )
    });
    let mut rows = Rows::build(&writer, envelope_id, &new, received, metas, pdfs, hashes)?;
    rows.preparation = new.preparation.take().filter(|p| !p.is_empty());
    // A draft with work to prepare (spec §9.2, reading 3).
    // A template is never prepared (D-0218).
    rows.enqueue = new.sent.is_none()
        && new.template.is_none()
        && (!rows.documents.is_empty()
            || rows
                .tabs
                .sources
                .iter()
                .any(|s| s.state == SourceState::Pending));
    let summary = EnvelopeSummary {
        envelope_id: envelope_id.to_string(),
        status: rows.envelope.status.as_str().to_owned(),
        status_date_time: date_time(rows.envelope.last_status_at)?,
        uri: envelope_uri(envelope_id),
    };
    let target = Target {
        kind: new.kind,
        state,
        writer: &writer,
        envelope_id,
        now: new.now,
        client_ip: new.client_ip.take(),
    };
    let route = match (&mut new.workflow, &new.sent) {
        (Some(edit), Some(sent)) => {
            crate::write::advance_steps(&mut edit.steps, &sent.state, target.now)?
        }
        _ => Vec::new(),
    };
    let mut audit = audit_events(&target, &new, received, rows.preparation.as_ref(), route)?;

    let mut tx = state.store.begin().await.map_err(store_error)?;
    let mut held = caller.hold(&mut *tx).await?;
    let blobs: Vec<&BlobMeta> = metas.iter().chain(pdfs.iter().flatten()).collect();
    let trying = new.sent.is_some() && state.preparer.trial();
    let pass = if trying {
        CreatePass::Trial
    } else {
        CreatePass::Final(None)
    };
    let (mut taken, _) =
        write_rows(&mut *tx, &target, &new, &mut rows, pass, &blobs, &audit).await?;
    if trying {
        for run in 1..=crate::write::ATTEMPTS {
            let prep = match crate::complete::trial(tx, &target, new.deadline).await? {
                crate::complete::TrialEnd::Done(prep) => prep,
                crate::complete::TrialEnd::Out => {
                    // The send waits for its trial in a job, held like a
                    // scheduled one (#83, spec §3.1, D-0169).
                    let (hashes, steps) = again.clone().ok_or(ApiError::Internal)?;
                    let route = hold_for_trial(&mut new, steps, target.now)?;
                    let preparation = rows.preparation.take();
                    rows = Rows::build(&writer, envelope_id, &new, received, metas, pdfs, hashes)?;
                    rows.preparation = preparation;
                    audit =
                        audit_events(&target, &new, received, rows.preparation.as_ref(), route)?;
                    tx = state.store.begin().await.map_err(store_error)?;
                    held = caller.hold(&mut *tx).await?;
                    (taken, _) = write_rows(
                        &mut *tx,
                        &target,
                        &new,
                        &mut rows,
                        CreatePass::Final(None),
                        &blobs,
                        &audit,
                    )
                    .await?;
                    break;
                }
            };
            // The rows are written again with the trial's budget, so that the
            // preparation state is written once (spec §4 of #73).
            let budget = prep.row().completion_budget;
            tx = state.store.begin().await.map_err(store_error)?;
            held = caller.hold(&mut *tx).await?;
            let mut written;
            (taken, written) = write_rows(
                &mut *tx,
                &target,
                &new,
                &mut rows,
                CreatePass::Final(budget),
                &blobs,
                &audit,
            )
            .await?;
            // Not if the account's settings or fields have changed what is written.
            if crate::complete::accept_trial(&mut *tx, &target, &prep, None).await? {
                break;
            }
            if run == crate::write::ATTEMPTS {
                return Err(ApiError::Busy.into());
            }
            // The next trial runs without a budget, not on this trial's
            // (rolled back with the trial's transaction).
            written.completion_budget = None;
            crate::complete::save_budget(&mut *tx, &target, &written).await?;
        }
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
    let after = new.sent.as_ref().map_or(&new.draft, |sent| &sent.state);
    commit_route(
        &mut *tx,
        &target,
        None,
        &rows.envelope,
        after,
        false,
        &events,
    )
    .await?;
    if held.permission.is_some() && held.current_rights(state.oauth.clock.now()).is_none() {
        return Err(ApiError::UserLacksPermissions.into());
    }
    tx.commit_for(held)
        .await
        .map_err(|e| Failure::AtCommit(ApiError::internal("store commit", &e)))?;
    intake::discard(&state.blobs, &taken).await;
    Ok(summary)
}

/// Makes `new`'s send the held one that waits for its completion trial in a
/// job: nobody is reached, as for a scheduled send (D-0253). `steps` are the
/// workflow's steps before the send moved them. Gives the route's events.
fn hold_for_trial(
    new: &mut NewEnvelope,
    steps: Option<Vec<signxline_store::StepRow>>,
    now: OffsetDateTime,
) -> Result<Vec<(Effect, EnvelopeStatus)>, ApiError> {
    new.draft.route_plan.phase = signxline_core::workflow::RoutePhase::Held;
    let sent = apply(&new.draft, &Action::Send, now).map_err(transition_error)?;
    let route = match (&mut new.workflow, steps) {
        (Some(edit), Some(steps)) => {
            edit.steps = steps;
            crate::write::advance_steps(&mut edit.steps, &sent.state, now)?
        }
        _ => Vec::new(),
    };
    new.sent = Some(sent);
    new.trial_hold = true;
    Ok(route)
}

/// The account's settings and custom fields before a create, in a transaction of
/// their own. Its write reads them again.
/// The account's custom fields that a new row of `kind` gets: none for a
/// template, since `apply_to_templates` can only be false (Plan 3.5 §5.4;
/// Plan 2.1 spec §5.3). An envelope made from a template gets them when it is
/// created. The IDs given out stay, so the template's own fields keep clear of
/// the account's numbers.
fn fields_for(fields: AccountFields, kind: signxline_store::EnvelopeKind) -> AccountFields {
    if kind == signxline_store::EnvelopeKind::Template {
        AccountFields {
            rows: Vec::new(),
            ids: fields.ids,
        }
    } else {
        fields
    }
}

async fn account_rules(
    state: &ApiState,
    account: AccountId,
) -> Result<(Rules, AccountFields), ApiError> {
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let read = rules_and_fields(&mut *tx, state, account).await?;
    tx.rollback().await.map_err(store_error)?;
    Ok(read)
}

/// The argon2id hash of an access code, made on the blocking pool (D-0134).
pub(crate) async fn hash_access_code(code: Secret) -> Result<Secret, ApiError> {
    // Codes are not case-sensitive (D-0152).
    let code = Secret(code.expose().to_lowercase());
    tokio::task::spawn_blocking(move || hash_password(&code))
        .await
        .map_err(unfinished("access code hash task"))?
        .map_err(|e| ApiError::internal("access code hash", &e))
}

/// The most seconds a send may take, however many documents it converts.
const MAX_SEND_BUDGET: u64 = 120;

/// What each document to convert adds to the budget, in seconds.
const CONVERT_BUDGET: u64 = 20;

/// How long a send may convert and prepare: `api.send_budget_secs`, more for
/// each document to convert, up to [`MAX_SEND_BUDGET`] (design §6.2).
pub(crate) fn send_budget(config: &ApiConfig, to_convert: usize) -> Duration {
    let more = CONVERT_BUDGET.saturating_mul(to_convert as u64);
    Duration::from_secs(
        config
            .send_budget_secs
            .saturating_add(more)
            .min(MAX_SEND_BUDGET),
    )
}

/// Whether a document is a PDF already, so is not converted.
fn is_pdf(doc: &PreparedInput) -> bool {
    doc.file_extension == PDF
}

/// Converts the documents that are not PDFs, one after the other, within
/// [`send_budget`] of `start`. Each converted input becomes its PDF (bytes,
/// and `pdf` as its extension), so the preparation gets PDFs only. Gives the
/// new PDF of each document, `None` for one that was a PDF, and the
/// deadline, which [`prepare`] keeps to as well.
///
/// A document the converter doesn't accept (its sidecar is gone since the
/// draft was made) is `UNSUPPORTED_FILE_TYPE`, before any is converted. One
/// that fails or runs out of time is `UNABLE_TO_LOAD_DOCUMENT` with its ID.
///
/// The PDFs of an envelope keep to `api.envelope_max_bytes` together, the
/// converted ones included: a few bytes of HTML can make a PDF of many
/// megabytes. The document that goes over fails like one that can't be
/// converted.
/// A send answers with `err` either way. A job tries a temporary one again
/// and doesn't blame the document.
pub(crate) async fn convert(
    state: &ApiState,
    mut inputs: Vec<&mut PreparedInput>,
    start: Instant,
) -> Result<(Vec<Option<Bytes>>, Instant), Unconverted> {
    for doc in &inputs {
        intake::check_extension(&*state.converter, &doc.file_extension).map_err(|err| {
            Unconverted {
                err,
                temporary: false,
            }
        })?;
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
                return Err(Unconverted {
                    err: ApiError::UnableToLoadDocument { document_id },
                    temporary: e.is_temporary(),
                });
            }
        }
    }
    Ok((pdfs, deadline))
}

pub(crate) struct Unconverted {
    pub(crate) err: ApiError,
    pub(crate) temporary: bool,
}

impl From<Unconverted> for ApiError {
    fn from(e: Unconverted) -> ApiError {
        e.err
    }
}

/// Runs the preparer on the work by `deadline`, the end of the send's
/// budget ([`convert`]); running out of time is `UNABLE_TO_LOAD_DOCUMENT`
/// with the first document's ID (D-0006), unless no worker slot was free
/// then, which is [`ApiError::Busy`]; a refusal is the preparer's error.
/// A block (spec §9.2) fails at once, before the preparer runs. What it
/// gives must answer the whole work ([`check_complete`]), else `500`.
/// The work runs for `account`, whose share of the send slots it takes
/// (spec of #73, §1).
async fn prepare(
    state: &ApiState,
    account: AccountId,
    work: &PrepareWork,
    deadline: Instant,
) -> Result<Preparation, ApiError> {
    if let Some((err, _document_id)) = &work.blocked {
        return Err(err.clone());
    }
    let run = for_account(account, state.preparer.prepare(work));
    let prepared = match run_until(deadline, run).await {
        Ok(Ok(prepared)) => prepared,
        Ok(Err((err, _document_id))) => return Err(err),
        Err(OutOfTime::NoSlot) => {
            tracing::warn!("no render slot came free within a send's budget");
            return Err(ApiError::Busy);
        }
        Err(OutOfTime::Working) => {
            let document_id = work
                .documents
                .first()
                .map_or(0, |doc| doc.input.document_id);
            return Err(ApiError::UnableToLoadDocument { document_id });
        }
    };
    check_complete(work, &prepared)?;
    Ok(prepared)
}

/// Puts the blobs of the PDFs [`convert`] made, each beside its document's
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
    /// The preparation state of each document, written after the documents.
    document_preps: Vec<DocumentPrepRow>,
    recipients: Vec<RecipientRow>,
    /// Written after the recipients they belong to.
    tabs: TabWrites,
    /// The rows of a send's preparation, written after the tabs.
    preparation: Option<PreparationWrite>,
    /// Whether the `prepare_envelope` job is enqueued at version 1.
    enqueue: bool,
}

impl Rows {
    fn build(
        caller: &crate::write::Writer,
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
            brand: new.brand,
            brand_locked: new.brand_locked,
            kind: new.kind,
            id: envelope_id,
            account_id: caller.account.id,
            sender_user_id: caller.viewer.owner,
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
                    reflow: doc.reflow.clone(),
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
                delivery: r.contact.delivery(),
                access_result: None,
                phone_result: None,
                final_proof: None,
                phone: r.contact.phone.clone(),
                also: r.contact.also.clone(),
                check: r.contact.check.clone(),
                group: r.group.map(|id| signxline_store::GroupPlace {
                    id,
                    ..Default::default()
                }),
                template_required: r.template_required.filter(|_| new.template.is_some()),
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
                role_name: r.role_name.clone(),
                email_body: r.email_body.clone(),
                status: routed.status,
                sent_at: routed.status_times.sent,
                delivered_at: routed.status_times.delivered,
                completed_at: routed.status_times.completed,
                declined_at: routed.status_times.declined,
                auth_version: 1,
                link_version: 1,
                delivery_ip: None,
                signing_ip: None,
                user_agent: None,
                disclosure: None,
                decline_reason: None,
                signed_hash: None,
                host: r.host()?,
            });
        }
        // Every tab row names this envelope and one of its signers (point 6
        // of the Task 9b review: what the store does not check).
        let signer = |id: u32| {
            new.recipients
                .iter()
                .any(|r| r.recipient_id == id && r.kind == RecipientKind::Signer)
        };
        let of_this = new
            .tabs
            .tabs
            .iter()
            .all(|t| t.envelope_id == envelope_id && signer(t.recipient_id))
            && new
                .tabs
                .sources
                .iter()
                .all(|s| s.envelope_id == envelope_id && signer(s.recipient_id));
        if !of_this {
            return Err(ApiError::internal(
                "create",
                &"a tab of another envelope or recipient",
            ));
        }
        Ok(Rows {
            envelope,
            documents,
            document_preps: new.document_preps.clone(),
            recipients,
            tabs: new.tabs.clone(),
            preparation: None,
            enqueue: false,
        })
    }
}

/// The audit chain of a new envelope: `create` (with the document and
/// recipient IDs, never names or emails), then the preparation's `prepare`
/// (document IDs only) when it has one, then each audit effect of the
/// send, with the status after it.
fn audit_events(
    target: &Target<'_>,
    new: &NewEnvelope,
    received: &[Received],
    preparation: Option<&PreparationWrite>,
    route: Vec<(Effect, EnvelopeStatus)>,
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
    if let Some(used) = &new.used {
        // The templates used and the roles left out (Plan 2.1 spec §5.1).
        create.insert(
            "template_ids".to_owned(),
            ids(used.templates.iter().map(ToString::to_string).collect()),
        );
        create.insert(
            "roles_left_out".to_owned(),
            serde_json::to_string(&used.roles_left_out)
                .map_err(|e| ApiError::internal("audit", &e))?,
        );
    }
    let mut events = vec![(audit_effect(CREATE_ACTION, create), new.draft.status)];
    if let Some(details) = preparation.and_then(PreparationWrite::audit_details) {
        events.push((audit_effect(PREPARE_ACTION, details), new.draft.status));
    }
    if let Some(sent) = &new.sent {
        // `finish` enqueues the Connect effects.
        events.extend(
            sent.effects
                .iter()
                .filter(|e| !matches!(e, Effect::Connect { .. }))
                .map(|e| (e.clone(), sent.state.status)),
        );
    }
    events.extend(route);
    if new.trial_hold {
        let deferred = audit_effect(crate::complete::TRIAL_DEFERRED_ACTION, BTreeMap::new());
        events.push((deferred, EnvelopeStatus::Sent));
    }
    audit_rows(target, None, events)
}

enum CreatePass {
    Trial,
    Final(Option<i64>),
}

/// Writes every row of a new envelope in `tx`: a send's preparation after
/// its tabs and sources, a draft's prepare job before the audit events. A
/// row the store did not write (`false`) is a server fault. Returns the
/// metas the preparation took, for deletion after the commit, and the
/// preparation state, with the account's stamping and `completion_budget`.
async fn write_rows(
    tx: &mut (dyn Tx + '_),
    target: &Target<'_>,
    new: &NewEnvelope,
    rows: &mut Rows,
    pass: CreatePass,
    metas: &[&BlobMeta],
    audit: &[AuditEventRow],
) -> Result<(Vec<BlobMeta>, EnvelopePrepRow), ApiError> {
    let account = target.account().id;
    let viewer = target.viewer();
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
    let (rules, account_fields) = rules_and_fields(&mut *tx, target.state, account).await?;
    crate::phone::validate(
        rows.recipients.iter(),
        &[],
        None,
        crate::account_settings::phones(tx, target.state, account).await?,
    )?;
    crate::signing_groups::unique(rows.recipients.iter())?;
    for row in &mut rows.recipients {
        crate::signing_groups::resolve(tx, target.state, account, row, new.sent.is_some()).await?;
    }
    let account_fields = fields_for(account_fields, target.kind);
    if rows.recipients.iter().any(|r| r.client_user_id.is_some()) {
        rules.require_embedded()?;
    }
    let custom_fields = copy_fields(envelope_id, &account_fields, &new.custom_fields)?;
    if new.sent.is_some() {
        require_filled(&account_fields, &custom_fields)?;
    }
    // They may have been turned off since the fields were made.
    let sent = rows.tabs.tabs.iter().map(|t| t.tab_type);
    let sources = rows.tabs.sources.iter().map(|s| s.tab_type);
    rules.require_tabs(sent.chain(sources))?;
    rules.require_tabs(rows.preparation.iter().flat_map(|p| p.made()))?;
    let mut envelope = rows.envelope.clone();
    // Whoever may use a stored template may use its brand. Any other was chosen in the
    // request, also in an inline template, and also if it doesn't win.
    let (stored, used) = new.used.as_ref().map_or((&[][..], &[][..]), |u| {
        (&u.stored_brands[..], &u.brands[..])
    });
    let mut seen = Vec::new();
    for id in used.iter().filter_map(|t| t.0).chain(envelope.brand) {
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        if stored.contains(&id) {
            crate::brands::validate(tx, account, id).await?;
        } else {
            crate::brands::may_choose(tx, account, viewer.owner, id).await?;
        }
    }
    if envelope.brand.is_none() && new.template.is_none() {
        envelope.brand = tx
            .brand_defaults(account)
            .await
            .map_err(store_error)?
            .signing;
    }
    tx.insert_envelope(account, &envelope)
        .await
        .map_err(store_error)?;
    // The insert holds the envelope lock. Reserve before writing recipients.
    let completion_budget = match pass {
        CreatePass::Trial => None,
        CreatePass::Final(budget) => {
            if let Some(sent) = &new.sent {
                crate::limits::reserve(tx, target, &sent.state).await?;
            }
            budget
        }
    };
    let prep = EnvelopePrepRow {
        envelope_id_stamping: new.envelope_id_stamping.unwrap_or(rules.stamping),
        completion_budget,
        ..EnvelopePrepRow::default()
    };
    written(
        tx.set_envelope_prep(account, &viewer, envelope_id, &prep, target.kind)
            .await
            .map_err(store_error)?,
    )?;
    if let Some(template) = &new.template {
        let row = signxline_store::TemplateRow {
            envelope_id,
            name: template.name.clone(),
            description: template.description.clone(),
            changed_by: rows.envelope.sender_user_id,
            changed_at: rows.envelope.created_at,
            last_used_at: None,
        };
        written(
            tx.insert_template_row(account, &viewer, envelope_id, target.kind, &row)
                .await
                .map_err(store_error)?,
        )?;
    }
    // Acquire template row locks in the same order for every create.
    let templates: std::collections::BTreeSet<_> = new
        .used
        .iter()
        .flat_map(|u| &u.templates)
        .copied()
        .collect();
    for template in templates {
        // A template purged meanwhile is not written: the envelope holds
        // copies (Plan 2.1 spec §2.2).
        tx.use_template(
            account,
            &viewer,
            template,
            signxline_store::EnvelopeKind::Template,
            rows.envelope.created_at,
        )
        .await
        .map_err(store_error)?;
    }
    for meta in metas {
        tx.insert_blob_meta(meta).await.map_err(store_error)?;
    }
    for doc in &rows.documents {
        written(
            tx.insert_document(account, &viewer, envelope_id, doc, target.kind)
                .await
                .map_err(store_error)?,
        )?;
    }
    for prep in &rows.document_preps {
        written(
            tx.set_document_prep(account, &viewer, envelope_id, prep, target.kind)
                .await
                .map_err(store_error)?,
        )?;
    }
    for recipient in &rows.recipients {
        written(
            tx.insert_recipient(account, &viewer, envelope_id, recipient, target.kind)
                .await
                .map_err(store_error)?,
        )?;
    }
    // A radio group before its radios and their sources.
    for tab in &rows.tabs.tabs {
        written(
            tx.insert_tab(account, &viewer, envelope_id, tab, target.kind)
                .await
                .map_err(store_error)?,
        )?;
    }
    for source in &rows.tabs.sources {
        written(
            tx.insert_anchor_source(account, &viewer, envelope_id, source, target.kind)
                .await
                .map_err(store_error)?,
        )?;
    }
    let mut taken = Vec::new();
    if let Some(preparation) = &rows.preparation {
        taken = write_preparation(&mut *tx, account, &viewer, envelope_id, preparation).await?;
    }
    for field in &custom_fields {
        written(
            tx.insert_custom_field(account, &viewer, envelope_id, field, target.kind)
                .await
                .map_err(store_error)?,
        )?;
    }
    if rows.enqueue {
        crate::jobs::schedule_prepare(
            &mut *tx,
            account,
            envelope_id,
            rows.envelope.sender_user_id,
            rows.envelope.version,
            true,
        )
        .await
        .map_err(store_error)?;
    }
    crate::write::write_audit_rows(tx, target, audit).await?;
    if let Some(settings) = &new.notification {
        connect::store_notification(tx, target, settings).await?;
    }
    let mut policy = None;
    if new.notice.is_some() || rows.envelope.sent_at.is_some() {
        let held = new.trial_hold || new.workflow.as_ref().is_some_and(|edit| edit.held());
        let released = rows.envelope.sent_at.filter(|_| !held);
        let released = released.map(crate::write::millis);
        let defaults = &rules.notification;
        crate::notices::start_clocks(target, &mut policy, new.notice, defaults, false, released)?;
    }
    let steps = new.workflow.as_ref().map_or(&[][..], |edit| &edit.steps);
    if let Some(edit) = &new.workflow {
        let w = policy.get_or_insert_with(|| crate::notices::new_policy(target));
        edit.store(w);
        if edit.held()
            && let Some(at) = rows.envelope.sent_at
        {
            crate::workflow::arm(w, at)?;
        }
    }
    if new.trial_hold {
        let w = policy.get_or_insert_with(|| crate::notices::new_policy(target));
        let at = rows.envelope.sent_at.ok_or(ApiError::Internal)?;
        if w.armed_at.is_none() {
            crate::workflow::arm(w, at)?;
        }
        w.trial_since = Some(crate::write::millis(target.now));
    }
    if new.visibility.is_some() {
        policy
            .get_or_insert_with(|| crate::notices::new_policy(target))
            .visibility_enabled = true;
    }
    if let Some(mut w) = policy {
        if let Some(sent) = &new.sent {
            crate::write::set_phase(&mut w, steps, &sent.state)?;
        }
        if let Some(excluded) = &new.visibility {
            crate::visibility::initialize(
                tx,
                target,
                &w,
                &rows.documents,
                &rows.recipients,
                excluded,
            )
            .await?;
        } else {
            tx.put_workflow(&w).await.map_err(store_error)?;
        }
        if !steps.is_empty() {
            tx.save_steps(account, envelope_id, w.generation, steps)
                .await
                .map_err(store_error)?;
            if new.sent.is_some() {
                let mut steps = steps.to_vec();
                crate::workflow::bind(tx, target, w.generation, &mut steps).await?;
            }
        }
        if w.send_due.is_some() {
            crate::timers::set_dispatch(tx, &w).await?;
        }
        if w.trial_since.is_some() {
            crate::complete::enqueue_trial(tx, target, w.generation, None)
                .await
                .map_err(store_error)?;
        }
        crate::timers::set_delay(tx, None, Some(&w), steps).await?;
        if w.expires_at.is_some() && w.phase != "sealing" {
            crate::timers::set_expiry(tx, &w, w.expires_at).await?;
        }
    }
    Ok((taken, prep))
}

// --------------------------------------------------------------------- get

/// `Envelopes_GetEnvelope`: the envelope (spec §8.2), with what `include`
/// embeds. `include=recipients,tabs` also embeds each signer's tabs, read in
/// the same transaction; `tabs` without `recipients` embeds nothing (Plan
/// 1.4b Task 11). Its other query parameters are ignored.
pub async fn get_envelope(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    uri: axum::http::Uri,
    params: Result<RawPathParams, RawPathParamsRejection>,
    query: Result<Query<IncludeQuery>, QueryRejection>,
) -> Result<Json<EnvelopeResponse>, ApiError> {
    crate::fields::check_query(uri.query(), crate::routes::Operation::EnvelopesGetEnvelope)?;
    let envelope_id = path_envelope_id(&params)?;
    let Query(query) = query.map_err(|_| ApiError::InvalidRequestParameter)?;
    let includes = Includes::parse(query.include.as_deref());
    let with_tabs = includes.recipients && includes_tabs(query.include.as_deref());

    crate::timers::expire_for_read(&state, &caller, envelope_id).await?;
    let writer = caller.writer();
    let mut tx = crate::signing_groups::begin_observed(
        &state,
        &[Target::new(&state, &writer, envelope_id, None)],
    )
    .await?;
    let row = tx
        .get_envelope(
            caller.account.id,
            envelope_id,
            &caller.viewer,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?
        .ok_or(ApiError::EnvelopeDoesNotExist)?;
    let mut response = embedded_response(&mut *tx, &caller, &row, includes).await?;
    let policy = tx
        .workflow(caller.account.id, envelope_id)
        .await
        .map_err(store_error)?;
    if query.include.as_deref().is_some_and(|raw| {
        raw.split(',')
            .any(|v| v.trim().eq_ignore_ascii_case("workflow"))
    }) {
        let steps = tx
            .load_steps(caller.account.id, envelope_id)
            .await
            .map_err(store_error)?;
        response.workflow = crate::workflow::read(&steps, policy.as_ref())?;
    }
    if row.sender_user_id == caller.viewer.owner
        && let Some(code) = policy.and_then(|p| p.failure_code)
    {
        let shown = response
            .workflow
            .get_or_insert_with(|| serde_json::json!({}));
        shown["workflowStatus"] = serde_json::json!(code);
    }
    if with_tabs && let Some(recipients) = response.recipients.as_mut() {
        let rows = tx
            .recipients(caller.account.id, &caller.viewer, envelope_id, row.kind)
            .await
            .map_err(store_error)?;
        let (tabs, sources) =
            crate::tabs::read_all(&mut *tx, &caller, envelope_id, row.kind).await?;
        crate::tabs::embed(recipients, &rows, &tabs, &sources)?;
    }
    tx.commit().await.map_err(store_error)?;
    Ok(Json(response))
}

/// The contract's `envelope` of `row`, with its preparation state
/// (`envelopeIdStamping`, on every envelope) and what `includes` embeds read
/// in `tx`.
pub(crate) async fn embedded_response(
    tx: &mut (dyn Tx + '_),
    caller: &Caller,
    row: &EnvelopeRow,
    includes: Includes,
) -> Result<EnvelopeResponse, ApiError> {
    let account = caller.account.id;
    let viewer = caller.viewer;
    let envelope_id = row.id;
    // Every envelope row holds its preparation state, but under READ
    // COMMITTED a purge may commit after `row` was read: then the envelope
    // is gone (a list leaves it out).
    let prep = tx
        .envelope_prep(account, &viewer, envelope_id, row.kind)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::EnvelopeDoesNotExist)?;
    let recipients = if includes.recipients {
        Some(
            tx.recipients(account, &viewer, envelope_id, row.kind)
                .await
                .map_err(store_error)?,
        )
    } else {
        None
    };
    let documents = if includes.documents {
        let rows = tx
            .documents(account, &viewer, envelope_id, row.kind)
            .await
            .map_err(store_error)?;
        // Their page lists in the same transaction (Plan 1.4b Task 9c), and
        // a draft's stored preparation error on its document (Task 10).
        let pages =
            crate::documents::read_pages(&mut *tx, account, &viewer, envelope_id, &rows, row.kind)
                .await?;
        let error = crate::documents::shown_error(row, &prep);
        let mut documents = crate::documents::response_with_error(&rows, &pages, error);
        crate::documents::add_certificate(&mut *tx, row, &mut documents).await?;
        Some(documents)
    } else {
        None
    };
    let custom_fields = if includes.custom_fields {
        Some(
            tx.custom_fields(account, &viewer, envelope_id, row.kind)
                .await
                .map_err(store_error)?,
        )
    } else {
        None
    };
    envelope_response(
        row,
        &prep,
        recipients.as_deref(),
        documents,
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

/// The contract's `envelope` of `row` and its preparation state `prep`,
/// embedding what is given (the documents as answered, with their pages).
pub(crate) fn envelope_response(
    row: &EnvelopeRow,
    prep: &EnvelopePrepRow,
    recipients: Option<&[RecipientRow]>,
    documents: Option<Vec<EnvelopeDocumentResponse>>,
    custom_fields: Option<&[CustomFieldRow]>,
) -> Result<EnvelopeResponse, ApiError> {
    let uri = envelope_uri(row.id);
    Ok(EnvelopeResponse {
        workflow: None,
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
        brand_id: row.brand,
        brand_lock: row
            .brand
            .filter(|_| row.brand_locked)
            .map(|_| "true".into()),
        email_subject: row.email_subject.clone(),
        email_blurb: row.email_blurb.clone(),
        envelope_id_stamping: bool_text(prep.envelope_id_stamping),
        purge_state: row.purge_state.clone(),
        voided_reason: row.voided_reason.clone(),
        recipients_uri: format!("{uri}/recipients"),
        documents_uri: format!("{uri}/documents"),
        custom_fields_uri: format!("{uri}/custom_fields"),
        recipients: recipients
            .map(|rows| crate::recipients::response(rows, row.current_routing_order))
            .transpose()?,
        envelope_documents: documents,
        custom_fields: custom_fields.map(crate::custom_fields::response),
        envelope_uri: uri,
    })
}

// ------------------------------------------------------------------ update

/// `Envelopes_PutEnvelope`: sends, voids or resends the envelope, or changes
/// a draft's subject, blurb and `envelopeIdStamping` (module documentation).
/// Answers `200` with `envelopeUpdateSummary`.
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
    let body = Body::new(&raw, EnvelopeUpdate::CONTRACT)?;
    let ignored = crate::fields::check_update_fields_of(&body)?;
    state.ignored.note_all(caller.account.id, &ignored);
    let now = now_millis(&*state.oauth.clock);
    let update = check_update(&query, body.parse()?, now)?;
    drop(body);

    let writer = caller.writer();
    let target = Target::new(&state, &writer, envelope_id, client_ip);
    let summary = if update.action == Some(Action::Send) {
        if caller
            .permission()
            .is_some_and(|p| p < signxline_store::Permission::Send)
        {
            return Err(ApiError::UserLacksPermissions);
        }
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

enum WorkflowUpdate {
    /// With the hold that the request found first.
    Resume(OnceLock<crate::workflow::Hold>),
    Define(crate::workflow::Edit),
}

/// What an update asks for, checked as far as it can be without the
/// envelope.
struct Update {
    brand_id: Option<String>,
    brand_lock: Option<bool>,
    workflow: Option<WorkflowUpdate>,
    notice: Option<crate::notices::EffectiveNotification>,
    /// `status` `sent` or `voided`, or a resend.
    action: Option<Action>,
    /// `status` `created`: nothing changes, but the envelope must be a draft.
    expects_draft: bool,
    email_subject: Option<String>,
    email_blurb: Option<String>,
    envelope_id_stamping: Option<bool>,
}

/// `status` is `created`, `sent` or `voided`, in any case (D-0181), and goes
/// with no resend, and `allowReassign` is only `false`, as on create;
/// anything else is `INVALID_REQUEST_PARAMETER`. A missing `voidedReason` is
/// the empty one, so that the core decides, in its order, which error a void
/// gets.
fn check_update(
    query: &UpdateQuery,
    body: EnvelopeUpdate,
    now: OffsetDateTime,
) -> Result<Update, ApiError> {
    if body.allow_reassign == Some(true) {
        return Err(ApiError::InvalidRequestParameter);
    }
    check_text(body.email_subject.as_deref(), body.email_blurb.as_deref())?;
    let resend = match query.resend_envelope.as_deref() {
        None => false,
        Some(raw) if raw.eq_ignore_ascii_case("true") => true,
        Some(raw) if raw.eq_ignore_ascii_case("false") => false,
        Some(_) => return Err(ApiError::InvalidRequestParameter),
    };
    let status = body.status.map(|s| s.to_ascii_lowercase());
    let workflow = match body.workflow {
        None => None,
        Some(w) if w.resumes() && status.is_none() => Some(WorkflowUpdate::Resume(OnceLock::new())),
        Some(w) => Some(WorkflowUpdate::Define(w.edit(now)?)),
    };
    if matches!(workflow, Some(WorkflowUpdate::Define(_)))
        && (resend || status.as_deref() == Some("voided"))
    {
        return Err(ApiError::InvalidRequestParameter);
    }
    let action = match (status.as_deref(), resend) {
        (None, false) | (Some("created"), false) => None,
        (None, true) => Some(Action::Resend),
        (Some("sent"), false) => Some(Action::Send),
        (Some("voided"), false) => Some(Action::Void {
            reason: body.voided_reason.unwrap_or_default(),
        }),
        (Some(_), _) => return Err(ApiError::InvalidRequestParameter),
    };
    Ok(Update {
        notice: body
            .notification
            .map(crate::notices::resolve_notification)
            .transpose()?,
        workflow,
        action,
        expects_draft: status.is_some_and(|s| s == "created"),
        brand_id: body.brand_id,
        brand_lock: body.brand_lock,
        email_subject: body.email_subject,
        email_blurb: body.email_blurb,
        envelope_id_stamping: body.envelope_id_stamping,
    })
}

impl Update {
    /// What the update does to the envelope as it is now. A subject, blurb
    /// or `envelopeIdStamping` equal to the stored one is no edit; an edit
    /// needs a draft outside the recycle bin (D-0004) and is audited by the
    /// names of the fields, never their values (spec §8.6, §4).
    fn change(
        &self,
        fresh: &Fresh,
        now: OffsetDateTime,
    ) -> Result<Change<EnvelopeUpdateSummary>, ApiError> {
        let row = &fresh.envelope;
        let differs = |new: &Option<String>, old: &String| new.clone().filter(|n| n != old);
        let email_subject = differs(&self.email_subject, &row.email_subject);
        let email_blurb = differs(&self.email_blurb, &row.email_blurb);
        let envelope_id_stamping = self
            .envelope_id_stamping
            .filter(|&new| new != fresh.prep.envelope_id_stamping);
        let draft = row.status == EnvelopeStatus::Created;
        let notice = self.notice.filter(|n| draft || !n.neutral);
        let mut fields = Vec::new();
        let brand = crate::brands::change(row, self.brand_id.as_deref(), self.brand_lock)?;
        if brand.is_some() {
            fields.push("brandId");
        }
        if notice.is_some() {
            fields.push("notification");
        }
        if email_subject.is_some() {
            fields.push("emailSubject");
        }
        if email_blurb.is_some() {
            fields.push("emailBlurb");
        }
        if envelope_id_stamping.is_some() {
            fields.push("envelopeIdStamping");
        }

        if self.expects_draft && !draft {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        if !fields.is_empty() && crate::workflow::armed(fresh) {
            return Err(ApiError::WorkflowUpdateNotAllowed);
        }
        if !fields.is_empty() && (!draft || row.folder == Folder::RecycleBin) {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        // They get no email: without the sender's app they would be stuck.
        if draft
            && self.action == Some(Action::Send)
            && fresh.recipients.iter().any(|r| r.client_user_id.is_some())
        {
            fresh.rules()?.require_embedded()?;
        }
        let summary = EnvelopeUpdateSummary {
            envelope_id: row.id.to_string(),
        };
        let mut change = match &self.workflow {
            // With a resend this is one request, and one invitation.
            Some(WorkflowUpdate::Resume(seen)) => {
                return crate::workflow::resume_current(fresh, seen, now, summary);
            }
            Some(WorkflowUpdate::Define(edit)) => {
                let mut change = crate::workflow::define(fresh, edit)?.with(summary);
                if let Some(action) = &self.action {
                    change.take(apply(&change.state, action, now).map_err(transition_error)?);
                }
                change
            }
            None => {
                let transition = match &self.action {
                    Some(action) => fresh.sender_action(action, now).map_err(transition_error)?,
                    None => Transition {
                        state: fresh.state(),
                        effects: Vec::new(),
                    },
                };
                Change::new(transition, summary)
            }
        };
        change.notice = notice;
        change.resend = self.action == Some(Action::Resend);
        if !fields.is_empty() {
            let details = BTreeMap::from([("fields".to_owned(), fields.join(","))]);
            // Before the action, so with the status before it.
            change
                .events
                .insert(0, (audit_effect(UPDATE_ACTION, details), row.status));
            change.brand = brand;
            change.email_subject = email_subject;
            change.email_blurb = email_blurb;
            change.envelope_id_stamping = envelope_id_stamping;
        }
        Ok(change)
    }
}

/// What a preparation of a draft reads of it (Task 9c's brief point 6), in
/// one transaction that ends before [`Gathered::read`] returns: the
/// envelope as [`Fresh`] reads it, its documents' blob metas, its tabs and
/// anchor sources, its documents' preparation state, their stored pages and
/// the metas of their working copies. A send and the prepare job (Plan 1.4b
/// Task 10) read the same, so that what counts as prepared is decided in
/// one place ([`Gathered::documents`]).
pub(crate) struct Gathered {
    pub(crate) frozen: bool,
    pub(crate) fresh: Fresh,
    /// The blob meta of each document of `fresh`, in its order.
    metas: Vec<Option<BlobMeta>>,
    pub(crate) tabs: Vec<TabRow>,
    pub(crate) sources: Vec<AnchorSourceRow>,
    pub(crate) preps: Vec<DocumentPrepRow>,
    /// Each document's stored pages (empty when it has none).
    pub(crate) pages: BTreeMap<u32, Vec<PageRow>>,
    /// The meta of each working copy, by document (`None`: no `blob` row).
    working: BTreeMap<u32, Option<BlobMeta>>,
}

/// One document of a [`Gathered`] envelope as its preparation takes it:
/// its [`DocumentWork`] but the bytes, and the blob to read them from.
pub(crate) struct DocumentPlan {
    document_id: u32,
    file_extension: String,
    pub(crate) transform: bool,
    assign_to: Option<u32>,
    pub(crate) prepared: bool,
    pages: Option<Vec<PageBox>>,
    /// The blob the work reads: the working copy, else the original.
    /// `None` when its `blob` row is missing.
    pub(crate) source: Option<BlobMeta>,
}

impl DocumentPlan {
    /// The work of this document with the bytes of its `source`.
    pub(crate) fn work(self, bytes: Bytes) -> DocumentWork {
        DocumentWork {
            input: PreparedInput {
                document_id: self.document_id,
                file_extension: self.file_extension,
                bytes,
            },
            transform: self.transform,
            assign_to: self.assign_to,
            prepared: self.prepared,
            pages: self.pages,
        }
    }
}

/// A converted working copy depends on the original and conversion options.
pub(crate) fn preparation_build(
    state: &ApiState,
    doc: &DocumentRow,
    prep: &DocumentPrepRow,
) -> String {
    use sha2::{Digest, Sha256};
    if doc.file_extension == PDF {
        return state.build.as_str().to_owned();
    }
    let mut hash = Sha256::new();
    hash.update(doc.sha256);
    hash.update(doc.blob_id.to_string());
    hash.update(format!(
        "{:?}",
        (
            doc.file_extension.as_str(),
            prep.transform_pdf_fields,
            prep.assign_tabs_to_recipient_id,
            state.converter.identity(),
            state.config.envelope_max_bytes
        )
    ));
    use base64::Engine;
    format!(
        "{}:{}",
        state.build.as_str(),
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hash.finalize())
    )
}

/// Whether a document's working copy can be shown, downloaded and sent as it
/// is: the copy and its whole page list are stored, and on a draft this
/// build made them from this source with these options.
pub(crate) fn is_prepared(
    state: &ApiState,
    draft: bool,
    doc: &DocumentRow,
    prep: &DocumentPrepRow,
    pages: &[PageRow],
    copy: bool,
) -> bool {
    copy && prep.working_blob_id.is_some()
        && !pages.is_empty()
        && prep.page_count == u32::try_from(pages.len()).ok()
        && pages.iter().zip(1..).all(|(row, n)| row.page == n)
        && (!draft
            || prep.omitted_files.is_some()
                && prep.prepared_build.as_deref()
                    == Some(preparation_build(state, doc, prep).as_str()))
}

/// [`is_prepared`], with the pages and the copy read in `tx`.
pub(crate) async fn read_prepared(
    tx: &mut (dyn Tx + '_),
    state: &ApiState,
    viewer: &signxline_store::Viewer,
    envelope: &EnvelopeRow,
    doc: &DocumentRow,
    prep: &DocumentPrepRow,
) -> Result<bool, ApiError> {
    let Some(blob) = prep.working_blob_id else {
        return Ok(false);
    };
    let account = envelope.account_id;
    let pages = tx
        .pages(account, viewer, envelope.id, doc.document_id, envelope.kind)
        .await
        .map_err(store_error)?;
    let copy = tx
        .get_blob_meta(account, blob)
        .await
        .map_err(store_error)?
        .is_some();
    let draft = envelope.status == EnvelopeStatus::Created;
    Ok(is_prepared(state, draft, doc, prep, &pages, copy))
}

impl Gathered {
    /// Reads the target in a transaction of its own. One its writer may not
    /// see is `ENVELOPE_DOES_NOT_EXIST` ([`Fresh::read`]).
    pub(crate) async fn read(target: &Target<'_>) -> Result<Gathered, ApiError> {
        for _ in 0..crate::write::ATTEMPTS {
            if let Some(rows) = Self::read_once(target).await? {
                return Ok(rows);
            }
        }
        Err(ApiError::Busy)
    }

    /// Only reads, so it takes no write lock (#118).
    async fn read_once(target: &Target<'_>) -> Result<Option<Self>, ApiError> {
        let mut tx = target.state.store.begin_read().await.map_err(store_error)?;
        let rows = Self::read_in(&mut *tx, target).await?;
        tx.rollback().await.map_err(store_error)?;
        Ok(rows)
    }
    pub(crate) async fn read_in(
        tx: &mut dyn Tx,
        target: &Target<'_>,
    ) -> Result<Option<Self>, ApiError> {
        let account = target.account().id;
        let viewer = target.viewer();
        let envelope_id = target.envelope_id;

        let fresh = Fresh::read(tx, target).await?;
        let mut metas = Vec::with_capacity(fresh.documents.len());
        for doc in &fresh.documents {
            metas.push(
                tx.get_blob_meta(account, doc.blob_id)
                    .await
                    .map_err(store_error)?,
            );
        }
        let tabs = tx
            .tabs(
                account,
                &viewer,
                envelope_id,
                target.kind,
                &TabFilter::default(),
            )
            .await
            .map_err(store_error)?;
        let sources = tx
            .anchor_sources(account, &viewer, envelope_id, target.kind)
            .await
            .map_err(store_error)?;
        let preps = tx
            .document_preps(account, &viewer, envelope_id, target.kind)
            .await
            .map_err(store_error)?;
        let mut pages: BTreeMap<u32, Vec<PageRow>> = BTreeMap::new();
        let mut working: BTreeMap<u32, Option<BlobMeta>> = BTreeMap::new();
        for doc in &fresh.documents {
            let rows = tx
                .pages(account, &viewer, envelope_id, doc.document_id, target.kind)
                .await
                .map_err(store_error)?;
            pages.insert(doc.document_id, rows);
            let copy = preps
                .iter()
                .find(|p| p.document_id == doc.document_id)
                .and_then(|p| p.working_blob_id);
            if let Some(id) = copy {
                let meta = tx.get_blob_meta(account, id).await.map_err(store_error)?;
                working.insert(doc.document_id, meta);
            }
        }
        // Under READ COMMITTED the placements can be newer than the draft.
        let (row, generation) = tx
            .versioned_envelope(account, envelope_id, &viewer, target.kind)
            .await
            .map_err(store_error)?
            .ok_or_else(|| target.missing())?;

        if row.version != fresh.envelope.version
            || generation != fresh.workflow.as_ref().map_or(0, |w| w.generation)
        {
            return Ok(None);
        }
        let frozen = fresh.envelope.status == EnvelopeStatus::Created
            && tx
                .bulk_frozen(account, envelope_id)
                .await
                .map_err(store_error)?;
        Ok(Some(Gathered {
            frozen,
            fresh,
            metas,
            tabs,
            sources,
            preps,
            pages,
            working,
        }))
    }

    /// Use the same working copies for display, preparation and send.
    pub(crate) fn documents(&self, state: &ApiState) -> Vec<DocumentPlan> {
        let fresh = &self.fresh;
        let mut plans = Vec::with_capacity(fresh.documents.len());
        let prep_of = |doc: &DocumentRow| {
            let mut preps = self.preps.iter();
            preps.find(|p| p.document_id == doc.document_id)
        };
        let copy_of = |doc: &DocumentRow| {
            let copy = self.working.get(&doc.document_id);
            copy.and_then(Option::as_ref)
        };
        let ready = |doc: &DocumentRow| {
            let pages = self.pages.get(&doc.document_id);
            let pages = pages.map_or(&[][..], Vec::as_slice);
            let draft = fresh.envelope.status == EnvelopeStatus::Created;
            prep_of(doc)
                .is_some_and(|p| is_prepared(state, draft, doc, p, pages, copy_of(doc).is_some()))
        };
        // A document that was added later can leave too little room for a stored
        // conversion. That one doesn't count then, and `convert` refuses its
        // document. The others stay as they are.
        let size = |doc: &DocumentRow| match copy_of(doc) {
            Some(copy) if ready(doc) => copy.size,
            _ => doc.size,
        };
        let is_pdf = |doc: &&DocumentRow| doc.file_extension == PDF;
        let given = fresh.documents.iter().filter(is_pdf).map(size);
        let given = given.fold(0, u64::saturating_add);
        let mut left = state.config.envelope_max_bytes.saturating_sub(given);
        for (doc, meta) in fresh.documents.iter().zip(&self.metas) {
            // `transformPdfFields` is the document's own (spec §7.1): the
            // create and `PUT …/documents` store it in its preparation
            // state. Only a document without that state takes the
            // envelope's flag (fail closed), as in `create_work`.
            let prep = prep_of(doc);
            let transform = prep.map_or(fresh.envelope.transform_pdf_fields, |p| {
                p.transform_pdf_fields
            });
            let stored = self
                .pages
                .get(&doc.document_id)
                .map_or(&[][..], Vec::as_slice);
            let mut prepared = ready(doc);
            if prepared && !is_pdf(&doc) {
                match left.checked_sub(size(doc)) {
                    Some(rest) => left = rest,
                    None => prepared = false,
                }
            }
            let source = match self.working.get(&doc.document_id) {
                None => meta.clone(),
                Some(_) if !prepared => meta.clone(),
                Some(Some(copy)) => Some(copy.clone()),
                Some(None) => None,
            };
            plans.push(DocumentPlan {
                document_id: doc.document_id,
                file_extension: if prepared {
                    PDF.to_owned()
                } else {
                    doc.file_extension.clone()
                },
                transform,
                assign_to: prep.and_then(|p| p.assign_tabs_to_recipient_id),
                prepared,
                pages: prepared.then(|| {
                    stored
                        .iter()
                        .map(|p| PageBox {
                            number: p.page,
                            width: p.width,
                            height: p.height,
                            rotation: p.rotation,
                        })
                        .collect()
                }),
                source,
            });
        }
        plans
    }

    /// The recipients as the work names them.
    pub(crate) fn recipients(&self) -> Vec<RecipientRef> {
        self.fresh
            .recipients
            .iter()
            .map(|r| RecipientRef {
                recipient_id: r.recipient_id,
                signer: r.kind == RecipientKind::Signer,
                routing_order: r.routing_order,
            })
            .collect()
    }
}

fn sending(target: &Target<'_>) -> Result<Update, ApiError> {
    check_update(
        &UpdateQuery::default(),
        EnvelopeUpdate {
            status: Some("sent".into()),
            ..Default::default()
        },
        target.now,
    )
}

pub(crate) async fn dispatch_child(target: &Target<'_>) -> Result<(), ApiError> {
    send_draft(target, &sending(target)?).await.map(|_| ())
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
        match Box::pin(send_once(target, update, start, None)).await {
            Err(WriteError::Lost) => {}
            done => return done.map_err(ApiError::from),
        }
    }
    Err(ApiError::EnvelopeInvalidStatus)
}

/// Sends a draft that still has this version, once. A guard of its writer has
/// the last word.
pub(crate) async fn send_checked(
    target: &Target<'_>,
    version: u64,
) -> Result<EnvelopeUpdateSummary, WriteError> {
    let update = sending(target)?;
    send_once(target, &update, Instant::now(), Some(version)).await
}

async fn prepare_send(
    target: &Target<'_>,
    gathered: &Gathered,
    start: Instant,
) -> Result<(PrepareWork, Preparation, Vec<Option<Bytes>>, Instant), WriteError> {
    let state = target.state;
    let account = target.account();
    let fresh = &gathered.fresh;
    let version = fresh.envelope.version;
    let plans = gathered.documents(state);
    let mut documents = Vec::with_capacity(plans.len());
    for plan in plans {
        let Some(source) = &plan.source else {
            return Err(unreadable(target, version, &"a document has no blob row").await);
        };
        let bytes = match state.blobs.get(account, source).await {
            Ok(bytes) => bytes,
            Err(e) => return Err(unreadable(target, version, &e).await),
        };
        documents.push(plan.work(Bytes::from(bytes)));
    }
    let recipients = gathered.recipients();
    let blocked = fresh.prep.preparation_blocked.then(|| {
        let document_id = fresh.prep.preparation_error.as_ref().map_or_else(
            || fresh.documents.first().map_or(0, |d| d.document_id),
            |(_, id)| *id,
        );
        (invalid_on(document_id), document_id)
    });
    // A block fails at once, before anything is converted (spec §9.2).
    if let Some((err, _document_id)) = &blocked {
        return Err(err.clone().into());
    }
    let inputs = documents.iter_mut().map(|doc| &mut doc.input).collect();
    let (mut pdfs, deadline) = convert(state, inputs, start)
        .await
        .map_err(ApiError::from)?;
    // A sent document keeps its original beside the PDF even on a cache hit.
    for ((pdf, doc), row) in pdfs.iter_mut().zip(&documents).zip(&fresh.documents) {
        if doc.prepared && row.file_extension != PDF {
            *pdf = Some(doc.input.bytes.clone());
        }
    }
    let work = build_work(
        PrepareMode::Send,
        documents,
        &gathered.tabs,
        &gathered.sources,
        recipients,
        fresh.rules()?.tabs,
        blocked,
    );
    let prepared = prepare(state, account.id, &work, deadline).await?;
    Ok((work, prepared, pdfs, deadline))
}

/// Use the send's conversion and placement rules without storing preview files.
pub(crate) async fn preview(
    target: &Target<'_>,
    gathered: &Gathered,
) -> Result<PreparationWrite, ApiError> {
    let (work, mut prepared, _, _) = prepare_send(target, gathered, Instant::now()).await?;
    for (_, copy) in &mut prepared.working_copies {
        *copy = None;
    }
    let input = WriteInput {
        envelope_id: target.envelope_id,
        build: &target.state.build,
        preps: &gathered.preps,
        tabs: &gathered.tabs,
        sources: &gathered.sources,
        working: &[],
    };
    plan_write(&input, &work, &prepared).map_err(|(error, _)| error)
}

fn incomplete_role(role: &Option<String>, name: &str, email: &str, email_optional: bool) -> bool {
    role.is_some() && (name.trim().is_empty() || (!email_optional && email.is_empty()))
}

fn require_ordinary_send<'a>(
    mut fields: impl Iterator<Item = &'a str>,
    incomplete: bool,
) -> Result<(), ApiError> {
    if fields.any(|n| n.eq_ignore_ascii_case("mailingListId")) {
        return Err(ApiError::NotImplementedInThisRelease {
            field: "mailingListId",
        });
    }
    if incomplete {
        return Err(ApiError::EnvelopeIsIncomplete);
    }
    Ok(())
}

/// One run of a send: reads the envelope and its documents, refuses what
/// cannot be sent before anything is prepared, prepares the documents with no
/// transaction open, then writes if the envelope has not changed since. The
/// write has the time after the preparation.
async fn send_once(
    target: &Target<'_>,
    update: &Update,
    start: Instant,
    expected: Option<u64>,
) -> Result<EnvelopeUpdateSummary, WriteError> {
    let state = target.state;
    let account = target.account();
    let envelope_id = target.envelope_id;
    let gathered = Gathered::read(target).await?;
    if gathered.frozen && !target.writer.bulk {
        return Err(ApiError::EnvelopeInvalidStatus.into());
    }
    let fresh = &gathered.fresh;
    let version = fresh.envelope.version;
    if expected.is_some_and(|v| v != version) {
        return Err(WriteError::Lost);
    }
    let slot = crate::workflow::open_slot(&fresh.steps)?;
    require_ordinary_send(
        fresh.custom_fields.iter().map(|f| f.name.as_str()),
        fresh.recipients.iter().any(|r| r.incomplete_role(slot)),
    )?;
    require_filled(fresh.account_fields()?, &fresh.custom_fields)?;
    update.change(fresh, target.now)?;

    let (work, prepared, pdfs, deadline) = Box::pin(prepare_send(target, &gathered, start)).await?;
    let pdfs = put_pdfs(state, account, pdfs).await?;
    let copies = match crate::prepare::put_working_copies(state, account, &prepared).await {
        Ok(copies) => copies,
        Err(err) => {
            discard_pdfs(state, pdfs).await;
            return Err(err.into());
        }
    };
    let input = WriteInput {
        envelope_id,
        build: &state.build,
        preps: &gathered.preps,
        tabs: &gathered.tabs,
        sources: &gathered.sources,
        working: &copies,
    };
    let preparation = match plan_write(&input, &work, &prepared) {
        Ok(write) => write,
        Err((err, _document_id)) => {
            discard_working(state, &copies).await;
            discard_pdfs(state, pdfs).await;
            return Err(err.into());
        }
    };
    // Their files are stored, and the send may wait long for its trial.
    drop((work, prepared));

    // Preparation may take long: the envelope is sent now, not when the
    // request came in.
    let write = Target {
        kind: target.kind,
        state,
        writer: target.writer,
        envelope_id,
        now: now_millis(&*state.oauth.clock),
        client_ip: target.client_ip.clone(),
    };
    // The version is that of `fresh`, so its documents are the ones converted.
    let written = write_envelope(&write, Retry::Never { version }, |fresh: &Fresh| {
        fresh.rules()?.require_tabs(preparation.made())?;
        require_filled(fresh.account_fields()?, &fresh.custom_fields)?;
        let mut change = update.change(fresh, write.now)?;
        for (doc, pdf) in fresh.documents.iter().zip(&pdfs) {
            if let Some(pdf) = pdf {
                change.documents.push(DocumentWrite::Convert {
                    row: converted_row(doc.clone(), pdf),
                    meta: Box::new(pdf.clone()),
                });
            }
        }
        change.deadline = Some(deadline);
        change.add_preparation(preparation.clone(), fresh.envelope.status);
        Ok(change)
    })
    .await;
    if let Err(
        WriteError::Lost
        | WriteError::SessionOver
        | WriteError::Barred(_)
        | WriteError::Refused(_)
        | WriteError::Stopped,
    ) = &written
    {
        discard_working(state, &copies).await;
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

pub(crate) async fn create_staged(
    tx: &mut dyn Tx,
    target: &Target<'_>,
    file: signxline_store::ConsoleUpload,
) -> Result<(), ApiError> {
    let doc = Received {
        document_id: 1,
        name: file.name.clone(),
        file_extension: file.extension,
        order: 1,
        transform_pdf_fields: false,
        bytes: Bytes::new(),
        html: None,
        reflow: None,
    };
    let new = NewEnvelope {
        brand: None,
        brand_locked: false,
        workflow: None,
        notice: None,
        visibility: None,
        deadline: None,
        envelope_id: target.envelope_id,
        now: target.now,
        client_ip: None,
        email_subject: file.name,
        email_blurb: String::new(),
        transform_pdf_fields: false,
        envelope_id_stamping: None,
        switches: TabSwitches::ON,
        recipients: vec![],
        custom_fields: vec![],
        document_preps: vec![document_prep(1, false, None)],
        tabs: TabWrites::default(),
        notification: None,
        preparation: None,
        draft: EnvelopeState::draft(true, vec![]),
        sent: None,
        trial_hold: false,
        kind: signxline_store::EnvelopeKind::Envelope,
        template: None,
        used: None,
    };
    let received = [doc];
    let mut rows = Rows::build(
        target.writer,
        target.envelope_id,
        &new,
        &received,
        &[file.meta],
        &[None],
        vec![],
    )?;
    rows.enqueue = true;
    let audit = audit_events(target, &new, &received, None, vec![])?;
    // Staging already inserted the blob metadata.
    write_rows(
        tx,
        target,
        &new,
        &mut rows,
        CreatePass::Final(None),
        &[],
        &audit,
    )
    .await?;
    commit_route(tx, target, None, &rows.envelope, &new.draft, false, &[])
        .await
        .map(|_| ())
}

pub(crate) fn draft_text(
    fresh: &Fresh,
    brand_id: Option<String>,
    email_subject: Option<String>,
    email_blurb: Option<String>,
    now: OffsetDateTime,
) -> Result<Change<()>, ApiError> {
    fresh.check_open()?;
    Update {
        brand_id,
        brand_lock: None,
        workflow: None,
        notice: None,
        action: None,
        expects_draft: true,
        email_subject,
        email_blurb,
        envelope_id_stamping: None,
    }
    .change(fresh, now)
    .map(|c| c.with(()))
}

#[cfg(test)]
mod tests {
    use signxline_core::envelope::TransitionError;

    use super::{Bytes, Received, release_uploads, send_budget, transition_error};
    use crate::config::ApiConfig;
    use crate::error::ApiError;

    /// A database that stayed busy is `503` with `Retry-After`; other faults
    /// stay `500` (#118).
    #[test]
    fn a_busy_store_is_503() {
        use axum::response::IntoResponse;
        use signxline_store::StoreError;
        let busy = super::store_error(StoreError::Busy("database is locked".into()));
        assert_eq!(busy, ApiError::Busy);
        let r = busy.into_response();
        assert_eq!(r.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(r.headers()[axum::http::header::RETRY_AFTER], "5");
        let other = super::store_error(StoreError::Db("disk I/O error".into()));
        assert_eq!(other, ApiError::Internal);
    }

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

    #[test]
    fn trial_wait_keeps_only_upload_metadata() {
        let bytes = Bytes::from(vec![1; 256]);
        let mut docs = [Received {
            document_id: 1,
            name: "a".into(),
            file_extension: "pdf".into(),
            order: 1,
            transform_pdf_fields: false,
            bytes: bytes.clone(),
            html: None,
            reflow: None,
        }];
        release_uploads(&mut docs);
        assert!(bytes.is_unique());
        assert_eq!(docs[0].document_id, 1);
    }
}
