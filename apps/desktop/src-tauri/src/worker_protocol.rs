//! The frames between the app and a worker (Plan 4.2 spec §5).
//!
//! Every message is a frame: one tag byte, `J` for JSON or `B` for bytes, a
//! `u64` length in big-endian order, then that many bytes. A request is one
//! `J` frame, `{"version": …, "parent": …, "request": …}`, then the `B`
//! frames its request names. An answer is one `J` frame, `{"ok": …}` or
//! `{"refused": …}`, then the `B` frames its reply names. A frame longer than
//! `CAP` is refused from its length alone, before any of its body is read.
//!
//! There are four requests: `prepare`, `render`, `build` and `verify`. Test
//! builds have one more, `echo`.

use std::fmt;
use std::io::{self, Read, Write};
use std::ops::Range;

use serde::{Deserialize, Serialize};
use signxline_pdf::Space;
use time::OffsetDateTime;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::items::{Field, Item, ItemKind, PageSize};

/// The version of the protocol this build speaks. A worker that gets another
/// one ends without an answer: after an update in place, a new worker can be
/// a newer binary than the app.
pub const PROTOCOL_VERSION: u32 = 1;

/// The longest frame, as the server's.
pub(crate) const CAP: u64 = 256 << 20;

/// The longest side of a page image, in pixels: the PDF engine draws none that
/// is wider or higher.
const MAX_SIDE: u32 = 8192;

/// The most pixels of a page image that the PDF engine draws.
const MAX_PIXELS: u64 = 32_000_000;

/// The largest space for a seal that the PDF engine makes, in bytes.
pub(crate) const MAX_SPACE: usize = 128 * 1024;

/// What a file begins with, as the server asks of one.
const PDF_HEADER: &[u8] = b"%PDF-";

/// What a PNG begins with.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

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
    /// Makes a document ready to be drawn on, and lists its form fields. Its
    /// frame is the original file.
    Prepare,
    /// Draws a page, this many pixels wide. Page numbers start at 1. Its frame
    /// is the prepared file.
    Render { page: u32, width: u32 },
    /// Draws items on the prepared file. Its frames are that file, then the
    /// PNG of the signature and that of the initials, each only if an item
    /// uses it.
    Build(Build),
    /// Whether a sealed copy still has this space for its seal. Its frame is
    /// the copy with the seal's digits set back to `0`.
    Verify { space: Space },
}

/// What a copy is built from, beside the bytes frames.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Build {
    /// In the order in which they are drawn.
    pub items: Vec<Item>,
    /// The size of the space for a seal, in bytes; 0 is no seal.
    pub space: usize,
    /// The time written with that space, in seconds since 1970.
    pub seconds: i64,
    /// The copy's ID, for its metadata.
    pub id: String,
}

/// The number of items and the space only.
impl fmt::Debug for Build {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Build")
            .field("items", &self.items.len())
            .field("space", &self.space)
            .finish_non_exhaustive()
    }
}

impl Build {
    /// Whether the PDF engine takes these values. A page past the end isn't
    /// found here, because only the worker knows how many there are.
    fn is_valid(&self) -> bool {
        // The time is written with a year of four digits.
        let has_time = OffsetDateTime::from_unix_timestamp(self.seconds)
            .is_ok_and(|at| (1..=9999).contains(&at.year()));
        let is_printable = self.id.bytes().all(|byte| matches!(byte, 0x20..=0x7E));
        self.items.iter().all(|item| item.page >= 1)
            && self.space <= MAX_SPACE
            && has_time
            && is_printable
            && !self.id.trim().is_empty()
    }
}

impl Request {
    /// The number of `B` frames that follow the header.
    pub fn frames(&self) -> usize {
        match self {
            #[cfg(test)]
            Request::Echo(_) => 1,
            Request::Prepare | Request::Render { .. } | Request::Verify { .. } => 1,
            Request::Build(build) => {
                let uses = |kind: ItemKind| build.items.iter().any(|item| item.kind == kind);
                let signature = uses(ItemKind::Signature);
                let initials = uses(ItemKind::Initials);
                1 + usize::from(signature) + usize::from(initials)
            }
        }
    }

