/// Every command the page may call. Without this list, Tauri lets each local
/// page call each command. `tests/security.rs` compares it with the registered
/// commands and with the capability file.
const COMMANDS: &[&str] = &[
    "app_info",
    "check_for_update",
    "get_settings",
    "get_update_state",
    "install_update",
    "licences",
    "open_download_page",
    "page_error",
    "page_ready",
    "set_auto_check",
];

fn main() {
    let manifest = tauri_build::AppManifest::new().commands(COMMANDS);
    let attributes = tauri_build::Attributes::new().app_manifest(manifest);
    if let Err(error) = tauri_build::try_build(attributes) {
        panic!("{error:#}");
    }
}
