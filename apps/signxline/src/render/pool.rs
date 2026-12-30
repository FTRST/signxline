//! The parent side of the render worker (Plan 1.4b spec §10.1, §10.3 to
//! §10.6): [`RenderPool`] runs each request in a fresh child,
//! `signxline render-worker`, under the limits of the `render`
//! configuration.
//!
//! - **Slots.** Three semaphores, one per kind of work (§10.4), so that
//!   page requests and background jobs cannot hold the slots a send waits
//!   for. A process without the API role has no `Send` or `Image` slots,
//!   one without the worker role no `Job` slots.
//! - **One spawner thread.** `PR_SET_PDEATHSIG` fires when the *thread*
//!   that started a child ends, and tokio's blocking threads end when idle.
//!   So one dedicated thread, which lives as long as the pool, starts every
//!   child; dropping the pool ends it, and on Linux its children die with
//!   it. Outside Linux the executable's identity is checked right before
//!   each start, so a file swapped between that check and the `exec` is
//!   not caught; that system needs `render.allow_unenforced_memory_limit`
//!   anyway (§10.5).
//! - **The wall clock** starts with the order to start the child. The
//!   request is written, stdin closed and the replies read under it, so a
//!   child that does not read its stdin is killed when it runs out. A start
//!   that takes too long is a failure of the server, not of the document.
//! - **A slot** is free once its child is gone, also after a request that
//!   was cancelled. Each reply frame's
//!   length is checked against its cap before its body is read (§10.2).
//! - **Outcomes** (§10.3) come from the replies and the exit status only.
//!   No log line, error or metric label holds bytes of the document or of a
//!   reply: a protocol fault is logged as its kind only.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, RwLock, Weak, mpsc};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use signxline_api::render::{
    Call, FileJob, PdfFailure, RenderError, RenderFailure, RenderKind, RenderOutput, RenderRequest,
    Renderer, Slot, Space, send_account, waiting_for_slot,
};
use signxline_core::AccountId;
use signxline_core::geometry::PageBox;
use signxline_core::page_image::plan;
use tokio::io::AsyncRead;
use tokio::process::{Child, Command};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};
use tokio::time::Instant;

use super::child::{EXIT_ORPHANED, EXIT_SETUP};
use super::config::RenderConfig;
use super::protocol::{
    Decoder, FIELDS_CAP, Frame, FrameError, IMAGE_CAP, JSON_CAP, Next, ProtocolError, REQUEST_CAP,
    TAG_BYTES, TAG_JSON, WINDOW_IMAGE_CAP, WireOk, WireOkReply, WireReply, WireRequest, png_size,
    read_frame, read_frame_tagged, rewrite_cap, write_frame_async,
};
use crate::ServeRole;

/// `signxline_render_seconds{kind}`: the time from a child's start to the
/// request's end.
pub const RENDER_SECONDS: &str = "signxline_render_seconds";
/// `signxline_render_failures_total{reason}`.
pub const RENDER_FAILURES: &str = "signxline_render_failures_total";
/// `signxline_render_slots_waiting`: requests waiting for a slot.
pub const SLOTS_WAITING: &str = "signxline_render_slots_waiting";
/// `signxline_page_image_cache_total{result}`.
pub const PAGE_IMAGE_CACHE: &str = "signxline_page_image_cache_total";

// ---------------------------------------------------------- the executable

/// What identifies an executable file between two starts: its length, its
/// modification time and, on Unix, its device and inode. A file renamed
/// over it, rewritten or deleted no longer matches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExeIdentity {
    pub len: u64,
    pub modified: SystemTime,
    /// The device and inode, on Unix.
    pub dev_ino: Option<(u64, u64)>,
}

impl ExeIdentity {
    /// The identity of the file at `path` now.
    pub fn of(path: &Path) -> io::Result<ExeIdentity> {
        let meta = std::fs::metadata(path)?;
        Ok(ExeIdentity {
            len: meta.len(),
            modified: meta.modified()?,
            dev_ino: dev_ino(&meta),
        })
    }
}