    /// Whether the request may be sent. The app doesn't start a worker for
    /// one that may not, and a worker doesn't answer it: a mistake of the app
    /// must not look like a damaged document.
    pub fn is_valid(&self) -> bool {
        match self {
            Request::Render { page, width } => *page >= 1 && (1..=MAX_SIDE).contains(width),
            Request::Build(build) => build.is_valid(),
            _ => true,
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
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    #[cfg(test)]
    Echo(EchoReply),
    /// The frame is the prepared file.
    Prepared {
        pages: Vec<PageSize>,
        fields: Vec<Field>,
        /// The indices of the fields whose value can't be drawn.
        unusable: Vec<usize>,
    },
    /// The frame is the page as a PNG.
    Rendered,
    /// The frame is the copy.
    Built {
        /// Where its space for a seal is, if one was asked for.
        space: Option<Space>,
    },
    /// No frame follows.
    Verified { same: bool },
}

/// Of a document only how much there is.
impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(test)]
            Reply::Echo(reply) => f.debug_tuple("Echo").field(reply).finish(),
            Reply::Prepared {
                pages,
                fields,
                unusable,
            } => f
                .debug_struct("Prepared")
                .field("pages", &pages.len())
                .field("fields", &fields.len())
                .field("unusable", &unusable.len())
                .finish(),
            Reply::Rendered => f.write_str("Rendered"),
            Reply::Built { space } => f.debug_struct("Built").field("space", space).finish(),
            Reply::Verified { same } => f.debug_struct("Verified").field("same", same).finish(),
        }
    }
}

impl Reply {
    /// The number of `B` frames that follow the answer.
    pub fn frames(&self) -> usize {
        match self {
            #[cfg(test)]
            Reply::Echo(_) => 1,
            Reply::Prepared { .. } | Reply::Rendered | Reply::Built { .. } => 1,
            Reply::Verified { .. } => 0,
        }
    }

    /// Whether this is the kind of reply the request asks for. A copy has a
    /// space for a seal exactly if one was asked for.
    pub fn answers(&self, request: &Request) -> bool {
        match (request, self) {
            #[cfg(test)]
            (Request::Echo(_), Reply::Echo(_)) => true,
            (Request::Prepare, Reply::Prepared { .. })
            | (Request::Render { .. }, Reply::Rendered)
            | (Request::Verify { .. }, Reply::Verified { .. }) => true,
            (Request::Build(build), Reply::Built { space }) => space.is_some() == (build.space > 0),
            _ => false,
        }
    }

    /// Whether what this reply says fits the request and the bytes that came
    /// with it. A document may have taken its worker over, so the app takes no
    /// index, page or place from it that isn't there, no file that doesn't
    /// begin like a PDF, and no image that doesn't begin like a PNG of the
    /// width asked for.
    pub fn is_sound(&self, request: &Request, bytes: &[Vec<u8>]) -> bool {
        let first = bytes.first();
        let file = first.filter(|file| file.starts_with(PDF_HEADER));
        match (self, request) {
            #[cfg(test)]
            (Reply::Echo(_), _) => true,
            (
                Reply::Prepared {
                    pages,
                    fields,
                    unusable,
                },
                _,
            ) => {
                let is_there = |page: u32| (1..=pages.len()).contains(&(page as usize));
                let mut listed = fields.iter().enumerate();
                file.is_some()
                    && !pages.is_empty()
                    && listed.all(|(at, field)| field.index == at && is_there(field.page))
                    && unusable.iter().all(|index| *index < fields.len())
            }
            (Reply::Rendered, Request::Render { width, .. }) => {
                first.is_some_and(|image| is_page_image(image, *width))
            }
            (Reply::Built { space }, Request::Build(build)) => file.is_some_and(|copy| {
                let space = space.as_ref();
                space.is_none_or(|space| is_empty_space(copy, space, build.space))
            }),
            (Reply::Rendered | Reply::Built { .. }, _) => false,
            (Reply::Verified { .. }, _) => true,
        }
    }
}

/// Whether the bytes begin with the header of a PNG of this width, and of a
/// size that the PDF engine draws. Unlike the server's check, it can't tell
/// the exact height.
fn is_page_image(png: &[u8], width: u32) -> bool {
    let number = |place: Range<usize>| {
        let digits = <[u8; 4]>::try_from(png.get(place)?).ok()?;
        Some(u32::from_be_bytes(digits))
    };
    png.starts_with(PNG_SIGNATURE)
        && png.get(12..16) == Some(b"IHDR".as_slice())
        && number(16..20) == Some(width)
        && number(20..24).is_some_and(|height| {
            let pixels = u64::from(width) * u64::from(height);
            (1..=MAX_SIDE).contains(&height) && pixels <= MAX_PIXELS
        })
}

