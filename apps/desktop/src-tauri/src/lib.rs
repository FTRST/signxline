//! The signxline desktop app.
#![forbid(unsafe_code)]

mod arrivals;
mod commands;
#[doc(hidden)]
pub mod dialogs;
mod document;
#[doc(hidden)]
pub mod items;
mod log;
mod notice;
mod save;
mod seal_key;
mod server;
mod settings;
#[cfg(test)]
mod test_pdfs;
mod update;
#[doc(hidden)]
pub mod worker;
mod worker_limits;
#[doc(hidden)]
pub mod worker_protocol;
mod worker_requests;
#[doc(hidden)]
pub mod workers;

use std::sync::Arc;

use arrivals::Arrivals;
use commands::{PageLog, UrlOpener};
use dialogs::{Dialogs, SystemDialogs};
use document::Documents;
use notice::{Notice, Notices};
use seal_key::SealKeys;
use settings::SettingsStore;
use tauri::menu::{AboutMetadata, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::webview::NewWindowResponse;
use tauri::{
    AppHandle, Builder, Config, DragDropEvent, Manager, RunEvent, Runtime, Url, WebviewUrl,
    WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_opener::OpenerExt;
use workers::{Deadlines, WorkerCommand, Workers};

/// What the tests replace, beside `open_url`.
#[doc(hidden)]
pub struct Hooks<R: Runtime> {
    pub worker: WorkerCommand,
    pub deadlines: Deadlines,
    pub dialogs: Arc<dyn Dialogs<R>>,
}

impl<R: Runtime> Hooks<R> {
    /// Isolate the test from the system password store and the app's fixed ports.
    pub fn with_test_server(builder: Builder<R>, callback_port: u16) -> Builder<R> {
        builder.manage(server::commands::TestServer(callback_port))
    }
}

/// Opens the window and returns when the app is closed.
pub fn run() -> tauri::Result<()> {
    let mut builder = Builder::default();
    // The first plugin, so that a second start ends before it does anything else. Not in
    // `configure`: an app of the tests must not end because another one runs.
    //
    // Not on macOS, where the system itself keeps to one app. The plugin's socket has a
    // fixed place in `/tmp` there. Another user of the computer could take it first, and
    // the app would then give that user its arguments and end.
    #[cfg(not(target_os = "macos"))]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(arrivals::second_start));
    }
    // The other systems have no menu.
    if cfg!(target_os = "macos") {
        builder = builder.menu(macos_menu).on_menu_event(|app, event| {
            if event.id() == QUIT && may_end(app) {
                app.exit(0);
            }
        });
    }
    let app = configure(
        builder,
        |app, url| app.opener().open_url(url, None::<&str>).is_ok(),
        Hooks {
            worker: WorkerCommand::app(),
            deadlines: Deadlines::APP,
            dialogs: Arc::new(SystemDialogs),
        },
    )
    .build(tauri::generate_context!())?;
    arrivals::first_start(app.handle());
    app.run(|app, event| {
        #[cfg(target_os = "macos")]
        if let RunEvent::Opened { urls } = &event {
            arrivals::opened(app, urls);
        }
        // Only a precaution: today this comes without a code only after the window
        // is gone. One with a code is the app's own, after it asked the person or
        // for an update.
        if let RunEvent::ExitRequested {
            code: None, api, ..
        } = event
            && !may_end(app)
        {
            api.prevent_exit();
        }
    });
    Ok(())
}

/// The menu item that ends the app on macOS.
const QUIT: &str = "quit";

/// Tauri's own menu, but with a Quit that asks about unsaved work. The system's
/// Quit ends the app at once, and Tauri has no way to stop it. That is still so
/// for Quit in the Dock and for logging out.
fn macos_menu<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let info = app.package_info();
    let bundle = &app.config().bundle;
    let about = AboutMetadata {
        name: Some(info.name.clone()),
        version: Some(info.version.to_string()),
        copyright: bundle.copyright.clone(),
        authors: bundle.publisher.clone().map(|publisher| vec![publisher]),
        ..AboutMetadata::default()
    };
    let quit = format!("Quit {}", info.name);
    let own = Submenu::with_items(
        app,
        &info.name,
        true,
        &[
            &PredefinedMenuItem::about(app, None, Some(about))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::services(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, None)?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, QUIT, quit, true, Some("Cmd+Q"))?,
        ],
    )?;
    let menu = Menu::default(app)?;
    // The first one is always that of the app.
    menu.remove_at(0)?;
    menu.insert(&own, 0)?;
    Ok(menu)
}

