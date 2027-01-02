use super::*;

#[test]
fn private_files_and_one_instance() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("connection.json");
    assert!(files::read::<String>(&path).unwrap().is_none());
    for value in ["first", "second"] {
        files::write(&path, &value).unwrap();
        assert_eq!(files::read::<String>(&path).unwrap().unwrap(), value);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
    std::fs::write(&path, "{").unwrap();
    assert!(files::read::<String>(&path).is_err());
    let first = lock::take(dir.path()).unwrap();
    assert!(matches!(lock::take(dir.path()), Err(Error::SecondInstance)));
    drop(first);
    lock::take(dir.path()).unwrap();
}

#[test]
fn only_origins_and_local_http() {
    for bad in [
        "ftp://localhost",
        "http://example.org",
        "http://localhost.org",
        "http://127.1",
        "http://127.0.0.2",
        "http://[::2]",
        "https://user:x@host",
        "https://@host",
        "https://host/?",
        "https://host#x",
        "https://host/sub",
        "https://host/a/..",
        "https://host//",
        "https:///host",
    ] {
        assert!(Address::parse(bad).is_err(), "{bad}");
    }
    for good in [
        "https://example.org",
        "https://host:443/",
        "http://localhost",
        "http://[::1]",
        "http://127.0.0.1:8000",
    ] {
        assert!(Address::parse(good).is_ok());
    }
    let dev = Address::parse("http://localhost:9000").unwrap();
    assert_eq!(
        dev.rest("https://127.0.0.1").unwrap().as_str(),
        "http://127.0.0.1:9000/"
    );
    assert_eq!(
        dev.rest("https://other").unwrap().as_str(),
        "https://other/"
    );
    assert!(dev.rest("http://other").is_err());
    assert!(dev.rest("https://host/path").is_err());
    assert_eq!(
        Address::parse("https://login:1234")
            .unwrap()
            .rest("https://rest")
            .unwrap()
            .as_str(),
        "https://rest/"
    );
}

#[test]
fn only_the_kind_goes_to_the_log() {
    crate::log::testing::install();
    crate::log::testing::take();
    let error = client::status(
        400,
        None,
        br#"{"errorCode":"PRIVATE","message":"person@example.org"}"#,
    );
    assert_eq!(format!("{error:?}"), "Refused");
    assert!(!serde_json::to_string(&error).unwrap().contains("person"));
    client::report("request", &error);
    let lines = crate::log::testing::take();
    assert!(lines.contains("Refused") && !lines.contains("PRIVATE"));
    for code in ["lower", "A B", "", &"A".repeat(65)] {
        assert_eq!(
            client::status(400, None, format!(r#"{{"errorCode":"{code}"}}"#).as_bytes()),
            Error::Unexpected
        );
    }
}

#[test]
fn callback_checks_the_host_and_each_parameter() {
    for (host, query) in [
        ("other", "state=s&code=c"),
        ("local", "code=c"),
        ("local", "state=x&code=c"),
        ("local", "state=s&code=c&code=d"),
        ("local", "state=s&code=c&%73tate=s"),
    ] {
        assert!(
            login::parse(
                &format!("GET /callback?{query} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
                "local",
                "s"
            )
            .1
            .is_none()
        );
    }
}

use connection::Connection;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
#[derive(Default)]
pub(super) struct Memory {
    pub(super) entries: Mutex<HashMap<String, Secret>>,
    pub(super) no_write: AtomicBool,
    pub(super) no_delete: AtomicBool,
    pub(super) no_read: AtomicBool,
}
impl vault::Vault for Memory {
    fn read(&self, id: &str) -> Option<Secret> {
        if self.no_read.load(Ordering::SeqCst) {
            return None;
        }
        self.entries.lock().unwrap().get(id).cloned()
    }
    fn write(&self, id: &str, value: Secret) -> bool {
        if self.no_write.load(Ordering::SeqCst) {
            return false;
        }
        self.entries.lock().unwrap().insert(id.into(), value);
        true
    }
    fn delete(&self, id: &str) -> bool {
        if self.no_delete.load(Ordering::SeqCst) {
            return false;
        }
        self.entries.lock().unwrap().remove(id);
        true
    }
}
pub(super) fn app(dir: &tempfile::TempDir, store: vault::Store) -> Connection {
    let mut settings = login::Settings::new(Arc::new(|_| panic!("unexpected browser")));
    settings.ports = vec![0];
    settings.wait = Duration::from_secs(86400);
    settings.request = Duration::from_secs(86400);
    settings.revoke = false;
    Connection::new(
        dir.path().into(),
        store,
        settings,
        client::Http::new(Duration::from_secs(86400), Duration::from_secs(86400)).unwrap(),
    )
}
#[tokio::test]
async fn second_instance_cannot_connect() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Memory::default());
    let first = app(&dir, store.clone());
    assert!(first.state().await.unwrap().current.is_none());
    let second = app(&dir, store);
    assert!(matches!(
        second
            .connect("https://example.org", IntegrationKeyId::new())
            .await,
        Err(Error::SecondInstance)
    ));
}

#[tokio::test]
async fn credentials_are_bound_to_both_server_and_key() {
    let store: vault::Store = Arc::new(Memory::default());
    let server = Address::parse("https://login.example.org").unwrap();
    let other = Address::parse("https://other.example.org").unwrap();
    let key = IntegrationKeyId::new();
    let id = IntegrationKeyId::new();
    assert!(vault::put(&store, id, &server, key, &Secret::new("private".into())).await);
    assert!(vault::get(&store, id, &other, key).await.is_none());
    assert!(
        vault::get(&store, id, &server, IntegrationKeyId::new())
            .await
            .is_none()
    );
    assert_eq!(
        vault::get(&store, id, &server, key).await.unwrap().as_str(),
        "private"
    );
    assert!(vault::remove(&store, id).await);
    assert!(vault::get(&store, id, &server, key).await.is_none());
}