#[cfg(unix)]
fn dev_ino(meta: &std::fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn dev_ino(_meta: &std::fs::Metadata) -> Option<(u64, u64)> {
    None
}

/// The executable the pool starts its children from (spec §10.1).
#[derive(Clone, Debug)]
pub struct WorkerExe {
    path: PathBuf,
    /// Recorded at start, and compared before every start, where set.
    identity: Option<ExeIdentity>,
}

impl WorkerExe {
    /// The running executable. On Linux the link `/proc/self/exe`, with no
    /// identity check: executing the link runs the parent's own file even
    /// after an upgrade renamed a new binary over its path, where
    /// `current_exe()` would read the link and name `"… (deleted)"`
    /// (proc(5)). On any other system `current_exe()`, whose identity is
    /// recorded now and compared before every start: a file that changed is
    /// not started until the server restarts (fail closed). An error when
    /// that identity cannot be read now.
    pub fn running() -> io::Result<WorkerExe> {
        if cfg!(target_os = "linux") {
            return Ok(WorkerExe {
                path: PathBuf::from("/proc/self/exe"),
                identity: None,
            });
        }
        let path = std::env::current_exe()?;
        let identity = ExeIdentity::of(&path)?;
        Ok(WorkerExe {
            path,
            identity: Some(identity),
        })
    }

    /// An executable used as given, with no identity check (`App::render_exe`).
    pub fn given(path: impl Into<PathBuf>) -> WorkerExe {
        WorkerExe {
            path: path.into(),
            identity: None,
        }
    }

    /// For tests only: an executable used as given whose identity is
    /// recorded now and compared before every start, on any system, so the
    /// check of [`running`](Self::running) runs on Linux too.
    #[doc(hidden)]
    pub fn checked(path: impl Into<PathBuf>) -> io::Result<WorkerExe> {
        let path = path.into();
        let identity = ExeIdentity::of(&path)?;
        Ok(WorkerExe {
            path,
            identity: Some(identity),
        })
    }

    /// The executable for an app: `render_exe` as given when it is set,
    /// else the running executable.
    pub fn for_app(render_exe: Option<&Path>) -> io::Result<WorkerExe> {
        match render_exe {
            Some(path) => Ok(WorkerExe::given(path)),
            None => WorkerExe::running(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn identity(&self) -> Option<&ExeIdentity> {
        self.identity.as_ref()
    }

    /// Whether the file may be started: always without a recorded
    /// identity; else only while its identity now is the one recorded. A
    /// file whose metadata cannot be read may not be started.
    pub fn unchanged(&self) -> bool {
        match &self.identity {
            None => true,
            Some(recorded) => ExeIdentity::of(&self.path).is_ok_and(|now| &now == recorded),
        }
    }
}

// ----------------------------------------------------------------- spawner

type SpawnHook = Box<dyn Fn(u32) + Send + Sync>;
type SharedHook = Arc<RwLock<Option<SpawnHook>>>;

/// Why no child was started.
#[derive(Clone, Copy, Debug)]
enum SpawnFailure {
    /// The executable's identity is not the one recorded.
    Changed,
    Io(io::ErrorKind),
    /// The spawner thread is not running.
    NoSpawner,
    /// The child was not started within the request's wall clock.
    TooSlow,
}

/// How many times the limits of one document a combined download may take. It
/// is made while a caller waits, and holds up other downloads.
const DOWNLOAD_SHARES: usize = 4;

/// The slot of a child, with a download its turn among the downloads, and on a
/// send slot its account's share. All are free only once the child is gone.
struct Held {
    _slot: OwnedSemaphorePermit,
    _turn: Option<OwnedSemaphorePermit>,
    _account: Option<OwnedSemaphorePermit>,
}

/// What [`RenderPool::acquire`] gives: the slot's permit, and for a `Send`
/// slot the permit of its account's share (#73, §1). Both move into a
/// [`Held`], so that they are kept until the child is gone.
struct Permits {
    slot: OwnedSemaphorePermit,
    account: Option<OwnedSemaphorePermit>,
}

/// One child to start, with the CPU-time limit and the slot of its request.
struct SpawnOrder {
    signature: bool,
    cpu_secs: u64,
    slot: Held,
    reply: oneshot::Sender<Result<Running, SpawnFailure>>,
}

/// A child and the slot it runs in. The slot is free once the child is gone
/// and reaped, also when the request that asked for it was dropped, so the
/// slots bound the children there are at any time (spec §10.4).
struct Running {
    /// `None` only while it drops.
    held: Option<(Child, Held)>,
    diagnostic: tokio::task::JoinHandle<&'static str>,
}

impl Running {
    fn new(mut child: Child, slot: Held) -> Running {
        let stderr = child.stderr.take();
        Running {
            held: Some((child, slot)),
            diagnostic: tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                let Some(mut pipe) = stderr else {
                    return "unknown";
                };
                // Drain even noisy dependencies without retaining arbitrary output.
                let mut bytes = Vec::new();
                if (&mut pipe).take(512).read_to_end(&mut bytes).await.is_err() {
                    return "unknown";
                }
                if bytes.len() == 512 {
                    let _ = tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await;
                    return "unknown";
                }
                abort_reason(&bytes)
            }),
        }
    }

    async fn diagnose(&mut self, failed: &mut Failed, deadline: Instant) {
        if failed.failure == RenderFailure::Aborted
            && let Ok(Ok(reason)) = tokio::time::timeout_at(deadline, &mut self.diagnostic).await
        {
            failed.reason = reason;
        }
    }

    fn child(&mut self) -> Option<&mut Child> {
        self.held.as_mut().map(|(child, _)| child)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let Some((mut child, slot)) = self.held.take() else {
            return;
        };
        // No process ID once it was reaped.
        if child.id().is_none() {
            return;
        }
        let _ = child.start_kill();
        // Without a runtime, or when it ends first, `kill_on_drop` holds.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = child.wait().await;
                drop(slot);
            });
        }
    }
}

/// Starts the spawner thread. It enters the runtime, as tokio's `Command`
/// must be spawned inside one, and ends when the pool drops its sender.
fn start_spawner(
    exe: WorkerExe,
    memory_mib: u64,
    hook: SharedHook,
) -> Option<mpsc::Sender<SpawnOrder>> {
    let handle = tokio::runtime::Handle::current();
    let (orders, received) = mpsc::channel::<SpawnOrder>();
    let started = std::thread::Builder::new()
        .name("render-spawner".to_owned())
        .spawn(move || {
            let _entered = handle.enter();
            let parent = std::process::id();
            while let Ok(order) = received.recv() {
                // A request that ended while its order waited needs no child.
                if order.reply.is_closed() {
                    continue;
                }
                let memory = if order.signature {
                    memory_mib.min(256)
                } else {
                    memory_mib
                };
                let result = spawn_child(&exe, parent, memory, order.cpu_secs)
                    .map(|child| Running::new(child, order.slot));
                if let Ok(running) = &result
                    && let Some(pid) = running.held.as_ref().and_then(|(child, _)| child.id())
                    && let Ok(guard) = hook.read()
                    && let Some(callback) = guard.as_ref()
                {
                    callback(pid);
                }
                // A requester that is gone drops the child, which kills it.
                let _ = order.reply.send(result);
            }
        });
    match started {
        Ok(_) => Some(orders),
        Err(_) => {
            tracing::error!("the render worker's spawner thread could not be started");
            None
        }
    }
}

/// Starts one child: the executable, the arguments, an empty environment,
/// the working directory `/`, all three streams piped. Never log stderr
/// verbatim: a dependency could quote the document.
fn spawn_child(
    exe: &WorkerExe,
    parent: u32,
    memory_mib: u64,
    cpu_secs: u64,
) -> Result<Child, SpawnFailure> {
    if !exe.unchanged() {
        return Err(SpawnFailure::Changed);
    }
    let mut command = Command::new(exe.path());
    command
        .arg("render-worker")
        .arg("--parent")
        .arg(parent.to_string())
        .arg("--memory-mib")
        .arg(memory_mib.to_string())
        .arg("--cpu-secs")
        .arg(cpu_secs.to_string())
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command.spawn().map_err(|e| SpawnFailure::Io(e.kind()))
}

/// Logged once per refusal, as an error, with no path.
fn log_spawn_failure(failure: SpawnFailure) {
    match failure {
        SpawnFailure::Changed => {
            tracing::error!("the server binary changed; restart the server");
        }
        SpawnFailure::Io(kind) => {
            tracing::error!(error_kind = ?kind, "the render worker could not be started");
        }
        SpawnFailure::NoSpawner => {
            tracing::error!("the render worker's spawner is not running");
        }
        SpawnFailure::TooSlow => {
            tracing::error!("the render worker was not started in time");
        }
    }
}

// -------------------------------------------------------------------- pool

/// One permit of a slot, held until it drops (tests only).
#[doc(hidden)]
pub struct SlotGuard {
    _permit: OwnedSemaphorePermit,
}

/// Counts a waiter of `signxline_render_slots_waiting` while it lives.
struct Waiting;

impl Waiting {
    fn start() -> Waiting {
        metrics::gauge!(SLOTS_WAITING).increment(1.0);
        Waiting
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        metrics::gauge!(SLOTS_WAITING).decrement(1.0);
    }
}

