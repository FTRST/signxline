use super::{
    connection::{Connection, State},
    envelopes::Session,
    sent::{List, Origins, Outcome},
    *,
};
use crate::{
    commands::UrlOpener, dialogs::Dialogs, document::Documents, save, seal_key::SealKeys,
    workers::Workers,
};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tauri::{AppHandle, Manager, Runtime};
use tokio::sync::{Mutex, Notify};

#[derive(Default)]
struct Stop {
    signal: Notify,
    cancelled: AtomicBool,
}
#[derive(Default)]
struct Server {
    connection: Option<Connection>,
    origins: Mutex<Origins>,
    upload: Mutex<Arc<Stop>>,
    download: Mutex<Arc<Stop>>,
}
pub(crate) struct TestServer(pub u16);

pub(crate) fn setup<R: Runtime>(app: &AppHandle<R>) {
    let handle = app.clone();
    let open = Arc::new(move |url: url::Url| {
        (handle.state::<UrlOpener<R>>().0)(&handle, url.as_str())
            .then_some(())
            .ok_or(Error::Browser)
    });
    let connection = app.path().app_data_dir().ok().and_then(|dir| {
        Connection::system(dir, open, app.try_state::<TestServer>().map(|test| test.0)).ok()
    });
    app.manage(Server {
        connection,
        ..Default::default()
    });
}
impl Server {
    async fn stop(slot: &Mutex<Arc<Stop>>) {
        let stop = slot.lock().await;
        stop.cancelled.store(true, Ordering::Release);
        stop.signal.notify_one()
    }
    async fn start(slot: &Mutex<Arc<Stop>>) -> Arc<Stop> {
        let stop = Arc::new(Stop::default());
        *slot.lock().await = stop.clone();
        stop
    }
    fn lock(&self) -> Result<tokio::sync::MutexGuard<'_, Origins>, Error> {
        self.origins
            .try_lock()
            .map_err(|_| Error::Busy { seconds: None })
    }
}
fn view(c: &Connection, s: State) -> Value {
    let addresses = c
        .settings
        .ports
        .iter()
        .map(|port| format!("http://127.0.0.1:{port}/callback"))
        .collect::<Vec<_>>();
    let current = s.current.map(|r| {
        json!({
            "server": r.server.as_str().trim_end_matches('/'),
            "key": r.key, "accountId": r.account, "accountName": r.account_name,
            "name": r.name, "email": r.email
        })
    });
    json!({
        "current": current, "loggedIn": s.logged_in, "kept": s.kept,
        "choices": s.choices, "waiting": s.waiting,
        "removalFailed": s.removal_failed, "redirectAddresses": addresses
    })
}
fn uuid(id: &str) -> Result<EnvelopeId, Error> {
    id.parse().map_err(|_| Error::NotAllowed)
}
async fn session<'a>(
    c: &'a Connection,
    origins: &'a mut Origins,
    docs: &'a Documents,
) -> Result<Session<'a>, Error> {
    let r = c.state().await?.current.ok_or(Error::LoggedOut)?;
    let list = List::load(c.dir.join("sent.json"))?;
    Ok(Session {
        c,
        r,
        list,
        origins,
        docs,
    })
}
async fn fetch<R: Runtime>(
    app: &AppHandle<R>,
    s: &Server,
    c: &Connection,
    id: EnvelopeId,
) -> Result<bool, Error> {
    let mut origins = s.lock()?;
    let docs = app.state::<Documents>().inner().clone();
    let session = session(c, &mut origins, &docs).await?;
    session.list.known(&session.r, id, session.origins)?;
    let stop = Server::start(&s.download).await;
    let pdf = match session.pdf(id, &stop.signal).await {
        Err(Error::Cancelled) => return Ok(false),
        other => other?,
    };
    if stop.cancelled.load(Ordering::Acquire) {
        return Ok(false);
    }
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let dialogs = handle.state::<Arc<dyn Dialogs<R>>>();
        let Some(target) = dialogs.save_target(&handle, "completed.pdf") else {
            return Ok(false);
        };
        save::write_checked(
            &docs,
            &target,
            &pdf,
            |path, file| handle.state::<SealKeys>().is_own_file(path, file),
            || stop.cancelled.load(Ordering::Acquire),
        )
        .map_err(Error::from)
    })
    .await
    .map_err(|_| Error::Unwritable)?
}

