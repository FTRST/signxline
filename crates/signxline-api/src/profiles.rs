//! Account permission profiles. The setting table also limits what GET exposes.
use crate::{
    account_settings::body_of,
    envelopes::{PathParams, client_ip, now_millis, path_param, store_error},
    error::ApiError,
    guard::Caller,
    json::parse_json,
    names,
    state::ApiState,
};
use ApiError::InvalidRequestParameter as Invalid;
use axum::{
    Json,
    extract::{Query, Request, State, rejection::QueryRejection},
    http::StatusCode,
};
use serde_json::{Value, json};
use signxline_core::rights::{Builtin, ProfileSettings, Right};
use signxline_store::{AccountChange, PermissionProfile};
use std::sync::Arc;

#[derive(PartialEq, Debug)]
enum Class {
    Enforced,
    Kept,
    Unavailable,
}

use Class::*;
enum Kind {
    Flag,
    Experience,
    Choice(&'static [&'static str]),
    Text,
    Unsupported,
}

use Kind::*;
const SETTINGS: &[(&str, Class, Kind)] = &[
    ("accountAgreementsAccessType", Unavailable, Unsupported),
    ("accountManagementGranular", Unavailable, Unsupported),
    ("allowAccountManagement", Enforced, Flag),
    ("allowApiAccess", Enforced, Flag),
    ("allowApiAccessToAccount", Enforced, Flag),
    ("allowApiSendingOnBehalfOfOthers", Enforced, Flag),
    ("allowApiSequentialSigning", Kept, Flag),
    ("allowAutoTagging", Kept, Flag),
    ("allowBulkSending", Enforced, Flag),
    ("allowDocuSignDesktopClient", Kept, Flag),
    (
        "allowedAddressBookAccess",
        Kept,
        Choice(&[
            "personal",
            "useShared",
            "usePersonalAndShared",
            "personalAndShared",
        ]),
    ),
    ("allowedClickwrapsAccess", Kept, Text),
    (
        "allowedDocumentTemplateLibraryAccess",
        Unavailable,
        Unsupported,
    ),
    ("allowedOrchestrationAccess", Unavailable, Unsupported),
    (
        "allowedTemplateAccess",
        Kept,
        Choice(&["none", "use", "create", "share"]),
    ),
    ("allowedToBeEnvelopeTransferRecipient", Kept, Flag),
    ("allowEnvelopeSending", Enforced, Flag),
    ("allowESealRecipients", Kept, Flag),
    (
        "allowPowerFormsAdminToAccessAllPowerFormEnvelopes",
        Kept,
        Flag,
    ),
    ("allowSendersToSetRecipientEmailLanguage", Kept, Flag),
    ("allowSignerAttachments", Kept, Flag),
    ("allowSupplementalDocuments", Kept, Flag),
    ("allowTaggingInSendAndCorrect", Kept, Flag),
    ("allowTransactions", Unavailable, Unsupported),
    ("allowVaulting", Kept, Flag),
    ("allowWetSigningOverride", Kept, Flag),
    ("canBulkUploadAgreements", Unavailable, Unsupported),
    ("canCreateTransaction", Unavailable, Unsupported),
    ("canCreateWorkspaces", Kept, Flag),
    ("canDeleteDocumentsInTransaction", Unavailable, Unsupported),
    ("canDeleteTransaction", Unavailable, Unsupported),
    ("canManageAgreementDeskRequest", Unavailable, Unsupported),
    (
        "canManageAgreementDeskRequestSetting",
        Unavailable,
        Unsupported,
    ),
    ("canSendEnvelopesViaSMS", Unavailable, Unsupported),
    ("disableDocumentUpload", Enforced, Flag),
    ("disableOtherActions", Kept, Flag),
    ("enableApiRequestLogging", Kept, Flag),
    (
        "enableKeyTermsSuggestionsByDocumentType",
        Unavailable,
        Unsupported,
    ),
    ("enableRecipientViewingNotifications", Kept, Flag),
    ("enableSequentialSigningInterface", Kept, Flag),
    ("enableTransactionPointIntegration", Kept, Flag),
    ("playbookAccess", Unavailable, Unsupported),
    ("powerFormRole", Kept, Choice(&["none", "user", "admin"])),
    (
        "receiveCompletedSelfSignedDocumentsAsEmailLinks",
        Kept,
        Flag,
    ),
    ("supplementalDocumentsMustAccept", Kept, Flag),
    ("supplementalDocumentsMustRead", Kept, Flag),
    ("supplementalDocumentsMustView", Kept, Flag),
    ("useNewDocuSignExperienceInterface", Kept, Experience),
    ("useNewSendingInterface", Kept, Flag),
    ("vaultingMode", Kept, Text),
    ("webForms", Unavailable, Unsupported),
];

