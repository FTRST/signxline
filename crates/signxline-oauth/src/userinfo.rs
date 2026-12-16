//! `GET /oauth/userinfo` (spec §7.4, D-0126): the user of the bearer token
//! and the user's accounts now (D-0129).

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde_json::{Value, json};
use signxline_store::{Membership, Store, StoreError};
use time::UtcOffset;
use time::format_description::well_known::Rfc3339;

use crate::bearer::{AuthError, Principal, server_error};
use crate::state::OAuthState;

/// `sub`, `name`, `given_name`, `family_name`, `created` (the user's
/// creation time, RFC 3339 in UTC), `email`, and `accounts`, one per
/// membership in the principal's order, each with `account_id`,
/// `account_name`, `is_default` and `base_uri`. No `organization`: sub-project
/// 1 has no organisations (D-0126). An account that is gone since the
/// principal was read is left out.
pub(crate) async fn userinfo(
    principal: Principal,
    State(state): State<Arc<OAuthState>>,
) -> Result<Json<Value>, AuthError> {
    let base_uri = state.rest_base_uri().ok_or(AuthError::ServerError)?;
    let user = &principal.user;
    let created = user
        .created_at
        .to_offset(UtcOffset::UTC)
        .format(&Rfc3339)
        .map_err(|e| server_error("user creation time", &e))?;
    let names = account_names(&*state.store, &principal.accounts)
        .await
        .map_err(|e| server_error("store", &e))?;
    let accounts: Vec<Value> = principal
        .accounts
        .iter()
        .zip(names)
        .filter_map(|(m, name)| {
            name.map(|name| {
                json!({
                    "account_id": m.account_id.to_string(),
                    "account_name": name,
                    "is_default": m.is_default,
                    "base_uri": base_uri,
                })
            })
        })
        .collect();
    let (given_name, family_name) = split_name(&user.name);
    Ok(Json(json!({
        "sub": user.id.to_string(),
        "name": user.name,
        "given_name": given_name,
        "family_name": family_name,
        "created": created,
        "email": user.email,
        "accounts": accounts,
    })))
}

/// The name of each membership's account, `None` for one that is gone, in
/// one transaction that ends before this returns.
async fn account_names(
    store: &dyn Store,
    accounts: &[Membership],
) -> Result<Vec<Option<String>>, StoreError> {
    let mut tx = store.begin().await?;
    let mut names = Vec::with_capacity(accounts.len());
    for m in accounts {
        names.push(tx.get_account(m.account_id).await?.map(|a| a.name));
    }
    tx.rollback().await?;
    Ok(names)
}

/// `given_name` and `family_name`: `name` split at its last space; a name
/// without a space is all `given_name` (D-0126).
fn split_name(name: &str) -> (&str, &str) {
    name.rsplit_once(' ').unwrap_or((name, ""))
}

#[cfg(test)]
mod tests {
    use super::split_name;

    #[test]
    fn split_name_at_last_space() {
        assert_eq!(split_name("Ada"), ("Ada", ""));
        assert_eq!(split_name("Ada Lovelace"), ("Ada", "Lovelace"));
        assert_eq!(split_name("Ada King Lovelace"), ("Ada King", "Lovelace"));
        assert_eq!(split_name(""), ("", ""));
    }
}
