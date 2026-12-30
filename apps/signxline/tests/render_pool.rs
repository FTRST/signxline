//! The render pool (Plan 1.4b Task 8; spec §10.1, §10.3 to §10.6): its
//! slots, limits, caps and outcomes, through the real `signxline` binary or
//! fake children.
//!
//! Linux only (spec §14): the limits and the parent-death signal are.
//!
//! A fake child is a `#!/bin/sh` script, written once by [`scripts`] into a
//! directory under `CARGO_TARGET_TMPDIR` (the system temporary directory
//! may be mounted `noexec`). Each script exits 0 at once on `--probe`.
//! Most of them misbehave only when started with the CPU-time limit
//! [`FAKE_CPU`], which a pool with [`fake_config`] gives to requests of kind
//! `Prepare`; started with any other limit they `exec` the real binary. So
//! "then a normal request" runs on the same pool, on another slot kind with
//! that kind's default limits, and is served by the real binary.

#![cfg(target_os = "linux")]

#[path = "../../../crates/signxline-api/tests/common/pdf.rs"]
mod pdf;

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write as _};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use signxline::ServeRole;
use signxline::config::RenderConfig;
use signxline::render::child::EXIT_SETUP;
use signxline::render::html::HTML_REPLY_CAP;
use signxline::render::pool::{RenderPool, WorkerExe};
use signxline::render::protocol::{
    FIELDS_CAP, IMAGE_CAP, JSON_CAP, PNG_SIGNATURE, REQUEST_CAP, TAG_BYTES, TAG_JSON,
    WINDOW_IMAGE_CAP, WireReply, done_reply, ok_reply, png_size, rewrite_cap,
};
use signxline_api::render::{
    Call, OutOfTime, PdfFailure, RenderError, RenderFailure, RenderKind, RenderOutput,
    RenderRequest, Renderer, Reply, Slot, for_account, run_until,
};
use signxline_core::AccountId;
use signxline_core::geometry::PageBox;
use signxline_core::page_image::ImageRule;
use signxline_core::tabs::anchor::AnchorQueryKey;

const EXE: &str = env!("CARGO_BIN_EXE_signxline");

/// `api.document_max_bytes` by default.
const DOCUMENT_MAX: u64 = 26_214_400;

/// The document limit of the pools of `caps_through_the_pool`, so that the
/// cap of a rewritten document is small.
const SMALL_DOCUMENT_MAX: u64 = 4096;

/// The CPU-time limit on which a fake script misbehaves.
const FAKE_CPU: u64 = 7;

// ---------------------------------------------------------------- scripts

/// Bytes as a `printf` command: letters, digits and a few signs as they
/// are, every other byte as a three-digit octal escape.
fn printf(bytes: &[u8]) -> String {
    let mut out = String::from("printf '");
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || b" {}[]:,\".-_".contains(&byte) {
            out.push(byte as char);
        } else {
            let _ = write!(out, "\\{byte:03o}");
        }
    }
    out.push_str("'\n");
    out
}

fn header(tag: u8, len: u64) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend_from_slice(&u32::try_from(len).expect("a frame length").to_be_bytes());
    out
}

fn frame(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = header(tag, body.len() as u64);
    out.extend_from_slice(body);
    out
}

fn json_frame(reply: &WireReply) -> Vec<u8> {
    frame(TAG_JSON, &serde_json::to_vec(reply).expect("a reply"))
}

fn done() -> Vec<u8> {
    json_frame(&done_reply())
}

fn letter_box() -> PageBox {
    PageBox {
        number: 1,
        width: 612.0,
        height: 792.0,
        rotation: 0,
    }
}

fn pages_reply() -> Vec<u8> {
    json_frame(&ok_reply(&Reply::Pages(vec![letter_box()])).0)
}

fn image_reply(width: u32, height: u32) -> Vec<u8> {
    json_frame(
        &ok_reply(&Reply::Image {
            page: 1,
            width,
            height,
            png: Bytes::new(),
        })
        .0,
    )
}

/// The 24 bytes `png_size` reads: the signature and an `IHDR` header.
fn png_header(width: u32, height: u32) -> Vec<u8> {
    let mut out = PNG_SIGNATURE.to_vec();
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(b"IHDR");
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out
}

/// `count` zero bytes on stdout, or spaces with `spaces`.
fn zeros(count: u64, spaces: bool) -> String {
    if spaces {
        format!("/usr/bin/head -c {count} /dev/zero | /usr/bin/tr '\\000' ' '\n")
    } else {
        format!("/usr/bin/head -c {count} /dev/zero\n")
    }
}

const STAY: &str = "exec /bin/sleep 600\n";

/// The first lines of a script: `--probe` exits 0; with `fake`, any CPU
/// limit but a multiple of [`FAKE_CPU`] starts the real binary in its place. The pool's
/// arguments are `render-worker --parent P --memory-mib M --cpu-secs C`.
fn prelude(fake: bool) -> String {
    let mut text = String::from("#!/bin/sh\n[ \"$1\" = --probe ] && exit 0\n");
    if fake {
        let _ = writeln!(text, "[ $(($7 % {FAKE_CPU})) = 0 ] || exec '{EXE}' \"$@\"");
    }
    text
}