/// Runs each render request in a fresh child (spec §10).
pub struct RenderPool {
    config: RenderConfig,
    document_max_bytes: u64,
    send: Option<Arc<Semaphore>>,
    job: Option<Arc<Semaphore>>,
    image: Option<Arc<Semaphore>>,
    /// Files made for a download use `image` slots, but leave one for the pages
    /// that signers wait for, if there are several.
    downloads: Arc<Semaphore>,
    /// Each account's share of the `send` slots, `send_workers.div_ceil(2)`
    /// (#73, §1), kept only while one of its permits is held or awaited.
    shares: Mutex<BTreeMap<AccountId, Weak<Semaphore>>>,
    spawner: Option<mpsc::Sender<SpawnOrder>>,
    hook: SharedHook,
}

impl RenderPool {
    fn file_slot(&self, download: bool) -> Slot {
        if download {
            Slot::Image
        } else if self.job.is_some() && !signxline_api::render::trying_completion() {
            Slot::Job
        } else {
            Slot::Send
        }
    }

    /// The slot of an HTML source read for an API request: a `Send` slot,
    /// within the account's share, wherever the process takes requests; a
    /// `Job` slot only in a process that runs background jobs alone.
    fn html_slot(&self) -> Slot {
        if self.send.is_some() {
            Slot::Send
        } else {
            Slot::Job
        }
    }

    /// Why a file worker gave no answer. Its pipes are closed by now, so it ends
    /// by itself. A limit it ran into is the file's fault, a crash is not.
    async fn file_failure(
        &self,
        running: &mut Running,
        timed_out: bool,
        deadline: Instant,
        slot: Slot,
    ) -> RenderError {
        let Some(child) = running.child() else {
            return RenderError {
                at: 0,
                failure: RenderFailure::Unavailable,
            };
        };
        let failure = if timed_out {
            None
        } else {
            tokio::time::timeout_at(deadline, child.wait()).await.ok()
        };
        let failure = match failure {
            None => {
                end(child).await;
                RenderFailure::Wall
            }
            Some(Ok(status)) => exit_failure(&status, slot),
            Some(Err(_)) => unknown_exit(),
        };
        let mut failed = Failed::new(0, failure);
        running.diagnose(&mut failed, deadline).await;
        note_failure(RenderKind::Prepare.label(), slot, &failed);
        failed.into_error()
    }

    /// `shares` is how many times the limits of one document it may take, for
    /// a download at most [`DOWNLOAD_SHARES`].
    async fn file_worker(
        &self,
        download: bool,
        shares: usize,
        slot: Slot,
    ) -> Result<(Running, Instant), RenderError> {
        let error = |failure| RenderError { at: 0, failure };
        // A wall deadline alone cannot bound the memory used by a file.
        if !cfg!(unix) {
            return Err(error(RenderFailure::Unavailable));
        }
        let turn = if download {
            let limit = Duration::from_secs(self.config.image_wall_secs);
            let turn = tokio::time::timeout(limit, self.downloads.clone().acquire_owned()).await;
            let turn = turn.map_err(|_| {
                tracing::warn!("too many downloads make files at the same time");
                error(RenderFailure::Busy)
            })?;
            Some(turn.map_err(|_| error(RenderFailure::Unavailable))?)
        } else {
            None
        };
        let shares = if download {
            shares.min(DOWNLOAD_SHARES)
        } else {
            shares
        };
        let permits = self.acquire(slot).await.map_err(error)?;
        let (cpu, wall) = self.limits(RenderKind::Prepare);
        let held = Held {
            _slot: permits.slot,
            _turn: turn,
            _account: permits.account,
        };
        let times = |secs: u64| secs.saturating_mul(shares as u64);
        let deadline = Instant::now() + Duration::from_secs(times(wall));
        let running = self
            .start_child(times(cpu), false, held, deadline)
            .await
            .map_err(|failure| {
                log_spawn_failure(failure);
                error(RenderFailure::Unavailable)
            })?;
        Ok((running, deadline))
    }

    async fn file(
        &self,
        job: &FileJob,
        bytes: Option<&[u8]>,
    ) -> Result<(Vec<u8>, Space), RenderError> {
        let error = |failure| RenderError { at: 0, failure };
        // A combined file takes as long as all its parts together. The check
        // makes the file again and draws the pages of the parts and the file.
        let shares = job.parts.len().max(1) * if bytes.is_some() { 3 } else { 1 };
        let (mut running, deadline) = self
            .file_worker(job.space == 0, shares, self.file_slot(job.space == 0))
            .await?;
        let child = running
            .child()
            .ok_or_else(|| error(RenderFailure::Unavailable))?;
        match tokio::time::timeout_at(deadline, super::finished::exchange(child, job, bytes)).await
        {
            Ok(Some(result)) => result.map_err(refused_file),
            failure => {
                let slot = self.file_slot(job.space == 0);
                Err(self
                    .file_failure(&mut running, failure.is_err(), deadline, slot)
                    .await)
            }
        }
    }

    /// A pool with the slots of `role`: `Worker` has no `Send` or `Image`
    /// slots, `Api` no `Job` slots. `document_max_bytes` sets the cap of a
    /// rewritten document. Must be called inside a Tokio runtime, whose
    /// handle the spawner thread keeps.
    pub fn new(
        config: &RenderConfig,
        exe: WorkerExe,
        document_max_bytes: u64,
        role: ServeRole,
    ) -> Arc<RenderPool> {
        // The recorder, so that the pool's metrics are kept.
        crate::telemetry::metrics_handle();
        let slots =
            |count: u32, present: bool| present.then(|| Arc::new(Semaphore::new(count as usize)));
        let api = role != ServeRole::Worker;
        let jobs = role != ServeRole::Api;
        let hook: SharedHook = Arc::new(RwLock::new(None));
        let spawner = start_spawner(exe, config.memory_mib, hook.clone());
        Arc::new(RenderPool {
            config: *config,
            document_max_bytes,
            send: slots(config.send_workers, api),
            job: slots(config.job_workers, jobs),
            image: slots(config.image_workers, api),
            downloads: Arc::new(Semaphore::new(
                config.image_workers.saturating_sub(1).max(1) as usize,
            )),
            shares: Mutex::new(BTreeMap::new()),
            spawner,
            hook,
        })
    }

