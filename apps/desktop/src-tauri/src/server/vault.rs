//! A missing store and a locked one both leave the login in memory.
use super::*;
use keyring::Entry;
use std::sync::Arc;

#[cfg(test)]
#[tokio::test]
#[ignore = "needs the system password store"]
async fn system_password_store() {
    let store: Store = Arc::new(System);
    let id = IntegrationKeyId::new();
    let server = Address::parse("https://example.org").unwrap();
    let key = IntegrationKeyId::new();
    assert!(put(&store, id, &server, key, &Secret::new("test".into())).await);
    assert!(
        get(&store, id, &server, IntegrationKeyId::new())
            .await
            .is_none()
    );
    assert_eq!(
        get(&store, id, &server, key).await.unwrap().as_str(),
        "test"
    );
    assert!(remove(&store, id).await);
    assert!(get(&store, id, &server, key).await.is_none());
}

pub trait Vault: Send + Sync {
    fn read(&self, id: &str) -> Option<Secret>;
    fn write(&self, id: &str, value: Secret) -> bool;
    fn delete(&self, id: &str) -> bool;
}
pub type Store = Arc<dyn Vault>;
pub struct System;
pub const SERVICE: &str = "io.github.occupysaas.signxline";
impl Vault for System {
    fn read(&self, id: &str) -> Option<Secret> {
        Entry::new(SERVICE, id)
            .ok()?
            .get_password()
            .ok()
            .map(Secret::new)
    }
    fn write(&self, id: &str, value: Secret) -> bool {
        Entry::new(SERVICE, id)
            .and_then(|e| e.set_password(&value))
            .is_ok()
    }
    fn delete(&self, id: &str) -> bool {
        matches!(
            Entry::new(SERVICE, id).and_then(|e| e.delete_credential()),
            Ok(()) | Err(keyring::Error::NoEntry)
        )
    }
}

pub async fn get(
    store: &Store,
    id: IntegrationKeyId,
    server: &Address,
    key: IntegrationKeyId,
) -> Option<Secret> {
    let store = store.clone();
    let value = tokio::task::spawn_blocking(move || store.read(&id.to_string()))
        .await
        .ok()??;
    let mut fields = value.splitn(3, '\n');
    if fields.next()? != server.as_str() || fields.next()? != key.to_string() {
        return None;
    }
    Some(Secret::new(fields.next()?.to_owned()))
}
pub async fn put(
    store: &Store,
    id: IntegrationKeyId,
    server: &Address,
    key: IntegrationKeyId,
    token: &Secret,
) -> bool {
    let store = store.clone();
    let mut value = Secret::new(format!("{}\n{key}\n", server.as_str()));
    value.push_str(token);
    tokio::task::spawn_blocking(move || store.write(&id.to_string(), value))
        .await
        .unwrap_or(false)
}
pub async fn remove(store: &Store, id: IntegrationKeyId) -> bool {
    let store = store.clone();
    tokio::task::spawn_blocking(move || store.delete(&id.to_string()))
        .await
        .unwrap_or(false)
}

#[derive(Default)]
pub(super) struct Temporary(std::sync::Mutex<std::collections::HashMap<String, Secret>>);
impl Temporary {
    fn entries(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, Secret>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
impl Vault for Temporary {
    fn read(&self, id: &str) -> Option<Secret> {
        self.entries().get(id).cloned()
    }
    fn write(&self, id: &str, value: Secret) -> bool {
        self.entries().insert(id.into(), value);
        true
    }
    fn delete(&self, id: &str) -> bool {
        self.entries().remove(id);
        true
    }
}