/// Every script, by name.
fn script_texts() -> Vec<(&'static str, String)> {
    let fake = |body: String| prelude(true) + &body;
    let rewrite = rewrite_cap(SMALL_DOCUMENT_MAX);
    let rewritten = json_frame(&ok_reply(&Reply::Rewritten(Bytes::new())).0);
    let fields_prefix = br#"{"ok":{"fields":[]}}"#;
    let image_at_cap = |cap: u64| {
        let mut head = image_reply(480, 621);
        head.extend(header(TAG_BYTES, cap));
        head.extend(png_header(480, 621));
        printf(&head) + &zeros(cap - 24, false) + &printf(&done()) + "exit 0\n"
    };
    let image_over = |cap: u64| {
        let mut head = image_reply(480, 621);
        head.extend(header(TAG_BYTES, cap + 1));
        printf(&head) + STAY
    };
    let png_of = |with_open: bool| {
        let mut out = Vec::new();
        if with_open {
            out.extend(pages_reply());
        }
        out.extend(image_reply(480, 620));
        out.extend(frame(TAG_BYTES, &png_header(480, 620)));
        out.extend(done());
        printf(&out) + "exit 0\n"
    };
    vec![
        // Reads nothing and stays.
        ("sleeper", fake(STAY.to_owned())),
        // Reads the request, says so in a file beside the script, and stays.
        (
            "reader",
            fake(format!("/bin/cat > /dev/null\n: > \"$0.read\"\n{STAY}")),
        ),
        // A `J` header one byte over `JSON_CAP`, and no body.
        (
            "over_json",
            fake(printf(&header(TAG_JSON, JSON_CAP + 1)) + STAY),
        ),
        // The reply to an HTML source, one byte over its cap.
        (
            "html_over",
            fake(format!(
                "/bin/cat > /dev/null\n{}{STAY}",
                printf(&header(TAG_JSON, HTML_REPLY_CAP + 1))
            )),
        ),
        (
            "marker",
            fake(printf(&frame(TAG_JSON, br#"{"err":"MARKER-11"}"#)) + "exit 0\n"),
        ),
        (
            "stamped",
            fake(printf(&json_frame(&ok_reply(&Reply::Stamped).0)) + &printf(&done()) + "exit 0\n"),
        ),
        ("open_then_9", fake(printf(&pages_reply()) + "exit 9\n")),
        ("sigkill", fake("kill -9 $$\n".to_owned())),
        ("sigxcpu", fake("kill -XCPU $$\n".to_owned())),
        ("sigabrt", fake("kill -ABRT $$\n".to_owned())),
        ("exit_9", fake("exit 9\n".to_owned())),
        // The real child, told of a parent that is not its own.
        (
            "orphaned",
            fake(format!(
                "exec '{EXE}' render-worker --parent 4000000000 --memory-mib 2048 --cpu-secs 7\n"
            )),
        ),
        ("setup_failed", fake(format!("exit {EXIT_SETUP}\n"))),
        ("sigterm", fake("kill -TERM $$\n".to_owned())),
        ("sigint", fake("kill -INT $$\n".to_owned())),
        ("sighup", fake("kill -HUP $$\n".to_owned())),
        ("png_open", fake(png_of(true))),
        ("png_given", fake(png_of(false))),
        (
            "fields_at_cap",
            fake({
                let mut head = header(TAG_JSON, FIELDS_CAP);
                head.extend_from_slice(fields_prefix);
                printf(&head)
                    + &zeros(FIELDS_CAP - fields_prefix.len() as u64, true)
                    + &printf(&done())
                    + "exit 0\n"
            }),
        ),
        (
            "fields_over",
            fake(printf(&header(TAG_JSON, FIELDS_CAP + 1)) + STAY),
        ),
        (
            "rewrite_at_cap",
            fake({
                let mut head = rewritten.clone();
                head.extend(header(TAG_BYTES, rewrite));
                printf(&head) + &zeros(rewrite, false) + &printf(&done()) + "exit 0\n"
            }),
        ),
        (
            "rewrite_over",
            fake({
                let mut head = rewritten.clone();
                head.extend(header(TAG_BYTES, rewrite + 1));
                printf(&head) + STAY
            }),
        ),
        ("image_at_cap", fake(image_at_cap(IMAGE_CAP))),
        ("image_over", fake(image_over(IMAGE_CAP))),
        ("window_at_cap", fake(image_at_cap(WINDOW_IMAGE_CAP))),
        // Inside a window: a first image, then the second image's reply and,
        // where its `B` frame is due, a `J` header past the budget.
        (
            "window_wrong_tag",
            fake({
                let mut out = image_reply(480, 621);
                out.extend(frame(TAG_BYTES, &png_header(480, 621)));
                out.extend(image_reply(480, 621));
                out.extend(header(TAG_JSON, 100));
                printf(&out) + STAY
            }),
        ),
        ("window_over", fake(image_over(WINDOW_IMAGE_CAP))),
        // Always the real binary.
        (
            "passthrough",
            prelude(false) + &format!("exec '{EXE}' \"$@\"\n"),
        ),
        (
            "changing",
            prelude(false) + &format!("exec '{EXE}' \"$@\"\n"),
        ),
        // Renamed over `changing` by `changed_exe_refused`.
        ("replacement", prelude(false) + "exit 1\n"),
    ]
}

/// Writes each file with its mode and closes it before the next.
fn write_script(path: &Path, text: &str) {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(path)
        .expect("create a script");
    file.write_all(text.as_bytes()).expect("write a script");
    drop(file);
}

/// Starts a script once with `--probe`. Linux refuses to start a file that
/// any process holds open for writing (`ETXTBSY`), and a child forked by
/// another test thread while a script's write descriptor was open keeps it
/// until its own `exec` (rust-lang/rust#114554): at most 5 retries, 100 ms
/// apart. Only this helper retries; the pool never does.
fn probe(path: &Path) {
    let mut retries = 0;
    loop {
        match std::process::Command::new(path).arg("--probe").status() {
            Ok(status) => {
                assert!(status.success(), "{}: {status:?}", path.display());
                return;
            }
            Err(e) if e.raw_os_error() == Some(26) && retries < 5 => {
                retries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => panic!("{} does not start: {e}", path.display()),
        }
    }
}

/// The scripts' directory: every script written once, before any test of
/// this file spawns, and each started once. Every test calls it before its
/// first spawn.
fn scripts() -> &'static Path {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::Builder::new()
            .prefix("render-pool-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .expect("a directory for the scripts");
        let texts = script_texts();
        for (name, text) in &texts {
            write_script(&dir.path().join(name), text);
        }
        for (name, _) in &texts {
            probe(&dir.path().join(name));
        }
        dir
    })
    .path()
}

fn script(name: &str) -> PathBuf {
    scripts().join(name)
}

// ---------------------------------------------------------------- helpers

fn width_480() -> ImageRule {
    ImageRule {
        max_width: Some(480),
        ..ImageRule::default()
    }
}

fn at_72() -> ImageRule {
    ImageRule {
        dpi: Some(72),
        ..ImageRule::default()
    }
}

fn request(kind: RenderKind, slot: Slot, document: Vec<u8>, calls: Vec<Call>) -> RenderRequest {
    RenderRequest {
        kind,
        slot,
        document: Bytes::from(document),
        page_sizes: None,
        calls,
        window_budget: None,
    }
}

/// What a fake script misbehaves on: kind `Prepare` on the `Send` slot.
fn fake_request(calls: Vec<Call>) -> RenderRequest {
    request(RenderKind::Prepare, Slot::Send, pdf::letter(), calls)
}

/// Runs `work` for an account of its own (#73): a `Send` slot is taken
/// within its account's share, and a fresh account's share is free, so a
/// test of the process's slots sees those slots alone.
async fn own_account<F: std::future::Future>(work: F) -> F::Output {
    for_account(AccountId::new(), work).await
}

/// A normal page request: kind `Image` on the `Image` slot, with the image
/// limits.
fn normal() -> RenderRequest {
    request(
        RenderKind::Image,
        Slot::Image,
        pdf::letter(),
        vec![
            Call::Open,
            Call::Render {
                page: 1,
                rule: width_480(),
            },
        ],
    )
}

/// The Letter page's list and its 480-wide image.
fn assert_letter_480(output: &RenderOutput) {
    assert_eq!(output.error, None, "{output:?}");
    assert!(!output.window_ended);
    match &output.replies[..] {
        [
            Reply::Pages(pages),
            Reply::Image {
                page,
                width,
                height,
                png,
            },
        ] => {
            let sizes: Vec<(u32, f64, f64, u16)> = pages
                .iter()
                .map(|p| (p.number, p.width, p.height, p.rotation))
                .collect();
            assert_eq!(sizes, vec![(1, 612.0, 792.0, 0)]);
            assert_eq!((*page, *width, *height), (1, 480, 621));
            assert_eq!(png_size(png), Some((480, 621)));
        }
        other => panic!("{other:?}"),
    }
}

async fn assert_normal(pool: &RenderPool) {
    let output = pool
        .run(normal())
        .await
        .unwrap_or_else(|e| panic!("the normal request failed: {e:?}"));
    assert_letter_480(&output);
}

fn pool_over(config: RenderConfig, exe: WorkerExe) -> Arc<RenderPool> {
    RenderPool::new(&config, exe, DOCUMENT_MAX, ServeRole::All)
}

fn real_pool(config: RenderConfig) -> Arc<RenderPool> {
    pool_over(config, WorkerExe::given(EXE))
}

fn fake_config() -> RenderConfig {
    RenderConfig {
        prepare_cpu_secs: FAKE_CPU,
        ..RenderConfig::default()
    }
}

fn fake_pool(name: &str) -> Arc<RenderPool> {
    pool_over(fake_config(), WorkerExe::given(script(name)))
}

/// The process IDs of the children the pool starts.
fn spawns(pool: &RenderPool) -> Arc<Mutex<Vec<u32>>> {
    let pids = Arc::new(Mutex::new(Vec::new()));
    let seen = pids.clone();
    pool.on_spawn(Box::new(move |pid| seen.lock().unwrap().push(pid)));
    pids
}

fn last(pids: &Mutex<Vec<u32>>) -> u32 {
    *pids.lock().unwrap().last().expect("a child was started")
}

/// No `/proc/<pid>` entry, or one whose state is `Z`.
fn is_gone(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(_) => true,
        Ok(stat) => stat
            .rsplit_once(") ")
            .is_some_and(|(_, rest)| rest.starts_with('Z')),
    }
}

/// How long a test waits for what must happen at some point: only there to
/// end a test that hangs, so generous.
const HANG: Duration = Duration::from_secs(300);

fn assert_goes(pid: u32) {
    let started = Instant::now();
    while !is_gone(pid) {
        assert!(started.elapsed() <= HANG, "process {pid} still runs");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The limit under test was not cut short. That it ended the request at all
/// is what the outcome says; how soon after is not judged (CONTRIBUTING.md,
/// "Tests that depend on speed").
fn assert_not_before(elapsed: Duration, limit_secs: u64) {
    assert!(
        elapsed >= Duration::from_secs(limit_secs),
        "{elapsed:?} is less than {limit_secs} s"
    );
}

/// Runs what `wanted` gives until a child was started in time to be judged
/// (a slow start is `Unavailable`), so that a slow machine fails no test of
/// a short wall clock. The time is that of the last run.
async fn run_started(
    pool: &RenderPool,
    wanted: impl Fn() -> RenderRequest,
) -> (Result<RenderOutput, RenderError>, Duration) {
    let first = Instant::now();
    loop {
        let started = Instant::now();
        let result = own_account(pool.run(wanted())).await;
        let slow = matches!(&result, Err(e) if e.failure == RenderFailure::Unavailable);
        if !slow {
            return (result, started.elapsed());
        }
        assert!(first.elapsed() <= HANG, "no child starts in time");
    }
}

fn failure(result: Result<RenderOutput, RenderError>) -> RenderError {
    match result {
        Err(error) => error,
        Ok(output) => panic!("expected a failure: {output:?}"),
    }
}

/// A Letter page that draws form `X1` `counts[0]` times; each form `Xi`
/// draws `X(i+1)` `counts[i]` times, and the last fills a small square. The
/// test writer of `pdf.rs` gives a form no XObjects of its own, so this one
/// writes the file itself.
fn nested_forms(counts: &[usize]) -> Vec<u8> {
    fn draws(name: &str, times: usize) -> Vec<u8> {
        format!("/{name} Do\n").repeat(times).into_bytes()
    }
    fn stream(entries: &str, data: &[u8]) -> Vec<u8> {
        let mut body = format!("<<{entries} /Length {}>>\nstream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        body
    }
    let mut objects = vec![
        b"<</Type/Catalog /Pages 2 0 R>>".to_vec(),
        b"<</Type/Pages /Count 1 /Kids [3 0 R]>>".to_vec(),
        b"<</Type/Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources <</XObject <</X1 5 0 R>>>> /Contents 4 0 R>>".to_vec(),
        stream("", &draws("X1", counts[0])),
    ];
    for level in 1..=counts.len() {
        let id = 4 + level;
        let (resources, content) = match counts.get(level) {
            Some(&times) => (
                format!("<</XObject <</X{} {} 0 R>>>>", level + 1, id + 1),
                draws(&format!("X{}", level + 1), times),
            ),
            None => ("<<>>".to_owned(), b"0 0 1 1 re f".to_vec()),
        };
        objects.push(stream(
            &format!("/Type/XObject /Subtype/Form /BBox [0 0 612 792] /Resources {resources}"),
            &content,
        ));
    }
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    let size = objects.len() + 1;
    let mut table = format!("xref\n0 {size}\n0000000000 65535 f \n");
    for offset in offsets {
        let _ = writeln!(table, "{offset:010} 00000 n ");
    }
    let _ = write!(
        table,
        "trailer\n<</Size {size} /Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n"
    );
    out.extend_from_slice(table.as_bytes());
    out
}

/// `open`, then page 1 by this rule.
fn open_and_render(rule: ImageRule) -> Vec<Call> {
    vec![Call::Open, Call::Render { page: 1, rule }]
}

// ------------------------------------------------------------------ tests

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn round_trip_through_the_pool() {
    scripts();
    let pool = real_pool(RenderConfig::default());
    let output = own_account(pool.run(request(
        RenderKind::Prepare,
        Slot::Send,
        pdf::letter(),
        open_and_render(width_480()),
    )))
    .await
    .expect("the request is served");
    assert_letter_480(&output);
}

/// A million fills: `A` 1000 times, each drawing `B` 1000 times. If the
/// render finishes within the limit on a fast machine, the counts go up,
/// never the limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cpu_limit_kills_and_pool_recovers() {
    scripts();
    let pool = real_pool(RenderConfig {
        prepare_cpu_secs: 1,
        prepare_wall_secs: 30,
        ..RenderConfig::default()
    });
    let started = Instant::now();
    let result = own_account(pool.run(request(
        RenderKind::Prepare,
        Slot::Send,
        nested_forms(&[1000, 1000]),
        open_and_render(at_72()),
    )))
    .await;
    let elapsed = started.elapsed();
    match result {
        // The reply to `open` was read, so the render was in flight: the
        // child does not keep a reply back until its last one.
        Err(RenderError {
            failure: RenderFailure::Cpu,
            at: 1,
        }) => {}
        other => panic!(
            "expected Cpu: {other:?}; a render that finished needs higher counts, never a higher limit"
        ),
    }
    assert_not_before(elapsed, 1);
    // Another slot kind, with its default limits.
    assert_normal(&pool).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wall_limit_kills_and_pool_recovers() {
    scripts();
    let pool = pool_over(
        RenderConfig {
            prepare_wall_secs: 2,
            ..fake_config()
        },
        WorkerExe::given(script("sleeper")),
    );
    let pids = spawns(&pool);
    let (result, elapsed) = run_started(&pool, || fake_request(vec![Call::Open])).await;
    let error = failure(result);
    assert_not_before(elapsed, 2);
    assert_eq!(error.failure, RenderFailure::Wall);
    assert_eq!(error.at, 0);
    assert_goes(last(&pids));
    assert_normal(&pool).await;
}

/// The brief's test: a billion fills cannot finish in 2 seconds. If the
/// library refuses the file as `TooComplex`, the third level is lowered by
/// hand, never below a count whose render was measured once at over 20 s;
/// that measurement goes into this comment.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wall_limit_on_the_real_binary() {
    scripts();
    let pool = real_pool(RenderConfig {
        prepare_cpu_secs: 600,
        prepare_wall_secs: 2,
        ..RenderConfig::default()
    });
    let pids = spawns(&pool);
    let (result, elapsed) = run_started(&pool, || {
        request(
            RenderKind::Prepare,
            Slot::Send,
            nested_forms(&[1000, 1000, 1000]),
            open_and_render(at_72()),
        )
    })
    .await;
    match result {
        Err(RenderError {
            failure: RenderFailure::Wall,
            ..
        }) => {}
        Ok(output) if output.error.map(|(_, f)| f) == Some(PdfFailure::TooComplex) => panic!(
            "the library refuses the file as TooComplex: lower the third level, never below a \
             count measured at over 20 s"
        ),
        other => panic!("expected Wall: {other:?}"),
    }
    assert_not_before(elapsed, 2);
    assert_goes(last(&pids));
    assert_normal(&pool).await;
}

/// The request is written under the clock: a child that never reads its
/// stdin, and a document larger than the pipe's buffer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stdin_not_read_is_wall() {
    scripts();
    let pool = pool_over(
        RenderConfig {
            prepare_wall_secs: 2,
            ..fake_config()
        },
        WorkerExe::given(script("sleeper")),
    );
    let pids = spawns(&pool);
    let mut big = fake_request(vec![Call::Open]);
    big.document = Bytes::from(vec![b'%'; 4 << 20]);
    let (result, elapsed) = run_started(&pool, || big.clone()).await;
    let error = failure(result);
    assert_not_before(elapsed, 2);
    assert_eq!(error.failure, RenderFailure::Wall);
    assert_goes(last(&pids));
}

/// A page of 4000 × 8000 points at scale 1 (32,000,000 pixels) that draws
/// a grey image of 12,000 × 8000 pixels, 96,000,000 bytes decoded from a
/// short `/RunLengthDecode` stream, on a pool with the smallest memory
/// limit the configuration accepts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[tracing_test::traced_test]
async fn memory_limit_aborts_and_pool_recovers() {
    scripts();
    let pool = real_pool(RenderConfig {
        memory_mib: 256,
        ..RenderConfig::default()
    });

    // The control, on the same pool and slot kind: the child starts, reads
    // a request and renders a normal page under that limit.
    let control = own_account(pool.run(request(
        RenderKind::Prepare,
        Slot::Send,
        pdf::letter(),
        open_and_render(width_480()),
    )))
    .await;
    match &control {
        Ok(output) if output.error.is_none() => assert_letter_480(output),
        other => panic!(
            "memory_mib 256 is too low for a normal page: the configured minimum (spec §10.4) \
             must be raised ({other:?})"
        ),
    }

    let page = pdf::Page::empty([0.0, 0.0, 4000.0, 8000.0]).draw(
        "Im1",
        pdf::gray_run_length_image(12_000, 8000, 0x80),
        [4000.0, 0.0, 0.0, 8000.0, 0.0, 0.0],
    );
    let heavy = own_account(pool.run(request(
        RenderKind::Prepare,
        Slot::Send,
        pdf::pdf(&[page]),
        open_and_render(at_72()),
    )))
    .await;
    match heavy {
        Err(RenderError {
            failure: RenderFailure::Aborted,
            ..
        }) => {}
        Ok(output) if output.error.is_none() => panic!(
            "the heavy render succeeded under 256 MiB: make the file heavier, never raise the limit"
        ),
        other => panic!("expected Aborted: {other:?}"),
    }
    assert!(logs_contain("a render worker aborted (allocation failed)"));
    assert_normal(&pool).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_length_image_renders() {
    scripts();
    let pool = real_pool(RenderConfig::default());
    let image = pdf::gray_run_length_image(64, 64, 0x80);
    let page = pdf::Page::empty([0.0, 0.0, 64.0, 64.0]).draw(
        "Im1",
        image,
        [64.0, 0.0, 0.0, 64.0, 0.0, 0.0],
    );
    let output = pool
        .run(request(
            RenderKind::Image,
            Slot::Image,
            pdf::pdf(&[page]),
            open_and_render(at_72()),
        ))
        .await
        .expect("the request is served");
    assert_eq!(output.error, None);
    let png = match &output.replies[..] {
        [
            Reply::Pages(_),
            Reply::Image {
                width, height, png, ..
            },
        ] => {
            assert_eq!((*width, *height), (64, 64));
            png.clone()
        }
        other => panic!("{other:?}"),
    };
    let decoder = png::Decoder::new(std::io::Cursor::new(&png[..]));
    let mut reader = decoder.read_info().expect("a PNG");
    let mut rgb = vec![0; reader.output_buffer_size().expect("a size")];
    let info = reader.next_frame(&mut rgb).expect("the pixels");
    assert_eq!((info.width, info.height), (64, 64));
    for y in [8usize, 32, 56] {
        for x in [8usize, 32, 56] {
            let at = (y * 64 + x) * 3;
            for channel in &rgb[at..at + 3] {
                assert!(channel.abs_diff(0x80) <= 3, "({x}, {y}): {channel}");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reply_over_cap_kills_child() {
    scripts();
    let pool = fake_pool("over_json");
    let pids = spawns(&pool);
    let error = failure(own_account(pool.run(fake_request(vec![Call::Open]))).await);
    assert_eq!(error.failure, RenderFailure::TooLarge);
    assert_eq!(error.at, 0);
    assert_goes(last(&pids));
    assert_normal(&pool).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[tracing_test::traced_test]
async fn protocol_fault_logs_no_text() {
    scripts();
    let pool = fake_pool("marker");
    let error = failure(own_account(pool.run(fake_request(vec![Call::Open]))).await);
    assert_eq!(error.failure, RenderFailure::Protocol);
    let shown = format!("{error:?}");
    assert!(!shown.contains("MARKER-11"), "{shown}");
    // The fault is logged, by its kind only.
    assert!(logs_contain("bad_json"));
    assert!(!logs_contain("MARKER-11"));
}

/// Each cap of spec §10.2 through the pool: a frame exactly at the cap is
/// read with its body; one byte over is `TooLarge` without its body being
/// read (the script writes none and stays, so reading it would end only at
/// the wall clock), the child is gone and the next request is served.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn caps_through_the_pool() {
    scripts();
    let render = || Call::Render {
        page: 1,
        rule: width_480(),
    };
    let form_fields = Call::FormFields {
        max_fields: 10_001,
        max_reply_bytes: 8 << 20,
    };
    // (at the cap, one over, calls, with `page_sizes`, window, the cap)
    let cases = [
        (
            "fields_at_cap",
            "fields_over",
            vec![form_fields],
            false,
            None,
            FIELDS_CAP,
        ),
        (
            "rewrite_at_cap",
            "rewrite_over",
            vec![Call::RemoveFormFields],
            false,
            None,
            rewrite_cap(SMALL_DOCUMENT_MAX),
        ),
        (
            "image_at_cap",
            "image_over",
            vec![render()],
            true,
            None,
            IMAGE_CAP,
        ),
        // A window's request, of kind `Prepare` here so that the script
        // misbehaves.
        (
            "window_at_cap",
            "window_over",
            vec![render()],
            true,
            Some(WINDOW_IMAGE_CAP),
            WINDOW_IMAGE_CAP,
        ),
    ];
    for (at_cap, over, calls, sizes, window, cap) in cases {
        let make = |name: &str| {
            RenderPool::new(
                &fake_config(),
                WorkerExe::given(script(name)),
                SMALL_DOCUMENT_MAX,
                ServeRole::All,
            )
        };
        let mut wanted = fake_request(calls);
        if sizes {
            wanted.page_sizes = Some(vec![letter_box()]);
        }
        wanted.window_budget = window;

        let pool = make(at_cap);
        let output = own_account(pool.run(wanted.clone()))
            .await
            .unwrap_or_else(|e| panic!("{at_cap}: {e:?}"));
        assert_eq!(output.error, None, "{at_cap}");
        assert!(!output.window_ended, "{at_cap}");
        match &output.replies[..] {
            [Reply::Fields(fields)] => assert!(fields.is_empty(), "{at_cap}"),
            [Reply::Rewritten(bytes)] => assert_eq!(bytes.len() as u64, cap, "{at_cap}"),
            [Reply::Image { png, .. }] => assert_eq!(png.len() as u64, cap, "{at_cap}"),
            other => panic!("{at_cap}: {other:?}"),
        }

        let pool = make(over);
        let pids = spawns(&pool);
        let error = failure(own_account(pool.run(wanted)).await);
        assert_eq!(error.failure, RenderFailure::TooLarge, "{over}");
        assert_goes(last(&pids));
        assert_normal(&pool).await;
    }
}

/// Inside a window, a frame with the wrong tag where the next image's `B`
/// frame is due is a protocol fault, even when its length would pass the
/// budget: never a window that ended (spec §10.2). The script stays alive,
/// so the child gone shows the parent's kill.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_tag_in_a_window_is_protocol() {
    scripts();
    let render = || Call::Render {
        page: 1,
        rule: width_480(),
    };
    let pool = fake_pool("window_wrong_tag");
    let pids = spawns(&pool);
    let mut wanted = fake_request(vec![render(), render()]);
    wanted.page_sizes = Some(vec![letter_box()]);
    // The first image's 24 bytes and one more.
    wanted.window_budget = Some(25);
    let error = failure(own_account(pool.run(wanted)).await);
    assert_eq!(error.failure, RenderFailure::Protocol);
    assert_eq!(error.at, 1);
    assert_goes(last(&pids));
    assert_normal(&pool).await;
}

/// Task 7's file: its page list passes `JSON_CAP`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_of_80000_pages_through_the_pool() {
    scripts();
    let pool = real_pool(RenderConfig::default());
    let error = failure(
        own_account(pool.run(request(
            RenderKind::Prepare,
            Slot::Send,
            pdf::empty_pages(80_000, pdf::A4),
            vec![Call::Open],
        )))
        .await,
    );
    assert_eq!(error.failure, RenderFailure::TooLarge);
    assert_normal(&pool).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_reply_kind_is_protocol() {
    scripts();
    let pool = fake_pool("stamped");
    let error = failure(own_account(pool.run(fake_request(vec![Call::Open]))).await);
    assert_eq!(error.failure, RenderFailure::Protocol);
    assert_eq!(error.at, 0);
}

/// The PNG's header gives the size its reply says, 480 × 620, but the plan
/// of the Letter page at 480 wide is 480 × 621: with the size from the
/// request's own `open` reply, and from `page_sizes`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn png_of_wrong_size_is_protocol() {
    scripts();
    let render = Call::Render {
        page: 1,
        rule: width_480(),
    };

    let pool = fake_pool("png_open");
    let opened = fake_request(vec![Call::Open, render.clone()]);
    let error = failure(own_account(pool.run(opened)).await);
    assert_eq!(error.failure, RenderFailure::Protocol);
    assert_eq!(error.at, 1);

    let pool = fake_pool("png_given");
    let mut given = fake_request(vec![render]);
    given.page_sizes = Some(vec![letter_box()]);
    let error = failure(own_account(pool.run(given)).await);
    assert_eq!(error.failure, RenderFailure::Protocol);
    assert_eq!(error.at, 0);
}

/// Refused as `Protocol` before any child starts: a `render` whose page
/// size the request cannot give (no `open` before it, no `page_sizes`),
/// and a request frame over the child's `REQUEST_CAP`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refused_before_any_child() {
    scripts();
    let pool = real_pool(RenderConfig::default());
    let pids = spawns(&pool);

    let blind = request(
        RenderKind::Image,
        Slot::Image,
        pdf::letter(),
        vec![Call::Render {
            page: 1,
            rule: width_480(),
        }],
    );
    let error = failure(pool.run(blind).await);
    assert_eq!(error.failure, RenderFailure::Protocol);
    assert_eq!(error.at, 0);

    let queries: Vec<AnchorQueryKey> = (0..9000)
        .map(|i| AnchorQueryKey {
            text: format!("{i:05}{}", "a".repeat(2000)),
            case_sensitive: false,
            whole_word: false,
            allow_white_space: false,
        })
        .collect();
    let huge = request(
        RenderKind::Prepare,
        Slot::Send,
        pdf::letter(),
        vec![Call::FindAnchors {
            queries,
            max_per_query: 1001,
            max_total: 10_001,
        }],
    );
    let encoded = serde_json::to_vec(&signxline::render::protocol::WireRequest::new(&huge.calls))
        .expect("the request");
    assert!(encoded.len() as u64 > REQUEST_CAP, "{}", encoded.len());
    let error = failure(pool.run(huge).await);
    assert_eq!(error.failure, RenderFailure::Protocol);
    assert_eq!(error.at, 0);

    assert!(pids.lock().unwrap().is_empty(), "no child was started");
    assert_normal(&pool).await;
    assert_eq!(pids.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failure_index_is_the_call_in_flight() {
    scripts();
    let pool = fake_pool("open_then_9");
    let calls = vec![
        Call::Open,
        Call::FindAnchors {
            queries: vec![AnchorQueryKey {
                text: "x".to_owned(),
                case_sensitive: false,
                whole_word: false,
                allow_white_space: true,
            }],
            max_per_query: 1001,
            max_total: 10_001,
        },
    ];
    let error = failure(own_account(pool.run(fake_request(calls))).await);
    assert_eq!(error.at, 1);
    match error.failure {
        RenderFailure::Crashed { detail } => assert!(detail.contains('9'), "{detail}"),
        other => panic!("expected Crashed: {other:?}"),
    }
}

/// A signal that asks a process to stop comes from whoever stops the server
/// (Ctrl-C, or systemd, which signals the unit's every process): it says
/// nothing of the document.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_signals_are_not_the_documents_fault() {
    scripts();
    for name in ["sigterm", "sigint", "sighup"] {
        let pool = fake_pool(name);
        let error = failure(own_account(pool.run(fake_request(vec![Call::Open]))).await);
        assert_eq!(error.failure, RenderFailure::Unavailable, "{name}");
    }
}

/// The background job can try again, so a kill from outside (the kernel out
/// of memory, an operator) is not held against its document.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigkill_of_a_jobs_child_is_unavailable() {
    scripts();
    let mut wanted = fake_request(vec![Call::Open]);
    wanted.slot = Slot::Job;
    let error = failure(fake_pool("sigkill").run(wanted).await);
    assert_eq!(error.failure, RenderFailure::Unavailable);
}

/// A `SIGKILL` the parent did not send is a crash, not a CPU limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sigkill_not_sent_is_crashed() {
    scripts();
    let pool = fake_pool("sigkill");
    let error = failure(own_account(pool.run(fake_request(vec![Call::Open]))).await);
    match error.failure {
        RenderFailure::Crashed { detail } => assert!(detail.contains('9'), "{detail}"),
        other => panic!("expected Crashed: {other:?}"),
    }
}

/// A window whose budget is the first image's size and one byte: two
/// renders of the same page give one image, `window_ended`, and the child
/// is killed before the second image's bytes are read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn window_ends_in_the_pool() {
    scripts();
    let pool = real_pool(RenderConfig::default());
    let render = Call::Render {
        page: 1,
        rule: width_480(),
    };
    let mut first = request(
        RenderKind::Pages,
        Slot::Image,
        pdf::letter(),
        vec![render.clone()],
    );
    first.page_sizes = Some(vec![letter_box()]);
    let output = pool.run(first.clone()).await.expect("one image");
    let len = match &output.replies[..] {
        [Reply::Image { png, .. }] => png.len() as u64,
        other => panic!("{other:?}"),
    };

    let pids = spawns(&pool);
    let mut window = first;
    window.calls = vec![render.clone(), render];
    window.window_budget = Some(len + 1);
    let output = pool.run(window).await.expect("the window");
    assert!(output.window_ended, "{output:?}");
    assert_eq!(output.error, None);
    match &output.replies[..] {
        [Reply::Image { png, .. }] => assert_eq!(png.len() as u64, len),
        other => panic!("{other:?}"),
    }
    assert_goes(last(&pids));
    assert_normal(&pool).await;
}

/// The variable that makes [`death_helper`] run.
const DEATH_HELPER: &str = "SIGNXLINE_TEST_DEATH_HELPER";

/// Builds a pool whose spawn hook prints each child's process ID, starts a
/// long render and sleeps; run only by [`child_dies_with_its_parent`],
/// which kills it.
#[test]
#[ignore = "run by child_dies_with_its_parent, with its variable set"]
fn death_helper() {
    if std::env::var_os(DEATH_HELPER).is_none() {
        return;
    }
    scripts();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let pool = real_pool(RenderConfig {
            prepare_cpu_secs: 600,
            prepare_wall_secs: 600,
            ..RenderConfig::default()
        });
        pool.on_spawn(Box::new(|pid| println!("CHILD-PID {pid}")));
        let running = {
            let pool = pool.clone();
            tokio::spawn(async move {
                own_account(pool.run(request(
                    RenderKind::Prepare,
                    Slot::Send,
                    nested_forms(&[1000, 1000, 1000]),
                    open_and_render(at_72()),
                )))
                .await
            })
        };
        // Killed long before; ends by itself should the test not kill it.
        tokio::time::sleep(Duration::from_secs(120)).await;
        drop(running);
    });
}

