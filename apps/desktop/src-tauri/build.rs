/// Every command the page may call. Without this list, Tauri lets each local
/// page call each command. `tests/security.rs` compares it with the registered
/// commands and with the capability file.
const COMMANDS: &[&str] = &[
    "app_info",
    "check_for_update",
    "close_document",
    "document",
    "get_settings",
    "get_update_state",
    "install_update",
    "licences",
    "open_document",
    "open_download_page",
    "page_error",
    "page_image",
    "page_ready",
    "save_copy",
    "set_auto_check",
    "set_signature",
    "set_values",
    "watch",
];

fn main() {
    let manifest = tauri_build::AppManifest::new().commands(COMMANDS);
    let attributes = tauri_build::Attributes::new().app_manifest(manifest);
    if let Err(error) = tauri_build::try_build(attributes) {
        panic!("{error:#}");
    }
}
