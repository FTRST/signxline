//! Saving a flattened copy of the document, with a seal if the person wants one
//! (Plan 4.2 spec §3 step 6, §4.1 steps 2 to 4 and §6.3).
//!
//! The copy is built, sealed and checked before the person is asked where to put
//! it, so whatever can't be drawn is known by then. It never replaces the
//! original, and a file is either written as a whole or not at all. No error here
//! names a file or shows anything of the document.

use std::fmt;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::mem;
use std::path::{Path, PathBuf};

use same_file::Handle;
use serde::Serialize;
use signxline_pdf::Space;
use signxline_seal::{SealError, SealIdentity};
use tauri::async_runtime::spawn_blocking;
use time::OffsetDateTime;

use crate::document::{Copying, Documents, FieldValue, PlacedKind, Values, Which, open_regular};
use crate::items::{Field, Item, ItemKind, Kind};
use crate::seal_key::KeyError;
use crate::worker_protocol::{Answer, Build, MAX_SPACE, Reason, Reply, Request, WorkerFailure};
use crate::workers::{Deadline, Workers};

/// The room for a seal beside its certificates, in bytes, as the server's.
const BESIDE_CERTIFICATES: usize = 16 * 1024;

/// Gives the key for the seal. It can take long, and wait for the disk.
pub(crate) type Unlock = Box<dyn FnOnce() -> Result<SealIdentity, KeyError> + Send>;

/// What became of a request to save a copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SaveOutcome {
    Saved,
    /// The person chose no place.
    Cancelled,
}

/// One variant for each message that the person can get. The display form is the
/// name only, for `SealKey` with the name of its own error, so it can be logged.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum SaveError {
    #[error("NoDocument")]
    NoDocument,
    /// An update is replacing the app, which then starts again.
    #[error("Updating")]
    Updating,
    /// A copy is being written already.
    #[error("Saving")]
    Saving,
    /// The page has work that the app refused, or that came during an update, so a
    /// copy would lack it.
    #[error("Refused")]
    Refused,
    /// The signature or the initials are used, but there are none: never made, or
    /// the last ones were refused or came during an update.
    #[error("NoImage")]
    NoImage { which: Which },
    /// This can't be drawn.
    #[error("Unusable")]
    Unusable(Place),
    #[error("TooLarge")]
    TooLarge,
    #[error("TooComplex")]
    TooComplex,
    /// The worker didn't answer.
    #[error("Crashed")]
    Crashed,
    /// The person chose the original, or a file that is being opened.
    #[error("IsOriginal")]
    IsOriginal,
    /// The person chose a file in which the app keeps the seal key.
    #[error("IsKeyFile")]
    IsKeyFile,
    /// The system doesn't let the app write there.
    #[error("Unwritable")]
    Unwritable,
    /// The seal key can't be used.
    #[error("SealKey: {error}")]
    SealKey { error: KeyError },
    /// The copy couldn't be sealed, or it isn't what was built with nothing but a
    /// seal added.
    #[error("BadSeal")]
    BadSeal,
}

impl From<KeyError> for SaveError {
    fn from(error: KeyError) -> Self {
        Self::SealKey { error }
    }
}

/// Where the value of an item comes from.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Place {
    /// The group of the field.
    Field(String),
    /// The index in `Values::placed`.
    Placed(usize),
}

/// The name of the variant only: a group has the name of its field in it.
impl fmt::Debug for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Field(_) => "Field",
            Self::Placed(_) => "Placed",
        })
    }
}

// --------------------------------------------------------------- the items

/// The most bytes that the items of a copy may have in texts and in names of fields.
/// A page full of small letters has some thousands. As JSON, such a text can be six
/// times as long, which still fits into a frame.
const MAX_TEXT: usize = 16 << 20;

/// The most bytes that the images of a copy may have, each counted as often as it is
/// drawn, because the worker copies it for each place.
const MAX_IMAGES: usize = 256 << 20;

/// Adds up what `items` would copy, before anything is copied: a value is drawn at
/// each place of its field, and a file can have any number of them.
pub(crate) fn check_texts(fields: &[Field], values: &Values) -> Result<(), SaveError> {
    let filled = fields.iter().filter_map(|field| {
        let value = values.fields.get(&field.group)?;
        let text = text_at(&field.kind, value).map_or(0, |(text, _)| text.len());
        Some([field.group.len(), text])
    });
    let placed = values.placed.iter().map(|placed| match &placed.kind {
        PlacedKind::Text { value, .. } => value.len(),
        _ => 0,
    });
    fits(filled.flatten().chain(placed), MAX_TEXT)
}

/// The same for the images: the length of each, and at how many places it is drawn.
pub(crate) fn check_images(
    images: impl IntoIterator<Item = (usize, usize)>,
) -> Result<(), SaveError> {
    let sizes = images.into_iter();
    // What overflows is over the limit too.
    fits(
        sizes.map(|(len, places)| len.saturating_mul(places)),
        MAX_IMAGES,
    )
}

fn fits(mut sizes: impl Iterator<Item = usize>, limit: usize) -> Result<(), SaveError> {
    let sum = sizes.try_fold(0_usize, usize::checked_add);
    sum.filter(|sum| *sum <= limit)
        .map(|_| ())
        .ok_or(SaveError::TooLarge)
}

/// What is drawn for these values, and for each item where it comes from.
pub(crate) fn items(fields: &[Field], values: &Values) -> (Vec<Item>, Vec<Place>) {
    let filled = fields.iter().filter_map(|field| {
        let value = values.fields.get(&field.group)?;
        let item = Item {
            page: field.page,
            rect: field.bounds,
            kind: filled_in(&field.kind, value)?,
        };
        Some((item, Place::Field(field.group.clone())))
    });
    let placed = values.placed.iter().enumerate();
    let placed = placed.filter_map(|(index, placed)| {
        let kind = match &placed.kind {
            PlacedKind::Text { value, multiline } => written(value, *multiline)?,
            PlacedKind::Check => ItemKind::Check { on: true },
            PlacedKind::Signature => ItemKind::Signature,
            PlacedKind::Initials => ItemKind::Initials,
        };
        let item = Item {
            page: placed.page,
            rect: placed.rect,
            kind,
        };
        Some((item, Place::Placed(index)))
    });
    filled.chain(placed).unzip()
}

/// The text at one place of a field with this value, if it is one, and whether it can
/// have several lines.
fn text_at<'a>(kind: &'a Kind, value: &'a FieldValue) -> Option<(&'a str, bool)> {
    match (kind, value) {
        (Kind::Text { multiline, .. }, FieldValue::Text(value)) => Some((value, *multiline)),
        // As `Field::shown` does for the value in the file.
        (Kind::Choice { options, .. }, FieldValue::Choice(Some(export))) => {
            let chosen = options.iter().find(|option| option.export == *export);
            Some((chosen.map_or(export, |option| &option.display), false))
        }
        _ => None,
    }
}

/// What is drawn at one place of a field with this value.
fn filled_in(kind: &Kind, value: &FieldValue) -> Option<ItemKind> {
    if let Some((text, multiline)) = text_at(kind, value) {
        return written(text, multiline);
    }
    match (kind, value) {
        // Also when it is off: the empty box must stay visible.
        (Kind::CheckBox { on_state, .. }, FieldValue::Button(state)) => Some(ItemKind::Check {
            on: state.as_ref() == Some(on_state),
        }),
        (Kind::Radio { on_state, .. }, FieldValue::Button(state)) => Some(ItemKind::Radio {
            on: state.as_ref() == Some(on_state),
        }),
        (Kind::Signature, FieldValue::Signature(true)) => Some(ItemKind::Signature),
        _ => None,
    }
}

/// Nothing is drawn for an empty text.
fn written(value: &str, multiline: bool) -> Option<ItemKind> {
    (!value.is_empty()).then(|| ItemKind::Text {
        value: value.to_owned(),
        multiline,
    })
}

// ---------------------------------------------------------------- the copy

/// Builds a copy, asks the person where to put it with `pick`, which gets the
/// name to begin with, and writes it there. `document` is the ID that the page
/// has. With `unlock`, the copy is sealed with the key that it gives.
///
/// `is_key_file` tells whether a target is a file of the seal key, of which there may be
/// no other copy. It gets the file at the target, if there is one, and is asked right
/// before that is written.
pub(crate) async fn save_copy_unless(
    documents: &Documents,
    workers: &Workers,
    document: u32,
    unlock: Option<Unlock>,
    pick: impl FnOnce(String) -> Option<PathBuf> + Send + 'static,
    is_key_file: impl FnOnce(&Path, Option<&Handle>) -> bool + Send + 'static,
) -> Result<SaveOutcome, SaveError> {
    let mut copying = documents.begin_copy(document)?;
    let bytes = if let Some(unlock) = unlock {
        unlock_and_seal(workers, &copying, unlock).await?
    } else {
        unsealed(workers, &mut copying).await?
    };

    let name = default_name(&copying.name);
    // On a thread of its own, because it waits for the person.
    let picked = spawn_blocking(move || pick(name)).await;
    // The path is used as the person chose it. Adding a missing `.pdf` now could
    // name another file, about which the dialog didn't ask.
    let Some(target) = picked.map_err(|_| SaveError::Unwritable)? else {
        return Ok(SaveOutcome::Cancelled);
    };

    let documents_copy = documents.clone();
    spawn_blocking(move || write_checked(&documents_copy, &target, &bytes, is_key_file, || false))
        .await
        .map_err(|_| SaveError::Unwritable)??;
    copying.mark_saved();
    Ok(SaveOutcome::Saved)
}

