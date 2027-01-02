use super::*;
use crate::notices::{Notice, effective};
use crate::{
    download as files,
    model::date_time,
    write::{Fresh, Target, Writer},
};
use serde::Deserialize;
use signxline_core::audit::Actor;

#[derive(Clone, Copy, PartialEq, Deserialize)]
pub(super) struct Id {
    pub(super) id: EnvelopeId,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
pub(super) struct FileKey {
    pub(super) id: EnvelopeId,
    pub(super) file: files::ConsoleFile,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Snapshot {
    allow_sms_delivery: bool,
    allow_whatsapp_delivery: bool,
    allow_phone_authentication: bool,
    #[serde(serialize_with = "serialize_version")]
    pub(super) version: u64,
    pub(super) revision: String,
    locks: Vec<revision::Lock>,
    id: EnvelopeId,
    owner: UserId,
    status: &'static str,
    folder: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    purge_at: Option<String>,
    brand: Option<serde_json::Value>,
    brand_lock: bool,
    brands: Vec<serde_json::Value>,
    subject: String,
    message: String,
    pub(super) rights: Vec<&'static str>,
    turns: Vec<Turn>,
    completion: &'static str,
    files: Vec<FileInfo>,
    documents: Vec<preparation::DocumentInfo>,
    dependencies: Vec<dependencies::Dependency>,
    people: Vec<people::Person>,
    held: Vec<dependencies::Dependency>,
    fields: Vec<fields::FieldInfo>,
    field_types: Vec<fields::FieldType>,
    missing: Vec<pages::Missing>,
    notice: Notice,
    defaults: Notice,
    workflow: workflow::WorkflowInfo,
}
#[derive(Serialize)]
struct Turn {
    order: u32,
    name: String,
    state: &'static str,
}
#[derive(Serialize)]
struct FileInfo {
    id: String,
    name: String,
    kind: &'static str,
    signed: bool,
}
#[derive(Serialize)]
pub(super) struct History {
    version: String,
    events: Vec<EventInfo>,
}
#[derive(Serialize)]
struct EventInfo {
    at: String,
    kind: String,
    actor: String,
}

pub(super) async fn open(
    ctx: &mut Context<'_>,
    operation: Operation,
    id: EnvelopeId,
) -> Result<Writer, ApiError> {
    ctx.access.envelope = Some(id);
    let auth = policy::authorize_console(
        ctx,
        Resource {
            operation,
            envelope_id: Some(id),
        },
    )
    .await?;
    let account = auth.account.ok_or(ApiError::UserLacksPermissions)?;
    let user = ctx
        .tx
        .get_user(auth.viewer.actor)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::UserAuthenticationFailed)?;
    let mut writer = Writer::user(account, auth.viewer, user.name);
    // A download is recorded, and whoever may read may download.
    writer.check = Some(operation.check());
    Ok(writer)
}

pub(super) fn purge_at(
    state: &ApiState,
    row: &signxline_store::EnvelopeRow,
) -> Result<Option<String>, ApiError> {
    use crate::jobs;
    if row.status != signxline_core::envelope::EnvelopeStatus::Created
        || row.folder != Folder::RecycleBin
    {
        return Ok(None);
    }
    let deleted = row.deleted_at.ok_or(ApiError::Internal)?;
    let due = jobs::purge_at(deleted, jobs::draft_retention(&state.config)).map_err(store_error)?;
    date_time(due).map(Some)
}

pub(super) async fn snapshot(ctx: &mut Context<'_>, input: Id) -> Result<Snapshot, ApiError> {
    let id = input.id;
    let writer = open(ctx, Operation::Snapshot(input), id).await?;
    let target = Target::new(ctx.state, &writer, id, None);
    crate::signing_groups::observe(ctx.tx, &target).await?;
    let gathered = crate::envelopes::Gathered::read_in(ctx.tx, &target)
        .await?
        .ok_or(ApiError::Busy)?;
    let job = preparation::job(ctx.tx, &gathered.fresh.envelope).await?;
    let documents = preparation::preparation(ctx.state, &gathered, job.as_deref());
    let dependencies = dependencies::dependencies(&gathered, &documents)?;
    let people = people::people(&gathered.fresh);
    let fixed = people::fixed(&gathered.fresh);
    let held = people::held(&gathered);
    let fields = fields::fields(&gathered);
    let missing = pages::missing(&gathered);
    let mut fresh = gathered.fresh;
    let rules = fresh.rules()?;
    let field_types = fields::field_types(rules.tabs);
    let defaults = effective(None, &rules.notification, false)?.into();
    let sent = fresh.envelope.sent_at.is_some();
    let notice = effective(fresh.workflow.as_ref(), &rules.notification, sent)?.into();
    let workflow = workflow::workflow_info(ctx, &fresh).await?;
    let signed = !files::evidence(ctx.tx, &fresh).await?.is_empty();
    let completion = crate::complete::progress(ctx.tx, &fresh).await?;
    if !signed {
        files::console_copies(ctx.tx, &target, &mut fresh).await?;
    }
    let mut files = Vec::new();
    for d in &fresh.documents {
        if !signed && files::needs_pdf(d) {
            continue;
        }
        files.push(FileInfo {
            id: d.document_id.to_string(),
            name: files::safe(&d.name, d.document_id, true),
            kind: "document",
            signed,
        });
    }
    if signed
        || (!files.is_empty()
            && fresh
                .documents
                .iter()
                .all(|d| d.file_extension.eq_ignore_ascii_case("pdf")))
    {
        files.push(FileInfo {
            id: "combined".into(),
            name: "combined.pdf".into(),
            kind: "combined",
            signed,
        });
    }
    if signed {
        files.push(FileInfo {
            id: "certificate".into(),
            name: "certificate.pdf".into(),
            kind: "certificate",
            signed,
        });
    }
    let mut rights = vec!["history"];
    if !files.is_empty() {
        rights.push("download");
    }
    use signxline_core::{
        envelope::{EnvelopeStatus, RecipientStatus as R},
        workflow::{RoutePhase, next_order},
    };
    let editable = fresh.check_documents_open().is_ok() && !crate::workflow::armed(&fresh);
    let unknown = crate::workflow::unknown(&fresh);
    let revision = revision::current(ctx, &writer, id).await?;
    let mut locks = Vec::new();
    if unknown {
        locks.push(revision::Lock {
            kind: "envelope",
            id,
            reason: "unknown",
        });
    }
    if ctx
        .tx
        .bulk_frozen(writer.account.id, id)
        .await
        .map_err(store_error)?
    {
        locks.push(revision::Lock {
            kind: "envelope",
            id,
            reason: "bulk",
        });
    } else if fresh.envelope.folder == Folder::RecycleBin {
        rights.push("restore");
    } else if crate::folders::move_transition(&fresh, Folder::RecycleBin, ctx.now).is_ok() {
        rights.push("move");
    }
    let state = fresh.state();
    let next = next_order(&state);
    let mut turns: Vec<_> = fresh
        .recipients
        .into_iter()
        .map(|r| Turn {
            order: r.routing_order,
            name: r.person().name.to_owned(),
            state: match r.status {
                _ if state.route_plan.skipped.contains(&r.recipient_id) => "skipped",
                R::Completed => "done",
                R::Declined => "declined",
                _ if !r.kind.can_act() && r.status != R::Created => "done",
                _ if state.route_plan.phase != RoutePhase::Routing
                    && (state.status.is_open() || state.status == EnvelopeStatus::Created) =>
                {
                    "held"
                }
                _ if state.status == EnvelopeStatus::Created => "pending",
                _ if !state.status.is_open() => "stopped",
                _ if r.kind.can_act() && next == Some(r.routing_order) => "active",
                _ => "waiting",
            },
        })
        .collect();
    turns.sort_by_key(|t| t.order);
    let row = fresh.envelope;
    if editable && locks.is_empty() {
        rights.extend_from_slice(permissions::EDIT);
    } else if row.status.is_open() && locks.is_empty() {
        if !fixed && people.iter().any(|p| !p.locked) {
            rights.push("correct");
        }
        rights.extend(["resend", "void"]);
    }
    if row.status == EnvelopeStatus::Created
        && rights.contains(&"move")
        && !ctx.entry.allows("move")
    {
        rights.push("discard")
    }
    rights.retain(|r| ctx.entry.allows(r) && permissions::offered(ctx.rights, r));
    let phones = crate::account_settings::phones(ctx.tx, ctx.state, row.account_id).await?;
    let mut brands = Vec::new();
    let mut brand = None;
    if rights.contains(&"messages") {
        let closed = crate::brands::closed(ctx.tx, row.account_id, writer.viewer.owner).await?;
        for b in ctx.tx.brands(row.account_id).await.map_err(store_error)? {
            let choice = serde_json::json!({"id":b.id,"name":b.name});
            if Some(b.id) == row.brand {
                brand = Some(choice.clone());
            } else if closed.contains(&b.id) {
                continue;
            }
            brands.push(choice);
        }
    }
    Ok(Snapshot {
        brand_lock: brand.is_some() && row.brand_locked,
        brand,
        brands,
        allow_sms_delivery: phones.sms,
        allow_whatsapp_delivery: phones.whatsapp,
        allow_phone_authentication: phones.check,
        version: row.version,
        revision,
        locks,
        id,
        owner: row.sender_user_id,
        status: row.status.as_str(),
        folder: row.folder.as_str(),
        purge_at: purge_at(ctx.state, &row)?,
        subject: row.email_subject,
        message: row.email_blurb,
        rights,
        turns,
        completion,
        files,
        documents,
        dependencies,
        people,
        held,
        fields,
        field_types,
        missing,
        notice,
        defaults,
        workflow,
    })
}

pub(super) async fn history(ctx: &mut Context<'_>, input: Id) -> Result<History, ApiError> {
    let writer = open(ctx, Operation::History(input), input.id).await?;
    crate::signing_groups::observe(ctx.tx, &Target::new(ctx.state, &writer, input.id, None))
        .await?;
    let rows = ctx
        .tx
        .audit_events(
            writer.account.id,
            &writer.viewer,
            input.id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?;
    crate::audit::check_chain(input.id, &rows)?;
    let mut events = Vec::new();
    for row in rows {
        let r = row.record;
        events.push(EventInfo {
            at: date_time(r.at)?,
            kind: if crate::audit::phone_event(&r.action, &r.details).is_some() {
                crate::audit::message(&r.action, &r.details)
            } else {
                r.action
            },
            actor: match r.actor {
                Actor::User { name, .. } | Actor::Recipient { name, .. } => name,
                Actor::System => "System".into(),
            },
        });
    }
    let version = ctx
        .tx
        .get_envelope(
            writer.account.id,
            input.id,
            &writer.viewer,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?
        .ok_or(ApiError::EnvelopeDoesNotExist)?
        .version
        .to_string();
    Ok(History { version, events })
}

pub(super) async fn download(
    ctx: &mut Context<'_>,
    input: FileKey,
) -> Result<(Writer, Fresh), ApiError> {
    let writer = open(ctx, Operation::Download(input), input.id).await?;
    let target = Target::new(ctx.state, &writer, input.id, None);
    let fresh = Fresh::read(ctx.tx, &target).await?;
    let file = match input.file {
        files::ConsoleFile::Document(n) => n.to_string(),
        files::ConsoleFile::Certificate => "certificate".into(),
        files::ConsoleFile::Combined => "combined".into(),
    };
    ctx.access.owner = Some(fresh.envelope.sender_user_id);
    ctx.access.version = Some(fresh.envelope.version);
    ctx.access.affected_ids.push(file);
    Ok((writer, fresh))
}
fn serialize_version<S: serde::Serializer>(version: &u64, s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(version)
}
