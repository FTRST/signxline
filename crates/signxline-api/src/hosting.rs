//! What the operator changes of an account, on the command line or on the
//! operator's page (#150): its limits and its suspension.
use serde_json::{Value, json};
use signxline_core::UserId;
use signxline_store::{
    AccountChange, AccountProvider, RightsLock, StoreError, Suspension, SuspensionLevel, Tx,
};
use std::collections::BTreeMap;
use time::OffsetDateTime;

/// Who makes the change. The command line has no user.
pub struct By {
    pub at: OffsetDateTime,
    pub actor: Option<(UserId, String)>,
    pub client_ip: Option<String>,
}

async fn record(
    tx: &mut dyn Tx,
    lock: &RightsLock,
    by: &By,
    action: &str,
    details: Value,
) -> Result<(), StoreError> {
    let change = AccountChange {
        account_id: lock.account(),
        at: by.at,
        actor: by.actor.clone(),
        client_ip: by.client_ip.clone(),
        action: action.into(),
        details,
    };
    tx.audit_directory(lock, &[change]).await
}

/// Sets or replaces the account's login provider (#148). `Err` if another
/// account's provider has one of the domains; drop the transaction then.
pub async fn set_provider(
    tx: &mut dyn Tx,
    lock: &RightsLock,
    by: &By,
    p: &AccountProvider,
) -> Result<Result<(), ()>, StoreError> {
    let show = |p: &AccountProvider| json!({"name":p.name,"issuer":p.issuer,"clientId":p.client_id,"domains":p.domains,"required":p.required});
    let old = tx.account_provider(lock.account()).await?;
    if !tx.set_account_provider(lock, p).await? {
        return Ok(Err(()));
    }
    let details = json!({"old":old.as_ref().map(show),"new":show(p)});
    record(tx, lock, by, "account.login_provider", details).await?;
    Ok(Ok(()))
}

/// False if the account had none.
pub async fn remove_provider(
    tx: &mut dyn Tx,
    lock: &RightsLock,
    by: &By,
) -> Result<bool, StoreError> {
    if !tx.delete_account_provider(lock).await? {
        return Ok(false);
    }
    let details = json!({"new":null});
    record(tx, lock, by, "account.login_provider", details).await?;
    Ok(true)
}

/// Suspends the account, also again with another level or reason.
pub async fn suspend(
    tx: &mut dyn Tx,
    lock: &RightsLock,
    by: &By,
    level: SuspensionLevel,
    reason: String,
) -> Result<(), StoreError> {
    let details = json!({"level":level.as_str(),"reason":reason});
    let value = Suspension {
        level,
        reason,
        since: by.at,
    };
    tx.set_suspension(lock, Some(&value)).await?;
    record(tx, lock, by, "account.suspend", details).await
}

/// False if the account wasn't suspended.
pub async fn resume(tx: &mut dyn Tx, lock: &RightsLock, by: &By) -> Result<bool, StoreError> {
    let Some(old) = tx.suspension(lock.account()).await? else {
        return Ok(false);
    };
    tx.set_suspension(lock, None).await?;
    let details = json!({"level":old.level.as_str(),"reason":old.reason});
    record(tx, lock, by, "account.resume", details).await?;
    Ok(true)
}

/// A limit, `Some(None)` for no limit, or `None` for the server's default.
pub type Limit = Option<Option<u32>>;

fn shown(value: Limit) -> Value {
    match value {
        Some(Some(n)) => json!(n),
        Some(None) => json!("unlimited"),
        None => json!("default"),
    }
}

pub async fn set_limits(
    tx: &mut dyn Tx,
    lock: &RightsLock,
    by: &By,
    changes: &BTreeMap<String, Limit>,
) -> Result<(), StoreError> {
    let before = tx.account_limits(lock.account()).await?;
    let (mut old, mut new) = (json!({}), json!({}));
    for (field, value) in changes {
        let was = before.get(field).copied();
        if was == *value {
            continue;
        }
        tx.set_quota(lock, field, *value).await?;
        old[field] = shown(was);
        new[field] = shown(*value);
    }
    if new == json!({}) {
        return Ok(());
    }
    record(tx, lock, by, "account.quota", json!({"old":old,"new":new})).await
}
