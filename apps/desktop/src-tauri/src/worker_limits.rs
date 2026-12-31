//! The guards and limits a worker sets on itself before it reads its input
//! (Plan 4.2 spec §5), as the server's `render/child.rs` does.
//!
//! On Linux all of them. On macOS all but the memory limit, which macOS
//! doesn't keep, and the parent-death signal and `no_new_privs`, which it
//! doesn't have. On Windows none: only the app's deadline bounds a worker
//! there. Everything is safe code, through `rustix` and `nix`.

use std::io;

/// The address-space limit, in bytes.
#[cfg(target_os = "linux")]
const MEMORY: u64 = 2 << 30;

/// The soft CPU limit, in seconds. The hard one is a second above, so that
/// `SIGXCPU` ends the worker first; it installs no handler for it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const CPU_SECS: u64 = 60;

/// Sets the guards and limits, in this order: the stop signals blocked, the
/// parent-death signal, every inherited descriptor beside the three pipes
/// closed, `no_new_privs`, then the resource limits. The descriptors are
/// closed before the limit on their number, which leaves no room for the
/// folder that lists them.
///
/// The check that the parent is still the app ([`parent_is`]) needs the ID
/// that comes in the request's header, so the worker makes it after it has
/// read that header and before it reads anything more. The parent-death
/// signal is set before it, so a parent that dies in between still ends the
/// worker.
pub(crate) fn set_up() -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    block_stop_signals()?;

    #[cfg(target_os = "linux")]
    rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::KILL))?;

    #[cfg(target_os = "linux")]
    close_inherited("/proc/self/fd")?;
    #[cfg(target_os = "macos")]
    close_inherited("/dev/fd")?;

    #[cfg(target_os = "linux")]
    rustix::thread::set_no_new_privs(true)?;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    set_limits()?;

    Ok(())
}

/// Whether the parent is still the process the header names. It isn't when
/// the app died before the worker asked to die with it.
#[cfg(unix)]
pub(crate) fn parent_is(parent: u32) -> bool {
    rustix::process::getppid()
        .and_then(|pid| u32::try_from(pid.as_raw_pid()).ok())
        .is_some_and(|pid| pid == parent)
}

/// Windows has no parent check (spec §5).
#[cfg(not(unix))]
pub(crate) fn parent_is(_parent: u32) -> bool {
    true
}

/// Blocks `SIGTERM`, `SIGINT` and `SIGHUP`, which a desktop session or a
/// Ctrl-C can send to the app's whole group. The app alone ends a worker: by
/// `SIGKILL`, or by dying.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn block_stop_signals() -> nix::Result<()> {
    use nix::sys::signal::{SigSet, Signal};

    [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP]
        .into_iter()
        .collect::<SigSet>()
        .thread_block()
}

/// Closes every descriptor but stdin, stdout and stderr, as the folder `dir`
/// lists them (`/proc/self/fd` on Linux, `/dev/fd` on macOS). The app's own
/// close by themselves on exec, but one that whoever started the app left
/// open would pass on.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn close_inherited(dir: &str) -> io::Result<()> {
    let mut open = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let name = entry?.file_name();
        let fd = name.to_str().and_then(|name| name.parse::<i32>().ok());
        open.push(fd.ok_or(io::ErrorKind::InvalidData)?);
    }
    for fd in open.into_iter().filter(|fd| *fd > 2) {
        match nix::unistd::close(fd) {
            // The folder just read is among them, and closed already.
            Ok(()) | Err(nix::errno::Errno::EBADF) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// The resource limits, soft and hard alike so that they can't be raised,
/// except the CPU time.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn set_limits() -> rustix::io::Result<()> {
    use rustix::process::{Resource, Rlimit, setrlimit};

    let both = |value: u64| Rlimit {
        current: Some(value),
        maximum: Some(value),
    };
    #[cfg(target_os = "linux")]
    setrlimit(Resource::As, both(MEMORY))?;
    setrlimit(
        Resource::Cpu,
        Rlimit {
            current: Some(CPU_SECS),
            maximum: Some(CPU_SECS + 1),
        },
    )?;
    setrlimit(Resource::Fsize, both(0))?;
    // It holds its three pipes, and opens no file or socket and starts no
    // process or thread, also if a document takes the parser over.
    setrlimit(Resource::Nofile, both(3))?;
    setrlimit(Resource::Nproc, both(0))?;
    setrlimit(Resource::Core, both(0))?;
    Ok(())
}
