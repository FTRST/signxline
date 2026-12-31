//! The worker: the app started with `--pdf-worker` (Plan 4.2 spec §5).
//!
//! It handles one request and ends. `main.rs` starts it before anything
//! else: no Tauri, no window, no settings, no log. It sets a panic hook that
//! prints nothing, because a dependency's panic message could quote the
//! document, then its guards and limits (`worker_limits`). Only then does it
//! read its input. The header of the request names the app's process ID,
//! which the worker compares with its parent's before it reads anything
//! more, and a header of another version ends it without an answer. It
//! starts no thread and runs no async runtime.

use std::ffi::OsString;
use std::io::{self, BufWriter, Read, Write};

use crate::worker_limits;
use crate::worker_protocol::{
    Answered, CAP, Frame, PROTOCOL_VERSION, Preamble, Reason, Refusal, Request, RequestHeader,
    TAG_BYTES, TAG_JSON, read_frame_sync, write_frame,
};
use crate::worker_requests::{self, Failure, Outcome};

/// The one argument that makes the app a worker.
pub const WORKER_FLAG: &str = "--pdf-worker";

/// The parent isn't the app the header names: it died before the worker
/// asked to die with it.
pub const EXIT_ORPHANED: u8 = 3;
/// A guard or a limit could not be set.
pub const EXIT_SETUP: u8 = 4;
/// The request could not be read, or asks for something that can't be done.
pub const EXIT_REQUEST: u8 = 5;
/// The answer could not be written.
pub const EXIT_OUTPUT: u8 = 6;
/// The header is of another version of the protocol.
pub const EXIT_VERSION: u8 = 7;
/// The file built failed its own check.
pub const EXIT_CHECK: u8 = 8;

/// Whether the app was started as a worker: with exactly one argument, the
/// flag.
pub fn is_worker(args: &[OsString]) -> bool {
    matches!(args, [_, flag] if flag.as_os_str() == WORKER_FLAG)
}

/// Runs the worker to its end and returns its exit code.
pub fn main() -> i32 {
    std::panic::set_hook(Box::new(|_| {}));
    if worker_limits::set_up().is_err() {
        return EXIT_SETUP.into();
    }
    let mut input = io::stdin().lock();
    let mut output = BufWriter::with_capacity(1 << 16, io::stdout().lock());
    match serve(&mut input, &mut output) {
        Ok(()) => 0,
        Err(code) => code.into(),
    }
}

/// What the test worker runs: the same as [`main`].
#[cfg(test)]
pub(crate) fn main_for_test() -> i32 {
    main()
}

/// Reads one request and answers it. An error is the exit code.
pub fn serve(input: &mut impl Read, output: &mut impl Write) -> Result<(), u8> {
    let Ok(Frame::Json(json)) = read_frame_sync(input) else {
        return Err(EXIT_REQUEST);
    };
    let Ok(preamble) = serde_json::from_slice::<Preamble>(&json) else {
        return Err(EXIT_REQUEST);
    };
    if !worker_limits::parent_is(preamble.parent) {
        return Err(EXIT_ORPHANED);
    }
    if preamble.version != PROTOCOL_VERSION {
        return Err(EXIT_VERSION);
    }
    let header: RequestHeader = serde_json::from_slice(&json).map_err(|_| EXIT_REQUEST)?;
    let mut frames = Vec::new();
    for _ in 0..header.request.frames() {
        let Ok(Frame::Bytes(body)) = read_frame_sync(input) else {
            return Err(EXIT_REQUEST);
        };
        frames.push(body);
    }
    let (json, bytes) = answer(header.request, frames)?;
    write_frame(output, TAG_JSON, &json).map_err(|_| EXIT_OUTPUT)?;
    for body in &bytes {
        write_frame(output, TAG_BYTES, body).map_err(|_| EXIT_OUTPUT)?;
    }
    output.flush().map_err(|_| EXIT_OUTPUT)
}