    /// For tests only: takes one permit of `slot` and keeps it until the
    /// guard drops. Panics when the pool has no such slot or none is free.
    #[doc(hidden)]
    pub fn hold_slot(&self, slot: Slot) -> SlotGuard {
        let semaphore = self
            .semaphore(slot)
            .expect("the pool has slots of this kind");
        SlotGuard {
            _permit: semaphore
                .clone()
                .try_acquire_owned()
                .expect("a free slot to hold"),
        }
    }

    /// For tests only: how many slots of this kind are free.
    #[doc(hidden)]
    pub fn free_slots(&self, slot: Slot) -> usize {
        self.semaphore(slot).map_or(0, |s| s.available_permits())
    }

    /// For tests only: calls `f` with each child's process ID right after
    /// the spawner starts it.
    #[doc(hidden)]
    pub fn on_spawn(&self, f: Box<dyn Fn(u32) + Send + Sync>) {
        if let Ok(mut hook) = self.hook.write() {
            *hook = Some(f);
        }
    }

    fn semaphore(&self, slot: Slot) -> Option<&Arc<Semaphore>> {
        match slot {
            Slot::Send => self.send.as_ref(),
            Slot::Job => self.job.as_ref(),
            Slot::Image => self.image.as_ref(),
        }
    }

    /// The CPU-time and wall-clock limits of a request, by its kind: a
    /// preparation per document, a page operation per request (§10.4).
    fn limits(&self, kind: RenderKind) -> (u64, u64) {
        match kind {
            RenderKind::Prepare => (self.config.prepare_cpu_secs, self.config.prepare_wall_secs),
            RenderKind::Image | RenderKind::Pages => {
                (self.config.image_cpu_secs, self.config.image_wall_secs)
            }
        }
    }

    /// A slot of this kind. An `Image` request that waits longer than
    /// `image_wall_secs` is `Busy`; the others wait as long as their caller
    /// does. The send budget bounds a send, which learns from
    /// [`waiting_for_slot`] that it was waiting when that ran out; a job has
    /// its slot at once, as `serve` runs no more of them than there are.
    /// A `Send` slot also takes its account's share first ([`Self::acquire_send`]).
    async fn acquire(&self, slot: Slot) -> Result<Permits, RenderFailure> {
        let Some(semaphore) = self.semaphore(slot) else {
            tracing::error!(slot = ?slot, "this process has no render slots of this kind");
            return Err(RenderFailure::Unavailable);
        };
        // Before any fast path, which would skip the account's share.
        if slot == Slot::Send {
            return self.acquire_send(semaphore).await;
        }
        let slot_permit = |permit| Permits {
            slot: permit,
            account: None,
        };
        if let Ok(permit) = semaphore.clone().try_acquire_owned() {
            return Ok(slot_permit(permit));
        }
        let _waiting = Waiting::start();
        let wait = semaphore.clone().acquire_owned();
        let acquired = if slot == Slot::Image {
            let limit = Duration::from_secs(self.config.image_wall_secs);
            match tokio::time::timeout(limit, wait).await {
                Ok(acquired) => acquired,
                Err(_) => {
                    tracing::warn!(slot = ?slot, "no render slot came free in time");
                    return Err(RenderFailure::Busy);
                }
            }
        } else {
            waiting_for_slot(wait).await
        };
        acquired
            .map(slot_permit)
            .map_err(|_| RenderFailure::Unavailable)
    }

    /// A `Send` slot for the account in scope ([`send_account`]): first a
    /// permit of the account's share, then the process's slot, as
    /// `download.rs` takes its own, so that an account waiting on its share
    /// reserves nothing of the process. Both waits are inside the one
    /// [`waiting_for_slot`], so that `run_until` reads either as a wait for a
    /// slot. With no account in scope the slot is refused (fails closed),
    /// never served without the limit.
    async fn acquire_send(&self, semaphore: &Arc<Semaphore>) -> Result<Permits, RenderFailure> {
        let Some(account) = send_account() else {
            tracing::error!("a send slot was asked for with no account");
            return Err(RenderFailure::NoAccount);
        };
        let share = self.share(account)?;
        let own = share.clone().try_acquire_owned().ok();
        if own.is_some()
            && let Ok(slot) = semaphore.clone().try_acquire_owned()
        {
            return Ok(Permits { slot, account: own });
        }
        let _waiting = Waiting::start();
        let wait = async {
            let own = match own {
                Some(own) => own,
                None => share.acquire_owned().await?,
            };
            let slot = semaphore.clone().acquire_owned().await?;
            Ok::<_, tokio::sync::AcquireError>(Permits {
                slot,
                account: Some(own),
            })
        };
        waiting_for_slot(wait)
            .await
            .map_err(|_| RenderFailure::Unavailable)
    }

    /// The share of `account`, made when none of its permits is held or
    /// awaited. Shares no one holds are dropped from the map here, so it
    /// does not grow with the accounts that ever sent.
    fn share(&self, account: AccountId) -> Result<Arc<Semaphore>, RenderFailure> {
        let mut shares = self.shares.lock().map_err(|_| {
            tracing::error!("the render pool's account shares are poisoned");
            RenderFailure::Unavailable
        })?;
        shares.retain(|_, share| share.strong_count() > 0);
        let entry = shares.entry(account).or_default();
        Ok(entry.upgrade().unwrap_or_else(|| {
            let share = Arc::new(Semaphore::new(self.config.send_workers.div_ceil(2) as usize));
            *entry = Arc::downgrade(&share);
            share
        }))
    }

    /// Asks the spawner for a child in `slot`, until `deadline`.
    async fn start_child(
        &self,
        cpu_secs: u64,
        signature: bool,
        slot: Held,
        deadline: Instant,
    ) -> Result<Running, SpawnFailure> {
        let Some(spawner) = &self.spawner else {
            return Err(SpawnFailure::NoSpawner);
        };
        let (reply, answer) = oneshot::channel();
        spawner
            .send(SpawnOrder {
                cpu_secs,
                signature,
                slot,
                reply,
            })
            .map_err(|_| SpawnFailure::NoSpawner)?;
        match waiting_for_slot(tokio::time::timeout_at(deadline, answer)).await {
            Ok(started) => started.map_err(|_| SpawnFailure::NoSpawner)?,
            Err(_) => Err(SpawnFailure::TooSlow),
        }
    }