/// The child dies with the process that started it (`PR_SET_PDEATHSIG`).
#[test]
fn child_dies_with_its_parent() {
    scripts();
    let exe = std::env::current_exe().expect("the test binary");
    let mut helper = std::process::Command::new(exe)
        .args([
            "death_helper",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(DEATH_HELPER, "1")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("start the helper");
    let stdout = helper.stdout.take().expect("the helper's stdout");
    let mut pid = None;
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        if let Some((_, rest)) = line.split_once("CHILD-PID ") {
            pid = rest
                .split_whitespace()
                .next()
                .and_then(|p| p.parse::<u32>().ok());
            break;
        }
    }
    let Some(pid) = pid else {
        let _ = helper.kill();
        let _ = helper.wait();
        panic!("the helper printed no child process ID");
    };
    assert!(!is_gone(pid), "the child runs while its parent does");
    helper.kill().expect("kill the helper");
    helper.wait().expect("reap the helper");
    assert_goes(pid);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn image_slot_wait_is_busy() {
    scripts();
    let pool = real_pool(RenderConfig {
        image_workers: 1,
        image_wall_secs: 1,
        ..RenderConfig::default()
    });
    let pids = spawns(&pool);
    let held = pool.hold_slot(Slot::Image);
    let started = Instant::now();
    let error = failure(pool.run(normal()).await);
    assert_not_before(started.elapsed(), 1);
    assert_eq!(error.failure, RenderFailure::Busy);
    assert!(pids.lock().unwrap().is_empty());
    drop(held);
    // On the same slot, with the longer limits of a preparation.
    let mut wanted = normal();
    wanted.kind = RenderKind::Prepare;
    assert_letter_480(&pool.run(wanted).await.expect("the slot is free again"));
}

/// The identity check of `WorkerExe::running()` outside Linux, run here
/// through `WorkerExe::checked`: a script replaced by a rename of another
/// file over it is not started, until a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_exe_refused() {
    scripts();
    let changing = script("changing");
    let pool = pool_over(
        RenderConfig::default(),
        WorkerExe::checked(&changing).expect("the script's identity"),
    );
    let pids = spawns(&pool);
    assert_normal(&pool).await;
    assert_eq!(pids.lock().unwrap().len(), 1);

    std::fs::rename(script("replacement"), &changing).expect("rename over the script");
    let error = failure(pool.run(normal()).await);
    assert_eq!(error.failure, RenderFailure::Unavailable);
    assert_eq!(error.at, 0);
    assert_eq!(pids.lock().unwrap().len(), 1, "no child was started");

    // A pool over a script that did not change still runs.
    let unchanged = pool_over(
        RenderConfig::default(),
        WorkerExe::checked(script("passthrough")).expect("the script's identity"),
    );
    assert_normal(&unchanged).await;
}

/// Page requests cannot hold the slots a send waits for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn image_slots_do_not_delay_send() {
    scripts();
    let pool = real_pool(RenderConfig {
        image_wall_secs: 1,
        ..RenderConfig::default()
    });
    let _first = pool.hold_slot(Slot::Image);
    let _second = pool.hold_slot(Slot::Image);
    // Both image slots are taken.
    let error = failure(pool.run(normal()).await);
    assert_eq!(error.failure, RenderFailure::Busy);

    let output = own_account(pool.run(request(
        RenderKind::Prepare,
        Slot::Send,
        pdf::letter(),
        open_and_render(width_480()),
    )))
    .await
    .expect("the send is served");
    assert_letter_480(&output);
}

