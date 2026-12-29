//! The system's file dialogs. Only Rust shows them, so the page never sees a path.

use std::path::PathBuf;

use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_dialog::DialogExt;

/// Asks the person for a file. The tests answer without a dialog.
pub trait Dialogs<R: Runtime>: Send + Sync {
    /// The PDF to open, or `None` if the person cancelled. Waits for the answer,
    /// so it is never called on the window's thread or in async code.
    fn pick_pdf(&self, app: &AppHandle<R>) -> Option<PathBuf>;
}

/// The dialogs of the operating system.
pub struct SystemDialogs;

impl<R: Runtime> Dialogs<R> for SystemDialogs {
    fn pick_pdf(&self, app: &AppHandle<R>) -> Option<PathBuf> {
        // GTK takes the case as it is.
        let mut dialog = app.dialog().file().add_filter("PDF", &["pdf", "PDF"]);
        if let Some(window) = app.get_webview_window("main") {
            dialog = dialog.set_parent(&window);
        }
        dialog.blocking_pick_file()?.into_path().ok()
    }
}