/// Everything the app registers. The tests call it too, with Tauri's mock
/// runtime, an `open_url` that opens nothing, and hooks of their own.
/// `open_url` returns whether it worked.
#[doc(hidden)]
pub fn configure<R: Runtime>(
    builder: Builder<R>,
    open_url: impl Fn(&AppHandle<R>, &str) -> bool + Send + Sync + 'static,
    hooks: Hooks<R>,
) -> Builder<R> {
    builder
        // Without its script for links: the page has none that leave the app.
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        // Its script replaces the page's `alert` and `confirm` by calls that the
        // page may not make. The page uses neither.
        .plugin(tauri_plugin_dialog::init())
        .manage(PageLog::default())
        .manage(UrlOpener(Box::new(open_url)))
        .manage(Workers::new(hooks.worker, hooks.deadlines))
        .manage(hooks.dialogs)
        .manage(Documents::default())
        .manage(Notices::default())
        .manage(Arrivals::default())
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::check_for_update,
            commands::close_document,
            commands::delete_seal_key,
            commands::document,
            commands::export_seal_key,
            commands::get_settings,
            commands::get_update_state,
            commands::import_seal_key,
            commands::install_update,
            commands::licences,
            commands::make_seal_key,
            commands::open_document,
            commands::open_download_page,
            commands::open_dropped,
            commands::page_error,
            commands::page_image,
            commands::page_ready,
            commands::save_copy,
            commands::seal_key,
            commands::set_auto_check,
            commands::set_signature,
            commands::set_values,
            commands::watch,
            server::commands::connection,
            server::commands::connect,
            server::commands::choose_account,
            server::commands::cancel_connect,
            server::commands::disconnect,
            server::commands::open_console,
            server::commands::send_entries,
            server::commands::set_send_entries,
            server::commands::discard_send_entries,
            server::commands::send_document,
            server::commands::cancel_send,
            server::commands::cancel_download,
            server::commands::check_send,
            server::commands::forget_send,
            server::commands::send_draft,
            server::commands::new_sent_list,
            server::commands::sent,
            server::commands::envelope,
            server::commands::download,
        ])
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            let app = window.app_handle();
            match event {
                WindowEvent::CloseRequested { api, .. } if !may_end(app) => api.prevent_close(),
                WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) => {
                    arrivals::dropped(app, paths);
                }
                _ => {}
            }
        })
        .setup(|app| {
            start(app.handle());
            update::start(app.handle(), may_replace(app.handle()))?;
            // Only now, because the page asks for all of this at once.
            open_window(app.handle())?;
            Ok(())
        })
}

/// Whether the app may end now, because the person wants it. If there is unsaved
/// work, it may not, and the page is told to ask what to do.
fn may_end<R: Runtime>(app: &AppHandle<R>) -> bool {
    // Once the window is gone, nobody could answer, and the app would run on
    // unseen.
    if app.get_webview_window("main").is_none() || app.state::<Documents>().ask_to_close() {
        return true;
    }
    app.state::<Notices>().send(Notice::CloseAsked);
    false
}

/// Keeps the document as it is until this is dropped.
struct Held<R: Runtime>(AppHandle<R>);

impl<R: Runtime> Drop for Held<R> {
    fn drop(&mut self) {
        self.0.state::<Documents>().release();
    }
}

/// Lets an update replace the app only if there is no unsaved work, and lets
/// nobody begin any while it does.
fn may_replace<R: Runtime>(app: &AppHandle<R>) -> Arc<update::MayClose> {
    let app = app.clone();
    Arc::new(move || {
        let is_held = app.state::<Documents>().hold();
        is_held.then(|| Box::new(Held(app.clone())) as Box<dyn Send>)
    })
}

/// Starts the log, loads the settings and finds the folder of the seal key. None
/// of them can stop the app: without a folder it runs without a log, with the
/// default settings, or without a seal key.
fn start<R: Runtime>(app: &AppHandle<R>) {
    if let Ok(dir) = app.path().app_log_dir() {
        log::init(&dir);
    }
    tracing::info!("signxline {} started", app.package_info().version);

    let settings = match app.path().app_config_dir() {
        Ok(dir) => SettingsStore::open(&dir),
        Err(_) => {
            tracing::warn!("there is no configuration folder; settings can't be saved");
            SettingsStore::without_folder()
        }
    };
    server::commands::setup(app);
    app.manage(settings);
    app.manage(SealKeys::new(app.path().app_data_dir().ok()));
}

/// The window is made here and not in `tauri.conf.json`, because only a window
/// made in Rust can have these two handlers.
fn open_window<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let dev_server = dev_server(app.config());
    WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
        .title(&app.package_info().name)
        .inner_size(720.0, 520.0)
        .min_inner_size(480.0, 360.0)
        .on_navigation(move |url| {
            navigation_allowed(url) || is_dev_server(url, dev_server.as_ref())
        })
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .build()?;
    Ok(())
}

