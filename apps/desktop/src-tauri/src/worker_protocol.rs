//! The frames between the app and a worker (Plan 4.2 spec §5).
//!
//! Every message is a frame: one tag byte, `J` for JSON or `B` for bytes, a
//! `u64` length in big-endian order, then that many bytes. A request is one
//! `J` frame, `{"version": …, "parent": …, "request": …}`, then the `B`
//! frames its request names. An answer is one `J` frame, `{"ok": …}` or
//! `{"refused": …}`, then the `B` frames its reply names. A frame longer than
//! `CAP` is refused from its length alone, before any of its body is read.
//!
//! The requests come in Task 4. Until then the only one is `Echo`, which
//! exists in test builds only.

use std::fmt;
use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The version of the protocol this build speaks. A worker that gets another
/// one ends without an answer: after an update in place, a new worker can be
/// a newer binary than the app.
pub const PROTOCOL_VERSION: u32 = 1;

/// The longest frame, as the server's.
const CAP: u64 = 256 << 20;

/// The tag of a JSON frame.
pub const TAG_JSON: u8 = b'J';
/// The tag of a bytes frame.
pub const TAG_BYTES: u8 = b'B';

/// The tag and the length.
const HEADER_LEN: usize = 9;

// ------------------------------------------------------------------ frames

/// One frame.
#[derive(Clone, PartialEq, Eq)]
pub enum Frame {
    Json(Vec<u8>),
    Bytes(Vec<u8>),
}

impl Frame {
    fn new(tag: u8, body: Vec<u8>) -> Frame {
        if tag == TAG_JSON {
            Frame::Json(body)
        } else {
            Frame::Bytes(body)
        }
    }

    pub fn tag(&self) -> u8 {
        match self {
            Frame::Json(_) => TAG_JSON,
            Frame::Bytes(_) => TAG_BYTES,
        }
    }

    pub fn body(&self) -> &[u8] {
        match self {
            Frame::Json(body) | Frame::Bytes(body) => body,
        }
    }
}

/// The kind and the length only.
impl fmt::Debug for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Frame::Json(_) => "Json",
            Frame::Bytes(_) => "Bytes",
        };
        f.debug_struct(kind)
            .field("len", &self.body().len())
            .finish()
    }
}

/// Why a frame could not be read.
#[derive(Debug, PartialEq, Eq)]
pub enum FrameError {
    /// The stream ended before a frame began.
    Closed,
    /// The stream ended inside a frame.
    Truncated,
    /// A tag other than `J` and `B`.
    UnknownTag(u8),
    /// The frame's length passes the cap; its body was not read.
    OverCap {
        len: u64,
    },
    Io(io::ErrorKind),
}

/// The header of a frame of this tag and length, or an error for a frame
/// over the cap.
fn frame_header(tag: u8, len: usize) -> io::Result<[u8; HEADER_LEN]> {
    let len = u64::try_from(len)
        .ok()
        .filter(|len| *len <= CAP)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a frame over the cap"))?;
    let mut header = [0; HEADER_LEN];
    header[0] = tag;
    header[1..].copy_from_slice(&len.to_be_bytes());
    Ok(header)
}

/// Writes one frame (the worker, tests).
pub fn write_frame(writer: &mut impl Write, tag: u8, body: &[u8]) -> io::Result<()> {
    Write::write_all(writer, &frame_header(tag, body.len())?)?;
    Write::write_all(writer, body)
}

/// Writes one frame to an async writer (the app).
pub async fn write_frame_async<W: AsyncWrite + Unpin>(
    writer: &mut W,
    tag: u8,
    body: &[u8],
) -> io::Result<()> {
    AsyncWriteExt::write_all(writer, &frame_header(tag, body.len())?).await?;
    AsyncWriteExt::write_all(writer, body).await
}

/// The tag and the length of a header of which `filled` bytes arrived, or
/// why it is none.
fn parse_header(header: &[u8; HEADER_LEN], filled: usize) -> Result<(u8, u64), FrameError> {
    if filled == 0 {
        return Err(FrameError::Closed);
    }
    let tag = header[0];
    if tag != TAG_JSON && tag != TAG_BYTES {
        return Err(FrameError::UnknownTag(tag));
    }
    if filled < HEADER_LEN {
        return Err(FrameError::Truncated);
    }
    let mut len = [0; 8];
    len.copy_from_slice(&header[1..]);
    let len = u64::from_be_bytes(len);
    if len > CAP {
        return Err(FrameError::OverCap { len });
    }
    Ok((tag, len))
}

