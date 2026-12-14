#![forbid(unsafe_code)]
// Without this, Windows opens a console next to the window. Debug builds keep
// it for their output.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> tauri::Result<()> {
    signxline_desktop_lib::run()
}
