//! The signxline desktop app.
#![forbid(unsafe_code)]

mod commands;
#[doc(hidden)]
pub mod items;
mod log;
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

use commands::{PageLog, UrlOpener};
use settings::SettingsStore;
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Builder, Config, Manager, Runtime, Url, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;
use workers::{Deadlines, WorkerCommand, Workers};

/// Opens the window and returns when the app is closed.
pub fn run() -> tauri::Result<()> {
    configure_with_workers(
        Builder::default(),
        |app, url| app.opener().open_url(url, None::<&str>).is_ok(),
        WorkerCommand::app(),
    )
    .run(tauri::generate_context!())
}

/// [`configure_with_workers`] with the app itself as the worker. The tests
/// that call it start no worker.
#[doc(hidden)]
pub fn configure<R: Runtime>(
    builder: Builder<R>,
    open_url: impl Fn(&AppHandle<R>, &str) -> bool + Send + Sync + 'static,
) -> Builder<R> {
    configure_with_workers(builder, open_url, WorkerCommand::app())
}

/// Everything the app registers. The tests call it too, with Tauri's mock
/// runtime, an `open_url` that opens nothing and a worker of their own.
/// `open_url` returns whether it worked.
#[doc(hidden)]
pub fn configure_with_workers<R: Runtime>(
    builder: Builder<R>,
    open_url: impl Fn(&AppHandle<R>, &str) -> bool + Send + Sync + 'static,
    worker: WorkerCommand,
) -> Builder<R> {
    builder
        // Without its script for links: the page has none that leave the app.
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        .manage(PageLog::default())
        .manage(UrlOpener(Box::new(open_url)))
        .manage(Workers::new(worker, Deadlines::APP))
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::check_for_update,
            commands::get_settings,
            commands::get_update_state,
            commands::install_update,
            commands::licences,
            commands::open_download_page,
            commands::page_error,
            commands::page_ready,
            commands::set_auto_check,
        ])
        .setup(|app| {
            start(app.handle());
            update::start(app.handle())?;
            // Only now, because the page asks for all of this at once.
            open_window(app.handle())?;
            Ok(())
        })
}

/// Starts the log and loads the settings. Neither can stop the app: without a
/// folder it runs without a log, or with the default settings.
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
    app.manage(settings);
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
    use super::*;

    fn url(text: &str) -> Url {
        text.parse().unwrap()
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
