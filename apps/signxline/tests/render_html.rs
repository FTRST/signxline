//! An HTML source read and laid out by the render worker (Plan 2.4 Task 5,
//! spec §4, §9): in this process, through the real child, and through the
//! pool with its limits. The child and the pool parts are Linux only, as
//! the other worker tests are (Plan 1.4b spec §14).

use signxline::render::convert;
use signxline_api::render::{HtmlJob, HtmlRead};
use signxline_fonts::Fonts;
use signxline_templates::{
    Font, HtmlRecipient, HtmlSettings, HtmlTab, MAX_SOURCE, MarkerTab, Page, PageSize, SpotKind,
};

const SOURCE: &str = "<html lang=\"en\"><body><h1>Lease</h1>\
    <p>Rent is due on the first. {{\"tabLabel\": \"start\"}}</p>\
    <p>Item: <input data-ds-type=\"text\" name=\"item\" title=\"The item\" maxlength=\"20\" width=\"200\"></p>\
    <ds-signature data-ds-recipient-id=\"1\"/></body></html>";

fn job(source: &[u8]) -> HtmlJob {
    HtmlJob {
        source: source.to_vec(),
        settings: HtmlSettings {
            title: "Lease".into(),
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
            role_name: Some("Tenant".into()),
            signer: true,
            names: None,
            roles: None,
        }],
        tabs: vec![MarkerTab {
            kind: SpotKind::Date,
            recipient_id: "1".into(),
            tab_label: "start".into(),
            anchor: false,
            label: None,
            required: None,
            width: None,
            group_name: None,
            values: Vec::new(),
        }],
        made_at: time::OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap(),
    }
}

fn local(job: &HtmlJob) -> HtmlRead {
    convert::read_html(job, &Fonts::load(None).unwrap())
}

#[cfg(target_os = "linux")]
/// What a read gave, as JSON without the PDF's bytes: the same answer from
/// the child and in this process compares equal.
fn summary(read: &HtmlRead) -> serde_json::Value {
    match read {
        HtmlRead::Laid(laid) => serde_json::json!({
            "document": laid.document,
            "pages": laid.rendered.pages,
            "spots": laid.rendered.spots,
            "pdf": laid.rendered.pdf.starts_with(b"%PDF-"),
        }),
        HtmlRead::Refused(problems) => serde_json::json!({ "refused": problems }),
    }
}

fn texts(read: HtmlRead) -> String {
    match read {
        HtmlRead::Refused(p) => p
            .first
            .iter()
            .map(|p| format!("{} {} {}", p.place, p.code.as_str(), p.text))
            .collect::<Vec<_>>()
            .join("\n"),
        HtmlRead::Laid(_) => panic!("laid out"),
    }
}

#[test]
fn a_source_is_read_and_laid_out() {
    let HtmlRead::Laid(laid) = local(&job(SOURCE.as_bytes())) else {
        panic!("refused");
    };
    assert_eq!(laid.rendered.pages, 1);
    assert!(laid.rendered.pdf.starts_with(b"%PDF-"));
    let mut placed: Vec<_> = laid.rendered.spots.iter().map(|s| s.id.as_str()).collect();
    placed.sort_unstable();
    let mut tabs: Vec<_> = laid.document.tabs.iter().map(|t| t.spot.as_str()).collect();
    tabs.sort_unstable();
    assert_eq!(placed, tabs, "every tab has its place on a page");
    assert_eq!(tabs.len(), 3);
    let marker = laid.document.tabs.iter().find(|t| t.marker.is_some());
    assert_eq!(marker.map(|t| t.spot.as_str()), Some("start"));
}

#[test]
fn what_the_sender_wrote_wrong_is_refused() {
    let p = texts(local(&job(b"<p>a<script>x</script></p>")));
    assert!(p.contains("script"), "{p}");
    let p = texts(local(&job(b"<p>\xff\xfe</p>")));
    assert_eq!(p, "source invalid The source is not UTF-8.");
    let big = vec![b'a'; MAX_SOURCE + 1];
    let p = texts(local(&job(&big)));
    assert_eq!(p, "source limit The source exceeds 2 MiB.");
    // At the limit the source is read, to its end.
    let end = b"--><p>{{\"tabLabel\": \"start\"}}</p>";
    let mut at = b"<!--".to_vec();
    at.resize(MAX_SOURCE - end.len(), b'a');
    at.extend(end);
    if let HtmlRead::Refused(p) = local(&job(&at)) {
        panic!("{p:?}")
    }
}

