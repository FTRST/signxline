//! An account's integration keys, for its admins (#149). The ones that are made
//! here work for members of the account only (`members_only`). Those that the
//! operator made may serve other accounts too, so they are only shown.
use super::*;
use ApiError::{InvalidRequestParameter as Invalid, ResourceNotFound as Missing};
use axum::extract::Path;
use serde::Deserialize;
use serde_json::{Value, json};
use signxline_core::{IntegrationKeyId, oauth::Scope};
use signxline_store::{AccountChange, IntegrationKey, RightsLock, RsaPublicKey};
use uuid::Uuid;

/// The most keys that an account's admins can make.
pub(super) const MAX_KEYS: usize = 50;
/// The most client secrets of a key, and the most RSA keys: enough to change
/// one while the old one still works.
const MAX_CREDENTIALS: usize = 5;
const MAX_URIS: usize = 20;
const MAX_URI_LEN: usize = 500;
const MAX_NAME_CHARS: usize = 100;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Action {
    List,
    Create,
    Delete(IntegrationKeyId),
    AddSecret(IntegrationKeyId),
    RemoveSecret(IntegrationKeyId, Uuid),
    AddRsa(IntegrationKeyId),
    RemoveRsa(IntegrationKeyId, Uuid),
}
impl Action {
    pub fn writes(self) -> bool {
        self != Self::List
    }
}

pub(super) fn routes() -> Router<Arc<ApiState>> {
    use Action::*;
    Router::new()
        .route(
            "/console/api/keys",
            get(|s, h, u| call(s, h, u, List, None))
                .post(|s, h, u, r: Request| call(s, h, u, Create, Some(r))),
        )
        .route(
            "/console/api/keys/{id}",
            axum::routing::delete(|s, h, u, Path(id), r: Request| {
                call(s, h, u, Delete(id), Some(r))
            }),
        )
        .route(
            "/console/api/keys/{id}/secrets",
            post(|s, h, u, Path(id), r: Request| call(s, h, u, AddSecret(id), Some(r))),
        )
        .route(
            "/console/api/keys/{id}/secrets/{secret}",
            axum::routing::delete(|s, h, u, Path((id, secret)), r: Request| {
                call(s, h, u, RemoveSecret(id, secret), Some(r))
            }),
        )
        .route(
            "/console/api/keys/{id}/rsa",
            post(|s, h, u, Path(id), r: Request| call(s, h, u, AddRsa(id), Some(r))),
        )
        .route(
            "/console/api/keys/{id}/rsa/{kid}",
            axum::routing::delete(|s, h, u, Path((id, kid)), r: Request| {
                call(s, h, u, RemoveRsa(id, kid), Some(r))
            }),
        )
}