fn flag(value: &Value) -> Result<bool, ApiError> {
    match value {
        Value::Bool(b) => Ok(*b),
        Value::String(s) if s.eq_ignore_ascii_case("true") => Ok(true),
        Value::String(s) if s.eq_ignore_ascii_case("false") => Ok(false),
        Value::Number(n) if n.as_u64() == Some(0) => Ok(false),
        Value::Number(n) if n.as_u64() == Some(1) => Ok(true),
        _ => Err(Invalid),
    }
}

fn parse(settings: &Value, base: &ProfileSettings) -> Result<ProfileSettings, ApiError> {
    let input = settings.as_object().ok_or(Invalid)?;
    let mut merged = serde_json::to_value(base).map_err(|_| ApiError::Internal)?;
    // Whoever makes it an admin profile needn't name the rights that come with it.
    if !base.allow_account_management
        && let Some(v) = input.get("allowAccountManagement")
        && flag(v)?
    {
        let admin = serde_json::to_value(ProfileSettings::builtin(Builtin::Admin));
        let admin = admin.map_err(|_| ApiError::Internal)?;
        for (field, class, _) in SETTINGS {
            if *class == Enforced {
                merged[field] = admin[field].clone();
            }
        }
    }
    for &(field, ref class, ref kind) in SETTINGS {
        let Some(v) = input.get(field) else { continue };
        merged[field] = match kind {
            Flag => json!(flag(v)?),
            Experience => match v.as_str() {
                Some("optional") => json!("optional"),
                Some("1") => json!("true"),
                Some("0") => json!("false"),
                _ => json!(flag(v)?.to_string()),
            },
            Text => json!(v.as_str().filter(|s| !s.contains('\0')).ok_or(Invalid)?),
            Choice(words) => json!(
                words
                    .iter()
                    .find(|word| word.eq_ignore_ascii_case(v.as_str().unwrap_or_default()))
                    .ok_or(Invalid)?
            ),
            Unsupported => {
                if v.is_null()
                    || matches!(flag(v), Ok(false))
                    || v.as_str()
                        .is_some_and(|s| s.is_empty() || s.eq_ignore_ascii_case("none"))
                    || v.as_object().is_some_and(|o| o.is_empty())
                    || v.as_array().is_some_and(Vec::is_empty)
                {
                    continue;
                }
                return Err(ApiError::NotImplementedInThisRelease { field });
            }
        };
        if *class == Kept && matches!(kind, Flag) {
            merged[field] = json!(merged[field].to_string());
        }
    }
    let mut result: ProfileSettings = serde_json::from_value(merged).map_err(|_| Invalid)?;
    // A published example turns this off in an admin's profile. Admins have it
    // all the same, and the answer says so.
    result.allow_api_sending_on_behalf_of_others |= result.allow_account_management;
    if result.allow_account_management
        && !(result.allow_api_access
            && result.allow_api_access_to_account
            && result.allow_envelope_sending
            && result.allow_bulk_sending
            && !result.disable_document_upload)
    {
        return Err(Invalid);
    }
    Ok(result)
}

#[derive(serde::Deserialize, Default)]
pub(crate) struct Options {
    #[serde(default)]
    include: String,
    move_users_to: Option<i64>,
}