#[tauri::command]
pub(crate) async fn connection<R: Runtime>(app: AppHandle<R>) -> Result<Value, Error> {
    async {
        let s = app.state::<Server>();
        let c = s.connection.as_ref().ok_or(Error::File)?;
        Ok(view(c, c.state().await?))
    }
    .await
    .inspect_err(|e| client::report("connection", e))
}

#[tauri::command]
pub(crate) async fn connect<R: Runtime>(
    app: AppHandle<R>,
    server: String,
    key: String,
) -> Result<Value, Error> {
    async {
        let s = app.state::<Server>();
        let c = s.connection.as_ref().ok_or(Error::File)?;
        Ok(view(
            c,
            c.connect(&server, key.parse().map_err(|_| Error::Address)?)
                .await?,
        ))
    }
    .await
    .inspect_err(|e| client::report("connect", e))
}

#[tauri::command]
pub(crate) async fn choose_account<R: Runtime>(
    app: AppHandle<R>,
    id: String,
) -> Result<Value, Error> {
    async {
        let s = app.state::<Server>();
        let c = s.connection.as_ref().ok_or(Error::File)?;
        Ok(view(
            c,
            c.choose_account(id.parse().map_err(|_| Error::NoAccount)?)
                .await?,
        ))
    }
    .await
    .inspect_err(|e| client::report("choose_account", e))
}

#[tauri::command]
pub(crate) async fn cancel_connect<R: Runtime>(app: AppHandle<R>) -> Result<(), Error> {
    async {
        let s = app.state::<Server>();
        let c = s.connection.as_ref().ok_or(Error::File)?;
        c.cancel_connect().await
    }
    .await
    .inspect_err(|e| client::report("cancel_connect", e))
}

#[tauri::command]
pub(crate) async fn disconnect<R: Runtime>(
    app: AppHandle<R>,
    forget_sent: bool,
) -> Result<Value, Error> {
    async {
        let s = app.state::<Server>();
        let c = s.connection.as_ref().ok_or(Error::File)?;
        let _lock = s.lock()?;
        let current = c.state().await?.current;
        let answer = c.disconnect().await?;
        if forget_sent && let Some(r) = current {
            let mut list = List::load(c.dir.join("sent.json"))?;
            list.rows
                .retain(|row| !row.belongs(&r) || row.state != sent::Phase::Sent);
            list.save()?;
        }
        Ok(view(c, answer))
    }
    .await
    .inspect_err(|e| client::report("disconnect", e))
}

#[tauri::command]
pub(crate) async fn open_console<R: Runtime>(app: AppHandle<R>) -> Result<(), Error> {
    async {
        let s = app.state::<Server>();
        let c = s.connection.as_ref().ok_or(Error::File)?;
        let r = c.state().await?.current.ok_or(Error::LoggedOut)?;
        (c.settings.open)(r.server.path("/console/"))
    }
    .await
    .inspect_err(|e| client::report("open_console", e))
}

#[tauri::command]
pub(crate) async fn send_entries<R: Runtime>(
    app: AppHandle<R>,
    document: u32,
) -> Result<send::View, Error> {
    async {
        let docs = app.state::<Documents>();
        docs.entries(document)
    }
    .await
    .inspect_err(|e| client::report("send_entries", e))
}

#[tauri::command]
pub(crate) async fn set_send_entries<R: Runtime>(
    app: AppHandle<R>,
    document: u32,
    revision: u64,
    entries: Value,
) -> Result<(), Error> {
    async {
        let docs = app.state::<Documents>();
        // A fractional coordinate must get a typed error too.
        let entries = serde_json::from_value(entries).map_err(|_| Error::Stale)?;
        docs.edit_entries(document, Some((revision, entries)))
    }
    .await
    .inspect_err(|e| client::report("set_send_entries", e))
}