/// A process without the API role has no `Send` or `Image` slots; one
/// without the worker role no `Job` slots.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_api_role_no_send_or_image_slots() {
    scripts();
    let send = || {
        request(
            RenderKind::Prepare,
            Slot::Send,
            pdf::letter(),
            open_and_render(width_480()),
        )
    };
    let job = || {
        request(
            RenderKind::Prepare,
            Slot::Job,
            pdf::letter(),
            open_and_render(width_480()),
        )
    };

    let worker = RenderPool::new(
        &RenderConfig::default(),
        WorkerExe::given(EXE),
        DOCUMENT_MAX,
        ServeRole::Worker,
    );
    let pids = spawns(&worker);
    for refused in [send(), normal()] {
        let error = failure(worker.run(refused).await);
        assert_eq!(error.failure, RenderFailure::Unavailable);
    }
    assert!(pids.lock().unwrap().is_empty());
    assert_letter_480(&worker.run(job()).await.expect("a job"));

    let api = RenderPool::new(
        &RenderConfig::default(),
        WorkerExe::given(EXE),
        DOCUMENT_MAX,
        ServeRole::Api,
    );
    let error = failure(api.run(job()).await);
    assert_eq!(error.failure, RenderFailure::Unavailable);
    assert_letter_480(&own_account(api.run(send())).await.expect("a send"));
    assert_normal(&api).await;
}

