//! The child: `signxline render-worker` (Plan 1.4b spec §10.1, §10.3).
//!
//! It reads no configuration and opens no store. Before it reads its
//! request it sets a panic hook that prints nothing, blocks the signals that
//! ask a process to stop, asks to be killed when
//! its parent dies, closes what it inherited beside its pipes, checks that
//! its parent is still the one that started it, forbids new privileges and sets its resource limits. Then it reads
//! one request from stdin, runs its calls in order on one document, stops
//! at the first error, writes `{"done": true}` and exits 0. It starts no
//! thread, runs no async runtime and installs no signal handler, so
//! `SIGXCPU` keeps its default action.

use std::io::{self, BufWriter, Read, Write};
use std::process::ExitCode;

use signxline_api::render::Call;

use super::convert;
use super::protocol::{
    Frame, PROTOCOL_VERSION, REQUEST_CAP, TAG_BYTES, TAG_JSON, WireReply, WireRequest, done_reply,
    err_reply, ok_reply, read_frame_sync, write_frame,
};

/// The parent is not the process the arguments name: it died before the
/// child asked to die with it.
pub const EXIT_ORPHANED: u8 = 3;
/// A limit or a guard could not be set.
pub const EXIT_SETUP: u8 = 4;
/// The request could not be read.
pub const EXIT_REQUEST: u8 = 5;
/// A reply could not be written.
pub const EXIT_OUTPUT: u8 = 6;

/// The largest document frame the child reads; the parent bounds what it
/// sends, and the memory limit bounds the child.
pub const DOCUMENT_CAP: u64 = u32::MAX as u64;

/// The arguments of `signxline render-worker`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChildArgs {
    /// The parent's process ID.
    pub parent: u32,
    /// The address-space limit, in MiB.
    pub memory_mib: u64,
    /// The soft CPU limit, in seconds; the hard one is a second above.
    pub cpu_secs: u64,
}

/// A panic hook that prints nothing: a dependency's panic message could
/// quote the document (1.4 design §3.4).
pub fn quiet_panic_hook() {
    std::panic::set_hook(Box::new(|_| {}));
}

/// Runs the child to its end.
pub fn run(args: ChildArgs) -> ExitCode {
    quiet_panic_hook();
    if let Err(code) = setup(&args) {
        return ExitCode::from(code);
    }
    let mut input = io::stdin().lock();
    let mut output = BufWriter::with_capacity(1 << 16, io::stdout().lock());
    match serve(&mut input, &mut output) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => ExitCode::from(code),
    }
}

/// The guards and limits, in the order of spec §10.1. On Linux all of
/// them; on other Unix systems the parent check and the limits; elsewhere
/// none, and only the parent's wall clock bounds the child (spec §10.5).
fn setup(args: &ChildArgs) -> Result<(), u8> {
    #[cfg(unix)]
    block_stop_signals().map_err(|_| EXIT_SETUP)?;

    #[cfg(target_os = "linux")]
    rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::KILL))
        .map_err(|_| EXIT_SETUP)?;

    #[cfg(target_os = "linux")]
    close_inherited().map_err(|_| EXIT_SETUP)?;

    #[cfg(unix)]
    if !parent_is(args.parent) {
        return Err(EXIT_ORPHANED);
    }

    #[cfg(target_os = "linux")]
    rustix::thread::set_no_new_privs(true).map_err(|_| EXIT_SETUP)?;

    #[cfg(unix)]
    set_limits(args).map_err(|_| EXIT_SETUP)?;

    #[cfg(not(unix))]
    let _ = args;

    Ok(())
}

/// Blocks `SIGTERM`, `SIGINT` and `SIGHUP`. Whoever stops the server sends
/// them to its children too (Ctrl-C to the process group, systemd to the
/// unit's every process), but the server finishes what is in flight, and it
/// alone ends a child: by `SIGKILL`, or by dying.
#[cfg(unix)]
fn block_stop_signals() -> nix::Result<()> {
    use nix::sys::signal::{SigSet, Signal};

    [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP]
        .into_iter()
        .collect::<SigSet>()
        .thread_block()
}