pub(crate) async fn unsealed(
    workers: &Workers,
    copying: &mut Copying<'_>,
) -> Result<Vec<u8>, SaveError> {
    // There is one build only, so nothing has to be copied for it.
    let items = mem::take(&mut copying.items);
    let images = mem::take(&mut copying.images);
    Ok(build(workers, copying, items, images, 0).await?.0)
}
/// Builds a copy with these items and images, which are those of `copying`. `size` is
/// that of the space for a seal in bytes, and 0 is no seal.
async fn build(
    workers: &Workers,
    copying: &Copying<'_>,
    items: Vec<Item>,
    images: Vec<Vec<u8>>,
    size: usize,
) -> Result<(Vec<u8>, Option<Space>), SaveError> {
    let mut frames = vec![copying.prepared.to_vec()];
    frames.extend(images);
    let request = Request::Build(Build {
        items,
        space: size,
        seconds: OffsetDateTime::now_utc().unix_timestamp(),
        id: new_id(),
    });
    let built = workers.call(request, frames, Deadline::Build).await;
    let Answer { reply, mut bytes } = built.map_err(|failure| failed(failure, &copying.places))?;
    let Reply::Built { space } = reply else {
        return Err(SaveError::Crashed);
    };
    let bytes = bytes.pop().ok_or(SaveError::Crashed)?;
    Ok((bytes, space))
}

/// `places` has one place for each item of the build.
fn failed(failure: WorkerFailure, places: &[Place]) -> SaveError {
    match failure {
        WorkerFailure::Refused(Reason::Unusable { item }) => {
            let place = places.get(item).cloned();
            place.map_or(SaveError::Crashed, SaveError::Unusable)
        }
        WorkerFailure::Refused(Reason::TooLarge) => SaveError::TooLarge,
        WorkerFailure::Refused(Reason::TooComplex) => SaveError::TooComplex,
        // The file was prepared, so no other reason fits.
        _ => SaveError::Crashed,
    }
}

/// The name that the dialog begins with.
fn default_name(name: &str) -> String {
    let end = name.len().checked_sub(".pdf".len());
    let stem = match end.and_then(|end| name.split_at_checked(end)) {
        Some((stem, end)) if end.eq_ignore_ascii_case(".pdf") => stem,
        _ => name,
    };
    if stem.is_empty() {
        return "signed.pdf".to_owned();
    }
    format!("{stem}-signed.pdf")
}

/// An ID for the metadata of a copy. The server's are UUIDs, so nobody can take
/// one for the other.
fn new_id() -> String {
    format!("offline-{:032x}", rand::random::<u128>())
}

// ----------------------------------------------------------------- the seal

/// Gets the key, then builds a copy and seals it. So nothing is built with a wrong
/// passphrase.
async fn unlock_and_seal(
    workers: &Workers,
    copying: &Copying<'_>,
    unlock: Unlock,
) -> Result<Vec<u8>, SaveError> {
    // On a thread of its own, because it takes long. There is no answer if it panics.
    let unlocked = spawn_blocking(unlock).await;
    let identity = unlocked.unwrap_or(Err(KeyError::Io))?;
    let certificates: usize = identity.chain().iter().map(Vec::len).sum();
    let size = BESIDE_CERTIFICATES + certificates;
    seal_copy(workers, copying, identity, size).await
}

/// Builds a copy with `size` bytes for a seal, or with more if they are too few, and
/// gives it back sealed and checked. The key is dropped as soon as the seal is made,
/// so before the check, and before the person is asked for anything.
async fn seal_copy(
    workers: &Workers,
    copying: &Copying<'_>,
    identity: SealIdentity,
    mut size: usize,
) -> Result<Vec<u8>, SaveError> {
    if size > MAX_SPACE {
        return Err(KeyError::Unusable.into());
    }
    let sealer = identity.sealer_without_timestamp();
    let sealer = sealer.map_err(|error| seal_failed(&error))?;
    // The sealer has its own copy of the key, and a build can take long.
    drop(identity);
    loop {
        // Copies, because there can be another build.
        let (items, images) = (copying.items.clone(), copying.images.clone());
        let (built, space) = build(workers, copying, items, images, size).await?;
        let space = space.ok_or(SaveError::Crashed)?;
        let place = signxline_seal::Space {
            contents: space.contents.clone(),
            byte_range: space.byte_range.clone(),
        };
        let mut sealed = built.clone();
        let result = sealer.seal(&mut sealed, &place).await;
        match result {
            Ok(()) => {
                // The check waits for a worker, and needs no key.
                drop(sealer);
                check_seal(workers, &built, &sealed, space).await?;
                return Ok(sealed);
            }
            Err(SealError::TooSmall { needed }) => {
                size = next_space(size, needed).ok_or(KeyError::Unusable)?;
            }
            Err(error) => return Err(seal_failed(&error)),
        }
    }
}

/// The size of the next space, after one that was too small for a seal of `needed`
/// bytes. `None` if no space is large enough.
fn next_space(space: usize, needed: usize) -> Option<usize> {
    if space >= MAX_SPACE || needed > MAX_SPACE {
        return None;
    }
    Some((2 * space).max(needed).min(MAX_SPACE))
}

fn seal_failed(error: &SealError) -> SaveError {
    match error {
        SealError::Key => KeyError::Unusable.into(),
        _ => SaveError::BadSeal,
    }
}

/// Checks that the sealed copy is the one that was built, with nothing but a seal in
/// its space. Then a new worker must find that space in it again. As the bytes are
/// the same, the worker finds nothing more, unless the first check has a mistake.
async fn check_seal(
    workers: &Workers,
    built: &[u8],
    sealed: &[u8],
    space: Space,
) -> Result<(), SaveError> {
    if !sealed_matches(built, sealed, &space) {
        return Err(SaveError::BadSeal);
    }
    // The worker only finds a space that is empty.
    let mut empty = sealed.to_vec();
    let digits = empty.get_mut(space.contents.start + 1..space.contents.end - 1);
    digits.ok_or(SaveError::BadSeal)?.fill(b'0');
    let request = Request::Verify { space };
    let answer = workers.call(request, vec![empty], Deadline::Verify).await;
    match answer.map(|answer| answer.reply) {
        Ok(Reply::Verified { same: true }) => Ok(()),
        Err(WorkerFailure::Crashed) => Err(SaveError::Crashed),
        _ => Err(SaveError::BadSeal),
    }
}

/// Whether the two are the same except for the digits in the space, and those are of
/// a seal.
fn sealed_matches(built: &[u8], sealed: &[u8], space: &Space) -> bool {
    let (start, end) = (space.contents.start, space.contents.end);
    let digits = sealed
        .get(start..end)
        .and_then(|found| found.strip_prefix(b"<"))
        .and_then(|found| found.strip_suffix(b">"));
    let Some(digits) = digits else {
        return false;
    };
    // With zeros only, nothing was sealed.
    let is_seal = digits.iter().all(u8::is_ascii_hexdigit) && digits.iter().any(|b| *b != b'0');
    // The range is in both, because they have the same length.
    is_seal
        && built.len() == sealed.len()
        && built[..start] == sealed[..start]
        && built[end..] == sealed[end..]
}

// --------------------------------------------------------------- the target

/// Who may read a file that the app writes. It has no effect on Windows, where a
/// file gets the rights that its folder hands on.
#[derive(Clone, Copy)]
pub(crate) enum Mode {
    /// Whoever may read any new file, or could read the file that is replaced.
    Normal,
    /// This user alone, whatever was there before. On macOS, an access list that the
    /// folder hands on can still let others in, and a file system without modes, as
    /// on many USB sticks, protects nothing.
    Private,
}

/// The file that is at the target, if there is one.
pub(crate) fn look_at(target: &Path) -> Result<Option<Handle>, SaveError> {
    if fs::metadata(target).is_err_and(|error| error.kind() == ErrorKind::NotFound) {
        return Ok(None);
    }
    let file = open_regular(target).map_err(|_| SaveError::Unwritable)?;
    let handle = Handle::from_file(file).map_err(|_| SaveError::Unwritable)?;
    Ok(Some(handle))
}

