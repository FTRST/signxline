//! Saving a flattened copy of the document (Plan 4.2 spec §3 step 6 and §4.1
//! step 2).
//!
//! The copy is built before the person is asked where to put it, so whatever
//! can't be drawn is known by then. It never replaces the original, and a file
//! is either written as a whole or not at all. No error here names a file or
//! shows anything of the document.

use std::fmt;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::mem;
use std::path::{Path, PathBuf};

use same_file::Handle;
use serde::Serialize;
use tauri::async_runtime::spawn_blocking;
use time::OffsetDateTime;

use crate::document::{Copying, Documents, FieldValue, PlacedKind, Values, Which, open_regular};
use crate::items::{Field, Item, ItemKind, Kind};
use crate::worker_protocol::{Build, Reason, Request, WorkerFailure};
use crate::workers::{Deadline, Workers};

/// What became of a request to save a copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SaveOutcome {
    Saved,
    /// The person chose no place.
    Cancelled,
}

/// One variant for each message that the person can get. The display form is the
/// name only, so it can be logged.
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
    /// The person chose the original.
    #[error("IsOriginal")]
    IsOriginal,
    /// The system doesn't let the app write there.
    #[error("Unwritable")]
    Unwritable,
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

/// What is drawn at one place of a field with this value.
fn filled_in(kind: &Kind, value: &FieldValue) -> Option<ItemKind> {
    match (kind, value) {
        (Kind::Text { multiline, .. }, FieldValue::Text(value)) => written(value, *multiline),
        // Also when it is off: the empty box must stay visible.
        (Kind::CheckBox { on_state, .. }, FieldValue::Button(state)) => Some(ItemKind::Check {
            on: state.as_ref() == Some(on_state),
        }),
        (Kind::Radio { on_state, .. }, FieldValue::Button(state)) => Some(ItemKind::Radio {
            on: state.as_ref() == Some(on_state),
        }),
        // As `Field::shown` does for the value in the file.
        (Kind::Choice { options, .. }, FieldValue::Choice(Some(export))) => {
            let chosen = options.iter().find(|option| option.export == *export);
            written(chosen.map_or(export, |option| &option.display), false)
        }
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
/// has.
pub(crate) async fn save_copy(
    documents: &Documents,
    workers: &Workers,
    document: u32,
    pick: impl FnOnce(String) -> Option<PathBuf> + Send + 'static,
) -> Result<SaveOutcome, SaveError> {
    let mut copying = documents.begin_copy(document)?;
    let bytes = build(workers, &mut copying).await?;

    let name = default_name(&copying.name);
    // On a thread of its own, because it waits for the person.
    let picked = spawn_blocking(move || pick(name)).await;
    // The path is used as the person chose it. Adding a missing `.pdf` now could
    // name another file, about which the dialog didn't ask.
    let Some(target) = picked.map_err(|_| SaveError::Unwritable)? else {
        return Ok(SaveOutcome::Cancelled);
    };

    let path = target.clone();
    let found = spawn_blocking(move || look_at(&path)).await;
    let found = found.unwrap_or(Err(SaveError::Unwritable))?;
    // This also closes the file, which Windows may not replace while it is open.
    if found.is_some_and(|found| copying.is_original(&found)) {
        return Err(SaveError::IsOriginal);
    }
    let write = move || write_atomically(&target, &bytes, Mode::Normal);
    let result = spawn_blocking(write).await;
    // The error isn't kept, because it could name the file.
    if !matches!(result, Ok(Ok(()))) {
        return Err(SaveError::Unwritable);
    }
    copying.mark_saved();
    Ok(SaveOutcome::Saved)
}

async fn build(workers: &Workers, copying: &mut Copying<'_>) -> Result<Vec<u8>, SaveError> {
    let mut frames = vec![copying.prepared.to_vec()];
    frames.append(&mut copying.images);
    let request = Request::Build(Build {
        items: mem::take(&mut copying.items),
        space: 0,
        seconds: OffsetDateTime::now_utc().unix_timestamp(),
        id: new_id(),
    });
    let built = workers.call(request, frames, Deadline::Build).await;
    let mut answer = built.map_err(|failure| failed(failure, &copying.places))?;
    answer.bytes.pop().ok_or(SaveError::Crashed)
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
    file.persist(target)?;
    Ok(())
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
    use std::sync::Arc;

    use lopdf::{Object, dictionary};
    use serde_json::json;
    use signxline_pdf::{Document, PageImage, RenderSize};
    use tempfile::TempDir;

    use super::*;
    use crate::document::tests::{
        add_buttons, add_buttons_at, bit, button, change, changed, check_box, choice, field, form,
        id, is_saving, is_unsaved, kept, line, list, one_page, placed, rect, saved, set, string,
        text,
    };
    use crate::document::{DocumentError, OpenOutcome, Placed};
    use crate::test_pdfs::{add_field, save_classic};
    use crate::worker::tests::workers;

    const BLACK: [u8; 4] = [0, 0, 0, 255];
    const RED: [u8; 4] = [255, 0, 0, 255];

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
            save_copy(&self.documents, &workers(), id(&self.documents), pick).await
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
            let result = save_copy(documents, &workers, id, no_dialog).await;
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

    /// The page has work that the copy would lack.
    #[tokio::test]
    async fn refused_values_are_not_left_out() {
        let opened = filled().await;
        let documents = &opened.documents;
        let values = changed(documents, "unknown", text(""));
        assert_eq!(set(documents, values), Err(DocumentError::Refused));
        let workers = workers();
        let result = save_copy(documents, &workers, id(documents), no_dialog).await;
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

    // -------------------------------------------------- items, names, errors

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
                SaveError::Unwritable,
                "Unwritable",
                json!({ "kind": "unwritable" }),
            ),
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
