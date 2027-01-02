//! The REST router's state.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use signxline_connect::ConnectConfig;
use signxline_convert::{Converter, NoConverter};
use signxline_oauth::OAuthState;
use signxline_store::{Blobs, Store};
use url::Url;

use crate::config::ApiConfig;
use crate::fields::IgnoredFieldLog;
use crate::prepare::{Preparer, WorkerPreparer};
use crate::render::Renderer;

/// What identifies the server binary in a document's preparation mark
/// (Plan 1.4b spec §9.2): the SHA-256 of the running executable, in
/// lower-case hex, as `apps/signxline` computes it at start. Tests use a
/// fixed text. It holds nothing of a document, so `Debug` shows it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BuildId(String);

impl BuildId {
    pub fn new(id: impl Into<String>) -> BuildId {
        BuildId(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BuildId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The default of [`ApiState::session_idle`] (Plan 1.5 spec §5.3).
pub const SESSION_IDLE: Duration = Duration::from_secs(20 * 60);

/// What the REST routes need. One state serves the whole process. The
/// OAuth state is the one the OAuth router uses (its keys, clock, hosts and
/// store); the extractors of Plan 1.2 read it as `state.oauth`. `Debug`
/// shows the configuration and the build ID only, nothing of the store,
/// blobs, keys or renderer.
pub struct ApiState {
    pub abuse_url: Option<url::Url>,
    pub quotas: signxline_core::quotas::Quotas,
    pub(crate) calls: Arc<crate::limits::Calls>,
    /// Whether mails leave the server.
    pub mail: bool,
    /// Whether the configured text provider can also call.
    pub sms: Option<bool>,
    /// Whether it can also send by WhatsApp.
    pub whatsapp: bool,
    pub texter: Option<Arc<dyn signxline_sms::Texter>>,
    pub oauth: Arc<OAuthState>,
    pub store: Arc<dyn Store>,
    pub blobs: Blobs,
    pub config: ApiConfig,
    pub connect: ConnectConfig,
    /// Preparation of documents on send (spec §8.4).
    pub preparer: Arc<dyn Preparer>,
    /// Conversion of documents that are not PDFs. What it doesn't accept is
    /// refused at intake.
    pub converter: Arc<dyn Converter>,
    /// How long a signing session lasts without a request. A write checks it
    /// again.
    pub session_idle: Duration,
    /// `signing.url`, where recipient views open. Without it none can be made;
    /// `serve` refuses to start then.
    pub signing_url: Option<Url>,
    /// The origins that may frame an envelope's page of the console.
    pub console_frames: Vec<String>,
    /// `server.mode` is `dev`: a view's addresses may be `http` on loopback.
    pub dev: bool,
    /// The ignored fields already logged in this process (D-0005).
    pub ignored: IgnoredFieldLog,
    /// The fonts that every value is laid out and drawn with, the operator's included.
    pub fonts: signxline_fonts::Fonts,
    /// The render worker (Plan 1.4b spec §10, §11.1).
    pub renderer: Arc<dyn Renderer>,
    /// This binary's build (Plan 1.4b spec §9.2).
    pub build: BuildId,
}

impl ApiState {
    /// The state with the render worker's [`WorkerPreparer`] as preparer
    /// (Plan 1.4b Task 9c), [`NoConverter`] as converter and an empty
    /// [`IgnoredFieldLog`].
    pub fn new(
        oauth: Arc<OAuthState>,
        store: Arc<dyn Store>,
        blobs: Blobs,
        config: ApiConfig,
        connect: ConnectConfig,
        renderer: Arc<dyn Renderer>,
        build: BuildId,
    ) -> ApiState {
        ApiState {
            abuse_url: None,
            quotas: Default::default(),
            calls: Default::default(),
            mail: false,
            sms: None,
            whatsapp: false,
            texter: None,
            oauth,
            store,
            blobs,
            config,
            connect,
            preparer: Arc::new(WorkerPreparer::new(renderer.clone(), build.clone())),
            converter: Arc::new(NoConverter),
            session_idle: SESSION_IDLE,
            signing_url: None,
            console_frames: Vec::new(),
            dev: false,
            ignored: IgnoredFieldLog::default(),
            fonts: signxline_fonts::Fonts::load(None).expect("bundled fonts"),
            renderer,
            build,
        }
    }
}

impl fmt::Debug for ApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiState")
            .field("config", &self.config)
            .field("connect", &self.connect)
            .field("build", &self.build)
            .finish_non_exhaustive()
    }
}