/// Whether the copy has, at this place, room for `size` bytes that is still
/// empty, and the byte range that leaves out exactly that: the server's check
/// (`finished.rs`).
fn is_empty_space(copy: &[u8], space: &Space, size: usize) -> bool {
    let digits = copy
        .get(space.contents.clone())
        .and_then(|found| found.strip_prefix(b"<"))
        .and_then(|found| found.strip_suffix(b">"));
    let (Some(digits), Some(length)) = (digits, size.checked_mul(2)) else {
        return false;
    };
    // `contents` ends in the copy, because it was found there.
    let (start, end) = (space.contents.start, space.contents.end);
    let range = format!("[0 {start:10} {end:10} {:10}]", copy.len() - end);
    digits.len() == length
        && digits.iter().all(|digit| *digit == b'0')
        && copy.get(space.byte_range.clone()) == Some(range.as_bytes())
}

/// Why a worker refused a request: a closed list, so that nothing of a
/// document's content can come back in one. `worker_requests` maps the PDF
/// engine's errors to it.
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

impl Reason {
    /// Whether the request can be refused for this: only a build has items,
    /// and only one of its own can be named.
    pub fn is_sound(&self, request: &Request) -> bool {
        match (self, request) {
            #[cfg(test)]
            (_, Request::Echo(_)) => true,
            (Reason::Unusable { item }, Request::Build(build)) => *item < build.items.len(),
            (Reason::Unusable { .. }, _) => false,
            _ => true,
        }
    }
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
    use crate::items::{Choice, Kind, Rect};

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

    const RECT: Rect = Rect {
        x: 1.0,
        y: 2.0,
        width: 3.0,
        height: 4.0,
    };

    fn build(kinds: &[ItemKind], space: usize) -> Build {
        let item = |kind: &ItemKind| Item {
            page: 1,
            rect: RECT,
            kind: kind.clone(),
        };
        Build {
            items: kinds.iter().map(item).collect(),
            space,
            seconds: 0,
            id: "MARKER-ID".into(),
        }
    }

    fn space() -> Space {
        Space {
            contents: 10..20,
            byte_range: 30..40,
        }
    }

    #[test]
    fn debug_shows_no_content() {
        let text = ItemKind::Text {
            value: "MARKER-ITEM".into(),
            multiline: false,
        };
        let shown = format!("{text:?}");
        assert!(!shown.contains("MARKER"), "{shown}");
        assert!(shown.contains("11"), "{shown}");
        let header = RequestHeader {
            version: PROTOCOL_VERSION,
            parent: 1,
            request: Request::Build(build(&[text], 0)),
        };
        let shown = format!("{header:?}");
        assert!(!shown.contains("MARKER"), "{shown}");

        let field = Field {
            index: 0,
            name: "MARKER-NAME".into(),
            group: "MARKER-GROUP".into(),
            kind: Kind::Choice {
                options: vec![Choice {
                    export: "MARKER-EXPORT".into(),
                    display: "MARKER-DISPLAY".into(),
                }],
                combo: true,
                multi_select: false,
            },
            page: 1,
            bounds: RECT,
            value: Some("MARKER-VALUE".into()),
            read_only: false,
            required: false,
        };
        let button = Kind::Radio {
            on_state: "MARKER-STATE".into(),
            checked: true,
        };
        let shown = format!("{field:?} {button:?}");
        assert!(!shown.contains("MARKER"), "{shown}");
        let answered = Answered {
            ok: Reply::Prepared {
                pages: Vec::new(),
                fields: vec![field],
                unusable: vec![0],
            },
        };
        let shown = format!("{answered:?}");
        assert!(!shown.contains("MARKER"), "{shown}");
    }

    #[test]
    fn a_reply_answers_its_own_request_only() {
        // Each request, and its own reply at the same place.
        let requests = [
            Request::Echo(Echo::default()),
            Request::Prepare,
            Request::Render { page: 1, width: 1 },
            Request::Build(build(&[], 0)),
            Request::Build(build(&[], 1)),
            Request::Verify { space: space() },
        ];
        let replies = [
            Reply::Echo(EchoReply {
                env: Vec::new(),
                open: Vec::new(),
                limits: Vec::new(),
            }),
            Reply::Prepared {
                pages: Vec::new(),
                fields: Vec::new(),
                unusable: Vec::new(),
            },
            Reply::Rendered,
            Reply::Built { space: None },
            Reply::Built {
                space: Some(space()),
            },
            Reply::Verified { same: false },
        ];
        for (asked, request) in requests.iter().enumerate() {
            for (answered, reply) in replies.iter().enumerate() {
                let expected = asked == answered;
                assert_eq!(reply.answers(request), expected, "{request:?}, {reply:?}");
            }
        }
    }