/// Reads one frame from a blocking reader (the worker, tests). The body
/// grows as it arrives, so a length that the stream doesn't hold reserves no
/// memory up front.
pub fn read_frame_sync(reader: &mut impl Read) -> Result<Frame, FrameError> {
    let mut header = [0; HEADER_LEN];
    let mut filled = 0;
    while filled < HEADER_LEN {
        match Read::read(reader, &mut header[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(FrameError::Io(e.kind())),
        }
    }
    let (tag, len) = parse_header(&header, filled)?;
    let mut body = Vec::new();
    Read::read_to_end(&mut Read::take(reader, len), &mut body)
        .map_err(|e| FrameError::Io(e.kind()))?;
    if body.len() as u64 != len {
        return Err(FrameError::Truncated);
    }
    Ok(Frame::new(tag, body))
}

/// Reads one frame from an async reader (the app), in the same way.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Frame, FrameError> {
    let mut header = [0; HEADER_LEN];
    let mut filled = 0;
    while filled < HEADER_LEN {
        match AsyncReadExt::read(reader, &mut header[filled..]).await {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(FrameError::Io(e.kind())),
        }
    }
    let (tag, len) = parse_header(&header, filled)?;
    let mut body = Vec::new();
    AsyncReadExt::read_to_end(&mut AsyncReadExt::take(reader, len), &mut body)
        .await
        .map_err(|e| FrameError::Io(e.kind()))?;
    if body.len() as u64 != len {
        return Err(FrameError::Truncated);
    }
    Ok(Frame::new(tag, body))
}

// ---------------------------------------------------------------- requests

/// The `J` frame of a request.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestHeader {
    pub version: u32,
    /// The app's process ID, which the worker compares with its parent's.
    pub parent: u32,
    pub request: Request,
}

/// What the worker reads of the header first, before the request itself: a
/// header of another version may hold a request this build doesn't know.
#[derive(Debug, Deserialize)]
pub struct Preamble {
    pub version: u32,
    pub parent: u32,
}

/// What a worker is asked to do.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    #[cfg(test)]
    Echo(Echo),
}

impl Request {
    /// The number of `B` frames that follow the header.
    pub fn frames(&self) -> usize {
        match *self {
            #[cfg(test)]
            Request::Echo(_) => 1,
        }
    }
}

// ------------------------------------------------------------------ answers

/// The `J` frame of a request that was answered.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answered {
    pub ok: Reply,
}

/// The `J` frame of a request that was refused. No `B` frame follows.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refusal {
    pub refused: Reason,
}

/// What a worker answered.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    #[cfg(test)]
    Echo(EchoReply),
}

impl Reply {
    /// The number of `B` frames that follow the answer.
    pub fn frames(&self) -> usize {
        match *self {
            #[cfg(test)]
            Reply::Echo(_) => 1,
        }
    }

    /// Whether this is the kind of reply the request asks for.
    pub fn answers(&self, request: &Request) -> bool {
        match *request {
            #[cfg(test)]
            Request::Echo(_) => match *self {
                Reply::Echo(_) => true,
            },
        }
    }
}

/// Why a worker refused a request: a closed list, so that nothing of a
/// document's content can come back in one (Task 4 maps the PDF engine's
/// errors to it).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Reason {
    Password,
    Signed,
    Damaged,
    TooLarge,
    TooComplex,
    Layers,
    CannotDraw,
    Unusable { item: usize },
}

/// Why a call of a worker failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerFailure {
    /// The worker answered with a refusal.
    Refused(Reason),
    /// The worker couldn't be started, missed its deadline, ended without an
    /// answer, or answered something else than the protocol allows.
    Crashed,
}

/// A worker's answer: its reply and the bytes frames that came with it.
pub struct Answer {
    pub reply: Reply,
    pub bytes: Vec<Vec<u8>>,
}

/// The reply, and the sizes of the bytes only.
impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sizes: Vec<usize> = self.bytes.iter().map(Vec::len).collect();
        f.debug_struct("Answer")
            .field("reply", &self.reply)
            .field("bytes", &sizes)
            .finish()
    }
}

// --------------------------------------------------------------- test only

/// Answers what the worker sees of its own process, and the bytes it got.
#[cfg(test)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Echo {
    /// Never answers.
    pub hang: bool,
    /// Panics.
    pub panic: bool,
    /// Refuses with this reason.
    pub refuse: Option<Reason>,
    /// Answers the names of its environment.
    pub env: bool,
    /// Answers for each of these descriptors whether it is open.
    pub probe: Vec<i32>,
    /// Answers its resource limits.
    pub limits: bool,
    /// Writes one more frame after its answer or its refusal.
    pub extra: bool,
}