/// Closes every descriptor but stdin, stdout and stderr. The server's own
/// close by themselves (`O_CLOEXEC`), but one that whoever started the
/// server left open passes on. It runs before the child opens anything.
#[cfg(target_os = "linux")]
fn close_inherited() -> io::Result<()> {
    let mut open = Vec::new();
    for entry in std::fs::read_dir("/proc/self/fd")? {
        let name = entry?.file_name();
        let fd = name.to_str().and_then(|n| n.parse::<i32>().ok());
        open.push(fd.ok_or(io::ErrorKind::InvalidData)?);
    }
    for fd in open.into_iter().filter(|fd| *fd > 2) {
        match nix::unistd::close(fd) {
            // The directory just read is among them, and closed already.
            Ok(()) | Err(nix::errno::Errno::EBADF) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Whether the parent is still the process the arguments name.
#[cfg(unix)]
fn parent_is(parent: u32) -> bool {
    rustix::process::getppid()
        .and_then(|pid| u32::try_from(pid.as_raw_pid()).ok())
        .is_some_and(|pid| pid == parent)
}

/// The resource limits, soft and hard alike so that they cannot be raised,
/// except the CPU time, whose hard limit is a second above the soft one.
#[cfg(unix)]
fn set_limits(args: &ChildArgs) -> rustix::io::Result<()> {
    use rustix::process::{Resource, Rlimit, setrlimit};

    let both = |value: u64| Rlimit {
        current: Some(value),
        maximum: Some(value),
    };
    setrlimit(Resource::As, both(args.memory_mib.saturating_mul(1 << 20)))?;
    setrlimit(
        Resource::Cpu,
        Rlimit {
            current: Some(args.cpu_secs),
            maximum: Some(args.cpu_secs.saturating_add(1)),
        },
    )?;
    setrlimit(Resource::Fsize, both(0))?;
    // It holds three pipes, and opens no file or socket and starts no
    // process or thread, also if a document takes the parser over.
    setrlimit(Resource::Nofile, both(3))?;
    setrlimit(Resource::Nproc, both(0))?;
    setrlimit(Resource::Core, both(0))?;
    Ok(())
}

/// Reads one request and answers it.
fn serve(input: &mut impl Read, output: &mut impl Write) -> Result<(), u8> {
    let Ok(Frame::Json(json)) = read_frame_sync(input, REQUEST_CAP) else {
        return Err(EXIT_REQUEST);
    };
    if json == super::finished::FLATTEN {
        return super::finished::serve_flatten(input, output).ok_or(EXIT_REQUEST);
    }
    if json == super::html::START {
        return super::html::serve(input, output).ok_or(EXIT_REQUEST);
    }
    if json == super::finished::START {
        return super::finished::serve(input, output).ok_or(EXIT_REQUEST);
    }
    let request: WireRequest = serde_json::from_slice(&json).map_err(|_| EXIT_REQUEST)?;
    if request.v != PROTOCOL_VERSION {
        return Err(EXIT_REQUEST);
    }
    let Ok(Frame::Bytes(document)) = read_frame_sync(input, DOCUMENT_CAP) else {
        return Err(EXIT_REQUEST);
    };
    let calls: Vec<Call> = request.calls.into_iter().map(Call::from).collect();
    run_calls(document, &calls, output)?;
    output.flush().map_err(|_| EXIT_OUTPUT)
}

/// Runs the calls in order on one document, stopping at the first error,
/// then writes `done`. A document that does not open fails the first call.
fn run_calls(document: Vec<u8>, calls: &[Call], output: &mut impl Write) -> Result<(), u8> {
    if calls == [Call::Signature] {
        match convert::signature(&document) {
            Ok(reply) => {
                let (wire, bytes) = ok_reply(&reply);
                write_json(output, &wire)?;
                write_frame(output, TAG_BYTES, bytes.ok_or(EXIT_OUTPUT)?)
                    .map_err(|_| EXIT_OUTPUT)?;
            }
            Err(e) => write_json(output, &err_reply(e))?,
        }
    } else if !calls.is_empty() {
        match convert::open(document) {
            Err(failure) => write_json(output, &err_reply(failure))?,
            Ok(mut doc) => {
                for call in calls {
                    match convert::run_call(&mut doc, call) {
                        Ok(reply) => {
                            let (wire, bytes) = ok_reply(&reply);
                            write_json(output, &wire)?;
                            if let Some(bytes) = bytes {
                                write_frame(output, TAG_BYTES, bytes).map_err(|_| EXIT_OUTPUT)?;
                            }
                            // Now, not at the end: the replies the parent
                            // has read tell it which call was in flight
                            // when a limit ends the child.
                            output.flush().map_err(|_| EXIT_OUTPUT)?;
                        }
                        Err(failure) => {
                            write_json(output, &err_reply(failure))?;
                            break;
                        }
                    }
                }
            }
        }
    }
    write_json(output, &done_reply())
}

fn write_json(output: &mut impl Write, reply: &WireReply) -> Result<(), u8> {
    let json = serde_json::to_vec(reply).map_err(|_| EXIT_OUTPUT)?;
    write_frame(output, TAG_JSON, &json).map_err(|_| EXIT_OUTPUT)
}

#[cfg(test)]
mod tests {
    use signxline_api::render::PdfFailure;

    use super::*;
    use crate::render::protocol::Decoder;

    fn request(calls: &[Call], version: u32, document: &[u8]) -> Vec<u8> {
        let mut wire = WireRequest::new(calls);
        wire.v = version;
        let mut out = Vec::new();
        write_frame(&mut out, TAG_JSON, &serde_json::to_vec(&wire).unwrap()).unwrap();
        write_frame(&mut out, TAG_BYTES, document).unwrap();
        out
    }

    /// Serves a request and decodes what it wrote.
    fn answer(calls: &[Call], input: &[u8]) -> Result<signxline_api::render::RenderOutput, u8> {
        let mut output = Vec::new();
        serve(&mut &input[..], &mut output)?;
        let mut decoder = Decoder::new(calls);
        let mut written = output.as_slice();
        while !decoder.is_done() {
            let frame = read_frame_sync(&mut written, DOCUMENT_CAP).expect("a frame");
            decoder.push(frame).expect("a reply that fits the calls");
        }
        assert!(written.is_empty(), "nothing after done");
        Ok(decoder.finish().expect("done"))
    }

    #[test]
    fn signature_pixels_survive() {
        let wire: super::super::protocol::WireCall =
            serde_json::from_str(r#""signature""#).unwrap();
        let calls = [Call::from(wire)];
        for alpha in [0, 128] {
            let mut png = Vec::new();
            {
                let mut e = png::Encoder::new(&mut png, 1, 1);
                e.set_color(png::ColorType::Rgba);
                e.add_text_chunk("private".into(), "comment".into())
                    .unwrap();
                e.write_header()
                    .unwrap()
                    .write_image_data(&[10, 20, 30, alpha])
                    .unwrap();
            }
            let out = answer(&calls, &request(&calls, PROTOCOL_VERSION, &png)).unwrap();
            if alpha == 0 {
                assert!(out.error.is_some());
                continue;
            }
            let [signxline_api::render::Reply::Rewritten(bytes)] = out.replies.as_slice() else {
                panic!("no signature")
            };
            assert!(!bytes.windows(4).any(|s| s == b"tEXt"));
            let mut r = png::Decoder::new(std::io::Cursor::new(bytes))
                .read_info()
                .unwrap();
            let mut pixels = [0; 4];
            r.next_frame(&mut pixels).unwrap();
            assert_eq!(pixels, [10, 20, 30, alpha]);
        }
    }
    #[test]
    fn no_calls_answer_done_only() {
        let output = answer(&[], &request(&[], PROTOCOL_VERSION, b"not a pdf")).unwrap();
        assert!(output.replies.is_empty());
        assert_eq!(output.error, None);
    }

    #[test]
    fn a_document_that_does_not_open_fails_the_first_call() {
        let calls = [Call::Open, Call::HasSignatures];
        let output = answer(&calls, &request(&calls, PROTOCOL_VERSION, b"not a pdf")).unwrap();
        assert!(output.replies.is_empty());
        let (at, failure) = output.error.expect("an error");
        assert_eq!(at, 0);
        assert!(
            matches!(failure, PdfFailure::Malformed | PdfFailure::NoPages),
            "{failure:?}"
        );
    }

    /// The largest request the API sends passes the reply caps: 10,001
    /// queries of 200 characters of 3 bytes each.
    #[test]
    fn a_request_over_the_reply_caps_is_read() {
        use crate::render::protocol::JSON_CAP;
        use signxline_core::tabs::anchor::AnchorQueryKey;

        let queries = (0..10_001)
            .map(|i| AnchorQueryKey {
                text: format!("{i:05}{}", "\u{20AC}".repeat(195)),
                case_sensitive: false,
                whole_word: false,
                allow_white_space: false,
            })
            .collect();
        let calls = [Call::FindAnchors {
            queries,
            max_per_query: 1001,
            max_total: 10_001,
        }];
        let input = request(&calls, PROTOCOL_VERSION, b"not a pdf");
        assert!(input.len() as u64 > JSON_CAP, "{}", input.len());
        let output = answer(&calls, &input).expect("the request is read");
        assert!(output.replies.is_empty());
        assert_eq!(output.error.map(|(at, _)| at), Some(0));
    }

    #[test]
    fn bad_requests_are_refused() {
        let calls = [Call::Open];
        // Another version.
        assert_eq!(
            answer(&calls, &request(&calls, 2, b"%PDF-1.7")).unwrap_err(),
            EXIT_REQUEST
        );
        // The document first.
        let mut swapped = Vec::new();
        write_frame(&mut swapped, TAG_BYTES, b"%PDF-1.7").unwrap();
        assert_eq!(answer(&calls, &swapped).unwrap_err(), EXIT_REQUEST);
        // No document.
        let full = request(&calls, PROTOCOL_VERSION, b"%PDF-1.7");
        let json_only = &full[..full.len() - 5 - 8];
        assert_eq!(answer(&calls, json_only).unwrap_err(), EXIT_REQUEST);
        // Nothing at all.
        assert_eq!(answer(&calls, &[]).unwrap_err(), EXIT_REQUEST);
    }
}
