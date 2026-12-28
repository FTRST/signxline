//! The app's side of the workers (Plan 4.2 spec §5): a fresh process for
//! every request, one at a time, each within a deadline.
//!
//! A worker gets an empty environment (on Windows only `SystemRoot`, which
//! the system needs to start a process), the system's temporary folder as
//! its working folder, its standard error sent to nothing, and nothing but
//! bytes through its pipes. Whatever goes wrong with it is `Crashed`, and
//! the next call starts a new one.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::Mutex;

use crate::worker::WORKER_FLAG;
use crate::worker_protocol::{
    Answer, Answered, Frame, PROTOCOL_VERSION, Refusal, Request, RequestHeader, TAG_BYTES,
    TAG_JSON, WorkerFailure, read_frame, write_frame_async,
};

/// The deadline to prepare a document.
pub const PREPARE: Duration = Duration::from_secs(60);
/// The deadline for one page image.
pub const RENDER: Duration = Duration::from_secs(20);
/// The deadline to build a copy.
pub const BUILD: Duration = Duration::from_secs(120);
/// The deadline to verify a sealed copy.
pub const VERIFY: Duration = Duration::from_secs(120);

/// What the test worker writes before its answer: everything before it is
/// the test runner's.
#[cfg(test)]
pub(crate) const START_MARKER: [u8; 5] = *b"SXW1\n";

/// The most bytes the test runner writes before the marker.
#[cfg(test)]
const MAX_BEFORE_MARKER: usize = 1 << 20;

/// Which deadline a call has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deadline {
    Prepare,
    Render,
    Build,
    Verify,
}

/// The deadlines of the calls. A worker that misses its deadline is killed;
/// the deadline only ends a worker that hangs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deadlines {
    pub prepare: Duration,
    pub render: Duration,
    pub build: Duration,
    pub verify: Duration,
}

impl Deadlines {
    /// The app's.
    pub const APP: Deadlines = Deadlines {
        prepare: PREPARE,
        render: RENDER,
        build: BUILD,
        verify: VERIFY,
    };

    /// The same deadline for every call.
    pub const fn all(deadline: Duration) -> Deadlines {
        Deadlines {
            prepare: deadline,
            render: deadline,
            build: deadline,
            verify: deadline,
        }
    }

    fn of(&self, deadline: Deadline) -> Duration {
        match deadline {
            Deadline::Prepare => self.prepare,
            Deadline::Render => self.render,
            Deadline::Build => self.build,
            Deadline::Verify => self.verify,
        }
    }
}

/// The program a worker is and its arguments. No `Debug`: the program is a
/// path.
#[derive(Clone)]
pub struct WorkerCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

impl WorkerCommand {
    /// The app itself, with [`WORKER_FLAG`]. On Linux the link
    /// `/proc/self/exe`, as the server's render pool: executing it runs the
    /// app's own file, also after an update put a new one at its path.
    /// Elsewhere `current_exe()`; where that fails, the program is empty, no
    /// worker starts, and every call is `Crashed`.
    pub fn app() -> WorkerCommand {
        let program = if cfg!(target_os = "linux") {
            PathBuf::from("/proc/self/exe")
        } else {
            std::env::current_exe().unwrap_or_default()
        };
        WorkerCommand {
            program,
            args: vec![OsString::from(WORKER_FLAG)],
        }
    }
}

/// Starts the workers, one at a time.
pub struct Workers {
    command: WorkerCommand,
    deadlines: Deadlines,
    /// Held for the whole of a call, so that a page image never runs beside
    /// a save.
    one: Mutex<()>,
    /// The processes started.
    #[cfg(test)]
    started: AtomicUsize,
    /// The version written in the header.
    #[cfg(test)]
    version: u32,
}

impl Workers {
    pub fn new(command: WorkerCommand, deadlines: Deadlines) -> Workers {
        Workers {
            command,
            deadlines,
            one: Mutex::new(()),
            #[cfg(test)]
            started: AtomicUsize::new(0),
            #[cfg(test)]
            version: PROTOCOL_VERSION,
        }
    }

    /// Sends one request with its bytes frames to a new worker, and returns
    /// its answer. A worker that misses the deadline, ends without an
    /// answer, or answers anything but one complete answer to this request
    /// and then ends with success, is `Crashed`, and is killed.
    pub async fn call(
        &self,
        request: Request,
        bytes: Vec<Vec<u8>>,
        deadline: Deadline,
    ) -> Result<Answer, WorkerFailure> {
        if bytes.len() != request.frames() {
            return Err(WorkerFailure::Crashed);
        }
        #[cfg(test)]
        let version = self.version;
        #[cfg(not(test))]
        let version = PROTOCOL_VERSION;
        let header = RequestHeader {
            version,
            parent: std::process::id(),
            request,
        };
        let json = serde_json::to_vec(&header).map_err(|_| WorkerFailure::Crashed)?;

        let _one = self.one.lock().await;
        let mut child = self.spawn().map_err(|_| WorkerFailure::Crashed)?;
        #[cfg(test)]
        self.started.fetch_add(1, Ordering::SeqCst);
        let talk = exchange(&mut child, &json, &bytes, &header.request);
        let result = tokio::time::timeout(self.deadlines.of(deadline), talk)
            .await
            .unwrap_or(Err(WorkerFailure::Crashed));
        if matches!(result, Err(WorkerFailure::Crashed)) {
            // Now, not only when `child` is dropped, and reaped.
            let _ = child.kill().await;
        }
        result
    }