#[tauri::command]
pub(crate) async fn discard_send_entries<R: Runtime>(
    app: AppHandle<R>,
    document: u32,
) -> Result<(), Error> {
    async {
        let docs = app.state::<Documents>();
        docs.edit_entries(document, None)
    }
    .await
    .inspect_err(|e| client::report("discard_send_entries", e))
}

#[tauri::command]
pub(crate) async fn send_document<R: Runtime>(
    app: AppHandle<R>,
    document: u32,
    revision: u64,
    anyway: bool,
) -> Result<Outcome, Error> {
    async {
        let s = app.state::<Server>();
        let c = s.connection.as_ref().ok_or(Error::File)?;
        let docs = app.state::<Documents>();
        let mut origins = s.lock()?;
        let guard = c.begin_send().await?;
        let mut op = session(c, &mut origins, &docs).await?;
        if op.r.id != guard.0 {
            return Err(Error::LoggedOut);
        }
        let stop = Server::start(&s.upload).await;
        let _sending = docs.hold_send()?;
        let (entries, recipients) = docs.for_send(document, revision)?;
        let mut copying = docs.begin_copy(document)?;
        op.list.prepare(&op.r, anyway)?;
        let pdf = save::unsealed(&app.state::<Workers>(), &mut copying).await?;
        if stop.cancelled.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        let body = entries.body(recipients, &copying.name, pdf);
        op.upload(body, &stop.signal, (document, revision)).await
    }
    .await
    .inspect_err(|e| client::report("send_document", e))
}

#[tauri::command]
pub(crate) async fn cancel_send<R: Runtime>(app: AppHandle<R>) -> Result<(), Error> {
    async {
        let s = app.state::<Server>();
        Server::stop(&s.upload).await;
        Ok(())
    }
    .await
    .inspect_err(|e| client::report("cancel_send", e))
}

#[tauri::command]
pub(crate) async fn cancel_download<R: Runtime>(app: AppHandle<R>) -> Result<(), Error> {
    async {
        let s = app.state::<Server>();
        Server::stop(&s.download).await;
        Ok(())
    }
    .await
    .inspect_err(|e| client::report("cancel_download", e))
}

#[tauri::command]
pub(crate) async fn check_send<R: Runtime>(
    app: AppHandle<R>,
    id: String,
) -> Result<Outcome, Error> {
    async {
        let s = app.state::<Server>();
        let c = s.connection.as_ref().ok_or(Error::File)?;
        let docs = app.state::<Documents>();
        let mut origins = s.lock()?;
        let guard = c.begin_send().await?;
        let mut op = session(c, &mut origins, &docs).await?;
        if op.r.id != guard.0 {
            return Err(Error::LoggedOut);
        }
        op.retry(uuid(&id)?, false).await
    }
    .await
    .inspect_err(|e| client::report("check_send", e))
}

#[tauri::command]
pub(crate) async fn forget_send<R: Runtime>(app: AppHandle<R>, id: String) -> Result<(), Error> {
    async {
        let s = app.state::<Server>();
        let c = s.connection.as_ref().ok_or(Error::File)?;
        let docs = app.state::<Documents>();
        let mut origins = s.lock()?;
        let guard = c.begin_send().await?;
        let mut op = session(c, &mut origins, &docs).await?;
        if op.r.id != guard.0 {
            return Err(Error::LoggedOut);
        }
        op.forget(uuid(&id)?).await
    }
    .await
    .inspect_err(|e| client::report("forget_send", e))
}

