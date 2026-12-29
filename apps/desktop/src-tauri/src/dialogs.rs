//! The system's file dialogs. Only Rust shows them, so the page never sees a path.

use std::path::PathBuf;

use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_dialog::{DialogExt, FileDialogBuilder};

/// Asks the person for a file. The tests answer without a dialog.
pub trait Dialogs<R: Runtime>: Send + Sync {
    /// The PDF to open, or `None` if the person cancelled. Waits for the answer,
    /// so it is never called on the window's thread or in async code.
    fn pick_pdf(&self, app: &AppHandle<R>) -> Option<PathBuf>;

    /// Where to save the copy, or `None` if the person cancelled. The dialog
    /// begins with this name, and asks before a file that is there is replaced.
    /// Waits for the answer in the same way.
    fn save_target(&self, app: &AppHandle<R>, name: &str) -> Option<PathBuf>;
}

/// The dialogs of the operating system.
pub struct SystemDialogs;

impl<R: Runtime> Dialogs<R> for SystemDialogs {
    fn pick_pdf(&self, app: &AppHandle<R>) -> Option<PathBuf> {
        pdf_dialog(app).blocking_pick_file()?.into_path().ok()
    }

    fn save_target(&self, app: &AppHandle<R>, name: &str) -> Option<PathBuf> {
        let dialog = pdf_dialog(app).set_file_name(name);
        dialog.blocking_save_file()?.into_path().ok()
    }
}

/// A dialog for PDFs, over the app's window.
fn pdf_dialog<R: Runtime>(app: &AppHandle<R>) -> FileDialogBuilder<R> {
    // GTK takes the case as it is.
    let mut dialog = app.dialog().file().add_filter("PDF", &["pdf", "PDF"]);
    if let Some(window) = app.get_webview_window("main") {
        dialog = dialog.set_parent(&window);
    }
    dialog
}
