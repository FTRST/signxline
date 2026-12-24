//! The REST router's state.

use std::fmt;
use std::sync::Arc;

use signxline_connect::ConnectConfig;
use signxline_convert::{Converter, NoConverter};
use signxline_oauth::OAuthState;
use signxline_store::{Blobs, Store};

use crate::config::ApiConfig;
use crate::fields::IgnoredFieldLog;
use crate::prepare::{HeaderCheck, Preparer};

/// What the REST routes need. One state serves the whole process. The
/// OAuth state is the one the OAuth router uses (its keys, clock, hosts and
/// store); the extractors of Plan 1.2 read it as `state.oauth`. `Debug`
/// shows the configuration only, nothing of the store, blobs or keys.
pub struct ApiState {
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
    /// The ignored fields already logged in this process (D-0005).
    pub ignored: IgnoredFieldLog,
}

impl ApiState {
    /// The state with [`HeaderCheck`] as preparer, [`NoConverter`] as
    /// converter and an empty [`IgnoredFieldLog`].
    pub fn new(
        oauth: Arc<OAuthState>,
        store: Arc<dyn Store>,
        blobs: Blobs,
        config: ApiConfig,
        connect: ConnectConfig,
    ) -> ApiState {
        ApiState {
            oauth,
            store,
            blobs,
            config,
            connect,
            preparer: Arc::new(HeaderCheck),
            converter: Arc::new(NoConverter),
            ignored: IgnoredFieldLog::default(),
        }
    }
}

impl fmt::Debug for ApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiState")
            .field("config", &self.config)
            .field("connect", &self.connect)
            .finish_non_exhaustive()
    }
}