/// The render metrics carry only the labels of spec §10.6, with their
/// fixed values (and the exporter's own `quantile`), and `kind` takes the
/// request's kind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metrics_labels_hold_no_ids() {
    scripts();
    let pool = real_pool(RenderConfig::default());
    let mut pages = request(
        RenderKind::Pages,
        Slot::Image,
        pdf::letter(),
        open_and_render(ImageRule {
            list_caps: true,
            ..ImageRule::default()
        }),
    );
    pages.window_budget = Some(16 << 20);
    pool.run(pages).await.expect("the pages request");
    pool.observe_cache(true);
    pool.observe_cache(false);

    let text = signxline::telemetry::metrics_handle().render();
    let allowed: [(&str, &str, &[&str]); 4] = [
        (
            "signxline_render_seconds",
            "kind",
            &["prepare", "image", "pages"],
        ),
        (
            "signxline_render_failures_total",
            "reason",
            &[
                "cpu",
                "wall",
                "aborted",
                "too_large",
                "crashed",
                "protocol",
                "pdf",
            ],
        ),
        ("signxline_render_slots_waiting", "", &[]),
        (
            "signxline_page_image_cache_total",
            "result",
            &["hit", "miss"],
        ),
    ];
    let mut checked = 0;
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let name_end = line.find(['{', ' ']).unwrap_or(line.len());
        let name = &line[..name_end];
        let Some((_, key, values)) = allowed.iter().find(|(prefix, ..)| name.starts_with(prefix))
        else {
            continue;
        };
        checked += 1;
        let labels = if line[name_end..].starts_with('{') {
            let close = line.find('}').expect("labels end");
            &line[name_end + 1..close]
        } else {
            ""
        };
        for pair in labels.split(',').filter(|pair| !pair.is_empty()) {
            let (label, value) = pair.split_once('=').expect("a label");
            let value = value.trim_matches('"');
            if label == "quantile" {
                assert!(value.parse::<f64>().is_ok(), "{line}");
                continue;
            }
            assert_eq!(label, *key, "{line}");
            assert!(values.contains(&value), "{line}");
        }
    }
    assert!(checked > 0, "{text}");
    assert!(
        text.lines()
            .any(|l| l.starts_with("signxline_render_seconds") && l.contains("kind=\"pages\"")),
        "{text}"
    );
    assert!(
        text.contains("signxline_page_image_cache_total{result=\"hit\"}"),
        "{text}"
    );
    assert!(
        text.contains("signxline_page_image_cache_total{result=\"miss\"}"),
        "{text}"
    );
}

/// The start of a child counts against the wall clock, and one that takes
/// too long is the server's fault. The orders that waited behind it, whose
/// requests are gone, start no child.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stuck_start_ends_in_time() {
    scripts();
    let pool = real_pool(RenderConfig {
        prepare_wall_secs: 1,
        image_wall_secs: 1,
        ..RenderConfig::default()
    });
    let started = Arc::new(Mutex::new(0));
    // The hook runs on the spawner's thread: the first start is stuck until
    // `release` is dropped, by a failed assertion too.
    let (release, stuck) = std::sync::mpsc::channel::<()>();
    let stuck = Mutex::new(stuck);
    let count = started.clone();
    pool.on_spawn(Box::new(move |_| {
        *count.lock().unwrap() += 1;
        let _ = stuck.lock().unwrap().recv();
    }));
    let prepare = |slot| {
        let mut wanted = fake_request(vec![Call::Open]);
        wanted.slot = slot;
        wanted
    };
    for wanted in [prepare(Slot::Send), prepare(Slot::Job), normal()] {
        let ended = tokio::time::timeout(HANG, own_account(pool.run(wanted))).await;
        let error = failure(ended.expect("the request ends by itself"));
        assert_eq!(error.failure, RenderFailure::Unavailable);
        assert_eq!(error.at, 0);
    }
    drop(release);
    // The spawner takes the orders in turn, so the two before this one were
    // passed over once it is served.
    let mut tries = 1;
    let served = async {
        while pool.run(prepare(Slot::Job)).await.is_err() {
            tries += 1;
        }
    };
    tokio::time::timeout(HANG, served).await.expect("served");
    assert!(
        *started.lock().unwrap() <= 1 + tries,
        "{started:?} children"
    );
}