/// A tag's fields cross the pipe; those the reader never writes don't.
#[test]
fn a_tab_crosses_the_wire_with_its_fields() {
    let HtmlRead::Laid(laid) = local(&job(SOURCE.as_bytes())) else {
        panic!("refused");
    };
    let tab = laid
        .document
        .tabs
        .iter()
        .find(|t| t.spot == "item")
        .unwrap();
    let json = serde_json::to_string(tab).unwrap();
    let back: HtmlTab = serde_json::from_str(&json).unwrap();
    assert_eq!(back.input.tab_label.as_deref(), Some("item"));
    assert_eq!(back.input.tooltip.as_deref(), Some("The item"));
    assert_eq!(back.input.max_length.as_deref(), Some("20"));
    assert_eq!(back.input.width.as_deref(), Some("200"));
    assert_eq!(back.input.recipient_id.as_deref(), Some("1"));
    assert_eq!(serde_json::to_string(&back).unwrap(), json);
    let unknown = json.replacen('{', "{\"height\":\"9\",", 1);
    assert!(serde_json::from_str::<HtmlTab>(&unknown).is_err());
}

#[cfg(target_os = "linux")]
mod child {
    use std::io::Read;
    use std::process::{Command, Stdio};

    use signxline::render::protocol::{Frame, TAG_BYTES, TAG_JSON, read_frame_sync, write_frame};

    use super::*;

    const EXE: &str = env!("CARGO_BIN_EXE_signxline");

    /// The real child's answer to `job`, read as the parent reads it.
    fn through_child(job: &HtmlJob) -> serde_json::Value {
        let mut child = Command::new(EXE)
            .args([
                "render-worker",
                "--parent",
                &std::process::id().to_string(),
                "--memory-mib",
                "2048",
                "--cpu-secs",
                "120",
            ])
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the worker");
        let mut stdin = child.stdin.take().unwrap();
        let header = serde_json::json!({
            "settings": job.settings,
            "recipients": job.recipients,
            "tabs": job.tabs,
            "seconds": job.made_at.unix_timestamp(),
        });
        write_frame(&mut stdin, TAG_JSON, br#"{"html":1}"#).unwrap();
        write_frame(&mut stdin, TAG_JSON, &serde_json::to_vec(&header).unwrap()).unwrap();
        write_frame(&mut stdin, TAG_BYTES, &job.source).unwrap();
        drop(stdin);
        let mut stdout = child.stdout.take().unwrap();
        let Frame::Json(json) = read_frame_sync(&mut stdout, 32 << 20).unwrap() else {
            panic!("a J frame first");
        };
        let mut reply: serde_json::Value = serde_json::from_slice(&json).unwrap();
        if let Some(laid) = reply.get_mut("laid") {
            let Frame::Bytes(pdf) = read_frame_sync(&mut stdout, 64 << 20).unwrap() else {
                panic!("the PDF");
            };
            laid["pdf"] = pdf.starts_with(b"%PDF-").into();
        }
        assert_eq!(stdout.read(&mut [0]).unwrap(), 0, "nothing after the reply");
        assert!(child.wait().unwrap().success());
        reply
    }

    #[test]
    fn the_child_answers_as_this_process_does() {
        // A picture is decoded and written again inside the child (#116).
        let picture = b"<p>a<img alt=\"dot\" src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==\"></p>";
        for source in [
            SOURCE.as_bytes(),
            b"<p>a<img src=x></p>",
            b"\xff",
            picture.as_slice(),
        ] {
            let job = job(source);
            let mut expected = summary(&local(&job));
            if expected.get("refused").is_none() {
                expected = serde_json::json!({ "laid": expected });
            }
            assert_eq!(through_child(&job), expected);
        }
    }

    #[test]
    fn an_unknown_header_field_ends_the_child() {
        let mut child = Command::new(EXE)
            .args(["render-worker", "--parent", &std::process::id().to_string()])
            .args(["--memory-mib", "2048", "--cpu-secs", "120"])
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let job = job(SOURCE.as_bytes());
        let header = serde_json::json!({
            "settings": job.settings, "recipients": [], "tabs": [], "seconds": 0, "more": 1,
        });
        write_frame(&mut stdin, TAG_JSON, br#"{"html":1}"#).unwrap();
        write_frame(&mut stdin, TAG_JSON, &serde_json::to_vec(&header).unwrap()).unwrap();
        write_frame(&mut stdin, TAG_BYTES, &job.source).unwrap();
        drop(stdin);
        let status = child.wait().unwrap();
        assert_eq!(
            status.code(),
            Some(i32::from(signxline::render::child::EXIT_REQUEST))
        );
    }
}