    /// One child in `slot`, from its start to its end, under the wall clock.
    async fn exchange(
        &self,
        request: &RenderRequest,
        json: &[u8],
        permits: Permits,
    ) -> Result<RenderOutput, Failed> {
        let (cpu_secs, wall_secs) = self.limits(request.kind);
        let signature = request.calls == [Call::Signature];
        let (cpu_secs, wall_secs) = if signature {
            (cpu_secs.min(10), wall_secs.min(10))
        } else {
            (cpu_secs, wall_secs)
        };
        let wall = Duration::from_secs(wall_secs);
        let deadline = Instant::now() + wall;
        let slot = Held {
            _slot: permits.slot,
            _turn: None,
            _account: permits.account,
        };
        let mut running = match self.start_child(cpu_secs, signature, slot, deadline).await {
            Ok(running) => running,
            Err(failure) => {
                log_spawn_failure(failure);
                return Err(Failed::new(0, RenderFailure::Unavailable));
            }
        };
        let left = deadline.saturating_duration_since(Instant::now());
        let Some(child) = running.child() else {
            return Err(Failed::new(0, RenderFailure::Unavailable));
        };
        let mut progress = 0;
        let talked =
            tokio::time::timeout_at(deadline, self.talk(child, request, json, &mut progress)).await;
        let Ok(step) = talked else {
            end(child).await;
            // A child that got less than half of its time, because its
            // start took the rest, tells nothing about the document.
            if left < wall / 2 {
                log_spawn_failure(SpawnFailure::TooSlow);
                return Err(Failed::new(progress, RenderFailure::Unavailable));
            }
            return Err(Failed::new(progress, RenderFailure::Wall));
        };
        let mut result = match step {
            Step::Finished { output, status } => match status {
                Ok(status) if status.success() => Ok(output),
                Ok(status) => Err(Failed::new(progress, exit_failure(&status, request.slot))
                    .with_fault("exit_after_done")),
                Err(_) => Err(Failed::new(progress, unknown_exit())),
            },
            Step::Ended { fault, status } => {
                let failure = match status {
                    Ok(status) => exit_failure(&status, request.slot),
                    Err(_) => unknown_exit(),
                };
                Err(Failed::new(progress, failure).with_fault(fault))
            }
            Step::Fault { fault } => {
                // The parent kills the child: its own `SIGKILL` is no crash.
                let failure = match end(child).await {
                    Some(status) if !killed(&status) => exit_failure(&status, request.slot),
                    _ => RenderFailure::Protocol,
                };
                Err(Failed::new(progress, failure).with_fault(fault))
            }
            Step::OverCap => {
                end(child).await;
                Err(Failed::new(progress, RenderFailure::TooLarge))
            }
            Step::WindowEnded { output } => {
                end(child).await;
                Ok(output)
            }
        };
        if let Err(failed) = &mut result {
            running.diagnose(failed, deadline).await;
        }
        result
    }

    /// Writes the request, closes stdin, reads the replies and, when they
    /// end, the exit status.
    async fn talk(
        &self,
        child: &mut Child,
        request: &RenderRequest,
        json: &[u8],
        progress: &mut usize,
    ) -> Step {
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Step::Fault { fault: "no_pipes" };
        };
        // A child that ended early makes the write fail. What it wrote and
        // how it ended tell the outcome, so the write's error is not one.
        if write_frame_async(&mut stdin, TAG_JSON, json).await.is_ok() {
            let _ = write_frame_async(&mut stdin, TAG_BYTES, &request.document[..]).await;
        }
        drop(stdin);
        let mut stdout = stdout;
        let end = Replies::new(request, self.document_max_bytes)
            .read(&mut stdout, progress)
            .await;
        // When the parent stops reading early, it kills the child before
        // closing the pipe: a child that met the closed pipe first could
        // exit with a code of its own, and the parent's fault would read as
        // the document's crash. `exchange` reaps it.
        if matches!(
            end,
            ReadEnd::Fault(_) | ReadEnd::OverCap | ReadEnd::Window(_)
        ) {
            let _ = child.start_kill();
        }
        drop(stdout);
        match end {
            ReadEnd::Done(output) => Step::Finished {
                output,
                status: child.wait().await,
            },
            ReadEnd::Ended(fault) => Step::Ended {
                fault,
                status: child.wait().await,
            },
            ReadEnd::Fault(fault) => Step::Fault { fault },
            ReadEnd::OverCap => Step::OverCap,
            ReadEnd::Window(output) => Step::WindowEnded { output },
        }
    }
}

#[async_trait]
impl Renderer for RenderPool {
    fn send_workers(&self) -> usize {
        self.config.send_workers as usize
    }

    fn completion_enabled(&self) -> bool {
        true
    }
    async fn flatten(&self, source: &[u8]) -> Result<signxline_pdf::Flattened, RenderError> {
        let error = |failure| RenderError { at: 0, failure };
        let (mut running, deadline) = self
            .file_worker(
                signxline_api::render::downloading(),
                1,
                self.file_slot(signxline_api::render::downloading()),
            )
            .await?;
        let child = running
            .child()
            .ok_or_else(|| error(RenderFailure::Unavailable))?;
        match tokio::time::timeout_at(deadline, super::finished::flatten(child, source)).await {
            Ok(Some(flat)) => flat.map_err(refused_file),
            failure => {
                let slot = self.file_slot(signxline_api::render::downloading());
                Err(self
                    .file_failure(&mut running, failure.is_err(), deadline, slot)
                    .await)
            }
        }
    }

    async fn make_file(&self, job: &FileJob) -> Result<(Vec<u8>, Space), RenderError> {
        self.file(job, None).await
    }

    async fn read_html(
        &self,
        job: &signxline_api::render::HtmlJob,
    ) -> Result<signxline_api::render::HtmlRead, RenderError> {
        use signxline_api::render::{HtmlRead, html_too_large};
        // Refused before a worker starts: the child reads no more.
        if let Some(problems) = html_too_large(job) {
            return Ok(HtmlRead::Refused(problems));
        }
        let error = |failure| RenderError { at: 0, failure };
        let slot = self.html_slot();
        let (mut running, deadline) = self.file_worker(false, 1, slot).await?;
        let child = running
            .child()
            .ok_or_else(|| error(RenderFailure::Unavailable))?;
        match tokio::time::timeout_at(deadline, super::html::exchange(child, job)).await {
            Ok(Some(Ok(read))) => Ok(read),
            // The child still writes, or waits: it is ended, not waited for.
            Ok(Some(Err(failure))) => {
                end(child).await;
                let failed = Failed::new(0, failure);
                note_failure(RenderKind::Prepare.label(), slot, &failed);
                Err(failed.into_error())
            }
            failure => Err(self
                .file_failure(&mut running, failure.is_err(), deadline, slot)
                .await),
        }
    }
    async fn verify_file(&self, job: &FileJob, bytes: &[u8]) -> Result<Space, RenderError> {
        self.file(job, Some(bytes)).await.map(|(_, s)| s)
    }