impl Options {
    /// As published, only the list counts users.
    fn of_one(mut self) -> Self {
        let metadata = self.has("metadata");
        self.include = if metadata { "metadata" } else { "" }.into();
        self
    }
    fn has(&self, key: &str) -> bool {
        self.include.split(',').any(|s| s.trim() == key)
    }
}

type Params = Result<Query<Options>, QueryRejection>;
fn answer(p: &PermissionProfile, q: &Options, admin: bool) -> Result<Value, ApiError> {
    let stored = serde_json::to_value(&p.settings).map_err(|_| ApiError::Internal)?;
    let mut out = json!({
        "permissionProfileId": p.id.to_string(),
        "permissionProfileName": p.name,
        "settings": {}
    });
    let editable = if admin && !p.builtin {
        "editable"
    } else {
        "read_only"
    };
    for &(field, ref class, _) in SETTINGS {
        if *class == Unavailable {
            continue;
        }
        if let Some(value) = stored.get(field) {
            out["settings"][field] = match value {
                Value::Bool(b) => json!(b.to_string()),
                _ => value.clone(),
            };
        }
        if q.has("metadata") {
            out["settings"][format!("{field}Metadata")] = json!({"rights":editable});
        }
    }
    if q.has("user_count") {
        out["userCount"] = json!(
            (if q.has("closed_users") {
                p.users
            } else {
                p.users - p.closed
            })
            .to_string()
        );
    }
    if let Some(at) = p.modified_at {
        out["modifiedDateTime"] = json!(crate::model::date_time(at)?);
    }
    if let Some(name) = &p.modified_by {
        out["modifiedByUsername"] = json!(name);
    }
    Ok(out)
}

fn find(rows: &[PermissionProfile], id: i64) -> Result<&PermissionProfile, ApiError> {
    rows.iter()
        .find(|p| p.id == id)
        .ok_or(ApiError::ResourceNotFound)
}

fn id(params: &PathParams) -> Result<i64, ApiError> {
    path_param(params, "permissionProfileId")
        .map_err(|_| Invalid)?
        .parse()
        .map_err(|_| Invalid)
}

async fn read(
    state: &ApiState,
    caller: Caller,
    q: Params,
    id: Option<i64>,
) -> Result<Json<Value>, ApiError> {
    let Query(q) = q.map_err(|_| Invalid)?;
    let q = if id.is_some() { q.of_one() } else { q };
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let rows = tx.profiles(caller.account.id).await.map_err(store_error)?;
    tx.rollback().await.map_err(store_error)?;
    let show = |p: &PermissionProfile| answer(p, &q, caller.viewer.is_admin());
    if let Some(id) = id {
        return Ok(Json(show(find(&rows, id)?)?));
    }
    let profiles = rows.iter().map(show).collect::<Result<Vec<_>, _>>()?;
    Ok(Json(json!({"permissionProfiles":profiles})))
}

pub(crate) async fn list(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    q: Params,
) -> Result<Json<Value>, ApiError> {
    read(&state, caller, q, None).await
}

pub(crate) async fn get(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    q: Params,
) -> Result<Json<Value>, ApiError> {
    read(&state, caller, q, Some(id(&params)?)).await
}

pub(crate) async fn create(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    q: Params,
    req: Request,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    Ok((
        StatusCode::CREATED,
        Json(write(&state, caller, None, q, req).await?),
    ))
}

pub(crate) async fn update(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    q: Params,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        write(&state, caller, Some(id(&params)?), q, req).await?,
    ))
}

pub(crate) async fn remove(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    q: Params,
    req: Request,
) -> Result<(), ApiError> {
    write(&state, caller, Some(id(&params)?), q, req).await?;
    Ok(())
}

fn recorded(p: &PermissionProfile) -> Value {
    json!({"name":p.name,"settings":p.settings})
}