/// Adds the `reason` that the page explains.
async fn call(
    s: State<Arc<ApiState>>,
    h: HeaderMap,
    u: Uri,
    a: Action,
    r: Option<Request>,
) -> Result<Response, ApiError> {
    let e = match dispatch(s, h, u, Operation::Keys(a), r, None).await {
        Ok(response) => return Ok(response),
        Err(e) => e,
    };
    let (reason, detail) = match &e {
        ApiError::InvalidParameterAt { path } => path
            .strip_prefix("keys.")
            .and_then(|p| p.split_once(':'))
            .unwrap_or(("invalid", "")),
        _ => return Err(e),
    };
    let body = json!({"errorCode":e.code(),"message":e.message(),"reason":reason,"detail":detail});
    Ok((e.status(), Json(body)).into_response())
}
fn refused(reason: &str, detail: impl std::fmt::Display) -> ApiError {
    ApiError::InvalidParameterAt {
        path: format!("keys.{reason}:{detail}"),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct New {
    name: String,
    redirect_uris: Vec<String>,
    scopes: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pem {
    pem: String,
}
fn read<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Result<T, ApiError> {
    serde_json::from_slice(bytes).map_err(|_| Invalid)
}

fn key(
    new: New,
    account: signxline_core::AccountId,
    at: OffsetDateTime,
) -> Result<IntegrationKey, ApiError> {
    let name = new.name.trim();
    // People read the name on the login page.
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || name.chars().any(hidden) {
        return Err(refused("name", ""));
    }
    let mut redirect_uris: Vec<String> = vec![];
    for uri in new.redirect_uris {
        if uri.len() > MAX_URI_LEN {
            return Err(refused("uri", "a redirect URI is too long"));
        }
        signxline_oauth::redirect::check(&uri).map_err(|e| refused("uri", e))?;
        if !redirect_uris.contains(&uri) {
            redirect_uris.push(uri);
        }
    }
    if redirect_uris.len() > MAX_URIS {
        return Err(refused("uri", format!("at most {MAX_URIS} redirect URIs")));
    }
    let all = [Scope::Signature, Scope::Impersonation, Scope::Extended].map(Scope::as_str);
    if new.scopes.is_empty() || !new.scopes.iter().all(|s| all.contains(&s.as_str())) {
        return Err(refused("scope", ""));
    }
    Ok(IntegrationKey {
        id: IntegrationKeyId::new(),
        account_id: account,
        name: name.into(),
        redirect_uris,
        allowed_scopes: all
            .iter()
            .filter(|s| new.scopes.iter().any(|n| n == *s))
            .map(|s| s.to_string())
            .collect(),
        created_at: at,
        disabled: false,
        members_only: true,
    })
}
/// Could make a name read as another one.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

async fn list(
    ctx: &mut Context<'_>,
    account: signxline_core::AccountId,
) -> Result<Value, ApiError> {
    let mut rows = vec![];
    let keys = ctx.tx.account_integration_keys(account).await;
    for k in keys.map_err(store_error)? {
        let mut secrets = vec![];
        for (id, at) in ctx.tx.client_secrets(k.id).await.map_err(store_error)? {
            secrets.push(json!({"id":id,"created":crate::model::date_time(at)?}));
        }
        let mut rsa = vec![];
        for r in ctx.tx.rsa_keys(k.id).await.map_err(store_error)? {
            rsa.push(json!({"id":r.kid,"created":crate::model::date_time(r.created_at)?}));
        }
        rows.push(
            json!({"id":k.id,"name":k.name,"redirectUris":k.redirect_uris,"scopes":k.allowed_scopes,
            "created":crate::model::date_time(k.created_at)?,"disabled":k.disabled,
            "operator":!k.members_only,"secrets":secrets,"rsa":rsa}),
        );
    }
    Ok(json!({"keys":rows,"callbacks":super::desktop::CALLBACKS}))
}

pub(super) async fn handle(
    ctx: &mut Context<'_>,
    action: Action,
    lock: Option<RightsLock>,
    bytes: &[u8],
    ip: Option<String>,
) -> Result<Response, ApiError> {
    use Action::*;
    let auth = policy::authorize_console(
        ctx,
        Resource {
            operation: Operation::Keys(action),
            envelope_id: None,
        },
    )
    .await?;
    let a = auth.account.ok_or(ApiError::UserLacksPermissions)?.id;
    if action == List {
        return Ok(Json(list(ctx, a).await?).into_response());
    }
    // One change at a time in an account, so the numbers below hold.
    let lock = lock.ok_or(ApiError::Internal)?;
    let at = crate::envelopes::now_millis(&*ctx.state.oauth.clock);
    let id = match action {
        Delete(id) | AddSecret(id) | RemoveSecret(id, _) | AddRsa(id) | RemoveRsa(id, _) => {
            let found = ctx.tx.get_integration_key(id).await.map_err(store_error)?;
            let found = found.filter(|k| k.account_id == a).ok_or(Missing)?;
            if !found.members_only {
                return Err(ApiError::UserLacksPermissions);
            }
            if !matches!(action, AddRsa(_)) && !bytes.is_empty() {
                let Empty {} = read(bytes)?;
            }
            id
        }
        List | Create => IntegrationKeyId::new(),
    };
    let mut answer = json!({"id":id});
    let (what, details) = match action {
        Create => {
            let keys = ctx.tx.account_integration_keys(a).await;
            let own = keys.map_err(store_error)?;
            if own.iter().filter(|k| k.members_only).count() >= MAX_KEYS {
                return Err(refused("limit", ""));
            }
            let new = key(read(bytes)?, a, at)?;
            ctx.tx
                .insert_integration_key(&new)
                .await
                .map_err(store_error)?;
            answer = json!({"id":new.id});
            (
                "integration_key.add",
                json!({"integrationKeyId":new.id,"name":new.name,
                    "redirectUris":new.redirect_uris,"scopes":new.allowed_scopes}),
            )
        }
        Delete(_) => {
            ctx.tx
                .delete_integration_key(id)
                .await
                .map_err(store_error)?;
            ("integration_key.remove", json!({"integrationKeyId":id}))
        }
        AddSecret(_) => {
            let secrets = ctx.tx.client_secrets(id).await.map_err(store_error)?;
            if secrets.len() >= MAX_CREDENTIALS {
                return Err(refused("credentials", ""));
            }
            let secret = signxline_oauth::random::token();
            let hash = signxline_oauth::random::hash(secret.expose());
            let sid = Uuid::new_v4();
            let added = ctx.tx.add_client_secret(id, sid, hash, at).await;
            added.map_err(store_error)?;
            // The only time that anybody sees it.
            answer = json!({"id":sid,"secret":secret.expose()});
            (
                "integration_key.secret_add",
                json!({"integrationKeyId":id,"secretId":sid}),
            )
        }
        RemoveSecret(_, sid) => {
            if !ctx
                .tx
                .remove_client_secret(id, sid)
                .await
                .map_err(store_error)?
            {
                return Err(Missing);
            }
            (
                "integration_key.secret_remove",
                json!({"integrationKeyId":id,"secretId":sid}),
            )
        }
        AddRsa(_) => {
            let keys = ctx.tx.rsa_keys(id).await.map_err(store_error)?;
            if keys.len() >= MAX_CREDENTIALS {
                return Err(refused("credentials", ""));
            }
            let Pem { pem } = read(bytes)?;
            let spki_der =
                signxline_oauth::parse_public_pem(&pem).map_err(|e| refused("rsa", e))?;
            let kid = Uuid::new_v4();
            let row = RsaPublicKey {
                kid,
                integration_key_id: id,
                spki_der,
                created_at: at,
            };
            ctx.tx.add_rsa_key(&row).await.map_err(store_error)?;
            answer = json!({"id":kid});
            (
                "integration_key.rsa_add",
                json!({"integrationKeyId":id,"kid":kid}),
            )
        }
        RemoveRsa(_, kid) => {
            if !ctx.tx.remove_rsa_key(id, kid).await.map_err(store_error)? {
                return Err(Missing);
            }
            (
                "integration_key.rsa_remove",
                json!({"integrationKeyId":id,"kid":kid}),
            )
        }
        List => return Err(ApiError::Internal),
    };
    if let Some(id) = details["integrationKeyId"].as_str() {
        ctx.access.affected_ids.push(id.into());
    }
    let user = ctx
        .tx
        .get_user(ctx.grant.user_id)
        .await
        .map_err(store_error)?;
    let change = AccountChange {
        account_id: a,
        at,
        actor: user.map(|u| (u.id, u.name)),
        client_ip: ip,
        action: what.into(),
        details,
    };
    let audited = ctx.tx.audit_directory(&lock, &[change]).await;
    audited.map_err(store_error)?;
    Ok(Json(answer).into_response())
}
