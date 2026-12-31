use super::*;
use crate::brands::{TYPES, delete, save, save_logo};
use ApiError::{
    InvalidRequestParameter as Invalid, ResourceNotFound as Missing, UserLacksPermissions as Denied,
};
use axum::extract::Path;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use signxline_store::{Brand, BrandDefaults, BrandId};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Action {
    List,
    Create,
    Update(BrandId),
    Delete(BrandId),
    Logo(BrandId, usize),
    Put(BrandId, usize),
    Remove(BrandId, usize),
}
impl Action {
    pub fn writes(self) -> bool {
        !matches!(self, Self::List | Self::Logo(..))
    }
}

pub(super) fn routes() -> Router<Arc<ApiState>> {
    use Action::*;
    use Operation::Brands;
    let slot = |name: String| TYPES.iter().position(|s| *s == name).unwrap_or(TYPES.len());
    Router::new()
        .route(
            "/console/api/brands",
            get(|s, h, u| run(s, h, u, Brands(List)))
                .post(|s, h, u, r: Request| dispatch(s, h, u, Brands(Create), Some(r), None)),
        )
        .route(
            "/console/api/brands/{id}",
            axum::routing::put(|s, h, u, Path(id), r: Request| {
                dispatch(s, h, u, Brands(Update(id)), Some(r), None)
            })
            .delete(|s, h, u, Path(id)| run(s, h, u, Brands(Delete(id)))),
        )
        .route(
            "/console/api/brands/{id}/logos/{name}",
            get(move |s, h, u, Path((id, name))| run(s, h, u, Brands(Logo(id, slot(name)))))
                .put(move |s, h, u, Path((id, name)), r: Request| {
                    dispatch(s, h, u, Brands(Put(id, slot(name))), Some(r), None)
                })
                .delete(move |s, h, u, Path((id, name))| {
                    run(s, h, u, Brands(Remove(id, slot(name))))
                }),
        )
}

// Include defaults since changing one can affect another brand.
fn revision(b: &Brand, d: &BrandDefaults) -> String {
    let data = json!([b, d.signing, d.sending]);
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(data.to_string()))
}
fn view(b: &Brand, d: &BrandDefaults) -> Value {
    let revision = revision(b, d);
    let logos: Vec<_> = TYPES
        .iter()
        .zip(&b.logos)
        .filter_map(|(name, l)| l.as_ref().map(|_| name))
        .collect();
    json!({"id":b.id,"name":b.name,"colors":b.colors,"logos":logos,"revision":revision,
        "signing":d.signing==Some(b.id),"sending":d.sending==Some(b.id)})
}

pub(super) enum Reply {
    /// With the files to delete after the commit.
    Done(Response, Vec<signxline_store::BlobMeta>),
    Store(signxline_store::Account, &'static str),
    Read(signxline_store::Account, Box<signxline_store::BlobMeta>),
}

pub(super) async fn handle(
    ctx: &mut Context<'_>,
    action: Action,
    lock: Option<signxline_store::RightsLock>,
    bytes: &[u8],
    staged: Option<signxline_store::BlobMeta>,
) -> Result<Reply, ApiError> {
    use Action::*;
    let auth = policy::authorize_console(
        ctx,
        Resource {
            operation: Operation::Brands(action),
            envelope_id: None,
        },
    )
    .await?;
    let account = auth.account.ok_or(Denied)?;
    let a = account.id;
    if !crate::account_settings::can_brand(ctx.tx, ctx.state, a).await? {
        return Err(Denied);
    }
    let d = ctx.tx.brand_defaults(a).await.map_err(store_error)?;
    let at = crate::envelopes::now_millis(&*ctx.state.oauth.clock);
    let mut b = match action {
        List => {
            let rows = ctx.tx.brands(a).await.map_err(store_error)?;
            return Ok(Reply::Done(
                Json(rows.iter().map(|b| view(b, &d)).collect::<Vec<_>>()).into_response(),
                vec![],
            ));
        }
        Create => Brand::new(at),
        Update(id) | Delete(id) | Logo(id, _) | Put(id, _) | Remove(id, _) => {
            let b = ctx
                .tx
                .brand(a, id)
                .await
                .map_err(store_error)?
                .ok_or(Missing)?;
            if let Logo(_, slot) = action {
                let l = b.logos.get(slot).and_then(Option::as_ref).ok_or(Missing)?;
                let meta = ctx
                    .tx
                    .get_blob_meta(a, l.blob)
                    .await
                    .map_err(store_error)?
                    .ok_or(Missing)?;
                return Ok(Reply::Read(account, Box::new(meta)));
            }
            revision::compare(policy::single(ctx.headers, "if-match"), &revision(&b, &d))?;
            b
        }
    };
    let lock = lock.ok_or(Denied)?;
    ctx.access.affected_ids.push(b.id.0.to_string());
    let mut removed = vec![];
    match action {
        Create | Update(_) => {
            let v: Value = serde_json::from_slice(bytes).map_err(|_| Invalid)?;
            if !v.as_object().is_some_and(|o| {
                o.keys().all(|k| {
                    matches!(
                        k.as_str(),
                        "brandName" | "colors" | "isSendingDefault" | "isSigningDefault"
                    )
                })
            }) {
                return Err(Invalid);
            }
            save(ctx.tx, &lock, &mut b, &v, at, action == Create).await?;
        }
        Delete(_) => {
            let removed = delete(ctx.tx, &lock, &b).await?;
            return Ok(Reply::Done(StatusCode::NO_CONTENT.into_response(), removed));
        }
        Put(_, slot) | Remove(_, slot) => {
            if slot >= TYPES.len() {
                return Err(Invalid);
            }
            if matches!(action, Put(..)) {
                use signxline_core::logo::{LogoError, inspect};
                let facts = inspect(bytes).map_err(|e| ApiError::InvalidParameterAt {
                    path: match e {
                        LogoError::Size => "logo.size",
                        LogoError::Format => "logo.format",
                        LogoError::Dimensions => "logo.dimensions",
                    }
                    .into(),
                })?;
                let q = crate::limits::limits(ctx.tx, ctx.state, a).await?;
                crate::limits::check_storage(ctx.tx, q, a, bytes.len() as u64).await?;
                let Some(meta) = &staged else {
                    return Ok(Reply::Store(account, facts.kind.mime()));
                };
                if meta.account_id != a {
                    return Err(Denied);
                }
            }
            removed = save_logo(ctx.tx, &lock, &mut b, slot, staged, at).await?;
        }
        _ => return Err(Invalid),
    }
    let d = ctx.tx.brand_defaults(a).await.map_err(store_error)?;
    Ok(Reply::Done(Json(view(&b, &d)).into_response(), removed))
}
