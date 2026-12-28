//! The built app as a worker (Plan 4.2 spec §5). `Echo` exists only in the
//! unit tests, so these give it headers that it must refuse, each with its
//! own exit code and without a byte of answer.
#![cfg(target_os = "linux")]

use std::io::{Read, Write};
use std::process::{Command, ExitStatus, Stdio};

use serde_json::{Value, json};
use signxline_desktop_lib::worker::{EXIT_ORPHANED, EXIT_REQUEST, EXIT_VERSION, WORKER_FLAG};

/// Starts the app as a worker, as the app does, gives it `header` as its one
/// JSON frame, and returns what it wrote and how it ended.
fn run_worker(header: &Value) -> (Vec<u8>, ExitStatus) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_signxline-desktop"))
        .arg(WORKER_FLAG)
        .env_clear()
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // A tag, a length of eight bytes in big-endian order, then the JSON.
    let body = serde_json::to_vec(header).unwrap();
    let mut frame = vec![b'J'];
    frame.extend_from_slice(&(body.len() as u64).to_be_bytes());
    frame.extend_from_slice(&body);
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&frame).unwrap();
    drop(stdin);
    let mut out = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut out).unwrap();
    (out, child.wait().unwrap())
}

#[test]
fn another_version_ends_the_worker_without_an_answer() {
    let header = json!({ "version": 2, "parent": std::process::id(), "request": {} });
    let (out, status) = run_worker(&header);
    assert!(out.is_empty(), "{} bytes", out.len());
    assert_eq!(status.code(), Some(i32::from(EXIT_VERSION)));
}

#[test]
fn an_unknown_request_ends_the_worker_without_an_answer() {
    let header = json!({
        "version": 1,
        "parent": std::process::id(),
        "request": { "unknown": {} }
    });
    let (out, status) = run_worker(&header);
    assert!(out.is_empty(), "{} bytes", out.len());
    assert_eq!(status.code(), Some(i32::from(EXIT_REQUEST)));
}

#[test]
fn another_parent_ends_the_worker_without_an_answer() {
    let header = json!({
        "version": 1,
        "parent": std::process::id().wrapping_add(1),
        "request": {}
    });
    let (out, status) = run_worker(&header);
    assert!(out.is_empty(), "{} bytes", out.len());
    assert_eq!(status.code(), Some(i32::from(EXIT_ORPHANED)));
}