    async fn run(&self, request: RenderRequest) -> Result<RenderOutput, RenderError> {
        let kind = request.kind.label();
        let slot = request.slot;
        let json = match encode(&request) {
            Ok(json) => json,
            Err(fault) => {
                let failed = Failed::new(0, RenderFailure::Protocol).with_fault(fault);
                note_failure(kind, slot, &failed);
                return Err(failed.into_error());
            }
        };
        let permits = self
            .acquire(slot)
            .await
            .map_err(|failure| RenderError { at: 0, failure })?;
        let started = std::time::Instant::now();
        match self.exchange(&request, &json, permits).await {
            Ok(output) => {
                record_seconds(kind, started);
                if let Some((at, failure)) = output.error {
                    count_failure("pdf");
                    tracing::info!(
                        kind,
                        slot = ?slot,
                        at,
                        failure = ?failure,
                        "the PDF library refused a render call"
                    );
                }
                Ok(output)
            }
            Err(failed) => {
                if failed.failure != RenderFailure::Unavailable {
                    record_seconds(kind, started);
                }
                note_failure(kind, slot, &failed);
                Err(failed.into_error())
            }
        }
    }

    fn observe_cache(&self, hit: bool) {
        let result = if hit { "hit" } else { "miss" };
        metrics::counter!(PAGE_IMAGE_CACHE, "result" => result).increment(1);
    }
}

// ---------------------------------------------------------------- outcomes

/// The PDF library refused to make or check a file, or a document of it.
fn refused_file(failure: PdfFailure) -> RenderError {
    count_failure("pdf");
    tracing::info!(failure = ?failure, "the PDF library refused a file");
    RenderError {
        at: 0,
        failure: RenderFailure::Pdf(failure),
    }
}

/// A failure, the number of complete replies read before it, and for a
/// protocol fault its kind.
struct Failed {
    reason: &'static str,
    at: usize,
    failure: RenderFailure,
    fault: Option<&'static str>,
}

impl Failed {
    fn new(at: usize, failure: RenderFailure) -> Failed {
        Failed {
            reason: "unknown",
            at,
            failure,
            fault: None,
        }
    }

    fn with_fault(mut self, fault: &'static str) -> Failed {
        self.fault = Some(fault);
        self
    }

    fn into_error(self) -> RenderError {
        RenderError {
            at: self.at,
            failure: self.failure,
        }
    }
}

/// How a child's exchange ended, before the parent kills or reaps it.
enum Step {
    /// `done` was read; the exit status follows.
    Finished {
        output: RenderOutput,
        status: io::Result<ExitStatus>,
    },
    /// The replies ended before `done`; the exit status tells why.
    Ended {
        fault: &'static str,
        status: io::Result<ExitStatus>,
    },
    /// Replies that do not fit the calls.
    Fault { fault: &'static str },
    /// A frame over its cap, unread.
    OverCap,
    /// The window's budget ended the images.
    WindowEnded { output: RenderOutput },
}

/// Kills the child if it still runs and reaps it.
async fn end(child: &mut Child) -> Option<ExitStatus> {
    let _ = child.start_kill();
    child.wait().await.ok()
}

#[cfg(unix)]
fn signal_of(status: &ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

#[cfg(not(unix))]
fn signal_of(_status: &ExitStatus) -> Option<i32> {
    None
}

/// Whether the child ended by `SIGKILL`.
#[cfg(unix)]
fn killed(status: &ExitStatus) -> bool {
    signal_of(status) == Some(rustix::process::Signal::KILL.as_raw())
}

#[cfg(not(unix))]
fn killed(_status: &ExitStatus) -> bool {
    false
}

/// The outcome of an exit the parent did not cause (spec §10.3):
/// `SIGXCPU` is `Cpu`, `SIGABRT` `Aborted`, a signal that asks a process to
/// stop, or an exit before the child was set up, `Unavailable`, any other signal or a code other than 0 `Crashed`; a
/// normal exit without its replies `Protocol`. A `SIGKILL` is `Unavailable`
/// for a job, which tries again, so that a kill from outside (the kernel
/// out of memory, an operator) is not stored as its document's error.
fn exit_failure(status: &ExitStatus, slot: Slot) -> RenderFailure {
    if let Some(signal) = signal_of(status) {
        #[cfg(unix)]
        {
            use rustix::process::Signal;
            if signal == Signal::XCPU.as_raw() {
                return RenderFailure::Cpu;
            }
            if signal == Signal::ABORT.as_raw() {
                return RenderFailure::Aborted;
            }
            let stop = [Signal::TERM, Signal::INT, Signal::HUP];
            if stop.iter().any(|s| signal == s.as_raw())
                || (slot == Slot::Job && signal == Signal::KILL.as_raw())
            {
                tracing::warn!(slot = ?slot, signal, "a render worker was stopped from outside");
                return RenderFailure::Unavailable;
            }
        }
        #[cfg(not(unix))]
        let _ = slot;
        return RenderFailure::Crashed {
            detail: format!("signal {signal}"),
        };
    }
    match status.code() {
        Some(0) => RenderFailure::Protocol,
        // It has not read its request yet.
        Some(code) if [EXIT_ORPHANED, EXIT_SETUP].map(i32::from).contains(&code) => {
            tracing::error!(code, "a render worker could not set itself up");
            RenderFailure::Unavailable
        }
        Some(code) => RenderFailure::Crashed {
            detail: format!("exit code {code}"),
        },
        None => unknown_exit(),
    }
}

/// How the child ended cannot be read, so nothing says that it was the
/// document.
fn unknown_exit() -> RenderFailure {
    tracing::error!("a render worker's exit could not be read");
    RenderFailure::Unavailable
}

fn count_failure(reason: &'static str) {
    metrics::counter!(RENDER_FAILURES, "reason" => reason).increment(1);
}

fn record_seconds(kind: &'static str, started: std::time::Instant) {
    metrics::histogram!(RENDER_SECONDS, "kind" => kind).record(started.elapsed().as_secs_f64());
}

/// Logs and counts a failure as the table of spec §10.3 says: kinds,
/// indexes, signals and codes only. `Unavailable` and `Busy` are logged
/// where they arise and have no reason label.
fn note_failure(kind: &'static str, slot: Slot, failed: &Failed) {
    let at = failed.at;
    match &failed.failure {
        RenderFailure::Cpu => {
            count_failure("cpu");
            tracing::warn!(kind, slot = ?slot, at, "a render worker passed its CPU-time limit");
        }
        RenderFailure::Wall => {
            count_failure("wall");
            tracing::warn!(kind, slot = ?slot, at, "a render worker passed its wall-clock limit");
        }
        RenderFailure::Aborted => {
            count_failure("aborted");
            tracing::warn!(
                kind,
                slot = ?slot,
                at,
                "a render worker aborted ({})", failed.reason
            );
        }
        RenderFailure::TooLarge => {
            count_failure("too_large");
            tracing::warn!(kind, slot = ?slot, at, "a render worker's reply passed its cap");
        }
        RenderFailure::Crashed { detail } => {
            count_failure("crashed");
            tracing::warn!(kind, slot = ?slot, at, detail = %detail, "a render worker crashed");
        }
        RenderFailure::Protocol => {
            count_failure("protocol");
            tracing::error!(
                kind,
                slot = ?slot,
                at,
                fault = failed.fault.unwrap_or("unknown"),
                "a render worker's replies do not fit the request"
            );
        }
        // `NoAccount` is refused before any child, where it is logged.
        RenderFailure::Pdf(_)
        | RenderFailure::Unavailable
        | RenderFailure::Busy
        | RenderFailure::NoAccount => {}
    }
}

// ----------------------------------------------------------------- request

/// The request's `J` frame, or the kind of fault that refuses it before
/// any child starts: images whose size cannot be checked (no `open` before
/// a `render` and no `page_sizes`), a `J` frame over the child's
/// `REQUEST_CAP`, or a document a frame cannot carry.
fn encode(request: &RenderRequest) -> Result<Vec<u8>, &'static str> {
    if !sizes_known(request) {
        return Err("no_page_sizes");
    }
    let json =
        serde_json::to_vec(&WireRequest::new(&request.calls)).map_err(|_| "request_encoding")?;
    if json.len() as u64 > REQUEST_CAP {
        return Err("request_too_large");
    }
    if u32::try_from(request.document.len()).is_err() {
        return Err("document_too_large");
    }
    Ok(json)
}

/// Whether every `render` call can learn its page's size: from
/// `page_sizes`, or from an `open` before it in the same request.
fn sizes_known(request: &RenderRequest) -> bool {
    if request.page_sizes.is_some() {
        return true;
    }
    for call in &request.calls {
        match call {
            Call::Open => return true,
            Call::Render { .. } => return false,
            _ => {}
        }
    }
    true
}

// ----------------------------------------------------------------- replies

/// How reading the replies ended.
enum ReadEnd {
    Done(RenderOutput),
    /// The stream ended before `done`.
    Ended(&'static str),
    Fault(&'static str),
    OverCap,
    Window(RenderOutput),
}

/// The replies of one request as they arrive, with the checks the parent
/// adds to the [`Decoder`]'s: each frame's cap, the window's budget and
/// each PNG's size against the plan of its page.
struct Replies<'a> {
    calls: &'a [Call],
    decoder: Decoder<'a>,
    /// `RenderRequest::page_sizes`.
    given: Option<&'a [PageBox]>,
    /// The page list of this request's own `open` reply.
    opened: Option<Vec<PageBox>>,
    window: Option<u64>,
    rewrite_cap: u64,
    /// The image bytes the window has taken.
    used: u64,
    images: usize,
    /// For a window: every frame read, to rebuild the output that ends
    /// early.
    kept: Vec<Frame>,
}

impl<'a> Replies<'a> {
    fn new(request: &'a RenderRequest, document_max_bytes: u64) -> Self {
        Replies {
            calls: &request.calls,
            decoder: Decoder::new(&request.calls),
            given: request.page_sizes.as_deref(),
            opened: None,
            window: request.window_budget,
            rewrite_cap: rewrite_cap(document_max_bytes),
            used: 0,
            images: 0,
            kept: Vec::new(),
        }
    }