    #[test]
    fn a_field_list_must_fit_its_pages_and_itself() {
        let field = |index, page| Field {
            index,
            name: String::new(),
            group: format!("#{index}"),
            kind: Kind::Signature,
            page,
            bounds: RECT,
            value: None,
            read_only: false,
            required: false,
        };
        let is_sound = |fields: Vec<Field>, unusable: Vec<usize>| {
            let page = PageSize {
                width: 612.0,
                height: 792.0,
                rotation: 0,
            };
            let reply = Reply::Prepared {
                pages: vec![page.clone(), page],
                fields,
                unusable,
            };
            reply.is_sound(&Request::Prepare, &[b"%PDF-".to_vec()])
        };
        assert!(is_sound(Vec::new(), Vec::new()));
        assert!(is_sound(vec![field(0, 2), field(1, 1)], vec![1]));
        assert!(!is_sound(vec![field(0, 0)], Vec::new()), "page 0");
        assert!(!is_sound(vec![field(0, 3)], Vec::new()), "no such page");
        assert!(!is_sound(vec![field(1, 1)], Vec::new()), "another index");
        assert!(!is_sound(vec![field(0, 1)], vec![1]), "no such field");
    }

    #[test]
    fn a_document_has_a_page() {
        let reply = Reply::Prepared {
            pages: Vec::new(),
            fields: Vec::new(),
            unusable: Vec::new(),
        };
        assert!(!reply.is_sound(&Request::Prepare, &[b"%PDF-".to_vec()]));
    }

    #[test]
    fn a_file_begins_like_a_pdf() {
        let page = PageSize {
            width: 612.0,
            height: 792.0,
            rotation: 0,
        };
        let prepared = Reply::Prepared {
            pages: vec![page],
            fields: Vec::new(),
            unusable: Vec::new(),
        };
        let built = Reply::Built { space: None };
        for (request, reply) in [
            (Request::Prepare, prepared),
            (Request::Build(build(&[], 0)), built),
        ] {
            let is_sound = |file: &[u8]| reply.is_sound(&request, &[file.to_vec()]);
            assert!(is_sound(b"%PDF-1.7"), "{reply:?}");
            for wrong in ["%PDF", "x%PDF-", ""] {
                assert!(!is_sound(wrong.as_bytes()), "{wrong:?}, {reply:?}");
            }
            assert!(!reply.is_sound(&request, &[]), "no file, {reply:?}");
        }
    }

