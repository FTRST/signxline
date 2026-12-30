//! Start-up: the master key, the store and its schema checks, the blobs.

#[path = "kms.rs"]
pub(crate) mod kms;

use std::borrow::Cow;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use signxline_api::BuildId;
use signxline_core::{KeyRing, MasterKey};
use signxline_fonts::Fonts;
use signxline_store::{BlobError, Blobs, SchemaState, Store, StoreError, store_from_url};

use crate::config::{Config, ConfigError, StoreConfig, load_fonts};
use crate::seal::{self, Seal};

/// Everything a running signxline needs.
pub struct App {
    pub config: Config,
    pub store: Arc<dyn Store>,
    pub blobs: Blobs,
    pub keys: KeyRing,
    /// The executable the render pool starts its children from, used as
    /// given with no identity check (`WorkerExe::given`). `None` (what
    /// [`bootstrap`] sets) starts the running executable
    /// (`WorkerExe::running`, Plan 1.4b spec §10.1). Tests set it to the
    /// `signxline` binary, before the `App` goes into its `Arc`, as a test
    /// binary is not `signxline`.
    pub render_exe: Option<PathBuf>,
    /// The build ID, used as given. `None` (what [`bootstrap`] sets) makes
    /// `serve` compute it from the running executable
    /// ([`build_id`](crate::build_id::build_id), Plan 1.4b spec §9.2).
    /// Tests set it, as hashing a test binary would only cost time.
    pub build: Option<BuildId>,
    /// For tests only: when `build` is `None`, the build ID is the hash of
    /// this file instead of the running executable's.
    #[doc(hidden)]
    pub build_from: Option<PathBuf>,
    fonts: OnceLock<Fonts>,
    seal: OnceLock<Seal>,
}

impl App {
    /// This app on another store, for tests. Fonts and seal are loaded anew.
    #[doc(hidden)]
    pub fn on_store(&self, store: Arc<dyn Store>) -> App {
        App {
            config: self.config.clone(),
            store,
            blobs: self.blobs.clone(),
            keys: self.keys.clone(),
            render_exe: self.render_exe.clone(),
            build: self.build.clone(),
            build_from: self.build_from.clone(),
            fonts: OnceLock::new(),
            seal: OnceLock::new(),
        }
    }

    /// The fonts that values are drawn with. The first call loads them, which
    /// `serve` does before it starts anything, in every role: the API lays out
    /// what a signer enters, and the worker draws it. The other commands need
    /// none.
    pub fn fonts(&self) -> Result<&Fonts, ConfigError> {
        if let Some(fonts) = self.fonts.get() {
            return Ok(fonts);
        }
        let fonts = load_fonts(&self.config.completion)?;
        Ok(self.fonts.get_or_init(|| fonts))
    }

    /// What finished files are sealed with. The first call reads the files of
    /// the `seal` section, which `serve` does before it starts anything.
    pub fn seal(&self) -> Result<&Seal, ConfigError> {
        if let Some(seal) = self.seal.get() {
            return Ok(seal);
        }
        let seal = seal::load(self)?;
        Ok(self.seal.get_or_init(|| seal))
    }
}

/// What start-up does to the database schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boot {
    /// Applies pending migrations (`signxline migrate`).
    Migrate,
    /// Refuses a database that isn't at this binary's schema (every other
    /// command that opens the store).
    Use,
}

#[derive(Debug)]
pub enum BootError {
    MissingMasterKey,
    BadMasterKey(String),
    BadPasswordFile(String),
    Pending { db: i64, binary: i64 },
    NotInitialised,
    MasterKeyMismatch { expected: String, found: String },
    Store(StoreError),
    Blobs(BlobError),
}

impl fmt::Display for BootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BootError::MissingMasterKey => f.write_str(
                "crypto.master_key or crypto.master_key_file is required; \
                 generate one with \"signxline keys generate-master\"",
            ),
            BootError::BadMasterKey(why) => write!(f, "the master key is unusable: {why}"),
            BootError::BadPasswordFile(why) => {
                write!(f, "store.password_file is unusable: {why}")
            }
            BootError::Pending { db, binary } => write!(
                f,
                "the database schema is at version {db} and this binary needs {binary}; \
                 run \"signxline migrate\" first"
            ),
            BootError::NotInitialised => {
                f.write_str("the database has no instance record; run \"signxline migrate\" first")
            }
            BootError::MasterKeyMismatch { expected, found } => write!(
                f,
                "master key does not match this database \
                 (database expects key id {expected}, configured key id is {found})"
            ),
            BootError::Store(StoreError::SchemaTooNew { db, binary }) => write!(
                f,
                "the database schema is at version {db}, newer than this binary's {binary}; \
                 use a newer signxline"
            ),
            BootError::Store(StoreError::MigrationMismatch { version, reason }) => write!(
                f,
                "migration {version} {reason} since it was applied; \
                 fix migrations with a new one, never by editing an applied one"
            ),
            BootError::Store(e) => write!(f, "{e}"),
            BootError::Blobs(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for BootError {}

impl From<StoreError> for BootError {
    fn from(e: StoreError) -> Self {
        BootError::Store(e)
    }
}

pub(crate) fn master_key(config: &Config) -> Result<MasterKey, BootError> {
    let text = match (&config.crypto.master_key, &config.crypto.master_key_file) {
        (Some(key), _) => key.expose().to_owned(),
        (None, Some(path)) => std::fs::read_to_string(path)
            .map_err(|e| BootError::BadMasterKey(format!("cannot read {}: {e}", path.display())))?,
        (None, None) => return Err(BootError::MissingMasterKey),
    };
    MasterKey::from_base64(&text)
        .map_err(|_| BootError::BadMasterKey("it is not 32 bytes in base64".into()))
}

/// `store.url`, with the password from `store.password_file` if that is set.
/// Errors never repeat the URL or the password.
fn store_url(store: &StoreConfig) -> Result<Cow<'_, str>, BootError> {
    let Some(path) = &store.password_file else {
        return Ok(Cow::Borrowed(&store.url));
    };
    let bad = |why: &str| BootError::BadPasswordFile(why.to_owned());
    let mut url =
        url::Url::parse(&store.url).map_err(|_| bad("store.url is not a postgres:// address"))?;
    if !matches!(url.scheme(), "postgres" | "postgresql") {
        return Err(bad("store.url is not a postgres:// address"));
    }
    if url.password().is_some() || url.query_pairs().any(|(name, _)| name == "password") {
        return Err(bad("store.url has a password already; give only one"));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| bad(&format!("cannot read {}: {e}", path.display())))?;
    let password = text.trim_end_matches(['\n', '\r']);
    if password.is_empty() {
        return Err(bad(&format!("{} is empty", path.display())));
    }
    // `set_password` encodes everything but `%`, which it takes as encoded.
    url.set_password(Some(&password.replace('%', "%25")))
        .map_err(|()| bad("store.url has no host"))?;
    Ok(Cow::Owned(url.into()))
}

