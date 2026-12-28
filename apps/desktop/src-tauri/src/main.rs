#![forbid(unsafe_code)]
// Without this, Windows opens a console next to the window. Debug builds keep
// it for their output.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::ffi::OsString;

use signxline_desktop_lib::worker;

fn main() -> tauri::Result<()> {
    // A worker before anything else: no Tauri, no window, no log.
    let args: Vec<OsString> = std::env::args_os().collect();
    if worker::is_worker(&args) {
        std::process::exit(worker::main());
    }
    signxline_desktop_lib::run()
}