/// Writes a file beside the target and gives it the target's name once it is
/// complete. So a failure leaves whatever was there, and nothing else. On Linux
/// and macOS with `Mode::Normal`, a file that is replaced hands on its permission
/// bits as `Rights` says, but not its owner, its group or an access list.
///
/// The app doesn't read access lists. With one on Linux, the bits of the group
/// are the most that the list gives its named users and groups and the file's own
/// group. So with `Mode::Normal` that group can get more than before, and so can
/// those that a default list of the folder names.
pub(crate) fn write_atomically(target: &Path, bytes: &[u8], mode: Mode) -> io::Result<()> {
    stage(target, bytes, mode)?.persist(target)?;
    Ok(())
}
pub(crate) fn write_checked(
    documents: &Documents,
    target: &Path,
    bytes: &[u8],
    key: impl FnOnce(&Path, Option<&Handle>) -> bool,
    cancel: impl Fn() -> bool,
) -> Result<bool, SaveError> {
    let file = stage(target, bytes, Mode::Normal).map_err(|_| SaveError::Unwritable)?;
    documents.with_open_files(|original| {
        let found = look_at(target)?;
        if found.as_ref().is_some_and(original) {
            return Err(SaveError::IsOriginal);
        }
        if key(target, found.as_ref()) {
            return Err(SaveError::IsKeyFile);
        }
        drop(found);
        if cancel() {
            return Ok(false);
        }
        file.persist(target).map_err(|_| SaveError::Unwritable)?;
        Ok(true)
    })
}
fn stage(target: &Path, bytes: &[u8], mode: Mode) -> io::Result<tempfile::NamedTempFile> {
    #[cfg(not(unix))]
    let _ = mode;
    let folder = target.parent().ok_or(ErrorKind::InvalidInput)?;
    let folder = if folder.as_os_str().is_empty() {
        Path::new(".")
    } else {
        folder
    };
    let mut builder = tempfile::Builder::new();
    builder.prefix(".signxline-");
    #[cfg(unix)]
    let replaced = match mode {
        Mode::Normal => Rights::at(target)?,
        Mode::Private => Some(Rights::PRIVATE),
    };
    // Without a mode, only this user could read the copy. The system takes the
    // umask off, as for any new file. One that replaces another file begins as
    // this user's alone.
    #[cfg(unix)]
    builder.permissions(with_mode(if replaced.is_none() { 0o666 } else { 0o600 }));
    // Until it has its name, it is removed when it is dropped.
    let mut file = builder.tempfile_in(folder)?;
    file.write_all(bytes)?;
    // Only if it has to be: a file system without modes can refuse to set one, and
    // there both files mostly have the same.
    #[cfg(unix)]
    if let Some(replaced) = replaced {
        let new = Rights::of(&file.as_file().metadata()?);
        let mode = replaced.handed_on(new.group);
        if new.mode != mode {
            file.as_file().set_permissions(with_mode(mode))?;
        }
    }
    file.as_file().sync_all()?;
    Ok(file)
}

/// The permission bits of a file, and the group that they are for.
#[cfg(unix)]
#[derive(Clone, Copy)]
struct Rights {
    mode: u32,
    group: u32,
}

#[cfg(unix)]
impl Rights {
    /// Those of a file that only this user may read. They give a group nothing, so
    /// it doesn't matter which one it is.
    const PRIVATE: Self = Self {
        mode: 0o600,
        group: 0,
    };

    fn of(found: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;

        Self {
            mode: found.mode() & 0o777,
            group: found.gid(),
        }
    }