/// Opens everything, refusing to go on when the database and this binary or
/// its master key don't match.
pub async fn bootstrap(config: Config, boot: Boot) -> Result<App, BootError> {
    let master = if config.crypto.wrapped_master_key_file.is_some() {
        kms::load(&config.crypto)
            .await
            .map_err(BootError::BadMasterKey)?
    } else {
        master_key(&config)?
    };
    let found = master.id();
    let store = store_from_url(&store_url(&config.store)?).await?;
    let mismatch = |expected: String| BootError::MasterKeyMismatch {
        expected,
        found: found.clone(),
    };
    match boot {
        Boot::Migrate => {
            // Every refusal comes before the first change: a newer or
            // altered schema (check_schema), then another instance's key.
            let state = store.check_schema(store.migrations()).await?;
            if !matches!(state, SchemaState::Empty { .. })
                && let Some(info) = store.instance().await?
                && info.master_key_id != found
            {
                return Err(mismatch(info.master_key_id));
            }
            store.migrate().await?;
        }
        Boot::Use => match store.check_schema(store.migrations()).await? {
            SchemaState::Current { .. } => {}
            SchemaState::Ahead { db, binary } => tracing::warn!(
                "the database schema is at version {db}, newer than this binary's {binary}, \
                 which still works with it; upgrade this server too"
            ),
            SchemaState::Pending { db, binary } => return Err(BootError::Pending { db, binary }),
            SchemaState::Empty { binary } => return Err(BootError::Pending { db: 0, binary }),
        },
    }
    match store.instance().await? {
        Some(info) if info.master_key_id != found => return Err(mismatch(info.master_key_id)),
        Some(_) => {}
        None if boot == Boot::Migrate => match store.init_instance(&found).await {
            Ok(()) => {}
            // Another `migrate` recorded it first: fine if it is this key.
            Err(StoreError::Conflict(_)) => match store.instance().await? {
                Some(info) if info.master_key_id != found => {
                    return Err(mismatch(info.master_key_id));
                }
                _ => {}
            },
            Err(e) => return Err(e.into()),
        },
        None => return Err(BootError::NotInitialised),
    }
    let keys = KeyRing::new(master);
    let blobs = Blobs::new(&config.blobs, keys.clone()).map_err(BootError::Blobs)?;
    Ok(App {
        config,
        store,
        blobs,
        keys,
        render_exe: None,
        build: None,
        build_from: None,
        fonts: OnceLock::new(),
        seal: OnceLock::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::store_url;
    use crate::config::StoreConfig;

    #[test]
    fn password_from_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("password");
        let with = |url: &str, text: &str| {
            std::fs::write(&file, text).unwrap();
            let store = StoreConfig {
                url: url.to_owned(),
                password_file: Some(file.clone()),
            };
            store_url(&store)
                .map(|url| url.into_owned())
                .map_err(|e| e.to_string())
        };
        // As base64 has them, and what would end the password in a URL.
        assert_eq!(
            with(
                "postgres://app@db:5432/signxline?sslmode=disable",
                "a+/=@:#?%\n"
            )
            .unwrap(),
            "postgres://app:a+%2F%3D%40%3A%23%3F%25@db:5432/signxline?sslmode=disable"
        );
        for (url, text, expected) in [
            ("postgres://app@db/x", "\n", "is empty"),
            ("postgres://app:url-pw@db/x", "file-pw", "only one"),
            ("postgres://app@db/x?password=url-pw", "file-pw", "only one"),
            ("sqlite:///data/x.db", "file-pw", "not a postgres://"),
            ("url-pw", "file-pw", "not a postgres://"),
        ] {
            let err = with(url, text).unwrap_err();
            assert!(
                err.starts_with("store.password_file is unusable: "),
                "{err}"
            );
            assert!(err.contains(expected), "{err}");
            assert!(!err.contains("url-pw") && !err.contains("file-pw"), "{err}");
        }
        let missing = StoreConfig {
            url: "postgres://app@db/x".to_owned(),
            password_file: Some(dir.path().join("missing")),
        };
        let err = store_url(&missing).unwrap_err().to_string();
        assert!(
            err.contains("cannot read") && err.contains("missing"),
            "{err}"
        );
    }
}