async fn write(
    state: &ApiState,
    caller: Caller,
    id: Option<i64>,
    q: Params,
    req: Request,
) -> Result<Value, ApiError> {
    let q = q.map_err(|_| Invalid)?.0.of_one();
    let client_ip = client_ip(&req);
    let input = if req.method() == axum::http::Method::DELETE {
        None
    } else {
        Some(parse_json::<names::PermissionProfile>(&body_of(req).await?)?.0)
    };
    let account = caller.account.id;
    let user = &caller.guard.principal.user;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let lock = tx.change_rights(account).await.map_err(store_error)?;
    let held = tx
        .rights_of(&lock, caller.viewer.actor, caller.viewer.owner)
        .await
        .map_err(store_error)?
        .ok_or(ApiError::UserLacksPermissions)?;
    caller.check.member(held.rights, held.suspension)?;
    let rows = tx.profiles(account).await.map_err(store_error)?;
    let old = id.map(|id| find(&rows, id)).transpose()?;
    if old.is_some_and(|p| p.builtin) {
        return Err(Invalid);
    }
    let at = now_millis(&*state.oauth.clock);
    let (id, action, target) = if let Some(body) = input {
        let name = match body.get("permissionProfileName") {
            Some(v) => v.as_str().ok_or(Invalid)?.trim(),
            None => old.ok_or(Invalid)?.name.as_str(),
        };
        if name.is_empty()
            || name.contains('\0')
            || name.chars().count() > 100
            || rows
                .iter()
                .any(|p| Some(p.id) != id && p.name.to_lowercase() == name.to_lowercase())
        {
            return Err(Invalid);
        }
        let sender = ProfileSettings::builtin(Builtin::Sender);
        let base = old.map_or(&sender, |p| &p.settings);
        let settings = match body.get("settings") {
            Some(v) => parse(v, base)?,
            None => base.clone(),
        };
        if settings.allow_account_management && old.is_some_and(|p| p.grouped) {
            return Err(Invalid);
        }
        let saved = tx
            .save_profile(&lock, id, name, &settings, at, user.id)
            .await
            .map_err(store_error)?;
        (
            saved,
            if id.is_some() {
                "profile.update"
            } else {
                "profile.create"
            },
            None,
        )
    } else {
        let id = id.ok_or(Invalid)?;
        if let Some(to) = q.move_users_to {
            find(&rows, to)?;
        }
        if !tx
            .delete_profile(&lock, id, q.move_users_to)
            .await
            .map_err(store_error)?
        {
            return Err(Invalid);
        }
        (id, "profile.delete", q.move_users_to)
    };
    // Check the resulting memberships while a second admin still has to wait.
    let after = tx.profiles(account).await.map_err(store_error)?;
    if !after
        .iter()
        .any(|p| p.active > 0 && p.settings.allow_account_management)
    {
        return Err(Invalid);
    }
    let new = after.iter().find(|p| p.id == id);
    let out = new
        .map(|p| answer(p, &q, held.rights.has(Right::Admin)))
        .transpose()?
        .unwrap_or_default();
    let change = AccountChange {
        account_id: account,
        at,
        actor: Some((user.id, user.name.clone())),
        client_ip,
        action: action.into(),
        details: json!({
            "permissionProfileId": id,
            "old": old.map(recorded),
            "new": new.map(recorded),
            "move_users_to": target
        }),
    };
    tx.append_account_change(&change)
        .await
        .map_err(store_error)?;
    tx.commit_for(held).await.map_err(store_error)?;
    tracing::info!(%account,user=%user.id,action,id,"permission profile changed");
    Ok(out)
}

#[test]
fn every_setting_has_a_class() {
    use std::collections::BTreeSet;
    let contract = names::ContractType::AccountRoleSettings
        .fields()
        .iter()
        .map(|(n, _)| *n)
        .filter(|n| !n.ends_with("Metadata"))
        .collect::<BTreeSet<_>>();
    assert_eq!(contract, SETTINGS.iter().map(|x| x.0).collect());
    let rows = SETTINGS
        .iter()
        .map(|(n, c, _)| format!("| `{n}` | {c:?} |"))
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        include_str!("../../../docs/compat/profiles.md")
            .lines()
            .filter(|s| s.starts_with("| `"))
            .collect::<Vec<_>>()
    );
}
