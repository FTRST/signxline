//! The app's side of the workers (Plan 4.2 spec §5): a fresh process for
//! every request, one at a time, each within a deadline.
//!
//! A worker gets an empty environment (on Windows only `SystemRoot`, which
//! the system needs to start a process), the system's temporary folder as
//! its working folder, its standard error sent to nothing, and nothing but
//! bytes through its pipes. Whatever goes wrong with it is `Crashed`, and
//! the next call starts a new one.
//!
//! One thread starts every worker, as in the server's render pool. A worker
//! asks to die with its parent (`PR_SET_PDEATHSIG`), and on Linux that
//! signal comes when the *thread* that started it ends, not the process.
//! tokio's blocking threads end when they are idle, and a call may run on
//! one, so a worker started there could die before its answer. The thread
//! lives as long as the `Workers` and ends when they drop. It enters the
//! runtime of each call to start its worker, so no runtime is kept. Where
//! the thread could not be started, every call is `Crashed`.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::runtime::Handle;
use tokio::sync::{Mutex, oneshot};

use crate::worker::WORKER_FLAG;
use crate::worker_protocol::{
    Answer, Answered, Frame, PROTOCOL_VERSION, Refusal, Request, RequestHeader, TAG_BYTES,
    TAG_JSON, WorkerFailure, read_frame, write_frame_async,
};

/// The deadline to create a worker's process, apart from the deadline of its
/// request. What the new process does before it reads the request counts to
/// the request's.
pub const START: Duration = Duration::from_secs(60);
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
    /// To create the worker's process, whatever the call.
    pub start: Duration,
    pub prepare: Duration,
    pub render: Duration,
    pub build: Duration,
    pub verify: Duration,
}

impl Deadlines {
    /// The app's.
    pub const APP: Deadlines = Deadlines {
        start: START,
        prepare: PREPARE,
        render: RENDER,
        build: BUILD,
        verify: VERIFY,
    };