/// A child that had less than half of the wall clock, because its start
/// took the rest, is not held against the document.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_start_is_not_the_documents_fault() {
    scripts();
    let pool = pool_over(
        RenderConfig {
            prepare_wall_secs: 3,
            ..fake_config()
        },
        WorkerExe::given(script("sleeper")),
    );
    pool.on_spawn(Box::new(|_| std::thread::sleep(Duration::from_secs(2))));
    let error = failure(own_account(pool.run(fake_request(vec![Call::Open]))).await);
    assert_eq!(error.failure, RenderFailure::Unavailable);
}

/// A cancelled request gives its slot back only once its child is gone and
/// reaped, so the slots bound the children that run. On this runtime of one
/// thread nothing reaps the child before the test awaits again.
#[tokio::test]
async fn a_cancelled_request_keeps_its_slot_until_its_child_is_gone() {
    scripts();
    let config = RenderConfig {
        send_workers: 1,
        ..fake_config()
    };
    let pool = pool_over(config, WorkerExe::given(script("reader")));
    let pids = spawns(&pool);
    let mut request = Box::pin(own_account(pool.run(fake_request(vec![Call::Open]))));
    let started = Instant::now();
    // A child that read the request is the request's own: the spawner has
    // handed it over.
    let read = scripts().join("reader.read");
    while !read.exists() {
        assert!(started.elapsed() <= HANG, "no child read the request");
        let polled = tokio::time::timeout(Duration::from_millis(50), &mut request).await;
        assert!(polled.is_err(), "{polled:?}");
    }
    drop(request);
    assert_eq!(pool.free_slots(Slot::Send), 0);

    let started = Instant::now();
    while pool.free_slots(Slot::Send) == 0 {
        assert!(started.elapsed() <= HANG, "the slot is not free again");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let left = PathBuf::from(format!("/proc/{}", last(&pids)));
    assert!(
        !left.exists(),
        "the slot is free before its child was reaped"
    );
}

/// A child that finds no parent, or cannot set a limit or guard, has not
/// read its document yet.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_setup_is_not_the_documents_fault() {
    scripts();
    for name in ["orphaned", "setup_failed"] {
        let pool = fake_pool(name);
        let error = failure(own_account(pool.run(fake_request(vec![Call::Open]))).await);
        assert_eq!(error.failure, RenderFailure::Unavailable, "{name}");
    }
}

/// A send that waits for a slot when its time runs out says so, and one
/// whose child runs then does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn out_of_time_tells_a_wait_for_a_slot() {
    scripts();
    let config = RenderConfig {
        send_workers: 1,
        ..fake_config()
    };
    let pool = pool_over(config, WorkerExe::given(script("sleeper")));
    let soon = || tokio::time::Instant::now() + Duration::from_secs(1);
    let run = || own_account(pool.run(fake_request(vec![Call::Open])));
    let held = pool.hold_slot(Slot::Send);
    assert_eq!(
        run_until(soon(), run()).await.err(),
        Some(OutOfTime::NoSlot)
    );
    drop(held);
    assert_eq!(
        run_until(soon(), run()).await.err(),
        Some(OutOfTime::Working)
    );
}

// ------------------------------------------- one account's share (#73, §1)

/// A pool of `send_workers` send slots whose `Prepare` children read
/// nothing and stay until their request is dropped: each holds its slot,
/// and its account's share, as long as the test keeps the request.
fn held_pool(send_workers: u32) -> Arc<RenderPool> {
    let config = RenderConfig {
        send_workers,
        prepare_wall_secs: 3600,
        ..fake_config()
    };
    pool_over(config, WorkerExe::given(script("sleeper")))
}

/// Polls `pending` until `done` holds; it must not end meanwhile. The
/// interval is only how often it looks; [`HANG`] ends a test that hangs.
async fn poll_until<F>(pending: &mut std::pin::Pin<Box<F>>, done: impl Fn() -> bool)
where
    F: std::future::Future,
    F::Output: std::fmt::Debug,
{
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() <= HANG, "what was awaited did not come");
        let polled = tokio::time::timeout(Duration::from_millis(10), pending.as_mut()).await;
        assert!(polled.is_err(), "{polled:?}");
    }
}

/// With two send slots one account holds at most one (#73, §1). While A's
/// first request holds its slot, A's second waits on A's share, which takes
/// nothing of the process's slots, and B's starts at once; once A's first
/// is gone, A's second starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_share_per_account() {
    scripts();
    let pool = held_pool(2);
    let pids = spawns(&pool);
    let started = || pids.lock().unwrap().len();
    let (a, b) = (AccountId::new(), AccountId::new());
    let open = || pool.run(fake_request(vec![Call::Open]));

    let mut first = Box::pin(for_account(a, open()));
    poll_until(&mut first, || started() == 1).await;
    assert_eq!(pool.free_slots(Slot::Send), 1);

    // One poll takes A's second as far as it can go: to A's share.
    let mut second = Box::pin(for_account(a, open()));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(second.as_mut().poll(&mut cx).is_pending());
    assert_eq!(pool.free_slots(Slot::Send), 1);

    let mut other = Box::pin(for_account(b, open()));
    poll_until(&mut other, || started() == 2).await;
    assert_eq!(pool.free_slots(Slot::Send), 0);
    assert!(second.as_mut().poll(&mut cx).is_pending());
    assert_eq!(started(), 2);

    // A's first ends: once its child is gone, A's second starts.
    drop(first);
    poll_until(&mut second, || started() == 3).await;
}

/// A send whose time runs out while it waits on its account's share was
/// waiting for a slot (#73, §1): `NoSlot`, although a process slot is free.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_share_wait_is_no_slot() {
    scripts();
    let pool = held_pool(2);
    let pids = spawns(&pool);
    let a = AccountId::new();
    let open = || pool.run(fake_request(vec![Call::Open]));
    let mut first = Box::pin(for_account(a, open()));
    poll_until(&mut first, || pids.lock().unwrap().len() == 1).await;
    assert_eq!(pool.free_slots(Slot::Send), 1);

    let soon = tokio::time::Instant::now() + Duration::from_secs(1);
    let second = run_until(soon, for_account(a, open())).await;
    assert_eq!(second.err(), Some(OutOfTime::NoSlot));
    assert_eq!(pool.free_slots(Slot::Send), 1);
    assert_eq!(pids.lock().unwrap().len(), 1, "no child for A's second");
}

/// With one send slot an account's share is that slot (#73, §1): one
/// account still sends, one request after another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_slot_one_account_sends() {
    scripts();
    let pool = real_pool(RenderConfig {
        send_workers: 1,
        ..RenderConfig::default()
    });
    let a = AccountId::new();
    for _ in 0..2 {
        let send = request(
            RenderKind::Prepare,
            Slot::Send,
            pdf::letter(),
            open_and_render(width_480()),
        );
        let output = for_account(a, pool.run(send))
            .await
            .expect("the send is served");
        assert_letter_480(&output);
    }
    assert_eq!(pool.free_slots(Slot::Send), 1);
}

/// A send slot asked for with no account in scope is refused before any
/// child starts, never served without the limit (#73, §1): for `run`, and
/// for the file work of a pool with the API role and no job slots, which
/// falls back to a send slot. Image and job slots need no account.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_slot_without_account_refused() {
    use signxline_api::render::{FileJob, Part};
    scripts();
    let slots = RenderConfig::default().send_workers as usize;
    let pool = real_pool(RenderConfig::default());
    let pids = spawns(&pool);
    let error = failure(pool.run(fake_request(vec![Call::Open])).await);
    assert_eq!(error.failure, RenderFailure::NoAccount);
    assert_eq!(error.at, 0);
    assert_eq!(pool.free_slots(Slot::Send), slots);
    assert!(pids.lock().unwrap().is_empty(), "no child was started");
    let mut job = fake_request(vec![Call::Open]);
    job.slot = Slot::Job;
    pool.run(job).await.expect("a job needs no account");
    assert_normal(&pool).await;

    let api = RenderPool::new(
        &RenderConfig::default(),
        WorkerExe::given(EXE),
        DOCUMENT_MAX,
        ServeRole::Api,
    );
    let api_pids = spawns(&api);
    let file = FileJob {
        in_progress: false,
        parts: vec![Part::Certificate(pdf::letter())],
        fonts: vec![],
        meta: signxline_pdf::Meta {
            envelope_id: "test".into(),
            audit_hash: None,
            stamp: false,
        },
        at: time::OffsetDateTime::UNIX_EPOCH,
        space: 16384,
    };
    let refused = [
        api.flatten(&pdf::letter()).await.map(|_| ()),
        api.make_file(&file).await.map(|_| ()),
        api.verify_file(&file, b"%PDF-").await.map(|_| ()),
    ];
    for result in refused {
        let error = result.expect_err("refused without an account");
        assert_eq!(error.failure, RenderFailure::NoAccount);
        assert_eq!(error.at, 0);
    }
    assert_eq!(api.free_slots(Slot::Send), slots);
    assert!(api_pids.lock().unwrap().is_empty(), "no child was started");
    // With an account the same work is served.
    own_account(api.flatten(&pdf::letter()))
        .await
        .expect("flattened for an account");
    assert_normal(&api).await;
}