/// The answer of an `Echo`.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EchoReply {
    pub env: Vec<String>,
    pub open: Vec<bool>,
    /// Name, soft and hard limit; `None` is no limit.
    pub limits: Vec<(String, Option<u64>, Option<u64>)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_header(tag: u8, len: u64) -> Vec<u8> {
        let mut out = vec![tag];
        out.extend_from_slice(&len.to_be_bytes());
        out
    }

    #[tokio::test]
    async fn frames_round_trip() {
        for (tag, body) in [
            (TAG_JSON, br#"{"ok":1}"#.to_vec()),
            (TAG_BYTES, vec![0, 1, 2, 255]),
            (TAG_BYTES, Vec::new()),
        ] {
            let mut written = Vec::new();
            write_frame(&mut written, tag, &body).unwrap();
            assert_eq!(written.len(), HEADER_LEN + body.len());
            assert_eq!(
                written[..HEADER_LEN],
                raw_header(tag, body.len() as u64)[..]
            );
            let mut written_async = Vec::new();
            write_frame_async(&mut written_async, tag, &body)
                .await
                .unwrap();
            assert_eq!(written_async, written);

            let read = [
                read_frame_sync(&mut written.as_slice()).unwrap(),
                read_frame(&mut written.as_slice()).await.unwrap(),
            ];
            for frame in read {
                assert_eq!(frame.tag(), tag);
                assert_eq!(frame.body(), body.as_slice());
            }
        }

        // Frames in a row are read one by one, then the stream is closed.
        let mut two = Vec::new();
        write_frame(&mut two, TAG_JSON, b"{}").unwrap();
        write_frame(&mut two, TAG_BYTES, b"x").unwrap();
        let mut reader = two.as_slice();
        assert_eq!(
            read_frame_sync(&mut reader).unwrap(),
            Frame::Json(b"{}".to_vec())
        );
        assert_eq!(
            read_frame_sync(&mut reader).unwrap(),
            Frame::Bytes(b"x".to_vec())
        );
        let closed = Some(FrameError::Closed);
        assert_eq!(read_frame_sync(&mut reader).err(), closed);
        let mut reader = two.as_slice();
        assert_eq!(
            read_frame(&mut reader).await.unwrap(),
            Frame::Json(b"{}".to_vec())
        );
        assert_eq!(
            read_frame(&mut reader).await.unwrap(),
            Frame::Bytes(b"x".to_vec())
        );
        assert_eq!(read_frame(&mut reader).await.err(), closed);
    }

    #[tokio::test]
    async fn frame_over_cap_refused() {
        assert_eq!(CAP, 256 * 1024 * 1024);
        for tag in [TAG_JSON, TAG_BYTES] {
            // Over the cap: refused from the length alone. No body follows,
            // so reading one would be `Truncated`.
            for len in [CAP + 1, u64::MAX] {
                let over = raw_header(tag, len);
                assert_eq!(
                    read_frame_sync(&mut over.as_slice()).err(),
                    Some(FrameError::OverCap { len })
                );
                assert_eq!(
                    read_frame(&mut over.as_slice()).await.err(),
                    Some(FrameError::OverCap { len })
                );
            }
            // At the cap: the length is taken, and the missing body is
            // `Truncated`.
            let at = raw_header(tag, CAP);
            let truncated = Some(FrameError::Truncated);
            assert_eq!(read_frame_sync(&mut at.as_slice()).err(), truncated);
            assert_eq!(read_frame(&mut at.as_slice()).await.err(), truncated);
        }
        // The writer refuses what the reader would.
        let over = usize::try_from(CAP + 1).unwrap();
        assert!(frame_header(TAG_BYTES, over).is_err());
        let at = usize::try_from(CAP).unwrap();
        assert!(frame_header(TAG_BYTES, at).is_ok());

        // Another tag, and a header cut short.
        let other = raw_header(b'X', 0);
        let unknown = Some(FrameError::UnknownTag(b'X'));
        assert_eq!(read_frame_sync(&mut other.as_slice()).err(), unknown);
        let short: &[u8] = &[TAG_JSON, 0, 0];
        let truncated = Some(FrameError::Truncated);
        assert_eq!(read_frame_sync(&mut &short[..]).err(), truncated);
        assert_eq!(read_frame(&mut &short[..]).await.err(), truncated);
    }

    #[test]
    fn debug_shows_sizes_only() {
        let frame = Frame::Bytes(b"MARKER-1".to_vec());
        let shown = format!("{frame:?}");
        assert!(!shown.contains("MARKER-1"), "{shown}");
        assert!(shown.contains('8'), "{shown}");

        let answer = Answer {
            reply: Reply::Echo(EchoReply {
                env: Vec::new(),
                open: Vec::new(),
                limits: Vec::new(),
            }),
            bytes: vec![b"MARKER-2".to_vec()],
        };
        let shown = format!("{answer:?}");
        assert!(!shown.contains("MARKER-2"), "{shown}");
        assert!(shown.contains("[8]"), "{shown}");
    }

    #[test]
    fn answers_are_one_or_the_other() {
        let refused = br#"{"refused":"damaged"}"#;
        assert_eq!(
            serde_json::from_slice::<Refusal>(refused).unwrap().refused,
            Reason::Damaged
        );
        assert!(serde_json::from_slice::<Answered>(refused).is_err());
        let unusable = br#"{"refused":{"unusable":{"item":3}}}"#;
        assert_eq!(
            serde_json::from_slice::<Refusal>(unusable).unwrap().refused,
            Reason::Unusable { item: 3 }
        );
        let wrong: [&[u8]; 3] = [
            br#"{"refused":"damaged","ok":{"echo":{"env":[],"open":[],"limits":[]}}}"#,
            br#"{"refused":"no_such_reason"}"#,
            br#"{"refused":{"unusable":{"item":3,"extra":1}}}"#,
        ];
        for wrong in wrong {
            assert!(serde_json::from_slice::<Refusal>(wrong).is_err());
            assert!(serde_json::from_slice::<Answered>(wrong).is_err());
        }
    }
}
