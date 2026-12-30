//! A migrated app on SQLite and disk blobs in a temporary directory.

#![allow(dead_code)]

pub mod rest;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use signxline::config::{Config, EmailConfig, HostsConfig, Mode, RenderConfig, SigningConfig};
use signxline::render::pool::{RenderPool, WorkerExe};
use signxline::server::RenderSetup;
use signxline::{App, Boot, ServeRole, bootstrap};
use signxline_api::{ApiConfig, BuildId};
use signxline_core::{MasterKey, Secret};
use signxline_store::BlobConfig;

/// The `signxline` binary: the running executable of a test is the test
/// binary, which is not `signxline`.
pub const EXE: &str = env!("CARGO_BIN_EXE_signxline");

/// The build the tests' apps and render setups use, so that no test hashes
/// a test binary.
pub const TEST_BUILD: &str = "test-build-1";

/// A configuration that `serve` accepts: `dev` mode, both listeners on
/// loopback with a port the system picks, and the dev hosts.
pub fn config(dir: &Path) -> Config {
    let mut c = Config::default();
    c.server.mode = Mode::Dev;
    c.server.listen = ([127, 0, 0, 1], 0).into();
    c.server.metrics_listen = ([127, 0, 0, 1], 0).into();
    let dev_hosts = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
    c.hosts = HostsConfig {
        oauth: dev_hosts.clone(),
        rest: dev_hosts,
    };
    c.store.url = format!("sqlite://{}?mode=rwc", dir.join("db.sqlite").display());
    c.blobs = BlobConfig::Disk {
        path: dir.join("blobs"),
    };
    c.email = Some(EmailConfig {
        dir: dir.join("mail"),
        ..EmailConfig::dev()
    });
    c.signing = Some(SigningConfig::new("http://localhost:8080".parse().unwrap()));
    c.crypto.master_key = Some(Secret(MasterKey::generate().to_base64()));
    // Outside Linux the render worker's memory limit is not enforced, and
    // `serve` refuses to start unless this says so on purpose (Plan 1.4b
    // spec §10.5). On Linux the test configs leave it unset.
    if cfg!(not(target_os = "linux")) {
        c.render.allow_unenforced_memory_limit = true;
    }
    c
}

/// Makes `app`'s render pool start the `signxline` binary, and gives it the
/// build [`TEST_BUILD`]. Call it before the `App` goes into its `Arc`.
pub fn set_render_for_tests(app: &mut App) {
    app.render_exe = Some(PathBuf::from(EXE));
    app.build = Some(BuildId::new(TEST_BUILD));
}

/// A migrated app whose render pool starts the `signxline` binary, with the
/// build [`TEST_BUILD`] ([`set_render_for_tests`]).
pub async fn app(dir: &Path) -> Arc<App> {
    let mut app = bootstrap(config(dir), Boot::Migrate).await.unwrap();
    set_render_for_tests(&mut app);
    Arc::new(app)
}

/// A render setup whose pool starts the `signxline` binary with the slots
/// of every role, under the default `render` and `api` limits, and the
/// build [`TEST_BUILD`]. Call it inside a Tokio runtime.
pub fn render_setup() -> RenderSetup {
    RenderSetup {
        pool: RenderPool::new(
            &RenderConfig::default(),
            WorkerExe::given(EXE),
            ApiConfig::default().document_max_bytes,
            ServeRole::All,
        ),
        build: BuildId::new(TEST_BUILD),
    }
}

include!("pg.rs");

/// A valid one-page PDF (US Letter, no content) whose second line is the
/// comment `%{note}`, so that the render worker prepares it on a send.
/// `note` must not hold a line break.
pub fn pdf_noting(note: &str) -> Vec<u8> {
    assert!(!note.contains(['\r', '\n']), "a note is one line");
    let mut out = format!("%PDF-1.7\n%{note}\n").into_bytes();
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>",
    ];
    let mut offsets = Vec::with_capacity(objects.len());
    for (number, body) in (1..).zip(objects) {
        offsets.push(out.len());
        out.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
    }
    let xref = out.len();
    let size = objects.len() + 1;
    let mut tail = format!("xref\n0 {size}\n0000000000 65535 f \n");
    for offset in offsets {
        tail.push_str(&format!("{offset:010} 00000 n \n"));
    }
    tail.push_str(&format!(
        "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    ));
    out.extend_from_slice(tail.as_bytes());
    out
}