#[tokio::test]
async fn finished_files() {
    use signxline_api::render::{FileJob, Part};
    let pool = real_pool(RenderConfig::default());
    let part = |x| Part::Document {
        source: pdf::pdf(&[pdf::Page::with_text("same").append(&format!("{x} 10 20 20 re f"))]),
        items: vec![],
    };
    let mut job = FileJob {
        in_progress: false,
        parts: vec![part(5), part(50)],
        fonts: vec![],
        meta: signxline_pdf::Meta {
            envelope_id: "test".into(),
            audit_hash: Some([1; 32]),
            stamp: false,
        },
        at: time::OffsetDateTime::UNIX_EPOCH,
        space: 16384,
    };
    job.in_progress = true;
    job.space = 0;
    job.meta.audit_hash = None;
    job.meta.stamp = true;
    let preview = pool.make_file(&job).await.unwrap().0;
    let pages = signxline_pdf::Document::open(preview)
        .unwrap()
        .text()
        .unwrap();
    assert_eq!(pages.len(), 2);
    for page in pages {
        let text: String = page.glyphs.into_iter().map(|g| g.text).collect();
        assert!(
            text.contains("In progress") && text.contains("Envelope ID: test"),
            "{text}"
        );
    }
    job.in_progress = false;
    job.space = 16384;
    job.meta.audit_hash = Some([1; 32]);
    job.meta.stamp = false;
    // A refusal of the first document can arrive while the parent is
    // still writing the rest of the request.
    let valid = std::mem::replace(
        &mut job.parts,
        vec![
            Part::Document {
                source: b"invalid".to_vec(),
                items: vec![],
            },
            Part::Certificate(vec![0; 1024 * 1024]),
        ],
    );
    assert!(matches!(
        pool.make_file(&job).await.unwrap_err().failure,
        RenderFailure::Pdf(_)
    ));
    job.parts = valid;
    let (bytes, s) = pool.make_file(&job).await.unwrap();
    assert_eq!(
        pool.make_file(&job).await.unwrap(),
        (bytes.clone(), s.clone())
    );
    assert_eq!(pool.verify_file(&job, &bytes).await.unwrap(), s);
    for name in ["sigkill", "stamped"] {
        assert!(fake_pool(name).verify_file(&job, &bytes).await.is_err());
    }
    assert!(
        bytes
            .windows(b"<signxline:auditHash>".len())
            .any(|w| w == b"<signxline:auditHash>")
    );
    for suffix in [b"/JavaScript".as_slice(), b"<000000>"] {
        let mut changed = bytes.clone();
        changed.extend_from_slice(suffix);
        assert!(pool.verify_file(&job, &changed).await.is_err());
    }
    // Point a well-sized range at different zeros.
    let mut decoy = bytes.clone();
    decoy.extend_from_slice(&bytes[s.contents.clone()]);
    let range = format!("[0 {:10} {:10} {:10}]", bytes.len(), decoy.len(), 0);
    decoy[s.byte_range.clone()].copy_from_slice(range.as_bytes());
    assert!(pool.verify_file(&job, &decoy).await.is_err());
    job.parts.reverse();
    let swapped = pool.make_file(&job).await.unwrap().0;
    job.parts.reverse();
    assert!(pool.verify_file(&job, &swapped).await.is_err());
    let last = job.parts.pop().unwrap();
    let short = pool.make_file(&job).await.unwrap().0;
    job.parts.push(last);
    assert!(pool.verify_file(&job, &short).await.is_err());
    let tiny = real_pool(RenderConfig {
        memory_mib: 1,
        ..Default::default()
    });
    assert!(tiny.verify_file(&job, &bytes).await.is_err());
    let mut png = vec![];
    let mut encoder = png::Encoder::new(&mut png, 1, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[0; 3])
        .unwrap();
    let image = signxline_pdf::Drawn::Image {
        page: 1,
        area: signxline_core::layout::Area {
            x: 40.,
            y: 40.,
            width: 30.,
            height: 30.,
            one_line: false,
        },
        png,
    };
    job.parts = vec![Part::Document {
        source: pdf::letter(),
        items: vec![image],
    }];
    let fonts = signxline_fonts::Fonts::load(None).unwrap();
    job.fonts
        .push(fonts.bytes(&fonts.chain("Arial", false)[0]).to_vec());
    let (pictured, space) = pool.make_file(&job).await.unwrap();
    assert_eq!(pool.verify_file(&job, &pictured).await.unwrap(), space);
    job.parts = vec![Part::Certificate(pdf::letter())];
    let (certificate, space) = pool.make_file(&job).await.unwrap();
    assert_eq!(pool.verify_file(&job, &certificate).await.unwrap(), space);
    job.space = 131073;
    assert!(pool.make_file(&job).await.is_err());
    assert_normal(&pool).await;
}

#[tokio::test]
async fn completion_flattens_in_the_worker() {
    let pool = real_pool(RenderConfig::default());
    let source = pdf::letter_hello();
    let flat = pool.flatten(&source).await.unwrap();
    let expected = signxline_pdf::Document::open(source)
        .unwrap()
        .flatten()
        .unwrap();
    assert_eq!(flat.bytes, expected.bytes);
    assert_eq!(flat.attachments_removed, expected.attachments_removed);
    assert_eq!(flat.claim_removed, expected.claim_removed);
    assert!(matches!(
        pool.flatten(b"not a PDF").await.unwrap_err().failure,
        RenderFailure::Pdf(_)
    ));
    assert_eq!(
        pool.flatten(&pdf::signed_form()).await.unwrap_err().failure,
        RenderFailure::Pdf(PdfFailure::Signed)
    );
    assert!(!matches!(
        fake_pool("sigkill")
            .flatten(&pdf::letter())
            .await
            .unwrap_err()
            .failure,
        RenderFailure::Pdf(_)
    ));
}

#[tokio::test]
async fn large_layout_reaches_worker() {
    use signxline_api::render::{FileJob, Part};
    use signxline_core::layout::{Area, Laid, Line};
    let pool = real_pool(RenderConfig::default());
    // Reject the first source before reading the second. A header containing
    // the layouts would fail in the parent before the worker could answer.
    let item = signxline_pdf::Drawn::Text {
        page: 1,
        area: Area {
            x: 1.,
            y: 1.,
            width: 400.,
            height: 600.,
            one_line: false,
        },
        laid: Laid {
            fonts: vec![],
            size: 10.,
            lines: vec![
                Line {
                    x: 1.,
                    baseline: 10.,
                    runs: vec![]
                };
                60
            ],
        },
    };
    let items = vec![item; 10000];
    assert!(serde_json::to_vec(&items).unwrap().len() > 16 << 20);
    let job = FileJob {
        in_progress: false,
        parts: vec![
            Part::Document {
                source: b"invalid".to_vec(),
                items: vec![],
            },
            Part::Document {
                source: pdf::letter(),
                items,
            },
        ],
        fonts: vec![],
        meta: signxline_pdf::Meta {
            envelope_id: "test".into(),
            audit_hash: None,
            stamp: false,
        },
        at: time::OffsetDateTime::UNIX_EPOCH,
        space: 16384,
    };
    assert!(matches!(
        pool.make_file(&job).await.unwrap_err().failure,
        RenderFailure::Pdf(_)
    ));
}

#[tokio::test]
#[ignore = "large completion through the real worker, run make test-completion-limits"]
async fn completion_at_every_limit() {
    use signxline_api::render::{Drawn, FileJob, Part};
    use signxline_core::layout::{Area, lay_out};
    let pool = real_pool(RenderConfig::default());
    let fonts = signxline_fonts::Fonts::load(None).unwrap();
    let chain = fonts.chain("Arial", false);
    // A document may show 2,000,000 glyphs, so 2,500 fields can't all have the
    // longest value. The send refuses more, as the end of this test checks.
    let value = "W".repeat(790);
    let mut png = vec![];
    let mut encoder = png::Encoder::new(&mut png, 1600, 600);
    encoder.set_color(png::ColorType::Rgba);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&vec![42; 1600 * 600 * 4])
        .unwrap();
    let at = time::OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
    let key = signxline_seal::SealIdentity::trial(at).unwrap();
    let mut job = FileJob {
        in_progress: false,
        parts: vec![],
        fonts: vec![fonts.bytes(&chain[0]).to_vec()],
        meta: signxline_pdf::Meta {
            envelope_id: "00000000-0000-4000-8000-000000000001".into(),
            audit_hash: Some([7; 32]),
            stamp: true,
        },
        at,
        space: 32768,
    };
    // Five non-overlapping fields per page. Lay out the same value once
    // for each position, then reuse it on every page.
    let mut fields = vec![];
    for row in 0..5 {
        let area = Area {
            x: 40.,
            y: 40. + row as f32 * 300.,
            width: 1800.,
            height: 280.,
            one_line: false,
        };
        let laid = lay_out(&value, &chain, 6., area, &fonts).unwrap();
        assert_eq!(
            laid.lines.iter().map(|l| l.text().len()).sum::<usize>(),
            value.len()
        );
        fields.push((area, laid));
    }
    use sha2::{Digest, Sha256};
    use signxline_certificate as cert;
    let finish = async |job: &FileJob| {
        let (mut bytes, space) = pool.make_file(job).await.unwrap();
        eprintln!("{} parts, {} bytes output", job.parts.len(), bytes.len());
        assert_eq!(pool.verify_file(job, &bytes).await.unwrap(), space);
        key.sealer(None)
            .unwrap()
            .seal(
                &mut bytes,
                &signxline_seal::Space {
                    contents: space.contents,
                    byte_range: space.byte_range,
                },
            )
            .await
            .unwrap();
        <[u8; 32]>::from(Sha256::digest(bytes))
    };
    let mut facts = cert::Facts {
        envelope_id: job.meta.envelope_id.clone(),
        subject: "Maximum envelope".into(),
        sender: "Sender".into(),
        account: "Test".into(),
        status: "completed".into(),
        completed: true,
        issued_at: at,
        times: vec![format!("Completed {at}")],
        audit_hash: [7; 32],
        documents: vec![],
        recipients: vec![],
    };
    let mut documents = vec![];
    let mut tabs = 0;
    for i in 0..4 {
        // Fill page streams with PDF comments. Keep the last few bytes of
        // padding in the trailer so xref offsets remain valid.
        let page = pdf::Page::empty([0., 0., 1900., 1600.])
            .append(&format!("%{i}{}\n", "x".repeat(51_800)));
        let mut bytes = pdf::pdf(&vec![page; 500]);
        let offset = bytes.windows(9).rposition(|b| b == b"startxref").unwrap();
        let padding = (25 << 20) - bytes.len();
        bytes.splice(offset..offset, std::iter::repeat_n(b' ', padding));
        assert_eq!(bytes.len(), 25 << 20);
        let source = pool.flatten(&bytes).await.unwrap().bytes;
        let mut items = vec![];
        for page in 1..=500 {
            for (row, (area, laid)) in fields.iter().enumerate() {
                items.push(if page == 1 && row < 2 {
                    Drawn::Image {
                        page,
                        area: *area,
                        png: png.clone(),
                    }
                } else {
                    Drawn::Text {
                        page,
                        area: *area,
                        laid: laid.clone(),
                    }
                });
            }
        }
        tabs += items.len();
        job.parts.push(Part::Document { source, items });
        let sealed = finish(&job).await;
        documents.append(&mut job.parts);
        facts.documents.push(cert::DocumentFacts {
            name: format!("file-{i}.pdf"),
            all_letter: false,
            pages: 500,
            original: Sha256::digest(&bytes).into(),
            sealed: Some(sealed),
            omitted: 0,
        });
        facts.recipients.push(cert::Recipient {
            group: None,
            host: None,
            name: format!("Signer {i}"),
            email: format!("signer{i}@example.test"),
            role: "signer".into(),
            identification: vec![cert::Identification::Application("W".repeat(256))],
            delivery_ip: Some("192.0.2.1".into()),
            signing_ip: None,
            declined: false,
            browser: "W".repeat(256),
            disclosure: cert::Disclosure::default(),
            times: vec![format!("Completed {at}")],
            signature: Some(cert::Signature {
                width: 1600,
                height: 600,
                rgba: vec![42; 1600 * 600 * 4],
            }),
        });
    }
    assert_eq!(tabs, 10000);
    let fonts_for_text = std::mem::take(&mut job.fonts);
    job.parts
        .push(Part::Certificate(cert::render(&facts, &fonts).unwrap()));
    finish(&job).await;
    std::mem::swap(&mut documents, &mut job.parts);
    job.fonts = fonts_for_text;
    finish(&job).await;
    job.parts.append(&mut documents);
    finish(&job).await;
}