    /// `None` if there is no file.
    fn at(path: &Path) -> io::Result<Option<Self>> {
        match fs::metadata(path) {
            Ok(found) => Ok(Some(Self::of(&found))),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The permission bits for the file that replaces this one. If it has another
    /// group, that group and the others get only what both had, so that nobody in
    /// either group gets more than before.
    fn handed_on(self, group: u32) -> u32 {
        if group == self.group {
            self.mode
        } else {
            let both = self.mode & (self.mode >> 3) & 0o007;
            self.mode & 0o700 | both << 3 | both
        }
    }
}

#[cfg(unix)]
fn with_mode(mode: u32) -> fs::Permissions {
    std::os::unix::fs::PermissionsExt::from_mode(mode)
}

#[cfg(test)]
mod tests {
    use std::future::{Future, poll_fn};
    use std::ops::Range;
    use std::pin::pin;
    use std::sync::{Arc, LazyLock};
    use std::task::Poll;

    use cms::cert::CertificateChoices;
    use cms::content_info::ContentInfo;
    use cms::signed_data::{SignedData, SignerIdentifier};
    use der::asn1::OctetString;
    use der::{Decode, Encode};
    use lopdf::{Object, dictionary};
    use p256::ecdsa::signature::Verifier;
    use p256::ecdsa::{Signature, VerifyingKey};
    use rcgen::{CertificateParams, CustomExtension, KeyPair, PKCS_ECDSA_P256_SHA256};
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use signxline_pdf::{Document, PageImage, RenderSize};
    use tempfile::TempDir;
    use time::Duration;

    use super::*;
    use crate::document::tests::{
        add_buttons, add_buttons_at, bit, button, change, changed, check_box, choice, field, form,
        id, is_saving, is_unsaved, kept, line, list, one_page, placed, rect, saved, set, string,
        text,
    };
    use crate::document::{DocumentError, OpenOutcome, Placed};
    use crate::seal_key::{Passphrase, SealKeys};
    use crate::test_pdfs::{add_field, save_classic};
    use crate::worker::tests::workers;
    use crate::workers::{Deadlines, WorkerCommand};

    const BLACK: [u8; 4] = [0, 0, 0, 255];
    const RED: [u8; 4] = [255, 0, 0, 255];
    /// Of the seal key.
    const PASSPHRASE: &str = "a phrase for tests";

    /// While the app keeps no key.
    async fn save_copy(
        documents: &Documents,
        workers: &Workers,
        document: u32,
        unlock: Option<Unlock>,
        pick: impl FnOnce(String) -> Option<PathBuf> + Send + 'static,
    ) -> Result<SaveOutcome, SaveError> {
        save_copy_unless(documents, workers, document, unlock, pick, |_, _| false).await
    }

    // ------------------------------------------------------------ the files

    /// `[x0 y0 x1 y1]` in the page's own space.
    fn corners(values: [i64; 4]) -> Vec<Object> {
        values.map(Object::from).to_vec()
    }

    /// A page with one empty text field, `=name`.
    fn with_name() -> lopdf::Document {
        let mut doc = one_page();
        add_field(
            &mut doc,
            1,
            dictionary! { "FT" => "Tx", "T" => string("name") },
        );
        doc
    }

    /// A PNG of one colour, twice as wide as it is high.
    fn image(colour: [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 40, 20);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&colour.repeat(40 * 20)).unwrap();
        writer.finish().unwrap();
        bytes
    }

    /// A document that was opened from `form.pdf`, in a folder of its own.
    struct Opened {
        documents: Arc<Documents>,
        dir: TempDir,
        original: PathBuf,
    }

    async fn opened(doc: lopdf::Document) -> Opened {
        let (dir, original) = saved(&save_classic(doc));
        let documents = Arc::new(Documents::default());
        let outcome = documents.open_file(&workers(), original.clone()).await;
        assert_eq!(outcome, Ok(OpenOutcome::Opened));
        Opened {
            documents,
            dir,
            original,
        }
    }

    /// One with the name "Ada" filled in.
    async fn filled() -> Opened {
        let opened = opened(with_name()).await;
        change(&opened.documents, "=name", text("Ada")).unwrap();
        opened
    }

    impl Opened {
        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        /// The names in the folder, sorted.
        fn files(&self) -> Vec<String> {
            let entries = fs::read_dir(self.dir.path()).unwrap();
            let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
            let mut names: Vec<String> = names.collect();
            names.sort();
            names
        }

        async fn save_with(
            &self,
            pick: impl FnOnce(String) -> Option<PathBuf> + Send + 'static,
        ) -> Result<SaveOutcome, SaveError> {
            save_copy(&self.documents, &workers(), id(&self.documents), None, pick).await
        }

        async fn save_to(&self, target: &Path) -> Result<SaveOutcome, SaveError> {
            let target = target.to_owned();
            self.save_with(move |_| Some(target)).await
        }

        /// The work is still there, and the document can be used again.
        fn assert_not_saved(&self) {
            assert!(is_unsaved(&self.documents));
            assert!(!is_saving(&self.documents));
        }
    }

    /// The dialog where none may come. The answer then isn't the expected one.
    fn no_dialog(_: String) -> Option<PathBuf> {
        panic!("the person was asked");
    }

    // -------------------------------------------------------- what is there

    fn read(path: &Path) -> Document {
        Document::open(fs::read(path).unwrap()).unwrap()
    }

    /// The text of the first page.
    fn text_of(document: &Document) -> String {
        let pages = document.text().unwrap();
        let glyphs = pages[0].glyphs.iter();
        glyphs.map(|glyph| glyph.text.as_str()).collect()
    }

    #[tokio::test]
    async fn send_builds_only_the_senders_values_and_keeps_the_mark() {
        let opened = filled().await;
        let docs = &opened.documents;
        let n = id(docs);
        let entries = serde_json::from_value(serde_json::json!({
            "subject":"Private", "message":"", "inOrder":true,
            "signers":[{"name":"Other","email":"a@example.org",
                "fields":[{"kind":"signature","x":1,"y":1,"page":1}]}]
        }))
        .unwrap();
        docs.edit_entries(n, Some((1, entries))).unwrap();
        let mut copying = docs.begin_copy(n).unwrap();
        assert_eq!(copying.items.len(), 1);
        let bytes = unsealed(&workers(), &mut copying).await.unwrap();
        drop(copying);
        let text = text_of(&Document::open(bytes).unwrap());
        assert!(text.contains("Ada") && !text.contains("Other"));
        docs.sent((n, 1));
        opened.assert_not_saved();
    }

    fn pixel(image: &PageImage, x: usize, y: usize) -> [u8; 4] {
        image.rgba.as_chunks::<4>().0[y * image.width as usize + x]
    }

    /// Whether anything dark is in this square of 20 points.
    fn has_ink(image: &PageImage, left: usize, top: usize) -> bool {
        let is_dark = |x, y| pixel(image, x, y)[0] < 128;
        (top..top + 20).any(|y| (left..left + 20).any(|x| is_dark(x, y)))
    }

    /// The ID in the metadata, which isn't compressed.
    fn id_of(path: &Path) -> String {
        let bytes = fs::read(path).unwrap();
        let start = bytes.windows(8).position(|part| part == b"offline-");
        let start = start.unwrap();
        String::from_utf8(bytes[start..start + 40].to_vec()).unwrap()
    }

    // ----------------------------------------------------------- the target

    #[tokio::test]
    async fn same_file_by_link_and_by_name() {
        let opened = opened(one_page()).await;
        let hard_link = opened.path("link.pdf");
        fs::hard_link(&opened.original, &hard_link).unwrap();
        let copy = opened.path("copy.pdf");
        fs::copy(&opened.original, &copy).unwrap();

        let documents = &opened.documents;
        let copying = documents.begin_copy(id(documents)).unwrap();
        // `None` if the target is free.
        let is_original = |path: &Path| {
            let found = look_at(path).unwrap();
            found.map(|found| copying.is_original(&found))
        };
        assert_eq!(is_original(&opened.original), Some(true));
        let another_way = opened.path(".").join("form.pdf");
        assert_eq!(is_original(&another_way), Some(true));
        assert_eq!(is_original(&hard_link), Some(true));
        #[cfg(unix)]
        {
            let link = opened.path("symlink.pdf");
            std::os::unix::fs::symlink(&opened.original, &link).unwrap();
            assert_eq!(is_original(&link), Some(true));
        }
        assert_eq!(is_original(&copy), Some(false));
        assert_eq!(is_original(&opened.path("missing.pdf")), None);
    }

    /// The person can choose another document while a copy is made.
    #[tokio::test]
    async fn a_file_that_is_being_opened_counts_as_the_original() {
        let opened = opened(one_page()).await;
        let other = opened.path("other.pdf");
        fs::copy(&opened.original, &other).unwrap();
        let documents = &opened.documents;
        let copying = documents.begin_copy(id(documents)).unwrap();
        let is_original = || copying.is_original(&look_at(&other).unwrap().unwrap());
        assert!(!is_original());

        let workers = workers();
        {
            let mut opening = pin!(documents.open_file(&workers, other.clone()));
            // The file is read on another thread first.
            while !is_original() {
                let once = poll_fn(|cx| Poll::Ready(opening.as_mut().poll(cx).is_pending()));
                assert!(once.await, "it was open before it was seen");
                tokio::task::yield_now().await;
            }
        }
        assert!(!is_original());
    }

    #[tokio::test]
    async fn target_that_is_the_original_is_refused() {
        for by_link in [false, true] {
            let opened = filled().await;
            let target = if by_link {
                let link = opened.path("link.pdf");
                fs::hard_link(&opened.original, &link).unwrap();
                link
            } else {
                opened.original.clone()
            };
            let before = fs::read(&opened.original).unwrap();
            let files = opened.files();
            let result = opened.save_to(&target).await;
            assert_eq!(result, Err(SaveError::IsOriginal), "link: {by_link}");
            for path in [&opened.original, &target] {
                assert!(fs::read(path).unwrap() == before, "link: {by_link}");
            }
            assert_eq!(opened.files(), files);
            opened.assert_not_saved();
        }
    }

    /// There may be no other copy of the key.
    #[tokio::test]
    async fn target_that_is_a_file_of_the_key_is_refused() {
        let opened = filled().await;
        let data = opened.path("data");
        fs::create_dir(&data).unwrap();
        let (p12, pem) = (data.join("seal-key.p12"), data.join("seal-key.pem"));
        fs::write(&p12, "the key").unwrap();
        let link = opened.path("link.pdf");
        fs::hard_link(&p12, &link).unwrap();
        let files = opened.files();
        let save_to = async |target: &Path| {
            let (keys, picked) = (SealKeys::new(Some(data.clone())), target.to_owned());
            let is_key_file =
                move |target: &Path, found: Option<&Handle>| keys.is_own_file(target, found);
            let documents = &opened.documents;
            let pick = move |_| Some(picked);
            save_copy_unless(
                documents,
                &workers(),
                id(documents),
                None,
                pick,
                is_key_file,
            )
            .await
        };
        for target in [&p12, &link, &pem] {
            let result = save_to(target).await;
            assert_eq!(result, Err(SaveError::IsKeyFile), "{}", target.display());
            assert_eq!(fs::read(&p12).unwrap(), b"the key");
            assert!(!pem.exists());
            assert_eq!(opened.files(), files);
            opened.assert_not_saved();
        }
        assert_eq!(
            save_to(&opened.path("copy.pdf")).await,
            Ok(SaveOutcome::Saved)
        );
    }

    #[tokio::test]
    async fn an_existing_file_is_replaced() {
        let opened = filled().await;
        let target = opened.path("other.pdf");
        fs::write(&target, "old").unwrap();
        assert_eq!(opened.save_to(&target).await, Ok(SaveOutcome::Saved));
        assert!(text_of(&read(&target)).contains("Ada"));
        assert_eq!(opened.files(), ["form.pdf", "other.pdf"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_copy_has_the_rights_of_a_new_file() {
        use std::os::unix::fs::PermissionsExt;

        let opened = filled().await;
        let (copy, new) = (opened.path("copy.pdf"), opened.path("new.pdf"));
        assert_eq!(opened.save_to(&copy).await, Ok(SaveOutcome::Saved));
        fs::write(&new, "new").unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode(&copy), mode(&new));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_replaced_file_keeps_its_rights() {
        use std::os::unix::fs::PermissionsExt;

        let opened = filled().await;
        let target = opened.path("other.pdf");
        // Less than a new file gets, and more.
        for mode in [0o600, 0o666] {
            fs::write(&target, "old").unwrap();
            fs::set_permissions(&target, fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(opened.save_to(&target).await, Ok(SaveOutcome::Saved));
            assert!(text_of(&read(&target)).contains("Ada"));
            let found = fs::metadata(&target).unwrap().permissions().mode();
            assert_eq!(found & 0o7777, mode);
        }
    }

    #[cfg(unix)]
    #[test]
    fn another_group_gets_what_all_had() {
        for (mode, expected) in [
            (0o640, 0o600),
            (0o660, 0o600),
            (0o664, 0o644),
            (0o604, 0o600),
            (0o600, 0o600),
            (0o666, 0o666),
            (0o750, 0o700),
            (0o755, 0o755),
            (0o646, 0o644),
        ] {
            let replaced = Rights { mode, group: 7 };
            assert_eq!(replaced.handed_on(7), mode);
            assert_eq!(replaced.handed_on(8), expected, "{mode:o}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_private_file_is_for_this_user_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("private");
        for before in [None, Some(0o644), Some(0o666)] {
            if let Some(mode) = before {
                fs::write(&target, "old").unwrap();
                fs::set_permissions(&target, fs::Permissions::from_mode(mode)).unwrap();
            }
            write_atomically(&target, b"new", Mode::Private).unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"new");
            let found = fs::metadata(&target).unwrap().permissions().mode();
            assert_eq!(found & 0o7777, 0o600, "{before:?}");
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        for group in [0, 7] {
            assert_eq!(Rights::PRIVATE.handed_on(group), 0o600);
        }
    }

    /// With each group that this user can give a file to, which can be only one.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_replaced_file_of_another_group() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};

        let opened = filled().await;
        let target = opened.path("other.pdf");
        fs::write(&target, "old").unwrap();
        let own = fs::metadata(&target).unwrap().gid();
        let mut groups = vec![own];
        groups.extend(
            rustix::process::getgroups()
                .unwrap()
                .iter()
                .map(|group| group.as_raw()),
        );
        let mut others = 0;
        for group in groups {
            fs::write(&target, "old").unwrap();
            if chown(&target, None, Some(group)).is_err() {
                continue;
            }
            fs::set_permissions(&target, fs::Permissions::from_mode(0o664)).unwrap();
            assert_eq!(opened.save_to(&target).await, Ok(SaveOutcome::Saved));
            let found = fs::metadata(&target).unwrap();
            let expected = if group == own { 0o664 } else { 0o644 };
            assert_eq!((found.gid(), found.mode() & 0o7777), (own, expected));
            others += u32::from(group != own);
        }
        println!("groups tried other than the file's own: {others}");
    }

    #[tokio::test]
    async fn unwritable_target() {
        let opened = filled().await;
        let folder = opened.path("folder");
        fs::create_dir(&folder).unwrap();
        let files = opened.files();
        for target in [folder.clone(), opened.path("missing").join("copy.pdf")] {
            let result = opened.save_to(&target).await;
            assert_eq!(result, Err(SaveError::Unwritable));
            assert_eq!(opened.files(), files);
            assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
            opened.assert_not_saved();
        }
    }

    // ------------------------------------------------------------- the copy

    #[tokio::test]
    async fn copy_is_written_and_document_saved() {
        let mut doc = one_page();
        let option = |export: &str, display: &str| -> Object {
            vec![string(export), string(display)].into()
        };
        for entries in [
            dictionary! {
                "FT" => "Tx", "T" => string("name"), "Rect" => corners([100, 650, 300, 670]),
            },
            dictionary! {
                "FT" => "Ch", "T" => string("colour"), "Rect" => corners([100, 600, 300, 620]),
                "Opt" => vec![option("x17", "Red"), option("x18", "Blue")],
            },
            dictionary! {
                "FT" => "Sig", "T" => string("sign"), "Rect" => corners([300, 540, 340, 560]),
            },
        ] {
            add_field(&mut doc, 1, entries);
        }
        // Check boxes, then radio buttons, all of them at the same place.
        add_buttons(&mut doc, "agree", 0);
        add_buttons(&mut doc, "size", bit(16));
        // The same two kinds, each button at a place of its own.
        for (name, flags, bottom) in [("boxes", 0, 480), ("dots", bit(16), 440)] {
            let places = [100, 140].map(|left| [left, bottom, left + 20, bottom + 20]);
            add_buttons_at(&mut doc, name, flags, places);
        }
        let opened = opened(doc).await;
        let documents = &opened.documents;
        for (group, value) in [
            ("=name", text("Ada Lovelace")),
            ("=colour", choice(Some("x18"))),
            ("=sign", FieldValue::Signature(true)),
            ("=agree", button(Some("A"))),
            ("=size", button(Some("A"))),
            ("=boxes", button(Some("A"))),
            ("=dots", button(Some("A"))),
        ] {
            change(documents, group, value).unwrap();
        }
        let note = PlacedKind::Text {
            value: "placed words".into(),
            multiline: false,
        };
        for (place, kind) in [
            (rect(100.0, 400.0, 200.0, 20.0), note),
            (rect(100.0, 440.0, 20.0, 20.0), PlacedKind::Check),
            (rect(100.0, 500.0, 80.0, 40.0), PlacedKind::Signature),
            (rect(300.0, 500.0, 40.0, 20.0), PlacedKind::Initials),
        ] {
            set(documents, placed(documents, 1, place, kind)).unwrap();
        }
        documents
            .set_signature(Which::Signature, image(BLACK))
            .unwrap();
        documents
            .set_signature(Which::Initials, image(RED))
            .unwrap();
        assert!(is_unsaved(documents));

        // The person takes the name that is offered.
        let folder = opened.dir.path().to_owned();
        let result = opened.save_with(move |name| Some(folder.join(name))).await;
        assert_eq!(result, Ok(SaveOutcome::Saved));
        assert!(!is_unsaved(documents) && !is_saving(documents));
        assert_eq!(opened.files(), ["form-signed.pdf", "form.pdf"]);

        let copy = read(&opened.path("form-signed.pdf"));
        assert!(copy.form_fields().unwrap().is_empty());
        let found = text_of(&copy);
        for value in ["Hello", "Ada Lovelace", "Blue", "placed words"] {
            assert!(found.contains(value), "{value} is not in {found}");
        }
        for value in ["x17", "x18", "Red"] {
            assert!(!found.contains(value), "{value} is in {found}");
        }
        // One pixel for each point.
        let page = copy.render(1, RenderSize::Scale(1.0)).unwrap();
        assert_eq!(pixel(&page, 320, 242), BLACK, "the signature field");
        assert_eq!(pixel(&page, 140, 520), BLACK, "the signature");
        assert_eq!(pixel(&page, 320, 510), RED, "the initials");
        assert!(has_ink(&page, 140, 672), "the buttons");
        // `A` is on now, and `B` is an empty box or circle.
        for (what, top, down) in [("boxes", 292, 14), ("dots", 332, 10)] {
            // On the mark of a box, and in the middle of a dot.
            let across = if what == "boxes" { 8 } else { 10 };
            let is_dark = |left: usize| pixel(&page, left + across, top + down)[0] < 128;
            assert!(is_dark(100) && !is_dark(140), "{what}");
            assert!(has_ink(&page, 140, top), "{what}");
        }
        // A mark isn't a dot: each has ink where the other one has none.
        for (what, top, [mark, dot]) in
            [("boxes", 292, [true, false]), ("dots", 332, [false, true])]
        {
            let is_dark = |x: usize, y: usize| pixel(&page, x, top + y)[0] < 128;
            assert_eq!([is_dark(115, 5), is_dark(108, 8)], [mark, dot], "{what}");
            assert_eq!([is_dark(155, 5), is_dark(148, 8)], [false; 2], "{what}");
        }
        assert!(has_ink(&page, 100, 440), "the check");
        assert!(!has_ink(&page, 100, 470), "nothing was placed there");
    }

    #[tokio::test]
    async fn failed_build_writes_nothing() {
        let long = "n".repeat(200);
        let by_field = opened(with_name()).await;
        change(&by_field.documents, "=name", text(&long)).unwrap();
        // The third item that is drawn, and the second that was placed.
        let by_item = filled().await;
        let documents = &by_item.documents;
        let place = rect(100.0, 200.0, 60.0, 20.0);
        let note = PlacedKind::Text {
            value: long,
            multiline: false,
        };
        for kind in [PlacedKind::Check, note, PlacedKind::Check] {
            set(documents, placed(documents, 1, place, kind)).unwrap();
        }

        for (opened, expected) in [
            (by_field, Place::Field("=name".into())),
            (by_item, Place::Placed(1)),
        ] {
            let result = opened.save_with(no_dialog).await;
            // `Debug` doesn't show which field it is.
            assert!(result == Err(SaveError::Unusable(expected)), "{result:?}");
            assert_eq!(opened.files(), ["form.pdf"]);
            opened.assert_not_saved();
        }
    }

    #[tokio::test]
    async fn cancelled_writes_nothing() {
        let opened = filled().await;
        let result = opened.save_with(|_| None).await;
        assert_eq!(result, Ok(SaveOutcome::Cancelled));
        assert_eq!(opened.files(), ["form.pdf"]);
        opened.assert_not_saved();
    }

    #[tokio::test]
    async fn work_during_a_save_stays_unsaved() {
        type Work = fn(&Documents);
        let work: [(&str, Work); 3] = [
            ("values", |documents| {
                change(documents, "=name", text("Later")).unwrap();
            }),
            ("a signature", |documents| {
                documents
                    .set_signature(Which::Signature, image(RED))
                    .unwrap();
            }),
            ("refused values", |documents| {
                let values = changed(documents, "unknown", text(""));
                assert_eq!(set(documents, values), Err(DocumentError::Refused));
            }),
        ];
        for (what, work) in work {
            let opened = filled().await;
            let documents = Arc::clone(&opened.documents);
            let place = rect(100.0, 500.0, 80.0, 40.0);
            let values = placed(&documents, 1, place, PlacedKind::Signature);
            set(&documents, values).unwrap();
            documents
                .set_signature(Which::Signature, image(BLACK))
                .unwrap();

            let target = opened.path("copy.pdf");
            let picked = target.clone();
            let pick = move |_| {
                work(&documents);
                Some(picked)
            };
            let result = opened.save_with(pick).await;
            assert_eq!(result, Ok(SaveOutcome::Saved), "{what}");
            // The copy is of the time when the person asked for it.
            let copy = read(&target);
            let found = text_of(&copy);
            assert!(found.contains("Ada") && !found.contains("Later"), "{what}");
            let page = copy.render(1, RenderSize::Scale(1.0)).unwrap();
            assert_eq!(pixel(&page, 140, 520), BLACK, "{what}");
            opened.assert_not_saved();
        }
    }

    #[tokio::test]
    async fn begin_refuses() {
        let workers = workers();
        let refused = async |documents: &Documents, id: u32| {
            let result = save_copy(documents, &workers, id, None, no_dialog).await;
            result.err()
        };
        let none = refused(&Documents::default(), 1).await;
        assert_eq!(none, Some(SaveError::NoDocument));

        let documents = form();
        let id = id(&documents);
        let other = refused(&documents, id + 1).await;
        assert_eq!(other, Some(SaveError::NoDocument));
        assert!(documents.hold());
        assert_eq!(refused(&documents, id).await, Some(SaveError::Updating));
        documents.release();

        let copying = documents.begin_copy(id).unwrap();
        assert_eq!(refused(&documents, id).await, Some(SaveError::Saving));
        assert!(is_saving(&documents), "the first one goes on");
        assert!(!documents.hold(), "an update waits");
        drop(copying);
        assert!(!is_saving(&documents));

        let place = rect(10.0, 10.0, 50.0, 20.0);
        let by_field = form();
        change(&by_field, "sign", FieldValue::Signature(true)).unwrap();
        let by_item = form();
        let values = placed(&by_item, 1, place, PlacedKind::Signature);
        set(&by_item, values).unwrap();
        let initials = form();
        let values = placed(&initials, 1, place, PlacedKind::Initials);
        set(&initials, values).unwrap();
        for (documents, which, other) in [
            (by_field, Which::Signature, Which::Initials),
            (by_item, Which::Signature, Which::Initials),
            (initials, Which::Initials, Which::Signature),
        ] {
            // The other one doesn't help.
            documents.set_signature(other, image(BLACK)).unwrap();
            let result = refused(&documents, id).await;
            assert_eq!(result, Some(SaveError::NoImage { which }));
            assert!(is_unsaved(&documents) && !is_saving(&documents));
        }
        assert_eq!(workers.started(), 0);
    }

    /// Also when the copy is to be sealed. The closure answers as the one of the command
    /// does without a passphrase.
    #[tokio::test]
    async fn other_reasons_come_before_a_wrong_passphrase() {
        let workers = workers();
        let refused = async |documents: &Documents| {
            let unlock: Unlock = Box::new(|| Err(KeyError::WrongPassphrase));
            let id = id(documents);
            let result = save_copy(documents, &workers, id, Some(unlock), no_dialog).await;
            result.unwrap_err()
        };
        let documents = form();
        assert!(documents.hold());
        assert_eq!(refused(&documents).await, SaveError::Updating);
        documents.release();

        let copying = documents.begin_copy(id(&documents)).unwrap();
        assert_eq!(refused(&documents).await, SaveError::Saving);
        drop(copying);

        let signed = form();
        change(&signed, "sign", FieldValue::Signature(true)).unwrap();
        let which = Which::Signature;
        assert_eq!(refused(&signed).await, SaveError::NoImage { which });

        // Nothing else is wrong with this one.
        assert_eq!(
            refused(&documents).await,
            SaveError::from(KeyError::WrongPassphrase)
        );
        assert_eq!(workers.started(), 0);
    }

    /// The page has work that the copy would lack.
    #[tokio::test]
    async fn refused_values_are_not_left_out() {
        let opened = filled().await;
        let documents = &opened.documents;
        let values = changed(documents, "unknown", text(""));
        assert_eq!(set(documents, values), Err(DocumentError::Refused));
        let workers = workers();
        let result = save_copy(documents, &workers, id(documents), None, no_dialog).await;
        assert_eq!(result, Err(SaveError::Refused));
        assert_eq!(workers.started(), 0);
        opened.assert_not_saved();

        // The next values that are accepted are all of the work, also if they are
        // those that the app has.
        set(documents, kept(documents)).unwrap();
        opened.assert_not_saved();
        let result = opened.save_to(&opened.path("copy.pdf")).await;
        assert_eq!(result, Ok(SaveOutcome::Saved));
        assert!(!is_unsaved(documents));
    }

    #[tokio::test]
    async fn each_copy_gets_a_new_id() {
        let opened = filled().await;
        let (one, other) = (opened.path("one.pdf"), opened.path("other.pdf"));
        for target in [&one, &other] {
            assert_eq!(opened.save_to(target).await, Ok(SaveOutcome::Saved));
        }
        assert_ne!(id_of(&one), id_of(&other));
    }

    // ------------------------------------------------------------- the seal

    /// The two files of one key, made once, because that takes time.
    static KEY_FILES: LazyLock<[(&str, Vec<u8>); 2]> = LazyLock::new(|| {
        let dir = tempfile::tempdir().unwrap();
        let keys = SealKeys::new(Some(dir.path().to_owned()));
        let now = OffsetDateTime::now_utc();
        let made = keys.make("Seal Test", None, &phrase(PASSPHRASE), now);
        made.unwrap();
        ["seal-key.p12", "seal-key.pem"]
            .map(|name| (name, fs::read(dir.path().join(name)).unwrap()))
    });

    fn phrase(text: &str) -> Passphrase {
        text.to_owned().into()
    }

    /// Unlocks that key with this passphrase, as if this were the time.
    fn unlock_at(passphrase: &str, now: OffsetDateTime) -> Unlock {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in KEY_FILES.iter() {
            fs::write(dir.path().join(name), bytes).unwrap();
        }
        let passphrase = phrase(passphrase);
        Box::new(move || {
            let keys = SealKeys::new(Some(dir.path().to_owned()));
            keys.unlock(&passphrase, now)
        })
    }

    fn unlock(passphrase: &str) -> Unlock {
        unlock_at(passphrase, OffsetDateTime::now_utc())
    }

    fn identity() -> SealIdentity {
        unlock(PASSPHRASE)().unwrap()
    }

    /// The bytes of a sealed copy with the name "Ada".
    async fn sealed_copy() -> Vec<u8> {
        let opened = filled().await;
        let documents = &opened.documents;
        let (target, workers) = (opened.path("copy.pdf"), workers());
        let picked = target.clone();
        let unlock = Some(unlock(PASSPHRASE));
        let pick = move |_| Some(picked);
        let result = save_copy(documents, &workers, id(documents), unlock, pick).await;
        assert_eq!(result, Ok(SaveOutcome::Saved));
        assert_eq!(workers.started(), 2, "one builds and one verifies");
        assert!(!is_unsaved(documents) && !is_saving(documents));
        assert_eq!(opened.files(), ["copy.pdf", "form.pdf"]);
        fs::read(&target).unwrap()
    }

    /// Where the value of `/Contents` is. The copy's own `/ByteRange` must leave out
    /// exactly that.
    fn contents_of(copy: &[u8]) -> Range<usize> {
        let key = b"/ByteRange[";
        let at = copy.windows(key.len()).position(|part| part == key);
        let array = &copy[at.unwrap() + key.len()..];
        let end = array.iter().position(|b| *b == b']').unwrap();
        let numbers = std::str::from_utf8(&array[..end]).unwrap();
        let numbers = numbers.split_whitespace().map(|n| n.parse().unwrap());
        let numbers: Vec<usize> = numbers.collect();
        let [0, start, end, rest] = numbers[..] else {
            panic!("another range: {numbers:?}");
        };
        assert_eq!(end + rest, copy.len());
        assert!(copy[..start].ends_with(b"/Contents"));
        assert_eq!((copy[start], copy[end - 1]), (b'<', b'>'));
        start..end
    }

    /// The signature in the copy, after which its space has zeros only.
    fn signed_data(copy: &[u8]) -> SignedData {
        let contents = contents_of(copy);
        let digits = &copy[contents.start + 1..contents.end - 1];
        let digits = std::str::from_utf8(digits).unwrap();
        let bytes = (0..digits.len()).step_by(2);
        let bytes = bytes.map(|at| u8::from_str_radix(&digits[at..at + 2], 16).unwrap());
        let bytes: Vec<u8> = bytes.collect();
        let (info, rest) = ContentInfo::from_der_partial(&bytes).unwrap();
        assert!(rest.iter().all(|b| *b == 0));
        // `id-signedData` (RFC 5652 section 5.1).
        assert_eq!(info.content_type.to_string(), "1.2.840.113549.1.7.2");
        info.content.decode_as().unwrap()
    }

    #[tokio::test]
    async fn sealed_copy_verifies() {
        let copy = sealed_copy().await;
        let data = signed_data(&copy);
        assert!(data.encap_content_info.econtent.is_none(), "not detached");
        let certificates = data.certificates.as_ref().unwrap();
        let [CertificateChoices::Certificate(certificate)] = certificates.0.as_slice() else {
            panic!("not one certificate");
        };
        assert_eq!(certificate.to_der().unwrap(), identity().chain()[0]);
        let [signer] = data.signer_infos.0.as_slice() else {
            panic!("not one signer");
        };
        let content = certificate.tbs_certificate();
        let SignerIdentifier::IssuerAndSerialNumber(named) = &signer.sid else {
            panic!("another way to name the certificate");
        };
        assert_eq!(&named.issuer, content.issuer());
        assert_eq!(&named.serial_number, content.serial_number());

        // What is signed is a `SET OF` (RFC 5652 section 5.4).
        let attributes = signer.signed_attrs.as_ref().unwrap();
        let message = attributes.to_der().unwrap();
        assert_eq!(message[0], 0x31);
        let key = &content.subject_public_key_info().subject_public_key;
        let key = VerifyingKey::from_sec1_bytes(key.raw_bytes()).unwrap();
        let signature = Signature::from_der(signer.signature.as_bytes()).unwrap();
        key.verify(&message, &signature).unwrap();

        // `id-messageDigest` (RFC 5652 section 11.2).
        let name = "1.2.840.113549.1.9.4";
        let mut found = attributes.iter();
        let found = found.find(|attribute| attribute.oid.to_string() == name);
        let [digest] = found.unwrap().values.as_slice() else {
            panic!("not one digest");
        };
        let digest: OctetString = digest.decode_as().unwrap();
        let contents = contents_of(&copy);
        let covered = [&copy[..contents.start], &copy[contents.end..]].concat();
        assert_eq!(digest.as_bytes(), &Sha256::digest(&covered)[..]);

        assert!(text_of(&Document::open(copy).unwrap()).contains("Ada"));
    }

    #[tokio::test]
    async fn sealed_copy_has_no_timestamp() {
        let data = signed_data(&sealed_copy().await);
        let signers = data.signer_infos.0.as_slice();
        assert_eq!(signers.len(), 1);
        // A timestamp would be one of these.
        assert!(signers[0].unsigned_attrs.is_none());
    }

    /// A file as it is built, the same with a seal, and the space of both.
    fn built_and_sealed() -> (Vec<u8>, Vec<u8>, Space) {
        let space = Space {
            contents: 5..11,
            byte_range: 12..15,
        };
        let (built, sealed) = (b"%PDF-<0000> [0] end", b"%PDF-<0aF1> [0] end");
        (built.to_vec(), sealed.to_vec(), space)
    }

    #[test]
    fn one_byte_outside_contents_fails_the_byte_check() {
        let (built, sealed, space) = built_and_sealed();
        assert!(sealed_matches(&built, &sealed, &space));
        for at in (0..sealed.len()).filter(|at| !space.contents.contains(at)) {
            let mut changed = sealed.clone();
            changed[at] ^= 1;
            assert!(!sealed_matches(&built, &changed, &space), "{at}");
        }
    }

    #[test]
    fn bad_digit_inside_contents_fails() {
        let (built, sealed, space) = built_and_sealed();
        for at in 6..10 {
            for bad in [b'g', b' ', b'<', b'>', 0, 0xFF] {
                let mut changed = sealed.clone();
                changed[at] = bad;
                assert!(!sealed_matches(&built, &changed, &space), "{at}: {bad}");
            }
        }
        for at in [5, 10] {
            let mut changed = sealed.clone();
            changed[at] = b'0';
            assert!(!sealed_matches(&built, &changed, &space), "{at}");
        }
        assert!(!sealed_matches(&built, &built, &space), "no seal");

        let (longer, shorter) = ([&sealed[..], b" "].concat(), &sealed[..sealed.len() - 1]);
        for other in [&longer[..], shorter, &sealed[..11], b""] {
            let length = other.len();
            assert!(!sealed_matches(&built, other, &space), "{length}");
            assert!(!sealed_matches(other, &sealed, &space), "{length}");
        }
        #[allow(clippy::reversed_empty_ranges)]
        for contents in [
            5..10,
            6..11,
            5..5,
            5..6,
            5..1000,
            11..5,
            1000..1001,
            usize::MAX..usize::MAX,
        ] {
            let space = Space {
                contents,
                ..space.clone()
            };
            assert!(!sealed_matches(&built, &sealed, &space), "{space:?}");
        }
    }

    #[tokio::test]
    async fn verify_refuses_a_different_space() {
        let opened = filled().await;
        let documents = &opened.documents;
        let copying = documents.begin_copy(id(documents)).unwrap();
        let workers = workers();
        let (items, images) = (copying.items.clone(), copying.images.clone());
        let built = build(&workers, &copying, items, images, 256).await;
        let (built, space) = built.unwrap();
        let space = space.unwrap();
        assert_eq!(workers.started(), 1);
        // Neither check reads the signature itself.
        let mut sealed = built.clone();
        sealed[space.contents.start + 1] = b'A';
        let result = check_seal(&workers, &built, &sealed, space.clone()).await;
        assert_eq!(result, Ok(()));
        assert_eq!(workers.started(), 2);

        // The bytes are good, so only the worker can find these.
        let bad_seal = Err(SaveError::BadSeal);
        let Range { start, end } = space.byte_range;
        let other = Space {
            contents: space.contents.clone(),
            byte_range: start + 1..end + 1,
        };
        let result = check_seal(&workers, &built, &sealed, other).await;
        assert_eq!(result, bad_seal);
        assert_eq!(workers.started(), 3);
        let (no_pdf, no_pdf_sealed, place) = built_and_sealed();
        let result = check_seal(&workers, &no_pdf, &no_pdf_sealed, place).await;
        assert_eq!(result, bad_seal);
        assert_eq!(workers.started(), 4);

        // Without a seal, no worker is asked.
        let space = Space {
            contents: space.contents,
            byte_range: start..end,
        };
        let result = check_seal(&workers, &built, &built, space.clone()).await;
        assert_eq!(result, bad_seal);
        assert_eq!(workers.started(), 4);

        // A worker that can't be started.
        let nothing = WorkerCommand {
            program: PathBuf::new(),
            args: Vec::new(),
        };
        let nobody = Workers::new(nothing, Deadlines::APP);
        let result = check_seal(&nobody, &built, &sealed, space).await;
        assert_eq!(result, Err(SaveError::Crashed));
    }

    /// Nothing is built then, and nobody is asked where to save it.
    async fn assert_no_seal(unlock: Unlock, error: KeyError) {
        let opened = filled().await;
        let documents = &opened.documents;
        let (id, workers) = (id(documents), workers());
        let result = save_copy(documents, &workers, id, Some(unlock), no_dialog).await;
        assert_eq!(result, Err(SaveError::SealKey { error }));
        assert_eq!(workers.started(), 0);
        assert_eq!(opened.files(), ["form.pdf"]);
        opened.assert_not_saved();
    }

    #[tokio::test]
    async fn wrong_passphrase_builds_nothing() {
        let wrong = unlock("a phrase for test");
        assert_no_seal(wrong, KeyError::WrongPassphrase).await;
    }

    #[tokio::test]
    async fn expired_key_is_refused_at_seal() {
        // It is valid for three years.
        let later = OffsetDateTime::now_utc() + Duration::days(4 * 365);
        assert_no_seal(unlock_at(PASSPHRASE, later), KeyError::Expired).await;
    }

    #[tokio::test]
    async fn an_unlock_that_fails_says_why() {
        for error in [KeyError::NoKey, KeyError::RsaNotSupported, KeyError::Io] {
            assert_no_seal(Box::new(move || Err(error)), error).await;
        }
        assert_no_seal(Box::new(|| panic!("on purpose")), KeyError::Io).await;
    }

    #[tokio::test]
    async fn certificates_too_large_are_refused_before_any_build() {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        // With this alone, there is no room for the rest of a seal.
        let length: u32 = 112 * 1024;
        let content = [&[0x04, 0x83][..], &length.to_be_bytes()[1..]].concat();
        let content = [content, vec![0; length as usize]].concat();
        let extension = CustomExtension::from_oid_content(&[1, 3, 6, 1, 4, 1, 1], content);
        let mut params = CertificateParams::default();
        params.custom_extensions.push(extension);
        let certificate = params.self_signed(&key).unwrap().pem();
        let key = key.serialize_pem();
        let identity = SealIdentity::from_pem(certificate.as_bytes(), key.as_bytes());
        let identity = identity.unwrap();
        assert_no_seal(Box::new(move || Ok(identity)), KeyError::Unusable).await;
    }

    #[tokio::test]
    async fn too_small_space_is_retried() {
        let opened = filled().await;
        let documents = &opened.documents;
        let place = rect(100.0, 500.0, 80.0, 40.0);
        let values = placed(documents, 1, place, PlacedKind::Signature);
        set(documents, values).unwrap();
        documents
            .set_signature(Which::Signature, image(BLACK))
            .unwrap();
        let copying = documents.begin_copy(id(documents)).unwrap();
        let workers = workers();
        // The certificate alone is larger.
        let copy = seal_copy(&workers, &copying, identity(), 256).await;
        let copy = copy.unwrap();
        // Two builds and the check. The length of a signature varies by some bytes, so
        // there can be a third build.
        let started = workers.started();
        assert!(matches!(started, 3 | 4), "{started}");
        assert_eq!(signed_data(&copy).signer_infos.0.len(), 1);

        // The last build had everything that the first one had.
        let copy = Document::open(copy).unwrap();
        assert!(text_of(&copy).contains("Ada"));
        let page = copy.render(1, RenderSize::Scale(1.0)).unwrap();
        assert_eq!(pixel(&page, 140, 520), BLACK);
    }

    #[test]
    fn the_next_space_is_larger_up_to_the_limit() {
        const KIB: usize = 1024;
        for (space, needed, expected) in [
            (16 * KIB, 16 * KIB + 1, Some(32 * KIB)),
            (16 * KIB, 40 * KIB, Some(40 * KIB)),
            (64 * KIB, 65 * KIB, Some(128 * KIB)),
            (100 * KIB, 101 * KIB, Some(128 * KIB)),
            (100 * KIB, 128 * KIB, Some(128 * KIB)),
            (16 * KIB, 128 * KIB + 1, None),
            (128 * KIB, 128 * KIB, None),
            (128 * KIB, 128 * KIB + 1, None),
        ] {
            assert_eq!(next_space(space, needed), expected, "{space}, {needed}");
        }
    }

    #[test]
    fn each_seal_error_has_its_error() {
        let unusable = SaveError::SealKey {
            error: KeyError::Unusable,
        };
        assert_eq!(seal_failed(&SealError::Key), unusable);
        assert_eq!(seal_failed(&SealError::BadSpace), SaveError::BadSeal);
    }

    // -------------------------------------------------- items, names, errors

    #[test]
    fn texts_are_added_up_for_each_place() {
        let texts = |kind: &dyn Fn() -> Kind, value: FieldValue, note: usize| {
            let fields: Vec<Field> = (0..4).map(|_| field("note", kind(), None)).collect();
            let kind = PlacedKind::Text {
                value: "p".repeat(note),
                multiline: false,
            };
            let values = Values {
                fields: [("note".to_owned(), value)].into(),
                placed: vec![Placed {
                    page: 1,
                    rect: rect(10.0, 20.0, 30.0, 40.0),
                    kind,
                }],
            };
            check_texts(&fields, &values)
        };
        // With the name of the field at each of its places.
        let most = MAX_TEXT / 4 - "note".len();
        let text = |len: usize| FieldValue::Text("a".repeat(len));
        assert_eq!(texts(&|| line(None), text(most), 0), Ok(()));
        let too_large = Err(SaveError::TooLarge);
        assert_eq!(texts(&|| line(None), text(most), 1), too_large);
        assert_eq!(texts(&|| line(None), text(most + 1), 0), too_large);

        // What is drawn for an option is its label, not its short value.
        let options = |len: usize| {
            move || {
                let mut kind = list(&["r"]);
                if let Kind::Choice { options, .. } = &mut kind {
                    options[0].display = "a".repeat(len);
                }
                kind
            }
        };
        let chosen = || FieldValue::Choice(Some("r".to_owned()));
        assert_eq!(texts(&options(most), chosen(), 0), Ok(()));
        assert_eq!(texts(&options(most + 1), chosen(), 0), too_large);
    }

    #[test]
    fn images_are_added_up_for_each_place() {
        let half = MAX_IMAGES / 2;
        assert_eq!(check_images([]), Ok(()));
        assert_eq!(check_images([(half, 1), (1, half)]), Ok(()));
        for images in [
            [(half, 1), (1, half + 1)],
            [(half, 3), (0, 0)],
            // Neither the product nor the sum begins again at 0.
            [(usize::MAX, 2), (0, 0)],
            [(usize::MAX, 1), (1, 1)],
        ] {
            assert_eq!(check_images(images), Err(SaveError::TooLarge));
        }
    }

    #[test]
    fn items_follow_the_values() {
        // Each field is on a page of its own, at another place.
        let place = |page: u32| rect(f64::from(page), 20.0, 30.0, 40.0);
        let lines = Kind::Text {
            multiline: true,
            max_length: None,
        };
        let radio = |state: &str| Kind::Radio {
            on_state: state.into(),
            checked: false,
        };
        let fields = [
            ("note", lines),
            ("note", line(None)),
            ("empty", line(None)),
            ("agree", check_box("A", false)),
            ("agree", check_box("B", true)),
            ("off", check_box("A", true)),
            ("size", radio("A")),
            ("size", radio("B")),
            ("colour", list(&["r", "b"])),
            ("other", list(&["r"])),
            ("none", list(&["r"])),
            ("blank", list(&["r"])),
            ("sign", Kind::Signature),
            ("unsigned", Kind::Signature),
        ];
        let fields: Vec<Field> = (1..)
            .zip(fields)
            .map(|(page, (group, kind))| Field {
                page,
                bounds: place(page),
                ..field(group, kind, None)
            })
            .collect();

        let note = |value: &str, multiline| PlacedKind::Text {
            value: value.into(),
            multiline,
        };
        let on_page = |page: u32, kind| Placed {
            page,
            rect: place(page),
            kind,
        };
        let values = [
            ("note", text("one\ntwo")),
            ("empty", text("")),
            ("agree", button(Some("A"))),
            ("off", button(None)),
            ("size", button(Some("B"))),
            ("colour", choice(Some("b"))),
            ("other", choice(Some("no option"))),
            ("none", choice(None)),
            ("blank", choice(Some(""))),
            ("sign", FieldValue::Signature(true)),
            ("unsigned", FieldValue::Signature(false)),
        ];
        let values = Values {
            fields: values
                .map(|(group, value)| (group.to_owned(), value))
                .into(),
            placed: vec![
                on_page(3, PlacedKind::Initials),
                on_page(1, note("", false)),
                on_page(2, note("three\nfour", true)),
                on_page(2, PlacedKind::Check),
                on_page(1, PlacedKind::Signature),
            ],
        };

        let words = |value: &str, multiline| ItemKind::Text {
            value: value.into(),
            multiline,
        };
        let by_field = |group: &str| Place::Field(group.into());
        let expected = [
            (1, words("one\ntwo", true), by_field("note")),
            (2, words("one\ntwo", false), by_field("note")),
            (4, ItemKind::Check { on: true }, by_field("agree")),
            (5, ItemKind::Check { on: false }, by_field("agree")),
            (6, ItemKind::Check { on: false }, by_field("off")),
            (7, ItemKind::Radio { on: false }, by_field("size")),
            (8, ItemKind::Radio { on: true }, by_field("size")),
            (9, words("shown b", false), by_field("colour")),
            (10, words("no option", false), by_field("other")),
            (13, ItemKind::Signature, by_field("sign")),
            (3, ItemKind::Initials, Place::Placed(0)),
            (2, words("three\nfour", true), Place::Placed(2)),
            (2, ItemKind::Check { on: true }, Place::Placed(3)),
            (1, ItemKind::Signature, Place::Placed(4)),
        ];
        let (items, places) = items(&fields, &values);
        assert_eq!(items.len(), expected.len());
        assert_eq!(places.len(), expected.len());
        let found = items.into_iter().zip(places);
        for (found, (page, kind, from)) in found.zip(expected) {
            let item = Item {
                page,
                rect: place(page),
                kind,
            };
            assert!(found == (item, from), "page {page}: {found:?}");
        }
    }

    #[test]
    fn default_name() {
        for (name, expected) in [
            ("a.pdf", "a-signed.pdf"),
            ("a", "a-signed.pdf"),
            ("a.PDF", "a-signed.pdf"),
            ("a.b", "a.b-signed.pdf"),
            ("a.pdf.pdf", "a.pdf-signed.pdf"),
            (".pdf", "signed.pdf"),
            ("", "signed.pdf"),
            // The fourth byte from the end can be inside a character.
            ("é.pdf", "é-signed.pdf"),
            ("éé", "éé-signed.pdf"),
            ("a€b", "a€b-signed.pdf"),
        ] {
            assert_eq!(super::default_name(name), expected, "{name}");
        }
    }

    #[test]
    fn new_id() {
        let id = super::new_id();
        let digits = id.strip_prefix("offline-").unwrap();
        assert_eq!(digits.len(), 32);
        let is_digit = |c: char| matches!(c, '0'..='9' | 'a'..='f');
        assert!(digits.chars().all(is_digit), "{id}");
        assert_ne!(super::new_id(), id);
    }

    #[test]
    fn each_failure_has_its_error() {
        let places = [Place::Field("=name".into()), Place::Placed(0)];
        for (reason, expected) in [
            (
                Reason::Unusable { item: 1 },
                SaveError::Unusable(Place::Placed(0)),
            ),
            (Reason::Unusable { item: 2 }, SaveError::Crashed),
            (Reason::TooLarge, SaveError::TooLarge),
            (Reason::TooComplex, SaveError::TooComplex),
            (Reason::Damaged, SaveError::Crashed),
            (Reason::Signed, SaveError::Crashed),
        ] {
            let failure = WorkerFailure::Refused(reason);
            assert_eq!(failed(failure, &places), expected, "{reason:?}");
        }
        let crashed = failed(WorkerFailure::Crashed, &places);
        assert_eq!(crashed, SaveError::Crashed);
    }

    /// The log gets nothing but the name. `src/api.ts` has the same names.
    #[test]
    fn save_errors_have_fixed_names() {
        let no_image = |which| SaveError::NoImage { which };
        let by_field = SaveError::Unusable(Place::Field("=name".into()));
        let by_item = SaveError::Unusable(Place::Placed(0));
        for (error, name, expected) in [
            (
                SaveError::NoDocument,
                "NoDocument",
                json!({ "kind": "noDocument" }),
            ),
            (
                SaveError::Updating,
                "Updating",
                json!({ "kind": "updating" }),
            ),
            (SaveError::Saving, "Saving", json!({ "kind": "saving" })),
            (SaveError::Refused, "Refused", json!({ "kind": "refused" })),
            (
                no_image(Which::Signature),
                "NoImage",
                json!({ "kind": "noImage", "which": "signature" }),
            ),
            (
                no_image(Which::Initials),
                "NoImage",
                json!({ "kind": "noImage", "which": "initials" }),
            ),
            (
                by_field.clone(),
                "Unusable",
                json!({ "kind": "unusable", "field": "=name" }),
            ),
            (
                by_item,
                "Unusable",
                json!({ "kind": "unusable", "placed": 0 }),
            ),
            (
                SaveError::TooLarge,
                "TooLarge",
                json!({ "kind": "tooLarge" }),
            ),
            (
                SaveError::TooComplex,
                "TooComplex",
                json!({ "kind": "tooComplex" }),
            ),
            (SaveError::Crashed, "Crashed", json!({ "kind": "crashed" })),
            (
                SaveError::IsOriginal,
                "IsOriginal",
                json!({ "kind": "isOriginal" }),
            ),
            (
                SaveError::IsKeyFile,
                "IsKeyFile",
                json!({ "kind": "isKeyFile" }),
            ),
            (
                SaveError::Unwritable,
                "Unwritable",
                json!({ "kind": "unwritable" }),
            ),
            (
                KeyError::WrongPassphrase.into(),
                "SealKey: WrongPassphrase",
                json!({ "kind": "sealKey", "error": { "kind": "wrongPassphrase" } }),
            ),
            (SaveError::BadSeal, "BadSeal", json!({ "kind": "badSeal" })),
        ] {
            assert_eq!(error.to_string(), name);
            assert_eq!(serde_json::to_value(error).unwrap(), expected);
        }
        assert_eq!(format!("{by_field:?}"), "Unusable(Field)");

        for (outcome, expected) in [
            (SaveOutcome::Saved, "saved"),
            (SaveOutcome::Cancelled, "cancelled"),
        ] {
            assert_eq!(serde_json::to_value(outcome).unwrap(), json!(expected));
        }
    }
}
