//! An HTML source read and laid out in the child (Plan 2.4 spec §4, §9).
//!
//! The parent writes the `J` frame [`START`], a `J` frame with what the
//! document says beside its source, the recipients and the marker tabs,
//! then a `B` frame with the source. The child answers one `J` frame,
//! `{"refused": problems}` or `{"laid": {document, pages, spots}}`, and
//! after `laid` one `B` frame with the PDF, then exits 0. The reply is
//! untrusted: read under caps, with unknown fields refused, and the PDF
//! checked for its header.

use std::io::{Read, Write};

use serde::{Deserialize, Serialize};
use signxline_api::render::{HtmlJob, HtmlLaid, HtmlRead, RenderFailure};
use signxline_fonts::Fonts;
use signxline_templates::{
    HtmlDocument, HtmlRecipient, HtmlSettings, MAX_SOURCE, MarkerTab, PlacedSpot, Problems,
    Rendered,
};
use time::OffsetDateTime;
use tokio::process::Child;

use super::protocol::{
    Frame, FrameError, REQUEST_CAP, TAG_BYTES, TAG_JSON, read_frame_sync, read_frame_tagged,
    write_frame, write_frame_async,
};

pub(super) const START: &[u8] = br#"{"html":1}"#;

/// The `J` reply: the resolved document of a 2 MiB source, each character
/// at most 6 bytes in JSON, with its tabs and spots.
pub const HTML_REPLY_CAP: u64 = 32 << 20;
/// The `B` reply: the PDF of at most 500 pages of text.
pub const HTML_PDF_CAP: u64 = 64 << 20;

#[derive(Serialize)]
struct HeaderOut<'a> {
    settings: &'a HtmlSettings,
    recipients: &'a [HtmlRecipient],
    tabs: &'a [MarkerTab],
    seconds: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HeaderIn {
    settings: HtmlSettings,
    recipients: Vec<HtmlRecipient>,
    tabs: Vec<MarkerTab>,
    seconds: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ReplyOut<'a> {
    Refused(&'a Problems),
    Laid {
        document: &'a HtmlDocument,
        pages: u32,
        spots: &'a [PlacedSpot],
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum ReplyIn {
    Refused(Problems),
    Laid {
        document: HtmlDocument,
        pages: u32,
        spots: Vec<PlacedSpot>,
    },
}

/// The child's side: reads the request, answers it. `None` when the
/// request can't be read or the reply can't be written.
pub(super) fn serve(input: &mut impl Read, output: &mut impl Write) -> Option<()> {
    let Frame::Json(json) = read_frame_sync(input, REQUEST_CAP).ok()? else {
        return None;
    };
    let header: HeaderIn = serde_json::from_slice(&json).ok()?;
    let Frame::Bytes(source) = read_frame_sync(input, MAX_SOURCE as u64).ok()? else {
        return None;
    };
    let job = HtmlJob {
        source,
        settings: header.settings,
        recipients: header.recipients,
        tabs: header.tabs,
        made_at: OffsetDateTime::from_unix_timestamp(header.seconds).ok()?,
    };
    let fonts = Fonts::load(None).ok()?;
    match super::convert::read_html(&job, &fonts) {
        HtmlRead::Refused(problems) => {
            let reply = serde_json::to_vec(&ReplyOut::Refused(&problems)).ok()?;
            write_frame(output, TAG_JSON, &reply).ok()?;
        }
        HtmlRead::Laid(laid) => {
            let reply = serde_json::to_vec(&ReplyOut::Laid {
                document: &laid.document,
                pages: laid.rendered.pages,
                spots: &laid.rendered.spots,
            })
            .ok()?;
            write_frame(output, TAG_JSON, &reply).ok()?;
            write_frame(output, TAG_BYTES, &laid.rendered.pdf).ok()?;
        }
    }
    output.flush().ok()
}

/// The parent's side. `Err(TooLarge)` for a reply frame over its cap,
/// unread; `None` for any other answer that breaks the protocol or a child
/// that did not exit 0: the caller asks the child how it ended.
pub(super) async fn exchange(
    child: &mut Child,
    job: &HtmlJob,
) -> Option<Result<HtmlRead, RenderFailure>> {
    let mut input = child.stdin.take()?;
    let mut output = child.stdout.take()?;
    let header = serde_json::to_vec(&HeaderOut {
        settings: &job.settings,
        recipients: &job.recipients,
        tabs: &job.tabs,
        seconds: job.made_at.unix_timestamp(),
    })
    .ok()?;
    if header.len() as u64 > REQUEST_CAP || job.source.len() > MAX_SOURCE {
        return None;
    }
    write_frame_async(&mut input, TAG_JSON, START).await.ok()?;
    write_frame_async(&mut input, TAG_JSON, &header)
        .await
        .ok()?;
    write_frame_async(&mut input, TAG_BYTES, &job.source)
        .await
        .ok()?;
    drop(input);
    let Frame::Json(json) = (match read_frame_tagged(&mut output, HTML_REPLY_CAP, TAG_JSON).await {
        Err(FrameError::OverCap { .. }) => return Some(Err(RenderFailure::TooLarge)),
        frame => frame.ok()?,
    }) else {
        return None;
    };
    let read = match serde_json::from_slice(&json).ok()? {
        ReplyIn::Refused(problems) if !problems.first.is_empty() => HtmlRead::Refused(problems),
        ReplyIn::Refused(_) => return None,
        ReplyIn::Laid {
            document,
            pages,
            spots,
        } => {
            let Frame::Bytes(pdf) =
                (match read_frame_tagged(&mut output, HTML_PDF_CAP, TAG_BYTES).await {
                    Err(FrameError::OverCap { .. }) => return Some(Err(RenderFailure::TooLarge)),
                    frame => frame.ok()?,
                })
            else {
                return None;
            };
            if !pdf.starts_with(b"%PDF-") || pages == 0 {
                return None;
            }
            HtmlRead::Laid(HtmlLaid {
                document,
                rendered: Rendered { pdf, pages, spots },
            })
        }
    };
    if tokio::io::AsyncReadExt::read(&mut output, &mut [0])
        .await
        .ok()?
        != 0
        || !child.wait().await.ok()?.success()
    {
        return None;
    }
    Some(Ok(read))
}