    /// The same deadline for every call, and for the start.
    pub const fn all(deadline: Duration) -> Deadlines {
        Deadlines {
            start: deadline,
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

/// The name of the thread that starts the workers.
const SPAWNER_THREAD: &str = "pdf-worker-spawner";

/// The name of the thread that started the last worker, for the tests.
#[cfg(test)]
type SpawnedBy = Arc<std::sync::Mutex<Option<String>>>;

/// One worker to start: the runtime of the call, and where its process goes.
struct SpawnOrder {
    handle: Handle,
    reply: oneshot::Sender<io::Result<Child>>,
}

/// Starts the workers, one at a time.
pub struct Workers {
    deadlines: Deadlines,
    /// The orders to the spawner thread; `None` where it could not be
    /// started.
    spawner: Option<mpsc::Sender<SpawnOrder>>,
    /// Held for the whole of a call, so that a page image never runs beside
    /// a save.
    one: Mutex<()>,
    /// The processes started.
    #[cfg(test)]
    started: AtomicUsize,
    /// The process ID of the last worker started; 0 before the first.
    #[cfg(test)]
    last_pid: AtomicU32,
    /// The name of the thread that started the last worker.
    #[cfg(test)]
    spawned_by: SpawnedBy,
    /// The version written in the header.
    #[cfg(test)]
    version: u32,
}

impl Workers {
    /// Also outside a runtime: the spawner thread enters the runtime of each
    /// call.
    pub fn new(command: WorkerCommand, deadlines: Deadlines) -> Workers {
        #[cfg(test)]
        let spawned_by = SpawnedBy::default();
        #[cfg(test)]
        let spawner = start_spawner(command, Arc::clone(&spawned_by));
        #[cfg(not(test))]
        let spawner = start_spawner(command);
        Workers {
            deadlines,
            spawner,
            one: Mutex::new(()),
            #[cfg(test)]
            started: AtomicUsize::new(0),
            #[cfg(test)]
            last_pid: AtomicU32::new(0),
            #[cfg(test)]
            spawned_by,
            #[cfg(test)]
            version: PROTOCOL_VERSION,
        }
    }

    /// Sends one request with its bytes frames to a new worker, and returns
    /// its answer. The call's deadline starts when the worker's process exists;
    /// creating it has its own. A worker that is not started, misses the deadline,
    /// ends without an answer, or answers anything but one complete answer to
    /// this request and then ends with success, is `Crashed`, and is killed.
    /// Outside a runtime every call is `Crashed`. The runtime must have its
    /// timer: tokio panics where it doesn't.
    pub async fn call(
        &self,
        request: Request,
        bytes: Vec<Vec<u8>>,
        deadline: Deadline,
    ) -> Result<Answer, WorkerFailure> {
        // Before the deadlines below, which panic outside a runtime.
        let handle = Handle::try_current().map_err(|_| WorkerFailure::Crashed)?;
        if bytes.len() != request.frames() || !request.is_valid() {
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
        // A worker started after its call gave up is dropped, which kills it.
        let started = tokio::time::timeout(self.deadlines.start, self.start(handle)).await;
        let Ok(Ok(mut child)) = started else {
            return Err(WorkerFailure::Crashed);
        };
        #[cfg(test)]
        {
            self.started.fetch_add(1, Ordering::SeqCst);
            self.last_pid
                .store(child.id().unwrap_or_default(), Ordering::SeqCst);
        }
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

    /// Asks the spawner thread for a worker, in the runtime of this call.
    async fn start(&self, handle: Handle) -> Result<Child, WorkerFailure> {
        let Some(spawner) = &self.spawner else {
            return Err(WorkerFailure::Crashed);
        };
        let (reply, answer) = oneshot::channel();
        spawner
            .send(SpawnOrder { handle, reply })
            .map_err(|_| WorkerFailure::Crashed)?;
        match answer.await {
            Ok(Ok(child)) => Ok(child),
            _ => Err(WorkerFailure::Crashed),
        }
    }

    /// The number of processes started.
    #[cfg(test)]
    pub(crate) fn started(&self) -> usize {
        self.started.load(Ordering::SeqCst)
    }

    /// The process ID of the last worker started.
    #[cfg(test)]
    pub(crate) fn last_pid(&self) -> Option<u32> {
        match self.last_pid.load(Ordering::SeqCst) {
            0 => None,
            pid => Some(pid),
        }
    }

    /// The name of the thread that started the last worker.
    #[cfg(test)]
    pub(crate) fn spawned_by(&self) -> Option<String> {
        self.spawned_by.lock().unwrap().clone()
    }

    /// Writes another version in the header.
    #[cfg(test)]
    pub(crate) fn with_version(mut self, version: u32) -> Workers {
        self.version = version;
        self
    }
}

/// Starts the spawner thread, which ends when the `Workers` drop their
/// sender. `None` where it could not be started.
fn start_spawner(
    command: WorkerCommand,
    #[cfg(test)] spawned_by: SpawnedBy,
) -> Option<mpsc::Sender<SpawnOrder>> {
    let (orders, received) = mpsc::channel::<SpawnOrder>();
    let started = std::thread::Builder::new()
        .name(SPAWNER_THREAD.to_owned())
        .spawn(move || {
            while let Ok(order) = received.recv() {
                // A call that ended while its order waited needs no worker.
                if order.reply.is_closed() {
                    continue;
                }
                // Held until the worker is sent, or dropped where its call
                // is gone: tokio's `Command` and `Child` need the runtime.
                let _entered = order.handle.enter();
                #[cfg(test)]
                let start = || spawn(&command, &spawned_by);
                #[cfg(not(test))]
                let start = || spawn(&command);
                // A panic (a runtime without its drivers) is `Crashed` for
                // that call, and the thread goes on for the next one. A
                // process already forked then ends by itself, unreaped.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(start))
                    .unwrap_or_else(|_| Err(io::ErrorKind::Other.into()));
                // A call that is gone drops the worker, which kills it.
                let _ = order.reply.send(result);
            }
        });
    match started {
        Ok(_) => Some(orders),
        Err(_) => None,
    }
}

/// Starts one worker, in the runtime entered.
fn spawn(
    command: &WorkerCommand,
    #[cfg(test)] spawned_by: &std::sync::Mutex<Option<String>>,
) -> io::Result<Child> {
    if command.program.as_os_str().is_empty() {
        return Err(io::ErrorKind::NotFound.into());
    }
    let mut process = Command::new(&command.program);
    process
        .args(&command.args)
        .env_clear()
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        if let Some(root) = std::env::var_os("SystemRoot") {
            process.env("SystemRoot", root);
        }
    }
    let child = process.spawn()?;
    // Where the fork happened.
    #[cfg(test)]
    if let Ok(mut name) = spawned_by.lock() {
        *name = std::thread::current().name().map(str::to_owned);
    }
    Ok(child)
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
/// with the bytes frames it names. Either must fit the request.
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
        return Err(if refused.is_sound(request) {
            WorkerFailure::Refused(refused)
        } else {
            WorkerFailure::Crashed
        });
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
    if !answered.ok.is_sound(request, &bytes) {
        return Err(WorkerFailure::Crashed);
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

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::worker_protocol::{Build, Reason, write_frame};

    /// What the app makes of these frames, as a worker that a document has
    /// taken over could write them.
    async fn read(request: &Request, json: &Value, bytes: &[&[u8]]) -> Result<(), WorkerFailure> {
        let mut out = START_MARKER.to_vec();
        write_frame(&mut out, TAG_JSON, &serde_json::to_vec(json).unwrap()).unwrap();
        for body in bytes {
            write_frame(&mut out, TAG_BYTES, body).unwrap();
        }
        read_answer(&mut out.as_slice(), request).await.map(|_| ())
    }

    #[tokio::test]
    async fn an_answer_that_does_not_fit_is_crashed() {
        let crashed = Err(WorkerFailure::Crashed);
        let build = Request::Build(Build {
            items: Vec::new(),
            space: 2,
            seconds: 0,
            id: String::new(),
        });

        // Refusals: only a build has items, and this one has none.
        let damaged = json!({ "refused": "damaged" });
        let refused = Err(WorkerFailure::Refused(Reason::Damaged));
        assert_eq!(read(&Request::Prepare, &damaged, &[]).await, refused);
        let unusable = json!({ "refused": { "unusable": { "item": 0 } } });
        for request in [&Request::Prepare, &build] {
            assert_eq!(read(request, &unusable, &[]).await, crashed);
        }

        // A field that isn't in the list.
        let prepared = |unusable: &[usize]| {
            let page = json!({ "width": 612.0, "height": 792.0, "rotation": 0 });
            json!({ "ok": { "prepared": {
                "pages": [page], "fields": [], "unusable": unusable,
            } } })
        };
        let file: &[&[u8]] = &[b"%PDF-"];
        assert_eq!(read(&Request::Prepare, &prepared(&[]), file).await, Ok(()));
        let result = read(&Request::Prepare, &prepared(&[0]), file).await;
        assert_eq!(result, crashed);

        // A space that isn't in the copy.
        let built = |end: usize| {
            json!({ "ok": { "built": { "space": {
                "contents": { "start": 5, "end": end },
                "byte_range": { "start": 12, "end": 48 },
            } } } })
        };
        let copy: &[&[u8]] = &[b"%PDF-<0000> [0          5         11         41] end"];
        assert_eq!(read(&build, &built(11), copy).await, Ok(()));
        assert_eq!(read(&build, &built(1000), copy).await, crashed);

        // An image that is no PNG. The other one is a PNG's header, 100 pixels
        // wide and 129 high.
        let render = Request::Render {
            page: 1,
            width: 100,
        };
        let rendered = json!({ "ok": "rendered" });
        let image: &[&[u8]] = &[b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x64\0\0\0\x81"];
        assert_eq!(read(&render, &rendered, image).await, Ok(()));
        let other: &[&[u8]] = &[b"not a PNG, but longer than the header of one"];
        assert_eq!(read(&render, &rendered, other).await, crashed);
    }
}