    /// The cap of the frame expected next (spec §10.2).
    fn cap(&self, next: Next) -> u64 {
        match next {
            Next::Json | Next::Nothing => JSON_CAP,
            Next::FieldsJson => FIELDS_CAP,
            Next::Rewritten => self.rewrite_cap,
            Next::Image if self.window.is_some() => WINDOW_IMAGE_CAP,
            Next::Image => IMAGE_CAP,
        }
    }

    async fn read<R: AsyncRead + Unpin>(mut self, stdout: &mut R, progress: &mut usize) -> ReadEnd {
        loop {
            *progress = self.decoder.replies_read();
            let next = self.decoder.expects();
            if next == Next::Nothing {
                break;
            }
            let cap = self.cap(next);
            // After the first image of a window, a frame that would take the
            // window past its budget is not read.
            let windowed = next == Next::Image && self.images > 0;
            let read_cap = match self.window {
                Some(budget) if windowed => cap.min(budget.saturating_sub(self.used)),
                _ => cap,
            };
            // Inside a window the image's `B` frame is required before its
            // length counts against the budget: any other frame there is a
            // protocol fault (§10.2), never a window that ended.
            let read = if windowed && self.window.is_some() {
                read_frame_tagged(stdout, read_cap, TAG_BYTES).await
            } else {
                read_frame(stdout, read_cap).await
            };
            let frame = match read {
                Ok(frame) => frame,
                Err(FrameError::OverCap { len })
                    if len <= cap && windowed && self.window.is_some() =>
                {
                    return self.window_end();
                }
                Err(FrameError::OverCap { .. }) => return ReadEnd::OverCap,
                // The tag byte is never logged.
                Err(FrameError::UnknownTag(_)) => return ReadEnd::Fault("unknown_tag"),
                Err(FrameError::UnexpectedTag(_)) => return ReadEnd::Fault("wrong_kind"),
                Err(FrameError::Closed) => return ReadEnd::Ended("no_done"),
                Err(FrameError::Truncated) => return ReadEnd::Ended("truncated"),
                Err(FrameError::Io(_)) => return ReadEnd::Ended("read_error"),
            };
            if let Err(fault) = self.take(next, frame) {
                return ReadEnd::Fault(fault);
            }
        }
        *progress = self.decoder.replies_read();
        // Nothing may follow `done`.
        if !matches!(read_frame(stdout, 0).await, Err(FrameError::Closed)) {
            return ReadEnd::Fault("after_done");
        }
        match self.decoder.finish() {
            Ok(output) => ReadEnd::Done(output),
            Err(error) => ReadEnd::Fault(fault_kind(error)),
        }
    }

    /// Checks a frame and hands it to the decoder.
    fn take(&mut self, next: Next, frame: Frame) -> Result<(), &'static str> {
        let at = self.decoder.replies_read();
        if next == Next::Image
            && let Frame::Bytes(png) = &frame
        {
            if png_size(png).is_none() {
                return Err("not_png");
            }
            if !self.fits_plan(at, png) {
                return Err("png_size");
            }
            self.used = self.used.saturating_add(png.len() as u64);
            self.images += 1;
        }
        let open_reply = match (&frame, self.calls.get(at)) {
            (Frame::Json(json), Some(Call::Open)) if next == Next::Json => Some(json.clone()),
            _ => None,
        };
        if self.window.is_some() {
            self.kept.push(frame.clone());
        }
        self.decoder.push(frame).map_err(fault_kind)?;
        if let Some(json) = open_reply
            && self.decoder.replies_read() > at
        {
            self.opened = pages_of(&json);
        }
        Ok(())
    }