    fn spawn(&self) -> io::Result<Child> {
        if self.command.program.as_os_str().is_empty() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let mut command = Command::new(&self.command.program);
        command
            .args(&self.command.args)
            .env_clear()
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            if let Some(root) = std::env::var_os("SystemRoot") {
                command.env("SystemRoot", root);
            }
        }
        command.spawn()
    }

    /// The number of processes started.
    #[cfg(test)]
    pub(crate) fn started(&self) -> usize {
        self.started.load(Ordering::SeqCst)
    }

    /// Writes another version in the header.
    #[cfg(test)]
    pub(crate) fn with_version(mut self, version: u32) -> Workers {
        self.version = version;
        self
    }
}

/// Writes the request, reads the answer, then waits for the worker's end.
/// The worker reads the whole request before it writes a byte, so writing
/// all of it first can't leave both sides waiting on a full pipe; one that
/// does wait meets its deadline.
async fn exchange(
    child: &mut Child,
    json: &[u8],
    bytes: &[Vec<u8>],
    request: &Request,
) -> Result<Answer, WorkerFailure> {
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(WorkerFailure::Crashed);
    };
    let written = write_request(&mut stdin, json, bytes).await;
    // The worker sees the end of its input.
    drop(stdin);
    if written.is_err() {
        return Err(WorkerFailure::Crashed);
    }

    let mut stdout = BufReader::new(stdout);
    let answer = read_answer(&mut stdout, request).await;
    if matches!(answer, Err(WorkerFailure::Crashed)) {
        return answer;
    }
    // Nothing after the answer, or the refusal: one byte read is enough to
    // tell, so nothing more of what follows is held.
    let mut after = [0; 1];
    if !matches!(AsyncReadExt::read(&mut stdout, &mut after).await, Ok(0)) {
        return Err(WorkerFailure::Crashed);
    }
    match child.wait().await {
        Ok(status) if status.success() => answer,
        _ => Err(WorkerFailure::Crashed),
    }
}

async fn write_request(stdin: &mut ChildStdin, json: &[u8], bytes: &[Vec<u8>]) -> io::Result<()> {
    write_frame_async(stdin, TAG_JSON, json).await?;
    for body in bytes {
        write_frame_async(stdin, TAG_BYTES, body).await?;
    }
    stdin.flush().await
}

/// Reads one answer: a refusal, or a reply of the kind the request asks for
/// with the bytes frames it names.
async fn read_answer<R: AsyncRead + Unpin>(
    stdout: &mut R,
    request: &Request,
) -> Result<Answer, WorkerFailure> {
    #[cfg(test)]
    skip_to_marker(stdout).await?;
    let Ok(Frame::Json(json)) = read_frame(stdout).await else {
        return Err(WorkerFailure::Crashed);
    };
    if let Ok(Refusal { refused }) = serde_json::from_slice::<Refusal>(&json) {
        return Err(WorkerFailure::Refused(refused));
    }
    let answered: Answered = serde_json::from_slice(&json).map_err(|_| WorkerFailure::Crashed)?;
    if !answered.ok.answers(request) {
        return Err(WorkerFailure::Crashed);
    }
    let mut bytes = Vec::new();
    for _ in 0..answered.ok.frames() {
        let Ok(Frame::Bytes(body)) = read_frame(stdout).await else {
            return Err(WorkerFailure::Crashed);
        };
        bytes.push(body);
    }
    Ok(Answer {
        reply: answered.ok,
        bytes,
    })
}

/// Skips what the test runner writes before the test worker's marker.
#[cfg(test)]
async fn skip_to_marker<R: AsyncRead + Unpin>(stdout: &mut R) -> Result<(), WorkerFailure> {
    let mut last = [0; START_MARKER.len()];
    for _ in 0..MAX_BEFORE_MARKER + START_MARKER.len() {
        let byte = stdout.read_u8().await.map_err(|_| WorkerFailure::Crashed)?;
        last.rotate_left(1);
        last[START_MARKER.len() - 1] = byte;
        if last == START_MARKER {
            return Ok(());
        }
    }
    Err(WorkerFailure::Crashed)
}