/// A limit is the file's fault, and trying again would not help. A crash is not.
#[tokio::test]
async fn file_worker_ends() {
    use signxline_api::render::{FileJob, Part};
    let job = FileJob {
        in_progress: false,
        parts: vec![Part::Certificate(pdf::letter())],
        fonts: vec![],
        meta: signxline_pdf::Meta {
            envelope_id: "test".into(),
            audit_hash: None,
            stamp: false,
        },
        at: time::OffsetDateTime::UNIX_EPOCH,
        space: 16384,
    };
    for (name, wanted) in [
        ("sigxcpu", RenderFailure::Cpu),
        ("sigabrt", RenderFailure::Aborted),
    ] {
        let pool = fake_pool(name);
        assert_eq!(pool.make_file(&job).await.unwrap_err().failure, wanted);
        assert_eq!(
            pool.verify_file(&job, b"%PDF-").await.unwrap_err().failure,
            wanted
        );
        assert_eq!(
            pool.flatten(&pdf::letter()).await.unwrap_err().failure,
            wanted
        );
    }
    let pool = fake_pool("exit_9");
    assert!(matches!(
        pool.make_file(&job).await.unwrap_err().failure,
        RenderFailure::Crashed { .. }
    ));
}

/// However many downloads there are, one slot is left for the pages.
#[tokio::test]
async fn downloads_leave_a_slot() {
    use signxline_api::render::{FileJob, Part};
    let config = RenderConfig {
        image_wall_secs: 1,
        // The first one must still run when the others give up.
        prepare_wall_secs: 3600,
        ..fake_config()
    };
    let pool = pool_over(config, WorkerExe::given(script("sleeper")));
    let pids = spawns(&pool);
    let job = FileJob {
        in_progress: false,
        parts: vec![Part::Certificate(pdf::letter())],
        fonts: vec![],
        meta: signxline_pdf::Meta {
            envelope_id: "test".into(),
            audit_hash: None,
            stamp: false,
        },
        at: time::OffsetDateTime::UNIX_EPOCH,
        space: 0,
    };
    let first = pool.make_file(&job);
    tokio::pin!(first);
    let others = async {
        while pids.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        for _ in 0..2 {
            let error = pool.make_file(&job).await.unwrap_err();
            assert_eq!(error.failure, RenderFailure::Busy);
            assert_eq!(pool.free_slots(Slot::Image), 1);
        }
    };
    tokio::select! {
        ended = &mut first => panic!("the first download ended: {ended:?}"),
        () = others => {}
    }
    assert_eq!(pids.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn download_uses_image_slots() {
    use signxline_api::render::{FileJob, Part};
    let pool = real_pool(RenderConfig::default());
    let job = FileJob {
        in_progress: false,
        parts: vec![Part::Document {
            source: pdf::letter(),
            items: vec![],
        }],
        fonts: vec![],
        meta: signxline_pdf::Meta {
            envelope_id: "test".into(),
            audit_hash: None,
            stamp: false,
        },
        at: time::OffsetDateTime::UNIX_EPOCH,
        space: 0,
    };
    {
        let _one = pool.hold_slot(Slot::Image);
        let _two = pool.hold_slot(Slot::Image);
        assert_eq!(
            pool.make_file(&job).await.err().unwrap().failure,
            RenderFailure::Busy
        );
    }
    let (bytes, _) = pool.make_file(&job).await.unwrap();
    assert!(
        signxline_pdf::Document::open(bytes)
            .unwrap()
            .find_space()
            .is_err()
    );
}

// ------------------------------------------------------------ HTML sources

fn html_job(source: &[u8]) -> signxline_api::render::HtmlJob {
    use signxline_templates::{Font, HtmlRecipient, HtmlSettings, Page, PageSize};
    signxline_api::render::HtmlJob {
        source: source.to_vec(),
        settings: HtmlSettings {
            title: "Doc".into(),
            language: "en".into(),
            page: Page {
                size: PageSize::Letter,
                margin: 72.,
                font: Font::Serif,
                font_size: 11.,
            },
            remove_empty_tags: vec![],
        },
        recipients: vec![HtmlRecipient {
            id: "1".into(),
            role_name: Some("Signer".into()),
            signer: true,
            names: None,
            roles: None,
        }],
        tabs: vec![],
        made_at: time::OffsetDateTime::UNIX_EPOCH,
    }
}

/// Plan 2.4 Task 5: a source read and laid out by a child of the pool, on
/// a send slot within the account's share.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn html_through_the_pool() {
    use signxline_api::render::HtmlRead;
    let pool = real_pool(RenderConfig::default());
    let pids = spawns(&pool);
    let job = html_job(b"<h1>Terms</h1><p>Sign here: <ds-signature/></p>");
    let error = pool.read_html(&job).await.expect_err("no account");
    assert_eq!(error.failure, RenderFailure::NoAccount);
    assert!(pids.lock().unwrap().is_empty(), "no child was started");
    let HtmlRead::Laid(laid) = own_account(pool.read_html(&job)).await.unwrap() else {
        panic!("refused");
    };
    assert_eq!(laid.rendered.pages, 1);
    assert!(laid.rendered.pdf.starts_with(b"%PDF-"));
    assert_eq!(laid.rendered.spots.len(), 1);
    assert_eq!(laid.document.tabs.len(), 1);
    assert_goes(last(&pids));
    // The sender's mistake is an answer, not a failure of the worker.
    let refused = own_account(pool.read_html(&html_job(b"<p><img src=x></p>")))
        .await
        .unwrap();
    assert!(matches!(refused, HtmlRead::Refused(_)));
    // Past 2 MiB nothing is sent.
    let before = pids.lock().unwrap().len();
    let big = vec![b'a'; signxline_templates::MAX_SOURCE + 1];
    let refused = own_account(pool.read_html(&html_job(&big))).await.unwrap();
    assert!(matches!(refused, HtmlRead::Refused(_)));
    assert_eq!(
        pids.lock().unwrap().len(),
        before,
        "no child for a source over 2 MiB"
    );
    assert_normal(&pool).await;
    // A process of background jobs alone has no send slots: it reads on a
    // job slot, with no account named.
    let worker = RenderPool::new(
        &RenderConfig::default(),
        WorkerExe::given(EXE),
        DOCUMENT_MAX,
        ServeRole::Worker,
    );
    let read = worker.read_html(&job).await.expect("a job slot");
    assert!(matches!(read, HtmlRead::Laid(_)));
}

/// A reply over its cap ends the child at once; a child that dies is a
/// crash. Both leave the pool serving.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn html_child_failures() {
    scripts();
    let job = html_job(b"<p>x</p>");
    let pool = fake_pool("html_over");
    let pids = spawns(&pool);
    let error = own_account(pool.read_html(&job))
        .await
        .expect_err("over the cap");
    assert_eq!(error.failure, RenderFailure::TooLarge);
    assert_goes(last(&pids));
    assert_normal(&pool).await;
    let pool = fake_pool("sigkill");
    let error = own_account(pool.read_html(&job)).await.expect_err("killed");
    match error.failure {
        RenderFailure::Crashed { detail } => assert!(detail.contains('9'), "{detail}"),
        other => panic!("expected Crashed: {other:?}"),
    }
    assert_normal(&pool).await;
}