    /// Whether a PNG's header gives the size the plan of its page gives:
    /// the page from this request's `open` reply, or else from
    /// `page_sizes`.
    fn fits_plan(&self, at: usize, png: &[u8]) -> bool {
        let Some(Call::Render { page, rule }) = self.calls.get(at) else {
            return false;
        };
        let pages = self.opened.as_deref().or(self.given);
        let Some(page_box) = pages.and_then(|pages| pages.iter().find(|p| p.number == *page))
        else {
            return false;
        };
        let planned = plan(page_box, rule);
        png_size(png) == Some((planned.width, planned.height))
    }

    /// The output of the replies read before the image whose bytes would
    /// pass the budget, with `window_ended`.
    fn window_end(&self) -> ReadEnd {
        let answered = self.decoder.replies_read();
        // The last frame kept is the `J` frame of that image.
        let kept = &self.kept[..self.kept.len().saturating_sub(1)];
        match replay(&self.calls[..answered], kept) {
            Ok(mut output) => {
                output.window_ended = true;
                ReadEnd::Window(output)
            }
            Err(error) => ReadEnd::Fault(fault_kind(error)),
        }
    }
}

/// Decodes frames already checked once, for the calls they answer, and
/// ends them with `done`.
fn replay(calls: &[Call], frames: &[Frame]) -> Result<RenderOutput, ProtocolError> {
    let mut decoder = Decoder::new(calls);
    for frame in frames {
        decoder.push(frame.clone())?;
    }
    decoder.push(Frame::Json(br#"{"done":true}"#.to_vec()))?;
    decoder.finish()
}

/// The page list of an `open` reply.
fn pages_of(json: &[u8]) -> Option<Vec<PageBox>> {
    match serde_json::from_slice::<WireReply>(json).ok()? {
        WireReply::Ok(WireOkReply {
            ok: WireOk::Pages(pages),
        }) => Some(pages.into_iter().map(PageBox::from).collect()),
        _ => None,
    }
}

/// The kind of a decoder's fault, for the log. The decoder's reasons are
/// its own fixed texts, never output of the child; the kind is shorter
/// still.
fn fault_kind(error: ProtocolError) -> &'static str {
    match error.0 {
        "a reply that does not parse" => "bad_json",
        "a reply of another kind than its call" => "wrong_kind",
        "a PNG of another size" => "png_size",
        "bytes that are not a PNG" => "not_png",
        "more fields than the cap" | "more matches than the cap" => "over_count",
        _ => "mismatch",
    }
}

// SIGABRT alone says nothing about which limit, if any, was hit.
fn abort_reason(bytes: &[u8]) -> &'static str {
    let bytes = bytes
        .strip_suffix(
            b"note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n",
        )
        .unwrap_or(bytes);
    if let Some(size) = bytes
        .strip_prefix(b"memory allocation of ")
        .and_then(|s| s.strip_suffix(b" bytes failed\n"))
        && !size.is_empty()
        && size.iter().all(u8::is_ascii_digit)
    {
        return "allocation failed";
    }
    if bytes.starts_with(b"\nthread '")
        && bytes.ends_with(
            b" has overflowed its stack\nfatal runtime error: stack overflow, aborting\n",
        )
    {
        return "stack overflow";
    }
    "unknown"
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The kernel runs the parent's own file through `/proc/self/exe`, also
    /// once an upgrade renamed another file over its path (proc(5),
    /// `/proc/[pid]/exe`). Only the path is checked here: started from a
    /// test binary, the link would run the test harness, not `signxline`,
    /// so no test starts a child through `running()`.
    #[cfg(target_os = "linux")]
    #[test]
    fn running_exe_is_proc_self_exe() {
        let exe = WorkerExe::running().expect("the running executable");
        assert_eq!(exe.path(), Path::new("/proc/self/exe"));
        assert!(exe.identity().is_none());
        assert!(exe.unchanged());
    }

    /// Reads metadata only and never starts the files, so a temporary
    /// directory mounted `noexec` does not matter.
    #[cfg(unix)]
    #[test]
    fn exe_identity_detects_replacement() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("worker");
        std::fs::write(&path, b"first build").unwrap();

        // Unchanged: it matches, again and again.
        let exe = WorkerExe::checked(&path).expect("its identity");
        assert!(exe.identity().is_some());
        assert!(exe.unchanged());
        assert!(exe.unchanged());

        // Another file of the same length renamed over it.
        let other = dir.path().join("other");
        std::fs::write(&other, b"first build").unwrap();
        std::fs::rename(&other, &path).unwrap();
        assert!(!exe.unchanged());

        // Rewritten in place with another length.
        let exe = WorkerExe::checked(&path).expect("its identity");
        assert!(exe.unchanged());
        std::fs::write(&path, b"a longer second build").unwrap();
        assert!(!exe.unchanged());

        // Deleted.
        let exe = WorkerExe::checked(&path).expect("its identity");
        assert!(exe.unchanged());
        std::fs::remove_file(&path).unwrap();
        assert!(!exe.unchanged());
    }

    #[test]
    fn given_exe_is_used_as_is() {
        let exe = WorkerExe::given("/nonexistent/signxline-worker");
        assert_eq!(exe.path(), Path::new("/nonexistent/signxline-worker"));
        assert!(exe.identity().is_none());
        // Nothing is checked, not even that the file exists.
        assert!(exe.unchanged());

        let app = WorkerExe::for_app(Some(Path::new("/nonexistent/signxline-worker")))
            .expect("a given path");
        assert_eq!(app.path(), exe.path());
        assert!(app.identity().is_none());
    }

    #[test]
    fn abort_diagnostics() {
        assert_eq!(
            abort_reason(b"memory allocation of 4096 bytes failed\n"),
            "allocation failed"
        );
        assert_eq!(abort_reason(b"\nthread 'main' (1) has overflowed its stack\nfatal runtime error: stack overflow, aborting\n"), "stack overflow");
        for other in [
            b"".as_slice(),
            b"secret memory allocation of 4 bytes failed\n",
            b"memory allocation of 4 bytes",
        ] {
            assert_eq!(abort_reason(other), "unknown");
        }
    }
}