#[tauri::command]
pub(crate) async fn send_draft<R: Runtime>(
    app: AppHandle<R>,
    id: String,
) -> Result<Outcome, Error> {
    async {
        let s = app.state::<Server>();
        let c = s.connection.as_ref().ok_or(Error::File)?;
        let docs = app.state::<Documents>();
        let mut origins = s.lock()?;
        let guard = c.begin_send().await?;
        let mut op = session(c, &mut origins, &docs).await?;
        if op.r.id != guard.0 {
            return Err(Error::LoggedOut);
        }
        let _sending = docs.hold_send()?;
        op.retry(uuid(&id)?, true).await
    }
    .await
    .inspect_err(|e| client::report("send_draft", e))
}

#[tauri::command]
pub(crate) async fn new_sent_list<R: Runtime>(app: AppHandle<R>) -> Result<(), Error> {
    async {
        let s = app.state::<Server>();
        let c = s.connection.as_ref().ok_or(Error::File)?;
        let mut origins = s.lock()?;
        c.state().await?;
        let path = c.dir.join("sent.json");
        if !matches!(List::load(path.clone()), Err(Error::SentListUnreadable)) || !path.is_file() {
            return Err(Error::NotAllowed);
        }
        std::fs::rename(
            &path,
            c.dir
                .join(format!("sent.json.{}.bad", IntegrationKeyId::new())),
        )
        .map_err(|_| Error::File)?;
        *origins = Origins::default();
        files::write(&path, &Vec::<sent::Row>::new())
    }
    .await
    .inspect_err(|e| client::report("new_sent_list", e))
}

#[tauri::command]
pub(crate) async fn sent<R: Runtime>(
    app: AppHandle<R>,
    start: usize,
) -> Result<envelopes::Page, Error> {
    async {
        let s = app.state::<Server>();
        let c = s.connection.as_ref().ok_or(Error::File)?;
        let docs = app.state::<Documents>();
        let mut origins = s.lock()?;
        let mut op = session(c, &mut origins, &docs).await?;
        op.page(start).await
    }
    .await
    .inspect_err(|e| client::report("sent", e))
}

#[tauri::command]
pub(crate) async fn envelope<R: Runtime>(
    app: AppHandle<R>,
    id: String,
) -> Result<envelopes::View, Error> {
    async {
        let s = app.state::<Server>();
        let c = s.connection.as_ref().ok_or(Error::File)?;
        let docs = app.state::<Documents>();
        let mut origins = s.lock()?;
        let mut op = session(c, &mut origins, &docs).await?;
        op.detail(uuid(&id)?).await
    }
    .await
    .inspect_err(|e| client::report("envelope", e))
}

#[tauri::command]
pub(crate) async fn download<R: Runtime>(app: AppHandle<R>, id: String) -> Result<bool, Error> {
    async {
        let s = app.state::<Server>();
        let c = s.connection.as_ref().ok_or(Error::File)?;
        fetch(&app, &s, c, uuid(&id)?).await
    }
    .await
    .inspect_err(|e| client::report("download", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn connection_shape_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let c = super::super::tests::app(&dir, Arc::new(super::super::tests::Memory::default()));
        let mut state = c.state().await.unwrap();
        let mut expected = json!({"current":null,"loggedIn":false,"kept":false,"choices":[],"waiting":false,"removalFailed":[],"redirectAddresses":["http://127.0.0.1:0/callback"]});
        assert_eq!(view(&c, c.state().await.unwrap()), expected);
        let r = sent::tests::record();
        expected["current"] = json!({"server":"https://example.org","key":r.key,"accountId":r.account,"accountName":"Account","name":"Person","email":"private"});
        state.current = Some(r);
        assert_eq!(view(&c, state), expected);
        assert!(uuid("../evil").is_err());
        let e = Error::from(save::SaveError::Unusable(save::Place::Field(
            "private".into(),
        )));
        assert_eq!(
            json!(e),
            json!({"kind":"unusable","place":{"group":"private"}})
        );
        assert!(!format!("{e:?}").contains("private"));
        assert_eq!(
            json!(Error::Busy { seconds: None }),
            json!({"kind":"busy","seconds":null})
        );
    }
}