/// An answer, encoded: its `J` frame and its `B` frames.
type Encoded = (Vec<u8>, Vec<Vec<u8>>);

/// Answers a request with the frames that came with it.
fn answer(request: Request, frames: Vec<Vec<u8>>) -> Result<Encoded, u8> {
    if frames.len() != request.frames() || !request.is_valid() {
        return Err(EXIT_REQUEST);
    }
    let outcome = match request {
        #[cfg(test)]
        Request::Echo(echo) => return tests::echo(echo, frames),
        Request::Prepare => worker_requests::prepare(first(frames)?),
        Request::Render { page, width } => worker_requests::render(first(frames)?, page, width),
        Request::Build(build) => worker_requests::build(build, frames),
        Request::Verify { space } => worker_requests::verify(first(frames)?, &space),
    };
    encode(outcome, CAP)
}

/// The one frame of a request that has no other.
fn first(frames: Vec<Vec<u8>>) -> Result<Vec<u8>, u8> {
    frames.into_iter().next().ok_or(EXIT_REQUEST)
}

/// Encodes what became of a request. An answer with a frame longer than `cap`
/// is a refusal: half an answer would only look like a crash.
fn encode(outcome: Outcome, cap: u64) -> Result<Encoded, u8> {
    let refusal = |refused: Reason| -> Result<Encoded, u8> {
        let json = serde_json::to_vec(&Refusal { refused }).map_err(|_| EXIT_OUTPUT)?;
        Ok((json, Vec::new()))
    };
    let (reply, bytes) = match outcome {
        Ok(answer) => answer,
        Err(Failure::Refused(reason)) => return refusal(reason),
        Err(Failure::Exit(code)) => return Err(code),
    };
    let json = serde_json::to_vec(&Answered { ok: reply }).map_err(|_| EXIT_OUTPUT)?;
    let is_over = |body: &Vec<u8>| body.len() as u64 > cap;
    if is_over(&json) || bytes.iter().any(is_over) {
        return refusal(Reason::TooLarge);
    }
    Ok((json, bytes))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use crate::worker_protocol::{Answer, Echo, EchoReply, Reply, WorkerFailure};
    use crate::workers::{Deadline, Deadlines, START_MARKER, WorkerCommand, Workers};

    /// The last argument of the test worker.
    const TEST_FLAG: &str = "--signxline-worker-test";

    /// Long enough for any machine. Only the request that hangs has a short
    /// deadline.
    const LONG: Duration = Duration::from_secs(600);

    /// The worker of the tests: this test binary, which runs only the test
    /// below.
    #[test]
    fn pdf_worker_entry() {
        if !std::env::args_os()
            .last()
            .is_some_and(|arg| arg.as_os_str() == TEST_FLAG)
        {
            return;
        }
        let mut out = io::stdout().lock();
        if out
            .write_all(&START_MARKER)
            .and_then(|()| out.flush())
            .is_err()
        {
            std::process::exit(EXIT_OUTPUT.into());
        }
        drop(out);
        std::process::exit(main_for_test());
    }

    /// Answers an `Echo` in the worker.
    pub(super) fn echo(echo: Echo, frames: Vec<Vec<u8>>) -> Result<Encoded, u8> {
        if echo.panic {
            panic!("the test worker panics");
        }
        if echo.hang {
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
        // A frame that no answer names, after the answer or the refusal.
        let extra = |mut frames: Vec<Vec<u8>>| {
            if echo.extra {
                frames.push(b"more".to_vec());
            }
            frames
        };
        if let Some(refused) = echo.refuse {
            let refusal = Refusal { refused };
            let json = serde_json::to_vec(&refusal).map_err(|_| EXIT_OUTPUT)?;
            return Ok((json, extra(Vec::new())));
        }
        let env = if echo.env {
            std::env::vars_os()
                .map(|(name, _)| name.to_string_lossy().into_owned())
                .collect()
        } else {
            Vec::new()
        };
        let reply = EchoReply {
            env,
            open: echo.probe.iter().map(|fd| is_open(*fd)).collect(),
            limits: if echo.limits { limits() } else { Vec::new() },
        };
        let answered = Answered {
            ok: Reply::Echo(reply),
        };
        let json = serde_json::to_vec(&answered).map_err(|_| EXIT_OUTPUT)?;
        Ok((json, extra(frames)))
    }

    /// Whether a descriptor is open: closing it fails with `EBADF` if not.
    #[cfg(unix)]
    fn is_open(fd: i32) -> bool {
        !matches!(nix::unistd::close(fd), Err(nix::errno::Errno::EBADF))
    }

    #[cfg(not(unix))]
    fn is_open(_fd: i32) -> bool {
        true
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn limits() -> Vec<(String, Option<u64>, Option<u64>)> {
        use rustix::process::{Resource, getrlimit};

        [
            #[cfg(target_os = "linux")]
            ("as", Resource::As),
            ("cpu", Resource::Cpu),
            ("fsize", Resource::Fsize),
            ("nproc", Resource::Nproc),
            ("core", Resource::Core),
            ("nofile", Resource::Nofile),
        ]
        .into_iter()
        .map(|(name, resource)| {
            let limit = getrlimit(resource);
            (name.to_owned(), limit.current, limit.maximum)
        })
        .collect()
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn limits() -> Vec<(String, Option<u64>, Option<u64>)> {
        Vec::new()
    }

    fn command() -> WorkerCommand {
        let args = [
            "--exact",
            "worker::tests::pdf_worker_entry",
            "--nocapture",
            "--test-threads=1",
            "--",
            TEST_FLAG,
        ];
        WorkerCommand {
            program: std::env::current_exe().unwrap(),
            args: args.map(OsString::from).into(),
        }
    }

    pub(crate) fn workers() -> Workers {
        Workers::new(command(), Deadlines::all(LONG))
    }

    async fn call(workers: &Workers, echo: Echo) -> Result<Answer, WorkerFailure> {
        workers
            .call(
                Request::Echo(echo),
                vec![b"echo".to_vec()],
                Deadline::Render,
            )
            .await
    }

    fn reply(answer: Answer) -> EchoReply {
        let Reply::Echo(reply) = answer.reply else {
            panic!("the reply to another request");
        };
        reply
    }

    #[test]
    fn an_answer_over_the_cap_is_refused() {
        let encoded = |bytes: Vec<Vec<u8>>, cap| encode(Ok((Reply::Rendered, bytes)), cap);
        let json = br#"{"ok":"rendered"}"#.to_vec();
        let length = json.len();
        let cap = length as u64;
        let too_large = br#"{"refused":"too_large"}"#.to_vec();
        let refused = Ok((too_large, Vec::new()));

        let fits = vec![vec![0; length]];
        assert_eq!(encoded(fits.clone(), cap), Ok((json, fits)));
        assert_eq!(encoded(vec![vec![0; length + 1]], cap), refused);
        assert_eq!(encoded(Vec::new(), cap - 1), refused);
        assert_eq!(encode(Err(Failure::Exit(9)), cap), Err(9));
    }

    #[test]
    fn is_worker_only_with_the_flag_alone() {
        let args = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        assert!(is_worker(&args(&["signxline-desktop", WORKER_FLAG])));
        let refused: [&[&str]; 7] = [
            &["signxline-desktop"],
            &[],
            &[WORKER_FLAG],
            &["signxline-desktop", WORKER_FLAG, "document.pdf"],
            &["signxline-desktop", "document.pdf", WORKER_FLAG],
            &["signxline-desktop", "--other"],
            &["signxline-desktop", "--pdf-worker=1"],
        ];
        for list in refused {
            assert!(!is_worker(&args(list)), "{list:?}");
        }
    }

    #[tokio::test]
    async fn echo_answers() {
        let workers = workers();
        // Larger than a pipe holds.
        let body: Vec<u8> = (0..=255u8).cycle().take(1 << 20).collect();
        let answer = workers
            .call(
                Request::Echo(Echo::default()),
                vec![body.clone()],
                Deadline::Render,
            )
            .await
            .unwrap();
        assert_eq!(answer.bytes.len(), 1);
        assert!(answer.bytes[0] == body, "other bytes came back");
        assert_eq!(workers.started(), 1);
    }

    #[tokio::test]
    async fn a_refusal_is_refused() {
        let echo = Echo {
            refuse: Some(Reason::Unusable { item: 4 }),
            ..Echo::default()
        };
        let failure = call(&workers(), echo).await.unwrap_err();
        let expected = WorkerFailure::Refused(Reason::Unusable { item: 4 });
        assert_eq!(failure, expected);
    }

    #[tokio::test]
    async fn a_frame_after_the_answer_is_crashed() {
        for refuse in [None, Some(Reason::Damaged)] {
            let echo = Echo {
                refuse,
                extra: true,
                ..Echo::default()
            };
            let failure = call(&workers(), echo).await.unwrap_err();
            assert_eq!(failure, WorkerFailure::Crashed, "{refuse:?}");
        }
    }

    #[tokio::test]
    async fn wrong_version_ends_the_worker() {
        let workers = workers().with_version(PROTOCOL_VERSION + 1);
        let failure = call(&workers, Echo::default()).await.unwrap_err();
        assert_eq!(failure, WorkerFailure::Crashed);
        // It was started, and ended.
        assert_eq!(workers.started(), 1);
    }

    #[tokio::test]
    async fn worker_has_no_environment() {
        let echo = Echo {
            env: true,
            ..Echo::default()
        };
        let names = reply(call(&workers(), echo).await.unwrap()).env;
        // The system sets these.
        let allowed: &[&str] = if cfg!(windows) {
            &["SystemRoot"]
        } else if cfg!(target_os = "macos") {
            &["__CF_USER_TEXT_ENCODING"]
        } else {
            &[]
        };
        for (name, _) in std::env::vars_os() {
            let name = name.to_string_lossy().into_owned();
            if !allowed.contains(&name.as_str()) {
                assert!(!names.contains(&name), "{name}");
            }
        }
    }

    /// The descriptor is open in this process without close-on-exec, so
    /// every worker that another test starts meanwhile gets it too, and
    /// closes it as this one must: no test depends on it.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn worker_has_only_three_descriptors() {
        use std::os::fd::AsRawFd;

        let file = tempfile::tempfile().unwrap();
        rustix::io::fcntl_setfd(&file, rustix::io::FdFlags::empty()).unwrap();
        let fd = file.as_raw_fd();
        assert!(fd > 2);
        let echo = Echo {
            // Its stderr, which must be open, shows that the probe works.
            probe: vec![2, fd],
            ..Echo::default()
        };
        let open = reply(call(&workers(), echo).await.unwrap()).open;
        assert_eq!(open, [true, false]);
        drop(file);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn limits_are_set() {
        let echo = Echo {
            limits: true,
            ..Echo::default()
        };
        let limits = reply(call(&workers(), echo).await.unwrap()).limits;
        let limit = |name: &str, soft: u64, hard: u64| (name.to_owned(), Some(soft), Some(hard));
        let expected = [
            #[cfg(target_os = "linux")]
            limit("as", 2 * 1024 * 1024 * 1024, 2 * 1024 * 1024 * 1024),
            limit("cpu", 60, 61),
            limit("fsize", 0, 0),
            limit("nproc", 0, 0),
            limit("core", 0, 0),
            limit("nofile", 3, 3),
        ];
        assert_eq!(limits, expected);
    }

    #[tokio::test]
    async fn a_killed_worker_is_crashed_and_the_next_works() {
        // The short deadline only ends the hang. Creating the process has the
        // long one, so there is a process to look for below. One so slow that it
        // is killed before it hangs gives the same result.
        let deadlines = Deadlines {
            render: Duration::from_secs(1),
            ..Deadlines::all(LONG)
        };
        let workers = Workers::new(command(), deadlines);
        let hang = Echo {
            hang: true,
            ..Echo::default()
        };
        let failure = workers
            .call(Request::Echo(hang), vec![Vec::new()], Deadline::Render)
            .await
            .unwrap_err();
        assert_eq!(failure, WorkerFailure::Crashed);
        // Killed and reaped: no process has its ID now. (The system gives
        // IDs out in a cycle, so it isn't another's yet.)
        let pid = workers.last_pid().expect("a worker was started");
        #[cfg(unix)]
        {
            use rustix::process::{Pid, test_kill_process};

            let pid = Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
            assert_eq!(
                test_kill_process(pid),
                Err(rustix::io::Errno::SRCH),
                "the hung worker still runs"
            );
        }
        #[cfg(not(unix))]
        let _ = pid;

        let answer = workers
            .call(
                Request::Echo(Echo::default()),
                vec![b"next".to_vec()],
                Deadline::Prepare,
            )
            .await
            .unwrap();
        assert_eq!(answer.bytes, [b"next".to_vec()]);
        assert_eq!(workers.started(), 2);
    }

    /// Every worker is started by the spawner thread, also for a call from
    /// a thread and a runtime that have ended since: each order brings its
    /// call's runtime, so none is kept.
    #[tokio::test]
    async fn workers_are_started_by_the_spawner_thread() {
        const SPAWNER: &str = "pdf-worker-spawner";
        let workers = Arc::new(workers());
        let theirs = Arc::clone(&workers);
        let other = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let answer = runtime.block_on(call(&theirs, Echo::default())).unwrap();
            assert_eq!(answer.bytes, [b"echo".to_vec()]);
            assert_eq!(theirs.spawned_by().as_deref(), Some(SPAWNER));
        });
        other.join().expect("the call on the other thread");

        let answer = call(&workers, Echo::default()).await.unwrap();
        assert_eq!(answer.bytes, [b"echo".to_vec()]);
        assert_eq!(workers.spawned_by().as_deref(), Some(SPAWNER));
        assert_eq!(workers.started(), 2);
    }

    /// No runtime, no worker: the call is refused before anything of it needs
    /// one, also its deadline.
    #[test]
    fn a_call_outside_a_runtime_is_crashed() {
        use std::task::{Context, Poll, Waker};

        let workers = workers();
        let mut outside = std::pin::pin!(call(&workers, Echo::default()));
        let mut context = Context::from_waker(Waker::noop());
        let Poll::Ready(result) = outside.as_mut().poll(&mut context) else {
            panic!("the call waits for something");
        };
        assert_eq!(result.unwrap_err(), WorkerFailure::Crashed);
        assert_eq!(workers.started(), 0);
    }

    /// tokio panics where it starts a process in a runtime without its I/O
    /// driver. That ends neither the app nor the spawner thread. (On Windows
    /// a start needs no such driver.)
    #[cfg(unix)]
    #[test]
    fn a_panic_in_the_start_is_crashed_and_the_next_works() {
        let workers = workers();
        let time_only = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let failure = time_only
            .block_on(call(&workers, Echo::default()))
            .unwrap_err();
        assert_eq!(failure, WorkerFailure::Crashed);
        assert_eq!(workers.started(), 0);

        let complete = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let answer = complete.block_on(call(&workers, Echo::default())).unwrap();
        assert_eq!(answer.bytes, [b"echo".to_vec()]);
        assert_eq!(workers.started(), 1);
    }

    #[tokio::test]
    async fn a_panic_is_crashed() {
        let echo = Echo {
            panic: true,
            ..Echo::default()
        };
        let workers = workers();
        let failure = call(&workers, echo).await.unwrap_err();
        assert_eq!(failure, WorkerFailure::Crashed);
        assert_eq!(workers.started(), 1);
    }
}