/// Whether the address is the bundled page.
pub(crate) fn navigation_allowed(url: &Url) -> bool {
    // Windows' web view can't load a scheme of its own, so Tauri uses a host.
    let (scheme, host) = if cfg!(windows) {
        ("http", "tauri.localhost")
    } else {
        ("tauri", "localhost")
    };
    url.scheme() == scheme && url.host_str() == Some(host) && url.port().is_none()
}

/// Where `tauri dev` serves the page. None in every build that has the page in
/// it, and in every release build.
fn dev_server(config: &Config) -> Option<Url> {
    if cfg!(debug_assertions) && tauri::is_dev() {
        config.build.dev_url.clone()
    } else {
        None
    }
}

fn is_dev_server(url: &Url, dev_server: Option<&Url>) -> bool {
    dev_server.is_some_and(|server| url.origin() == server.origin())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::{Value, json};
    use tauri::ipc::Channel;
    use tauri::test::{mock_builder, mock_context, noop_assets};

    use super::*;
    use crate::document::{CloseOutcome, DocumentError};

    fn url(text: &str) -> Url {
        text.parse().unwrap()
    }

    /// The mock runtime never closes a window, so this asks as both handlers do.
    #[test]
    fn unsaved_work_keeps_the_app_open() {
        let app = mock_builder().build(mock_context(noop_assets())).unwrap();
        app.manage(document::tests::unsaved());
        app.manage(Notices::default());
        let told = Arc::new(Mutex::new(Vec::new()));
        let sink = told.clone();
        let channel = Channel::new(move |body| {
            let notice: Value = body.deserialize().unwrap();
            sink.lock().unwrap().push(notice);
            Ok(())
        });
        app.state::<Notices>().watch(channel, false);

        // Nobody could answer without a window.
        assert!(may_end(app.handle()));
        assert!(told.lock().unwrap().is_empty());

        open_window(app.handle()).unwrap();
        assert!(!may_end(app.handle()));
        assert_eq!(*told.lock().unwrap(), [json!({ "kind": "closeAsked" })]);
        // The person gives the work up, and the app ends.
        let closed = app.state::<Documents>().close(true);
        assert_eq!(closed, (CloseOutcome::Closed, true));
        assert!(may_end(app.handle()));
        assert_eq!(told.lock().unwrap().len(), 1);
    }

    #[test]
    fn an_update_waits_for_unsaved_work_and_keeps_new_work_away() {
        let app = mock_builder().build(mock_context(noop_assets())).unwrap();
        app.manage(document::tests::unsaved());
        let documents = app.state::<Documents>();
        let may_replace = may_replace(app.handle());
        assert!(may_replace().is_none());
        assert_eq!(documents.may_open(), Ok(false));

        documents.close(true);
        let held = may_replace().unwrap();
        assert_eq!(documents.may_open(), Err(DocumentError::Updating));
        // The update failed.
        drop(held);
        assert_eq!(documents.may_open(), Ok(true));
    }

    #[test]
    fn navigation_stays_in_the_app() {
        let (own, of_another_platform) = if cfg!(windows) {
            ("http://tauri.localhost", "tauri://localhost")
        } else {
            ("tauri://localhost", "http://tauri.localhost")
        };
        for path in ["", "/", "/index.html?a=b#c"] {
            let address = format!("{own}{path}");
            assert!(navigation_allowed(&url(&address)), "{address}");
        }
        for address in [
            of_another_platform,
            "https://example.com",
            "https://tauri.localhost/",
            "http://tauri.localhost:8080/",
            "http://tauri.localhost.example.com/",
            "tauri://localhost:8080/",
            "tauri://localhost.example.com/",
            "tauri://example.com/",
            "http://localhost:1420/",
            "file:///",
            "javascript:alert(1)",
            "data:text/html,text",
            "blob:tauri://localhost/1",
            "about:blank",
        ] {
            assert!(!navigation_allowed(&url(address)), "{address}");
        }
    }

    #[test]
    fn dev_server_is_allowed_only_if_there_is_one() {
        let server = url("http://localhost:1420/");
        let page = url("http://localhost:1420/index.html");
        assert!(is_dev_server(&page, Some(&server)));
        assert!(!is_dev_server(&page, None));
        for address in [
            "http://localhost:1421/",
            "https://localhost:1420/",
            "http://example.com:1420/",
            "file:///",
            "data:text/html,text",
        ] {
            assert!(!is_dev_server(&url(address), Some(&server)), "{address}");
        }
    }
}
