//! The built app as a worker (Plan 4.2 spec §5). The unit tests give a worker
//! of their own every request. These give the app itself headers that it must
//! refuse, with an exit code that says why and without a byte of answer, and one
//! page to draw.
#![cfg(target_os = "linux")]

use std::io::{Cursor, Read, Write};
use std::process::{Command, ExitStatus, Stdio};

use lopdf::{Document, Object, dictionary};
use serde_json::{Value, json};
use signxline_desktop_lib::worker::{EXIT_ORPHANED, EXIT_REQUEST, EXIT_VERSION, WORKER_FLAG};

/// A tag, a length of eight bytes in big-endian order, then the body.
fn frame(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut frame = vec![tag];
    frame.extend_from_slice(&(body.len() as u64).to_be_bytes());
    frame.extend_from_slice(body);
    frame
}

/// Splits the first frame off: its tag, its body and what follows.
fn split_frame(bytes: &[u8]) -> (u8, &[u8], &[u8]) {
    let (header, rest) = bytes.split_at(9);
    let length = u64::from_be_bytes(header[1..].try_into().unwrap());
    let (body, rest) = rest.split_at(usize::try_from(length).unwrap());
    (header[0], body, rest)
}

/// Starts the app as a worker, as the app does, gives it `header` as its one
/// JSON frame and then these bytes frames, and returns what it wrote and how
/// it ended.
fn run_worker(header: &Value, bytes: &[Vec<u8>]) -> (Vec<u8>, ExitStatus) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_signxline-desktop"))
        .arg(WORKER_FLAG)
        .env_clear()
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let json = serde_json::to_vec(header).unwrap();
    stdin.write_all(&frame(b'J', &json)).unwrap();
    for body in bytes {
        stdin.write_all(&frame(b'B', body)).unwrap();
    }
    drop(stdin);
    let mut out = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut out).unwrap();
    (out, child.wait().unwrap())
}

/// A file with one empty Letter page.
fn one_page() -> Vec<u8> {
    let mut file = Document::with_version("1.7");
    let tree = file.new_object_id();
    let page = file.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => tree,
        "MediaBox" => [0, 0, 612, 792].map(Object::from).to_vec(),
    });
    let kids = dictionary! { "Type" => "Pages", "Count" => 1, "Kids" => vec![page.into()] };
    file.set_object(tree, kids);
    let root = file.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
    file.trailer.set("Root", root);
    let mut bytes = Vec::new();
    file.save_to(&mut bytes).unwrap();
    bytes
}

#[test]
fn another_version_ends_the_worker_without_an_answer() {
    let header = json!({ "version": 2, "parent": std::process::id(), "request": {} });
    let (out, status) = run_worker(&header, &[]);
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
    let (out, status) = run_worker(&header, &[]);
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
    let (out, status) = run_worker(&header, &[]);
    assert!(out.is_empty(), "{} bytes", out.len());
    assert_eq!(status.code(), Some(i32::from(EXIT_ORPHANED)));
}

/// The app never sends these. The worker checks for itself, once it has read
/// the whole request.
#[test]
fn a_page_that_cannot_be_asked_for_ends_the_worker_without_an_answer() {
    for (page, width) in [(1, 0), (0, 100)] {
        let header = json!({
            "version": 1,
            "parent": std::process::id(),
            "request": { "render": { "page": page, "width": width } }
        });
        let (out, status) = run_worker(&header, &[one_page()]);
        assert!(out.is_empty(), "{} bytes", out.len());
        let expected = Some(i32::from(EXIT_REQUEST));
        assert_eq!(status.code(), expected, "page {page}, width {width}");
    }
}

/// The PDF engine would answer each of these, with a refusal or with a copy. Only
/// the worker's own check of the request stops them.
#[test]
fn values_out_of_range_end_the_worker_without_an_answer() {
    let build = |space: usize, seconds: i64| {
        let id = "offline-0123456789abcdef";
        json!({ "build": { "items": [], "space": space, "seconds": seconds, "id": id } })
    };
    let run = |request: &Value| {
        let header = json!({ "version": 1, "parent": std::process::id(), "request": request });
        run_worker(&header, &[one_page()])
    };
    // The same request with values that are in range has a copy.
    let (out, status) = run(&build(0, 0));
    assert_eq!(status.code(), Some(0));
    let (tag, answer, rest) = split_frame(&out);
    assert_eq!(tag, b'J');
    assert_eq!(answer, br#"{"ok":{"built":{"space":null}}}"#);
    let (tag, copy, rest) = split_frame(rest);
    assert_eq!(tag, b'B');
    assert!(copy.starts_with(b"%PDF-"));
    assert!(rest.is_empty(), "{} bytes more", rest.len());

    for request in [
        json!({ "render": { "page": 1, "width": 8193 } }),
        build(131_073, 0),
        // The first second of the year 10000. Without a space, nothing writes it.
        build(0, 253_402_300_800),
    ] {
        let (out, status) = run(&request);
        assert!(out.is_empty(), "{} bytes: {request}", out.len());
        let expected = Some(i32::from(EXIT_REQUEST));
        assert_eq!(status.code(), expected, "{request}");
    }
}

/// Only the engine knows how many pages there are.
#[test]
fn a_page_past_the_end_ends_the_worker_without_an_answer() {
    let header = json!({
        "version": 1,
        "parent": std::process::id(),
        "request": { "render": { "page": 2, "width": 100 } }
    });
    let (out, status) = run_worker(&header, &[one_page()]);
    assert!(out.is_empty(), "{} bytes", out.len());
    assert_eq!(status.code(), Some(i32::from(EXIT_REQUEST)));
}

#[test]
fn the_built_app_renders_a_page() {
    let header = json!({
        "version": 1,
        "parent": std::process::id(),
        "request": { "render": { "page": 1, "width": 100 } }
    });
    let (out, status) = run_worker(&header, &[one_page()]);
    assert_eq!(status.code(), Some(0));
    let (tag, answer, rest) = split_frame(&out);
    assert_eq!(tag, b'J');
    assert_eq!(answer, br#"{"ok":"rendered"}"#);
    let (tag, png, rest) = split_frame(rest);
    assert_eq!(tag, b'B');
    assert!(rest.is_empty(), "{} bytes more", rest.len());
    let mut reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!(info.width, 100);
}