    /// The first 24 bytes of a PNG: its signature, the length and the name of
    /// its first chunk, then the width and the height.
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend_from_slice(&13_u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&height.to_be_bytes());
        png
    }

    #[test]
    fn an_image_is_a_png_of_the_width_asked_for() {
        let request = Request::Render {
            page: 1,
            width: 100,
        };
        let is_sound = |png: &[u8]| Reply::Rendered.is_sound(&request, &[png.to_vec()]);
        let good = png_header(100, 129);
        assert!(is_sound(&good));
        for height in [1, 8192] {
            assert!(is_sound(&png_header(100, height)), "{height}");
        }
        for height in [0, 8193] {
            assert!(!is_sound(&png_header(100, height)), "{height}");
        }
        for width in [99, 101] {
            assert!(!is_sound(&png_header(width, 129)), "{width}");
        }
        // 32 million pixels, and one row more.
        for (height, expected) in [(4000, true), (4001, false)] {
            let request = Request::Render {
                page: 1,
                width: 8000,
            };
            let image = png_header(8000, height);
            let found = Reply::Rendered.is_sound(&request, &[image]);
            assert_eq!(found, expected, "{height}");
        }
        let mut other = good.clone();
        other[0] = b'x';
        assert!(!is_sound(&other), "another signature");
        let mut other = good.clone();
        other[12..16].copy_from_slice(b"IDAT");
        assert!(!is_sound(&other), "another chunk");
        assert!(!is_sound(&good[..23]), "too short");
        assert!(!Reply::Rendered.is_sound(&request, &[]), "no image");
        let other = Reply::Rendered.is_sound(&Request::Prepare, &[good]);
        assert!(!other, "another request");
    }

    #[test]
    fn a_space_must_be_in_the_copy_and_empty() {
        // Four digits are room for two bytes.
        let copy = "%PDF-<0000> [0          5         11         41] end".to_owned();
        let place = Space {
            contents: 5..11,
            byte_range: 12..48,
        };
        let is_sound = |copy: &str, space: &Space, size| {
            let space = Some(space.clone());
            let request = Request::Build(build(&[], size));
            Reply::Built { space }.is_sound(&request, &[copy.as_bytes().to_vec()])
        };
        assert!(is_sound(&copy, &place, 2));
        assert!(!is_sound(&copy, &place, 1), "another size");
        assert!(!is_sound(&copy, &place, usize::MAX), "too large a size");
        let sealed = copy.replace("<0000>", "<0010>");
        assert!(!is_sound(&sealed, &place, 2), "not empty");
        assert!(!is_sound(&format!("{copy} "), &place, 2), "another range");
        // The same length, so that the space is where it was.
        let other = copy.replace("%PDF-", "%PDF ");
        assert!(!is_sound(&other, &place, 2), "not a PDF");
        #[allow(clippy::reversed_empty_ranges)]
        for contents in [5..10, 6..11, 5..1000, 11..5, usize::MAX..usize::MAX] {
            let space = Space {
                contents,
                ..place.clone()
            };
            assert!(!is_sound(&copy, &space, 2), "{space:?}");
        }
        for byte_range in [12..47, 0..36, 12..1000] {
            let space = Space {
                byte_range,
                ..place.clone()
            };
            assert!(!is_sound(&copy, &space, 2), "{space:?}");
        }
        let space = Some(place);
        let request = Request::Build(build(&[], 2));
        assert!(!Reply::Built { space }.is_sound(&request, &[]), "no copy");
    }

    #[test]
    fn only_an_item_of_the_build_is_unusable() {
        let check = ItemKind::Check { on: true };
        let request = Request::Build(build(&[check.clone(), check], 0));
        assert!(Reason::Unusable { item: 1 }.is_sound(&request));
        assert!(!Reason::Unusable { item: 2 }.is_sound(&request));
        assert!(!Reason::Unusable { item: 0 }.is_sound(&Request::Prepare));
        assert!(Reason::Damaged.is_sound(&Request::Prepare));
    }

    #[test]
    fn each_image_is_one_frame() {
        let (signature, initials) = (ItemKind::Signature, ItemKind::Initials);
        let check = ItemKind::Check { on: true };
        let frames = |kinds: &[ItemKind]| Request::Build(build(kinds, 0)).frames();
        assert_eq!(frames(&[]), 1);
        assert_eq!(frames(std::slice::from_ref(&check)), 1);
        assert_eq!(frames(&[signature.clone(), signature.clone()]), 2);
        assert_eq!(frames(&[initials.clone(), check]), 2);
        assert_eq!(frames(&[initials, signature]), 3);
    }

    #[test]
    fn widths_have_a_range() {
        let render = |width| Request::Render { page: 1, width };
        for width in [1, 8192] {
            assert!(render(width).is_valid(), "{width}");
        }
        for width in [0, 8193, u32::MAX] {
            assert!(!render(width).is_valid(), "{width}");
        }
        assert!(Request::Prepare.is_valid());
    }

    #[test]
    fn a_page_to_draw_has_a_number() {
        let render = |page| Request::Render { page, width: 1 };
        assert!(!render(0).is_valid());
        assert!(render(1).is_valid());
    }

    #[test]
    fn a_build_has_only_what_the_engine_takes() {
        let is_valid = |change: &dyn Fn(&mut Build)| {
            let mut changed = build(&[ItemKind::Check { on: true }], 0);
            change(&mut changed);
            Request::Build(changed).is_valid()
        };
        for (page, expected) in [(0, false), (1, true)] {
            let found = is_valid(&|build| build.items[0].page = page);
            assert_eq!(found, expected, "page {page}");
        }
        for (space, expected) in [(0, true), (131_072, true), (131_073, false)] {
            let found = is_valid(&|build| build.space = space);
            assert_eq!(found, expected, "space {space}");
        }
        // The first and the last second of the years 1 to 9999.
        for (seconds, expected) in [
            (-62_135_596_800, true),
            (253_402_300_799, true),
            (-62_135_596_801, false),
            (253_402_300_800, false),
            (i64::MIN, false),
            (i64::MAX, false),
        ] {
            let found = is_valid(&|build| build.seconds = seconds);
            assert_eq!(found, expected, "second {seconds}");
        }
        for (id, expected) in [
            ("offline-0123456789abcdef", true),
            ("", false),
            ("  ", false),
            ("one\ntwo", false),
            ("\u{e9}", false),
        ] {
            let found = is_valid(&|build| build.id = id.into());
            assert_eq!(found, expected, "ID {id:?}");
        }
    }
}
