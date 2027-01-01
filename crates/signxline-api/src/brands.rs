//! Brands and the three logos of a brand.
use crate::{
    account_settings::{body_of, can_brand},
    envelopes::{PathParams, now_millis, path_param, store_error},
    error::ApiError,
    guard::Caller,
    json::parse_json,
    names,
    state::ApiState,
    users::Options,
};
use ApiError::{
    InvalidRequestParameter as Invalid, ResourceNotFound as Missing, UserLacksPermissions as Denied,
};
use axum::{
    Json,
    extract::{Query, Request, State, rejection::QueryRejection},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use signxline_core::{AccountId, UserId, logo, rights::Right};
use signxline_store::{Brand, BrandDefaults, BrandId, BrandKind, LandingPage, Link, Logo};
use std::sync::Arc;

pub(crate) const TYPES: [&str; 3] = ["primary", "secondary", "email"];
fn flag(v: &Value) -> Result<bool, ApiError> {
    match v {
        Value::Bool(b) => Ok(*b),
        Value::String(s) => s.to_ascii_lowercase().parse().map_err(|_| Invalid),
        _ => Err(Invalid),
    }
}
/// The longest address, and the most languages a brand can have.
const MAX_ADDRESS: usize = 2048;
const MAX_LANGUAGES: usize = 100;
/// Text without control characters: it goes into mail headers, and PostgreSQL
/// takes no NUL.
pub(crate) fn string(v: &Value) -> Result<&str, ApiError> {
    v.as_str()
        .filter(|s| !s.contains(char::is_control))
        .ok_or(Invalid)
}
fn optional(v: &Value) -> Result<String, ApiError> {
    if v.is_null() {
        Ok(String::new())
    } else {
        Ok(string(v)?.into())
    }
}
/// An optional name or label, with at most 100 characters as a brand's name.
pub(crate) fn label(v: &Value) -> Result<String, ApiError> {
    optional(v).and_then(|s| (s.chars().count() <= 100).then_some(s).ok_or(Invalid))
}
fn array(v: &Value) -> Result<&[Value], ApiError> {
    v.as_array().map(Vec::as_slice).ok_or(Invalid)
}
fn address(s: &str, mail: bool) -> Result<String, ApiError> {
    if s.len() > MAX_ADDRESS {
        return Err(Invalid);
    }
    let u = url::Url::parse(s).map_err(|_| Invalid)?;
    if u.scheme() == "https" || mail && u.scheme() == "mailto" {
        Ok(u.into())
    } else {
        Err(Invalid)
    }
}
fn edit(b: &mut Brand, v: &Value) -> Result<(), ApiError> {
    if !v.is_object() {
        return Err(Invalid);
    }
    if let Some(x) = v.get("emailContent")
        && !x.is_null()
        && x != &json!([])
    {
        return Err(ApiError::NotImplementedInThisRelease {
            field: "emailContent",
        });
    }
    if let Some(x) = v.get("brandName") {
        b.name = string(x)?.trim().into();
    }
    if b.name.is_empty() || b.name.chars().count() > 100 {
        return Err(Invalid);
    }
    if let Some(x) = v.get("brandCompany") {
        b.company = optional(x)?.trim().to_owned();
        if b.company.chars().count() > 100 {
            return Err(Invalid);
        }
    }
    if let Some(x) = v.get("defaultBrandLanguage") {
        b.default_language = label(x)?;
    }
    if let Some(x) = v.get("isOverridingCompanyName") {
        b.overrides_company = flag(x)?;
    }
    if let Some(x) = v.get("brandLanguages") {
        let languages = array(x)?;
        if languages.len() > MAX_LANGUAGES {
            return Err(Invalid);
        }
        b.languages = languages
            .iter()
            .map(label)
            .collect::<Result<_, ApiError>>()?;
    }
    if let Some(x) = v.get("colors") {
        b.colors.clear();
        for item in array(x)? {
            let name = string(&item["name"])?;
            let value = string(&item["value"])?;
            let hex = value.strip_prefix('#').ok_or(Invalid)?;
            if !matches!(
                name,
                "headerBackground" | "headerText" | "buttonPrimaryBackground" | "buttonPrimaryText"
            ) || !matches!(hex.len(), 3 | 6)
                || !hex.bytes().all(|c| c.is_ascii_hexdigit())
            {
                return Err(Invalid);
            }
            b.colors.insert(name.into(), value.into());
        }
    }
    if let Some(x) = v.get("landingPages") {
        b.landing_pages.clear();
        for item in array(x)? {
            let name = LandingPage::from_name(string(&item["name"])?).ok_or(Invalid)?;
            b.landing_pages
                .insert(name, address(string(&item["value"])?, false)?);
        }
    }
    if let Some(x) = v.get("links") {
        b.links.clear();
        for item in array(x)? {
            let name = string(&item["linkType"])?;
            if !matches!(name, "aboutDocusign" | "closeButton") {
                return Err(Invalid);
            }
            let mut link = Link {
                text: label(&item["linkText"])?,
                show: item.get("showLink").map(flag).transpose()?.unwrap_or(false),
                address: optional(&item["urlOrMailTo"])?,
            };
            if !link.address.is_empty() {
                link.address = address(&link.address, true)?;
            }
            b.links.insert(name.into(), link);
        }
    }
    Ok(())
}
fn yes(q: &Options, key: &str) -> bool {
    q.get(key).is_some_and(|v| v.eq_ignore_ascii_case("true"))
}
fn show(b: &Brand, d: &BrandDefaults, q: &Options, account: AccountId) -> Value {
    let colors: Vec<_> = b
        .colors
        .iter()
        .map(|(k, v)| json!({"name":k,"value":v}))
        .collect();
    let mut out = json!({
        "brandId": b.id,
        "brandName": b.name,
        "brandCompany": b.company,
        "isOverridingCompanyName": b.overrides_company,
        "colors": colors,
        "brandLanguages": b.languages,
        "defaultBrandLanguage": b.default_language,
        "isSigningDefault": d.signing == Some(b.id),
        "isSendingDefault": d.sending == Some(b.id)
    });
    if yes(q, "include_logos") {
        let mut logos = json!({});
        for (name, l) in TYPES.iter().zip(&b.logos) {
            if l.is_some() {
                logos[*name] = json!(format!(
                    "/restapi/v2.1/accounts/{account}/brands/{}/logos/{name}",
                    b.id.0
                ));
            }
        }
        out["logos"] = logos;
    }
    if yes(q, "include_external_references") {
        out["landingPages"] = Value::Array(
            b.landing_pages
                .iter()
                .map(|(k, v)| json!({"name":k.name(),"value":v}))
                .collect(),
        );
        out["links"] = Value::Array(
            b.links
                .iter()
                .map(|(k, v)| {
                    json!({
                        "linkType": k,
                        "linkText": v.text,
                        "showLink": v.show.to_string(),
                        "urlOrMailTo": v.address
                    })
                })
                .collect(),
        );
    }
    out
}
/// The brands that a request names.
fn named(bytes: &[u8]) -> Result<Vec<BrandId>, ApiError> {
    let v = parse_json::<names::BrandsRequest>(bytes)?.0;
    array(&v["brands"])?
        .iter()
        .map(|x| id(string(&x["brandId"])?))
        .collect()
}
fn id(s: &str) -> Result<BrandId, ApiError> {
    s.parse().map(BrandId).map_err(|_| Missing)
}
pub(crate) async fn handle(
    axum::Extension(op): axum::Extension<crate::Operation>,
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: PathParams,
    q: Result<Query<Options>, QueryRejection>,
    req: Request,
) -> Result<Response, ApiError> {
    use crate::Operation::*;
    let Query(q) = q.map_err(|_| Invalid)?;
    let account = caller.account.id;
    let user = caller.guard.principal.user.id;
    let write = !matches!(*req.method(), Method::GET | Method::HEAD);
    if op == BrandPutBrand && yes(&q, "replace_brand") {
        return Err(ApiError::NotImplementedInThisRelease {
            field: "replace_brand",
        });
    }
    let group = match op {
        BrandsGetGroupBrands | BrandsPutGroupBrands | BrandsDeleteGroupBrands => {
            let id = path_param(&params, "groupId")?;
            Some(id.parse::<i64>().map_err(|_| Invalid)?)
        }
        _ => None,
    };
    let bytes = match op {
        BrandLogoPutBrandLogo => crate::json::raw_body(req, &()).await?,
        BrandsPostBrands
        | BrandPutBrand
        | BrandsDeleteBrands
        | BrandsPutGroupBrands
        | BrandsDeleteGroupBrands => body_of(req).await?,
        _ => Default::default(),
    };
    // Before the account is locked, since storage can be slow. If the request
    // fails after this, the clean-up finds the blob.
    let new_logo = if op == BrandLogoPutBrandLogo {
        let kind = logo::inspect(&bytes).map_err(|_| Invalid)?.kind;
        crate::limits::storage(&state, account, bytes.len() as u64).await?;
        let meta = state.blobs.put(&caller.account, kind.mime(), &bytes).await;
        Some(meta.map_err(|e| ApiError::internal("store logo", &e))?)
    } else {
        None
    };
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let lock = if write {
        tx.change_rights(account).await
    } else {
        tx.share_rights(account).await
    }
    .map_err(store_error)?;
    let held = tx
        .rights_of(&lock, user, user)
        .await
        .map_err(store_error)?
        .ok_or(Denied)?;
    caller.check.member(held.rights, held.suspension)?;
    if write && !can_brand(&mut *tx, &state, account).await? {
        return Err(Denied);
    }
    let at = now_millis(&*state.oauth.clock);
    let get_id = || id(path_param(&params, "brandId")?);
    let mut status = StatusCode::OK;
    let mut removed = vec![];
    let rows = match op {
        BrandLogoGetBrandLogo | BrandLogoPutBrandLogo | BrandLogoDeleteBrandLogo => {
            let ty = path_param(&params, "logoType")?;
            let slot = TYPES.iter().position(|s| *s == ty).ok_or(Invalid)?;
            let mut b = tx
                .brand(account, get_id()?)
                .await
                .map_err(store_error)?
                .ok_or(Missing)?;
            if !write {
                let l = b.logos[slot].as_ref().ok_or(Missing)?;
                let meta = tx
                    .get_blob_meta(account, l.blob)
                    .await
                    .map_err(store_error)?
                    .ok_or(Missing)?;
                tx.rollback().await.map_err(store_error)?;
                let bytes = state
                    .blobs
                    .get(&caller.account, &meta)
                    .await
                    .map_err(|e| ApiError::internal("read logo", &e))?;
                return Ok((
                    [
                        ("content-type", l.content_type.as_str()),
                        ("x-content-type-options", "nosniff"),
                    ],
                    bytes,
                )
                    .into_response());
            }
            let removed = save_logo(&mut *tx, &lock, &mut b, slot, new_logo, at).await?;
            tx.commit().await.map_err(store_error)?;
            crate::intake::discard(&state.blobs, &removed).await;
            return Ok(status.into_response());
        }
        BrandDeleteBrand | BrandsDeleteBrands => {
            let ids = if op == BrandDeleteBrand {
                vec![get_id()?]
            } else {
                named(&bytes)?
            };
            let mut rows = vec![];
            for id in ids {
                let b = tx
                    .brand(account, id)
                    .await
                    .map_err(store_error)?
                    .ok_or(Missing)?;
                removed.extend(delete(&mut *tx, &lock, &b).await?);
                rows.push(b);
            }
            if op == BrandDeleteBrand {
                tx.commit().await.map_err(store_error)?;
                crate::intake::discard(&state.blobs, &removed).await;
                return Ok(status.into_response());
            }
            rows
        }
        BrandsPostBrands | BrandPutBrand => {
            let v = parse_json::<names::Brand>(&bytes)?.0;
            let mut b = if op == BrandsPostBrands {
                status = StatusCode::CREATED;
                Brand::new(at)
            } else {
                tx.brand(account, get_id()?)
                    .await
                    .map_err(store_error)?
                    .ok_or(Missing)?
            };
            save(&mut *tx, &lock, &mut b, &v, at, op == BrandsPostBrands).await?;
            vec![b]
        }
        BrandGetBrand => vec![
            tx.brand(account, get_id()?)
                .await
                .map_err(store_error)?
                .ok_or(Missing)?,
        ],
        BrandsGetBrands => tx.brands(account).await.map_err(store_error)?,
        BrandsGetGroupBrands | BrandsPutGroupBrands | BrandsDeleteGroupBrands => {
            let group = group.ok_or(Invalid)?;
            let query = signxline_store::DirectoryQuery {
                groups: [group].into(),
                ..Default::default()
            };
            let found = tx.directory_groups(account, &query).await;
            if found.map_err(store_error)?.rows.is_empty() {
                return Err(Missing);
            }
            if write {
                let ids = named(&bytes)?;
                let (add, remove) = if op == BrandsPutGroupBrands {
                    (&ids[..], &[][..])
                } else {
                    (&[][..], &ids[..])
                };
                tx.change_group_brands(&lock, group, add, remove)
                    .await
                    .map_err(|e| match e {
                        signxline_store::StoreError::NotFound => Missing,
                        e => store_error(e),
                    })?;
            }
            let own = tx.group_brands(account).await.map_err(store_error)?;
            let mut rows = tx.brands(account).await.map_err(store_error)?;
            rows.retain(|b| own.contains(&(group, b.id)));
            rows
        }
        _ => return Err(Invalid),
    };
    let d = tx.brand_defaults(account).await.map_err(store_error)?;
    tx.commit().await.map_err(store_error)?;
    crate::intake::discard(&state.blobs, &removed).await;
    let mut values = rows.iter().map(|b| show(b, &d, &q, account));
    let result = if matches!(op, BrandGetBrand | BrandPutBrand) {
        values.next().ok_or(Missing)?
    } else {
        let key = if group.is_some() {
            "brandOptions"
        } else {
            "brands"
        };
        let mut out = json!({key:values.collect::<Vec<_>>()});
        if let Some(id) = d.signing {
            out["recipientBrandIdDefault"] = json!(id)
        }
        if let Some(id) = d.sending {
            out["senderBrandIdDefault"] = json!(id)
        }
        out
    };
    Ok((status, Json(result)).into_response())
}

/// The brand of a template that was used, and whether it is locked.
pub(crate) type TemplateBrand = (Option<BrandId>, bool);
fn invalid_brand() -> ApiError {
    ApiError::InvalidParameterAt {
        path: "brandId".into(),
    }
}
pub(crate) fn brand_id(s: &str) -> Result<BrandId, ApiError> {
    id(s).map_err(|_| invalid_brand())
}
/// The brand a request names. An empty value names none.
pub(crate) fn asked(value: Option<&str>) -> Result<Option<BrandId>, ApiError> {
    value.filter(|s| !s.is_empty()).map(brand_id).transpose()
}
/// The brand of an envelope (Plan 3.3 spec §3.3): the request's, else that of the
/// first template that has one, else the account's. Locks come first.
pub(crate) fn choose_brand(
    asked: Option<BrandId>,
    templates: &[TemplateBrand],
    default: Option<BrandId>,
) -> Result<Option<BrandId>, ApiError> {
    let mut fixed = asked;
    for &(brand, locked) in templates {
        if locked && let Some(id) = brand {
            if fixed.is_some_and(|v| v != id) {
                return Err(invalid_brand());
            }
            fixed = Some(id);
        }
    }
    Ok(fixed
        .or_else(|| templates.iter().find_map(|t| t.0))
        .or(default))
}
/// What an update makes of the brand of `row`; none if it stays.
pub(crate) fn change(
    row: &signxline_store::EnvelopeRow,
    value: Option<&str>,
    lock: Option<bool>,
) -> Result<Option<(BrandId, bool)>, ApiError> {
    let Some(id) = choose_brand(asked(value)?, &[(row.brand, row.brand_locked)], None)? else {
        return Ok(None);
    };
    let locked = lock.unwrap_or(row.brand.is_some() && row.brand_locked);
    Ok((row.brand != Some(id) || row.brand_locked != locked).then_some((id, locked)))
}
pub(crate) async fn validate(
    tx: &mut dyn signxline_store::Tx,
    account: AccountId,
    id: BrandId,
) -> Result<(), ApiError> {
    tx.brand(account, id)
        .await
        .map_err(store_error)?
        .ok_or_else(invalid_brand)?;
    Ok(())
}

/// The brands that are only for groups `user` isn't in (D-0330).
pub(crate) async fn closed(
    tx: &mut dyn signxline_store::Tx,
    account: AccountId,
    user: UserId,
) -> Result<Vec<BrandId>, ApiError> {
    let rights = tx.read_rights(account, user).await.map_err(store_error)?;
    // No other group can make somebody an admin.
    let admin = rights.is_some_and(|r| r.has(Right::Admin));
    tx.closed_brands(account, user, admin)
        .await
        .map_err(store_error)
}
/// Checks a brand that `user` chooses. One that isn't for them is answered like one that
/// doesn't exist.
pub(crate) async fn may_choose(
    tx: &mut dyn signxline_store::Tx,
    account: AccountId,
    user: UserId,
    id: BrandId,
) -> Result<(), ApiError> {
    validate(tx, account, id).await?;
    if closed(tx, account, user).await?.contains(&id) {
        return Err(invalid_brand());
    }
    Ok(())
}

pub(crate) async fn save(
    tx: &mut dyn signxline_store::Tx,
    lock: &signxline_store::RightsLock,
    b: &mut Brand,
    v: &Value,
    at: time::OffsetDateTime,
    creating: bool,
) -> Result<(), ApiError> {
    let account = lock.account();
    edit(b, v)?;
    b.modified_at = at;
    let brands = tx.brands(account).await.map_err(store_error)?;
    let name = b.name.to_lowercase();
    if creating && brands.len() >= 100
        || brands
            .iter()
            .any(|other| other.id != b.id && other.name.to_lowercase() == name)
    {
        return Err(Invalid);
    }
    tx.save_brand(lock, b).await.map_err(store_error)?;
    let d = tx.brand_defaults(account).await.map_err(store_error)?;
    for (key, kind, current) in [
        ("isSigningDefault", BrandKind::Signing, d.signing),
        ("isSendingDefault", BrandKind::Sending, d.sending),
    ] {
        if let Some(x) = v.get(key) {
            let on = flag(x)?;
            if on || current == Some(b.id) {
                tx.set_brand_default(lock, kind, on.then_some(b.id))
                    .await
                    .map_err(store_error)?;
            }
        }
    }
    Ok(())
}

async fn logo_files(
    tx: &mut dyn signxline_store::Tx,
    b: &Brand,
    account: AccountId,
) -> Result<Vec<signxline_store::BlobMeta>, ApiError> {
    let mut found = vec![];
    for logo in b.logos.iter().flatten() {
        found.extend(
            tx.get_blob_meta(account, logo.blob)
                .await
                .map_err(store_error)?,
        );
    }
    Ok(found)
}
/// Those of `files` that nothing uses any more. Delete them after the commit.
async fn unused(
    tx: &mut dyn signxline_store::Tx,
    files: Vec<signxline_store::BlobMeta>,
) -> Result<Vec<signxline_store::BlobMeta>, ApiError> {
    let mut gone = vec![];
    for meta in files {
        let left = tx.get_blob_meta(meta.account_id, meta.id).await;
        if left.map_err(store_error)?.is_none() {
            gone.push(meta);
        }
    }
    Ok(gone)
}
/// Returns the files to delete after the commit.
pub(crate) async fn delete(
    tx: &mut dyn signxline_store::Tx,
    lock: &signxline_store::RightsLock,
    b: &Brand,
) -> Result<Vec<signxline_store::BlobMeta>, ApiError> {
    let files = logo_files(tx, b, lock.account()).await?;
    tx.delete_brand(lock, b.id).await.map_err(store_error)?;
    unused(tx, files).await
}
/// Returns the files to delete after the commit.
pub(crate) async fn save_logo(
    tx: &mut dyn signxline_store::Tx,
    lock: &signxline_store::RightsLock,
    b: &mut Brand,
    slot: usize,
    new_logo: Option<signxline_store::BlobMeta>,
    at: time::OffsetDateTime,
) -> Result<Vec<signxline_store::BlobMeta>, ApiError> {
    let files = logo_files(tx, b, lock.account()).await?;
    b.logos[slot] = match new_logo {
        Some(meta) => {
            tx.insert_blob_meta(&meta).await.map_err(store_error)?;
            Some(Logo {
                blob: meta.id,
                content_type: meta.content_type,
            })
        }
        None => None,
    };
    b.modified_at = at;
    tx.save_brand(lock, b).await.map_err(store_error)?;
    unused(tx, files).await
}

#[cfg(test)]
mod selection {
    use super::*;
    #[test]
    fn choose_brand() {
        let a = Some(BrandId(uuid::Uuid::new_v4()));
        let b = Some(BrandId(uuid::Uuid::new_v4()));
        for (asked, templates, default, expected) in [
            (None, vec![], None, Ok(None)),
            (None, vec![], a, Ok(a)),
            (None, vec![(None, true), (b, false), (a, false)], a, Ok(b)),
            (a, vec![(b, false)], b, Ok(a)),
            (a, vec![(a, true)], b, Ok(a)),
            (None, vec![(b, false), (a, true)], b, Ok(a)),
            (a, vec![(b, true)], None, Err(invalid_brand())),
            (None, vec![(a, true), (b, true)], None, Err(invalid_brand())),
            (None, vec![(a, true), (a, true)], None, Ok(a)),
        ] {
            assert_eq!(super::choose_brand(asked, &templates, default), expected);
        }
    }
}
